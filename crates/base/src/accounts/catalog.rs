//! 每个已保存的 Codex 登录账号独立维护可用模型；换凭据时随账号状态一起重建。
use super::{Account, AccountKind, Arc, HashMap, HeaderMap, Pool, Protocol, Relaxed, Said, now_ms, oauth, read};

#[derive(Default)]
pub(super) struct Catalog {
    names: Option<Arc<[String]>>,
    pub(super) checked_ms: i64,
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
    pub fn catalog_names(&self) -> Option<Arc<[String]>> {
        self.state().catalog.names.clone()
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
    pub async fn refresh_catalog(&self, account: &Arc<Account>, seconds: u64) {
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
            oauth::catalog(&client, headers).await
        }.await;
        let mut state = account.state();
        let catalog = &mut state.catalog;
        catalog.checked_ms = now_ms();
        match result {
            Ok(names) => {
                catalog.names = Some(names.into());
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
