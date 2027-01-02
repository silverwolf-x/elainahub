//! 协议转换：Chat、Responses、Messages、Gemini 四种协议互转，流式和非流式都行。
//! 先读成中间表示（`ir`），再按目标协议写出。每个协议一个读取函数、一个写出函数。
//!
//! 签名标记、推理回传、自定义工具、缓存断点各是一个文件和一个设置开关。
use std::{borrow::Cow, sync::Arc};

use elaina_plugin::{About, ConvertView, Host, Live, Out, Plugin, RecordView, about, class, event, hook, plugin, protocol};
use elaina_plugin::convert_flags::{AUTO_CACHE, NO_REPLAY, PADDED};

mod aisdk;
mod cache_marks;
mod carry;
mod chat;
mod custom_tools;
mod flow;
mod gemini;
mod hosted;
mod images;
mod ir;
mod json;
mod logprobs;
mod messages;
mod models;
mod names;
mod pairs;
mod responses;
mod search;
mod signature;
mod token_details;

use flow::{Collector, Flow, Ids, Links, Reader, Setup, Writer};
use ir::{Choice, Effort, Field, Losses, Part, Reasoning, Request};
use json::Node;

struct Settings {
    ai_sdk: bool,
    signature: bool,
    /// 上游没给签名时给 Claude 客户端的思考补伪造签名。
    fake_signature: bool,
    reasoning_carry: bool,
    custom_tools: bool,
    cache_marks: bool,
    auto_cache: bool,
    loss_report: bool,
    strict: bool,
    /// 只有原厂能执行的工具：拒绝整个请求，还是去掉它继续。
    drop_hosted: bool,
    claude_search: bool,
    paid_search: bool,
    max_tokens: u64,
}

impl Settings {
    fn parse(text: &str) -> Result<Settings, String> {
        let all = json::parse(text.as_bytes())?;
        let on = |key: &str| all.get(key).and_then(Node::as_bool).unwrap_or(true);
        Ok(Settings {
            ai_sdk: on("ai_sdk"),
            signature: on("signature"),
            fake_signature: on("fake_signature"),
            reasoning_carry: on("reasoning_carry"),
            custom_tools: on("custom_tools"),
            cache_marks: on("cache_marks"),
            auto_cache: on("auto_cache"),
            loss_report: on("loss_report"),
            strict: all.get("strict").and_then(Node::as_bool) == Some(true),
            drop_hosted: all.str("hosted_tools") == Some("drop"),
            claude_search: all.get("claude_search").and_then(Node::as_bool) == Some(true),
            paid_search: all.get("paid_search").and_then(Node::as_bool) == Some(true),
            max_tokens: all.get("max_tokens").and_then(Node::as_u64).unwrap_or(32_000),
        })
    }
}

/// 一次请求转换要知道的事。
struct Context<'c> {
    history: carry::Policy,
    client: u8,
    class: u8,
    /// 上游的模型名。
    model: &'c str,
    model_lower: &'c str,
    stream: bool,
    quirks: &'c Node<'c>,
    settings: &'c Settings,
    /// 上游是哪家，写在签名标记里。
    vendor: String,
    losses: Losses,
    /// 价表对上游模型的说法。
    about: About,
    /// 知道上游收哪几档，强度按原名写，不套 OpenAI 的写法。
    exact: bool,
    /// 要关掉推理时写哪一档：上游收 `none` 就是它，否则是最低一档。
    floor: Effort,
    /// 写进上游请求的强度，报给主程序记录。
    sent: Option<&'static str>,
    /// 给历史回复补了空思考，报给主程序。
    padded: bool,
}

impl Context<'_> {
    fn lose(&mut self, field: Field) {
        self.losses.add(field.path(self.client));
    }

    fn quirk(&self, key: &str) -> Option<bool> {
        self.quirks.get(key).and_then(Node::as_bool)
    }

    /// 转换后没人能执行的工具。
    fn hosted(&self, kind: &str) -> Result<(), String> {
        if self.settings.drop_hosted {
            return Ok(());
        }
        Err(elaina_plugin::said!("tool_unrunnable", kind = kind).to_string())
    }

    fn adaptive(&self) -> bool {
        let wire = self.about.wire;
        wire & about::ADAPTIVE != 0
            || wire & about::NOT_ADAPTIVE == 0 && models::claude(self.model).is_some_and(|v| v >= (4, 6))
    }

    /// Gemini 写预算还是档位：价表说了就听价表的，没说按型号名。
    fn gemini_budget(&self) -> bool {
        let wire = self.about.wire;
        wire & about::BUDGET != 0 || wire & about::LEVEL == 0 && self.model_lower.contains("gemini-2")
    }

    /// 写给上游的强度名。
    fn word(&self, effort: Effort) -> &'static str {
        if self.exact && effort == Effort::Max { "max" } else { effort.openai() }
    }

    /// 记下要写进上游请求的强度名。
    fn send(&mut self, word: &'static str) -> &'static str {
        self.sent = Some(word);
        word
    }

    fn max_tokens(&self) -> u64 {
        self.quirks.get("max_tokens").and_then(Node::as_u64).unwrap_or(self.settings.max_tokens)
    }
}

fn reader(upstream: u8) -> Box<dyn Reader> {
    match upstream {
        protocol::RESPONSES => Box::new(responses::Upstream::default()),
        protocol::MESSAGES => Box::new(messages::Upstream::default()),
        protocol::GEMINI => Box::new(gemini::Upstream::default()),
        _ => Box::new(chat::Upstream::default()),
    }
}

fn writer(client: u8, ids: Ids, usage_chunk: bool, tools: Option<Arc<responses::ToolSettings>>) -> Box<dyn Writer> {
    match client {
        protocol::RESPONSES => Box::new(responses::Client::new(ids, tools)),
        protocol::MESSAGES => Box::new(messages::Client::new(ids)),
        protocol::GEMINI => Box::new(gemini::Client::new(ids)),
        _ => Box::new(chat::Client::new(ids, usage_chunk)),
    }
}

fn collector(client: u8, ids: Ids, tools: Option<Arc<responses::ToolSettings>>) -> Box<dyn Writer> {
    Box::new(Collector::new(
        ids, tools,
        match client {
            protocol::RESPONSES => responses::answer,
            protocol::MESSAGES => messages::answer,
            protocol::GEMINI => gemini::answer,
            _ => chat::answer,
        },
    ))
}

fn error(client: u8, message: &str, out: &mut String) {
    // 网关自己发现的断流，没有上游的错误码。
    match client {
        protocol::RESPONSES => responses::error(message, "", out),
        protocol::MESSAGES => messages::error(message, "", out),
        protocol::GEMINI => gemini::error(message, "", out),
        _ => chat::error(message, "", out),
    }
}

struct Translate {
    host: Host,
    settings: Live<Settings>,
}

struct Turn {
    tools: Option<Arc<responses::ToolSettings>>,
    client: u8,
    upstream: u8,
    seed: u64,
    reader: Box<dyn Reader>,
    flow: Flow,
    report: bool,
    streamed: usize,
    strict: bool,
}

enum Convert {
    /// 同协议，正文清洗过了，响应原样放过。
    Same(u8),
    Turn(Box<Turn>),
}

impl Turn {
    fn event(&mut self, kind: u8, name: &str, data: &[u8]) -> Result<(), String> {
        let flow = &mut self.flow;
        if flow.finished() {
            return Ok(());
        }
        match kind {
            event::SSE if flow.expects_logprobs() => return Err(logprobs::UNSUPPORTED.to_owned()),
            event::SSE => {
                self.streamed = self.streamed.saturating_add(data.len()).saturating_add(name.len()).saturating_add(1);
                if self.streamed > 32 * 1024 * 1024 {
                    return Err("Protocol conversion exceeds 32 MiB of stream events".into());
                }
                let ai_sdk = self.client == aisdk::CLIENT;
                if self.upstream == protocol::CHAT && name == "error" {
                    let parsed = json::parse(data.trim_ascii());
                    let message = match &parsed {
                        Ok(node) => Cow::Borrowed(
                            node.get("error").and_then(|error| chat::error_reason(node, error))
                                .or_else(|| chat::error_reason(node, node))
                                .unwrap_or_default(),
                        ),
                        Err(_) => String::from_utf8_lossy(data),
                    };
                    flow.fail(if message.trim().is_empty() { chat::NO_ERROR_REASON } else { &message });
                    return Ok(());
                }
                match data.trim_ascii() {
                    b"" => {}
                    b"[DONE]" if ai_sdk && !flow.started() => {
                        return Err("The upstream sent an end marker before a Chat Completions event".into());
                    }
                    b"[DONE]" if self.upstream == protocol::CHAT => {
                        self.reader.done(flow);
                        flow.finish();
                    }
                    b"[DONE]" => {}
                    data => match json::parse(data) {
                        Ok(node) => self.reader.event(name, &node, flow)?,
                        Err(error) if ai_sdk || matches!(self.upstream, protocol::RESPONSES | protocol::MESSAGES) => {
                            return Err(error);
                        }
                        Err(_) => flow.losses.add("event:(not JSON)"),
                    },
                }
            }
            event::BODY if self.client == aisdk::CLIENT => return Err("Expected a Chat Completions event stream".into()),
            event::BODY => {
                flow.whole(collector(self.client, Ids::new(self.seed), self.tools.take()));
                self.reader.body(&json::parse(data)?, flow)?;
                if self.strict {
                    refuse_losses(&flow.losses)?;
                }
            }
            event::CUT => flow.fail(std::str::from_utf8(data).unwrap_or("The upstream disconnected")),
            // Chat 和 Gemini 的流没有单独的结束事件，断开前说过为什么停就算说完。
            event::END if matches!(self.upstream, protocol::CHAT | protocol::GEMINI)
                && (flow.stopped() || self.reader.settled()) =>
            {
                self.reader.done(flow);
                flow.finish();
            }
            event::END => flow.fail("The upstream disconnected before finishing"),
            _ => {}
        }
        Ok(())
    }

    /// 把这次写出的字节和新丢的字段交出去。
    fn hand_over(&mut self, out: &Out) {
        if !self.flow.out.is_empty() {
            out.bytes(self.flow.out.as_bytes());
            self.flow.out.clear();
        }
        report(&mut self.flow.losses, self.report, out);
    }
}

/// 价表说这个型号不收采样参数。写着默认值 1 的不算丢。
fn drop_sampling(request: &mut Request<'_>, context: &mut Context<'_>) {
    let given = [
        (request.temperature.take(), Field::Temperature),
        (request.top_p.take(), Field::TopP),
        (request.top_k.take(), Field::TopK),
    ];
    for (value, field) in given {
        if value.is_some_and(|raw| raw.parse::<f64>() != Ok(1.0)) {
            context.lose(field);
        }
    }
}

/// 这段系统提示词是不是 Pi 的摘要开头。
fn opens_pi_summary(node: &Node<'_>) -> bool {
    match &node.kind {
        json::Kind::Text(text) => text.trim_ascii_start().starts_with(class::PI_SUMMARY),
        json::Kind::List(parts) => parts.iter().any(|part| part.get("text").is_some_and(opens_pi_summary)),
        json::Kind::Object(_) => node.get("parts").is_some_and(opens_pi_summary),
        _ => false,
    }
}

/// Pi 的摘要请求收到工具调用就报错，所以去掉工具、附带的选择和搜索来源，逐项记丢失，其余字段照抄。
/// 跨协议和 Responses 直通共用。不是 Pi 摘要时返回 None。时间 O(正文)，只有 Pi 摘要多用 O(正文) 空间。
fn without_pi_tools(body: &Node<'_>, losses: &mut Losses) -> Option<String> {
    let json::Kind::Object(fields) = &body.kind else { return None };
    let top = ["instructions", "system", "systemInstruction", "system_instruction"].iter().filter_map(|key| body.get(key));
    let inner = ["input", "messages"].iter().flat_map(|key| body.list(key))
        .filter(|item| matches!(item.str("role"), Some("system" | "developer")))
        .filter_map(|item| item.get("content"));
    if !top.chain(inner).any(opens_pi_summary) {
        return None;
    }
    const SEARCH: &str = "tools[].web_search (compaction)";
    let mut out = String::with_capacity(body.raw.len());
    json::object(&mut out, |o| {
        for (key, value) in &fields.0 {
            match key.as_ref() {
                "tools" => {
                    for tool in body.list("tools") {
                        let search = tool.str("type").is_some_and(|kind| kind.starts_with("web_search"))
                            || tool.get("googleSearch").or_else(|| tool.get("google_search")).is_some();
                        losses.add(if search { SEARCH } else { "tools[] (compaction)" });
                    }
                }
                "web_search_options" => losses.add(SEARCH),
                "tool_choice" | "parallel_tool_calls" | "max_tool_calls" | "toolConfig" | "tool_config" => {
                    if !matches!(value.kind, json::Kind::Null) {
                        losses.add(key);
                    }
                }
                "include" => {
                    let all = body.list("include");
                    let search = |one: &&Node<'_>| one.text().is_some_and(|text| text.starts_with("web_search_call."));
                    let kept: Vec<_> = all.iter().filter(|one| !search(one)).collect();
                    if kept.len() == all.len() {
                        o.raw(key, value.raw);
                        continue;
                    }
                    losses.add("include[] (compaction)");
                    if !kept.is_empty() {
                        o.list(key, |l| kept.iter().for_each(|one| l.item().push_str(one.raw)));
                    }
                }
                _ => o.raw(key, value.raw),
            }
        }
    });
    Some(out)
}

/// 顶层指令只取连续前缀。中途指令保留时序，Claude 还要检查相邻轮次。
/// 时间 O(消息数 + 内容长度)，除输出及文本解码外额外空间 O(1)。
fn fit_input(request: &mut Request<'_>, context: &mut Context<'_>, target: u8) -> Result<bool, String> {
    use ir::Role;
    if target == protocol::MESSAGES {
        fit_claude(&mut request.messages, context);
    }
    let messages = &mut request.messages;
    let instruction = |role| matches!(role, Role::System | Role::Developer);
    let path = if context.client == protocol::RESPONSES { "input[].role" } else { "messages[].role" };
    let last_user = messages.iter().rposition(|m| m.role == Role::User);
    let mut safe_tail = true;
    for (i, message) in messages.iter_mut().enumerate() {
        let changed = fit_media(&mut message.parts, context, target, message.role, Some(i) == last_user)?;
        // 末尾只有思考块时，Claude 可能回退到上一条可缓存的消息。
        if message.parts.iter().any(|p| !matches!(p, Part::Thinking(_))) {
            safe_tail = !changed;
        }
    }
    if !matches!(target, protocol::MESSAGES | protocol::GEMINI) {
        return Ok(safe_tail);
    }
    let prefix = messages.iter().take_while(|m| instruction(m.role)).count();
    for mut message in messages.drain(..prefix) {
        if message.role == Role::Developer {
            context.losses.add(path);
            cache_marks::clear_parts(&mut message.parts, &mut context.losses);
        }
        for part in message.parts {
            match part {
                Part::Text(block) => request.system.push(block),
                _ => return Err(elaina_plugin::said!("unsupported_media").to_string()),
            }
        }
    }
    if messages.is_empty() {
        return Err(elaina_plugin::said!("system_only").to_string());
    }
    let native = target == protocol::MESSAGES
        && models::claude(context.model).is_some_and(|v| v >= (4, 8) && v.0 != u32::MAX);
    let mut i = 1;
    while i < messages.len() {
        if !instruction(messages[i].role) {
            i += 1;
            continue;
        }
        let start = i;
        while i < messages.len() && instruction(messages[i].role) {
            i += 1;
        }
        let allowed = native && messages[start - 1].role == Role::User
            && messages.get(i).is_none_or(|m| m.role == Role::Assistant);
        let role = if allowed { Role::System } else { Role::User };
        let tail = i == messages.len();
        for message in &mut messages[start..i] {
            if message.role != role {
                context.losses.add(path);
                cache_marks::clear_parts(&mut message.parts, &mut context.losses);
                safe_tail &= !tail;
                message.role = role;
            }
        }
    }
    if !safe_tail && let Some(mark) = request.cache.take() {
        context.losses.add(mark.path);
    }
    Ok(safe_tail)
}

/// Claude 的历史整理：去掉没有结果的服务端工具历史，拒绝预填的型号去掉末尾的助手消息，收预填的型号去掉它末尾的思考块。
/// 要在判断缓存断点之前做。时间 O(消息块数)。
fn fit_claude(messages: &mut Vec<ir::Message<'_>>, context: &mut Context<'_>) {
    use ir::Role;
    messages.retain_mut(|message| {
        let parts = &mut message.parts;
        let before = parts.len();
        parts.retain(|part| {
            let Part::Hosted(_, Some(path)) = part else { return true };
            context.losses.add(path);
            false
        });
        parts.len() == before || !parts.is_empty()
    });
    // Anthropic 只有 4.5 及更早的型号收预填，认不出版本的按最新算：
    // https://platform.claude.com/docs/en/build-with-claude/working-with-messages#putting-words-in-claudes-mouth
    if models::claude(context.model).is_some_and(|v| v >= (4, 6))
        && let Some(last) = messages.iter().rposition(|m| m.role != Role::Assistant)
        && last + 1 < messages.len()
        // 只剩开头的指令时，提出去以后就没有消息了。
        && messages[..=last].iter().any(|m| !matches!(m.role, Role::System | Role::Developer))
    {
        for mut message in messages.drain(last + 1..) {
            cache_marks::clear_parts(&mut message.parts, &mut context.losses);
        }
        context.losses.add(match context.client {
            protocol::RESPONSES => "input[].prefill",
            protocol::GEMINI => "contents[].prefill",
            _ => "messages[].prefill",
        });
    }
    // 上游不收以思考块结尾的助手消息（CLIProxyAPI `stripTrailingClaudeThinkingBlocks`）。去掉历史后可能露出它。
    let alone = messages.len() == 1;
    if let Some(last) = messages.last_mut().filter(|m| m.role == Role::Assistant) {
        let keep = last.parts.iter().rposition(|p| !matches!(p, Part::Thinking(_))).map_or(0, |at| at + 1);
        if keep < last.parts.len() && (keep > 0 || !alone) {
            last.parts.truncate(keep);
            context.lose(Field::Thinking);
            if keep == 0 {
                messages.pop();
            }
        }
    }
}

/// 只有末条用户消息直接提供的附件不可替换。返回是否改写过块，供外层工具结果和缓存判断。
fn fit_media(
    parts: &mut [Part<'_>], context: &mut Context<'_>, target: u8, role: ir::Role, strict: bool,
) -> Result<bool, String> {
    use ir::{Block, Role, Source, unsupported};
    let mut changed = false;
    for part in parts {
        if let Part::Hosted(block, _) = part {
            *part = Part::Text(block.clone());
        }
        let seal = match &*part {
            Part::Text(block) => &block.seal,
            Part::Media(media) => &media.seal,
            Part::Call(call) if target != protocol::CHAT => &call.seal,
            _ => &None,
        };
        if target != protocol::GEMINI && seal.is_some() {
            context.lose(Field::Thinking);
        }
        let kind = match part {
            Part::Refusal(_) if role != Role::Assistant => {
                return Err("Only assistant messages can contain a refusal".to_owned());
            }
            Part::Refusal(_) if !matches!(target, protocol::CHAT | protocol::RESPONSES) => {
                return Err("The target protocol cannot represent refusals in conversation history".to_owned());
            }
            Part::Result(result) => {
                if fit_media(&mut result.parts, context, target, Role::User, false)? {
                    changed = true;
                    if let Some(mark) = result.cache.take() {
                        context.losses.add(mark.path);
                    }
                }
                continue;
            }
            Part::Missing(kind) => *kind,
            Part::Media(media) => {
                let av = media.kind_av();
                let empty = match &media.source {
                    Source::Data { data, .. } => data.is_empty(),
                    Source::Url(url, _) => url.is_empty(),
                };
                let allowed = role == Role::User || role == Role::Assistant && target == protocol::GEMINI;
                let mut decoded = None;
                let fits = allowed && !empty && (media.image || match (target, &media.source) {
                    (protocol::CHAT, _) if av == Some("audio") => media.chat_audio_format().is_some(),
                    (protocol::CHAT, Source::Url(..)) => av == Some("video"),
                    (protocol::RESPONSES | protocol::MESSAGES, _) if av.is_some() => false,
                    (protocol::MESSAGES, Source::Data { mime, data }) if mime != "application/pdf" => {
                        if mime.starts_with("text/") || matches!(mime.as_ref(), "application/json" | "application/xml") {
                            decoded = messages::decoded(data).filter(|s| !s.is_empty());
                        }
                        false
                    }
                    (protocol::MESSAGES, Source::Url(url, mime)) => {
                        let path = url.split(['?', '#']).next().unwrap_or_default();
                        let ext = path.rsplit('/').next().and_then(|s| s.rsplit_once('.'));
                        mime.as_ref().map_or_else(
                            || ext.is_none_or(|(_, ext)| ext.eq_ignore_ascii_case("pdf")),
                            |mime| mime == "application/pdf",
                        )
                    }
                    _ => true,
                });
                if fits {
                    if !matches!(target, protocol::CHAT | protocol::RESPONSES) && media.detail.take().is_some() {
                        context.losses.add("messages[].content[].image_url.detail");
                    }
                    continue;
                }
                if let Some(mark) = media.cache.take() {
                    context.losses.add(mark.path);
                }
                if let Some(text) = decoded {
                    *part = Part::Text(Block::new(text));
                    changed = true;
                    continue;
                }
                if media.image { "image" } else { av.unwrap_or("file") }
            }
            _ => continue,
        };
        if strict {
            return Err(unsupported());
        }
        let key = format!("attachment_{kind}");
        let note = context.quirks.str(&key).ok_or_else(unsupported)?;
        context.losses.add(&key);
        *part = Part::Text(Block::new(note.to_owned()));
        changed = true;
    }
    Ok(changed)
}

/// 点名的工具可能没有带过去，留着会被上游拒绝，改成由模型自己选。
/// 一个工具都不剩时，写出函数不写 `tools`、`tool_choice` 和并行开关。O(工具数)。
fn settle_choice(request: &mut Request<'_>, context: &mut Context<'_>) {
    let search = request.search.as_ref();
    let gone = match &request.tool_choice {
        Some(Choice::Tool(name)) => !request.tools.iter().any(|tool| tool.name == *name),
        Some(Choice::Required) => request.tools.is_empty() && search.is_none(),
        _ => false,
    };
    if gone {
        request.tool_choice = Some(Choice::Auto);
        context.lose(Field::Choice);
    }
}

/// 把客户端要的强度对到上游收的档位上。价表按型号写了档位就用它，没写才用渠道的 `efforts`；
/// 关闭开关与开启后的档位分开判断。时间 O(档数 + 型号长度)，额外空间 O(1)。
fn fit_effort(request: &mut Request<'_>, context: &mut Context<'_>, upstream: u8) {
    let Some(reasoning) = request.reasoning else { return };
    if context.about.thinks == about::NO_THINKING {
        request.reasoning = None;
        if !reasoning.off() {
            context.lose(Field::Reasoning);
        }
        return;
    }
    let levels = match context.about.efforts {
        0 => {
            let listed = context.quirks.list("efforts").iter().filter_map(|e| Effort::parse(e.text()?));
            listed.fold(0u8, |all, e| all | 1 << e as u8)
        }
        levels => levels,
    };
    // 开着推理时不会改成 `none`。
    let nearest = |want: Effort| {
        let fits = Effort::ALL.into_iter().skip(1).filter(|e| levels & (1 << *e as u8) != 0);
        // 一样近时取高的。
        fits.min_by_key(|e| ((*e as u8).abs_diff(want as u8), std::cmp::Reverse(*e)))
    };
    // LiteLLM 的单档标注可能不全。DeepSeek Responses 明确收 none，其他未知型号不冒险发。
    // https://api-docs.deepseek.com/api/create-response/
    let off_bit = 1u8 << Effort::None as u8;
    context.exact = levels & !off_bit != 0;
    if reasoning.off() {
        let name = context.model_lower.rsplit('/').next().unwrap_or_default();
        let deepseek = upstream == protocol::RESPONSES
            && (context.vendor == "deepseek" || name.starts_with("deepseek-"));
        let none = context.about.thinks != about::ALWAYS_THINKING
            && context.about.wire & about::NO_NONE == 0
            && (levels & off_bit != 0 || deepseek);
        context.floor = if none { Effort::None } else { nearest(Effort::Minimal).unwrap_or(Effort::Low) };
        return;
    }
    if !context.exact {
        return;
    }
    // 只给了预算、上游也收预算的，预算原样带过去。
    let budgeted = reasoning.effort.is_none() && match upstream {
        protocol::MESSAGES => !context.adaptive(),
        protocol::GEMINI => context.gemini_budget(),
        _ => false,
    };
    if budgeted {
        return;
    }
    let Some(want) = reasoning.effort() else { return };
    if levels & (1 << want as u8) == 0
        && let Some(effort) = nearest(want)
    {
        request.reasoning = Some(Reasoning { effort: Some(effort), budget: None });
    }
}

fn report(losses: &mut Losses, on: bool, out: &Out) {
    for path in losses.list.iter().skip(losses.told).filter(|_| on) {
        out.loss(path);
    }
    losses.told = losses.list.len();
}

fn refuse_losses(losses: &Losses) -> Result<(), String> {
    if losses.list.is_empty() {
        return Ok(());
    }
    Err(elaina_plugin::said!("strict_loss", fields = losses.list.join(", ")).to_string())
}

impl Plugin for Translate {
    const HOOKS: u32 = hook::CONVERT | hook::RECORD;
    type Convert = Convert;

    fn create(host: Host, settings: &str) -> Result<Self, String> {
        Ok(Translate { host, settings: Live::new(Settings::parse(settings)?) })
    }

    fn configure(&self, settings: &str) -> Result<(), String> {
        self.settings.set(Settings::parse(settings)?);
        Ok(())
    }

    /// 把转换丢掉的字段存下来。每次尝试至多 32 行，没有转换的请求不分配内存。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        for t in view.tries.items() {
            let Some(losses) = t.losses.text().filter(|l| !matches!(*l, "" | "[]")) else { continue };
            let paths: Vec<String> = serde_json::from_str(losses).map_err(|e| elaina_plugin::said!("losses_bad", detail = e.to_string()).to_string())?;
            for path in &paths {
                out.row("", &[view.time_ms.into(), view.request.id.into(), t.seq.into(), path.as_str().into(), t.channel.into(), t.model_sent.into()]);
            }
        }
        Ok(())
    }

    /// 时间和空间 O(正文字节数)：解析一次，写一次。
    fn convert_open(&self, view: &ConvertView<'_>, out: &Out) -> Result<Convert, String> {
        let settings = self.settings.get();
        if view.request.path.text() == Some("/ai-sdk") {
            if !settings.ai_sdk || view.to != protocol::CHAT {
                return Err(elaina_plugin::said!("aisdk_disabled").to_string());
            }
            let model = view.model.text().unwrap_or_default();
            let mut losses = Losses::default();
            let body = aisdk::request(view.body.bytes().unwrap_or_default(), model, &mut losses)?;
            out.bytes(&body);
            report(&mut losses, settings.loss_report, out);
            let seed = seed(view.request.id);
            let flow = Flow::new(
                Setup {
                    seed,
                    client: aisdk::CLIENT,
                    upstream: protocol::CHAT,
                    vendor: String::new(),
                    model: model.to_owned(),
                    names: names::Names::default(),
                    logprobs: false,
                    keep_seals: false,
                    carry: settings.reasoning_carry,
                    forge: false,
                    losses,
                    hide: false,
                    links: None,
                },
                Box::new(aisdk::Client::new(Ids::new(seed))),
            );
            let turn = Turn {
                tools: None,
                client: aisdk::CLIENT,
                upstream: protocol::CHAT,
                seed,
                reader: reader(protocol::CHAT),
                flow,
                report: settings.loss_report,
                streamed: 0,
                strict: false,
            };
            return Ok(Convert::Turn(Box::new(turn)));
        }
        let input = view.body.bytes().unwrap_or_default();
        let body = json::parse(input)?;
        let mut losses = Losses::default();
        let shared = view.from != view.to || view.from == protocol::RESPONSES;
        let stripped = (shared && view.request.class == class::COMPACTION)
            .then(|| without_pi_tools(&body, &mut losses)).flatten();
        let body = match &stripped {
            Some(text) => json::parse(text.as_bytes())?,
            None => body,
        };
        let quirks = json::parse(view.quirks.bytes().filter(|q| !q.is_empty()).unwrap_or(b"{}"))
            .map_err(|e| elaina_plugin::said!("quirk_bad", detail = serde_json::from_str::<serde_json::Value>(&e).unwrap_or_else(|_| e.to_string().into())).to_string())?;
        let (client, upstream) = (view.from, view.to);
        let model = view.model.text().unwrap_or_default();
        let model_lower = if client == upstream { String::new() } else { model.to_ascii_lowercase() };
        let mut context = Context {
            history: carry::Policy::new(settings.reasoning_carry, &body, &quirks,
                upstream == protocol::CHAT && quirks.str("vendor") == Some("mistral")),
            client,
            class: view.request.class,
            model,
            model_lower: &model_lower,
            stream: view.stream != 0,
            quirks: &quirks,
            settings: &settings,
            vendor: quirks.str("vendor").unwrap_or(signature::vendor_of(upstream)).to_owned(),
            losses,
            about: view.about,
            exact: false,
            floor: Effort::Low,
            sent: None,
            padded: false,
        };
        if client == upstream {
            if client == protocol::CHAT {
                let clean = chat::native_request(&body, &mut context);
                let flags = if context.padded { PADDED } else { 0 };
                out.put(elaina_plugin::op::BYTES, flags, elaina_plugin::Str::new(clean.as_deref().map_or(input, str::as_bytes)), elaina_plugin::Str::NONE);
                if let Some(word) = context.sent {
                    out.effort(word);
                }
                return Ok(Convert::Same(client));
            }
            let Context { model, vendor, history, mut losses, .. } = context;
            let mut padded = false;
            let clean = signature::scrub(body.raw, &body, client, model, &vendor, history, &mut padded, &mut losses);
            let flags = if padded { PADDED } else { 0 };
            out.put(elaina_plugin::op::BYTES, flags, clean.as_str().into(), elaina_plugin::Str::NONE);
            report(&mut losses, settings.loss_report, out);
            return Ok(Convert::Same(client));
        }
        let audio = |list: &[Node<'_>]| list.iter().any(|mode| mode.text().is_some_and(|mode| mode.eq_ignore_ascii_case("audio")));
        let audio_output = match client {
            protocol::CHAT => body.get("audio").is_some() || audio(body.list("modalities")),
            protocol::GEMINI => ["generationConfig", "generation_config"].iter().filter_map(|key| body.get(key)).any(|config| {
                audio(config.list("responseModalities")) || audio(config.list("response_modalities"))
            }),
            _ => false,
        };
        if audio_output {
            return Err(elaina_plugin::said!("audio_output_unsupported").to_string());
        }
        let tools = (client == protocol::RESPONSES).then(|| Arc::new(responses::ToolSettings::read(&body)));
        let mut request = match client {
            protocol::RESPONSES => responses::read(body, &mut context),
            protocol::MESSAGES => messages::read(body, &mut context),
            protocol::GEMINI => gemini::read(body, &mut context),
            _ => chat::read(body, &mut context),
        }?;
        if request.reasoning.is_some_and(|r| r.off()) && context.quirk("reasoning_retry") != Some(true) {
            context.history = Default::default();
        }
        if request.logprobs.is_some() && (context.stream || !logprobs::supported(client, upstream)) {
            return Err(logprobs::UNSUPPORTED.to_owned());
        }
        let links = links(self.host, view, &context);
        if client == protocol::MESSAGES && let Some(links) = &links {
            let budget = if quirks.get("image_budget").is_some() { quirks.number("image_budget") } else { 32 << 20 };
            images::restore(&mut request, links, upstream, budget, settings.signature,
                quirks.str("image_gone").unwrap_or("图片已过期"));
        }
        signature::bind(&mut request, &mut context.losses);
        pairs::apply(&mut request, client, &mut context.losses);
        let safe_tail = fit_input(&mut request, &mut context, upstream)?;
        if context.about.wire & about::NO_SAMPLING != 0 {
            drop_sampling(&mut request, &mut context);
        }
        let names = if client == protocol::CHAT && upstream == protocol::RESPONSES {
            names::chat_responses(&mut request)
        } else {
            names::apply(&mut request, upstream)?
        };
        search::settle(&mut request, &mut context, upstream)?;
        settle_choice(&mut request, &mut context);
        fit_effort(&mut request, &mut context, upstream);
        // 要在去掉断点之前看客户端标没标。`auto_cache` 怪癖是网关在上游拒绝这个字段后重试时加的。
        let auto = upstream == protocol::MESSAGES
            && safe_tail
            && client != protocol::MESSAGES
            && settings.cache_marks
            && settings.auto_cache
            && context.quirk("auto_cache") != Some(false)
            && cache_marks::wants_auto(&mut request);
        if upstream == protocol::MESSAGES && settings.cache_marks {
            cache_marks::trim(&mut request, &mut context.losses);
        } else {
            cache_marks::clear(&mut request, &mut context.losses);
        }
        if auto {
            request.cache = Some(cache_marks::automatic());
        }
        let mut text = String::with_capacity(view.body.bytes().map_or(0, <[u8]>::len) + 1024);
        match upstream {
            protocol::RESPONSES => responses::write(&request, &mut context, &mut text),
            protocol::MESSAGES => messages::write(&request, &mut context, &mut text),
            protocol::GEMINI => gemini::write(&request, &mut context, &mut text),
            _ => chat::write(&request, &mut context, &mut text),
        }
        if settings.strict {
            refuse_losses(&context.losses)?;
        }
        let cache = if auto { AUTO_CACHE } else { 0 };
        let search = if request.search.is_some() { NO_REPLAY } else { 0 };
        let padded = if context.padded { PADDED } else { 0 };
        out.put(elaina_plugin::op::BYTES, cache | search | padded, text.as_str().into(), elaina_plugin::Str::NONE);
        let Context { model, vendor, mut losses, sent, .. } = context;
        if let Some(word) = sent {
            out.effort(word);
        }
        report(&mut losses, settings.loss_report, out);
        let seed = seed(view.request.id);
        let flow = Flow::new(
            Setup {
                seed,
                client,
                upstream,
                vendor,
                model: model.to_owned(),
                names,
                logprobs: request.logprobs.is_some(),
                keep_seals: settings.signature,
                carry: settings.reasoning_carry,
                forge: settings.fake_signature && settings.signature,
                losses,
                hide: request.hide_thoughts,
                links,
            },
            // 客户端要整段回复、上游却只给流时，事件攒起来最后写一次。
            match view.stream {
                0 => collector(client, Ids::new(seed), tools.clone()),
                _ => writer(client, Ids::new(seed), request.usage_chunk, tools.clone()),
            },
        );
        let turn = Turn {
            tools,
            client,
            upstream,
            seed,
            reader: reader(upstream),
            flow,
            report: settings.loss_report,
            streamed: 0,
            strict: settings.strict,
        };
        Ok(Convert::Turn(Box::new(turn)))
    }

    /// 时间 O(事件长度)。流的空间是没写完的那一块；写给 Responses 客户端时是整个输出。
    fn convert_event(&self, state: &mut Convert, kind: u8, name: &str, data: &[u8], out: &Out) -> Result<(), String> {
        match state {
            Convert::Turn(turn) => {
                turn.event(kind, name, data)?;
                turn.hand_over(out);
            }
            Convert::Same(client) => match kind {
                event::SSE => {
                    let mut frame = Vec::with_capacity(name.len() + data.len() + 16);
                    if !name.is_empty() {
                        frame.extend([b"event: ", name.as_bytes(), b"\n"].concat());
                    }
                    for line in data.split(|b| *b == b'\n') {
                        frame.extend([b"data: ", line, b"\n"].concat());
                    }
                    frame.push(b'\n');
                    out.bytes(&frame);
                }
                event::BODY => out.bytes(data),
                event::CUT => {
                    let mut text = String::new();
                    error(*client, std::str::from_utf8(data).unwrap_or("The upstream disconnected"), &mut text);
                    out.bytes(text.as_bytes());
                }
                _ => {}
            },
        }
        Ok(())
    }
}

/// Claude 和 Codex 客户端要链接：Messages 回复放不下图，Codex 不把 `image_generation_call` 存盘。
fn links(host: Host, view: &ConvertView<'_>, context: &Context<'_>) -> Option<Links> {
    let headers = &view.request.headers;
    let wants = view.from == protocol::MESSAGES
        || view.from == protocol::RESPONSES && headers.find("user-agent").is_some_and(|a| a.to_ascii_lowercase().contains("codex"));
    let at = headers.find("x-elaina-image-base").filter(|_| wants)?;
    let (local, base) = at.strip_prefix("local ").map_or((false, at), |base| (true, base));
    let source = serde_json::json!([view.to, context.vendor, context.model, context.quirks.number("image_channel")]).to_string();
    let client = view.request.client.text().unwrap_or_default().to_owned();
    Some(Links { host, base: base.to_owned(), local, source, client })
}

/// 编号的种子。两次请求不同就行，不用随机。
fn seed(request: u64) -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_nanos() as u64);
    (now ^ request.rotate_left(40)).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

plugin!(Translate);
