//! 工具调用和结果配对。上游要求每个调用恰好有一个结果，紧跟在那条助手消息后面，次序相同。
//! 客户端裁过历史、换过顺序、重发过结果时都不满足，上游会整个拒收。
use std::collections::{HashMap, VecDeque};

use crate::ir::{Block, Field, Losses, Message, Part, Request, Role, Text, ToolResult};

/// 调用没有结果时补的文字。
const MISSING: &str = "[no result]";

/// 时间和空间 O(消息块数)。
pub fn apply(request: &mut Request<'_>, client: u8, losses: &mut Losses) {
    if !request.messages.iter().flat_map(|m| &m.parts).any(|p| matches!(p, Part::Call(_) | Part::Result(_))) {
        return;
    }
    // 编号相同的结果按出现的次序排队，记着各自在第几条消息。
    let mut results: HashMap<Text<'_>, VecDeque<(usize, ToolResult<'_>)>> = HashMap::new();
    for (at, message) in request.messages.iter_mut().enumerate() {
        for part in std::mem::take(&mut message.parts) {
            match part {
                Part::Result(result) => results.entry(result.id.clone()).or_default().push_back((at, result)),
                part => message.parts.push(part),
            }
        }
    }
    let mut orphans = false;
    let mut count = 0;
    let mut paired: Vec<Message<'_>> = Vec::with_capacity(request.messages.len());
    let mut answers = Vec::new();
    for (at, mut message) in std::mem::take(&mut request.messages).into_iter().enumerate() {
        if message.role == Role::User && !answers.is_empty() {
            answers.append(&mut message.parts);
            message.parts = std::mem::take(&mut answers);
        } else if !answers.is_empty() {
            paired.push(Message { role: Role::User, parts: std::mem::take(&mut answers) });
        }
        for part in &mut message.parts {
            let Part::Call(call) = part else { continue };
            let queue = results.get_mut(&call.id);
            let found = queue.and_then(|queue| {
                // 排在调用前面的结果不是它的。
                while queue.front().is_some_and(|(from, _)| *from < at) {
                    queue.pop_front();
                    orphans = true;
                }
                queue.pop_front()
            });
            if call.id.is_empty() {
                count += 1;
                call.id = format!("call_elaina_{count}").into();
            }
            let (id, name) = (call.id.clone(), Some(call.name.clone()));
            answers.push(Part::Result(match found {
                Some((_, result)) => ToolResult { id, name, ..result },
                None => {
                    losses.add(Field::Unanswered.path(client));
                    ToolResult { id, name, parts: vec![Part::Text(Block::new(MISSING))], failed: false, cache: None }
                }
            }));
        }
        // 只有结果的消息，结果搬走后就空了。
        if !message.parts.is_empty() {
            paired.push(message);
        }
    }
    if !answers.is_empty() {
        paired.push(Message { role: Role::User, parts: answers });
    }
    if orphans || results.values().any(|queue| !queue.is_empty()) {
        losses.add(Field::Orphan.path(client));
    }
    request.messages = paired;
}
