//! v0.1 界面用的写接口，翻译成新的配置改动。S2 换完界面后整个删掉。
use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};

use super::accounts::put_key;
use super::upstreams::last_priority;
use super::{Failure, Outcome};
use crate::App;
use crate::accounts::header_value;
use crate::config::{DEFAULT_CLIENT, EditError, Found, new_client_key, private_url};
use crate::types::Discovery;

#[derive(Deserialize)]
pub(super) struct NewChannel {
    name: String,
    base_url: String,
    key: String,
    discovery: Discovery,
}

#[derive(Deserialize)]
pub(super) struct ChannelPatch {
    name: Option<String>,
    enabled: Option<bool>,
    key: Option<String>,
    models: Option<Vec<String>>,
    aliases: Option<BTreeMap<String, String>>,
    discovery: Option<Discovery>,
    position: Option<usize>,
}

#[derive(Deserialize)]
pub(super) struct Settings {
    close_to_tray: Option<bool>,
    client_key: Option<String>,
    listen: Option<String>,
}

fn clean_key(key: &str) -> Result<String, Failure> {
    let key = key.trim();
    if key.is_empty() {
        return Err(Failure::bad("密钥不能为空"));
    }
    header_value(key).map_err(Failure::bad)?;
    Ok(key.to_owned())
}

fn found(mut discovery: Discovery, base_url: &str) -> (String, Found) {
    if discovery.base_url.is_empty() {
        discovery.base_url = base_url.trim().to_owned();
    }
    let from = discovery.base_url.clone();
    (from.clone(), Found { from, discovery: Some(discovery), hidden: Vec::new() })
}

pub(super) fn add(app: &Arc<App>, new: NewChannel) -> Outcome {
    let key = clean_key(&new.key)?;
    let name = new.name.trim().to_owned();
    if name.is_empty() {
        return Err(Failure::bad("名称不能为空"));
    }
    let (base_url, found) = found(new.discovery, &new.base_url);
    let id = app.update(None, |draft| {
        let id = draft.new_id();
        let mut fields = json!({ "name": name, "base_url": base_url, "priority": last_priority(&draft.now) });
        if private_url(&base_url) {
            fields["allow_private"] = true.into();
        }
        draft.set(&["upstream", &id.to_string()], &fields)?;
        put_key(draft, id, id, &name, &key)?;
        draft.cache.insert(id, found);
        Ok(id)
    })?;
    app.warm();
    Ok(json!({ "id": id }))
}

pub(super) fn patch(app: &Arc<App>, id: u32, patch: ChannelPatch) -> Outcome {
    let key = patch.key.as_deref().map(clean_key).transpose()?;
    let name = patch.name.map(|n| n.trim().to_owned());
    if name.as_deref() == Some("") {
        return Err(Failure::bad("名称不能为空"));
    }
    // 换了密钥或端点，旧的冷却就不作数了。
    let fresh = key.is_some() || patch.discovery.is_some();
    app.update(None, |draft| {
        let now = draft.now.clone();
        let old = now.channel(id).ok_or_else(|| EditError::Missing("渠道不存在".into()))?;
        let text = id.to_string();
        let mut set = |field: &str, value: Value| draft.set(&["upstream", &text, field], &value);
        if let Some(name) = name {
            set("name", name.into())?;
        }
        if let Some(enabled) = patch.enabled {
            set("enabled", enabled.into())?;
        }
        if let Some(aliases) = patch.aliases {
            set("aliases", if aliases.is_empty() { Value::Null } else { json!(aliases) })?;
        }
        if let Some(discovery) = patch.discovery {
            let (base_url, found) = found(discovery, &old.base_url);
            set("base_url", base_url.into())?;
            // 重新探测的结果盖过以前手选的模型。
            set("models", Value::Null)?;
            draft.cache.insert(id, Found { hidden: old.hidden.clone(), ..found });
        }
        if let Some(models) = patch.models {
            draft.set(&["upstream", &text, "models"], &json!(models))?;
        }
        if let Some(key) = key {
            match old.accounts.first() {
                Some(a) => draft.set(&["upstream", &text, "account", &a.id.to_string(), "secret"], &key.into())?,
                None => {
                    let account = draft.new_id();
                    put_key(draft, id, account, &old.name, &key)?;
                }
            }
        }
        if let Some(position) = patch.position {
            let mut order: Vec<u32> = now.channels.iter().map(|c| c.id).filter(|other| *other != id).collect();
            order.insert(position.min(order.len()), id);
            for (priority, id) in (0u16..).zip(order) {
                draft.set(&["upstream", &id.to_string(), "priority"], &priority.into())?;
            }
        }
        Ok(())
    })?;
    if fresh {
        reset(app, id)?;
    }
    app.warm();
    Ok(json!({}))
}

pub(super) fn reset(app: &App, channel: u32) -> Outcome {
    for account in app.pool.views(channel) {
        app.pool.reset(account.id);
    }
    Ok(json!({}))
}

pub(super) fn settings(app: &App, patch: Settings) -> Outcome {
    let key = match patch.client_key.as_deref() {
        None => None,
        Some("regenerate") => Some(new_client_key().map_err(Failure::internal)?),
        Some(_) => return Err(Failure::bad("client_key 只接受 regenerate")),
    };
    let changed = app.update(None, |draft| {
        if let Some(close_to_tray) = patch.close_to_tray {
            draft.set(&["window", "close_to_tray"], &close_to_tray.into())?;
        }
        if let Some(key) = key {
            draft.set(&["client", DEFAULT_CLIENT, "key"], &key.into())?;
        }
        let Some(listen) = patch.listen else { return Ok(false) };
        let changed = listen != draft.now.listen;
        draft.set(&["server", "listen"], &listen.into())?;
        Ok(changed)
    })?;
    Ok(json!({ "restart_required": changed }))
}
