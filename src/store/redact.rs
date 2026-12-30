//! 头字段在落盘和读回时使用同一公开值白名单。
use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, catch_unwind};

use hyper::HeaderMap;

use crate::secrets::Secrets;
use crate::store::mask;

const MAX_VALUE: usize = 4096;
/// 一组头存下来的上限，超出的截断并标记。
const MAX_TOTAL: usize = 16 * 1024;

pub type HeaderList = Vec<(String, String)>;

const SECRET_ENDS: [&str; 4] = ["key", "auth", "authorization", "token"];
const SECRET_PARTS: [&str; 4] = ["secret", "password", "signature", "cookie"];
const SIGNALS: &[&str] = &[
    "accept",
    "accept-encoding",
    "accept-language",
    "anthropic-beta",
    "anthropic-dangerous-direct-browser-access",
    "anthropic-ratelimit-input-tokens-limit",
    "anthropic-ratelimit-input-tokens-remaining",
    "anthropic-ratelimit-input-tokens-reset",
    "anthropic-ratelimit-output-tokens-limit",
    "anthropic-ratelimit-output-tokens-remaining",
    "anthropic-ratelimit-output-tokens-reset",
    "anthropic-ratelimit-requests-limit",
    "anthropic-ratelimit-requests-remaining",
    "anthropic-ratelimit-requests-reset",
    "anthropic-ratelimit-tokens-limit",
    "anthropic-ratelimit-tokens-remaining",
    "anthropic-ratelimit-tokens-reset",
    "anthropic-ratelimit-unified-5h-reset",
    "anthropic-ratelimit-unified-5h-status",
    "anthropic-ratelimit-unified-5h-utilization",
    "anthropic-ratelimit-unified-7d-reset",
    "anthropic-ratelimit-unified-7d-status",
    "anthropic-ratelimit-unified-7d-utilization",
    "anthropic-ratelimit-unified-reset",
    "anthropic-ratelimit-unified-status",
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
    "request-id",
    "retry-after",
    "sec-websocket-protocol",
    "sec-websocket-version",
    "server",
    "transfer-encoding",
    "upgrade",
    "user-agent",
    "version",
    "x-claude-code-request-class",
    "x-codex-beta-features",
    "x-codex-safety-buffering-enabled",
    "x-codex-safety-buffering-faster-model",
    "x-goog-request-id",
    "x-models-etag",
    "x-oai-request-id",
    "x-openai-model",
    "x-ratelimit-limit-project-tokens",
    "x-ratelimit-limit-requests",
    "x-ratelimit-limit-tokens",
    "x-ratelimit-remaining-project-tokens",
    "x-ratelimit-remaining-requests",
    "x-ratelimit-remaining-tokens",
    "x-ratelimit-reset-project-tokens",
    "x-ratelimit-reset-requests",
    "x-ratelimit-reset-tokens",
    "x-request-id",
    "x-stainless-arch",
    "x-stainless-lang",
    "x-stainless-os",
    "x-stainless-package-version",
    "x-stainless-retry-count",
    "x-stainless-runtime",
    "x-stainless-runtime-version",
    "x-stainless-timeout",
];

fn public(name: &str) -> bool {
    SIGNALS.binary_search(&name).is_ok()
}

/// 名字看上去就装着凭据的头。
pub fn is_secret(name: &str) -> bool {
    SECRET_ENDS.iter().any(|end| name.ends_with(end)) || SECRET_PARTS.iter().any(|part| name.contains(part))
}

/// 配置里 `[headers]` 的设置。
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HeaderRules {
    /// 关掉后不再存新的头，脱敏照做。
    pub enabled: bool,
    pub keep_days: u32,
}

impl Default for HeaderRules {
    fn default() -> HeaderRules {
        HeaderRules { enabled: true, keep_days: 14 }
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
}

/// 短于它的客户端头值和元数据标识不参与正文匹配，否则 `1` 这样的值会盖掉普通文字。凭据头照样隐藏。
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
        Known { secrets, given }
    }

    pub(crate) fn with_values(mut self, values: &[String]) -> Self {
        self.given.extend(values.iter().filter(|value| value.len() >= MIN_GIVEN).cloned());
        self
    }

    fn found_in(&self, text: &str) -> bool {
        mask::appears(text, &self.given) || self.secrets.found_in(text)
    }

    fn header(&self, name: &str, raw: &[u8], sensitive: bool) -> String {
        if sensitive || !public(name) {
            return hidden(raw.len());
        }
        let lossy = String::from_utf8_lossy(raw);
        if self.found_in(&lossy) {
            return hidden(raw.len());
        }
        let truncated = lossy.len() > MAX_VALUE;
        let mut text = cut(lossy.as_ref().to_owned(), MAX_VALUE);
        if matches!(lossy, Cow::Owned(_)) {
            text.push_str(" (non-UTF-8)");
        }
        if truncated {
            text.push_str(" (truncated)");
        }
        text
    }
}

fn hidden(bytes: usize) -> String {
    format!("•••• ({bytes} B)")
}

/// 旧库的字典和行内值都可能含有现已停止记录的头，或带密钥尾缀的旧遮罩。
pub(super) fn read_back(name: &str, value: &str, secrets: &Secrets) -> String {
    let prior = value.strip_prefix("•••• (").and_then(|rest| rest.split_once(" B)").map(|(bytes, _)| bytes));
    let length = prior.or_else(|| value.strip_prefix('(').and_then(|rest| rest.strip_suffix(" B)")));
    if let Some(bytes) = length.and_then(|n| n.parse::<usize>().ok()) {
        return hidden(bytes);
    }
    if name.starts_with('[') && value.is_empty() || public(name) && !secrets.found_in(value) {
        return value.to_owned();
    }
    "••••".to_owned()
}

/// 时间 O(头数 × (头名长 + 值长 × 密钥数))。在写线程上跑。
pub fn redact(headers: &HeaderMap, known: &Known<'_>) -> HeaderList {
    redact_values(headers.iter().map(|(name, value)| (name.as_str(), value.as_bytes(), value.is_sensitive())), known)
}

/// 头名要是小写。出错时整组丢弃，原值不会漏出去。
pub fn redact_pairs<'h>(
    headers: impl Iterator<Item = (&'h str, &'h [u8])>,
    known: &Known<'_>,
) -> HeaderList {
    redact_values(headers.map(|(name, value)| (name, value, false)), known)
}

fn redact_values<'h>(
    headers: impl Iterator<Item = (&'h str, &'h [u8], bool)>,
    known: &Known<'_>,
) -> HeaderList {
    let all = || {
        let mut out = HeaderList::new();
        let mut total = 0;
        for (name, raw, sensitive) in headers {
            let shown = known.header(name, raw, sensitive);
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
