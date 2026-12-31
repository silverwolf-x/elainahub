//! 清单里的 `[[feed]]`：定时下载一个文件交给插件。不在转发路径上。
//! 只有启用着的插件才下载。插件不收就继续用旧的，原因留给界面看。
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use elaina_plugin::task;
use flate2::bufread::GzDecoder;
use http_body_util::{BodyExt, Limited};
use hyper::header::{ACCEPT_ENCODING, CONTENT_ENCODING, ETAG, HeaderValue, IF_NONE_MATCH, USER_AGENT};
use hyper::{Request, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::task::block_in_place;

use super::instance::Instance;
use super::manifest::Feed;
use super::task::{Job, action as task_action, blocking, boot};
use super::{coded, said};
use crate::accounts::oauth;
use crate::config::disk;
use crate::forward::upload::SendBody;
use crate::forward::upstream::explain;
use crate::said::Said;
use crate::{App, now_ms};

/// 收到的和解开压缩后的都不能超过它。
const MAX_BYTES: usize = 32 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);
const HOUR_MS: i64 = 3_600_000;

/// 存在数据文件旁边。
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Fetched {
    url: String,
    etag: String,
    /// 上次是哪个版本的程序和插件换算的。换了版本，同一个文件也可能换算出别的。
    reader: String,
    /// 上次成功的时间，内容没变也算。0 表示从来没有。
    pub fetched_ms: i64,
    checked_ms: i64,
    /// 上次失败的原因。没有表示正常。
    pub error: Option<Said>,
}

/// 插件不收这个文件时的回话：一串文字或 `said!`。
fn refusal(plugin: &Instance, told: &Value) -> Option<Said> {
    match told {
        Value::String(text) => Some(said(plugin.id(), text)),
        _ if told["key"].is_string() => Some(said(plugin.id(), &told.to_string())),
        _ => None,
    }
}

fn io_failed(key: &'static str, path: &Path, e: impl std::fmt::Display) -> Said {
    Said::new(key).with("path", path.display().to_string()).with("detail", e.to_string())
}

/// 数据文件和它的说明。
fn paths(data_dir: &Path, plugin: &Instance, feed: &Feed) -> (PathBuf, PathBuf) {
    let base = data_dir.join("feeds").join(format!("{}.{}", plugin.id(), feed.name));
    (base.with_added_extension("data"), base.with_added_extension("json"))
}

/// 读不懂就当作没有下载过，重新下载会盖掉它。
pub fn state(data_dir: &Path, plugin: &Instance, feed: &Feed) -> Fetched {
    let (_, note) = paths(data_dir, plugin, feed);
    match std::fs::read(&note) {
        Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|e| Fetched {
            error: Some(io_failed("error.feed.parse", &note, e)),
            ..Fetched::default()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Fetched::default(),
        Err(e) => Fetched {
            error: Some(io_failed("error.feed.read", &note, e)),
            ..Fetched::default()
        },
    }
}

/// 交给插件。`status` 是 0 表示上次存盘的。返回插件要存的内容，`None` 表示照原样存。
async fn offer(
    app: &Arc<App>,
    plugin: &Arc<Instance>,
    feed: &Feed,
    status: u16,
    data: Bytes,
) -> Result<Option<Bytes>, Said> {
    let job = Job { kind: task::FEED, status, name: feed.name.clone(), data, ..Job::tick() };
    let told = blocking(app.clone(), plugin.clone(), job).await.map_err(|why| said(plugin.id(), &why))?;
    if let Some(why) = refusal(plugin, &told) {
        return Err(why);
    }
    Ok(told["save"].as_str().map(|text| Bytes::from(text.to_owned())))
}

enum Got {
    New(Bytes, String),
    Unchanged,
    /// 地址上还没有这个文件。
    Missing,
}

/// 没收完、坏了、解开后太大的都不收。时间和空间 O(解开后的字节数)。
fn unzip(data: &[u8]) -> Result<Bytes, Said> {
    let mut all = Vec::new();
    let read = GzDecoder::new(data).take(MAX_BYTES as u64 + 1).read_to_end(&mut all);
    read.map_err(|e| Said::new("error.feed.damaged").with("detail", e.to_string()))?;
    if all.len() > MAX_BYTES {
        return Err(Said::new("error.feed.too_big"));
    }
    Ok(all.into())
}

async fn download(app: &App, url: &str, etag: &str) -> Result<Got, Said> {
    let client = app.upstreams.client(&app.config().proxy, oauth::endpoints().local)?;
    let mut request = Request::new(SendBody::from(Bytes::new()));
    *request.uri_mut() = url.parse().map_err(|e: hyper::http::uri::InvalidUri| {
        Said::new("error.feed.url").with("detail", e.to_string())
    })?;
    let headers = request.headers_mut();
    headers.insert(USER_AGENT, HeaderValue::from_static("elainahub"));
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    if let Ok(etag) = HeaderValue::from_str(etag)
        && !etag.is_empty()
    {
        headers.insert(IF_NONE_MATCH, etag);
    }
    let exchange = async {
        let response = client
            .request(request)
            .await
            .map_err(|e| Said::new("error.feed.connect").with("detail", explain(&e)))?;
        let (head, body) = response.into_parts();
        match head.status {
            StatusCode::NOT_MODIFIED => return Ok(Got::Unchanged),
            StatusCode::NOT_FOUND => return Ok(Got::Missing),
            StatusCode::OK => {}
            other => return Err(refused(other)),
        }
        let body = Limited::new(body, MAX_BYTES).collect().await;
        let body = body.map_err(|e| Said::new("error.feed.incomplete").with("detail", explain(&*e)))?;
        let mut body = body.to_bytes();
        if head.headers.get(CONTENT_ENCODING).is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"gzip")) {
            body = block_in_place(|| unzip(&body))?;
        }
        let etag = head.headers.get(ETAG).and_then(|v| v.to_str().ok()).unwrap_or_default();
        Ok(Got::New(body, etag.to_owned()))
    };
    tokio::time::timeout(TIMEOUT, exchange).await.unwrap_or_else(|_| {
        Err(Said::new("error.feed.timeout").with("n", TIMEOUT.as_secs()))
    })
}

fn refused(status: StatusCode) -> Said {
    Said::new("error.feed.http").with("status", status.as_u16())
}

fn save(path: &Path, data: &[u8]) -> Result<(), Said> {
    let write = || {
        path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
        disk::replace(path, data)
    };
    block_in_place(write).map_err(|e| io_failed("error.feed.write", path, e))
}

/// 插件一建好就交上次下载的，在它处理第一条记录之前。启动、重新打开、换文件都经过这里。
/// 不联网。时间 O(文件字节数)。
pub fn restore(data_dir: &Path, plugin: &Instance) {
    for feed in &plugin.manifest.feeds {
        let (file, note) = paths(data_dir, plugin, feed);
        let url = oauth::download_url(&feed.url);
        let now = state(data_dir, plugin, feed);
        if now.url != url || now.fetched_ms <= 0 {
            continue;
        }
        let given =
            std::fs::read(&file).map_err(|e| io_failed("error.feed.read", &file, e)).and_then(|data| {
                let told = boot(plugin, &feed.name, data.into()).map_err(|why| said(plugin.id(), &why))?;
                match refusal(plugin, &told) {
                    Some(why) => Err(why),
                    None => told["save"].as_str().map_or(Ok(()), |new| save(&file, new.as_bytes())),
                }
            });
        if let Err(why) = given {
            // 上次的用不了，不能再带 ETag，否则只会得到“没有变化”。
            plugin.complain(&coded(why.clone()));
            let lost = Fetched { url: url.to_string(), error: Some(why), ..Fetched::default() };
            let kept = serde_json::to_vec(&lost).map_err(|e| e.to_string());
            if let Err(why) = kept.and_then(|text| save(&note, &text).map_err(coded)) {
                plugin.complain(&why);
            }
        }
    }
}

/// 到期了就下载。`force` 是用户要马上取。
async fn renew(app: &Arc<App>, plugin: &Arc<Instance>, feed: &Feed, force: bool) -> Result<(), String> {
    let (file, note) = paths(&app.data_dir, plugin, feed);
    let url = oauth::download_url(&feed.url);
    let mut now = state(&app.data_dir, plugin, feed);
    if now.url != url {
        now = Fetched { url: url.to_string(), ..Fetched::default() };
    }
    let reader = format!("{}/{}", crate::embedded().release, plugin.manifest.version);
    let upgraded = now.reader != reader;
    if upgraded {
        now.etag.clear();
    }
    // 失败后一小时再试。
    let wait = if now.error.is_none() { i64::from(feed.hours) * HOUR_MS } else { HOUR_MS };
    let due = (upgraded && now.error.is_none()) || !(0..wait).contains(&(now_ms() - now.checked_ms));
    if !(due || force) || !app.snapshot().plugins.is_live(plugin) {
        return Ok(());
    }
    // 从没取到过、地址上也还没有：用内嵌的那份，不算出错，按平常的间隔再看。
    let mut unpublished = false;
    let done = async {
        match download(app, &url, &now.etag).await? {
            Got::New(data, etag) => {
                let better = offer(app, plugin, feed, StatusCode::OK.as_u16(), data.clone()).await?;
                save(&file, &better.unwrap_or(data))?;
                now.etag = etag;
            }
            Got::Unchanged => {}
            Got::Missing if now.fetched_ms == 0 => unpublished = true,
            Got::Missing => return Err(refused(StatusCode::NOT_FOUND)),
        }
        Ok::<(), Said>(())
    };
    let done = done.await;
    now.checked_ms = now_ms();
    match &done {
        Ok(()) => {
            if !unpublished {
                now.fetched_ms = now.checked_ms;
            }
            now.error = None;
            now.reader = reader;
        }
        Err(why) => {
            plugin.complain(&coded(Said::new("error.feed.fetch").with("url", url.to_string()).with("why", why.clone())));
            now.error = Some(why.clone());
        }
    }
    let text = serde_json::to_vec(&now).map_err(|e| e.to_string())?;
    save(&note, &text).map_err(coded).inspect_err(|why| plugin.complain(why))?;
    done.map_err(coded)
}

/// 用户按的按钮会改存盘的内容，和下载排队，免得互相盖掉。
pub async fn press(app: Arc<App>, plugin: Arc<Instance>, feed: &Feed, name: &str, args: &str) -> Result<(), String> {
    let _turn = plugin.feeding.lock().await;
    let told = task_action(app.clone(), plugin.clone(), name, args).await?;
    let data = told["save"].as_str().ok_or_else(|| coded(Said::new("error.feed.nothing")))?;
    save(&paths(&app.data_dir, &plugin, feed).0, data.as_bytes()).map_err(coded)
}

/// 同一个插件同时只跑一份。定时来的遇上正在跑的就算了，用户按的排队等。
pub async fn run(app: Arc<App>, plugin: Arc<Instance>, force: bool) -> Result<(), String> {
    let _turn = match plugin.feeding.try_lock() {
        Ok(turn) => turn,
        Err(_) if force => plugin.feeding.lock().await,
        Err(_) => return Ok(()),
    };
    let mut all = Ok(());
    for feed in &plugin.manifest.feeds {
        all = all.and(renew(&app, &plugin, feed, force).await);
    }
    all
}
