//! 推理回传。DeepSeek、Kimi、GLM 要求带工具的对话把上一轮的推理放回 `reasoning_content`。
//! 上游给的推理没有签名时，写给客户端的推理块带上 `elaina:carry:`；下一轮读到它就放回去。
//! 做法来自 pansy `proto/chat.rs:317-319`（MIT，提交 2c32011）。
use crate::ir::{Losses, Part, Text, joined};
use crate::json::Node;

pub const VENDOR: &str = "carry";
/// 再长就不带，记入丢失。
const MAX_CARRY: usize = 1024 * 1024;

/// 渠道怪癖说了算。没有说的按模型名认，这样中转站上的同款模型也能用。
pub fn wanted(quirks: &Node<'_>, model: &str) -> bool {
    quirks.get("carry_reasoning").and_then(Node::as_bool).unwrap_or_else(|| {
        let model = model.to_ascii_lowercase();
        ["deepseek", "kimi", "glm-", "mimo", "minimax"].iter().any(|name| model.contains(name))
    })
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
    let text = joined(texts, "\n\n");
    if text.len() > MAX_CARRY {
        losses.add(path);
        return "".into();
    }
    text
}
