use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header::{HeaderValue, CONTENT_TYPE};
use hyper::{Method, Request, Uri};
use serde_json::{json, Value};

use crate::types::{Availability, Discovery, Endpoint, Protocol, Quota};
use crate::upstream::HttpClient;

const BODY_CAP: usize = 4 * 1024 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const GENERATE_TIMEOUT: Duration = Duration::from_secs(60);
const HIDDEN_TOKEN_THRESHOLD: u64 = 100;

const KNOWN_SUFFIXES: [&str; 6] =
    ["/chat/completions", "/responses", "/messages", "/models", "/v1", "/v1beta"];
const STATUS_RULES: [(u16, Verdict); 4] =
    [(401, Verdict::BadKey), (404, Verdict::No), (405, Verdict::No), (501, Verdict::No)];
const REQUIRED_FIELDS: [&str; 5] = ["model", "messages", "input", "contents", "max_tokens"];
const NON_CHAT_MARKS: [&str; 10] = [
    "embed", "image", "dall-e", "tts", "whisper", "rerank", "moderation", "audio", "realtime",
    "transcribe",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Yes,
    No,
    BadKey,
    Unsure,
}

fn is_html(content_type: &str, body: &[u8]) -> bool {
    content_type.to_ascii_lowercase().contains("text/html")
        || body.trim_ascii_start().starts_with(b"<")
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
                let short: String = m.replace(key, "***").chars().take(80).collect();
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

fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        text.push_str(": ");
        text.push_str(&inner.to_string());
        source = inner.source();
    }
    text
}

async fn send(
    client: &HttpClient,
    method: Method,
    url: &str,
    headers: &[(&'static str, String)],
    body: Bytes,
    limit: Duration,
) -> Sent {
    let fail = |message: String| Failure { connect: false, message };
    let mut builder = Request::builder().method(method).uri(url);
    for (name, value) in headers {
        builder = builder.header(*name, value.as_str());
    }
    if !body.is_empty() {
        builder = builder.header(CONTENT_TYPE, "application/json");
    }
    let request = builder
        .body(Full::new(body))
        .map_err(|e| fail(format!("请求无法构造：{e}")))?;
    let started = Instant::now();
    let exchange = async {
        let response = client.request(request).await.map_err(|e| Failure {
            connect: e.is_connect(),
            message: format!("请求失败：{}", error_chain(&e)),
        })?;
        let latency_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let mut incoming = response.into_body();
        let mut body = Vec::new();
        let mut truncated = false;
        while let Some(frame) = incoming.frame().await {
            let frame = frame.map_err(|e| fail(format!("读取响应失败：{}", error_chain(&e))))?;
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

fn auth_headers(protocol: Protocol, key: &str) -> Vec<(&'static str, String)> {
    let bearer = ("authorization", format!("Bearer {key}"));
    match protocol {
        Protocol::Messages => vec![
            bearer,
            ("x-api-key", key.to_owned()),
            ("anthropic-version", "2023-06-01".to_owned()),
        ],
        Protocol::Gemini => vec![("x-goog-api-key", key.to_owned())],
        Protocol::Chat | Protocol::Responses => vec![bearer],
    }
}

fn normalize(input: &str) -> Result<(String, String), String> {
    let trimmed = input.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("地址不能为空".to_owned());
    }
    if trimmed.contains(['?', '#']) {
        return Err("地址不能带查询参数或 #".to_owned());
    }
    let mut base = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let authority_start = base.find("://").map_or(0, |i| i + 3);
    while let Some(rest) = KNOWN_SUFFIXES.iter().find_map(|s| base.strip_suffix(s)) {
        let rest = rest.trim_end_matches('/');
        if rest.len() <= authority_start {
            break;
        }
        let keep = rest.len();
        base.truncate(keep);
    }
    let uri: Uri = base.parse().map_err(|e| format!("地址无效：{e}"))?;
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
    let list = value
        .get("data")
        .or_else(|| value.get("models"))
        .unwrap_or(value)
        .as_array()?;
    Some(
        list.iter()
            .filter_map(|item| {
                item.as_str().or_else(|| {
                    ["id", "name", "slug"]
                        .iter()
                        .find_map(|k| item.get(k).and_then(Value::as_str))
                })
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
    let urls = [format!("{base}/v1/models"), format!("{base}/models"), format!("{base}/v1beta/models")];
    // All at once, so a silent upstream costs one timeout and not three.
    let (v1, bare, v1beta) = tokio::join!(
        send(client, Method::GET, &urls[0], &shared, Bytes::new(), PROBE_TIMEOUT),
        send(client, Method::GET, &urls[1], &shared, Bytes::new(), PROBE_TIMEOUT),
        send(client, Method::GET, &urls[2], &google, Bytes::new(), PROBE_TIMEOUT),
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
                let parsed = if reply.ok() {
                    reply.json().as_ref().and_then(parse_models)
                } else {
                    None
                };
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
        .and_then(|f| {
            chat().find(|m| m.rsplit('/').next().is_some_and(|name| name.starts_with(f)))
        })
        .or_else(|| chat().next())
        .map(String::as_str)
}

fn endpoint_url(protocol: Protocol, prefix: &str, model: Option<&str>) -> String {
    match protocol {
        Protocol::Chat => format!("{prefix}/chat/completions"),
        Protocol::Responses => format!("{prefix}/responses"),
        Protocol::Messages => format!("{prefix}/messages"),
        Protocol::Gemini => format!(
            "{prefix}/models/{}:generateContent",
            model.unwrap_or("gemini-2.5-flash")
        ),
    }
}

fn prefixes(protocol: Protocol, base: &str, versioned: bool) -> Vec<String> {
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
            match send(client, Method::POST, &url, headers, body, PROBE_TIMEOUT).await {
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

async fn generate(
    client: &HttpClient,
    protocol: Protocol,
    prefix: &str,
    model: &str,
    key: &str,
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
    let headers = auth_headers(protocol, key);
    let post = |body: Value| {
        let bytes = Bytes::from(body.to_string());
        send(client, Method::POST, &url, &headers, bytes, GENERATE_TIMEOUT)
    };
    let reply = post(body).await?;
    // Some models reject the usual output limit field; retry once in the form they accept.
    let rejects = |field: &str| {
        reply.status == 400 && String::from_utf8_lossy(&reply.body).contains(field)
    };
    match protocol {
        Protocol::Chat if rejects("max_completion_tokens") => {
            post(json!({"model": model, "messages": messages, "max_completion_tokens": 16})).await
        }
        Protocol::Responses if rejects("max_output_tokens") => {
            post(json!({"model": model, "input": "hi"})).await
        }
        _ => Ok(reply),
    }
}

struct Resolved {
    endpoint: Endpoint,
    reply: Option<Reply>,
}

async fn resolve(
    client: &HttpClient,
    protocol: Protocol,
    probed: &Probed,
    model: Option<&str>,
    key: &str,
) -> Resolved {
    let done = |status, prefix: &str, reason: String, reply| Resolved {
        endpoint: Endpoint { protocol, status, prefix: prefix.to_owned(), reason },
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
            Ok(reply) if (200..500).contains(&reply.status) => {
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
            send(client, Method::GET, &url, headers, Bytes::new(), PROBE_TIMEOUT)
                .await
                .ok()
                .filter(Reply::ok)
                .and_then(|r| r.json())
        }
    };
    let (deepseek, sub2api) =
        tokio::join!(get(format!("{base}/user/balance")), get(format!("{base}/v1/usage")));
    if let Some(body) = deepseek {
        let quota: Vec<Quota> = body
            .get("balance_infos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|info| {
                let total = info.get("total_balance").and_then(amount)?;
                let currency = info.get("currency").and_then(Value::as_str).unwrap_or("?");
                Some(Quota {
                    label: format!("账户余额 · {currency}"),
                    value: format!("{total:.2}"),
                })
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

fn vendor(host: &str, models: &[String]) -> &'static str {
    const HOSTS: [(&str, &str); 5] = [
        ("deepseek.com", "deepseek"),
        ("api.openai.com", "openai"),
        ("chatgpt.com", "codex"),
        ("anthropic.com", "anthropic"),
        ("googleapis.com", "gemini"),
    ];
    if let Some((_, name)) = HOSTS.iter().find(|(domain, _)| host.ends_with(domain)) {
        return *name;
    }
    if models.iter().any(|m| m.contains("codex")) {
        return "codex";
    }
    let all = |starts: &[&str]| {
        !models.is_empty() && models.iter().all(|m| starts.iter().any(|s| m.starts_with(s)))
    };
    if all(&["deepseek"]) {
        "deepseek"
    } else if all(&["claude"]) {
        "anthropic"
    } else if all(&["gemini"]) {
        "gemini"
    } else if all(&["gpt", "o1", "o3", "o4"]) {
        "openai"
    } else {
        "other"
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
    let key_refused = list.rejected
        || probes
            .iter()
            .any(|p| p.candidates.iter().any(|c| c.verdict == Verdict::BadKey));
    if key_refused && !resolved.iter().any(|r| r.endpoint.status == Availability::Yes) {
        return Err("密钥无效：上游返回 401".to_owned());
    }

    let mut hidden_tokens = None;
    let mut latency_ms = None;
    if let Some(first) = resolved
        .iter_mut()
        .find(|r| r.endpoint.status == Availability::Yes)
    {
        let protocol = first.endpoint.protocol;
        let sent = match first.reply.take() {
            Some(reply) => Some(Ok(reply)),
            None => match pick_model(protocol, models) {
                Some(model) => {
                    Some(generate(client, protocol, &first.endpoint.prefix, model, key).await)
                }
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
    let checked_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("系统时间异常：{e}"))?
        .as_millis() as i64;
    Ok(Discovery {
        base_url: base,
        vendor,
        endpoints: resolved.into_iter().map(|r| r.endpoint).collect(),
        models: list.models,
        quota,
        hidden_tokens,
        latency_ms,
        checked_at_ms,
    })
}
