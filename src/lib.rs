pub mod admin;
pub mod config;
pub mod discover;
pub mod health;
pub mod proxy;
pub mod scan;
pub mod server;
pub mod store;
pub mod types;
pub mod upload;
pub mod upstream;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::{Method, Request, Uri};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::config::{Config, Snapshot};
use crate::health::Health;
use crate::store::Store;
use crate::upstream::HttpClient;

pub(crate) struct App {
    config_path: PathBuf,
    config: Mutex<Config>,
    snapshot: RwLock<Arc<Snapshot>>,
    pub(crate) health: Health,
    pub(crate) store: Store,
    pub(crate) client: HttpClient,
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

    /// 改配置、写盘、换快照。写盘失败时内存配置保持原样。
    pub(crate) fn update<T>(&self, change: impl FnOnce(&mut Config) -> Result<T, String>) -> Result<T, String> {
        // 落盘要几毫秒。工作线程只有一个，让出来，别卡住正在转发的流。
        tokio::task::block_in_place(|| {
            let mut current = self.config();
            let mut next = current.clone();
            let out = change(&mut next)?;
            next.save(&self.config_path)?;
            let snapshot = Arc::new(Snapshot::build(&next));
            *current = next;
            *self.snapshot.write().unwrap_or_else(PoisonError::into_inner) = snapshot;
            Ok(out)
        })
    }

    /// 给每个启用渠道的上游预建一条连接。
    pub(crate) fn warm(&self) {
        let mut origins: Vec<String> = self
            .snapshot()
            .tables
            .iter()
            .flat_map(|t| &t.any)
            .filter_map(|c| {
                let uri: Uri = c.upstream.prefix.parse().ok()?;
                Some(format!("{}://{}/", uri.scheme_str()?, uri.authority()?))
            })
            .collect();
        origins.sort();
        origins.dedup();
        for origin in origins {
            let client = self.client.clone();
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
        let config = Config::load(&config_path)?;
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
        let store = Store::open(&data_dir).map_err(|e| format!("打开请求日志失败：{e}"))?;
        let app = Arc::new(App {
            snapshot: RwLock::new(Arc::new(Snapshot::build(&config))),
            config: Mutex::new(config),
            config_path,
            health: Health::default(),
            store,
            client: upstream::http_client(),
            admin_token: config::random_hex(32)?,
            started: Instant::now(),
        });
        let (stop, stopped) = watch::channel(false);
        let serving = runtime.spawn(server::serve(listener, app.clone(), stopped));
        {
            let _guard = runtime.enter();
            app.warm();
        }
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
