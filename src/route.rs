//! 模型到候选的表，以及每次尝试选谁。规则见 docs/plans/06-scheduling.md 和 13-models.md。
//! 查表 O(1)，通配 O(通配数)。选一次 O(候选数)，不加锁，没有人被跳过时不分配。
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use elaina_plugin::{Candidate, agent, operation};
use hyper::StatusCode;
use tokio::sync::Notify;

use crate::accounts::{Account, Block, Gate, InFlight, Job, Pool, Unfit};
use crate::config::{Channel, Config, ModelConfig};
use crate::names::{Names, is_marked};
use crate::plugins::{Advice, Plugins};
use crate::said::Said;
use crate::types::{AccountKind, Availability, Next, Protocol, RequestState, Strategy};
use crate::{discover, now_ms, oauth, rules};

/// 一次请求最多尝试几次。
pub const MAX_TRIES: usize = 4;
/// 跳过的原因里唯一能靠启用插件解决的。
pub(crate) const CLOSED: &str = "attempt.converter_off";
/// 没有可用的账号时，每个请求最多等这么久。
const WAIT: Duration = Duration::from_secs(5);
/// Claude Code 只显示名字里有 claude 的模型，列表里给别的模型加上这个前缀。
const VIA: &str = "claude-via-";

/// 一个账号能走的一条路。
struct Seat {
    account: Arc<Account>,
    /// 在这张表里的编号。同一个账号换了上游模型就是另一个候选。
    slot: u32,
    /// 发往上游的协议。
    protocol: Protocol,
    prefix: Arc<str>,
    gate: Arc<Gate>,
    priority: u16,
    weight: u16,
    concurrency: u32,
    rpm: u32,
}

/// 一个渠道在某一层里的全部候选。
struct Lane {
    channel: Arc<Channel>,
    /// 上游模型名与客户端请求的不同时才有值。
    rename: Option<Arc<str>>,
    /// 渠道自己说有这个模型。
    listed: bool,
    weight: u16,
    /// 平滑加权轮询的当前值。
    turn: AtomicI32,
    seats: Vec<Seat>,
}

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

pub struct Route {
    /// 客户端说的协议。
    from: Protocol,
    tiers: Vec<Vec<Lane>>,
    seats: usize,
    freed: Arc<Notify>,
}

/// 选的过程里要用的缓冲，每个线程一份。
#[derive(Default)]
struct Scratch {
    /// 可用的候选：第几个渠道、第几个账号。同一渠道的挨在一起。
    spots: Vec<(usize, usize)>,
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

/// 请求来自这个协议对应的官方客户端。认客户端的插件没开时自己看一眼。
fn own_client(from: Protocol, req: &RequestState) -> bool {
    let (known, mark) = match from {
        Protocol::Responses => (agent::CODEX, "codex"),
        Protocol::Messages => (agent::CLAUDE_CODE, "claude-cli"),
        _ => return false,
    };
    if req.agent != agent::OTHER {
        return req.agent == known;
    }
    let starts = |name: &str| {
        let value = req.headers.get(name).and_then(|v| v.as_bytes().get(..mark.len()));
        value.is_some_and(|head| head.eq_ignore_ascii_case(mark.as_bytes()))
    };
    starts("user-agent") || (from == Protocol::Responses && starts("originator"))
}

/// 登录账号为什么不能给这个请求用。
fn login_refused(from: Protocol, req: &RequestState, kind: AccountKind) -> Option<&'static str> {
    if !own_client(from, req) {
        Some("attempt.login_client_only")
    } else if kind == AccountKind::ClientLogin && req.login == 0 {
        Some("attempt.login_missing")
    } else {
        None
    }
}

fn official_preset(from: Protocol) -> Option<&'static discover::Preset> {
    discover::preset(if from == Protocol::Responses { "codex" } else { "anthropic" })
}

/// 官方有这个模型。渠道没写模型列表时，靠它不把别家的模型发给登录账号。
fn official_model(from: Protocol, model: &str) -> bool {
    official_preset(from).is_some_and(|p| p.login_models.iter().any(|start| model.starts_with(start.as_str())))
}

/// 平滑加权轮询：每人加上自己的权重，最大的当选，再减去总和。
fn turn<T>(items: impl Iterator<Item = T>, state: impl Fn(&T) -> (&AtomicI32, u16)) -> Option<T> {
    let mut total = 0;
    let mut best: Option<(i32, T)> = None;
    for item in items {
        let (value, weight) = state(&item);
        let weight = i32::from(weight.max(1));
        let value = value.fetch_add(weight, Relaxed) + weight;
        total += weight;
        if best.as_ref().is_none_or(|(most, _)| value > *most) {
            best = Some((value, item));
        }
    }
    let (_, best) = best?;
    state(&best).0.fetch_sub(total, Relaxed);
    Some(best)
}

impl Lane {
    /// 按渠道的策略从 `mine` 里选一个。权重 0 的只在别人都不可用时用；客户端自带登录的先用。
    fn choose(&self, mine: &[(usize, usize)], now_ms: i64) -> Option<(usize, &'static str)> {
        let own = |seat: &Seat| seat.account.kind == AccountKind::ClientLogin;
        let seats = || mine.iter().map(move |(_, at)| (*at, &self.seats[*at]));
        let login = seats().any(|(_, seat)| own(seat));
        let weighted = seats().any(|(_, seat)| own(seat) == login && seat.weight > 0);
        let usable = || seats().filter(move |(_, seat)| own(seat) == login && (seat.weight > 0 || !weighted));
        let score = |seat: &Seat| match self.channel.strategy {
            Strategy::Weighted => 0,
            Strategy::Priority => u64::from(seat.priority),
            Strategy::LeastUsed => match seat.account.used(now_ms).0 {
                u16::MAX => 500,
                used => u64::from(used),
            },
            Strategy::LeastInflight => {
                (u64::from(seat.account.inflight.load(Relaxed)) << 16) / u64::from(seat.weight.max(1))
            }
        };
        let least = usable().map(|(_, seat)| score(seat)).min()?;
        // 分数可能在两次计算之间变了，那就不挑。
        let any = usable().any(|(_, seat)| score(seat) == least);
        let best = usable().filter(|(_, seat)| !any || score(seat) == least);
        let (at, _) = turn(best, |(_, seat)| (&seat.account.turn, seat.weight))?;
        let why = match self.channel.strategy {
            _ if login => "attempt.login",
            Strategy::Weighted => "attempt.weighted",
            Strategy::Priority => "attempt.priority",
            Strategy::LeastUsed => "attempt.least_used",
            Strategy::LeastInflight => "attempt.least_inflight",
        };
        Some((at, why))
    }
}

/// 一次选择的条件。
struct Ask<'a, C> {
    req: &'a RequestState,
    tried: &'a [u32],
    now_ms: i64,
    /// 能不能把请求转成这个协议。
    converts: C,
}

impl Route {
    /// 候选数。
    pub fn len(&self) -> usize {
        self.seats
    }

    pub fn is_empty(&self) -> bool {
        self.seats == 0
    }

    fn mixed(&self) -> bool {
        self.tiers.iter().flatten().flat_map(|lane| &lane.seats).any(|seat| seat.protocol != self.from)
    }

    /// 首选账号有没有意义：最高层里不止一个账号，而且有渠道开着粘性。
    pub fn sticky(&self) -> bool {
        // 优先级更高的渠道没有这个模型时，前面几层是空的。
        let Some(top) = self.tiers.iter().find(|tier| !tier.is_empty()) else { return false };
        top.iter().map(|lane| lane.seats.len()).sum::<usize>() > 1 && top.iter().any(|lane| lane.channel.sticky)
    }

    /// 选下一个没试过的候选。`tried` 是试过的 `Pick::slot`。没有可用的就返回最早恢复时间，0 表示不知道。
    /// 都不可用时才越过猜测的冷却。上游明确给了时间的永远不越过，不管它是什么时候开始的。
    /// 第一次选时把用不了的都记进 `skipped`。
    pub fn next(
        &self,
        req: &RequestState,
        tried: &[u32],
        plugins: &Plugins,
        now_ms: i64,
        skipped: &mut Vec<(u32, Said)>,
    ) -> Result<Pick, i64> {
        let mut scratch = SCRATCH.take();
        let ask = Ask { req, tried, now_ms, converts: |to| plugins.converter(self.from, to).is_some() };
        let picked = self.choose(&ask, skipped, &mut scratch, |seen| plugins.pick(req, seen));
        SCRATCH.set(scratch);
        picked
    }

    /// 同 `next`，但很快就会有账号可用时等一等，每个请求至多 5 秒，只等一次。
    pub async fn pick(
        &self,
        req: &RequestState,
        tried: &[u32],
        plugins: &Plugins,
        skipped: &mut Vec<(u32, Said)>,
        waited: &mut bool,
    ) -> Result<Pick, i64> {
        let first = self.next(req, tried, plugins, now_ms(), skipped);
        if *waited || first.is_ok() {
            return first;
        }
        let deadline = Instant::now() + WAIT;
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            // 先登记再看一眼，两者之间空出来的位子才不会错过。
            freed.as_mut().enable();
            let until_ms = match self.next(req, tried, plugins, now_ms(), skipped) {
                Ok(pick) => return Ok(pick),
                Err(until_ms) => until_ms,
            };
            let left = deadline.saturating_duration_since(Instant::now());
            let ahead = Duration::from_millis((until_ms - now_ms()).max(1) as u64);
            // 并发位的恢复时间总是写一秒后，不能因为剩下不到一秒就不等。
            if until_ms == 0 || left.is_zero() || ahead > left.max(Duration::from_secs(1)) {
                return Err(until_ms);
            }
            *waited = true;
            tokio::select! {
                () = tokio::time::sleep(ahead.min(left)) => {}
                () = freed => {}
            }
        }
    }

    /// 按判定表的下一步，把同一个地址（`Next::Route` 时还要同一个模型）的候选都算作试过。
    pub fn exclude(&self, slot: u32, next: Next, tried: &mut Vec<u32>) {
        let whole = match next {
            Next::Endpoint => true,
            Next::Route => false,
            _ => return,
        };
        let lanes = || self.tiers.iter().flatten();
        let find = |lane: &Lane| lane.seats.iter().position(|seat| seat.slot == slot);
        let Some((lane, at)) = lanes().find_map(|lane| Some((lane, find(lane)?))) else { return };
        let gate = &lane.seats[at].gate;
        for other in lanes().filter(|other| whole || other.rename == lane.rename) {
            for seat in other.seats.iter().filter(|seat| Arc::ptr_eq(&seat.gate, gate)) {
                if !tried.contains(&seat.slot) {
                    tried.push(seat.slot);
                }
            }
        }
    }

    /// 现在能不能用它。`guess` 时越过猜测的冷却。
    fn skip<C: Fn(Protocol) -> bool>(&self, ask: &Ask<'_, C>, lane: &Lane, seat: &Seat, guess: bool) -> Option<Skip> {
        let (req, now_ms) = (ask.req, ask.now_ms);
        let model = lane.rename.as_deref().unwrap_or(&req.model);
        let job = Job { model, op: req.operation, login: req.login };
        if seat.account.kind != AccountKind::ApiKey {
            if let Some(why) = login_refused(self.from, req, seat.account.kind) {
                return Some(Skip::Never(why));
            }
            if !lane.listed && !official_model(self.from, model) {
                return Some(Skip::Never("attempt.login_model"));
            }
        } else if seat.protocol != self.from {
            if req.operation != operation::GENERATE {
                return Some(Skip::Never("attempt.not_convertible"));
            }
            if !(ask.converts)(seat.protocol) {
                return Some(Skip::Never(CLOSED));
            }
        }
        let holds = |b: &Block| b.sure || !guess;
        if let Some(block) = seat.gate.blocked(&job, now_ms).filter(holds) {
            return Some(Skip::Gate(block));
        }
        match seat.account.unfit(&job, now_ms) {
            Some(Unfit::Cooling(block)) if !holds(&block) => {}
            Some(unfit) => return Some(Skip::Account(unfit)),
            None => {}
        }
        seat.account.full(seat.concurrency, seat.rpm, now_ms).map(Skip::Account)
    }

    /// `avoid` 里的账号会不会仍被这条路由用到。和 `choose` 一个规则：第一个有可用候选的层里只剩名单上的账号。
    fn still_used(&self, req: &RequestState, plugins: &Plugins, avoid: &[u32], now_ms: i64, used: &mut BTreeSet<u32>) {
        let ask = Ask { req, tried: &[], now_ms, converts: |to| plugins.converter(self.from, to).is_some() };
        for tier in &self.tiers {
            let seats = tier.iter().flat_map(|lane| lane.seats.iter().map(move |seat| (lane, seat)));
            let mut open: Vec<&Seat> = seats
                .filter(|(lane, seat)| self.skip(&ask, lane, seat, false).is_none())
                .map(|(_, seat)| seat)
                .collect();
            if open.iter().any(|seat| seat.protocol == self.from) {
                open.retain(|seat| seat.protocol == self.from);
            }
            if open.is_empty() {
                continue;
            }
            if open.iter().all(|seat| avoid.contains(&seat.account.id)) {
                used.extend(open.iter().map(|seat| seat.account.id));
            }
            return;
        }
    }

    /// 一次都没发出去时回什么状态码：都在限流是 429，只缺客户端自己的登录是 401，
    /// 再试也没用的是 400（客户端见到 503 会一直重试），其余 503。O(候选数)。
    pub fn refusal(&self, req: &RequestState, plugins: &Plugins, now_ms: i64) -> StatusCode {
        let ask = Ask { req, tried: &[], now_ms, converts: |to| plugins.converter(self.from, to).is_some() };
        let (mut limited, mut login, mut other) = (false, false, false);
        for lane in self.tiers.iter().flatten() {
            for seat in &lane.seats {
                match self.skip(&ask, lane, seat, false) {
                    Some(Skip::Never(_)) => {
                        let own = seat.account.kind == AccountKind::ClientLogin;
                        login |= own && (req.login == 0 || !own_client(self.from, req));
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
            seat.account.kind != AccountKind::ApiKey && login_refused(self.from, req, seat.account.kind).is_none()
        };
        let lanes = self.tiers.iter().flatten();
        lanes.flat_map(move |lane| lane.seats.iter().filter(usable).map(move |seat| (&*lane.channel, &*seat.account)))
    }

    fn choose<C: Fn(Protocol) -> bool>(
        &self,
        ask: &Ask<'_, C>,
        skipped: &mut Vec<(u32, Said)>,
        scratch: &mut Scratch,
        advise: impl Fn(&[Candidate]) -> Advice,
    ) -> Result<Pick, i64> {
        let first = ask.tried.is_empty() && skipped.is_empty();
        if first {
            for lane in self.tiers.iter().flatten() {
                for seat in &lane.seats {
                    if let Some(skip) = self.skip(ask, lane, seat, false) {
                        skipped.push((seat.account.id, skip.say(ask.now_ms)));
                    }
                }
            }
        }
        let mut soonest: Option<i64> = None;
        for guess in [false, true] {
            for tier in &self.tiers {
                scratch.spots.clear();
                for (l, lane) in tier.iter().enumerate() {
                    for (s, seat) in lane.seats.iter().enumerate() {
                        if ask.tried.contains(&seat.slot) {
                            continue;
                        }
                        match self.skip(ask, lane, seat, guess) {
                            None => scratch.spots.push((l, s)),
                            Some(skip) => soonest = [soonest, skip.until_ms()].into_iter().flatten().min(),
                        }
                    }
                }
                while !scratch.spots.is_empty() {
                    let reasons = if first { Some(&mut *skipped) } else { None };
                    match self.settle(ask, tier, scratch, &advise, reasons) {
                        Some(Ok(mut pick)) => {
                            if guess {
                                pick.why = "attempt.guess";
                            }
                            return Ok(pick);
                        }
                        // 刚好被别的请求占满，去掉它再选。
                        Some(Err(spot)) => scratch.spots.retain(|other| *other != spot),
                        None => break,
                    }
                }
            }
        }
        Err(soonest.unwrap_or(0))
    }

    /// 从同一层可用的候选里定一个。`Err` 是没占到位子的那个。
    fn settle<C>(
        &self,
        ask: &Ask<'_, C>,
        tier: &[Lane],
        scratch: &mut Scratch,
        advise: &impl Fn(&[Candidate]) -> Advice,
        skipped: Option<&mut Vec<(u32, Said)>>,
    ) -> Option<Result<Pick, (usize, usize)>> {
        let now_ms = ask.now_ms;
        let Scratch { spots, seen } = scratch;
        let native = |&(l, s): &(usize, usize)| tier[l].seats[s].protocol == self.from;
        if spots.iter().any(native) {
            spots.retain(native);
        }
        seen.clear();
        seen.extend(spots.iter().map(|&(l, s)| {
            let (lane, seat) = (&tier[l], &tier[l].seats[s]);
            let (used_permille, reset_at_ms) = seat.account.used(now_ms);
            Candidate {
                channel: lane.channel.id,
                account: seat.account.id,
                weight: seat.weight,
                used_permille,
                inflight: seat.account.inflight.load(Relaxed),
                reset_at_ms,
            }
        }));
        let advice = advise(seen);
        let avoided = |at: usize| at < 64 && (advice.avoid >> at) & 1 == 1;
        // 回避只在还有别人可用时算数，不会因此换到下一层。
        let avoiding = advice.avoid != 0 && (0..spots.len()).any(|at| !avoided(at));
        let sticky = |at: usize| spots.get(at).is_some_and(|(l, _)| tier[*l].channel.sticky);
        let prefer = advice.prefer.filter(|at| ask.tried.is_empty() && !(avoiding && avoided(*at)) && sticky(*at));
        if let Some(skipped) = skipped.filter(|_| avoiding) {
            skipped.extend(advice.reasons.iter().cloned());
        }
        let (spot, why) = match prefer.and_then(|at| spots.get(at).copied()) {
            Some(spot) => (spot, "attempt.prefer"),
            None => {
                if avoiding {
                    let mut at = 0;
                    spots.retain(|_| {
                        at += 1;
                        !avoided(at - 1)
                    });
                }
                let weight = |mine: &[(usize, usize)]| tier[mine[0].0].weight;
                let weighted = spots.iter().any(|(l, _)| tier[*l].weight > 0);
                let lanes = spots.chunk_by(|a, b| a.0 == b.0).filter(|mine| !weighted || weight(mine) > 0);
                let mine = turn(lanes, |mine| (&tier[mine[0].0].turn, weight(mine)))?;
                let lane = mine[0].0;
                let (seat, why) = tier[lane].choose(mine, now_ms)?;
                ((lane, seat), if avoiding { "attempt.avoid" } else { why })
            }
        };
        let lane = &tier[spot.0];
        let seat = &lane.seats[spot.1];
        let Some(guard) = InFlight::take(&seat.account, seat.concurrency, seat.rpm, now_ms) else {
            return Some(Err(spot));
        };
        Some(Ok(Pick {
            account: seat.account.clone(),
            channel: lane.channel.clone(),
            prefix: seat.prefix.clone(),
            gate: seat.gate.clone(),
            slot: seat.slot,
            rename: lane.rename.clone(),
            protocol: seat.protocol,
            why,
            guard,
        }))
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
    pub(crate) index: Names,
    /// 用户自己定义的模型，停用名字管不到它们。
    own: BTreeSet<String>,
}

pub(crate) fn bare(model: &str) -> &str {
    model.strip_prefix("models/").unwrap_or(model)
}

/// 建表时的一个渠道。
struct Source {
    channel: Arc<Channel>,
    /// 启用着的账号。凭据坏了的也在，选到时会写明原因。
    accounts: Vec<Arc<Account>>,
    models: BTreeSet<String>,
    /// 官方名到这个渠道自己的写法，只收渠道没有直接列出官方名的。
    officials: BTreeMap<Arc<str>, String>,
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
        (!prefix.is_empty()).then(|| prefix.into())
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
}

/// 正在建的一条路由。
struct Draft<'a> {
    pool: &'a Pool,
    from: Protocol,
    /// 只要同协议的。
    native: bool,
    /// 已经编了号的候选：账号和上游模型。
    slots: Vec<(u32, Option<Arc<str>>)>,
    tiers: Vec<Vec<Lane>>,
}

impl<'a> Draft<'a> {
    fn new(pool: &'a Pool, from: Protocol, native: bool) -> Draft<'a> {
        Draft { pool, from, native, slots: Vec::new(), tiers: Vec::new() }
    }

    /// API 密钥走哪个协议：有原生的用原生，没有就挑一个转换后损失最少的。
    fn target(&self, source: &Source) -> Option<(Protocol, Arc<str>)> {
        use Protocol::{Chat, Gemini, Messages, Responses};
        let others: &[Protocol] = match self.from {
            _ if self.native => &[],
            Messages => &[Responses, Chat, Gemini],
            Responses => &[Messages, Chat, Gemini],
            Chat => &[Responses, Messages, Gemini],
            Gemini => &[],
        };
        let mut all = std::iter::once(&self.from).chain(others);
        all.find_map(|protocol| Some((*protocol, source.prefix(*protocol)?)))
    }

    /// 往第 `tier` 层加一个渠道。`asked` 是客户端会用的名字，`to` 是上游的名字，空串表示照原样。
    fn add(&mut self, tier: usize, source: &Source, asked: &str, to: &str, listed: bool, weight: u16) {
        let rename: Option<Arc<str>> = (!to.is_empty() && to != asked).then(|| to.into());
        let target = self.target(source);
        let mut seats = Vec::new();
        for account in &source.accounts {
            let path = match account.kind {
                AccountKind::ApiKey => target.clone(),
                kind => oauth::official(kind, self.from).map(|prefix| (self.from, prefix)),
            };
            let Some((protocol, prefix)) = path else { continue };
            let key = (account.id, rename.clone());
            let slot = match self.slots.iter().position(|known| *known == key) {
                Some(slot) => slot,
                None => {
                    self.slots.push(key);
                    self.slots.len() - 1
                }
            };
            let config = account.config();
            seats.push(Seat {
                account: account.clone(),
                slot: slot as u32,
                protocol,
                gate: self.pool.gate(source.channel.id, &prefix),
                prefix,
                priority: config.priority,
                weight: config.weight,
                concurrency: config.concurrency,
                rpm: config.rpm,
            });
        }
        if seats.is_empty() {
            return;
        }
        if self.tiers.len() <= tier {
            self.tiers.resize_with(tier + 1, Vec::new);
        }
        let channel = source.channel.clone();
        self.tiers[tier].push(Lane { channel, rename, listed, weight, turn: AtomicI32::new(0), seats });
    }

    /// 按渠道的优先级分层，相同的并为一层。`sources` 已经排好序。
    fn by_priority<'s>(
        mut self,
        sources: &'s [Source],
        asked: &str,
        serves: impl Fn(&'s Source) -> Option<(&'s str, bool)>,
    ) -> Route {
        for (tier, group) in sources.chunk_by(|a, b| a.channel.priority == b.channel.priority).enumerate() {
            for source in group {
                if let Some((to, listed)) = serves(source) {
                    self.add(tier, source, asked, to, listed, source.channel.weight);
                }
            }
        }
        self.finish()
    }

    fn by_model(mut self, sources: &[Source], model: &ModelConfig, asked: &str) -> Route {
        let own = if model.name.ends_with('*') { "" } else { model.name.as_str() };
        for (tier, targets) in model.tiers.iter().enumerate() {
            for target in &targets.targets {
                // 停用的渠道不在 `sources` 里，跳过就好。
                let Some(source) = sources.iter().find(|s| s.channel.id == target.upstream) else { continue };
                let same = target.model.is_empty() || target.model.contains('*');
                self.add(tier, source, asked, if same { own } else { target.model.as_str() }, true, target.weight);
            }
        }
        self.finish()
    }

    fn finish(self) -> Route {
        Route { from: self.from, tiers: self.tiers, seats: self.slots.len(), freed: self.pool.freed() }
    }
}

impl Routes {
    /// 要回避的账号里，哪几个因为没有别人可用仍在收请求。按官方客户端来问，登录账号才算得进去。
    /// O(路由数 × 候选数)，只在读降智状态时算。
    pub(crate) fn still_used(&self, plugins: &Plugins, avoid: &[u32], now_ms: i64) -> BTreeSet<u32> {
        let mut used = BTreeSet::new();
        if avoid.is_empty() {
            return used;
        }
        for (from, table) in Protocol::ALL.into_iter().zip(&self.tables) {
            let mut req = RequestState {
                id: 0,
                client: "".into(),
                protocol: from,
                operation: operation::GENERATE,
                agent: match from {
                    Protocol::Responses => agent::CODEX,
                    Protocol::Messages => agent::CLAUDE_CODE,
                    _ => agent::OTHER,
                },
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
            // 没写模型列表的渠道，登录账号只接官方模型。
            let official = official_preset(from).and_then(|p| p.login_models.first()).map_or("", |m| m.as_str());
            let named = table.models.iter().map(|(name, route)| (name.as_str(), route));
            let patterns = table.patterns.iter().map(|(start, route)| (start.as_str(), route));
            for (model, route) in named.chain(patterns).chain([(official, &table.rest)]) {
                req.model.clear();
                req.model.push_str(model);
                route.still_used(&req, plugins, avoid, now_ms, &mut used);
            }
        }
        used
    }

    pub(crate) fn build(config: &Config, pool: &Pool, mut index: Names) -> Result<Routes, Said> {
        let mut own: HashMap<&str, &ModelConfig> = HashMap::new();
        for model in &config.models {
            if own.insert(model.name.as_str(), model).is_some() {
                return Err(Said::new("attempt.model_listed_twice").with("model", model.name.as_str()));
            }
            for target in model.tiers.iter().flat_map(|tier| &tier.targets) {
                if !config.channels.iter().any(|c| c.id == target.upstream) {
                    let say = Said::new("attempt.model_channel_gone").with("model", model.name.as_str());
                    return Err(say.with("channel", target.upstream));
                }
            }
        }
        config.channels.iter().flat_map(|c| &c.discovery.models).for_each(|model| index.learn(bare(model)));
        let mut sources: Vec<Source> = Vec::new();
        // 归到了官方名下的原名：还能请求，但不在模型列表里单独列出。
        let mut folded: BTreeSet<String> = BTreeSet::new();
        for channel in config.channels.iter().filter(|c| c.enabled) {
            let enabled = channel.accounts.iter().filter(|a| a.enabled);
            let accounts: Vec<_> = enabled.filter_map(|a| pool.get(a.id)).collect();
            if !accounts.is_empty() {
                let models: BTreeSet<String> = channel.discovery.models.iter().map(|m| bare(m).to_owned()).collect();
                let mut officials: BTreeMap<Arc<str>, String> = BTreeMap::new();
                for model in &models {
                    let Some(official) = index.official(model) else { continue };
                    if **official == **model {
                        continue;
                    }
                    folded.insert(model.clone());
                    if models.contains(&**official) {
                        continue;
                    }
                    // 几个写法里先用没有后缀的：免费版常常限速，思考版会多花输出。
                    let better = |old: &String| is_marked(old) && !is_marked(model);
                    if officials.get(official).is_none_or(better) {
                        officials.insert(official.clone(), model.clone());
                    }
                }
                sources.push(Source { channel: Arc::new(channel.clone()), accounts, models, officials });
            }
        }
        sources.sort_by_key(|s| s.channel.priority);

        let mut all: BTreeSet<&str> = own.keys().copied().collect();
        for source in &sources {
            all.extend(source.models.iter().map(String::as_str));
            all.extend(source.channel.aliases.keys().map(String::as_str));
            all.extend(source.officials.keys().map(|name| &**name));
        }
        all.retain(|name| own.contains_key(name) || !index.is_off(name));
        let table = |from: Protocol| {
            let route = |name: &str, asked: &str| match own.get(name) {
                Some(model) => Draft::new(pool, from, false).by_model(&sources, model, asked),
                None => {
                    Draft::new(pool, from, false).by_priority(&sources, asked, |s| s.serves(name, index.vendor(name)))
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
                Draft::new(pool, from, false)
                    .by_priority(&sources, "", |s| (s.models.is_empty() && !s.foreign(vendor)).then_some(("", false)))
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
                any: Draft::new(pool, from, true).by_priority(&sources, "", |_| Some(("", true))),
            }
        };
        let tables = Protocol::ALL.map(table);
        let listed = |name: &&&str| !name.ends_with('*') && (own.contains_key(**name) || !folded.contains(**name));
        let names = all.iter().filter(listed).map(|name| (*name).to_owned()).collect();
        let own = own.keys().map(|name| (*name).to_owned()).collect();
        Ok(Routes { tables, names, index, own })
    }

    /// 用户停用了这个名字。
    pub fn is_off(&self, model: &str) -> bool {
        let model = model.strip_prefix(VIA).unwrap_or(model);
        self.index.is_off(model) && !self.own.contains(model)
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
    /// 登录账号的渠道没有模型列表，名字来自预设的 `login_names`。
    pub fn listed(&self, req: &RequestState) -> Vec<String> {
        let mut all: BTreeSet<&str> = self.names.iter().map(String::as_str).collect();
        for (from, kind) in [(Protocol::Responses, AccountKind::Codex), (Protocol::Messages, AccountKind::Claude)] {
            let table = &self.tables[from as usize];
            // 网关里存着的登录账号，不带这种登录的客户端也要看得到它的模型。
            let mut own = table.any.tiers.iter().flatten().flat_map(|lane| &lane.seats);
            if own.any(|seat| seat.account.kind == kind) || table.rest.logins(req).next().is_some() {
                let names = official_preset(from).into_iter().flat_map(|p| &p.login_names);
                all.extend(names.map(String::as_str).filter(|name| !self.is_off(name)));
            }
        }
        all.into_iter().map(str::to_owned).collect()
    }

    /// 这个请求来自 Codex、带着自己的登录，又有渠道接受它时，是哪个渠道和账号。
    pub fn codex_login(&self, req: &RequestState) -> Option<(&Channel, &Account)> {
        let all = &self.tables[Protocol::Responses as usize].any;
        all.logins(req).find(|(_, account)| account.kind == AccountKind::ClientLogin)
    }

    /// 每个上游前缀，和一个会用它的账号。预建连接时要走这个账号的代理。
    pub fn origins(&self) -> impl Iterator<Item = (&Arc<Channel>, &Arc<Account>, &str)> {
        let lanes = self.tables.iter().flat_map(|table| table.any.tiers.iter().flatten());
        lanes.flat_map(|lane| lane.seats.iter().map(move |seat| (&lane.channel, &seat.account, &*seat.prefix)))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, HashSet};

    use hyper::HeaderMap;

    use super::*;
    use crate::secrets::Secrets;
    use crate::types::{AccountConfig, Decision, Discovery, Endpoint, ReqFacts, Scope, Secret};
    use crate::upstream::Upstreams;

    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % sides
        }
    }

    fn random_config(dice: &mut Dice, secrets: &Secrets) -> Config {
        const STRATEGIES: [Strategy; 4] =
            [Strategy::Priority, Strategy::Weighted, Strategy::LeastUsed, Strategy::LeastInflight];
        let mut config = Config::default();
        for id in 1..=1 + dice.roll(4) as u32 {
            let endpoint = Endpoint {
                protocol: Protocol::Messages,
                status: Availability::Yes,
                prefix: format!("https://{id}.example.com/v1"),
                reason: Said::new("detect.manual"),
                manual: false,
            };
            let discovery = Discovery {
                base_url: String::new(),
                vendor: String::new(),
                endpoints: vec![endpoint],
                models: vec!["m".into()],
                quota: Vec::new(),
                hidden_tokens: None,
                latency_ms: None,
                checked_at_ms: 0,
            };
            let mut accounts = Vec::new();
            for account in 0..=dice.roll(4) as u32 {
                let account = id * 100 + account;
                let name = format!("account.{account}");
                secrets.put(&name, Secret::ApiKey(name.clone())).expect("put");
                accounts.push(AccountConfig {
                    id: account,
                    note: String::new(),
                    label: String::new(),
                    kind: AccountKind::ApiKey,
                    secret: format!("secret:{name}"),
                    enabled: true,
                    priority: dice.roll(3) as u16,
                    weight: dice.roll(4) as u16,
                    concurrency: 0,
                    rpm: 0,
                    proxy: String::new(),
                    headers: BTreeMap::new(),
                });
            }
            config.channels.push(Channel {
                id,
                name: String::new(),
                enabled: true,
                preset: String::new(),
                priority: dice.roll(3) as u16,
                weight: dice.roll(4) as u16,
                strategy: STRATEGIES[dice.roll(4) as usize],
                sticky: true,
                proxy: String::new(),
                allow_private: false,
                aliases: BTreeMap::new(),
                accounts,
                base_url: String::new(),
                discovery,
                hidden: Vec::new(),
            });
        }
        config
    }

    fn request() -> RequestState {
        RequestState {
            id: 1,
            client: "test".into(),
            protocol: Protocol::Messages,
            operation: operation::GENERATE,
            agent: 0,
            class: 0,
            path: "/messages".into(),
            model: "m".into(),
            facts: ReqFacts::default(),
            stream: false,
            complete: true,
            body_bytes: 0,
            headers: HeaderMap::new(),
            login: 0,
            models: Vec::new(),
        }
    }

    /// 随机的配置、冷却和插件意见下：不越过明确的冷却，同一请求不重复，能试的最后都试过，
    /// 有没冷却的就不碰猜测冷却的，插件只影响先后、不影响还能不能重试。
    #[test]
    fn random_picks_keep_the_rules() {
        // 总次数不变（4000 份配置、16 万次选择），分四个线程各用一个种子跑。
        std::thread::scope(|scope| {
            for part in 0..4 {
                scope.spawn(move || random_picks(part));
            }
        });
        let mut dice = Dice(0x5eed_1e55_c0de_cafe);
        let secrets = Arc::new(Secrets::new().expect("secrets"));
        let upstreams = Arc::new(Upstreams::new());

        // 官方渠道还没有模型列表时，不接价表里别家的模型；不认识的名字照旧接。
        let mut config = random_config(&mut dice, &secrets);
        for channel in &mut config.channels {
            channel.preset = "anthropic".into();
            channel.discovery.models.clear();
            channel.accounts.iter_mut().for_each(|account| account.enabled = true);
        }
        let pool = Pool::new(secrets.clone(), upstreams.clone());
        pool.sync(&config.channels);
        let other =
            crate::names::Model { name: "gpt-x".into(), vendor: "openai".into(), same: Vec::new(), price: None };
        let index = Names::new(&[other], &BTreeMap::new()).expect("names");
        let routes = Routes::build(&config, &pool, index).expect("routes");
        assert!(routes.find(Protocol::Messages, "gpt-x").is_none(), "别家的模型发给了官方渠道");
        assert!(routes.find(Protocol::Messages, "unknown").is_some());
    }

    fn random_picks(part: u64) {
        let mut dice = Dice(0x5eed_1e55_c0de_cafe + part);
        let secrets = Arc::new(Secrets::new().expect("secrets"));
        let upstreams = Arc::new(Upstreams::new());
        let req = request();
        let job = Job { model: "m", op: operation::GENERATE, login: 0 };
        let mut picks = 0;
        let mut configs = 0;
        while configs < 1000 || picks < 40_000 {
            configs += 1;
            let config = random_config(&mut dice, &secrets);
            let pool = Pool::new(secrets.clone(), upstreams.clone());
            pool.sync(&config.channels);
            let routes = Routes::build(&config, &pool, Names::default()).expect("routes");
            let route = routes.find(Protocol::Messages, "m").expect("route");
            let seats: Vec<&Seat> = route.tiers.iter().flatten().flat_map(|lane| &lane.seats).collect();
            let (mut stated, mut guessed) = (HashSet::new(), HashSet::new());
            for _ in 0..1 + dice.roll(12) {
                let mut tried: Vec<u32> = Vec::new();
                let mut left: HashSet<u32> = seats.iter().map(|s| s.account.id).collect();
                let mut skipped = Vec::new();
                loop {
                    // 别的请求随时可能让任何一个账号冷却，包括这个请求还没试到的。
                    if dice.roll(3) == 0 {
                        let seat = seats[dice.roll(seats.len() as u64) as usize];
                        let sure = dice.roll(6) == 0;
                        let until_ms = sure.then(|| now_ms() + 3_600_000);
                        let decision = Decision { rule: 51, scope: Scope::Account, next: Next::Candidate, until_ms };
                        for _ in 0..3 {
                            pool.punish(&seat.account, &seat.gate, &job, &decision, now_ms());
                        }
                        let set = if sure { &mut stated } else { &mut guessed };
                        set.insert(seat.account.id);
                    }
                    let open: HashSet<u32> = left.difference(&stated).copied().collect();
                    let avoid = dice.roll(1 << 20) & dice.roll(1 << 20);
                    let prefer = dice.roll(20) as usize;
                    let shown = RefCell::new(Vec::new());
                    let ask = Ask { req: &req, tried: &tried, now_ms: now_ms(), converts: |_| false };
                    let picked = route.choose(&ask, &mut skipped, &mut Scratch::default(), |seen| {
                        *shown.borrow_mut() = seen.iter().map(|c| c.account).collect();
                        Advice { prefer: Some(prefer).filter(|at| *at < seen.len()), avoid, reasons: Vec::new() }
                    });
                    let Ok(pick) = picked else {
                        assert!(open.is_empty(), "还有能试的 {open:?} 却放弃了");
                        break;
                    };
                    picks += 1;
                    let id = pick.account.id;
                    assert!(open.contains(&id), "{id} 有明确的冷却，或者这个请求已经试过");
                    assert!(!guessed.contains(&id) || open.is_subset(&guessed), "还有没冷却的却选了猜测冷却的");
                    let shown = shown.into_inner();
                    let avoided = |at: usize| (avoid >> at) & 1 == 1;
                    let at = shown.iter().position(|shown| *shown == id).expect("只能从给插件看过的里面选");
                    assert!(!avoided(at) || (0..shown.len()).all(avoided), "选了要回避的");
                    if tried.is_empty() && prefer < shown.len() && !avoided(prefer) {
                        assert_eq!(at, prefer, "首选没有生效");
                    }
                    left.remove(&id);
                    tried.push(pick.slot);
                }
            }
        }
    }
}
