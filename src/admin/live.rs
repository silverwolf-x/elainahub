//! `GET /api/live`：把变化推给界面。没有人连着时完全不花时间。
use std::collections::BTreeMap;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use hyper::Response;
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use serde_json::{Value, json};
use tokio::sync::{broadcast::error::RecvError, mpsc};
use tokio::time::MissedTickBehavior;

use super::state;
use crate::App;
use crate::notice::{Banner, frame};
use crate::plugins::Event;
use crate::server::Body;
use crate::types::{AccountView, Check};

/// 有界面连着时，每隔多久比一次内存里的状态。
const TICK: Duration = Duration::from_millis(250);
/// 定时发一条注释，尽早发现断掉的连接，也让中间的代理不掐线。
const PING: Duration = Duration::from_secs(15);
/// 每个 `TICK` 最多推多少条请求。多出来的只报条数，由界面翻页去取。
const BURST: u64 = 64;

pub(crate) struct Feed(mpsc::Receiver<Bytes>);

impl Feed {
    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        self.0.poll_recv(cx)
    }
}

/// `phone` 是请求用的手机口令，电脑上的页面是 None。
pub(super) fn open(app: &App, phone: Option<&str>) -> Response<Body> {
    let hello = frame("hello", &json!({ "revision": app.config().revision }));
    let first = Bytes::from(format!("retry: 5000\n{hello}"));
    let feed = Feed(app.live.subscribe(first, phone, |token| super::phone::knows(app, token)));
    let mut response = Response::new(Body::Live(feed));
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=utf-8"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn push(app: &App, event: &str, mut data: Value) {
    app.secrets.mask_json(&mut data);
    app.live.send(Bytes::from(frame(event, &data)));
}

/// 上次推出去的样子。
struct Seen {
    revision: u64,
    /// 渠道编号和账号。
    accounts: BTreeMap<u32, (u32, AccountView)>,
    banners: Vec<Banner>,
    checks: BTreeMap<u32, Check>,
    /// 最后推过的插件消息。
    event: Option<Event>,
}

impl Seen {
    fn new(app: &App) -> Seen {
        Seen {
            revision: app.config().revision,
            accounts: accounts(app),
            banners: app.notices.list(),
            checks: app.checks().clone(),
            event: app.snapshot().plugins.events().pop(),
        }
    }

    /// 时间 O(账号数 + 插件消息数)，消息至多 200 条。
    fn step(&mut self, app: &App) {
        let revision = app.config().revision;
        let checks = app.checks().clone();
        // 检测进度变了，页面也要重读一次。
        let checked = checks != self.checks;
        if revision != self.revision || checked {
            self.revision = revision;
            self.checks = checks;
            // 检测进度变了版本号不变，要另外说一声，页面才会重读。
            push(app, "config", json!({ "revision": revision, "checks": checked }));
        }
        let accounts = accounts(app);
        for (id, now) in &accounts {
            if self.accounts.get(id) != Some(now) {
                let (channel, account) = now;
                let mut view = json!(account);
                view["channel_id"] = (*channel).into();
                push(app, "account", view);
            }
        }
        self.accounts = accounts;
        let banners = app.notices.list();
        if banners != self.banners {
            push(app, "banners", json!(banners));
            self.banners = banners;
        }
        let mut events = app.snapshot().plugins.events();
        let same = |a: &Event, b: &Event| (a.time_ms, &a.plugin, &a.text) == (b.time_ms, &b.plugin, &b.text);
        let pushed = self.event.as_ref().and_then(|last| events.iter().rposition(|e| same(e, last)));
        for event in &events[pushed.map_or(0, |at| at + 1)..] {
            push(app, "plugin", json!(event));
        }
        self.event = events.pop().or_else(|| self.event.take());
    }
}

/// 每个账号一份。每个 `TICK` 都要取，变了的才转成 JSON。
fn accounts(app: &App) -> BTreeMap<u32, (u32, AccountView)> {
    let config = app.config();
    let views = |channel: u32| app.pool.views(channel).into_iter().map(move |a| (a.id, (channel, a)));
    config.channels.iter().flat_map(|c| views(c.id)).collect()
}

pub(crate) async fn pump(app: Arc<App>) {
    loop {
        app.live.opened().await;
        let mut written = app.store.live();
        let mut seen = Seen::new(&app);
        let mut pinged = Instant::now();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut fresh = 0;
        while app.live.watched() {
            tokio::select! {
                request = written.recv() => match request {
                    Ok(None) => push(&app, "costs", json!({})),
                    Ok(Some(request)) => {
                        fresh += 1;
                        if fresh <= BURST {
                            push(&app, "request", json!(*request));
                        }
                    }
                    Err(RecvError::Lagged(missed)) => fresh += missed,
                    Err(RecvError::Closed) => return,
                },
                _ = tick.tick() => {
                    if fresh > 0 {
                        let mut totals = state::totals(&app);
                        totals["skipped"] = fresh.saturating_sub(BURST).into();
                        push(&app, "totals", totals);
                        fresh = 0;
                    }
                    seen.step(&app);
                    if pinged.elapsed() >= PING {
                        pinged = Instant::now();
                        app.live.send(Bytes::from_static(b": ping\n\n"));
                    }
                }
            }
        }
    }
}
