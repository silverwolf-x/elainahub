pub mod accounts;
pub mod admin;
pub mod config;
pub mod discover;
pub mod import;
pub mod notice;
pub mod oauth;
pub mod parse;
pub mod plugins;
pub mod proxy;
pub mod redact;
pub mod route;
pub mod rules;
pub mod scan;
pub mod secrets;
pub mod server;
pub mod sqlite;
pub mod store;
pub mod types;
pub mod upload;
pub mod upstream;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{File, OpenOptions};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aws_lc_rs::digest;
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::{Method, Request, Uri};
use tokio::net::TcpListener;
use tokio::sync::{Notify, watch};
use tokio::task::block_in_place;

use crate::accounts::Pool;
use crate::config::{Channel, ClientConfig, Config, ConfigFile, Draft, EditError, Prepared};
use crate::notice::{Live, Notices};
use crate::oauth::Logins;
use crate::plugins::Plugins;
use crate::route::Routes;
use crate::secrets::Secrets;
use crate::store::Store;
use crate::types::{Availability, Secret};
use crate::upstream::Upstreams;

/// 每隔多久看一次 `config.toml` 有没有被手改。
const WATCH: Duration = Duration::from_secs(2);
/// 发现改动后等这么久，内容不再变才读，免得读到写了一半的文件。
const SETTLE: Duration = Duration::from_millis(200);

/// Unix 毫秒。
pub fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

/// 错误和它的每一层原因。hyper 只在最里层写明为什么连不上。
pub(crate) fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        text.push_str(&format!("：{inner}"));
        source = inner.source();
    }
    text
}

/// 一把可用的客户端密钥。
pub(crate) struct Client {
    pub(crate) id: Arc<str>,
    pub(crate) key: String,
    pub(crate) config: ClientConfig,
}

/// 由配置生成的只读快照。一个请求从头到尾用同一份。
pub(crate) struct Snapshot {
    pub(crate) config: Arc<Config>,
    pub(crate) clients: Vec<Client>,
    /// 密钥的 SHA-256 到 `clients` 的下标。
    by_key: HashMap<[u8; 32], usize>,
    pub(crate) routes: Routes,
    pub(crate) plugins: Arc<Plugins>,
}

fn sha256(text: &str) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, text.as_bytes()).as_ref());
    out
}

impl Snapshot {
    fn new(config: Arc<Config>, routes: Routes, plugins: Arc<Plugins>, secrets: &Secrets) -> Snapshot {
        let clients: Vec<Client> = config
            .clients
            .iter()
            .filter(|c| c.enabled)
            .filter_map(|c| match secrets.resolve(&c.key) {
                Some(Secret::ApiKey(key)) if !key.is_empty() => {
                    Some(Client { id: c.id.as_str().into(), key, config: c.clone() })
                }
                _ => None,
            })
            .collect();
        let by_key = clients.iter().enumerate().map(|(at, c)| (sha256(&c.key), at)).collect();
        Snapshot { config, clients, by_key, routes, plugins }
    }

    /// 保留期、头的规则和插件都交给日志。
    fn tune(&self, store: &Store) {
        store.configure(self.config.storage.clone(), self.config.headers.clone(), self.plugins.clone());
    }

    /// 按密钥找客户端。先算摘要再查表，时间 O(密钥长)，和密钥数无关，也不泄漏比较到第几个字符。
    pub(crate) fn client(&self, key: &str) -> Option<&Client> {
        self.by_key.get(&sha256(key)).map(|at| &self.clients[*at])
    }
}

pub(crate) struct App {
    file: Mutex<ConfigFile>,
    snapshot: RwLock<Arc<Snapshot>>,
    pub(crate) secrets: Arc<Secrets>,
    pub(crate) pool: Pool,
    pub(crate) store: Store,
    pub(crate) upstreams: Arc<Upstreams>,
    pub(crate) logins: Logins,
    pub(crate) notices: Arc<Notices>,
    pub(crate) live: Live,
    /// 配置变了，看看有没有渠道还没探测过。
    changed: Notify,
    pub(crate) admin_token: String,
    pub(crate) started: Instant,
    /// 实际监听的地址。端口被占时和配置里的不同。
    pub(crate) addr: SocketAddr,
}

impl App {
    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn config(&self) -> Arc<Config> {
        self.snapshot().config.clone()
    }

    fn file(&self) -> MutexGuard<'_, ConfigFile> {
        self.file.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 改配置：先收下手改的内容，再检查、写盘、换快照。任何一步失败，配置和密钥都保持原样。
    /// `revision` 是改的人看到的版本，对不上就是 `Conflict`。时间 O(配置文件字节数)，三到五次 fsync。
    pub(crate) fn update<T>(
        &self,
        revision: Option<u64>,
        change: impl FnOnce(&mut Draft) -> Result<T, EditError>,
    ) -> Result<T, EditError> {
        // 落盘要几毫秒。工作线程只有一个，让出来，别卡住正在转发的流。
        block_in_place(|| {
            let mut file = self.file();
            self.catch_up(&mut file)?;
            if revision.is_some_and(|seen| seen != file.now.revision) {
                return Err(EditError::Conflict);
            }
            let mut draft = file.draft()?;
            let out = change(&mut draft)?;
            let next = file.finish(draft)?;
            self.apply(&mut file, next)?;
            file.tidy();
            Ok(out)
        })
    }

    pub(crate) fn restore(&self, n: u64) -> Result<(), EditError> {
        block_in_place(|| {
            let mut file = self.file();
            let next = file.restore(n)?;
            self.apply(&mut file, next)
        })
    }

    pub(crate) fn backups(&self) -> std::io::Result<Vec<config::Backup>> {
        self.file().backups()
    }

    /// 收下别处对 `config.toml` 的改动。
    fn catch_up(&self, file: &mut ConfigFile) -> Result<(), EditError> {
        let Some(next) = file.reread()? else { return Ok(()) };
        self.apply(file, next).inspect_err(|e| file.reject(e.to_string()))
    }

    fn apply(&self, file: &mut ConfigFile, next: Prepared) -> Result<(), EditError> {
        if next.config.listen != file.now.listen {
            self.check_listen(&next.config.listen).map_err(EditError::Invalid)?;
        }
        file.keep_secrets(&next)?;
        self.pool.sync(&next.config.channels);
        let routes = Routes::build(&next.config, &self.pool).map_err(EditError::Invalid);
        let routes = routes.and_then(|routes| file.commit(&next).map(|()| routes)).inspect_err(|_| {
            self.pool.sync(&file.now.channels);
        })?;
        let plugins = self.snapshot().plugins.rebuild(&file.now.features);
        let snapshot = Snapshot::new(file.now.clone(), routes, plugins, &self.secrets);
        snapshot.tune(&self.store);
        *self.snapshot.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(snapshot);
        self.changed.notify_one();
        Ok(())
    }

    /// 存下一个绑不上的地址，下次启动就要换端口，客户端全都连不上。
    fn check_listen(&self, listen: &str) -> Result<(), String> {
        let address = config::check_listen(listen)?;
        // 正在用的端口是自己占着的，再绑一次必然失败。
        if address.port() != self.addr.port() {
            std::net::TcpListener::bind(address).map_err(|e| format!("无法监听 {listen}：{e}"))?;
        }
        Ok(())
    }

    /// 给每个启用渠道的上游预建一条连接，走渠道自己的代理。
    pub(crate) fn warm(self: &Arc<Self>) {
        let config = self.config();
        let origin = |prefix: &str| {
            let uri: Uri = prefix.parse().ok()?;
            Some(format!("{}://{}/", uri.scheme_str()?, uri.authority()?))
        };
        self.notices.retain(|code| !code.starts_with("warm."));
        let mut targets = BTreeSet::new();
        for channel in config.channels.iter().filter(|c| c.enabled) {
            let Some(account) = channel.accounts.iter().find(|a| a.enabled) else { continue };
            let proxy = proxy_for(&config, channel, &account.proxy);
            let used = channel.discovery.endpoints.iter().filter(|e| e.status != Availability::No);
            targets.extend(used.filter_map(|e| Some((origin(&e.prefix)?, proxy.to_owned()))));
        }
        for (origin, proxy) in targets {
            let app = self.clone();
            tokio::spawn(async move {
                let code = format!("warm.{origin}");
                match app.connect(&origin, &proxy).await {
                    Ok(()) => app.notices.clear(&code),
                    Err(why) => app.notices.raise(
                        "info",
                        &code,
                        format!("暂时连不上 {origin}（{why}）。有请求时会再试。"),
                        format!("{origin} is not reachable right now ({why}). Requests will still try it."),
                    ),
                }
            });
        }
    }

    async fn connect(&self, origin: &str, proxy: &str) -> Result<(), String> {
        let client = self.upstreams.client(proxy)?;
        let request = Request::builder().method(Method::HEAD).uri(origin).body(Bytes::new().into());
        let request = request.map_err(|e| e.to_string())?;
        let exchange = async {
            let response = client.request(request).await.map_err(|e| chain(&e))?;
            response.into_body().collect().await.map(|_| ()).map_err(|e| chain(&e))
        };
        tokio::time::timeout(Duration::from_secs(10), exchange).await.map_err(|_| "10 秒超时".to_string())?
    }
}

/// 账号的代理优先，其次渠道，最后全局。
pub(crate) fn proxy_for<'a>(config: &'a Config, channel: &'a Channel, account: &'a str) -> &'a str {
    [account, &channel.proxy, &config.proxy].into_iter().find(|p| !p.is_empty()).unwrap_or_default()
}

/// 手改 `config.toml` 后自动生效。平时每次只读一下修改时间。
async fn watch_config(app: Arc<App>) {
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

/// 日志写不进去时说出来，恢复后撤掉。每次只读几个计数。
async fn watch_store(app: Arc<App>) {
    let mut shown = String::new();
    loop {
        let error = app.store.counters().error;
        if error != shown {
            if error.is_empty() {
                app.notices.clear("store");
            } else {
                app.notices.raise(
                    "error",
                    "store",
                    format!("请求日志暂时写不进去：{error}。转发不受影响，会自动重试。"),
                    format!("The request log cannot be written right now: {error}. Requests still work; retrying."),
                );
            }
            shown = error;
        }
        tokio::time::sleep(WATCH).await;
    }
}

/// 有地址却没有端点的渠道（手写的，或 `discovery.json` 被删）在后台探测。同一地址和密钥只试一次。
async fn find_endpoints(app: Arc<App>) {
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

/// 同一个数据目录只能有一个程序在写。返回的句柄开着就是占着。
fn claim(dir: &Path, notices: &Notices) -> Result<Option<File>, String> {
    const SHARING_VIOLATION: i32 = 32;
    let path = dir.join(".lock");
    match OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(&path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) => {
            Err(format!("数据目录 {} 正被另一个 elainahub 使用。", dir.display()))
        }
        Err(e) => {
            notices.raise(
                "error",
                "data_dir",
                format!("数据目录 {} 不能写入，设置和日志可能存不下来：{e}", dir.display()),
                format!("The data folder {} is not writable; settings and logs may not be saved: {e}", dir.display()),
            );
            Ok(None)
        }
    }
}

/// 端口被占也要打开：先试后面 20 个，再让系统挑。
async fn listen(wanted: &str, notices: &Notices) -> Result<TcpListener, String> {
    let taken = match TcpListener::bind(wanted).await {
        Ok(listener) => return Ok(listener),
        Err(e) => e,
    };
    let local = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let (ip, port) = wanted.parse::<SocketAddr>().map_or((local, 0), |a| (a.ip(), a.port()));
    let near = (1..=20).filter_map(|n| port.checked_add(n)).filter(|_| port != 0).map(|port| (ip, port));
    for at in near.chain([(ip, 0), (local, 0)]) {
        let Ok(listener) = TcpListener::bind(at).await else { continue };
        let used = listener.local_addr().map_err(|e| format!("读取监听地址失败：{e}"))?;
        notices.raise(
            "error",
            "listen",
            format!("{wanted} 用不了（{taken}），这次改用 {used}。客户端要跟着改地址；或关掉占用端口的程序，再重新打开软件。"),
            format!("{wanted} is unavailable ({taken}); using {used} for now. Point clients there, or free the port and reopen the app."),
        );
        return Ok(listener);
    }
    Err(format!("无法监听 {wanted}，换端口也不行：{taken}"))
}

pub struct Gateway {
    runtime: tokio::runtime::Runtime,
    app: Arc<App>,
    stop: watch::Sender<bool>,
    serving: tokio::task::JoinHandle<()>,
    _claim: Option<File>,
}

impl Gateway {
    /// 能打开就打开。端口、日志、配置文件出问题时换备用的继续，原因写进横幅。
    pub fn start(data_dir: PathBuf, listen_override: Option<String>) -> Result<Gateway, String> {
        std::fs::create_dir_all(&data_dir).map_err(|e| format!("无法创建数据目录 {}：{e}", data_dir.display()))?;
        let notices = Arc::new(Notices::default());
        notice::take_panics(&notices);
        let claim = claim(&data_dir, &notices)?;
        let secrets = Arc::new(Secrets::open(&data_dir, notices.clone())?);
        let file = ConfigFile::open(&data_dir, secrets.clone(), notices.clone())?;
        let mut config = file.now.clone();
        // 转发几乎只等网络。单线程省掉跨线程唤醒，实测比两个线程快。
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|e| format!("无法启动运行时：{e}"))?;
        let wanted = listen_override.unwrap_or_else(|| config.listen.clone());
        let listener = runtime.block_on(listen(&wanted, &notices))?;
        let addr = listener.local_addr().map_err(|e| format!("读取监听地址失败：{e}"))?;
        let store = Store::open(&data_dir, secrets.clone()).map_err(|e| format!("无法启动日志线程：{e}"))?;
        let upstreams = Arc::new(Upstreams::new());
        let pool = Pool::new(secrets.clone(), upstreams.clone());
        pool.sync(&config.channels);
        let plugins = Plugins::load(&data_dir, &config.features);
        let routes = match Routes::build(&config, &pool) {
            Ok(routes) => routes,
            Err(e) => {
                notices.raise(
                    "error",
                    "routes",
                    format!("配置里的渠道用不了，现在一个都没有启用：{e}"),
                    format!("The configured channels cannot be used, so none is active: {e}"),
                );
                config = Arc::new(Config { channels: Vec::new(), models: Vec::new(), ..(*config).clone() });
                Routes::build(&config, &pool)?
            }
        };
        let snapshot = Snapshot::new(config, routes, plugins, &secrets);
        snapshot.tune(&store);
        let app = Arc::new(App {
            snapshot: RwLock::new(Arc::new(snapshot)),
            file: Mutex::new(file),
            secrets,
            pool,
            store,
            upstreams,
            logins: Logins::default(),
            notices,
            live: Live::default(),
            changed: Notify::new(),
            admin_token: config::random_hex(32)?,
            started: Instant::now(),
            addr,
        });
        let (stop, stopped) = watch::channel(false);
        let serving = runtime.spawn(server::serve(listener, app.clone(), stopped));
        runtime.spawn(watch_config(app.clone()));
        runtime.spawn(watch_store(app.clone()));
        runtime.spawn(find_endpoints(app.clone()));
        runtime.spawn(admin::live::pump(app.clone()));
        {
            let _guard = runtime.enter();
            app.warm();
        }
        Ok(Gateway { runtime, app, stop, serving, _claim: claim })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/#t={}", self.app.addr.port(), self.app.admin_token)
    }

    pub fn close_to_tray(&self) -> bool {
        self.app.config().close_to_tray
    }

    /// 给窗口程序报告不影响运行的问题，显示成横幅。
    pub fn warn(&self, code: &str, zh: impl Into<String>, en: impl Into<String>) {
        self.app.notices.raise("warn", code, zh, en);
    }

    pub fn shutdown(self) {
        let Gateway { runtime, app, stop, serving, _claim } = self;
        // 发送失败说明服务任务已经退出。
        let _ = stop.send(true);
        app.live.close();
        // 只有任务恐慌才会出错，那时恐慌钩子已经报告过原因。
        let _ = runtime.block_on(serving);
        // 先停运行时，让被中断请求的记录在写线程关闭前提交。
        runtime.shutdown_timeout(Duration::from_secs(1));
        app.store.close();
    }
}
