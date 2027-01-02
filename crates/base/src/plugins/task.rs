//! 后台部分：按钮、每分钟一次的定时调用、代发请求。都不在转发路径上。
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use bytes::Bytes;
use elaina_plugin::{TaskView, task};
use hyper::header::{ACCEPT_ENCODING, CONTENT_TYPE, HeaderName, HeaderValue};
use hyper::{HeaderMap, Method, Request, Uri};
use serde_json::Value;
use tokio::sync::{Notify, Semaphore};
use tokio::time::{Instant, MissedTickBehavior, timeout};

use super::{PRICES, coded};
use super::instance::{Errand, Instance, Op, Reads, Sink, allow, reading};
use crate::accounts::Account;
use crate::accounts::oauth;
use crate::channels::discover;
use crate::config::Channel;
use crate::forward::upload::SendBody;
use crate::said::Said;
use crate::store::ledger::{self, Payer};
use crate::types::{AccountKind, Availability, Origin, Protocol};
use crate::{App, now_ms};

const TICK: Duration = Duration::from_secs(60);
/// 代发请求会花钱：每个插件同时至多 4 个，每小时至多 200 个。
const PARALLEL: usize = 4;
const PER_HOUR: u32 = 200;
const HOUR_MS: i64 = 3_600_000;
const SEND_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_REPLY: usize = 1024 * 1024;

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

/// 插件刚建好、还没进快照时交给它一份存盘的下载文件，当场跑完。归类在快照生成时取，这里不用管。
pub fn boot(plugin: &Instance, name: &str, data: Bytes) -> Result<Value, String> {
    let job = Job { kind: task::FEED, name: name.to_owned(), data, ..Job::tick() };
    let sink = invoke(plugin, &job)?;
    Ok(sink.ops.into_iter().find_map(|op| if let Op::Result(v) = op { Some(v) } else { None }).unwrap_or_default())
}

fn invoke(plugin: &Instance, job: &Job) -> Result<Sink, String> {
    let Some(hook) = plugin.vtable.task else { return Err(coded(Said::new("error.plugin.no_task"))) };
    let view = TaskView {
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
    plugin.call(&mut sink, false, false, |this, out| hook(this, &view, out))?;
    Ok(sink)
}

/// 在能阻塞的线程上跑一次 `task`，返回按钮的结果。
fn run(app: &Arc<App>, plugin: &Arc<Instance>, job: &Job) -> Result<Value, String> {
    let sink = reading(Reads::Store(&app.store), || invoke(plugin, job))?;
    let mut result = Value::Null;
    let mut writes = Vec::new();
    let mut sends = Vec::new();
    let (mut renamed, mut recost) = (false, false);
    for op in sink.ops {
        match op {
            Op::Send(tag, errand) => sends.push((tag, errand)),
            Op::Result(value) => result = value,
            Op::Models(priced) => {
                renamed = true;
                recost |= priced;
            }
            op => writes.push(op),
        }
    }
    if !writes.is_empty() {
        let (core, manifest) = (plugin.core().clone(), plugin.manifest.clone());
        let saved = match app.store.write(move |tx| Ok(core.save(&manifest, tx, writes))) {
            Ok(saved) => saved,
            Err(e) => Err(coded(Said::new("error.plugin.log_write").with("detail", e.to_string()))),
        };
        saved.inspect_err(|why| plugin.complain(why))?;
    }
    if renamed {
        app.rename().inspect_err(|why| plugin.complain(why))?;
        if recost && plugin.id() == PRICES {
            app.store.recost();
        }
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
        let why = coded(Said::new("error.plugin.task_died").with("detail", e.to_string()));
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
                plugin.complain(&coded(Said::new("error.plugin.tick_busy")));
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
            return Err(coded(Said::new("error.plugin.quota").with("n", PER_HOUR)));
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
fn account(app: &App, channel: &Channel, id: u32) -> Result<Arc<Account>, String> {
    let mine = channel.accounts.iter().filter(|a| if id == 0 { a.enabled } else { a.id == id });
    let mut mine = mine.filter_map(|a| app.pool.get(a.id)).peekable();
    mine.peek().ok_or_else(|| {
        coded(Said::new(if id == 0 { "error.plugin.no_enabled_account" } else { "error.account_missing" }))
    })?;
    mine.find(|a| a.kind != AccountKind::ClientLogin).ok_or_else(|| coded(Said::new("error.plugin.client_login")))
}

/// 密钥账号走渠道地址，登录账号走官方地址。凭据由账号模块给出。不影响冷却。
async fn send(app: &Arc<App>, plugin: &Instance, errand: &Errand) -> Result<(u16, Bytes), String> {
    let channel = app.config().channels.iter().find(|c| c.id == errand.channel).cloned().ok_or_else(|| coded(Said::new("error.channel_missing")))?;
    let account = account(app, &channel, errand.account)?;
    let wanted = protocol_of(&errand.path);
    let login = (account.kind != AccountKind::ApiKey).then(|| discover::shown(&channel));
    let discovery = login.as_ref().unwrap_or(&channel.discovery);
    let (protocol, prefix) = discovery.endpoints.iter()
        .filter(|e| e.status != Availability::No && wanted.is_none_or(|p| p == e.protocol))
        .find_map(|e| {
            let prefix = if login.is_some() {
                oauth::official(account.kind, e.protocol)?
            } else if wanted.is_some() {
                Arc::from(e.prefix.as_str())
            } else {
                Arc::from(discovery.base_url.as_str())
            };
            Some((e.protocol, prefix))
        })
        .ok_or_else(|| coded(Said::new("error.plugin.no_protocol")))?;
    let uri: Uri =
        format!("{}{}", prefix.trim_end_matches('/'), errand.path).parse().map_err(|e: hyper::http::uri::InvalidUri| {
            coded(Said::new("attempt.url_invalid").with("detail", e.to_string()))
        })?;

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
    if protocol == Protocol::Messages {
        let version = headers.entry(HeaderName::from_static("anthropic-version"));
        version.or_insert(HeaderValue::from_static("2023-06-01"));
    }
    let client = app.upstreams.for_account(&channel, &account, &app.config().proxy).map_err(coded)?;
    let auth =
        timeout(SEND_TIMEOUT, app.pool.auth(&account)).await.map_err(|_| coded(Said::new("error.plugin.auth_timeout")))?.map_err(|e| coded(e.into()))?;
    // 余额之类的查询不花钱，不记。
    let origin = Origin::Plugin { plugin: plugin.id().into() };
    let payer = Payer::of(app, origin, &channel, account.id);
    auth.apply(protocol, &mut headers);
    crate::forward::outgoing::wire_headers(&uri.to_string(), Some(body.len() as u64), &mut headers);
    let mut log = wanted.map(|p| payer.open(p, &errand.path, &errand.model, &headers, &body));
    let mut request = Request::new(SendBody::from(body));
    *request.method_mut() = method;
    *request.uri_mut() = uri;
    *request.headers_mut() = headers;

    let got = ledger::send(&client, request, SEND_TIMEOUT, MAX_REPLY, log.as_mut()).await;
    got.error.map_or(Ok((got.status, got.body)), |why| Err(coded(why)))
}
