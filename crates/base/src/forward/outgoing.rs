//! 把客户端的请求改写成发给上游的样子：地址、头和模型名。
use bytes::Bytes;
use hyper::Uri;
use hyper::header::{ACCEPT_ENCODING, CONNECTION, CONTENT_TYPE, HOST, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};

use crate::accounts::oauth;
use crate::channels::discover;
use crate::config::Channel;
use crate::forward::{adapt, encoding};
use crate::said::Said;
use crate::types::{AccountKind, Protocol, WebSearchSupport};

pub const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];
const NOT_FORWARDED: [&str; 5] = ["x-elaina-image-base", "host", "content-length", "accept-encoding", "expect"];
/// 属于签发它的那个账号，换了账号就不能带过去。
pub const TURN_STATE: &str = "x-codex-turn-state";
/// 换协议时不能带过去的头。
const NATIVE_PREFIXES: [&str; 8] =
    ["anthropic-", "openai-", "x-openai-", "x-stainless-", "x-codex-", "x-claude-", "x-goog-", "content-type"];

/// `thinking.block_binding` 要配的头。
/// https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks
pub const THINKING_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

/// 官方 Claude 地址上会核对思考块前文的型号：Fable、Mythos 5.1 起，Opus、Sonnet、Haiku 5.5 起。
pub fn binds_thinking(target: Protocol, prefix: &str, model: &str) -> bool {
    if oauth::official(AccountKind::Claude, target).is_none_or(|url| &*url != prefix) {
        return false;
    }
    let mut parts = model.strip_prefix("claude-").unwrap_or_default().split('-');
    let minor = match parts.next() {
        Some("fable" | "mythos") => 1,
        Some("opus" | "sonnet" | "haiku") => 5,
        _ => return false,
    };
    // 日期也是数字，超过两位的不算版本。
    let mut number = || parts.next().filter(|n| n.len() <= 2).and_then(|n| n.parse::<u8>().ok());
    let major = number().unwrap_or(0);
    (major, number().unwrap_or(0)) >= (5, minor)
}

pub fn provider_id(channel: &Channel) -> &str {
    if channel.preset.is_empty() { &channel.discovery.vendor } else { &channel.preset }
}

/// 转换用的预设兼容规则及本次候选的联网搜索能力。`padding`：上游报过缺思考（R47），每条历史回复都补空思考。O(规则数)。
pub fn quirks(channel: &Channel, prefix: &str, replay: Option<&discover::Replay>, padding: bool, auto_cache: bool, codex_login: bool, web_search: Option<WebSearchSupport>, image_budget: usize) -> String {
    let id = provider_id(channel);
    let mut all = match discover::preset(id) {
        Some(preset) => {
            let mut all = preset.quirks.clone();
            if !id.ends_with("-compatible") {
                all.insert("vendor".into(), id.into());
            }
            all
        }
        None => Default::default(),
    };
    all.insert("image_budget".into(), image_budget.into());
    all.insert("image_channel".into(), channel.id.into());
    if let Some(rule) = replay {
        all.extend(rule.quirks.clone());
        // 只看实际地址：`provider_id` 认不出域名时按模型名猜，中转站也会得到官方的名字。
        let official = |uri: Uri| uri.host().is_some_and(|host| rule.preset.as_deref() == Some(discover::vendor(host, &[])));
        if !prefix.parse::<Uri>().is_ok_and(official) {
            all.remove("reasoning_sealed");
        }
    }
    if padding {
        // 发往 Messages、Chat 时只看有没有这一项，写在哪不影响。
        all.entry("reasoning_field").or_insert_with(|| "summary_text".into());
        all.insert("reasoning_every".into(), true.into());
        all.insert("reasoning_retry".into(), true.into());
    }
    if codex_login {
        all.insert("codex_login".into(), true.into());
    }
    if !auto_cache {
        all.insert("auto_cache".into(), false.into());
    }
    if let Some(support) = web_search {
        all.insert("web_search".into(), json!(support));
    } else {
        all.remove("web_search");
    }
    Value::Object(all).to_string()
}

/// hyper 发送时才补的 `host` 和 `content-length` 先写进来，存下的头才和线上一致。只走 HTTP/1。
pub fn wire_headers(url: &str, length: Option<u64>, headers: &mut HeaderMap) {
    // 地址读不懂时发送那一步会报错。
    if let Ok(uri) = url.parse::<Uri>()
        && let Some(authority) = uri.authority()
        && !headers.contains_key(HOST)
    {
        let default = if uri.scheme_str() == Some("http") { 80 } else { 443 };
        let shown = match authority.port_u16() {
            Some(port) if port != default => authority.as_str(),
            _ => authority.host(),
        };
        if let Ok(host) = HeaderValue::from_str(shown) {
            headers.insert(HOST, host);
        }
    }
    if let Some(length) = length.filter(|length| *length > 0) {
        headers.insert(hyper::header::CONTENT_LENGTH, length.into());
    }
}

// 按指定的 Claude Code 前缀排列，其余字段参考 2.1.358 请求样本。
const CLAUDE_HTTP_ORDER: &[&str] = &[
    "content-type", "x-app", "anthropic-beta", "accept", "content-length", "user-agent",
    "x-claude-code-session-id", "x-stainless-arch", "x-stainless-lang", "x-stainless-os",
    "x-stainless-package-version", "x-stainless-retry-count", "x-stainless-runtime",
    "x-stainless-runtime-version", "x-stainless-timeout",
    "anthropic-dangerous-direct-browser-access", "anthropic-version", "connection", "host",
    "accept-encoding", "authorization",
];

// codex-proxy-rs 3.71.0，openai/src/transport/headers.rs 的 Core Responses HTTP 顺序。
const CODEX_HTTP_ORDER: &[&str] = &[
    "version", "x-openai-account-routing-override", "x-codex-exclude-stream-fields",
    "x-codex-exclude", "x-codex-beta-features", "x-codex-turn-state", "x-codex-window-id",
    "x-codex-turn-metadata", "x-codex-parent-thread-id", "x-openai-subagent",
    "x-openai-memgen-request", "x-oai-attestation", "x-openai-internal-codex-responses-lite",
    "x-codex-routing-hint", "x-codex-guardian", "x-codex-installation-id",
    "x-client-request-id", "session-id", "thread-id", "accept", "content-encoding",
    "content-type", "authorization", "chatgpt-account-id", "x-openai-fedramp", "originator",
    "user-agent", "x-openai-web-frontend", "x-openai-codex-window-type", adapt::CODEX_DESKTOP_DEVICE,
    "x-openai-codex-desktop-version", "x-openai-codex-desktop-build-flavor",
    "x-openai-internal-codex-residency", "cookie",
];

// CPR 的 Responses WebSocket 握手：协议头在前，随后是 Core 业务头。
pub(super) const CODEX_WS_ORDER: &[&str] = &[
    "host", "connection", "upgrade", "sec-websocket-version", "sec-websocket-key",
    "version", "x-codex-exclude-stream-fields", "x-codex-exclude", "x-codex-beta-features",
    "x-client-request-id", "session-id", "thread-id", "x-codex-window-id",
    "x-codex-turn-metadata", "x-codex-routing-hint", "openai-beta",
    "x-responsesapi-include-timing-metrics", "x-codex-installation-id", "originator",
    "user-agent", "x-openai-web-frontend", "x-openai-codex-window-type", adapt::CODEX_DESKTOP_DEVICE,
    "x-openai-codex-desktop-version", "x-openai-codex-desktop-build-flavor",
    "authorization", "chatgpt-account-id", "sec-websocket-extensions",
];

pub fn official_http_order(protocol: Protocol, prefix: &str) -> Option<&'static [&'static str]> {
    let (kind, order) = match protocol {
        Protocol::Messages => (AccountKind::Claude, CLAUDE_HTTP_ORDER),
        Protocol::Responses => (AccountKind::Codex, CODEX_HTTP_ORDER),
        _ => return None,
    };
    oauth::official(kind, protocol).filter(|url| &**url == prefix).map(|_| order)
}

/// Hyper HTTP/1 按 HeaderMap 的迭代顺序编码普通字段。重新插入后直接交给发送端。
/// 表外字段保持相对顺序，所有多值字段保留各值顺序和原始字节。
pub fn order_headers(headers: &mut HeaderMap, order: &[&'static str]) {
    let mut ordered = HeaderMap::with_capacity(headers.keys_len());
    for &name in order {
        for value in headers.get_all(name) {
            ordered.append(name, value.clone());
        }
    }
    for name in headers.keys() {
        if !ordered.contains_key(name) {
            for value in headers.get_all(name) {
                ordered.append(name.clone(), value.clone());
            }
        }
    }
    *headers = ordered;
}

/// `fresh` 表示不用连接池里的旧连接。端口前补一个 0，地址不变，但连接池当它是另一个地址。
pub fn upstream_uri(url: &str, fresh: bool, headers: &mut HeaderMap) -> Result<Uri, Said> {
    let invalid = |detail: String| Said::new("attempt.url_invalid").with("detail", detail);
    let parse = |url: &str| url.parse::<Uri>().map_err(|e| invalid(e.to_string()));
    let uri = parse(url)?;
    let Some(authority) = uri.authority().filter(|_| fresh) else { return Ok(uri) };
    let host = HeaderValue::from_str(authority.as_str()).map_err(|e| invalid(e.to_string()))?;
    headers.insert(HOST, host);
    headers.insert(CONNECTION, HeaderValue::from_static("close"));
    let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("http") { 80 } else { 443 });
    let renamed = format!("{}:0{port}", authority.host());
    parse(&url.replacen(authority.as_str(), &renamed, 1))
}

/// 从客户端的头得到发给上游的头，还没有凭据。`moved` 表示这个请求已经换过账号。
pub fn outgoing_headers(client: &HeaderMap, moved: bool) -> HeaderMap {
    let listed: Vec<&str> = client
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    let mut out = HeaderMap::with_capacity(client.len() + 3);
    for (name, value) in client {
        let n = name.as_str();
        if HOP_BY_HOP.contains(&n) || NOT_FORWARDED.contains(&n) || listed.iter().any(|l| l.eq_ignore_ascii_case(n)) {
            continue;
        }
        if moved && n == TURN_STATE {
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    out.insert(ACCEPT_ENCODING, encoding::accepted(client));
    out
}

/// 换协议时，只留下和协议无关的头。
pub fn translate_headers(headers: &mut HeaderMap, target: Protocol, claude: bool, codex: bool) {
    let native = |name: &&HeaderName| {
        let key = name.as_str();
        let feature = claude && (matches!(key, "anthropic-beta" | "anthropic-version" | "anthropic-dangerous-direct-browser-access")
            || key.starts_with("x-stainless-"))
            || codex && (matches!(key, "x-codex-beta-features" | "x-openai-internal-codex-responses-lite")
                || adapt::CODEX_DESKTOP_HEADERS.iter().any(|(name, _)| *name == key));
        !feature && NATIVE_PREFIXES.iter().any(|p| key.starts_with(p))
    };
    let names: Vec<HeaderName> = headers.keys().filter(native).cloned().collect();
    for name in names {
        headers.remove(name);
    }
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if target == Protocol::Messages {
        headers.entry("anthropic-version").or_insert(HeaderValue::from_static("2023-06-01"));
    }
}

pub fn native_path(protocol: Protocol, model: &str, stream: bool) -> String {
    match protocol {
        Protocol::Chat => "/chat/completions".into(),
        Protocol::Responses => "/responses".into(),
        Protocol::Messages => "/messages".into(),
        Protocol::Gemini if stream => format!("/models/{model}:streamGenerateContent?alt=sse"),
        Protocol::Gemini => format!("/models/{model}:generateContent"),
    }
}

/// 把模型名写成 JSON 字符串的内容（不含引号）。
pub fn escaped(name: &str) -> Bytes {
    let quoted = Bytes::from(serde_json::Value::from(name).to_string());
    quoted.slice(1..quoted.len() - 1)
}
