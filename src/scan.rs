//! 请求体和响应旁路的纯函数扫描器。
use std::ops::Range;

use memchr::{memchr2, memmem};
use serde_json::Value;

use crate::types::Usage;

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

#[derive(Clone, Copy, Default, PartialEq)]
enum At {
    #[default]
    Open,
    Key,
    KeyText,
    Colon,
    Value,
    Model,
    Text,
    Nested,
    Scalar,
}

pub enum Found {
    More,
    Absent,
    /// 名字，以及它在请求体里的字节范围（不含引号）。
    Model(String, Range<usize>),
}

/// 找顶层 `model` 的增量扫描器。跨块保留状态，每个字节只看一次，找到即停。
#[derive(Default)]
pub struct ModelScan {
    at: At,
    depth: usize,
    escaped: bool,
    offset: usize,
    text: Vec<u8>,
}

impl ModelScan {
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

    fn model(&self, end: usize) -> Found {
        let name = if self.text.contains(&b'\\') {
            serde_json::from_slice(&[b"\"", &self.text[..], b"\""].concat()).ok()
        } else {
            std::str::from_utf8(&self.text).ok().map(str::to_owned)
        };
        name.map_or(Found::Absent, |name| Found::Model(name, end - self.text.len()..end))
    }

    /// 返回 `More` 以外的结果后不要再调用。
    pub fn feed(&mut self, b: &[u8]) -> Found {
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            match self.at {
                At::KeyText | At::Model | At::Text => {
                    let close = self.close_quote(b, i);
                    let end = close.unwrap_or(b.len());
                    if self.at != At::Text {
                        self.text.extend_from_slice(&b[i..end]);
                    }
                    if close.is_none() {
                        break;
                    }
                    i = end;
                    self.at = match self.at {
                        At::Model => return self.model(self.offset + end),
                        At::KeyText => At::Colon,
                        _ if self.depth > 0 => At::Nested,
                        _ => At::Key,
                    };
                }
                _ if matches!(c, b' ' | b'\t' | b'\r' | b'\n') => {}
                At::Open if c == b'{' => self.at = At::Key,
                At::Key if c == b',' => {}
                At::Key if c == b'"' => {
                    self.text.clear();
                    self.at = At::KeyText;
                }
                At::Colon if c == b':' => self.at = At::Value,
                At::Value if self.text == b"model" => {
                    if c != b'"' {
                        return Found::Absent;
                    }
                    self.text.clear();
                    self.at = At::Model;
                }
                At::Value => {
                    self.at = match c {
                        b'"' => At::Text,
                        b'{' | b'[' => {
                            self.depth = 1;
                            At::Nested
                        }
                        _ => At::Scalar,
                    }
                }
                At::Nested => match c {
                    b'"' => self.at = At::Text,
                    b'{' | b'[' => self.depth += 1,
                    b'}' | b']' => {
                        self.depth -= 1;
                        if self.depth == 0 {
                            self.at = At::Key;
                        }
                    }
                    _ => {}
                },
                At::Scalar => match c {
                    b',' => self.at = At::Key,
                    b'}' => return Found::Absent,
                    _ => {}
                },
                At::Open | At::Key | At::Colon => return Found::Absent,
            }
            i += 1;
        }
        self.offset += b.len();
        Found::More
    }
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
        cache_write_1h: 0,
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
