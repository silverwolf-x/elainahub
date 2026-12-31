//! 上游 WebSocket（Codex 的 Responses）的客户端一侧，见 docs/plans/96-websocket.md。
//! 边收边改写成 SSE。时间 O(收发字节)，续接记录空间 O(单轮预算)，空闲记录另有总预算。
//!
//! 同一条连接上的下一轮只发新增的内容（见 [`Create::message`]），做法和匹配规则照 AxonHub 的
//! `websocket_retention.go`、`websocket_executor.go`。
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::pin::Pin;
use std::ptr::null;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::{Buf, BufMut, Bytes, BytesMut};
use flate2::{Decompress, FlushDecompress, Status};
use graviola::hashing::sha2::Sha256Context as Hash;
use graviola::random;
use http_body_util::BodyExt as _;
use hyper::body::{Body, Frame, Incoming};
use hyper::header::{CONNECTION, HeaderMap, HeaderName, HeaderValue, UPGRADE};
use hyper::upgrade::Upgraded;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout};

use crate::forward::outgoing::{CODEX_WS_ORDER, order_headers};
use crate::forward::scan::{items, member};
use crate::forward::upload::SendBody;
use crate::forward::upstream::HttpClient;

pub fn offers_upgrade(headers: &HeaderMap) -> bool {
    headers.get(UPGRADE).is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
        && headers.get_all(CONNECTION).iter().filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(',')).any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
}

pub fn client_key<'a>(headers: &HeaderMap, credentials: &'a HeaderMap, body: &Incoming) -> Option<&'a str> {
    let keys = credentials.get_all("sec-websocket-key");
    let mut keys = keys.iter();
    let key = keys.next()?.to_str().ok()?;
    (keys.next().is_none() && key.len() == 24 && STANDARD.decode(key).is_ok_and(|raw| raw.len() == 16)
        && offers_upgrade(headers) && headers.get("sec-websocket-version").is_some_and(|v| v == "13")
        && body.is_end_stream()).then_some(key)
}
pub const HANDSHAKE: Duration = Duration::from_secs(15);
/// 上游限一条连接的寿命，提前关。
const LIFETIME: Duration = Duration::from_secs(50 * 60);
/// 空闲的连接留多久。和 AxonHub 的默认值一样（`llm/transformer/openai/responses/websocket_executor.go` 的
/// `defaultWebSocketIdleTTL`）：续接只认原来那条连接，关早了客户端就得重发全部内容。
const IDLE_CLOSE: Duration = Duration::from_secs(50 * 60);
/// 请求消息超过它就分片发，片与片之间能回 pong。
const FRAGMENT: usize = 1024 * 1024;
const MAX_IDLE: usize = 256;
/// 握手退回 HTTP 后这么久不再试。
const COOLDOWN: Duration = Duration::from_secs(30);
pub const READ: usize = 16 * 1024;
pub fn official_responses_endpoint(uri: &hyper::Uri) -> bool {
    uri.host().is_some_and(|host| host.trim_end_matches('.').eq_ignore_ascii_case("api.openai.com"))
        && uri.port_u16().is_none_or(|port| port == 443) && uri.path().trim_end_matches('/') == "/v1/responses"
}

pub const MAX_MESSAGE: usize = 8 * 1024 * 1024;
/// 一条连接最多记这么多上一轮的输出，超过就不记，下一轮发全量。最多 `MAX_IDLE` 条连接。
const KEPT_OUTPUT: usize = 1024 * 1024;
/// completed 还可能带回 instructions、tools 和整份 output，只临时解析，不计入留存。
const RECORD_MESSAGE: usize = 4 * 1024 * 1024;
const IDLE_RECORD_BYTES: usize = 32 * KEPT_OUTPUT;

const CONTINUATION: u8 = 0;
pub const TEXT: u8 = 1;
pub const CLOSE: u8 = 8;
pub const PING: u8 = 9;
pub const PONG: u8 = 10;

const RESPONSES_BETA: &str = "responses_websockets=2026-02-06";

/// 把所有 OpenAI-Beta 行按列表顺序合并，只对握手需要的标记去重。
fn responses_beta(headers: &mut HeaderMap) {
    if !headers.contains_key("openai-beta") {
        headers.insert("openai-beta", HeaderValue::from_static(RESPONSES_BETA));
        return;
    }
    let mut merged = Vec::new();
    let mut found = false;
    let values = headers.get_all("openai-beta");
    let tokens = values.iter().flat_map(|v| v.as_bytes().split(|&b| b == b',')).map(<[u8]>::trim_ascii);
    for token in tokens.chain(std::iter::once(RESPONSES_BETA.as_bytes())) {
        if token.is_empty() || (token == RESPONSES_BETA.as_bytes() && found) {
            continue;
        }
        found |= token == RESPONSES_BETA.as_bytes();
        if !merged.is_empty() {
            merged.extend_from_slice(b", ");
        }
        merged.extend_from_slice(token);
    }
    headers.insert("openai-beta", HeaderValue::from_maybe_shared(merged).expect("tokens from valid headers"));
}

/// 把请求头改成握手头，返回用来核对回应的键。
fn handshake(headers: &mut HeaderMap, compression: bool) -> io::Result<String> {
    let mut nonce = [0; 16];
    random::fill(&mut nonce).map_err(|_| io::Error::other("random"))?;
    let key = STANDARD.encode(nonce);
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(HeaderName::from_static("sec-websocket-version"), HeaderValue::from_static("13"));
    if compression {
        headers.insert(HeaderName::from_static("sec-websocket-extensions"), HeaderValue::from_static(
            "permessage-deflate; server_no_context_takeover; client_no_context_takeover",
        ));
    } else {
        headers.remove("sec-websocket-extensions");
    }
    headers.remove("sec-websocket-protocol");
    let value = HeaderValue::from_str(&key).map_err(io::Error::other)?;
    headers.insert(HeaderName::from_static("sec-websocket-key"), value);
    responses_beta(headers);
    Ok(key)
}

struct Inflate {
    decoder: Decompress,
    reset: bool,
}

impl Inflate {
    fn negotiated(headers: &HeaderMap) -> io::Result<Option<Self>> {
        let extensions = headers.get_all("sec-websocket-extensions");
        let mut extensions = extensions.iter();
        let Some(header) = extensions.next() else { return Ok(None) };
        let invalid = || io::Error::other("websocket: unsupported extension response");
        let mut words = header.to_str().map_err(|_| invalid())?.split(';').map(str::trim);
        if extensions.next().is_some() || words.next() != Some("permessage-deflate") {
            return Err(invalid());
        }
        let (mut server, mut client, mut window) = (false, false, false);
        for word in words {
            match word {
                "server_no_context_takeover" if !server => server = true,
                "client_no_context_takeover" if !client => client = true,
                _ if !window && word.strip_prefix("server_max_window_bits=")
                    .and_then(|bits| bits.parse::<u8>().ok()).is_some_and(|bits| (8..=15).contains(&bits)) => window = true,
                _ => return Err(invalid()),
            }
        }
        Ok(Some(Self { decoder: Decompress::new(false), reset: server }))
    }

    fn message(&mut self, compressed: &mut Vec<u8>) -> io::Result<Vec<u8>> {
        if self.reset {
            self.decoder.reset(false);
        }
        compressed.extend_from_slice(&[0, 0, 255, 255]);
        let mut input = compressed.as_slice();
        let mut output = Vec::new();
        let mut buffer = [0; READ];
        loop {
            let before = (self.decoder.total_in(), self.decoder.total_out());
            let status = self.decoder.decompress(input, &mut buffer, FlushDecompress::Sync).map_err(io::Error::other)?;
            let read = (self.decoder.total_in() - before.0) as usize;
            let written = (self.decoder.total_out() - before.1) as usize;
            if output.len() + written > MAX_MESSAGE {
                return Err(io::Error::other("websocket: decompressed message exceeds 8 MiB"));
            }
            output.extend_from_slice(&buffer[..written]);
            input = &input[read..];
            if status == Status::StreamEnd {
                if self.reset && input == &[0, 0, 0, 255, 255] {
                    return Ok(output);
                }
                return Err(io::Error::other("websocket: unexpected end of deflate stream"));
            }
            if input.is_empty() && written < buffer.len() {
                return Ok(output);
            }
            if read == 0 && written == 0 {
                return Err(io::Error::other("websocket: unfinished deflate message"));
            }
        }
    }
}

/// 握手标准写死了 SHA-1，graviola 没有，用系统的。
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
    let status = unsafe { BCryptHash(BCRYPT_SHA1_ALG_HANDLE, null(), 0, input, size, out.as_mut_ptr(), out.len() as u32) };
    assert_eq!(status, 0, "BCryptHash");
    out
}

/// 101 回应里的 `sec-websocket-accept` 对不对。
pub fn accepted(headers: &HeaderMap, key: &str) -> bool {
    let want = accept_key(key);
    let values = headers.get_all("sec-websocket-accept");
    let mut values = values.iter();
    values.next().is_some_and(|v| v.as_bytes() == want.as_bytes()) && values.next().is_none()
}

pub fn accept_key(key: &str) -> String {
    let text = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    STANDARD.encode(sha1(text.as_bytes()))
}

/// 握手没成。
pub enum Unopened {
    Transport(hyper_util::client::legacy::Error),
    Timeout,
    /// 上游回的不是 101。
    Refused(Box<Response<Incoming>>),
    /// 101 之后对不上或升级失败。
    Upgrade(io::Error),
}

/// 这个状态码能不能改走 HTTP。401、403、429 这类要按判定表处理。
pub fn falls_back(status: StatusCode) -> bool {
    matches!(status.as_u16(), 426 | 404 | 405 | 501 | 502 | 503)
}

/// 经现有的连接器握手，代理、TLS、地址检查和 HTTP 相同。`request` 带空请求体和上游要的头。
pub async fn open(
    client: &HttpClient,
    mut request: Request<SendBody>,
    official_order: bool,
    compression: bool,
    trace: &mut Option<(HeaderMap, HeaderMap)>,
) -> Result<(HeaderMap, Socket), Unopened> {
    *request.method_mut() = Method::GET;
    let key = handshake(request.headers_mut(), compression).map_err(Unopened::Upgrade)?;
    if official_order {
        order_headers(request.headers_mut(), CODEX_WS_ORDER);
    }
    let mut sent = request.headers().clone();
    sent.remove(hyper::header::COOKIE);
    let upgrade = async {
        let mut response = client.request(request).await.map_err(Unopened::Transport)?;
        let mut received = response.headers().clone();
        received.remove(hyper::header::SET_COOKIE);
        *trace = Some((sent, received));
        if response.status() != StatusCode::SWITCHING_PROTOCOLS {
            return Err(Unopened::Refused(Box::new(response)));
        }
        if !offers_upgrade(response.headers()) || response.headers().contains_key("sec-websocket-protocol")
            || (!compression && response.headers().contains_key("sec-websocket-extensions"))
        {
            return Err(Unopened::Upgrade(io::Error::other("websocket: unsolicited handshake selection")));
        }
        if !accepted(response.headers(), &key) {
            return Err(Unopened::Upgrade(io::Error::other("websocket: bad accept")));
        }
        let inflate = Inflate::negotiated(response.headers()).map_err(Unopened::Upgrade)?;
        let io = hyper::upgrade::on(&mut response).await.map_err(|e| Unopened::Upgrade(io::Error::other(e)))?;
        Ok::<_, Unopened>((std::mem::take(response.headers_mut()), Socket { io: TokioIo::new(io), inflate, affinity: None }))
    };
    timeout(HANDSHAKE, upgrade).await.unwrap_or(Err(Unopened::Timeout))
}

/// HTTP 的请求体改成的 `response.create`。
pub struct Create {
    all: BTreeMap<String, Box<RawValue>>,
    /// 这条连接要记下这一轮。
    track: bool,
}

/// 只动最外层的键，里面的原文照抄：大整数不变，工具参数的键也不换次序。不是 JSON 对象返回 `None`。
pub fn create(body: &[u8], track: bool) -> Option<Create> {
    let mut all: BTreeMap<String, Box<RawValue>> = serde_json::from_slice(body).ok()?;
    all.remove("stream");
    all.remove("background");
    all.remove("type");
    // 上游那边另有历史的请求，单看输入核对不了：不记，下一轮也就发全量。
    let elsewhere = ["previous_response_id", "conversation", "prompt", "context_management"];
    let track = track && !elsewhere.iter().any(|key| all.get(*key).is_some_and(|v| v.get() != "null"));
    Some(Create { all, track })
}

/// 除输入以外的参数，和输入的前几项。
pub struct Sent {
    shape: [u8; 32],
    count: usize,
    digest: [u8; 32],
}

/// 一条连接上说完的那一轮。
struct Turned {
    id: String,
    sent: Sent,
    output: Box<[Box<RawValue>]>,
    bytes: usize,
}

fn put(hash: &mut Hash, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

/// 要发出去的一条消息。
pub struct Message {
    pub text: Bytes,
    /// 只带了新增的内容。
    pub delta: bool,
    pub sent: Option<Sent>,
}

#[derive(serde::Serialize)]
struct CreateEnvelope<'a, T> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(flatten)]
    fields: &'a T,
}

fn create_text<T: serde::Serialize>(fields: &T) -> Option<Vec<u8>> {
    serde_json::to_vec(&CreateEnvelope { kind: "response.create", fields }).ok()
}

impl Create {
    /// 这条连接记着上一轮、别的参数都没变、历史原样带着上一轮的输入和输出时，只发新增的项和
    /// `previous_response_id`；有一样对不上就发全量。输入按原文字节累加哈希，一遍同时核对旧前缀和算出新值。
    /// 时间 O(请求体)，空间 O(消息)。
    pub fn message(&self, last: Option<&Last>) -> Option<Message> {
        let full = || create_text(&self.all);
        let input = self.all.get("input").filter(|_| self.track).map(|raw| items(raw.get().as_bytes()));
        let Some(input) = input.filter(|input| !input.is_empty()) else {
            return Some(Message { text: full()?.into(), delta: false, sent: None });
        };
        // 这几项每轮都变，和上游记着的上下文无关。和 Codex 的 `responses_request_properties_mismatch` 一样。
        let apart = ["input", "client_metadata", "stream_options", "access_programs", "request_country"];
        let mut shape = Hash::new();
        for (key, value) in self.all.iter().filter(|(key, _)| !apart.contains(&key.as_str())) {
            put(&mut shape, key.as_bytes());
            put(&mut shape, value.get().as_bytes());
        }
        let shape = shape.finish();
        let last = last.map(|last| &last.0).filter(|last| last.sent.shape == shape);
        let (mut hash, mut same) = (Hash::new(), false);
        for (at, item) in input.iter().enumerate() {
            put(&mut hash, item);
            if let Some(last) = last.filter(|last| at + 1 == last.sent.count) {
                same = hash.clone().finish() == last.sent.digest;
            }
        }
        let sent = Some(Sent { shape, count: input.len(), digest: hash.finish() });
        let delta = last.filter(|_| same).and_then(|last| self.delta(&input, last));
        Some(match delta {
            Some(text) => Message { text: text.into(), delta: true, sent },
            None => Message { text: full()?.into(), delta: false, sent },
        })
    }

    fn delta(&self, input: &[&[u8]], last: &Turned) -> Option<Vec<u8>> {
        let tail = input.get(last.sent.count..)?;
        // 上一轮的输出之后必须还有新的。
        let new = tail.get(last.output.len()..).filter(|new| !new.is_empty())?;
        if !last.output.iter().zip(tail).all(|(server, client)| replayed(server.get().as_bytes(), client)) {
            return None;
        }
        // 新增的部分开头还是模型说的话，说明客户端改过那一轮的输出。
        let first: Value = serde_json::from_slice(new[0]).ok()?;
        let kind = first["type"].as_str().unwrap_or_default();
        if matches!(kind, "reasoning" | "function_call" | "custom_tool_call") || first["role"] == "assistant" {
            return None;
        }
        let suffix = RawValue::from_string(String::from_utf8([&b"["[..], &new.join(&b","[..]), b"]"].concat()).ok()?);
        let (suffix, id) = (suffix.ok()?, serde_json::value::to_raw_value(&last.id).ok()?);
        let mut all: BTreeMap<&str, &RawValue> = self.all.iter().map(|(k, v)| (k.as_str(), &**v)).collect();
        all.insert("input", &suffix);
        all.insert("previous_response_id", &id);
        create_text(&all)
    }
}

/// 客户端带回来的 `client` 是不是上游给过的 `server`。只放过 Codex 回放时会省掉的元数据。
fn replayed(server: &[u8], client: &[u8]) -> bool {
    let parse = |item| serde_json::from_slice::<serde_json::Map<String, Value>>(item);
    let (Ok(mut server), Ok(client)) = (parse(server), parse(client)) else { return false };
    let kind = server.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
    match kind.as_str() {
        "message" if server.get("role").is_some_and(|role| role == "assistant") => {
            let theirs = client.get("content").and_then(Value::as_array);
            if let (Some(Value::Array(ours)), Some(theirs)) = (server.get_mut("content"), theirs) {
                for (part, want) in ours.iter_mut().zip(theirs) {
                    let Some(part) = part.as_object_mut().filter(|part| part.get("type").is_some_and(|t| t == "output_text"))
                    else {
                        continue;
                    };
                    for name in ["annotations", "logprobs"] {
                        if want.get(name).is_none() && part.get(name).and_then(Value::as_array).is_some_and(Vec::is_empty) {
                            part.remove(name);
                        }
                    }
                }
            }
        }
        // 没有密文时 ID 可能是它唯一的身份。
        "reasoning" if server.get("encrypted_content").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) => {}
        "function_call" => {
            let theirs = client.get("arguments").and_then(Value::as_str);
            if let (Some(ours), Some(theirs)) = (server.get("arguments").and_then(Value::as_str), theirs)
                && ours != theirs
                && compact(ours).is_some_and(|ours| Some(ours) == compact(theirs))
            {
                server.insert("arguments".to_owned(), theirs.into());
            }
        }
        "custom_tool_call" => {}
        _ => return server == client,
    }
    if !client.contains_key("id") {
        server.remove("id");
    }
    if !client.contains_key("status") && server.get("status").is_some_and(|s| s == "completed") {
        server.remove("status");
    }
    server == client
}

/// 只去掉 JSON 字符串外面的空白，键的次序、数字和转义的写法都不动。不是一个完整的 JSON 返回 `None`。
fn compact(text: &str) -> Option<Vec<u8>> {
    serde_json::from_str::<serde::de::IgnoredAny>(text).ok()?;
    let (mut out, mut quoted, mut escaped) = (Vec::with_capacity(text.len()), false, false);
    for byte in text.bytes() {
        if quoted {
            quoted = escaped || byte != b'"';
            escaped = !escaped && byte == b'\\';
        } else if byte == b'"' {
            quoted = true;
        } else if byte.is_ascii_whitespace() {
            continue;
        }
        out.push(byte);
    }
    Some(out)
}

/// 上游这一轮说过的、下一轮核对要用的东西。
#[derive(Default)]
struct Record {
    /// added 可缺省，但它声明过的最后一项必须有 done。
    last_added: Option<usize>,
    output: Vec<Box<RawValue>>,
    kept: usize,
    /// 正常说完时的回复 ID。
    done: Option<String>,
}

impl Record {
    /// 只接受从零连续递增的完成项。异常只影响下一轮续接。
    fn end(&mut self, message: &[u8]) -> bool {
        if self.done.is_some() {
            return false;
        }
        let text = |value: Option<&[u8]>| value.and_then(|v| serde_json::from_slice::<String>(v).ok());
        match text(member(message, "type")).as_deref() {
            Some(kind @ ("response.output_item.added" | "response.output_item.done")) => {
                let index = member(message, "output_index").and_then(|v| serde_json::from_slice::<usize>(v).ok());
                let Some(index) = index else { return false };
                if kind == "response.output_item.added" {
                    if index < self.output.len() || self.last_added.is_some_and(|last| index <= last) {
                        return false;
                    }
                    self.last_added = Some(index);
                    return true;
                }
                let Some(item) = member(message, "item").filter(|v| v.starts_with(b"{")) else { return false };
                if index != self.output.len() {
                    return false;
                }
                self.kept += item.len() + size_of::<Box<RawValue>>();
                if self.kept > KEPT_OUTPUT {
                    return false;
                }
                let Ok(item) = serde_json::from_slice(item) else { return false };
                self.output.push(item);
            }
            Some("response.completed") => {
                let response = member(message, "response").unwrap_or_default();
                if text(member(response, "status")).as_deref() != Some("completed")
                    || self.output.is_empty()
                    || self.last_added.is_some_and(|last| last >= self.output.len())
                {
                    return false;
                }
                if let Some(raw) = member(response, "output") {
                    let Ok(output) = serde_json::from_slice::<Vec<&RawValue>>(raw) else { return false };
                    if !output.is_empty()
                        && (output.len() != self.output.len()
                            || !output.iter().zip(&self.output).all(|(a, b)| {
                                a.get() == b.get() || compact(a.get()).is_some_and(|a| Some(a) == compact(b.get()))
                            }))
                    {
                        return false;
                    }
                }
                self.done = text(member(response, "id")).filter(|id| !id.is_empty());
                if self.done.as_ref().is_none_or(|id| self.kept + id.capacity() > KEPT_OUTPUT) {
                    return false;
                }
            }
            None => return false,
            _ => {}
        }
        true
    }
}

/// 组一个不分片的客户端帧。
fn frame(out: &mut BytesMut, opcode: u8, payload: &[u8]) -> io::Result<()> {
    part(out, true, opcode, payload)
}

/// 组一个客户端帧，必须掩码。`fin` 表示这是消息的最后一片。
fn part(out: &mut BytesMut, fin: bool, opcode: u8, payload: &[u8]) -> io::Result<()> {
    pack(out, fin, opcode, payload, true)
}

pub fn pack(out: &mut BytesMut, fin: bool, opcode: u8, payload: &[u8], masked: bool) -> io::Result<()> {
    let mut mask = [0; 4];
    if masked {
        random::fill(&mut mask).map_err(|_| io::Error::other("random"))?;
    }
    let flag = u8::from(masked) << 7;
    out.put_u8(u8::from(fin) << 7 | opcode);
    match payload.len() {
        n @ 0..126 => out.put_u8(flag | n as u8),
        n @ 126..=0xffff => {
            out.put_u8(flag | 126);
            out.put_u16(n as u16);
        }
        n => {
            out.put_u8(flag | 127);
            out.put_u64(n as u64);
        }
    }
    if masked {
        out.put_slice(&mask);
        out.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    } else {
        out.put_slice(payload);
    }
    Ok(())
}

/// 服务端帧的拆解状态，可以在任意字节处断开。
#[derive(Default)]
pub struct Decoder {
    header: [u8; 14],
    have: usize,
    pub masked: bool,
    mask_at: usize,
    /// 帧头读完后是正文剩下的字节数。
    payload: Option<u64>,
    control: Vec<u8>,
    /// 正在收一条文本消息，可能分了片。
    open: bool,
    message: Vec<u8>,
    compressed: bool,
    inflate: Option<Inflate>,
    /// 对端的关闭帧：码和原因。
    close: Option<(u16, String)>,
    record: Option<Record>,
}

impl Decoder {
    /// SSE 事件写进 `events`，要回给上游的帧写进 `replies`。
    fn feed(&mut self, input: &[u8], events: &mut BytesMut, replies: &mut BytesMut) -> io::Result<()> {
        self.decode(input, &mut |opcode, data| match opcode {
            PING => frame(replies, PONG, data),
            CLOSE => frame(replies, CLOSE, data),
            PONG => Ok(()),
            _ => {
                for line in data.split(|&byte| byte == b'\n') {
                    events.put_slice(b"data: ");
                    events.put_slice(line);
                    events.put_u8(b'\n');
                }
                events.put_u8(b'\n');
                Ok(())
            }
        })
    }

    pub fn decode(&mut self, mut input: &[u8], each: &mut impl FnMut(u8, &[u8]) -> io::Result<()>) -> io::Result<()> {
        while !input.is_empty() && self.close.is_none() {
            let Some(left) = self.payload else {
                self.header[self.have] = input[0];
                self.have += 1;
                input = &input[1..];
                self.start(each)?;
                continue;
            };
            let take = usize::try_from(left).unwrap_or(usize::MAX).min(input.len());
            let (now, rest) = input.split_at(take);
            input = rest;
            let target = if self.header[0] & 0x0f >= CLOSE { &mut self.control } else { &mut self.message };
            if self.masked {
                let key = &self.header[self.have - 4..self.have];
                let start = self.mask_at;
                target.extend(now.iter().enumerate().map(|(at, byte)| byte ^ key[(start + at) & 3]));
                self.mask_at = (start + take) & 3;
            } else {
                target.extend_from_slice(now);
            }
            self.payload = Some(left - take as u64);
            if left == take as u64 {
                self.end(each)?;
            }
        }
        Ok(())
    }

    /// 帧头够了就解开它。
    fn start(&mut self, each: &mut impl FnMut(u8, &[u8]) -> io::Result<()>) -> io::Result<()> {
        if self.have < 2 {
            return Ok(());
        }
        if (self.header[1] & 0x80 != 0) != self.masked {
            return Err(io::Error::other("websocket: bad frame mask"));
        }
        let short = self.header[1] & 0x7f;
        let need = match short {
            126 => 4,
            127 => 10,
            _ => 2,
        };
        if self.have < need + 4 * usize::from(self.masked) {
            return Ok(());
        }
        let compressed = self.header[0] & 0x40 != 0;
        if self.header[0] & 0x30 != 0
            || compressed && (self.inflate.is_none() || self.header[0] & 0x0f != TEXT)
        {
            return Err(io::Error::other("websocket: bad frame header"));
        }
        let length = match need {
            2 => u64::from(short),
            _ => self.header[2..need].iter().fold(0u64, |n, &b| n << 8 | u64::from(b)),
        };
        let (fin, opcode) = (self.header[0] & 0x80 != 0, self.header[0] & 0x0f);
        match opcode {
            TEXT if !self.open => {
                self.open = true;
                self.compressed = compressed;
            }
            CONTINUATION if self.open => {}
            CLOSE | PING | PONG if fin && length <= 125 => self.control.clear(),
            _ => return Err(io::Error::other("websocket: unexpected frame")),
        }
        if opcode < CLOSE && length > MAX_MESSAGE.saturating_sub(self.message.len()) as u64 {
            return Err(io::Error::other("websocket: message exceeds 8 MiB"));
        }
        self.mask_at = 0;
        self.payload = Some(length);
        if length == 0 {
            self.end(each)?;
        }
        Ok(())
    }

    fn end(&mut self, each: &mut impl FnMut(u8, &[u8]) -> io::Result<()>) -> io::Result<()> {
        self.have = 0;
        self.payload = None;
        match self.header[0] & 0x0f {
            opcode @ (PING | PONG) => each(opcode, &self.control)?,
            CLOSE => {
                if self.control.len() == 1 {
                    return Err(io::Error::other("websocket: incomplete close code"));
                }
                // 没带码记成 1005。
                let (code, why) = match self.control.split_first_chunk() {
                    Some((code, why)) => (u16::from_be_bytes(*code), why),
                    None => (1005, &[][..]),
                };
                let why = std::str::from_utf8(why).map_err(io::Error::other)?;
                self.close = Some((code, format!("{code} {why}").trim_end().to_owned()));
                each(CLOSE, &self.control)?;
            }
            _ if self.header[0] & 0x80 != 0 => {
                self.open = false;
                let mut body = std::mem::take(&mut self.message);
                if self.compressed {
                    body = self.inflate.as_mut().ok_or_else(|| io::Error::other("websocket: unnegotiated compression"))?
                        .message(&mut body)?;
                }
                std::str::from_utf8(&body).map_err(io::Error::other)?;
                if self.record.as_mut().is_some_and(|record| body.len() > RECORD_MESSAGE || !record.end(&body)) {
                    self.record = None;
                }
                each(TEXT, &body)?;
            }
            _ => {}
        }
        Ok(())
    }
}

fn disconnected(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe | io::ErrorKind::NotConnected)
}

/// 返回关闭帧的状态码。客户端直接断开时返回 `None`。
pub async fn relay_messages(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    from_client: bool,
    mut edit: impl FnMut(u8, &[u8]) -> io::Result<Option<Bytes>>,
) -> io::Result<Option<u16>> {
    let mut decoder = Decoder { masked: from_client, ..Decoder::default() };
    let mut buffer = [0; READ];
    let mut out = BytesMut::new();
    loop {
        let read = match from.read(&mut buffer).await {
            Ok(0) if from_client => return Ok(None),
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "websocket: connection lost without a close frame")),
            Ok(read) => read,
            Err(error) if from_client && disconnected(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        let decoded = decoder.decode(&buffer[..read], &mut |opcode, raw| {
            let edited = edit(opcode, raw)?;
            pack(&mut out, true, opcode, edited.as_deref().unwrap_or(raw), from_client)
        });
        if !out.is_empty() {
            let written = async {
                to.write_all(&out).await?;
                to.flush().await
            }.await;
            if let Err(error) = written {
                if !from_client && decoded.is_ok() && disconnected(&error) {
                    return Ok(None);
                }
                return Err(error);
            }
            out.clear();
        }
        decoded?;
        if let Some((code, _)) = decoder.close {
            return Ok(Some(code));
        }
    }
}

/// 交给连接后，首次写之前销毁仍可明确拒绝；开始写之后的错误只能判为未知。
pub struct Interrupt {
    pub payload: Bytes,
    pub receipt: Option<oneshot::Sender<bool>>,
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        if let Some(receipt) = self.receipt.take() {
            let _ = receipt.send(false);
        }
    }
}

/// 一条升级后的连接上的一轮回答。
pub(crate) struct Turn<T> {
    io: T,
    out: BytesMut,
    /// 还没组帧的请求内容。
    rest: Bytes,
    /// 请求还没发完时上游已经说的话，下次读的时候先交出去。
    heard: BytesMut,
    decoder: Decoder,
    pending_error: Option<io::Error>,
    interrupt_flush: Option<oneshot::Sender<bool>>,
}

impl<T: AsyncRead + AsyncWrite + Unpin> Turn<T> {
    fn new(io: T, message: Bytes, inflate: Option<Inflate>) -> io::Result<Turn<T>> {
        let (out, heard) = (BytesMut::new(), BytesMut::new());
        let decoder = Decoder { inflate, ..Decoder::default() };
        let mut turn = Turn { io, out, rest: message, heard, decoder, pending_error: None, interrupt_flush: None };
        turn.cut(TEXT)?;
        Ok(turn)
    }

    /// 从请求里切下一片排进待发。时间 O(片)。
    fn cut(&mut self, opcode: u8) -> io::Result<()> {
        let now = self.rest.split_to(self.rest.len().min(FRAGMENT));
        part(&mut self.out, self.rest.is_empty(), opcode, &now)
    }

    /// 不等待地收下已经到了的帧，ping 的回应排进待发。
    fn poll_hear(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        let mut space = [0; READ];
        loop {
            let mut read = ReadBuf::new(&mut space);
            match Pin::new(&mut self.io).poll_read(cx, &mut read) {
                Poll::Pending => return Ok(()),
                Poll::Ready(Err(e)) => return Err(e),
                Poll::Ready(Ok(())) => {}
            }
            if read.filled().is_empty() {
                return Err(io::Error::other("websocket: connection lost without a close frame"));
            }
            self.decoder.feed(read.filled(), &mut self.heard, &mut self.out)?;
            if self.heard.len() > MAX_MESSAGE || self.out.len() > MAX_MESSAGE {
                return Err(io::Error::other("websocket: too much data while sending the request"));
            }
            if self.decoder.close.is_some() {
                return Ok(());
            }
        }
    }

    /// 复用前看一眼：对端关了，或空闲时来了数据消息，返回 true。ping 的回应排进待发。
    fn poll_stale(&mut self, cx: &mut Context<'_>) -> io::Result<bool> {
        let mut space = [0; 256];
        let mut events = BytesMut::new();
        loop {
            let mut read = ReadBuf::new(&mut space);
            match Pin::new(&mut self.io).poll_read(cx, &mut read) {
                Poll::Pending => {
                    let data_header = self.decoder.have != 0 && self.decoder.header[0] & 0x0f < CLOSE;
                    return Ok(self.decoder.close.is_some() || self.decoder.open || data_header);
                }
                Poll::Ready(Err(error)) => return Err(error),
                Poll::Ready(Ok(())) => {}
            }
            if read.filled().is_empty() {
                return Ok(true);
            }
            self.decoder.feed(read.filled(), &mut events, &mut self.out)?;
            if self.decoder.close.is_some() || !events.is_empty() {
                return Ok(true);
            }
        }
    }

    /// 片间收到关闭帧时保留未发的尾部，供 first 判定重放。
    async fn send(&mut self) -> io::Result<bool> {
        let first = match self.io.write(&self.out).await {
            Ok(0) => return Ok(false),
            Ok(n) => n,
            Err(error) => {
                log::debug!("WebSocket 首次写入失败：{error}");
                return Ok(false);
            }
        };
        let mut offset = first;
        loop {
            self.io.write_all(&self.out[offset..]).await?;
            self.out.clear();
            offset = 0;
            self.io.flush().await?;
            if self.rest.is_empty() || self.decoder.close.is_some() {
                return Ok(true);
            }
            std::future::poll_fn(|cx| Poll::Ready(self.poll_hear(cx))).await?;
            if self.decoder.close.is_none() {
                self.cut(CONTINUATION)?;
            }
        }
    }

    /// 只有完整结束的连接能接着用。
    fn reusable(self) -> Option<(T, Option<Inflate>)> {
        let d = &self.decoder;
        let sent = self.out.is_empty() && self.rest.is_empty() && self.heard.is_empty();
        (self.pending_error.is_none() && d.close.is_none() && !d.open && d.have == 0 && d.payload.is_none() && sent)
            .then_some((self.io, self.decoder.inflate))
    }

    /// 写出排着的帧。写不动时留着下次写。
    fn poll_send(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        while !self.out.is_empty() {
            match Pin::new(&mut self.io).poll_write(cx, &self.out) {
                Poll::Ready(Ok(0)) => return Err(io::ErrorKind::WriteZero.into()),
                Poll::Ready(Ok(n)) => self.out.advance(n),
                Poll::Ready(Err(e)) => return Err(e),
                Poll::Pending => return Ok(()),
            }
        }
        match Pin::new(&mut self.io).poll_flush(cx) {
            Poll::Ready(Ok(())) => {
                if let Some(receipt) = self.interrupt_flush.take() {
                    let _ = receipt.send(true);
                }
                Ok(())
            }
            Poll::Ready(Err(error)) => Err(error),
            Poll::Pending => Ok(()),
        }
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> Body for Turn<T> {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let this = self.get_mut();
        if !this.heard.is_empty() {
            return Poll::Ready(Some(Ok(Frame::data(this.heard.split().freeze()))));
        }
        if let Some(error) = this.pending_error.take() {
            return Poll::Ready(Some(Err(error)));
        }
        let mut space = [0; READ];
        loop {
            if let Err(e) = this.poll_send(cx) {
                return Poll::Ready(Some(Err(e)));
            }
            if let Some((_, why)) = &this.decoder.close {
                return Poll::Ready(Some(Err(io::Error::other(format!("websocket: closed {why}")))));
            }
            let mut read = ReadBuf::new(&mut space);
            match Pin::new(&mut this.io).poll_read(cx, &mut read) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Some(Err(e))),
                Poll::Ready(Ok(())) => {}
            }
            if read.filled().is_empty() {
                return Poll::Ready(Some(Err(io::Error::other("websocket: connection lost without a close frame"))));
            }
            let mut events = BytesMut::new();
            let result = this.decoder.feed(read.filled(), &mut events, &mut this.out);
            if !events.is_empty() {
                this.pending_error = result.and_then(|()| this.poll_send(cx)).err();
                return Poll::Ready(Some(Ok(Frame::data(events.freeze()))));
            }
            if let Err(error) = result {
                return Poll::Ready(Some(Err(error)));
            }
        }
    }
}

/// 账号，加上地址、代理、客户端密钥、下游会话和握手头合起来的哈希。没有会话的请求不进池。
pub type Key = (u32, u64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub key: Key,
    pub id: u64,
    pub session: u64,
}

pub struct Conn<T> {
    io: T,
    /// 记录里的连接编号，从 1 起。
    pub id: u64,
    born: Instant,
    pub last: Option<Last>,
}

/// 这条连接上一轮的记录。空间 O(上一轮的输出)。
pub struct Last(Turned);

/// 空闲连接和握手冷却。一键一条连接；取走即独占，正忙时调用方另开一条。各操作 O(1)，清理 O(条数)。
pub struct Pool<T> {
    idle: Mutex<(HashMap<Key, (Conn<T>, Instant)>, usize)>,
    cooled: Mutex<HashMap<(u32, String), Instant>>,
    ids: AtomicU64,
}

impl<T> Default for Pool<T> {
    fn default() -> Pool<T> {
        Pool { idle: Mutex::default(), cooled: Mutex::default(), ids: AtomicU64::new(0) }
    }
}

impl<T> Pool<T> {
    pub fn opened(&self, io: T) -> Conn<T> {
        Conn { io, id: self.ids.fetch_add(1, Relaxed) + 1, born: Instant::now(), last: None }
    }

    pub fn take(&self, key: Key, needed: Option<u64>) -> Option<Conn<T>> {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if needed.is_some_and(|id| idle.0.get(&key).is_none_or(|(conn, _)| conn.id != id)) {
            return None;
        }
        let (conn, since) = idle.0.remove(&key)?;
        if let Some(last) = &conn.last {
            idle.1 -= last.0.bytes;
        }
        (conn.born.elapsed() < LIFETIME && since.elapsed() < IDLE_CLOSE).then_some(conn)
    }

    /// 满了或这个键已经有一条，就关掉。
    pub fn put(&self, key: Key, mut conn: Conn<T>) {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        let (connections, bytes) = &mut *idle;
        if connections.len() < MAX_IDLE && conn.born.elapsed() < LIFETIME
            && let std::collections::hash_map::Entry::Vacant(slot) = connections.entry(key)
        {
            if let Some(last) = &conn.last {
                if *bytes + last.0.bytes <= IDLE_RECORD_BYTES {
                    *bytes += last.0.bytes;
                } else {
                    conn.last = None;
                }
            }
            slot.insert((conn, Instant::now()));
        }
    }

    pub fn cool(&self, account: u32, url: &str) {
        let until = Instant::now() + COOLDOWN;
        self.cooled.lock().unwrap_or_else(PoisonError::into_inner).insert((account, url.to_owned()), until);
    }

    pub fn cooling(&self, account: u32, url: &str) -> bool {
        let cooled = self.cooled.lock().unwrap_or_else(PoisonError::into_inner);
        cooled.get(&(account, url.to_owned())).is_some_and(|until| *until > Instant::now())
    }

    pub fn sweep(&self) {
        let now = Instant::now();
        {
            let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            let (connections, bytes) = &mut *idle;
            connections.retain(|_, (conn, since)| {
                let keep = conn.born.elapsed() < LIFETIME && since.elapsed() < IDLE_CLOSE;
                if !keep && let Some(last) = &conn.last {
                    *bytes -= last.0.bytes;
                }
                keep
            });
        }
        self.cooled.lock().unwrap_or_else(PoisonError::into_inner).retain(|_, until| *until > now);
    }
}

pub struct Socket {
    pub affinity: Option<Arc<super::references::Affinity>>,
    io: TokioIo<Upgraded>,
    inflate: Option<Inflate>,
}

/// 退回 HTTP 的原因，记录里存这个数。
pub const FALLBACK_COOLING: u8 = 1;
pub(crate) const FALLBACK_STATUS: u8 = 2;
pub(crate) const FALLBACK_CONNECT: u8 = 3;
pub(crate) const FALLBACK_TIMEOUT: u8 = 4;
pub(crate) const FALLBACK_UPGRADE: u8 = 5;
/// 请求体不是 JSON 对象，发不成消息。
pub const FALLBACK_BODY: u8 = 6;
/// 一条消息都没给就发了关闭帧。
pub const FALLBACK_CLOSED: u8 = 7;

impl Unopened {
    /// 记进请求记录的原文。
    pub fn detail(&self) -> String {
        match self {
            Unopened::Transport(e) => crate::chain(e),
            Unopened::Timeout => "handshake timeout".to_owned(),
            Unopened::Refused(response) => format!("HTTP {}", response.status().as_u16()),
            Unopened::Upgrade(e) => e.to_string(),
        }
    }

    pub fn reason(&self) -> u8 {
        match self {
            Unopened::Transport(_) => FALLBACK_CONNECT,
            Unopened::Timeout => FALLBACK_TIMEOUT,
            Unopened::Refused(_) => FALLBACK_STATUS,
            Unopened::Upgrade(_) => FALLBACK_UPGRADE,
        }
    }
}

/// 一轮进行中的回答。何时结束由调用方的旁路解析决定；丢掉时完好的连接还回池。
pub struct Live {
    pub affinity: Option<Arc<super::references::Affinity>>,
    turn: Option<Turn<TokioIo<Upgraded>>>,
    pool: Arc<Pool<Socket>>,
    key: Option<Key>,
    id: u64,
    born: Instant,
    /// `first` 收下、还没交出去的消息。
    early: Option<Bytes>,
    /// 收到终止事件后是它成没成功。
    over: Option<bool>,
    /// 这一轮发出去的输入。
    sent: Option<Sent>,
    interrupt: Option<oneshot::Receiver<Interrupt>>,
}

impl Live {
    pub fn new(pool: Arc<Pool<Socket>>, key: Option<Key>, conn: Conn<Socket>, message: Message) -> io::Result<Live> {
        let Conn { io: Socket { io, inflate, affinity }, id, born, .. } = conn;
        let Message { text, sent, .. } = message;
        let mut turn = Turn::new(io, text, inflate)?;
        turn.decoder.record = sent.is_some().then(Record::default);
        Ok(Live { affinity, turn: Some(turn), pool, key, id, born, early: None, over: None, sent, interrupt: None })
    }

    pub fn interrupt_handle(&mut self) -> oneshot::Sender<Interrupt> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.interrupt = Some(rx);
        tx
    }

    /// 第一条消息说上游找不到要续的回复。
    pub fn lost(&self) -> bool {
        let early = self.early.as_deref().unwrap_or_default();
        let first = memchr::memmem::find(early, b"\n\n").map_or(early, |end| &early[..end]);
        let Some(data) = first.strip_prefix(b"data: ") else { return false };
        let mut joined = Vec::new();
        let json = if data.contains(&b'\n') {
            for line in first.split(|&b| b == b'\n') {
                let Some(line) = line.strip_prefix(b"data: ") else { return false };
                joined.extend_from_slice(line);
                joined.push(b'\n');
            }
            joined.as_slice()
        } else {
            data
        };
        let Ok(event) = serde_json::from_slice::<Value>(json) else { return false };
        matches!(event["type"].as_str(), Some("error" | "response.failed")) && previous_missing(&event)
    }

    /// 发出请求。`reused` 的连接先探一下是不是已经被关了：返回 `false` 表示已经关了，一个字节都没写，可以换连接发。
    /// 返回错误时请求可能已经写出去一部分或全部，不能重发。
    pub async fn send(&mut self, reused: bool) -> io::Result<bool> {
        let Some(turn) = &mut self.turn else { return Ok(true) };
        if reused {
            match std::future::poll_fn(|cx| Poll::Ready(turn.poll_stale(cx))).await {
                Ok(true) => return Ok(false),
                Ok(false) => {}
                Err(error) => {
                    log::debug!("WebSocket 在写入前失效：{error}");
                    return Ok(false);
                }
            }
        }
        turn.send().await
    }

    /// 只有结束请求的分片尚未发送时，才允许退回 HTTP。
    pub async fn first(
        &mut self,
        whole: bool,
        idle: Duration,
        mut first_byte: impl FnMut(Instant),
    ) -> io::Result<Option<String>> {
        let Some(turn) = &mut self.turn else { return Ok(None) };
        if let Some((_, why)) = &turn.decoder.close && !turn.rest.is_empty() && turn.heard.is_empty() {
            return Ok(Some(why.clone()));
        }
        let mut early = BytesMut::new();
        let got = loop {
            let got = if idle.is_zero() {
                turn.frame().await
            } else {
                tokio::time::timeout(idle, turn.frame()).await.map_err(|_| io::ErrorKind::TimedOut)?
            };
            let Some(Ok(frame)) = got else { break got };
            let start = early.len().saturating_sub(1);
            if let Some(data) = frame.data_ref() {
                if early.is_empty() && !data.is_empty() {
                    first_byte(Instant::now());
                }
                early.extend_from_slice(data);
            }
            if !whole || !turn.decoder.open || memchr::memmem::find(&early[start..], b"\n\n").is_some() {
                self.early = Some(early.freeze());
                return Ok(None);
            }
        };
        got.transpose().map(|_| None)
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn over(&mut self, good: bool) {
        if self.over.is_some() {
            return;
        }
        self.over = Some(good);
        let turn = self.turn.take();
        if !good {
            return;
        }
        if let (Some(key), Some(mut turn)) = (self.key, turn) {
            let record = turn.decoder.record.take();
            let last = record.zip(self.sent.take()).and_then(|(record, sent)| {
                let id = record.done?;
                let bytes = record.kept + id.capacity() + size_of::<Turned>();
                Some(Last(Turned { id, sent, output: record.output.into_boxed_slice(), bytes }))
            });
            if let Some((io, inflate)) = turn.reusable() {
                self.pool.put(key, Conn { io: Socket { io, inflate, affinity: self.affinity.clone() }, id: self.id, born: self.born, last });
            }
        }
    }
}

pub fn previous_missing(event: &Value) -> bool {
    let lost = "previous_response_not_found";
    event["code"] == lost || event["error"]["code"] == lost || event["response"]["error"]["code"] == lost
}


impl Body for Live {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let this = self.get_mut();
        if let Some(early) = this.early.take() {
            return Poll::Ready(Some(Ok(Frame::data(early))));
        }
        match &mut this.turn {
            Some(turn) if this.over.is_none() => {
                if let Some(rx) = &mut this.interrupt {
                    match Pin::new(rx).poll(cx) {
                        Poll::Ready(Ok(mut interrupt)) => {
                            this.interrupt = None;
                            this.key = None;
                            if let Err(e) = frame(&mut turn.out, TEXT, &interrupt.payload) {
                                return Poll::Ready(Some(Err(e)));
                            }
                            turn.interrupt_flush = interrupt.receipt.take();
                        }
                        Poll::Ready(Err(_)) => this.interrupt = None,
                        Poll::Pending => {}
                    }
                }
                Pin::new(turn).poll_frame(cx)
            }
            _ => Poll::Ready(None),
        }
    }
}
