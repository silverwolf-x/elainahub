//! 推理回传。DeepSeek、Kimi、GLM、MiMo、MiniMax 要求带工具的对话把上一轮的推理放回 `reasoning_content`。
//! 上游给的推理没有签名时，写给客户端的推理块带上 `elaina:carry:`；下一轮读到它就放回去。
//! 做法来自 pansy `proto/chat.rs:317-319`（MIT，提交 2c32011）。
use crate::ir::{Losses, Part, Text, Thinking, joined};
use crate::json::{Node, Object};

pub const VENDOR: &str = "carry";

/// 正文有没有明确关掉思考。Chat、Messages、Responses 的写法不一样，键不冲突，一起认。
/// 明写的关了就不补占位；没写的不算关。只看几个顶层键，时间 O(型号长度)。
pub fn muted(body: &Node<'_>) -> bool {
    let effort = body
        .str("reasoning_effort")
        .or_else(|| body.at(&["reasoning", "effort"]).and_then(Node::text))
        .or_else(|| body.get("reasoning").and_then(Node::text));
    let thinking = body.get("thinking");
    effort.is_some_and(|word| word.eq_ignore_ascii_case("none"))
        || thinking.is_some_and(|thinking| {
            thinking.str("type") == Some("disabled") || thinking.get("budget_tokens").and_then(Node::as_u64) == Some(0)
        })
        || body.get("enable_thinking").and_then(Node::as_bool) == Some(false)
        || body.get("thinking_budget").and_then(Node::as_u64) == Some(0)
}

/// 历史思考怎么写。厂商规则由主程序查好放在怪癖里（`crates/base/src/channels/reasoning.toml`），这里不认厂商和型号。
/// Mistral 只回真实文字，不补空块。
#[derive(Clone, Copy, Default)]
pub struct Policy {
    pub plain: bool,
    pad: bool,
    /// 每条助手回复都要带，不只带工具调用的。
    pub every: bool,
    /// Responses 写 `content` 的 `reasoning_text`，不写 `summary`。
    pub content: bool,
    /// 上游不认任何密文。
    pub unsealed: bool,
}

impl Policy {
    /// `reasoning_retry`：上游已经报缺思考（R47），不看设置和客户端关没关思考，照补。
    pub fn new(enabled: bool, body: &Node<'_>, quirks: &Node<'_>, mistral: bool) -> Self {
        let retry = quirks.get("reasoning_retry").and_then(Node::as_bool) == Some(true);
        if !retry && (!enabled || muted(body)) {
            return Self::default();
        }
        let Some(field) = quirks.str("reasoning_field").filter(|_| !mistral) else {
            return Self { plain: mistral, ..Self::default() };
        };
        let is = |key, value| quirks.get(key).and_then(Node::as_bool) == Some(value);
        Self {
            plain: true,
            pad: true,
            every: is("reasoning_every", true),
            content: field == "reasoning_text",
            unsealed: is("reasoning_sealed", false),
        }
    }

    pub fn pad(self, calls: bool) -> bool {
        self.every || self.pad && calls
    }
}

/// Responses 历史思考的文字，所有写给 Responses 上游的明文和占位都走这里。
/// `reasoning_text` 是空串时 DeepSeek 当没给，所以没有原文就放一个空格。
pub fn reasoning(o: &mut Object<'_>, history: Policy, text: &str) {
    let (key, kind) = if history.content { ("content", "reasoning_text") } else { ("summary", "summary_text") };
    let text = if history.content && text.is_empty() { " " } else { text };
    o.list(key, |l| {
        if !text.is_empty() {
            l.object(|o| {
                o.str("type", kind);
                o.str("text", text);
            });
        }
    });
}

pub fn plain(t: &Thinking<'_>) -> bool {
    t.seal.as_ref().is_none_or(|seal| seal.vendor == VENDOR && seal.value.is_empty() && !seal.redacted)
}

/// 一条助手消息里能放回去的推理。厂商签过名的不算，那是别家的。
pub fn restored<'b>(parts: &'b [Part<'b>], losses: &mut Losses, path: &str) -> Text<'b> {
    let texts = parts.iter().filter_map(|part| match part {
        Part::Thinking(t) if plain(t) => Some(&t.text),
        Part::Thinking(_) => {
            losses.add(path);
            None
        }
        _ => None,
    });
    joined(texts, "\n\n")
}
