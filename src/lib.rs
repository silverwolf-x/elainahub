mod server;
mod tasks;
mod webui;

use std::fs::{File, OpenOptions};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use base::accounts::Pool;
use base::accounts::oauth::Logins;
use base::channels::names;
use base::config::{self, Config, ConfigFile};
use base::forward::upstream::Upstreams;
use base::notice::{self, Live, Notices};
use base::plugins::Plugins;
use base::routing::route::Routes;
use base::said::Said;
use base::secrets::Secrets;
use base::store::Store;
use base::{App, Snapshot, update};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::{TcpListener, lookup_host};
use tokio::sync::{Notify, watch};

/// `build.rs` 生成的插件表、渠道预设和文案。
mod embedded {
    use elaina_plugin::Entry;

    include!(concat!(env!("OUT_DIR"), "/plugins.rs"));
    include!(concat!(env!("OUT_DIR"), "/presets.rs"));
    include!(concat!(env!("OUT_DIR"), "/locales.rs"));
}

/// 编译进主程序的插件，由 `build.rs` 按启用的 Cargo 特性生成。
pub use embedded::BUILTIN;

/// 把版本号、文案和渠道预设交给底座。`Gateway::start` 会调用；在它之前就要说话或直接用底座的，自己先调用。
pub fn init() {
    base::embed(base::Embedded {
        version: env!("ELAINA_VERSION"),
        release: env!("CARGO_PKG_VERSION"),
        agent: concat!("elainahub/", env!("CARGO_PKG_VERSION")),
        locales: embedded::LOCALES,
        presets: embedded::PRESETS,
    });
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
        init();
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
        pool.sync(&config.channels, &config.proxy, config.auto_disable_times);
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
            resends: Default::default(),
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
