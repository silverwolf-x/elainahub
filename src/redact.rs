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

fn cut(mut text: String, max: usize) -> String {
    if text.len() > max {
        text.truncate(text.floor_char_boundary(max));
        text.push('…');
    }
    text
}

/// 时间 O(头数 × (头名长 + 值长 × 密钥数))。在写线程上跑。
pub fn redact(headers: &HeaderMap, known: &Secrets, side: Side) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let raw = value.as_bytes();
            let length = || format!("[{} 字节]", raw.len());
            let shown = match classify(name.as_str()) {
                Class::Secret => format!("[已隐藏，{} 字节]", raw.len()),
                Class::Identity => format!("#{:016x}", known.fingerprint(raw)),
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
pub fn text(text: String, known: &Secrets, max: usize) -> String {
    cut(known.mask(text), max)
}
