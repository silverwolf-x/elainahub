//! 缓存断点。只有 Messages 认 `cache_control`，且至多 4 个。
//! 裁剪次序来自 CLIProxyAPI `claude_executor_cloaking.go:5450-5530`（MIT，提交 41c5a70）：
//! 保留最后一段 system、最后一个工具和最近的消息。
//! 从不自己挑位置加断点：加错位置会按写缓存多收钱。客户端没给历史标时只写顶层字段，位置由 Claude 定。
use crate::ir::{Losses, Mark, Part, Request, Role};
use crate::json::Fields;

const MAX_MARKS: usize = 4;

pub fn read<'a>(fields: &mut Fields<'a>, path: &'static str) -> Option<Mark<'a>> {
    fields.take("cache_control").map(|n| Mark { raw: n.raw, path })
}

#[derive(Clone, Copy)]
enum Place {
    Top,
    System,
    Tool,
    Message,
}

fn each<'a>(request: &mut Request<'a>, visit: &mut impl FnMut(Place, &mut Option<Mark<'a>>)) {
    visit(Place::Top, &mut request.cache);
    request.system.iter_mut().for_each(|b| visit(Place::System, &mut b.cache));
    request.tools.iter_mut().for_each(|t| visit(Place::Tool, &mut t.cache));
    request.messages.iter_mut().for_each(|m| parts(&mut m.parts, visit));
}

fn parts<'a>(all: &mut [Part<'a>], visit: &mut impl FnMut(Place, &mut Option<Mark<'a>>)) {
    for part in all {
        match part {
            Part::Text(block) | Part::Refusal(block) | Part::Hosted(block, _) => visit(Place::Message, &mut block.cache),
            Part::Media(media) => visit(Place::Message, &mut media.cache),
            Part::Call(call) => visit(Place::Message, &mut call.cache),
            Part::Result(result) => {
                parts(&mut result.parts, visit);
                visit(Place::Message, &mut result.cache);
            }
            Part::Thinking(_) | Part::Missing(_) => {}
        }
    }
}

/// 别家客户端没给历史标断点时开 Claude 的自动缓存（AxonHub `anthropic/outbound.go:205-214`，sub2api 同样默认开）。
/// 只给带工具或已经有过回复的请求开：写缓存贵 25%，单轮短问答可能不会再发。
/// 要在 [`trim`] 和 [`clear`] 之前问。O(块数)。
pub fn wants_auto(request: &mut Request<'_>) -> bool {
    let again = !request.tools.is_empty() || request.messages.iter().any(|m| m.role == Role::Assistant);
    // 只标了工具或 system 的，历史照样每轮全价，也开。顶层字段占一个断点名额。
    let (mut history, mut marks) = (false, 0);
    each(request, &mut |place, mark| {
        marks += usize::from(mark.is_some());
        history |= mark.is_some() && matches!(place, Place::Top | Place::Message);
    });
    again && !history && marks < MAX_MARKS
}

pub fn automatic<'a>() -> Mark<'a> {
    Mark { raw: r#"{"type":"ephemeral"}"#, path: "cache_control" }
}

pub fn clear_parts(all: &mut [Part<'_>], losses: &mut Losses) {
    parts(all, &mut |_, mark| {
        if let Some(mark) = mark.take() {
            losses.add(mark.path);
        }
    });
}

/// 目标不认断点，或者用户关了这个开关：全部去掉。
pub fn clear(request: &mut Request<'_>, losses: &mut Losses) {
    each(request, &mut |_, mark| {
        if let Some(mark) = mark.take() {
            losses.add(mark.path);
        }
    });
}

/// 裁到上限以内。O(块数)。
pub fn trim(request: &mut Request<'_>, losses: &mut Losses) {
    // 客户端给 false 是在说不要缓存（sub2api 同样这么认），不能原样发给 Claude。null 读进来时就当没写。
    request.cache = request.cache.filter(|m| m.raw != "false");
    let mut count = [0usize; 4];
    each(request, &mut |place, mark| count[place as usize] += usize::from(mark.is_some()));
    let [_, system, tools, messages] = count;
    let mut excess = count.iter().sum::<usize>().saturating_sub(MAX_MARKS);
    let mut quota = [0usize; 4];
    // 每一步从最早的开始去，最后两步才动最后一段 system 和最后一个工具。
    for (place, most) in [
        (Place::Tool, tools.saturating_sub(1)),
        (Place::System, system.saturating_sub(1)),
        (Place::Message, messages),
        (Place::Tool, tools.min(1)),
        (Place::System, system.min(1)),
    ] {
        let cut = excess.min(most);
        quota[place as usize] += cut;
        excess -= cut;
    }
    each(request, &mut |place, mark| {
        let left = &mut quota[place as usize];
        if *left > 0
            && let Some(mark) = mark.take()
        {
            *left -= 1;
            losses.add(mark.path);
        }
    });
}
