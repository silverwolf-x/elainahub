//! 推理回传。DeepSeek、Kimi、GLM、MiMo、MiniMax 要求带工具的对话把上一轮的推理放回 `reasoning_content`。
//! 上游给的推理没有签名时，写给客户端的推理块带上 `elaina:carry:`；下一轮读到它就放回去。
//! 做法来自 pansy `proto/chat.rs:317-319`（MIT，提交 2c32011）。
use crate::ir::{Losses, Part, Text, joined};
use crate::json::Node;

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

/// 一条助手消息里能放回去的推理。厂商签过名的不算，那是别家的。
pub fn restored<'b>(parts: &'b [Part<'b>], losses: &mut Losses, path: &str) -> Text<'b> {
    let texts = parts.iter().filter_map(|part| match part {
        Part::Thinking(t) if t.seal.as_ref().is_none_or(|s| s.vendor == VENDOR) => Some(&t.text),
        Part::Thinking(_) => {
            losses.add(path);
            None
        }
        _ => None,
    });
    joined(texts, "\n\n")
}
