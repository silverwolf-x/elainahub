//! 请求正文和响应事件的扫描。只找需要的字段，不建 JSON 树。
use std::borrow::Cow;
use std::ops::Range;

use elaina_plugin::{class, mark, operation};
use hyper::HeaderMap;
use memchr::{memchr, memchr2, memmem};
use serde_json::Value;

use crate::forward::references::{Kind, MAX_ID_BYTES, MAX_IDS, Reference};
use crate::secrets::Secrets;
use crate::types::{CompactKind, Protocol, ReqFacts, RequestState};

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

/// `open` 指向开引号，返回闭引号下标。
pub(super) fn string_end(b: &[u8], open: usize) -> Option<usize> {
    let mut i = open + 1;
    loop {
        i += memchr2(b'"', b'\\', b.get(i..)?)?;
        if b[i] == b'"' {
            return Some(i);
        }
        i += 2;
    }
}

/// 返回从 `i` 开始的值之后的下标。
fn value_end(b: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 0usize;
    loop {
        match *b.get(i)? {
            b'"' => {
                i = string_end(b, i)?;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                if depth <= 1 {
                    return Some(if depth == 0 { i } else { i + 1 });
                }
                depth -= 1;
            }
            b',' if depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
}

pub(crate) fn array_items(array: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut at = (array.first() == Some(&b'[')).then(|| skip_ws(array, 1));
    std::iter::from_fn(move || {
        let i = at.take()?;
        if *array.get(i)? == b']' {
            return None;
        }
        let end = value_end(array, i)?;
        let next = skip_ws(array, end);
        at = (array.get(next) == Some(&b',')).then(|| skip_ws(array, next + 1));
        Some(array[i..end].trim_ascii_end())
    })
}

pub fn items(array: &[u8]) -> Vec<&[u8]> {
    array_items(array).collect()
}

/// 文字类字段最多看这么多字节。算会话和前缀都只用开头。
const CAP: usize = 4096;
/// 引用和隐私字段的键可能把每个字母都写成 \uNNNN。
const LONGEST_KEY: usize = 6 * b"previous_response_id".len();
const MAX_DEPTH: usize = 8;
/// 看一个字符串是不是图片、文件或密文，只看开头这么多字节。
const SNIFF: usize = 256;
/// 比它长、开头又全是 base64 字符的字符串不当文字。
const MAX_PLAIN: usize = 1024;

/// 压缩请求里，最后一条用户消息或系统提示词的一段用它开头。只比开头：用户贴的日志里也可能有这句话。
/// 出处见 `docs/design/notes/compaction-others.md` 和 magpie `internal/gateway/compacting.go`。
const COMPACTING: [&[u8]; 16] = [
    // Claude Code 2.1
    b"CRITICAL: Respond with TEXT ONLY. Do NOT call any tools.",
    // 旧版 Claude Code、Roo Code、旧版 OpenCode
    b"You are a helpful AI assistant tasked with summarizing conversations",
    // Codex 本地压缩
    b"You are performing a CONTEXT CHECKPOINT COMPACTION.",
    // OpenCode
    b"You are a context summarization agent.",
    // Pi
    class::PI_SUMMARY.as_bytes(),
    // Gemini CLI
    b"You are a specialized system component responsible for distilling chat history",
    // Qwen Code
    b"You are the component that summarizes a conversation when",
    // Kimi Code
    b"You are a helpful assistant that compacts conversation context.",
    // Minis
    b"You are a context compaction engine. Your summary will REPLACE the original messages",
    b"Compact this conversation into a context summary:",
    // Alma
    b"You are compacting a long conversation so it can continue WITHOUT losing context.",
    b"You are UPDATING an existing conversation summary with new activity so the conversation can continue",
    b"Merge the previous summary with the new conversation.",
    // DeepSeek Harness
    b"You are now acting as a compaction engine for this AI coding assistant.",
    // Cline
    b"Summarize the provided coding session into a concise continuation note",
    // Crush
    b"You are writing the checkpoint for a coding session",
];

fn compacting(text: &[u8]) -> bool {
    let text = text.trim_ascii_start();
    COMPACTING.iter().any(|opening| text.starts_with(opening))
}

/// 正文里有没有 Pi 的摘要开头，只用来决定要不要过转换插件，是不是 Pi 摘要由插件精确判断。O(正文)。
pub fn mentions_pi_summary(body: &[u8]) -> bool {
    memmem::find(body, class::PI_SUMMARY.as_bytes()).is_some()
}

/// 请求的类别，写法和 Claude Code 自报的相同。
pub static CLASSES: [(&str, u8); 6] = [
    ("main", class::MAIN),
    ("subagent", class::SUBAGENT),
    ("workflow", class::WORKFLOW),
    ("compaction", class::COMPACTION),
    ("auxiliary", class::AUXILIARY),
    ("unknown", class::UNKNOWN),
];

pub(crate) fn class_name(code: u8) -> &'static str {
    CLASSES.iter().find(|(_, one)| *one == code).map_or("unknown", |(name, _)| *name)
}

/// 定下请求的类别，和它是不是一次压缩。先信客户端自报的，没有再看正文。`body` 在正文收完之前是空的。O(头长度)。
pub fn mark(req: &mut RequestState, body: Option<CompactKind>) {
    let header = |name: &str| req.headers.get(name).and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty());
    let codex = || member(req.headers.get("x-codex-turn-metadata")?.as_bytes(), "request_kind");
    let told = header("x-claude-code-request-class").and_then(|told| CLASSES.iter().find(|(name, _)| *name == told));
    let stated = match (codex(), header("x-openai-subagent")) {
        _ if told.is_some() => told.map(|(_, code)| *code),
        _ if header("x-deepseek-harness-compact").is_some() => Some(class::COMPACTION),
        (Some(b"\"compaction\""), _) | (_, Some("compact")) => Some(class::COMPACTION),
        (Some(b"\"memory\""), _) | (_, Some("memory_consolidation")) => Some(class::AUXILIARY),
        (_, Some(_)) => Some(class::SUBAGENT),
        (Some(b"\"turn\"" | b"\"prewarm\""), None) => Some(class::MAIN),
        _ => None,
    }
    .filter(|code| *code != class::UNKNOWN);
    let compact = match (req.operation, body, stated) {
        (operation::COMPACT, ..) | (operation::GENERATE, Some(CompactKind::Remote), _) => Some(CompactKind::Remote),
        (operation::GENERATE, _, Some(class::COMPACTION)) => Some(CompactKind::Prompt),
        (operation::GENERATE, body, None) => body,
        _ => None,
    };
    let child = header("x-claude-code-agent-id").is_some();
    req.class = match stated {
        _ if compact.is_some() => class::COMPACTION,
        Some(code) => code,
        None if child => class::SUBAGENT,
        None => class::UNKNOWN,
    };
    req.facts.compact = compact;
}

/// 一个值在请求里的位置。四种协议共用一张表，字段名没有冲突。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Slot {
    #[default]
    Skip,
    Root,
    Model,
    Stream,
    Effort,
    Tier,
    TopP,
    CacheKey,
    UserId,
    Role,
    Metadata,
    ClientMetadata,
    Previous,
    File,
    Cache,
    Tools,
    Tool,
    Container,
    Files,
    /// 装着强度的对象。
    Reasoning,
    Generation,
    System,
    Messages,
    Message,
    /// Responses 的 `input` 里每一项的类型。
    ItemType,
    Seal,
    Text,
}

impl Slot {
    fn child(self, key: &[u8]) -> Slot {
        match (self, key) {
            // 有的上游认字段名不分大小写。
            (Slot::Root, key) if key.eq_ignore_ascii_case(b"model") => Slot::Model,
            (Slot::Root, b"stream") => Slot::Stream,
            (Slot::Root, b"previous_response_id") => Slot::Previous,
            (Slot::Root, b"cachedContent" | b"cached_content") => Slot::Cache,
            (Slot::Root, b"tools") => Slot::Tools,
            (Slot::Root, b"reasoning_effort") => Slot::Effort,
            // Anthropic 的快速模式写在 `speed` 里。
            (Slot::Root, b"service_tier" | b"speed") => Slot::Tier,
            (Slot::Root, b"top_p") => Slot::TopP,
            (Slot::Root, b"prompt_cache_key") => Slot::CacheKey,
            (Slot::Root, b"metadata") => Slot::Metadata,
            (Slot::Root, b"client_metadata" | b"turnMetadata" | b"turn_metadata" | b"x-codex-turn-metadata" | b"request_country" | b"access_programs") => Slot::ClientMetadata,
            (Slot::Root, b"reasoning" | b"output_config") => Slot::Reasoning,
            (Slot::Root, b"generationConfig" | b"generation_config") => Slot::Generation,
            (Slot::Root, b"system" | b"instructions" | b"systemInstruction" | b"system_instruction") => Slot::System,
            (Slot::Root, b"messages" | b"input" | b"contents") => Slot::Messages,
            (Slot::Metadata, b"user_id") => Slot::UserId,
            (Slot::Reasoning, b"effort" | b"thinkingLevel") => Slot::Effort,
            (Slot::Generation, b"topP") => Slot::TopP,
            (Slot::Generation, b"thinkingConfig") => Slot::Reasoning,
            (Slot::System, b"text" | b"content" | b"parts") => Slot::System,
            (Slot::Message, b"role") => Slot::Role,
            (Slot::Message, b"type") => Slot::ItemType,
            (Slot::Message, b"encrypted_content") | (Slot::Text, b"signature") => Slot::Seal,
            (Slot::Message | Slot::Text, b"file_id") => Slot::File,
            (Slot::Tool, b"container") => Slot::Container,
            (Slot::Container, b"file_ids") => Slot::Files,
            (Slot::Message, b"text" | b"content" | b"parts") | (Slot::Text, b"text") => Slot::Text,
            _ => Slot::Skip,
        }
    }

    fn element(self) -> Slot {
        match self {
            Slot::Messages => Slot::Message,
            Slot::Tools => Slot::Tool,
            Slot::Files => Slot::File,
            Slot::System | Slot::Text => self,
            _ => Slot::Skip,
        }
    }

    fn opens(self, object: bool) -> bool {
        match self {
            Slot::Root | Slot::Metadata | Slot::Reasoning | Slot::Generation | Slot::Message | Slot::Tool
            | Slot::Container => object,
            Slot::Messages | Slot::Tools | Slot::Files => !object,
            Slot::System | Slot::Text => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum At {
    #[default]
    Value,
    /// 数组刚打开，可能马上关上。
    First,
    Key,
    KeyText,
    Colon,
    Text,
    Scalar,
    After,
    /// 在不关心的对象或数组里，只数括号。
    Nested,
    End,
}

/// 请求正文的一遍增量扫描。跨块保留状态，每个字节只看一次，不建 JSON 树。
/// 时间 O(正文)，额外空间不超过几段 4 KiB 的文字。
#[derive(Default)]
pub struct Scan {
    at: At,
    slot: Slot,
    stack: [(Slot, bool); MAX_DEPTH],
    depth: usize,
    nested: usize,
    escaped: bool,
    offset: usize,
    /// 当前字符串或标量的起点。
    start: usize,
    text: Vec<u8>,
    /// Gemini 的模型在网址里，正文里的 `model` 不管。
    ignore_model: bool,
    model: Option<(String, Range<usize>)>,
    stream: bool,
    reference_protocol: Option<Protocol>,
    references: Vec<Reference>,
    codex_metadata: bool,
    pub tagged_seal: bool,
    billing_candidate: bool,
    messages_user: bool,
    effort: Option<Box<str>>,
    tier: Option<Box<str>>,
    top_p: Option<f64>,
    cache_key: Vec<u8>,
    user_id: Vec<u8>,
    system: Vec<u8>,
    /// 首条用户消息的文字。
    first: Vec<u8>,
    first_done: bool,
    /// 正在看的这条消息。
    turn: Vec<u8>,
    role: Box<str>,
    /// 这条消息里有一段是压缩的开头句子。
    said: bool,
    /// 最后一条用户消息、系统提示词里有压缩的开头句子。
    asked: bool,
    told: bool,
    /// 最后一项是 `compaction_trigger`。
    trigger: bool,
    head: Vec<u8>,
    /// 字符串值的字节数，见 `measure`。
    text_bytes: u64,
    /// 正在看的字符串值已经有多长。
    run: usize,
    /// 它的开头出现过 base64 以外的字符、开头不是 `data:`。
    not_base64: bool,
    not_data: bool,
}

fn push_capped(into: &mut Vec<u8>, bytes: &[u8]) {
    let room = CAP.saturating_sub(into.len());
    into.extend_from_slice(&bytes[..bytes.len().min(room)]);
}

/// 扫不在意的结构时要停下来的字节。
const STOPS: [bool; 256] = {
    let mut stops = [false; 256];
    let mut i = 0;
    while i < 5 {
        stops[b"\"{}[]"[i] as usize] = true;
        i += 1;
    }
    stops
};

impl Scan {
    pub fn new(ignore_model: bool) -> Scan {
        Scan { slot: Slot::Root, ignore_model, ..Scan::default() }
    }

    pub fn with_references(mut self, protocol: Protocol) -> Self {
        self.reference_protocol = Some(protocol);
        self
    }

    /// 模型名，以及它在正文里的字节范围（不含引号）。
    pub fn model(&self) -> Option<&(String, Range<usize>)> {
        self.model.as_ref()
    }

    pub fn stream(&self) -> bool {
        self.stream
    }

    pub fn references(&self) -> &[Reference] {
        &self.references
    }

    pub fn codex_metadata(&self) -> bool {
        self.codex_metadata
    }

    pub fn billing_candidate(&self) -> bool {
        self.billing_candidate
    }

    pub fn messages_user(&self) -> bool {
        self.messages_user
    }

    pub fn text_bytes(&self) -> u64 {
        self.text_bytes
    }

    /// 出错表示这个请求不能转发，返回给人看的原因。JSON 有别的毛病时静静停下，交给上游去说。
    pub fn feed(&mut self, b: &[u8]) -> Result<(), &'static str> {
        push_capped(&mut self.head, b);
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            match self.at {
                At::End => break,
                At::Nested => match c {
                    b'"' => self.at = At::Text,
                    b'{' | b'[' => self.nested += 1,
                    b'}' | b']' => {
                        self.nested -= 1;
                        if self.nested == 0 {
                            self.at = At::After;
                        }
                    }
                    _ => {
                        i += b[i..].iter().position(|c| STOPS[usize::from(*c)]).unwrap_or(b.len() - i);
                        continue;
                    }
                },
                At::KeyText | At::Text => {
                    let close = self.close_quote(b, i);
                    let end = close.unwrap_or(b.len());
                    if self.at == At::Text {
                        self.measure(&b[i..end], close.is_some());
                    }
                    if self.at == At::Text && self.slot == Slot::Model {
                        self.text.extend_from_slice(&b[i..end]);
                    } else if self.at == At::KeyText || self.slot != Slot::Skip {
                        push_capped(&mut self.text, &b[i..end]);
                    }
                    if close.is_none() {
                        break;
                    }
                    i = end;
                    if self.at == At::KeyText {
                        self.key()?;
                    } else if self.nested > 0 {
                        self.at = At::Nested;
                    } else {
                        self.string(self.offset + end)?;
                        self.at = At::After;
                    }
                }
                At::Scalar => {
                    let ends = |c: &u8| matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n');
                    let end = b[i..].iter().position(ends);
                    push_capped(&mut self.text, &b[i..end.map_or(b.len(), |n| i + n)]);
                    let Some(n) = end else { break };
                    self.scalar()?;
                    self.at = At::After;
                    i += n;
                    continue;
                }
                _ if matches!(c, b' ' | b'\t' | b'\r' | b'\n') => {}
                At::First if c == b']' => self.close(),
                At::Value if self.depth == 0 && c != b'{' => self.at = At::End,
                At::Value | At::First => {
                    self.text.clear();
                    self.start = self.offset + i + 1;
                    match c {
                        b'"' => self.at = At::Text,
                        b'{' | b'[' => self.open(c == b'{')?,
                        _ => {
                            self.at = At::Scalar;
                            continue;
                        }
                    }
                }
                At::Key => match c {
                    b'"' => {
                        self.text.clear();
                        self.at = At::KeyText;
                    }
                    b'}' => self.close(),
                    _ => self.at = At::End,
                },
                At::Colon => self.at = if c == b':' { At::Value } else { At::End },
                At::After => match c {
                    b',' => {
                        let (slot, object) = self.stack[self.depth - 1];
                        self.at = if object { At::Key } else { At::Value };
                        self.slot = slot.element();
                    }
                    b'}' | b']' => self.close(),
                    _ => self.at = At::End,
                },
            }
            i += 1;
        }
        self.offset += b.len();
        Ok(())
    }

    /// 累计一段字符串值的长度，照原文算，转义不解开。不关心的对象里分不清键和值，键也算进来。
    /// 每个字符串至多看开头 `SNIFF` 字节，普通文字遇到第一个空格或标点就停。
    fn measure(&mut self, part: &[u8], closed: bool) {
        for (at, c) in (self.run..SNIFF).zip(part) {
            // 有的客户端把 base64 里的 `/` 写成 `\/`，或者用 `\n` 折行。
            self.not_base64 |= !c.is_ascii_alphanumeric() && !b"+/=-_\\".contains(c);
            self.not_data |= b"data:".get(at).is_some_and(|want| want != c);
            if self.not_base64 && self.not_data {
                break;
            }
        }
        self.run += part.len();
        if closed {
            let data = !self.not_data && self.run >= b"data:".len();
            if !data && (self.not_base64 || self.run <= MAX_PLAIN) {
                self.text_bytes += self.run as u64;
            }
            (self.run, self.not_base64, self.not_data) = (0, false, false);
        }
    }

    fn close_quote(&mut self, b: &[u8], mut i: usize) -> Option<usize> {
        while i < b.len() {
            if std::mem::take(&mut self.escaped) {
                i += 1;
                continue;
            }
            i += memchr2(b'"', b'\\', &b[i..])?;
            if b[i] == b'"' {
                return Some(i);
            }
            self.escaped = true;
            i += 1;
        }
        None
    }

    fn open(&mut self, object: bool) -> Result<(), &'static str> {
        self.model_is_text()?;
        if self.reference_kind().is_some() || object && self.slot == Slot::Files {
            return Err("attempt.bad_reference");
        }
        if self.slot == Slot::Message {
            self.trigger = false;
        }
        if self.slot.opens(object) && self.depth < MAX_DEPTH {
            self.stack[self.depth] = (self.slot, object);
            self.depth += 1;
            self.at = if object { At::Key } else { At::First };
            self.slot = self.slot.element();
        } else {
            self.slot = Slot::Skip;
            self.nested = 1;
            self.at = At::Nested;
        }
        Ok(())
    }

    fn close(&mut self) {
        self.depth -= 1;
        let (slot, _) = self.stack[self.depth];
        if slot == Slot::Message {
            self.end_turn();
        }
        self.at = if self.depth == 0 { At::End } else { At::After };
    }

    fn end_turn(&mut self) {
        let turn = std::mem::take(&mut self.turn);
        let said = std::mem::take(&mut self.said);
        // Gemini 的单轮请求可以不写 role。
        match &*std::mem::take(&mut self.role) {
            "user" | "" => {
                self.asked = said;
                if !turn.is_empty() && !self.first_done {
                    self.first = turn;
                    self.first_done = true;
                }
            }
            "system" | "developer" => {
                self.told |= said;
                push_capped(&mut self.system, &turn);
            }
            _ => self.asked = false,
        }
    }

    fn model_is_text(&self) -> Result<(), &'static str> {
        if self.slot == Slot::Model { Err("attempt.model_not_text") } else { Ok(()) }
    }

    fn key(&mut self) -> Result<(), &'static str> {
        self.at = At::Colon;
        let (parent, _) = self.stack[self.depth - 1];
        self.slot = if self.text.len() > LONGEST_KEY {
            Slot::Skip
        } else if self.text.contains(&b'\\') {
            self.decoded().map_or(Slot::Skip, |key| parent.child(key.as_bytes()))
        } else {
            parent.child(&self.text)
        };
        if self.slot == Slot::Tools && self.reference_protocol != Some(Protocol::Responses) {
            self.slot = Slot::Skip;
        }
        self.codex_metadata |= self.slot == Slot::ClientMetadata;
        self.messages_user |= self.slot == Slot::UserId;
        // 重复的强度或外层对象以最后一次为准，包括 null 和不含强度的对象。
        if matches!(self.slot, Slot::Effort | Slot::Reasoning | Slot::Generation) {
            self.effort = None;
        }
        if self.slot == Slot::Model {
            if self.ignore_model {
                self.slot = Slot::Skip;
            } else if self.model.is_some() {
                // 网关按一个转发、上游按另一个执行，权限和账单就都错了。
                return Err("attempt.model_twice");
            }
        }
        Ok(())
    }

    fn decoded(&self) -> Option<String> {
        if !self.text.contains(&b'\\') {
            return std::str::from_utf8(&self.text).ok().map(str::to_owned);
        }
        serde_json::from_slice(&[b"\"", &self.text[..], b"\""].concat()).ok()
    }

    fn reference_kind(&self) -> Option<Kind> {
        match (self.reference_protocol, self.slot) {
            (Some(Protocol::Responses), Slot::Previous) => Some(Kind::Response),
            (Some(Protocol::Responses), Slot::File) => Some(Kind::File),
            (Some(Protocol::Gemini), Slot::Cache) => Some(Kind::GeminiCache),
            _ => None,
        }
    }

    /// `end` 是闭引号的位置。
    fn string(&mut self, end: usize) -> Result<(), &'static str> {
        if let Some(kind) = self.reference_kind() {
            let id = self.decoded().filter(|id| !id.is_empty() && id.len() <= MAX_ID_BYTES)
                .ok_or("attempt.bad_reference")?;
            if self.references.len() == MAX_IDS || kind != Kind::File && self.references.iter().any(|(k, _)| *k == kind) {
                return Err("attempt.bad_reference");
            }
            self.references.push((kind, id.into()));
            return Ok(());
        }
        match self.slot {
            Slot::Model => {
                let name = self.decoded().ok_or("attempt.model_bad_text")?;
                self.model = Some((name, self.start..end));
            }
            Slot::Effort => self.effort = self.decoded().map(String::into_boxed_str),
            // 两个都写时，要了快速的算数。
            Slot::Tier if self.tier.as_deref() != Some("fast") => self.tier = self.decoded().map(String::into_boxed_str),
            Slot::Role => self.role = self.decoded().unwrap_or_default().into_boxed_str(),
            Slot::CacheKey => self.cache_key.clone_from(&self.text),
            Slot::UserId => self.user_id = self.decoded().unwrap_or_default().into_bytes(),
            Slot::ItemType => self.trigger = self.text == b"compaction_trigger",
            Slot::Seal => {
                self.tagged_seal |= starts_marked(&self.text, &[mark::SEAL]);
            }
            Slot::System => {
                self.billing_candidate |= self.text.len() == CAP || super::privacy::might_have_billing(&self.text);
                self.told |= compacting(&self.text);
                push_capped(&mut self.system, &self.text);
            }
            Slot::Text => {
                self.said |= compacting(&self.text);
                // 会话只用第一条用户消息和它前面的来算。
                if !self.first_done {
                    push_capped(&mut self.turn, &self.text);
                }
            }
            // Responses 的 input 可以直接是一句话。
            Slot::Messages if !self.first_done => {
                self.asked = compacting(&self.text);
                self.first.clone_from(&self.text);
                self.first_done = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn scalar(&mut self) -> Result<(), &'static str> {
        self.model_is_text()?;
        if self.reference_kind().is_some() && self.text != b"null" {
            return Err("attempt.bad_reference");
        }
        match self.slot {
            Slot::Stream => self.stream = self.text == b"true",
            Slot::TopP => self.top_p = std::str::from_utf8(&self.text).ok().and_then(|t| t.parse().ok()),
            _ => {}
        }
        Ok(())
    }

    /// 正文是不是一次压缩。收完后才准。
    pub fn compaction(&self) -> Option<CompactKind> {
        if self.trigger {
            Some(CompactKind::Remote)
        } else {
            (self.asked || self.told).then_some(CompactKind::Prompt)
        }
    }

    /// 正文收完后调用。
    pub fn facts(&self, secrets: &Secrets) -> ReqFacts {
        let (session, session_known) = self.session(secrets);
        ReqFacts {
            effort: self.effort.clone(),
            tier: self.tier.clone(),
            top_p: self.top_p,
            session,
            session_known,
            prefix: if self.head.len() < CAP { 0 } else { secrets.fingerprint(&self.head) },
            compact: None,
            text_bytes: self.text_bytes,
        }
    }

    /// 会话的 HMAC，和它是不是客户端写明的。
    fn session(&self, secrets: &Secrets) -> (u64, bool) {
        if let Some(id) = session_of(&self.user_id) {
            return (secrets.fingerprint(id.as_bytes()), true);
        }
        if !self.cache_key.is_empty() {
            return (secrets.fingerprint(&self.cache_key), true);
        }
        if self.system.is_empty() && self.first.is_empty() {
            return (0, false);
        }
        (secrets.fingerprint(&[&self.system[..], b"\0", &self.first].concat()), false)
    }
}

/// 改过的正文里写的强度，转换插件没报时用。O(正文)。
pub fn effort(body: &[u8]) -> Option<Box<str>> {
    let mut scan = Scan::new(true);
    // 只有 `model` 写坏了才会出错，这里不看它。
    if let Err(why) = scan.feed(body) {
        log::warn!("读取发送强度失败：{why}");
        return None;
    }
    scan.effort
}

/// 客户端在头里带来的会话编号，不管是什么客户端。只读，不改头。O(头的个数 + 元数据长度)，不分配。
pub fn session_header(headers: &HeaderMap) -> Option<&[u8]> {
    let codex = || {
        let id = member(headers.get("x-codex-turn-metadata")?.as_bytes(), "session_id")?;
        id.strip_prefix(b"\"")?.strip_suffix(b"\"").filter(|id| !id.is_empty())
    };
    SESSION_HEADERS.iter().find_map(|name| session_value(headers, name))
        .or_else(codex)
        .or_else(|| SESSION_FALLBACKS.iter().find_map(|name| session_value(headers, name)))
}

const SESSION_HEADERS: [&str; 4] = ["ah-trace-id", "x-claude-code-session-id", "session-id", "session_id"];
const SESSION_FALLBACKS: [&str; 2] = ["x-opencode-session", "x-session-affinity"];

fn session_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a [u8]> {
    headers.get(name).map(|v| v.as_bytes().trim_ascii()).filter(|v| !v.is_empty())
}

pub fn cache_session(req: &RequestState) -> Option<Cow<'_, [u8]>> {
    let headers = &req.headers;
    if req.class != class::SUBAGENT {
        return SESSION_HEADERS.iter().chain(&SESSION_FALLBACKS)
            .filter(|name| !super::privacy::PRIVATE_HEADERS.contains(name))
            .find_map(|name| session_value(headers, name))
            .map(Cow::Borrowed);
    }
    let child = session_value(headers, "x-claude-code-agent-id")?;
    let prefix = b"subagent:";
    (child.len() <= 64 - prefix.len()
        && child.iter().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(byte)))
        .then(|| Cow::Owned([prefix.as_slice(), child].concat()))
}

/// 正文还没收时就知道的事实。
pub fn header_facts(headers: &HeaderMap, secrets: &Secrets) -> ReqFacts {
    match session_header(headers) {
        Some(id) => ReqFacts { session: secrets.fingerprint(id), session_known: true, ..ReqFacts::default() },
        None => ReqFacts::default(),
    }
}

/// Claude Code 把会话编号写在 `metadata.user_id` 里，旧版是 `user_…_session_编号`，新版是一段 JSON。
fn session_of(user_id: &[u8]) -> Option<String> {
    if user_id.starts_with(b"{") {
        let value: Value = serde_json::from_slice(user_id).ok()?;
        return value["session_id"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
    }
    let text = std::str::from_utf8(user_id).ok()?;
    text.rsplit_once("session_").map(|(_, id)| id.to_owned()).filter(|id| !id.is_empty())
}

/// 从对象里取一个键的值，返回它的原文。不是对象或没有这个键返回 `None`。
pub fn member<'a>(object: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let mut i = skip_ws(object, 0);
    if object.get(i) != Some(&b'{') {
        return None;
    }
    loop {
        i = skip_ws(object, i + 1);
        if object.get(i) != Some(&b'"') {
            return None;
        }
        let end = string_end(object, i)?;
        let found = json_string_eq(&object[i..=end], key);
        if object.get(skip_ws(object, end + 1)) != Some(&b':') {
            return None;
        }
        let start = skip_ws(object, skip_ws(object, end + 1) + 1);
        let stop = value_end(object, start)?;
        if found {
            return Some(object[start..stop].trim_ascii_end());
        }
        i = skip_ws(object, stop);
        if object.get(i) != Some(&b',') {
            return None;
        }
    }
}

pub(super) fn json_string_eq(raw: &[u8], text: &str) -> bool {
    let Some(value) = raw.strip_prefix(b"\"").and_then(|value| value.strip_suffix(b"\"")) else { return false };
    value == text.as_bytes()
        || value.contains(&b'\\') && serde_json::from_slice::<String>(raw).is_ok_and(|value| value == text)
}

/// 在已验证的 JSON 对象里改写或删除指定成员。出现重复键时删除所有匹配项。
pub fn rewrite_member(
    raw: &[u8], key: &str, project: impl FnOnce(&[u8]) -> Option<Vec<u8>>,
) -> Result<Option<Vec<u8>>, ()> {
    let mut members = Members::parse(raw)?;
    members.set(key, project);
    Ok(members.finish())
}

/// 对象顶层的成员表：一遍读出每个成员，改动只记在表上，`finish` 时拼一次正文。
/// 改几个键都只复制一次全文，结果和逐键 `rewrite_member` 逐字节相同。时间 O(正文 + 成员数 × 改动数)。
pub struct Members<'a> {
    raw: &'a [u8],
    open: usize,
    close: usize,
    list: Vec<Member<'a>>,
    /// 有原有成员被改或删：这时按 `rewrite_member` 的格式重排全部成员。
    edited: bool,
    added: bool,
}

struct Member<'a> {
    key: Cow<'a, str>,
    /// 从键的左引号到值的起点。
    prefix: Cow<'a, [u8]>,
    /// 删掉的是 `None`。
    value: Option<Cow<'a, [u8]>>,
    added: bool,
}

impl<'a> Members<'a> {
    pub fn parse(raw: &'a [u8]) -> Result<Self, ()> {
        let open = skip_ws(raw, 0);
        if raw.get(open) != Some(&b'{') {
            return Err(());
        }
        let mut at = skip_ws(raw, open + 1);
        let mut list = Vec::new();
        while raw.get(at) != Some(&b'}') {
            if raw.get(at) != Some(&b'"') {
                return Err(());
            }
            let end = string_end(raw, at).ok_or(())?;
            let name = &raw[at + 1..end];
            let key = if name.contains(&b'\\') {
                Cow::Owned(serde_json::from_slice::<String>(&raw[at..=end]).map_err(|_| ())?)
            } else {
                String::from_utf8_lossy(name)
            };
            let colon = skip_ws(raw, end + 1);
            if raw.get(colon) != Some(&b':') {
                return Err(());
            }
            let start = skip_ws(raw, colon + 1);
            let stop = value_end(raw, start).ok_or(())?;
            let value = raw[start..stop].trim_ascii_end();
            list.push(Member { key, prefix: Cow::Borrowed(&raw[at..start]), value: Some(Cow::Borrowed(value)), added: false });
            at = skip_ws(raw, stop);
            match raw.get(at) {
                Some(b',') => at = skip_ws(raw, at + 1),
                Some(b'}') => break,
                _ => return Err(()),
            }
        }
        Ok(Members { raw, open, close: at, list, edited: false, added: false })
    }

    /// 键的当前值；有重复键时取第一个。
    pub fn get(&self, key: &str) -> Option<&[u8]> {
        self.list.iter().filter(|member| member.key == key).find_map(|member| member.value.as_deref())
    }

    /// 同 `rewrite_member`：`project` 返回 `None` 就删除，重复键全部删除，值没变不算改。返回有没有改。
    pub fn set(&mut self, key: &str, project: impl FnOnce(&[u8]) -> Option<Vec<u8>>) -> bool {
        let mut found = self.list.iter().enumerate()
            .filter(|(_, member)| member.value.is_some() && member.key == key)
            .map(|(index, _)| index);
        let Some(first) = found.next() else { return false };
        let duplicates: Vec<usize> = found.collect();
        let next = if duplicates.is_empty() { project(self.list[first].value.as_deref().unwrap_or_default()) } else { None };
        if next.is_some() && next.as_deref() == self.list[first].value.as_deref() {
            return false;
        }
        self.list[first].value = next.map(Cow::Owned);
        for index in duplicates {
            self.list[index].value = None;
        }
        self.edited = true;
        true
    }

    /// 键存在时用 `project` 算新值再 `set`；键不存在或 `project` 返回 `None` 时不动。
    pub fn change(&mut self, key: &str, project: impl FnOnce(&[u8]) -> Option<Vec<u8>>) {
        if let Some(next) = self.get(key).and_then(project) {
            self.set(key, |_| Some(next));
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.set(key, |_| None);
    }

    /// 有这个键就改值，没有就追加在最后。
    pub fn put(&mut self, key: &'static str, value: Vec<u8>) {
        if self.get(key).is_some() {
            self.set(key, |_| Some(value));
            return;
        }
        let prefix = [&b"\""[..], key.as_bytes(), b"\":"].concat();
        self.list.push(Member { key: Cow::Borrowed(key), prefix: Cow::Owned(prefix), value: Some(Cow::Owned(value)), added: true });
        self.added = true;
    }

    /// 改过的正文；什么都没改是 `None`。
    pub fn finish(self) -> Option<Vec<u8>> {
        if !self.edited && !self.added {
            return None;
        }
        let raw = self.raw;
        let mut body = Vec::with_capacity(raw.len() + 64);
        // 没改原有成员时原样保留它们，只在右括号前追加。
        let mut first = self.edited;
        body.extend_from_slice(if self.edited { &raw[..=self.open] } else { &raw[..self.close] });
        for member in self.list.iter().filter(|member| self.edited || member.added) {
            let Some(value) = member.value.as_deref() else { continue };
            if !first {
                body.push(b',');
            }
            first = false;
            body.extend_from_slice(&member.prefix);
            body.extend_from_slice(value);
        }
        if self.added {
            body.push(b'}');
        } else {
            body.extend_from_slice(&raw[self.close..]);
        }
        Some(body)
    }
}

/// 正文里有没有解开后是 ASCII 字母、数字、`_` 或 `-` 的 `\u00xx` 转义：只有这种转义能把键名、字段名藏起来。
/// 终端色彩码（`\u001b`）和中文转义不算。时间 O(正文)。
pub fn ascii_escaped(raw: &[u8]) -> bool {
    let hex = |at: usize| raw.get(at).and_then(|c| char::from(*c).to_digit(16));
    memmem::find_iter(raw, b"\\u00").any(|at| {
        let (Some(high), Some(low)) = (hex(at + 4), hex(at + 5)) else { return false };
        let c = (high * 16 + low) as u8;
        c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
    })
}

/// 解开转义后正文里可能出现这些名字之一。名字只能由 ASCII 字母、数字、`_` 和 `-` 组成。时间 O(正文 × 名字数)。
pub fn may_contain(raw: &[u8], names: &[&str]) -> bool {
    names.iter().any(|name| memmem::find(raw, name.as_bytes()).is_some()) || ascii_escaped(raw)
}

const LONGEST_MARK: usize = mark::MESSAGES_SEARCH.len();

/// JSON 字符串原文解开转义后是不是以某个标记开头。只解开头最多 `LONGEST_MARK` 个字：
/// 标记只有 ASCII 字母、下划线和冒号，遇到别的字、闭引号或不完整的转义就停。时间和空间 O(1)。
fn starts_marked(raw: &[u8], marks: &[&str]) -> bool {
    let mut lead = [0; LONGEST_MARK];
    let (mut len, mut i) = (0, 0);
    while len < LONGEST_MARK {
        let c = match raw.get(i) {
            Some(b'\\') => {
                let Some(code) = raw.get(i + 2..i + 6).filter(|_| raw.get(i + 1) == Some(&b'u'))
                    .and_then(|hex| hex.iter().try_fold(0, |n, c| Some(n * 16 + char::from(*c).to_digit(16)?)))
                else { break };
                i += 6;
                code
            }
            Some(c) => {
                i += 1;
                u32::from(*c)
            }
            None => break,
        };
        if c == u32::from(b'"') || c >= 0x80 {
            break;
        }
        lead[len] = c as u8;
        len += 1;
    }
    marks.iter().any(|m| lead[..len].starts_with(m.as_bytes()))
}

/// 正文里有没有转换插件写的标记。标记都在字符串开头，正文只是提到的不算；前缀里的 `\uNNNN` 先解开再比。
/// 原样的标记含 elaina:，转义的在开头必有 \u。时间 O(正文)，空间 O(1)。
pub fn marked(body: &[u8]) -> bool {
    let seal = memmem::Finder::new(mark::SEAL);
    let escape = |mut from: usize| -> Option<usize> {
        loop {
            let at = from + memchr(b'\\', body.get(from..)?)?;
            if body.get(at + 1) == Some(&b'u') {
                return Some(at);
            }
            from = at + 2;
        }
    };
    first_marked(body, |from| seal.find(&body[from..]).map(|n| from + n)) || first_marked(body, escape)
}

/// `next(from)` 给出 `from` 起下一个可能落在标记前缀里的位置。同一个字符串只看第一次出现，看完跳到下一个引号再找，
/// 每个字节最多往回看一次。时间 O(正文)，空间 O(1)。
fn first_marked(body: &[u8], mut next: impl FnMut(usize) -> Option<usize>) -> bool {
    // 前缀可能把每个字都写成 \uNNNN。
    const LEAD: usize = 6 * LONGEST_MARK;
    let (mut from, mut seen) = (0, 0);
    while let Some(at) = next(from) {
        let start = at.saturating_sub(LEAD).max(seen);
        if let Some(quote) = body[start..at].iter().rposition(|b| *b == b'"').map(|n| start + n)
            && body[..quote].iter().rev().take_while(|b| **b == b'\\').count() % 2 == 0
            && starts_marked(&body[quote + 1..], &mark::ALL)
        {
            return true;
        }
        let Some(quote) = memchr(b'"', &body[at..]) else { return false };
        (from, seen) = (at + quote, at);
    }
    false
}

/// 去掉 Responses 请求里未被引用的加密推理，保留压缩历史及其余输入。
pub fn without_encrypted_reasoning(body: &[u8]) -> Option<Vec<u8>> {
    let input = member(body, "input")?;
    Some(replaced(body, input, &without_encrypted_input(input)?))
}

pub(super) fn without_encrypted_input(input: &[u8]) -> Option<Vec<u8>> {
    use std::collections::HashSet;

    if memmem::find(input, b"encrypted_content").is_none() && memmem::find(input, b"\\u").is_none() {
        return None;
    }
    fn id(item: &[u8]) -> Option<Cow<'_, str>> {
        let raw = member(item, "id")?;
        if let Ok(text) = serde_json::from_slice::<&str>(raw) {
            return Some(Cow::Borrowed(text));
        }
        serde_json::from_slice::<String>(raw).ok().map(Cow::Owned)
    }
    let references: HashSet<_> = array_items(input).filter(|item| match member(item, "type") {
        None | Some(b"null") => member(item, "role").is_none() && member(item, "content").is_none(),
        Some(kind) => json_string_eq(kind, "item_reference"),
    }).filter_map(id).collect();
    let mut changed = false;
    let kept: Vec<_> = array_items(input).filter(|item| {
        let removed = member(item, "type").is_some_and(|kind| json_string_eq(kind, "reasoning"))
            && member(item, "encrypted_content").is_some_and(|value| value.starts_with(b"\"") && value != b"\"\"")
            && !id(item).is_some_and(|id| references.contains(&id));
        changed |= removed;
        !removed
    }).collect();
    changed.then(|| [&b"["[..], &kept.join(&b","[..]), b"]"].concat())
}

/// 去掉 Messages 请求里历史回复的 thinking 块，其余字节不动。没有可去的返回 `None`。只剩思考的回复整条去掉。
/// 最后一条回复调了工具时，`enabled` 要求它带 thinking 块，这时把顶层的 `thinking` 改成关闭。`adaptive` 没有这个要求，
/// 新型号也不许关闭，所以不动。时间 O(正文)。
pub fn without_thinking(body: &[u8]) -> Option<Vec<u8>> {
    let messages = member(body, "messages")?;
    let (mut kept, mut changed, mut tools) = (Vec::new(), false, false);
    let is = |block: &[u8], kind: &[u8]| member(block, "type").is_some_and(|found| found == kind);
    for message in items(messages) {
        let reply = member(message, "role").is_some_and(|role| role == b"\"assistant\"");
        let Some(content) = member(message, "content").filter(|_| reply) else {
            kept.push(message.to_vec());
            continue;
        };
        let blocks = items(content);
        let mut rest = blocks.clone();
        rest.retain(|block| !is(block, b"\"thinking\"") && !is(block, b"\"redacted_thinking\""));
        tools = rest.iter().any(|block| is(block, b"\"tool_use\""));
        if rest.len() == blocks.len() {
            kept.push(message.to_vec());
            continue;
        }
        changed = true;
        if !rest.is_empty() {
            kept.push(replaced(message, content, &[&b"["[..], &rest.join(&b","[..]), b"]"].concat()));
        }
    }
    if !changed {
        return None;
    }
    let out = replaced(body, messages, &[&b"["[..], &kept.join(&b","[..]), b"]"].concat());
    let thinking = member(&out, "thinking").filter(|old| tools && is(old, b"\"enabled\""));
    Some(match thinking {
        Some(old) => replaced(&out, old, br#"{"type":"disabled"}"#),
        None => out,
    })
}

/// 历史里有思考块时，请 Claude 丢掉和这段对话对不上的，不整条拒绝。只在写明 `adaptive` 时能加，不用加的返回 `None`。
/// 时间 O(正文)。
pub fn with_drop_block(body: &[u8]) -> Option<Vec<u8>> {
    // 转换插件写的正文没有空格。工具参数里碰巧有同样的字也没关系，没有可丢的块时这项设置不起作用。
    if !["\"type\":\"thinking\"", "\"type\":\"redacted_thinking\""].iter().any(|kind| memmem::find(body, kind.as_bytes()).is_some()) {
        return None;
    }
    let old = member(body, "thinking")?;
    if member(old, "type") != Some(&b"\"adaptive\""[..]) || member(old, "block_binding").is_some() {
        return None;
    }
    let new = [&old[..old.len() - 1], br#","block_binding":{"prefix_mismatch_behavior":"drop_block"}}"#].concat();
    Some(replaced(body, old, &new))
}

/// 给 Messages 请求里没带 thinking 块的历史回复开头补一个空的，DeepSeek 的思考模式要求每条都带；其余字节不动。
/// 没有可补的返回 `None`。时间 O(正文)。
pub fn with_thinking(body: &[u8]) -> Option<Vec<u8>> {
    const EMPTY: &[u8] = br#"{"type":"thinking","thinking":""}"#;
    let messages = member(body, "messages")?;
    let mut changed = false;
    let is = |block: &[u8], kind: &[u8]| member(block, "type").is_some_and(|found| found == kind);
    let kept: Vec<Vec<u8>> = items(messages)
        .into_iter()
        .map(|message| {
            let reply = member(message, "role").is_some_and(|role| role == b"\"assistant\"");
            let content = member(message, "content").filter(|_| reply);
            let added = content.and_then(|content| {
                let new = match content.first()? {
                    b'"' if content == b"\"\"" => [b"[", EMPTY, b"]"].concat(),
                    b'"' => [b"[", EMPTY, br#",{"type":"text","text":"#, content, b"}]"].concat(),
                    b'[' => {
                        let blocks = items(content);
                        if blocks.iter().any(|b| is(b, b"\"thinking\"") || is(b, b"\"redacted_thinking\"")) {
                            return None;
                        }
                        let comma: &[u8] = if blocks.is_empty() { b"" } else { b"," };
                        [b"[", EMPTY, comma, &content[1..]].concat()
                    }
                    _ => return None,
                };
                Some(replaced(message, content, &new))
            });
            changed |= added.is_some();
            added.unwrap_or_else(|| message.to_vec())
        })
        .collect();
    changed.then(|| replaced(body, messages, &[&b"["[..], &kept.join(&b","[..]), b"]"].concat()))
}

/// 给 Chat 请求里没带 reasoning_content 的历史回复补一个空的，DeepSeek 的思考模式要求带工具时每条都带；
/// 其余字节不动。没有可补的返回 `None`。时间 O(正文)。
pub fn with_reasoning_content(body: &[u8]) -> Option<Vec<u8>> {
    const EMPTY: &[u8] = br#""reasoning_content":"""#;
    let messages = member(body, "messages")?;
    let mut changed = false;
    let kept: Vec<Vec<u8>> = items(messages)
        .into_iter()
        .map(|message| {
            let reply = member(message, "role").is_some_and(|role| role == b"\"assistant\"");
            let added = if !reply {
                None
            } else {
                match member(message, "reasoning_content") {
                    Some(value) if value == &b"null"[..] => Some(replaced(message, value, b"\"\"")),
                    Some(_) => None,
                    None => {
                        let head = skip_ws(message, 0);
                        let inside = &message[head + 1..message.len().saturating_sub(1)];
                        let comma: &[u8] = if inside.iter().all(|b| b.is_ascii_whitespace()) { b"" } else { b"," };
                        Some([&message[..=head], EMPTY, comma, &message[head + 1..]].concat())
                    }
                }
            };
            changed |= added.is_some();
            added.unwrap_or_else(|| message.to_vec())
        })
        .collect();
    changed.then(|| replaced(body, messages, &[&b"["[..], &kept.join(&b","[..]), b"]"].concat()))
}

/// 把 `outer` 里的一段 `old`（必须是它的切片）换成 `new`。
fn replaced(outer: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
    let start = old.as_ptr() as usize - outer.as_ptr() as usize;
    [&outer[..start], new, &outer[start + old.len()..]].concat()
}

/// 每个未转义的 `"key":` 之后值的起始下标。
fn values_of<'a>(hay: &'a [u8], quoted_key: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    memmem::find_iter(hay, quoted_key).filter_map(move |at| {
        if at > 0 && hay[at - 1] == b'\\' {
            return None;
        }
        let colon = skip_ws(hay, at + quoted_key.len());
        (hay.get(colon) == Some(&b':')).then(|| skip_ws(hay, colon + 1))
    })
}

/// 某个键的值是不是空的。`null`、`false` 和数字也算空。没有这个键返回 `None`，出现多次时有一处不空就算不空。
pub fn filled(hay: &[u8], quoted_key: &[u8]) -> Option<bool> {
    let mut found = None;
    for start in values_of(hay, quoted_key) {
        let close = match hay.get(start) {
            Some(b'"') => b'"',
            Some(b'[') => b']',
            Some(b'{') => b'}',
            _ => {
                found = Some(false);
                continue;
            }
        };
        let next = if close == b'"' { start + 1 } else { skip_ws(hay, start + 1) };
        if hay.get(next) != Some(&close) {
            return Some(true);
        }
        found = Some(false);
    }
    found
}

/// 冒号后面只说明怎么路由、不改变模型的词。别的标签可能是大小，例如 `llama3:8b`，要比较。
const ROUTING_TAGS: [&str; 9] =
    ["free", "thinking", "online", "nitro", "floor", "extended", "beta", "exacto", "latest"];

/// 去掉路由前缀，分成名字和标签。
fn name_and_tag(model: &str) -> (&str, &str) {
    let name = model.rsplit('/').next().unwrap_or(model);
    let (name, tag) = name.split_once(':').unwrap_or((name, ""));
    let routing = ROUTING_TAGS.iter().any(|word| tag.eq_ignore_ascii_case(word));
    (name, if routing { "" } else { tag })
}

pub fn same_model(requested: &str, reported: &str) -> bool {
    let ((want, want_tag), (got, got_tag)) = (name_and_tag(requested), name_and_tag(reported));
    let (want, got) = (want.as_bytes(), got.as_bytes());
    if !want_tag.eq_ignore_ascii_case(got_tag)
        || got.len() < want.len()
        || !got[..want.len()].eq_ignore_ascii_case(want)
    {
        return false;
    }
    let suffix = &got[want.len()..];
    suffix.is_empty()
        || (matches!(suffix[0], b'-' | b'@')
            && suffix[1..].iter().all(|c| c.is_ascii_digit() || *c == b'-')
            && suffix.iter().filter(|c| c.is_ascii_digit()).count() >= 3)
}
