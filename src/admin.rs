//! 管理 API。
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::header::{HOST, HeaderMap, ORIGIN};
use hyper::{Method, Request, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::accounts::header_value;
use crate::config::{self, Channel, Config};
use crate::discover::discover;
use crate::server::{Body, json_reply};
use crate::types::{AccountStatus, ChannelView, Discovery, Quota, Secret};
use crate::{App, now_ms, sqlite};

type Failure = (StatusCode, String);

fn bad(message: impl Into<String>) -> Failure {
    (StatusCode::BAD_REQUEST, message.into())
}

fn missing() -> Failure {
    (StatusCode::NOT_FOUND, "渠道或接口不存在".into())
}

#[derive(Deserialize)]
struct DiscoverRequest {
    id: Option<u32>,
    base_url: Option<String>,
    key: Option<String>,
}

#[derive(Deserialize)]
struct NewChannel {
    name: String,
    base_url: String,
    key: String,
    discovery: Discovery,
}

#[derive(Deserialize)]
struct ChannelPatch {
    name: Option<String>,
    enabled: Option<bool>,
    key: Option<String>,
    models: Option<Vec<String>>,
    aliases: Option<BTreeMap<String, String>>,
    discovery: Option<Discovery>,
    position: Option<usize>,
}

#[derive(Deserialize)]
struct SettingsPatch {
    close_to_tray: Option<bool>,
    client_key: Option<String>,
    listen: Option<String>,
}

fn allowed(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(HOST).and_then(|v| v.to_str().ok()) else { return false };
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    matches!(name, "127.0.0.1" | "localhost" | "[::1]")
        && headers
            .get(ORIGIN)
            .is_none_or(|origin| origin.to_str().is_ok_and(|o| o.strip_prefix("http://") == Some(host)))
}

fn host_port(headers: &HeaderMap) -> u16 {
    let host = headers.get(HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
    host.rsplit_once(':').and_then(|(_, port)| port.parse().ok()).unwrap_or(80)
}

fn channel_view(app: &App, channel: &Channel) -> ChannelView {
    let accounts = app.pool.views(channel.id);
    let mut discovery = channel.discovery.clone();
    for window in accounts.iter().flat_map(|a| &a.windows) {
        let value = format!("{:.0}%", f64::from(window.used_permille) / 10.0);
        match discovery.quota.iter_mut().find(|q| q.label == window.label) {
            Some(q) => q.value = value,
            None => discovery.quota.push(Quota { label: window.label.clone(), value }),
        }
    }
    let first = accounts.first();
    let (cooldown_s, cooldown_reason) = match first.map(|a| &a.status) {
        Some(AccountStatus::Cooling { until_ms, reason, .. }) => {
            let left = (until_ms - now_ms()).max(0);
            (u32::try_from((left + 999) / 1000).unwrap_or(u32::MAX), reason.clone())
        }
        Some(AccountStatus::NeedsLogin { reason }) => (0, reason.clone()),
        _ => (0, String::new()),
    };
    ChannelView {
        id: channel.id,
        name: channel.name.clone(),
        enabled: channel.enabled,
        priority: channel.priority,
        weight: channel.weight,
        strategy: channel.strategy,
        sticky: channel.sticky,
        proxy: channel.proxy.clone(),
        discovery,
        aliases: channel.aliases.clone(),
        key_tail: first.map(|a| a.key_tail.clone()).unwrap_or_default(),
        cooldown_s,
        cooldown_reason,
        recent: first.and_then(|a| app.pool.get(a.id)).map(|a| a.recent()).unwrap_or_default(),
        accounts,
    }
}

fn api_key(app: &App, reference: &str) -> Option<String> {
    match app.secrets.resolve(reference)? {
        Secret::ApiKey(key) => Some(key),
        Secret::OAuth(_) => None,
    }
}

fn client_key(app: &App) -> String {
    app.config().clients.first().and_then(|c| api_key(app, &c.key)).unwrap_or_default()
}

fn state(app: &App) -> Value {
    let config: Config = app.config().clone();
    let channels: Vec<ChannelView> = config.channels.iter().map(|c| channel_view(app, c)).collect();
    let counters = app.store.counters();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "listen": config.listen,
        "client_key": client_key(app),
        "close_to_tray": config.close_to_tray,
        "uptime_s": app.started.elapsed().as_secs(),
        "dropped": counters.dropped,
        "write_errors": counters.write_errors,
        "truncated_bytes": counters.truncated_bytes,
        "disk_bytes": counters.disk_bytes,
        "sqlite": sqlite::version(),
        "channels": channels,
        "stats": app.store.stats(),
    })
}

fn requests(app: &App, query: Option<&str>) -> Result<Value, Failure> {
    let mut limit = 100usize;
    let mut before = None;
    for pair in query.into_iter().flat_map(|q| q.split('&')) {
        match pair.split_once('=') {
            Some(("limit", v)) => limit = v.parse().map_err(|_| bad("limit 无效"))?,
            Some(("before", v)) => before = Some(v.parse::<u64>().map_err(|_| bad("before 无效"))?),
            _ => {}
        }
    }
    Ok(json!({ "items": app.store.recent(limit.min(1000), before) }))
}

fn clean_key(key: String) -> Result<String, Failure> {
    let key = key.trim().to_owned();
    if key.is_empty() {
        return Err(bad("密钥不能为空"));
    }
    header_value(&key).map_err(bad)?;
    Ok(key)
}

async fn run_discovery(app: &App, request: DiscoverRequest) -> Result<Value, Failure> {
    let (base_url, key) = match request.id {
        Some(id) => {
            let config = app.config();
            let channel = config.channels.iter().find(|c| c.id == id).ok_or_else(missing)?;
            let base = request.base_url.unwrap_or_else(|| channel.discovery.base_url.clone());
            let saved = || channel.accounts.first().and_then(|a| api_key(app, &a.secret)).unwrap_or_default();
            (base, request.key.unwrap_or_else(saved))
        }
        None => (request.base_url.ok_or_else(|| bad("缺少地址"))?, request.key.ok_or_else(|| bad("缺少密钥"))?),
    };
    let key = clean_key(key)?;
    let private = crate::upstream::looks_private(&base_url);
    let client = app.upstreams.client("", private).map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    let discovery =
        discover(&client, &base_url, &key).await.map_err(|e| (StatusCode::BAD_GATEWAY, e.replace(&key, "***")))?;
    serde_json::to_value(discovery).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

fn put_key(app: &App, name: &str, key: String) -> Result<(), String> {
    app.secrets.put(name, Secret::ApiKey(key)).map_err(|e| format!("保存密钥失败：{e}"))
}

fn add_channel(app: &App, new: NewChannel) -> Result<Value, Failure> {
    let key = clean_key(new.key)?;
    let name = new.name.trim().to_owned();
    if name.is_empty() {
        return Err(bad("名称不能为空"));
    }
    let mut discovery = new.discovery;
    if discovery.base_url.is_empty() {
        discovery.base_url = new.base_url;
    }
    let id = app
        .update(|config| {
            let id = config.next_id;
            config.next_id += 1;
            let mut channel = Channel::new(id, name, discovery);
            put_key(app, &channel.add_api_key(id), key)?;
            config.channels.push(channel);
            config.renumber();
            Ok(id)
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    app.warm();
    Ok(json!({ "id": id }))
}

fn patch_channel(app: &App, id: u32, patch: ChannelPatch) -> Result<Value, Failure> {
    let key = patch.key.map(clean_key).transpose()?;
    if patch.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
        return Err(bad("名称不能为空"));
    }
    if !app.config().channels.iter().any(|c| c.id == id) {
        return Err(missing());
    }
    // A cooldown earned with the old key or endpoints says nothing about the new ones.
    let stale_health = key.is_some() || patch.discovery.is_some();
    app.update(|config| {
        let at = config.channels.iter().position(|c| c.id == id).ok_or("渠道不存在")?;
        let channel = &mut config.channels[at];
        if let Some(name) = patch.name {
            channel.name = name.trim().to_owned();
        }
        if let Some(enabled) = patch.enabled {
            channel.enabled = enabled;
        }
        if let Some(key) = key {
            let name = match channel.accounts.first().and_then(|a| a.secret.strip_prefix("secret:")) {
                Some(name) => name.to_owned(),
                None => channel.add_api_key(id),
            };
            put_key(app, &name, key)?;
        }
        if let Some(discovery) = patch.discovery {
            channel.discovery = discovery;
        }
        if let Some(models) = patch.models {
            channel.discovery.models = models;
        }
        if let Some(aliases) = patch.aliases {
            channel.aliases = aliases;
        }
        if let Some(position) = patch.position {
            let channel = config.channels.remove(at);
            config.channels.insert(position.min(config.channels.len()), channel);
            config.renumber();
        }
        Ok(())
    })
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if stale_health {
        reset(app, id);
    }
    app.warm();
    Ok(json!({}))
}

fn reset(app: &App, channel: u32) {
    for account in app.pool.views(channel) {
        app.pool.reset(account.id);
    }
}

fn delete_channel(app: &App, id: u32) -> Result<Value, Failure> {
    if !app.config().channels.iter().any(|c| c.id == id) {
        return Err(missing());
    }
    app.update(|config| {
        let gone = config.channels.iter().filter(|c| c.id == id).flat_map(|c| &c.accounts);
        for name in gone.filter_map(|a| a.secret.strip_prefix("secret:")) {
            app.secrets.remove(name);
        }
        config.channels.retain(|c| c.id != id);
        config.renumber();
        Ok(())
    })
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(json!({}))
}

/// A saved address that fails at the next start leaves no window to repair it from.
fn check_listen(listen: &str, live_port: u16) -> Result<(), Failure> {
    let address: SocketAddr = listen.parse().map_err(|_| bad("监听地址格式应为 IP:端口"))?;
    // The window always connects to 127.0.0.1.
    if !matches!(address.ip(), IpAddr::V4(ip) if ip == Ipv4Addr::LOCALHOST || ip.is_unspecified())
        || address.port() == 0
    {
        return Err(bad("监听地址只能是 127.0.0.1:端口 或 0.0.0.0:端口"));
    }
    // The port serving this request is ours, so binding it again would always fail.
    if address.port() != live_port {
        TcpListener::bind(address).map_err(|e| bad(format!("无法监听 {listen}：{e}")))?;
    }
    Ok(())
}

fn patch_settings(app: &App, patch: SettingsPatch, live_port: u16) -> Result<Value, Failure> {
    let client_key = match patch.client_key.as_deref() {
        None => None,
        Some("regenerate") => Some(config::new_client_key().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?),
        Some(_) => return Err(bad("client_key 只接受 regenerate")),
    };
    if let Some(listen) = &patch.listen {
        check_listen(listen, live_port)?;
    }
    let restart_required = app
        .update(|config| {
            if let Some(v) = patch.close_to_tray {
                config.close_to_tray = v;
            }
            if let Some(key) = client_key {
                put_key(app, "client.default", key)?;
            }
            let mut changed = false;
            if let Some(listen) = patch.listen {
                changed = listen != config.listen;
                config.listen = listen;
            }
            Ok(changed)
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(json!({ "restart_required": restart_required }))
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, Failure> {
    serde_json::from_slice(body).map_err(|e| bad(format!("请求格式错误：{e}")))
}

async fn dispatch(app: &App, request: Request<Incoming>) -> Result<Value, Failure> {
    let (parts, body) = request.into_parts();
    let token = parts.headers.get("x-elaina-admin").and_then(|v| v.to_str().ok());
    if !allowed(&parts.headers) || token != Some(app.admin_token.as_str()) {
        return Err((StatusCode::FORBIDDEN, "无权访问".into()));
    }
    let body: Bytes =
        Limited::new(body, 4 * 1024 * 1024).collect().await.map_err(|e| bad(format!("读取请求失败：{e}")))?.to_bytes();
    let path = parts.uri.path().strip_prefix("/api/").unwrap_or_default();
    let segments: Vec<&str> = path.split('/').collect();
    let id = |s: &str| s.parse::<u32>().map_err(|_| missing());
    match (&parts.method, segments.as_slice()) {
        (&Method::GET, ["state"]) => Ok(state(app)),
        (&Method::GET, ["requests"]) => requests(app, parts.uri.query()),
        (&Method::POST, ["discover"]) => run_discovery(app, parse(&body)?).await,
        (&Method::POST, ["channels"]) => add_channel(app, parse(&body)?),
        (&Method::PATCH, ["channels", n]) => patch_channel(app, id(n)?, parse(&body)?),
        (&Method::DELETE, ["channels", n]) => delete_channel(app, id(n)?),
        (&Method::POST, ["channels", n, "reset"]) => {
            reset(app, id(n)?);
            Ok(json!({}))
        }
        (&Method::PATCH, ["settings"]) => patch_settings(app, parse(&body)?, host_port(&parts.headers)),
        _ => Err(missing()),
    }
}

pub(crate) async fn handle(app: Arc<App>, request: Request<Incoming>) -> Response<Body> {
    match dispatch(&app, request).await {
        Ok(value) => json_reply(StatusCode::OK, &value),
        Err((status, message)) => json_reply(status, &json!({ "error": message })),
    }
}
