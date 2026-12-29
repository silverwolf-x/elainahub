//! 更新：从 GitHub 发布页查新版本，不用有匿名限额的 API。正式版看 `releases/latest` 跳到哪个标签，
//! 预发布版读 `releases.atom`。安装版下载安装包，收满总大小后等在途请求结束就静默安装；
//! 安装包装完把程序开回来（installer/elainahub.iss），安装包由重开后的程序删掉。
use std::io::ErrorKind;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::header::{ACCEPT, CONTENT_LENGTH, CONTENT_RANGE, ETAG, HeaderName, HeaderValue, LOCATION, RANGE, USER_AGENT};
use hyper::{Request, Response, Uri};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{UpdateChannel, random_hex};
use crate::said::Said;
use crate::{App, chain, now_ms};

const RELEASES: &str = "https://github.com/silverwolf-x/elainahub/releases";
const CURRENT: &str = env!("ELAINA_VERSION");
const SETUP: &str = "elainahub-setup-x64.exe";
/// 交给重开后的程序的环境变量，见 `handed`。
const HANDED: &str = "ELAINAHUB_PAGE_TICKET";
const CHECK: Duration = Duration::from_secs(8);
/// 这么久没有回应或没有新数据就换一次连接。
const STALL: Duration = Duration::from_secs(30);
/// 装之前等在途请求结束，最多等这么久，到点照装。
const DRAIN: Duration = Duration::from_secs(300);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_LIST: usize = 4 * 1024 * 1024;
const MAX_SETUP: usize = 200 * 1024 * 1024;

#[derive(Default)]
struct Last {
    checked_ms: i64,
    /// 发布页上的标签，原样，拼网址用。
    latest: Option<String>,
    error: Option<Said>,
}

/// 正在做的更新走到哪一步。
#[derive(Clone, Copy, Serialize)]
#[serde(tag = "name", rename_all = "lowercase")]
enum Step {
    /// `total` 是 0 时还不知道总大小。
    Downloading { done: usize, total: usize },
    /// 等在途请求结束。
    Waiting,
    Installing,
}

#[derive(Default)]
pub(crate) struct Updates {
    last: Mutex<Last>,
    /// 空的是没在更新。同一时间只有一个。
    step: Mutex<Option<Step>>,
}

impl Updates {
    fn step(&self) -> MutexGuard<'_, Option<Step>> {
        self.step.lock().unwrap_or_else(PoisonError::into_inner)
    }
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

/// 发一个 GET，不跟随跳转。只许 https。
async fn send(app: &App, proxy: &str, url: &str, extra: &[(HeaderName, HeaderValue)]) -> Result<Response<Incoming>, Said> {
    let client = app.upstreams.client(proxy, false)?;
    let uri = url.parse::<Uri>().map_err(|e| Said::new("update.address").with("detail", e.to_string()))?;
    if uri.scheme_str() != Some("https") {
        return Err(Said::new("update.not_https"));
    }
    let mut request = Request::new(Bytes::new().into());
    *request.uri_mut() = uri;
    let headers = request.headers_mut();
    headers.insert(USER_AGENT, HeaderValue::from_static(concat!("elainahub/", env!("CARGO_PKG_VERSION"))));
    headers.insert(ACCEPT, HeaderValue::from_static("*/*"));
    for (name, value) in extra {
        headers.insert(name.clone(), value.clone());
    }
    client.request(request).await.map_err(|e| Said::new("update.unreachable").with("detail", chain(&e)))
}

fn location(response: &Response<Incoming>) -> Result<&str, Said> {
    let next = response.headers().get(LOCATION).and_then(|v| v.to_str().ok());
    next.ok_or_else(|| Said::new("update.redirect"))
}

/// 跟随跳转的 GET；回来的是 2xx 或 416。
async fn open(app: &App, proxy: &str, url: &str, extra: &[(HeaderName, HeaderValue)]) -> Result<Response<Incoming>, Said> {
    let mut next = url.to_owned();
    for _ in 0..5 {
        let response = send(app, proxy, &next, extra).await?;
        let status = response.status();
        if status.as_u16() == 416 || status.is_success() {
            return Ok(response);
        }
        if status.is_redirection() {
            next = location(&response)?.to_owned();
            continue;
        }
        if status.as_u16() == 404 && url.ends_with(SETUP) {
            return Err(Said::new("update.no_setup"));
        }
        return Err(Said::new("update.status").with("status", status.as_u16()));
    }
    Err(Said::new("update.redirects"))
}

async fn read(response: Response<Incoming>) -> Result<Bytes, Said> {
    let body = Limited::new(response.into_body(), MAX_LIST).collect().await;
    Ok(body.map_err(|e| Said::new("update.cut").with("detail", e.to_string()))?.to_bytes())
}

/// 标签来自网络，要拼进网址和本机文件名：只认版本号，且只含字母数字、点、连字符。
fn tag(text: &str) -> Option<&str> {
    let number = text.strip_prefix('v').unwrap_or(text);
    let plain = number.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    (plain && version(number).is_some()).then_some(text)
}

/// 按更新通道找最新版本的标签。
async fn newest(app: &App, proxy: &str) -> Result<String, Said> {
    let page = format!("{RELEASES}/tag/");
    let stable = app.config().update.channel == UpdateChannel::Release;
    if stable {
        let response = send(app, proxy, &format!("{RELEASES}/latest"), &[]).await?;
        if !response.status().is_redirection() {
            return Err(Said::new("update.status").with("status", response.status().as_u16()));
        }
        // 一个正式版都没有时，跳到的是发布页本身。
        let found = location(&response)?.strip_prefix(&page).and_then(tag);
        return found.map(str::to_owned).ok_or_else(|| Said::new("update.none"));
    }
    let body = read(open(app, proxy, &format!("{RELEASES}.atom"), &[]).await?).await?;
    let text = String::from_utf8_lossy(&body);
    // 发布说明里的链接是转义过的，带引号的 href 只有每一项自己的地址。
    let link = format!("href=\"{page}");
    let found = text.split(&link).skip(1).filter_map(|rest| tag(rest.split_once('"')?.0));
    found.max_by_key(|t| version(t)).map(str::to_owned).ok_or_else(|| Said::new("update.none"))
}

async fn within<T>(limit: Duration, work: impl Future<Output = Result<T, Said>>) -> Result<T, Said> {
    tokio::time::timeout(limit, work).await.unwrap_or_else(|_| Err(Said::new("update.check_timeout")))
}

/// 代理和直连同时做，先成功的算数；都失败时两个原因都带上。没设代理时只做一次。
async fn either<'a, T, F>(proxy: &'a str, limit: Duration, work: impl Fn(&'a str) -> F) -> Result<T, Said>
where
    F: Future<Output = Result<T, Said>>,
{
    if matches!(proxy, "" | "direct") {
        return within(limit, work("")).await;
    }
    let mut proxied = pin!(within(limit, work(proxy)));
    let mut direct = pin!(within(limit, work("")));
    let both = |a: Said, b: Said| {
        let failed = vec![Said::new("update.via_proxy").with("why", a), Said::new("update.via_direct").with("why", b)];
        Said::new("update.sources").with("list", failed)
    };
    tokio::select! {
        first = &mut proxied => match first {
            Ok(done) => Ok(done),
            Err(a) => direct.await.map_err(|b| both(a, b)),
        },
        first = &mut direct => match first {
            Ok(done) => Ok(done),
            Err(b) => proxied.await.map_err(|a| both(a, b)),
        },
    }
}

/// 立即查一次，最多等 8 秒。失败时记下原因，保留上次查到的版本。
pub(crate) async fn check(app: &App) {
    let proxy = app.config().proxy.clone();
    let found = either(&proxy, CHECK, |proxy| newest(app, proxy)).await;
    let mut last = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner);
    last.checked_ms = now_ms();
    match found {
        Ok(tag) => {
            last.latest = Some(tag);
            last.error = None;
        }
        Err(why) => last.error = Some(why),
    }
}

pub(crate) fn status(app: &App) -> Value {
    let config = app.config();
    let installed = installed();
    // 先读这一项：失败时先写原因再清掉它，读到空就一定也读得到原因。
    let step = *app.updates.step();
    let last = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner);
    let latest = last.latest.as_deref();
    let newer = latest.is_some_and(|t| version(t) > version(CURRENT));
    let error = installed.as_ref().err().or(last.error.as_ref());
    json!({
        "channel": config.update.channel,
        "auto": config.update.auto,
        "latest": latest.map(|t| t.trim_start_matches('v')),
        "newer": newer,
        "url": latest.map(|t| format!("{RELEASES}/tag/{t}")),
        "checked_ms": (last.checked_ms > 0).then_some(last.checked_ms),
        "installed": matches!(installed, Ok(true)),
        "step": step,
        "error": error,
    })
}

/// 下载整个文件，大小以第一次回应的 Content-Length 为准。断了从断点接着下，接不上就从头来，最多连 5 次。
async fn fetch(app: &App, url: &str) -> Result<Vec<u8>, Said> {
    let proxy = app.config().proxy.clone();
    let mut bytes = Vec::new();
    let mut total = 0;
    let mut etag: Option<HeaderValue> = None;
    let mut why = Said::new("update.redirects");
    for _ in 0..5 {
        let range = match &etag {
            Some(_) if !bytes.is_empty() => {
                let value = HeaderValue::try_from(format!("bytes={}-", bytes.len()));
                let value = value.map_err(|e| Said::new("update.address").with("detail", e.to_string()))?;
                vec![(RANGE, value)]
            }
            // 没有 ETag 就认不出文件换没换，从头下。
            _ => {
                bytes.clear();
                Vec::new()
            }
        };
        let response = match either(&proxy, STALL, |proxy| open(app, proxy, url, &range)).await {
            Ok(response) => response,
            Err(e) => {
                why = e;
                continue;
            }
        };
        let status = response.status().as_u16();
        let header = |name: HeaderName| response.headers().get(name).and_then(|v| v.to_str().ok());
        if status == 200 {
            bytes.clear();
            let length = header(CONTENT_LENGTH).and_then(|v| v.parse::<usize>().ok());
            total = length.ok_or_else(|| Said::new("update.no_size"))?;
            if total > MAX_SETUP {
                return Err(Said::new("update.too_big"));
            }
            // 弱 ETag 不保证逐字节相同，不拿它续传。
            etag = response.headers().get(ETAG).filter(|v| !v.as_bytes().starts_with(b"W/")).cloned();
        // 发布附件的服务器实测忽略 If-Range，标识不对也回 206，所以文件换没换要自己比 ETag。
        } else if status != 206
            || range.is_empty()
            || response.headers().get(ETAG) != etag.as_ref()
            || !header(CONTENT_RANGE)
                .is_some_and(|r| r.starts_with(&format!("bytes {}-", bytes.len())) && r.ends_with(&format!("/{total}")))
        {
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
                        if bytes.len() + data.len() > total {
                            return Err(Said::new("update.too_big"));
                        }
                        bytes.extend_from_slice(&data);
                        *app.updates.step() = Some(Step::Downloading { done: bytes.len(), total });
                    }
                }
                Ok(Some(Err(e))) => break Said::new("update.cut").with("detail", chain(&e)),
                Ok(None) if bytes.len() == total => return Ok(bytes),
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
    let tag = app.updates.last.lock().unwrap_or_else(PoisonError::into_inner).latest.clone();
    let tag = tag.ok_or_else(|| Said::new("update.unchecked"))?;
    if version(&tag) <= version(CURRENT) {
        return Err(Said::new("update.latest"));
    }
    let url = format!("{RELEASES}/download/{tag}/{SETUP}");
    let number = tag.trim_start_matches('v').to_owned();
    let ticket = random_hex(16)?;
    {
        let mut step = app.updates.step();
        if step.is_some() {
            return Err(Said::new("update.busy"));
        }
        *step = Some(Step::Downloading { done: 0, total: 0 });
    }
    let (app, handed) = (app.clone(), ticket.clone());
    tokio::spawn(async move {
        if let Err(why) = replace(&app, &url, &number, &handed).await {
            tokio::task::block_in_place(|| failed(&app, why));
        }
    });
    Ok(ticket)
}

/// 下载、等在途请求、运行安装包。时间和空间都是 O(安装包字节数)。
async fn replace(app: &Arc<App>, url: &str, number: &str, ticket: &str) -> Result<(), Said> {
    let all = tokio::time::timeout(Duration::from_secs(600), fetch(app, url));
    let bytes = all.await.map_err(|_| Said::new("update.download_timeout"))??;
    *app.updates.step() = Some(Step::Waiting);
    let drained = async {
        while app.flights.any() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    // 到点还有请求也照装，不然一直有人用就永远装不上。
    let _ = tokio::time::timeout(DRAIN, drained).await;
    *app.updates.step() = Some(Step::Installing);
    // 下好的内容到这时才写盘，写完马上运行，不给别的程序留时间换掉它。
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
