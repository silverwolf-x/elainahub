// GET /api/state 的 json! 字段多，默认的宏展开递归上限 128 不够。
#![recursion_limit = "256"]
pub mod accounts;
pub mod admin;
pub mod channels;
pub mod config;
mod flights;
pub mod forward;
pub mod images;
pub mod notice;
pub mod plugins;
pub(crate) mod reply;
pub mod routing;
pub mod said;
pub mod secrets;
pub mod server;
pub mod store;
mod tasks;
pub mod types;
mod update;
mod webui;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use graviola::hashing::sha2::Sha256Context;
use http_body_util::BodyExt;
use hyper::{Method, Request, Uri};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::{TcpListener, lookup_host};
use tokio::sync::{Notify, watch};
use tokio::task::{JoinSet, block_in_place};

use crate::accounts::Pool;
use crate::accounts::oauth::Logins;
use crate::channels::names;
use crate::channels::sites::{Looked, Wallet};
use crate::config::{Channel, ClientConfig, Config, ConfigFile, Draft, EditError, Prepared};
use crate::forward::upstream::{HttpClient, Upstreams, dead_proxy, explain, first_proxy};
use crate::notice::{Finder, Live, Notices, Trouble};
use crate::plugins::Plugins;
use crate::routing::route::Routes;
use crate::said::Said;
use crate::secrets::Secrets;
use crate::store::Store;
use crate::types::{AccountKind, Fault, Secret};

mod registry {
    use elaina_plugin::Entry;

    include!(concat!(env!("OUT_DIR"), "/plugins.rs"));
}

/// 编译进主程序的插件，由 `build.rs` 按启用的 Cargo 特性生成。
pub use registry::BUILTIN;

/// Unix 毫秒。
pub fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

/// 给系统接口的字符串：UTF-16，以 0 结尾。
pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

type PanelDo = Box<dyn Fn(String) -> std::io::Result<()> + Send + Sync>;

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
    let mut hash = Sha256Context::new();
    hash.update(text.as_bytes());
    hash.finish()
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

impl Client {
    pub(crate) fn allows_all(&self) -> bool {
        self.config.models.iter().any(|pattern| pattern == "*")
    }

    /// 末尾的 `*` 匹配任意后缀。
    pub(crate) fn allows(&self, model: &str) -> bool {
        self.config.models.iter().any(|pattern| match pattern.strip_suffix('*') {
            Some(prefix) => model.starts_with(prefix),
            None => pattern == model,
        })
    }
}

pub(crate) struct App {
    pub(crate) data_dir: PathBuf,
    file: Mutex<ConfigFile>,
    snapshot: RwLock<Arc<Snapshot>>,
    pub(crate) secrets: Arc<Secrets>,
    pub(crate) pool: Pool,
    pub(crate) store: Store,
    pub(crate) upstreams: Arc<Upstreams>,
    pub(crate) logins: Logins,
    pub(crate) updates: update::Updates,
    pub(crate) notices: Arc<Notices>,
    pub(crate) live: Live,
    pub(crate) flights: flights::Flights,
    /// 配置变了，看看有没有渠道还没探测过。
    changed: Notify,
    /// 还没检测完的渠道。
    checks: Mutex<BTreeMap<u32, types::Check>>,
    /// 正在整站导入，同时只许一个。
    importing: Mutex<Option<types::Importing>>,
    /// 刚列过密钥的站点会话，只留最近一个。
    looked: Mutex<Option<Looked>>,
    /// 每个站点上次读到分组和倍率的时间，Unix 毫秒。只在内存里。
    synced: Mutex<BTreeMap<u32, i64>>,
    /// 按站点记的余额。
    wallets: Mutex<BTreeMap<u32, Wallet>>,
    /// 预热过几轮。
    warmed: AtomicU64,
    pub(crate) admin_token: String,
    /// 托盘面板的按钮交给谁做。没有托盘就空着。
    panel: OnceLock<PanelDo>,
    /// 打开管理页和托盘面板用的一次性口令，和发出的时间。
    tickets: Mutex<Vec<(String, Instant)>>,
    /// 登录页上次让这台电脑打开浏览器的时间。
    opened: Mutex<Option<Instant>>,
    /// 正在打开的面板：口令、点图标的时间、换口令时已经过了多少毫秒。
    opening: Mutex<Option<(String, Instant, Option<u128>)>>,
    /// 实际监听的地址。端口被占时和配置里的不同。
    pub(crate) addr: SocketAddr,
}

impl App {
    pub(crate) fn checks(&self) -> MutexGuard<'_, BTreeMap<u32, types::Check>> {
        self.checks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn importing(&self) -> MutexGuard<'_, Option<types::Importing>> {
        self.importing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn synced(&self) -> MutexGuard<'_, BTreeMap<u32, i64>> {
        self.synced.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn wallets(&self) -> MutexGuard<'_, BTreeMap<u32, Wallet>> {
        self.wallets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn looked(&self) -> MutexGuard<'_, Option<Looked>> {
        let mut last = self.looked.lock().unwrap_or_else(PoisonError::into_inner);
        last.take_if(|looked| looked.at.elapsed() >= LOOKED_LIFE);
        last
    }

    fn tickets(&self) -> MutexGuard<'_, Vec<(String, Instant)>> {
        let mut all = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|(_, made)| made.elapsed() < TICKET_LIFE);
        all
    }

    /// 登录页每 3 秒最多打开一次浏览器。能开就记下时间。
    pub(crate) fn may_open(&self) -> bool {
        let mut last = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        let ready = last.is_none_or(|at| at.elapsed() >= Duration::from_secs(3));
        if ready {
            *last = Some(Instant::now());
        }
        ready
    }

    /// 口令对就换成管理口令，同一个只能换一次。比摘要，不泄漏比较到第几个字符。
    pub(crate) fn redeem(&self, ticket: &str) -> Option<&str> {
        let mut all = self.tickets();
        let at = all.iter().position(|(one, _)| sha256(one) == sha256(ticket))?;
        all.swap_remove(at);
        if let Some((mine, clicked, redeemed)) = self.opening().as_mut()
            && mine.as_str() == ticket
        {
            *redeemed = Some(clicked.elapsed().as_millis());
        }
        Some(&self.admin_token)
    }

    fn opening(&self) -> MutexGuard<'_, Option<(String, Instant, Option<u128>)>> {
        self.opening.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 面板第一次拿到数据时记一行。第一帧在换口令之前画出。级别用 warn，低于它的不进日志。
    pub(crate) fn panel_served(&self) {
        let done = self.opening().take_if(|(_, _, redeemed)| redeemed.is_some());
        if let Some((_, clicked, Some(redeemed))) = done {
            let data = clicked.elapsed().as_millis();
            log::warn!("打开面板：点击到换口令 {redeemed} 毫秒（进程启动和界面初始化），到取到数据 {data} 毫秒");
        }
    }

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
        // 落盘期间让 Tokio 调度其他请求。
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
            // 先读出来：收下手改时会多存一份备份，最旧的那份可能就是它。
            let text = file.backup(n)?;
            // 手改有错也照样回滚：原因已写进横幅，那份文件会留作 config.bad.toml。
            let _ = self.catch_up(&mut file);
            let next = file.restore(&text)?;
            self.apply(&mut file, next)
        })
    }

    /// 撤销删除：从最近一份还有它们的备份里放回渠道，有 `owner` 时是那个渠道的账号；`site` 是一起删掉的站点。
    pub(crate) fn put_back(&self, owner: Option<u32>, ids: &BTreeSet<u32>, site: Option<u32>) -> Result<(), EditError> {
        let (backups, dropped) = block_in_place(|| {
            let file = self.file();
            let all = file.backups().map_err(|e| {
                EditError::Disk(Said::new("error.backups_read").with("detail", e.to_string()))
            })?;
            let texts = all.iter().map(|b| file.backup(b.n)).collect::<Result<Vec<_>, _>>()?;
            Ok::<_, EditError>((texts, file.dropped.clone()))
        })?;
        self.update(None, |draft| {
            for text in &backups {
                if draft.put_back((owner, ids), site, text, &dropped)? {
                    return Ok(());
                }
            }
            Err(EditError::Missing(Said::new("error.backup_missing")))
        })
    }

    pub(crate) fn backups(&self) -> std::io::Result<Vec<config::Backup>> {
        self.file().backups()
    }

    /// 收下别处对 `config.toml` 的改动。
    fn catch_up(&self, file: &mut ConfigFile) -> Result<(), EditError> {
        let Some(next) = file.reread()? else { return Ok(()) };
        self.apply(file, next).inspect_err(|e| file.reject(e.clone().into()))
    }

    fn apply(&self, file: &mut ConfigFile, next: Prepared) -> Result<(), EditError> {
        if next.config.listen != file.now.listen {
            self.check_listen(&next.config.listen).map_err(EditError::invalid)?;
        }
        let plugins = self.snapshot().plugins.clone();
        plugins.check(&next.config.features).map_err(EditError::invalid)?;
        // 插件不收的设置不写盘：旧设置继续用，原因回给改的人（手改的写进横幅）。
        plugins.try_settings(&next.config.features).map_err(EditError::invalid)?;
        file.keep_secrets(&next)?;
        self.pool.sync(&next.config.channels, &next.config.proxy);
        let models = plugins.models();
        let build = |config: &Config, models: &[names::Model]| {
            let index = names::Names::new(models, &config.names, config.auto_enable_models)?;
            Routes::build(config, &self.pool, index)
        };
        let routes = build(&next.config, &models).map_err(EditError::invalid);
        let routes = routes.and_then(|routes| file.commit(&next).map(|()| routes)).inspect_err(|_| {
            self.pool.sync(&file.now.channels, &file.now.proxy);
        })?;
        let plugins = plugins.rebuild(&file.now.features);
        // 开关了给出官方名的插件，归类就变了。
        let fresh = plugins.models();
        let routes = if fresh == models { routes } else { build(&file.now, &fresh).map_err(EditError::invalid)? };
        let snapshot = Snapshot::new(file.now.clone(), routes, plugins, &self.secrets);
        let mut current = self.snapshot.write().unwrap_or_else(PoisonError::into_inner);
        // 写线程一收到就建表并叫醒定时任务，那时看到的必须已经是新的快照。
        snapshot.tune(&self.store);
        *current = Arc::new(snapshot);
        drop(current);
        self.changed.notify_one();
        Ok(())
    }

    /// 官方型号变了：配置不动，重新归类。时间同建一次选路表。
    pub(crate) fn rename(&self) -> Result<(), String> {
        block_in_place(|| {
            // 拿着它，就不会和改配置的人互相覆盖。
            let _file = self.file();
            let now = self.snapshot();
            let index = names::Names::new(&now.plugins.models(), &now.config.names, now.config.auto_enable_models).map_err(|say| say.text(&now.config.language))?;
            let routes = Routes::build(&now.config, &self.pool, index).map_err(|say| say.text(&now.config.language))?;
            let next = Snapshot::new(now.config.clone(), routes, now.plugins.clone(), &self.secrets);
            *self.snapshot.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(next);
            Ok(())
        })
    }

    /// 存下一个绑不上的地址，下次启动就要换端口，客户端全都连不上。
    fn check_listen(&self, listen: &str) -> Result<(), Said> {
        let address = config::check_listen(listen)?;
        // 正在用的端口是自己占着的，再绑一次必然失败。
        if address.port() != self.addr.port() {
            let failed = |e: std::io::Error| Said::new("config.listen_failed").with("listen", listen).with("detail", e.to_string());
            std::net::TcpListener::bind(address).map_err(failed)?;
        }
        Ok(())
    }

    /// 给选路表里的每个上游预建一条连接。走账号自己的代理，绕过它就泄漏了真实 IP。
    pub(crate) fn warm(self: &Arc<Self>) {
        let round = self.warmed.fetch_add(1, Relaxed) + 1;
        let snapshot = self.snapshot();
        let mut targets = BTreeMap::new();
        for (channel, account, prefix) in snapshot.routes.origins() {
            let Ok(uri) = prefix.parse::<Uri>() else { continue };
            let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else { continue };
            let origin = format!("{scheme}://{authority}/");
            let own = account.config();
            let proxy = proxy_for(&snapshot.config, channel, &own.proxy).to_owned();
            let key = (origin, proxy, channel.allow_private, account.kind == AccountKind::ApiKey);
            let new = || (self.upstreams.for_account(channel, account, &snapshot.config.proxy), BTreeMap::new());
            let (_, users) = targets.entry(key).or_insert_with(new);
            // 还没检测出接口的渠道由检测的横幅说，不重复。
            if !channel.discovery.endpoints.is_empty() {
                let at = snapshot.config.channels.iter().position(|c| c.id == channel.id).unwrap_or(usize::MAX);
                users.insert(channel.id, (at, channel.name.clone()));
            }
        }
        let mut dials = JoinSet::new();
        for ((origin, ..), (client, users)) in targets {
            dials.spawn(async move {
                let warmed = match client {
                    Ok(client) => connect(client, &origin).await,
                    Err(why) => Err((None, why)),
                };
                // 还没检测出接口的渠道没有记在 `users` 里，不重复说。
                warmed.err().map(|(proxy, why)| (proxy, why, users))
            });
        }
        let app = self.clone();
        tokio::spawn(async move {
            let mut troubles = BTreeMap::new();
            while let Some(done) = dials.join_next().await {
                // 出错退出的由 `report_panic` 报出来。
                let Ok(Some((proxy, why, users))) = done else { continue };
                for (id, (at, name)) in users {
                    let cause = proxy.clone().map_or(Fault::Unreachable, Fault::Proxy);
                    let why = Said::new("upstream.unreachable").with("why", why.clone());
                    troubles.insert(id, Trouble { at, name, level: "info", cause, why, usable: true, again: true });
                }
            }
            // 后来又预热过一轮，这一轮的结果就过时了。
            if app.warmed.load(Relaxed) == round {
                app.notices.channels(Finder::Warm, troubles);
            }
        });
    }
}

/// 没连上时，说是哪个代理的问题（不是代理就空着）和原因。
async fn connect(client: HttpClient, origin: &str) -> Result<(), (Option<String>, Said)> {
    let request = Request::builder().method(Method::HEAD).uri(origin).body(Bytes::new().into());
    let request = request.map_err(|e| (None, Said::new("upstream.network").with("detail", e.to_string())))?;
    let exchange = async {
        let response = client.request(request).await.map_err(|e| match dead_proxy(&e) {
            Some(proxy) => (Some(proxy), explain(&e)),
            None => (None, explained(&e)),
        })?;
        response
            .into_body()
            .collect()
            .await
            .map(|_| ())
            .map_err(|e| (None, explained(&e)))
    };
    let late = |_| (None, Said::new("upstream.connect_timeout").with("seconds", 10));
    tokio::time::timeout(Duration::from_secs(10), exchange).await.map_err(late)?
}

fn explained(error: &(dyn std::error::Error + 'static)) -> Said {
    Said::new("upstream.explained").with("why", explain(error)).with("detail", chain(error))
}

/// 这个配置下实际用哪个代理。
pub(crate) fn proxy_for<'a>(config: &'a Config, channel: &'a Channel, account: &'a str) -> &'a str {
    first_proxy(account, &channel.proxy, &config.proxy)
}

/// 探测用哪个账号的密钥：第一个启用的 API 密钥账号。
pub(crate) fn usable_key(app: &App, channel: &Channel) -> Option<(u32, String)> {
    let mut accounts: Vec<_> = channel.accounts.iter().filter(|a| a.enabled && a.kind == AccountKind::ApiKey).collect();
    accounts.sort_by_key(|a| a.priority);
    accounts.into_iter().find_map(|a| match app.secrets.resolve(&a.secret)? {
        Secret::ApiKey(key) => Some((a.id, key)),
        Secret::OAuth(_) => None,
    })
}

/// 同一个数据目录只能有一个程序在写。返回的句柄开着就是占着。
fn claim(dir: &Path, notices: &Notices) -> Result<Option<File>, Said> {
    const SHARING_VIOLATION: i32 = 32;
    let path = dir.join(".lock");
    match OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(&path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) => {
            Err(Said::new("error.start.data_busy").with("path", dir.display().to_string()))
        }
        Err(e) => {
            notices.raise(
                "error",
                "data_dir",
                Said::new("notice.data_dir").with("path", dir.display().to_string()).with("detail", e.to_string()),
            );
            Ok(None)
        }
    }
}

fn bind(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    socket.set_nonblocking(true)?;
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&addr.into())?;
    // Winsock 的 SOMAXCONN_HINT(4096) 是负数，Tokio 的 listen(u32) 无法传递。
    socket.listen(if cfg!(windows) { -4096 } else { 4096 })?;
    TcpListener::from_std(socket.into())
}

/// 逐个尝试解析出的地址。时间 O(地址数)，除解析结果外空间 O(1)。
async fn bind_wanted(wanted: &str) -> std::io::Result<TcpListener> {
    let mut last = None;
    for addr in lookup_host(wanted).await? {
        match bind(addr) {
            Ok(listener) => return Ok(listener),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "could not resolve to any address")))
}

/// 端口被占也要打开：先试后面 20 个，再让系统挑。
async fn listen(wanted: &str, notices: &Notices) -> Result<TcpListener, Said> {
    let taken = match bind_wanted(wanted).await {
        Ok(listener) => return Ok(listener),
        Err(e) => e,
    };
    let local = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let (ip, port) = wanted.parse::<SocketAddr>().map_or((local, 0), |a| (a.ip(), a.port()));
    let near = (1..=20).filter_map(|n| port.checked_add(n)).filter(|_| port != 0).map(|port| (ip, port));
    for at in near.chain([(ip, 0), (local, 0)]) {
        let listener = match bind(at.into()) {
            Ok(listener) => listener,
            Err(e) => {
                log::warn!("备用监听地址 {} 不可用：{e}", SocketAddr::from(at));
                continue;
            }
        };
        let used = listener.local_addr().map_err(|e| Said::new("error.start.listen_addr").with("detail", e.to_string()))?;
        notices.raise(
            "error",
            "listen",
            Said::new("notice.listen")
                .with("wanted", wanted)
                .with("used", used.to_string())
                .with("detail", taken.to_string()),
        );
        return Ok(listener);
    }
    Err(Said::new("error.start.listen").with("wanted", wanted).with("detail", taken.to_string()))
}

/// 浏览器冷启动也够用，抄走的地址很快失效。
const TICKET_LIFE: Duration = Duration::from_secs(60);
/// 列完密钥后，会话最多留这么久等导入。
const LOOKED_LIFE: Duration = Duration::from_secs(600);

pub struct Gateway {
    runtime: tokio::runtime::Runtime,
    app: Arc<App>,
    stop: watch::Sender<bool>,
    serving: tokio::task::JoinHandle<()>,
    _claim: Option<File>,
}

impl Gateway {
    /// 能打开就打开。端口、日志、配置文件出问题时换备用的继续，原因写进横幅。
    pub fn start(data_dir: PathBuf, listen_override: Option<String>) -> Result<Gateway, Said> {
        std::fs::create_dir_all(&data_dir).map_err(|e| {
            Said::new("error.start.data_dir").with("path", data_dir.display().to_string()).with("detail", e.to_string())
        })?;
        let notices = Arc::new(Notices::default());
        notice::take_panics(&notices);
        let claim = claim(&data_dir, &notices)?;
        let secrets = Arc::new(Secrets::open(&data_dir, notices.clone())?);
        let file = ConfigFile::open(&data_dir, secrets.clone(), notices.clone())?;
        let mut config = file.now.clone();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| Said::new("error.start.runtime").with("detail", e.to_string()))?;
        let wanted = listen_override.unwrap_or_else(|| config.listen.clone());
        let listener = runtime.block_on(listen(&wanted, &notices))?;
        let addr = listener.local_addr().map_err(|e| Said::new("error.start.listen_addr").with("detail", e.to_string()))?;
        let store = Store::open(&data_dir, secrets.clone()).map_err(|e| Said::new("error.start.log_thread").with("detail", e.to_string()))?;
        let upstreams = Arc::new(Upstreams::new());
        let pool = Pool::new(secrets.clone(), upstreams.clone());
        pool.sync(&config.channels, &config.proxy);
        let saved = store.health().unwrap_or_else(|e| {
            notices.raise(
                "warn",
                "health",
                Said::new("notice.health").with("detail", e.to_string()),
            );
            Vec::new()
        });
        let ids = config.channels.iter().flat_map(|c| c.accounts.iter().map(|a| a.id));
        pool.keep_last_used(store.last_used(ids).unwrap_or_else(|e| {
            notices.raise("warn", "last_used", Said::new("notice.last_used").with("detail", e.to_string()));
            Vec::new()
        }));
        pool.attach_quota(store.clone());
        pool.keep_health(saved, {
            let store = store.clone();
            move |row| store.put_health(row)
        });
        let plugins = Plugins::load(&data_dir, BUILTIN, &config.features);
        plugins.attach(secrets.clone());
        let models = plugins.models();
        let index = names::Names::new(&models, &config.names, config.auto_enable_models);
        let routes = match index.and_then(|index| Routes::build(&config, &pool, index)) {
            Ok(routes) => routes,
            Err(e) => {
                notices.raise(
                    "error",
                    "routes",
                    Said::new("notice.routes").with("detail", e),
                );
                config = Arc::new(Config { channels: Vec::new(), models: Vec::new(), ..(*config).clone() });
                Routes::build(&config, &pool, names::Names::default())?
            }
        };
        let snapshot = Snapshot::new(config, routes, plugins, &secrets);
        snapshot.tune(&store);
        let app = Arc::new(App {
            data_dir,
            snapshot: RwLock::new(Arc::new(snapshot)),
            file: Mutex::new(file),
            secrets,
            pool,
            store,
            upstreams,
            logins: Logins::default(),
            updates: update::Updates::default(),
            notices,
            live: Live::default(),
            flights: Default::default(),
            changed: Notify::new(),
            checks: Mutex::default(),
            importing: Mutex::default(),
            looked: Mutex::default(),
            synced: Mutex::default(),
            wallets: Mutex::default(),
            warmed: AtomicU64::new(0),
            admin_token: config::random_hex(32)?,
            panel: OnceLock::new(),
            tickets: Mutex::new(update::handed().map(|ticket| (ticket, Instant::now())).into_iter().collect()),
            opened: Mutex::default(),
            opening: Mutex::default(),
            addr,
        });
        let (stop, stopped) = watch::channel(false);
        let serving = runtime.spawn(server::serve(listener, app.clone(), stopped));
        runtime.spawn(tasks::watch_config(app.clone()));
        runtime.spawn(tasks::watch_health(app.clone()));
        runtime.spawn(tasks::find_endpoints(app.clone()));
        runtime.spawn(tasks::watch_balances(app.clone()));
        runtime.spawn(tasks::watch_usage(app.clone()));
        runtime.spawn(update::watch(app.clone()));
        runtime.spawn(admin::live::pump(app.clone()));
        {
            let _guard = runtime.enter();
            app.warm();
            Plugins::start(&app);
        }
        runtime.spawn(app.pool.background());
        Ok(Gateway { runtime, app, stop, serving, _claim: claim })
    }

    pub fn address(&self) -> String {
        format!("http://127.0.0.1:{}", self.app.addr.port())
    }

    pub fn url(&self) -> String {
        format!("{}/#t={}", self.address(), self.app.admin_token)
    }

    /// 能换一次管理口令，很快作废。
    pub fn ticket(&self) -> Result<String, Said> {
        let ticket = config::random_hex(16)?;
        self.app.tickets().push((ticket.clone(), Instant::now()));
        Ok(ticket)
    }

    /// 界面语言。
    pub fn language(&self) -> String {
        self.app.config().language.clone()
    }

    /// 点图标开面板时记下时间，用来量打开用了多久。
    pub fn panel_opening(&self, ticket: &str, clicked: std::time::Instant) {
        *self.app.opening() = Some((ticket.to_owned(), clicked, None));
    }

    /// 在浏览器里打开管理页的地址，口令用一次就作废。`page` 是地址里 `#/` 后面那段，空的是首页。
    pub fn open_url(&self, page: &str) -> Result<String, Said> {
        Ok(format!("{}/#o={}/{page}", self.address(), self.ticket()?))
    }

    /// 托盘面板要在浏览器里打开一页时调用 `open`，给的是页名。它在工作线程上跑，不能等。只有第一次登记有效。
    pub fn on_panel(&self, open: impl Fn(String) -> std::io::Result<()> + Send + Sync + 'static) {
        self.app.panel.get_or_init(|| Box::new(open));
    }

    /// 插件要弹系统通知时调用 `show`，给标题和正文，密钥已遮住。它在写线程上跑，不能等。只有第一次登记有效。
    pub fn on_notify(&self, show: impl Fn(String, String) + Send + Sync + 'static) {
        self.app.snapshot().plugins.on_notify(Box::new(show));
    }

    /// 窗口程序自己显示的话，用设置里的语言写出来。
    pub fn text(&self, say: &Said) -> String {
        say.text(&self.app.config().language)
    }

    /// 给窗口程序报告不影响运行的问题，显示成横幅。
    pub fn warn(&self, code: &str, say: Said) {
        self.app.notices.raise("warn", code, say);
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
