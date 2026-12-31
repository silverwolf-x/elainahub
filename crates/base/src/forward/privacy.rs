use std::collections::{BTreeMap, HashMap, HashSet};

use bytes::Bytes;
use hyper::header::{HeaderMap, HeaderValue};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use super::scan::{Scan, rewrite_member};
use crate::accounts::oauth;
use crate::said::Said;
use crate::types::{AccountKind, Protocol};

const TURN_METADATA: &str = "x-codex-turn-metadata";
pub(super) const PRIVATE_HEADERS: &[&str] = &[
    "session-id",
    "session_id",
    "thread-id",
    "thread_id",
    "x-codex-installation-id",
    "x-codex-parent-thread-id",
    "x-codex-window-id",
    "x-codex-guardian",
    "x-openai-subagent",
    "x-codex-routing-hint",
    "x-openai-memgen-request",
    "x-openai-internal-codex-residency",
    "x-openai-account-routing-override",
    "x-openai-fedramp",
];
const TURN_KEYS: [&str; 3] = ["turnMetadata", "turn_metadata", TURN_METADATA];
const CLIENT_METADATA: &str = "client_metadata";
/// 计费行的行首标记，和 adapt.rs 共用。
pub(super) const BILLING: &str = "x-anthropic-billing-header:";

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MessagesPrivacy {
    strip_billing: bool,
    strip_user: bool,
}

#[derive(Default)]
pub struct BodyCache(Option<Projection>);

pub type Adapted = Option<(Bytes, Vec<&'static str>)>;

struct Projection {
    policy: MessagesPrivacy,
    input: Bytes,
    output: Adapted,
}

/// 这次发送是否保留并改写官方计费行：官方 Claude 地址加上 Claude 登录或客户端自带登录。
pub fn keeps_billing(target: Protocol, prefix: &str, account: AccountKind) -> bool {
    oauth::official(AccountKind::Claude, target).is_some_and(|url| &*url == prefix)
        && matches!(account, AccountKind::Claude | AccountKind::ClientLogin)
}

impl MessagesPrivacy {
    pub fn new(target: Protocol, prefix: &str, account: AccountKind) -> Self {
        let strip_billing = !keeps_billing(target, prefix, account);
        let claude = oauth::official(AccountKind::Claude, target).is_some_and(|url| &*url == prefix);
        Self { strip_billing, strip_user: !claude }
    }

    pub fn needs_body(self, scan: &Scan, edited: bool) -> bool {
        self.strip_billing && (edited || scan.billing_candidate())
            || self.strip_user && (edited || scan.messages_user())
    }

    pub fn may_echo(self, scan: &Scan) -> bool {
        !self.strip_user && (scan.messages_user() || scan.billing_candidate())
    }

    pub fn body(self, input: Bytes, cache: &mut BodyCache) -> Result<Adapted, Said> {
        if let Some(saved) = &cache.0
            && saved.policy == self && saved.input.as_ptr() == input.as_ptr() && saved.input.len() == input.len()
        {
            return Ok(saved.output.clone());
        }
        let output = project_messages(&input, self.strip_billing, self.strip_user)?;
        cache.0 = Some(Projection { policy: self, input, output: output.clone() });
        Ok(output)
    }
}

pub fn headers(headers: &mut HeaderMap) -> Vec<Box<str>> {
    let mut losses: Vec<Box<str>> = PRIVATE_HEADERS.iter().copied()
        .filter(|name| headers.remove(*name).is_some())
        .map(Into::into)
        .collect();
    if let Some(original) = headers.get(TURN_METADATA) {
        let projected = if headers.get_all(TURN_METADATA).iter().nth(1).is_some() {
            Err(())
        } else {
            turn_metadata(original.as_bytes())
        };
        match projected {
            Ok(Some(value)) if original.as_bytes() == value.as_bytes() => {}
            Ok(Some(value)) => {
                headers.insert(TURN_METADATA, HeaderValue::from_static(value));
                losses.push(TURN_METADATA.into());
            }
            Ok(None) => {
                headers.remove(TURN_METADATA);
                losses.push(TURN_METADATA.into());
            }
            Err(()) => {
                headers.remove(TURN_METADATA);
                losses.push("x-codex-turn-metadata.invalid".into());
                log::debug!("丢弃无效的 {TURN_METADATA}");
            }
        }
    }
    losses
}

/// 官方上游用不到第三方客户端的归属头。只登记字段名。
pub fn upstream_headers(headers: &mut HeaderMap, prefix: &str, clean_attribution: bool) -> Vec<Box<str>> {
    let mut losses = self::headers(headers);
    let official = clean_attribution && [(AccountKind::Codex, Protocol::Responses), (AccountKind::Claude, Protocol::Messages)]
        .into_iter()
        .any(|(kind, protocol)| oauth::official(kind, protocol).is_some_and(|url| &*url == prefix));
    if official {
        let attribution: Vec<_> = headers.keys().filter(|name| {
            let name = name.as_str();
            matches!(name, "http-referer" | "x-title" | "x-platform")
                || name.starts_with("x-zcode-") || name.starts_with("x-os-")
        }).cloned().collect();
        for name in attribution {
            headers.remove(&name);
            losses.push(name.as_str().into());
        }
    }
    losses
}

#[derive(Deserialize)]
struct TurnMetadata {
    #[serde(default, deserialize_with = "metadata_text")]
    request_kind: Option<String>,
}

fn turn_metadata(raw: &[u8]) -> Result<Option<&'static str>, ()> {
    if raw.trim_ascii_start().first() != Some(&b'{') {
        return Err(());
    }
    let fields: TurnMetadata = serde_json::from_slice(raw).map_err(|_| ())?;
    Ok(match fields.request_kind.as_deref() {
        Some("turn") => Some(r#"{"request_kind":"turn"}"#),
        Some("prewarm") => Some(r#"{"request_kind":"prewarm"}"#),
        Some("compaction") => Some(r#"{"request_kind":"compaction"}"#),
        Some("memory") => Some(r#"{"request_kind":"memory"}"#),
        _ => None,
    })
}

#[derive(Deserialize)]
struct ClientMetadata {
    #[serde(default, deserialize_with = "metadata_text")]
    originator: Option<String>,
    #[serde(default, rename = "x-codex-turn-metadata", deserialize_with = "metadata_text")]
    turn: Option<String>,
    #[serde(flatten)]
    _discarded: HashMap<String, String>,
}

fn metadata_text<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

fn client_metadata(raw: &[u8]) -> Result<Option<Vec<u8>>, ()> {
    if raw.first() != Some(&b'{') {
        return Err(());
    }
    let fields: ClientMetadata = serde_json::from_slice(raw).map_err(|_| ())?;
    let turn = match fields.turn.as_deref() {
        Some(turn) => turn_metadata(turn.as_bytes())?,
        None => None,
    };
    let kept: BTreeMap<_, _> = [
        ("originator", fields.originator.as_deref()),
        (TURN_METADATA, turn),
    ].into_iter().filter_map(|(name, value)| value.map(|value| (name, value))).collect();
    if kept.is_empty() {
        return Ok(None);
    }
    serde_json::to_vec(&kept).map(Some).map_err(|_| ())
}

pub fn may_have_client_metadata(raw: &[u8]) -> bool {
    raw.trim_ascii_start().first() == Some(&b'{')
        && (memchr::memmem::find(raw, CLIENT_METADATA.as_bytes()).is_some()
            || ["request_country", "access_programs"].iter().any(|key| memchr::memmem::find(raw, key.as_bytes()).is_some())
            || TURN_KEYS.iter().any(|key| memchr::memmem::find(raw, key.as_bytes()).is_some())
            || memchr::memmem::find(raw, b"\\u").is_some())
}

pub fn project_body(raw: &[u8]) -> Result<Option<(Bytes, &'static str)>, Said> {
    let value = read_body(raw, CLIENT_METADATA)?;
    let mut loss = "client_metadata.invalid";
    let edit = rewrite_member(value.get().as_bytes(), CLIENT_METADATA, |metadata| {
        match client_metadata(metadata) {
            Ok(projected) => {
                loss = CLIENT_METADATA;
                projected
            }
            Err(()) => None,
        }
    }).map_err(|_| bad(CLIENT_METADATA))?;
    if edit.is_some() && loss != CLIENT_METADATA {
        log::debug!("丢弃无效的 {CLIENT_METADATA}");
    }
    let mut edit = edit;
    for key in ["request_country", "access_programs"] {
        let current = edit.as_deref().unwrap_or(raw);
        if let Some(next) = rewrite_member(current, key, |_| None).map_err(|_| bad(key))? {
            loss = key;
            edit = Some(next);
        }
    }
    for key in TURN_KEYS {
        let current = edit.as_deref().unwrap_or(raw);
        if let Some(next) = rewrite_member(current, key, |value| {
            let projected = if value.first() == Some(&b'"') {
                let text = serde_json::from_slice::<String>(value).ok()?;
                serde_json::to_vec(turn_metadata(text.as_bytes()).ok()??).ok()?
            } else {
                turn_metadata(value).ok()??.as_bytes().to_vec()
            };
            Some(projected)
        }).map_err(|_| bad(key))? {
            if edit.is_none() {
                loss = key;
            }
            edit = Some(next);
        }
    }
    Ok(edit.map(|body| (body.into(), loss)))
}

pub fn read_body<'a>(raw: &'a [u8], field: &str) -> Result<&'a RawValue, Said> {
    serde_json::from_slice(raw).map_err(|_| bad(field))
}

fn bad(field: &str) -> Said {
    Said::new("error.private_metadata").with("field", field)
}

/// ASCII 键名和计费标记也可能用 JSON Unicode 转义。
pub(super) fn might_have_billing(raw: &[u8]) -> bool {
    memchr::memmem::find(raw, b"\\u").is_some()
        || memchr::memchr2_iter(b'x', b'X', raw).any(|at| {
            raw.get(at..at + BILLING.len()).is_some_and(|name| name.eq_ignore_ascii_case(BILLING.as_bytes()))
        })
}

#[derive(Deserialize)]
struct Messages<'a> {
    #[serde(borrow)]
    system: Option<&'a RawValue>,
    #[serde(borrow)]
    metadata: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Metadata<'a> {
    #[serde(borrow)]
    user_id: Option<&'a RawValue>,
}

pub fn error_identifiers(raw: &[u8]) -> Vec<String> {
    let Ok(request) = serde_json::from_slice::<Messages<'_>>(raw).inspect_err(|error| {
        log::debug!("无法读取错误遮罩所需的 Messages 字段，位置 {}:{}", error.line(), error.column());
    }) else {
        return Vec::new();
    };
    let parse = |text: &str| serde_json::from_str::<serde_json::Value>(text).inspect_err(|error| {
        log::debug!("无法读取错误遮罩所需的元数据，位置 {}:{}", error.line(), error.column());
    }).ok();
    let mut identifiers = HashSet::new();
    let mut remember = |value: &str| {
        if !value.is_empty() {
            identifiers.insert(value.to_owned());
        }
    };
    if let Some(metadata) = request.metadata.and_then(|raw| parse(raw.get()))
        && let Some(user) = metadata.get("user_id").and_then(serde_json::Value::as_str)
    {
        remember(user);
        if user.trim_start().starts_with('{') {
            if let Some(fields) = parse(user) {
                for name in ["device_id", "account_uuid", "account_id", "session_id"] {
                    if let Some(value) = fields.get(name).and_then(serde_json::Value::as_str) {
                        remember(value);
                    }
                }
            }
        } else if let Some(user) = user.strip_prefix("user_")
            && (user.contains("_account_") || user.contains("_session_"))
        {
            let (owner, session) = user.rsplit_once("_session_").unwrap_or((user, ""));
            let (device, account) = owner.split_once("_account_").unwrap_or((owner, ""));
            for value in [device, account, session] {
                remember(value);
            }
        }
    }
    if let Some(system) = request.system.filter(|raw| might_have_billing(raw.get().as_bytes()))
        .and_then(|raw| parse(raw.get()))
    {
        let blocks = system.as_array().into_iter().flatten().filter_map(|block| {
            if block.get("type")?.as_str()? == "text" { block.get("text")?.as_str() } else { None }
        });
        for text in system.as_str().into_iter().chain(blocks) {
            if let Some(rest) = strip_billing(text) {
                for line in text[..text.len() - rest.len()].lines() {
                    let Some(value) = line.trim_start().get(BILLING.len()..).map(str::trim) else { continue };
                    remember(value);
                    for (name, value) in value.split(';').filter_map(|part| part.split_once('=')) {
                        if name.trim().eq_ignore_ascii_case("cch") {
                            remember(value.trim().trim_matches('"'));
                        }
                    }
                }
            }
        }
    }
    identifiers.into_iter().collect()
}

fn project_messages(raw: &[u8], strip_billing: bool, strip_user: bool) -> Result<Adapted, Said> {
    let request: Messages<'_> = serde_json::from_slice(raw).map_err(|_| bad("system/metadata"))?;
    let mut patches = Vec::new();
    let mut losses = Vec::new();
    if strip_billing
        && let Some(system) = request.system.filter(|system| might_have_billing(system.get().as_bytes()))
        && let Some((patch, cache_removed)) = without_billing(system)?
    {
        patches.push((system, patch));
        losses.push("system.x-anthropic-billing-header");
        if cache_removed {
            losses.push("system[].cache_control");
        }
    }
    if strip_user && let Some(metadata) = request.metadata
        && let Some(patch) = without_private_user(metadata)?
    {
        patches.push((metadata, patch));
        losses.push("metadata.user_id");
    }
    if patches.is_empty() {
        return Ok(None);
    }
    patches.sort_unstable_by_key(|(value, _)| value.get().as_ptr() as usize);
    let mut body = Vec::with_capacity(raw.len());
    let mut from = 0;
    for (value, patch) in patches {
        let at = value.get().as_ptr() as usize - raw.as_ptr() as usize;
        body.extend_from_slice(&raw[from..at]);
        body.extend_from_slice(&patch);
        from = at + value.get().len();
    }
    body.extend_from_slice(&raw[from..]);
    Ok(Some((body.into(), losses)))
}

fn without_private_user(metadata: &RawValue) -> Result<Option<Vec<u8>>, Said> {
    let invalid = || bad("metadata.user_id");
    let fields: Metadata<'_> = serde_json::from_str(metadata.get()).map_err(|_| invalid())?;
    let Some(user) = fields.user_id else { return Ok(None) };
    let text: String = serde_json::from_str(user.get()).map_err(|_| invalid())?;
    let identifiers = ["device_id", "account_uuid", "account_id"];
    let private = if text.trim_start().starts_with('{')
        && (identifiers.iter().any(|key| text.contains(*key)) || text.contains("\\u"))
    {
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|_| invalid())?;
        identifiers.iter().any(|key| value.get(*key).is_some())
    } else {
        text.starts_with("user_") && (text.contains("_account_") || text.contains("_session_"))
    };
    if !private {
        return Ok(None);
    }
    rewrite_member(metadata.get().as_bytes(), "user_id", |_| None).map_err(|_| invalid())
}

#[derive(Deserialize)]
struct TextBlock<'a> {
    #[serde(rename = "type")]
    kind: String,
    #[serde(borrow)]
    text: Option<&'a RawValue>,
    #[serde(borrow)]
    cache_control: Option<&'a RawValue>,
}

fn without_billing(system: &RawValue) -> Result<Option<(Vec<u8>, bool)>, Said> {
    let invalid = || bad("system");
    let mut cache_removed = false;
    let patch = match system.get().as_bytes().first() {
        Some(b'"') => {
            let text: String = serde_json::from_str(system.get()).map_err(|_| invalid())?;
            let Some(rest) = strip_billing(&text) else { return Ok(None) };
            serde_json::to_vec(rest).map_err(|_| invalid())?
        }
        Some(b'[') => {
            let blocks: Vec<&RawValue> = serde_json::from_str(system.get()).map_err(|_| invalid())?;
            let mut kept = Vec::<&RawValue>::with_capacity(blocks.len());
            let mut changed = false;
            let mut replaced = Vec::new();
            for block in blocks {
                if !might_have_billing(block.get().as_bytes()) {
                    kept.push(block);
                    continue;
                }
                let fields: TextBlock<'_> = serde_json::from_str(block.get()).map_err(|_| invalid())?;
                if fields.kind != "text" {
                    kept.push(block);
                    continue;
                }
                let Some(value) = fields.text else {
                    kept.push(block);
                    continue;
                };
                let text: String = serde_json::from_str(value.get()).map_err(|_| invalid())?;
                let Some(rest) = strip_billing(&text) else {
                    kept.push(block);
                    continue;
                };
                changed = true;
                if !rest.is_empty() {
                    replaced.push((kept.len(), replace(block.get().as_bytes(), value, &serde_json::to_vec(rest).map_err(|_| invalid())?)));
                } else {
                    cache_removed |= fields.cache_control.is_some();
                    continue;
                }
                kept.push(block);
            }
            if !changed {
                return Ok(None);
            }
            let mut array = vec![b'['];
            let mut replaced = replaced.into_iter().peekable();
            for (at, block) in kept.into_iter().enumerate() {
                if at != 0 {
                    array.push(b',');
                }
                if let Some((_, text)) = replaced.next_if(|(index, _)| *index == at) {
                    array.extend(text);
                } else {
                    array.extend_from_slice(block.get().as_bytes());
                }
            }
            array.push(b']');
            array
        }
        _ => return Ok(None),
    };
    Ok(Some((patch, cache_removed)))
}

fn strip_billing(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some(line) = rest.trim_start().get(..BILLING.len())
        && line.eq_ignore_ascii_case(BILLING)
    {
        rest = rest.trim_start().split_once('\n').map_or("", |(_, next)| next);
    }
    (rest.len() != text.len()).then_some(rest)
}

fn replace(input: &[u8], old: &RawValue, replacement: &[u8]) -> Vec<u8> {
    let at = old.get().as_ptr() as usize - input.as_ptr() as usize;
    [&input[..at], replacement, &input[at + old.get().len()..]].concat()
}
