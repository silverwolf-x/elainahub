//! `GET /api/live`：把变化推给界面。没有人连着时完全不花时间。
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use bytes::Bytes;
use hyper::Response;
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::MissedTickBehavior;

use super::state;
use crate::App;
use crate::config::Channel;
use crate::flights::{Feed, Flight};
use crate::notice::{Banner, frame};
use crate::plugins::Event;
use crate::reply::Body;
use crate::types::{AccountView, Check};

/// 有界面连着时，每隔多久比一次内存里的状态。
const TICK: Duration = Duration::from_millis(250);
/// 定时发一条注释，尽早发现断掉的连接，也让中间的代理不掐线。
const PING: Duration = Duration::from_secs(15);
/// 每个 `TICK` 最多推多少条请求。多出来的只报条数，由界面翻页去取。
const BURST: u64 = 64;

/// `rows` 是要更新的行，`ids` 是此刻全部在途的编号：界面上不在里面的就是结束了。
fn flights(app: &App, rows: &[Arc<Flight>], ids: &[u64], accounts: &BTreeMap<u32, (u32, AccountView)>) -> Value {
    let rows: Vec<Value> = rows.iter().map(|f| f.view(app, accounts)).collect();
    json!({ "rows": rows, "ids": ids })
}

/// `phone` 是请求用的手机口令，电脑上的页面是 None。
pub(super) fn open(app: &App, phone: Option<&str>, ui_digest: Option<&str>) -> Response<Body> {
    let config = app.config();
    let version = env!("ELAINA_VERSION");
    let hello = frame("hello", &json!({
        "revision": config.revision, "language": config.language, "version": version, "ui_digest": ui_digest,
    }));
    // 新打开的页面先拿到全部在途。
    let flying = app.flights.all();
    let ids: Vec<u64> = flying.iter().map(|f| f.id).collect();
    let mut flying = flights(app, &flying, &ids, &accounts(app));
    app.secrets.mask_json(&mut flying);
    let flying = frame("flight", &flying);
    let first = Bytes::from(format!("retry: 5000\n{hello}{flying}"));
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

pub(super) fn plugin_changed(app: &App, id: &str) {
    push(app, "plugin", json!({ "plugin": id }));
}

/// 上次推出去的样子。
struct Seen {
    revision: u64,
    /// 渠道编号和账号。
    accounts: BTreeMap<u32, (u32, AccountView)>,
    banners: Vec<Banner>,
    checks: BTreeMap<u32, Check>,
    /// 各站点的余额是什么时候查的。
    balances: BTreeMap<u32, i64>,
    /// 最后推过的插件消息。
    event: Option<Event>,
    /// 上次推过的在途编号，从小到大。
    flying: Vec<u64>,
}

impl Seen {
    fn new(app: &App) -> Seen {
        Seen {
            revision: app.config().revision,
            accounts: accounts(app),
            banners: app.notices.list(),
            checks: app.checks().clone(),
            balances: balances(app),
            event: app.snapshot().plugins.events().pop(),
            flying: Vec::new(),
        }
    }

    /// 时间 O(账号数 + 站点数 + 插件消息数)，消息至多 200 条。
    fn step(&mut self, app: &App) {
        let config = app.config();
        let revision = config.revision;
        let checks = app.checks().clone();
        // 检测进度变了，页面也要重读一次。
        let checked = checks != self.checks;
        let balances = balances(app);
        let unversioned = checked || balances != self.balances;
        if revision != self.revision || unversioned {
            self.revision = revision;
            self.checks = checks;
            self.balances = balances;
            // 检测进度和站点余额变了版本号不变，要另外说一声，页面才会重读。
            push(app, "config", json!({ "revision": revision, "language": config.language, "checks": unversioned }));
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
        let flying = app.flights.all();
        let mut ids: Vec<u64> = flying.iter().map(|f| f.id).collect();
        ids.sort_unstable();
        let changed: Vec<_> = flying.into_iter().filter(|f| f.dirty.swap(false, Relaxed)).collect();
        if !changed.is_empty() || ids != self.flying {
            push(app, "flight", flights(app, &changed, &ids, &self.accounts));
            self.flying = ids;
        }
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

/// 查过余额的站点和查的时间。时间 O(站点数)。
fn balances(app: &App) -> BTreeMap<u32, i64> {
    app.wallets().iter().filter_map(|(id, wallet)| Some((*id, wallet.balance.as_ref()?.checked_ms))).collect()
}

/// 每个账号一份。每个 `TICK` 都要取，变了的才转成 JSON。
fn accounts(app: &App) -> BTreeMap<u32, (u32, AccountView)> {
    let config = app.config();
    let views = |channel: &Channel| {
        let id = channel.id;
        app.pool.views(channel).into_iter().map(move |a| (a.id, (id, a)))
    };
    config.channels.iter().flat_map(views).collect()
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
