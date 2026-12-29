//! 站点整站导入：看一眼、导入、同步。每个分组是一个普通渠道，站点只记“分组对哪个渠道”。
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::{JoinError, JoinSet};

use super::{Failure, Outcome, accounts};
use crate::App;
use crate::channels::discover::normalize;
use crate::channels::sites::{self, Site};
use crate::config::{Config, EditError, private_url};
use crate::said::Said;
use crate::types::{ImportReport, Importing, Secret};

/// 导入时同时向站点要几把密钥。没有密钥的分组要先建一把，真实站点上约 3 秒一个。
const KEYS_AT_ONCE: usize = 4;
/// 列分组时同时问几个分组的模型。只读，比建密钥宽一些。
const LOOKS_AT_ONCE: usize = 8;

#[derive(Deserialize)]
pub(super) struct Ask {
    /// 导过的站点，用存好的地址和密码。给了它，下面四项都不看。
    id: Option<u32>,
    #[serde(default)]
    base_url: String,
    /// 账号或邮箱。空着时 `secret` 是访问令牌。
    #[serde(default)]
    user: String,
    #[serde(default)]
    secret: String,
    /// 旧版 new-api 用令牌时要的用户编号。
    user_id: Option<u64>,
    /// 只导入这些分组，不写就是全部。
    #[serde(default)]
    groups: BTreeSet<String>,
}

/// 登录一个站点要的东西。
struct Login {
    base: String,
    user: String,
    user_id: Option<u64>,
    secret: String,
}

fn saved(app: &App, id: u32) -> Result<Login, Failure> {
    let config = app.config();
    let site = config.sites.iter().find(|s| s.id == id).ok_or_else(|| Failure::missing("error.site_missing"))?;
    let Some(Secret::ApiKey(secret)) = app.secrets.resolve(&site.secret) else {
        return Err(Failure::bad(Said::new("error.key_lost")));
    };
    Ok(Login { base: site.base_url.clone(), user: site.user.clone(), user_id: site.user_id, secret })
}

fn login(app: &App, ask: &Ask) -> Result<Login, Failure> {
    if let Some(id) = ask.id {
        return saved(app, id);
    }
    let (base, _) = normalize(&ask.base_url).map_err(Failure::bad)?;
    let secret = ask.secret.trim().to_owned();
    if secret.is_empty() {
        return Err(Failure::bad(Said::new("error.key_missing")));
    }
    Ok(Login { base, user: ask.user.trim().to_owned(), user_id: ask.user_id, secret })
}

/// 同一个站点、同一个账号导过的那条：编号，和渠道还在的分组。
fn imported(config: &Config, login: &Login) -> Option<(u32, BTreeMap<String, u32>)> {
    let site = config.sites.iter().find(|s| s.base_url == login.base && s.user == login.user)?;
    let alive = site.groups.iter().filter(|(_, channel)| config.channel(**channel).is_some());
    Some((site.id, alive.map(|(group, channel)| (group.clone(), *channel)).collect()))
}

/// 回给界面的原因里不能带密码和令牌。
fn hidden(app: &App, why: Said, secret: &str) -> Said {
    app.secrets.mask_said(why, &[secret.to_owned()])
}

pub(super) fn crashed(e: JoinError) -> Failure {
    Failure::internal(Said::new("site.crashed").with("detail", e.to_string()))
}

async fn open(app: &App, login: &Login) -> Result<Site, Failure> {
    // 用户自己填的内网地址，等于已经允许。
    let client = app.upstreams.client(&app.config().proxy, private_url(&login.base)).map_err(Failure::upstream)?;
    let site = sites::connect(client, &login.base, &login.user, login.user_id, &login.secret).await;
    site.map_err(|why| Failure::upstream(hidden(app, why, &login.secret)))
}

/// 对每个编号做一件事，同时最多 `limit` 件；`go` 回假以后不再开新的，已经开的做完。
async fn each<T, F>(
    list: Vec<usize>,
    limit: usize,
    go: impl Fn() -> bool,
    run: impl Fn(usize) -> F,
    done: impl Fn(usize, &T),
) -> Result<BTreeMap<usize, T>, Failure>
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let mut waiting = list.into_iter();
    let mut asking = JoinSet::new();
    let mut all = BTreeMap::new();
    loop {
        while asking.len() < limit && go() {
            let Some(at) = waiting.next() else { break };
            let job = run(at);
            asking.spawn(async move { (at, job.await) });
        }
        let Some(one) = asking.join_next().await else { return Ok(all) };
        let (at, got) = one.map_err(crashed)?;
        done(at, &got);
        all.insert(at, got);
    }
}

/// 导入过的站点，和正在导入的进度。不带密码和令牌。
pub(super) fn list(app: &App) -> Value {
    let config = app.config();
    let items: Vec<Value> = config
        .sites
        .iter()
        .map(|s| json!({ "id": s.id, "kind": s.kind, "base_url": s.base_url, "user": s.user, "groups": s.groups }))
        .collect();
    json!({ "items": items, "importing": *app.importing() })
}

/// 不再要新的密钥，已经拿到的照样存成渠道。
pub(super) fn stop(app: &App) -> Value {
    if let Some(now) = &mut *app.importing() {
        now.stop = true;
    }
    json!({})
}

pub(super) async fn look(app: &App, ask: Ask) -> Outcome {
    let login = login(app, &ask)?;
    let site = open(app, &login).await?;
    let fail = |why| Failure::upstream(hidden(app, why, &login.secret));
    let groups = site.groups().await.map_err(fail)?;
    let tokens = site.tokens(&groups).await.map_err(fail)?;
    let have = imported(&app.config(), &login).map(|(_, groups)| groups).unwrap_or_default();
    let shared = Arc::new((site, groups));
    let ask = |at: usize| {
        let shared = shared.clone();
        async move { shared.0.models(&shared.1[at].name).await }
    };
    let models = each((0..shared.1.len()).collect(), LOOKS_AT_ONCE, || true, ask, |_, _| ()).await?;
    let mut all = Vec::with_capacity(models.len());
    for (at, models) in models {
        let group = &shared.1[at];
        let keys = tokens.iter().filter(|t| t.group == group.name).count();
        all.push(json!({
            "name": group.name, "description": group.description, "ratio": group.ratio,
            "models": models.map_err(fail)?, "keys": keys, "channel": have.get(&group.name),
        }));
    }
    Ok(json!({ "kind": shared.0.kind, "base_url": login.base, "groups": all }))
}

/// 占着“正在导入”，同时只许一个。放手就清掉，出错和崩溃也一样。
struct Busy(Arc<App>);

impl Busy {
    fn start(app: &Arc<App>) -> Result<Busy, Failure> {
        let mut now = app.importing();
        if now.is_some() {
            return Err(Failure::bad(Said::new("site.importing")));
        }
        *now = Some(Importing::default());
        Ok(Busy(app.clone()))
    }

    fn set(&self, change: impl FnOnce(&mut Importing)) {
        if let Some(now) = &mut *self.0.importing() {
            change(now);
        }
    }

    fn stopped(&self) -> bool {
        self.0.importing().as_ref().is_some_and(|now| now.stop)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        *self.0.importing() = None;
    }
}

/// 先把各分组的密钥拿齐，再把站点和渠道一次写进配置。中途断了什么都不留，再导一次会用上已建好的密钥。
/// 导过的站点接着导进原来那条，已经有渠道的分组跳过。一个分组不成不影响别的，原因放在 `skipped`。
/// 写盘一次；new-api 缺的密钥全建完才重新列一次，请求数 O(分组数 + 密钥数 / 每页条数)。
pub(super) async fn import(app: Arc<App>, ask: Ask) -> Outcome {
    let busy = Busy::start(&app)?;
    let login = login(&app, &ask)?;
    // 带端口，同一台机器上的两个站点才分得开。
    let host = login.base.split('/').nth(2).unwrap_or(&login.base).to_owned();
    let site = open(&app, &login).await?;
    let fail = |why| Failure::upstream(hidden(&app, why, &login.secret));
    let groups = site.groups().await.map_err(fail)?;
    let tokens = site.tokens(&groups).await.map_err(fail)?;
    let have = imported(&app.config(), &login).map(|(_, groups)| groups).unwrap_or_default();
    let keyed: BTreeSet<&str> = tokens.iter().map(|t| t.group.as_str()).collect();
    let wanted = |name: &String| (ask.groups.is_empty() || ask.groups.contains(name)) && !have.contains_key(name);
    let (ready, missing): (Vec<usize>, Vec<usize>) = (0..groups.len())
        .filter(|&at| wanted(&groups[at].name))
        .partition(|&at| keyed.contains(groups[at].name.as_str()));
    busy.set(|now| now.total = ready.len() + missing.len());
    let site = Arc::new((site, groups));

    let make = |at: usize| {
        let site = site.clone();
        async move { site.0.make(&site.1[at]).await }
    };
    let made = each(missing, KEYS_AT_ONCE, || !busy.stopped(), make, |_, got| {
        busy.set(|now| {
            now.done += 1;
            now.failed += usize::from(got.is_err());
        });
    })
    .await?;
    // 按分组原来的次序放，渠道的先后就是它。
    let mut keys: BTreeMap<usize, Result<String, Said>> = BTreeMap::new();
    let mut reading = Vec::new();
    for (at, got) in made {
        match got.transpose() {
            Some(key) => drop(keys.insert(at, key)),
            None => reading.push(at),
        }
    }
    let fresh = if reading.is_empty() { tokens } else { site.0.tokens(&site.1).await.map_err(fail)? };
    // 叫停以前建好的，密钥还是要读回来，不然站点上白多一把。
    let halted = busy.stopped();
    let counted: BTreeSet<usize> = reading.iter().copied().collect();
    if !halted {
        reading.extend(ready);
    }
    let fresh = Arc::new(fresh);
    let read = |at: usize| {
        let (site, tokens) = (site.clone(), fresh.clone());
        async move { site.0.key_in(&tokens, &site.1[at].name).await }
    };
    keys.extend(
        each(reading, KEYS_AT_ONCE, || halted || !busy.stopped(), read, |at, got| {
            busy.set(|now| {
                now.done += usize::from(!counted.contains(&at));
                now.failed += usize::from(got.is_err());
            });
        })
        .await?,
    );

    let mut skipped = Vec::new();
    let mut skip = |group: &str, why| skipped.push(json!({ "group": group, "why": hidden(&app, why, &login.secret) }));
    let mut ready = Vec::new();
    for (at, key) in keys {
        match key {
            Ok(key) => ready.push((&site.1[at].name, key)),
            Err(why) => skip(&site.1[at].name, why),
        }
    }
    if ready.is_empty() {
        return Ok(json!({ "id": null, "channels": {}, "skipped": skipped }));
    }
    let (id, made) = app.update(None, |draft| {
        let mut made = BTreeMap::new();
        for (group, key) in ready {
            let channel = draft.new_id();
            let number = channel.to_string();
            let mut fields = json!({ "name": draft.free_name(&format!("{group} · {host}")), "base_url": login.base });
            if private_url(&login.base) {
                fields["allow_private"] = true.into();
            }
            draft.set(&["upstream", &number], &fields)?;
            let mut report = ImportReport::default();
            accounts::paste(&app, draft, (channel, accounts::family("", &login.base)), &key, &mut report)?;
            // 密钥没收下的渠道用不了，不留。
            if let Some((_, why)) = report.rejected.pop() {
                draft.set(&["upstream", &number], &Value::Null)?;
                skip(group, why);
                continue;
            }
            made.insert(group.clone(), channel);
        }
        if made.is_empty() {
            return Ok((None, made));
        }
        let (id, mut all) = imported(&draft.now, &login).unwrap_or_else(|| (draft.new_id(), BTreeMap::new()));
        all.extend(made.clone());
        let name = format!("site.{id}");
        draft.keep(name.clone(), Secret::ApiKey(login.secret.clone()));
        let mut entry = json!({
            "kind": site.0.kind, "base_url": login.base, "user": login.user,
            "secret": format!("secret:{name}"), "groups": all,
        });
        if let Some(user_id) = login.user_id {
            entry["user_id"] = user_id.into();
        }
        draft.set(&["site", &id.to_string()], &entry)?;
        Ok((Some(id), made))
    })?;
    app.warm();
    Ok(json!({ "id": id, "channels": made, "skipped": skipped }))
}

/// 对一遍上游：没了的分组停用渠道，没了的密钥停用账号并补一把。什么都不删。
pub(super) async fn sync(app: &Arc<App>, id: u32) -> Outcome {
    let login = saved(app, id)?;
    let config = app.config();
    let saved = config.sites.iter().find(|s| s.id == id).ok_or_else(|| Failure::missing("error.site_missing"))?;
    let site = open(app, &login).await?;
    let fail = |why| Failure::upstream(hidden(app, why, &login.secret));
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
                    let family = accounts::family(&channel.preset, &channel.base_url);
                    accounts::paste(app, draft, (channel_id, family), &key, &mut report)?;
                    // 新密钥收不下就整个不改，旧账号照旧。
                    match report.rejected.first() {
                        Some((_, why)) => Err(EditError::Invalid(why.clone())),
                        None => Ok(()),
                    }
                })?;
                rekeyed.push(name);
            }
            Err(why) => skipped.push(json!({ "group": name, "why": hidden(app, why, &login.secret) })),
        }
    }
    let new: Vec<&str> = groups.iter().map(|g| g.name.as_str()).filter(|g| !saved.groups.contains_key(*g)).collect();
    app.warm();
    Ok(json!({
        "disabled": disabled, "rekeyed": rekeyed, "deleted_here": deleted, "new": new, "skipped": skipped,
    }))
}
