//! 工具名。Codex 把 MCP 工具按 `namespace` 分组，别的协议只有一层名字，还有长度上限。
//! 拼接规则来自 CLIProxyAPI `internal/util/responses_tools.go`（MIT，提交 41c5a70）。
use elaina_plugin::protocol;

use crate::ir::{Choice, Part, Request, Text};

/// 发给上游的名字和客户端原来的不一样，或者要变回自定义工具。
pub struct Name {
    sent: String,
    pub name: String,
    pub namespace: Option<String>,
    pub custom: bool,
}

pub struct Names(Vec<Name>);

impl Names {
    pub fn find(&self, sent: &str) -> Option<&Name> {
        self.0.iter().find(|n| n.sent == sent)
    }
}

pub fn qualified<'a>(namespace: Option<&str>, name: Text<'a>) -> Text<'a> {
    match namespace {
        None | Some("") => name,
        Some(space) if name.starts_with("mcp__") || name.starts_with(&format!("{space}__")) || name == space => name,
        Some(space) if space.ends_with("__") => format!("{space}{name}").into(),
        Some(space) => format!("{space}__{name}").into(),
    }
}

/// 太长的名字截断，末尾加哈希，免得两个工具撞名。
fn shorten(name: &mut Text<'_>, limit: usize) {
    if name.len() <= limit {
        return;
    }
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    let keep = name.floor_char_boundary(limit - 9);
    *name = format!("{}_{hash:08x}", &name[..keep]).into();
}

/// 把所有工具名换成上游收得下的，返回怎么换回来。
pub fn apply(request: &mut Request<'_>, upstream: u8) -> Names {
    let limit = if upstream == protocol::MESSAGES { 128 } else { 64 };
    let mut names = Vec::new();
    for tool in &mut request.tools {
        let name = tool.name.clone();
        tool.name = qualified(tool.namespace.as_deref(), name.clone());
        shorten(&mut tool.name, limit);
        if tool.name != name || tool.custom || tool.namespace.is_some() {
            names.push(Name {
                sent: tool.name.clone().into_owned(),
                name: name.into_owned(),
                namespace: tool.namespace.take().map(Text::into_owned),
                custom: tool.custom,
            });
        }
    }
    for part in request.messages.iter_mut().flat_map(|m| &mut m.parts) {
        match part {
            Part::Call(call) => shorten(&mut call.name, limit),
            Part::Result(result) => {
                if let Some(name) = &mut result.name {
                    shorten(name, limit);
                }
            }
            _ => {}
        }
    }
    if let Some(Choice::Tool(name)) = &mut request.tool_choice {
        shorten(name, limit);
    }
    Names(names)
}
