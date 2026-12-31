//! 后台盯着的几件事：手改的配置、日志和插件的健康、还没探测过的渠道。
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::{JoinSet, block_in_place};
use tokio::time::{Instant, sleep_until};

use base::accounts;
use base::channels::cloud;
use base::channels::discover::{Broken, Step};
use base::config::{Config, EditError, Found};
use base::notice::{Finder, Trouble};
use base::said::Said;
use base::types::{Check, Fault};
use base::{App, proxy_for, said, usable_key};

/// 每隔多久看一次。
const WATCH: Duration = Duration::from_secs(2);
/// 插件目录读不了时，每隔这么多次 `WATCH` 看它好了没有，也就是一分钟。
const FOLDER: u64 = 30;
/// 发现改动后等这么久，内容不再变才读，免得读到写了一半的文件。
const SETTLE: Duration = Duration::from_millis(200);

/// 手改 `config.toml` 后自动生效。平时每次只读一下修改时间。
pub(crate) async fn watch_config(app: Arc<App>) {
    loop {
        tokio::time::sleep(WATCH).await;
        // 过期的站点会话在这里清掉。
        drop(app.looked());
        let seen = {
            let file = app.file();
            file.touched().then(|| file.stamp_now())
        };
        let Some(seen) = seen else { continue };
        tokio::time::sleep(SETTLE).await;
        block_in_place(|| {
            let mut file = app.file();
            if file.stamp_now() == seen && app.catch_up(&mut file).is_ok() {
                file.tidy();
            }
            // 出错的原因 `catch_up` 已经写进横幅。
        });
    }
}

type Banners = BTreeMap<String, Said>;

/// 现在该挂出来的问题：日志写不进去、外部插件暂停、插件停用或出错。只看内存，O(插件数)。
fn troubles(app: &App) -> Banners {
    let mut all = Banners::new();
    let mut add = |code: String, say: Said| all.insert(code, say);
    let config = app.config();
    let language = config.language.as_str();
    if !said::known(language) {
        add("language".into(), Said::new("notice.language_unknown").with("language", language));
    }
    let error = app.store.counters().error;
    if let Some(error) = error {
        add("store".into(), Said::new("notice.store").with("detail", error));
    }
    let plugins = app.snapshot().plugins.clone();
    let paused = plugins.paused();
    if let Some(paused) = paused {
        add("plugins_paused".into(), Said::new("notice.plugins_paused").with("detail", paused));
    }
    let folder = plugins.folder_trouble();
    if let Some(folder) = folder {
        add("plugins".into(), folder);
    }
    for (id, off, why) in plugins.troubles() {
        let key = if off { "notice.plugin_off" } else { "notice.plugin_failed" };
        add(format!("plugin.{id}"), Said::new(key).with("id", id.to_string()).with("detail", why));
    }
    for (id, name, why) in plugins.on_defaults(&config.language) {
        let say = Said::new("notice.plugin_defaults").with("name", name.to_string()).with("detail", why);
        add(format!("plugin_defaults.{id}"), say);
    }
    for (id, label, why) in app.pool.dead() {
        add(format!("account.dead.{id}"), Said::new("notice.account_dead").with("name", label).with("why", why));
    }
    all
}

/// 有问题时说出来，好了就撤掉。
pub(crate) async fn watch_health(app: Arc<App>) {
    let mut shown = Banners::new();
    let mut tick = 0_u64;
    loop {
        tick += 1;
        if tick.is_multiple_of(FOLDER) {
            let plugins = app.snapshot().plugins.clone();
            if plugins.folder_trouble().is_some() {
                block_in_place(|| plugins.recheck_folder());
            }
        }
        let now = troubles(&app);
        for code in shown.keys().filter(|code| !now.contains_key(*code)) {
            app.notices.clear(code);
        }
        for (code, say) in now.iter().filter(|(code, say)| shown.get(*code) != Some(*say)) {
            app.notices.raise("error", code, say.clone());
        }
        shown = now;
        tokio::time::sleep(WATCH).await;
    }
}

/// 一次最多同时查几个账号的余额。
const BALANCES: usize = 4;

/// 查余额：站点的分组每站查一次，其余按 `Pool::balance_due` 逐个账号查。新加的几秒内查到。
pub(crate) async fn watch_balances(app: Arc<App>) {
    loop {
        tokio::time::sleep(WATCH).await;
        let now = base::now_ms();
        let mut sites = app.pool.wallets_used();
        // 还没有分组的登录站点也要查余额。
        for site in app.config().sites.iter().filter(|site| site.logged()) {
            sites.entry(site.id).or_insert(0);
        }
        {
            let wallets = app.wallets();
            sites.retain(|id, used| {
                let held = wallets.get(id);
                let (last, failed) = held.map_or((None, 0), |w| (w.balance.as_ref(), w.failed));
                accounts::balance_stale(last, failed, *used, now)
            });
        }
        let mut reads = JoinSet::new();
        let mut sites = sites.into_keys();
        loop {
            for id in sites.by_ref().take(BALANCES - reads.len()) {
                let app = app.clone();
                reads.spawn(async move { drop(admin::check_balance(&app, id).await) });
            }
            let Some(done) = reads.join_next().await else { break };
            if let Err(e) = done {
                app.notices.raise("error", "balance", Said::new("notice.balance_task").with("detail", e.to_string()));
            }
        }
        for batch in app.pool.balance_due(now).chunks(BALANCES) {
            let mut reads = JoinSet::new();
            for &id in batch {
                let app = app.clone();
                reads.spawn(async move { app.pool.balance(id).await.map_err(|why| (id, why)) });
            }
            while let Some(done) = reads.join_next().await {
                // 查不到的原因记在账号上；这里只会是账号刚被删，或代理、地址写错。
                match done {
                    Ok(Ok(_)) => {}
                    Ok(Err((id, why))) => app.pool.balance_broken(id, why),
                    Err(e) => app.notices.raise(
                        "error",
                        "balance",
                        Said::new("notice.balance_task").with("detail", e.to_string()),
                    ),
                }
            }
        }
    }
}

/// 按 `Pool::usage_due` 查登录账号的官方用量。
pub(crate) async fn watch_usage(app: Arc<App>) {
    tokio::join!(watch_catalogs(&app), watch_quotas(&app));
}

async fn watch_catalogs(app: &Arc<App>) {
    let interval = || app.snapshot().plugins.codex_fidelity().map_or(0, |p| p.catalog_refresh_seconds);
    loop {
        tokio::time::sleep(WATCH).await;
        for batch in app.pool.catalogs_due(interval()).chunks(4) {
            let mut reads = JoinSet::new();
            for account in batch.iter().cloned() {
                let app = app.clone();
                reads.spawn(async move {
                    let snapshot = app.snapshot();
                    if let Some(settings) = snapshot.plugins.codex_fidelity() {
                        app.pool.refresh_catalog(&account, settings.catalog_refresh_seconds, settings.cli_version.as_ref()).await;
                    }
                });
            }
            while let Some(done) = reads.join_next().await {
                if let Err(error) = done { log::warn!("模型目录刷新任务异常：{error}"); }
            }
        }
    }
}

async fn watch_quotas(app: &Arc<App>) {
    loop {
        tokio::time::sleep(WATCH).await;
        let mut reads = JoinSet::new();
        let warmup = app.snapshot().plugins.codex_fidelity().map_or(0, |p| p.quota_warmup_seconds);
        for account in app.pool.usage_due(base::now_ms(), warmup) {
            let app = app.clone();
            // 失败原因记在账号上。
            reads.spawn(async move { app.pool.scheduled_limits(&app, account).await });
        }
        while let Some(done) = reads.join_next().await {
            if let Err(e) = done {
                app.notices.raise("error", "usage", Said::new("notice.usage_task").with("detail", e.to_string()));
            }
        }
    }
}

/// 同时探几个渠道的接口，每个发一个列表请求，再一口气发五个。探完只等模型回答的不占名额。
const DISCOVERS: usize = 8;
/// 这么久还没探完的是慢渠道，只是在等网络，也不再占名额，免得挡住后来的。
const SLOW: Duration = Duration::from_secs(2);
/// 连慢的一起，最多同时检测几个。
const DISCOVERS_MOST: usize = 32;
/// 暂时的失败隔多久再试，每次翻倍。
const RETRY_FIRST: Duration = Duration::from_secs(10);
const RETRY_LONGEST: Duration = Duration::from_secs(600);
/// 自动再试几次，前后约半小时。之后等改配置、点“重新检测”或重启。
const RETRIES: u32 = 8;

/// 一个没检测完的渠道。
struct Job {
    /// 地址、密钥和代理的摘要。变了就从头来。
    mark: u64,
    account: u32,
    failed: u32,
    /// 到点就开始。正在检测，或不再重试时是空的。
    due: Option<Instant>,
    /// 同一个时刻的毫秒时间戳，给页面看。
    retry_ms: i64,
    /// 正在检测，从什么时候开始的。
    since: Option<Instant>,
    /// 接口还没探完。
    probing: bool,
    /// 上次怎么失败的。
    broken: Option<Broken>,
}

impl Job {
    /// 占着名额的，最晚占到什么时候。
    fn holds(&self, now: Instant) -> Option<Instant> {
        self.since.filter(|_| self.probing).map(|since| since + SLOW).filter(|&until| until > now)
    }
}

/// 存下一批检测结果，只写一次盘。渠道删了、换了地址，或别处已经测完的不动。
fn keep(app: &App, all: Vec<(u32, Found)>) -> Result<(), EditError> {
    if all.is_empty() {
        return Ok(());
    }
    let models = |found: &Found| found.discovery.as_ref().is_some_and(|d| !d.models.is_empty());
    app.update(None, |draft| {
        for (id, found) in all {
            let Some(at) = draft.now.channel(id).filter(|c| c.base_url == found.from) else { continue };
            let old = draft.cache.get(&id).filter(|old| old.from == found.from);
            let old = old.filter(|old| old.discovery.as_ref().is_some_and(|d| !d.endpoints.is_empty()));
            // 前半段的结果只能补上空缺，不能盖掉已有的模型。
            let stale = old.is_some_and(|old| !old.partial || found.partial && (models(old) || !models(&found)));
            if !stale {
                draft.cache.insert(id, Found { hidden: at.hidden.clone(), ..found });
            }
        }
        Ok(())
    })
}

/// 一次检测结束：记下没成的原因，定下什么时候再试。
fn settle(app: &App, job: &mut Job, broken: Option<Broken>) {
    job.since = None;
    job.broken = broken.map(|broken| Broken {
        why: app.secrets.mask_said(broken.why, &[]),
        again: broken.again && job.failed < RETRIES,
        ..broken
    });
    if job.broken.as_ref().is_some_and(|broken| broken.again) {
        let wait = RETRY_FIRST.saturating_mul(1 << job.failed).min(RETRY_LONGEST);
        job.due = Some(Instant::now() + wait);
        job.retry_ms = base::now_ms() + i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
        job.failed += 1;
    } else {
        job.retry_ms = 0;
    }
}

/// 把每个渠道检测到哪一步、为什么失败交给页面和横幅。时间 O(渠道数 · log 渠道数)。
fn publish(app: &App, config: &Config, jobs: &BTreeMap<u32, Job>, now: Instant) {
    let mut checks = BTreeMap::new();
    let mut troubles = BTreeMap::new();
    for (&id, job) in jobs {
        let state = match job.due {
            _ if job.since.is_some() => "running",
            Some(due) if due <= now => "waiting",
            _ if job.broken.is_some() => "failed",
            _ => continue,
        };
        let (cause, reason) = job.broken.as_ref().map(|b| (b.cause.clone(), b.why.clone())).unzip();
        let retry_ms = if state == "failed" { job.retry_ms } else { 0 };
        checks.insert(id, Check { state, account: job.account, cause, reason, retry_ms });
        let found = config.channels.iter().enumerate().find(|(_, c)| c.id == id);
        if let (Some(broken), Some((at, channel))) = (&job.broken, found) {
            let trouble = Trouble {
                at,
                name: channel.name.clone(),
                level: "warn",
                cause: broken.cause.clone(),
                why: broken.why.clone(),
                usable: !channel.discovery.endpoints.is_empty(),
                again: broken.again,
            };
            troubles.insert(id, trouble);
        }
    }
    *app.checks() = checks;
    app.notices.channels(Finder::Check, troubles);
}

/// 在后台检测有地址却没测完的渠道：新加的、手写的、`discovery.json` 被删的，和上次测到一半就退出的。
/// 检测各跑各的，结果都交回这里存，不会互相盖掉；同时到的一起存，只写一次盘。没有要等的重试时，只有改了配置才醒。
/// 每次醒来 O(渠道数)。
pub(crate) async fn find_endpoints(app: Arc<App>) {
    let mut jobs: BTreeMap<u32, Job> = BTreeMap::new();
    let mut running = JoinSet::new();
    let (early_in, mut early_out) = mpsc::unbounded_channel();
    loop {
        let config = app.config();
        let now = Instant::now();
        let partial = block_in_place(|| app.file().partial());
        let mut open = BTreeSet::new();
        // 没失败过、还没有接口的新渠道排在重试和旧渠道复查前面。
        let mut order: Vec<_> = config.channels.iter()
            .filter(|c| c.enabled && !c.base_url.is_empty() && cloud::can_probe(c))
            .collect();
        let mut taken = jobs.values().filter(|job| job.holds(now).is_some()).count();
        order.sort_by_key(|c| !c.discovery.endpoints.is_empty() || jobs.get(&c.id).is_some_and(|job| job.failed > 0));
        for channel in order {
            let id = channel.id;
            if !channel.discovery.endpoints.is_empty() && !partial.contains(&id) {
                continue;
            }
            let Some((account, key)) = usable_key(&app, channel) else { continue };
            open.insert(id);
            let proxy = proxy_for(&config, channel, "");
            let mark = format!("{}\n{key}\n{proxy}\n{}", channel.base_url, channel.allow_private);
            let mark = app.secrets.fingerprint(mark.as_bytes());
            let fresh = || Job {
                mark,
                account,
                failed: 0,
                due: Some(now),
                retry_ms: 0,
                since: None,
                probing: false,
                broken: None,
            };
            let job = jobs.entry(id).or_insert_with(fresh);
            if job.mark != mark {
                *job = fresh();
            }
            let full = taken >= DISCOVERS || running.len() >= DISCOVERS_MOST;
            if full || job.due.is_none_or(|due| due > now) {
                continue;
            }
            job.due = None;
            job.since = Some(now);
            job.probing = true;
            taken += 1;
            let (app, channel, early_in) = (app.clone(), channel.clone(), early_in.clone());
            let work = async move {
                let early = |step| {
                    let found = match step {
                        Step::Probed => None,
                        Step::Usable(discovery) => {
                            let from = channel.base_url.clone();
                            Some(Found { from, discovery: Some(discovery), partial: true, hidden: Vec::new() })
                        }
                    };
                    // 收的一端没了，说明程序正在退出。
                    let _ = early_in.send((id, mark, found));
                };
                admin::discover_channel(&app, &channel, (account, &key), Some(&early)).await
            };
            // 多包一层，出错退出时也知道是哪个渠道。
            running.spawn(async move { (id, mark, tokio::spawn(work).await) });
        }
        jobs.retain(|id, _| open.contains(id));
        publish(&app, &config, &jobs, now);
        app.notices.retain(|code| match code.split_once('.') {
            Some(("usage", id)) => id.parse().is_ok_and(|id| config.account(id).is_some()),
            _ => true,
        });
        // 名额满了，就等有一个探完，或有一个慢到让出名额。
        let wake = if running.len() >= DISCOVERS_MOST {
            None
        } else if taken >= DISCOVERS {
            jobs.values().filter_map(|job| job.holds(now)).min()
        } else {
            jobs.values().filter_map(|job| job.due).min()
        };
        let retry = async {
            match wake {
                Some(due) => sleep_until(due).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            // 先看配置：地址或密钥刚改过，旧结果就作废。
            biased;
            () = app.changed.notified() => {}
            Some(first) = early_out.recv() => {
                let more = std::iter::from_fn(|| early_out.try_recv().ok());
                let mut found = Vec::new();
                for (id, mark, one) in std::iter::once(first).chain(more) {
                    let Some(job) = jobs.get_mut(&id).filter(|job| job.mark == mark) else { continue };
                    job.probing = false;
                    found.extend(one.map(|one| (id, one)));
                }
                let ids: Vec<u32> = found.iter().map(|(id, _)| *id).collect();
                // 端点和模型先存下，渠道立刻能接请求。
                match keep(&app, found) {
                    Ok(()) if ids.is_empty() => {}
                    Ok(()) => app.warm(),
                    Err(e) => {
                        for id in ids {
                            if let Some(job) = jobs.get_mut(&id) {
                                job.broken = Some(Broken::later(Fault::Internal, e.clone()));
                            }
                        }
                    }
                }
            }
            Some(first) = running.join_next() => {
                let mut found = Vec::new();
                for done in std::iter::once(first).chain(std::iter::from_fn(|| running.try_join_next())) {
                    let (id, mark, result) = match done {
                        Ok(done) => done,
                        Err(e) => {
                            let say = Said::new("notice.discover_task").with("detail", e.to_string());
                            app.notices.raise("error", "discover", say);
                            continue;
                        }
                    };
                    let Some(job) = jobs.get_mut(&id).filter(|job| job.mark == mark) else { continue };
                    match result {
                        Ok(Ok(one)) => found.push((id, one)),
                        Ok(Err(broken)) => settle(&app, job, Some(broken)),
                        // 出错的位置由 `report_panic` 另外报出来。
                        Err(_) => settle(&app, job, Some(Broken::fixed(Fault::Internal, Said::new("detect.crashed")))),
                    }
                }
                let ids: Vec<u32> = found.iter().map(|(id, _)| *id).collect();
                let kept = keep(&app, found);
                for id in ids {
                    let Some(job) = jobs.get_mut(&id) else { continue };
                    if kept.is_ok() {
                        // 检测通了，之前查余额留下的错就过时了。
                        app.pool.forget_balance(id, true);
                    }
                    settle(&app, job, kept.clone().err().map(|e| Broken::later(Fault::Internal, e)));
                }
            }
            () = retry => {}
        }
    }
}
