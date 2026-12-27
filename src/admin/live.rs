//! `GET /api/live`：把变化推给界面。没有人连着时完全不花时间。
use std::collections::BTreeMap;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use hyper::Response;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::state;
use crate::App;
use crate::notice::{Banner, frame};
use crate::server::Body;

/// 有界面连着时，每隔多久比一次内存里的状态。
const TICK: Duration = Duration::from_millis(250);
/// 定时发一条注释，尽早发现断掉的连接，也让中间的代理不掐线。
const PING: Duration = Duration::from_secs(15);
/// 一次最多推多少条请求。更多的由界面翻页去取。
const BURST: usize = 64;

pub(crate) struct Feed(mpsc::Receiver<Bytes>);

impl Feed {
    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        self.0.poll_recv(cx)
    }
}

pub(super) fn open(app: &App) -> Response<Body> {
    let hello = frame("hello", &json!({ "revision": app.config().revision }));
    let feed = Feed(app.live.subscribe(Bytes::from(format!("retry: 5000\n{hello}"))));
    let mut response = Response::new(Body::Live(feed));
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=utf-8"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// 上次推出去的样子。
struct Seen {
    revision: u64,
    request: u64,
    accounts: BTreeMap<u32, Value>,
    banners: Vec<Banner>,
}

impl Seen {
    fn new(app: &App) -> Seen {
        Seen {
            revision: app.config().revision,
            request: app.store.recent(1, None).first().map_or(0, |r| r.id),
            accounts: accounts(app),
            banners: app.notices.list(),
        }
    }

    /// 时间 O(账号数)，外加新请求数。
    fn step(&mut self, app: &App) {
        let send = |event: &str, mut data: Value| {
            app.secrets.mask_json(&mut data);
            app.live.send(Bytes::from(frame(event, &data)));
        };
        let revision = app.config().revision;
        if revision != self.revision {
            self.revision = revision;
            send("config", json!({ "revision": revision }));
        }
        if app.store.recent(1, None).first().is_some_and(|r| r.id > self.request) {
            let mut fresh = app.store.recent(BURST, None);
            fresh.retain(|r| r.id > self.request);
            for request in fresh.into_iter().rev() {
                self.request = request.id;
                send("request", json!(request));
            }
            send("totals", state::totals(app));
        }
        let accounts = accounts(app);
        for (id, view) in &accounts {
            if self.accounts.get(id) != Some(view) {
                send("account", view.clone());
            }
        }
        self.accounts = accounts;
        let banners = app.notices.list();
        if banners != self.banners {
            send("banners", json!(banners));
            self.banners = banners;
        }
    }
}

/// 每个账号一份，带上渠道编号。
fn accounts(app: &App) -> BTreeMap<u32, Value> {
    let config = app.config();
    let mut all = BTreeMap::new();
    for channel in &config.channels {
        for account in app.pool.views(channel.id) {
            let id = account.id;
            let mut view = json!(account);
            view["channel_id"] = channel.id.into();
            all.insert(id, view);
        }
    }
    all
}

pub(crate) async fn pump(app: Arc<App>) {
    loop {
        app.live.opened().await;
        let mut seen = Seen::new(&app);
        let mut pinged = Instant::now();
        while app.live.watched() {
            tokio::time::sleep(TICK).await;
            seen.step(&app);
            if pinged.elapsed() >= PING {
                pinged = Instant::now();
                app.live.send(Bytes::from_static(b": ping\n\n"));
            }
        }
    }
}
