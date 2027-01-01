use std::sync::Mutex;

use bytes::Bytes;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use base::forward::ws::{Interrupt, MAX_MESSAGE};

#[derive(Default, serde::Deserialize)]
pub(crate) struct Settings {
    pub interrupt: bool,
    pub replay: bool,
}

#[derive(Default)]
pub(crate) struct Turn {
    /// 客户端这条连接的编号，见 `Session::connection`。
    pub(crate) connection: u64,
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
