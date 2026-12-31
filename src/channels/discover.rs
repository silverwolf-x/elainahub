//! 渠道预设与上游协议、模型探测。
use std::collections::{BTreeMap, HashMap};
use std::pin::pin;
use std::sync::OnceLock;
use std::time::Duration;

use bytes::Bytes;
use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Uri};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use crate::accounts::{KeyCheck, OAUTH_BETA, oauth};
use crate::config::{Channel, private_url};
use crate::forward::compact;
use crate::forward::relay::Log;
use crate::forward::upstream::HttpClient;
use crate::now_ms;
use crate::routing::rules;
use crate::said::{self, Said};
use crate::store::ledger::{self, Payer};
use crate::store::parse::usage_of;
use crate::types::{
    AccountKind, Availability, Discovery, Endpoint, Fault, Protocol, Usage, UsageState, WebSearchModels,
};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/presets.rs"));
}

/// API 密钥放在哪个头里。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthHeader {
    Bearer,
    Bedrock,
    XApiKey,
    XGoogApiKey,
}

/// 每种协议的完整前缀。空串沿用自动探测，`off` 跳过探测。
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
    /// 一个写法，或者按语言给几份，写法同插件清单。
    pub name: Value,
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
    /// 官方渠道的厂商，写法同价表的 `vendor`。中转和不认识的地址留空。
    pub vendor: String,
    pub allow_private: bool,
    /// 没写时按协议来，拿不准就两个头都发。
    pub auth_header: Option<AuthHeader>,
    pub endpoints: Prefixes,
    /// 转换插件要知道的怪癖。
    pub quirks: Map<String, Value>,
    /// 这家后端对生成请求正文的硬要求。
    pub forced: Forced,
}

/// 正文顶层必须是什么样。
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Forced {
    pub set: Map<String, Value>,
    pub drop: Vec<String>,
    /// 客户端没给才补的值。
    pub default: Map<String, Value>,
    /// 这个字段没给时，填客户端请求头里带来的会话编号；没带就不写。
    pub session: String,
    /// 这个字段是字符串时，包成只有一条 user 消息的列表。
    pub as_message: String,
}

impl Forced {
    /// 会不会改到推理强度。O(字段数)。
    pub(crate) fn touches_effort(&self) -> bool {
        let holds = |key: &str| matches!(key, "reasoning" | "reasoning_effort" | "output_config" | "generationConfig" | "generation_config");
        let writes = |value: &Value| value.is_string() || value.get("effort").is_some()
            || value.get("thinkingLevel").is_some() || value.pointer("/thinkingConfig/thinkingLevel").is_some();
        self.set.keys().chain(&self.drop).any(|key| holds(key))
            || self.default.iter().any(|(key, value)| holds(key) && writes(value))
    }

    /// 改成合要求的正文；本来就合要求时是 `None`，原文一个字节都不动。读不懂的也原样发，由上游报错。
    /// 时间和空间 O(正文字节数)。
    pub(crate) fn apply(&self, body: &[u8], session: Option<&[u8]>) -> Option<Vec<u8>> {
        let mut all: BTreeMap<String, Box<RawValue>> = serde_json::from_slice(body)
            .inspect_err(|e| log::warn!("强制参数未应用，正文解析失败：{}:{}", e.line(), e.column()))
            .ok()?;
        let mut changed = false;
        for key in &self.drop {
            changed |= all.remove(key).is_some();
        }
        for (key, value) in &self.set {
            let wanted = value.to_string();
            if all.get(key).is_none_or(|old| old.get() != wanted) {
                all.insert(key.clone(), RawValue::from_string(wanted).expect("serialized JSON value"));
                changed = true;
            }
        }
        for (key, value) in &self.default {
            if !all.contains_key(key) {
                all.insert(key.clone(), RawValue::from_string(value.to_string()).expect("serialized JSON default"));
                changed = true;
            }
        }
        // 原字符串带着引号和转义整段嵌进去，不解码再编码。
        if let Some(old) = all.get_mut(&self.as_message)
            && old.get().starts_with('"')
        {
            let text = old.get();
            let list = format!(r#"[{{"type":"message","role":"user","content":[{{"type":"input_text","text":{text}}}]}}]"#);
            *old = RawValue::from_string(list).expect("message wrapping a JSON string");
            changed = true;
        }
        // 上游对缓存键限长 64，超长的宁可不写。
        let id = session.and_then(|id| std::str::from_utf8(id).ok()).filter(|id| id.len() <= 64);
        if let Some(id) = id
            && !self.session.is_empty()
            && !all.contains_key(&self.session)
        {
            all.insert(self.session.clone(), RawValue::from_string(Value::from(id).to_string()).expect("serialized session"));
            changed = true;
        }
        changed.then(|| serde_json::to_vec(&all).expect("string keys and validated JSON values"))
    }
}

impl Preset {
    /// 这种语言下的名字，没有就退到英文、默认语言，和网关自己的话同一条规矩。
    pub fn name_in(&self, language: &str) -> &str {
        let pick = || [language, "en", said::DEFAULT].iter().find_map(|one| self.name.get(one)?.as_str());
        self.name.as_str().or_else(pick).unwrap_or_default()
    }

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
    static BY_ID: OnceLock<HashMap<&'static str, &'static Preset>> = OnceLock::new();
    let by_id = BY_ID.get_or_init(|| presets().iter().map(|preset| (preset.id.as_str(), preset)).collect());
    by_id.get(id).copied()
}

/// `reasoning.toml` 里的一条：哪家要回传历史思考，和交给转换插件的写法。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Replay {
    model: String,
    pub(crate) preset: Option<String>,
    pub(crate) quirks: Map<String, Value>,
}

/// 上游怎么收历史思考。先看渠道预设，再看型号名，都对不上就不用回传。时间 O(型号长度)。
pub(crate) fn replay(provider: &str, model: &str) -> Option<&'static Replay> {
    static ALL: OnceLock<Vec<Replay>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let mut file: HashMap<String, Vec<Replay>> = toml_edit::de::from_str(include_str!("reasoning.toml"))
            .unwrap_or_else(|e| panic!("src/channels/reasoning.toml 写错了：{e}"));
        file.remove("rule").expect("reasoning.toml 要有 rule")
    });
    all.iter().find(|rule| rule.preset.as_deref() == Some(provider)).or_else(|| {
        let model = model.to_ascii_lowercase();
        all.iter().find(|rule| model.contains(&rule.model))
    })
}

const BODY_CAP: usize = 4 * 1024 * 1024;
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const GENERATE_TIMEOUT: Duration = Duration::from_secs(60);
/// 最常见的模型列表地址这么久没答，就把另外两个也问了。
const LIST_WAIT: Duration = Duration::from_secs(1);

/// 完整端点的结尾，长的在前。
const ENDPOINT_SUFFIXES: [&str; 6] =
    ["/chat/completions", "/completions", "/responses", "/messages", "/embeddings", "/models"];
const VERSION_SUFFIXES: [&str; 2] = ["/v1", "/v1beta"];
const REQUIRED_FIELDS: [&str; 5] = ["model", "messages", "input", "contents", "max_tokens"];
const NON_CHAT_MARKS: [&str; 10] =
    ["embed", "image", "dall-e", "tts", "whisper", "rerank", "moderation", "audio", "realtime", "transcribe"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Yes,
    No,
    BadKey(u16),
    Unsure,
}

fn is_html(content_type: &str, body: &[u8]) -> bool {
    content_type.to_ascii_lowercase().contains("text/html") || body.trim_ascii_start().starts_with(b"<")
}

pub fn classify(status: u16, content_type: &str, body: &[u8]) -> Verdict {
    if rules::bad_key(status, body) {
        return Verdict::BadKey(status);
    }
    if matches!(status, 404 | 405 | 501) || is_html(content_type, body) {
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

pub(crate) struct Reply {
    pub(crate) status: u16,
    content_type: String,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Bytes,
    truncated: bool,
    latency_ms: u32,
}

impl Reply {
    pub(crate) fn ok(&self) -> bool {
        (200..300).contains(&self.status) && !is_html(&self.content_type, &self.body)
    }

    /// 只说回了什么，不带上游的原话。
    fn brief(&self) -> Said {
        let page = is_html(&self.content_type, &self.body);
        Said::new(if page { "detect.page" } else { "detect.http" }).with("status", self.status)
    }

    pub(crate) fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    pub(crate) fn describe(&self, key: &str) -> Said {
        if (300..400).contains(&self.status) {
            return Said::new("detect.redirect").with("status", self.status);
        }
        if is_html(&self.content_type, &self.body) {
            return self.brief();
        }
        let message = self.json().and_then(|v| {
            ["/error/message", "/error", "/message", "/detail"]
                .iter()
                .find_map(|p| v.pointer(p).and_then(Value::as_str).map(str::to_owned))
        });
        match message {
            Some(m) => {
                let shown = if key.is_empty() { m } else { m.replace(key, "***") };
                let mut short: String = shown.chars().take(80).collect();
                // 密钥可能正好跨在截断处，剩半截就遮不住了，所以截断处的半个词不要。
                if short.len() < shown.len() {
                    short.truncate(short.trim_end_matches(|c: char| c.is_ascii_graphic()).len());
                }
                if short.is_empty() {
                    return self.brief();
                }
                Said::new("detect.http_said").with("status", self.status).with("detail", short)
            }
            None => self.brief(),
        }
    }
}

pub(crate) struct Failure {
    connect: bool,
    /// 没连上是因为这个代理。
    proxy: Option<String>,
    pub(crate) status: u16,
    pub(crate) message: Said,
}

type Sent = Result<Reply, Failure>;

fn bad_url() -> Failure {
    Failure { connect: false, proxy: None, status: 0, message: Said::new("detect.address_chars") }
}

/// 花钱的要带 `log`。
pub(crate) async fn exchange(
    client: &HttpClient,
    method: Method,
    url: &str,
    mut headers: HeaderMap,
    body: Bytes,
    limit: Duration,
    log: Option<&mut Log>,
) -> Sent {
    if !body.is_empty() {
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    }
    let request = Request::builder().method(method).uri(url).body(body.into());
    let mut request = request.map_err(|_| bad_url())?;
    *request.headers_mut() = headers;
    let got = ledger::send(client, request, limit, BODY_CAP, log).await;
    if let Some(message) = got.error {
        return Err(Failure { connect: got.unreachable, proxy: got.proxy, status: got.status, message });
    }
    let content_type = got.headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
    let (truncated, latency_ms) = (!got.whole, got.head_ms);
    Ok(Reply { status: got.status, content_type, headers: got.headers, body: got.body, truncated, latency_ms })
}

/// 密钥已经在 `discover` 开头查过，都能放进请求头。Claude 的 OAuth 令牌对哪个协议都只放 Bearer。
pub(crate) fn auth_headers(protocol: Protocol, key: &str) -> HeaderMap {
    let bearer = ("authorization", format!("Bearer {key}"));
    let signed_in = oauth::claude_token(key);
    let all = match protocol {
        Protocol::Messages if signed_in => {
            vec![bearer, ("anthropic-beta", OAUTH_BETA.to_owned()), ("anthropic-version", "2023-06-01".to_owned())]
        }
        Protocol::Messages => {
            vec![bearer, ("x-api-key", key.to_owned()), ("anthropic-version", "2023-06-01".to_owned())]
        }
        Protocol::Gemini if !signed_in => vec![("x-goog-api-key", key.to_owned())],
        _ => vec![bearer],
    };
    let parsed = all.into_iter().filter_map(|(name, value)| Some((HeaderName::from_static(name), value.parse().ok()?)));
    parsed.collect()
}

/// 整理好的地址和它的主机名。不带协议时本机和内网用 http，其余用 https；结尾的版本段和完整端点去掉。
pub(crate) fn normalize(input: &str) -> Result<(String, String), Said> {
    tidy(input, &VERSION_SUFFIXES)
}

/// 手写的接口地址：和 `normalize` 一样，但版本段保留。
pub(crate) fn normalize_endpoint(input: &str) -> Result<(String, String), Said> {
    tidy(input, &[])
}

fn tidy(input: &str, versions: &[&str]) -> Result<(String, String), Said> {
    let trimmed = input.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(Said::new("error.address_missing"));
    }
    if trimmed.contains(['?', '#']) {
        return Err(Said::new("detect.address_query"));
    }
    let mut base = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        let plain = format!("http://{trimmed}");
        if private_url(&plain) { plain } else { format!("https://{trimmed}") }
    };
    // Gemini 的完整端点带模型名：`/models/{模型}:generateContent`。
    if let Some(at) = base.rfind("/models/")
        && base[at + "/models/".len()..].split_once(':').is_some_and(|(_, verb)| verb.ends_with("Content"))
    {
        base.truncate(at);
    }
    let authority_start = base.find("://").map_or(0, |i| i + 3);
    while let Some(rest) = ENDPOINT_SUFFIXES.iter().chain(versions).find_map(|s| base.strip_suffix(s)) {
        let rest = rest.trim_end_matches('/');
        if rest.len() <= authority_start {
            break;
        }
        let keep = rest.len();
        base.truncate(keep);
    }
    let uri: Uri = base.parse().map_err(|_| Said::new("detect.address_form"))?;
    // The address is stored and shown in clear text, so a password must not hide in it.
    if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err(Said::new("config.url_login"));
    }
    match (uri.scheme_str(), uri.host()) {
        (Some("http" | "https"), Some(host)) if !host.is_empty() => {
            let host = host.to_ascii_lowercase();
            Ok((base, host))
        }
        _ => Err(Said::new("config.url_scheme")),
    }
}

fn ends_with_version(base: &str) -> bool {
    base.rsplit('/')
        .next()
        .and_then(|segment| segment.strip_prefix('v'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn parse_models(value: &Value, prefix: &str) -> Option<(Vec<String>, Option<WebSearchModels>)> {
    let list = value.get("data").or_else(|| value.get("models")).unwrap_or(value).as_array()?;
    let mut models = Vec::new();
    let mut search: BTreeMap<String, bool> = BTreeMap::new();
    for item in list {
        let id = item.as_str().or_else(|| ["id", "name", "slug"].iter().find_map(|k| item.get(k).and_then(Value::as_str)));
        let Some(id) = id else { continue };
        if item.get("type").and_then(Value::as_str) == Some("model")
            && item.get("id").and_then(Value::as_str) == Some(id)
            && let Some(supported) = item.pointer("/capabilities/server_tools/web_search/supported").and_then(Value::as_bool)
        {
            search.entry(id.to_owned()).and_modify(|known| *known &= supported).or_insert(supported);
        }
        models.push(id.strip_prefix("models/").unwrap_or(id).to_owned());
    }
    let search = (!search.is_empty()).then(|| WebSearchModels { prefix: prefix.to_owned(), models: search });
    Some((models, search))
}

/// 没检测成的原因。
pub(crate) struct Broken {
    pub(crate) cause: Fault,
    pub(crate) why: Said,
    /// 超时、连不上、上游出错这类，过一会儿可能就好。地址或密钥不对就不是。
    pub(crate) again: bool,
}

impl Broken {
    /// 过一会儿再试。
    pub(crate) fn later(cause: Fault, why: impl Into<Said>) -> Broken {
        Broken { cause, why: why.into(), again: true }
    }

    /// 再试也一样，要等人改。
    pub(crate) fn fixed(cause: Fault, why: Said) -> Broken {
        Broken { cause, why, again: false }
    }

    fn unreachable(proxy: Option<String>, why: Said) -> Broken {
        Broken::later(proxy.map_or(Fault::Unreachable, Fault::Proxy), Said::new("detect.unreachable").with("why", why))
    }
}

impl From<Broken> for Said {
    fn from(broken: Broken) -> Said {
        broken.why
    }
}

/// 同样的话只留一句。
fn add(all: &mut Vec<Said>, one: Said) {
    if !all.contains(&one) {
        all.push(one);
    }
}

struct ModelList {
    models: Vec<String>,
    messages_web_search: Option<WebSearchModels>,
    versioned: bool,
    problem: Option<Said>,
    /// 列表没拿到，但只是暂时的：超时、限流或上游出错。
    flaky: Option<Said>,
    /// 几个地址各回了什么。
    said: Vec<Said>,
    rejected: Option<u16>,
    responded: bool,
}

fn listed(sent: &Sent, url: &str) -> Option<(Vec<String>, Option<WebSearchModels>)> {
    let value = sent.as_ref().ok().filter(|reply| reply.ok())?.json()?;
    parse_models(&value, url.strip_suffix("/models")?)
}

/// 优先问 Chat 模型列表。Bedrock Mantle 只使用官方模型列表地址。
async fn list_models(client: &HttpClient, base: &str, key: &str) -> Result<ModelList, Broken> {
    // 检测的第一步，后面的探测和试发都在它之后。
    oauth::refuse_refresh(key).map_err(|why| Broken::fixed(Fault::Key, why))?;
    let preset = known(base);
    let mantle = preset.is_some_and(|p| p.id == "bedrock");
    let official = preset.filter(|p| !matches!(p.prefix(Protocol::Chat), "" | "off"));
    let v1 = official.map_or_else(|| format!("{base}/v1/models"), |p| format!("{}/models", p.prefix(Protocol::Chat)));
    let list_protocol = if official.is_some_and(|p| matches!(p.auth_header, Some(AuthHeader::Bearer | AuthHeader::Bedrock))) {
        Protocol::Chat
    } else {
        Protocol::Messages
    };
    let shared = auth_headers(list_protocol, key);
    let urls = [v1, format!("{base}/models"), format!("{base}/v1beta/models")];
    let mut out = ModelList {
        models: Vec::new(),
        messages_web_search: None,
        versioned: ends_with_version(base),
        problem: None,
        flaky: None,
        said: Vec::new(),
        rejected: None,
        responded: false,
    };
    let mut v1 = pin!(exchange(client, Method::GET, &urls[0], shared.clone(), Bytes::new(), PROBE_TIMEOUT, None));
    let mut others = pin!(async {
        if mantle {
            return (None, None);
        }
        let gemini = async {
            if preset.is_some_and(|p| p.prefix(Protocol::Gemini) == "off") {
                return None;
            }
            // Google 拒绝用 Bearer 传 API key。
            let headers = auth_headers(Protocol::Gemini, key);
            Some(exchange(client, Method::GET, &urls[2], headers, Bytes::new(), PROBE_TIMEOUT, None).await)
        };
        tokio::join!(
            async { Some(exchange(client, Method::GET, &urls[1], shared, Bytes::new(), PROBE_TIMEOUT, None).await) },
            gemini,
        )
    });
    let mut early = None;
    let v1 = match tokio::time::timeout(LIST_WAIT, &mut v1).await {
        Ok(sent) => sent,
        Err(_) => loop {
            tokio::select! {
                sent = &mut v1 => break sent,
                both = &mut others, if early.is_none() => early = Some(both),
            }
        },
    };
    if let Some((models, web_search)) = listed(&v1, &urls[0]) {
        out.models = models;
        out.messages_web_search = web_search;
        out.versioned = false;
        out.responded = true;
        return Ok(out);
    }
    let (bare, v1beta) = match early {
        Some(both) => both,
        None => others.await,
    };
    let mut unreachable = None;
    let mut forbidden = false;
    for (sent, versioned, url) in [(Some(v1), false, &urls[0]), (bare, true, &urls[1]), (v1beta, false, &urls[2])] {
        let Some(sent) = sent else { continue };
        let parsed = listed(&sent, url);
        let flaky;
        let problem = match sent {
            Ok(reply) => {
                out.responded = true;
                if rules::bad_key(reply.status, &reply.body) {
                    out.rejected = Some(reply.status);
                }
                forbidden |= reply.status == 403;
                flaky = matches!(reply.status, 408 | 429 | 500 | 502..=599);
                if let Some((models, web_search)) = parsed {
                    out.models = models;
                    out.messages_web_search = web_search;
                    out.versioned = versioned;
                    out.problem = None;
                    out.flaky = None;
                    out.said.clear();
                    return Ok(out);
                }
                add(&mut out.said, reply.brief());
                if reply.truncated {
                    Said::new("detect.too_big")
                } else if reply.ok() {
                    Said::new("detect.not_models")
                } else {
                    reply.describe(key)
                }
            }
            Err(failure) => {
                if failure.connect {
                    unreachable.get_or_insert_with(|| (failure.proxy, failure.message.clone()));
                }
                flaky = true;
                failure.message
            }
        };
        if flaky && out.flaky.is_none() {
            out.flaky = Some(problem.clone());
        }
        if out.problem.is_none() {
            out.problem = Some(problem);
        }
    }
    // 密钥不对或没有权限，再试也一样。
    if forbidden || out.rejected.is_some() {
        out.flaky = None;
    }
    match unreachable {
        Some((proxy, message)) if !out.responded => Err(Broken::unreachable(proxy, message)),
        _ => Ok(out),
    }
}

/// 一把密钥能用的模型，排好序、不重复。没问到就是原因。
pub(crate) async fn key_models(client: &HttpClient, base: &str, key: &str) -> Result<Vec<String>, Said> {
    let found = list_models(client, base, key).await?;
    if let Some(why) = found.problem {
        return Err(why);
    }
    let mut models = found.models;
    models.sort_unstable();
    models.dedup();
    Ok(models)
}

/// 渠道里的登录账号走哪个官方接口，按账号种类定；没有登录账号是空的。
pub(crate) fn login_protocol(channel: &Channel) -> Option<Protocol> {
    channel.accounts.iter().find_map(|a| match a.kind {
        AccountKind::Codex => Some(Protocol::Responses),
        AccountKind::Claude => Some(Protocol::Messages),
        AccountKind::ClientLogin if channel.preset == "anthropic" => Some(Protocol::Messages),
        AccountKind::ClientLogin => Some(Protocol::Responses),
        AccountKind::ApiKey => None,
    })
}

/// 这个渠道列出哪些型号：自己的列表；只有登录账号又没有列表的，用预设的 `login_names`。
/// 只管列出和挑测试模型，选路放行仍看 `channel.discovery`，没列出的官方模型照样能请求。
pub(crate) fn listed_models(channel: &Channel) -> &[String] {
    let own = &channel.discovery.models;
    if !own.is_empty() || channel.has_api_key() {
        return own;
    }
    match login_protocol(channel) {
        None => own,
        Some(_) => login_names(channel),
    }
}

/// 渠道里登录账号对应预设的 `login_names`，没有登录账号是空的。
pub(crate) fn login_names(channel: &Channel) -> &'static [String] {
    let id = match login_protocol(channel) {
        None => return &[],
        Some(Protocol::Responses) => "codex",
        Some(_) => "anthropic",
    };
    preset(id).map(|p| p.login_names.as_slice()).unwrap_or_default()
}

/// 界面和插件看到的型号和接口。只有登录账号时用官方接口，手写的别的接口用不了。
pub(crate) fn shown(channel: &Channel) -> Discovery {
    let mut discovery = channel.discovery.clone();
    if discovery.models.is_empty() {
        discovery.models = listed_models(channel).to_vec();
    }
    let Some(protocol) = login_protocol(channel) else { return discovery };
    let Some(prefix) = oauth::official(AccountKind::ClientLogin, protocol) else { return discovery };
    let keyed = channel.has_api_key();
    discovery.endpoints.retain(|e| keyed && (e.protocol != protocol || e.status == Availability::Yes));
    if discovery.endpoints.iter().all(|e| e.protocol != protocol) {
        discovery.endpoints.push(Endpoint {
            protocol,
            status: Availability::Yes,
            prefix: prefix.to_string(),
            reason: Said::new("detect.login_fixed"),
            manual: false,
        });
    }
    discovery
}

/// 做测试用的模型：价表认识的里面挑最便宜的，都没有价钱才按名字挑。O(型号数)。
pub(crate) fn pick_model<'a>(
    protocol: Protocol,
    models: &'a [String],
    price: &dyn Fn(&str) -> Option<f64>,
) -> Option<&'a str> {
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
    let of = |f: &str, m: &String| m.rsplit('/').next().is_some_and(|name| name.starts_with(f));
    let cheapest = chat()
        .filter(|m| family.is_none_or(|f| of(f, m)))
        .filter_map(|m| price(m).map(|p| (p, m)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, m)| m);
    cheapest.or_else(|| family.and_then(|f| chat().find(|m| of(f, m)))).or_else(|| chat().next()).map(String::as_str)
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

/// Anthropic 的 Chat 兼容层接受请求却忽略 reasoning_effort。
/// https://platform.claude.com/docs/en/api/openai-sdk
pub(crate) fn ignores_effort(protocol: Protocol, url: &str) -> bool {
    protocol == Protocol::Chat && preset("anthropic").is_some_and(|p| under(url, &p.base_url))
}

/// 可能的前缀，至多两个。预设里有的只信预设。
fn prefixes(protocol: Protocol, base: &str, versioned: bool) -> Vec<String> {
    if ignores_effort(protocol, base) {
        return Vec::new();
    }
    match known(base).map(|p| p.prefix(protocol)).unwrap_or_default() {
        "" => {}
        "off" => return Vec::new(),
        prefix => return vec![prefix.to_owned()],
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
    note: Said,
    /// 回了什么。
    said: Option<Said>,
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
            match exchange(client, Method::POST, &url, headers.clone(), body, PROBE_TIMEOUT, None).await {
                Ok(reply) => {
                    let verdict = classify(reply.status, &reply.content_type, &reply.body);
                    let note = match verdict {
                        Verdict::Yes => Said::new("detect.checked"),
                        Verdict::BadKey(_) => Said::new("detect.key_refused"),
                        Verdict::No | Verdict::Unsure => reply.describe(key),
                    };
                    (Candidate { prefix, verdict, note, said: Some(reply.brief()) }, true)
                }
                Err(failure) => {
                    let note = failure.message;
                    (Candidate { prefix, verdict: Verdict::Unsure, note, said: None }, false)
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

/// 问完一句话的结果。
pub(crate) struct Asked {
    /// 请求记录的编号。
    pub(crate) id: u64,
    pub(crate) sent: Sent,
    pub(crate) usage: Usage,
    reported: bool,
}

impl Asked {
    /// 上游计了多少输入 token，含缓存。没有报告用量就是空的。
    pub(crate) fn input(&self) -> Option<u32> {
        let u = &self.usage;
        let all = u.input.saturating_add(u.cache_read).saturating_add(u.cache_write);
        self.reported.then(|| u32::try_from(all).unwrap_or(u32::MAX))
    }
}

/// 往请求里放凭据。
pub(crate) type Apply<'a> = &'a (dyn Fn(Protocol, &mut HeaderMap) + Sync);

/// 问一句 `text`，至多答 `most` 个 token。会计费，每发一次都记在 `payer` 名下。
pub(crate) async fn ask(
    payer: &Payer<'_>,
    client: &HttpClient,
    (protocol, prefix, model): (Protocol, &str, &str),
    (text, most): (&str, u32),
    // 关掉或调低推理的字段，上游不认就去掉。
    off: Option<(&str, Value)>,
    // 后端对正文的硬要求；要求流式时把事件流拼回一段回复。
    forced: Option<&Forced>,
    apply: Apply<'_>,
) -> Asked {
    let messages = json!([{"role": "user", "content": text}]);
    let mut body = match protocol {
        Protocol::Chat | Protocol::Messages => json!({"model": model, "messages": messages, "max_tokens": most}),
        Protocol::Responses => json!({"model": model, "input": text, "max_output_tokens": most}),
        Protocol::Gemini => json!({
            "contents": [{"role": "user", "parts": [{"text": text}]}],
            "generationConfig": {"maxOutputTokens": most}
        }),
    };
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if protocol == Protocol::Messages {
        headers.insert(HeaderName::from_static("anthropic-version"), HeaderValue::from_static("2023-06-01"));
    }
    apply(protocol, &mut headers);
    let url = endpoint_url(protocol, prefix, Some(model.strip_prefix("models/").unwrap_or(model)));
    if url.parse::<Uri>().is_err() {
        // 什么都没发，不开记录，编号是 0。
        return Asked { id: 0, sent: Err(bad_url()), usage: Usage::default(), reported: false };
    }
    let (url, headers) = (&url, &headers);
    let post = |body: Value| async move {
        let mut bytes = Bytes::from(body.to_string());
        if let Some(fixed) = forced.and_then(|f| f.apply(&bytes, None)) {
            bytes = fixed.into();
        }
        let mut headers = headers.clone();
        crate::forward::outgoing::wire_headers(url, Some(bytes.len() as u64), &mut headers);
        let mut log = payer.open(protocol, &url[prefix.len()..], model, &headers, &bytes);
        let mut sent = exchange(client, Method::POST, url, headers, bytes, GENERATE_TIMEOUT, Some(&mut log)).await;
        // 生成探测按上游正文判错，避免把拒绝合成空回答并恢复账号。插件代发仍拿原始响应。
        let rule = log.this().rule;
        if rule != 0 && sent.is_ok() {
            sent = Err(Failure { connect: false, proxy: None, status: 0, message: Said::rule(rule) });
        } else if let Ok(reply) = &mut sent
            && reply.ok()
            && forced.is_some_and(|f| f.set.get("stream").is_some_and(|v| v == true))
            && let Some(whole) = compact::whole(&reply.body)
        {
            reply.body = whole.into();
        }
        let (id, outcome) = (log.record().req.id, log.record().outcome);
        let (usage, state) = usage_of(log.this(), outcome);
        Asked { id, sent, usage, reported: state != UsageState::Missing }
    };
    // Gemini 的推理开关在 generationConfig 里面。
    let inner = |body: &mut Value, key: &str, value: Option<Value>| -> Option<Value> {
        let at = if protocol == Protocol::Gemini { &mut body["generationConfig"] } else { body };
        let fields = at.as_object_mut()?;
        match value {
            Some(value) => fields.insert(key.to_owned(), value),
            None => fields.remove(key),
        }
    };
    let mut on = off.map(|(key, value)| {
        inner(&mut body, key, Some(value));
        key
    });
    let mut asked = post(body.clone()).await;
    // Some models reject the usual output limit field or the reasoning switch; each is fixed once.
    for _ in 0..2 {
        let Some(reply) = asked.sent.as_ref().ok().filter(|reply| reply.status == 400) else { break };
        let why = String::from_utf8_lossy(&reply.body).into_owned();
        let fields = body.as_object_mut();
        if protocol == Protocol::Chat
            && why.contains("max_completion_tokens")
            && let Some(fields) = fields
            && fields.remove("max_tokens").is_some()
        {
            fields.insert("max_completion_tokens".to_owned(), most.into());
        } else if protocol == Protocol::Responses
            && why.contains("max_output_tokens")
            && body.as_object_mut().and_then(|fields| fields.remove("max_output_tokens")).is_some()
        {
            // 去掉就行，让上游用它自己的上限。
        } else if (why.contains("thinking") || why.contains("reasoning"))
            && let Some(key) = on.take()
        {
            inner(&mut body, key, None);
        } else {
            break;
        }
        asked = post(body.clone()).await;
    }
    asked
}

async fn generate(
    payer: &Payer<'_>,
    client: &HttpClient,
    protocol: Protocol,
    prefix: &str,
    model: &str,
    key: &str,
) -> Asked {
    let apply = |protocol, headers: &mut HeaderMap| headers.extend(auth_headers(protocol, key));
    ask(payer, client, (protocol, prefix, model), ("hi", 16), None, None, &apply).await
}

struct Resolved {
    endpoint: Endpoint,
    asked: Option<Asked>,
    /// 没确认下来只因为试发时凭据被拒或缺少权限。
    denied: bool,
    rejected: Option<u16>,
}

async fn resolve(
    payer: &Payer<'_>,
    client: &HttpClient,
    protocol: Protocol,
    probed: &Probed,
    model: Option<&str>,
    key: &str,
) -> Resolved {
    let done = |status, prefix: &str, reason: Said, asked| Resolved {
        endpoint: Endpoint { protocol, status, prefix: prefix.to_owned(), reason, manual: false },
        asked,
        denied: false,
        rejected: None,
    };
    if let Some(c) = probed.candidates.iter().find(|c| c.verdict == Verdict::Yes) {
        return done(Availability::Yes, &c.prefix, c.note.clone(), None);
    }
    let mut unknown: Option<(&str, Said)> = None;
    let mut refused: Option<(&str, Said)> = None;
    let mut denied: Option<(&str, Said)> = None;
    let mut rejected = None;
    for candidate in &probed.candidates {
        let prefix = candidate.prefix.as_str();
        if candidate.verdict != Verdict::Unsure {
            continue;
        }
        let Some(model) = model else {
            unknown.get_or_insert((prefix, Said::new("detect.unconfirmed").with("why", candidate.note.clone())));
            continue;
        };
        let asked = generate(payer, client, protocol, prefix, model, key).await;
        match &asked.sent {
            Ok(reply) if reply.ok() => {
                let reason = Said::new("detect.tried").with("model", model);
                return done(Availability::Yes, prefix, reason, Some(asked));
            }
            // 密钥、余额和限流的问题说明不了支不支持这个协议。
            Ok(reply) if rules::bad_key(reply.status, &reply.body) => {
                rejected = Some(reply.status);
                denied.get_or_insert((prefix, reply.describe(key)));
            }
            Ok(reply) if (200..500).contains(&reply.status) && !matches!(reply.status, 401..=403 | 408 | 429) => {
                refused.get_or_insert((prefix, reply.describe(key)));
            }
            Ok(reply) if reply.status == 403 => {
                denied.get_or_insert((prefix, reply.describe(key)));
            }
            Ok(reply) => {
                unknown.get_or_insert((prefix, reply.describe(key)));
            }
            Err(failure) => {
                unknown.get_or_insert((prefix, failure.message.clone()));
            }
        }
    }
    if let Some((prefix, reason)) = unknown {
        return Resolved { rejected, ..done(Availability::Unknown, prefix, reason, None) };
    }
    if let Some((prefix, reason)) = denied {
        return Resolved { denied: true, rejected, ..done(Availability::Unknown, prefix, reason, None) };
    }
    if let Some((prefix, reason)) = refused {
        return done(Availability::No, prefix, reason, None);
    }
    match probed.candidates.first() {
        Some(c) => done(Availability::No, &c.prefix, c.note.clone(), None),
        None => done(Availability::No, "", Said::new("detect.no_address"), None),
    }
}

/// 读一次余额，写成一句话。查不到时写原因。
async fn balance_quota(client: &HttpClient, base: &str, key: &str) -> Vec<Said> {
    let (found, _) = crate::accounts::balance::left(client, base, key, "").await;
    vec![match (found.error, found.left) {
        (Some(error), _) => Said::new("balance.unread").with("why", error),
        (None, Some(left)) => {
            Said::new("balance.left").with("left", format!("{left:.2}")).with("currency", found.currency)
        }
        (None, None) => Said::new("balance.unlimited"),
    }]
}

/// 先看域名，再看模型名。认不出是 `other`。
pub(crate) fn vendor(host: &str, models: &[String]) -> &'static str {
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

/// 后台检测走到哪了。
pub(crate) enum Step {
    /// 接口都探过了，剩下的只是等模型回答。
    Probed,
    /// 端点和模型已经够接请求，延迟随后补上。
    Usable(Discovery),
}

pub(crate) async fn discover(
    payer: &Payer<'_>,
    client: &HttpClient,
    base_url: &str,
    key: &str,
    shared_wallet: bool,
    old: Option<&Discovery>,
    early: Option<&(dyn Fn(Step) + Send + Sync)>,
) -> Result<Discovery, Broken> {
    let (base, host) = normalize(base_url).map_err(|why| Broken::fixed(Fault::Address, why))?;
    let key = key.trim();
    if key.is_empty() {
        return Err(Broken::fixed(Fault::Key, Said::new("error.key_missing")));
    }
    if HeaderValue::from_str(key).is_err() {
        return Err(Broken::fixed(Fault::Key, Said::new("login.key_chars")));
    }

    let started_ms = now_ms();
    let record = |result| payer.app.pool.probed(payer, base_url, key, result, started_ms);
    let list = list_models(client, &base, key).await?;
    let models = &list.models;
    let price = |model: &str| payer.price(model);
    let [chat, responses, messages, gemini] = Protocol::ALL.map(|p| pick_model(p, models, &price));
    let versioned = list.versioned;
    let (p_chat, p_responses, p_messages, p_gemini) = tokio::join!(
        probe(client, Protocol::Chat, &base, versioned, chat, key),
        probe(client, Protocol::Responses, &base, versioned, responses, key),
        probe(client, Protocol::Messages, &base, versioned, messages, key),
        probe(client, Protocol::Gemini, &base, versioned, gemini, key),
    );
    if let Some(early) = early {
        early(Step::Probed);
    }
    let probes = [&p_chat, &p_responses, &p_messages, &p_gemini];
    if !list.responded && !probes.iter().any(|p| p.responded) {
        let why = list.problem.unwrap_or_else(|| Said::new("detect.list_empty"));
        return Err(Broken::unreachable(None, why));
    }

    let (r_chat, r_responses, r_messages, r_gemini) = tokio::join!(
        resolve(payer, client, Protocol::Chat, &p_chat, chat, key),
        resolve(payer, client, Protocol::Responses, &p_responses, responses, key),
        resolve(payer, client, Protocol::Messages, &p_messages, messages, key),
        resolve(payer, client, Protocol::Gemini, &p_gemini, gemini, key),
    );
    let mut resolved = [r_chat, r_responses, r_messages, r_gemini];

    // One endpoint refusing the key is not proof the key is wrong: gateways differ in which header they read.
    let key_refused = list.rejected.or_else(|| resolved.iter().find_map(|r| r.rejected)).or_else(|| {
        probes.iter().flat_map(|p| &p.candidates).find_map(|c| match c.verdict {
            Verdict::BadKey(status) => Some(status),
            _ => None,
        })
    });
    let confirmed = resolved.iter().any(|r| r.endpoint.status == Availability::Yes);
    if let Some(status) = key_refused.filter(|_| !confirmed) {
        record(KeyCheck::Rejected);
        let why = if status == 401 { "detect.key_invalid" } else { "login.key_invalid" };
        return Err(Broken::fixed(Fault::Key, Said::new(why)));
    }
    // 空请求报缺字段只证明地址可用。有可试发的模型时只认实际试发成功。
    let accepted = resolved.iter().any(|r| r.asked.is_some());
    if accepted {
        record(KeyCheck::Accepted);
    }
    // 没有模型就没有试发过，再试不花钱。
    let flaky = || {
        let why = list.flaky.clone()?;
        Some(Broken::later(Fault::List, Said::new("detect.list_failed").with("why", why)))
    };
    // 有端点没模型的渠道什么模型都接。接口一个都没确认时不能先交出去，否则会抢走别的渠道的请求。
    if !confirmed && let Some(broken) = flaky() {
        return Err(broken);
    }
    // 同一把密钥别的接口能用，这个却拒绝：这把密钥用不了这个接口。
    if confirmed {
        for r in resolved.iter_mut().filter(|r| r.denied) {
            r.endpoint.status = Availability::No;
        }
    }

    if models.is_empty() && resolved.iter().all(|r| r.endpoint.status == Availability::No) {
        let mut probed = Vec::new();
        for said in probes.iter().flat_map(|p| p.candidates.iter().filter_map(|c| c.said.clone())) {
            add(&mut probed, said);
        }
        let why = if list.said.is_empty() {
            Said::new("detect.nothing")
        } else {
            Said::new("detect.nothing_listed").with("listed", list.said)
        };
        return Err(Broken::later(Fault::Address, why.with("probed", probed)));
    }

    if let Some(old) = old {
        // 原来有模型，这次一个都没拿到：整次算失败，旧数据不动。
        if models.is_empty() && !old.models.is_empty() {
            let why = list.problem.clone().unwrap_or_else(|| Said::new("detect.list_empty"));
            return Err(Broken::later(Fault::List, Said::new("detect.list_failed").with("why", why)));
        }
        // 原来能用的接口这次没问出结果（超时、限流、上游出错），留着旧的并说明原因。
        for r in &mut resolved {
            let same = |e: &&Endpoint| e.protocol == r.endpoint.protocol && e.status == Availability::Yes;
            let kept = old.endpoints.iter().find(same);
            if let Some(kept) = kept
                && r.endpoint.status == Availability::Unknown
            {
                let reason = Said::new("detect.kept").with("why", r.endpoint.reason.clone());
                r.endpoint = Endpoint { reason, ..kept.clone() };
                r.asked = None;
            }
        }
    }

    // 端点和模型已经够接请求了，先交出去；延迟随后补上。
    if let Some(early) = early {
        early(Step::Usable(Discovery {
            base_url: base.clone(),
            vendor: vendor(&host, models).to_owned(),
            endpoints: resolved.iter().map(|r| r.endpoint.clone()).collect(),
            models: models.clone(),
            messages_web_search: list.messages_web_search.clone(),
            quota: Vec::new(),
            latency_ms: None,
            checked_at_ms: now_ms(),
        }));
    }
    if let Some(broken) = flaky() {
        return Err(broken);
    }
    let quota = if early.is_some() || shared_wallet { Vec::new() } else { balance_quota(client, &base, key).await };

    let mut latency_ms = None;
    if let Some(first) = resolved.iter_mut().find(|r| r.endpoint.status == Availability::Yes) {
        let protocol = first.endpoint.protocol;
        let asked = match (first.asked.take(), pick_model(protocol, models, &price)) {
            (None, Some(model)) => Some(generate(payer, client, protocol, &first.endpoint.prefix, model, key).await),
            (asked, _) => asked,
        };
        let failed = match asked.map(|asked| asked.sent) {
            Some(Ok(reply)) if reply.ok() => {
                if !accepted {
                    record(KeyCheck::Accepted);
                }
                latency_ms = Some(reply.latency_ms);
                None
            }
            Some(Ok(reply)) if !accepted && rules::bad_key(reply.status, &reply.body) => {
                record(KeyCheck::Rejected);
                Some(reply.describe(key))
            }
            Some(Ok(reply)) => Some(reply.describe(key)),
            Some(Err(failure)) => Some(failure.message),
            None => None,
        };
        if let Some(why) = failed {
            let say = Said::new("detect.try_failed").with("first", first.endpoint.reason.clone()).with("why", why);
            first.endpoint.reason = say;
        }
    }

    if let Some(problem) = &list.problem {
        for r in &mut resolved {
            let say = Said::new("detect.no_list").with("first", r.endpoint.reason.clone());
            r.endpoint.reason = say.with("why", problem.clone());
        }
    }

    if chat.is_none() && list.problem.is_none() && key_refused.is_none() {
        record(KeyCheck::Accepted);
    }
    let vendor = vendor(&host, models).to_owned();
    Ok(Discovery {
        base_url: base,
        vendor,
        endpoints: resolved.into_iter().map(|r| r.endpoint).collect(),
        models: list.models,
        messages_web_search: list.messages_web_search,
        quota,
        latency_ms,
        checked_at_ms: now_ms(),
    })
}
