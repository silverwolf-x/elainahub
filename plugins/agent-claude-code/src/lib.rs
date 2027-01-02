//! 认出 Claude Code 和它要的模型列表的形状。会话和请求类别由主程序读。规则见 docs/plans/10-agents.md。
//! 头的含义见 <https://code.claude.com/docs/en/llm-gateway-protocol>。
//!
//! 每个请求至多查 3 次头。O(1)，不分配。
use elaina_plugin::{Host, Out, Plugin, RequestView, agent, hook, operation, plugin};
use serde_json::{Value as Json, json};

fn is_claude_cli(user_agent: &str) -> bool {
    const NAME: &[u8] = b"claude-cli";
    user_agent.as_bytes().get(..NAME.len()).is_some_and(|start| start.eq_ignore_ascii_case(NAME))
}

/// Claude Code 只显示编号里有 claude 或 anthropic 的模型。主程序认得 `claude-via-` 开头的别名。
fn listed(name: &str) -> Json {
    let lower = name.to_ascii_lowercase();
    let known = lower.contains("claude") || lower.contains("anthropic");
    let id = if known { name.to_owned() } else { format!("claude-via-{name}") };
    json!({"type": "model", "id": id, "display_name": name, "created_at": "1970-01-01T00:00:00Z"})
}

fn model_list(view: &RequestView<'_>) -> Json {
    let data: Vec<Json> = view.models.items().iter().filter_map(|name| name.text()).map(listed).collect();
    let id = |model: Option<&Json>| model.map(|m| m["id"].clone());
    json!({"first_id": id(data.first()), "last_id": id(data.last()), "has_more": false, "data": data})
}

struct ClaudeCode;

impl Plugin for ClaudeCode {
    const HOOKS: u32 = hook::REQUEST;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(ClaudeCode)
    }

    fn request(&self, view: &RequestView<'_>, out: &Out) -> Result<(), String> {
        let header = |name| view.headers.find(name).filter(|value| !value.is_empty());
        let ours = header("x-claude-code-session-id").is_some() || header("user-agent").is_some_and(is_claude_cli);
        if view.operation == operation::MODELS {
            // Claude Code 拉模型列表时的 user-agent 是 `claude-code/版本`，也不带会话头（2.1.358 实测）。
            // 别的 Anthropic 客户端走默认列表：同样的形状，还带能力字段。
            if ours || header("user-agent").is_some_and(|ua| ua.starts_with("claude-code/")) {
                out.respond(200, "application/json", model_list(view).to_string().as_bytes());
            }
            return Ok(());
        }
        if !ours {
            return Ok(());
        }
        out.identity(agent::CLAUDE_CODE);
        Ok(())
    }
}

plugin!(ClaudeCode);
