//! Claude 和 Codex 客户端放不下图，回复里给的是链接（见 `flow::Links`）。
//! Claude 客户端下一轮发回历史时，在这里认出自己的链接，换回图。
use elaina_plugin::{Host, protocol};

use crate::ir::{Media, Message, Part, Request, Role, Seal, Source};
use crate::signature;

/// 整块正是我们写的链接（前面可以有一行路径）时返回文件名。别的文字不动。
fn linked(text: &str) -> Option<&str> {
    let mut lines = text.trim().lines();
    let (first, second) = (lines.next()?, lines.next());
    let link = second.unwrap_or(first);
    let (base, name) = link.rsplit_once('/')?;
    let (hash, ext) = name.split_once('.')?;
    let ours = lines.next().is_none()
        && base.starts_with("http://")
        && base.ends_with("/images")
        && hash.len() == 64
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(ext, "png" | "jpg" | "webp" | "gif")
        && (second.is_none() || first.ends_with(name));
    ours.then_some(name)
}

/// Gemini 要求图带着签名回到原来的位置。Chat 和 Responses 的模型消息放不了图，链接文字留下，
/// 图补进下一条用户消息。时间 O(正文字节数 + 图的长度)。
pub fn restore(request: &mut Request<'_>, host: &Host, upstream: u8) -> Result<(), String> {
    let gemini = upstream == protocol::GEMINI;
    let vendor = signature::vendor_of(protocol::GEMINI);
    let mut pending: Vec<Part<'_>> = Vec::new();
    for message in &mut request.messages {
        if matches!(message.role, Role::User) {
            message.parts.append(&mut pending);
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
            let Some(name) = linked(&block.text) else {
                parts.push(Part::Text(block));
                continue;
            };
            let (url, seal) = host
                .load(name)
                .map_err(|why| elaina_plugin::said!("image_gone", name = name, detail = why).to_string())?;
            let (mime, data) = crate::flow::data_url(&url).ok_or("stored image is not a data URL")?;
            let source = Source::Data { mime: mime.to_owned().into(), data: data.to_owned().into() };
            if gemini {
                let seal = (!seal.is_empty()).then(|| Seal { vendor: vendor.into(), value: seal.into(), redacted: false });
                parts.push(Part::Media(Media { seal, image: true, source, name: None, detail: None, cache: None }));
            } else {
                parts.push(Part::Text(block));
                pending.push(Part::Media(Media { seal: None, image: true, source, name: None, detail: None, cache: None }));
            }
        }
        message.parts = parts;
    }
    if !pending.is_empty() {
        request.messages.push(Message { role: Role::User, parts: pending });
    }
    Ok(())
}
