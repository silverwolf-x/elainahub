//! 上游明确给了恢复时间的冷却要跨重启遵守，猜测的不存。见 docs/plans/07-failover-commit.md。
use std::sync::atomic::Ordering::Relaxed;

use serde_json::json;

use super::cooling::Key;
use super::{Account, AuthError, Core, Gate, Pool, read};
use crate::said::Said;
use crate::now_ms;
use crate::types::{Cause, HealthRow, Secret};

const ACCOUNT: &str = "account";
const ADDRESS: &str = "address";
/// 停用的账号。键是 `[编号, 凭据指纹, 分类, 停用时间, 原因]`。
const STOPPED: &str = "stopped";
/// 上游最长的额度窗口是 7 天。存下的冷却比这还久，是当时电脑的时钟不对。
const LONGEST_MS: i64 = 8 * 86_400_000;

/// 冷却记在谁身上。
#[derive(Clone, Copy)]
pub(super) enum Owner<'a> {
    Account(&'a Account),
    Gate(&'a Gate),
}

impl Core {
    /// 凭据的指纹。程序关着时换了密钥，旧密钥的冷却就对不上，不会算到新的头上。
    fn who(&self, a: &Account) -> u64 {
        match &read(&a.live).secret {
            Some(Secret::ApiKey(key)) => self.secrets.fingerprint(key.as_bytes()),
            Some(Secret::OAuth(t)) if t.refresh.is_empty() => self.secrets.fingerprint(t.access.as_bytes()),
            Some(Secret::OAuth(tokens)) => self.secrets.fingerprint(tokens.subject.as_bytes()),
            None => 0,
        }
    }

    /// 停用记录认的是正在用的那份凭据：密钥，或刷新令牌（长期令牌没有，认访问令牌）。
    fn mark(&self, a: &Account) -> u64 {
        match &read(&a.live).secret {
            Some(Secret::ApiKey(key)) => self.secrets.fingerprint(key.as_bytes()),
            Some(Secret::OAuth(t)) if t.refresh.is_empty() => self.secrets.fingerprint(t.access.as_bytes()),
            Some(Secret::OAuth(t)) => self.secrets.fingerprint(t.refresh.as_bytes()),
            None => 0,
        }
    }

    /// 账号换了凭据或删掉了：它存下的停用记录当场删掉。
    pub(super) fn forget_stopped(&self, a: &Account) {
        let Some(save) = self.save.get() else { return };
        if let Some(key) = a.state().stopped_row.take() {
            save(HealthRow { scope: STOPPED.into(), key, until_ms: 0, disabled: false, rule: 0 });
        }
    }

    /// 解除停用并删掉存下的记录。两件事必须一起做，否则重启后又停用。
    pub(super) fn revive(&self, a: &Account) {
        let broken = a.headers().is_err();
        let mut state = a.state();
        let stopped = state.stopped.take().is_some();
        let refused = state.refused != 0;
        state.authenticated(now_ms());
        if refused {
            a.cooling.authenticated();
        }
        a.stopped.store(broken, Relaxed);
        drop(state);
        if stopped {
            self.save_stopped(a);
        }
        if stopped || refused {
            a.changed();
        }
    }

    /// 把停用状态写成和现在一致：停了就存，恢复了就删。
    pub(super) fn save_stopped(&self, a: &Account) {
        let Some(save) = self.save.get() else { return };
        // 换下来的旧账号对象上还可能有在途请求，它的结果不能再写记录。
        if !read(&self.accounts).get(&a.id).is_some_and(|now| std::ptr::eq(&**now, a)) {
            return;
        }
        let row = |key: String, disabled| HealthRow { scope: STOPPED.into(), key, until_ms: 0, disabled, rule: 0 };
        let mark = self.mark(a);
        let mut state = a.state();
        let now = match (&state.stopped, state.stopped_as) {
            (Some(AuthError::NeedsLogin(why) | AuthError::Restricted(why)), Some((cause, at_ms))) => {
                Some(json!([a.id, mark, cause, at_ms, why]).to_string())
            }
            _ => None,
        };
        if state.stopped_row == now {
            return;
        }
        if let Some(old) = state.stopped_row.take() {
            save(row(old, false));
        }
        if let Some(key) = &now {
            save(row(key.clone(), true));
        }
        state.stopped_row = now;
    }

    /// `until_ms` 为 0 表示删掉。
    pub(super) fn save_cooldown(&self, owner: Owner<'_>, key: Key<'_>, until_ms: i64, rule: u8) {
        let Some(save) = self.save.get() else { return };
        let (scope, key) = match owner {
            Owner::Account(a) => (ACCOUNT, json!([a.id, self.who(a), key.login, key.model, key.op])),
            Owner::Gate(g) => (ADDRESS, json!([g.channel, &*g.prefix, key.model, key.op])),
        };
        save(HealthRow { scope: scope.into(), key: key.to_string(), until_ms, disabled: false, rule });
    }
}

impl Pool {
    /// 恢复上次存下的冷却，以后有新的就交给 `save`。启动时在 `sync` 之后调用一次。
    pub fn keep_health(&self, saved: Vec<HealthRow>, save: impl Fn(HealthRow) + Send + Sync + 'static) {
        let now_ms = now_ms();
        for HealthRow { scope, key, until_ms, disabled, rule } in saved {
            if scope == STOPPED {
                let found = serde_json::from_str::<(u32, u64, Cause, i64, Said)>(&key).ok().and_then(
                    |(id, mark, cause, at_ms, why)| {
                        let a = self.get(id).filter(|a| self.0.mark(a) == mark)?;
                        Some((a, cause, at_ms, why))
                    },
                );
                match found {
                    Some((a, cause, at_ms, why)) => {
                        let why = match cause {
                            Cause::Banned => AuthError::Restricted(why),
                            Cause::Refused => AuthError::NeedsLogin(a.refused_reason()),
                            _ => AuthError::NeedsLogin(why),
                        };
                        a.stop(why, cause, at_ms);
                        a.state().stopped_row = Some(key);
                    }
                    // 账号删了或换了凭据，这条记录作废。
                    None => save(HealthRow { scope, key, until_ms: 0, disabled: false, rule }),
                }
                continue;
            }
            if until_ms > now_ms + LONGEST_MS {
                save(HealthRow { scope, key, until_ms: 0, disabled, rule });
                continue;
            }
            // 账号或渠道删了、密钥换了，就不用再遵守。
            if scope == ACCOUNT
                && let Ok((id, who, login, model, op)) = serde_json::from_str::<(u32, u64, u64, String, u8)>(&key)
                && let Some(a) = self.get(id).filter(|a| self.0.who(a) == who)
            {
                a.cooling.punish(Key { login, model: &model, op }, rule, Some(until_ms), 0, now_ms);
            } else if scope == ADDRESS
                && let Ok((channel, prefix, model, op)) = serde_json::from_str::<(u32, String, String, u8)>(&key)
                && read(&self.0.channels).contains_key(&channel)
            {
                let gate = self.gate(channel, &prefix.into());
                gate.cooling.punish(Key { login: 0, model: &model, op }, rule, Some(until_ms), 0, now_ms);
            }
        }
        self.0.save.get_or_init(|| Box::new(save));
    }
}
