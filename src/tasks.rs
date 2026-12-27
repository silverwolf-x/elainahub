//! 后台盯着的几件事：手改的配置、日志和插件的健康、还没探测过的渠道。
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::task::block_in_place;

use crate::config::{self, EditError};
use crate::{App, admin};

/// 每隔多久看一次。
const WATCH: Duration = Duration::from_secs(2);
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

/// 现在该挂出来的问题：日志写不进去、外部插件暂停、插件停用或出错。O(插件数)。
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
    let folder = plugins.events().into_iter().rfind(|e| e.plugin.is_empty() && e.kind != "info");
    if let Some(event) = folder {
        add("plugins".into(), event.text.clone(), format!("Plugin folder problem: {}", event.text));
    }
    for plugin in plugins.views().into_iter().filter(|p| p.enabled && (paused.is_empty() || p.stopped != paused)) {
        let id = plugin.id;
        if !plugin.stopped.is_empty() {
            let why = plugin.stopped;
            add(format!("plugin.{id}"), format!("插件 {id} 没有运行：{why}"), format!("Plugin {id} is off: {why}"));
        } else if plugin.errors > 0 && plugin.manifest["on_error"] == "fail" {
            let why = plugin.last_error;
            add(
                format!("plugin.{id}"),
                format!("插件 {id} 出错，有请求因此失败：{why}"),
                format!("Plugin {id} failed and so did a request: {why}"),
            );
        }
    }
    all
}

/// 有问题时说出来，好了就撤掉。
pub(crate) async fn watch_health(app: Arc<App>) {
    let mut shown = Banners::new();
    loop {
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
            let Some((_, key)) = admin::usable_key(&app, channel, None) else { continue };
            let mark = app.secrets.fingerprint(format!("{}\n{key}", channel.base_url).as_bytes());
            if tried.insert(channel.id, mark) == Some(mark) {
                continue;
            }
            let code = format!("discover.{}", channel.id);
            let done = match admin::discover_channel(&app, channel, &key).await {
                Ok(found) => app.update(None, |draft| {
                    if let Some(at) = draft.now.channel(channel.id).filter(|c| c.base_url == channel.base_url) {
                        draft.cache.insert(channel.id, config::Found { hidden: at.hidden.clone(), ..found });
                    }
                    Ok(())
                }),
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
