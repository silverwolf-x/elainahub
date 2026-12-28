//! 写线程把一条请求记录解析成插件和日志共用的事实。只解析一次，出来的文字和头都已脱敏。
use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use elaina_plugin::outcome;
use hyper::HeaderMap;
use memchr::memmem;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::plugins::Plugins;
pub use crate::redact::HeaderList;
use crate::redact::{self, HeaderRules, Known, Side, redact, redact_pairs};
use crate::said::Said;
use crate::scan::session_header;
use crate::secrets::Secrets;
use crate::store::add_usage;
use crate::types::{
    AttemptFacts, Compact, CompactKind, Origin, Protocol, ReqFacts, RequestRecord, Try, Usage, UsageState,
};

const MAX_ERROR: usize = 300;
/// 模型名、档位这类短字段的上限。
const MAX_NAME: usize = 200;
/// 交给插件的正文上限。
const MAX_BODY: usize = 1024 * 1024;
/// 转发侧给的错误正文至多这么长，到了这个长度就当作被截断过。
const MAX_ERROR_BODY: usize = 64 * 1024;
/// 截断处可能正好切开一个密钥，剩下的半截认不出来，所以末尾多丢这么多。
const TORN: usize = 4096;

pub struct ParsedTry {
    pub seq: u8,
    pub channel_id: u32,
    pub account_id: u32,
    pub channel: Arc<str>,
    pub account: Arc<str>,
    pub official: Option<Arc<str>>,
    pub protocol: Protocol,
    /// 0 表示没有收到响应头。
    pub status: u16,
    pub duration_ms: u32,
    pub rule: u8,
    pub why: &'static str,
    pub facts: AttemptFacts,
    pub usage: Usage,
    pub usage_state: UsageState,
    /// 边答边压的那几轮，已经加在 `usage` 里。
    pub compacted: Option<Usage>,
    /// 最大的一轮有多少输入，含缓存。长上下文价看它。
    pub context: u64,
    pub req_headers: HeaderList,
    pub res_headers: HeaderList,
    /// 流内事件带来的头。
    pub stream_headers: HeaderList,
    pub turnstate_removed: bool,
    pub losses: Vec<Box<str>>,
}

pub struct Parsed {
    pub id: u64,
    pub origin: Origin,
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
    /// 正文收完了。这时 `facts` 里没有的，就是客户端没有写。
    pub complete: bool,
    /// 客户端程序，取自 `user-agent`，去掉版本。
    pub app: String,
    pub tries: Vec<ParsedTry>,
    pub skipped: Vec<(u32, Said)>,
    /// 失败原因，一句 `Said` 的 JSON。没有时是空串。
    pub error: String,
    pub plugins: Arc<Plugins>,
    /// 大于 0 表示这是若干条丢了明细的请求合并成的用量，`tries` 为空，`id` 没有意义。
    pub detail_lost: u32,
    /// 最终那次尝试的渠道、账号和用量。0 表示没有选出来。
    pub channel_id: u32,
    pub account_id: u32,
    pub usage: Usage,
    pub usage_state: UsageState,
    pub compact: Option<Compact>,
    /// 提交前失败时的请求正文，至多 1 MiB。
    pub request_body: String,
    /// 上游错误正文全文，至多 64 KiB。
    pub error_body: String,
    /// 读不懂的事件数。
    pub unread: u32,
}

type Obj<'a> = HashMap<String, &'a RawValue>;

fn child<'a>(o: &Obj<'a>, key: &str) -> Option<Obj<'a>> {
    serde_json::from_str(o.get(key)?.get()).ok()
}

fn children<'a>(o: &Obj<'a>, key: &str) -> Vec<Obj<'a>> {
    o.get(key).and_then(|raw| serde_json::from_str(raw.get()).ok()).unwrap_or_default()
}

fn text(o: &Obj<'_>, key: &str) -> Option<String> {
    serde_json::from_str::<String>(o.get(key)?.get()).ok().filter(|s| !s.is_empty())
}

fn count(o: &Obj<'_>, key: &str) -> Option<u64> {
    serde_json::from_str(o.get(key)?.get()).ok()
}

fn real(o: &Obj<'_>, key: &str) -> Option<f64> {
    serde_json::from_str(o.get(key)?.get()).ok()
}

/// 一次请求里压缩过的，`usage.iterations` 列出的各轮。
struct Rounds {
    all: Usage,
    compacted: Usage,
    /// 最大的一轮的全部输入。
    context: u64,
}

/// 一次尝试的响应事件里能读到的东西。
#[derive(Default)]
struct Found {
    model_first: Option<String>,
    model_last: Option<String>,
    model_head: Option<String>,
    effort: Option<String>,
    tier: Option<String>,
    top_p: Option<f64>,
    fingerprint: Option<String>,
    finish: Option<String>,
    fallbacks: Vec<Value>,
    safety: Vec<String>,
    headers: Vec<(String, String)>,
    usage: Usage,
    rounds: Option<Rounds>,
    reasoning: Option<u64>,
    cache_read: Option<u64>,
    any_usage: bool,
    /// 看到了最终用量，而不是开头或中途的。
    final_usage: bool,
    unread: u32,
}

/// 被截断的 JSON 里仍值得找的键。
const SALVAGED: [&str; 14] = [
    "model",
    "modelVersion",
    "usage",
    "usageMetadata",
    "service_tier",
    "system_fingerprint",
    "stop_reason",
    "finish_reason",
    "finishReason",
    "top_p",
    "reasoning",
    "output_config",
    "incomplete_details",
    "error",
];

/// 从半截 JSON 里捞出认识的键。引号前有反斜杠的是正文里的文字，不算。
fn salvage(hay: &[u8]) -> Obj<'_> {
    let mut out = Obj::new();
    for key in SALVAGED {
        let quoted = format!("\"{key}\"");
        for at in memmem::find_iter(hay, &quoted) {
            let rest = hay[at + quoted.len()..].trim_ascii_start();
            let (Some(rest), false) = (rest.strip_prefix(b":"), at > 0 && hay[at - 1] == b'\\') else { continue };
            let mut values = serde_json::Deserializer::from_slice(rest).into_iter::<&RawValue>();
            if let Some(Ok(value)) = values.next()
                && value.get() != "null"
            {
                out.insert(key.to_owned(), value);
            }
        }
    }
    out
}

/// 一份用量，和它有没有说缓存读、推理。OpenAI 的输入含缓存，Anthropic 的不含，归成互斥的四类。
fn counted(u: &Obj<'_>) -> (Usage, Option<u64>, Option<u64>) {
    let input = child(u, "prompt_tokens_details").or_else(|| child(u, "input_tokens_details"));
    let output = child(u, "completion_tokens_details").or_else(|| child(u, "output_tokens_details"));
    let detail = |o: &Option<Obj<'_>>, key| o.as_ref().and_then(|o| count(o, key));
    let cached = detail(&input, "cached_tokens").or_else(|| count(u, "prompt_cache_hit_tokens"));
    let written = detail(&input, "cache_write_tokens").unwrap_or(0);
    let total = count(u, "prompt_tokens").or_else(|| count(u, "input_tokens"));
    let read = cached.or_else(|| count(u, "cache_read_input_tokens"));
    let reasoning = detail(&output, "reasoning_tokens").or_else(|| detail(&output, "thinking_tokens"));
    (
        Usage {
            input: total.unwrap_or(0).saturating_sub(cached.unwrap_or(0)).saturating_sub(written),
            cache_read: read.unwrap_or(0),
            cache_write: count(u, "cache_creation_input_tokens").unwrap_or(written),
            cache_write_1h: child(u, "cache_creation")
                .and_then(|c| count(&c, "ephemeral_1h_input_tokens"))
                .unwrap_or(0),
            output: count(u, "completion_tokens").or_else(|| count(u, "output_tokens")).unwrap_or(0),
            reasoning: reasoning.unwrap_or(0),
        },
        read,
        reasoning,
    )
}

impl Found {
    /// `slice` 可以是一个 JSON 对象、一段 SSE 原文，或两者被截断后的一段。时间 O(长度)。
    fn slice(&mut self, slice: &[u8]) {
        let slice = slice.trim_ascii();
        if slice.is_empty() || slice == b"[DONE]" {
            return;
        }
        if let Ok(o) = serde_json::from_slice::<Obj<'_>>(slice) {
            return self.object(&o);
        }
        if slice[0] == b'['
            && let Ok(all) = serde_json::from_slice::<Vec<Obj<'_>>>(slice)
        {
            return all.iter().for_each(|o| self.object(o));
        }
        let framed = |line: &[u8]| line.starts_with(b"data:") || line.starts_with(b"event:");
        if !slice.split(|b| *b == b'\n').any(framed) {
            return self.broken(slice);
        }
        for (at, line) in slice.split(|b| *b == b'\n').enumerate() {
            let line = line.trim_ascii();
            if let Some(data) = line.strip_prefix(b"data:") {
                let data = data.trim_ascii();
                match serde_json::from_slice::<Obj<'_>>(data) {
                    Ok(o) => self.object(&o),
                    Err(_) if data.is_empty() || data == b"[DONE]" => {}
                    Err(_) => self.broken(data),
                }
            } else if at == 0 && !framed(line) && !line.is_empty() {
                // 从一行中间开始的切片。
                self.broken(line);
            }
        }
    }

    fn broken(&mut self, hay: &[u8]) {
        let o = salvage(hay);
        if o.is_empty() {
            self.unread += 1;
        } else {
            self.fields(&o, "");
        }
    }

    fn object(&mut self, o: &Obj<'_>) {
        let kind = text(o, "type").unwrap_or_default();
        self.fields(o, &kind);
        for inner in ["response", "message"] {
            if let Some(inner) = child(o, inner) {
                self.fields(&inner, &kind);
            }
        }
        if let Some(delta) = child(o, "delta") {
            self.ending(&delta);
        }
        if let Some(block) = child(o, "content_block") {
            self.fallback(&block);
        }
        if let Some(meta) = child(o, "metadata")
            && text(&meta, "type").is_some_and(|t| t == "safety_buffering")
        {
            let model = text(&meta, "retry_model").unwrap_or_default();
            self.safety.push(format!("stream retry_model={model}"));
        }
    }

    fn fallback(&mut self, block: &Obj<'_>) {
        if text(block, "type").is_none_or(|t| t != "fallback") {
            return;
        }
        let model = |key| text(block, key).or_else(|| text(&child(block, key)?, "model"));
        self.fallbacks.push(serde_json::json!({
            "from": model("from"), "to": model("to"), "trigger": text(block, "trigger"),
        }));
    }

    /// 结束原因。后面的盖掉前面的。
    fn ending(&mut self, o: &Obj<'_>) {
        for key in ["stop_reason", "finish_reason", "finishReason"] {
            if let Some(reason) = text(o, key) {
                self.finish = Some(reason);
            }
        }
        for list in ["choices", "candidates"] {
            for choice in children(o, list) {
                if let Some(reason) = text(&choice, "finish_reason").or_else(|| text(&choice, "finishReason")) {
                    self.finish = Some(reason);
                }
            }
        }
        if let Some(error) = child(o, "error") {
            let code = ["type", "code", "status"].iter().find_map(|key| text(&error, key));
            self.finish = code.or_else(|| Some("error".into()));
        } else if let Some(why) = child(o, "incomplete_details") {
            self.finish = text(&why, "reason").or_else(|| Some("incomplete".into()));
        } else if text(o, "object").is_some_and(|t| t == "response")
            && let Some(status) = text(o, "status").filter(|s| s != "in_progress" && s != "queued")
        {
            self.finish = Some(status);
        }
    }

    fn fields(&mut self, o: &Obj<'_>, kind: &str) {
        self.ending(o);
        if let Some(model) = text(o, "model").or_else(|| text(o, "modelVersion")) {
            self.model_first.get_or_insert_with(|| model.clone());
            self.model_last = Some(model);
        }
        let last = |slot: &mut Option<String>, value: Option<String>| *slot = value.or(slot.take());
        last(&mut self.tier, text(o, "service_tier"));
        last(&mut self.fingerprint, text(o, "system_fingerprint"));
        last(&mut self.effort, child(o, "reasoning").and_then(|r| text(&r, "effort")));
        last(&mut self.effort, child(o, "output_config").and_then(|r| text(&r, "effort")));
        self.top_p = real(o, "top_p").or(self.top_p);
        for block in children(o, "content") {
            self.fallback(&block);
        }
        if let Some(headers) = child(o, "headers") {
            for (name, raw) in &headers {
                // 数字和布尔原样留下。
                let value = text(&headers, name).unwrap_or_else(|| raw.get().to_owned());
                let name = name.to_ascii_lowercase();
                if name == "openai-model" || name == "x-openai-model" {
                    self.model_head = Some(value.clone());
                }
                self.headers.push((name, value));
            }
        }
        if let Some(u) = child(o, "usage") {
            self.count(&u);
            self.final_usage |= kind != "message_start";
            last(&mut self.tier, text(&u, "speed").or_else(|| text(&u, "service_tier")));
        }
        if let Some(u) = child(o, "usageMetadata") {
            self.gemini(&u);
            self.final_usage |= self.finish.is_some();
        }
    }

    /// 逐字段取最大值，因为流里的用量是累计的。
    fn count(&mut self, u: &Obj<'_>) {
        let (usage, read, reasoning) = counted(u);
        self.merge(usage, read, reasoning);
        let is_compaction = |round: &Obj<'_>| text(round, "type").is_some_and(|kind| kind == "compaction");
        let rounds = children(u, "iterations");
        if !rounds.iter().any(is_compaction) {
            return;
        }
        let mut sum = Rounds { all: Usage::default(), compacted: Usage::default(), context: 0 };
        for round in &rounds {
            let (one, ..) = counted(round);
            add_usage(&mut sum.all, &one);
            if is_compaction(round) {
                add_usage(&mut sum.compacted, &one);
            }
            sum.context = sum.context.max(one.context());
        }
        self.rounds = Some(sum);
    }

    fn gemini(&mut self, u: &Obj<'_>) {
        let get = |key| count(u, key);
        let (cached, thoughts) = (get("cachedContentTokenCount"), get("thoughtsTokenCount"));
        let input = get("promptTokenCount").unwrap_or(0) + get("toolUsePromptTokenCount").unwrap_or(0);
        self.merge(
            Usage {
                input: input.saturating_sub(cached.unwrap_or(0)),
                cache_read: cached.unwrap_or(0),
                output: get("candidatesTokenCount").unwrap_or(0) + thoughts.unwrap_or(0),
                reasoning: thoughts.unwrap_or(0),
                ..Usage::default()
            },
            cached,
            thoughts,
        );
    }

    fn merge(&mut self, u: Usage, read: Option<u64>, reasoning: Option<u64>) {
        let all = &mut self.usage;
        all.input = all.input.max(u.input);
        all.cache_read = all.cache_read.max(u.cache_read);
        all.cache_write = all.cache_write.max(u.cache_write);
        all.cache_write_1h = all.cache_write_1h.max(u.cache_write_1h);
        all.output = all.output.max(u.output);
        all.reasoning = all.reasoning.max(u.reasoning);
        self.cache_read = self.cache_read.max(read);
        self.reasoning = self.reasoning.max(reasoning);
        self.any_usage = true;
    }

    /// `cut` 表示响应没有收完。
    fn usage_state(&self, cut: bool) -> UsageState {
        if !self.any_usage {
            UsageState::Missing
        } else if self.final_usage && (!cut || self.finish.is_some()) {
            UsageState::Complete
        } else {
            UsageState::Partial
        }
    }
}

fn read(t: &Try) -> Found {
    let mut found = Found::default();
    // 要了 identity 却收到压缩体时读不了，不当成坏 JSON。
    if (200..300).contains(&t.status) && !compressed(&t.res_headers) {
        t.events.iter().for_each(|event| found.slice(event));
    }
    // Anthropic 的总数不含压缩那几轮。哪天含了，就不再加。
    if let Some(rounds) = &found.rounds
        && found.usage.context() < rounds.all.context()
    {
        add_usage(&mut found.usage, &rounds.compacted);
    }
    found
}

fn compressed(headers: &HeaderMap) -> bool {
    headers.get("content-encoding").is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
}

fn header(headers: &HeaderMap, names: &[&str]) -> Option<String> {
    let value = names.iter().find_map(|name| headers.get(*name))?;
    Some(String::from_utf8_lossy(value.as_bytes()).into_owned())
}

struct Context<'a> {
    known: Known<'a>,
    sent: &'a ReqFacts,
    efforts: &'a [(u8, Option<Box<str>>)],
    /// 最后一次尝试的响应没有收完。
    cut: bool,
}

fn attempt(t: Try, last: bool, ctx: &Context<'_>) -> (ParsedTry, u32) {
    let found = read(&t);
    let usage_state = found.usage_state(last && ctx.cut);
    let name = |value: Option<String>| value.map(|v| redact::text(v, &ctx.known, MAX_NAME));
    let changed = ctx.efforts.iter().find(|(seq, _)| *seq == t.seq);
    let effort = changed.map_or(&ctx.sent.effort, |(_, effort)| effort);
    let mut safety = found.safety;
    for part in ["enabled", "faster-model"] {
        if let Some(value) = header(&t.res_headers, &[format!("x-codex-safety-buffering-{part}").as_str()]) {
            safety.push(format!("{part}={value}"));
        }
    }
    let joined = |parts: Vec<String>| (!parts.is_empty()).then(|| parts.join("; "));
    let fallbacks = (!found.fallbacks.is_empty()).then(|| Value::from(found.fallbacks).to_string());
    let upstream_id = ["x-request-id", "request-id", "x-oai-request-id", "x-goog-request-id"];
    let stream_headers = found.headers.iter().map(|(name, value)| (name.as_str(), value.as_bytes()));
    let parsed = ParsedTry {
        seq: t.seq,
        channel_id: t.channel_id,
        account_id: t.account_id,
        channel: t.channel,
        account: t.account,
        official: t.official,
        protocol: t.protocol,
        status: t.status,
        duration_ms: t.duration_ms,
        rule: t.rule,
        why: t.why,
        facts: AttemptFacts {
            transport: t.transport,
            model_sent: redact::text(t.model_sent, &ctx.known, MAX_NAME),
            model_hdr: name(found.model_head.or_else(|| header(&t.res_headers, &["openai-model", "x-openai-model"]))),
            model_first: name(found.model_first),
            model_last: name(found.model_last),
            effort_sent: name(effort.as_deref().map(str::to_owned)),
            effort_reported: name(found.effort),
            tier_sent: name(ctx.sent.tier.as_deref().map(str::to_owned)),
            tier_reported: name(found.tier),
            top_p_sent: ctx.sent.top_p,
            top_p_reported: found.top_p,
            reasoning_tokens: found.reasoning.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
            cache_read: found.cache_read,
            finish: name(found.finish),
            fallback: name(fallbacks),
            safety: name(joined(safety)),
            system_fingerprint: name(found.fingerprint),
            upstream_request_id: name(header(&t.res_headers, &upstream_id)),
            ttft_ms: t.ttft_ms,
            body_bytes: t.body_bytes,
            partial: if compressed(&t.res_headers) { 2 } else { u8::from(t.partial) },
        },
        usage: found.usage,
        usage_state,
        compacted: found.rounds.as_ref().map(|rounds| rounds.compacted),
        context: found.rounds.map_or(found.usage.context(), |rounds| rounds.context),
        req_headers: redact(&t.req_headers, &ctx.known, Side::Request),
        res_headers: redact(&t.res_headers, &ctx.known, Side::Response),
        stream_headers: redact_pairs(stream_headers, &ctx.known, Side::Response),
        turnstate_removed: t.turnstate_removed,
        losses: t.losses,
    };
    // 本来就截断过的事件读不全，不算上游的错。
    (parsed, if t.partial { 0 } else { found.unread })
}

fn cut_short(outcome: u8) -> bool {
    matches!(outcome, outcome::CANCELED | outcome::INCOMPLETE)
}

/// 拼起来、遮盖、再截断到 `max`。
fn body(chunks: &[Bytes], known: &Known<'_>, max: usize) -> String {
    let total: usize = chunks.iter().map(Bytes::len).sum();
    let mut raw = Vec::with_capacity(total.min(max));
    for chunk in chunks {
        raw.extend_from_slice(&chunk[..chunk.len().min(max - raw.len())]);
    }
    let masked = redact::text(String::from_utf8_lossy(&raw).into_owned(), known, usize::MAX);
    let keep = if total < max { max } else { masked.len().saturating_sub(TORN) };
    redact::cut(masked, keep)
}

/// 遮盖并截断一句 `Said` 的参数。编号不动，参数里还可以有别的 `Said`。
fn hide(said: &mut Value, known: &Known<'_>) {
    match said {
        Value::String(text) => *text = redact::text(std::mem::take(text), known, MAX_ERROR),
        Value::Array(all) => all.iter_mut().for_each(|one| hide(one, known)),
        Value::Object(fields) => {
            fields.iter_mut().filter(|(name, _)| *name != "key").for_each(|(_, one)| hide(one, known));
        }
        _ => {}
    }
}

/// 压缩的种类和用量。响应里说边答边压过，就以它为准。
fn compact(asked: Option<CompactKind>, last: Option<&ParsedTry>) -> Option<Compact> {
    let round = last.and_then(|t| t.compacted);
    let ended = last.is_some_and(|t| t.facts.finish.as_deref() == Some("compaction"));
    let kind = if round.is_some() || ended { CompactKind::Inline } else { asked? };
    let usage = round.or(last.map(|t| t.usage)).unwrap_or_default();
    Some(Compact { kind, before: usage.context(), out: usage.output, after: None })
}

/// 时间 O(事件字节 + 正文字节 + 头字节 × 密钥数)。
pub fn parse(r: RequestRecord, secrets: &Secrets, rules: &HeaderRules) -> Parsed {
    let ctx = Context {
        known: Known::new(secrets, [&r.req.headers, &r.credentials]).with_rules(rules),
        sent: &r.req.facts,
        efforts: &r.efforts,
        cut: cut_short(r.outcome),
    };
    let known = &ctx.known;
    let error_body = body(std::slice::from_ref(&r.error_body), known, MAX_ERROR_BODY);
    let told = (!error_body.is_empty()).then(|| Said::new("error.detail").with("detail", error_body.as_str()));
    let mut error = r.error.or(told).map(Value::from);
    if let Some(error) = &mut error {
        hide(error, known);
    }
    let mut unread = 0;
    let total = r.tries.len();
    let mut tries = Vec::with_capacity(total);
    for (at, t) in (1..).zip(r.tries) {
        let (parsed, bad) = attempt(t, at == total, &ctx);
        unread += bad;
        tries.push(parsed);
    }
    let last = tries.last();
    let from_client = r.origin.is_client();
    let short = |text: &str| redact::text(text.to_owned(), known, MAX_NAME);
    let agent = header(&r.req.headers, &["user-agent"]).unwrap_or_default();
    Parsed {
        id: r.req.id,
        origin: r.origin,
        time_ms: r.time_ms,
        client: r.req.client,
        protocol: r.req.protocol,
        operation: r.req.operation,
        agent: r.req.agent,
        class: r.req.class,
        path: redact::text(r.req.path, known, MAX_ERROR),
        model: redact::text(r.req.model, known, MAX_NAME),
        facts: ReqFacts {
            effort: r.req.facts.effort.as_deref().map(|v| short(v).into()),
            tier: r.req.facts.tier.as_deref().map(|v| short(v).into()),
            // 正文晚收完时，`facts` 是照正文重算的，这里补看一次头。
            session_known: r.req.facts.session_known || session_header(&r.req.headers).is_some(),
            ..r.req.facts.clone()
        },
        complete: r.req.complete,
        app: short(agent.split(['/', '(']).next().unwrap_or_default().trim()),
        stream: r.req.stream,
        body_bytes: r.req.body_bytes,
        outcome: r.outcome,
        status: r.status,
        gw_us: r.gw_us,
        duration_ms: r.duration_ms,
        // 凭据在收到时就移走了，记录里补回来，值照样遮住。
        req_headers: redact_pairs(
            r.req
                .headers
                .iter()
                .chain(r.credentials.iter().filter(|_| from_client))
                .map(|(n, v)| (n.as_str(), v.as_bytes())),
            known,
            Side::Request,
        ),
        res_headers: redact(&r.res_headers, known, Side::Response),
        skipped: r.skipped,
        error: error.map_or_else(String::new, |error| error.to_string()),
        plugins: r.plugins,
        detail_lost: 0,
        channel_id: last.map_or(0, |t| t.channel_id),
        account_id: last.map_or(0, |t| t.account_id),
        usage: last.map(|t| t.usage).unwrap_or_default(),
        usage_state: last.map(|t| t.usage_state).unwrap_or_default(),
        compact: compact(r.req.facts.compact, last),
        request_body: body(&r.body, known, MAX_BODY),
        error_body,
        unread,
        tries,
    }
}

/// 明细要丢的时候只留用量。在转发线程上跑，只有写线程落后几千条时才会走到这里。
pub fn usage_of(t: &Try, outcome: u8) -> (Usage, UsageState) {
    let found = read(t);
    (found.usage, found.usage_state(cut_short(outcome)))
}
