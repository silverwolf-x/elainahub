//! 认出 Codex 和它要的模型目录的形状。会话和请求类别由主程序读，不管是什么客户端。规则见 docs/plans/10-agents.md。
//!
mod client;
mod profile;

use elaina_plugin::{Host, Out, Plugin, RequestView, agent, hook, operation, plugin};
use serde_json::{Value as Json, json};

/// Codex 给不认识的模型用的提示词。目录里每个模型都必须带提示词，缺一个整份目录就作废。
/// 来自 openai/codex 的 codex-rs/models-manager/prompt.md，Apache-2.0，Copyright 2025 OpenAI，没有改动。
const INSTRUCTIONS: &str = include_str!("instructions.md");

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

    fn create(_host: Host, settings: &str) -> Result<Self, String> {
        let plugin = Codex;
        plugin.configure(settings)?;
        Ok(plugin)
    }

    fn configure(&self, settings: &str) -> Result<(), String> {
        let values: Json = serde_json::from_str(settings)
            .map_err(|error| elaina_plugin::said!("settings_bad", detail = error.to_string()).to_string())?;
        if !profile::valid_selection(values["default_profile"].as_str().unwrap_or_default()) {
            return Err(elaina_plugin::said!("invalid_profile").to_string());
        }
        for key in ["cli_history", "desktop_history"] {
            if profile::history(values[key].as_str().unwrap_or_default()).is_none() {
                return Err(elaina_plugin::said!("invalid_history", field = key).to_string());
            }
        }
        for key in ["min_codex_desktop_version", "min_codex_cli_version", "desktop_app_version", "desktop_core_version", "cli_version"] {
            let text = values[key].as_str().unwrap_or_default();
            if !text.is_empty() && text.parse::<semver::Version>().is_err() {
                if key.starts_with("min_") {
                    return Err(elaina_plugin::said!("invalid_minimum_version", field = key).to_string());
                }
                return Err(elaina_plugin::said!("invalid_recorded_version", field = key).to_string());
            }
        }
        Ok(())
    }

    fn request(&self, view: &RequestView<'_>, out: &Out) -> Result<(), String> {
        let header = |name| view.headers.find(name).filter(|value| !value.is_empty());
        if client::identify(header("user-agent"), header("originator"), view.headers.find("version")).is_none() {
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
