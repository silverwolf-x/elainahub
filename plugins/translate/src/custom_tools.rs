//! 自定义工具。Codex 的 `apply_patch` 收一段自由文本，别的协议没有这种工具，
//! 所以换成只有一个 `input` 字符串参数的函数，语法写进说明；模型调用它时再变回来。
//! 做法来自 pansy `proto/responses.rs:78-101、582-606`（MIT，提交 2c32011）。它等整段参数到齐，这里边到边解。
use crate::ir::Tool;
use crate::json::{self, Kind, Unescape};

pub const SCHEMA: &str = r#"{"type":"object","properties":{"input":{"type":"string","description":"The tool's raw input."}},"required":["input"]}"#;

/// 给模型看的说明。
pub fn description(tool: &Tool<'_>) -> String {
    let mut text = tool.description.clone().unwrap_or_default().into_owned();
    let format = json::parse(tool.schema.as_bytes()).ok();
    if let Some(grammar) = format.as_ref().and_then(|f| f.str("definition")) {
        text.push_str("\n\nThe input follows this grammar:\n");
        text.push_str(grammar);
    }
    text
}

/// 历史里的调用换成函数参数。
pub fn arguments(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    json::object(&mut out, |o| o.str("input", input));
    out
}

enum State {
    /// 还没见到 `{"input":"`。
    Opening,
    Inside(Unescape),
    Done,
}

/// 从函数参数里逐段解出原始输入。每段 O(段长)。
pub struct Decoder {
    raw: String,
    state: State,
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder { raw: String::new(), state: State::Opening }
    }

    pub fn feed(&mut self, text: &str, out: &mut String) {
        match &mut self.state {
            State::Opening => {
                self.raw.push_str(text);
                if let Some(at) = opening(&self.raw) {
                    let rest = self.raw.split_off(at);
                    self.state = State::Inside(Unescape::default());
                    self.feed(&rest, out);
                }
            }
            State::Inside(unescape) => {
                if unescape.feed(text, out).is_some() {
                    self.state = State::Done;
                }
            }
            State::Done => {}
        }
    }

    /// 参数到齐了。模型没按约定写参数时，尽量找出它想写的那一段。
    pub fn finish(mut self, out: &mut String) {
        match &mut self.state {
            State::Opening => out.push_str(&salvage(&self.raw)),
            State::Inside(unescape) => unescape.finish(out),
            State::Done => {}
        }
    }
}

fn opening(raw: &str) -> Option<usize> {
    let rest =
        ["{", "\"input\"", ":", "\""].iter().try_fold(raw, |rest, token| rest.trim_start().strip_prefix(token))?;
    Some(raw.len() - rest.len())
}

fn salvage(raw: &str) -> String {
    let Ok(node) = json::parse(raw.as_bytes()) else { return raw.to_owned() };
    let input = node.get("input").or(match &node.kind {
        Kind::Object(fields) if fields.0.len() == 1 => Some(&fields.0[0].1),
        _ => None,
    });
    match input {
        Some(value) => value.text().unwrap_or(value.raw).to_owned(),
        None => raw.to_owned(),
    }
}
