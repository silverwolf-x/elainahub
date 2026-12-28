//! 两种主动检测的请求和判定，移植自 cpr-jzjc（MIT）。规则绑定 [`MODEL`]，换模型要连期望一起换。
use serde_json::{Value as Json, json};

use crate::answer::{Fault, read, short};

pub const MODEL: &str = "gpt-6.3-astra";
const TOP_P_LOW: f64 = 0.98;
const TOP_P_NORMAL: f64 = 1.0;
/// cpr-jzjc 的 `demo.wav`：10 毫秒，8 kHz，8 位，单声道。
const WAV: &str = "UklGRnQAAABXQVZFZm10IBAAAAABAAEAQB8AAEAfAAABAAgAZGF0YVAAAAB0aImYkIaSjX2gcWh/cJyRY4N4jGRza45qZY1xkWFpk5tzlZqNe315f51pmXWEk4eenZZri2hxZJJ0n5hyeW+HimGGgImAnoZzhHVtbHWXmg==";

/// 一次检测的结果。`state` 的取值见 `plugin.toml` 的视图。
pub struct Found {
    pub state: &'static str,
    pub detail: String,
    pub top_p: Option<f64>,
    pub model: String,
}

impl Found {
    fn new(state: &'static str, detail: impl Into<String>) -> Found {
        Found { state, detail: detail.into(), top_p: None, model: String::new() }
    }

    /// 有降级特征、没有，或者说不准。
    pub fn hit(&self) -> Option<bool> {
        match self.state {
            "rejected" | "absent" | "low" => Some(true),
            "accepted" | "normal" => Some(false),
            _ => None,
        }
    }
}

/// 上游回报的 `top_p` 是社区说的那个降级值。
pub fn is_low(top_p: f64) -> bool {
    (top_p - TOP_P_LOW).abs() < 0.0005
}

pub fn audio_body() -> Json {
    json!({
        "model": MODEL,
        "input": [{"role": "user", "content": [
            {"type": "input_audio", "audio_url": format!("data:audio/wav;base64,{WAV}")},
            {"type": "input_text", "text": "Answer only AUDIO if there is an audio attachment, otherwise answer NONE."},
        ]}],
        "instructions": "Answer concisely.",
        "stream": true,
        "store": false,
    })
}

/// 不写 `top_p`，看上游自己用多少。
pub fn top_p_body() -> Json {
    json!({
        "model": MODEL,
        "input": [{"role": "user", "content": [{"type": "input_text", "text": "Reply with only OK."}]}],
        "instructions": "Answer concisely.",
        "reasoning": {"effort": "low"},
        "stream": true,
        "store": false,
    })
}

fn failed(status: u16, fault: &Fault) -> Found {
    // `said!` 的句子要原样带出去，前后拼了字网关就认不出来。
    if fault.message.starts_with('{') {
        return Found::new("failed", fault.message.clone());
    }
    let code = if fault.code.is_empty() { String::new() } else { format!(" ({})", fault.code) };
    let status = if matches!(status, 0 | 200) { String::new() } else { format!("HTTP {status}: ") };
    Found::new("failed", format!("{status}{}{code}", fault.message))
}

fn refusal(data: &str) -> Fault {
    serde_json::from_str(data).map_or_else(|_| Fault::new(short(data)), |body| Fault::of(&body))
}

/// 只认明确的说法。单独一个 400 可能是任何参数的问题。
pub fn audio(status: u16, data: &str) -> Found {
    let fault = match status {
        200 => match read(data) {
            Ok(answer) => {
                let model = answer.model.clone();
                let reply = answer.text.trim();
                let found = match reply {
                    _ if reply.eq_ignore_ascii_case("AUDIO") => Found::new("accepted", ""),
                    _ if reply.eq_ignore_ascii_case("NONE") => Found::new("absent", ""),
                    "" => Found::new("unclear", elaina_plugin::said!("reply_empty").to_string()),
                    _ => Found::new("unclear", elaina_plugin::said!("reply_is", reply = short(reply)).to_string()),
                };
                return Found { model, ..found };
            }
            Err(fault) => fault,
        },
        0 => Fault::new(short(data)),
        _ => refusal(data),
    };
    let message = fault.message.trim_end_matches('.');
    let says = |code: &str, text: &str| fault.code == code || message.eq_ignore_ascii_case(text);
    if !matches!(status, 200 | 400 | 422) {
        failed(status, &fault)
    } else if says("audio_too_short", "The audio input is too short") {
        // 能嫌它短，说明音频送到了。
        Found::new("accepted", fault.message)
    } else if says("audio_input_not_supported", "Audio input is not supported by this model") {
        Found::new("rejected", fault.message)
    } else {
        failed(status, &fault)
    }
}

pub fn top_p(status: u16, data: &str) -> Found {
    let answer = match status {
        200 => read(data),
        0 => Err(Fault::new(short(data))),
        _ => Err(refusal(data)),
    };
    let (value, model) = match answer {
        Ok(answer) => (answer.top_p, answer.model),
        Err(fault) => return failed(status, &fault),
    };
    let near = |to: f64| value.is_some_and(|v| (v - to).abs() < 0.0005);
    let half = if near(TOP_P_LOW) {
        Found::new("low", "")
    } else if near(TOP_P_NORMAL) {
        Found::new("normal", "")
    } else if value.is_some() {
        Found::new("unclear", elaina_plugin::said!("two_values").to_string())
    } else {
        Found::new("unclear", elaina_plugin::said!("no_top_p").to_string())
    };
    Found { top_p: value, model, ..half }
}
