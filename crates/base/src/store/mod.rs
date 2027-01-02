//! 请求日志：`telemetry.db`、唯一的写线程和独立的只读连接。
//! 转发线程只把记录放进队列。解析、脱敏、插件和写盘都在写线程上。
//! 数据库打不开或写不进去时转发照常，记录留在内存里等恢复，队列满了按正文、头、明细的顺序丢，用量不丢。

mod clean;
pub mod cost;
mod estimate;
pub mod interaction;
pub mod ledger;
pub mod mask;
mod owed;
pub mod parse;
mod query;
pub mod redact;
pub mod sqlite;
mod writer;

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use elaina_plugin::{operation, outcome};
use hyper::HeaderMap;
use tokio::sync::broadcast;
use tokio::task::block_in_place;

use crate::forward::events::ROLLBACK_WHY;
use crate::now_ms;
use crate::plugins::{PluginError, Plugins};
use crate::said::Said;
use crate::secrets::Secrets;
use crate::store::cost::Cost;
use crate::store::parse::{Parsed, usage_of};
use crate::store::redact::{HeaderRules, keep_credentials};
use crate::store::sqlite::{Db, DbError, Tx};
use crate::types::{
    Counters, Finding, Generation, HeaderSend, HealthRow, Origin, Protocol, RequestRecord, RequestView, StorageConfig,
    Usage, UsageState,
};

const FILE: &str = "telemetry.db";
const QUEUE: usize = 4096;
const QUEUE_BYTES: usize = 32 * 1024 * 1024;
/// 估算内存用，一个头连同哈希表的开销。
const HEADER_BYTES: usize = 128;
const RECORD_BYTES: usize = 1024;
/// 等待读连接和执行查询共用的时限。
const READ_LIMIT: Duration = Duration::from_secs(5);
const READERS: usize = 2;
const WRITE_WAIT: Duration = Duration::from_secs(10);
const EXIT_LIMIT: Duration = Duration::from_secs(2);
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;

fn request_hour(id: i64) -> i64 {
    (id >> 10).div_euclid(HOUR_MS)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 小时汇总的一格。
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct HourKey {
    hour: i64,
    channel: u32,
    account: u32,
    /// 发给上游的模型名。没有选出渠道时是客户端要的。
    model: String,
    /// 访问密钥。不是客户端发的就是空的。
    client: Arc<str>,
    /// 表里只分是不是网关自己发的（见 `Origin::is_own`）。
    origin: Origin,
    /// 客户端用的接口，见 `hour_protocol`。
    protocol: u8,
}

/// 小时汇总里独立搜索单独记的接口编号，接在 `Protocol` 后面。SQL 里写的也是 4。
const SEARCH_PROTOCOL: u8 = 4;

fn hour_protocol(protocol: Protocol, op: u8) -> u8 {
    if op == operation::ALPHA_SEARCH { SEARCH_PROTOCOL } else { protocol as u8 }
}

#[derive(Clone, Copy, Default)]
struct Hour {
    n: u64,
    errors: u64,
    /// 不算进成功率的条数，见 `unrated`，和 `errors` 不重叠。
    unrated: u64,
    /// 没算出价钱的条数。
    without_cost: u64,
    usage: Usage,
    /// 请求首字，只算成功的流式请求。
    ttft_sum: u64,
    ttft_n: u64,
    /// 最后一次尝试的上游首字，从发送算，只算成功的。
    upstream_sum: u64,
    upstream_n: u64,
    /// 算进输出速率的请求的尝试用时和输出，见 `rate`。
    gen_ms: u64,
    gen_tokens: u64,
    /// 十亿分之一美元。
    cost: i64,
}

impl Hour {
    fn add(&mut self, o: &Hour) {
        self.n += o.n;
        self.errors += o.errors;
        self.unrated += o.unrated;
        self.without_cost += o.without_cost;
        add_usage(&mut self.usage, &o.usage);
        self.ttft_sum += o.ttft_sum;
        self.ttft_n += o.ttft_n;
        self.upstream_sum += o.upstream_sum;
        self.upstream_n += o.upstream_n;
        self.gen_ms += o.gen_ms;
        self.gen_tokens += o.gen_tokens;
        self.cost = self.cost.saturating_add(o.cost);
    }

    fn bill(&mut self, cost: Cost) {
        self.cost = cost.nano.unwrap_or_default();
        self.without_cost = if cost.nano.is_none() { self.n } else { 0 };
    }
}

type Hours = HashMap<HourKey, Hour>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum FoldedCost {
    Free,
    Missing,
    Estimate,
    Search,
    SearchUnknown,
}

impl FoldedCost {
    fn of(op: u8, result: u8, billable: bool, usage: &Usage) -> Self {
        if !billable {
            return Self::Free;
        }
        if op == operation::ALPHA_SEARCH {
            return if result == outcome::OK { Self::Search } else { Self::SearchUnknown };
        }
        if *usage == Usage::default() {
            Self::Missing
        } else {
            Self::Estimate
        }
    }
}

type LostHours = HashMap<usize, (Arc<Plugins>, HashMap<(HourKey, FoldedCost), Hour>)>;

fn fold_hour(lost: &mut LostHours, plugins: &Arc<Plugins>, key: HourKey, hour: &Hour, cost: FoldedCost) {
    lost.entry(Arc::as_ptr(plugins) as usize)
        .or_insert_with(|| (plugins.clone(), HashMap::new()))
        .1.entry((key, cost)).or_default().add(hour);
}

pub(crate) fn add_usage(all: &mut Usage, u: &Usage) {
    all.input = all.input.saturating_add(u.input);
    all.cache_read = all.cache_read.saturating_add(u.cache_read);
    all.cache_write = all.cache_write.saturating_add(u.cache_write);
    all.cache_write_1h = all.cache_write_1h.saturating_add(u.cache_write_1h);
    all.output = all.output.saturating_add(u.output);
    all.reasoning = all.reasoning.saturating_add(u.reasoning);
}

/// 首字、耗时和速率只算成功的。口径和 `query` 的 `succeeded!` 相同。
pub(crate) fn succeeded(status: u16, outcome: u8) -> bool {
    outcome == outcome::OK && (1..400).contains(&status)
}

/// 照样记录、但不算进成功率的：取消的，和用户自己关掉的。口径和 `query` 的 `unrated!` 相同。
fn unrated(outcome: u8) -> bool {
    matches!(outcome, outcome::CANCELED | outcome::OFF)
}

/// 按请求的最终结果算，`unrated` 的不算失败，中间尝试败在上游的只算在尝试里。网关自己判超时或交出上游错误时结果是
/// `ERROR`，只有没人给出结果就断开的（客户端走了、退出时中断）才是取消。口径和 `query` 的 `FAILED` 相同。O(1)。
fn failed(status: u16, outcome: u8) -> bool {
    !unrated(outcome) && !succeeded(status, outcome)
}

/// 输出速率的分子和分母：最后一次尝试的输出（含推理）和它从发给上游到上游说完的时间。不算的两个都是 0。
/// 用量不全的不算：输出可能是估的。
/// 口径和 `query` 的 `rated_join!` 是同一个，改一处要改另一处。Gemini 尝试没有结束原因的是后台 Interactions 任务，
/// 创建请求很快返回、用量后来才补（见 `interaction.rs`），除出来是假高速。O(1)。
fn rate(p: &Parsed) -> Generation {
    let rated = p.tries.last().filter(|t| {
        succeeded(p.status, p.outcome)
            && operation::token_priced(p.operation)
            && t.usage_state == UsageState::Complete
            && t.usage.output > 0
            && t.duration_ms > 0
            && !(t.protocol == Protocol::Gemini && t.facts.finish.is_none())
    });
    rated.map_or_else(Generation::default, |t| Generation { gen_ms: t.duration_ms, gen_tokens: t.usage.output })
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
            if let Some((sent, got)) = &t.ws_head {
                headers += sent.len() + got.len();
            }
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
            t.ws_head = None;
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
    lost: LostHours,
    health: HashMap<(String, String), HealthRow>,
    jobs: VecDeque<Job>,
    settings: Option<Settings>,
    clean: bool,
    /// 价表换过了。
    recost: bool,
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

    /// 丢掉明细，用量并进内存里的小时汇总。这里没有数据库，也不在写线程上，缺的用量不估。
    fn fold(&mut self, r: &RequestRecord, shared: &Shared) {
        shared.details_lost.fetch_add(1, Relaxed);
        let last = r.tries.last();
        let (usage, state) = last.map(|t| usage_of(t, r.outcome)).unwrap_or_default();
        let op = r.req.operation;
        let billable = if op == operation::ALPHA_SEARCH {
            last.is_some_and(|t| {
                cost::search_billable(t.status, t.rule, r.outcome, !matches!(t.head_send, HeaderSend::NotSent))
            })
        } else {
            operation::token_priced(op)
                && r.tries.iter().rev().enumerate().any(|(at, t)| {
                    if t.why == ROLLBACK_WHY || matches!(t.head_send, HeaderSend::NotSent) {
                        return false;
                    }
                    let state = if at == 0 { state } else { usage_of(t, outcome::ERROR).1 };
                    elaina_plugin::billed(t.status, t.rule, t.ttft_ms.is_some(), state != UsageState::Missing,
                        at == 0 && r.outcome == outcome::CANCELED)
                })
        };
        let key = HourKey {
            hour: request_hour(r.req.id as i64),
            channel: last.map_or(0, |t| t.channel_id),
            account: last.map_or(0, |t| t.account_id),
            model: last.map(|t| &t.model_sent).filter(|name| !name.is_empty()).unwrap_or(&r.req.model).clone(),
            client: r.req.client.clone(),
            origin: r.origin.clone(),
            protocol: hour_protocol(r.req.protocol, op),
        };
        let one = Hour {
            n: 1,
            errors: u64::from(failed(r.status, r.outcome)),
            unrated: u64::from(unrated(r.outcome)),
            usage,
            ..Hour::default()
        };
        let cost = FoldedCost::of(op, r.outcome, billable, &usage);
        fold_hour(&mut self.lost, &r.plugins, key, &one, cost);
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

struct Readers {
    // 空闲槽里没有连接时，借出后再打开。借出的槽暂时不在这里。
    free: Vec<Option<(Db, Instant)>>,
    waiting: usize,
    paused: bool,
    closed: bool,
}

struct Reader<'a> {
    shared: &'a Shared,
    idle: Option<(Db, Instant)>,
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        let mut readers = lock(&self.shared.readers);
        readers.free.push(self.idle.take());
        if readers.paused && readers.free.len() == READERS {
            self.shared.read_ready.notify_all();
        } else if !readers.paused && readers.waiting > 0 {
            self.shared.read_ready.notify_one();
        }
    }
}

struct PausedReaders<'a>(&'a Shared);

impl Drop for PausedReaders<'_> {
    fn drop(&mut self) {
        lock(&self.0.readers).paused = false;
        self.0.read_ready.notify_all();
    }
}

pub struct Shared {
    estimates: Mutex<estimate::Totals>,
    dir: PathBuf,
    path: PathBuf,
    secrets: Arc<Secrets>,
    queue: Mutex<Queue>,
    wake: Condvar,
    status: Mutex<Status>,
    /// 两条只读连接：合计在扫全表时，列表和详情不用等它。
    readers: Mutex<Readers>,
    read_ready: Condvar,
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
    fn take_reader(&self, end: Instant) -> Result<Reader<'_>, DbError> {
        let mut readers = lock(&self.readers);
        loop {
            if readers.closed {
                return Err(DbError::new(14, Said::new("error.db.closed")));
            }
            let wait = end.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                // 连接若刚空出来，超时的等待者把唤醒交给下一个。
                if !readers.paused && !readers.free.is_empty() && readers.waiting > 0 {
                    self.read_ready.notify_one();
                }
                return Err(DbError::read_timeout());
            }
            if !readers.paused && !readers.free.is_empty() {
                let at = readers.free.iter().rposition(Option::is_some).unwrap_or(readers.free.len() - 1);
                return Ok(Reader { shared: self, idle: readers.free.swap_remove(at) });
            }
            readers.waiting += 1;
            readers = self.read_ready.wait_timeout(readers, wait).unwrap_or_else(PoisonError::into_inner).0;
            readers.waiting -= 1;
        }
    }

    fn pause_readers(&self, close: bool) -> PausedReaders<'_> {
        let mut readers = lock(&self.readers);
        if close {
            readers.closed = true;
            self.read_ready.notify_all();
        }
        while readers.paused {
            readers = self.read_ready.wait(readers).unwrap_or_else(PoisonError::into_inner);
        }
        readers.paused = true;
        while readers.free.len() != READERS {
            readers = self.read_ready.wait(readers).unwrap_or_else(PoisonError::into_inner);
        }
        let idle: [_; READERS] = std::array::from_fn(|at| readers.free[at].take());
        drop(readers);
        let paused = PausedReaders(self);
        drop(idle);
        paused
    }

    fn report_plugins(&self, errors: Vec<PluginError>) {
        for e in errors {
            self.plugin_errors.fetch_add(1, Relaxed);
            let why = crate::plugins::said(&e.plugin, &e.reason);
            self.note(Said::new("error.db.plugin").with("plugin", e.plugin).with("why", why));
        }
    }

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
            estimates: Mutex::default(),
            dir: dir.to_owned(),
            path: dir.join(FILE),
            secrets,
            queue: Mutex::default(),
            wake: Condvar::new(),
            status: Mutex::default(),
            readers: Mutex::new(Readers {
                free: Vec::from([const { None }; READERS]),
                waiting: 0,
                paused: false,
                closed: false,
            }),
            read_ready: Condvar::new(),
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
        self.shared.secrets.keep_for(storage.detail_days.max(headers.keep_days));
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

    /// 只读查询，排队和查询共用 5 秒时限。同步磁盘调用返回后才能补判超时。
    pub fn read<T>(&self, work: impl FnOnce(&Db) -> Result<T, DbError>) -> Result<T, DbError> {
        let start = Instant::now();
        let end = start + READ_LIMIT;
        block_in_place(|| {
            let reader = self.shared.take_reader(end);
            let acquired = Instant::now();
            let mut finished = acquired;
            let mut opened = false;
            let result = reader.and_then(|mut reader| {
                let db = match reader.idle.take() {
                    Some((db, _)) => Ok(db),
                    None => Db::open_until(&self.shared.path, true, Some(end)).inspect(|_| opened = true),
                };
                let result = db.and_then(|db| {
                    let result = db.bounded_until(end, work);
                    // 库坏了或事务回滚失败时关掉连接。
                    if result.as_ref().err().is_none_or(|e| !e.is_corrupt()) && !db.in_transaction() {
                        reader.idle = Some((db, Instant::now()));
                    }
                    result
                });
                finished = Instant::now();
                if finished >= end && result.as_ref().err().is_none_or(|e| e.is_busy()) {
                    Err(DbError::read_timeout())
                } else {
                    result
                }
            });
            if opened {
                // 叫醒写线程，让它记下什么时候关这条连接。先过一下队列锁，免得叫在它睡着之前。
                drop(lock(&self.shared.queue));
                self.shared.wake.notify_one();
            }
            if finished.duration_since(start) > Duration::from_secs(1) {
                log::warn!("数据库读取较慢：等待 {:.3?}，执行 {:.3?}", acquired.duration_since(start), finished.duration_since(acquired));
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

    /// 价表换了：写线程空闲时把“未定价”的请求按新价重算。
    pub fn recost(&self) {
        lock(&self.shared.queue).recost = true;
        self.shared.wake.notify_one();
    }

    /// 刚写完的请求，不带头。`None` 是补算了一批花费，旧请求的钱变了。没有人订阅时不花时间。
    pub fn live(&self) -> broadcast::Receiver<Option<Arc<RequestView>>> {
        self.shared.live.subscribe()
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
        drop(self.shared.pause_readers(true));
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
