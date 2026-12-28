//! 认出 Codex 和它要的模型目录的形状。会话和请求类别由主程序读，不管是什么客户端。规则见 docs/plans/10-agents.md。
//!
//! 每个请求至多查 3 次头。O(1)，不分配。
use elaina_plugin::{Host, Out, Plugin, RequestView, agent, hook, operation, plugin};
use serde_json::{Value as Json, json};

/// Codex 给不认识的模型用的提示词。目录里每个模型都必须带提示词，缺一个整份目录就作废。
/// 来自 openai/codex 的 codex-rs/models-manager/prompt.md，Apache-2.0，Copyright 2025 OpenAI，没有改动。
const INSTRUCTIONS: &str = include_str!("instructions.md");

fn is_codex(name: &str) -> bool {
    const NAME: &[u8] = b"codex";
    name.as_bytes().get(..NAME.len()).is_some_and(|start| start.eq_ignore_ascii_case(NAME))
}

/// 取值和 Codex 对陌生模型的默认相同，只多了可选的推理强度。
/// 旧版在 `supports_reasoning_summaries` 是 false 时连推理强度也不发，新版已经没有这一项。
fn listed((priority, name): (usize, &str)) -> Json {
    let levels = ["low", "medium", "high", "xhigh"].map(|effort| json!({"effort": effort, "description": effort}));
    json!({
        "slug": name,
        "display_name": name,
        "description": "elainahub",
        "supported_reasoning_levels": levels,
        "shell_type": "shell_command",
        "visibility": "list",
        "supported_in_api": true,
        "priority": priority,
        "availability_nux": null,
        "upgrade": null,
        "base_instructions": INSTRUCTIONS,
        "supports_reasoning_summaries": true,
        "support_verbosity": false,
        "default_verbosity": null,
        "apply_patch_tool_type": null,
        "truncation_policy": {"mode": "bytes", "limit": 10_000},
        "supports_parallel_tool_calls": false,
        "context_window": 272_000,
        "experimental_supported_tools": [],
    })
}

struct Codex;

impl Plugin for Codex {
    const HOOKS: u32 = hook::REQUEST;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(Codex)
    }

    fn request(&self, view: &RequestView<'_>, out: &Out) -> Result<(), String> {
        let header = |name| view.headers.find(name).filter(|value| !value.is_empty());
        let named = || ["user-agent", "originator"].into_iter().filter_map(header).any(is_codex);
        if header("x-codex-turn-metadata").is_none() && !named() {
            return Ok(());
        }
        if view.operation == operation::MODELS {
            let names = view.models.items().iter().filter_map(|name| name.text());
            let models: Vec<Json> = names.enumerate().map(listed).collect();
            out.respond(200, "application/json", json!({ "models": models }).to_string().as_bytes());
            return Ok(());
        }
        out.identity(agent::CODEX);
        Ok(())
    }
}

plugin!(Codex);
