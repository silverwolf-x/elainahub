//! 协议转换的一致性用例，15 类，外加历史推理、自定义工具、跨厂商签名，和两个出过错的地方。
//! 全部经过插件的函数表，和主程序调用时一样。再把五个开关逐个关掉：只有归它管的用例会变。
use std::ffi::c_void;

use elaina_plugin::{
    About, ConvertView, Headers, Host, List, Out, RequestView, Str, This, VTable, Value as Cell, Visit, event, op, status,
};
use elaina_plugin::convert_flags::NO_REPLAY;
use serde_json::{Value, json};

const CHAT: u8 = 0;
const RESPONSES: u8 = 1;
const MESSAGES: u8 = 2;
const GEMINI: u8 = 3;

type Check = Result<(), String>;

macro_rules! same {
    ($left:expr, $right:expr) => {
        let (left, right) = (&$left, &$right);
        if left != right {
            return Err(format!("第 {} 行：\n  得到 {left:?}\n  应为 {right:?}", line!()));
        }
    };
}

macro_rules! holds {
    ($what:expr, $($seen:tt)*) => {
        if !$what {
            return Err(format!("第 {} 行：{} 不成立：{}", line!(), stringify!($what), format!($($seen)*)));
        }
    };
}

#[derive(Default)]
struct Sink {
    bytes: Vec<u8>,
    flags: u64,
    effort: Option<String>,
    losses: Vec<String>,
    error: String,
}

extern "C" fn put(ctx: *mut c_void, op: u32, n: u64, a: Str<'_>, _b: Str<'_>) {
    // SAFETY: `ctx` 是 `out` 里的 `Sink`，调用期间有效。
    let sink = unsafe { &mut *ctx.cast::<Sink>() };
    let text = || a.text().unwrap_or_default().to_owned();
    match op {
        op::BYTES => {
            sink.flags |= n;
            sink.bytes.extend(a.bytes().unwrap_or_default());
        }
        op::LOSS => sink.losses.push(text()),
        op::EFFORT => sink.effort = Some(text()),
        op::ERROR => sink.error = text(),
        _ => sink.error = format!("转换插件用了操作 {op}"),
    }
}

fn out(sink: &mut Sink) -> Out {
    Out { ctx: (&raw mut *sink).cast(), put }
}

extern "C" fn log(_: *const c_void, _: u8, _: Str<'_>) {}
extern "C" fn query(_: *const c_void, _: Str<'_>, _: List<'_, Cell<'_>>, _: Out) -> u8 {
    status::FAILED
}
extern "C" fn image_header(_: *const c_void, name: Str<'_>) -> Str<'static> {
    match name.text() {
        Some("host") => "localhost".into(),
        Some("x-elaina-image-base") => "https://gateway.test".into(),
        Some("user-agent") => "codex/1".into(),
        _ => Str::NONE,
    }
}
extern "C" fn no_headers(_: *const c_void, _: Visit, _: *mut c_void) {}

struct Kit {
    settings: Value,
    table: &'static VTable,
    plugin: This,
    about: About,
    quirks: Value,
}

extern "C" fn channels(_: *const std::ffi::c_void, _: Out) {}
const IMAGE: &str = "00001000aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.png";
thread_local! {
    static STORED: std::cell::RefCell<(String, String)> = Default::default();
}
extern "C" fn keep_image(_: *const c_void, url: Str<'_>, meta: Str<'_>, out: Out) {
    STORED.with(|slot| *slot.borrow_mut() = (url.text().unwrap_or_default().into(), meta.text().unwrap_or_default().into()));
    out.put(op::RESULT, 0, IMAGE.into(), Str::NONE);
}
extern "C" fn load_image(_: *const c_void, name: Str<'_>, out: Out) {
    if name.text() == Some(IMAGE) {
        STORED.with(|slot| {
            let pair = slot.borrow();
            out.put(op::RESULT, 0, pair.0.as_str().into(), pair.1.as_str().into());
        });
    }
}

struct Turn<'k> {
    kit: &'k Kit,
    state: *mut c_void,
    /// 发给上游的正文。
    raw: String,
    sent: Value,
    losses: Vec<String>,
    flags: u64,
}

/// 主程序按型号查好的历史思考规则，和 `crates/base/src/channels/reasoning.toml` 一致。
fn rule(model: &str) -> Value {
    let model = model.to_ascii_lowercase();
    if model.contains("deepseek") {
        json!({"reasoning_field": "reasoning_text", "reasoning_every": true})
    } else if model.contains("mimo") {
        json!({"reasoning_field": "reasoning_text"})
    } else if ["kimi", "glm-", "minimax"].iter().any(|name| model.contains(name)) {
        json!({"reasoning_field": "summary_text"})
    } else {
        json!({})
    }
}

impl Kit {
    fn new(settings: &Value) -> Kit {
        let table = translate::ENTRY.vtable;
        let host = Host { ctx: std::ptr::null(), log, query, channels, keep_image, load_image };
        let mut sink = Sink::default();
        let plugin = (table.create)(&host, settings.to_string().as_str().into(), &out(&mut sink));
        assert!(!plugin.is_null(), "{}", sink.error);
        Kit { settings: settings.clone(), table, plugin, about: About::default(), quirks: json!({}) }
    }

    fn open(&self, pair: (u8, u8), model: &str, stream: bool, body: &str) -> Result<Turn<'_>, String> {
        let mut quirks = self.quirks.clone();
        quirks.as_object_mut().unwrap().extend(rule(model).as_object().unwrap().clone());
        self.open_with(0, &quirks, pair, model, stream, body)
    }

    fn open_with(&self, class: u8, quirks: &Value, (from, to): (u8, u8), model: &str, stream: bool, body: &str)
        -> Result<Turn<'_>, String> {
        let request = RequestView {
            protocol: from,
            operation: 0,
            class,
            stream: stream.into(),
            id: 1,
            client: Str::NONE,
            model: Str::NONE,
            session: 0,
            effort: Str::NONE,
            tier: Str::NONE,
            top_p: f64::NAN,
            body_bytes: body.len() as u64,
            path: Str::NONE,
            headers: Headers { ctx: std::ptr::null(), get: image_header, each: no_headers },
            models: List::new(&[]),
        };
        let quirks = quirks.to_string();
        let view = ConvertView {
            from,
            to,
            stream: stream.into(),
            request: &request,
            quirks: quirks.as_str().into(),
            model: model.into(),
            body: body.into(),
            about: self.about,
        };
        let mut sink = Sink::default();
        let state = self.table.convert_open.expect("convert_open")(self.plugin, &view, &out(&mut sink));
        if state.is_null() {
            return Err(sink.error);
        }
        let raw = String::from_utf8(sink.bytes).map_err(|e| e.to_string())?;
        let sent: Value = serde_json::from_str(&raw).map_err(|e| format!("{e}：{raw}"))?;
        if from != to {
            let path = match to {
                CHAT => "/reasoning_effort",
                RESPONSES => "/reasoning/effort",
                MESSAGES => "/output_config/effort",
                GEMINI => "/generationConfig/thinkingConfig/thinkingLevel",
                _ => return Err(format!("未知目标协议 {to}")),
            };
            if sent.pointer(path).and_then(Value::as_str) != sink.effort.as_deref() {
                return Err(format!("上报的推理强度与 {path} 不符"));
            }
        }
        Ok(Turn { kit: self, state, raw, sent, losses: sink.losses, flags: sink.flags })
    }
}

impl Drop for Kit {
    fn drop(&mut self) {
        (self.table.destroy)(self.plugin);
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.kit.table.convert_close.expect("convert_close")(self.kit.plugin, self.state);
    }
}

impl Turn<'_> {
    fn event(&mut self, kind: u8, name: &str, data: &str) -> Result<String, String> {
        let mut sink = Sink::default();
        let run = self.kit.table.convert_event.expect("convert_event");
        let code = run(self.kit.plugin, self.state, kind, name.into(), data.into(), &out(&mut sink));
        self.losses.append(&mut sink.losses);
        if code != status::OK {
            return Err(sink.error);
        }
        String::from_utf8(sink.bytes).map_err(|e| e.to_string())
    }

    fn sse(&mut self, data: &Value) -> Result<Vec<Value>, String> {
        let name = data["type"].as_str().unwrap_or_default();
        parse(&self.event(event::SSE, name, &data.to_string())?)
    }

    /// 上游逐个发完这些事件，然后关上连接。
    fn play(&mut self, events: &[Value]) -> Result<Vec<Value>, String> {
        let mut seen = Vec::new();
        for data in events {
            seen.extend(self.sse(data)?);
        }
        seen.extend(parse(&self.event(event::END, "", "")?)?);
        Ok(seen)
    }

    fn whole(&mut self, body: &Value) -> Result<Value, String> {
        let text = self.event(event::BODY, "", &body.to_string())?;
        serde_json::from_str(&text).map_err(|e| format!("{e}：{text}"))
    }
}

/// 拆开写给客户端的流。有事件名时必须和 `type` 相同。
fn parse(text: &str) -> Result<Vec<Value>, String> {
    let mut events = Vec::new();
    for frame in text.split_terminator("\n\n") {
        let (name, data) = match frame.split_once('\n') {
            Some((name, data)) => (name.strip_prefix("event: "), data),
            None => (None, frame),
        };
        let data = data.strip_prefix("data: ").ok_or_else(|| format!("不是 SSE：{frame}"))?;
        let value =
            if data == "[DONE]" { json!(data) } else { serde_json::from_str(data).map_err(|e| e.to_string())? };
        if name.is_some() && name != value["type"].as_str() {
            return Err(format!("事件名和 type 不同：{frame}"));
        }
        events.push(value);
    }
    Ok(events)
}

fn texts(events: &[Value], kind: &str, path: &str) -> String {
    events.iter().filter(|e| e["type"] == kind).filter_map(|e| e.pointer(path)).filter_map(Value::as_str).collect()
}

/// Messages 客户端收完流之后手里的内容块。
fn blocks(events: &[Value]) -> Vec<Value> {
    let mut all: Vec<Value> = Vec::new();
    let mut args = String::new();
    for event in events {
        let delta = &event["delta"];
        match event["type"].as_str().unwrap_or_default() {
            "content_block_start" => all.push(event["content_block"].clone()),
            "content_block_delta" => {
                let last = all.last_mut().expect("block");
                for key in ["text", "thinking", "signature"] {
                    if let Some(more) = delta[key].as_str() {
                        last[key] = json!(last[key].as_str().unwrap_or_default().to_owned() + more);
                    }
                }
                args.push_str(delta["partial_json"].as_str().unwrap_or_default());
            }
            "content_block_stop" if !args.is_empty() => {
                all.last_mut().expect("block")["input"] =
                    serde_json::from_str(&std::mem::take(&mut args)).expect("tool input");
            }
            _ => {}
        }
    }
    all
}

fn chunk(delta: &Value) -> Value {
    json!({"id": "c1", "model": "m", "choices": [{"index": 0, "delta": delta, "finish_reason": null}]})
}

fn chat_end(reason: &str) -> Value {
    json!({"id": "c1", "model": "m", "choices": [{"index": 0, "delta": {}, "finish_reason": reason}]})
}

fn chat_call(index: u64, id: &str, name: &str, args: &str) -> Value {
    chunk(&json!({"tool_calls": [{"index": index, "id": id, "type": "function",
        "function": {"name": name, "arguments": args}}]}))
}

fn chat_args(index: u64, args: &str) -> Value {
    chunk(&json!({"tool_calls": [{"index": index, "function": {"arguments": args}}]}))
}

fn messages(parts: &[Value]) -> Value {
    json!({"model": "a", "max_tokens": 64, "stream": true, "messages": parts,
        "tools": [{"name": "run", "input_schema": {"type": "object", "properties": {"n": {"type": "integer"}}}}]})
}

fn ask(client: u8) -> String {
    match client {
        RESPONSES => json!({"model": "a", "input": "hi"}),
        GEMINI => json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}]}),
        _ => json!({"model": "a", "max_tokens": 64, "messages": [{"role": "user", "content": "hi"}]}),
    }
    .to_string()
}

/// 上一轮的内容加上工具结果，组成下一轮。
fn next_turn(content: &[Value]) -> String {
    let id = content.iter().find_map(|b| b["id"].as_str()).unwrap_or_default();
    messages(&[
        json!({"role": "user", "content": "hi"}),
        json!({"role": "assistant", "content": content}),
        json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": "ok"}]}),
    ])
    .to_string()
}

fn claude(blocks: &[Value]) -> Vec<Value> {
    let mut events = vec![json!({"type": "message_start", "message": {"id": "msg_1", "model": "m",
        "usage": {"input_tokens": 3, "output_tokens": 1}}})];
    for (index, block) in blocks.iter().enumerate() {
        let (start, deltas) = match block["type"].as_str().unwrap_or_default() {
            "thinking" => (
                json!({"type": "thinking", "thinking": "", "signature": ""}),
                vec![
                    json!({"type": "thinking_delta", "thinking": block["thinking"]}),
                    json!({"type": "signature_delta", "signature": block["signature"]}),
                ],
            ),
            "tool_use" => (
                json!({"type": "tool_use", "id": block["id"], "name": block["name"], "input": {}}),
                vec![json!({"type": "input_json_delta", "partial_json": block["input"].to_string()})],
            ),
            "server_tool_use" => {
                let mut start = block.clone();
                start["input"] = json!({});
                let fragments = if block["input"] == json!({}) {
                    Vec::new()
                } else {
                    let input = block["input"].to_string();
                    let (head, tail) = input.split_at(input.floor_char_boundary(input.len() / 2));
                    [head, tail].map(|text| json!({"type": "input_json_delta", "partial_json": text})).into()
                };
                (start, fragments)
            }
            "web_search_tool_result" => (block.clone(), Vec::new()),
            _ => (json!({"type": "text", "text": ""}), vec![json!({"type": "text_delta", "text": block["text"]})]),
        };
        events.push(json!({"type": "content_block_start", "index": index, "content_block": start}));
        events.extend(deltas.iter().map(|d| json!({"type": "content_block_delta", "index": index, "delta": d})));
        events.push(json!({"type": "content_block_stop", "index": index}));
    }
    events.push(json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 9}}));
    events.push(json!({"type": "message_stop"}));
    events
}

/// 1. 签名逐字节还给出具它的厂商，两种客户端都一样。
fn seal_returns(kit: &Kit) -> Check {
    let seal = "gAAAA+/=_-\"x";
    let mut turn = kit.open((MESSAGES, RESPONSES), "gpt-5.6", true, &ask(MESSAGES))?;
    let item = json!({"type": "reasoning", "id": "rs_1", "encrypted_content": seal});
    let call = json!({"type": "function_call", "call_id": "c1", "name": "run", "arguments": "{\"n\":1}"});
    let seen = turn.play(&[
        json!({"type": "response.created", "response": {"id": "r", "model": "m"}}),
        json!({"type": "response.output_item.added", "output_index": 0, "item": {"type": "reasoning"}}),
        json!({"type": "response.reasoning_summary_text.delta", "output_index": 0, "delta": "想"}),
        json!({"type": "response.output_item.done", "output_index": 0, "item": item}),
        json!({"type": "response.output_item.added", "output_index": 1, "item": call}),
        json!({"type": "response.output_item.done", "output_index": 1, "item": call}),
        json!({"type": "response.completed", "response": {"usage": {"input_tokens": 1, "output_tokens": 2}}}),
    ])?;
    let content = blocks(&seen);
    same!(content[0]["signature"], json!(format!("elaina:openai:{seal}")));
    let next = kit.open((MESSAGES, RESPONSES), "gpt-5.6", true, &next_turn(&content))?;
    same!(next.sent["input"][1]["encrypted_content"], json!(seal));
    same!(next.sent["input"][1]["summary"][0]["text"], json!("想"));

    let thinking = json!({"type": "thinking", "thinking": "想\"过\"", "signature": "EqQB+/="});
    let tool = json!({"type": "tool_use", "id": "toolu_1", "name": "run", "input": {"n": 1}});
    let mut turn = kit.open((RESPONSES, MESSAGES), "claude-opus-5", true, &ask(RESPONSES))?;
    let seen = turn.play(&claude(&[thinking.clone(), tool.clone()]))?;
    let mut input = vec![json!({"type": "message", "role": "user", "content": "hi"})];
    input.extend(seen.last().and_then(|e| e["response"]["output"].as_array()).cloned().unwrap_or_default());
    input.push(json!({"type": "function_call_output", "call_id": "toolu_1", "output": "ok"}));
    let body = json!({"model": "a", "input": input}).to_string();
    let next = kit.open((RESPONSES, MESSAGES), "claude-opus-5", true, &body)?;
    same!(next.sent["messages"][1]["content"], json!([thinking, tool]));

    // 历史搜索和正文排在调用后面：没结果的去掉，其余次序不变。
    let call = |id: &str| json!({"type": "function_call", "call_id": id, "name": "run", "arguments": "{}"});
    let done = |id: &str| json!({"type": "function_call_output", "call_id": id, "output": "ok"});
    let search = |status: &str, query: &str| json!({"type": "web_search_call", "status": status,
        "action": {"type": "search", "query": query}});
    let body = json!({"model": "a", "input": [input[0], input[1], call("c1"), input[1], call("c2"),
        {"role": "assistant", "content": "后说"}, search("incomplete", "没查"), search("completed", "查过"),
        {"type": "web_search_call", "status": "completed", "action": {"type": "open_page", "url": "https://a.test/"}},
        {"type": "web_search_call", "status": "completed",
            "action": {"type": "find_in_page", "url": "https://a.test/", "pattern": "价格"}},
        done("c1"), done("c2")]}).to_string();
    let next = kit.open((RESPONSES, MESSAGES), "claude-opus-5-6", true, &body)?;
    let used = |id: &str| json!({"type": "tool_use", "id": id, "name": "run", "input": {}});
    let text = |text: &str| json!({"type": "text", "text": text});
    let result = |id: &str| json!({"type": "tool_result", "tool_use_id": id, "content": [text("ok")]});
    same!(next.sent["messages"].as_array().map(Vec::len), Some(3));
    same!(next.sent["messages"][1]["content"],
        json!([thinking, used("c1"), thinking, used("c2"), text("后说"), text("[Web search: 查过]"),
            text("[Web search: open page https://a.test/]"), text("[Web search: find \"价格\" in https://a.test/]")]));
    same!(next.sent["messages"][2]["content"], json!([result("c1"), result("c2")]));
    // 收预填的旧型号：去掉没结果的搜索后不能以思考块结尾。
    let body = json!({"model": "a", "input": [input[0], input[1], search("incomplete", "没查")]}).to_string();
    let next = kit.open((RESPONSES, MESSAGES), "claude-opus-4-5", true, &body)?;
    same!(next.sent["messages"].as_array().map(Vec::len), Some(1));
    // 其他内置工具的历史同样留下；没结果的转 Claude 时去掉，按项目类型记损失。
    let body = json!({"model": "a", "input": [input[0],
        {"type": "code_interpreter_call", "status": "completed", "code": "print(1)",
            "outputs": [{"type": "logs", "logs": "1"}, {"type": "image", "url": "data:image/png;base64,QUJD"}]},
        {"type": "file_search_call", "status": "completed", "queries": ["价"],
            "results": [{"filename": "a.md", "text": "九元"}]},
        {"type": "mcp_call", "server_label": "s", "name": "f", "arguments": "{}", "error": "坏了"},
        {"type": "mcp_call", "server_label": "s", "name": "g", "arguments": "{}", "output": null, "error": null},
        {"type": "mcp_call", "server_label": "s", "name": "h", "arguments": "{}", "output": "", "error": null},
        input[0]]}).to_string();
    let next = kit.open((RESPONSES, MESSAGES), "claude-opus-5", true, &body)?;
    same!(next.sent["messages"][1]["content"], json!([text("[Code interpreter]\nprint(1)\n1"),
        text("[File search: 价]\na.md\n九元"), text("[MCP tool s/f: {}]\nError:\n坏了"),
        text("[MCP tool s/h: {}]")]));
    same!(next.losses.iter().any(|path| path == "input[].mcp_call"), kit.settings["loss_report"] != false);
    let blocks = json!([
        {"type": "server_tool_use", "id": "a", "name": "web_fetch", "input": {"url": "https://a.test/"}},
        {"type": "web_fetch_tool_result", "tool_use_id": "a", "content": {"type": "web_fetch_result",
            "url": "https://a.test/", "content": {"type": "document",
                "source": {"type": "base64", "media_type": "application/pdf", "data": "QUJD"}}}},
        {"type": "code_execution_tool_result", "tool_use_id": "b", "content": {"type": "encrypted_code_execution_result",
            "encrypted_stdout": "QUJD", "stderr": "坏了", "return_code": 1, "content": []}},
        {"type": "mcp_tool_result", "tool_use_id": "c", "is_error": false,
            "content": [{"type": "text", "text": "好"}, {"type": "image", "data": "QUJD"}]},
    ]);
    let body = messages(&[json!({"role": "user", "content": "hi"}), json!({"role": "assistant", "content": blocks}),
        json!({"role": "user", "content": "go"})]).to_string();
    let next = kit.open((MESSAGES, CHAT), "m", false, &body)?;
    let sent = next.sent.to_string();
    for kept in ["[web_fetch: ", "[web_fetch result]", "https://a.test/", "[code_execution result]", "exit code 1", "[MCP tool result]"] {
        holds!(sent.contains(kept), "{kept}: {sent}");
    }
    holds!(!sent.contains("QUJD"), "{sent}");
    Ok(())
}

/// 2. Gemini 写在调用上的签名，下一轮回到同一个调用上。
fn gemini_seal_returns(kit: &Kit) -> Check {
    let mut turn = kit.open((MESSAGES, GEMINI), "gemini-3-pro", true, &ask(MESSAGES))?;
    let part = json!({"functionCall": {"name": "run", "args": {"n": 1}}, "thoughtSignature": "Gx+/="});
    let seen = turn.play(&[
        json!({"candidates": [{"content": {"parts": [{"text": "想", "thought": true}]}}]}),
        json!({"candidates": [{"content": {"parts": [part]}, "finishReason": "STOP"}]}),
    ])?;
    let content = blocks(&seen);
    let next = kit.open((MESSAGES, GEMINI), "gemini-3-pro", true, &next_turn(&content))?;
    same!(next.sent["contents"][1]["parts"], json!([part]));
    same!(next.sent["contents"][2]["parts"][0]["functionResponse"]["name"], json!("run"));

    // 两个同名调用只有第二个带签名，回传时即使推理块被排到最前面也不能串号。
    let first = json!({"functionCall": {"name": "run", "args": {"n": 2}}});
    let mut turn = kit.open((MESSAGES, GEMINI), "gemini-3-pro", true, &ask(MESSAGES))?;
    let seen = turn.play(&[json!({"candidates": [{"content": {"parts": [first, part]}, "finishReason": "STOP"}]})])?;
    let mut content = blocks(&seen);
    content.sort_by_key(|block| block["type"] == "tool_use");
    let next = kit.open((MESSAGES, GEMINI), "gemini-3-pro", true, &next_turn(&content))?;
    same!(next.sent["contents"][1]["parts"], json!([first, part]));
    Ok(())
}

/// 3. 客户端把推理弄丢了，带工具的那一轮仍要有这个字段。
fn lost_reasoning_is_empty(kit: &Kit) -> Check {
    let content = [json!({"type": "tool_use", "id": "c1", "name": "run", "input": {"n": 1}})];
    let next = kit.open((MESSAGES, CHAT), "deepseek-v4", true, &next_turn(&content))?;
    same!(next.sent["messages"][1]["reasoning_content"], json!(""));
    Ok(())
}

/// 4. 推理的三种字段名都读得懂。同一段给了几遍时只取一遍。只要求显示思考时开着、强度由模型定，没写不开。
fn reasoning_names(kit: &Kit) -> Check {
    for delta in [
        json!({"reasoning_content": "想"}),
        json!({"reasoning": "想"}),
        json!({"reasoning_details": [{"type": "reasoning.text", "text": "想"}]}),
        json!({"reasoning_content": "想", "reasoning": "想", "reasoning_details": [{"text": "想"}]}),
        json!({"content": "<think>想</think>"}),
    ] {
        let mut turn = kit.open((MESSAGES, CHAT), "m", true, &ask(MESSAGES))?;
        let content = blocks(&turn.play(&[chunk(&delta), chunk(&json!({"content": "答"})), chat_end("stop")])?);
        same!((content.len(), &content[0]["thinking"], &content[1]["text"]), (2, &json!("想"), &json!("答")));
    }
    let off = json!({"input": "hi", "reasoning": {"effort": "none"}}).to_string();
    for upstream in [CHAT, MESSAGES] {
        let turn = kit.open((RESPONSES, upstream), "MiniMax-M3", false, &off)?;
        same!(turn.sent["thinking"], json!({"type": "disabled"}));
        for model in ["MiniMax-M4", "MiniMax-M4-Highspeed", "MiniMax-M3.1-Flash"] {
            let turn = kit.open((RESPONSES, upstream), model, false, &off)?;
            holds!(
                turn.sent.get("thinking").is_none() && turn.sent.get("reasoning_effort").is_none()
                    && turn.sent.pointer("/output_config/effort").is_none(),
                "强制思考的型号不能发送关闭字段"
            );
        }
    }
    let gemini = |config: Value| json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}], "generationConfig": config});
    let shown = [
        (GEMINI, gemini(json!({"thinkingConfig": {"includeThoughts": true}}))),
        (GEMINI, gemini(json!({"thinkingConfig": {"thinkingBudget": -1}}))),
        (RESPONSES, json!({"model": "a", "input": "hi", "reasoning": {"summary": "auto"}})),
        (CHAT, json!({"model": "a", "messages": [{"role": "user", "content": "hi"}],
            "extra_body": {"google": {"thinking_config": {"include_thoughts": true}}}})),
    ];
    for (client, body) in &shown {
        let body = body.to_string();
        let turn = kit.open((*client, MESSAGES), "claude-haiku-5-5", false, &body)?;
        same!(turn.sent["thinking"]["type"], json!("adaptive"));
        holds!(turn.sent.get("output_config").is_none(), "强度该由模型定：{}", turn.raw);
        let turn = kit.open((*client, MESSAGES), "claude-sonnet-4-5", false, &body)?;
        same!(turn.sent["thinking"], json!({"type": "enabled", "budget_tokens": 1024}));
        let (target, path, want) = match *client {
            RESPONSES => (GEMINI, "/generationConfig/thinkingConfig", json!({"includeThoughts": true})),
            _ => (RESPONSES, "/reasoning", json!({"summary": "auto"})),
        };
        let turn = kit.open((*client, target), "gemini-3-pro", false, &body)?;
        same!(turn.sent.pointer(path), Some(&want));
    }
    let small = gemini(json!({"maxOutputTokens": 4000, "thinkingConfig": {"includeThoughts": true}})).to_string();
    let turn = kit.open((GEMINI, MESSAGES), "claude-sonnet-4-5", false, &small)?;
    holds!(turn.sent.get("thinking").is_none(), "旧款上限小于 5120 不该开：{}", turn.raw);
    same!(turn.losses.iter().any(|l| l == "generationConfig.thinkingConfig"), kit.settings.get("loss_report").is_none());
    let hidden = gemini(json!({"thinkingConfig": {"includeThoughts": false}})).to_string();
    for (client, body) in [(CHAT, ask(CHAT)), (RESPONSES, ask(RESPONSES)), (GEMINI, ask(GEMINI)), (GEMINI, hidden)] {
        let turn = kit.open((client, MESSAGES), "claude-haiku-5-5", false, &body)?;
        holds!(turn.sent.get("thinking").is_none(), "没要思考不该开：{}", turn.raw);
    }
    Ok(())
}

/// 5. 每个增量当场写出，不等签名，也不等结束。
fn nothing_held_back(kit: &Kit) -> Check {
    for client in [CHAT, RESPONSES, MESSAGES, GEMINI] {
        let mut turn = kit.open((client, if client == CHAT { MESSAGES } else { CHAT }), "m", true, &ask(client))?;
        for word in ["一", "二", "三"] {
            for key in ["reasoning_content", "content"] {
                let kind = if key == "content" { "text" } else { "thinking" };
                let data = if client == CHAT {
                    let delta = json!({"type": format!("{kind}_delta"), kind: word});
                    json!({"type": "content_block_delta", "index": 0, "delta": delta})
                } else {
                    chunk(&json!({ key: word }))
                };
                let seen = turn.event(event::SSE, data["type"].as_str().unwrap_or_default(), &data.to_string())?;
                holds!(seen.contains(word), "{seen}");
            }
        }
    }
    Ok(())
}

/// 6. 块的次序和类型同上游一致。
fn order_is_kept(kit: &Kit) -> Check {
    let mut turn = kit.open((RESPONSES, MESSAGES), "claude-opus-5", true, &ask(RESPONSES))?;
    let seen = turn.play(&claude(&[
        json!({"type": "text", "text": "先说"}),
        json!({"type": "thinking", "thinking": "再想", "signature": "s"}),
        json!({"type": "tool_use", "id": "t1", "name": "run", "input": {}}),
        json!({"type": "text", "text": "后说"}),
    ]))?;
    let done: Vec<(&Value, &Value)> = seen
        .iter()
        .filter(|e| e["type"] == "response.output_item.done")
        .map(|e| (&e["output_index"], &e["item"]["type"]))
        .collect();
    same!(json!(done), json!([[0, "message"], [1, "reasoning"], [2, "function_call"], [3, "message"]]));
    Ok(())
}

/// 7. 每个调用恰好一个结果，次序相同，紧跟在调用后面。
fn calls_are_answered(kit: &Kit) -> Check {
    let call = |id: &str| json!({"type": "tool_use", "id": id, "name": "run", "input": {}});
    let result = |id: &str, text: &str| json!({"type": "tool_result", "tool_use_id": id, "content": text});
    let body = messages(&[
        json!({"role": "user", "content": "hi"}),
        json!({"role": "assistant", "content": [call("a"), call("b"), call("c")]}),
        json!({"role": "user", "content": [result("b", "B"), {"type": "text", "text": "go"}, result("a", "A"),
            result("a", "A2"), result("z", "Z")]}),
    ]);
    let turn = kit.open((MESSAGES, CHAT), "m", true, &body.to_string())?;
    let seen: Vec<Value> = turn.sent["messages"].as_array().into_iter().flatten().skip(2).cloned().collect();
    same!(
        json!(seen),
        json!([
            {"role": "tool", "tool_call_id": "a", "content": "A"},
            {"role": "tool", "tool_call_id": "b", "content": "B"},
            {"role": "tool", "tool_call_id": "c", "content": "[no result]"},
            {"role": "user", "content": "go"},
        ])
    );
    Ok(())
}

/// 8. 两个并行工具的参数交错到达，还原后完全一致。
fn parallel_calls(kit: &Kit) -> Check {
    let script = [
        chat_call(0, "a", "run", ""),
        chat_args(0, "{\"n\":"),
        chat_call(1, "b", "run", "{\"n\""),
        chat_args(0, "1}"),
        chat_args(1, ":2}"),
        chat_end("tool_calls"),
    ];
    let mut turn = kit.open((MESSAGES, CHAT), "m", true, &ask(MESSAGES))?;
    same!(
        json!(blocks(&turn.play(&script)?)),
        json!([{"type": "tool_use", "id": "a", "name": "run", "input": {"n": 1}},
            {"type": "tool_use", "id": "b", "name": "run", "input": {"n": 2}}])
    );
    let mut turn = kit.open((GEMINI, CHAT), "m", true, &ask(GEMINI))?;
    let seen = turn.play(&script)?;
    let calls: Vec<&Value> =
        seen.iter().filter_map(|e| e.pointer("/candidates/0/content/parts/0/functionCall")).collect();
    same!(
        json!(calls),
        json!([{"id": "a", "name": "run", "args": {"n": 1}}, {"id": "b", "name": "run", "args": {"n": 2}}])
    );
    Ok(())
}

/// 9. 工具的 schema 一个字节不变，键的次序也不变。没有参数的工具也说得清。
fn schema_is_untouched(kit: &Kit) -> Check {
    let schema = r#"{"type":"object","properties":{"zeta":{"type":"array","items":{"type":"array","items":{"type":"string"}}},"type":{"type":"string","enum":["b","a"]}},"required":["zeta"],"additionalProperties":false}"#;
    let body = format!(
        r#"{{"model":"a","max_tokens":9,"messages":[{{"role":"user","content":"hi"}}],"tools":[{{"name":"z","input_schema":{schema}}},{{"name":"a","input_schema":{{}}}}]}}"#
    );
    for (upstream, bare) in [
        (CHAT, "/tools/1/function/parameters"),
        (RESPONSES, "/tools/1/parameters"),
        (GEMINI, "/tools/0/functionDeclarations/1/parametersJsonSchema"),
    ] {
        let turn = kit.open((MESSAGES, upstream), "m", false, &body)?;
        holds!(turn.raw.contains(schema), "{}", turn.raw);
        same!(turn.sent.pointer(bare), Some(&json!({"type": "object", "properties": {}})));
    }
    Ok(())
}

/// 10. 六个断点裁成四个，留下最后的，有效期也留着。
fn cache_marks(kit: &Kit) -> Check {
    let mark = json!({"type": "ephemeral"});
    let long = json!({"type": "ephemeral", "ttl": "1h"});
    let text = |text: &str, mark: &Value| json!({"type": "text", "text": text, "cache_control": mark});
    let call = json!({"id": "c1", "type": "function", "function": {"name": "run", "arguments": "{}"}});
    let body = json!({
        "model": "a",
        "messages": [
            {"role": "system", "content": [text("一", &mark), text("二", &long)]},
            {"role": "user", "content": [text("三", &mark)]},
            {"role": "assistant", "content": null, "tool_calls": [call]},
            {"role": "tool", "tool_call_id": "c1", "content": "四", "cache_control": mark},
            {"role": "user", "content": [text("五", &long)]},
        ],
        "tools": [{"type": "function", "function": {"name": "run", "parameters": {}}, "cache_control": mark}],
    });
    let turn = kit.open((CHAT, MESSAGES), "claude-opus-5", false, &body.to_string())?;
    same!(turn.raw.matches("cache_control").count(), 4);
    for (path, wanted) in [
        ("/system/0/cache_control", None),
        ("/system/1/cache_control", Some(&long)),
        ("/tools/0/cache_control", Some(&mark)),
        ("/messages/0/content/0/cache_control", None),
        ("/messages/2/content/0/cache_control", Some(&mark)),
        ("/messages/2/content/1/cache_control", Some(&long)),
    ] {
        same!((path, turn.sent.pointer(path)), (path, wanted));
    }
    let top = json!({"model": "a", "messages": [{"role": "user", "content": "hi"}], "cache_control": long});
    let turn = kit.open((CHAT, MESSAGES), "claude-opus-5", false, &top.to_string())?;
    same!(turn.sent["cache_control"], long);
    Ok(())
}

/// 11. 事件次序合乎协议：开头一次，块成对，结尾一次。
fn event_grammar(kit: &Kit) -> Check {
    let script = [
        chunk(&json!({"role": "assistant", "content": ""})),
        chunk(&json!({"reasoning_content": "想"})),
        chunk(&json!({"content": "答"})),
        chat_call(0, "a", "run", "{\"n\":1}"),
        chat_end("tool_calls"),
    ];
    let mut turn = kit.open((MESSAGES, CHAT), "m", true, &ask(MESSAGES))?;
    let kinds: Vec<String> = turn
        .play(&script)?
        .iter()
        .map(|e| e["type"].as_str().unwrap_or_default().replace("content_block_", ""))
        .filter(|kind| kind != "delta")
        .collect();
    same!(kinds.join(" "), "message_start start stop start stop start stop message_delta message_stop");
    let mut turn = kit.open((RESPONSES, CHAT), "m", true, &ask(RESPONSES))?;
    let seen = turn.play(&script)?;
    let numbers: Vec<Option<u64>> = seen.iter().map(|e| e["sequence_number"].as_u64()).collect();
    same!(numbers, (0..seen.len() as u64).map(Some).collect::<Vec<_>>());
    let count = |kind: &str| seen.iter().filter(|e| e["type"] == kind).count();
    let counts = ["response.created", "response.output_item.added", "response.output_item.done"].map(count);
    same!(counts, [1, 3, 3]);
    same!(seen.last().map(|e| &e["type"]), Some(&json!("response.completed")));
    let mut turn = kit.open((CHAT, MESSAGES), "claude-opus-5", true, &ask(CHAT))?;
    let seen = turn.play(&claude(&[json!({"type": "text", "text": "答"})]))?;
    same!(seen[0]["choices"][0]["delta"]["role"], json!("assistant"));
    same!(seen.last(), Some(&json!("[DONE]")));
    Ok(())
}

/// 12. 结尾快照保留增量。完整回复保留正文与拒答的区别。
fn snapshot_is_complete(kit: &Kit) -> Check {
    let mut turn = kit.open((RESPONSES, CHAT), "m", true, &ask(RESPONSES))?;
    let seen = turn.play(&[
        chunk(&json!({"reasoning_content": "想\n"})),
        chunk(&json!({"reasoning_content": "\"完\""})),
        chunk(&json!({"content": "答"})),
        chunk(&json!({"content": "\\案"})),
        chat_call(0, "a", "run", "{\"n\""),
        chat_args(0, ":1}"),
        chat_end("tool_calls"),
    ])?;
    let output = &seen.last().ok_or("没有事件")?["response"]["output"];
    let deltas = |kind: &str| json!(texts(&seen, kind, "/delta"));
    same!(output[0]["summary"][0]["text"], deltas("response.reasoning_summary_text.delta"));
    same!(output[1]["content"][0]["text"], deltas("response.output_text.delta"));
    same!(output[2]["arguments"], deltas("response.function_call_arguments.delta"));
    same!(output[2]["arguments"], json!("{\"n\":1}"));

    let added = json!({"type": "response.output_item.added", "output_index": 0,
        "item": {"type": "function_call", "name": "run", "call_id": "c", "id": "fc_1"}});
    let delta = json!({"type": "response.function_call_arguments.delta", "item_id": "fc_1",
        "delta": "{\"字\":"});
    let done = |arguments: &str| json!({"type": "response.function_call_arguments.done", "output_index": 0,
        "arguments": arguments});
    let args = "{\"字\":1}";
    let completed = json!({"type": "response.completed", "response": {"output": [
        {"type": "function_call", "name": "run", "call_id": "c", "arguments": args}
    ]}});
    let mut turn = kit.open((MESSAGES, RESPONSES), "m", true, &ask(MESSAGES))?;
    let seen = turn.play(&[added.clone(), delta.clone(), done(args), completed])?;
    same!(texts(&seen, "content_block_delta", "/delta/partial_json"), args);
    for wrong in ["", "{\"另\":1}", "{\"𠮷\":1}"] {
        let mut turn = kit.open((MESSAGES, RESPONSES), "m", true, &ask(MESSAGES))?;
        turn.sse(&added)?;
        turn.sse(&delta)?;
        holds!(turn.sse(&done(wrong)).is_err(), "参数快照应拒绝错配：{wrong}");
    }
    let mut turn = kit.open((MESSAGES, RESPONSES), "m", true, &ask(MESSAGES))?;
    let seen = turn.play(&[
        json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": "前"}),
        json!({"type": "response.completed", "response": {"output": [{"type": "message", "content": [
            {"type": "output_text", "text": "前后"}, {"type": "output_text", "text": "末"}
        ]}]}}),
    ])?;
    same!(texts(&seen, "content_block_delta", "/delta/text"), "前后末");

    let search = |id: &str, input: Value| json!({"type": "server_tool_use", "id": id, "name": "web_search", "input": input});
    let sources = json!({"type": "web_search_tool_result", "tool_use_id": "srvtoolu_a", "content": [
        {"type": "web_search_result", "title": "主页", "url": "https://example.test/page"},
        {"type": "web_search_result", "title": "重复来源", "url": "https://example.test/page"},
        {"type": "web_search_result", "title": "非网页来源", "url": "ftp://example.test/page"},
    ]});
    let searches = [
        search("srvtoolu_a", json!({"query": "查询"})),
        sources.clone(),
        sources,
        search("srvtoolu_b", json!({})),
        json!({"type": "web_search_tool_result", "tool_use_id": "srvtoolu_b",
            "content": {"type": "web_search_tool_result_error", "error_code": "max_uses_exceeded"}}),
        search("srvtoolu_c", json!({"query": "稍后查询"})),
    ];
    let search_kit = Kit::new(&json!({}));
    let mut stream = search_kit.open((RESPONSES, MESSAGES), "m", true, &ask(RESPONSES))?;
    let events = stream.play(&claude(&searches))?;
    let snapshot = &events.last().ok_or("没有搜索快照")?["response"]["output"];
    let mut complete = search_kit.open((RESPONSES, MESSAGES), "m", false, &ask(RESPONSES))?;
    let reply = complete.whole(&json!({"id": "msg_1", "model": "m", "content": searches, "stop_reason": "end_turn"}))?;
    let calls = |output: &Value| {
        output.as_array().map(|items| items.iter().map(|item| {
            json!({"type": item["type"], "status": item["status"], "action": item["action"]})
        }).collect::<Vec<_>>())
    };
    same!(calls(snapshot), calls(&reply["output"]));
    same!(calls(snapshot), Some(vec![
        json!({"type": "web_search_call", "status": "completed",
            "action": {"type": "search", "query": "查询", "sources": [{"type": "url", "url": "https://example.test/page"}]}}),
        json!({"type": "web_search_call", "status": "failed", "action": {"type": "search", "sources": []}}),
        json!({"type": "web_search_call", "status": "incomplete", "action": {"type": "search", "query": "稍后查询", "sources": []}}),
    ]));
    same!(events.iter().filter(|event| event["type"] == "response.web_search_call.completed").count(), 1);
    let action_type = json!("search");
    same!(events.iter().filter(|event| event["type"] == "response.output_item.added")
        .map(|event| &event["item"]["action"]["type"]).collect::<Vec<_>>(), [&action_type; 3]);
    same!(complete.losses, [
        "response.web_search_tool_result.content[].url",
        "response.web_search_tool_result.content.error_code.max_uses_exceeded",
        "response.server_tool_use.result",
    ]);
    same!(stream.losses, complete.losses);
    let history = json!({"input": [
        snapshot[1], snapshot[2], {"role": "user", "content": "接着回答"}
    ]}).to_string();
    let turn = kit.open((RESPONSES, MESSAGES), "m", false, &history)?;
    holds!(turn.sent.get("tools").is_none(), "{}", turn.raw);
    holds!(turn.raw.contains("[Web search failed]") && !turn.raw.contains("稍后查询"), "{}", turn.raw);
    same!(turn.losses.iter().any(|path| path == "input[].web_search_call"), kit.settings["loss_report"] != false);
    let turn = kit.open((RESPONSES, CHAT), "m", false, &history)?;
    holds!(turn.raw.contains("[Web search incomplete: 稍后查询]"), "{}", turn.raw);
    // pause_turn 是合法的暂停：搜索保持进行中，客户端可以原样带回继续，不能算截断或失败。
    let paused = [search("srvtoolu_pause", json!({"query": "继续查询"}))];
    let mut events = claude(&paused);
    let stop = events.pop().ok_or("没有结束事件")?;
    let mut delta = events.pop().ok_or("没有停止原因")?;
    delta["delta"]["stop_reason"] = json!("pause_turn");
    events.extend([delta, stop]);
    let mut stream = search_kit.open((RESPONSES, MESSAGES), "m", true, &ask(RESPONSES))?;
    let seen = stream.play(&events)?;
    let terminal = seen.last().ok_or("没有终止事件")?;
    same!(terminal["type"], json!("response.completed"));
    same!(terminal["response"]["status"], json!("completed"));
    same!(terminal["response"]["end_turn"], json!(false));
    same!(terminal["response"]["output"][0]["status"], json!("in_progress"));
    same!(seen.iter().filter(|event| event["type"] == "response.web_search_call.completed").count(), 0);
    holds!(!stream.losses.iter().any(|loss| loss.contains("server_tool_use.result")), "{:?}", stream.losses);
    holds!(!stream.losses.iter().any(|loss| loss == "response.stop_reason.pause_turn"), "{:?}", stream.losses);
    let mut complete = search_kit.open((RESPONSES, MESSAGES), "m", false, &ask(RESPONSES))?;
    let paused_body = json!({"id": "msg_pause", "model": "m", "content": paused, "stop_reason": "pause_turn"});
    let reply = complete.whole(&paused_body)?;
    same!(reply["status"], json!("completed"));
    same!(reply["end_turn"], json!(false));
    same!(reply["output"][0]["status"], json!("in_progress"));
    let mut chat = search_kit.open((CHAT, MESSAGES), "m", false, &ask(CHAT))?;
    let reply = chat.whole(&paused_body)?;
    same!(reply["choices"][0]["finish_reason"], json!("stop"));
    holds!(chat.losses.iter().any(|loss| loss == "response.stop_reason.pause_turn"), "{:?}", chat.losses);

    // Gemini 自报的每一轮搜索都保留各自的查询和成败；来源归到第一轮，不重复伪造搜索。
    let gemini_search = json!({
        "candidates": [{
            "content": {"role": "model", "parts": [
                {"toolCall": {"toolType": "GOOGLE_SEARCH_WEB", "args": {"queries": ["第一轮"]}, "id": "search_1"}},
                {"toolResponse": {"toolType": "GOOGLE_SEARCH_WEB", "id": "search_1", "response": {"search_suggestions": "<b>不回传</b>"}}},
                {"toolCall": {"toolType": "GOOGLE_SEARCH_IMAGE", "args": {"queries": ["第二轮"]}, "id": "search_2"}},
                {"toolResponse": {"toolType": "GOOGLE_SEARCH_IMAGE", "id": "search_2"}},
                {"text": "答案"}
            ]},
            "groundingMetadata": {
                "webSearchQueries": ["grounding 查询"],
                "groundingChunks": [
                    {"web": {"uri": "https://grounded.test/a", "title": "甲"}},
                    {"web": {"uri": "https://grounded.test/b", "title": "乙"}}
                ],
                "groundingSupports": [{"segment": {"startIndex": 0, "endIndex": 2}, "groundingChunkIndices": [0]}]
            },
            "finishReason": "STOP"
        }],
        "modelVersion": "gemini", "responseId": "gemini_search"
    });
    let mut gemini = search_kit.open((RESPONSES, GEMINI), "m", false, &ask(RESPONSES))?;
    let reply = gemini.whole(&gemini_search)?;
    let output = reply["output"].as_array().ok_or("Gemini 搜索输出不是数组")?;
    let calls: Vec<_> = output.iter().filter(|item| item["type"] == "web_search_call").collect();
    same!(calls.len(), 2);
    same!(calls[0]["action"]["query"], json!("第一轮"));
    same!(calls[0]["action"]["sources"], json!([
        {"type": "url", "url": "https://grounded.test/a"},
        {"type": "url", "url": "https://grounded.test/b"}
    ]));
    same!(calls[1]["action"]["query"], json!("第二轮"));
    same!(calls[1]["action"]["sources"], json!([]));
    same!(output[0]["content"][0]["annotations"], json!([
        {"type": "url_citation", "url": "https://grounded.test/a", "title": "甲"}
    ]));
    same!(gemini.losses.iter().filter(|loss| loss.as_str() == "response.groundingMetadata.groundingSupports[].segment").count(), 1);

    // Gemini 历史里的服务端搜索保留为可读文字，建议结果 HTML 和内部 ID 不发送给下一家。
    let gemini_history = json!({"contents": [
        {"role": "user", "parts": [{"text": "查"}]},
        {"role": "model", "parts": [
            {"toolCall": {"toolType": "GOOGLE_SEARCH_WEB", "args": {"queries": ["旧查询"]}, "id": "old"}},
            {"toolResponse": {"toolType": "GOOGLE_SEARCH_WEB", "id": "old", "response": {"search_suggestions": "<b>建议</b>"}}}
        ]},
        {"role": "user", "parts": [{"text": "继续"}]}
    ]});
    let turn = search_kit.open((GEMINI, MESSAGES), "m", false, &gemini_history.to_string())?;
    holds!(turn.raw.contains("[Web search call: 旧查询]") && turn.raw.contains("[Web search result]"), "{}", turn.raw);
    holds!(!turn.raw.contains("search_suggestions") && !turn.raw.contains("<b>建议</b>"), "{}", turn.raw);
    holds!(!turn.losses.iter().any(|loss| loss.contains("toolCall") || loss.contains("toolResponse")), "{:?}", turn.losses);
    // 拒绝预填的型号去掉末尾的助手消息；4.5 照发，去掉后没有消息的也照发。
    let hi = json!({"role": "user", "content": "hi"});
    let half = json!({"role": "assistant", "content": "半句"});
    let tail = json!({"input": [hi, half, snapshot[1]]}).to_string();
    let turn = kit.open((RESPONSES, MESSAGES), "claude-opus-4-6", false, &tail)?;
    same!(turn.sent["messages"], json!([{"role": "user", "content": [{"type": "text", "text": "hi"}]}]));
    same!(turn.losses.iter().any(|path| path == "input[].prefill"), kit.settings["loss_report"] != false);
    let turn = kit.open((RESPONSES, MESSAGES), "claude-opus-4-5", false, &tail)?;
    same!(turn.sent["messages"][1]["role"], "assistant");
    let alone = json!({"input": [half]}).to_string();
    let turn = kit.open((RESPONSES, MESSAGES), "claude-opus-5-6", false, &alone)?;
    same!(turn.sent["messages"][0]["role"], "assistant");
    let turn = kit.open((RESPONSES, RESPONSES), "m", false, &history)?;
    same!(turn.sent["input"][1]["role"], "assistant");

    let whole = json!({"status": "completed", "error": null, "output": [
        {"type": "message", "content": [{"type": "output_text", "text": "前言"},
            {"type": "refusal", "refusal": "无法回答"}]}
    ]});
    let mut turn = kit.open((CHAT, RESPONSES), "m", false, &ask(CHAT))?;
    let answer = turn.whole(&whole)?;
    same!(answer["choices"][0]["message"]["content"], json!("前言"));
    same!(answer["choices"][0]["message"]["refusal"], json!("无法回答"));
    same!(answer["choices"][0]["finish_reason"], json!("stop"));
    let mut turn = kit.open((MESSAGES, RESPONSES), "m", false, &ask(MESSAGES))?;
    let answer = turn.whole(&whole)?;
    same!(answer["content"], json!([{"type": "text", "text": "前言"}]));
    same!(answer["stop_reason"], json!("refusal"));
    same!(answer["stop_details"], json!({"type": "refusal", "explanation": "无法回答"}));
    let mut turn = kit.open((RESPONSES, CHAT), "m", false, &ask(RESPONSES))?;
    let answer = turn.whole(&json!({"choices": [
        {"message": {"content": null, "refusal": "无法回答"}, "finish_reason": "stop"}
    ]}))?;
    same!(answer["status"], json!("completed"));
    same!(answer["output"][0]["content"], json!([{"type": "refusal", "refusal": "无法回答"}]));
    let mut turn = kit.open((GEMINI, MESSAGES), "m", false, &ask(GEMINI))?;
    let answer = turn.whole(&json!({"content": [], "stop_reason": "refusal",
        "stop_details": {"type": "refusal", "explanation": "无法回答"}}))?;
    same!(answer["candidates"][0]["content"]["parts"], json!([]));
    same!(answer["candidates"][0]["finishReason"], json!("SAFETY"));
    same!(answer["candidates"][0]["finishMessage"], json!("无法回答"));
    let mut turn = kit.open((CHAT, GEMINI), "m", false, &ask(CHAT))?;
    let answer = turn.whole(&json!({"candidates": [{"finishReason": "SAFETY", "finishMessage": "无法回答"}]}))?;
    same!(answer["choices"][0]["finish_reason"], json!("content_filter"));
    same!(answer["choices"][0]["message"], json!({"role": "assistant", "content": null, "refusal": "无法回答"}));
    let mut turn = kit.open((CHAT, RESPONSES), "m", false, &ask(CHAT))?;
    holds!(turn.whole(&json!({"status": "failed", "error": null, "output": []})).is_err(), "失败状态必须报错");

    let mut ask_chat: Value = serde_json::from_str(&ask(CHAT)).map_err(|e| e.to_string())?;
    ask_chat["logprobs"] = json!(true);
    ask_chat["top_logprobs"] = json!(1);
    let ask_chat = ask_chat.to_string();
    let mut turn = kit.open((CHAT, RESPONSES), "m", false, &ask_chat)?;
    same!(turn.sent["top_logprobs"], json!(1));
    same!(turn.sent["include"], json!(["message.output_text.logprobs"]));
    let tokens = json!([{"token": "A", "logprob": -0.2, "bytes": [65],
        "top_logprobs": [{"token": "B", "logprob": -1.7, "bytes": [66]}]}]);
    let answer = turn.whole(&json!({"status": "completed", "output": [
        {"type": "message", "content": [{"type": "output_text", "text": "A", "logprobs": tokens}]}
    ]}))?;
    same!(answer["choices"][0]["logprobs"]["content"], tokens);
    holds!(kit.open((CHAT, RESPONSES), "m", true, &ask_chat).is_err(), "流式 logprobs 必须拒绝");
    holds!(kit.open((CHAT, MESSAGES), "m", false, &ask_chat).is_err(), "Messages 转换必须拒绝 logprobs");

    let ask_responses = json!({"input": "hi", "top_logprobs": 1, "include": ["message.output_text.logprobs"]}).to_string();
    let mut turn = kit.open((RESPONSES, CHAT), "m", false, &ask_responses)?;
    same!(turn.sent["logprobs"], json!(true));
    same!(turn.sent["top_logprobs"], json!(1));
    let whole = json!({"choices": [{"message": {"content": "A"}, "finish_reason": "stop",
        "logprobs": {"content": tokens, "refusal": null}}]});
    let answer = turn.whole(&whole)?;
    same!(answer["output"][0]["content"][0]["logprobs"], tokens);
    let mut turn = kit.open((RESPONSES, CHAT), "m", false, &ask_responses)?;
    let mut missing = whole;
    missing["choices"][0]["logprobs"]["content"][0]["bytes"] = Value::Null;
    holds!(turn.whole(&missing).is_err(), "Responses 要求字节，缺值必须报错");

    let chat_history = json!({"messages": [
        {"role": "user", "content": "hi"},
        {"role": "assistant", "content": null, "refusal": "无法回答"},
        {"role": "user", "content": "then?"}
    ]}).to_string();
    let turn = kit.open((CHAT, RESPONSES), "m", false, &chat_history)?;
    same!(turn.sent["input"][1]["content"], json!([{"type": "refusal", "refusal": "无法回答"}]));
    let response_history = json!({"input": turn.sent["input"]}).to_string();
    let turn = kit.open((RESPONSES, CHAT), "m", false, &response_history)?;
    same!(turn.sent["messages"][1]["refusal"], json!("无法回答"));
    same!(turn.sent["messages"][1]["content"], json!(""));
    holds!(kit.open((CHAT, GEMINI), "m", false, &chat_history).is_err(), "目标必须能表达历史拒答");
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jFz0AAAAASUVORK5CYII=";
    let whole = json!({"output": [{"type":"image_generation_call","status":"completed","result":png}]});
    let mut turn = kit.open((GEMINI, RESPONSES), "m", false, &ask(GEMINI))?;
    let answer = turn.whole(&whole)?;
    same!(answer["candidates"][0]["content"]["parts"][0]["inlineData"], json!({"mimeType":"image/png","data":png}));
    let mut turn = kit.open((MESSAGES, RESPONSES), "m", false, &ask(MESSAGES))?;
    let answer = turn.whole(&whole)?;
    let link = format!("https://gateway.test/images/{IMAGE}");
    same!(answer["content"][0]["text"].as_str().unwrap_or_default().trim(), link.as_str());
    let history = |url: &str| messages(&[
        json!({"role":"user", "content":"draw"}),
        json!({"role":"assistant", "content":[{"type":"text","text":url},{"type":"text","text":url}]}),
        json!({"role":"user", "content":"again"}),
    ]).to_string();
    let next = kit.open((MESSAGES, GEMINI), "m", false, &history(&link))?;
    same!(next.raw.matches(png).count(), 1);
    let expired = kit.open((MESSAGES, GEMINI), "m", false, &history(&link.replace("aaaa", "bbbb")))?;
    holds!(expired.raw.contains("图片已过期") && expired.raw.contains("again"), "{}", expired.raw);
    let foreign = kit.open((MESSAGES, GEMINI), "m", false, &history(&link.replace("gateway", "foreign")))?;
    holds!(foreign.raw.contains("foreign.test") && !foreign.raw.contains(png), "{}", foreign.raw);
    let mut codex = kit.open((RESPONSES, GEMINI), "m", false, &ask(RESPONSES))?;
    let picture = json!({"candidates":[{"finishReason":"STOP","content":{"parts":[
        {"inlineData":{"mimeType":"image/png","data":png}}
    ]}}]});
    let answer = codex.whole(&picture)?;
    holds!(answer.to_string().contains(&link), "{answer}");
    let mut turn = kit.open((CHAT, GEMINI), "m", false, &ask(CHAT))?;
    let whole = json!({"candidates":[{"finishReason":"STOP","content":{"parts":[
        {"fileData":{"mimeType":"image/png","fileUri":"https://example.test/image.png"}}
    ]}}]});
    let answer = turn.whole(&whole)?;
    same!(answer["choices"][0]["message"]["images"][0]["image_url"]["url"], json!("https://example.test/image.png"));
    Ok(())
}

/// 13. 流断在半路时报错，不补假的结束。上游自己报的错也传下去。
fn cut_is_an_error(kit: &Kit) -> Check {
    for client in [CHAT, RESPONSES, MESSAGES, GEMINI] {
        for upstream in [CHAT, RESPONSES, MESSAGES, GEMINI].into_iter().filter(|u| *u != client) {
            let half = json!({"type": "text_delta", "text": "半"});
            let first = match upstream {
                CHAT => chunk(&json!({"content": "半"})),
                RESPONSES => json!({"type": "response.output_text.delta", "output_index": 0, "delta": "半"}),
                MESSAGES => json!({"type": "content_block_delta", "index": 0, "delta": half}),
                _ => json!({"candidates": [{"content": {"parts": [{"text": "半"}]}}]}),
            };
            let failure = match upstream {
                RESPONSES => json!({"type": "response.failed", "response": {"error": {"message": "炸了"}}}),
                MESSAGES => json!({"type": "error", "error": {"message": "炸了"}}),
                _ => json!({"error": {"message": "炸了"}}),
            };
            for (kind, data, why) in [
                (event::END, String::new(), "disconnected before finishing"),
                (event::CUT, "网断了".to_owned(), "网断了"),
                (event::SSE, failure.to_string(), "炸了"),
            ] {
                let mut turn = kit.open((client, upstream), "m", true, &ask(client))?;
                turn.sse(&first)?;
                let end = turn.event(kind, "", &data)? + &turn.event(event::END, "", "")?;
                holds!(end.contains(why) && end.contains("error"), "{client}<{upstream} {end}");
                for fake in ["message_stop", "[DONE]", "response.completed", "finishReason"] {
                    holds!(!end.contains(fake), "{client}<{upstream} {end}");
                }
            }
        }
    }
    let mut turn = kit.open((CHAT, MESSAGES), "m", true, &ask(CHAT))?;
    turn.sse(&json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}))?;
    let end = turn.event(event::END, "", "")?;
    holds!(end.contains("error") && !end.contains("[DONE]"), "缺少 message_stop：{end}");
    let mut turn = kit.open((MESSAGES, RESPONSES), "m", true, &ask(MESSAGES))?;
    turn.event(event::SSE, "", "[DONE]")?;
    let end = turn.event(event::END, "", "")?;
    holds!(end.contains("error") && !end.contains("message_stop"), "缺少 response.completed：{end}");
    Ok(())
}

/// 14. 用量写在哪里都读得到，缓存命中的部分不重复计。
fn usage_is_right(kit: &Kit) -> Check {
    let usage = json!({"prompt_tokens": 100, "completion_tokens": 20, "prompt_tokens_details": {"cached_tokens": 60},
        "completion_tokens_details": {"reasoning_tokens": 5}});
    let text = chunk(&json!({"content": "答"}));
    let with = |mut event: Value, path: &str| {
        event.pointer_mut(path).expect("path")["usage"] = usage.clone();
        event
    };
    for script in [
        vec![text.clone(), with(chat_end("stop"), "")],
        vec![text.clone(), chat_end("stop"), json!({"id": "c1", "choices": [], "usage": usage})],
        vec![text, with(chat_end("stop"), "/choices/0")],
    ] {
        let mut turn = kit.open((MESSAGES, CHAT), "m", true, &ask(MESSAGES))?;
        let seen = turn.play(&script)?;
        let end = seen.iter().find(|e| e["type"] == "message_delta").ok_or("没有 message_delta")?;
        let counts = ["input_tokens", "cache_read_input_tokens", "output_tokens"].map(|k| end["usage"][k].as_u64());
        same!(counts, [Some(40), Some(60), Some(20)]);
        let mut turn = kit.open((RESPONSES, CHAT), "m", true, &ask(RESPONSES))?;
        let seen = turn.play(&script)?;
        let end = &seen.last().ok_or("没有事件")?["response"]["usage"];
        same!((&end["input_tokens"], &end["total_tokens"]), (&json!(100), &json!(120)));
        same!(end["input_tokens_details"]["cached_tokens"], json!(60));
    }
    let mut turn = kit.open((CHAT, GEMINI), "m", false, &ask(CHAT))?;
    let mut whole = json!({
        "candidates": [{"finishReason":"STOP","content":{"parts":[{"text":"hi"}]}}],
        "usageMetadata": {"promptTokenCount":12,"candidatesTokenCount":5,"cachedContentTokenCount":3,"thoughtsTokenCount":2,
            "promptTokensDetails":[{"modality":"TEXT","tokenCount":8},{"modality":"IMAGE","tokenCount":4}],
            "candidatesTokensDetails":[{"modality":"TEXT","tokenCount":5},{"modality":"AUDIO","tokenCount":0}]}
    });
    let chat = turn.whole(&whole)?;
    same!(chat["usage"]["prompt_tokens_details"], json!({"cached_tokens":3,"text_tokens":8,"image_tokens":4}));
    same!(chat["usage"]["completion_tokens_details"], json!({"reasoning_tokens":2,"text_tokens":5,"audio_tokens":0}));
    same!(chat["usage"]["total_tokens"], json!(19));
    let mut turn = kit.open((GEMINI, CHAT), "m", false, &ask(GEMINI))?;
    let gemini = turn.whole(&chat)?;
    same!(gemini["usageMetadata"]["promptTokensDetails"], whole["usageMetadata"]["promptTokensDetails"]);
    same!(gemini["usageMetadata"]["candidatesTokensDetails"], whole["usageMetadata"]["candidatesTokensDetails"]);
    let mut turn = kit.open((CHAT, GEMINI), "m", false, &ask(CHAT))?;
    whole["usageMetadata"]["candidatesTokensDetails"][0]["tokenCount"] = json!(6);
    holds!(turn.whole(&whole).is_err(), "分类用量超过原厂总量必须报错");
    Ok(())
}

/// 15. 丢掉的字段一个不漏，没丢的一个不报。同协议只换模型名。
fn losses_are_told(kit: &Kit) -> Check {
    let body = json!({
        "model": "a", "max_tokens": 9, "top_k": 5, "temperature": 0.5,
        "context_management": {"edits": [{"type": "clear_thinking_20251015"}]},
        "thinking": {"type": "enabled", "budget_tokens": 2048},
        "messages": [{"role": "user", "content": [{"type": "text", "text": "hi", "citations": [{"a": 1}]}]}],
        "tools": [{"name": "run", "input_schema": {"type": "object"}, "eager_input_streaming": true}],
    });
    let mut turn = kit.open((MESSAGES, CHAT), "m", false, &body.to_string())?;
    turn.losses.sort();
    same!(
        turn.losses,
        ["context_management", "messages[].content[].citations", "thinking", "tools[].eager_input_streaming", "top_k"]
    );
    let compact = json!({
        "messages": [{"role": "user", "content": "hi"}],
        "context_management": {"edits": [{"type": "compact_20260112"}]},
    });
    same!(kit.open((MESSAGES, CHAT), "m", false, &compact.to_string()).err(),
        Some(elaina_plugin::said!("compact_messages").to_string()));
    // 摘要替下它之前的历史，那里面转不了的附件也不再让请求失败。没写成摘要的块不算。
    let talk = json!({"messages": [
        {"role": "user", "content": [{"type": "text", "text": "旧问题"}, {"type": "image"}]},
        {"role": "assistant", "content": [{"type": "text", "text": "旧回答"},
            {"type": "compaction", "content": "摘要", "signature": "sealed"}, {"type": "text", "text": "接着说"}]},
        {"role": "user", "content": "新问题"},
        {"role": "assistant", "content": [{"type": "compaction", "content": null}]},
    ]});
    let mut turn = kit.open((MESSAGES, CHAT), "m", false, &talk.to_string())?;
    turn.losses.sort();
    same!(turn.losses, ["messages[].content[].compaction", "messages[].content[].signature"]);
    same!(turn.sent["messages"], json!([
        {"role": "user", "content": "Context summary from earlier in this conversation:\n摘要"},
        {"role": "assistant", "content": "接着说"},
        {"role": "user", "content": "新问题"},
    ]));
    let mut compact = json!({"input": "hi", "context_management": [{"type": "compaction", "compact_threshold": 1000}]});
    same!(kit.open((RESPONSES, CHAT), "m", false, &compact.to_string()).err(),
        Some(elaina_plugin::said!("compact_responses").to_string()));
    compact["context_management"] = json!([]);
    let turn = kit.open((RESPONSES, CHAT), "m", false, &compact.to_string())?;
    same!(turn.sent["messages"][0]["content"], json!("hi"));
    same!(turn.losses, Vec::<String>::new());
    let body = json!({
        "model": "a", "max_tokens": 9, "messages": [{"role": "user", "content": "hi"}],
        "tools": [
            {"type": "web_search_20250305", "name": "web_search"},
            {"type": "computer_20250124", "name": "computer"},
            {"name": "run", "input_schema": {"type": "object"}}
        ],
        "tool_choice": {"type": "tool", "name": "computer"},
    });
    let mut turn = kit.open((MESSAGES, CHAT), "m", false, &body.to_string())?;
    turn.losses.sort();
    same!(turn.losses, ["tool_choice", "tools[].computer_20250124"]);
    same!(turn.sent["tools"].as_array().map(Vec::len), Some(1));
    same!(turn.sent["tools"][0]["function"]["name"], json!("run"));
    same!(turn.sent["tool_choice"], json!("auto"));
    // Codex 子代理任务：中转站给的明文接在信封后面，官方密文打不开，记丢失。
    let task = json!({"input": [{"type": "agent_message", "author": "/root", "recipient": "/root/t", "content": [
        {"type": "input_text", "text": "Payload:\n"}, {"type": "encrypted_content", "encrypted_content": "reply PAPAYA"},
        {"type": "encrypted_content", "encrypted_content": "gAAAAABsealed_-=="},
    ]}]});
    let turn = kit.open((RESPONSES, CHAT), "m", false, &task.to_string())?;
    same!(turn.sent["messages"][0]["role"], json!("user"));
    same!(turn.sent["messages"][0]["content"], json!("Payload:\nreply PAPAYA"));
    same!(turn.losses, ["input[].agent_message.content[].encrypted_content"]);
    let file = json!({"type": "input_file", "file_id": "remote-only"});
    let mixed = json!({"input": [{"role":"user","content":[{"type":"input_text","text":"read"},file]}]});
    holds!(kit.open((RESPONSES, CHAT), "m", false, &mixed.to_string()).is_err(), "文件编号不能跨厂商读取");
    let raw = "{ \"messages\" : [{\"role\":\"user\",\"content\":\"a\\/b\"}],  \"model\":\"a\", \"x\":1.50 }";
    let turn = kit.open((MESSAGES, MESSAGES), "b", false, raw)?;
    same!(turn.raw, raw.replace("\"a\"", "\"b\""));
    same!(turn.losses, Vec::<String>::new());
    let mut audio = json!({"contents":[{"role":"user","parts":[{"inlineData":{"mimeType":"audio/mpeg","data":"SUQz"}}]}]});
    let turn = kit.open((GEMINI, CHAT), "m", false, &audio.to_string())?;
    same!(turn.sent["messages"][0]["content"][0]["input_audio"], json!({"format":"mp3","data":"SUQz"}));
    audio["contents"][0]["parts"][0]["inlineData"]["mimeType"] = json!("audio/flac");
    holds!(kit.open((GEMINI, CHAT), "m", false, &audio.to_string()).is_err(), "Chat 不支持 FLAC");
    let audio = json!({"messages":[{"role":"user","content":"hi"}],"modalities":["text","audio"],
        "audio":{"format":"wav","voice":"alloy"}}).to_string();
    holds!(kit.open((CHAT, GEMINI), "m", false, &audio).is_err(), "跨协议请求不得静默关闭音频输出");
    let mut turn = kit.open((GEMINI, CHAT), "m", false, &ask(GEMINI))?;
    let audio = json!({"choices":[{"message":{"audio":{"id":"audio_1","expires_at":100,"data":"UklGRg==","transcript":"hi"}},
        "finish_reason":"stop"}]});
    holds!(turn.whole(&audio).is_err(), "无法保留音频转写时必须明确报错");
    let strict = Kit::new(&json!({"strict": true, "loss_report": false}));
    let body = json!({"messages": [{"role": "user", "content": "hi"}], "seed": 7});
    holds!(
        strict.open((CHAT, RESPONSES), "m", false, &body.to_string()).err().is_some_and(|error| error.contains("seed")),
        "关闭报告后严格转换仍须拒绝有损请求"
    );
    let mut turn = strict.open((CHAT, RESPONSES), "m", false, &ask(CHAT))?;
    let answer = json!({"status": "completed", "output": [{"type": "message", "content": [
        {"type": "output_text", "text": "hi", "annotations": [{"type": "file_citation", "file_id": "file_1"}]}
    ]}]});
    holds!(
        turn.whole(&answer).err().is_some_and(|error| error.contains("response.output[].content[].annotations")),
        "严格转换须拒绝有损回复"
    );
    Ok(())
}

/// 16. 没有签名的推理，下一轮原样放回去。
fn reasoning_comes_back(kit: &Kit) -> Check {
    let script = [
        chunk(&json!({"reasoning_content": "想\n"})),
        chunk(&json!({"reasoning_content": "好了"})),
        chat_call(0, "c1", "run", "{\"n\":1}"),
        chat_end("tool_calls"),
    ];
    let mut turn = kit.open((MESSAGES, CHAT), "deepseek-v4", true, &ask(MESSAGES))?;
    let content = blocks(&turn.play(&script)?);
    let next = kit.open((MESSAGES, CHAT), "deepseek-v4", true, &next_turn(&content))?;
    same!(next.sent["messages"][1]["reasoning_content"], json!("想\n好了"));
    let mut turn = kit.open((RESPONSES, CHAT), "kimi-k3", true, &ask(RESPONSES))?;
    let seen = turn.play(&script)?;
    let body = json!({"model": "a", "input": seen.last().ok_or("没有事件")?["response"]["output"]});
    let next = kit.open((RESPONSES, CHAT), "kimi-k3", true, &body.to_string())?;
    same!(next.sent["messages"][0]["reasoning_content"], json!("想\n好了"));
    Ok(())
}

/// 21. 历史思考在直通和 Responses 目标上都按目标厂商的要求补。没有签名的文字留着：DeepSeek 和 MiMo 写成 reasoning_text，其余写成摘要。
fn carry_on_every_target(kit: &Kit) -> Check {
    // Chat 直通：DeepSeek 每条助手消息都补 reasoning_content，原来的文字留着。
    let body = json!({"model": "deepseek-v4", "messages": [
        {"role": "user", "content": "问"},
        {"role": "assistant", "content": "答"},
        {"role": "assistant", "content": null, "reasoning_content": "想", "tool_calls": [
            {"id": "c1", "type": "function", "function": {"name": "run", "arguments": "{}"}}]},
        {"role": "tool", "tool_call_id": "c1", "content": "好"},
    ]})
    .to_string();
    let turn = kit.open((CHAT, CHAT), "deepseek-v4", false, &body)?;
    same!(turn.sent["messages"][1]["reasoning_content"], json!(""));
    same!(turn.sent["messages"][2]["reasoning_content"], json!("想"));
    // 明确关掉思考就不补。
    let off = json!({"model": "deepseek-v4", "reasoning_effort": "none", "messages": [
        {"role": "user", "content": "问"}, {"role": "assistant", "content": "答"}]})
    .to_string();
    holds!(
        kit.open((CHAT, CHAT), "deepseek-v4", false, &off)?.sent["messages"][1].get("reasoning_content").is_none(),
        "关掉思考不能补"
    );
    // Kimi 只补带工具调用的回复，普通回复原样发。不要的型号整个正文原样发。
    let kimi_chat = json!({"model": "kimi-k3", "messages": [
        {"role": "user", "content": "问"},
        {"role": "assistant", "content": "答"},
        {"role": "assistant", "content": null, "tool_calls": [
            {"id": "c1", "type": "function", "function": {"name": "run", "arguments": "{}"}}]},
    ]})
    .to_string();
    let turn = kit.open((CHAT, CHAT), "kimi-k3", false, &kimi_chat)?;
    holds!(turn.sent["messages"][1].get("reasoning_content").is_none(), "{}", turn.raw);
    same!(turn.sent["messages"][2]["reasoning_content"], json!(""));
    let plain = json!({"model": "gpt-5", "messages": [
        {"role": "user", "content": "问"},
        {"role": "assistant", "content": null, "tool_calls": [
            {"id": "c1", "type": "function", "function": {"name": "run", "arguments": "{}"}}]},
    ]})
    .to_string();
    let turn = kit.open((CHAT, CHAT), "gpt-5", false, &plain)?;
    same!(turn.raw.as_str(), plain.as_str());

    let thought = |text: &str| json!({"type":"reasoning","content":[{"type":"reasoning_text","text":text}]});
    let call = json!({"type":"tool_use","id":"c1","name":"run","input":{}});
    let calls = next_turn(std::slice::from_ref(&call));
    for model in ["deepseek-v4", "kimi-k3", "glm-5", "MiMo-V2", "MiniMax-M3"] {
        let direct = kit.open((CHAT, CHAT), model, false, &plain)?;
        same!(direct.sent["messages"][1]["reasoning_content"], json!(""));
        let direct = kit.open((MESSAGES, MESSAGES), model, true, &calls)?;
        same!(direct.sent["messages"][1]["content"][0], json!({"type":"thinking","thinking":""}));
        let converted = kit.open((CHAT, MESSAGES), model, false, &plain)?;
        same!(converted.sent["messages"][1]["content"][0], json!({"type":"thinking","thinking":""}));
        let converted = kit.open((CHAT, RESPONSES), model, false, &plain)?;
        let pad = if matches!(model, "deepseek-v4" | "MiMo-V2") { thought(" ") } else { json!({"type":"reasoning","summary":[]}) };
        same!(converted.sent["input"][1], pad);
        let mut muted: Value = serde_json::from_str(&calls).unwrap();
        muted["thinking"] = json!({"type":"disabled"});
        let turn = kit.open((MESSAGES, CHAT), model, true, &muted.to_string())?;
        holds!(!turn.raw.contains("reasoning_content"), "{}", turn.raw);
        let turn = kit.open((MESSAGES, RESPONSES), model, true, &muted.to_string())?;
        holds!(!turn.raw.contains("summary_text") && !turn.raw.contains(r#""type":"reasoning""#), "{}", turn.raw);
        for seal in ["elaina:carry:", "elaina:gemini:secret"] {
            let input = next_turn(&[json!({"type":"thinking","thinking":"original","signature":seal}),call.clone()]);
            for target in [CHAT, MESSAGES, RESPONSES] {
                let turn = kit.open((MESSAGES, target), model, true, &input)?;
                same!(turn.raw.contains("original"), seal == "elaina:carry:");
                holds!(!turn.raw.contains("secret"), "{}", turn.raw);
            }
        }
    }

    // 转到 Responses：没有签名的历史思考按明文发过去，不加密文。
    let history = json!({"model": "deepseek-v4", "messages": [
        {"role": "user", "content": "问"},
        {"role": "assistant", "reasoning_content": "想", "content": "答"},
        {"role": "user", "content": "再问"},
    ]})
    .to_string();
    let sent = kit.open((CHAT, RESPONSES), "deepseek-v4", false, &history)?.sent.clone();
    same!(sent["input"][1], thought("想"));
    let turn = kit.open((CHAT, RESPONSES), "gpt-5.6", false, &history)?;
    holds!(
        turn.sent["input"].as_array().is_some_and(|items| items.iter().all(|item| item["type"] != "reasoning")),
        "{}",
        turn.raw
    );

    // Responses 直通：我们标的无签名推理去掉标记，摘要换成 DeepSeek 认的写法。
    let marker = json!({"model": "deepseek-v4", "input": [
        {"role": "user", "content": "问"},
        {"type": "reasoning", "summary": [{"type": "summary_text", "text": "想"}], "encrypted_content": "elaina:carry:"},
        {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "答"}]},
    ]})
    .to_string();
    let sent = kit.open((RESPONSES, RESPONSES), "deepseek-v4", false, &marker)?.sent.clone();
    same!(sent["input"][1], thought("想"));
    holds!(sent["input"][1].get("encrypted_content").is_none(), "{}", sent);
    let kimi = kit.open((RESPONSES, RESPONSES), "kimi-k3", false, &marker.replace("deepseek-v4", "kimi-k3"))?.sent.clone();
    same!(kimi["input"][1], json!({"type": "reasoning", "summary": [{"type": "summary_text", "text": "想"}]}));
    let mimo = marker.replace("deepseek-v4", "mimo-v2").replace("elaina:carry:", "");
    same!(kit.open((RESPONSES, RESPONSES), "mimo-v2", false, &mimo)?.sent["input"][1], thought("想"));
    // MiMo 只补带工具调用的回复。
    let mut turns: Value = serde_json::from_str(&kimi_chat).unwrap();
    turns["messages"].as_array_mut().unwrap().insert(2, json!({"role": "user", "content": "再问"}));
    let sent = kit.open((CHAT, RESPONSES), "mimo-v2", false, &turns.to_string())?.sent.clone();
    same!((&sent["input"][1]["type"], &sent["input"][3]), (&json!("message"), &thought(" ")));
    // 对话中途从别的渠道切到 DeepSeek：摘要换成明文，密文去掉，只有密文、空的和缺的补一个空格，已经写对的不动。
    let step = |n: u8| [json!({"type": "function_call", "call_id": n.to_string(), "name": "run", "arguments": "{}"}),
        json!({"type": "function_call_output", "call_id": n.to_string(), "output": "好"})];
    let summary = json!([{"type": "summary_text", "text": "想"}]);
    let histories = [
        (json!({"type": "reasoning", "summary": summary, "encrypted_content": "SEAL"}), thought("想")),
        (json!({"type": "reasoning", "summary": summary}), thought("想")),
        (json!({"type": "reasoning", "summary": [], "encrypted_content": "SEAL"}), thought(" ")),
        (json!({"type": "reasoning", "summary": summary, "encrypted_content": "elaina:anthropic:SEAL"}), thought(" ")),
        (json!({"type": "reasoning", "summary": summary, "encrypted_content": "elaina:deepseek:SEAL"}), thought(" ")),
        (json!({"type": "reasoning", "content": [{"type": "reasoning_text", "text": ""}]}), thought(" ")),
        (thought("原文"), thought("原文")),
    ];
    let (mut before, mut after) = (vec![json!({"role": "user", "content": "问"})], vec![json!({"role": "user", "content": "问"})]);
    for (n, (from, to)) in histories.into_iter().enumerate() {
        before.push(from);
        after.push(to);
        before.extend(step(n as u8));
        after.extend(step(n as u8));
    }
    before.extend(step(9));
    after.push(thought(" "));
    after.extend(step(9));
    let switched = |model: &str| json!({"model": model, "input": before}).to_string();
    let mut quirks = rule("deepseek");
    quirks["vendor"] = json!("deepseek");
    let relay = quirks.clone();
    quirks["reasoning_sealed"] = json!(false);
    let official = kit.open_with(0, &quirks, (RESPONSES, RESPONSES), "deepseek-flash", false, &switched("deepseek-flash"))?;
    same!(official.sent["input"], json!(after));
    // 中转站全是 DeepSeek 型号时 vendor 也是 deepseek。它的密文可能是自己的，带密文的那条不动；别的厂商一个字节都不动。
    let relay = kit.open_with(0, &relay, (RESPONSES, RESPONSES), "deepseek-flash", false, &switched("deepseek-flash"))?;
    for at in [1, 7] {
        same!(relay.sent["input"][at], before[at]);
    }
    let clean = switched("gpt-5").replace("elaina:anthropic:", "").replace("elaina:deepseek:", "");
    same!(kit.open((RESPONSES, RESPONSES), "gpt-5", false, &clean)?.raw, clean);
    let mut off: Value = serde_json::from_str(&marker).unwrap();
    off["reasoning"] = json!({"effort":"none"});
    for (model, input) in [("gpt-5", marker), ("deepseek-v4", off.to_string())] {
        let turn = kit.open((RESPONSES, RESPONSES), model, false, &input)?;
        holds!(!turn.raw.contains("想") && !turn.raw.contains("elaina:carry:"), "{}", turn.raw);
    }
    Ok(())
}

/// 17. apply_patch 经过别的协议往返一次，逐字节相同，流式和非流式都是。
fn custom_tool_round_trip(kit: &Kit) -> Check {
    let patch = "*** Begin Patch\n*** Update File: a\\b.rs\n-\t\"旧\"\n+\t'新' \u{1F600}\u{1}\n*** End Patch\n";
    let body = json!({
        "model": "a", "input": "hi",
        "tools": [{"type": "custom", "name": "apply_patch", "description": "改文件",
            "format": {"type": "grammar", "syntax": "lark", "definition": "start: begin"}}],
    });
    let args = json!({ "input": patch }).to_string();
    // 有的上游把非 ASCII 字符写成转义，表情是一对代理。
    let escaped =
        args.replace('\u{1F600}', &["", "ud83d", "uDE00"].join("\\")).replace('旧', &["", "u65e7"].join("\\"));
    for (upstream, args) in [(CHAT, &args), (CHAT, &escaped), (MESSAGES, &args), (MESSAGES, &escaped)] {
        let pieces: Vec<String> = args.chars().collect::<Vec<_>>().chunks(3).map(|c| c.iter().collect()).collect();
        let tool = json!({"type": "tool_use", "id": "c1", "name": "apply_patch", "input": {}});
        let mut script = vec![if upstream == CHAT {
            chat_call(0, "c1", "apply_patch", "")
        } else {
            json!({"type": "content_block_start", "index": 0, "content_block": tool})
        }];
        script.extend(pieces.iter().map(|piece| {
            if upstream == CHAT {
                return chat_args(0, piece);
            }
            let delta = json!({"type": "input_json_delta", "partial_json": piece});
            json!({"type": "content_block_delta", "index": 0, "delta": delta})
        }));
        let whole = if upstream == CHAT {
            script.push(chat_end("tool_calls"));
            json!({"choices": [{"message": {"tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "apply_patch", "arguments": args}}]}, "finish_reason": "tool_calls"}]})
        } else {
            script.push(json!({"type": "content_block_stop", "index": 0}));
            script.push(json!({"type": "message_stop"}));
            json!({"content": [{"type": "tool_use", "id": "c1", "name": "apply_patch", "input": {"input": patch}}],
                "stop_reason": "tool_use"})
        };
        let mut turn = kit.open((RESPONSES, upstream), "m", true, &body.to_string())?;
        holds!(turn.raw.contains("start: begin"), "{}", turn.raw);
        let seen = turn.play(&script)?;
        same!(texts(&seen, "response.custom_tool_call_input.delta", "/delta"), patch);
        same!(texts(&seen, "response.custom_tool_call_input.done", "/input"), patch);
        let streamed = seen.last().ok_or("没有事件")?["response"]["output"][0].clone();
        let mut turn = kit.open((RESPONSES, upstream), "m", false, &body.to_string())?;
        let item = turn.whole(&whole)?["output"][0].clone();
        for item in [streamed, item] {
            same!((&item["type"], &item["call_id"]), (&json!("custom_tool_call"), &json!("c1")));
            same!(item["input"], json!(patch));
            let mut next = body.clone();
            next["input"] = json!([item, {"type": "custom_tool_call_output", "call_id": "c1", "output": "done"}]);
            let turn = kit.open((RESPONSES, upstream), "m", true, &next.to_string())?;
            let sent = &turn.sent["messages"][0];
            let input = match sent["tool_calls"][0]["function"]["arguments"].as_str() {
                Some(text) => serde_json::from_str(text).map_err(|e| e.to_string())?,
                None => sent["content"][0]["input"].clone(),
            };
            same!(input, json!({ "input": patch }));
        }
    }
    Ok(())
}

/// 18. 别家的签名谁也收不到，连同我们自己的标记。
fn foreign_seal_is_dropped(kit: &Kit) -> Check {
    let tool = json!({"type": "tool_use", "id": "t1", "name": "run", "input": {}});
    for seal in [
        "elaina:gemini:SEAL", "elaina:carry:", "elaina:forged:AAAA", "elaina:", "elaina:x", "elaina:nobody:[1",
    ] {
        let content = [json!({"type": "thinking", "thinking": "想", "signature": seal}), tool.clone()];
        for upstream in [CHAT, RESPONSES, MESSAGES] {
            let turn = kit.open((MESSAGES, upstream), "claude-opus-5", true, &next_turn(&content))?;
            for gone in ["elaina:", "SEAL", "signature"] {
                holds!(!turn.raw.contains(gone), "{}", turn.raw);
            }
        }
    }
    // Gemini 直通：自家的去掉标记，别家的推理整段去掉，工具调用换成官方占位值。
    let call = |seal: &str| json!({"functionCall": {"name": "run", "args": {}}, "thoughtSignature": seal});
    let history = |parts: Value| json!({"contents": [{"role": "model", "parts": parts}]}).to_string();
    let foreign = json!({"text": "想", "thought": true, "thoughtSignature": "elaina:anthropic:SEAL"});
    let sent = history(json!([foreign, call("elaina:openai:SEAL"), call("elaina:gemini:OWN"), call("PLAIN")]));
    let turn = kit.open((GEMINI, GEMINI), "gemini-3-pro", true, &sent)?;
    same!(turn.raw, history(json!([call("skip_thought_signature_validator"), call("OWN"), call("PLAIN")])));
    Ok(())
}

/// 19. 客户端自己执行、格式由厂商定死的工具：换成带说明的函数，调用再变回原来的形状。
fn client_tools_round_trip(kit: &Kit) -> Check {
    let search = json!({"type": "tool_search", "execution": "client", "parameters": {"type": "object"}});
    let tools = json!([{"type": "local_shell"}, {"type": "shell", "environment": {"type": "local"}},
        {"type": "apply_patch"}, search]);
    let body = json!({"model": "a", "input": "hi", "tools": tools});
    let exec = json!({"type": "exec", "command": ["ls", "-l"], "env": {}});
    let found = json!([{"type": "namespace", "name": "mcp__cal", "tools": [{"type": "function", "name": "add"}]}]);
    for (name, args, key, wanted, result) in [
        ("local_shell", json!({"command": ["ls", "-l"]}), "action", exec, json!({"id": "c1", "output": "ok"})),
        (
            "shell",
            json!({"commands": ["ls"], "timeout_ms": 5}),
            "action",
            json!({"commands": ["ls"], "timeout_ms": 5}),
            json!({"call_id": "c1", "output": [{"stdout": "ok", "stderr": "", "outcome": {"type": "exit", "exit_code": 0}}]}),
        ),
        (
            "apply_patch",
            json!({"type": "update_file", "path": "a", "diff": "@@\n-1\n+2"}),
            "operation",
            json!({"type": "update_file", "path": "a", "diff": "@@\n-1\n+2"}),
            json!({"call_id": "c1", "status": "completed", "output": "ok"}),
        ),
        (
            "tool_search",
            json!({"query": "cal"}),
            "arguments",
            json!({"query": "cal"}),
            json!({"call_id": "c1", "execution": "client", "tools": found}),
        ),
    ] {
        let text = args.to_string();
        let (left, right) = text.split_at(text.len() / 2);
        let script = [chat_call(0, "c1", name, left), chat_args(0, right), chat_end("tool_calls")];
        let mut turn = kit.open((RESPONSES, CHAT), "m", true, &body.to_string())?;
        same!(turn.sent["tools"].as_array().map(Vec::len), Some(4));
        let seen = turn.play(&script)?;
        same!(seen.iter().filter(|e| e["type"] == "response.output_item.done").count(), 1);
        let streamed = seen.last().ok_or("没有事件")?["response"]["output"][0].clone();
        let mut turn = kit.open((RESPONSES, CHAT), "m", false, &body.to_string())?;
        let call = json!({"id": "c1", "type": "function", "function": {"name": name, "arguments": text}});
        let whole = json!({"choices": [{"message": {"tool_calls": [call]}, "finish_reason": "tool_calls"}]});
        for item in [streamed, turn.whole(&whole)?["output"][0].clone()] {
            let kind = item["type"].as_str().unwrap_or_default().to_owned();
            same!(kind, format!("{name}_call"));
            same!((&item["call_id"], &item[key]), (&json!("c1"), &wanted));
            let mut output = result.clone();
            output["type"] = json!(if name == "tool_search" { "tool_search_output".into() } else { kind + "_output" });
            let mut next = body.clone();
            next["input"] = json!([item, output]);
            let turn = kit.open((RESPONSES, CHAT), "m", true, &next.to_string())?;
            let sent = &turn.sent["messages"][0]["tool_calls"][0]["function"];
            let again: Value = serde_json::from_str(sent["arguments"].as_str().unwrap_or_default())
                .map_err(|e| format!("{e}：{}", turn.raw))?;
            same!(again["command"], args["command"]);
            same!((&sent["name"], &again["diff"], &again["query"]), (&json!(name), &args["diff"], &args["query"]));
            let answer = turn.sent["messages"][1]["content"].as_str().unwrap_or_default();
            holds!(answer.contains("ok") || answer.contains("mcp__cal__add"), "{}", turn.raw);
            same!(turn.raw.contains(r#""name":"mcp__cal__add""#), name == "tool_search");
        }
    }
    // 写到一半被截断的命令不能执行。
    let mut turn = kit.open((RESPONSES, CHAT), "m", true, &body.to_string())?;
    let seen = turn.play(&[chat_call(0, "c1", "local_shell", "{\"command\":[\"rm\",\"-r"), chat_end("length")])?;
    same!(seen.last().ok_or("没有事件")?["response"]["output"][0]["action"]["command"], json!([]));

    let editor = |date: &str| json!({"type": format!("text_editor_{date}"), "name": "edit"});
    let body = json!({"model": "a", "max_tokens": 9, "messages": [{"role": "user", "content": "hi"}],
        "tools": [{"type": "bash_20250124", "name": "bash"}, editor("20250124"), editor("20250728")]});
    let turn = kit.open((MESSAGES, CHAT), "m", false, &body.to_string())?;
    let has = |at: usize, key: &str| {
        turn.sent.pointer(&format!("/tools/{at}/function/parameters/properties/{key}")).is_some()
    };
    same!([has(0, "command"), has(1, "insert_text"), has(2, "insert_text")], [true, false, true]);

    let custom = json!({"type": "custom", "custom": {"name": "sql", "description": "查库"}});
    let mut body = json!({"model": "a", "messages": [{"role": "user", "content": "hi"}], "tools": [custom]});
    let mut turn = kit.open((CHAT, MESSAGES), "claude-opus-5", true, &body.to_string())?;
    let tool = json!({"type": "tool_use", "id": "t1", "name": "sql", "input": {"input": "select \"a\""}});
    let seen = turn.play(&claude(std::slice::from_ref(&tool)))?;
    let calls = || seen.iter().filter_map(|e| e.pointer("/choices/0/delta/tool_calls/0"));
    same!(calls().filter_map(|c| c["custom"]["input"].as_str()).collect::<String>(), "select \"a\"");
    let call = json!({"id": "t1", "type": "custom", "custom": {"name": "sql", "input": "select \"a\""}});
    body["messages"] = json!([{"role": "assistant", "tool_calls": [call]}]);
    let turn = kit.open((CHAT, MESSAGES), "claude-opus-5", true, &body.to_string())?;
    same!(turn.sent["messages"][0]["content"][0], tool);
    Ok(())
}

/// 20. 点名的工具没带过去时改成自动；一个工具都不剩时，和工具有关的字段都不写。
fn gone_tool_is_not_forced(kit: &Kit) -> Check {
    for client in [CHAT, RESPONSES, MESSAGES] {
        let mut body: Value = serde_json::from_str(&ask(client)).map_err(|e| e.to_string())?;
        let (hosted, name) = match client {
            MESSAGES => (json!({"type": "computer_20250124", "name": "computer"}), "computer"),
            _ => (json!({"type": "file_search"}), "file_search"),
        };
        let run = match client {
            CHAT => json!({"type": "function", "function": {"name": "run"}}),
            RESPONSES => json!({"type": "function", "name": "run"}),
            _ => json!({"name": "run", "input_schema": {"type": "object"}}),
        };
        for upstream in [CHAT, RESPONSES, MESSAGES, GEMINI].into_iter().filter(|u| *u != client) {
            body["tools"] = json!([run, hosted]);
            body["tool_choice"] = match client {
                CHAT => json!({"type": "function", "function": {"name": name}}),
                RESPONSES => json!({"type": name}),
                _ => json!({"type": "tool", "name": name}),
            };
            let turn = kit.open((client, upstream), "m", false, &body.to_string())?;
            holds!(turn.raw.contains("run") && !turn.raw.contains(name), "{}", turn.raw);
            let choice = match upstream {
                GEMINI => &turn.sent["toolConfig"]["functionCallingConfig"]["mode"],
                MESSAGES => &turn.sent["tool_choice"]["type"],
                _ => &turn.sent["tool_choice"],
            };
            same!(choice.as_str().unwrap_or_default().to_lowercase(), "auto");
            body["tools"] = json!([hosted]);
            body["tool_choice"] = if client == MESSAGES { json!({"type": "any"}) } else { json!("required") };
            body["parallel_tool_calls"] = json!(true);
            let turn = kit.open((client, upstream), "m", false, &body.to_string())?;
            let left =
                ["tools", "tool_choice", "parallel_tool_calls", "toolConfig"].map(|k| turn.sent.get(k).is_some());
            same!(left, [false; 4]);
        }
    }
    // 还有函数可用也不能把点名的联网搜索降成自动。
    let body = json!({"model": "a", "input": "hi", "tool_choice": {"type": "web_search"},
        "tools": [{"type": "web_search"}, {"type": "function", "name": "run"}]});
    let error = kit.open((RESPONSES, CHAT), "m", false, &body.to_string()).err();
    same!(error, Some(elaina_plugin::said!("search_limits").to_string()));
    // 只带搜索的请求搜不了就报错换候选，可选的也一样；和函数一起发时才去掉搜索、告诉模型、请求照发。
    let mut only = json!({"input": "hi", "tools": [{"type": "web_search"}], "max_tool_calls": 2});
    for upstream in [CHAT, MESSAGES, GEMINI] {
        for choice in [json!("auto"), json!("required")] {
            only["tool_choice"] = choice;
            holds!(kit.open((RESPONSES, upstream), "m", false, &only.to_string()).is_err(), "{upstream}");
        }
    }
    let error = kit.open((MESSAGES, CHAT), "m", false,
        &json!({"messages": [{"role": "user", "content": "hi"}], "tools": [{"type": "web_search_20250305", "name": "web_search"}]}).to_string()).err();
    same!(error, Some(elaina_plugin::said!("search_limits").to_string()));
    let mut with_run = only.clone();
    with_run["tools"] = json!([{"type": "web_search"}, {"type": "function", "name": "run", "parameters": {"type": "object"}}]);
    with_run["tool_choice"] = json!("auto");
    for upstream in [CHAT, MESSAGES, GEMINI] {
        let turn = kit.open((RESPONSES, upstream), "m", false, &with_run.to_string())?;
        holds!(turn.raw.contains("run") && turn.raw.contains("Web search is unavailable"), "{}", turn.raw);
        same!(turn.losses.iter().any(|loss| loss.starts_with("tools[].web_search (")), kit.settings["loss_report"] != false);
    }
    let body = json!({"messages": [{"role": "user", "content": "hi"}],
        "tools": [{"type": "web_search_20250305", "name": "web_search", "max_uses": "2"}]});
    let error = kit.open((MESSAGES, RESPONSES), "m", false, &body.to_string()).err();
    same!(error, Some(elaina_plugin::said!("search_limits").to_string()));
    // 上游限不了次数时去掉上限照搜，记丢失；官方 API Key 能限就带上。
    let mut paid = Kit::new(&json!({"paid_search": true}));
    let body = json!({"messages": [{"role": "user", "content": "hi"}],
        "tools": [{"type": "web_search_20250305", "name": "web_search", "max_uses": 8}]});
    for (limits, sent) in [(false, None), (true, Some(json!(8)))] {
        paid.quirks = json!({"web_search": {"supported": true, "source": "config", "max_uses": limits}});
        let turn = paid.open((MESSAGES, RESPONSES), "m", false, &body.to_string())?;
        same!(turn.sent["tools"], json!([{"type": "web_search"}]));
        same!(turn.sent.get("max_tool_calls").cloned(), sent);
        holds!(!turn.raw.contains("Web search is unavailable"), "{}", turn.raw);
        same!(turn.losses.iter().any(|loss| loss == "tools[].max_uses"), !limits);
    }
    let mut mixed = json!({
        "input": "hi",
        "tools": [{"type": "function", "name": "run", "parameters": {"type": "object"}}, {"type": "web_search"}],
        "include": ["web_search_call.action.sources"],
    });
    let mut enabled = Kit::new(&json!({"hosted_tools": "drop", "claude_search": true}));
    let target = (RESPONSES, MESSAGES);
    let support = json!({"web_search": {"supported": true, "source": "config", "max_uses": true}});
    let mut unpaid = Kit::new(&json!({"hosted_tools": "drop"}));
    unpaid.quirks = support.clone();
    let mut denied = Kit::new(&json!({"claude_search": true}));
    denied.quirks = json!({"web_search": {"supported": false, "source": "models", "max_uses": true}});
    let mut compact = Kit::new(&json!({"hosted_tools": "drop", "claude_search": true, "paid_search": true}));
    compact.about.can = 1 << 10;
    // Pi 摘要去掉工具和搜索并逐项上报，其余和普通生成一样转换。
    let mut summary = mixed.clone();
    summary["input"] = json!([
        {"type":"message","role":"developer","content":[{"type":"input_text",
            "text":"You are a context summarization assistant. Preserve constraints."}]},
        {"type":"message","role":"user","content":[{"type":"input_text",
            "text":"<conversation>permission: read-only</conversation>"}]},
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Noted."}]},
        {"type":"message","role":"user","content":[{"type":"input_text","text":"Summarize in order."}]},
    ]);
    summary["max_output_tokens"] = json!(12288);
    summary["prompt_cache_key"] = json!("pi-summary");
    summary["reasoning"] = json!({"effort":"low","summary":"auto"});
    summary["text"] = json!({"format":{"type":"json_schema","name":"summary",
        "schema":{"type":"object","properties":{"summary":{"type":"string"}},"required":["summary"]}},"verbosity":"high"});
    summary["service_tier"] = json!("priority");
    summary["tool_choice"] = json!("auto");
    summary["parallel_tool_calls"] = json!(true);
    summary["include"] = json!(["reasoning.encrypted_content","web_search_call.action.sources"]);
    let turn = compact.open_with(4, &support, target, "claude-opus-4-6", false, &summary.to_string())?;
    let ordinary = compact.open_with(0, &support, target, "claude-opus-4-6", false, &summary.to_string())?;
    let mut want = ordinary.sent.clone();
    for key in ["tools", "tool_choice"] {
        holds!(want.as_object_mut().expect("object").remove(key).is_some(), "{key}: {}", ordinary.raw);
    }
    same!(turn.sent, want);
    for key in ["thinking", "output_config"] {
        holds!(turn.sent.get(key).is_some(), "{key}: {}", turn.raw);
    }
    same!(turn.sent["max_tokens"], json!(12288));
    same!(turn.sent["metadata"]["user_id"], json!("pi-summary"));
    same!(turn.sent["system"].as_array().map(Vec::len), Some(1));
    holds!(turn.sent["system"][0]["text"].as_str().is_some_and(|text| text.contains("Preserve constraints")),
        "{}", turn.raw);
    let history = turn.sent["messages"].as_array().map(Vec::as_slice).unwrap_or_default();
    same!(history.iter().map(|message| message["role"].as_str()).collect::<Vec<_>>(),
        [Some("user"), Some("assistant"), Some("user")]);
    same!(history[0]["content"][0]["text"], json!("<conversation>permission: read-only</conversation>"));
    same!(history[1]["content"][0]["text"], json!("Noted."));
    same!(history[2]["content"][0]["text"], json!("Summarize in order."));
    holds!(!turn.raw.contains("Web search is unavailable"), "{}", turn.raw);
    let mut added: Vec<_> = turn.losses.iter().filter(|loss| !ordinary.losses.contains(loss)).collect();
    added.sort();
    let dropped = ["include[] (compaction)", "parallel_tool_calls", "tool_choice", "tools[] (compaction)",
        "tools[].web_search (compaction)"];
    same!(added, dropped);
    // 别的客户端压缩时只少搜索。logprobs 转 Messages 一律拒绝，压缩也不例外。
    let mut codex = summary.clone();
    codex["input"][0]["content"][0]["text"] = json!("You are performing a CONTEXT CHECKPOINT COMPACTION.");
    let turn = compact.open_with(4, &support, target, "claude-opus-4-6", false, &codex.to_string())?;
    let mut ordinary = compact.open_with(0, &support, target, "claude-opus-4-6", false, &codex.to_string())?;
    ordinary.sent["tools"].as_array_mut().expect("tools").retain(|tool| tool["name"] != "web_search");
    same!(turn.sent["tools"].as_array().map(Vec::len), Some(1));
    same!(turn.sent, ordinary.sent);
    let added: Vec<_> = turn.losses.iter().filter(|loss| !ordinary.losses.contains(loss)).collect();
    same!(added, ["tools[].web_search (compaction)"]);
    for body in [&summary, &codex] {
        let mut body = body.clone();
        body["top_logprobs"] = json!(2);
        holds!(compact.open_with(4, &support, target, "claude-opus-4-6", false, &body.to_string()).is_err(), "{body}");
    }
    // Responses 直通用同一条规则：Pi 摘要只少这几项，别的客户端和普通生成一字不改。
    let same = (RESPONSES, RESPONSES);
    let mut want = summary.clone();
    for key in ["tools", "tool_choice", "parallel_tool_calls"] {
        want.as_object_mut().expect("object").remove(key);
    }
    want["include"] = json!(["reasoning.encrypted_content"]);
    let direct = compact.open_with(4, &support, same, "claude-opus-4-6", false, &summary.to_string())?;
    same!(direct.sent, want);
    let mut lost = direct.losses.clone();
    lost.sort();
    same!(lost, dropped);
    for (class, body) in [(4, &codex), (0, &summary)] {
        let direct = compact.open_with(class, &support, same, "claude-opus-4-6", false, &body.to_string())?;
        same!(direct.raw, body.to_string());
    }
    mixed["tool_choice"] = json!({"type": "web_search"});
    let turn = compact.open_with(4, &support, target, "m", false, &mixed.to_string())?;
    same!(turn.sent["tools"].as_array().map(Vec::len), Some(1));
    same!(turn.sent["tool_choice"]["type"], json!("auto"));
    same!(turn.losses, ["tools[].web_search (compaction)"]);
    mixed.as_object_mut().expect("object").remove("tool_choice");
    // 能力未知、没有许可、明确不支持，都只去掉搜索。
    for (one, loss) in [
        (&enabled, "tools[].web_search (search_denied)"),
        (&unpaid, "tools[].web_search (search_off_messages)"),
        (&denied, "tools[].web_search (search_denied:models)"),
    ] {
        let turn = one.open(target, "m", false, &mixed.to_string())?;
        same!(turn.sent["tools"].as_array().map(Vec::len), Some(1));
        same!(turn.sent["tools"][0]["name"], json!("run"));
        same!(turn.sent["tool_choice"]["type"], json!("auto"));
        same!(turn.losses, [loss]);
        same!(turn.flags & NO_REPLAY, 0);
    }
    enabled.about.can = 1 << 10;
    {
        let turn = enabled.open(target, "m", false, &mixed.to_string())?;
        same!(turn.sent["tools"][1]["type"], json!("web_search_20250305"));
    }
    enabled.about.can = 0;
    enabled.quirks = support;
    let turn = enabled.open(target, "m", false, &mixed.to_string())?;
    same!(turn.sent["tools"][0]["name"], json!("run"));
    same!(turn.sent["tools"][1], json!({"type": "web_search_20250305", "name": "web_search"}));
    same!(turn.sent["tool_choice"]["type"], json!("auto"));
    same!(turn.losses, Vec::<String>::new());
    same!(turn.flags & NO_REPLAY, NO_REPLAY);
    let direct = unpaid.open((RESPONSES, RESPONSES), "m", false, &mixed.to_string())?;
    same!(direct.sent["tools"], mixed["tools"]);
    same!(direct.flags & NO_REPLAY, 0);

    mixed["tool_choice"] = json!({"type": "web_search"});
    same!(unpaid.open(target, "m", false, &mixed.to_string()).err(),
        Some(elaina_plugin::said!("search_off_messages").to_string()));
    same!(denied.open(target, "m", false, &mixed.to_string()).err(),
        Some(elaina_plugin::said!("search_denied", source = "models").to_string()));
    // 许可开了、能力未知，必须搜索的照发，次数上限也带上。
    denied.quirks = json!({});
    mixed["max_tool_calls"] = json!(2);
    for one in [&enabled, &denied] {
        let turn = one.open(target, "m", false, &mixed.to_string())?;
        same!(turn.sent["tool_choice"], json!({"type": "tool", "name": "web_search"}));
        same!(turn.sent["tools"][1]["max_uses"], json!(2));
        same!(turn.flags & NO_REPLAY, NO_REPLAY);
    }
    mixed.as_object_mut().expect("object").remove("max_tool_calls");
    mixed["tools"][1]["external_web_access"] = json!(false);
    mixed["tool_choice"] = json!("auto");
    let turn = enabled.open(target, "m", false, &mixed.to_string())?;
    same!(turn.losses, ["tools[].web_search (search_limits)"]);
    holds!(turn.raw.contains("Web search is unavailable"), "{}", turn.raw);
    mixed["tool_choice"] = json!({"type": "web_search"});
    same!(enabled.open(target, "m", false, &mixed.to_string()).err(),
        Some(elaina_plugin::said!("search_limits").to_string()));
    mixed["tools"][1] = json!({"type": "web_search"});

    for choice in [json!("none"), json!({"type": "allowed_tools", "mode": "auto",
        "tools": [{"type": "function", "name": "run"}]})] {
        mixed["tool_choice"] = choice;
        let turn = unpaid.open(target, "m", false, &mixed.to_string())?;
        same!(turn.sent["tools"].as_array().map(Vec::len), Some(1));
        same!(turn.losses, Vec::<String>::new());
        same!(turn.flags & NO_REPLAY, 0);
    }
    mixed["tools"][0]["name"] = json!("web_search");
    mixed["tool_choice"] = json!({"type": "function", "name": "web_search"});
    let turn = unpaid.open(target, "m", false, &mixed.to_string())?;
    same!(turn.sent["tools"].as_array().map(Vec::len), Some(1));
    holds!(turn.sent["tools"][0].get("input_schema").is_some(), "{}", turn.raw);

    let mut undeclared = json!({"input": "hi", "tools": [{"type": "function", "name": "run"}]});
    let turn = enabled.open(target, "m", false, &undeclared.to_string())?;
    same!(turn.sent["tools"].as_array().map(Vec::len), Some(1));
    same!(turn.losses, Vec::<String>::new());
    undeclared["input"] = json!([
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "additional_tools", "tools": [{"type": "web_search"}]},
    ]);
    same!(enabled.open(target, "m", false, &undeclared.to_string())?.sent["tools"].as_array().map(Vec::len), Some(1));
    undeclared["tool_choice"] = json!({"type": "web_search"});
    same!(enabled.open(target, "m", false, &undeclared.to_string()).err(),
        Some(elaina_plugin::said!("search_not_declared").to_string()));
    let priority = json!({"messages":[{"role":"user","content":"hi"}],"service_tier":"priority"});
    let fast = kit.open((CHAT, MESSAGES), "claude-opus-4-6", false, &priority.to_string())?;
    same!(fast.sent["speed"], json!("fast"));
    let long_id = "c".repeat(65);
    let replay = json!({
        "tools": [{"type":"function","function":{"name":"inventory.lookup","parameters":{"type":"object"}}}],
        "tool_choice":{"type":"function","function":{"name":"inventory.lookup"}},
        "messages":[{"role":"assistant","tool_calls":[{"id":long_id,"type":"function",
            "function":{"name":"inventory.lookup","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":long_id,"content":"ok"}]
    });
    let mut turn = kit.open((CHAT, RESPONSES), "m", false, &replay.to_string())?;
    let alias = turn.sent["tools"][0]["name"].clone();
    holds!(alias != "inventory.lookup", "{}", turn.raw);
    same!(turn.sent["tool_choice"]["name"], alias);
    let history = turn.sent["input"].as_array().unwrap();
    let call = history.iter().find(|item| item["type"] == "function_call").unwrap();
    let result = history.iter().find(|item| item["type"] == "function_call_output").unwrap();
    same!(call["name"], alias);
    same!(call["call_id"], result["call_id"]);
    holds!(call["call_id"].as_str().is_some_and(|id| id.len() <= 64), "{}", turn.raw);
    let answer = turn.whole(&json!({"id":"resp_1","model":"m","status":"completed","output":[
        {"type":"function_call","id":"fc_1","call_id":"call_new","name":alias,"arguments":"{}"}
    ]}))?;
    same!(answer["choices"][0]["message"]["tool_calls"][0]["function"]["name"], json!("inventory.lookup"));

    // 分了组的工具，点名时没写组。
    let body = json!({"model": "a", "input": "hi", "tool_choice": {"type": "function", "name": "add"},
        "tools": [{"type": "namespace", "name": "mcp__cal", "tools": [{"type": "function", "name": "add"}]}]});
    let turn = kit.open((RESPONSES, CHAT), "m", false, &body.to_string())?;
    same!(turn.sent["tool_choice"]["function"]["name"], json!("mcp__cal__add"));

    // #331 Codex 从 GPT 切过来：同一个工具在 tools 和 additional_tools 的 functions 组里各一份，只发一份。
    let tool = json!({"type": "function", "name": "list_agent_models", "parameters": {"type": "object"}});
    let twice = json!({"model": "a", "tools": [tool], "input": [{"type": "message", "role": "user", "content": "hi"},
        {"type": "additional_tools", "tools": [{"type": "namespace", "name": "functions", "tools": [tool]}]}]});
    let turn = kit.open((RESPONSES, MESSAGES), "m", false, &twice.to_string())?;
    same!(turn.sent["tools"].as_array().map(Vec::len), Some(1));
    // 真的不同的两个工具拼出同一个名字，仍然报错。
    let clash = json!({"model": "a", "input": "hi", "tools": [{"type": "function", "name": "cal__add"},
        {"type": "namespace", "name": "cal", "tools": [{"type": "function", "name": "add"}]}]});
    same!(kit.open((RESPONSES, CHAT), "m", false, &clash.to_string()).err(),
        Some(elaina_plugin::said!("tool_names", name = "cal__add").to_string()));
    Ok(())
}

/// 22. Mistral：请求字段清理、思考块、停止原因、工具编号和 FastAPI 错误形状。
fn mistral_channel(kit: &Kit) -> Check {
    let quirks = json!({"vendor": "mistral", "stream_options": false});
    let mistral = |pair, model: &str, stream, body: &str| kit.open_with(0, &quirks, pair, model, stream, body);
    let carry = kit.settings["reasoning_carry"] != false;
    let report = kit.settings["loss_report"] != false;

    // 同协议：改名、删不认的键、贪心采样补 top_p，metadata 只留非空字符串。
    let body = json!({
        "model": "m",
        "messages": [
            {"role": "developer", "content": "rules", "name": "dev"},
            {"role": "user", "content": "hi", "name": "u"},
            {"role": "tool", "tool_call_id": "c1", "name": "lookup", "content": "ok"},
            {"role": "assistant", "content": "plain", "reasoning_content": "from text"},
        ],
        "user": "u1",
        "store": true,
        "seed": 7,
        "max_completion_tokens": 32,
        "temperature": 0,
        "top_p": 0.9,
        "service_tier": "flex",
        "stream_options": {"include_usage": true},
        "metadata": {"empty": "", "num": 1, "keep": "v"},
    });
    let turn = mistral((CHAT, CHAT), "m", true, &body.to_string())?;
    for gone in ["user", "store", "seed", "max_completion_tokens", "service_tier", "stream_options"] {
        holds!(turn.sent.get(gone).is_none(), "{gone} 还在：{}", turn.raw);
    }
    same!(turn.sent["max_tokens"], json!(32));
    same!(turn.sent["random_seed"], json!(7));
    same!(turn.sent["temperature"], json!(0));
    same!(turn.sent["top_p"], json!(1));
    same!(turn.sent["metadata"], json!({"keep": "v"}));
    same!(turn.sent["messages"][0]["role"], json!("system"));
    holds!(turn.sent["messages"][0].get("name").is_none(), "developer 消息不带 name");
    holds!(turn.sent["messages"][1].get("name").is_none(), "user 消息不带 name");
    same!(turn.sent["messages"][2]["name"], json!("lookup"));
    let same_expected = json!([
        {"type": "thinking", "closed": true, "thinking": [{"type": "text", "text": "from text"}]},
        {"type": "text", "text": "plain"},
    ]);
    same!(turn.sent["messages"][3]["content"], if carry { same_expected } else { json!("plain") });
    holds!(turn.sent["messages"][3].get("reasoning_content").is_none(), "不带 reasoning_content");

    // 跨协议：developer 改 system，user 记入损失，贪心采样补 top_p，不发 service_tier。
    let body = json!({
        "model": "magistral-small-latest",
        "max_tokens": 64,
        "temperature": 0,
        "top_p": 0.9,
        "service_tier": "flex",
        "metadata": {"user_id": "u1"},
        "messages": [
            {"role": "developer", "content": "rules"},
            {"role": "user", "content": "hi"},
        ],
    });
    let turn = mistral((MESSAGES, CHAT), "magistral-small-latest", true, &body.to_string())?;
    same!(turn.sent["messages"][0]["role"], json!("system"));
    same!(turn.sent["max_tokens"], json!(64));
    same!(turn.sent["temperature"], json!(0));
    same!(turn.sent["top_p"], json!(1));
    for gone in ["user", "service_tier", "metadata"] {
        holds!(turn.sent.get(gone).is_none(), "{gone} 还在：{}", turn.raw);
    }
    for lost in ["metadata.user_id", "service_tier"] {
        same!(turn.losses.iter().any(|path| path.as_str() == lost), report);
    }

    // 上游的思考块几种写法都认，model_length 是截断。
    let mut turn = mistral((MESSAGES, CHAT), "magistral-small-latest", true, &ask(MESSAGES))?;
    let seen = turn.play(&[
        chunk(&json!({"content": [
            {"type": "thinking", "thinking": ["raw ", {"text": "step"}, {"type": "text", "text": " typed"}]},
            {"type": "text", "text": "答"},
        ]})),
        chat_end("model_length"),
    ])?;
    let content = blocks(&seen);
    same!(content.len(), 2);
    same!(content[0]["thinking"], json!("raw step typed"));
    same!(content[1]["text"], json!("答"));
    let end = seen.iter().find(|e| e["type"] == "message_delta").ok_or("没有 message_delta")?;
    same!(end["delta"]["stop_reason"], json!("max_tokens"));

    // 上一轮的思考块写回 Mistral 时换成 thinking 块，不写 reasoning_content。
    let body = json!({
        "model": "magistral-small-latest",
        "max_tokens": 64,
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": content},
            {"role": "user", "content": "再答"},
        ],
    });
    let next = mistral((MESSAGES, CHAT), "magistral-small-latest", true, &body.to_string())?;
    let round_expected = json!([
        {"type": "thinking", "closed": true, "thinking": [{"type": "text", "text": "raw step typed"}]},
        {"type": "text", "text": "答"},
    ]);
    same!(next.sent["messages"][1]["content"], if carry { round_expected } else { json!("答") });
    holds!(next.sent["messages"][1].get("reasoning_content").is_none(), "不带 reasoning_content");

    if !carry {
        same!(next.losses.iter().any(|path| path == "messages[].content[].thinking"), report);
    }
    let mut normal = mistral((MESSAGES, CHAT), "magistral-small-latest", false, &ask(MESSAGES))?;
    let answer = normal.whole(&json!({"detail":"note", "choices":[{"finish_reason":"stop",
        "message":{"role":"assistant","content":"valid"}}]}))?;
    same!(answer["content"][0]["text"], json!("valid"));

    // 工具调用编号字符串 "null" 当缺失，两个调用各自生成编号不撞号。
    let mut turn = mistral((MESSAGES, CHAT), "magistral-small-latest", true, &ask(MESSAGES))?;
    let seen = turn.play(&[
        chunk(&json!({"tool_calls": [{"index": 0, "id": "null", "type": "function",
            "function": {"name": "run", "arguments": "{}"}}]})),
        chunk(&json!({"tool_calls": [{"index": 1, "id": "null", "type": "function",
            "function": {"name": "run", "arguments": "{}"}}]})),
        chat_end("tool_calls"),
    ])?;
    let ids: Vec<String> = blocks(&seen).iter().filter_map(|block| block["id"].as_str().map(str::to_owned)).collect();
    same!(ids.len(), 2);
    holds!(ids.iter().all(|id| id.as_str() != "null") && ids[0] != ids[1], "{ids:?}");

    // Mistral 和 FastAPI 的错误形状都要把原因带到客户端。
    for (frame, why) in [
        (
            json!({"object": "error", "type": "billing_vibe_budget_exhausted", "message": "Vibe budget exhausted.", "code": "2304"}),
            "Vibe budget exhausted.",
        ),
        (
            json!({"object": "error", "message": {"detail": [
                {"type": "extra_forbidden", "msg": "Extra inputs are not permitted"}
            ], "type": "validation_error", "code": "extra_forbidden"}}),
            "Extra inputs are not permitted",
        ),
        (json!({"detail": "Invalid API Key"}), "Invalid API Key"),
        (json!({"detail": [{"type": "value_error", "msg": "unknown model"}]}), "unknown model"),
    ] {
        let mut turn = mistral((MESSAGES, CHAT), "magistral-small-latest", true, &ask(MESSAGES))?;
        let text = turn.event(event::SSE, "", &frame.to_string())?;
        holds!(text.contains(why), "{why} 没传给客户端：{text}");
    }
    let mut turn = mistral((MESSAGES, CHAT), "magistral-small-latest", true, &ask(MESSAGES))?;
    let text = turn.event(event::SSE, "error", &json!({"message": "stray event"}).to_string())?;
    holds!(text.contains("stray event"), "名为 error 的事件要报原因：{text}");
    Ok(())
}

/// 23. 上游没给签名的思考写给 Claude 客户端时补伪造签名，下一轮仍当没签名放回去，也不发给真实厂商。
fn forged_thinking_signature(kit: &Kit) -> Check {
    if kit.settings["signature"] == false {
        return Ok(());
    }
    let script = [
        chunk(&json!({"reasoning_content": "想"})),
        chunk(&json!({"content": "答"})),
        chat_end("stop"),
    ];
    let mut turn = kit.open((MESSAGES, CHAT), "m", true, &ask(MESSAGES))?;
    let content = blocks(&turn.play(&script)?);
    let signature = content[0]["signature"].as_str().unwrap_or_default().to_owned();
    holds!(signature.starts_with("elaina:forged:"), "{signature}");
    let token = &signature["elaina:forged:".len()..];
    holds!(
        token.len() == 48 && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/'),
        "{signature}"
    );
    // 非流式整段回复也一样。
    let mut turn = kit.open((MESSAGES, CHAT), "m", false, &ask(MESSAGES))?;
    let reply = json!({"choices": [{"message": {"role": "assistant", "reasoning_content": "想", "content": "答"},
        "finish_reason": "stop"}]});
    let whole = turn.whole(&reply)?;
    let whole = whole["content"][0]["signature"].as_str().unwrap_or_default().to_owned();
    holds!(whole.starts_with("elaina:forged:"), "{whole}");
    let history = messages(&[
        json!({"role": "user", "content": "hi"}),
        json!({"role": "assistant", "content": content}),
        json!({"role": "user", "content": "再问"}),
    ])
    .to_string();
    // 要回传历史思考的厂商按没签名处理，放回文字。
    if kit.settings["reasoning_carry"] != false {
        let next = kit.open((MESSAGES, CHAT), "deepseek-v4", true, &history)?;
        same!(next.sent["messages"][1]["reasoning_content"], json!("想"));
    }
    // 发给真实厂商的正文里不出现伪造的签名。
    for upstream in [CHAT, RESPONSES, MESSAGES] {
        let turn = kit.open((MESSAGES, upstream), "claude-opus-5", true, &history)?;
        holds!(!turn.raw.contains("forged") && !turn.raw.contains("signature"), "{}", turn.raw);
    }
    Ok(())
}

type Case = (&'static str, fn(&Kit) -> Check, &'static str);

/// 用例和管它的开关。开关是空的，表示关掉哪个都不受影响。
const CASES: [Case; 23] = [
    ("1 签名逐字节归还", seal_returns, "signature"),
    ("2 Gemini 签名回到原处", gemini_seal_returns, "signature"),
    ("3 推理丢了给空串", lost_reasoning_is_empty, "reasoning_carry"),
    ("4 推理的字段名和只要求显示思考", reasoning_names, ""),
    ("5 不攒着", nothing_held_back, ""),
    ("6 块的次序", order_is_kept, ""),
    ("7 调用和结果配对", calls_are_answered, ""),
    ("8 并行工具", parallel_calls, ""),
    ("9 工具的 schema", schema_is_untouched, ""),
    ("10 缓存断点", cache_marks, "cache_marks"),
    ("11 事件次序", event_grammar, ""),
    ("12 结尾快照", snapshot_is_complete, ""),
    ("13 断流报错", cut_is_an_error, ""),
    ("14 用量", usage_is_right, ""),
    ("15 丢失报告", losses_are_told, "loss_report"),
    ("16 历史推理回传", reasoning_comes_back, "reasoning_carry"),
    ("17 自定义工具往返", custom_tool_round_trip, "custom_tools"),
    ("18 跨厂商签名", foreign_seal_is_dropped, ""),
    ("19 客户端执行的工具往返", client_tools_round_trip, "custom_tools"),
    ("20 点名的工具没了", gone_tool_is_not_forced, ""),
    ("21 历史思考在直通和 Responses 目标上补回", carry_on_every_target, "reasoning_carry"),
    ("22 Mistral 字段、思考块和错误形状", mistral_channel, ""),
    ("23 伪造思考签名", forged_thinking_signature, "fake_signature"),
];

#[test]
fn conversion_is_consistent() {
    let mut wrong = Vec::new();
    for off in ["", "signature", "reasoning_carry", "custom_tools", "cache_marks", "loss_report", "fake_signature"] {
        let kit = Kit::new(&if off.is_empty() {
            json!({"hosted_tools": "drop"})
        } else {
            json!({"hosted_tools": "drop", off: false})
        });
        for (name, run, switch) in CASES {
            let changes = !off.is_empty() && switch == off;
            match run(&kit) {
                Ok(()) if changes => wrong.push(format!("{name}：关掉 {off} 却没有变化")),
                Err(why) if !changes => wrong.push(format!("{name}（关掉的是“{off}”）：{why}")),
                _ => {}
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
