//! 每个已保存的 Codex 登录账号独立维护可用模型；换凭据时随账号状态一起重建。
use std::time::Duration;
use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::header::{ETAG, HeaderValue};
use hyper::{Request, StatusCode, Uri};
use serde_json::Value;
use crate::forward::{encoding, privacy, upstream::{HttpClient, explain}};
use super::{Account, AccountKind, Arc, HashMap, HeaderMap, Pool, Protocol, Relaxed, Said, now_ms, oauth, read};

/// 官方目录含模型说明、上下文窗口和工具能力，客户端自带登录与后台刷新共用解析和解压上限。
pub async fn fetch(client: &HttpClient, uri: Uri, headers: HeaderMap) -> Result<(Vec<Value>, Option<HeaderValue>), Said> {
    let mut request = Request::new(Bytes::new().into());
    *request.uri_mut() = uri;
    *request.headers_mut() = headers;
    let (mut head, body) = client.request(request).await.map_err(|e| explain(&e))?.into_parts();
    if head.status != StatusCode::OK {
        return Err(Said::new("login.official_status").with("status", head.status.as_u16()));
    }
    let body = Limited::new(encoding::decode(&mut head, body), 8 * 1024 * 1024)
        .collect().await.map_err(|e| explain(&*e))?.to_bytes();
    let mut document: Value = serde_json::from_slice(&body).map_err(|_| Said::new("detect.not_json"))?;
    let rows = document.get_mut("models").and_then(Value::as_array_mut).ok_or_else(|| Said::new("detect.not_models"))?;
    Ok((std::mem::take(rows), head.headers.remove(ETAG)))
}

#[derive(Default)]
pub(super) struct Catalog {
    models: Option<Arc<[Value]>>,
    checked_ms: i64,
    failures: u32,
    pub(super) error: Option<Said>,
    dirty: bool,
    version: String,
    model_versions: HashMap<String, String>,
}

impl Catalog {
    fn due(&self, now: i64, seconds: u64) -> bool {
        if seconds == 0 { return false; }
        let interval = (seconds * 1000) as i64;
        let wait = if self.failures > 0 {
            (30_000_i64 << (self.failures - 1).min(10)).min(6 * 3_600_000)
        } else if self.dirty {
            0
        } else {
            interval
        };
        self.checked_ms == 0 || now - self.checked_ms >= wait
    }
}

impl Account {
    pub fn catalog_models(&self) -> Option<Arc<[Value]>> {
        self.state().catalog.models.clone()
    }

    pub fn catalog_version(&self, model: &str, field: &str, value: &str) {
        let value = value.trim();
        if value.is_empty() || value.len() > 1024 { return; }
        let mut state = self.state();
        let catalog = &mut state.catalog;
        let old = if field.eq_ignore_ascii_case("x-models-etag") {
            &mut catalog.version
        } else {
            if model.len() > 512 { return; }
            if catalog.model_versions.get(model).is_some_and(|old| old == value) { return; }
            if catalog.model_versions.len() >= 256 && !catalog.model_versions.contains_key(model) {
                catalog.model_versions.clear();
            }
            catalog.model_versions.entry(model.to_owned()).or_default()
        };
        if old != value {
            old.clear();
            old.push_str(value);
            catalog.dirty = true;
        }
    }
}

impl Pool {
    pub fn catalogs_due(&self, seconds: u64) -> Vec<Arc<Account>> {
        if seconds == 0 { return Vec::new(); }
        let now = now_ms();
        read(&self.0.accounts).values().filter(|a| a.kind == AccountKind::Codex
            && a.active.load(Relaxed) && !a.stopped.load(Relaxed)
            && a.state().catalog.due(now, seconds)).cloned().collect()
    }

    // 只有一个后台调度器。同批次中排在后面的账号可能已被停用或换了凭据。
    pub async fn refresh_catalog(&self, account: &Arc<Account>, seconds: u64, cli_version: Option<&semver::Version>) {
        if !self.0.current(account) || !account.active.load(Relaxed) || account.stopped.load(Relaxed) { return; }
        {
            let mut state = account.state();
            if !state.catalog.due(now_ms(), seconds) { return; }
            // 在网络请求前消费信号，在途又来的新信号留给下一次检查。
            state.catalog.dirty = false;
        }
        let result = async {
            let channel = read(&self.0.channels).get(&account.channel).cloned()
                .ok_or_else(|| Said::new("error.account_missing"))?;
            let client = self.0.upstreams.for_account(&channel, account, &read(&self.0.proxy))?;
            let mut headers = HeaderMap::new();
            self.auth(account).await?.apply(Protocol::Responses, &mut headers);
            let prefix = oauth::official(AccountKind::Codex, Protocol::Responses).ok_or_else(|| Said::new("login.address"))?;
            privacy::upstream_headers(&mut headers, &prefix, true);
            let version = cli_version.map_or_else(|| "0.180.0".to_owned(), |v| v.to_string().replace('+', "%2B"));
            let uri = format!("{prefix}/models?client_version={version}").parse().map_err(|_| Said::new("login.address"))?;
            let wait = Duration::from_secs(30);
            let (mut models, _) = tokio::time::timeout(wait, fetch(&client, uri, headers)).await
                .map_err(|_| oauth::no_reply(wait))??;
            if models.iter().any(|row| row["slug"].as_str().is_none_or(str::is_empty)) {
                return Err(Said::new("detect.not_models"));
            }
            models.retain(|row| row["visibility"] != "hide");
            for row in &mut models {
                if let Some(fields) = row.as_object_mut() {
                    fields.retain(|key, _| !key.eq_ignore_ascii_case("x-model-etag") && !key.eq_ignore_ascii_case("x-models-etag"));
                }
            }
            Ok(models)
        }.await;
        let mut state = account.state();
        let catalog = &mut state.catalog;
        catalog.checked_ms = now_ms();
        match result {
            Ok(models) => {
                catalog.models = Some(models.into());
                catalog.failures = 0;
                catalog.error = None;
            }
            Err(error) => {
                catalog.failures = catalog.failures.saturating_add(1);
                catalog.error = Some(self.0.secrets.mask_said(error, &[]));
            }
        }
    }
}
