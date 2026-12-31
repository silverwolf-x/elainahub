//! 监听、鉴权、拆凭据和分派。
#[path = "../plugins/agent-codex/src/client.rs"]
mod codex_client;

use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use elaina_plugin::{agent, operation};
use http_body_util::Full;
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use hyper::header::{
    ALLOW, AUTHORIZATION, CONTENT_TYPE, HOST, HeaderMap, HeaderName, HeaderValue, ORIGIN,
    X_CONTENT_TYPE_OPTIONS,
};
use hyper::http::uri::Authority;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use memchr::memmem;
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

use crate::accounts::client_login::Login;
use crate::admin::webui::Site;
use crate::config::{Config, Role};
use crate::forward::native::Api;
use crate::forward::proxy::{Call, Engine};
use crate::forward::relay::Relay;
use crate::forward::session;
use crate::said::Said;
use crate::store::next_id;
use crate::types::{Protocol, ReqFacts, RequestState};
use crate::{App, Client, Snapshot};
use crate::{accounts::client_login, admin, forward::proxy, store::redact};

const ANTHROPIC_BETA: &str = "anthropic-beta";
const HOST_REFUSED: &str = "error.host_refused";

/// 提前提交的响应体持有原转发任务。丢弃正文会一起取消它。
pub(crate) struct Waiting {
    task: Pin<Box<dyn Future<Output = Response<Body>> + Send>>,
    ping: Bytes,
    started: bool,
    interval: Duration,
    next: Option<Pin<Box<tokio::time::Sleep>>>,
}

pub(crate) enum Body {
    Waiting(Box<Waiting>),
    Full(Full<Bytes>),
    Proxied(Box<Relay>),
    Live(admin::live::Feed),
}

impl Body {
    pub(crate) fn waiting(
        ping: Bytes,
        interval: Duration,
        task: Pin<Box<dyn Future<Output = Response<Body>> + Send>>,
    ) -> Self {
        Self::Waiting(Box::new(Waiting { task, ping, started: false, interval, next: None }))
    }

    pub(crate) fn empty() -> Body {
        Body::Full(Full::default())
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let body = self.get_mut();
        match body {
            Body::Waiting(wait) => {
                if !wait.started {
                    wait.started = true;
                    if !wait.interval.is_zero() {
                        wait.next = Some(Box::pin(tokio::time::sleep(wait.interval)));
                    }
                    return Poll::Ready(Some(Ok(Frame::data(wait.ping.clone()))));
                }
                if let Poll::Ready(ready) = wait.task.as_mut().poll(cx) {
                    *body = ready.into_body();
                    return Pin::new(body).poll_frame(cx);
                }
                let Some(next) = &mut wait.next else { return Poll::Pending };
                if next.as_mut().poll(cx).is_pending() {
                    return Poll::Pending;
                }
                next.as_mut().reset(tokio::time::Instant::now() + wait.interval);
                Poll::Ready(Some(Ok(Frame::data(wait.ping.clone()))))
            }
            Body::Full(full) => Pin::new(full).poll_frame(cx).map(|f| f.map(|r| r.map_err(|never| match never {}))),
            Body::Proxied(relay) => relay.poll_frame(cx),
            Body::Live(feed) => feed.poll(cx).map(|chunk| chunk.map(|bytes| Ok(Frame::data(bytes)))),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Body::Full(full) => full.is_end_stream(),
            Body::Proxied(relay) => relay.is_end_stream(),
            Body::Waiting(_) | Body::Live(_) => false,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Body::Full(full) => full.size_hint(),
            Body::Proxied(relay) => relay.size_hint(),
            Body::Waiting(_) | Body::Live(_) => SizeHint::default(),
        }
    }
}

pub(crate) fn reply(status: StatusCode, content_type: &'static str, body: Bytes) -> Response<Body> {
    let mut response = Response::new(Body::Full(Full::new(body)));
    *response.status_mut() = status;
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

pub(crate) fn json_reply(status: StatusCode, value: &Value) -> Response<Body> {
    reply(status, "application/json", Bytes::from(value.to_string()))
}

/// 推理接口上由网关自己产生的错误，用客户端那种协议的形状。
pub(crate) fn error_reply(protocol: Protocol, status: StatusCode, message: &str) -> Response<Body> {
    coded_reply(protocol, status, message, None)
}

/// 同上，带上上游给的错误码。只有 OpenAI 的两种形状有 `code`。
pub(crate) fn coded_reply(protocol: Protocol, status: StatusCode, message: &str, code: Option<String>) -> Response<Body> {
    let kind = match status.as_u16() {
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        400..=499 => "invalid_request_error",
        503 => "overloaded_error",
        _ => "api_error",
    };
    let value = match protocol {
        Protocol::Messages => json!({"type": "error", "error": {"type": kind, "message": message}}),
        Protocol::Chat | Protocol::Responses => {
            json!({"error": {"message": message, "type": kind, "param": null, "code": code}})
        }
        Protocol::Gemini => {
            let name = match status.as_u16() {
                401 => "UNAUTHENTICATED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RESOURCE_EXHAUSTED",
                400..=499 => "INVALID_ARGUMENT",
                503 => "UNAVAILABLE",
                504 => "DEADLINE_EXCEEDED",
                _ => "INTERNAL",
            };
            json!({"error": {"code": status.as_u16(), "message": message, "status": name}})
        }
    };
    json_reply(status, &value)
}

/// 有没有 `.` 或 `..` 这样的一段，写成 `%2e` 也算。上游会顺着它走出渠道的前缀。
fn climbs(path: &str) -> bool {
    let plain: Vec<u8> = percent_decode_str(path).collect();
    plain.split(|b| matches!(b, b'/' | b'\\')).any(|part| matches!(part, b"." | b".."))
}

/// 返回协议和拼在上游前缀后面的路径。
fn protocol_of(path: &str) -> Option<(Protocol, &str)> {
    if climbs(path) {
        return None;
    }
    if let Some(rest) = path.strip_prefix("/v1beta") {
        let target = rest.strip_prefix("/models/")?;
        return target.contains(':').then_some((Protocol::Gemini, rest));
    }
    let rest = match path {
        "/jina/v1/rerank" => "/rerank",
        "/typesafe/v1/systemone" => "/systemone",
        _ => path.strip_prefix("/v1").filter(|r| r.starts_with('/')).unwrap_or(path),
    };
    let under = |base: &str| rest.strip_prefix(base).is_some_and(|tail| tail.is_empty() || tail.starts_with('/'));
    // 向量和图片没有自己的协议，走 Chat 的地址，原样转发。
    if matches!(rest, "/chat/completions" | "/embeddings" | "/images/generations" | "/realtime") || Api::of(rest).is_some() {
        Some((Protocol::Chat, rest))
    } else if under("/responses") {
        Some((Protocol::Responses, rest))
    } else if under("/messages") {
        Some((Protocol::Messages, rest))
    } else {
        None
    }
}

impl Client {
    pub(crate) fn allows_all(&self) -> bool {
        self.config.models.iter().any(|pattern| pattern == "*")
    }

    /// 末尾的 `*` 匹配任意后缀。
    pub(crate) fn allows(&self, model: &str) -> bool {
        self.config.models.iter().any(|pattern| match pattern.strip_suffix('*') {
            Some(prefix) => model.starts_with(prefix),
            None => pattern == model,
        })
    }
}

fn bearer(value: &HeaderValue) -> Option<&[u8]> {
    let (scheme, token) = value.as_bytes().split_at_checked(7)?;
    scheme.eq_ignore_ascii_case(b"bearer ").then(|| token.trim_ascii())
}

/// 从五个位置取密钥，任何一处对上都算。
fn authorize<'a>(headers: &HeaderMap, query: Option<&str>, snapshot: &'a Snapshot) -> Option<&'a Client> {
    let named =
        ["x-elaina-key", "x-api-key", "x-goog-api-key"].map(|name| headers.get(name).map(HeaderValue::as_bytes));
    let in_header = named.into_iter().chain([headers.get(AUTHORIZATION).and_then(bearer)]).flatten();
    let in_query = query.into_iter().flat_map(|q| q.split('&')).filter_map(|p| p.strip_prefix("key="));
    in_header.chain(in_query.map(str::as_bytes)).find_map(|key| client_of(snapshot, key))
}

fn client_of<'a>(snapshot: &'a Snapshot, key: &[u8]) -> Option<&'a Client> {
    snapshot.client(std::str::from_utf8(key).ok()?)
}

fn is_credential(name: &str) -> bool {
    name == "chatgpt-account-id" || redact::is_secret(name)
}

/// 把所有凭据移出 `headers`。以后任何转发和记录都从没有凭据的头出发，忘了删也不会漏。
/// 第二项是客户端自己的登录，只有登录直通的账号拿得到。
fn take_credentials(headers: &mut HeaderMap, snapshot: &Snapshot) -> (HeaderMap, Login) {
    let names: Vec<HeaderName> = headers.keys().filter(|name| is_credential(name.as_str())).cloned().collect();
    let mut credentials = HeaderMap::with_capacity(names.len());
    for name in names {
        for value in headers.get_all(&name) {
            credentials.append(name.clone(), value.clone());
        }
        headers.remove(&name);
    }
    let mut login = Login {
        authorization: credentials
            .get(AUTHORIZATION)
            .filter(|value| {
                // `sk-ant-oat` 是 Claude 登录，其余 `sk-` 开头的是 API 密钥。
                bearer(value).is_some_and(|token| {
                    client_of(snapshot, token).is_none()
                        && (!token.starts_with(b"sk-") || token.starts_with(b"sk-ant-oat"))
                })
            })
            .cloned(),
        account: credentials.get("chatgpt-account-id").cloned(),
        betas: Vec::new(),
    };
    let marked = |v: &HeaderValue| memmem::find(v.as_bytes(), b"oauth-").is_some();
    if headers.get_all(ANTHROPIC_BETA).iter().any(marked) {
        let all: Vec<HeaderValue> = headers.get_all(ANTHROPIC_BETA).iter().cloned().collect();
        headers.remove(ANTHROPIC_BETA);
        for value in all {
            let parts = value.as_bytes().split(|b| *b == b',').map(<[u8]>::trim_ascii);
            let (oauth, kept): (Vec<&[u8]>, Vec<&[u8]>) = parts.partition(|beta| beta.starts_with(b"oauth-"));
            login.betas.extend(oauth.into_iter().map(Bytes::copy_from_slice));
            // 逗号拆开再拼回去，每个字节都还是合法的头值。
            if !kept.is_empty()
                && let Ok(kept) = HeaderValue::from_bytes(&kept.join(&b","[..]))
            {
                headers.append(ANTHROPIC_BETA, kept);
            }
        }
    }
    (credentials, login)
}

/// 认出官方客户端。S2 的 agent 插件可以改判。
fn agent_of(headers: &HeaderMap, codex: bool) -> u8 {
    let claude = headers.get("user-agent").and_then(|value| value.as_bytes().get(..b"claude-cli/".len()))
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"claude-cli/"));
    if codex {
        agent::CODEX
    } else if claude {
        agent::CLAUDE_CODE
    } else {
        agent::OTHER
    }
}

fn codex_rejection(config: &Config, protocol: Protocol, client: Option<(codex_client::Kind, Option<&str>)>) -> Option<Response<Body>> {
    use codex_client::Kind;
    let Some((kind, current)) = client else {
        return config.require_codex_client.then(|| coded_reply(
            protocol, StatusCode::FORBIDDEN, "OpenAI requests require a recognized Codex client.",
            Some("codex_client_required".into()),
        ));
    };
    let (client, minimum) = match kind {
        Kind::Desktop => ("codex_desktop", &config.min_codex_desktop_version),
        Kind::Cli => ("codex_cli", &config.min_codex_cli_version),
        Kind::Remote => return None,
    };
    let min_version = minimum.parse::<semver::Version>().ok()?;
    let current_version = current.and_then(|version| version.parse::<semver::Version>().ok());
    let (code, message, current) = match current_version {
        Some(version) if version.cmp_precedence(&min_version).is_lt() =>
            ("client_version_too_old", "The Codex client is below the minimum supported version.", current),
        Some(_) => return None,
        None => ("client_version_unavailable", "The Codex client did not provide a valid version.", None),
    };
    Some(json_reply(StatusCode::BAD_REQUEST, &json!({"error": {
        "message": message, "type": "invalid_request_error", "param": null, "code": code,
        "client": client, "current_version": current, "min_version": minimum,
    }})))
}

/// 只认 IP 地址、本机名、Docker 里指回宿主机的名字，以及用户允许的名字。
/// 恶意网页能把自己的域名解析到本机，但改不了 Host。
fn host_allowed(headers: &HeaderMap, allowed: &[String], local: SocketAddr) -> bool {
    static MACHINE: LazyLock<String> =
        LazyLock::new(|| std::env::var("COMPUTERNAME").unwrap_or_default().to_ascii_lowercase());
    let Some(host) = headers.get(HOST).and_then(|v| v.to_str().ok()) else { return false };
    let Ok(authority) = host.parse::<Authority>() else { return false };
    let name = authority.host().trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    let machine = MACHINE.as_str();
    name.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical() == local.ip().to_canonical())
        || name == "localhost"
        || name == "host.docker.internal"
        || !machine.is_empty() && name.strip_suffix(".local").unwrap_or(&name) == machine
        || allowed.iter().any(|h| h.eq_ignore_ascii_case(host) || h.eq_ignore_ascii_case(&name))
}

fn model_list(names: &[String]) -> Value {
    let data: Vec<Value> = names
        .iter()
        .map(|id| {
            json!({"id": id, "object": "model", "type": "model", "display_name": id,
                   "created": 0, "created_at": "1970-01-01T00:00:00Z", "owned_by": "elainahub"})
        })
        .collect();
    json!({"object": "list", "data": data, "has_more": false,
           "first_id": names.first(), "last_id": names.last()})
}

async fn list_models(app: &App, snapshot: &Snapshot, call: Call<'_>) -> Response<Body> {
    let Call { id, client, agent, path, query, headers, login, .. } = call;
    let mut req = RequestState {
        id,
        client: client.id.clone(),
        protocol: Protocol::Chat,
        operation: operation::MODELS,
        agent,
        class: elaina_plugin::class::UNKNOWN,
        path,
        model: String::new(),
        facts: ReqFacts::default(),
        stream: false,
        complete: true,
        body_bytes: 0,
        headers,
        login: if login.fits(Protocol::Responses) { login.fingerprint(&app.secrets) } else { 0 },
        models: Vec::new(),
    };
    let official = client_login::catalogue(app, snapshot, &login, &req, &query).await;
    // 官方已经说了这个登录能用哪些，就不再列抄来的名字。
    req.models = if official.is_some() { snapshot.routes.names.clone() } else { snapshot.routes.listed(&req) };
    req.models.retain(|name| client.allows(name));
    match (official, snapshot.plugins.request(&mut req, &|_| true)) {
        (Some(official), plugin) if plugin.as_ref().is_none_or(|reply| reply.status == 200) => official
            .join(plugin.as_ref().map(|reply| &*reply.body), |name| client.allows(name) && !snapshot.routes.is_off(name))
            .unwrap_or_else(|why| error_reply(Protocol::Responses, StatusCode::INTERNAL_SERVER_ERROR, &why.text(&snapshot.config.language))),
        (_, Some(plugin)) => plugin_reply(plugin),
        (_, None) => json_reply(StatusCode::OK, &model_list(&req.models)),
    }
}

/// 插件要求直接回复。
pub(crate) fn plugin_reply(plugin: crate::plugins::Reply) -> Response<Body> {
    let status = StatusCode::from_u16(plugin.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = reply(status, "application/json", plugin.body);
    if let Ok(kind) = HeaderValue::from_str(&plugin.content_type) {
        response.headers_mut().insert(CONTENT_TYPE, kind);
    }
    response
}

async fn infer(engine: &Arc<Engine>, id: u64, mut request: Request<Incoming>, local: SocketAddr, loopback: bool, alive: mpsc::Sender<()>) -> Response<Body> {
    let start = tokio::time::Instant::now();
    let responses_ws = request.method() == Method::GET
        && matches!(request.uri().path(), "/v1/responses" | "/responses")
        && request.headers().get(hyper::header::UPGRADE)
            .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let live = (responses_ws || matches!(request.uri().path(), "/v1/realtime" | "/realtime"))
        .then(|| hyper::upgrade::on(&mut request));
    let (parts, body) = request.into_parts();
    let (method, uri, mut headers) = (parts.method, parts.uri, parts.headers);
    let lists_models = method == Method::GET && matches!(uri.path(), "/v1/models" | "/models");
    let job = session::jobs::Target::parse(uri.path());
    let target = job.as_ref().map(|job| (job.protocol(), job.path)).or_else(|| protocol_of(uri.path()));
    let protocol = target.map_or(Protocol::Chat, |(protocol, _)| protocol);
    let snapshot = engine.app.snapshot();
    let refuse = |status, key| error_reply(protocol, status, &Said::new(key).text(&snapshot.config.language));
    if !lists_models && target.is_none() {
        return refuse(StatusCode::NOT_FOUND, "error.path_unknown");
    }
    if !host_allowed(&headers, &snapshot.config.allowed_hosts, local) {
        return refuse(StatusCode::FORBIDDEN, HOST_REFUSED);
    }
    if headers.contains_key(ORIGIN) {
        return refuse(StatusCode::FORBIDDEN, "error.from_web");
    }
    let Some(client) = authorize(&headers, uri.query(), &snapshot) else {
        return refuse(StatusCode::UNAUTHORIZED, "error.client_key_invalid");
    };
    if client.config.role != Role::Inference {
        return refuse(StatusCode::FORBIDDEN, "error.detector_infer");
    }
    let native = target.and_then(|(_, path)| Api::of(path));
    if method != Method::POST && native.is_some() {
        let mut response = refuse(StatusCode::METHOD_NOT_ALLOWED, "error.native_method");
        response.headers_mut().insert(ALLOW, HeaderValue::from_static("POST"));
        return response;
    }
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let version = headers.get("version").map(|value| value.to_str().unwrap_or_default());
    let codex = codex_client::identify(header("user-agent"), header("originator"), version);
    let openai = matches!(protocol, Protocol::Responses | Protocol::Chat)
        && !matches!(native, Some(Api::Rerank | Api::Decisions | Api::SystemOne | Api::AiSdk));
    if openai && let Some(response) = codex_rejection(&snapshot.config, protocol, codex) {
        return response;
    }
    let agent = agent_of(&headers, codex.is_some());
    let (credentials, login) = take_credentials(&mut headers, &snapshot);
    // 只信真实连接或管理员配置的外部地址，覆盖客户端伪造的值，出站时删除。
    let base = if snapshot.config.image_base_url.is_empty() {
        format!("{}http://{local}", if loopback { "local " } else { "" })
    } else {
        snapshot.config.image_base_url.clone()
    };
    headers.remove("x-elaina-image-base");
    if let Ok(value) = HeaderValue::from_str(&base) {
        headers.insert("x-elaina-image-base", value);
    }
    let query = uri.query().unwrap_or_default().split('&').filter(|p| !p.starts_with("key="));
    let call = Call {
        id,
        start,
        client,
        protocol,
        agent,
        method,
        path: target.map_or("/models", |(_, path)| path).to_owned(),
        query: query.collect::<Vec<_>>().join("&"),
        headers,
        credentials,
        login,
    };
    if lists_models {
        return list_models(&engine.app, &snapshot, call).await;
    }
    if let Some(upgrade) = live {
        if responses_ws {
            return crate::forward::ws::responses::upgrade(engine, call, body, upgrade, alive);
        }
        return session::realtime(engine, &snapshot, call, body, upgrade, alive).await;
    }
    if let Some(job) = job {
        return session::jobs::forward(engine, &snapshot, call, job, body).await;
    }
    proxy::forward(engine, &snapshot, call, body).await
}

/// 本机链接只对真实回环连接开放；网络链接使用带有效期的随机授权名。
async fn image(app: &App, headers: &HeaderMap, name: &str, local: SocketAddr, loopback: bool) -> Response<Body> {
    let config = app.config();
    let refuse = |status, message: &str| error_reply(Protocol::Chat, status, message);
    if !host_allowed(headers, &config.allowed_hosts, local) {
        return refuse(StatusCode::FORBIDDEN, &Said::new(HOST_REFUSED).text(&config.language));
    }
    let Some(kind) = crate::images::mime_of(name) else { return refuse(StatusCode::NOT_FOUND, "no such image") };
    let path = app.data_dir.join(crate::images::DIR).join(name);
    match tokio::task::spawn_blocking(move || crate::images::read(&path, Some(loopback))).await {
        Ok(Ok((bytes, _))) => {
            let mut response = reply(StatusCode::OK, kind, bytes.into());
            response.headers_mut().insert("cache-control", HeaderValue::from_static("private, no-store"));
            response.headers_mut().insert("referrer-policy", HeaderValue::from_static("no-referrer"));
            response.headers_mut().insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            response
        }
        Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => refuse(StatusCode::NOT_FOUND, "no such image"),
        _ => refuse(StatusCode::INTERNAL_SERVER_ERROR, "image unavailable"),
    }
}

async fn route(engine: &Arc<Engine>, site: &Site, request: Request<Incoming>, local: SocketAddr, loopback: bool, alive: mpsc::Sender<()>) -> Response<Body> {
    let path = request.uri().path();
    if path.starts_with("/api/") {
        return admin::handle(engine.app.clone(), request, loopback, site.digest.as_deref()).await;
    }
    if request.method() == Method::GET {
        if let Some(name) = path.strip_prefix("/images/") {
            return image(&engine.app, request.headers(), name, local, loopback).await;
        }
        let config = engine.app.config();
        if let Some(page) = site.get(path, request.headers(), &config.language).await {
            if !host_allowed(request.headers(), &config.allowed_hosts, local) {
                let message = Said::new(HOST_REFUSED).text(&config.language);
                return error_reply(Protocol::Chat, StatusCode::FORBIDDEN, &message);
            }
            return page;
        }
    }
    infer(engine, next_id(), request, local, loopback, alive).await
}

pub(crate) async fn serve(listener: TcpListener, app: Arc<App>, mut stopped: watch::Receiver<bool>) {
    let site = Arc::new(Site::load(&app.notices));
    let engine = Arc::new(Engine::new(app, stopped.clone()));
    let (alive, mut drained) = mpsc::channel::<()>(1);
    let mut cleanup = tokio::time::interval(Duration::from_secs(60));
    let mut failing = false;
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = cleanup.tick() => {
                engine.references.sweep();
                continue;
            }
            _ = stopped.changed() => break,
        };
        let (stream, peer) = match accepted {
            Ok(pair) => pair,
            // 客户端没等接上就走了，和网关无关，下一个照常接。
            Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => continue,
            Err(e) => {
                let say = Said::new("notice.accept").with("detail", e.to_string());
                engine.app.notices.raise("error", "accept", say);
                failing = true;
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        if std::mem::take(&mut failing) {
            engine.app.notices.clear("accept");
        }
        let Ok(local) = stream.local_addr() else { continue };
        let loopback = peer.ip().to_canonical().is_loopback();
        // 只有连接已经断了才会失败，后面读的时候自然会发现。
        let _ = stream.set_nodelay(true);
        let engine = engine.clone();
        let site = site.clone();
        let alive = alive.clone();
        let mut stopped = stopped.clone();
        tokio::spawn(async move {
            let serving = alive.clone();
            let service = service_fn(move |request| {
                let engine = engine.clone();
                let site = site.clone();
                let alive = serving.clone();
                async move { Ok::<_, Infallible>(route(&engine, &site, request, local, loopback, alive).await) }
            });
            // 不给 hyper 定时器：它会在空闲 30 秒后关掉客户端的长连接。
            let connection = http1::Builder::new().serve_connection(TokioIo::new(stream), service).with_upgrades();
            let mut connection = std::pin::pin!(connection);
            // 连接级错误基本是客户端断开，请求记录里已经标记 aborted。
            tokio::select! {
                _ = connection.as_mut() => {}
                _ = stopped.changed() => {
                    connection.as_mut().graceful_shutdown();
                    let _ = connection.await;
                }
            }
            drop(alive);
        });
    }
    drop(listener);
    drop(alive);
    // 所有连接任务丢掉发送端后 recv 返回 None。超时的由运行时关闭时中止，日志里记成取消。
    let _ = tokio::time::timeout(Duration::from_secs(3), drained.recv()).await;
}
