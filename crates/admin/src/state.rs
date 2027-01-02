//! `GET /api/state`：界面一次拿全的数据。里面没有任何密钥。
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::{hidden, sites, upstreams};
use base::accounts::{key_tail, official_anthropic};
use base::channels::discover;
use base::config::{Channel, Role};
use base::forward::upstream::mask_proxy;
use base::routing::route::bare;
use base::types::{ChannelView, Secret, SpendView};
use base::{App, Snapshot};

pub(super) fn channel(app: &App, channel: &Channel) -> ChannelView {
    let accounts = app.pool.views(channel);
    ChannelView {
        id: channel.id,
        name: channel.name.clone(),
        enabled: channel.own_enabled,
        strategy: channel.strategy,
        sticky: channel.sticky,
        websocket: channel.websocket,
        own_strategy: channel.own_strategy,
        own_sticky: channel.own_sticky,
        own_stream_timeout: channel.own_stream_timeout,
        own_first_timeout: channel.own_first_timeout,
        retry_codes: channel.retry_codes.to_string(),
        proxy: mask_proxy(&channel.proxy),
        discovery: discover::shown(channel),
        models_written: channel.models_written,
        web_search: channel.web_search.clone(),
        aliases: channel.aliases.clone(),
        base_url: channel.base_url.clone(),
        preset: channel.preset.clone(),
        compact: channel.compact,
        allow_private: channel.allow_private,
        hidden: channel.hidden.iter().map(hidden::view).collect(),
        check: app.checks().get(&channel.id).cloned(),
        accounts,
        spend: official_anthropic(channel).then(|| SpendView {
            has_key: !channel.spend.admin_key.is_empty(),
            credit: channel.spend.credit,
            credit_day: channel.spend.credit_day,
            credit_since: channel.spend.credit_since.clone(),
        }),
    }
}

fn clients(app: &App) -> Vec<Value> {
    let config = app.config();
    let view = |c: &base::config::ClientConfig| {
        let key = match app.secrets.resolve(&c.key) {
            Some(Secret::ApiKey(key)) => Some(key),
            _ => None,
        };
        json!({
            "id": c.id,
            "models": c.models,
            "codex_profile": c.codex_profile,
            "enabled": c.enabled,
            "role": if c.role == Role::Detector { "detector" } else { "inference" },
            "key_tail": key.as_deref().map(key_tail).unwrap_or_default(),
            // false 时密钥解不开，要重新生成。
            "usable": key.is_some(),
        })
    };
    config.clients.iter().map(view).collect()
}

/// 归好类的和没归类的模型名，和它们一共几个。默认规则只列渠道里有的，不然几百条全是空的。
fn names(snapshot: &Snapshot) -> (Vec<Value>, Vec<Value>, usize) {
    let index = &snapshot.routes.index;
    let mut members: Vec<Vec<Value>> = vec![Vec::new(); index.rules.len()];
    // 渠道照配置里的先后放进去，重复的只会挨着。
    let mut loose: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
    let live = snapshot.plugins.live_catalog();
    let live = snapshot.config.channels.iter().map(|channel| if live { snapshot.routes.live_names(channel.id) } else { BTreeSet::new() });
    let live: Vec<_> = live.collect();
    for (channel, live) in snapshot.config.channels.iter().zip(&live) {
        // 能请求到的名字都要在页面上，不然开了限制模型没处打开：实时目录里的和不带通配的别名也算。
        let listed = discover::listed_models(channel);
        let live = live.iter().filter(|name| !listed.contains(name));
        let aliases = channel.aliases.keys().filter(|name| !name.ends_with('*') && !listed.contains(name));
        for model in listed.iter().chain(live).chain(aliases).map(|model| bare(model)) {
            match index.find(model) {
                Some(at) => {
                    let effort = index.effort(model);
                    members[at].push(json!({ "channel_id": channel.id, "model": model, "effort": effort }));
                }
                None => {
                    let ids = loose.entry(model).or_default();
                    if ids.last() != Some(&channel.id) {
                        ids.push(channel.id);
                    }
                }
            }
        }
    }
    let total = loose.len() + members.iter().filter(|members| !members.is_empty()).count();
    let rules =
        index.rules.iter().zip(members).filter(|(rule, members)| rule.changed || rule.set.is_some() || !members.is_empty());
    let mut rules: Vec<_> = rules.collect();
    // 新发布的在前，没有日期的在最后，同一天的保持名字顺序。只排给页面看的。O(n log n)。
    rules.sort_by(|(a, _), (b, _)| b.released().cmp(&a.released()));
    let names = rules.into_iter().map(|(rule, members)| {
        json!({
            "official": &*rule.official,
            "vendor": rule.vendor,
            "about": rule.card(),
            "pattern": rule.pattern,
            "builtin": rule.builtin,
            "changed": rule.changed,
            "enabled": rule.enabled,
            "members": members,
        })
    });
    let unnamed = loose.into_iter().map(
        |(model, channel_ids)| {
            let (enabled, unsplit) = (!index.is_off(model), index.is_unsplit(model));
            json!({ "model": model, "channel_ids": channel_ids, "enabled": enabled, "unsplit": unsplit })
        },
    );
    (names.collect(), unnamed.collect(), total)
}

/// 概览的数字，实时接口也推这一份。
pub(super) fn totals(app: &App) -> Value {
    let counters = app.store.counters();
    json!({
        "dropped": counters.dropped,
        "write_errors": counters.write_errors,
        "truncated_bytes": counters.truncated_bytes,
        "disk_bytes": counters.disk_bytes,
    })
}

pub(super) fn state(app: &App) -> Value {
    let snapshot = app.snapshot();
    let config = &snapshot.config;
    let (names, unnamed, total) = names(&snapshot);
    let (exposed, _) = snapshot.routes.listed(None, snapshot.plugins.live_catalog());
    let custom = config.models.iter().filter(|model| exposed.binary_search(&model.name).is_ok()).count();
    let preset = |p: &discover::Preset| {
        json!({
            "id": p.id,
            "name": p.name_in(&config.language),
            "base_url": p.base_url,
            "allow_private": p.allow_private,
            "logins": upstreams::logins(&p.id),
        })
    };
    let channels: Vec<ChannelView> = config.channels.iter().map(|c| channel(app, c)).collect();
    let mut state = json!({
        "version": base::embedded().version,
        "revision": config.revision,
        "language": config.language,
        "listen": config.listen,
        // 实际监听的地址。和 listen 不同说明端口被占，或改了还没重启。
        "address": app.addr.to_string(),
        "allowed_hosts": config.allowed_hosts,
        "proxy": mask_proxy(&config.proxy),
        "restrict_models": config.restrict_models,
        "sticky_minutes": config.sticky_minutes,
        "quota_percent": config.quota_percent,
        "headers": {
            "enabled": config.headers.enabled,
            "keep_days": config.headers.keep_days,
        },
        "retry_empty": config.retry_empty,
        "retry_search": config.retry_search,
        "image_base_url": config.image_base_url,
        "max_body_mb": config.max_body_mb,
        "max_total_body_mb": config.max_total_body_mb,
        "wait_timeout": config.wait_timeout,
        "max_tries": config.max_tries,
        "max_same_channel_retries": config.max_same_channel_retries,
        "retry_delay_ms": config.retry_delay_ms,
        "auto_disable_times": config.auto_disable_times,
        "stream_timeout": config.stream_timeout,
        "first_timeout": config.first_timeout,
        "stream_header_after": config.stream_header_after,
        "stream_keepalive": config.stream_keepalive,
        "stream_preamble_idle": config.stream_preamble_idle,
        "stream_progress_timeout": config.stream_progress_timeout,
        "strategy": config.strategy,
        "sticky": config.sticky,
        "close_to_tray": config.close_to_tray,
        "storage": config.storage,
        "data_dir": app.data_dir.display().to_string(),
        "presets": discover::presets().iter().map(preset).collect::<Vec<_>>(),
        "channels": channels,
        "sites": sites::items(app, config),
        "clients": clients(app),
        "models": config.models,
        "names": names,
        "unnamed": unnamed,
        // 和 /v1/models 同一份名单的个数，其中自定义的几个，上游共有几个名字。
        "exposed": { "n": exposed.len(), "custom": custom, "total": total },
        "plugins": app.snapshot().plugins.listed(),
        "banners": app.notices.list(),
    });
    if let (Some(all), Value::Object(totals)) = (state.as_object_mut(), totals(app)) {
        all.extend(totals);
    }
    state
}
