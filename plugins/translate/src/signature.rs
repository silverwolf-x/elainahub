//! 签名标记。推理签名只有出具它的厂商认，所以写给客户端时加上来源，读回来时只还给本厂。
//!
//! 写成 `elaina:厂商:签名`。Claude 的签名覆盖原文，写给 Responses 客户端时把原文一起封装：
//! `elaina:厂商:["原文","签名"]`，整段是密文时只有一项。上游没给签名时，写给 Claude 客户端的
//! 思考块按设置补一个 `elaina:forged:` 假签名（由流种子算出，不给真实厂商），读回来当没签名。
//! 标记的做法来自 pansy `proto/mod.rs:134-201`（MIT，提交 2c32011），封装的做法来自
//! Switchyard `switchyard-translation/src/codecs/responses/mod.rs:85-103`（Apache-2.0，提交 718e0ef）。
use std::collections::HashMap;
use std::ops::Range;

use elaina_plugin::{mark, protocol};

use crate::carry;
use crate::gemini::NO_SIGNATURE;
use crate::ir::{Losses, Part, Request, Seal, Text, Thinking};
use crate::json::{self, Kind, Node};
use crate::search;

/// 伪造思考签名的厂商标记。值放在后面，读回来当没签名处理。
pub const FORGED: &str = "forged";

/// 上游没给签名时写给 Claude 客户端的伪造签名：48 个 Base64 字符，和 AxonHub 随机
/// `base64(uuid)` 的签名一样只求格式像签名。值由流种子和序号算出来，不用随机数；
/// 客户端只看非空，带不带这个值发的都不是真实厂商的签名。
pub fn forged(seed: u64, index: u64) -> String {
    let mut state = seed ^ index.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut bytes = [0u8; 36];
    for chunk in bytes.chunks_mut(8) {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        chunk.copy_from_slice(&z.to_le_bytes()[..chunk.len()]);
    }
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(48);
    for group in bytes.chunks_exact(3) {
        let bits = u32::from(group[0]) << 16 | u32::from(group[1]) << 8 | u32::from(group[2]);
        out.push(ALPHABET[(bits >> 18 & 63) as usize] as char);
        out.push(ALPHABET[(bits >> 12 & 63) as usize] as char);
        out.push(ALPHABET[(bits >> 6 & 63) as usize] as char);
        out.push(ALPHABET[(bits & 63) as usize] as char);
    }
    out
}

/// 签名值是不是我们的“没签名”标记：`elaina:carry:` 或伪造签名 `elaina:forged:...`。
fn unsigned(sealed: &str) -> bool {
    sealed.strip_prefix(mark::SEAL).is_some_and(|rest| rest == "carry:" || rest.starts_with("forged:"))
}

/// 签名缺省、空的，或者是我们自己标的无签名。
fn unsigned_seal(seal: Option<&str>) -> bool {
    seal.is_none_or(|seal| seal.is_empty() || unsigned(seal))
}

/// 没有说明是哪家时，按协议认。
pub fn vendor_of(protocol: u8) -> &'static str {
    match protocol {
        protocol::MESSAGES => "anthropic",
        protocol::RESPONSES => "openai",
        protocol::GEMINI => "gemini",
        _ => "chat",
    }
}

/// 跨协议的签名按来源和目标类型拆开。调用按本轮编号绑定，正文标记只认紧跟的同类块。
/// 时间和空间 O(签名和编号总长 + 块数)。
pub fn bind(request: &mut Request<'_>, losses: &mut Losses) {
    for message in &mut request.messages {
        let mut seals = HashMap::new();
        let mut pending: Option<(bool, Seal<'_>)> = None;
        message.parts.retain_mut(|part| {
            if let Some((image, seal)) = pending.take() {
                match part {
                    Part::Text(block) | Part::Hosted(block, _) if !image => block.seal = Some(seal),
                    Part::Media(media) if image => media.seal = Some(seal),
                    _ => losses.add("thoughtSignature"),
                }
            }
            let Part::Thinking(Thinking { seal: Some(s), .. }) = part else { return true };
            if let Some((kind @ ("text" | "image"), vendor)) = s.vendor.split_once('@') {
                pending = Some((kind == "image", Seal {
                    vendor: vendor.to_owned().into(), value: std::mem::take(&mut s.value), redacted: false,
                }));
                return false;
            }
            let Some(vendor) = s.vendor.strip_prefix("call@") else { return true };
            let pair = s.value.split_once(':').and_then(|(len, rest)| rest.split_at_checked(len.parse().ok()?));
            if let Some((id, value)) = pair.filter(|(id, value)| !id.is_empty() && !value.is_empty()) {
                seals.insert(id.to_owned(), Seal {
                    vendor: vendor.to_owned().into(), value: value.to_owned().into(), redacted: false,
                });
            } else {
                losses.add("tool_calls[].thought_signature");
            }
            false
        });
        if pending.is_some() {
            losses.add("thoughtSignature");
        }
        if seals.is_empty() {
            continue;
        }
        for part in &mut message.parts {
            if let Part::Call(call) = part && call.seal.is_none() {
                call.seal = seals.remove(call.id.as_ref());
            }
        }
        if !seals.is_empty() {
            losses.add("tool_calls[].thought_signature");
        }
    }
}

/// 写给客户端的签名。Chat 客户端没有放它的地方；Gemini 客户端不给，关掉本插件后没人能去掉标记。
pub fn for_client(client: u8, upstream: u8, vendor: &str, text: &str, value: &str, redacted: bool) -> Option<String> {
    if !matches!(client, protocol::MESSAGES | protocol::RESPONSES) {
        return None;
    }
    let mut out = format!("{}{vendor}:", mark::SEAL);
    if client == protocol::RESPONSES && upstream == protocol::MESSAGES {
        json::list(&mut out, |l| {
            if !redacted {
                l.str(text);
            }
            l.str(value);
        });
    } else {
        out.push_str(value);
    }
    Some(out)
}

/// 读客户端发回来的签名。`own` 是没有标记时的出处。标记后面读不懂时，这个签名谁也不给。
pub fn read<'a>(text: Text<'a>, sealed: Text<'a>, own: &'static str) -> Thinking<'a> {
    let unreadable = |text| Thinking { text, seal: Some(seal("", "".into())) };
    let Some(tagged) = sealed.strip_prefix(mark::SEAL) else {
        return Thinking { text, seal: Some(seal(own, sealed)) };
    };
    let Some((vendor, value)) = tagged.split_once(':') else { return unreadable(text) };
    if vendor == FORGED {
        // 我们伪造的签名，当没签名用，也绝不发还给真实厂商。
        return Thinking { text, seal: Some(seal(carry::VENDOR, "".into())) };
    }
    let from = sealed.len() - value.len();
    let vendor = vendor.to_owned();
    if !value.starts_with('[') {
        let value = match sealed {
            Text::Borrowed(all) => all[from..].into(),
            Text::Owned(mut all) => all.split_off(from).into(),
        };
        return Thinking { text, seal: Some(Seal { vendor: vendor.into(), value, redacted: false }) };
    }
    let items = json::parse(value.as_bytes()).map(Node::into_list).unwrap_or_default();
    let mut items: Vec<String> = items.into_iter().filter_map(Node::into_text).map(Text::into_owned).collect();
    let Some(value) = items.pop() else { return unreadable(text) };
    let whole = items.pop();
    let redacted = whole.is_none();
    Thinking {
        text: whole.unwrap_or_default().into(),
        seal: Some(Seal { vendor: vendor.into(), value: value.into(), redacted }),
    }
}

fn seal<'a>(vendor: &'static str, value: Text<'a>) -> Seal<'a> {
    Seal { vendor: vendor.into(), value, redacted: false }
}

impl Thinking<'_> {
    /// 这家厂商自己的签名。
    pub fn own(&self, vendor: &str) -> Option<&Seal<'_>> {
        self.seal.as_ref().filter(|s| s.vendor == vendor && !s.value.is_empty())
    }
}

/// 工具调用编号里 Anthropic 不收的字符换成下划线，末尾加哈希：只换字符的话 `a.b` 和 `a:b` 会撞名。
/// 时间、额外空间 O(编号长度)，合法编号直接借用。
pub fn plain_id(id: &str) -> Text<'_> {
    let fine = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    if !id.is_empty() && id.chars().all(fine) {
        return id.into();
    }
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{}_{hash:016x}", id.replace(|c| !fine(c), "_")).into()
}

/// 同协议直通前的清洗：本厂的签名去掉标记，别家的连推理一起去掉。其余字节不动。
/// 时间 O(正文)，只复制一次。
/// `padded` 记下有没有给 Messages 历史回复补空思考。
pub fn scrub(
    body: &str, root: &Node<'_>, client: u8, model: &str, vendor: &str, history: carry::Policy, padded: &mut bool,
    losses: &mut Losses,
) -> String {
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    // Gemini 的模型名在路径里。
    if let Some(old) = root.get("model").filter(|_| client != protocol::GEMINI) {
        let mut name = String::new();
        json::quote(&mut name, model);
        edits.push((span(body, old.raw), name));
    }
    let key = match client {
        protocol::RESPONSES => "input",
        protocol::GEMINI => "contents",
        _ => "messages",
    };
    let items = root.list(key);
    let mut kept: Vec<Option<String>> = Vec::with_capacity(items.len());
    let mut bare_tools = false;
    let mut has_reasoning = false;
    // 这一步里已经有助手的正文或调用。
    let mut begun = false;
    for item in items {
        let mut cleaned = match client {
            protocol::RESPONSES => reasoning_item(item, vendor, history),
            protocol::GEMINI => content(item, vendor),
            _ => message(item, vendor, history, &mut bare_tools, padded),
        };
        if client == protocol::RESPONSES && history.plain {
            let kind = item.str("type").unwrap_or_default();
            let call = matches!(kind, "function_call" | "custom_tool_call");
            if kind == "reasoning" {
                // 别的项目实测 DeepSeek 官方不认排在正文后面的思考，我们没测过。改写过的去掉并记丢失，原生的不动。
                if begun && history.unsealed && matches!(cleaned, Cleaned::Changed(_)) {
                    cleaned = Cleaned::Dropped;
                }
                has_reasoning |= !matches!(cleaned, Cleaned::Dropped);
            } else if call || item.str("role") == Some("assistant") || history.every && kind.ends_with("_call") {
                begun = true;
                if !has_reasoning && history.pad(call) {
                    let mut text = String::new();
                    json::object(&mut text, |o| {
                        o.str("type", "reasoning");
                        carry::reasoning(o, history, "");
                    });
                    text.push(',');
                    text.push_str(if let Cleaned::Changed(new) = &cleaned { new } else { item.raw });
                    cleaned = Cleaned::Changed(text);
                    has_reasoning = true;
                }
            } else {
                has_reasoning = false;
                begun = false;
            }
        }
        kept.push(match cleaned {
            Cleaned::Same => Some(String::new()),
            Cleaned::Changed(text) => Some(text),
            Cleaned::Dropped => None,
        });
    }
    let lost = kept.iter().any(Option::is_none);
    if let Some(node) = root.get(key).filter(|_| kept.iter().any(|k| k.as_ref().is_none_or(|t| !t.is_empty()))) {
        let mut text = String::with_capacity(node.raw.len());
        json::list(&mut text, |l| {
            for (item, new) in items.iter().zip(&kept) {
                if let Some(new) = new {
                    l.item().push_str(if new.is_empty() { item.raw } else { new });
                }
            }
        });
        edits.push((span(body, node.raw), text));
    }
    if lost && client == protocol::RESPONSES {
        losses.add(crate::ir::Field::Thinking.path(client));
    }
    // 旧款 Claude 要求带工具的那一轮以自己签名的推理开头，去掉之后只能不推理。
    if bare_tools && let Some(thinking) = root.get("thinking").filter(|t| t.str("type") == Some("enabled")) {
        edits.push((span(body, thinking.raw), r#"{"type":"disabled"}"#.to_owned()));
        losses.add("thinking");
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(body.len());
    let mut from = 0;
    for (range, text) in edits {
        out.push_str(&body[from..range.start]);
        out.push_str(&text);
        from = range.end;
    }
    out.push_str(&body[from..]);
    out
}

enum Cleaned {
    Same,
    Changed(String),
    Dropped,
}

/// `part` 是 `whole` 的一段，返回它的位置。
fn span(whole: &str, part: &str) -> Range<usize> {
    let start = part.as_ptr() as usize - whole.as_ptr() as usize;
    start..start + part.len()
}

fn replaced(whole: &str, part: &str, new: &str) -> String {
    let range = span(whole, part);
    [&whole[..range.start], new, &whole[range.end..]].concat()
}

/// 一个签名：原样留下，换成去掉标记的，或者整块去掉。
fn unsealed(block: &Node<'_>, key: &str, vendor: &str) -> Cleaned {
    let Some(sealed) = block.get(key) else { return Cleaned::Same };
    let text = sealed.text().unwrap_or_default();
    let Some(tagged) = text.strip_prefix(mark::SEAL) else { return Cleaned::Same };
    match tagged.strip_prefix(vendor).and_then(|t| t.strip_prefix(':')).filter(|v| !v.is_empty() && !v.starts_with('['))
    {
        Some(own) => {
            let mut new = String::new();
            json::quote(&mut new, own);
            Cleaned::Changed(replaced(block.raw, sealed.raw, &new))
        }
        None => Cleaned::Dropped,
    }
}

fn reasoning_item(item: &Node<'_>, vendor: &str, history: carry::Policy) -> Cleaned {
    if item.str("type") == Some("web_search_call") && item.str("id").is_some_and(|id| id.starts_with(mark::RESPONSES_SEARCH)) {
        let mut text = String::new();
        json::object(&mut text, |o| {
            o.str("role", "assistant");
            o.str("content", &search::call_history(item.get("action"), item.str("status")));
        });
        return Cleaned::Changed(text);
    }
    if item.str("type") != Some("reasoning") {
        return Cleaned::Same;
    }
    // 我们自己标的无签名推理：去掉标记留着文字。别家标过的推理照旧整条去掉。
    let sealed = item.str("encrypted_content").unwrap_or_default();
    let carried = history.plain && unsigned(sealed);
    // 官方地址不认密文时，没标记的也是换渠道前别家留下的。中转站的密文可能是它自己的，不动。
    let foreign = history.unsealed && !sealed.is_empty() && !sealed.starts_with(mark::SEAL);
    if carried || foreign || history.content && sealed.is_empty() {
        let words = |key| {
            let texts = item.list(key).iter().filter_map(|part| part.str("text")).filter(|text| !text.is_empty());
            texts.collect::<Vec<_>>().join("\n\n")
        };
        let mut text = if history.content { words("content") } else { String::new() };
        if sealed.is_empty() && !text.is_empty() {
            return Cleaned::Same;
        }
        if history.content && text.is_empty() {
            text = words("summary");
        }
        // 只剩密文：整条去掉并记丢失，由调用处补占位。
        if foreign && text.is_empty() {
            return Cleaned::Dropped;
        }
        let mut new = String::new();
        json::object(&mut new, |o| {
            if let Kind::Object(fields) = &item.kind {
                for (name, value) in &fields.0 {
                    if name != "encrypted_content" && !(history.content && matches!(name.as_ref(), "content" | "summary")) {
                        o.raw(name, value.raw);
                    }
                }
            }
            if history.content {
                carry::reasoning(o, history, &text);
            }
        });
        return Cleaned::Changed(new);
    }
    if history.unsealed {
        return Cleaned::Dropped;
    }
    unsealed(item, "encrypted_content", vendor)
}

/// Gemini 的一条内容。签名和正文写在同一段里：推理整段去掉；工具调用换成官方占位值，没有签名它不收；别的只去掉签名。
fn content(item: &Node<'_>, vendor: &str) -> Cleaned {
    let Some(parts) = item.get("parts") else { return Cleaned::Same };
    let Kind::List(all) = &parts.kind else { return Cleaned::Same };
    let mut changed = false;
    let mut text = String::new();
    json::list(&mut text, |l| {
        for part in all {
            let Some(key) = ["thoughtSignature", "thought_signature"].into_iter().find(|k| part.get(k).is_some())
            else {
                l.item().push_str(part.raw);
                continue;
            };
            match (unsealed(part, key, vendor), &part.kind) {
                (Cleaned::Changed(new), _) => {
                    changed = true;
                    l.item().push_str(&new);
                }
                (Cleaned::Dropped, Kind::Object(fields)) => {
                    changed = true;
                    if part.get("thought").and_then(Node::as_bool) == Some(true) {
                        continue;
                    }
                    let calls = part.get("functionCall").or(part.get("function_call")).is_some();
                    l.object(|o| {
                        for (name, value) in fields.0.iter().filter(|(name, _)| name != key) {
                            o.raw(name, value.raw);
                        }
                        if calls {
                            o.str(key, NO_SIGNATURE);
                        }
                    });
                }
                _ => l.item().push_str(part.raw),
            }
        }
    });
    match text.as_str() {
        _ if !changed => Cleaned::Same,
        "[]" => Cleaned::Dropped,
        _ => Cleaned::Changed(replaced(item.raw, parts.raw, &text)),
    }
}

/// `bare_tools` 记下最后一条助手消息是不是调用了工具却没有推理。
fn message(item: &Node<'_>, vendor: &str, history: carry::Policy, bare_tools: &mut bool, padded: &mut bool) -> Cleaned {
    let anthropic = vendor == "anthropic";
    let Some(content) = item.get("content") else { return Cleaned::Same };
    if item.str("role") == Some("assistant") && history.every && let Some(words) = content.text() {
        *padded = true;
        let mut text = String::new();
        json::list(&mut text, |l| {
            l.item().push_str(r#"{"type":"thinking","thinking":""}"#);
            l.object(|o| {
                o.str("type", "text");
                o.str("text", words);
            });
        });
        return Cleaned::Changed(replaced(item.raw, content.raw, &text));
    }
    let Kind::List(blocks) = &content.kind else { return Cleaned::Same };
    let (mut changed, mut lost, mut thinks, mut tools) = (false, false, false, false);
    let mut text = String::new();
    json::list(&mut text, |l| {
        for block in blocks {
            let cleaned = match block.str("type").unwrap_or_default() {
                "thinking" if history.plain && unsigned_seal(block.str("signature")) => {
                    let mut new = String::new();
                    json::object(&mut new, |o| {
                        o.str("type", "thinking");
                        o.str("thinking", block.str("thinking").unwrap_or_default());
                    });
                    Cleaned::Changed(new)
                }
                // 没有签名的推理原厂也不收。
                "thinking" if block.str("signature").is_none_or(str::is_empty) => Cleaned::Dropped,
                "thinking" => unsealed(block, "signature", vendor),
                "tool_use" => {
                    tools = true;
                    renumbered(block, "id")
                }
                "tool_result" => renumbered(block, "tool_use_id"),
                // 从别家换回来时，我们造的搜索块没有 `encrypted_content`，原样发给 Anthropic 会被拒。
                "server_tool_use" | "web_search_tool_result" if ours(block) || !anthropic
                    && (block.str("name") == Some("web_search") || block.str("type") == Some("web_search_tool_result")) => {
                    let words = search::history(block).unwrap_or_else(|| "[Web search unavailable]".to_owned());
                    let mut new = String::new();
                    json::object(&mut new, |o| {
                        o.str("type", "text");
                        o.str("text", &words);
                    });
                    Cleaned::Changed(new)
                }
                "text" if block.list("citations").iter().any(|c| {
                    c.str("type") == Some("web_search_result_location")
                        && (!anthropic || c.str("encrypted_index").is_none())
                }) => {
                    let mut new = String::new();
                    json::object(&mut new, |o| {
                        o.str("type", "text");
                        o.str("text", block.str("text").unwrap_or_default());
                    });
                    Cleaned::Changed(new)
                }
                kind => {
                    thinks |= kind == "redacted_thinking";
                    Cleaned::Same
                }
            };
            thinks |= block.str("type") == Some("thinking") && !matches!(cleaned, Cleaned::Dropped);
            match cleaned {
                Cleaned::Same => l.item().push_str(block.raw),
                Cleaned::Changed(new) => {
                    changed = true;
                    l.item().push_str(&new);
                }
                Cleaned::Dropped => {
                    changed = true;
                    lost = true;
                }
            }
        }
    });
    if item.str("role") == Some("assistant") {
        if history.pad(tools) && !thinks && text != "[]" {
            text.insert_str(1, r#"{"type":"thinking","thinking":""},"#);
            changed = true;
            thinks = true;
            *padded = true;
        }
        *bare_tools = lost && tools && !thinks;
    }
    match text.as_str() {
        _ if !changed => Cleaned::Same,
        "[]" => Cleaned::Dropped,
        _ => Cleaned::Changed(replaced(item.raw, content.raw, &text)),
    }
}

fn ours(block: &Node<'_>) -> bool {
    block.str("id").or_else(|| block.str("tool_use_id")).is_some_and(|id| id.starts_with(mark::MESSAGES_SEARCH))
}

fn renumbered(block: &Node<'_>, key: &str) -> Cleaned {
    let Some(id) = block.get(key) else { return Cleaned::Same };
    match plain_id(id.text().unwrap_or_default()) {
        Text::Borrowed(_) => Cleaned::Same,
        Text::Owned(new) => Cleaned::Changed(replaced(block.raw, id.raw, &format!("\"{new}\""))),
    }
}
