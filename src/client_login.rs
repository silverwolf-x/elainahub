//! 登录直通：用客户端自己带来的登录访问官方主机，网关不保存。规则见 docs/plans/09-client-login.md。
use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use bytes::Bytes;
use hyper::Uri;
use hyper::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};

use crate::now_ms;
use crate::rules;
use crate::types::{Decision, Protocol, Scope};

/// 最多记这么多条冷却。
const MAX_LOGINS: usize = 256;

/// 客户端自带的登录。只有 `ClientLogin` 账号能用，别的地方拿不到。
#[derive(Default)]
pub(crate) struct Login {
    pub(crate) authorization: Option<HeaderValue>,
    pub(crate) account: Option<HeaderValue>,
    pub(crate) betas: Vec<Bytes>,
}

impl Login {
    pub(crate) fn apply(&self, headers: &mut HeaderMap) {
        if let Some(value) = &self.authorization {
            headers.insert(AUTHORIZATION, value.clone());
        }
        if let Some(value) = &self.account {
            headers.insert(HeaderName::from_static("chatgpt-account-id"), value.clone());
        }
        for beta in &self.betas {
            if let Ok(value) = HeaderValue::from_maybe_shared(beta.clone()) {
                headers.append(HeaderName::from_static("anthropic-beta"), value);
            }
        }
    }
}

/// 一个登录的冷却。
struct Cooldown {
    login: u64,
    /// 空串表示整个账号。
    model: String,
    until_ms: i64,
}

/// 各个登录的冷却，以及官方主机的地址。
pub(crate) struct Logins {
    cooldowns: Mutex<VecDeque<Cooldown>>,
    /// 测试时代替官方主机的地址，只接受回环地址。
    official: Option<String>,
}

impl Logins {
    pub(crate) fn new() -> Logins {
        let official = std::env::var("ELAINA_TEST_OFFICIAL").ok().filter(|base| {
            let uri = base.parse::<Uri>().ok();
            uri.is_some_and(|u| u.scheme_str() == Some("http") && u.host() == Some("127.0.0.1") && u.path() == "/")
        });
        Logins {
            cooldowns: Mutex::default(),
            official: official.map(|base| base.trim_end_matches('/').to_owned()),
        }
    }

    /// 上游地址写死，不看渠道配置。
    pub(crate) fn prefix(&self, protocol: Protocol) -> Option<String> {
        let (host, path) = match protocol {
            Protocol::Messages => ("https://api.anthropic.com", "/v1"),
            Protocol::Responses => ("https://chatgpt.com", "/backend-api/codex"),
            Protocol::Chat | Protocol::Gemini => return None,
        };
        Some(format!("{}{path}", self.official.as_deref().unwrap_or(host)))
    }

    /// 仍在冷却时返回恢复时间。`login` 是登录的 HMAC。O(256)。
    pub(crate) fn cooling(&self, login: u64, model: &str, now_ms: i64) -> Option<i64> {
        let mut cooldowns = self.cooldowns.lock().unwrap_or_else(PoisonError::into_inner);
        cooldowns.retain(|c| c.until_ms > now_ms);
        let hit = cooldowns.iter().filter(|c| c.login == login && (c.model.is_empty() || c.model == model));
        hit.map(|c| c.until_ms).max()
    }

    /// 只记账号自己的冷却。官方主机出故障不算某个登录的错。
    pub(crate) fn cool(&self, login: u64, model: &str, decision: &Decision) {
        let model = match decision.scope {
            Scope::Account => "",
            Scope::AccountModel => model,
            Scope::None | Scope::Endpoint | Scope::Route => return,
        };
        let guess = || rules::rule(decision.rule)?.cool.filter(|c| c.after == 1).map(|c| now_ms() + c.base_ms);
        let Some(until_ms) = decision.until_ms.or_else(guess) else { return };
        let mut cooldowns = self.cooldowns.lock().unwrap_or_else(PoisonError::into_inner);
        if cooldowns.len() == MAX_LOGINS {
            cooldowns.pop_front();
        }
        cooldowns.push_back(Cooldown { login, model: model.to_owned(), until_ms });
    }
}
