//! 追加写二进制日志（按 UTC 天分文件）和常驻内存的最近记录与统计。格式见设计文档第 6 节。

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use elaina_plugin::outcome;

use crate::now_ms;
use crate::parse::{Parsed, parse};
use crate::scan;
use crate::secrets::Secrets;
use crate::sqlite::{Db, DbError, Tx};
use crate::types::{Counters, Finding, Protocol, RequestRecord, RequestView, Stats, Usage};

const HEADER: &[u8; 5] = b"ELOG\x01";
const QUEUE: usize = 4096;
const RING: usize = 1000;
const BATCH: usize = 64 * 1024;
const LINGER: Duration = Duration::from_millis(10);
const DICT_MAX: usize = 65536;
const DICT_VALUE_MAX: usize = 64;
const KEEP_DAYS: i64 = 30;
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const BUCKETS: usize = 240;
const TAG_DICT: u8 = 0;
const TAG_RECORD: u8 = 1;

enum Msg {
    Record(Box<RequestRecord>),
    Close,
}

struct Shared {
    secrets: Arc<Secrets>,
    state: Mutex<State>,
    dropped: AtomicU64,
    write_errors: AtomicU64,
    truncated_bytes: AtomicU64,
    disk_bytes: AtomicU64,
    writer: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct Store {
    tx: SyncSender<Msg>,
    shared: Arc<Shared>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Store {
    pub fn open(dir: &Path, secrets: Arc<Secrets>) -> io::Result<Store> {
        let dir = dir.join("log");
        fs::create_dir_all(&dir)?;
        let today = now_ms().div_euclid(DAY_MS);
        let shared = Arc::new(Shared {
            secrets,
            state: Mutex::new(State::new(today)),
            dropped: AtomicU64::new(0),
            write_errors: AtomicU64::new(0),
            truncated_bytes: AtomicU64::new(0),
            disk_bytes: AtomicU64::new(0),
            writer: Mutex::new(None),
        });
        prune(&dir, today, &shared);
        let writer = Writer::open(dir, today, shared.clone())?;
        let (tx, rx) = sync_channel(QUEUE);
        let handle = thread::Builder::new().name("elaina-log".into()).spawn(move || writer.run(rx))?;
        *lock(&shared.writer) = Some(handle);
        Ok(Store { tx, shared })
    }

    /// 不阻塞，满了丢弃并计数。解析和脱敏在写线程上做，不占转发线程。
    pub fn submit(&self, record: RequestRecord) {
        if self.tx.try_send(Msg::Record(Box::new(record))).is_err() {
            self.shared.dropped.fetch_add(1, Relaxed);
        }
    }

    /// 新的在前。O(log n + limit)。
    pub fn recent(&self, limit: usize, before: Option<u64>) -> Vec<RequestView> {
        let state = lock(&self.shared.state);
        let end = before.map_or(state.ring.len(), |b| state.ring.partition_point(|v| v.id < b));
        state.ring.range(..end).rev().take(limit).cloned().collect()
    }

    /// 在独立的只读连接上查询，不占写线程（A3）。
    pub fn read<T>(&self, _work: impl FnOnce(&Db) -> Result<T, DbError>) -> Result<T, DbError> {
        Err(DbError { code: 1, message: "这个版本还没有数据库".into() })
    }

    pub fn stats(&self) -> Stats {
        lock(&self.shared.state).stats(now_ms())
    }

    pub fn counters(&self) -> Counters {
        Counters {
            dropped: self.shared.dropped.load(Relaxed),
            write_errors: self.shared.write_errors.load(Relaxed),
            truncated_bytes: self.shared.truncated_bytes.load(Relaxed),
            disk_bytes: self.shared.disk_bytes.load(Relaxed),
        }
    }

    pub fn close(&self) {
        // 锁一直持有到 join 结束，并发的第二个调用者也要等到写完。
        let mut writer = lock(&self.shared.writer);
        let Some(handle) = writer.take() else { return };
        let sent = self.tx.send(Msg::Close).is_ok();
        if handle.join().is_err() || !sent {
            self.shared.write_errors.fetch_add(1, Relaxed);
        }
    }
}

struct State {
    ring: VecDeque<RequestView>,
    day: i64,
    requests: u64,
    errors: u64,
    usage: Usage,
    gw: [u32; BUCKETS],
    hourly: [(i64, u32); 24],
}

impl State {
    fn new(day: i64) -> State {
        State {
            ring: VecDeque::with_capacity(RING),
            day,
            requests: 0,
            errors: 0,
            usage: Usage::default(),
            gw: [0; BUCKETS],
            hourly: [(0, 0); 24],
        }
    }

    fn count(&mut self, v: &RequestView) {
        let day = v.time_ms.div_euclid(DAY_MS);
        if day > self.day {
            self.day = day;
            self.requests = 0;
            self.errors = 0;
            self.usage = Usage::default();
            self.gw = [0; BUCKETS];
        }
        if day == self.day {
            self.requests += 1;
            if v.status == 0 || v.status >= 400 || v.aborted {
                self.errors += 1;
            }
            let u = &mut self.usage;
            u.input = u.input.saturating_add(v.usage.input);
            u.cache_read = u.cache_read.saturating_add(v.usage.cache_read);
            u.cache_write = u.cache_write.saturating_add(v.usage.cache_write);
            u.output = u.output.saturating_add(v.usage.output);
            u.reasoning = u.reasoning.saturating_add(v.usage.reasoning);
            self.gw[bucket(v.gw_us)] += 1;
        }
        let hour = v.time_ms.div_euclid(HOUR_MS);
        let slot = &mut self.hourly[hour.rem_euclid(24) as usize];
        if hour > slot.0 {
            *slot = (hour, 0);
        }
        if hour == slot.0 {
            slot.1 += 1;
        }
    }

    fn push(&mut self, v: RequestView) {
        self.count(&v);
        if self.ring.len() == RING {
            self.ring.pop_front();
        }
        self.ring.push_back(v);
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

/// 一个日文件的编码状态。`len`、`saved_dict`、`saved_time` 是最后一次成功落盘时的值，写失败时回滚到这里。
#[derive(Default)]
struct Segment {
    dict: Vec<String>,
    ids: HashMap<String, u32>,
    last_time: i64,
    next_seq: u64,
    len: u64,
    saved_dict: usize,
    saved_time: i64,
}

impl Segment {
    fn intern(&mut self, s: &str) {
        self.ids.insert(s.to_owned(), self.dict.len() as u32);
        self.dict.push(s.to_owned());
    }

    fn rollback(&mut self) {
        for s in self.dict.drain(self.saved_dict..) {
            self.ids.remove(&s);
        }
        self.last_time = self.saved_time;
    }
}

struct Writer {
    dir: PathBuf,
    shared: Arc<Shared>,
    day: i64,
    seg: Segment,
    file: Option<File>,
    buf: Vec<u8>,
    scratch: Vec<u8>,
    buffered: u64,
    pending: Vec<RequestView>,
}

impl Writer {
    fn open(dir: PathBuf, today: i64, shared: Arc<Shared>) -> io::Result<Writer> {
        let mut days = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "elog")
                && let Some(day) = file_day(&path)
            {
                days.push(day);
            }
        }
        days.sort_unstable_by(|a, b| b.cmp(a));
        let day = days.first().map_or(today, |&d| d.max(today));
        if days.first() != Some(&day) {
            days.insert(0, day);
        }
        let mut writer = Writer {
            dir,
            shared,
            day,
            seg: Segment::default(),
            file: None,
            buf: Vec::with_capacity(BATCH + 4096),
            scratch: Vec::with_capacity(1024),
            buffered: 0,
            pending: Vec::new(),
        };
        {
            let shared = writer.shared.clone();
            let mut state = lock(&shared.state);
            for d in days {
                // 昨天的文件要读，小时图跨天。
                if d != day && state.ring.len() >= RING && d < today - 1 {
                    break;
                }
                let room = RING - state.ring.len();
                let mut tail = VecDeque::new();
                let loaded = load(&writer.dir, d, &shared, &mut |v| {
                    state.count(&v);
                    tail.push_back(v);
                    if tail.len() > room {
                        tail.pop_front();
                    }
                });
                match loaded {
                    Ok((file, seg)) if d == day => {
                        writer.file = Some(file);
                        writer.seg = seg;
                    }
                    Ok(_) => {}
                    Err(e) if d == day => return Err(e),
                    Err(_) => {
                        shared.write_errors.fetch_add(1, Relaxed);
                    }
                }
                while let Some(v) = tail.pop_back() {
                    state.ring.push_front(v);
                }
            }
        }
        refresh_disk(&writer.dir, &writer.shared);
        Ok(writer)
    }

    fn run(mut self, rx: Receiver<Msg>) {
        let mut closing = false;
        while !closing {
            let Ok(first) = rx.recv() else { break };
            let mut next = Some(first);
            while let Some(msg) = next {
                match msg {
                    Msg::Record(record) => self.add(parse(*record, &self.shared.secrets)),
                    Msg::Close => closing = true,
                }
                if self.buf.len() >= BATCH {
                    break;
                }
                next = rx.try_recv().ok();
            }
            let full = self.buf.len() >= BATCH;
            self.commit();
            // 睡着时不挂在通道上，submit 就不用付唤醒线程的开销。
            if !closing && !full {
                thread::sleep(LINGER);
            }
        }
        while rx.try_recv().is_ok() {
            self.shared.dropped.fetch_add(1, Relaxed);
        }
    }

    fn add(&mut self, r: Parsed) {
        let day = r.time_ms.div_euclid(DAY_MS).max(self.day);
        let rotated = day != self.day;
        if rotated {
            self.commit();
            self.day = day;
            self.file = None;
            self.seg = Segment::default();
            prune(&self.dir, now_ms().div_euclid(DAY_MS), &self.shared);
        }
        if self.file.is_none() {
            match load(&self.dir, self.day, &self.shared, &mut |_| {}) {
                Ok((file, mut seg)) => {
                    seg.next_seq = seg.next_seq.max(self.seg.next_seq);
                    self.seg = seg;
                    self.file = Some(file);
                    refresh_disk(&self.dir, &self.shared);
                }
                Err(_) => {
                    self.shared.write_errors.fetch_add(1, Relaxed);
                }
            }
        }
        let id = (self.day as u64) << 32 | self.seg.next_seq;
        self.seg.next_seq += 1;
        let view = view(id, r);
        if self.file.is_some() {
            encode(&mut self.seg, &mut self.buf, &mut self.scratch, &view);
            self.buffered += 1;
        }
        self.pending.push(view);
    }

    fn commit(&mut self) {
        if let (false, Some(file)) = (self.buf.is_empty(), self.file.as_mut()) {
            if file.write_all(&self.buf).is_ok() {
                self.seg.len += self.buf.len() as u64;
                self.seg.saved_dict = self.seg.dict.len();
                self.seg.saved_time = self.seg.last_time;
                self.shared.disk_bytes.fetch_add(self.buf.len() as u64, Relaxed);
            } else {
                self.shared.write_errors.fetch_add(self.buffered, Relaxed);
                self.seg.rollback();
                let len = self.seg.len;
                if file.set_len(len).and_then(|()| file.seek(SeekFrom::Start(len))).is_err() {
                    // 下次重新打开时由重放截掉半截帧。
                    self.shared.write_errors.fetch_add(1, Relaxed);
                    self.file = None;
                }
            }
        }
        self.buf.clear();
        self.buffered = 0;
        if !self.pending.is_empty() {
            let mut state = lock(&self.shared.state);
            for v in self.pending.drain(..) {
                state.push(v);
            }
        }
    }
}

/// v0.1 的日志一条请求只有一行，取最后一次尝试。
fn view(id: u64, r: Parsed) -> RequestView {
    let attempts = u8::try_from(r.tries.len()).unwrap_or(u8::MAX);
    let mut view = RequestView {
        id,
        time_ms: r.time_ms,
        protocol: r.protocol,
        channel: String::new(),
        model: r.model,
        reported_model: String::new(),
        model_mismatch: false,
        status: r.status,
        attempts,
        stream: r.stream,
        aborted: matches!(r.outcome, outcome::CANCELED | outcome::INCOMPLETE),
        gw_us: r.gw_us,
        ttft_ms: 0,
        duration_ms: r.duration_ms,
        usage: Usage::default(),
        error: r.error,
        req_headers: r.req_headers,
        res_headers: Vec::new(),
    };
    if let Some(last) = r.tries.into_iter().last() {
        let sent = &last.facts.model_sent;
        view.channel = last.channel.as_ref().to_owned();
        view.ttft_ms = last.facts.ttft_ms.unwrap_or(0);
        view.usage = last.usage;
        view.res_headers = last.res_headers;
        view.reported_model = last.facts.model_first.unwrap_or_default();
        view.model_mismatch =
            !sent.is_empty() && !view.reported_model.is_empty() && !scan::same_model(sent, &view.reported_model);
    }
    view
}

/// 打开（不存在则创建）一天的文件，重放全部记录，截掉坏尾巴，返回可以继续追加的句柄。
fn load(dir: &Path, day: i64, shared: &Shared, sink: &mut dyn FnMut(RequestView)) -> io::Result<(File, Segment)> {
    let path = dir.join(file_name(day));
    let open = || OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path);
    let mut file = open()?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    if !data.starts_with(HEADER) && !HEADER.starts_with(&data) {
        // 认不出的文件头可能来自别的版本，改名保留，不覆盖。
        drop(file);
        fs::rename(&path, path.with_extension("bad"))?;
        shared.truncated_bytes.fetch_add(data.len() as u64, Relaxed);
        data.clear();
        file = open()?;
    }
    let mut seg = Segment::default();
    let good = if data.len() < HEADER.len() { 0 } else { replay(&data, day, &mut seg, sink) };
    if good < data.len() {
        file.set_len(good as u64)?;
        shared.truncated_bytes.fetch_add((data.len() - good) as u64, Relaxed);
    }
    file.seek(SeekFrom::Start(good as u64))?;
    seg.len = good as u64;
    if good == 0 {
        file.write_all(HEADER)?;
        seg.len = HEADER.len() as u64;
    }
    seg.saved_dict = seg.dict.len();
    seg.saved_time = seg.last_time;
    Ok((file, seg))
}

/// 返回最后一个完好帧结束处的偏移。
fn replay(data: &[u8], day: i64, seg: &mut Segment, sink: &mut dyn FnMut(RequestView)) -> usize {
    let mut r = Reader(&data[HEADER.len()..]);
    let mut good = HEADER.len();
    while let Some(payload) = r.frame() {
        match payload.split_first() {
            Some((&TAG_DICT, s)) => {
                let Ok(s) = std::str::from_utf8(s) else { break };
                seg.intern(s);
            }
            Some((&TAG_RECORD, body)) => {
                let id = (day as u64) << 32 | seg.next_seq;
                let Some(v) = decode(&mut Reader(body), seg, id) else { break };
                seg.next_seq += 1;
                seg.last_time = v.time_ms;
                sink(v);
            }
            _ => break,
        }
        good = data.len() - r.0.len();
    }
    good
}

fn encode(seg: &mut Segment, out: &mut Vec<u8>, p: &mut Vec<u8>, v: &RequestView) {
    p.clear();
    p.push(TAG_RECORD);
    let delta = v.time_ms.wrapping_sub(seg.last_time);
    seg.last_time = v.time_ms;
    put_varint(p, ((delta << 1) ^ (delta >> 63)) as u64);
    p.push(v.protocol as u8);
    p.push(u8::from(v.model_mismatch) | u8::from(v.stream) << 1 | u8::from(v.aborted) << 2);
    put_str(seg, out, p, &v.channel, true);
    put_str(seg, out, p, &v.model, true);
    put_str(seg, out, p, &v.reported_model, true);
    let u = v.usage;
    for n in [
        u64::from(v.status),
        u64::from(v.attempts),
        u64::from(v.gw_us),
        u64::from(v.ttft_ms),
        u64::from(v.duration_ms),
        u.input,
        u.cache_read,
        u.cache_write,
        u.output,
        u.reasoning,
    ] {
        put_varint(p, n);
    }
    put_str(seg, out, p, &v.error, v.error.len() <= DICT_VALUE_MAX);
    for headers in [&v.req_headers, &v.res_headers] {
        put_varint(p, headers.len() as u64);
        for (name, value) in headers {
            put_str(seg, out, p, name, true);
            let lower = name.to_ascii_lowercase();
            let value = match lower.as_str() {
                "date" | "nel" | "report-to" | "set-cookie" => "",
                _ => value.as_str(),
            };
            let volatile = matches!(lower.as_str(), "cf-ray" | "content-length")
                || lower.contains("request-id")
                || lower.contains("trace");
            let stable = value.is_empty() || (!volatile && value.len() <= DICT_VALUE_MAX);
            put_str(seg, out, p, value, stable);
        }
    }
    put_frame(out, p);
}

fn decode(r: &mut Reader<'_>, seg: &Segment, id: u64) -> Option<RequestView> {
    let z = r.varint()?;
    let time_ms = seg.last_time.wrapping_add((z >> 1) as i64 ^ -((z & 1) as i64));
    let protocol = *Protocol::ALL.get(usize::from(r.byte()?))?;
    let flags = r.byte()?;
    let channel = r.string(&seg.dict)?;
    let model = r.string(&seg.dict)?;
    let reported_model = r.string(&seg.dict)?;
    let status = r.varint()? as u16;
    let attempts = r.varint()? as u8;
    let gw_us = r.varint()? as u32;
    let ttft_ms = r.varint()? as u32;
    let duration_ms = r.varint()? as u32;
    let usage = Usage {
        input: r.varint()?,
        cache_read: r.varint()?,
        cache_write: r.varint()?,
        output: r.varint()?,
        reasoning: r.varint()?,
    };
    let error = r.string(&seg.dict)?;
    let req_headers = r.headers(&seg.dict)?;
    let res_headers = r.headers(&seg.dict)?;
    Some(RequestView {
        id,
        time_ms,
        protocol,
        channel,
        model,
        reported_model,
        model_mismatch: flags & 1 != 0,
        status,
        attempts,
        stream: flags & 2 != 0,
        aborted: flags & 4 != 0,
        gw_us,
        ttft_ms,
        duration_ms,
        usage,
        error,
        req_headers,
        res_headers,
    })
}

/// 偶数是字典编号左移一位，奇数是内联长度左移一位加一。
fn put_str(seg: &mut Segment, out: &mut Vec<u8>, p: &mut Vec<u8>, s: &str, dictable: bool) {
    if dictable {
        if let Some(&id) = seg.ids.get(s) {
            put_varint(p, u64::from(id) << 1);
            return;
        }
        if seg.dict.len() < DICT_MAX {
            let mut entry = Vec::with_capacity(s.len() + 1);
            entry.push(TAG_DICT);
            entry.extend_from_slice(s.as_bytes());
            put_frame(out, &entry);
            put_varint(p, (seg.dict.len() as u64) << 1);
            seg.intern(s);
            return;
        }
    }
    put_varint(p, (s.len() as u64) << 1 | 1);
    p.extend_from_slice(s.as_bytes());
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_frame(out: &mut Vec<u8>, payload: &[u8]) {
    put_varint(out, payload.len() as u64);
    out.extend_from_slice(payload);
    out.extend_from_slice(&(crc32(payload) as u16).to_le_bytes());
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| CRC_TABLE[usize::from(c as u8 ^ b)] ^ (c >> 8))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: u64) -> Option<&'a [u8]> {
        let n = usize::try_from(n).ok()?;
        if n > self.0.len() {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn varint(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Some(v);
            }
        }
        None
    }

    fn frame(&mut self) -> Option<&'a [u8]> {
        let len = self.varint()?;
        let payload = self.take(len)?;
        let crc = self.take(2)?;
        (crc == (crc32(payload) as u16).to_le_bytes()).then_some(payload)
    }

    fn string(&mut self, dict: &[String]) -> Option<String> {
        let tag = self.varint()?;
        if tag & 1 == 0 {
            return dict.get(usize::try_from(tag >> 1).ok()?).cloned();
        }
        let bytes = self.take(tag >> 1)?;
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    }

    fn headers(&mut self, dict: &[String]) -> Option<Vec<(String, String)>> {
        let n = self.varint()?;
        let mut out = Vec::new();
        for _ in 0..n {
            out.push((self.string(dict)?, self.string(dict)?));
        }
        Some(out)
    }
}

/// 写一条结论。`dedup_key` 相同的更新原来那条（A3 建表）。
pub fn put_finding(_tx: &Tx<'_>, _finding: &Finding) -> Result<(), DbError> {
    Err(DbError { code: 1, message: "这个版本还没有数据库".into() })
}

/// 请求编号：`max(上次 + 1, 毫秒 << 10)`，小于 2^53，界面的数字存得下。
pub fn next_id() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let floor = (now_ms().max(0) as u64) << 10;
    let next = |last: u64| (last + 1).max(floor);
    next(LAST.update(Relaxed, Relaxed, next))
}

// 公历换算用 Howard Hinnant 的 civil_from_days 算法。
fn file_name(day: i64) -> String {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}.elog")
}

fn file_day(path: &Path) -> Option<i64> {
    let stem = path.file_stem()?.to_str()?;
    if stem.len() != 8 || !stem.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: i64 = stem.parse().ok()?;
    let (y, m, d) = (n / 10_000, n / 100 % 100, n % 100);
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn prune(dir: &Path, today: i64, shared: &Shared) {
    let failed = || {
        shared.write_errors.fetch_add(1, Relaxed);
    };
    let Ok(entries) = fs::read_dir(dir) else { return failed() };
    for entry in entries {
        let Ok(entry) = entry else {
            failed();
            continue;
        };
        let path = entry.path();
        if file_day(&path).is_some_and(|d| d <= today - KEEP_DAYS) && fs::remove_file(&path).is_err() {
            failed();
        }
    }
}

fn refresh_disk(dir: &Path, shared: &Shared) {
    let total = fs::read_dir(dir)
        .and_then(|entries| entries.map(|e| e.and_then(|e| e.metadata()).map(|m| m.len())).sum::<io::Result<u64>>());
    match total {
        Ok(n) => shared.disk_bytes.store(n, Relaxed),
        Err(_) => {
            shared.write_errors.fetch_add(1, Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use hyper::HeaderMap;

    use super::*;
    use crate::types::{ReqFacts, RequestState};

    fn record(n: u32) -> RequestRecord {
        let req = RequestState {
            id: next_id(),
            client: "default".into(),
            protocol: Protocol::Chat,
            operation: 0,
            agent: 0,
            class: 0,
            path: "/chat/completions".into(),
            model: "m".into(),
            facts: ReqFacts::default(),
            login: 0,
            stream: false,
            complete: true,
            body_bytes: 0,
            headers: HeaderMap::new(),
            models: Vec::new(),
        };
        let mut record = RequestRecord::new(req, now_ms(), Arc::default());
        record.status = 200;
        record.gw_us = n;
        record
    }

    fn open(dir: &Path) -> Store {
        Store::open(dir, Arc::new(Secrets::new().unwrap())).unwrap()
    }

    #[test]
    fn torn_tail_is_cut_and_appending_continues() {
        let dir = std::env::temp_dir().join(format!("elainahub-store-{}", std::process::id()));
        let store = open(&dir);
        for n in 0..10 {
            store.submit(record(n));
        }
        store.close();

        let path = fs::read_dir(dir.join("log")).unwrap().next().unwrap().unwrap().path();
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(file.metadata().unwrap().len() - 3).unwrap();
        drop(file);

        let store = open(&dir);
        assert_eq!(store.recent(100, None).len(), 9);
        assert!(store.counters().truncated_bytes > 0);
        store.submit(record(10));
        store.close();

        let store = open(&dir);
        let items = store.recent(100, None);
        let gw: Vec<u32> = items.iter().map(|v| v.gw_us).collect();
        assert_eq!(gw, [10, 8, 7, 6, 5, 4, 3, 2, 1, 0]);
        assert!(items.windows(2).all(|w| w[0].id > w[1].id));
        assert_eq!(store.counters().truncated_bytes, 0);
        store.close();
        fs::remove_dir_all(&dir).unwrap();
    }
}
