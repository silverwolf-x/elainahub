use elaina_plugin::protocol;

use crate::json::{Kind, Node};

pub const INCLUDE: &str = "message.output_text.logprobs";
pub const UNSUPPORTED: &str = "Logprobs conversion requires complete Chat Completions and Responses bodies";

pub fn supported(client: u8, upstream: u8) -> bool {
    matches!((client, upstream), (protocol::CHAT, protocol::RESPONSES) | (protocol::RESPONSES, protocol::CHAT))
}

pub fn count(node: &Node<'_>) -> Result<u8, String> {
    node.as_u64().filter(|n| *n <= 20).map(|n| n as u8)
        .ok_or_else(|| "top_logprobs must be an integer between 0 and 20".to_owned())
}

#[derive(Default)]
pub enum Scores {
    #[default]
    Empty,
    Unscored,
    Tokens(String),
}

impl Scores {
    pub fn read(&mut self, scores: Option<&Node<'_>>, has_text: bool, requested: bool, target: u8) -> Result<(), String> {
        let tokens = match scores.map(|node| &node.kind) {
            Some(Kind::List(tokens)) => tokens.as_slice(),
            None => &[],
            _ => return Err("Upstream logprobs must contain an array of tokens".to_owned()),
        };
        if tokens.is_empty() {
            if has_text {
                if requested || matches!(self, Self::Tokens(_)) {
                    return Err("Upstream returned text without the required logprobs".to_owned());
                }
                *self = Self::Unscored;
            }
            return Ok(());
        }
        if !matches!(target, protocol::CHAT | protocol::RESPONSES) {
            return Err(UNSUPPORTED.to_owned());
        }
        if !has_text || matches!(self, Self::Unscored) {
            return Err("Upstream logprobs do not cover the complete response text".to_owned());
        }
        let need_bytes = target == protocol::RESPONSES;
        for token in tokens {
            let valid_top = matches!(token.get("top_logprobs").map(|top| &top.kind),
                Some(Kind::List(top)) if top.iter().all(|entry| valid(entry, need_bytes)));
            if !valid(token, need_bytes) || !valid_top {
                return Err("Upstream returned a logprob token the target cannot represent".to_owned());
            }
        }
        if matches!(self, Self::Empty) {
            *self = Self::Tokens(String::new());
        }
        if let Self::Tokens(out) = self {
            for token in tokens {
                if !out.is_empty() {
                    out.push(',');
                }
                out.push_str(token.raw);
            }
        }
        Ok(())
    }

    pub fn into_tokens(self) -> Option<String> {
        if let Self::Tokens(tokens) = self { Some(tokens) } else { None }
    }
}

fn valid(token: &Node<'_>, need_bytes: bool) -> bool {
    token.get("token").and_then(Node::text).is_some()
        && token.get("logprob").and_then(Node::as_f64).is_some_and(f64::is_finite)
        && match token.get("bytes").map(|bytes| &bytes.kind) {
            Some(Kind::List(bytes)) => bytes.iter().all(|byte| byte.raw.parse::<u8>().is_ok()),
            None => !need_bytes,
            _ => false,
        }
}
