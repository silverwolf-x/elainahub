use std::collections::BTreeSet;
use std::fmt::Write;

use elaina_plugin::{Host, Live, Out, Plugin, Str, WireView, hook, op, plugin, said};
use graviola::hashing::{Sha256, hmac::Hmac};
use regex_lite::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};

const LIMIT: usize = 1 << 20;
const TURN: &str = "x-codex-turn-metadata";
const KEYS: [&str; 3] = [TURN, "turnMetadata", "turn_metadata"];

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope { TurnMetadata, EnvironmentText, RequestBody, RequestHeader }

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Failure { SkipRule, #[default] RejectRequest }

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    RemoveField,
    SetValue { value: Value },
    RenameKey { key: String },
    RegexReplace { pattern: String, replacement: String },
    AnonymizeProject,
}

#[derive(Deserialize)]
struct Rule {
    path: String,
    scope: Scope,
    #[serde(default)]
    on_error: Failure,
    #[serde(flatten)]
    action: Action,
    #[serde(skip)]
    regex: Option<Regex>,
}

fn header_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !matches!(key, "authorization" | "proxy-authorization" | "x-api-key" | "x-goog-api-key" | "cookie"
            | "host" | "content-length" | "accept-encoding" | "connection" | "keep-alive" | "proxy-authenticate"
            | "proxy-connection" | "te" | "trailer" | "transfer-encoding" | "upgrade" | "chatgpt-account-id")
}

fn compile(settings: &str) -> Result<Vec<Rule>, String> {
    #[derive(Deserialize)]
    struct Settings { rules: String }
    let invalid = || said!("invalid", why = "scope / path / action / limit").to_string();
    let settings: Settings = serde_json::from_str(settings).map_err(|_| invalid())?;
    if settings.rules.len() > 65536 { return Err(invalid()); }
    let mut rules: Vec<Rule> = serde_json::from_str(&settings.rules).map_err(|_| invalid())?;
    if rules.len() > 64 { return Err(invalid()); }
    for rule in &mut rules {
        let path = rule.path.strip_prefix('/').ok_or_else(invalid)?;
        if path.split('/').count() > 16 || path.len() > 1024
            || path.match_indices('~').any(|(i, _)| !matches!(path.as_bytes().get(i + 1), Some(b'0' | b'1'))) {
            return Err(invalid());
        }
        if matches!(rule.scope, Scope::RequestHeader) && (!header_key(path)
            || matches!(&rule.action, Action::RenameKey { key } if !header_key(key))) {
            return Err(invalid());
        }
        if matches!(rule.scope, Scope::EnvironmentText) && matches!(rule.action, Action::RenameKey { .. }) {
            return Err(invalid());
        }
        if let Action::RegexReplace { pattern, .. } = &rule.action {
            rule.regex = Some(Regex::new(pattern).map_err(|_| invalid())?);
        }
    }
    Ok(rules)
}

impl Rule {
    fn replacement(&self, old: &Value, scope: &[u8; 32]) -> Result<Value, ()> {
        match &self.action {
            Action::SetValue { value } => Ok(value.clone()),
            Action::AnonymizeProject => {
                let mut hash = Hmac::<Sha256>::new(scope);
                hash.update(old.as_str().ok_or(())?.as_bytes());
                let digest = hash.finish();
                let mut alias = String::from("/workspace/");
                for byte in &digest.as_ref()[..16] { write!(alias, "{byte:02x}").unwrap(); }
                Ok(alias.into())
            }
            Action::RegexReplace { replacement, .. } => {
                let text = old.as_str().ok_or(())?;
                let mut result = String::new();
                let mut end = 0;
                for (step, m) in self.regex.as_ref().ok_or(())?.find_iter(text).enumerate() {
                    if step >= 4096 || result.len() + m.start() - end + replacement.len() > LIMIT { return Err(()); }
                    result.push_str(&text[end..m.start()]);
                    result.push_str(replacement);
                    end = m.end();
                }
                if result.len() + text.len() - end > LIMIT { return Err(()); }
                result.push_str(&text[end..]);
                Ok(result.into())
            }
            _ => Err(()),
        }
    }

    fn field(&self, root: &mut Value, scope: &[u8; 32]) -> Result<(), ()> {
        let Some(old) = root.pointer(&self.path) else { return Ok(()) };
        if !matches!(self.action, Action::RemoveField | Action::RenameKey { .. }) {
            let next = self.replacement(old, scope)?;
            *root.pointer_mut(&self.path).ok_or(())? = next;
            return Ok(());
        }
        let (parent, key) = self.path.rsplit_once('/').ok_or(())?;
        let key = key.replace("~1", "/").replace("~0", "~");
        match root.pointer_mut(parent) {
            Some(Value::Object(map)) => {
                if let Action::RenameKey { key: dest } = &self.action {
                    if dest == &key { return Ok(()); }
                    if map.contains_key(dest) { return Err(()); }
                    let value = map.remove(&key).ok_or(())?;
                    map.insert(dest.clone(), value);
                } else { map.remove(&key); }
            }
            Some(Value::Array(array)) if matches!(self.action, Action::RemoveField) => {
                array.remove(key.parse::<usize>().map_err(|_| ())?);
            }
            _ => return Err(()),
        }
        Ok(())
    }

    fn carrier(&self, value: &mut Value, scope: &[u8; 32]) -> Result<(), ()> {
        if let Some(raw) = value.as_str() {
            let mut turn = serde_json::from_str(raw).map_err(|_| ())?;
            self.field(&mut turn, scope)?;
            *value = turn.to_string().into();
            Ok(())
        } else { self.field(value, scope) }
    }

    fn environment(&self, value: &mut Value, scope: &[u8; 32]) -> Result<(), ()> {
        let mut rest = value.as_str().ok_or(())?;
        let mut text = String::new();
        let mut count = 0;
        while let Some((before, after)) = rest.split_once("<environment_context>") {
            let (inner, tail) = after.split_once("</environment_context>").ok_or(())?;
            count += 1;
            if count > 64 { return Err(()); }
            let next = if matches!(self.action, Action::RemoveField) { Value::from("") }
                else { self.replacement(&Value::from(inner), scope)? };
            let next = next.as_str().ok_or(())?;
            if text.len() + before.len() + next.len() + 43 > LIMIT { return Err(()); }
            text.push_str(before);
            text.push_str("<environment_context>");
            text.push_str(next);
            text.push_str("</environment_context>");
            rest = tail;
        }
        if count > 0 {
            if text.len() + rest.len() > LIMIT { return Err(()); }
            text.push_str(rest);
            *value = text.into();
        }
        Ok(())
    }

    fn apply(&self, body: &mut Value, headers: &mut Value, key: &[u8; 32]) -> Result<(), ()> {
        match self.scope {
            Scope::RequestBody => self.field(body, key),
            Scope::RequestHeader => self.field(headers, key),
            Scope::EnvironmentText => match body.pointer_mut(&self.path) {
                Some(value) => self.environment(value, key),
                None => Ok(()),
            },
            Scope::TurnMetadata => {
                if let Some(value) = headers.get_mut(TURN) { self.carrier(value, key)?; }
                for name in KEYS {
                    if let Some(value) = body.get_mut(name) { self.carrier(value, key)?; }
                    if let Some(value) = body.get_mut("client_metadata").and_then(|m| m.get_mut(name)) {
                        self.carrier(value, key)?;
                    }
                }
                Ok(())
            }
        }
    }
}

struct Privacy(Live<Vec<Rule>>);

impl Plugin for Privacy {
    const HOOKS: u32 = hook::WIRE;
    type Convert = ();
    fn create(_: Host, settings: &str) -> Result<Self, String> { Ok(Self(Live::new(compile(settings)?))) }
    fn configure(&self, settings: &str) -> Result<(), String> { self.0.set(compile(settings)?); Ok(()) }

    fn wire(&self, view: &WireView<'_>, out: &Out) -> Result<(), String> {
        let rules = self.0.get();
        if rules.is_empty() { return Ok(()); }
        let raw = view.body.bytes().unwrap_or_default();
        let mut size = raw.len();
        let mut original = Map::new();
        let mut ambiguous = BTreeSet::new();
        view.headers.visit(|name, value| {
            size = size.saturating_add(name.len() + value.len());
            if size <= LIMIT {
                let value = std::str::from_utf8(value).ok();
                if original.contains_key(name) || value.is_none() { ambiguous.insert(name.to_owned()); }
                original.insert(name.into(), Value::from(value));
            }
        });
        let parsed: Option<Value> = if raw.is_empty() { Some(Value::Null) }
            else if size <= LIMIT { serde_json::from_slice(raw).ok() } else { None };
        let mut body = parsed.clone().unwrap_or(Value::Null);
        let mut headers = Value::Object(original.clone());
        for (index, rule) in rules.iter().enumerate() {
            let result = (|| {
                if size > LIMIT || parsed.is_none() && !matches!(rule.scope, Scope::RequestHeader) { return Err(()); }
                let mut next = body.clone();
                let mut head = headers.clone();
                rule.apply(&mut next, &mut head, &view.scope_key)?;
                let fields = head.as_object().ok_or(())?;
                for (name, value) in fields {
                    if headers.get(name) != Some(value) && (ambiguous.contains(name)
                        || !value.as_str().is_some_and(|s| s.bytes().all(|b| b == 9 || (32..127).contains(&b)))) {
                        return Err(());
                    }
                }
                if next.to_string().len() + head.to_string().len() > LIMIT { return Err(()); }
                body = next;
                headers = head;
                Ok(())
            })();
            if result.is_err() && matches!(rule.on_error, Failure::RejectRequest) {
                let reason = said!("rejected", rule = index + 1).to_string();
                out.put(op::DENY_BODY, 0, reason.as_str().into(), Str::NONE);
                return Ok(());
            }
        }
        if parsed.as_ref().is_some_and(|old| old != &body) {
            out.put(op::BYTES, 0, body.to_string().as_str().into(), Str::NONE);
        }
        for name in original.keys().filter(|name| headers.get(*name).is_none()) {
            out.put(op::REMOVE_HEADER, 0, name.as_str().into(), Str::NONE);
        }
        if let Some(map) = headers.as_object() {
            for (name, value) in map {
                if original.get(name) != Some(value) {
                    out.put(op::SET_HEADER, 0, name.as_str().into(), value.as_str().unwrap_or_default().into());
                }
            }
        }
        Ok(())
    }
}
plugin!(Privacy);
