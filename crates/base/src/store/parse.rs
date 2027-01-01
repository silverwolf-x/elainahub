//! 写线程把一条请求记录解析成插件和日志共用的事实。只解析一次，出来的文字和头都已脱敏。
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use bytes::Bytes;
use elaina_plugin::{operation, outcome};
use hyper::HeaderMap;
use memchr::memmem;
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::forward::encoding::encoded;
use crate::forward::native::generates;
use crate::forward::scan::session_header;
use crate::forward::tap;
use crate::forward::events::ROLLBACK_WHY;
use crate::plugins::Plugins;
use crate::routing::rules;
use crate::said::Said;
use crate::secrets::Secrets;
use crate::store::{add_usage, cost};
pub use crate::store::redact::HeaderList;
use crate::store::redact::{self, Known, redact, redact_pairs};
use crate::types::{
    AttemptFacts, AttemptTiming, Compact, CompactKind, Origin, Protocol, ReqFacts, RequestRecord, Transport, Try, Usage,
    UsageState,
};

const MAX_ERROR: usize = 300;
/// 模型名、档位这类短字段的上限。
pub(crate) const MAX_NAME: usize = 200;
/// 交给插件的正文上限。
const MAX_BODY: usize = 1024 * 1024;
/// 转发侧给的错误正文至多这么长，到了这个长度就当作被截断过。
const MAX_ERROR_BODY: usize = 64 * 1024;
/// 截断处可能正好切开一个密钥，剩下的半截认不出来，所以末尾多丢这么多。
const TORN: usize = 4096;

pub struct ParsedTry {
    pub seq: u32,
    pub channel_id: u32,
    pub account_id: u32,
    pub channel: Arc<str>,
    pub account: Arc<str>,
    pub official: Option<Arc<str>>,
    pub protocol: Protocol,
    /// 0 表示没有收到响应头。
    pub status: u16,
    pub started_ms: Option<i64>,
    pub duration_ms: u32,
    pub rule: u8,
    pub why: &'static str,
    pub error: Option<String>,
    pub facts: AttemptFacts,
    pub timing: AttemptTiming,
    pub usage: Usage,
    pub usage_state: UsageState,
    /// 边答边压的那几轮，已经加在 `usage` 里。
    pub compacted: Option<Usage>,
    /// 回复里发生的网页搜索次数。
    pub searches: u32,
    /// 最大的一轮有多少输入，含缓存。长上下文价看它。
    pub context: u64,
    /// 用量不全时收到的有效内容有多少字节，写库前拿它估用量，估完归零。
    pub received: u64,
    pub req_headers: HeaderList,
    pub res_headers: HeaderList,
    /// 流内事件带来的头。
    pub stream_headers: HeaderList,
    pub header_trace: Option<crate::types::HeaderTrace>,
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
    pub total_ms: u32,
    /// 只有流式的才有。
    pub ttft_ms: Option<u32>,
    pub first_text_ms: Option<u32>,
    pub req_headers: HeaderList,
    /// 发给客户端的头。
    pub res_headers: HeaderList,
    pub early_headers: bool,
    /// 正文收完了。这时 `facts` 里没有的，就是客户端没有写。
    pub complete: bool,
    /// 客户端程序，取自 `user-agent`，去掉版本。
    pub app: String,
    pub tries: Vec<ParsedTry>,
    pub body_rules: Vec<(u32, String)>,
    pub skipped: Vec<(u32, Said)>,
    /// 失败原因，一句 `Said` 的 JSON。没有时是空串。
    pub error: String,
    pub plugins: Arc<Plugins>,
    /// 大于 0 表示这是若干条丢了明细的请求合并成的用量，`tries` 为空，`id` 是写的时候给的，请求表里没有。
    pub detail_lost: u32,
    /// 最终那次尝试的渠道、账号和用量。0 表示没有选出来。
    pub channel_id: u32,
    pub account_id: u32,
    pub usage: Usage,
    pub usage_state: UsageState,
    pub compact: Option<Compact>,
    /// 提交前失败时的请求正文，至多 1 MiB，超出的省掉中间。
    pub request_body: String,
    /// 上游错误正文全文，至多 64 KiB。
    pub error_body: String,
    /// 读不懂的事件数。
    pub unread: u32,
    /// 这个请求在重发哪一条。
    pub resends: Option<u64>,
}

impl Parsed {
    pub(super) fn multiple_for_cost(&self) -> bool {
        operation::token_priced(self.operation)
            && self.tries.iter().filter(|t| t.why != ROLLBACK_WHY).take(2).count() == 2
    }

    pub(crate) fn billable_tries(&self) -> impl Iterator<Item = (usize, &ParsedTry)> {
        let last = self.tries.len().saturating_sub(1);
        self.tries.iter().enumerate().filter(move |(at, t)| {
            if t.why == ROLLBACK_WHY {
                return false;
            }
            let sent = !t.header_trace.as_ref().is_some_and(|trace| {
                matches!(trace.send, crate::types::HeaderSend::NotSent)
            });
            if self.operation == operation::ALPHA_SEARCH {
                return *at == last && cost::search_billable(t.status, t.rule, self.outcome, sent);
            }
            let canceled = self.outcome == outcome::CANCELED && *at == last;
            sent && operation::token_priced(self.operation)
                && elaina_plugin::billed(t.status, t.rule, t.facts.ttft_ms.is_some(), t.usage_state != UsageState::Missing, canceled)
        })
    }
}

/// 事件里的一个值。类型对不上就当没写，不连累整个事件。
struct Lax<T>(Option<T>);

/// 能从哪几种 JSON 值读出来。没覆盖的方法吃掉这个值，什么也不给。
trait Read<'de>: Sized {
    fn str(_: &str) -> Option<Self> {
        None
    }
    fn uint(_: u64) -> Option<Self> {
        None
    }
    fn float(_: f64) -> Option<Self> {
        None
    }
    fn map<A: MapAccess<'de>>(mut map: A) -> Result<Option<Self>, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(None)
    }
    fn seq<A: SeqAccess<'de>>(mut seq: A) -> Result<Option<Self>, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(None)
    }
}

impl<'de, T: Read<'de>> Deserialize<'de> for Lax<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Any<T>(PhantomData<T>);
        impl<'de, T: Read<'de>> Visitor<'de> for Any<T> {
            type Value = Lax<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("JSON")
            }
            fn visit_bool<E>(self, _: bool) -> Result<Lax<T>, E> {
                Ok(Lax(None))
            }
            fn visit_unit<E>(self) -> Result<Lax<T>, E> {
                Ok(Lax(None))
            }
            fn visit_str<E>(self, v: &str) -> Result<Lax<T>, E> {
                Ok(Lax(T::str(v)))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Lax<T>, E> {
                Ok(Lax(T::uint(v)))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Lax<T>, E> {
                Ok(Lax(u64::try_from(v).map_or_else(|_| T::float(v as f64), T::uint)))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Lax<T>, E> {
                Ok(Lax(T::float(v)))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Lax<T>, A::Error> {
                T::map(map).map(Lax)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Lax<T>, A::Error> {
                T::seq(seq).map(Lax)
            }
        }
        d.deserialize_any(Any(PhantomData))
    }
}

/// 空串当没写。
impl Read<'_> for String {
    fn str(v: &str) -> Option<Self> {
        (!v.is_empty()).then(|| v.to_owned())
    }
}

impl Read<'_> for u64 {
    fn uint(v: u64) -> Option<Self> {
        Some(v)
    }
}

impl Read<'_> for f64 {
    fn uint(v: u64) -> Option<Self> {
        Some(v as f64)
    }
    fn float(v: f64) -> Option<Self> {
        Some(v)
    }
}

impl<'de, T: Read<'de>> Read<'de> for Box<T> {
    fn map<A: MapAccess<'de>>(map: A) -> Result<Option<Self>, A::Error> {
        Ok(T::map(map)?.map(Box::new))
    }
}

/// 有一项读不出来，整个数组就不要。
impl<'de, T: Read<'de>> Read<'de> for Vec<T> {
    fn seq<A: SeqAccess<'de>>(mut seq: A) -> Result<Option<Self>, A::Error> {
        let (mut all, mut whole) = (Vec::new(), true);
        while let Some(Lax(one)) = seq.next_element::<Lax<T>>()? {
            match one {
                Some(one) => all.push(one),
                None => whole = false,
            }
        }
        Ok(whole.then_some(all))
    }
}

/// 固定字段的对象。重复的键后面的算数，不认识的键跳过。
macro_rules! object {
    ($name:ident { $($key:literal => $field:ident: $ty:ty,)* }) => {
        #[derive(Default)]
        struct $name {
            $($field: Option<$ty>,)*
        }

        impl<'de> Read<'de> for $name {
            fn map<A: MapAccess<'de>>(mut map: A) -> Result<Option<Self>, A::Error> {
                let mut out = Self::default();
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        $($key => out.$field = map.next_value::<Lax<$ty>>()?.0,)*
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(Some(out))
            }
        }
    };
}

object!(Node {
    "type" => kind: String,
    "object" => object: String,
    "status" => status: String,
    "code" => code: String,
    "reason" => reason: String,
    "model" => model: String,
    "modelVersion" => model_version: String,
    "service_tier" => service_tier: String,
    "system_fingerprint" => fingerprint: String,
    "stop_reason" => stop_reason: String,
    "finish_reason" => finish_reason: String,
    "finishReason" => finish_camel: String,
    "effort" => effort: String,
    "retry_model" => retry_model: String,
    "trigger" => trigger: String,
    "from" => from: Name,
    "to" => to: Name,
    "top_p" => top_p: f64,
    "headers" => headers: Headers,
    "usage" => usage: Tokens,
    "usageMetadata" => usage_metadata: Tokens,
    "choices" => choices: Vec<Node>,
    "candidates" => candidates: Vec<Node>,
    "content" => content: Vec<Node>,
    "response" => response: Box<Node>,
    "message" => message: Box<Node>,
    "delta" => delta: Box<Node>,
    "content_block" => content_block: Box<Node>,
    "metadata" => metadata: Box<Node>,
    "error" => error: Box<Node>,
    "incomplete_details" => incomplete: Box<Node>,
    "reasoning" => reasoning: Box<Node>,
    "output_config" => output_config: Box<Node>,
    "id" => id: String,
    "name" => name: String,
    "item" => item: Box<Node>,
    "action" => action: Box<Node>,
    "output" => output: Vec<Node>,
    "annotations" => annotations: Vec<Node>,
    "groundingMetadata" => grounding: Box<Node>,
    "webSearchQueries" => queries: Vec<String>,
});

object!(ServerTools {
    "web_search_requests" => searches: u64,
});

object!(Tokens {
    "type" => kind: String,
    "speed" => speed: String,
    "service_tier" => service_tier: String,
    "prompt_tokens" => prompt: u64,
    "input_tokens" => input: u64,
    "completion_tokens" => completion: u64,
    "output_tokens" => output: u64,
    "prompt_cache_hit_tokens" => cache_hit: u64,
    "cache_read_input_tokens" => cache_read: u64,
    "cache_creation_input_tokens" => cache_creation_input: u64,
    "prompt_tokens_details" => prompt_details: Details,
    "input_tokens_details" => input_details: Details,
    "completion_tokens_details" => completion_details: Details,
    "output_tokens_details" => output_details: Details,
    "cache_creation" => cache_creation: CacheCreation,
    "iterations" => iterations: Vec<Tokens>,
    "server_tool_use" => server_tools: ServerTools,
    "promptTokenCount" => prompt_count: u64,
    "toolUsePromptTokenCount" => tool_count: u64,
    "cachedContentTokenCount" => cached_count: u64,
    "candidatesTokenCount" => candidates_count: u64,
    "thoughtsTokenCount" => thoughts_count: u64,
});

object!(InteractionCounts {
    "total_input_tokens" => input: u64,
    "total_cached_tokens" => cached: u64,
    "total_tool_use_tokens" => tool: u64,
    "total_output_tokens" => output: u64,
    "total_thought_tokens" => thoughts: u64,
});

object!(InteractionMetadata {
    "total_usage" => total: InteractionCounts,
});

#[derive(Deserialize)]
pub struct Interaction {
    pub id: Option<String>,
    pub status: Option<String>,
    usage: Option<Lax<InteractionCounts>>,
    service_tier: Option<Lax<String>>,
}

impl Interaction {
    pub fn observe(self, report: &mut InteractionUsage, finish: Option<&'static str>) {
        report.observe(self.usage.and_then(|u| u.0), finish);
        if let Some(Lax(Some(tier))) = self.service_tier {
            report.tier = Some(tier);
        }
    }

    pub fn finish(&self) -> Option<&'static str> {
        match self.status.as_deref()? {
            "completed" => Some("completed"),
            "requires_action" => Some("requires_action"),
            "requires_continuation" => Some("requires_continuation"),
            "cancelled" => Some("cancelled"),
            "failed" => Some("failed"),
            "incomplete" => Some("incomplete"),
            _ => None,
        }
    }


}

#[derive(Deserialize)]
pub(crate) struct InteractionEvent {
    pub(crate) event_type: Option<String>,
    pub interaction: Option<Interaction>,
    pub(crate) interaction_id: Option<String>,
    service_tier: Option<Lax<String>>,
    usage: Option<Lax<InteractionCounts>>,
    metadata: Option<Lax<InteractionMetadata>>,
}

impl InteractionEvent {
    pub fn observe(self, report: &mut InteractionUsage, delta: bool, finish: Option<&'static str>) {
        if let Some(Lax(Some(tier))) = self.service_tier {
            report.tier = Some(tier);
        }
        let counts = if delta {
            self.metadata.and_then(|m| m.0?.total)
        } else {
            self.usage.and_then(|u| u.0)
        };
        report.observe(counts, finish);
    }
}

#[derive(Clone, Debug, Default)]
pub struct InteractionUsage {
    usage: Usage,
    state: UsageState,
    finish: Option<&'static str>,
    cached: Option<u64>,
    thoughts: Option<u64>,
    tier: Option<String>,
    /// 创建的是后台任务。
    pub background: bool,
}

impl InteractionUsage {
    /// 等客户端操作的任务还会继续累计；没有终态用量时也不能拿中间值结算。
    pub fn finished(self) -> Option<(Usage, Option<String>)> {
        (matches!(self.finish, Some("completed" | "failed" | "cancelled" | "incomplete"))
            && self.state == UsageState::Complete && self.usage != Usage::default())
            .then_some((self.usage, self.tier))
    }

    fn observe(&mut self, counts: Option<InteractionCounts>, finish: Option<&'static str>) {
        self.finish = finish.or(self.finish);
        let Some(InteractionCounts { input, cached, tool, output, thoughts }) = counts else { return };
        if [input, cached, tool, output, thoughts].iter().all(Option::is_none) {
            return;
        }
        // 官方样例推断：输入含缓存，输出与思考分列。工具提示词独立于输入的证据较弱，沿用 generateContent 计费口径。
        let input = u128::from(input.unwrap_or(0)) + u128::from(tool.unwrap_or(0));
        self.usage = Usage {
            input: input.saturating_sub(u128::from(cached.unwrap_or(0))).min(u128::from(u64::MAX)) as u64,
            cache_read: cached.unwrap_or(0),
            output: output.unwrap_or(0).saturating_add(thoughts.unwrap_or(0)),
            reasoning: thoughts.unwrap_or(0),
            ..Usage::default()
        };
        self.cached = cached;
        self.thoughts = thoughts;
        self.state = if finish.is_some() { UsageState::Complete } else { UsageState::Partial };
    }
}

fn interaction_body_usage(data: &[u8]) -> Result<InteractionUsage, serde_json::Error> {
    let interaction = serde_json::from_slice::<Interaction>(data)?;
    let mut report = InteractionUsage::default();
    let finish = interaction.finish();
    interaction.observe(&mut report, finish);
    Ok(report)
}

object!(Details {
    "cached_tokens" => cached: u64,
    "cache_write_tokens" => cache_write: u64,
    "reasoning_tokens" => reasoning: u64,
    "thinking_tokens" => thinking: u64,
});

object!(CacheCreation {
    "ephemeral_1h_input_tokens" => hour: u64,
});

/// 降级的一端：直接写模型名，或一个带 `model` 的对象。
struct Name(Option<String>);

impl<'de> Read<'de> for Name {
    fn str(v: &str) -> Option<Self> {
        Some(Name(String::str(v)))
    }
    fn map<A: MapAccess<'de>>(map: A) -> Result<Option<Self>, A::Error> {
        Ok(Node::map(map)?.map(|node| Name(node.model)))
    }
}

/// 流内事件带的头。数字和布尔原样留下。
struct Headers(Vec<(String, String)>);

impl<'de> Read<'de> for Headers {
    fn map<A: MapAccess<'de>>(mut map: A) -> Result<Option<Self>, A::Error> {
        let mut all = HashMap::new();
        while let Some((name, raw)) = map.next_entry::<String, Box<RawValue>>()? {
            all.insert(name, raw);
        }
        let value = |raw: Box<RawValue>| {
            let text = serde_json::from_str::<String>(raw.get()).ok().filter(|s| !s.is_empty());
            text.unwrap_or_else(|| raw.get().to_owned())
        };
        Ok(Some(Headers(all.into_iter().map(|(name, raw)| (name, value(raw))).collect())))
    }
}

/// 读一段 JSON。只有读失败时才修一遍再读。时间 O(长度)。
fn lax<'de, T: Read<'de>>(json: &'de [u8]) -> Result<Option<T>, serde_json::Error> {
    serde_json::from_slice::<Lax<T>>(json).map(|read| read.0)
}

/// 整段是一个 JSON 对象时读出来。
fn node(json: &[u8]) -> Option<Node> {
    whole(json)
}

/// 读不出来的字符串（比如孤立的代理项）只丢它那个字段。
fn whole<T: for<'de> Read<'de>>(json: &[u8]) -> Option<T> {
    match lax(json) {
        Ok(read) => read,
        Err(_) => lax(&mend(json)?).ok()?,
    }
}

/// 结构完好的 JSON 里，把解不开的字符串值换成空串（空串当没写）。键不动。没有可换的返回 `None`。
fn mend(json: &[u8]) -> Option<Vec<u8>> {
    serde_json::from_str::<IgnoredAny>(std::str::from_utf8(json).ok()?).ok()?;
    let (mut out, mut copied, mut at) = (Vec::new(), 0, 0);
    while let Some(open) = memchr::memchr(b'"', &json[at..]) {
        let start = at + open;
        let mut end = start + 1;
        loop {
            match json.get(end)? {
                b'"' => break,
                b'\\' => end += 2,
                _ => end += 1,
            }
        }
        at = end + 1;
        if !json[at..].trim_ascii_start().starts_with(b":") && serde_json::from_slice::<String>(&json[start..at]).is_err()
        {
            out.extend_from_slice(&json[copied..start]);
            out.extend_from_slice(b"\"\"");
            copied = at;
        }
    }
    (copied > 0).then(|| {
        out.extend_from_slice(&json[copied..]);
        out
    })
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
    provisional_response_usage: bool,
    gemini_usage: bool,
    unread: u32,
    /// 回复里见到的搜索编号，同一次只记一遍。
    search_ids: Vec<String>,
    /// 用量里报的，或只看得出搜过（算一次）的次数；和编号数取大的。
    searches: u64,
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

/// 从半截 JSON 里捞出认识的键，拼成一个对象。引号前有反斜杠的是正文里的文字，不算。
fn salvage(hay: &[u8]) -> Option<Node> {
    let mut out = vec![b'{'];
    for key in SALVAGED {
        let quoted = format!("\"{key}\"");
        let mut last = None;
        for at in memmem::find_iter(hay, &quoted) {
            let rest = hay[at + quoted.len()..].trim_ascii_start();
            let (Some(rest), false) = (rest.strip_prefix(b":"), at > 0 && hay[at - 1] == b'\\') else { continue };
            let mut values = serde_json::Deserializer::from_slice(rest).into_iter::<&RawValue>();
            if let Some(Ok(value)) = values.next()
                && value.get() != "null"
            {
                last = Some(value);
            }
        }
        let Some(value) = last else { continue };
        let pair = format!("{quoted}:{}", value.get());
        // 单独读不出来的值只丢它自己。
        if node(format!("{{{pair}}}").as_bytes()).is_none() {
            continue;
        }
        if out.len() > 1 {
            out.push(b',');
        }
        out.extend_from_slice(pair.as_bytes());
    }
    if out.len() == 1 {
        return None;
    }
    out.push(b'}');
    node(&out)
}

/// 一份用量，和它有没有说缓存读、推理。OpenAI 的输入含缓存，Anthropic 的不含，归成互斥的四类。
fn counted(u: &Tokens) -> Option<(Usage, Option<u64>, Option<u64>)> {
    let input = u.prompt_details.as_ref().or(u.input_details.as_ref());
    let output = u.completion_details.as_ref().or(u.output_details.as_ref());
    let cached = input.and_then(|d| d.cached).or(u.cache_hit);
    let written = input.and_then(|d| d.cache_write);
    let total = u.prompt.or(u.input);
    let read = cached.or(u.cache_read);
    let reasoning = output.and_then(|d| d.reasoning).or_else(|| output.and_then(|d| d.thinking));
    let write = u.cache_creation_input.or(written);
    let hour = u.cache_creation.as_ref().and_then(|c| c.hour);
    let output = u.completion.or(u.output);
    if [total, read, write, hour, output, reasoning].iter().all(Option::is_none) {
        return None;
    }
    Some((
        Usage {
            input: total.unwrap_or(0).saturating_sub(cached.unwrap_or(0)).saturating_sub(written.unwrap_or(0)),
            cache_read: read.unwrap_or(0),
            cache_write: write.unwrap_or(0),
            cache_write_1h: hour.unwrap_or(0),
            output: output.unwrap_or(0),
            reasoning: reasoning.unwrap_or(0),
        },
        read,
        reasoning,
    ))
}

impl Found {
    /// `slice` 可以是一个 JSON 对象、一段 SSE 原文，或两者被截断后的一段。时间 O(长度)。
    fn slice(&mut self, slice: &[u8]) {
        let slice = slice.trim_ascii();
        if slice.is_empty() || slice == b"[DONE]" {
            return;
        }
        if let Some(o) = node(slice) {
            return self.object(o);
        }
        if slice[0] == b'['
            && let Some(all) = whole::<Vec<Node>>(slice)
        {
            return all.into_iter().for_each(|o| self.object(o));
        }
        let framed = |line: &[u8]| line.starts_with(b"data:") || line.starts_with(b"event:");
        if !slice.split(|b| *b == b'\n').any(framed) {
            return self.broken(slice);
        }
        for (at, line) in slice.split(|b| *b == b'\n').enumerate() {
            let line = line.trim_ascii();
            if let Some(data) = line.strip_prefix(b"data:") {
                let data = data.trim_ascii();
                match node(data) {
                    Some(o) => self.object(o),
                    None if data.is_empty() || data == b"[DONE]" => {}
                    None => self.broken(data),
                }
            } else if at == 0 && !framed(line) && !line.is_empty() {
                // 从一行中间开始的切片。
                self.broken(line);
            }
        }
    }

    fn broken(&mut self, hay: &[u8]) {
        match salvage(hay) {
            Some(mut o) => {
                // 长事件只留下头尾。捞不到数字时，仍保留已知的临时用量。
                if self.provisional_response_usage
                    && !self.final_usage
                    && o.usage.as_ref().and_then(counted).is_some()
                {
                    self.clear_usage();
                }
                self.fields(&mut o, "");
            }
            None => self.unread += 1,
        }
    }

    fn object(&mut self, mut o: Node) {
        let kind = o.kind.clone().unwrap_or_default();
        self.fields(&mut o, &kind);
        if let Some(response) = &mut o.response {
            // 完整的结束事件带整份用量，空用量也不能沿用开头的估计。
            if matches!(kind.as_str(), "response.completed" | "response.incomplete") {
                self.clear_usage();
            }
            self.fields(response, &kind);
        }
        if let Some(message) = &mut o.message {
            self.fields(message, &kind);
        }
        if let Some(delta) = &o.delta {
            self.ending(delta);
        }
        if let Some(mut block) = o.content_block {
            self.searched(&mut block);
            self.fallback(*block);
        }
        if let Some(item) = &mut o.item {
            self.searched(item);
        }
        if let Some(meta) = o.metadata
            && meta.kind.as_deref() == Some("safety_buffering")
        {
            let model = meta.retry_model.unwrap_or_default();
            self.safety.push(format!("stream retry_model={model}"));
        }
    }

    /// 只认回复里真的发生的搜索，请求里带着搜索工具不算。
    fn searched(&mut self, o: &mut Node) {
        let search = match o.kind.as_deref() {
            // 打开网页和页内查找也是这个类型，只数搜完的搜索。
            Some("web_search_call") => {
                o.status.as_deref() == Some("completed")
                    && o.action.as_ref().and_then(|a| a.kind.as_deref()).is_none_or(|kind| kind == "search")
            }
            Some("server_tool_use") => o.name.as_deref() == Some("web_search"),
            Some("url_citation") => {
                self.searches = self.searches.max(1);
                false
            }
            _ => false,
        };
        if search {
            match o.id.take() {
                Some(id) if !self.search_ids.contains(&id) => self.search_ids.push(id),
                Some(_) => {}
                None => self.searches = self.searches.max(1),
            }
        }
        if let Some(g) = &o.grounding {
            let queries = g.queries.as_ref().map_or(0, |q| q.len() as u64);
            self.searches = self.searches.max(queries);
        }
        let nested = [&mut o.output, &mut o.annotations, &mut o.choices, &mut o.candidates];
        for child in nested.into_iter().flatten().flatten() {
            self.searched(child);
        }
        for child in [&mut o.message, &mut o.delta].into_iter().flatten() {
            self.searched(child);
        }
    }

    fn fallback(&mut self, block: Node) {
        if block.kind.as_deref() != Some("fallback") {
            return;
        }
        let model = |name: Option<Name>| name.and_then(|n| n.0);
        self.fallbacks.push(serde_json::json!({
            "from": model(block.from), "to": model(block.to), "trigger": block.trigger,
        }));
    }

    /// 结束原因。后面的盖掉前面的。
    fn ending(&mut self, o: &Node) {
        for reason in [&o.stop_reason, &o.finish_reason, &o.finish_camel].into_iter().flatten() {
            self.finish = Some(reason.clone());
        }
        for choice in [&o.choices, &o.candidates].into_iter().flatten().flatten() {
            if let Some(reason) = choice.finish_reason.as_ref().or(choice.finish_camel.as_ref()) {
                self.finish = Some(reason.clone());
            }
        }
        if let Some(error) = &o.error {
            let code = error.kind.as_ref().or(error.code.as_ref()).or(error.status.as_ref());
            self.finish = Some(code.cloned().unwrap_or_else(|| "error".into()));
        } else if let Some(why) = &o.incomplete {
            self.finish = Some(why.reason.clone().unwrap_or_else(|| "incomplete".into()));
        } else if o.object.as_deref() == Some("response")
            && let Some(status) = o.status.as_deref().filter(|s| *s != "in_progress" && *s != "queued")
        {
            self.finish = Some(status.to_owned());
        }
    }

    /// 读走 `o` 里的值。
    fn fields(&mut self, o: &mut Node, kind: &str) {
        self.ending(o);
        if let Some(model) = o.model.take().or_else(|| o.model_version.take()) {
            self.model_first.get_or_insert_with(|| model.clone());
            self.model_last = Some(model);
        }
        let last = |slot: &mut Option<String>, value: Option<String>| *slot = value.or(slot.take());
        last(&mut self.tier, o.service_tier.take());
        last(&mut self.fingerprint, o.fingerprint.take());
        last(&mut self.effort, o.reasoning.take().and_then(|r| r.effort));
        last(&mut self.effort, o.output_config.take().and_then(|r| r.effort));
        self.top_p = o.top_p.or(self.top_p);
        self.searched(o);
        for mut block in o.content.take().into_iter().flatten() {
            self.searched(&mut block);
            self.fallback(block);
        }
        for (name, value) in o.headers.take().into_iter().flat_map(|h| h.0) {
            let name = name.to_ascii_lowercase();
            if name == "openai-model" || name == "x-openai-model" {
                self.model_head = Some(value.clone());
            }
            self.headers.push((name, value));
        }
        if let Some(u) = o.usage.take() {
            if let Some(n) = u.server_tools.as_ref().and_then(|s| s.searches) {
                self.searches = self.searches.max(n);
            }
            if self.count(&u) {
                if matches!(kind, "response.created" | "response.in_progress" | "response.queued") {
                    self.provisional_response_usage = true;
                } else if kind != "message_start" {
                    self.final_usage = true;
                }
            }
            last(&mut self.tier, u.speed.or(u.service_tier));
        }
        if let Some(u) = o.usage_metadata.take() {
            self.gemini(&u);
        }
    }

    fn clear_usage(&mut self) {
        self.usage = Usage::default();
        self.rounds = None;
        self.reasoning = None;
        self.cache_read = None;
        self.any_usage = false;
        self.final_usage = false;
        self.provisional_response_usage = false;
    }

    /// 流里的用量是累计的。
    fn count(&mut self, u: &Tokens) -> bool {
        if u.kind.as_deref() == Some("duration") {
            return false;
        }
        let counted_total = counted(u);
        if let Some((usage, read, reasoning)) = counted_total {
            self.merge(usage, read, reasoning);
        }
        let is_compaction = |round: &Tokens| round.kind.as_deref() == Some("compaction");
        let rounds = u.iterations.as_deref().unwrap_or_default();
        if !rounds.iter().any(is_compaction) {
            return counted_total.is_some();
        }
        let mut sum = Rounds { all: Usage::default(), compacted: Usage::default(), context: 0 };
        for round in rounds {
            let Some((one, ..)) = counted(round) else { continue };
            add_usage(&mut sum.all, &one);
            if is_compaction(round) {
                add_usage(&mut sum.compacted, &one);
            }
            sum.context = sum.context.max(one.context());
        }
        self.rounds = Some(sum);
        counted_total.is_some()
    }

    fn gemini(&mut self, u: &Tokens) {
        let (cached, thoughts) = (u.cached_count, u.thoughts_count);
        if [u.prompt_count, u.tool_count, cached, u.candidates_count, thoughts].iter().all(Option::is_none) {
            return;
        }
        self.gemini_usage = true;
        let input = u.prompt_count.unwrap_or(0) + u.tool_count.unwrap_or(0);
        self.merge(
            Usage {
                input: input.saturating_sub(cached.unwrap_or(0)),
                cache_read: cached.unwrap_or(0),
                output: u.candidates_count.unwrap_or(0) + thoughts.unwrap_or(0),
                reasoning: thoughts.unwrap_or(0),
                ..Usage::default()
            },
            cached,
            thoughts,
        );
    }

    fn merge(&mut self, u: Usage, read: Option<u64>, reasoning: Option<u64>) {
        let all = &mut self.usage;
        // 输入那几类是同一个总数的分法，整组换；逐个取最大会把后来才分出的缓存记两遍。
        if u.context() >= all.context() {
            // Claude 结尾常常不带 5 分钟、1 小时的明细，开头报的 1 小时数要留着。
            all.cache_write_1h = u.cache_write_1h.max(all.cache_write_1h.min(u.cache_write));
            (all.input, all.cache_read, all.cache_write) = (u.input, u.cache_read, u.cache_write);
        }
        all.output = all.output.max(u.output);
        all.reasoning = all.reasoning.max(u.reasoning);
        self.cache_read = self.cache_read.or(read).map(|_| all.cache_read);
        self.reasoning = self.reasoning.max(reasoning);
        self.any_usage = true;
    }

    /// `cut` 表示响应没有收完。
    fn usage_state(&self, cut: bool) -> UsageState {
        if !self.any_usage {
            UsageState::Missing
        } else if self.gemini_usage && self.finish.is_some() || self.final_usage && (!cut || self.finish.is_some()) {
            UsageState::Complete
        } else {
            UsageState::Partial
        }
    }
}

fn read(t: &Try) -> Found {
    let mut found = Found::default();
    // 网关解不了的压缩体读不了，不当成坏 JSON。
    if (200..300).contains(&t.status) && (t.timing.decoded || !encoded(&t.res_headers)) {
        if let Some(observed) = &t.interaction {
            let captured;
            let report = if let [body] = t.events.as_slice() {
                captured = match interaction_body_usage(body) {
                    Ok(usage) => usage,
                    Err(error) => {
                        if !t.partial {
                            log::warn!("交互正文的用量无法解析，位置 {}:{}", error.line(), error.column());
                            found.unread = 1;
                        }
                        return found;
                    }
                };
                &captured
            } else {
                observed.as_ref()
            };
            found.usage = report.usage;
            found.any_usage = report.state != UsageState::Missing;
            found.final_usage = report.state == UsageState::Complete && !t.partial;
            found.cache_read = report.cached;
            found.reasoning = report.thoughts;
            found.finish = report.finish.map(str::to_owned);
            found.tier.clone_from(&report.tier);
            return found;
        }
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

fn header(headers: &HeaderMap, names: &[&str]) -> Option<String> {
    let value = names.iter().find_map(|name| headers.get(*name))?;
    Some(String::from_utf8_lossy(value.as_bytes()).into_owned())
}

/// 客户端程序：`user-agent` 去掉版本。没有写时为空。
pub(crate) fn program(headers: &HeaderMap) -> String {
    let agent = header(headers, &["user-agent"]).unwrap_or_default();
    agent.split(['/', '(']).next().unwrap_or_default().trim().to_owned()
}

struct Context<'a> {
    known: Known<'a>,
    sent: &'a ReqFacts,
    efforts: &'a [(u32, Option<Box<str>>)],
    /// 最后一次尝试的响应没有收完。
    cut: bool,
    generates: bool,
}

fn attempt(t: Try, last: bool, ctx: &Context<'_>) -> (ParsedTry, u32) {
    let found = read(&t);
    let usage_state = if ctx.generates && t.ttft_ms.is_some() && found.usage == Usage::default() {
        UsageState::Missing
    } else {
        found.usage_state(last && ctx.cut)
    };
    let received = match t.events.as_slice() {
        _ if usage_state == UsageState::Complete => 0,
        [body] if t.received == 0 && t.transport == Transport::Http
            && t.interaction.as_ref().is_none_or(|report| !report.background) =>
        {
            tap::body_bytes(t.protocol, t.interaction.is_some(), body)
        }
        _ => t.received,
    };
    let name = |value: Option<String>| value.map(|v| redact::text(v, &ctx.known, MAX_NAME));
    let changed = ctx.efforts.iter().find(|(seq, _)| *seq == t.seq);
    let effort = changed.map_or(&ctx.sent.effort, |(_, effort)| effort);
    let mut safety = found.safety;
    for part in ["enabled", "faster-model"] {
        if let Some(value) = header(&t.res_headers, &[format!("x-codex-safety-buffering-{part}").as_str()]) {
            safety.push(format!("{part}={value}"));
        }
    }
    let mut timing = t.timing;
    timing.unknown_event = timing
        .unknown_event
        .map(|kind| redact::text(kind.into_string(), &ctx.known, 96).into_boxed_str());
    let joined = |parts: Vec<String>| (!parts.is_empty()).then(|| parts.join("; "));
    let fallbacks = (!found.fallbacks.is_empty()).then(|| Value::from(found.fallbacks).to_string());
    let error = t.error.map(|reason| {
        let mut reason = Value::from(reason);
        hide(&mut reason, &ctx.known);
        reason.to_string()
    });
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
        started_ms: Some(t.started_ms),
        duration_ms: t.duration_ms,
        rule: t.rule,
        why: t.why,
        error,
        facts: AttemptFacts {
            transport: t.transport,
            upstream_ws: t.upstream_ws,
            ws_conn: t.ws_conn,
            ws_fallback: t.ws_fallback,
            ws_error: t.ws_error.map(|why| redact::text(why, &ctx.known, MAX_NAME)),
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
            partial: if !timing.decoded && encoded(&t.res_headers) { 2 } else { u8::from(t.partial) },
        },
        timing,
        usage: found.usage,
        usage_state,
        searches: u32::try_from(found.searches.max(found.search_ids.len() as u64)).unwrap_or(u32::MAX),
        compacted: found.rounds.as_ref().map(|rounds| rounds.compacted),
        context: found.rounds.map_or(found.usage.context(), |rounds| rounds.context),
        received,
        req_headers: redact(&t.req_headers, &ctx.known),
        res_headers: redact(&t.res_headers, &ctx.known),
        stream_headers: redact_pairs(stream_headers, &ctx.known),
        header_trace: Some(crate::types::HeaderTrace {
            send: t.head_send,
            ws_request: t.ws_head.as_ref().map_or_else(Vec::new, |(sent, _)| redact(sent, &ctx.known)),
            ws_response: t.ws_head.as_ref().map_or_else(Vec::new, |(_, got)| redact(got, &ctx.known)),
        }),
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

/// 拼起来、遮盖。超过 `max` 时留开头和结尾，中间写明省略了多少字节。时间 O(正文长度)。
/// 标记以 U+001E 开头，JSON 正文里不会直接出现它，失败请求留存插件靠它认出截断。
fn ends(chunks: &[Bytes], known: &Known<'_>, max: usize) -> String {
    let total: usize = chunks.iter().map(Bytes::len).sum();
    let mask = |from: usize, to: usize| {
        let (mut raw, mut at) = (Vec::with_capacity(to - from), 0);
        for chunk in chunks {
            let end = at + chunk.len();
            if end > from && at < to {
                raw.extend_from_slice(&chunk[from.saturating_sub(at)..(to - at).min(chunk.len())]);
            }
            at = end;
        }
        redact::text(String::from_utf8_lossy(&raw).into_owned(), known, usize::MAX)
    };
    // 太长的只读两头。切口处可能有半个密钥认不出来，紧挨切口的 `TORN` 字节丢掉。
    let (side, torn) = if total > max { (max / 2 + TORN, TORN) } else { (total, 0) };
    let first = mask(0, side);
    if total <= max && first.len() <= max {
        return first;
    }
    let second = (total > max).then(|| mask(total - side, total));
    let last = second.as_deref().unwrap_or(&first);
    // 给标记留出位置。
    let keep = max / 2 - 64;
    let head = &first[..first.floor_char_boundary(keep.min(first.len().saturating_sub(torn)))];
    let tail = &last[last.ceil_char_boundary(torn.max(last.len().saturating_sub(keep)).min(last.len()))..];
    let gone = second.as_ref().map_or(first.len(), |_| total).saturating_sub(head.len() + tail.len());
    format!("{head}\n\u{1e}… 省略 {gone} 字节 / {gone} bytes omitted …\n{tail}")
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
pub(super) fn compact(asked: Option<CompactKind>, last: Option<&ParsedTry>) -> Option<Compact> {
    let round = last.and_then(|t| t.compacted);
    let ended = last.is_some_and(|t| t.facts.finish.as_deref() == Some("compaction"));
    let kind = if round.is_some() || ended { CompactKind::Inline } else { asked? };
    let usage = round.or(last.map(|t| t.usage)).unwrap_or_default();
    Some(Compact { kind, before: usage.context(), out: usage.output, failed: false })
}

/// 时间 O(事件字节 + 正文字节 + 头字节 × 密钥数)。
pub fn parse(r: RequestRecord, secrets: &Secrets) -> Parsed {
    let ctx = Context {
        known: Known::new(secrets, [&r.req.headers, &r.credentials]),
        sent: &r.req.facts,
        efforts: &r.efforts,
        cut: cut_short(r.outcome),
        generates: r.req.operation == operation::GENERATE && (generates(&r.req.path) || r.req.path == "/completions"),
    };
    let known = &ctx.known;
    let private_errors = r.error_identifiers.as_deref().filter(|values| !values.is_empty())
        .map(|values| Known::new(secrets, [&r.req.headers, &r.credentials]).with_values(values));
    let error_known = private_errors.as_ref().unwrap_or(known);
    let error_body = body(std::slice::from_ref(&r.error_body), error_known, MAX_ERROR_BODY);
    let told = || match rules::page(error_body.as_bytes()) {
        // 网页读不懂，换成一句话。原文由“失败请求留存”插件留着，详情里能看。
        true => rules::unsaid(r.status, error_body.as_bytes()),
        false => Said::new("error.detail").with("detail", error_body.as_str()),
    };
    let mut error = r.error.or_else(|| (!error_body.is_empty()).then(told)).map(Value::from);
    if let Some(error) = &mut error {
        hide(error, error_known);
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
    let app = program(&r.req.headers);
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
        app: short(&app),
        stream: r.req.stream,
        body_bytes: r.req.body_bytes,
        outcome: r.outcome,
        status: r.status,
        gw_us: r.gw_us,
        duration_ms: r.duration_ms,
        total_ms: r.total_ms,
        ttft_ms: r.ttft_ms.filter(|_| r.req.stream),
        first_text_ms: r.first_text_ms.filter(|_| r.req.stream),
        // 凭据在收到时就移走了，记录里补回来，值照样遮住。
        req_headers: redact_pairs(
            r.req
                .headers
                .iter()
                .chain(r.credentials.iter().filter(|_| from_client))
                .map(|(n, v)| (n.as_str(), v.as_bytes())),
            known,
        ),
        res_headers: redact(&r.res_headers, known),
        early_headers: r.early_headers,
        body_rules: r.body_rules.into_iter().map(|(seq, name)| (seq, short(&name))).collect(),
        skipped: r.skipped,
        error: error.map_or_else(String::new, |error| error.to_string()),
        plugins: r.plugins,
        detail_lost: 0,
        channel_id: last.map_or(0, |t| t.channel_id),
        account_id: last.map_or(0, |t| t.account_id),
        usage: last.map(|t| t.usage).unwrap_or_default(),
        usage_state: last.map(|t| t.usage_state).unwrap_or_default(),
        compact: compact(r.req.facts.compact, last),
        request_body: ends(&r.body, known, MAX_BODY),
        error_body,
        unread,
        tries,
        resends: r.resends,
    }
}

/// 明细要丢的时候只留用量。在转发线程上跑，只有写线程落后几千条时才会走到这里。
pub fn usage_of(t: &Try, outcome: u8) -> (Usage, UsageState) {
    let found = read(t);
    (found.usage, found.usage_state(cut_short(outcome)))
}
