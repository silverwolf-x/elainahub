//! 渠道预设，和按地址加密钥认出上游的协议、模型、余额。不在请求路径上。
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Uri};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::config::Channel;
use crate::now_ms;
use crate::types::{Availability, Discovery, Endpoint, Protocol, Quota};
use crate::upstream::{HttpClient, explain};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/presets.rs"));
}

/// API 密钥放在哪个头里。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthHeader {
    Bearer,
    XApiKey,
    XGoogApiKey,
}

/// 每种协议的完整前缀。空串表示没有这种接口。
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Prefixes {
    pub chat: String,
    pub responses: String,
    pub messages: String,
    pub gemini: String,
}

/// `channels/` 里的一个文件。都是默认值，发现结果和手写配置优先。
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub base_url: String,
    /// 域名以它结尾就是这一家。
    pub hosts: Vec<String>,
    /// 全部模型都以其中之一开头，就当作这一家。
    pub models: Vec<String>,
    /// 任何一个模型名里有它，就当作这一家。
    pub marks: Vec<String>,
    /// 登录账号能用的模型的开头。
    pub login_models: Vec<String>,
    /// 登录账号的模型名，从官方公开的列表抄来，只用来列给客户端看。没有列出的照样能用。
    pub login_names: Vec<String>,
    pub allow_private: bool,
    /// 没写时按协议来，拿不准就两个头都发。
    pub auth_header: Option<AuthHeader>,
    pub endpoints: Prefixes,
    /// 转换插件要知道的怪癖。
    pub quirks: Map<String, Value>,
}

impl Preset {
    pub fn prefix(&self, protocol: Protocol) -> &str {
        match protocol {
            Protocol::Chat => &self.endpoints.chat,
            Protocol::Responses => &self.endpoints.responses,
            Protocol::Messages => &self.endpoints.messages,
            Protocol::Gemini => &self.endpoints.gemini,
        }
    }
}

/// 全部预设，按文件名排序。写错的文件在第一次启动时就会崩溃，测试拦得住。
pub fn presets() -> &'static [Preset] {
    static ALL: OnceLock<Vec<Preset>> = OnceLock::new();
    ALL.get_or_init(|| {
        let parse = |(name, text): &(&str, &str)| {
            let preset: Preset =
                toml_edit::de::from_str(text).unwrap_or_else(|e| panic!("channels/{name}.toml 写错了：{e}"));
            assert_eq!(preset.id, *name, "channels/{name}.toml 的 id 要和文件名一样");
            preset
        };
        embedded::PRESETS.iter().map(parse).collect()
    })
}

pub fn preset(id: &str) -> Option<&'static Preset> {
    presets().iter().find(|p| p.id == id)
}

const BODY_CAP: usize = 4 * 1024 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const GENERATE_TIMEOUT: Duration = Duration::from_secs(60);
const HIDDEN_TOKEN_THRESHOLD: u64 = 100;

const KNOWN_SUFFIXES: [&str; 6] = ["/chat/completions", "/responses", "/messages", "/models", "/v1", "/v1beta"];
const STATUS_RULES: [(u16, Verdict); 4] =
    [(401, Verdict::BadKey), (404, Verdict::No), (405, Verdict::No), (501, Verdict::No)];
const REQUIRED_FIELDS: [&str; 5] = ["model", "messages", "input", "contents", "max_tokens"];
const NON_CHAT_MARKS: [&str; 10] =
    ["embed", "image", "dall-e", "tts", "whisper", "rerank", "moderation", "audio", "realtime", "transcribe"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Yes,
    No,
    BadKey,
    Unsure,
}

fn is_html(content_type: &str, body: &[u8]) -> bool {
    content_type.to_ascii_lowercase().contains("text/html") || body.trim_ascii_start().starts_with(b"<")
}

pub fn classify(status: u16, content_type: &str, body: &[u8]) -> Verdict {
    if let Some(&(_, verdict)) = STATUS_RULES.iter().find(|rule| rule.0 == status) {
        return verdict;
    }
    if is_html(content_type, body) {
        return Verdict::No;
    }
    if matches!(status, 400 | 422) && serde_json::from_slice::<Value>(body).is_ok() {
        let text = String::from_utf8_lossy(body).to_ascii_lowercase();
        if REQUIRED_FIELDS.iter().any(|field| text.contains(field)) {
            return Verdict::Yes;
        }
    }
    Verdict::Unsure
}

struct Reply {
    status: u16,
    content_type: String,
    body: Vec<u8>,
    truncated: bool,
    latency_ms: u32,
}

impl Reply {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status) && !is_html(&self.content_type, &self.body)
    }

    fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    fn describe(&self, key: &str) -> String {
        if (300..400).contains(&self.status) {
            return format!("HTTP {} 跳转到别处，请检查地址", self.status);
        }
        if is_html(&self.content_type, &self.body) {
            return format!("HTTP {} 返回网页", self.status);
        }
        let message = self.json().and_then(|v| {
            ["/error/message", "/error", "/message", "/detail"]
                .iter()
                .find_map(|p| v.pointer(p).and_then(Value::as_str).map(str::to_owned))
        });
        match message {
            Some(m) => {
                let shown = if key.is_empty() { m } else { m.replace(key, "***") };
                let short: String = shown.chars().take(80).collect();
                format!("HTTP {}：{short}", self.status)
            }
            None => format!("HTTP {}", self.status),
        }
    }
}

struct Failure {
    connect: bool,
    message: String,
}

type Sent = Result<Reply, Failure>;

async fn exchange(
    client: &HttpClient,
    method: Method,
    url: &str,
    mut headers: HeaderMap,
    body: Bytes,
    limit: Duration,
) -> Sent {
    let fail = |message: String| Failure { connect: false, message };
    if !body.is_empty() {
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    }
    let request = Request::builder().method(method).uri(url).body(body.into());
    let mut request = request.map_err(|_| fail("地址里有不能用的字符".to_owned()))?;
    *request.headers_mut() = headers;
    let started = Instant::now();
    let exchange = async {
        let response =
            client.request(request).await.map_err(|e| Failure { connect: e.is_connect(), message: explain(&e) })?;
        let latency_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        let status = response.status().as_u16();
        let content_type = response.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
        let mut incoming = response.into_body();
        let mut body = Vec::new();
        let mut truncated = false;
        while let Some(frame) = incoming.frame().await {
            let frame = frame.map_err(|e| fail(format!("读取响应失败，{}", explain(&e))))?;
            if let Ok(data) = frame.into_data() {
                let room = BODY_CAP - body.len();
                if data.len() > room {
                    body.extend_from_slice(&data[..room]);
                    truncated = true;
                    break;
                }
                body.extend_from_slice(&data);
            }
        }
        Ok::<Reply, Failure>(Reply { status, content_type, body, truncated, latency_ms })
    };
    match tokio::time::timeout(limit, exchange).await {
        Ok(result) => result,
        Err(_) => Err(fail(format!("{} 秒超时", limit.as_secs()))),
    }
}

/// 密钥已经在 `discover` 开头查过，都能放进请求头。
fn auth_headers(protocol: Protocol, key: &str) -> HeaderMap {
    let bearer = ("authorization", format!("Bearer {key}"));
    let all = match protocol {
        Protocol::Messages => {
            vec![bearer, ("x-api-key", key.to_owned()), ("anthropic-version", "2023-06-01".to_owned())]
        }
        Protocol::Gemini => vec![("x-goog-api-key", key.to_owned())],
        Protocol::Chat | Protocol::Responses => vec![bearer],
    };
    let parsed = all.into_iter().filter_map(|(name, value)| Some((HeaderName::from_static(name), value.parse().ok()?)));
    parsed.collect()
}

fn normalize(input: &str) -> Result<(String, String), String> {
    let trimmed = input.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("地址不能为空".to_owned());
    }
    if trimmed.contains(['?', '#']) {
        return Err("地址不能带查询参数或 #".to_owned());
    }
    let mut base = if trimmed.contains("://") { trimmed.to_owned() } else { format!("https://{trimmed}") };
    let authority_start = base.find("://").map_or(0, |i| i + 3);
    while let Some(rest) = KNOWN_SUFFIXES.iter().find_map(|s| base.strip_suffix(s)) {
        let rest = rest.trim_end_matches('/');
        if rest.len() <= authority_start {
            break;
        }
        let keep = rest.len();
        base.truncate(keep);
    }
    let uri: Uri = base.parse().map_err(|_| "地址的写法不对，应该像 https://api.example.com".to_owned())?;
    // The address is stored and shown in clear text, so a password must not hide in it.
    if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err("地址里不能带用户名或密码".to_owned());
    }
    match (uri.scheme_str(), uri.host()) {
        (Some("http" | "https"), Some(host)) if !host.is_empty() => {
            let host = host.to_ascii_lowercase();
            Ok((base, host))
        }
        _ => Err("地址无效：只支持 http 和 https".to_owned()),
    }
}

fn ends_with_version(base: &str) -> bool {
    base.rsplit('/')
        .next()
        .and_then(|segment| segment.strip_prefix('v'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn parse_models(value: &Value) -> Option<Vec<String>> {
    let list = value.get("data").or_else(|| value.get("models")).unwrap_or(value).as_array()?;
    Some(
        list.iter()
            .filter_map(|item| {
                item.as_str()
                    .or_else(|| ["id", "name", "slug"].iter().find_map(|k| item.get(k).and_then(Value::as_str)))
            })
            .map(|id| id.strip_prefix("models/").unwrap_or(id).to_owned())
            .collect(),
    )
}

struct ModelList {
    models: Vec<String>,
    versioned: bool,
    problem: Option<String>,
    rejected: bool,
    responded: bool,
}

async fn list_models(client: &HttpClient, base: &str, key: &str) -> Result<ModelList, String> {
    let shared = auth_headers(Protocol::Messages, key);
    // Google rejects an API key sent as a Bearer token, so its path gets its own header only.
    let google = auth_headers(Protocol::Gemini, key);
    // 有的服务商把版本号放在别处，预设里写着。
    let v1 = known(base).map(|p| p.prefix(Protocol::Chat)).filter(|prefix| !prefix.is_empty());
    let v1 = v1.map_or_else(|| format!("{base}/v1/models"), |prefix| format!("{prefix}/models"));
    let urls = [v1, format!("{base}/models"), format!("{base}/v1beta/models")];
    // All at once, so a silent upstream costs one timeout and not three.
    let (v1, bare, v1beta) = tokio::join!(
        exchange(client, Method::GET, &urls[0], shared.clone(), Bytes::new(), PROBE_TIMEOUT),
        exchange(client, Method::GET, &urls[1], shared.clone(), Bytes::new(), PROBE_TIMEOUT),
        exchange(client, Method::GET, &urls[2], google, Bytes::new(), PROBE_TIMEOUT),
    );
    let mut out = ModelList {
        models: Vec::new(),
        versioned: ends_with_version(base),
        problem: None,
        rejected: false,
        responded: false,
    };
    let mut unreachable = None;
    for (sent, versioned) in [(v1, false), (bare, true), (v1beta, false)] {
        let problem = match sent {
            Ok(reply) => {
                out.responded = true;
                out.rejected |= reply.status == 401;
                let parsed = if reply.ok() { reply.json().as_ref().and_then(parse_models) } else { None };
                if let Some(models) = parsed {
                    out.models = models;
                    out.versioned = versioned;
                    out.problem = None;
                    return Ok(out);
                }
                if reply.truncated {
                    "响应超过 4 MiB".to_owned()
                } else if reply.ok() {
                    "不是模型列表".to_owned()
                } else {
                    reply.describe(key)
                }
            }
            Err(failure) => {
                if failure.connect {
                    unreachable.get_or_insert_with(|| failure.message.clone());
                }
                failure.message
            }
        };
        if out.problem.is_none() {
            out.problem = Some(problem);
        }
    }
    match unreachable {
        Some(message) if !out.responded => Err(format!("无法连接上游：{message}")),
        _ => Ok(out),
    }
}

fn pick_model(protocol: Protocol, models: &[String]) -> Option<&str> {
    let chat = || {
        models.iter().filter(|m| {
            let lower = m.to_ascii_lowercase();
            !NON_CHAT_MARKS.iter().any(|mark| lower.contains(mark))
        })
    };
    let family = match protocol {
        Protocol::Messages => Some("claude"),
        Protocol::Gemini => Some("gemini"),
        Protocol::Chat | Protocol::Responses => None,
    };
    family
        .and_then(|f| chat().find(|m| m.rsplit('/').next().is_some_and(|name| name.starts_with(f))))
        .or_else(|| chat().next())
        .map(String::as_str)
}

fn endpoint_url(protocol: Protocol, prefix: &str, model: Option<&str>) -> String {
    match protocol {
        Protocol::Chat => format!("{prefix}/chat/completions"),
        Protocol::Responses => format!("{prefix}/responses"),
        Protocol::Messages => format!("{prefix}/messages"),
        Protocol::Gemini => format!("{prefix}/models/{}:generateContent", model.unwrap_or("gemini-2.5-flash")),
    }
}

/// 地址以 `base` 开头，并且正好断在一段的末尾。
fn under(url: &str, base: &str) -> bool {
    url.strip_prefix(base).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// 用户填的地址属于哪个预设。
fn known(base: &str) -> Option<&'static Preset> {
    presets().iter().find(|p| {
        let own = |protocol| !p.prefix(protocol).is_empty() && under(p.prefix(protocol), base);
        !p.base_url.is_empty() && (under(base, &p.base_url) || Protocol::ALL.into_iter().any(own))
    })
}

/// 可能的前缀，至多两个。预设里有的只信预设。
fn prefixes(protocol: Protocol, base: &str, versioned: bool) -> Vec<String> {
    if let Some(prefix) = known(base).map(|p| p.prefix(protocol)).filter(|prefix| !prefix.is_empty()) {
        return vec![prefix.to_owned()];
    }
    let openai = if versioned { "" } else { "/v1" };
    match protocol {
        Protocol::Chat | Protocol::Responses => vec![format!("{base}{openai}")],
        Protocol::Messages => vec![format!("{base}/v1"), format!("{base}/anthropic/v1")],
        Protocol::Gemini => vec![format!("{base}/v1beta")],
    }
}

struct Candidate {
    prefix: String,
    verdict: Verdict,
    note: String,
}

struct Probed {
    candidates: Vec<Candidate>,
    responded: bool,
}

async fn probe(
    client: &HttpClient,
    protocol: Protocol,
    base: &str,
    versioned: bool,
    model: Option<&str>,
    key: &str,
) -> Probed {
    let headers = auth_headers(protocol, key);
    let one = |prefix: String| {
        let headers = &headers;
        async move {
            let url = endpoint_url(protocol, &prefix, model);
            let body = Bytes::from_static(b"{}");
            match exchange(client, Method::POST, &url, headers.clone(), body, PROBE_TIMEOUT).await {
                Ok(reply) => {
                    let verdict = classify(reply.status, &reply.content_type, &reply.body);
                    let note = match verdict {
                        Verdict::Yes => "接口校验了请求字段".to_owned(),
                        Verdict::BadKey => "该端点拒绝了密钥".to_owned(),
                        Verdict::No | Verdict::Unsure => reply.describe(key),
                    };
                    (Candidate { prefix, verdict, note }, true)
                }
                Err(failure) => {
                    let note = failure.message;
                    (Candidate { prefix, verdict: Verdict::Unsure, note }, false)
                }
            }
        }
    };
    let mut list = prefixes(protocol, base, versioned).into_iter();
    let first = list.next();
    let second = list.next();
    let (a, b) = tokio::join!(
        async {
            match first {
                Some(p) => Some(one(p).await),
                None => None,
            }
        },
        async {
            match second {
                Some(p) => Some(one(p).await),
                None => None,
            }
        },
    );
    let mut probed = Probed { candidates: Vec::new(), responded: false };
    for (candidate, responded) in a.into_iter().chain(b) {
        probed.responded |= responded;
        probed.candidates.push(candidate);
    }
    probed
}

async fn generate(client: &HttpClient, protocol: Protocol, prefix: &str, model: &str, key: &str) -> Sent {
    generate_with(client, protocol, prefix, model, &auth_headers(protocol, key)).await
}

async fn generate_with(
    client: &HttpClient,
    protocol: Protocol,
    prefix: &str,
    model: &str,
    headers: &HeaderMap,
) -> Sent {
    let messages = json!([{"role": "user", "content": "hi"}]);
    let body = match protocol {
        Protocol::Chat | Protocol::Messages => {
            json!({"model": model, "messages": messages, "max_tokens": 16})
        }
        Protocol::Responses => json!({"model": model, "input": "hi", "max_output_tokens": 16}),
        Protocol::Gemini => json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "generationConfig": {"maxOutputTokens": 16}
        }),
    };
    let url = endpoint_url(protocol, prefix, Some(model));
    let post = |body: Value| {
        let bytes = Bytes::from(body.to_string());
        exchange(client, Method::POST, &url, headers.clone(), bytes, GENERATE_TIMEOUT)
    };
    let reply = post(body).await?;
    // Some models reject the usual output limit field; retry once in the form they accept.
    let rejects = |field: &str| reply.status == 400 && String::from_utf8_lossy(&reply.body).contains(field);
    match protocol {
        Protocol::Chat if rejects("max_completion_tokens") => {
            post(json!({"model": model, "messages": messages, "max_completion_tokens": 16})).await
        }
        Protocol::Responses if rejects("max_output_tokens") => post(json!({"model": model, "input": "hi"})).await,
        _ => Ok(reply),
    }
}

struct Resolved {
    endpoint: Endpoint,
    reply: Option<Reply>,
}

async fn resolve(client: &HttpClient, protocol: Protocol, probed: &Probed, model: Option<&str>, key: &str) -> Resolved {
    let done = |status, prefix: &str, reason: String, reply| Resolved {
        endpoint: Endpoint { protocol, status, prefix: prefix.to_owned(), reason, manual: false },
        reply,
    };
    if let Some(c) = probed.candidates.iter().find(|c| c.verdict == Verdict::Yes) {
        return done(Availability::Yes, &c.prefix, c.note.clone(), None);
    }
    let mut unknown: Option<(&str, String)> = None;
    let mut refused: Option<(&str, String)> = None;
    for candidate in &probed.candidates {
        let prefix = candidate.prefix.as_str();
        if candidate.verdict != Verdict::Unsure {
            continue;
        }
        let Some(model) = model else {
            unknown.get_or_insert((prefix, format!("无可用模型名，未确认（{}）", candidate.note)));
            continue;
        };
        match generate(client, protocol, prefix, model, key).await {
            Ok(reply) if reply.ok() => {
                let reason = format!("试发请求成功（{model}）");
                return done(Availability::Yes, prefix, reason, Some(reply));
            }
            // 密钥、余额和限流的问题说明不了支不支持这个协议。
            Ok(reply) if (200..500).contains(&reply.status) && !matches!(reply.status, 401..=403 | 408 | 429) => {
                refused.get_or_insert((prefix, reply.describe(key)));
            }
            Ok(reply) => {
                unknown.get_or_insert((prefix, reply.describe(key)));
            }
            Err(failure) => {
                unknown.get_or_insert((prefix, failure.message));
            }
        }
    }
    if let Some((prefix, reason)) = unknown {
        return done(Availability::Unknown, prefix, reason, None);
    }
    if let Some((prefix, reason)) = refused {
        return done(Availability::No, prefix, reason, None);
    }
    match probed.candidates.first() {
        Some(c) => done(Availability::No, &c.prefix, c.note.clone(), None),
        None => done(Availability::No, "", "没有可探测的地址".to_owned(), None),
    }
}

fn input_tokens(protocol: Protocol, body: &Value) -> Option<u64> {
    let at = |pointer: &str| body.pointer(pointer).and_then(Value::as_u64);
    match protocol {
        Protocol::Chat => at("/usage/prompt_tokens"),
        Protocol::Responses => at("/usage/input_tokens"),
        Protocol::Messages => at("/usage/input_tokens").map(|input| {
            input
                .saturating_add(at("/usage/cache_creation_input_tokens").unwrap_or(0))
                .saturating_add(at("/usage/cache_read_input_tokens").unwrap_or(0))
        }),
        Protocol::Gemini => at("/usageMetadata/promptTokenCount"),
    }
}

fn amount(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
}

async fn balance(client: &HttpClient, base: &str, key: &str) -> Vec<Quota> {
    let headers = auth_headers(Protocol::Chat, key);
    let get = |url: String| {
        let headers = &headers;
        async move {
            exchange(client, Method::GET, &url, headers.clone(), Bytes::new(), PROBE_TIMEOUT)
                .await
                .ok()
                .filter(Reply::ok)
                .and_then(|r| r.json())
        }
    };
    let (deepseek, sub2api) = tokio::join!(get(format!("{base}/user/balance")), get(format!("{base}/v1/usage")));
    if let Some(body) = deepseek {
        let quota: Vec<Quota> = body
            .get("balance_infos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|info| {
                let total = info.get("total_balance").and_then(amount)?;
                let currency = info.get("currency").and_then(Value::as_str).unwrap_or("?");
                Some(Quota { label: format!("账户余额 · {currency}"), value: format!("{total:.2}") })
            })
            .collect();
        if !quota.is_empty() {
            return quota;
        }
    }
    let Some(body) = sub2api else {
        return Vec::new();
    };
    let Some(left) = body.get("remaining").or_else(|| body.get("balance")).and_then(amount) else {
        return Vec::new();
    };
    let unit = body.get("unit").and_then(Value::as_str).unwrap_or("USD");
    // sub2api reports -1 for a subscription without a limit.
    let value = if left < 0.0 { "不限".to_owned() } else { format!("{left:.2}") };
    vec![Quota { label: format!("剩余额度 · {unit}"), value }]
}

/// 先看域名，再看模型名。认不出是 `other`。
fn vendor(host: &str, models: &[String]) -> &'static str {
    let starts = |p: &Preset, model: &String| p.models.iter().any(|start| model.starts_with(start.as_str()));
    let on_host = |p: &&Preset| {
        p.hosts.iter().any(|h| host.strip_suffix(h.as_str()).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
    };
    let marked = |p: &&Preset| p.marks.iter().any(|mark| models.iter().any(|m| m.contains(mark.as_str())));
    let all = |p: &&Preset| !models.is_empty() && models.iter().all(|m| starts(p, m));
    let mut found = presets().iter().find(on_host);
    found = found.or_else(|| presets().iter().find(marked));
    found = found.or_else(|| presets().iter().find(all));
    found.map_or("other", |p| p.id.as_str())
}

/// 用渠道已有的地址测一把密钥。先取模型列表；列表看不出密钥对不对时才发一个最小请求，会计费。
/// `apply` 往请求里放凭据，和转发时放的一样。
pub(crate) async fn check_key(
    client: &HttpClient,
    channel: &Channel,
    apply: impl Fn(Protocol, &mut HeaderMap),
) -> Result<String, String> {
    let own = channel.discovery.endpoints.iter().filter(|e| e.status != Availability::No && !e.prefix.is_empty());
    let own = own.map(|e| (e.protocol, e.prefix.trim_end_matches('/')));
    let default =
        preset(&channel.preset).into_iter().flat_map(|p| Protocol::ALL.map(|protocol| (protocol, p.prefix(protocol))));
    let (protocol, prefix) =
        own.chain(default).find(|(_, prefix)| !prefix.is_empty()).ok_or("这个渠道还没有可用的地址，请先检测")?;
    let headers = |keyed: bool| {
        let mut headers = HeaderMap::new();
        if protocol == Protocol::Messages {
            headers.insert(HeaderName::from_static("anthropic-version"), HeaderValue::from_static("2023-06-01"));
        }
        if keyed {
            apply(protocol, &mut headers);
        }
        headers
    };
    let url = format!("{prefix}/models");
    let list = |keyed| exchange(client, Method::GET, &url, headers(keyed), Bytes::new(), PROBE_TIMEOUT);
    // 有些上游不带密钥也给模型列表，所以再不带密钥问一次，两次不一样才算数。
    let (with, without) = tokio::join!(list(true), list(false));
    let with = with.map_err(|failure| failure.message)?;
    if with.status == 401 {
        return Err(format!("密钥被拒绝：{}", with.describe("")));
    }
    if with.ok() && without.is_ok_and(|reply| matches!(reply.status, 401 | 403)) {
        return Ok("密钥可用。只读了模型列表，没有计费".into());
    }
    let models = &channel.discovery.models;
    let aliased = || channel.aliases.values().find(|to| !to.is_empty()).map(String::as_str);
    let model = pick_model(protocol, models).or_else(aliased).ok_or("这个渠道没有模型可以试，请先检测")?;
    let reply = generate_with(client, protocol, prefix, model, &headers(true)).await.map_err(|f| f.message)?;
    if reply.ok() {
        Ok(format!("密钥可用。试发一次 {model} 成功，用时 {} 毫秒", reply.latency_ms))
    } else {
        Err(format!("试发 {model} 失败：{}", reply.describe("")))
    }
}

pub async fn discover(client: &HttpClient, base_url: &str, key: &str) -> Result<Discovery, String> {
    let (base, host) = normalize(base_url)?;
    let key = key.trim();
    if key.is_empty() {
        return Err("密钥不能为空".to_owned());
    }
    if HeaderValue::from_str(key).is_err() {
        return Err("密钥含有非法字符".to_owned());
    }

    let list = list_models(client, &base, key).await?;
    let models = &list.models;
    let [chat, responses, messages, gemini] = Protocol::ALL.map(|p| pick_model(p, models));
    let versioned = list.versioned;
    let (p_chat, p_responses, p_messages, p_gemini, quota) = tokio::join!(
        probe(client, Protocol::Chat, &base, versioned, chat, key),
        probe(client, Protocol::Responses, &base, versioned, responses, key),
        probe(client, Protocol::Messages, &base, versioned, messages, key),
        probe(client, Protocol::Gemini, &base, versioned, gemini, key),
        balance(client, &base, key),
    );
    let probes = [&p_chat, &p_responses, &p_messages, &p_gemini];
    if !list.responded && !probes.iter().any(|p| p.responded) {
        let cause = list.problem.unwrap_or_default();
        return Err(format!("无法连接上游：{cause}"));
    }

    let (r_chat, r_responses, r_messages, r_gemini) = tokio::join!(
        resolve(client, Protocol::Chat, &p_chat, chat, key),
        resolve(client, Protocol::Responses, &p_responses, responses, key),
        resolve(client, Protocol::Messages, &p_messages, messages, key),
        resolve(client, Protocol::Gemini, &p_gemini, gemini, key),
    );
    let mut resolved = [r_chat, r_responses, r_messages, r_gemini];

    // One endpoint refusing the key is not proof the key is wrong: gateways differ in which header they read.
    let key_refused = list.rejected || probes.iter().any(|p| p.candidates.iter().any(|c| c.verdict == Verdict::BadKey));
    if key_refused && !resolved.iter().any(|r| r.endpoint.status == Availability::Yes) {
        return Err("密钥无效：上游返回 401".to_owned());
    }

    let mut hidden_tokens = None;
    let mut latency_ms = None;
    if let Some(first) = resolved.iter_mut().find(|r| r.endpoint.status == Availability::Yes) {
        let protocol = first.endpoint.protocol;
        let sent = match first.reply.take() {
            Some(reply) => Some(Ok(reply)),
            None => match pick_model(protocol, models) {
                Some(model) => Some(generate(client, protocol, &first.endpoint.prefix, model, key).await),
                None => None,
            },
        };
        match sent {
            Some(Ok(reply)) if reply.ok() => {
                latency_ms = Some(reply.latency_ms);
                hidden_tokens = reply
                    .json()
                    .and_then(|body| input_tokens(protocol, &body))
                    .filter(|&n| n > HIDDEN_TOKEN_THRESHOLD)
                    .map(|n| u32::try_from(n).unwrap_or(u32::MAX));
            }
            Some(Ok(reply)) => {
                let why = reply.describe(key);
                first.endpoint.reason.push_str(&format!("；试发请求失败：{why}"));
            }
            Some(Err(failure)) => {
                let why = failure.message;
                first.endpoint.reason.push_str(&format!("；试发请求失败：{why}"));
            }
            None => {}
        }
    }

    if let Some(problem) = &list.problem {
        for r in &mut resolved {
            r.endpoint.reason.push_str(&format!("；模型列表不可用：{problem}"));
        }
    }

    let vendor = vendor(&host, models).to_owned();
    Ok(Discovery {
        base_url: base,
        vendor,
        endpoints: resolved.into_iter().map(|r| r.endpoint).collect(),
        models: list.models,
        quota,
        hidden_tokens,
        latency_ms,
        checked_at_ms: now_ms(),
    })
}
