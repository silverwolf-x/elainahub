//! 更新：从 GitHub 的公开发布里查新版本。安装版下载安装包，SHA-256 对上了，等在途请求结束就静默安装；
//! 安装包装完把程序开回来（installer/elainahub.iss），安装包由重开后的程序删掉。
use std::io::ErrorKind;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aws_lc_rs::digest;
use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::header::{ACCEPT, CONTENT_RANGE, ETAG, HeaderName, HeaderValue, IF_NONE_MATCH, LOCATION, RANGE, USER_AGENT};
use hyper::{Request, Response, Uri};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{UpdateChannel, random_hex};
use crate::said::Said;
use crate::secrets::hex;
use crate::{App, chain, now_ms};

const RELEASES: &str = "https://api.github.com/repos/silverwolf-x/elainahub/releases?per_page=30";
/// 只有版本号的公开列表，GitHub 两条路都不通时用。
const TAGS: &str = "https://data.jsdelivr.com/v1/packages/gh/silverwolf-x/elainahub";
const PAGE: &str = "https://github.com/silverwolf-x/elainahub/releases/tag/v";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const SETUP: &str = "elainahub-setup-x64.exe";
/// 交给重开后的程序的环境变量，见 `handed`。
const HANDED: &str = "ELAINAHUB_PAGE_TICKET";
const PORTABLE: &str = "elainahub-portable-x64.zip";
const CHECK: Duration = Duration::from_secs(8);
/// 这么久没有回应或没有新数据就换一次连接。
const STALL: Duration = Duration::from_secs(30);
/// 装之前等在途请求结束，最多等这么久，到点照装。
const DRAIN: Duration = Duration::from_secs(300);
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

/// 正在做的更新走到哪一步。
#[derive(Clone, Copy, Serialize)]
#[serde(tag = "name", rename_all = "lowercase")]
enum Step {
    Downloading { done: usize, total: u64 },
    /// 等在途请求结束。
    Waiting,
    Installing,
}

#[derive(Default)]
pub(crate) struct Updates {
    last: Mutex<Last>,
    /// 空的是没在更新。同一时间只有一个。
    step: Mutex<Option<Step>>,
    /// 上次的发布列表和它的 ETag。没变时 GitHub 回 304，不算查询次数。
    list: Mutex<Option<(HeaderValue, Bytes)>>,
}

impl Updates {
    fn step(&self) -> MutexGuard<'_, Option<Step>> {
        self.step.lock().unwrap_or_else(PoisonError::into_inner)
    }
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
    // 先读这一项：失败时先写原因再清掉它，读到空就一定也读得到原因。
    let step = *app.updates.step();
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
        "step": step,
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
                        *app.updates.step() = Some(Step::Downloading { done: bytes.len(), total: size });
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

/// 查一遍能不能装，能就在后台开始，马上返回。进度和失败原因在 `status` 里。
/// 返回的票由重开后的程序认，能换一次新的管理口令，让打开着的页面不用重新登录。
pub(crate) fn install(app: &Arc<App>) -> Result<String, Said> {
    if !installed()? {
        return Err(Said::new("update.portable"));
    }
    let (asset, number) = {
        let last = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner);
        let release = last.latest.as_ref().ok_or_else(|| Said::new("update.unchecked"))?;
        if version(&release.tag_name) <= version(CURRENT) {
            return Err(Said::new("update.latest"));
        }
        if release.assets.is_empty() {
            return Err(Said::new("update.listed_only"));
        }
        let asset = release.assets.iter().find(|a| a.name == SETUP).cloned();
        (asset.ok_or_else(|| Said::new("update.no_setup"))?, release.tag_name.trim_start_matches('v').to_owned())
    };
    let expected = asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:"));
    let expected = expected.ok_or_else(|| Said::new("update.no_digest"))?.to_owned();
    let ticket = random_hex(16)?;
    {
        let mut step = app.updates.step();
        if step.is_some() {
            return Err(Said::new("update.busy"));
        }
        *step = Some(Step::Downloading { done: 0, total: asset.size });
    }
    let (app, handed) = (app.clone(), ticket.clone());
    tokio::spawn(async move {
        if let Err(why) = replace(&app, &asset, &expected, &number, &handed).await {
            tokio::task::block_in_place(|| failed(&app, why));
        }
    });
    Ok(ticket)
}

/// 下载、核对、等在途请求、运行安装包。时间和空间都是 O(安装包字节数)。
async fn replace(app: &Arc<App>, asset: &Asset, expected: &str, number: &str, ticket: &str) -> Result<(), Said> {
    let all = tokio::time::timeout(Duration::from_secs(600), fetch(app, &asset.browser_download_url, asset.size));
    let bytes = all.await.map_err(|_| Said::new("update.download_timeout"))??;
    let sum = tokio::task::block_in_place(|| hex(digest::digest(&digest::SHA256, &bytes).as_ref()));
    if !sum.eq_ignore_ascii_case(expected) {
        return Err(Said::new("update.digest"));
    }
    *app.updates.step() = Some(Step::Waiting);
    let drained = async {
        while app.flights.any() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    // 到点还有请求也照装，不然一直有人用就永远装不上。
    let _ = tokio::time::timeout(DRAIN, drained).await;
    *app.updates.step() = Some(Step::Installing);
    // 核对过的内容到这时才写盘，写完马上运行，不给别的程序留时间换掉它。
    tokio::task::block_in_place(|| {
        let folder = app.data_dir.join("update");
        std::fs::create_dir_all(&folder).map_err(|e| Said::new("update.folder").with("detail", e.to_string()))?;
        let path = folder.join(format!("elainahub-{number}.exe"));
        std::fs::write(&path, &bytes).map_err(|e| Said::new("update.save").with("detail", e.to_string()))?;
        let ran = |e: std::io::Error| Said::new("update.run").with("detail", e.to_string());
        let mut setup = std::process::Command::new(&path)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
            .env("ELAINAHUB_RELAUNCH", relaunch().map_err(ran)?)
            .env(HANDED, ticket)
            .spawn()
            .map_err(ran)?;
        let app = app.clone();
        // 正常时安装包先关掉我们，等不到它结束。等到了就是没装成。
        std::thread::spawn(move || {
            let why = match setup.wait() {
                Ok(status) => Said::new("update.setup_ended").with("code", status.code().unwrap_or(-1)),
                Err(e) => ran(e),
            };
            failed(&app, why);
        });
        Ok(())
    })
}

/// 更新没成：删掉安装包，留下原因。
fn failed(app: &App, why: Said) {
    clear(app);
    app.updates.last.lock().unwrap_or_else(PoisonError::into_inner).error = Some(why);
    *app.updates.step() = None;
}

/// 装好后重开程序用的参数：和这次启动一样，有托盘的不弹面板。
fn relaunch() -> std::io::Result<String> {
    let mut args = std::env::args_os().skip(1);
    let mut line = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--data"
            && let Some(dir) = args.next()
        {
            let dir = std::path::absolute(dir)?.display().to_string();
            // 引号前的反斜杠要写两遍，不然引号会被当成路径的一部分。
            let tail = &dir[dir.trim_end_matches('\\').len()..];
            line.push(format!("--data \"{dir}{tail}\""));
        } else {
            line.push(arg.to_string_lossy().into_owned());
        }
    }
    if !line.iter().any(|arg| arg == "--headless" || arg == "--tray") {
        line.push("--tray".to_owned());
    }
    Ok(line.join(" "))
}

/// 上一个程序装更新时留给打开着的页面的票。
pub(crate) fn handed() -> Option<String> {
    std::env::var(HANDED).ok().filter(|ticket| !ticket.is_empty())
}

/// 删掉放安装包的目录。
fn clear(app: &App) {
    if let Err(e) = std::fs::remove_dir_all(app.data_dir.join("update"))
        && e.kind() != ErrorKind::NotFound
    {
        app.notices.raise("warn", "update.left", Said::new("update.left").with("detail", e.to_string()));
    }
}

/// 清掉上次更新留下的安装包。它比现在的版本新，就是上次没装成，要说出来。
fn sweep(app: &App) {
    // 锁着它删，这期间开始不了新的下载。
    let step = app.updates.step();
    if step.is_some() {
        return;
    }
    // 目录不在是平常情况；打不开的，下面删的时候会报。
    let names = std::fs::read_dir(app.data_dir.join("update")).into_iter().flatten().flatten();
    for name in names.map(|entry| entry.file_name()) {
        let name = name.to_string_lossy();
        let number = name.strip_prefix("elainahub-").and_then(|n| n.strip_suffix(".exe"));
        if let Some(number) = number.filter(|n| version(n) > version(CURRENT)) {
            let say = Said::new("update.not_installed").with("version", number);
            app.notices.raise("warn", "update.not_installed", say);
        }
    }
    clear(app);
}

/// 启动半分钟后清掉用过的安装包（那时它已经退出）并查一次，之后每 24 小时一次。关掉 `auto` 就不联网。
pub(crate) async fn watch(app: Arc<App>) {
    tokio::time::sleep(Duration::from_secs(30)).await;
    tokio::task::block_in_place(|| sweep(&app));
    loop {
        let checked = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner).checked_ms;
        if app.config().update.auto && now_ms() - checked >= DAY_MS {
            check(&app).await;
        }
        // 醒得勤一些：刚打开开关，或电脑睡过一觉，都不用再等一整天。
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}
