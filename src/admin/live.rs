//! `GET /api/live`：把变化推给界面。没有人连着时完全不花时间。
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use elaina_plugin::operation;
use hyper::Response;
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use serde_json::{Value, json};
use tokio::sync::{broadcast::error::RecvError, mpsc};
use tokio::time::MissedTickBehavior;

use super::state;
use crate::App;
use crate::config::Channel;
use crate::notice::{Banner, frame};
use crate::plugins::Event;
use crate::secrets::Secrets;
use crate::server::Body;
use crate::store::parse::MAX_NAME;
use crate::forward::scan::class_name;
use crate::store::redact::{self, Known};
use crate::types::{AccountView, Check, Origin, Protocol, RequestRecord, RequestState, Transport};

/// 有界面连着时，每隔多久比一次内存里的状态。
const TICK: Duration = Duration::from_millis(250);
/// 定时发一条注释，尽早发现断掉的连接，也让中间的代理不掐线。
const PING: Duration = Duration::from_secs(15);
/// 每个 `TICK` 最多推多少条请求。多出来的只报条数，由界面翻页去取。
const BURST: u64 = 64;

/// 进行中的请求。开始时登记，记账器丢弃时移除。
#[derive(Default)]
pub(crate) struct Flights(Mutex<HashMap<u64, Arc<Flight>>>);

pub(crate) struct Flight {
    pub(crate) id: u64,
    time_ms: i64,
    protocol: Protocol,
    task_query: bool,
    origin: Origin,
    /// 客户端密钥的编号和客户端程序。
    key: Arc<str>,
    client: String,
    start: tokio::time::Instant,
    /// 客户端的请求在选定渠道前没有渠道。
    route: Mutex<Routed>,
    /// `u32::MAX` 表示首字还没到。
    ttft_ms: AtomicU32,
    /// 最后一段响应交出的时间，记录里的总用时就是它。`u32::MAX` 表示还没交。
    handed_ms: AtomicU32,
    bytes: AtomicU64,
    visible: AtomicBool,
    /// 上次推送之后变过。
    dirty: AtomicBool,
}

struct Routed {
    model: String,
    stream: bool,
    class: &'static str,
    effort: Option<String>,
    tier: Option<String>,
    session: Option<u64>,
    upstream: Option<Protocol>,
    channel: u32,
    account: u32,
    attempts: u32,
    /// 下面几项是最后一次尝试的，写法同 `RequestView`。新的尝试开始时清掉。
    upstream_model: String,
    upstream_ws: bool,
    effort_sent: Option<String>,
    status: u16,
    transport: Option<Transport>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Flights {
    /// 网关自己发的请求开记录时就带着那次尝试，直接显示渠道。
    pub(crate) fn start(&self, record: &RequestRecord, start: tokio::time::Instant) -> Arc<Flight> {
        let req = &record.req;
        let tried = record.tries.last();
        let route = Routed {
            model: req.model.clone(),
            stream: req.stream,
            class: class_name(req.class),
            effort: None,
            tier: None,
            session: None,
            upstream: tried.map(|t| t.protocol),
            channel: tried.map_or(0, |t| t.channel_id),
            account: tried.map_or(0, |t| t.account_id),
            attempts: u32::from(tried.is_some()),
            upstream_model: tried.map(|t| t.model_sent.clone()).unwrap_or_default(),
            upstream_ws: false,
            effort_sent: None,
            status: 0,
            transport: None,
        };
        let id = req.id;
        let flight = Arc::new(Flight {
            id,
            time_ms: record.time_ms,
            protocol: req.protocol,
            task_query: req.operation == operation::TASK_QUERY,
            origin: record.origin.clone(),
            key: req.client.clone(),
            client: crate::store::parse::program(&req.headers),
            start,
            route: Mutex::new(route),
            ttft_ms: AtomicU32::new(u32::MAX),
            handed_ms: AtomicU32::new(u32::MAX),
            bytes: AtomicU64::new(0),
            visible: AtomicBool::new(tried.is_some()),
            dirty: AtomicBool::new(true),
        });
        lock(&self.0).insert(id, flight.clone());
        flight
    }

    pub(crate) fn end(&self, id: u64) {
        lock(&self.0).remove(&id);
    }

    pub(crate) fn any(&self) -> bool {
        !lock(&self.0).is_empty()
    }

    fn all(&self) -> Vec<Arc<Flight>> {
        lock(&self.0).values().filter(|f| f.visible.load(Acquire)).cloned().collect()
    }
}

impl Flight {
    pub(crate) fn named(&self, req: &RequestState, credentials: &hyper::HeaderMap, secrets: &Secrets) {
        let (mut effort, mut tier) = (None, None);
        if req.complete {
            if req.facts.effort.is_some() || req.facts.tier.is_some() {
                let known = Known::new(secrets, [&req.headers, credentials]);
                let clean = |value: &str| redact::text(value.to_owned(), &known, MAX_NAME);
                effort = req.facts.effort.as_deref().map(clean);
                tier = req.facts.tier.as_deref().map(clean);
            }
            // 正文读完了还没有，就是客户端没写：和记录里一样给空串。
            effort.get_or_insert_default();
            tier.get_or_insert_default();
        }
        let session = (req.complete && req.facts.session_known).then_some(req.facts.session);
        let mut route = lock(&self.route);
        route.model.clone_from(&req.model);
        route.stream = req.stream;
        route.class = class_name(req.class);
        route.effort = effort;
        route.tier = tier;
        route.session = session;
        drop(route);
        self.dirty.store(true, Relaxed);
        self.visible.store(true, Release);
    }

    /// 选定了渠道和账号，每次尝试一次。
    pub(crate) fn routed(&self, req: &RequestState, sent: &str, upstream: Protocol, channel: u32, account: u32) {
        let (model, stream) = (&req.model, req.stream);
        let mut route = lock(&self.route);
        model.clone_into(&mut route.model);
        sent.clone_into(&mut route.upstream_model);
        route.upstream_ws = false;
        route.effort_sent = None;
        route.status = 0;
        route.transport = None;
        route.stream = stream;
        route.upstream = Some(upstream);
        route.channel = channel;
        route.account = account;
        route.attempts += 1;
        drop(route);
        self.dirty.store(true, Relaxed);
    }

    /// 这次尝试要发出去了。`changed` 是网关改过的强度，没改过的是 None，沿用客户端写的。
    pub(crate) fn sending(&self, changed: Option<Option<&str>>, req: &RequestState, credentials: &hyper::HeaderMap, secrets: &Secrets) {
        let changed = changed.map(|effort| {
            effort.map(|value| redact::text(value.to_owned(), &Known::new(secrets, [&req.headers, credentials]), MAX_NAME))
        });
        let mut route = lock(&self.route);
        let effort = match changed {
            Some(effort) => effort.or_else(|| req.complete.then(String::new)),
            None => route.effort.clone(),
        };
        if route.effort_sent != effort {
            route.effort_sent = effort;
            self.dirty.store(true, Relaxed);
        }
    }

    /// 上游这次尝试走到哪了。状态码只给成功的：失败的那次可能还要换账号，不是这个请求的结果。
    pub(crate) fn upstream(&self, ws: bool, status: u16, transport: Transport) {
        let status = if (200..300).contains(&status) { status } else { 0 };
        let transport = (status != 0).then_some(transport);
        let mut route = lock(&self.route);
        if (route.upstream_ws, route.status, route.transport) != (ws, status, transport) {
            (route.upstream_ws, route.status, route.transport) = (ws, status, transport);
            self.dirty.store(true, Relaxed);
        }
    }

    pub(crate) fn first(&self, ms: u32) {
        if self.ttft_ms.compare_exchange(u32::MAX, ms, Relaxed, Relaxed).is_ok() {
            self.dirty.store(true, Relaxed);
        }
    }

    /// 再交一段就往后挪。交完后还可能等上游关流，界面照这个数停表。
    pub(crate) fn handed(&self, ms: u32) {
        self.handed_ms.store(ms, Relaxed);
        self.dirty.store(true, Relaxed);
    }

    pub(crate) fn received(&self, bytes: usize) {
        self.bytes.fetch_add(bytes as u64, Relaxed);
        self.dirty.store(true, Relaxed);
    }

    fn view(&self, app: &App, accounts: &BTreeMap<u32, (u32, AccountView)>) -> Value {
        let route = lock(&self.route);
        let config = app.config();
        let channel = config.channels.iter().find(|c| c.id == route.channel);
        let ttft = self.ttft_ms.load(Relaxed);
        let handed = self.handed_ms.load(Relaxed);
        // 按模型筛选时还认这几个名字：和 `query::same_model` 一样，发出去或要的名字归到官方名也算。
        let snapshot = app.snapshot();
        let official = |name: &str| snapshot.routes.index.official(name).map(|name| name.to_string());
        let names: Vec<String> = [&route.model, &route.upstream_model].into_iter().filter_map(|name| official(name)).collect();
        json!({
            "id": self.id,
            "time_ms": self.time_ms,
            "protocol": self.protocol,
            "task_query": self.task_query,
            "origin": self.origin.name(),
            "plugin": self.origin.plugin(),
            "key": &*self.key,
            "client": self.client,
            "upstream_protocol": route.upstream,
            "model": route.model,
            "model_names": names,
            "upstream_model": route.upstream_model,
            "upstream_ws": route.upstream_ws,
            "status": route.status,
            "transport": route.transport,
            "class": route.class,
            "effort_sent": route.effort_sent,
            "stream": route.stream,
            "effort": route.effort,
            "tier": route.tier,
            "session": route.session.map(|id| format!("{id:016x}")),
            "channel_id": route.channel,
            "channel": channel.map_or("", |c| c.name.as_str()),
            "account_id": route.account,
            "account": accounts.get(&route.account).map_or("", |(_, a)| a.label.as_str()),
            "attempts": route.attempts,
            "ttft_ms": (ttft != u32::MAX).then_some(ttft),
            "duration_ms": crate::forward::relay::millis(self.start),
            "handed_ms": (handed != u32::MAX).then_some(handed),
            "bytes": self.bytes.load(Relaxed),
        })
    }
}

/// `rows` 是要更新的行，`ids` 是此刻全部在途的编号：界面上不在里面的就是结束了。
fn flights(app: &App, rows: &[Arc<Flight>], ids: &[u64], accounts: &BTreeMap<u32, (u32, AccountView)>) -> Value {
    let rows: Vec<Value> = rows.iter().map(|f| f.view(app, accounts)).collect();
    json!({ "rows": rows, "ids": ids })
}

pub(crate) struct Feed(mpsc::Receiver<Bytes>);

impl Feed {
    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        self.0.poll_recv(cx)
    }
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
