//! 转发：选候选、发送、判定、换人，直到提交。规则见 docs/architecture.md 9.2、10.5、10.6。
//! 请求体边收边发：找到 `model` 就选候选并开始发送。时间 O(请求体 + 尝试次数 × 候选数)，不查数据库。
use std::collections::VecDeque;
use std::ops::Range;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use elaina_plugin::{operation, outcome};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CONNECTION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HOST, HeaderMap,
    HeaderName, HeaderValue, RETRY_AFTER,
};
use hyper::http::Extensions;
use hyper::{Method, Request, Response, StatusCode, Uri};
use hyper_util::client::legacy::connect::HttpInfo;
use memchr::memmem;
use tokio::time::{Instant, timeout_at};

use crate::plugins::Opening;
use crate::relay::{Answer, Convert, IDLE, Log, Pipe, Relay};
use crate::route::{MAX_TRIES, Pick, Route};
use crate::rules::{self, Lost, Seen, classify};
use crate::scan::{self, Scan};
use crate::server::{Body, error_reply};
use crate::tap::{self, Gate, Reply, Tap};
use crate::types::{
    AccountKind, AccountStatus, AttemptState, Decision, Next, Protocol, RequestRecord, RequestState, Scope, Transport,
    Try,
};
use crate::upload::{SendBody, Unread, Upload};
use crate::{App, Snapshot, now_ms};

const FIRST_EVENT: Duration = Duration::from_secs(120);
/// 提交前的总预算。流式的要小于 Claude Code 经网关时的 300 秒空闲超时。
const STREAM_BUDGET: Duration = Duration::from_secs(240);
const PLAIN_BUDGET: Duration = Duration::from_secs(600);
const LONGEST_WAIT_MS: i64 = 5_000;
/// 非流式正文收到这么多还没完，就不再等，直接提交。
const MAX_WHOLE: usize = 32 * 1024 * 1024;
/// 上游错误正文读这么多就够判定了，剩下的边收边交给客户端。
const MAX_ERROR_BODY: usize = 64 * 1024;
const ERROR_BODY_WAIT: Duration = Duration::from_secs(10);

const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];
const NOT_FORWARDED: [&str; 4] = ["host", "content-length", "accept-encoding", "expect"];
/// 属于签发它的那个账号，换了账号就不能带过去。
const TURN_STATE: &str = "x-codex-turn-state";
const ACCOUNT_ID: &str = "chatgpt-account-id";
const ANTHROPIC_BETA: &str = "anthropic-beta";
/// 换协议时不能带过去的头。
const NATIVE_PREFIXES: [&str; 7] =
    ["anthropic-", "openai-", "x-stainless-", "x-codex-", "x-claude-", "x-goog-", "content-type"];

/// 客户端自带的登录。只有 `ClientLogin` 账号能用，别的地方拿不到。
#[derive(Default)]
pub(crate) struct Login {
    pub(crate) authorization: Option<HeaderValue>,
    pub(crate) account: Option<HeaderValue>,
    pub(crate) betas: Vec<Bytes>,
}

impl Login {
    fn apply(&self, headers: &mut HeaderMap) {
        if let Some(value) = &self.authorization {
            headers.insert(AUTHORIZATION, value.clone());
        }
        if let Some(value) = &self.account {
            headers.insert(HeaderName::from_static(ACCOUNT_ID), value.clone());
        }
        for beta in &self.betas {
            if let Ok(value) = HeaderValue::from_maybe_shared(beta.clone()) {
                headers.append(HeaderName::from_static(ANTHROPIC_BETA), value);
            }
        }
    }
}

/// 一个凭据在某个模型上的冷却。
struct LoginCooldown {
    login: u64,
    /// 空串表示整个账号。
    model: String,
    until_ms: i64,
}

const MAX_LOGINS: usize = 256;

/// 跨请求共用的转发状态。
pub(crate) struct Engine {
    pub(crate) app: Arc<App>,
    /// 用过的本地端口，一个端口一位。响应来自见过的端口，说明是复用的连接。
    /// 系统重新分配同一个端口时会误判成复用，后果只是多允许一次重放。
    ports: Box<[AtomicU64]>,
    logins: Mutex<VecDeque<LoginCooldown>>,
    /// 测试时代替官方主机的地址，只接受回环地址。
    official: Option<String>,
}

impl Engine {
    pub(crate) fn new(app: Arc<App>) -> Engine {
        let official = std::env::var("ELAINA_TEST_OFFICIAL").ok().filter(|base| {
            let uri = base.parse::<Uri>().ok();
            uri.is_some_and(|u| u.scheme_str() == Some("http") && u.host() == Some("127.0.0.1") && u.path() == "/")
        });
        Engine {
            app,
            ports: (0..1024).map(|_| AtomicU64::new(0)).collect(),
            logins: Mutex::default(),
            official: official.map(|base| base.trim_end_matches('/').to_owned()),
        }
    }

    /// 记下连接的本地端口，返回之前是否见过。
    fn reused(&self, extensions: &Extensions) -> bool {
        let Some(info) = extensions.get::<HttpInfo>() else { return false };
        let port = usize::from(info.local_addr().port());
        let bit = 1 << (port % 64);
        let word = &self.ports[port / 64];
        word.load(Relaxed) & bit != 0 || word.fetch_or(bit, Relaxed) & bit != 0
    }

    /// 登录直通的地址写死。
    fn official(&self, protocol: Protocol) -> Option<String> {
        let (host, path) = match protocol {
            Protocol::Messages => ("https://api.anthropic.com", "/v1"),
            Protocol::Responses => ("https://chatgpt.com", "/backend-api/codex"),
            Protocol::Chat | Protocol::Gemini => return None,
        };
        Some(format!("{}{path}", self.official.as_deref().unwrap_or(host)))
    }

    fn login_cooling(&self, login: u64, model: &str, now_ms: i64) -> Option<i64> {
        let mut logins = self.logins.lock().unwrap_or_else(PoisonError::into_inner);
        logins.retain(|c| c.until_ms > now_ms);
        let hit = logins.iter().filter(|c| c.login == login && (c.model.is_empty() || c.model == model));
        hit.map(|c| c.until_ms).max()
    }

    fn cool_login(&self, login: u64, model: &str, decision: &Decision) {
        let model = match decision.scope {
            Scope::Account => "",
            Scope::AccountModel => model,
            Scope::None | Scope::Endpoint | Scope::Route => return,
        };
        let guess = || rules::rule(decision.rule)?.cool.filter(|c| c.after == 1).map(|c| now_ms() + c.base_ms);
        let Some(until_ms) = decision.until_ms.or_else(guess) else { return };
        let mut logins = self.logins.lock().unwrap_or_else(PoisonError::into_inner);
        if logins.len() == MAX_LOGINS {
            logins.pop_front();
        }
        logins.push_back(LoginCooldown { login, model: model.to_owned(), until_ms });
    }
}

/// 一次推理请求。已经过鉴权，凭据已经拿走。
pub(crate) struct Call {
    pub(crate) id: u64,
    pub(crate) client: Arc<crate::Client>,
    pub(crate) protocol: Protocol,
    pub(crate) agent: u8,
    pub(crate) method: Method,
    /// 拼在上游前缀后面的路径。
    pub(crate) path: String,
    /// 不含凭据参数。
    pub(crate) query: String,
    pub(crate) headers: HeaderMap,
    pub(crate) credentials: HeaderMap,
    pub(crate) login: Login,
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

fn operation(path: &str) -> u8 {
    if path.ends_with("/count_tokens") || path.ends_with(":countTokens") {
        operation::COUNT_TOKENS
    } else if path.ends_with("/compact") {
        operation::COMPACT
    } else {
        operation::GENERATE
    }
}

/// 回复里应该有内容的路径。向量、图片和子资源没有“空回复”这回事。
fn generates(path: &str) -> bool {
    matches!(path, "/chat/completions" | "/responses" | "/messages")
        || path.ends_with(":generateContent")
        || path.ends_with(":streamGenerateContent")
}

pub(crate) async fn forward(
    engine: &Arc<Engine>,
    snapshot: &Arc<Snapshot>,
    call: Call,
    body: Incoming,
) -> Response<Body> {
    let start = Instant::now();
    let mut clock = Clock { mark: start, spent: Duration::ZERO };
    let app = &engine.app;
    let plugins = &snapshot.plugins;
    let Call { id, client, protocol, agent, method, path, query, headers, credentials, login } = call;

    let in_path = (protocol == Protocol::Gemini)
        .then(|| "/models/".len()..path.rfind(':').unwrap_or(path.len()))
        .filter(|range| path.get(range.clone()).is_some());
    let compressed = headers.get(CONTENT_ENCODING).is_some_and(|v| v != "identity");
    let req = RequestState {
        id,
        client: client.id.clone(),
        protocol,
        operation: operation(&path),
        agent,
        class: elaina_plugin::class::UNKNOWN,
        stream: path.ends_with(":streamGenerateContent"),
        path,
        model: String::new(),
        facts: Default::default(),
        complete: false,
        body_bytes: 0,
        headers,
        models: Vec::new(),
    };
    let mut log = Log::new(app.clone(), RequestRecord::new(req, now_ms(), plugins.clone()), start);
    log.record().credentials = credentials;
    if compressed {
        return reject(log, StatusCode::UNSUPPORTED_MEDIA_TYPE, "请求体是压缩过的，网关读不了，请关掉客户端的请求压缩".into());
    }
    let upload = match Upload::new(body, Scan::new(protocol == Protocol::Gemini)) {
        Ok(upload) => upload,
        Err(unread) => return reject(log, unread.status, unread.reason),
    };
    log.upload = Some(upload.clone());

    // 长度未知的请求体收完再发，上游就总能拿到 content-length。
    let eager = upload.sized() && !plugins.needs_body();
    while !upload.complete() {
        if eager && (in_path.is_some() || upload.scan(|scan| scan.model().is_some())) {
            break;
        }
        clock.pause();
        let more = upload.more().await;
        clock.resume();
        match more {
            Ok(true) => {}
            Ok(false) => break,
            Err(unread) if unread.gone => {
                log.record().error = unread.reason;
                return Response::new(Body::empty());
            }
            Err(unread) => return reject(log, unread.status, unread.reason),
        }
    }

    let found = match &in_path {
        Some(range) => log.record().req.path.get(range.clone()).map(|name| (name.to_owned(), range.clone())),
        None => upload.scan(|scan| scan.model().cloned()),
    };
    let req = &mut log.record().req;
    req.complete = upload.complete();
    req.body_bytes = upload.size();
    upload.scan(|scan| {
        req.stream |= scan.stream();
        if req.complete {
            req.facts = scan.facts(&app.secrets);
        }
    });
    let allowed = match &found {
        Some((name, _)) => {
            req.model.clone_from(name);
            client.allows(name)
        }
        None => client.allows_all(),
    };
    if !allowed {
        let message = match found {
            Some((name, _)) => format!("这把客户端密钥不能用模型 {name}"),
            None => "这把客户端密钥只能用指定的模型，但请求里没有写模型名".to_owned(),
        };
        return reject(log, StatusCode::FORBIDDEN, message);
    }
    if let Some(reply) = plugins.request(&mut log.record().req) {
        let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = crate::server::reply(status, "application/json", reply.body);
        if let Ok(kind) = HeaderValue::from_str(&reply.content_type) {
            response.headers_mut().insert(CONTENT_TYPE, kind);
        }
        let record = log.record();
        record.status = status.as_u16();
        record.outcome = if status.is_success() { outcome::OK } else { outcome::ERROR };
        return response;
    }

    let req = &log.record().req;
    let subpath = req.path.trim_start_matches('/').contains('/') && protocol != Protocol::Chat;
    let route = match &found {
        Some(_) => snapshot.routes.find(protocol, &req.model),
        None if subpath || method != Method::POST => snapshot.routes.any(protocol),
        None => return reject(log, StatusCode::BAD_REQUEST, "请求里没有 model 字段".into()),
    };
    let Some(route) = route else {
        let message = format!("没有渠道提供模型 {}", req.model);
        return reject(log, StatusCode::NOT_FOUND, message);
    };
    let generates = generates(&req.path);
    let flow = Flow {
        engine,
        snapshot,
        route,
        upload,
        protocol,
        method,
        query,
        login,
        found,
        generates,
        log,
        clock,
        tried: Vec::with_capacity(MAX_TRIES),
        sent: 0,
        sent_at: start,
        first: None,
        unknown: false,
        renewed: false,
        waited: false,
        stripped: None,
        login_refused: false,
        empty: None,
        error: None,
        lost: None,
    };
    flow.run().await
}

/// 网关自己拒绝这个请求。
fn reject(mut log: Log, status: StatusCode, message: String) -> Response<Body> {
    log.keep_request();
    let message = log.masked(message);
    let record = log.record();
    record.status = status.as_u16();
    record.outcome = outcome::ERROR;
    record.error.clone_from(&message);
    let response = error_reply(record.req.protocol, status, &message);
    record.res_headers.clone_from(response.headers());
    response
}

static NO_HEADERS: LazyLock<HeaderMap> = LazyLock::new(HeaderMap::new);

/// 换一条新连接重放。
const REPLAY: &str = "replay";

enum Step {
    Next,
    /// 同一个候选再来一次，以及为什么。
    Same(Pick, &'static str),
    /// 不再试了，交付手上最好的结果。
    Stop,
    Deliver(Box<Answer>, u8),
    /// 网关自己的错误，或请求体本身不能用。
    Reject(StatusCode, String),
    /// 客户端走了。
    Gone,
}

/// 这一次发不出去。
enum Unsendable {
    Convert(String),
    Unread(Unread),
}

enum Held {
    Commit,
    Whole(Reply),
    /// 内容之前就报错了，正文是错误事件或错误 JSON。
    Failed(Bytes),
    Lost(Lost, String),
}

struct Flow<'a> {
    engine: &'a Arc<Engine>,
    snapshot: &'a Snapshot,
    route: &'a Route,
    upload: Arc<Upload>,
    protocol: Protocol,
    method: Method,
    query: String,
    login: Login,
    /// 客户端写的模型名，和它在正文（Gemini 是路径）里的位置。
    found: Option<(String, Range<usize>)>,
    generates: bool,
    log: Log,
    clock: Clock,
    /// 这一轮不再选的账号。
    tried: Vec<u32>,
    sent: usize,
    sent_at: Instant,
    first: Option<u32>,
    /// “结果未知”的那一次重放已经用掉。
    unknown: bool,
    renewed: bool,
    waited: bool,
    /// 剥掉加密推理后的正文，和模型名在里面的位置。
    stripped: Option<(Bytes, Option<Range<usize>>)>,
    login_refused: bool,
    /// 最近一次空回复，和最近一个真实的错误响应。
    empty: Option<Box<Answer>>,
    error: Option<Box<Answer>>,
    lost: Option<(StatusCode, String)>,
}

impl Flow<'_> {
    async fn run(mut self) -> Response<Body> {
        let mut same: Option<(Pick, &'static str)> = None;
        let mut until = 0;
        while self.sent < MAX_TRIES && Instant::now() < self.deadline() {
            let (pick, why) = match same.take() {
                Some(again) => again,
                None => match self.choose().await {
                    Ok(pick) => {
                        let why = pick.why;
                        (pick, why)
                    }
                    Err(earliest) => {
                        until = earliest;
                        break;
                    }
                },
            };
            match self.attempt(pick, why).await {
                Step::Next => {}
                Step::Same(pick, why) => same = Some((pick, why)),
                Step::Stop => break,
                Step::Deliver(answer, outcome) => return self.deliver(*answer, outcome),
                Step::Reject(status, message) => return reject(self.log, status, message),
                Step::Gone => return Response::new(Body::empty()),
            }
        }
        self.give_up(until)
    }

    fn streaming(&mut self) -> bool {
        self.log.record().req.stream || self.upload.scan(|scan| scan.stream())
    }

    fn deadline(&mut self) -> Instant {
        self.log.start + if self.streaming() { STREAM_BUDGET } else { PLAIN_BUDGET }
    }

    /// 选下一个候选。没有就返回最早的恢复时间，0 表示不知道。
    async fn choose(&mut self) -> Result<Pick, i64> {
        loop {
            let now = now_ms();
            let RequestRecord { req, skipped, .. } = self.log.record();
            match self.route.next(req, &self.tried, &self.snapshot.plugins, now, skipped) {
                Ok(pick) => {
                    if pick.account.kind != AccountKind::ClientLogin {
                        return Ok(pick);
                    }
                    match self.login_usable(&pick, now) {
                        Ok(()) => return Ok(pick),
                        Err(reason) => {
                            self.tried.push(pick.account.id);
                            self.log.record().skipped.push((pick.account.id, reason.into()));
                        }
                    }
                }
                Err(until) => {
                    let wait = until - now;
                    if self.waited || until == 0 || wait > LONGEST_WAIT_MS {
                        return Err(until);
                    }
                    // 新的一轮：刚才失败的账号也可能恢复了。
                    self.waited = true;
                    self.tried.clear();
                    self.clock.pause();
                    tokio::time::sleep(Duration::from_millis(wait.max(0) as u64)).await;
                    self.clock.resume();
                }
            }
        }
    }

    fn login_usable(&mut self, pick: &Pick, now: i64) -> Result<(), &'static str> {
        let agent = match self.protocol {
            Protocol::Messages => elaina_plugin::agent::CLAUDE_CODE,
            Protocol::Responses => elaina_plugin::agent::CODEX,
            Protocol::Chat | Protocol::Gemini => return Err("登录直通只支持 Claude Code 和 Codex"),
        };
        if pick.protocol != self.protocol || self.log.record().req.agent != agent {
            self.login_refused = true;
            return Err("不是对应的官方客户端");
        }
        let Some(login) = self.login_key() else {
            self.login_refused = true;
            return Err("客户端没有带自己的登录");
        };
        let model = pick.rename.as_deref().unwrap_or(&self.log.record().req.model).to_owned();
        match self.engine.login_cooling(login, &model, now) {
            Some(_) => Err("冷却中"),
            None => Ok(()),
        }
    }

    /// 用客户端登录的 HMAC 区分账号。
    fn login_key(&self) -> Option<u64> {
        let value = self.login.authorization.as_ref()?;
        Some(self.engine.app.secrets.fingerprint(value.as_bytes()))
    }

    async fn attempt(&mut self, pick: Pick, why: &'static str) -> Step {
        let engine = self.engine;
        let app = &engine.app;
        let plugins = &self.snapshot.plugins;
        let (account, channel) = (pick.account.clone(), pick.channel.clone());
        let target = pick.protocol;
        let is_login = account.kind == AccountKind::ClientLogin;
        let started_ms = now_ms();
        let first = *self.first.get_or_insert(account.id);
        if !self.tried.contains(&account.id) {
            self.tried.push(account.id);
        }

        let record = self.log.record();
        let seq = u8::try_from(record.tries.len() + 1).unwrap_or(u8::MAX);
        let req = &record.req;
        let model_sent = pick.rename.as_deref().unwrap_or(&req.model).to_owned();
        let (mut headers, turnstate_removed) = outgoing_headers(&req.headers, first != account.id);
        if target != self.protocol {
            translate_headers(&mut headers, target);
        }
        let attempt = AttemptState {
            req,
            seq,
            protocol: target,
            channel: channel.id,
            account: account.id,
            model: &model_sent,
        };
        let allowed = plugins.outbound(&attempt, &mut headers);
        let entry = Try {
            seq,
            channel_id: channel.id,
            account_id: account.id,
            channel: channel.name.as_str().into(),
            account: account.config().label.as_str().into(),
            price_permille: channel.price_permille,
            protocol: target,
            transport: Transport::Http,
            model_sent: model_sent.clone(),
            status: 0,
            duration_ms: 0,
            ttft_ms: None,
            rule: 0,
            why,
            body_bytes: req.body_bytes,
            req_headers: headers.clone(),
            res_headers: HeaderMap::new(),
            events: Vec::new(),
            partial: false,
            turnstate_removed,
            losses: Vec::new(),
        };
        let prefix = if is_login { engine.official(target).unwrap_or_default() } else { pick.prefix.to_string() };
        self.log.begin(pick, entry, started_ms);
        if let Err(message) = allowed {
            // 跳过这种插件会串号，所以整个请求失败（R01）。
            self.log.end(outcome::ERROR, 1);
            return Step::Reject(StatusCode::INTERNAL_SERVER_ERROR, message);
        }

        let (mut path, body, pipe) = match self.outgoing_body(target, &model_sent).await {
            Ok(prepared) => prepared,
            Err(Unsendable::Convert(message)) => {
                return self.fail(Seen { lost: Some(Lost::Convert), ..self.seen() }, None, message).await;
            }
            Err(Unsendable::Unread(unread)) => return self.unread(unread),
        };
        if target == self.protocol && !self.query.is_empty() {
            path.push('?');
            path.push_str(&self.query);
        }

        if is_login {
            self.login.apply(&mut headers);
        } else {
            match app.pool.auth(&account).await {
                Ok(auth) => auth.apply(target, &mut headers),
                Err(e) => {
                    // 号池自己记着这个账号为什么取不到凭据，这里只换人。
                    self.log.end(outcome::ERROR, 31);
                    self.lost = Some((StatusCode::BAD_GATEWAY, e.to_string()));
                    return Step::Next;
                }
            }
        }
        let own_proxy = account.config();
        let proxy = if own_proxy.proxy.is_empty() { &channel.proxy } else { &own_proxy.proxy };
        let request = upstream_uri(&format!("{prefix}{path}"), why == REPLAY, &mut headers).map(|uri| {
            let mut request = Request::new(body);
            *request.method_mut() = self.method.clone();
            *request.uri_mut() = uri;
            *request.headers_mut() = headers;
            request
        });
        self.sent += 1;
        self.sent_at = Instant::now();
        let ready = app.upstreams.client(proxy).and_then(|client| Ok((client, request?)));
        let sent = match ready {
            Err(message) => Err((Lost::Connect, message)),
            Ok((client, request)) => {
                self.clock.pause();
                let sent = self.response(client.request(request)).await;
                self.clock.resume();
                sent
            }
        };
        let response = match sent {
            Ok(response) => response,
            Err((lost, message)) => {
                // 请求体没有收全：不是上游的错，也没有完整内容可以重试。
                if let Some(unread) = self.upload.failed() {
                    return self.unread(unread);
                }
                return self.fail(Seen { lost: Some(lost), ..self.seen() }, None, message).await;
            }
        };
        engine.reused(response.extensions());
        self.receive(response, pipe).await
    }

    fn unread(&mut self, unread: Unread) -> Step {
        if unread.gone {
            self.log.record().error = unread.reason;
            return Step::Gone;
        }
        self.log.end(outcome::ERROR, 1);
        Step::Reject(unread.status, unread.reason)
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
            stripped: self.stripped.is_some(),
        }
    }

    /// 等响应头。
    async fn response(
        &mut self,
        sending: impl Future<Output = Result<Response<Incoming>, hyper_util::client::legacy::Error>>,
    ) -> Result<Response<Incoming>, (Lost, String)> {
        let mut sending = pin!(sending);
        let sent = self.sent_at;
        let soon = (sent + FIRST_EVENT).min(self.log.start + STREAM_BUDGET);
        let mut result = timeout_at(soon, &mut sending).await;
        // 是不是流式，可能要等请求体收完才知道。
        if result.is_err() && !self.streaming() {
            result = timeout_at(self.log.start + PLAIN_BUDGET, &mut sending).await;
        }
        match result {
            Ok(Ok(response)) => Ok(response),
            Err(_) => {
                let lost = if self.streaming() { Lost::FirstEvent } else { Lost::Timeout };
                Err((lost, format!("上游 {} 秒没有响应", sent.elapsed().as_secs())))
            }
            Ok(Err(e)) => {
                let mut connection = Extensions::new();
                if let Some(info) = e.connect_info() {
                    info.get_extras(&mut connection);
                }
                let lost = if e.is_connect() {
                    Lost::Connect
                } else if self.engine.reused(&connection) {
                    Lost::Reused
                } else {
                    Lost::Timeout
                };
                Err((lost, format!("上游连接失败：{}", error_chain(&e))))
            }
        }
    }

    async fn receive(&mut self, response: Response<Incoming>, pipe: Pipe) -> Step {
        let (mut head, source) = response.into_parts();
        let status = head.status.as_u16();
        let this = self.log.this();
        this.status = status;
        this.res_headers.clone_from(&head.headers);
        self.log.upstream_headers(&head.headers, false);
        for name in HOP_BY_HOP {
            head.headers.remove(name);
        }
        let mut answer = Box::new(Answer {
            head,
            ready: VecDeque::new(),
            source: Some(source),
            pipe,
            tap: None,
            sse: false,
            error: Bytes::new(),
        });
        if !answer.head.status.is_success() {
            self.clock.pause();
            read_error(&mut answer).await;
            self.clock.resume();
            self.log.keep((vec![answer.error.clone()], false));
            let (headers, body) = (answer.head.headers.clone(), answer.error.clone());
            let op = self.log.record().req.operation;
            let seen = Seen { status, headers: &headers, body: &body, op, ..self.seen() };
            let message = rules::message(&body).unwrap_or_else(|| format!("上游返回 {status}"));
            return self.fail(seen, Some(answer), message).await;
        }

        self.clock.pause();
        let held = self.hold(&mut answer).await;
        self.clock.resume();
        match held {
            Held::Commit => {
                self.log.succeed(&answer.head.headers);
                self.log.this().partial = answer.tap.is_none();
                Step::Deliver(answer, outcome::OK)
            }
            Held::Whole(Reply::Good) => {
                self.log.succeed(&answer.head.headers);
                if let Err(message) = answer.convert_body() {
                    return self.fail(Seen { lost: Some(Lost::Undecodable), ..self.seen() }, None, message).await;
                }
                self.log.this().losses = answer.take_losses();
                self.log.end(outcome::OK, 0);
                Step::Deliver(answer, outcome::OK)
            }
            Held::Whole(Reply::Unreadable) => {
                let message = "上游回了成功，但正文读不懂".to_owned();
                answer.error = answer.ready.front().map(|b| b.slice(..b.len().min(MAX_ERROR_BODY))).unwrap_or_default();
                self.fail(Seen { lost: Some(Lost::Undecodable), ..self.seen() }, Some(answer), message).await
            }
            Held::Whole(Reply::Empty) => {
                self.log.succeed(&answer.head.headers);
                let ended = if answer.sse { answer.convert_end() } else { answer.convert_body() };
                if let Some(tap) = answer.tap.take() {
                    self.log.keep(tap.into_events());
                }
                answer.source = None;
                let Some((refused, _)) = self.log.end(outcome::EMPTY, 0) else { return Step::Gone };
                if let Err(message) = ended {
                    self.lost = Some((StatusCode::BAD_GATEWAY, message));
                    return Step::Stop;
                }
                if refused {
                    self.log.this().rule = classify(&Seen { lost: Some(Lost::Empty), ..self.seen() }).rule;
                    self.empty = Some(answer);
                    return Step::Next;
                }
                Step::Deliver(answer, outcome::EMPTY)
            }
            Held::Failed(error) => {
                if let Some(tap) = answer.tap.take() {
                    self.log.keep(tap.into_events());
                }
                answer.source = None;
                answer.error = error.clone();
                let headers = answer.head.headers.clone();
                let op = self.log.record().req.operation;
                let status = rules::normalize(&error);
                let message = rules::message(&error).unwrap_or_else(|| "上游在流里报错".to_owned());
                self.fail(Seen { status, headers: &headers, body: &error, op, ..self.seen() }, Some(answer), message).await
            }
            Held::Lost(lost, message) => {
                if let Some(tap) = answer.tap.take() {
                    self.log.keep(tap.into_events());
                }
                self.fail(Seen { lost: Some(lost), ..self.seen() }, None, message).await
            }
        }
    }

    /// 扣住响应，直到能判定提交还是换人。
    async fn hold(&mut self, answer: &mut Answer) -> Held {
        let header = |name: HeaderName| answer.head.headers.get(name).map(HeaderValue::as_bytes);
        if header(CONTENT_ENCODING).is_some_and(|v| v != b"identity") {
            // 压缩过的读不懂，用量也就记不到。
            return match answer.pipe {
                Pipe::Direct => Held::Commit,
                Pipe::Convert(_) => Held::Lost(Lost::Undecodable, "上游返回了压缩过的内容，转换不了".into()),
            };
        }
        let target = self.log.this().protocol;
        if header(CONTENT_TYPE).is_some_and(|v| v.starts_with(b"text/event-stream")) {
            self.open_stream(answer, target);
        }
        let mut heard = None;
        let mut total = 0;
        loop {
            let sse = answer.sse;
            let deadline = self.log.start + if sse { STREAM_BUDGET } else { PLAIN_BUDGET };
            let patience = match heard {
                _ if !sse => deadline,
                None => self.sent_at + FIRST_EVENT,
                Some(last) => last + IDLE,
            };
            let Some(source) = &mut answer.source else { return self.judge(answer) };
            let frame = match timeout_at(patience.min(deadline), source.frame()).await {
                Ok(frame) => frame,
                Err(_) if sse && heard.is_some() && Instant::now() >= deadline => return Held::Commit,
                Err(_) if sse && heard.is_none() => {
                    return Held::Lost(Lost::FirstEvent, "上游一直没有发出首个事件".into());
                }
                Err(_) => return Held::Lost(Lost::Timeout, "上游说到一半没了动静".into()),
            };
            let chunk = match frame {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(chunk) => chunk,
                    Err(_) => continue,
                },
                Some(Err(e)) => {
                    let lost = if sse && heard.is_some() { Lost::Preamble } else { Lost::Timeout };
                    return Held::Lost(lost, format!("上游流中断：{e}"));
                }
                None if sse => {
                    let tap = answer.tap.as_ref();
                    if tap.is_some_and(Tap::finished) {
                        return Held::Whole(Reply::Empty);
                    }
                    let lost = if heard.is_some() { Lost::Preamble } else { Lost::Timeout };
                    return Held::Lost(lost, "上游没有给出内容就关了流".into());
                }
                None => {
                    answer.source = None;
                    continue;
                }
            };
            self.log.first_byte(false);
            total += chunk.len();
            if heard.is_none() && !sse && self.streaming() {
                // 有的中转不写 content-type。
                if [&b"data:"[..], b"event:", b":"].iter().any(|p| chunk.starts_with(p)) {
                    self.open_stream(answer, target);
                } else if target == Protocol::Gemini && matches!(answer.pipe, Pipe::Direct) {
                    // 没带 alt=sse 的 Gemini 流是一个慢慢长大的 JSON 数组，不能等它收完。
                    answer.ready.push_back(chunk);
                    return Held::Commit;
                }
            }
            heard = Some(Instant::now());
            if !answer.sse {
                answer.ready.push_back(chunk);
                if total > MAX_WHOLE {
                    return match answer.pipe {
                        Pipe::Direct => Held::Commit,
                        Pipe::Convert(_) => Held::Lost(Lost::Undecodable, "上游的回复太大，转换不了".into()),
                    };
                }
                continue;
            }
            if let Err(message) = answer.feed(chunk) {
                return Held::Lost(Lost::Undecodable, message);
            }
            let Some(tap) = &mut answer.tap else { continue };
            if let Some(headers) = tap.take_headers() {
                self.log.upstream_headers(&headers, true);
            }
            match tap.gate() {
                Gate::Hold => {}
                Gate::Commit => {
                    self.log.first_byte(true);
                    return Held::Commit;
                }
                Gate::Empty => return Held::Whole(Reply::Empty),
                Gate::Failed => return Held::Failed(tap.failed().cloned().unwrap_or_default()),
            }
        }
    }

    fn open_stream(&mut self, answer: &mut Answer, protocol: Protocol) {
        answer.sse = true;
        answer.tap = Some(Tap::new(protocol));
        self.log.this().transport = Transport::Sse;
    }

    /// 非流式正文收完了。
    fn judge(&mut self, answer: &mut Answer) -> Held {
        let (events, partial) = tap::keep_body(&mut answer.ready);
        let body = events.first().cloned().unwrap_or_default();
        self.log.keep((events, partial));
        if !self.generates || partial {
            return Held::Whole(Reply::Good);
        }
        match tap::judge_body(self.log.this().protocol, &body) {
            Reply::Failed => Held::Failed(body),
            reply => Held::Whole(reply),
        }
    }

    /// 这次尝试没有成。定下编号、冷却和下一步。
    async fn fail(&mut self, seen: Seen<'_>, answer: Option<Box<Answer>>, message: String) -> Step {
        let mut decision = classify(&seen);
        if decision.next == Next::RefreshOnce
            && let Some(account) = self.log.account()
        {
            self.renewed = true;
            self.clock.pause();
            let renewed = self.engine.app.pool.renew(&account, account.version).await;
            self.clock.resume();
            if renewed.is_err() {
                // 为什么刷新不了，号池记在账号状态里。
                decision = classify(&Seen { renewed: true, ..seen });
            }
        }
        if self.log.kind() == AccountKind::ClientLogin
            && let Some(login) = self.login_key()
        {
            self.engine.cool_login(login, &self.log.this().model_sent, &decision);
        }
        self.log.punish(&decision);
        let Some((_, pick)) = self.log.end(outcome::ERROR, decision.rule) else { return Step::Gone };
        if decision.next == Next::StripOnce {
            match self.strip().await {
                Ok(true) => {}
                Ok(false) => decision.next = Next::Stop,
                Err(unread) => return self.unread(unread),
            }
        }
        match answer {
            Some(answer) if decision.next == Next::Stop => return Step::Deliver(answer, outcome::ERROR),
            Some(answer) => self.error = Some(answer),
            None => {
                let status = match seen.lost {
                    Some(Lost::Convert) => StatusCode::BAD_REQUEST,
                    Some(Lost::FirstEvent | Lost::Timeout) => StatusCode::GATEWAY_TIMEOUT,
                    _ => StatusCode::BAD_GATEWAY,
                };
                self.lost = Some((status, message));
            }
        }
        match decision.next {
            Next::Stop => Step::Stop,
            Next::SameOnce | Next::UnknownOnce if self.unknown => Step::Stop,
            Next::Candidate => Step::Next,
            Next::Route | Next::Endpoint => {
                self.exclude(&pick);
                Step::Next
            }
            Next::RefreshOnce => Step::Same(self.renewed_pick(pick), "refresh"),
            Next::StripOnce => Step::Same(pick, "strip"),
            Next::SameOnce => {
                self.unknown = true;
                Step::Same(pick, REPLAY)
            }
            Next::UnknownOnce => {
                self.unknown = true;
                self.exclude(&pick);
                Step::Next
            }
        }
    }

    /// 刷新之后账号对象可能换了一个。
    fn renewed_pick(&self, mut pick: Pick) -> Pick {
        if let Some(account) = self.engine.app.pool.get(pick.account.id) {
            pick.account = account;
        }
        pick
    }

    /// 这个地址上的账号这一轮都不再选。
    fn exclude(&mut self, pick: &Pick) {
        for account in &pick.channel.accounts {
            if !self.tried.contains(&account.id) {
                self.tried.push(account.id);
            }
        }
    }

    /// 收完整个请求体。
    async fn whole(&mut self) -> Result<Bytes, Unread> {
        self.clock.pause();
        let whole = self.upload.whole().await;
        self.clock.resume();
        whole
    }

    /// 剥掉加密推理。返回 false 表示没有可剥的。
    async fn strip(&mut self) -> Result<bool, Unread> {
        let body = self.whole().await?;
        let Some(body) = scan::without_encrypted_reasoning(&body) else { return Ok(false) };
        let mut scan = Scan::new(false);
        // 原来的正文已经扫过一遍，去掉几个条目不会带来新的错误；万一有，就当作没剥成。
        if scan.feed(&body).is_err() {
            return Ok(false);
        }
        self.stripped = Some((body.into(), scan.model().map(|(_, range)| range.clone())));
        Ok(true)
    }

    /// 发给上游的路径、正文，以及响应怎么变回来。
    async fn outgoing_body(
        &mut self,
        target: Protocol,
        model: &str,
    ) -> Result<(String, SendBody, Pipe), Unsendable> {
        let plugins = &self.snapshot.plugins;
        let op = self.log.record().req.operation;
        let converter = plugins.converter(self.protocol, target);
        if target != self.protocol && (converter.is_none() || op != operation::GENERATE || !self.generates) {
            return Err(Unsendable::Convert("没有插件能把这个请求转成渠道的协议".into()));
        }
        if let Some(converter) = converter
            && self.generates
        {
            let whole = match &self.stripped {
                Some((body, _)) => body.clone(),
                None => self.whole().await.map_err(Unsendable::Unread)?,
            };
            // 同协议只有带着我们自己的签名标记时才需要清洗。
            if target != self.protocol || memmem::find(&whole, b"elaina:").is_some() {
                let stream = self.streaming();
                let req = &self.log.record().req;
                let opening = Opening { from: self.protocol, to: target, stream, req, quirks: "{}", model, body: &whole };
                let (body, conversion) = converter.open(&opening).map_err(Unsendable::Convert)?;
                let path = if target == self.protocol { req.path.clone() } else { native_path(target, model, stream) };
                return Ok((path, body.into(), Pipe::Convert(Box::new(Convert::new(conversion)))));
            }
        }
        let mut path = self.log.record().req.path.clone();
        let renamed = self.found.as_ref().filter(|(name, _)| name != model);
        if self.protocol == Protocol::Gemini {
            if let Some((_, range)) = renamed {
                path.replace_range(range.clone(), model);
            }
            return Ok((path, self.upload.attempt(None), Pipe::Direct));
        }
        let name = renamed.map(|_| escaped(model));
        let body = match &self.stripped {
            Some((body, range)) => {
                SendBody::new(vec![body.clone()], body.len() as u64, range.as_ref().zip(name))
            }
            None => self.upload.attempt(renamed.map(|(_, range)| range).zip(name)),
        };
        Ok((path, body, Pipe::Direct))
    }

    /// 候选用完，或者不该再试。
    fn give_up(mut self, until: i64) -> Response<Body> {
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
            }
            return self.deliver(*answer, outcome::ERROR);
        }
        if let Some((status, message)) = self.lost.take() {
            return reject(self.log, status, message);
        }
        if self.login_refused && until == 0 {
            return reject(self.log, StatusCode::UNAUTHORIZED, "这个渠道需要客户端自己登录".into());
        }
        let status = if self.limited() { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::SERVICE_UNAVAILABLE };
        let message = match until - now {
            wait @ 1.. => format!("能用的账号都在冷却，最早 {} 秒后恢复", (wait + 999) / 1000),
            _ => "没有可用的账号".to_owned(),
        };
        let mut response = reject(self.log, status, message);
        if let Some(after) = retry_after {
            response.headers_mut().insert(RETRY_AFTER, after);
        }
        response
    }

    /// 跳过的账号是不是都因为限流或额度在冷却。
    fn limited(&mut self) -> bool {
        let pool = &self.engine.app.pool;
        let skipped = &self.log.record().skipped;
        !skipped.is_empty()
            && skipped.iter().all(|(id, _)| {
                let views = pool.get(*id).map(|account| pool.views(account.channel)).unwrap_or_default();
                let status = views.into_iter().find(|v| v.id == *id).map(|v| v.status);
                matches!(status, Some(AccountStatus::Cooling { rule: 20..=23, .. } | AccountStatus::Full))
            })
    }

    /// 把一个响应交给客户端。之后不再换上游。
    fn deliver(mut self, mut answer: Answer, outcome: u8) -> Response<Body> {
        let failed = outcome == outcome::ERROR;
        if failed {
            self.log.keep_request();
        }
        self.upload.release();
        if failed && matches!(answer.pipe, Pipe::Convert(_)) {
            // 上游的错误是另一种协议的形状，客户端读不懂，换成它自己的。
            let status = match answer.head.status.is_success() {
                true => StatusCode::from_u16(rules::normalize(&answer.error)).unwrap_or(StatusCode::BAD_GATEWAY),
                false => answer.head.status,
            };
            let message = rules::message(&answer.error).unwrap_or_else(|| format!("上游返回 {}", status.as_u16()));
            self.log.record().error_body = answer.error;
            let mut response = reject(self.log, status, message);
            if let Some(after) = answer.head.headers.remove(RETRY_AFTER) {
                response.headers_mut().insert(RETRY_AFTER, after);
            }
            return response;
        }
        let headers = &mut answer.head.headers;
        if let Pipe::Convert(_) = &answer.pipe {
            headers.remove(CONTENT_LENGTH);
            let kind = if answer.sse { "text/event-stream" } else { "application/json" };
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(kind));
        } else if answer.sse || answer.source.is_none() {
            // 收完的由正文自己报长度。流可能要在末尾补一个错误事件，不能写死长度。
            headers.remove(CONTENT_LENGTH);
        }
        self.clock.pause();
        let record = self.log.record();
        record.res_headers.clone_from(headers);
        record.status = answer.head.status.as_u16();
        record.req.stream |= answer.sse;
        record.gw_us = u32::try_from(self.clock.spent.as_micros()).unwrap_or(u32::MAX);
        if failed || outcome == outcome::EMPTY || answer.source.is_none() {
            record.outcome = outcome;
        }
        if failed {
            record.error_body = answer.error.clone();
        }
        let head = std::mem::replace(&mut answer.head, Response::new(()).into_parts().0);
        Response::from_parts(head, Body::Proxied(Box::new(Relay::new(self.log, answer))))
    }
}

/// 读错误正文的开头。读不完的留给客户端接着收。
async fn read_error(answer: &mut Answer) {
    let until = Instant::now() + ERROR_BODY_WAIT;
    let mut text = Vec::new();
    while text.len() < MAX_ERROR_BODY
        && let Some(source) = &mut answer.source
    {
        match timeout_at(until, source.frame()).await {
            Ok(Some(Ok(frame))) => {
                if let Ok(chunk) = frame.into_data() {
                    text.extend_from_slice(&chunk[..chunk.len().min(MAX_ERROR_BODY - text.len())]);
                    answer.ready.push_back(chunk);
                }
            }
            // 正文断在半路：状态码已经有了，照样判定，把收到的部分交出去。
            Ok(Some(Err(_)) | None) => answer.source = None,
            Err(_) => break,
        }
    }
    answer.error = text.into();
}

/// `fresh` 表示不用连接池里的旧连接。端口前补一个 0，地址不变，但连接池当它是另一个地址。
fn upstream_uri(url: &str, fresh: bool, headers: &mut HeaderMap) -> Result<Uri, String> {
    let invalid = |e: hyper::http::uri::InvalidUri| format!("上游地址无效：{e}");
    let uri: Uri = url.parse().map_err(invalid)?;
    let Some(authority) = uri.authority().filter(|_| fresh) else { return Ok(uri) };
    let host = HeaderValue::from_str(authority.as_str()).map_err(|e| format!("上游地址无效：{e}"))?;
    headers.insert(HOST, host);
    headers.insert(CONNECTION, HeaderValue::from_static("close"));
    let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("http") { 80 } else { 443 });
    let renamed = format!("{}:0{port}", authority.host());
    url.replacen(authority.as_str(), &renamed, 1).parse().map_err(invalid)
}

/// 从客户端的头得到发给上游的头，还没有凭据。`moved` 表示这个请求已经换过账号。
/// 返回值第二项表示删掉了别的账号的会话状态。
fn outgoing_headers(client: &HeaderMap, moved: bool) -> (HeaderMap, bool) {
    let listed: Vec<&str> = client
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    let mut out = HeaderMap::with_capacity(client.len() + 3);
    let mut removed = false;
    for (name, value) in client {
        let n = name.as_str();
        if HOP_BY_HOP.contains(&n) || NOT_FORWARDED.contains(&n) || listed.iter().any(|l| l.eq_ignore_ascii_case(n)) {
            continue;
        }
        if moved && n == TURN_STATE {
            removed = true;
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    out.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    (out, removed)
}

/// 换协议时，只留下和协议无关的头。
fn translate_headers(headers: &mut HeaderMap, target: Protocol) {
    let native = |name: &&HeaderName| NATIVE_PREFIXES.iter().any(|p| name.as_str().starts_with(p));
    let names: Vec<HeaderName> = headers.keys().filter(native).cloned().collect();
    for name in names {
        headers.remove(name);
    }
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if target == Protocol::Messages {
        headers.insert(HeaderName::from_static("anthropic-version"), HeaderValue::from_static("2023-06-01"));
    }
}

fn native_path(protocol: Protocol, model: &str, stream: bool) -> String {
    match protocol {
        Protocol::Chat => "/chat/completions".into(),
        Protocol::Responses => "/responses".into(),
        Protocol::Messages => "/messages".into(),
        Protocol::Gemini if stream => format!("/models/{model}:streamGenerateContent?alt=sse"),
        Protocol::Gemini => format!("/models/{model}:generateContent"),
    }
}

fn error_chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        text.push('：');
        text.push_str(&s.to_string());
        source = s.source();
    }
    text
}

/// 把模型名写成 JSON 字符串的内容（不含引号）。
fn escaped(name: &str) -> Bytes {
    let quoted = Bytes::from(serde_json::Value::from(name).to_string());
    quoted.slice(1..quoted.len() - 1)
}
