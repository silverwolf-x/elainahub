//! 后台部分：按钮、每分钟一次的定时调用、代发请求。都不在转发路径上。
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use elaina_plugin::{TaskView, agent, class, outcome, task};
use http_body_util::BodyExt;
use hyper::header::{ACCEPT_ENCODING, CONTENT_TYPE, HeaderName, HeaderValue};
use hyper::{HeaderMap, Method, Request, Uri};
use serde_json::Value;
use tokio::sync::{Notify, Semaphore};
use tokio::time::error::Elapsed;
use tokio::time::{Instant, MissedTickBehavior, timeout_at};

use super::instance::{Errand, Instance, Op, Reads, Sink, allow, reading};
use crate::accounts::Account;
use crate::config::Channel;
use crate::proxy::operation;
use crate::relay::{Log, millis};
use crate::scan::Scan;
use crate::store::next_id;
use crate::types::{AccountKind, Availability, Origin, Protocol, RequestRecord, RequestState, Transport, Try};
use crate::upload::SendBody;
use crate::upstream::explain;
use crate::{App, now_ms};

const TICK: Duration = Duration::from_secs(60);
/// 代发请求会花钱：每个插件同时至多 4 个，每小时至多 200 个。
const PARALLEL: usize = 4;
const PER_HOUR: u32 = 200;
const HOUR_MS: i64 = 3_600_000;
const SEND_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_REPLY: usize = 1024 * 1024;
/// 失败时留给日志的错误正文。
const MAX_ERROR_BODY: usize = 64 * 1024;

pub struct Sends {
    slots: Semaphore,
    /// 本小时的开始时间和已发个数。
    hour: Mutex<(i64, u32)>,
}

impl Default for Sends {
    fn default() -> Sends {
        Sends { slots: Semaphore::new(PARALLEL), hour: Mutex::default() }
    }
}

impl Sends {
    fn take(&self) -> bool {
        let mut hour = self.hour.lock().unwrap_or_else(PoisonError::into_inner);
        let now = now_ms();
        // 负数是钟走快后又拨了回来。
        if !(0..HOUR_MS).contains(&(now - hour.0)) {
            *hour = (now, 0);
        }
        hour.1 += 1;
        hour.1 <= PER_HOUR
    }
}

/// 一次 `task` 调用的输入。
pub struct Job {
    pub kind: u8,
    pub status: u16,
    pub channel: u32,
    pub account: u32,
    pub name: String,
    pub data: Bytes,
}

impl Job {
    pub fn tick() -> Job {
        Job { kind: task::TICK, status: 0, channel: 0, account: 0, name: String::new(), data: Bytes::new() }
    }
}

/// 在能阻塞的线程上跑一次 `task`，返回按钮的结果。
fn run(app: &Arc<App>, plugin: &Arc<Instance>, job: &Job) -> Result<Value, String> {
    let Some(hook) = plugin.vtable.task else { return Err("这个插件没有后台任务".into()) };
    let view = TaskView {
        size: size_of::<TaskView<'_>>() as u32,
        kind: job.kind,
        status: job.status,
        channel: job.channel,
        account: job.account,
        now_ms: now_ms(),
        name: job.name.as_str().into(),
        data: elaina_plugin::Str::new(&job.data),
    };
    let mut sink = Sink::new(allow::TASK);
    // 不计时：后台任务慢得多，混进来会让平均耗时看不出转发路径的开销。
    reading(Reads::Store(&app.store), || plugin.call(&mut sink, false, false, |this, out| hook(this, &view, out)))?;
    let mut result = Value::Null;
    let mut writes = Vec::new();
    let mut sends = Vec::new();
    let mut renamed = false;
    for op in sink.ops {
        match op {
            Op::Send(tag, errand) => sends.push((tag, errand)),
            Op::Result(value) => result = value,
            Op::Models => renamed = true,
            op => writes.push(op),
        }
    }
    if !writes.is_empty() {
        let (core, manifest) = (plugin.core().clone(), plugin.manifest.clone());
        let saved = match app.store.write(move |tx| Ok(core.save(&manifest, tx, writes))) {
            Ok(saved) => saved,
            Err(e) => Err(format!("写不进日志库：{e}")),
        };
        saved.inspect_err(|why| plugin.complain(why))?;
    }
    if renamed {
        app.rename().inspect_err(|why| plugin.complain(why))?;
    }
    // 先写后发：写不进去就不花钱，回信再快也晚于这次写的行。
    for (tag, errand) in sends {
        tokio::spawn(deliver(app.clone(), plugin.clone(), tag, errand));
    }
    Ok(result)
}

/// 失败都已经记在插件上，调用方只在要告诉用户时才看返回值。
pub async fn blocking(app: Arc<App>, plugin: Arc<Instance>, job: Job) -> Result<Value, String> {
    let worker = plugin.clone();
    tokio::task::spawn_blocking(move || run(&app, &worker, &job)).await.unwrap_or_else(|e| {
        let why = format!("后台任务没有跑完：{e}");
        plugin.complain(&why);
        Err(why)
    })
}

/// 用户按了按钮。
pub async fn action(app: Arc<App>, plugin: Arc<Instance>, name: &str, args: &str) -> Result<Value, String> {
    let data = Bytes::copy_from_slice(args.as_bytes());
    blocking(app, plugin, Job { kind: task::ACTION, name: name.to_owned(), data, ..Job::tick() }).await
}

/// 每分钟叫一次写了 `tick = true` 的插件。`migrated` 表示有插件的表刚建好：第一次马上叫，不等下一分钟。
/// 程序退出后自己结束。
pub async fn ticker(app: Weak<App>, migrated: Arc<Notify>) {
    // 第一次只由 `migrated` 叫：同时叫两次，后一次会误报上一次没跑完。
    let mut minute = tokio::time::interval_at(Instant::now() + TICK, TICK);
    minute.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let everyone = tokio::select! {
            _ = minute.tick() => true,
            () = migrated.notified() => false,
        };
        let Some(app) = app.upgrade() else { return };
        for plugin in app.snapshot().plugins.feeding() {
            // 失败已经记在插件上。
            tokio::spawn(super::feed::run(app.clone(), plugin, false));
        }
        for plugin in app.snapshot().plugins.ticking() {
            let first = !plugin.ticked.swap(true, Relaxed);
            if !first && !everyone {
                continue;
            }
            if plugin.ticking.swap(true, Relaxed) {
                plugin.complain("上一次定时任务还没有结束，这次跳过");
                continue;
            }
            let app = app.clone();
            tokio::spawn(async move {
                let _ = blocking(app, plugin.clone(), Job::tick()).await;
                plugin.ticking.store(false, Relaxed);
            });
        }
    }
}

/// 代发一个请求，把回信交还给插件。
async fn deliver(app: Arc<App>, plugin: Arc<Instance>, tag: String, errand: Errand) {
    let slot = match plugin.sends.slots.acquire().await {
        Ok(slot) => slot,
        Err(e) => return plugin.complain(&e.to_string()),
    };
    // 用户可能已经关掉它，或在排队期间换了版本：回信还会送到，但不能再花钱。
    if !app.snapshot().plugins.is_live(&plugin) {
        return plugin.unsent();
    }
    let sent = async {
        if !plugin.sends.take() {
            return Err(format!("一小时内已代发 {PER_HOUR} 个请求，不再发"));
        }
        send(&app, &plugin, &errand).await
    };
    let (status, data) = match sent.await {
        Ok((status, body)) => (status, body),
        Err(why) => (0, why.into()),
    };
    drop(slot);
    // 上游可能把凭据原样写进错误正文。
    let data = app.secrets.mask(String::from_utf8_lossy(&data).into_owned()).into();
    let job = Job { kind: task::REPLY, status, channel: errand.channel, account: errand.account, name: tag, data };
    if !plugin.stopped() {
        let _ = blocking(app, plugin, job).await;
    }
}

fn protocol_of(path: &str) -> Option<Protocol> {
    if path.starts_with("/chat/") {
        Some(Protocol::Chat)
    } else if path.starts_with("/responses") {
        Some(Protocol::Responses)
    } else if path.starts_with("/messages") {
        Some(Protocol::Messages)
    } else if path.starts_with("/models/") && path.contains(':') {
        Some(Protocol::Gemini)
    } else {
        None
    }
}

/// `id` 是 0 时用渠道里第一个启用的、网关有凭据的账号。
fn account(app: &App, channel: &Channel, id: u32) -> Result<Arc<Account>, &'static str> {
    let mine = channel.accounts.iter().filter(|a| if id == 0 { a.enabled } else { a.id == id });
    let mut mine = mine.filter_map(|a| app.pool.get(a.id)).peekable();
    mine.peek().ok_or(if id == 0 { "渠道里没有启用的账号" } else { "渠道里没有这个账号" })?;
    mine.find(|a| a.kind != AccountKind::ClientLogin).ok_or("这个账号用客户端自己的登录，网关没有凭据")
}

/// 要发的推理请求的日志，和客户端的一样记：它花了钱，花费估算和账单核对要看得到。
/// 在 Drop 里交，发到一半退出也在。请求头由调用方在发送前填。O(正文长度)。
fn log(
    app: &Arc<App>,
    plugin: &Instance,
    errand: &Errand,
    (channel, account, protocol): (&Channel, &Account, Protocol),
    body: &Bytes,
) -> Log {
    let path = errand.path.split('?').next().unwrap_or_default();
    let mut scan = Scan::new(protocol == Protocol::Gemini);
    // 读不懂的正文也照发，只是记录里少几项。
    let _ = scan.feed(body);
    let named = match protocol {
        Protocol::Gemini => path.trim_start_matches("/models/").rsplit_once(':').map(|(name, _)| name.to_owned()),
        _ => scan.model().map(|(name, _)| name.clone()),
    };
    let model = named.unwrap_or_else(|| errand.model.clone());
    let req = RequestState {
        id: next_id(),
        client: "".into(),
        protocol,
        operation: operation(path),
        agent: agent::OTHER,
        class: class::UNKNOWN,
        path: path.to_owned(),
        model: model.clone(),
        facts: scan.facts(&app.secrets),
        stream: scan.stream() || path.ends_with(":streamGenerateContent"),
        complete: true,
        body_bytes: body.len() as u64,
        headers: HeaderMap::new(),
        login: 0,
        models: Vec::new(),
    };
    let snapshot = app.snapshot();
    let official = snapshot.routes.index.official(&model).cloned();
    let mut record = RequestRecord::new(req, now_ms(), snapshot.plugins.clone());
    record.origin = Some(Origin { plugin: plugin.id().into(), replay_of: errand.replay_of });
    record.tries.push(Try {
        seq: 1,
        channel_id: channel.id,
        account_id: account.id,
        channel: channel.name.as_str().into(),
        account: account.config().label.as_str().into(),
        protocol,
        transport: Transport::Http,
        model_sent: model,
        status: 0,
        duration_ms: 0,
        ttft_ms: None,
        rule: 0,
        official,
        why: "plugin",
        body_bytes: body.len() as u64,
        req_headers: HeaderMap::new(),
        res_headers: HeaderMap::new(),
        events: Vec::new(),
        partial: false,
        turnstate_removed: false,
        losses: Vec::new(),
    });
    Log::new(app.clone(), record, Instant::now())
}

/// 上游给了什么。`whole` 是收完了，`why` 是没能收完的原因。
fn note(log: &mut Log, status: u16, headers: HeaderMap, body: &Bytes, whole: bool, why: Option<&String>) {
    let took = millis(log.start);
    let ok = (200..300).contains(&status);
    let record = log.record();
    record.status = status;
    record.outcome = match (ok, whole) {
        (true, true) => outcome::OK,
        (true, false) => outcome::INCOMPLETE,
        (false, _) => outcome::ERROR,
    };
    if let Some(why) = why {
        record.error.clone_from(why);
    } else if !ok {
        record.error_body = body.slice(..body.len().min(MAX_ERROR_BODY));
    }
    let this = log.this();
    this.status = status;
    this.duration_ms = took;
    if headers.get(CONTENT_TYPE).is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream")) {
        this.transport = Transport::Sse;
    }
    this.res_headers = headers;
    this.events = vec![body.clone()];
    this.partial = !whole;
}

/// 发往这个渠道自己的地址，走它自己的代理，凭据由账号模块给出。不影响冷却。
async fn send(app: &Arc<App>, plugin: &Instance, errand: &Errand) -> Result<(u16, Bytes), String> {
    let until = Instant::now() + SEND_TIMEOUT;
    let late = |_: Elapsed| format!("{} 秒没有收完响应", SEND_TIMEOUT.as_secs());
    let channel = app.config().channels.iter().find(|c| c.id == errand.channel).cloned().ok_or("渠道不存在")?;
    let account = account(app, &channel, errand.account)?;
    let wanted = protocol_of(&errand.path);
    let mut usable = channel.discovery.endpoints.iter().filter(|e| e.status != Availability::No);
    let endpoint = usable.find(|e| wanted.is_none_or(|p| p == e.protocol)).ok_or("渠道没有这种接口")?;
    let prefix = if wanted.is_some() { &endpoint.prefix } else { &channel.discovery.base_url };
    let uri: Uri =
        format!("{}{}", prefix.trim_end_matches('/'), errand.path).parse().map_err(|e| format!("上游地址无效：{e}"))?;

    let mut body = errand.body.clone();
    if let Some(fields) = body.as_object_mut()
        && !errand.model.is_empty()
        && wanted.is_some_and(|p| p != Protocol::Gemini)
    {
        fields.entry("model").or_insert_with(|| errand.model.as_str().into());
    }
    let (method, body) = match body {
        Value::Null => (Method::GET, Bytes::new()),
        Value::String(raw) => (Method::POST, raw.into()),
        body => (Method::POST, body.to_string().into()),
    };
    let mut headers = HeaderMap::new();
    headers.extend(errand.headers.iter().cloned());
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    if endpoint.protocol == Protocol::Messages {
        let version = headers.entry(HeaderName::from_static("anthropic-version"));
        version.or_insert(HeaderValue::from_static("2023-06-01"));
    }
    let client = app.upstreams.for_account(&channel, &account)?;
    let auth = timeout_at(until, app.pool.auth(&account)).await.map_err(late)?.map_err(|e| e.to_string())?;
    // 余额之类的查询不花钱，不记。
    let mut log = wanted.map(|protocol| log(app, plugin, errand, (&channel, &account, protocol), &body));
    auth.apply(endpoint.protocol, &mut headers);
    crate::outgoing::wire_headers(&uri.to_string(), Some(body.len() as u64), &mut headers);
    if let Some(log) = &mut log {
        log.this().req_headers = headers.clone();
    }
    let mut request = Request::new(SendBody::from(body));
    *request.method_mut() = method;
    *request.uri_mut() = uri;
    *request.headers_mut() = headers;

    let (mut status, mut head, mut all, mut whole) = (0, HeaderMap::new(), BytesMut::new(), false);
    let exchange = async {
        let response = client.request(request).await.map_err(|e| format!("上游连接失败：{}", explain(&e)))?;
        let (parts, mut incoming) = response.into_parts();
        status = parts.status.as_u16();
        head = parts.headers;
        while let Some(frame) = incoming.frame().await {
            if let Ok(chunk) = frame.map_err(|e| format!("读响应失败：{e}"))?.into_data() {
                all.extend_from_slice(&chunk);
            }
            if all.len() >= MAX_REPLY {
                all.truncate(MAX_REPLY);
                return Ok(());
            }
        }
        whole = true;
        Ok::<(), String>(())
    };
    let done = timeout_at(until, exchange).await.unwrap_or_else(|e| Err(late(e)));
    let all = all.freeze();
    if let Some(log) = &mut log {
        note(log, status, head, &all, whole, done.as_ref().err());
    }
    done.map(|()| (status, all))
}
