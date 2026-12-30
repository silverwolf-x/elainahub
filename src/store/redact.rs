//! 头字段落盘前遮住凭据，其余存原值。落盘和读回用同一套判断。
use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, catch_unwind};

use hyper::HeaderMap;
use hyper::header::{HeaderName, HeaderValue};

use crate::secrets::Secrets;
use crate::store::mask;

/// 一个值至多存这么长。内容安全策略这类长值再长也占不满一组，后面的头挤不掉。
const MAX_VALUE: usize = 1024;
/// 一组头存下来的上限，超出的截断并标记。
const MAX_TOTAL: usize = 16 * 1024;

pub type HeaderList = Vec<(String, String)>;

const SECRET_ENDS: [&str; 4] = ["key", "auth", "authorization", "token"];
const SECRET_PARTS: [&str; 4] = ["secret", "password", "signature", "cookie"];
/// 按连字符和下划线拆开后，任何一段是它就算。`limit-tokens` 这样的复数是用量，不算。
const SECRET_WORDS: [&str; 12] = [
    "key", "auth", "authorization", "token", "apikey", "bearer", "jwt", "credential", "credentials", "assertion",
    "passwd", "passphrase",
];
/// 不是凭据，但带着登录身份、安装、窗口、工作区或 Git 信息的头，只记长度。
const PRIVATE: [&str; 6] = [
    "chatgpt-account-id",
    "x-codex-installation-id",
    "x-codex-parent-thread-id",
    "x-codex-turn-metadata",
    "x-codex-turn-state",
    "x-codex-window-id",
];
/// 各家密钥和登录令牌固定的开头，区分大小写。`eyJ` 是 JWT，`ya29.` 和 `1//` 是 Google 登录。
const TOKEN_STARTS: [&[u8]; 31] = [
    b"sk-", b"sk_", b"rk_", b"cr_", b"sess-", b"eyJ", b"ya29.", b"1//", b"AIza", b"AKIA", b"ASIA", b"ghp_", b"gho_",
    b"ghu_", b"ghs_", b"ghr_", b"github_pat_", b"glpat-", b"xoxb-", b"xoxp-", b"xoxa-", b"xapp-", b"hf_", b"gsk_",
    b"xai-", b"nvapi-", b"pplx-", b"r8_", b"npm_", b"whsec_", b"tvly-",
];
/// 固定的开头后面至少还有这么多字节才算令牌。
const MIN_TOKEN: usize = 8;

/// 名字看上去就装着凭据的头。名字要是小写。
pub fn is_secret(name: &str) -> bool {
    if name == "idempotency-key" || name.starts_with("access-control-") {
        return false;
    }
    name.starts_with("x-elaina-")
        || SECRET_ENDS.iter().any(|end| name.ends_with(end))
        || SECRET_PARTS.iter().any(|part| name.contains(part))
        || name.split(['-', '_']).any(|word| SECRET_WORDS.contains(&word))
}

/// 值看上去就是凭据，不管头叫什么。转义过的写法也认。时间 O(值长)。
/// 没有固定开头、也没有写明用途的随机字符串认不出来，它和请求编号长得一样。
fn looks_secret(value: &str) -> bool {
    mask::any_view(value, has_token)
}

fn has_token(text: &[u8]) -> bool {
    let part = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    let opaque = |b: &u8| part(b) || matches!(b, b'.' | b'~' | b'+' | b'/');
    let run = |text: &[u8]| text.iter().take_while(|b| opaque(b)).count();
    (0..text.len()).any(|at| {
        let before = at.checked_sub(1).map(|before| text[before]);
        if !text[at].is_ascii_alphanumeric() || before.is_some_and(|b| b.is_ascii_alphanumeric()) {
            return false;
        }
        let rest = &text[at..];
        if TOKEN_STARTS.iter().any(|start| {
            rest.strip_prefix(*start).is_some_and(|more| more.iter().take(MIN_TOKEN).filter(|b| opaque(b)).count() == MIN_TOKEN)
        }) {
            return true;
        }
        // 下面要读完整个词，只从词头开始，每个字节至多读几遍。
        if before.is_some_and(|b| part(&b)) {
            return false;
        }
        let (word, after) = rest.split_at(rest.iter().take_while(|b| part(b)).count());
        // `Bearer x`。`Bearer realm="…"` 是在说怎么登录，不是凭据。
        if let Some(b' ') = after.first()
            && [&b"bearer"[..], b"basic", b"token"].iter().any(|scheme| word.eq_ignore_ascii_case(scheme))
        {
            let given = after.trim_ascii_start();
            let length = run(given);
            let least = if at == 0 { 1 } else { MIN_GIVEN };
            if length >= least && !given[length..].starts_with(b"=\"") {
                return true;
            }
        }
        // `https://名字:密码@主机`。
        if let Some(host) = after.strip_prefix(b"://") {
            let end = host.iter().position(|b| matches!(b, b'/' | b'?' | b'#' | b'"' | b' ')).unwrap_or(host.len());
            return host[..end].contains(&b'@');
        }
        // `access_token=x`、`"api_key": "x"`。
        let after = after.strip_prefix(b"\"").unwrap_or(after).trim_ascii_start();
        let Some((b'=' | b':', given)) = after.split_first() else { return false };
        let given = given.trim_ascii_start();
        let given = given.strip_prefix(b"\"").unwrap_or(given);
        run(given) >= MIN_GIVEN && std::str::from_utf8(word).is_ok_and(|word| is_secret(&word.to_ascii_lowercase()))
    })
}

/// 只看头本身就该遮的。网关见过的密钥另查。
fn concealed(name: &str, value: &str) -> bool {
    is_secret(name) || PRIVATE.contains(&name) || looks_secret(value)
}

fn carries_secret(name: &HeaderName, value: &HeaderValue) -> bool {
    is_secret(name.as_str()) || looks_secret(&String::from_utf8_lossy(value.as_bytes()))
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
            .filter(|(name, value)| carries_secret(name, value))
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
        let lossy = String::from_utf8_lossy(raw);
        if sensitive || concealed(name, &lossy) || self.found_in(&lossy) {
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

/// 旧库的字典和行内值都可能有现在要遮的值，或带密钥尾缀的旧遮罩。以前只存了长度的，原值找不回来。
pub(super) fn read_back(name: &str, value: &str, secrets: &Secrets) -> String {
    let prior = value.strip_prefix("•••• (").and_then(|rest| rest.split_once(" B)").map(|(bytes, _)| bytes));
    let length = prior.or_else(|| value.strip_prefix('(').and_then(|rest| rest.strip_suffix(" B)")));
    if let Some(bytes) = length.and_then(|n| n.parse::<usize>().ok()) {
        return hidden(bytes);
    }
    if value.starts_with("••••") || concealed(name, value) || secrets.found_in(value) {
        return "••••".to_owned();
    }
    value.to_owned()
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
    let kept = headers.iter().filter(|(name, value)| carries_secret(name, value));
    *headers = kept.map(|(name, value)| (name.clone(), value.clone())).collect();
}

/// 错误文字、正文和上游报告的名字：密钥换成占位，再截断。
pub fn text(text: String, known: &Known<'_>, max: usize) -> String {
    cut(known.secrets.mask_with(text, &known.given), max)
}
