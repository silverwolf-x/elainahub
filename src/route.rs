//! 模型到候选的表，以及每次尝试选谁。规则见 docs/plans/06-scheduling.md 和 13-models.md。
//! 查表 O(1)，通配 O(通配数)。选一次 O(候选数)，没有人被跳过时不分配。
//! 渠道里先用会话上次用的账号（`Sticky`），额度快用完的靠后。
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use elaina_plugin::{Candidate, agent, operation};
use hyper::StatusCode;
use tokio::sync::Notify;

use crate::accounts::{Account, Block, Gate, InFlight, Job, Pool, Unfit};
use crate::config::{Channel, Config, ModelConfig};
use crate::names::{Names, is_marked};
use crate::plugins::{Advice, Plugins};
use crate::said::Said;
use crate::sticky::Sticky;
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
    concurrency: u32,
    rpm: u32,
}

/// 路由里的一个渠道，和它在上游的模型名。
struct Lane {
    channel: Arc<Channel>,
    /// 上游模型名与客户端请求的不同时才有值。
    rename: Option<Arc<str>>,
    /// 渠道自己说有这个模型。
    listed: bool,
    /// 第一个账号在这条路由里的编号，后面的依次加一。同一个账号换了上游模型就是另一个候选。
    first: u32,
    /// 不为空。这个渠道的所有路由共用一份。
    seats: Arc<[Seat]>,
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
    /// 按先后，前面的用不了才用后面的。
    lanes: Vec<Lane>,
    freed: Arc<Notify>,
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

impl Lane {
    fn slot(&self, at: usize) -> u32 {
        self.first + at as u32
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
                Strategy::LeastBusy => u64::from(seat.account.inflight.load(Relaxed)),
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

/// 一次选择的条件。
struct Ask<'a, C> {
    req: &'a RequestState,
    tried: &'a [u32],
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
            lanes.push(Lane { channel: source.channel.clone(), rename, listed, first, seats: seats.clone() });
        }
        let nearly = if config.quota_percent == 0 { u16::MAX } else { config.quota_percent * 10 };
        let keep = config.sticky_minutes * 60;
        Route { from, lanes, freed: pool.freed(), sticky: pool.sticky().clone(), keep, nearly }
    }

    /// 候选数。
    pub fn len(&self) -> usize {
        self.lanes.iter().map(|lane| lane.seats.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.lanes.is_empty()
    }

    fn mixed(&self) -> bool {
        self.lanes.iter().flat_map(|lane| lane.seats.iter()).any(|seat| seat.protocol != self.from)
    }

    /// 要不要知道是哪个会话：第一个渠道会固定账号，而且不止一个账号。
    pub fn sticky(&self) -> bool {
        self.keep != 0 && self.lanes.first().is_some_and(|lane| lane.channel.sticky && lane.seats.len() > 1)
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
        let find = |lane: &Lane| (0..lane.seats.len()).find(|at| lane.slot(*at) == slot);
        let Some((lane, at)) = self.lanes.iter().find_map(|lane| Some((lane, find(lane)?))) else { return };
        let gate = &lane.seats[at].gate;
        for other in self.lanes.iter().filter(|other| whole || other.rename == lane.rename) {
            for (at, seat) in other.seats.iter().enumerate() {
                if Arc::ptr_eq(&seat.gate, gate) && !tried.contains(&other.slot(at)) {
                    tried.push(other.slot(at));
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

    /// `avoid` 里的账号会不会仍被这条路由用到。和 `choose` 一个规则：第一个有可用候选的渠道里只剩名单上的账号。
    fn still_used(&self, req: &RequestState, plugins: &Plugins, avoid: &[u32], now_ms: i64, used: &mut BTreeSet<u32>) {
        let ask = Ask { req, tried: &[], now_ms, converts: |to| plugins.converter(self.from, to).is_some() };
        for lane in &self.lanes {
            let usable = |seat: &&Seat| self.skip(&ask, lane, seat, false).is_none();
            let mut open: Vec<&Seat> = lane.seats.iter().filter(usable).collect();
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
        for lane in &self.lanes {
            for seat in lane.seats.iter() {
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
        let seats = move |lane: &'a Lane| lane.seats.iter().filter(usable).map(move |seat| (&*lane.channel, &*seat.account));
        self.lanes.iter().flat_map(seats)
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
            for lane in &self.lanes {
                for seat in lane.seats.iter() {
                    if let Some(skip) = self.skip(ask, lane, seat, false) {
                        skipped.push((seat.account.id, skip.say(ask.now_ms)));
                    }
                }
            }
        }
        let mut soonest: Option<i64> = None;
        for guess in [false, true] {
            for lane in &self.lanes {
                scratch.spots.clear();
                for (at, seat) in lane.seats.iter().enumerate() {
                    if ask.tried.contains(&lane.slot(at)) {
                        continue;
                    }
                    match self.skip(ask, lane, seat, guess) {
                        None => scratch.spots.push(at),
                        Some(skip) => soonest = [soonest, skip.until_ms()].into_iter().flatten().min(),
                    }
                }
                while !scratch.spots.is_empty() {
                    let reasons = if first { Some(&mut *skipped) } else { None };
                    match self.settle(ask, lane, scratch, &advise, reasons) {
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

    /// 从一个渠道可用的候选里定一个。`Err` 是没占到位子的那个。
    fn settle<C>(
        &self,
        ask: &Ask<'_, C>,
        lane: &Lane,
        scratch: &mut Scratch,
        advise: &impl Fn(&[Candidate]) -> Advice,
        skipped: Option<&mut Vec<(u32, Said)>>,
    ) -> Option<Result<Pick, usize>> {
        let now_ms = ask.now_ms;
        let Scratch { spots, seen } = scratch;
        let native = |at: &usize| lane.seats[*at].protocol == self.from;
        if spots.iter().any(native) {
            spots.retain(native);
        }
        seen.clear();
        seen.extend(spots.iter().map(|at| {
            let seat = &lane.seats[*at];
            let (used_permille, reset_at_ms) = seat.account.used(now_ms);
            Candidate {
                channel: lane.channel.id,
                account: seat.account.id,
                used_permille,
                inflight: seat.account.inflight.load(Relaxed),
                reset_at_ms,
            }
        }));
        let advice = advise(seen);
        // 额度快用完的靠后。不知道什么时候重置的照常用：一直不用它，就再也收不到新的数字。
        let nearly = |c: &Candidate| (self.nearly..u16::MAX).contains(&c.used_permille) && c.reset_at_ms > now_ms;
        let avoided = |at: usize| at < 64 && (advice.avoid >> at) & 1 == 1 || nearly(&seen[at]);
        // 回避只在还有别人可用时算数，不会因此换到下一个渠道。
        let avoiding = (0..seen.len()).any(avoided) && (0..seen.len()).any(|at| !avoided(at));
        if let Some(skipped) = skipped.filter(|_| avoiding) {
            skipped.extend(advice.reasons.iter().cloned());
            let say = |c: &Candidate| Said::new("attempt.quota").with("percent", c.used_permille / 10);
            skipped.extend(seen.iter().filter(|c| nearly(c)).map(|c| (c.account, say(c))));
        }
        let sticky = lane.channel.sticky && ask.tried.is_empty();
        let bound = sticky.then(|| self.sticky.find(ask.req, self.keep)).flatten();
        let bound = bound.and_then(|account| seen.iter().position(|c| c.account == account));
        let (spot, why) = match bound.filter(|at| !(avoiding && avoided(*at))) {
            Some(at) => (spots[at], "attempt.sticky"),
            None => {
                if avoiding {
                    let mut at = 0;
                    spots.retain(|_| {
                        at += 1;
                        !avoided(at - 1)
                    });
                }
                let (at, why) = lane.choose(spots, now_ms)?;
                (at, if avoiding { "attempt.avoid" } else { why })
            }
        };
        let seat = &lane.seats[spot];
        let Some(guard) = InFlight::take(&seat.account, seat.concurrency, seat.rpm, now_ms) else {
            return Some(Err(spot));
        };
        Some(Ok(Pick {
            account: seat.account.clone(),
            channel: lane.channel.clone(),
            prefix: seat.prefix.clone(),
            gate: seat.gate.clone(),
            slot: lane.slot(spot),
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

    /// 能接这个协议的账号。API 密钥有原生的接口就用原生，没有就挑一个转换后损失最少的；`native` 时只要原生的。
    fn seats(&self, pool: &Pool, from: Protocol, native: bool) -> Arc<[Seat]> {
        use Protocol::{Chat, Gemini, Messages, Responses};
        let others: &[Protocol] = match from {
            _ if native => &[],
            Messages => &[Responses, Chat, Gemini],
            Responses => &[Messages, Chat, Gemini],
            Chat => &[Responses, Messages, Gemini],
            Gemini => &[],
        };
        let mut all = std::iter::once(&from).chain(others);
        let target = all.find_map(|protocol| Some((*protocol, self.prefix(*protocol)?)));
        let seat = |account: &Arc<Account>| {
            let (protocol, prefix) = match account.kind {
                AccountKind::ApiKey => target.clone()?,
                kind => (from, oauth::official(kind, from)?),
            };
            let config = account.config();
            Some(Seat {
                account: account.clone(),
                protocol,
                gate: pool.gate(self.channel.id, &prefix),
                prefix,
                priority: config.priority,
                concurrency: config.concurrency,
                rpm: config.rpm,
            })
        };
        self.accounts.iter().filter_map(seat).collect()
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
            for target in &model.targets {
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

        let mut all: BTreeSet<&str> = own.keys().copied().collect();
        for source in &sources {
            all.extend(source.models.iter().map(String::as_str));
            all.extend(source.channel.aliases.keys().map(String::as_str));
            all.extend(source.officials.keys().map(|name| &**name));
        }
        all.retain(|name| own.contains_key(name) || !index.is_off(name));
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
                    Route::new(config, pool, from, asked, wanted)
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
            let mut own = table.any.lanes.iter().flat_map(|lane| lane.seats.iter());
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
        let lanes = self.tables.iter().flat_map(|table| &table.any.lanes);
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
            [Strategy::RoundRobin, Strategy::Random, Strategy::MostLeft, Strategy::LeastBusy];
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
    /// 有没冷却的就不碰猜测冷却的，渠道按列表的先后，渠道里先用会话固定的账号、再用优先级数字小的，
    /// 固定的账号用不了就换别人，插件只影响先后、不影响还能不能重试。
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
        pool.sync(&config.channels, &config.proxy);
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
        let mut req = request();
        let job = Job { model: "m", op: operation::GENERATE, login: 0 };
        let mut picks = 0;
        let mut configs = 0;
        while configs < 1000 || picks < 40_000 {
            configs += 1;
            let config = random_config(&mut dice, &secrets);
            let pool = Pool::new(secrets.clone(), upstreams.clone());
            pool.sync(&config.channels, &config.proxy);
            let routes = Routes::build(&config, &pool, Names::default()).expect("routes");
            let route = routes.find(Protocol::Messages, "m").expect("route");
            let seats: Vec<&Seat> = route.lanes.iter().flat_map(|lane| lane.seats.iter()).collect();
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
                    // 一半的请求认得出会话，上次用的是任何一个账号。
                    req.facts.session = dice.roll(2);
                    let bound = seats[dice.roll(seats.len() as u64) as usize].account.id;
                    pool.sticky().bind(&req, bound, 0);
                    let shown = RefCell::new(Vec::new());
                    let ask = Ask { req: &req, tried: &tried, now_ms: now_ms(), converts: |_| false };
                    let picked = route.choose(&ask, &mut skipped, &mut Scratch::default(), |seen| {
                        *shown.borrow_mut() = seen.iter().map(|c| c.account).collect();
                        Advice { avoid, reasons: Vec::new() }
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
                    // 账号编号除以 100 是渠道编号，也是渠道的先后。
                    let ahead = |other: &u32| other / 100 < id / 100 && guessed.contains(other) == guessed.contains(&id);
                    assert!(!open.iter().any(ahead), "前面的渠道还能用");
                    let whole = (0..shown.len()).all(avoided);
                    let bound = shown.iter().position(|shown| *shown == bound && req.facts.session != 0);
                    if let Some(bound) = bound.filter(|at| tried.is_empty() && (whole || !avoided(*at))) {
                        assert_eq!(at, bound, "同一会话没有回到同一账号");
                    } else {
                        let priority = |id: u32| seats.iter().find(|s| s.account.id == id).map(|s| s.priority);
                        let left = (0..shown.len()).filter(|at| whole || !avoided(*at));
                        assert_eq!(priority(id), left.map(|at| priority(shown[at])).min().flatten(), "没有先用优先级高的");
                    }
                    left.remove(&id);
                    tried.push(pick.slot);
                }
            }
        }
    }
}
