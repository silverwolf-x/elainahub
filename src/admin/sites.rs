//! 站点导入：把站点上已有的密钥，或者粘贴来的密钥，导成渠道。对站点只读，不建、不改、不删密钥。
//! 同一分组的密钥放进一个渠道，各是一个账号；站点记着分组对渠道和倍率、密钥对账号。
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::{JoinError, JoinSet};

use super::{Failure, Outcome, accounts};
use crate::accounts::balance::Balance;
use crate::channels::discover::{key_models, normalize, preset, vendor};
use crate::channels::sites::{self, Group, Looked, PAGE, Site, Token};
use crate::config::{Config, EditError, SiteConfig, SiteKind, free, host, private_url};
use crate::forward::upstream::HttpClient;
use crate::said::Said;
use crate::types::{ImportReport, Importing, Secret};
use crate::{App, now_ms, sha256};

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
    if !site.logged() {
        return Err(Failure::bad(Said::new("site.no_login")));
    }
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

/// 同一个地址、同一个账号导过的那条。`user` 空着找粘贴密钥来的，它没有登录，和登录来的分开记：
/// 它的分组名是我们起的，和站点对不上，放在一起会被同步当成没了。
fn imported<'c>(config: &'c Config, base: &str, user: Option<&str>) -> Option<&'c SiteConfig> {
    let same = |s: &&SiteConfig| if s.logged() { user == Some(s.user.as_str()) } else { user.is_none() };
    config.sites.iter().filter(|s| s.base_url == base).find(same)
}

/// 站点记着的分组现在的倍率。站点没给的留着上次的。
fn rates(groups: &BTreeMap<String, u32>, old: &BTreeMap<String, f64>, now: &[Group]) -> BTreeMap<String, f64> {
    let mut all = old.clone();
    let mine = now.iter().filter(|g| groups.contains_key(&g.name));
    all.extend(mine.filter_map(|g| Some((g.name.clone(), g.ratio?))));
    all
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

/// 回给界面和写进日志的原因里不能带密码和令牌。
fn hidden(app: &App, why: Said, secrets: &[&str]) -> Said {
    let secrets: Vec<String> = secrets.iter().map(|secret| (*secret).to_owned()).collect();
    app.secrets.mask_said(why, &secrets)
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
    site.map_err(|why| Failure::upstream(hidden(app, why, &[&login.secret])))
}

/// 会话能不能接着用，看这几项变没变。代理变了也不能用：会话还连着旧的代理。
fn mark(app: &App, login: &Login) -> [u8; 32] {
    let config = app.config();
    sha256(&json!([login.base, login.user, login.user_id, login.secret, config.proxy]).to_string())
}

/// 站点现在的分组和密钥。站点可能在报错里回显密码和会话令牌，都遮住。
async fn contents(app: &App, login: &Login, site: &Site) -> Result<(Vec<Group>, Vec<Token>), Said> {
    site.list().await.map_err(|why| hidden(app, why, &[&login.secret, &site.session]))
}

/// 登录好的站点，和它现在的分组、密钥。刚列过密钥的会话直接用，用过就丢；它用不了就记进日志，重新登录再列。
async fn listed(app: &App, login: &Login) -> Result<(Arc<Site>, Vec<Group>, Vec<Token>), Failure> {
    let mark = mark(app, login);
    let held = app.looked().take_if(|looked| looked.mark == mark);
    if let Some(held) = held {
        match contents(app, login, &held.site).await {
            Ok((groups, tokens)) => return Ok((held.site, groups, tokens)),
            Err(why) => {
                let why = why.text(&app.config().language);
                log::warn!("{} 刚才的会话用不了，重新登录：{why}", login.base);
            }
        }
    }
    let site = open(app, login).await?;
    let (groups, tokens) = contents(app, login, &site).await.map_err(Failure::upstream)?;
    Ok((Arc::new(site), groups, tokens))
}

/// 一个站点的余额和查它用的会话。只在内存里。
#[derive(Default)]
pub(crate) struct Wallet {
    pending: Option<Arc<()>>,
    /// 登录好的会话和它的摘要，下一轮接着用。
    session: Option<([u8; 32], Arc<Site>)>,
    /// 还没查过是空的。
    pub(crate) balance: Option<Balance>,
    /// 连续查不到几次。
    pub(crate) failed: u32,
}

/// 用站点登录查一次整站余额，记在站点上。会话能接着用时一个请求，否则重新登录。查不到记原因，不退回逐个密钥查。
pub(crate) async fn check_balance(app: &App, id: u32) -> Balance {
    // 只有最后发起的查询能写回，重新导入重建同一 id 也会使旧查询失效。时间 O(log S)，额外空间 O(1)。
    let ticket = Arc::new(());
    let held = {
        let mut wallets = app.wallets();
        let wallet = wallets.entry(id).or_default();
        wallet.pending = Some(ticket.clone());
        wallet.session.clone()
    };
    let read = read_balance(app, id, held).await;
    let (session, found, ok) = match read {
        Ok((session, found)) => (Some(session), found, true),
        Err(why) => (None, Balance { checked_ms: now_ms(), error: Some(why), ..Balance::default() }, false),
    };
    let mut wallets = app.wallets();
    let Some(wallet) = wallets.get_mut(&id) else { return Balance::default() };
    match &wallet.pending {
        Some(current) if Arc::ptr_eq(current, &ticket) => wallet.pending = None,
        Some(_) => return Balance::default(),
        None => return wallet.balance.clone().unwrap_or_default(),
    }
    wallet.failed = if ok { 0 } else { wallet.failed.saturating_add(1) };
    (wallet.session, wallet.balance) = (session, Some(found.clone()));
    found
}

type Session = ([u8; 32], Arc<Site>);

async fn read_balance(app: &App, id: u32, held: Option<Session>) -> Result<(Session, Balance), Said> {
    let failed = |why: Said| Said::new("balance.site_failed").with("why", why);
    let login = saved(app, id).map_err(|failure| failed(failure.say))?;
    let mark = mark(app, &login);
    let hide = |why: Said, site: &Site| hidden(app, why, &[&login.secret, &site.session]);
    if let Some(held) = held.filter(|held| held.0 == mark) {
        match held.1.balance().await {
            Ok(found) => return Ok((held, found)),
            Err(why) => {
                let why = hide(why, &held.1).text(&app.config().language);
                log::warn!("{} 存着的会话查不到余额，重新登录：{why}", login.base);
            }
        }
    }
    let site = open(app, &login).await.map_err(|failure| failed(failure.say))?;
    let found = site.balance().await.map_err(|why| failed(hide(why, &site)))?;
    Ok(((mark, Arc::new(site)), found))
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
            *why = hidden(app, why.clone(), &[key]);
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

/// 导入过的站点。不带密码和令牌。
pub(super) fn items(app: &App, config: &Config) -> Vec<Value> {
    let synced = app.synced();
    let wallets = app.wallets();
    let shared: BTreeSet<u32> = config.channels.iter().filter_map(|c| c.wallet).collect();
    let view = |s: &SiteConfig| {
        // 共用余额的站点总给一项，还没查到时是空的那种；其余是 null。
        let balance = shared.contains(&s.id).then(|| wallets.get(&s.id).and_then(|w| w.balance.clone()).unwrap_or_default());
        json!({
            "id": s.id, "name": s.name, "kind": s.kind, "base_url": s.base_url, "user": s.user,
            "enabled": s.enabled, "order": s.order, "groups": s.groups, "ratios": s.ratios, "keys": s.keys.len(),
            "balance": balance,
            // 粘贴密钥来的没有登录，不能同步。
            "can_sync": s.logged(),
            // 这次启动以后还没读过站点的是 null。
            "synced_at_ms": synced.get(&s.id),
        })
    };
    config.sites.iter().map(view).collect()
}

/// 导入过的站点，和正在导入的进度。
pub(super) fn list(app: &App) -> Value {
    json!({ "items": items(app, &app.config()), "importing": *app.importing() })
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
            *why = hidden(app, why.clone(), &[&login.secret, &shared.0.session, &first[at]]);
        }
    }

    let groups = &shared.1;
    let config = app.config();
    let had = imported(&config, &login.base, Some(&login.user));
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
        let linked = had.and_then(|site| site.keys.get(&token.id.to_string())).and_then(|id| config.account(*id));
        let linked = linked.map(|(channel, _)| channel.id);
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
    /// 粘贴来的没有分组，用厂商名，认不出就用地址。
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

    let had = imported(&app.config(), &login.base, Some(&login.user)).map(|site| site.groups.clone()).unwrap_or_default();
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
    save(&app, &login.base, pots.into_values().collect(), Some((&login, kind, &groups[..])), skipped)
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
        let brand = preset(vendor(host, &models)).map(|p| p.name_in(&language));
        let place = *same.entry(models).or_insert_with(|| {
            let title = brand.map_or_else(|| host.to_owned(), |brand| format!("{brand} · {host}"));
            pots.push(Pot { group: brand.unwrap_or(host).to_owned(), title, channel: None, keys: Vec::new() });
            pots.len() - 1
        });
        pots[place].keys.push(Picked { name, token: None, text: line.text.clone() });
    }
    save(app, &base, pots, None, skipped)
}

/// 写进配置：渠道和它们的站点。登录来的还记下登录、倍率和密钥对账号。
fn save(
    app: &Arc<App>,
    base: &str,
    pots: Vec<Pot>,
    login: Option<(&Login, SiteKind, &[Group])>,
    mut skipped: Skipped,
) -> Outcome {
    let (mut id, mut channels, mut added) = (None, Vec::new(), 0);
    if !pots.is_empty() {
        app.update(None, |draft| {
            let now = draft.now.clone();
            let had = imported(&now, base, login.map(|(login, ..)| login.user.as_str()));
            let mut groups = had.map(|site| site.groups.clone()).unwrap_or_default();
            let mut links = had.map(|site| site.keys.clone()).unwrap_or_default();
            let mut made = Vec::new();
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
                    // 粘贴来的名字是我们起的，重名的是另一组。
                    let name = if login.is_none() { free(&pot.group, |name| groups.contains_key(name)) } else { pot.group };
                    groups.insert(name, channel);
                    if fresh {
                        made.push(channel);
                    }
                } else if fresh {
                    // 一把都没收下的渠道用不了，不留。
                    draft.set(&["upstream", &number], &Value::Null)?;
                }
            }
            if added == 0 {
                return Ok(());
            }
            let site = had.map_or_else(|| draft.new_id(), |had| had.id);
            let mut entry = json!({ "base_url": base, "groups": groups });
            if let Some((login, kind, listed)) = login {
                let name = format!("site.{site}");
                draft.keep(name.clone(), Secret::ApiKey(login.secret.clone()));
                entry["kind"] = json!(kind);
                entry["user"] = login.user.as_str().into();
                entry["secret"] = format!("secret:{name}").into();
                entry["keys"] = json!(links);
                entry["ratios"] = json!(rates(&groups, &had.map(|site| site.ratios.clone()).unwrap_or_default(), listed));
                if let Some(user_id) = login.user_id {
                    entry["user_id"] = user_id.into();
                }
            }
            draft.set(&["site", &site.to_string()], &entry)?;
            draft.arrange(site, &made)?;
            id = Some(site);
            Ok(())
        })?;
        if let Some(site) = id.filter(|_| login.is_some()) {
            app.synced().insert(site, now_ms());
        }
        // 登录可能换了，余额马上重查。
        if let Some(site) = id {
            app.wallets().remove(&site);
        }
        app.warm();
    }
    let skipped: Vec<Value> = skipped.into_iter().map(|(name, why)| json!({ "name": name, "why": why })).collect();
    Ok(json!({ "id": id, "channels": channels, "added": added, "skipped": skipped }))
}

/// 对一遍上游：没了的分组停用渠道，没了或停用了的密钥停用账号，倍率换成新的，按倍率排的重新排。
/// 不换密钥，什么都不删；没读全就什么都不改。
pub(super) async fn sync(app: &Arc<App>, id: u32) -> Outcome {
    let login = saved(app, id)?;
    let (_, groups, tokens) = listed(app, &login).await?;
    let live: BTreeSet<String> = tokens.iter().filter(|t| t.live).map(|t| t.id.to_string()).collect();
    let config = app.config();
    let saved = config.sites.iter().find(|s| s.id == id).ok_or_else(|| Failure::missing("error.site_missing"))?;
    let gone = saved.groups.iter().filter(|(name, channel)| {
        config.channel(**channel).is_some_and(|c| c.own_enabled) && !groups.iter().any(|g| g.name == **name)
    });
    let gone: Vec<(&String, u32)> = gone.map(|(name, channel)| (name, *channel)).collect();
    let dead = saved.keys.iter().filter(|(token, _)| !live.contains(*token));
    let dead: Vec<_> = dead.filter_map(|(_, id)| config.account(*id)).filter(|(_, account)| account.enabled).collect();
    let ratios = rates(&saved.groups, &saved.ratios, &groups);
    if !gone.is_empty() || !dead.is_empty() || ratios != saved.ratios {
        app.update(None, |draft| {
            for (_, channel) in &gone {
                draft.set(&["upstream", &channel.to_string(), "enabled"], &false.into())?;
            }
            for (channel, account) in &dead {
                let path = ["upstream", &channel.id.to_string(), "account", &account.id.to_string(), "enabled"];
                draft.set(&path, &false.into())?;
            }
            if ratios != saved.ratios {
                draft.set(&["site", &id.to_string(), "ratios"], &json!(ratios))?;
                draft.arrange(id, &[])?;
            }
            Ok::<_, EditError>(())
        })?;
        app.warm();
    }
    app.synced().insert(id, now_ms());
    app.wallets().remove(&id);
    let moved = ratios.iter().map(|(group, to)| (group, saved.ratios.get(group), to));
    let moved = moved.filter(|(_, from, to)| *from != Some(*to));
    let moved: Vec<Value> = moved.map(|(group, from, to)| json!({ "group": group, "from": from, "to": to })).collect();
    let gone: Vec<&String> = gone.into_iter().map(|(name, _)| name).collect();
    let dead: Vec<Value> = dead
        .into_iter()
        .map(|(channel, account)| json!({ "channel": channel.name, "id": account.id, "label": account.label }))
        .collect();
    Ok(json!({ "groups": gone, "accounts": dead, "ratios": moved }))
}
