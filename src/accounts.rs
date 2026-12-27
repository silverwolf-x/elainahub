//! 账号的运行状态：凭据、冷却、在途、额度。改配置不清空，换凭据才重来。
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use hyper::HeaderMap;
use hyper::header::{AUTHORIZATION, HeaderName, HeaderValue};

use crate::config::Channel;
use crate::rules;
use crate::secrets::Secrets;
use crate::types::{AccountConfig, AccountKind, AccountStatus, AccountView, Decision, Protocol, QuotaWindow, Secret};
use crate::upstream::Upstreams;

const RECENT: usize = 13;
/// 头名、窗口名、换算成千分比的倍数。
const WINDOWS: [(&str, &str, f64); 4] = [
    ("anthropic-ratelimit-unified-5h-utilization", "5小时窗口", 1000.0),
    ("anthropic-ratelimit-unified-7d-utilization", "7天窗口", 1000.0),
    ("x-codex-primary-used-percent", "主窗口", 10.0),
    ("x-codex-secondary-used-percent", "次窗口", 10.0),
];

/// 拼好的凭据头。请求只克隆 `Arc`。
pub struct HeaderSet {
    key: HeaderValue,
    bearer: HeaderValue,
    /// 账号自己要加的头。
    pub extra: Vec<(HeaderName, HeaderValue)>,
}

pub fn header_value(text: &str) -> Result<HeaderValue, String> {
    let mut v = HeaderValue::from_str(text).map_err(|_| "密钥含有不能放进请求头的字符".to_string())?;
    v.set_sensitive(true);
    Ok(v)
}

impl HeaderSet {
    pub fn api_key(key: &str) -> Result<HeaderSet, String> {
        Ok(HeaderSet { key: header_value(key)?, bearer: header_value(&format!("Bearer {key}"))?, extra: Vec::new() })
    }

    pub fn apply(&self, protocol: Protocol, headers: &mut HeaderMap) {
        match protocol {
            Protocol::Messages => {
                headers.insert(HeaderName::from_static("x-api-key"), self.key.clone());
                headers.insert(AUTHORIZATION, self.bearer.clone());
            }
            Protocol::Gemini => {
                headers.insert(HeaderName::from_static("x-goog-api-key"), self.key.clone());
            }
            Protocol::Chat | Protocol::Responses => {
                headers.insert(AUTHORIZATION, self.bearer.clone());
            }
        }
        for (name, value) in &self.extra {
            headers.insert(name.clone(), value.clone());
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AuthError {
    /// 密钥解不开或没填。
    Missing,
    NeedsLogin(String),
    Failed(String),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::Missing => f.write_str("密钥不可用，请重新填写"),
            AuthError::NeedsLogin(why) => write!(f, "需要重新登录：{why}"),
            AuthError::Failed(why) => write!(f, "取不到凭据：{why}"),
        }
    }
}

#[derive(Default)]
struct State {
    /// Unix 毫秒。0 表示没有冷却。
    until_ms: i64,
    rule: u8,
    streak: u32,
    recent: VecDeque<bool>,
    windows: Vec<QuotaWindow>,
    last_error: String,
    last_used_ms: i64,
    requests: u64,
    errors: u64,
}

impl State {
    fn push(&mut self, ok: bool, now_ms: i64) {
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(ok);
        self.requests += 1;
        self.errors += u64::from(!ok);
        self.last_used_ms = now_ms;
    }
}

pub struct Account {
    pub id: u32,
    pub channel: u32,
    pub kind: AccountKind,
    /// 凭据变一次加一。
    pub version: u32,
    pub inflight: AtomicU32,
    /// 最满的额度窗口，千分比。`u16::MAX` 表示不知道。
    pub used: AtomicU16,
    config: RwLock<Arc<AccountConfig>>,
    secret: Option<Secret>,
    headers: Option<Arc<HeaderSet>>,
    state: Mutex<State>,
}

impl Account {
    pub fn config(&self) -> Arc<AccountConfig> {
        self.config.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 有凭据可用。
    pub fn has_auth(&self) -> bool {
        self.headers.is_some()
    }

    /// 仍在冷却时返回恢复时间。
    pub fn cooling(&self, now_ms: i64) -> Option<i64> {
        Some(self.state().until_ms).filter(|until| *until > now_ms)
    }

    pub fn recent(&self) -> Vec<bool> {
        self.state().recent.iter().copied().collect()
    }

    fn view(&self, now_ms: i64) -> AccountView {
        let config = self.config();
        let s = self.state();
        let status = if !config.enabled {
            AccountStatus::Disabled
        } else if !self.has_auth() {
            AccountStatus::NeedsLogin { reason: AuthError::Missing.to_string() }
        } else if s.until_ms > now_ms {
            AccountStatus::Cooling { until_ms: s.until_ms, rule: s.rule, reason: rules::describe(s.rule).into() }
        } else {
            AccountStatus::Ready
        };
        let (key_tail, email, plan, token_expires_at_ms) = match &self.secret {
            Some(Secret::ApiKey(key)) => (key_tail(key), String::new(), String::new(), None),
            Some(Secret::OAuth(t)) => (String::new(), t.email.clone(), t.plan.clone(), Some(t.expires_at_ms)),
            None => Default::default(),
        };
        AccountView {
            id: self.id,
            label: config.label.clone(),
            kind: self.kind,
            key_tail,
            email,
            plan,
            enabled: config.enabled,
            priority: config.priority,
            weight: config.weight,
            concurrency: config.concurrency,
            rpm: config.rpm,
            proxy: config.proxy.clone(),
            status,
            windows: s.windows.clone(),
            inflight: self.inflight.load(Relaxed),
            token_expires_at_ms,
            last_error: s.last_error.clone(),
            last_used_ms: s.last_used_ms,
            requests: s.requests,
            errors: s.errors,
        }
    }
}

fn key_tail(key: &str) -> String {
    let skip = key.chars().count().saturating_sub(4);
    key.chars().skip(skip).collect()
}

/// 在途计数的守卫。请求取消时也会归还。
pub struct InFlight(Arc<Account>);

impl InFlight {
    pub fn new(account: &Arc<Account>) -> InFlight {
        account.inflight.fetch_add(1, Relaxed);
        InFlight(account.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.inflight.fetch_sub(1, Relaxed);
    }
}

pub struct Pool {
    secrets: Arc<Secrets>,
    /// 刷新令牌、查额度和测试账号时用，走账号自己的代理。
    #[expect(dead_code, reason = "A2 的刷新和测试用")]
    pub(crate) upstreams: Arc<Upstreams>,
    accounts: RwLock<HashMap<u32, Arc<Account>>>,
}

fn same_secret(a: &Option<Secret>, b: &Option<Secret>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Secret::ApiKey(a)), Some(Secret::ApiKey(b))) => a == b,
        (Some(Secret::OAuth(a)), Some(Secret::OAuth(b))) => a.subject == b.subject && a.refresh == b.refresh,
        _ => false,
    }
}

impl Pool {
    pub fn new(secrets: Arc<Secrets>, upstreams: Arc<Upstreams>) -> Pool {
        Pool { secrets, upstreams, accounts: RwLock::default() }
    }

    /// 让账号集合和配置一致。凭据没变的账号保留运行状态。
    pub fn sync(&self, channels: &[Channel]) {
        let mut accounts = self.accounts.write().unwrap_or_else(PoisonError::into_inner);
        let mut next = HashMap::new();
        for (channel, config) in channels.iter().flat_map(|c| c.accounts.iter().map(move |a| (c, a))) {
            let secret = self.secrets.resolve(&config.secret);
            let old = accounts.get(&config.id);
            let account = match old {
                Some(old) if old.channel == channel.id && same_secret(&old.secret, &secret) => {
                    *old.config.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(config.clone());
                    old.clone()
                }
                _ => {
                    let headers = match &secret {
                        Some(Secret::ApiKey(key)) => HeaderSet::api_key(key)
                            .inspect_err(|e| eprintln!("账号 {}：{e}", config.label))
                            .ok()
                            .map(Arc::new),
                        _ => None,
                    };
                    Arc::new(Account {
                        id: config.id,
                        channel: channel.id,
                        kind: config.kind,
                        version: old.map_or(1, |old| old.version + 1),
                        inflight: AtomicU32::new(0),
                        used: AtomicU16::new(u16::MAX),
                        config: RwLock::new(Arc::new(config.clone())),
                        secret,
                        headers,
                        state: Mutex::default(),
                    })
                }
            };
            next.insert(config.id, account);
        }
        *accounts = next;
    }

    pub fn get(&self, id: u32) -> Option<Arc<Account>> {
        self.accounts.read().unwrap_or_else(PoisonError::into_inner).get(&id).cloned()
    }

    /// 取凭据头。登录账号快过期时在这里刷新（A2）。
    pub async fn auth(&self, account: &Account) -> Result<Arc<HeaderSet>, AuthError> {
        account.headers.clone().ok_or(AuthError::Missing)
    }

    /// 401 之后刷新一次。`seen_version` 是发请求时用的凭据版本（A2）。
    pub async fn renew(&self, _account: &Account, _seen_version: u32) -> Result<(), AuthError> {
        Err(AuthError::NeedsLogin("API 密钥不能刷新".into()))
    }

    /// 立即刷新令牌（A2）。
    pub async fn refresh(&self, _id: u32) -> Result<(), String> {
        Err("这个版本还不支持刷新".into())
    }

    /// 查官方用量接口，更新额度窗口（A2）。
    pub async fn usage(&self, _id: u32) -> Result<(), String> {
        Err("这个版本还不支持查额度".into())
    }

    /// 测试账号，返回给人看的结果（A2）。
    pub async fn test(&self, _id: u32) -> Result<String, String> {
        Err("这个版本还不支持测试".into())
    }

    /// `started_ms` 是请求发出的时间。`model` 和 `op` 给细分的冷却范围用（A2）。
    pub fn punish(&self, a: &Account, _c: &Channel, _model: &str, _op: u8, d: &Decision, _started_ms: i64) {
        let now_ms = crate::now_ms();
        let mut s = a.state();
        s.push(false, now_ms);
        s.last_error = rules::describe(d.rule).into();
        if d.scope == crate::types::Scope::None {
            return;
        }
        s.rule = d.rule;
        s.until_ms = d.until_ms.unwrap_or_else(|| {
            s.streak += 1;
            now_ms + [5_000, 15_000, 60_000][(s.streak.min(3) - 1) as usize]
        });
    }

    pub fn succeed(&self, a: &Account, _c: &Channel, _model: &str, _op: u8, headers: &HeaderMap) {
        self.observe(a, headers);
        let mut s = a.state();
        s.until_ms = 0;
        s.streak = 0;
        s.push(true, crate::now_ms());
    }

    /// 从响应头里读额度窗口。失败的响应也读。
    pub fn observe(&self, a: &Account, headers: &HeaderMap) {
        for (header, label, scale) in WINDOWS {
            let Some(v) = headers.get(header).and_then(|v| v.to_str().ok()?.parse::<f64>().ok()) else {
                continue;
            };
            let used_permille = (v * scale).clamp(0.0, 1000.0) as u16;
            let seen = QuotaWindow { label: label.into(), used_permille, reset_at_ms: 0, seen_at_ms: crate::now_ms() };
            let mut s = a.state();
            match s.windows.iter_mut().find(|w| w.label == label) {
                Some(window) => *window = seen,
                None => s.windows.push(seen),
            }
            let fullest = s.windows.iter().map(|w| w.used_permille).max().unwrap_or(u16::MAX);
            a.used.store(fullest, Relaxed);
        }
    }

    pub fn views(&self, channel: u32) -> Vec<AccountView> {
        let accounts = self.accounts.read().unwrap_or_else(PoisonError::into_inner);
        let now_ms = crate::now_ms();
        let mut views: Vec<AccountView> =
            accounts.values().filter(|a| a.channel == channel).map(|a| a.view(now_ms)).collect();
        views.sort_by_key(|v| (v.priority, v.id));
        views
    }

    /// 解除冷却。
    pub fn reset(&self, id: u32) {
        if let Some(account) = self.get(id) {
            let mut s = account.state();
            s.until_ms = 0;
            s.streak = 0;
        }
    }
}
