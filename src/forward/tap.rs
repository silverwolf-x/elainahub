//! 响应的旁路：给 SSE 分帧，认出内容、结束和错误，决定什么时候提交，留下日志要用的事件。
//! 只认事件名和几个字段，不建 JSON 树。时间 O(响应)，额外空间不超过 8 个事件。
use std::collections::VecDeque;
use std::mem;
use std::ops::Range;

use bytes::Bytes;
use hyper::HeaderMap;
use hyper::header::{HeaderName, HeaderValue};
use memchr::{memchr, memmem};
use serde::de::IgnoredAny;
use serde_json::Value;

use crate::forward::native::Api;
use crate::forward::scan::{filled, items, member};
use crate::types::Protocol;

/// 日志里一个事件或正文最多留这么多。更长的留头尾两段。
const MAX_EVENT: usize = 256 * 1024;
const MAX_WIRE_EVENT: usize = 8 * 1024 * 1024;
const LONG_HEAD: usize = 32 * 1024;
const LONG_TAIL: usize = 64 * 1024;
const MAX_KEPT: usize = 8;
/// 前导最多扣这么多，到了就提交。
const HOLD_EVENTS: usize = 64;
const HOLD_BYTES: usize = 256 * 1024;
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

/// 一个事件说明了什么。
struct Look {
    /// 有内容，或者是不认识的事件。
    content: bool,
    /// 上游说了为什么停下。
    finished: bool,
    /// 这个协议的流到此为止。
    ended: bool,
    failed: bool,
    keep: Keep,
}

const QUIET: Look = Look { content: false, finished: false, ended: false, failed: false, keep: Keep::No };

fn content_if(content: bool) -> Look {
    Look { content, ..QUIET }
}

fn any_filled(data: &[u8], keys: &[&[u8]]) -> bool {
    keys.iter().any(|key| filled(data, key) == Some(true))
}

/// 这些字段都是空串的增量不算内容。
fn silent(data: &[u8], keys: &[&[u8]]) -> bool {
    keys.iter().any(|key| filled(data, key) == Some(false)) && !any_filled(data, keys)
}

fn has(data: &[u8], text: &str) -> bool {
    memmem::find(data, text.as_bytes()).is_some()
}

/// 字符串值的原文去掉引号。类型名里没有转义。
fn text_of<'a>(object: &'a [u8], key: &str) -> &'a [u8] {
    let quoted = member(object, key).unwrap_or_default();
    quoted.strip_prefix(b"\"").and_then(|s| s.strip_suffix(b"\"")).unwrap_or_default()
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

fn invalid_object(data: &[u8]) -> bool {
    !data.trim_ascii_start().starts_with(b"{") || serde_json::from_slice::<IgnoredAny>(data).is_err()
}

const MESSAGES_TEXT: [&[u8]; 6] =
    [b"\"text\"", b"\"thinking\"", b"\"partial_json\"", b"\"signature\"", b"\"data\"", b"\"name\""];
const RESPONSES_TEXT: [&[u8]; 5] = [b"\"text\"", b"\"refusal\"", b"\"arguments\"", b"\"input\"", b"\"call_id\""];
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
const GEMINI_TEXT: [&[u8]; 5] =
    [b"\"text\"", b"\"functionCall\"", b"\"inlineData\"", b"\"executableCode\"", b"\"codeExecutionResult\""];

/// 停止原因是内容审核。这种回复没有文字也是上游的最终答复，换账号重发只会再扣一次。O(数据)。
fn moderated(protocol: Protocol, data: &[u8]) -> bool {
    let marks: &[&str] = match protocol {
        Protocol::Chat | Protocol::Responses => &["\"content_filter\""],
        Protocol::Messages => &["\"refusal\""],
        Protocol::Gemini => &["\"SAFETY\"", "\"PROHIBITED_CONTENT\"", "\"BLOCKLIST\"", "\"blockReason\""],
    };
    marks.iter().any(|mark| has(data, mark))
}

/// `hold` 表示还没见过内容。见过之后不再细看增量。
fn messages(kind: &[u8], data: &[u8], hold: bool) -> Look {
    match kind {
        b"content_block_delta" => content_if(!hold || !silent(data, &MESSAGES_TEXT[..3])),
        b"message_start" => Look { keep: Keep::Yes, ..QUIET },
        b"ping" | b"content_block_stop" => QUIET,
        b"content_block_start" => {
            let text = has(data, "\"text\"") || has(data, "\"thinking\"");
            let keep = if has(data, "\"fallback\"") { Keep::Yes } else { Keep::No };
            Look { content: !text || any_filled(data, &MESSAGES_TEXT), keep, ..QUIET }
        }
        b"message_delta" => Look {
            content: hold && moderated(Protocol::Messages, data),
            finished: filled(data, b"\"stop_reason\"") == Some(true),
            keep: Keep::Yes,
            ..QUIET
        },
        b"message_stop" => Look { finished: true, ended: true, ..QUIET },
        b"error" => Look { failed: true, ..QUIET },
        _ => content_if(true),
    }
}

/// `long` 表示 `data` 只是事件的结尾。长到要切的事件不会是空的。
fn responses(kind: &[u8], data: &[u8], hold: bool, long: bool) -> Look {
    let done = Look { finished: true, ended: true, keep: Keep::Yes, ..QUIET };
    match kind {
        b"response.created" | b"response.metadata" | b"response.headers" | b"codex.response.metadata" => {
            Look { keep: Keep::Yes, ..QUIET }
        }
        b"response.in_progress" | b"response.queued" | b"codex.rate_limits" | b"keepalive" => QUIET,
        b"response.completed" => Look { content: hold && (long || output_filled(data)), ..done },
        b"response.incomplete" => Look { content: hold && moderated(Protocol::Responses, data), ..done },
        b"response.failed" | b"response.cancelled" | b"response.canceled" => {
            Look { failed: true, keep: Keep::Yes, ..QUIET }
        }
        b"error" => Look { failed: true, ..QUIET },
        // 走 WebSocket 时有的上游报错不写类型。
        b"" if is_error(data) => Look { failed: true, ..QUIET },
        _ if !hold || long => content_if(true),
        b"response.output_item.added" | b"response.output_item.done" => {
            let item = member(data, "item").unwrap_or(data);
            let quiet = matches!(text_of(item, "type"), b"message" | b"reasoning");
            content_if(!quiet || any_filled(item, &RESPONSES_TEXT[..2]))
        }
        b"response.content_part.added"
        | b"response.content_part.done"
        | b"response.reasoning_summary_part.added"
        | b"response.reasoning_summary_part.done"
        | b"response.output_text.done"
        | b"response.refusal.done"
        | b"response.reasoning_text.done"
        | b"response.reasoning_summary_text.done" => content_if(any_filled(data, &RESPONSES_TEXT[..2])),
        _ => content_if(!silent(data, &[b"\"delta\""])),
    }
}

/// 有没有压缩条目。正文文字里的引号前有反斜杠，不会认错。
pub(crate) fn compacted(items: &[u8]) -> bool {
    ["\"compaction\"", "\"compaction_summary\"", "\"context_compaction\""].iter().any(|kind| has(items, kind))
}

/// 一段完整的 Responses 回复里有没有压缩条目。
pub fn compacted_body(body: &[u8]) -> bool {
    let response = member(body, "response").unwrap_or(body);
    member(response, "output").is_some_and(compacted)
}

/// 有的中转只在最后一个事件里给出全部内容。
fn output_filled(data: &[u8]) -> bool {
    let response = member(data, "response").unwrap_or(data);
    member(response, "output").is_some_and(|output| {
        any_filled(output, &RESPONSES_TEXT)
            || has(output, "\"web_search_call\"")
                && items(output).into_iter().any(|item| text_of(item, "type") == b"web_search_call")
    })
}

fn chat(data: &[u8], hold: bool, first: bool, completion: bool) -> Look {
    if data == b"[DONE]" {
        return Look { finished: true, ended: true, ..QUIET };
    }
    if data.starts_with(b"{\"error\"") {
        return Look { failed: true, ..QUIET };
    }
    let choices = has(data, "\"choices\"");
    if !choices && is_error(data) {
        return Look { failed: true, ..QUIET };
    }
    let finished = filled(data, b"\"finish_reason\"") == Some(true);
    let keep = if (first && choices) || finished { Keep::Yes } else { Keep::Usage };
    let blocked = finished && moderated(Protocol::Chat, data);
    const COMPLETION_TEXT: [&[u8]; 1] = [b"\"text\""];
    let fields: &[&[u8]] = if completion { &COMPLETION_TEXT } else { &CHAT_TEXT };
    Look { content: !choices || hold && (blocked || any_filled(data, fields)), finished, keep, ..QUIET }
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
    if kind == end || data == b"[DONE]" {
        return Look { content: kind == end, finished: true, ended: true, keep: Keep::Usage, ..QUIET };
    }
    let content = kind == change || api == Api::Transcription && kind == b"transcript.text.segment";
    Look { content, keep: Keep::Usage, ..QUIET }
}

fn gemini(data: &[u8], hold: bool, first: bool) -> Look {
    if data.starts_with(b"{\"error\"") || !has(data, "\"candidates\"") && is_error(data) {
        return Look { failed: true, ..QUIET };
    }
    let finished = any_filled(data, &[b"\"finishReason\"", b"\"blockReason\""]);
    let keep = if first || finished { Keep::Yes } else { Keep::Usage };
    let blocked = finished && moderated(Protocol::Gemini, data);
    Look { content: hold && (blocked || any_filled(data, &GEMINI_TEXT)), finished, keep, ..QUIET }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gate {
    /// 只有前导，继续扣着。
    Hold,
    Commit,
    /// 内容之前就出错了。
    Failed,
    /// 没有内容就正常结束了。
    Empty,
}

struct Watch {
    created: bool,
    protocol: Protocol,
    api: Option<Api>,
    events: usize,
    bytes: usize,
    content: bool,
    finished: bool,
    ended: bool,
    failed: Option<Bytes>,
    /// 见过压缩条目。
    compacted: bool,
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
        self.events += 1;
        let (hold, first) = (!self.content, self.kept.is_empty());
        // 太长的事件，类型写在切下来的开头里。
        let front = if event.cut.is_empty() { event.data } else { event.cut };
        let look = match self.protocol {
            Protocol::Messages => {
                let kind = type_of(event.name, front);
                self.invalid_terminal |= kind == b"message_stop"
                    && event.cut.is_empty() && invalid_object(event.data);
                messages(kind, event.data, hold)
            }
            Protocol::Responses => {
                let kind = type_of(event.name, front);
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
                responses(kind, event.data, hold, !event.cut.is_empty())
            }
            Protocol::Chat => match self.api {
                Some(Api::AiSdk) if event.name == b"error"
                    || member(event.data, "error").is_some_and(|error| error != b"null") => {
                    Look { failed: true, ..QUIET }
                }
                Some(Api::AiSdk) => chat(event.data.trim_ascii(), hold, first, false),
                Some(api @ (Api::ImageEdit | Api::Transcription | Api::Speech)) => {
                    media(api, type_of(event.name, front), event.data)
                }
                _ => chat(event.data, hold, first, self.api == Some(Api::Completion)),
            },
            Protocol::Gemini => gemini(event.data, hold, first),
        };
        let look = if self.invalid_terminal { Look { failed: true, keep: Keep::Yes, ..QUIET } } else { look };
        self.content |= look.content;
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

/// 一次尝试的旁路。
pub struct Tap {
    frames: Frames,
    watch: Watch,
    oversized: bool,
}

impl Tap {
    pub fn new(protocol: Protocol) -> Tap {
        Self::for_api(protocol, None)
    }

    pub(crate) fn for_api(protocol: Protocol, api: Option<Api>) -> Tap {
        Tap {
            frames: Frames::new(MAX_WIRE_EVENT),
            oversized: false,
            watch: Watch {
                created: false,
                protocol,
                api,
                events: 0,
                bytes: 0,
                content: false,
                finished: false,
                ended: false,
                failed: None,
                compacted: false,
                kept: Vec::new(),
                latest: None,
                partial: false,
                headers: None,
                incomplete: false,
                invalid_terminal: false,
            },
        }
    }

    /// 返回值同 [`Frames::feed`]。
    pub fn feed(&mut self, chunk: &Bytes) -> usize {
        self.feed_events(chunk, |_| {})
    }

    pub(crate) fn feed_events(&mut self, chunk: &Bytes, mut each: impl FnMut(&Event<'_>)) -> usize {
        let Tap { frames, watch, oversized } = self;
        watch.bytes += chunk.len();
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

    pub(crate) fn oversized(&self) -> bool {
        self.oversized
    }

    pub(super) fn invalid_terminal(&self) -> bool {
        self.watch.invalid_terminal
    }

    pub fn gate(&self) -> Gate {
        let w = &self.watch;
        if w.content {
            Gate::Commit
        } else if w.failed.is_some() {
            Gate::Failed
        } else if w.ended {
            Gate::Empty
        } else if w.events >= HOLD_EVENTS || w.bytes >= HOLD_BYTES {
            Gate::Commit
        } else {
            Gate::Hold
        }
    }

    pub fn content(&self) -> bool {
        self.watch.content
    }

    pub fn created(&self) -> bool {
        self.watch.created
    }

    /// 上游说了停下的原因，或者发了结束事件。
    pub fn finished(&self) -> bool {
        self.watch.finished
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

    /// 上游在流里报的错。
    pub fn failed(&self) -> Option<&Bytes> {
        self.watch.failed.as_ref()
    }

    pub fn unclosed(&self) -> bool {
        self.frames.unclosed()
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

/// 看一段完整的非流式回复。有内容时只搜几个字段；没有内容才解析 JSON。
pub fn judge_body(protocol: Protocol, body: &[u8]) -> Reply {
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
        Protocol::Responses => output_filled(body),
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
