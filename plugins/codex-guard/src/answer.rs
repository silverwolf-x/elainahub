//! 读 Responses 的回信：流式事件，或一整个 JSON。
use serde_json::Value;

pub struct Answer {
    pub text: String,
    /// 结束事件里的，没有就用开始事件里的。
    pub top_p: Option<f64>,
    /// 上游说是哪个模型答的。没说是空的。
    pub model: String,
}

#[derive(Default)]
pub struct Fault {
    pub code: String,
    pub message: String,
}

impl Fault {
    pub fn new(message: impl Into<String>) -> Fault {
        Fault { code: String::new(), message: message.into() }
    }

    /// `{error: {code, message}}`、`{response: {error}}`，或者错误本身。
    pub fn of(value: &Value) -> Fault {
        let nested = [value.get("error"), value.pointer("/response/error")];
        let error = nested.into_iter().flatten().find(|e| !e.is_null()).unwrap_or(value);
        let message = error["message"].as_str().or_else(|| error.as_str());
        Fault {
            code: error["code"].as_str().unwrap_or_default().to_owned(),
            message: message.map_or_else(|| short(&error.to_string()), short),
        }
    }
}

/// 给人看的一小段。
pub fn short(text: &str) -> String {
    text.trim().chars().take(200).collect()
}

/// 每个事件的数据。
fn events(text: &str) -> Vec<String> {
    let data = |event: &str| {
        let lines = event.lines().filter_map(|line| line.strip_prefix("data:"));
        lines.map(|line| line.strip_prefix(' ').unwrap_or(line)).collect::<Vec<_>>().join("\n")
    };
    let all = text.replace("\r\n", "\n");
    all.split("\n\n").map(data).filter(|data| !data.is_empty() && data != "[DONE]").collect()
}

fn written(response: &Value) -> String {
    let items = response["output"].as_array().into_iter().flatten();
    let parts = items.flat_map(|item| item["content"].as_array().into_iter().flatten());
    parts.filter_map(|part| part["text"].as_str()).collect()
}

/// 状态码是 200 的回信。只有完整结束才算有回答。时间 O(正文长度)。
pub fn read(text: &str) -> Result<Answer, Fault> {
    let whole = text.trim_start().starts_with('{');
    let events = if whole { vec![text.to_owned()] } else { events(text) };
    let mut early = None;
    let mut said = String::new();
    for data in events {
        let event: Value = serde_json::from_str(&data).map_err(|e| Fault::new(elaina_plugin::said!("reply_bad", detail = e.to_string()).to_string()))?;
        let response = event.get("response").unwrap_or(&event);
        match event["type"].as_str().unwrap_or(if whole { "response.completed" } else { "" }) {
            "response.created" => early = response["top_p"].as_f64(),
            "response.output_text.delta" => said.push_str(event["delta"].as_str().unwrap_or_default()),
            "response.completed" => {
                if !response["error"].is_null() || response["status"].as_str().is_some_and(|s| s != "completed") {
                    return Err(Fault::of(response));
                }
                let full = written(response);
                let text = if full.is_empty() { said } else { full };
                let model = response["model"].as_str().map(short).unwrap_or_default();
                return Ok(Answer { text, top_p: response["top_p"].as_f64().or(early), model });
            }
            "response.incomplete" => {
                let why = response.pointer("/incomplete_details/reason").and_then(Value::as_str);
                return Err(Fault::new(why.map_or_else(
                    || elaina_plugin::said!("unfinished_unknown").to_string(),
                    |why| elaina_plugin::said!("unfinished", why = why).to_string(),
                )));
            }
            "response.failed" | "error" => return Err(Fault::of(&event)),
            _ => {}
        }
    }
    Err(Fault::new(elaina_plugin::said!("stream_cut").to_string()))
}
