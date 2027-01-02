//! OpenAI Responses，Codex 用的协议。
//! 移植自 pansy `proto/responses.rs`（MIT，提交 2c32011）。自定义工具的输入改成边到边写，
//! 补了 MCP 工具分组、工具返回的图片、结构化输出和丢失报告。
use std::collections::{HashMap, HashSet, VecDeque};

use elaina_plugin::{mark, protocol};

use crate::custom_tools::Form;
use crate::flow::{Answer, Cite, Flow, Ids, Piece, Reader, SearchStatus, Writer as Write, data_url, now};
use crate::ir::{
    Block, Call, Choice, Effort, Field, Format, Media, Message, Part, Reasoning, Request, Role, Source, Stop, Text,
    Thinking, Tool, ToolResult, Usage, joined, push, source_of, write_url,
};
use crate::json::{self, Fields, Kind, List, Node, Object, sse};
use crate::names::{Name, qualified, space};
use crate::hosted;
use crate::search::{self, Search};
use crate::{Context, carry, chat, custom_tools, logprobs, messages, models, signature};

pub fn read<'a>(body: Node<'a>, context: &mut Context<'_>) -> Result<Request<'a>, String> {
    let mut body = body.into_fields().ok_or(elaina_plugin::said!("not_object").to_string())?;
    for key in ["previous_response_id", "conversation", "prompt"] {
        if body.take(key).is_some() {
            return Err(elaina_plugin::said!("stored_chat", key = key).to_string());
        }
    }
    if body.0.iter().any(|(key, value)| key.as_ref() == "context_management" && match &value.kind {
        Kind::Null | Kind::Bool(false) => false,
        Kind::List(items) => !items.is_empty(),
        Kind::Object(fields) => !fields.0.is_empty(),
        _ => true,
    }) {
        return Err(elaina_plugin::said!("compact_responses").to_string());
    }
    body.skip(&["model", "stream", "stream_options", "store"]);
    let include_scores = match body.take("include").map(|field| field.kind) {
        Some(Kind::List(fields)) => fields.iter().any(|field| field.text() == Some(logprobs::INCLUDE)),
        None => false,
        _ => return Err("Responses include must be an array".to_owned()),
    };
    let top = body.take("top_logprobs").as_ref().map(logprobs::count).transpose()?;
    let tool_limit = body.take("max_tool_calls").as_ref().map(search::limit).transpose()?;
    let mut request = Request {
        max_tokens: body.take("max_output_tokens").and_then(|n| n.as_u64()),
        temperature: body.take("temperature").map(|n| n.raw),
        top_p: body.take("top_p").map(|n| n.raw),
        parallel: body.take("parallel_tool_calls").and_then(|n| n.as_bool()),
        tier: body.text("service_tier"),
        logprobs: top.or_else(|| include_scores.then_some(0)),
        ..Request::default()
    };
    request.cache_key = body.text("prompt_cache_key");
    request.user = body.text("user");
    if let Some(text) = body.text("instructions").filter(|t| !t.is_empty()) {
        request.system.push(Block::new(text));
    }
    if let Some(mut reasoning) = body.fields("reasoning") {
        let effort = reasoning.text("effort").and_then(|e| {
            let known = Effort::parse(&e);
            if known.is_none() {
                context.lose(Field::Reasoning);
            }
            known
        });
        // 只要了摘要也是要看思考。
        let shown = ["summary", "generate_summary"].map(|key| reasoning.text(key).is_some_and(|s| s != "none")).contains(&true);
        context.losses.rest("reasoning.", reasoning);
        request.reasoning = Reasoning::read(effort, None, shown);
    }
    if let Some(mut text) = body.fields("text") {
        request.verbosity = text.text("verbosity");
        if let Some(mut format) = text.fields("format") {
            request.format = match format.text("type").as_deref() {
                Some("json_object") => Some(Format::Json),
                Some("json_schema") => chat::read_format(format),
                _ => None,
            };
        }
        context.losses.rest("text.", text);
    }
    // 历史里搜出来的工具接在后面，声明过的次序不变。
    read_tools(body.list("tools"), &mut request, context, "tools")?;
    if let Some(limit) = tool_limit {
        if let Some(search) = &mut request.search {
            search.max_uses = Some(search.max_uses.map_or(limit, |per_tool| per_tool.min(limit)));
        } else {
            context.losses.add("max_tool_calls");
        }
    }
    match body.take("input").map(|n| n.kind) {
        Some(Kind::Text(text)) => push(&mut request.messages, Role::User, vec![Part::Text(Block::new(text))]),
        Some(Kind::List(items)) => {
            for item in items.into_iter().filter_map(Node::into_fields) {
                read_item(item, &mut request, context)?;
            }
        }
        _ => return Err(elaina_plugin::said!("no_input").to_string()),
    }
    // 同一个工具会被搜出来好几次；Codex 切模型后还会在 tools 和 additional_tools 的 functions 组里各声明一次。
    // 先声明的留下（顶层 tools 在前），同 CLIProxyAPI、sub2api。
    let mut seen = HashSet::new();
    request.tools.retain(|tool| seen.insert((space(tool.namespace.as_deref()).map(str::to_owned), tool.name.clone())));
    request.tool_choice = body.take("tool_choice").map(|node| chat::allowed(node, &mut request)).transpose()?.flatten();
    context.losses.rest("", body);
    Ok(request)
}

fn read_tools<'a>(
    tools: Vec<Node<'a>>, request: &mut Request<'a>, context: &mut Context<'_>, path: &str,
) -> Result<(), String> {
    for mut tool in tools.into_iter().filter_map(Node::into_fields) {
        if tool.0.iter().any(|(k, v)| k == "type" && v.text() == Some("namespace")) {
            let space = tool.text("name").unwrap_or_default();
            for inner in tool.list("tools").into_iter().filter_map(Node::into_fields) {
                read_tool(inner, Some(space.clone()), request, context, path)?;
            }
        } else {
            read_tool(tool, None, request, context, path)?;
        }
    }
    Ok(())
}

fn read_tool<'a>(
    mut tool: Fields<'a>,
    namespace: Option<Text<'a>>,
    request: &mut Request<'a>,
    context: &mut Context<'_>,
    path: &str,
) -> Result<(), String> {
    let kind = tool.text("type").unwrap_or_default();
    if kind == "web_search" || kind.starts_with("web_search_") {
        if path != "tools" || namespace.is_some() {
            context.losses.add(&format!("{path}[].{kind}"));
            return Ok(());
        }
        if elaina_plugin::search::responses_tool(&kind) {
            return Search::read(request, tool, &mut context.losses);
        }
        return Err(elaina_plugin::said!("search_version", kind = kind.as_ref()).to_string());
    }
    let form = Form::of_tool(&kind, &tool).filter(|f| *f == Form::Function || context.settings.custom_tools);
    let Some(form) = form else {
        let name = if kind == "custom" { tool.text("name").unwrap_or_default() } else { kind };
        context.hosted(&name)?;
        context.losses.add(&format!("tools[].{name}"));
        return Ok(());
    };
    let name = tool.text("name").unwrap_or(form.name().into());
    let (description, schema) = match form.documented() {
        Some((description, schema)) => (Some(description.into()), schema),
        None => {
            let schema = tool.take(if form == Form::Custom { "format" } else { "parameters" });
            (tool.text("description"), schema.map_or("", |n| n.raw))
        }
    };
    let strict = tool.take("strict").and_then(|n| n.as_bool()).unwrap_or(false);
    request.tools.push(Tool { name, namespace, description, schema: schema.into(), strict, form, cache: None });
    tool.skip(&["execution"]);
    if let Some(mut place) = tool.fields("environment") {
        place.skip(&["type"]);
        context.losses.rest("tools[].environment.", place);
    }
    context.losses.rest("tools[].", tool);
    Ok(())
}

fn read_item<'a>(mut item: Fields<'a>, request: &mut Request<'a>, context: &mut Context<'_>) -> Result<(), String> {
    let kind = item.text("type").unwrap_or("message".into());
    let (own, status) = (item.text("id"), item.text("status"));
    if kind.starts_with("tool_search_") && item.text("execution").as_deref() != Some("client") {
        // 原厂自己搜的。搜出来的工具本来就在 tools 里。
        context.losses.add(&format!("input[].{kind}"));
        return Ok(());
    }
    let (role, parts) = match &*kind {
        "message" => {
            let role = item.text("role").unwrap_or_default();
            let parts = crate::ir::content_parts(item.take("content"), |n| content_part(n, context))?;
            match &*role {
                "system" => (Role::System, parts),
                "developer" => (Role::Developer, parts),
                "assistant" => (Role::Assistant, parts),
                _ => (Role::User, parts),
            }
        }
        "image_generation_call" => {
            let part = match item.text("result").filter(|s| !s.is_empty()) {
                Some(data) => {
                    let mime = match item.text("output_format").as_deref() {
                        Some("jpeg" | "jpg") => "image/jpeg",
                        Some("webp") => "image/webp",
                        _ => "image/png",
                    };
                    let source = Source::Data { mime: mime.into(), data };
                    Part::Media(Media { seal: None, image: true, source, name: None, detail: None, cache: None })
                }
                None => Part::Missing("image"),
            };
            (Role::Assistant, vec![part])
        }
        "input_image" | "input_file" => {
            item.insert("type".into(), Node { raw: "", kind: Kind::Text(kind.clone()) });
            let node = Node { raw: "", kind: Kind::Object(item) };
            let missing = if kind == "input_image" { "image" } else { "file" };
            let part = content_part(node, context).unwrap_or(Part::Missing(missing));
            push(&mut request.messages, Role::User, vec![part]);
            return Ok(());
        }
        "function_call" | "custom_tool_call" | "local_shell_call" | "shell_call" | "apply_patch_call"
        | "tool_search_call" => {
            let form = Form::of_call(&kind);
            let space = item.text("namespace");
            let args = item.take(form.key()).map(|n| match n.kind {
                Kind::Text(text) => text,
                _ if form.streams() => n.raw.into(),
                _ => form.arguments(n),
            });
            item.skip(&["environment", "caller", "created_by"]);
            let call = Call {
                seal: None,
                id: item.text("call_id").or(own).unwrap_or_default(),
                name: qualified(space.as_deref(), item.text("name").unwrap_or(form.name().into())),
                args: args.unwrap_or_default(),
                custom: form == Form::Custom,
                cache: None,
            };
            (Role::Assistant, vec![Part::Call(call)])
        }
        "function_call_output"
        | "custom_tool_call_output"
        | "local_shell_call_output"
        | "shell_call_output"
        | "apply_patch_call_output" => {
            let named = item.text("name").is_some_and(|n| {
                n.starts_with("codex_apps_")
                    || ["automation_update", "create_thread", "goal_objective", "send_message_to_thread"].contains(&&*n)
            });
            item.skip(&["max_output_length", "caller", "created_by"]);
            let parts = match item.take("output") {
                Some(Node { kind: Kind::Object(_), raw }) => vec![Part::Text(Block::new(raw))],
                // 每条命令的 stdout、stderr 和退出码。
                Some(Node { raw, .. }) if kind == "shell_call_output" => vec![Part::Text(Block::new(raw))],
                Some(output) => crate::ir::content_parts(Some(output), |n| content_part(n, context))?,
                None if kind == "apply_patch_call_output" => {
                    vec![Part::Text(Block::new(status.clone().unwrap_or("completed".into())))]
                }
                None => Vec::new(),
            };
            let call = item.text("call_id").filter(|id| !id.trim().is_empty());
            // Codex Desktop 启动时发的几项（名单同 AxonHub）只有工具名、没有调用编号，HTTP 接口不收，按用户文字传。
            if call.is_none() && named {
                (Role::User, parts)
            } else {
                let id = call.or(own).unwrap_or_default();
                let failed = kind == "apply_patch_call_output" && status.as_deref() == Some("failed");
                (Role::User, vec![Part::Result(ToolResult { id, name: None, parts, failed, cache: None })])
            }
        }
        // 搜到的工具从这一轮起可以用。
        "tool_search_output" => {
            let from = request.tools.len();
            read_tools(item.list("tools"), request, context, "input[].tools")?;
            let names: Vec<Text<'a>> = request.tools[from..]
                .iter()
                .map(|tool| qualified(tool.namespace.as_deref(), tool.name.clone()))
                .collect();
            let found =
                if names.is_empty() { "No tools found.".into() } else { format!("Found tools: {}", names.join(", ")) };
            let id = item.text("call_id").unwrap_or_default();
            let parts = vec![Part::Text(Block::new(found))];
            (Role::User, vec![Part::Result(ToolResult { id, name: None, parts, failed: false, cache: None })])
        }
        // Codex 对有的模型把工具放在这里，不放在 tools 里。
        "additional_tools" => {
            read_tools(item.list("tools"), request, context, "input[].tools")?;
            item.skip(&["role"]);
            (Role::User, Vec::new())
        }
        // Codex 多代理 v2 派给子代理的任务或子代理的回复：信封在 input_text，正文在 encrypted_content。
        // 第三方上游给的是明文，接在信封后面拼成一条用户消息（同 sub2api、CLIProxyAPI）；官方密文别家打不开，记丢失。
        "agent_message" => {
            let mut texts: Vec<Text<'a>> = Vec::new();
            for mut part in item.list("content").into_iter().filter_map(Node::into_fields) {
                let kind = part.text("type").unwrap_or_default();
                let text = match &*kind {
                    "input_text" | "output_text" | "text" => part.text("text"),
                    "encrypted_content" => part.text("encrypted_content").filter(|t| !elaina_plugin::agent::sealed(t)),
                    _ => None,
                };
                match text {
                    Some(text) if !text.is_empty() => texts.push(text),
                    Some(_) => {}
                    None => context.losses.add(&format!("input[].agent_message.content[].{kind}")),
                }
            }
            item.skip(&["author", "recipient"]);
            if texts.is_empty() {
                context.losses.rest("input[].", item);
                return Ok(());
            }
            (Role::User, vec![Part::Text(Block::new(joined(texts.iter(), "").into_owned()))])
        }
        "reasoning" => {
            let texts = ["content", "summary"].map(|key| {
                let parts = item.list(key).into_iter().filter_map(Node::into_fields);
                let texts: Vec<Text<'a>> = parts.filter_map(|mut p| p.text("text")).collect();
                match <[Text<'a>; 1]>::try_from(texts) {
                    Ok([one]) => one,
                    Err(texts) => joined(texts.iter(), "\n\n").into_owned().into(),
                }
            });
            let text = texts.into_iter().find(|t| !t.is_empty()).unwrap_or_default();
            let thinking = match item.text("encrypted_content").filter(|s| !s.is_empty()) {
                Some(seal) => signature::read(text, seal, signature::vendor_of(protocol::RESPONSES)),
                None => Thinking { text, seal: None },
            };
            (Role::Assistant, vec![Part::Thinking(thinking)])
        }
        "web_search_call" => {
            let action = item.take("action");
            let status = status.as_deref();
            let text = Block::new(search::call_history(action.as_ref(), status));
            let lost = search::unanswered(status).then_some("input[].web_search_call");
            (Role::Assistant, vec![Part::Hosted(text, lost)])
        }
        "code_interpreter_call" | "file_search_call" | "mcp_call" => {
            let (text, lost) = hosted::item(&kind, &mut item, status.as_deref());
            (Role::Assistant, vec![Part::Hosted(Block::new(text), lost)])
        }
        "compaction" | "compaction_summary" | "context_compaction" => {
            return Err(elaina_plugin::said!("encrypted_history").to_string());
        }
        "compaction_trigger" => {
            return Err(elaina_plugin::said!("compact_responses").to_string());
        }
        "item_reference" => return Err(elaina_plugin::said!("item_reference").to_string()),
        kind => {
            context.losses.add(&format!("input[].{kind}"));
            return Ok(());
        }
    };
    context.losses.rest("input[].", item);
    push(&mut request.messages, role, parts);
    Ok(())
}

fn content_part<'a>(item: Node<'a>, context: &mut Context<'_>) -> Option<Part<'a>> {
    let mut fields = item.into_fields()?;
    let kind = fields.text("type").unwrap_or_default();
    fields.skip(&["annotations", "logprobs"]);
    let part = match &*kind {
        "input_text" | "output_text" | "text" => Part::Text(Block::new(fields.text("text").filter(|t| !t.is_empty())?)),
        "refusal" => Part::Refusal(Block::new(fields.text("refusal")?)),
        "input_image" | "output_image" if fields.0.iter().any(|(k, _)| k == "image_url") => {
            let source = source_of(fields.text("image_url")?);
            Part::Media(Media { seal: None, image: true, source, name: None, detail: fields.text("detail"), cache: None })
        }
        "input_file" if fields.0.iter().any(|(k, _)| k == "file_data" || k == "file_url") => {
            let source = source_of(fields.text("file_data").or_else(|| fields.text("file_url"))?);
            Part::Media(Media { seal: None, image: false, source, name: fields.text("filename"), detail: None, cache: None })
        }
        kind => {
            context.losses.add(&format!("input[].content[].{kind}"));
            return None;
        }
    };
    context.losses.rest("input[].content[].", fields);
    Some(part)
}

fn write_media(list: &mut List<'_>, media: &Media<'_>) {
    list.object(|o| {
        if media.image {
            o.str("type", "input_image");
            write_url(o.key("image_url"), &media.source);
            if let Some(detail) = &media.detail {
                o.str("detail", detail);
            }
            return;
        }
        o.str("type", "input_file");
        if let Source::Data { .. } = media.source {
            o.str("filename", &messages::file_name(media));
            write_url(o.key("file_data"), &media.source);
        } else {
            write_url(o.key("file_url"), &media.source);
        }
    });
}

fn write_content(list: &mut List<'_>, part: &Part<'_>, kind: &str) {
    match part {
        Part::Text(block) => list.object(|o| {
            o.str("type", kind);
            o.str("text", &block.text);
        }),
        Part::Refusal(block) => list.object(|o| {
            o.str("type", "refusal");
            o.str("refusal", &block.text);
        }),
        Part::Media(media) => write_media(list, media),
        _ => {}
    }
}

fn write_message(list: &mut List<'_>, message: &Message<'_>, context: &mut Context<'_>) {
    let role = message.role.name();
    let kind = if message.role == Role::Assistant { "output_text" } else { "input_text" };
    let is_content = |p: &Part<'_>| matches!(p, Part::Text(_) | Part::Refusal(_) | Part::Media(_));
    let calls = message.parts.iter().any(|p| matches!(p, Part::Call(_)));
    let pad = message.role == Role::Assistant && context.history.pad(calls);
    // 别的项目实测 DeepSeek 不认排在正文后面的思考：没有本厂签名的合成一条，放在正文和调用之前。
    // 官方地址不认密文，带签名的也不例外。
    let merged = pad && context.history.every && (context.history.unsealed || !message.parts.iter().any(|p| {
        matches!(p, Part::Thinking(t) if context.settings.signature && t.own(&context.vendor).is_some_and(|s| !s.redacted))
    }));
    if merged || pad && !message.parts.iter().any(|p| matches!(p, Part::Thinking(_))) {
        let text = carry::restored(&message.parts, &mut context.losses, Field::Thinking.path(context.client));
        list.object(|o| {
            o.str("type", "reasoning");
            carry::reasoning(o, context.history, &text);
        });
    }
    // 相邻的文字和图片合成一条消息，其余各自成项。
    for group in message.parts.chunk_by(|a, b| is_content(a) && is_content(b)) {
        match &group[0] {
            Part::Missing(_) | Part::Hosted(..) => unreachable!("fit_media"),
            Part::Text(_) | Part::Refusal(_) | Part::Media(_) => list.object(|o| {
                o.str("type", "message");
                o.str("role", role);
                o.list("content", |l| group.iter().for_each(|p| write_content(l, p, kind)));
            }),
            Part::Thinking(_) if merged => {}
            Part::Thinking(thinking) => {
                match thinking.own(&context.vendor).filter(|s| context.settings.signature && !s.redacted) {
                    Some(seal) => list.object(|o| {
                        o.str("type", "reasoning");
                        o.list("summary", |l| {
                            if !thinking.text.is_empty() {
                                l.object(|o| {
                                    o.str("type", "summary_text");
                                    o.str("text", &thinking.text);
                                });
                            }
                        });
                        o.str("encrypted_content", &seal.value);
                    }),
                    // 厂商要求回传历史思考，又没有本厂签名的推理：放回文字，不加密文。别的厂商没有密文照样丢。
                    None if context.history.plain => {
                        let text = carry::restored(group, &mut context.losses, Field::Thinking.path(context.client));
                        if !text.is_empty() || pad {
                            list.object(|o| {
                                o.str("type", "reasoning");
                                carry::reasoning(o, context.history, &text);
                            });
                        }
                    }
                    None => context.lose(Field::Thinking),
                }
            }
            Part::Call(call) => list.object(|o| {
                o.str("type", "function_call");
                o.str("call_id", &call.id);
                o.str("name", &call.name);
                match call.args.trim() {
                    _ if call.custom => o.str("arguments", &custom_tools::arguments(&call.args)),
                    "" => o.str("arguments", "{}"),
                    _ => o.str("arguments", &call.args),
                }
            }),
            Part::Result(result) => {
                list.object(|o| {
                    o.str("type", "function_call_output");
                    o.str("call_id", &result.id);
                    if result.media().next().is_some() {
                        o.list("output", |l| result.parts.iter().for_each(|p| write_content(l, p, "input_text")));
                    } else {
                        o.str("output", &result.text());
                    }
                });
                if result.failed {
                    context.lose(Field::Failed);
                }
            }
        }
    }
}

/// OpenAI 收的 `max_output_tokens` 下限。Claude Code 会发 1 来探额度。
const MIN_OUTPUT: u64 = 16;

pub fn write(request: &Request<'_>, context: &mut Context<'_>, out: &mut String) {
    let plain = models::openai_plain(context.model);
    let reasoner = models::openai_reasoner(context.model);
    json::object(out, |o| {
        o.str("model", context.model);
        if !request.system.is_empty() {
            o.str("instructions", &joined(request.system.iter().map(|b| &b.text), "\n\n"));
        }
        o.list("input", |l| {
            // `json_object` 要求 input 里出现 json 字样，`instructions` 不算。提醒放最前面，每一轮的前缀才一样。
            let asked = request.messages.iter().filter(|m| !matches!(m.role, Role::Assistant));
            let mut texts = asked.flat_map(|m| &m.parts).filter_map(|p| match p {
                Part::Text(block) => Some(&block.text),
                _ => None,
            });
            if matches!(request.format, Some(Format::Json)) && !texts.any(|t| t.contains("json")) {
                l.object(|o| {
                    o.str("type", "message");
                    o.str("role", "developer");
                    o.list("content", |l| {
                        l.object(|o| {
                            o.str("type", "input_text");
                            o.str("text", "Respond with a json object.");
                        });
                    });
                });
            }
            request.messages.iter().for_each(|m| write_message(l, m, context));
        });
        if !request.tools.is_empty() || request.search.is_some() {
            if let Some(limit) = request.search.as_ref().and_then(|s| s.max_uses) {
                o.put("max_tool_calls", limit);
            }
            o.list("tools", |l| {
                for tool in &request.tools {
                    l.object(|o| {
                        o.str("type", "function");
                        o.str("name", &tool.name);
                        if tool.form == Form::Custom {
                            o.str("description", &custom_tools::description(tool));
                        } else if let Some(text) = &tool.description {
                            o.str("description", text);
                        }
                        chat::write_schema(o.key("parameters"), tool);
                        // 不写就是 true，会改动客户端的 schema。
                        o.put("strict", tool.strict);
                    });
                }
                if let Some(search) = &request.search {
                    search.write_responses(l);
                }
            });
            match &request.tool_choice {
                Some(Choice::Search) => o.object("tool_choice", |o| o.str("type", "web_search")),
                Some(Choice::Tool(name)) => o.object("tool_choice", |o| {
                    o.str("type", "function");
                    o.str("name", name);
                }),
                Some(choice) => o.str("tool_choice", chat::choice_text(choice)),
                None => {}
            }
            if let Some(parallel) = request.parallel {
                o.put("parallel_tool_calls", parallel);
            }
        }
        // 网关不替上游保存对话。
        o.put("store", false);
        if let Some(limit) = request.max_tokens {
            o.put("max_output_tokens", limit.max(MIN_OUTPUT));
        }
        chat::write_sampling(o, request, reasoner, context);
        for (dropped, field) in [
            (request.seed.is_some(), Field::Seed),
            (request.presence_penalty.is_some(), Field::PresencePenalty),
            (request.frequency_penalty.is_some(), Field::FrequencyPenalty),
        ] {
            if dropped {
                context.lose(field);
            }
        }
        if !request.stop.is_empty() {
            context.lose(Field::Stop);
        }
        let mut sealed = false;
        match request.reasoning.map(|r| r.effort()) {
            Some(_) if plain => context.lose(Field::Reasoning),
            // 型号收 `none` 就照写；不收的关不掉，用最低一档。
            Some(Some(Effort::None)) => {
                o.object("reasoning", |o| o.str("effort", context.send(context.word(context.floor))));
                if context.floor != Effort::None {
                    context.lose(Field::Reasoning);
                }
            }
            Some(Some(effort)) => {
                o.object("reasoning", |o| {
                    o.str("effort", context.send(context.word(effort)));
                    if !request.hide_thoughts {
                        o.str("summary", "auto");
                    }
                });
                sealed = context.settings.signature;
            }
            // 强度由模型定：只要摘要。
            Some(None) if !request.hide_thoughts => {
                o.object("reasoning", |o| o.str("summary", "auto"));
                sealed = context.settings.signature;
            }
            _ => {}
        }
        // 搜索结果的链接需要显式请求。
        let sources = request.search.is_some();
        if let Some(top) = request.logprobs {
            o.put("top_logprobs", top);
        }
        if sealed || sources || request.logprobs.is_some() {
            o.list("include", |l| {
                if sealed {
                    l.str("reasoning.encrypted_content");
                }
                if sources {
                    l.str("web_search_call.action.sources");
                }
                if request.logprobs.is_some() {
                    l.str(logprobs::INCLUDE);
                }
            });
        }
        if request.format.is_some() || request.verbosity.is_some() {
            o.object("text", |o| {
                if let Some(format) = &request.format {
                    o.object("format", |o| {
                        let schema = matches!(format, Format::Schema { .. });
                        o.str("type", if schema { "json_schema" } else { "json_object" });
                        chat::write_format(o, format);
                    });
                }
                if let Some(verbosity) = &request.verbosity {
                    o.str("verbosity", verbosity);
                }
            });
        }
        if let Some(tier) = &request.tier {
            chat::write_tier(o, tier, context);
        }
        if let Some(key) = request.cache_key.as_ref().or(request.user.as_ref()) {
            o.str("prompt_cache_key", &chat::cache_key(key));
        }
        if context.stream {
            o.put("stream", true);
        }
    });
}

fn usage_of(node: &Node<'_>) -> Usage {
    let nested = |path: [&str; 2]| node.at(&path).and_then(Node::as_u64).unwrap_or(0);
    Usage {
        input: node.number("input_tokens"),
        output: node.number("output_tokens"),
        cache_read: nested(["input_tokens_details", "cached_tokens"]),
        cache_write: nested(["input_tokens_details", "cache_write_tokens"]),
        reasoning: nested(["output_tokens_details", "reasoning_tokens"]),
        ..Usage::default()
    }
}

fn stop_of(response: &Node<'_>) -> Stop {
    match response.at(&["incomplete_details", "reason"]).and_then(Node::text) {
        Some("max_output_tokens") => Stop::MaxTokens,
        Some("content_filter") => Stop::Refusal,
        _ => Stop::End,
    }
}

/// 失败或取消的原因，正常的是空的。有的中转事件名写完成，状态却是失败：
/// 当成正常答完的话，客户端会去执行只写了一半的调用。
fn broken<'a>(response: &'a Node<'_>) -> Option<&'a str> {
    let otherwise = match response.str("status")? {
        "failed" => "The upstream reported an error without a reason",
        "cancelled" | "canceled" => "The upstream cancelled the response",
        _ => return None,
    };
    Some(response.at(&["error", "message"]).and_then(Node::text).unwrap_or(otherwise))
}

const MAX_ARGUMENT_BYTES: usize = 1024 * 1024;

#[derive(Default)]
struct Arguments {
    text: String,
    item_id: Option<String>,
    call_id: String,
    name: String,
    opened: bool,
    final_value: bool,
    closed: bool,
}

#[derive(Default)]
struct Thought {
    parts: u32,
    queued: bool,
    done: bool,
    saw_delta: bool,
    held: String,
    initial_seal: Option<String>,
    final_seal: Option<String>,
}

/// 读 Responses 上游的响应。
#[derive(Default)]
pub struct Upstream {
    arguments: HashMap<u64, Arguments>,
    tool_slots: HashMap<String, u64>,
    argument_bytes: usize,
    thoughts: HashMap<u64, Thought>,
    thought_order: VecDeque<u64>,
    /// 上游做过的联网搜索。
    searches: search::Found,
    text: HashMap<(u64, u64), String>,
    added: (u64, u64),
    current_text: Option<(u64, u64)>,
}

impl Upstream {
    fn call_slot(&mut self, index: Option<u64>, item_id: Option<&str>) -> Result<u64, String> {
        let item_id = item_id.filter(|id| !id.is_empty());
        let known = item_id.and_then(|id| self.tool_slots.get(id)).copied();
        let index = index.or(known).unwrap_or(self.added.0);
        if known.is_some_and(|slot| slot != index) {
            return Err("The Responses tool item changed its output index".into());
        }
        if let Some(id) = item_id {
            let call = self.arguments.entry(index).or_default();
            match call.item_id.as_deref() {
                Some(old) if old != id => return Err("The Responses output index refers to two tool items".into()),
                None => {
                    call.item_id = Some(id.to_owned());
                    self.tool_slots.insert(id.to_owned(), index);
                }
                _ => {}
            }
        }
        Ok(index)
    }

    fn arguments(&mut self, index: u64, text: &str, snapshot: bool, flow: &mut Flow) -> Result<(), String> {
        let call = self.arguments.entry(index).or_default();
        let suffix = if snapshot {
            text.strip_prefix(&call.text[..])
                .ok_or("The final Responses tool arguments differ from the deltas")?
        } else {
            text
        };
        if !suffix.is_empty() && (call.closed || call.final_value) {
            return Err("The Responses tool arguments changed after their final value".into());
        }
        self.argument_bytes += suffix.len();
        if self.argument_bytes > MAX_ARGUMENT_BYTES {
            return Err("Responses tool arguments exceed 1 MiB per response".into());
        }
        if call.opened {
            flow.args(index, suffix)?;
        }
        call.text.push_str(suffix);
        call.final_value |= snapshot;
        Ok(())
    }

    fn open_call(&mut self, index: u64, item: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        let call = self.arguments.entry(index).or_default();
        for (field, slot) in [("call_id", &mut call.call_id), ("name", &mut call.name)] {
            if let Some(value) = item.str(field).filter(|value| !value.is_empty()) {
                if !slot.is_empty() && slot.as_str() != value {
                    return Err(format!("The Responses tool call changed its {field}"));
                }
                value.clone_into(slot);
            }
        }
        if !call.opened && !call.name.is_empty() && !call.call_id.is_empty() {
            flow.call(index, &call.call_id, &call.name);
            flow.args(index, &call.text)?;
            call.opened = true;
        }
        Ok(())
    }

    fn close_call(&mut self, index: u64, item: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        self.open_call(index, item, flow)?;
        if let Some(args) = item.str("arguments") {
            self.arguments(index, args, true, flow)?;
        }
        let call = self.arguments.get_mut(&index).ok_or("Missing Responses tool call")?;
        if !call.opened {
            return Err("The Responses tool call is missing its name or call ID".into());
        }
        if !std::mem::replace(&mut call.closed, true) {
            flow.call_end(index);
        }
        Ok(())
    }

    fn text(&mut self, key: (u64, u64), text: &str, snapshot: bool, flow: &mut Flow) -> Result<(), String> {
        let sent = self.text.entry(key).or_default();
        let suffix = if snapshot {
            text.strip_prefix(&sent[..]).ok_or("The final Responses text differs from the deltas")?
        } else {
            text
        };
        if !suffix.is_empty() {
            if self.current_text != Some(key) {
                self.current_text = Some(key);
                flow.text_boundary();
            }
            flow.text(suffix);
            sent.push_str(suffix);
        }
        Ok(())
    }

    // 快照仅能给仍在写的正文块补引用。平均时间和空间 O(引用总长)。
    fn annotations(&mut self, key: (u64, u64), part: &Node<'_>, flow: &mut Flow) {
        for annotation in part.list("annotations") {
            self.searches.cite(annotation);
            if self.current_text == Some(key) {
                cite(annotation, flow);
            }
        }
    }

    /// 一个完整的输出项。
    fn item(&mut self, index: u64, item: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        match item.str("type").unwrap_or_default() {
            "message" => {
                for (at, part) in (0..).zip(item.list("content")) {
                    let key = (index, at);
                    let text = part.str("text").or(part.str("refusal"));
                    if flow.is_complete_body() {
                        if part.str("type") == Some("refusal") {
                            self.current_text = None;
                            flow.refusal(part.get("refusal").and_then(Node::text).ok_or("Responses refusal part has no refusal string")?);
                            continue;
                        }
                        let text = text.unwrap_or_default();
                        flow.logprobs(part.get("logprobs"), !text.is_empty())?;
                        self.current_text = Some(key);
                        flow.text_boundary();
                        flow.text(text);
                    } else if let Some(text) = text {
                        self.text(key, text, true, flow)?;
                    }
                    self.annotations(key, part, flow);
                }
            }
            "web_search_call" => self.searches.item(item, flow),
            "image_generation_call" if flow.is_complete_body() => {
                let data = item.str("result").filter(|_| matches!(item.str("status"), None | Some("completed")))
                    .ok_or_else(|| item.at(&["error", "message"]).and_then(Node::text)
                        .unwrap_or("Responses did not return a completed image").to_owned())?;
                let mime = image_mime(data).ok_or("Responses returned an unknown image format")?;
                flow.image(&format!("data:{mime};base64,{data}"), "")?;
            }
            "reasoning" => {
                let thought = self.thoughts.entry(index).or_default();
                if thought.done || thought.final_seal.is_some() {
                    return Ok(());
                }
                if !thought.saw_delta {
                    for (at, part) in item.list("summary").iter().chain(item.list("content")).enumerate() {
                        if at > 0 {
                            self.thought(index, "\n\n", flow)?;
                        }
                        self.thought(index, part.str("text").unwrap_or_default(), flow)?;
                    }
                }
                self.sealed_off(index, item.str("encrypted_content").filter(|s| !s.is_empty()), flow);
            }
            "function_call" => self.close_call(index, item, flow)?,
            kind => flow.losses.add(&format!("response.output[].{kind}")),
        }
        Ok(())
    }

    fn thought(&mut self, index: u64, text: &str, flow: &mut Flow) -> Result<(), String> {
        let thought = self.thoughts.entry(index).or_default();
        if thought.done || thought.final_seal.is_some() {
            return Err("A Responses reasoning item received text after it finished".into());
        }
        if !std::mem::replace(&mut thought.queued, true) {
            self.thought_order.push_back(index);
        }
        if self.thought_order.front() == Some(&index) {
            flow.thinking(text);
        } else {
            thought.held.push_str(text);
        }
        Ok(())
    }

    fn sealed_off(&mut self, index: u64, seal: Option<&str>, flow: &mut Flow) {
        let thought = self.thoughts.entry(index).or_default();
        if !std::mem::replace(&mut thought.queued, true) {
            self.thought_order.push_back(index);
        }
        thought.final_seal = Some(seal.map(str::to_owned).or_else(|| thought.initial_seal.take()).unwrap_or_default());
        while let Some(index) = self.thought_order.front() {
            let thought = self.thoughts.get_mut(index).expect("the queue only contains known reasoning items");
            if !thought.held.is_empty() {
                flow.thinking(&std::mem::take(&mut thought.held));
            }
            let Some(seal) = thought.final_seal.take() else { break };
            flow.seal(&seal, false);
            thought.done = true;
            self.thought_order.pop_front();
        }
    }

    fn open(&mut self, index: u64, item: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        match item.str("type") {
            Some("function_call") => {
                self.call_slot(Some(index), item.str("id"))?;
                self.open_call(index, item, flow)?;
                if let Some(args) = item.str("arguments") {
                    self.arguments(index, args, false, flow)?;
                }
            }
            Some("web_search_call") => self.searches.item(item, flow),
            Some("reasoning") => {
                self.thoughts.entry(index).or_default().initial_seal = item.str("encrypted_content").map(str::to_owned);
            }
            _ => {}
        }
        Ok(())
    }
}

fn image_mime(base64: &str) -> Option<&'static str> {
    let bytes = messages::decoded_bytes(base64.get(..16)?)?;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12).is_some_and(|tag| tag == b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// 只带网页引用；文件引用没有网址。
fn cite(annotation: &Node<'_>, flow: &mut Flow) {
    match Cite::read(annotation) {
        Some(cite) => flow.cite(cite),
        None => flow.losses.add("response.output[].content[].annotations"),
    }
}

impl Reader for Upstream {
    fn event(&mut self, name: &str, data: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        let given_index = data.get("output_index").and_then(Node::as_u64);
        let index = given_index.unwrap_or(self.added.0);
        let delta = data.str("delta").unwrap_or_default();
        // 走 WebSocket 时有的上游报错不写类型。
        let untyped = if name.is_empty() && data.get("error").is_some() { "error" } else { name };
        flow.tier(data.at(&["response", "service_tier"]).and_then(Node::text));
        match data.str("type").unwrap_or(untyped) {
            "response.created" => {
                let of = |key| data.at(&["response", key]).and_then(Node::text).unwrap_or_default();
                flow.start(of("id"), of("model"));
            }
            "response.output_item.added" => {
                self.added = (index, 0);
                if let Some(item) = data.get("item") {
                    self.open(index, item, flow)?;
                }
            }
            "response.content_part.added" => {
                self.added = (
                    data.get("output_index").and_then(Node::as_u64).unwrap_or(self.added.0),
                    data.number("content_index"),
                );
            }
            "response.content_part.done" => {
                if let Some(part) = data.get("part") {
                    self.annotations((index, data.number("content_index")), part, flow);
                }
            }
            kind @ ("response.output_text.delta" | "response.refusal.delta" | "response.output_text.done" | "response.refusal.done") => {
                let key = (
                    data.get("output_index").and_then(Node::as_u64).unwrap_or(self.added.0),
                    data.get("content_index").and_then(Node::as_u64).unwrap_or(self.added.1),
                );
                match kind {
                    "response.output_text.done" => {
                        if let Some(text) = data.str("text") { self.text(key, text, true, flow)?; }
                    }
                    "response.refusal.done" => {
                        if let Some(text) = data.str("refusal") { self.text(key, text, true, flow)?; }
                    }
                    _ => self.text(key, delta, false, flow)?,
                }
            }
            "response.output_text.annotation.added" => {
                if let Some(annotation) = data.get("annotation") {
                    self.searches.cite(annotation);
                    cite(annotation, flow);
                }
            }
            "response.reasoning_summary_part.added" => {
                let thought = self.thoughts.entry(index).or_default();
                thought.parts += 1;
                if thought.parts > 1 {
                    self.thought(index, "\n\n", flow)?;
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                self.thought(index, delta, flow)?;
                self.thoughts.entry(index).or_default().saw_delta = true;
            }
            // 上游没发增量、也可能不发 `output_item.done`：参数只在这里。
            "response.function_call_arguments.done" => {
                let index = self.call_slot(given_index, data.str("item_id"))?;
                self.open_call(index, data, flow)?;
                let args = data.str("arguments").ok_or("Missing final Responses tool arguments")?;
                self.arguments(index, args, true, flow)?;
            }
            "response.function_call_arguments.delta" => {
                let index = self.call_slot(given_index, data.str("item_id"))?;
                self.arguments(index, delta, false, flow)?;
            }
            "response.output_item.done" => {
                if let Some(item) = data.get("item") {
                    let index = if item.str("type") == Some("function_call") {
                        self.call_slot(given_index, item.str("id"))?
                    } else {
                        index
                    };
                    self.item(index, item, flow)?;
                }
            }
            "response.completed" | "response.incomplete" => {
                let response = data.get("response").ok_or("Missing final Responses response")?;
                if let Some(usage) = response.get("usage") {
                    flow.usage.merge(usage_of(usage));
                }
                if let Some(why) = broken(response) {
                    flow.code_from(response);
                    flow.fail(why);
                    return Ok(());
                }
                for (index, item) in (0..).zip(response.list("output")) {
                    self.item(index, item, flow)?;
                }
                if !self.thought_order.is_empty() {
                    return Err("The Responses stream ended with unfinished reasoning items".into());
                }
                let stop = stop_of(response);
                if data.str("type").unwrap_or(untyped) == "response.incomplete" && stop == Stop::End {
                    return Err("The upstream left the response incomplete without a recognized reason".into());
                }
                for call in self.arguments.values() {
                    if !call.opened || !call.closed && !call.final_value {
                        return Err("The Responses stream ended with an unfinished tool call".into());
                    }
                    if !call.text.is_empty() && stop == Stop::End && json::parse(call.text.as_bytes()).is_err() {
                        return Err("The Responses tool arguments are not complete JSON".into());
                    }
                }
                self.searches.flush(flow);
                flow.stop(stop);
                flow.finish();
            }
            "response.failed" | "response.cancelled" | "response.canceled" => {
                // 失败的请求上游照样收钱，用量要记。
                if let Some(usage) = data.at(&["response", "usage"]) {
                    flow.usage.merge(usage_of(usage));
                }
                let why = data.at(&["response", "error", "message"]).and_then(Node::text);
                let why = why.or_else(|| data.get("response").and_then(broken));
                flow.code_from(data.get("response").unwrap_or(data));
                flow.fail(why.unwrap_or("The upstream reported an error without a reason"));
            }
            "error" => {
                flow.code_from(data);
                let why = data.str("message").or_else(|| chat::message_of(data));
                flow.fail(why.unwrap_or("The upstream reported an error without a reason"));
            }
            // 下面这些只是同一内容的另一种报告。
            "response.queued"
            | "response.in_progress"
            | "response.reasoning_text.done"
            | "response.reasoning_summary_text.done"
            | "response.reasoning_summary_part.done"
            | "response.web_search_call.in_progress"
            | "response.web_search_call.searching"
            | "response.web_search_call.completed"
            | "response.metadata"
            | "response.headers"
            | "keepalive" => {}
            kind => flow.losses.add(&format!("event:{kind}")),
        }
        Ok(())
    }

    fn body(&mut self, data: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        if let Some(message) = chat::message_of(data) {
            return Err(message.to_owned());
        }
        if !matches!(data.get("output").map(|n| &n.kind), Some(Kind::List(_))) {
            return Err(elaina_plugin::said!("no_output").to_string());
        }
        if let Some(why) = broken(data) {
            return Err(why.to_owned());
        }
        flow.start(data.str("id").unwrap_or_default(), data.str("model").unwrap_or_default());
        for (index, item) in (0..).zip(data.list("output")) {
            self.item(index, item, flow)?;
        }
        self.searches.flush(flow);
        if let Some(usage) = data.get("usage") {
            flow.usage.merge(usage_of(usage));
        }
        flow.stop(stop_of(data));
        flow.finish();
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    WebSearch(SearchStatus),
    Message,
    Refusal,
    Reasoning,
    /// 画出来的图，`text` 是转义过的 base64。
    Image,
    Call(Form),
}

/// 一个输出项。`text` 是已经转义过的正文、推理、参数或输入；参数是对象的工具，是 JSON 原文。
struct Item {
    shape: Shape,
    id: String,
    text: String,
    call_id: String,
    name: String,
    namespace: Option<String>,
    seal: Option<String>,
    /// 正文引用，逗号分隔的 JSON。
    cites: String,
    cited: usize,
}

impl Item {
    fn new(shape: Shape, ids: &mut Ids) -> Item {
        let prefix = match shape {
            Shape::WebSearch(_) => mark::RESPONSES_SEARCH,
            Shape::Message | Shape::Refusal => "msg_",
            Shape::Reasoning => "rs_",
            Shape::Image => "ig_",
            Shape::Call(Form::Function) => "fc_",
            Shape::Call(Form::Custom) => "ctc_",
            Shape::Call(Form::LocalShell) => "lsh_",
            Shape::Call(Form::Shell) => "sh_",
            Shape::Call(Form::Patch) => "apc_",
            Shape::Call(Form::Search) => "tsc_",
        };
        let (text, call_id, name) = Default::default();
        Item { shape, id: ids.next(prefix), text, call_id, name, namespace: None, seal: None, cites: String::new(), cited: 0 }
    }

    fn search(found: &crate::flow::Searched, ids: &mut Ids) -> Item {
        let mut item = Item::new(Shape::WebSearch(found.status), ids);
        json::object(&mut item.text, |o| {
            o.str("type", "search");
            search::input(o, found);
            o.list("sources", |l| {
                for (url, _) in &found.sources {
                    l.object(|o| {
                        o.str("type", "url");
                        o.str("url", url);
                    });
                }
            });
        });
        item
    }

    fn call(form: Form, id: &str, name: &str, namespace: Option<&String>, ids: &mut Ids) -> Item {
        let mut item = Item::new(Shape::Call(form), ids);
        item.call_id = ids.or_new(id, "call_");
        if form == Form::LocalShell {
            // 这种结果没有 `call_id`，靠 `id` 配对。
            item.id.clone_from(&item.call_id);
        }
        name.clone_into(&mut item.name);
        item.namespace = namespace.cloned();
        item
    }

    fn content(&self, o: &mut Object<'_>, text: &str) {
        if self.shape == Shape::Refusal {
            o.str("type", "refusal");
            o.escaped("refusal", text);
        } else {
            write_part(o, text, &self.cites);
        }
    }

    fn write(&self, o: &mut Object<'_>, done: bool, logprobs: Option<&str>) {
        let kind = match self.shape {
            Shape::WebSearch(_) => "web_search_call",
            Shape::Message | Shape::Refusal => "message",
            Shape::Reasoning => "reasoning",
            Shape::Image => "image_generation_call",
            Shape::Call(form) => form.item(),
        };
        o.str("id", &self.id);
        o.str("type", kind);
        match self.shape {
            Shape::WebSearch(SearchStatus::Failed) if done => o.str("status", "failed"),
            Shape::WebSearch(SearchStatus::Incomplete) if done => o.str("status", "incomplete"),
            Shape::WebSearch(SearchStatus::InProgress) if done => o.str("status", "in_progress"),
            Shape::Reasoning => {}
            _ => o.str("status", if done { "completed" } else { "in_progress" }),
        }
        match self.shape {
            Shape::WebSearch(_) => {
                if done {
                    o.raw("action", &self.text);
                } else {
                    o.object("action", |o| o.str("type", "search"));
                }
            }
            Shape::Image => {
                if done {
                    o.escaped("result", &self.text);
                }
            }
            Shape::Message | Shape::Refusal => {
                o.str("role", "assistant");
                o.list("content", |l| {
                    if done {
                        l.object(|o| {
                            self.content(o, &self.text);
                            if self.shape == Shape::Message && let Some(tokens) = logprobs {
                                let out = o.key("logprobs");
                                out.push('[');
                                out.push_str(tokens);
                                out.push(']');
                            }
                        });
                    }
                });
            }
            Shape::Reasoning => {
                o.list("summary", |l| {
                    if !self.text.is_empty() {
                        l.object(|o| write_summary(o, &self.text));
                    }
                });
                if let Some(seal) = &self.seal {
                    o.str("encrypted_content", seal);
                }
            }
            Shape::Call(form) if !form.streams() => {
                o.str("call_id", &self.call_id);
                if form == Form::Search {
                    o.str("execution", "client");
                }
                o.raw(form.key(), &self.text);
            }
            Shape::Call(form) => {
                o.str("call_id", &self.call_id);
                o.str("name", &self.name);
                if let Some(space) = &self.namespace {
                    o.str("namespace", space);
                }
                o.escaped(form.key(), &self.text);
            }
        }
    }
}

fn write_part(o: &mut Object<'_>, text: &str, cites: &str) {
    o.str("type", "output_text");
    o.escaped("text", text);
    o.raw("annotations", &format!("[{cites}]"));
}

fn write_cite(o: &mut Object<'_>, cite: &Cite) {
    o.str("type", "url_citation");
    cite.fields(o);
}

fn write_summary(o: &mut Object<'_>, text: &str) {
    o.str("type", "summary_text");
    o.escaped("text", text);
}

pub struct ToolSettings {
    tools: String,
    choice: String,
    parallel: bool,
}

impl ToolSettings {
    pub fn read(body: &Node<'_>) -> Self {
        // JSON 字符串内的换行已经转义，去掉排版换行才能安全写入单行 SSE。
        let field = |key, default| body.get(key).map_or(default, |n| n.raw).replace(['\r', '\n'], "");
        Self {
            tools: field("tools", "[]"),
            choice: field("tool_choice", "\"auto\""),
            parallel: body.get("parallel_tool_calls").and_then(|n| n.as_bool()).unwrap_or(true),
        }
    }
}

struct Head<'h> {
    tools: Option<&'h ToolSettings>,
    id: &'h str,
    model: &'h str,
    tier: &'h str,
    created: u64,
    status: &'h str,
    /// 写好的输出项，用逗号隔开。
    output: &'h str,
}

fn write_response(o: &mut Object<'_>, head: &Head<'_>, stop: Stop, usage: Option<&Usage>, error: Option<(&str, &str)>) {
    o.str("id", head.id);
    o.str("object", "response");
    o.put("created_at", head.created);
    o.str("status", head.status);
    o.str("model", head.model);
    if stop == Stop::Pause {
        o.put("end_turn", false);
    }
    if !head.tier.is_empty() {
        o.str("service_tier", head.tier);
    }
    let out = o.key("output");
    out.push('[');
    out.push_str(head.output);
    out.push(']');
    match error {
        Some((message, code)) => o.object("error", |o| {
            o.str("code", if code.is_empty() { "server_error" } else { code });
            o.str("message", message);
        }),
        None => o.raw("error", "null"),
    }
    match head.status {
        "incomplete" => o.object("incomplete_details", |o| {
            o.str("reason", if stop == Stop::Refusal { "content_filter" } else { "max_output_tokens" });
        }),
        _ => o.raw("incomplete_details", "null"),
    }
    o.put("parallel_tool_calls", head.tools.is_none_or(|t| t.parallel));
    o.raw("tool_choice", head.tools.map_or("\"auto\"", |t| &t.choice));
    o.raw("tools", head.tools.map_or("[]", |t| &t.tools));
    if let Some(usage) = usage {
        o.object("usage", |o| {
            o.put("input_tokens", usage.input);
            o.object("input_tokens_details", |o| {
                o.put("cached_tokens", usage.cache_read);
                if usage.cache_write > 0 {
                    o.put("cache_write_tokens", usage.cache_write);
                }
            });
            o.put("output_tokens", usage.output);
            o.object("output_tokens_details", |o| o.put("reasoning_tokens", usage.reasoning));
            o.put("total_tokens", usage.input + usage.output);
        });
    }
}

fn status_of(stop: Stop) -> &'static str {
    if matches!(stop, Stop::MaxTokens | Stop::Refusal) { "incomplete" } else { "completed" }
}

/// 写给 Responses 客户端的流。结尾的快照要完整的输出，所以空间是 O(输出长度)。
pub struct Client {
    tools: Option<std::sync::Arc<ToolSettings>>,
    ids: Ids,
    id: String,
    model: String,
    tier: String,
    created: u64,
    sequence: u64,
    output: String,
    index: u32,
    open: Option<Item>,
}

impl Client {
    pub fn new(mut ids: Ids, tools: Option<std::sync::Arc<ToolSettings>>) -> Client {
        let id = ids.next("resp_");
        let (model, output) = Default::default();
        Client { ids, tools, id, model, tier: String::new(), created: now(), sequence: 0, output, index: 0, open: None }
    }

    fn emit(&mut self, name: &str, out: &mut String, fill: impl FnOnce(&mut Object<'_>)) {
        let sequence = self.sequence;
        self.sequence += 1;
        sse(out, name, |o| {
            o.put("sequence_number", sequence);
            fill(o);
        });
    }

    /// 带上输出项编号的事件。
    fn about(&mut self, name: &str, id: &str, out: &mut String, fill: impl FnOnce(&mut Object<'_>)) {
        let index = self.index;
        self.emit(name, out, |o| {
            o.str("item_id", id);
            o.put("output_index", index);
            fill(o);
        });
    }

    fn whole(
        &mut self,
        name: &str,
        status: &str,
        stop: Stop,
        usage: Option<&Usage>,
        error: Option<(&str, &str)>,
        out: &mut String,
    ) {
        let sequence = self.sequence;
        self.sequence += 1;
        let head = Head { tools: self.tools.as_deref(), id: &self.id, model: &self.model, tier: &self.tier,
            created: self.created, status, output: &self.output };
        sse(out, name, |o| {
            o.put("sequence_number", sequence);
            o.object("response", |o| write_response(o, &head, stop, usage, error));
        });
    }

    fn begin(&mut self, item: Item, out: &mut String) {
        self.close(out);
        let index = self.index;
        self.emit("response.output_item.added", out, |o| {
            o.put("output_index", index);
            o.object("item", |o| item.write(o, false, None));
        });
        if matches!(item.shape, Shape::Message | Shape::Refusal) {
            self.about("response.content_part.added", &item.id, out, |o| {
                o.put("content_index", 0);
                o.object("part", |o| item.content(o, ""));
            });
        }
        self.open = Some(item);
    }

    /// 增量写出去，同时留一份给结尾的快照。
    fn delta(&mut self, name: &str, place: &str, text: &str, out: &mut String) {
        let Some(mut item) = self.open.take() else { return };
        let from = item.text.len();
        json::escape(&mut item.text, text);
        self.about(name, &item.id, out, |o| {
            if !place.is_empty() {
                o.put(place, 0);
            }
            o.escaped("delta", &item.text[from..]);
        });
        self.open = Some(item);
    }

    fn close(&mut self, out: &mut String) {
        let Some(item) = self.open.take() else { return };
        let (id, text) = (&item.id, &item.text);
        match item.shape {
            Shape::Message | Shape::Refusal => {
                let (event, key) = if item.shape == Shape::Refusal { ("response.refusal.done", "refusal") }
                    else { ("response.output_text.done", "text") };
                self.about(event, id, out, |o| {
                    o.put("content_index", 0);
                    o.escaped(key, text);
                });
                self.about("response.content_part.done", id, out, |o| {
                    o.put("content_index", 0);
                    o.object("part", |o| item.content(o, text));
                });
            }
            Shape::Reasoning if !text.is_empty() => {
                self.about("response.reasoning_summary_text.done", id, out, |o| {
                    o.put("summary_index", 0);
                    o.escaped("text", text);
                });
                self.about("response.reasoning_summary_part.done", id, out, |o| {
                    o.put("summary_index", 0);
                    o.object("part", |o| write_summary(o, text));
                });
            }
            Shape::Call(Form::Function) => {
                self.about("response.function_call_arguments.done", id, out, |o| {
                    o.str("call_id", &item.call_id);
                    o.str("name", &item.name);
                    o.escaped("arguments", text);
                });
            }
            Shape::Call(Form::Custom) => {
                self.about("response.custom_tool_call_input.done", id, out, |o| o.escaped("input", text));
            }
            Shape::Reasoning | Shape::Image | Shape::Call(_) | Shape::WebSearch(_) => {}
        }
        let index = self.index;
        self.emit("response.output_item.done", out, |o| {
            o.put("output_index", index);
            o.object("item", |o| item.write(o, true, None));
        });
        if index > 0 {
            self.output.push(',');
        }
        json::object(&mut self.output, |o| item.write(o, true, None));
        self.index += 1;
    }

    fn shape(&self) -> Option<Shape> {
        self.open.as_ref().map(|i| i.shape)
    }
}

impl Write for Client {
    fn tier(&mut self, tier: &str) {
        tier.clone_into(&mut self.tier);
    }

    fn start(&mut self, _id: &str, model: &str, out: &mut String) {
        model.clone_into(&mut self.model);
        self.whole("response.created", "in_progress", Stop::End, None, None, out);
        self.whole("response.in_progress", "in_progress", Stop::End, None, None, out);
    }

    fn refusal(&mut self, text: &str, out: &mut String) {
        let item = Item::new(Shape::Refusal, &mut self.ids);
        self.begin(item, out);
        self.delta("response.refusal.delta", "content_index", text, out);
    }

    fn text_boundary(&mut self, out: &mut String) {
        if self.shape() == Some(Shape::Message) {
            self.close(out);
        }
    }

    fn text(&mut self, text: &str, out: &mut String) {
        if self.shape() != Some(Shape::Message) {
            let item = Item::new(Shape::Message, &mut self.ids);
            self.begin(item, out);
        }
        self.delta("response.output_text.delta", "content_index", text, out);
    }

    fn image(&mut self, url: &str, out: &mut String) {
        let Some((_, data)) = data_url(url) else { return };
        let mut item = Item::new(Shape::Image, &mut self.ids);
        json::escape(&mut item.text, data);
        self.begin(item, out);
        self.close(out);
    }

    fn searched(&mut self, found: &crate::flow::Searched, out: &mut String) {
        let item = Item::search(found, &mut self.ids);
        let id = item.id.clone();
        self.begin(item, out);
        if found.status == SearchStatus::Completed {
            self.about("response.web_search_call.in_progress", &id, out, |_| {});
            self.about("response.web_search_call.searching", &id, out, |_| {});
            self.about("response.web_search_call.completed", &id, out, |_| {});
        }
        self.close(out);
    }

    fn cite(&mut self, cite: &Cite, out: &mut String) {
        if self.shape() != Some(Shape::Message) {
            let item = Item::new(Shape::Message, &mut self.ids);
            self.begin(item, out);
        }
        let Some(mut item) = self.open.take() else { return };
        self.about("response.output_text.annotation.added", &item.id, out, |o| {
            o.put("content_index", 0);
            o.put("annotation_index", item.cited);
            o.object("annotation", |o| write_cite(o, cite));
        });
        if item.cited > 0 {
            item.cites.push(',');
        }
        json::object(&mut item.cites, |o| write_cite(o, cite));
        item.cited += 1;
        self.open = Some(item);
    }

    fn thinking(&mut self, text: &str, out: &mut String) {
        if self.shape() != Some(Shape::Reasoning) {
            let item = Item::new(Shape::Reasoning, &mut self.ids);
            let id = item.id.clone();
            self.begin(item, out);
            self.about("response.reasoning_summary_part.added", &id, out, |o| {
                o.put("summary_index", 0);
                o.object("part", |o| write_summary(o, ""));
            });
        }
        self.delta("response.reasoning_summary_text.delta", "summary_index", text, out);
    }

    fn seal(&mut self, seal: Option<&str>, out: &mut String) {
        if self.shape() != Some(Shape::Reasoning) {
            let item = Item::new(Shape::Reasoning, &mut self.ids);
            self.begin(item, out);
        }
        if let Some(item) = &mut self.open {
            item.seal = seal.map(str::to_owned);
        }
        self.close(out);
    }

    fn call(&mut self, id: &str, name: &str, origin: Option<&Name>, out: &mut String) {
        let form = origin.map_or(Form::Function, |n| n.form);
        let (name, namespace) = (origin.map_or(name, |n| &n.name), origin.and_then(|n| n.namespace.as_ref()));
        let item = Item::call(form, id, name, namespace, &mut self.ids);
        if form.streams() {
            self.begin(item, out);
        } else {
            self.close(out);
            self.open = Some(item);
        }
    }

    fn args(&mut self, text: &str, out: &mut String) {
        let name = match &mut self.open {
            Some(Item { shape: Shape::Call(form), text: args, .. }) if !form.streams() => return args.push_str(text),
            Some(Item { shape: Shape::Call(Form::Custom), .. }) => "response.custom_tool_call_input.delta",
            _ => "response.function_call_arguments.delta",
        };
        self.delta(name, "", text, out);
    }

    fn call_end(&mut self, out: &mut String) {
        if let Some(Shape::Call(form)) = self.shape().filter(|s| !matches!(s, Shape::Call(f) if f.streams()))
            && let Some(mut item) = self.open.take()
        {
            item.text = form.payload(&item.text);
            self.begin(item, out);
        }
        self.close(out);
    }

    fn finish(&mut self, stop: Stop, usage: &Usage, out: &mut String) {
        self.close(out);
        let status = status_of(stop);
        self.whole(&format!("response.{status}"), status, stop, Some(usage), None, out);
    }

    fn error(&mut self, message: &str, code: &str, out: &mut String) {
        self.whole("response.failed", "failed", Stop::End, None, Some((message, code)), out);
    }
}

/// 写给 Responses 客户端的整个响应。
pub fn answer(answer: &Answer, ids: &mut Ids, out: &mut String) {
    let mut output = String::new();
    for piece in &answer.pieces {
        let item = match piece {
            Piece::Search(found) => Item::search(found, ids),
            Piece::Text(text, range) => {
                let mut item = Item::new(Shape::Message, ids);
                for cite in &answer.cites[range.clone()] {
                    if !item.cites.is_empty() {
                        item.cites.push(',');
                    }
                    json::object(&mut item.cites, |o| write_cite(o, cite));
                }
                json::escape(&mut item.text, text);
                item
            }
            Piece::Refusal(text) => {
                let mut item = Item::new(Shape::Refusal, ids);
                json::escape(&mut item.text, text);
                item
            }
            Piece::Image(url) => {
                let mut item = Item::new(Shape::Image, ids);
                json::escape(&mut item.text, data_url(url).map_or("", |(_, data)| data));
                item
            }
            Piece::Thinking { text, seal } => {
                let mut item = Item::new(Shape::Reasoning, ids);
                json::escape(&mut item.text, text);
                item.seal.clone_from(seal);
                item
            }
            Piece::Call { id, name, namespace, form, args, .. } => {
                let mut item = Item::call(*form, id, name, namespace.as_ref(), ids);
                if form.streams() {
                    json::escape(&mut item.text, args);
                } else {
                    item.text = form.payload(args);
                }
                item
            }
        };
        if !output.is_empty() {
            output.push(',');
        }
        json::object(&mut output, |o| item.write(o, true, answer.logprobs.as_deref()));
    }
    // 一个输出项都没有时给一条空消息，客户端按 `output[0]` 取正文（同 AxonHub）。
    if output.is_empty() && answer.stop != Stop::Refusal {
        let item = Item::new(Shape::Message, ids);
        json::object(&mut output, |o| item.write(o, true, None));
    }
    let id = ids.next("resp_");
    let head = Head { tools: answer.tools.as_deref(), id: &id, model: &answer.model, tier: &answer.tier,
        created: now(), status: status_of(answer.stop), output: &output };
    json::object(out, |o| write_response(o, &head, answer.stop, Some(&answer.usage), None));
}

/// 流内报错，还没有写过任何东西时用。
pub fn error(message: &str, code: &str, out: &mut String) {
    let head = Head { tools: None, id: "resp_failed", model: "", tier: "", created: now(), status: "failed", output: "" };
    sse(out, "response.failed", |o| {
        o.put("sequence_number", 0);
        o.object("response", |o| write_response(o, &head, Stop::End, None, Some((message, code))));
    });
}
