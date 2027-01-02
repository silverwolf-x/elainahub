//! 清单里的 `[[feed]]`：定时下载几份文件，拼成一份交给插件。不在转发路径上。
//! 只有启用着的插件才下载。插件不收就继续用旧的，原因留给界面看。
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use elaina_plugin::task;
use flate2::bufread::GzDecoder;
use http_body_util::{BodyExt, Limited};
use hyper::header::{ACCEPT_ENCODING, CONTENT_ENCODING, HeaderValue, USER_AGENT};
use hyper::{Request, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::task::{JoinSet, block_in_place};

use super::instance::Instance;
use super::manifest::Feed;
use super::task::{Job, action as task_action, blocking, boot};
use super::{coded, said};
use crate::accounts::oauth;
use crate::config::disk;
use crate::forward::upload::SendBody;
use crate::forward::upstream::{HttpClient, explain};
use crate::said::Said;
use crate::{App, now_ms};

/// 每一份收到的和解开压缩后的都不能超过它。
const MAX_BYTES: usize = 32 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);
const HOUR_MS: i64 = 3_600_000;

/// 存在数据文件旁边。
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Fetched {
    url: String,
    /// 上次是哪个版本的程序和插件换算的。换了版本，同一个文件也可能换算出别的。
    reader: String,
    /// 上次成功的时间。0 表示从来没有。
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

/// 刚下载的交给插件，返回它要存的内容。
async fn offer(app: &Arc<App>, plugin: &Arc<Instance>, feed: &Feed, data: Bytes) -> Result<String, Said> {
    let status = StatusCode::OK.as_u16();
    let job = Job { kind: task::FEED, status, name: feed.name.clone(), data, ..Job::tick() };
    let told = blocking(app.clone(), plugin.clone(), job).await.map_err(|why| said(plugin.id(), &why))?;
    match refusal(plugin, &told) {
        Some(why) => Err(why),
        None => saving(&told).map(str::to_owned),
    }
}

fn saving(told: &Value) -> Result<&str, Said> {
    told["save"].as_str().ok_or_else(|| Said::new("error.feed.nothing"))
}

/// 记在说明里的地址：各份的名字都写上，清单改了哪个都算换了地址。
fn address(feed: &Feed) -> String {
    oauth::download_url(&feed.at(&feed.parts.join(","))).into_owned()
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

async fn fetch(client: HttpClient, url: &str) -> Result<Bytes, Said> {
    let mut request = Request::new(SendBody::from(Bytes::new()));
    *request.uri_mut() = url.parse().map_err(|e: hyper::http::uri::InvalidUri| {
        Said::new("error.feed.url").with("detail", e.to_string())
    })?;
    let headers = request.headers_mut();
    headers.insert(USER_AGENT, HeaderValue::from_static("elainahub"));
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    let response =
        client.request(request).await.map_err(|e| Said::new("error.feed.connect").with("detail", explain(&e)))?;
    let (head, body) = response.into_parts();
    if head.status != StatusCode::OK {
        return Err(Said::new("error.feed.http").with("status", head.status.as_u16()));
    }
    let body = Limited::new(body, MAX_BYTES).collect().await;
    let body = body.map_err(|e| Said::new("error.feed.incomplete").with("detail", explain(&*e)))?.to_bytes();
    if head.headers.get(CONTENT_ENCODING).is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"gzip")) {
        return block_in_place(|| unzip(&body));
    }
    Ok(body)
}

/// 各份同时下载，拼成 `{"名字": 内容}`。有一份不成就整次不要，原因里写明是哪一份。时间和空间 O(总字节数)。
async fn download(app: &App, feed: &Feed) -> Result<Bytes, Said> {
    let client = app.upstreams.client(&app.config().proxy, oauth::endpoints().local)?;
    let mut asking = JoinSet::new();
    for part in &feed.parts {
        let (client, part) = (client.clone(), part.clone());
        let url = oauth::download_url(&feed.at(&part)).into_owned();
        asking.spawn(async move {
            let got = tokio::time::timeout(TIMEOUT, fetch(client, &url)).await;
            let got = got.unwrap_or_else(|_| Err(Said::new("error.feed.timeout").with("n", TIMEOUT.as_secs())));
            got.map(|body| (part, body)).map_err(|why| Said::new("error.feed.fetch").with("url", url).with("why", why))
        });
    }
    let mut all = Vec::new();
    while let Some(done) = asking.join_next().await {
        let (part, body) = done.map_err(|e| Said::new("error.feed.incomplete").with("detail", e.to_string()))??;
        all.push(if all.is_empty() { b'{' } else { b',' });
        // 名字只有小写字母、数字和下划线，不用转义。
        all.extend_from_slice(format!("\"{part}\":").as_bytes());
        all.extend_from_slice(&body);
    }
    all.push(b'}');
    Ok(all.into())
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
        let url = address(feed);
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
            // 上次的用不了，当作没下载过，马上重新下载。
            plugin.complain(&coded(why.clone()));
            let lost = Fetched { url, error: Some(why), ..Fetched::default() };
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
    let url = address(feed);
    let mut now = state(&app.data_dir, plugin, feed);
    if now.url != url {
        now = Fetched { url, ..Fetched::default() };
    }
    let reader = format!("{}/{}", crate::embedded().release, plugin.manifest.version);
    let upgraded = now.reader != reader;
    let hours = plugin.settings.lock().unwrap_or_else(PoisonError::into_inner)[&feed.hours].as_i64();
    let hours = hours.ok_or_else(|| {
        coded(Said::new("error.plugin.setting").with("name", feed.hours.as_str()).with("why", Said::new("error.plugin.want_int")))
    });
    let hours = hours.inspect_err(|why| plugin.complain(why))?;
    // 失败后一小时再试。
    let wait = if now.error.is_none() { hours.saturating_mul(HOUR_MS) } else { HOUR_MS };
    let due = (upgraded && now.error.is_none()) || !(0..wait).contains(&(now_ms() - now.checked_ms));
    if !(due || force) || !app.snapshot().plugins.is_live(plugin) {
        return Ok(());
    }
    let done = async {
        let data = download(app, feed).await?;
        save(&file, offer(app, plugin, feed, data).await?.as_bytes())
    };
    let done = done.await;
    now.checked_ms = now_ms();
    now.error = done.as_ref().err().cloned();
    match &done {
        Ok(()) => {
            now.fetched_ms = now.checked_ms;
            now.reader = reader;
        }
        Err(why) => plugin.complain(&coded(why.clone())),
    }
    let text = serde_json::to_vec(&now).map_err(|e| e.to_string())?;
    save(&note, &text).map_err(coded).inspect_err(|why| plugin.complain(why))?;
    done.map_err(coded)
}

/// 用户按的按钮会改存盘的内容，和下载排队，免得互相盖掉。
pub async fn press(app: Arc<App>, plugin: Arc<Instance>, feed: &Feed, name: &str, args: &str) -> Result<(), String> {
    let _turn = plugin.feeding.lock().await;
    let told = task_action(app.clone(), plugin.clone(), name, args).await?;
    let data = saving(&told).map_err(coded)?;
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
