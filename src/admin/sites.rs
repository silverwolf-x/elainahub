//! 站点导入：把站点上已有的密钥，或者粘贴来的密钥，导成渠道。对站点只读，不建、不改、不删密钥。
//! 同一分组的密钥放进一个渠道，各是一个账号；站点记着分组对渠道、密钥对账号。
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::{JoinError, JoinSet};

use super::{Failure, Outcome, accounts};
use crate::channels::discover::{key_models, normalize, preset, vendor};
use crate::channels::sites::{self, Group, Looked, PAGE, Site, Token};
use crate::config::{Config, EditError, SiteKind, private_url};
use crate::forward::upstream::HttpClient;
use crate::said::Said;
use crate::types::{ImportReport, Importing, Secret};
use crate::{App, sha256};

/// 一把一把读明文时同时读几把。
const KEYS_AT_ONCE: usize = 4;
/// 同时问几份模型列表，一份通常只要一个请求。
const LOOKS_AT_ONCE: usize = 24;

#[derive(Deserialize)]
pub(super) struct Ask {
    /// 导过的站点，用存好的地址和密码。给了它，地址和登录的四项都不看。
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
    /// 登录来的：导入哪几把，站点上的编号。
    #[serde(default)]
    tokens: BTreeSet<i64>,
    /// 粘贴来的：一行一把，可以写成 `密钥,名称`。写了它就不登录，只看 `base_url`。
    #[serde(default)]
    keys: String,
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

/// 同一个站点、同一个账号导过的那条。
struct Had {
    id: u32,
    /// 渠道还在的分组。
    groups: BTreeMap<String, u32>,
    /// 账号还在的密钥。
    keys: BTreeMap<String, u32>,
}

fn imported(config: &Config, login: &Login) -> Option<Had> {
    let site = config.sites.iter().find(|s| s.base_url == login.base && s.user == login.user)?;
    let groups = site.groups.iter().filter(|(_, channel)| config.channel(**channel).is_some());
    let keys = site.keys.iter().filter(|(_, account)| config.account(**account).is_some());
    let own = |(name, id): (&String, &u32)| (name.clone(), *id);
    Some(Had { id: site.id, groups: groups.map(own).collect(), keys: keys.map(own).collect() })
}

/// 这个地址的渠道里存着的密钥，和它在哪个渠道。
fn stored(app: &App, config: &Config, base: &str) -> Vec<(String, u32)> {
    let channels = config.channels.iter().filter(|c| c.base_url == base);
    let accounts = channels.flat_map(|c| c.accounts.iter().map(move |a| (c.id, &a.secret)));
    let keys = accounts.filter_map(|(id, secret)| match app.secrets.resolve(secret)? {
        Secret::ApiKey(key) => Some((key, id)),
        Secret::OAuth(_) => None,
    });
    keys.collect()
}

/// 带端口，同一台机器上的两个站点才分得开。
fn host(base: &str) -> &str {
    base.split('/').nth(2).unwrap_or(base)
}

/// 回给界面的原因里不能带密码和令牌。
fn hidden(app: &App, why: Said, secret: &str) -> Said {
    app.secrets.mask_said(why, &[secret.to_owned()])
}

pub(super) fn crashed(e: JoinError) -> Failure {
    Failure::internal(Said::new("site.crashed").with("detail", e.to_string()))
}

fn client(app: &App, base: &str) -> Result<HttpClient, Failure> {
    // 用户自己填的内网地址，等于已经允许。
    app.upstreams.client(&app.config().proxy, private_url(base)).map_err(Failure::upstream)
}

async fn open(app: &App, login: &Login) -> Result<Site, Failure> {
    let site = sites::connect(client(app, &login.base)?, &login.base, &login.user, login.user_id, &login.secret).await;
    site.map_err(|why| Failure::upstream(hidden(app, why, &login.secret)))
}

/// 会话能不能接着用，看这几项变没变。代理变了也不能用：会话还连着旧的代理。
fn mark(app: &App, login: &Login) -> [u8; 32] {
    let config = app.config();
    sha256(&json!([login.base, login.user, login.user_id, login.secret, config.proxy]).to_string())
}

/// 登录好的站点，和它现在的分组、密钥。刚列过密钥的会话直接用，用过就丢；它用不了就重新登录再列，原因由这一次报。
async fn listed(app: &App, login: &Login) -> Result<(Arc<Site>, Vec<Group>, Vec<Token>), Failure> {
    let mark = mark(app, login);
    let held = app.looked().take_if(|looked| looked.mark == mark);
    if let Some(held) = held
        && let Ok((groups, tokens)) = held.site.list().await
    {
        return Ok((held.site, groups, tokens));
    }
    let site = open(app, login).await?;
    let (groups, tokens) = site.list().await.map_err(|why| Failure::upstream(hidden(app, why, &login.secret)))?;
    Ok((Arc::new(site), groups, tokens))
}

/// 粘贴来的一行。
struct Line {
    text: String,
    /// 用户写的名称，可以是空的。
    name: String,
    key: Result<String, Said>,
}

/// 拆成一行一把，重复的只留第一把。时间 O(行数)。
fn lines(app: &App, text: &str) -> Vec<Line> {
    let mut seen = BTreeSet::new();
    let mut all = Vec::new();
    for text in text.lines().map(str::trim).filter(|text| !text.is_empty()) {
        let (key, name) = accounts::split(text);
        if seen.insert(key) {
            all.push(Line { text: text.to_owned(), name: name.to_owned(), key: accounts::checked(app, key) });
        }
    }
    all
}

/// 问每把粘贴来的密钥能用哪些模型，没有模型的也算不能用。
async fn ask_lines(
    app: &App,
    base: &str,
    lines: &[Line],
    go: impl Fn() -> bool,
    done: impl Fn(bool),
) -> Result<BTreeMap<usize, Result<Vec<String>, Said>>, Failure> {
    let client = client(app, base)?;
    let run = |at: usize| {
        let (client, base, key) = (client.clone(), base.to_owned(), lines[at].key.clone());
        async move {
            let key = key?;
            let models = key_models(&client, &base, &key).await?;
            if models.is_empty() { Err(Said::new("site.no_models")) } else { Ok(models) }
        }
    };
    let mut all = each((0..lines.len()).collect(), LOOKS_AT_ONCE, go, run, |_, got| done(got.is_ok())).await?;
    for (at, got) in &mut all {
        if let (Err(why), Ok(key)) = (&mut *got, &lines[*at].key) {
            *why = hidden(app, why.clone(), key);
        }
    }
    Ok(all)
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
        .map(|s| json!({ "id": s.id, "kind": s.kind, "base_url": s.base_url, "user": s.user, "groups": s.groups, "keys": s.keys.len() }))
        .collect();
    json!({ "items": items, "importing": *app.importing() })
}

/// 不再读新的密钥，已经读到的照样存成渠道。
pub(super) fn stop(app: &App) -> Value {
    if let Some(now) = &mut *app.importing() {
        now.stop = true;
    }
    json!({})
}

/// 列出能导的密钥，一行一把。不带明文，只有末几位。
pub(super) async fn look(app: &App, ask: Ask) -> Outcome {
    if !ask.keys.trim().is_empty() {
        return look_lines(app, &ask).await;
    }
    let login = login(app, &ask)?;
    let mark = mark(app, &login);
    let (site, groups, mut tokens) = listed(app, &login).await?;
    let hide = |why| hidden(app, why, &login.secret);
    tokens.retain(|t| t.live);
    // 每个分组用它的第一把密钥问模型。
    let index: HashMap<&str, usize> = groups.iter().enumerate().map(|(at, g)| (g.name.as_str(), at)).collect();
    let mut first: BTreeMap<usize, String> = BTreeMap::new();
    for token in &tokens {
        if let Some(at) = index.get(token.group.as_str()) {
            first.entry(*at).or_insert_with(|| token.key.clone());
        }
    }
    let kind = site.kind;
    let shared = Arc::new((site, groups));
    let run = |at: usize| {
        let (shared, key) = (shared.clone(), first[&at].clone());
        async move { shared.0.models(&shared.1[at], &key).await }
    };
    let mut models = each(first.keys().copied().collect(), LOOKS_AT_ONCE, || true, run, |_, _| ()).await?;
    // 上游的报错里可能带着用来问的那把密钥。
    for (at, got) in &mut models {
        if let Err(why) = got {
            *why = hidden(app, hide(why.clone()), &first[at]);
        }
    }

    let groups = &shared.1;
    let config = app.config();
    let had = imported(&config, &login).map(|had| had.keys).unwrap_or_default();
    let stored = stored(app, &config, &login.base);
    let mut rows = Vec::with_capacity(tokens.len());
    for token in &tokens {
        let at = groups.iter().position(|g| g.name == token.group);
        let empty = Vec::new();
        let (models, why) = match at.and_then(|at| models.get(&at)) {
            None => (&empty, Some(Said::new("site.group_gone"))),
            Some(Err(why)) => (&empty, Some(why.clone())),
            Some(Ok(models)) if models.is_empty() => (models, Some(Said::new("site.no_models"))),
            Some(Ok(models)) => (models, None),
        };
        let linked = had.get(&token.id.to_string()).and_then(|id| config.account(*id)).map(|(channel, _)| channel.id);
        let channel = linked.or_else(|| stored.iter().find(|(key, _)| token.is(key)).map(|(_, channel)| *channel));
        rows.push(json!({
            "id": token.id, "name": token.name, "key_tail": tail(&token.key), "group": token.group,
            "platform": at.map(|at| groups[at].platform.as_str()).unwrap_or_default(),
            "ratio": at.and_then(|at| groups[at].ratio), "models": models, "channel": channel,
            // sub2api 没问到模型也能导，导入后的探测会再问。
            "usable": why.is_none() || (kind == SiteKind::Sub2api && at.is_some()), "why": why,
        }));
    }
    // auto 不是真的分组。
    let keyless = groups.iter().enumerate().filter(|(at, g)| g.name != "auto" && !first.contains_key(at)).count();
    *app.looked() = Some(Looked { mark, site: shared.0.clone(), at: Instant::now() });
    Ok(json!({ "kind": kind, "base_url": login.base, "keys": rows, "keyless": keyless }))
}

/// 末 4 位。打过码的取星号后面的。
fn tail(key: &str) -> String {
    match key.rsplit_once('*') {
        Some((_, tail)) => tail.to_owned(),
        None => crate::accounts::key_tail(key),
    }
}

async fn look_lines(app: &App, ask: &Ask) -> Outcome {
    let (base, _) = normalize(&ask.base_url).map_err(Failure::bad)?;
    let lines = lines(app, &ask.keys);
    let models = ask_lines(app, &base, &lines, || true, |_| ()).await?;
    let stored = stored(app, &app.config(), &base);
    let mut rows = Vec::with_capacity(lines.len());
    for (at, got) in models {
        let line = &lines[at];
        let key = line.key.as_deref().unwrap_or_default();
        let (models, why) = got.map_or_else(|why| (Vec::new(), Some(why)), |models| (models, None));
        rows.push(json!({
            "id": at, "name": line.name, "key_tail": tail(key), "group": "", "platform": "", "ratio": null,
            "models": models, "channel": stored.iter().find(|(old, _)| old == key).map(|(_, channel)| channel),
            "usable": why.is_none(), "why": why,
        }));
    }
    Ok(json!({ "kind": null, "base_url": base, "keys": rows, "keyless": 0 }))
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

    fn count(&self, ok: bool) {
        self.set(|now| {
            now.done += 1;
            now.failed += usize::from(!ok);
        });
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

/// 要放进同一个渠道的密钥。
struct Pot {
    /// 粘贴来的没有分组，是空的。
    group: String,
    /// 新建渠道时用的名字。
    title: String,
    /// 放进这个已有的渠道。
    channel: Option<u32>,
    keys: Vec<Picked>,
}

struct Picked {
    /// 没导成时怎么称呼它。
    name: String,
    token: Option<i64>,
    /// `密钥,名称`
    text: String,
}

/// 没导成的：叫什么、为什么。
type Skipped = Vec<(String, Said)>;

/// 先把明文读齐，再一次写进配置。一把不成不影响别的，原因放在 `skipped`。写盘一次。
pub(super) async fn import(app: Arc<App>, ask: Ask) -> Outcome {
    let busy = Busy::start(&app)?;
    if !ask.keys.trim().is_empty() {
        return import_lines(&app, &ask, &busy).await;
    }
    let login = login(&app, &ask)?;
    let (site, groups, mut tokens) = listed(&app, &login).await?;
    tokens.retain(|t| t.live && ask.tokens.contains(&t.id));
    let mut skipped: Skipped = Vec::new();
    // 列出来以后在站点上删掉或停用了的。
    let gone = ask.tokens.iter().filter(|id| !tokens.iter().any(|t| t.id == **id));
    skipped.extend(gone.map(|id| (format!("#{id}"), Said::new("site.token_gone"))));
    busy.set(|now| now.total = tokens.len());

    let kind = site.kind;
    let mut keys: BTreeMap<usize, Result<String, Said>> = BTreeMap::new();
    let mut single = Vec::new();
    // 整批读失败的原因。
    let mut whole: Option<Said> = None;
    if kind == SiteKind::NewApi {
        // 读明文限流很严（默认 20 分钟 20 次），先整批要。旧版没有整批的接口，失败一次就全改成一把一把读；被限流的不再读。
        for (page, part) in tokens.chunks(PAGE).enumerate() {
            if busy.stopped() {
                break;
            }
            let mut got = BTreeMap::new();
            if whole.is_none() {
                let ids: Vec<i64> = part.iter().map(|t| t.id).collect();
                match site.batch(&ids).await {
                    Ok(all) => got = all,
                    Err(why) => whole = Some(why),
                }
            }
            for (at, token) in part.iter().enumerate() {
                match got.remove(&token.id) {
                    Some(key) => drop(keys.insert(page * PAGE + at, Ok(key))),
                    None => single.push(page * PAGE + at),
                }
            }
            busy.set(|now| now.done = keys.len());
        }
    } else {
        keys.extend(tokens.iter().enumerate().map(|(at, t)| (at, Ok(t.key.clone()))));
        busy.set(|now| now.done = keys.len());
    }
    let read = |at: usize| {
        let (site, id) = (site.clone(), tokens[at].id);
        async move { site.key(id).await }
    };
    // 限流以后再发也是白发，还会拖长限流：不再读，没读到的都记同一个原因。
    let limited = Said::new("site.key_limited");
    let full = AtomicBool::new(whole.as_ref() == Some(&limited));
    let done = |_, got: &Result<String, Said>| {
        busy.count(got.is_ok());
        if got.as_ref().err() == Some(&limited) {
            full.store(true, Relaxed);
        }
    };
    keys.extend(each(single.clone(), KEYS_AT_ONCE, || !busy.stopped() && !full.load(Relaxed), read, done).await?);
    if full.load(Relaxed) {
        for at in single {
            keys.entry(at).or_insert_with(|| {
                busy.count(false);
                Err(limited.clone())
            });
        }
    }

    let had = imported(&app.config(), &login).map(|had| had.groups).unwrap_or_default();
    // 渠道的先后照分组原来的次序。
    let mut pots: BTreeMap<usize, Pot> = BTreeMap::new();
    for (at, key) in keys {
        let token = &tokens[at];
        let name = if token.name.is_empty() { format!("#{}", token.id) } else { token.name.clone() };
        let Some(place) = groups.iter().position(|g| g.name == token.group) else {
            skipped.push((name, Said::new("site.group_gone")));
            continue;
        };
        match key {
            Ok(key) => {
                let label = token.name.replace(['\r', '\n'], " ");
                let pot = pots.entry(place).or_insert_with(|| Pot {
                    group: token.group.clone(),
                    title: format!("{} · {}", token.group, host(&login.base)),
                    channel: had.get(&token.group).copied(),
                    keys: Vec::new(),
                });
                pot.keys.push(Picked { name, token: Some(token.id), text: format!("{key},{label}") });
            }
            Err(why) => {
                let why = match &whole {
                    Some(batch) if why != limited => Said::new("site.key_unread").with("why", why).with("batch", batch.clone()),
                    _ => why,
                };
                skipped.push((name, why));
            }
        }
    }
    save(&app, &login.base, pots.into_values().collect(), Some((&login, kind)), skipped)
}

/// 粘贴来的没有分组：选路认定一个渠道里的账号能接同样的模型，所以模型列表完全相同的才放进一个渠道。
async fn import_lines(app: &Arc<App>, ask: &Ask, busy: &Busy) -> Outcome {
    let (base, _) = normalize(&ask.base_url).map_err(Failure::bad)?;
    let lines = lines(app, &ask.keys);
    busy.set(|now| now.total = lines.len());
    let asked = ask_lines(app, &base, &lines, || !busy.stopped(), |ok| busy.count(ok)).await?;
    let language = app.config().language.clone();
    let mut skipped: Skipped = Vec::new();
    let mut pots: Vec<Pot> = Vec::new();
    let mut same: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    for (at, got) in asked {
        let line = &lines[at];
        let name = match (line.name.as_str(), line.key.as_deref()) {
            ("", key) => format!("…{}", tail(key.unwrap_or_default())),
            (name, _) => name.to_owned(),
        };
        let models = match got {
            Ok(models) => models,
            Err(why) => {
                skipped.push((name, why));
                continue;
            }
        };
        let host = host(&base);
        // 认不出是哪家、或者混着几家的，只用地址。
        let title = preset(vendor(host, &models)).map(|p| format!("{} · {host}", p.name_in(&language)));
        let place = *same.entry(models).or_insert_with(|| {
            let title = title.unwrap_or_else(|| host.to_owned());
            pots.push(Pot { group: String::new(), title, channel: None, keys: Vec::new() });
            pots.len() - 1
        });
        pots[place].keys.push(Picked { name, token: None, text: line.text.clone() });
    }
    save(app, &base, pots, None, skipped)
}

/// 写进配置。登录来的同时记下站点、分组对渠道和密钥对账号；粘贴来的只有渠道。
fn save(app: &Arc<App>, base: &str, pots: Vec<Pot>, login: Option<(&Login, SiteKind)>, mut skipped: Skipped) -> Outcome {
    let (mut id, mut channels, mut added) = (None, Vec::new(), 0);
    if !pots.is_empty() {
        app.update(None, |draft| {
            let (mut groups, mut links) = (BTreeMap::new(), BTreeMap::new());
            for pot in pots {
                let old = pot.channel.and_then(|id| draft.now.channel(id));
                let old = old.map(|c| (c.id, accounts::family(&c.preset, &c.base_url)));
                let fresh = old.is_none();
                let (channel, family) = old.unwrap_or_else(|| (draft.new_id(), accounts::family("", base)));
                let number = channel.to_string();
                if fresh {
                    let mut fields = json!({ "name": draft.free_name(&pot.title), "base_url": base });
                    if private_url(base) {
                        fields["allow_private"] = true.into();
                    }
                    draft.set(&["upstream", &number], &fields)?;
                }
                let mut known = accounts::known_keys(&draft.now, &app.secrets, channel);
                let mut kept = 0;
                for key in pot.keys {
                    let mut report = ImportReport::default();
                    accounts::paste(app, draft, (channel, family), &key.text, &mut known, &mut report)?;
                    skipped.extend(report.rejected.into_iter().map(|(_, why)| (key.name.clone(), why)));
                    if let Some(account) = report.added.first() {
                        kept += 1;
                        links.extend(key.token.map(|token| (token.to_string(), *account)));
                    }
                }
                if kept > 0 {
                    added += kept;
                    channels.push(channel);
                    groups.insert(pot.group, channel);
                } else if fresh {
                    // 一把都没收下的渠道用不了，不留。
                    draft.set(&["upstream", &number], &Value::Null)?;
                }
            }
            let Some((login, kind)) = login.filter(|_| added > 0) else { return Ok(()) };
            let had = imported(&draft.now, login);
            let site = had.as_ref().map_or_else(|| draft.new_id(), |had| had.id);
            let (mut all, mut keys) = had.map(|had| (had.groups, had.keys)).unwrap_or_default();
            all.extend(groups);
            keys.extend(links);
            let name = format!("site.{site}");
            draft.keep(name.clone(), Secret::ApiKey(login.secret.clone()));
            let mut entry = json!({
                "kind": kind, "base_url": login.base, "user": login.user,
                "secret": format!("secret:{name}"), "groups": all, "keys": keys,
            });
            if let Some(user_id) = login.user_id {
                entry["user_id"] = user_id.into();
            }
            draft.set(&["site", &site.to_string()], &entry)?;
            id = Some(site);
            Ok(())
        })?;
        app.warm();
    }
    let skipped: Vec<Value> = skipped.into_iter().map(|(name, why)| json!({ "name": name, "why": why })).collect();
    Ok(json!({ "id": id, "channels": channels, "added": added, "skipped": skipped }))
}

/// 对一遍上游：没了的分组停用渠道，没了或停用了的密钥停用账号。不换密钥，什么都不删；没读全就什么都不改。
pub(super) async fn sync(app: &Arc<App>, id: u32) -> Outcome {
    let login = saved(app, id)?;
    let (_, groups, tokens) = listed(app, &login).await?;
    let live: BTreeSet<String> = tokens.iter().filter(|t| t.live).map(|t| t.id.to_string()).collect();
    let config = app.config();
    let saved = config.sites.iter().find(|s| s.id == id).ok_or_else(|| Failure::missing("error.site_missing"))?;
    let gone = saved.groups.iter().filter(|(name, channel)| {
        config.channel(**channel).is_some_and(|c| c.enabled) && !groups.iter().any(|g| g.name == **name)
    });
    let gone: Vec<(&String, u32)> = gone.map(|(name, channel)| (name, *channel)).collect();
    let dead = saved.keys.iter().filter(|(token, _)| !live.contains(*token));
    let dead: Vec<_> = dead.filter_map(|(_, id)| config.account(*id)).filter(|(_, account)| account.enabled).collect();
    if !gone.is_empty() || !dead.is_empty() {
        app.update(None, |draft| {
            for (_, channel) in &gone {
                draft.set(&["upstream", &channel.to_string(), "enabled"], &false.into())?;
            }
            for (channel, account) in &dead {
                let path = ["upstream", &channel.id.to_string(), "account", &account.id.to_string(), "enabled"];
                draft.set(&path, &false.into())?;
            }
            Ok::<_, EditError>(())
        })?;
        app.warm();
    }
    let gone: Vec<&String> = gone.into_iter().map(|(name, _)| name).collect();
    let dead: Vec<Value> = dead
        .into_iter()
        .map(|(channel, account)| json!({ "channel": channel.name, "id": account.id, "label": account.label }))
        .collect();
    Ok(json!({ "groups": gone, "accounts": dead }))
}
