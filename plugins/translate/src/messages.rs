//! Anthropic Messages，Claude Code 用的协议。
//! 移植自 pansy `proto/anthropic.rs`（MIT，提交 2c32011）。补了缓存断点、结构化输出、文件和丢失报告；
//! 新款 Claude 改用 adaptive 推理。
use std::collections::HashSet;

use elaina_plugin::{about, protocol};

use crate::custom_tools::Form;
use crate::flow::{Answer, Cite, Flow, Ids, Piece, Reader, Searched, Writer as Write};
use crate::ir::{
    status_of_code,
    Block, Call, Choice, Effort, Field, Format, Mark, Media, Part, Reasoning, Request, Role, Seal, Source, Stop, Text,
    Thinking, Tool, ToolResult, Usage, push,
};
use crate::json::{self, Kind, List, Node, Object, sse};
use crate::names::Name;
use crate::hosted;
use crate::search::{self, Search};
use crate::{Context, cache_marks, carry, chat, custom_tools, models, signature};

/// Claude Code 放在 system 开头的计费标记，每个请求都变，会让别家的前缀缓存失效。
const BILLING: &str = "x-anthropic-billing-header:";
/// 需要调整预算时，尽量给回答留这么多 token。
const ANSWER: u64 = 4096;
const MIN_BUDGET: u64 = 1024;

fn billing(text: &str) -> bool {
    text.trim_start().get(..BILLING.len()).is_some_and(|head| head.eq_ignore_ascii_case(BILLING))
}

pub fn read<'a>(body: Node<'a>, context: &mut Context<'_>) -> Result<Request<'a>, String> {
    let mut body = body.into_fields().ok_or(elaina_plugin::said!("not_object").to_string())?;
    body.skip(&["model", "stream"]);
    if body.take("compaction").is_some() {
        return Err(elaina_plugin::said!("compact_messages").to_string());
    }
    if body.0.iter().any(|(key, value)| {
        key.as_ref() == "context_management"
            && value.list("edits").iter().any(|edit| edit.str("type").is_some_and(|kind| kind.starts_with("compact_")))
    }) {
        return Err(elaina_plugin::said!("compact_messages").to_string());
    }
    // Anthropic 的快速模式是 `speed`，别家叫 `service_tier: "priority"`（CLIProxyAPI、sub2api、agentgateway 都这么换）。
    let tier = body.text("service_tier");
    let fast = body.text("speed").is_some_and(|speed| speed == "fast");
    let mut request = Request {
        max_tokens: body.take("max_tokens").and_then(|n| n.as_u64()),
        temperature: body.take("temperature").map(|n| n.raw),
        top_p: body.take("top_p").map(|n| n.raw),
        top_k: body.take("top_k").map(|n| n.raw),
        stop: body.list("stop_sequences").into_iter().filter_map(Node::into_text).collect(),
        tier: if fast { Some("priority".into()) } else { tier },
        cache: cache_marks::read(&mut body, "cache_control"),
        ..Request::default()
    };
    if let Some(mut metadata) = body.fields("metadata") {
        request.user = metadata.text("user_id");
        context.losses.rest("metadata.", metadata);
    }
    match body.take("system").map(|n| n.kind) {
        // 字符串写法里计费头是第一行，后面是正经的提示词。
        Some(Kind::Text(text)) if billing(&text) => {
            context.losses.add("system.x-anthropic-billing-header");
            if let Some((_, rest)) = text.trim_start().split_once('\n') {
                request.system.push(Block::new(rest.to_owned()));
            }
        }
        Some(Kind::Text(text)) => request.system.push(Block::new(text)),
        Some(Kind::List(blocks)) => {
            for mut fields in blocks.into_iter().filter_map(Node::into_fields) {
                fields.skip(&["type"]);
                let text = fields.text("text").unwrap_or_default();
                let cache = cache_marks::read(&mut fields, "system[].cache_control");
                context.losses.rest("system[].", fields);
                if billing(&text) {
                    context.losses.add("system[].x-anthropic-billing-header");
                } else if !text.is_empty() {
                    request.system.push(Block { seal: None, text, cache });
                }
            }
        }
        _ => {}
    }
    let mut messages = body.take("messages").ok_or(elaina_plugin::said!("no_messages").to_string())?.into_list();
    let mut summary = last_summary(&messages).map(|(at, block)| {
        messages.drain(..at);
        block
    });
    for message in messages {
        let Some(mut message) = message.into_fields() else {
            context.losses.add("messages[]");
            continue;
        };
        let role = match message.text("role").as_deref() {
            Some("assistant") => Role::Assistant,
            Some("user") => Role::User,
            Some("system") => Role::System,
            Some("developer") => Role::Developer,
            _ => {
                context.losses.add("messages[].role");
                Role::User
            }
        };
        let parts = match message.take("content").map(|n| n.kind) {
            Some(Kind::Text(text)) if !text.is_empty() => vec![Part::Text(Block::new(text))],
            Some(Kind::List(mut blocks)) => {
                if let Some(at) = summary.take() {
                    let rest = blocks.split_off(at + 1);
                    let block = parts_of(blocks.split_off(at), "messages[].content[]", context)?;
                    push(&mut request.messages, Role::User, block);
                    blocks = rest;
                }
                parts_of(blocks, "messages[].content[]", context)?
            }
            Some(Kind::Text(_)) => Vec::new(),
            _ => {
                context.losses.add("messages[].content");
                Vec::new()
            }
        };
        context.losses.rest("messages[].", message);
        push(&mut request.messages, role, parts);
    }
    for tool in body.list("tools") {
        match tool.str("type") {
            Some(kind) if elaina_plugin::search::CLAUDE_TOOLS.contains(&kind) => {
                let Some(mut fields) = tool.into_fields() else { continue };
                fields.skip(&["type"]);
                Search::read(&mut request, fields, &mut context.losses)?;
            }
            Some(kind) if kind == "web_search" || kind.starts_with("web_search_") => {
                return Err(elaina_plugin::said!("search_version", kind = kind).to_string());
            }
            _ => request.tools.extend(read_tool(tool, context)?),
        }
    }
    if let Some(mut choice) = body.fields("tool_choice") {
        request.tool_choice = match choice.text("type").as_deref() {
            Some("any") => Some(Choice::Required),
            Some("none") => Some(Choice::None),
            Some("tool") => choice.text("name").map(|name| {
                if (name == "web_search" || request.search.as_ref().is_some_and(|search| search.name == name))
                    && !request.tools.iter().any(|tool| tool.name == name)
                {
                    Choice::Search
                } else {
                    Choice::Tool(name)
                }
            }),
            Some("auto") => Some(Choice::Auto),
            _ => {
                context.lose(Field::Choice);
                Some(Choice::Auto)
            }
        };
        request.parallel = choice.take("disable_parallel_tool_use").and_then(|n| n.as_bool()).map(|off| !off);
    }
    let mut output = body.fields("output_config").unwrap_or_default();
    let effort = output.text("effort").and_then(|e| {
        let known = Effort::parse(&e);
        if known.is_none() {
            context.lose(Field::Reasoning);
        }
        known
    });
    if let Some(mut format) = output.fields("format") {
        request.format = format.take("schema").map(|schema| Format::Schema {
            name: None,
            description: None,
            schema: schema.raw.into(),
            // Claude 和 Gemini 的格式要求不按 OpenAI 严格模式的规矩写，开严格会被拒。
            strict: false,
        });
    }
    context.losses.rest("output_config.", output);
    let thinking = body.fields("thinking");
    let shown = thinking.as_ref().and_then(|t| t.0.iter().find(|(k, _)| k == "display")).and_then(|(_, v)| v.text());
    request.hide_thoughts = shown == Some("omitted");
    let kind = thinking.as_ref().and_then(|t| t.0.iter().find(|(k, _)| k == "type")).and_then(|(_, v)| v.text());
    request.reasoning = match kind {
        // `between_tools` 是不收 `disabled` 的型号关思考的写法。
        Some("disabled" | "between_tools") => Some(Reasoning { effort: Some(Effort::None), budget: None }),
        Some("enabled") => {
            let budget = thinking.and_then(|mut t| t.take("budget_tokens")).and_then(|n| n.as_u64());
            // 开了思考却既没预算也没强度的按中档。
            let effort = effort.or(budget.is_none().then_some(Effort::Medium));
            Some(Reasoning { effort, budget })
        }
        Some(_) => Some(Reasoning { effort: effort.or(Some(Effort::High)), budget: None }),
        None => effort.map(|e| Reasoning { effort: Some(e), budget: None }),
    };
    if !body.list("mcp_servers").is_empty() {
        return Err(elaina_plugin::said!("mcp_servers").to_string());
    }
    context.losses.rest("", body);
    Ok(request)
}

/// 最后一个有摘要的压缩块在第几条消息的第几块。官方接口会丢掉它之前的内容，转给别家时也照做，
/// 否则摘要和旧历史会一起发出去。`content` 是 null 的没压成，官方忽略它。从后往前找，时间 O(块数)。
fn last_summary(messages: &[Node<'_>]) -> Option<(usize, usize)> {
    messages.iter().enumerate().rev().find_map(|(at, message)| {
        let block = message.list("content").iter().rposition(|block| {
            block.str("type") == Some("compaction") && block.str("content").is_some_and(|text| !text.is_empty())
        })?;
        Some((at, block))
    })
}

fn read_tool<'a>(tool: Node<'a>, context: &mut Context<'_>) -> Result<Option<Tool<'a>>, String> {
    let Some(mut fields) = tool.into_fields() else { return Ok(None) };
    let name = fields.text("name").unwrap_or_default();
    let kind = fields.text("type").unwrap_or_default();
    // 有 type 又没有 schema 的都是 Anthropic 定义的工具，别家不认识。客户端执行的补上 schema。
    let known = custom_tools::anthropic(&kind).filter(|_| context.settings.custom_tools);
    let (description, schema) = if let Some(schema) = fields.take("input_schema") {
        (fields.text("description"), schema.raw)
    } else if let Some((description, schema)) = known {
        (Some(description.into()), schema)
    } else {
        let kind = if kind.is_empty() { name } else { kind };
        context.hosted(&kind)?;
        context.losses.add(&format!("tools[].{kind}"));
        return Ok(None);
    };
    let tool = Tool {
        name,
        namespace: None,
        description,
        schema: schema.into(),
        strict: fields.take("strict").and_then(|n| n.as_bool()).unwrap_or(false),
        form: Form::Function,
        cache: cache_marks::read(&mut fields, "tools[].cache_control"),
    };
    context.losses.rest("tools[].", fields);
    Ok(Some(tool))
}

fn parts_of<'a>(blocks: Vec<Node<'a>>, prefix: &'static str, context: &mut Context<'_>) -> Result<Vec<Part<'a>>, String> {
    let mut parts = Vec::new();
    for block in blocks {
        if let Some(part) = part(block, prefix, context)? {
            parts.push(part);
        }
    }
    Ok(parts)
}

fn part<'a>(block: Node<'a>, prefix: &'static str, context: &mut Context<'_>) -> Result<Option<Part<'a>>, String> {
    use crate::ir::unsupported;
    let inner = prefix.len() > "messages[].content[]".len();
    let history = hosted::history(&block);
    let Some(mut fields) = block.into_fields() else {
        context.losses.add(prefix);
        return Ok(None);
    };
    let kind = fields.text("type").unwrap_or_default();
    let path =
        if inner { "messages[].content[].content[].cache_control" } else { "messages[].content[].cache_control" };
    let cache = cache_marks::read(&mut fields, path);
    if let Some(text) = history {
        return Ok(Some(Part::Hosted(Block { seal: None, text: text.into(), cache }, None)));
    }
    let part = match &*kind {
        "text" => {
            let text = fields.text("text").unwrap_or_default();
            if text.is_empty() {
                return Ok(None);
            }
            Part::Text(Block { seal: None, text, cache })
        }
        // 压缩块里是明文摘要，它替下了前面的对话，丢了模型就失忆。开头这句和网关自己的摘要（forward/compact.rs）相同。
        "compaction" => match fields.text("content").filter(|text| !text.is_empty()) {
            Some(text) => Part::Text(Block {
                seal: None,
                text: format!("Context summary from earlier in this conversation:\n{text}").into(),
                cache,
            }),
            None => {
                context.losses.add(&format!("{prefix}.compaction"));
                return Ok(None);
            }
        },
        "image" | "document" => {
            let name = fields.text("title");
            let mut source = fields.fields("source").ok_or_else(unsupported)?;
            let from = source.text("type").unwrap_or_default();
            let source = match &*from {
                "base64" => Source::Data {
                    mime: source.text("media_type").ok_or_else(unsupported)?,
                    data: source.text("data").ok_or_else(unsupported)?,
                },
                "url" => Source::Url(source.text("url").ok_or_else(unsupported)?, None),
                "text" => {
                    let text = source.text("data").ok_or_else(unsupported)?;
                    return Ok(Some(Part::Text(Block { seal: None, text, cache })));
                }
                _ => return Ok(Some(Part::Missing(if kind == "image" { "image" } else { "file" }))),
            };
            Part::Media(Media { seal: None, image: kind == "image", source, name, detail: None, cache })
        }
        "thinking" => {
            let text = fields.text("thinking").unwrap_or_default();
            match fields.text("signature").filter(|s| !s.is_empty()) {
                Some(seal) => Part::Thinking(signature::read(text, seal, signature::vendor_of(protocol::MESSAGES))),
                None => Part::Thinking(Thinking { text, seal: None }),
            }
        }
        "redacted_thinking" => {
            let value = fields.text("data").unwrap_or_default();
            let vendor = signature::vendor_of(protocol::MESSAGES).into();
            Part::Thinking(Thinking { text: "".into(), seal: Some(Seal { vendor, value, redacted: true }) })
        }
        "tool_use" => {
            fields.skip(&["caller"]);
            Part::Call(Call {
                seal: None,
                id: fields.text("id").unwrap_or_default(),
                name: fields.text("name").unwrap_or_default(),
                args: fields.take("input").map_or("{}", |n| n.raw).into(),
                custom: false,
                cache,
            })
        }
        "tool_result" => {
            let content = match fields.take("content").map(|n| n.kind) {
                Some(Kind::Text(text)) => vec![Part::Text(Block::new(text))],
                Some(Kind::List(blocks)) => {
                    parts_of(blocks, "messages[].content[].content[]", context)?
                }
                _ => Vec::new(),
            };
            Part::Result(ToolResult {
                id: fields.text("tool_use_id").unwrap_or_default(),
                name: None,
                parts: content,
                failed: fields.take("is_error").and_then(|n| n.as_bool()).unwrap_or(false),
                cache,
            })
        }
        kind => {
            context.losses.add(&format!("{prefix}.{kind}"));
            return Ok(None);
        }
    };
    context.losses.rest(&format!("{prefix}."), fields);
    Ok(Some(part))
}

fn write_mark(o: &mut Object<'_>, cache: Option<Mark<'_>>) {
    if let Some(mark) = cache {
        o.raw("cache_control", mark.raw);
    }
}

fn write_text(list: &mut List<'_>, block: &Block<'_>) {
    if !block.text.is_empty() {
        list.object(|o| {
            o.str("type", "text");
            o.str("text", &block.text);
            write_mark(o, block.cache);
        });
    }
}

/// base64 解成 UTF-8 文字，不是的给 `None`。时间和空间 O(长度)。
pub(crate) fn decoded(data: &str) -> Option<String> {
    String::from_utf8(decoded_bytes(data)?).ok()
}

pub(crate) fn decoded_bytes(data: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() / 4 * 3);
    let (mut bits, mut have) = (0u32, 0u32);
    let mut padding = 0;
    for byte in data.bytes().filter(|b| !b.is_ascii_whitespace()) {
        if byte == b'=' {
            padding += 1;
            if padding > 2 {
                return None;
            }
            continue;
        }
        if padding != 0 {
            return None;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    if have == 6 || bits & ((1 << have) - 1) != 0 || padding != 0 && padding * 2 != have {
        return None;
    }
    Some(out)
}

fn write_part(list: &mut List<'_>, part: &Part<'_>, context: &mut Context<'_>) {
    match part {
        Part::Missing(_) | Part::Refusal(_) | Part::Hosted(..) => unreachable!("fit_media"),
        Part::Text(block) => write_text(list, block),
        Part::Media(media) => list.object(|o| {
            o.str("type", if media.image { "image" } else { "document" });
            o.object("source", |o| match &media.source {
                Source::Url(url, _) => {
                    o.str("type", "url");
                    o.str("url", url);
                }
                Source::Data { mime, data } => {
                    o.str("type", "base64");
                    o.str("media_type", mime);
                    o.str("data", data);
                }
            });
            if let Some(name) = media.name.as_ref().filter(|_| !media.image) {
                o.str("title", name);
            }
            write_mark(o, media.cache);
        }),
        Part::Thinking(thinking) => match thinking.own(&context.vendor).filter(|_| context.settings.signature) {
            Some(seal) if seal.redacted => list.object(|o| {
                o.str("type", "redacted_thinking");
                o.str("data", &seal.value);
            }),
            Some(seal) => list.object(|o| {
                o.str("type", "thinking");
                o.str("thinking", &thinking.text);
                o.str("signature", &seal.value);
            }),
            None if context.history.plain && carry::plain(thinking) => list.object(|o| {
                o.str("type", "thinking");
                o.str("thinking", &thinking.text);
            }),
            None => context.lose(Field::Thinking),
        },
        Part::Call(call) => list.object(|o| {
            o.str("type", "tool_use");
            o.str("id", &signature::plain_id(&call.id));
            o.str("name", &call.name);
            if call.custom {
                o.raw("input", &custom_tools::arguments(&call.args));
            } else {
                o.raw("input", object_text(&call.args));
            }
            write_mark(o, call.cache);
        }),
        Part::Result(result) => list.object(|o| {
            o.str("type", "tool_result");
            o.str("tool_use_id", &signature::plain_id(&result.id));
            o.list("content", |l| result.parts.iter().for_each(|p| write_part(l, p, context)));
            if result.failed {
                o.put("is_error", true);
            }
            write_mark(o, result.cache);
        }),
    }
}

/// 参数要是对象。模型写到一半被截断的不是，换成空对象。
pub fn object_text(args: &str) -> &str {
    let args = args.trim();
    let whole = args.starts_with('{') && serde_json::from_str::<&serde_json::value::RawValue>(args).is_ok();
    if whole { args } else { "{}" }
}

/// Anthropic 要求 schema 是写明 `type` 的对象。其余原样搬，键的次序不变。
fn write_schema(o: &mut Object<'_>, tool: &Tool<'_>) {
    let out = o.key("input_schema");
    if tool.form == Form::Custom {
        return out.push_str(custom_tools::SCHEMA);
    }
    match json::parse(tool.schema.as_bytes()).ok() {
        Some(node) if node.get("type").is_some() => out.push_str(node.raw),
        Some(Node { raw, kind: Kind::Object(fields) }) if !fields.0.is_empty() => {
            out.push_str(r#"{"type":"object","#);
            out.push_str(&raw[1..]);
        }
        _ => out.push_str(r#"{"type":"object","properties":{}}"#),
    }
}

/// Claude API 上不带 beta 头就能开快速模式的型号。出处：
/// https://platform.claude.com/docs/en/build-with-claude/fast-mode 的 Availability 和 beta headers。
const FAST_MODELS: [&str; 3] = ["claude-opus-5-5", "claude-fable-5-2", "claude-mythos-5-2"];

pub fn write(request: &Request<'_>, context: &mut Context<'_>, out: &mut String) {
    let version = models::claude(context.model);
    let minimax = models::minimax_can_disable(context.model_lower);
    let adaptive = context.adaptive();
    let modern = version.is_some_and(|v| v >= (4, 7));
    // 客户端没给上限：渠道写了的优先，再是价表里这个模型的，最后是插件设置。
    let most = match context.about.output {
        output if output > 0 && context.quirks.get("max_tokens").is_none() => output.into(),
        _ => context.max_tokens(),
    };
    let mut max_tokens = request.max_tokens.unwrap_or(most);
    // Chat 转换给 Opus 4.6 写 fast 时，转发层在最终正文上检查并补快速模式协议头。
    let beta_fast = context.client == elaina_plugin::protocol::CHAT
        && context.model.rsplit('/').next() == Some("claude-opus-4-6");
    let fast = matches!(request.tier.as_deref(), Some("priority" | "fast"))
        && (beta_fast || FAST_MODELS.iter().any(|name| context.model.contains(name)));
    let forced = matches!(request.tool_choice, Some(Choice::Required | Choice::Tool(_) | Choice::Search))
        && (!request.tools.is_empty() || request.search.is_some());
    let mut thinks = request.reasoning.filter(|r| !r.off());
    // 强度由模型定时旧款给最低预算，上限装不下它加回答就不开。
    let least = if thinks.is_some_and(|r| r.auto()) { MIN_BUDGET + ANSWER } else { MIN_BUDGET + 1 };
    let too_small = request.max_tokens.is_some_and(|limit| limit < least);
    if thinks.is_some() && !adaptive && (too_small || forced || !context.history.plain && bare_tools(request, context)) {
        // 旧款不许同时强制工具，也要求带工具的那一轮以自己签名的推理开头。
        thinks = None;
        context.lose(Field::Reasoning);
    }
    json::object(out, |o| {
        o.str("model", context.model);
        if fast {
            o.str("speed", "fast");
        }
        if !request.tools.is_empty() || request.search.is_some() {
            o.list("tools", |l| {
                for tool in &request.tools {
                    l.object(|o| {
                        o.str("name", &tool.name);
                        if tool.form == Form::Custom {
                            o.str("description", &custom_tools::description(tool));
                        } else if let Some(text) = &tool.description {
                            o.str("description", text);
                        }
                        write_schema(o, tool);
                        if tool.strict {
                            o.put("strict", true);
                        }
                        write_mark(o, tool.cache);
                    });
                }
                if let Some(search) = &request.search {
                    search.write_claude(l);
                }
            });
            o.object("tool_choice", |o| {
                match &request.tool_choice {
                    None | Some(Choice::Auto) => o.str("type", "auto"),
                    Some(Choice::None) => o.str("type", "none"),
                    Some(Choice::Required) => o.str("type", "any"),
                    Some(Choice::Search) => {
                        o.str("type", "tool");
                        o.str("name", "web_search");
                    }
                    Some(Choice::Tool(name)) => {
                        o.str("type", "tool");
                        o.str("name", name);
                    }
                }
                if request.parallel == Some(false) && !matches!(request.tool_choice, Some(Choice::None)) {
                    o.put("disable_parallel_tool_use", true);
                }
            });
        }
        if !request.system.is_empty() {
            o.list("system", |l| request.system.iter().for_each(|b| write_text(l, b)));
        }
        o.list("messages", |l| {
            for message in &request.messages {
                let mut blocks = String::new();
                json::list(&mut blocks, |l| message.parts.iter().for_each(|p| write_part(l, p, context)));
                let thought = |p: &Part<'_>| {
                    matches!(p, Part::Thinking(t) if context.settings.signature && t.own(&context.vendor).is_some()
                        || context.history.plain && carry::plain(t))
                };
                let pad = context.history.pad(message.parts.iter().any(|p| matches!(p, Part::Call(_))));
                if pad && message.role == Role::Assistant && blocks != "[]" && !message.parts.iter().any(thought) {
                    blocks.insert_str(1, r#"{"type":"thinking","thinking":""},"#);
                    context.padded = true;
                }
                if blocks != "[]" {
                    l.object(|o| {
                        o.str("role", message.role.name());
                        o.raw("content", &blocks);
                    });
                }
            }
        });
        let mut effort = None;
        let off = request.reasoning.is_some_and(|r| r.off());
        match thinks {
            Some(reasoning) if adaptive => {
                o.object("thinking", |o| {
                    o.str("type", "adaptive");
                    // 4.7 起默认不给推理文字。
                    if modern {
                        o.str("display", if request.hide_thoughts { "omitted" } else { "summarized" });
                    }
                });
                effort = reasoning.effort();
            }
            Some(reasoning) => {
                // Claude 的档位比 Gemini 的宽，照 AxonHub。
                let mut budget = reasoning
                    .budget
                    .unwrap_or(match reasoning.effort {
                        Some(Effort::None | Effort::Minimal | Effort::Low) => 5000,
                        Some(Effort::Medium) => 15_000,
                        // 强度由模型定，照 CLIProxyAPI 给最低预算。
                        None => MIN_BUDGET,
                        Some(Effort::High | Effort::Xhigh | Effort::Max) => 30_000,
                    })
                    .max(MIN_BUDGET);
                if request.max_tokens.is_none() {
                    let cap = match context.about.output {
                        0 => models::claude_output(context.model),
                        output => output.into(),
                    };
                    budget = budget.min(cap.saturating_sub(ANSWER)).max(MIN_BUDGET);
                    if max_tokens <= budget {
                        max_tokens = budget + ANSWER;
                    }
                } else if max_tokens <= budget {
                    // 上限不动，尽量给回答留 4096。能开思考时至少留 1 个回答 token。
                    budget = max_tokens.saturating_sub(ANSWER).max(MIN_BUDGET);
                    context.lose(Field::Reasoning);
                }
                o.object("thinking", |o| {
                    o.str("type", "enabled");
                    o.put("budget_tokens", budget);
                });
            }
            None if off && minimax.is_some() => {
                if minimax == Some(true) && context.about.thinks != about::ALWAYS_THINKING {
                    o.object("thinking", |o| o.str("type", "disabled"));
                } else {
                    context.lose(Field::Reasoning);
                }
            }
            // 5 代起多数型号关不掉推理，只能用最低一档。
            None if off && context.about.wire & about::BETWEEN_TOOLS != 0 => {
                o.object("thinking", |o| o.str("type", "between_tools"));
            }
            None if off && (context.about.thinks == about::ALWAYS_THINKING || version.is_some_and(|v| v >= (5, 0))) => {
                effort = Some(context.floor);
                context.lose(Field::Reasoning);
            }
            None if off && (version.is_some() || context.vendor == "deepseek" || context.model_lower.contains("deepseek")) => {
                o.object("thinking", |o| o.str("type", "disabled"));
            }
            None if off => context.lose(Field::Reasoning),
            None => {}
        }
        o.put("max_tokens", max_tokens);
        sampling(o, request, context, version, thinks.is_some());
        if !request.stop.is_empty() {
            o.list("stop_sequences", |l| request.stop.iter().for_each(|s| l.str(s)));
        }
        let schema = match &request.format {
            Some(Format::Schema { schema, .. }) => Some(schema),
            Some(Format::Json) => {
                context.lose(Field::Format);
                None
            }
            None => None,
        };
        if effort.is_some() || schema.is_some() {
            o.object("output_config", |o| {
                if let Some(effort) = effort {
                    o.str(
                        "effort",
                        context.send(match effort {
                            Effort::None | Effort::Minimal | Effort::Low => "low",
                            Effort::Medium => "medium",
                            Effort::High => "high",
                            Effort::Xhigh if modern => "xhigh",
                            Effort::Xhigh | Effort::Max => "max",
                        }),
                    );
                }
                if let Some(schema) = schema {
                    o.object("format", |o| {
                        o.str("type", "json_schema");
                        o.raw("schema", schema);
                    });
                }
            });
        }
        if let Some(user) = request.cache_key.as_ref().or(request.user.as_ref()) {
            o.object("metadata", |o| o.str("user_id", user));
        }
        if let Some(mark) = request.cache {
            o.raw("cache_control", mark.raw);
        }
        if context.stream {
            o.put("stream", true);
        }
    });
    for (dropped, field) in [
        (request.verbosity.is_some(), Field::Verbosity),
        (request.seed.is_some(), Field::Seed),
        (request.presence_penalty.is_some(), Field::PresencePenalty),
        (request.frequency_penalty.is_some(), Field::FrequencyPenalty),
    ] {
        if dropped {
            context.lose(field);
        }
    }
    if request.tier.is_some() && !fast {
        context.lose(Field::Tier);
    }
}

/// 采样参数。Anthropic 的上限是 1，超出的截到 1；推理打开时和新款都不收。不做任何换算。
fn sampling(
    o: &mut Object<'_>,
    request: &Request<'_>,
    context: &mut Context<'_>,
    version: Option<(u32, u32)>,
    thinks: bool,
) {
    let closed = thinks || version.is_some_and(|v| v >= (4, 7));
    if let Some(raw) = request.temperature {
        let value: f64 = raw.parse().unwrap_or(1.0);
        if closed {
            if value != 1.0 {
                context.lose(Field::Temperature);
            }
        } else if value > 1.0 {
            o.put("temperature", 1);
            context.lose(Field::Temperature);
        } else {
            o.raw("temperature", raw);
        }
    }
    if let Some(raw) = request.top_p {
        // Claude 不许两个一起给。
        if closed || version.is_some() && request.temperature.is_some() {
            if raw.parse::<f64>() != Ok(1.0) {
                context.lose(Field::TopP);
            }
        } else {
            o.raw("top_p", raw);
        }
    }
    if let Some(raw) = request.top_k {
        if closed { context.lose(Field::TopK) } else { o.raw("top_k", raw) }
    }
}

/// 最后一条助手消息调用了工具，却没有这家自己签名的推理。
fn bare_tools(request: &Request<'_>, context: &Context<'_>) -> bool {
    let last = request.messages.iter().rev().find(|m| m.role == Role::Assistant);
    last.is_some_and(|m| {
        let own = |p: &Part<'_>| matches!(p, Part::Thinking(t) if t.own(&context.vendor).is_some());
        m.parts.iter().any(|p| matches!(p, Part::Call(_))) && !(context.settings.signature && m.parts.iter().any(own))
    })
}

fn usage_of(node: &Node<'_>) -> Usage {
    let (cache_read, cache_write) =
        (node.number("cache_read_input_tokens"), node.number("cache_creation_input_tokens"));
    Usage {
        input: node.number("input_tokens") + cache_read + cache_write,
        output: node.number("output_tokens"),
        cache_read,
        cache_write,
        reasoning: node.at(&["output_tokens_details", "thinking_tokens"]).and_then(Node::as_u64).unwrap_or(0),
        ..Usage::default()
    }
}

fn write_usage(o: &mut Object<'_>, usage: &Usage) {
    o.object("usage", |o| {
        o.put("input_tokens", usage.input.saturating_sub(usage.cache_read + usage.cache_write));
        o.put("cache_creation_input_tokens", usage.cache_write);
        o.put("cache_read_input_tokens", usage.cache_read);
        o.put("output_tokens", usage.output);
    });
}

fn stop_at(data: &Node<'_>, reason: &str, flow: &mut Flow) -> bool {
    if reason == "refusal" && let Some(details) = data.get("stop_details") {
        if let Some(text) = details.str("explanation") {
            flow.refusal(text);
        }
        if details.str("category").is_some() {
            flow.losses.add("response.stop_details.category");
        }
    }
    let stop = match reason {
        "pause_turn" => Stop::Pause,
        "max_tokens" | "model_context_window_exceeded" => Stop::MaxTokens,
        "tool_use" => Stop::ToolUse,
        "stop_sequence" => Stop::Sequence,
        "refusal" => Stop::Refusal,
        _ => Stop::End,
    };
    flow.stop(stop);
    stop == Stop::Pause
}

fn stop_text(stop: Stop) -> &'static str {
    match stop {
        Stop::End => "end_turn",
        Stop::MaxTokens => "max_tokens",
        Stop::ToolUse => "tool_use",
        Stop::Sequence => "stop_sequence",
        Stop::Refusal => "refusal",
        Stop::Pause => "pause_turn",
    }
}

fn message_of<'n>(node: &'n Node<'_>) -> &'n str {
    chat::message_of(node).or_else(|| node.str("message")).unwrap_or("The upstream reported an error without a reason")
}

/// 读 Anthropic 的响应。
#[derive(Default)]
pub struct Upstream {
    searches: search::Claude,
    paused: bool,
    /// 流里的块编号就是工具调用的编号，只有它是工具时才有结束。
    tools: HashSet<u64>,
    /// 签名可能分几段到，块结束时一起封。
    signature: String,
}

/// 只带网页引用；指向请求里文档的那些没有网址。
fn cite(citation: &Node<'_>, flow: &mut Flow) {
    match Cite::read(citation) {
        Some(cite) => flow.cite(cite),
        None => flow.losses.add("response.content[].citations"),
    }
}

impl Upstream {
    fn block(&mut self, index: u64, block: &Node<'_>, flow: &mut Flow) {
        match block.str("type").unwrap_or_default() {
            "server_tool_use" if block.str("name") == Some("web_search") => self.searches.start(index, block, flow),
            "web_search_tool_result" => self.searches.result(block, flow),
            "tool_use" => {
                self.tools.insert(index);
                flow.call(index, block.str("id").unwrap_or_default(), block.str("name").unwrap_or_default());
            }
            "thinking" => {
                flow.thinking(block.str("thinking").unwrap_or_default());
                flow.seal(block.str("signature").unwrap_or_default(), false);
            }
            "redacted_thinking" => flow.seal(block.str("data").unwrap_or_default(), true),
            "text" => {
                flow.text_boundary();
                flow.text(block.str("text").unwrap_or_default());
                for citation in block.list("citations") {
                    cite(citation, flow);
                }
            }
            kind => flow.losses.add(&format!("response.content[].{kind}")),
        }
    }
}

impl Reader for Upstream {
    fn event(&mut self, name: &str, data: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        match data.str("type").unwrap_or(name) {
            "message_start" => {
                if let Some(message) = data.get("message") {
                    if let Some(usage) = message.get("usage") {
                        flow.usage.merge(usage_of(usage));
                    }
                    flow.start(message.str("id").unwrap_or_default(), message.str("model").unwrap_or_default());
                }
            }
            "content_block_start" => {
                if let Some(block) = data.get("content_block") {
                    self.block(data.number("index"), block, flow);
                }
            }
            "content_block_delta" => {
                let Some(delta) = data.get("delta") else { return Ok(()) };
                match delta.str("type").unwrap_or_default() {
                    "text_delta" => flow.text(delta.str("text").unwrap_or_default()),
                    "citations_delta" => {
                        if let Some(citation) = delta.get("citation") {
                            cite(citation, flow);
                        }
                    }
                    "thinking_delta" => flow.thinking(delta.str("thinking").unwrap_or_default()),
                    "signature_delta" => self.signature.push_str(delta.str("signature").unwrap_or_default()),
                    "input_json_delta" => {
                        // 服务端工具（联网搜索）的输入也走这个事件，它不是要客户端执行的调用。
                        let index = data.number("index");
                        let text = delta.str("partial_json").unwrap_or_default();
                        if self.tools.contains(&index) {
                            flow.args(index, text)?;
                        } else {
                            self.searches.delta(index, text, flow);
                        }
                    }
                    kind => flow.losses.add(&format!("event:{kind}")),
                }
            }
            "content_block_stop" => {
                let index = data.number("index");
                self.searches.end(index)?;
                flow.seal(&std::mem::take(&mut self.signature), false);
                if self.tools.contains(&index) {
                    flow.call_end(index);
                }
            }
            "message_delta" => {
                if let Some(usage) = data.get("usage") {
                    flow.usage.merge(usage_of(usage));
                }
                if let Some(delta) = data.get("delta") && let Some(reason) = delta.str("stop_reason") {
                    self.paused |= stop_at(delta, reason, flow);
                }
            }
            "message_stop" => {
                self.done(flow);
                flow.finish();
            }
            "error" => {
                flow.code_from(data);
                flow.fail(message_of(data));
            }
            "ping" => {}
            kind => flow.losses.add(&format!("event:{kind}")),
        }
        Ok(())
    }

    fn body(&mut self, data: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        if data.get("error").is_some() || !matches!(data.get("content").map(|n| &n.kind), Some(Kind::List(_))) {
            return Err(message_of(data).to_owned());
        }
        flow.start(data.str("id").unwrap_or_default(), data.str("model").unwrap_or_default());
        for (index, block) in (0..).zip(data.list("content")) {
            self.block(index, block, flow);
            if block.str("type") == Some("tool_use") {
                flow.args(index, block.get("input").map_or("{}", |n| n.raw))?;
                flow.call_end(index);
            }
        }
        if let Some(usage) = data.get("usage") {
            flow.usage.merge(usage_of(usage));
        }
        let stop = data.str("stop_reason").unwrap_or_default();

        self.paused |= stop_at(data, stop, flow);
        self.done(flow);
        flow.finish();
        Ok(())
    }

    fn done(&mut self, flow: &mut Flow) {
        self.searches.finish(flow, self.paused);
    }
}

#[derive(PartialEq)]
enum Opened {
    Text,
    Thinking,
    Tool,
}

/// 写给 Messages 客户端的流。
pub struct Client {
    ids: Ids,
    index: u32,
    open: Option<Opened>,
}

impl Client {
    pub fn new(ids: Ids) -> Client {
        Client { ids, index: 0, open: None }
    }

    fn close(&mut self, out: &mut String) {
        if self.open.take().is_some() {
            sse(out, "content_block_stop", |o| o.put("index", self.index));
            self.index += 1;
        }
    }

    fn open(&mut self, kind: Opened, out: &mut String, fill: impl FnOnce(&mut Object<'_>)) {
        self.close(out);
        sse(out, "content_block_start", |o| {
            o.put("index", self.index);
            o.object("content_block", fill);
        });
        self.open = Some(kind);
    }

    fn delta(&self, kind: &str, key: &str, text: &str, out: &mut String) {
        sse(out, "content_block_delta", |o| {
            o.put("index", self.index);
            o.object("delta", |o| {
                o.str("type", kind);
                o.str(key, text);
            });
        });
    }

    fn open_thinking(&mut self, out: &mut String) {
        if self.open != Some(Opened::Thinking) {
            self.open(Opened::Thinking, out, |o| {
                o.str("type", "thinking");
                o.str("thinking", "");
                o.str("signature", "");
            });
        }
    }
}

impl Write for Client {
    fn start(&mut self, id: &str, model: &str, out: &mut String) {
        let id = if id.starts_with("msg_") { id.to_owned() } else { self.ids.next("msg_") };
        sse(out, "message_start", |o| {
            o.object("message", |o| {
                head(o, &id, model);
                o.raw("content", "[]");
                o.raw("stop_reason", "null");
                o.raw("stop_sequence", "null");
                write_usage(o, &Usage::default());
            });
        });
    }

    /// 链接单独一个正文块，见 `images`。
    fn image(&mut self, link: &str, out: &mut String) {
        self.close(out);
        self.text(link, out);
        self.close(out);
    }

    fn text(&mut self, text: &str, out: &mut String) {
        if self.open != Some(Opened::Text) {
            self.open(Opened::Text, out, |o| {
                o.str("type", "text");
                o.str("text", "");
            });
        }
        self.delta("text_delta", "text", text, out);
    }

    fn text_boundary(&mut self, out: &mut String) {
        if self.open == Some(Opened::Text) {
            self.close(out);
        }
    }

    fn cite(&mut self, cite: &Cite, out: &mut String) {
        if self.open != Some(Opened::Text) {
            self.text("", out);
        }
        sse(out, "content_block_delta", |o| {
            o.put("index", self.index);
            o.object("delta", |o| {
                o.str("type", "citations_delta");
                o.object("citation", |o| search::citation(o, cite));
            });
        });
    }

    fn thinking(&mut self, text: &str, out: &mut String) {
        self.open_thinking(out);
        self.delta("thinking_delta", "thinking", text, out);
    }

    fn seal(&mut self, seal: Option<&str>, out: &mut String) {
        if let Some(seal) = seal {
            self.open_thinking(out);
            self.delta("signature_delta", "signature", seal, out);
        }
        self.close(out);
    }

    fn call(&mut self, id: &str, name: &str, origin: Option<&Name>, out: &mut String) {
        let id = self.ids.or_new(id, "toolu_");
        self.open(Opened::Tool, out, |o| {
            o.str("type", "tool_use");
            o.str("id", &id);
            o.str("name", origin.map_or(name, |n| &n.name));
            o.raw("input", "{}");
        });
    }

    fn args(&mut self, text: &str, out: &mut String) {
        self.delta("input_json_delta", "partial_json", text, out);
    }

    fn searched(&mut self, found: &Searched, out: &mut String) {
        self.open(Opened::Tool, out, |o| {
            search::use_head(o, found);
            o.raw("input", "{}");
        });
        let mut input = String::new();
        json::object(&mut input, |o| search::input(o, found));
        self.delta("input_json_delta", "partial_json", &input, out);
        self.open(Opened::Tool, out, |o| search::result_block(o, found));
        self.close(out);
    }

    fn call_end(&mut self, out: &mut String) {
        self.close(out);
    }

    fn finish(&mut self, stop: Stop, usage: &Usage, out: &mut String) {
        self.close(out);
        sse(out, "message_delta", |o| {
            o.object("delta", |o| {
                o.str("stop_reason", stop_text(stop));
                o.raw("stop_sequence", "null");
            });
            write_usage(o, usage);
        });
        sse(out, "message_stop", |_| {});
    }

    fn error(&mut self, message: &str, code: &str, out: &mut String) {
        error(message, code, out);
    }
}

pub fn error(message: &str, code: &str, out: &mut String) {
    sse(out, "error", |o| {
        o.object("error", |o| {
            let kind = match status_of_code(code) {
                429 => "rate_limit_error",
                400 => "invalid_request_error",
                503 => "overloaded_error",
                _ => "api_error",
            };
            o.str("type", kind);
            o.str("message", message);
        });
    });
}

fn head(o: &mut Object<'_>, id: &str, model: &str) {
    o.str("id", id);
    o.str("type", "message");
    o.str("role", "assistant");
    o.str("model", model);
}

/// 写给 Messages 客户端的整个响应。
pub fn answer(answer: &Answer, ids: &mut Ids, out: &mut String) {
    let refusal = answer.refusal();
    json::object(out, |o| {
        let id = if answer.id.starts_with("msg_") { answer.id.clone() } else { ids.next("msg_") };
        head(o, &id, &answer.model);
        o.list("content", |l| {
            for piece in &answer.pieces {
                if let Piece::Refusal(_) = piece {
                    continue;
                }
                if let Piece::Search(found) = piece {
                    l.object(|o| {
                        search::use_head(o, found);
                        o.object("input", |o| search::input(o, found));
                    });
                    l.object(|o| search::result_block(o, found));
                    continue;
                }
                l.object(|o| match piece {
                    Piece::Text(text, range) => {
                        o.str("type", "text");
                        o.str("text", text);
                        if !range.is_empty() {
                            o.list("citations", |l| {
                                for cite in &answer.cites[range.clone()] {
                                    l.object(|o| search::citation(o, cite));
                                }
                            });
                        }
                    }
                    // 图已经变成链接文字，单独一块：下一轮靠整块认出它。
                    Piece::Image(link) => {
                        o.str("type", "text");
                        o.str("text", link);
                    }
                    Piece::Search(_) | Piece::Refusal(_) => {}
                    Piece::Thinking { text, seal } => {
                        o.str("type", "thinking");
                        o.str("thinking", text);
                        o.str("signature", seal.as_deref().unwrap_or_default());
                    }
                    Piece::Call { id, name, args, .. } => {
                        o.str("type", "tool_use");
                        o.str("id", id);
                        o.str("name", name);
                        o.raw("input", object_text(args));
                    }
                });
            }
        });
        let stop = if refusal.is_some() { Stop::Refusal } else { answer.stop };
        o.str("stop_reason", stop_text(stop));
        if let Some(refusal) = &refusal {
            o.object("stop_details", |o| {
                o.str("type", "refusal");
                o.str("explanation", refusal);
            });
        }
        o.raw("stop_sequence", "null");
        write_usage(o, &answer.usage);
    });
}

/// 给没有名字的文件一个名字，OpenAI 要求必填。
pub fn file_name<'m>(media: &'m Media<'_>) -> Text<'m> {
    match &media.name {
        Some(name) => (&**name).into(),
        None => "file.pdf".into(),
    }
}
