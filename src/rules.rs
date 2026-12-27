//! 失败判定：一次尝试的结果对应冷却范围和下一步。编号见 docs/architecture.md 10.5。
use hyper::HeaderMap;
use hyper::header::RETRY_AFTER;

use crate::types::{AccountKind, Decision, Next, Scope};

/// 没有拿到可用响应的原因。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lost {
    /// 没连上，请求没有发出。
    Connect,
    Timeout,
}

pub struct Seen<'a> {
    /// 0 表示没有响应头。
    pub status: u16,
    pub headers: &'a HeaderMap,
    /// 上游错误正文的开头，可能为空。
    pub body: &'a [u8],
    pub lost: Option<Lost>,
    /// 编号见 `elaina_plugin::operation`。
    pub op: u8,
    pub kind: AccountKind,
    pub now_ms: i64,
}

/// v0.1 的粗粒度判定。A1 换成整张表。
pub fn classify(seen: &Seen<'_>) -> Decision {
    let after = |secs: i64| Some(seen.now_ms + secs * 1000);
    let retry_after = || {
        let secs = seen.headers.get(RETRY_AFTER).and_then(|v| v.to_str().ok()?.trim().parse::<u32>().ok());
        after(secs.map_or(30, i64::from).min(3600))
    };
    let (rule, scope, next, until_ms) = match seen.status {
        0 => (10, Scope::Account, Next::Candidate, None),
        401 => (31, Scope::Account, Next::Candidate, after(600)),
        402 => (23, Scope::Account, Next::Candidate, after(600)),
        403 => (34, Scope::Account, Next::Candidate, after(600)),
        404 => (43, Scope::None, Next::Candidate, None),
        429 => (22, Scope::Account, Next::Candidate, retry_after()),
        503 | 529 => (50, Scope::Account, Next::Candidate, None),
        408 | 500..=599 => (51, Scope::Account, Next::Candidate, None),
        _ => (42, Scope::None, Next::Stop, None),
    };
    Decision { rule, scope, next, until_ms }
}

/// 给人看的说明。
pub fn describe(rule: u8) -> &'static str {
    match rule {
        10 => "连接失败",
        22 => "被限流（429）",
        23 => "要求付费（402）",
        31 => "密钥无效（401）",
        34 => "被拒绝（403）",
        42 => "请求本身有误",
        43 => "地址不存在（404）",
        50 => "上游过载",
        51 => "上游内部错误",
        _ => "未识别的错误",
    }
}
