//! Vercel AI SDK UI Message Stream v1。
use serde_json::{Value, json};

use crate::flow::{Cite, Ids, Writer, data_url};
use crate::ir::{Losses, Stop, Usage};
use crate::names::Name;

pub const CLIENT: u8 = 4;

fn bad(key: &str) -> String {
    elaina_plugin::said!("aisdk_field", field = key).to_string()
}

pub fn request(bytes: &[u8], model: &str, losses: &mut Losses) -> Result<Vec<u8>, String> {
    let mut body: Value = serde_json::from_slice(bytes).map_err(|_| bad("JSON"))?;
    let body = body.as_object_mut().ok_or_else(|| bad("JSON"))?;
    if body.get("n").is_some_and(|n| n.as_u64() != Some(1)) {
        return Err(bad("n"));
    }
    let messages = body.remove("messages").ok_or_else(|| bad("messages"))?;
    let messages = messages.as_array().filter(|list| !list.is_empty()).ok_or_else(|| bad("messages"))?;
    let mut chat = Vec::new();
    for message in messages {
        let role = string(message, "role")?;
        let Some(parts) = message.get("parts") else {
            if matches!(role, "user" | "system" | "developer" | "assistant" | "tool") && message.get("content").is_some() {
                chat.push(message.clone());
                continue;
            }
            return Err(bad("messages[].parts"));
        };
        if !matches!(role, "user" | "system" | "assistant") {
            return Err(bad("messages[].role"));
        }
        let mut step = Step::default();
        for part in parts.as_array().ok_or_else(|| bad("messages[].parts"))? {
            match string(part, "type")? {
                "text" => step.content.push(json!({ "type": "text", "text": string(part, "text")? })),
                "reasoning" if role == "assistant" => step.reasoning.push_str(string(part, "text")?),
                "file" if role == "user" => step.content.push(file(part)?),
                "step-start" if role == "assistant" => step.send(role, &mut chat),
                kind if role == "assistant" && (kind == "dynamic-tool" || kind.starts_with("tool-")) => step.tool(kind, part)?,
                "source-url" => losses.add("messages[].parts[].source-url"),
                "source-document" => losses.add("messages[].parts[].source-document"),
                kind if kind.starts_with("data-") => losses.add("messages[].parts[].data-*"),
                kind => return Err(bad(kind)),
            }
        }
        step.send(role, &mut chat);
    }
    if chat.is_empty() {
        return Err(bad("messages"));
    }
    body.retain(|key, _| !key.eq_ignore_ascii_case("model") && !matches!(key.as_str(), "id" | "trigger" | "messageId"));
    body.insert("model".into(), model.into());
    body.insert("messages".into(), Value::Array(chat));
    body.insert("stream".into(), true.into());
    let options = body.entry("stream_options").or_insert_with(|| json!({}));
    if options.is_null() {
        *options = json!({});
    }
    options.as_object_mut().ok_or_else(|| bad("stream_options"))?.insert("include_usage".into(), true.into());
    serde_json::to_vec(body).map_err(|error| error.to_string())
}

fn string<'a>(part: &'a Value, key: &str) -> Result<&'a str, String> {
    part.get(key).and_then(Value::as_str).ok_or_else(|| bad(key))
}

fn file(part: &Value) -> Result<Value, String> {
    let url = string(part, "url")?;
    let mime = string(part, "mediaType")?;
    if mime.starts_with("image/") {
        return Ok(json!({ "type": "image_url", "image_url": { "url": url } }));
    }
    if !url.starts_with("data:") {
        return Err(bad("file.url"));
    }
    let filename = part.get("filename").and_then(Value::as_str).unwrap_or("attachment");
    Ok(json!({ "type": "file", "file": { "file_data": url, "filename": filename } }))
}

#[derive(Default)]
struct Step {
    content: Vec<Value>,
    reasoning: String,
    calls: Vec<Value>,
    results: Vec<Value>,
}

impl Step {
    fn tool(&mut self, kind: &str, part: &Value) -> Result<(), String> {
        let id = string(part, "toolCallId")?;
        let name = match kind.strip_prefix("tool-") {
            Some(name) => name,
            None => string(part, "toolName")?,
        };
        if id.is_empty() || name.is_empty() {
            return Err(bad("toolCallId or toolName"));
        }
        let input = part.get("input").ok_or_else(|| bad("tool.input"))?;
        let content = match string(part, "state")? {
            "output-available" => part.get("output").ok_or_else(|| bad("tool.output"))?.to_string(),
            "output-error" => string(part, "errorText")?.to_owned(),
            "output-denied" => "The tool call was denied".to_owned(),
            _ => return Err(bad("tool.state")),
        };
        self.calls.push(json!({ "id": id, "type": "function",
            "function": { "name": name, "arguments": input.to_string() } }));
        self.results.push(json!({ "role": "tool", "tool_call_id": id, "content": content }));
        Ok(())
    }

    fn send(&mut self, role: &str, out: &mut Vec<Value>) {
        if self.content.is_empty() && self.reasoning.is_empty() && self.calls.is_empty() {
            return;
        }
        let mut message = json!({ "role": role, "content": std::mem::take(&mut self.content) });
        if !self.reasoning.is_empty() {
            message["reasoning_content"] = std::mem::take(&mut self.reasoning).into();
        }
        if !self.calls.is_empty() {
            message["tool_calls"] = std::mem::take(&mut self.calls).into();
        }
        out.push(message);
        out.append(&mut self.results);
    }
}

fn event(out: &mut String, value: Value) {
    use std::fmt::Write;
    writeln!(out, "data: {value}\n").expect("formatting JSON into a String cannot fail");
}

pub struct Client {
    ids: Ids,
    text: Option<String>,
    reasoning: Option<String>,
    tool: Option<Tool>,
}

struct Tool {
    id: String,
    name: String,
    args: String,
}

impl Client {
    pub fn new(ids: Ids) -> Self {
        Self { ids, text: None, reasoning: None, tool: None }
    }
}

impl Writer for Client {
    fn start(&mut self, id: &str, _: &str, out: &mut String) {
        event(out, json!({ "type": "start", "messageId": self.ids.or_new(id, "msg_") }));
        event(out, json!({ "type": "start-step" }));
    }

    fn text(&mut self, delta: &str, out: &mut String) {
        self.seal(None, out);
        let id = self.text.get_or_insert_with(|| {
            let id = self.ids.next("text_");
            event(out, json!({ "type": "text-start", "id": id }));
            id
        });
        event(out, json!({ "type": "text-delta", "id": id, "delta": delta }));
    }

    fn text_boundary(&mut self, out: &mut String) {
        if let Some(id) = self.text.take() {
            event(out, json!({ "type": "text-end", "id": id }));
        }
    }

    fn thinking(&mut self, delta: &str, out: &mut String) {
        self.text_boundary(out);
        let id = self.reasoning.get_or_insert_with(|| {
            let id = self.ids.next("reasoning_");
            event(out, json!({ "type": "reasoning-start", "id": id }));
            id
        });
        event(out, json!({ "type": "reasoning-delta", "id": id, "delta": delta }));
    }

    fn seal(&mut self, _: Option<&str>, out: &mut String) {
        if let Some(id) = self.reasoning.take() {
            event(out, json!({ "type": "reasoning-end", "id": id }));
        }
    }

    fn image(&mut self, url: &str, out: &mut String) {
        match data_url(url) {
            Some((mime, _)) => event(out, json!({ "type": "file", "url": url, "mediaType": mime })),
            None => self.cite(&Cite { url: url.into(), title: String::new(), span: None }, out),
        }
    }

    fn cite(&mut self, cite: &Cite, out: &mut String) {
        event(out, json!({ "type": "source-url", "sourceId": self.ids.next("source_"),
            "url": cite.url, "title": cite.title }));
    }

    fn call(&mut self, id: &str, name: &str, _: Option<&Name>, out: &mut String) {
        self.text_boundary(out);
        self.seal(None, out);
        let id = self.ids.or_new(id, "call_");
        event(out, json!({ "type": "tool-input-start", "toolCallId": id, "toolName": name }));
        self.tool = Some(Tool { id, name: name.into(), args: String::new() });
    }

    fn args(&mut self, text: &str, out: &mut String) {
        if let Some(tool) = &mut self.tool {
            tool.args.push_str(text);
            event(out, json!({ "type": "tool-input-delta", "toolCallId": tool.id, "inputTextDelta": text }));
        }
    }

    fn call_end(&mut self, out: &mut String) {
        let Some(tool) = self.tool.take() else { return };
        match serde_json::from_str::<Value>(&tool.args) {
            Ok(input) => event(out, json!({ "type": "tool-input-available", "toolCallId": tool.id,
                "toolName": tool.name, "input": input })),
            Err(error) => event(out, json!({ "type": "tool-input-error", "toolCallId": tool.id,
                "toolName": tool.name, "input": tool.args, "errorText": error.to_string() })),
        }
    }

    fn finish(&mut self, stop: Stop, _: &Usage, out: &mut String) {
        self.text_boundary(out);
        self.seal(None, out);
        let reason = match stop {
            Stop::End | Stop::Sequence | Stop::Pause => "stop",
            Stop::MaxTokens => "length",
            Stop::ToolUse => "tool-calls",
            Stop::Refusal => "content-filter",
        };
        event(out, json!({ "type": "finish-step" }));
        event(out, json!({ "type": "finish", "finishReason": reason }));
        out.push_str("data: [DONE]\n\n");
    }

    fn error(&mut self, message: &str, _: &str, out: &mut String) {
        event(out, json!({ "type": "error", "errorText": message }));
    }
}
