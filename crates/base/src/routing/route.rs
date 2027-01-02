//! 模型到候选的表，以及每次尝试选谁。规则见 docs/plans/06-scheduling.md 和 13-models.md。
//! 查表 O(1)，通配 O(通配数)。选一次 O(候选数)，没有人被跳过时不分配。
//! 会话上次用的账号（`Sticky`）还能用就先用它，不管在第几个渠道；额度快用完的靠后。
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;
use tokio::time::Instant;

use elaina_plugin::{Candidate, agent, operation};
use hyper::StatusCode;
use crate::accounts::queue::Ticket;

use crate::accounts::{Account, Block, Gate, InFlight, Job, Pool, Unfit, op_of};
use crate::channels::cloud::{Cloud, cloudflare_response_model};
use crate::channels::names::{Names, is_marked};
use crate::config::{Channel, Config, ModelConfig};
use crate::forward::references::Owner;
use crate::plugins::{Advice, Plugins};
use crate::routing::sticky::Sticky;
use crate::said::Said;
use crate::types::{AccountKind, Availability, Next, Protocol, RequestState, Strategy};
use crate::{accounts::oauth, channels::discover, now_ms, routing::rules};

#[derive(Default)]
pub struct Tried {
    excluded: Vec<u64>,
    /// 等一会儿还能再试的。
    again: Vec<u64>,
}

impl Tried {
    fn contains(&self, slot: u32) -> bool {
        let index = slot as usize / 64;
        let word = self.excluded.get(index).copied().unwrap_or_default()
            | self.again.get(index).copied().unwrap_or_default();
        word & (1 << (slot % 64)) != 0
    }

    fn is_empty(&self) -> bool {
        self.excluded.is_empty() && self.again.is_empty()
    }

    pub fn insert(&mut self, slot: u32, again: bool) {
        let bits = if again { &mut self.again } else { &mut self.excluded };
        let index = slot as usize / 64;
        if index >= bits.len() {
            bits.resize(index + 1, 0);
        }
        bits[index] |= 1 << (slot % 64);
    }

    fn can_restart(&self) -> bool {
        !self.again.is_empty()
    }

    /// 新一轮只重新纳入还能再试的候选，保留其余排除决定。
    pub fn restart(&mut self) -> bool {
        let restart = self.can_restart();
        self.again.clear();
        restart
    }
}
/// 跳过的原因里唯一能靠启用插件解决的。
pub const CLOSED: &str = "attempt.converter_off";
const LOGIN_MODEL: &str = "attempt.login_model";
/// 只剩等限流到点时，一个请求最多等这么久。
const COOL_WAIT: Duration = Duration::from_secs(60);
/// 只剩出故障的地址时，一个请求最多陪着重试这么久。客户端一般 10 分钟才放弃。
pub const PATIENCE: Duration = Duration::from_secs(300);
/// Claude Code 只显示名字里有 claude 的模型，列表里给别的模型加上这个前缀。
const VIA: &str = "claude-via-";
/// 每选一次加一，记在选中的账号上。数字最小的就是最久没轮到的，0 是还没有用过。
static TURN: AtomicU64 = AtomicU64::new(1);

/// 一个账号在渠道里的位置。
struct Seat {
    account: Arc<Account>,
    /// 发往上游的协议。
    protocol: Protocol,
    prefix: Arc<str>,
    gate: Arc<Gate>,
    priority: u16,
}

/// 路由里的一个渠道，和它在上游的模型名。
struct Lane {
    channel: Arc<Channel>,
    /// 上游模型名与客户端请求的不同时才有值。
    rename: Option<Arc<str>>,
    /// 渠道自己说有这个模型。
    listed: bool,
    /// 这个渠道用名字后缀分强度时，每个强度对应的上游模型名。
    variants: Variants,
    /// 第一个账号在这条路由里的编号，后面的依次加一。同一个账号换了上游模型就是另一个候选。
    first: u32,
    /// 不为空。这个渠道的所有路由共用一份。
    seats: Arc<[Seat]>,
}

/// 强度和带这个后缀的上游模型名。
type Variants = Arc<[(&'static str, Arc<str>)]>;

/// 选中的候选。`guard` 在响应结束时归还在途计数。
pub struct Pick {
    pub account: Arc<Account>,
    pub channel: Arc<Channel>,
    /// 完整前缀，拼上请求路径就是上游地址。
    pub prefix: Arc<str>,
    /// 交给 `Pool::punish` 和 `Pool::succeed`。
    pub gate: Arc<Gate>,
    /// 放进 `tried` 的编号。
    pub slot: u32,
    pub rename: Option<Arc<str>>,
    /// 发往上游的协议。
    pub protocol: Protocol,
    /// 为什么选它，见 `Try::why`。
    pub why: &'static str,
    pub guard: InFlight,
}

pub enum PickError {
    LoginModel,
    Unavailable(i64),
}

#[derive(Default)]
pub struct Queue {
    reserved: u32,
    ticket: Option<Ticket>,
    /// 从什么时候开始只剩等恢复。
    since: Option<Instant>,
}

impl Queue {
    pub fn with_reserved(reserved: u32) -> Self {
        Self { reserved, ..Self::default() }
    }

    pub fn finish(&mut self) {
        self.ticket = None;
        self.since = None;
    }
}

pub struct Route {
    /// 客户端说的协议。
    from: Protocol,
    /// 按先后，前面的用不了才用后面的。
    lanes: Vec<Lane>,
    sticky: Arc<Sticky>,
    /// 会话多少秒没有请求就不再固定账号，0 是不固定。
    keep: u32,
    /// 额度用到千分之几就靠后，`u16::MAX` 是不管。
    nearly: u16,
}

/// 选的过程里要用的缓冲，每个线程一份。
#[derive(Default)]
struct Scratch {
    /// 一个渠道里可用的是第几个账号。
    spots: Vec<usize>,
    seen: Vec<Candidate>,
}

thread_local! {
    static SCRATCH: Cell<Scratch> = const { Cell::new(Scratch { spots: Vec::new(), seen: Vec::new() }) };
}

/// 为什么跳过一个候选。
enum Skip {
    /// 这个请求永远用不了它，和原因的编号。
    Never(&'static str),
    Gate(Block),
    Account(Unfit),
}

impl Skip {
    /// 最早什么时候值得再试。
    fn until_ms(&self) -> Option<i64> {
        match self {
            Skip::Never(_) | Skip::Account(Unfit::Stopped) => None,
            Skip::Gate(b) | Skip::Account(Unfit::Cooling(b)) => Some(b.until_ms),
            Skip::Account(Unfit::Token(until) | Unfit::Busy(until) | Unfit::Minute(until)) => Some(*until),
        }
    }

    /// 会自己好的故障，值得一直陪着。限流和额度不是。
    fn passing(&self) -> bool {
        match self {
            Skip::Gate(b) => !b.required(),
            Skip::Account(Unfit::Token(_)) => true,
            _ => false,
        }
    }

    fn say(&self, now_ms: i64) -> Said {
        let cooling = |key, b: &Block| {
            let left = (b.until_ms - now_ms + 999) / 1000;
            Said::new(key).with("why", rules::describe(b.rule)).with("seconds", left)
        };
        match self {
            Skip::Never(why) => Said::new(*why),
            Skip::Gate(b) => cooling("attempt.address_cooling", b),
            Skip::Account(Unfit::Cooling(b)) => cooling("attempt.cooling", b),
            Skip::Account(Unfit::Stopped) => Said::new("attempt.stopped"),
            Skip::Account(Unfit::Token(_)) => Said::new("attempt.token_expired"),
            Skip::Account(Unfit::Busy(_)) => Said::new("attempt.busy"),
            Skip::Account(Unfit::Minute(_)) => Said::new("attempt.minute_full"),
        }
    }
}

fn official_preset(from: Protocol) -> Option<&'static discover::Preset> {
    discover::preset(if from == Protocol::Responses { "codex" } else { "anthropic" })
}

/// 官方有这个模型。渠道没写模型列表时，靠它不把别家的模型发给登录账号。
fn official_model(from: Protocol, model: &str) -> bool {
    official_preset(from).is_some_and(|p| p.login_models.iter().any(|start| model.starts_with(start.as_str())))
}

/// 官方 Codex 账号自己有搜索接口，原样发，不用转换。别的单次接口没有。
fn codex_search(req: &RequestState, seat: &Seat) -> bool {
    req.operation == operation::ALPHA_SEARCH && seat.account.kind == AccountKind::Codex
}

fn request_block(
    req: &RequestState, lane: &Lane, seat: &Seat, model: &str, native_from: Option<Protocol>, has_unbound_reference: bool,
) -> Option<&'static str> {
    if native_from.is_some_and(|from| seat.protocol != from || seat.account.kind != AccountKind::ApiKey)
        && !codex_search(req, seat)
    {
        return Some("attempt.not_convertible");
    }
    let session = native_from.is_some() && crate::forward::native::is_native(&req.path);
    if (session || seat.protocol != Protocol::Chat) && let Some(cloud) = Cloud::of(&lane.channel.preset) {
        if session {
            return Some("attempt.cloud_native_operation");
        }
        if has_unbound_reference {
            return Some("attempt.cloud_reference");
        }
        let generate = match seat.protocol {
            Protocol::Responses => req.path == "/responses",
            Protocol::Messages => req.path == "/messages",
            Protocol::Gemini => req.path.starts_with("/models/")
                && (req.path.ends_with(":generateContent") || req.path.ends_with(":streamGenerateContent"))
                && !matches!(model, "" | "." | "..")
                && model.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-')),
            Protocol::Chat => false,
        };
        if !generate {
            return Some("attempt.cloud_native_operation");
        }
        if cloud == Cloud::Cloudflare && (req.stream || !cloudflare_response_model(model)) {
            return Some("attempt.cloudflare_responses");
        }
    }
    if seat.account.kind == AccountKind::ClientLogin && req.login == 0 {
        return Some("attempt.login_missing");
    }
    (seat.account.kind != AccountKind::ApiKey && !lane.listed && !official_model(seat.protocol, model))
        .then_some(LOGIN_MODEL)
}

impl Lane {
    fn reserved(&self, seat: &Seat, slots: u32) -> u32 {
        if slots != 0 && seat.protocol == Protocol::Responses
            && (seat.account.kind == AccountKind::Codex || crate::forward::outgoing::provider_id(&self.channel) == "codex")
        { slots } else { 0 }
    }

    /// 发给上游的名字：客户端要的强度有带后缀的写法就用它，否则是 `rename`。
    fn upstream(&self, req: &RequestState) -> Option<&Arc<str>> {
        let wanted = req.facts.effort.as_deref();
        let variant = wanted.and_then(|want| self.variants.iter().find(|(e, _)| e.eq_ignore_ascii_case(want)));
        variant.map(|(_, name)| name).or(self.rename.as_ref())
    }

    fn slot(&self, at: usize) -> u32 {
        self.first + at as u32
    }

    /// 给插件看的样子。
    fn candidate(&self, at: usize, now_ms: i64) -> Candidate {
        let account = &self.seats[at].account;
        let (used_permille, reset_at_ms) = account.used(now_ms);
        Candidate {
            channel: self.channel.id,
            account: account.id,
            used_permille,
            inflight: account.inflight(),
            reset_at_ms,
        }
    }

    /// 占一个位子。刚好被占满时没有。
    fn take<C>(&self, at: usize, ask: &Ask<'_, C>, why: &'static str) -> Option<Pick> {
        let (seat, req) = (&self.seats[at], ask.req);
        let guard = InFlight::take(&seat.account, ask.ticket, self.reserved(seat, ask.reserved))?;
        let model = self.upstream(req).map_or(req.model.as_str(), |name| name);
        let job = Job { model, op: op_of(req, seat.protocol), login: req.login };
        if !seat.gate.enter(&job, ask.now_ms) {
            return None;
        }
        Some(Pick {
            account: seat.account.clone(),
            channel: self.channel.clone(),
            prefix: seat.prefix.clone(),
            gate: seat.gate.clone(),
            slot: self.slot(at),
            rename: self.upstream(req).cloned(),
            protocol: if codex_search(req, seat) { req.protocol } else { seat.protocol },
            why,
            guard,
        })
    }

    /// 从 `spots` 里选一个。客户端自带登录的先用，再看账号的优先级，同级的按渠道的策略挑，还一样就用最久没轮到的。
    fn choose(&self, spots: &[usize], now_ms: i64) -> Option<(usize, &'static str)> {
        let dice = RandomState::new();
        let score = |seat: &Seat| -> u64 {
            match self.channel.strategy {
                Strategy::RoundRobin => 0,
                Strategy::Random => dice.hash_one(seat.account.id),
                Strategy::MostLeft => match seat.account.used(now_ms).0 {
                    u16::MAX => 500,
                    used => u64::from(used),
                },
                Strategy::LeastBusy => u64::from(seat.account.inflight()),
            }
        };
        let rank = |seat: &Seat| (seat.account.kind != AccountKind::ClientLogin, seat.priority);
        let seats = || spots.iter().map(move |at| (*at, &self.seats[*at]));
        let (at, best) = seats().min_by_key(|(_, seat)| (rank(seat), score(seat), seat.account.turn.load(Relaxed)))?;
        best.account.turn.store(TURN.fetch_add(1, Relaxed), Relaxed);
        let alone = spots.len() > 1 && seats().filter(|(_, seat)| rank(seat) == rank(best)).count() == 1;
        let why = match self.channel.strategy {
            _ if best.account.kind == AccountKind::ClientLogin => "attempt.login",
            _ if alone => "attempt.priority",
            Strategy::RoundRobin => "attempt.round_robin",
            Strategy::Random => "attempt.random",
            Strategy::MostLeft => "attempt.most_left",
            Strategy::LeastBusy => "attempt.least_busy",
        };
        Some((at, why))
    }
}

fn native_api(req: &RequestState) -> bool {
    crate::forward::native::is_native(&req.path)
        || req.protocol == Protocol::Chat && crate::forward::native::Api::of(&req.path).is_some()
}

/// 一次选择的条件。
struct Ask<'a, C> {
    req: &'a RequestState,
    native_api: bool,
    tried: &'a Tried,
    owner: Option<&'a Owner>,
    /// 给出搜索结果编号的账号，能用就先用它。
    cited: Option<u32>,
    ticket: u64,
    reserved: u32,
    now_ms: i64,
    /// 能不能把请求转成这个协议。
    converts: C,
}

impl Route {
    /// `wanted` 是按先后排的渠道、上游的模型名（空串表示照原样）和渠道是不是自己列出了它。`asked` 是客户端会用的名字。
    fn new<'s>(
        config: &Config,
        pool: &Pool,
        from: Protocol,
        asked: &str,
        wanted: impl Iterator<Item = (&'s Offer<'s>, &'s str, bool)>,
    ) -> Route {
        let mut lanes: Vec<Lane> = Vec::new();
        for ((source, seats), to, listed) in wanted {
            let rename: Option<Arc<str>> = (!to.is_empty() && to != asked).then(|| to.into());
            let twice = |lane: &Lane| lane.channel.id == source.channel.id && lane.rename == rename;
            if seats.is_empty() || lanes.iter().any(twice) {
                continue;
            }
            let first = lanes.last().map_or(0, |lane| lane.slot(lane.seats.len()));
            let variants = Variants::default();
            lanes.push(Lane { channel: source.channel.clone(), rename, listed, variants, first, seats: seats.clone() });
        }
        let nearly = if config.quota_percent == 0 { u16::MAX } else { config.quota_percent * 10 };
        let keep = config.sticky_minutes * 60;
        Route { from, lanes, sticky: pool.sticky().clone(), keep, nearly }
    }

    pub fn is_empty(&self) -> bool {
        self.lanes.is_empty()
    }

    fn mixed(&self) -> bool {
        self.lanes.iter().flat_map(|lane| lane.seats.iter()).any(|seat| seat.protocol != self.from)
    }

    pub fn sole_reference_owner(&self, req: &RequestState) -> Option<Owner> {
        let native_from = native_api(req).then_some(self.from);
        let mut sole: Option<&Seat> = None;
        for lane in &self.lanes {
            let model = lane.upstream(req).map_or(req.model.as_str(), |name| name);
            for seat in &*lane.seats {
                if seat.protocol != self.from || seat.account.is_stopped()
                    || request_block(req, lane, seat, model, native_from, true).is_some()
                {
                    continue;
                }
                if sole.is_some_and(|other| !Arc::ptr_eq(&other.account, &seat.account)) {
                    return None;
                }
                sole = sole.or(Some(seat));
            }
        }
        sole.map(|seat| Owner::route(&seat.account, &seat.prefix, seat.protocol, req.login))
    }

    /// 只在选不到时登记。仅队首为 RPM 定时，其余等待交接或状态变化。
    pub async fn pick(
        &self,
        req: &RequestState,
        tried: &Tried,
        owner: Option<&Owner>,
        cited: Option<u32>,
        plugins: &Plugins,
        skipped: &mut Vec<(u32, Said)>,
        left: Option<Duration>,
        queue: &mut Queue,
        named: impl FnOnce(&RequestState),
    ) -> Result<Pick, PickError> {
        let Queue { ticket, since, reserved } = queue;
        let end = left.map(|d| Instant::now() + d);
        let native_api = native_api(req);
        let mut named = Some(named);
        loop {
            let now = now_ms();
            let ask = Ask {
                req, native_api, tried, owner, cited, now_ms: now, reserved: *reserved, ticket: ticket.as_ref().map_or(0, |t| t.id),
                converts: |to| plugins.converter(self.from, to).is_some(),
            };
            let mut scratch = SCRATCH.take();
            let result = self.choose(&ask, skipped, &mut scratch, |seen| plugins.pick(req, seen));
            SCRATCH.set(scratch);
            if matches!(result, Err(PickError::LoginModel)) {
                return result;
            }
            if let Some(named) = named.take() {
                named(req);
            }
            let until = match result {
                Err(PickError::Unavailable(until)) if until != 0 => until,
                done => return done,
            };
            // 先登记再看一遍，两步之间恢复的不会错过。走到这里至少有一个候选。
            let mut recovery = std::pin::pin!(self.lanes[0].seats[0].account.recovery());
            recovery.as_mut().enable();
            let mut wanted = HashMap::new();
            let mut minute = None;
            let (mut cool, mut trouble) = (None, None);
            let mut retry = false;
            for lane in &self.lanes {
                for (at, seat) in lane.seats.iter().enumerate() {
                    if tried.contains(lane.slot(at)) { continue }
                    match self.skip(&ask, lane, seat, true) {
                        Some(Skip::Account(reason @ (Unfit::Busy(_) | Unfit::Minute(_)))) => {
                            if let Unfit::Minute(end) = reason {
                                minute = Some(end.min(minute.unwrap_or(end)));
                            }
                            let dedicated = lane.reserved(seat, ask.reserved) != 0;
                            wanted.insert(seat.account.queue_key(dedicated), (seat.account.clone(), seat.gate.clone(), dedicated));
                        }
                        Some(skip) => if let Some(end) = skip.until_ms() {
                            let first = if skip.passing() { &mut trouble } else { &mut cool };
                            *first = Some(end.min(first.unwrap_or(end)));
                        },
                        None => retry = true,
                    }
                }
            }
            let queued = !wanted.is_empty();
            let t = ticket.get_or_insert_with(Ticket::new);
            if t.sync(wanted) { continue }
            if retry {
                tokio::task::yield_now().await;
                continue;
            }
            let delay = |end: i64| Duration::from_millis((end - now).max(1) as u64);
            let start = Instant::now();
            let since = if queued { start } else { *since.get_or_insert(start) };
            let soon = [(cool, COOL_WAIT), (trouble, PATIENCE)].into_iter().filter_map(|(at, most)| {
                let wait = delay(at?);
                let fits = start + wait <= since + most && end.is_none_or(|end| start + wait <= end);
                (queued || fits).then_some(wait)
            }).min();
            // 还有能再轮一遍的就先回去轮，不单等剩下这几个。
            if !queued && (soon.is_none() || tried.can_restart()) {
                return Err(PickError::Unavailable(cool.into_iter().chain(trouble).min().unwrap_or(until)));
            }
            let timer = minute.map(delay).into_iter().chain(soon).min();
            tokio::select! {
                () = t.wake.notified() => {}
                () = recovery => {}
                () = tokio::time::sleep(timer.unwrap_or_default()), if timer.is_some() => {}
            }
        }
    }

    fn only_login_model(&self, req: &RequestState, skipped: &[(u32, Said)], now: i64) -> bool {
        let Some(last) = self.lanes.last() else { return false };
        if skipped.is_empty() || skipped.len() != last.slot(last.seats.len()) as usize {
            return false;
        }
        let login_model = Said::new(LOGIN_MODEL);
        skipped.iter().all(|(_, why)| *why == login_model) && self.lanes.iter().all(|lane| {
            let model = lane.upstream(req).map_or(req.model.as_str(), |name| name);
            lane.seats.iter().all(|seat| {
                let job = Job { model, op: op_of(req, seat.protocol), login: req.login };
                seat.gate.blocked(&job, now, false).is_none()
                    && !matches!(seat.account.unfit(&job, now), Some(Unfit::Stopped | Unfit::Cooling(_)))
            })
        })
    }

    /// 按判定表的下一步，把同一个地址（`Next::Route` 时还要同一个模型）的候选都算作试过。
    pub fn exclude(&self, slot: u32, next: Next, tried: &mut Tried, again: bool) {
        tried.insert(slot, again);
        let whole = match next {
            Next::Endpoint => true,
            Next::Route => false,
            _ => return,
        };
        let Some((lane, gate)) = self.at(slot) else { return };
        for other in self.lanes.iter().filter(|other| whole || other.rename == lane.rename) {
            for (at, seat) in other.seats.iter().enumerate() {
                if Arc::ptr_eq(&seat.gate, gate) {
                    tried.insert(other.slot(at), again);
                }
            }
        }
    }

    fn at(&self, slot: u32) -> Option<(&Lane, &Arc<Gate>)> {
        self.lanes.iter().find_map(|lane| Some((lane, &lane.seats.get(slot.checked_sub(lane.first)? as usize)?.gate)))
    }

    /// `slot` 超时后，还有没有现在能用、没试过的候选。同一地址的同一模型会一起排除，不算。O(候选数)。
    pub fn another(&self, req: &RequestState, slot: u32, tried: &Tried, plugins: &Plugins) -> bool {
        let Some((current, gate)) = self.at(slot) else { return false };
        let ask = Ask {
            req, native_api: native_api(req), tried, owner: None, cited: None, ticket: 0, reserved: 0, now_ms: now_ms(),
            converts: |to| plugins.converter(self.from, to).is_some(),
        };
        self.lanes.iter().any(|lane| lane.seats.iter().enumerate().any(|(at, seat)| {
            !tried.contains(lane.slot(at))
                && !(Arc::ptr_eq(&seat.gate, gate) && lane.rename == current.rename)
                && self.skip(&ask, lane, seat, false).is_none()
        }))
    }

    /// 现在能不能用它。`guess` 时越过 R31 以外的推算冷却，出故障的地址还要轮到试探。
    fn skip<C: Fn(Protocol) -> bool>(&self, ask: &Ask<'_, C>, lane: &Lane, seat: &Seat, guess: bool) -> Option<Skip> {
        let (req, now_ms) = (ask.req, ask.now_ms);
        if ask.owner.is_some_and(|owner| !owner.matches(&seat.account, &seat.prefix, seat.protocol, req.login)) {
            return Some(Skip::Never("attempt.reference_account"));
        }
        let model = lane.upstream(req).map_or(req.model.as_str(), |name| name);
        let job = Job { model, op: op_of(req, seat.protocol), login: req.login };
        if let Some(reason) = request_block(req, lane, seat, model, ask.native_api.then_some(self.from), false) {
            return Some(Skip::Never(reason));
        }
        if seat.protocol != self.from && !codex_search(req, seat) {
            let compact_summary = req.protocol == Protocol::Responses
                && req.operation == operation::COMPACT
                && seat.protocol != Protocol::Responses;
            if req.operation != operation::GENERATE && !compact_summary {
                return Some(Skip::Never("attempt.not_convertible"));
            }
            if !(ask.converts)(seat.protocol) {
                return Some(Skip::Never(CLOSED));
            }
        }
        if let Some(block) = seat.gate.blocked(&job, now_ms, guess) {
            return Some(Skip::Gate(block));
        }
        match seat.account.unfit(&job, now_ms) {
            Some(Unfit::Cooling(block)) if guess && !block.required() => {}
            Some(unfit) => return Some(Skip::Account(unfit)),
            None => {}
        }
        seat.account.full(ask.ticket, now_ms, lane.reserved(seat, ask.reserved)).map(Skip::Account)
    }

    /// 按选路轮次找可用渠道，只有整轮没有正常账号时才会使用暂停账号。
    fn still_used(&self, req: &RequestState, plugins: &Plugins, avoid: &HashSet<u32>, now_ms: i64, used: &mut BTreeSet<u32>) {
        let ask = Ask {
            req, native_api: native_api(req), tried: &Tried::default(), owner: None, cited: None, ticket: 0, reserved: 0, now_ms,
            converts: |to| plugins.converter(self.from, to).is_some(),
        };
        let mut first = Vec::new();
        for guess in [false, true] {
            for lane in &self.lanes {
                let mut native = false;
                for (at, seat) in lane.seats.iter().enumerate() {
                    if self.skip(&ask, lane, seat, guess).is_some() {
                        continue;
                    }
                    if !avoid.contains(&seat.account.id) {
                        return;
                    }
                    if first.first().is_some_and(|(other, _)| *other != lane.first) {
                        continue;
                    }
                    if seat.protocol == self.from && !native {
                        first.clear();
                        native = true;
                    }
                    if !native || seat.protocol == self.from {
                        first.push((lane.first, lane.candidate(at, now_ms)));
                    }
                }
            }
            if !first.is_empty() {
                let any_left = first.iter().any(|(_, c)| !self.nearly(c, now_ms));
                used.extend(first.iter().filter(|(_, c)| !any_left || !self.nearly(c, now_ms)).map(|(_, c)| c.account));
                return;
            }
        }
    }

    /// 一次都没发出去时回什么状态码：都在限流是 429，只缺客户端自己的登录是 401，
    /// 再试也没用的是 400（客户端见到 503 会一直重试），其余 503。O(候选数)。
    pub fn refusal(&self, req: &RequestState, plugins: &Plugins, now_ms: i64) -> StatusCode {
        let ask = Ask {
            req, native_api: native_api(req), tried: &Tried::default(), owner: None, cited: None, ticket: 0, reserved: 0, now_ms,
            converts: |to| plugins.converter(self.from, to).is_some(),
        };
        let (mut limited, mut login, mut other) = (false, false, false);
        for lane in &self.lanes {
            for seat in lane.seats.iter() {
                match self.skip(&ask, lane, seat, false) {
                    Some(Skip::Never(_)) => {
                        let own = seat.account.kind == AccountKind::ClientLogin;
                        login |= !ask.native_api && own && req.login == 0;
                    }
                    Some(Skip::Account(Unfit::Busy(_) | Unfit::Minute(_))) => limited = true,
                    Some(Skip::Gate(b) | Skip::Account(Unfit::Cooling(b))) if (20..=23).contains(&b.rule) => {
                        limited = true;
                    }
                    _ => other = true,
                }
            }
        }
        match (limited, login, other) {
            (true, _, false) => StatusCode::TOO_MANY_REQUESTS,
            (false, true, false) => StatusCode::UNAUTHORIZED,
            (false, false, false) => StatusCode::BAD_REQUEST,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    /// 能给这个请求用的登录账号，和它的渠道。
    fn logins<'a>(&'a self, req: &RequestState) -> impl Iterator<Item = (&'a Channel, &'a Account)> {
        let usable = move |seat: &&Seat| {
            match seat.account.kind {
                AccountKind::ApiKey => false,
                AccountKind::ClientLogin => req.login != 0,
                AccountKind::Codex | AccountKind::Claude => true,
            }
        };
        let seats = move |lane: &'a Lane| lane.seats.iter().filter(usable).map(move |seat| (&*lane.channel, &*seat.account));
        self.lanes.iter().flat_map(seats)
    }

    fn choose<C: Fn(Protocol) -> bool>(
        &self,
        ask: &Ask<'_, C>,
        skipped: &mut Vec<(u32, Said)>,
        scratch: &mut Scratch,
        advise: impl Fn(&[Candidate]) -> Advice,
    ) -> Result<Pick, PickError> {
        let first = ask.tried.is_empty() && skipped.is_empty();
        // 搜索按渠道顺序选，不跟对话的粘性，只认给出结果编号的账号。
        let search = ask.req.operation == operation::ALPHA_SEARCH;
        let bound = ask.tried.is_empty()
            .then(|| if search { ask.cited } else { self.sticky.find(ask.req, self.keep) }).flatten();
        // 记下原因和找会话上次的账号共用这一遍。
        let mut kept: Option<(&Lane, usize)> = None;
        if first || bound.is_some() {
            for lane in &self.lanes {
                for (at, seat) in lane.seats.iter().enumerate() {
                    let held = kept.is_none() && (search || lane.channel.sticky) && bound == Some(seat.account.id);
                    if !first && !held {
                        continue;
                    }
                    match self.skip(ask, lane, seat, false) {
                        Some(skip) if first => skipped.push((seat.account.id, skip.say(ask.now_ms))),
                        None if held => kept = Some((lane, at)),
                        _ => {}
                    }
                }
            }
        }
        if first && ask.owner.is_none() && self.only_login_model(ask.req, skipped, ask.now_ms) {
            return Err(PickError::LoginModel);
        }
        let mut paused_sticky = None;
        if let Some((lane, at)) = kept {
            scratch.seen.clear();
            scratch.seen.push(lane.candidate(at, ask.now_ms));
            let why = if search { "attempt.search_source" } else { "attempt.sticky" };
            if search {
                if let Some(pick) = lane.take(at, ask, why) {
                    return Ok(pick);
                }
            } else if !self.nearly(&scratch.seen[0], ask.now_ms) {
                if advise(&scratch.seen).avoid.contains(&scratch.seen[0].account) {
                    paused_sticky = Some((lane, at));
                } else if let Some(pick) = lane.take(at, ask, why) {
                    return Ok(pick);
                }
            }
        }
        let mut soonest: Option<i64> = None;
        for guess in [false, true] {
            let mut paused = false;
            for fallback in [false, true] {
                if fallback {
                    if !paused && (guess || paused_sticky.is_none()) {
                        break;
                    }
                    if !guess
                        && let Some((lane, at)) = paused_sticky
                        && let Some(pick) = lane.take(at, ask, "attempt.paused_fallback")
                    {
                        return Ok(pick);
                    }
                }
                for lane in &self.lanes {
                    scratch.spots.clear();
                    for (at, seat) in lane.seats.iter().enumerate() {
                        if ask.tried.contains(lane.slot(at)) {
                            continue;
                        }
                        match self.skip(ask, lane, seat, guess) {
                            None => scratch.spots.push(at),
                            Some(skip) => soonest = [soonest, skip.until_ms()].into_iter().flatten().min(),
                        }
                    }
                    while !scratch.spots.is_empty() {
                        let reasons = if first { Some(&mut *skipped) } else { None };
                        match self.settle(ask, lane, scratch, &advise, reasons, fallback, &mut paused) {
                            Some(Ok(mut pick)) => {
                                if fallback {
                                    pick.why = "attempt.paused_fallback";
                                } else if guess {
                                    pick.why = "attempt.guess";
                                }
                                return Ok(pick);
                            }
                            // 最后一轮也可能输掉竞争。登记满位或分钟截止时间，已经空了就尽快重试。
                            Some(Err(spot)) => {
                                let seat = &lane.seats[spot];
                                let until = seat.account.full(ask.ticket, ask.now_ms, lane.reserved(seat, ask.reserved))
                                    .and_then(|why| Skip::Account(why).until_ms())
                                    .unwrap_or(ask.now_ms);
                                soonest = Some(soonest.map_or(until, |old| old.min(until)));
                                scratch.spots.retain(|other| *other != spot);
                            }
                            None => break,
                        }
                    }
                }
            }
        }
        Err(PickError::Unavailable(soonest.unwrap_or(0)))
    }

    /// 从一个渠道可用的候选里定一个。`Err` 是没占到位子的那个。
    fn settle<C>(
        &self,
        ask: &Ask<'_, C>,
        lane: &Lane,
        scratch: &mut Scratch,
        advise: &impl Fn(&[Candidate]) -> Advice,
        mut skipped: Option<&mut Vec<(u32, Said)>>,
        fallback: bool,
        paused: &mut bool,
    ) -> Option<Result<Pick, usize>> {
        let now_ms = ask.now_ms;
        let Scratch { spots, seen } = scratch;
        seen.clear();
        seen.extend(spots.iter().map(|at| lane.candidate(*at, now_ms)));
        let advice = advise(seen);
        if !advice.avoid.is_empty() {
            *paused = true;
            if !fallback && let Some(skipped) = skipped.as_deref_mut() {
                skipped.extend(advice.reasons);
            }
            spots.retain(|at| advice.avoid.contains(&lane.seats[*at].account.id) == fallback);
        } else if fallback {
            return None;
        }
        let native = |at: &usize| lane.seats[*at].protocol == self.from || codex_search(ask.req, &lane.seats[*at]);
        if spots.iter().any(native) {
            spots.retain(native);
        }
        if seen.len() != spots.len() {
            seen.clear();
            seen.extend(spots.iter().map(|at| lane.candidate(*at, now_ms)));
        }
        let nearly = |c: &Candidate| self.nearly(c, now_ms);
        let avoiding = seen.iter().any(nearly) && seen.iter().any(|c| !nearly(c));
        if avoiding {
            if let Some(skipped) = skipped {
                let say = |c: &Candidate| Said::new("attempt.quota").with("percent", c.used_permille / 10);
                skipped.extend(seen.iter().filter(|c| nearly(c)).map(|c| (c.account, say(c))));
            }
            let mut at = 0;
            spots.retain(|_| {
                at += 1;
                !nearly(&seen[at - 1])
            });
        }
        let (spot, why) = lane.choose(spots, now_ms)?;
        let why = if avoiding { "attempt.avoid" } else { why };
        Some(lane.take(spot, ask, why).ok_or(spot))
    }

    /// 额度快用完的靠后。不知道什么时候重置的照常用：一直不用它，就再也收不到新的数字。
    fn nearly(&self, c: &Candidate, now_ms: i64) -> bool {
        (self.nearly..u16::MAX).contains(&c.used_permille) && c.reset_at_ms > now_ms
    }
}

struct Table {
    models: HashMap<String, Route>,
    /// 末尾是 `*` 的名字，去掉星号，长的在前。
    patterns: Vec<(String, Route)>,
    /// 没有模型列表的渠道，接受任何模型。
    rest: Route,
    /// 同 `rest`，按价表里模型的厂商分开，去掉了别家官方的渠道。
    by_vendor: HashMap<String, Route>,
    /// 支持该协议的全部渠道，给不带模型的子路径用。
    any: Route,
    /// 有候选要转成别的协议。
    mixed: bool,
}

pub struct Routes {
    tables: [Table; 4],
    /// 对外列出的模型名，已排序去重。
    pub names: Vec<String>,
    /// 模型名怎么归类。
    pub index: Names,
    /// 用户自己定义的模型，停用名字管不到它们。
    own: BTreeSet<String>,
    /// 自定义通配去掉星号。
    own_starts: Vec<String>,
}

pub fn bare(model: &str) -> &str {
    model.strip_prefix("models/").unwrap_or(model)
}

/// 一个渠道，和它给某个协议用的账号。
type Offer<'a> = (&'a Source, Arc<[Seat]>);

/// 建表时的一个渠道。
struct Source {
    channel: Arc<Channel>,
    /// 启用着的账号。凭据坏了的也在，选到时会写明原因。
    accounts: Vec<Arc<Account>>,
    models: BTreeSet<String>,
    /// 官方名到这个渠道自己的写法，只收渠道没有直接列出官方名的。
    officials: BTreeMap<Arc<str>, String>,
    /// 官方名到这个渠道按强度分开的写法。
    variants: BTreeMap<Arc<str>, Variants>,
}

impl Source {
    /// 渠道的这个协议在哪。发现结果优先，没有发现过的用预设。
    fn prefix(&self, protocol: Protocol) -> Option<Arc<str>> {
        let found = self.channel.discovery.endpoints.iter().find(|e| e.protocol == protocol);
        let prefix = match found {
            Some(e) if e.status == Availability::No => return None,
            Some(e) if !e.prefix.is_empty() => e.prefix.as_str(),
            _ => discover::preset(&self.channel.preset)?.prefix(protocol),
        };
        let prefix = prefix.trim_end_matches('/');
        (!matches!(prefix, "" | "off")).then(|| prefix.into())
    }

    /// `vendor` 的模型不该发给这个渠道：它是另一家官方的地址。中转和认不出厂商的模型不算。
    fn foreign(&self, vendor: &str) -> bool {
        let Some(preset) = discover::preset(&self.channel.preset) else { return false };
        if vendor.is_empty() || preset.vendor.is_empty() || preset.vendor == vendor {
            return false;
        }
        let base = self.channel.discovery.base_url.as_str();
        let authority = base.split_once("://").map_or(base, |(_, rest)| rest).split('/').next().unwrap_or_default();
        let host = authority.split(':').next().unwrap_or_default();
        let official =
            |h: &String| host.strip_suffix(h.as_str()).is_some_and(|sub| sub.is_empty() || sub.ends_with('.'));
        base.is_empty() || preset.hosts.iter().any(official)
    }

    /// 这个渠道怎么提供 `name`：上游的名字（空串表示照客户端给的），和是不是自己列出来的。
    fn serves<'a>(&'a self, name: &'a str, vendor: &str) -> Option<(&'a str, bool)> {
        if let Some(to) = self.channel.aliases.get(name) {
            return Some((if to.contains('*') { "" } else { to.as_str() }, true));
        }
        if let Some(to) = self.officials.get(name) {
            return Some((to.as_str(), true));
        }
        let listed = self.models.contains(name);
        let open = self.models.is_empty() && !self.foreign(vendor);
        (listed || open).then_some((if name.ends_with('*') { "" } else { name }, listed))
    }

    /// 能接这个协议的账号。API 密钥有原生的接口就用原生，没有就挑一个转换后损失最少的；`native` 时只要原生的。
    fn seats(&self, pool: &Pool, from: Protocol, native: bool) -> Arc<[Seat]> {
        use Protocol::{Chat, Gemini, Messages, Responses};
        let others: &[Protocol] = match from {
            _ if native => &[],
            Messages => &[Responses, Chat, Gemini],
            Responses => &[Messages, Chat, Gemini],
            Chat => &[Responses, Messages, Gemini],
            Gemini => &[Responses, Messages, Chat],
        };
        let cloud = Cloud::of(&self.channel.preset).is_some();
        let mut all = std::iter::once(&from).chain(others)
            .filter(|p| !cloud || **p == from || **p == Chat);
        let target = all.find_map(|protocol| Some((*protocol, self.prefix(*protocol)?)));
        let seat = |account: &Arc<Account>| {
            let (protocol, prefix) = match account.kind {
                AccountKind::ApiKey => target.clone()?,
                // 存着的登录账号，后端只有一个接口：Codex 是 Responses，Claude 是 Messages。
                kind @ (AccountKind::Codex | AccountKind::Claude) => {
                    let only = if kind == AccountKind::Codex { Responses } else { Messages };
                    (!native || from == only).then_some(())?;
                    (only, oauth::official(kind, only)?)
                }
                kind => (from, oauth::official(kind, from)?),
            };
            let config = account.config();
            Some(Seat {
                account: account.clone(),
                protocol,
                gate: pool.gate(self.channel.id, &prefix),
                prefix,
                priority: config.priority,
            })
        };
        self.accounts.iter().filter_map(seat).collect()
    }
}

impl Routes {
    /// 要回避的账号里，哪几个因为没有别人可用仍在收请求。
    /// O(路由数 × 候选数)，只在读降智状态时算。
    pub fn still_used(&self, plugins: &Plugins, avoid: &[u32], now_ms: i64) -> BTreeSet<u32> {
        let mut used = BTreeSet::new();
        if avoid.is_empty() {
            return used;
        }
        let avoid: HashSet<_> = avoid.iter().copied().collect();
        for (from, table) in Protocol::ALL.into_iter().zip(&self.tables) {
            let mut req = RequestState {
                id: 0,
                client: "".into(),
                protocol: from,
                operation: operation::GENERATE,
                agent: agent::OTHER,
                class: 0,
                path: String::new(),
                model: String::new(),
                facts: Default::default(),
                stream: true,
                complete: true,
                body_bytes: 0,
                headers: Default::default(),
                login: 0,
                models: Vec::new(),
            };
            // 没写模型列表的渠道，登录账号只接官方模型。转换后两家的账号都可能在同一张表里。
            let official = [Protocol::Responses, Protocol::Messages].map(|to| {
                let first = official_preset(to).and_then(|p| p.login_models.first());
                (first.map_or("", |m| m.as_str()), &table.rest)
            });
            let named = table.models.iter().map(|(name, route)| (name.as_str(), route));
            let patterns = table.patterns.iter().map(|(start, route)| (start.as_str(), route));
            for (model, route) in named.chain(patterns).chain(official) {
                req.model.clear();
                req.model.push_str(model);
                route.still_used(&req, plugins, &avoid, now_ms, &mut used);
            }
        }
        used
    }

    pub fn build(config: &Config, pool: &Pool, mut index: Names) -> Result<Routes, Said> {
        let mut own: HashMap<&str, &ModelConfig> = HashMap::new();
        for model in &config.models {
            if own.insert(model.name.as_str(), model).is_some() {
                return Err(Said::new("attempt.model_listed_twice").with("model", model.name.as_str()));
            }
            for target in &model.targets {
                if !config.channels.iter().any(|c| c.id == target.upstream) {
                    let say = Said::new("attempt.model_channel_gone").with("model", model.name.as_str());
                    return Err(say.with("channel", target.upstream));
                }
            }
        }
        config.channels.iter().flat_map(|c| discover::listed_models(c)).for_each(|model| index.learn(bare(model)));
        let mut sources: Vec<Source> = Vec::new();
        // 归到了官方名下的原名：还能请求，但不在模型列表里单独列出。
        let mut folded: BTreeSet<String> = BTreeSet::new();
        for channel in config.channels.iter().filter(|c| c.enabled) {
            let enabled = channel.accounts.iter().filter(|a| a.enabled);
            let accounts: Vec<_> = enabled.filter_map(|a| pool.get(a.id)).collect();
            if !accounts.is_empty() {
                let models: BTreeSet<String> = channel.discovery.models.iter().map(|m| bare(m).to_owned()).collect();
                let mut officials: BTreeMap<Arc<str>, String> = BTreeMap::new();
                let mut variants: BTreeMap<Arc<str>, Vec<(&'static str, Arc<str>)>> = BTreeMap::new();
                // 不带强度的写法优先，只有带后缀的时默认用 medium，再是 high。
                let order = |model: &str| {
                    let effort = match index.effort(model) {
                        None => 0,
                        Some("medium") => 1,
                        Some("high") => 2,
                        Some(_) => 3,
                    };
                    (effort, is_marked(model))
                };
                for model in &models {
                    let Some(official) = index.official(model) else { continue };
                    if **official == **model {
                        continue;
                    }
                    folded.insert(model.clone());
                    if let Some(effort) = index.effort(model) {
                        variants.entry(official.clone()).or_default().push((effort, model.as_str().into()));
                    }
                    if models.contains(&**official) {
                        continue;
                    }
                    // 几个写法里先用没有后缀的：免费版常常限速，思考版会多花输出。
                    let better = |old: &String| order(model) < order(old);
                    if officials.get(official).is_none_or(better) {
                        officials.insert(official.clone(), model.clone());
                    }
                }
                let variants: BTreeMap<_, Variants> = variants.into_iter().map(|(name, all)| (name, all.into())).collect();
                sources.push(Source { channel: Arc::new(channel.clone()), accounts, models, officials, variants });
            }
        }

        let mut all: BTreeSet<&str> = own.keys().copied().collect();
        for source in &sources {
            all.extend(source.models.iter().map(String::as_str));
            all.extend(source.channel.aliases.keys().map(String::as_str));
            all.extend(source.officials.keys().map(|name| &**name));
        }
        // 渠道的通配要留着：放不放行看请求的具体名字。
        all.retain(|name| own.contains_key(name) || !index.is_off(name) || name.ends_with('*') && !index.denied(name));
        let table = |from: Protocol| {
            let offers = |native| sources.iter().map(|s| (s, s.seats(pool, from, native))).collect::<Vec<Offer<'_>>>();
            let (all_native, offers) = (offers(true), offers(false));
            let route = |name: &str, asked: &str| match own.get(name) {
                Some(model) => {
                    let wanted = model.targets.iter().filter_map(|target| {
                        // 停用的渠道不在里面，跳过就好。
                        let offer = offers.iter().find(|(source, _)| source.channel.id == target.upstream)?;
                        let to = match target.model.as_str() {
                            to if !to.is_empty() && !to.contains('*') => to,
                            _ if name.ends_with('*') => "",
                            _ => name,
                        };
                        Some((offer, to, true))
                    });
                    Route::new(config, pool, from, asked, wanted)
                }
                None => {
                    let vendor = index.vendor(name);
                    let wanted = offers.iter().filter_map(|offer| {
                        let (to, listed) = offer.0.serves(name, vendor)?;
                        Some((offer, to, listed))
                    });
                    let mut route = Route::new(config, pool, from, asked, wanted);
                    for lane in &mut route.lanes {
                        let source = offers.iter().map(|(source, _)| source).find(|s| s.channel.id == lane.channel.id);
                        // 渠道自己写了别名的，照别名走。
                        let source = source.filter(|s| !s.channel.aliases.contains_key(name));
                        if let Some(variants) = source.and_then(|s| s.variants.get(name)) {
                            lane.variants = variants.clone();
                        }
                    }
                    route
                }
            };
            let mut models = HashMap::new();
            let mut patterns = Vec::new();
            for &name in &all {
                if let Some(start) = name.strip_suffix('*') {
                    patterns.push((start.to_owned(), route(name, name)));
                    continue;
                }
                models.insert(name.to_owned(), route(name, name));
                if from == Protocol::Messages && !name.contains("claude") && !name.contains("anthropic") {
                    let via = format!("{VIA}{name}");
                    let aliased = route(name, &via);
                    models.entry(via).or_insert(aliased);
                }
            }
            patterns.sort_by_key(|(start, _)| std::cmp::Reverse(start.len()));
            let open = |vendor: &str| {
                let open = offers.iter().filter(|(s, _)| s.models.is_empty() && !s.foreign(vendor));
                Route::new(config, pool, from, "", open.map(|offer| (offer, "", false)))
            };
            let rest = open("");
            let vendors: BTreeSet<&str> = index.rules.iter().map(|rule| rule.vendor.as_str()).collect();
            let by_vendor = vendors.into_iter().filter(|v| !v.is_empty()).map(|v| (v.to_owned(), open(v))).collect();
            let mixed = models.values().chain(patterns.iter().map(|(_, route)| route)).chain([&rest]).any(Route::mixed);
            Table {
                models,
                patterns,
                rest,
                by_vendor,
                mixed,
                any: Route::new(config, pool, from, "", all_native.iter().map(|offer| (offer, "", true))),
            }
        };
        let tables = Protocol::ALL.map(table);
        let listed = |name: &&&str| !name.ends_with('*') && (own.contains_key(**name) || !folded.contains(**name));
        let names = all.iter().filter(listed).map(|name| (*name).to_owned()).collect();
        let own_starts = own.keys().filter_map(|name| name.strip_suffix('*')).map(str::to_owned).collect();
        let own = own.keys().map(|name| (*name).to_owned()).collect();
        Ok(Routes { tables, names, index, own, own_starts })
    }

    /// 这个名字不对外。列模型和收请求都用它。
    /// 时间 O(1)（渠道列出过的名字），空间 O(名字数)，建表时算好。
    pub fn is_off(&self, model: &str) -> bool {
        let model = bare(model.strip_prefix(VIA).unwrap_or(model));
        // 自定义通配盖得住没写开关的名字，盖不住明确关掉的。
        let custom = || !self.index.denied(model) && self.own_starts.iter().any(|start| model.starts_with(start.as_str()));
        self.index.is_off(model) && !self.own.contains(model) && !custom()
    }

    /// 先找一模一样的名字，再找最长的通配，最后是没写模型列表的渠道。停用的名字不给后两种。
    pub fn find(&self, protocol: Protocol, model: &str) -> Option<&Route> {
        let table = &self.tables[protocol as usize];
        let pattern = || table.patterns.iter().find(|(start, _)| model.starts_with(start.as_str())).map(|(_, r)| r);
        let route = match table.models.get(model) {
            Some(route) => route,
            None if self.is_off(model) => return None,
            None => pattern().unwrap_or_else(|| table.by_vendor.get(self.index.vendor(model)).unwrap_or(&table.rest)),
        };
        Some(route).filter(|route| !route.is_empty())
    }

    /// 这个协议的请求有没有可能被转换。
    pub fn mixed(&self, protocol: Protocol) -> bool {
        self.tables[protocol as usize].mixed
    }

    /// 不带模型名的请求用。
    pub fn any(&self, protocol: Protocol) -> Option<&Route> {
        Some(&self.tables[protocol as usize].any).filter(|route| !route.is_empty())
    }

    /// 列给这个客户端看的模型：自己定义的、渠道列出的，再加上它能用的登录账号的。
    /// 已保存的 Codex 账号优先列出最近一次成功刷新的名单，首次成功之前使用预设。
    pub fn listed(&self, req: &RequestState, use_catalog: bool) -> (Vec<String>, Vec<serde_json::Value>) {
        let mut native = Vec::new();
        let mut native_names = BTreeSet::new();
        let mut all: BTreeSet<String> = self.names.iter().cloned().collect();
        for (from, kind) in [(Protocol::Responses, AccountKind::Codex), (Protocol::Messages, AccountKind::Claude)] {
            let table = &self.tables[from as usize];
            // 网关里存着的登录账号，不带这种登录的客户端也要看得到它的模型。
            let own = table.any.lanes.iter().flat_map(|lane| lane.seats.iter());
            // 只按渠道登录的是哪一家算：Codex 账号经转换也在 Messages 表里，不能因此列出 Claude 的名字。模型页用的是同一条。
            let theirs = |(channel, _): (&Channel, &Account)| discover::login_protocol(channel) == Some(from);
            let mut fallback = table.rest.logins(req).any(theirs);
            for seat in own.filter(|seat| seat.account.kind == kind) {
                if kind == AccountKind::Codex && use_catalog && let Some(rows) = seat.account.catalog_models() {
                    for row in rows.iter() {
                        let name = row["slug"].as_str().expect("validated catalogue slug");
                        if self.is_off(name) { continue; }
                        if req.agent == agent::CODEX {
                            if native_names.insert(name.to_owned()) { native.push(row.clone()); }
                        } else {
                            all.insert(name.to_owned());
                        }
                    }
                } else {
                    fallback = true;
                }
            }
            if fallback {
                let names = official_preset(from).into_iter().flat_map(|p| &p.login_names);
                all.extend(names.filter(|name| !self.is_off(name)).cloned());
            }
        }
        all.retain(|name| !native_names.contains(name));
        (all.into_iter().collect(), native)
    }

    /// 这个请求来自 Codex、带着自己的登录，又有渠道接受它时，是哪个渠道和账号。
    pub fn codex_login(&self, req: &RequestState) -> Option<(&Channel, &Account)> {
        let all = &self.tables[Protocol::Responses as usize].any;
        all.logins(req).find(|(_, account)| account.kind == AccountKind::ClientLogin)
    }

    /// 每个上游前缀，和一个会用它的账号。预建连接时要走这个账号的代理。
    pub fn origins(&self) -> impl Iterator<Item = (&Arc<Channel>, &Arc<Account>, &str)> {
        let lanes = self.tables.iter().flat_map(|table| &table.any.lanes);
        lanes.flat_map(|lane| lane.seats.iter().map(move |seat| (&lane.channel, &seat.account, &*seat.prefix)))
    }
}
