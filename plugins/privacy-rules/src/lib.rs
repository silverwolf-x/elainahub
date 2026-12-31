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
enum Scope { TurnMetadata, EnvironmentText, DesktopGitContext, RequestBody, RequestHeader }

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
    IsolateSession,
    IsolateCacheKey,
}

#[derive(Deserialize)]
struct Rule {
    #[serde(alias = "selector")]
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

// 点路径只接受成员、非负数组下标和单级通配；含标点的键可用 JSON Pointer。
fn pointer(selector: &str) -> Option<String> {
    let mut rest = selector.strip_prefix('$')?;
    let mut path = String::new();
    while !rest.is_empty() {
        let segment;
        if let Some(tail) = rest.strip_prefix('.') {
            let end = tail.find(['.', '[']).unwrap_or(tail.len());
            (segment, rest) = tail.split_at(end);
            if segment != "*" && (segment.is_empty() || !segment.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))) {
                return None;
            }
        } else {
            (segment, rest) = rest.strip_prefix('[')?.split_once(']')?;
            if segment != "*" && segment.parse::<usize>().ok()?.to_string() != segment { return None; }
        }
        path.push('/');
        path.push_str(segment);
    }
    Some(path)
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
        if rule.path.starts_with('$') {
            rule.path = pointer(&rule.path).ok_or_else(invalid)?;
        }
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

fn push(output: &mut String, value: &str) -> Result<(), ()> {
    if value.len() > LIMIT - output.len() { return Err(()); }
    output.push_str(value);
    Ok(())
}

fn selected(value: &Value, path: &str, prefix: &mut String, hits: &mut Vec<String>, budget: &mut usize) -> Result<(), ()> {
    *budget = budget.checked_sub(1).ok_or(())?;
    if path.is_empty() {
        hits.push(prefix.clone());
        return Ok(());
    }
    let tail = path.strip_prefix('/').ok_or(())?;
    let (segment, rest) = tail.find('/').map_or((tail, ""), |at| tail.split_at(at));
    let mut descend = |key: &str, child: &Value| {
        let len = prefix.len();
        if len + key.len() > 2048 { return Err(()); }
        prefix.push('/');
        prefix.push_str(key);
        let result = selected(child, rest, prefix, hits, budget);
        prefix.truncate(len);
        result
    };
    if segment == "*" {
        match value {
            Value::Array(a) => for (i, child) in a.iter().enumerate().rev() { descend(&i.to_string(), child)?; },
            Value::Object(m) => for (key, child) in m { descend(&key.replace('~', "~0").replace('/', "~1"), child)?; },
            _ => {}
        }
    } else if let Some(child) = value.pointer(&format!("/{segment}")) {
        descend(segment, child)?;
    }
    Ok(())
}

struct Attempt<'a> {
    key: &'a [u8; 32],
    paths: Vec<(String, String)>,
}

impl Rule {
    fn replacement(&self, old: &Value, scope: &mut Attempt<'_>) -> Result<Value, ()> {
        match &self.action {
            Action::SetValue { value } => Ok(value.clone()),
            Action::AnonymizeProject | Action::IsolateSession | Action::IsolateCacheKey => {
                let mut hash = Hmac::<Sha256>::new(scope.key);
                let prefix = match self.action {
                    Action::IsolateSession => "session-",
                    Action::IsolateCacheKey => "cache-",
                    _ => "/workspace/",
                };
                if prefix != "/workspace/" { hash.update(prefix.as_bytes()); }
                hash.update(old.as_str().ok_or(())?.as_bytes());
                let digest = hash.finish();
                let mut alias = String::from(prefix);
                for byte in &digest.as_ref()[..16] { write!(alias, "{byte:02x}").unwrap(); }
                if matches!(self.action, Action::AnonymizeProject) {
                    let original = old.as_str().ok_or(())?;
                    if scope.paths.len() >= 1024 || original.len() > 4096 { return Err(()); }
                    scope.paths.push((alias.clone(), original.into()));
                }
                Ok(alias.into())
            }
            Action::RegexReplace { replacement, .. } => {
                let text = old.as_str().ok_or(())?;
                let mut result = String::new();
                let mut end = 0;
                for (step, captures) in self.regex.as_ref().ok_or(())?.captures_iter(text).enumerate() {
                    let m = captures.get(0).ok_or(())?;
                    if step >= 4096 || result.len() + m.start() - end + replacement.len() > LIMIT { return Err(()); }
                    result.push_str(&text[end..m.start()]);
                    let mut template = replacement.as_str();
                    while let Some((literal, tail)) = template.split_once('$') {
                        push(&mut result, literal)?;
                        if let Some(next) = tail.strip_prefix('$') {
                            push(&mut result, "$")?;
                            template = next;
                        } else if let Some(rest) = tail.strip_prefix('{') {
                            let (name, next) = rest.split_once('}').ok_or(())?;
                            let group = match name.parse::<usize>() {
                                Ok(index) => captures.get(index),
                                Err(_) => captures.name(name),
                            };
                            push(&mut result, group.map_or("", |m| m.as_str()))?;
                            template = next;
                        } else {
                            push(&mut result, "$")?;
                            template = tail;
                        }
                    }
                    push(&mut result, template)?;
                    end = m.end();
                }
                if result.len() + text.len() - end > LIMIT { return Err(()); }
                result.push_str(&text[end..]);
                Ok(result.into())
            }
            _ => Err(()),
        }
    }

    fn field(&self, root: &mut Value, scope: &mut Attempt<'_>) -> Result<(), ()> {
        if !self.path.split('/').any(|s| s == "*") {
            return self.at(root, &self.path, scope);
        }
        let mut hits = Vec::new();
        selected(root, &self.path, &mut String::new(), &mut hits, &mut 4096)?;
        let mut size = root.to_string().len();
        for path in hits {
            let old = root.pointer(&path).map_or(0, |v| v.to_string().len());
            self.at(root, &path, scope)?;
            let new = root.pointer(&path).map_or(0, |v| v.to_string().len());
            size = size.saturating_sub(old) + new;
            if size > LIMIT { return Err(()); }
        }
        Ok(())
    }

    fn at(&self, root: &mut Value, path: &str, scope: &mut Attempt<'_>) -> Result<(), ()> {
        let Some(old) = root.pointer(path) else { return Ok(()) };
        if !matches!(self.action, Action::RemoveField | Action::RenameKey { .. }) {
            let next = self.replacement(old, scope)?;
            *root.pointer_mut(path).ok_or(())? = next;
            return Ok(());
        }
        let (parent, key) = path.rsplit_once('/').ok_or(())?;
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

    fn carrier(&self, value: &mut Value, scope: &mut Attempt<'_>) -> Result<(), ()> {
        if let Some(raw) = value.as_str() {
            let mut turn = serde_json::from_str(raw).map_err(|_| ())?;
            self.field(&mut turn, scope)?;
            *value = turn.to_string().into();
            Ok(())
        } else { self.field(value, scope) }
    }

    fn environment(&self, value: &mut Value, scope: &mut Attempt<'_>) -> Result<(), ()> {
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

    fn desktop_git(&self, body: &mut Value, key: &mut Attempt<'_>) -> Result<(), ()> {
        for item in body.get_mut("input").and_then(Value::as_array_mut).into_iter().flatten() {
            if item["type"] == "function_call_output" && item["namespace"] == "agent"
                && item["name"] == "codex_git_state" && item.get("call_id").is_none() {
                self.git_xml(item.get_mut("output").ok_or(())?, "environment_context", key)?;
            } else if item["role"] == "user" {
                let kinds = item.pointer("/internal_chat_message_metadata_passthrough/content_item_kinds").cloned();
                for (index, part) in item.get_mut("content").and_then(Value::as_array_mut).into_iter().flatten().enumerate() {
                    if part["type"] != "input_text" { continue; }
                    let tagged = kinds.as_ref().is_some_and(|list| list[index] == "additional_content.codex_git_state");
                    let wrapper = part["text"].as_str().is_some_and(|s| s.trim().starts_with("<external_codex_git_state>")
                        && s.trim().ends_with("</external_codex_git_state>"));
                    if tagged || kinds.is_none() && wrapper {
                        self.git_xml(part.get_mut("text").ok_or(())?, "external_codex_git_state", key)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn git_xml(&self, field: &mut Value, root: &str, key: &mut Attempt<'_>) -> Result<(), ()> {
        let text = field.as_str().ok_or(())?;
        let options = roxmltree::ParsingOptions { nodes_limit: 10000, ..Default::default() };
        let doc = roxmltree::Document::parse_with_options(text, options).map_err(|_| ())?;
        if !doc.root_element().has_tag_name(root) { return Err(()); }
        let mut nodes = doc.descendants().filter(|n| n.has_tag_name("git")
            && n.parent().is_some_and(|p| p.has_tag_name("environment_context")));
        let git = nodes.next().ok_or(())?;
        let mut children = git.children();
        let child = children.next().filter(|n| n.is_text()).ok_or(())?;
        if nodes.next().is_some() || children.next().is_some() { return Err(()); }
        let mut value: Value = serde_json::from_str(child.text().ok_or(())?).map_err(|_| ())?;
        if !value.is_object() { return Err(()); }
        let old = value.clone();
        self.field(&mut value, key)?;
        if old != value {
            let encoded = value.to_string().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            let range = child.range();
            if text.len() - range.len() + encoded.len() > LIMIT { return Err(()); }
            let mut output = text.to_owned();
            output.replace_range(range, &encoded);
            *field = output.into();
        }
        Ok(())
    }

    fn apply(&self, body: &mut Value, headers: &mut Value, key: &mut Attempt<'_>) -> Result<(), ()> {
        match self.scope {
            Scope::RequestBody => self.field(body, key),
            Scope::RequestHeader => self.field(headers, key),
            Scope::EnvironmentText => {
                let mut hits = Vec::new();
                selected(body, &self.path, &mut String::new(), &mut hits, &mut 4096)?;
                let mut size = body.to_string().len();
                for path in hits {
                    let value = body.pointer_mut(&path).ok_or(())?;
                    let old = value.as_str().ok_or(())?.len();
                    self.environment(value, key)?;
                    size = size - old + value.as_str().ok_or(())?.len();
                    if size > LIMIT { return Err(()); }
                }
                Ok(())
            }
            Scope::DesktopGitContext => self.desktop_git(body, key),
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
        let mut attempt = Attempt { key: &view.scope_key, paths: Vec::new() };
        for (index, rule) in rules.iter().enumerate() {
            let before = attempt.paths.len();
            let result = (|| {
                if size > LIMIT || parsed.is_none() && !matches!(rule.scope, Scope::RequestHeader) { return Err(()); }
                let mut next = body.clone();
                let mut head = headers.clone();
                rule.apply(&mut next, &mut head, &mut attempt)?;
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
            if result.is_err() { attempt.paths.truncate(before); }
            if result.is_err() && matches!(rule.on_error, Failure::RejectRequest) {
                let reason = said!("rejected", rule = index + 1).to_string();
                out.put(op::DENY_BODY, 0, reason.as_str().into(), Str::NONE);
                return Ok(());
            }
        }
        let edited = parsed.as_ref().filter(|old| *old != &body).map(|_| body.to_string());
        if !attempt.paths.is_empty() {
            // 后续规则可能移除刚生成的别名，只交付最终请求里仍然出现的映射。
            let body_text = edited.as_deref().unwrap_or_else(|| std::str::from_utf8(raw).unwrap_or(""));
            let header_text = headers.to_string();
            let sent: BTreeSet<_> = [body_text, header_text.as_str()].into_iter().flat_map(|text| {
                text.match_indices("/workspace/").filter_map(move |(at, _)| text.get(at..at + 43))
            }).collect();
            for (alias, original) in &attempt.paths {
                if sent.contains(alias.as_str()) {
                    out.put(op::RESTORE_PATH, 0, alias.as_str().into(), original.as_str().into());
                }
            }
        }
        if let Some(body) = edited {
            out.put(op::BYTES, 0, body.as_str().into(), Str::NONE);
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
