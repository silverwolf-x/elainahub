//! 借用输入的 JSON 树，和直接往字符串里写的小工具。
//!
//! 不用 `serde_json::Value`：它给每个键和字符串都分配内存，还会重排键，让工具说明的缓存前缀失效。
//! 这里每个节点都留着原文，工具的 schema 和参数原样搬过去。校验 UTF-8 后，语法检查和建树合为一次；
//! 没有转义的字符串不复制，有转义的复制一遍。
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::{Display, Write};

use memchr::memchr2;
use serde_json::value::RawValue;

/// 根深度是 0。深度 128 仍可放空容器，不能再有子值。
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
pub struct Fields<'a>(pub Vec<(Cow<'a, str>, Node<'a>)>, Option<Box<HashMap<Cow<'a, str>, usize>>>);

impl<'a> Fields<'a> {
    fn position(&self, key: &str) -> Option<usize> {
        match &self.1 {
            Some(index) => index.get(key).copied(),
            None => self.0.iter().position(|(k, _)| k == key),
        }
    }

    /// 小对象直接比键，大对象建索引。重复键取最后的值，其他键不换位置。
    pub fn insert(&mut self, key: Cow<'a, str>, value: Node<'a>) {
        if let Some(at) = self.position(&key) {
            self.0[at].1 = value;
            return;
        }
        if self.0.len() == 8 {
            let mut index = HashMap::with_capacity(16);
            index.extend(self.0.iter().enumerate().map(|(i, (k, _))| (k.clone(), i)));
            self.1 = Some(Box::new(index));
        }
        if let Some(index) = &mut self.1 {
            index.insert(key.clone(), self.0.len());
        }
        self.0.push((key, value));
    }

    pub fn remaining(self) -> impl Iterator<Item = (Cow<'a, str>, Node<'a>)> {
        self.0.into_iter().filter(|(_, v)| !v.raw.is_empty() || !matches!(v.kind, Kind::Null))
    }

    /// 拿走一个键。值是 null 时当作没有。
    pub fn take(&mut self, key: &str) -> Option<Node<'a>> {
        let at = self.position(key)?;
        let value = std::mem::replace(&mut self.0[at].1, Node { raw: "", kind: Kind::Null });
        (!matches!(value.kind, Kind::Null)).then_some(value)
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
        for key in keys {
            drop(self.take(key));
        }
    }
}

impl<'a> Node<'a> {
    pub fn get(&self, key: &str) -> Option<&Node<'a>> {
        let Kind::Object(fields) = &self.kind else { return None };
        let value = &fields.0[fields.position(key)?].1;
        (!matches!(value.kind, Kind::Null)).then_some(value)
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

/// 含字段索引，平均时间和空间 O(输入字节数)。
pub fn parse(text: &[u8]) -> Result<Node<'_>, String> {
    std::str::from_utf8(text).ok().and_then(Parser::whole).ok_or_else(|| wrong(text))
}

/// 读不下去的原因。只有读坏了才走到这里，再读一遍，位置和说法由 serde_json 给。
fn wrong(text: &[u8]) -> String {
    match serde_json::from_slice::<&RawValue>(text) {
        Err(e) => elaina_plugin::said!("bad_json", detail = e.to_string()).to_string(),
        Ok(_) => elaina_plugin::said!("too_deep", max = MAX_DEPTH).to_string(),
    }
}

/// 每个方法返回 `None` 都表示不是合法的 JSON，或者太深。
struct Parser<'a> {
    text: &'a str,
    at: usize,
    // 工具历史中相邻条目通常同形。按同层上一次的宽度预留，限制异形数据的浪费。
    objects: [u8; MAX_DEPTH + 1],
    arrays: [u8; MAX_DEPTH + 1],
}

impl<'a> Parser<'a> {
    fn whole(text: &'a str) -> Option<Node<'a>> {
        let mut parser = Parser { text, at: 0, objects: [0; MAX_DEPTH + 1], arrays: [0; MAX_DEPTH + 1] };
        let node = parser.value(0)?;
        parser.space();
        (parser.at == text.len()).then_some(node)
    }

    fn peek(&self) -> u8 {
        self.text.as_bytes().get(self.at).copied().unwrap_or_default()
    }

    fn space(&mut self) -> u8 {
        while matches!(self.peek(), b' ' | b'\n' | b'\r' | b'\t') {
            self.at += 1;
        }
        self.peek()
    }

    fn value(&mut self, depth: usize) -> Option<Node<'a>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let first = self.space();
        let start = self.at;
        let kind = match first {
            b'{' => {
                let mut more = self.opened(b'}');
                let mut fields = Fields::default();
                if more {
                    fields.0.reserve_exact(self.objects[depth] as usize);
                }
                while more {
                    self.space();
                    let key = self.string()?;
                    if self.space() != b':' {
                        return None;
                    }
                    self.at += 1;
                    fields.insert(key, self.value(depth + 1)?);
                    more = self.more(b'}')?;
                }
                self.objects[depth] = fields.0.len().min(16) as u8;
                Kind::Object(fields)
            }
            b'[' => {
                let mut more = self.opened(b']');
                let mut items = Vec::with_capacity(if more { self.arrays[depth] as usize } else { 0 });
                while more {
                    items.push(self.value(depth + 1)?);
                    more = self.more(b']')?;
                }
                self.arrays[depth] = items.len().min(16) as u8;
                Kind::List(items)
            }
            b'"' => Kind::Text(self.string()?),
            b't' => self.word("true", Kind::Bool(true))?,
            b'f' => self.word("false", Kind::Bool(false))?,
            b'n' => self.word("null", Kind::Null)?,
            _ => self.number()?,
        };
        Some(Node { raw: &self.text[start..self.at], kind })
    }

    /// 越过开头的括号，返回里面有没有东西。空的连收尾的括号一起越过。
    fn opened(&mut self, close: u8) -> bool {
        self.at += 1;
        let empty = self.space() == close;
        self.at += usize::from(empty);
        !empty
    }

    /// 一项读完，后面还有没有。
    fn more(&mut self, close: u8) -> Option<bool> {
        let next = self.space();
        self.at += 1;
        (next == b',' || next == close).then_some(next == b',')
    }

    fn word(&mut self, word: &str, kind: Kind<'a>) -> Option<Kind<'a>> {
        self.text[self.at..].starts_with(word).then(|| {
            self.at += word.len();
            kind
        })
    }

    fn number(&mut self) -> Option<Kind<'a>> {
        if self.peek() == b'-' {
            self.at += 1;
        }
        // 0 后面不能再接数字。
        if self.peek() == b'0' { self.at += 1 } else { self.digits()? }
        if self.peek() == b'.' {
            self.at += 1;
            self.digits()?;
        }
        if matches!(self.peek(), b'e' | b'E') {
            self.at += 1;
            if matches!(self.peek(), b'+' | b'-') {
                self.at += 1;
            }
            self.digits()?;
        }
        Some(Kind::Number)
    }

    /// 至少一位数字。
    fn digits(&mut self) -> Option<()> {
        let from = self.at;
        while self.peek().is_ascii_digit() {
            self.at += 1;
        }
        (self.at > from).then_some(())
    }

    /// 没有转义直接借用，遇到第一个反斜杠才分配。额外空间只存解码结果。
    fn string(&mut self) -> Option<Cow<'a, str>> {
        if self.peek() != b'"' {
            return None;
        }
        let (text, bytes) = (self.text, self.text.as_bytes());
        let start = self.at + 1;
        let mut end = start + plain(&bytes[start..]);
        if bytes.get(end)? == &b'"' {
            self.at = end + 1;
            return Some(text[start..end].into());
        }
        let mut out = String::with_capacity(end - start + 16);
        let mut unescape = Unescape::default();
        out.push_str(&text[start..end]);
        while bytes.get(end)? == &b'\\' {
            let code = *bytes.get(end + 1)?;
            if code == b'u' {
                let mut unit = 0;
                for &byte in bytes.get(end + 2..end + 6)? {
                    unit = unit * 16 + char::from(byte).to_digit(16)?;
                }
                unescape.unit(unit, &mut out);
                end += 6;
            } else {
                unescape.finish(&mut out);
                out.push(simple(code)?);
                end += 2;
            }
            let from = end;
            end += plain(&bytes[from..]);
            unescape.plain(&text[from..end], &mut out);
        }
        if bytes[end] != b'"' {
            return None;
        }
        self.at = end + 1;
        unescape.finish(&mut out);
        Some(out.into())
    }
}

/// 开头有多少字节在 JSON 字符串里不用转义：不是引号、反斜杠和控制字符。
/// 前 64 字节每次看 8 个，之后每次看 64 个。
fn plain(bytes: &[u8]) -> usize {
    const ONES: u64 = u64::MAX / 0xff;
    let special = |b: u8| b < b' ' || b == b'"' || b == b'\\';
    let mut at = 0;
    while let Some(eight) = bytes[at..].first_chunk::<8>() {
        // 字节是 0 时减一会借位，最高位变成 1。借位只影响更高的字节，所以最低的那个准。
        let word = u64::from_le_bytes(*eight);
        let zero = |x: u64| x.wrapping_sub(ONES) & !x;
        let control = word.wrapping_sub(ONES * 0x20) & !word;
        let quote = zero(word ^ (ONES * u64::from(b'"')));
        let slash = zero(word ^ (ONES * u64::from(b'\\')));
        let found = (control | quote | slash) & (ONES << 7);
        if found != 0 {
            return at + found.trailing_zeros() as usize / 8;
        }
        at += 8;
        if at == 64 {
            let blocks = bytes[at..].chunks_exact(64);
            at += 64 * blocks.take_while(|b| b.iter().fold(0, |all, b| all | u8::from(special(*b))) == 0).count();
        }
    }
    at + bytes[at..].iter().take_while(|b| !special(**b)).count()
}

/// 反斜杠后面一个字母的转义。`\u` 和不合法的返回 `None`。
fn simple(code: u8) -> Option<char> {
    Some(match code {
        b'n' => '\n',
        b't' => '\t',
        b'r' => '\r',
        b'b' => '\u{8}',
        b'f' => '\u{c}',
        b'"' | b'\\' | b'/' => code.into(),
        _ => return None,
    })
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
                    self.plain(&text[at..end], out);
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
                    if bytes[at] == b'u' {
                        self.state = Escape::Hex { digits: 0, value: 0 };
                        at += 1;
                        continue;
                    }
                    let Some(plain) = simple(bytes[at]) else {
                        // 不合法的转义，照原样留下。
                        self.finish(out);
                        out.push('\\');
                        continue;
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

    /// 没有转义的一段。
    fn plain(&mut self, text: &str, out: &mut String) {
        if !text.is_empty() {
            self.finish(out);
            out.push_str(text);
        }
    }

    /// 一个 `\uXXXX`。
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
    let mut rest = text;
    loop {
        let (clean, after) = rest.split_at(plain(rest.as_bytes()));
        out.push_str(clean);
        let Some(&byte) = after.as_bytes().first() else { return };
        match byte {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            _ => write!(out, "\\u{byte:04x}").expect("写进字符串不会失败"),
        }
        rest = &after[1..];
    }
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
