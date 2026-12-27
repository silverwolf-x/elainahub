//! 落盘前的脱敏。四档规则见 docs/architecture.md 第 13 节，关不掉。
//! 挡不住藏在陌生响应头里、网关从没见过的秘密。
use hyper::HeaderMap;

use crate::secrets::Secrets;

const MAX_VALUE: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Request,
    Response,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Secret,
    Identity,
    Signal,
    Unknown,
}

const SECRET_ENDS: [&str; 4] = ["key", "auth", "authorization", "token"];
const SECRET_PARTS: [&str; 4] = ["secret", "password", "signature", "cookie"];
const IDENTITY_PARTS: [&str; 6] = ["account", "organization", "session", "install", "conversation", "turn-state"];
const IDENTITY: [&str; 4] = ["x-forwarded-for", "x-real-ip", "forwarded", "x-claude-code-agent-id"];
const SIGNAL_PARTS: [&str; 3] = ["ratelimit", "request-id", "x-codex-"];
const SIGNALS: [&str; 24] = [
    "accept",
    "accept-encoding",
    "accept-language",
    "anthropic-beta",
    "anthropic-dangerous-direct-browser-access",
    "anthropic-version",
    "cache-control",
    "cf-ray",
    "connection",
    "content-encoding",
    "content-length",
    "content-type",
    "date",
    "host",
    "openai-beta",
    "openai-model",
    "openai-processing-ms",
    "openai-version",
    "originator",
    "retry-after",
    "server",
    "transfer-encoding",
    "user-agent",
    "x-claude-code-request-class",
];

fn classify(name: &str) -> Class {
    if SECRET_ENDS.iter().any(|end| name.ends_with(end)) || SECRET_PARTS.iter().any(|part| name.contains(part)) {
        Class::Secret
    } else if IDENTITY.contains(&name) || IDENTITY_PARTS.iter().any(|part| name.contains(part)) {
        Class::Identity
    } else if SIGNALS.contains(&name) || SIGNAL_PARTS.iter().any(|part| name.contains(part)) {
        Class::Signal
    } else {
        Class::Unknown
    }
}

/// 名字看上去就装着凭据的头。
pub fn is_secret(name: &str) -> bool {
    classify(name) == Class::Secret
}

fn cut(mut text: String, max: usize) -> String {
    if text.len() > max {
        text.truncate(text.floor_char_boundary(max));
        text.push('…');
    }
    text
}

/// 一条记录要遮住的全部值：网关见过的密钥，加上客户端这次带来的凭据。
pub struct Known<'a> {
    secrets: &'a Secrets,
    given: Vec<String>,
}

/// 短于它的客户端头值不当作凭据去匹配正文，否则 `1` 这样的值会盖掉普通文字。它在头里照样隐藏。
const MIN_GIVEN: usize = 6;

fn is_scheme(word: &str) -> bool {
    ["bearer", "basic", "token"].iter().any(|scheme| word.eq_ignore_ascii_case(scheme))
}

impl<'a> Known<'a> {
    pub fn new(secrets: &'a Secrets, client: [&HeaderMap; 2]) -> Known<'a> {
        let given = client
            .into_iter()
            .flatten()
            .filter(|(name, _)| classify(name.as_str()) == Class::Secret)
            .flat_map(|(name, value)| {
                let text = String::from_utf8_lossy(value.as_bytes()).into_owned();
                // cookie 的每一段、`Bearer x` 里的 x 都可能被单独回显。`Bearer` 这个词本身不是凭据。
                let parts: Vec<String> = match name.as_str() {
                    "cookie" => {
                        text.split(';').filter_map(|p| p.split_once('=')).map(|(_, v)| v.trim().into()).collect()
                    }
                    _ => text.split_whitespace().filter(|w| !is_scheme(w)).map(str::to_owned).collect(),
                };
                parts.into_iter().chain([text])
            })
            .filter(|value| value.len() >= MIN_GIVEN)
            .collect();
        Known { secrets, given }
    }

    fn found_in(&self, text: &str) -> bool {
        self.given.iter().any(|value| text.contains(value)) || self.secrets.found_in(text)
    }
}

/// 时间 O(头数 × (头名长 + 值长 × 密钥数))。在写线程上跑。
pub fn redact(headers: &HeaderMap, known: &Known<'_>, side: Side) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let raw = value.as_bytes();
            let length = || format!("[{} 字节]", raw.len());
            let shown = match classify(name.as_str()) {
                Class::Secret => format!("[已隐藏，{} 字节]", raw.len()),
                Class::Identity => format!("#{:016x}", known.secrets.fingerprint(raw)),
                Class::Unknown if side == Side::Request => length(),
                Class::Signal | Class::Unknown => {
                    let text = String::from_utf8_lossy(raw).into_owned();
                    if known.found_in(&text) {
                        length()
                    } else if name == "location" {
                        text.split(['?', '#']).next().unwrap_or_default().to_owned()
                    } else {
                        cut(text, MAX_VALUE)
                    }
                }
            };
            (name.as_str().to_owned(), shown)
        })
        .collect()
}

/// 错误文字和正文：已知密钥换成占位，再截断。
pub fn text(text: String, known: &Known<'_>, max: usize) -> String {
    cut(known.secrets.mask_with(text, &known.given), max)
}
