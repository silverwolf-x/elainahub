//! OpenAI Chat Completions，多数兼容站点说的协议。
//! 移植自 pansy `proto/chat.rs`（MIT，提交 2c32011）。补了缓存断点、结构化输出、文件、并行工具排队和丢失报告。
use std::borrow::Cow;
use std::collections::HashMap;

use crate::custom_tools::Form;
use crate::flow::{Answer, Cite, Flow, Ids, Piece, Reader, Writer as Write, now};
use crate::ir::{
    Block, Call, Choice, Effort, Field, Format, Mark, Media, Message, Part, Reasoning, Request, Role, Source, Stop,
    Text, Thinking, Tool, ToolResult, Usage, joined, push, source_of, text_of, write_url,
};
use crate::json::{self, Fields, Kind, List, Node, Object, sse};
use crate::names::Name;
use crate::token_details::TokenDetails;
use crate::{Context, cache_marks, carry, custom_tools, logprobs, messages, models, signature};
use elaina_plugin::{about, protocol};

fn bailian_can_disable(context: &Context<'_>) -> bool {
    context.about.thinks != about::ALWAYS_THINKING
        && context.quirks.list("enable_thinking_models").iter().any(|model| model.text() == Some(context.model))
}

fn write_mistral_thought(list: &mut List<'_>, text: &str) {
    list.object(|o| {
        o.str("type", "thinking");
        o.put("closed", true);
        o.list("thinking", |l| l.object(|o| {
            o.str("type", "text");
            o.str("text", text);
        }));
    });
}

/// 把一条消息改成 Mistral 认的形状：没有 developer 角色，name 只在 tool 消息上，
/// 推理放进 thinking 块，reasoning 和 reasoning_content 一律删掉。
fn mistral_message(item: &Node<'_>, carry: bool) -> Option<String> {
    let Kind::Object(fields) = &item.kind else { return None };
    let role = item.str("role").unwrap_or_default();
    let legacy = ["reasoning_content", "reasoning"];
    let content = item.get("content");
    let content_kind = content.map(|node| &node.kind);
    let native = matches!(content_kind, Some(Kind::List(parts)) if parts.iter().any(|p| p.str("type") == Some("thinking")));
    // 只有兼容明文推理、正文和推理都是简单形状时，才把 reasoning_content 换成 thinking 块。
    let thought = if role == "assistant" && carry && !native
        && matches!(content_kind, None | Some(Kind::Null | Kind::Text(_) | Kind::List(_)))
        && item.get(DETAILS).is_none()
        && legacy.iter().filter_map(|key| item.get(key)).all(|field| matches!(field.kind, Kind::Null | Kind::Text(_)))
    {
        legacy.iter().filter_map(|key| item.str(key)).find(|text| !text.is_empty())
    } else {
        None
    };
    let rename = role == "developer";
    let has_name = role != "tool" && fields.0.iter().any(|(key, _)| key == "name");
    let has_legacy = fields.0.iter().any(|(key, _)| legacy.contains(&key.as_ref()));
    if !rename && !has_name && !has_legacy && thought.is_none() {
        return None;
    }
    let mut wrote = false;
    let mut out = String::with_capacity(item.raw.len());
    json::object(&mut out, |o| {
        for (key, value) in &fields.0 {
            if legacy.contains(&key.as_ref()) || (role != "tool" && key == "name") {
                continue;
            }
            match key.as_ref() {
                "role" if rename => o.str("role", "system"),
                "content" if thought.is_some() => {
                    if let Some(text) = thought {
                        write_mistral_content(o, text, content_kind);
                        wrote = true;
                    }
                }
                _ => o.raw(key, value.raw),
            }
        }
        if !wrote && let Some(text) = thought {
            write_mistral_content(o, text, content_kind);
        }
    });
    Some(out)
}

/// 直通时给助手消息补 reasoning_content。原来就有字面量的留着（空串也算），`null` 换成空串；
/// 没有的补上，文字写在 `reasoning` 里的照抄过去。带工具调用的回复和 DeepSeek 每条回复都要带。
fn reasoning_pad(item: &Node<'_>, deepseek: bool) -> Option<String> {
    let Kind::Object(fields) = &item.kind else { return None };
    if item.str("role") != Some("assistant") || !deepseek && item.list("tool_calls").is_empty() {
        return None;
    }
    let text = match fields.0.iter().find(|(key, _)| key.as_ref() == "reasoning_content") {
        Some((_, value)) if matches!(value.kind, Kind::Text(_)) => return None,
        Some(_) => "",
        None => item.str("reasoning").unwrap_or_default(),
    };
    let mut out = String::with_capacity(item.raw.len() + 24);
    json::object(&mut out, |o| {
        for (key, value) in &fields.0 {
            if key.as_ref() != "reasoning_content" {
                o.raw(key, value.raw);
            }
        }
        o.str("reasoning_content", text);
    });
    Some(out)
}
/// 把一段推理和原来的正文一起写成 Mistral 的 content 块数组。
fn write_mistral_content(o: &mut Object<'_>, thought: &str, content: Option<&Kind<'_>>) {
    o.list("content", |l| {
        write_mistral_thought(l, thought);
        match content {
            Some(Kind::List(parts)) => parts.iter().for_each(|part| l.item().push_str(part.raw)),
            Some(Kind::Text(text)) if !text.is_empty() => l.object(|o| {
                o.str("type", "text");
                o.str("text", text);
            }),
            _ => {}
        }
    });
}

/// 助手消息的正文：有推理时写成 [thinking, text] 块数组。
fn write_mistral_blocks(o: &mut Object<'_>, thought: &str, text: &str) {
    o.list("content", |l| {
        write_mistral_thought(l, thought);
        l.object(|o| {
            o.str("type", "text");
            o.str("text", text);
        });
    });
}

/// Mistral 的 thinking 内容块：字符串，或带 text 的块（type 可以不写）。
fn mistral_thought<'n>(item: &'n Node<'_>) -> Option<&'n str> {
    item.text().or_else(|| match item.str("type") {
        None | Some("text") => item.get("text").and_then(Node::text),
        Some(_) => None,
    })
}

/// Mistral 不收的顶层字段，来自 OpenAI 的兼容写法。
const MISTRAL_DROP: [&str; 8] = [
    "user", "logit_bias", "store", "safety_identifier", "verbosity", "thinking", "reasoning_budget", "reasoning_summary",
];

/// Mistral 认的 service_tier 档位。
fn mistral_tier_ok(tier: &str) -> bool {
    matches!(tier, "auto" | "standard_only" | "priority" | "fast")
}

/// Mistral 的 metadata 只收非空字符串的条目；一条不剩时整个键去掉。
fn write_mistral_metadata(o: &mut Object<'_>, value: &Node<'_>) {
    let Kind::Object(meta) = &value.kind else { return };
    let kept: Vec<_> = meta.0.iter().filter(|(_, item)| item.text().is_some_and(|text| !text.is_empty())).collect();
    if kept.is_empty() {
        return;
    }
    o.object("metadata", |o| {
        for (key, item) in kept {
            o.raw(key, item.raw);
        }
    });
}

pub fn native_request(body: &Node<'_>, context: &mut Context<'_>) -> Option<String> {
    let Kind::Object(fields) = &body.kind else { return None };
    let off = context.vendor == "bailian"
        && body.str("reasoning_effort").is_some_and(|effort| effort.eq_ignore_ascii_case("none"))
        && bailian_can_disable(context);
    let mistral = context.vendor == "mistral";
    let drop_stream_options = mistral && context.quirk("stream_options") == Some(false);
    let messages = body.list("messages");
    let changed: Vec<Option<String>> = if mistral {
        messages.iter().map(|item| mistral_message(item, context.settings.reasoning_carry)).collect()
    } else if context.settings.reasoning_carry
        && carry::wanted(context.quirks, context.model)
        && !carry::muted(body)
    {
        // 要求回传历史思考的厂商，同协议直通也按转发的写法补：带工具调用的回复要带，DeepSeek 每条回复都带。
        let deepseek = context.model.to_ascii_lowercase().contains("deepseek");
        messages.iter().map(|message| reasoning_pad(message, deepseek)).collect()
    } else {
        Vec::new()
    };
    let history = changed.iter().any(Option::is_some);
    let rename = body.get("model").and_then(Node::text).is_some_and(|model| model != context.model);
    if !off && !mistral && !history && !rename {
        return None;
    }
    if off {
        context.send("none");
    }
    let greedy = mistral && body.get("temperature").and_then(Node::as_f64) == Some(0.0);
    let has_max_tokens = body.get("max_tokens").is_some();
    let has_random_seed = body.get("random_seed").is_some();
    let has_top_p = body.get("top_p").is_some();
    let mut out = String::with_capacity(body.raw.len() + 64);
    json::object(&mut out, |o| {
        for (key, value) in &fields.0 {
            let name: &str = key.as_ref();
            if off && matches!(name, "reasoning_effort" | "enable_thinking") {
                continue;
            }
            if mistral && MISTRAL_DROP.contains(&name) {
                continue;
            }
            match name {
                "model" if rename => o.str("model", context.model),
                "messages" if history => o.list("messages", |l| {
                    for (item, changed) in messages.iter().zip(&changed) {
                        l.item().push_str(changed.as_deref().unwrap_or(item.raw));
                    }
                }),
                "stream_options" if drop_stream_options => {}
                "service_tier" if mistral && !value.text().is_some_and(mistral_tier_ok) => {}
                "max_completion_tokens" if mistral => {
                    if !has_max_tokens {
                        o.raw("max_tokens", value.raw);
                    }
                }
                "seed" if mistral => {
                    if !has_random_seed {
                        o.raw("random_seed", value.raw);
                    }
                }
                "top_p" if greedy => o.raw("top_p", "1"),
                "metadata" if mistral => write_mistral_metadata(o, value),
                _ => o.raw(key, value.raw),
            }
        }
        if off {
            o.put("enable_thinking", false);
        }
        if greedy && !has_top_p {
            o.put("top_p", 1);
        }
    });
    Some(out)
}

pub fn read<'a>(body: Node<'a>, context: &mut Context<'_>) -> Result<Request<'a>, String> {
    let mut body = body.into_fields().ok_or(elaina_plugin::said!("not_object").to_string())?;
    body.skip(&["model", "stream"]);
    if body.take("n").and_then(|n| n.as_u64()).is_some_and(|n| n > 1) {
        return Err(elaina_plugin::said!("n_above_one").to_string());
    }
    if body.0.iter().any(|(k, _)| k == "functions") {
        return Err(elaina_plugin::said!("old_functions").to_string());
    }
    let limit = body.take("max_tokens");
    let enabled = match body.take("logprobs") {
        Some(value) => value.as_bool().ok_or("logprobs must be a boolean")?,
        None => false,
    };
    let top = body.take("top_logprobs").as_ref().map(logprobs::count).transpose()?;
    if top.is_some() && !enabled {
        return Err("top_logprobs requires logprobs: true".to_owned());
    }
    let mut request = Request {
        max_tokens: body.take("max_completion_tokens").or(limit).and_then(|n| n.as_u64()),
        temperature: body.take("temperature").map(|n| n.raw),
        top_p: body.take("top_p").map(|n| n.raw),
        top_k: body.take("top_k").map(|n| n.raw),
        parallel: body.take("parallel_tool_calls").and_then(|n| n.as_bool()),
        seed: body.take("seed").map(|n| n.raw),
        presence_penalty: body.take("presence_penalty").map(|n| n.raw),
        frequency_penalty: body.take("frequency_penalty").map(|n| n.raw),
        logprobs: enabled.then_some(top.unwrap_or(0)),
        verbosity: body.text("verbosity"),
        tier: body.text("service_tier"),
        cache: cache_marks::read(&mut body, "cache_control"),
        ..Request::default()
    };
    request.cache_key = body.text("prompt_cache_key");
    request.user = body.text("user");
    if let Some(mut options) = body.fields("stream_options") {
        request.usage_chunk = options.take("include_usage").and_then(|n| n.as_bool()).unwrap_or(false);
    }
    match body.take("stop").map(|n| n.kind) {
        Some(Kind::Text(text)) => request.stop.push(text),
        Some(Kind::List(items)) => request.stop = items.into_iter().filter_map(Node::into_text).collect(),
        _ => {}
    }
    let mut nested = body.fields("reasoning").unwrap_or_default();
    // Gemini 的 OpenAI 兼容写法。SDK 有的包在 `extra_body` 里，有的摊在顶层；写明的盖过别处。
    let mut extra = body.fields("extra_body");
    let google = extra.as_mut().and_then(|e| e.fields("google")).or_else(|| body.fields("google"));
    let mut google = google.unwrap_or_default();
    let mut thinking = google.fields("thinking_config").unwrap_or_default();
    let level = thinking.text("thinking_level");
    let budget = thinking.take("thinking_budget").and_then(|n| n.as_u64());
    request.hide_thoughts = thinking.take("include_thoughts").and_then(|n| n.as_bool()) == Some(false);
    context.losses.rest("extra_body.google.thinking_config.", thinking);
    context.losses.rest("extra_body.google.", google);
    context.losses.rest("extra_body.", extra.unwrap_or_default());
    let effort = level.or_else(|| body.text("reasoning_effort")).or_else(|| nested.text("effort"));
    let effort = effort.and_then(|e| {
        let known = Effort::parse(&e);
        if known.is_none() {
            context.lose(Field::Reasoning);
        }
        known
    });
    let budget = budget.or_else(|| nested.take("max_tokens").and_then(|n| n.as_u64()));
    request.reasoning = (effort.is_some() || budget.is_some()).then_some(Reasoning { effort, budget });
    if let Some(mut format) = body.fields("response_format") {
        let kind = format.text("type").unwrap_or_default();
        request.format = match &*kind {
            "json_object" => Some(Format::Json),
            "json_schema" => format.fields("json_schema").and_then(read_format),
            _ => None,
        };
    }
    for message in body.take("messages").ok_or(elaina_plugin::said!("no_messages").to_string())?.into_list() {
        if let Some(message) = message.into_fields() {
            read_message(message, &mut request, context)?;
        }
    }
    for tool in body.list("tools") {
        let Some(mut tool) = tool.into_fields() else { continue };
        let kind = tool.text("type").unwrap_or_default();
        let outer = cache_marks::read(&mut tool, "tools[].cache_control");
        let custom = kind == "custom" && context.settings.custom_tools;
        let Some(mut function) = tool.fields(if custom { "custom" } else { "function" }) else {
            context.hosted(&kind)?;
            context.losses.add(&format!("tools[].{kind}"));
            continue;
        };
        request.tools.push(Tool {
            name: function.text("name").unwrap_or_default(),
            namespace: None,
            description: function.text("description"),
            schema: function.take(if custom { "format" } else { "parameters" }).map_or("", |n| n.raw).into(),
            strict: function.take("strict").and_then(|n| n.as_bool()).unwrap_or(false),
            form: if custom { Form::Custom } else { Form::Function },
            cache: outer.or(cache_marks::read(&mut function, "tools[].cache_control")),
        });
        context.losses.rest("tools[].", tool);
        context.losses.rest("tools[].function.", function);
    }
    if let Some(fields) = body.fields("web_search_options") {
        crate::search::Search::read(&mut request, fields, &mut context.losses)?;
    }
    request.tool_choice = body.take("tool_choice").map(|node| allowed(node, &mut request)).transpose()?.flatten();
    context.losses.rest("", body);
    Ok(request)
}

pub fn read_format(mut format: Fields<'_>) -> Option<Format<'_>> {
    Some(Format::Schema {
        schema: format.take("schema")?.raw.into(),
        name: format.text("name"),
        description: format.text("description"),
        strict: format.take("strict").and_then(|n| n.as_bool()).unwrap_or(false),
    })
}

/// `allowed_tools` 是“这几个里选”：只发名单内的工具，模式照旧。时间 O(工具数 × 名单长度)。
pub fn allowed<'a>(node: Node<'a>, request: &mut Request<'a>) -> Result<Option<Choice<'a>>, String> {
    match node.str("type") {
        Some(kind) if crate::search::responses_kind(kind) => return Ok(Some(Choice::Search)),
        Some("allowed_tools") => {}
        _ => return Ok(choice_of(node)),
    }
    let list = node.get("allowed_tools").unwrap_or(&node);
    let allowed = list.list("tools");
    if allowed.iter().any(|t| t.str("type").is_some_and(crate::search::responses_kind)) {
        if request.search.is_none() {
            return Err(elaina_plugin::said!("search_not_declared").to_string());
        }
    } else {
        request.search = None;
    }
    let names: std::collections::HashSet<&str> =
        allowed.iter().filter_map(|t| t.str("name").or_else(|| t.at(&["function", "name"]).and_then(Node::text))).collect();
    request.tools.retain(|tool| names.contains(&tool.name.as_ref()));
    Ok(Some(if list.str("mode") == Some("required") { Choice::Required } else { Choice::Auto }))
}

/// Chat 把名字放在 `function` 里，Responses 直接放在外面。
pub fn choice_of(node: Node<'_>) -> Option<Choice<'_>> {
    match node.kind {
        Kind::Text(text) => Some(match &*text {
            "none" => Choice::None,
            "required" | "any" => Choice::Required,
            _ => Choice::Auto,
        }),
        Kind::Object(mut fields) => {
            let kind = fields.text("type");
            let mut inner = fields.fields("function").or_else(|| fields.fields("custom")).unwrap_or(fields);
            let space = inner.text("namespace");
            // 厂商定义的工具只写 `type`。
            inner.text("name").or(kind).map(|name| Choice::Tool(crate::names::qualified(space.as_deref(), name)))
        }
        _ => None,
    }
}

fn read_message<'a>(mut message: Fields<'a>, request: &mut Request<'a>, context: &mut Context<'_>) -> Result<(), String> {
    let role = message.text("role").unwrap_or_default();
    let cache = cache_marks::read(&mut message, "messages[].cache_control");
    let mut content = crate::ir::content_parts(message.take("content"), |n| content_part(n, context))?;
    if let Some(refusal) = message.take("refusal") {
        content.push(Part::Refusal(Block::new(refusal.into_text().ok_or("Chat message.refusal must be a string or null")?)));
    }
    if message.take("audio").is_some_and(|n| !matches!(n.kind, Kind::Null)) {
        content.push(Part::Missing("audio"));
    }
    for image in message.list("images") {
        content.push(content_part(image, context).unwrap_or(Part::Missing("image")));
    }
    match &*role {
        "system" | "developer" => {
            let mut parts = content;
            set_mark(&mut parts, cache);
            let role = if role == "system" { Role::System } else { Role::Developer };
            push(&mut request.messages, role, parts);
        }
        "tool" | "function" => {
            let result = ToolResult {
                id: message.text("tool_call_id").unwrap_or_default(),
                name: message.text("name"),
                parts: content,
                failed: false,
                cache,
            };
            push(&mut request.messages, Role::User, vec![Part::Result(result)]);
        }
        "assistant" => {
            let mut parts = Vec::new();
            let keys = ["reasoning_content", "reasoning"].map(|key| message.text(key));
            if let Some(text) = keys.into_iter().flatten().find(|t| !t.is_empty()) {
                parts.push(Part::Thinking(Thinking { text, seal: None }));
            }
            // 和上面是同一段推理的另一种写法。
            message.skip(&["reasoning_details", "annotations"]);
            parts.extend(content);
            for call in message.list("tool_calls") {
                let Some(mut call) = call.into_fields() else { continue };
                let custom = call.text("type").as_deref() == Some("custom");
                call.skip(&["index"]);
                // Gemini 的 OpenAI 兼容接口把思考签名放在这里，原样记成 Gemini 的签名。
                let seal = call.fields("extra_content")
                    .and_then(|mut extra| extra.fields("google"))
                    .and_then(|mut google| google.text("thought_signature"))
                    .and_then(|value| signature::read("".into(), value, signature::vendor_of(protocol::GEMINI)).seal);
                let id = call.text("id").unwrap_or_default();
                let mut function = call.fields(if custom { "custom" } else { "function" }).unwrap_or_default();
                let args = function.take(if custom { "input" } else { "arguments" }).map(|n| match n.kind {
                    Kind::Text(text) => text,
                    _ => n.raw.into(),
                });
                parts.push(Part::Call(Call {
                    id,
                    seal,
                    name: function.text("name").unwrap_or_default(),
                    args: args.unwrap_or_default(),
                    custom,
                    cache: None,
                }));
                context.losses.rest("messages[].tool_calls[].", call);
            }
            set_mark(&mut parts, cache);
            push(&mut request.messages, Role::Assistant, parts);
        }
        _ => {
            let mut parts = content;
            set_mark(&mut parts, cache);
            push(&mut request.messages, Role::User, parts);
        }
    }
    context.losses.rest("messages[].", message);
    Ok(())
}

/// 写在整条消息上的断点，等于写在最后一块上。
fn set_mark<'a>(parts: &mut [Part<'a>], cache: Option<Mark<'a>>) {
    let slot = match parts.last_mut() {
        Some(Part::Text(block) | Part::Refusal(block)) => &mut block.cache,
        Some(Part::Media(media)) => &mut media.cache,
        Some(Part::Call(call)) => &mut call.cache,
        _ => return,
    };
    *slot = slot.or(cache);
}

fn content_part<'a>(item: Node<'a>, context: &mut Context<'_>) -> Option<Part<'a>> {
    let mut fields = item.into_fields()?;
    let kind = fields.text("type").unwrap_or_default();
    let cache = cache_marks::read(&mut fields, "messages[].content[].cache_control");
    let part = match &*kind {
        "text" => Part::Text(Block { seal: None, text: fields.text("text").filter(|t| !t.is_empty())?, cache }),
        "refusal" => Part::Refusal(Block { seal: None, text: fields.text("refusal")?, cache }),
        "image_url" => {
            let image = fields.take("image_url")?;
            let mut detail = None;
            let url = match image.kind {
                Kind::Object(mut image) => {
                    let url = image.text("url")?;
                    detail = image.text("detail");
                    context.losses.rest("messages[].content[].image_url.", image);
                    url
                }
                _ => image.into_text()?,
            };
            Part::Media(Media { seal: None, image: true, source: source_of(url), name: None, detail, cache })
        }
        "file" => {
            let mut file = fields.fields("file")?;
            let name = file.text("filename");
            let source = source_of(file.text("file_data").or_else(|| file.text("file_url"))?);
            Part::Media(Media { seal: None, image: false, source, name, detail: None, cache })
        }
        "input_audio" => {
            let mut audio = fields.fields("input_audio")?;
            let mime = match &*audio.text("format")? {
                "mp3" => "audio/mpeg",
                "wav" => "audio/wav",
                _ => return Some(Part::Missing("audio")),
            };
            let source = Source::Data { mime: mime.into(), data: audio.text("data")? };
            Part::Media(Media { seal: None, image: false, source, name: None, detail: None, cache })
        }
        "video_url" => {
            let mut video = fields.fields("video_url")?;
            let mut source = source_of(video.text("url")?);
            if let Source::Url(_, mime) = &mut source {
                *mime = Some("video/*".into());
            }
            Part::Media(Media { seal: None, image: false, source, name: None, detail: None, cache })
        }
        kind => {
            context.losses.add(&format!("messages[].content[].{kind}"));
            return None;
        }
    };
    context.losses.rest("messages[].content[].", fields);
    Some(part)
}

fn write_media(list: &mut List<'_>, media: &Media<'_>) {
    if let (Some(format), Source::Data { data, .. }) = (media.chat_audio_format(), &media.source) {
        list.object(|o| {
            o.str("type", "input_audio");
            o.object("input_audio", |o| {
                o.str("data", data);
                o.str("format", format);
            });
        });
        return;
    }
    list.object(|o| match (&media.source, media.image) {
        (source, _) if media.kind_av() == Some("video") => {
            o.str("type", "video_url");
            o.object("video_url", |o| write_url(o.key("url"), source));
        }
        (source @ Source::Data { .. }, false) => {
            o.str("type", "file");
            o.object("file", |o| {
                o.str("filename", &messages::file_name(media));
                write_url(o.key("file_data"), source);
            });
        }
        (source, _) => {
            o.str("type", "image_url");
            o.object("image_url", |o| {
                write_url(o.key("url"), source);
                if let Some(detail) = &media.detail {
                    o.str("detail", detail);
                }
            });
        }
    });
}

fn write_user(list: &mut List<'_>, message: &Message<'_>, context: &mut Context<'_>) {
    let mut media: Vec<&Media<'_>> = Vec::new();
    let mut texts: Vec<&Text<'_>> = Vec::new();
    for part in &message.parts {
        match part {
            Part::Result(result) => {
                list.object(|o| {
                    o.str("role", "tool");
                    o.str("tool_call_id", &result.id);
                    o.str("content", &result.text());
                });
                if result.failed {
                    context.lose(Field::Failed);
                }
                // 工具返回的图片只能放进用户消息。
                media.extend(result.media());
            }
            Part::Text(block) => texts.push(&block.text),
            Part::Media(one) => media.push(one),
            _ => {}
        }
    }
    if texts.is_empty() && media.is_empty() {
        return;
    }
    list.object(|o| {
        // Mistral 没有 developer 角色，只有 system。
        let role = if context.vendor == "mistral" && message.role == Role::Developer { "system" } else { message.role.name() };
        o.str("role", role);
        if media.is_empty() {
            return o.str("content", &joined(texts.into_iter(), "\n"));
        }
        o.list("content", |l| {
            for text in texts {
                l.object(|o| {
                    o.str("type", "text");
                    o.str("text", text);
                });
            }
            media.into_iter().for_each(|m| write_media(l, m));
        });
    });
}

fn write_assistant(list: &mut List<'_>, message: &Message<'_>, carries: bool, pad: bool, google: Option<bool>, context: &mut Context<'_>) {
    let path = Field::Thinking.path(context.client);
    let keep = context.settings.signature;
    let has_calls = message.parts.iter().any(|p| matches!(p, Part::Call(_)));
    let signed = |p: &Part<'_>| matches!(p, Part::Call(c) if keep && c.seal.as_ref()
        .is_some_and(|s| s.vendor == "gemini" && !s.value.is_empty()));
    let mut spare = (google == Some(true) && !message.parts.iter().any(signed))
        .then_some(crate::gemini::NO_SIGNATURE);
    let mut kept = Vec::new();
    for part in &message.parts {
        let Part::Thinking(t) = part else { continue };
        let Some(seal) = t.seal.as_ref().filter(|s| keep && context.vendor != "chat"
            && s.vendor.strip_prefix("details@") == Some(context.vendor.as_str())) else { continue };
        match json::parse(seal.value.as_bytes()) {
            Ok(node) if !node.list(DETAILS).is_empty() => {
                kept.extend(node.list(DETAILS).iter().map(|detail| detail.raw.to_owned()));
            }
            _ => context.losses.add(path),
        }
    }
    let details = (!kept.is_empty()).then(|| format!("[{}]", kept.join(",")));
    let mistral = context.vendor == "mistral";
    let mut reasoning = None;
    if details.is_none() && (carries || mistral) && context.settings.reasoning_carry {
        let text = carry::restored(&message.parts, &mut context.losses, path);
        // Mistral 没有 reasoning_content，只有真有一段推理才写 thinking 块。
        reasoning = (if mistral { !text.is_empty() } else { has_calls || !text.is_empty() }).then_some(text);
    } else if details.is_none() && message.parts.iter().any(|p| matches!(p, Part::Thinking(_))) {
        context.losses.add(path);
    }
    let texts = message.parts.iter().filter_map(|p| if let Part::Text(b) = p { Some(&b.text) } else { None });
    let text = joined(texts, "");
    let mut refusals = message.parts.iter().filter_map(|p| if let Part::Refusal(b) = p { Some(&b.text) } else { None });
    let refusal = refusals.next().map(|first| match refusals.next() {
        Some(second) => {
            context.losses.add("input[].content[].refusal");
            joined([first, second].into_iter().chain(refusals), "")
        }
        None => Cow::Borrowed(first.as_ref()),
    });
    if text.is_empty() && refusal.is_none() && !has_calls && reasoning.is_none() && details.is_none() {
        return;
    }
    if reasoning.is_none() && details.is_none() && pad {
        reasoning = Some(Default::default());
    }
    list.object(|o| {
        o.str("role", "assistant");
        if mistral && reasoning.is_some() {
            // Mistral 只认思考块，content 写成块数组。
            write_mistral_blocks(o, reasoning.as_deref().unwrap_or_default(), &text);
        } else {
            // 有的兼容站要求 content 在且不是 null，空串所有实现都收。
            o.str("content", &text);
        }
        if let Some(refusal) = refusal {
            o.str("refusal", &refusal);
        }
        if !mistral && let Some(reasoning) = &reasoning {
            o.str("reasoning_content", reasoning.as_ref());
        }
        if let Some(details) = &details {
            o.raw(DETAILS, details);
        }
        if has_calls {
            o.list("tool_calls", |l| {
                for part in &message.parts {
                    if let Part::Call(call) = part {
                        let own = call.seal.as_ref().filter(|s| keep && google.is_some() && s.vendor == "gemini" && !s.value.is_empty());
                        if call.seal.is_some() && own.is_none() {
                            context.losses.add(path);
                        }
                        let seal = own.map(|s| s.value.as_ref()).or(spare.take());
                        l.object(|o| {
                            if let Some(seal) = seal {
                                write_sign(o, seal);
                            }
                            o.str("id", &call.id);
                            o.str("type", "function");
                            o.object("function", |o| {
                                o.str("name", &call.name);
                                match call.args.trim() {
                                    _ if call.custom => o.str("arguments", &custom_tools::arguments(&call.args)),
                                    "" => o.str("arguments", "{}"),
                                    _ => o.str("arguments", &call.args),
                                }
                            });
                        });
                    }
                }
            });
        }
    });
}

/// 参数的 schema。没有参数的工具，OpenAI 也要求写明是空对象。
/// OpenAI 还拒绝只写 `"type":"object"` 的。时间 O(schema 长度)，写着 `properties` 的不解析。
pub fn write_schema(out: &mut String, tool: &Tool<'_>) {
    let schema = match tool.schema.trim() {
        _ if tool.form == Form::Custom => custom_tools::SCHEMA,
        "" | "{}" | "null" => r#"{"type":"object","properties":{}}"#,
        schema => schema,
    };
    let bare = !schema.contains(r#""properties""#)
        && json::parse(schema.as_bytes())
            .is_ok_and(|node| node.str("type") == Some("object") && node.get("properties").is_none());
    match schema.strip_suffix('}') {
        Some(open) if bare => {
            out.push_str(open);
            out.push_str(r#","properties":{}}"#);
        }
        _ => out.push_str(schema),
    }
}

/// 名字以 `json_schema` 要求的方式写出。
pub fn write_format(o: &mut Object<'_>, format: &Format<'_>) {
    if let Format::Schema { name, description, schema, strict } = format {
        o.str("name", name.as_deref().unwrap_or("output"));
        if let Some(text) = description {
            o.str("description", text);
        }
        o.raw("schema", schema);
        o.put("strict", strict);
    }
}

/// OpenAI 对 `user` 和 `prompt_cache_key` 的长度上限。
pub const MAX_USER: usize = 64;

/// 超长的缓存编号换成里面的会话编号（Claude Code 的 `user_id` 带着它），没有就换成哈希：
/// 整个不写的话上游认不出是同一段对话，缓存按全价重读。时间 O(长度)。
pub fn cache_key(key: &str) -> Cow<'_, str> {
    if key.len() <= MAX_USER {
        return key.into();
    }
    // 两种写法：`..._session_<编号>`，或一段带 `"session_id":"<编号>"` 的 JSON。
    let marked = key.rsplit_once("_session_").map(|(_, id)| id);
    let quoted = || key.split_once(r#""session_id":""#).and_then(|(_, rest)| rest.split_once('"')).map(|(id, _)| id);
    if let Some(id) = marked.or_else(quoted).filter(|id| !id.is_empty() && id.len() <= MAX_USER) {
        return id.into();
    }
    let hash = |seed: u64| key.bytes().fold(seed, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{:016x}{:016x}", hash(0xcbf2_9ce4_8422_2325), hash(0x6c62_272e_07bb_0142)).into()
}

pub fn write(request: &Request<'_>, context: &mut Context<'_>, out: &mut String) {
    let name = context.model_lower;
    // Google 扩展有明确来源。只有新版 Gemini 在整轮无签名时需要占位值。
    let google = (context.vendor == signature::vendor_of(protocol::GEMINI) || name.contains("gemini"))
        .then(|| !context.gemini_budget());
    let reasoner = context.quirk("max_completion_tokens").unwrap_or(false) || models::openai_reasoner(context.model);
    let carries = carry::wanted(context.quirks, context.model);
    let pad = carries
        && context.settings.reasoning_carry
        && name.contains("deepseek")
        && !request.reasoning.is_some_and(|r| r.off());
    json::object(out, |o| {
        o.str("model", context.model);
        o.list("messages", |l| {
            if !request.system.is_empty() {
                l.object(|o| {
                    o.str("role", "system");
                    o.str("content", &joined(request.system.iter().map(|b| &b.text), "\n\n"));
                });
            }
            for message in &request.messages {
                match message.role {
                    Role::User | Role::System | Role::Developer => write_user(l, message, context),
                    Role::Assistant => write_assistant(l, message, carries, pad, google, context),
                }
            }
        });
        // 智谱文档：`tool_choice` 默认且仅支持 `auto`。中转站上的同款模型能收别的，渠道怪癖可以关掉。
        let auto_only = context
            .quirk("auto_tool_choice_only")
            .unwrap_or_else(|| name.contains("glm-"));
        // 只收 `auto` 的上游没法说“不许用”，干脆不带工具；历史里的调用照旧。
        let banned = auto_only && matches!(request.tool_choice, Some(Choice::None));
        if !request.tools.is_empty() && !banned {
            o.list("tools", |l| {
                for tool in &request.tools {
                    l.object(|o| {
                        o.str("type", "function");
                        o.object("function", |o| {
                            o.str("name", &tool.name);
                            if tool.form == Form::Custom {
                                o.str("description", &custom_tools::description(tool));
                            } else if let Some(text) = &tool.description {
                                o.str("description", text);
                            }
                            write_schema(o.key("parameters"), tool);
                            if tool.strict {
                                o.put("strict", true);
                            }
                        });
                    });
                }
            });
            match &request.tool_choice {
                Some(Choice::Tool(_) | Choice::Required) if auto_only => {
                    o.str("tool_choice", "auto");
                    context.lose(Field::Choice);
                }
                Some(Choice::Tool(name)) => o.object("tool_choice", |o| {
                    o.str("type", "function");
                    o.object("function", |o| o.str("name", name));
                }),
                Some(choice) => o.str("tool_choice", choice_text(choice)),
                None => {}
            }
            if let Some(parallel) = request.parallel {
                o.put("parallel_tool_calls", parallel);
            }
        }
        if let Some(limit) = request.max_tokens {
            // Mistral 只收 max_tokens。
            let key = if reasoner && context.vendor != "mistral" { "max_completion_tokens" } else { "max_tokens" };
            o.put(key, limit);
        }
        write_sampling(o, request, reasoner, context);
        if let Some(top) = request.logprobs {
            o.put("logprobs", true);
            o.put("top_logprobs", top);
        }
        if let Some(seed) = request.seed {
            let key = if context.vendor == "mistral" { "random_seed" } else { "seed" };
            o.raw(key, seed);
        }
        // 推理型号不收惩罚项。
        for (key, value, field) in [
            ("presence_penalty", request.presence_penalty, Field::PresencePenalty),
            ("frequency_penalty", request.frequency_penalty, Field::FrequencyPenalty),
        ] {
            if let Some(raw) = value {
                if reasoner { context.lose(field) } else { o.raw(key, raw) }
            }
        }
        if !request.stop.is_empty() {
            o.list("stop", |l| request.stop.iter().for_each(|s| l.str(s)));
        }
        let effort = request.reasoning.and_then(|r| r.effort());
        // 这几款总在思考：Kimi K3 起连 `thinking` 字段都拒收（platform.kimi.ai 的思考模型文档），
        // GLM 5.3、5.4 是强制思考（docs.z.ai 的 Thinking Mode）。
        let kimi = name.contains("kimi-k3");
        let forced = context.about.thinks == about::ALWAYS_THINKING
            || kimi
            || name.contains("glm-5.3")
            || name.contains("glm-5.4");
        if context.vendor == "bailian" && effort == Some(Effort::None) {
            if bailian_can_disable(context) {
                o.put("enable_thinking", false);
                context.send("none");
            } else {
                context.lose(Field::Reasoning);
            }
        } else if let Some(can_disable) = models::minimax_can_disable(name) && effort == Some(Effort::None) {
            if can_disable && !forced {
                o.object("thinking", |o| o.str("type", "disabled"));
            } else {
                context.lose(Field::Reasoning);
            }
        } else if carries && !forced && !name.contains("minimax") && effort == Some(Effort::None) {
            // DeepSeek、GLM、Kimi、MiMo（mimo.mi.com 的 Deep Thinking）默认开着思考，关要写这个字段（同 `src/admin/trial.rs`）。名单和回传历史推理同一份。
            o.object("thinking", |o| o.str("type", "disabled"));
        } else if kimi && effort == Some(Effort::None) {
            o.str("reasoning_effort", context.send("low"));
            context.lose(Field::Reasoning);
        } else if let Some(effort) = effort {
            // 别家不一定认这个字段，带上可能整个请求被拒。
            // `effort_models` 写了时，只有这些开头的模型收它。
            let prefixes = context.quirks.list("effort_models");
            let takes = prefixes.is_empty()
                || prefixes.iter().filter_map(|p| p.text()).any(|p| context.model.starts_with(p));
            // DeepSeek 和 Kimi K3 的官方文档列了这个字段。
            let documented = reasoner || kimi || name.contains("deepseek");
            let known = context.quirk("reasoning_effort").unwrap_or(documented) && takes;
            // 要关掉推理时，上游收 `none` 就写它；不收的只有 OpenAI 那一类写最低一档，别家不写，免得反而打开。
            let off = !forced && effort == Effort::None && context.floor == Effort::None;
            if known && (effort != Effort::None || reasoner || off) {
                let word = context.word(if effort == Effort::None { context.floor } else { effort });
                o.str("reasoning_effort", context.send(word));
            }
            if !known || effort == Effort::None && !off {
                context.lose(Field::Reasoning);
            }
        }
        match &request.format {
            Some(Format::Json) => o.object("response_format", |o| o.str("type", "json_object")),
            Some(format) => o.object("response_format", |o| {
                o.str("type", "json_schema");
                o.object("json_schema", |o| write_format(o, format));
            }),
            None => {}
        }
        if let Some(verbosity) = &request.verbosity {
            if reasoner && context.vendor != "mistral" { o.str("verbosity", verbosity) } else { context.lose(Field::Verbosity) }
        }
        if let Some(tier) = &request.tier {
            write_tier(o, tier, context);
        }
        if let Some(key) = &request.cache_key {
            o.str("prompt_cache_key", &cache_key(key));
        }
        if let Some(user) = &request.user {
            if context.vendor == "mistral" {
                context.lose(Field::User);
            } else if name.contains("glm") || name.contains("doubao") {
                // GLM 和豆包只收 6 到 128 个字符。哈希保留对超长 ID 的区分。
                match user.len() {
                    ..6 => context.lose(Field::User),
                    6..=128 => o.str("user", user),
                    _ => o.str("user", &cache_key(user)),
                }
            } else if user.len() <= MAX_USER {
                o.str("user", user)
            } else {
                context.lose(Field::User)
            }
        }
        if context.stream {
            o.put("stream", true);
            // 不要这个，流里就没有用量。
            if context.quirk("stream_options") != Some(false) {
                o.object("stream_options", |o| o.put("include_usage", true));
            }
        }
    });
}

/// Anthropic 的档位名和 OpenAI 的不是一回事。
pub fn write_tier(o: &mut Object<'_>, tier: &str, context: &mut Context<'_>) {
    // Messages 客户端只有要快速模式时这里是 `priority`，它自己的档位名和 OpenAI 的对不上。
    if context.client == elaina_plugin::protocol::MESSAGES && tier != "priority" {
        context.lose(Field::Tier);
    } else if context.vendor == "mistral" && !mistral_tier_ok(tier) {
        context.lose(Field::Tier);
    } else {
        o.str("service_tier", tier);
    }
}

pub fn write_sampling(o: &mut Object<'_>, request: &Request<'_>, reasoner: bool, context: &mut Context<'_>) {
    // Mistral 不接受 temperature=0 搭配 top_p 不是 1 的贪心采样。
    let greedy = context.vendor == "mistral" && request.temperature.and_then(|raw| raw.parse::<f64>().ok()) == Some(0.0);
    for (key, value, field) in
        [("temperature", request.temperature, Field::Temperature), ("top_p", request.top_p, Field::TopP)]
    {
        let Some(raw) = value else { continue };
        if key == "top_p" && greedy {
            continue;
        }
        // OpenAI 的推理模型只收默认值 1。
        if !reasoner {
            o.raw(key, raw);
        } else if raw.parse::<f64>() != Ok(1.0) {
            context.lose(field);
        }
    }
    if greedy {
        o.put("top_p", 1);
    }
    if request.top_k.is_some() {
        context.lose(Field::TopK);
    }
}

pub fn choice_text(choice: &Choice<'_>) -> &'static str {
    match choice {
        Choice::None => "none",
        Choice::Required => "required",
        Choice::Auto | Choice::Tool(_) => "auto",
        Choice::Search => unreachable!("native web search requires a search-capable target"),
    }
}

fn usage_of(node: &Node<'_>) -> Usage {
    let nested = |path: [&str; 2]| node.at(&path).and_then(Node::as_u64);
    Usage {
        input: node.number("prompt_tokens"),
        output: node.number("completion_tokens"),
        cache_read: nested(["prompt_tokens_details", "cached_tokens"])
            .or_else(|| node.get("prompt_cache_hit_tokens").and_then(Node::as_u64))
            .or_else(|| node.get("cached_tokens").and_then(Node::as_u64))
            .unwrap_or(0),
        cache_write: nested(["prompt_tokens_details", "cache_write_tokens"]).unwrap_or(0),
        reasoning: nested(["completion_tokens_details", "reasoning_tokens"])
            .or_else(|| node.get("reasoning_tokens").and_then(Node::as_u64))
            .unwrap_or(0),
        ..Usage::default()
    }
}

fn write_usage(o: &mut Object<'_>, usage: &Usage) {
    o.object("usage", |o| {
        o.put("prompt_tokens", usage.input);
        o.put("completion_tokens", usage.output);
        o.put("total_tokens", usage.input + usage.output);
        o.object("prompt_tokens_details", |o| {
            o.put("cached_tokens", usage.cache_read);
            if usage.cache_write > 0 {
                o.put("cache_write_tokens", usage.cache_write);
            }
            usage.input_details.write_chat(o, false);
        });
        o.object("completion_tokens_details", |o| {
            o.put("reasoning_tokens", usage.reasoning);
            usage.output_details.write_chat(o, true);
        });
    });
}

fn stop_of(reason: &str) -> Stop {
    match reason {
        "length" | "model_length" => Stop::MaxTokens,
        "sensitive" => Stop::Refusal,
        "tool_calls" | "function_call" => Stop::ToolUse,
        "content_filter" => Stop::Refusal,
        _ => Stop::End,
    }
}

fn stop_text(stop: Stop) -> &'static str {
    match stop {
        Stop::End | Stop::Sequence => "stop",
        Stop::MaxTokens => "length",
        Stop::ToolUse => "tool_calls",
        Stop::Refusal => "content_filter",
    }
}

pub const NO_ERROR_REASON: &str = "The upstream reported an error without a reason";

pub fn message_of<'n>(data: &'n Node<'_>) -> Option<&'n str> {
    if let Some(error) = data.get("error") {
        return Some(error_reason(data, error).unwrap_or(NO_ERROR_REASON));
    }
    // Mistral 和 FastAPI 的错误没有 `error` 键：object/type 写着 error，或者只有 detail。
    let explicit = data.str("object") == Some("error") || data.str("type") == Some("error") || data.get("detail").is_some();
    if !explicit {
        return None;
    }
    Some(error_reason(data, data).unwrap_or(NO_ERROR_REASON))
}

/// FastAPI 的 `detail`：字符串，或数组里第一条的 `msg`。
fn detail_message<'n>(node: &'n Node<'_>) -> Option<&'n str> {
    let nonblank = |text: &&str| !text.trim().is_empty();
    if let Some(text) = node.str("detail").filter(nonblank) {
        return Some(text);
    }
    node.list("detail").iter().find_map(|item| item.str("msg").or_else(|| item.text()).filter(nonblank))
}

pub fn error_reason<'n>(data: &'n Node<'_>, error: &'n Node<'_>) -> Option<&'n str> {
    let nonblank = |text: &&str| !text.trim().is_empty();
    error.text().filter(nonblank)
        .or_else(|| error.str("message").filter(nonblank))
        .or_else(|| error.get("message").and_then(detail_message))
        .or_else(|| error.at(&["error", "message"]).and_then(Node::text).filter(nonblank))
        .or_else(|| error.str("msg").filter(nonblank))
        .or_else(|| data.at(&["errors", "message"]).and_then(Node::text).filter(nonblank))
        .or_else(|| detail_message(data))
}

/// 有的上游把推理写进正文开头的 `<think>` 里。
#[derive(Default, PartialEq)]
enum Think {
    #[default]
    Unknown,
    Inside,
    Outside,
}

const DETAILS: &str = "reasoning_details";
const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

/// 读兼容站点的响应。
#[derive(Default)]
pub struct Upstream {
    /// 上游的编号、调用标识和我们的槽位。
    calls: HashMap<u64, (String, u64)>,
    slots: u64,
    /// 尚未给名字的调用，按槽位保存编号、参数和签名。
    nameless: HashMap<u64, (String, String, String)>,
    think: Think,
    /// 可能是标签开头的几个字。
    held: String,
    /// 写出过正文、推理或调用。
    wrote: bool,
    /// 单独的用量块到了，它是流里最后一块。
    tail: bool,
    /// 还没交出去的 `reasoning_details`。
    details: Vec<Detail>,
    detail_slots: HashMap<u64, usize>,
}

/// OpenRouter 的一段推理。密文和签名下一轮要原样带回，流里按 `index` 分片到达。
#[derive(Default)]
struct Detail {
    index: u64,
    kind: String,
    text: String,
    summary: String,
    data: String,
    signature: String,
    id: String,
    format: String,
}

impl Upstream {
    fn content(&mut self, text: &str, flow: &mut Flow) {
        if text.is_empty() {
            return;
        }
        self.wrote = true;
        if self.think == Think::Outside {
            return flow.text(text);
        }
        self.held.push_str(text);
        if self.think == Think::Unknown {
            let start = self.held.trim_start();
            if let Some(rest) = start.strip_prefix(OPEN) {
                self.held = rest.to_owned();
                self.think = Think::Inside;
            } else if OPEN.starts_with(start) {
                return;
            } else {
                self.think = Think::Outside;
                return flow.text(&std::mem::take(&mut self.held));
            }
        }
        if let Some((inside, after)) = self.held.split_once(CLOSE) {
            flow.thinking(inside);
            flow.text(after.trim_start_matches('\n'));
            self.held.clear();
            self.think = Think::Outside;
            return;
        }
        let tail = (1..CLOSE.len()).rev().find(|n| self.held.ends_with(&CLOSE[..*n])).unwrap_or(0);
        let ready = self.held.len() - tail;
        flow.thinking(&self.held[..ready]);
        self.held.drain(..ready);
    }

    /// 带密文或签名的推理整段封进推理块的签名里，下一轮由 `write_assistant` 原样放回。
    /// 只有明文的不用封：文字已经在推理块里。时间和空间 O(推理长度)。
    fn seal_details(&mut self, flow: &mut Flow) {
        let details = std::mem::take(&mut self.details);
        self.detail_slots.clear();
        if !details.iter().any(|d| !d.data.is_empty() || !d.signature.is_empty()) {
            return;
        }
        let mut sealed = String::new();
        json::object(&mut sealed, |o| {
            o.list(DETAILS, |l| {
                for d in &details {
                    l.object(|o| {
                        for (key, value) in [
                            ("type", &d.kind),
                            ("text", &d.text),
                            ("summary", &d.summary),
                            ("data", &d.data),
                            ("signature", &d.signature),
                            ("id", &d.id),
                            ("format", &d.format),
                        ] {
                            if !value.is_empty() {
                                o.str(key, value);
                            }
                        }
                        o.put("index", d.index);
                    });
                }
            });
        });
        flow.seal_from(Some("details"), &sealed, false);
    }

    fn keep_detail(&mut self, detail: &Node<'_>, position: u64) {
        let index = detail.get("index").and_then(Node::as_u64).unwrap_or(position);
        let kind = detail.str("type").unwrap_or_default();
        let id = detail.str("id").unwrap_or_default();
        let at = self.detail_slots.get(&index).copied().filter(|&at| {
            let d = &self.details[at];
            (kind.is_empty() || d.kind.is_empty() || d.kind == kind)
                && (id.is_empty() || d.id.is_empty() || d.id == id)
        }).unwrap_or_else(|| {
            let at = self.details.len();
            self.details.push(Detail { index, ..Detail::default() });
            self.detail_slots.insert(index, at);
            at
        });
        let kept = &mut self.details[at];
        for (key, into) in [("text", &mut kept.text), ("summary", &mut kept.summary),
            ("data", &mut kept.data), ("signature", &mut kept.signature)] {
            into.push_str(detail.str(key).unwrap_or_default());
        }
        for (key, into) in [("type", &mut kept.kind), ("id", &mut kept.id), ("format", &mut kept.format)] {
            if let Some(value) = detail.str(key).filter(|s| !s.is_empty()) {
                value.clone_into(into);
            }
        }
    }

    fn flush(&mut self, flow: &mut Flow) {
        let held = std::mem::take(&mut self.held);
        if self.think == Think::Inside { flow.thinking(&held) } else { flow.text(&held) }
    }

    /// 三种写法是同一段推理，只取第一个有内容的。
    fn reasoning(&mut self, delta: &Node<'_>, flow: &mut Flow) {
        let plain = delta.str("reasoning_content").or(delta.str("reasoning"));
        if let Some(text) = plain {
            flow.thinking(text);
        }
        for (position, detail) in (0..).zip(delta.list(DETAILS)) {
            self.keep_detail(detail, position);
            if plain.is_none() {
                flow.thinking(detail.str("text").or(detail.str("summary")).unwrap_or_default());
            }
        }
    }

    fn call(&mut self, call: &Node<'_>, index: u64, flow: &mut Flow) -> Result<(), String> {
        self.wrote = true;
        let id = call.str("id").filter(|id| flow.vendor != "mistral" || *id != "null").unwrap_or_default();
        let known = self.calls.get(&index).filter(|(known, _)| id.is_empty() || known == id);
        let name = call.at(&["function", "name"]).and_then(Node::text).unwrap_or_default();
        let slot = match known {
            Some((_, slot)) => *slot,
            None => {
                self.slots += 1;
                self.calls.insert(index, (id.to_owned(), self.slots));
                self.flush(flow);
                let seal = call.at(&["extra_content", "google", "thought_signature"]).and_then(Node::text).unwrap_or_default();
                if name.is_empty() {
                    self.nameless.insert(self.slots, (id.to_owned(), String::new(), seal.to_owned()));
                } else {
                    flow.signed_call(self.slots, id, name, seal);
                }
                self.slots
            }
        };
        let args = match call.at(&["function", "arguments"]) {
            Some(Node { kind: Kind::Text(args), .. }) => args.as_ref(),
            Some(args) if args.is_object() => args.raw,
            _ => "",
        };
        if let Some((_, before, seal)) = self.nameless.get_mut(&slot) {
            if let Some(more) = call.at(&["extra_content", "google", "thought_signature"]).and_then(Node::text)
                && seal.is_empty()
            {
                more.clone_into(seal);
            }
            before.push_str(args);
            if !name.is_empty() && let Some((id, before, seal)) = self.nameless.remove(&slot) {
                flow.signed_call(slot, &id, name, &seal);
                flow.args(slot, &before)?;
            }
            return Ok(());
        }
        flow.args(slot, args)
    }

    fn message(&mut self, message: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        let mistral = flow.vendor == "mistral";
        let blocks = message.list("content");
        if !mistral || !blocks.iter().any(|block| block.str("type") == Some("thinking")) {
            self.reasoning(message, flow);
        }
        // 正文或调用一来，推理就说完了。
        if message.str("content").is_some() || !blocks.is_empty() || !message.list("tool_calls").is_empty() {
            self.seal_details(flow);
        }
        match message.get("content") {
            Some(Node { kind: Kind::Text(text), .. }) => self.content(text, flow),
            Some(Node { kind: Kind::List(parts), .. }) if mistral => {
                for part in parts {
                    match part.str("type") {
                        Some("thinking") => {
                            let Some(Node { kind: Kind::List(chunks), .. }) = part.get("thinking") else {
                                flow.losses.add("response.content[].thinking");
                                continue;
                            };
                            for chunk in chunks {
                                match mistral_thought(chunk) {
                                    Some(text) => flow.thinking(text),
                                    None => flow.losses.add("response.content[].thinking"),
                                }
                            }
                        }
                        Some("text") => self.content(part.str("text").unwrap_or_default(), flow),
                        _ => flow.losses.add("response.content[]"),
                    }
                }
            }
            Some(_) if mistral => flow.losses.add("response.content"),
            Some(content) => self.content(&text_of(content.clone()), flow),
            None => {}
        }
        if let Some(refusal) = message.get("refusal") {
            match refusal.text() {
                Some(text) => {
                    if flow.is_complete_body() {
                        self.seal_details(flow);
                        self.flush(flow);
                    }
                    flow.refusal(text);
                }
                None if flow.is_complete_body() => return Err("Chat message.refusal must be a string or null".to_owned()),
                None => {}
            }
        }
        for annotation in message.list("annotations") {
            match Cite::read(annotation) {
                Some(cite) => flow.cite(cite),
                None => flow.losses.add("response.annotations"),
            }
        }
        if message.get("audio").is_some() {
            if flow.is_complete_body() {
                return Err(elaina_plugin::said!("audio_output_unsupported").to_string());
            }
            flow.losses.add("response.audio");
        }
        // OpenRouter 画的图。
        for image in message.list("images") {
            match image.at(&["image_url", "url"]).and_then(Node::text).filter(|url| !url.is_empty()) {
                Some(url) => flow.image(url, "")?,
                None if flow.is_complete_body() => return Err("Chat image entry has no URL".to_owned()),
                None => {}
            }
        }
        for (at, call) in (0..).zip(message.list("tool_calls")) {
            let index = call.get("index").and_then(Node::as_u64).unwrap_or(at);
            self.call(call, index, flow)?;
        }
        Ok(())
    }
}

impl Reader for Upstream {
    /// 只认单独的用量块：有的上游每一块都带用量，那种断在半中间的不能算说完。时间 O(1)。
    fn settled(&self) -> bool {
        self.tail && self.wrote
    }

    fn done(&mut self, flow: &mut Flow) {
        self.seal_details(flow);
        self.flush(flow);
        if self.nameless.is_empty() {
            return;
        }
        // 名字始终没来的，按槽位顺序交给客户端。
        for slot in 1..=self.slots {
            let Some((id, args, seal)) = self.nameless.remove(&slot) else { continue };
            flow.signed_call(slot, &id, "", &seal);
            if let Err(why) = flow.args(slot, &args) {
                flow.fail(&why);
            }
        }
    }

    fn event(&mut self, name: &str, data: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        // Mistral 和 FastAPI 还会把错误放在名为 error 的事件里。
        let told = message_of(data).or_else(|| {
            (name == "error").then(|| error_reason(data, data).unwrap_or(NO_ERROR_REASON))
        });
        if let Some(message) = told {
            flow.code_from(data);
            flow.fail(message);
            return Ok(());
        }
        flow.tier(data.str("service_tier"));
        flow.start(data.str("id").unwrap_or_default(), data.str("model").unwrap_or_default());
        if let Some(choice) = data.list("choices").first() {
            self.tail = false;
            if let Some(delta) = choice.get("delta").or(choice.get("message")) {
                self.message(delta, flow)?;
            }
            if let Some(usage) = choice.get("usage") {
                flow.usage.merge(usage_of(usage));
            }
            if let Some(reason) = choice.str("finish_reason") {
                self.seal_details(flow);
                self.flush(flow);
                flow.stop(stop_of(reason));
            }
        }
        if let Some(usage) = data.get("usage") {
            flow.usage.merge(usage_of(usage));
            self.tail = data.list("choices").is_empty() && usage.is_object();
        }
        Ok(())
    }

    fn body(&mut self, data: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        if let Some(message) = message_of(data) {
            return Err(message.to_owned());
        }
        let choice = data.list("choices").first().ok_or_else(|| elaina_plugin::said!("no_choices").to_string())?;
        let scores = choice.get("logprobs");
        if scores.is_some_and(|scores| !scores.is_object()) {
            return Err("Chat choice.logprobs must be an object or null".to_owned());
        }
        if let Some(refusal) = scores.and_then(|scores| scores.get("refusal"))
            && !matches!(&refusal.kind, Kind::List(items) if items.is_empty())
        {
            return Err("The target protocol cannot represent Chat refusal logprobs".to_owned());
        }
        let content = choice.get("delta").or_else(|| choice.get("message")).and_then(|message| message.get("content"));
        let text = content.and_then(Node::text);
        let tokens = scores.and_then(|scores| scores.get("content"));
        let has_tokens = tokens.is_some_and(|tokens| !matches!(&tokens.kind, Kind::List(items) if items.is_empty()));
        if (flow.expects_logprobs() || has_tokens)
            && content.is_some_and(|content| content.text().is_none_or(|text| text.trim_start().starts_with(OPEN)))
        {
            return Err("Chat logprobs require an ordinary text string".to_owned());
        }
        flow.logprobs(tokens, text.is_some_and(|text| !text.is_empty()))?;
        if let Some(usage) = data.get("usage").or_else(|| choice.get("usage")) {
            let input = TokenDetails::chat(usage.get("prompt_tokens_details"), usage.get("prompt_tokens").and_then(Node::as_u64))?;
            let output = TokenDetails::chat(usage.get("completion_tokens_details"), usage.get("completion_tokens").and_then(Node::as_u64))?;
            flow.token_details(input, output);
        }
        self.event("", data, flow)?;
        self.done(flow);
        flow.finish();
        Ok(())
    }
}

/// 写给 Chat 客户端的流。
pub struct Client {
    ids: Ids,
    /// 每一块开头都一样的部分。
    head: String,
    tier: String,
    usage_chunk: bool,
    calls: i32,
    images: u32,
    /// 下一个调用的思考签名。
    sign: Option<String>,
    /// 正在写的是自定义工具。
    custom: bool,
}

impl Client {
    pub fn new(ids: Ids, usage_chunk: bool) -> Client {
        Client { ids, head: String::new(), tier: String::new(), usage_chunk, calls: -1, images: 0, sign: None, custom: false }
    }

    fn chunk(&self, finish: Option<&str>, out: &mut String, fill: impl FnOnce(&mut Object<'_>)) {
        out.push_str("data: ");
        self.head(out);
        out.push_str(r#""choices":[{"index":0,"delta":"#);
        json::object(out, fill);
        out.push_str(r#","finish_reason":"#);
        match finish {
            Some(reason) => json::quote(out, reason),
            None => out.push_str("null"),
        }
        out.push_str("}]}\n\n");
    }

    /// 每一块开头一样的那段。层级可能开头之后才知道。
    fn head(&self, out: &mut String) {
        out.push_str(&self.head);
        if !self.tier.is_empty() {
            out.push_str(r#""service_tier":"#);
            json::quote(out, &self.tier);
            out.push(',');
        }
    }

    fn tool(&self, out: &mut String, fill: impl FnOnce(&mut Object<'_>)) {
        self.chunk(None, out, |o| {
            o.list("tool_calls", |l| {
                l.object(|o| {
                    o.put("index", self.calls);
                    fill(o);
                });
            });
        });
    }
}

/// 调用写在哪个键里，参数又写在哪个键里。
fn call_keys(custom: bool) -> (&'static str, &'static str) {
    if custom { ("custom", "input") } else { ("function", "arguments") }
}

fn write_call(o: &mut Object<'_>, name: &str, args: &str, custom: bool) {
    let (kind, key) = call_keys(custom);
    o.str("type", kind);
    o.object(kind, |o| {
        o.str("name", name);
        o.str(key, args);
    });
}

fn write_sign(o: &mut Object<'_>, seal: &str) {
    o.object("extra_content", |o| o.object("google", |o| o.str("thought_signature", seal)));
}

fn write_cite(o: &mut Object<'_>, cite: &Cite) {
    o.str("type", "url_citation");
    o.object("url_citation", |o| cite.fields(o));
}

fn write_image(o: &mut Object<'_>, url: &str) {
    o.str("type", "image_url");
    o.object("image_url", |o| o.str("url", url));
}

fn head(o: &mut Object<'_>, id: &str, kind: &str, model: &str) {
    o.str("id", id);
    o.str("object", kind);
    o.put("created", now());
    o.str("model", model);
}

impl Write for Client {
    fn tier(&mut self, tier: &str) {
        tier.clone_into(&mut self.tier);
    }

    fn start(&mut self, _id: &str, model: &str, out: &mut String) {
        let id = self.ids.next("chatcmpl-");
        json::object(&mut self.head, |o| head(o, &id, "chat.completion.chunk", model));
        self.head.pop();
        self.head.push(',');
        self.chunk(None, out, |o| {
            o.str("role", "assistant");
            o.str("content", "");
        });
    }

    fn text(&mut self, text: &str, out: &mut String) {
        self.chunk(None, out, |o| o.str("content", text));
    }

    /// OpenRouter 的写法：图在 `images` 里，不在正文里。
    fn image(&mut self, url: &str, out: &mut String) {
        let at = self.images;
        self.images += 1;
        self.chunk(None, out, |o| {
            o.list("images", |l| {
                l.object(|o| {
                    o.put("index", at);
                    write_image(o, url);
                });
            });
        });
    }

    fn cite(&mut self, cite: &Cite, out: &mut String) {
        self.chunk(None, out, |o| o.list("annotations", |l| l.object(|o| write_cite(o, cite))));
    }

    fn thinking(&mut self, text: &str, out: &mut String) {
        self.chunk(None, out, |o| o.str("reasoning_content", text));
    }

    /// Chat 没有放签名的地方。
    fn seal(&mut self, _seal: Option<&str>, _out: &mut String) {}

    fn sign(&mut self, seal: &str) {
        self.sign = Some(seal.to_owned());
    }

    fn call(&mut self, id: &str, name: &str, origin: Option<&Name>, out: &mut String) {
        self.calls += 1;
        let sign = self.sign.take();
        let id = self.ids.or_new(id, "call_");
        self.custom = origin.is_some_and(|n| n.form == Form::Custom);
        self.tool(out, |o| {
            if let Some(seal) = &sign {
                write_sign(o, seal);
            }
            o.str("id", &id);
            write_call(o, origin.map_or(name, |n| &n.name), "", self.custom);
        });
    }

    fn args(&mut self, text: &str, out: &mut String) {
        let (kind, key) = call_keys(self.custom);
        self.tool(out, |o| o.object(kind, |o| o.str(key, text)));
    }

    fn call_end(&mut self, _out: &mut String) {}

    fn finish(&mut self, stop: Stop, usage: &Usage, out: &mut String) {
        self.chunk(Some(stop_text(stop)), out, |_| {});
        if self.usage_chunk {
            out.push_str("data: ");
            self.head(out);
            out.push_str(r#""choices":[],"#);
            let mut text = String::new();
            json::object(&mut text, |o| write_usage(o, usage));
            out.push_str(&text[1..]);
            out.push_str("\n\n");
        }
        out.push_str("data: [DONE]\n\n");
    }

    fn error(&mut self, message: &str, code: &str, out: &mut String) {
        error(message, code, out);
    }
}

pub fn error(message: &str, code: &str, out: &mut String) {
    sse(out, "", |o| {
        o.object("error", |o| {
            o.str("message", message);
            o.str("type", "server_error");
            o.raw("param", "null");
            o.str("code", if code.is_empty() { "upstream_error" } else { code });
        });
    });
}

/// 写给 Chat 客户端的整个响应。
pub fn answer(answer: &Answer, ids: &mut Ids, out: &mut String) {
    let (mut text, mut reasoning) = (String::new(), String::new());
    let refusal = answer.refusal();
    let (mut calls, mut images) = (Vec::new(), Vec::new());
    for piece in &answer.pieces {
        match piece {
            Piece::Text(more, _) => text.push_str(more),
            Piece::Image(url) => images.push(url),
            // 来源走引用。
            Piece::Search(_) | Piece::Refusal(_) => {}
            Piece::Thinking { text: more, .. } => reasoning.push_str(more),
            Piece::Call { id, name, args, form, seal, .. } => calls.push((id, name, args, seal, *form == Form::Custom)),
        }
    }
    json::object(out, |o| {
        head(o, &ids.next("chatcmpl-"), "chat.completion", &answer.model);
        if !answer.tier.is_empty() {
            o.str("service_tier", &answer.tier);
        }
        o.list("choices", |l| {
            l.object(|o| {
                o.put("index", 0);
                o.object("message", |o| {
                    o.str("role", "assistant");
                    if text.is_empty() && (!calls.is_empty() || refusal.is_some() || answer.stop == Stop::Refusal) {
                        o.raw("content", "null")
                    } else {
                        o.str("content", &text)
                    }
                    if let Some(refusal) = &refusal {
                        o.str("refusal", refusal);
                    }
                    if !reasoning.is_empty() {
                        o.str("reasoning_content", &reasoning);
                    }
                    if !answer.cites.is_empty() {
                        o.list("annotations", |l| {
                            for cite in &answer.cites {
                                l.object(|o| write_cite(o, cite));
                            }
                        });
                    }
                    if !images.is_empty() {
                        o.list("images", |l| {
                            for url in &images {
                                l.object(|o| write_image(o, url));
                            }
                        });
                    }
                    if !calls.is_empty() {
                        o.list("tool_calls", |l| {
                            for (id, name, args, seal, custom) in &calls {
                                l.object(|o| {
                                    if let Some(seal) = seal {
                                        write_sign(o, seal);
                                    }
                                    o.str("id", id);
                                    write_call(o, name, args, *custom);
                                });
                            }
                        });
                    }
                });
                if let Some(tokens) = &answer.logprobs {
                    o.object("logprobs", |o| {
                        let out = o.key("content");
                        out.push('[');
                        out.push_str(tokens);
                        out.push(']');
                        o.raw("refusal", "null");
                    });
                }
                o.str("finish_reason", stop_text(answer.stop));
            });
        });
        write_usage(o, &answer.usage);
    });
}
