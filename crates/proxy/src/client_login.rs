//! 登录直通：用客户端自己带来的登录访问官方主机，网关不保存。规则见 docs/plans/09-client-login.md。
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::header::{AUTHORIZATION, ETAG, HeaderMap, HeaderName, HeaderValue, IF_NONE_MATCH};
use hyper::{Request, Response, StatusCode, Uri};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use base::accounts::Account;
use base::config::Channel;
use base::forward::encoding::decode;
use base::forward::outgoing::{official_http_order, order_headers, outgoing_headers};
use base::forward::privacy;
use base::forward::upstream::explain;
use base::said::Said;
use base::secrets::Secrets;
use base::reply::{Body, json_reply};
use base::types::{AccountKind, Protocol, RequestState};
use base::{App, Snapshot, accounts::oauth};

/// Codex 自己等模型列表最多 5 秒，要在那之前放弃，它才收得到网关自己的名单。
const CATALOGUE_WAIT: Duration = Duration::from_secs(4);
const MAX_CATALOGUE: usize = 8 * 1024 * 1024;
const CATALOGUE_NOTICE: &str = "codex.catalogue";

/// 客户端自带的登录。只有 `ClientLogin` 账号能用，别的地方拿不到。
#[derive(Clone, Default)]
pub struct Login {
    pub authorization: Option<HeaderValue>,
    pub account: Option<HeaderValue>,
    pub betas: Vec<Bytes>,
}

impl Login {
    /// 认得出是不是同一个登录，还原不了。0 表示没有带。
    pub fn fingerprint(&self, secrets: &Secrets) -> u64 {
        let Some(authorization) = self.authorization.as_ref().map(HeaderValue::as_bytes) else { return 0 };
        let Some(account) = self.account.as_ref().map(HeaderValue::as_bytes) else { return secrets.fingerprint(authorization) };
        let mut login = Vec::with_capacity(authorization.len() + 1 + account.len());
        login.extend_from_slice(authorization);
        // HTTP 头值不能包含空字节。
        login.push(0);
        login.extend_from_slice(account);
        secrets.fingerprint(&login)
    }

    /// 这份登录能不能发给说 `protocol` 的官方主机。看得出是另一家的就不能。
    pub fn fits(&self, protocol: Protocol) -> bool {
        let token = self.authorization.as_ref().map(HeaderValue::as_bytes);
        match protocol {
            Protocol::Responses => !token.is_some_and(|t| memchr::memmem::find(t, b"sk-ant-").is_some()),
            Protocol::Messages => self.account.is_none(),
            Protocol::Chat | Protocol::Gemini => false,
        }
    }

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

/// 官方给这个登录的 Codex 模型目录。
pub struct Catalogue {
    models: Vec<Value>,
    etag: Option<HeaderValue>,
}

/// Codex 带着自己的登录来要模型列表时，先向官方取一份。不该问或没取到时是 `None`，没取到会留一条横幅。
pub async fn catalogue(
    app: &App,
    snapshot: &Snapshot,
    login: &Login,
    req: &RequestState,
    query: &str,
) -> Option<Catalogue> {
    snapshot.plugins.codex_fidelity()?;
    let (channel, account) = snapshot.routes.codex_login(req)?;
    let fetching = fetch(app, snapshot, channel, account, login, req, query);
    let found = tokio::time::timeout(CATALOGUE_WAIT, fetching).await;
    match found.unwrap_or_else(|_| Err(oauth::no_reply(CATALOGUE_WAIT))) {
        Ok(found) => {
            app.notices.clear(CATALOGUE_NOTICE);
            Some(found)
        }
        Err(why) => {
            app.notices.raise(
                "warn",
                CATALOGUE_NOTICE,
                Said::new("notice.catalogue").with("detail", why),
            );
            None
        }
    }
}

/// `headers` 里已经没有任何凭据，这里只补上客户端自己的登录。
async fn fetch(
    app: &App,
    snapshot: &Snapshot,
    channel: &Channel,
    account: &Account,
    login: &Login,
    req: &RequestState,
    query: &str,
) -> Result<Catalogue, Said> {
    let prefix = oauth::official(AccountKind::ClientLogin, Protocol::Responses).ok_or_else(|| Said::new("login.address"))?;
    let uri = format!("{prefix}/models?{query}").parse::<Uri>().map_err(|_| Said::new("login.address"))?;
    let mut headers = outgoing_headers(&req.headers, true);
    // 目录要接上网关的模型再给客户端，不能只拿到一个 304。
    headers.remove(IF_NONE_MATCH);
    let losses = privacy::upstream_headers(&mut headers, &prefix, true);
    if !losses.is_empty() {
        log::debug!("登录目录移除的客户端元数据字段：{losses:?}");
    }
    if snapshot.plugins.wire_enabled() {
        let key = snapshot.plugins.wire_key(req, account.id, &app.secrets);
        snapshot.plugins.wire(&mut headers, &[], key)?;
    }
    login.apply(&mut headers);
    if let Some(order) = official_http_order(Protocol::Responses, &prefix) {
        order_headers(&mut headers, order);
    }
    let mut request = Request::new(Bytes::new().into());
    *request.uri_mut() = uri;
    *request.headers_mut() = headers;
    let response = app.upstreams.for_account(channel, account, &app.config().proxy)?.request(request).await.map_err(|e| explain(&e))?;
    let (mut head, body) = response.into_parts();
    if head.status != StatusCode::OK {
        return Err(Said::new("login.official_status").with("status", head.status.as_u16()));
    }
    let body = decode(&mut head, body);
    let body = Limited::new(body, MAX_CATALOGUE).collect().await.map_err(|e| explain(&*e))?.to_bytes();
    let mut value: Value = serde_json::from_slice(&body).map_err(|_| Said::new("detect.not_json"))?;
    let models = value.get_mut("models").and_then(Value::as_array_mut).map(std::mem::take);
    let models = models.ok_or_else(|| Said::new("detect.not_models"))?;
    Ok(Catalogue { models, etag: head.headers.get(ETAG).cloned() })
}

impl Catalogue {
    /// 接上网关自己的模型：同名的以官方为准，排在官方的后面，免得 Codex 换了默认模型。
    /// `own` 是认客户端的插件做的同一形状的目录，插件关着就没有。`allows` 是客户端密钥的模型权限。
    pub fn join(mut self, own: Option<&[u8]>, allows: impl Fn(&str) -> bool) -> Result<Response<Body>, Said> {
        #[derive(Default, Deserialize)]
        struct Own {
            models: Vec<Map<String, Value>>,
        }
        let own: Own = own
            .map_or_else(|| Ok(Own::default()), serde_json::from_slice)
            .map_err(|e| Said::new("login.catalogue_unreadable").with("detail", e.to_string()))?;
        self.models.retain(|model| model["slug"].as_str().is_some_and(&allows));
        let last = self.models.iter().filter_map(|model| model["priority"].as_i64()).max().unwrap_or(0);
        let official = self.models.len();
        for mut model in own.models {
            if self.models[..official].iter().any(|known| known.get("slug") == model.get("slug")) {
                continue;
            }
            model.insert("priority".into(), (last + 1 + (self.models.len() - official) as i64).into());
            self.models.push(model.into());
        }
        let mut response = json_reply(StatusCode::OK, &json!({ "models": self.models }));
        if let Some(etag) = self.etag {
            response.headers_mut().insert(ETAG, etag);
        }
        Ok(response)
    }
}
