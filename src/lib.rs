pub mod accounts;
pub mod admin;
pub mod config;
pub mod discover;
pub mod import;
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

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::{Method, Request, Uri};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::accounts::Pool;
use crate::config::{ClientConfig, Config};
use crate::oauth::Logins;
use crate::plugins::Plugins;
use crate::route::Routes;
use crate::secrets::Secrets;
use crate::store::Store;
use crate::types::Secret;
use crate::upstream::Upstreams;

/// Unix 毫秒。
pub fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

/// 一把可用的客户端密钥。
pub(crate) struct Client {
    pub(crate) id: Arc<str>,
    pub(crate) key: String,
    pub(crate) config: ClientConfig,
}

/// 由配置生成的只读快照。一个请求从头到尾用同一份。
pub(crate) struct Snapshot {
    pub(crate) clients: Vec<Client>,
    pub(crate) routes: Routes,
    pub(crate) plugins: Arc<Plugins>,
}

impl Snapshot {
    fn build(config: &Config, pool: &Pool, secrets: &Secrets, plugins: Arc<Plugins>) -> Result<Snapshot, String> {
        let clients = config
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
        Ok(Snapshot { clients, routes: Routes::build(config, pool)?, plugins })
    }
}

pub(crate) struct App {
    config_path: PathBuf,
    config: Mutex<Config>,
    snapshot: RwLock<Arc<Snapshot>>,
    pub(crate) secrets: Arc<Secrets>,
    pub(crate) pool: Pool,
    pub(crate) store: Store,
    pub(crate) upstreams: Arc<Upstreams>,
    #[expect(dead_code, reason = "A5 的登录接口用")]
    pub(crate) logins: Logins,
    pub(crate) admin_token: String,
    pub(crate) started: Instant,
}

impl App {
    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn config(&self) -> MutexGuard<'_, Config> {
        self.config.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 改配置、写盘、换快照。`change` 里也可以改 `secrets`。任何一步失败，配置和密钥都保持原样。
    pub(crate) fn update<T>(&self, change: impl FnOnce(&mut Config) -> Result<T, String>) -> Result<T, String> {
        // 落盘要几毫秒。工作线程只有一个，让出来，别卡住正在转发的流。
        tokio::task::block_in_place(|| {
            let mut current = self.config();
            let mut next = current.clone();
            next.revision += 1;
            let undo = self.secrets.save_point();
            let plugins = self.snapshot().plugins.clone();
            let changed = change(&mut next).and_then(|out| {
                plugins.check(&next.features)?;
                next.save(&self.config_path, &self.secrets)?;
                self.pool.sync(&next.channels);
                let plugins = plugins.rebuild(&next.features);
                Ok((out, Snapshot::build(&next, &self.pool, &self.secrets, plugins)?))
            });
            match changed {
                Ok((out, snapshot)) => {
                    *current = next;
                    *self.snapshot.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(snapshot);
                    Ok(out)
                }
                Err(e) => {
                    self.secrets.roll_back(undo);
                    // 新设置可能已经交给运行中的插件，换回旧的。
                    plugins.rebuild(&current.features);
                    self.pool.sync(&current.channels);
                    Err(e)
                }
            }
        })
    }

    /// 给每个启用渠道的上游预建一条连接。
    pub(crate) fn warm(&self) {
        let snapshot = self.snapshot();
        let mut seen = std::collections::HashSet::new();
        for (channel, account, prefix) in snapshot.routes.origins() {
            let Ok(uri) = prefix.parse::<Uri>() else { continue };
            let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else { continue };
            let origin = format!("{scheme}://{authority}/");
            if !seen.insert((channel.id, origin.clone())) {
                continue;
            }
            // 走这个账号的代理：预热绕过代理就泄漏了真实 IP。
            let client = match self.upstreams.for_account(channel, account) {
                Ok(client) => client,
                Err(e) => {
                    eprintln!("预热 {origin} 失败：{e}");
                    continue;
                }
            };
            tokio::spawn(async move {
                let Ok(request) =
                    Request::builder().method(Method::HEAD).uri(origin.as_str()).body(Bytes::new().into())
                else {
                    return;
                };
                let warm = async {
                    let response = client.request(request).await.map_err(|e| e.to_string())?;
                    response.into_body().collect().await.map_err(|e| e.to_string())
                };
                match tokio::time::timeout(Duration::from_secs(10), warm).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => eprintln!("预热 {origin} 失败：{e}"),
                    Err(_) => eprintln!("预热 {origin} 超时"),
                }
            });
        }
    }
}

pub struct Gateway {
    runtime: tokio::runtime::Runtime,
    app: Arc<App>,
    stop: watch::Sender<bool>,
    serving: tokio::task::JoinHandle<()>,
    addr: SocketAddr,
}

impl Gateway {
    pub fn start(data_dir: PathBuf, listen_override: Option<String>) -> Result<Gateway, String> {
        std::fs::create_dir_all(&data_dir).map_err(|e| format!("无法创建数据目录 {}：{e}", data_dir.display()))?;
        let config_path = data_dir.join("config.json");
        let secrets = Arc::new(Secrets::new()?);
        let config = Config::load(&config_path, &secrets)?;
        let listen = listen_override.unwrap_or_else(|| config.listen.clone());
        // 转发几乎只等网络。单线程省掉跨线程唤醒，实测比两个线程快。
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|e| format!("无法启动运行时：{e}"))?;
        let listener = runtime
            .block_on(TcpListener::bind(listen.as_str()))
            .map_err(|e| format!("无法监听 {listen}，端口可能已被占用：{e}"))?;
        let addr = listener.local_addr().map_err(|e| format!("读取监听地址失败：{e}"))?;
        let store = Store::open(&data_dir, secrets.clone()).map_err(|e| format!("打开请求日志失败：{e}"))?;
        let upstreams = Arc::new(Upstreams::new());
        let pool = Pool::new(secrets.clone(), upstreams.clone());
        pool.sync(&config.channels);
        let plugins = Plugins::load(&data_dir, &config.features);
        let snapshot = Snapshot::build(&config, &pool, &secrets, plugins)?;
        let app = Arc::new(App {
            snapshot: RwLock::new(Arc::new(snapshot)),
            config: Mutex::new(config),
            config_path,
            secrets,
            pool,
            store,
            upstreams,
            logins: Logins::default(),
            admin_token: config::random_hex(32)?,
            started: Instant::now(),
        });
        let (stop, stopped) = watch::channel(false);
        let serving = runtime.spawn(server::serve(listener, app.clone(), stopped));
        {
            let _guard = runtime.enter();
            app.warm();
            Plugins::start(&app);
        }
        runtime.spawn(app.pool.background());
        Ok(Gateway { runtime, app, stop, serving, addr })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/#t={}", self.addr.port(), self.app.admin_token)
    }

    pub fn close_to_tray(&self) -> bool {
        self.app.config().close_to_tray
    }

    pub fn shutdown(self) {
        let Gateway { runtime, app, stop, serving, .. } = self;
        // 发送失败说明服务任务已经退出，下面的 join 会报告原因。
        let _ = stop.send(true);
        if let Err(e) = runtime.block_on(serving) {
            eprintln!("服务任务异常退出：{e}");
        }
        // 先停运行时，让被中断请求的记录在写线程关闭前提交。
        runtime.shutdown_timeout(Duration::from_secs(1));
        app.store.close();
    }
}
