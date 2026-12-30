//! Claude 和 Codex 客户端放不下图，回复里给的是链接（见 `flow::Links`）。
//! Claude 客户端下一轮发回历史时，在这里认出自己的链接，换回图。
use std::collections::HashSet;

use elaina_plugin::protocol;

use crate::flow::Links;
use crate::ir::{Media, Message, Part, Request, Role, Seal, Source};
use crate::signature;

fn linked<'a>(text: &'a str, base: &str) -> Option<(&'a str, u64)> {
    let name = text.trim().strip_prefix(base)?.strip_prefix("/images/")?;
    let (hash, ext) = name.split_once('.')?;
    if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        || !matches!(ext, "png" | "jpg" | "webp" | "gif")
    {
        return None;
    }
    Some((name, u64::from_str_radix(&hash[..8], 16).ok()?))
}

/// 每个授权名至多展开一次。名称携带的大小是签发时的 data URL 加元数据字节数；
/// 更改任何一位都不再对应磁盘记录。只有来源协议、厂商、模型和渠道一致才回传签名。
pub fn restore(request: &mut Request<'_>, links: &Links, upstream: u8, mut budget: u64, signatures: bool, gone: &str) {
    let mut seen = HashSet::new();
    let gemini = upstream == protocol::GEMINI;
    let vendor = signature::vendor_of(protocol::GEMINI);
    let mut pending: Vec<Part<'_>> = Vec::new();
    for message in &mut request.messages {
        if matches!(message.role, Role::User) {
            message.parts.append(&mut pending);
            continue;
        }
        if !matches!(message.role, Role::Assistant) {
            continue;
        }
        let mut parts = Vec::with_capacity(message.parts.len());
        for part in std::mem::take(&mut message.parts) {
            let block = match part {
                Part::Text(block) => block,
                other => {
                    parts.push(other);
                    continue;
                }
            };
            let Some((name, size)) = linked(&block.text, &links.base) else {
                parts.push(Part::Text(block));
                continue;
            };
            let restored = (|| {
                if size > budget || !seen.insert(name.to_owned()) {
                    return None;
                }
                let (url, record) = links.host.load(name).ok()?;
                let (_, client, source, seal): (bool, String, String, String) = serde_json::from_str(&record).ok()?;
                if client != links.client || (url.len() + record.len()) as u64 > size {
                    return None;
                }
                let (mime, data) = crate::flow::data_url(&url)?;
                budget -= size;
                let seal = (gemini && signatures && source == links.source && !seal.is_empty())
                    .then(|| Seal { vendor: vendor.into(), value: seal.into(), redacted: false });
                let source = Source::Data { mime: mime.to_owned().into(), data: data.to_owned().into() };
                Some(Part::Media(Media { seal, image: true, source, name: None, detail: None, cache: None }))
            })();
            match restored {
                Some(media) if gemini => parts.push(media),
                Some(media) => {
                    // 不把仍然有效的授权链接发给上游。
                    let mut block = block;
                    block.text = "[image]".into();
                    parts.push(Part::Text(block));
                    pending.push(media);
                }
                None => {
                    let mut block = block;
                    block.text = gone.to_owned().into();
                    parts.push(Part::Text(block));
                }
            }
        }
        message.parts = parts;
    }
    if !pending.is_empty() {
        request.messages.push(Message { role: Role::User, parts: pending });
    }
}
