//! Gemini `generateContent` 和 `streamGenerateContent`。
//! 移植自 pansy `proto/gemini.rs`（MIT，提交 2c32011）。工具返回的图片、结构化输出和丢失报告是补的。
use std::collections::{HashMap, VecDeque};

use elaina_plugin::{about, mark, protocol};

use crate::custom_tools::Form;
use crate::flow::{Answer, Cite, Flow, Ids, Piece, Reader, SearchStatus, Searched, Writer as Write, data_url};
use crate::ir::{
    status_of_code,
    Block, Call, Choice, Effort, Field, Format, Media, Message, Part, Reasoning, Request, Role, Source, Stop,
    Text, Thinking, Tool, ToolResult, Usage, joined, push, text_of,
};
use crate::json::{self, Fields, Kind, List, Node, Object, sse};
use crate::messages::object_text;
use crate::names::Name;
use crate::search::Search;
use crate::token_details::TokenDetails;
use crate::{Context, chat, custom_tools, signature};

/// Google 文档给的占位值，用在别家模型发起的工具调用上。不是签名。
pub const NO_SIGNATURE: &str = "skip_thought_signature_validator";
/// 2.5 Pro 的推理关不掉，这是它收的最小预算。
const MIN_BUDGET: u64 = 128;
const MAX_BUDGET: u64 = 24_576;

/// Gemini 两种写法都收。
fn either<'a>(fields: &mut Fields<'a>, camel: &str, snake: &str) -> Option<Node<'a>> {
    fields.take(camel).or_else(|| fields.take(snake))
}

pub fn read<'a>(body: Node<'a>, context: &mut Context<'_>) -> Result<Request<'a>, String> {
    let mut body = body.into_fields().ok_or(elaina_plugin::said!("not_object").to_string())?;
    body.skip(&["model"]);
    if either(&mut body, "cachedContent", "cached_content").is_some() {
        return Err(elaina_plugin::said!("cached_content").to_string());
    }
    let config = either(&mut body, "generationConfig", "generation_config");
    let mut config = config.and_then(Node::into_fields).unwrap_or_default();
    for flag in ["responseLogprobs", "response_logprobs"] {
        if config.take(flag).is_some_and(|flag| flag.as_bool() != Some(false)) {
            return Err(crate::logprobs::UNSUPPORTED.to_owned());
        }
    }
    if config.take("logprobs").is_some() {
        return Err(crate::logprobs::UNSUPPORTED.to_owned());
    }
    if config.take("candidateCount").and_then(|n| n.as_u64()).is_some_and(|n| n > 1) {
        return Err(elaina_plugin::said!("candidate_count").to_string());
    }
    let mut request = Request {
        max_tokens: config.take("maxOutputTokens").and_then(|n| n.as_u64()),
        temperature: config.take("temperature").map(|n| n.raw),
        top_p: config.take("topP").map(|n| n.raw),
        top_k: config.take("topK").map(|n| n.raw),
        stop: config.list("stopSequences").into_iter().filter_map(Node::into_text).collect(),
        seed: config.take("seed").map(|n| n.raw),
        presence_penalty: config.take("presencePenalty").map(|n| n.raw),
        frequency_penalty: config.take("frequencyPenalty").map(|n| n.raw),
        ..Request::default()
    };
    if let Some(mut thinking) = config.fields("thinkingConfig") {
        let effort = thinking.text("thinkingLevel").and_then(|e| Effort::parse(&e));
        let budget = thinking.take("thinkingBudget");
        // 负数是让模型自己定。
        let dynamic = budget.as_ref().and_then(Node::as_f64).is_some_and(|n| n < 0.0);
        let budget = budget.and_then(|n| n.as_u64());
        let shown = thinking.take("includeThoughts").and_then(|n| n.as_bool());
        request.hide_thoughts = shown == Some(false);
        context.losses.rest("generationConfig.thinkingConfig.", thinking);
        request.reasoning = Reasoning::read(effort, budget, dynamic || shown == Some(true));
    }
    let schema = config.take("responseJsonSchema").map(|n| Text::Borrowed(n.raw));
    let schema = schema.or_else(|| config.take("responseSchema").map(|n| lowered(&n).into()));
    let json = config.text("responseMimeType").is_some_and(|m| m == "application/json");
    request.format = match schema {
        Some(schema) => Some(Format::Schema { name: None, description: None, schema, strict: false }),
        None => json.then_some(Format::Json),
    };
    context.losses.rest("generationConfig.", config);
    if let Some(mut system) = either(&mut body, "systemInstruction", "system_instruction").and_then(Node::into_fields) {
        let texts = system.list("parts").into_iter().filter_map(Node::into_fields).filter_map(|mut p| p.text("text"));
        request.system.extend(texts.filter(|t| !t.is_empty()).map(Block::new));
    }
    let mut calls = Calls::default();
    for content in body.take("contents").ok_or(elaina_plugin::said!("no_contents").to_string())?.into_list() {
        let Some(mut content) = content.into_fields() else { continue };
        let role = match content.text("role").as_deref() {
            Some("model") => Role::Assistant,
            Some("system") => Role::System,
            Some("developer") => Role::Developer,
            _ => Role::User,
        };
        let mut parts = Vec::new();
        for item in content.list("parts").into_iter().filter_map(Node::into_fields) {
            read_part(item, &mut parts, &mut calls, context)?;
        }
        context.losses.rest("contents[].", content);
        push(&mut request.messages, role, parts);
    }
    for tool in body.list("tools") {
        read_tools(tool, &mut request, context)?;
    }
    let config = either(&mut body, "toolConfig", "tool_config").and_then(Node::into_fields);
    let config = config.and_then(|mut c| either(&mut c, "functionCallingConfig", "function_calling_config"));
    if let Some(mut config) = config.and_then(Node::into_fields) {
        let mut allowed = config.list("allowedFunctionNames");
        request.tool_choice = match config.text("mode").as_deref() {
            Some("NONE") => Some(Choice::None),
            Some("ANY") if allowed.len() == 1 => allowed.remove(0).into_text().map(Choice::Tool),
            Some("ANY") => {
                if !allowed.is_empty() {
                    context.losses.add("toolConfig.functionCallingConfig.allowedFunctionNames");
                }
                Some(Choice::Required)
            }
            Some("AUTO") => Some(Choice::Auto),
            None => None,
            Some(_) => {
                context.losses.add("toolConfig.functionCallingConfig.mode");
                None
            }
        };
    }
    context.losses.rest("", body);
    Ok(request)
}

fn read_tools<'a>(tool: Node<'a>, request: &mut Request<'a>, context: &mut Context<'_>) -> Result<(), String> {
    let Some(mut tool) = tool.into_fields() else { return Ok(()) };
    let declared = either(&mut tool, "functionDeclarations", "function_declarations").map(Node::into_list);
    for mut one in declared.unwrap_or_default().into_iter().filter_map(Node::into_fields) {
        let raw = either(&mut one, "parametersJsonSchema", "parameters_json_schema").map(|n| Text::Borrowed(n.raw));
        let schema = raw.or_else(|| one.take("parameters").map(|n| lowered(&n).into()));
        request.tools.push(Tool {
            name: one.text("name").unwrap_or_default(),
            namespace: None,
            description: one.text("description"),
            schema: schema.unwrap_or_default(),
            strict: false,
            form: Form::Function,
            cache: None,
        });
        context.losses.rest("tools[].functionDeclarations[].", one);
    }
    // 剩下的键都是 Google 自己执行的工具，例如 googleSearch。
    for (kind, value) in tool.remaining() {
        if matches!(&*kind, "googleSearch" | "google_search" | "googleSearchRetrieval" | "google_search_retrieval") {
            let fields = value.into_fields().ok_or_else(|| elaina_plugin::said!("search_limits").to_string())?;
            Search::read(request, fields, &mut context.losses)?;
            continue;
        }
        context.hosted(&kind)?;
        context.losses.add(&format!("tools[].{kind}"));
    }
    Ok(())
}

/// Gemini 的 schema 把类型写成大写，JSON Schema 是小写。键的次序不变。
fn lowered(node: &Node<'_>) -> String {
    let mut out = String::with_capacity(node.raw.len());
    lower(node, &mut out);
    out
}

/// 只动 schema 本身的位置：`default` 这类字段里是客户端的数据，原样留着。时间 O(schema 长度)。
fn lower(node: &Node<'_>, out: &mut String) {
    match &node.kind {
        Kind::Object(fields) => json::object(out, |o| {
            for (key, value) in &fields.0 {
                let key: &str = key;
                match (key, value.text()) {
                    ("type", Some(name)) => o.str(key, &name.to_ascii_lowercase()),
                    // proto3 JSON 把 int64 写成字符串，JSON Schema 不收。
                    (
                        "minItems" | "maxItems" | "minLength" | "maxLength" | "minProperties" | "maxProperties",
                        Some(number),
                    ) if number.parse::<u64>().is_ok() => o.raw(key, number),
                    ("default" | "example" | "enum" | "const", _) => o.raw(key, value.raw),
                    // 这里的键是名字，叫什么都行。
                    ("properties" | "$defs" | "definitions", _) => match &value.kind {
                        Kind::Object(named) => json::object(o.key(key), |o| {
                            named.0.iter().for_each(|(name, schema)| lower(schema, o.key(name)));
                        }),
                        _ => o.raw(key, value.raw),
                    },
                    _ => lower(value, o.key(key)),
                }
            }
        }),
        Kind::List(items) => json::list(out, |l| items.iter().for_each(|i| lower(i, l.item()))),
        _ => out.push_str(node.raw),
    }
}

/// 没有编号的调用由我们编。没有编号的结果，归给同名调用里最早还没有结果的那个。
#[derive(Default)]
struct Calls<'a> {
    by_id: HashMap<Text<'a>, VecDeque<usize>>,
    by_name: HashMap<Text<'a>, VecDeque<usize>>,
    pending: Vec<Option<Text<'a>>>,
    count: u32,
}

impl<'a> Calls<'a> {
    fn made(&mut self, id: Option<Text<'a>>, name: &Text<'a>) -> Text<'a> {
        let id = id.filter(|id| !id.is_empty()).unwrap_or_else(|| {
            self.count += 1;
            format!("call_{}", self.count).into()
        });
        let at = self.pending.len();
        self.by_id.entry(id.clone()).or_default().push_back(at);
        self.by_name.entry(name.clone()).or_default().push_back(at);
        self.pending.push(Some(id.clone()));
        id
    }

    /// 两个队列共用槽位，每个槽最多出队两次。总时间、空间 O(调用数 + 名称和编号总长)。
    fn answered(&mut self, id: Option<Text<'a>>, name: &Text<'a>) -> Text<'a> {
        let id = id.filter(|id| !id.is_empty());
        let queue = match &id {
            Some(id) => self.by_id.get_mut(id),
            None => self.by_name.get_mut(name),
        };
        if let Some(queue) = queue {
            while let Some(at) = queue.pop_front() {
                if let Some(made) = self.pending[at].take() {
                    return made;
                }
            }
        }
        id.unwrap_or_default()
    }
}

fn read_part<'a>(mut item: Fields<'a>, parts: &mut Vec<Part<'a>>, calls: &mut Calls<'a>, context: &mut Context<'_>) -> Result<(), String> {
    let seal = either(&mut item, "thoughtSignature", "thought_signature").and_then(Node::into_text);
    let seal = seal.filter(|s| !s.is_empty() && s != NO_SIGNATURE);
    let thought = item.take("thought").and_then(|n| n.as_bool()).unwrap_or(false);
    let text = item.text("text");
    if thought {
        let words = text.unwrap_or_default();
        parts.push(Part::Thinking(match seal {
            Some(seal) => signature::read(words, seal, signature::vendor_of(protocol::GEMINI)),
            None => Thinking { text: words, seal: None },
        }));
        return Ok(());
    }
    let seal = seal.and_then(|value| signature::read("".into(), value, signature::vendor_of(protocol::GEMINI)).seal);
    if let Some(text) = text {
        if !text.is_empty() || seal.is_some() {
            parts.push(Part::Text(Block { text, seal, cache: None }));
        }
    } else if let Some(mut media) = read_media(&mut item)? {
        media.seal = seal;
        parts.push(Part::Media(media));
    } else if let Some(call) = either(&mut item, "toolCall", "tool_call") {
        if server_search_kind(&call) {
            let queries = server_search_queries(call.get("args"));
            let text = queries.join(", ");
            let text = if text.is_empty() {
                "[Web search call]".to_owned()
            } else {
                format!("[Web search call: {text}]")
            };
            parts.push(Part::Hosted(Block::new(text), None));
        } else {
            context.losses.add("contents[].parts[].toolCall");
        }
    } else if let Some(done) = either(&mut item, "toolResponse", "tool_response") {
        if server_search_kind(&done) {
            parts.push(Part::Hosted(Block::new("[Web search result]"), None));
        } else {
            context.losses.add("contents[].parts[].toolResponse");
        }
    } else if let Some(mut call) = either(&mut item, "functionCall", "function_call").and_then(Node::into_fields) {
        let name = call.text("name").unwrap_or_default();
        parts.push(Part::Call(Call {
            seal,
            id: calls.made(call.text("id"), &name),
            name,
            args: call.take("args").map_or("{}", |n| n.raw).into(),
            custom: false,
            cache: None,
        }));
    } else if let Some(mut done) =
        either(&mut item, "functionResponse", "function_response").and_then(Node::into_fields)
    {
        let name = done.text("name").unwrap_or_default();
        let (text, failed) = done.take("response").map(outcome).unwrap_or_default();
        let mut content = vec![Part::Text(Block::new(text))];
        for part in done.list("parts") {
            let mut fields = part.into_fields().ok_or_else(crate::ir::unsupported)?;
            content.push(Part::Media(read_media(&mut fields)?.ok_or_else(crate::ir::unsupported)?));
        }
        let id = calls.answered(done.text("id"), &name);
        parts.push(Part::Result(ToolResult { id, name: Some(name), parts: content, failed, cache: None }));
        context.losses.rest("contents[].parts[].functionResponse.", done);
    }
    context.losses.rest("contents[].parts[].", item);
    Ok(())
}

fn read_media<'a>(item: &mut Fields<'a>) -> Result<Option<Media<'a>>, String> {
    use crate::ir::unsupported;
    if let Some(inline) = either(item, "inlineData", "inline_data") {
        let mut data = inline.into_fields().ok_or_else(unsupported)?;
        let mime = either(&mut data, "mimeType", "mime_type").and_then(Node::into_text).ok_or_else(unsupported)?;
        let name = data.text("displayName");
        let source = Source::Data { mime: mime.clone(), data: data.text("data").ok_or_else(unsupported)? };
        return Ok(Some(Media { seal: None, image: mime.starts_with("image/"), source, name, detail: None, cache: None }));
    }
    let Some(file) = either(item, "fileData", "file_data") else { return Ok(None) };
    let mut data = file.into_fields().ok_or_else(unsupported)?;
    let mime = either(&mut data, "mimeType", "mime_type").and_then(Node::into_text).unwrap_or_default();
    let url = either(&mut data, "fileUri", "file_uri").and_then(Node::into_text).ok_or_else(unsupported)?;
    // 没写类型时看扩展名，认得出不是图片的不当图片。
    let other = [".pdf", ".mp4", ".mov", ".webm", ".mp3", ".wav", ".txt", ".csv", ".docx"];
    let path = url.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();
    let image = mime.starts_with("image/") || (mime.is_empty() && !other.iter().any(|e| path.ends_with(e)));
    let source = Source::Url(url, (!mime.is_empty()).then_some(mime));
    Ok(Some(Media { seal: None, image, source, name: None, detail: None, cache: None }))
}

/// 工具结果的文字，和是不是出错。
fn outcome(response: Node<'_>) -> (Text<'_>, bool) {
    let raw = response.raw;
    let Some(mut fields) = response.into_fields() else { return (raw.into(), false) };
    let plain = |n: Node<'_>| match n.kind {
        Kind::Text(_) => n.into_text().unwrap_or_default().into_owned().into(),
        _ => Text::Owned(n.raw.to_owned()),
    };
    if let Some(output) = fields.take("output") {
        (plain(output), false)
    } else if let Some(error) = fields.take("error") {
        (plain(error), true)
    } else if let Some(content) = fields.take("content") {
        (text_of(content), false)
    } else {
        (raw.into(), false)
    }
}

fn mime_of(url: &str) -> Option<&'static str> {
    let path = url.split(['?', '#']).next()?;
    Some(match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "txt" => "text/plain",
        "csv" => "text/csv",
        _ => return None,
    })
}

fn write_media(o: &mut Object<'_>, media: &Media<'_>, context: &mut Context<'_>) {
    if media.name.is_some() {
        context.lose(Field::FileName);
    }
    match &media.source {
        Source::Data { mime, data } => o.object("inlineData", |o| {
            o.str("mimeType", mime);
            o.str("data", data);
        }),
        Source::Url(url, declared) => o.object("fileData", |o| {
            if let Some(mime) = declared.as_deref().filter(|s| !s.ends_with("/*")).or_else(|| mime_of(url)) {
                o.str("mimeType", mime);
            }
            o.str("fileUri", url);
        }),
    }
}

fn write_parts(list: &mut List<'_>, message: &Message<'_>, context: &mut Context<'_>) {
    let mut spare = !context.gemini_budget() && !message.parts.iter().any(|p| {
        matches!(p, Part::Call(c) if context.settings.signature && c.seal.as_ref().is_some_and(|s| {
            s.vendor == context.vendor && !s.value.is_empty()
        }))
    });
    for part in &message.parts {
        if let Part::Thinking(thinking) = part {
            let Some(own) = thinking.own(&context.vendor).filter(|_| context.settings.signature) else {
                context.lose(Field::Thinking);
                continue;
            };
            list.object(|o| {
                o.put("thought", true);
                o.str("text", &thinking.text);
                o.str("thoughtSignature", &own.value);
            });
            continue;
        }
        list.object(|o| {
            let seal = match part {
                Part::Text(block) => &block.seal,
                Part::Media(media) => &media.seal,
                Part::Call(call) => &call.seal,
                _ => &None,
            };
            if let Some(s) = seal {
                if context.settings.signature && s.vendor == context.vendor && !s.value.is_empty() {
                    o.str("thoughtSignature", &s.value);
                } else {
                    context.lose(Field::Thinking);
                }
            }
            match part {
                Part::Text(block) => o.str("text", &block.text),
                Part::Media(media) => write_media(o, media, context),
                Part::Call(call) => {
                    o.object("functionCall", |o| {
                        o.str("name", &call.name);
                        if call.custom {
                            o.raw("args", &custom_tools::arguments(&call.args));
                        } else {
                            o.raw("args", object_text(&call.args));
                        }
                    });
                    if std::mem::take(&mut spare) {
                        o.str("thoughtSignature", NO_SIGNATURE);
                    }
                }
                Part::Result(result) => o.object("functionResponse", |o| {
                    o.str("name", result.name.as_deref().unwrap_or("tool"));
                    let text = result.text();
                    // 本来就是 JSON 对象的结果原样给。带 `$ref` 的除外：Gemini 把它当媒体引用。
                    let object = !result.failed
                        && text.trim_start().starts_with('{')
                        && !text.contains(r#""$ref""#)
                        && json::parse(text.as_bytes()).is_ok_and(|n| n.is_object());
                    if object {
                        o.raw("response", &text);
                    } else {
                        o.object("response", |o| o.str(if result.failed { "error" } else { "output" }, &text));
                    }
                }),
                Part::Thinking(_) => {}
                Part::Missing(_) | Part::Refusal(_) | Part::Hosted(..) => unreachable!("fit_media"),
            }
        });
    }
    // 工具返回的图片排在所有结果后面，结果之间不能夹别的。
    for part in &message.parts {
        if let Part::Result(result) = part {
            result.media().for_each(|m| list.object(|o| write_media(o, m, context)));
        }
    }
}

pub fn write(request: &Request<'_>, context: &mut Context<'_>, out: &mut String) {
    json::object(out, |o| {
        if !request.system.is_empty() {
            o.object("systemInstruction", |o| {
                o.list("parts", |l| {
                    l.object(|o| o.str("text", &joined(request.system.iter().map(|b| &b.text), "\n\n")));
                });
            });
        }
        // 上游能搜时一定没有函数声明（`search::settle`）。
        if let Some(search) = &request.search {
            o.list("tools", |l| search.write_gemini(l, &mut context.losses));
        } else if !request.tools.is_empty() {
            write_tools(o, request);
        }
        o.list("contents", |l| {
            for message in &request.messages {
                let mut parts = String::new();
                json::list(&mut parts, |l| write_parts(l, message, context));
                if parts != "[]" {
                    l.object(|o| {
                        o.str("role", if message.role == Role::User { "user" } else { "model" });
                        o.raw("parts", &parts);
                    });
                }
            }
        });
        o.object("generationConfig", |o| write_config(o, request, context));
    });
    for (dropped, field) in [
        (request.parallel == Some(false), Field::Parallel),
        (request.verbosity.is_some(), Field::Verbosity),
        (request.tier.is_some(), Field::Tier),
        (request.user.is_some() || request.cache_key.is_some(), Field::User),
    ] {
        if dropped {
            context.lose(field);
        }
    }
}

fn write_tools(o: &mut Object<'_>, request: &Request<'_>) {
    o.list("tools", |l| {
        l.object(|o| {
            o.list("functionDeclarations", |l| {
                for tool in &request.tools {
                    l.object(|o| {
                        o.str("name", &tool.name);
                        if tool.form == Form::Custom {
                            o.str("description", &custom_tools::description(tool));
                        } else if let Some(text) = &tool.description {
                            o.str("description", text);
                        }
                        chat::write_schema(o.key("parametersJsonSchema"), tool);
                    });
                }
            });
        });
    });
    // 有严格工具时用 VALIDATED 代替 AUTO，让 Gemini 按模式校验参数（同 AxonHub）。
    let strict = request.tools.iter().any(|t| t.strict);
    let choice = request.tool_choice.as_ref();
    if choice.is_some() || strict {
        o.object("toolConfig", |o| {
            o.object("functionCallingConfig", |o| {
                o.str(
                    "mode",
                    match choice {
                        None | Some(Choice::Auto) if strict => "VALIDATED",
                        None | Some(Choice::Auto) => "AUTO",
                        Some(Choice::None) => "NONE",
                        Some(Choice::Required | Choice::Tool(_)) => "ANY",
                        Some(Choice::Search) => unreachable!("Gemini cannot force native web search"),
                    },
                );
                if let Some(Choice::Tool(name)) = choice {
                    o.list("allowedFunctionNames", |l| l.str(name));
                }
            });
        });
    }
}

fn write_config(o: &mut Object<'_>, request: &Request<'_>, context: &mut Context<'_>) {
    if let Some(limit) = request.max_tokens {
        o.put("maxOutputTokens", limit);
    }
    for (key, value) in [
        ("temperature", request.temperature),
        ("topP", request.top_p),
        ("topK", request.top_k),
        ("seed", request.seed),
        ("presencePenalty", request.presence_penalty),
        ("frequencyPenalty", request.frequency_penalty),
    ] {
        if let Some(raw) = value {
            o.raw(key, raw);
        }
    }
    if !request.stop.is_empty() {
        o.list("stopSequences", |l| request.stop.iter().for_each(|s| l.str(s)));
    }
    if let Some(reasoning) = request.reasoning {
        let off = reasoning.off();
        o.object("thinkingConfig", |o| {
            o.put("includeThoughts", !off && !request.hide_thoughts);
            // 强度由模型定时只要思考文字，预算和档位都不写。
            if reasoning.auto() {
                return;
            }
            if context.gemini_budget() {
                let forced = context.about.thinks == about::ALWAYS_THINKING || context.model_lower.contains("pro");
                let least = if off && !forced { 0 } else { MIN_BUDGET };
                o.put("thinkingBudget", reasoning.budget().clamp(least, MAX_BUDGET));
                if off && forced {
                    context.lose(Field::Reasoning);
                }
            } else {
                // 知道这个型号有哪几档时按原名写；只给了预算或不知道时只分高低。
                let listed = match reasoning.effort {
                    _ if !context.exact => None,
                    _ if off => Some(context.floor).filter(|floor| *floor != Effort::None),
                    effort => effort,
                };
                let low = reasoning.effort().is_some_and(|e| e <= Effort::Low);
                let word = listed.map_or(if low { "low" } else { "high" }, |e| context.word(e));
                o.str("thinkingLevel", context.send(word));
                if off {
                    context.lose(Field::Reasoning);
                }
            }
        });
    } else if request.hide_thoughts {
        o.object("thinkingConfig", |o| o.put("includeThoughts", false));
    }
    if let Some(format) = &request.format {
        o.str("responseMimeType", "application/json");
        if let Format::Schema { schema, .. } = format {
            o.raw("responseJsonSchema", schema);
        }
    }
}

fn usage_of(node: &Node<'_>) -> Usage {
    let reasoning = node.number("thoughtsTokenCount");
    Usage {
        input: node.number("promptTokenCount") + node.number("toolUsePromptTokenCount"),
        output: node.number("candidatesTokenCount") + reasoning,
        cache_read: node.number("cachedContentTokenCount"),
        cache_write: 0,
        reasoning,
        ..Usage::default()
    }
}

fn write_usage(o: &mut Object<'_>, usage: &Usage) {
    o.object("usageMetadata", |o| {
        o.put("promptTokenCount", usage.input);
        o.put("candidatesTokenCount", usage.output.saturating_sub(usage.reasoning));
        o.put("thoughtsTokenCount", usage.reasoning);
        o.put("cachedContentTokenCount", usage.cache_read);
        o.put("totalTokenCount", usage.input + usage.output);
        usage.input_details.write_gemini(o, "promptTokensDetails");
        usage.output_details.write_gemini(o, "candidatesTokensDetails");
    });
}

fn stop_text(stop: Stop) -> &'static str {
    match stop {
        Stop::MaxTokens => "MAX_TOKENS",
        Stop::Refusal => "SAFETY",
        Stop::End | Stop::ToolUse | Stop::Sequence | Stop::Pause => "STOP",
    }
}

/// 读 Gemini 的响应。流里的每一块和整个正文同形。
#[derive(Default)]
pub struct Upstream {
    calls: u64,
    /// 搜索依据里的查询和网页，回答结束时一起给。
    queries: Vec<String>,
    found: Vec<(String, String)>,
    seen: std::collections::HashSet<String>,
    rounds: Vec<ServerSearch>,
    round_ids: HashMap<String, VecDeque<usize>>,
    pending_rounds: VecDeque<usize>,
}

struct ServerSearch {
    id: String,
    queries: Vec<String>,
    returned: bool,
}

fn server_search_kind(node: &Node<'_>) -> bool {
    let kind = node.str("toolType").or_else(|| node.str("tool_type")).unwrap_or_default();
    kind.eq_ignore_ascii_case("GOOGLE_SEARCH_WEB") || kind.eq_ignore_ascii_case("GOOGLE_SEARCH_IMAGE")
}

fn server_search_queries(args: Option<&Node<'_>>) -> Vec<String> {
    let Some(args) = args else { return Vec::new() };
    let queries = args.get("queries");
    if let Some(queries) = queries {
        if let Kind::List(items) = &queries.kind {
            return items
                .iter()
                .filter_map(Node::text)
                .filter(|query| !query.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(query) = queries.text().filter(|query| !query.is_empty()) {
            return vec![query.to_owned()];
        }
    }
    args.str("query").filter(|query| !query.is_empty()).map(str::to_owned).into_iter().collect()
}

fn next_unreturned(rounds: &[ServerSearch], queue: &mut VecDeque<usize>) -> Option<usize> {
    while let Some(at) = queue.pop_back() {
        if !rounds[at].returned {
            return Some(at);
        }
    }
    None
}

impl Upstream {
    fn server_call(&mut self, call: &Node<'_>, flow: &mut Flow) {
        if !server_search_kind(call) {
            flow.losses.add("candidates[].content.parts[].toolCall");
            return;
        }
        let at = self.rounds.len();
        let id = call.str("id").unwrap_or_default().to_owned();
        if !id.is_empty() {
            self.round_ids.entry(id.clone()).or_default().push_back(at);
        }
        self.pending_rounds.push_back(at);
        self.rounds.push(ServerSearch {
            id,
            queries: server_search_queries(call.get("args")),
            returned: false,
        });
    }

    fn server_response(&mut self, done: &Node<'_>, flow: &mut Flow) {
        let kind = done.str("toolType").or_else(|| done.str("tool_type")).unwrap_or_default();
        if !kind.is_empty() && !server_search_kind(done) {
            flow.losses.add("candidates[].content.parts[].toolResponse");
            return;
        }
        let id = done.str("id").unwrap_or_default();
        let at = if id.is_empty() {
            next_unreturned(&self.rounds, &mut self.pending_rounds)
        } else {
            self.round_ids
                .get_mut(id)
                .and_then(|queue| next_unreturned(&self.rounds, queue))
        };
        if let Some(at) = at {
            self.rounds[at].returned = true;
        } else {
            flow.losses.add("candidates[].content.parts[].toolResponse");
        }
    }

    fn part(&mut self, part: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        let seal = part.str("thoughtSignature").unwrap_or_default();
        if part.get("thought").and_then(Node::as_bool) == Some(true) {
            flow.thinking(part.str("text").unwrap_or_default());
            flow.seal(seal, false);
            return Ok(());
        }
        if let Some(call) = part.get("functionCall") {
            self.calls += 1;
            flow.signed_call(self.calls, call.str("id").unwrap_or_default(), call.str("name").unwrap_or_default(), seal);
            flow.args(self.calls, call.get("args").map_or("{}", |n| n.raw))?;
            flow.call_end(self.calls);
        } else if let Some(call) = part.get("toolCall").or_else(|| part.get("tool_call")) {
            if !seal.is_empty() {
                flow.losses.add("candidates[].content.parts[].toolCall.thoughtSignature");
            }
            self.server_call(call, flow);
        } else if let Some(done) = part.get("toolResponse").or_else(|| part.get("tool_response")) {
            if !seal.is_empty() {
                flow.losses.add("candidates[].content.parts[].toolResponse.thoughtSignature");
            }
            self.server_response(done, flow);
        } else if let Some(text) = part.get("text") {
            flow.seal_from(Some("text"), seal, false);
            flow.text(text.text().unwrap_or_default());
        } else {
            if let Some(blob) = part.get("inlineData").or_else(|| part.get("inline_data"))
                && let Some(mime) = blob.str("mimeType").or_else(|| blob.str("mime_type"))
            {
                if mime.starts_with("image/") && let Some(data) = blob.str("data") {
                    // 给 Claude 的图：签名和图一起存，不另外交给客户端。
                    if !flow.stores_seals() {
                        flow.seal_from(Some("image"), seal, false);
                    }
                    flow.image(&format!("data:{mime};base64,{data}"), seal)?;
                    return Ok(());
                }
                if flow.is_complete_body() && mime.starts_with("image/") {
                    return Err("Gemini image part has no data".to_owned());
                }
                if flow.is_complete_body() && mime.starts_with("audio/") {
                    return Err(elaina_plugin::said!("audio_output_unsupported").to_string());
                }
            }
            if flow.is_complete_body()
                && let Some(file) = part.get("fileData").or_else(|| part.get("file_data"))
                && file.str("mimeType").or_else(|| file.str("mime_type")).is_some_and(|mime| mime.starts_with("image/"))
            {
                let url = file.str("fileUri").or_else(|| file.str("file_uri")).ok_or("Gemini image file has no URI")?;
                flow.seal_from(Some("image"), seal, false);
                flow.image(url, seal)?;
                return Ok(());
            }
            if let Kind::Object(fields) = &part.kind {
                for (kind, _) in fields.0.iter().filter(|(k, _)| k != "thoughtSignature") {
                    flow.losses.add(&format!("candidates[].content.parts[].{kind}"));
                }
            }
        }
        Ok(())
    }

    /// 上游没有给出回复时，返回给用户看的原因。
    fn chunk(&mut self, data: &Node<'_>, flow: &mut Flow) -> Result<Option<String>, String> {
        // Code Assist 在外面包了一层。
        let data = data.get("response").filter(|_| data.get("candidates").is_none()).unwrap_or(data);
        if let Some(message) = chat::message_of(data) {
            return Ok(Some(message.to_owned()));
        }
        if let Some(reason) = data.at(&["promptFeedback", "blockReason"]).and_then(Node::text) {
            return Ok(Some(elaina_plugin::said!("gemini_blocked", reason = reason).to_string()));
        }
        flow.start(data.str("responseId").unwrap_or_default(), data.str("modelVersion").unwrap_or_default());
        if let Some(usage) = data.get("usageMetadata") {
            if flow.is_complete_body() {
                let input = TokenDetails::gemini(
                    usage, "promptTokensDetails", usage.get("promptTokenCount").and_then(Node::as_u64), &mut flow.losses,
                )?;
                let output = TokenDetails::gemini(
                    usage, "candidatesTokensDetails", usage.get("candidatesTokenCount").and_then(Node::as_u64), &mut flow.losses,
                )?;
                for key in ["cacheTokensDetails", "toolUsePromptTokensDetails"] {
                    if !usage.list(key).is_empty() {
                        flow.losses.add(&format!("response.usageMetadata.{key}"));
                    }
                }
                flow.token_details(input, output);
            }
            flow.usage.merge(usage_of(usage));
        }
        if data.list("candidates").len() > 1 {
            flow.losses.add("response.candidates[1..]");
        }
        let Some(candidate) = data.list("candidates").first() else { return Ok(None) };
        if flow.is_complete_body() && ["logprobsResult", "logprobs_result"].iter().any(|field| candidate.get(field).is_some()) {
            return Err(crate::logprobs::UNSUPPORTED.to_owned());
        }
        for part in candidate.get("content").map(|c| c.list("parts")).unwrap_or_default() {
            self.part(part, flow)?;
        }
        // citationMetadata 是模型直接给出的引用；groundingSupports 指向的来源才算回答用到的网页。
        let sources = candidate.get("citationMetadata").map(|m| [m.list("citationSources"), m.list("citations")]);
        let grounding = candidate.get("groundingMetadata");
        let chunks = grounding.map(|g| g.list("groundingChunks")).unwrap_or_default();
        let supports = grounding.map(|g| g.list("groundingSupports")).unwrap_or_default();
        if supports
            .iter()
            .any(|support| support.get("segment").is_some_and(|segment| !matches!(segment.kind, Kind::Null)))
        {
            flow.losses.add("response.groundingMetadata.groundingSupports[].segment");
        }
        let mut supported = std::collections::HashSet::new();
        for support in supports {
            for at in support.list("groundingChunkIndices") {
                if let Some(at) = at.as_u64().and_then(|at| usize::try_from(at).ok()) {
                    supported.insert(at);
                }
            }
        }
        for source in sources.into_iter().flatten().flatten() {
            if let Some(url) = source.str("uri").filter(|u| !u.is_empty()) {
                let title = source.str("title").unwrap_or_default().to_owned();
                flow.cite(Cite { url: url.to_owned(), title, span: None });
            }
        }
        for (at, source) in chunks
            .iter()
            .enumerate()
            .filter_map(|(at, chunk)| chunk.get("web").map(|web| (at, web)))
        {
            if !supports.is_empty() && !supported.contains(&at) {
                continue;
            }
            if let Some(url) = source.str("uri").filter(|u| !u.is_empty()) {
                let title = source.str("title").unwrap_or_default().to_owned();
                flow.cite(Cite { url: url.to_owned(), title, span: None });
            }
        }
        if let Some(g) = grounding {
            self.queries.extend(g.list("webSearchQueries").iter().filter_map(Node::text).map(str::to_owned));
        }
        for web in chunks.iter().filter_map(|c| c.get("web")) {
            let Some(url) = web.str("uri").filter(|u| u.starts_with("https://") || u.starts_with("http://")) else {
                continue;
            };
            if self.seen.insert(url.to_owned()) {
                self.found.push((url.to_owned(), web.str("title").filter(|t| !t.is_empty()).unwrap_or(url).to_owned()));
            }
        }
        if let Some(Kind::Object(fields)) = grounding.map(|g| &g.kind) {
            for (key, _) in fields.0.iter()
                .filter(|(k, _)| !matches!(&**k, "groundingChunks" | "groundingSupports" | "webSearchQueries"))
            {
                flow.losses.add(&format!("response.groundingMetadata.{key}"));
            }
        }
        match candidate.str("finishReason") {
            None | Some("FINISH_REASON_UNSPECIFIED") => {}
            Some("MAX_TOKENS") => flow.stop(Stop::MaxTokens),
            Some("SAFETY" | "RECITATION" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII" | "IMAGE_SAFETY" | "LANGUAGE"
                | "IMAGE_PROHIBITED_CONTENT" | "IMAGE_RECITATION") => {
                if flow.is_complete_body() && let Some(text) = candidate.str("finishMessage") {
                    flow.refusal(text);
                }
                flow.stop(Stop::Refusal);
            }
            // 模型写坏了工具调用，回复里什么也没有。
            Some(reason @ ("MALFORMED_FUNCTION_CALL" | "UNEXPECTED_TOOL_CALL")) => {
                return Ok(Some(elaina_plugin::said!("gemini_bad_call", reason = reason).to_string()));
            }
            Some(_) => flow.stop(Stop::End),
        }
        Ok(None)
    }
}

impl Reader for Upstream {
    fn done(&mut self, flow: &mut Flow) {
        if !self.rounds.is_empty() {
            let rounds = std::mem::take(&mut self.rounds);
            for (at, round) in rounds.into_iter().enumerate() {
                let queries = if at == 0 && round.queries.is_empty() {
                    std::mem::take(&mut self.queries)
                } else {
                    round.queries
                };
                let sources = if at == 0 { std::mem::take(&mut self.found) } else { Vec::new() };
                let raw = if round.id.is_empty() { format!("gemini_{}", at + 1) } else { round.id };
                let id = format!("{}{}", mark::MESSAGES_SEARCH, crate::signature::plain_id(&raw));
                let status =
                    if round.returned { SearchStatus::Completed } else { SearchStatus::InProgress };
                flow.searched(Searched { id, queries, sources, status });
            }
            self.queries.clear();
            self.found.clear();
            return;
        }
        if self.queries.is_empty() && self.found.is_empty() {
            return;
        }
        let id = format!("{}{}", mark::MESSAGES_SEARCH, self.calls);
        let queries = std::mem::take(&mut self.queries);
        let sources = std::mem::take(&mut self.found);
        flow.searched(Searched { id, queries, sources, status: SearchStatus::Completed });
    }

    fn event(&mut self, _name: &str, data: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        if let Some(why) = self.chunk(data, flow)? {
            flow.code_from(data.get("response").unwrap_or(data));
            flow.fail(&why);
        }
        Ok(())
    }

    fn body(&mut self, data: &Node<'_>, flow: &mut Flow) -> Result<(), String> {
        if let Some(why) = self.chunk(data, flow)? {
            return Err(why);
        }
        if !flow.stopped() {
            return Err(elaina_plugin::said!("no_candidates").to_string());
        }
        self.done(flow);
        flow.finish();
        Ok(())
    }
}

/// 写给 Gemini 客户端的流。工具调用要整个写，所以先攒着参数。
pub struct Client {
    ids: Ids,
    id: String,
    model: String,
    call: Option<(String, String, String)>,
    cites: Vec<Cite>,
    searches: Vec<Searched>,
}

impl Client {
    pub fn new(mut ids: Ids) -> Client {
        let id = ids.next("");
        Client { ids, id, model: String::new(), call: None, cites: Vec::new(), searches: Vec::new() }
    }

    fn chunk(&self, stop: Option<(Stop, &Usage)>, out: &mut String, part: Option<impl FnOnce(&mut Object<'_>)>) {
        sse(out, "", |o| {
            let cites: &[Cite] = if stop.is_some() { &self.cites } else { &[] };
            let searches = self.searches.iter().filter(|_| stop.is_some());
            write_candidate(o, stop.map(|(s, _)| (s, None)), cites, searches, |l| {
                if let Some(part) = part {
                    l.object(part);
                }
            });
            if let Some((_, usage)) = stop {
                write_usage(o, usage);
            }
            o.str("modelVersion", &self.model);
            o.str("responseId", &self.id);
        });
    }
}

fn write_candidate<'a>(
    o: &mut Object<'_>,
    stop: Option<(Stop, Option<&str>)>,
    cites: &[Cite],
    searches: impl Iterator<Item = &'a Searched>,
    parts: impl FnOnce(&mut List<'_>),
) {
    o.list("candidates", |l| {
        l.object(|o| {
            o.object("content", |o| {
                o.str("role", "model");
                o.list("parts", parts);
            });
            if let Some((stop, explanation)) = stop {
                o.str("finishReason", stop_text(stop));
                if let Some(explanation) = explanation {
                    o.str("finishMessage", explanation);
                }
            }
            let searches: Vec<_> = searches.filter(|s| s.status == SearchStatus::Completed).collect();
            if !cites.is_empty() || !searches.is_empty() {
                o.object("groundingMetadata", |o| {
                    if !searches.is_empty() {
                        o.list("webSearchQueries", |l| {
                            for query in searches.iter().flat_map(|s| &s.queries) {
                                l.str(query);
                            }
                        });
                    }
                    o.list("groundingChunks", |l| {
                        let mut seen = std::collections::HashSet::new();
                        let sources = searches.iter().flat_map(|s| &s.sources).map(|(url, title)| (url, title));
                        for (url, title) in cites.iter().map(|c| (&c.url, &c.title)).chain(sources) {
                            if !seen.insert(url) {
                                continue;
                            }
                            l.object(|o| {
                                o.object("web", |o| {
                                    o.str("uri", url);
                                    o.str("title", title);
                                });
                            });
                        }
                    });
                });
            }
            o.put("index", 0);
        });
    });
}

fn write_thought(o: &mut Object<'_>, text: &str) {
    o.str("text", text);
    o.put("thought", true);
}

fn write_image(o: &mut Object<'_>, mime: &str, data: &str) {
    o.object("inlineData", |o| {
        o.str("mimeType", mime);
        o.str("data", data);
    });
}

fn write_call(o: &mut Object<'_>, id: &str, name: &str, args: &str) {
    o.object("functionCall", |o| {
        o.str("id", id);
        o.str("name", name);
        o.raw("args", object_text(args));
    });
}

impl Write for Client {
    fn start(&mut self, _id: &str, model: &str, _out: &mut String) {
        model.clone_into(&mut self.model);
    }

    fn text(&mut self, text: &str, out: &mut String) {
        self.chunk(None, out, Some(|o: &mut Object<'_>| o.str("text", text)));
    }

    fn image(&mut self, url: &str, out: &mut String) {
        if let Some((mime, data)) = data_url(url) {
            self.chunk(None, out, Some(|o: &mut Object<'_>| write_image(o, mime, data)));
        }
    }

    fn searched(&mut self, found: &Searched, _out: &mut String) {
        self.searches.push(found.clone());
    }

    fn cite(&mut self, cite: &Cite, _out: &mut String) {
        self.cites.push(cite.clone());
    }

    fn thinking(&mut self, text: &str, out: &mut String) {
        self.chunk(None, out, Some(|o: &mut Object<'_>| write_thought(o, text)));
    }

    /// Gemini 客户端不拿签名，见 `signature::for_client`。
    fn seal(&mut self, _seal: Option<&str>, _out: &mut String) {}

    fn call(&mut self, id: &str, name: &str, origin: Option<&Name>, _out: &mut String) {
        let name = origin.map_or(name, |n| &n.name).to_owned();
        self.call = Some((self.ids.or_new(id, "call_"), name, String::new()));
    }

    fn args(&mut self, text: &str, _out: &mut String) {
        if let Some((_, _, args)) = &mut self.call {
            args.push_str(text);
        }
    }

    fn call_end(&mut self, out: &mut String) {
        if let Some((id, name, args)) = self.call.take() {
            self.chunk(None, out, Some(|o: &mut Object<'_>| write_call(o, &id, &name, &args)));
        }
    }

    fn finish(&mut self, stop: Stop, usage: &Usage, out: &mut String) {
        self.chunk(Some((stop, usage)), out, None::<fn(&mut Object<'_>)>);
    }

    fn error(&mut self, message: &str, code: &str, out: &mut String) {
        error(message, code, out);
    }
}

pub fn error(message: &str, code: &str, out: &mut String) {
    sse(out, "", |o| {
        o.object("error", |o| {
            let status = status_of_code(code);
            o.put("code", status);
            o.str("message", message);
            o.str("status", match status {
                429 => "RESOURCE_EXHAUSTED",
                400 => "INVALID_ARGUMENT",
                503 => "UNAVAILABLE",
                _ => "INTERNAL",
            });
        });
    });
}

/// 写给 Gemini 客户端的整个响应。
pub fn answer(answer: &Answer, ids: &mut Ids, out: &mut String) {
    let refusal = answer.refusal();
    let stop = if refusal.is_some() { Stop::Refusal } else { answer.stop };
    json::object(out, |o| {
        let searches = answer.pieces.iter().filter_map(|p| match p {
            Piece::Search(found) => Some(found),
            _ => None,
        });
        write_candidate(o, Some((stop, refusal.as_deref())), &answer.cites, searches, |l| {
            for piece in &answer.pieces {
                match piece {
                    Piece::Text(text, _) => l.object(|o| o.str("text", text)),
                    Piece::Image(url) => {
                        if let Some((mime, data)) = data_url(url) {
                            l.object(|o| write_image(o, mime, data));
                        }
                    }
                    Piece::Search(_) | Piece::Refusal(_) => {}
                    Piece::Thinking { text, .. } if text.is_empty() => {}
                    Piece::Thinking { text, .. } => l.object(|o| write_thought(o, text)),
                    Piece::Call { id, name, args, .. } => l.object(|o| write_call(o, id, name, args)),
                }
            }
        });
        write_usage(o, &answer.usage);
        o.str("modelVersion", &answer.model);
        o.str("responseId", &ids.next(""));
    });
}
