//! 响应的旁路：给 SSE 分帧，认出内容、结束和错误，决定什么时候提交，留下日志要用的事件。
//! 只认事件名和几个字段，不建 JSON 树。时间 O(响应)，额外空间不超过 8 个事件。
use std::collections::{HashSet, VecDeque};
use std::mem;
use std::ops::Range;

use bytes::Bytes;
use elaina_plugin::search;
use hyper::HeaderMap;
use hyper::header::{HeaderName, HeaderValue};
use memchr::{memchr, memmem};
use serde::de::IgnoredAny;
use serde_json::Value;

use crate::forward::native::Api;
use crate::forward::scan::{array_items, filled, member};
use crate::types::Protocol;

/// 日志里一个事件或正文最多留这么多。更长的留头尾两段。
pub(super) const MAX_EVENT: usize = 256 * 1024;
pub const MAX_WIRE_EVENT: usize = 8 * 1024 * 1024;
const LONG_HEAD: usize = 32 * 1024;
const LONG_TAIL: usize = 64 * 1024;
const MAX_KEPT: usize = 8;
/// 只有前导时可暂存的上限，和单个事件的上限相同。长思考 600 秒、每秒 10 个 200 字节的空事件约 1.2 MB。
const HOLD_BYTES: usize = MAX_WIRE_EVENT;
/// 上游给的事件类型最多记这么长。
const MAX_KIND: usize = 96;
/// 除 data 外的行只认 `event:`，用不着更长。
const MAX_LINE: usize = 1024;

pub struct Event<'a> {
    pub name: &'a [u8],
    pub data: &'a [u8],
    /// 太长时先切下来的开头，这时 `data` 只是结尾。不长就是空的。
    pub cut: &'a [u8],
    /// data 整个落在当前这一块里时的位置，可以直接切片。
    at: Option<Range<usize>>,
}

const BOM: [u8; 3] = [0xef, 0xbb, 0xbf];

/// 去掉流开头可以有的 BOM。
pub fn without_bom(text: &[u8]) -> &[u8] {
    text.strip_prefix(&BOM).unwrap_or(text)
}

/// SSE 分帧。`\n` 和 `\r\n` 都认；单独的 `\r` 不认，没见过服务商用。
pub struct Frames {
    /// 一个事件最多攒这么多字节。
    limit: usize,
    /// 开头的 BOM 认到第几个字节，到 3 就不再找。
    bom: usize,
    /// 还没换行的半行。data 行一旦认出来就直接进 `data`。
    line: Vec<u8>,
    in_data: bool,
    name: Vec<u8>,
    data: Vec<u8>,
    has_data: bool,
    cut: Vec<u8>,
}

enum Line<'a> {
    Blank,
    Name(&'a [u8]),
    Data(&'a [u8]),
    Other,
}

fn parse_line(line: &[u8]) -> Line<'_> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let value = |prefix: &[u8]| line.strip_prefix(prefix).map(|v| v.strip_prefix(b" ").unwrap_or(v));
    if line.is_empty() {
        Line::Blank
    } else if let Some(data) = value(b"data:") {
        Line::Data(data)
    } else if let Some(name) = value(b"event:") {
        Line::Name(name)
    } else {
        Line::Other
    }
}

impl Frames {
    pub fn new(limit: usize) -> Frames {
        Frames {
            limit,
            bom: 0,
            line: Vec::new(),
            in_data: false,
            name: Vec::new(),
            data: Vec::new(),
            has_data: false,
            cut: Vec::new(),
        }
    }

    /// 剩下的半个事件内容完整，只差收尾的空行。
    pub fn unclosed(&self) -> bool {
        self.has_data
            && (self.data.trim_ascii() == b"[DONE]" || serde_json::from_slice::<IgnoredAny>(&self.data).is_ok())
    }

    fn extend(&mut self, bytes: &[u8]) {
        if bytes.len() > self.limit.saturating_sub(self.data.len()) {
            if self.cut.is_empty() {
                let head = LONG_HEAD.min(self.limit);
                let have = self.data.len().min(head);
                self.cut.extend_from_slice(&self.data[..have]);
                self.cut.extend_from_slice(&bytes[..head - have]);
            }
            let tail = LONG_TAIL.min(self.limit);
            let kept = bytes.len().min(tail);
            self.data.drain(..self.data.len().saturating_sub(tail - kept));
            self.data.extend_from_slice(&bytes[bytes.len() - kept..]);
        } else {
            self.data.extend_from_slice(bytes);
        }
    }

    fn append(&mut self, value: &[u8]) {
        if self.has_data {
            self.extend(b"\n");
        }
        self.has_data = true;
        self.extend(value);
    }

    /// 每个完整的事件调用一次 `each`，返回 `false` 时停止。返回完整事件或注释的结束位置。
    pub fn feed(&mut self, chunk: &[u8], mut each: impl FnMut(&Event<'_>) -> bool) -> usize {
        // 只有一行 data、又整行在这一块里，是最常见的情形，不复制。
        let mut here: Option<Range<usize>> = None;
        let (mut i, mut whole) = (0, 0);
        while self.bom < BOM.len() && i < chunk.len() {
            if chunk[i] == BOM[self.bom] {
                self.bom += 1;
                i += 1;
            } else {
                self.bom = BOM.len();
            }
        }
        while let Some(n) = memchr(b'\n', &chunk[i..]) {
            let end = i + n;
            if self.in_data || !self.line.is_empty() {
                self.half_line(&chunk[i..end]);
            }
            if self.in_data {
                if self.data.last() == Some(&b'\r') {
                    self.data.pop();
                }
                self.in_data = false;
            } else {
                let mut joined = mem::take(&mut self.line);
                let here_only = joined.is_empty();
                match parse_line(if here_only { &chunk[i..end] } else { &joined }) {
                    Line::Other if here.is_none() && !self.has_data && self.name.is_empty() => whole = end + 1,
                    Line::Other => {}
                    Line::Name(name) => {
                        self.name.clear();
                        self.name.extend_from_slice(&name[..name.len().min(MAX_LINE)]);
                    }
                    Line::Data(value) if here_only && here.is_none() && !self.has_data => {
                        let start = value.as_ptr() as usize - chunk.as_ptr() as usize;
                        here = Some(start..start + value.len());
                    }
                    Line::Data(value) => {
                        if let Some(first) = here.take() {
                            self.append(&chunk[first]);
                        }
                        self.append(value);
                    }
                    Line::Blank => {
                        whole = end + 1;
                        if !self.dispatch(chunk, here.take(), &mut each) {
                            return whole;
                        }
                    }
                }
                joined.clear();
                self.line = joined;
            }
            i = end + 1;
        }
        if let Some(first) = here {
            self.append(&chunk[first]);
        }
        self.half_line(&chunk[i..]);
        whole
    }

    fn half_line(&mut self, rest: &[u8]) {
        if self.in_data {
            return self.extend(rest);
        }
        // 少于 6 个字节时还看不出冒号后面有没有空格。
        if self.line.is_empty() && rest.len() > 5 && rest.starts_with(b"data:") {
            self.append(&rest[5 + usize::from(rest[5] == b' ')..]);
            self.in_data = true;
            return;
        }
        let known = self.line.len();
        if known < MAX_LINE {
            if known > 0 && b"data:".starts_with(&self.line) {
                let take = rest.len().min(6 - known);
                self.line.extend_from_slice(&rest[..take]);
                if self.line.len() > 5 && self.line.starts_with(b"data:") {
                    let line = mem::take(&mut self.line);
                    self.half_line(&line);
                    self.extend(&rest[take..]);
                    return;
                }
                self.line.extend_from_slice(&rest[take..rest.len().min(MAX_LINE - known)]);
            } else {
                self.line.extend_from_slice(&rest[..rest.len().min(MAX_LINE - known)]);
            }
        }
    }

    fn dispatch(&mut self, chunk: &[u8], here: Option<Range<usize>>, each: &mut impl FnMut(&Event<'_>) -> bool) -> bool {
        let more = if here.is_some() || self.has_data {
            let data = here.clone().map_or(&self.data[..], |at| &chunk[at]);
            each(&Event { name: &self.name, data, cut: &self.cut, at: here })
        } else {
            true
        };
        self.name.clear();
        self.cut.clear();
        self.has_data = false;
        if self.data.capacity() > LONG_TAIL {
            self.data = Vec::new();
        } else {
            self.data.clear();
        }
        more
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Keep {
    No,
    Yes,
    /// 首帧和停止原因另留，中间的累计用量只留最新一份。
    Usage,
}

#[derive(Clone, Copy, Default)]
pub struct Output {
    pub text: bool,
    reasoning: bool,
    tool: bool,
    media: bool,
    /// 有名称和调用标识的工具调用，参数可以是空的。只用来算请求首字，不影响判定、计费和速率。
    pub call: bool,
    /// 文字、思考和工具参数的 UTF-8 字节数，不含 JSON 外壳、图片和密文。
    pub(super) bytes: u64,
}

impl Output {
    pub fn any(self) -> bool {
        self.reasoning || self.text || self.tool || self.media
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.text |= other.text;
        self.reasoning |= other.reasoning;
        self.tool |= other.tool;
        self.media |= other.media;
        self.call |= other.call;
        self.bytes = self.bytes.saturating_add(other.bytes);
    }
}

#[derive(Clone, Copy, Default)]
pub struct Progress {
    pub(crate) blocks: u8,
    pub text: bool,
    pub call: bool,
}

struct Look {
    output: Output,
    finished: bool,
    ended: bool,
    failed: bool,
    blocked: bool,
    unknown: bool,
    keep: Keep,
}

const QUIET: Look = Look {
    output: Output { text: false, reasoning: false, tool: false, media: false, call: false, bytes: 0 },
    finished: false,
    ended: false,
    failed: false,
    blocked: false,
    unknown: false,
    keep: Keep::No,
};

fn any_filled(data: &[u8], keys: &[&[u8]]) -> bool {
    keys.iter().any(|key| filled(data, key) == Some(true))
}

fn has(data: &[u8], text: &str) -> bool {
    memmem::find(data, text.as_bytes()).is_some()
}

/// 字符串值的原文去掉引号。类型名里没有转义。
fn text_of<'a>(object: &'a [u8], key: &str) -> &'a [u8] {
    let quoted = member(object, key).unwrap_or_default();
    quoted.strip_prefix(b"\"").and_then(|s| s.strip_suffix(b"\"")).unwrap_or_default()
}

/// 字符串的原文解开转义后有多少 UTF-8 字节，别的值算 0。O(长度)，不分配。
fn text_len(value: &[u8]) -> u64 {
    let Some(raw) = value.strip_prefix(b"\"").and_then(|s| s.strip_suffix(b"\"")) else { return 0 };
    let (mut n, mut i) = (raw.len(), 0);
    while let Some(at) = raw.get(i..).and_then(|rest| memchr(b'\\', rest)) {
        i += at + 2;
        n -= 1;
        if raw.get(i - 1) == Some(&b'u')
            && let Some(code) = raw.get(i..i + 4).and_then(|hex| u16::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok())
        {
            // 一对代理合起来是四个字节，各算两个。
            n = n - 5 + match code {
                0..0x80 => 1,
                0x80..0x800 | 0xd800..0xe000 => 2,
                _ => 3,
            };
            i += 4;
        }
    }
    n as u64
}

/// 工具参数：写成字符串的算内容，直接写成对象的算原文。
fn args_len(object: &[u8], key: &str) -> u64 {
    match member(object, key) {
        Some(value) if value.len() > 2 && matches!(value[0], b'{' | b'[') => value.len() as u64,
        Some(value) => text_len(value),
        None => 0,
    }
}

/// 一段文字、一个内容块，或者一组这样的东西。
fn content_len(object: &[u8], key: &str) -> u64 {
    let one = |value: &[u8]| {
        if value.starts_with(b"{") {
            ["text", "refusal"].iter().filter_map(|key| member(value, key)).map(text_len).sum::<u64>()
        } else {
            text_len(value)
        }
    };
    match member(object, key) {
        Some(value) if value.starts_with(b"[") => array_items(value).map(one).sum(),
        Some(value) => one(value),
        None => 0,
    }
}

/// 这几个键都有非空的字符串。
fn named(item: &[u8], keys: [&str; 2]) -> bool {
    keys.iter().all(|key| !text_of(item, key).is_empty())
}

pub(super) fn type_of<'a>(name: &'a [u8], data: &'a [u8]) -> &'a [u8] {
    let front = data.strip_prefix(b"{\"type\":\"").or_else(|| data.strip_prefix(b"{\"type\": \""));
    if let Some(rest) = front
        && let Some(end) = memchr(b'"', rest)
    {
        return &rest[..end];
    }
    if name.is_empty() { text_of(data, "type") } else { name }
}

fn is_error(data: &[u8]) -> bool {
    member(data, "error").is_some_and(|e| e.starts_with(b"{") || e.starts_with(b"\""))
}

/// Chat 的显式错误与插件 chat::message_of 对齐。不能把正常 choices 的附带 detail 当错误。
fn chat_error(data: &[u8]) -> bool {
    is_error(data) || text_of(data, "object") == b"error" || text_of(data, "type") == b"error"
        || member(data, "detail").is_some_and(|detail| matches!(detail.first(), Some(b'"' | b'[')))
            && serde_json::from_slice::<Value>(data).is_ok_and(|v| v.as_object().is_some_and(|obj| obj.len() == 1))
}

fn invalid_object(data: &[u8]) -> bool {
    !data.trim_ascii_start().starts_with(b"{") || serde_json::from_slice::<IgnoredAny>(data).is_err()
}

/// 停止原因是内容审核。这种回复没有文字也是上游的最终答复，换账号重发只会再扣一次。O(数据)。
fn moderated(protocol: Protocol, data: &[u8]) -> bool {
    let marks: &[&str] = match protocol {
        Protocol::Chat | Protocol::Responses => &["\"content_filter\""],
        Protocol::Messages => &["\"refusal\""],
        Protocol::Gemini => &["\"SAFETY\"", "\"PROHIBITED_CONTENT\"", "\"BLOCKLIST\"", "\"blockReason\""],
    };
    marks.iter().any(|mark| has(data, mark))
}

/// Claude 在这次请求里跑过压缩，那一轮已经计费。只说明尝试过，不说明写出了摘要：空回复仍记成空回复，只是不再重发。O(数据)。
pub fn compaction_billed(data: &[u8]) -> bool {
    member(data, "usage")
        .and_then(|usage| member(usage, "iterations"))
        .is_some_and(|rounds| array_items(rounds).any(|round| text_of(round, "type") == b"compaction"))
}

fn message_block(block: &[u8]) -> Output {
    match text_of(block, "type") {
        b"text" | b"text_delta" => {
            Output { text: any_filled(block, &[b"\"text\""]), bytes: content_len(block, "text"), ..Output::default() }
        }
        b"thinking" | b"thinking_delta" | b"redacted_thinking" => Output {
            reasoning: any_filled(block, &[b"\"thinking\"", b"\"data\""]),
            bytes: content_len(block, "thinking"),
            ..Output::default()
        },
        b"tool_use" | b"server_tool_use" | b"input_json_delta" => Output {
            tool: any_filled(block, &[b"\"input\"", b"\"partial_json\""]),
            call: named(block, ["id", "name"]),
            bytes: args_len(block, "input") + args_len(block, "partial_json"),
            ..Output::default()
        },
        // 原生压缩的摘要。按需压缩整块写在开始事件里，阈值压缩只发一段增量；没写成摘要时 `content` 是 null，不算内容。
        b"compaction" | b"compaction_delta" => Output {
            media: any_filled(block, &[b"\"content\""]),
            bytes: content_len(block, "content"),
            ..Output::default()
        },
        _ => Output::default(),
    }
}

fn messages(kind: &[u8], data: &[u8]) -> Look {
    match kind {
        b"content_block_delta" | b"content_block_start" => {
            let key = if kind == b"content_block_delta" { "delta" } else { "content_block" };
            let output = message_block(member(data, key).unwrap_or_default());
            let keep = if has(data, "\"fallback\"") { Keep::Yes } else { Keep::No };
            Look { output, keep, ..QUIET }
        }
        b"message_start" => Look { keep: Keep::Yes, ..QUIET },
        b"ping" | b"keepalive" | b"content_block_stop" => QUIET,
        b"message_delta" => Look {
            blocked: moderated(Protocol::Messages, data),
            finished: filled(data, b"\"stop_reason\"") == Some(true),
            keep: Keep::Yes,
            ..QUIET
        },
        b"message_stop" => Look { finished: true, ended: true, ..QUIET },
        b"error" => Look { failed: true, ..QUIET },
        _ => Look { unknown: true, ..QUIET },
    }
}

fn response_item(item: &[u8]) -> Output {
    let bytes = || ["text", "refusal", "content", "summary"].iter().map(|key| content_len(item, key)).sum::<u64>();
    match text_of(item, "type") {
        b"message" | b"output_text" | b"refusal" => {
            Output { text: any_filled(item, &[b"\"text\"", b"\"refusal\""]), bytes: bytes(), ..Output::default() }
        }
        b"reasoning" | b"reasoning_text" | b"summary_text" => Output {
            reasoning: any_filled(item, &[b"\"text\"", b"\"encrypted_content\""]),
            bytes: bytes(),
            ..Output::default()
        },
        b"function_call" | b"custom_tool_call" => Output {
            tool: any_filled(item, &[b"\"arguments\"", b"\"input\""]),
            call: named(item, ["call_id", "name"]),
            bytes: args_len(item, "arguments") + args_len(item, "input"),
            ..Output::default()
        },
        b"image_generation_call" | b"compaction" | b"compaction_summary" | b"context_compaction" => {
            Output { media: any_filled(item, &[b"\"result\"", b"\"encrypted_content\""]), ..Output::default() }
        }
        _ => Output::default(),
    }
}

fn responses(kind: &[u8], data: &[u8], hold: bool) -> Look {
    let done = Look { finished: true, ended: true, keep: Keep::Yes, ..QUIET };
    let delta = || filled(data, b"\"delta\"") == Some(true);
    let bytes = || args_len(data, "delta");
    let output = match kind {
        b"response.created" | b"response.metadata" | b"response.headers" | b"codex.response.metadata" => {
            return Look { keep: Keep::Yes, ..QUIET };
        }
        b"response.in_progress" | b"response.queued" | b"codex.rate_limits" | b"keepalive" | b"ping" => return QUIET,
        b"response.completed" | b"response.incomplete" => {
            let response = member(data, "response").unwrap_or(data);
            let mut output = Output::default();
            if hold {
                for item in array_items(member(response, "output").unwrap_or_default()) {
                    output.merge(response_item(item));
                }
            }
            return Look { output, blocked: moderated(Protocol::Responses, response), ..done };
        }
        b"response.failed" | b"response.cancelled" | b"response.canceled" => {
            return Look { failed: true, keep: Keep::Yes, ..QUIET };
        }
        b"error" => return Look { failed: true, ..QUIET },
        b"" if is_error(data) => return Look { failed: true, ..QUIET },
        b"response.output_text.delta" | b"response.refusal.delta" => {
            Output { text: delta(), bytes: bytes(), ..Output::default() }
        }
        b"response.reasoning_summary_text.delta" | b"response.reasoning_text.delta" => {
            Output { reasoning: delta(), bytes: bytes(), ..Output::default() }
        }
        b"response.function_call_arguments.delta" | b"response.custom_tool_call_input.delta" => {
            Output { tool: delta(), bytes: bytes(), ..Output::default() }
        }
        b"response.output_audio.delta" | b"response.audio.delta" | b"response.image_generation_call.partial_image" => {
            Output { media: any_filled(data, &[b"\"delta\"", b"\"partial_image_b64\""]), ..Output::default() }
        }
        b"response.output_item.added" | b"response.output_item.done" => {
            if !hold { return QUIET; }
            response_item(member(data, "item").unwrap_or_default())
        }
        b"response.content_part.added" | b"response.content_part.done"
        | b"response.reasoning_summary_part.added" | b"response.reasoning_summary_part.done" => {
            if !hold { return QUIET; }
            response_item(member(data, "part").unwrap_or_default())
        }
        b"response.output_text.done" | b"response.refusal.done"
        | b"response.reasoning_text.done" | b"response.reasoning_summary_text.done"
        | b"response.function_call_arguments.done" | b"response.custom_tool_call_input.done" => {
            if !hold { return QUIET; }
            Output {
                text: any_filled(data, &[b"\"text\"", b"\"refusal\""]) && !kind.starts_with(b"response.reasoning"),
                reasoning: kind.starts_with(b"response.reasoning") && any_filled(data, &[b"\"text\""]),
                tool: any_filled(data, &[b"\"arguments\"", b"\"input\""]),
                // 见过内容就不会走到这里，所以不会和增量重复。
                bytes: ["text", "refusal", "arguments", "input"].iter().map(|key| args_len(data, key)).sum(),
                ..Output::default()
            }
        }
        _ => return Look { unknown: true, ..QUIET },
    };
    Look { output, ..QUIET }
}

/// 有没有压缩条目。正文文字里的引号前有反斜杠，不会认错。
pub fn compacted(items: &[u8]) -> bool {
    ["\"compaction\"", "\"compaction_summary\"", "\"context_compaction\""].iter().any(|kind| has(items, kind))
}

/// 一段完整的 Responses 回复里有没有压缩条目。
pub fn compacted_body(body: &[u8]) -> bool {
    let response = member(body, "response").unwrap_or(body);
    member(response, "output").is_some_and(compacted)
}

fn chat(data: &[u8], first: bool, completion: bool) -> Look {
    if data == b"[DONE]" {
        return Look { finished: true, ended: true, ..QUIET };
    }
    if chat_error(data) {
        return Look { failed: true, ..QUIET };
    }
    let Some(choices) = member(data, "choices") else {
        return if member(data, "usage").is_some() {
            Look { keep: Keep::Usage, ..QUIET }
        } else {
            Look { unknown: true, ..QUIET }
        };
    };
    let mut output = Output::default();
    let mut finished = false;
    for choice in array_items(choices) {
        finished |= filled(choice, b"\"finish_reason\"") == Some(true);
        if completion {
            output.text |= any_filled(choice, &[b"\"text\""]);
            output.bytes += content_len(choice, "text");
            continue;
        }
        let delta = member(choice, "delta").or_else(|| member(choice, "message")).unwrap_or_default();
        let tool_of = |call| member(call, "function").or_else(|| member(call, "custom")).unwrap_or_default();
        let calls = member(delta, "tool_calls").unwrap_or_default();
        // 有的上游把同一段思考写进几个字段，只取一个。
        let thought = ["reasoning_content", "reasoning", "reasoning_details"]
            .iter()
            .map(|key| content_len(delta, key))
            .find(|n| *n > 0)
            .unwrap_or(0);
        output.merge(Output {
            text: any_filled(delta, &[b"\"content\"", b"\"refusal\""]) || any_filled(choice, &[b"\"text\""]),
            reasoning: any_filled(delta, &[b"\"reasoning_content\"", b"\"reasoning\"", b"\"reasoning_details\""]),
            tool: any_filled(delta, &[b"\"arguments\""]),
            media: any_filled(delta, &[b"\"audio\"", b"\"images\""]),
            call: array_items(calls)
                .any(|call| !text_of(call, "id").is_empty() && !text_of(tool_of(call), "name").is_empty()),
            bytes: content_len(delta, "content")
                + content_len(delta, "refusal")
                + content_len(choice, "text")
                + thought
                + member(delta, "function_call").map_or(0, |call| args_len(call, "arguments"))
                + array_items(calls)
                    .map(|call| args_len(tool_of(call), "arguments") + args_len(tool_of(call), "input"))
                    .sum::<u64>(),
        });
    }
    let keep = if first || finished { Keep::Yes } else { Keep::Usage };
    Look { output, finished, blocked: finished && moderated(Protocol::Chat, data), keep, ..QUIET }
}

fn media(api: Api, kind: &[u8], data: &[u8]) -> Look {
    let (change, end) = match api {
        Api::ImageEdit => (&b"image_edit.partial_image"[..], &b"image_edit.completed"[..]),
        Api::Transcription => (&b"transcript.text.delta"[..], &b"transcript.text.done"[..]),
        Api::Speech => (&b"speech.audio.delta"[..], &b"speech.audio.done"[..]),
        _ => return QUIET,
    };
    if kind == b"error" || is_error(data) {
        return Look { failed: true, ..QUIET };
    }
    let ended = kind == end || data == b"[DONE]";
    let transcription = api == Api::Transcription;
    let content = kind == change || kind == end || transcription && kind == b"transcript.text.segment";
    let output = Output { text: transcription && content, media: !transcription && content, ..Output::default() };
    Look { output, finished: ended, ended, keep: Keep::Usage, ..QUIET }
}

/// 网关写给 AI SDK 客户端的事件。
fn ai_sdk(kind: &[u8], data: &[u8]) -> Look {
    let delta = || any_filled(data, &[b"\"delta\"", b"\"inputTextDelta\""]);
    let output = match kind {
        b"text-delta" => Output { text: delta(), ..Output::default() },
        b"reasoning-delta" => Output { reasoning: delta(), ..Output::default() },
        b"tool-input-delta" => Output { tool: delta(), ..Output::default() },
        b"tool-input-start" => Output { call: named(data, ["toolCallId", "toolName"]), ..Output::default() },
        b"tool-input-available" => Output { tool: true, ..Output::default() },
        b"file" => Output { media: true, ..Output::default() },
        _ => return QUIET,
    };
    Look { output, ..QUIET }
}

fn gemini(data: &[u8], first: bool) -> Look {
    if is_error(data) {
        return Look { failed: true, ..QUIET };
    }
    let mut output = Output::default();
    let candidates = member(data, "candidates").unwrap_or_default();
    for candidate in array_items(candidates) {
        let parts = member(candidate, "content").and_then(|content| member(content, "parts")).unwrap_or_default();
        for part in array_items(parts) {
            let text = any_filled(part, &[b"\"text\""]);
            let thought = member(part, "thought") == Some(b"true");
            output.merge(Output {
                text: text && !thought,
                reasoning: text && thought,
                tool: any_filled(part, &[b"\"functionCall\"", b"\"executableCode\"", b"\"codeExecutionResult\""]),
                media: any_filled(part, &[b"\"inlineData\""]),
                call: false,
                bytes: content_len(part, "text")
                    + [("functionCall", "args"), ("executableCode", "code"), ("codeExecutionResult", "output")]
                        .iter()
                        .filter_map(|(key, field)| Some(args_len(member(part, key)?, field)))
                        .sum::<u64>(),
            });
        }
    }
    let finished = any_filled(data, &[b"\"finishReason\"", b"\"blockReason\""]);
    let keep = if first || finished { Keep::Yes } else { Keep::Usage };
    Look { output, finished, blocked: finished && moderated(Protocol::Gemini, data), keep, ..QUIET }
}

/// Interactions 的 `step.start` 和 `step.delta`，字段照官方 OpenAPI 的 Step 和 StepDeltaData。
/// 空增量和签名没有内容。客户端自己的输入和引用标注里也有 `text`，要排除。
pub fn interaction(data: &[u8]) -> Output {
    interaction_step(member(data, "delta").or_else(|| member(data, "step")).unwrap_or_default())
}

fn interaction_step(part: &[u8]) -> Output {
    let kind = text_of(part, "type");
    if matches!(kind, b"user_input" | b"system_input" | b"function_result" | b"text_annotation_delta" | b"image_annotation_delta") {
        return Output::default();
    }
    let text = any_filled(part, &[b"\"text\""]);
    // 官方流示例里有一条正文增量没写类型。
    let answer = matches!(kind, b"text" | b"model_output" | b"");
    Output {
        text: text && answer,
        reasoning: text && !answer,
        tool: any_filled(part, &[b"\"arguments\"", b"\"result\""]),
        media: any_filled(part, &[b"\"data\"", b"\"uri\""]),
        call: named(part, ["id", "name"]),
        bytes: ["text", "content", "summary"].iter().map(|key| content_len(part, key)).sum::<u64>()
            + args_len(part, "arguments")
            + args_len(part, "result"),
    }
}

/// 一段完整的非流式回复里有多少文字、思考和工具参数，口径和流式的相同。只在缺用量时才调用，不解析 JSON。O(正文)。
pub fn body_bytes(protocol: Protocol, interaction: bool, body: &[u8]) -> u64 {
    let sum = |list: Option<&[u8]>, each: fn(&[u8]) -> Output| {
        array_items(list.unwrap_or_default()).map(|item| each(item).bytes).sum::<u64>()
    };
    match protocol {
        _ if interaction => sum(member(body, "steps"), interaction_step),
        Protocol::Messages => sum(member(body, "content"), message_block),
        Protocol::Responses => sum(member(member(body, "response").unwrap_or(body), "output"), response_item),
        Protocol::Chat => chat(body, false, false).output.bytes,
        Protocol::Gemini => gemini(body, false).output.bytes,
    }
}

/// 回复里真的发生过的网页搜索。没搜过时不分配内存。
#[derive(Default)]
struct Searches {
    /// 同一次搜索会出现在几个事件里，按编号只记一遍。
    ids: HashSet<Box<[u8]>>,
    /// 没有编号时看得出的次数，或只看得出搜过时的 1。和编号数取大的。
    told: usize,
    /// 上游用量里报的收费次数，累计值，后到的算。报了就以它为准；0 多是中转补的默认值，不算。
    reported: usize,
}

impl Searches {
    fn count(&self) -> u32 {
        let n = if self.reported > 0 { self.reported } else { self.told.max(self.ids.len()) };
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    fn event(&mut self, protocol: Protocol, kind: &[u8], data: &[u8]) {
        match (protocol, kind) {
            (Protocol::Messages, b"content_block_start") => self.item(member(data, "content_block").unwrap_or_default()),
            (Protocol::Responses, b"response.output_item.done") if has(data, "\"web_search_call\"") => {
                self.item(member(data, "item").unwrap_or_default());
            }
            (Protocol::Messages, b"message_delta")
            | (Protocol::Responses, b"response.completed" | b"response.incomplete")
            | (Protocol::Chat | Protocol::Gemini, _) => self.reply(protocol, data),
            _ => {}
        }
    }

    /// 一段完整的回复，或结构相同的流式事件。没有搜索字样时只做一次子串查找。
    fn reply(&mut self, protocol: Protocol, body: &[u8]) {
        let list = |object, key| array_items(member(object, key).unwrap_or_default());
        match protocol {
            Protocol::Responses if has(body, "\"web_search_call\"") => {
                list(member(body, "response").unwrap_or(body), "output").for_each(|item| self.item(item));
            }
            Protocol::Messages if has(body, "\"web_search") => {
                list(body, "content").for_each(|block| self.item(block));
                let told = member(body, "usage")
                    .and_then(|usage| member(member(usage, "server_tool_use")?, "web_search_requests"))
                    .and_then(|n| std::str::from_utf8(n).ok()?.parse::<usize>().ok());
                self.reported = told.filter(|&n| n > 0).unwrap_or(self.reported);
            }
            // 引用只说明搜过，看不出几次。
            Protocol::Chat if self.told == 0 && has(body, "\"url_citation\"") => {
                let cited = list(body, "choices").any(|choice| {
                    member(choice, "delta")
                        .or_else(|| member(choice, "message"))
                        .and_then(|message| member(message, "annotations"))
                        .is_some_and(|all| has(all, "\"url_citation\""))
                });
                self.told = usize::from(cited);
            }
            Protocol::Gemini if has(body, "\"webSearchQueries\"") => {
                for candidate in list(body, "candidates") {
                    let grounding = member(candidate, "groundingMetadata").unwrap_or_default();
                    self.told = self.told.max(list(grounding, "webSearchQueries").filter(|query| query.len() > 2).count());
                }
            }
            _ => {}
        }
    }

    fn item(&mut self, item: &[u8]) {
        let (searched, id) = match text_of(item, "type") {
            b"web_search_call" => (
                search::finished(text_of(item, "status"))
                    && search::searching(text_of(member(item, "action").unwrap_or_default(), "type")),
                "id",
            ),
            b"web_search_tool_result" => (member(item, "content").is_some_and(search::returned), "tool_use_id"),
            _ => return,
        };
        if searched {
            match text_of(item, id) {
                b"" => self.told = self.told.max(1),
                id => {
                    self.ids.insert(id.into());
                }
            }
        }
    }
}

/// 一段完整的非流式回复里搜了几次网页，口径和流式的相同。O(正文)。
pub fn body_searches(protocol: Protocol, body: &[u8]) -> u32 {
    let mut searches = Searches::default();
    searches.reply(protocol, body);
    searches.count()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gate {
    /// 只有前导，继续扣着。
    Hold,
    Commit,
    /// 内容之前就出错了。
    Failed,
    Overflow,
    /// 没有内容就正常结束了。
    Empty,
}

struct Watch {
    created: bool,
    protocol: Protocol,
    api: Option<Api>,
    /// 看的是网关写给客户端的流。
    outgoing: bool,
    /// 出现内容前收到几个事件，最后一个是什么类型。只用来说明失败。
    events: usize,
    last: Vec<u8>,
    bytes: usize,
    content: bool,
    /// 收到的有效内容有多少字节，见 `Output::bytes`。
    received: u64,
    blocked: bool,
    progress: Progress,
    unknown: Option<Box<str>>,
    finished: bool,
    ended: bool,
    failed: Option<Bytes>,
    /// 见过压缩条目。
    compacted: bool,
    searches: Searches,
    kept: Vec<Bytes>,
    latest: Option<usize>,
    partial: bool,
    headers: Option<HeaderMap>,
    /// 回答没说完就停了（`response.incomplete`）。
    incomplete: bool,
    invalid_terminal: bool,
}

impl Watch {
    fn usage_key(&self) -> (&'static str, &'static [u8]) {
        if self.protocol == Protocol::Gemini { ("usageMetadata", b"\"usageMetadata\"") } else { ("usage", b"\"usage\"") }
    }

    fn see(&mut self, event: &Event<'_>, chunk: &Bytes) {
        let (hold, first) = (!self.content, self.kept.is_empty());
        // 太长的事件，类型写在切下来的开头里。
        let front = if event.cut.is_empty() { event.data } else { event.cut };
        let kind = type_of(event.name, front);
        if hold {
            self.events += 1;
            self.last.clear();
            self.last.extend_from_slice(&kind[..kind.len().min(MAX_KIND)]);
        }
        if !self.outgoing {
            self.searches.event(self.protocol, kind, event.data);
        }
        let look = match self.protocol {
            Protocol::Messages => {
                self.invalid_terminal |= kind == b"message_stop" && event.cut.is_empty() && invalid_object(event.data);
                messages(kind, event.data)
            }
            Protocol::Responses => {
                self.created |= kind == b"response.created";
                if kind.ends_with(b".metadata") || kind == b"response.headers" {
                    self.headers = stream_headers(event.data);
                } else if kind == b"codex.rate_limits" {
                    self.headers = limit_headers(event.data);
                }
                self.incomplete |= kind == b"response.incomplete";
                if matches!(kind, b"response.completed" | b"response.incomplete") && event.cut.is_empty() {
                    let expected = if kind == b"response.completed" { &b"completed"[..] } else { &b"incomplete"[..] };
                    self.invalid_terminal |= invalid_object(event.data)
                        || member(event.data, "response").is_none_or(|reply| {
                            let status = text_of(reply, "status");
                            !reply.starts_with(b"{") || !status.is_empty() && status != expected || is_error(reply)
                        });
                }
                self.compacted |= match kind {
                    b"response.output_item.added" | b"response.output_item.done" => compacted(front),
                    b"response.completed" => compacted_body(event.data),
                    _ => false,
                };
                responses(kind, event.data, hold)
            }
            Protocol::Chat if self.outgoing && self.api == Some(Api::AiSdk) => ai_sdk(kind, event.data),
            Protocol::Chat if event.name == b"error" => Look { failed: true, ..QUIET },
            Protocol::Chat if matches!(kind, b"ping" | b"keepalive") => QUIET,
            Protocol::Chat => match self.api {
                Some(Api::AiSdk) if member(event.data, "error").is_some_and(|error| error != b"null") => {
                    Look { failed: true, ..QUIET }
                }
                Some(Api::AiSdk) => chat(event.data.trim_ascii(), first, false),
                Some(api @ (Api::ImageEdit | Api::Transcription | Api::Speech)) => {
                    media(api, kind, event.data)
                }
                _ => chat(event.data, first, self.api == Some(Api::Completion)),
            },
            Protocol::Gemini => gemini(event.data, first),
        };
        let look = if self.invalid_terminal { Look { failed: true, keep: Keep::Yes, ..QUIET } } else { look };
        self.blocked |= look.blocked;
        self.progress.call |= !self.ended && look.output.call;
        if !self.ended && look.output.any() {
            self.content = true;
            self.received = self.received.saturating_add(look.output.bytes);
            self.progress.blocks = (self.progress.blocks + 1).min(2);
            self.progress.text |= look.output.text;
        }
        if look.unknown && self.unknown.is_none() {
            let kind = if kind.is_empty() { b"(missing)".as_slice() } else { kind };
            self.unknown = Some(String::from_utf8_lossy(&kind[..kind.len().min(MAX_KIND)]).into_owned().into_boxed_str());
        }
        self.finished |= look.finished;
        self.ended |= look.ended;
        let bytes = || match &event.at {
            Some(at) => chunk.slice(at.clone()),
            None => Bytes::copy_from_slice(event.data),
        };
        if look.failed {
            self.failed = Some(bytes());
        }
        match look.keep {
            Keep::No => {}
            Keep::Usage => {
                let (key, quoted) = self.usage_key();
                let data = if event.cut.is_empty() && event.data.len() <= MAX_EVENT {
                    let Some(value) = member(event.data, key) else { return };
                    if !value.starts_with(b"{") || !value[1..].trim_ascii_start().starts_with(b"\"") {
                        return;
                    }
                    bytes()
                } else {
                    let (head, tail) = if event.cut.is_empty() {
                        (&event.data[..LONG_HEAD], &event.data[event.data.len() - LONG_TAIL..])
                    } else {
                        (event.cut, event.data)
                    };
                    let usage = [tail, head].into_iter().find(|part| filled(part, quoted) == Some(true));
                    let Some(part) = usage else { return };
                    self.partial = true;
                    Bytes::copy_from_slice(part)
                };
                if let Some(index) = self.latest.take() {
                    self.kept.remove(index);
                }
                self.keep(data);
                self.latest = Some(self.kept.len() - 1);
            }
            Keep::Yes => {
                if !event.cut.is_empty() {
                    self.keep(Bytes::copy_from_slice(event.cut));
                    self.partial = true;
                }
                self.keep(bytes());
            }
        }
    }

    fn keep(&mut self, data: Bytes) {
        if data.len() > MAX_EVENT {
            self.partial = true;
            self.keep(data.slice(..LONG_HEAD));
            return self.keep(data.slice(data.len() - LONG_TAIL..));
        }
        // 留出首帧和最新用量的位置。
        if self.kept.len() == MAX_KEPT {
            let (_, key) = self.usage_key();
            let index = (1..MAX_KEPT)
                .find(|&i| Some(i) != self.latest && filled(&self.kept[i], key) != Some(true))
                .unwrap_or(if self.latest == Some(1) { 2 } else { 1 });
            self.kept.remove(index);
            if let Some(latest) = &mut self.latest {
                *latest -= usize::from(*latest > index);
            }
            self.partial = true;
        }
        self.kept.push(data);
    }
}

#[derive(Default)]
struct JsonArray {
    started: bool,
    closed: bool,
    broken: bool,
    depth: usize,
    quoted: bool,
    escape: bool,
    cut: bool,
    item: Vec<u8>,
}

impl JsonArray {
    fn feed(&mut self, chunk: &[u8], mut each: impl FnMut(&Event<'_>)) {
        for &byte in chunk {
            if self.broken || self.closed {
                return;
            }
            if !self.started {
                if byte.is_ascii_whitespace() {
                    continue;
                }
                self.started = byte == b'[';
                self.broken = !self.started;
                continue;
            }
            if self.depth == 0 {
                match byte {
                    b']' => self.closed = true,
                    b',' | b' ' | b'\t' | b'\r' | b'\n' => {}
                    b'{' => {
                        self.depth = 1;
                        self.item.push(byte);
                    }
                    _ => self.broken = true,
                }
                continue;
            }
            if self.item.len() < MAX_EVENT {
                self.item.push(byte);
            } else {
                self.cut = true;
            }
            if self.quoted {
                if self.escape {
                    self.escape = false;
                } else if byte == b'\\' {
                    self.escape = true;
                } else if byte == b'"' {
                    self.quoted = false;
                }
            } else {
                match byte {
                    b'"' => self.quoted = true,
                    b'[' | b'{' => self.depth += 1,
                    b']' | b'}' => self.depth -= 1,
                    _ => {}
                }
            }
            if self.depth == 0 {
                let (data, cut) = if self.cut { (&[][..], self.item.as_slice()) } else { (self.item.as_slice(), &[][..]) };
                each(&Event { name: b"", data, cut, at: None });
                self.item.clear();
                self.cut = false;
            }
        }
    }
}

enum Framing {
    Sse(Frames),
    JsonArray(JsonArray),
}

/// 一次尝试的旁路。
pub struct Tap {
    frames: Framing,
    watch: Watch,
    oversized: bool,
}

impl Tap {
    pub fn new(protocol: Protocol) -> Tap {
        Self::for_api(protocol, None)
    }

    pub fn for_api(protocol: Protocol, api: Option<Api>) -> Tap {
        Tap {
            frames: Framing::Sse(Frames::new(MAX_WIRE_EVENT)),
            oversized: false,
            watch: Watch {
                created: false,
                protocol,
                api,
                outgoing: false,
                events: 0,
                last: Vec::new(),
                bytes: 0,
                content: false,
                received: 0,
                blocked: false,
                progress: Progress::default(),
                unknown: None,
                finished: false,
                ended: false,
                failed: None,
                compacted: false,
                searches: Searches::default(),
                kept: Vec::new(),
                latest: None,
                partial: false,
                headers: None,
                incomplete: false,
                invalid_terminal: false,
            },
        }
    }

    /// 看转换后写给客户端的流，只为找首个有效内容和首段正文。
    pub fn outgoing(protocol: Protocol, api: Option<Api>) -> Tap {
        let mut tap = Tap::for_api(protocol, api);
        tap.watch.outgoing = true;
        tap
    }

    pub fn gemini_array() -> Tap {
        let mut tap = Tap::new(Protocol::Gemini);
        tap.frames = Framing::JsonArray(JsonArray::default());
        tap
    }

    /// 返回值同 [`Frames::feed`]。
    pub fn feed(&mut self, chunk: &Bytes) -> usize {
        self.feed_events(chunk, |_| {})
    }

    pub(crate) fn feed_events(&mut self, chunk: &Bytes, mut each: impl FnMut(&Event<'_>)) -> usize {
        let Tap { frames, watch, oversized } = self;
        watch.bytes = watch.bytes.saturating_add(chunk.len());
        watch.progress = Progress::default();
        match frames {
            Framing::Sse(frames) => {
                if *oversized || watch.ended || watch.failed.is_some() {
                    return 0;
                }
                let whole = frames.feed(chunk, |event| {
                    if !event.cut.is_empty() || event.data.len() > MAX_WIRE_EVENT {
                        *oversized = true;
                        return false;
                    }
                    watch.see(event, chunk);
                    if !watch.invalid_terminal {
                        each(event);
                    }
                    !watch.ended && watch.failed.is_none()
                });
                *oversized |= !frames.cut.is_empty();
                whole
            }
            Framing::JsonArray(frames) => {
                frames.feed(chunk, |event| watch.see(event, chunk));
                watch.ended |= frames.closed;
                chunk.len()
            }
        }
    }

    pub(crate) fn oversized(&self) -> bool {
        self.oversized
    }

    pub(super) fn invalid_terminal(&self) -> bool {
        self.watch.invalid_terminal
    }

    pub fn gate(&self) -> Gate {
        let w = &self.watch;
        if w.content || w.blocked {
            Gate::Commit
        } else if w.failed.is_some() {
            Gate::Failed
        } else if w.ended {
            Gate::Empty
        } else if w.bytes >= HOLD_BYTES {
            Gate::Overflow
        } else {
            Gate::Hold
        }
    }

    /// 扣着的前导：几个事件、多少字节、最后一个的类型。没写类型的按 SSE 规定叫 message。
    pub fn held(&self) -> (usize, usize, String) {
        let w = &self.watch;
        let last = if w.last.is_empty() { b"message".as_slice() } else { &w.last[..] };
        (w.events, w.bytes, String::from_utf8_lossy(last).into_owned())
    }

    pub fn content(&self) -> bool {
        self.watch.content
    }

    pub fn received(&self) -> u64 {
        self.watch.received
    }

    pub fn progress(&self) -> Progress {
        self.watch.progress
    }

    pub fn unknown(&self) -> Option<&str> {
        self.watch.unknown.as_deref()
    }

    pub fn created(&self) -> bool {
        self.watch.created
    }

    /// 上游说了停下的原因，或者发了结束事件。
    pub fn finished(&self) -> bool {
        match self.frames {
            Framing::Sse(_) => self.watch.finished,
            Framing::JsonArray(_) => self.watch.ended,
        }
    }

    /// 结束事件已到，后面不会再有东西。
    pub fn ended(&self) -> bool {
        self.watch.ended
    }

    pub fn incomplete(&self) -> bool {
        self.watch.incomplete
    }

    pub fn compacted(&self) -> bool {
        self.watch.compacted
    }

    pub fn searches(&self) -> u32 {
        self.watch.searches.count()
    }

    /// 上游在流里报的错。
    pub fn failed(&self) -> Option<&Bytes> {
        self.watch.failed.as_ref()
    }

    pub fn unclosed(&self) -> bool {
        matches!(&self.frames, Framing::Sse(frames) if frames.unclosed())
    }

    /// 刚在流里收到的一组头。
    pub fn take_headers(&mut self) -> Option<HeaderMap> {
        self.watch.headers.take()
    }

    /// 留给写线程解析的事件，以及是不是不完整。
    pub fn into_events(self) -> (Vec<Bytes>, bool) {
        (self.watch.kept, self.watch.partial)
    }
}

fn stream_headers(data: &[u8]) -> Option<HeaderMap> {
    let headers = member(data, "headers").or_else(|| member(member(data, "response")?, "headers"))?;
    let Value::Object(headers) = serde_json::from_slice(headers).ok()? else { return None };
    let pairs = headers.iter().filter_map(|(name, value)| {
        let value = match value {
            Value::String(text) => HeaderValue::from_str(text),
            other => HeaderValue::from_str(&other.to_string()),
        };
        Some((HeaderName::from_bytes(name.as_bytes()).ok()?, value.ok()?))
    });
    Some(pairs.collect())
}

/// `codex.rate_limits` 事件改写成同名的响应头，额度照响应头读。
fn limit_headers(data: &[u8]) -> Option<HeaderMap> {
    let limits: Value = serde_json::from_slice(member(data, "rate_limits")?).ok()?;
    let mut headers = HeaderMap::new();
    for window in ["primary", "secondary"] {
        for (field, suffix) in [("used_percent", "used-percent"), ("window_minutes", "window-minutes"), ("reset_at", "reset-at")] {
            let Some(number) = limits[window][field].as_number() else { continue };
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(format!("x-codex-{window}-{suffix}").as_bytes()),
                HeaderValue::from_str(&number.to_string()),
            ) {
                headers.insert(name, value);
            }
        }
    }
    Some(headers)
}

/// 非流式正文留给写线程的部分，以及是不是不完整。不长的顺手拼成一段。
pub fn keep_body(chunks: &mut VecDeque<Bytes>) -> (Vec<Bytes>, bool) {
    let total: usize = chunks.iter().map(Bytes::len).sum();
    if total <= MAX_EVENT {
        if chunks.len() > 1 {
            let mut whole = Vec::with_capacity(total);
            chunks.iter().for_each(|c| whole.extend_from_slice(c));
            *chunks = VecDeque::from([whole.into()]);
        }
        return (chunks.front().cloned().into_iter().collect(), false);
    }
    let mut head = Vec::with_capacity(LONG_HEAD);
    for chunk in &*chunks {
        head.extend_from_slice(&chunk[..chunk.len().min(LONG_HEAD - head.len())]);
    }
    let mut tail = VecDeque::new();
    let mut wanted = LONG_TAIL;
    for chunk in chunks.iter().rev() {
        let part = &chunk[chunk.len().saturating_sub(wanted)..];
        wanted -= part.len();
        tail.push_front(part);
    }
    (vec![head.into(), tail.make_contiguous().concat().into()], true)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reply {
    Good,
    Empty,
    /// 状态码是成功，正文却是错误。
    Failed,
    Unreadable,
}

const CHAT_TEXT: [&[u8]; 9] = [
    b"\"content\"",
    b"\"reasoning_content\"",
    b"\"reasoning\"",
    b"\"tool_calls\"",
    b"\"refusal\"",
    b"\"function_call\"",
    b"\"reasoning_details\"",
    b"\"audio\"",
    b"\"images\"",
];
const MESSAGES_TEXT: [&[u8]; 6] =
    [b"\"text\"", b"\"thinking\"", b"\"partial_json\"", b"\"signature\"", b"\"data\"", b"\"name\""];
const RESPONSES_TEXT: [&[u8]; 5] = [b"\"text\"", b"\"refusal\"", b"\"arguments\"", b"\"input\"", b"\"call_id\""];
const GEMINI_TEXT: [&[u8]; 5] =
    [b"\"text\"", b"\"functionCall\"", b"\"inlineData\"", b"\"executableCode\"", b"\"codeExecutionResult\""];

/// 看一段完整的非流式回复。有内容时只搜几个字段；没有内容才解析 JSON。
pub fn judge_body(protocol: Protocol, body: &[u8]) -> Reply {
    if protocol == Protocol::Chat && chat_error(body.trim_ascii_start()) {
        return Reply::Failed;
    }
    if protocol == Protocol::Responses
        && (matches!(text_of(body, "status"), b"failed" | b"cancelled" | b"canceled") || is_error(body))
    {
        return Reply::Failed;
    }
    let good = match protocol {
        Protocol::Chat => any_filled(body, &CHAT_TEXT),
        // 压缩块的摘要在 `content` 里，和整个回复的内容同名，所以只看里面的。
        Protocol::Messages => {
            any_filled(body, &MESSAGES_TEXT)
                || member(body, "content").is_some_and(|blocks| filled(blocks, b"\"content\"") == Some(true))
        }
        Protocol::Responses => {
            let response = member(body, "response").unwrap_or(body);
            member(response, "output").is_some_and(|output| {
                any_filled(output, &RESPONSES_TEXT)
                    || has(output, "\"web_search_call\"")
                        && array_items(output).any(|item| text_of(item, "type") == b"web_search_call")
            })
        }
        Protocol::Gemini => any_filled(body, &GEMINI_TEXT),
    };
    if (good || moderated(protocol, body)) && matches!(body.trim_ascii_start().first(), Some(b'{' | b'[')) {
        return Reply::Good;
    }
    let Ok(value) = serde_json::from_slice::<Value>(body) else { return Reply::Unreadable };
    let first = value.get(0).unwrap_or(&value);
    if !first["error"].is_null() || first["type"] == "error" {
        Reply::Failed
    } else if (protocol == Protocol::Messages && first["content"].as_array().is_some_and(|blocks| {
        blocks.iter().any(|block| block["type"] == "web_search_tool_result")
    })) || matches!(first["status"].as_str(), Some("queued" | "in_progress")) {
        Reply::Good
    } else {
        Reply::Empty
    }
}
