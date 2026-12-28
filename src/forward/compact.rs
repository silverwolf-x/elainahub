//! 上游没有 `/responses/compact` 时，把旧写法的压缩请求改成新写法，再把回复变回去。
//! 只改必须改的字节：对话的前缀不变，上游的缓存才接得上。时间和额外内存都是 O(正文)。
use std::collections::BTreeMap;
use std::ops::Range;

use memchr::memchr;
use serde_json::value::RawValue;

use crate::forward::scan::{items, member};
use crate::forward::tap::{Frames, compacted};

const TRIGGER: &str = r#"{"type":"compaction_trigger"}"#;

/// 旧写法的正文改成新写法。`official` 是用登录账号发：那边只收不存的请求。`input` 不对返回 `None`。
pub fn request(body: &[u8], official: bool) -> Option<Vec<u8>> {
    let open = memchr(b'{', body)? + 1;
    let at = |part: &[u8]| part.as_ptr() as usize - body.as_ptr() as usize;
    let mut edits: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
    for (key, value) in &[("stream", "true"), ("store", "false")][..1 + usize::from(official)] {
        edits.push(match member(body, key) {
            Some(old) => (at(old)..at(old) + old.len(), value.as_bytes().to_vec()),
            None => (open..open, format!("\"{key}\":{value},").into_bytes()),
        });
    }
    let input = member(body, "input")?;
    let (start, end) = (at(input), at(input) + input.len());
    match *input.first()? {
        b'[' => {
            let comma = if items(input).is_empty() { "" } else { "," };
            edits.push((end - 1..end, format!("{comma}{TRIGGER}]").into_bytes()));
        }
        b'"' => {
            edits.push((start..start, br#"[{"type":"message","role":"user","content":"#.to_vec()));
            edits.push((end..end, format!("}},{TRIGGER}]").into_bytes()));
        }
        _ => return None,
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = Vec::with_capacity(body.len() + 128);
    let mut from = 0;
    for (range, bytes) in edits {
        out.extend_from_slice(&body[from..range.start]);
        out.extend_from_slice(&bytes);
        from = range.end;
    }
    out.extend_from_slice(&body[from..]);
    Some(out)
}

/// Responses 的事件流拼回一段回复。有的后端最后的 `output` 是空的，用逐条完成事件补上。O(回复)。
pub fn whole(text: &[u8]) -> Option<Vec<u8>> {
    let mut done: Vec<Vec<u8>> = Vec::new();
    let mut last = None;
    Frames::new(text.len()).feed(&[text, b"\n\n"].concat(), |event| {
        if member(event.data, "type").is_some_and(|kind| kind == b"\"response.output_item.done\"") {
            done.extend(member(event.data, "item").map(<[u8]>::to_vec));
        } else if let Some(response) = member(event.data, "response") {
            last = Some(response.to_vec());
        }
    });
    let mut all: BTreeMap<String, Box<RawValue>> = serde_json::from_slice(&last?).ok()?;
    if all.get("output").is_none_or(|output| items(output.get().as_bytes()).is_empty()) {
        let output = [&b"["[..], &done.join(&b","[..]), b"]"].concat();
        all.insert("output".into(), serde_json::from_slice(&output).ok()?);
    }
    serde_json::to_vec(&all).ok()
}

/// 新写法的回复（事件流或 JSON）变成旧写法的：用户说过的话加上压缩条目。没有压缩条目返回 `None`。
pub fn reply(text: &[u8], original: &[u8]) -> Option<Vec<u8>> {
    let mut sealed: Vec<Vec<u8>> = Vec::new();
    let mut last = text.to_vec();
    // JSON 里没有 data 行，一个事件也读不出来。
    Frames::new(text.len()).feed(&[text, b"\n\n"].concat(), |event| {
        if member(event.data, "type").is_some_and(|kind| kind == b"\"response.output_item.done\"") {
            sealed.extend(member(event.data, "item").filter(|item| compacted(item)).map(<[u8]>::to_vec));
        } else if member(event.data, "response").is_some() {
            last = event.data.to_vec();
        }
    });
    let response = member(&last, "response").unwrap_or(&last);
    if sealed.is_empty() {
        // 有的只在最后给出全部内容。
        let output = items(member(response, "output")?);
        sealed.extend(output.into_iter().filter(|item| compacted(item)).map(<[u8]>::to_vec));
    }
    if sealed.is_empty() {
        return None;
    }
    let mut output = items(member(original, "input")?);
    output.retain(|item| member(item, "role").is_some_and(|role| role == b"\"user\""));
    output.extend(sealed.iter().map(Vec::as_slice));
    let mut out = br#"{"object":"response.compaction""#.to_vec();
    for key in ["id", "created_at", "usage"] {
        if let Some(value) = member(response, key) {
            out.extend_from_slice(format!(",\"{key}\":").as_bytes());
            out.extend_from_slice(value);
        }
    }
    out.extend_from_slice(b",\"output\":[");
    out.extend_from_slice(&output.join(&b","[..]));
    out.extend_from_slice(b"]}");
    Some(out)
}
