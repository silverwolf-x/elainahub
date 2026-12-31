use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use bytes::Bytes;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::time::Instant;

use base::forward::ws::{Interrupt, MAX_MESSAGE};
use base::store::next_id;

type Key = (u64, u64, Limits);

#[derive(Clone, Copy, Default, serde::Deserialize, Eq, PartialEq, Hash)]
pub(super) struct Limits {
    failure_threshold: u16,
    window_seconds: u32,
    freeze_seconds: u32,
}

#[derive(Default, serde::Deserialize)]
pub(super) struct Settings {
    pub interrupt: bool,
    pub replay: bool,
    pub session_protection: bool,
    #[serde(flatten)]
    pub limits: Limits,
}

struct Failure {
    version: u64,
    count: u16,
    expires: Instant,
}



#[derive(Default)]
pub(crate) struct Protection(Mutex<HashMap<Key, Failure>>);

impl Protection {
    pub(crate) fn sweep(&self) {
        let now = Instant::now();
        self.0.lock().unwrap().retain(|_, failure| failure.expires > now);
    }

    pub(super) fn admit(self: &Arc<Self>, scope: (u64, u64), limits: Limits) -> Result<Arc<Guard>, u64> {
        let key = (scope.0, scope.1, limits);
        let now = Instant::now();
        let states = self.0.lock().unwrap();
        let active = states.get(&key).filter(|entry| entry.expires > now);
        if let Some(entry) = active.filter(|entry| entry.count == limits.failure_threshold) {
            return Err((entry.expires - now).as_nanos().div_ceil(1_000_000_000) as u64);
        }
        Ok(Arc::new(Guard {
            store: self.clone(), key,
            expected: AtomicU64::new(active.map_or(0, |entry| entry.version)),
        }))
    }
}

pub(crate) struct Guard {
    store: Arc<Protection>,
    key: Key,
    expected: AtomicU64,
}

impl Guard {
    pub(crate) fn failure(&self) {
        let now = Instant::now();
        let mut store = self.store.0.lock().unwrap();
        let limits = self.key.2;
        let fresh = || Failure { count: 0, version: 0, expires: now + Duration::from_secs(limits.window_seconds.into()) };
        let entry = store.entry(self.key).or_insert_with(fresh);
        if entry.expires <= now {
            *entry = fresh();
        }
        if entry.count < limits.failure_threshold {
            entry.count += 1;
            entry.version = next_id();
            self.expected.store(entry.version, Relaxed);
            if entry.count == limits.failure_threshold {
                entry.expires = now + Duration::from_secs(limits.freeze_seconds.into());
            }
        }
    }

    pub(super) fn success(&self) {
        let mut store = self.store.0.lock().unwrap();
        if store.get(&self.key).is_some_and(|entry|
            entry.count < self.key.2.failure_threshold && entry.version == self.expected.load(Relaxed))
        {
            store.remove(&self.key);
        }
    }
}

#[derive(Default)]
pub(crate) struct Turn {
    pub(crate) guard: Option<Arc<Guard>>,
    pub(crate) replaying: bool,
    pub(crate) allow_interrupt: bool,
    pub(super) interrupt: Mutex<Option<oneshot::Sender<Interrupt>>>,
}

impl Turn {
    pub(crate) fn bind(&self, sender: oneshot::Sender<Interrupt>) {
        *self.interrupt.lock().unwrap() = Some(sender);
    }
}

/// 只记本连接最近一次完整交付的输入与终态输出，按编码后的大小限额。
pub(super) struct History {
    id: String,
    items: Bytes,
}

fn input_items(body: &mut Value) -> Option<Vec<Value>> {
    match body.get_mut("input")?.take() {
        Value::Array(items) => Some(items),
        Value::String(text) => Some(vec![json!({"role":"user","content":text})]),
        _ => None,
    }
}

impl History {
    pub(super) fn full(&self, body: &[u8]) -> Option<Bytes> {
        let mut request: Value = serde_json::from_slice(body).ok()?;
        if request["previous_response_id"].as_str() != Some(&self.id)
            || !self_contained(&request) || self.items.len() + body.len() > MAX_MESSAGE
        {
            return None;
        }
        let mut items: Vec<Value> = serde_json::from_slice(&self.items).ok()?;
        items.extend(input_items(&mut request)?);
        request.as_object_mut()?.remove("previous_response_id");
        request["input"] = items.into();
        let bytes = serde_json::to_vec(&request).ok()?;
        (bytes.len() <= MAX_MESSAGE).then(|| bytes.into())
    }

    pub(super) fn completed(body: &[u8], response: &Value) -> Option<Self> {
        let id = response["id"].as_str().filter(|id| !id.is_empty() && id.len() <= 1024)?;
        let mut request: Value = serde_json::from_slice(body).ok()?;
        if !request["previous_response_id"].is_null() || !self_contained(&request) {
            return None;
        }
        let mut items = input_items(&mut request)?;
        items.extend(response["output"].as_array()?.iter().cloned());
        let bytes = serde_json::to_vec(&items).ok()?;
        (bytes.len() <= MAX_MESSAGE).then(|| Self { id: id.to_owned(), items: bytes.into() })
    }
}

fn self_contained(body: &Value) -> bool {
    ["conversation", "prompt", "context_management"].iter().all(|key| body[*key].is_null())
}
