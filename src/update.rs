//! 更新：从 GitHub 的公开发布里查新版本；安装版下载安装包，SHA-256 对上了才运行。
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aws_lc_rs::digest;
use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::header::{ACCEPT, CONTENT_RANGE, ETAG, HeaderName, HeaderValue, IF_NONE_MATCH, LOCATION, RANGE, USER_AGENT};
use hyper::{Request, Response, Uri};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::UpdateChannel;
use crate::said::Said;
use crate::secrets::hex;
use crate::{App, chain, now_ms};

const RELEASES: &str = "https://api.github.com/repos/silverwolf-x/elainahub/releases?per_page=30";
/// 只有版本号的公开列表，GitHub 两条路都不通时用。
const TAGS: &str = "https://data.jsdelivr.com/v1/packages/gh/silverwolf-x/elainahub";
const PAGE: &str = "https://github.com/silverwolf-x/elainahub/releases/tag/v";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const SETUP: &str = "elainahub-setup-x64.exe";
const PORTABLE: &str = "elainahub-portable-x64.zip";
const CHECK: Duration = Duration::from_secs(8);
/// 这么久没有回应或没有新数据就换一次连接。
const STALL: Duration = Duration::from_secs(30);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_LIST: usize = 4 * 1024 * 1024;
const MAX_SETUP: usize = 200 * 1024 * 1024;

#[derive(Clone, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    body: Option<String>,
    html_url: String,
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Clone, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

#[derive(Default)]
struct Last {
    checked_ms: i64,
    latest: Option<Release>,
    error: Option<Said>,
}

#[derive(Default)]
pub(crate) struct Updates {
    last: Mutex<Last>,
    /// 同一时间只下载一份安装包。
    installing: tokio::sync::Mutex<()>,
    /// 上次的发布列表和它的 ETag。没变时 GitHub 回 304，不算查询次数。
    list: Mutex<Option<(HeaderValue, Bytes)>>,
}

#[derive(Deserialize)]
struct Tags {
    versions: Vec<Tag>,
}

#[derive(Deserialize)]
struct Tag {
    version: String,
}

/// 预发布版本里的一段。数字段排在文字段前面，数字按大小比。
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Text(String),
}

/// 可比较的版本号：三段数字，正式版大于同号的预发布版。认不出时是 `None`。
fn version(text: &str) -> Option<([u64; 3], bool, Vec<Part>)> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let text = text.split_once('+').map_or(text, |(v, _)| v);
    let (core, pre) = text.split_once('-').map_or((text, None), |(c, p)| (c, Some(p)));
    let mut numbers = core.split('.').map(|n| n.parse::<u64>().ok());
    let core = [numbers.next()??, numbers.next()??, numbers.next()??];
    if numbers.next().is_some() {
        return None;
    }
    let part = |p: &str| p.parse().map_or_else(|_| Part::Text(p.to_owned()), Part::Number);
    Some((core, pre.is_none(), pre.into_iter().flat_map(|p| p.split('.')).map(part).collect()))
}

/// 旁边有 `portable.txt` 的是便携版。
fn installed() -> Result<bool, Said> {
    let exe = std::env::current_exe().map_err(|e| Said::new("config.exe_path").with("detail", e.to_string()))?;
    let folder = exe.parent().ok_or_else(|| Said::new("config.exe_folder"))?;
    Ok(!folder.join("portable.txt").exists())
}

/// 发一个 GET。只许 https，跟随跳转；回来的是 2xx、304 或 416。
async fn open(app: &App, proxy: &str, url: &str, extra: Option<(HeaderName, HeaderValue)>) -> Result<Response<Incoming>, Said> {
    let client = app.upstreams.client(proxy, false)?;
    let mut url = url.to_owned();
    for _ in 0..5 {
        let uri = url.parse::<Uri>().map_err(|e| Said::new("update.address").with("detail", e.to_string()))?;
        if uri.scheme_str() != Some("https") {
            return Err(Said::new("update.not_https"));
        }
        let mut request = Request::new(Bytes::new().into());
        *request.uri_mut() = uri;
        let headers = request.headers_mut();
        headers.insert(USER_AGENT, HeaderValue::from_static(concat!("elainahub/", env!("CARGO_PKG_VERSION"))));
        headers.insert(ACCEPT, HeaderValue::from_static("*/*"));
        if let Some((name, value)) = &extra {
            headers.insert(name.clone(), value.clone());
        }
        let response = client.request(request).await.map_err(|e| Said::new("update.unreachable").with("detail", chain(&e)))?;
        let status = response.status();
        if matches!(status.as_u16(), 304 | 416) || status.is_success() {
            return Ok(response);
        }
        if status.is_redirection() {
            let next = response.headers().get(LOCATION).and_then(|v| v.to_str().ok());
            url = next.ok_or_else(|| Said::new("update.redirect"))?.to_owned();
            continue;
        }
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok());
        if matches!(status.as_u16(), 403 | 429) && header("x-ratelimit-remaining") == Some("0") {
            let reset = header("x-ratelimit-reset").and_then(|v| v.parse::<i64>().ok());
            let wait = reset.map_or(60, |at| ((at - now_ms() / 1000).max(0) + 59) / 60);
            return Err(Said::new("update.limited").with("minutes", wait));
        }
        return Err(Said::new("update.status").with("status", status.as_u16()));
    }
    Err(Said::new("update.redirects"))
}

async fn read(response: Response<Incoming>) -> Result<Bytes, Said> {
    let body = Limited::new(response.into_body(), MAX_LIST).collect().await;
    Ok(body.map_err(|e| Said::new("update.cut").with("detail", e.to_string()))?.to_bytes())
}

/// 按更新通道挑版本号最大的。
fn best(app: &App, all: impl IntoIterator<Item = Release>) -> Result<Release, Said> {
    let stable = app.config().update.channel == UpdateChannel::Release;
    all.into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| Some((version(&r.tag_name)?, r)))
        .filter(|((_, full, _), r)| !stable || (*full && !r.prerelease))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| r)
        .ok_or_else(|| Said::new("update.none"))
}

fn unreadable(e: serde_json::Error) -> Said {
    Said::new("update.list_unreadable").with("detail", e.to_string())
}

/// GitHub 的发布列表。
async fn releases(app: &App, proxy: &str) -> Result<Release, Said> {
    let cached = app.updates.list.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let response = open(app, proxy, RELEASES, cached.as_ref().map(|(tag, _)| (IF_NONE_MATCH, tag.clone()))).await?;
    let body = match (response.status().as_u16(), cached) {
        (304, Some((_, body))) => body,
        _ => {
            let tag = response.headers().get(ETAG).cloned();
            let body = read(response).await?;
            if let Some(tag) = tag {
                *app.updates.list.lock().unwrap_or_else(PoisonError::into_inner) = Some((tag, body.clone()));
            }
            body
        }
    };
    best(app, serde_json::from_slice::<Vec<Release>>(&body).map_err(unreadable)?)
}

/// jsdelivr 的标签列表：只有版本号，没有说明和安装包。
async fn listed(app: &App) -> Result<Release, Said> {
    let body = read(open(app, "", TAGS, None).await?).await?;
    let tags: Tags = serde_json::from_slice(&body).map_err(unreadable)?;
    let release = |Tag { version: number }: Tag| Release {
        html_url: format!("{PAGE}{number}"),
        prerelease: number.contains('-'),
        tag_name: number,
        draft: false,
        body: None,
        published_at: None,
        assets: Vec::new(),
    };
    best(app, tags.versions.into_iter().map(release))
}

async fn within<T>(limit: Duration, work: impl Future<Output = Result<T, Said>>) -> Result<T, Said> {
    tokio::time::timeout(limit, work).await.unwrap_or_else(|_| Err(Said::new("update.check_timeout")))
}

fn keep(found: Result<Release, Said>, source: &'static str, into: &mut Option<Release>, failed: &mut Vec<Said>) {
    match found {
        Ok(release) => *into = Some(release),
        Err(why) => failed.push(Said::new(source).with("why", why)),
    }
}

/// 立即查一次：GitHub 走代理、GitHub 直连、jsdelivr 同时问，最多等 8 秒。GitHub 一有回答就不再等。
/// 全都失败时保留上次查到的版本。没成功的来源和原因记在 `error` 里。
pub(crate) async fn check(app: &App) {
    let proxy = app.config().proxy.clone();
    let mut proxied = pin!(within(CHECK, releases(app, &proxy)));
    let mut direct = pin!(within(CHECK, releases(app, "")));
    let mut cdn = pin!(within(CHECK, listed(app)));
    // 没设全局代理时，前两个是同一条路，只发一次。
    let mut waiting = [!matches!(&*proxy, "" | "direct"), true, true];
    let (mut api, mut tags, mut failed) = (None, None, Vec::new());
    while api.is_none() && waiting.contains(&true) {
        tokio::select! {
            found = &mut proxied, if waiting[0] => {
                waiting[0] = false;
                keep(found, "update.via_proxy", &mut api, &mut failed);
            }
            found = &mut direct, if waiting[1] => {
                waiting[1] = false;
                keep(found, "update.via_direct", &mut api, &mut failed);
            }
            found = &mut cdn, if waiting[2] => {
                waiting[2] = false;
                keep(found, "update.via_cdn", &mut tags, &mut failed);
            }
        }
    }
    // 版本号相同时 `max_by_key` 取后一个，也就是带说明和安装包的 GitHub。
    let found = [tags, api].into_iter().flatten().max_by_key(|r| version(&r.tag_name));
    let mut last = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner);
    last.checked_ms = now_ms();
    last.error = (!failed.is_empty()).then(|| Said::new("update.sources").with("list", failed));
    if let Some(release) = found {
        // 只有版本号的结果不盖掉手里同一版或更新版的完整信息。
        let held = last.latest.as_ref().is_some_and(|old| version(&old.tag_name) >= version(&release.tag_name));
        if !(release.assets.is_empty() && held) {
            last.latest = Some(release);
        }
    }
}

pub(crate) fn status(app: &App) -> Value {
    let config = app.config();
    let installed = installed();
    let last = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner);
    let latest = last.latest.as_ref();
    let wanted = if matches!(installed, Ok(false)) { PORTABLE } else { SETUP };
    let asset = latest.and_then(|r| r.assets.iter().find(|a| a.name == wanted));
    let newer = latest.is_some_and(|r| version(&r.tag_name) > version(CURRENT));
    let error = installed.as_ref().err().or(last.error.as_ref());
    json!({
        "channel": config.update.channel,
        "auto": config.update.auto,
        "current": CURRENT,
        "latest": latest.map(|r| r.tag_name.trim_start_matches('v')),
        "newer": newer,
        "prerelease": latest.is_some_and(|r| r.prerelease),
        "notes": latest.and_then(|r| r.body.as_deref()),
        "url": latest.map(|r| &r.html_url),
        "published_ms": latest.and_then(|r| r.published_at.as_deref()).and_then(crate::routing::rules::date_ms),
        "checked_ms": (last.checked_ms > 0).then_some(last.checked_ms),
        "asset": asset.map(|a| json!({
            "name": a.name, "size": a.size, "digest": a.digest, "url": a.browser_download_url,
        })),
        "installed": matches!(installed, Ok(true)),
        "error": error,
    })
}

/// 代理和直连同时连，用先通的那条；两条都不通时两个原因都带上。
async fn connect(app: &App, proxy: &str, url: &str, range: Option<(HeaderName, HeaderValue)>) -> Result<Response<Incoming>, Said> {
    if matches!(proxy, "" | "direct") {
        return within(STALL, open(app, "", url, range)).await;
    }
    let mut proxied = pin!(within(STALL, open(app, proxy, url, range.clone())));
    let mut direct = pin!(within(STALL, open(app, "", url, range)));
    let both = |a: Said, b: Said| {
        let failed = vec![Said::new("update.via_proxy").with("why", a), Said::new("update.via_direct").with("why", b)];
        Said::new("update.sources").with("list", failed)
    };
    tokio::select! {
        first = &mut proxied => match first {
            Ok(response) => Ok(response),
            Err(a) => direct.await.map_err(|b| both(a, b)),
        },
        first = &mut direct => match first {
            Ok(response) => Ok(response),
            Err(b) => proxied.await.map_err(|a| both(a, b)),
        },
    }
}

/// 下载 `size` 字节。断了从断点接着下，接不上就从头来，最多连 5 次。
async fn fetch(app: &App, url: &str, size: u64) -> Result<Vec<u8>, Said> {
    let proxy = app.config().proxy.clone();
    let mut bytes = Vec::new();
    let mut why = Said::new("update.redirects");
    for _ in 0..5 {
        let range = match bytes.len() {
            0 => None,
            from => {
                let value = HeaderValue::try_from(format!("bytes={from}-"));
                Some((RANGE, value.map_err(|e| Said::new("update.address").with("detail", e.to_string()))?))
            }
        };
        let response = match connect(app, &proxy, url, range).await {
            Ok(response) => response,
            Err(e) => {
                why = e;
                continue;
            }
        };
        let status = response.status().as_u16();
        let resumed = response.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok());
        if status == 200 {
            bytes.clear();
        } else if status != 206 || !resumed.is_some_and(|r| r.starts_with(&format!("bytes {}-", bytes.len()))) {
            bytes.clear();
            why = Said::new("update.status").with("status", status);
            continue;
        }
        let mut body = response.into_body();
        why = loop {
            match tokio::time::timeout(STALL, body.frame()).await {
                Ok(Some(Ok(frame))) => {
                    // 不是数据的帧是尾部头，用不着。
                    if let Ok(data) = frame.into_data() {
                        if bytes.len() + data.len() > MAX_SETUP {
                            return Err(Said::new("update.too_big"));
                        }
                        bytes.extend_from_slice(&data);
                    }
                }
                Ok(Some(Err(e))) => break Said::new("update.cut").with("detail", chain(&e)),
                Ok(None) if bytes.len() as u64 >= size => return Ok(bytes),
                Ok(None) => break Said::new("update.short"),
                Err(_) => break Said::new("update.stalled"),
            }
        };
    }
    Err(why)
}

/// 下载安装包，核对 SHA-256，对上了才运行。时间和空间都是 O(安装包字节数)。
pub(crate) async fn install(app: &App) -> Result<(), Said> {
    if !installed()? {
        return Err(Said::new("update.portable"));
    }
    let _one = app.updates.installing.try_lock().map_err(|_| Said::new("update.busy"))?;
    let asset = {
        let last = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner);
        let release = last.latest.as_ref().ok_or_else(|| Said::new("update.unchecked"))?;
        if version(&release.tag_name) <= version(CURRENT) {
            return Err(Said::new("update.latest"));
        }
        if release.assets.is_empty() {
            return Err(Said::new("update.listed_only"));
        }
        release.assets.iter().find(|a| a.name == SETUP).cloned().ok_or_else(|| Said::new("update.no_setup"))?
    };
    let expected = asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:"));
    let expected = expected.ok_or_else(|| Said::new("update.no_digest"))?;
    let all = tokio::time::timeout(Duration::from_secs(600), fetch(app, &asset.browser_download_url, asset.size));
    let bytes = all.await.map_err(|_| Said::new("update.download_timeout"))??;
    tokio::task::block_in_place(|| {
        if !hex(digest::digest(&digest::SHA256, &bytes).as_ref()).eq_ignore_ascii_case(expected) {
            return Err(Said::new("update.digest"));
        }
        let folder = app.data_dir.join("update");
        std::fs::create_dir_all(&folder).map_err(|e| Said::new("update.folder").with("detail", e.to_string()))?;
        let path = folder.join(SETUP);
        std::fs::write(&path, &bytes).map_err(|e| Said::new("update.save").with("detail", e.to_string()))?;
        std::process::Command::new(&path).spawn().map_err(|e| Said::new("update.run").with("detail", e.to_string()))?;
        Ok(())
    })
}

/// 启动半分钟后查一次，之后每 24 小时一次。关掉 `auto` 就不联网。
pub(crate) async fn watch(app: Arc<App>) {
    tokio::time::sleep(Duration::from_secs(30)).await;
    loop {
        let checked = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner).checked_ms;
        if app.config().update.auto && now_ms() - checked >= DAY_MS {
            check(&app).await;
        }
        // 醒得勤一些：刚打开开关，或电脑睡过一觉，都不用再等一整天。
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}
