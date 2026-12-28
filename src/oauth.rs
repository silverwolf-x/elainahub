//! 官方账号的登录、刷新和用量接口。规则见 docs/plans/04-login-import.md 和 05-token-refresh.md。
//! 都不在请求路径上。令牌接口的正文从不写进错误信息，只留状态码和已知的错误代码。
use std::borrow::Cow;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::Poll;
use std::time::Duration;

use aws_lc_rs::digest::{SHA256, digest};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER, USER_AGENT};
use hyper::{Method, Request, Uri};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

use crate::accounts::quota;
use crate::config::random_hex;
use crate::now_ms;
use crate::types::{AccountKind, Cause, LoginStatus, OAuthTokens, Protocol, QuotaWindow, ResetCredits, Secret};
use crate::upstream::{HttpClient, Upstreams, explain};

/// 把官方地址全部指到本机的假服务器，只给测试用。只认 `http://127.0.0.1:端口`，
/// 写成别的就谁也连不上，所以令牌不可能因为它发到别的机器。
const TEST_SWITCH: &str = "ELAINAHUB_TEST_ENDPOINT";
const AGENT: &str = concat!("elainahub/", env!("CARGO_PKG_VERSION"));
const LOGIN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REPLY: usize = 1024 * 1024;
/// 浏览器请求的头不会有这么大。
const MAX_HEAD: usize = 16 * 1024;
/// 除了这几个，查询参数里的字符都转义。
const PLAIN: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

struct Vendor {
    authorize: String,
    token: String,
    usage: String,
    /// 推理接口的完整前缀。写死，配置改不了。
    api: Arc<str>,
}

/// 两家官方服务的地址。
pub(crate) struct Endpoints {
    codex: Vendor,
    claude: Vendor,
    /// 测试开关打开时，假服务器的地址。写错时是一个谁也连不上的地址。
    base: Option<String>,
    /// 测试开关打开了。
    pub local: bool,
    /// 测试开关写错了。
    pub broken: bool,
}

pub(crate) fn endpoints() -> &'static Endpoints {
    static ENDPOINTS: OnceLock<Endpoints> = OnceLock::new();
    ENDPOINTS.get_or_init(|| {
        let vendor = |authorize: &str, token: &str, usage: &str, api: &str| Vendor {
            authorize: authorize.into(),
            token: token.into(),
            usage: usage.into(),
            api: api.into(),
        };
        let Some(base) = std::env::var_os(TEST_SWITCH) else {
            return Endpoints {
                codex: vendor(
                    "https://auth.openai.com/oauth/authorize",
                    "https://auth.openai.com/oauth/token",
                    "https://chatgpt.com/backend-api/wham/usage",
                    "https://chatgpt.com/backend-api/codex",
                ),
                claude: vendor(
                    "https://claude.ai/oauth/authorize",
                    "https://platform.claude.com/v1/oauth/token",
                    "https://api.anthropic.com/api/oauth/usage",
                    "https://api.anthropic.com/v1",
                ),
                base: None,
                local: false,
                broken: false,
            };
        };
        let base = base.to_string_lossy().into_owned();
        let port = base.strip_prefix("http://127.0.0.1:").and_then(|port| port.parse::<u16>().ok());
        let base = if port.is_some() { base } else { "http://invalid.invalid".to_owned() };
        let at = |name: &str| {
            vendor(
                &format!("{base}/{name}/authorize"),
                &format!("{base}/{name}/token"),
                &format!("{base}/{name}/usage"),
                &format!("{base}/{name}/v1"),
            )
        };
        let (codex, claude) = (at("codex"), at("claude"));
        Endpoints { codex, claude, local: port.is_some(), broken: port.is_none(), base: Some(base) }
    })
}

/// 插件清单里的下载地址。测试开关打开时换成假服务器上的同一个路径。
pub(crate) fn download_url(url: &str) -> Cow<'_, str> {
    let path = || url.parse::<Uri>().ok().map(|uri| uri.path().to_owned()).unwrap_or_default();
    endpoints().base.as_ref().map_or(Cow::Borrowed(url), |base| Cow::Owned(base.clone() + &path()))
}

/// 是不是官方服务的主机，协议和端口也要对得上。换新连接重放时端口写成 `0443`，所以按数字比。
pub(crate) fn is_official(uri: &Uri) -> bool {
    fn origin(uri: &Uri) -> Option<(&str, &str, u16)> {
        let scheme = uri.scheme_str()?;
        Some((scheme, uri.host()?, uri.port_u16().unwrap_or(if scheme == "http" { 80 } else { 443 })))
    }
    let Some(asked) = origin(uri) else { return false };
    let Endpoints { codex, claude, .. } = endpoints();
    let known = [codex, claude].into_iter().flat_map(|v| [&*v.token, &*v.usage, &*v.api]);
    known.filter_map(|url| url.parse::<Uri>().ok()).any(|known| origin(&known) == Some(asked))
}

/// 登录账号固定走的官方地址。这种账号接不了这个协议时是 `None`。
pub(crate) fn official(kind: AccountKind, protocol: Protocol) -> Option<Arc<str>> {
    let vendors = endpoints();
    match (kind, protocol) {
        (AccountKind::Codex | AccountKind::ClientLogin, Protocol::Responses) => Some(vendors.codex.api.clone()),
        (AccountKind::Claude | AccountKind::ClientLogin, Protocol::Messages) => Some(vendors.claude.api.clone()),
        _ => None,
    }
}

/// 一家的登录参数。
struct Login {
    client: &'static str,
    redirect: &'static str,
    port: u16,
    path: &'static str,
    scope: &'static str,
    refresh_scope: &'static str,
    extra: &'static [(&'static str, &'static str)],
}

static CODEX: Login = Login {
    client: "app_EMoamEEZ73f0CkXaXp7hrann",
    redirect: "http://localhost:1455/auth/callback",
    port: 1455,
    path: "/auth/callback",
    scope: "openid profile email offline_access",
    refresh_scope: "openid profile email",
    extra: &[("id_token_add_organizations", "true"), ("codex_cli_simplified_flow", "true")],
};
static CLAUDE: Login = Login {
    client: "9d1c250a-e61b-44d9-88ed-5944d1962f5e",
    redirect: "http://localhost:54545/callback",
    port: 54545,
    path: "/callback",
    scope: "org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload",
    refresh_scope: "user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload",
    extra: &[("code", "true")],
};

fn login(kind: AccountKind) -> Option<(&'static Login, &'static Vendor)> {
    match kind {
        AccountKind::Codex => Some((&CODEX, &endpoints().codex)),
        AccountKind::Claude => Some((&CLAUDE, &endpoints().claude)),
        _ => None,
    }
}

fn query(pairs: &[(&str, &str)]) -> String {
    let pairs = pairs.iter().map(|(name, value)| format!("{name}={}", utf8_percent_encode(value, PLAIN)));
    pairs.collect::<Vec<_>>().join("&")
}

/// 从查询串里取一个参数并解码。
fn param(query: &str, name: &str) -> Option<String> {
    let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
    let (_, value) = pairs.find(|(found, _)| *found == name)?;
    let value = value.replace('+', " ");
    percent_decode_str(&value).decode_utf8().ok().map(|text| text.into_owned())
}

/// 令牌的摘要，能认出是不是同一个，还原不了。
pub(crate) fn origin(refresh: &str) -> String {
    URL_SAFE_NO_PAD.encode(&digest(&SHA256, refresh.as_bytes()).as_ref()[..12])
}

/// 是不是同一个官方账号。读不到编号时只能看刷新令牌。
pub(crate) fn same_account(a: &OAuthTokens, b: &OAuthTokens) -> bool {
    let known = !a.subject.is_empty() && a.subject == b.subject;
    let mail = a.email.is_empty() || b.email.is_empty() || a.email.eq_ignore_ascii_case(&b.email);
    (known && mail)
        || (!a.refresh.is_empty() && a.refresh == b.refresh)
        || (!a.origin.is_empty() && a.origin == b.origin)
}

/// 令牌的载荷。只解码不验签：它来自刚完成的 TLS 连接，或者用户自己给的文件。
fn claims(token: &str) -> Value {
    let payload = token.split('.').nth(1).unwrap_or_default().trim_end_matches('=');
    URL_SAFE_NO_PAD.decode(payload).ok().and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or(Value::Null)
}

/// 用 id_token（没有就用访问令牌）补上 ChatGPT 账号的身份和到期时间。
pub(crate) fn fill_codex(tokens: &mut OAuthTokens, id_token: &str) {
    let access = claims(&tokens.access);
    let id = claims(id_token);
    let text = |pointer: &str| [&id, &access].iter().find_map(|c| c.pointer(pointer)?.as_str().map(str::to_owned));
    let fill = |slot: &mut String, found: Option<String>| {
        if let Some(found) = found.filter(|found| !found.is_empty()) {
            *slot = found;
        }
    };
    fill(&mut tokens.email, text("/email").or_else(|| text("/https:~1~1api.openai.com~1profile/email")));
    fill(&mut tokens.subject, text("/https:~1~1api.openai.com~1auth/chatgpt_account_id"));
    fill(&mut tokens.plan, text("/https:~1~1api.openai.com~1auth/chatgpt_plan_type"));
    if tokens.expires_at_ms == 0 {
        tokens.expires_at_ms = access["exp"].as_i64().and_then(quota::reset_ms).unwrap_or(0);
    }
}

/// 令牌接口的成功响应。没给的字段沿用旧的。
fn tokens(kind: AccountKind, body: &Value, old: Option<&OAuthTokens>) -> Option<OAuthTokens> {
    let text = |pointer: &str| body.pointer(pointer).and_then(Value::as_str).filter(|t| !t.is_empty());
    let or = |found: Option<&str>, kept: Option<&String>| match (found, kept) {
        (Some(found), _) => found.to_owned(),
        (None, kept) => kept.cloned().unwrap_or_default(),
    };
    let refresh = or(text("/refresh_token"), old.map(|t| &t.refresh));
    if refresh.is_empty() {
        return None;
    }
    let mut tokens = OAuthTokens {
        access: text("/access_token")?.to_owned(),
        expires_at_ms: body["expires_in"].as_i64().map_or(0, |seconds| now_ms() + seconds * 1000),
        subject: or(text("/account/uuid"), old.map(|t| &t.subject)),
        email: or(text("/account/email_address"), old.map(|t| &t.email)),
        plan: or(text("/organization/organization_type"), old.map(|t| &t.plan)),
        origin: old.map_or_else(|| origin(&refresh), |old| old.origin.clone()),
        refresh,
    };
    if kind == AccountKind::Codex {
        fill_codex(&mut tokens, text("/id_token").unwrap_or_default());
    }
    Some(tokens)
}

struct Reply {
    status: u16,
    headers: HeaderMap,
    body: Bytes,
}

enum Unanswered {
    /// 确定没有发出去。
    NotSent(String),
    /// 可能已经送达。
    Lost(String),
}

impl Unanswered {
    fn text(self) -> String {
        match self {
            Unanswered::NotSent(why) | Unanswered::Lost(why) => why,
        }
    }
}

async fn call(
    client: &HttpClient,
    method: Method,
    url: &str,
    headers: HeaderMap,
    body: String,
) -> Result<Reply, Unanswered> {
    let mut request = Request::new(Bytes::from(body).into());
    *request.method_mut() = method;
    *request.uri_mut() = url.parse().map_err(|_| Unanswered::NotSent("地址不对".into()))?;
    *request.headers_mut() = headers;
    request.headers_mut().insert(USER_AGENT, HeaderValue::from_static(AGENT));
    let exchange = async {
        let response = client.request(request).await.map_err(|e| {
            let why = explain(&e);
            if e.is_connect() { Unanswered::NotSent(why) } else { Unanswered::Lost(why) }
        })?;
        let (head, body) = response.into_parts();
        let body = Limited::new(body, MAX_REPLY).collect().await;
        let body = body.map_err(|e| Unanswered::Lost(format!("读取响应失败，{}", explain(&*e))))?.to_bytes();
        Ok(Reply { status: head.status.as_u16(), headers: head.headers, body })
    };
    match tokio::time::timeout(CALL_TIMEOUT, exchange).await {
        Ok(done) => done,
        Err(_) => Err(Unanswered::Lost(format!("{} 秒没有回复", CALL_TIMEOUT.as_secs()))),
    }
}

/// 两家的令牌接口：Codex 用表单，Claude 用 JSON。
async fn call_token(
    client: &HttpClient,
    kind: AccountKind,
    url: &str,
    fields: &[(&str, &str)],
) -> Result<Reply, Unanswered> {
    let (content_type, body) = if kind == AccountKind::Codex {
        ("application/x-www-form-urlencoded", query(fields))
    } else {
        let fields = fields.iter().map(|(name, value)| ((*name).to_owned(), Value::from(*value)));
        ("application/json", Value::Object(fields.collect()).to_string())
    };
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    call(client, Method::POST, url, headers, body).await
}

/// 只留短的、像代码的，别的可能含有不该显示的内容。
fn plain_code(code: &str) -> &str {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    if code.len() <= 64 && code.chars().all(plain) { code } else { "" }
}

fn error_code(body: &[u8]) -> String {
    let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let found = ["/error/code", "/error/type", "/error", "/code"].iter().find_map(|p| body.pointer(p)?.as_str());
    plain_code(found.unwrap_or_default()).to_owned()
}

fn describe(status: u16, code: &str) -> String {
    if code.is_empty() { format!("HTTP {status}") } else { format!("HTTP {status} {code}") }
}

pub(crate) enum RefreshError {
    /// 刷新令牌作废了。
    Login(Cause, String),
    /// 账号被限制或停用。
    Restricted(String),
    /// 旧令牌还有效，过一会儿再试。第二项是上游要求等多久，毫秒。
    Later(String, Option<i64>),
    /// 发出去了却没有收到回复，旧令牌可能已经作废。
    Lost(String),
}

pub(crate) async fn refresh(
    client: &HttpClient,
    kind: AccountKind,
    old: &OAuthTokens,
) -> Result<OAuthTokens, RefreshError> {
    const DEAD: [&str; 7] = [
        "invalid_grant",
        "refresh_token_reused",
        "refresh_token_expired",
        "refresh_token_invalidated",
        "token_revoked",
        "token_expired",
        "invalid_refresh_token",
    ];
    const HELD: [&str; 6] = [
        "account_on_hold",
        "account_disabled",
        "account_suspended",
        "organization_disabled",
        "account_deactivated",
        "account has been deactivated",
    ];
    let Some((login, vendor)) = login(kind) else {
        return Err(RefreshError::Later("这种账号没有可以刷新的令牌".into(), None));
    };
    if old.refresh.is_empty() {
        return Err(RefreshError::Login(
            Cause::Expired,
            "长期令牌失效了，没法刷新。请重新运行 claude setup-token，再粘贴新令牌".into(),
        ));
    }
    let fields = [
        ("client_id", login.client),
        ("grant_type", "refresh_token"),
        ("refresh_token", old.refresh.as_str()),
        ("scope", login.refresh_scope),
    ];
    let reply = match call_token(client, kind, &vendor.token, &fields).await {
        Ok(reply) => reply,
        Err(Unanswered::NotSent(why)) => return Err(RefreshError::Later(why, None)),
        Err(Unanswered::Lost(why)) => return Err(RefreshError::Lost(why)),
    };
    if (200..300).contains(&reply.status) {
        let body = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
        return tokens(kind, &body, Some(old)).ok_or_else(|| RefreshError::Lost("令牌接口的回复读不懂".into()));
    }
    let code = error_code(&reply.body);
    let why = describe(reply.status, &code);
    if HELD.iter().any(|mark| memchr::memmem::find(&reply.body, mark.as_bytes()).is_some()) {
        return Err(RefreshError::Restricted(why));
    }
    if (400..500).contains(&reply.status) && DEAD.contains(&code.as_str()) {
        let (cause, why) = match code.as_str() {
            "refresh_token_reused" => (Cause::Reused, format!("另一个程序用过这个刷新令牌（比如 codex CLI）。{why}")),
            "refresh_token_expired" | "token_expired" => (Cause::Expired, why),
            _ => (Cause::Revoked, why),
        };
        return Err(RefreshError::Login(cause, why));
    }
    let after = reply.headers.get(RETRY_AFTER).and_then(|v| v.to_str().ok()?.trim().parse::<u32>().ok());
    Err(RefreshError::Later(why, after.map(|seconds| i64::from(seconds) * 1000)))
}

/// 查用量。`headers` 里已经有凭据。失败时给出状态码（0 表示没有回复）和原因。
pub(crate) async fn usage(
    client: &HttpClient,
    kind: AccountKind,
    headers: HeaderMap,
) -> Result<Vec<QuotaWindow>, (u16, String)> {
    let Some((_, vendor)) = login(kind) else { return Err((0, "这种账号没有用量接口".into())) };
    let reply = call(client, Method::GET, &vendor.usage, headers, String::new()).await.map_err(|e| (0, e.text()))?;
    if reply.status != 200 {
        return Err((reply.status, format!("用量接口返回 {}", describe(reply.status, &error_code(&reply.body)))));
    }
    let body: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    let windows = if kind == AccountKind::Codex { codex_windows(&body) } else { claude_windows(&body) };
    if windows.is_empty() { Err((200, "用量接口的回复里没有认识的额度".into())) } else { Ok(windows) }
}

/// Codex 账号接口和用量接口在同一处：`…/wham/usage` 旁边。路径和字段照 codex-proxy-rs。
fn beside_usage(tail: &str) -> String {
    let usage = &endpoints().codex.usage;
    format!("{}/{tail}", usage.strip_suffix("/usage").unwrap_or(usage))
}

async fn get_json(client: &HttpClient, url: &str, headers: HeaderMap) -> Result<Value, String> {
    let reply = call(client, Method::GET, url, headers, String::new()).await.map_err(|e| e.text())?;
    if reply.status != 200 {
        return Err(describe(reply.status, &error_code(&reply.body)));
    }
    serde_json::from_slice(&reply.body).map_err(|e| format!("回复看不懂：{e}"))
}

/// 订阅到期时间，只用来显示。`Ok(None)` 是上游说没有。
pub(crate) async fn subscription(client: &HttpClient, headers: HeaderMap, account: &str) -> Result<Option<i64>, String> {
    let usage = &endpoints().codex.usage;
    let base = usage.strip_suffix("/wham/usage").or_else(|| usage.strip_suffix("/usage"));
    let base = base.ok_or("用量接口地址不对")?;
    let url = format!("{base}/subscriptions?account_id={}", utf8_percent_encode(account, PLAIN));
    let body = get_json(client, &url, headers).await?;
    let until = body["active_until"].as_str();
    until.map(|text| crate::rules::date_ms(text).ok_or_else(|| "到期时间看不懂".to_owned())).transpose()
}

pub(crate) async fn reset_credits(client: &HttpClient, headers: HeaderMap) -> Result<ResetCredits, String> {
    let body = get_json(client, &beside_usage("rate-limit-reset-credits"), headers).await?;
    let credits = body["credits"].as_array().into_iter().flatten();
    let expires = credits.filter_map(|c| crate::rules::date_ms(c["expires_at"].as_str()?));
    let available = body["available_count"].as_u64().ok_or("回复里没有剩余张数")?;
    Ok(ResetCredits { available, expires_ms: expires.min() })
}

/// 用掉一张重置券。不重试：没收到回复时不知道用没用掉。
pub(crate) async fn consume_reset_credit(client: &HttpClient, mut headers: HeaderMap) -> Result<String, String> {
    let id = random_hex(16)?;
    let id = format!("{}-{}-4{}-a{}-{}", &id[..8], &id[8..12], &id[13..16], &id[17..20], &id[20..]);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let body = serde_json::json!({ "redeem_request_id": id }).to_string();
    let url = beside_usage("rate-limit-reset-credits/consume");
    let reply = call(client, Method::POST, &url, headers, body)
        .await
        .map_err(|e| format!("结果不明，先看剩余张数再决定要不要再用：{}", e.text()))?;
    if reply.status != 200 {
        return Err(format!("上游返回 {}", describe(reply.status, &error_code(&reply.body))));
    }
    let body: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    body["code"].as_str().map(str::to_owned).ok_or_else(|| "回复看不懂，先看剩余张数".into())
}

fn codex_windows(body: &Value) -> Vec<QuotaWindow> {
    let now_ms = now_ms();
    let window = |name: &str| {
        let w = body.pointer(&format!("/rate_limit/{name}_window"))?;
        let reset = w["reset_at"].as_i64().and_then(quota::reset_ms);
        let reset = reset.or_else(|| Some(now_ms + w["reset_after_seconds"].as_i64()? * 1000));
        Some(QuotaWindow {
            label: w["limit_window_seconds"].as_i64().and_then(|s| quota::label(s / 60)).unwrap_or_else(|| name.into()),
            used_permille: quota::permille(w["used_percent"].as_f64()? / 100.0)?,
            reset_at_ms: reset.unwrap_or(0),
            seen_at_ms: now_ms,
        })
    };
    ["primary", "secondary"].into_iter().filter_map(window).collect()
}

fn claude_windows(body: &Value) -> Vec<QuotaWindow> {
    let window = |(name, w): (&String, &Value)| {
        // 按模型细分的窗口用空格隔开，见 `State::fullest`。
        let label = match name.as_str() {
            "five_hour" => "5h".to_owned(),
            "seven_day" => "7d".to_owned(),
            other => other.replace("seven_day_", "7d ").replace("five_hour_", "5h ").replace('_', " "),
        };
        Some(QuotaWindow {
            label,
            used_permille: quota::permille(w.get("utilization")?.as_f64()? / 100.0)?,
            reset_at_ms: w["resets_at"].as_str().and_then(crate::rules::date_ms).unwrap_or(0),
            seen_at_ms: now_ms(),
        })
    };
    // 额外付费的用量也有 `utilization`，但它不是限额窗口。
    let limits = body.as_object().into_iter().flatten().filter(|(name, _)| *name != "extra_usage");
    limits.filter_map(window).collect()
}

/// 登录成功后存下账号，返回账号编号。
pub type OnLogin = Box<dyn FnOnce(Secret) -> Result<u32, String> + Send>;

struct Flow {
    ticket: String,
    kind: AccountKind,
    state: String,
    status: LoginStatus,
    expires_at_ms: i64,
    /// 换令牌只能做一次，做的时候拿走。
    redeem: Option<Redeem>,
    /// 监听回调的任务，结束它就关闭端口。
    listener: Option<JoinHandle<()>>,
}

struct Redeem {
    client: HttpClient,
    verifier: String,
    done: OnLogin,
}

impl Drop for Flow {
    fn drop(&mut self) {
        if let Some(listener) = &self.listener {
            listener.abort();
        }
    }
}

type Flows = Arc<Mutex<Vec<Flow>>>;

fn lock(flows: &Flows) -> MutexGuard<'_, Vec<Flow>> {
    flows.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 浏览器跳回来时带的东西。
struct Answer {
    state: String,
    /// 授权码，或者没有成功的原因。
    code: Result<String, String>,
}

impl Answer {
    fn from_query(query: &str) -> Option<Answer> {
        let code = match (param(query, "code"), param(query, "error")) {
            (Some(code), _) if !code.is_empty() => Ok(code),
            (_, Some(error)) if error == "access_denied" => Err("在网页上取消了登录".to_owned()),
            (_, Some(error)) => Err(format!("登录页返回错误 {}", plain_code(&error))),
            _ => return None,
        };
        Some(Answer { state: param(query, "state").unwrap_or_default(), code })
    }

    /// 用户粘贴的整个网址，或者 Claude 页面上给的 `授权码#state`。
    fn from_paste(text: &str) -> Option<Answer> {
        let text = text.trim();
        if let Some((_, query)) = text.split_once('?') {
            let query = query.split_once('#').map_or(query, |(query, _)| query);
            return Answer::from_query(query);
        }
        let (code, state) = text.split_once('#').filter(|_| !text.contains("://"))?;
        Some(Answer { state: state.to_owned(), code: Ok(code.to_owned()) })
    }
}

/// 进行中的登录。每家同时只有一个，新的顶掉旧的。
#[derive(Default)]
pub struct Logins(Flows);

async fn bind(port: u16) -> (Vec<TcpListener>, String) {
    let mut sockets = Vec::new();
    let mut note = String::new();
    for host in ["127.0.0.1", "::1"] {
        match TcpListener::bind((host, port)).await {
            Ok(socket) => sockets.push(socket),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                note = format!(
                    "端口 {port} 被别的程序占用（可能正开着官方客户端的登录）。登录后网页可能打不开，请把那个网址复制回来粘贴。"
                );
            }
            // 关掉了 IPv6 的电脑上，浏览器只会连 127.0.0.1。
            Err(_) if host == "::1" => {}
            Err(e) => note = format!("无法监听端口 {port}（{e}）。登录后请把跳转到的网址复制回来粘贴。"),
        }
    }
    (sockets, note)
}

impl Logins {
    /// 开始登录，返回编号和要打开的网址。`proxy` 是换令牌时用的代理，写法和渠道的一样。
    pub async fn start(
        &self,
        kind: AccountKind,
        upstreams: &Upstreams,
        proxy: &str,
        done: OnLogin,
    ) -> Result<(String, LoginStatus), String> {
        let (login, vendor) = login(kind).ok_or("这种账号不用登录")?;
        let client = upstreams.official(proxy)?;
        let (ticket, state, verifier) = (random_hex(16)?, random_hex(32)?, random_hex(32)?);
        let old = {
            let mut flows = lock(&self.0);
            let at = flows.iter().position(|f| f.kind == kind);
            at.map(|at| flows.swap_remove(at))
        };
        if let Some(listener) = old.and_then(|mut old| old.listener.take()) {
            // 等它真的结束，端口才空出来。被中止的任务一定返回错误，不用看。
            listener.abort();
            let _ = listener.await;
        }
        let (sockets, note) = bind(login.port).await;
        let challenge = URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes()));
        let mut fields = vec![
            ("response_type", "code"),
            ("client_id", login.client),
            ("redirect_uri", login.redirect),
            ("scope", login.scope),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state.as_str()),
        ];
        fields.extend(login.extra);
        let url = format!("{}?{}", vendor.authorize, query(&fields));
        let expires_at_ms = now_ms() + LOGIN_TIMEOUT.as_millis() as i64;
        let status = LoginStatus::Waiting { url, expires_at_ms, listening: !sockets.is_empty(), note };
        let listener = (!sockets.is_empty()).then(|| {
            let (flows, ticket) = (self.0.clone(), ticket.clone());
            tokio::spawn(async move {
                // 超时后端口关闭，状态由 `Flow::now` 按时间算。
                let _ = tokio::time::timeout(LOGIN_TIMEOUT, listen(sockets, login.path, flows, ticket)).await;
            })
        });
        lock(&self.0).push(Flow {
            ticket: ticket.clone(),
            kind,
            state,
            status: status.clone(),
            expires_at_ms,
            redeem: Some(Redeem { client, verifier, done }),
            listener,
        });
        Ok((ticket, status))
    }

    pub fn status(&self, ticket: &str) -> Option<LoginStatus> {
        lock(&self.0).iter_mut().find(|f| f.ticket == ticket).map(|flow| flow.now())
    }

    /// 用户把跳转后的网址粘贴回来。等换完令牌才返回。
    pub async fn callback(&self, ticket: &str, url: &str) -> Result<LoginStatus, String> {
        let answer = Answer::from_paste(url).ok_or("没有认出授权码。请粘贴登录后浏览器地址栏里的整个网址")?;
        if let Some(redeeming) = accept(&self.0, ticket, answer)? {
            redeeming.await.map_err(|e| format!("换令牌时异常退出：{e}"))?;
        }
        self.status(ticket).ok_or_else(|| "这个登录已经被新的登录取代".into())
    }

    pub fn cancel(&self, ticket: &str) {
        lock(&self.0).retain(|f| f.ticket != ticket);
    }
}

impl Flow {
    fn now(&mut self) -> LoginStatus {
        if self.redeem.is_some() && now_ms() >= self.expires_at_ms {
            self.fail(format!("{} 分钟内没有完成登录，请重新开始", LOGIN_TIMEOUT.as_secs() / 60));
        }
        self.status.clone()
    }

    fn fail(&mut self, reason: String) {
        self.redeem = None;
        self.status = LoginStatus::Failed { reason };
        if let Some(listener) = self.listener.take() {
            listener.abort();
        }
    }
}

/// 核对 `state`，对上了就开始换令牌。对不上的丢掉，继续等。
fn accept(flows: &Flows, ticket: &str, answer: Answer) -> Result<Option<JoinHandle<()>>, String> {
    let mut all = lock(flows);
    let flow = all.iter_mut().find(|f| f.ticket == ticket).ok_or("没有这个登录，请重新开始")?;
    flow.now();
    if flow.redeem.is_none() {
        return Err("这个登录已经结束，请重新开始".into());
    }
    if answer.state != flow.state {
        return Err("这个网址不属于当前的登录，可能来自更早打开的登录页".into());
    }
    let code = match answer.code {
        Ok(code) => code,
        Err(reason) => {
            flow.fail(reason);
            return Ok(None);
        }
    };
    let Some(redeem) = flow.redeem.take() else { return Ok(None) };
    if let LoginStatus::Waiting { note, listening, .. } = &mut flow.status {
        *note = "已经收到授权，正在换取令牌。".into();
        *listening = false;
    }
    let (flows, ticket, kind, state) = (flows.clone(), ticket.to_owned(), flow.kind, answer.state);
    Ok(Some(tokio::spawn(async move {
        let status = match exchange(kind, redeem, &code, &state).await {
            Ok(account) => LoginStatus::Done { account },
            Err(reason) => LoginStatus::Failed { reason },
        };
        if let Some(flow) = lock(&flows).iter_mut().find(|f| f.ticket == ticket) {
            flow.status = status;
            if let Some(listener) = flow.listener.take() {
                listener.abort();
            }
        }
    })))
}

async fn exchange(kind: AccountKind, redeem: Redeem, code: &str, state: &str) -> Result<u32, String> {
    let (login, vendor) = login(kind).ok_or("这种账号不用登录")?;
    let mut fields = vec![
        ("grant_type", "authorization_code"),
        ("client_id", login.client),
        ("code", code),
        ("redirect_uri", login.redirect),
        ("code_verifier", redeem.verifier.as_str()),
    ];
    if kind == AccountKind::Claude {
        fields.push(("state", state));
    }
    let again = "授权码只能用一次，请重新登录";
    let reply = call_token(&redeem.client, kind, &vendor.token, &fields).await;
    let reply = reply.map_err(|e| format!("换令牌失败：{}。{again}", e.text()))?;
    if !(200..300).contains(&reply.status) {
        let why = describe(reply.status, &error_code(&reply.body));
        return Err(format!("换令牌失败：{why}。{again}"));
    }
    let body = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    let tokens = tokens(kind, &body, None).ok_or_else(|| format!("令牌接口的回复读不懂。{again}"))?;
    (redeem.done)(Secret::OAuth(tokens))
}

async fn listen(sockets: Vec<TcpListener>, path: &'static str, flows: Flows, ticket: String) {
    let mut pages = JoinSet::new();
    loop {
        let accepted = std::future::poll_fn(|cx| {
            let ready = sockets.iter().find_map(|socket| match socket.poll_accept(cx) {
                Poll::Ready(accepted) => Some(accepted),
                Poll::Pending => None,
            });
            ready.map_or(Poll::Pending, Poll::Ready)
        });
        match accepted.await {
            Ok((stream, _)) => {
                pages.spawn(answer_browser(stream, path, flows.clone(), ticket.clone()));
            }
            // 连接在接受之前就断了之类的，歇一下再等下一个。
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
        while pages.try_join_next().is_some() {}
    }
}

/// 只认一个 GET，回一页静态文字。先回完页面再换令牌，因为换完会关掉端口。
async fn answer_browser(mut stream: TcpStream, path: &'static str, flows: Flows, ticket: String) {
    let mut head = Vec::new();
    let reading = async {
        while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MAX_HEAD {
            if stream.read_buf(&mut head).await? == 0 {
                break;
            }
        }
        Ok::<(), std::io::Error>(())
    };
    // 浏览器会预先连上却什么都不发，这种连接直接丢掉。
    if !matches!(tokio::time::timeout(Duration::from_secs(10), reading).await, Ok(Ok(()))) {
        return;
    }
    let head = String::from_utf8_lossy(&head);
    let target = head.strip_prefix("GET ").and_then(|rest| rest.split(' ').next()).unwrap_or_default();
    let query = target.strip_prefix(path).and_then(|rest| rest.strip_prefix('?'));
    let answer = query.and_then(Answer::from_query);
    let ours = |a: &Answer| lock(&flows).iter().any(|f| f.ticket == ticket && f.state == a.state);
    let (status, text) = match &answer {
        None => ("404 Not Found", "这里只接收登录结果。"),
        Some(answer) if !ours(answer) => ("400 Bad Request", "这不是当前的登录。请回到 elainahub 重新开始。"),
        Some(Answer { code: Ok(_), .. }) => ("200 OK", "已经收到登录结果，可以关掉这个页面，回到 elainahub 查看。"),
        Some(_) => ("200 OK", "登录没有完成。请回到 elainahub 查看原因。"),
    };
    let page = format!("<!doctype html><meta charset=utf-8><title>elainahub</title><p>{text}</p>");
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\ncache-control: no-store\r\nconnection: close\r\n\r\n{page}",
        page.len()
    );
    // 页面没送到不影响登录，结果在 elainahub 里看。
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
    if let Some(answer) = answer {
        // `state` 不对的在这里也会被拒绝；同时粘贴了网址的，那边已经在处理。
        let _ = accept(&flows, &ticket, answer);
    }
}
