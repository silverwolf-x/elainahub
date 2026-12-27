//! 更新：从 GitHub 的公开发布里查新版本；安装版下载安装包，SHA-256 对上了才运行。见 docs/plans/80-next.md 的 D。
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aws_lc_rs::digest;
use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::header::{ACCEPT, ETAG, HeaderValue, IF_NONE_MATCH, LOCATION, USER_AGENT};
use hyper::{Request, Uri};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::UpdateChannel;
use crate::secrets::hex;
use crate::{App, chain, now_ms};

const RELEASES: &str = "https://api.github.com/repos/silverwolf-x/elainahub/releases?per_page=30";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const SETUP: &str = "elainahub-setup-x64.exe";
const PORTABLE: &str = "elainahub-portable-x64.zip";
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
    error: String,
}

#[derive(Default)]
pub(crate) struct Updates {
    last: Mutex<Last>,
    /// 同一时间只下载一份安装包。
    installing: tokio::sync::Mutex<()>,
    /// 上次的发布列表和它的 ETag。没变时 GitHub 回 304，不算查询次数。
    list: Mutex<Option<(HeaderValue, Bytes)>>,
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
fn installed() -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法获取程序路径：{e}"))?;
    let folder = exe.parent().ok_or("无法获取程序所在目录")?;
    Ok(!folder.join("portable.txt").exists())
}

/// 走总代理下载，只许 https，跟随跳转，超过 `limit` 字节就失败。
async fn download(app: &App, url: &str, limit: usize) -> Result<Bytes, String> {
    let client = app.upstreams.client("", false)?;
    let mut url = url.to_owned();
    for _ in 0..5 {
        let uri: Uri = url.parse().map_err(|e| format!("下载地址无效：{e}"))?;
        if uri.scheme_str() != Some("https") {
            return Err("下载地址不是 https".into());
        }
        let mut request = Request::new(Bytes::new().into());
        *request.uri_mut() = uri;
        let headers = request.headers_mut();
        headers.insert(USER_AGENT, HeaderValue::from_static(concat!("elainahub/", env!("CARGO_PKG_VERSION"))));
        headers.insert(ACCEPT, HeaderValue::from_static("*/*"));
        let cached = (url == RELEASES).then(|| app.updates.list.lock().unwrap_or_else(PoisonError::into_inner).clone());
        let cached = cached.flatten();
        if let Some((tag, _)) = &cached {
            headers.insert(IF_NONE_MATCH, tag.clone());
        }
        let response = client.request(request).await.map_err(|e| format!("连不上 GitHub：{}", chain(&e)))?;
        let status = response.status();
        if status.as_u16() == 304
            && let Some((_, body)) = cached
        {
            return Ok(body);
        }
        if status.is_redirection() {
            let next = response.headers().get(LOCATION).and_then(|v| v.to_str().ok());
            url = next.ok_or("GitHub 的跳转没有给地址")?.to_owned();
            continue;
        }
        if !status.is_success() {
            let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok());
            if matches!(status.as_u16(), 403 | 429) && header("x-ratelimit-remaining") == Some("0") {
                let reset = header("x-ratelimit-reset").and_then(|v| v.parse::<i64>().ok());
                let wait = reset.map_or(60, |at| ((at - now_ms() as i64 / 1000).max(0) + 59) / 60);
                return Err(format!("这个网络地址查 GitHub 太频繁，被限流了，约 {wait} 分钟后再试"));
            }
            return Err(format!("GitHub 回了 {}", status.as_u16()));
        }
        let tag = (url == RELEASES).then(|| response.headers().get(ETAG).cloned()).flatten();
        let body = Limited::new(response.into_body(), limit).collect().await;
        let body = body.map_err(|e| format!("下载中断：{e}"))?.to_bytes();
        if let Some(tag) = tag {
            *app.updates.list.lock().unwrap_or_else(PoisonError::into_inner) = Some((tag, body.clone()));
        }
        return Ok(body);
    }
    Err("跳转次数太多".into())
}

async fn newest(app: &App) -> Result<Release, String> {
    let within = tokio::time::timeout(Duration::from_secs(30), download(app, RELEASES, MAX_LIST));
    let body = within.await.map_err(|_| "检查更新超时".to_owned())??;
    let all: Vec<Release> = serde_json::from_slice(&body).map_err(|e| format!("发布列表读不懂：{e}"))?;
    let stable = app.config().update.channel == UpdateChannel::Release;
    all.into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| Some((version(&r.tag_name)?, r)))
        .filter(|((_, full, _), r)| !stable || (*full && !r.prerelease))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| r)
        .ok_or_else(|| "没有找到任何发布版本".into())
}

/// 立即查一次。失败时保留上次查到的版本，原因记在 `error` 里。
pub(crate) async fn check(app: &App) {
    let found = newest(app).await;
    let mut last = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner);
    last.checked_ms = now_ms();
    match found {
        Ok(release) => {
            last.latest = Some(release);
            last.error.clear();
        }
        Err(why) => last.error = why,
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
    let error = match &installed {
        Err(why) => why,
        Ok(_) => &last.error,
    };
    json!({
        "channel": config.update.channel,
        "auto": config.update.auto,
        "current": CURRENT,
        "latest": latest.map(|r| r.tag_name.trim_start_matches('v')),
        "newer": newer,
        "prerelease": latest.is_some_and(|r| r.prerelease),
        "notes": latest.and_then(|r| r.body.as_deref()),
        "url": latest.map(|r| &r.html_url),
        "published_ms": latest.and_then(|r| r.published_at.as_deref()).and_then(unix_ms),
        "checked_ms": (last.checked_ms > 0).then_some(last.checked_ms),
        "asset": asset.map(|a| json!({
            "name": a.name, "size": a.size, "digest": a.digest, "url": a.browser_download_url,
        })),
        "installed": matches!(installed, Ok(true)),
        "error": (!error.is_empty()).then_some(error),
    })
}

/// GitHub 给的 `2026-01-02T03:04:05Z` 换成 Unix 毫秒。
fn unix_ms(text: &str) -> Option<i64> {
    let mut n = text.split(['-', 'T', ':', 'Z']).map(|p| p.parse::<i64>().ok());
    let [y, m, d, h, min, s] = std::array::from_fn(|_| n.next().flatten());
    let (y, m) = (y?, m?);
    let y = if m <= 2 { y - 1 } else { y };
    let year_of_era = y.rem_euclid(400);
    let day_of_year = (153 * ((m + 9) % 12) + 2) / 5 + d? - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = y.div_euclid(400) * 146_097 + day_of_era - 719_468;
    Some((((days * 24 + h?) * 60 + min?) * 60 + s?) * 1000)
}

/// 下载安装包，核对 SHA-256，对上了才运行。时间和空间都是 O(安装包字节数)。
pub(crate) async fn install(app: &App) -> Result<(), String> {
    if !installed()? {
        return Err("便携版不能自动安装，请下载压缩包后覆盖".into());
    }
    let _one = app.updates.installing.try_lock().map_err(|_| "正在下载安装包".to_owned())?;
    let asset = {
        let last = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner);
        let release = last.latest.as_ref().ok_or("还没有查到版本，先检查更新")?;
        if version(&release.tag_name) <= version(CURRENT) {
            return Err("已经是最新版本".into());
        }
        release.assets.iter().find(|a| a.name == SETUP).cloned().ok_or("这个版本没有安装包")?
    };
    let expected = asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:"));
    let expected = expected.ok_or("GitHub 没有给出安装包的 SHA-256，不运行")?;
    let within = tokio::time::timeout(Duration::from_secs(600), download(app, &asset.browser_download_url, MAX_SETUP));
    let bytes = within.await.map_err(|_| "下载安装包超时".to_owned())??;
    tokio::task::block_in_place(|| {
        if !hex(digest::digest(&digest::SHA256, &bytes).as_ref()).eq_ignore_ascii_case(expected) {
            return Err("安装包的 SHA-256 对不上，没有运行".to_owned());
        }
        let folder = app.data_dir.join("update");
        std::fs::create_dir_all(&folder).map_err(|e| format!("无法创建下载目录：{e}"))?;
        let path = folder.join(SETUP);
        std::fs::write(&path, &bytes).map_err(|e| format!("无法保存安装包：{e}"))?;
        std::process::Command::new(&path).spawn().map_err(|e| format!("无法运行安装包：{e}"))?;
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
