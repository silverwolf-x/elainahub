//! 后台盯着的几件事：手改的配置、日志和插件的健康、还没探测过的渠道。
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::task::block_in_place;

use crate::config::{self, EditError};
use crate::{App, admin};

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
            let mut reads = tokio::task::JoinSet::new();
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
            let mut reads = tokio::task::JoinSet::new();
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

/// 有地址却没有端点的渠道（手写的，或 `discovery.json` 被删）在后台探测。同一地址和密钥只试一次。
pub(crate) async fn find_endpoints(app: Arc<App>) {
    let mut tried: BTreeMap<u32, u64> = BTreeMap::new();
    loop {
        let config = app.config();
        app.notices.retain(|code| match code.split_once('.') {
            Some(("discover", id)) => {
                config.channels.iter().any(|c| c.id.to_string() == id && c.discovery.endpoints.is_empty())
            }
            Some(("usage", id)) => id.parse().is_ok_and(|id| config.account(id).is_some()),
            _ => true,
        });
        for channel in config.channels.iter().filter(|c| c.enabled && !c.base_url.is_empty()) {
            if !channel.discovery.endpoints.is_empty() {
                continue;
            }
            let Some((account, key)) = admin::usable_key(&app, channel, None) else { continue };
            let mark = app.secrets.fingerprint(format!("{}\n{key}", channel.base_url).as_bytes());
            if tried.insert(channel.id, mark) == Some(mark) {
                continue;
            }
            let code = format!("discover.{}", channel.id);
            let save = |found: config::Found| {
                app.update(None, |draft| {
                    if let Some(at) = draft.now.channel(channel.id).filter(|c| c.base_url == channel.base_url) {
                        draft.cache.insert(channel.id, config::Found { hidden: at.hidden.clone(), ..found });
                    }
                    Ok(())
                })
            };
            // 第一段结果先落盘，渠道立刻能接请求。存不下时记到横幅，不吞掉。
            let early = |discovery| {
                let found =
                    config::Found { from: channel.base_url.clone(), discovery: Some(discovery), hidden: Vec::new() };
                match save(found) {
                    Ok(()) => app.warm(),
                    Err(why) => app.notices.raise("warn", &code, why.to_string(), why.to_string()),
                }
            };
            let done = match admin::discover_channel(&app, channel, (account, &key), Some(&early)).await {
                Ok(found) => save(found),
                Err(why) => Err(EditError::Invalid(why)),
            };
            match done {
                Ok(()) => app.notices.clear(&code),
                Err(why) => app.notices.raise(
                    "warn",
                    &code,
                    format!("渠道「{}」探测失败，暂时不能用：{why}", channel.name),
                    format!("Probing channel \"{}\" failed, so it cannot be used yet: {why}", channel.name),
                ),
            }
        }
        app.changed.notified().await;
    }
}
