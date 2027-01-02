//! 转发：选候选、发送、判定、换人，直到提交。规则见 docs/architecture.md 9.2、10.5、10.6。
//! 收完正文再选路。时间 O(正文 + 尝试次数 × 候选数)，空间 O(正文 + 候选数 + 缓冲回复)。
#[path = "../../../plugins/codex-guardian/src/protocol.rs"]
mod guardian;
pub mod client_login;
pub mod responses;
pub mod session;

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use elaina_plugin::convert_flags::{AUTO_CACHE, NO_REPLAY, PADDED, REQUEST_ONLY};
use elaina_plugin::{agent, operation, outcome};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::header::{
    ACCEPT, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, LOCATION, RETRY_AFTER,
};
use hyper_util::client::legacy::connect::capture_connection;
use hyper::http::response::Parts;
use hyper::{Method, Request, Response, StatusCode, Uri};
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::client_login::Login;
use base::channels::cloud::{Cloud, NativeRequest};
use base::channels::discover::{self, Forced};
use base::config::{Channel, Config};
use base::forward::adapt;
use base::forward::encoding::encoded;
use base::forward::multipart::Multipart;
use base::forward::native::{self, Api, Search, SearchReply, generates};
use base::forward::outgoing::{
    HOP_BY_HOP, THINKING_BINDING_BETA, TURN_STATE, binds_thinking, escaped, native_path, official_http_order,
    order_headers, outgoing_headers, provider_id, quirks, translate_headers, upstream_uri, wire_headers,
};
use base::forward::privacy::{self, BodyCache, MessagesPrivacy};
use base::forward::references::{self, Bound, Kind};
use base::forward::relay::{self, Answer, Convert, Log, Pipe, Relay, Source};
use base::forward::scan::{self, Scan};
use base::forward::tap::{self, Gate, Reply, Tap};
use base::forward::upload::{SendBody, Unread, Upload, UploadReadError};
use base::forward::upstream::{HttpClient, explain, first_proxy, permanent_connect_error, unwritten};
use base::forward::{compact, ws};
use base::plugins::{BodyEdit, BodyStates, Opening, Same};
use base::routing::route::{CLOSED, PATIENCE, Pick, PickError, Queue, Route, Tried, bare};
use base::routing::rules::{self, Lost, Seen, classify};
use base::said::Said;
use base::reply::{Body, Unrecorded, coded_reply, json_reply, numbered, plugin_reply, reply};
use base::types::{
    AccountKind, AttemptState, Availability, CompactKind, HeaderSend, Next, Protocol, RequestRecord, RequestState, Scope,
    Transport, Try,
};
use base::{App, Snapshot, apart, now_ms, usable_key};

const MIN_RECOVERY_DELAY: Duration = Duration::from_secs(1);
/// 后面还有能用的渠道时，一个渠道的搜索最多等这么久。
const SEARCH_SWITCH: Duration = Duration::from_secs(10);
/// 没有别的渠道可换时，搜索最多等这么久。见过的成功搜索最慢 27.7 秒，留一倍余量。
const SEARCH_REPLY: Duration = Duration::from_secs(60);
/// 一次搜索连排队带换渠道最多这么久。Codex 自己不限时，出错后还会重发 4 次。
const SEARCH_TOTAL: Duration = Duration::from_secs(120);
const AUTH_HEADERS: [&str; 3] = ["authorization", "x-api-key", "x-goog-api-key"];
const WORKSPACE_HEADERS: [&str; 3] = ["openai-organization", "openai-project", "x-goog-user-project"];
fn hash_headers(headers: &HeaderMap, names: impl IntoIterator<Item = &'static str>, hasher: &mut impl Hasher) {
    for name in names {
        let values = headers.get_all(name);
        values.iter().count().hash(hasher);
        for value in values {
            value.as_bytes().hash(hasher);
        }
    }
}

fn deadline(start: Instant, timeout: Duration) -> Option<Instant> {
    (!timeout.is_zero()).then(|| start + timeout)
}

async fn before<T>(end: Option<Instant>, work: impl Future<Output = T>) -> Result<T, tokio::time::error::Elapsed> {
    match end {
        Some(at) => timeout_at(at, work).await,
        None => Ok(work.await),
    }
}

/// 非流式正文收到这么多还没完，就不再等，直接提交。
const MAX_WHOLE: usize = 32 * 1024 * 1024;
/// 上游错误正文读这么多就够判定了，剩下的边收边交给客户端。
const MAX_ERROR_BODY: usize = 64 * 1024;
const ERROR_BODY_WAIT: Duration = Duration::from_secs(10);

/// 跨请求共用的转发状态。
pub struct Engine {
    pub app: Arc<App>,
    pub(crate) references: Arc<references::References>,
    pub stopped: tokio::sync::watch::Receiver<bool>,
    /// 没有旧压缩接口、但会用新写法压缩的地址。只放内存，重启后重新认。
    no_compact: Mutex<HashSet<Arc<str>>>,
    /// 收到明确不支持远程压缩的证据后，只走网关摘要的账号和地址。只放内存，429 和普通回答不会写进来。
    summary_only: Mutex<HashSet<(u32, Arc<str>)>>,
}

impl Engine {
    pub fn new(app: Arc<App>, stopped: tokio::sync::watch::Receiver<bool>) -> Engine {
        Engine {
            app,
            stopped,
            references: Arc::default(),
            no_compact: Mutex::default(),
            summary_only: Mutex::default(),
        }
    }

    /// 清掉过期的上游对象引用，由监听循环定时调用。
    pub fn sweep(&self) {
        self.references.sweep();
        self.app.resends.sweep();
    }
}

/// 一次推理请求。已经过鉴权，凭据已经拿走。
pub struct Call<'a> {
    pub id: u64,
    pub start: Instant,
    pub client: &'a base::Client,
    pub protocol: Protocol,
    pub agent: u8,
    pub method: Method,
    /// 拼在上游前缀后面的路径。
    pub path: String,
    /// 不含凭据参数。
    pub query: String,
    pub headers: HeaderMap,
    pub credentials: HeaderMap,
    pub login: Login,
}

/// 网关自己花的时间，不含等客户端和等上游。
struct Clock {
    mark: Instant,
    spent: Duration,
}

impl Clock {
    fn pause(&mut self) {
        self.spent += self.mark.elapsed();
    }

    fn resume(&mut self) {
        self.mark = Instant::now();
    }
}

pub async fn forward(
    engine: &Arc<Engine>,
    snapshot: &Arc<Snapshot>,
    call: Call<'_>,
    body: impl hyper::body::Body<Data = Bytes, Error: std::error::Error + Send> + Send + Unpin + 'static,
) -> Response<Body> {
    forward_turn(engine, snapshot, call, body, None, None).await
}

async fn forward_turn(
    engine: &Arc<Engine>,
    snapshot: &Arc<Snapshot>,
    call: Call<'_>,
    body: impl hyper::body::Body<Data = Bytes, Error: std::error::Error + Send> + Send + Unpin + 'static,
    turn: Option<Arc<responses::Turn>>,
    frame_role: Option<guardian::Role>,
) -> Response<Body> {
    let start = call.start;
    let mut clock = Clock { mark: start, spent: Duration::ZERO };
    let app = &engine.app;
    let plugins = &snapshot.plugins;
    let Call { id, client, protocol, agent, method, path, query, headers, credentials, login, .. } = call;

    let in_path = (protocol == Protocol::Gemini)
        .then(|| "/models/".len()..path.rfind(':').unwrap_or(path.len()))
        .filter(|range| path.get(range.clone()).is_some());
    let api = (protocol == Protocol::Chat).then(|| Api::of(&path)).flatten();
    let ai_sdk = api == Some(Api::AiSdk);
    let compressed = headers.get(CONTENT_ENCODING).is_some_and(|v| v != "identity");
    let req = RequestState {
        id,
        client: client.id.clone(),
        protocol,
        operation: native::operation(&path),
        agent,
        class: elaina_plugin::class::UNKNOWN,
        stream: ai_sdk || path.ends_with(":streamGenerateContent"),
        path,
        model: String::new(),
        facts: scan::header_facts(&headers, &app.secrets),
        complete: false,
        body_bytes: 0,
        headers,
        login: if login.fits(protocol) { login.fingerprint(&app.secrets) } else { 0 },
        models: Vec::new(),
    };
    let mut log = Log::new(app.clone(), RequestRecord::new(req, now_ms(), plugins.clone()), start);
    log.record().credentials = credentials;
    if ai_sdk && plugins.ai_sdk_converter().is_none() {
        return reject(log, StatusCode::SERVICE_UNAVAILABLE, Said::new("error.ai_sdk_converter"));
    }
    if compressed {
        return reject(log, StatusCode::UNSUPPORTED_MEDIA_TYPE, Said::new("error.body_compressed"));
    }
    let multipart = if matches!(api, Some(Api::ImageEdit | Api::Transcription | Api::AudioTranslation)) {
        let kind = log.record().req.headers.get(CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or_default();
        match Multipart::from_content_type(kind) {
            Ok(None) if api != Some(Api::ImageEdit) => {
                return reject(log, StatusCode::UNSUPPORTED_MEDIA_TYPE, Said::new("error.multipart_type"));
            }
            Ok(form) => form,
            Err(key) => return reject(log, StatusCode::BAD_REQUEST, Said::new(key)),
        }
    } else {
        None
    };
    // 整个收完再选路：是不是流式、会话、强度、层级、是不是压缩，一开始就都看得准。
    clock.pause();
    let seconds = snapshot.config.wait_timeout;
    let mut left = (seconds != 0).then(|| Duration::from_secs(seconds.into()));
    let mut stop = engine.stopped.clone();
    let scan = Scan::new(protocol == Protocol::Gemini);
    let scan = if api.is_none() { scan.with_references(protocol) } else { scan };
    let (upload, received) = tokio::select! {
        biased;
        _ = stop.changed() => return shutting_down(log),
        result = Upload::read(body, scan, multipart, &snapshot.config, &mut left) => result,
    };
    clock.resume();
    let upload = Arc::new(upload);
    log.upload = Some(upload.clone());
    if let Err(unread) = received {
        return cut_short(log, unread);
    }
    let restored = if protocol == Protocol::Responses {
        apart(upload.size() as usize, || compact::restore(&upload.whole(), client.id.as_bytes(), &app.secrets))
    } else {
        Ok(None)
    };
    let restored = match restored {
        Ok(body) => body.map(Bytes::from),
        Err(message) => return reject(log, StatusCode::BAD_REQUEST, message),
    };

    if let Some(api @ (Api::Decisions | Api::SystemOne | Api::ImageEdit)) = api
        && upload.form.is_none()
    {
        let result = apart(upload.size() as usize, || api.validate(&upload.whole()));
        if let Err(key) = result {
            return reject(log, StatusCode::BAD_REQUEST, Said::new(key));
        }
    }
    if api.is_some_and(Api::nonstream) && upload.scan.stream() {
        return reject(log, StatusCode::BAD_REQUEST, Said::new("error.native_stream"));
    }
    let found = match &in_path {
        Some(range) => log.record().req.path.get(range.clone()).map(|name| (name.to_owned(), range.clone())),
        None => upload.form.as_ref().and_then(|form| form.model.as_ref()).or_else(|| upload.scan.model()).cloned(),
    };
    if api == Some(Api::AudioTranslation) && upload.form.as_ref().is_some_and(|form| form.stream) {
        return reject(log, StatusCode::BAD_REQUEST, Said::new("error.native_stream"));
    }
    let found = if api == Some(Api::Moderation) && found.is_none() {
        #[derive(serde::Deserialize)]
        struct Moderation<'a> {
            #[serde(borrow)]
            input: &'a serde_json::value::RawValue,
        }
        let body = upload.whole();
        let input = apart(body.len(), || serde_json::from_slice::<Moderation<'_>>(&body));
        if !body.trim_ascii_start().starts_with(b"{") || !input.is_ok_and(|request| request.input.get() != "null") {
            return reject(log, StatusCode::BAD_REQUEST, Said::new("error.moderation_input"));
        }
        let insert = body.len() - body.trim_ascii_start().len() + 1;
        Some(("omni-moderation-latest".into(), insert..insert))
    } else {
        found
    };
    if api.is_some() && found.as_ref().is_some_and(|(name, _)| name.trim().is_empty()) {
        return reject(log, StatusCode::BAD_REQUEST, Said::new("error.model_field"));
    }
    let query_model = if api == Some(Api::SystemOne) {
        match base::forward::native::query_model(&query) {
            Ok(model) => model,
            Err(key) => return reject(log, StatusCode::BAD_REQUEST, Said::new(key)),
        }
    } else {
        None
    };
    if let (Some((body, _)), Some((query, _))) = (&found, &query_model)
        && body != query
    {
        return reject(log, StatusCode::BAD_REQUEST, Said::new("error.systemone_model"));
    }
    let model = found.as_ref().or(query_model.as_ref());
    let req = &mut log.record().req;
    note(req, &upload, app);
    if api.is_some() {
        req.facts.compact = None;
    }
    let allowed = match model {
        Some((name, _)) => {
            req.model.clone_from(name);
            client.allows(name)
        }
        None => client.allows_all(),
    };
    // 放在权限检查之前，被拒的重发也接得上。
    let asked = log.record().req.model.clone();
    log.record().resends = app.resends.claim(&log.record().req, &asked, &upload, start.into_std());
    log.asked = Some(asked);
    if !allowed {
        let message = match model {
            Some((name, _)) => Said::new("error.model_denied").with("model", name.as_str()),
            None => Said::new("error.model_unnamed"),
        };
        return reject(log, StatusCode::FORBIDDEN, message);
    }
    let (scope, mut bound, reference) = if api.is_none() {
        let req = &log.record().req;
        let mut ids = upload.scan.references().to_vec();
        if protocol == Protocol::Responses
            && let Some(tail) = req.path.strip_prefix("/responses/")
            && tail != "compact"
        {
            let part = tail.split('/').next().unwrap_or_default();
            let id = match percent_encoding::percent_decode_str(part).decode_utf8() {
                Ok(id) if !id.is_empty() && id.len() <= references::MAX_ID_BYTES && !id.contains('/') => id,
                _ => return missing_reference(log, Kind::Response),
            };
            ids.insert(0, (Kind::Response, id.as_ref().into()));
        }
        if ids.len() > references::MAX_IDS {
            return reject(log, StatusCode::BAD_REQUEST, Said::new("attempt.bad_reference"));
        }
        let scope = (!ids.is_empty() || req.path == "/responses").then(|| base::sha256(&client.key));
        let bound = if let Some(scope) = scope.filter(|_| !ids.is_empty()) {
            match engine.references.resolve(scope, &ids) {
                Ok(bound) => bound,
                Err(kind) => return missing_reference(log, kind),
            }
        } else {
            None
        };
        let reference = ids.iter().map(|(kind, _)| *kind).min();
        (scope, bound, reference)
    } else {
        (None, None, None)
    };
    let offers = |name: &str| model.is_none() || snapshot.routes.find(protocol, name).is_some();
    if let Some(reply) = plugins.request(&mut log.record().req, &offers) {
        let response = plugin_reply(reply);
        let status = response.status();
        let record = log.record();
        record.status = status.as_u16();
        record.outcome = if status.is_success() { outcome::OK } else { outcome::ERROR };
        record.res_headers.clone_from(response.headers());
        return response;
    }

    let req = &log.record().req;
    let subpath = req.path.trim_start_matches('/').contains('/') && protocol != Protocol::Chat;
    let route = match model {
        Some(_) => snapshot.routes.find(protocol, &req.model),
        None if subpath || method != Method::POST => snapshot.routes.any(protocol),
        None => return reject(log, StatusCode::BAD_REQUEST, Said::new("error.model_field")),
    };
    let Some(route) = route else {
        if let Some(kind) = bound.as_ref().map(|bound| bound.kind).or(reference) {
            return missing_reference(log, kind);
        }
        return reject_missing_model(log, app, &snapshot, true);
    };
    let req = &log.record().req;
    if let Some(kind) = reference {
        let selected = match bound {
            Some(bound) => bound,
            None => {
                let Some(owner) = route.sole_reference_owner(req) else {
                    if kind == Kind::Response {
                        return missing_reference(log, kind);
                    }
                    return unavailable_reference(log, kind, "attempt.reference_account_unknown");
                };
                Bound { owner, kind, until: None }
            }
        };
        if kind == Kind::Response
            && (selected.until.is_none() || selected.kind != Kind::Response)
            && selected.owner.codex_login()
        {
            return missing_reference(log, kind);
        }
        bound = Some(Bound { kind, ..selected });
    }
    let guardian_settings = (protocol == Protocol::Responses && method == Method::POST && req.path == "/responses")
        .then(|| plugins.active_settings("codex-guardian", |settings| {
            (settings["reserved_concurrency"].as_u64().unwrap_or(5) as u32,
                settings["replace_review_model"].as_bool().unwrap_or(true) && client.allows("codex-auto-review")
                    && !snapshot.routes.is_off("codex-auto-review"))
        })).flatten();
    let guardian_role = if guardian_settings.is_none() || turn.is_some() {
        frame_role
    } else if upload.scan.codex_metadata() || req.headers.contains_key("x-openai-subagent") {
        apart(upload.size() as usize, || guardian::classify(Some(&req.headers), &upload.whole()))
    } else {
        None
    };
    let guardian_parent = if guardian_role == Some(guardian::Role::Reviewer) && let Some(scope) = scope {
        apart(upload.size() as usize, || {
            let id = guardian::parent_response(&upload.whole())?;
            if id.is_empty() || id.len() > references::MAX_ID_BYTES { return None; }
            engine.references.resolve(scope, &[(Kind::Response, id.into())]).ok().flatten()
        })
    } else { None };
    let reserved = guardian_settings.filter(|_| guardian_role == Some(guardian::Role::Reviewer))
        .map_or(0, |(slots, _)| slots);
    let generates = generates(&req.path);
    let sse = api.is_none() && bound.is_none() && req.stream
        && req.facts.compact.is_none() && req.operation != operation::COMPACT
        && !(generates && plugins.body_enabled())
        && !plugins.wire_enabled()
        && !req.headers.contains_key(hyper::header::UPGRADE)
        && (protocol != Protocol::Gemini || query.split('&').any(|part| part == "alt=sse"));
    let config = &snapshot.config;
    let early_at = deadline(start, Duration::from_secs(config.stream_header_after.into())).filter(|_| sse);
    if early_at.is_some() {
        let field = if upload.scan.codex_metadata() {
            Some("client_metadata")
        } else if protocol == Protocol::Messages && (upload.scan.billing_candidate() || upload.scan.messages_user()) {
            Some("system/metadata")
        } else {
            None
        };
        if let Some(field) = field
            && let Err(message) = apart(upload.size() as usize, || privacy::read_body(&upload.whole(), field).map(|_| ()))
        {
            return reject(log, StatusCode::BAD_REQUEST, message);
        }
    }
    let progress_by = if api == Some(Api::AlphaSearch) {
        Some(start + SEARCH_TOTAL)
    } else {
        deadline(start, Duration::from_secs(config.stream_progress_timeout.into())).filter(|_| req.stream)
    };
    let search = (api == Some(Api::AlphaSearch)).then(|| apart(upload.size() as usize, || Search::read(&upload.whole())));
    let early = early_at.map(|_| Arc::new(AtomicBool::new(false)));
    log.early.clone_from(&early);
    let flow = Flow {
        turn,
        engine: engine.clone(),
        protocol_version: plugins.codex_fidelity().and_then(|settings| settings.negotiated_version(&client.config.codex_profile)),
        snapshot: snapshot.clone(),
        queue: Queue::with_reserved(reserved),
        guardian_settings,
        guardian_role,
        guardian_wire: false,
        guardian_parent,
        guardian_tier: None,
        upload,
        restored,
        protocol,
        method,
        query,
        query_model,
        login,
        found,
        scope,
        bound,
        generates,
        api,
        search,
        search_reply: SEARCH_REPLY,
        log,
        clock,
        tried: Tried::default(),
        sent: 0,
        sent_at: start,
        progress_by,
        first: None,
        header_scope: app.secrets.fingerprint(client.key.as_bytes()),
        identity: 0,
        renewed: false,
        version: 0,
        left,
        stripped: None,
        summary: None,
        edited: None,
        body_states: BodyStates::default(),
        private: BodyCache::default(),
        codex_request: adapt::CodexRequest::default(),
        uncached: false,
        auto_cache: false,
        no_replay: false,
        claude_adapted: false,
        restore_tools: None,
        padded_for: None,
        sealed: false,
        cloud_body: None,
        rewritten: false,
        collect: false,
        missing: None,
        empty: None,
        error: None,
        lost: None,
        passing: false,
        steered: None,
    };
    let snapshot = snapshot.clone();
    let mut task = Box::pin(async move {
        let mut flow = flow;
        let route = if flow.found.is_some() {
            snapshot.routes.find(protocol, &flow.log.record().req.model)
        } else {
            snapshot.routes.any(protocol)
        };
        flow.run(route.expect("the same request and route snapshot")).await
    });
    let (Some(at), Some(early)) = (early_at, early) else { return task.await };
    tokio::select! {
        biased;
        reply = &mut task => reply,
        _ = sleep_until(at) => {
            early.store(true, Relaxed);
            let interval = Duration::from_secs(config.stream_keepalive.into());
            let mut response = Response::new(Body::waiting(relay::ping(protocol, agent, false), interval, task));
            *response.headers_mut() = relay::early_headers();
            response
        }
    }
}

/// 记下正文说明了什么。
fn note(req: &mut RequestState, upload: &Upload, app: &App) {
    req.complete = true;
    req.body_bytes = upload.size();
    req.stream |= upload.form.as_ref().map_or_else(|| upload.scan.stream(), |form| form.stream);
    let given = std::mem::replace(&mut req.facts, upload.scan.facts(&app.secrets));
    if given.session_known {
        (req.facts.session, req.facts.session_known) = (given.session, true);
    }
    scan::mark(req, upload.scan.compaction());
}

/// 请求体断了，或者不能用。
fn cut_short(mut log: Log, unread: Unread) -> Response<Body> {
    if unread.gone {
        log.record().error = Some(unread.reason);
        return Response::new(Body::empty());
    }
    let mut response = reject(log, unread.status, unread.reason);
    if unread.status == StatusCode::TOO_MANY_REQUESTS {
        response.headers_mut().insert(RETRY_AFTER, HeaderValue::from_static("1"));
    }
    response
}

/// 还不能用的渠道各说一句：正在检测，或检测没成功和原因，最多三个；排队的全部点名。
/// 时间 O(渠道数)，只在找不到模型时用。
fn unready(app: &App, config: &Config) -> Vec<Said> {
    let checks = app.checks();
    let mut queued = Vec::new();
    let mut said = Vec::new();
    for channel in config.channels.iter().filter(|c| c.enabled && c.discovery.endpoints.is_empty()) {
        // 登录账号的渠道不用检测。
        if usable_key(app, channel).is_none() {
            continue;
        }
        let name = channel.name.as_str();
        match checks.get(&channel.id) {
            Some(check) if check.state == "running" => {
                said.push(Said::new("attempt.checking").with("channel", name));
            }
            Some(check) if check.state == "failed" => {
                said.push(Said::new("attempt.check_failed").with("channel", name).with("why", check.reason.clone()));
            }
            _ => queued.push(name),
        }
    }
    said.truncate(3);
    if !queued.is_empty() {
        said.push(Said::new("attempt.queued").with("channels", queued));
    }
    said
}

/// 有渠道提供这个模型，但全都关着（自己关的，或整个站点关了）。时间 O(渠道数 × 模型数)，只在找不到模型时用。
fn only_off(snapshot: &Snapshot, model: &str) -> bool {
    // 自己定义的模型只看它点名的渠道。
    if let Some(own) = snapshot.config.models.iter().find(|m| m.name == model) {
        let off = |id| snapshot.config.channel(id).is_some_and(|c| !c.enabled);
        return !own.targets.is_empty() && own.targets.iter().all(|t| off(t.upstream));
    }
    let index = &snapshot.routes.index;
    let is = |name: &str| bare(name) == model || index.official(bare(name)).is_some_and(|o| **o == *model);
    let offers = |c: &&Channel| c.aliases.contains_key(model) || discover::listed_models(c).iter().any(|m| is(m));
    let mut holders = snapshot.config.channels.iter().filter(offers).peekable();
    holders.peek().is_some() && holders.all(|c| !c.enabled)
}

/// 交给客户端的失败状态码。Gemini CLI 的工具模型收到 404 会不加延时地一直重发，收到 400 就停。
fn shown_status(protocol: Protocol, status: StatusCode) -> StatusCode {
    match (protocol, status) {
        (Protocol::Gemini, StatusCode::NOT_FOUND) => StatusCode::BAD_REQUEST,
        _ => status,
    }
}

pub(crate) fn reject_missing_model(mut log: Log, app: &App, snapshot: &Snapshot, detailed: bool) -> Response<Body> {
    let model = log.record().req.model.as_str();
    let off = if snapshot.routes.is_off(model) {
        Some("error.model_off")
    } else {
        only_off(snapshot, model).then_some("error.model_channels_off")
    };
    let detail = match off {
        Some(key) => Some(Said::new(key).with("model", model)),
        None => {
            let reasons = unready(app, &snapshot.config);
            (!reasons.is_empty()).then(|| Said::new("attempt.unserved").with("model", model).with("reasons", reasons))
        }
    };
    let skip_record = detail.is_none() && !model.is_empty();
    let reason = detail.filter(|_| detailed).unwrap_or_else(|| Said::new("error.model_unserved").with("model", model));
    log.skip_record = skip_record;
    if off.is_some() {
        log.record().outcome = outcome::OFF;
    }
    let status = shown_status(log.record().req.protocol, StatusCode::NOT_FOUND);
    let mut response = reject(log, status, reason);
    if skip_record {
        response.extensions_mut().insert(Unrecorded);
    }
    response
}

fn shutting_down(log: Log) -> Response<Body> {
    reject(log, StatusCode::SERVICE_UNAVAILABLE, Said::new("attempt.shutting_down"))
}

pub(crate) fn reject(log: Log, status: StatusCode, say: impl Into<Said>) -> Response<Body> {
    refused(log, status, say, None, None, None)
}

/// `marker` 是给 Claude Code 认的拒绝原因，只写给 Messages 客户端。
fn refused(
    mut log: Log,
    status: StatusCode,
    say: impl Into<Said>,
    code: Option<String>,
    marker: Option<&str>,
    retry_after: Option<HeaderValue>,
) -> Response<Body> {
    if !log.skip_record {
        log.keep_request();
    }
    let code = code.map(|c| log.masked(c));
    let say = say.into();
    let message = say.text(&log.language());
    let mut message = log.masked(message);
    if log.skip_record {
        log::info!(target: "elainahub::forward::unserved", "{}", message.replace(['\r', '\n'], " "));
    }
    let early = log.early();
    let recorded = !log.skip_record;
    let record = log.record();
    if let Some(marker) = marker.filter(|_| record.req.protocol == Protocol::Messages) {
        message = format!("capability_rejected: {marker} {message}");
    }
    if recorded {
        message = numbered(&message, record.req.id);
    }
    if record.outcome != outcome::OFF {
        record.outcome = outcome::ERROR;
    }
    record.error = Some(say);
    if early {
        let event = relay::cut_event(record.req.protocol, &message);
        return reply(StatusCode::OK, "text/event-stream", event);
    }
    record.status = status.as_u16();
    let mut response = coded_reply(record.req.protocol, status, &message, code);
    if let Some(after) = retry_after {
        response.headers_mut().insert(RETRY_AFTER, after);
    }
    record.res_headers.clone_from(response.headers());
    response
}

fn unavailable_reference(log: Log, kind: Kind, reason: &'static str) -> Response<Body> {
    let field = if kind == Kind::File { "file_id" } else { "cachedContent" };
    reject(log, StatusCode::BAD_REQUEST, Said::new(reason).with("field", field))
}

/// OpenAI 客户端看到这个 code 后会重发完整历史。
fn missing_reference(mut log: Log, kind: Kind) -> Response<Body> {
    if kind != Kind::Response {
        return unavailable_reference(log, kind, "attempt.reference_unavailable");
    }
    let say = Said::new("attempt.no_continuation");
    if log.early() { return reject(log, StatusCode::BAD_REQUEST, say) }
    let message = numbered(&say.text(&log.language()), log.record().req.id);
    let mut response = reject(log, StatusCode::BAD_REQUEST, say);
    let error = serde_json::json!({"message": message, "type": "invalid_request_error",
        "param": "previous_response_id", "code": "previous_response_not_found"});
    let body = json_reply(StatusCode::BAD_REQUEST, &serde_json::json!({ "error": error }));
    *response.body_mut() = body.into_body();
    response
}

/// 改过的正文里模型名的位置。原来的已经扫过一遍，不会带来新的错误；万一有，就当作没找到。O(正文)，只在要换名字时用。
fn model_range(body: &[u8]) -> Option<Range<usize>> {
    let mut scan = Scan::new(false);
    scan.feed(body).ok()?;
    scan.model().map(|(_, range)| range.clone())
}

/// 把新模型名拼进正文。时间 O(正文)。
fn spliced(body: &[u8], range: Range<usize>, name: &[u8]) -> Bytes {
    let mut out = Vec::with_capacity(body.len() - range.len() + name.len());
    out.extend_from_slice(&body[..range.start]);
    out.extend_from_slice(name);
    out.extend_from_slice(&body[range.end..]);
    out.into()
}

/// 把回复换成一段 JSON。
fn plain(answer: &mut Answer, body: Bytes) {
    answer.source = None;
    answer.sse = false;
    answer.replace(body);
    answer.head.headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
}

static NO_HEADERS: LazyLock<HeaderMap> = LazyLock::new(HeaderMap::new);

/// 换一条新连接重放。
const REPLAY: &str = "attempt.replay";
/// 比这小的块，扣留时复制出来。
const SMALL_CHUNK: usize = 4096;

enum Step {
    Next,
    Exclude(u32, Next),
    /// 同一个候选再来一次，以及为什么。
    Same(Pick, &'static str),
    /// `then` 是原地重试用完后的下一步，`again` 是候选用尽后等一会儿还能再轮一遍。
    Retry { pick: Pick, then: Next, unsent: bool, again: bool },
    /// 不再试了，交付手上最好的结果。
    Stop,
    Deliver(Box<Answer>, u8),
    /// 网关自己的错误。
    Reject(StatusCode, Said),
    /// 客户端走了。
    Gone,
    MissingReference(Kind),
}

/// 这一次发不出去。
enum Unsendable {
    NoThinkingChange,
    Convert(Said),
    Reject(StatusCode, Said),
    /// 客户端正文不合规矩或读不出来，本地回 400，不发上游。
    BadRequest(Said),
    /// 插件出错又不能跳过。
    Refused(Said),
}

/// 一次发送的结果。
enum Sent {
    /// 还没发，走 HTTP。
    Http(Request<SendBody>),
    Answered(Response<Incoming>),
    Socket(Box<Parts>, Box<ws::Live>, Option<ws::Binding>),
    NoContinuation,
    UploadFailed(Said),
}

enum Held {
    /// 插件出错又不能跳过，请求必须失败（R01）。
    Refused(Said),
    /// 出现了内容，后面边收边发。
    Commit,
    /// 收完了整个回复。
    Good,
    Empty,
    Unreadable,
    /// 内容之前就报错了，正文是错误事件或错误 JSON。
    Failed(Bytes),
    Lost(Lost, Said),
}

#[derive(Clone, Copy)]
enum Summary {
    Legacy,
    V2 { stream: bool },
}

struct EditedBody {
    channel: u32,
    protocol: Protocol,
    model: String,
    input: Bytes,
    edit: BodyEdit,
}

struct Flow {
    turn: Option<Arc<responses::Turn>>,
    engine: Arc<Engine>,
    protocol_version: Option<HeaderValue>,
    snapshot: Arc<Snapshot>,
    queue: Queue,
    guardian_settings: Option<(u32, bool)>,
    guardian_role: Option<guardian::Role>,
    guardian_wire: bool,
    guardian_parent: Option<Bound>,
    guardian_tier: Option<String>,
    upload: Arc<Upload>,
    restored: Option<Bytes>,
    protocol: Protocol,
    method: Method,
    query: String,
    query_model: Option<(String, Range<usize>)>,
    login: Login,
    /// 客户端写的模型名，和它在正文（Gemini 是路径）里的位置。
    found: Option<(String, Range<usize>)>,
    scope: Option<references::Scope>,
    bound: Option<Bound>,
    generates: bool,
    api: Option<Api>,
    search: Option<Search>,
    /// 这一次搜索最多等多久。
    search_reply: Duration,
    log: Log,
    clock: Clock,
    /// 这一轮不再选的账号。
    tried: Tried,
    sent: u32,
    sent_at: Instant,
    progress_by: Option<Instant>,
    first: Option<u32>,
    header_scope: u64,
    identity: u64,
    renewed: bool,
    version: u32,
    left: Option<Duration>,
    /// 被拒后改过、用来重试的正文：剥掉了加密推理，或者补了空的 thinking 块。
    stripped: Option<Bytes>,
    summary: Option<Summary>,
    edited: Option<EditedBody>,
    body_states: BodyStates,
    private: BodyCache,
    codex_request: adapt::CodexRequest,
    /// 上游不认自动缓存的顶层字段，重试和之后的尝试都不写。
    uncached: bool,
    /// 本次转换实际添加了自动缓存标记。
    auto_cache: bool,
    /// 本次转换可能发出按次计费的操作，而且设置里关了联网搜索故障转移。
    no_replay: bool,
    /// 本次正文按 Claude Code 适配好了，地址要配 `?beta=true`。
    claude_adapted: bool,
    /// 本次尝试给非官方客户端的工具名加了前缀，回给客户端时要还原。
    restore_tools: Option<adapt::Restore>,
    /// 空的 thinking 块没有签名，别的账号可能不认，所以补过的正文只发给要它的账号。
    padded_for: Option<u32>,
    /// 剥过以后，正文里还有压缩密文。
    sealed: bool,
    cloud_body: Option<Result<NativeRequest, &'static str>>,
    /// 这一次把旧写法的压缩请求改成了新写法。
    rewritten: bool,
    /// 客户端要整段回复，这一次却只能向上游要流，收完再合成。
    collect: bool,
    /// 这个请求里回过“没有旧压缩接口”的地址。
    missing: Option<Arc<str>>,
    /// 最近一次空回复，和最近一个真实的错误响应。
    empty: Option<Box<Answer>>,
    error: Option<Box<Answer>>,
    lost: Option<(StatusCode, Said)>,
    /// 上面留着的失败过会儿能好（限流、过载、断线），客户端可以重试。
    passing: bool,
    /// 渠道的重试状态码让原候选重发时，当时的规则编号。重发又败在同一条上不再记冷却和失败，换候选时清掉。
    steered: Option<u8>,
}

impl Flow {
    async fn run(mut self, route: &Route) -> Response<Body> {
        let config = &self.snapshot.config;
        let max_tries = config.max_tries;
        // 搜索卡一次就很久，不在原渠道重发，直接换下一个。
        let max_retries = if self.api == Some(Api::AlphaSearch) { 0 } else { config.max_same_channel_retries };
        let retry_delay = Duration::from_millis(u64::from(config.retry_delay_ms).max(1));
        let recovery_delay = retry_delay.max(MIN_RECOVERY_DELAY);
        let bound = self.bound.is_some();
        let bound_expiry = self.bound.as_ref().and_then(|bound| bound.until.map(|until| (until, bound.kind)));
        let bound_until = bound_expiry.map(|(until, _)| until);
        let mut same: Option<(Pick, &'static str)> = None;
        let mut retries = 0;
        let mut replays = HashMap::new();
        let mut retry_at: Option<Instant> = None;
        let mut restart_at = None;
        let mut recovery_end = None;
        let mut retry_by = None;
        let mut until = 0;
        while max_tries == 0 || self.sent < max_tries {
            let send_by = self.progress_by.into_iter().chain(retry_by).chain(bound_until).min();
            if let Some(at) = retry_at.take() {
                self.clock.pause();
                let mut stopped = self.engine.stopped.clone();
                tokio::select! {
                    biased;
                    _ = stopped.changed() => return shutting_down(self.log),
                    _ = sleep_until(send_by.map_or(at, |end| end.min(at))) => {}
                }
                self.clock.resume();
            }
            if let Some((until, kind)) = bound_expiry
                && Instant::now() >= until
            {
                return missing_reference(self.log, kind);
            }
            if send_by.is_some_and(|end| Instant::now() >= end) {
                break;
            }

            let (pick, why) = match same.take() {
                Some(again) => again,
                None => match self.choose(route, send_by).await {
                    Ok(pick) => {
                        retries = 0;
                        self.steered = None;
                        let why = pick.why;
                        (pick, why)
                    }
                    Err(error) => {
                        if self.engine.stopped.has_changed().unwrap_or(true) {
                            return shutting_down(self.log);
                        }
                        if let Some((until, kind)) = bound_expiry
                            && Instant::now() >= until
                        {
                            return missing_reference(self.log, kind);
                        }
                        if matches!(error, PickError::LoginModel) && self.sent == 0 {
                            return reject_missing_model(self.log, &self.engine.app, &self.snapshot, true);
                        }
                        if self.tried.restart() {
                            retry_by = recovery_end;
                            retry_at = restart_at.take();
                            continue;
                        }
                        if let PickError::Unavailable(earliest) = error {
                            until = earliest;
                        }
                        break;
                    }
                },
            };

            let slot = pick.slot;
            if self.search.is_some() {
                let more = (max_tries == 0 || self.sent + 1 < max_tries)
                    && route.another(&self.log.record().req, slot, &self.tried, &self.snapshot.plugins);
                self.search_reply = if more { SEARCH_SWITCH } else { SEARCH_REPLY };
            }
            let mut stopped = self.engine.stopped.clone();
            let step = tokio::select! {
                biased;
                _ = stopped.changed() => {
                    self.log.end(outcome::ERROR, 1);
                    return shutting_down(self.log);
                }
                step = self.attempt(pick, why, retry_by) => step,
            };
            match step {
                Step::Next => self.tried.insert(slot, false),
                Step::Exclude(slot, next) => route.exclude(slot, next, &mut self.tried, false),
                Step::Same(pick, why) => same = Some((pick, why)),
                Step::Retry { pick, then, unsent, again } => {
                    let now = Instant::now();
                    let pinned = bound || self.log.compacts() == Some(CompactKind::Remote);
                    // 未发出的失败允许再轮一遍，但已经用掉的重发次数仍然计入。
                    let can_replay = unsent || replays.get(&slot).copied().unwrap_or(0) < max_retries;
                    let left = retries < max_retries && can_replay;
                    if left && !unsent {
                        *replays.entry(slot).or_insert(0) += 1;
                    }
                    // 别的请求正在试探这个地址就不凑上去，这一次留到下一轮。
                    let replay = left && (pinned || self.log.enter(&pick));
                    let again = again || left && !replay;
                    retry_by = again.then(|| *recovery_end.get_or_insert(now + PATIENCE));
                    retry_at = Some(now + retry_delay);
                    if replay {
                        retries += 1;
                        same = Some((pick, REPLAY));
                    } else if pinned {
                        if !unsent {
                            break;
                        }
                        same = Some((pick, REPLAY));
                        retry_at = Some(now + recovery_delay);
                    } else {
                        route.exclude(slot, then, &mut self.tried, again);
                        // 换别家时不受这个期限管，重新轮选时才算。
                        retry_by = None;
                        if again {
                            restart_at = Some(now + recovery_delay);
                        }
                    }
                }
                Step::Stop => break,
                Step::Deliver(answer, outcome) => return self.deliver(*answer, outcome),
                Step::Reject(status, message) => return reject(self.log, status, message),
                Step::Gone => return Response::new(Body::empty()),
                Step::MissingReference(kind) => return missing_reference(self.log, kind),
            }
        }
        self.give_up(route, until)
    }

    fn streaming(&mut self) -> bool {
        self.log.record().req.stream
    }

    fn progress_expired(&self) -> bool {
        self.progress_by.is_some_and(|at| Instant::now() >= at)
    }

    fn first_deadline(&self) -> Option<Instant> {
        let search = self.search.as_ref().map(|_| self.sent_at + self.search_reply);
        deadline(self.sent_at, self.log.first_timeout()).into_iter().chain(self.progress_by).chain(search).min()
    }

    /// 等到时限的说法。搜索单独点名，免得看成对话超时。
    fn overdue(&self, usual: Said) -> Said {
        match self.api {
            Some(Api::AlphaSearch) => {
                Said::new("attempt.search_timeout").with("seconds", self.sent_at.elapsed().as_secs())
            }
            _ => usual,
        }
    }

    /// 选下一个候选。没有就返回最早的恢复时间，0 表示不知道。
    async fn choose(&mut self, route: &Route, send_by: Option<Instant>) -> Result<Pick, PickError> {
        self.clock.pause();
        let (record, flight, secrets) = self.log.routing();
        let RequestRecord { req, skipped, credentials, .. } = record;
        let first = self.first.is_none();
        let named = |req: &RequestState| {
            if first {
                flight.named(req, credentials, secrets);
            }
        };
        let mut stop = self.engine.stopped.clone();
        let owner = self.bound.as_ref().map(|bound| &bound.owner);
        let sticky = self.engine.app.pool.sticky();
        let cited = self.search.as_ref().and_then(|search| {
            let session = search.session.as_deref()?;
            search.references.iter().find_map(|id| sticky.cited(&req.client, session, id.as_bytes()))
        });
        let picking = route.pick(req, &self.tried, owner, cited, &self.snapshot.plugins, skipped, self.left, &mut self.queue, named);
        let picked = tokio::select! {
            biased;
            _ = stop.changed() => Err(PickError::Unavailable(0)),
            result = before(send_by, base::forward::upload::wait(&mut self.left, picking)) => {
                match result {
                    Ok(Some(pick)) => pick,
                    Ok(None) | Err(_) => Err(PickError::Unavailable(0)),
                }
            },
        };
        self.queue.finish();
        self.clock.resume();
        picked
    }

    async fn attempt(&mut self, pick: Pick, why: &'static str, retry_by: Option<Instant>) -> Step {
        self.auto_cache = false;
        self.no_replay = false;
        self.claude_adapted = false;
        self.restore_tools = None;
        self.summary = None;
        let plugins = &self.snapshot.plugins;
        let (account, channel) = (pick.account.clone(), pick.channel.clone());
        if let Some(bound) = &self.bound
            && !bound.accepts(&account)
        {
            return Step::MissingReference(bound.kind);
        }
        let target = pick.protocol;
        let declared_generation_only = account.kind == AccountKind::ApiKey && channel.compact == Availability::No;
        let learned_summary_only = account.kind == AccountKind::ApiKey
            && channel.compact == Availability::Unknown
            && self
                .engine
                .summary_only
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&(account.id, pick.prefix.clone()));
        let summarize = self.protocol == Protocol::Responses
            && self.log.compacts() == Some(CompactKind::Remote)
            && (target != Protocol::Responses || declared_generation_only || learned_summary_only);
        self.summary = summarize.then_some(
            if self.log.record().req.operation == operation::COMPACT {
                Summary::Legacy
            } else {
                Summary::V2 { stream: self.log.record().req.stream }
            },
        );
        let cloud_error = if target != Protocol::Chat
            && let Some(cloud) = Cloud::of(&channel.preset)
        {
            if self.method != Method::POST {
                Some("attempt.cloud_native_operation")
            } else {
                let (upload, restored) = (&self.upload, &self.restored);
                let body = self.cloud_body.get_or_insert_with(|| {
                    NativeRequest::read(target, &restored.clone().unwrap_or_else(|| upload.whole()))
                });
                match body {
                    Ok(body) => body.check(cloud, target).err(),
                    Err(why) => return Step::Reject(StatusCode::BAD_REQUEST, Said::new(*why)),
                }
            }
        } else {
            None
        };
        let started_ms = now_ms();
        let first = *self.first.get_or_insert(account.id);

        let record = self.log.record();
        let seq = record.tries.len() as u32 + 1;
        let req = &record.req;
        let fidelity = plugins.codex_fidelity();
        let fidelity_enabled = fidelity.is_some();
        let claude = adapt::claude_applies(fidelity.is_some_and(|settings| settings.claude_adaptation), req, account.kind, target, &pick.prefix, self.generates, self.summary.is_some());
        let codex = adapt::codex_applies(fidelity.is_some_and(|settings| settings.codex_adaptation), req, account.kind, target, &pick.prefix, self.generates);
        let responses = target == Protocol::Responses && self.method == Method::POST
            && self.generates && req.operation == operation::GENERATE;
        let account_fields = responses && fidelity.is_some_and(|settings| settings.account_request_fields)
            && account.kind == AccountKind::Codex && req.facts.compact.is_none()
            && base::accounts::oauth::official(AccountKind::Codex, target).is_some_and(|url| url == pick.prefix);
        let codex_wire = responses && (account.kind == AccountKind::Codex || provider_id(&channel) == "codex");
        self.guardian_wire = codex_wire && self.guardian_settings.is_some();
        self.guardian_tier = None;
        let model_sent = if self.guardian_wire && self.guardian_role == Some(guardian::Role::Reviewer)
            && self.guardian_settings.is_some_and(|(_, replace)| replace)
        {
            "codex-auto-review"
        } else {
            pick.rename.as_deref().unwrap_or(&req.model)
        }.to_owned();
        let codex_state = codex_wire || responses && self.protocol == Protocol::Responses && req.agent == agent::CODEX;
        let mut entry = Try {
            seq,
            channel_id: channel.id,
            account_id: account.id,
            channel: channel.name.as_str().into(),
            account: account.config().label.as_str().into(),
            protocol: target,
            transport: Transport::Http,
            model_sent: model_sent.clone(),
            official: self.snapshot.routes.index.official(&model_sent).cloned(),
            status: 0,
            started_ms,
            duration_ms: 0,
            ttft_ms: None,
            timing: Default::default(),
            rule: 0,
            error: None,
            why: cloud_error.unwrap_or(why),
            body_bytes: req.body_bytes,
            // 凭据加上以后、发送之前才抄下来。
            req_headers: HeaderMap::new(),
            head_send: HeaderSend::NotSent,
            ws_head: None,
            res_headers: HeaderMap::new(),
            events: Vec::new(),
            interaction: None,
            received: 0,
            searches: 0,
            partial: false,
            losses: Vec::new(),
            upstream_ws: false,
            ws_conn: 0,
            ws_fallback: 0,
            ws_error: None,
        };
        if let Some(why) = cloud_error {
            self.log.begin(pick, entry);
            return self.fail(Seen { lost: Some(Lost::Convert), ..self.seen() }, None, Said::new(why)).await;
        }
        // 同协议的 Codex 客户端本来就合要求，不为它读整个正文。
        let forced = (account.kind == AccountKind::Codex
            && req.operation == operation::GENERATE
            && (target != self.protocol || req.agent != agent::CODEX))
            .then(|| discover::preset("codex").map(|p| &p.forced))
            .flatten();
        let moved = first != account.id;
        let mut headers = outgoing_headers(&req.headers, moved);
        let mut route = DefaultHasher::new();
        (account.generation, &pick.prefix, target).hash(&mut route);
        if account.kind == AccountKind::ClientLogin {
            req.login.hash(&mut route);
        }
        let route = route.finish().max(1);
        if target != self.protocol {
            entry.losses = privacy::headers(&mut headers);
            translate_headers(&mut headers, target, claude, codex);
        }
        let attempt =
            AttemptState { req, seq, protocol: target, channel: channel.id, account: account.id, model: &model_sent };
        let allowed = plugins.outbound(&attempt, &mut headers);
        let prefix = pick.prefix.clone();
        self.log.begin(pick, entry);
        if let Err(message) = allowed {
            // 跳过这种插件会串号，所以整个请求失败（R01）。
            return self.refuse(message.into());
        }

        self.rewritten = self.summary.is_none() && target == Protocol::Responses
            && self.log.record().req.operation == operation::COMPACT
            && (account.kind != AccountKind::ApiKey
                || self.missing.as_ref() == Some(&prefix)
                || self.engine.no_compact.lock().unwrap_or_else(PoisonError::into_inner).contains(&prefix));
        if self.rewritten {
            headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
        }
        if self.api == Some(Api::AiSdk) {
            headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        let streams = forced.is_some_and(|f| f.set.get("stream").is_some_and(|v| v == true));
        self.collect = self.summary.is_some() || streams && !self.streaming();
        if self.collect || self.rewritten {
            self.limit_stream_progress();
        }
        let edited = if self.generates && self.snapshot.plugins.body_enabled() {
            match apart(self.upload.size() as usize, || self.edit_body(&channel, target, &model_sent)) {
                Ok(edited) => edited,
                Err((status, message)) => {
                    self.log.skip_request_body = true;
                    self.log.end(outcome::ERROR, 1);
                    return Step::Reject(status, message);
                }
            }
        } else {
            None
        };
        let privacy = MessagesPrivacy::new(target, &prefix, account.kind);
        if self.method == Method::POST && self.protocol == Protocol::Messages
            && privacy.may_echo(&self.upload.scan) && self.log.record().error_identifiers.is_none()
        {
            let size = self.upload.size() as usize;
            let identifiers = apart(size, || privacy::error_identifiers(&self.upload.whole()));
            self.log.record().error_identifiers = Some(identifiers);
        }
        let edited = if self.method == Method::POST && self.protocol == Protocol::Messages
            && privacy.needs_body(&self.upload.scan, edited.is_some())
        {
            let input = edited.clone().unwrap_or_else(|| self.latest());
            match apart(input.len(), || privacy.body(input, &mut self.private)) {
                Ok(Some((body, fields))) => {
                    self.log.this().losses.extend(fields.into_iter().map(Box::<str>::from));
                    Some(body)
                }
                Ok(None) => edited,
                Err(message) => {
                    self.log.end(outcome::ERROR, 1);
                    return Step::Reject(StatusCode::BAD_REQUEST, message);
                }
            }
        } else {
            edited
        };

        let app = self.engine.app.clone();
        let sticky = app.pool.sticky();
        let bound_expiry = self.bound.as_ref().and_then(|bound| bound.until.map(|until| (until, bound.kind)));
        let send_by = self.progress_by.into_iter().chain(retry_by).chain(bound_expiry.map(|(until, _)| until)).min();
        match before(send_by, app.pool.auth(&account)).await {
            Ok(Ok(auth)) => {
                if moved {
                    for name in WORKSPACE_HEADERS {
                        headers.remove(name);
                    }
                }
                self.version = auth.version;
                auth.apply(target, &mut headers);
            }
            Ok(Err(e)) => {
                let message: Said = e.into();
                self.log.this().error = Some(message.clone());
                if let Some(bound) = &self.bound {
                    self.log.end(outcome::ERROR, 31);
                    return Step::MissingReference(bound.kind);
                }
                // 号池自己记着这个账号为什么取不到凭据，这里只换人。
                if !self.passing {
                    self.error = None;
                    self.lost = Some((StatusCode::BAD_GATEWAY, message));
                }
                return self.end(outcome::ERROR, 31).err().unwrap_or(Step::Next);
            }
            Err(_) => {
                if let Some((until, kind)) = bound_expiry && Some(until) == send_by {
                    self.log.end(outcome::ERROR, 1);
                    return Step::MissingReference(kind);
                }
                if retry_by.is_some_and(|end| Some(end) == send_by) {
                    self.log.end(outcome::ERROR, 17);
                    return Step::Stop;
                }
                self.log.this().error = Some(Said::rule(12));
                self.log.end(outcome::ERROR, 12);
                return Step::Reject(StatusCode::GATEWAY_TIMEOUT, Said::rule(12));
            }
        }
        if account.kind == AccountKind::ClientLogin {
            self.login.apply(&mut headers);
        }
        let mut identity = DefaultHasher::new();
        route.hash(&mut identity);
        if account.kind == AccountKind::ApiKey {
            hash_headers(&headers, AUTH_HEADERS, &mut identity);
        }
        hash_headers(&headers, ["chatgpt-account-id"].into_iter().chain(WORKSPACE_HEADERS), &mut identity);
        let identity = identity.finish().max(1);
        if let Some(bound) = &self.bound
            && bound.owner.identity != 0 && bound.owner.identity != identity
        {
            self.log.end(outcome::ERROR, 1);
            return Step::MissingReference(bound.kind);
        }
        self.identity = identity;
        let has_turn_state = headers.contains_key(TURN_STATE);
        let stale_turn_state = headers.get_all(TURN_STATE).iter().any(|value| {
            moved || sticky.owner(self.header_scope, value.as_bytes()) != Some(identity)
        });
        if stale_turn_state {
            headers.remove(TURN_STATE);
        }
        // 已绑定的引用或轮次令牌比会话粘性更能证明正文属于当前账号。
        let reset_account = codex_state && (moved || !(self.bound.as_ref().is_some_and(|bound| bound.until.is_some())
            || if has_turn_state {
                !stale_turn_state
            } else {
                let req = &self.log.record().req;
                account.kind != AccountKind::ClientLogin && req.facts.session_known
                    && sticky.find(req, self.snapshot.config.sticky_minutes * 60) == Some(account.id)
            }));
        if reset_account {
            for name in ["traceparent", "tracestate", "sentry-trace", "baggage"] {
                if headers.remove(name).is_some() {
                    self.log.this().losses.push(name.into());
                }
            }
        }
        let native = fidelity_enabled && codex_wire && self.protocol == Protocol::Responses;
        let low_for_none = native && account.catalog_models().is_some_and(|models| {
            models.iter().find(|row| row["slug"].as_str() == Some(model_sent.as_str()))
                .and_then(|row| row["supported_reasoning_levels"].as_array()).is_some_and(|levels| {
                    levels.iter().any(|level| level["effort"] == "low")
                        && levels.iter().all(|level| level["effort"].as_str().is_some_and(|s| s != "none"))
                })
        });
        self.codex_request = adapt::CodexRequest {
            normalize: fidelity_enabled && codex_wire, reset_account, low_for_none,
            translated: codex_wire && self.protocol == Protocol::Chat && self.api.is_none(),
        };
        let removed = privacy::upstream_headers(&mut headers, &prefix, fidelity_enabled);
        self.log.this().losses.extend(removed);
        if codex {
            self.adapt_codex_headers(&mut headers);
        }
        if fidelity_enabled && codex_wire && let Some(version) = &self.protocol_version {
            headers.insert("version", version.clone());
        }
        if account_fields && self.guardian_role.is_none() {
            let installation = adapt::codex_installation(&self.engine.app.secrets, account.id);
            headers.insert("x-codex-installation-id", HeaderValue::from_str(&installation).expect("installation UUID"));
        }
        let prepared = apart(self.upload.size() as usize, || {
            self.outgoing_body(&channel, &prefix, target, &model_sent, forced, edited, &mut headers, claude, codex)
        });
        let (mut path, body, pipe) = match prepared {
            Ok(prepared) => prepared,
            Err(Unsendable::NoThinkingChange) => {
                self.log.this().error = Some(Said::rule(47));
                return self.end(outcome::ERROR, 47).err().unwrap_or(Step::Stop);
            }
            Err(Unsendable::Convert(message)) => {
                return self.fail(Seen { lost: Some(Lost::Convert), ..self.seen() }, None, message).await;
            }
            Err(Unsendable::Reject(status, message)) => {
                self.log.end(outcome::ERROR, 14);
                return Step::Reject(status, message);
            }
            Err(Unsendable::BadRequest(message)) => {
                self.log.end(outcome::ERROR, 1);
                return Step::Reject(StatusCode::BAD_REQUEST, message);
            }
            Err(Unsendable::Refused(message)) => return self.refuse(message),
        };
        if self.progress_expired() {
            self.log.this().error = Some(Said::rule(12));
            self.log.end(outcome::ERROR, 12);
            return Step::Reject(StatusCode::GATEWAY_TIMEOUT, Said::rule(12));
        }
        if let Some(bound) = &self.bound
            && !bound.accepts(&account)
        {
            self.log.end(outcome::ERROR, 1);
            return Step::MissingReference(bound.kind);
        }
        if target == self.protocol && !self.query.is_empty() {
            path.push('?');
            if let Some((_, range)) = self.query_model.as_ref().filter(|(name, _)| *name != model_sent) {
                use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
                path.push_str(&self.query[..range.start]);
                path.extend(utf8_percent_encode(&model_sent, NON_ALPHANUMERIC));
                path.push_str(&self.query[range.end..]);
            } else {
                path.push_str(&self.query);
            }
        }
        if self.claude_adapted {
            adapt::claude_beta_path(&mut path);
        }
        if self.guardian_wire {
            guardian::headers(&mut headers, self.guardian_role, &model_sent, self.guardian_tier.as_deref());
        }
        let url = format!("{prefix}{path}");
        wire_headers(&url, hyper::body::Body::size_hint(&body).exact(), &mut headers);
        let header_order = (fidelity_enabled && target == self.protocol).then(|| official_http_order(target, &prefix)).flatten();
        let request = upstream_uri(&url, why == REPLAY, &mut headers).map(|uri| {
            if let Some(order) = header_order {
                order_headers(&mut headers, order);
            }
            let mut request = Request::new(body);
            *request.method_mut() = self.method.clone();
            *request.uri_mut() = uri;
            *request.headers_mut() = headers;
            request
        });
        if let Ok(request) = &request {
            self.log.this().req_headers = request.headers().clone();
        }
        let ready = app.upstreams.for_account(&channel, &account, &self.snapshot.config.proxy).and_then(|client| Ok((client, request?)));
        let socket = channel.websocket
            && target == Protocol::Responses
            && Cloud::of(&channel.preset).is_none()
            && !self.rewritten
            && self.bound.as_ref().is_none_or(|bound| bound.kind != Kind::Response || bound.owner.socket.is_some())
            && self.log.record().req.operation == operation::GENERATE
            && self.log.compacts().is_none()
            && (self.streaming() || self.collect);
        // Codex 登录账号的 HTTP 接口不认 `previous_response_id`。AxonHub 走 HTTP 时直接删掉；我们不删，
        // 客户端可能只发了新增内容，删了会答非所问还照样扣费，回错误让它重发全量。
        let needs_socket = self.bound.as_ref().is_some_and(|bound| bound.owner.socket.is_some()
            || bound.kind == Kind::Response && account.kind == AccountKind::Codex);
        let sent = match ready {
            Err(message) => Err((Lost::BadEndpoint, message)),
            Ok((client, mut request)) => {
                if self.guardian_wire && !moved && let Some(parent) = &self.guardian_parent
                    && parent.accepts(&account) && parent.owner.identity == identity
                    && parent.owner.matches(&account, &prefix, target, self.log.record().req.login)
                    && let Some(cookie) = parent.owner.affinity.as_ref().and_then(|pin| pin.cookie(request.uri(), request.headers()))
                    && !request.headers().contains_key(hyper::header::COOKIE)
                {
                    request.headers_mut().insert(hyper::header::COOKIE, cookie);
                }
                if retry_by.is_some_and(|end| Instant::now() >= end) {
                    self.log.end(outcome::ERROR, 17);
                    return Step::Stop;
                }
                if needs_socket && !socket {
                    self.log.this().error = Some(Said::new("attempt.no_continuation"));
                    self.log.end(outcome::ERROR, 1);
                    return Step::MissingReference(Kind::Response);
                }
                self.sent += 1;
                self.sent_at = Instant::now();
                self.clock.pause();
                let sent = match if socket {
                    let (snapshot, own) = (self.snapshot.clone(), account.config());
                    let proxy = first_proxy(&own.proxy, &channel.proxy, &snapshot.config.proxy);
                    self.socket(&client, account.id, proxy, &url, request, header_order.is_some(), needs_socket, retry_by).await
                } else {
                    Ok(Sent::Http(request))
                } {
                    Ok(Sent::Http(_)) if needs_socket => Ok(Sent::NoContinuation),
                    Ok(Sent::Http(request)) => self.response(&client, request, retry_by).await,
                    other => other,
                };
                self.clock.resume();
                sent
            }
        };
        let (head, source, binding) = match sent {
            Ok(Sent::Socket(head, live, binding)) => (*head, Source::Socket(live), binding),
            Ok(Sent::Answered(response)) => {
                let (head, body) = response.into_parts();
                (head, Source::Http(body), None)
            }
            Ok(Sent::Http(_)) => unreachable!("sent above"),
            Ok(Sent::NoContinuation) => {
                self.log.end(outcome::ERROR, 1);
                return Step::MissingReference(Kind::Response);
            }
            Ok(Sent::UploadFailed(message)) => {
                self.log.this().error = Some(message.clone());
                self.log.end(outcome::ERROR, 1);
                return Step::Reject(StatusCode::INSUFFICIENT_STORAGE, message);
            }
            Err((lost, message)) => {
                return self.fail(Seen { lost: Some(lost), ..self.seen() }, None, message).await;
            }
        };
        let affinity = if self.guardian_wire && self.guardian_role.is_none() {
            match &source {
                Source::Socket(live) => live.affinity.clone(),
                _ => references::Affinity::capture(&url, &self.log.this().req_headers, &head.headers),
            }
        } else { None };
        self.receive(head, source, pipe, binding, affinity).await
    }

    /// 握手失败或能确认未执行时才退回 HTTP。时间和空间 O(请求体 + 首条消息)。
    async fn socket(
        &mut self,
        client: &HttpClient,
        account: u32,
        proxy: &str,
        url: &str,
        request: Request<SendBody>,
        official_order: bool,
        needs_socket: bool,
        retry_by: Option<Instant>,
    ) -> Result<Sent, (Lost, Said)> {
        let (parts, body) = request.into_parts();
        let bytes = match body.collect().await {
            Ok(all) => all.to_bytes(),
            Err(e) => return Err((Lost::Timeout, Said::new("attempt.stream_broken").with("detail", e.to_string()))),
        };
        let pool = self.engine.app.upstreams.sockets.clone();
        // 正文推断的会话可能跨对话相同，只允许显式会话头触发自动续接。
        let track = !self.no_replay && self.log.kind() == AccountKind::Codex
            && self.log.record().req.operation == operation::GENERATE
            && scan::session_header(&self.log.record().req.headers).is_some();
        let skip = if !needs_socket && pool.cooling(account, url) {
            Err(ws::FALLBACK_COOLING)
        } else {
            apart(bytes.len(), || ws::create(&bytes, track)).ok_or(ws::FALLBACK_BODY)
        };
        let create = match skip {
            Ok(create) => create,
            Err(reason) => {
                self.log.this().ws_fallback = reason;
                return Ok(Sent::Http(Request::from_parts(parts, bytes.into())));
            }
        };
        let req = &self.log.record().req;
        let compression = self.snapshot.plugins.active_settings("responses-websocket", |settings|
            settings["upstream_compression"].as_bool().unwrap_or(true)).unwrap_or(false);
        let required = self.bound.as_ref().and_then(|bound| bound.owner.socket);
        let session = required.map_or_else(|| {
            if req.facts.session == 0 && self.scope.is_some() { req.id } else { req.facts.session }
        }, |bound| bound.session);
        // 每轮都变的头不进键，否则永远复用不上。换凭据、改代理会换键，旧连接空闲到期关掉。
        let key = (session != 0).then(|| {
            let mut hasher = DefaultHasher::new();
            (url, proxy, &*req.client, session, self.identity, compression).hash(&mut hasher);
            self.scope.hash(&mut hasher);
            parts.headers.get(hyper::header::COOKIE).hash(&mut hasher);
            let names = AUTH_HEADERS.into_iter().chain(WORKSPACE_HEADERS)
                .chain(["chatgpt-account-id", "openai-beta", "version", "user-agent", "originator", "x-codex-guardian", "x-codex-routing-hint",
                    "x-openai-subagent", "x-codex-installation-id", "x-codex-exclude", "x-codex-exclude-stream-fields"]);
            hash_headers(&parts.headers, names, &mut hasher);
            req.headers.get("session_id").hash(&mut hasher);
            req.headers.get("thread_id").hash(&mut hasher);
            req.headers.get("thread-id").hash(&mut hasher);
            req.headers.get("x-codex-turn-metadata")
                .and_then(|metadata| scan::member(metadata.as_bytes(), "thread_id"))
                .hash(&mut hasher);
            (account, hasher.finish())
        });
        // 101 的头属于整条连接，复用时是旧的，不带。
        if required.is_some_and(|bound| Some(bound.key) != key) {
            return Ok(Sent::NoContinuation);
        }
        let fresh = self.turn.as_ref().is_some_and(|turn| turn.replaying);
        let mut idle = key.filter(|_| !fresh || required.is_some())
            .and_then(|key| pool.take(key, required.map(|bound| bound.id)));
        if required.is_some() && idle.is_none() {
            return Ok(Sent::NoContinuation);
        }
        // 上游说找不到要续的回复时，只用全量再发一次。
        let mut resend = false;
        let (mut headers, mut live) = loop {
            let reused = idle.is_some();
            let (headers, conn) = match idle.take() {
                Some(conn) => (HeaderMap::new(), conn),
                None => {
                    let mut hand = Request::new(SendBody::from(Bytes::new()));
                    *hand.uri_mut() = parts.uri.clone();
                    *hand.headers_mut() = parts.headers.clone();
                    for name in [CONTENT_LENGTH, CONTENT_TYPE, CONTENT_ENCODING, ACCEPT] {
                        hand.headers_mut().remove(name);
                    }
                    let end = self.first_deadline().into_iter().chain(retry_by).min();
                    let opened = before(end, ws::open(client, hand, official_order, compression, &mut self.log.this().ws_head)).await;
                    match opened.map_err(|_| (Lost::UnsentTimeout, Said::rule(17)))? {
                        Ok((headers, mut io)) => {
                            if self.guardian_wire && self.guardian_role.is_none() {
                                io.affinity = references::Affinity::capture(url, &parts.headers, &headers);
                            }
                            (headers, pool.opened(io))
                        }
                        Err(ws::Unopened::Refused(response)) if !ws::falls_back(response.status())
                            || needs_socket && (500..=504).contains(&response.status().as_u16()) => {
                            self.log.this().head_send = HeaderSend::Websocket;
                            return Ok(Sent::Answered(*response));
                        }
                        Err(ws::Unopened::Transport(error)) if permanent_connect_error(&error) => {
                            return Err((Lost::BadEndpoint, Said::new("attempt.connect_failed").with("why", explain(&error))));
                        }
                        Err(ws::Unopened::Timeout) if needs_socket => return Err((Lost::UnsentTimeout, Said::rule(17))),
                        Err(unopened) if needs_socket && !matches!(&unopened, ws::Unopened::Refused(_)) => {
                            return Err((Lost::Connect, Said::new("attempt.connect_failed").with("why", unopened.detail())));
                        }
                        Err(unopened) => {
                            self.leave_socket(&pool, account, url, unopened.reason(), unopened.detail());
                            return Ok(Sent::Http(Request::from_parts(parts, bytes.into())));
                        }
                    }
                }
            };
            let failed = |e: std::io::Error| (Lost::Connect, Said::new("attempt.connect_failed").with("why", e.to_string()));
            let last = conn.last.as_ref().filter(|_| !resend && !self.codex_request.reset_account);
            let Some(message) = apart(bytes.len(), || create.message(last)) else {
                self.log.this().ws_fallback = ws::FALLBACK_BODY;
                return Ok(Sent::Http(Request::from_parts(parts, bytes.into())));
            };
            let delta = message.delta;
            let mut live = ws::Live::new(pool.clone(), key, conn, message).map_err(failed)?;
            if retry_by.is_some_and(|end| Instant::now() >= end) {
                return Err((Lost::UnsentTimeout, Said::rule(17)));
            }
            let end = self.first_deadline();
            self.log.sent();
            // 握手只建立连接。发送 response.create 时，这一轮才可能产生费用。
            self.log.this().head_send = if reused { HeaderSend::ReusedWebsocket } else { HeaderSend::Websocket };
            match before(end, live.send(reused)).await.unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into())) {
                Ok(true) => {}
                Ok(false) => {
                    let this = self.log.this();
                    this.head_send = HeaderSend::NotSent;
                    this.timing.sent_ms = None;
                    if required.is_some() {
                        return Ok(Sent::NoContinuation);
                    }
                    if reused {
                        continue;
                    }
                    if needs_socket {
                        return Err((Lost::Connect, Said::rule(10)));
                    }
                    self.leave_socket(&pool, account, url, ws::FALLBACK_CLOSED, "no bytes written".into());
                    return Ok(Sent::Http(Request::from_parts(parts, bytes.into())));
                }
                // 写到一半或超时，上游可能已收到。
                Err(e) => {
                    return Err((Lost::FirstEvent, Said::new("attempt.stream_broken").with("detail", e.to_string())));
                }
            }
            let this = self.log.this();
            this.upstream_ws = true;
            this.ws_conn = live.id();
            self.log.show();
            // 等第一条消息的期限和 `hold` 等首个事件的一样。
            let idle = if self.streaming() {
                Duration::from_secs(self.snapshot.config.stream_preamble_idle.into())
            } else {
                Duration::ZERO
            };
            let got = before(end, live.first(delta || required.is_some(), idle, |at| self.log.first_byte(at))).await;
            match got {
                Err(_) => return Err((Lost::FirstEvent, Said::rule(12))),
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::TimedOut => {
                    return Err((Lost::FirstEvent, Said::rule(12)));
                }
                Ok(Err(e)) => {
                    let detail = self.log.masked(e.to_string());
                    return Err((Lost::Preamble, Said::new("attempt.stream_broken").with("detail", detail)));
                }
                Ok(Ok(Some(why))) if self.no_replay => {
                    let detail = self.log.masked(why);
                    return Err((Lost::Preamble, Said::new("attempt.stream_broken").with("detail", detail)));
                }
                // 上游明说没做，同一账号改走 HTTP。原因在落盘时遮凭据。
                Ok(Ok(Some(why))) if needs_socket => {
                    return Err((Lost::Preamble, Said::new("attempt.stream_broken").with("detail", why)));
                }
                Ok(Ok(Some(why))) => {
                    self.leave_socket(&pool, account, url, ws::FALLBACK_CLOSED, why);
                    return Ok(Sent::Http(Request::from_parts(parts, bytes.into())));
                }
                // 这条连接不再用，下一轮开新的，自然是全量。
                Ok(Ok(None)) if (required.is_some() || delta) && live.lost() => {
                    if required.is_some() {
                        return Ok(Sent::NoContinuation);
                    }
                    self.log.this().head_send = HeaderSend::NotSent;
                    resend = true;
                }
                Ok(Ok(None)) => break (headers, live),
            }
        };
        for name in ["connection", "upgrade", "sec-websocket-accept", "sec-websocket-protocol", "sec-websocket-extensions"] {
            headers.remove(name);
        }
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
        let mut head = Response::new(()).into_parts().0;
        head.headers = headers;
        let uri = &parts.uri;
        let unsupported = ws::official_responses_endpoint(uri);
        if let Some(turn) = self.turn.as_ref().filter(|turn| turn.allow_interrupt && !unsupported) {
            turn.bind(live.interrupt_handle());
        }
        let binding = key.map(|key| ws::Binding { key, id: live.id(), session });
        Ok(Sent::Socket(Box::new(head), Box::new(live), binding))
    }

    /// 放弃 WebSocket 改走 HTTP，记下原因，冷却一会儿。
    fn leave_socket(&mut self, pool: &ws::Pool<ws::Socket>, account: u32, url: &str, reason: u8, detail: String) {
        pool.cool(account, url);
        let this = self.log.this();
        this.upstream_ws = false;
        this.ws_conn = 0;
        this.ws_fallback = reason;
        this.ws_error = Some(detail);
        self.log.show();
    }

    /// 这次尝试到此为止。
    fn end(&mut self, outcome: u8, rule: u8) -> Result<Pick, Step> {
        self.log.end(outcome, rule).ok_or(Step::Gone)
    }

    /// 插件出错又不能跳过（R01）。
    fn refuse(&mut self, message: Said) -> Step {
        self.log.this().error = Some(message.clone());
        self.log.end(outcome::ERROR, 1);
        Step::Reject(StatusCode::INTERNAL_SERVER_ERROR, message)
    }

    fn seen(&self) -> Seen<'static> {
        Seen {
            status: 0,
            headers: &NO_HEADERS,
            body: &[],
            lost: None,
            op: operation::GENERATE,
            kind: self.log.kind(),
            now_ms: now_ms(),
            renewed: self.renewed,
            stripped: self.stripped.is_some() || self.padded_for.is_some(),
            auto_cache: self.auto_cache && !self.uncached,
            remote: self.log.compacts() == Some(CompactKind::Remote),
            sealed: self.sealed,
        }
    }

    /// 等响应头。
    async fn response(
        &mut self,
        client: &HttpClient,
        mut request: Request<SendBody>,
        retry_by: Option<Instant>,
    ) -> Result<Sent, (Lost, Said)> {
        let sent = self.sent_at;
        let streaming = self.streaming() || self.collect || self.rewritten;
        let capture = capture_connection(&mut request);
        self.log.sent();
        self.log.this().head_send = HeaderSend::Unknown;
        let first_by = self.first_deadline();
        let mut response = std::pin::pin!(client.request(request));
        let result = if let Some(at) = retry_by.filter(|at| first_by.is_none_or(|end| *at < end)) {
            match before(Some(at), &mut response).await {
                // hyper-util 登记连接后才把请求交给发送任务。
                Err(_) if capture.connection_metadata().is_some() => before(first_by, response).await,
                result => result,
            }
        } else {
            before(first_by, response).await
        };
        match result {
            Ok(Ok(response)) => {
                self.log.this().head_send = HeaderSend::Http;
                Ok(Sent::Answered(response))
            }
            Err(_) => {
                if capture.connection_metadata().is_none() {
                    self.log.this().head_send = HeaderSend::NotSent;
                    return Err((Lost::UnsentTimeout, Said::rule(17)));
                }
                let lost = if streaming { Lost::FirstEvent } else { Lost::Timeout };
                Err((lost, self.overdue(Said::new("attempt.no_reply").with("seconds", sent.elapsed().as_secs()))))
            }
            Ok(Err(e)) => {
                let not_written = unwritten(&capture);
                if e.is_connect() || not_written.is_some() {
                    self.log.this().head_send = HeaderSend::NotSent;
                }
                if let Some(message) = UploadReadError::reason(&e) {
                    return Ok(Sent::UploadFailed(message));
                }
                let lost = if e.is_connect() {
                    if permanent_connect_error(&e) { Lost::BadEndpoint } else { Lost::Connect }
                } else {
                    match not_written {
                        Some(true) => Lost::Reused,
                        Some(false) => Lost::Connect,
                        None if streaming => Lost::FirstEvent,
                        None => Lost::Timeout,
                    }
                };
                Err((lost, Said::new("attempt.connect_failed").with("why", explain(&e))))
            }
        }
    }

    async fn receive(&mut self, mut head: Parts, mut source: Source, pipe: Pipe, binding: Option<ws::Binding>,
        affinity: Option<Arc<references::Affinity>>) -> Step {
        let status = head.status.as_u16();
        if self.guardian_wire { head.headers.remove(hyper::header::SET_COOKIE); }
        let this = self.log.this();
        this.status = status;
        this.res_headers.clone_from(&head.headers);
        self.log.show();
        let sticky = self.engine.app.pool.sticky();
        for value in head.headers.get_all(TURN_STATE) {
            sticky.issued(self.header_scope, value.as_bytes(), self.identity);
        }
        if let Err(message) = self.log.upstream_headers(&head.headers, false) {
            return self.refuse(message);
        }
        for name in HOP_BY_HOP {
            head.headers.remove(name);
        }
        // 客户端会带着网关密钥和对话内容去跳转的地址，所以只留在日志里。
        head.headers.remove(LOCATION);
        if let Source::Http(body) = source {
            source = self.log.decode(&mut head, body);
        }
        let mut answer = Box::new(Answer::new(head, source, pipe));
        if self.snapshot.plugins.codex_fidelity().is_some_and(|p| p.catalog_refresh_seconds > 0)
            && let Some(account) = self.log.account().filter(|a| a.kind == AccountKind::Codex)
        {
            answer.watch_catalog(account, self.log.this().model_sent.clone());
        }
        if answer.head.status.is_success() && self.restore_tools.is_some() {
            answer.head.headers.remove(hyper::header::CONTENT_LENGTH);
            answer.restore = self.restore_tools.take();
        }
        if !answer.head.status.is_success() {
            self.clock.pause();
            let end = if self.search.is_some() { self.first_deadline() } else { self.progress_by };
            let body_error = read_error(&mut answer, &mut self.log, end).await;
            self.clock.resume();
            answer.clean_catalog_body();
            self.log.keep((vec![answer.error.clone()], false));
            let (headers, body) = (answer.head.headers.clone(), answer.error.clone());
            let op = self.log.record().req.operation;
            let seen = Seen { status, headers: &headers, body: &body, op, ..self.seen() };
            if answer.head.status.is_redirection() {
                let this = self.log.this();
                let message = match origin(&this.res_headers) {
                    Some(to) => Said::new("attempt.redirect_to").with("to", to),
                    None => Said::new("attempt.redirect"),
                }
                .with("channel", &*this.channel)
                .with("status", status);
                return self.fail(seen, None, message).await;
            }
            let message = body_error.unwrap_or_else(|| told(&mut self.log, &body, rules::unsaid(status, &body)));
            return self.fail(seen, Some(answer), message).await;
        }

        if let Some(scope) = self.scope {
            answer.publish = self.log.publisher(self.engine.references.clone(), scope, binding);
            if let Some(publish) = &mut answer.publish {
                publish.owner.identity = self.identity;
                publish.owner.affinity = affinity;
            }
        }
        self.clock.pause();
        let held = self.hold(&mut answer).await;
        self.clock.resume();
        match held {
            Held::Refused(message) => self.refuse(message),
            Held::Commit | Held::Good | Held::Empty if self.log.early() && !answer.sse => {
                self.fail(Seen { lost: Some(Lost::Undecodable), ..self.seen() }, None, Said::rule(60)).await
            }
            Held::Commit => {
                if self.log.tap.as_ref().and_then(Tap::failed).is_none() {
                    self.log.succeed(&answer.head.headers);
                }
                self.log.this().partial = self.log.tap.is_none() && answer.source.is_some();
                Step::Deliver(answer, outcome::OK)
            }
            Held::Good if self.summary.is_some() => self.summarized(answer).await,
            Held::Good if self.rewritten => self.restore(answer).await,
            Held::Good if self.collect && answer.sse => self.collected(answer).await,
            Held::Good => {
                self.log.succeed(&answer.head.headers);
                answer.publish_body();
                if let Err(message) = answer.convert_body() {
                    return self.fail(Seen { lost: Some(Lost::Undecodable), ..self.seen() }, None, message).await;
                }
                self.log.this().losses.extend(answer.take_losses());
                self.end(outcome::OK, 0).err().unwrap_or(Step::Deliver(answer, outcome::OK))
            }
            Held::Unreadable => {
                let message = Said::rule(60);
                answer.error = answer.ready.front().map(|b| b.slice(..b.len().min(MAX_ERROR_BODY))).unwrap_or_default();
                self.fail(Seen { lost: Some(Lost::Undecodable), ..self.seen() }, Some(answer), message).await
            }
            Held::Empty if self.log.compacts() == Some(CompactKind::Remote) => self.uncompacted(answer),
            Held::Empty => {
                self.log.succeed(&answer.head.headers);
                let ended = if answer.sse { answer.end() } else { answer.convert_body() };
                answer.source = None;
                if let Err(message) = ended {
                    self.log.end(outcome::ERROR, 1);
                    return Step::Reject(StatusCode::BAD_GATEWAY, message);
                }
                let retry = self.snapshot.config.retry_empty && self.bound.is_none() && self.api.is_none()
                    && !self.log.this().upstream_ws && !self.no_replay && !self.streaming();
                if !answer.sse {
                    answer.publish_body();
                }
                if let Err(step) = self.end(outcome::EMPTY, 0) {
                    return step;
                }
                if retry && !self.log.this().events.iter().any(|event| tap::compaction_billed(event)) {
                    self.log.this().rule = classify(&Seen { lost: Some(Lost::Empty), ..self.seen() }).rule;
                    self.empty = Some(answer);
                    return Step::Next;
                }
                Step::Deliver(answer, outcome::EMPTY)
            }
            Held::Failed(error) => {
                answer.source = None;
                answer.flush();
                answer.error = error.clone();
                let headers = answer.head.headers.clone();
                let op = self.log.record().req.operation;
                let status = rules::normalize(&error);
                let message = told(&mut self.log, &error, Said::new("attempt.stream_error"));
                if self.rewritten || self.collect {
                    // 客户端等的是一段 JSON，不能给它事件流。
                    let message = numbered(&message.text(&self.log.language()), self.log.record().req.id);
                    let body = serde_json::json!({"error": {"message": message}}).to_string();
                    answer.head.status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
                    plain(&mut answer, body.into());
                }
                self.fail(Seen { status, headers: &headers, body: &error, op, ..self.seen() }, Some(answer), message)
                    .await
            }
            Held::Lost(lost, message) => {
                drop(answer);
                self.fail(Seen { lost: Some(lost), ..self.seen() }, None, message).await
            }
        }
    }

    /// 扣住响应，直到能判定提交还是换人。
    async fn hold(&mut self, answer: &mut Answer) -> Held {
        let header = |name: HeaderName| answer.head.headers.get(name).map(HeaderValue::as_bytes);
        let encoded = encoded(&answer.head.headers);
        let event_stream = header(CONTENT_TYPE).is_some_and(|v| v.starts_with(b"text/event-stream"));
        let compacting = self.rewritten || self.log.compacts() == Some(CompactKind::Remote);
        if encoded && (answer.rewrites_body() || event_stream || self.streaming() || !matches!(answer.pipe, Pipe::Direct) || self.log.early()
            || self.rewritten || self.collect || self.api == Some(Api::AlphaSearch) || compacting && answer.publish.is_some()) {
            return Held::Lost(Lost::Undecodable, Said::new("attempt.reply_compressed"));
        }
        if encoded && let Some(publish) = answer.publish.take() {
            publish.warn(Said::new("attempt.reply_compressed"));
        }
        let target = self.log.this().protocol;
        let explicit_end = matches!(target, Protocol::Messages | Protocol::Responses);
        if self.api == Some(Api::AiSdk) && !event_stream {
            return Held::Lost(Lost::Undecodable, Said::new("error.ai_sdk_reply"));
        }
        let native_media = matches!(self.api, Some(Api::Speech | Api::Transcription | Api::AudioTranslation));
        let has_json = header(CONTENT_TYPE).map_or(self.api != Some(Api::Speech), |v| v.starts_with(b"application/json"));
        if native_media && !event_stream && !has_json {
            return Held::Commit;
        }
        if event_stream {
            if self.api.is_some_and(Api::nonstream) {
                return Held::Lost(Lost::Undecodable, Said::new("error.native_reply_stream"));
            }
            self.open_stream(answer, target);
        }
        // 要了整段回复、上游却给流：转换插件是攒到最后才写的，同样要收完。
        if answer.sse && matches!(answer.pipe, Pipe::Convert(_)) && !self.streaming() {
            self.collect = true;
        }
        let needs_whole = self.collect || compacting;
        let mut heard = None;
        let mut last_byte = Instant::now();
        let mut total = 0;
        let streaming = self.streaming();
        let mut inspecting = !answer.sse && (self.rewritten || self.collect || streaming);
        let mut prefix = BytesMut::new();
        let preamble_idle = Duration::from_secs(self.snapshot.config.stream_preamble_idle.into());
        loop {
            let sse = answer.sse;
            let has_content = self.log.tap.as_ref().is_some_and(Tap::content);
            let preamble = (streaming || sse) && !has_content;
            let end = if preamble {
                deadline(last_byte, preamble_idle).into_iter().chain(self.progress_by).min()
            } else {
                // 搜索收完整份回复才能用，从头到尾算一个时限。
                match heard.filter(|_| self.api != Some(Api::AlphaSearch)) {
                    None => self.first_deadline(),
                    Some(last) => deadline(last, self.log.stream_timeout()),
                }
            };
            let Some(source) = &mut answer.source else {
                if !answer.sse { answer.clean_catalog_body(); }
                return self.judge(answer);
            };
            if preamble && end.is_some_and(|at| Instant::now() >= at) {
                return Held::Lost(Lost::FirstEvent, Said::rule(12));
            }
            let frame = match before(end, source.frame()).await {
                Ok(frame) => frame,
                Err(_) if preamble || sse && heard.is_none() => {
                    return Held::Lost(Lost::FirstEvent, Said::rule(12));
                }
                Err(_) if sse || streaming => return Held::Lost(Lost::Preamble, Said::new("attempt.reply_stalled")),
                Err(_) => return Held::Lost(Lost::Timeout, self.overdue(Said::new("attempt.reply_stalled"))),
            };
            let mut chunk = match frame {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(chunk) => chunk,
                    Err(_) => continue,
                },
                Some(Err(e)) => {
                    let lost = if sse || streaming { Lost::Preamble } else { Lost::Timeout };
                    // 关闭帧的原因是上游给的，可能带凭据。
                    let detail = self.log.masked(e.to_string());
                    return Held::Lost(lost, Said::new("attempt.stream_broken").with("detail", detail));
                }
                None if sse => {
                    self.log.upstream_end();
                    match answer.last_event(&mut self.log) {
                        Ok(true) => {
                            if let Some(held) = self.look() {
                                return held;
                            }
                        }
                        Ok(false) => {}
                        Err(message) => return Held::Lost(Lost::Undecodable, message),
                    }
                    let tap = self.log.tap.as_ref();
                    if tap.is_some_and(|tap| tap.ended() || !explicit_end && tap.finished()) {
                        return Held::Empty;
                    }
                    let lost = Lost::Preamble;
                    // 回显可能带凭据。
                    let detail = self.log.masked(String::from_utf8_lossy(&answer.heard()).into_owned());
                    let said = Said::new("attempt.reply_closed").with("status", self.log.this().status);
                    return Held::Lost(lost, said.with("bytes", total).with("detail", detail));
                }
                None => {
                    self.log.upstream_end();
                    if encoded {
                        // 保留非流式直通响应的编码，先确认正文收齐。
                        answer.source = None;
                        return Held::Good;
                    }
                    if !prefix.is_empty() {
                        answer.ready.push_back(prefix.split().freeze());
                    }
                    if self.log.tap.is_some() {
                        return Held::Lost(Lost::Preamble, Said::new("attempt.unfinished"));
                    }
                    answer.source = None;
                    continue;
                }
            };
            if chunk.is_empty() {
                if matches!(answer.source, Some(Source::Decoded(_))) {
                    last_byte = Instant::now();
                    self.log.first_byte(last_byte);
                }
                continue;
            }
            last_byte = Instant::now();
            heard = Some(last_byte);
            self.log.first_byte(last_byte);
            if inspecting {
                if !prefix.is_empty() {
                    prefix.extend_from_slice(&chunk);
                    chunk = prefix.split().freeze();
                }
                let text = tap::without_bom(&chunk).trim_ascii_start();
                let fields = [&b"data:"[..], b"event:", b":"];
                if fields.iter().any(|field| text.starts_with(field)) {
                    self.open_stream(answer, target);
                } else if chunk.len() <= 6
                    && (b"\xef\xbb\xbf".starts_with(&chunk) || fields.iter().any(|field| field.starts_with(text)))
                {
                    prefix.extend_from_slice(&chunk);
                    continue;
                } else if target == Protocol::Gemini && text.starts_with(b"[") && matches!(answer.pipe, Pipe::Direct) {
                    self.log.tap = Some(Tap::gemini_array());
                    // BOM 属于传输前导，不属于 JSON 数组。
                    chunk = chunk.slice(chunk.len() - text.len()..);
                }
                inspecting = false;
            }
            if answer.sse && answer.preamble {
                answer.strip_comments(&mut chunk);
                if chunk.is_empty() {
                    continue;
                }
            }
            // hyper 每次读至少备 8 KiB，小块的切片会拖住整段读缓冲。扣着的按实际字节留。
            if chunk.len() < SMALL_CHUNK {
                chunk = Bytes::copy_from_slice(&chunk);
            }
            total += chunk.len();
            if total > MAX_WHOLE {
                if self.api == Some(Api::AlphaSearch) {
                    return Held::Lost(Lost::Undecodable, Said::new("error.alpha_search_reply"));
                }
                if needs_whole || !answer.sse && (answer.rewrites_body() || matches!(answer.pipe, Pipe::Convert(_))) {
                    return Held::Lost(Lost::Undecodable, Said::new("attempt.whole_reply_large"));
                }
                if !answer.sse && let Some(publish) = answer.publish.take() {
                    publish.warn(Said::new("attempt.whole_reply_large"));
                }
            }
            if self.log.tap.is_some() {
                if let Err(message) = answer.feed(chunk, &mut self.log) {
                    return Held::Lost(Lost::Undecodable, message);
                }
                if let Some(held) = self.look() {
                    return held;
                }
            } else {
                if !encoded {
                    self.log.first_body();
                }
                answer.ready.push_back(chunk);
            }
            if total > MAX_WHOLE && matches!(answer.pipe, Pipe::Direct) {
                if !answer.sse {
                    self.engine.app.notices.raise("warn", "usage_unknown", Said::new("notice.usage_unknown"));
                }
                return Held::Commit;
            }
        }
    }

    /// 看旁路见到了什么。还不能判定时是 `None`。
    fn look(&mut self) -> Option<Held> {
        if let Some(headers) = self.log.tap.as_mut()?.take_headers()
            && let Err(message) = self.log.upstream_headers(&headers, true)
        {
            return Some(Held::Refused(message));
        }
        let tap = self.log.tap.as_ref()?;
        let gate = tap.gate();
        if gate == Gate::Overflow {
            let (events, bytes, last) = tap.held();
            let last = self.log.masked(last);
            let said = Said::new("attempt.stream_preamble_limit").with("events", events).with("bytes", bytes);
            return Some(Held::Lost(Lost::Preamble, said.with("last", last)));
        }
        if self.log.compacts() == Some(CompactKind::Remote) && self.summary.is_none() {
            // 收完才知道压没压成，中途不提交。
            return match tap.failed() {
                Some(error) => Some(Held::Failed(error.clone())),
                None if !tap.ended() => None,
                None if !tap.compacted() => Some(Held::Empty),
                None if self.rewritten => Some(Held::Good),
                None => Some(Held::Commit),
            };
        }
        if self.collect {
            // 整段回复要收完才能合成，中途不提交。
            return match tap.failed() {
                Some(error) => Some(Held::Failed(error.clone())),
                None => tap.ended().then_some(Held::Good),
            };
        }
        match gate {
            Gate::Hold => None,
            Gate::Overflow => unreachable!("handled before collection"),
            Gate::Commit => Some(Held::Commit),
            Gate::Empty => Some(Held::Empty),
            Gate::Failed => Some(Held::Failed(tap.failed().cloned().unwrap_or_default())),
        }
    }

    fn open_stream(&mut self, answer: &mut Answer, protocol: Protocol) {
        self.limit_stream_progress();
        answer.sse = true;
        self.log.tap = Some(Tap::for_api(protocol, self.api));
        self.log.this().transport = Transport::Sse;
        self.log.show();
    }

    fn limit_stream_progress(&mut self) {
        self.progress_by = deadline(
            self.log.start,
            Duration::from_secs(self.snapshot.config.stream_progress_timeout.into()),
        );
    }

    /// 非流式正文收完了。
    fn judge(&mut self, answer: &mut Answer) -> Held {
        let (events, partial) = tap::keep_body(&mut answer.ready);
        let body = events.first().cloned().unwrap_or_default();
        self.log.keep((events, partial));
        // 截断后写线程只拿到头尾，数不出搜索（20 次搜索的 Messages 回复约 400 KiB），趁整段还在这里数。O(正文)。
        let full = partial.then(|| Bytes::from(answer.ready.make_contiguous().concat()));
        if let Some(full) = &full {
            let protocol = self.log.this().protocol;
            self.log.this().searches = apart(full.len(), || tap::body_searches(protocol, full));
        }
        if self.api == Some(Api::AlphaSearch) {
            let full = full.unwrap_or(body);
            let reply = apart(full.len(), || SearchReply::read(&full));
            return match reply {
                Ok(SearchReply { error: None }) => {
                    if let Some(Search { session: Some(session), references }) = &self.search
                        && let Some(account) = self.log.account()
                    {
                        let client = &self.log.record().req.client;
                        let sticky = self.engine.app.pool.sticky();
                        // 请求自己带的编号只是被复述，不是这家给的。
                        apart(full.len(), || native::search_references(&full)
                            .filter(|id| !references.iter().any(|asked| asked.as_bytes() == *id))
                            .for_each(|id| sticky.cite(client, session, id, account.id)));
                    }
                    Held::Good
                }
                Ok(SearchReply { error: Some(_) }) => {
                    self.log.this().ttft_ms = None;
                    Held::Failed(full)
                }
                Err(key) => {
                    self.log.this().ttft_ms = None;
                    Held::Lost(Lost::Undecodable, Said::new(key))
                }
            };
        }
        let remote = self.log.compacts() == Some(CompactKind::Remote);
        if !partial && self.api.is_some()
            && scan::member(&body, "error").is_some_and(|value| value.starts_with(b"{") || value.starts_with(b"\""))
        {
            self.log.this().ttft_ms = None;
            return Held::Failed(body);
        }
        if partial || !self.generates && !remote || remote && self.summary.is_none() && tap::compacted_body(&body) {
            return Held::Good;
        }
        let reply = tap::judge_body(self.log.this().protocol, &body);
        // 非流式先记正文到达时间。收齐后确认只有错误或空回复才清掉，中途断开不能推断免费。
        if matches!(reply, Reply::Empty | Reply::Failed) {
            self.log.this().ttft_ms = None;
        }
        match reply {
            // 让原厂压缩，却没有压缩条目。
            Reply::Good if remote && self.summary.is_none() => Held::Empty,
            Reply::Good => Held::Good,
            Reply::Empty => Held::Empty,
            Reply::Unreadable => Held::Unreadable,
            Reply::Failed => Held::Failed(body),
        }
    }

    /// 新写法压好了，变回旧写法交给客户端，并记住这个地址没有旧接口。
    async fn restore(&mut self, mut answer: Box<Answer>) -> Step {
        let original = self.upload.whole();
        answer.flush();
        let text = answer.ready.make_contiguous().concat();
        let Some(body) = compact::reply(&text, &original) else { return self.uncompacted(answer) };
        self.log.succeed(&answer.head.headers);
        plain(&mut answer, body.into());
        let pick = match self.end(outcome::OK, 0) {
            Ok(pick) => pick,
            Err(step) => return step,
        };
        if pick.account.kind == AccountKind::ApiKey {
            self.engine.no_compact.lock().unwrap_or_else(PoisonError::into_inner).insert(pick.prefix);
        }
        Step::Deliver(answer, outcome::OK)
    }

    async fn summarized(&mut self, mut answer: Box<Answer>) -> Step {
        let ended = match &answer.pipe {
            Pipe::Convert(_) if answer.sse => answer.end(),
            Pipe::Convert(_) => answer.convert_body(),
            Pipe::Direct => {
                answer.flush();
                Ok(())
            }
        };
        let reply = match ended {
            Ok(()) => answer.ready.make_contiguous().concat(),
            Err(message) => {
                return self.fail(Seen { lost: Some(Lost::Undecodable), ..self.seen() }, None, message).await;
            }
        };
        let mode = self.summary.expect("summary mode");
        let made = {
            let identity = self.log.record().req.client.as_bytes();
            let secrets = &self.engine.app.secrets;
            match mode {
                Summary::Legacy => compact::summary_body(&reply, identity, secrets),
                Summary::V2 { stream: false } => compact::summary_response(&reply, identity, secrets),
                Summary::V2 { stream: true } => compact::summary_stream(&reply, identity, secrets),
            }
        };
        let body = match made {
            Ok(body) => body,
            Err(message) if message == Said::new("attempt.not_compacted") => return self.uncompacted(answer),
            // 上游回答的形态不合规：不能把它当成压缩结果交给客户端，回 502 写明原因。
            Err(message) => {
                self.log.this().error = Some(message.clone());
                self.log.end(outcome::ERROR, elaina_plugin::uncertain::UNDECODABLE);
                return Step::Reject(StatusCode::BAD_GATEWAY, message);
            }
        };
        self.log.succeed(&answer.head.headers);
        self.log.this().losses.extend(answer.take_losses());
        if matches!(mode, Summary::V2 { stream: true }) {
            answer.source = None;
            answer.sse = true;
            answer.replace(body.into());
            answer.head.headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
        } else {
            plain(&mut answer, body.into());
        }
        self.end(outcome::OK, 0).err().unwrap_or(Step::Deliver(answer, outcome::OK))
    }

    /// 收完的事件流合成客户端要的那一段 JSON。转换过的由插件攒好，同协议的这里拼。O(回复)。
    async fn collected(&mut self, mut answer: Box<Answer>) -> Step {
        let ended = if matches!(answer.pipe, Pipe::Convert(_)) {
            answer.end().map(|()| Some(answer.ready.make_contiguous().concat()))
        } else {
            answer.flush();
            Ok(compact::whole(&answer.ready.make_contiguous().concat()))
        };
        let body = match ended {
            Ok(body) => body.filter(|body| !body.is_empty()),
            Err(message) => {
                return self.fail(Seen { lost: Some(Lost::Undecodable), ..self.seen() }, None, message).await;
            }
        };
        let Some(body) = body else {
            return self.fail(Seen { lost: Some(Lost::Undecodable), ..self.seen() }, None, Said::rule(60)).await;
        };
        self.log.succeed(&answer.head.headers);
        self.log.this().losses.extend(answer.take_losses());
        plain(&mut answer, body.into());
        self.end(outcome::OK, 0).err().unwrap_or(Step::Deliver(answer, outcome::OK))
    }

    /// 让原厂压缩，回来的却没有压缩条目。换一家也读不了旧密文，还要再花一次钱，所以停下，开着空回复重试也不换。
    fn uncompacted(&mut self, answer: Box<Answer>) -> Step {
        self.log.succeed(&answer.head.headers);
        if let Err(step) = self.end(outcome::EMPTY, 0) {
            return step;
        }
        let message = Said::new("attempt.not_compacted").with("channel", &*self.log.this().channel);
        Step::Reject(StatusCode::BAD_REQUEST, message)
    }

    /// 这次尝试没有成。定下编号、冷却和下一步。
    async fn fail(&mut self, seen: Seen<'_>, answer: Option<Box<Answer>>, message: Said) -> Step {
        let seen = Seen { stripped: seen.stripped || self.api.is_some(), ..seen };
        let mut decision = classify(&seen);
        self.log.this().error = Some(message.clone());
        let may_have_sent = !matches!(self.log.this().head_send, HeaderSend::NotSent);
        let unsent = !may_have_sent && matches!(seen.lost, Some(Lost::Connect | Lost::Reused | Lost::UnsentTimeout));
        let search = self.api == Some(Api::AlphaSearch);
        // 超时的上游可能还在做，500 可能是请求本身的错，这些只按次数重试，免得重复收费。
        // 搜索失败 Codex 自己会重发，每个渠道问过一遍就回错误，不在这里等恢复。
        let again = unsent || !search && rules::unavailable(decision.rule, seen.status);
        // 上游嫌正文不合规矩，或直接用 HTTP 状态拒绝：没开始回答，搜索也没有做过，再发不会重复收费。
        // 流内错误的 HTTP 状态是 200，408 的上游可能已执行，都不算直接拒绝。
        let http = self.log.this().status;
        let refused = matches!(decision.rule, 41 | 46 | 47 | 48) || (300..500).contains(&http) && http != 408;
        // 别的单次接口按次或按量收费，发出去过就不重发。搜索失败不收费，照常换渠道。
        let billed = (self.no_replay && !refused || self.api.is_some() && !search) && may_have_sent;
        if billed {
            decision.next = Next::Stop;
            self.empty = None;
            self.error = None;
        } else if decision.next == Next::Retry && may_have_sent
            || seen.lost == Some(Lost::Undecodable) && self.streaming()
        {
            self.empty = None;
        }
        if self.bound.is_some() && !matches!(decision.next, Next::Retry | Next::CompactOnce) {
            decision.next = Next::Stop;
        }
        if decision.next == Next::RefreshOnce
            && let Some(account) = self.log.account()
        {
            self.renewed = true;
            self.clock.pause();
            let renewed = self.engine.app.pool.renew(&account, self.version).await;
            self.clock.resume();
            if renewed.is_err() {
                // 为什么刷新不了，号池记在账号状态里。
                decision = classify(&Seen { renewed: true, ..seen });
            }
        }
        // 一次请求在同一账号上只记一次，免得原地重发三次 401 就把账号停用。
        if self.steered.take() != Some(decision.rule) {
            self.log.punish(&decision);
        }
        let pick = match self.end(outcome::ERROR, decision.rule) {
            Ok(pick) => pick,
            Err(step) => return step,
        };
        if decision.next == Next::CompactOnce {
            // 报 400：Codex 见到 404 和 5xx 会自己重试。
            let status = StatusCode::BAD_REQUEST;
            let message = Said::new("attempt.cannot_compact").with("channel", pick.channel.name.as_str());
            if self.summary.is_some() {
                return Step::Reject(status, message);
            }
            let summary_evidence = self.protocol == Protocol::Responses
                && pick.protocol == Protocol::Responses
                && pick.account.kind == AccountKind::ApiKey
                && pick.channel.compact == Availability::Unknown
                && (self.log.record().req.operation == operation::GENERATE || self.rewritten);
            if summary_evidence {
                self.engine
                    .summary_only
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert((pick.account.id, pick.prefix.clone()));
                self.passing = false;
                self.error = None;
                self.lost = Some((status, message));
                return Step::Same(pick, "attempt.compact_summary");
            }
            if self.missing.is_some() || self.rewritten || self.log.record().req.operation != operation::COMPACT {
                return Step::Reject(status, message);
            }
            self.missing = Some(pick.prefix.clone());
            self.passing = false;
            self.error = None;
            self.lost = Some((status, message));
            return Step::Same(pick, "attempt.compact");
        }
        if decision.next == Next::StripOnce && decision.rule != 48 && !self.strip(decision.rule, &pick) {
            decision = classify(&Seen { stripped: true, sealed: self.sealed, ..seen });
            self.log.this().rule = decision.rule;
        }
        if decision.rule == 46 && decision.next != Next::Stop {
            self.lost = Some((StatusCode::BAD_REQUEST, Said::new("attempt.sealed")));
            // 剥之前存下的上游原话，不能盖过这一句。
            self.passing = false;
            self.error = None;
            return Step::Next;
        }
        let mut then = match decision.scope {
            Scope::Endpoint => Next::Endpoint,
            Scope::Route => Next::Route,
            _ => Next::Candidate,
        };
        // 渠道自己定的状态码，在冷却记完之后才改，统计照内置规则。发出去过的按次收费接口仍然停下。
        if !billed && rules::steer(&decision, &seen, pick.channel.retry_codes) {
            // 内置规则本来停下的，重试用完改问下一个候选。
            then = match decision.next {
                Next::Stop => Next::Candidate,
                next => next,
            };
            decision.next = Next::Retry;
            self.steered = Some(decision.rule);
            if may_have_sent {
                self.empty = None;
            }
        }
        // 欠费、凭据失效只是这个账号的事。前面有账号过会儿能好时留着那个错误，客户端才知道可以重试。
        let keep = self.passing && decision.next != Next::Stop && matches!(decision.rule, 21 | 23 | 31 | 34 | 35);
        self.passing = keep || decision.next == Next::Retry || matches!(decision.rule, 20 | 22);
        match answer {
            // 手上有空回复时交它：对客户端来说那是一次成功的回答。
            Some(answer) if decision.next == Next::Stop && self.empty.is_none() => {
                return Step::Deliver(answer, outcome::ERROR);
            }
            _ if keep => {}
            Some(answer) => {
                self.error = Some(answer);
                self.lost = None;
            }
            None => {
                let status = match seen.lost {
                    Some(Lost::Convert) => StatusCode::BAD_REQUEST,
                    Some(Lost::FirstEvent | Lost::Timeout | Lost::UnsentTimeout) => StatusCode::GATEWAY_TIMEOUT,
                    _ => StatusCode::BAD_GATEWAY,
                };
                self.error = None;
                self.lost = Some((status, message));
            }
        }
        match decision.next {
            // 换新写法的已经在上面走了。
            Next::Stop | Next::CompactOnce => Step::Stop,
            Next::Retry => Step::Retry { pick, then, unsent, again },
            Next::Candidate => Step::Next,
            Next::Route | Next::Endpoint => Step::Exclude(pick.slot, decision.next),
            Next::RefreshOnce => Step::Same(self.renewed_pick(pick), "attempt.refresh"),
            Next::StripOnce if decision.rule == 48 => {
                self.uncached = true;
                Step::Same(pick, "attempt.auto_cache")
            }
            Next::StripOnce => Step::Same(pick, "attempt.strip"),
        }
    }

    /// 刷新之后账号对象可能换了一个。
    fn renewed_pick(&self, mut pick: Pick) -> Pick {
        if let Some(account) = self.engine.app.pool.get(pick.account.id) {
            pick.account = account;
        }
        pick
    }

    /// R47 补空历史思考：记下账号，重试时由转换插件给发往 Messages、Chat 的每条历史回复补空思考。
    /// R41 剥掉加密推理和 thinking。时间、空间 O(正文长度)。
    fn strip(&mut self, rule: u8, pick: &Pick) -> bool {
        if rule == 47 {
            if self.protocol == pick.protocol {
                self.sealed = scan::member(&self.latest(), "input").is_some_and(tap::compacted);
            }
            self.padded_for = matches!(pick.protocol, Protocol::Messages | Protocol::Chat).then_some(pick.account.id);
            return self.padded_for.is_some();
        }
        let body = self.latest();
        self.sealed = scan::member(&body, "input").is_some_and(tap::compacted);
        self.stripped = scan::without_encrypted_reasoning(&body).or_else(|| scan::without_thinking(&body)).map(Bytes::from);
        self.padded_for = None;
        self.stripped.is_some()
    }

    /// 这次尝试要用的改过的正文。
    fn retry_body(&self) -> Option<Bytes> {
        let elsewhere = self.padded_for.is_some_and(|id| self.log.account().is_none_or(|a| a.id != id));
        self.stripped.clone().filter(|_| !elsewhere)
    }

    /// 和原始上传不同的完整正文：这次尝试改过的，或解开过网关摘要的；都没有时是 None。
    fn changed(&self) -> Option<Bytes> {
        self.retry_body().or_else(|| self.restored.clone())
    }

    /// 完整的正文，改过就是改过的。
    fn latest(&self) -> Bytes {
        self.changed().unwrap_or_else(|| self.upload.whole())
    }

    fn edit_body(
        &mut self,
        channel: &Channel,
        target: Protocol,
        model: &str,
    ) -> Result<Option<Bytes>, (StatusCode, Said)> {
        let input = self.latest();
        let same = self.edited.as_ref().is_some_and(|cached| {
            cached.channel == channel.id && cached.protocol == target && cached.model == model
                && cached.input.as_ptr() == input.as_ptr() && cached.input.len() == input.len()
        });
        if !same {
            let record = self.log.record();
            let edit = self.snapshot.plugins.body(&record.req, channel.id, target, model, &input, &mut self.body_states)
                .map_err(|why| (StatusCode::INTERNAL_SERVER_ERROR, why))?;
            self.edited = Some(EditedBody { channel: channel.id, protocol: target, model: model.into(), input, edit });
        }
        let edit = &self.edited.as_ref().expect("edit computed for this attempt").edit;
        let seq = self.log.this().seq;
        self.log.record().body_rules.extend(edit.rules.iter().cloned().map(|name| (seq, name)));
        if let Some(why) = &edit.denied {
            return Err((StatusCode::FORBIDDEN, why.clone()));
        }
        let limit = self.snapshot.config.max_body_mb;
        let size = edit.body.as_ref().map_or(0, |body| body.len()) as u64;
        if limit != 0 && size > u64::from(limit) << 20 {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, Said::new("attempt.body_too_large").with("mib", limit)));
        }
        Ok(edit.body.clone())
    }

    /// 发给上游的路径、正文，以及响应怎么变回来。
    fn outgoing_body(
        &mut self,
        channel: &Channel,
        prefix: &str,
        target: Protocol,
        model: &str,
        forced: Option<&Forced>,
        mut adapted: Option<Bytes>,
        headers: &mut HeaderMap,
        claude: bool,
        codex: bool,
    ) -> Result<(String, SendBody, Pipe), Unsendable> {
        let plugins = &self.snapshot.plugins;
        let op = self.log.record().req.operation;
        // 官方 Claude 登录渠道的 Messages 请求：发出去前在最终正文上封计费行的 cch。
        let billing = target == Protocol::Messages && plugins.codex_fidelity().is_some()
            && privacy::keeps_billing(target, prefix, self.log.kind());
        if self.api == Some(Api::AiSdk) {
            let converter = plugins.ai_sdk_converter().ok_or_else(|| {
                Unsendable::Reject(StatusCode::SERVICE_UNAVAILABLE, Said::new("error.ai_sdk_converter"))
            })?;
            let whole = self.latest();
            let projected = self.project_client_metadata(&whole)?;
            let req = &self.log.record().req;
            let opening = Opening {
                from: self.protocol, to: target, stream: true, req, quirks: "{}", model,
                body: projected.as_ref().unwrap_or(&whole), about: self.snapshot.routes.index.about(model),
            };
            let (body, conversion) = converter.open(&opening)
                .map_err(|why| Unsendable::Reject(StatusCode::BAD_REQUEST, why))?;
            let body = if claude {
                self.adapt_claude(&body, headers)?.unwrap_or(body)
            } else {
                body
            };
            let body = if codex {
                match self.adapt_codex(&body) {
                    Some(adapted) => adapted,
                    None => body,
                }
            } else {
                body
            };
            let effort = scan::effort(&body);
            let seq = self.log.this().seq;
            self.log.record().efforts.push((seq, effort));
            let pipe = Pipe::Convert(Box::new(Convert::new(conversion, None)));
            let body = self.send_body(Some(body), true, None, target, billing, headers)?;
            return Ok((native_path(target, model, true), body, pipe));
        }
        let converter = plugins.converter(self.protocol, target);
        let renamed = self.found.clone().filter(|(name, _)| name != model);
        if self.upload.form.is_some() {
            if model.is_empty() || model.trim() != model || model.chars().any(char::is_control) {
                return Err(Unsendable::Convert(Said::new("error.multipart_model")));
            }
            if plugins.wire_enabled() {
                let account = self.log.this().account_id;
                let key = plugins.wire_key(&self.log.record().req, account, &self.engine.app.secrets);
                plugins.wire_attempt(headers, &[], key, &mut self.restore_tools).map_err(|why| Unsendable::Reject(StatusCode::FORBIDDEN, why))?;
            }
            let name = renamed.as_ref().map(|(_, range)| (range, Bytes::copy_from_slice(model.as_bytes())));
            return Ok((self.log.record().req.path.clone(), self.upload.body(name), Pipe::Direct));
        }
        if let Some(Api::Moderation) = self.api
            && let Some((_, range)) = self.found.as_ref().filter(|(_, range)| range.is_empty())
        {
            let range = range.clone();
            let field = format!(r#""model":{},"#, serde_json::Value::from(model));
            let body = self.send_body(adapted, false, Some((&range, field.into())), target, billing, headers)?;
            return Ok((self.log.record().req.path.clone(), body, Pipe::Direct));
        }
        let mut path = self.log.record().req.path.clone();
        if self.protocol == Protocol::Gemini
            && let Some((_, range)) = &renamed
        {
            path.replace_range(range.clone(), model);
        }
        let compact = self.log.compacts() == Some(CompactKind::Remote);
        if let Some(summary) = self.summary {
            let whole = adapted.clone().unwrap_or_else(|| self.latest());
            let stream = matches!(summary, Summary::V2 { stream: true });
            adapted = Some(Bytes::from(
                compact::summary_request(&whole, stream)
                    .ok_or_else(|| Unsendable::Convert(Said::new("attempt.compact_input")))?,
            ));
            if op == operation::COMPACT {
                path.truncate(path.trim_end_matches("/compact").len());
            }
        }
        if target != self.protocol
            && (converter.is_none()
                || !matches!(op, operation::GENERATE | operation::COMPACT)
                || !self.generates && !compact)
        {
            return Err(Unsendable::Convert(Said::new("attempt.no_converter")));
        }
        let same = target == self.protocol;
        let replay = discover::replay(provider_id(channel), model);
        // 上游报过缺思考（R47）的账号，这次每条历史回复都要补空思考，补不了就不发。
        let padding = matches!(target, Protocol::Messages | Protocol::Chat)
            && self.padded_for.is_some_and(|id| self.log.account().is_some_and(|a| a.id == id));
        // 同协议只在插件清单 [[same]] 声明的条件下过插件，其余直通。先比不看正文的条件，都不中就不读正文。
        let (vendor, class) = (provider_id(channel), self.log.record().req.class);
        let fits = |rule: &Same| {
            !rule.marked
                && op == operation::GENERATE
                && rule.protocols.contains(&target)
                && (rule.vendors.is_empty() || rule.vendors.iter().any(|v| v == vendor))
                && (!rule.replay || replay.is_some() || padding)
                && rule.class.is_none_or(|c| c == class)
        };
        let (asked, marks) = converter.as_ref().filter(|_| same).map_or((false, false), |c| {
            let rules = c.same();
            (rules.iter().any(fits), rules.iter().any(|rule| rule.marked && rule.protocols.contains(&target)))
        });
        // 曾经跨协议的对话可能在路由调整后只剩同协议目标，不能把本地标记发给它。
        let tagged = marks && matches!(target, Protocol::Messages | Protocol::Responses) && self.upload.scan.tagged_seal;
        // 正文还是客户端原文时，标记、元数据和强度在收正文那一遍里都看过了，不再重扫；改过的才重扫。
        let scanned = adapted.is_none() && self.changed().is_none() && self.upload.scan.done();
        let mixed = marks && self.snapshot.routes.mixed(self.protocol) && (!scanned || self.upload.scan.marked());
        if let Some(converter) = converter
            && (self.generates || compact)
            && (!same || asked || tagged || mixed)
        {
            let whole = adapted.clone().unwrap_or_else(|| self.latest());
            let rules = if same { converter.same() } else { &[] };
            let mentioned = |rule: &Same| rule.mentions.as_ref().is_none_or(|m| memchr::memmem::find(&whole, m.as_bytes()).is_some());
            let strict = rules.iter().any(|rule| rule.strict && fits(rule) && mentioned(rule));
            let marked = || if scanned { self.upload.scan.marked() } else { scan::marked(&whole) };
            if !same || strict || rules.iter().any(|rule| fits(rule) && mentioned(rule)) || tagged || marks && marked() {
                let projected = if scanned && !self.upload.scan.codex_metadata() { None } else { self.project_client_metadata(&whole)? };
                let body = projected.as_ref().unwrap_or(&whole);
                let kind = self.log.kind();
                let req = &self.log.record().req;
                let stream =
                    self.summary.map_or(req.stream, |summary| matches!(summary, Summary::V2 { stream: true }));
                let web_search = if same { None } else { channel.web_search(target, prefix, model, kind) };
                // 图片展开之前按输入余量给转换器预算，避免短链接绕过上传限制。
                let limit = [self.snapshot.config.max_body_mb, self.snapshot.config.max_total_body_mb]
                    .into_iter().filter(|&n| n != 0).min().map_or(u64::MAX, |n| u64::from(n) << 20);
                let budget = limit.saturating_sub(body.len() as u64).min(32 << 20) as usize;
                let quirks = quirks(channel, prefix, replay, padding, !self.uncached, forced.is_some(), web_search, budget);
                let about = self.snapshot.routes.index.about(model);
                let opening =
                    Opening { from: self.protocol, to: target, stream, req, quirks: &quirks, model, body, about };
                match converter.open(&opening) {
                    Ok((mut body, mut conversion)) => {
                        if body.len() as u64 > limit {
                            return Err(Unsendable::Reject(StatusCode::PAYLOAD_TOO_LARGE,
                                Said::new("attempt.body_too_large").with("mib", limit >> 20)));
                        }
                        if padding && conversion.request_flags & PADDED == 0 {
                            return Err(Unsendable::NoThinkingChange);
                        }
                        if same && conversion.request_flags & REQUEST_ONLY != 0 {
                            if let Some(effort) = conversion.effort.take() {
                                let seq = self.log.this().seq;
                                self.log.record().efforts.push((seq, Some(effort)));
                            }
                            return Ok((path, self.send_body(Some(body), true, None, target, billing, headers)?, Pipe::Direct));
                        }
                        self.auto_cache = conversion.request_flags & AUTO_CACHE != 0 && !same && target == Protocol::Messages;
                        self.no_replay = conversion.request_flags & NO_REPLAY != 0 && !same
                            && !self.snapshot.config.retry_search;
                        // 转换时历史很难和原来逐字相同，客户端中途也会改工具。只对官方地址写：中转站不一定认。
                        // beta 头在下面补 Claude Code 特征之前加，适配时并进同一行 anthropic-beta。
                        if !same && binds_thinking(target, prefix, model) && let Some(fixed) = scan::with_drop_block(&body) {
                            body = fixed.into();
                            headers.append("anthropic-beta", HeaderValue::from_static(THINKING_BINDING_BETA));
                        }
                        // 同协议只清洗历史，不动强度。
                        let mut reread = same && !scanned;
                        if let Some(forced) = forced {
                            let session = scan::cache_session(&self.log.record().req);
                            if let Some(fixed) = forced.apply(&body, session.as_deref()) {
                                body = fixed.into();
                                reread |= forced.touches_effort();
                            }
                        }
                        // 转换时插件报了强度，不用再扫一遍正文。
                        let effort = if reread {
                            scan::effort(&body)
                        } else if same {
                            self.upload.scan.effort().map(Into::into)
                        } else {
                            conversion.effort.take()
                        };
                        let seq = self.log.this().seq;
                        self.log.record().efforts.push((seq, effort));
                        if self.protocol == Protocol::Chat && target == Protocol::Messages
                            && model.rsplit('/').next() == Some("claude-opus-4-6")
                            && scan::member(&body, "speed") == Some(br#""fast""#)
                            && !headers.get_all("anthropic-beta").iter().any(|v| v.as_bytes().split(|b| *b == b',')
                                .any(|token| token.trim_ascii() == b"fast-mode-2026-02-01"))
                        {
                            headers.append("anthropic-beta", HeaderValue::from_static("fast-mode-2026-02-01"));
                        }
                        let path = if same { path } else { native_path(target, model, stream) };
                        let fallback = (same && !converter.must_not_skip()).then_some(converter);
                        let body = if claude {
                            self.adapt_claude(&body, headers)?.unwrap_or(body)
                        } else {
                            body
                        };
                        let body = if codex {
                            match self.adapt_codex(&body) {
                                Some(adapted) => adapted,
                                None => body,
                            }
                        } else {
                            body
                        };
                        let body = self.send_body(Some(body), true, None, target, billing, headers)?;
                        return Ok((path, body, Pipe::Convert(Box::new(Convert::new(conversion, fallback)))));
                    }
                    Err(why) if !same || strict => return Err(Unsendable::Convert(why.into())),
                    Err(why) if converter.must_not_skip() => {
                        return Err(Unsendable::Refused(Said::new("attempt.plugin_failed").with("why", why)));
                    }
                    // 协议相同，不清洗也能发。
                    Err(why) => {
                        converter.complain(&why);
                        // 插件读不懂的正文，扫描也可能没看全，原样发之前按整份正文再过滤一遍。
                        adapted = match projected {
                            Some(body) => Some(body),
                            None => self.project_client_metadata(&whole)?.or(adapted),
                        };
                    }
                }
            }
        }
        // 没经过转换插件就补不了思考。
        if padding {
            return Err(Unsendable::NoThinkingChange);
        }
        if self.protocol == Protocol::Gemini {
            let body = self.send_body(adapted, false, None, target, billing, headers)?;
            return Ok((path, body, Pipe::Direct));
        }
        let edited = if self.rewritten {
            path.truncate(path.trim_end_matches("/compact").len());
            let whole = adapted.unwrap_or_else(|| self.latest());
            let body = compact::request(&whole, self.log.kind() != AccountKind::ApiKey);
            let unfit = || Unsendable::Convert(Said::new("attempt.compact_input"));
            Some(body.map(Bytes::from).ok_or_else(unfit)?)
        } else if let Some(forced) = forced {
            let whole = adapted.clone().unwrap_or_else(|| self.latest());
            let session = scan::cache_session(&self.log.record().req);
            let fixed = forced.apply(&whole, session.as_deref()).map(Bytes::from);
            if let Some(body) = &fixed
                && forced.touches_effort()
            {
                let seq = self.log.this().seq;
                self.log.record().efforts.push((seq, scan::effort(body)));
            }
            fixed.or(adapted).or_else(|| self.retry_body())
        } else {
            adapted.or_else(|| self.retry_body())
        };
        let edited = if claude {
            match edited {
                Some(body) => Some(self.adapt_claude(&body, headers)?.unwrap_or(body)),
                None => {
                    let body = self.latest();
                    self.adapt_claude(&body, headers)?
                }
            }
        } else {
            edited
        };
        let edited = if codex && self.upload.scan.codex_metadata() {
            match edited {
                Some(body) => Some(match self.adapt_codex(&body) {
                    Some(adapted) => adapted,
                    None => body,
                }),
                None => {
                    let body = self.latest();
                    self.adapt_codex(&body)
                }
            }
        } else {
            edited
        };
        let edited = if self.log.kind() == AccountKind::Codex
            && let Some(session) = self.search.as_ref().and_then(|search| search.session.as_deref())
            && let Some(account) = self.log.account()
        {
            let client = self.log.record().req.client.clone();
            let ids = adapt::codex_ids(&self.engine.app.secrets, account.id, &client, Some(session.as_bytes()), 0);
            let body = edited.unwrap_or_else(|| self.latest());
            let derived = scan::rewrite_member(&body, "id", |_| Some(format!("\"{}\"", ids.session).into_bytes()))
                .map_err(|()| Unsendable::BadRequest(Said::new("error.private_metadata").with("field", "id")))?;
            Some(derived.map_or(body, Bytes::from))
        } else {
            edited
        };
        let rename = renamed.as_ref().map(|(_, range)| (range, escaped(model)));
        let body = self.send_body(edited, false, rename, target, billing, headers)?;
        Ok((path, body, Pipe::Direct))
    }

    /// 给 Claude Code 适配改正文，正文改好或确认不用改才补请求头，免得只改一半。
    /// 正文不是 JSON 对象或 `system` 不合规矩时本地回 400；`metadata` 畸形时重建并记下字段名。O(正文)。
    fn adapt_claude(&mut self, body: &[u8], headers: &mut HeaderMap) -> Result<Option<Bytes>, Unsendable> {
        let carried = adapt::carried_session(body);
        let session = {
            let record = self.log.record();
            scan::cache_session(&record.req).map(|session| session.into_owned())
        };
        let Some(account) = self.log.account() else { return Ok(None) };
        let secrets = &self.engine.app.secrets;
        let session_id = adapt::claude_session_id(secrets, account.id, session.as_deref(), carried.as_deref());
        let user_id = adapt::claude_user_id(secrets, account.id, &session_id);
        let adapted = apart(body.len(), || adapt::claude_body(body, &user_id)).map_err(Unsendable::BadRequest)?;
        adapt::claude_headers(headers);
        headers.insert("x-claude-code-session-id", HeaderValue::from_str(&session_id).expect("session UUID"));
        self.claude_adapted = true;
        let Some(adapted) = adapted else { return Ok(None) };
        if let Some(dropped) = adapted.dropped {
            self.log.this().losses.push(dropped.into());
        }
        self.restore_tools = adapted.restore;
        Ok(Some(adapted.body))
    }

    /// 正文的来源名跟请求头对齐。畸形的 `client_metadata` 随后由隐私过滤整块删掉，不会和请求头矛盾，所以只记原因。O(正文)。
    fn adapt_codex(&mut self, body: &[u8]) -> Option<Bytes> {
        adapt::codex_body(body, adapt::CODEX_ORIGINATOR).unwrap_or_else(|invalid| {
            self.log.this().losses.push(invalid.into());
            None
        })
    }

    /// 给 Codex 登录账号补官方身份和关联头：值都由本机密钥按账号派生。O(头数)。
    fn adapt_codex_headers(&mut self, headers: &mut HeaderMap) {
        let searching = self.search.as_ref().and_then(|search| search.session.clone()).map(String::into_bytes);
        let (seed, client, request) = {
            let record = self.log.record();
            let session = searching.or_else(|| scan::cache_session(&record.req).map(|session| session.into_owned()));
            (session, record.req.client.clone(), record.req.id)
        };
        let Some(account) = self.log.account() else { return };
        let ids = adapt::codex_ids(&self.engine.app.secrets, account.id, &client, seed.as_deref(), request);
        adapt::codex_headers(headers, &ids);
    }

    fn project_client_metadata(&mut self, raw: &[u8]) -> Result<Option<Bytes>, Unsendable> {
        if !privacy::may_have_client_metadata(raw) {
            return Ok(None);
        }
        match privacy::project_body(raw) {
            Ok(Some((body, loss))) => {
                self.log.this().losses.push(loss.into());
                Ok(Some(body))
            }
            Ok(None) => Ok(None),
            Err(message) => Err(Unsendable::BadRequest(message)),
        }
    }

    /// `projected`：`edited` 由已投影过元数据的正文经插件转换得来，后面各步都不加元数据键，不用再投影一遍。
    fn send_body(
        &mut self, edited: Option<Bytes>, projected: bool, rename: Option<(&Range<usize>, Bytes)>, target: Protocol, billing: bool,
        headers: &mut HeaderMap,
    ) -> Result<SendBody, Unsendable> {
        let edited = if self.codex_request.active() {
            let input = edited.clone().unwrap_or_else(|| self.latest());
            self.codex_request.project(&input, headers.get("x-openai-internal-codex-responses-lite")
                .is_some_and(|v| v.as_bytes().trim_ascii().eq_ignore_ascii_case(b"true"))).map_err(Unsendable::BadRequest)?.or(edited)
        } else {
            edited
        };
        // Codex 客户端的正文都带 client_metadata；只有它会发 agent_message。转给别的协议时插件已经拼成用户消息。
        let edited = if target == Protocol::Responses && (edited.is_some() || self.upload.scan.codex_metadata()) {
            let raw = edited.clone().unwrap_or_else(|| self.latest());
            adapt::codex_agent_plaintext(&raw).or(edited)
        } else {
            edited
        };
        let edited = if self.guardian_wire && self.guardian_role == Some(guardian::Role::Reviewer) {
            let raw = edited.clone().unwrap_or_else(|| self.latest());
            let stripped = scan::rewrite_member(&raw, "service_tier", |_| None)
                .map_err(|_| Unsendable::BadRequest(Said::new("error.private_metadata").with("field", "service_tier")))?;
            stripped.map(Bytes::from).or(edited)
        } else {
            if self.guardian_wire && self.guardian_role.is_none()
                && (edited.is_some() || self.log.record().req.facts.tier.is_some())
            {
                let raw = edited.clone().unwrap_or_else(|| self.latest());
                self.guardian_tier = scan::member(&raw, "service_tier")
                    .and_then(|tier| serde_json::from_slice(tier).ok());
            }
            edited
        };
        let projected = if projected {
            None
        } else if let Some(body) = &edited {
            self.project_client_metadata(body)?
        } else if self.upload.scan.codex_metadata() {
            let body = self.latest();
            self.project_client_metadata(&body)?
        } else {
            None
        };
        // 只有正文里可能带计费行、或已有改好的正文时才物化并封签；没有计费行的原样上传继续走下面的流式改名。
        let plugins = &self.snapshot.plugins;
        if plugins.wire_enabled() || billing && (edited.is_some() || projected.is_some() || self.upload.scan.billing_candidate()) {
            // 计费行的 cch 按最终字节算：先把模型名换好，再封签，不再交给发送层延后替换。
            let body = projected.or(edited).unwrap_or_else(|| self.latest());
            let swap = rename.and_then(|(original, name)| {
                let range = if original.is_empty() {
                    let at = body.len() - body.trim_ascii_start().len() + 1;
                    Some(at..at)
                } else {
                    model_range(&body)
                };
                range.map(|range| (range, name))
            });
            let body = match swap {
                Some((range, name)) => spliced(&body, range, &name),
                None => body,
            };
            let body = if plugins.wire_enabled() {
                let account = self.log.this().account_id;
                let scope = plugins.wire_key(&self.log.record().req, account, &self.engine.app.secrets);
                plugins.wire_attempt(headers, &body, scope, &mut self.restore_tools).map_err(|why| Unsendable::Reject(StatusCode::FORBIDDEN, why))?.unwrap_or(body)
            } else { body };
            return Ok(if billing { adapt::claude_billing(&body).unwrap_or(body) } else { body }.into());
        }
        // 没有环节改正文时，改过或解开过网关摘要的正文仍要发出去；只有两者都没有才原样发上传。
        let Some(body) = projected.or(edited).or_else(|| self.changed()) else { return Ok(self.upload.body(rename)) };
        let length = body.len() as u64;
        if let Some((original, name)) = rename {
            let range = if original.is_empty() {
                let insert = body.len() - body.trim_ascii_start().len() + 1;
                Some(insert..insert)
            } else {
                model_range(&body)
            };
            if let Some(range) = range {
                return Ok(SendBody::new(vec![body], length, Some((&range, name))));
            }
        }
        Ok(body.into())
    }

    /// 候选用完，或者不该再试。
    fn give_up(mut self, route: &Route, until: i64) -> Response<Body> {
        if let Some(answer) = self.empty.take() {
            return self.deliver(*answer, outcome::EMPTY);
        }
        let now = now_ms();
        let retry_after = (until > now).then(|| HeaderValue::from((until - now + 999) / 1000));
        if let Some(mut answer) = self.error.take() {
            // 换了几家都在限流时，客户端要等的是最早恢复的那一家。
            if matches!(answer.head.status.as_u16(), 429 | 503 | 529)
                && let Some(after) = retry_after
            {
                answer.head.headers.insert(RETRY_AFTER, after);
            } else if answer.head.status.is_server_error() {
                // Cloudflare 错误页固定写 120 秒，网关几秒后就会再试，不能让客户端照着白等。
                answer.head.headers.remove(RETRY_AFTER);
            }
            return self.deliver(*answer, outcome::ERROR);
        }
        if let Some((status, message)) = self.lost.take() {
            return reject(self.log, status, message);
        }
        if self.progress_expired() {
            return reject(self.log, StatusCode::GATEWAY_TIMEOUT, Said::rule(12));
        }
        if let Some(bound) = self.bound {
            return missing_reference(self.log, bound.kind);
        }
        let RequestRecord { req, skipped, .. } = self.log.record();
        let status = route.refusal(req, &self.snapshot.plugins, now);
        let mut reasons: Vec<Said> = Vec::new();
        for (_, why) in skipped.iter() {
            if !reasons.contains(why) {
                reasons.push(why.clone());
            }
        }
        let idle = (status == StatusCode::BAD_REQUEST).then(|| self.snapshot.plugins.idle_converter(self.protocol));
        let message = match until - now {
            _ if status == StatusCode::UNAUTHORIZED => Said::new("error.client_login_needed"),
            wait @ 1.. => Said::new("error.no_account_wait")
                .with("seconds", (wait + 999) / 1000)
                .with("reasons", reasons.clone()),
            _ if reasons.is_empty() => Said::new("error.no_account"),
            _ => Said::new("error.no_account_why").with("reasons", reasons.clone()),
        };
        let message = match idle.flatten() {
            Some(plugin) if reasons.contains(&Said::new(CLOSED)) => {
                Said::new("error.converter_off").with("why", message).with("id", plugin.to_string())
            }
            _ => message,
        };
        refused(self.log, status, message, None, None, retry_after)
    }

    /// 把一个响应交给客户端。之后不再换上游。
    fn deliver(mut self, mut answer: Answer, outcome: u8) -> Response<Body> {
        let failed = outcome == outcome::ERROR;
        if self.log.early() && failed {
            let status = if answer.head.status.is_success() {
                StatusCode::from_u16(rules::normalize(&answer.error)).unwrap_or(StatusCode::BAD_GATEWAY)
            } else {
                answer.head.status
            };
            let reason = told(&mut self.log, &answer.error, rules::unsaid(status.as_u16(), &answer.error));
            self.log.record().error_body = answer.error;
            return reject(self.log, status, reason);
        }
        let changed = shown_status(self.protocol, answer.head.status) != answer.head.status;
        if failed && (changed || matches!(answer.pipe, Pipe::Convert(_))) {
            // 上游的错误是另一种协议的形状，客户端读不懂，换成它自己的。换了状态码的，正文里的也要跟着换。
            let status = match answer.head.status.is_success() {
                true => StatusCode::from_u16(rules::normalize(&answer.error)).unwrap_or(StatusCode::BAD_GATEWAY),
                false => answer.head.status,
            };
            let message = told(&mut self.log, &answer.error, rules::unsaid(status.as_u16(), &answer.error));
            // 客户端靠错误码决定压缩还是重试。时间和空间 O(错误正文)，上限 MAX_ERROR_BODY。
            // 不是 JSON 的正文没有错误码，原文仍记在请求记录里。
            let code = serde_json::from_slice::<serde_json::Value>(&answer.error).ok().and_then(|body| {
                // Responses 的 `response.failed` 把错误包在 `response` 里。
                let root = body.get("response").unwrap_or(&body);
                root.get("error").unwrap_or(root).get("code")?.as_str().map(str::to_owned)
            });
            let said = rules::message(&answer.error).unwrap_or_default();
            self.log.record().error_body = answer.error;
            let marker = elaina_plugin::rejected(code.as_deref().unwrap_or_default(), &said);
            let code = match marker {
                Some("prompt_too_long") => Some("context_length_exceeded".to_owned()),
                _ => code,
            };
            let status = shown_status(self.protocol, status);
            return refused(self.log, status, message, code, marker, answer.head.headers.remove(RETRY_AFTER));
        }
        if failed {
            self.log.keep_request();
            // 没读完的部分没法遮，不再转发。流里只交出过完整的事件，末尾不会有半个密钥。
            let cut = (answer.error_cut || answer.source.take().is_some()) && !answer.sse;
            answer.mask(&self.engine.app.secrets);
            if cut {
                // 截断处可能剩半个密钥，认不出来，把末尾连着的一串密钥字符丢掉。
                let mut shown = answer.ready.make_contiguous().concat();
                let part = |b: &u8| b.is_ascii_alphanumeric() || b"-_.+/=~%\\".contains(b);
                shown.truncate(shown.iter().rposition(|b| !part(b)).map_or(0, |at| at + 1));
                answer.ready.clear();
                answer.ready.push_back(shown.into());
            }
        }
        self.log.release(answer.head.status.as_u16(), outcome);
        if answer.source.is_none() && matches!(outcome, outcome::OK | outcome::EMPTY) {
            answer.publish_references();
        }
        let headers = &mut answer.head.headers;
        if let Pipe::Convert(_) = &answer.pipe {
            headers.remove(CONTENT_LENGTH);
            let kind = if answer.sse { "text/event-stream" } else { "application/json" };
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(kind));
            if self.api == Some(Api::AiSdk) && answer.sse {
                headers.insert("x-vercel-ai-ui-message-stream", HeaderValue::from_static("v1"));
                headers.insert(hyper::header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            }
        } else if answer.sse || answer.source.is_none() {
            // 收完的由正文自己报长度。流可能要在末尾补一个错误事件，不能写死长度。
            headers.remove(CONTENT_LENGTH);
        }
        self.clock.pause();
        if answer.source.is_none() {
            self.log.complete(None);
        }
        let early = self.log.early();
        let record = self.log.record();
        if !early {
            record.res_headers.clone_from(headers);
            record.status = answer.head.status.as_u16();
        }
        record.req.stream |= answer.sse;
        record.gw_us = u32::try_from(self.clock.spent.as_micros()).unwrap_or(u32::MAX);
        if failed || outcome == outcome::EMPTY || answer.source.is_none() {
            record.outcome = outcome;
        }
        if failed {
            record.error_body = answer.error.clone();
        }
        let (status, headers) = (answer.head.status, std::mem::take(&mut answer.head.headers));
        let keepalive = Duration::from_secs(self.snapshot.config.stream_keepalive.into());
        let mut relay = Relay::new(self.log, answer, keepalive);
        if early {
            relay.stop_on(self.engine.stopped.clone());
        }
        let mut response = Response::new(Body::Proxied(Box::new(relay)));
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        response
    }
}

/// 上游的原话。它什么都没说时用 `silent`。
fn told(log: &mut Log, body: &[u8], silent: Said) -> Said {
    if log.prompt_rules_hit() {
        return silent;
    }
    rules::message(body).map_or(silent, |detail| Said::new("error.detail").with("detail", log.masked(detail)))
}

/// 跳转去的协议、主机和端口。跳到同一主机的别的路径时是 `None`。
fn origin(headers: &HeaderMap) -> Option<String> {
    let to = headers.get(LOCATION)?.to_str().ok()?;
    let to = if to.starts_with("//") { format!("https:{to}") } else { to.to_owned() };
    let uri: Uri = to.parse().ok()?;
    let port = uri.port().map_or_else(String::new, |port| format!(":{port}"));
    Some(format!("{}://{}{port}", uri.scheme_str()?, uri.host()?))
}

/// 只保留错误正文开头。截断时立即释放连接，转发前仍须遮掉不完整的尾部。
pub(crate) async fn read_error(answer: &mut Answer, log: &mut Log, progress_by: Option<Instant>) -> Option<Said> {
    let until = Instant::now() + ERROR_BODY_WAIT;
    let until = progress_by.map_or(until, |progress| progress.min(until));
    let mut text = Vec::new();
    let mut error = None;
    while text.len() < MAX_ERROR_BODY
        && let Some(source) = &mut answer.source
    {
        match timeout_at(until, source.frame()).await {
            Ok(Some(Ok(frame))) => {
                if let Ok(chunk) = frame.into_data() && !chunk.is_empty() {
                    log.first_byte(Instant::now());
                    text.extend_from_slice(&chunk[..chunk.len().min(MAX_ERROR_BODY - text.len())]);
                    answer.ready.push_back(chunk);
                }
            }
            Ok(Some(Err(e))) => {
                let detail = log.masked(e.to_string());
                log::warn!("读取上游错误正文时断开：{detail}");
                error = Some(Said::new("attempt.stream_broken").with("detail", detail));
                break;
            }
            Ok(None) => {
                log.upstream_end();
                answer.source = None;
            }
            Err(_) => {
                log::warn!("等待上游错误正文超时，停止读取");
                error = Some(Said::new("attempt.reply_stalled"));
                break;
            }
        }
    }
    answer.error_cut = answer.source.take().is_some();
    answer.error = text.into();
    error
}
