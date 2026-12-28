//! 站点整站导入：看一眼、导入、同步。每个分组是一个普通渠道，站点只记“分组对哪个渠道”。
use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Failure, Outcome, accounts, upstreams};
use crate::App;
use crate::channels::discover::normalize;
use crate::channels::sites::{self, Site};
use crate::config::{EditError, private_url};
use crate::said::Said;
use crate::types::{ImportReport, Secret};

#[derive(Deserialize)]
pub(super) struct Ask {
    base_url: String,
    /// 账号或邮箱。空着时 `secret` 是访问令牌。
    #[serde(default)]
    user: String,
    secret: String,
    /// 旧版 new-api 用令牌时要的用户编号。
    user_id: Option<u64>,
    /// 只导入这些分组，不写就是全部。
    #[serde(default)]
    groups: Vec<String>,
}

/// 回给界面的原因里不能带密码和令牌。
fn hidden(app: &App, why: Said, secret: &str) -> Said {
    app.secrets.mask_said(why, &[secret.to_owned()])
}

async fn open(app: &App, base: &str, user: &str, user_id: Option<u64>, secret: &str) -> Result<Site, Failure> {
    // 用户自己填的内网地址，等于已经允许。
    let client = app.upstreams.client(&app.config().proxy, private_url(base)).map_err(Failure::upstream)?;
    let site = sites::connect(client, base, user, user_id, secret).await;
    site.map_err(|why| Failure::upstream(hidden(app, why, secret)))
}

/// 导入过的站点。不带密码和令牌。
pub(super) fn list(app: &App) -> Value {
    let config = app.config();
    let items: Vec<Value> = config
        .sites
        .iter()
        .map(|s| json!({ "id": s.id, "kind": s.kind, "base_url": s.base_url, "user": s.user, "groups": s.groups }))
        .collect();
    json!({ "items": items })
}

pub(super) async fn look(app: &App, ask: Ask) -> Outcome {
    let (base, _) = normalize(&ask.base_url).map_err(Failure::bad)?;
    let secret = ask.secret.trim();
    let site = open(app, &base, ask.user.trim(), ask.user_id, secret).await?;
    let fail = |why| Failure::upstream(hidden(app, why, secret));
    let groups = site.groups().await.map_err(fail)?;
    let tokens = site.tokens(&groups).await.map_err(fail)?;
    let mut all = Vec::with_capacity(groups.len());
    for group in &groups {
        let models = site.models(&group.name).await.map_err(fail)?;
        let keys = tokens.iter().filter(|t| t.group == group.name).count();
        all.push(json!({
            "name": group.name, "description": group.description, "ratio": group.ratio,
            "models": models, "keys": keys,
        }));
    }
    Ok(json!({ "kind": site.kind, "base_url": base, "groups": all }))
}

/// 建好的渠道马上记进站点；一个分组不成不影响别的，原因放在 `skipped`。
pub(super) async fn import(app: &Arc<App>, ask: Ask) -> Outcome {
    let (base, host) = normalize(&ask.base_url).map_err(Failure::bad)?;
    let (user, secret) = (ask.user.trim(), ask.secret.trim());
    if secret.is_empty() {
        return Err(Failure::bad(Said::new("error.key_missing")));
    }
    if app.config().sites.iter().any(|s| s.base_url == base && s.user == user) {
        return Err(Failure::bad(Said::new("site.exists")));
    }
    let site = open(app, &base, user, ask.user_id, secret).await?;
    let fail = |why| Failure::upstream(hidden(app, why, secret));
    let groups = site.groups().await.map_err(fail)?;
    let tokens = site.tokens(&groups).await.map_err(fail)?;
    let mut made = BTreeMap::new();
    let mut skipped = Vec::new();
    for group in groups.iter().filter(|g| ask.groups.is_empty() || ask.groups.contains(&g.name)) {
        let key = match site.key_for(&groups, &tokens, group).await {
            Ok(key) => key,
            Err(why) => {
                skipped.push(json!({ "group": group.name, "why": hidden(app, why, secret) }));
                continue;
            }
        };
        let fields = Map::from_iter([
            ("name".to_owned(), Value::from(format!("{host} · {}", group.name))),
            ("base_url".to_owned(), Value::from(base.as_str())),
            ("keys".to_owned(), Value::from(key)),
        ]);
        match upstreams::add(app, fields) {
            Ok(channel) => {
                // 渠道建成了但密钥没收下，也要说出来。
                if let Some(why) = channel["accounts"]["rejected"][0].get(1) {
                    skipped.push(json!({ "group": group.name, "why": why }));
                }
                made.insert(group.name.clone(), channel["id"].clone());
            }
            Err(why) => skipped.push(json!({ "group": group.name, "why": why.say })),
        }
    }
    if made.is_empty() {
        return Ok(json!({ "id": null, "channels": made, "skipped": skipped }));
    }
    let id = app.update(None, |draft| {
        let id = draft.new_id();
        let name = format!("site.{id}");
        draft.keep(name.clone(), Secret::ApiKey(secret.to_owned()));
        let mut entry = json!({
            "kind": site.kind, "base_url": base, "user": user,
            "secret": format!("secret:{name}"), "groups": made,
        });
        if let Some(user_id) = ask.user_id {
            entry["user_id"] = user_id.into();
        }
        draft.set(&["site", &id.to_string()], &entry)?;
        Ok(id)
    })?;
    Ok(json!({ "id": id, "channels": made, "skipped": skipped }))
}

/// 对一遍上游：没了的分组停用渠道，没了的密钥停用账号并补一把。什么都不删。
pub(super) async fn sync(app: &Arc<App>, id: u32) -> Outcome {
    let config = app.config();
    let saved = config.sites.iter().find(|s| s.id == id).ok_or_else(|| Failure::missing("error.site_missing"))?;
    let Some(Secret::ApiKey(secret)) = app.secrets.resolve(&saved.secret) else {
        return Err(Failure::bad(Said::new("error.key_lost")));
    };
    let site = open(app, &saved.base_url, &saved.user, saved.user_id, &secret).await?;
    let fail = |why| Failure::upstream(hidden(app, why, &secret));
    let groups = site.groups().await.map_err(fail)?;
    let tokens = site.tokens(&groups).await.map_err(fail)?;
    let (mut disabled, mut rekeyed, mut deleted, mut skipped) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (name, &channel_id) in &saved.groups {
        let Some(channel) = config.channel(channel_id) else {
            deleted.push(name);
            continue;
        };
        let Some(group) = groups.iter().find(|g| g.name == *name) else {
            if channel.enabled {
                app.update(None, |draft| draft.set(&["upstream", &channel_id.to_string(), "enabled"], &false.into()))?;
                disabled.push(name);
            }
            continue;
        };
        let have: Vec<(u32, String)> = channel
            .accounts
            .iter()
            .filter_map(|a| match app.secrets.resolve(&a.secret)? {
                Secret::ApiKey(key) => Some((a.id, key)),
                Secret::OAuth(_) => None,
            })
            .collect();
        let mut alive = false;
        let mut broken = None;
        for token in tokens.iter().filter(|t| t.group == *name) {
            match site.key(token).await {
                Ok(key) => alive = have.iter().any(|(_, old)| *old == key),
                Err(why) => broken = Some(why),
            }
            if alive {
                break;
            }
        }
        if alive {
            continue;
        }
        // 有密钥没读到时不能断定旧的没了。
        let key = match broken {
            Some(why) => Err(why),
            None => site.key_for(&groups, &tokens, group).await,
        };
        match key {
            Ok(key) => {
                let mut report = ImportReport::default();
                app.update(None, |draft| {
                    for (account, _) in &have {
                        let path = ["upstream", &channel_id.to_string(), "account", &account.to_string(), "enabled"];
                        draft.set(&path, &false.into())?;
                    }
                    accounts::paste(app, draft, channel_id, &key, &mut report)?;
                    // 新密钥收不下就整个不改，旧账号照旧。
                    match report.rejected.first() {
                        Some((_, why)) => Err(EditError::Invalid(why.clone())),
                        None => Ok(()),
                    }
                })?;
                rekeyed.push(name);
            }
            Err(why) => skipped.push(json!({ "group": name, "why": hidden(app, why, &secret) })),
        }
    }
    let new: Vec<&str> = groups.iter().map(|g| g.name.as_str()).filter(|g| !saved.groups.contains_key(*g)).collect();
    app.warm();
    Ok(json!({
        "disabled": disabled, "rekeyed": rekeyed, "deleted_here": deleted, "new": new, "skipped": skipped,
    }))
}
