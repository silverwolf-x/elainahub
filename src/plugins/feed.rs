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
use tokio::task::block_in_place;

use super::instance::Instance;
use super::manifest::Feed;
use super::task::{Job, action as task_action, blocking, boot};
use crate::config::disk;
use crate::oauth;
use crate::upload::SendBody;
use crate::upstream::explain;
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
    /// 上次成功的时间，内容没变也算。0 表示从来没有。
    pub fetched_ms: i64,
    checked_ms: i64,
    /// 上次失败的原因。空串表示正常。
    pub error: String,
    pub error_en: String,
}

/// 失败的原因，页面按语言显示其中一句。
struct Why {
    zh: String,
    en: String,
}

fn why(zh: impl Into<String>, en: impl Into<String>) -> Why {
    Why { zh: zh.into(), en: en.into() }
}

/// 只有一种说法的，两种语言都给它。
impl From<String> for Why {
    fn from(text: String) -> Why {
        Why { en: text.clone(), zh: text }
    }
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
            error: format!("{} 读不懂：{e}", note.display()),
            error_en: format!("Cannot parse {}: {e}", note.display()),
            ..Fetched::default()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Fetched::default(),
        Err(e) => Fetched {
            error: format!("读不了 {}：{e}", note.display()),
            error_en: format!("Cannot read {}: {e}", note.display()),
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
) -> Result<Option<Bytes>, Why> {
    let job = Job { kind: task::FEED, status, name: feed.name.clone(), data, ..Job::tick() };
    let told = blocking(app.clone(), plugin.clone(), job).await?;
    let text = |field: &str| told[field].as_str().map(str::to_owned);
    if let Some(why) = told.as_str() {
        return Err(why.to_owned().into());
    }
    if let (Some(zh), Some(en)) = (text("zh"), text("en")) {
        return Err(why(zh, en));
    }
    Ok(text("save").map(Bytes::from))
}

enum Got {
    New(Bytes, String),
    Unchanged,
    /// 地址上还没有这个文件。
    Missing,
}

/// 没收完、坏了、解开后太大的都不收。时间和空间 O(解开后的字节数)。
fn unzip(data: &[u8]) -> Result<Bytes, Why> {
    let mut all = Vec::new();
    let read = GzDecoder::new(data).take(MAX_BYTES as u64 + 1).read_to_end(&mut all);
    read.map_err(|e| {
        let en = format!("the compressed data is incomplete or damaged: {e}");
        why(format!("压缩的内容不完整或坏了：{e}"), en)
    })?;
    if all.len() > MAX_BYTES {
        return Err(why("解开压缩后超过了 32 MiB", "the file is larger than 32 MiB once decompressed"));
    }
    Ok(all.into())
}

async fn download(app: &App, url: &str, etag: &str) -> Result<Got, Why> {
    let client = app.upstreams.client("", oauth::endpoints().local)?;
    let mut request = Request::new(SendBody::from(Bytes::new()));
    *request.uri_mut() = url.parse().map_err(|e| format!("地址无效：{e}"))?;
    let headers = request.headers_mut();
    headers.insert(USER_AGENT, HeaderValue::from_static("elainahub"));
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    if let Ok(etag) = HeaderValue::from_str(etag)
        && !etag.is_empty()
    {
        headers.insert(IF_NONE_MATCH, etag);
    }
    let exchange = async {
        let response = client.request(request).await.map_err(|e| {
            let en = "connection failed; check the network or the proxy in Settings";
            why(format!("连接失败：{}", explain(&e)), en)
        })?;
        let (head, body) = response.into_parts();
        match head.status {
            StatusCode::NOT_MODIFIED => return Ok(Got::Unchanged),
            StatusCode::NOT_FOUND => return Ok(Got::Missing),
            StatusCode::OK => {}
            other => return Err(refused(other)),
        }
        let body = Limited::new(body, MAX_BYTES).collect().await;
        let body = body.map_err(|e| {
            let en = "the download stopped halfway, or the file is larger than 32 MiB";
            why(format!("没有收完，或超过了 32 MiB：{}", explain(&*e)), en)
        })?;
        let mut body = body.to_bytes();
        if head.headers.get(CONTENT_ENCODING).is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"gzip")) {
            body = block_in_place(|| unzip(&body))?;
        }
        let etag = head.headers.get(ETAG).and_then(|v| v.to_str().ok()).unwrap_or_default();
        Ok(Got::New(body, etag.to_owned()))
    };
    tokio::time::timeout(TIMEOUT, exchange).await.unwrap_or_else(|_| {
        let limit = TIMEOUT.as_secs();
        Err(why(format!("{limit} 秒没有下载完"), format!("the download did not finish within {limit} seconds")))
    })
}

fn refused(status: StatusCode) -> Why {
    let code = status.as_u16();
    why(format!("网站回了 HTTP {code}"), format!("the server answered HTTP {code}"))
}

fn save(path: &Path, data: &[u8]) -> Result<(), String> {
    let write = || {
        path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
        disk::replace(path, data)
    };
    block_in_place(write).map_err(|e| format!("写不了 {}：{e}", path.display()))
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
            std::fs::read(&file).map_err(|e| Why::from(format!("读不了 {}：{e}", file.display()))).and_then(|data| {
                let told = boot(plugin, &feed.name, data.into())?;
                match (told["zh"].as_str(), told["en"].as_str()) {
                    (Some(zh), Some(en)) => Err(why(zh, en)),
                    _ => told["save"].as_str().map_or(Ok(()), |new| save(&file, new.as_bytes()).map_err(Why::from)),
                }
            });
        if let Err(Why { zh, en }) = given {
            // 上次的用不了，不能再带 ETag，否则只会得到“没有变化”。
            plugin.complain(&zh);
            let lost = Fetched { url: url.to_string(), error: zh, error_en: en, ..Fetched::default() };
            let kept = serde_json::to_vec(&lost).map_err(|e| e.to_string());
            if let Err(why) = kept.and_then(|text| save(&note, &text)) {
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
                let better = offer(app, plugin, feed, StatusCode::OK.as_u16(), data.clone()).await?;
                save(&file, &better.unwrap_or(data))?;
                now.etag = etag;
            }
            Got::Unchanged => {}
            Got::Missing if now.fetched_ms == 0 => unpublished = true,
            Got::Missing => return Err(refused(StatusCode::NOT_FOUND)),
        }
        Ok::<(), Why>(())
    };
    let done = done.await;
    now.checked_ms = now_ms();
    match &done {
        Ok(()) => {
            if !unpublished {
                now.fetched_ms = now.checked_ms;
            }
            now.error.clear();
            now.error_en.clear();
        }
        Err(Why { zh, en }) => {
            plugin.complain(&format!("取 {url} 失败：{zh}"));
            now.error.clone_from(zh);
            now.error_en.clone_from(en);
        }
    }
    let text = serde_json::to_vec(&now).map_err(|e| e.to_string())?;
    save(&note, &text).inspect_err(|why| plugin.complain(why))?;
    done.map_err(|why| why.zh)
}

/// 用户按的按钮会改存盘的内容，和下载排队，免得互相盖掉。
pub async fn press(app: Arc<App>, plugin: Arc<Instance>, feed: &Feed, name: &str, args: &str) -> Result<(), String> {
    let _turn = plugin.feeding.lock().await;
    let told = task_action(app.clone(), plugin.clone(), name, args).await?;
    let data = told["save"].as_str().ok_or("插件没有给出要存的内容")?;
    save(&paths(&app.data_dir, &plugin, feed).0, data.as_bytes())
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
