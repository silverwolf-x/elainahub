//! 上游没有 `/responses/compact` 时，把旧写法的压缩请求改成新写法，再把回复变回去。
//! 只改必须改的字节：对话的前缀不变，上游的缓存才接得上。时间和额外内存都是 O(正文)。
use std::collections::BTreeMap;
use std::ops::Range;

use memchr::memchr;
use serde_json::value::RawValue;
use serde_json::{Value, json};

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

/// 一个输出条目目前收到的内容。
#[derive(Default)]
struct Item {
    done: Option<Vec<u8>>,
    added: Option<Vec<u8>>,
    /// 文字、拒绝、函数参数、自定义工具输入、推理摘要的增量。
    deltas: [String; 5],
}

const DELTAS: [&str; 5] = [
    "response.output_text.delta",
    "response.refusal.delta",
    "response.function_call_arguments.delta",
    "response.custom_tool_call_input.delta",
    "response.reasoning_summary_text.delta",
];

impl Item {
    /// 完成事件给了整个条目就用它；没给（回复在中途截住）就用增量拼出半截的。
    fn finish(self) -> Option<Vec<u8>> {
        if self.done.is_some() {
            return self.done;
        }
        let [text, refusal, arguments, input, summary] = self.deltas;
        let mut item: Value = match &self.added {
            Some(added) => serde_json::from_slice(added).ok()?,
            None if !text.is_empty() || !refusal.is_empty() => json!({"type": "message", "role": "assistant"}),
            None if !arguments.is_empty() => json!({"type": "function_call"}),
            None if !input.is_empty() => json!({"type": "custom_tool_call"}),
            None if !summary.is_empty() => json!({"type": "reasoning"}),
            None => return None,
        };
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(json!({"type": "output_text", "text": text, "annotations": []}));
        }
        if !refusal.is_empty() {
            content.push(json!({"type": "refusal", "refusal": refusal}));
        }
        let object = item.as_object_mut()?;
        if !content.is_empty() {
            object.insert("content".into(), content.into());
        }
        for (key, value) in [("arguments", arguments), ("input", input)] {
            if !value.is_empty() {
                object.insert(key.into(), value.into());
            }
        }
        if !summary.is_empty() {
            object.insert("summary".into(), json!([{"type": "summary_text", "text": summary}]));
        }
        object.insert("status".into(), "incomplete".into());
        serde_json::to_vec(&item).ok()
    }
}

/// Responses 的事件流拼回一段回复。有的后端最后的 `output` 是空的，按 `output_index` 用收到的条目补上。
/// 时间 O(回复 × log 条目数)，空间 O(回复)。
pub fn whole(text: &[u8]) -> Option<Vec<u8>> {
    let mut items_by: BTreeMap<u64, Item> = BTreeMap::new();
    let mut last = None;
    Frames::new(text.len()).feed(&[text, b"\n\n"].concat(), |event| {
        let kind = member(event.data, "type").and_then(|kind| serde_json::from_slice::<String>(kind).ok());
        let kind = kind.as_deref().unwrap_or_default();
        let index = member(event.data, "output_index").and_then(|at| serde_json::from_slice::<u64>(at).ok());
        // 不写序号的排在已有条目后面。
        let next = items_by.last_key_value().map_or(0, |(at, _)| at + 1);
        if kind == "response.output_item.done" {
            let item = member(event.data, "item").map(<[u8]>::to_vec);
            items_by.entry(index.unwrap_or(next)).or_default().done = item;
        } else if kind == "response.output_item.added" {
            let item = member(event.data, "item").map(<[u8]>::to_vec);
            items_by.entry(index.unwrap_or(next)).or_default().added = item;
        } else if let Some(at) = DELTAS.iter().position(|delta| *delta == kind) {
            let delta = member(event.data, "delta").and_then(|delta| serde_json::from_slice::<String>(delta).ok());
            if let Some(delta) = delta {
                items_by.entry(index.unwrap_or(next.saturating_sub(1))).or_default().deltas[at].push_str(&delta);
            }
        } else if let Some(response) = member(event.data, "response") {
            last = Some(response.to_vec());
        }
        true
    });
    let mut all: BTreeMap<String, Box<RawValue>> = serde_json::from_slice(&last?).ok()?;
    if all.get("output").is_none_or(|output| items(output.get().as_bytes()).is_empty()) {
        let done: Vec<Vec<u8>> = items_by.into_values().filter_map(Item::finish).collect();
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
        true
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
