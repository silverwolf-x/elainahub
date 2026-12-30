//! 工具名。Codex 把 MCP 工具按 `namespace` 分组，别的协议只有一层名字，还有长度上限。
//! 拼接规则来自 CLIProxyAPI `internal/util/responses_tools.go`（MIT，提交 41c5a70）。
use std::collections::HashMap;

use elaina_plugin::protocol;

use crate::custom_tools::Form;
use crate::ir::{Choice, Part, Request, Text};

/// 发给上游的名字和客户端原来的不一样，或者调用不能写成普通函数。
pub struct Name {
    pub name: String,
    pub namespace: Option<String>,
    pub form: Form,
}

/// 键是发给上游的名字。
#[derive(Default)]
pub struct Names(HashMap<String, Name>);

impl Names {
    pub fn find(&self, sent: &str) -> Option<&Name> {
        self.0.get(sent)
    }
}

pub fn qualified<'a>(namespace: Option<&str>, name: Text<'a>) -> Text<'a> {
    match namespace {
        // Codex 有时把不属于任何 MCP 的工具放在 functions 组里。
        None | Some("" | "functions") => name,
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
/// 时间 O(工具数 + 历史块数)。
pub fn apply(request: &mut Request<'_>, upstream: u8) -> Result<Names, String> {
    let mut sent = HashMap::new();
    let limit = if upstream == protocol::MESSAGES { 128 } else { 64 };
    let mut names = HashMap::new();
    let mut chosen = false;
    for tool in &mut request.tools {
        let name = tool.name.clone();
        tool.name = qualified(tool.namespace.as_deref(), name.clone());
        shorten(&mut tool.name, limit);
        let from = (tool.namespace.as_deref().map(str::to_owned), name.clone().into_owned());
        if sent.insert(tool.name.clone().into_owned(), from.clone()).is_some_and(|before| before != from) {
            return Err(elaina_plugin::said!("tool_names", name = tool.name.as_ref()).to_string());
        }
        if let Some(Choice::Tool(wanted)) = &mut request.tool_choice
            && !chosen
            && *wanted == name
        {
            wanted.clone_from(&tool.name);
            chosen = true;
        }
        if tool.name != name || tool.form != Form::Function || tool.namespace.is_some() {
            let origin = Name {
                name: name.into_owned(),
                namespace: tool.namespace.take().map(Text::into_owned),
                form: tool.form,
            };
            names.entry(tool.name.clone().into_owned()).or_insert(origin);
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
    Ok(Names(names))
}
