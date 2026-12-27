//! 请求正文和响应事件的扫描。只找需要的字段，不建 JSON 树。
use std::ops::Range;

use memchr::{memchr2, memmem};
use serde_json::Value;

use crate::secrets::Secrets;
use crate::types::{ReqFacts, Usage};

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

/// `open` 指向开引号，返回闭引号下标。
fn string_end(b: &[u8], open: usize) -> Option<usize> {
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

/// 文字类字段最多看这么多字节。算会话和前缀都只用开头。
const CAP: usize = 4096;
/// 比它长的键不是我们要找的。
const LONGEST_KEY: usize = 64;
const MAX_DEPTH: usize = 8;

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
    /// 装着强度的对象。
    Reasoning,
    Generation,
    System,
    Messages,
    Message,
    Text,
}

impl Slot {
    fn child(self, key: &[u8]) -> Slot {
        match (self, key) {
            (Slot::Root, b"model") => Slot::Model,
            (Slot::Root, b"stream") => Slot::Stream,
            (Slot::Root, b"reasoning_effort") => Slot::Effort,
            (Slot::Root, b"service_tier") => Slot::Tier,
            (Slot::Root, b"top_p") => Slot::TopP,
            (Slot::Root, b"prompt_cache_key") => Slot::CacheKey,
            (Slot::Root, b"metadata") => Slot::Metadata,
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
            (Slot::Message | Slot::Text, b"text" | b"content" | b"parts") => Slot::Text,
            _ => Slot::Skip,
        }
    }

    fn element(self) -> Slot {
        match self {
            Slot::Messages => Slot::Message,
            Slot::System | Slot::Text => self,
            _ => Slot::Skip,
        }
    }

    fn opens(self, object: bool) -> bool {
        match self {
            Slot::Root | Slot::Metadata | Slot::Reasoning | Slot::Generation | Slot::Message => object,
            Slot::Messages => !object,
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
    head: Vec<u8>,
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

    /// 模型名，以及它在正文里的字节范围（不含引号）。
    pub fn model(&self) -> Option<&(String, Range<usize>)> {
        self.model.as_ref()
    }

    pub fn stream(&self) -> bool {
        self.stream
    }

    /// 出错表示这个请求不能转发，返回给人看的原因。JSON 有别的毛病时静静停下，交给上游去说。
    pub fn feed(&mut self, b: &[u8]) -> Result<(), &'static str> {
        push_capped(&mut self.head, b);
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            match self.at {
                At::End => break,
                At::Nested => {
                    match c {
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
                    }
                }
                At::KeyText | At::Text => {
                    let close = self.close_quote(b, i);
                    let end = close.unwrap_or(b.len());
                    if self.at == At::KeyText || self.slot != Slot::Skip {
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
        let past = self.first_done && matches!(self.slot, Slot::Messages | Slot::Message);
        let wanted = self.slot.opens(object) && !past;
        if wanted && self.depth < MAX_DEPTH {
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
        // Gemini 的单轮请求可以不写 role。
        match &*std::mem::take(&mut self.role) {
            "user" | "" if !turn.is_empty() && !self.first_done => {
                self.first = turn;
                self.first_done = true;
            }
            "system" | "developer" => push_capped(&mut self.system, &turn),
            _ => {}
        }
    }

    fn model_is_text(&self) -> Result<(), &'static str> {
        if self.slot == Slot::Model { Err("model 字段不是字符串") } else { Ok(()) }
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
        if self.slot == Slot::Model {
            if self.ignore_model {
                self.slot = Slot::Skip;
            } else if self.model.is_some() {
                // 网关按一个转发、上游按另一个执行，权限和账单就都错了。
                return Err("model 字段重复");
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

    /// `end` 是闭引号的位置。
    fn string(&mut self, end: usize) -> Result<(), &'static str> {
        match self.slot {
            Slot::Model => {
                if end - self.start > CAP {
                    return Err("model 字段太长");
                }
                let name = self.decoded().ok_or("model 字段不是有效的 JSON 字符串")?;
                self.model = Some((name, self.start..end));
            }
            Slot::Effort => self.effort = self.decoded().map(String::into_boxed_str),
            Slot::Tier => self.tier = self.decoded().map(String::into_boxed_str),
            Slot::Role => self.role = self.decoded().unwrap_or_default().into_boxed_str(),
            Slot::CacheKey => self.cache_key.clone_from(&self.text),
            Slot::UserId => self.user_id = self.decoded().unwrap_or_default().into_bytes(),
            Slot::System => push_capped(&mut self.system, &self.text),
            Slot::Text => push_capped(&mut self.turn, &self.text),
            // Responses 的 input 可以直接是一句话。
            Slot::Messages if !self.first_done => {
                self.first.clone_from(&self.text);
                self.first_done = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn scalar(&mut self) -> Result<(), &'static str> {
        self.model_is_text()?;
        match self.slot {
            Slot::Stream => self.stream = self.text == b"true",
            Slot::TopP => self.top_p = std::str::from_utf8(&self.text).ok().and_then(|t| t.parse().ok()),
            _ => {}
        }
        Ok(())
    }

    /// 正文收完后调用。
    pub fn facts(&self, secrets: &Secrets) -> ReqFacts {
        ReqFacts {
            effort: self.effort.clone(),
            tier: self.tier.clone(),
            top_p: self.top_p,
            session: self.session(secrets),
            prefix: if self.head.len() < CAP { 0 } else { secrets.fingerprint(&self.head) },
        }
    }

    fn session(&self, secrets: &Secrets) -> u64 {
        if !self.cache_key.is_empty() {
            return secrets.fingerprint(&self.cache_key);
        }
        if let Some(id) = session_of(&self.user_id) {
            return secrets.fingerprint(id.as_bytes());
        }
        if self.system.is_empty() && self.first.is_empty() {
            return 0;
        }
        secrets.fingerprint(&[&self.system[..], b"\0", &self.first].concat())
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
        let found = &object[i + 1..end] == key.as_bytes();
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

/// 去掉 Responses 请求里带加密内容的推理条目，其余字节不动。没有可去的返回 `None`。
/// 压缩条目也是加密的，但它就是对话历史本身，去掉会丢上下文，所以留着。
pub fn without_encrypted_reasoning(body: &[u8]) -> Option<Vec<u8>> {
    let input = member(body, "input")?;
    let base = input.as_ptr() as usize - body.as_ptr() as usize;
    if input.first() != Some(&b'[') {
        return None;
    }
    let mut out = Vec::with_capacity(body.len());
    out.extend_from_slice(&body[..=base]);
    let mut i = skip_ws(input, 1);
    let (mut kept, mut dropped) = (0, 0);
    while input.get(i)? != &b']' {
        let end = value_end(input, i)?;
        let item = &input[i..end];
        let encrypted = member(item, "encrypted_content").is_some_and(|v| v.starts_with(b"\""));
        if encrypted && member(item, "type").is_some_and(|kind| kind == b"\"reasoning\"") {
            dropped += 1;
        } else {
            if kept > 0 {
                out.push(b',');
            }
            out.extend_from_slice(item.trim_ascii_end());
            kept += 1;
        }
        i = skip_ws(input, end);
        if input.get(i) == Some(&b',') {
            i = skip_ws(input, i + 1);
        }
    }
    out.extend_from_slice(&body[base + i..]);
    (dropped > 0).then_some(out)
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

fn objects(hay: &[u8], quoted_key: &[u8], mut each: impl FnMut(&Value)) {
    for start in values_of(hay, quoted_key) {
        if hay.get(start) != Some(&b'{') {
            continue;
        }
        // 被旁路边界截断的对象解析不出来，跳过即可。
        let Some(end) = value_end(hay, start) else { continue };
        if let Ok(value) = serde_json::from_slice::<Value>(&hay[start..end]) {
            each(&value);
        }
    }
}

fn num(v: &Value, path: &str) -> Option<u64> {
    v.pointer(path).and_then(Value::as_u64)
}

fn openai_or_anthropic(v: &Value) -> Usage {
    let mut u = Usage::default();
    let cached = num(v, "/prompt_tokens_details/cached_tokens")
        .or_else(|| num(v, "/input_tokens_details/cached_tokens"))
        .or_else(|| num(v, "/prompt_cache_hit_tokens"));
    if let Some(prompt) = num(v, "/prompt_tokens") {
        u.cache_read = cached.unwrap_or(0);
        u.input = prompt.saturating_sub(u.cache_read);
    } else if let Some(input) = num(v, "/input_tokens") {
        match cached {
            Some(c) => {
                u.cache_read = c;
                u.input = input.saturating_sub(c);
            }
            None => {
                u.cache_read = num(v, "/cache_read_input_tokens").unwrap_or(0);
                u.input = input;
            }
        }
    }
    u.cache_write = num(v, "/cache_creation_input_tokens").unwrap_or(0);
    u.output = num(v, "/completion_tokens").or_else(|| num(v, "/output_tokens")).unwrap_or(0);
    u.reasoning = num(v, "/completion_tokens_details/reasoning_tokens")
        .or_else(|| num(v, "/output_tokens_details/reasoning_tokens"))
        .unwrap_or(0);
    u
}

fn gemini(v: &Value) -> Usage {
    let cached = num(v, "/cachedContentTokenCount").unwrap_or(0);
    let thoughts = num(v, "/thoughtsTokenCount").unwrap_or(0);
    Usage {
        input: num(v, "/promptTokenCount").unwrap_or(0).saturating_sub(cached),
        cache_read: cached,
        cache_write: 0,
        output: num(v, "/candidatesTokenCount").unwrap_or(0) + thoughts,
        reasoning: thoughts,
    }
}

fn merge(into: &mut Usage, u: Usage) {
    into.input = into.input.max(u.input);
    into.cache_read = into.cache_read.max(u.cache_read);
    into.cache_write = into.cache_write.max(u.cache_write);
    into.output = into.output.max(u.output);
    into.reasoning = into.reasoning.max(u.reasoning);
}

/// Messages 流的输入在开头、输出在结尾，所以逐字段取最大值合并。
pub fn usage(head: &[u8], tail: &[u8]) -> Usage {
    let mut total = Usage::default();
    for hay in [head, tail] {
        objects(hay, b"\"usage\"", |v| merge(&mut total, openai_or_anthropic(v)));
        objects(hay, b"\"usageMetadata\"", |v| merge(&mut total, gemini(v)));
    }
    total
}

pub fn reported_model(head: &[u8], tail: &[u8]) -> Option<String> {
    for hay in [head, tail] {
        for key in [&b"\"model\""[..], &b"\"modelVersion\""[..]] {
            for start in values_of(hay, key) {
                if hay.get(start) != Some(&b'"') {
                    continue;
                }
                let Some(end) = string_end(hay, start) else { continue };
                if let Ok(name) = serde_json::from_slice::<String>(&hay[start..=end])
                    && !name.is_empty()
                {
                    return Some(name);
                }
            }
        }
    }
    None
}

fn bare(model: &str) -> &str {
    model.rsplit([':', '/']).next().unwrap_or(model)
}

pub fn same_model(requested: &str, reported: &str) -> bool {
    let (want, got) = (bare(requested).as_bytes(), bare(reported).as_bytes());
    if got.len() < want.len() || !got[..want.len()].eq_ignore_ascii_case(want) {
        return false;
    }
    let suffix = &got[want.len()..];
    suffix.is_empty()
        || (matches!(suffix[0], b'-' | b'@')
            && suffix[1..].iter().all(|c| c.is_ascii_digit() || *c == b'-')
            && suffix.iter().filter(|c| c.is_ascii_digit()).count() >= 3)
}
