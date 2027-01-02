use std::convert::Infallible;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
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
/// 账号自定义头的值，按密钥对待。
const ACCOUNT_HEADER: &str = "tok-custom-header-7f3a9c1e";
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

/// 假上游每种回复用官方 zstd 压好的样本，在 zstd.txt 里一行一段：原文的 FNV-1a，再是 base64。隔一段换一种帧头和校验和。
fn zstd(plain: &[u8]) -> Vec<u8> {
    let hash = plain.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
    let name = format!("{hash:016x} ");
    let sample = include_str!("zstd.txt").lines().find_map(|line| line.strip_prefix(name.as_str()));
    let sample = sample.unwrap_or_else(|| panic!("zstd.txt 里没有这段回复：{}", String::from_utf8_lossy(plain)));
    STANDARD.decode(sample).expect("base64")
}

async fn interrupt_upstream(upgraded: hyper::upgrade::OnUpgrade) {
    use base::forward::ws::{Decoder, TEXT, pack};
    let mut io = TokioIo::new(upgraded.await.unwrap());
    let mut decoder = Decoder::default();
    decoder.masked = true;
    let mut buffer = [0; 4096];
    loop {
        let size = io.read(&mut buffer).await.unwrap();
        assert_ne!(size, 0);
        let mut frames = bytes::BytesMut::new();
        let mut stopped = false;
        decoder.decode(&buffer[..size], &mut |opcode, data| {
            assert_eq!(opcode, TEXT);
            let event: Value = serde_json::from_slice(data).unwrap();
            if event["type"] == "response.create" {
                assert!(data.starts_with(br#"{"type":"response.create","#));
                for line in ANSWER.lines().filter_map(|line| line.strip_prefix("data: ")).take(2) {
                    pack(&mut frames, true, TEXT, line.as_bytes(), false)?;
                }
            } else {
                assert_eq!(event, json!({"type":"response.interrupt","mode":"discard_partial_items","response_id":"resp_answer"}));
                let cancelled = br#"{"type":"response.cancelled","response":{"id":"resp_answer","status":"cancelled","output":[]}}"#;
                pack(&mut frames, true, TEXT, cancelled, false)?;
                stopped = true;
            }
            Ok(())
        }).unwrap();
        io.write_all(&frames).await.unwrap();
        if stopped { return; }
    }
}

async fn upstream(seen: Arc<Mutex<Vec<Seen>>>, listener: TcpListener, gate: Gate, response_id: &'static str) {
    loop {
        let (stream, _) = listener.accept().await.expect("accept");
        let (seen, gate) = (seen.clone(), gate.clone());
        tokio::spawn(async move {
            let service = service_fn(move |mut request: Request<Incoming>| {
                let (seen, gate) = (seen.clone(), gate.clone());
                async move {
                    if request.uri().path() == "/interrupt/v1/responses"
                        && let Some(key) = request.headers().get("sec-websocket-key").and_then(|key| key.to_str().ok())
                    {
                        let accept = base::forward::ws::accept_key(key);
                        tokio::spawn(interrupt_upstream(hyper::upgrade::on(&mut request)));
                        return Ok(Response::builder().status(101).header("connection", "upgrade")
                            .header("upgrade", "websocket").header("sec-websocket-accept", accept)
                            .body(Full::new(Bytes::new())).unwrap());
                    }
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
                    } else if path == "/chat-compact/v1/chat/completions" {
                        let compact = body.windows(b"compact-chat-source".len()).any(|part| part == b"compact-chat-source");
                        let content = if compact { "synthetic chat summary" } else { "ordinary chat answer" };
                        let ask: Value = serde_json::from_slice(&body).expect("chat request");
                        let streamed = ask["stream"].as_bool() == Some(true);
                        let (mime, payload) = if streamed {
                            let chunks = [
                                json!({"id":"chat-compact-1", "object":"chat.completion.chunk",
                                    "choices":[{"index":0,"delta":{"role":"assistant","content":content},"finish_reason":null}]}),
                                json!({"id":"chat-compact-1", "object":"chat.completion.chunk",
                                    "choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
                                json!({"id":"chat-compact-1", "object":"chat.completion.chunk",
                                    "choices":[],
                                    "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}}),
                            ];
                            let mut reply = chunks.iter().map(|chunk| format!("data: {chunk}\n\n")).collect::<String>();
                            reply.push_str("data: [DONE]\n\n");
                            ("text/event-stream", reply)
                        } else {
                            ("application/json", json!({
                                "id":"chat-compact-1", "object":"chat.completion", "model":"chat-compact",
                                "choices":[{"index":0,"message":{"role":"assistant","content":content},"finish_reason":"stop"}],
                                "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10},
                            }).to_string())
                        };
                        *response.body_mut() = Full::new(Bytes::from(payload));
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
                    } else if path.starts_with("/conflict/") {
                        *response.status_mut() = hyper::StatusCode::CONFLICT;
                        *response.body_mut() = Full::new(Bytes::from_static(br#"{"error":{"message":"conflict"}}"#));
                    } else if path == "/refusal/v1/messages" {
                        let reply = SSE.replace(r#""stop_reason":"end_turn""#, r#""stop_reason":"refusal","stop_details":{"type":"refusal","explanation":"synthetic refusal"}"#);
                        *response.body_mut() = Full::new(reply.into());
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    } else if path == "/compacted/v1/messages" {
                        // 按需压缩整块在开始事件里，阈值压缩是一段增量。
                        let summary = if body.windows(13).any(|w| w == br#""compaction":"#) {
                            r#"{"type":"content_block_start","index":0,"content_block":{"type":"compaction","content":"recap","signature":"sealed"}}"#
                        } else {
                            r#"{"type":"content_block_delta","index":0,"delta":{"type":"compaction_delta","content":"recap"}}"#
                        };
                        let reply = SSE.replace("end_turn", "compaction")
                            .replace(r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}"#, summary);
                        *response.body_mut() = Full::new(reply.into());
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    } else if path.starts_with("/blank-") {
                        // 没有内容的回复。前两种跑过压缩但没写出摘要，最后一种只是空的。
                        let ask: Value = serde_json::from_slice(&body).expect("json");
                        let kind = ask["messages"][0]["content"].as_str().expect("text");
                        let round = if kind == "plain" { "message" } else { "compaction" };
                        let usage = json!({"input_tokens": 0, "output_tokens": 0,
                            "iterations": [{"type": round, "input_tokens": 144, "output_tokens": 276}]});
                        let (mime, reply) = if kind == "sse" {
                            let start = json!({"type": "message_start", "message": {"model": "real-model"}});
                            let delta = json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}, "usage": usage});
                            let stop = json!({"type": "message_stop"});
                            ("text/event-stream", [start, delta, stop].map(|event| format!("data: {event}\n\n")).concat())
                        } else {
                            ("application/json", json!({"type": "message", "role": "assistant", "model": "real-model",
                                "content": [], "stop_reason": "max_tokens", "usage": usage}).to_string())
                        };
                        *response.body_mut() = Full::new(reply.into());
                        response.headers_mut().insert("content-type", mime.parse().expect("header"));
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
                    } else if path == "/early-answer/v1/responses" && body.windows(b"\"previous_response_id\"".len()).any(|v| v == b"\"previous_response_id\"") {
                        *response.status_mut() = hyper::StatusCode::BAD_REQUEST;
                        *response.body_mut() = Full::new(Bytes::from_static(br#"{"error":{"code":"previous_response_not_found","message":"Missing continuation"}}"#));
                    } else if path == "/early-answer/v1/responses" && body.windows(12).any(|v| v == br#""bad-prompt""#) {
                        *response.status_mut() = hyper::StatusCode::BAD_REQUEST;
                        *response.body_mut() = Full::new(Bytes::from_static(br#"{"error":{"code":"invalid_input","message":"Bad input"}}"#));
                    } else if path == "/early-answer/v1/responses" {
                        *response.body_mut() = Full::new(Bytes::from_static(ANSWER.as_bytes()));
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    } else if path == "/drain/v1/messages" && body.windows(7).any(|w| w == br#""drain""#) {
                        // 前两个账号限流，第三个余额不足。
                        if parts.headers["authorization"] == "Bearer sk-drain-3" {
                            *response.status_mut() = hyper::StatusCode::BAD_REQUEST;
                            *response.body_mut() = Full::new(Bytes::from_static(br#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API."}}"#));
                        } else {
                            *response.status_mut() = hyper::StatusCode::TOO_MANY_REQUESTS;
                            response.headers_mut().insert("retry-after", "3600".parse().expect("header"));
                        }
                    } else if path == "/drain/v1/messages" {
                        let reply = SSE.replace(r#""text":"hi""#, r#""text":"synthetic summary""#);
                        *response.body_mut() = Full::new(Bytes::from(reply));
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
                    } else if path == "/bad-summary/v1/responses" {
                        let bad = r#""object":"response","created_at":null,"status":"completed""#;
                        let reply = ANSWER.replace(r#""object":"response","status":"completed""#, bad);
                        *response.body_mut() = Full::new(reply.into());
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    } else if path.ends_with("/responses")
                        && body.windows(29).any(|w| w == br#"context checkpoint compaction"#)
                    {
                        *response.body_mut() = Full::new(Bytes::from_static(ANSWER.as_bytes()));
                        response.headers_mut().insert("content-type", "text/event-stream".parse().expect("header"));
                    } else if path.starts_with("/unknown-compact/")
                        && body.windows(b"compaction_trigger".len()).any(|w| w == b"compaction_trigger")
                    {
                        *response.status_mut() = hyper::StatusCode::NOT_FOUND;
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
                        head.headers.insert("content-encoding", "zstd".parse().expect("header"));
                        response = Response::from_parts(head, Full::new(zstd(&body).into()));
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
            let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).with_upgrades().await;
        });
    }
}

#[cfg(feature = "translate")]
fn sha1(data: &[u8]) -> [u8; 20] {
    #[link(name = "bcrypt", kind = "raw-dylib")]
    unsafe extern "system" {
        fn BCryptHash(
            algorithm: usize, secret: *const u8, secret_size: u32, input: *const u8, input_size: u32, output: *mut u8,
            output_size: u32,
        ) -> i32;
    }
    /// 系统预留的 SHA-1 句柄，不用先打开算法。
    const BCRYPT_SHA1_ALG_HANDLE: usize = 0x31;
    let mut out = [0u8; 20];
    let (input, size) = (data.as_ptr(), data.len() as u32);
    let status = unsafe { BCryptHash(BCRYPT_SHA1_ALG_HANDLE, std::ptr::null(), 0, input, size, out.as_mut_ptr(), 20) };
    assert_eq!(status, 0, "BCryptHash");
    out
}

/// 每一步都由测试放行的上游。`Some` 是一段流或一条 WebSocket 消息，`None` 收尾，再接下一个请求。
#[cfg(feature = "translate")]
async fn staged(listener: TcpListener, mut steps: tokio::sync::mpsc::UnboundedReceiver<Option<&'static str>>) {
    loop {
        let (socket, _) = listener.accept().await.expect("staged request");
        let mut socket = BufReader::new(socket);
        let (mut line, mut length, mut post, mut accept) = (String::new(), 0, None, None);
        while socket.read_line(&mut line).await.unwrap_or(0) > 2 {
            post.get_or_insert(line.starts_with("POST "));
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().expect("content length");
            } else if let Some((name, key)) = line.split_once(':')
                && name.eq_ignore_ascii_case("sec-websocket-key")
            {
                let text = format!("{}258EAFA5-E914-47DA-95CA-C5AB0DC85B11", key.trim());
                accept = Some(STANDARD.encode(sha1(text.as_bytes())));
            }
            line.clear();
        }
        if let Some(accept) = accept {
            let head = format!("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
            socket.get_mut().write_all(head.as_bytes()).await.expect("staged handshake");
            socket.read_u8().await.expect("staged message");
            while let Some(Some(text)) = steps.recv().await {
                let length = u16::try_from(text.len()).expect("short message").to_be_bytes();
                let frame = [&[0x81, 126][..], &length, text.as_bytes()].concat();
                socket.get_mut().write_all(&frame).await.expect("staged frame");
            }
            continue;
        }
        // 预热和查余额什么时候来不一定。
        if post != Some(true) {
            let _ = socket.get_mut().write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").await;
            continue;
        }
        socket.read_exact(&mut vec![0; length]).await.expect("staged body");
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n";
        socket.get_mut().write_all(head.as_bytes()).await.expect("staged head");
        while let Some(Some(text)) = steps.recv().await {
            // 客户端取消后网关已经断开，写不出去是正常的。
            let _ = socket.get_mut().write_all(format!("{:x}\r\n{text}\r\n", text.len()).as_bytes()).await;
        }
        let _ = socket.get_mut().write_all(b"0\r\n\r\n").await;
    }
}

/// 一直读到出现这段字。
#[cfg(feature = "translate")]
async fn until(body: &mut Incoming, needle: &str) {
    let mut text = String::new();
    while !text.contains(needle) {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame()).await.expect("in time");
        let data = frame.unwrap_or_else(|| panic!("没等到 {needle}：{text}")).expect("frame").into_data().expect("data");
        text.push_str(std::str::from_utf8(&data).expect("SSE"));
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
fn responses_inbound_websocket() {
    let url = "https://relay.example/v1/responses";
    let mut cookies = hyper::HeaderMap::new();
    cookies.append("set-cookie", "__oailb=test-route; Secure; Path=/v1".parse().unwrap());
    cookies.append("set-cookie", "other=test-ignore".parse().unwrap());
    let mut request = hyper::HeaderMap::new();
    assert!(base::forward::references::Affinity::capture(url, &request, &cookies).is_none());
    request.insert("authorization", "Bearer fixture-a".parse().unwrap());
    let pin = base::forward::references::Affinity::capture(url, &request, &cookies).unwrap();
    assert_eq!(pin.cookie(&url.parse().unwrap(), &request).unwrap(), "__oailb=test-route");
    for foreign in ["https://other.example/v1/responses", "https://relay.example/other", "http://relay.example/v1/responses", "https://relay.example/v1/responses?tenant=other"] {
        assert!(pin.cookie(&foreign.parse().unwrap(), &request).is_none());
    }
    request.insert("authorization", "Bearer fixture-b".parse().unwrap());
    assert!(pin.cookie(&url.parse().unwrap(), &request).is_none());
    request.append("authorization", "Bearer fixture-a".parse().unwrap());
    assert!(base::forward::references::Affinity::capture(url, &request, &cookies).is_none());
    request.insert("authorization", "Bearer fixture-a".parse().unwrap());
    cookies.append("set-cookie", "__oailb=test-conflict".parse().unwrap());
    assert!(base::forward::references::Affinity::capture(url, &request, &cookies).is_none());
    for (url, official) in [
        ("https://api.openai.com/v1/responses", true),
        ("https://API.OPENAI.COM.:443/v1/responses/?x=1", true),
        ("https://api.openai.com.example/v1/responses", false),
        ("https://api.openai.com:8443/v1/responses", false),
        ("https://api.openai.com/custom/responses", false),
    ] {
        assert_eq!(base::forward::ws::official_responses_endpoint(&url.parse().unwrap()), official, "{url}");
    }
    use tokio::net::TcpStream;
    use tokio::time::timeout;

    async fn connect(address: &str, key: &str) -> (String, BufReader<TcpStream>) {
        let mut socket = BufReader::new(TcpStream::connect(address).await.expect("connect"));
        let request = format!("GET /v1/responses HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {key}\r\nSession-Id: flow-session\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n");
        socket.get_mut().write_all(request.as_bytes()).await.expect("handshake");
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            assert_ne!(socket.read_line(&mut line).await.expect("handshake line"), 0);
            if line == "\r\n" { break; }
            headers.push_str(&line);
        }
        (headers, socket)
    }

    fn masked(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = bytes::BytesMut::new();
        base::forward::ws::pack(&mut frame, true, opcode, payload, true).expect("pack WebSocket frame");
        frame.to_vec()
    }

    async fn read(socket: &mut BufReader<TcpStream>) -> (u8, Vec<u8>) {
        let opcode = socket.read_u8().await.expect("opcode");
        let size = match socket.read_u8().await.expect("length") {
            126 => socket.read_u16().await.expect("extended length") as usize,
            127.. => panic!("unexpected frame length"),
            len => usize::from(len),
        };
        let mut payload = vec![0; size];
        socket.read_exact(&mut payload).await.expect("payload");
        (opcode, payload)
    }

    let api = Api { rt: Runtime::new().expect("runtime"), client: http_client() };
    let listener = api.rt.block_on(TcpListener::bind("127.0.0.1:0")).expect("bind upstream");
    let upstream_address = listener.local_addr().expect("upstream address");
    let seen = Arc::new(Mutex::new(Vec::new()));
    api.rt.spawn(upstream(seen.clone(), listener, Gate::default(), "unused"));
    let dir = std::env::temp_dir().join(format!("elainahub-responses-ws-{}", std::process::id()));
    let gateway = start(&dir);
    let mut responses = channel(format!("http://{upstream_address}/early-answer/v1"));
    responses["discovery"]["endpoints"][0]["protocol"] = json!("responses");
    api.admin(&gateway, "POST", "/api/upstreams", responses);
    let mut native = channel(format!("http://{upstream_address}/interrupt/v1"));
    native["websocket"] = json!(true);
    native["discovery"]["models"] = json!(["interrupt-model"]);
    native["discovery"]["endpoints"][0]["protocol"] = json!("responses");
    api.admin(&gateway, "POST", "/api/upstreams", native);
    let key = api.admin(&gateway, "GET", "/api/clients/default/key", json!(null))["key"]
        .as_str().expect("key").to_owned();
    let mut drain = channel(format!("http://{upstream_address}/drain/v1"));
    drain["key"] = json!("sk-drain-1\nsk-drain-2\nsk-drain-3");
    drain["discovery"]["models"] = json!(["claude-summary"]);
    drain["discovery"]["endpoints"][0]["protocol"] = json!("messages");
    let drain = api.admin(&gateway, "POST", "/api/upstreams", drain);
    let accounts = drain["accounts"]["added"].as_array().expect("accounts").clone();
    for (at, account) in accounts.iter().enumerate() {
        api.set(&gateway, &format!("/upstream/{}/account/{account}/priority", drain["id"]), &json!(at + 1));
    }
    api.set(&gateway, &format!("/upstream/{}/aliases", drain["id"]), &json!({"pi-summary": "claude-summary"}));
    let url = gateway.url();
    let (base, token) = url.split_once("/#t=").expect("url");
    let address = base.trim_start_matches("http://");
    let (first, resent) = api.rt.block_on(async {
        timeout(Duration::from_secs(10), async {
            let (denied, _) = connect(address, "invalid").await;
            assert!(denied.starts_with("HTTP/1.1 401 "), "{denied}");
            let (handshake, mut socket) = connect(address, &key).await;
            assert!(handshake.starts_with("HTTP/1.1 101 "), "{handshake}");
            assert!(handshake.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "{handshake}");
            socket.get_mut().write_all(&masked(9, b"ping")).await.expect("ping");
            assert_eq!(read(&mut socket).await, (0x8a, b"ping".to_vec()));

            for (payload, code) in [
                (&b"{"[..], "invalid_json"),
                (&br#"{"type":"response.create","stream":false}"#[..], "invalid_stream"),
            ] {
                socket.get_mut().write_all(&masked(1, payload)).await.expect("send invalid");
                let (opcode, payload) = read(&mut socket).await;
                assert_eq!(opcode, 0x81);
                let error: Value = serde_json::from_slice(&payload).expect("error event");
                assert_eq!(error["type"], "error");
                assert_eq!(error["status"], 400);
                assert_eq!(error["error"]["code"], code);
            }

            let interrupt = masked(1, br#"{"type":"response.interrupt","mode":"discard_partial_items","response_id":"unknown"}"#);
            socket.get_mut().write_all(&interrupt).await.expect("interrupt");
            let (_, bytes) = read(&mut socket).await;
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"type":"response.interrupt.failed","response_id":"unknown"}));

            let start = masked(1, br#"{"type":"response.create","model":"interrupt-model","input":"test"}"#);
            socket.get_mut().write_all(&start).await.unwrap();
            for kind in ["response.created", "response.output_text.delta"] {
                let (_, bytes) = read(&mut socket).await;
                assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["type"], kind);
            }
            let stop = masked(1, br#"{"type":"response.interrupt","mode":"discard_partial_items","response_id":"resp_answer"}"#);
            socket.get_mut().write_all(&stop).await.unwrap();
            let (_, bytes) = read(&mut socket).await;
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["type"], "response.cancelled");

            let one = masked(1, br#"{"type":"response.create","model":"real-model","input":"one"}"#);
            let two = masked(1, br#"{"type":"response.create","model":"real-model","input":"two","stream":true}"#);
            socket.get_mut().write_all(&[one, two].concat()).await.expect("send two turns");
            for _ in 0..2 {
                for kind in ["response.created", "response.output_text.delta", "response.completed"] {
                    let (opcode, payload) = read(&mut socket).await;
                    assert_eq!(opcode, 0x81);
                    let event: Value = serde_json::from_slice(&payload).expect("Responses event");
                    assert_eq!(event["type"], kind);
                }
            }
            let follow = br#"{"type":"response.create","model":"real-model","input":"three","previous_response_id":"resp_answer"}"#;
            socket.get_mut().write_all(&masked(1, follow)).await.expect("continue");
            for kind in ["response.created", "response.output_text.delta", "response.completed"] {
                let (_, bytes) = read(&mut socket).await;
                assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["type"], kind);
            }
            let bad = masked(1, br#"{"type":"response.create","model":"real-model","input":"bad-prompt"}"#);
            socket.get_mut().write_all(&bad).await.expect("send rejected prompt");
            let (_, bytes) = read(&mut socket).await;
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["status"], 400);
            // Pi 的 Responses 摘要请求经真实网关转到 Claude Messages。前三个账号（429、429、余额不足）
            // 都失败时仍回 429，账号恢复后同一会话照常拿到摘要。
            let pi_summary = |input: &str| json!({
                "model": "pi-summary", "stream": true,
                "input": [
                    {"role": "developer", "content": [{"type": "input_text",
                        "text": "You are a context summarization assistant. Preserve constraints."}]},
                    {"role": "user", "content": [{"type": "input_text", "text": input}]}
                ],
                "max_output_tokens": 12288,
                "prompt_cache_key": "pi-summary-session",
                "store": false,
                "tools": [{"type": "web_search"}],
                "reasoning": {"effort": "low", "summary": "auto"},
                "include": ["reasoning.encrypted_content", "web_search_call.action.sources"]
            });
            let ws_summary = |input: &str| {
                let mut body = pi_summary(input);
                body["type"] = json!("response.create");
                body.to_string()
            };
            let answer = |request: Request<_>| {
                let pending = api.client.request(request);
                async {
                    let response = pending.await.unwrap();
                    let status = response.status().as_u16();
                    let body = response.into_body().collect().await.unwrap().to_bytes();
                    (status, body)
                }
            };
            let http = |input: &str| Request::post(format!("http://{address}/v1/responses"))
                .header("authorization", format!("Bearer {key}"))
                .header("session-id", "flow-session")
                .header("content-type", "application/json")
                .body(Bytes::from(pi_summary(input).to_string()).into()).unwrap();
            let reset = |account: &Value| Request::post(format!("http://{address}/api/accounts/{account}/reset"))
                .header("host", address)
                .header("x-elaina-admin", token)
                .body(Bytes::new().into()).unwrap();
            // 限流过会儿能好，不能被最后一个账号的欠费 400 盖住，否则客户端不会重试。
            let refused = |request: Request<_>| {
                let pending = api.client.request(request);
                async {
                    let response = pending.await.unwrap();
                    assert_eq!(response.status(), 429);
                    let id = response.headers()["x-elaina-request-id"].to_str().unwrap().to_owned();
                    response.into_body().collect().await.unwrap();
                    id
                }
            };
            let first = refused(http("drain")).await;
            for account in &accounts {
                assert_eq!(answer(reset(account)).await.0, 200);
            }
            // 同一会话 15 秒内原样重发，旧记录并进新的这一行。
            let resent = refused(http("drain")).await;
            for account in &accounts {
                assert_eq!(answer(reset(account)).await.0, 200);
            }
            let (status, body) = answer(http("fine")).await;
            assert_eq!(status, 200);
            assert!(String::from_utf8_lossy(&body).contains("synthetic summary"), "{}", String::from_utf8_lossy(&body));
            let drain = ws_summary("drain");
            socket.get_mut().write_all(&masked(1, drain.as_bytes())).await.expect("drain");
            let (_, bytes) = read(&mut socket).await;
            let error: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(error["type"], "error");
            assert_eq!(error["status"], 429);
            for account in &accounts {
                assert_eq!(answer(reset(account)).await.0, 200);
            }
            let fine = ws_summary("fine");
            socket.get_mut().write_all(&masked(1, fine.as_bytes())).await.expect("recovered");
            let mut summary = String::new();
            loop {
                let (_, bytes) = read(&mut socket).await;
                let event: Value = serde_json::from_slice(&bytes).unwrap();
                match event["type"].as_str() {
                    Some("response.output_text.delta") => summary.push_str(event["delta"].as_str().unwrap()),
                    Some("response.completed") => break,
                    Some(_) => {}
                    None => panic!("响应事件没有 type：{event}"),
                }
            }
            assert_eq!(summary, "synthetic summary");
            socket.get_mut().write_all(&masked(8, &1000u16.to_be_bytes())).await.expect("close");
            assert_eq!(read(&mut socket).await, (0x88, 1000u16.to_be_bytes().to_vec()));
            (first, resent)
        }).await.expect("Responses WebSocket timed out")
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let items = api.admin(&gateway, "GET", "/api/requests?model=pi-summary", json!(null))["items"]
            .as_array().expect("Pi summary records").clone();
        if items.iter().any(|item| item["status"] == 200) && items.iter().any(|item| item["status"] == 429) {
            assert!(items.iter().all(|item| item["class"] == "compaction"), "{items:?}");
            assert!(items.iter().all(|item| item["upstream_model"] == "claude-summary"), "{items:?}");
            break;
        }
        assert!(Instant::now() < deadline, "Pi 摘要请求没有入账：{items:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    // WebSocket 那一轮的 drain 转出的正文和 HTTP 的逐字节相同，也算原样重发：链是 HTTP 两次加这一轮。
    // 按并进去的两个旧编号都搜到看得见的那一行，合计按整条链的原始请求算。
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let found: Vec<_> = [&first, &resent].iter().map(|id| {
            let rows = api.admin(&gateway, "GET", &format!("/api/requests?q={id}"), json!(null))["items"]
                .as_array().expect("rows").clone();
            let totals = api.admin(&gateway, "GET", &format!("/api/requests/totals?q={id}"), json!(null));
            (rows, [totals["count"].clone(), totals["failed"].clone(), totals["rows"].clone()])
        }).collect();
        if found.iter().all(|(rows, totals)| rows.len() == 1 && *totals == [json!(3), json!(3), json!(1)]) {
            assert_eq!(found[0].0[0]["id"], found[1].0[0]["id"]);
            break;
        }
        assert!(Instant::now() < deadline, "{found:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let seen = seen.lock().expect("seen");
    let requests: Vec<Value> = seen.iter().filter(|call| call.path == "/early-answer/v1/responses")
        .map(|call| {
            assert!(!call.headers.contains("sec-websocket-"));
            serde_json::from_str(&call.body).expect("upstream body")
        }).collect();
    assert_eq!(requests.len(), 5);
    // HTTP 两次、WebSocket 一次各是三次失败，HTTP 和 WebSocket 各有一次恢复后的成功，全部从 Responses 转到 Claude Messages。
    let summaries: Vec<_> = seen.iter().filter(|call| call.path == "/drain/v1/messages").collect();
    assert_eq!(summaries.len(), 11);
    assert_eq!(seen.iter().filter(|call| call.path == "/drain/v1/responses").count(), 0);
    for call in summaries {
        let body: Value = serde_json::from_str(&call.body).expect("Claude Messages body");
        assert_eq!(body["model"], "claude-summary", "{}", call.body);
        assert_eq!(body["max_tokens"], 12288, "{}", call.body);
        assert_eq!(body["metadata"]["user_id"], "pi-summary-session", "{}", call.body);
        assert!(body.get("thinking").is_some(), "{}", call.body);
        for field in ["tools", "tool_choice", "speed", "cache_control"] {
            assert!(body.get(field).is_none(), "{field}: {}", call.body);
        }
        assert_eq!(body["system"].as_array().map(Vec::len), Some(1), "{}", call.body);
        assert!(body["system"][0]["text"].as_str().is_some_and(|text| text.contains("Preserve constraints")),
            "{}", call.body);
        assert_eq!(body["messages"].as_array().map(Vec::len), Some(1), "{}", call.body);
        assert_eq!(body["messages"][0]["role"], "user", "{}", call.body);
        assert!(body["messages"][0]["content"][0]["text"].as_str()
            .is_some_and(|text| text == "drain" || text == "fine"), "{}", call.body);
        assert!(!call.body.contains("web_search"), "{}", call.body);
        assert!(!call.body.contains("Web search is unavailable"), "{}", call.body);
    }
    assert_eq!(requests[..2], [
        json!({"model":"real-model","input":"one","stream":true}),
        json!({"model":"real-model","input":"two","stream":true}),
    ]);
    assert_eq!(requests[2]["previous_response_id"], "resp_answer");
    assert!(requests[3].get("previous_response_id").is_none());
    assert_eq!(requests[3]["input"][0]["content"], "two");
    assert_eq!(requests[3]["input"][1]["content"][0]["text"], "hello");
    assert_eq!(requests[3]["input"][2]["content"], "three");
    drop(gateway);
    let _ = std::fs::remove_dir_all(dir);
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
    // 账号的自定义头：值进密钥库，接口只给遮住的；遮住的原样交回来不能盖掉真的值。
    let team = || {
        let state = api.admin(&gateway, "GET", "/api/state", json!(null));
        let channels = state["channels"].as_array().expect("channels");
        let channel = channels.iter().find(|c| c["id"] == second["id"]).expect("channel");
        let account = &channel["accounts"][0];
        assert!(!state.to_string().contains(ACCOUNT_HEADER), "{state}");
        (format!("upstream.{}.account.{}.headers", second["id"], account["id"]), account["headers"].clone())
    };
    let path = team().0;
    api.set(&gateway, &path, &json!({"x-team-token": ACCOUNT_HEADER}));
    let shown = team().1;
    api.set(&gateway, &path, &shown);
    let written = std::fs::read_to_string(dir.join("config.toml")).expect("config");
    assert!(written.contains("x-team-token") && !written.contains(ACCOUNT_HEADER), "{written}");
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
        assert!(good.headers.contains(ACCOUNT_HEADER), "{}", good.headers);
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
    // 请求的首字从收到请求算到交给客户端，含前三次失败；尝试的从它自己发送算起。
    let ms = |value: &Value| value.as_u64().unwrap_or_else(|| panic!("没有时间：{detail}"));
    assert!(tries[..3].iter().all(|t| t["ttft_ms"].is_null()), "{detail}");
    assert!(ms(&detail["ttft_ms"]) >= ms(&tries[3]["timing"]["first_content_ms"]), "{detail}");
    assert!(ms(&tries[3]["timing"]["sent_ms"]) >= ms(&tries[2]["timing"]["upstream_end_ms"]), "{detail}");
    assert_eq!(detail["first_text_ms"], detail["ttft_ms"], "{detail}");
    assert!(ms(&detail["duration_ms"]) >= ms(&detail["ttft_ms"]), "{detail}");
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
    assert!(shown.contains("x-team-token") && !shown.contains(ACCOUNT_HEADER), "{shown}");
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
    // 只有别家能接时，空的原生压缩触发项没有可摘要历史，不能得到一段普通回答：客户端会拿它替下整段对话。
    let responses = messages.replace("/messages", "/responses");
    {
        let mut one = channel(format!("{mock}/refusal/v1"));
        one["discovery"]["models"] = json!(["refusal-model"]);
        api.admin(&gateway, "POST", "/api/upstreams", one);
        let ask = json!({"model":"refusal-model", "stream":true, "input":"synthetic request",
            "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}],
            "tool_choice":{"type":"function","name":"lookup"}, "parallel_tool_calls":false});
        let (status, body) = api.send("POST", &responses, &headers, ask.to_string());
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let frames: Vec<Value> = std::str::from_utf8(&body).unwrap().lines().filter_map(|s| s.strip_prefix("data: "))
            .filter(|s| *s != "[DONE]").map(|s| serde_json::from_str(s).unwrap()).collect();
        let event = |kind: &str| frames.iter().find(|f| f["type"] == kind).expect("expected Responses event");
        let terminal = &event("response.incomplete")["response"];
        for snapshot in [&event("response.created")["response"], terminal] {
            for key in ["tools", "tool_choice", "parallel_tool_calls"] { assert_eq!(snapshot[key], ask[key]); }
        }
        let part = json!({"type":"refusal", "refusal":"synthetic refusal"});
        assert_eq!(event("response.refusal.delta")["delta"], part["refusal"]);
        assert_eq!(event("response.refusal.done")["refusal"], part["refusal"]);
        assert!(frames.iter().any(|f| f["type"] == "response.content_part.done" && f["part"] == part));
        assert_eq!(terminal["incomplete_details"]["reason"], "content_filter");
        assert_eq!(terminal["output"][0]["content"][0]["text"], "hi");
        assert_eq!(terminal["output"][1]["content"][0], part);
    }
    // Claude 原生压缩的流式回复只有一块摘要：原样交给客户端，算有内容，不记成空回复。
    {
        let mut one = channel(format!("{mock}/compacted/v1"));
        one["discovery"]["models"] = json!(["compacted-model"]);
        api.admin(&gateway, "POST", "/api/upstreams", one);
        for (key, value) in [
            ("compaction", json!({"type": "summarize"})),
            ("context_management", json!({"edits": [{"type": "compact_20260112"}]})),
        ] {
            let mut ask = json!({"model": "compacted-model", "max_tokens": 9, "stream": true,
                "messages": [{"role": "user", "content": "long talk"}]});
            ask[key] = value;
            let (status, body) = api.send("POST", &messages, &headers, ask.to_string());
            let body = String::from_utf8_lossy(&body);
            assert_eq!(status, 200, "{body}");
            assert!(body.contains(r#""content":"recap""#) && body.contains(r#""stop_reason":"compaction""#), "{body}");
            assert_eq!(body.contains(r#""signature":"sealed""#), key == "compaction", "{body}");
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let spent = loop {
            let spent: Vec<_> = api.records(&gateway).into_iter().filter(|r| r["model"] == "compacted-model").collect();
            if spent.len() == 2 || Instant::now() > deadline {
                break spent;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(spent.len(), 2, "{spent:?}");
        assert!(spent.iter().all(|r| r["ttft_ms"].is_number()), "{spent:?}");
    }
    // 开了空回复重试：压缩那一轮已经计费的不换渠道重发，普通空回复照旧换。三种都记成空回复，没有首字时间。
    {
        for name in ["blank-one", "blank-two"] {
            let mut one = channel(format!("{mock}/{name}/v1"));
            one["discovery"]["models"] = json!(["blank-model"]);
            api.admin(&gateway, "POST", "/api/upstreams", one);
        }
        api.set(&gateway, "/server/retry_empty", &json!(true));
        for (kind, sends) in [("json", 1), ("sse", 1), ("plain", 2)] {
            let before = seen.lock().expect("lock").len();
            let ask = json!({"model": "blank-model", "max_tokens": 9, "messages": [{"role": "user", "content": kind}]});
            let (status, body) = api.send("POST", &messages, &headers, ask.to_string());
            assert_eq!(status, 200, "{kind}: {}", String::from_utf8_lossy(&body));
            assert_eq!(seen.lock().expect("lock").len() - before, sends, "{kind}");
        }
        api.set(&gateway, "/server/retry_empty", &json!(false));
        let deadline = Instant::now() + Duration::from_secs(5);
        let blank = loop {
            let all = api.admin(&gateway, "GET", "/api/requests?result=empty", json!(null));
            let blank: Vec<_> = all["items"].as_array().expect("items").iter()
                .filter(|r| r["model"] == "blank-model").cloned().collect();
            if blank.len() == 3 || Instant::now() > deadline {
                break blank;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(blank.len(), 3, "{blank:?}");
        assert!(blank.iter().all(|r| r["ttft_ms"].is_null()), "{blank:?}");
    }
    let trigger = json!({"model": "moved-model", "input": [{"type": "compaction_trigger"}]});
    let sent_before = seen.lock().expect("lock").len();
    let (status, body) = api.send("POST", &responses, &headers, trigger.to_string().into());
    assert_eq!(status, 400);
    assert!(String::from_utf8_lossy(&body).contains("压缩请求的 input 无效，无法转换为新格式"));
    assert_eq!(seen.lock().expect("lock").len(), sent_before);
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
    {
        use base::forward::compact::{open, restore, seal};
        use base::secrets::Secrets;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;

        const LIMIT: usize = 1024 * 1024;
        const PREFIX: &str = "elaina-compact-v1:";
        let secrets = Secrets::new().expect("secrets");
        let identity = b"downstream-a";
        let summary = "a".repeat(LIMIT);
        let sealed = seal(&summary, identity, &secrets).expect("seal");
        assert_eq!(open(&sealed, identity, &secrets).expect("open").as_deref(), Some(summary.as_str()));
        assert!(seal("", identity, &secrets).is_err());
        assert!(seal(&"a".repeat(LIMIT + 1), identity, &secrets).is_err());

        let sealed = seal("private summary", identity, &secrets).expect("seal");
        assert!(open(&sealed, b"downstream-b", &secrets).is_err());
        assert!(open(&sealed, identity, &Secrets::new().expect("secrets")).is_err());
        assert!(seal("private summary", b"", &secrets).is_err());
        assert!(open(&sealed, b"", &secrets).is_err());

        let encoded = sealed.strip_prefix(PREFIX).expect("prefix");
        let mut raw = URL_SAFE_NO_PAD.decode(encoded).expect("decode");
        *raw.last_mut().expect("tag") ^= 1;
        let damaged = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(raw));
        assert!(open(&damaged, identity, &secrets).is_err());
        let oversized_payload = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(vec![0; 28 + LIMIT + 1]));
        assert!(open(&oversized_payload, identity, &secrets).is_err());
        let oversized_value = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(vec![0; 28 + LIMIT + 2]));
        assert!(open(&oversized_value, identity, &secrets).is_err());
        assert_eq!(open("another-gateway:v1:opaque", identity, &secrets).expect("foreign"), None);

        let first = seal("first summary", identity, &secrets).expect("first");
        let second = seal("second summary", identity, &secrets).expect("second");
        let compaction = |value: &str| serde_json::to_string(&json!({"type":"compaction","encrypted_content":value})).expect("compaction");
        let entries = vec![
            r#"{"type":"message","role":"assistant","content":[{"type":"output_text","text":"before"}]}"#.to_owned(),
            compaction(&first),
            r#"{"type":"function_call","call_id":"call-1","name":"tool","arguments":"{}"}"#.to_owned(),
            compaction("foreign-capsule"),
            r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"between"}]}"#.to_owned(),
            compaction(&second),
            r#"{"type":"message","role":"assistant","content":[{"type":"output_text","text":"after"}]}"#.to_owned(),
        ];
        let input = format!(r#"{{"model":"gpt-5","input":[{}],"stream":true}}"#, entries.join(",")).into_bytes();
        let restored = restore(&input, identity, &secrets).expect("restore").expect("changed");
        let text = String::from_utf8(restored).expect("utf8");
        assert!(text.starts_with(r#"{"model":"gpt-5","input":["#));
        assert!(text.ends_with(r#"],"stream":true}"#));
        let preserved = [&entries[0], &entries[2], &entries[3], &entries[4], &entries[6]];
        let preserved_at: Vec<_> = preserved.iter().map(|item| text.find(item.as_str()).expect("preserved bytes")).collect();
        assert!(preserved_at.windows(2).all(|pair| pair[0] < pair[1]));
        let ordered = ["before", "first summary", "call-1", "foreign-capsule", "between", "second summary", "after"];
        let positions: Vec<_> = ordered.iter().map(|needle| text.find(needle).expect("ordered marker")).collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(!text.contains(&first) && !text.contains(&second));
        let parsed: Value = serde_json::from_str(&text).expect("json");
        let items = parsed["input"].as_array().expect("input array");
        assert_eq!(items.len(), 7);
        assert_eq!(items[1]["role"], "user");
        assert_eq!(items[1]["content"][0]["text"], "Context summary from earlier in this conversation:\nfirst summary");
        assert_eq!(items[3], json!({"type":"compaction","encrypted_content":"foreign-capsule"}));
        assert_eq!(items[5]["content"][0]["text"], "Context summary from earlier in this conversation:\nsecond summary");
        let failed = format!(r#"{{"model":"gpt-5","input":[{}]}}"#, compaction(&damaged)).into_bytes();
        assert!(restore(&failed, identity, &secrets).is_err());
    }
    // 预设明确只有生成接口时，旧压缩入口直接走一次显式摘要，不先盲打 /compact 或 trigger。
    let mut known = channel(format!("{mock}/known/v1"));
    known["channel"] = json!("deepseek");
    known["discovery"]["models"] = json!(["known-summary"]);
    known["discovery"]["endpoints"] = json!([{
        "protocol": "responses", "status": "yes", "prefix": format!("{mock}/known/v1"),
        "reason": {"key": "detect.manual", "args": {}}
    }]);
    api.admin(&gateway, "POST", "/api/upstreams", known);
    let before = seen.lock().expect("lock").len();
    let known_compact = json!({"model": "known-summary", "input": [{"role": "user", "content": "plain"}]});
    let (status, body) = api.send("POST", &format!("{responses}/compact"), &talk, known_compact.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let body: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(body["object"], "response.compaction");
    let known_item = body["output"][0].clone();
    let known_trigger = json!({"model": "known-summary", "stream": true,
        "input": [{"role": "user", "content": "plain"}, {"type": "compaction_trigger"}]});
    let (status, body) = api.send("POST", &responses, &talk, known_trigger.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert!(body.windows(19).any(|w| w == br#""type":"compaction""#));
    {
        let seen = seen.lock().expect("lock");
        let requests = &seen[before..];
        assert_eq!(requests.iter().map(|one| one.path.as_str()).collect::<Vec<_>>(),
            ["/known/v1/responses", "/known/v1/responses"]);
        for one in requests {
            assert!(one.body.contains("context checkpoint compaction"), "{}", one.body);
            assert!(!one.body.contains("compaction_trigger"), "{}", one.body);
        }
    }
    // 代写后的下一轮同协议直通 Responses、不走转换插件：上游收到展开后的普通历史，信封不能原样发出去。
    let before = seen.lock().expect("lock").len();
    let next_turn = json!({"model": "known-summary", "input": [known_item, {"role": "user", "content": "next question"}]});
    let (status, body) = api.send("POST", &responses, &talk, next_turn.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    {
        let seen = seen.lock().expect("lock");
        assert_eq!(seen.len() - before, 1);
        let sent = &seen[before];
        assert_eq!(sent.path, "/known/v1/responses");
        assert!(sent.body.contains("Context summary from earlier in this conversation:") && sent.body.contains("next question"), "{}", sent.body);
        assert!(!sent.body.contains("elaina-compact-v1:") && !sent.body.contains("encrypted_content"), "{}", sent.body);
    }
    // 摘要回复的形态不合规（created_at 是 null）：回 502 写明原因，不把上游回答当压缩结果交给客户端。
    let mut malformed = channel(format!("{mock}/bad-summary/v1"));
    malformed["channel"] = json!("deepseek");
    malformed["discovery"]["models"] = json!(["bad-summary"]);
    malformed["discovery"]["endpoints"] = json!([{
        "protocol": "responses", "status": "yes", "prefix": format!("{mock}/bad-summary/v1"),
        "reason": {"key": "detect.manual", "args": {}}
    }]);
    api.admin(&gateway, "POST", "/api/upstreams", malformed);
    let before = seen.lock().expect("lock").len();
    let bad_compact = json!({"model": "bad-summary", "input": [{"role": "user", "content": "plain"}]});
    let (status, body) = api.send("POST", &format!("{responses}/compact"), &talk, bad_compact.to_string());
    let shown = String::from_utf8_lossy(&body);
    assert_eq!(status, 502, "{shown}");
    assert!(!shown.contains("hello") && !shown.contains("resp_answer"), "{shown}");
    assert_eq!(seen.lock().expect("lock").len() - before, 1);
    // 旧 /compact 往只有 Messages 的渠道转换时，只能发送明确的摘要请求。
    let mut translated = channel(format!("{mock}/translated/v1"));
    translated["discovery"]["models"] = json!(["translated-summary"]);
    api.admin(&gateway, "POST", "/api/upstreams", translated);
    let before = seen.lock().expect("lock").len();
    // 历史以助手消息结尾：摘要要求要作为最后一条用户消息发出，不能让助手消息留在末尾被当成预填。
    let translated_compact = json!({"model": "translated-summary",
        "input": [{"role": "user", "content": "summarize this"}, {"role": "assistant", "content": "OK"}],
        "reasoning": {"effort": "low"}});
    let (status, body) = api.send("POST", &format!("{responses}/compact"), &talk, translated_compact.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let body: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(body["object"], "response.compaction");
    {
        let seen = seen.lock().expect("lock");
        let requests = &seen[before..];
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/translated/v1/messages");
        assert!(requests[0].body.contains("\"thinking\""), "{}", requests[0].body);
        assert!(requests[0].body.contains("context checkpoint compaction"), "{}", requests[0].body);
        assert!(!requests[0].body.contains("compaction_trigger"), "{}", requests[0].body);
        let sent: Value = serde_json::from_str(&requests[0].body).expect("json");
        let messages = sent["messages"].as_array().expect("messages");
        let [.., answer, ask] = messages.as_slice() else { panic!("{}", requests[0].body) };
        assert_eq!(answer["role"], "assistant", "{}", requests[0].body);
        assert_eq!(ask["role"], "user", "{}", requests[0].body);
        assert!(ask.to_string().contains("context checkpoint compaction"), "{}", requests[0].body);
    }
    // 渠道明确写 yes 时盖过 deepseek 预设的 no，保留旧接口失败后的原厂新式 fallback。
    let mut native = channel(format!("{mock}/native/v1"));
    native["channel"] = json!("deepseek");
    native["compact"] = json!("yes");
    native["discovery"]["models"] = json!(["native-summary"]);
    native["discovery"]["endpoints"] = json!([{
        "protocol": "responses", "status": "yes", "prefix": format!("{mock}/native/v1"),
        "reason": {"key": "detect.manual", "args": {}}
    }]);
    api.admin(&gateway, "POST", "/api/upstreams", native);
    let before = seen.lock().expect("lock").len();
    let native_compact = json!({"model": "native-summary", "input": [{"role": "user", "content": "keep"}]});
    let (status, body) = api.send("POST", &format!("{responses}/compact"), &talk, native_compact.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    {
        let seen = seen.lock().expect("lock");
        let requests = &seen[before..];
        assert_eq!(requests.iter().map(|one| one.path.as_str()).collect::<Vec<_>>(),
            ["/native/v1/responses/compact", "/native/v1/responses"]);
        assert!(requests[1].body.contains("compaction_trigger"), "{}", requests[1].body);
        assert!(!requests[1].body.contains("context checkpoint compaction"), "{}", requests[1].body);
    }
    // 未知 Responses 明确报不支持后，同账号只改一次显式摘要；后续直接走摘要。
    let mut unknown = channel(format!("{mock}/unknown-compact/v1"));
    unknown["discovery"]["models"] = json!(["unknown-summary"]);
    unknown["discovery"]["endpoints"] = json!([{
        "protocol": "responses", "status": "yes", "prefix": format!("{mock}/unknown-compact/v1"),
        "reason": {"key": "detect.manual", "args": {}}
    }]);
    api.admin(&gateway, "POST", "/api/upstreams", unknown);
    let before = seen.lock().expect("lock").len();
    let unknown_trigger = json!({"model": "unknown-summary", "stream": true,
        "input": [{"role": "user", "content": "keep"}, {"type": "compaction_trigger"}]});
    let (status, body) = api.send("POST", &responses, &talk, unknown_trigger.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    {
        let seen = seen.lock().expect("lock");
        let requests = &seen[before..];
        assert_eq!(requests.len(), 2);
        assert_eq!(requests.iter().map(|one| one.path.as_str()).collect::<Vec<_>>(),
            ["/unknown-compact/v1/responses", "/unknown-compact/v1/responses"]);
        let without_length = |one: &Seen| {
            let mut headers: Value = serde_json::from_str(&one.headers).expect("headers");
            headers.as_object_mut().expect("headers").remove("content-length");
            headers
        };
        assert_eq!(without_length(&requests[0]), without_length(&requests[1]));
        assert!(requests[0].body.contains("compaction_trigger"), "{}", requests[0].body);
        assert!(!requests[0].body.contains("context checkpoint compaction"), "{}", requests[0].body);
        assert!(requests[1].body.contains("context checkpoint compaction"), "{}", requests[1].body);
        assert!(!requests[1].body.contains("compaction_trigger"), "{}", requests[1].body);
    }
    let before = seen.lock().expect("lock").len();
    let (status, body) = api.send("POST", &responses, &talk, unknown_trigger.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    {
        let seen = seen.lock().expect("lock");
        assert_eq!(seen.len() - before, 1);
        assert!(seen[before].body.contains("context checkpoint compaction"), "{}", seen[before].body);
        assert!(!seen[before].body.contains("compaction_trigger"), "{}", seen[before].body);
    }
    // Pi 摘要直通 Responses 也不带工具和搜索，其余字段不变；普通请求不改。
    let mut pi = json!({"model": "unknown-summary", "stream": true, "max_output_tokens": 12288,
        "instructions": "You are a context summarization assistant. Preserve constraints.",
        "input": [{"role": "user", "content": "keep"}], "reasoning": {"effort": "low"},
        "include": ["reasoning.encrypted_content", "web_search_call.action.sources"],
        "tools": [{"type": "function", "name": "must-not-run", "parameters": {"type": "object"}}, {"type": "web_search"}],
        "tool_choice": "auto", "parallel_tool_calls": false});
    let mut ordinary = pi.clone();
    ordinary["instructions"] = json!("You are a helpful assistant.");
    let before = seen.lock().expect("lock").len();
    for ask in [&pi, &ordinary] {
        let (status, body) = api.send("POST", &responses, &talk, ask.to_string());
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    }
    for key in ["tools", "tool_choice", "parallel_tool_calls"] {
        pi.as_object_mut().expect("object").remove(key);
    }
    pi["include"] = json!(["reasoning.encrypted_content"]);
    {
        let seen = seen.lock().expect("lock");
        let sent: Vec<Value> = seen[before..].iter().map(|one| serde_json::from_str(&one.body).expect("body")).collect();
        assert_eq!(sent, [pi, ordinary]);
    }
    // 客户端自己用新写法：压成了原样给，没压成要报错。普通回答给出去，客户端会拿它替下整段对话。
    for (said, want) in [("sealed", 200), ("plain", 400)] {
        let input = json!([{"role": "user", "content": said}, {"type": "compaction_trigger"}]);
        let ask = json!({"model": "compact-model", "stream": true, "input": input});
        let (status, body) = api.send("POST", &responses, &talk, ask.to_string());
        assert_eq!(status, want, "{}", String::from_utf8_lossy(&body));
        assert_eq!(body == COMPACTED.as_bytes(), want == 200);
    }
    // 只有 Chat 时，V2 和旧接口都做一次无工具摘要。网关自己的信封只能在签发它的下游还原。
    let mut chat = channel(format!("{mock}/chat-compact/v1"));
    chat["discovery"]["models"] = json!(["chat-compact"]);
    chat["discovery"]["endpoints"][0]["protocol"] = json!("chat");
    api.admin(&gateway, "POST", "/api/upstreams", chat);
    api.admin(&gateway, "POST", "/api/clients", json!({"id":"compact-outsider", "models":["chat-compact"]}));
    let outsider = api.admin(&gateway, "GET", "/api/clients/compact-outsider/key", json!(null));
    let outsider = format!("Bearer {}", outsider["key"].as_str().expect("outsider key"));
    let compact_talk = [headers[0], ("session_id", "chat-compact")];
    let outsider_talk = [("authorization", outsider.as_str()), ("session_id", "chat-compact")];
    let before = seen.lock().expect("lock").len();
    let mut ask = json!({
        "model": "chat-compact", "stream": true,
        "input": [{"type":"message","role":"user","content":[{"type":"input_text","text":"compact-chat-source"}]}],
        "max_output_tokens": 12288,
        "tools": [{"type":"function","name":"must-not-run","parameters":{"type":"object"}}, {"type":"web_search"}],
        "tool_choice": {"type":"function","name":"must-not-run"}, "parallel_tool_calls": false,
        "reasoning": {"effort":"low", "summary":"auto"}, "text": {"format":{"type":"json_object"}},
        "service_tier": "priority", "include": ["reasoning.encrypted_content"],
        "truncation": "auto",
    });
    ask["input"].as_array_mut().expect("input").push(json!({"type":"compaction_trigger"}));
    let (status, body) = api.send("POST", &responses, &compact_talk, ask.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let text = std::str::from_utf8(&body).expect("summary stream");
    assert!(!text.contains("synthetic chat summary"), "{text}");
    let frames: Vec<Value> = text.lines().filter_map(|line| line.strip_prefix("data: "))
        .filter(|frame| *frame != "[DONE]").map(|frame| serde_json::from_str(frame).expect("event")).collect();
    for frame in &frames {
        if matches!(frame["type"].as_str(), Some("response.output_item.added" | "response.output_item.done")) {
            assert_eq!(frame["item"]["type"], "compaction", "{frame}");
        }
        if let Some(output) = frame.pointer("/response/output").and_then(Value::as_array) {
            assert!(output.iter().all(|item| item["type"] == "compaction"), "{frame}");
        }
    }
    assert!(!frames.iter().any(|frame| frame["type"] == "response.output_text.delta"), "{frames:?}");
    let terminal = frames.iter().find(|frame| frame["type"] == "response.completed").expect("completed");
    let output = terminal["response"]["output"].as_array().expect("output");
    assert_eq!(output.len(), 1, "{terminal}");
    assert_eq!(output[0]["type"], "compaction", "{terminal}");
    let opaque = output[0]["encrypted_content"].as_str().expect("opaque item");
    assert!(opaque.starts_with("elaina-compact-v1:"), "{terminal}");
    {
        let seen = seen.lock().expect("lock");
        assert_eq!(seen.len() - before, 1);
        let sent = &seen[before];
        assert_eq!(sent.path, "/chat-compact/v1/chat/completions");
        let body: Value = serde_json::from_str(&sent.body).expect("chat body");
        assert_eq!(body["max_tokens"], 12288, "{body}");
        assert_eq!(body["service_tier"], "priority", "{body}");
        assert_eq!(body["response_format"]["type"], "json_object", "{body}");
        for field in ["tools", "tool_choice", "parallel_tool_calls"] {
            assert!(body.get(field).is_none(), "{field}: {body}");
        }
        assert!(!sent.body.contains("must-not-run") && !sent.body.contains("web_search"), "{}", sent.body);
        assert!(!sent.body.contains("compaction_trigger"), "{}", sent.body);
    }
    let retained = json!({"type":"message","role":"user","content":[{"type":"input_text","text":"retained-after-compaction"}]});
    let follow = json!({"model":"chat-compact", "stream":false, "input":[output[0].clone(), retained]});
    let (status, body) = api.send("POST", &responses, &compact_talk, follow.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert!(String::from_utf8_lossy(&body).contains("ordinary chat answer"));
    {
        let seen = seen.lock().expect("lock");
        assert_eq!(seen.len() - before, 2);
        let sent = &seen[before + 1];
        assert_eq!(sent.path, "/chat-compact/v1/chat/completions");
        let summary = sent.body.find("synthetic chat summary").expect("restored summary");
        assert!(sent.body.contains("Context summary from earlier in this conversation:"), "{}", sent.body);
        assert!(sent.body.find("retained-after-compaction").is_some_and(|at| summary < at), "{}", sent.body);
        assert!(!sent.body.contains(opaque) && !sent.body.contains("elaina-compact-v1:"), "{}", sent.body);
        assert!(!sent.body.contains("\"type\":\"compaction\"") && !sent.body.contains("encrypted_content"), "{}", sent.body);
    }
    let (status, body) = api.send("POST", &responses, &outsider_talk, follow.to_string());
    assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
    assert_eq!(seen.lock().expect("lock").len() - before, 2, "跨下游在发送前拒绝");
    assert!(!String::from_utf8_lossy(&body).contains(opaque) && !String::from_utf8_lossy(&body).contains("synthetic chat summary"));
    let old = json!({
        "model":"chat-compact", "input":[{"role":"user","content":"compact-chat-source"}],
        "tools":[{"type":"function","name":"must-not-run","parameters":{"type":"object"}}],
    });
    let (status, body) = api.send("POST", &format!("{responses}/compact"), &compact_talk, old.to_string());
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert!(!String::from_utf8_lossy(&body).contains("synthetic chat summary"));
    let envelope: Value = serde_json::from_slice(&body).expect("compact envelope");
    assert_eq!(envelope["object"], "response.compaction", "{envelope}");
    let output = envelope["output"].as_array().expect("compact output");
    assert_eq!(output.len(), 1, "{envelope}");
    assert_eq!(output[0]["type"], "compaction", "{envelope}");
    assert!(output[0]["encrypted_content"].as_str().is_some_and(|value| value.starts_with("elaina-compact-v1:")), "{envelope}");
    {
        let seen = seen.lock().expect("lock");
        assert_eq!(seen.len() - before, 3);
        let sent = &seen[before + 2];
        assert_eq!(sent.path, "/chat-compact/v1/chat/completions");
        let body: Value = serde_json::from_str(&sent.body).expect("chat body");
        assert!(body.get("tools").is_none() && body.get("tool_choice").is_none(), "{body}");
        assert!(!sent.body.contains("must-not-run"), "{}", sent.body);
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
    // 渠道自己定的重试状态码：409 内置直接停下，填了先在原账号共发三次，用完换下一个渠道。写错的存不进去。
    let steer: Vec<Value> = ["conflict", "spare"]
        .into_iter()
        .map(|name| {
            let mut one = channel(format!("{mock}/{name}/v1"));
            one["key"] = json!(format!("sk-{name}-steer"));
            one["discovery"]["models"] = json!(["steer-model"]);
            one["discovery"]["endpoints"][0]["protocol"] = json!("responses");
            api.admin(&gateway, "POST", "/api/upstreams", one)
        })
        .collect();
    let retry_path = format!("/upstream/{}/retry_codes", steer[0]["id"]);
    api.set(&gateway, &retry_path, &json!("409"));
    let state = api.admin(&gateway, "GET", "/api/state", json!(null));
    let channels = state["channels"].as_array().expect("channels");
    let shown = channels.iter().find(|c| c["id"] == steer[0]["id"]).expect("channel");
    assert_eq!(shown["retry_codes"], json!("409"));
    let url = gateway.url();
    let (root, token) = url.split_once("/#t=").expect("url");
    let wrong = json!({"revision": state["revision"], "set": {retry_path: "99"}});
    let admin = [("host", root.trim_start_matches("http://")), ("x-elaina-admin", token)];
    let (status, body) = api.send("PATCH", &format!("{root}/api/config"), &admin, wrong.to_string());
    assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
    let before = seen.lock().expect("lock").len();
    let ask = json!({"model": "steer-model", "input": "rate-limit", "stream": true});
    let (status, _) = api.send("POST", &responses, &[("authorization", bearer.as_str())], ask.to_string());
    assert_eq!(status, 200);
    let paths: Vec<String> = seen.lock().expect("lock")[before..].iter().map(|s| s.path.clone()).collect();
    let conflict = "/conflict/v1/responses";
    assert_eq!(paths, [conflict, conflict, conflict, "/spare/v1/responses"]);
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
            one["discovery"]["models"] = json!(["search-origin", "search-late", "search-forced"]);
            one["aliases"] = json!({"search-alias": "search-origin"});
            one["discovery"]["messages_web_search"] = json!({
                "prefix": prefix,
                "models": {"search-origin": true, "search-late": true, "search-forced": false}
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
        // 自动发现说不支持、手动写了支持，按手动的发。
        api.set(&gateway, &good_search, &json!({
            "messages": {"prefix": format!("{mock}/good/search/v1"), "models": {"search-forced": true}}
        }));
        ask["model"] = json!("search-forced");
        let before = seen.lock().expect("lock").len();
        assert_eq!(api.send("POST", &responses, &talk, ask.to_string()).0, 200);
        {
            let seen = seen.lock().expect("lock");
            let body: Value = serde_json::from_str(&seen[before].body).expect("json");
            assert_eq!(body["tools"][1]["type"], "web_search_20250305");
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

    // 首字和总用时以交给客户端为准，上游的首字另记。每一步都等客户端看到了才放下一步，用先后和测得的间隔核对。
    #[cfg(feature = "translate")]
    {
        const THINK: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"staged-model\",\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\",\"signature\":\"\"}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hmm\"}}\n\n";
        /// 密文思考算上游的首个内容，Chat 没有地方放，转换后什么都不剩。
        const SEALED: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"staged-model\",\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"redacted_thinking\",\"data\":\"c2VhbA==\"}}\n\n";
        const TEXT: &str = "event: content_block_stop\n\
data: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n";
        const TOOL: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"staged-model\",\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"run\",\"input\":{}}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"a\\\":\"}}\n\n";
        const STOP: &str = "event: content_block_stop\n\
data: {\"type\":\"content_block_stop\",\"index\":1}\n\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\n";
        const BROKEN: &str = "event: error\n\
data: {\"type\":\"error\",\"error\":{\"type\":\"api_error\",\"message\":\"staged failure\"}}\n\n";
        /// 没有参数的工具调用，参数增量是空串。
        const CALL: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"staged-model\",\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"run\",\"input\":{}}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\"}}\n\n\
event: content_block_stop\n\
data: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":7}}\n\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\n";
        const WS_CREATED: &str = r#"{"type":"response.created","response":{"id":"resp_staged","status":"in_progress","output":[]}}"#;
        const WS_BLANK: &str = r#"{"type":"response.output_text.delta","output_index":0,"delta":""}"#;
        const WS_THINK: &str = r#"{"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"hmm"}"#;
        const WS_TEXT: &str = r#"{"type":"response.output_text.delta","output_index":1,"delta":"hi"}"#;
        const WS_DONE: &str = r#"{"type":"response.completed","response":{"id":"resp_staged","status":"completed","output":[],"usage":{"input_tokens":3,"output_tokens":7}}}"#;
        const PAUSE: Duration = Duration::from_millis(30);

        let listener = api.rt.block_on(TcpListener::bind("127.0.0.1:0")).expect("staged upstream");
        let mut one = channel(format!("http://{}/staged/v1", listener.local_addr().expect("staged address")));
        one["discovery"]["models"] = json!(["staged-model", "staged-bare-model"]);
        let mut two = one.clone();
        two["name"] = json!("staged-ws");
        two["key"] = json!("sk-staged-ws");
        two["discovery"]["models"] = json!(["staged-ws-model"]);
        two["discovery"]["endpoints"][0]["protocol"] = json!("responses");
        let (step, steps) = tokio::sync::mpsc::unbounded_channel();
        api.rt.spawn(staged(listener, steps));
        let staged_id = api.admin(&gateway, "POST", "/api/upstreams", one)["id"].clone();
        let two = api.admin(&gateway, "POST", "/api/upstreams", two)["id"].clone();
        api.set(&gateway, &format!("/upstream/{two}/websocket"), &json!(true));
        let put = |text| step.send(text).expect("staged step");
        let chat = messages.replace("/messages", "/chat/completions");
        let open = async |url: &str, model: &str| {
            let ask = if url == responses {
                json!({"model": model, "stream": true, "input": "go"})
            } else {
                json!({"model": model, "stream": true, "max_tokens": 32, "messages": [{"role": "user", "content": "go"}]})
            };
            let request = Request::builder().method(Method::POST).uri(url)
                .header("authorization", bearer.as_str()).header("content-type", "application/json")
                .body(Bytes::from(ask.to_string()).into()).expect("staged request");
            let response = tokio::time::timeout(Duration::from_secs(5), api.client.request(request)).await.expect("in time").expect("response");
            assert_eq!(response.status(), 200);
            response.into_body()
        };
        let row = |model: &str, at: usize| -> Value {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let found = api.admin(&gateway, "GET", &format!("/api/requests?model={model}"), json!(null));
                let rows = found["items"].as_array().expect("requests");
                if rows.len() == at {
                    let id = rows.iter().filter_map(|r| r["id"].as_u64()).max().expect("request id");
                    return api.admin(&gateway, "GET", &format!("/api/requests/{id}"), json!(null));
                }
                assert!(Instant::now() < deadline, "请求没有入账：{found}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let ms = |value: &Value| value.as_u64().unwrap_or_else(|| panic!("没有时间：{value}"));
        // 两个时间各自舍到整毫秒，差最多少 1。
        let apart = |later: &Value, earlier: &Value, gap: Duration| ms(later) - ms(earlier) + 1 >= gap.as_millis() as u64;

        // 直通：思考先到算首字，正文另记；结束事件交出后上游迟迟不关流，不算进总用时。
        put(Some(THINK));
        let (heard, think_gap, text_gap, stopped) = api.rt.block_on(async {
            let started = Instant::now();
            let mut body = open(&messages, "staged-model").await;
            until(&mut body, "hmm").await;
            let (heard, mark) = (started.elapsed(), Instant::now());
            tokio::time::sleep(PAUSE).await;
            let think_gap = mark.elapsed();
            put(Some(TEXT));
            until(&mut body, "\"hi\"").await;
            let mark = Instant::now();
            tokio::time::sleep(PAUSE).await;
            let text_gap = mark.elapsed();
            put(Some(STOP));
            until(&mut body, "\"message_stop\"").await;
            let stopped = started.elapsed();
            tokio::time::sleep(PAUSE).await;
            put(None);
            body.collect().await.expect("staged stream");
            (heard, think_gap, text_gap, stopped)
        });
        let direct = row("staged-model", 1);
        assert_eq!(direct["result"], "ok", "{direct}");
        assert!(ms(&direct["ttft_ms"]) <= heard.as_millis() as u64, "{direct}");
        assert!(ms(&direct["ttft_ms"]) >= ms(&direct["tries"][0]["timing"]["first_content_ms"]), "{direct}");
        assert!(apart(&direct["first_text_ms"], &direct["ttft_ms"], think_gap), "{direct}");
        assert!(apart(&direct["duration_ms"], &direct["first_text_ms"], text_gap), "{direct}");
        assert!(ms(&direct["duration_ms"]) <= stopped.as_millis() as u64, "{direct}");

        // 转换吞掉了上游的首个内容：上游首字照记，请求首字等到客户端真拿到正文。
        put(Some(SEALED));
        let gap = api.rt.block_on(async {
            let mut body = open(&chat, "staged-model").await;
            let mark = Instant::now();
            tokio::time::sleep(PAUSE).await;
            let gap = mark.elapsed();
            put(Some(TEXT));
            until(&mut body, "\"hi\"").await;
            put(Some(STOP));
            put(None);
            body.collect().await.expect("converted stream");
            gap
        });
        let converted = row("staged-model", 2);
        assert_eq!(converted["result"], "ok", "{converted}");
        assert!(apart(&converted["ttft_ms"], &converted["tries"][0]["timing"]["first_content_ms"], gap), "{converted}");
        assert_eq!(converted["first_text_ms"], converted["ttft_ms"], "{converted}");

        // 只有工具参数也有首字，没有首段正文。客户端中途断开，明细照留。
        put(Some(TOOL));
        api.rt.block_on(async { until(&mut open(&messages, "staged-model").await, "partial_json").await });
        let canceled = row("staged-model", 3);
        put(None);
        assert_eq!(canceled["result"], "canceled", "{canceled}");
        assert!(canceled["first_text_ms"].is_null(), "{canceled}");
        assert!(ms(&canceled["duration_ms"]) >= ms(&canceled["ttft_ms"]), "{canceled}");

        // 没有参数的工具调用也交给了客户端，直通和转换都有首字。判定和重试照旧，上游首字仍只认参数。
        for (at, url) in [(1, &messages), (2, &chat)] {
            put(Some(CALL));
            put(None);
            api.rt.block_on(async { open(url, "staged-bare-model").await.collect().await }).expect("bare call");
            let bare = row("staged-bare-model", at);
            assert!(bare["ttft_ms"].is_number() && bare["first_text_ms"].is_null(), "{bare}");
            assert!(bare["tries"][0]["timing"]["first_content_ms"].is_null(), "{bare}");
            assert_eq!(bare["attempts"], 1, "{bare}");
        }

        // 上游走 WebSocket：空增量不算，思考算首字，正文另记。
        for text in [WS_CREATED, WS_BLANK, WS_THINK] {
            put(Some(text));
        }
        let (heard, gap, stopped) = api.rt.block_on(async {
            let started = Instant::now();
            let mut body = open(&responses, "staged-ws-model").await;
            until(&mut body, "hmm").await;
            let (heard, mark) = (started.elapsed(), Instant::now());
            tokio::time::sleep(PAUSE).await;
            let gap = mark.elapsed();
            put(Some(WS_TEXT));
            until(&mut body, "\"hi\"").await;
            put(Some(WS_DONE));
            body.collect().await.expect("socket stream");
            put(None);
            (heard, gap, started.elapsed())
        });
        let socket = row("staged-ws-model", 1);
        assert_eq!((&socket["result"], &socket["upstream_ws"]), (&json!("ok"), &json!(true)), "{socket}");
        assert!(ms(&socket["ttft_ms"]) <= heard.as_millis() as u64, "{socket}");
        assert!(ms(&socket["ttft_ms"]) >= ms(&socket["tries"][0]["timing"]["first_content_ms"]), "{socket}");
        assert!(apart(&socket["first_text_ms"], &socket["ttft_ms"], gap), "{socket}");
        assert!(ms(&socket["duration_ms"]) <= stopped.as_millis() as u64, "{socket}");

        // 答到一半流内报错。
        put(Some(THINK));
        api.rt.block_on(async {
            let mut body = open(&messages, "staged-model").await;
            until(&mut body, "hmm").await;
            put(Some(BROKEN));
            put(None);
            body.collect().await.expect("failed stream");
        });
        let broken = row("staged-model", 4);
        assert_eq!(broken["result"], "incomplete", "{broken}");
        assert!(ms(&broken["duration_ms"]) >= ms(&broken["ttft_ms"]), "{broken}");

        // 平均只算成功的两条。渠道用上游首字，不含选路和转换。
        let sum = |of: &dyn Fn(&Value) -> u64| of(&direct) + of(&converted);
        let totals = api.admin(&gateway, "GET", "/api/requests/totals?model=staged-model", json!(null));
        assert_eq!([&totals["count"], &totals["ttft_n"], &totals["duration_n"]], [4, 2, 2], "{totals}");
        assert_eq!(totals["ttft_sum_ms"], sum(&|r| ms(&r["ttft_ms"])), "{totals}");
        assert_eq!(totals["duration_sum_ms"], sum(&|r| ms(&r["duration_ms"])), "{totals}");
        let usage = api.admin(&gateway, "GET", "/api/usage?by=upstream&from_ms=0", json!(null));
        let mine = usage["items"].as_array().expect("usage").iter().find(|r| r["key"] == staged_id.to_string()).expect("staged usage");
        assert_eq!(mine["ttft_n"], 2, "{mine}");
        assert_eq!(mine["ttft_sum_ms"], sum(&|r| ms(&r["tries"][0]["ttft_ms"])), "{mine}");

        // 额度仍按上游说完的时刻归档，不跟着交付时间走。没有交付时间的旧记录也显示它。
        let db = base::store::sqlite::Db::open(&dir.join("telemetry.db"), false).expect("telemetry");
        db.busy_timeout(Duration::from_secs(3)).expect("busy timeout");
        for one in [&direct, &converted, &broken, &socket] {
            let (id, end) = (&one["id"], ms(&one["tries"][0]["timing"]["upstream_end_ms"]));
            let stored = db.int(&format!("SELECT duration_ms FROM request WHERE id = {id}"), &[]).expect("stored");
            assert_eq!(stored, end as i64, "{one}");
            assert!(ms(&one["duration_ms"]) >= end, "{one}");
        }
        db.exec(&format!("DELETE FROM request_timing WHERE request_id = {}", direct["id"])).expect("old record");
        let old = api.admin(&gateway, "GET", &format!("/api/requests/{}", direct["id"]), json!(null));
        assert_eq!(old["duration_ms"], direct["tries"][0]["timing"]["upstream_end_ms"], "{old}");
        assert!(old["first_text_ms"].is_null(), "{old}");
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
        let mut cases = ["early-cut", "early-stall", "early-gemini"].into_iter().peekable();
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
            if name != "early-stall" {
                // 省略终止块，模拟上游回 200 后意外断开。
                socket.get_mut().shutdown().await.expect("disconnect");
            }
        }
    });
    let channels = [
        ("early-cut", format!("http://{waiting_addr}/early-cut/v1"), "early-retry-model"),
        ("early-answer", format!("{mock}/early-answer/v1"), "early-retry-model"),
        ("early-stall", format!("http://{waiting_addr}/early-stall/v1"), "early-stall-model"),
        ("early-gemini", format!("http://{waiting_addr}/early-gemini/v1"), "early-gemini-model"),
    ].map(|(name, prefix, model)| {
        let mut one = channel(prefix);
        one["name"] = json!(name);
        one["key"] = json!(format!("sk-{name}-fixture"));
        one["discovery"]["models"] = json!([model]);
        one["discovery"]["endpoints"][0]["protocol"] = json!("responses");
        api.admin(&gateway, "POST", "/api/upstreams", one)
    });
    let mut ids = Vec::new();
    let gemini = responses.replace("/v1/responses", "/v1beta/models/early-gemini-model:streamGenerateContent?alt=sse");
    for (model, url, keepalive, ask) in [
        ("early-retry-model", &responses, KEEPALIVE, json!({"model": "early-retry-model", "stream": true, "input": "hi"})),
        ("early-stall-model", &responses, KEEPALIVE, json!({"model": "early-stall-model", "stream": true, "input": "hi"})),
        ("early-gemini-model", &gemini, "\n\n", json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}]})),
    ] {
        let request = Request::builder().method(Method::POST).uri(url.as_str())
            .header("authorization", bearer.as_str())
            .header("content-type", "application/json")
            .header("user-agent", "codex_cli_rs/0.180.0")
            .body(Bytes::from(ask.to_string()).into())
            .expect("early request");
        api.rt.block_on(async {
            let response = tokio::time::timeout(Duration::from_secs(2), api.client.request(request))
                .await.expect("early response headers").expect("responses");
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["content-type"], "text/event-stream");
            let id = response.headers()["x-elaina-request-id"].to_str().expect("request id").to_owned();
            assert!(created_sent.swap(false, Ordering::AcqRel), "upstream did not send response.created first");
            let mut body = response.into_body();
            let ping = tokio::time::timeout(Duration::from_secs(1), body.frame())
                .await.expect("early keepalive").expect("keepalive frame").expect("read keepalive");
            assert_eq!(ping.into_data().expect("keepalive data"), keepalive.as_bytes());
            if model != "early-stall-model" {
                release.notify_one();
            }
            let bytes = tokio::time::timeout(Duration::from_secs(4), body.collect())
                .await.expect("stream terminates").expect("read stream").to_bytes();
            if model == "early-retry-model" {
                assert_eq!(bytes, ANSWER.as_bytes());
            } else if model == "early-gemini-model" {
                let stream = std::str::from_utf8(&bytes).expect("SSE");
                assert!(stream.trim_start().starts_with("data: {\"error\":"), "{stream}");
                assert!(stream.contains(&format!(" (request id: {id})\"")), "{stream}");
            } else {
                let stream = std::str::from_utf8(&bytes).expect("SSE");
                assert!(stream.starts_with(KEEPALIVE), "{stream}");
                assert!(stream.contains("event: response.failed\n"), "{stream}");
                assert!(stream.contains(&format!(" (request id: {id})\"")), "{stream}");
                release.notify_one();
            }
            ids.push(id);
        });
    }
    api.rt.block_on(async { tokio::time::timeout(Duration::from_secs(1), waiting).await })
        .expect("upstream connections closed").expect("waiting upstream task");
    let deadline = Instant::now() + Duration::from_secs(5);
    let detail = loop {
        let items = api.admin(&gateway, "GET", &format!("/api/requests?q={}", ids[0]), json!(null));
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
    // 提前发出的保活和 `response.created` 都不算首字。
    assert!(tries[0]["ttft_ms"].is_null(), "{detail}");
    assert!(detail["ttft_ms"].as_u64() >= tries[1]["timing"]["first_content_ms"].as_u64(), "{detail}");
    assert!(tries[1]["timing"]["first_content_ms"].is_number(), "{detail}");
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
    // 非流式和没有输出就失败的，都没有首字。
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let found = api.admin(&gateway, "GET", "/api/requests?model=chat-error-model", json!(null));
        let rows = found["items"].as_array().expect("requests");
        assert!(rows.iter().all(|r| r["ttft_ms"].is_null()), "{found}");
        if rows.len() == 4 {
            break;
        }
        assert!(Instant::now() < deadline, "请求没有入账：{found}");
        std::thread::sleep(Duration::from_millis(20));
    }

    gateway.shutdown();
    for secret in [CANARY, UNSEEN, "sk-upstream-good", "sk-upstream-bad", "marble", key.as_str()] {
        assert!(!contains(&dir, secret.as_bytes()), "{secret} 落盘了");
    }
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
