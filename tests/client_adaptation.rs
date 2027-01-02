//! #191 客户端特征适配：只对官方登录账号发往官方目标的生成请求生效，客户端是官方客户端时原样透传。
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use elainahub::Gateway;
use base::forward::upstream::{HttpClient, http_client};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;

use super::tmp;

const SENTENCE: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
/// 普通计费行（占位 cch），用来看封签有没有动别的字节。
const BILLING: &str = "x-anthropic-billing-header: cc_version=9.9.9.abc; cc_entrypoint=cli; cch=00000;";
const ATTRIBUTION: [(&str, &str); 5] = [
    ("Http-Referer", "https://editor.example"),
    ("X-Title", "editor"),
    ("X-Platform", "desktop"),
    ("X-Zcode-Client", "editor"),
    ("X-Os-Name", "desktop-os"),
];
const STREAM: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"claude-sonnet-5-6\",\"usage\":{\"input_tokens\":1}}}\n\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t1\",\"name\" : \"proxy_Read\",\"input\":{\"nested\":{\"name\":\"proxy_Read\"}}}}\n\n\
event: content_block_stop\n\
data: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":1}}\n\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\n";
/// 非流式回复里工具参数恰好也有 name 字段，还原前缀不能碰它。
const BODY: &str = r#"{"id":"m","type":"message","role":"assistant","model":"claude-sonnet-5-6","content":[{"type":"tool_use","id":"t1","name":"proxy_Read","input":{"name":"proxy_keep"}}],"stop_reason":"tool_use","usage":{"input_tokens":1,"output_tokens":1}}"#;

#[derive(Default, Clone)]
struct Seen {
    path: String,
    headers: String,
    body: String,
}

struct Api {
    rt: Runtime,
    client: HttpClient,
}

impl Api {
    fn send(&self, method: &str, url: &str, headers: &[(&str, &str)], body: String) -> (u16, Bytes) {
        let (status, _, body) = self.send_with_headers(method, url, headers, body);
        (status, body)
    }

    fn send_with_headers(&self, method: &str, url: &str, headers: &[(&str, &str)], body: String) -> (u16, hyper::HeaderMap, Bytes) {
        let mut request = Request::builder().method(method).uri(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Bytes::from(body).into()).expect("request");
        self.rt.block_on(async {
            let response = self.client.request(request).await.expect("send");
            let status = response.status().as_u16();
            (status, response.headers().clone(), response.into_body().collect().await.expect("read").to_bytes())
        })
    }

    fn try_admin(&self, gateway: &Gateway, method: &str, path: &str, body: Value) -> (u16, Bytes) {
        let url = gateway.url();
        let (base, token) = url.split_once("/#t=").expect("url");
        self.send(
            method,
            &format!("{base}{path}"),
            &[("host", base.trim_start_matches("http://")), ("x-elaina-admin", token)],
            body.to_string(),
        )
    }

    fn admin(&self, gateway: &Gateway, method: &str, path: &str, body: Value) -> Value {
        let (status, bytes) = self.try_admin(gateway, method, path, body);
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&bytes));
        serde_json::from_slice(&bytes).expect("json")
    }

    fn set(&self, gateway: &Gateway, path: &str, value: &Value) {
        let revision = self.admin(gateway, "GET", "/api/state", json!(null))["revision"].clone();
        self.admin(gateway, "PATCH", "/api/config", json!({"revision": revision, "set": {path: value}}));
    }
}

/// 上游在工具名内部断开 HTTP 分块，第二块不能独立当 JSON 解析。
struct Split(Option<Bytes>, Option<Bytes>);

impl hyper::body::Body for Split {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(mut self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>)
        -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Infallible>>>
    {
        let chunk = self.0.take().or_else(|| self.1.take());
        std::task::Poll::Ready(chunk.map(|bytes| Ok(hyper::body::Frame::data(bytes))))
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        if self.1.is_some() {
            return hyper::body::SizeHint::default();
        }
        hyper::body::SizeHint::with_exact(self.0.as_ref().map_or(0, |bytes| bytes.len() as u64))
    }
}

/// 网关代写摘要那次生成请求的回复。
const SUMMARY: &str = r#"{"id":"m","type":"message","role":"assistant","model":"claude-sonnet-5-6","content":[{"type":"text","text":"recap"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}"#;

const CROSS: &str = r#"{"id":"m","type":"message","role":"assistant","model":"claude-sonnet-5-6","content":[
    {"type":"tool_use","id":"t1","name":"proxy_mcp__cal__add","input":{"name":"proxy_apply_patch"}},
    {"type":"tool_use","id":"t2","name":"proxy_apply_patch","input":{"input":"patch text"}}],
    "stop_reason":"tool_use","usage":{"input_tokens":1,"output_tokens":2}}"#;

async fn upstream(seen: Arc<Mutex<Vec<Seen>>>, listener: TcpListener) {
    loop {
        let (stream, _) = listener.accept().await.expect("accept");
        let seen = seen.clone();
        tokio::spawn(async move {
            let service = service_fn(move |request: Request<Incoming>| {
                let seen = seen.clone();
                async move {
                    let (parts, body) = request.into_parts();
                    let body = body.collect().await.expect("body").to_bytes();
                    let path = parts.uri.path().to_owned();
                    let headers: String = parts
                        .headers
                        .iter()
                        .map(|(name, value)| format!("{}={}\n", name.as_str(), String::from_utf8_lossy(value.as_bytes())))
                        .collect();
                    // 刷新成功但没写 `expires_in`，到期时间就是不知道。
                    if path == "/claude/token" && String::from_utf8_lossy(&body).contains("refresh-dated") {
                        seen.lock().expect("lock").push(Seen { path, ..Seen::default() });
                        let reply = json!({"access_token": format!("sk-ant-oat01-{}", "d".repeat(95))}).to_string();
                        return Ok::<_, Infallible>(Response::new(Split(Some(Bytes::from(reply)), None)));
                    }
                    if parts.method != Method::POST
                        || !matches!(&*path, "/claude/v1/messages" | "/relay/v1/messages" | "/third/v1/messages")
                    {
                        // 中转地址的探测，和发到任何地方的刷新令牌，都要能查到。
                        if path.starts_with("/relay") || headers.contains("sk-ant-ort") {
                            let body = String::from_utf8_lossy(&body).into_owned();
                            seen.lock().expect("lock").push(Seen { path, headers, body });
                        }
                        let mut response = Response::new(Split(Some(Bytes::from_static(b"{}")), None));
                        *response.status_mut() = hyper::StatusCode::NOT_FOUND;
                        return Ok::<_, Infallible>(response);
                    }
                    let text = String::from_utf8_lossy(&body).into_owned();
                    let streaming = text.contains("\"stream\":true");
                    let mut response = Response::new(if streaming {
                        let mut tail = Bytes::from_static(STREAM.as_bytes());
                        let first = tail.split_to(STREAM.find("proxy_Read").unwrap() + 3);
                        Split(Some(first), Some(tail))
                    } else {
                        let reply = if text.contains("proxy_apply_patch") {
                            CROSS
                        } else if text.contains("context checkpoint compaction") {
                            SUMMARY
                        } else {
                            BODY
                        };
                        Split(Some(Bytes::from_static(reply.as_bytes())), None)
                    });
                    response.headers_mut().insert(
                        "content-type",
                        if streaming { "text/event-stream" } else { "application/json" }
                            .parse()
                            .expect("header"),
                    );
                    let query = parts.uri.query().map(|q| format!("?{q}")).unwrap_or_default();
                    seen.lock().expect("lock").push(Seen { path: format!("{path}{query}"), headers, body: text });
                    Ok(response)
                }
            });
            let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
        });
    }
}

/// 建一个 Anthropic 官方登录渠道并导入一个 Claude 登录账号。先用客户端登录占位建渠道，删掉占位账号再导入 OAuth 账号，免得启动浏览器登录流程。
fn login_channel(api: &Api, gateway: &Gateway, token: &str) -> (u64, u64) {
    let made = api.admin(gateway, "POST", "/api/upstreams", json!({"preset": "anthropic", "login": "client"}));
    let id = made["id"].as_u64().expect("id");
    for account in made["accounts"]["added"].as_array().into_iter().flatten() {
        if let Some(account) = account.as_u64() {
            api.admin(gateway, "DELETE", &format!("/api/accounts/{account}"), json!(null));
        }
    }
    let account = json!({"type": "claude", "access_token": token, "refresh_token": format!("refresh-{token}"), "expired": "2099-01-01T00:00:00Z"});
    let imported = api.admin(gateway, "POST", &format!("/api/upstreams/{id}/import"), json!({"content": account.to_string()}));
    let added = imported["added"].as_array().expect("added");
    assert_eq!(added.len(), 1);
    (id, added[0].as_u64().expect("account id"))
}

fn last(seen: &Arc<Mutex<Vec<Seen>>>) -> Seen {
    seen.lock().expect("lock").last().cloned().expect("request")
}

#[test]
fn claude_adaptation() {
    let api = Api { rt: Runtime::new().expect("runtime"), client: http_client() };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = api.rt.block_on(TcpListener::bind("127.0.0.1:0")).expect("bind");
    let address = listener.local_addr().expect("addr");
    // SAFETY: CI 让每个测试各占一个进程，运行时的线程都还没有读过环境变量。
    unsafe { std::env::set_var("ELAINAHUB_TEST_ENDPOINT", format!("http://{address}")) };
    api.rt.spawn(upstream(seen.clone(), listener));
    let dir = tmp().join(format!("client-adaptation-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let gateway = Gateway::start(dir.clone(), Some("127.0.0.1:0".into())).expect("start");
    api.set(&gateway, "/server/retry_delay_ms", &json!(1));
    let (first, first_id) = login_channel(&api, &gateway, "claude-access-one");
    let (second, second_id) = login_channel(&api, &gateway, "claude-access-two");
    assert_ne!(first_id, second_id);
    api.set(&gateway, &format!("/upstream/{second}/enabled"), &json!(false));
    let url = gateway.url();
    let base = url.split_once("/#t=").expect("url").0.to_owned();
    let client_key = api.admin(&gateway, "GET", "/api/clients/default/key", json!(null))["key"]
        .as_str()
        .expect("client key")
        .to_owned();
    let messages = format!("{base}/v1/messages");
    let auth = format!("Bearer {client_key}");

    let ask = json!({
        "model": "claude-sonnet-5-6", "max_tokens": 16,
        "messages": [{"role": "user", "content": "hi"}],
        "metadata": {"user_id": "third-party_session_sess-1"},
        "tools": [{"name": "Read", "input_schema": {"type": "object"}}]
    });

    // 官方客户端透传用独立正文：不带第三方会话 metadata，便于断言适配没有凭空添加字段；
    // 带一条普通的计费行（占位 cch），只该封签，不该改版本或补身份句。
    let native_ask = {
        let mut body = ask.clone();
        body.as_object_mut().expect("ask object").remove("metadata");
        body["system"] = json!([{"type": "text", "text": BILLING}]);
        body
    };
    // 关掉（默认开）：非官方客户端原样发送，不补身份句、不改地址、不改工具名。
    api.set(&gateway, "/feature/codex-fidelity/claude_adaptation", &json!(false));
    let mut off_headers = vec![("authorization", auth.as_str()), ("user-agent", "third-party/1.0"), ("anthropic-beta", "custom-beta")];
    off_headers.extend(ATTRIBUTION);
    off_headers.push(("x-custom", "keep"));
    let (status, reply) = api.send(
        "POST",
        &messages,
        &off_headers,
        ask.to_string(),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    let off = last(&seen);
    assert_eq!(off.path, "/claude/v1/messages");
    for (name, _) in ATTRIBUTION {
        assert_eq!(header_of(&off, &name.to_ascii_lowercase()), None);
    }
    assert_eq!(header_of(&off, "x-custom"), Some("keep"));
    assert_eq!(header_of(&off, "x-claude-code-session-id"), None);
    assert!(!off.headers.contains("user-agent=claude-cli/"), "{}", off.headers);
    assert!(!off.body.contains(SENTENCE), "{}", off.body);
    assert!(String::from_utf8_lossy(&reply).contains("proxy_Read"), "关着不该还原");

    // 打开开关。
    api.set(&gateway, "/feature/codex-fidelity/claude_adaptation", &json!(true));
    let saved = std::fs::read_to_string(dir.join("config.toml")).expect("config");
    assert!(saved.contains("claude_adaptation = true"), "{saved}");

    // 1. 非官方客户端：补头、合并 beta、身份句、按账号和正文会话 user_id、工具名前缀、?beta=true、响应还原。
    let (status, reply) = api.send(
        "POST",
        &format!("{messages}?beta=false&beta=&beta=true"),
        &[
            ("authorization", &auth),
            ("user-agent", "third-party/1.0"),
            ("anthropic-beta", "custom-beta"),
            ("x-app", "mine"),
            ("content-type", "application/json"),
            ("x-custom", "first"),
            ("x-custom", "second"),
        ],
        ask.to_string(),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    let on = last(&seen);
    assert_eq!(on.path, "/claude/v1/messages?beta=true");
    assert_header_order(&on, &["content-type", "x-app", "anthropic-beta", "authorization", "x-custom", "x-custom"]);
    assert_eq!(values_of(&on, "x-custom"), ["first", "second"]);
    assert!(on.headers.contains("user-agent=claude-cli/2.1.358 (external, cli)"), "{}", on.headers);
    assert!(on.headers.contains("x-app=mine"), "客户端自己带的头要保留: {}", on.headers);
    assert!(on.headers.contains("anthropic-beta=claude-code-20250219"), "{}", on.headers);
    assert!(on.headers.contains("custom-beta"), "客户端 beta 要合并保留: {}", on.headers);
    assert!(on.headers.contains("x-stainless-lang=js"), "{}", on.headers);
    assert_eq!(header_of(&on, "oai-did"), None);
    assert!(on.headers.contains("x-stainless-package-version=0.128.0"), "{}", on.headers);
    assert!(on.headers.contains("anthropic-beta=claude-code-20250219,interleaved-thinking-2025-05-14"), "{}", on.headers);
    assert!(!on.headers.contains("x-stainless-helper-method"), "{}", on.headers);
    let body: Value = serde_json::from_str(&on.body).expect("json");
    let billing = body["system"][0]["text"].as_str().expect("billing").to_owned();
    let prefix = "x-anthropic-billing-header: cc_version=2.1.358.";
    assert!(billing.starts_with(prefix), "{billing}");
    assert!(billing.contains("; cc_entrypoint=cli; cch="), "{billing}");
    let print = &billing[prefix.len()..prefix.len() + 3];
    assert!(print.bytes().all(|b| b.is_ascii_hexdigit()), "{billing}");
    let cch = billing.rsplit("cch=").next().unwrap_or_default().trim_end_matches(';');
    assert!(cch.len() == 5 && cch.bytes().all(|b| b.is_ascii_hexdigit()) && cch != "00000", "{billing}");
    assert_eq!(body["system"][1]["text"], SENTENCE);
    assert_eq!(body["system"][1]["cache_control"]["type"], "ephemeral");
    assert_eq!(body["system"].as_array().map(Vec::len), Some(2));
    assert_eq!(body["tools"][0]["name"], "proxy_Read");
    let user_id = body["metadata"]["user_id"].as_str().expect("user_id").to_owned();
    let user: Value = serde_json::from_str(&user_id).expect("user json");
    assert_eq!(user["device_id"].as_str().map(str::len), Some(64));
    assert!(user["account_uuid"].is_string() && user["session_id"].is_string());
    let session = header_of(&on, "x-claude-code-session-id").expect("session header");
    assert_ne!(session, "sess-1");
    assert_eq!(session.len(), 36);
    assert_eq!(Some(session), user["session_id"].as_str());
    let replied = String::from_utf8_lossy(&reply).into_owned();
    assert!(replied.contains("\"name\":\"Read\""), "响应里还原工具名: {replied}");
    assert!(replied.contains("\"name\":\"proxy_keep\""), "工具参数不能改: {replied}");

    // 同一个账号、同一个会话：user_id 稳定。
    let (status, _) = api.send(
        "POST",
        &messages,
        &[("authorization", &auth), ("user-agent", "third-party/1.0")],
        ask.to_string(),
    );
    assert_eq!(status, 200);
    let again = last(&seen);
    assert_eq!(header_of(&again, "x-claude-code-session-id"), Some(session));
    let body2: Value = serde_json::from_str(&again.body).expect("json");
    assert_eq!(body2["metadata"]["user_id"], body["metadata"]["user_id"]);
    assert_eq!(body2["system"][0]["text"], billing, "同一正文的计费行 cch 应一致");

    // 流式回复也还原工具名。
    // 一帧分多条 data 行，工具字段和参数同名，不依赖 JSON 紧凑编码。
    let mut streaming = ask.clone();
    streaming["stream"] = json!(true);
    let (status, reply) = api.send(
        "POST",
        &messages,
        &[("authorization", &auth), ("user-agent", "third-party/1.0")],
        streaming.to_string(),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    let streamed = String::from_utf8_lossy(&reply).into_owned();
    assert!(streamed.contains("\"name\" : \"Read\""), "{streamed}");
    assert!(streamed.contains(r#""nested":{"name":"proxy_Read"}"#), "{streamed}");
    streaming.as_object_mut().unwrap().remove("tools");
    let (status, reply) = api.send("POST", &messages, &[("authorization", &auth)], streaming.to_string());
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&reply).contains(r#""name" : "proxy_Read""#));

    let long = "x".repeat(128);
    let collision = json!({"model":"claude-sonnet-5-6", "max_tokens": 16,
        "tools":[{"name":"Read"},{"name":"proxy_Read"},{"name":long},{"name":"mcp__cal__add"},{"type":"custom","name":"patch"}],
        "tool_choice":{"type":"tool","name":"Read"},
        "messages":[{"role":"assistant","content":[{"type":"tool_use","id":"a","name":"Read","input":{"name":"Read"}}]}]});
    let (status, reply) = api.send("POST", &messages, &[("authorization", &auth)], collision.to_string());
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_slice::<Value>(&reply).unwrap()["content"][0]["name"], "proxy_Read");
    let sent: Value = serde_json::from_str(&last(&seen).body).unwrap();
    let names = &sent["tools"];
    assert_ne!(names[0]["name"], names[1]["name"]);
    assert_eq!(names[1]["name"], "proxy_Read");
    assert!(names[2]["name"].as_str().unwrap().len() <= 128);
    assert_eq!(names[3]["name"], "proxy_mcp__cal__add");
    assert_eq!(names[4]["name"], "proxy_patch");
    assert_eq!(sent["tool_choice"]["name"], names[0]["name"]);
    assert_eq!(sent["messages"][0]["content"][0]["name"], names[0]["name"]);
    assert_eq!(sent["messages"][0]["content"][0]["input"]["name"], "Read");

    // 在转换器还原 namespace、识别 custom 之前去掉本轮别名，不能改参数。
    let tools = json!({"model":"claude-sonnet-5-6","input":"use both", "tools":[
        {"type":"namespace","name":"mcp__cal","tools":[{"type":"function","name":"add","parameters":{"type":"object"}}]},
        {"type":"custom","name":"apply_patch","format":{"type":"text"}}
    ]});
    let (status, reply) = api.send("POST", &format!("{base}/v1/responses"), &[
        ("authorization", &auth), ("anthropic-version", "test-version"),
        ("anthropic-beta", "my-beta,oauth-2025-04-20"), ("x-stainless-lang", "rust"),
    ], tools.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    let sent = last(&seen);
    assert_header_order(&sent, &["anthropic-beta", "content-type"]);
    assert_eq!(header_of(&sent, "anthropic-version"), Some("test-version"));
    assert_eq!(header_of(&sent, "x-stainless-lang"), Some("rust"));
    let betas = betas_of(&sent);
    for one in ["my-beta", "oauth-2025-04-20"] {
        assert_eq!(betas.iter().filter(|beta| **beta == one).count(), 1, "{betas:?}");
    }
    assert_eq!(values_of(&sent, "authorization"), ["Bearer claude-access-one"]);
    assert_eq!(header_of(&sent, "x-api-key"), None);
    let answer: Value = serde_json::from_slice(&reply).unwrap();
    let output = &answer["output"];
    assert_eq!(output[0]["namespace"], "mcp__cal", "{answer}");
    assert_eq!(output[0]["name"], "add");
    assert_eq!(serde_json::from_str::<Value>(output[0]["arguments"].as_str().unwrap()).unwrap()["name"], "proxy_apply_patch");
    assert_eq!(output[1]["type"], "custom_tool_call");
    assert_eq!(output[1]["input"], "patch text");

    // 换一个账号：同样的会话编号，得到的 user_id 不同（按账号隔离）。
    api.set(&gateway, &format!("/upstream/{first}/enabled"), &json!(false));
    api.set(&gateway, &format!("/upstream/{second}/enabled"), &json!(true));
    let (status, _) = api.send(
        "POST",
        &messages,
        &[("authorization", &auth), ("user-agent", "third-party/1.0")],
        ask.to_string(),
    );
    assert_eq!(status, 200);
    let switched = last(&seen);
    let switched_session = header_of(&switched, "x-claude-code-session-id").expect("switched session");
    assert_ne!(switched_session, session);
    let other: Value = serde_json::from_str(&switched.body).expect("json");
    let other_id = other["metadata"]["user_id"].as_str().expect("user_id");
    assert_ne!(other_id, user_id.as_str());
    api.set(&gateway, &format!("/upstream/{first}/enabled"), &json!(true));
    api.set(&gateway, &format!("/upstream/{second}/enabled"), &json!(false));

    // 2. 官方 Claude Code 客户端原样透传：不加身份句、不加 beta=true、不换 UA。
    let (status, _) = api.send(
        "POST",
        &messages,
        &[("authorization", &auth), ("user-agent", "claude-cli/9.9.9 (external, cli)"), ("x-claude-code-session-id", "native-session")],
        native_ask.to_string(),
    );
    assert_eq!(status, 200);
    let native = last(&seen);
    assert_eq!(native.path, "/claude/v1/messages");
    assert_eq!(header_of(&native, "x-claude-code-session-id"), Some("native-session"));
    assert!(!native.headers.contains("claude-cli/2.1.358"), "{}", native.headers);
    assert!(!native.body.contains(SENTENCE), "{}", native.body);
    let native_body: Value = serde_json::from_str(&native.body).expect("json");
    let original = native_body["system"][0]["text"].as_str().expect("billing");
    assert!(
        original.starts_with("x-anthropic-billing-header: cc_version=9.9.9.abc; cc_entrypoint=cli; cch="),
        "{original}"
    );
    assert!(!original.contains("cch=00000"), "透传只封占位，不改版本和来源: {original}");
    assert_eq!(native_body["system"].as_array().map(Vec::len), Some(1));
    assert_eq!(native_body["tools"][0]["name"], "Read");
    assert!(native_body["metadata"].is_null());

    // 3. API 密钥渠道不参与。
    let mock = format!("http://{address}");
    let prefix = format!("{mock}/third/v1");
    let third_party = json!({
        "name": "third",
        "base_url": prefix,
        "key": "sk-third-party",
        "discovery": {
            "base_url": prefix, "vendor": "other", "models": ["api-model"], "quota": [],
            "latency_ms": null, "checked_at_ms": 0,
            "endpoints": [{"protocol": "messages", "status": "yes", "prefix": prefix,
                "reason": {"key": "detect.manual", "args": {}}}]
        }
    });
    api.admin(&gateway, "POST", "/api/upstreams", third_party);
    let ask_api = json!({"model": "api-model", "max_tokens": 16,
        "system": [{"type": "text", "text": BILLING}],
        "messages": [{"role": "user", "content": "hi"}]});
    let mut third_headers = vec![("authorization", auth.as_str()), ("user-agent", "third-party/1.0")];
    third_headers.extend([("x-app", "third-party"), ("content-type", "application/json")]);
    third_headers.extend(ATTRIBUTION);
    let (status, _) = api.send(
        "POST",
        &messages,
        &third_headers,
        ask_api.to_string(),
    );
    assert_eq!(status, 200);
    let third = last(&seen);
    assert_eq!(third.path, "/third/v1/messages");
    assert_header_order(&third, &["x-app", "content-type"]);
    for (name, value) in ATTRIBUTION {
        assert_eq!(header_of(&third, &name.to_ascii_lowercase()), Some(value));
    }
    assert_eq!(header_of(&third, "x-claude-code-session-id"), None);
    assert!(!third.headers.contains("user-agent=claude-cli/"), "{}", third.headers);
    assert!(!third.body.contains(SENTENCE), "{}", third.body);
    assert!(!third.body.contains("x-anthropic-billing-header"), "第三方渠道不带计费行: {}", third.body);
    // 普通密钥两个头都发，不带 OAuth beta。
    assert_eq!(values_of(&third, "x-api-key"), ["sk-third-party"]);
    assert_eq!(values_of(&third, "authorization"), ["Bearer sk-third-party"]);
    assert!(betas_of(&third).is_empty(), "{}", third.headers);

    // 没有无限重试。
    let total = seen.lock().expect("lock").len();
    assert!(total >= 6 && total <= 12, "{total}");

    // system 和 metadata 是 null 时原位替换，不多插一个同名键。
    let mut nulls = ask.clone();
    nulls["system"] = json!(null);
    nulls["metadata"] = json!(null);
    let (status, reply) =
        api.send("POST", &messages, &[("authorization", &auth), ("user-agent", "third-party/1.0")], nulls.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    let filled = last(&seen);
    for key in ["\"system\":", "\"metadata\":"] {
        assert_eq!(filled.body.matches(key).count(), 1, "{}", filled.body);
    }
    let body: Value = serde_json::from_str(&filled.body).expect("json");
    assert_eq!(body["system"][1]["text"], SENTENCE);
    assert!(body["metadata"]["user_id"].is_string(), "{}", filled.body);

    // metadata 不是对象：丢掉原值重建，照常补头和正文，会话头和 user_id 一致，详情里只写字段名。
    let mut broken = ask.clone();
    broken["metadata"] = json!("third-party");
    let (status, reply) =
        api.send("POST", &messages, &[("authorization", &auth), ("user-agent", "third-party/1.0")], broken.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    let rebuilt = last(&seen);
    assert_eq!(rebuilt.path, "/claude/v1/messages?beta=true");
    assert!(rebuilt.headers.contains("user-agent=claude-cli/2.1.358 (external, cli)"), "{}", rebuilt.headers);
    assert!(rebuilt.headers.contains("x-stainless-lang=js"), "{}", rebuilt.headers);
    let body: Value = serde_json::from_str(&rebuilt.body).expect("json");
    assert_eq!(body["metadata"].as_object().map(serde_json::Map::len), Some(1), "{}", rebuilt.body);
    let user: Value = serde_json::from_str(body["metadata"]["user_id"].as_str().expect("user_id")).expect("user json");
    assert_eq!(header_of(&rebuilt, "x-claude-code-session-id"), user["session_id"].as_str());
    assert!(!rebuilt.body.contains("third-party"), "丢掉的原值不能搬到别处: {}", rebuilt.body);
    assert_eq!(body["messages"], broken["messages"]);
    assert_eq!(body["tools"][0]["input_schema"], broken["tools"][0]["input_schema"]);
    assert_eq!(body["system"][1]["text"], SENTENCE);
    let replied = String::from_utf8_lossy(&reply).into_owned();
    assert!(replied.contains("\"name\":\"Read\""), "{replied}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let id = api.admin(&gateway, "GET", "/api/requests", json!(null))["items"][0]["id"].clone();
        let lost = api.admin(&gateway, "GET", &format!("/api/plugins/translate/view/0?subject={id}"), json!(null));
        if lost["rows"].as_array().is_some_and(|rows| rows.iter().any(|row| row[1] == "claude_adaptation.metadata.invalid")) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "详情没有写明原因：{lost}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    // 正文不是合法 JSON、system 类型或数组成员不对：本地 400，不发上游。
    let before = seen.lock().expect("lock").len();
    let head = r#"{"model":"claude-sonnet-5-6","max_tokens":16,"messages":[{"role":"user","content":"hi"}]"#;
    let cases = [
        (format!("{head},"), ""),
        (format!(r#"{head},"system":5}}"#), "system must be"),
        (format!(r#"{head},"system":{{"type":"text","text":"x"}}}}"#), "system must be"),
        (format!(r#"{head},"system":["x"]}}"#), "system[0]"),
        (format!(r#"{head},"system":[{{"type":"text","text":"ok"}},{{"type":"image","text":"x"}}]}}"#), "system[1]"),
        (format!(r#"{head},"system":[{{"type":"text","text":5}}]}}"#), "system[0]"),
    ];
    for (raw, detail) in cases {
        let (status, reply) = api.send("POST", &messages, &[("authorization", &auth), ("user-agent", "third-party/1.0")], raw.clone());
        let reply = String::from_utf8_lossy(&reply).into_owned();
        assert_eq!(status, 400, "{raw}: {reply}");
        assert!(reply.contains(detail), "{raw}: {reply}");
    }
    assert_eq!(seen.lock().expect("lock").len(), before, "本地 400 不能发上游");

    // 键名写成 \u 转义是合法 JSON：按解码后的名字认，照常改写计费行，其它块不动。
    let escaped = format!(r#"{head},"system":[{{"typ\u0065":"text","t\u0065xt":"{BILLING}"}},{{"type":"text","text":"keep"}}]}}"#);
    let (status, reply) = api.send("POST", &messages, &[("authorization", &auth), ("user-agent", "third-party/1.0")], escaped);
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    let sent = last(&seen);
    assert!(sent.body.contains(r#""t\u0065xt":"x-anthropic-billing-header: cc_version=2.1.358."#), "{}", sent.body);
    let body: Value = serde_json::from_str(&sent.body).expect("json");
    assert_eq!(body["system"][1]["text"], SENTENCE);
    assert_eq!(body["system"][2]["text"], "keep");
    assert_eq!(body["system"].as_array().map(Vec::len), Some(3));

    // #311 Pi 的提示词压缩也是生成请求：照样补计费行、身份句和工具名前缀，原来的摘要要求一字不动。
    let summary = json!({"model": "claude-sonnet-5-6", "max_tokens": 16,
        "system": [{"type": "text", "text": "You are a context summarization assistant. Summarize the conversation so far."}],
        "messages": [{"role": "user", "content": "<conversation>hi</conversation>\n\nCreate a structured context checkpoint summary."}],
        "tools": [{"name": "Read", "input_schema": {"type": "object"}}]});
    let (status, reply) = api.send("POST", &messages, &[("authorization", &auth), ("user-agent", "pi/1.0")], summary.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    let sent = last(&seen);
    assert_eq!(sent.path, "/claude/v1/messages?beta=true");
    assert!(sent.headers.contains("user-agent=claude-cli/2.1.358 (external, cli)"), "{}", sent.headers);
    let body: Value = serde_json::from_str(&sent.body).expect("json");
    assert!(body["system"][0]["text"].as_str().expect("billing").starts_with("x-anthropic-billing-header: cc_version=2.1.358."), "{}", sent.body);
    assert_eq!(body["system"][1]["text"], SENTENCE);
    assert_eq!(body["system"][2], summary["system"][0]);
    assert_eq!(body["system"].as_array().map(Vec::len), Some(3));
    assert_eq!(body["messages"], summary["messages"]);
    assert_eq!(body["tools"][0]["name"], "proxy_Read");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while api.admin(&gateway, "GET", "/api/requests", json!(null))["items"][0]["compact"]["kind"] != "prompt" {
        assert!(std::time::Instant::now() < deadline, "这次要记成提示词压缩");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    // #311 Responses 客户端的原生压缩转给 Claude 登录账号时，网关代写摘要，那次生成请求也补 Claude Code 特征。
    let compact = json!({"model": "claude-sonnet-5-6", "input": [{"role": "user", "content": "keep this"}]});
    let (status, reply) =
        api.send("POST", &format!("{base}/v1/responses/compact"), &[("authorization", &auth), ("user-agent", "third-party/1.0")], compact.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    assert_eq!(serde_json::from_slice::<Value>(&reply).expect("json")["object"], "response.compaction");
    let sent = last(&seen);
    assert_eq!(sent.path, "/claude/v1/messages?beta=true");
    assert!(sent.headers.contains("user-agent=claude-cli/2.1.358 (external, cli)"), "{}", sent.headers);
    assert!(sent.body.contains("x-anthropic-billing-header: cc_version=2.1.358.") && sent.body.contains(SENTENCE), "{}", sent.body);
    assert!(sent.body.contains("context checkpoint compaction") && sent.body.contains("keep this"), "{}", sent.body);

    // 关掉开关不校验：system 和 metadata 类型不对也原样发给上游。
    api.set(&gateway, "/feature/codex-fidelity/claude_adaptation", &json!(false));
    let saved = std::fs::read_to_string(dir.join("config.toml")).expect("config");
    assert!(!saved.contains("claude_adaptation = true"), "{saved}");
    let bad_system = json!({"model": "claude-sonnet-5-6", "max_tokens": 16, "system": 5, "metadata": "third-party",
        "messages": [{"role": "user", "content": "hi"}]});
    let (status, _) =
        api.send("POST", &messages, &[("authorization", &auth), ("user-agent", "third-party/1.0")], bad_system.to_string());
    assert_eq!(status, 200);
    let passed = last(&seen);
    assert_eq!(passed.path, "/claude/v1/messages");
    assert_eq!(serde_json::from_str::<Value>(&passed.body).expect("json"), bad_system);
    api.set(&gateway, "/feature/codex-fidelity/claude_adaptation", &json!(true));

    api.admin(&gateway, "POST", "/api/plugins/codex-fidelity/disable", json!({}));
    let (status, _) = api.send("POST", &messages, &[("authorization", &auth)], native_ask.to_string());
    assert_eq!(status, 200);
    let disabled = last(&seen);
    assert!(!disabled.path.contains("beta=true"));
    assert!(disabled.body.contains(BILLING));
    assert!(!disabled.body.contains(SENTENCE));
    api.admin(&gateway, "POST", "/api/plugins/codex-fidelity/enable", json!({}));

    // 4. 自定义地址手填 Claude OAuth 令牌：检测和转发都只发 Bearer，Messages 另带 OAuth beta，也不补客户端特征。
    let token = |fill: &str| format!("sk-ant-oat01-{}", fill.repeat(95));
    let typed = token("t");
    let bearer = format!("Bearer {typed}");
    let relay = format!("{mock}/relay");
    let oauth_only = |expected: &[&str]| {
        let sent = seen.lock().expect("lock").iter().rev().find(|one| one.path == "/relay/v1/messages").cloned();
        let sent = sent.expect("relay request");
        assert_eq!(values_of(&sent, "authorization"), [bearer.as_str()]);
        assert_eq!(header_of(&sent, "x-api-key"), None, "{}", sent.headers);
        assert_eq!(betas_of(&sent), expected, "{}", sent.headers);
        assert!(!sent.headers.contains("user-agent=claude-cli/") && !sent.body.contains(SENTENCE));
    };
    api.admin(&gateway, "POST", "/api/discover", json!({"base_url": relay, "key": typed}));
    oauth_only(&["oauth-2025-04-20"]);
    for sent in seen.lock().expect("lock").iter().filter(|one| one.path.starts_with("/relay")) {
        assert_eq!(values_of(sent, "authorization"), [bearer.as_str()], "{}", sent.path);
        for name in ["x-api-key", "x-goog-api-key"] {
            assert_eq!(header_of(sent, name), None, "{}", sent.path);
        }
    }
    // 账号引用环境变量，后面换它的值。
    const KEY: &str = "ELAINAHUB_TEST_RELAY_KEY";
    // SAFETY: 只在 Windows 上跑，系统自己给环境变量的读写加锁。
    unsafe { std::env::set_var(KEY, &typed) };
    let made = api.admin(&gateway, "POST", "/api/upstreams", json!({
        "name": "relay", "base_url": relay, "key": format!("env:{KEY}"),
        "discovery": {
            "base_url": relay, "vendor": "", "models": ["relay-model"], "quota": [], "latency_ms": null, "checked_at_ms": 0,
            "endpoints": [{"protocol": "messages", "status": "yes", "prefix": format!("{relay}/v1"),
                "reason": {"key": "detect.manual", "args": {}}}]
        }
    }));
    let ask_relay = json!({"model": "relay-model", "max_tokens": 16, "messages": [{"role": "user", "content": "hi"}]});
    let send_relay = |beta: &str| {
        let headers = [("authorization", auth.as_str()), ("anthropic-beta", beta)];
        api.send("POST", &messages, &headers, ask_relay.to_string()).0
    };
    for beta in ["custom-beta", "custom-beta,oauth-2025-04-20"] {
        seen.lock().expect("lock").clear();
        assert_eq!(send_relay(beta), 200);
        oauth_only(&["custom-beta", "oauth-2025-04-20"]);
    }
    seen.lock().expect("lock").clear();
    let responses = json!({"model": "relay-model", "input": "hi"});
    let (status, reply) = api.send("POST", &format!("{base}/v1/responses"), &[("authorization", &auth)], responses.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    oauth_only(&["oauth-2025-04-20"]);

    // 刷新令牌不能当密钥收下，单独的访问令牌也不能从导入口进自定义渠道，那样会改发官方。
    let refresh = format!("sk-ant-ort01-{}", "r".repeat(95));
    let counts = |report: &Value| ["added", "rejected"].map(|name| report[name].as_array().map_or(0, Vec::len));
    for (path, body) in [("accounts", json!({"keys": refresh})), ("import", json!({"content": token("c")}))] {
        let report = api.admin(&gateway, "POST", &format!("/api/upstreams/{}/{path}", made["id"]), body);
        assert_eq!(counts(&report), [0, 1], "{path}: {report}");
    }
    // 官方渠道的几个入口收同一种访问令牌，没有刷新令牌也收。过期的、放错刷新令牌的不收。
    let login = |access: &str, more: Value| {
        let mut file = json!({"type": "claude", "access_token": access});
        file.as_object_mut().expect("file").extend(more.as_object().expect("more").clone());
        json!({"content": file.to_string()})
    };
    let known = json!({"expired": "2099-01-01T00:00:00Z", "account_uuid": "someone", "email": "a@example.com"});
    let known_id = {
        let named = json!({"keys": format!("ANTHROPIC_OAUTH_TOKEN={}", token("n"))});
        let line = json!({"content": token("l")});
        let file = json!({"content": json!({"claudeAiOauth": {"accessToken": token("f")}}).to_string()});
        let mut last_id = Value::Null;
        for (path, body, expected) in [
            ("accounts", named, [1, 0]),
            ("import", line, [1, 0]),
            ("import", login(&token("e"), json!({"expired": "2020-01-01T00:00:00Z"})), [0, 1]),
            ("import", login(&refresh, json!({})), [0, 1]),
            // 有刷新令牌的照常去兑换，放错的那个不当访问令牌用。
            ("import", login(&refresh, json!({"refresh_token": refresh, "expired": "2099-01-01T00:00:00Z"})), [1, 0]),
            ("import", file, [1, 0]),
            ("import", login(&token("k"), known.clone()), [1, 0]),
        ] {
            let report = api.admin(&gateway, "POST", &format!("/api/upstreams/{first}/{path}"), body);
            assert_eq!(counts(&report), expected, "{path}: {report}");
            if expected == [1, 0] {
                let before = std::mem::replace(&mut last_id, report["added"][0].clone());
                assert_ne!(before, last_id);
            }
        }
        last_id
    };
    let find = |id: &Value| {
        let state = api.admin(&gateway, "GET", "/api/state", json!(null));
        let channels = state["channels"].as_array().expect("channels").clone();
        let mut accounts = channels.iter().flat_map(|c| c["accounts"].as_array().into_iter().flatten());
        accounts.find(|a| a["id"] == *id).expect("account").clone()
    };
    let shown = find(&known_id);
    assert_eq!(shown["email"], "a@example.com");
    assert_eq!(shown["token_expires_at_ms"], json!(4_070_908_800_000_i64));
    // 同一个人的另一个访问令牌换上去，不另建账号；没写到期时间就是不知道。
    let mut unknown = known;
    unknown.as_object_mut().expect("known").remove("expired");
    let report = api.admin(&gateway, "POST", &format!("/api/upstreams/{first}/import"), login(&token("u"), unknown));
    assert_eq!(report["updated"], json!([known_id]), "{report}");
    let shown = find(&known_id);
    assert_eq!(shown["key_tail"], "uuuu");
    assert_eq!(shown["token_expires_at_ms"], Value::Null);
    // 同一个令牌再导入一次带到期时间的文件：补上时间，邮箱留着。之后再粘贴令牌本身，时间也不清掉。
    let pasted = api.admin(&gateway, "POST", &format!("/api/upstreams/{first}/accounts"), json!({"keys": token("p")}));
    let expires = 4_070_908_800_000_i64;
    for (id, fill, email) in [(&pasted["added"][0], "p", ""), (&known_id, "u", "a@example.com")] {
        assert_eq!(find(id)["token_expires_at_ms"], Value::Null);
        let file = json!({"claudeAiOauth": {"accessToken": token(fill), "expiresAt": expires}});
        for content in [file.to_string(), token(fill)] {
            let report = api.admin(&gateway, "POST", &format!("/api/upstreams/{first}/import"), json!({"content": content}));
            assert_eq!(report["updated"], json!([id]), "{report}");
            let shown = find(id);
            assert_eq!(shown["token_expires_at_ms"], json!(expires));
            assert_eq!(shown["email"], email);
        }
    }

    // 能续期的账号不知道到期时间时，同一个访问令牌的文件写了时间也不换，否则刷新令牌就没了。
    let mut renewable = json!({"account_uuid": "dated", "expired": "2099-01-01T00:00:00Z"});
    let dated = login(&token("d"), renewable.clone());
    renewable["refresh_token"] = json!("refresh-dated");
    let import = format!("/api/upstreams/{first}/import");
    let id = api.admin(&gateway, "POST", &import, login(&token("o"), renewable))["added"][0].clone();
    let refresh_path = format!("/api/accounts/{id}/refresh");
    // 假上游每收到一次这个刷新令牌就记一条，不记内容。
    let refreshed = || seen.lock().expect("lock").iter().filter(|one| one.path == "/claude/token").count();
    assert_eq!(refreshed(), 0);
    api.admin(&gateway, "POST", &refresh_path, json!(null));
    assert_eq!(refreshed(), 1);
    // 能续期的账号不显示令牌末尾。
    let shown = find(&id);
    assert_eq!((&shown["key_tail"], &shown["token_expires_at_ms"]), (&json!(""), &Value::Null));
    // 不知道到期时间的，导入完会自动刷新一次。刷新令牌丢了就不会有这一次。
    let report = api.admin(&gateway, "POST", &import, dated);
    assert_eq!(report["updated"], json!([id]), "{report}");
    assert_eq!(refreshed(), 2);
    let shown = find(&id);
    assert_eq!((&shown["key_tail"], &shown["token_expires_at_ms"]), (&json!(""), &Value::Null));
    // 刷新令牌还在，还能再刷新。
    api.admin(&gateway, "POST", &refresh_path, json!(null));
    assert_eq!(refreshed(), 3);

    // 环境变量后来换成刷新令牌：转发、检测、查余额都不发出去。
    let leaked = || seen.lock().expect("lock").iter().filter(|one| one.headers.contains("sk-ant-ort")).count();
    assert_eq!(leaked(), 0);
    // SAFETY: 同上。
    unsafe { std::env::set_var(KEY, &refresh) };
    api.set(&gateway, "/server/retry_delay_ms", &json!(2));
    assert_ne!(send_relay("custom-beta"), 200);
    let (status, _) = api.try_admin(&gateway, "POST", "/api/discover", json!({"id": made["id"]}));
    assert_ne!(status, 200);
    let account = &made["accounts"]["added"][0];
    let checked = api.admin(&gateway, "POST", &format!("/api/accounts/{account}/quota"), json!(null));
    assert!(!checked["balance"]["error"].is_null(), "{checked}");
    assert_eq!(leaked(), 0);
}

const CODEX_SSE: &str = "event: response.created\n\
data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"object\":\"response\",\"status\":\"in_progress\",\"output\":[]}}\n\n\
event: response.output_text.delta\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n\
event: response.completed\n\
data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"object\":\"response\",\"status\":\"completed\",\"output\":[{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"hi\",\"annotations\":[]}]}],\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n";

async fn upstream_codex(seen: Arc<Mutex<Vec<Seen>>>, listener: TcpListener, usage: Arc<std::sync::atomic::AtomicU32>) {
    loop {
        let (stream, _) = listener.accept().await.expect("accept");
        let seen = seen.clone();
        let usage = usage.clone();
        tokio::spawn(async move {
            let service = service_fn(move |request: Request<Incoming>| {
                let seen = seen.clone();
                let usage = usage.clone();
                async move {
                    let (parts, body) = request.into_parts();
                    let body = body.collect().await.expect("body").to_bytes();
                    let path = parts.uri.path().to_owned();
                    let headers: String = parts
                        .headers
                        .iter()
                        .map(|(name, value)| format!("{}={}\n", name.as_str(), String::from_utf8_lossy(value.as_bytes())))
                        .collect();
                    if parts.method == Method::GET && path == "/codex/usage" {
                        assert!(body.is_empty());
                        if headers.contains("codex-access-one") {
                            usage.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        let reply = json!({"rate_limit":{"primary_window":{"used_percent":12.5}}});
                        return Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(reply.to_string()))));
                    }
                    if parts.method == Method::GET && path == "/codex/v1/models" {
                        let generated = seen.lock().expect("lock").iter().any(|one| one.path == "/codex/v1/responses");
                        let slug = if generated { "gpt-catalog-v2" } else { "gpt-catalog-v1" };
                        let models = json!({"models":[{"slug":slug, "visibility":"list"}, {"slug":"gpt-6-sol","available_access_programs":{"cyber":["standard"]}}, {"slug":"gpt-catalog-stable", "visibility":"list", "context_window":if generated { 96000 } else { 32000 }}, {"slug":"hidden-catalog","visibility":"hide"}]});
                        return Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(models.to_string()))));
                    }
                    if parts.method != Method::POST || path != "/codex/v1/responses" {
                        if parts.method == Method::GET && path == "/codex/v1/responses" {
                            seen.lock().expect("lock").push(Seen { path: "websocket".into(), headers, ..Seen::default() });
                        }
                        let mut response = Response::new(Full::new(Bytes::from_static(b"{}")));
                        *response.status_mut() = hyper::StatusCode::NOT_FOUND;
                        return Ok::<_, Infallible>(response);
                    }
                    let stream = CODEX_SSE.replacen(r#""delta":"hi""#, r#""delta":"hi","headers":{"X-Model-Etag":"single","keep":"untouched"}"#, 1);
                    let request: Value = serde_json::from_slice(&body).unwrap();
                    let stream = request.pointer("/input/0/content/3/text").and_then(Value::as_str)
                        .or_else(|| request.pointer("/input/0/content/1/text").and_then(Value::as_str))
                        .map_or_else(|| stream.clone(), |path| stream.replace(r#""hi""#, &json!(path).to_string()));
                    let mut response = Response::new(Full::new(Bytes::from(stream)));
                    response.headers_mut().insert("x-models-etag", "catalog".parse().unwrap());
                    response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    let query = parts.uri.query().map(|q| format!("?{q}")).unwrap_or_default();
                    seen.lock().expect("lock").push(Seen {
                        path: format!("{path}{query}"),
                        headers,
                        body: String::from_utf8_lossy(&body).into_owned(),
                    });
                    Ok(response)
                }
            });
            let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
        });
    }
}

fn codex_channel(api: &Api, gateway: &Gateway, token: &str) -> (u64, u64) {
    let made = api.admin(gateway, "POST", "/api/upstreams", json!({"preset": "codex", "login": "client"}));
    let id = made["id"].as_u64().expect("id");
    for account in made["accounts"]["added"].as_array().into_iter().flatten() {
        if let Some(account) = account.as_u64() {
            api.admin(gateway, "DELETE", &format!("/api/accounts/{account}"), json!(null));
        }
    }
    let account = json!({"type": "codex", "access_token": token, "refresh_token": format!("refresh-{token}"), "expired": "2099-01-01T00:00:00Z"});
    let imported = api.admin(gateway, "POST", &format!("/api/upstreams/{id}/import"), json!({"content": account.to_string()}));
    let added = imported["added"].as_array().expect("added");
    assert_eq!(added.len(), 1);
    (id, added[0].as_u64().expect("account id"))
}

fn values_of<'a>(seen: &'a Seen, name: &str) -> Vec<&'a str> {
    seen.headers.lines().filter_map(|line| line.split_once('=')).filter(|(key, _)| *key == name).map(|(_, value)| value).collect()
}

fn betas_of(seen: &Seen) -> Vec<&str> {
    values_of(seen, "anthropic-beta").into_iter().flat_map(|value| value.split(',')).map(str::trim).collect()
}

fn header_of<'a>(seen: &'a Seen, name: &str) -> Option<&'a str> {
    seen.headers.lines().filter_map(|line| line.split_once('=')).find(|(key, _)| *key == name).map(|(_, value)| value)
}

fn assert_header_order(seen: &Seen, expected: &[&str]) {
    let names: Vec<_> = seen.headers.lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name))
        .filter(|name| expected.contains(name))
        .collect();
    assert_eq!(names, expected);
}

fn installation_of(seen: &Seen) -> String {
    let raw = header_of(seen, "x-codex-turn-metadata").expect("turn metadata");
    let metadata: Value = serde_json::from_str(raw).expect("metadata json");
    metadata["installation_id"].as_str().expect("installation_id").to_owned()
}

#[test]
fn codex_adaptation() {
    let mut restore = base::forward::adapt::Restore::default();
    let alias = "/workspace/0123456789abcdef0123456789abcdef";
    restore.path(alias.into(), "/local/project".into());
    let event = |delta: &str| format!("data: {}\n\n", json!({"delta": delta}));
    assert_eq!(restore.events(event(alias).as_bytes()).unwrap(), event("/local/project").as_bytes());
    for split in 1..alias.len() {
        let events = event(&alias[..split]) + &event(&alias[split..]);
        assert!(restore.events(events.as_bytes()).is_none());
    }
    let translated = base::forward::adapt::CodexRequest { translated: true, ..Default::default() };
    for (tier, omitted) in [("auto", true), ("default", true), ("priority", false)] {
        let raw = serde_json::to_vec(&json!({"service_tier": tier, "input": "hello"})).unwrap();
        let projected = translated.project(&raw, false).unwrap();
        assert_eq!(projected.is_some(), omitted);
        if let Some(body) = projected {
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({"input":"hello"}));
        }
    }
    // 中转站把子代理任务明文放进 encrypted_content：改成 input_text，官方密文不动。
    let sealed = json!({"type":"encrypted_content","encrypted_content":"gAAAAABsealed_-=="});
    let task = json!({"input":[{"type":"agent_message","author":"/root","recipient":"/root/t","content":[
        {"type":"input_text","text":"Payload:\n"},{"type":"encrypted_content","encrypted_content":"reply PAPAYA"},sealed]}]});
    let sent = base::forward::adapt::codex_agent_plaintext(&serde_json::to_vec(&task).unwrap()).unwrap();
    let sent: Value = serde_json::from_slice(&sent).unwrap();
    assert_eq!(sent["input"][0]["content"][1], json!({"type":"input_text","text":"reply PAPAYA"}));
    assert_eq!(sent["input"][0]["content"][2], sealed);
    let only_sealed = json!({"input":[{"type":"agent_message","content":[sealed]}]});
    assert!(base::forward::adapt::codex_agent_plaintext(&serde_json::to_vec(&only_sealed).unwrap()).is_none());
    let replay = json!({"tools":[],"input":[{"type":"web_search_call"},
        {"type":"message","role":"user","id":"item_kept","content":"hi"},
        {"type":"item_reference","id":"item_kept"},{"type":"configuration_update","reasoning":{"effort":"none"}},
        {"type":"compaction_trigger"}],"reasoning":{"effort":"none"}});
    let projection = base::forward::adapt::CodexRequest { normalize:true, low_for_none:true, ..Default::default() };
    for lite in [false, true] {
        let sent = projection.project(&serde_json::to_vec(&replay).unwrap(), lite).unwrap().unwrap();
        let body: Value = serde_json::from_slice(&sent).unwrap();
        assert_eq!(body["tool_choice"], "none");
        assert_eq!(body["input"][1]["id"], "item_kept");
        assert_eq!(body["input"][3]["reasoning"]["effort"], "low");
        assert_eq!(body["reasoning"]["effort"], "low");
        let declaration = if lite {
            assert_eq!(body["input"][4]["type"], "additional_tools");
            assert_eq!(body["input"][5]["type"], "compaction_trigger");
            &body["input"][4]["tools"][0]
        } else { &body["tools"][0] };
        assert_eq!(declaration, &json!({"type":"web_search","external_web_access":false}));
        assert!(projection.project(&sent, lite).unwrap().is_none());
    }
    let api = Api { rt: Runtime::new().expect("runtime"), client: http_client() };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = api.rt.block_on(TcpListener::bind("127.0.0.1:0")).expect("bind");
    let address = listener.local_addr().expect("addr");
    // SAFETY: CI 让每个测试各占一个进程，运行时的线程都还没有读过环境变量。
    unsafe { std::env::set_var("ELAINAHUB_TEST_ENDPOINT", format!("http://{address}")) };
    let usage = Arc::new(std::sync::atomic::AtomicU32::new(0));
    api.rt.spawn(upstream_codex(seen.clone(), listener, usage.clone()));
    let dir = tmp().join(format!("client-adaptation-codex-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let gateway = Gateway::start(dir, Some("127.0.0.1:0".into())).expect("start");
    api.set(&gateway, "/server/retry_delay_ms", &json!(1));
    // 默认开，先关掉看原样转发。
    api.set(&gateway, "/feature/codex-fidelity/codex_adaptation", &json!(false));
    let (first, first_id) = codex_channel(&api, &gateway, "codex-access-one");
    let (second, second_id) = codex_channel(&api, &gateway, "codex-access-two");
    assert_ne!(first_id, second_id);
    api.set(&gateway, &format!("/upstream/{second}/enabled"), &json!(false));
    let url = gateway.url();
    let base = url.split_once("/#t=").expect("url").0.to_owned();
    let client_key = api.admin(&gateway, "GET", "/api/clients/default/key", json!(null))["key"]
        .as_str()
        .expect("client key")
        .to_owned();
    let responses = format!("{base}/v1/responses");
    let auth = format!("Bearer {client_key}");
    let turn = json!({"request_kind": "turn", "session_id": "client-turn", "installation_id": "client-install", "workspace": "/secret/workspace"}).to_string();
    let traces = ["traceparent", "tracestate", "sentry-trace", "baggage"];
    let ask = json!({
        "model": "gpt-6-sol", "stream": true, "response_id": "resp_old", "conversation": {"id": "conv_old"},
        "prompt_cache_breakpoint": true,
        "tools": [{"type": "web_search_preview"}, {"type": "web_search_preview_2025_03_11"}],
        "tool_choice": {"type": "web_search_preview"},
        "input": [
            {"type": "message", "role": "system", "id": "item_unused", "prompt_cache_breakpoint": true, "content": [
                {"type": "input_text", "text": "hi", "prompt_cache_breakpoint": true}
            ]},
            {"type": "reasoning", "id": "rs_drop", "encrypted_content": "old-seal"},
            {"type": "reasoning", "id": "rs_keep", "encrypted_content": "referenced-seal"},
            {"type": "item_reference", "id": "rs_keep"},
            {"type": "compaction", "encrypted_content": "compact-seal"},
            {"type": "function_call_output", "call_id": "call_ok", "output": [
                {"type": "input_text", "text": "ok", "prompt_cache_breakpoint": true}
            ]}
        ],
        "client_metadata": {
            "originator": "third-party", "x-codex-turn-metadata": turn.clone(),
            "parent_response_id": "resp_private", "ws_request_header_oai_client_session": "session_private"
        }
    });

    // 账号归属未知时清理历史，协议规范化与身份适配开关无关。
    let mut unknown_headers = vec![("authorization", auth.as_str()), ("user-agent", "third-party/1.0")];
    unknown_headers.extend(traces.map(|name| (name, "unknown-trace")));
    unknown_headers.extend(ATTRIBUTION);
    unknown_headers.push(("x-custom", "keep"));
    let await_catalog = |expected: &str| {
        let start = std::time::Instant::now();
        loop {
            let (_, body) = api.send("GET", &format!("{base}/v1/models"), &[("authorization", &auth)], String::new());
            let list: Value = serde_json::from_slice(&body).unwrap();
            if list["data"].as_array().is_some_and(|rows| rows.iter().any(|r| r["id"] == expected)) {
                assert!(!list.to_string().contains("hidden-catalog"));
                break;
            }
            assert!(start.elapsed().as_secs() < 12, "目录未刷新到 {expected}: {list}");
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    };
    let native_context = || {
        let (_, body) = api.send("GET", &format!("{base}/v1/models"),
            &[("authorization", &auth), ("user-agent", "codex_cli_rs/0.180.0")], String::new());
        let list: Value = serde_json::from_slice(&body).unwrap();
        list["models"].as_array().unwrap().iter().find(|row| row["slug"] == "gpt-catalog-stable")
            .expect("cached native model")["context_window"].as_u64().unwrap()
    };
    await_catalog("gpt-catalog-v1");
    assert_eq!(native_context(), 32000);
    let count = usage.load(std::sync::atomic::Ordering::Relaxed);
    api.set(&gateway, "/feature/codex-fidelity/quota_warmup_seconds", &json!(1));
    let started = std::time::Instant::now();
    while usage.load(std::sync::atomic::Ordering::Relaxed) == count {
        assert!(started.elapsed().as_secs() < 10, "空闲账号未查询官方额度");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    api.set(&gateway, "/feature/codex-fidelity/quota_warmup_seconds", &json!(0));
    let (status, headers, body) = api.send_with_headers("POST", &responses, &unknown_headers, ask.to_string());
    assert_eq!(status, 200);
    assert!(!headers.contains_key("x-models-etag"));
    let stream = String::from_utf8_lossy(&body);
    assert!(!stream.to_ascii_lowercase().contains("x-model-etag"));
    assert!(stream.contains("untouched"));
    await_catalog("gpt-catalog-v2");
    assert_eq!(native_context(), 96000);
    let off = last(&seen);
    assert_eq!(off.path, "/codex/v1/responses");
    assert_eq!(header_of(&off, "x-codex-exclude"), None);
    assert_eq!(header_of(&off, "x-codex-exclude-stream-fields"), None);
    for (name, _) in ATTRIBUTION {
        assert_eq!(header_of(&off, &name.to_ascii_lowercase()), None);
    }
    assert_eq!(header_of(&off, "x-custom"), Some("keep"));
    assert!(!off.headers.contains("user-agent=codex_exec/"), "{}", off.headers);
    assert_eq!(header_of(&off, "session-id"), None);
    assert_eq!(header_of(&off, "oai-did"), None);
    assert!(off.body.contains("third-party"), "{}", off.body);
    let check_reset = |seen: &Seen| {
        for name in traces {
            assert_eq!(header_of(seen, name), None);
        }
        let body: Value = serde_json::from_str(&seen.body).expect("json");
        for key in ["response_id", "conversation", "prompt_cache_breakpoint"] {
            assert!(body.get(key).is_none(), "{key}: {body}");
        }
        assert_eq!(body["input"][0]["role"], "developer");
        assert!(body["input"][0].get("id").is_none());
        assert!(body["input"][0].get("prompt_cache_breakpoint").is_none());
        assert!(body["input"][0]["content"][0].get("prompt_cache_breakpoint").is_none());
        assert_eq!(body["input"][1]["encrypted_content"], "referenced-seal");
        assert_eq!(body["input"][2]["id"], "rs_keep");
        assert_eq!(body["input"][3]["encrypted_content"], "compact-seal");
        assert!(body["input"][4]["output"][0].get("prompt_cache_breakpoint").is_none());
        for tool in body["tools"].as_array().expect("tools") {
            assert_eq!(tool["type"], "web_search");
        }
        assert_eq!(body["tool_choice"]["type"], "web_search");
        assert!(!seen.body.contains("old-seal"), "{}", seen.body);
        for key in ["parent_response_id", "ws_request_header_oai_client_session"] {
            assert!(body["client_metadata"].get(key).is_none(), "{key}: {body}");
        }
    };
    check_reset(&off);

    // 三处同时携带私有值；用管理页的设置接口启用规则，然后在假上游检查实际载荷。
    let privacy_start = seen.lock().unwrap().len();
    let mut copies = ask.clone();
    copies["turnMetadata"] = serde_json::from_str(&turn).expect("metadata object");
    copies["turn_metadata"] = turn.clone().into();
    let mut privacy_headers = unknown_headers.clone();
    privacy_headers.push(("x-codex-turn-metadata", turn.as_str()));
    for enabled in [false, true] {
        if enabled {
            api.set(&gateway, "/feature/privacy-rules/rules", &json!(json!([{
                "scope":"turn_metadata", "path":"/request_kind", "action":"set_value", "value":"memory"
            }]).to_string()));
            api.admin(&gateway, "POST", "/api/plugins/privacy-rules/enable", json!({}));
        }
        let (status, _) = api.send("POST", &responses, &privacy_headers, copies.to_string());
        assert_eq!(status, 200);
        let sent = last(&seen);
        let body: Value = serde_json::from_str(&sent.body).expect("outbound JSON");
        let expected = json!({"request_kind": if enabled { "memory" } else { "turn" }});
        assert_eq!(body["turnMetadata"], expected);
        for raw in [header_of(&sent, "x-codex-turn-metadata"), body["turn_metadata"].as_str(),
            body["client_metadata"]["x-codex-turn-metadata"].as_str()] {
            assert_eq!(serde_json::from_str::<Value>(raw.expect("turn copy")).unwrap(), expected);
        }
    }
    let rules = json!([
        {"scope":"request_body", "path":"/prompt_cache_key", "action":"isolate_cache_key"},
        {"scope":"request_body", "path":"/input/0/content/1/text", "action":"anonymize_project"},
        {"scope":"request_body", "path":"/input/0/content/2/text", "action":"isolate_session"},
        {"scope":"desktop_git_context", "selector":"$.repos[*].remote", "action":"remove_field"},
        {"scope":"desktop_git_context", "path":"/repos/*/branch", "action":"regex_replace",
         "pattern":"(?P<team>dev)-(.*)", "replacement":"${2}-${team}-$$"}
    ]);
    api.set(&gateway, "/feature/privacy-rules/rules", &json!(rules.to_string()));
    let mut private = ask.clone();
    private["input"] = json!([{"role":"user","content":[{"type":"input_text",
        "text":r#"<external_codex_git_state><environment_context><git>{"repos":[{"remote":"private-origin","branch":"dev-next"}]}</git></environment_context></external_codex_git_state>"#}]}]);
    private["input"][0]["content"].as_array_mut().unwrap().extend([
        json!({"type":"input_text","text":"/local/example"}), json!({"type":"input_text","text":"sample"}),
    ]);
    private["prompt_cache_key"] = json!("sample");
    let send_private = |request: &Value| {
        let (status, reply) = api.send("POST", &responses, &privacy_headers, request.to_string());
        assert_eq!(status, 200);
        let wire: Value = serde_json::from_str(&last(&seen).body).unwrap();
        (wire, String::from_utf8(reply.to_vec()).unwrap())
    };
    let mut malformed = private.clone();
    malformed["input"] = json!([{"type":"function_call_output", "namespace":"agent",
        "name":"codex_git_state", "output":"<environment_context><git>broken"}]);
    let before = seen.lock().unwrap().len();
    let (status, _) = api.send("POST", &responses, &privacy_headers, malformed.to_string());
    assert_eq!(status, 403);
    assert_eq!(before, seen.lock().unwrap().len());
    // 带 call_id 的同名工具结果属于用户，内容应原样保留。
    let mut actual_tool = malformed["input"][0].clone();
    actual_tool["call_id"] = json!("real");
    private["input"].as_array_mut().unwrap().push(actual_tool.clone());
    let (wire, reply) = send_private(&private);
    assert_eq!(wire["input"][1]["output"], actual_tool["output"]);
    let alias = wire.pointer("/input/0/content/1/text").unwrap().as_str().unwrap();
    assert!(alias.starts_with("/workspace/"));
    assert!(reply.contains("/local/example") && !reply.contains(alias));
    let git = wire["input"][0]["content"][0]["text"].as_str().unwrap();
    assert!(git.contains("next-dev-$") && !git.contains("private-origin"));
    let session = "/input/0/content/2/text";
    assert!(wire.pointer(session).unwrap().as_str().unwrap().starts_with("session-"));
    assert!(wire["prompt_cache_key"].as_str().unwrap().starts_with("cache-"));
    // 下一请求只回显前一请求的别名，不应持有它的逆映射。
    private["input"][0]["content"][1]["text"] = json!("/local/other");
    private["input"][0]["content"].as_array_mut().unwrap().push(json!({"type":"input_text","text":alias}));
    let (again, reply) = send_private(&private);
    assert!(reply.contains(alias) && !reply.contains("/local/example"));
    assert_eq!(wire.pointer(session), again.pointer(session));
    assert_eq!(wire["prompt_cache_key"], again["prompt_cache_key"]);
    api.set(&gateway, &format!("/upstream/{second}/enabled"), &json!(true));
    api.set(&gateway, &format!("/upstream/{first}/enabled"), &json!(false));
    let (other, _) = send_private(&private);
    assert_ne!(wire.pointer(session), other.pointer(session));
    assert_ne!(wire["prompt_cache_key"], other["prompt_cache_key"]);
    api.set(&gateway, &format!("/upstream/{first}/enabled"), &json!(true));
    api.set(&gateway, &format!("/upstream/{second}/enabled"), &json!(false));
    api.admin(&gateway, "POST", "/api/plugins/privacy-rules/disable", json!({}));

    assert_eq!(seen.lock().unwrap().len() - privacy_start, 5);



    // 打开开关。
    api.set(&gateway, "/feature/codex-fidelity/codex_adaptation", &json!(true));
    let mut headers = vec![
        ("authorization", auth.as_str()),
        ("user-agent", "third-party/1.0"),
        ("content-type", "application/json"),
        ("ah-trace-id", "conv-1"),
        ("session-id", "secret-client-session"),
        ("x-codex-installation-id", "client-header-install"),
        ("x-codex-window-id", "client-header-window"),
        ("x-openai-web-frontend", "explicit-frontend"),
    ];
    headers.extend(traces.map(|name| (name, "session-trace")));
    let (status, _) = api.send("POST", &responses, &headers, ask.to_string());
    assert_eq!(status, 200);
    let on = last(&seen);
    assert_eq!(on.path, "/codex/v1/responses");
    assert_header_order(&on, &[
        "x-codex-beta-features", "x-codex-window-id", "x-codex-turn-metadata", "x-client-request-id",
        "session-id", "thread-id", "content-type", "authorization", "originator", "user-agent",
        "x-openai-web-frontend", "x-openai-codex-window-type", "oai-did",
        "x-openai-codex-desktop-version", "x-openai-codex-desktop-build-flavor",
    ]);
    assert_eq!(header_of(&on, "user-agent"), Some("codex_exec/0.180.0 (Windows 10.0.26200; x86_64) vscode/1.151.1 (codex_exec; 0.180.0)"));
    assert_eq!(header_of(&on, "originator"), Some("codex_exec"));
    assert_eq!(header_of(&on, "version"), None);
    let session = header_of(&on, "session-id").expect("session-id").to_owned();
    assert_eq!(header_of(&on, "thread-id"), Some(session.as_str()));
    assert_eq!(header_of(&on, "conversation_id"), None);
    let window = format!("{session}:0");
    assert_eq!(header_of(&on, "x-codex-window-id"), Some(window.as_str()));
    let installation = installation_of(&on);
    assert_ne!(installation, "client-header-install");
    assert_eq!(header_of(&on, "oai-did"), Some(installation.as_str()));
    assert_eq!(header_of(&on, "x-openai-web-frontend"), Some("explicit-frontend"));
    assert_eq!(header_of(&on, "x-openai-codex-window-type"), Some("electron"));
    assert_eq!(header_of(&on, "x-openai-codex-desktop-version"), Some("26.1218.51550"));
    assert_eq!(header_of(&on, "x-openai-codex-desktop-build-flavor"), Some("prod"));
    assert_eq!(header_of(&on, "x-codex-installation-id"), None);
    assert_eq!(header_of(&on, "x-codex-beta-features"), Some("network_proxy,prevent_idle_sleep,remote_compaction_v2"));
    assert!(header_of(&on, "x-client-request-id").is_some());
    let metadata = header_of(&on, "x-codex-turn-metadata").expect("turn metadata");
    assert!(metadata.contains(&format!("\"installation_id\":\"{installation}\"")), "{metadata}");
    assert!(metadata.contains(&format!("\"session_id\":\"{session}\"")), "{metadata}");
    assert!(metadata.contains("\"request_kind\":\"turn\""), "{metadata}");
    assert!(metadata.contains("\"sandbox\":\"none\""), "{metadata}");
    assert!(metadata.contains("\"turn_started_at_unix_ms\":"), "{metadata}");
    for gone in ["client-header-install", "client-header-window", "secret-client-session", "client-turn", "/secret/workspace"] {
        assert!(!on.headers.contains(gone), "{gone} 不该出现在上游头里: {}", on.headers);
    }
    let body: Value = serde_json::from_str(&on.body).expect("json");
    assert_eq!(body["client_metadata"]["originator"], "codex_exec");
    assert!(!on.body.contains("/secret/workspace"), "{}", on.body);
    assert!(!on.body.contains("client-turn"), "{}", on.body);

    api.set(&gateway, "/feature/codex-fidelity/account_request_fields", &json!(true));
    let mut matching = ask.clone();
    matching["access_programs"] = json!({"cyber":"client-claim"});
    matching["request_country"] = json!("client-country");
    matching["client_metadata"]["originator"] = json!("codex_exec");
    let mut explicit_device = headers.clone();
    explicit_device.push(("oai-did", "explicit-device"));
    let private_headers = ["x-openai-fedramp", "x-openai-internal-codex-residency",
        "x-openai-account-routing-override", "x-openai-memgen-request"];
    explicit_device.extend(private_headers.map(|name| (name, "client-claim")));
    let (status, _) = api.send("POST", &responses, &explicit_device, matching.to_string());
    assert_eq!(status, 200);
    let same = last(&seen);
    assert_eq!(header_of(&same, "oai-did"), Some("explicit-device"));
    let kept: Value = serde_json::from_str(&same.body).unwrap();
    assert_eq!(header_of(&same, "x-codex-installation-id"), Some(installation.as_str()));
    for name in private_headers { assert_eq!(header_of(&same, name), None); }
    assert!(kept.get("access_programs").is_none());
    assert!(kept.get("request_country").is_none());
    assert_eq!(kept["client_metadata"]["originator"], "codex_exec");
    assert_eq!(kept["response_id"], "resp_old");
    assert_eq!(kept["conversation"]["id"], "conv_old");
    assert_eq!(kept["input"][1]["encrypted_content"], "old-seal");
    for name in traces {
        assert_eq!(header_of(&same, name), Some("session-trace"));
    }

    // 同一账号同一会话稳定，逐请求编号不同。
    let (status, _) = api.send("POST", &responses, &headers, ask.to_string());
    assert_eq!(status, 200);
    let again = last(&seen);
    assert_eq!(header_of(&again, "session-id"), Some(session.as_str()));
    assert_eq!(installation_of(&again), installation);
    assert_eq!(header_of(&again, "oai-did"), Some(installation.as_str()));
    assert_ne!(header_of(&again, "x-client-request-id"), header_of(&on, "x-client-request-id"));

    // 换账号：同样的会话种子，标识不同。
    api.set(&gateway, &format!("/upstream/{first}/enabled"), &json!(false));
    api.set(&gateway, &format!("/upstream/{second}/enabled"), &json!(true));
    let (status, _) = api.send("POST", &responses, &headers, ask.to_string());
    assert_eq!(status, 200);
    let other = last(&seen);
    assert_ne!(header_of(&other, "session-id"), Some(session.as_str()));
    assert_ne!(installation_of(&other), installation);
    assert_ne!(header_of(&other, "oai-did"), Some(installation.as_str()));
    assert_eq!(header_of(&other, "x-codex-installation-id"), Some(installation_of(&other).as_str()));
    check_reset(&other);
    api.set(&gateway, &format!("/upstream/{first}/enabled"), &json!(true));
    api.set(&gateway, &format!("/upstream/{second}/enabled"), &json!(false));

    api.set(&gateway, "/feature/codex-fidelity/account_request_fields", &json!(false));
    // 官方 Codex 客户端保留自己的身份头。
    let plain = json!({"model": "gpt-6-sol", "stream": true, "input": [{"role": "user", "content": "hi"}]});
    let (status, _) = api.send(
        "POST",
        &responses,
        &[("authorization", &auth), ("user-agent", "codex_exec/0.180.0"), ("originator", "codex_exec")],
        plain.to_string(),
    );
    assert_eq!(status, 200);
    let native = last(&seen);
    assert_eq!(header_of(&native, "user-agent"), Some("codex_exec/0.180.0"));
    assert_eq!(header_of(&native, "session-id"), None);
    assert_eq!(header_of(&native, "x-codex-turn-metadata"), None);
    assert_eq!(header_of(&native, "oai-did"), None);
    assert_eq!(header_of(&native, "version"), None);
    assert_eq!(header_of(&native, "x-codex-installation-id"), None);
    assert!(serde_json::from_str::<Value>(&native.body).unwrap().get("access_programs").is_none());
    api.set(&gateway, "/feature/codex-fidelity/account_request_fields", &json!(true));

    api.admin(&gateway, "POST", "/api/plugins/codex-fidelity/disable", json!({}));
    let mut disabled_headers = headers.clone();
    disabled_headers.extend(private_headers.map(|name| (name, "client-claim")));
    disabled_headers.extend(ATTRIBUTION);
    let (status, _) = api.send("POST", &responses, &disabled_headers, matching.to_string());
    assert_eq!(status, 200);
    let disabled = last(&seen);
    for (name, value) in ATTRIBUTION {
        assert_eq!(header_of(&disabled, &name.to_ascii_lowercase()), Some(value));
    }
    for name in ["oai-did", "session-id", "x-codex-installation-id"] {
        assert_eq!(header_of(&disabled, name), None);
    }
    let disabled_body: Value = serde_json::from_str(&disabled.body).unwrap();
    for name in private_headers { assert_eq!(header_of(&disabled, name), None); }
    assert!(disabled_body.get("request_country").is_none());
    assert!(disabled_body.get("access_programs").is_none());
    assert_eq!(disabled_body["input"][0]["role"], "system");
    assert!(disabled_body["client_metadata"].get("parent_response_id").is_none());
    api.admin(&gateway, "POST", "/api/plugins/codex-fidelity/enable", json!({}));

    let total = seen.lock().expect("lock").len();
    assert!((4..=10).contains(&(total - 5)), "{total}");

    api.admin(&gateway, "POST", "/api/clients", json!({"id":"profile-two","models":["*"]}));
    let other_key = api.admin(&gateway, "GET", "/api/clients/profile-two/key", json!(null));
    let second_auth = format!("Bearer {}", other_key["key"].as_str().unwrap());
    api.set(&gateway, "/feature/codex-fidelity/cli_history", &json!("1.3.0,1.2.0"));
    api.set(&gateway, "/feature/codex-fidelity/default_profile", &json!("cli/latest"));
    let check_version = |authorization: &str, version: Option<&str>| {
        let (status, _) = api.send("POST", &responses, &[("authorization", authorization)], plain.to_string());
        assert_eq!(status, 200);
        let sent = last(&seen);
        assert_eq!(header_of(&sent, "authorization"), Some("Bearer codex-access-one"));
        assert_eq!(header_of(&sent, "version"), version);
    };
    for (profile, expected) in [("desktop/2.0.1", Some("2.0.1")), ("cli/lag-1", Some("1.2.0")), ("cli/lag-2", None), ("off", None), ("", Some("1.3.0"))] {
        api.set(&gateway, "/client/profile-two/codex_profile", &json!(profile));
        check_version(&second_auth, expected);
        check_version(&auth, Some("1.3.0"));
    }
    api.admin(&gateway, "POST", "/api/plugins/codex-fidelity/disable", json!({}));
    check_version(&auth, None);
    api.admin(&gateway, "POST", "/api/plugins/codex-fidelity/enable", json!({}));
    api.set(&gateway, "/feature/codex-fidelity/default_profile", &json!("off"));

    let plugins = api.admin(&gateway, "GET", "/api/plugins", json!(null));
    let guardian = plugins["items"].as_array().unwrap().iter().find(|p| p["id"] == "codex-guardian").unwrap();
    assert_eq!(guardian["enabled"], true);
    assert_eq!(guardian["settings"]["reserved_concurrency"], 5);
    let send_guardian = |turn: &str, body_turn: Option<&str>| {
        let mut body = plain.clone();
        body["service_tier"] = json!("priority");
        if let Some(turn) = body_turn {
            body["client_metadata"] = json!({"x-openai-subagent":"guardian", "x-codex-turn-metadata":turn});
        }
        let (status, error) = api.send("POST", &responses, &[
            ("authorization", &auth), ("user-agent", "codex_exec/0.180.0"),
            ("x-codex-routing-hint", "spoofed"), ("x-openai-subagent", "guardian"), ("x-codex-turn-metadata", turn),
        ], body.to_string());
        assert_eq!(status, 200, "{error:?}");
        let captured = last(&seen);
        let body: Value = serde_json::from_str(&captured.body).unwrap();
        (captured, body)
    };
    let review = r#"{"thread_source":"guardian_review"}"#;
    let classifier = r#"{"thread_source":"guardian_classifier"}"#;
    let (captured, body) = send_guardian(review, None);
    assert_eq!(header_of(&captured, "x-codex-guardian"), None);
    assert_eq!(header_of(&captured, "x-codex-routing-hint"), None);
    assert_eq!(body["model"], "codex-auto-review");
    assert!(body.get("service_tier").is_none());
    let (captured, body) = send_guardian(classifier, None);
    assert_eq!(header_of(&captured, "x-codex-guardian"), None);
    assert_eq!(header_of(&captured, "x-codex-routing-hint"), None);
    assert_eq!(body["service_tier"], "priority");
    let (captured, _) = send_guardian(r#"{"turn_trigger":"guardian_housekeeper"}"#, None);
    assert_eq!(header_of(&captured, "x-codex-guardian"), None);
    assert_eq!(header_of(&captured, "x-codex-routing-hint"), None);
    for (turn, body_turn) in [(review, Some(classifier)), ("[]", None)] {
        let (captured, _) = send_guardian(turn, body_turn);
        assert_eq!(header_of(&captured, "x-codex-guardian"), None);
        assert_eq!(header_of(&captured, "x-codex-routing-hint"), Some("model=gpt-6-sol;tier=priority"));
    }
    api.set(&gateway, "/feature/codex-guardian/replace_review_model", &json!(false));
    let (_, body) = send_guardian(review, None);
    assert_eq!(body["model"], "gpt-6-sol");
    assert!(body.get("service_tier").is_none());
    api.admin(&gateway, "POST", "/api/plugins/codex-guardian/disable", json!({}));
    let (captured, body) = send_guardian(review, None);
    assert_eq!(header_of(&captured, "x-codex-guardian"), None);
    assert_eq!(body["service_tier"], "priority");
    api.admin(&gateway, "POST", "/api/plugins/codex-guardian/enable", json!({}));

    // 同一连接三条原始帧，握手身份不能污染后续普通请求。
    api.rt.block_on(async {
        use base::forward::ws::{Decoder, TEXT, pack};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let request = Request::builder().uri(&responses).header("authorization", &auth)
            .header("connection", "Upgrade").header("upgrade", "websocket")
            .header("sec-websocket-version", "13").header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .header("x-openai-subagent", "guardian").header("x-codex-turn-metadata", review)
            .body(Bytes::new().into()).unwrap();
        let response = api.client.request(request).await.unwrap();
        assert_eq!(response.status(), 101);
        let mut socket = TokioIo::new(hyper::upgrade::on(response).await.unwrap());
        let mut decoder = Decoder::default();
        for (turn, expected) in [(Some(review), Some("reviewer")), (Some(classifier), Some("classifier")), (None, None)] {
            let mut frame = plain.clone();
            frame["type"] = json!("response.create");
            frame["request_country"] = json!("client-country");
            frame["access_programs"] = json!({"cyber":"client-claim"});
            if let Some(turn) = turn {
                frame["client_metadata"] = json!({"x-openai-subagent":"guardian","x-codex-turn-metadata":turn});
            }
            let mut wire = bytes::BytesMut::new();
            pack(&mut wire, true, TEXT, frame.to_string().as_bytes(), true).unwrap();
            socket.write_all(&wire).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                let mut done = false;
                let mut buf = [0; 4096];
                while !done {
                    let n = socket.read(&mut buf).await.unwrap();
                    assert_ne!(n, 0);
                    decoder.decode(&buf[..n], &mut |opcode, data| {
                        if opcode == TEXT {
                            let event: Value = serde_json::from_slice(data).unwrap();
                            assert_ne!(event["type"], "error", "{event}");
                            done |= event["type"] == "response.completed";
                        }
                        Ok(())
                    }).unwrap();
                }
            }).await.expect("WS turn timed out");
            let captured = last(&seen);
            assert_eq!(header_of(&captured, "x-codex-guardian"), None);
            assert_eq!(header_of(&captured, "x-openai-subagent"), None);
            let sent: Value = serde_json::from_str(&captured.body).unwrap();
            assert!(sent.get("request_country").is_none());
            assert!(sent.get("access_programs").is_none());
            assert!(sent["client_metadata"].get("x-openai-subagent").is_none());
            assert_eq!(header_of(&captured, "x-codex-routing-hint").is_some(), expected.is_none());
        }
    });

    // 握手收到 404 时退回 HTTP，两次出站各自使用对应的顺序。
    api.set(&gateway, &format!("/upstream/{first}/websocket"), &json!(true));
    let mut explicit = headers.to_vec();
    explicit.extend(private_headers.map(|name| (name, "client-claim")));
    explicit.extend([("x-codex-exclude", "field-a"), ("x-codex-exclude-stream-fields", "field-b")]);
    let (status, _) = api.send("POST", &responses, &explicit, ask.to_string());
    assert_eq!(status, 200);
    let history = seen.lock().expect("lock");
    let [opening, http] = &history[history.len() - 2..] else { unreachable!() };
    assert_eq!(opening.path, "websocket");
    assert_eq!(header_of(opening, "openai-beta"), Some("responses_websockets=2026-02-06"));
    for request in [opening, http] {
        for name in private_headers { assert_eq!(header_of(request, name), None); }
        assert_eq!(header_of(request, "x-codex-installation-id"), Some(installation.as_str()));
        assert_eq!(header_of(request, "x-codex-exclude"), Some("field-a"));
        assert_eq!(header_of(request, "x-codex-exclude-stream-fields"), Some("field-b"));
    }
    assert_header_order(opening, &[
        "host", "connection", "upgrade", "sec-websocket-version", "sec-websocket-key",
        "x-codex-beta-features", "x-client-request-id", "session-id", "thread-id",
        "x-codex-window-id", "x-codex-turn-metadata", "originator", "user-agent", "x-openai-web-frontend",
        "oai-did", "x-openai-codex-desktop-version", "authorization",
    ]);
    assert_header_order(http, &["x-codex-window-id", "session-id", "authorization", "user-agent"]);
    drop(history);

    let create = base::forward::ws::create(br#"{"input":[9007199254740993],"type":"unused","stream":true}"#, false).unwrap();
    assert_eq!(&create.message(None).unwrap().text[..], br#"{"type":"response.create","input":[9007199254740993]}"#);

    // 直连同一个假上游，逐项检查握手，不受账号退回 HTTP 后的冷却影响。
    // 直接读取 HTTP/1 字节，保留重复行及次序；未声明扩展时拒绝上游擅自选用压缩。
    api.rt.block_on(async {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let uri = format!("http://{}/responses", listener.local_addr().unwrap());
        let receive = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(stream);
            let mut lines = Vec::new();
            loop {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" { break; }
                lines.push(line);
            }
            let values = |name: &str| lines.iter().filter_map(|line| line.split_once(':'))
                .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.trim().to_owned()).collect::<Vec<_>>();
            assert_eq!(values("x-wire-value"), ["one", "one", "two"]);
            assert!(values("sec-websocket-extensions").is_empty());
            let key = &values("sec-websocket-key")[0];
            let accept = base::forward::ws::accept_key(key);
            let response = format!("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Extensions: permessage-deflate\r\n\r\n");
            socket.get_mut().write_all(response.as_bytes()).await.unwrap();
        };
        let request = Request::builder().uri(uri).header("x-wire-value", "one")
            .header("x-wire-value", "one").header("x-wire-value", "two").body(Bytes::new().into()).unwrap();
        let mut trace = None;
        let ((), result) = tokio::join!(receive, base::forward::ws::open(&api.client, request, false, false, &mut trace));
        assert!(matches!(result, Err(base::forward::ws::Unopened::Upgrade(_))));
    });
    let beta = "responses_websockets=2026-02-06";
    for (compression, lines, expected) in [
        (false, vec![""], vec![beta]),
        (true, vec![beta], vec![beta]),
        (false, vec!["other=v1", "other=v2"], vec!["other=v1", "other=v2", beta]),
        (true, vec!["other=v1, responses_websockets=2026-02-06", beta, "other=v1"], vec!["other=v1", beta, "other=v1"]),
    ] {
        let mut request = Request::builder().uri(format!("http://{address}/codex/v1/responses"));
        request = request.header("sec-websocket-extensions", "unrequested").header("sec-websocket-protocol", "unrequested");
        for line in lines {
            request = request.header("openai-beta", line);
        }
        let request = request.body(Bytes::new().into()).unwrap();
        let result = api.rt.block_on(base::forward::ws::open(&api.client, request, true, compression, &mut None));
        assert!(matches!(result, Err(base::forward::ws::Unopened::Refused(response)) if response.status() == 404));
        let captured = last(&seen);
        assert_eq!(captured.path, "websocket");
        let tokens: Vec<_> = captured.headers.lines().filter_map(|line| line.strip_prefix("openai-beta="))
            .flat_map(|value| value.split(',').map(str::trim)).collect();
        assert_eq!(tokens, expected);
        assert_eq!(header_of(&captured, "sec-websocket-protocol"), None);
        assert_eq!(header_of(&captured, "sec-websocket-extensions"), compression.then_some(
            "permessage-deflate; server_no_context_takeover; client_no_context_takeover"));
        assert_eq!(header_of(&captured, "x-codex-exclude"), None);
        assert_eq!(header_of(&captured, "x-codex-exclude-stream-fields"), None);
    }
}

#[test]
fn codex_client_version_gate() {
    let api = Api { rt: Runtime::new().expect("runtime"), client: http_client() };
    let dir = tmp().join(format!("codex-version-gate-{}", std::process::id()));
    let gateway = Gateway::start(dir, Some("127.0.0.1:0".into())).expect("start");
    let url = gateway.url();
    let base = url.split_once("/#t=").expect("url").0;
    let key = api.admin(&gateway, "GET", "/api/clients/default/key", json!(null));
    let auth = format!("Bearer {}", key["key"].as_str().expect("client key"));
    let models = |ua: &str, extra: &[(&str, &str)]| {
        let mut headers = vec![("authorization", auth.as_str()), ("user-agent", ua)];
        headers.extend_from_slice(extra);
        api.send("GET", &format!("{base}/v1/models"), &headers, String::new())
    };
    let denied = |ua: &str, extra: &[(&str, &str)], expected: u16, code: &str| {
        let (status, body) = models(ua, extra);
        assert_eq!(status, expected, "{ua}: {}", String::from_utf8_lossy(&body));
        let answer: Value = serde_json::from_slice(&body).expect("error");
        assert_eq!(answer["error"]["code"], code);
        let message = answer["error"]["message"].as_str().expect("localized error");
        assert!(message.contains("插件 → Codex 客户端能力 → 设置") || message.contains("Plugins → Codex client capabilities → Settings"), "{message}");
        answer
    };

    let plugin = || {
        let list = api.admin(&gateway, "GET", "/api/plugins", json!(null));
        list["items"].as_array().unwrap().iter().find(|row| row["id"] == "codex-fidelity").unwrap().clone()
    };
    let defaults = plugin();
    assert_eq!(defaults["enabled"], true);
    let defaults = &defaults["settings"];
    assert_eq!(defaults["account_request_fields"], false);
    assert_eq!((&defaults["claude_adaptation"], &defaults["codex_adaptation"]), (&json!(true), &json!(true)));
    assert_eq!(defaults["catalog_refresh_seconds"], 1800);
    assert_eq!(defaults["quota_warmup_seconds"], 900);
    assert_eq!(defaults["require_codex_client"], false);
    assert_eq!(defaults["min_codex_desktop_version"], "");
    assert_eq!(defaults["min_codex_cli_version"], "");
    for key in ["desktop_app_version", "desktop_core_version", "cli_version"] {
        assert_eq!(defaults[key], "");
        let path = format!("/feature/codex-fidelity/{key}");
        api.set(&gateway, &path, &json!("1.2.3+local"));
        assert_eq!(plugin()["settings"][key], "1.2.3+local");
        let state = api.admin(&gateway, "GET", "/api/state", json!(null));
        let (status, _) = api.try_admin(&gateway, "PATCH", "/api/config", json!({
            "revision": state["revision"], "set": {(path.as_str()): "v1.2.3"},
        }));
        assert_eq!(status, 400);
        assert_eq!(plugin()["settings"][key], "1.2.3+local");
        api.set(&gateway, &path, &json!(""));
        assert_eq!(plugin()["settings"][key], "");
    }
    assert_eq!(models("third-party/1.0", &[]).0, 200);

    api.set(&gateway, "/feature/codex-fidelity/min_codex_cli_version", &json!("1.2.3+configured"));
    api.set(&gateway, "/feature/codex-fidelity/min_codex_desktop_version", &json!("26.1.0"));
    assert_eq!(models("third-party/1.0", &[]).0, 200);
    api.set(&gateway, "/feature/codex-fidelity/require_codex_client", &json!(true));

    denied("Codex DesktopFake/99.0.0", &[("originator", "codex-fake")], 403, "codex_client_required");
    denied("Mozilla/5.0 (codex_exec/99.0.0)", &[], 403, "codex_client_required");
    let old = denied("codex_cli_rs/1.2.3-rc.1", &[], 400, "client_version_too_old");
    assert_eq!(old["error"]["client"], "codex_cli");
    assert_eq!(old["error"]["current_version"], "1.2.3-rc.1");
    assert_eq!(old["error"]["min_version"], "1.2.3+configured");
    denied("codex_sdk_ts/01.2.3", &[], 400, "client_version_unavailable");
    assert_eq!(models("CODEX-APP-SERVER-SDK/1.2.3+client", &[]).0, 200);

    let desktop = "Codex Desktop/0.180.0 (Windows; x86_64) (Codex Desktop; 26.1.0)";
    assert_eq!(models(desktop, &[]).0, 200);
    assert_eq!(models(desktop, &[("version", "0.180.0")]).0, 200);
    denied(desktop, &[("version", "26.0.0")], 400, "client_version_too_old");
    denied("Codex Desktop/0.180.0", &[("version", "0.180.0")], 400, "client_version_unavailable");
    assert_eq!(models("Codex Desktop/0.180.0 (codex_chatgpt_ios_remote; dev)", &[]).0, 200);
    let tui = denied("Codex Desktop/0.180.0 (codex-tui; 0.180.0)", &[], 400, "client_version_too_old");
    assert_eq!(tui["error"]["client"], "codex_cli");

    let configured = plugin();
    assert_eq!(configured["settings"]["require_codex_client"], true);
    assert_eq!(configured["settings"]["min_codex_desktop_version"], "26.1.0");
    assert_eq!(configured["settings"]["min_codex_cli_version"], "1.2.3+configured");
    let state = api.admin(&gateway, "GET", "/api/state", json!(null));
    assert!(state.get("require_codex_client").is_none());
    let (status, _) = api.try_admin(&gateway, "PATCH", "/api/config", json!({
        "revision": state["revision"], "set": {"/feature/codex-fidelity/min_codex_cli_version": "v1.2.3"},
    }));
    assert_eq!(status, 400);
    assert_eq!(models("codex-cli/1.2.3", &[]).0, 200);

    // 同一入口在握手前拒绝，且无需向上游发送请求。
    let (status, _) = api.send("GET", &format!("{base}/v1/realtime"), &[
        ("authorization", &auth), ("connection", "upgrade"), ("upgrade", "websocket"),
        ("sec-websocket-version", "13"), ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
    ], String::new());
    assert_eq!(status, 403);

    api.admin(&gateway, "POST", "/api/plugins/codex-fidelity/disable", json!({}));
    assert_eq!(plugin()["enabled"], false);
    assert_eq!(models("third-party/1.0", &[]).0, 200);
    let (status, body) = models("codex_cli_rs/0.1.0", &[]);
    assert_eq!(status, 200);
    let generic: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(generic["object"], "list");
    api.admin(&gateway, "POST", "/api/plugins/codex-fidelity/enable", json!({}));
    denied("third-party/1.0", &[], 403, "codex_client_required");
}
