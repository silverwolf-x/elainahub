//! 插件页：开关、卸载、恢复、按钮。规则见 docs/plans/01-plugin-framework.md。
use hyper::StatusCode;
use serde_json::{Map, Value, json};
use tokio::task::block_in_place;

use super::{Failure, Outcome, parse};
use crate::App;
use crate::config::EditError;
use crate::plugins::PIN;
use crate::said::Said;
use crate::types::PluginView;

pub(super) fn plugin_failed(why: Said) -> Failure {
    Failure::new(StatusCode::BAD_GATEWAY, "plugin", why)
}

fn find(app: &App, id: &str) -> Option<PluginView> {
    let plugins = app.snapshot().plugins.clone();
    // 新插件要读完整个文件算哈希，期间让 Tokio 调度其他请求。
    block_in_place(|| plugins.views()).into_iter().find(|p| p.id == id)
}

pub(super) fn list(app: &App) -> Value {
    let plugins = app.snapshot().plugins.clone();
    let items = block_in_place(|| plugins.views());
    json!({ "items": items, "paused": plugins.paused(), "events": plugins.events() })
}

/// 外部插件要带上界面显示的 `sha256`。回答里的 `stopped` 不为空，就是启用了却没能运行。
pub(super) fn enable(app: &App, id: &str, body: &Map<String, Value>) -> Outcome {
    find(app, id).ok_or_else(|| Failure::missing("error.plugin_missing"))?;
    let sha256 = body.get("sha256").and_then(Value::as_str);
    app.update(None, |draft| {
        let mut feature = draft.now.features.get(id).cloned().unwrap_or_default();
        app.snapshot().plugins.approve(id, sha256, &mut feature).map_err(EditError::invalid)?;
        if let Some(pin) = feature.settings.get(PIN) {
            draft.set(&["feature", id, PIN], pin)?;
        }
        draft.set(&["feature", id, "enabled"], &true.into())
    })?;
    super::live::plugin_changed(app, id);
    Ok(json!(find(app, id)))
}

pub(super) fn disable(app: &App, id: &str) -> Outcome {
    find(app, id).ok_or_else(|| Failure::missing("error.plugin_missing"))?;
    app.update(None, |draft| draft.set(&["feature", id, "enabled"], &false.into()))?;
    super::live::plugin_changed(app, id);
    Ok(json!(find(app, id)))
}

/// 删掉外部文件和它的设置，表留着。还有同名的内置插件时，设置留给内置的用。
pub(super) fn uninstall(app: &App, id: &str) -> Outcome {
    let plugin = find(app, id).ok_or_else(|| Failure::missing("error.plugin_missing"))?;
    if plugin.form != "missing" {
        let removed = app.snapshot().plugins.uninstall(id);
        removed.map_err(|why| Failure::new(StatusCode::CONFLICT, "plugin_file", why))?;
    }
    let builtin = find(app, id).is_some_and(|p| p.form == "builtin");
    app.update(None, |draft| {
        if !draft.now.features.contains_key(id) {
            return Ok(());
        }
        if builtin {
            draft.set(&["feature", id, "use"], &Value::Null)?;
            return draft.set(&["feature", id, PIN], &Value::Null);
        }
        draft.set(&["feature", id], &Value::Null)
    })?;
    super::live::plugin_changed(app, id);
    Ok(json!({}))
}

/// 上次没有正常退出，或用 `--safe` 启动之后，重新加载外部插件。
pub(super) fn resume(app: &App) -> Outcome {
    app.snapshot().plugins.resume().map_err(Failure::internal)?;
    app.update(None, |_| Ok(()))?;
    super::live::plugin_changed(app, "");
    Ok(list(app))
}

/// 价格插件关着时没有价表，也不联网。
pub(super) async fn prices(app: &App, refresh: bool) -> Outcome {
    let plugins = app.snapshot().plugins.clone();
    let all = if refresh { plugins.refresh_prices().await } else { plugins.prices().await };
    all.map_err(plugin_failed)
}

pub(super) async fn accept_prices(app: &App, args: Value) -> Outcome {
    let plugins = app.snapshot().plugins.clone();
    plugins.accept_prices(&args.to_string()).await.map_err(plugin_failed)
}

/// 防降智插件的账号清单，托盘在用。插件没开时报错说明。
pub(super) async fn guard(app: &App) -> Outcome {
    let plugins = app.snapshot().plugins.clone();
    let mut answer = plugins.action("codex-guard", "list", "{}").await.map_err(plugin_failed)?;
    // 「避开」的账号在没有别人可用时照样收请求。这要问选路，插件自己不知道。
    if let Some(items) = answer.get_mut("items").and_then(Value::as_array_mut) {
        let avoided: Vec<u32> = items
            .iter()
            .filter(|one| one["avoided"] == true)
            .filter_map(|one| one["account_id"].as_u64()?.try_into().ok())
            .collect();
        let used = app.snapshot().routes.still_used(&plugins, &avoided, crate::now_ms());
        for one in items {
            let still = one["account_id"].as_u64().is_some_and(|id| used.iter().any(|u| u64::from(*u) == id));
            one["still_used"] = still.into();
        }
    }
    Ok(answer)
}

pub(super) async fn action(app: &App, id: &str, name: &str, body: &[u8]) -> Outcome {
    let args: Value = parse(body)?;
    let plugins = app.snapshot().plugins.clone();
    plugins.action(id, name, &args.to_string()).await.map_err(plugin_failed)
}
