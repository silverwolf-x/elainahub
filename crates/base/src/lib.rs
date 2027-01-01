//! 网关的底座：配置、账号、渠道、选路、存储、插件和转发用到的零件。管理接口、转发和主程序都建在它上面。
pub mod accounts;
pub mod channels;
pub mod config;
pub mod flights;
pub mod forward;
pub mod images;
pub mod notice;
pub mod plugins;
pub mod reply;
pub mod resends;
pub mod routing;
pub mod said;
pub mod secrets;
pub mod store;
pub mod types;
pub mod update;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::net::SocketAddr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use graviola::hashing::sha2::Sha256Context;
use http_body_util::BodyExt;
use hyper::{Method, Request, Uri};
use tokio::sync::Notify;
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

/// 常改的内容和版本号。它们在最上面的主程序里，启动时交进来，改一句文案、换一个提交号都不用重编这里。
pub struct Embedded {
    /// 完整的版本号，带提交号。
    pub version: &'static str,
    /// 不带提交号的版本号。
    pub release: &'static str,
    /// 网关自己发请求时的 `User-Agent`。
    pub agent: &'static str,
    /// `ui/locales/gateway.语言.toml`：语言和原文。
    pub locales: &'static [(&'static str, &'static str)],
    /// `channels/编号.toml`：编号和原文，按编号排序。
    pub presets: &'static [(&'static str, &'static str)],
}

static EMBEDDED: OnceLock<Embedded> = OnceLock::new();

/// 用到别的功能之前先调用。一个进程只有一份，再调用不起作用。
pub fn embed(all: Embedded) {
    EMBEDDED.get_or_init(|| all);
}

pub fn embedded() -> &'static Embedded {
    EMBEDDED.get().expect("要先调用 elainahub::init")
}

/// 大正文同步解析和转换会占用异步工作线程。沿用 256 KiB 调度门槛，实际开销还取决于节点数和转义密度。
const BLOCKING_BODY: usize = 256 * 1024;

/// 同步哈希、拼接、转换或改写大正文时，让 Tokio 把其他任务交给别的线程。逐事件转换不经过这里。
pub fn apart<T>(size: usize, work: impl FnOnce() -> T) -> T {
    if size > BLOCKING_BODY { block_in_place(work) } else { work() }
}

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

pub type PanelDo = Box<dyn Fn(String) -> std::io::Result<()> + Send + Sync>;

/// 错误和它的每一层原因。hyper 只在最里层写明为什么连不上。
pub fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        text.push_str(&format!("：{inner}"));
        source = inner.source();
    }
    text
}

/// 一把可用的客户端密钥。
pub struct Client {
    pub id: Arc<str>,
    pub key: String,
    pub config: ClientConfig,
}

/// 由配置生成的只读快照。一个请求从头到尾用同一份。
pub struct Snapshot {
    pub config: Arc<Config>,
    pub clients: Vec<Client>,
    /// 密钥的 SHA-256 到 `clients` 的下标。
    by_key: HashMap<[u8; 32], usize>,
    pub routes: Routes,
    pub plugins: Arc<Plugins>,
}

pub fn sha256(text: &str) -> [u8; 32] {
    let mut hash = Sha256Context::new();
    hash.update(text.as_bytes());
    hash.finish()
}

impl Snapshot {
    pub fn new(config: Arc<Config>, routes: Routes, plugins: Arc<Plugins>, secrets: &Secrets) -> Snapshot {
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
    pub fn tune(&self, store: &Store) {
        store.configure(self.config.storage.clone(), self.config.headers.clone(), self.plugins.clone());
    }

    /// 按密钥找客户端。先算摘要再查表，时间 O(密钥长)，和密钥数无关，也不泄漏比较到第几个字符。
    pub fn client(&self, key: &str) -> Option<&Client> {
        self.by_key.get(&sha256(key)).map(|at| &self.clients[*at])
    }
}

impl Client {
    pub fn allows_all(&self) -> bool {
        self.config.models.iter().any(|pattern| pattern == "*")
    }

    /// 末尾的 `*` 匹配任意后缀。
    pub fn allows(&self, model: &str) -> bool {
        self.config.models.iter().any(|pattern| match pattern.strip_suffix('*') {
            Some(prefix) => model.starts_with(prefix),
            None => pattern == model,
        })
    }
}

pub struct App {
    pub data_dir: PathBuf,
    pub file: Mutex<ConfigFile>,
    pub snapshot: RwLock<Arc<Snapshot>>,
    pub secrets: Arc<Secrets>,
    pub pool: Pool,
    pub store: Store,
    pub upstreams: Arc<Upstreams>,
    pub logins: Logins,
    pub updates: update::Updates,
    pub notices: Arc<Notices>,
    pub live: Live,
    pub flights: flights::Flights,
    pub resends: resends::Resends,
    /// 配置变了，看看有没有渠道还没探测过。
    pub changed: Notify,
    /// 还没检测完的渠道。
    pub checks: Mutex<BTreeMap<u32, types::Check>>,
    /// 正在整站导入，同时只许一个。
    pub importing: Mutex<Option<types::Importing>>,
    /// 刚列过密钥的站点会话，只留最近一个。
    pub looked: Mutex<Option<Looked>>,
    /// 每个站点上次读到分组和倍率的时间，Unix 毫秒。只在内存里。
    pub synced: Mutex<BTreeMap<u32, i64>>,
    /// 按站点记的余额。
    pub wallets: Mutex<BTreeMap<u32, Wallet>>,
    /// 预热过几轮。
    pub warmed: AtomicU64,
    pub admin_token: String,
    /// 托盘面板的按钮交给谁做。没有托盘就空着。
    pub panel: OnceLock<PanelDo>,
    /// 打开管理页和托盘面板用的一次性口令，和发出的时间。
    pub tickets: Mutex<Vec<(String, Instant)>>,
    /// 登录页上次让这台电脑打开浏览器的时间。
    pub opened: Mutex<Option<Instant>>,
    /// 正在打开的面板：口令、点图标的时间、换口令时已经过了多少毫秒。
    pub opening: Mutex<Option<(String, Instant, Option<u128>)>>,
    /// 实际监听的地址。端口被占时和配置里的不同。
    pub addr: SocketAddr,
}

impl App {
    pub fn checks(&self) -> MutexGuard<'_, BTreeMap<u32, types::Check>> {
        self.checks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn importing(&self) -> MutexGuard<'_, Option<types::Importing>> {
        self.importing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn synced(&self) -> MutexGuard<'_, BTreeMap<u32, i64>> {
        self.synced.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn wallets(&self) -> MutexGuard<'_, BTreeMap<u32, Wallet>> {
        self.wallets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn looked(&self) -> MutexGuard<'_, Option<Looked>> {
        let mut last = self.looked.lock().unwrap_or_else(PoisonError::into_inner);
        last.take_if(|looked| looked.at.elapsed() >= LOOKED_LIFE);
        last
    }

    pub fn tickets(&self) -> MutexGuard<'_, Vec<(String, Instant)>> {
        let mut all = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|(_, made)| made.elapsed() < TICKET_LIFE);
        all
    }

    /// 登录页每 3 秒最多打开一次浏览器。能开就记下时间。
    pub fn may_open(&self) -> bool {
        let mut last = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        let ready = last.is_none_or(|at| at.elapsed() >= Duration::from_secs(3));
        if ready {
            *last = Some(Instant::now());
        }
        ready
    }

    /// 口令对就换成管理口令，同一个只能换一次。比摘要，不泄漏比较到第几个字符。
    pub fn redeem(&self, ticket: &str) -> Option<&str> {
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

    pub fn opening(&self) -> MutexGuard<'_, Option<(String, Instant, Option<u128>)>> {
        self.opening.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 面板第一次拿到数据时记一行。第一帧在换口令之前画出。级别用 warn，低于它的不进日志。
    pub fn panel_served(&self) {
        let done = self.opening().take_if(|(_, _, redeemed)| redeemed.is_some());
        if let Some((_, clicked, Some(redeemed))) = done {
            let data = clicked.elapsed().as_millis();
            log::warn!("打开面板：点击到换口令 {redeemed} 毫秒（进程启动和界面初始化），到取到数据 {data} 毫秒");
        }
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn config(&self) -> Arc<Config> {
        self.snapshot().config.clone()
    }

    pub fn file(&self) -> MutexGuard<'_, ConfigFile> {
        self.file.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 改配置：先收下手改的内容，再检查、写盘、换快照。任何一步失败，配置和密钥都保持原样。
    /// `revision` 是改的人看到的版本，对不上就是 `Conflict`。时间 O(配置文件字节数)，三到五次 fsync。
    pub fn update<T>(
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

    pub fn restore(&self, n: u64) -> Result<(), EditError> {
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
    pub fn put_back(&self, owner: Option<u32>, ids: &BTreeSet<u32>, site: Option<u32>) -> Result<(), EditError> {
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

    pub fn backups(&self) -> std::io::Result<Vec<config::Backup>> {
        self.file().backups()
    }

    /// 收下别处对 `config.toml` 的改动。
    pub fn catch_up(&self, file: &mut ConfigFile) -> Result<(), EditError> {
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
        self.pool.sync(&next.config.channels, &next.config.proxy, next.config.auto_disable_times);
        let models = plugins.models();
        let build = |config: &Config, models: &[names::Model]| {
            let index = names::Names::new(models, &config.names, config.auto_enable_models)?;
            Routes::build(config, &self.pool, index)
        };
        let routes = build(&next.config, &models).map_err(EditError::invalid);
        let routes = routes.and_then(|routes| file.commit(&next).map(|()| routes)).inspect_err(|_| {
            self.pool.sync(&file.now.channels, &file.now.proxy, file.now.auto_disable_times);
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
    pub fn rename(&self) -> Result<(), String> {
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
    pub fn warm(self: &Arc<Self>) {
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
pub fn proxy_for<'a>(config: &'a Config, channel: &'a Channel, account: &'a str) -> &'a str {
    first_proxy(account, &channel.proxy, &config.proxy)
}

/// 探测用哪个账号的密钥：第一个启用的 API 密钥账号。
pub fn usable_key(app: &App, channel: &Channel) -> Option<(u32, String)> {
    let mut accounts: Vec<_> = channel.accounts.iter().filter(|a| a.enabled && a.kind == AccountKind::ApiKey).collect();
    accounts.sort_by_key(|a| a.priority);
    accounts.into_iter().find_map(|a| match app.secrets.resolve(&a.secret)? {
        Secret::ApiKey(key) => Some((a.id, key)),
        Secret::OAuth(_) => None,
    })
}

/// 浏览器冷启动也够用，抄走的地址很快失效。
const TICKET_LIFE: Duration = Duration::from_secs(60);
/// 列完密钥后，会话最多留这么久等导入。
const LOOKED_LIFE: Duration = Duration::from_secs(600);
