//! 登录直通：用客户端自己带来的登录访问官方主机，网关不保存。规则见 docs/plans/09-client-login.md。
use bytes::Bytes;
use hyper::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};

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
