//! 在途请求的登记表，和推给界面的一条流。
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use bytes::Bytes;
use elaina_plugin::operation;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::App;
use crate::forward::scan::class_name;
use crate::secrets::Secrets;
use crate::store::parse::MAX_NAME;
use crate::store::redact::{self, Known};
use crate::types::{AccountView, Origin, Protocol, RequestRecord, RequestState, Transport};

/// 进行中的请求。开始时登记，记账器丢弃时移除。
#[derive(Default)]
pub struct Flights(Mutex<HashMap<u64, Arc<Flight>>>);

pub struct Flight {
    pub id: u64,
    time_ms: i64,
    protocol: Protocol,
    task_query: bool,
    search_api: bool,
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
    pub dirty: AtomicBool,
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
    pub fn start(&self, record: &RequestRecord, start: tokio::time::Instant) -> Arc<Flight> {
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
            search_api: req.operation == operation::ALPHA_SEARCH,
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

    pub fn end(&self, id: u64) {
        lock(&self.0).remove(&id);
    }

    pub fn any(&self) -> bool {
        !lock(&self.0).is_empty()
    }

    pub fn all(&self) -> Vec<Arc<Flight>> {
        lock(&self.0).values().filter(|f| f.visible.load(Acquire)).cloned().collect()
    }
}

impl Flight {
    pub fn named(&self, req: &RequestState, credentials: &hyper::HeaderMap, secrets: &Secrets) {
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
    pub fn upstream(&self, ws: bool, status: u16, transport: Transport) {
        let status = if (200..300).contains(&status) { status } else { 0 };
        let transport = (status != 0).then_some(transport);
        let mut route = lock(&self.route);
        if (route.upstream_ws, route.status, route.transport) != (ws, status, transport) {
            (route.upstream_ws, route.status, route.transport) = (ws, status, transport);
            self.dirty.store(true, Relaxed);
        }
    }

    pub fn first(&self, ms: u32) {
        if self.ttft_ms.compare_exchange(u32::MAX, ms, Relaxed, Relaxed).is_ok() {
            self.dirty.store(true, Relaxed);
        }
    }

    /// 再交一段就往后挪。交完后还可能等上游关流，界面照这个数停表。
    pub fn handed(&self, ms: u32) {
        self.handed_ms.store(ms, Relaxed);
        self.dirty.store(true, Relaxed);
    }

    pub fn received(&self, bytes: usize) {
        self.bytes.fetch_add(bytes as u64, Relaxed);
        self.dirty.store(true, Relaxed);
    }

    pub fn view(&self, app: &App, accounts: &BTreeMap<u32, (u32, AccountView)>) -> Value {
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
            "search_api": self.search_api,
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

pub struct Feed(pub mpsc::Receiver<Bytes>);

impl Feed {
    pub fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        self.0.poll_recv(cx)
    }
}
