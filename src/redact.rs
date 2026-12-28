//! 落盘前的脱敏。四档规则见 docs/architecture.md 第 13 节，关不掉。
//! 挡不住藏在陌生响应头里、网关从没见过的秘密。
use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, catch_unwind};

use hyper::HeaderMap;
use serde_json::Value;

use crate::config::FeatureConfig;
use crate::mask;
use crate::said::Said;
use crate::secrets::Secrets;

const MAX_VALUE: usize = 4096;
/// 一组头存下来的上限，超出的截断并标记。
const MAX_TOTAL: usize = 16 * 1024;

pub type HeaderList = Vec<(String, String)>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Request,
    Response,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Secret,
    Signal,
    Unknown,
}

const SECRET_ENDS: [&str; 4] = ["key", "auth", "authorization", "token"];
const SECRET_PARTS: [&str; 4] = ["secret", "password", "signature", "cookie"];
const SIGNAL_PARTS: [&str; 3] = ["ratelimit", "request-id", "x-stainless-"];
const SIGNALS: [&str; 27] = [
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
    "version",
    "x-claude-code-request-class",
    "x-codex-beta-features",
    "x-openai-model",
];

fn classify(name: &str) -> Class {
    let has = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
    // turn-state 只在落盘时遮住：它要照常转发，不能进 `is_secret`。
    if is_secret(name) || name.contains("turn-state") {
        Class::Secret
    } else if SIGNALS.contains(&name) || has(&SIGNAL_PARTS) {
        Class::Signal
    } else {
        Class::Unknown
    }
}

/// 名字看上去就装着凭据的头。
pub fn is_secret(name: &str) -> bool {
    SECRET_ENDS.iter().any(|end| name.ends_with(end)) || SECRET_PARTS.iter().any(|part| name.contains(part))
}

/// `[feature.ft-headers]` 里的设置。
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HeaderRules {
    /// 关掉后不再存新的头，脱敏照做。
    pub enabled: bool,
    pub keep_days: u32,
    /// 不认识的头存原值，否则只存长度。
    pub show_unknown_response: bool,
    pub show_unknown_request: bool,
    /// 小写头名。存原值，但改不了密钥档。
    pub record: Vec<String>,
}

static DEFAULT_RULES: HeaderRules = HeaderRules {
    enabled: true,
    keep_days: 14,
    show_unknown_response: true,
    show_unknown_request: true,
    record: Vec::new(),
};

impl Default for HeaderRules {
    fn default() -> HeaderRules {
        DEFAULT_RULES.clone()
    }
}

impl HeaderRules {
    pub fn from_feature(feature: Option<&FeatureConfig>) -> Result<HeaderRules, Said> {
        let mut rules = HeaderRules::default();
        let Some(feature) = feature else { return Ok(rules) };
        rules.enabled = feature.enabled.unwrap_or(true);
        for (name, value) in &feature.settings {
            let show = || match value.as_str() {
                Some("value") => Ok(true),
                Some("length") => Ok(false),
                _ => Err(Said::new("config.headers.mode").with("name", name.as_str())),
            };
            match name.as_str() {
                "keep_days" => {
                    let days = value.as_u64().and_then(|d| u32::try_from(d).ok()).filter(|d| *d > 0);
                    rules.keep_days = days.ok_or_else(|| Said::new("config.headers.days"))?;
                }
                "unknown_response" => rules.show_unknown_response = show()?,
                "unknown_request" => rules.show_unknown_request = show()?,
                "record" => {
                    let names = value.as_array().ok_or_else(|| Said::new("config.headers.list"))?;
                    let lower = |v: &Value| v.as_str().map(str::to_ascii_lowercase);
                    rules.record =
                        names.iter().map(lower).collect::<Option<_>>().ok_or_else(|| Said::new("config.headers.name"))?;
                }
                _ => {}
            }
        }
        Ok(rules)
    }
}

pub(crate) fn cut(mut text: String, max: usize) -> String {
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
    rules: &'a HeaderRules,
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
            .filter(|(name, _)| is_secret(name.as_str()))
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
        Known { secrets, given, rules: &DEFAULT_RULES }
    }

    pub fn with_rules(self, rules: &'a HeaderRules) -> Known<'a> {
        Known { rules, ..self }
    }

    fn found_in(&self, text: &str) -> bool {
        mask::appears(text, self.given.iter().map(String::as_str)) || self.secrets.found_in(text)
    }

    fn header(&self, name: &str, raw: &[u8], side: Side) -> String {
        let length = || format!("[{} 字节]", raw.len());
        let recorded = self.rules.record.iter().any(|r| r == name);
        let show = match classify(name) {
            Class::Secret => return hidden(raw),
            _ if recorded => true,
            Class::Signal => true,
            Class::Unknown if side == Side::Request => self.rules.show_unknown_request,
            Class::Unknown => self.rules.show_unknown_response,
        };
        let lossy = String::from_utf8_lossy(raw);
        if !show || self.found_in(&lossy) {
            return length();
        }
        let text = if name == "location" { lossy.split(['?', '#']).next().unwrap_or_default() } else { lossy.as_ref() };
        let mut text = cut(text.to_owned(), MAX_VALUE);
        if matches!(lossy, Cow::Owned(_)) {
            text.push_str(" [含非 UTF-8 字节]");
        }
        text
    }
}

/// 密钥只露末尾 4 个字符；短于 12 个字符的一个也不露。
fn hidden(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let tail = text.char_indices().rev().nth(3).filter(|_| text.len() >= 12).map_or("", |(at, _)| &text[at..]);
    format!("[已隐藏，{} 字节]{tail}", raw.len())
}

/// 这个存下来的值是不是遮过的。
pub fn is_masked(value: &str) -> bool {
    value.starts_with("[已隐藏") || value.starts_with('[') && value.ends_with(" 字节]")
}

/// 时间 O(头数 × (头名长 + 值长 × 密钥数))。在写线程上跑。
pub fn redact(headers: &HeaderMap, known: &Known<'_>, side: Side) -> HeaderList {
    let mut out = redact_pairs(headers.iter().map(|(name, value)| (name.as_str(), value.as_bytes())), known, side);
    // 标了 sensitive 的值（账号里自定义的请求头）不看名字，一律按密钥遮。
    for (shown, (_, value)) in out.iter_mut().zip(headers) {
        if value.is_sensitive() {
            shown.1 = hidden(value.as_bytes());
        }
    }
    out
}

/// 头名要是小写。出错时整组丢弃，原值不会漏出去。
pub fn redact_pairs<'h>(
    headers: impl Iterator<Item = (&'h str, &'h [u8])>,
    known: &Known<'_>,
    side: Side,
) -> HeaderList {
    let all = || {
        let mut out = HeaderList::new();
        let mut total = 0;
        for (name, raw) in headers {
            let shown = known.header(name, raw, side);
            total += name.len() + shown.len();
            if total > MAX_TOTAL {
                out.push(("[超过 16 KiB，后面的头没有记录]".to_owned(), String::new()));
                break;
            }
            out.push((name.to_owned(), shown));
        }
        out
    };
    catch_unwind(AssertUnwindSafe(all)).unwrap_or_else(|_| vec![("[脱敏出错，这组头已丢弃]".to_owned(), String::new())])
}

/// 只留下凭据头。写不过来时丢掉别的头，但遮盖回显还要用到它们。
pub fn keep_credentials(headers: &mut HeaderMap) {
    let kept = headers.iter().filter(|(name, _)| is_secret(name.as_str()));
    *headers = kept.map(|(name, value)| (name.clone(), value.clone())).collect();
}

/// 错误文字、正文和上游报告的名字：密钥换成占位，再截断。
pub fn text(text: String, known: &Known<'_>, max: usize) -> String {
    cut(known.secrets.mask_with(text, &known.given), max)
}
