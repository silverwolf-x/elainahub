//! 清单里的 `[[feed]]`：定时下载一个文件交给插件。不在转发路径上。
//! 只有启用着的插件才下载。插件不收就继续用旧的，原因留给界面看。
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use bytes::Bytes;
use elaina_plugin::task;
use http_body_util::{BodyExt, Limited};
use hyper::header::{ACCEPT_ENCODING, ETAG, HeaderValue, IF_NONE_MATCH, USER_AGENT};
use hyper::{Request, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::task::block_in_place;

use super::instance::Instance;
use super::manifest::Feed;
use super::task::{Job, blocking};
use crate::config::disk;
use crate::oauth;
use crate::upload::SendBody;
use crate::upstream::explain;
use crate::{App, now_ms};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);
const HOUR_MS: i64 = 3_600_000;

/// 存在数据文件旁边。
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Fetched {
    url: String,
    etag: String,
    /// 上次成功的时间，内容没变也算。0 表示从来没有。
    pub fetched_ms: i64,
    checked_ms: i64,
    /// 上次失败的原因。空串表示正常。
    pub error: String,
}

/// 数据文件和它的说明。
fn paths(app: &App, plugin: &Instance, feed: &Feed) -> (PathBuf, PathBuf) {
    let base = app.data_dir.join("feeds").join(format!("{}.{}", plugin.id(), feed.name));
    (base.with_added_extension("data"), base.with_added_extension("json"))
}

/// 读不懂就当作没有下载过，重新下载会盖掉它。
pub fn state(app: &App, plugin: &Instance, feed: &Feed) -> Fetched {
    let (_, note) = paths(app, plugin, feed);
    match std::fs::read(&note) {
        Ok(text) => serde_json::from_slice(&text)
            .unwrap_or_else(|e| Fetched { error: format!("{} 读不懂：{e}", note.display()), ..Fetched::default() }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Fetched::default(),
        Err(e) => Fetched { error: format!("读不了 {}：{e}", note.display()), ..Fetched::default() },
    }
}

async fn offer(app: &Arc<App>, plugin: &Arc<Instance>, feed: &Feed, data: Bytes) -> Result<(), String> {
    let job = Job { kind: task::FEED, name: feed.name.clone(), data, ..Job::tick() };
    match blocking(app.clone(), plugin.clone(), job).await? {
        Value::String(why) => Err(why),
        _ => Ok(()),
    }
}

enum Got {
    New(Bytes, String),
    Unchanged,
    /// 地址上还没有这个文件。
    Missing,
}

async fn download(app: &App, url: &str, etag: &str) -> Result<Got, String> {
    let client = app.upstreams.client("", oauth::endpoints().local)?;
    let mut request = Request::new(SendBody::from(Bytes::new()));
    *request.uri_mut() = url.parse().map_err(|e| format!("地址无效：{e}"))?;
    let headers = request.headers_mut();
    headers.insert(USER_AGENT, HeaderValue::from_static("elainahub"));
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    if let Ok(etag) = HeaderValue::from_str(etag)
        && !etag.is_empty()
    {
        headers.insert(IF_NONE_MATCH, etag);
    }
    let exchange = async {
        let response = client.request(request).await.map_err(|e| format!("连接失败：{}", explain(&e)))?;
        let (head, body) = response.into_parts();
        match head.status {
            StatusCode::NOT_MODIFIED => return Ok(Got::Unchanged),
            StatusCode::NOT_FOUND => return Ok(Got::Missing),
            StatusCode::OK => {}
            other => return Err(format!("HTTP {}", other.as_u16())),
        }
        let body = Limited::new(body, MAX_BYTES).collect().await;
        let body = body.map_err(|e| format!("没有收完，上限 4 MiB：{}", explain(&*e)))?.to_bytes();
        let etag = head.headers.get(ETAG).and_then(|v| v.to_str().ok()).unwrap_or_default();
        Ok(Got::New(body, etag.to_owned()))
    };
    tokio::time::timeout(TIMEOUT, exchange).await.unwrap_or_else(|_| Err(format!("{} 秒没有下载完", TIMEOUT.as_secs())))
}

fn save(path: &Path, data: &[u8]) -> Result<(), String> {
    let write = || {
        path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
        disk::replace(path, data)
    };
    block_in_place(write).map_err(|e| format!("写不了 {}：{e}", path.display()))
}

/// 插件刚启动时先交上次下载的，到期了再下载。`force` 是用户要马上取。
async fn renew(app: &Arc<App>, plugin: &Arc<Instance>, feed: &Feed, first: bool, force: bool) -> Result<(), String> {
    let (file, note) = paths(app, plugin, feed);
    let url = oauth::download_url(&feed.url);
    let mut now = state(app, plugin, feed);
    if now.url != url {
        now = Fetched { url: url.to_string(), ..Fetched::default() };
    } else if first && now.fetched_ms > 0 {
        let old = std::fs::read(&file).map_err(|e| format!("读不了 {}：{e}", file.display()));
        let given = match old {
            Ok(data) => offer(app, plugin, feed, data.into()).await,
            Err(why) => Err(why),
        };
        if let Err(why) = given {
            // 上次的用不了，不能再带 ETag，否则只会得到“没有变化”。
            plugin.complain(&why);
            now = Fetched { url: url.to_string(), error: why, ..Fetched::default() };
        }
    }
    // 失败后一小时再试。
    let wait = if now.error.is_empty() { i64::from(feed.hours) * HOUR_MS } else { HOUR_MS };
    let due = !(0..wait).contains(&(now_ms() - now.checked_ms));
    if !(due || force) || !app.snapshot().plugins.is_live(plugin) {
        return Ok(());
    }
    // 从没取到过、地址上也还没有：用内嵌的那份，不算出错，按平常的间隔再看。
    let mut unpublished = false;
    let done = async {
        match download(app, &url, &now.etag).await? {
            Got::New(data, etag) => {
                offer(app, plugin, feed, data.clone()).await?;
                save(&file, &data)?;
                now.etag = etag;
            }
            Got::Unchanged => {}
            Got::Missing if now.fetched_ms == 0 => unpublished = true,
            Got::Missing => return Err("HTTP 404".to_owned()),
        }
        Ok::<(), String>(())
    };
    let done = done.await.map_err(|why| format!("取 {url} 失败：{why}"));
    now.checked_ms = now_ms();
    match &done {
        Ok(()) => {
            if !unpublished {
                now.fetched_ms = now.checked_ms;
            }
            now.error.clear();
        }
        Err(why) => {
            plugin.complain(why);
            now.error.clone_from(why);
        }
    }
    let text = serde_json::to_vec(&now).map_err(|e| e.to_string())?;
    save(&note, &text).inspect_err(|why| plugin.complain(why))?;
    done
}

/// 同一个插件同时只跑一份。定时来的遇上正在跑的就算了，用户按的排队等。
pub async fn run(app: Arc<App>, plugin: Arc<Instance>, force: bool) -> Result<(), String> {
    let _turn = match plugin.feeding.try_lock() {
        Ok(turn) => turn,
        Err(_) if force => plugin.feeding.lock().await,
        Err(_) => return Ok(()),
    };
    let first = !plugin.fed.swap(true, Relaxed);
    let mut all = Ok(());
    for feed in &plugin.manifest.feeds {
        all = all.and(renew(&app, &plugin, feed, first, force).await);
    }
    all
}
