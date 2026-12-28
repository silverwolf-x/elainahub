//! `GET /api/state`：界面一次拿全的数据。里面没有任何密钥。
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::{hidden, upstreams};
use crate::accounts::key_tail;
use crate::config::{Channel, Role};
use crate::discover;
use crate::route::bare;
use crate::types::{ChannelView, Quota, Secret};
use crate::upstream::mask_proxy;
use crate::{App, Snapshot, sqlite};

pub(super) fn channel(app: &App, channel: &Channel) -> ChannelView {
    let accounts = app.pool.views(channel.id);
    let mut discovery = channel.discovery.clone();
    for window in accounts.iter().flat_map(|a| &a.windows) {
        let value = format!("{:.0}%", f64::from(window.used_permille) / 10.0);
        match discovery.quota.iter_mut().find(|q| q.label == window.label) {
            Some(q) => q.value = value,
            None => discovery.quota.push(Quota { label: window.label.clone(), value }),
        }
    }
    let hidden = channel.hidden.iter().map(|check| {
        let today = accounts.iter().find(|a| a.id == check.account).map_or(0, |a| a.requests);
        hidden::view(check, today)
    });
    ChannelView {
        id: channel.id,
        name: channel.name.clone(),
        enabled: channel.enabled,
        priority: channel.priority,
        weight: channel.weight,
        strategy: channel.strategy,
        sticky: channel.sticky,
        proxy: mask_proxy(&channel.proxy),
        discovery,
        aliases: channel.aliases.clone(),
        base_url: channel.base_url.clone(),
        preset: channel.preset.clone(),
        allow_private: channel.allow_private,
        hidden: hidden.collect(),
        check: app.checks().get(&channel.id).cloned(),
        accounts,
    }
}

fn clients(app: &App) -> Vec<Value> {
    let config = app.config();
    let view = |c: &crate::config::ClientConfig| {
        let key = match app.secrets.resolve(&c.key) {
            Some(Secret::ApiKey(key)) => Some(key),
            _ => None,
        };
        json!({
            "id": c.id,
            "models": c.models,
            "enabled": c.enabled,
            "role": if c.role == Role::Detector { "detector" } else { "inference" },
            "key_tail": key.as_deref().map(key_tail).unwrap_or_default(),
            // false 时密钥解不开，要重新生成。
            "usable": key.is_some(),
        })
    };
    config.clients.iter().map(view).collect()
}

/// 归好类的和没归类的模型名。默认规则只列渠道里有的，不然几百条全是空的。
fn names(snapshot: &Snapshot) -> (Vec<Value>, Vec<Value>) {
    let index = &snapshot.routes.index;
    let mut members: Vec<Vec<Value>> = vec![Vec::new(); index.rules.len()];
    let mut loose: BTreeMap<&str, BTreeSet<u32>> = BTreeMap::new();
    for channel in &snapshot.config.channels {
        for model in channel.discovery.models.iter().map(|model| bare(model)) {
            match index.find(model) {
                Some(at) => members[at].push(json!({ "channel_id": channel.id, "model": model })),
                None => {
                    loose.entry(model).or_default().insert(channel.id);
                }
            }
        }
    }
    let rules =
        index.rules.iter().zip(members).filter(|(rule, members)| rule.changed || !rule.enabled || !members.is_empty());
    let names = rules.map(|(rule, members)| {
        json!({
            "official": &*rule.official,
            "vendor": rule.vendor,
            "pattern": rule.pattern,
            "builtin": rule.builtin,
            "changed": rule.changed,
            "enabled": rule.enabled,
            "members": members,
        })
    });
    let unnamed = loose.into_iter().map(
        |(model, channel_ids)| json!({ "model": model, "channel_ids": channel_ids, "enabled": !index.is_off(model) }),
    );
    (names.collect(), unnamed.collect())
}

/// 概览的数字，实时接口也推这一份。
pub(super) fn totals(app: &App) -> Value {
    let counters = app.store.counters();
    json!({
        "dropped": counters.dropped,
        "write_errors": counters.write_errors,
        "truncated_bytes": counters.truncated_bytes,
        "disk_bytes": counters.disk_bytes,
        "stats": app.store.stats(),
    })
}

pub(super) fn state(app: &App) -> Value {
    let snapshot = app.snapshot();
    let config = &snapshot.config;
    let (names, unnamed) = names(&snapshot);
    let preset = |p: &discover::Preset| {
        json!({
            "id": p.id,
            "name": p.name,
            "base_url": p.base_url,
            "allow_private": p.allow_private,
            "logins": upstreams::logins(&p.id),
        })
    };
    let channels: Vec<ChannelView> = config.channels.iter().map(|c| channel(app, c)).collect();
    let mut state = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "revision": config.revision,
        "language": config.language,
        "listen": config.listen,
        // 实际监听的地址。和 listen 不同说明端口被占，或改了还没重启。
        "address": app.addr.to_string(),
        "allowed_hosts": config.allowed_hosts,
        "proxy": mask_proxy(&config.proxy),
        "replay_unknown": config.replay_unknown,
        "close_to_tray": config.close_to_tray,
        "storage": config.storage,
        "uptime_s": app.started.elapsed().as_secs(),
        "sqlite": sqlite::version(),
        "data_dir": app.data_dir.display().to_string(),
        "presets": discover::presets().iter().map(preset).collect::<Vec<_>>(),
        "channels": channels,
        "clients": clients(app),
        "models": config.models,
        "names": names,
        "unnamed": unnamed,
        "plugins": app.snapshot().plugins.listed(),
        "plugins_paused": app.snapshot().plugins.paused(),
        "banners": app.notices.list(),
    });
    if let (Some(all), Value::Object(totals)) = (state.as_object_mut(), totals(app)) {
        all.extend(totals);
    }
    state
}
