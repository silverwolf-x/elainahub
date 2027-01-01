//! 账号的运行状态：凭据、冷却、在途、额度。改配置不清空，换凭据才重来。
//! 请求路径 O(1)：能不能用只读几个原子量，有冷却时才加锁。规则见 docs/plans/03-accounts.md。
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Instant;

use hyper::HeaderMap;
use hyper::header::{AUTHORIZATION, HeaderName, HeaderValue};
use serde_json::Value;
use tokio::sync::{Notify, Semaphore};

use crate::accounts::balance::Balance;
use crate::channels::discover::{self, AuthHeader};
use crate::config::{Channel, is_reference};
use crate::forward::upstream::{HttpClient, Upstreams};
use crate::routing::sticky::Sticky;
use crate::said::Said;
use crate::secrets::Secrets;
use crate::store::ledger::Payer;
use crate::types::{
    AccountConfig, AccountKind, AccountStatus, AccountView, Cause, Decision, HealthRow, LimitView, OAuthTokens, Origin,
    Protocol, QuotaWindow, RequestState, ResetCredits, Scope, Secret, Stop,
};
use crate::{App, now_ms, routing::rules};

pub mod balance;
pub mod catalog;
mod cooling;
mod health;
pub mod queue;
pub mod import;
pub mod oauth;
pub mod quota;
mod refresh;
pub mod spend;

pub(crate) use cooling::Block;
use cooling::{ANY_OP, Cooling, Key};
use health::Owner;

const RECENT: usize = 13;
/// 一个账号最多记这么多个额度窗口。名字是上游起的，不设界它能让列表一直变长。
const WINDOWS: usize = 8;
/// 令牌剩不到这么久，请求就等它刷新。
const MARGIN_MS: i64 = 60_000;

pub enum KeyCheck {
    Accepted,
    Rejected,
    Unknown,
}

/// 一次发往上游的尝试：开始时间，和发出前读到的账号与被拒版本。
#[derive(Clone, Copy)]
pub struct Sent {
    pub ms: i64,
    account: u64,
    seen: u64,
}

const BALANCE_USED_MS: i64 = 600_000;
const BALANCE_IDLE_MS: i64 = 6 * 3_600_000;

/// 余额该不该再查。没查过的马上查；用过的最多 10 分钟一次，没用的 6 小时一次；
/// 连续查不到就逐次加倍，最长 6 小时。
pub fn balance_stale(last: Option<&Balance>, failed: u32, used_ms: i64, now_ms: i64) -> bool {
    let Some(last) = last else { return true };
    let wait = match failed {
        0 if used_ms > last.checked_ms => BALANCE_USED_MS,
        0 => BALANCE_IDLE_MS,
        n => (BALANCE_USED_MS << (n - 1).min(6)).min(BALANCE_IDLE_MS),
    };
    now_ms - last.checked_ms >= wait
}
/// 登录账号查用量的间隔：用过的、空闲的、失败退避的上限。
const USAGE_USED_MS: i64 = 600_000;
const USAGE_IDLE_MS: i64 = 30 * 60_000;
const USAGE_BACKOFF_MS: i64 = 6 * 3_600_000;
const ANTHROPIC_BETA: HeaderName = HeaderName::from_static("anthropic-beta");
pub(crate) const OAUTH_BETA: &str = "oauth-2025-04-20";
const CHATGPT_ACCOUNT: HeaderName = HeaderName::from_static("chatgpt-account-id");
const X_API_KEY: HeaderName = HeaderName::from_static("x-api-key");
const X_GOOG_API_KEY: HeaderName = HeaderName::from_static("x-goog-api-key");

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

enum Auth {
    Key {
        key: HeaderValue,
        bearer: HeaderValue,
        only: Option<AuthHeader>,
    },
    Codex {
        bearer: HeaderValue,
        account: HeaderValue,
    },
    Claude {
        bearer: HeaderValue,
    },
    /// 客户端自带的登录，由转发那一步从请求里取回。
    Client,
}

/// 拼好的凭据头。请求只克隆 `Arc`。
pub struct HeaderSet {
    /// 凭据变一次加一。401 之后交给 `Pool::renew`，它就知道别人有没有刷新过。
    pub version: u32,
    auth: Auth,
    /// 账号自己要加的头。
    extra: Vec<(HeaderName, HeaderValue)>,
}

pub fn header_value(text: &str) -> Result<HeaderValue, Said> {
    let mut v = HeaderValue::from_str(text).map_err(|_| Said::new("login.key_chars"))?;
    v.set_sensitive(true);
    Ok(v)
}

impl HeaderSet {
    fn new(
        version: u32,
        config: &AccountConfig,
        preset: &str,
        secret: Option<&Secret>,
    ) -> Result<HeaderSet, AuthError> {
        let bearer = |token: &str| header_value(&format!("Bearer {token}")).map_err(AuthError::Failed);
        // 环境变量可能换过值，保存时查过也不算数。
        match secret {
            Some(Secret::ApiKey(sent)) | Some(Secret::OAuth(OAuthTokens { access: sent, .. })) => {
                oauth::refuse_refresh(sent).map_err(AuthError::Failed)?;
            }
            None => {}
        }
        let auth = match (config.kind, secret) {
            (AccountKind::ClientLogin, _) => Auth::Client,
            (_, None) => return Err(AuthError::Missing),
            // 自定义地址和环境变量里的令牌按密钥保存，发送时认令牌本身：发往哪里听渠道的，怎么鉴权听令牌的。
            (AccountKind::ApiKey, Some(Secret::ApiKey(key))) if oauth::claude_token(key) => {
                Auth::Claude { bearer: bearer(key)? }
            }
            (AccountKind::ApiKey, Some(Secret::ApiKey(key))) => Auth::Key {
                key: header_value(key).map_err(AuthError::Failed)?,
                bearer: bearer(key)?,
                only: discover::preset(preset).and_then(|p| p.auth_header),
            },
            (AccountKind::Codex, Some(Secret::OAuth(t))) => Auth::Codex {
                bearer: bearer(&t.access)?,
                account: header_value(&t.subject).map_err(AuthError::Failed)?,
            },
            (AccountKind::Claude, Some(Secret::OAuth(t))) => Auth::Claude { bearer: bearer(&t.access)? },
            _ => return Err(AuthError::Failed(Said::new("login.kind_mismatch"))),
        };
        let extra = config.headers.iter().map(|(name, value)| {
            let wrong = || AuthError::Failed(Said::new("login.header_invalid").with("name", name.as_str()));
            if is_reference(value) {
                return Err(AuthError::Failed(Said::new("login.header_lost").with("name", name.as_str())));
            }
            oauth::refuse_refresh(value).map_err(AuthError::Failed)?;
            let mut value = HeaderValue::from_str(value).map_err(|_| wrong())?;
            // 落盘时按密钥遮住。
            value.set_sensitive(true);
            Ok((name.parse::<HeaderName>().map_err(|_| wrong())?, value))
        });
        Ok(HeaderSet { version, auth, extra: extra.collect::<Result<_, AuthError>>()? })
    }

    pub fn apply(&self, protocol: Protocol, headers: &mut HeaderMap) {
        match &self.auth {
            Auth::Key { key, bearer, only } => match (only, protocol) {
                (Some(AuthHeader::Bedrock), Protocol::Messages) => {
                    headers.insert(X_API_KEY, key.clone());
                    headers.entry(HeaderName::from_static("anthropic-version"))
                        .or_insert(HeaderValue::from_static("2023-06-01"));
                }
                (Some(AuthHeader::XApiKey), _) => {
                    headers.insert(X_API_KEY, key.clone());
                }
                (Some(AuthHeader::XGoogApiKey), _) | (None, Protocol::Gemini) => {
                    headers.insert(X_GOOG_API_KEY, key.clone());
                }
                (Some(AuthHeader::Bearer | AuthHeader::Bedrock), _) | (None, Protocol::Chat | Protocol::Responses) => {
                    headers.insert(AUTHORIZATION, bearer.clone());
                }
                // 不知道对方读哪个，两个都给。
                (None, Protocol::Messages) => {
                    headers.insert(X_API_KEY, key.clone());
                    headers.insert(AUTHORIZATION, bearer.clone());
                }
            },
            Auth::Codex { bearer, account } => {
                headers.insert(AUTHORIZATION, bearer.clone());
                if !account.is_empty() {
                    headers.insert(CHATGPT_ACCOUNT, account.clone());
                }
            }
            Auth::Claude { bearer } => {
                headers.insert(AUTHORIZATION, bearer.clone());
                let has = |v: &HeaderValue| memchr::memmem::find(v.as_bytes(), OAUTH_BETA.as_bytes()).is_some();
                if protocol == Protocol::Messages && !headers.get_all(ANTHROPIC_BETA).iter().any(has) {
                    headers.append(ANTHROPIC_BETA, HeaderValue::from_static(OAUTH_BETA));
                }
            }
            Auth::Client => {}
        }
        for (name, value) in &self.extra {
            headers.insert(name.clone(), value.clone());
        }
    }

    /// 自定义头覆盖了账号凭据时，无法确定上游验证的是哪一把。
    fn credential(&self) -> Option<&str> {
        let bearer = match &self.auth {
            Auth::Key { bearer, .. } | Auth::Codex { bearer, .. } | Auth::Claude { bearer } => bearer,
            Auth::Client => return None,
        };
        let key = bearer.to_str().ok()?.strip_prefix("Bearer ")?;
        let conflict = self.extra.iter().any(|(name, value)| {
            (*name == AUTHORIZATION && value != bearer)
                || ((*name == X_API_KEY || *name == X_GOOG_API_KEY) && value.as_bytes() != key.as_bytes())
        });
        (!conflict && !key.is_empty()).then_some(key)
    }
}

/// 拿不到凭据。应该换下一个账号，不要再记惩罚：原因已经记在账号上。
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AuthError {
    /// 密钥解不开或没填。
    Missing,
    NeedsLogin(Said),
    /// 上游说账号被限制。
    Restricted(Said),
    Failed(Said),
}

impl From<AuthError> for Said {
    fn from(e: AuthError) -> Said {
        match e {
            AuthError::Missing => Said::new("login.key_unusable"),
            AuthError::NeedsLogin(why) => Said::new("login.needed").with("why", why),
            AuthError::Restricted(why) => Said::new("login.restricted").with("why", why),
            AuthError::Failed(why) => Said::new("login.no_credential").with("why", why),
        }
    }
}

/// `Job::op` 的这一位：Anthropic 快速模式。它有自己的限额（fast-mode 文档的 Rate limits），
/// 429 和 529 只挡快速请求，标准请求的 429 也不挡它。
const FAST: u8 = 0x80;

/// 这次尝试的冷却记在哪个操作上。快速与否看客户端写的层级，转成 Messages 时 `priority` 也算。
pub(crate) fn op_of(req: &RequestState, upstream: Protocol) -> u8 {
    let fast = match req.facts.tier.as_deref() {
        Some("fast") => true,
        Some("priority") => req.protocol != Protocol::Messages,
        _ => false,
    };
    if fast && upstream == Protocol::Messages { req.operation | FAST } else { req.operation }
}

/// 一次尝试要做的事，冷却按它细分。
#[derive(Clone, Copy)]
pub struct Job<'a> {
    /// 上游模型名。
    pub model: &'a str,
    /// 见 [`op_of`]。
    pub op: u8,
    /// `RequestState::login`。
    pub login: u64,
}

/// 一个渠道的一个协议地址，带它自己的冷却。改配置后只要地址没变就还是同一个。
pub struct Gate {
    channel: u32,
    prefix: Arc<str>,
    cooling: Cooling,
}

impl Gate {
    /// `alone` 是没有别家可用，推算的冷却只等到下一次试探。
    pub(crate) fn blocked(&self, job: &Job<'_>, now_ms: i64, alone: bool) -> Option<Block> {
        self.cooling.check(Key { login: 0, model: job.model, op: job.op }, now_ms, alone)
    }

    pub fn enter(&self, job: &Job<'_>, now_ms: i64) -> bool {
        self.cooling.enter(Key { login: 0, model: job.model, op: job.op }, now_ms)
    }
}

/// 一个账号现在不能用的原因。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unfit {
    /// 要用户处理：缺密钥、要重新登录、被限制。
    Stopped,
    Cooling(Block),
    /// 令牌过期了，刚刷新失败，这个时间之后再试。
    Token(i64),
    /// 并发位都在用，最早这时会空出来。
    Busy(i64),
    /// 这一分钟的请求数到了上限，下一分钟再试。
    Minute(i64),
}

struct Live {
    version: u32,
    secret: Option<Secret>,
    headers: Result<Arc<HeaderSet>, AuthError>,
}

#[derive(Default)]
struct State {
    catalog: catalog::Catalog,
    recent: VecDeque<bool>,
    windows: Vec<QuotaWindow>,
    bad_quota: u32,
    last_error: Option<Said>,
    last_used_ms: i64,
    /// 最近一次查到的余额，和连续查不到的次数。换了凭据就清掉。
    balance: Option<Balance>,
    balance_failed: u32,
    /// 最近一次查官方用量的时间、连续失败次数和原因。
    usage_checked_ms: i64,
    usage_failed: u32,
    usage_error: Option<Said>,
    plan_expires_ms: Option<i64>,
    reset_credits: Option<ResetCredits>,
    /// 上面两项没查到的原因。没查到时保留旧值。
    extras_error: Vec<Said>,
    stopped: Option<AuthError>,
    /// 停用的分类和时间，只在 `stopped` 有值时有意义。
    stopped_as: Option<(Cause, i64)>,
    /// 已经存盘的停用记录的键，撤销时按它删。
    stopped_row: Option<String>,
    /// 连续几次 R31。
    refused: u32,
    token: refresh::Token,
}

impl State {
    fn push(&mut self, ok: bool, now_ms: i64) {
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(ok);
        self.last_used_ms = now_ms;
    }

    /// 最满的窗口：千分比和重置时间。按模型细分的窗口（标签里有空格）不算，它不代表整个账号。
    fn fullest(&self, now_ms: i64) -> (u16, i64) {
        let whole = self.windows.iter().filter(|w| !w.label.contains(' '));
        let used = whole.map(|w| {
            let passed = w.reset_at_ms != 0 && w.reset_at_ms <= now_ms;
            if passed { (0, 0) } else { (w.used_permille, w.reset_at_ms) }
        });
        used.max().unwrap_or((u16::MAX, 0))
    }
}

use queue::Queues;

pub struct Account {
    pub id: u32,
    pub generation: u64,
    pub channel: u32,
    pub kind: AccountKind,
    /// 官方 Anthropic 渠道上的 API 密钥：它查的是限额，不是余额。
    official: AtomicBool,
    /// 低 32 位为在途数，高位标记排队和已转交的名额。
    lanes: [queue::Lane; 2],
    limits: AtomicU64,
    /// 分钟号和这一分钟的请求数，各占 32 位。
    minute: AtomicU64,
    /// 最满窗口的千分比（低 16 位）和重置时间（Unix 秒，其余位）。
    used: AtomicU64,
    /// 上次是第几个被选中的，越小越久没轮到。
    pub turn: AtomicU64,
    /// 账号和渠道都启用着。
    active: AtomicBool,
    stopped: AtomicBool,
    /// 记过几次 R31 或成功。尝试发出前读下，失败回来时没变才算新的一次被拒；变了说明它和记下的那次同时在途。
    refusals: AtomicU64,
    /// 令牌到期时间。0 表示不会过期或不知道。
    expires_ms: AtomicI64,
    /// 刷新失败后，这个时间之前不再试。
    retry_ms: AtomicI64,
    cooling: Cooling,
    config: RwLock<Arc<AccountConfig>>,
    live: RwLock<Live>,
    state: Mutex<State>,
    /// 同一账号同时只有一个刷新。
    refreshing: tokio::sync::Mutex<()>,
    checking: tokio::sync::Mutex<()>,
    queues: Arc<Queues>,
}

impl Account {
    fn new(
        channel: &Channel,
        config: &AccountConfig,
        secret: Option<Secret>,
        old: Option<&Account>,
        queues: &Arc<Queues>,
    ) -> Account {
        let version = old.map_or(1, |old| read(&old.live).version + 1);
        let mut state = State::default();
        if let Some(old) = old {
            let old = lock(&old.state);
            state.recent.clone_from(&old.recent);
            state.last_used_ms = old.last_used_ms;
        }
        state.token.obtained_ms = now_ms();
        let expires_ms = match &secret {
            Some(Secret::OAuth(t)) => t.expires_at_ms,
            _ => 0,
        };
        let headers = HeaderSet::new(version, config, &channel.preset, secret.as_ref()).map(Arc::new);
        static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
        Account {
            id: config.id,
            generation: NEXT_GENERATION.fetch_add(1, Relaxed),
            channel: channel.id,
            kind: config.kind,
            official: AtomicBool::new(official_key(channel, config)),
            lanes: Default::default(),
            limits: AtomicU64::new(queue::limits(config)),
            minute: AtomicU64::new(0),
            used: AtomicU64::new(u64::from(u16::MAX)),
            turn: AtomicU64::new(0),
            active: AtomicBool::new(channel.enabled && config.enabled),
            stopped: AtomicBool::new(headers.is_err()),
            refusals: AtomicU64::new(0),
            expires_ms: AtomicI64::new(expires_ms),
            retry_ms: AtomicI64::new(0),
            cooling: Cooling::default(),
            config: RwLock::new(Arc::new(config.clone())),
            live: RwLock::new(Live { version, secret, headers }),
            state: Mutex::new(state),
            refreshing: tokio::sync::Mutex::new(()),
            checking: tokio::sync::Mutex::new(()),
            queues: queues.clone(),
        }
    }

    pub fn config(&self) -> Arc<AccountConfig> {
        read(&self.config).clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// 发往上游之前调用，`ms` 是这次尝试的开始时间。
    pub fn sent(&self, ms: i64) -> Sent {
        Sent { ms, account: self.generation, seen: self.refusals.load(Acquire) }
    }

    /// 凭据刚被上游接受：连续被拒清零，之前发出、后回来的被拒不再算。调用方拿着 `state` 锁。
    fn authenticated(&self, s: &mut State) {
        s.refused = 0;
        self.refusals.fetch_add(1, Release);
    }

    /// 凭据没变，只换配置。
    fn configure(&self, channel: &Channel, config: &AccountConfig) {
        *write(&self.config) = Arc::new(config.clone());
        self.limits.store(queue::limits(config), Relaxed);
        self.official.store(official_key(channel, config), Relaxed);
        self.active.store(channel.enabled && config.enabled, Relaxed);
        let mut live = write(&self.live);
        live.headers = HeaderSet::new(live.version, config, &channel.preset, live.secret.as_ref()).map(Arc::new);
        let broken = live.headers.is_err();
        drop(live);
        let state = self.state();
        self.stopped.store(broken || state.stopped.is_some(), Relaxed);
        drop(state);
        self.changed();
    }

    fn headers(&self) -> Result<Arc<HeaderSet>, AuthError> {
        read(&self.live).headers.clone()
    }

    /// `claude setup-token` 生成的令牌：按 OAuth 发送，没有刷新令牌。
    fn long_lived(&self) -> bool {
        matches!(&read(&self.live).secret, Some(Secret::OAuth(t)) if t.refresh.is_empty())
    }

    fn refused_reason(&self) -> Said {
        Said::new(match self.kind {
            AccountKind::ApiKey => "login.key_invalid",
            AccountKind::Claude if self.long_lived() => "login.setup_token_dead",
            AccountKind::Claude | AccountKind::Codex => "reason.invalid",
            AccountKind::ClientLogin => return Cause::Refused.say(),
        })
    }

    /// Claude 的长期令牌和 API 密钥没有用量接口，额度只写在回答的头里。
    fn limits_in_headers(&self) -> bool {
        self.official.load(Relaxed) || self.kind == AccountKind::Claude && self.long_lived()
    }

    /// 查的是限额窗口（登录账号和官方 Anthropic 密钥），其余查余额。
    pub fn plan_quota(&self) -> bool {
        matches!(self.kind, AccountKind::Codex | AccountKind::Claude) || self.official.load(Relaxed)
    }

    /// 停用的原因。
    fn trouble(&self) -> Option<AuthError> {
        self.headers().err().or_else(|| self.state().stopped.clone())
    }

    fn stop(&self, why: AuthError, cause: Cause, at_ms: i64) {
        self.stop_locked(&mut self.state(), why, cause, at_ms);
        self.changed();
    }

    fn stop_locked(&self, state: &mut State, why: AuthError, cause: Cause, at_ms: i64) {
        state.stopped = Some(why);
        state.stopped_as = Some((cause, at_ms));
        self.stopped.store(true, Relaxed);
    }

    fn key<'a>(&self, job: &Job<'a>, scope: Scope) -> Key<'a> {
        let login = if self.kind == AccountKind::ClientLogin { job.login } else { 0 };
        match scope {
            Scope::Account => Key { login, model: "", op: ANY_OP },
            _ => Key { login, model: job.model, op: job.op },
        }
    }

    pub(crate) fn is_stopped(&self) -> bool {
        !self.active.load(Relaxed) || self.stopped.load(Relaxed)
    }

    /// 停用、冷却和令牌，不看上限。
    pub fn unfit(&self, job: &Job<'_>, now_ms: i64) -> Option<Unfit> {
        if self.is_stopped() {
            return Some(Unfit::Stopped);
        }
        let (expires, retry) = (self.expires_ms.load(Relaxed), self.retry_ms.load(Relaxed));
        if expires != 0 && expires <= now_ms && retry > now_ms {
            return Some(Unfit::Token(retry));
        }
        self.cooling.check(self.key(job, Scope::AccountModel), now_ms, false).map(Unfit::Cooling)
    }

    pub(crate) fn accepts_reference(&self, now_ms: i64) -> bool {
        let expires = self.expires_ms.load(Relaxed);
        !self.is_stopped() && (expires == 0 || expires > now_ms)
    }

    pub fn inflight(&self) -> u32 {
        (self.lanes[0].count.load(Relaxed) as u32).saturating_add(self.lanes[1].count.load(Relaxed) as u32)
    }


    /// 最满窗口的千分比和重置时间。不知道时是 `(u16::MAX, 0)`。
    pub fn used(&self, now_ms: i64) -> (u16, i64) {
        let packed = self.used.load(Relaxed);
        let (used, reset_ms) = (packed as u16, (packed >> 16) as i64 * 1000);
        if reset_ms == 0 || reset_ms > now_ms {
            return (used, reset_ms);
        }
        self.publish_used(&self.state(), now_ms)
    }

    fn publish_used(&self, state: &State, now_ms: i64) -> (u16, i64) {
        let (used, reset_ms) = state.fullest(now_ms);
        self.used.store((reset_ms.max(0) as u64 / 1000) << 16 | u64::from(used), Relaxed);
        (used, reset_ms)
    }

    fn windows(&self, store: Option<&crate::store::Store>, seen: Vec<QuotaWindow>, bad: u32, now_ms: i64) {
        if seen.is_empty() && bad == 0 {
            return;
        }
        let group = match &read(&self.live).secret {
            Some(Secret::OAuth(t)) => Some(format!("{:?}:{}", self.kind, t.plan)),
            _ => None,
        };
        let mut state = self.state();
        state.bad_quota = state.bad_quota.saturating_add(bad);
        for window in seen {
            if let (Some(store), Some(group)) = (store, &group)
                && matches!(self.kind, AccountKind::Claude | AccountKind::Codex)
            {
                store.quota_reading(self.id, group, &window);
            }
            match state.windows.iter_mut().find(|w| w.label == window.label) {
                Some(old) => *old = window,
                None => {
                    let oldest = state.windows.iter().enumerate().min_by_key(|(_, w)| w.reset_at_ms).map(|(at, _)| at);
                    if let Some(at) = oldest.filter(|_| state.windows.len() >= WINDOWS) {
                        state.windows.remove(at);
                    }
                    state.windows.push(window);
                }
            }
        }
        self.publish_used(&state, now_ms);
    }

    fn view(&self, gates: &[Arc<Gate>], now_ms: i64) -> AccountView {
        use elaina_plugin::operation;
        let config = self.config();
        let trouble = self.trouble();
        let job = Job { model: "", op: ANY_OP, login: 0 };
        let whole = self.cooling.check(self.key(&job, Scope::Account), now_ms, false).map(|b| AccountStatus::Cooling {
            until_ms: b.until_ms,
            rule: b.rule,
            reason: if b.rule == 31 { self.refused_reason() } else { rules::describe(b.rule) },
        });
        let mut limited = Vec::new();
        let mut limit = |what: Said, b: Block| {
            let reason = rules::describe(b.rule);
            limited.push(LimitView { what, until_ms: b.until_ms, rule: b.rule, reason });
        };
        for (model, op, block) in self.cooling.active(now_ms) {
            match (model.is_empty(), op) {
                (true, _) if self.kind == AccountKind::ClientLogin => limit(Said::new("login.limit_client"), block),
                (true, _) => {}
                (false, op) => {
                    let what = Said::new(match op {
                        op if op & FAST != 0 => "login.limit_fast",
                        operation::COUNT_TOKENS => "login.limit_count",
                        operation::COMPACT => "login.limit_compact",
                        operation::ALPHA_SEARCH => "login.limit_search",
                        _ => "login.limit_model",
                    });
                    limit(what.with("model", &*model), block);
                }
            }
        }
        for gate in gates {
            let prefix = &gate.prefix;
            for (model, op, block) in gate.cooling.active(now_ms) {
                let what = Said::new(match op {
                    _ if model.is_empty() => "login.limit_address",
                    op if op & FAST != 0 => "login.limit_fast_route",
                    operation::COUNT_TOKENS => "login.limit_count_route",
                    operation::COMPACT => "login.limit_compact_route",
                    operation::ALPHA_SEARCH => "login.limit_search_route",
                    _ => "login.limit_route",
                });
                limit(what.with("address", &**prefix).with("model", &*model), block);
            }
        }
        let retry_ms = self.retry_ms.load(Relaxed);
        let full = self.full(0, now_ms, 0).is_some();
        let expires_ms = self.expires_ms.load(Relaxed);
        let expired = expires_ms != 0 && expires_ms <= now_ms;
        let live = read(&self.live);
        let s = self.state();
        let stop = s.stopped_as.filter(|_| s.stopped.is_some());
        let stop = stop.map(|(cause, at_ms)| Stop { cause, at_ms });
        let status = match trouble {
            _ if !config.enabled => AccountStatus::Disabled,
            Some(AuthError::Restricted(reason)) => AccountStatus::Restricted { reason, stop },
            Some(AuthError::NeedsLogin(reason) | AuthError::Failed(reason)) => {
                AccountStatus::NeedsLogin { reason, stop }
            }
            Some(why @ AuthError::Missing) => AccountStatus::NeedsLogin { reason: why.into(), stop: None },
            None if s.token.busy => AccountStatus::Refreshing,
            None => match whole {
                Some(cooling) => cooling,
                None if expired && retry_ms > now_ms => AccountStatus::Cooling {
                    until_ms: retry_ms,
                    rule: 35,
                    reason: Said::new("reason.refresh_failed"),
                },
                None if full => AccountStatus::Full,
                None => AccountStatus::Ready,
            },
        };
        let mut notice = s.token.notice(retry_ms, now_ms);
        if self.kind != AccountKind::ApiKey && oauth::endpoints().local {
            notice.push(Said::new("login.test_switch"));
        }
        if s.bad_quota > 0 {
            notice.push(Said::new("login.bad_quota").with("n", s.bad_quota));
        }
        notice.extend(s.catalog.error.iter().cloned());
        notice.extend_from_slice(&s.extras_error);
        let (key_tail, email, plan, token_expires_at_ms) = match &live.secret {
            Some(Secret::ApiKey(key)) => (key_tail(key), String::new(), String::new(), None),
            Some(Secret::OAuth(t)) => {
                let tail = if self.kind == AccountKind::Claude && t.refresh.is_empty() {
                    key_tail(&t.access)
                } else {
                    String::new()
                };
                (tail, t.email.clone(), t.plan.clone(), Some(t.expires_at_ms).filter(|at| *at != 0))
            }
            None => Default::default(),
        };
        AccountView {
            id: self.id,
            label: config.label.clone(),
            note: config.note.clone(),
            kind: self.kind,
            plan_quota: self.plan_quota(),
            key_tail,
            email,
            plan,
            enabled: config.enabled,
            priority: config.priority,
            concurrency: config.concurrency,
            rpm: config.rpm,
            proxy: crate::forward::upstream::mask_proxy(&config.proxy),
            status,
            limited,
            notice,
            windows: s.windows.clone(),
            balance: s.balance.clone(),
            usage_checked_ms: s.usage_checked_ms,
            usage_error: s.usage_error.clone(),
            plan_expires_ms: s.plan_expires_ms,
            reset_credits: s.reset_credits,
            inflight: self.inflight(),
            token_expires_at_ms,
            last_error: s.last_error.clone(),
            last_used_ms: s.last_used_ms,
            headers: config.headers.iter().map(|(name, value)| (name.clone(), masked(value))).collect(),
            recent: s.recent.iter().copied().collect(),
        }
    }
}

fn official_key(channel: &Channel, config: &AccountConfig) -> bool {
    config.kind == AccountKind::ApiKey && official_anthropic(channel)
}

/// 渠道地址是不是 Anthropic 官方接口。
pub fn official_anthropic(channel: &Channel) -> bool {
    let official = oauth::official(AccountKind::Claude, Protocol::Messages);
    discover::normalize(&channel.base_url)
        .is_ok_and(|(base, _)| official.is_some_and(|api| api.strip_suffix("/v1") == Some(&*base)))
}

/// 界面上的请求头的值：短的一个字都不给，长的给末 4 位。真的值不会用这几个圆点开头。
pub const MASK: &str = "••••";

/// 遮住后的样子。
pub fn masked(value: &str) -> String {
    format!("{MASK}{}", key_tail(value))
}

/// 末 4 位。太短的密钥一位都不给。
pub fn key_tail(key: &str) -> String {
    let count = key.chars().count();
    if count < 12 { String::new() } else { key.chars().skip(count - 4).collect() }
}

/// 首次按自然分钟对齐，此后用单调时间，系统回拨也最多等到下个分钟边界。
/// 返回当前窗口的打包值和剩余毫秒。旧采样不能覆盖已经推进的窗口。
fn rpm_window(packed: u64) -> (u64, i64) {
    static START: OnceLock<(Instant, i64)> = OnceLock::new();
    let &(start, offset) = START.get_or_init(|| (Instant::now(), now_ms().rem_euclid(60_000)));
    let elapsed = start.elapsed().as_millis() as i64 + offset;
    let window = ((elapsed / 60_000) as u64) << 32;
    (packed.max(window), 60_000 - elapsed % 60_000)
}

/// 占着一个并发位的守卫。请求取消时也会归还。
pub struct InFlight(Arc<Account>, bool);


type Gates = HashMap<u32, Vec<Arc<Gate>>>;

pub struct Core {
    secrets: Arc<Secrets>,
    upstreams: Arc<Upstreams>,
    /// 全局代理，`sync` 时记下。
    proxy: RwLock<String>,
    /// 凭据连续被拒几次就停用，0 是不停用，`sync` 时记下。
    auto_disable_times: AtomicU32,
    accounts: RwLock<HashMap<u32, Arc<Account>>>,
    channels: RwLock<HashMap<u32, Arc<Channel>>>,
    gates: Mutex<Gates>,
    /// 换凭据时持有：改配置和刷新落盘不能交错，否则旧令牌会盖掉新的。
    swap: Mutex<()>,
    /// 有账号变了，叫醒后台重新算到期时间。
    wake: Notify,
    queues: Arc<Queues>,
    sticky: Arc<Sticky>,
    quota_store: OnceLock<crate::store::Store>,
    /// 存一条要跨重启的冷却。
    save: OnceLock<Box<dyn Fn(HealthRow) + Send + Sync>>,
}

/// 导入一个账号之前，先看是不是已经有了。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    New,
    /// 同一个账号，换上新的凭据，名称、优先级和统计不变。
    Update(u32),
    /// 同一个账号，网关里的凭据不比它旧，什么都不用做。
    Keep(u32),
}

pub struct Pool(Arc<Core>);

/// Unix 毫秒写成 RFC 3339。
pub fn utc(ms: i64) -> String {
    let ms = ms.max(0);
    let (date, secs) = (elaina_plugin::clock::date(ms), ms / 1000);
    let (year, month, day) = (date / 10_000, date / 100 % 100, date % 100);
    let (h, m, s) = (secs / 3600 % 24, secs / 60 % 60, secs % 60);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}Z")
}

impl Pool {
    pub fn new(secrets: Arc<Secrets>, upstreams: Arc<Upstreams>) -> Pool {
        Pool(Arc::new(Core {
            secrets,
            upstreams,
            proxy: RwLock::default(),
            auto_disable_times: AtomicU32::default(),
            accounts: RwLock::default(),
            channels: RwLock::default(),
            gates: Mutex::default(),
            swap: Mutex::default(),
            wake: Notify::new(),
            queues: Arc::default(),
            sticky: Arc::default(),
            quota_store: OnceLock::new(),
            save: OnceLock::new(),
        }))
    }

    /// 让账号集合和配置一致。凭据没变的账号保留运行状态。
    pub fn sync(&self, channels: &[Channel], proxy: &str, auto_disable_times: u32) {
        let core = &self.0;
        let _swap = lock(&core.swap);
        proxy.clone_into(&mut write(&core.proxy));
        core.auto_disable_times.store(auto_disable_times, Relaxed);
        let mut next = HashMap::new();
        {
            let accounts = read(&core.accounts);
            for (channel, config) in channels.iter().flat_map(|c| c.accounts.iter().map(move |a| (c, a))) {
                let secret = match core.secrets.resolve(&config.secret) {
                    Some(Secret::ApiKey(value)) if config.kind == AccountKind::Claude && config.secret.starts_with("env:") => {
                        oauth::claude_token(&value).then(|| oauth::setup_token(value))
                    }
                    other => other,
                };
                let old = accounts.get(&config.id).filter(|old| old.channel == channel.id);
                let account = match old {
                    Some(old) if old.kind == config.kind && core.holds(old, secret.as_ref()) => {
                        old.configure(channel, config);
                        old.clone()
                    }
                    _ => Arc::new(Account::new(channel, config, secret, old.map(|a| &**a), &core.queues)),
                };
                next.insert(config.id, account);
            }
        }
        let old = std::mem::replace(&mut *write(&core.accounts), next);
        for account in old.values().filter(|a| !core.current(a)) {
            account.active.store(false, Relaxed);
            account.changed();
            core.forget_stopped(account);
        }
        let new = channels.iter().map(|c| (c.id, Arc::new(c.clone()))).collect();
        let before = std::mem::replace(&mut *write(&core.channels), new);
        // 地址改了，读过的余额是旧地址的；改记到站点上了，账号上的就不要了。
        let stale = |c: &&Channel| {
            before.get(&c.id).is_some_and(|old| old.base_url != c.base_url || (old.wallet.is_none() && c.wallet.is_some()))
        };
        for channel in channels.iter().filter(stale) {
            self.forget_balance(channel.id, false);
        }
        lock(&core.gates).retain(|id, _| channels.iter().any(|c| c.id == *id));
        core.wake.notify_one();
    }

    /// 启动时补回“上次用”（账号编号和毫秒时间），它只在内存里。
    pub fn keep_last_used(&self, saved: Vec<(u32, i64)>) {
        for (id, at_ms) in saved {
            if let Some(account) = self.get(id) {
                account.state().last_used_ms = at_ms;
            }
        }
    }

    pub fn get(&self, id: u32) -> Option<Arc<Account>> {
        read(&self.0.accounts).get(&id).cloned()
    }

    /// 同一个渠道的同一个地址永远是同一个 `Gate`。
    pub fn gate(&self, channel: u32, prefix: &Arc<str>) -> Arc<Gate> {
        let mut gates = lock(&self.0.gates);
        let gates = gates.entry(channel).or_default();
        if let Some(gate) = gates.iter().find(|gate| gate.prefix == *prefix) {
            return gate.clone();
        }
        let gate = Arc::new(Gate { channel, prefix: prefix.clone(), cooling: Cooling::default() });
        gates.push(gate.clone());
        gate
    }

    /// 会话上次用的账号。
    pub fn sticky(&self) -> &Arc<Sticky> {
        &self.0.sticky
    }

    /// 取凭据头。令牌快过期时在这里等刷新，至多 10 秒。平时 O(1)。
    pub async fn auth(&self, a: &Arc<Account>) -> Result<Arc<HeaderSet>, AuthError> {
        if a.stopped.load(Relaxed)
            && let Some(why) = a.trouble()
        {
            return Err(why);
        }
        let current = a.headers()?;
        let expires = a.expires_ms.load(Relaxed);
        let left = expires - now_ms();
        // 续不了的用到到期为止。过期后走刷新那条路停用账号，没有刷新令牌时它不发请求。
        if expires == 0 || left > MARGIN_MS || left > 0 && a.long_lived() {
            return Ok(current);
        }
        match self.0.refreshed(a, current.version, false).await {
            Ok(()) => a.headers(),
            Err(_) if expires > now_ms() => Ok(current),
            Err(why) => Err(why),
        }
    }

    /// 401 之后刷新一次。`seen_version` 是发请求时用的 `HeaderSet::version`，别人已经刷新过就直接返回。
    pub async fn renew(&self, a: &Arc<Account>, seen_version: u32) -> Result<(), AuthError> {
        match a.kind {
            AccountKind::Claude if a.long_lived() => Err(AuthError::NeedsLogin(Said::new("login.setup_token_dead"))),
            AccountKind::Codex | AccountKind::Claude => self.0.refreshed(a, seen_version, false).await,
            _ => Err(AuthError::Failed(Said::new("login.not_refreshable"))),
        }
    }

    fn find(&self, id: u32) -> Result<Arc<Account>, Said> {
        self.get(id).ok_or_else(|| Said::new("error.account_missing"))
    }

    /// 用户点了「刷新令牌」。已经停用的也再试一次。
    pub async fn refresh(&self, id: u32) -> Result<(), Said> {
        let a = self.find(id)?;
        if !matches!(a.kind, AccountKind::Codex | AccountKind::Claude) {
            return Err(Said::new("login.not_refreshable"));
        }
        // 走到刷新里会把还能用的账号停掉。
        if a.long_lived() {
            return Err(Said::new("login.setup_token_fixed"));
        }
        let version = read(&a.live).version;
        self.0.refreshed(&a, version, true).await.map_err(Said::from)
    }

    /// 丢掉这个渠道读过的余额，下一轮重新查。`failed` 时只丢读失败的。O(账号数)。
    pub fn forget_balance(&self, channel: u32, failed: bool) {
        for a in read(&self.0.accounts).values().filter(|a| a.channel == channel) {
            let mut state = a.state();
            if !failed || state.balance.as_ref().is_some_and(|b| b.error.is_some()) {
                (state.balance, state.balance_failed) = (None, 0);
            }
        }
    }

    /// 现在就查一次余额。只有用密钥的账号有余额；结果（包括查不到的原因）记在账号上。
    pub async fn balance(&self, id: u32) -> Result<Balance, Said> {
        let a = self.find(id)?;
        let key = match &read(&a.live).secret {
            Some(Secret::ApiKey(key)) => key.clone(),
            _ => return Err(Said::new("balance.keys_only")),
        };
        let channel = read(&self.0.channels).get(&a.channel).cloned().ok_or_else(|| Said::new("error.account_missing"))?;
        let client = self.0.upstreams.for_account(&channel, &a, &read(&self.0.proxy))?;
        let (base, _) = discover::normalize(&channel.base_url)?;
        let last = a.state().balance.as_ref().map_or("", |b| b.source);
        let sent = a.sent(now_ms());
        let (mut found, auth) = balance::read(&client, &base, &key, last).await;
        // 读的时候地址改了，这次读到的是旧地址的。
        if read(&self.0.channels).get(&a.channel).is_none_or(|now| now.base_url != channel.base_url) {
            return Ok(found);
        }
        self.checked_key(&a, auth, sent);
        let mut state = a.state();
        if found.error.is_some() {
            state.balance_failed = state.balance_failed.saturating_add(1);
            // 这次没读到，下次还是先试上次成功的接口。
            found.source = last;
        } else {
            state.balance_failed = 0;
        }
        state.balance = Some(found.clone());
        Ok(found)
    }

    /// 连请求都发不出去（代理或地址写错）：同样记在账号上，免得每两秒重试。
    pub fn balance_broken(&self, id: u32, why: Said) {
        let Some(a) = self.get(id) else { return };
        if a.plan_quota() {
            return;
        }
        let mut state = a.state();
        state.balance_failed = state.balance_failed.saturating_add(1);
        let source = state.balance.as_ref().map_or("", |b| b.source);
        state.balance = Some(Balance { source, checked_ms: now_ms(), error: Some(why), ..Balance::default() });
    }

    /// 到时间该自己查余额的账号，跳过已停用和共用站点余额的账号。O(账号数)，不在请求路径上。
    pub fn balance_due(&self, now_ms: i64) -> Vec<u32> {
        let channels = read(&self.0.channels);
        let accounts = read(&self.0.accounts);
        let due = accounts.values().filter(|a| {
            if a.kind != AccountKind::ApiKey || a.plan_quota() || !a.active.load(Relaxed) || a.stopped.load(Relaxed) {
                return false;
            }
            if channels.get(&a.channel).is_some_and(|c| c.wallet.is_some()) {
                return false;
            }
            let s = a.state();
            balance_stale(s.balance.as_ref(), s.balance_failed, s.last_used_ms, now_ms)
        });
        due.map(|a| a.id).collect()
    }

    /// 余额记在站点上、还有账号开着的站点，和它的账号最近一次被用的时间。O(账号数)。
    pub fn wallets_used(&self) -> BTreeMap<u32, i64> {
        let channels = read(&self.0.channels);
        let accounts = read(&self.0.accounts);
        let mut sites = BTreeMap::new();
        for a in accounts.values().filter(|a| a.kind == AccountKind::ApiKey && a.active.load(Relaxed)) {
            if let Some(site) = channels.get(&a.channel).and_then(|c| c.wallet) {
                let used = sites.entry(site).or_insert(0);
                *used = a.state().last_used_ms.max(*used);
            }
        }
        sites
    }

    /// 这个账号的余额记在哪个站点上。
    pub fn wallet_of(&self, id: u32) -> Option<u32> {
        let channel = self.get(id)?.channel;
        read(&self.0.channels).get(&channel)?.wallet
    }

    /// 到时间该查限额的账号：没查过的、窗口刚重置的马上查；用过的 10 分钟一次，空闲的 30 分钟一次；
    /// 停用的不查；连续失败逐次加倍，最长 6 小时。长期令牌和 API 密钥查一次要发一句话，长期令牌还会开始一个新的 5 小时窗口，
    /// 所以只在什么都不知道时查一次，之后靠真实请求的响应头和手动刷新。O(账号数)，不在请求路径上。
    pub fn usage_due(&self, now_ms: i64, warmup_seconds: u64) -> Vec<Arc<Account>> {
        let accounts = read(&self.0.accounts);
        let due = accounts.values().filter(|a| {
            if !a.plan_quota()
                || !a.active.load(Relaxed)
                || a.stopped.load(Relaxed)
                || a.checking.try_lock().is_err()
            {
                return false;
            }
            let once = a.limits_in_headers();
            let s = a.state();
            let checked = s.usage_checked_ms;
            let cooling = || a.cooling.check(Key { login: 0, model: "", op: ANY_OP }, now_ms, false).is_some();
            let codex_idle = a.kind == AccountKind::Codex && (s.last_used_ms <= checked || cooling());
            if codex_idle && (warmup_seconds == 0 || a.inflight() != 0) {
                return false;
            }
            if checked == 0 {
                return !once || s.windows.is_empty();
            }
            let reset = || s.windows.iter().any(|w| w.reset_at_ms > checked && w.reset_at_ms <= now_ms);
            let wait = match s.usage_failed {
                0 if once => return false,
                0 if reset() => 0,
                0 if codex_idle => (warmup_seconds * 1000) as i64,
                0 if s.last_used_ms > checked => USAGE_USED_MS,
                0 => USAGE_IDLE_MS,
                n => {
                    let base = if codex_idle { (warmup_seconds * 1000) as i64 } else { USAGE_USED_MS };
                    base.saturating_mul(1 << (n - 1).min(15)).min(USAGE_BACKOFF_MS.max(base))
                },
            };
            now_ms - checked >= wait
        });
        due.cloned().collect()
    }

    /// 查账号的限额，不管它有没有用量接口。点击、刚登录和定时任务调用，合起来同时最多查 4 个，其余排队。
    /// 成功但要告诉用户什么时返回那句话。
    pub async fn limits(&self, app: &Arc<App>, a: Arc<Account>, notify: bool) -> Result<Option<Said>, Said> {
        self.query_limits(app, a, notify, false).await
    }

    /// 后台预热只查询额度；订阅到期、重置券仍由导入、活跃检查和手动刷新读取。
    pub async fn scheduled_limits(&self, app: &Arc<App>, a: Arc<Account>) -> Result<Option<Said>, Said> {
        self.query_limits(app, a, false, true).await
    }

    async fn query_limits(&self, app: &Arc<App>, a: Arc<Account>, notify: bool, scheduled: bool) -> Result<Option<Said>, Said> {
        static SLOTS: Semaphore = Semaphore::const_new(4);
        // 同一账号排队期间已有查询完成时直接复用，避免重复发送计费请求。
        let before = a.state().usage_checked_ms;
        let _turn = a.checking.lock().await;
        {
            let state = a.state();
            if state.usage_checked_ms != before {
                return match &state.usage_error {
                    Some(why) if state.usage_failed != 0 => Err(why.clone()),
                    note => Ok(note.clone()),
                };
            }
        }
        let _slot = SLOTS.acquire().await.expect("从不关闭");
        if !self.0.current(&a) {
            return Err(Said::new("login.changed_meanwhile"));
        }
        let warmup = scheduled && a.kind == AccountKind::Codex && {
            let s = a.state();
            s.last_used_ms <= s.usage_checked_ms
                || a.cooling.check(Key { login: 0, model: "", op: ANY_OP }, now_ms(), false).is_some()
        };
        if scheduled && (!a.active.load(Relaxed) || a.stopped.load(Relaxed)) { return Ok(None); }
        if warmup && (a.inflight() != 0 || !app.snapshot().plugins.codex_fidelity().is_some_and(|p| p.quota_warmup_seconds > 0)) {
            return Ok(None);
        }
        let done = if a.limits_in_headers() {
            self.ask_hi(app, &a).await
        } else {
            self.ask_usage(&a, !warmup).await.map(|()| None)
        };
        let done = self.checked(&a, done);
        let accounts = read(&self.0.accounts);
        if accounts.get(&a.id).is_some_and(|now| Arc::ptr_eq(now, &a)) {
            let code = format!("usage.{}", a.id);
            if let Err(why) = &done {
                if notify {
                    app.notices.raise(
                        "info",
                        &code,
                        Said::new("notice.usage_unread").with("id", a.id).with("detail", why.clone()),
                    );
                }
            } else {
                app.notices.clear(&code);
            }
        }
        done
    }

    /// 查官方用量接口，更新额度窗口，并记下时间和失败原因。
    pub async fn usage(&self, id: u32) -> Result<(), Said> {
        let a = self.find(id)?;
        let done = self.ask_usage(&a, true).await.map(|()| None);
        self.checked(&a, done).map(drop)
    }

    /// 只写发请求时的账号。查询期间可能已经在同一编号下换了凭据。
    fn checked(&self, a: &Account, done: Result<Option<Said>, Said>) -> Result<Option<Said>, Said> {
        let done = done.map_err(|why| self.0.secrets.mask_said(why, &[]));
        let mut state = a.state();
        state.usage_checked_ms = now_ms();
        match &done {
            Ok(note) => (state.usage_failed, state.usage_error) = (0, note.clone()),
            Err(why) => {
                state.usage_failed = state.usage_failed.saturating_add(1);
                state.usage_error = Some(why.clone());
            }
        }
        done
    }

    async fn ask_usage(&self, a: &Arc<Account>, extras: bool) -> Result<(), Said> {
        if !matches!(a.kind, AccountKind::Codex | AccountKind::Claude) {
            return Err(Said::new("login.usage_only"));
        }
        let channel = read(&self.0.channels).get(&a.channel).cloned().ok_or_else(|| Said::new("error.account_missing"))?;
        let client = self.0.upstreams.for_account(&channel, a, &read(&self.0.proxy))?;
        let mut renewed = false;
        loop {
            let auth = self.auth(a).await?;
            let mut headers = HeaderMap::new();
            auth.apply(Protocol::Messages, &mut headers);
            let sent = a.sent(now_ms());
            let result = oauth::usage(&client, a.kind, headers).await;
            let known = auth.credential().is_some();
            if known && matches!(&result, Ok(_) | Err((200, ..))) {
                self.0.revive(a);
            }
            match result {
                Ok(windows) => {
                    a.windows(self.0.quota_store.get(), windows, 0, now_ms());
                    if extras && a.kind == AccountKind::Codex {
                        self.codex_extras(a, &client).await;
                    }
                    return Ok(());
                }
                Err((status, true, why)) if known => {
                    let why = if renewed || status != 401 {
                        why
                    } else {
                        match self.renew(a, auth.version).await {
                            Ok(()) => {
                                renewed = true;
                                continue;
                            }
                            Err(error) => error.into(),
                        }
                    };
                    self.refused(a, sent);
                    return Err(why);
                }
                Err((_, _, why)) => return Err(why),
            }
        }
    }

    /// 发一句 hi，最多回 1 个 token，从回答的头里读限额，照样记账。被限流的回答也带着限额。
    /// 长期令牌先问 Fable（只有它的回答带 Fable 周限额），没读到再问 Haiku；API 密钥只问一次 Haiku。
    async fn ask_hi(&self, app: &Arc<App>, a: &Arc<Account>) -> Result<Option<Said>, Said> {
        let channel = read(&self.0.channels).get(&a.channel).cloned().ok_or_else(|| Said::new("error.account_missing"))?;
        let client = self.0.upstreams.for_account(&channel, a, &read(&self.0.proxy))?;
        let token = a.kind == AccountKind::Claude;
        let names = discover::preset("anthropic").map(|p| p.login_names.as_slice()).unwrap_or_default();
        let wanted: &[&str] = if token { &["fable", "haiku"] } else { &["haiku"] };
        let models = wanted.iter().filter_map(|family| names.iter().find(|name| name.contains(family)));
        let prefix = oauth::official(AccountKind::Claude, Protocol::Messages).ok_or_else(|| Said::new("login.usage_none"))?;
        let system = token.then(|| {
            let mut forced = discover::Forced::default();
            let system = serde_json::json!([{"type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude."}]);
            forced.set.insert("system".into(), system);
            forced
        });
        let auth = self.auth(a).await?;
        let credential = auth.credential();
        let payer = Payer::of(app, Origin::Probe, &channel, a.id);
        let apply = |protocol, headers: &mut HeaderMap| {
            if token {
                headers.insert(ANTHROPIC_BETA, HeaderValue::from_static(
                    "claude-code-20250219,oauth-2025-04-20,interleaved-thinking-2025-05-14",
                ));
                headers.insert("x-app", HeaderValue::from_static("cli"));
                headers.insert("anthropic-dangerous-direct-browser-access", HeaderValue::from_static("true"));
            }
            auth.apply(protocol, headers);
        };
        let mut failed = Said::new("login.usage_none");
        for model in models {
            let to = (Protocol::Messages, &*prefix, model.as_str());
            let sent = a.sent(now_ms());
            let asked = discover::ask(&payer, &client, to, ("hi", 1), None, system.as_ref(), &apply).await;
            let reply = asked.sent.map_err(|f| f.message)?;
            if let Some(rule) = rules::claude_generation_rejection(
                a.kind,
                elaina_plugin::operation::GENERATE,
                reply.status,
                &reply.body,
            ) {
                let why = rules::describe(rule);
                return Err(Said::new("login.usage_refused").with("why", why));
            }
            if rules::bad_key(reply.status, &reply.body) {
                if credential.is_none() {
                    return Err(Said::new("detect.http").with("status", reply.status));
                }
                self.refused(a, sent);
                return Err(a.refused_reason());
            }
            if reply.ok() && credential.is_some() {
                self.0.revive(a);
            }
            let (windows, bad) = quota::read(&reply.headers, now_ms());
            let accepted = reply.ok() || reply.status == 429;
            if accepted && !windows.is_empty() {
                a.windows(self.0.quota_store.get(), windows, bad, now_ms());
                return Ok(None);
            }
            let refused = || {
                let why = match credential {
                    Some(value) => reply.describe(value),
                    None => Said::new("detect.http").with("status", reply.status),
                };
                Said::new("login.usage_refused").with("why", why)
            };
            if !token {
                // 官方没给限额头时只说密钥的状态，不编数字。
                return match reply.status {
                    _ if memchr::memmem::find(&reply.body, b"credit balance").is_some() => Err(Said::new("login.key_exhausted")),
                    _ if accepted => Ok(Some(Said::new("login.key_no_limits"))),
                    _ => Err(refused()),
                };
            }
            failed = if reply.ok() {
                Said::new("login.usage_unknown")
            } else {
                refused()
            };
        }
        Err(failed)
    }

    /// 订阅到期和重置券。查不到的保留旧值，原因显示在账号的提醒里。
    async fn codex_extras(&self, a: &Arc<Account>, client: &HttpClient) {
        let subject = match &read(&a.live).secret {
            Some(Secret::OAuth(t)) => t.subject.clone(),
            _ => return,
        };
        let auth = match self.auth(a).await {
            Ok(auth) => auth,
            Err(why) => {
                let say = Said::new("login.extras_failed").with("why", Said::from(why));
                a.state().extras_error = vec![self.0.secrets.mask_said(say, &[])];
                return;
            }
        };
        let mut headers = HeaderMap::new();
        auth.apply(Protocol::Messages, &mut headers);
        let (expires, credits) =
            tokio::join!(oauth::subscription(client, headers.clone(), &subject), oauth::reset_credits(client, headers));
        let mut failed = Vec::new();
        let mut state = a.state();
        match expires {
            Ok(expires) => state.plan_expires_ms = expires,
            Err(why) => failed.push(Said::new("login.subscription_failed").with("why", why)),
        }
        match credits {
            Ok(credits) => state.reset_credits = Some(credits),
            Err(why) => failed.push(Said::new("login.credits_failed").with("why", why)),
        }
        state.extras_error = failed.into_iter().map(|say| self.0.secrets.mask_said(say, &[])).collect();
    }

    /// 用户确认后用掉一张重置券，然后马上查用量。
    pub async fn use_reset_credit(&self, id: u32) -> Result<Said, Said> {
        let a = self.find(id)?;
        if a.kind != AccountKind::Codex {
            return Err(Said::new("login.credits_codex_only"));
        }
        let channel = read(&self.0.channels).get(&a.channel).cloned().ok_or_else(|| Said::new("error.account_missing"))?;
        let client = self.0.upstreams.for_account(&channel, &a, &read(&self.0.proxy))?;
        let auth = self.auth(&a).await?;
        let mut headers = HeaderMap::new();
        auth.apply(Protocol::Messages, &mut headers);
        let code = oauth::consume_reset_credit(&client, headers).await?;
        let say = match self.usage(id).await {
            Ok(()) => Said::new("login.reset_done"),
            Err(why) => Said::new("login.reset_unread").with("why", why),
        };
        Ok(say.with("code", code))
    }

    /// 登录账号的 CLIProxyAPI 格式，现有导入直接认。结果带令牌，只能交给点了导出的用户。
    pub fn export(&self, ids: &[u32]) -> Result<String, Said> {
        let mut files = Vec::with_capacity(ids.len());
        for &id in ids {
            let a = self.find(id)?;
            let kind = match a.kind {
                AccountKind::Codex => "codex",
                AccountKind::Claude => "claude",
                _ => return Err(Said::new("login.export_only")),
            };
            let Some(Secret::OAuth(t)) = read(&a.live).secret.clone() else {
                return Err(Said::new("login.token_unread"));
            };
            if t.refresh.is_empty() {
                return Err(Said::new("login.export_setup_token"));
            }
            files.push(serde_json::json!({
                "type": kind, "access_token": t.access, "refresh_token": t.refresh,
                "account_id": t.subject, "email": t.email, "expired": utc(t.expires_at_ms),
            }));
        }
        serde_json::to_string_pretty(&files).map_err(crate::secrets::raw)
    }

    /// 临时密钥、试填的地址和检测期间更换的凭据都不归到现有账号。
    /// 渠道检测发出前记下。账号不存在时 [`Self::probed`] 不会用它。
    pub(crate) fn sent(&self, id: u32) -> Sent {
        let now_ms = now_ms();
        self.get(id).map_or(Sent { ms: now_ms, account: 0, seen: 0 }, |a| a.sent(now_ms))
    }

    pub(crate) fn probed(&self, payer: &Payer<'_>, base: &str, key: &str, result: KeyCheck, sent: Sent) {
        let Some(a) = self.get(payer.account.0) else { return };
        if a.id == 0 || a.channel != payer.channel.0
            || read(&self.0.channels).get(&a.channel).is_none_or(|c| c.base_url != base)
            || !matches!(&read(&a.live).secret, Some(Secret::ApiKey(secret)) if secret == key)
        {
            return;
        }
        self.checked_key(&a, result, sent);
    }

    fn checked_key(&self, a: &Account, result: KeyCheck, sent: Sent) {
        match result {
            KeyCheck::Accepted => self.0.revive(a),
            KeyCheck::Rejected => self.refused(a, sent),
            KeyCheck::Unknown => {}
        }
    }

    /// 手动测试的回答和真实请求记同一份账号状态。只记成功和账号本身的错（R31、402、403、429）：
    /// 别的错可能只是测试请求的写法上游不收，不能因此冷却好账号。`sent` 见 [`Self::punish`]。
    pub fn tested(&self, a: &Account, prefix: &str, model: &str, reply: &discover::Reply, sent: Sent) {
        let gate = self.gate(a.channel, &prefix.into());
        let job = Job { model, op: elaina_plugin::operation::GENERATE, login: 0 };
        if reply.ok() {
            self.0.revive(a);
            self.succeed(a, &gate, &job, &reply.headers);
        } else if matches!(reply.status, 400..=403 | 429) {
            let decision = rules::classify(&rules::Seen {
                status: reply.status,
                headers: &reply.headers,
                body: &reply.body,
                lost: None,
                op: job.op,
                kind: a.kind,
                now_ms: now_ms(),
                renewed: a.kind == AccountKind::Claude && a.long_lived(),
                stripped: false,
                auto_cache: false,
                remote: false,
                sealed: false,
            });
            if reply.status != 400 || decision.rule == 31 {
                self.punish(a, &gate, &job, &decision, sent);
            }
        }
    }

    /// R31 只作用于被拒的账号，和探测的模型、协议地址无关。
    /// 发出之后账号又记过被拒或成功的，和记下的那次同时在途，同一批只算一次。发出后账号对象换过的照常算。
    fn refused(&self, a: &Account, sent: Sent) {
        let now_ms = now_ms();
        let why = a.refused_reason();
        let mut s = a.state();
        // 版本只在 state 锁里改，比较和加一不会和别的请求交错。
        let seen = a.refusals.load(Relaxed);
        if sent.account == a.generation && sent.seen != seen {
            return;
        }
        a.refusals.store(seen + 1, Release);
        s.push(false, now_ms);
        s.last_error = Some(why.clone());
        s.refused = s.refused.saturating_add(1);
        let limit = self.0.auto_disable_times.load(Relaxed);
        let stop = limit != 0 && s.refused >= limit && s.stopped.is_none();
        a.cooling.punish(Key { login: 0, model: "", op: ANY_OP }, 31, None, sent.ms, now_ms);
        if stop {
            a.stop_locked(&mut s, AuthError::NeedsLogin(why), Cause::Refused, now_ms);
        }
        drop(s);
        if stop {
            self.0.save_stopped(a);
        }
        a.changed();
    }

    /// `sent` 是这次尝试发出前记下的，`gate` 和 `job` 决定冷却落在哪一格。
    pub fn punish(&self, a: &Account, gate: &Gate, job: &Job<'_>, d: &Decision, sent: Sent) {
        if d.rule == 31 {
            self.refused(a, sent);
            return;
        }
        let now_ms = now_ms();
        let mut s = a.state();
        s.push(false, now_ms);
        s.last_error = Some(rules::describe(d.rule));
        drop(s);
        let (cooling, key, owner) = match d.scope {
            Scope::None => return,
            Scope::Endpoint => (&gate.cooling, Key { login: 0, model: "", op: ANY_OP }, Owner::Gate(gate)),
            Scope::Route => {
                // 对话、搜索、数 token、压缩各走各的接口，一个坏了不停别的。529 和过载（R50）在快速请求上只说明快速档没容量。
                let op = if d.rule == 50 { job.op } else { job.op & !FAST };
                (&gate.cooling, Key { login: 0, model: job.model, op }, Owner::Gate(gate))
            }
            Scope::Account | Scope::AccountModel => (&a.cooling, a.key(job, d.scope), Owner::Account(a)),
        };
        if cooling.punish(key, d.rule, d.until_ms, sent.ms, now_ms) {
            match d.scope {
                Scope::Endpoint | Scope::Route => self.0.queues.changed_gate(gate),
                _ => a.changed(),
            }
            if let Some(until_ms) = d.until_ms {
                self.0.save_cooldown(owner, key, until_ms, d.rule);
            }
        }
    }

    pub fn succeed(&self, a: &Account, gate: &Gate, job: &Job<'_>, headers: &HeaderMap) {
        self.observe(a, headers);
        let now_ms = now_ms();
        if gate.cooling.succeed(Key { login: 0, model: job.model, op: job.op }, now_ms) {
            self.0.queues.recovered();
        }
        let mut s = a.state();
        a.cooling.succeed(a.key(job, Scope::AccountModel), now_ms);
        a.authenticated(&mut s);
        s.push(true, now_ms);
    }

    /// 从响应头里读额度窗口。失败的响应也读。
    pub fn observe(&self, a: &Account, headers: &HeaderMap) {
        // 客户端登录的额度属于当前工作区，不能写入共用账号。
        if a.kind == AccountKind::ClientLogin {
            return;
        }
        let now_ms = now_ms();
        let (windows, bad) = quota::read(headers, now_ms);
        a.windows(self.0.quota_store.get(), windows, bad, now_ms);
    }

    pub fn attach_quota(&self, store: crate::store::Store) {
        self.0.quota_store.get_or_init(|| store);
    }

    /// 按编号直接取，O(这个渠道的账号数)。
    pub fn views(&self, channel: &Channel) -> Vec<AccountView> {
        let gates = lock(&self.0.gates).get(&channel.id).cloned().unwrap_or_default();
        let accounts = read(&self.0.accounts);
        let now_ms = now_ms();
        let mine = channel.accounts.iter().filter_map(|a| accounts.get(&a.id));
        let mut views: Vec<AccountView> = mine.map(|a| a.view(&gates, now_ms)).collect();
        if let Some(store) = self.0.quota_store.get() {
            store.quota_totals(&mut views);
        }
        // 稳定排序，同优先级照配置里的先后。
        views.sort_by_key(|v| v.priority);
        views
    }

    /// 停用了、要告诉用户的账号：编号、名称和原因。
    pub fn dead(&self) -> Vec<(u32, Value, Said)> {
        let accounts = read(&self.0.accounts);
        let dead = accounts.values().filter(|a| a.config().enabled);
        dead.filter_map(|a| {
            let state = a.state();
            let why = state.stopped.clone()?;
            let why = match (state.stopped_as, why) {
                (Some((Cause::Refused, _)), AuthError::NeedsLogin(reason)) => reason,
                (Some((cause, _)), _) => cause.say(),
                (None, why) => why.into(),
            };
            drop(state);
            let config = a.config();
            let name = match config.label.as_str() {
                "" => Said::new("login.account_n").with("id", a.id).into(),
                label => label.into(),
            };
            Some((a.id, name, why))
        })
        .collect()
    }

    /// 解除冷却和停用，连同渠道地址上的冷却。
    pub fn reset(&self, id: u32) {
        let Some(account) = self.get(id) else { return };
        account.cooling.reset(|key| self.0.save_cooldown(Owner::Account(&account), key, 0, 0));
        account.retry_ms.store(0, Relaxed);
        self.0.revive(&account);
        for gate in lock(&self.0.gates).get(&account.channel).into_iter().flatten() {
            gate.cooling.reset(|key| self.0.save_cooldown(Owner::Gate(gate), key, 0, 0));
        }
        self.0.queues.recovered();
        self.0.wake.notify_one();
    }

    /// 批量粘贴时一次收齐长期令牌，避免每行都扫描整个网关。
    pub fn setup_tokens(&self) -> HashMap<String, u32> {
        read(&self.0.accounts).values().filter_map(|a| {
            let live = read(&a.live);
            match &live.secret {
                Some(Secret::OAuth(t)) if t.refresh.is_empty() => Some((t.access.clone(), a.id)),
                _ => None,
            }
        }).collect()
    }

    /// 这份凭据是不是已经有了。登录账号在整个网关里找，因为同一个刷新令牌只能有一个主人；API 密钥只在本渠道找。
    pub fn place(&self, channel: u32, secret: &Secret) -> Place {
        for (id, account) in read(&self.0.accounts).iter() {
            let live = read(&account.live);
            match (secret, &live.secret) {
                (Secret::ApiKey(new), Some(Secret::ApiKey(old))) if account.channel == channel && new == old => {
                    return Place::Keep(*id);
                }
                (Secret::OAuth(new), Some(Secret::OAuth(old))) if oauth::same_account(new, old) => {
                    let usable = !account.stopped.load(Relaxed);
                    let (fixed, was_fixed) = (new.refresh.is_empty(), old.refresh.is_empty());
                    // 同一个长期令牌这次写了到期时间，补上。能续期的不补，免得丢掉刷新令牌；环境变量里的没地方存。
                    let dated = usable && fixed && was_fixed && new.access == old.access
                        && old.expires_at_ms == 0 && new.expires_at_ms > 0
                        && account.config().secret.starts_with("secret:");
                    if dated {
                        return Place::Update(*id);
                    }
                    let known = !fixed && new.refresh == old.refresh
                        || new.origin == old.origin
                        || self.0.spent(account, &new.refresh);
                    let older = usable
                        && match (fixed, was_fixed) {
                            // 能续期的不换成不能续期的，反过来总是换。
                            (true, false) => true,
                            (false, true) => false,
                            // 不知道什么时候到期，比不出新旧，听用户的。
                            (true, true) if new.expires_at_ms == 0 => false,
                            _ => new.expires_at_ms <= old.expires_at_ms,
                        };
                    return if known || older { Place::Keep(*id) } else { Place::Update(*id) };
                }
                _ => {}
            }
        }
        Place::New
    }

    /// 后台任务：提前刷新令牌、重试写盘、关掉闲置的代理连接池。启动后运行到程序退出。
    pub fn background(&self) -> impl Future<Output = ()> + Send + use<> {
        refresh::background(self.0.clone())
    }
}
