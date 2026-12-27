//! `GET /api/state`：界面一次拿全的数据。里面没有任何密钥。
use serde_json::{Value, json};

use super::hidden;
use crate::config::{Channel, Role};
use crate::discover;
use crate::types::{AccountStatus, ChannelView, Quota, Secret};
use crate::{App, now_ms, sqlite};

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
    let first = accounts.first();
    let (cooldown_s, cooldown_reason) = match first.map(|a| &a.status) {
        Some(AccountStatus::Cooling { until_ms, reason, .. }) => {
            let left = (until_ms - now_ms()).max(0);
            (u32::try_from((left + 999) / 1000).unwrap_or(u32::MAX), reason.clone())
        }
        Some(AccountStatus::NeedsLogin { reason }) => (0, reason.clone()),
        _ => (0, String::new()),
    };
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
        proxy: without_password(&channel.proxy),
        discovery,
        aliases: channel.aliases.clone(),
        base_url: channel.base_url.clone(),
        preset: channel.preset.clone(),
        allow_private: channel.allow_private,
        price_permille: channel.price_permille,
        hidden: hidden.collect(),
        key_tail: first.map(|a| a.key_tail.clone()).unwrap_or_default(),
        cooldown_s,
        cooldown_reason,
        recent: first.and_then(|a| app.pool.get(a.id)).map(|a| a.recent()).unwrap_or_default(),
        accounts,
    }
}

/// 代理网址去掉账号和密码。
fn without_password(url: &str) -> String {
    match url.split_once("://").and_then(|(scheme, rest)| Some((scheme, rest.rsplit_once('@')?.1))) {
        Some((scheme, host)) => format!("{scheme}://{host}"),
        None => url.to_owned(),
    }
}

/// 末 4 位。太短的密钥一位都不给。
fn tail(key: &str) -> String {
    let count = key.chars().count();
    if count < 12 { String::new() } else { key.chars().skip(count - 4).collect() }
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
            "key_tail": key.as_deref().map(tail).unwrap_or_default(),
            // false 时密钥解不开，要重新生成。
            "usable": key.is_some(),
        })
    };
    config.clients.iter().map(view).collect()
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
    let config = app.config();
    let preset = |p: &discover::Preset| {
        json!({
            "id": p.id,
            "name": p.name,
            "base_url": p.base_url,
            "allow_private": p.allow_private,
        })
    };
    let channels: Vec<ChannelView> = config.channels.iter().map(|c| channel(app, c)).collect();
    let mut state = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "revision": config.revision,
        "listen": config.listen,
        // 实际监听的地址。和 listen 不同说明端口被占，或改了还没重启。
        "address": app.addr.to_string(),
        "allowed_hosts": config.allowed_hosts,
        "proxy": without_password(&config.proxy),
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
        "plugins": app.snapshot().plugins.views(),
        "plugins_paused": app.snapshot().plugins.paused(),
        "banners": app.notices.list(),
    });
    if let (Some(all), Value::Object(totals)) = (state.as_object_mut(), totals(app)) {
        all.extend(totals);
    }
    state
}
