//! Modifies only model-version metadata in the response envelope and its headers.
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use serde_json::{Value, value::RawValue};
use crate::accounts::Account;

pub(super) struct Metadata {
    pub account: Arc<Account>,
    pub model: String,
}

fn may_have_tag(raw: &[u8]) -> bool {
    memchr::memchr2(b'x', b'X', raw).is_some_and(|at| {
        raw[at..].windows(7).any(|w| w.eq_ignore_ascii_case(b"x-model"))
    }) || memchr::memmem::find(raw, b"\\u").is_some()
}

impl Metadata {
    pub fn observe(&self, field: &str, value: &str) {
        self.account.catalog_version(&self.model, field, value);
    }

    pub fn json(&self, raw: &[u8]) -> Option<Vec<u8>> {
        if !may_have_tag(raw) { return None; }
        self.object(raw, true, true)
    }

    fn object(&self, raw: &[u8], headers: bool, response: bool) -> Option<Vec<u8>> {
        let mut fields: BTreeMap<String, Box<RawValue>> = serde_json::from_slice(raw).ok()?;
        let mut changed = false;
        fields.retain(|key, raw| {
            if !key.eq_ignore_ascii_case("x-models-etag") && !key.eq_ignore_ascii_case("x-model-etag") { return true; }
            if let Ok(tag) = serde_json::from_str::<Value>(raw.get()) {
                match &tag {
                    Value::String(s) => self.observe(key, s),
                    Value::Array(items) => {
                        if let Some(s) = items.iter().find_map(Value::as_str) { self.observe(key, s); }
                    }
                    Value::Number(_) | Value::Bool(_) => self.observe(key, raw.get()),
                    _ => {}
                }
            }
            changed = true;
            false
        });
        for (key, enabled) in [("headers", headers), ("response", response)] {
            if enabled && let Some(field) = fields.get_mut(key)
                && let Some(new) = self.object(field.get().as_bytes(), key == "response", false)
            {
                *field = serde_json::from_slice(&new).ok()?;
                changed = true;
            }
        }
        changed.then(|| serde_json::to_vec(&fields).expect("validated JSON fields"))
    }

    pub fn events(&self, raw: &[u8]) -> Option<Vec<u8>> {
        if !may_have_tag(raw) { return None; }
        fn lines(event: &[u8]) -> impl Iterator<Item = &[u8]> { event.split_inclusive(|&b| b == b'\n') }
        fn data(line: &[u8]) -> Option<&[u8]> {
            let line = crate::forward::tap::without_bom(line);
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line == b"data" { return Some(b""); }
            let field = line.strip_prefix(b"data:")?;
            Some(field.strip_prefix(b" ").unwrap_or(field))
        }
        let mut out = Vec::new();
        let (mut copied, mut start, mut end) = (0, 0, 0);
        for line in lines(raw) {
            end += line.len();
            if line != b"\n" && line != b"\r\n" && end < raw.len() { continue; }
            let event = &raw[start..end];
            let mut fields = lines(event).filter_map(data);
            if let Some(first) = fields.next() {
                let mut body: Cow<'_, [u8]> = Cow::Borrowed(first);
                for field in fields {
                    let joined = body.to_mut();
                    joined.push(b'\n');
                    joined.extend_from_slice(field);
                }
                if let Some(json) = self.json(&body) {
                    out.extend_from_slice(&raw[copied..start]);
                    let mut emitted = false;
                    for line in lines(event) {
                        if data(line).is_none() {
                            out.extend_from_slice(line);
                        } else if !emitted {
                            out.extend_from_slice(b"data: ");
                            out.extend_from_slice(&json);
                            if line.ends_with(b"\r\n") { out.extend_from_slice(b"\r\n"); }
                            else if line.ends_with(b"\n") { out.push(b'\n'); }
                            emitted = true;
                        }
                    }
                    copied = end;
                }
            }
            start = end;
        }
        if copied == 0 { return None; }
        out.extend_from_slice(&raw[copied..]);
        Some(out)
    }
}
