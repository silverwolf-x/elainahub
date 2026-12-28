//! 借用输入的 JSON 树，和直接往字符串里写的小工具。
//!
//! 不用 `serde_json::Value`：它给每个键和字符串都分配内存，还会重排键，让工具说明的缓存前缀失效。
//! 这里每个节点都留着原文，工具的 schema 和参数原样搬过去。解析 O(字节数)，整段字符串不复制。
use std::borrow::Cow;
use std::fmt::{Display, Write};

use memchr::memchr2;
use serde_json::value::RawValue;

/// 嵌套上限，和 serde_json 一致。再深就会撑爆栈。
const MAX_DEPTH: usize = 128;

#[derive(Debug, Clone)]
pub enum Kind<'a> {
    Null,
    Bool(bool),
    Number,
    Text(Cow<'a, str>),
    List(Vec<Node<'a>>),
    Object(Fields<'a>),
}

#[derive(Debug, Clone)]
pub struct Node<'a> {
    /// 原文，不含两头的空白。
    pub raw: &'a str,
    pub kind: Kind<'a>,
}

/// 一个对象。读过的键用 `take` 拿走，剩下的就是不认识的。
#[derive(Debug, Clone, Default)]
pub struct Fields<'a>(pub Vec<(Cow<'a, str>, Node<'a>)>);

impl<'a> Fields<'a> {
    /// 拿走一个键。值是 null 时当作没有。
    pub fn take(&mut self, key: &str) -> Option<Node<'a>> {
        let at = self.0.iter().position(|(k, _)| k == key)?;
        Some(self.0.remove(at).1).filter(|v| !matches!(v.kind, Kind::Null))
    }

    pub fn text(&mut self, key: &str) -> Option<Cow<'a, str>> {
        self.take(key)?.into_text()
    }

    pub fn list(&mut self, key: &str) -> Vec<Node<'a>> {
        self.take(key).map(Node::into_list).unwrap_or_default()
    }

    pub fn fields(&mut self, key: &str) -> Option<Fields<'a>> {
        self.take(key)?.into_fields()
    }

    /// 看过但不用转换、丢了也没有影响的键。
    pub fn skip(&mut self, keys: &[&str]) {
        self.0.retain(|(k, _)| !keys.contains(&&**k));
    }
}

impl<'a> Node<'a> {
    pub fn get(&self, key: &str) -> Option<&Node<'a>> {
        let Kind::Object(fields) = &self.kind else { return None };
        fields.0.iter().find(|(k, _)| k == key).map(|(_, v)| v).filter(|v| !matches!(v.kind, Kind::Null))
    }

    pub fn at(&self, path: &[&str]) -> Option<&Node<'a>> {
        path.iter().try_fold(self, |node, key| node.get(key))
    }

    pub fn text(&self) -> Option<&str> {
        if let Kind::Text(text) = &self.kind { Some(text) } else { None }
    }

    /// `key` 下面的非空字符串。
    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key)?.text().filter(|s| !s.is_empty())
    }

    pub fn list(&self, key: &str) -> &[Node<'a>] {
        match self.get(key).map(|n| &n.kind) {
            Some(Kind::List(items)) => items,
            _ => &[],
        }
    }

    pub fn number(&self, key: &str) -> u64 {
        self.get(key).and_then(Node::as_u64).unwrap_or_default()
    }

    pub fn as_u64(&self) -> Option<u64> {
        // 有的客户端把整数写成 1024.0。
        self.raw.parse().ok().or_else(|| self.as_f64().filter(|n| *n >= 0.0 && n.fract() == 0.0).map(|n| n as u64))
    }

    pub fn as_f64(&self) -> Option<f64> {
        if matches!(self.kind, Kind::Number) { self.raw.parse().ok() } else { None }
    }

    pub fn as_bool(&self) -> Option<bool> {
        if let Kind::Bool(value) = self.kind { Some(value) } else { None }
    }

    pub fn is_object(&self) -> bool {
        matches!(self.kind, Kind::Object(_))
    }

    pub fn into_text(self) -> Option<Cow<'a, str>> {
        if let Kind::Text(text) = self.kind { Some(text) } else { None }
    }

    pub fn into_list(self) -> Vec<Node<'a>> {
        if let Kind::List(items) = self.kind { items } else { Vec::new() }
    }

    pub fn into_fields(self) -> Option<Fields<'a>> {
        if let Kind::Object(fields) = self.kind { Some(fields) } else { None }
    }
}

pub fn parse(text: &[u8]) -> Result<Node<'_>, String> {
    // 先由 serde_json 校验语法，下面的解析就可以相信输入。
    let raw: &RawValue = serde_json::from_slice(text).map_err(|e| elaina_plugin::said!("bad_json", detail = e.to_string()).to_string())?;
    Parser { text: raw.get(), at: 0 }.value(0)
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> u8 {
        self.text.as_bytes().get(self.at).copied().unwrap_or_default()
    }

    fn space(&mut self) -> u8 {
        while matches!(self.peek(), b' ' | b'\n' | b'\r' | b'\t') {
            self.at += 1;
        }
        self.peek()
    }

    fn value(&mut self, depth: usize) -> Result<Node<'a>, String> {
        if depth > MAX_DEPTH {
            return Err(elaina_plugin::said!("too_deep", max = MAX_DEPTH).to_string());
        }
        let first = self.space();
        let start = self.at;
        let kind = match first {
            b'{' => {
                let mut fields = Vec::new();
                self.at += 1;
                while self.space() != b'}' {
                    let key = self.string();
                    self.space();
                    self.at += 1; // 冒号
                    fields.push((key, self.value(depth + 1)?));
                    if self.space() == b',' {
                        self.at += 1;
                    }
                }
                self.at += 1;
                Kind::Object(Fields(fields))
            }
            b'[' => {
                let mut items = Vec::new();
                self.at += 1;
                while self.space() != b']' {
                    items.push(self.value(depth + 1)?);
                    if self.space() == b',' {
                        self.at += 1;
                    }
                }
                self.at += 1;
                Kind::List(items)
            }
            b'"' => Kind::Text(self.string()),
            _ => {
                while !matches!(self.peek(), b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t' | 0) {
                    self.at += 1;
                }
                match first {
                    b't' => Kind::Bool(true),
                    b'f' => Kind::Bool(false),
                    b'n' => Kind::Null,
                    _ => Kind::Number,
                }
            }
        };
        Ok(Node { raw: &self.text[start..self.at], kind })
    }

    fn string(&mut self) -> Cow<'a, str> {
        let start = self.at + 1;
        let bytes = self.text.as_bytes();
        let mut at = start;
        let mut escaped = false;
        while let Some(next) = memchr2(b'"', b'\\', &bytes[at..]) {
            at += next;
            if bytes[at] == b'"' {
                break;
            }
            escaped = true;
            at += 2;
        }
        self.at = at + 1;
        let inner = &self.text[start..at];
        if !escaped {
            return inner.into();
        }
        let mut out = String::with_capacity(inner.len());
        let mut unescape = Unescape::default();
        unescape.feed(inner, &mut out);
        unescape.finish(&mut out);
        out.into()
    }
}

#[derive(Default, Clone, Copy)]
enum Escape {
    #[default]
    Plain,
    Slash,
    Hex {
        digits: u8,
        value: u32,
    },
}

/// 逐段解开 JSON 字符串里的转义，转义可以被切在两段之间。
/// 不成对的代理（JS 截断表情时会产生）换成 U+FFFD，不报错。
#[derive(Default)]
pub struct Unescape {
    state: Escape,
    high: Option<u32>,
}

impl Unescape {
    /// 遇到结束的引号时返回它后面的位置。
    pub fn feed(&mut self, text: &str, out: &mut String) -> Option<usize> {
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            match self.state {
                Escape::Plain => {
                    let end = memchr2(b'"', b'\\', &bytes[at..]).map_or(bytes.len(), |n| at + n);
                    if end > at {
                        self.finish(out);
                        out.push_str(&text[at..end]);
                    }
                    if bytes.get(end) == Some(&b'"') {
                        self.finish(out);
                        return Some(end + 1);
                    }
                    if end < bytes.len() {
                        self.state = Escape::Slash;
                    }
                    at = end + 1;
                }
                Escape::Slash => {
                    self.state = Escape::Plain;
                    let plain = match bytes[at] {
                        b'u' => {
                            self.state = Escape::Hex { digits: 0, value: 0 };
                            at += 1;
                            continue;
                        }
                        b'n' => '\n',
                        b't' => '\t',
                        b'r' => '\r',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        c @ (b'"' | b'\\' | b'/') => c.into(),
                        // 不合法的转义，照原样留下。
                        _ => {
                            self.finish(out);
                            out.push('\\');
                            continue;
                        }
                    };
                    self.finish(out);
                    out.push(plain);
                    at += 1;
                }
                Escape::Hex { digits, value } => {
                    let Some(digit) = char::from(bytes[at]).to_digit(16) else {
                        self.state = Escape::Plain;
                        self.finish(out);
                        out.push(char::REPLACEMENT_CHARACTER);
                        continue;
                    };
                    at += 1;
                    let value = value << 4 | digit;
                    if digits < 3 {
                        self.state = Escape::Hex { digits: digits + 1, value };
                        continue;
                    }
                    self.state = Escape::Plain;
                    self.unit(value, out);
                }
            }
        }
        None
    }

    fn unit(&mut self, unit: u32, out: &mut String) {
        match unit {
            0xD800..0xDC00 => {
                self.finish(out);
                self.high = Some(unit);
            }
            0xDC00..0xE000 if self.high.is_some() => {
                let high = self.high.take().unwrap_or_default();
                let code = 0x10000 + ((high - 0xD800) << 10) + (unit - 0xDC00);
                out.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            _ => {
                self.finish(out);
                out.push(char::from_u32(unit).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
        }
    }

    /// 后面没有了，或者接着的不是低位代理。
    pub fn finish(&mut self, out: &mut String) {
        if self.high.take().is_some() {
            out.push(char::REPLACEMENT_CHARACTER);
        }
    }
}

/// 写字符串的内容，不带引号。
pub fn escape(out: &mut String, text: &str) {
    let mut from = 0;
    for (at, byte) in text.bytes().enumerate() {
        if byte >= b' ' && byte != b'"' && byte != b'\\' {
            continue;
        }
        out.push_str(&text[from..at]);
        from = at + 1;
        match byte {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            _ => write!(out, "\\u{byte:04x}").expect("写进字符串不会失败"),
        }
    }
    out.push_str(&text[from..]);
}

pub fn quote(out: &mut String, text: &str) {
    out.push('"');
    escape(out, text);
    out.push('"');
}

pub struct Object<'o> {
    pub out: &'o mut String,
    first: bool,
}

pub struct List<'o> {
    pub out: &'o mut String,
    first: bool,
}

pub fn object(out: &mut String, fill: impl FnOnce(&mut Object<'_>)) {
    out.push('{');
    fill(&mut Object { out, first: true });
    out.push('}');
}

pub fn list(out: &mut String, fill: impl FnOnce(&mut List<'_>)) {
    out.push('[');
    fill(&mut List { out, first: true });
    out.push(']');
}

impl Object<'_> {
    /// 写键和冒号，值由调用方接着写。
    pub fn key(&mut self, key: &str) -> &mut String {
        if !std::mem::replace(&mut self.first, false) {
            self.out.push(',');
        }
        quote(self.out, key);
        self.out.push(':');
        self.out
    }

    pub fn str(&mut self, key: &str, text: &str) {
        quote(self.key(key), text);
    }

    /// 内容已经转义过。
    pub fn escaped(&mut self, key: &str, text: &str) {
        let out = self.key(key);
        out.push('"');
        out.push_str(text);
        out.push('"');
    }

    pub fn raw(&mut self, key: &str, json: &str) {
        self.key(key).push_str(json);
    }

    /// 数字和布尔值。
    pub fn put(&mut self, key: &str, value: impl Display) {
        write!(self.key(key), "{value}").expect("写进字符串不会失败");
    }

    pub fn object(&mut self, key: &str, fill: impl FnOnce(&mut Object<'_>)) {
        object(self.key(key), fill);
    }

    pub fn list(&mut self, key: &str, fill: impl FnOnce(&mut List<'_>)) {
        list(self.key(key), fill);
    }
}

impl List<'_> {
    pub fn item(&mut self) -> &mut String {
        if !std::mem::replace(&mut self.first, false) {
            self.out.push(',');
        }
        self.out
    }

    pub fn object(&mut self, fill: impl FnOnce(&mut Object<'_>)) {
        object(self.item(), fill);
    }

    pub fn str(&mut self, text: &str) {
        quote(self.item(), text);
    }
}

/// 一个 SSE 事件。`name` 是空串时不写事件名，否则也写进 `type`。
pub fn sse(out: &mut String, name: &str, fill: impl FnOnce(&mut Object<'_>)) {
    if !name.is_empty() {
        out.push_str("event: ");
        out.push_str(name);
        out.push('\n');
    }
    out.push_str("data: ");
    object(out, |o| {
        if !name.is_empty() {
            o.str("type", name);
        }
        fill(o);
    });
    out.push_str("\n\n");
}
