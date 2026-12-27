//! 上游明确给了恢复时间的冷却要跨重启遵守，猜测的不存。见 docs/plans/07-failover-commit.md。
use serde_json::json;

use super::cooling::Key;
use super::{Account, Core, Gate, Pool, read};
use crate::now_ms;
use crate::types::{HealthRow, Secret};

const ACCOUNT: &str = "account";
const ADDRESS: &str = "address";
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
            Some(Secret::OAuth(tokens)) => self.secrets.fingerprint(tokens.subject.as_bytes()),
            None => 0,
        }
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
