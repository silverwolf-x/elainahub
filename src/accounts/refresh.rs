//! 令牌刷新：同一账号同时只刷一次，先落盘再启用。规则见 docs/plans/05-token-refresh.md。
//! 后台每轮 O(账号数)，至多睡 60 秒，合盖一夜后一分钟内恢复。
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use super::{Account, AuthError, Core, HeaderSet, lock, read, write};
use crate::accounts::oauth::{self, RefreshError};
use crate::now_ms;
use crate::said::Said;
use crate::secrets::raw;
use crate::types::{AccountKind, Cause, OAuthTokens, Secret};

/// 请求最多等这么久，等不到就换账号。刷新本身不会因此中断。
const WAIT: Duration = Duration::from_secs(10);
const EARLY_MS: i64 = 600_000;
/// 寿命不到这么长的令牌，剩一半时刷新。
const SHORT_MS: i64 = 1_200_000;
const FIRST_RETRY_MS: i64 = 30_000;
const LAST_RETRY_MS: i64 = 600_000;
/// 上游给的 `Retry-After` 最多听这么久。
const MAX_RETRY_MS: i64 = 3_600_000;
const SAVE_RETRY_MS: i64 = 30_000;
const MAX_SLEEP_MS: i64 = 60_000;
const MAX_SPENT: usize = 16;

/// 一个账号的刷新状态。
#[derive(Default)]
pub(super) struct Token {
    pub busy: bool,
    /// 拿到当前令牌的时间，重启后算启动时间。
    pub obtained_ms: i64,
    /// 连续失败几次。
    fails: u32,
    error: Option<Said>,
    /// 没能写盘的原因。
    unsaved: Option<Said>,
    /// 有一次刷新发出去了却没收到回复，旧令牌可能已经作废。
    lost: bool,
    /// 换下来的刷新令牌的指纹。配置或备份里还留着它时，不能当成新凭据装回来。
    spent: Vec<u64>,
}

impl Token {
    pub fn notice(&self, retry_ms: i64, now_ms: i64) -> Vec<Said> {
        let mut notice = Vec::new();
        if let Some(why) = &self.unsaved {
            notice.push(Said::new("login.token_unsaved").with("why", why.clone()));
        }
        if let Some(why) = &self.error {
            let wait = (retry_ms - now_ms).max(0) / 1000;
            notice.push(Said::new("login.refresh_failed").with("seconds", wait).with("why", why.clone()));
        }
        notice
    }
}

/// 界面上的“刷新中”。用 Drop 复位，刷新中途崩溃或任务被丢掉也不会卡住。
struct Busy<'a>(&'a Account);

impl<'a> Busy<'a> {
    fn new(a: &'a Account) -> Busy<'a> {
        a.state().token.busy = true;
        Busy(a)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.state().token.busy = false;
    }
}

impl Account {
    /// 该在什么时候刷新。`None` 表示不用管。
    fn due(&self) -> Option<i64> {
        let expires = self.expires_ms.load(Relaxed);
        if expires == 0 || !self.active.load(Relaxed) || self.stopped.load(Relaxed) {
            return None;
        }
        // 续不了的不提前动，到期才停用。
        if self.long_lived() {
            return Some(expires.max(self.retry_ms.load(Relaxed)));
        }
        let obtained = self.state().token.obtained_ms;
        let life = expires - obtained;
        let due = if life < SHORT_MS {
            expires - life / 2
        } else {
            // 同时登录的账号错开，间隔由编号和到期时间打散。
            let spread = (u64::from(self.id) ^ expires as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 48;
            expires - EARLY_MS + (spread % 60_000) as i64
        };
        Some(due.max(self.retry_ms.load(Relaxed)))
    }

    /// 记下失败，决定下次什么时候再试。
    fn refresh_failed(&self, error: RefreshError) -> AuthError {
        let mut state = self.state();
        let lost = state.token.lost;
        let (why, after_ms) = match error {
            RefreshError::Login(cause, why) => {
                drop(state);
                let why = if lost { Said::new("login.refresh_lost").with("why", why) } else { why };
                self.stop(AuthError::NeedsLogin(why.clone()), cause, now_ms());
                return AuthError::NeedsLogin(why);
            }
            RefreshError::Restricted(why) => {
                drop(state);
                self.stop(AuthError::Restricted(why.clone()), Cause::Banned, now_ms());
                return AuthError::Restricted(why);
            }
            RefreshError::Lost(why) => {
                state.token.lost = true;
                (why, None)
            }
            RefreshError::Later(why, after_ms) => (why, after_ms),
        };
        let backoff = (FIRST_RETRY_MS << state.token.fails.min(8)).min(LAST_RETRY_MS);
        state.token.fails += 1;
        state.token.error = Some(why.clone());
        let wait = backoff.max(after_ms.unwrap_or(0).min(MAX_RETRY_MS));
        self.retry_ms.store(now_ms() + wait, Relaxed);
        AuthError::Failed(why)
    }
}

impl Core {
    /// 内存里的凭据就是这一份，或者比它新。
    pub(super) fn holds(&self, a: &Account, secret: Option<&Secret>) -> bool {
        match (&read(&a.live).secret, secret) {
            (None, None) => true,
            (Some(Secret::ApiKey(old)), Some(Secret::ApiKey(new))) => old == new,
            (Some(Secret::OAuth(old)), Some(Secret::OAuth(new))) => {
                if old.refresh.is_empty() || new.refresh.is_empty() {
                    old == new
                } else {
                    old.refresh == new.refresh || self.spent(a, &new.refresh)
                }
            }
            _ => false,
        }
    }

    pub(super) fn spent(&self, a: &Account, refresh: &str) -> bool {
        a.state().token.spent.contains(&self.secrets.fingerprint(refresh.as_bytes()))
    }

    pub(super) fn current(&self, a: &Arc<Account>) -> bool {
        read(&self.accounts).get(&a.id).is_some_and(|now| Arc::ptr_eq(now, a))
    }

    /// 等到凭据比 `seen` 新。刷新在单独的任务里跑：客户端断开时半途丢下它，新令牌就没了。
    pub(super) async fn refreshed(self: &Arc<Self>, a: &Arc<Account>, seen: u32, force: bool) -> Result<(), AuthError> {
        let (core, account) = (self.clone(), a.clone());
        let task = tokio::spawn(async move { core.refresh(&account, seen, force).await });
        match tokio::time::timeout(WAIT, task).await {
            Ok(Ok(done)) => done,
            Ok(Err(e)) => Err(AuthError::Failed(Said::new("login.refresh_crashed").with("detail", e.to_string()))),
            Err(_) => Err(AuthError::Failed(Said::new("login.refresh_slow").with("seconds", WAIT.as_secs()))),
        }
    }

    async fn refresh(self: &Arc<Self>, a: &Arc<Account>, seen: u32, force: bool) -> Result<(), AuthError> {
        let _turn = a.refreshing.lock().await;
        let (version, secret) = {
            let live = read(&a.live);
            (live.version, live.secret.clone())
        };
        if version != seen {
            return Ok(());
        }
        let Some(Secret::OAuth(old)) = secret else { return Err(AuthError::Missing) };
        if !force {
            if let Some(why) = a.trouble() {
                return Err(why);
            }
            if a.retry_ms.load(Relaxed) > now_ms() {
                let why = a.state().token.error.clone();
                return Err(AuthError::Failed(why.unwrap_or_else(|| Said::new("reason.refresh_failed"))));
            }
        }
        let _busy = Busy::new(a);
        let result = self.exchange(a, &old).await;
        match result {
            Err(error) => {
                let why = a.refresh_failed(error);
                self.save_stopped(a);
                Err(why)
            }
            Ok(new) => {
                let (core, account) = (self.clone(), a.clone());
                let install = move || core.install(&account, &old, new);
                tokio::task::spawn_blocking(install).await.unwrap_or_else(|e| {
                    a.state().token.lost = true;
                    Err(AuthError::Failed(Said::new("login.save_crashed").with("detail", e.to_string())))
                })
            }
        }
    }

    async fn exchange(&self, a: &Account, old: &OAuthTokens) -> Result<OAuthTokens, RefreshError> {
        let channel = read(&self.channels).get(&a.channel).cloned();
        let channel = channel.ok_or_else(|| RefreshError::Later(Said::new("error.channel_missing"), None))?;
        let client = self.upstreams.for_account(&channel, a, &read(&self.proxy)).map_err(|why| RefreshError::Later(why, None))?;
        oauth::refresh(&client, a.kind, old).await
    }

    /// 先写盘，成功后才换进内存。写不进去也得用新的，因为旧的已经作废，后台会接着重试。
    fn install(&self, a: &Arc<Account>, old: &OAuthTokens, new: OAuthTokens) -> Result<(), AuthError> {
        let _swap = lock(&self.swap);
        let expires_ms = new.expires_at_ms;
        let secret = Secret::OAuth(new);
        self.secrets.remember(&secret);
        if !self.current(a) {
            return Err(AuthError::Failed(Said::new("login.changed_meanwhile")));
        }
        let unsaved = self.save(a, &secret).err();
        let retry = unsaved.is_some();
        let config = a.config();
        let preset = read(&self.channels).get(&a.channel).map(|c| c.preset.clone()).unwrap_or_default();
        let mut live = write(&a.live);
        live.version += 1;
        live.headers = HeaderSet::new(live.version, &config, &preset, Some(&secret)).map(Arc::new);
        live.secret = Some(secret);
        drop(live);
        a.expires_ms.store(expires_ms, Relaxed);
        a.retry_ms.store(0, Relaxed);
        self.queues.recovered();
        {
            let mut state = a.state();
            let token = &mut state.token;
            if token.spent.len() == MAX_SPENT {
                token.spent.remove(0);
            }
            token.spent.push(self.secrets.fingerprint(old.refresh.as_bytes()));
            (token.obtained_ms, token.fails, token.lost, token.unsaved) = (now_ms(), 0, false, unsaved);
            token.error = None;
        }
        self.revive(a);
        if retry {
            // 叫醒后台，由它每 30 秒重试。不叫的话，它要睡完这一觉才知道。要等上面记好了再叫，早了它看不到。
            self.wake.notify_one();
        }
        Ok(())
    }

    fn save(&self, a: &Account, secret: &Secret) -> Result<(), Said> {
        let config = a.config();
        let name = config.secret.strip_prefix("secret:").ok_or_else(|| Said::new("login.no_place"))?;
        self.secrets.put(name, secret.clone())
    }

    /// 上次没写进去的再写一次。
    fn save_again(&self, a: &Arc<Account>) {
        let _swap = lock(&self.swap);
        let secret = read(&a.live).secret.clone();
        if let Some(secret) = secret.filter(|_| self.current(a)) {
            let unsaved = self.save(a, &secret).err();
            a.state().token.unsaved = unsaved;
        }
    }

    /// 处理到期的账号，返回下次该醒的时间。
    async fn tend(self: &Arc<Self>) -> i64 {
        let accounts: Vec<Arc<Account>> = read(&self.accounts).values().cloned().collect();
        let mut next = now_ms() + MAX_SLEEP_MS;
        for a in accounts.iter().filter(|a| matches!(a.kind, AccountKind::Codex | AccountKind::Claude)) {
            if a.state().token.unsaved.is_some() {
                let (core, account) = (self.clone(), a.clone());
                if let Err(e) = tokio::task::spawn_blocking(move || core.save_again(&account)).await {
                    a.state().token.unsaved = Some(raw(e));
                }
                if a.state().token.unsaved.is_some() {
                    next = next.min(now_ms() + SAVE_RETRY_MS);
                }
            }
            if a.due().is_some_and(|due| due <= now_ms()) {
                let version = read(&a.live).version;
                // 结果已经记在账号上，界面看得到；失败的下次再来。
                let _ = self.refresh(a, version, false).await;
            }
            if let Some(due) = a.due() {
                next = next.min(due);
            }
        }
        next
    }
}

pub(super) async fn background(core: Arc<Core>) {
    loop {
        let next = core.tend().await;
        core.upstreams.sweep();
        // 至少歇一秒：寿命极短的令牌不能让这里空转。
        let sleep = Duration::from_millis((next - now_ms()).clamp(1000, MAX_SLEEP_MS) as u64);
        tokio::select! {
            () = tokio::time::sleep(sleep) => {}
            () = core.wake.notified() => {}
        }
    }
}
