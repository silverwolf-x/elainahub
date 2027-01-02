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
use base::accounts::balance::Balance;
use base::channels::discover::{key_models, normalize, preset, vendor};
use base::channels::sites::{self, Group, Looked, PAGE, Site, Token};
use base::config::{Config, Draft, EditError, ModelTarget, SiteConfig, SiteKind, free, host, private_url};
use base::forward::upstream::HttpClient;
use base::said::Said;
use base::types::{ImportReport, Importing, Secret};
use base::{App, now_ms, sha256};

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

/// 站点现在的分组和密钥，`probe` 时同时问能不能读明文，问不出来记日志。站点可能在报错里回显密码和会话令牌，都遮住。
async fn contents(app: &App, login: &Login, site: &Site, probe: bool) -> Result<Contents, Said> {
    let hide = |why: Said| hidden(app, why, &[&login.secret, &site.session]);
    let reveal = async {
        if !probe {
            return None;
        }
        let asked = site.can_reveal().await;
        asked.map_err(|why| log::warn!("{} 问不出能不能读密钥：{}", login.base, hide(why).text(&app.config().language))).ok()
    };
    let (list, reveal) = tokio::join!(site.list(), reveal);
    let (groups, tokens) = list.map_err(hide)?;
    Ok((groups, tokens, reveal))
}

type Contents = (Vec<Group>, Vec<Token>, Option<bool>);

/// 登录好的站点，和它现在的分组、密钥。刚列过密钥的会话直接用，用过就丢；它用不了就记进日志，重新登录再列。
async fn listed(app: &App, login: &Login, probe: bool) -> Result<(Arc<Site>, Contents), Failure> {
    let mark = mark(app, login);
    let held = app.looked().take_if(|looked| looked.mark == mark);
    if let Some(held) = held {
        match contents(app, login, &held.site, probe).await {
            Ok(found) => return Ok((held.site, found)),
            Err(why) => {
                let why = why.text(&app.config().language);
                log::warn!("{} 刚才的会话用不了，重新登录：{why}", login.base);
            }
        }
    }
    let site = open(app, login).await?;
    let found = contents(app, login, &site, probe).await.map_err(Failure::upstream)?;
    Ok((Arc::new(site), found))
}

/// 密钥没有可去的分组：没选，或者分组没了。
fn homeless(token: &Token) -> Said {
    Said::new(if token.ungrouped() { "site.no_group" } else { "site.group_gone" })
}

/// 站点列出的这把为什么不能导。
fn unusable(token: &Token, groups: &[Group]) -> Option<Said> {
    if !token.live {
        return Some(Said::new("site.key_off"));
    }
    (!groups.iter().any(|g| g.name == token.group)).then(|| homeless(token))
}

/// 站点列出、一把密钥都没有的分组，停用的密钥也算有。auto 不是真的分组。时间 O((分组数 + 密钥数) × log 密钥数)。
fn keyless<'g>(groups: &'g [Group], tokens: &[Token]) -> impl Iterator<Item = &'g Group> {
    let keyed: BTreeSet<&str> = tokens.iter().map(|t| t.group.as_str()).collect();
    groups.iter().filter(move |g| g.name != "auto" && !keyed.contains(g.name.as_str()))
}

/// `look` 回的没有密钥的分组。
fn bare_rows(groups: &[Group], tokens: &[Token]) -> Vec<Value> {
    keyless(groups, tokens).map(|g| json!({ "group": g.name, "ratio": g.ratio, "platform": g.platform })).collect()
}

/// 用站点登录查一次整站余额，记在站点上。会话能接着用时一个请求，否则重新登录。查不到记原因，不退回逐个密钥查。
pub async fn check_balance(app: &App, id: u32) -> Balance {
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

/// 站点的回答里重新登录就能好的，`why` 是序列化的 `Said`。缺权限的 403 不算，那是令牌没勾权限。
fn needs_login(why: &Value) -> bool {
    match why["key"].as_str().unwrap_or_default() {
        // 401 是令牌或密码不认了；new-api 密码错是 200，所以登录接口被拒也算，限流和站点自己出错不算。
        "site.refused" | "site.http_status" => {
            let login = why["args"]["path"].as_str().is_some_and(|path| path.ends_with("/login"));
            why["args"]["status"].as_u64().is_some_and(|status| status == 401 || (login && matches!(status, 200..=299 | 400..=428)))
        }
        "site.captcha" | "site.two_factor" | "site.no_token" | "site.token_invalid" | "error.key_lost" => true,
        _ => false,
    }
}

/// 导入过的站点。不带密码和令牌。
pub(super) fn items(app: &App, config: &Config) -> Vec<Value> {
    let synced = app.synced();
    let wallets = app.wallets();
    let view = |s: &SiteConfig| {
        // 登录过的站点总给一项，还没查到时是空的那种；其余是 null。
        let balance = s.logged().then(|| wallets.get(&s.id).and_then(|w| w.balance.clone()).unwrap_or_default());
        // 没有余额、倍率时的原因码，见 docs/plans/110。
        let why_balance = match &balance {
            None => Some("site.no_login"),
            // 站点的原话还在 `balance.error` 里。
            Some(balance) if balance.error.as_ref().and_then(|error| error.arg("why")).is_some_and(needs_login) => Some("site.login_expired"),
            Some(balance) if balance.error.is_some() => Some("site.query_failed"),
            Some(balance) if balance.checked_ms == 0 => Some("site.not_checked"),
            Some(_) => None,
        };
        let why_ratio = if !s.logged() { Some("site.no_login") } else { s.ratios.is_empty().then_some("site.no_ratio") };
        json!({
            "id": s.id, "name": s.name, "kind": s.kind, "base_url": s.base_url, "user": s.user,
            "enabled": s.enabled, "order": s.order, "groups": s.groups, "ratios": s.ratios, "keys": s.keys.len(),
            "balance": balance,
            "why": { "balance": why_balance, "ratio": why_ratio },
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
    let (site, (groups, tokens, reveal)) = listed(app, &login, true).await?;
    // 每个分组用它的第一把启用着的密钥问模型。
    let index: HashMap<&str, usize> = groups.iter().enumerate().map(|(at, g)| (g.name.as_str(), at)).collect();
    let mut first: BTreeMap<usize, String> = BTreeMap::new();
    for token in tokens.iter().filter(|t| t.live) {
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
            None => (&empty, None),
            Some(Err(why)) => (&empty, Some(why.clone())),
            Some(Ok(models)) if models.is_empty() => (models, Some(Said::new("site.no_models"))),
            Some(Ok(models)) => (models, None),
        };
        let blocked = unusable(token, groups);
        let linked = had.and_then(|site| site.keys.get(&token.id.to_string())).and_then(|id| config.account(*id));
        let linked = linked.map(|(channel, _)| channel.id);
        let channel = linked.or_else(|| stored.iter().find(|(key, _)| token.is(key)).map(|(_, channel)| *channel));
        rows.push(json!({
            "id": token.id, "name": token.name, "key_tail": tail(&token.key), "group": token.group,
            "platform": at.map(|at| groups[at].platform.as_str()).unwrap_or_default(),
            "ratio": at.and_then(|at| groups[at].ratio), "models": models, "channel": channel,
            // sub2api 没问到模型也能导，导入后的探测会再问。
            "usable": blocked.is_none() && (why.is_none() || kind == SiteKind::Sub2api), "why": blocked.or(why),
        }));
    }
    *app.looked() = Some(Looked { mark, site: shared.0.clone(), at: Instant::now() });
    let keyless = bare_rows(groups, &tokens);
    Ok(json!({ "kind": kind, "base_url": login.base, "reveal": reveal, "keys": rows, "keyless": keyless }))
}

/// 末 4 位。打过码的取星号后面的。
fn tail(key: &str) -> String {
    match key.rsplit_once('*') {
        Some((_, tail)) => tail.to_owned(),
        None => base::accounts::key_tail(key),
    }
}

async fn look_lines(app: &App, ask: &Ask) -> Outcome {
    let (base, _) = normalize(&ask.base_url).map_err(Failure::bad)?;
    let lines = lines(app, &ask.keys);
    let models = ask_lines(app, &base, &lines, || true, |_| ()).await?;
    let sites = logged_at(&app.config(), &base);
    let (listings, hits) = match_lines(app, &sites, &lines).await?;
    let stored = stored(app, &app.config(), &base);
    let mut rows = Vec::with_capacity(lines.len());
    for (at, got) in models {
        let line = &lines[at];
        let key = line.key.as_deref().unwrap_or_default();
        let hit = hits[at].map(|(site, token)| (&listings[site].groups, &listings[site].tokens[token]));
        let group = hit.and_then(|(groups, token)| groups.iter().find(|g| g.name == token.group));
        let (models, why) = got.map_or_else(|why| (Vec::new(), Some(why)), |models| (models, None));
        let why = if sites.is_empty() { why } else { pasted_why(line, hit, why) };
        let name = match hit {
            Some((_, token)) if line.name.is_empty() => &token.name,
            _ => &line.name,
        };
        rows.push(json!({
            "id": at, "token": hit.map(|(_, token)| token.id), "name": name, "key_tail": tail(key),
            "group": hit.map_or("", |(_, token)| token.group.as_str()),
            "platform": group.map_or("", |g| g.platform.as_str()), "ratio": group.and_then(|g| g.ratio),
            "models": models, "channel": stored.iter().find(|(old, _)| old == key).map(|(_, channel)| channel),
            "usable": why.is_none(), "why": why,
        }));
    }
    // 没登录过的站点，种类和分组都无从知道。
    let first = listings.first();
    let kind = first.map(|l| l.site.kind);
    let keyless = first.map(|l| bare_rows(&l.groups, &l.tokens)).unwrap_or_default();
    // 紧接着的导入接着用这次登录。
    if let Some(last) = listings.last() {
        *app.looked() = Some(Looked { mark: last.mark, site: last.site.clone(), at: Instant::now() });
    }
    Ok(json!({ "kind": kind, "base_url": base, "reveal": true, "keys": rows, "keyless": keyless }))
}

/// 这个地址上登录过的站点。
fn logged_at(config: &Config, base: &str) -> Vec<u32> {
    config.sites.iter().filter(|s| s.logged() && s.base_url == base).map(|s| s.id).collect()
}

/// 一个登录过的站点现在的样子。
struct Listing {
    id: u32,
    mark: [u8; 32],
    site: Arc<Site>,
    groups: Vec<Group>,
    tokens: Vec<Token>,
}

/// 一行对上的是哪个站点的哪一把，都是下标。
type Hit = Option<(usize, usize)>;

/// 粘贴的密钥按打码列表对站点，看和导入共用。对上多把的不认；几个站点都有时取能用的。时间 O(站点数 × 行数 × 密钥数)。
async fn match_lines(app: &App, sites: &[u32], lines: &[Line]) -> Result<(Vec<Listing>, Vec<Hit>), Failure> {
    let mut listings: Vec<Listing> = Vec::new();
    let mut hits: Vec<Hit> = vec![None; lines.len()];
    let mut settled = vec![false; lines.len()];
    for &id in sites {
        if settled.iter().all(|done| *done) {
            break;
        }
        let login = saved(app, id)?;
        let (site, (groups, tokens, _)) = listed(app, &login, false).await?;
        for (at, line) in lines.iter().enumerate() {
            let Ok(key) = &line.key else { continue };
            if settled[at] {
                continue;
            }
            let mut matched = tokens.iter().enumerate().filter(|(_, t)| t.is(key));
            let (Some((found, token)), None) = (matched.next(), matched.next()) else { continue };
            let fine = unusable(token, &groups).is_none();
            if fine || hits[at].is_none() {
                hits[at] = Some((listings.len(), found));
                settled[at] = fine;
            }
        }
        listings.push(Listing { id, mark: mark(app, &login), site, groups, tokens });
    }
    Ok((listings, hits))
}

/// 登录过的站点上，粘贴的这一行为什么不能导。`asked` 是问模型时的报错。
fn pasted_why(line: &Line, hit: Option<(&Vec<Group>, &Token)>, asked: Option<Said>) -> Option<Said> {
    if let Err(why) = &line.key {
        return Some(why.clone());
    }
    match hit {
        None => Some(Said::new("site.key_unmatched")),
        Some((groups, token)) => unusable(token, groups).or(asked),
    }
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
    // 地址上有粘贴来的站点：原地升级，不另建。
    let config = app.config();
    let pasted = config.sites.iter().find(|s| s.base_url == login.base && !s.logged());
    if let Some(pasted) = pasted.filter(|_| imported(&config, &login.base, Some(&login.user)).is_none()) {
        let mut report = align(&app, &busy, pasted.id, login, Some(&ask.tokens), true).await?;
        let added = report["added"].as_array().map_or(0, Vec::len);
        report["id"] = pasted.id.into();
        report["channels"] = json!([]);
        report["added"] = added.into();
        return Ok(report);
    }
    let (site, (groups, mut tokens, _)) = listed(&app, &login, false).await?;
    let all: Vec<i64> = tokens.iter().filter(|t| t.live).map(|t| t.id).collect();
    tokens.retain(|t| t.live && ask.tokens.contains(&t.id));
    let mut skipped: Skipped = Vec::new();
    // 列出来以后在站点上删掉或停用了的。
    let gone = ask.tokens.iter().filter(|id| !tokens.iter().any(|t| t.id == **id));
    skipped.extend(gone.map(|id| (format!("#{id}"), Said::new("site.token_gone"))));
    busy.set(|now| now.total = tokens.len());

    let kind = site.kind;
    let (keys, whole) = read_keys(&site, &tokens, &busy).await?;
    // 站点不让读明文时，登录和倍率照样存下。
    let refused = Said::new("site.key_session");
    let refused = keys.values().any(|got| got.as_ref().err() == Some(&refused));
    let had = imported(&app.config(), &login.base, Some(&login.user)).cloned();
    let mut pots = sort(&login.base, &tokens, &groups, keys, whole, &mut skipped);
    for pot in &mut pots {
        pot.channel = had.as_ref().and_then(|site| site.groups.get(&pot.group)).copied();
    }
    // 列出来给用户看过、这次没选的记下来，同步不替用户加回来。
    let mut unwanted = had.map(|site| site.skipped).unwrap_or_default();
    unwanted.extend(all.iter().filter(|id| !ask.tokens.contains(id)));
    unwanted.retain(|id| !ask.tokens.contains(id));
    save(&app, &login.base, pots, Some((&login, kind, &groups[..], unwanted)), refused, skipped)
}

/// 读这些密钥的明文，下标对 `tokens`。整批读失败的原因另外回。只读给进来的这几把。时间 O(密钥数)。
async fn read_keys(
    site: &Arc<Site>,
    tokens: &[Token],
    busy: &Busy,
) -> Result<(BTreeMap<usize, Result<String, Said>>, Option<Said>), Failure> {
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
    let session = Said::new("site.key_session");
    let full = AtomicBool::new(whole.as_ref() == Some(&limited) || whole.as_ref() == Some(&session));
    let done = |_, got: &Result<String, Said>| {
        busy.count(got.is_ok());
        if got.as_ref().err() == Some(&limited) || got.as_ref().err() == Some(&session) {
            full.store(true, Relaxed);
        }
    };
    keys.extend(each(single.clone(), KEYS_AT_ONCE, || !busy.stopped() && !full.load(Relaxed), read, done).await?);
    if full.load(Relaxed) {
        // 整批就被拒的、或第一把被拒的，后面的也一样。
        let only_web = whole.as_ref() == Some(&session) || keys.values().any(|got| got.as_ref().err() == Some(&session));
        let why = if only_web { &session } else { &limited };
        for at in single {
            keys.entry(at).or_insert_with(|| {
                busy.count(false);
                Err(why.clone())
            });
        }
    }

    Ok((keys, whole))
}

/// 读到明文的密钥按分组归堆，渠道的先后照分组原来的次序；没读到的、分组没了的记进 `skipped`。时间 O(密钥数 × 分组数)。
fn sort(
    base: &str,
    tokens: &[Token],
    groups: &[Group],
    keys: BTreeMap<usize, Result<String, Said>>,
    whole: Option<Said>,
    skipped: &mut Skipped,
) -> Vec<Pot> {
    let limited = Said::new("site.key_limited");
    let mut pots: BTreeMap<usize, Pot> = BTreeMap::new();
    for (at, key) in keys {
        let token = &tokens[at];
        let name = named(token);
        let Some(place) = groups.iter().position(|g| g.name == token.group) else {
            skipped.push((name, homeless(token)));
            continue;
        };
        match key {
            Ok(key) => {
                let label = token.name.replace(['\r', '\n'], " ");
                let pot = pots.entry(place).or_insert_with(|| Pot {
                    group: token.group.clone(),
                    title: format!("{} · {}", token.group, host(base)),
                    channel: None,
                    keys: Vec::new(),
                });
                pot.keys.push(Picked { name, token: Some(token.id), text: format!("{key},{label}") });
            }
            Err(why) => {
                let why = match &whole {
                    Some(batch) if why != limited && why != Said::new("site.key_session") => Said::new("site.key_unread").with("why", why).with("batch", batch.clone()),
                    _ => why,
                };
                skipped.push((name, why));
            }
        }
    }
    pots.into_values().collect()
}

/// 密钥在界面上怎么称呼。
fn named(token: &Token) -> String {
    if token.name.is_empty() { format!("#{}", token.id) } else { token.name.clone() }
}

/// 粘贴来的没有分组：选路认定一个渠道里的账号能接同样的模型，所以模型列表完全相同的才放进一个渠道。
async fn import_lines(app: &Arc<App>, ask: &Ask, busy: &Busy) -> Outcome {
    let (base, _) = normalize(&ask.base_url).map_err(Failure::bad)?;
    let lines = lines(app, &ask.keys);
    busy.set(|now| now.total = lines.len());
    let asked = ask_lines(app, &base, &lines, || !busy.stopped(), |ok| busy.count(ok)).await?;
    let sites = logged_at(&app.config(), &base);
    if !sites.is_empty() {
        return paste_into(app, &sites, &base, &lines, asked).await;
    }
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
    save(app, &base, pots, None, false, skipped)
}

/// 一次放进渠道的结果。
#[derive(Default)]
struct Placed {
    /// 收下了密钥的渠道。
    channels: Vec<u32>,
    /// 其中新建的。
    made: Vec<u32>,
    /// 收下的密钥：叫什么、哪个分组。
    added: Vec<(String, String)>,
}

/// 把密钥放进渠道，分组对渠道记进 `groups`，密钥对账号记进 `links`。`pasted` 时分组名是我们起的。
fn place(
    app: &App,
    draft: &mut Draft,
    (base, pasted): (&str, bool),
    pots: Vec<Pot>,
    (groups, links): (&mut BTreeMap<String, u32>, &mut BTreeMap<String, u32>),
    skipped: &mut Skipped,
) -> Result<Placed, EditError> {
    let mut placed = Placed::default();
    for pot in pots {
        // `draft.now` 是改之前的样子，这次刚建的渠道只在 `groups` 里。
        let old = pot.channel.and_then(|id| match draft.now.channel(id) {
            Some(c) => Some((id, accounts::family(&c.preset, &c.base_url))),
            None => groups.values().any(|made| *made == id).then(|| (id, accounts::family("", base))),
        });
        let fresh = old.is_none();
        let (channel, family) = match old {
            Some(old) => old,
            None => (open_channel(draft, base, &pot.title)?, accounts::family("", base)),
        };
        let mut known = accounts::known_keys(&draft.now, &app.secrets, channel);
        let mut kept = Vec::new();
        for key in pot.keys {
            let mut report = ImportReport::default();
            accounts::paste(app, draft, (channel, family), &key.text, &mut known, &mut report)?;
            skipped.extend(report.rejected.into_iter().map(|(_, why)| (key.name.clone(), why)));
            if let Some(account) = report.added.first() {
                links.extend(key.token.map(|token| (token.to_string(), *account)));
                kept.push(key.name);
            }
        }
        if !kept.is_empty() {
            placed.channels.push(channel);
            // 粘贴来的名字是我们起的，重名的是另一组。
            let name = if pasted { free(&pot.group, |name| groups.contains_key(name)) } else { pot.group };
            placed.added.extend(kept.into_iter().map(|key| (key, name.clone())));
            groups.insert(name, channel);
            if fresh {
                placed.made.push(channel);
            }
        } else if fresh {
            // 一把都没收下的渠道用不了，不留。
            draft.set(&["upstream", &channel.to_string()], &Value::Null)?;
        }
    }
    Ok(placed)
}

/// 在这个地址上建一个空渠道。
fn open_channel(draft: &mut Draft, base: &str, title: &str) -> Result<u32, EditError> {
    let channel = draft.new_id();
    let mut fields = json!({ "name": draft.free_name(title), "base_url": base });
    if private_url(base) {
        fields["allow_private"] = true.into();
    }
    draft.set(&["upstream", &channel.to_string()], &fields)?;
    Ok(channel)
}

/// 写进配置：渠道和它们的站点。登录来的还记下登录、倍率、密钥对账号和不要的密钥。
fn save(
    app: &Arc<App>,
    base: &str,
    pots: Vec<Pot>,
    login: Option<(&Login, SiteKind, &[Group], BTreeSet<i64>)>,
    keep: bool,
    mut skipped: Skipped,
) -> Outcome {
    let (mut id, mut channels, mut added) = (None, Vec::new(), 0);
    if !pots.is_empty() || keep {
        app.update(None, |draft| {
            let now = draft.now.clone();
            let had = imported(&now, base, login.as_ref().map(|(login, ..)| login.user.as_str()));
            let mut groups = had.map(|site| site.groups.clone()).unwrap_or_default();
            let mut links = had.map(|site| site.keys.clone()).unwrap_or_default();
            let placed = place(app, draft, (base, login.is_none()), pots, (&mut groups, &mut links), &mut skipped)?;
            added = placed.added.len();
            if added == 0 && !keep {
                return Ok(());
            }
            channels = placed.channels;
            let site = had.map_or_else(|| draft.new_id(), |had| had.id);
            let mut entry = json!({ "base_url": base, "groups": groups });
            if let Some((login, kind, listed, mut unwanted)) = login {
                let name = format!("site.{site}");
                draft.keep(name.clone(), Secret::ApiKey(login.secret.clone()));
                entry["kind"] = json!(kind);
                entry["user"] = login.user.as_str().into();
                entry["secret"] = format!("secret:{name}").into();
                // 一把都没导成的不算挑过，记着的不动。
                if added == 0 {
                    unwanted = had.map(|had| had.skipped.clone()).unwrap_or_default();
                }
                unwanted.retain(|token| !links.contains_key(&token.to_string()));
                entry["skipped"] = json!(unwanted);
                entry["keys"] = json!(links);
                entry["ratios"] = json!(rates(&groups, &had.map(|site| site.ratios.clone()).unwrap_or_default(), listed));
                if let Some(user_id) = login.user_id {
                    entry["user_id"] = user_id.into();
                }
            }
            draft.set(&["site", &site.to_string()], &entry)?;
            draft.arrange(site, &placed.made)?;
            id = Some(site);
            Ok(())
        })?;
        if let Some(site) = id.filter(|id| app.config().sites.iter().any(|s| s.id == *id && s.logged())) {
            app.synced().insert(site, now_ms());
        }
        // 登录可能换了，余额马上重查。
        if let Some(site) = id {
            recheck(app, site);
        }
        app.warm();
    }
    let skipped = unsaid(skipped);
    Ok(json!({ "id": id, "channels": channels, "added": added, "skipped": skipped }))
}

fn unsaid(skipped: Skipped) -> Vec<Value> {
    skipped.into_iter().map(|(name, why)| json!({ "name": name, "why": why })).collect()
}

/// 让本地和站点一致：新密钥连同新分组加进来，换了分组的账号挪过去，挪空的渠道删掉；没了或停用的停用，
/// 同步停用过的回来了就启用；倍率换成新的。对站点只读。站点没读全就什么都不改，改动一次写盘。
/// 时间 O(密钥数 × (分组数 + 账号数))，只读新密钥的明文。
pub(super) async fn sync(app: Arc<App>, id: u32) -> Outcome {
    // 和导入同时只许一个，不会重复加。
    let busy = Busy::start(&app)?;
    let done = match saved(&app, id) {
        Ok(login) => align(&app, &busy, id, login, None, false).await,
        Err(why) => Err(why),
    };
    // 站点不认这个登录了：马上重查余额，页面上变成要重新登录。网络错误之类不算。
    if let Err(failure) = &done
        && needs_login(&json!(failure.say))
    {
        expired(&app, id);
    }
    done
}

/// 丢掉旧会话，在后台重新登录查一次余额。已经在查就不另起。
fn expired(app: &Arc<App>, id: u32) {
    {
        let mut wallets = app.wallets();
        let wallet = wallets.entry(id).or_default();
        if wallet.pending.is_some() {
            return;
        }
        // 这里就占上，任务还没跑起来时再来的也不重复。`check_balance` 会换成自己的。
        wallet.pending = Some(Arc::new(()));
        wallet.session = None;
    }
    let app = app.clone();
    tokio::spawn(async move { drop(check_balance(&app, id).await) });
}

/// 给站点补登录（或换登录），然后和同步一样对齐。粘贴来的站点原地升级，编号不变。
pub(super) async fn log_in(app: Arc<App>, id: u32, ask: Ask) -> Outcome {
    let busy = Busy::start(&app)?;
    let config = app.config();
    let site = config.sites.iter().find(|s| s.id == id).ok_or_else(|| Failure::missing("error.site_missing"))?;
    let secret = ask.secret.trim().to_owned();
    if secret.is_empty() {
        return Err(Failure::bad(Said::new("error.key_missing")));
    }
    let login = Login { base: site.base_url.clone(), user: ask.user.trim().to_owned(), user_id: ask.user_id, secret };
    align(&app, &busy, id, login, None, true).await
}

/// 本地已有的账号按打码列表认出是站点上的哪一把，不读明文。只看这个站点自己的渠道。
/// 一把对上多个账号、或一个账号对上多把的不认。时间 O(密钥数 × 账号数)。
fn link(app: &App, config: &Config, site: &SiteConfig, tokens: &[Token]) -> (Vec<(String, u32)>, Vec<String>) {
    let linked: BTreeSet<u32> = site.keys.values().copied().collect();
    let channels = site.groups.values().filter_map(|id| config.channel(*id)).filter(|c| c.base_url == site.base_url);
    let accounts = channels.flat_map(|c| c.accounts.iter()).filter(|a| !linked.contains(&a.id));
    let accounts: Vec<(u32, String)> = accounts
        .filter_map(|a| match app.secrets.resolve(&a.secret)? {
            Secret::ApiKey(key) => Some((a.id, key)),
            Secret::OAuth(_) => None,
        })
        .collect();
    let mut hits: BTreeMap<u32, usize> = BTreeMap::new();
    let mut found = Vec::new();
    for token in tokens.iter().filter(|t| !site.keys.contains_key(&t.id.to_string())) {
        let matched: Vec<u32> = accounts.iter().filter(|(_, key)| token.is(key)).map(|(id, _)| *id).collect();
        for id in &matched {
            *hits.entry(*id).or_insert(0) += 1;
        }
        if !matched.is_empty() {
            found.push((token, matched));
        }
    }
    let (mut links, mut unsure) = (Vec::new(), Vec::new());
    for (token, matched) in found {
        match matched.as_slice() {
            [one] if hits[one] == 1 => links.push((token.id.to_string(), *one)),
            _ => unsure.push(named(token)),
        }
    }
    (links, unsure)
}

/// 对齐要用的、从站点读来的东西。
struct Seen<'a> {
    base: &'a str,
    groups: &'a [Group],
    tokens: HashMap<String, &'a Token>,
    /// 这次按打码列表对上的。
    linked: Vec<(String, u32)>,
    /// 这次导入时没选的。
    unwanted: BTreeSet<i64>,
    /// 要写进站点的新登录。
    login: Option<(&'a Login, SiteKind)>,
}

/// `chosen` 是导入时勾的那几把，空着或没给是全要。`relog` 时把登录写进站点。
async fn align(app: &Arc<App>, busy: &Busy, id: u32, login: Login, chosen: Option<&BTreeSet<i64>>, relog: bool) -> Outcome {
    let (site, (groups, tokens, _)) = listed(app, &login, false).await?;
    let config = app.config();
    let entry = config.sites.iter().find(|s| s.id == id).ok_or_else(|| Failure::missing("error.site_missing"))?;
    let (linked, unsure) = link(app, &config, entry, &tokens);
    let stored = stored(app, &config, &login.base);
    // 本地没有的：启用着、没对上。用户没说过不要的才加，说过的列出来。
    let missing = |t: &&Token| t.live && !entry.keys.contains_key(&t.id.to_string()) && !stored.iter().any(|(key, _)| t.is(key));
    // 同步和补登录才回，导入的回答不带。
    let unpicked: Option<Vec<Value>> = chosen.is_none().then(|| {
        let left = tokens.iter().filter(missing).filter(|t| entry.skipped.contains(&t.id));
        left.map(|t| json!({ "name": named(t), "group": t.group })).collect()
    });
    let fresh = tokens.iter().filter(missing).filter(|t| !entry.skipped.contains(&t.id));
    let chosen = chosen.filter(|chosen| !chosen.is_empty());
    let (fresh, unwanted): (Vec<&Token>, Vec<&Token>) = fresh.partition(|t| chosen.is_none_or(|c| c.contains(&t.id)));
    let fresh: Vec<Token> = fresh.into_iter().cloned().collect();
    busy.set(|now| now.total = fresh.len());
    let (mut keys, whole) = read_keys(&site, &fresh, busy).await?;
    // 站点不让读明文的另外列出来，让用户去复制。
    let refused = Said::new("site.key_session");
    let need_paste: Vec<Value> = keys
        .iter()
        .filter(|&(_, got)| got.as_ref().err() == Some(&refused))
        .map(|(at, _)| json!({ "name": named(&fresh[*at]), "group": fresh[*at].group }))
        .collect();
    keys.retain(|_, got| got.as_ref().err() != Some(&refused));
    let mut skipped: Skipped = unsure.into_iter().map(|name| (name, Said::new("site.key_ambiguous"))).collect();
    let pots = sort(&login.base, &fresh, &groups, keys, whole, &mut skipped);
    let seen = Seen {
        base: &login.base,
        groups: &groups,
        tokens: tokens.iter().map(|t| (t.id.to_string(), t)).collect(),
        linked,
        unwanted: unwanted.iter().map(|t| t.id).collect(),
        login: relog.then_some((&login, site.kind)),
    };
    let mut report = app.update(None, |draft| mend(app, draft, id, seen, pots, &mut skipped))?;
    app.warm();
    app.synced().insert(id, now_ms());
    recheck(app, id);
    let config = app.config();
    let have = config.sites.iter().find(|s| s.id == id).map(|s| &s.groups);
    let bare = keyless(&groups, &tokens).map(|g| g.name.as_str());
    let keyless: Vec<&str> = bare.filter(|name| !have.is_some_and(|have| have.contains_key(*name))).collect();
    report["keyless"] = json!(keyless);
    report["need_paste"] = json!(need_paste);
    if let Some(unpicked) = unpicked {
        report["unpicked"] = json!(unpicked);
    }
    report["skipped"] = json!(unsaid(skipped));
    Ok(report)
}

/// 登录或分组变了，马上重查余额。还没有分组的站点也查。
fn recheck(app: &Arc<App>, id: u32) {
    app.wallets().remove(&id);
    let app = app.clone();
    tokio::spawn(async move { drop(check_balance(&app, id).await) });
}

/// 渠道名还是我们起的：“分组 · 地址”或只有地址，重名时后面带数字。
fn ours(name: &str, group: &str, base: &str) -> bool {
    fn bare(text: &str) -> &str {
        text.rsplit_once(' ').filter(|(_, n)| n.parse::<u32>().is_ok()).map_or(text, |(rest, _)| rest)
    }
    let (name, host) = (bare(name), host(base));
    name == host || name == format!("{} · {host}", bare(group))
}

/// 按站点现在的样子改配置，回改了什么。`draft.now` 是改之前的样子。
fn mend(app: &App, draft: &mut Draft, id: u32, seen: Seen<'_>, mut pots: Vec<Pot>, skipped: &mut Skipped) -> Result<Value, EditError> {
    let config = draft.now.clone();
    let Some(site) = config.sites.iter().find(|s| s.id == id) else {
        return Err(EditError::Missing(Said::new("error.site_missing")));
    };
    let Seen { base, groups: listed, tokens: by_id, linked, unwanted, login } = seen;
    let names: BTreeSet<&str> = listed.iter().map(|g| g.name.as_str()).collect();
    let (mut groups, mut links, mut stopped) = (site.groups.clone(), site.keys.clone(), site.stopped.clone());
    let just_linked: BTreeSet<u32> = linked.iter().map(|(_, account)| *account).collect();
    links.extend(linked);
    let known = links.clone();
    let old_name: BTreeMap<u32, &str> = site.groups.iter().map(|(name, at)| (*at, name.as_str())).collect();

    // 站点上没有的分组名（我们起的，或站点改了名）：渠道整个改用账号所在的第一个真分组，设置、排序、模型指向都不动。
    for (old, at) in &site.groups {
        let Some(channel) = config.channel(*at).filter(|_| !names.contains(old.as_str())) else { continue };
        let mut real = known
            .iter()
            .filter(|(_, account)| channel.accounts.iter().any(|a| a.id == **account))
            .filter_map(|(token, _)| by_id.get(token))
            .map(|t| t.group.as_str());
        let Some(real) = real.find(|group| names.contains(group) && !groups.contains_key(*group)) else { continue };
        groups.remove(old);
        groups.insert(real.to_owned(), *at);
        if ours(&channel.name, old, base) {
            let name = draft.free_name(&format!("{real} · {}", host(base)));
            draft.set(&["upstream", &at.to_string(), "name"], &name.into())?;
        }
    }
    let group_of: BTreeMap<u32, String> = groups.iter().map(|(name, at)| (*at, name.clone())).collect();

    // 换了分组、或和同渠道别的账号不是一个分组的，挪过去。
    let (mut moved, mut left, mut made, mut places) = (Vec::new(), BTreeMap::new(), Vec::new(), BTreeMap::new());
    let mut targets: BTreeMap<&str, Vec<ModelTarget>> = BTreeMap::new();
    let mut matched = Vec::new();
    for (token, account) in &known {
        let Some(token) = by_id.get(token).filter(|t| names.contains(t.group.as_str())) else { continue };
        let Some((channel, account)) = config.account(*account) else { continue };
        if just_linked.contains(&account.id) {
            matched.push(json!({ "id": account.id, "label": account.label, "group": token.group }));
        }
        let Some(from) = group_of.get(&channel.id).filter(|from| **from != token.group) else { continue };
        let before = old_name.get(&channel.id).copied().unwrap_or(from);
        let to = match groups.get(&token.group) {
            Some(to) => *to,
            None => {
                let title = format!("{} · {}", token.group, host(base));
                let to = if names.contains(before) {
                    let to = open_channel(draft, base, &title)?;
                    made.push(to);
                    to
                } else {
                    // 从我们起名的渠道里拆出来的，带上它的设置和模型指向。
                    let to = draft.split_channel(channel.id, &title)?;
                    for model in &config.models {
                        let extra: Vec<ModelTarget> = model
                            .targets
                            .iter()
                            .filter(|t| t.upstream == channel.id)
                            .map(|t| ModelTarget { upstream: to, model: t.model.clone() })
                            .collect();
                        if !extra.is_empty() {
                            targets.entry(model.name.as_str()).or_insert_with(|| model.targets.clone()).extend(extra);
                        }
                    }
                    to
                };
                groups.insert(token.group.clone(), to);
                to
            }
        };
        draft.move_account(channel.id, to, account.id)?;
        places.insert(account.id, to);
        *left.entry(channel.id).or_insert(0) += 1;
        moved.push(json!({ "id": account.id, "label": account.label, "from": before, "to": token.group }));
    }
    for (model, all) in targets {
        draft.set(&["model", model, "targets"], &json!(all))?;
    }

    for pot in &mut pots {
        pot.channel = groups.get(&pot.group).copied();
    }
    let placed = place(app, draft, (base, false), pots, (&mut groups, &mut links), skipped)?;
    made.extend(&placed.made);

    // 挪空的渠道删掉；还有模型指着的删不得，留着并说出来。
    let (mut removed, mut kept) = (Vec::new(), Vec::new());
    for (channel, count) in left {
        let Some(channel) = config.channel(channel) else { continue };
        let filled = places.values().any(|to| *to == channel.id) || placed.channels.contains(&channel.id);
        if channel.accounts.len() > count || filled {
            continue;
        }
        if config.models.iter().any(|m| m.targets.iter().any(|t| t.upstream == channel.id)) {
            kept.push(channel.name.to_string());
        } else {
            draft.set(&["upstream", &channel.id.to_string()], &Value::Null)?;
            groups.retain(|_, at| *at != channel.id);
            removed.push(channel.name.to_string());
        }
    }

    let (mut off, mut on, mut groups_off, mut groups_on) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mine: BTreeSet<u32> = known.values().copied().collect();
    // 装着站点上还能用的密钥的渠道，这次新加的密钥都能用。
    let mut alive: BTreeSet<u32> = placed.channels.iter().copied().collect();
    for (token, account) in &known {
        let Some((channel, account)) = config.account(*account) else { continue };
        let live = by_id.get(token).is_some_and(|t| t.live);
        // 挪过的账号在新渠道里。
        let at = places.get(&account.id).copied().unwrap_or(channel.id);
        if live {
            alive.insert(at);
        }
        let turn = if account.enabled && !live {
            stopped.insert(account.id);
            off.push(json!({ "channel": channel.name, "id": account.id, "label": account.label }));
            false
        } else if !account.enabled && live && stopped.remove(&account.id) {
            on.push(json!({ "channel": channel.name, "id": account.id, "label": account.label }));
            true
        } else {
            continue;
        };
        let path = ["upstream", &at.to_string(), "account", &account.id.to_string(), "enabled"];
        draft.set(&path, &turn.into())?;
    }
    for (name, at) in &groups {
        let Some(channel) = config.channel(*at) else { continue };
        // 一把都没对上过的分组（粘贴来的、站点上认不出的）不归同步管。
        let tracked = channel.accounts.iter().any(|a| mine.contains(&a.id));
        // 站点还列着、对上的密钥却都不能用了也算停；用户自己加的密钥还开着就不算。
        let usable = alive.contains(at) || channel.accounts.iter().any(|a| a.enabled && !mine.contains(&a.id));
        let listed = names.contains(name.as_str());
        let turn = if channel.own_enabled && tracked && !(listed && usable) {
            stopped.insert(channel.id);
            groups_off.push(name.clone());
            false
        } else if !channel.own_enabled && listed && usable && stopped.remove(&channel.id) {
            groups_on.push(name.clone());
            true
        } else {
            continue;
        };
        draft.set(&["upstream", &at.to_string(), "enabled"], &turn.into())?;
    }

    let ratios = rates(&groups, &site.ratios, listed);
    let changed: Vec<Value> = ratios
        .iter()
        .filter(|(group, to)| site.ratios.get(*group) != Some(*to))
        .map(|(group, to)| json!({ "group": group, "from": site.ratios.get(group), "to": to }))
        .collect();
    let number = id.to_string();
    let mut skip = site.skipped.clone();
    // 一把都没导成的不算挑过。
    if !placed.added.is_empty() {
        skip.extend(unwanted);
    }
    let mut fields = vec![
        ("groups", json!(groups), groups != site.groups),
        ("keys", json!(links), links != site.keys),
        ("ratios", json!(ratios), ratios != site.ratios),
        ("stopped", json!(stopped), stopped != site.stopped),
        ("skipped", json!(skip), skip != site.skipped),
    ];
    if let Some((login, kind)) = login {
        let name = format!("site.{id}");
        draft.keep(name.clone(), Secret::ApiKey(login.secret.clone()));
        fields.push(("kind", json!(kind), true));
        fields.push(("user", json!(login.user), true));
        fields.push(("secret", json!(format!("secret:{name}")), true));
        fields.push(("user_id", json!(login.user_id), true));
        // 补登录不打乱用户已经排好的先后。
        if !site.logged() && !site.groups.is_empty() {
            fields.push(("order", json!("manual"), true));
        }
    }
    for (field, value, differs) in fields {
        if differs {
            draft.set(&["site", &number, field], &value)?;
        }
    }
    draft.arrange(id, &made)?;
    let added: Vec<Value> = placed.added.into_iter().map(|(name, group)| json!({ "name": name, "group": group })).collect();
    Ok(json!({
        "added": added, "linked": matched, "moved": moved, "removed": removed, "kept": kept, "restored": on,
        "restored_groups": groups_on, "groups": groups_off, "accounts": off, "ratios": changed,
    }))
}

/// 地址上有登录过的站点时，粘贴的密钥归进它在站点上的分组，不另建站点。每个站点写盘一次。
async fn paste_into(
    app: &Arc<App>,
    sites: &[u32],
    base: &str,
    lines: &[Line],
    asked: BTreeMap<usize, Result<Vec<String>, Said>>,
) -> Outcome {
    let (listings, hits) = match_lines(app, sites, lines).await?;
    let stored = stored(app, &app.config(), base);
    let mut skipped = Skipped::new();
    let mut per_site: Vec<BTreeMap<String, Pot>> = listings.iter().map(|_| BTreeMap::new()).collect();
    for (at, got) in asked {
        let line = &lines[at];
        let key = line.key.as_deref().unwrap_or_default();
        let hit = hits[at].map(|(site, token)| (site, &listings[site].groups, &listings[site].tokens[token]));
        let why = pasted_why(line, hit.map(|(_, groups, token)| (groups, token)), got.err())
            .or_else(|| stored.iter().any(|(old, _)| old == key).then(|| Said::new("site.key_stored")));
        match (why, hit) {
            (None, Some((site, _, token))) => {
                let pot = per_site[site].entry(token.group.clone()).or_insert_with(|| Pot {
                    group: token.group.clone(),
                    title: format!("{} · {}", token.group, host(base)),
                    channel: None,
                    keys: Vec::new(),
                });
                let label = if line.name.is_empty() { named(token) } else { line.name.clone() };
                pot.keys.push(Picked { name: label.clone(), token: Some(token.id), text: format!("{key},{label}") });
            }
            (why, _) => {
                let name = if line.name.is_empty() { format!("…{}", tail(key)) } else { line.name.clone() };
                skipped.push((name, why.unwrap_or_else(|| Said::new("site.key_unmatched"))));
            }
        }
    }
    let (mut id, mut channels, mut added) = (None, Vec::new(), 0);
    for (listing, pots) in listings.iter().zip(per_site).filter(|(_, pots)| !pots.is_empty()) {
        let site_id = listing.id;
        app.update(None, |draft| {
            let now = draft.now.clone();
            let Some(site) = now.sites.iter().find(|s| s.id == site_id) else {
                return Err(EditError::Missing(Said::new("error.site_missing")));
            };
            let (mut have, mut links) = (site.groups.clone(), site.keys.clone());
            let mut pots: Vec<Pot> = pots.into_values().collect();
            for pot in &mut pots {
                pot.channel = have.get(&pot.group).copied();
            }
            let placed = place(app, draft, (base, false), pots, (&mut have, &mut links), &mut skipped)?;
            let mut skip = site.skipped.clone();
            skip.retain(|token| !links.contains_key(&token.to_string()));
            let number = site_id.to_string();
            draft.set(&["site", &number, "groups"], &json!(have))?;
            draft.set(&["site", &number, "keys"], &json!(links))?;
            draft.set(&["site", &number, "skipped"], &json!(skip))?;
            draft.set(&["site", &number, "ratios"], &json!(rates(&have, &site.ratios, &listing.groups)))?;
            draft.arrange(site_id, &placed.made)?;
            added += placed.added.len();
            channels.extend(placed.channels);
            Ok(())
        })?;
        id = Some(site_id);
        app.warm();
        recheck(app, site_id);
    }
    Ok(json!({ "id": id, "channels": channels, "added": added, "skipped": unsaid(skipped) }))
}
