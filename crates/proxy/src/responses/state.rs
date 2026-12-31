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

type Key = (u64, Limits);
const MAX_FAILURES_PER_CLIENT: usize = 4096;

#[derive(Clone, Copy, Default, serde::Deserialize, Eq, PartialEq, Hash)]
pub(crate) struct Limits {
    failure_threshold: u16,
    window_seconds: u32,
    freeze_seconds: u32,
}

#[derive(Default, serde::Deserialize)]
pub(crate) struct Settings {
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
pub(crate) struct Protection(Mutex<HashMap<u64, HashMap<Key, Failure>>>);

pub(crate) enum Denied {
    Frozen(u64),
    Capacity,
}

impl Denied {
    pub(crate) fn seconds(&self) -> u64 {
        match self { Self::Frozen(seconds) => *seconds, Self::Capacity => 1 }
    }

    pub(crate) fn error(&self) -> Value {
        let seconds = self.seconds();
        let (code, message) = match self {
            Self::Frozen(_) => ("session_frozen", format!("This session is frozen. Try again in {seconds} seconds")),
            Self::Capacity => ("session_capacity_exceeded", "Session protection is at capacity. Retry later".to_owned()),
        };
        json!({"type":"rate_limit_error","code":code,"remaining_seconds":seconds,"message":message})
    }
}

impl Protection {
    pub(crate) fn sweep(&self) {
        let now = Instant::now();
        self.0.lock().unwrap().retain(|_, client| {
            client.retain(|_, failure| failure.expires > now);
            !client.is_empty()
        });
    }

    pub(crate) fn admit(self: &Arc<Self>, scope: (u64, u64), limits: Limits) -> Result<Arc<Guard>, Denied> {
        let key = (scope.1, limits);
        let now = Instant::now();
        let states = self.0.lock().unwrap();
        let client = states.get(&scope.0);
        if client.is_some_and(|entries| entries.len() >= MAX_FAILURES_PER_CLIENT && !entries.contains_key(&key)) {
            return Err(Denied::Capacity);
        }
        let active = client.and_then(|entries| entries.get(&key)).filter(|entry| entry.expires > now);
        if let Some(entry) = active.filter(|entry| entry.count == limits.failure_threshold) {
            return Err(Denied::Frozen((entry.expires - now).as_nanos().div_ceil(1_000_000_000) as u64));
        }
        Ok(Arc::new(Guard {
            store: self.clone(), client: scope.0, key,
            expected: AtomicU64::new(active.map_or(0, |entry| entry.version)),
        }))
    }
}

pub(crate) struct Guard {
    store: Arc<Protection>,
    client: u64,
    key: Key,
    expected: AtomicU64,
}

impl Guard {
    pub(crate) fn failure(&self) {
        let now = Instant::now();
        let mut store = self.store.0.lock().unwrap();
        let store = store.entry(self.client).or_default();
        let limits = self.key.1;
        let fresh = || Failure { count: 0, version: 0, expires: now + Duration::from_secs(limits.window_seconds.into()) };
        if store.len() >= MAX_FAILURES_PER_CLIENT && !store.contains_key(&self.key) { return; }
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

    pub(crate) fn success(&self) {
        let mut store = self.store.0.lock().unwrap();
        let Some(entries) = store.get_mut(&self.client) else { return };
        if entries.get(&self.key).is_some_and(|entry|
            entry.count < self.key.1.failure_threshold && entry.version == self.expected.load(Relaxed))
        {
            entries.remove(&self.key);
            if entries.is_empty() { store.remove(&self.client); }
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
