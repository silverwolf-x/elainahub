//! 后台盯着的几件事：手改的配置、日志和插件的健康、还没探测过的渠道。
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::{JoinError, JoinSet, block_in_place};
use tokio::time::{Instant, sleep_until};

use crate::config::{Config, EditError, Found};
use crate::discover::Broken;
use crate::notice::{Finder, Trouble};
use crate::types::{Check, Fault};
use crate::{App, admin, proxy_for};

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

type Banners = BTreeMap<String, (String, String)>;

/// 现在该挂出来的问题：日志写不进去、外部插件暂停、插件停用或出错。只看内存，O(插件数)。
fn troubles(app: &App) -> Banners {
    let mut all = Banners::new();
    let mut add = |code: String, zh: String, en: String| all.insert(code, (zh, en));
    let error = app.store.counters().error;
    if !error.is_empty() {
        add(
            "store".into(),
            format!("请求日志暂时写不进去：{error}。转发不受影响，会自动重试。"),
            format!("The request log cannot be written right now: {error}. Requests still work; retrying."),
        );
    }
    let plugins = app.snapshot().plugins.clone();
    let paused = plugins.paused();
    if !paused.is_empty() {
        add(
            "plugins_paused".into(),
            format!("{paused}。可以在插件页恢复。"),
            format!("External plugins are paused ({paused}). Resume them on the plugins page."),
        );
    }
    let folder = plugins.folder_trouble();
    if !folder.is_empty() {
        add("plugins".into(), folder.clone(), format!("Plugin folder problem: {folder}"));
    }
    for (id, off, why) in plugins.troubles() {
        let (zh, en) = if off {
            (format!("插件 {id} 没有运行：{why}"), format!("Plugin {id} is off: {why}"))
        } else {
            let en = format!("Plugin {id} failed and so did a request: {why}");
            (format!("插件 {id} 出错，有请求因此失败：{why}"), en)
        };
        add(format!("plugin.{id}"), zh, en);
    }
    for (id, name, name_en, why) in plugins.on_defaults() {
        add(
            format!("plugin_defaults.{id}"),
            format!(
                "插件「{name}」的设置没有生效，现在按默认设置运行，你在它那里填的内容（比如预算、手写价）都不算数：{why}"
            ),
            format!(
                "The settings of plugin \"{name_en}\" are not in force. It runs on its defaults, so what you \
                 entered there (such as budgets or your own prices) does not apply: {why}"
            ),
        );
    }
    for (id, label, why, why_en) in app.pool.dead() {
        let en = format!("Account {label} is no longer usable. {why_en}");
        add(format!("account.dead.{id}"), format!("账号「{label}」停用了。{why}"), en);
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
            if !plugins.folder_trouble().is_empty() {
                block_in_place(|| plugins.recheck_folder());
            }
        }
        let now = troubles(&app);
        for code in shown.keys().filter(|code| !now.contains_key(*code)) {
            app.notices.clear(code);
        }
        for (code, (zh, en)) in now.iter().filter(|(code, text)| shown.get(*code) != Some(*text)) {
            app.notices.raise("error", code, zh.as_str(), en.as_str());
        }
        shown = now;
        tokio::time::sleep(WATCH).await;
    }
}

/// 一次最多同时查几个账号的余额。
const BALANCES: usize = 4;

/// 按 `Pool::balance_due` 查余额。新加的账号几秒内查到。
pub(crate) async fn watch_balances(app: Arc<App>) {
    loop {
        tokio::time::sleep(WATCH).await;
        for batch in app.pool.balance_due(crate::now_ms()).chunks(BALANCES) {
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
                        format!("查余额的任务出错：{e}"),
                        format!("Reading balances failed: {e}"),
                    ),
                }
            }
        }
    }
}

/// 按 `Pool::usage_due` 查登录账号的官方用量，同时最多 4 个。
pub(crate) async fn watch_usage(app: Arc<App>) {
    loop {
        tokio::time::sleep(WATCH).await;
        for batch in app.pool.usage_due(crate::now_ms()).chunks(BALANCES) {
            let mut reads = JoinSet::new();
            for &id in batch {
                let app = app.clone();
                // 失败原因记在账号上。
                reads.spawn(async move { app.pool.usage(id).await });
            }
            while let Some(done) = reads.join_next().await {
                if let Err(e) = done {
                    app.notices.raise(
                        "error",
                        "usage",
                        format!("查用量的任务出错：{e}"),
                        format!("Reading usage failed: {e}"),
                    );
                }
            }
        }
    }
}

/// 同时检测几个渠道。每个要发十来个请求。
const DISCOVERS: usize = 8;
/// 测了这么久还没完的是慢渠道，只是在等网络，不再占名额，免得挡住后来的。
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
    /// 上次怎么失败的。
    broken: Option<Broken>,
}

/// 存下检测结果。渠道删了、换了地址，或别处已经测完，就不动。
fn keep(app: &App, id: u32, found: Found) -> Result<(), EditError> {
    let models = |found: &Found| found.discovery.as_ref().is_some_and(|d| !d.models.is_empty());
    app.update(None, |draft| {
        let Some(at) = draft.now.channel(id).filter(|c| c.base_url == found.from) else { return Ok(()) };
        let old = draft.cache.get(&id).filter(|old| old.from == found.from);
        let old = old.filter(|old| old.discovery.as_ref().is_some_and(|d| !d.endpoints.is_empty()));
        // 前半段的结果只能补上空缺，不能盖掉已有的模型。
        let stale = old.is_some_and(|old| !old.partial || found.partial && (models(old) || !models(&found)));
        if !stale {
            draft.cache.insert(id, Found { hidden: at.hidden.clone(), ..found });
        }
        Ok(())
    })
}

/// 一次检测结束：存下结果，或记下原因，定下什么时候再试。
fn settle(app: &App, id: u32, job: &mut Job, found: Result<Result<Found, Broken>, JoinError>) {
    let done = match found {
        // 检测通了，之前查余额留下的错就过时了。
        Ok(Ok(found)) => keep(app, id, found)
            .inspect(|()| app.pool.forget_balance(id, true))
            .map_err(|e| Broken::later(Fault::Internal, e.to_string())),
        Ok(Err(broken)) => Err(broken),
        // 出错的位置由 `report_panic` 另外报出来。
        Err(_) => Err(Broken::fixed(Fault::Internal, "检测时程序内部出错")),
    };
    job.since = None;
    job.broken = done.err().map(|broken| Broken {
        why: app.secrets.mask(broken.why),
        again: broken.again && job.failed < RETRIES,
        ..broken
    });
    if job.broken.as_ref().is_some_and(|broken| broken.again) {
        let wait = RETRY_FIRST.saturating_mul(1 << job.failed).min(RETRY_LONGEST);
        job.due = Some(Instant::now() + wait);
        job.retry_ms = crate::now_ms() + i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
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
        checks.insert(id, Check { state, account: job.account, cause, reason: reason.unwrap_or_default(), retry_ms });
        if let (Some(broken), Some(channel)) = (&job.broken, config.channel(id)) {
            let trouble = Trouble {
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
/// 检测各跑各的，结果都交回这里逐条存，不会互相盖掉。没有要等的重试时，只有改了配置才醒。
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
        let mut order: Vec<_> = config.channels.iter().filter(|c| c.enabled && !c.base_url.is_empty()).collect();
        let mut taken = jobs.values().filter(|job| job.since.is_some_and(|since| since + SLOW > now)).count();
        order.sort_by_key(|c| !c.discovery.endpoints.is_empty() || jobs.get(&c.id).is_some_and(|job| job.failed > 0));
        for channel in order {
            let id = channel.id;
            if !channel.discovery.endpoints.is_empty() && !partial.contains(&id) {
                continue;
            }
            let Some((account, key)) = admin::usable_key(&app, channel, None) else { continue };
            open.insert(id);
            let proxy = proxy_for(&config, channel, "");
            let mark = format!("{}\n{key}\n{proxy}\n{}", channel.base_url, channel.allow_private);
            let mark = app.secrets.fingerprint(mark.as_bytes());
            let fresh = || Job { mark, account, failed: 0, due: Some(now), retry_ms: 0, since: None, broken: None };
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
            taken += 1;
            let (app, channel, early_in) = (app.clone(), channel.clone(), early_in.clone());
            let work = async move {
                let early = |discovery| {
                    let from = channel.base_url.clone();
                    let found = Found { from, discovery: Some(discovery), partial: true, hidden: Vec::new() };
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
        // 名额满了，就等有一个结束，或有一个慢到让出名额。
        let wake = if running.len() >= DISCOVERS_MOST {
            None
        } else if taken >= DISCOVERS {
            jobs.values().filter_map(|job| job.since).map(|since| since + SLOW).filter(|&at| at > now).min()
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
            Some((id, mark, found)) = early_out.recv() => {
                if let Some(job) = jobs.get_mut(&id).filter(|job| job.mark == mark) {
                    // 端点和模型先存下，渠道立刻能接请求。
                    match keep(&app, id, found) {
                        Ok(()) => app.warm(),
                        Err(e) => job.broken = Some(Broken::later(Fault::Internal, e.to_string())),
                    }
                }
            }
            Some(done) = running.join_next() => match done {
                Ok((id, mark, found)) => {
                    if let Some(job) = jobs.get_mut(&id).filter(|job| job.mark == mark) {
                        settle(&app, id, job, found);
                    }
                }
                Err(e) => app.notices.raise(
                    "error",
                    "discover",
                    format!("检测渠道的任务出错：{e}"),
                    format!("Checking a channel failed: {e}"),
                ),
            },
            () = retry => {}
        }
    }
}
