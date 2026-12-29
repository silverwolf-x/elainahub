//! 上游 WebSocket（Codex 的 Responses）的客户端一侧，见 docs/plans/96-websocket.md。
//! 收到的消息边收边改写成 SSE 的 `data:` 事件，转换和记账照旧。时间 O(收发字节)，空间 O(一次读取)。
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use aws_lc_rs::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use aws_lc_rs::rand;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::{Buf, BufMut, Bytes, BytesMut};
use http_body_util::BodyExt as _;
use hyper::body::{Body, Frame, Incoming};
use hyper::header::{CONNECTION, HeaderMap, HeaderName, HeaderValue, UPGRADE};
use hyper::upgrade::Upgraded;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio::time::{Instant, timeout};

use crate::forward::upload::SendBody;
use crate::forward::upstream::HttpClient;

const MAX_MESSAGE: u64 = 32 * 1024 * 1024;
const HANDSHAKE: Duration = Duration::from_secs(15);
/// 发一条请求最久这么长。
const SEND: Duration = Duration::from_secs(60);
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
const READ: usize = 16 * 1024;

const CONTINUATION: u8 = 0;
const TEXT: u8 = 1;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

/// 把请求头改成握手头，返回用来核对回应的键。下游带了 `OpenAI-Beta` 就用下游的。
fn handshake(headers: &mut HeaderMap) -> io::Result<String> {
    let mut nonce = [0; 16];
    rand::fill(&mut nonce).map_err(|_| io::Error::other("random"))?;
    let key = STANDARD.encode(nonce);
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(HeaderName::from_static("sec-websocket-version"), HeaderValue::from_static("13"));
    let value = HeaderValue::from_str(&key).map_err(io::Error::other)?;
    headers.insert(HeaderName::from_static("sec-websocket-key"), value);
    headers
        .entry(HeaderName::from_static("openai-beta"))
        .or_insert(HeaderValue::from_static("responses_websockets=2026-02-06"));
    Ok(key)
}

/// 101 回应里的 `sec-websocket-accept` 对不对。
fn accepted(headers: &HeaderMap, key: &str) -> bool {
    let text = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let want = STANDARD.encode(digest(&SHA1_FOR_LEGACY_USE_ONLY, text.as_bytes()));
    headers.get("sec-websocket-accept").is_some_and(|v| v.as_bytes() == want.as_bytes())
}

/// 握手没成。
pub(crate) enum Unopened {
    Transport(hyper_util::client::legacy::Error),
    Timeout,
    /// 上游回的不是 101。
    Refused(Box<Response<Incoming>>),
    /// 101 之后对不上或升级失败。
    Upgrade(io::Error),
}

/// 这个状态码能不能改走 HTTP。401、403、429 这类要按判定表处理。
pub(crate) fn falls_back(status: StatusCode) -> bool {
    matches!(status.as_u16(), 426 | 404 | 405 | 501 | 502 | 503)
}

/// 经现有的连接器握手，代理、TLS、地址检查和 HTTP 相同。`request` 带空请求体和上游要的头。
pub(crate) async fn open(client: &HttpClient, mut request: Request<SendBody>) -> Result<(HeaderMap, TokioIo<Upgraded>), Unopened> {
    *request.method_mut() = Method::GET;
    let key = handshake(request.headers_mut()).map_err(Unopened::Upgrade)?;
    let upgrade = async {
        let mut response = client.request(request).await.map_err(Unopened::Transport)?;
        if response.status() != StatusCode::SWITCHING_PROTOCOLS {
            return Err(Unopened::Refused(Box::new(response)));
        }
        if !accepted(response.headers(), &key) {
            return Err(Unopened::Upgrade(io::Error::other("websocket: bad accept")));
        }
        let io = hyper::upgrade::on(&mut response).await.map_err(|e| Unopened::Upgrade(io::Error::other(e)))?;
        Ok::<_, Unopened>((std::mem::take(response.headers_mut()), TokioIo::new(io)))
    };
    timeout(HANDSHAKE, upgrade).await.unwrap_or(Err(Unopened::Timeout))
}

/// HTTP 的请求体改成一条 `response.create` 消息。不是 JSON 对象返回 `None`。
/// 只动最外层的键，里面的原文照抄：大整数不变，工具参数的键也不换次序。
pub(crate) fn create(body: &[u8]) -> Option<Vec<u8>> {
    let mut all: BTreeMap<String, Box<RawValue>> = serde_json::from_slice(body).ok()?;
    all.remove("stream");
    all.remove("background");
    all.insert("type".to_owned(), RawValue::from_string(r#""response.create""#.to_owned()).ok()?);
    serde_json::to_vec(&all).ok()
}

/// 组一个不分片的客户端帧。
fn frame(out: &mut BytesMut, opcode: u8, payload: &[u8]) -> io::Result<()> {
    part(out, true, opcode, payload)
}

/// 组一个客户端帧，必须掩码。`fin` 表示这是消息的最后一片。
fn part(out: &mut BytesMut, fin: bool, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let mut mask = [0; 4];
    rand::fill(&mut mask).map_err(|_| io::Error::other("random"))?;
    out.put_u8(u8::from(fin) << 7 | opcode);
    match payload.len() {
        n @ 0..126 => out.put_u8(0x80 | n as u8),
        n @ 126..=0xffff => {
            out.put_u8(0x80 | 126);
            out.put_u16(n as u16);
        }
        n => {
            out.put_u8(0x80 | 127);
            out.put_u64(n as u64);
        }
    }
    out.put_slice(&mask);
    out.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    Ok(())
}

/// 服务端帧的拆解状态，可以在任意字节处断开。
#[derive(Default)]
struct Decoder {
    header: [u8; 10],
    have: usize,
    /// 帧头读完后是正文剩下的字节数。
    payload: Option<u64>,
    control: Vec<u8>,
    /// 正在收一条文本消息，可能分了片。
    open: bool,
    length: u64,
    /// 对端的关闭帧：码和原因。
    close: Option<String>,
}

impl Decoder {
    /// SSE 事件写进 `events`，要回给上游的帧写进 `replies`。
    fn feed(&mut self, mut input: &[u8], events: &mut BytesMut, replies: &mut BytesMut) -> io::Result<()> {
        while !input.is_empty() && self.close.is_none() {
            let Some(left) = self.payload else {
                self.header[self.have] = input[0];
                self.have += 1;
                input = &input[1..];
                self.start(events, replies)?;
                continue;
            };
            let take = usize::try_from(left).unwrap_or(usize::MAX).min(input.len());
            let (now, rest) = input.split_at(take);
            input = rest;
            if self.header[0] & 0x0f >= CLOSE {
                self.control.extend_from_slice(now);
            } else {
                let mut from = 0;
                for at in memchr::memchr_iter(b'\n', now) {
                    events.put_slice(&now[from..=at]);
                    events.put_slice(b"data: ");
                    from = at + 1;
                }
                events.put_slice(&now[from..]);
            }
            self.payload = Some(left - take as u64);
            if left == take as u64 {
                self.end(events, replies)?;
            }
        }
        Ok(())
    }

    /// 帧头够了就解开它。
    fn start(&mut self, events: &mut BytesMut, replies: &mut BytesMut) -> io::Result<()> {
        if self.have < 2 {
            return Ok(());
        }
        let short = self.header[1] & 0x7f;
        let need = match short {
            126 => 4,
            127 => 10,
            _ => 2,
        };
        if self.have < need {
            return Ok(());
        }
        if self.header[0] & 0x70 != 0 || self.header[1] & 0x80 != 0 {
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
                self.length = 0;
                events.put_slice(b"data: ");
            }
            CONTINUATION if self.open => {}
            CLOSE | PING | PONG if fin && length <= 125 => self.control.clear(),
            _ => return Err(io::Error::other("websocket: unexpected frame")),
        }
        if opcode < CLOSE {
            self.length = self.length.saturating_add(length);
            if self.length > MAX_MESSAGE {
                return Err(io::Error::other("websocket: message too large"));
            }
        }
        self.payload = Some(length);
        if length == 0 {
            self.end(events, replies)?;
        }
        Ok(())
    }

    fn end(&mut self, events: &mut BytesMut, replies: &mut BytesMut) -> io::Result<()> {
        self.have = 0;
        self.payload = None;
        match self.header[0] & 0x0f {
            PING => frame(replies, PONG, &self.control)?,
            CLOSE => {
                // 没带码记成 1005。
                let (code, why) = match self.control.split_first_chunk() {
                    Some((code, why)) => (u16::from_be_bytes(*code), why),
                    None => (1005, &[][..]),
                };
                self.close = Some(format!("{code} {}", String::from_utf8_lossy(why)).trim_end().to_owned());
                frame(replies, CLOSE, &self.control)?;
            }
            PONG => {}
            _ if self.header[0] & 0x80 != 0 => {
                self.open = false;
                events.put_slice(b"\n\n");
            }
            _ => {}
        }
        Ok(())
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
}

impl<T: AsyncRead + AsyncWrite + Unpin> Turn<T> {
    pub(crate) fn new(io: T, message: Bytes) -> io::Result<Turn<T>> {
        let (out, heard) = (BytesMut::new(), BytesMut::new());
        let mut turn = Turn { io, out, rest: message, heard, decoder: Decoder::default() };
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
            if self.decoder.close.is_some() {
                return Ok(());
            }
        }
    }

    /// 复用前看一眼：对端关了，或空闲时来了数据消息，返回 true。ping 的回应排进待发。
    fn poll_stale(&mut self, cx: &mut Context<'_>) -> bool {
        let mut space = [0; 256];
        let mut events = BytesMut::new();
        loop {
            let mut read = ReadBuf::new(&mut space);
            match Pin::new(&mut self.io).poll_read(cx, &mut read) {
                Poll::Pending => return self.decoder.close.is_some() || !events.is_empty(),
                Poll::Ready(Err(_)) => return true,
                Poll::Ready(Ok(())) => {}
            }
            let bad = read.filled().is_empty() || self.decoder.feed(read.filled(), &mut events, &mut self.out).is_err();
            if bad || self.decoder.close.is_some() || !events.is_empty() {
                return true;
            }
        }
    }

    /// 把排着的帧发完。出错说明上游没收到完整的请求。
    async fn send(&mut self) -> io::Result<()> {
        loop {
            self.io.write_all(&self.out).await?;
            self.out.clear();
            self.io.flush().await?;
            if self.rest.is_empty() {
                return Ok(());
            }
            std::future::poll_fn(|cx| Poll::Ready(self.poll_hear(cx))).await?;
            if self.decoder.close.is_some() {
                // 关闭帧之后不能再发数据。上游没收到完整请求，`first` 会把关闭的原因交出去。
                self.rest.clear();
            } else {
                self.cut(CONTINUATION)?;
            }
        }
    }

    /// 只有完整结束的连接能接着用。
    pub(crate) fn reusable(self) -> Option<T> {
        let d = &self.decoder;
        let sent = self.out.is_empty() && self.rest.is_empty() && self.heard.is_empty();
        (d.close.is_none() && !d.open && d.have == 0 && d.payload.is_none() && sent).then_some(self.io)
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
            Poll::Ready(result) => result,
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
        let mut space = [0; READ];
        loop {
            if let Err(e) = this.poll_send(cx) {
                return Poll::Ready(Some(Err(e)));
            }
            if let Some(why) = &this.decoder.close {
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
            if let Err(e) = this.decoder.feed(read.filled(), &mut events, &mut this.out) {
                return Poll::Ready(Some(Err(e)));
            }
            if !events.is_empty() {
                // 排着的回应（pong、close）下次进来时先写；这里先试一次。
                if let Err(e) = this.poll_send(cx) {
                    return Poll::Ready(Some(Err(e)));
                }
                return Poll::Ready(Some(Ok(Frame::data(events.freeze()))));
            }
        }
    }
}

/// 账号，加上地址、代理、客户端密钥、下游会话和握手头合起来的哈希。没有会话的请求不进池。
pub(crate) type Key = (u32, u64);

pub(crate) struct Conn<T> {
    io: T,
    /// 记录里的连接编号，从 1 起。
    pub(crate) id: u64,
    born: Instant,
}

/// 空闲连接和握手冷却。一键一条连接；取走即独占，正忙时调用方另开一条。各操作 O(1)，清理 O(条数)。
pub(crate) struct Pool<T> {
    idle: Mutex<HashMap<Key, (Conn<T>, Instant)>>,
    cooled: Mutex<HashMap<(u32, String), Instant>>,
    ids: AtomicU64,
}

impl<T> Default for Pool<T> {
    fn default() -> Pool<T> {
        Pool { idle: Mutex::default(), cooled: Mutex::default(), ids: AtomicU64::new(0) }
    }
}

impl<T> Pool<T> {
    pub(crate) fn opened(&self, io: T) -> Conn<T> {
        Conn { io, id: self.ids.fetch_add(1, Relaxed) + 1, born: Instant::now() }
    }

    pub(crate) fn take(&self, key: Key) -> Option<Conn<T>> {
        let (conn, since) = self.idle.lock().unwrap_or_else(PoisonError::into_inner).remove(&key)?;
        (conn.born.elapsed() < LIFETIME && since.elapsed() < IDLE_CLOSE).then_some(conn)
    }

    /// 满了或这个键已经有一条，就关掉。
    pub(crate) fn put(&self, key: Key, conn: Conn<T>) {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if idle.len() < MAX_IDLE && conn.born.elapsed() < LIFETIME {
            idle.entry(key).or_insert((conn, Instant::now()));
        }
    }

    pub(crate) fn cool(&self, account: u32, url: &str) {
        let until = Instant::now() + COOLDOWN;
        self.cooled.lock().unwrap_or_else(PoisonError::into_inner).insert((account, url.to_owned()), until);
    }

    pub(crate) fn cooling(&self, account: u32, url: &str) -> bool {
        let cooled = self.cooled.lock().unwrap_or_else(PoisonError::into_inner);
        cooled.get(&(account, url.to_owned())).is_some_and(|until| *until > Instant::now())
    }

    pub(crate) fn sweep(&self) {
        let now = Instant::now();
        self.idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, (conn, since)| conn.born.elapsed() < LIFETIME && since.elapsed() < IDLE_CLOSE);
        self.cooled.lock().unwrap_or_else(PoisonError::into_inner).retain(|_, until| *until > now);
    }
}

pub(crate) type Socket = TokioIo<Upgraded>;

/// 退回 HTTP 的原因，记录里存这个数。
pub(crate) const FALLBACK_COOLING: u8 = 1;
pub(crate) const FALLBACK_STATUS: u8 = 2;
pub(crate) const FALLBACK_CONNECT: u8 = 3;
pub(crate) const FALLBACK_TIMEOUT: u8 = 4;
pub(crate) const FALLBACK_UPGRADE: u8 = 5;
/// 请求体不是 JSON 对象，发不成消息。
pub(crate) const FALLBACK_BODY: u8 = 6;
/// 一条消息都没给就发了关闭帧。
pub(crate) const FALLBACK_CLOSED: u8 = 7;

impl Unopened {
    /// 记进请求记录的原文。
    pub(crate) fn detail(&self) -> String {
        match self {
            Unopened::Transport(e) => crate::chain(e),
            Unopened::Timeout => "handshake timeout".to_owned(),
            Unopened::Refused(response) => format!("HTTP {}", response.status().as_u16()),
            Unopened::Upgrade(e) => e.to_string(),
        }
    }

    pub(crate) fn reason(&self) -> u8 {
        match self {
            Unopened::Transport(_) => FALLBACK_CONNECT,
            Unopened::Timeout => FALLBACK_TIMEOUT,
            Unopened::Refused(_) => FALLBACK_STATUS,
            Unopened::Upgrade(_) => FALLBACK_UPGRADE,
        }
    }
}

/// 一轮进行中的回答。何时结束由调用方的旁路解析决定；丢掉时完好的连接还回池。
pub(crate) struct Live {
    turn: Option<Turn<Socket>>,
    pool: Arc<Pool<Socket>>,
    key: Option<Key>,
    id: u64,
    born: Instant,
    /// `first` 收下、还没交出去的消息。
    early: Option<Bytes>,
    /// 收到终止事件后是它成没成功。
    over: Option<bool>,
}

impl Live {
    pub(crate) fn new(pool: Arc<Pool<Socket>>, key: Option<Key>, conn: Conn<Socket>, message: Bytes) -> io::Result<Live> {
        let Conn { io, id, born } = conn;
        Ok(Live { turn: Some(Turn::new(io, message)?), pool, key, id, born, early: None, over: None })
    }

    /// 发出请求。`reused` 的连接先探一下是不是已经被关了：返回 `false` 表示已经关了，一个字节都没写，可以换连接发。
    /// 返回错误时请求可能已经写出去一部分或全部，不能重发。
    pub(crate) async fn send(&mut self, reused: bool) -> io::Result<bool> {
        let Some(turn) = &mut self.turn else { return Ok(true) };
        if reused && std::future::poll_fn(|cx| Poll::Ready(turn.poll_stale(cx))).await {
            return Ok(false);
        }
        timeout(SEND, turn.send()).await.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))?;
        Ok(true)
    }

    /// 等第一条消息，留给下一次读。返回 `Some` 是对端一条都没给就发了关闭帧。
    pub(crate) async fn first(&mut self) -> io::Result<Option<String>> {
        let Some(turn) = &mut self.turn else { return Ok(None) };
        let got = turn.frame().await;
        if let Some(Ok(frame)) = got {
            self.early = frame.into_data().ok();
            return Ok(None);
        }
        match &turn.decoder.close {
            Some(why) => Ok(Some(why.clone())),
            None => got.transpose().map(|_| None),
        }
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn over(&mut self, good: bool) {
        self.over.get_or_insert(good);
    }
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
            Some(turn) if this.over.is_none() => Pin::new(turn).poll_frame(cx),
            _ => Poll::Ready(None),
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        if self.over == Some(true)
            && let Some(key) = self.key
            && let Some(io) = self.turn.take().and_then(Turn::reusable)
        {
            self.pool.put(key, Conn { io, id: self.id, born: self.born });
        }
    }
}
