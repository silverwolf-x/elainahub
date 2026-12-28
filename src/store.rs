//! 请求日志：`telemetry.db`、唯一的写线程和独立的只读连接。
//! 转发线程只把记录放进队列。解析、脱敏、插件和写盘都在写线程上。
//! 数据库打不开或写不进去时转发照常，记录留在内存里等恢复，队列满了按正文、头、明细的顺序丢，用量不丢。

mod clean;
mod owed;
mod query;
mod writer;

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hyper::HeaderMap;
use tokio::sync::broadcast;
use tokio::task::block_in_place;

use crate::now_ms;
use crate::parse::usage_of;
use crate::plugins::Plugins;
use crate::redact::{HeaderRules, keep_credentials};
use crate::said::Said;
use crate::secrets::Secrets;
use crate::sqlite::{Db, DbError, Tx};
use crate::types::{
    Counters, Finding, HealthRow, Origin, Protocol, RequestRecord, RequestView, Stats, StorageConfig, Usage,
};

const FILE: &str = "telemetry.db";
const QUEUE: usize = 4096;
const QUEUE_BYTES: usize = 32 * 1024 * 1024;
/// 估算内存用，一个头连同哈希表的开销。
const HEADER_BYTES: usize = 128;
const RECORD_BYTES: usize = 1024;
/// 单次查询的上限，免得一条慢查询占住读连接。
const READ_LIMIT: Duration = Duration::from_secs(5);
const WRITE_WAIT: Duration = Duration::from_secs(10);
const EXIT_LIMIT: Duration = Duration::from_secs(2);
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const BUCKETS: usize = 240;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 小时汇总的一格。
#[derive(Clone, PartialEq, Eq, Hash)]
struct HourKey {
    hour: i64,
    channel: u32,
    account: u32,
    /// 发给上游的模型名。没有选出渠道时是客户端要的。
    model: String,
    client: Arc<str>,
    /// 不是客户端发的，`client` 就是空的。表里不分是谁。
    origin: Origin,
    /// 客户端用的接口。
    protocol: Protocol,
}

#[derive(Clone, Copy, Default)]
struct Hour {
    n: u64,
    errors: u64,
    no_detail: u64,
    usage: Usage,
    ttft_sum: u64,
    ttft_n: u64,
    /// 首字之后的毫秒数，和这段时间里的输出。
    gen_ms: u64,
    gen_tokens: u64,
    gw_sum: u64,
    gw_n: u64,
}

impl Hour {
    fn add(&mut self, o: &Hour) {
        self.n += o.n;
        self.errors += o.errors;
        self.no_detail += o.no_detail;
        add_usage(&mut self.usage, &o.usage);
        self.ttft_sum += o.ttft_sum;
        self.ttft_n += o.ttft_n;
        self.gen_ms += o.gen_ms;
        self.gen_tokens += o.gen_tokens;
        self.gw_sum += o.gw_sum;
        self.gw_n += o.gw_n;
    }
}

type Hours = HashMap<HourKey, Hour>;

pub(crate) fn add_usage(all: &mut Usage, u: &Usage) {
    all.input = all.input.saturating_add(u.input);
    all.cache_read = all.cache_read.saturating_add(u.cache_read);
    all.cache_write = all.cache_write.saturating_add(u.cache_write);
    all.cache_write_1h = all.cache_write_1h.saturating_add(u.cache_write_1h);
    all.output = all.output.saturating_add(u.output);
    all.reasoning = all.reasoning.saturating_add(u.reasoning);
}

fn failed(status: u16, outcome: u8) -> bool {
    outcome != elaina_plugin::outcome::OK || status == 0 || status >= 400
}

/// 一条排队的记录，以及它各部分大约占多少内存。
struct Item {
    record: RequestRecord,
    body: usize,
    headers: usize,
    rest: usize,
}

impl Item {
    /// O(尝试数 + 正文块数)。
    fn new(record: RequestRecord) -> Box<Item> {
        let body = record.body.iter().map(|c| c.len()).sum::<usize>() + record.error_body.len();
        let mut headers = record.req.headers.len() + record.res_headers.len();
        let mut rest = RECORD_BYTES;
        for t in &record.tries {
            headers += t.req_headers.len() + t.res_headers.len();
            rest += t.events.iter().map(|e| e.len()).sum::<usize>();
        }
        Box::new(Item { record, body, headers: headers * HEADER_BYTES, rest })
    }

    fn bytes(&self) -> usize {
        self.body + self.headers + self.rest
    }

    fn strip_body(&mut self) -> usize {
        self.record.body = Vec::new();
        // 失败原因取自错误正文的开头。留得比要用的长，免得切开密钥。
        let head = &self.record.error_body[..self.record.error_body.len().min(4096)];
        self.record.error_body = bytes::Bytes::copy_from_slice(head);
        std::mem::take(&mut self.body)
    }

    fn strip_headers(&mut self) -> usize {
        let r = &mut self.record;
        keep_credentials(&mut r.req.headers);
        r.res_headers = HeaderMap::new();
        for t in &mut r.tries {
            t.req_headers = HeaderMap::new();
            t.res_headers = HeaderMap::new();
        }
        std::mem::take(&mut self.headers)
    }
}

type Job = Box<dyn FnOnce(Result<&Db, DbError>) + Send>;

struct Settings {
    storage: StorageConfig,
    headers: HeaderRules,
    plugins: Arc<Plugins>,
}

#[derive(Default)]
struct Queue {
    items: VecDeque<Box<Item>>,
    bytes: usize,
    bodies: usize,
    headers: usize,
    /// 从这里往后才可能有没丢的正文、头。只往后走，所以丢弃的总代价是 O(记录数)。
    body_at: usize,
    header_at: usize,
    /// 丢了明细的请求只剩用量。
    lost: Hours,
    lost_plugins: Option<Arc<Plugins>>,
    health: HashMap<(String, String), HealthRow>,
    jobs: VecDeque<Job>,
    settings: Option<Settings>,
    clean: bool,
    /// 写线程正在等新记录。
    waiting: bool,
    closing: Option<Instant>,
}

impl Queue {
    fn push(&mut self, item: Box<Item>, shared: &Shared) {
        if self.items.len() >= QUEUE {
            return self.fold(&item.record, shared);
        }
        self.bytes += item.bytes();
        self.bodies += item.body;
        self.headers += item.headers;
        self.items.push_back(item);
        while self.bytes > QUEUE_BYTES && self.bodies > 0 {
            let gone = self.items[self.body_at].strip_body();
            self.body_at += 1;
            self.bodies -= gone;
            self.bytes -= gone;
            shared.bodies_lost.fetch_add(u64::from(gone > 0), Relaxed);
        }
        while self.bytes > QUEUE_BYTES && self.headers > 0 {
            let gone = self.items[self.header_at].strip_headers();
            self.header_at += 1;
            self.headers -= gone;
            self.bytes -= gone;
            shared.headers_lost.fetch_add(u64::from(gone > 0), Relaxed);
        }
        if self.bytes > QUEUE_BYTES
            && let Some(item) = self.items.pop_back()
        {
            self.bytes -= item.bytes();
            self.body_at = self.body_at.min(self.items.len());
            self.header_at = self.header_at.min(self.items.len());
            self.fold(&item.record, shared);
        }
    }

    /// 丢掉明细，用量并进内存里的小时汇总。
    fn fold(&mut self, r: &RequestRecord, shared: &Shared) {
        shared.details_lost.fetch_add(1, Relaxed);
        let last = r.tries.last();
        let (usage, _) = last.map(|t| usage_of(t, r.outcome)).unwrap_or_default();
        let key = HourKey {
            hour: r.time_ms.div_euclid(HOUR_MS),
            channel: last.map_or(0, |t| t.channel_id),
            account: last.map_or(0, |t| t.account_id),
            model: last.map_or(&r.req.model, |t| &t.model_sent).clone(),
            client: r.req.client.clone(),
            origin: r.origin.group(),
            protocol: r.req.protocol,
        };
        let bad = failed(r.status, r.outcome);
        let one = Hour { n: 1, errors: u64::from(bad), no_detail: 1, usage, ..Hour::default() };
        self.lost.entry(key).or_default().add(&one);
        self.lost_plugins = Some(r.plugins.clone());
        if r.origin.is_client() {
            lock(&shared.totals).count(r.time_ms, bad, &usage, r.gw_us);
        }
    }

    fn take(&mut self, max: usize) -> VecDeque<Box<Item>> {
        let n = self.items.len().min(max);
        self.body_at = self.body_at.saturating_sub(n);
        self.header_at = self.header_at.saturating_sub(n);
        let taken: VecDeque<_> = self.items.drain(..n).collect();
        for item in &taken {
            self.bytes -= item.bytes();
            self.bodies -= item.body;
            self.headers -= item.headers;
        }
        taken
    }
}

/// 写线程的近况，给设置页看。
#[derive(Default)]
struct Status {
    /// 现在写不进去的原因。
    error: Option<Said>,
    last_error: Option<Said>,
    last_error_ms: i64,
    clean_paused: Option<Said>,
    last_clean_ms: i64,
    trimmed: [u64; 3],
    keep: StorageConfig,
    keep_headers_days: u32,
}

struct Shared {
    dir: PathBuf,
    path: PathBuf,
    secrets: Arc<Secrets>,
    queue: Mutex<Queue>,
    wake: Condvar,
    totals: Mutex<Totals>,
    status: Mutex<Status>,
    reader: Mutex<Option<Db>>,
    live: broadcast::Sender<Option<Arc<RequestView>>>,
    writer: Mutex<Option<JoinHandle<()>>>,
    bodies_lost: AtomicU64,
    headers_lost: AtomicU64,
    details_lost: AtomicU64,
    write_errors: AtomicU64,
    parse_errors: AtomicU64,
    plugin_errors: AtomicU64,
    restarts: AtomicU64,
    /// 损坏后改名留存的旧库大小。
    set_aside: AtomicU64,
    db_bytes: AtomicU64,
    cleaning: AtomicBool,
}

impl Shared {
    fn note(&self, message: Said) {
        let mut status = lock(&self.status);
        status.last_error = Some(message);
        status.last_error_ms = now_ms();
    }
}

#[derive(Clone)]
pub struct Store {
    shared: Arc<Shared>,
}

impl Store {
    /// 只有起不了线程才失败。数据库打不开时照样返回，原因在 `storage()` 里，之后自动重试。
    pub fn open(dir: &Path, secrets: Arc<Secrets>) -> io::Result<Store> {
        let shared = Arc::new(Shared {
            dir: dir.to_owned(),
            path: dir.join(FILE),
            secrets,
            queue: Mutex::default(),
            wake: Condvar::new(),
            totals: Mutex::new(Totals::new(now_ms().div_euclid(DAY_MS))),
            status: Mutex::default(),
            reader: Mutex::default(),
            live: broadcast::channel(256).0,
            writer: Mutex::default(),
            bodies_lost: AtomicU64::new(0),
            headers_lost: AtomicU64::new(0),
            details_lost: AtomicU64::new(0),
            write_errors: AtomicU64::new(0),
            parse_errors: AtomicU64::new(0),
            plugin_errors: AtomicU64::new(0),
            restarts: AtomicU64::new(0),
            set_aside: AtomicU64::new(0),
            db_bytes: AtomicU64::new(0),
            cleaning: AtomicBool::new(false),
        });
        let mut writer = writer::Writer::new(shared.clone());
        writer.start();
        let handle = thread::Builder::new().name("elaina-store".into()).spawn(move || writer.supervise())?;
        *lock(&shared.writer) = Some(handle);
        Ok(Store { shared })
    }

    /// 启动时和每次改配置后调用。新插件的表随即建好，不等第一个请求。
    pub fn configure(&self, storage: StorageConfig, headers: HeaderRules, plugins: Arc<Plugins>) {
        lock(&self.shared.queue).settings = Some(Settings { storage, headers, plugins });
        self.shared.wake.notify_one();
    }

    /// 不阻塞。时间 O(尝试数)；队列满时丢弃旧正文和头，均摊仍是 O(1)。
    pub fn submit(&self, record: RequestRecord) {
        let item = Item::new(record);
        let mut queue = lock(&self.shared.queue);
        queue.push(item, &self.shared);
        let wake = std::mem::take(&mut queue.waiting);
        drop(queue);
        if wake {
            self.shared.wake.notify_one();
        }
    }

    /// 只读查询，不占写线程，也不占转发线程。至多 5 秒。
    pub fn read<T>(&self, work: impl FnOnce(&Db) -> Result<T, DbError>) -> Result<T, DbError> {
        block_in_place(|| {
            let mut slot = lock(&self.shared.reader);
            let db = match slot.take() {
                Some(db) => db,
                None => Db::open(&self.shared.path, true)?,
            };
            let result = db.bounded(READ_LIMIT, work);
            // 库坏了会被换掉，不留着旧连接。
            if result.as_ref().err().is_none_or(|e| !e.is_corrupt()) {
                *slot = Some(db);
            }
            result
        })
    }

    /// 在写线程上、单独的事务里执行，等到结果才返回。结论入库、删插件表都走这里。
    pub fn write<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Tx<'_>) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, DbError> {
        let (tx, rx) = mpsc::sync_channel(1);
        // 写线程和超时的调用方谁先占到谁算：报了超时的写入不能再执行。
        let claimed = Arc::new(AtomicBool::new(false));
        let taken = claimed.clone();
        let job: Job = Box::new(move |db: Result<&Db, DbError>| {
            if taken.swap(true, Relaxed) {
                return;
            }
            // 调用方占输了会一直等到这里。
            let _ = tx.send(db.and_then(|db| db.transaction(work)));
        });
        lock(&self.shared.queue).jobs.push_back(job);
        self.shared.wake.notify_one();
        let late = || DbError::new(5, Said::new("error.db.late"));
        block_in_place(|| match rx.recv_timeout(WRITE_WAIT) {
            Ok(done) => done,
            Err(mpsc::RecvTimeoutError::Timeout) if !claimed.swap(true, Relaxed) => Err(late()),
            // 已经在写了，等真实结果。
            Err(_) => rx.recv().map_err(|_| late()).and_then(|done| done),
        })
    }

    /// 存下要跨重启遵守的冷却。`until_ms` 已过且没有停用时删掉那一行。
    pub fn put_health(&self, row: HealthRow) {
        lock(&self.shared.queue).health.insert((row.scope.clone(), row.key.clone()), row);
        self.shared.wake.notify_one();
    }

    /// 立即清理一次，在写线程空闲时做。进度看 `storage()` 的 `cleaning`。
    pub fn clean(&self) {
        self.shared.cleaning.store(true, Relaxed);
        lock(&self.shared.queue).clean = true;
        self.shared.wake.notify_one();
    }

    /// 刚写完的请求，不带头。`None` 是补算了一批花费，旧请求的钱变了。没有人订阅时不花时间。
    pub fn live(&self) -> broadcast::Receiver<Option<Arc<RequestView>>> {
        self.shared.live.subscribe()
    }

    pub fn stats(&self) -> Stats {
        lock(&self.shared.totals).stats(now_ms())
    }

    pub fn counters(&self) -> Counters {
        let s = &self.shared;
        Counters {
            error: lock(&s.status).error.clone(),
            dropped: s.details_lost.load(Relaxed),
            write_errors: s.write_errors.load(Relaxed),
            truncated_bytes: s.set_aside.load(Relaxed),
            disk_bytes: s.db_bytes.load(Relaxed),
        }
    }

    /// 至多 2 秒写完，没写完的条数下次启动时显示。
    pub fn close(&self) {
        // 锁一直持有到 join 结束，并发的第二个调用者也要等到写完。
        let mut writer = lock(&self.shared.writer);
        let Some(handle) = writer.take() else { return };
        // 写线程最后一个关连接，WAL 才会并回主文件。
        *lock(&self.shared.reader) = None;
        lock(&self.shared.queue).closing = Some(Instant::now() + EXIT_LIMIT);
        self.shared.wake.notify_one();
        if handle.join().is_err() {
            self.shared.write_errors.fetch_add(1, Relaxed);
        }
    }
}

/// 写一条结论。`detector`、`version`、`dedup_key` 都相同的更新原来那条。
pub fn put_finding(tx: &Tx<'_>, finding: &Finding) -> Result<(), DbError> {
    writer::put_finding(tx, finding)
}

/// 请求编号：`max(上次 + 1, 毫秒 << 10)`，小于 2^53，界面的数字存得下。
pub fn next_id() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let floor = (now_ms().max(0) as u64) << 10;
    let next = |last: u64| (last + 1).max(floor);
    next(LAST.update(Relaxed, Relaxed, next))
}

/// 概览页的数字，常驻内存，不含插件代发的。启动时从数据库补上今天和最近 24 小时的。
struct Totals {
    day: i64,
    requests: u64,
    errors: u64,
    usage: Usage,
    gw: [u32; BUCKETS],
    hourly: [(i64, u32); 24],
}

impl Totals {
    fn new(day: i64) -> Totals {
        Totals { day, requests: 0, errors: 0, usage: Usage::default(), gw: [0; BUCKETS], hourly: [(0, 0); 24] }
    }

    fn count(&mut self, time_ms: i64, bad: bool, usage: &Usage, gw_us: u32) {
        let day = time_ms.div_euclid(DAY_MS);
        if day > self.day {
            *self = Totals { hourly: self.hourly, ..Totals::new(day) };
        }
        if day == self.day {
            self.requests += 1;
            self.errors += u64::from(bad);
            add_usage(&mut self.usage, usage);
            self.gw[bucket(gw_us)] += 1;
        }
        let hour = time_ms.div_euclid(HOUR_MS);
        let slot = &mut self.hourly[hour.rem_euclid(24) as usize];
        if hour > slot.0 {
            *slot = (hour, 0);
        }
        if hour == slot.0 {
            slot.1 += 1;
        }
    }

    fn stats(&self, now: i64) -> Stats {
        let hour = now.div_euclid(HOUR_MS);
        let hourly = (hour - 23..=hour)
            .map(|h| {
                let slot = self.hourly[h.rem_euclid(24) as usize];
                if slot.0 == h { slot.1 } else { 0 }
            })
            .collect();
        if now.div_euclid(DAY_MS) > self.day {
            return Stats { hourly, ..Stats::default() };
        }
        Stats {
            requests: self.requests,
            errors: self.errors,
            usage: self.usage,
            gw_p50_us: percentile(&self.gw, 50),
            gw_p99_us: percentile(&self.gw, 99),
            hourly,
        }
    }
}

/// 16 以下精确，之后每个二的幂分 8 格，误差约 6%。
fn bucket(v: u32) -> usize {
    if v < 16 {
        return v as usize;
    }
    let e = 31 - v.leading_zeros();
    16 + (e as usize - 4) * 8 + ((v >> (e - 3)) & 7) as usize
}

fn bucket_value(b: usize) -> u32 {
    if b < 16 {
        return b as u32;
    }
    let shift = (b - 16) / 8 + 1;
    let low = (8 + (b - 16) as u32 % 8) << shift;
    low + (1 << shift) / 2
}

fn percentile(hist: &[u32; BUCKETS], p: u64) -> u32 {
    let total: u64 = hist.iter().map(|&c| u64::from(c)).sum();
    if total == 0 {
        return 0;
    }
    let rank = (total * p).div_ceil(100);
    let mut seen = 0u64;
    for (b, &c) in hist.iter().enumerate() {
        seen += u64::from(c);
        if seen >= rank {
            return bucket_value(b);
        }
    }
    0
}
