//! 客户端特征适配：只给网关里的官方登录账号、发往对应官方目标的生成请求补官方客户端特征。
//! 客户端本来就是官方客户端时原样透传；API 密钥账号和第三方渠道不参与。方案和取舍见 docs/plans/191-client-adaptation.md。
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use bytes::Bytes;
use elaina_plugin::{agent, operation};
use hyper::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use memchr::memmem;
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use crate::accounts::oauth;
use crate::forward::privacy::BILLING;
use crate::forward::scan;
use crate::said::Said;
use crate::secrets::{Secrets, hex};
use crate::types::{AccountKind, CompactKind, Protocol, RequestState};

/// 官方 Claude Code 在 system 最前面的固定身份句。
pub(crate) const CLAUDE_CODE_SENTENCE: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
/// 给非官方客户端的工具名加的前缀，回给客户端时去掉。
const TOOL_PREFIX: &str = "proxy_";
const CLAUDE_UA: &str = "claude-cli/2.1.358 (external, cli)";
/// Claude Code 的版本号，和 `CLAUDE_UA` 一致。
const CLAUDE_VERSION: &str = "2.1.358";
/// 计费行 cc_version 后缀指纹的盐值，照真实 CLI 抓包推导的值（出处见 PROTOCOLS.md）。
const FINGERPRINT_SALT: &str = "59cf53e54c78";
/// cch 签名的 xxHash64 种子，照 sub2api 从真实 CLI 请求抄的值（出处见 PROTOCOLS.md）。
const CCH_SEED: u64 = 0x6E52_736A_C806_831E;
/// 计费行里的 cch 占位，长度和真正的值一样，发出去前在最终正文上算出来原地替换。
const CCH_PLACEHOLDER: &[u8] = b"cch=00000;";
/// 照真实 Claude Code 2.1.358 发出的 anthropic-beta 抄，取同一版本最常见的一组（会随模型和开关变化），客户端自带的 beta 合并保留。
const CLAUDE_BETA: &str = "claude-code-20250219,interleaved-thinking-2025-05-14,context-management-2025-06-27,per-turn-control-2026-07-01,mid-conversation-tool-changes-2026-07-01,thinking-token-count-2026-05-13,advanced-tool-use-2025-11-20,effort-2025-11-24,dangerous-tool-use-2026-09-03,afk-mode-2026-01-31";
/// 客户端没带时补上的官方特征头，取值照真实 Claude Code 2.1.358 的请求抄（x64/Windows 是这台机器上的观察值）。
const CLAUDE_HEADERS: [(&str, &str); 11] = [
    ("anthropic-version", "2023-06-01"),
    ("anthropic-dangerous-direct-browser-access", "true"),
    ("x-app", "cli"),
    ("x-stainless-retry-count", "0"),
    ("x-stainless-runtime-version", "v26.12.1"),
    ("x-stainless-package-version", "0.128.0"),
    ("x-stainless-runtime", "node"),
    ("x-stainless-lang", "js"),
    ("x-stainless-arch", "x64"),
    ("x-stainless-os", "Windows"),
    ("x-stainless-timeout", "600"),
];

/// 这次尝试要不要给 Claude 登录账号补 Claude Code 特征。客户端让模型写摘要的压缩也是普通生成，照样补；原厂压缩不补。
/// `summary`：网关把原生压缩改成自己发起的摘要生成，发出去的是普通生成请求，也补。O(1)。
pub fn claude_applies(
    enabled: bool, req: &RequestState, account: AccountKind, target: Protocol, prefix: &str, generates: bool, summary: bool,
) -> bool {
    enabled
        && (summary
            || generates
                && req.operation == operation::GENERATE
                && matches!(req.facts.compact, None | Some(CompactKind::Prompt)))
        && req.agent != agent::CLAUDE_CODE
        && account == AccountKind::Claude
        && target == Protocol::Messages
        && oauth::official(AccountKind::Claude, target).is_some_and(|url| &*url == prefix)
}

/// 补官方特征头：User-Agent 换成 claude-cli，其余只补缺的，Anthropic-Beta 和客户端原有的合并。O(头数)。
pub fn claude_headers(headers: &mut HeaderMap) {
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
pub fn claude_beta_path(path: &mut String) {
    let Some((base, query)) = path.split_once('?') else {
        path.push_str("?beta=true");
        return;
    };
    let mut fixed = format!("{base}?");
    for pair in query.split('&').filter(|p| !p.is_empty() && *p != "beta" && !p.starts_with("beta=")) {
        fixed.push_str(pair);
        fixed.push('&');
    }
    fixed.push_str("beta=true");
    *path = fixed;
}

/// 在原会话种子上按账号派生稳定 UUID。O(会话长度)。
pub fn claude_session_id(secrets: &Secrets, account: u32, session: Option<&[u8]>, carried: Option<&str>) -> String {
    let seed = carried
        .map(str::as_bytes)
        .filter(|seed| !seed.is_empty())
        .or_else(|| session.filter(|seed| !seed.is_empty()))
        .unwrap_or_default();
    let mut input = format!("elainahub:claude:session:{account}:").into_bytes();
    input.extend_from_slice(seed);
    uuid(&secrets.derive(&input))
}

/// 设备号和账号号由本机密钥和账号编号派生，正文和请求头共用会话 UUID。
pub fn claude_user_id(secrets: &Secrets, account: u32, session_id: &str) -> String {
    let device = hex(&secrets.derive(format!("elainahub:claude:device:{account}").as_bytes()));
    let account_uuid = uuid(&secrets.derive(format!("elainahub:claude:account:{account}").as_bytes()));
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
pub fn carried_session(body: &[u8]) -> Option<String> {
    let metadata = scan::member(body, "metadata")?;
    let raw = scan::member(metadata, "user_id")?;
    let text: String = serde_json::from_slice(raw).ok()?;
    if text.trim_start().starts_with('{') {
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        return value.get("session_id")?.as_str().filter(|id| !id.is_empty()).map(str::to_owned);
    }
    text.rsplit_once("session_").map(|(_, id)| id.to_owned()).filter(|id| !id.is_empty())
}

/// 记进请求详情的字段名和无效标记，不带正文内容。
pub type Invalid = &'static str;
/// `metadata` 不是对象，原值整块丢掉重建。
const CLAUDE_METADATA: Invalid = "claude_adaptation.metadata.invalid";
const SYSTEM_SHAPE: &str = "system must be a string, an array of text blocks, or null";
const CODEX_METADATA: Invalid = "codex_adaptation.client_metadata.invalid";

/// 改好的 Claude 正文、响应里要还原的工具名，以及重建时丢掉的字段。
pub struct ClaudeBody {
    pub body: Bytes,
    pub restore: Option<Restore>,
    pub dropped: Option<Invalid>,
}

/// 本地 400 的原因只写位置和要求，不带正文内容。
fn bad_body(detail: impl Into<serde_json::Value>) -> Said {
    Said::new("error.body_invalid").with("detail", detail)
}

fn bad_block(index: usize) -> Said {
    bad_body(format!("system[{index}] must be a text block with string text"))
}

/// system 数组成员：必须是对象，`type` 为 `text`，`text` 是字符串，其它键照留。
#[derive(Deserialize)]
struct SystemText<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    text: Cow<'a, str>,
}

#[derive(Deserialize)]
struct ClaudeRequest<'a> {
    #[serde(borrow, default, deserialize_with = "written")]
    system: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "written")]
    metadata: Option<&'a RawValue>,
    #[serde(borrow)]
    tools: Option<&'a RawValue>,
    #[serde(borrow)]
    messages: Option<&'a RawValue>,
    #[serde(borrow)]
    tool_choice: Option<&'a RawValue>,
}

/// `null` 也算写了这个字段，要原位替换。serde 默认读成 `None`，会再插一个同名键。
fn written<'de, D: Deserializer<'de>>(value: D) -> Result<Option<&'de RawValue>, D::Error> {
    <&RawValue>::deserialize(value).map(Some)
}

type Patch = (usize, usize, Vec<u8>);

/// 给发往官方 Claude 的 Messages 正文补计费行、身份句、按账号的 user_id 和工具名前缀。
/// 不用改是 `None`。正文不是 JSON 对象，或 `system` 不是字符串、文本块数组、`null` 时返回 400 的原因，不发上游。
/// `metadata` 不是对象时丢掉原值，重建成只有 `user_id` 的对象。
pub fn claude_body(raw: &[u8], user_id: &str) -> Result<Option<ClaudeBody>, Said> {
    let Some(open) = raw.iter().position(|b| !b.is_ascii_whitespace()).filter(|&at| raw[at] == b'{') else {
        return Err(bad_body("request body must be a JSON object"));
    };
    let request: ClaudeRequest<'_> = serde_json::from_slice(raw).map_err(|e| {
        bad_body(format!("request body is not valid JSON (line {}, column {})", e.line(), e.column()))
    })?;
    let mut patches: Vec<Patch> = Vec::new();
    let mut head: Vec<Vec<u8>> = Vec::new();
    // 已经有 4 个缓存断点时不再加，Claude 最多收 4 个。
    let tools = request.tools.map_or(&[][..], |v| v.get().as_bytes());
    let messages = request.messages.map_or(&[][..], |v| v.get().as_bytes());
    let system = request.system.map_or(&[][..], |v| v.get().as_bytes());
    fn blocks(message: &[u8]) -> impl Iterator<Item = &[u8]> {
        scan::array_items(scan::member(message, "content").unwrap_or_default())
    }
    let omit_cache = scan::array_items(system).chain(scan::array_items(tools))
        .chain(scan::array_items(messages).flat_map(blocks))
        .filter(|item| scan::member(item, "cache_control").is_some()).take(4).count() == 4;
    let billing = billing_line(messages);
    let block = identity_block(omit_cache);
    match request.system {
        Some(system) => {
            if let Some(new) = system_with_claude(system.get().as_bytes(), &billing, &block)? {
                patches.push(replace(raw, system.get().as_bytes(), new));
            }
        }
        None => head.push([&b"\"system\":"[..], &system_claude(&billing, &block)].concat()),
    }
    let dropped = match request.metadata {
        Some(metadata) => {
            let (new, dropped) = metadata_with_user(metadata.get().as_bytes(), user_id);
            if let Some(new) = new {
                patches.push(replace(raw, metadata.get().as_bytes(), new));
            }
            dropped
        }
        None => {
            let value = serde_json::to_vec(&serde_json::json!({ "user_id": user_id })).expect("JSON 值总能序列化");
            head.push([&b"\"metadata\":"[..], &value].concat());
            None
        }
    };
    // 先保留原生名字（含历史里已不再声明的调用），不能把 Read 映到已存在的 proxy_Read。
    let calls = || scan::array_items(messages).flat_map(blocks).filter(|block| is_call(block));
    let mut reserved: HashSet<String> = scan::array_items(tools).chain(calls())
        .filter_map(name_of).collect();
    let mut forward = HashMap::new();
    let mut reverse = HashMap::new();
    let mut suffix = 0usize;
    for tool in scan::array_items(tools) {
        if scan::member(tool, "type").is_some_and(|kind| kind != br#""custom""#) {
            continue;
        }
        let Some(name) = name_of(tool) else { continue };
        if name.starts_with(TOOL_PREFIX) || forward.contains_key(&name) {
            continue;
        }
        let mut alias = format!("{TOOL_PREFIX}{name}");
        while alias.len() > 128 || !reserved.insert(alias.clone()) {
            suffix += 1;
            alias = format!("{TOOL_PREFIX}{suffix}");
        }
        reverse.insert(alias.clone(), name.clone());
        forward.insert(name, alias);
    }
    if !forward.is_empty() {
        for item in scan::array_items(tools).chain(calls()).chain(request.tool_choice.map(|v| v.get().as_bytes())) {
            if let Some(patch) = rename(raw, item, &forward) {
                patches.push(patch);
            }
        }
    }
    if !head.is_empty() {
        let next = raw[open + 1..].iter().position(|b| !b.is_ascii_whitespace()).map_or(raw.len(), |at| open + 1 + at);
        let mut insert = head.join(&b","[..]);
        if raw.get(next) != Some(&b'}') {
            insert.push(b',');
        }
        patches.push((open + 1, open + 1, insert));
    }
    if patches.is_empty() {
        return Ok(None);
    }
    let restore = (!reverse.is_empty()).then_some(Restore { tools: reverse, ..Default::default() });
    apply(raw, patches)
        .map(|body| Some(ClaudeBody { body: body.into(), restore, dropped }))
        .map_err(|()| bad_body("request body has overlapping fields"))
}

fn apply(raw: &[u8], mut patches: Vec<Patch>) -> Result<Vec<u8>, ()> {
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
    Ok(body)
}

fn replace(raw: &[u8], value: &[u8], new: Vec<u8>) -> Patch {
    let start = offset(raw, value);
    (start, start + value.len(), new)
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

/// 计费行：版本后面带按首条用户消息算出的 3 位指纹，来源固定 cli，cch 先放占位。
fn billing_line(messages: &[u8]) -> String {
    let print = fingerprint(messages, CLAUDE_VERSION);
    let placeholder = std::str::from_utf8(CCH_PLACEHOLDER).expect("cch 占位是 ASCII");
    format!("{BILLING} cc_version={CLAUDE_VERSION}.{print}; cc_entrypoint=cli; {placeholder}")
}

/// 真实 CLI 的 cc_version 指纹：首条用户消息按 UTF-16 码元取零基下标 4、7、20（不够补 '0'），
/// 和盐值、版本号一起做 SHA-256，取十六进制前 3 位。时间 O(首条用户消息开头长度)。
fn fingerprint(messages: &[u8], version: &str) -> String {
    let mut units: Vec<u16> = Vec::with_capacity(21);
    for ch in first_user_text(messages).chars() {
        let mut pair = [0u16; 2];
        units.extend_from_slice(ch.encode_utf16(&mut pair));
        if units.len() > 20 {
            break;
        }
    }
    let sample: Vec<u16> = [4usize, 7, 20]
        .into_iter()
        .map(|at| units.get(at).copied().unwrap_or(u16::from(b'0')))
        .collect();
    // 抽出来的码元可能拼不成代理对，和 JavaScript 转 UTF-8 一样换成 U+FFFD。
    let sample = String::from_utf16_lossy(&sample);
    let hash = crate::sha256(&format!("{FINGERPRINT_SALT}{sample}{version}"));
    hex(&hash)[..3].to_owned()
}

/// 第一条 user 消息的首段文字。`content` 是字符串或块数组都认，和真实 CLI 只看第一条。
fn first_user_text(messages: &[u8]) -> String {
    for message in scan::array_items(messages) {
        if !scan::member(message, "role").is_some_and(|role| scan::json_string_eq(role, "user")) {
            continue;
        }
        let text: Option<String> = scan::member(message, "content").and_then(|content| match content.first()? {
            b'"' => serde_json::from_slice(content).ok(),
            b'[' => scan::array_items(content).find_map(|block| -> Option<String> {
                let kind = scan::member(block, "type")?;
                if !scan::json_string_eq(kind, "text") {
                    return None;
                }
                serde_json::from_slice(scan::member(block, "text")?).ok()
            }),
            _ => None,
        });
        return text.unwrap_or_default();
    }
    String::new()
}

/// 没有 system 时补的数组：计费行在前，身份句在后。
fn system_claude(billing: &str, identity: &[u8]) -> Vec<u8> {
    let mut out = vec![b'['];
    out.extend_from_slice(&billing_block(billing));
    out.push(b',');
    out.extend_from_slice(identity);
    out.push(b']');
    out
}

fn billing_block(billing: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "type": "text", "text": billing })).unwrap_or_default()
}

/// 计费行文本是不是以计费标记开头。
fn is_billing(text: &str) -> bool {
    let head = text.trim_start();
    head.get(..BILLING.len()).is_some_and(|start| start.eq_ignore_ascii_case(BILLING))
}

/// 开头是计费行时，返回去掉这一行和换行后余下的文字。
fn split_billing(text: &str) -> Option<&str> {
    if !is_billing(text) {
        return None;
    }
    Some(text.trim_start().split_once('\n').map_or("", |(_, rest)| rest))
}

/// 给 system 补计费行和身份句：计费行在最前，已经有的改写版本、来源和 cch 占位；身份句紧跟其后，已有就不重复加。
fn system_with_claude(system: &[u8], billing: &str, identity: &[u8]) -> Result<Option<Vec<u8>>, Said> {
    match system.first() {
        Some(b'"') => {
            let text: String = serde_json::from_slice(system).map_err(|_| bad_body(SYSTEM_SHAPE))?;
            let rest = split_billing(&text).unwrap_or(text.as_str());
            let has_identity = rest.trim_start().starts_with(CLAUDE_CODE_SENTENCE);
            let mut out = vec![b'['];
            out.extend_from_slice(&billing_block(billing));
            if !has_identity {
                out.push(b',');
                out.extend_from_slice(identity);
            }
            if !rest.is_empty() {
                out.push(b',');
                out.extend_from_slice(br#"{"type":"text","text":"#);
                out.extend_from_slice(&serde_json::to_vec(rest).expect("JSON 字符串总能序列化"));
                out.push(b'}');
            }
            out.push(b']');
            Ok(Some(out))
        }
        Some(b'[') => {
            let blocks = scan::items(system);
            let mut billing_at = None;
            let mut identity_at = None;
            for (index, block) in blocks.iter().enumerate() {
                let text = match serde_json::from_slice::<SystemText<'_>>(block) {
                    Ok(SystemText { kind, text }) if block.first() == Some(&b'{') && kind == "text" => text,
                    _ => return Err(bad_block(index)),
                };
                if billing_at.is_none() && is_billing(&text) {
                    billing_at = Some(index);
                } else if identity_at.is_none() && text.trim_start().starts_with(CLAUDE_CODE_SENTENCE) {
                    identity_at = Some(index);
                }
            }
            let mut changed = false;
            let mut out: Vec<Vec<u8>> = Vec::with_capacity(blocks.len() + 2);
            if billing_at.is_none() {
                changed = true;
                out.push(billing_block(billing));
                if identity_at.is_none() {
                    out.push(identity.to_vec());
                }
            }
            for (index, block) in blocks.iter().enumerate() {
                if billing_at == Some(index) {
                    let text: String = scan::member(block, "text").and_then(|raw| serde_json::from_slice(raw).ok())
                        .ok_or_else(|| bad_block(index))?;
                    let rest = split_billing(&text).unwrap_or("");
                    let line = if rest.is_empty() { billing.to_owned() } else { format!("{billing}\n{rest}") };
                    let patched = replace_text(block, &line).ok_or_else(|| bad_block(index))?;
                    changed |= patched.as_slice() != *block;
                    out.push(patched);
                    if identity_at.is_none() {
                        changed = true;
                        out.push(identity.to_vec());
                    }
                    continue;
                }
                out.push(block.to_vec());
            }
            if !changed {
                return Ok(None);
            }
            let mut array = vec![b'['];
            for (at, block) in out.iter().enumerate() {
                if at != 0 {
                    array.push(b',');
                }
                array.extend_from_slice(block);
            }
            array.push(b']');
            Ok(Some(array))
        }
        Some(b'n') => Ok(Some(system_claude(billing, identity))),
        _ => Err(bad_body(SYSTEM_SHAPE)),
    }
}

/// 只换文本块里的 text，其它字段和写法不动。键名写成 `\u` 转义也按解码后的名字认。
fn replace_text(block: &[u8], text: &str) -> Option<Vec<u8>> {
    let value = scan::member(block, "text")?;
    let at = offset(block, value);
    let new = serde_json::to_vec(text).ok()?;
    let mut out = Vec::with_capacity(block.len() - value.len() + new.len());
    out.extend_from_slice(&block[..at]);
    out.extend_from_slice(&new);
    out.extend_from_slice(&block[at + value.len()..]);
    Some(out)
}

/// 官方 Claude 计费行封签：把正文里计费行的 `cch=00000` 占位换成按最终正文算出的 5 位小写十六进制。
/// 没有占位就返回 `None`，不改正文。时间 O(正文)，只在有占位时复制一次。
pub fn claude_billing(body: &[u8]) -> Option<Bytes> {
    let mut at: Vec<Range<usize>> = Vec::new();
    for value in billing_values(body) {
        let base = offset(body, value);
        let mut from = 0;
        while let Some(found) = memmem::find(&value[from..], CCH_PLACEHOLDER) {
            let start = from + found;
            let before = value.get(start.wrapping_sub(1)).copied();
            let boundary = start == 0 || !before.is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
            if boundary {
                at.push(base + start + 4..base + start + 9);
            }
            from = start + CCH_PLACEHOLDER.len();
        }
    }
    if at.is_empty() {
        return None;
    }
    let cch = format!("{:05x}", super::zstd::xxh64(body, CCH_SEED) & 0xF_FFFF);
    let mut out = body.to_vec();
    for range in at {
        out[range].copy_from_slice(cch.as_bytes());
    }
    Some(out.into())
}

/// system 里的计费行文本值（带引号的 JSON 字符串原文）。
fn billing_values(body: &[u8]) -> Vec<&[u8]> {
    let mut found = Vec::new();
    let Some(system) = scan::member(body, "system") else { return found };
    match system.first() {
        Some(b'"') if billing_value(system) => found.push(system),
        Some(b'[') => {
            for block in scan::array_items(system) {
                if scan::member(block, "type").is_none_or(|kind| !scan::json_string_eq(kind, "text")) {
                    continue;
                }
                if let Some(text) = scan::member(block, "text").filter(|text| billing_value(text)) {
                    found.push(text);
                }
            }
        }
        _ => {}
    }
    found
}

/// 字符串值开头是不是计费行。转义过的正文认不出来，就不封签。
fn billing_value(value: &[u8]) -> bool {
    let Some(content) = value.strip_prefix(b"\"").and_then(|text| text.strip_suffix(b"\"")) else { return false };
    let start = content.len() - content.trim_ascii_start().len();
    content[start..].get(..BILLING.len()).is_some_and(|head| head.eq_ignore_ascii_case(BILLING.as_bytes()))
}

/// 写入按账号的 user_id，其它键照留。不是对象就丢掉原值重建，并返回丢掉的标记，原值不搬到别处。
fn metadata_with_user(metadata: &[u8], user_id: &str) -> (Option<Vec<u8>>, Option<Invalid>) {
    let (mut map, dropped) = match serde_json::from_slice::<Option<serde_json::Map<String, serde_json::Value>>>(metadata) {
        Ok(map) => (map.unwrap_or_default(), None),
        Err(_) => (serde_json::Map::new(), Some(CLAUDE_METADATA)),
    };
    let value = serde_json::Value::from(user_id);
    if dropped.is_none() && map.get("user_id") == Some(&value) {
        return (None, None);
    }
    map.insert("user_id".into(), value);
    (Some(serde_json::to_vec(&serde_json::Value::Object(map)).expect("JSON 值总能序列化")), dropped)
}

fn is_call(block: &[u8]) -> bool {
    scan::member(block, "type") == Some(&br#""tool_use""#[..])
}

fn name_of(item: &[u8]) -> Option<String> {
    serde_json::from_slice(scan::member(item, "name")?).ok()
}

fn rename(raw: &[u8], item: &[u8], names: &HashMap<String, String>) -> Option<Patch> {
    let field = scan::member(item, "name")?;
    let name: String = serde_json::from_slice(field).ok()?;
    Some(replace(raw, field, serde_json::to_vec(names.get(&name)?).ok()?))
}

/// 始终在上游 Messages 形态还原，早于 namespace 和自定义工具的识别。
#[derive(Default)]
pub struct Restore {
    tools: HashMap<String, String>,
    paths: HashMap<String, String>,
}

impl Restore {
    pub fn path(&mut self, alias: String, original: String) {
        if alias.strip_prefix("/workspace/").is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            && self.paths.len() < 1024 && original.len() <= 4096 {
            self.paths.insert(alias, original);
        }
    }

    // 只改协议中的文本和路径，不触碰引用编号、工具名和 JSON 键。
    fn path_edits(&self, raw: &[u8], patches: &mut Vec<Patch>) -> Option<()> {
        let mut at = 0;
        let mut size = raw.len();
        while let Some(offset) = memchr::memchr(b'"', &raw[at..]) {
            let start = at + offset;
            at = scan::string_end(raw, start)? + 1;
            let name = &raw[start..at];
            if !matches!(name, b"\"text\"" | b"\"delta\"" | b"\"path\"" | b"\"output_text\"") { continue; }
            let Some(value) = raw[at..].trim_ascii_start().strip_prefix(b":") else { continue };
            let value = value.trim_ascii_start();
            if value.first() != Some(&b'"') { continue; }
            let token = &value[..=scan::string_end(value, 0)?];
            at = token.as_ptr() as usize - raw.as_ptr() as usize + token.len();
            let text: String = serde_json::from_slice(token).ok()?;
            let mut end = 0;
            let mut result = String::new();
            for (i, _) in text.match_indices("/workspace/") {
                let Some(alias) = text.get(i..i+43) else { continue };
                let Some(path) = self.paths.get(alias) else { continue };
                if i < end { continue; }
                size = size.checked_add(path.len())?;
                if size > 16 << 20 { return None; }
                result.push_str(&text[end..i]);
                result.push_str(path);
                end = i + alias.len();
            }
            if end != 0 {
                result.push_str(&text[end..]);
                patches.push(replace(raw, token, serde_json::to_vec(&result).ok()?));
            }
        }
        Some(())
    }

    pub fn json(&self, raw: &[u8]) -> Option<Vec<u8>> {
        let input = raw.trim_ascii_start();
        let blocks = scan::array_items(scan::member(input, "content").unwrap_or_default())
            .chain(scan::member(input, "content_block"));
        let mut patches: Vec<_> = blocks.filter(|block| is_call(block))
            .filter_map(|block| rename(raw, block, &self.tools)).collect();
        if !self.paths.is_empty() { self.path_edits(raw, &mut patches)?; }
        if patches.is_empty() { None } else { apply(raw, patches).ok() }
    }

    /// 直通 SSE：调用方已按事件边界合并分片。只改 data 里的协议字段，保留事件头和注释。
    pub fn events(&self, raw: &[u8]) -> Option<Vec<u8>> {
        let mut patches = Vec::new();
        let mut lines = Vec::new();
        for line in raw.split_inclusive(|&b| b == b'\n') {
            if let Some(data) = super::tap::without_bom(line).strip_prefix(b"data:") {
                lines.push(data.trim_ascii_end());
            } else if line.trim_ascii().is_empty() && !lines.is_empty() {
                let data = lines.join(&b"\n"[..]);
                if let Some(new) = self.json(&data) {
                    // JSON 字符串不能跨行，替换不会改变 data 的行数。
                    for (old, changed) in lines.iter().zip(new.split(|&b| b == b'\n')) {
                        if *old != changed {
                            patches.push(replace(raw, old, changed.to_vec()));
                        }
                    }
                }
                lines.clear();
            }
        }
        if patches.is_empty() { None } else { apply(raw, patches).ok() }
    }
}

/// 官方 Codex 客户端的版本、User-Agent 和来源名，照网关记录的真实 Codex 0.180.0 请求抄。
const CODEX_UA: &str = "codex_exec/0.180.0 (Windows 10.0.26200; x86_64) vscode/1.151.1 (codex_exec; 0.180.0)";
pub const CODEX_ORIGINATOR: &str = "codex_exec";
const CODEX_BETA_FEATURES: &str = "network_proxy,prevent_idle_sleep,remote_compaction_v2";
const CODEX_WINDOW_SUFFIX: &str = ":0";
// codex-proxy-rs 3.71.0 Desktop WebView 头和桌面发行版本。
pub(super) const CODEX_DESKTOP_HEADERS: [(&str, &str); 4] = [
    ("x-openai-web-frontend", "codex_webview"),
    ("x-openai-codex-window-type", "electron"),
    ("x-openai-codex-desktop-version", "26.1218.51550"),
    ("x-openai-codex-desktop-build-flavor", "prod"),
];
pub(super) const CODEX_DESKTOP_DEVICE: &str = "oai-did";

/// 这次尝试要不要给 Codex 登录账号补官方 Codex 客户端特征。O(1)。
pub fn codex_applies(
    enabled: bool, req: &RequestState, account: AccountKind, target: Protocol, prefix: &str, generates: bool,
) -> bool {
    enabled
        && (req.operation == operation::ALPHA_SEARCH
            || generates
                && req.operation == operation::GENERATE
                && req.facts.compact.is_none()
                && target == Protocol::Responses)
        && req.agent != agent::CODEX
        && account == AccountKind::Codex
        && oauth::official(AccountKind::Codex, Protocol::Responses).is_some_and(|url| &*url == prefix)
}

/// 按账号派生的 Codex 关联标识。全部由本机密钥和账号编号派生，不取自客户端被删除的元数据。
pub struct CodexIds {
    pub session: String,
    pub window: String,
    pub installation: String,
    pub turn: String,
    pub request: String,
    pub started_ms: i64,
}

pub fn codex_installation(secrets: &Secrets, account: u32) -> String {
    uuid(&secrets.derive(format!("elainahub:codex:installation:{account}").as_bytes()))
}

/// `seed` 是客户端声明的会话标识（不含被隐私规则删除的头）；没有就用客户端密钥编号。
/// 同一个账号、同一个会话得到同一组值，换账号就变。O(会话长度)。
pub fn codex_ids(secrets: &Secrets, account: u32, client: &str, seed: Option<&[u8]>, request: u64) -> CodexIds {
    let installation = codex_installation(secrets, account);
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
pub fn codex_headers(headers: &mut HeaderMap, ids: &CodexIds) {
    headers.insert(USER_AGENT, HeaderValue::from_static(CODEX_UA));
    headers.insert(HeaderName::from_static("originator"), HeaderValue::from_static(CODEX_ORIGINATOR));
    headers.insert(HeaderName::from_static("session-id"), header(&ids.session));
    headers.insert(HeaderName::from_static("thread-id"), header(&ids.session));
    headers.insert(HeaderName::from_static("x-codex-window-id"), header(&ids.window));
    headers.insert(HeaderName::from_static("x-client-request-id"), header(&ids.request));
    headers
        .entry(HeaderName::from_static("x-codex-beta-features"))
        .or_insert(HeaderValue::from_static(CODEX_BETA_FEATURES));
    for (name, value) in CODEX_DESKTOP_HEADERS {
        headers.entry(name).or_insert(HeaderValue::from_static(value));
    }
    headers.entry(CODEX_DESKTOP_DEVICE).or_insert_with(|| header(&ids.installation));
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

/// 正文 `client_metadata.originator` 跟头里的一致；没有这个字段就不加，不用改是 `None`。O(正文)。
pub fn codex_body(raw: &[u8], originator: &str) -> Result<Option<Bytes>, Invalid> {
    if memmem::find(raw, b"client_metadata").is_none() {
        return Ok(None);
    }
    let Some(metadata) = scan::member(raw, "client_metadata") else { return Ok(None) };
    if metadata.first() != Some(&b'{') {
        return Err(CODEX_METADATA);
    }
    let Some(existing) = scan::member(metadata, "originator") else { return Ok(None) };
    let existing: String = serde_json::from_slice(existing).map_err(|_| CODEX_METADATA)?;
    if existing == originator {
        return Ok(None);
    }
    let updated = scan::rewrite_member(metadata, "originator", |_| serde_json::to_vec(originator).ok());
    let Some(updated) = updated.map_err(|()| CODEX_METADATA)? else { return Ok(None) };
    let start = offset(raw, metadata);
    let mut body = Vec::with_capacity(raw.len() + 4);
    body.extend_from_slice(&raw[..start]);
    body.extend_from_slice(&updated);
    body.extend_from_slice(&raw[start + metadata.len()..]);
    Ok(Some(body.into()))
}

/// Codex 多代理 v2 的 `agent_message`：`encrypted_content` 片段不是官方密文时是第三方上游返回的明文，
/// 原样发出模型读不到，改成 `input_text`（同 CLIProxyAPI）；官方密文不动。没有要改的是 `None`。O(正文)。
pub fn codex_agent_plaintext(raw: &[u8]) -> Option<Bytes> {
    if memmem::find(raw, b"agent_message").is_none() && memmem::find(raw, b"\\u").is_none() {
        return None;
    }
    let mut edited = None;
    change_field(raw, &mut edited, "input", |input| edit_array(input, |item| {
        if !kind(item, "agent_message") {
            return None;
        }
        let mut edited = None;
        change_field(item, &mut edited, "content", |parts| edit_array(parts, |part| {
            let value = scan::member(part, "encrypted_content").filter(|_| kind(part, "encrypted_content"))?;
            let text: String = serde_json::from_slice(value).ok()?;
            (!agent::sealed(&text)).then(|| [&br#"{"type":"input_text","text":"#[..], value, b"}"].concat())
        }));
        edited
    }));
    edited.map(Bytes::from)
}

const CACHE_BREAKPOINT: &str = "prompt_cache_breakpoint";
const RESPONSE_STATE: [&str; 3] = ["previous_response_id", "response_id", "conversation"];

#[derive(Default)]
pub struct CodexRequest {
    pub normalize: bool,
    pub reset_account: bool,
    pub low_for_none: bool,
    pub translated: bool,
}

impl CodexRequest {
    pub fn active(&self) -> bool {
        self.normalize || self.reset_account || self.translated
    }

    /// 按次投影最终 Responses 正文，保留未改字段的 JSON 原值。
    pub fn project(&self, raw: &[u8], lite: bool) -> Result<Option<Bytes>, crate::said::Said> {
        let escaped = memmem::find(raw, b"\\u").is_some();
        let has = |field: &str| escaped || memmem::find(raw, field.as_bytes()).is_some();
        let reset = self.reset_account && (has("encrypted_content") || RESPONSE_STATE.into_iter().any(has));
        let normalize = self.normalize && (has("system") || has("web_search") || has("item_")
            || has(CACHE_BREAKPOINT) || self.low_for_none && has("none"));
        let default_tier = self.translated && scan::member(raw, "service_tier")
            .is_some_and(|v| ["auto", "default"].iter().any(|word| scan::json_string_eq(v, word)));
        if !reset && !normalize && !default_tier {
            return Ok(None);
        }
        super::privacy::read_body(raw, "Responses")?;
        let mut edited = None;
        if default_tier {
            drop_fields(raw, &mut edited, &["service_tier"]);
        }
        if reset {
            drop_fields(raw, &mut edited, &RESPONSE_STATE);
        }
        if normalize {
            if self.low_for_none { normalize_effort(raw, &mut edited); }
            drop_fields(raw, &mut edited, &[CACHE_BREAKPOINT]);
            change_field(raw, &mut edited, "tools", |tools| edit_array(tools, normalize_search_tool));
            change_field(raw, &mut edited, "tool_choice", normalize_search_tool);
        }
        change_field(raw, &mut edited, "input", |input| {
            let stripped = reset.then(|| scan::without_encrypted_input(input)).flatten();
            let normalized = normalize.then(|| {
                let input = stripped.as_deref().unwrap_or(input);
                let references: HashSet<String> = scan::array_items(input).filter(|item| {
                    kind(item, "item_reference") || scan::member(item, "type").is_none_or(|v| v == b"null")
                        && scan::member(item, "content").is_none() && scan::member(item, "role").is_none()
                }).filter_map(|item| serde_json::from_slice(scan::member(item, "id")?).ok()).collect();
                edit_array(input, |item| normalize_codex_item(item, &references, self.low_for_none))
            }).flatten();
            normalized.or(stripped)
        });
        if normalize && has("web_search_call") && scan::member(raw, "previous_response_id").is_none_or(|v| v == b"null") {
            supplement_search(raw, &mut edited, lite);
        }
        Ok(edited.map(Bytes::from))
    }
}

fn drop_fields(raw: &[u8], edited: &mut Option<Vec<u8>>, keys: &[&str]) {
    for key in keys {
        let current = edited.as_deref().unwrap_or(raw);
        if scan::member(current, key).is_some()
            && let Ok(Some(next)) = scan::rewrite_member(current, key, |_| None)
        {
            *edited = Some(next);
        }
    }
}

fn change_field(
    raw: &[u8], edited: &mut Option<Vec<u8>>, key: &str, project: impl FnOnce(&[u8]) -> Option<Vec<u8>>,
) {
    let current = edited.as_deref().unwrap_or(raw);
    if let Some(next) = scan::member(current, key).and_then(project)
        && let Ok(Some(next)) = scan::rewrite_member(current, key, |_| Some(next))
    {
        *edited = Some(next);
    }
}

/// 只在有成员变化时复制数组，其他项及分隔符保持原样。
fn edit_array(raw: &[u8], mut project: impl FnMut(&[u8]) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let mut edited = None;
    let mut from = 0;
    for item in scan::array_items(raw) {
        if let Some(next) = project(item) {
            let start = offset(raw, item);
            let body = edited.get_or_insert_with(|| Vec::with_capacity(raw.len()));
            body.extend_from_slice(&raw[from..start]);
            body.extend_from_slice(&next);
            from = start + item.len();
        }
    }
    edited.map(|mut body| {
        body.extend_from_slice(&raw[from..]);
        body
    })
}

fn kind(item: &[u8], name: &str) -> bool {
    scan::member(item, "type").is_some_and(|v| scan::json_string_eq(v, name))
}

fn normalize_effort(item: &[u8], edited: &mut Option<Vec<u8>>) {
    change_field(item, edited, "reasoning", |reasoning| {
        let mut next = None;
        change_field(reasoning, &mut next, "effort", |v| scan::json_string_eq(v, "none").then(|| br#""low""#.to_vec()));
        next
    });
}

fn inline_text(item: &[u8]) -> bool {
    scan::member(item, "role").is_some_and(|role| ["user", "assistant", "developer", "system"].iter()
        .any(|name| scan::json_string_eq(role, name)))
        && scan::member(item, "encrypted_content").is_none()
        && scan::member(item, "content").is_some_and(|content| {
            if content.starts_with(b"\"") { return content != br#""""#; }
            let mut parts = scan::array_items(content).peekable();
            parts.peek().is_some() && parts.all(|p| (kind(p, "input_text") || kind(p, "output_text"))
                && scan::member(p, "text").is_some_and(|v| v.starts_with(b"\"")))
        })
}

fn normalize_codex_item(item: &[u8], references: &HashSet<String>, low_for_none: bool) -> Option<Vec<u8>> {
    let mut edited = normalize_search_tool(item);
    if low_for_none && kind(item, "configuration_update") { normalize_effort(item, &mut edited); }
    if kind(item, "message") && let Some(id) = scan::member(item, "id")
        .and_then(|v| serde_json::from_slice::<String>(v).ok())
        && id.starts_with("item_") && !references.contains(&id) && inline_text(item)
    {
        drop_fields(item, &mut edited, &["id"]);
    }
    change_field(item, &mut edited, "role", |role| {
        scan::json_string_eq(role, "system").then(|| br#""developer""#.to_vec())
    });
    drop_fields(item, &mut edited, &[CACHE_BREAKPOINT]);
    for key in ["content", "output"] {
        change_field(item, &mut edited, key, |parts| edit_array(parts, |part| {
            let mut edited = None;
            drop_fields(part, &mut edited, &[CACHE_BREAKPOINT]);
            edited
        }));
    }
    edited
}

/// 仅补全回放搜索历史所需的声明。工具参数和其他历史项保留原始 JSON。
fn supplement_search(raw: &[u8], edited: &mut Option<Vec<u8>>, lite: bool) {
    const SEARCH: &[u8] = br#"{"type":"web_search","external_web_access":false}"#;
    const ADDITIONAL: &[u8] = br#"{"type":"additional_tools","role":"developer","tools":[{"type":"web_search","external_web_access":false}]}"#;
    let current = edited.as_deref().unwrap_or(raw);
    let Some(input) = scan::member(current, "input") else { return };
    if !scan::array_items(input).any(|item| kind(item, "web_search_call")) { return; }
    let tools = match scan::member(current, "tools") {
        None | Some(b"null") => &b"[]"[..],
        Some(v) if v.starts_with(b"[") => v,
        _ => return,
    };
    fn declared(tools: &[u8]) -> bool {
        scan::array_items(tools).any(|t| kind(t, "web_search") || kind(t, "namespace")
            && scan::member(t, "tools").is_some_and(declared))
    }
    if declared(tools) { return; }
    let mut empty = scan::array_items(tools).next().is_none();
    for item in scan::array_items(input).filter(|i| kind(i, "additional_tools") || kind(i, "tool_search_output")) {
        let Some(list) = scan::member(item, "tools").filter(|v| v.starts_with(b"[")) else { return };
        if declared(list) { return; }
        empty &= scan::array_items(list).next().is_none();
    }
    if empty && scan::member(current, "tool_choice").is_some_and(|c| {
        !scan::json_string_eq(c, "none") && !scan::json_string_eq(c, "auto")
    }) { return; }
    let (key, mut items, extra) = if lite {
        ("input", scan::items(input), ADDITIONAL)
    } else {
        ("tools", scan::items(tools), SEARCH)
    };
    let at = items.len() - usize::from(lite && items.last().is_some_and(|i| kind(i, "compaction_trigger")));
    items.insert(at, extra);
    let list = [&b"["[..], &items.join(&b","[..]), b"]"].concat();
    set_search_field(raw, edited, key, list);
    if empty { set_search_field(raw, edited, "tool_choice", br#""none""#.to_vec()); }
}

fn set_search_field(raw: &[u8], edited: &mut Option<Vec<u8>>, key: &str, value: Vec<u8>) {
    let current = edited.as_deref().unwrap_or(raw);
    if scan::member(current, key).is_some() {
        change_field(raw, edited, key, |_| Some(value));
    } else {
        // 调用处已确认顶层有 input，可以直接在右括号前追加一个成员。
        let object = current.trim_ascii_end();
        *edited = Some([&object[..object.len() - 1], b",\"", key.as_bytes(), b"\":", &value, b"}"].concat());
    }
}

fn normalize_search_tool(tool: &[u8]) -> Option<Vec<u8>> {
    let kind = scan::member(tool, "type")?;
    let is = |name| scan::json_string_eq(kind, name);
    let mut edited = None;
    if is("web_search_preview") || is("web_search_preview_2025_03_11") {
        change_field(tool, &mut edited, "type", |_| Some(br#""web_search""#.to_vec()));
    } else if ["allowed_tools", "additional_tools", "tool_search_output", "namespace"].into_iter().any(is) {
        change_field(tool, &mut edited, "tools", |tools| edit_array(tools, normalize_search_tool));
    }
    edited
}
