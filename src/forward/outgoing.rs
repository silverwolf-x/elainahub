//! 把客户端的请求改写成发给上游的样子：地址、头和模型名。
use bytes::Bytes;
use hyper::Uri;
use hyper::header::{ACCEPT_ENCODING, CONNECTION, CONTENT_TYPE, HOST, HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;

use crate::channels::discover;
use crate::config::Channel;
use crate::said::Said;
use crate::types::Protocol;

pub(crate) const HOP_BY_HOP: [&str; 8] = [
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
pub(crate) const TURN_STATE: &str = "x-codex-turn-state";
/// 换协议时不能带过去的头。
const NATIVE_PREFIXES: [&str; 8] =
    ["anthropic-", "openai-", "x-openai-", "x-stainless-", "x-codex-", "x-claude-", "x-goog-", "content-type"];

/// 转换插件要知道的渠道信息：预设里的怪癖，加上厂商名。通用预设说不出是哪家，就不写厂商。O(怪癖数)。
pub(crate) fn quirks(channel: &Channel) -> String {
    let id = if channel.preset.is_empty() { &channel.discovery.vendor } else { &channel.preset };
    let Some(preset) = discover::preset(id) else { return "{}".into() };
    let mut all = preset.quirks.clone();
    if !id.ends_with("-compatible") {
        all.insert("vendor".into(), id.as_str().into());
    }
    Value::Object(all).to_string()
}

/// hyper 发送时才补的 `host` 和 `content-length` 先写进来，存下的头才和线上一致。只走 HTTP/1。
pub(crate) fn wire_headers(url: &str, length: Option<u64>, headers: &mut HeaderMap) {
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

/// `fresh` 表示不用连接池里的旧连接。端口前补一个 0，地址不变，但连接池当它是另一个地址。
pub(crate) fn upstream_uri(url: &str, fresh: bool, headers: &mut HeaderMap) -> Result<Uri, Said> {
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
/// 返回值第二项表示删掉了别的账号的会话状态。
pub(crate) fn outgoing_headers(client: &HeaderMap, moved: bool) -> (HeaderMap, bool) {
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

/// 客户端用来标明自己是谁的头。Codex 官方后端不认，带过去只是交出指纹（AxonHub 的 `ScrubClientFingerprintHeaders`）。
/// 时间 O(头数)。
pub(crate) fn strip_attribution(headers: &mut HeaderMap) {
    let private = |name: &&HeaderName| {
        let n = name.as_str();
        ["http-referer", "x-title", "x-platform"].contains(&n) || n.starts_with("x-zcode-") || n.starts_with("x-os-")
    };
    let names: Vec<HeaderName> = headers.keys().filter(private).cloned().collect();
    for name in names {
        headers.remove(name);
    }
}

/// 换协议时，只留下和协议无关的头。
pub(crate) fn translate_headers(headers: &mut HeaderMap, target: Protocol) {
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

pub(crate) fn native_path(protocol: Protocol, model: &str, stream: bool) -> String {
    match protocol {
        Protocol::Chat => "/chat/completions".into(),
        Protocol::Responses => "/responses".into(),
        Protocol::Messages => "/messages".into(),
        Protocol::Gemini if stream => format!("/models/{model}:streamGenerateContent?alt=sse"),
        Protocol::Gemini => format!("/models/{model}:generateContent"),
    }
}

/// 把模型名写成 JSON 字符串的内容（不含引号）。
pub(crate) fn escaped(name: &str) -> Bytes {
    let quoted = Bytes::from(serde_json::Value::from(name).to_string());
    quoted.slice(1..quoted.len() - 1)
}
