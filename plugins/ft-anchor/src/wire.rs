//! 四种协议各怎么问一道题，怎么读回答。
use elaina_plugin::protocol;
use serde_json::{Value, json};

use crate::quiz::SYSTEM;

/// 一道题至多写这么多 token，含推理。写满了没有答完算答错。
const MAX_OUTPUT: u64 = 4096;
/// 编号就是下标，和 `Host::channels` 里的协议名一致。
pub const NAMES: [&str; 4] = ["chat", "responses", "messages", "gemini"];

pub struct Reply {
    pub text: String,
    pub input: u64,
    pub output: u64,
}

/// 路径和正文。ChatGPT 登录的接口不收上限参数，`capped` 是 false 时不写。
pub fn request(kind: u8, model: &str, capped: bool, prompt: &str) -> (String, Value) {
    match kind {
        protocol::RESPONSES => {
            let mut body = json!({
                "model": model, "instructions": SYSTEM, "stream": true, "store": false,
                "input": [{"role": "user", "content": [{"type": "input_text", "text": prompt}]}],
            });
            if capped {
                body["max_output_tokens"] = MAX_OUTPUT.into();
            }
            ("/responses".into(), body)
        }
        protocol::MESSAGES => (
            "/messages".into(),
            json!({
                "model": model, "max_tokens": MAX_OUTPUT, "system": SYSTEM,
                "messages": [{"role": "user", "content": prompt}],
            }),
        ),
        protocol::GEMINI => (
            format!("/models/{model}:generateContent"),
            json!({
                "systemInstruction": {"parts": [{"text": SYSTEM}]},
                "contents": [{"role": "user", "parts": [{"text": prompt}]}],
                "generationConfig": {"maxOutputTokens": MAX_OUTPUT},
            }),
        ),
        _ => {
            let mut body = json!({
                "model": model,
                "messages": [{"role": "system", "content": SYSTEM}, {"role": "user", "content": prompt}],
            });
            // OpenAI 的新模型只认新名字，别家多半只认旧名字。
            let new = model.starts_with("gpt-") || model.starts_with('o');
            body[if new { "max_completion_tokens" } else { "max_tokens" }] = MAX_OUTPUT.into();
            ("/chat/completions".into(), body)
        }
    }
}

/// 给人看的一小段。
fn short(text: &str) -> String {
    text.trim().chars().take(200).collect()
}

fn complaint(value: &Value) -> String {
    let nested = [value.get("error"), value.pointer("/response/error")];
    let error = nested.into_iter().flatten().find(|e| !e.is_null()).unwrap_or(value);
    short(error["message"].as_str().or_else(|| error.as_str()).unwrap_or(&error.to_string()))
}

/// 流里最后那个完整的响应，文字补在 `said` 里。也收一整个 JSON。
fn last_response(data: &str) -> Result<(Value, String), String> {
    let mut said = String::new();
    if data.trim_start().starts_with('{') {
        return serde_json::from_str(data).map(|whole| (whole, said)).map_err(|e| format!("回信读不懂：{e}"));
    }
    // 每个事件的数据都在一行里，上游都这样写。
    for line in data.lines().filter_map(|line| line.strip_prefix("data:")).filter(|line| line.trim() != "[DONE]") {
        let mut event: Value = serde_json::from_str(line).map_err(|e| format!("回信读不懂：{e}"))?;
        match event["type"].as_str().unwrap_or_default() {
            "response.output_text.delta" => said.push_str(event["delta"].as_str().unwrap_or_default()),
            "response.completed" | "response.incomplete" => return Ok((event["response"].take(), said)),
            "response.failed" | "error" => return Err(complaint(&event)),
            _ => {}
        }
    }
    Err("流中断，没有收到结束事件".into())
}

/// 数组里每一项的 `text` 接起来。
fn texts(parts: &Value) -> String {
    parts.as_array().into_iter().flatten().filter_map(|part| part["text"].as_str()).collect()
}

/// 读一次回信。出错的是没有测成，不是答错。时间 O(正文长度)。
pub fn read(kind: u8, status: u16, data: &str) -> Result<Reply, String> {
    if status == 0 {
        return Err(short(data));
    }
    if status != 200 {
        let why = serde_json::from_str(data).map_or_else(|_| short(data), |body| complaint(&body));
        return Err(format!("HTTP {status}：{why}"));
    }
    let (body, said) = match kind {
        protocol::RESPONSES => last_response(data)?,
        _ => (serde_json::from_str(data).map_err(|e| format!("回信读不懂：{e}"))?, String::new()),
    };
    if !body["error"].is_null() {
        return Err(complaint(&body));
    }
    let sum = |usage: &Value, keys: &[&str]| -> u64 { keys.iter().filter_map(|key| usage[*key].as_u64()).sum() };
    let usage = &body["usage"];
    let (text, full, input, output) = match kind {
        protocol::RESPONSES => {
            let items = body["output"].as_array().into_iter().flatten();
            let whole: String = items.map(|item| texts(&item["content"])).collect();
            let text = if whole.is_empty() { said } else { whole };
            (text, body["status"] == "incomplete", sum(usage, &["input_tokens"]), sum(usage, &["output_tokens"]))
        }
        protocol::MESSAGES => {
            let input = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"];
            (
                texts(&body["content"]),
                body["stop_reason"] == "max_tokens",
                sum(usage, &input),
                sum(usage, &["output_tokens"]),
            )
        }
        protocol::GEMINI => {
            let (one, usage) = (&body["candidates"][0], &body["usageMetadata"]);
            let output = sum(usage, &["candidatesTokenCount", "thoughtsTokenCount"]);
            let full = one["finishReason"] == "MAX_TOKENS";
            (texts(&one["content"]["parts"]), full, sum(usage, &["promptTokenCount"]), output)
        }
        _ => {
            let one = &body["choices"][0];
            let text = one["message"]["content"].as_str().unwrap_or_default().to_owned();
            (text, one["finish_reason"] == "length", sum(usage, &["prompt_tokens"]), sum(usage, &["completion_tokens"]))
        }
    };
    if text.trim().is_empty() && !full {
        return Err("回复是空的".into());
    }
    Ok(Reply { text, input, output })
}
