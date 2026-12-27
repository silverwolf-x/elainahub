//! 写线程把一条请求记录解析成插件和日志共用的事实。只解析一次，出来的文字和头都已脱敏。
use std::sync::Arc;

use crate::plugins::Plugins;
use crate::redact::{self, Known, Side, redact};
use crate::scan;
use crate::secrets::Secrets;
use crate::types::{AttemptFacts, Protocol, ReqFacts, RequestRecord, Try, Usage, UsageState};

const MAX_ERROR: usize = 300;

pub type HeaderList = Vec<(String, String)>;

pub struct ParsedTry {
    pub seq: u8,
    pub channel_id: u32,
    pub account_id: u32,
    pub channel: Arc<str>,
    pub account: Arc<str>,
    pub price_permille: u32,
    pub protocol: Protocol,
    /// 0 表示没有收到响应头。
    pub status: u16,
    pub duration_ms: u32,
    pub rule: u8,
    pub why: &'static str,
    pub facts: AttemptFacts,
    pub usage: Usage,
    pub usage_state: UsageState,
    pub req_headers: HeaderList,
    pub res_headers: HeaderList,
    pub turnstate_removed: bool,
    pub losses: Vec<Box<str>>,
}

pub struct Parsed {
    pub id: u64,
    pub time_ms: i64,
    pub client: Arc<str>,
    pub protocol: Protocol,
    pub operation: u8,
    pub agent: u8,
    pub class: u8,
    pub path: String,
    pub model: String,
    pub facts: ReqFacts,
    pub stream: bool,
    pub body_bytes: u64,
    /// 编号见 `elaina_plugin::outcome`。
    pub outcome: u8,
    /// 返回给客户端的状态码。0 表示客户端在收到响应前断开。
    pub status: u16,
    pub gw_us: u32,
    pub duration_ms: u32,
    pub req_headers: HeaderList,
    /// 发给客户端的头。
    pub res_headers: HeaderList,
    pub tries: Vec<ParsedTry>,
    pub skipped: Vec<(u32, Box<str>)>,
    /// 失败原因，至多 300 字节。
    pub error: String,
    pub plugins: Arc<Plugins>,
}

fn attempt(t: Try, known: &Known<'_>) -> ParsedTry {
    let (head, tail) = match t.events.as_slice() {
        [] => (&[][..], &[][..]),
        [one] => (&one[..], &[][..]),
        [first, .., last] => (&first[..], &last[..]),
    };
    let ok = (200..300).contains(&t.status);
    let usage = if ok { scan::usage(head, tail) } else { Usage::default() };
    let usage_state = if usage == Usage::default() { UsageState::Missing } else { UsageState::Complete };
    let reported = if ok { scan::reported_model(head, tail) } else { None };
    ParsedTry {
        seq: t.seq,
        channel_id: t.channel_id,
        account_id: t.account_id,
        channel: t.channel,
        account: t.account,
        price_permille: t.price_permille,
        protocol: t.protocol,
        status: t.status,
        duration_ms: t.duration_ms,
        rule: t.rule,
        why: t.why,
        facts: AttemptFacts {
            transport: t.transport,
            kind: None,
            model_sent: t.model_sent,
            model_hdr: None,
            model_first: reported,
            model_last: None,
            effort_sent: None,
            effort_reported: None,
            tier_sent: None,
            tier_reported: None,
            top_p_sent: None,
            top_p_reported: None,
            reasoning_tokens: None,
            cache_read: None,
            finish: None,
            fallback: None,
            safety: None,
            system_fingerprint: None,
            upstream_request_id: None,
            ttft_ms: t.ttft_ms,
            body_bytes: t.body_bytes,
            partial: t.partial,
        },
        usage,
        usage_state,
        req_headers: redact(&t.req_headers, known, Side::Request),
        res_headers: redact(&t.res_headers, known, Side::Response),
        turnstate_removed: t.turnstate_removed,
        losses: t.losses,
    }
}

pub fn parse(r: RequestRecord, secrets: &Secrets) -> Parsed {
    let known = &Known::new(secrets, [&r.req.headers, &r.credentials]);
    let error = if r.error.is_empty() { String::from_utf8_lossy(&r.error_body).into_owned() } else { r.error };
    Parsed {
        id: r.req.id,
        time_ms: r.time_ms,
        client: r.req.client,
        protocol: r.req.protocol,
        operation: r.req.operation,
        agent: r.req.agent,
        class: r.req.class,
        path: r.req.path,
        model: r.req.model,
        facts: r.req.facts,
        stream: r.req.stream,
        body_bytes: r.req.body_bytes,
        outcome: r.outcome,
        status: r.status,
        gw_us: r.gw_us,
        duration_ms: r.duration_ms,
        req_headers: redact(&r.req.headers, known, Side::Request),
        res_headers: redact(&r.res_headers, known, Side::Response),
        tries: r.tries.into_iter().map(|t| attempt(t, known)).collect(),
        skipped: r.skipped,
        error: redact::text(error, known, MAX_ERROR),
        plugins: r.plugins,
    }
}
