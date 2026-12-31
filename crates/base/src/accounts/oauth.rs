//! 官方账号的登录、刷新和用量接口。规则见 docs/plans/04-login-import.md 和 05-token-refresh.md。
//! 都不在请求路径上。令牌接口的正文从不写进错误信息，只留状态码和已知的错误代码。
use std::borrow::Cow;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::Poll;
use std::time::Duration;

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
use crate::forward::upstream::{HttpClient, Upstreams, explain};
use crate::now_ms;
use crate::said::Said;
use crate::secrets::raw;
use crate::types::{AccountKind, Cause, LoginStatus, OAuthTokens, Protocol, QuotaWindow, ResetCredits, Secret};

/// 把官方地址全部指到本机的假服务器，只给测试用。只认 `http://127.0.0.1:端口`，
/// 写成别的就谁也连不上，所以令牌不可能因为它发到别的机器。
const TEST_SWITCH: &str = "ELAINAHUB_TEST_ENDPOINT";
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
    /// 设备码接口的前缀，只有 Codex 有。
    issuer: String,
}

/// 两家官方服务的地址。
pub struct Endpoints {
    codex: Vendor,
    claude: Vendor,
    /// 测试开关打开时，假服务器的地址。写错时是一个谁也连不上的地址。
    base: Option<String>,
    /// 测试开关打开了。
    pub local: bool,
    /// 测试开关写错了。
    pub broken: bool,
}

pub fn endpoints() -> &'static Endpoints {
    static ENDPOINTS: OnceLock<Endpoints> = OnceLock::new();
    ENDPOINTS.get_or_init(|| {
        let vendor = |authorize: &str, token: &str, usage: &str, api: &str| Vendor {
            authorize: authorize.into(),
            token: token.into(),
            usage: usage.into(),
            api: api.into(),
            issuer: token.trim_end_matches("/token").trim_end_matches("/oauth").into(),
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
pub fn official(kind: AccountKind, protocol: Protocol) -> Option<Arc<str>> {
    let vendors = endpoints();
    match (kind, protocol) {
        (AccountKind::Codex | AccountKind::ClientLogin, Protocol::Responses) => Some(vendors.codex.api.clone()),
        (AccountKind::Claude | AccountKind::ClientLogin, Protocol::Messages) => Some(vendors.claude.api.clone()),
        _ => None,
    }
}

/// 一家的登录参数。
pub struct Login {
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
pub fn origin(refresh: &str) -> String {
    URL_SAFE_NO_PAD.encode(&crate::sha256(refresh)[..12])
}

/// Claude 的 OAuth 访问令牌，登录换来的和 `claude setup-token` 生成的都是这个开头。它只能放在 Bearer 里发。
pub fn claude_token(key: &str) -> bool {
    key.starts_with("sk-ant-oat")
}

/// Claude 的刷新令牌只能拿去换访问令牌。放在请求头里发出去之前，都要在这里拦下。
pub fn refuse_refresh(value: &str) -> Result<(), Said> {
    if value.contains("sk-ant-ort") { Err(Said::new("login.refresh_token_given")) } else { Ok(()) }
}

/// 没有刷新令牌的账号都记这个套餐名，界面靠它认。
pub(crate) const SETUP_PLAN: &str = "setup-token";

/// 长期令牌没有刷新令牌，以访问令牌本身去重。
pub fn setup_token(access: String) -> Secret {
    Secret::OAuth(OAuthTokens {
        origin: origin(&access),
        access,
        refresh: String::new(),
        expires_at_ms: 0,
        subject: String::new(),
        email: String::new(),
        plan: SETUP_PLAN.into(),
    })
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
    NotSent(Said),
    /// 可能已经送达。
    Lost(Said),
}

impl Unanswered {
    fn why(self) -> Said {
        match self {
            Unanswered::NotSent(why) | Unanswered::Lost(why) => why,
        }
    }
}

pub fn no_reply(waited: Duration) -> Said {
    Said::new("login.no_reply").with("seconds", waited.as_secs())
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
    *request.uri_mut() = url.parse().map_err(|_| Unanswered::NotSent(Said::new("login.address")))?;
    *request.headers_mut() = headers;
    request.headers_mut().insert(USER_AGENT, HeaderValue::from_static(crate::embedded().agent));
    let exchange = async {
        let response = client.request(request).await.map_err(|e| {
            let why = explain(&e);
            if e.is_connect() { Unanswered::NotSent(why) } else { Unanswered::Lost(why) }
        })?;
        let (head, body) = response.into_parts();
        let body = Limited::new(body, MAX_REPLY).collect().await;
        let body = body.map_err(|e| Unanswered::Lost(Said::new("login.reply_cut").with("why", explain(&*e))))?.to_bytes();
        Ok(Reply { status: head.status.as_u16(), headers: head.headers, body })
    };
    match tokio::time::timeout(CALL_TIMEOUT, exchange).await {
        Ok(done) => done,
        Err(_) => Err(Unanswered::Lost(no_reply(CALL_TIMEOUT))),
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

fn describe(status: u16, code: &str) -> Said {
    raw(format!("HTTP {status} {code}").trim_end())
}

pub enum RefreshError {
    /// 刷新令牌作废了。
    Login(Cause, Said),
    /// 账号被限制或停用。
    Restricted(Said),
    /// 旧令牌还有效，过一会儿再试。第二项是上游要求等多久，毫秒。
    Later(Said, Option<i64>),
    /// 发出去了却没有收到回复，旧令牌可能已经作废。
    Lost(Said),
}

pub async fn refresh(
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
        return Err(RefreshError::Later(Said::new("login.not_refreshable"), None));
    };
    if old.refresh.is_empty() {
        return Err(RefreshError::Login(Cause::Expired, Said::new("login.setup_token_dead")));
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
        let unreadable = || RefreshError::Lost(Said::new("login.token_unreadable"));
        let body = serde_json::from_slice(&reply.body).map_err(|_| unreadable())?;
        let new = tokens(kind, &body, Some(old)).ok_or_else(unreadable)?;
        if !old.subject.is_empty() && old.subject != new.subject {
            return Err(RefreshError::Lost(Said::new("login.refresh_identity_changed")));
        }
        if kind == AccountKind::Codex {
            let old = claims(&old.access);
            let fresh = claims(&new.access);
            let changed = ["/https:~1~1api.openai.com~1auth/chatgpt_user_id", "/sub"].iter().any(|field| {
                old.pointer(field).and_then(Value::as_str).zip(fresh.pointer(field).and_then(Value::as_str))
                    .is_some_and(|(old, fresh)| !old.is_empty() && !fresh.is_empty() && old != fresh)
            });
            if changed {
                return Err(RefreshError::Lost(Said::new("login.refresh_identity_changed")));
            }
        }
        return Ok(new);
    }
    let code = error_code(&reply.body);
    let why = describe(reply.status, &code);
    if HELD.iter().any(|mark| memchr::memmem::find(&reply.body, mark.as_bytes()).is_some()) {
        return Err(RefreshError::Restricted(why));
    }
    if (400..500).contains(&reply.status) && DEAD.contains(&code.as_str()) {
        let (cause, why) = match code.as_str() {
            "refresh_token_reused" => (Cause::Reused, Cause::Reused.say()),
            "refresh_token_expired" | "token_expired" => (Cause::Expired, why),
            _ => (Cause::Revoked, why),
        };
        return Err(RefreshError::Login(cause, why));
    }
    let after = reply.headers.get(RETRY_AFTER).and_then(|v| v.to_str().ok()?.trim().parse::<u32>().ok());
    Err(RefreshError::Later(why, after.map(|seconds| i64::from(seconds) * 1000)))
}

/// 查用量。失败时给出状态码、是否符合 R31 和原因，错误正文不离开这里。
pub async fn usage(
    client: &HttpClient,
    kind: AccountKind,
    headers: HeaderMap,
) -> Result<Vec<QuotaWindow>, (u16, bool, Said)> {
    let Some((_, vendor)) = login(kind) else { return Err((0, false, Said::new("login.usage_none"))) };
    let reply = call(client, Method::GET, &vendor.usage, headers, String::new()).await.map_err(|e| (0, false, e.why()))?;
    if reply.status != 200 {
        let rejected = crate::routing::rules::bad_key(reply.status, &reply.body);
        let why = describe(reply.status, &error_code(&reply.body));
        return Err((reply.status, rejected, Said::new("login.usage_refused").with("why", why)));
    }
    let body: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    let windows = if kind == AccountKind::Codex { codex_windows(&body) } else { claude_windows(&body) };
    if windows.is_empty() { Err((200, false, Said::new("login.usage_unknown"))) } else { Ok(windows) }
}

/// Codex 账号接口和用量接口在同一处：`…/wham/usage` 旁边。路径和字段照 codex-proxy-rs。
fn beside_usage(tail: &str) -> String {
    let usage = &endpoints().codex.usage;
    format!("{}/{tail}", usage.strip_suffix("/usage").unwrap_or(usage))
}

async fn get_json(client: &HttpClient, url: &str, headers: HeaderMap) -> Result<Value, Said> {
    let reply = call(client, Method::GET, url, headers, String::new()).await.map_err(Unanswered::why)?;
    if reply.status != 200 {
        return Err(describe(reply.status, &error_code(&reply.body)));
    }
    serde_json::from_slice(&reply.body).map_err(|e| Said::new("login.reply_unreadable").with("detail", e.to_string()))
}

/// 只向账号的官方 Codex 后端请求目录，沿用 OAuth 查询的超时和大小限制。
pub(super) async fn catalog(client: &HttpClient, mut headers: HeaderMap) -> Result<Vec<String>, Said> {
    let url = format!("{}/models?client_version=0.180.0", endpoints().codex.api);
    crate::forward::privacy::upstream_headers(&mut headers, &url, true);
    let body = get_json(client, &url, headers).await?;
    let rows = body["models"].as_array().ok_or_else(|| Said::new("detect.not_models"))?;
    let mut names = Vec::with_capacity(rows.len());
    for row in rows {
        let slug = row["slug"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| Said::new("detect.not_models"))?;
        if row["visibility"] != "hide" {
            names.push(slug.to_owned());
        }
    }
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

/// 订阅到期时间，只用来显示。`Ok(None)` 是上游说没有。
pub(crate) async fn subscription(client: &HttpClient, headers: HeaderMap, account: &str) -> Result<Option<i64>, Said> {
    let usage = &endpoints().codex.usage;
    let base = usage.strip_suffix("/wham/usage").or_else(|| usage.strip_suffix("/usage"));
    let base = base.ok_or_else(|| Said::new("login.address"))?;
    let url = format!("{base}/subscriptions?account_id={}", utf8_percent_encode(account, PLAIN));
    let body = get_json(client, &url, headers).await?;
    let until = body["active_until"].as_str();
    until.map(|text| crate::routing::rules::date_ms(text).ok_or_else(|| Said::new("login.date_unreadable"))).transpose()
}

pub(crate) async fn reset_credits(client: &HttpClient, headers: HeaderMap) -> Result<ResetCredits, Said> {
    let body = get_json(client, &beside_usage("rate-limit-reset-credits"), headers).await?;
    let credits = body["credits"].as_array().into_iter().flatten();
    let expires = credits.filter_map(|c| crate::routing::rules::date_ms(c["expires_at"].as_str()?));
    let available = body["available_count"].as_u64().ok_or_else(|| Said::new("login.credits_missing"))?;
    Ok(ResetCredits { available, expires_ms: expires.min() })
}

/// 用掉一张重置券。不重试：没收到回复时不知道用没用掉。
pub(crate) async fn consume_reset_credit(client: &HttpClient, mut headers: HeaderMap) -> Result<String, Said> {
    let id = random_hex(16)?;
    let id = format!("{}-{}-4{}-a{}-{}", &id[..8], &id[8..12], &id[13..16], &id[17..20], &id[20..]);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let body = serde_json::json!({ "redeem_request_id": id }).to_string();
    let url = beside_usage("rate-limit-reset-credits/consume");
    let reply = call(client, Method::POST, &url, headers, body)
        .await
        .map_err(|e| Said::new("login.reset_unsure").with("why", e.why()))?;
    if reply.status != 200 {
        return Err(Said::new("login.reset_refused").with("why", describe(reply.status, &error_code(&reply.body))));
    }
    let body: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    body["code"].as_str().map(str::to_owned).ok_or_else(|| Said::new("login.reset_unreadable"))
}

fn codex_windows(body: &Value) -> Vec<QuotaWindow> {
    let now_ms = now_ms();
    let window = |name: &str| {
        let w = body.pointer(&format!("/rate_limit/{name}_window"))?;
        let reset = w["reset_at"].as_i64().and_then(quota::reset_ms);
        let reset = reset.or_else(|| Some(now_ms + w["reset_after_seconds"].as_i64()? * 1000));
        let (used_percent, used_permille) = quota::usage(w["used_percent"].as_f64()?)?;
        Some(QuotaWindow {
            total_usd: None,
            label: w["limit_window_seconds"].as_i64().and_then(|s| quota::label(s / 60)).unwrap_or_else(|| name.into()),
            quota_source: None,
            used_percent,
            used_permille,
            reset_at_ms: reset.unwrap_or(0),
            seen_at_ms: now_ms,
        })
    };
    ["primary", "secondary"].into_iter().filter_map(window).collect()
}

fn claude_windows(body: &Value) -> Vec<QuotaWindow> {
    let window = |label: String, used: &Value, reset: &Value| {
        let (used_percent, used_permille) = quota::usage(used.as_f64()?)?;
        Some(QuotaWindow {
            total_usd: None,
            label,
            quota_source: None,
            used_percent,
            used_permille,
            reset_at_ms: reset.as_str().and_then(crate::routing::rules::date_ms).unwrap_or(0),
            seen_at_ms: now_ms(),
        })
    };
    // Fable 周限额有两种写法：`limits[]` 里的 `weekly_scoped`，和 `seven_day_overage_included`
    // （照 sub2api 的 ClaudeUsageResponse 和 AxonHub 的 claudecode_usage.go）。两种都在时后者为准。
    let scoped = body["limits"].as_array().into_iter().flatten().filter_map(|one| {
        let model = one.pointer("/scope/model/display_name")?.as_str()?;
        let fable = one["kind"] == "weekly_scoped" && model.trim().eq_ignore_ascii_case("fable");
        fable.then(|| window(quota::FABLE_WEEK.to_owned(), &one["percent"], &one["resets_at"]))?
    });
    // 额外付费的用量也有 `utilization`，但它不是限额窗口。
    let named = body.as_object().into_iter().flatten().filter(|(name, _)| *name != "extra_usage");
    let named = named.filter_map(|(name, w)| {
        // 按模型细分的窗口用空格隔开，见 `State::fullest`。
        let label = match name.as_str() {
            "five_hour" => "5h".to_owned(),
            "seven_day" => "7d".to_owned(),
            "seven_day_overage_included" => quota::FABLE_WEEK.to_owned(),
            other => other.replace("seven_day_", "7d ").replace("five_hour_", "5h ").replace('_', " "),
        };
        window(label, w.get("utilization")?, &w["resets_at"])
    });
    scoped.chain(named).collect()
}

/// 登录成功后存下账号，返回账号编号。
pub type OnLogin = Box<dyn FnOnce(Secret) -> Result<u32, Said> + Send>;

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
    code: Result<String, Said>,
}

impl Answer {
    fn from_query(query: &str) -> Option<Answer> {
        let code = match (param(query, "code"), param(query, "error")) {
            (Some(code), _) if !code.is_empty() => Ok(code),
            (_, Some(error)) if error == "access_denied" => Err(Said::new("login.cancelled")),
            (_, Some(error)) => Err(Said::new("login.page_error").with("code", plain_code(&error))),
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

async fn bind(port: u16) -> (Vec<TcpListener>, Option<Said>) {
    let mut sockets = Vec::new();
    let mut note = None;
    for host in ["127.0.0.1", "::1"] {
        match TcpListener::bind((host, port)).await {
            Ok(socket) => sockets.push(socket),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                note = Some(Said::new("login.port_taken").with("port", port));
            }
            // 关掉了 IPv6 的电脑上，浏览器只会连 127.0.0.1。
            Err(_) if host == "::1" => {}
            Err(e) => {
                note = Some(Said::new("login.port_failed").with("port", port).with("detail", e.to_string()));
            }
        }
    }
    (sockets, note)
}

impl Logins {
    /// 开始登录，返回编号和要打开的网址。`proxy` 是换令牌时用的代理，写法和渠道的一样。`language` 是浏览器里那一页用的语言。
    pub async fn start(
        &self,
        kind: AccountKind,
        upstreams: &Upstreams,
        proxy: &str,
        language: &str,
        done: OnLogin,
    ) -> Result<(String, LoginStatus), Said> {
        let (login, vendor) = login(kind).ok_or_else(|| Said::new("login.not_needed"))?;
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
        let challenge = URL_SAFE_NO_PAD.encode(crate::sha256(&verifier));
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
        let status = LoginStatus::Waiting { url, expires_at_ms, listening: !sockets.is_empty(), note, code: None };
        let listener = (!sockets.is_empty()).then(|| {
            let (flows, ticket, language) = (self.0.clone(), ticket.clone(), language.to_owned());
            tokio::spawn(async move {
                // 超时后端口关闭，状态由 `Flow::now` 按时间算。
                let _ = tokio::time::timeout(LOGIN_TIMEOUT, listen(sockets, login.path, flows, ticket, language)).await;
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
    pub async fn callback(&self, ticket: &str, url: &str) -> Result<LoginStatus, Said> {
        let answer = Answer::from_paste(url).ok_or_else(|| Said::new("login.code_missing"))?;
        if let Some(redeeming) = accept(&self.0, ticket, answer)? {
            redeeming.await.map_err(|e| Said::new("login.redeem_crashed").with("detail", e.to_string()))?;
        }
        self.status(ticket).ok_or_else(|| Said::new("login.replaced"))
    }

    /// 把进行中的 Codex 登录换成设备码：人在任何设备上打开网页输码，这里按间隔去问。
    /// 接口和参数照 CLIProxyAPI 的 sdk/auth/codex_device.go。
    pub async fn device(&self, ticket: &str) -> Result<LoginStatus, Said> {
        let client = {
            let flows = lock(&self.0);
            let flow = flows.iter().find(|f| f.ticket == ticket).ok_or_else(|| Said::new("login.gone"))?;
            if flow.kind != AccountKind::Codex {
                return Err(Said::new("login.not_needed"));
            }
            flow.redeem.as_ref().ok_or_else(|| Said::new("login.ended"))?.client.clone()
        };
        let issuer = &endpoints().codex.issuer;
        let failed = |why: Said| Said::new("login.redeem_failed").with("why", why);
        let body = serde_json::json!({ "client_id": CODEX.client }).to_string();
        let reply = post_json(&client, &format!("{issuer}/api/accounts/deviceauth/usercode"), body).await;
        let reply = reply.map_err(|e| failed(e.why()))?;
        if !(200..300).contains(&reply.status) {
            return Err(failed(describe(reply.status, &error_code(&reply.body))));
        }
        let body: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
        let id = body["device_auth_id"].as_str().unwrap_or_default().to_owned();
        let code = body["user_code"].as_str().or_else(|| body["usercode"].as_str()).unwrap_or_default().to_owned();
        if id.is_empty() || code.is_empty() {
            return Err(failed(Said::new("login.token_unreadable")));
        }
        // 上游把间隔写成字符串或数字，没写按 5 秒。
        let interval = &body["interval"];
        let interval = interval.as_u64().or_else(|| interval.as_str()?.trim().parse().ok()).filter(|s| *s > 0).unwrap_or(5);
        let mut flows = lock(&self.0);
        let flow = flows.iter_mut().find(|f| f.ticket == ticket).ok_or_else(|| Said::new("login.replaced"))?;
        let redeem = flow.redeem.take().ok_or_else(|| Said::new("login.ended"))?;
        if let Some(listener) = flow.listener.take() {
            listener.abort();
        }
        flow.expires_at_ms = now_ms() + LOGIN_TIMEOUT.as_millis() as i64;
        flow.status = LoginStatus::Waiting {
            url: format!("{issuer}/codex/device"),
            expires_at_ms: flow.expires_at_ms,
            listening: false,
            note: None,
            code: Some(code.clone()),
        };
        let (flows_kept, ticket) = (self.0.clone(), ticket.to_owned());
        flow.listener = Some(tokio::spawn(async move {
            let polled = poll_device(redeem, id, code, Duration::from_secs(interval));
            let status = match tokio::time::timeout(LOGIN_TIMEOUT, polled).await {
                Ok(Ok(account)) => LoginStatus::Done { account },
                Ok(Err(reason)) => LoginStatus::Failed { reason },
                Err(_) => LoginStatus::Failed {
                    reason: Said::new("login.timed_out").with("minutes", LOGIN_TIMEOUT.as_secs() / 60),
                },
            };
            if let Some(flow) = lock(&flows_kept).iter_mut().find(|f| f.ticket == ticket) {
                flow.status = status;
            }
        }));
        Ok(flow.status.clone())
    }

    pub fn cancel(&self, ticket: &str) {
        lock(&self.0).retain(|f| f.ticket != ticket);
    }
}

impl Flow {
    fn now(&mut self) -> LoginStatus {
        if self.redeem.is_some() && now_ms() >= self.expires_at_ms {
            self.fail(Said::new("login.timed_out").with("minutes", LOGIN_TIMEOUT.as_secs() / 60));
        }
        self.status.clone()
    }

    fn fail(&mut self, reason: Said) {
        self.redeem = None;
        self.status = LoginStatus::Failed { reason };
        if let Some(listener) = self.listener.take() {
            listener.abort();
        }
    }
}

/// 核对 `state`，对上了就开始换令牌。对不上的丢掉，继续等。
fn accept(flows: &Flows, ticket: &str, answer: Answer) -> Result<Option<JoinHandle<()>>, Said> {
    let mut all = lock(flows);
    let flow = all.iter_mut().find(|f| f.ticket == ticket).ok_or_else(|| Said::new("login.gone"))?;
    flow.now();
    if flow.redeem.is_none() {
        return Err(Said::new("login.ended"));
    }
    if answer.state != flow.state {
        return Err(Said::new("login.other_login"));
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
        *note = Some(Said::new("login.redeeming"));
        *listening = false;
    }
    let (flows, ticket, kind, state) = (flows.clone(), ticket.to_owned(), flow.kind, answer.state);
    Ok(Some(tokio::spawn(async move {
        let status = match exchange(kind, redeem, &code, &state, None).await {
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

async fn post_json(client: &HttpClient, url: &str, body: String) -> Result<Reply, Unanswered> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    call(client, Method::POST, url, headers, body).await
}

/// 没输码时上游回 403 或 404，接着等。输完码给授权码和校验串，照常换令牌。
async fn poll_device(mut redeem: Redeem, id: String, code: String, interval: Duration) -> Result<u32, Said> {
    let issuer = &endpoints().codex.issuer;
    let url = format!("{issuer}/api/accounts/deviceauth/token");
    let body = serde_json::json!({ "device_auth_id": id, "user_code": code }).to_string();
    let failed = |why: Said| Said::new("login.redeem_failed").with("why", why);
    loop {
        tokio::time::sleep(interval).await;
        let reply = post_json(&redeem.client, &url, body.clone()).await.map_err(|e| failed(e.why()))?;
        if matches!(reply.status, 403 | 404) {
            continue;
        }
        if !(200..300).contains(&reply.status) {
            return Err(failed(describe(reply.status, &error_code(&reply.body))));
        }
        let got: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
        let (Some(grant), Some(verifier)) = (got["authorization_code"].as_str(), got["code_verifier"].as_str()) else {
            return Err(failed(Said::new("login.token_unreadable")));
        };
        redeem.verifier = verifier.to_owned();
        let redirect = format!("{issuer}/deviceauth/callback");
        return exchange(AccountKind::Codex, redeem, grant, "", Some(&redirect)).await;
    }
}

async fn exchange(
    kind: AccountKind,
    redeem: Redeem,
    code: &str,
    state: &str,
    redirect: Option<&str>,
) -> Result<u32, Said> {
    let (login, vendor) = login(kind).ok_or_else(|| Said::new("login.not_needed"))?;
    let mut fields = vec![
        ("grant_type", "authorization_code"),
        ("client_id", login.client),
        ("code", code),
        ("redirect_uri", redirect.unwrap_or(login.redirect)),
        ("code_verifier", redeem.verifier.as_str()),
    ];
    if kind == AccountKind::Claude {
        fields.push(("state", state));
    }
    let failed = |why: Said| Said::new("login.redeem_failed").with("why", why);
    let reply = call_token(&redeem.client, kind, &vendor.token, &fields).await;
    let reply = reply.map_err(|e| failed(e.why()))?;
    if !(200..300).contains(&reply.status) {
        return Err(failed(describe(reply.status, &error_code(&reply.body))));
    }
    let body = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    let tokens = tokens(kind, &body, None).ok_or_else(|| failed(Said::new("login.token_unreadable")))?;
    (redeem.done)(Secret::OAuth(tokens))
}

async fn listen(sockets: Vec<TcpListener>, path: &'static str, flows: Flows, ticket: String, language: String) {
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
                pages.spawn(answer_browser(stream, path, flows.clone(), ticket.clone(), language.clone()));
            }
            // 连接在接受之前就断了之类的，歇一下再等下一个。
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
        while pages.try_join_next().is_some() {}
    }
}

/// 只认一个 GET，回一页静态文字。先回完页面再换令牌，因为换完会关掉端口。
async fn answer_browser(mut stream: TcpStream, path: &'static str, flows: Flows, ticket: String, language: String) {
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
    let (status, key) = match &answer {
        None => ("404 Not Found", "login.page_only"),
        Some(answer) if !ours(answer) => ("400 Bad Request", "login.page_other"),
        Some(Answer { code: Ok(_), .. }) => ("200 OK", "login.page_done"),
        Some(_) => ("200 OK", "login.page_failed"),
    };
    let text = Said::new(key).text(&language);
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
