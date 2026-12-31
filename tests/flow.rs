use std::convert::Infallible;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use elainahub::Gateway;
use elainahub::forward::upstream::{HttpClient, http_client};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::Notify;

const SSE: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"model\":\"real-model-20250101\",\"usage\":{\"input_tokens\":11,\"cache_read_input_tokens\":3,\"output_tokens\":1}}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\n";

/// 状态码是 200，开了头才报错。客户端一个字节都不该看到。
const OVERLOADED: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"model\":\"wrong-model\",\"usage\":{\"input_tokens\":1}}}\n\n\
event: error\n\
data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n";

/// 只会新写法的上游压缩完的回复。
const COMPACTED: &str = "event: response.output_item.done\n\
data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"compaction\",\"encrypted_content\":\"sealed\"}}\n\n\
event: response.completed\n\
data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"output\":[],\"usage\":{\"input_tokens\":9,\"output_tokens\":5}}}\n\n";

const CREATED: &str = "event: response.created\n\
data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_waiting\",\"object\":\"response\",\"status\":\"in_progress\",\"output\":[]}}\n\n";
const ANSWER: &str = "event: response.created\n\
data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_answer\",\"object\":\"response\",\"status\":\"in_progress\",\"output\":[]}}\n\n\
event: response.output_text.delta\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n\
event: response.completed\n\
data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_answer\",\"object\":\"response\",\"status\":\"completed\",\"output\":[{\"id\":\"msg_answer\",\"type\":\"message\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"hello\",\"annotations\":[]}]}],\"usage\":{\"input_tokens\":2,\"output_tokens\":1}}}\n\n";
/// Claude 长思考时的保活，模型名带 ping 的假上游先发一长串。
const PING: &str = "event: ping\ndata: {\"type\": \"ping\"}\n\n";
const PINGS: usize = 8000;

const KEEPALIVE: &str = "data: {\"type\":\"keepalive\"}\n\n";

const CANARY: &str = "canary-5f1e7c0a9b";
const NOTE: &str = "plain-note";
/// 网关和客户端都没见过的密钥，只能靠样子认。值是编的。
const UNSEEN: &str = "sk-made-up-0f9e8d7c6b5a";
const LIMITED_STATE: &str = "turn-limited-fixture";
const LIMITED_COOKIE: &str = "sid=limited-fixture";
const SECRET_NAMES: [&str; 30] = [
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-goog-api-key",
    "x-elaina-key",
    "api-key",
    "openai-api-key",
    "x-functions-key",
    "ocp-apim-subscription-key",
    "x-auth",
    "x-auth-token",
    "x-access-token",
    "x-refresh-token",
    "x-csrf-token",
    "x-amz-security-token",
    "x-session-token",
    "x-vault-token",
    "private-token",
    "x-client-secret",
    "x-secret-id",
    "x-password",
    "x-signature",
    "x-hub-signature-256",
    "cookie",
    "set-cookie",
    "x-codex-turn-state",
    "chatgpt-account-id",
    "openai-organization",
    "x-session-id",
    "x-forwarded-for",
];

fn contains(dir: &Path, needle: &[u8]) -> bool {
    std::fs::read_dir(dir).expect("dir").any(|entry| {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            contains(&path, needle)
        } else {
            std::fs::read(&path).expect("file").windows(needle.len()).any(|w| w == needle)
        }
    })
}

#[derive(Default)]
struct Seen {
    path: String,
    headers: String,
    body: String,
}

/// 官方 Claude 的原话，出自用户遇到的一次失败。
const BOUND: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\". The `system` prompt and the `tools` list both differ from when this block was created."}}"#;

/// Claude 登录账号被上游明确限定用途时的两句原话。
const SCOPED: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"This credential is only authorized for use with Claude Code and cannot be used for other API requests"}}"#;
const EXTRA_USAGE: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Third-party apps now draw from your extra usage, not your plan limits"}}"#;
/// 同样的 400，普通原因。
const PLAIN_BAD: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages: field required"}}"#;

/// 慢上游收到请求和测试放行，两个信号。
type Gate = Arc<[Notify; 2]>;

/// 假上游按客户端正文里的标记回明示拒绝，只认登录账号和普通密钥走到的路径。
fn claude_denial(path: &str, body: &[u8]) -> Option<&'static str> {
    let official = path.starts_with("/claude/") || path.starts_with("/codex/") || path.starts_with("/scoped/");
    let marked = |mark: &str| body.windows(mark.len()).any(|w| w == mark.as_bytes());
    if !official {
        return None;
    }
    [("scope-deny", SCOPED), ("extra-deny", EXTRA_USAGE), ("plain-deny", PLAIN_BAD)]
        .into_iter()
        .find_map(|(mark, reply)| marked(mark).then_some(reply))
}

async fn upstream(seen: Arc<Mutex<Vec<Seen>>>, listener: TcpListener, gate: Gate, response_id: &'static str) {
    loop {
        let (stream, _) = listener.accept().await.expect("accept");
        let (seen, gate) = (seen.clone(), gate.clone());
        tokio::spawn(async move {
            let service = service_fn(move |request: Request<Incoming>| {
                let (seen, gate) = (seen.clone(), gate.clone());
                async move {
                    let (parts, body) = request.into_parts();
                    let body = body.collect().await.expect("body").to_bytes();
                    let path = parts.uri.path().to_owned();
                    let mut response = Response::new(Full::new(Bytes::from_static(b"busy")));
                    if parts.method != Method::POST {
                        return Ok::<_, Infallible>(response);
                    }
                    if path == "/errors/v1/chat/completions" {
                        let ask: Value = serde_json::from_slice(&body).unwrap();
                        let (mime, payload) = match ask["messages"][0]["content"].as_str().unwrap() {
                            "object" => ("text/event-stream", "data: {\"object\":\"error\",\"message\":\"object rejected\"}\n\n"),
                            "named" => ("text/event-stream", "event: error\ndata: {\"message\":\"named rejected\"}\n\n"),
                            "detail" => ("application/json", r#"{"detail":[{"msg":"detail rejected"}]}"#),
                            _ => ("application/json", r#"{"detail":"note","choices":[{"message":{"role":"assistant","content":"valid"},"finish_reason":"stop"}]}"#),
                        };
                        *response.body_mut() = Full::new(Bytes::from_static(payload.as_bytes()));
                        response.headers_mut().insert("content-type", mime.parse().unwrap());
                    } else if path.starts_with("/slow/") {
                        // 等测试把密钥换掉，再回显旧密钥（原样和转义过的）和客户端凭据。
                        gate[0].notify_one();
                        gate[1].notified().await;
                        *response.status_mut() = hyper::StatusCode::BAD_REQUEST;
                        // 密钥也放在 64 KiB 之后再回显一次。
                        let long = "x".repeat(200_000);
                        *response.body_mut() =
                            Full::new(Bytes::from(format!("old zq7marble, \\u007aq7marble, {CANARY}{long}zq7marble")));
                        response.headers_mut().insert("x-echo", CANARY.parse().expect("header"));
                    } else if path.starts_with("/moved/") {
                        *response.status_mut() = hyper::StatusCode::TEMPORARY_REDIRECT;
                        response.headers_mut().insert("location", "http://other.invalid/v1".parse().expect("header"));
                    } else if path.starts_with("/down/") {
                        *response.status_mut() = hyper::StatusCode::BAD_GATEWAY;
                    } else if path.starts_with("/pings/") {
                        *response.body_mut() = Full::new(Bytes::from(PING.repeat(PINGS) + SSE));
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    } else if path.starts_with("/limited/") && body.windows(12).any(|w| w == br#""rate-limit""#) {
                        *response.status_mut() = hyper::StatusCode::TOO_MANY_REQUESTS;
                        response.headers_mut().insert("retry-after", "3600".parse().expect("header"));
                    } else if let Some(reply) = claude_denial(&path, &body) {
                        *response.status_mut() = hyper::StatusCode::BAD_REQUEST;
                        *response.body_mut() = Full::new(Bytes::from_static(reply.as_bytes()));
                    } else if path.ends_with("/responses/compact") {
                        *response.status_mut() = hyper::StatusCode::NOT_FOUND;
                    } else if path == "/early-answer/v1/responses" {
                        *response.body_mut() = Full::new(Bytes::from_static(ANSWER.as_bytes()));
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    } else if matches!(path.as_str(), "/limited/v1/responses" | "/spare/v1/responses") {
                        let id = if path.starts_with("/limited/") {
                            response.headers_mut().insert("x-codex-turn-state", LIMITED_STATE.parse().expect("header"));
                            response.headers_mut().insert("set-cookie", LIMITED_COOKIE.parse().expect("header"));
                            "resp_limited"
                        } else {
                            "resp_spare"
                        };
                        *response.body_mut() = Full::new(Bytes::from(ANSWER.replace("resp_answer", id)));
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    } else if path.ends_with("/responses") {
                        // 不会压缩的上游当成普通对话回答。
                        let plain = body.windows(7).any(|w| w == br#""plain""#);
                        let kind = if plain { "function_call" } else { "compaction" };
                        let reply = COMPACTED.replace("compaction", kind).replacen("r1", response_id, 1);
                        *response.body_mut() = Full::new(reply.into());
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    } else if path.starts_with("/bound/") && body.windows(17).any(|w| w == br#""type":"thinking""#) {
                        *response.status_mut() = hyper::StatusCode::BAD_REQUEST;
                        *response.body_mut() = Full::new(Bytes::from_static(BOUND.as_bytes()));
                    } else if path.starts_with("/bad/") {
                        *response.body_mut() = Full::new(Bytes::from_static(OVERLOADED.as_bytes()));
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    } else {
                        // 回显客户端的凭据。搜索请求的客户端没带过，凭据头和隐私头照样要遮。
                        // 名单最后三个不是凭据，值也认不出来，只有客户端带过才遮，所以搜索请求不回显它们。
                        let streamed = path.starts_with("/good/") && body.windows(13).any(|w| w == br#""stream":true"#);
                        let named = if path == "/good/v1/messages" { SECRET_NAMES.len() } else { SECRET_NAMES.len() - 3 };
                        for name in SECRET_NAMES.into_iter().take(named).filter(|_| streamed) {
                            response.headers_mut().append(name, CANARY.parse().expect("header"));
                        }
                        // 名字看不出是密钥，网关也没见过，值的样子是密钥。转义过的也算。
                        response.headers_mut().insert("x-hint", UNSEEN.parse().expect("header"));
                        response.headers_mut().insert("x-link", format!("/next?q=%22{UNSEEN}").parse().expect("header"));
                        // 名字看不出是密钥，但值里有网关知道的密钥。
                        response.headers_mut().insert("x-echo", "got sk-upstream-good".parse().expect("header"));
                        *response.body_mut() = Full::new(Bytes::from_static(SSE.as_bytes()));
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    }
                    // 客户端肯收 zstd 时压缩了再回，错误正文也一样。
                    if parts.headers.get("accept-encoding").is_some_and(|v| v.to_str().is_ok_and(|v| v.contains("zstd"))) {
                        let (mut head, body) = response.into_parts();
                        let body = body.collect().await.expect("reply").to_bytes();
                        let mut packed = vec![0; zstd_safe::compress_bound(body.len())];
                        let len = zstd_safe::compress(&mut packed[..], &body, 3).expect("zstd");
                        packed.truncate(len);
                        head.headers.insert("content-encoding", "zstd".parse().expect("header"));
                        response = Response::from_parts(head, Full::new(packed.into()));
                    }
                    seen.lock().expect("lock").push(Seen {
                        path,
                        headers: format!("{:?}", parts.headers),
                        body: String::from_utf8_lossy(&body).into_owned(),
                    });
                    Ok(response)
                }
            });
            // The client may drop pooled connections at shutdown.
            let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
        });
    }
}

struct Api {
    rt: Runtime,
    client: HttpClient,
}

impl Api {
    fn send(&self, method: &str, url: &str, headers: &[(&str, &str)], body: String) -> (u16, Bytes) {
        let mut request = Request::builder().method(method).uri(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Bytes::from(body).into()).expect("request");
        self.rt.block_on(async {
            let response = self.client.request(request).await.expect("send");
            let status = response.status().as_u16();
            (status, response.into_body().collect().await.expect("read").to_bytes())
        })
    }

    fn admin(&self, gateway: &Gateway, method: &str, path: &str, body: Value) -> Value {
        let url = gateway.url();
        let (base, token) = url.split_once("/#t=").expect("url");
        let (status, bytes) = self.send(
            method,
            &format!("{base}{path}"),
            &[("host", base.trim_start_matches("http://")), ("x-elaina-admin", token)],
            body.to_string(),
        );
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&bytes));
        serde_json::from_slice(&bytes).expect("json")
    }

    /// 改配置里的一项。
    fn set(&self, gateway: &Gateway, path: &str, value: &Value) {
        let revision = self.admin(gateway, "GET", "/api/state", json!(null))["revision"].clone();
        self.admin(gateway, "PATCH", "/api/config", json!({"revision": revision, "set": {path: value}}));
    }

    fn records(&self, gateway: &Gateway) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let value = self.admin(gateway, "GET", "/api/requests", json!(null));
            let items = value["items"].as_array().expect("items").clone();
            if !items.is_empty() || Instant::now() > deadline {
                return items;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn channel(base: String) -> Value {
    json!({
        "name": base.rsplit('/').nth(1).unwrap_or_default(),
        "base_url": base,
        "key": if base.contains("/bad") { "sk-upstream-bad" } else { "sk-upstream-good" },
        "discovery": {
            "base_url": base, "vendor": "other", "models": ["real-model"], "quota": [],
            "latency_ms": null, "checked_at_ms": 0,
            "endpoints": [{"protocol": "messages", "status": "yes", "prefix": base, "reason": {"key": "detect.manual", "args": {}}}]
        }
    })
}

fn moved_channel(mock: &str) -> Value {
    let mut moved = channel(format!("{mock}/moved/v1"));
    moved["discovery"]["models"] = json!(["moved-model"]);
    moved
}

fn slow_channel(mock: &str) -> Value {
    let mut slow = channel(format!("{mock}/slow/v1"));
    // 先粘了半截，下面再改成完整的。两个都是网关见过的密钥，长的不能因为短的先换掉而漏出半截。
    slow["key"] = json!("zq7");
    slow["discovery"]["models"] = json!(["slow-model"]);
    slow
}

fn start(dir: &Path) -> Gateway {
    Gateway::start(dir.to_path_buf(), Some("127.0.0.1:0".into())).expect("start")
}

#[test]
fn failover_stream_usage_and_restart() {
    let api = Api { rt: Runtime::new().expect("runtime"), client: http_client() };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = api.rt.block_on(TcpListener::bind("127.0.0.1:0")).expect("bind");
    let mock = format!("http://{}", listener.local_addr().expect("addr"));
    let gate = Gate::default();
    api.rt.spawn(upstream(seen.clone(), listener, gate.clone(), "r1"));
    // Codex 账号固定走官方地址，这里换成另一个假上游。单独的端口，免得别的渠道也被当成官方的。
    let codex = api.rt.block_on(TcpListener::bind("127.0.0.1:0")).expect("bind");
    let address = codex.local_addr().expect("addr");
    // SAFETY: CI 让每个测试各占一个进程，运行时的线程都还没有读过环境变量。
    unsafe { std::env::set_var("ELAINAHUB_TEST_ENDPOINT", format!("http://{address}")) };
    api.rt.spawn(upstream(seen.clone(), codex, gate.clone(), "r2"));

    let dir = std::env::temp_dir().join(format!("elainahub-flow-{}", std::process::id()));
    let gateway = start(&dir);
    api.set(&gateway, "/server/retry_delay_ms", &json!(1));
    // 管理页按预设登录时发的就是这种请求，以前一律被配置层拒掉。建完就删，不影响下面的选路。
    // 接下连接就断开。连没人听的端口，Windows 要重试约两秒才报错。
    let dead = std::net::TcpListener::bind("127.0.0.1:0").expect("dead");
    let preset_url = format!("http://{}/v1", dead.local_addr().expect("addr"));
    std::thread::spawn(move || dead.incoming().for_each(|one| drop(one.expect("accept"))));
    let preset = json!({"preset": "openai", "login": "api_key", "key": "sk-preset-test", "base_url": preset_url});
    let made = api.admin(&gateway, "POST", "/api/upstreams", preset);
    api.set(&gateway, &format!("upstream.{}", made["id"]), &json!(null));
    // 改渠道地址：旧地址上的手写接口跟着搬，别处的不动。漏搬的话请求和密钥会继续发给旧地址。
    let mut hand = channel("http://127.0.0.1:9".into());
    hand["name"] = json!("hand");
    hand["endpoints"] = json!({"chat": "http://127.0.0.1:9/a/v1", "messages": "http://localhost:9/v1"});
    let hand = api.admin(&gateway, "POST", "/api/upstreams", hand)["id"].clone();
    api.set(&gateway, &format!("/upstream/{hand}/base_url"), &json!("http://127.0.0.1:10"));
    let state = api.admin(&gateway, "GET", "/api/state", json!(null)).to_string();
    assert!(state.contains("http://127.0.0.1:10/a/v1") && state.contains("http://localhost:9/v1"), "{state}");
    assert!(!state.contains("http://127.0.0.1:9/a/v1"), "{state}");
    api.set(&gateway, &format!("upstream.{hand}"), &json!(null));
    let first = api.admin(&gateway, "POST", "/api/upstreams", channel(format!("{mock}/bad/v1")));
    let second = api.admin(&gateway, "POST", "/api/upstreams", channel(format!("{mock}/good/v1")));
    for id in [&first["id"], &second["id"]] {
        api.set(&gateway, &format!("/upstream/{id}/aliases"), &json!({"my-alias": "real-model"}));
    }
    // 删掉再撤销：先后、别名、密钥和探测结果都要原样回来，下面的请求才会先走它再换路。
    api.set(&gateway, &format!("/upstream/{}", first["id"]), &json!(null));
    api.admin(&gateway, "POST", "/api/config/undelete", json!({"ids": [first["id"]]}));
    let key =
        api.admin(&gateway, "GET", "/api/clients/default/key", json!(null))["key"].as_str().expect("key").to_owned();

    let base = gateway.url().split_once("/#t=").expect("url").0.to_owned();
    // 大到要分多次收，重放和替换模型名时要跨块。
    let sent = format!(
        r#"{{"messages":[{{"role":"user","content":"\"model\"{}"}}],"model":"my-alias","stream":true}}"#,
        "x".repeat(300_000)
    );
    let bearer = format!("Bearer {key}");
    let mut headers = vec![("authorization", bearer.as_str()), ("content-type", "application/json")];
    headers.push(("anthropic-beta", "oauth-2025-04-20,context-1m"));
    headers.extend(SECRET_NAMES[1..].iter().map(|name| (*name, CANARY)));
    // 不是凭据的头存原值。
    // 以前只有 Codex 的会话头才认，别的客户端的两场对话会混成一场。
    headers.extend([("x-note", NOTE), ("x-leak", CANARY), ("session_id", "talk-7")]);
    // 只向上游要网关会解的。回复压缩过，换路、内容、用量和下面的记录都要和不压缩时一样。
    headers.push(("accept-encoding", "br, zstd;q=0.9, gzip;q=0"));
    let (status, received) = api.send("POST", &format!("{base}/v1/messages"), &headers, sent.clone());
    assert_eq!(status, 200);
    assert_eq!(received, Bytes::from_static(SSE.as_bytes()));
    {
        let seen = seen.lock().expect("lock");
        let paths: Vec<_> = seen.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, ["/bad/v1/messages", "/bad/v1/messages", "/bad/v1/messages", "/good/v1/messages"]);
        let good = &seen[3];
        assert_eq!(good.body, sent.replace("my-alias", "real-model"));
        assert!(good.headers.contains("sk-upstream-good"));
        assert!(good.headers.contains(r#""accept-encoding": "zstd;q=0.9""#), "{}", good.headers);
        assert!(!seen.iter().any(|s| s.headers.contains(&key)));
        // 会话状态只能给签发它的账号，换了渠道就不能带过去。
        // 客户端自己的登录谁都拿不到，除非渠道用的就是它。
        for login in ["chatgpt-account-id", "oauth-"] {
            assert!(!seen.iter().any(|s| s.headers.contains(login)), "{login}");
        }
        // 来历不明的状态第一次就不带。
        assert!(!seen[0].headers.contains("x-codex-turn-state"));
        assert!(!good.headers.contains("x-codex-turn-state"));
        assert!(seen.iter().all(|s| !s.headers.contains("\"cookie\"")));
        assert!(good.headers.contains("context-1m"));
    }

    let check = |items: Vec<Value>| {
        assert_eq!(items.len(), 1);
        let r = &items[0];
        assert_eq!(r["model"], "my-alias");
        assert_eq!(r["status"], 200);
        assert_eq!(r["attempts"], 4);
        assert_eq!(r["aborted"], false);
        assert_eq!(r["model_mismatch"], false);
        assert_eq!(r["usage"]["input"], 11);
        assert_eq!(r["usage"]["cache_read"], 3);
        assert_eq!(r["usage"]["output"], 7);
        r["session"].as_str().expect("session").to_owned()
    };
    let items = api.records(&gateway);
    let path = format!("/api/requests/{}", items[0]["id"]);
    let detail = api.admin(&gateway, "GET", &path, json!(null));
    let tries = detail["tries"].as_array().expect("tries");
    assert_eq!(tries.len(), 4);
    for (index, attempt) in tries.iter().enumerate() {
        assert_eq!(attempt["seq"], index + 1);
        assert!(attempt["started_ms"].is_number());
        assert_eq!(attempt["status"], 200);
    }
    for attempt in &tries[..3] {
        assert_eq!(attempt["channel_id"], first["id"]);
        assert!(attempt["error"].to_string().contains("busy"));
        assert_eq!(attempt["usage"]["input"], 1);
    }
    assert_eq!(tries[3]["channel_id"], second["id"]);
    let req_headers = detail["req_headers"].as_array().expect("request headers");
    let note = req_headers.iter().find(|header| header[0] == "x-note").expect("x-note");
    assert_eq!(note[1], NOTE);
    let returned = tries[3]["res_headers"].as_array().expect("response headers");
    for (name, value) in [("x-hint", "•••• (23 B)"), ("x-link", "•••• (34 B)"), ("x-api-key", "•••• (17 B)")] {
        assert!(returned.contains(&json!([name, value])), "{name}: {returned:?}");
    }
    let shown = detail.to_string();
    for real in ["content-length", "\"host\"", "authorization"] {
        assert!(shown.contains(real), "{real}");
    }
    assert!(!shown.contains(CANARY) && !shown.contains("sk-upstream-good") && !shown.contains(UNSEEN));
    let session = check(items);
    for (path, count) in [
        (format!("session={session}&model=my-alias"), 1),
        ("session=1".to_owned(), 0),
        ("transport=stream&status=200".to_owned(), 1),
        ("transport=sync".to_owned(), 0),
        ("status=404".to_owned(), 0),
    ] {
        let found = api.admin(&gateway, "GET", &format!("/api/requests?{path}"), json!(null));
        assert_eq!(found["items"].as_array().map(Vec::len), Some(count), "{found}");
        let sums = api.admin(&gateway, "GET", &format!("/api/requests/totals?{path}"), json!(null));
        assert_eq!(sums["count"], count, "{sums}");
        assert_eq!(sums["usage"]["output"], 7 * count, "{sums}");
    }
    gateway.shutdown();

    let gateway = start(&dir);
    check(api.records(&gateway));
    gateway.shutdown();
    let gateway = start(&dir);
    let slow = api.admin(&gateway, "POST", "/api/upstreams", slow_channel(&mock));
    let secret = format!("/upstream/{}/account/{}/secret", slow["id"], slow["accounts"]["added"][0]);
    api.set(&gateway, &secret, &json!("zq7marble"));
    let (url, admin) = (gateway.url(), Api { rt: Runtime::new().expect("runtime"), client: http_client() });
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| {
            let base = url.split_once("/#t=").expect("url").0;
            let headers = [("authorization", bearer.as_str()), ("cookie", concat!("id=", "canary-5f1e7c0a9b"))];
            api.send("POST", &format!("{base}/v1/messages"), &headers, r#"{"model":"slow-model"}"#.into())
        });
        let arrived = async { tokio::time::timeout(Duration::from_secs(10), gate[0].notified()).await };
        api.rt.block_on(arrived).expect("请求没有到上游");
        admin.set(&gateway, &secret, &json!("replaced"));
        gate[1].notify_one();
        let (status, body) = sent.join().expect("request");
        assert_eq!(status, 400);
        // 上游回显的密钥，转义过的也不能到客户端手里。
        assert!(!String::from_utf8_lossy(&body).contains("marble"));
    });
    // 客户端拿到跳转就会带着网关密钥去别的主机，所以只能收到网关自己的错误。
    api.admin(&gateway, "POST", "/api/upstreams", moved_channel(&mock));
    let messages = format!("{}/v1/messages", gateway.url().split_once("/#t=").expect("url").0);
    let headers = [("authorization", bearer.as_str())];
    let (status, body) = api.send("POST", &messages, &headers, r#"{"model":"moved-model"}"#.into());
    assert_eq!(status, 502);
    assert!(String::from_utf8_lossy(&body).contains("http://other.invalid"));
    // 只有别家能接时，让原厂压缩的请求要报错，不能得到一段普通回答：客户端会拿它替下整段对话。
    let responses = messages.replace("/messages", "/responses");
    let trigger = json!({"model": "moved-model", "input": [{"type": "compaction_trigger"}]});
    let (status, body) = api.send("POST", &responses, &headers, trigger.to_string().into());
    assert_eq!(status, 400);
    assert!(String::from_utf8_lossy(&body).contains("对话压缩仅原厂支持"));
    // 上游没有旧压缩接口：同一个账号改用新写法。换了渠道缓存就全掉，回复变错了客户端会丢掉整段对话。
    for name in ["left", "right"] {
        let mut one = channel(format!("{mock}/{name}/v1"));
        one["discovery"]["models"] = json!(["compact-model"]);
        one["discovery"]["endpoints"][0]["protocol"] = json!("responses");
        api.admin(&gateway, "POST", "/api/upstreams", one);
    }
    let before = seen.lock().expect("lock").len();
    let said = r#"{"role":"user",  "content":"keep  all"}"#;
    let compact = format!(r#"{{"model":"compact-model","input":[{said}]}}"#);
    let talk = [headers[0], ("session_id", "talk-8")];
    for _ in 0..2 {
        let (status, body) = api.send("POST", &format!("{responses}/compact"), &talk, compact.clone());
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let body: Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(body["object"], "response.compaction");
        let sealed = json!({"type": "compaction", "encrypted_content": "sealed"});
        assert_eq!(body["output"], json!([{"role": "user", "content": "keep  all"}, sealed]));
    }
    {
        let seen = seen.lock().expect("lock");
        let paths: Vec<&str> = seen[before..].iter().map(|s| s.path.as_str()).collect();
        let new = paths[0].strip_suffix("/compact").expect("先试旧接口");
        assert_eq!(paths[1..], [new, new]);
        let trigger = r#",{"type":"compaction_trigger"}]"#;
        let want = format!(r#"{{"stream":true,"model":"compact-model","input":[{said}{trigger}}}"#);
        assert_eq!(seen[before + 1].body, want);
    }
    // 客户端自己用新写法：压成了原样给，没压成要报错。普通回答给出去，客户端会拿它替下整段对话。
    for (said, want) in [("sealed", 200), ("plain", 400)] {
        let input = json!([{"role": "user", "content": said}, {"type": "compaction_trigger"}]);
        let ask = json!({"model": "compact-model", "stream": true, "input": input});
        let (status, body) = api.send("POST", &responses, &talk, ask.to_string());
        assert_eq!(status, want, "{}", String::from_utf8_lossy(&body));
        assert_eq!(body == COMPACTED.as_bytes(), want == 200);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let records = api.records(&gateway);
        let spent: Vec<_> = records.iter().filter(|r| r["model"] == "compact-model").collect();
        if spent.len() == 4 {
            assert!(spent.iter().all(|r| r["usage"]["output"] == 5), "{spent:?}");
            break;
        }
        assert!(Instant::now() < deadline, "压缩没有入账：{spent:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    // 网关自己发的也花钱，漏记了看不出来。
    let ask = json!({"channel_id": second["id"], "model": "my-alias"});
    let tried = api.admin(&gateway, "POST", "/api/try", ask);
    let deadline = Instant::now() + Duration::from_secs(5);
    let billed = |r: &Value| r["origin"] == "test" && r["usage"]["output"] == 7;
    while !api.records(&gateway).iter().any(billed) {
        assert!(Instant::now() < deadline, "没有入账：{tried}");
        std::thread::sleep(Duration::from_millis(20));
    }
    // 限流期间绕开原账号，旧轮次状态只回给签发方。客户端 Cookie 从不发给上游。
    for name in ["limited", "spare"] {
        let mut one = channel(format!("{mock}/{name}/v1"));
        one["key"] = json!(format!("sk-{name}-fixture"));
        one["discovery"]["models"] = json!(["limit-model"]);
        one["discovery"]["endpoints"][0]["protocol"] = json!("responses");
        api.admin(&gateway, "POST", "/api/upstreams", one);
    }
    api.admin(&gateway, "POST", "/api/clients", json!({"id": "isolation", "models": ["limit-model"]}));
    let isolation = api.admin(&gateway, "GET", "/api/clients/isolation/key", json!(null));
    let isolation_key = isolation["key"].as_str().expect("second key");
    assert!(key != isolation_key, "两把下游密钥必须不同");
    let isolation_bearer = format!("Bearer {isolation_key}");
    let send_limit = |authorization, input, state, expected: &[(&str, bool)]| {
        let before = seen.lock().expect("lock").len();
        let headers = [
            ("authorization", authorization),
            ("session_id", "account-isolation"),
            ("x-codex-turn-state", state),
            ("cookie", LIMITED_COOKIE),
        ];
        let ask = json!({"model": "limit-model", "input": input, "stream": true});
        let (status, body) = api.send("POST", &responses, &headers, ask.to_string());
        assert_eq!(status, 200, "{input}");
        assert!(body.windows(b"response.completed".len()).any(|w| w == b"response.completed"), "{input}");
        let seen = seen.lock().expect("lock");
        assert_eq!(seen.len() - before, expected.len(), "{input}");
        for (got, &(account, state)) in seen[before..].iter().zip(expected) {
            assert_eq!(got.path, format!("/{account}/v1/responses"));
            assert!(got.headers.contains(&format!("sk-{account}-fixture")), "{input}: {account}");
            assert_eq!(got.headers.contains("x-codex-turn-state"), state, "{input}: {account}");
            assert_eq!(got.headers.contains(LIMITED_STATE), state, "{input}: {account}");
            assert!(!got.headers.contains("\"cookie\""), "{input}: {account}");
            assert!(!got.headers.contains(LIMITED_COOKIE), "{input}: {account}");
        }
    };
    // 两把下游密钥各自用同一个会话在 limited 上完成一轮。未知的 turn-state 仍要清除。
    for auth in [bearer.as_str(), isolation_bearer.as_str()] {
        send_limit(auth, "seed", "unknown-turn-fixture", &[("limited", false)]);
        send_limit(auth, "same-account", LIMITED_STATE, &[("limited", true)]);
    }
    send_limit(bearer.as_str(), "rate-limit", LIMITED_STATE, &[("limited", true), ("spare", false)]);
    // 第二把密钥的上一轮仍在 limited，这次首选 spare，没有请求内重试可帮它删头。
    send_limit(isolation_bearer.as_str(), "next-request", LIMITED_STATE, &[("spare", false)]);
    send_limit(isolation_bearer.as_str(), "replay-after-switch", LIMITED_STATE, &[("spare", false)]);
    // 官方渠道没有模型列表时什么名字都接，别家的除外。
    let mut official = channel(format!("{mock}/official/v1"));
    official["channel"] = json!("anthropic");
    official["key"] = json!(format!("sk-ant-api03-{}", "x".repeat(80)));
    official["discovery"]["base_url"] = json!("https://api.anthropic.com");
    official["discovery"]["models"] = json!([]);
    let official = api.admin(&gateway, "POST", "/api/upstreams", official);
    let before = seen.lock().expect("lock").len();
    for (model, sent) in [("gpt-5.1", false), ("house-model", true)] {
        let ask = json!({"model": model, "stream": true});
        let (status, _) = api.send("POST", &messages, &headers, ask.to_string());
        assert_eq!(status == 200, sent, "{model}: {status}");
    }
    let paths: Vec<String> = seen.lock().expect("lock")[before..].iter().map(|s| s.path.clone()).collect();
    assert_eq!(paths, ["/official/v1/messages"], "别家的模型发给了官方渠道");
    // 它什么名字都接，留着会抢走后面的请求。
    api.set(&gateway, &format!("/upstream/{}/enabled", official["id"]), &json!(false));
    // 渠道按列表先后，渠道内数字小的先用；会话粘在上次成功的账号上，上面的渠道恢复了也不换。
    let [top, _] = ["top", "bottom"].map(|name| {
        let mut one = channel(format!("{mock}/{name}/v1"));
        one["key"] = json!(format!("sk-{name}-late\nsk-{name}-soon"));
        one["discovery"]["models"] = json!(["order-model"]);
        let made = api.admin(&gateway, "POST", "/api/upstreams", one);
        for (at, priority) in [(0, 5), (1, 1)] {
            let account = &made["accounts"]["added"][at];
            api.set(&gateway, &format!("/upstream/{}/account/{account}/priority", made["id"]), &json!(priority));
        }
        made["id"].clone()
    });
    let talk = [headers[0], ("session_id", "talk-9")];
    let before = seen.lock().expect("lock").len();
    for (up, headers) in [(false, &talk[..]), (true, &talk[..]), (true, &headers[..])] {
        api.set(&gateway, &format!("/upstream/{top}/enabled"), &json!(up));
        let ask = r#"{"model":"order-model","stream":true}"#;
        assert_eq!(api.send("POST", &messages, headers, ask.into()).0, 200);
    }
    {
        let seen = seen.lock().expect("lock");
        let sent = [("bottom", "sk-bottom-soon"), ("bottom", "sk-bottom-soon"), ("top", "sk-top-soon")];
        assert_eq!(seen.len() - before, sent.len());
        for (got, (name, key)) in seen[before..].iter().zip(sent) {
            assert_eq!(got.path, format!("/{name}/v1/messages"));
            assert!(got.headers.contains(key), "{key}");
        }
    }
    // 长思考时上游先发很多保活，个数和总量都不算失败，也不能重发。
    let mut pings = channel(format!("{mock}/pings/v1"));
    pings["discovery"]["models"] = json!(["ping-model"]);
    api.admin(&gateway, "POST", "/api/upstreams", pings);
    let before = seen.lock().expect("lock").len();
    let (status, body) = api.send("POST", &messages, &headers, r#"{"model":"ping-model","stream":true}"#.into());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert!(body == (PING.repeat(PINGS) + SSE).as_bytes(), "保活或正文不完整：{} 字节", body.len());
    assert_eq!(seen.lock().expect("lock").len() - before, 1);
    #[cfg(feature = "translate")]
    {
        let [limited, down, good] = ["limited", "down", "good"].map(|name| {
            let prefix = format!("{mock}/{name}/search/v1");
            let mut one = channel(prefix.clone());
            one["discovery"]["models"] = json!(["search-origin", "search-late"]);
            one["aliases"] = json!({"search-alias": "search-origin"});
            one["discovery"]["messages_web_search"] = json!({
                "prefix": prefix,
                "models": {"search-origin": true, "search-late": true}
            });
            api.admin(&gateway, "POST", "/api/upstreams", one)["id"].clone()
        });
        api.set(&gateway, "/feature/translate/claude_search", &json!(true));
        for id in [&limited, &down] {
            api.set(&gateway, &format!("/upstream/{id}/enabled"), &json!(false));
        }
        let good_search = format!("/upstream/{good}/web_search");
        api.set(&gateway, &good_search, &json!({
            "messages": {"prefix": format!("{mock}/good/search/v1"), "models": {"search-origin": false}}
        }));
        let mut ask = json!({"model": "search-alias", "input": "hi", "stream": true, "tool_choice": {"type": "web_search"},
            "tools": [{"type": "web_search"}, {"type": "function", "name": "run"}]});
        let talk = [headers[0], ("session_id", "search-route")];
        let before = seen.lock().expect("lock").len();
        assert_eq!(api.send("POST", &responses, &talk, ask.to_string()).0, 400);
        assert_eq!(seen.lock().expect("lock").len(), before);
        // 没说必须搜，去掉搜索照发。
        ask["tool_choice"] = json!("auto");
        assert_eq!(api.send("POST", &responses, &talk, ask.to_string()).0, 200);
        // 别的前缀的否定不算数，同前缀的发现记录放行。
        api.set(&gateway, &good_search, &json!({
            "messages": {"prefix": format!("{mock}/good/search/v1/other"), "models": {"search-origin": false}}
        }));
        assert_eq!(api.send("POST", &responses, &talk, ask.to_string()).0, 200);
        {
            let seen = seen.lock().expect("lock");
            assert_eq!(seen.len() - before, 2);
            for (got, search) in seen[before..].iter().zip([Value::Null, json!("web_search_20250305")]) {
                assert_eq!(got.path, "/good/search/v1/messages");
                let body: Value = serde_json::from_str(&got.body).expect("json");
                assert_eq!(body["model"], "search-origin");
                assert_eq!(body["tools"][0]["name"], "run");
                assert_eq!(body["tools"][1]["type"], search);
            }
        }
        for id in [&limited, &down] {
            api.set(&gateway, &format!("/upstream/{id}/enabled"), &json!(true));
        }
        // 开关关着时 429 照样换账号，502 可能已经搜过，停在这里。开着时一直试到成功，客户端只看到成功。
        ask["input"] = json!("rate-limit");
        for (model, on, want, sent) in [
            ("search-late", false, 502, &["limited", "down"][..]),
            ("search-alias", true, 200, &["limited", "down", "down", "down", "good"][..]),
        ] {
            api.set(&gateway, "/server/retry_search", &json!(on));
            ask["model"] = json!(model);
            let before = seen.lock().expect("lock").len();
            let (status, body) = api.send("POST", &responses, &[headers[0], ("session_id", model)], ask.to_string());
            let body = String::from_utf8_lossy(&body);
            assert_eq!(status, want, "{body}");
            assert_eq!(body.contains("response.completed"), on, "{body}");
            let paths: Vec<_> = seen.lock().expect("lock")[before..].iter().map(|s| s.path.clone()).collect();
            let sent: Vec<_> = sent.iter().map(|name| format!("/{name}/search/v1/messages")).collect();
            assert_eq!(paths, sent, "{model}");
        }
        // 换了几次也只有一行记录，写最后成功的渠道，不留中途的错误。前面三行是上面的 400 和两次 200。
        let deadline = Instant::now() + Duration::from_secs(5);
        let rows = loop {
            let found = api.admin(&gateway, "GET", "/api/requests?model=search-alias", json!(null));
            let rows = found["items"].as_array().expect("requests").clone();
            if rows.iter().any(|row| row["attempts"] == 5) {
                break rows;
            }
            assert!(Instant::now() < deadline, "请求没有入账：{found}");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(rows.len(), 4, "{rows:?}");
        let row = rows.iter().find(|row| row["attempts"] == 5).expect("retried request");
        assert_eq!((&row["status"], &row["channel_id"], &row["error"]), (&json!(200), &good, &json!("")), "{row}");
        let detail = api.admin(&gateway, "GET", &format!("/api/requests/{}", row["id"]), json!(null));
        let statuses: Vec<_> = detail["tries"].as_array().expect("tries").iter().map(|t| t["status"].clone()).collect();
        assert_eq!(statuses, [429, 502, 502, 502, 200], "{detail}");
        // 思考签名对不上时上游还没开始回答，带着付费搜索也要去掉思考重发一次。新型号不许关思考，自适应的不能改。
        let prefix = format!("{mock}/bound/v1");
        let mut one = channel(prefix.clone());
        one["discovery"]["models"] = json!(["claude-opus-5-6"]);
        one["discovery"]["messages_web_search"] = json!({"prefix": prefix, "models": {"claude-opus-5-6": true}});
        api.admin(&gateway, "POST", "/api/upstreams", one);
        let seal = r#"elaina:anthropic:["hmm","c2ln"]"#;
        let converted = json!({"model": "claude-opus-5-6", "stream": true, "reasoning": {"effort": "medium"},
            "tools": [{"type": "function", "name": "run"}, {"type": "web_search"}],
            "input": [{"role": "user", "content": "hi"},
                {"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": seal},
                {"type": "function_call", "call_id": "c1", "name": "run", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "c1", "output": "ok"}]});
        let direct = json!({"model": "claude-opus-5-6", "stream": true, "max_tokens": 9, "thinking": {"type": "adaptive"},
            "tools": [{"name": "run", "input_schema": {"type": "object"}}],
            "messages": [{"role": "user", "content": "hi"},
                {"role": "assistant", "content": [{"type": "thinking", "thinking": "", "signature": "c2ln"},
                    {"type": "tool_use", "id": "c1", "name": "run", "input": {}}]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": "ok"}]}]});
        for (url, ask) in [(&responses, converted), (&messages, direct)] {
            let before = seen.lock().expect("lock").len();
            // 错误正文压缩过也要认得出来。
            let (status, body) = api.send("POST", url, &[headers[0], ("accept-encoding", "zstd")], ask.to_string());
            assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
            let seen = seen.lock().expect("lock");
            assert_eq!(seen.len() - before, 2);
            let body: Value = serde_json::from_str(&seen[before + 1].body).expect("json");
            assert_eq!(body["thinking"]["type"], "adaptive");
            assert_eq!(body["messages"][1]["content"][0]["type"], "tool_use");
        }
    }
    // `stream` 排在大段正文后面：网关曾当成非流式回一段 JSON，客户端一直重发，每次都计费。
    let made = api.admin(&gateway, "POST", "/api/upstreams", json!({"preset": "codex", "login": "oauth"}));
    let account = json!({"type": "codex", "access_token": "a", "refresh_token": "r", "expired": "2099-01-01T00:00:00Z"});
    let import = json!({"content": account.to_string()});
    api.admin(&gateway, "POST", &format!("/api/upstreams/{}/import", made["id"]), import);
    let late = format!(r#"{{"model":"gpt-6-sol","input":"{}","stream":true}}"#, "x".repeat(300_000));
    let (status, received) = api.send("POST", &messages.replace("messages", "responses"), &headers, late);
    assert_eq!(status, 200);
    assert!(received.starts_with(b"event: "), "{}", String::from_utf8_lossy(&received));
    // Claude 登录账号被上游明确限定用途：只停这次请求并带回原话，不刷新、不换号、不冷却；同一状态码的其他原因和别家账号照旧。
    {
        let channel_id = api.admin(&gateway, "POST", "/api/upstreams", json!({"preset": "anthropic", "login": "oauth"}))["id"].clone();
        // 刷新令牌全局只有一个主人，用它自己的，别和上面的 Codex 账号撞上。
        let login = json!({"type": "claude", "access_token": "claude-a", "refresh_token": "claude-r", "expired": "2099-01-01T00:00:00Z"});
        let added = api.admin(&gateway, "POST", &format!("/api/upstreams/{channel_id}/import"), json!({"content": login.to_string()}));
        let claude = added["added"][0].as_u64().expect("claude account");
        let model = "claude-haiku-5-5";
        let talk = [("authorization", bearer.as_str()), ("content-type", "application/json")];
        let ask = |model: &str, said: &str| json!({"model": model, "stream": true, "messages": [{"role": "user", "content": said}]}).to_string();
        // 等到这个模型名有第 `at` 条请求，交出它的明细。
        let detail = |model: &str, at: usize| -> Value {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let items = api.admin(&gateway, "GET", &format!("/api/requests?model={model}"), json!(null));
                let rows = items["items"].as_array().expect("requests");
                if rows.len() == at {
                    let row = rows.iter().max_by_key(|r| r["id"].as_u64()).expect("request row");
                    return api.admin(&gateway, "GET", &format!("/api/requests/{}", row["id"]), json!(null));
                }
                assert!(Instant::now() < deadline, "请求没有入账：{items}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        // 只认 Claude Code 的凭据：R36。
        let before = seen.lock().expect("lock").len();
        let (status, body) = api.send("POST", &messages, &talk, ask(model, "scope-deny"));
        let shown = String::from_utf8_lossy(&body).into_owned();
        assert_eq!(status, 400, "{shown}");
        assert!(shown.contains("only authorized for use with Claude Code"), "{shown}");
        {
            let seen = seen.lock().expect("lock");
            let paths: Vec<_> = seen[before..].iter().map(|s| s.path.as_str()).collect();
            assert_eq!(paths, ["/claude/v1/messages"], "一次尝试，不刷新也不换号");
        }
        let first = detail(model, 1);
        assert_eq!(first["attempts"], 1, "{first}");
        let tries = first["tries"].as_array().expect("tries");
        assert_eq!(tries.len(), 1, "{first}");
        assert_eq!(tries[0]["account_id"].as_u64(), Some(claude), "{first}");
        assert_eq!(tries[0]["rule"]["key"], "rule.36", "{first}");
        // 第三方要用 extra usage：R37。
        let before = seen.lock().expect("lock").len();
        let (status, body) = api.send("POST", &messages, &talk, ask(model, "extra-deny"));
        let shown = String::from_utf8_lossy(&body).into_owned();
        assert_eq!(status, 400, "{shown}");
        assert!(shown.contains("extra usage"), "{shown}");
        {
            let seen = seen.lock().expect("lock");
            let paths: Vec<_> = seen[before..].iter().map(|s| s.path.as_str()).collect();
            assert_eq!(paths, ["/claude/v1/messages"], "一次尝试，不刷新也不换号");
        }
        let second = detail(model, 2);
        assert_eq!(second["attempts"], 1, "{second}");
        let tries = second["tries"].as_array().expect("tries");
        assert_eq!(tries[0]["account_id"].as_u64(), Some(claude), "{second}");
        assert_eq!(tries[0]["rule"]["key"], "rule.37", "{second}");
        // 两次拒绝都没让账号进冷却、停用或要重新登录。
        let state = api.admin(&gateway, "GET", "/api/state", json!(null));
        let held = state["channels"].as_array().expect("channels").iter().find(|c| c["id"] == channel_id).expect("channel").clone();
        let view = held["accounts"].as_array().expect("accounts").iter().find(|a| a["id"].as_u64() == Some(claude)).expect("account").clone();
        assert_eq!(view["status"]["state"], "ready", "{view}");
        assert_eq!(view["limited"], json!([]), "{view}");
        assert_eq!(view["enabled"], true, "{view}");
        // 同样的 400，普通原因不命中新规则，仍按 R42 原样交出。
        let (status, _) = api.send("POST", &messages, &talk, ask(model, "plain-deny"));
        assert_eq!(status, 400);
        let third = detail(model, 3);
        assert_eq!(third["tries"][0]["rule"]["key"], "rule.42", "{third}");
        // 之后的合法请求还能用这个账号。
        let before = seen.lock().expect("lock").len();
        let (status, body) = api.send("POST", &messages, &talk, ask(model, "ordinary"));
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        assert_eq!(body, Bytes::from_static(SSE.as_bytes()));
        {
            let seen = seen.lock().expect("lock");
            let paths: Vec<_> = seen[before..].iter().map(|s| s.path.as_str()).collect();
            assert_eq!(paths, ["/claude/v1/messages"]);
        }
        let fourth = detail(model, 4);
        assert_eq!(fourth["tries"][0]["account_id"].as_u64(), Some(claude), "{fourth}");
        // 普通 API 密钥渠道收到同一句话不命中。
        let mut keyed = channel(format!("{mock}/scoped/v1"));
        keyed["discovery"]["models"] = json!(["scope-api-model"]);
        api.admin(&gateway, "POST", "/api/upstreams", keyed);
        assert_eq!(api.send("POST", &messages, &talk, ask("scope-api-model", "scope-deny")).0, 400);
        let keyed_row = detail("scope-api-model", 1);
        assert_eq!(keyed_row["tries"][0]["rule"]["key"], "rule.42", "{keyed_row}");
        assert_ne!(keyed_row["tries"][0]["account_id"].as_u64(), Some(claude), "{keyed_row}");
        // Codex 登录账号收到同一句话也不命中。
        let before = seen.lock().expect("lock").len();
        let late = json!({"model": "gpt-6-sol", "stream": true, "input": "scope-deny"}).to_string();
        assert_eq!(api.send("POST", &responses, &talk, late).0, 400);
        {
            let seen = seen.lock().expect("lock");
            let paths: Vec<_> = seen[before..].iter().map(|s| s.path.as_str()).collect();
            assert_eq!(paths, ["/codex/v1/responses"]);
        }
        // 这个模型还有别的记录，按这次回的状态码找，免得拿到上一条。
        let deadline = Instant::now() + Duration::from_secs(5);
        let codex_row = loop {
            let items = api.admin(&gateway, "GET", "/api/requests?model=gpt-6-sol", json!(null));
            let rows = items["items"].as_array().expect("requests");
            if let Some(row) = rows.iter().find(|r| r["status"] == 400) {
                break api.admin(&gateway, "GET", &format!("/api/requests/{}", row["id"]), json!(null));
            }
            assert!(Instant::now() < deadline, "请求没有入账：{items}");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(codex_row["tries"][0]["rule"]["key"], "rule.42", "{codex_row}");
    }

    for (field, value) in [
        ("stream_header_after", 1),
        ("stream_keepalive", 1),
        ("stream_preamble_idle", 3),
        ("stream_progress_timeout", 4),
        ("max_same_channel_retries", 0),
    ] {
        api.set(&gateway, &format!("/server/{field}"), &json!(value));
    }
    let waiting = api.rt.block_on(TcpListener::bind("127.0.0.1:0")).expect("waiting upstream");
    let waiting_addr = waiting.local_addr().expect("waiting address");
    let release = Arc::new(Notify::new());
    let close = release.clone();
    let created_sent = Arc::new(AtomicBool::new(false));
    let sent_created = created_sent.clone();
    let waiting = api.rt.spawn(async move {
        let mut cases = ["early-cut", "early-stall"].into_iter().peekable();
        while cases.peek().is_some() {
            let (socket, _) = waiting.accept().await.expect("waiting request");
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.expect("request line");
            let request = std::mem::take(&mut line);
            let mut length = None;
            loop {
                line.clear();
                let read = socket.read_line(&mut line).await.expect("request headers");
                assert_ne!(read, 0, "upstream request headers closed");
                if line == "\r\n" {
                    break;
                }
                let (key, value) = line.split_once(':').expect("request header");
                if key.eq_ignore_ascii_case("content-length") {
                    length = Some(value.trim().parse::<usize>().expect("content length"));
                }
            }
            // 预热和查余额什么时候来不一定，都不算这里要测的请求。
            if !request.starts_with("POST ") {
                socket.get_mut().write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                    .await.expect("reply to warmup or usage");
                continue;
            }
            let name = cases.next().expect("response case");
            assert_eq!(request, format!("POST /{name}/v1/responses HTTP/1.1\r\n"));
            let mut body = vec![0; length.expect("content length")];
            socket.read_exact(&mut body).await.expect("request body");
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{CREATED}\r\n",
                CREATED.len()
            );
            socket.get_mut().write_all(head.as_bytes()).await.expect("write created");
            sent_created.store(true, Ordering::Release);
            close.notified().await;
            if name == "early-cut" {
                // 省略终止块，模拟上游回 200 后意外断开。
                socket.get_mut().shutdown().await.expect("disconnect");
            }
        }
    });
    let channels = [
        ("early-cut", format!("http://{waiting_addr}/early-cut/v1"), "early-retry-model"),
        ("early-answer", format!("{mock}/early-answer/v1"), "early-retry-model"),
        ("early-stall", format!("http://{waiting_addr}/early-stall/v1"), "early-stall-model"),
    ].map(|(name, prefix, model)| {
        let mut one = channel(prefix);
        one["name"] = json!(name);
        one["key"] = json!(format!("sk-{name}-fixture"));
        one["discovery"]["models"] = json!([model]);
        one["discovery"]["endpoints"][0]["protocol"] = json!("responses");
        api.admin(&gateway, "POST", "/api/upstreams", one)
    });
    for model in ["early-retry-model", "early-stall-model"] {
        let request = Request::builder().method(Method::POST).uri(responses.as_str())
            .header("authorization", bearer.as_str())
            .header("content-type", "application/json")
            .header("user-agent", "codex-test")
            .body(Bytes::from(json!({"model": model, "stream": true, "input": "hi"}).to_string()).into())
            .expect("responses request");
        api.rt.block_on(async {
            let response = tokio::time::timeout(Duration::from_secs(2), api.client.request(request))
                .await.expect("early response headers").expect("responses");
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["content-type"], "text/event-stream");
            assert!(created_sent.swap(false, Ordering::AcqRel), "upstream did not send response.created first");
            let mut body = response.into_body();
            let ping = tokio::time::timeout(Duration::from_secs(1), body.frame())
                .await.expect("early keepalive").expect("keepalive frame").expect("read keepalive");
            assert_eq!(ping.into_data().expect("keepalive data"), KEEPALIVE.as_bytes());
            if model == "early-retry-model" {
                release.notify_one();
            }
            let bytes = tokio::time::timeout(Duration::from_secs(4), body.collect())
                .await.expect("stream terminates").expect("read stream").to_bytes();
            if model == "early-retry-model" {
                assert_eq!(bytes, ANSWER.as_bytes());
            } else {
                let stream = std::str::from_utf8(&bytes).expect("SSE");
                assert!(stream.starts_with(KEEPALIVE), "{stream}");
                assert!(stream.contains("event: response.failed\n"), "{stream}");
                release.notify_one();
            }
        });
    }
    api.rt.block_on(async { tokio::time::timeout(Duration::from_secs(1), waiting).await })
        .expect("upstream connections closed").expect("waiting upstream task");
    let deadline = Instant::now() + Duration::from_secs(5);
    let detail = loop {
        let items = api.admin(&gateway, "GET", "/api/requests?model=early-retry-model", json!(null));
        let records = items["items"].as_array().expect("requests");
        if let [row] = records.as_slice() {
            assert_eq!(row["attempts"], 2);
            break api.admin(&gateway, "GET", &format!("/api/requests/{}", row["id"]), json!(null));
        }
        assert!(records.is_empty() && Instant::now() < deadline, "{items}");
        std::thread::sleep(Duration::from_millis(20));
    };
    let tries = detail["tries"].as_array().expect("attempts");
    assert_eq!(tries.len(), 2);
    assert_eq!(tries[0]["channel_id"], channels[0]["id"]);
    assert_eq!(tries[0]["status"], 200);
    let reason = tries[0]["error"]["key"].as_str();
    assert!(matches!(reason, Some("attempt.stream_broken" | "attempt.reply_closed")), "{detail}");
    assert_eq!(tries[1]["channel_id"], channels[1]["id"]);
    assert_eq!(tries[0]["account_id"], channels[0]["accounts"]["added"][0]);
    assert_eq!(tries[1]["account_id"], channels[1]["accounts"]["added"][0]);
    assert_ne!(tries[0]["account_id"], tries[1]["account_id"]);
    assert_eq!(tries[1]["usage"]["output"], 1);
    let failed_bill = &detail["bill"][0];
    assert_eq!(failed_bill["seq"], 1);
    assert_eq!(failed_bill["state"], "unknown", "{detail}");
    assert_eq!(failed_bill.get("usd"), Some(&Value::Null), "{detail}");

    // 第一帧就是明确错误，随后 EOF。直通与跨协议都不能误判成断流或空答重发。
    let mut errors = channel(format!("{mock}/errors/v1"));
    errors["key"] = json!("sk-errors-fixture");
    errors["discovery"]["models"] = json!(["chat-error-model"]);
    errors["discovery"]["endpoints"][0]["protocol"] = json!("chat");
    api.admin(&gateway, "POST", "/api/upstreams", errors);
    let chat = messages.replace("/messages", "/chat/completions");
    for (kind, stream, url) in [("object", true, &chat), ("named", true, &chat), ("detail", false, &messages), ("valid", false, &chat)] {
        let ask = json!({"model":"chat-error-model", "stream":stream, "max_tokens":32,
            "messages":[{"role":"user","content":kind}]});
        let (status, bytes) = api.send("POST", url, &[("authorization", bearer.as_str())], ask.to_string());
        let text = String::from_utf8_lossy(&bytes);
        if kind == "valid" {
            assert_eq!(status, 200, "{text}");
            assert!(text.contains("valid"), "{text}");
        } else {
            assert!(text.contains(&format!("{kind} rejected")), "{status}: {text}");
        }
    }
    assert_eq!(seen.lock().unwrap().iter().filter(|s| s.path == "/errors/v1/chat/completions").count(), 4);

    gateway.shutdown();
    for secret in [CANARY, UNSEEN, "sk-upstream-good", "sk-upstream-bad", "marble", key.as_str()] {
        assert!(!contains(&dir, secret.as_bytes()), "{secret} 落盘了");
    }
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
