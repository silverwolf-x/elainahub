//! 一个运行中的插件：调用、收下它交出的操作、计数、出错自动停用。
use std::cell::Cell as Local;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use elaina_plugin::{Host, List, Out, Str, This, VTable, Value, op, status};
use hyper::header::{HeaderName, HeaderValue};
use serde::de::Error;
use serde::{Deserialize, Deserializer};

use super::manifest::{Manifest, OnError};
use super::table::{self, Cell};
use super::{Core, Reply};
use crate::now_ms;
use crate::said::Said;
use crate::store::Store;
use crate::store::redact::is_secret;
use crate::store::sqlite::Db;
use crate::types::Finding;

/// 时间窗内出错这么多次就停用。
const STRIKES: usize = 3;
const STRIKE_WINDOW_MS: i64 = 10 * 60 * 1000;
/// 热路径上一次调用超过它就算出错。只在抽样到时才量。
const SLOW: Duration = Duration::from_millis(100);

/// 插件不能设的头：凭据由主程序注入，其余由连接层自己写。
const NOT_SETTABLE: [&str; 16] = [
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-goog-api-key",
    "cookie",
    "host",
    "content-length",
    "accept-encoding",
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// `op::SEND` 的正文：插件托主程序代发的请求。
#[derive(Deserialize)]
pub struct Errand {
    pub channel: u32,
    #[serde(default)]
    pub account: u32,
    #[serde(default)]
    pub model: String,
    pub path: String,
    #[serde(default)]
    pub body: serde_json::Value,
    #[serde(default, deserialize_with = "extra_headers")]
    pub headers: Vec<(HeaderName, HeaderValue)>,
}

/// 有一个不能设，整个请求就不发，免得插件以为它带上了。
fn extra_headers<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<(HeaderName, HeaderValue)>, D::Error> {
    let given = BTreeMap::<String, String>::deserialize(from)?;
    let one = |(name, value): (String, String)| {
        let name = settable(name.as_bytes()).map_err(|_| format!("header not allowed: {name}"))?;
        if is_secret(name.as_str()) || name.as_str().starts_with("proxy-") {
            return Err(format!("header not allowed: {name}"));
        }
        let value = HeaderValue::from_str(&value).map_err(|_| format!("bad header value: {name}"))?;
        Ok((name, value))
    };
    given.into_iter().map(one).collect::<Result<_, String>>().map_err(D::Error::custom)
}

fn header_name(name: &[u8]) -> Result<HeaderName, String> {
    HeaderName::from_bytes(name).map_err(|_| {
        let name = String::from_utf8_lossy(name).into_owned();
        super::coded(Said::new("error.plugin.header_name").with("name", name))
    })
}

/// 插件能设的头名。
fn settable(name: &[u8]) -> Result<HeaderName, String> {
    let name = header_name(name)?;
    if NOT_SETTABLE.contains(&name.as_str()) {
        Err(super::coded(Said::new("error.plugin.header_forbidden").with("name", name.as_str())))
    } else {
        Ok(name)
    }
}

/// 复制过来、已检查过形状的操作。
pub enum Op {
    Model(String),
    Identity(u8),
    Respond(Reply),
    Avoid(u64, Box<str>),
    RemoveHeader(HeaderName),
    SetHeader(HeaderName, HeaderValue),
    Bytes(Bytes, u64),
    RestorePath(String, String),
    Loss(Box<str>),
    RuleHit(Box<str>),
    DenyBody(Box<str>),
    Effort(Box<str>),
    Row(String, Vec<Cell>),
    Finding(Finding),
    Notify(String, String),
    Send(String, Errand),
    Result(serde_json::Value),
    /// 有没有原来缺价、现在有价的写法。
    Models(bool),
}

/// 各钩子能用的操作，按编号的位。
pub mod allow {
    use elaina_plugin::op;

    pub const NONE: u32 = 0;
    pub const REQUEST: u32 =
        1 << op::MODEL | 1 << op::IDENTITY | 1 << op::RESPOND;
    pub const PICK: u32 = 1 << op::AVOID;
    pub const BODY: u32 = 1 << op::BYTES | 1 << op::RULE_HIT | 1 << op::DENY_BODY;
    pub const OUTBOUND: u32 = 1 << op::REMOVE_HEADER | 1 << op::SET_HEADER;
    pub const WIRE: u32 = 1 << op::RESTORE_PATH | OUTBOUND | 1 << op::BYTES | 1 << op::DENY_BODY;
    pub const CONVERT: u32 = 1 << op::BYTES | 1 << op::LOSS | 1 << op::EFFORT;
    pub const RECORD: u32 = 1 << op::ROW | 1 << op::FINDING | 1 << op::NOTIFY;
    pub const MODELS: u32 = 1 << op::RESULT;
    pub const TASK: u32 = RECORD | 1 << op::SEND | 1 << op::RESULT | 1 << op::MODELS;
}

/// 接住一次调用里插件交出的东西。没有操作时不分配。
pub struct Sink {
    allowed: u32,
    pub ops: Vec<Op>,
    error: Option<String>,
    panicked: bool,
    refused: Vec<String>,
}

impl Sink {
    pub fn new(allowed: u32) -> Sink {
        Sink { allowed, ops: Vec::new(), error: None, panicked: false, refused: Vec::new() }
    }

    fn out(&mut self) -> Out {
        Out { ctx: ptr::from_mut(self).cast(), put }
    }
}

extern "C" fn put(ctx: *mut c_void, code: u32, n: u64, a: Str<'_>, b: Str<'_>) {
    // SAFETY: `ctx` 来自 `Sink::out`，只在那次调用期间交给插件。
    let sink = unsafe { &mut *ctx.cast::<Sink>() };
    if code == op::ERROR {
        sink.error = Some(a.text().map_or_else(|| super::coded(Said::new("error.plugins.no_reason")), str::to_owned));
        sink.panicked |= n == 1;
    } else if code >= u32::BITS || sink.allowed & (1 << code) == 0 {
        sink.refused.push(super::coded(Said::new("error.plugin.bad_op").with("n", code)));
    } else {
        match read(code, n, a, b) {
            Ok(op) => sink.ops.push(op),
            Err(why) => sink.refused.push(why),
        }
    }
}

fn read(code: u32, n: u64, a: Str<'_>, b: Str<'_>) -> Result<Op, String> {
    fn text<'a>(value: Str<'a>, what: &str) -> Result<&'a str, String> {
        value.text().ok_or_else(|| super::coded(Said::new("error.plugin.not_text").with("name", what)))
    }
    Ok(match code {
        op::MODEL => match text(a, "model")? {
            "" => return Err(super::coded(Said::new("error.plugin.empty_model"))),
            name => Op::Model(name.to_owned()),
        },
        op::IDENTITY => Op::Identity(n as u8),
        op::RESPOND => Op::Respond(Reply {
            status: u16::try_from(n).ok().filter(|s| (200..600).contains(s)).ok_or_else(|| super::coded(Said::new("error.plugin.bad_status").with("n", n)))?,
            content_type: text(a, "content-type")?.to_owned(),
            body: Bytes::copy_from_slice(b.bytes().unwrap_or_default()),
        }),
        op::AVOID => Op::Avoid(n, text(a, "reason")?.into()),
        op::REMOVE_HEADER => Op::RemoveHeader(header_name(a.bytes().unwrap_or_default())?),
        op::SET_HEADER => {
            let name = settable(a.bytes().unwrap_or_default())?;
            let value = HeaderValue::from_bytes(b.bytes().unwrap_or_default());
            let value = value.map_err(|_| super::coded(Said::new("error.plugin.header_value").with("name", name.as_str())))?;
            Op::SetHeader(name, value)
        }
        op::BYTES => Op::Bytes(Bytes::copy_from_slice(a.bytes().unwrap_or_default()), n),
        op::RESTORE_PATH => Op::RestorePath(text(a, "alias")?.into(), text(b, "path")?.into()),
        op::LOSS => Op::Loss(text(a, "path")?.into()),
        op::RULE_HIT => Op::RuleHit(text(a, "rule")?.into()),
        op::DENY_BODY => Op::DenyBody(text(a, "rule")?.into()),
        op::EFFORT => Op::Effort(text(a, "effort")?.into()),
        op::ROW => {
            let row = elaina_plugin::shell::values(b, n).ok_or_else(|| super::coded(Said::new("error.plugin.row_length")))?;
            Op::Row(text(a, "table")?.to_owned(), row.iter().map(Cell::copy).collect::<Result<_, _>>()?)
        }
        op::FINDING => {
            let finding: Finding =
                serde_json::from_slice(a.bytes().unwrap_or_default()).map_err(|e| super::coded(Said::new("error.plugin.unreadable").with("detail", e.to_string())))?;
            finding.verdict.check().map_err(super::coded)?;
            Op::Finding(finding)
        }
        op::NOTIFY => Op::Notify(text(a, "title")?.to_owned(), text(b, "body")?.to_owned()),
        op::SEND => {
            let send: Errand =
                serde_json::from_slice(b.bytes().unwrap_or_default()).map_err(|e| super::coded(Said::new("error.plugin.unreadable").with("detail", e.to_string())))?;
            if !send.path.starts_with('/') {
                return Err(super::coded(Said::new("error.plugin.send_path")));
            }
            Op::Send(text(a, "tag")?.to_owned(), send)
        }
        op::RESULT => {
            Op::Result(serde_json::from_slice(a.bytes().unwrap_or_default()).map_err(|e| super::coded(Said::new("error.plugin.unreadable").with("detail", e.to_string())))?)
        }
        op::MODELS => Op::Models(n != 0),
        _ => return Err(super::coded(Said::new("error.plugin.bad_op").with("n", code))),
    })
}

/// `Host::query` 这时该读哪里。
#[derive(Clone, Copy)]
pub enum Reads<'a> {
    /// 写线程，读得到同一批里刚写的行。
    Writer(&'a Db),
    /// 后台任务，用只读连接。
    Store(&'a Store),
}

thread_local! {
    static READS: Local<Option<Reads<'static>>> = const { Local::new(None) };
}

/// 在 `work` 期间允许插件查询。
pub fn reading<T>(from: Reads<'_>, work: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            READS.set(None);
        }
    }
    // SAFETY: 只延长到 `work` 返回为止，`Reset` 保证之后没人再读得到它。
    READS.set(Some(unsafe { std::mem::transmute::<Reads<'_>, Reads<'static>>(from) }));
    let _reset = Reset;
    work()
}

/// `Host::ctx` 指向它。
struct Handle {
    core: Arc<Core>,
    id: String,
}

extern "C" fn log(ctx: *const c_void, level: u8, text: Str<'_>) {
    // SAFETY: `ctx` 是实例自己的 `Handle`，比实例活得久。
    let handle = unsafe { &*ctx.cast::<Handle>() };
    let level = match level {
        0 => "info",
        1 => "warn",
        _ => "error",
    };
    handle.core.event(&handle.id, level, "", text.text().unwrap_or("?"));
}

extern "C" fn query(_ctx: *const c_void, sql: Str<'_>, args: List<'_, Value<'_>>, rows: Out) -> u8 {
    let run = |db: &Db| table::query(db, sql.text().unwrap_or_default(), args.items(), &rows);
    let result = match READS.get() {
        None => Err(super::coded(Said::new("error.plugin.not_in_hook"))),
        Some(Reads::Writer(db)) => run(db),
        Some(Reads::Store(store)) => store.read(|db| Ok(run(db))).unwrap_or_else(|e| Err(e.to_string())),
    };
    match result {
        Ok(()) => status::OK,
        Err(why) => {
            rows.put(op::ERROR, 0, why.as_str().into(), Str::NONE);
            status::FAILED
        }
    }
}

extern "C" fn channels(ctx: *const c_void, out: Out) {
    // SAFETY: `ctx` 是实例自己的 `Handle`，比实例活得久。
    let handle = unsafe { &*ctx.cast::<Handle>() };
    let told = match READS.get() {
        None => Err(super::coded(Said::new("error.plugin.not_in_hook"))),
        Some(_) => handle.core.channels(),
    };
    let (code, text) = told.map_or_else(|why| (op::ERROR, why), |json| (op::RESULT, json));
    out.put(code, 0, text.as_str().into(), Str::NONE);
}

/// 插件目录的上一层就是数据目录。
fn data_dir<'a>(ctx: *const c_void) -> Result<&'a std::path::Path, String> {
    // SAFETY: `ctx` 是实例自己的 `Handle`，比实例活得久；返回值只在这次调用里用。
    let handle = unsafe { &*ctx.cast::<Handle>() };
    handle.core.dir.parent().ok_or_else(|| "no data directory".to_owned())
}

extern "C" fn keep_image(ctx: *const c_void, url: Str<'_>, seal: Str<'_>, out: Out) {
    let (url, seal) = (url.text().unwrap_or_default(), seal.text().unwrap_or_default());
    match data_dir(ctx).and_then(|dir| crate::images::keep(dir, url, seal)) {
        Ok(path) => out.put(op::RESULT, 0, path.display().to_string().as_str().into(), Str::NONE),
        Err(why) => out.put(op::ERROR, 0, why.as_str().into(), Str::NONE),
    }
}

extern "C" fn load_image(ctx: *const c_void, name: Str<'_>, out: Out) {
    match data_dir(ctx).and_then(|dir| crate::images::load(dir, name.text().unwrap_or_default())) {
        Ok((url, seal)) => out.put(op::RESULT, 0, url.as_str().into(), seal.as_str().into()),
        Err(why) => out.put(op::ERROR, 0, why.as_str().into(), Str::NONE),
    }
}

#[derive(Default)]
struct Trouble {
    last_error: String,
    last_error_ms: i64,
    warning: String,
    /// 配置里的设置没收下、正按默认设置运行时的原因；换上好设置就清空。
    defaults: String,
    /// 最近几次出错的时间。
    strikes: [i64; STRIKES],
}

pub struct Instance {
    pub manifest: Arc<Manifest>,
    /// 外部文件的 SHA-256。内置的是空串。
    pub sha256: String,
    pub vtable: VTable,
    pub this: This,
    pub settings: Mutex<serde_json::Value>,
    stopped: AtomicBool,
    pub calls: AtomicU64,
    pub errors: AtomicU64,
    /// 被拒绝、被忽略或撞车的操作数。
    pub ignored: AtomicU64,
    samples: AtomicU64,
    nanos: AtomicU64,
    trouble: Mutex<Trouble>,
    /// 表已经建好。在这之前不叫定时任务，它一查表就会出错。
    pub ready: AtomicBool,
    /// 叫过定时任务。
    pub ticked: AtomicBool,
    /// 正在跑定时任务。
    pub ticking: AtomicBool,
    /// 正在下载。
    pub feeding: tokio::sync::Mutex<()>,
    pub sends: super::task::Sends,
    /// 放在最后：实例销毁之后才能释放。
    handle: Box<Handle>,
}

// SAFETY: `this` 指向插件的实例，契约要求它能被多个线程同时使用。
unsafe impl Send for Instance {}
// SAFETY: 同上。
unsafe impl Sync for Instance {}

impl Instance {
    pub fn create(
        core: &Arc<Core>,
        manifest: Arc<Manifest>,
        vtable: VTable,
        sha256: String,
        settings: serde_json::Value,
    ) -> Result<Instance, String> {
        let handle = Box::new(Handle { core: core.clone(), id: manifest.id.clone() });
        let ctx = (&raw const *handle).cast();
        let host = Host { ctx, log, query, channels, keep_image, load_image };
        let mut sink = Sink::new(allow::NONE);
        let this = (vtable.create)(&host, settings.to_string().as_str().into(), &sink.out());
        if this.is_null() {
            return Err(sink.error.take().unwrap_or_else(|| super::coded(Said::new("error.plugins.no_reason"))));
        }
        Ok(Instance {
            manifest,
            sha256,
            vtable,
            this,
            settings: Mutex::new(settings),
            stopped: AtomicBool::new(false),
            calls: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            ignored: AtomicU64::new(0),
            samples: AtomicU64::new(0),
            nanos: AtomicU64::new(0),
            trouble: Mutex::default(),
            ready: AtomicBool::new(false),
            ticked: AtomicBool::new(false),
            ticking: AtomicBool::new(false),
            feeding: tokio::sync::Mutex::default(),
            sends: super::task::Sends::default(),
            handle,
        })
    }

    pub fn id(&self) -> &str {
        &self.manifest.id
    }

    pub(super) fn core(&self) -> &Arc<Core> {
        &self.handle.core
    }

    fn trouble(&self) -> MutexGuard<'_, Trouble> {
        self.trouble.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Relaxed)
    }

    pub fn must_not_skip(&self) -> bool {
        self.manifest.on_error == OnError::Fail
    }

    pub fn last_error(&self) -> String {
        self.trouble().last_error.clone()
    }

    pub fn last_error_ms(&self) -> i64 {
        self.trouble().last_error_ms
    }

    pub fn warning(&self) -> String {
        self.trouble().warning.clone()
    }

    pub fn mean_ns(&self) -> u64 {
        self.nanos.load(Relaxed).checked_div(self.samples.load(Relaxed)).unwrap_or(0)
    }

    /// 正按默认设置运行的原因；没有就是空串。
    pub fn defaults(&self) -> String {
        self.trouble().defaults.clone()
    }

    pub fn run_on_defaults(&self, why: &str) {
        why.clone_into(&mut self.trouble().defaults);
    }

    /// 记一次不算出错的问题：操作被拒绝或撞车。
    pub fn refuse(&self, why: String) {
        self.ignored.fetch_add(1, Relaxed);
        self.trouble().warning = why;
    }

    /// 只给用户看，不计入停用。
    pub fn complain(&self, why: &str) {
        self.errors.fetch_add(1, Relaxed);
        let mut trouble = self.trouble();
        why.clone_into(&mut trouble.last_error);
        trouble.last_error_ms = now_ms();
    }

    /// 停用之后要代发的请求。实例可能已经不在插件页上，所以也写进事件列表。
    pub fn unsent(&self) {
        let why = super::coded(Said::new("error.plugins.unsent"));
        self.complain(&why);
        self.handle.core.event(self.id(), "warn", "", &why);
    }

    /// 计一次出错。时间窗内满了就停用。
    fn strike(&self, why: &str) {
        self.complain(why);
        if self.must_not_skip() {
            return;
        }
        let now = now_ms();
        let mut trouble = self.trouble();
        trouble.strikes.rotate_left(1);
        trouble.strikes[STRIKES - 1] = now;
        // 初值 0 代表没有出过错。
        if trouble.strikes[0] == 0 || now - trouble.strikes[0] > STRIKE_WINDOW_MS {
            return;
        }
        drop(trouble);
        if !self.stopped.swap(true, Relaxed) {
            let minutes = STRIKE_WINDOW_MS / 60_000;
            let why = super::said(self.id(), why);
            let reason = super::coded(Said::new("error.plugins.auto_stopped").with("minutes", minutes).with("n", STRIKES).with("why", why));
            self.handle.core.stop(self.id(), &reason);
        }
    }

    /// 调用一次钩子。`timed` 是抽样到了要计时，`hot` 是在转发路径上。
    /// 失败和 panic 是 `Err`，这次交出的操作作废。
    pub fn call(
        &self,
        sink: &mut Sink,
        timed: bool,
        hot: bool,
        run: impl FnOnce(This, &Out) -> u8,
    ) -> Result<(), String> {
        self.calls.fetch_add(1, Relaxed);
        let started = timed.then(Instant::now);
        let code = run(self.this, &sink.out());
        if let Some(took) = started.map(|s| s.elapsed()) {
            self.samples.fetch_add(1, Relaxed);
            self.nanos.fetch_add(took.as_nanos() as u64, Relaxed);
            if hot && took > SLOW {
                let ms = took.as_millis() as u64;
                self.strike(&super::coded(Said::new("error.plugins.slow").with("n", ms)));
            }
        }
        let strict = matches!(sink.allowed, allow::BODY | allow::WIRE);
        let rejected = strict.then(|| sink.refused.first().cloned()).flatten();
        sink.refused.drain(..).for_each(|why| self.refuse(why));
        let error = sink.error.take().or(rejected);
        if code == status::OK && (!strict || error.is_none()) {
            if let Some(why) = error {
                self.complain(&why);
            }
            return Ok(());
        }
        sink.ops.clear();
        let why = error.unwrap_or_else(|| super::coded(Said::new("error.plugins.no_reason")));
        // 转换报错多半是这个请求本来就转不了，由调用方处理，不算插件的错。
        if sink.allowed != allow::CONVERT || sink.panicked {
            self.strike(&why);
        }
        Err(why)
    }

    pub(super) fn has_settings(&self, settings: &serde_json::Value) -> bool {
        *self.settings.lock().unwrap_or_else(PoisonError::into_inner) == *settings
    }

    /// 换设置。失败时插件继续用旧的。
    pub fn configure(&self, settings: serde_json::Value) -> Result<(), String> {
        let mut current = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
        if *current == settings {
            self.trouble().defaults.clear();
            return Ok(());
        }
        let mut sink = Sink::new(allow::NONE);
        let code = (self.vtable.configure)(self.this, settings.to_string().as_str().into(), &sink.out());
        if code != status::OK {
            let why = sink.error.take().unwrap_or_else(|| super::coded(Said::new("error.plugins.no_reason")));
            let why = super::said(self.id(), &why);
            return Err(super::coded(Said::new("error.plugins.settings_failed").with("why", why)));
        }
        *current = settings;
        self.trouble().defaults.clear();
        Ok(())
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if (self.vtable.destroy)(self.this) != status::OK {
            self.handle.core.event(&self.handle.id, "error", "", &super::coded(Said::new("error.plugin.close")));
        }
    }
}
