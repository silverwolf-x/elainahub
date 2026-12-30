//! 在文字里找出密钥并遮住，转义过的写法也算。
//!
//! 上游回显密钥时常按 JSON 或网址的规矩转义：`+` 写成 `\u002b`，`/` 写成 `\/` 或 `%2F`。
//! 做法是把文字解开，记住每个字节来自原文哪里，在解开的文字里找，再换掉原文的那一段。
//! 解法有七种：JSON 一层或两层，网址一层，以及谁套着谁。更深的嵌套和 base64 认不出。
use std::ops::Range;

use memchr::{memchr, memchr2, memmem};

/// 短于它的密钥（本机服务常用 `none`、`ollama`）只在单独出现时才遮，否则普通的词会被挖空。
const SHORT: usize = 8;

/// 解开的字节在原文的起点。只记变化处：`(i, r)` 表示从第 i 个字节起依次对应原文的 r、r+1……，直到下一项。
/// 项数和转义数成正比，没有转义的长段只占一项。
struct Map(Vec<(usize, usize)>);

impl Map {
    /// O(log 项数)。
    fn get(&self, i: usize) -> usize {
        let (from, raw) = self.0[self.0.partition_point(|run| run.0 <= i) - 1];
        raw + (i - from)
    }

    fn push(&mut self, i: usize, raw: usize) {
        if self.0.last().is_none_or(|&(from, start)| start + (i - from) != raw) {
            self.0.push((i, raw));
        }
    }

    /// 接上 `from` 的 `part` 这一段，放在位置 `i`。
    fn extend(&mut self, i: usize, from: &Map, part: Range<usize>) {
        if part.is_empty() {
            return;
        }
        self.push(i, from.get(part.start));
        let next = from.0.partition_point(|run| run.0 <= part.start);
        for &(at, raw) in from.0[next..].iter().take_while(|run| run.0 < part.end) {
            self.push(i + (at - part.start), raw);
        }
    }
}

/// 解开的文字。位置 `text.len()` 对应原文的长度。
struct View {
    text: Vec<u8>,
    at: Map,
}

impl View {
    /// 解开一层。`step` 看着从 `mark` 开始的文字，把它代表的字节放进去，返回占了多少；0 表示不是转义，原样留下。
    /// 一处都没解开就返回 `None`。时间 O(文字长)。
    fn decode(&self, mark: u8, step: impl Fn(&[u8], &mut Vec<u8>) -> usize) -> Option<View> {
        let (text, end) = (&self.text, self.text.len());
        let mut next = memchr(mark, text)?;
        let mut out = View { text: Vec::with_capacity(end), at: Map(Vec::new()) };
        let (mut done, mut changed) = (0, false);
        while next < end {
            out.at.extend(out.text.len(), &self.at, done..next);
            out.text.extend_from_slice(&text[done..next]);
            let before = out.text.len();
            let used = step(&text[next..], &mut out.text);
            if used == 0 {
                out.text.push(mark);
            }
            // 一个转义解出的几个字节都算在它的开头。
            let start = self.at.get(next);
            (before..out.text.len()).for_each(|i| out.at.push(i, start));
            changed |= used > 0;
            done = next + used.max(1);
            next = memchr(mark, &text[done..]).map_or(end, |n| done + n);
        }
        out.at.extend(out.text.len(), &self.at, done..end + 1);
        out.text.extend_from_slice(&text[done..]);
        changed.then_some(out)
    }

    fn json(&self) -> Option<View> {
        self.decode(b'\\', |s, out| {
            let plain = match s.get(1).copied() {
                Some(b @ (b'"' | b'\\' | b'/')) => b,
                Some(b'b') => 8,
                Some(b'f') => 12,
                Some(b'n') => b'\n',
                Some(b'r') => b'\r',
                Some(b't') => b'\t',
                Some(b'u') => return unicode(s, out),
                _ => return 0,
            };
            out.push(plain);
            2
        })
    }

    fn percent(&self) -> Option<View> {
        self.decode(b'%', |s, out| match s.get(1..3).and_then(hex) {
            Some(byte) => {
                out.push(byte as u8);
                3
            }
            None => 0,
        })
    }
}

fn hex(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0, |n, d| Some(n << 4 | char::from(*d).to_digit(16)?))
}

/// `\u` 加四位十六进制，或者两个拼成的一个字。
fn unicode(s: &[u8], out: &mut Vec<u8>) -> usize {
    let unit = |at: usize| hex(s.get(at + 2..at + 6)?).filter(|_| s[at..].starts_with(b"\\u"));
    let Some(first) = unit(0) else { return 0 };
    let (code, used) = match unit(6) {
        Some(low @ 0xDC00..0xE000) if (0xD800..0xDC00).contains(&first) => {
            (0x10000 + ((first - 0xD800) << 10) + (low - 0xDC00), 12)
        }
        _ => (first, 6),
    };
    let Some(c) = char::from_u32(code) else { return 0 };
    out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    used
}

/// 逐个给出解开的样子，看完就扔。没有转义的文字一个都没有。
fn each_view(text: &str, mut look: impl FnMut(&View)) {
    if memchr2(b'\\', b'%', text.as_bytes()).is_none() {
        return;
    }
    let raw = View { text: text.into(), at: Map(vec![(0, 0)]) };
    let mut json = raw.json();
    for _ in 0..2 {
        let Some(view) = json else { break };
        look(&view);
        if let Some(inner) = view.percent() {
            look(&inner);
        }
        json = view.json();
    }
    let mut percent = raw.percent();
    for _ in 0..3 {
        let Some(view) = percent else { break };
        look(&view);
        percent = view.json();
    }
}

/// 原文或任何一种解开的样子对得上。
pub(super) fn any_view(text: &str, look: impl Fn(&[u8]) -> bool) -> bool {
    let mut found = look(text.as_bytes());
    if !found {
        each_view(text, |view| found = found || look(&view.text));
    }
    found
}

fn is_short(known: &str) -> bool {
    known.chars().count() < SHORT
}

/// 前后都不是字母和数字。中文算分隔，它常常紧挨着密钥。
fn is_alone(text: &[u8], at: &Range<usize>) -> bool {
    let part = |b: Option<&u8>| b.is_some_and(u8::is_ascii_alphanumeric);
    !part(at.start.checked_sub(1).and_then(|before| text.get(before))) && !part(text.get(at.end))
}

fn search(text: &[u8], known: &str, mut hit: impl FnMut(Range<usize>)) {
    if memmem::find(text, known.as_bytes()).is_none() {
        return;
    }
    let short = is_short(known);
    each_match(text, known.as_bytes(), |at| {
        if !short || is_alone(text, &at) {
            hit(at);
        }
    });
}

/// KMP：找出全部命中，包括自己和自己重叠的。
fn each_match(text: &[u8], word: &[u8], mut hit: impl FnMut(Range<usize>)) {
    if word.is_empty() || word.len() > text.len() {
        return;
    }
    // `back[i]`：word 的前 i + 1 个字节里，最长的既是前缀又是后缀的长度。
    let mut back = vec![0; word.len()];
    let mut len = 0;
    for i in 1..word.len() {
        while len > 0 && word[i] != word[len] {
            len = back[len - 1];
        }
        len += usize::from(word[i] == word[len]);
        back[i] = len;
    }
    let mut len = 0;
    for (at, byte) in text.iter().enumerate() {
        while len > 0 && *byte != word[len] {
            len = back[len - 1];
        }
        len += usize::from(*byte == word[len]);
        if len == word.len() {
            hit(at + 1 - len..at + 1);
            len = back[len - 1];
        }
    }
}

/// 每一处命中在原文里的位置，没有排序，可能重叠。
/// 时间 O(密钥数 × 文字长)，内容再重复也一样。没有转义的文字只看一遍，有转义的至多看八遍。
fn find<'a>(text: &str, known: impl Iterator<Item = &'a str> + Clone) -> Vec<Range<usize>> {
    let mut hits: Vec<Range<usize>> = Vec::new();
    let mut add = |hit: Range<usize>| match hits.last_mut() {
        Some(last) if last.end >= hit.start && last.start <= hit.start => last.end = last.end.max(hit.end),
        _ => hits.push(hit),
    };
    known.clone().for_each(|known| search(text.as_bytes(), known, &mut add));
    each_view(text, |view| {
        known.clone().for_each(|known| search(&view.text, known, |hit| add(view.at.get(hit.start)..view.at.get(hit.end))));
    });
    hits
}

/// 先找出全部命中，合并重叠的，再一次换成 `[redacted]`。逐个替换会漏：短的先换掉，长的就只剩半截认不出来。
fn mask<'a>(text: String, known: impl Iterator<Item = &'a str> + Clone) -> String {
    let mut hits = find(&text, known);
    if hits.is_empty() {
        return text;
    }
    hits.sort_by_key(|hit| hit.start);
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for hit in hits {
        if hit.start >= done {
            out.push_str(&text[done..hit.start]);
            if hit.start > done || done == 0 {
                out.push_str("[redacted]");
            }
        }
        done = done.max(hit.end);
    }
    out.push_str(&text[done..]);
    out
}

/// 管理接口里会转述外面文字的字段。短密钥只在这些里面遮，别的字段是名字、编号和固定的说法。
const PROSE: [&str; 10] =
    ["error", "last_error", "message", "detail", "reason", "why", "text", "notice", "notes", "body"];

/// 程序自己的固定说法，比如 `ready`，只有小写字母和下划线。界面要认它们，不能遮。
fn is_code(text: &str) -> bool {
    text.len() <= 24 && text.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

/// 要找的全部密钥。转发时每个头、管理接口的回答里上万段文字都要查，密钥有几百个，不能逐段逐个比：
/// 先看文字里有没有哪个密钥的头 8 个字节，没有就放过。密钥变了才重做一份。
#[derive(Default)]
pub(crate) struct Known {
    long: Vec<String>,
    short: Vec<String>,
    /// 长密钥的头 8 个字节，从小到大。
    heads: Vec<[u8; 8]>,
    /// 出现过的头 2 个字节，每种一位。绝大多数位置看这一位就放过。
    pairs: Vec<u64>,
}

impl Known {
    /// O(密钥数 × log 密钥数)。
    pub(crate) fn new<'a>(all: impl Iterator<Item = &'a String>) -> Known {
        let (short, long): (Vec<String>, Vec<String>) = all.cloned().partition(|known| is_short(known));
        let mut heads: Vec<[u8; 8]> = long.iter().filter_map(|known| known.as_bytes().first_chunk().copied()).collect();
        heads.sort_unstable();
        let mut pairs = vec![0; 1 << 10];
        for head in &heads {
            let (at, bit) = pair(head);
            pairs[at] |= bit;
        }
        Known { long, short, heads, pairs }
    }

    /// 可能在文字里的长密钥：全部，或者一个都没有。转义过的认不出开头，一律算可能。O(文字长)。
    fn near(&self, text: &[u8]) -> &[String] {
        let starts = |head: &[u8; 8]| {
            let (at, bit) = pair(head);
            self.pairs.get(at).is_some_and(|some| some & bit != 0) && self.heads.binary_search(head).is_ok()
        };
        let may = memchr2(b'\\', b'%', text).is_some() || text.windows(8).filter_map(|w| w.first_chunk()).any(starts);
        if may { &self.long } else { &[] }
    }

    pub(crate) fn appears(&self, text: &str) -> bool {
        !find(text, self.near(text.as_bytes()).iter().chain(&self.short).map(String::as_str)).is_empty()
    }

    /// 换成 `[redacted]`。`more` 是另外要遮的。
    pub(crate) fn mask(&self, text: String, more: &[String]) -> String {
        let long = self.near(text.as_bytes());
        mask(text, long.iter().chain(&self.short).chain(more).map(String::as_str))
    }

    /// 遮住管理接口的一个字段。
    pub(crate) fn mask_field(&self, field: &str, text: &mut String) {
        if is_code(text) {
            return;
        }
        let long = self.near(text.as_bytes());
        let short = if PROSE.contains(&field) { &self.short[..] } else { &[] };
        if !long.is_empty() || !short.is_empty() {
            *text = mask(std::mem::take(text), long.iter().chain(short).map(String::as_str));
        }
    }
}

/// 只找给出的这几个。
pub(crate) fn appears(text: &str, known: &[String]) -> bool {
    !find(text, known.iter().map(String::as_str)).is_empty()
}

/// 头 2 个字节在 `pairs` 的第几项、哪一位。
fn pair(head: &[u8; 8]) -> (usize, u64) {
    let pair = u16::from_le_bytes([head[0], head[1]]);
    (usize::from(pair >> 6), 1 << (pair & 63))
}
