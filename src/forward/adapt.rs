//! 客户端特征适配：只给网关里的官方登录账号、发往对应官方目标的生成请求补官方客户端特征。
//! 客户端本来就是官方客户端时原样透传；API 密钥账号和第三方渠道不参与。方案和取舍见 docs/plans/191-client-adaptation.md。
use bytes::Bytes;
use elaina_plugin::{agent, operation};
use hyper::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use memchr::memmem;
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::accounts::oauth;
use crate::config::Config;
use crate::forward::scan;
use crate::secrets::{Secrets, hex};
use crate::types::{AccountKind, Protocol, RequestState};

/// 官方 Claude Code 在 system 最前面的固定身份句。
pub(crate) const CLAUDE_CODE_SENTENCE: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
/// 给非官方客户端的工具名加的前缀，回给客户端时去掉。
const TOOL_PREFIX: &str = "proxy_";
const CLAUDE_UA: &str = "claude-cli/2.1.287 (external, cli)";
/// 对齐 AxonHub claudecode/constants.go 的 Claude Code beta 列表，客户端自带的 beta 合并保留。
const CLAUDE_BETA: &str = "claude-code-20250219,context-1m-2025-08-07,interleaved-thinking-2025-05-14,redact-thinking-2026-02-12,context-management-2025-06-27,prompt-caching-scope-2026-01-05,mid-conversation-system-2026-04-07,effort-2025-11-24";
/// 客户端没带时补上的官方特征头，取值对齐 AxonHub claudecode/outbound.go。
const CLAUDE_HEADERS: [(&str, &str); 12] = [
    ("anthropic-version", "2023-06-01"),
    ("anthropic-dangerous-direct-browser-access", "true"),
    ("x-app", "cli"),
    ("x-stainless-helper-method", "stream"),
    ("x-stainless-retry-count", "0"),
    ("x-stainless-runtime-version", "v26.3.0"),
    ("x-stainless-package-version", "0.127.0"),
    ("x-stainless-runtime", "node"),
    ("x-stainless-lang", "js"),
    ("x-stainless-arch", "arm64"),
    ("x-stainless-os", "MacOS"),
    ("x-stainless-timeout", "600"),
];

/// 这次尝试要不要给 Claude 登录账号补 Claude Code 特征。O(1)。
pub(super) fn claude_applies(
    config: &Config, req: &RequestState, account: AccountKind, target: Protocol, prefix: &str, generates: bool,
) -> bool {
    config.claude_adaptation
        && generates
        && req.operation == operation::GENERATE
        && req.agent != agent::CLAUDE_CODE
        && account == AccountKind::Claude
        && target == Protocol::Messages
        && oauth::official(AccountKind::Claude, target).is_some_and(|url| &*url == prefix)
}

/// 补官方特征头：User-Agent 换成 claude-cli，其余只补缺的，Anthropic-Beta 和客户端原有的合并。O(头数)。
pub(super) fn claude_headers(headers: &mut HeaderMap) {
    let betas = claude_beta(headers);
    headers.insert(USER_AGENT, HeaderValue::from_static(CLAUDE_UA));
    for (name, value) in CLAUDE_HEADERS {
        headers.entry(HeaderName::from_static(name)).or_insert(HeaderValue::from_static(value));
    }
    if let Ok(value) = HeaderValue::from_str(&betas) {
        headers.insert(HeaderName::from_static("anthropic-beta"), value);
    }
}

fn claude_beta(headers: &HeaderMap) -> String {
    let mut parts: Vec<String> = Vec::new();
    for beta in CLAUDE_BETA.split(',') {
        push_beta(&mut parts, beta);
    }
    for value in headers.get_all("anthropic-beta") {
        for beta in value.to_str().unwrap_or_default().split(',') {
            push_beta(&mut parts, beta);
        }
    }
    parts.join(",")
}

fn push_beta(parts: &mut Vec<String>, beta: &str) {
    let beta = beta.trim();
    if !beta.is_empty() && !parts.iter().any(|known| known == beta) {
        parts.push(beta.to_owned());
    }
}

/// 官方 Claude 地址要求 `?beta=true`，客户端已经带过就不重复加。
pub(super) fn claude_beta_path(path: &mut String) {
    let already = path
        .split_once('?')
        .is_some_and(|(_, query)| query.split('&').any(|part| part == "beta=true" || part == "beta="));
    if already {
        return;
    }
    path.push_str(if path.contains('?') { "&beta=true" } else { "?beta=true" });
}

/// 按账号生成稳定的 metadata.user_id（新版 JSON 写法）。设备号、账号号由本机密钥和账号编号派生。
/// 会话号优先沿用客户端的会话标识，同样按账号隔离；没有就是该账号固定的一个值。O(会话长度)。
pub(super) fn claude_user_id(secrets: &Secrets, account: u32, session: Option<&[u8]>, carried: Option<&str>) -> String {
    let device = hex(&secrets.derive(format!("elainahub:claude:device:{account}").as_bytes()));
    let account_uuid = uuid(&secrets.derive(format!("elainahub:claude:account:{account}").as_bytes()));
    let seed = carried
        .map(str::as_bytes)
        .filter(|seed| !seed.is_empty())
        .or_else(|| session.filter(|seed| !seed.is_empty()))
        .unwrap_or_default();
    let mut input = format!("elainahub:claude:session:{account}:").into_bytes();
    input.extend_from_slice(seed);
    let session_id = uuid(&secrets.derive(&input));
    format!(
        "{{\"device_id\":\"{device}\",\"account_uuid\":\"{account_uuid}\",\"session_id\":\"{session_id}\"}}"
    )
}

fn uuid(raw: &[u8; 32]) -> String {
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&raw[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{}-{}-{}-{}-{}",
        hex(&bytes[0..4]),
        hex(&bytes[4..6]),
        hex(&bytes[6..8]),
        hex(&bytes[8..10]),
        hex(&bytes[10..16])
    )
}

/// 客户端原来的 metadata.user_id 里带的会话编号，新旧两种写法都认。只用来延续客户端会话。
pub(super) fn carried_session(body: &[u8]) -> Option<String> {
    let metadata = scan::member(body, "metadata")?;
    let raw = scan::member(metadata, "user_id")?;
    let text: String = serde_json::from_slice(raw).ok()?;
    if text.trim_start().starts_with('{') {
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        return value.get("session_id")?.as_str().filter(|id| !id.is_empty()).map(str::to_owned);
    }
    text.rsplit_once("session_").map(|(_, id)| id.to_owned()).filter(|id| !id.is_empty())
}

/// 改过的正文，以及有没有给工具名加前缀（要在响应里还原）。
pub(super) struct ClaudeBody {
    pub body: Option<Bytes>,
    pub prefixed: bool,
}

/// 给发往官方 Claude 的 Messages 正文档补身份句、按账号的 user_id 和工具名前缀。不改写失败就当没改。
pub(super) fn claude_body(raw: &[u8], user_id: &str) -> ClaudeBody {
    match claude_rewrite(raw, user_id) {
        Ok(Some((body, prefixed))) => ClaudeBody { body: Some(body.into()), prefixed },
        _ => ClaudeBody { body: None, prefixed: false },
    }
}

#[derive(Deserialize)]
struct ClaudeRequest<'a> {
    #[serde(borrow)]
    system: Option<&'a RawValue>,
    #[serde(borrow)]
    metadata: Option<&'a RawValue>,
    #[serde(borrow)]
    tools: Option<&'a RawValue>,
    #[serde(borrow)]
    tool_choice: Option<&'a RawValue>,
}

type Patch = (usize, usize, Vec<u8>);

fn claude_rewrite(raw: &[u8], user_id: &str) -> Result<Option<(Vec<u8>, bool)>, ()> {
    let request: ClaudeRequest<'_> = serde_json::from_slice(raw).map_err(|_| ())?;
    let mut patches: Vec<Patch> = Vec::new();
    let mut head: Vec<Vec<u8>> = Vec::new();
    // 已经有 4 个缓存断点时不再加，Claude 最多收 4 个。
    let omit_cache = memmem::find_iter(raw, b"\"cache_control\"").take(4).count() >= 4;
    let block = identity_block(omit_cache);
    match request.system {
        Some(system) => {
            if let Some(new) = system_with_identity(system.get().as_bytes(), &block) {
                patches.push((offset(raw, system.get()), offset(raw, system.get()) + system.get().len(), new));
            }
        }
        None => head.push([&b"\"system\":["[..], &block, b"]"].concat()),
    }
    match request.metadata {
        Some(metadata) => {
            if let Some(new) = metadata_with_user(metadata.get().as_bytes(), user_id)? {
                patches.push((offset(raw, metadata.get()), offset(raw, metadata.get()) + metadata.get().len(), new));
            }
        }
        None => {
            let value = serde_json::to_vec(user_id).map_err(|_| ())?;
            head.push([&b"\"metadata\":{\"user_id\":"[..], &value, b"}"].concat());
        }
    }
    let mut prefixed = false;
    let mut renamed: Vec<(String, String)> = Vec::new();
    if let Some(tools) = request.tools
        && let Some(new) = prefix_tools(tools.get().as_bytes(), &mut renamed)
    {
        patches.push((offset(raw, tools.get()), offset(raw, tools.get()) + tools.get().len(), new));
        prefixed = true;
    }
    if prefixed
        && let Some(choice) = request.tool_choice
        && let Some(new) = prefix_choice(choice.get().as_bytes(), &renamed)
    {
        patches.push((offset(raw, choice.get()), offset(raw, choice.get()) + choice.get().len(), new));
    }
    if !head.is_empty() {
        let open = raw.iter().position(|b| !b.is_ascii_whitespace()).ok_or(())?;
        if raw.get(open) != Some(&b'{') {
            return Err(());
        }
        let next = raw[open + 1..].iter().position(|b| !b.is_ascii_whitespace()).map(|at| open + 1 + at).ok_or(())?;
        let mut insert = head.join(&b','[..]);
        if raw.get(next) != Some(&b'}') {
            insert.push(b',');
        }
        patches.push((open + 1, open + 1, insert));
    }
    if patches.is_empty() {
        return Ok(None);
    }
    patches.sort_unstable_by_key(|(start, _, _)| *start);
    let mut body = Vec::with_capacity(raw.len() + 192);
    let mut from = 0;
    for (start, end, patch) in patches {
        if start < from || end > raw.len() {
            return Err(());
        }
        body.extend_from_slice(&raw[from..start]);
        body.extend_from_slice(&patch);
        from = end;
    }
    body.extend_from_slice(&raw[from..]);
    Ok(Some((body, prefixed)))
}

fn offset(raw: &[u8], value: &[u8]) -> usize {
    value.as_ptr() as usize - raw.as_ptr() as usize
}

fn identity_block(omit_cache: bool) -> Vec<u8> {
    let text = serde_json::json!({
        "type": "text",
        "text": CLAUDE_CODE_SENTENCE,
        "cache_control": { "type": "ephemeral" },
    });
    if omit_cache {
        serde_json::to_vec(&serde_json::json!({ "type": "text", "text": CLAUDE_CODE_SENTENCE })).unwrap_or_default()
    } else {
        serde_json::to_vec(&text).unwrap_or_default()
    }
}

fn system_with_identity(system: &[u8], block: &[u8]) -> Option<Vec<u8>> {
    match system.first()? {
        b'"' => {
            let text: String = serde_json::from_slice(system).ok()?;
            if text.trim_start().starts_with(CLAUDE_CODE_SENTENCE) {
                return None;
            }
            let mut out = vec![b'['];
            out.extend_from_slice(block);
            if !text.is_empty() {
                out.push(b',');
                out.extend_from_slice(br#"{"type":"text","text":"#);
                out.extend_from_slice(&serde_json::to_vec(&text).ok()?);
                out.push(b'}');
            }
            out.push(b']');
            Some(out)
        }
        b'[' => {
            let blocks = scan::items(system);
            if let Some(first) = blocks.first()
                && scan::member(first, "type") == Some(&b"\"text\""[..])
                && scan::member(first, "text")
                    .and_then(|text| serde_json::from_slice::<String>(text).ok())
                    .is_some_and(|text| text.trim_start().starts_with(CLAUDE_CODE_SENTENCE))
            {
                return None;
            }
            let mut out = vec![b'['];
            out.extend_from_slice(block);
            let rest = system[1..].trim_ascii_start();
            if rest.starts_with(b"]") {
                out.push(b']');
            } else {
                out.push(b',');
                out.extend_from_slice(rest);
            }
            Some(out)
        }
        _ => None,
    }
}

fn metadata_with_user(metadata: &[u8], user_id: &str) -> Result<Option<Vec<u8>>, ()> {
    let mut map: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(metadata).map_err(|_| ())?;
    let value = serde_json::Value::from(user_id);
    if map.get("user_id") == Some(&value) {
        return Ok(None);
    }
    map.insert("user_id".into(), value);
    serde_json::to_vec(&serde_json::Value::Object(map)).map(Some).map_err(|_| ())
}

/// 给客户端自定义工具的 name 加前缀，服务端执行的工具不改。顺便记下改名对应。
fn prefix_tools(tools: &[u8], renamed: &mut Vec<(String, String)>) -> Option<Vec<u8>> {
    if tools.first() != Some(&b'[') {
        return None;
    }
    let mut changed = false;
    let mut out = Vec::with_capacity(tools.len() + 16);
    out.push(b'[');
    for (at, item) in scan::items(tools).into_iter().enumerate() {
        if at != 0 {
            out.push(b',');
        }
        let custom = scan::member(item, "type").is_none_or(|kind| kind == b"\"custom\"");
        let prefixed = custom.then(|| scan::member(item, "name")).flatten().and_then(|raw| {
            let name: String = serde_json::from_slice(raw).ok()?;
            if name.starts_with(TOOL_PREFIX) {
                return None;
            }
            let new = format!("{TOOL_PREFIX}{name}");
            let encoded = serde_json::to_vec(&new).ok()?;
            let start = offset(item, raw);
            let mut full = Vec::with_capacity(item.len() + TOOL_PREFIX.len());
            full.extend_from_slice(&item[..start]);
            full.extend_from_slice(&encoded);
            full.extend_from_slice(&item[start + raw.len()..]);
            renamed.push((name, new));
            Some(full)
        });
        if let Some(full) = prefixed {
            changed = true;
            out.extend_from_slice(&full);
        } else {
            out.extend_from_slice(item);
        }
    }
    out.push(b']');
    changed.then_some(out)
}

fn prefix_choice(choice: &[u8], renamed: &[(String, String)]) -> Option<Vec<u8>> {
    if choice.first() != Some(&b'{') {
        return None;
    }
    let raw = scan::member(choice, "name")?;
    let name: String = serde_json::from_slice(raw).ok()?;
    let (_, new) = renamed.iter().find(|(old, _)| *old == name)?;
    let encoded = serde_json::to_vec(new).ok()?;
    let start = offset(choice, raw);
    let mut out = Vec::with_capacity(choice.len() + TOOL_PREFIX.len());
    out.extend_from_slice(&choice[..start]);
    out.extend_from_slice(&encoded);
    out.extend_from_slice(&choice[start + raw.len()..]);
    Some(out)
}

/// 响应里还原带前缀的工具名。SSE 逐块扣住可能是模式开头的尾巴；非流式攒齐后一次改。
pub(super) struct Restore {
    protocol: Protocol,
    carry: Vec<u8>,
    whole: Vec<u8>,
}

/// 上面改名时写进去的 name 写法。响应里工具名是这个键的值。
const PATTERN: &[u8] = b"\"name\":\"proxy_";
const REPLACE: &[u8] = b"\"name\":\"";

impl Restore {
    pub(super) fn new(protocol: Protocol) -> Restore {
        Restore { protocol, carry: Vec::new(), whole: Vec::new() }
    }

    /// 流式：去掉模式里的前缀，剩下的立刻交出，只扣住可能是模式开头的尾巴。
    pub(super) fn feed(&mut self, chunk: &[u8]) -> Bytes {
        let mut input = std::mem::take(&mut self.carry);
        input.extend_from_slice(chunk);
        let out = strip_pattern(&input, &mut self.carry);
        out.into()
    }

    /// 流式结束：把扣住的尾巴交出去。
    pub(super) fn flush(&mut self) -> Bytes {
        std::mem::take(&mut self.carry).into()
    }

    /// 非流式：先攒齐。
    pub(super) fn hold(&mut self, chunk: &[u8]) {
        self.whole.extend_from_slice(chunk);
    }

    /// 非流式收齐后交出整段。Messages 只改 tool_use 块的 name，不碰工具参数；其余协议按同样的模式改。
    pub(super) fn finish(&mut self) -> Bytes {
        let input = std::mem::take(&mut self.whole);
        if self.protocol == Protocol::Messages {
            return rewrite_messages_body(&input).map_or_else(|| input.into(), Bytes::from);
        }
        let mut carry = Vec::new();
        let mut out = strip_pattern(&input, &mut carry);
        out.extend_from_slice(&carry);
        out.into()
    }
}

/// 把 `PATTERN` 换成 `REPLACE`，把末尾可能是模式开头的部分留到 `carry`。O(块长)。
fn strip_pattern(input: &[u8], carry: &mut Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut at = 0;
    while let Some(found) = memmem::find(&input[at..], PATTERN) {
        let start = at + found;
        out.extend_from_slice(&input[at..start]);
        out.extend_from_slice(REPLACE);
        at = start + PATTERN.len();
    }
    let keep = (1..PATTERN.len())
        .rev()
        .find(|&n| input.len() >= n && &input[input.len() - n..] == &PATTERN[..n])
        .unwrap_or(0);
    if keep > 0 && input.len() - keep < at {
        // 尾巴落在最后一次替换里，不可能是单独的模式开头。
        out.extend_from_slice(&input[at..]);
        carry.clear();
        return out;
    }
    out.extend_from_slice(&input[at..input.len() - keep]);
    carry.clear();
    carry.extend_from_slice(&input[input.len() - keep..]);
    out
}

/// Messages 非流式回复：只把 type 是 tool_use 的块的 name 前缀去掉，其余字节不动。
fn rewrite_messages_body(input: &[u8]) -> Option<Vec<u8>> {
    let content = scan::member(input, "content")?;
    if content.first() != Some(&b'[') {
        return None;
    }
    let blocks = scan::items(content);
    let mut changed = false;
    let rewritten: Vec<Vec<u8>> = blocks
        .iter()
        .map(|block| {
            if scan::member(block, "type") == Some(&b"\"tool_use\""[..])
                && let Ok(Some(new)) = scan::rewrite_member(block, "name", |value| {
                    let name: String = serde_json::from_slice(value).ok()?;
                    serde_json::to_vec(name.strip_prefix(TOOL_PREFIX)?).ok()
                })
            {
                changed = true;
                return new;
            }
            block.to_vec()
        })
        .collect();
    if !changed {
        return None;
    }
    let start = offset(input, content);
    let mut out = Vec::with_capacity(input.len());
    out.extend_from_slice(&input[..start]);
    out.push(b'[');
    for (at, block) in rewritten.iter().enumerate() {
        if at != 0 {
            out.push(b',');
        }
        out.extend_from_slice(block);
    }
    out.push(b']');
    out.extend_from_slice(&input[start + content.len()..]);
    Some(out)
}

/// 官方 Codex CLI 的版本、User-Agent 和来源名，对齐 AxonHub openai/codex/constants.go。
const CODEX_VERSION: &str = "0.159.0";
const CODEX_UA: &str = "codex_cli_rs/0.159.0";
pub(crate) const CODEX_ORIGINATOR: &str = "codex_cli_rs";
const CODEX_BETA_FEATURES: &str = "remote_compaction_v2";
const CODEX_WINDOW_SUFFIX: &str = ":0";

/// 这次尝试要不要给 Codex 登录账号补官方 Codex 客户端特征。O(1)。
pub(super) fn codex_applies(
    config: &Config, req: &RequestState, account: AccountKind, target: Protocol, prefix: &str, generates: bool,
) -> bool {
    config.codex_adaptation
        && generates
        && req.operation == operation::GENERATE
        && req.agent != agent::CODEX
        && account == AccountKind::Codex
        && target == Protocol::Responses
        && oauth::official(AccountKind::Codex, target).is_some_and(|url| &*url == prefix)
}

/// 按账号派生的 Codex 关联标识。全部由本机密钥和账号编号派生，不取自客户端被删除的元数据。
pub(super) struct CodexIds {
    pub session: String,
    pub window: String,
    pub installation: String,
    pub turn: String,
    pub request: String,
    pub started_ms: i64,
}

/// `seed` 是客户端声明的会话标识（不含被隐私规则删除的头）；没有就用客户端密钥编号。
/// 同一个账号、同一个会话得到同一组值，换账号就变。O(会话长度)。
pub(super) fn codex_ids(secrets: &Secrets, account: u32, client: &str, seed: Option<&[u8]>, request: u64) -> CodexIds {
    let installation = uuid(&secrets.derive(format!("elainahub:codex:installation:{account}").as_bytes()));
    let mut input = format!("elainahub:codex:session:{account}:").into_bytes();
    match seed.filter(|seed| !seed.is_empty()) {
        Some(seed) => input.extend_from_slice(seed),
        None => input.extend_from_slice(client.as_bytes()),
    }
    let session = uuid(&secrets.derive(&input));
    let window = format!("{session}{CODEX_WINDOW_SUFFIX}");
    let turn = uuid(&secrets.derive(format!("elainahub:codex:turn:{account}:{request}").as_bytes()));
    let request_id = uuid(&secrets.derive(format!("elainahub:codex:request:{account}:{request}").as_bytes()));
    let offset = secrets.derive(format!("elainahub:codex:started:{account}").as_bytes());
    let offset = u64::from_be_bytes([offset[0], offset[1], offset[2], offset[3], offset[4], offset[5], offset[6], offset[7]]);
    let now = crate::now_ms();
    let started_ms = now - now.rem_euclid(600_000) + (offset % 600_000) as i64;
    CodexIds { session, window, installation, turn, request: request_id, started_ms }
}

/// 补官方 Codex 身份和关联头。客户端没带的相关头也补上，值来自网关按账号生成的新标识。
/// 已经在隐私过滤前被删掉的客户端值不会回到这里。O(头数)。
pub(super) fn codex_headers(headers: &mut HeaderMap, ids: &CodexIds) {
    headers.insert(USER_AGENT, HeaderValue::from_static(CODEX_UA));
    headers.insert(HeaderName::from_static("originator"), HeaderValue::from_static(CODEX_ORIGINATOR));
    headers.insert(HeaderName::from_static("version"), HeaderValue::from_static(CODEX_VERSION));
    headers.insert(HeaderName::from_static("session-id"), header(&ids.session));
    headers.insert(HeaderName::from_static("thread-id"), header(&ids.session));
    headers.insert(HeaderName::from_static("x-codex-window-id"), header(&ids.window));
    headers.insert(HeaderName::from_static("x-codex-installation-id"), header(&ids.installation));
    headers.insert(HeaderName::from_static("x-client-request-id"), header(&ids.request));
    headers
        .entry(HeaderName::from_static("x-codex-beta-features"))
        .or_insert(HeaderValue::from_static(CODEX_BETA_FEATURES));
    headers
        .entry(HeaderName::from_static("conversation_id"))
        .or_insert_with(|| header(&ids.session));
    let kind = turn_kind(headers);
    let metadata = format!(
        "{{\"installation_id\":\"{}\",\"session_id\":\"{}\",\"thread_id\":\"{}\",\"turn_id\":\"{}\",\"window_id\":\"{}\",\"request_kind\":\"{kind}\",\"thread_source\":\"user\",\"sandbox\":\"none\",\"turn_started_at_unix_ms\":{}}}",
        ids.installation, ids.session, ids.session, ids.turn, ids.window, ids.started_ms
    );
    if let Ok(value) = HeaderValue::from_str(&metadata) {
        headers.insert(HeaderName::from_static("x-codex-turn-metadata"), value);
    }
    // Responses Lite 是私有协议开关，只有客户端明确打开的才保留。
    let lite = "x-openai-internal-codex-responses-lite";
    let opened = headers
        .get(lite)
        .is_some_and(|value| value.as_bytes().trim_ascii().eq_ignore_ascii_case(b"true"));
    if !opened && headers.contains_key(lite) {
        headers.remove(lite);
    }
}

fn header(value: &str) -> HeaderValue {
    HeaderValue::from_str(value).unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// 隐私过滤后 `x-codex-turn-metadata` 只剩协议字段 `request_kind`，保留它。
fn turn_kind(headers: &HeaderMap) -> &'static str {
    let raw = headers.get("x-codex-turn-metadata").map(HeaderValue::as_bytes).unwrap_or_default();
    match scan::member(raw, "request_kind") {
        Some(b"\"prewarm\"") => "prewarm",
        Some(b"\"compaction\"") => "compaction",
        Some(b"\"memory\"") => "memory",
        _ => "turn",
    }
}

/// 正文 `client_metadata.originator` 跟头里的一致；没有这个字段就不加。O(正文)。
pub(super) fn codex_body(raw: &[u8], originator: &str) -> Option<Bytes> {
    if memmem::find(raw, b"client_metadata").is_none() {
        return None;
    }
    let metadata = scan::member(raw, "client_metadata")?;
    let updated = scan::rewrite_member(metadata, "originator", |value| {
        let existing: String = serde_json::from_slice(value).ok()?;
        (existing != originator).then(|| serde_json::to_vec(originator).ok()).flatten()
    })
    .ok()??;
    let start = offset(raw, metadata);
    let mut body = Vec::with_capacity(raw.len() + 4);
    body.extend_from_slice(&raw[..start]);
    body.extend_from_slice(&updated);
    body.extend_from_slice(&raw[start + metadata.len()..]);
    Some(body.into())
}
