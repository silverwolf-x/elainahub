//! 失败判定。一次尝试的结果按表自上而下，先命中的那一行决定冷却范围和下一步。
//! 编号和参数见 docs/architecture.md 10.5，R35 见 docs/plans/07-failover-commit.md。
//! 渠道自己填的状态码只改普通的下一步，见 [`steer`]。
//! 时间 O(行数 + 错误正文)，只在失败时跑。
use std::fmt;
use std::sync::LazyLock;

use elaina_plugin::operation;
use elaina_plugin::uncertain::{COMMITTED, FIRST_EVENT, PREAMBLE, REQUEST_TIMEOUT, TIMEOUT, UNDECODABLE};
use hyper::HeaderMap;
use regex_lite::Regex;
use serde_json::Value;

use crate::said::Said;
use crate::types::{AccountKind, Decision, Next, Scope};

const DAY_MS: i64 = 86_400_000;
/// 上游给的恢复时间最多信这么久。周窗口在一周内重置。
const LONGEST_MS: i64 = 8 * DAY_MS;

/// 没有拿到可用响应的原因。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lost {
    /// 客户端走了。
    Canceled,
    /// 网关自己的问题。
    Local,
    /// 请求转不成这个候选的协议。
    Convert,
    /// 已经提交，之后断流或长时间没有内容。
    Committed,
    /// 没连上，请求没有发出。
    Connect,
    /// 地址无法使用，请求没有发出。
    BadEndpoint,
    /// 复用的旧连接断开，本次请求没有写出任何字节。
    Reused,
    /// 流式请求迟迟没有首个事件。
    FirstEvent,
    /// 只收到前导就断了。
    Preamble,
    /// 超时，已确认本次请求没有写出。
    UnsentTimeout,
    /// 其余“已发出但没有可用结果”。
    Timeout,
    /// 2xx，但正文读不懂。
    Undecodable,
    /// 插件把空回复改判成失败。
    Empty,
}

pub struct Seen<'a> {
    /// 0 表示没有响应头。流内的错误事件用 [`normalize`] 换成状态码。
    pub status: u16,
    pub headers: &'a HeaderMap,
    /// 上游错误正文的开头，可能为空。
    pub body: &'a [u8],
    pub lost: Option<Lost>,
    /// 编号见 `elaina_plugin::operation`。
    pub op: u8,
    pub kind: AccountKind,
    pub now_ms: i64,
    /// 这个请求已经刷新过一次登录。
    pub renewed: bool,
    /// 这个请求已经剥过一次加密推理。
    pub stripped: bool,
    /// 这次发送的顶层缓存标记由转换插件添加，且还没去掉重试过。
    pub auto_cache: bool,
    /// 客户端让原厂压缩这段对话。
    pub remote: bool,
    /// 剥过加密推理以后，对话里还有压缩密文。
    pub sealed: bool,
}

/// 上游没给恢复时间时的退避：基数、上限，以及连续失败几次才开始冷却。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cool {
    pub base_ms: i64,
    pub max_ms: i64,
    pub after: u8,
}

pub struct Rule {
    pub id: u8,
    pub scope: Scope,
    pub next: Next,
    pub cool: Option<Cool>,
    when: fn(&Facts<'_>) -> bool,
}

const fn cool(base_s: i64, max_s: i64, after: u8) -> Option<Cool> {
    Some(Cool { base_ms: base_s * 1000, max_ms: max_s * 1000, after })
}

const CONNECT_COOL: Option<Cool> = cool(10, 300, 3);

macro_rules! rules {
    ($($id:tt $scope:ident $next:ident $cool:expr, $when:expr;)*) => {
        &[$(Rule { id: $id, scope: Scope::$scope, next: Next::$next, cool: $cool, when: $when }),*]
    };
}

pub static RULES: &[Rule] = rules! {
    0  None         Stop        None, |f| f.lost(Lost::Canceled);
    1  None         Stop        None, |f| f.lost(Lost::Local);
    2  None         Stop        None, |f| {
        f.seen.kind == AccountKind::ClientLogin && (f.seen.status == 403 || f.bad_key())
    };
    14 None         Candidate   None, |f| f.lost(Lost::Convert);
    COMMITTED Route Stop        cool(10, 300, 3), |f| f.lost(Lost::Committed);
    10 Endpoint     Retry       CONNECT_COOL, |f| f.lost(Lost::Connect);
    18 Endpoint     Endpoint    CONNECT_COOL, |f| f.lost(Lost::BadEndpoint);
    11 None         Retry       None, |f| f.lost(Lost::Reused);
    17 None         Retry       None, |f| f.lost(Lost::UnsentTimeout);
    FIRST_EVENT Route Retry     cool(30, 300, 2), |f| f.lost(Lost::FirstEvent);
    PREAMBLE Route  Retry       cool(10, 300, 3), |f| f.lost(Lost::Preamble);
    TIMEOUT Route   Retry       cool(10, 300, 3), |f| f.lost(Lost::Timeout);
    UNDECODABLE None Stop       None, |f| f.lost(Lost::Undecodable);
    61 None         Candidate   None, |f| f.lost(Lost::Empty);
    36 None         Stop        None, |f| f.claude_generation_rejection() == Some(36);
    37 None         Stop        None, |f| f.claude_generation_rejection() == Some(37);
    20 Account      Candidate   None, |f| f.window().is_some();
    21 Account      Candidate   cool(1800, 21600, 1), |f| f.broke();
    22 AccountModel Candidate   cool(10, 1800, 1), |f| f.seen.status == 429;
    23 AccountModel Candidate   cool(60, 300, 2), |f| f.seen.status == 402;
    35 None         RefreshOnce None, |f| {
        f.seen.status == 401 && !f.seen.renewed && matches!(f.seen.kind, AccountKind::Codex | AccountKind::Claude)
    };
    31 Account      Candidate   cool(300, 3600, 1), |f| f.bad_key();
    32 Endpoint     Endpoint    cool(60, 600, 1), |f| f.blocked();
    33 Route        Route       cool(1800, 21600, 1), |f| {
        matches!(f.seen.status, 400 | 403 | 451) && f.says(REGION)
    };
    45 None         CompactOnce None, |f| f.seen.remote && f.no_compact();
    40 AccountModel Candidate   cool(600, 21600, 1), |f| f.no_model();
    43 None         Route       None, |f| f.seen.status == 404;
    44 None         Route       None, |f| (300..400).contains(&f.seen.status);
    34 Account      Candidate   cool(300, 3600, 1), |f| f.seen.status == 403;
    41 None         StripOnce   None, |f| {
        !f.seen.stripped && f.seen.op != operation::COUNT_TOKENS && f.foreign_reasoning()
    };
    47 None         StripOnce   None, |f| {
        !f.seen.stripped && f.seen.op != operation::COUNT_TOKENS && f.seen.status == 400
            && f.text.contains("in the thinking mode must be passed back")
    };
    // 有的第三方 Claude 接口可能不认顶层 cache_control（自动缓存）。只认明说不认这个字段的报错。
    48 None         StripOnce   None, |f| {
        f.seen.auto_cache && f.seen.op == operation::GENERATE && f.seen.status == 400 && f.rejects_auto_cache()
    };
    46 None         Candidate   None, |f| {
        f.seen.sealed && f.seen.op != operation::COUNT_TOKENS && f.foreign_reasoning()
    };
    50 Route        Retry       cool(10, 300, 3), |f| {
        // Cloudflare 的 5xx 网页会猜“源站可能 overloaded”，那不是上游说的。
        matches!(f.seen.status, 503 | 529)
            || f.seen.status >= 500 && !page(f.seen.body) && f.says(&["overloaded", "at capacity"])
    };
    REQUEST_TIMEOUT None Retry  None, |f| f.seen.status == 408;
    42 None         Stop        None, |f| (400..500).contains(&f.seen.status);
    51 Route        Retry       cool(10, 300, 3), |f| f.seen.status >= 500;
    99 None         Route       None, |_| true;
};

/// 命中了也不算败在上游的规则：0 是取消，1 和 14 是网关这边的，其余是刷新登录或改写后原样再试的。加规则时在这里取舍。
/// `has` 看一个编号在不在里面，`sql` 展开成 `IN` 括号里的字面量。
macro_rules! not_upstream {
    ($way:ident $($rule:ident)?) => { $crate::routing::rules::not_upstream!(@$way ($($rule)?) 0 1 14 35 41 45 47 48) };
    (@has ($rule:ident) $($id:literal)*) => { matches!($rule, $($id)|*) };
    (@sql () $first:literal $($id:literal)*) => { concat!($first $(, ", ", $id)*) };
}
pub(crate) use not_upstream;

const REGION: &[&str] = &[
    "unsupported_country",
    "country, region, or territory not supported",
    "user location is not supported",
    "not available in your region",
    "not available in your country",
    "unsupported region",
];

/// 错误正文里和判定有关的部分，都已转成小写。
struct Facts<'a> {
    seen: &'a Seen<'a>,
    json: Option<Value>,
    codes: Vec<String>,
    text: String,
}

fn parse(body: &[u8]) -> Option<Value> {
    match serde_json::from_slice(body).ok()? {
        // Gemini 的非 SSE 流把错误放在数组里。
        Value::Array(mut items) if !items.is_empty() => Some(items.swap_remove(0)),
        other => Some(other),
    }
}

const CODES: [&str; 8] = [
    "/error/code",
    "/error/type",
    "/error/status",
    "/response/error/code",
    "/response/error/type",
    "/error/error/type",
    "/code",
    "/type",
];
const MESSAGES: [&str; 12] = [
    "/error/message",
    "/error/error/message",
    "/errors/message",
    "/errors/0/message",
    "/response/error/message",
    "/message",
    "/error",
    "/detail",
    "/detail/0/msg",
    "/message/detail",
    "/message/detail/0/msg",
    "/msg",
];

fn strings<'a>(json: &'a Value, at: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
    at.iter().filter_map(|p| json.pointer(p)?.as_str())
}

/// 上游错误正文里给人看的那句话，不论哪种协议。
pub fn message(body: &[u8]) -> Option<String> {
    parse(body).and_then(|json| strings(&json, &MESSAGES).next().map(str::to_owned))
}

/// 上游该回接口的错误，却回了一张网页。
pub fn page(body: &[u8]) -> bool {
    let body = body.trim_ascii_start();
    let starts = |tag: &[u8]| body.get(..tag.len()).is_some_and(|head| head.eq_ignore_ascii_case(tag));
    starts(b"<!doctype html") || starts(b"<html")
}

/// 上游或它前面的网关明说现在服务不了，隔一会儿再发一般不会重复收费。
pub fn unavailable(rule: u8, status: u16) -> bool {
    rule == 50 || matches!(status, 502 | 503 | 520..=523 | 529)
}

/// 上游回的不是能读的错误时，按状态码替它说一句。
pub fn unsaid(status: u16, body: &[u8]) -> Said {
    let key = match status {
        _ if !page(body) => "attempt.status",
        504 | 524 => "attempt.page_timeout",
        502 | 520..=523 | 525 | 526 => "attempt.page_down",
        _ => "attempt.page",
    };
    Said::new(key).with("status", status)
}

/// 在任意深度找一个键。
fn find<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|v| find(v, key))),
        Value::Array(a) => a.iter().find_map(|v| find(v, key)),
        _ => None,
    }
}

fn fields(json: Option<&Value>, body: &[u8]) -> (Vec<String>, String) {
    let Some(json) = json else { return (Vec::new(), String::from_utf8_lossy(body).to_lowercase()) };
    let codes = strings(json, &CODES).map(str::to_lowercase).collect();
    let text = strings(json, &MESSAGES).next().or_else(|| json.as_str()).unwrap_or_default().to_lowercase();
    (codes, text)
}

fn invalid_key(json: Option<&Value>, codes: &[String], text: &str) -> bool {
    let code = |s: &str| matches!(s, "invalid_api_key" | "api_key_invalid" | "authentication_error");
    let says = |s: &str| ["api key not valid", "invalid api key", "incorrect api key", "无效的令牌"]
        .iter().any(|p| s.contains(p));
    codes.iter().any(|c| code(c) || says(c))
        || says(text)
        || text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(code)
        || json.and_then(|v| v.pointer("/error/details")).and_then(Value::as_array).is_some_and(|details| {
            details.iter().any(|d| d.get("reason").and_then(Value::as_str) == Some("API_KEY_INVALID"))
        })
}

fn rejected(status: u16, explicit: impl FnOnce() -> bool) -> bool {
    status == 401 || matches!(status, 400 | 403) && explicit()
}

fn claude_generation_rejection_parts(
    kind: AccountKind,
    op: u8,
    status: u16,
    text: &str,
) -> Option<u8> {
    if kind != AccountKind::Claude || op != operation::GENERATE || !(400..500).contains(&status) {
        return None;
    }
    let only_claude_code = text.contains(
        "this credential is only authorized for use with claude code and cannot be used for other api requests",
    );
    if only_claude_code {
        return Some(36);
    }
    let third_party_extra_usage = text.contains(
        "third-party apps now draw from your extra usage, not your plan limits",
    ) || text.contains("third party apps now draw from your extra usage, not your plan limits")
        || text.contains("you're out of extra usage")
        || text.contains("you are out of extra usage");
    third_party_extra_usage.then_some(37)
}

/// 上游明说 Claude 登录账号被限定用途的拒绝。只用于生成请求，不改变凭据健康状态。
pub(crate) fn claude_generation_rejection(kind: AccountKind, op: u8, status: u16, body: &[u8]) -> Option<u8> {
    let json = parse(body);
    let (_, text) = fields(json.as_ref(), body);
    claude_generation_rejection_parts(kind, op, status, &text)
}

/// 额度查询和渠道检测也只认 R31 的状态和错误字段。
pub(crate) fn bad_key(status: u16, body: &[u8]) -> bool {
    rejected(status, || {
        let json = parse(body);
        let (codes, text) = fields(json.as_ref(), body);
        invalid_key(json.as_ref(), &codes, &text)
    })
}

impl<'a> Facts<'a> {
    fn new(seen: &'a Seen<'a>) -> Facts<'a> {
        let json = if seen.lost.is_some() { None } else { parse(seen.body) };
        let (codes, text) = fields(json.as_ref(), seen.body);
        Facts { seen, json, codes, text }
    }

    fn bad_key(&self) -> bool {
        rejected(self.seen.status, || invalid_key(self.json.as_ref(), &self.codes, &self.text))
    }

    fn claude_generation_rejection(&self) -> Option<u8> {
        claude_generation_rejection_parts(
            self.seen.kind,
            self.seen.op,
            self.seen.status,
            &self.text,
        )
    }

    fn lost(&self, lost: Lost) -> bool {
        self.seen.lost == Some(lost)
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.seen.headers.get(name)?.to_str().ok().map(str::trim)
    }

    fn code(&self, any: &[&str]) -> bool {
        self.codes.iter().any(|c| any.contains(&c.as_str()))
    }

    fn says(&self, any: &[&str]) -> bool {
        any.iter().any(|p| self.text.contains(p) || self.codes.iter().any(|c| c.contains(p)))
    }

    /// 只认将来的时间，过去的等于没给。
    fn future(&self, at_ms: i64) -> Option<i64> {
        (at_ms > self.seen.now_ms).then_some(at_ms.min(self.seen.now_ms + LONGEST_MS))
    }

    fn after(&self, secs: f64) -> Option<i64> {
        self.future(self.seen.now_ms + (secs.clamp(0.0, 1e9) * 1000.0) as i64)
    }

    /// Unix 秒或 RFC 3339。
    fn at(&self, name: &str) -> Option<i64> {
        let text = self.header(name)?;
        self.future(match text.parse::<u32>() {
            Ok(secs) => i64::from(secs) * 1000,
            Err(_) => date_ms(text)?,
        })
    }

    /// 额度窗口用尽时的恢复时间（R20），以及是不是只限这个模型。
    fn window(&self) -> Option<(i64, bool)> {
        let status = self.seen.status;
        if status == 429 {
            let is = |name: &str| self.header(name) == Some("rejected");
            let shared = is("anthropic-ratelimit-unified-5h-status") || is("anthropic-ratelimit-unified-7d-status");
            if (shared || is("anthropic-ratelimit-unified-status"))
                && let Some(until) = self.at("anthropic-ratelimit-unified-reset")
            {
                let claim = self.header("anthropic-ratelimit-unified-representative-claim").unwrap_or_default();
                let one_model = ["opus", "sonnet", "overage", "_oi"].iter().any(|part| claim.contains(part));
                return Some((until, one_model && !shared));
            }
            let codex = ["primary", "secondary"].into_iter().filter_map(|which| {
                let of = |what: &str| self.header(&format!("x-codex-{which}-{what}"));
                of("used-percent")?.parse::<f64>().ok().filter(|used| *used >= 100.0)?;
                let secs = of("reset-after-seconds").and_then(|v| v.parse().ok());
                secs.and_then(|s| self.after(s)).or_else(|| self.at(&format!("x-codex-{which}-reset-at")))
            });
            if let Some(until) = codex.max() {
                return Some((until, false));
            }
        }
        if !matches!(status, 400 | 402 | 429) {
            return None;
        }
        let json = self.json.as_ref();
        let number = |key: &str| json.and_then(|j| find(j, key)).and_then(Value::as_f64);
        let told = number("resets_in_seconds")
            .and_then(|secs| self.after(secs))
            .or_else(|| self.future((number("resets_at")? * 1000.0) as i64))
            .or_else(|| {
                // 智谱：“已达到 5 小时的使用上限。您的限额将在 2026-01-02 03:04:05 重置。”写的是北京时间。
                let limit = self.says(&["使用上限", "usage limit", "限额将在"]);
                // 前面可能有别的“20”（比如“200 次”），逐个试，取第一个完整的将来时间。
                let mut starts = self.text.match_indices("20").filter(|_| limit);
                starts.find_map(|(at, _)| self.future(date_ms(self.text.get(at..at + 19)?)? - 8 * 3_600_000))
            });
        told.map(|until| (until, false))
    }

    /// 普通限流的恢复时间。
    fn retry_after(&self) -> Option<i64> {
        // 负数和写错的当作没有。
        let plain = || match self.header("retry-after")?.parse::<u64>() {
            Ok(secs) => self.after((secs as f64).max(1.0)),
            Err(_) => {
                let text = self.header("retry-after")?;
                let at = date_ms(text);
                if at.is_none() {
                    log::warn!("上游的 Retry-After 读不懂，按推算的时间冷却：{text}");
                }
                self.future(at?)
            }
        };
        let millis = || self.after(f64::from(self.header("retry-after-ms")?.parse::<u32>().ok()?) / 1000.0);
        let delay = || self.after(duration(find(self.json.as_ref()?, "retryDelay")?.as_str()?)?);
        let emptied = || {
            let openai = ["requests", "tokens"].into_iter().filter_map(|what| {
                (self.header(&format!("x-ratelimit-remaining-{what}"))? == "0").then_some(())?;
                self.after(duration(self.header(&format!("x-ratelimit-reset-{what}"))?)?)
            });
            let anthropic = ["requests", "tokens", "input-tokens", "output-tokens"].into_iter().filter_map(|what| {
                (self.header(&format!("anthropic-ratelimit-{what}-remaining"))? == "0").then_some(())?;
                self.at(&format!("anthropic-ratelimit-{what}-reset"))
            });
            openai.chain(anthropic).max()
        };
        plain().or_else(millis).or_else(delay).or_else(emptied)
    }

    fn broke(&self) -> bool {
        matches!(self.seen.status, 400 | 402 | 403 | 429)
            && (self.code(&[
                "insufficient_quota",
                "insufficient_user_quota",
                "insufficient_balance",
                "billing_hard_limit_reached",
                "billing_not_active",
                "arrearage",
            ]) || self.says(&["credit balance is too low", "insufficient balance", "余额不足", "额度不足", "欠费"]))
    }

    fn blocked(&self) -> bool {
        matches!(self.seen.status, 403 | 503)
            && (self.header("cf-mitigated").is_some()
                || self.json.is_none()
                    && ((self.text.contains("cloudflare")
                        && self.says(&["attention required", "just a moment", "you have been blocked", "ray id"]))
                        || self.text.trim_start().starts_with("error code: 10")))
    }

    fn no_model(&self) -> bool {
        if self.code(&["model_not_found"]) {
            return true;
        }
        let missing = ["not exist", "not found", "not_found", "不存在"];
        let denied = ["access", "permission", "not allowed", "无权", "没有权限"];
        let model = self.text.contains("model") || self.text.contains("模型");
        model
            && match self.seen.status {
                404 => true,
                403 => self.says(&missing) || self.says(&denied),
                400 => self.says(&["does not exist", "model not exist", "模型不存在"]),
                _ => false,
            }
    }

    /// 上游不会压缩。文案认得窄：密钥被拒排在前面，别的 4xx 照旧判。
    fn no_compact(&self) -> bool {
        match self.seen.status {
            404 | 405 | 501 if !self.no_model() => true,
            400 | 403 | 404 | 422 => {
                self.says(&["compact", "压缩"])
                    && self.says(&["unsupported", "not support", "not available", "不支持"])
            }
            _ => false,
        }
    }

    // 中转站会包前缀、追加请求编号。只匹配字段附近的拒绝原因。时间 O(错误长度)，额外空间 O(JSON 深度)。
    fn rejects_auto_cache(&self) -> bool {
        static REJECTED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r#"\bcache_control\b['"`:\s]*(?:is )?(?:extra inputs are not permitted|not supported|not allowed|unknown field|unsupported)\b"#,
                r#"|\b(?:unknown|unrecognized|unexpected|unsupported) (?:top-level )?(?:field|parameter|argument)['"`:\s]*(?:[\w*]+\.)*cache_control\b"#,
            ))
            .expect("cache_control rejection pattern")
        });
        static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?i)\b(?:messages|tools|system)\s*(?:[./]\d+\b|\[\s*['"]?\d+)"#)
                .expect("cache_control block path")
        });
        if !REJECTED.is_match(&self.text) || BLOCK.is_match(&self.text) {
            return false;
        }
        let Some(json) = &self.json else { return true };
        ["param", "path", "loc"].iter().filter_map(|key| find(json, key)).all(|path| {
            !path.as_str().is_some_and(|s| BLOCK.is_match(s))
                && !path.as_array().is_some_and(|parts| {
                    parts.iter().filter_map(Value::as_str).any(|s| {
                        matches!(s, "messages" | "tools" | "system") || BLOCK.is_match(s)
                    })
                })
        })
    }

    fn foreign_reasoning(&self) -> bool {
        // Claude 的原文有时给字段名加反引号。
        let plain = || self.text.replace('`', "");
        // 官方文档说只能认这句话，后半句会变。写得够明白，中转把 400 换成别的状态码也认。
        // https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/fix-bound-to-a-different-conversation
        self.text.contains("bound to a different conversation") || self.seen.status == 400
            && (self.code(&["invalid_encrypted_content"])
                || self.text.contains("encrypted")
                    && self.says(&[
                        "could not be verified",
                        "could not decrypt",
                        "could not be decrypted",
                        "not issued to",
                    ])
                || self.text.contains("items are not persisted when")
                // Claude 思考块的签名无效、和这段对话对不上，或密文块读不了。原文出自 sub2api 的
                // `gateway_upstream_response.go` 和 magpie 的 `thinking_bound.go`，没有实测过。
                // `invalid ` 带空格，免得认到错误类型 `invalid_request_error` 上。
                || Some(plain()).is_some_and(|text| {
                    text.contains("invalid signature in thinking")
                        || text.contains("redacted_thinking") && text.contains("invalid ")
                        || text.contains("thinking") && text.contains("cannot be modified")
                        // 我们主动写的设置被拒：去掉思考块后就不再写它。
                        || text.contains("block_binding")
                }))
    }
}

pub fn classify(seen: &Seen<'_>) -> Decision {
    let facts = Facts::new(seen);
    let rule = RULES.iter().find(|r| (r.when)(&facts)).unwrap_or(&RULES[RULES.len() - 1]);
    let (scope, until_ms) = match rule.id {
        20 => match facts.window() {
            Some((until, true)) => (Scope::AccountModel, Some(until)),
            Some((until, false)) => (Scope::Account, Some(until)),
            None => (rule.scope, None),
        },
        // 5xx 的 `Retry-After` 不算：它多半是 Cloudflare 的错误页自带的固定值，不是上游说的限流。
        22 => (rule.scope, facts.retry_after()),
        _ => (rule.scope, None),
    };
    let next = if rule.id == 32 && seen.status == 503 { Next::Retry } else { rule.next };
    Decision { rule: rule.id, scope, next, until_ms }
}

/// 渠道填的一张状态码表，400 到 599 每个码一位。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Codes([u64; 4]);

impl Codes {
    const FIRST: u16 = 400;
    const LAST: u16 = 599;

    /// `429, 500-599` 这样的一行，逗号、分号、顿号、换行和空白都能分隔。写错的那一段交回去报给用户。
    /// 时间 O(文字长度 + 200)，只在读配置时跑。
    pub fn parse(text: &str) -> Result<Codes, &str> {
        let code = |part: &str| part.trim().parse::<u16>().ok().filter(|one| (Self::FIRST..=Self::LAST).contains(one));
        let mut codes = Codes::default();
        for part in text.split([',', '，', ';', '；', '、', '\n']).map(str::trim).filter(|part| !part.is_empty()) {
            let spans: Vec<(&str, &str)> = match part.split_once('-') {
                Some(span) => vec![span],
                None => part.split_whitespace().map(|one| (one, one)).collect(),
            };
            for (low, high) in spans {
                match (code(low), code(high)) {
                    (Some(low), Some(high)) if low <= high => (low..=high).for_each(|one| codes.insert(one)),
                    _ => return Err(part),
                }
            }
        }
        Ok(codes)
    }

    fn insert(&mut self, code: u16) {
        let at = code - Self::FIRST;
        self.0[usize::from(at / 64)] |= 1 << (at % 64);
    }

    pub fn has(self, code: u16) -> bool {
        let at = code.wrapping_sub(Self::FIRST);
        at <= Self::LAST - Self::FIRST && self.0[usize::from(at / 64)] >> (at % 64) & 1 == 1
    }
}

/// 写成 `429, 500-599`，界面回显用。
impl fmt::Display for Codes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut code = Self::FIRST;
        let mut first = true;
        while code <= Self::LAST {
            if !self.has(code) {
                code += 1;
                continue;
            }
            let low = code;
            while code < Self::LAST && self.has(code + 1) {
                code += 1;
            }
            f.write_str(if first { "" } else { ", " })?;
            if low == code { write!(f, "{low}")? } else { write!(f, "{low}-{code}")? }
            first = false;
            code += 1;
        }
        Ok(())
    }
}

/// 渠道的两张表改这次失败的下一步：`pass` 里的原样交给客户端，优先；`retry` 里的原地重试，次数用完照内置规则走。
/// 没改返回 `None`。冷却、编号和统计不动。只管上游回了 400 到 599、下一步是停下、换人或重试的规则：
/// 客户端自己的登录（R2）、读不了的旧密文（R46），以及网关先修再发的（刷新登录、剥推理、换写法压缩、去缓存标记）不听它的；
/// 没有状态码的取消、断线、已交付后断流也不听。按次收费已经发出的由调用方再压成停下。时间 O(规则数)，只在失败时跑。
pub fn steer(decision: &Decision, seen: &Seen<'_>, retry: Codes, pass: Codes) -> Option<Next> {
    let plain = rule(decision.rule)
        .is_some_and(|r| matches!(r.next, Next::Stop | Next::Candidate | Next::Route | Next::Endpoint | Next::Retry));
    if seen.lost.is_some() || !plain || matches!(decision.rule, 2 | 46) {
        return None;
    }
    let next = if pass.has(seen.status) {
        Next::Stop
    } else if retry.has(seen.status) {
        Next::Retry
    } else {
        return None;
    };
    (next != decision.next).then_some(next)
}

pub fn rule(id: u8) -> Option<&'static Rule> {
    RULES.iter().find(|r| r.id == id)
}

/// 给人看的说明，句子在语言文件的 `[rule]` 下。
pub fn describe(id: u8) -> Said {
    Said::rule(rule(id).map_or(99, |r| r.id))
}

/// 流内错误事件相当于哪个状态码。0 表示认不出，按 R99 处理。
pub fn normalize(data: &[u8]) -> u16 {
    let Some(json) = parse(data) else { return 0 };
    let numeric = [
        "/error/code", "/error/status", "/error/status_code", "/response/error/code", "/response/error/status",
        "/response/error/status_code", "/status", "/status_code", "/code",
    ]
        .iter()
        .filter_map(|p| match json.pointer(p)? {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.parse().ok(),
            _ => None,
        })
        .find(|n| (400..600).contains(n));
    if let Some(status) = numeric {
        return status as u16;
    }
    // 具体的 code 排在笼统的 type 前面，见 CODES 的顺序。
    let named = strings(&json, &CODES).find_map(|code| {
        Some(match code.to_lowercase().as_str() {
            "invalid_request_error"
            | "invalid_argument"
            | "failed_precondition"
            | "context_length_exceeded"
            | "invalid_prompt"
            | "invalid_encrypted_content"
            | "content_policy_violation"
            | "cyber_policy" => 400,
            "authentication_error" | "invalid_api_key" | "unauthenticated" | "token_expired" => 401,
            "billing_error" => 402,
            "permission_error" | "permission_denied" => 403,
            "not_found_error" | "model_not_found" | "not_found" => 404,
            "request_too_large" => 413,
            "rate_limit_error"
            | "rate_limit_exceeded"
            | "insufficient_quota"
            | "usage_limit_reached"
            | "usage_not_included"
            | "resource_exhausted"
            | "too_many_requests" => 429,
            "api_error" | "server_error" | "internal_server_error" | "internal" => 500,
            "timeout_error" | "deadline_exceeded" => 504,
            "server_is_overloaded" | "slow_down" | "unavailable" => 503,
            "overloaded_error" => 529,
            _ => return None,
        })
    });
    named.unwrap_or(0)
}

/// `1h2m3.5s`、`20ms`，返回秒。
fn duration(text: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut rest = text.trim();
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let n: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let unit = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        total += n * match &rest[..unit] {
            "ms" => 0.001,
            "s" | "" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            "d" => 86400.0,
            _ => return None,
        };
        rest = &rest[unit..];
    }
    Some(total)
}

/// `2026-01-02T03:04:05Z`、`2026-01-02 03:04:05`、带时差的 RFC 3339，以及 HTTP 日期
/// `Fri, 02 Jan 2026 03:04:05 GMT`。没写时差当作 UTC。
pub(crate) fn date_ms(text: &str) -> Option<i64> {
    const MONTHS: &str = "janfebmaraprmayjunjulaugsepoctnovdec";
    let text = text.trim().to_lowercase();
    let (year, month, day, clock, zone) = if let Some((_, date)) = text.split_once(", ") {
        let mut parts = date.split(' ');
        let (day, month, year, clock) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        let month = MONTHS.find(month.get(..3)?)? as i64 / 3 + 1;
        (year.parse().ok()?, month, day.parse().ok()?, clock.to_owned(), 0)
    } else {
        let mut date = text.get(..10)?.split('-');
        let mut next = || date.next()?.parse::<i64>().ok();
        let (year, month, day) = (next()?, next()?, next()?);
        let zone = match text.get(19..).unwrap_or_default().trim_start_matches(|c: char| c == '.' || c.is_ascii_digit())
        {
            "" | "z" => 0,
            offset => {
                let sign = if offset.starts_with('-') { -1 } else { 1 };
                let (h, m) = offset.get(1..)?.split_once(':')?;
                sign * (h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?)
            }
        };
        (year, month, day, text.get(11..19)?.to_owned(), zone)
    };
    let mut clock = clock.split(':').map(|n| n.parse::<i64>().ok());
    let (h, m, s) = (clock.next()??, clock.next()??, clock.next()??);
    // 上游写什么年份都可能，不设界乘法会溢出。
    let day_ok = (1970..10_000).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day);
    if !day_ok || !(0..24).contains(&h) || !(0..60).contains(&m) || !(0..=60).contains(&s) {
        return None;
    }
    // Howard Hinnant 的 days_from_civil，公有领域。
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let of_era = y.rem_euclid(400) * 365 + y.rem_euclid(400) / 4 - y.rem_euclid(400) / 100 + of_year;
    let days = era * 146_097 + of_era - 719_468;
    Some((((days * 24 + h) * 60 + m - zone) * 60 + s) * 1000)
}
