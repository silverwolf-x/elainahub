//! 推理回传。DeepSeek、Kimi、GLM、MiMo、MiniMax 要求带工具的对话把上一轮的推理放回 `reasoning_content`。
//! 上游给的推理没有签名时，写给客户端的推理块带上 `elaina:carry:`；下一轮读到它就放回去。
//! 做法来自 pansy `proto/chat.rs:317-319`（MIT，提交 2c32011）。
use crate::ir::{Losses, Part, Text, Thinking, joined};
use crate::json::{Node, Object};

pub const VENDOR: &str = "carry";

/// 渠道怪癖说了算。没有说的按模型名认，这样中转站上的同款模型也能用。
/// 主程序 `forward/outgoing.rs` 的 `carries_reasoning` 为了决定同协议直通要不要过插件，抄了这份名单，要一起改。
pub fn wanted(quirks: &Node<'_>, model: &str) -> bool {
    quirks.get("carry_reasoning").and_then(Node::as_bool).unwrap_or_else(|| {
        let model = model.to_ascii_lowercase();
        ["deepseek", "kimi", "glm-", "mimo", "minimax"].iter().any(|name| model.contains(name))
    })
}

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

/// 在读取、降级推理强度前确定历史策略。Mistral 只回真实文字，不补空块。
#[derive(Clone, Copy, Default)]
pub struct Policy {
    pub plain: bool,
    pad_tools: bool,
    pad_all: bool,
    /// 发往 DeepSeek 官方地址，由主程序按实际地址判断。它不认任何密文。
    pub official: bool,
}

impl Policy {
    pub fn new(enabled: bool, body: &Node<'_>, quirks: &Node<'_>, model: &str, mistral: bool) -> Self {
        if !enabled || muted(body) {
            return Self::default();
        }
        let pad_tools = !mistral && wanted(quirks, model);
        let pad_all = pad_tools && model.to_ascii_lowercase().contains("deepseek");
        Self {
            plain: pad_tools || mistral && quirks.get("carry_reasoning").and_then(Node::as_bool) != Some(false),
            pad_tools,
            pad_all,
            official: pad_all && quirks.get("deepseek_official").and_then(Node::as_bool) == Some(true),
        }
    }

    pub fn pad(self, calls: bool) -> bool {
        self.pad_all || self.pad_tools && calls
    }
}

/// Responses 历史思考的文字，所有写给 Responses 上游的明文和占位都走这里。
/// DeepSeek 只读 `content` 的 `reasoning_text`，空串等于没给，所以没有原文时放一个空格。其余厂商写 `summary`。
pub fn reasoning(o: &mut Object<'_>, history: Policy, text: &str) {
    let deepseek = history.pad(false);
    let (key, kind) = if deepseek { ("content", "reasoning_text") } else { ("summary", "summary_text") };
    let text = if deepseek && text.is_empty() { " " } else { text };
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
