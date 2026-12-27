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

use crate::App;
use crate::config::{self, Channel, Config};
use crate::discover::discover;
use crate::server::{Body, json_reply};
use crate::types::{ChannelView, Discovery};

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
        && headers.get(ORIGIN).is_none_or(|origin| {
            origin.to_str().is_ok_and(|o| o.strip_prefix("http://") == Some(host))
        })
}

fn host_port(headers: &HeaderMap) -> u16 {
    let host = headers.get(HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
    host.rsplit_once(':').and_then(|(_, port)| port.parse().ok()).unwrap_or(80)
}

fn key_tail(key: &str) -> String {
    let skip = key.chars().count().saturating_sub(4);
    key.chars().skip(skip).collect()
}

fn channel_view(app: &App, channel: &Channel) -> ChannelView {
    let health = app.health.view(channel.id);
    let mut discovery = channel.discovery.clone();
    for quota in health.quota {
        match discovery.quota.iter_mut().find(|q| q.label == quota.label) {
            Some(q) => q.value = quota.value,
            None => discovery.quota.push(quota),
        }
    }
    ChannelView {
        id: channel.id,
        name: channel.name.clone(),
        enabled: channel.enabled,
        key_tail: key_tail(&channel.key),
        discovery,
        aliases: channel.aliases.clone(),
        cooldown_s: health.cooldown_s,
        cooldown_reason: if channel.key.is_empty() {
            "密钥无法解密，请重新填写".into()
        } else {
            health.cooldown_reason
        },
        recent: health.recent,
    }
}

fn state(app: &App) -> Value {
    let config: Config = app.config().clone();
    let channels: Vec<ChannelView> = config.channels.iter().map(|c| channel_view(app, c)).collect();
    let counters = app.store.counters();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "listen": config.listen,
        "client_key": config.client_key,
        "close_to_tray": config.close_to_tray,
        "uptime_s": app.started.elapsed().as_secs(),
        "dropped": counters.dropped,
        "write_errors": counters.write_errors,
        "truncated_bytes": counters.truncated_bytes,
        "disk_bytes": counters.disk_bytes,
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
    config::header_value(&key).map_err(bad)?;
    Ok(key)
}

async fn run_discovery(app: &App, request: DiscoverRequest) -> Result<Value, Failure> {
    let (base_url, key) = match request.id {
        Some(id) => {
            let config = app.config();
            let channel = config.channels.iter().find(|c| c.id == id).ok_or_else(missing)?;
            let base = request.base_url.unwrap_or_else(|| channel.discovery.base_url.clone());
            (base, request.key.unwrap_or_else(|| channel.key.clone()))
        }
        None => (
            request.base_url.ok_or_else(|| bad("缺少地址"))?,
            request.key.ok_or_else(|| bad("缺少密钥"))?,
        ),
    };
    let key = clean_key(key)?;
    let discovery = discover(&app.client, &base_url, &key)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.replace(&key, "***")))?;
    serde_json::to_value(discovery).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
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
            config.channels.push(Channel {
                id,
                name,
                enabled: true,
                key,
                sealed: String::new(),
                discovery,
                aliases: BTreeMap::new(),
            });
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
            channel.key = key;
            channel.sealed.clear();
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
        }
        Ok(())
    })
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if stale_health {
        app.health.reset(id);
    }
    app.warm();
    Ok(json!({}))
}

fn delete_channel(app: &App, id: u32) -> Result<Value, Failure> {
    if !app.config().channels.iter().any(|c| c.id == id) {
        return Err(missing());
    }
    app.update(|config| {
        config.channels.retain(|c| c.id != id);
        Ok(())
    })
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    app.health.remove(id);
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
        Some("regenerate") => {
            Some(config::new_client_key().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?)
        }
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
                config.client_key = key;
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
    let body: Bytes = Limited::new(body, 4 * 1024 * 1024)
        .collect()
        .await
        .map_err(|e| bad(format!("读取请求失败：{e}")))?
        .to_bytes();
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
            app.health.reset(id(n)?);
            Ok(json!({}))
        }
        (&Method::PATCH, ["settings"]) => {
            patch_settings(app, parse(&body)?, host_port(&parts.headers))
        }
        _ => Err(missing()),
    }
}

pub(crate) async fn handle(app: Arc<App>, request: Request<Incoming>) -> Response<Body> {
    match dispatch(&app, request).await {
        Ok(value) => json_reply(StatusCode::OK, &value),
        Err((status, message)) => json_reply(status, &json!({ "error": message })),
    }
}
