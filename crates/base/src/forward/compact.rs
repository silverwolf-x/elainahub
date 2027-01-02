//! 上游没有 `/responses/compact` 时，把旧写法的压缩请求改成新写法，再把回复变回去。
//! 只改必须改的字节：对话的前缀不变，上游的缓存才接得上。时间和额外内存都是 O(正文)。
use std::collections::BTreeMap;
use std::ops::Range;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use graviola::aead::AesGcm;
use memchr::memchr;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::forward::scan::{items, member};
use crate::forward::tap::{Frames, compacted};
use crate::said::Said;
use crate::secrets::Secrets;

const TRIGGER: &str = r#"{"type":"compaction_trigger"}"#;
const CAPSULE_PREFIX: &str = "elaina-compact-v1:";
const CAPSULE_DOMAIN: &[u8] = b"elainahub.compaction.v1\0";
/// 信封密钥的派生域，和附加认证数据分开。
const KEY_DOMAIN: &[u8] = b"elainahub.compaction.key.v1\0";
const NONCE: usize = 12;
const TAG: usize = 16;
const MAX_SUMMARY: usize = 1024 * 1024;
const MAX_CAPSULE: usize = CAPSULE_PREFIX.len() + (MAX_SUMMARY + NONCE + TAG) * 4 / 3 + 3;
const SUMMARY_INSTRUCTION: &str = "You are performing a context checkpoint compaction. Summarize the conversation history in input so work can continue without losing context. Preserve user requirements and constraints, decisions, important facts, completed work, current state, pending tasks, errors, commands, file paths, and relevant tool results in chronological order. Do not call tools. Return only the summary text.";
const MAX_SUMMARY_REPLY: usize = 16 * MAX_SUMMARY;

fn invalid_capsule() -> Said {
    Said::new("attempt.compact_input")
}

fn binding(identity: &[u8]) -> Result<Vec<u8>, Said> {
    if identity.is_empty() {
        return Err(invalid_capsule());
    }
    let mut value = Vec::with_capacity(CAPSULE_DOMAIN.len() + identity.len());
    value.extend_from_slice(CAPSULE_DOMAIN);
    value.extend_from_slice(identity);
    Ok(value)
}

/// 嵌套派生：指纹只能算出 derive(客户端给的值) 的开头，外层输入是内层的秘密结果，客户端给不出。
fn capsule_key(identity: &[u8], secrets: &Secrets) -> [u8; 32] {
    secrets.derive(&secrets.derive(&[KEY_DOMAIN, identity].concat()))
}

/// 将摘要封成 ``encrypted_content`` 字段可携带的自包含值，绑定下游身份；时间和空间均为 O(摘要)。
pub fn seal(summary: &str, identity: &[u8], secrets: &Secrets) -> Result<String, Said> {
    if summary.is_empty() || summary.len() > MAX_SUMMARY {
        return Err(invalid_capsule());
    }
    let aad = binding(identity)?;
    let key = capsule_key(identity, secrets);
    let cipher = AesGcm::new(&key);
    let mut nonce = [0u8; NONCE];
    graviola::random::fill(&mut nonce).map_err(|_| Said::new("config.random"))?;
    let mut ciphertext = summary.as_bytes().to_vec();
    let mut tag = [0u8; TAG];
    cipher.encrypt(&nonce, &aad, &mut ciphertext, &mut tag);
    let mut raw = Vec::with_capacity(NONCE + ciphertext.len() + TAG);
    raw.extend_from_slice(&nonce);
    raw.extend_from_slice(&ciphertext);
    raw.extend_from_slice(&tag);
    Ok(format!("{CAPSULE_PREFIX}{}", URL_SAFE_NO_PAD.encode(raw)))
}

/// 只打开本网关写出且认证通过的摘要。其他来源返回 `None`，带本网关前缀但损坏时返回错误；时间和空间均为 O(值)。
pub fn open(value: &str, identity: &[u8], secrets: &Secrets) -> Result<Option<String>, Said> {
    let Some(encoded) = value.strip_prefix(CAPSULE_PREFIX) else { return Ok(None) };
    if value.len() > MAX_CAPSULE {
        return Err(invalid_capsule());
    }
    let mut raw = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid_capsule())?;
    if raw.len() < NONCE + TAG || raw.len() - NONCE - TAG > MAX_SUMMARY {
        return Err(invalid_capsule());
    }
    let aad = binding(identity)?;
    let key = capsule_key(identity, secrets);
    let cipher = AesGcm::new(&key);
    let mut nonce = [0u8; NONCE];
    nonce.copy_from_slice(&raw[..NONCE]);
    let ciphertext_len = raw.len() - NONCE - TAG;
    let (ciphertext, tag) = raw[NONCE..].split_at_mut(ciphertext_len);
    cipher.decrypt(&nonce, &aad, ciphertext, tag).map_err(|_| invalid_capsule())?;
    let summary = String::from_utf8(ciphertext.to_vec()).map_err(|_| invalid_capsule())?;
    if summary.is_empty() {
        return Err(invalid_capsule());
    }
    Ok(Some(summary))
}

/// 原位展开本网关自己的摘要项为普通用户历史；其他来源的项、顺序、角色边界和原有字节保持不动。时间和空间均为 O(正文)。
pub fn restore(body: &[u8], identity: &[u8], secrets: &Secrets) -> Result<Option<Vec<u8>>, Said> {
    let Some(input) = member(body, "input") else { return Ok(None) };
    if input.first() != Some(&b'[') {
        return Ok(None);
    }
    let input_at = input.as_ptr() as usize - body.as_ptr() as usize;
    let mut edits = Vec::new();
    for item in items(input) {
        if member(item, "type") != Some(br#""compaction""#) {
            continue;
        }
        let Some(raw) = member(item, "encrypted_content") else { continue };
        let Ok(value) = serde_json::from_slice::<String>(raw) else { continue };
        let Some(summary) = open(&value, identity, secrets)? else { continue };
        let message = serde_json::to_vec(&json!({
            "type": "message",
            "role": "user",
            "content": [{
                "type": "input_text",
                "text": format!("Context summary from earlier in this conversation:\n{summary}"),
            }],
        }))
        .map_err(|_| invalid_capsule())?;
        let start = input_at + (item.as_ptr() as usize - input.as_ptr() as usize);
        edits.push((start..start + item.len(), message));
    }
    if edits.is_empty() {
        return Ok(None);
    }
    debug_assert!(edits.windows(2).all(|pair| pair[0].0.end <= pair[1].0.start));
    let mut out = Vec::with_capacity(body.len() + edits.iter().map(|(_, value)| value.len()).sum::<usize>());
    let mut from = 0;
    for (range, value) in edits {
        out.extend_from_slice(&body[from..range.start]);
        out.extend_from_slice(&value);
        from = range.end;
    }
    out.extend_from_slice(&body[from..]);
    Ok(Some(out))
}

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

/// 把一次原生压缩请求改成无工具的普通 Responses 摘要请求，历史项除工具声明和触发项外保持原有顺序。
pub fn summary_request(body: &[u8], stream: bool) -> Option<Vec<u8>> {
    let mut body: Value = serde_json::from_slice(body).ok()?;
    let object = body.as_object_mut()?;
    match object.get_mut("input")? {
        Value::Array(items) => {
            items.retain(|item| {
                let kind = item.get("type").and_then(Value::as_str);
                !matches!(
                    kind,
                    Some("compaction_trigger" | "additional_tools" | "tool_search_call" | "tool_search_output" | "namespace")
                )
            });
            if items.is_empty() {
                return None;
            }
        }
        Value::String(text) if !text.trim().is_empty() => {}
        _ => return None,
    }
    for key in [
        "tools",
        "tool_choice",
        "parallel_tool_calls",
        "max_tool_calls",
        "context_management",
        "compaction",
        "compaction_trigger",
        "background",
    ] {
        object.remove(key);
    }
    let instructions = match object.remove("instructions") {
        None | Some(Value::Null) => SUMMARY_INSTRUCTION.to_owned(),
        Some(Value::String(text)) if text.trim().is_empty() => SUMMARY_INSTRUCTION.to_owned(),
        Some(Value::String(text)) => format!("{text}\n\n{SUMMARY_INSTRUCTION}"),
        Some(_) => return None,
    };
    object.insert("instructions".into(), Value::String(instructions));
    object.insert("stream".into(), Value::Bool(stream));
    object.insert("store".into(), Value::Bool(false));
    serde_json::to_vec(&body).ok()
}

struct Completed {
    id: String,
    created_at: Option<Value>,
    model: Option<String>,
    usage: Option<Value>,
    summary: String,
}

fn failed_summary() -> Said {
    Said::new("attempt.not_compacted")
}

fn invalid_summary() -> Said {
    Said::new("attempt.invalid_terminal")
}

fn append_summary(summary: &mut String, text: &str) -> Result<(), Said> {
    if summary.len().saturating_add(text.len()) > MAX_SUMMARY {
        return Err(failed_summary());
    }
    summary.push_str(text);
    Ok(())
}

fn completed(response: &Value) -> Result<Completed, Said> {
    if response.get("status").and_then(Value::as_str) != Some("completed")
        || response.get("error").is_some_and(|error| !error.is_null())
        || response.get("incomplete_details").is_some_and(|details| !details.is_null())
    {
        return Err(failed_summary());
    }
    let id = response
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 1024)
        .ok_or_else(invalid_summary)?
        .to_owned();
    let created_at = match response.get("created_at") {
        None => None,
        Some(value) if value.is_u64() => Some(value.clone()),
        Some(_) => return Err(invalid_summary()),
    };
    let model = match response.get("model") {
        None => None,
        Some(Value::String(model)) if !model.is_empty() && model.len() <= 1024 => Some(model.clone()),
        Some(_) => return Err(invalid_summary()),
    };
    let usage = match response.get("usage") {
        None => None,
        Some(Value::Object(_)) | Some(Value::Null) => response.get("usage").cloned(),
        Some(_) => return Err(invalid_summary()),
    };
    let mut summary = String::new();
    for item in response.get("output").and_then(Value::as_array).ok_or_else(failed_summary)? {
        match item.get("type").and_then(Value::as_str) {
            Some("reasoning") => {}
            Some("message") if item.get("role").and_then(Value::as_str) == Some("assistant") => {
                let content = item.get("content").ok_or_else(failed_summary)?;
                match content {
                    Value::String(text) => append_summary(&mut summary, text)?,
                    Value::Array(parts) => {
                        for part in parts {
                            if part.get("type").and_then(Value::as_str) != Some("output_text") {
                                return Err(failed_summary());
                            }
                            let text = part.get("text").and_then(Value::as_str).ok_or_else(failed_summary)?;
                            append_summary(&mut summary, text)?;
                        }
                    }
                    _ => return Err(failed_summary()),
                }
            }
            _ => return Err(failed_summary()),
        }
    }
    if summary.trim().is_empty() {
        return Err(failed_summary());
    }
    Ok(Completed { id, created_at, model, usage, summary })
}

fn summary(reply: &[u8]) -> Result<Completed, Said> {
    if reply.len() > MAX_SUMMARY_REPLY {
        return Err(invalid_summary());
    }
    let body = reply.strip_prefix(b"\xef\xbb\xbf").unwrap_or(reply).trim_ascii_start();
    if body.first() == Some(&b'{') {
        let value: Value = serde_json::from_slice(body).map_err(|_| invalid_summary())?;
        return completed(value.get("response").unwrap_or(&value));
    }
    let mut frames = Frames::new(body.len().max(1));
    let mut response = None;
    let mut terminal_seen = false;
    let mut failed = false;
    let mut error = None;
    let mut inspect = |event: &crate::forward::tap::Event<'_>| {
        if error.is_some() {
            return false;
        }
        let result: Result<(), Said> = (|| {
            if !event.cut.is_empty() {
                return Err(invalid_summary());
            }
            let value: Value = serde_json::from_slice(event.data).map_err(|_| invalid_summary())?;
            let kind = value.get("type").and_then(Value::as_str).ok_or_else(invalid_summary)?;
            if !event.name.is_empty() && event.name != kind.as_bytes() {
                return Err(invalid_summary());
            }
            if terminal_seen {
                return Err(invalid_summary());
            }
            if !matches!(
                kind,
                "response.completed"
                    | "response.incomplete"
                    | "response.failed"
                    | "response.cancelled"
                    | "response.canceled"
                    | "error"
            ) {
                return Ok(());
            }
            terminal_seen = true;
            if kind != "response.completed" {
                failed = true;
                return Ok(());
            }
            response = Some(value.get("response").ok_or_else(invalid_summary)?.clone());
            Ok(())
        })();
        if let Err(message) = result {
            error = Some(message);
            return false;
        }
        true
    };
    let _ = frames.feed(body, &mut inspect);
    let _ = frames.feed(b"\n\n", &mut inspect);
    drop(inspect);
    if let Some(error) = error {
        return Err(error);
    }
    if failed {
        return Err(failed_summary());
    }
    if !terminal_seen {
        return Err(invalid_summary());
    }
    completed(response.as_ref().ok_or_else(failed_summary)?)
}

fn response(done: &Completed, status: &str, output: Vec<Value>, with_usage: bool) -> Value {
    let mut response = serde_json::Map::new();
    response.insert("id".into(), done.id.clone().into());
    response.insert("object".into(), "response".into());
    response.insert("status".into(), status.into());
    response.insert("output".into(), output.into());
    if let Some(created_at) = &done.created_at {
        response.insert("created_at".into(), created_at.clone());
    }
    if let Some(model) = &done.model {
        response.insert("model".into(), model.clone().into());
    }
    if with_usage && let Some(usage) = &done.usage {
        response.insert("usage".into(), usage.clone());
    }
    Value::Object(response)
}

fn sealed_item(done: &Completed, identity: &[u8], secrets: &Secrets) -> Result<Value, Said> {
    Ok(json!({"type": "compaction", "encrypted_content": seal(&done.summary, identity, secrets)?}))
}

fn event(out: &mut Vec<u8>, name: &str, sequence: u64, value: Value) -> Result<(), Said> {
    let object = value.as_object().ok_or_else(invalid_summary)?;
    if object.get("type").and_then(Value::as_str) != Some(name) {
        return Err(invalid_summary());
    }
    let mut value = value;
    value.as_object_mut().ok_or_else(invalid_summary)?.insert("sequence_number".into(), sequence.into());
    let data = serde_json::to_vec(&value).map_err(|_| invalid_summary())?;
    out.extend_from_slice(b"event: ");
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b"\ndata: ");
    out.extend_from_slice(&data);
    out.extend_from_slice(b"\n\n");
    Ok(())
}

/// 把常规摘要回复封成旧 /responses/compact 的整包结构，成功时输出只有一个 compaction 条目。
pub fn summary_body(reply: &[u8], identity: &[u8], secrets: &Secrets) -> Result<Vec<u8>, Said> {
    let done = summary(reply)?;
    let item = sealed_item(&done, identity, secrets)?;
    let mut body = serde_json::Map::new();
    body.insert("object".into(), "response.compaction".into());
    body.insert("id".into(), done.id.clone().into());
    if let Some(created_at) = &done.created_at {
        body.insert("created_at".into(), created_at.clone());
    }
    if let Some(usage) = &done.usage {
        body.insert("usage".into(), usage.clone());
    }
    body.insert("output".into(), json!([item]));
    serde_json::to_vec(&Value::Object(body)).map_err(|_| invalid_summary())
}

/// 把常规摘要回复封成普通 /responses 的 completed 整包，供 V2 非流式入口原样返回。
pub fn summary_response(reply: &[u8], identity: &[u8], secrets: &Secrets) -> Result<Vec<u8>, Said> {
    let done = summary(reply)?;
    let item = sealed_item(&done, identity, secrets)?;
    serde_json::to_vec(&response(&done, "completed", vec![item], true)).map_err(|_| invalid_summary())
}

/// 把常规摘要回复封成新远程压缩的 SSE：created、in_progress、added、done、completed，且只有一个输出项。
pub fn summary_stream(reply: &[u8], identity: &[u8], secrets: &Secrets) -> Result<Vec<u8>, Said> {
    let done = summary(reply)?;
    let added = json!({"type": "compaction"});
    let finalized = sealed_item(&done, identity, secrets)?;
    let mut out = Vec::new();
    event(
        &mut out,
        "response.created",
        0,
        json!({"type": "response.created", "response": response(&done, "in_progress", Vec::new(), false)}),
    )?;
    event(
        &mut out,
        "response.in_progress",
        1,
        json!({"type": "response.in_progress", "response": response(&done, "in_progress", Vec::new(), false)}),
    )?;
    event(
        &mut out,
        "response.output_item.added",
        2,
        json!({"type": "response.output_item.added", "output_index": 0, "item": added}),
    )?;
    event(
        &mut out,
        "response.output_item.done",
        3,
        json!({"type": "response.output_item.done", "output_index": 0, "item": finalized.clone()}),
    )?;
    event(
        &mut out,
        "response.completed",
        4,
        json!({"type": "response.completed", "response": response(&done, "completed", vec![finalized], true)}),
    )?;
    Ok(out)
}
