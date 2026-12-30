//! 把主程序的类型借成插件看得懂的视图，不复制正文和头。凭据在这里挡下。
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr;

use elaina_plugin::{AttemptView, Headers, List, RecordView, RequestView, RuleHit, Str, Tokens, TryView, Visit};
use hyper::HeaderMap;

use crate::secrets::Secrets;
use crate::store::parse::{HeaderList, Parsed, ParsedTry};
use crate::types::{AttemptState, RequestState, Usage, UsageState};

/// 名字像凭据的头，插件看不到。和落盘脱敏用同一条规则。
pub(super) fn is_credential(name: &str) -> bool {
    ["key", "auth", "authorization", "token"].iter().any(|end| name.ends_with(end))
        || ["secret", "password", "signature", "cookie"].iter().any(|part| name.contains(part))
}

/// 给插件看的一组头。读到哪个查哪个，插件不读就没有开销。
pub struct Shown<'a> {
    map: &'a HeaderMap,
    /// 客户端可能把密钥放进自定义头，上游可能在普通的头里回显它，所以名字和值都要查。
    known: Option<&'a Secrets>,
}

impl<'a> Shown<'a> {
    pub fn new(map: &'a HeaderMap, known: Option<&'a Secrets>) -> Shown<'a> {
        Shown { map, known }
    }

    pub fn headers(&self) -> Headers<'_> {
        Headers { ctx: ptr::from_ref(self).cast(), get: get_shown, each: each_shown }
    }

    fn allows(&self, name: &str, value: &[u8]) -> bool {
        !is_credential(name) && self.known.is_none_or(|known| !known.found_in(&String::from_utf8_lossy(value)))
    }
}

// SAFETY（以下四个）：`ctx` 是造这组头时放进去的引用，在视图有效期内有效。

extern "C" fn get_shown<'a>(ctx: *const c_void, name: Str<'_>) -> Str<'a> {
    let shown = unsafe { &*ctx.cast::<Shown<'a>>() };
    let Some(name) = name.text() else { return Str::NONE };
    let Some(value) = shown.map.get(name).map(|v| v.as_bytes()) else { return Str::NONE };
    // 查表不分大小写，挡凭据也不能分。
    let allowed = if name.bytes().any(|b| b.is_ascii_uppercase()) {
        shown.allows(&name.to_ascii_lowercase(), value)
    } else {
        shown.allows(name, value)
    };
    if allowed { Str::new(value) } else { Str::NONE }
}

extern "C" fn each_shown(ctx: *const c_void, visit: Visit, visit_ctx: *mut c_void) {
    let shown = unsafe { &*ctx.cast::<Shown<'_>>() };
    for (name, value) in shown.map {
        if shown.allows(name.as_str(), value.as_bytes()) {
            visit(visit_ctx, name.as_str().into(), Str::new(value.as_bytes()));
        }
    }
}

/// 写线程上的头已经脱敏，直接给。
fn recorded(list: &HeaderList) -> Headers<'_> {
    Headers { ctx: ptr::from_ref(list).cast(), get: get_recorded, each: each_recorded }
}

extern "C" fn get_recorded<'a>(ctx: *const c_void, name: Str<'_>) -> Str<'a> {
    let list = unsafe { &*ctx.cast::<HeaderList>() };
    let found = name.text().and_then(|name| list.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)));
    found.map_or(Str::NONE, |(_, value)| value.as_str().into())
}

extern "C" fn each_recorded(ctx: *const c_void, visit: Visit, visit_ctx: *mut c_void) {
    let list = unsafe { &*ctx.cast::<HeaderList>() };
    for (name, value) in list {
        visit(visit_ctx, name.as_str().into(), value.as_str().into());
    }
}

extern "C" fn get_none(_: *const c_void, _: Str<'_>) -> Str<'static> {
    Str::NONE
}

extern "C" fn each_none(_: *const c_void, _: Visit, _: *mut c_void) {}

pub const NO_HEADERS: Headers<'static> = Headers { ctx: ptr::null(), get: get_none, each: each_none };

fn text(value: Option<&str>) -> Str<'_> {
    value.map_or(Str::NONE, Str::from)
}

pub fn request<'a>(req: &'a RequestState, headers: Headers<'a>, models: &'a [Str<'a>]) -> RequestView<'a> {
    RequestView {
        protocol: req.protocol as u8,
        operation: req.operation,
        class: req.class,
        stream: u8::from(req.stream),
        id: req.id,
        client: (&*req.client).into(),
        model: req.model.as_str().into(),
        session: req.facts.session,
        effort: text(req.facts.effort.as_deref()),
        tier: text(req.facts.tier.as_deref()),
        top_p: req.facts.top_p.unwrap_or(f64::NAN),
        body_bytes: req.body_bytes,
        path: req.path.as_str().into(),
        headers,
        models: List::new(models),
    }
}

pub fn attempt<'a>(attempt: &AttemptState<'a>, request: &'a RequestView<'a>, headers: Headers<'a>) -> AttemptView<'a> {
    AttemptView {
        seq: attempt.seq,
        protocol: attempt.protocol as u8,
        request,
        channel: attempt.channel,
        account: attempt.account,
        model: attempt.model.into(),
        headers,
    }
}

pub fn recorded_request(record: &Parsed) -> RequestView<'_> {
    RequestView {
        protocol: record.protocol as u8,
        operation: record.operation,
        class: record.class,
        stream: u8::from(record.stream),
        id: record.id,
        client: (&*record.client).into(),
        model: record.model.as_str().into(),
        session: record.facts.session,
        effort: text(record.facts.effort.as_deref()),
        tier: text(record.facts.tier.as_deref()),
        top_p: record.facts.top_p.unwrap_or(f64::NAN),
        body_bytes: record.body_bytes,
        path: record.path.as_str().into(),
        headers: recorded(&record.req_headers),
        models: List::new(&[]),
    }
}

/// 每次尝试丢掉的字段路径，JSON 数组。都没有丢时是空的，不分配。
pub fn losses(record: &Parsed) -> Vec<String> {
    let one = |t: &ParsedTry| if t.losses.is_empty() { String::new() } else { serde_json::json!(t.losses).to_string() };
    if record.tries.iter().all(|t| t.losses.is_empty()) {
        return Vec::new();
    }
    record.tries.iter().map(one).collect()
}

fn tokens(usage: &Usage, state: UsageState) -> Tokens {
    Tokens {
        state: match state {
            UsageState::Complete => 0,
            UsageState::Partial => 1,
            UsageState::Missing => 2,
        },
        reported: 0,
        input: usage.input,
        cache_read: usage.cache_read,
        cache_write: usage.cache_write,
        cache_write_1h: usage.cache_write_1h,
        output: usage.output,
        reasoning: usage.reasoning,
    }
}

/// 放一个请求的各次尝试。平常的次数放在栈上，再多才分配。
pub struct Tries<'a> {
    room: [MaybeUninit<TryView<'a>>; 4],
    many: Vec<TryView<'a>>,
    protocols: Vec<u8>,
    officials: Vec<Str<'a>>,
    contexts: Vec<u64>,
}

impl<'a> Tries<'a> {
    pub fn new(
        record: &'a Parsed, losses: &'a [String], selected: impl Iterator<Item = (usize, &'a ParsedTry)>,
    ) -> Self {
        let mut batch = Self {
            room: [const { MaybeUninit::uninit() }; 4],
            many: Vec::new(),
            protocols: Vec::new(),
            officials: Vec::new(),
            contexts: Vec::new(),
        };
        let many = record.tries.len() > batch.room.len();
        for (slot, (t, view)) in tries(record, losses, selected).enumerate() {
            if many {
                batch.many.push(view);
            } else {
                batch.room[slot].write(view);
            }
            batch.protocols.push(t.protocol as u8);
            batch.officials.push(t.official.as_deref().map_or(Str::NONE, Str::from));
            batch.contexts.push(t.context);
        }
        batch
    }

    pub fn items(&self) -> (&[TryView<'a>], &[u8], &[Str<'a>], &[u64]) {
        let views: &[TryView<'a>] = if self.many.is_empty() {
            // SAFETY: 走栈上数组时，每个协议都对应一个已初始化的尝试。
            unsafe { std::slice::from_raw_parts(self.room.as_ptr().cast(), self.protocols.len()) }
        } else {
            &self.many
        };
        (views, &self.protocols, &self.officials, &self.contexts)
    }
}

/// `losses` 要么是空的，要么和 `record.tries` 一一对应。
fn tries<'a>(
    record: &'a Parsed, losses: &'a [String], selected: impl Iterator<Item = (usize, &'a ParsedTry)>,
) -> impl Iterator<Item = (&'a ParsedTry, TryView<'a>)> {
    let last = record.tries.len().saturating_sub(1);
    selected.map(move |(at, t)| {
        let f = &t.facts;
        (t, TryView {
            seq: t.seq,
            rule: t.rule,
            partial: f.partial,
            stream: u8::from(f.transport == crate::types::Transport::Sse),
            status: t.status,
            channel: t.channel_id,
            account: t.account_id,
            duration_ms: t.duration_ms,
            ttft_ms: f.ttft_ms.map_or(u32::MAX, |ms| ms.min(u32::MAX - 1)),
            body_bytes: f.body_bytes,
            tokens: Tokens {
                reported: u8::from(f.cache_read.is_some()) | u8::from(f.reasoning_tokens.is_some()) << 1,
                ..tokens(&t.usage, t.usage_state)
            },
            model_sent: f.model_sent.as_str().into(),
            model_head: text(f.model_hdr.as_deref()),
            model_first: text(f.model_first.as_deref()),
            model_last: text(f.model_last.as_deref()),
            effort_sent: text(f.effort_sent.as_deref()),
            effort_reported: text(f.effort_reported.as_deref()),
            tier_sent: text(f.tier_sent.as_deref()),
            tier_reported: text(f.tier_reported.as_deref()),
            top_p_sent: f.top_p_sent.unwrap_or(f64::NAN),
            top_p_reported: f.top_p_reported.unwrap_or(f64::NAN),
            finish: text(f.finish.as_deref()),
            fallback: text(f.fallback.as_deref()),
            safety: text(f.safety.as_deref()),
            fingerprint: text(f.system_fingerprint.as_deref()),
            upstream_request_id: text(f.upstream_request_id.as_deref()),
            // 解析结果里只有整个请求的错误文字，它说的是最后一次。
            error: text(Some(record.error.as_str()).filter(|e| at == last && !e.is_empty())),
            turnstate_removed: u8::from(t.turnstate_removed),
            response_headers: recorded(&t.res_headers),
            losses: text(losses.get(at).map(String::as_str).filter(|l| !l.is_empty())),
        })
    })
}

/// `body` 表示这个插件要请求正文。
pub fn record<'a>(
    record: &'a Parsed,
    request: &'a RequestView<'a>,
    (tries, protocols, officials, contexts): (&'a [TryView<'a>], &'a [u8], &'a [Str<'a>], &'a [u64]),
    body: bool,
    late: bool,
    body_rules: &'a [RuleHit<'a>],
) -> RecordView<'a> {
    let some = |text: &'a str| if text.is_empty() { Str::NONE } else { text.into() };
    RecordView {
        body_rules: List::new(body_rules),
        outcome: record.outcome,
        detail_lost: record.detail_lost,
        status: record.status,
        request,
        time_ms: record.time_ms,
        duration_ms: record.duration_ms,
        prefix: record.facts.prefix,
        channel: record.channel_id,
        account: record.account_id,
        tokens: tokens(&record.usage, record.usage_state),
        response_headers: recorded(&record.res_headers),
        tries: List::new(tries),
        request_body: if body { some(&record.request_body) } else { Str::NONE },
        error_body: some(&record.error_body),
        try_protocols: Str::new(protocols),
        try_officials: List::new(officials),
        late: late.into(),
        try_contexts: List::new(contexts),
    }
}
