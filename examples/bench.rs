//! 直连与经网关的延迟对比。单个可执行文件，拷到别的机器上直接运行。
//! `--all-on <外部插件目录>` 换成另一项：插件全关和全开轮流测，比延迟、CPU 时间和内存分配。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::error::Error;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll};
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;
use elainahub::Gateway;
use http_body_util::BodyExt;
use hyper::body::{Body, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo};
use memchr::memmem;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

/// 模拟上游写出每一块的时刻。
static WROTE: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];
/// 模拟上游收完请求头的时刻。
static HEADED: AtomicU64 = AtomicU64::new(0);
const MARK: &[u8] = b"\"content\":\"token";
const CHAT: &str = "/v1/chat/completions";
const RESPONSES: &str = "/v1/responses";
const MESSAGES: &str = "/v1/messages";

/// 从程序开始算起的纳秒数，各个线程可以直接相减。
fn now() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_nanos() as u64
}

struct Conn {
    stream: TcpStream,
    buf: Vec<u8>,
    pos: usize,
    /// 最近一条消息的头收完的时刻。
    headed: u64,
}

impl Conn {
    fn new(stream: TcpStream) -> io::Result<Conn> {
        stream.set_nodelay(true)?;
        Ok(Conn { stream, buf: Vec::with_capacity(1 << 16), pos: 0, headed: 0 })
    }

    fn connect(addr: &str) -> io::Result<Conn> {
        let conn = Conn::new(TcpStream::connect(addr)?)?;
        conn.stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        Ok(conn)
    }

    fn fill(&mut self) -> io::Result<()> {
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        let mut chunk = [0u8; 1 << 16];
        let n = self.stream.read(&mut chunk)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.buf.extend_from_slice(&chunk[..n]);
        Ok(())
    }

    fn line(&mut self) -> io::Result<String> {
        loop {
            if let Some(i) = self.buf[self.pos..].windows(2).position(|w| w == b"\r\n") {
                let line = String::from_utf8_lossy(&self.buf[self.pos..self.pos + i]).into_owned();
                self.pos += i + 2;
                return Ok(line);
            }
            self.fill()?;
        }
    }

    fn take(&mut self, mut n: usize, out: &mut Vec<u8>) -> io::Result<()> {
        while n > 0 {
            if self.pos == self.buf.len() {
                self.fill()?;
            }
            let k = n.min(self.buf.len() - self.pos);
            out.extend_from_slice(&self.buf[self.pos..self.pos + k]);
            self.pos += k;
            n -= k;
        }
        Ok(())
    }

    /// 读一条完整的 HTTP 消息，返回首行。
    fn message(&mut self, body: &mut Vec<u8>) -> io::Result<String> {
        body.clear();
        let first_line = self.line()?;
        let mut length = 0usize;
        let mut chunked = false;
        loop {
            let line = self.line()?.to_ascii_lowercase();
            if line.is_empty() {
                break;
            }
            if let Some(v) = line.strip_prefix("content-length:") {
                length = v.trim().parse().map_err(invalid)?;
            } else if line.starts_with("transfer-encoding:") && line.contains("chunked") {
                chunked = true;
            }
        }
        self.headed = now();
        if chunked {
            loop {
                let line = self.line()?;
                let size = line.split(';').next().unwrap_or_default().trim();
                let size = usize::from_str_radix(size, 16).map_err(invalid)?;
                if size == 0 {
                    while !self.line()?.is_empty() {}
                    break;
                }
                self.take(size, body)?;
                self.line()?;
            }
        } else {
            self.take(length, body)?;
        }
        Ok(first_line)
    }
}

fn invalid(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

/// 模型名 `bench-g<间隔微秒>x<块数>` 表示按间隔发的流，别的名字回一个 JSON。
fn pace(body: &[u8]) -> Option<(u64, usize)> {
    let text = std::str::from_utf8(&body[..body.len().min(64)]).ok()?;
    let (gap, rest) = text.split_once("bench-g")?.1.split_once('x')?;
    let count = rest.split_once('"')?.0;
    Some((gap.parse().ok()?, count.parse().ok()?))
}

fn mock_reply(conn: &mut Conn, line: &str, pace: Option<(u64, usize)>) -> io::Result<()> {
    const HEADERS: &str = "HTTP/1.1 200 OK\r\nserver: mock\r\ndate: Thu, 01 Jan 2026 00:00:00 GMT\r\n\
        x-request-id: req_0123456789abcdef0123456789abcdef\r\ncf-ray: 8f0000000000abcd-SJC\r\n\
        cache-control: no-cache\r\n";
    let Some((gap, count)) = pace else {
        let body = if line.contains(MESSAGES) {
            r#"{"id":"msg_bench","type":"message","role":"assistant","model":"bench","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":12,"output_tokens":1}}"#
        } else if line.contains(RESPONSES) {
            r#"{"id":"resp_bench","object":"response","status":"completed","model":"bench","output":[{"type":"message","id":"msg_bench","role":"assistant","status":"completed","content":[{"type":"output_text","text":"ok","annotations":[]}]}],"usage":{"input_tokens":12,"output_tokens":1,"total_tokens":13}}"#
        } else {
            r#"{"id":"chatcmpl-bench","object":"chat.completion","model":"bench","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":1,"total_tokens":13}}"#
        };
        let response =
            format!("{HEADERS}content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        return conn.stream.write_all(response.as_bytes());
    };
    let head = format!("{HEADERS}content-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n");
    conn.stream.write_all(head.as_bytes())?;
    let chunk = |data: &str| format!("{:x}\r\n{data}\r\n", data.len());
    let delta = chunk(
        "data: {\"id\":\"chatcmpl-bench\",\"object\":\"chat.completion.chunk\",\"model\":\"bench-stream\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"token \"}}]}\n\n",
    );
    for wrote in &WROTE[..count] {
        if gap > 0 {
            thread::sleep(Duration::from_micros(gap));
        }
        wrote.store(now(), Relaxed);
        conn.stream.write_all(delta.as_bytes())?;
    }
    let last = chunk(
        "data: {\"model\":\"bench-stream\",\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":199}}\n\ndata: [DONE]\n\n",
    );
    conn.stream.write_all(format!("{last}0\r\n\r\n").as_bytes())
}

fn mock_serve(stream: TcpStream) -> io::Result<()> {
    OURS.set(true);
    let mut conn = Conn::new(stream)?;
    let mut body = Vec::new();
    loop {
        let line = conn.message(&mut body)?;
        HEADED.store(conn.headed, Relaxed);
        mock_reply(&mut conn, &line, pace(&body))?;
    }
}

fn start_mock(port: u16) -> io::Result<String> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let addr = listener.local_addr()?.to_string();
    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    thread::spawn(move || {
                        if let Err(e) = mock_serve(stream) {
                            use io::ErrorKind::{ConnectionAborted, ConnectionReset, UnexpectedEof};
                            if !matches!(e.kind(), UnexpectedEof | ConnectionReset | ConnectionAborted) {
                                eprintln!("模拟上游出错：{e}");
                            }
                        }
                    });
                }
                Err(e) => eprintln!("模拟上游接受连接失败：{e}"),
            }
        }
    });
    Ok(addr)
}

fn request(arm: &Arm, case: &Case) -> Vec<u8> {
    let (Arm { addr, key, .. }, Case { path, model, .. }) = (arm, case);
    let stream = case.chunks > 0;
    let (open, close) = match *path {
        RESPONSES => (r#""input":""#, r#""}"#),
        _ => (r#""messages":[{"role":"user","content":""#, r#""}]}"#),
    };
    let prefix = format!(r#"{{"model":"{model}","stream":{stream},{open}"#);
    let fill = case.size.saturating_sub(prefix.len() + close.len());
    let body = format!("{prefix}{}{close}", "x".repeat(fill));
    // Messages 请求装作 Claude Code，认客户端和粘性会话的插件才有活干。
    let agent = match *path {
        MESSAGES => {
            "claude-cli/2.0.0 (external, cli)\r\nx-claude-code-session-id: 0b7a8c15-a198-4840-9a35-a5f7fcde9206"
        }
        _ => "elainahub-bench/1",
    };
    format!(
        "POST {path} HTTP/1.1\r\nhost: {addr}\r\nauthorization: Bearer {key}\r\n\
         content-type: application/json\r\naccept: application/json\r\nuser-agent: {agent}\r\n\
         x-stainless-lang: js\r\nx-stainless-os: Windows\r\nx-stainless-arch: x64\r\n\
         x-stainless-runtime: node\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// 只转发、不看内容的最小中转，用来分清哪些耗时是 hyper 和系统的。
struct Passed {
    first: Option<Bytes>,
    rest: Incoming,
}

impl Body for Passed {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        if let Some(first) = self.first.take() {
            return Poll::Ready(Some(Ok(Frame::data(first))));
        }
        Pin::new(&mut self.rest).poll_frame(cx)
    }
}

type Failed = Box<dyn Error + Send + Sync>;

/// `hold` 表示像网关一样，等到第一块正文才把响应头交给客户端。
async fn pass(
    client: Client<HttpConnector, Incoming>,
    mock: Arc<str>,
    hold: bool,
    request: Request<Incoming>,
) -> Result<Response<Passed>, Failed> {
    let (mut parts, body) = request.into_parts();
    parts.uri = format!("http://{mock}{}", parts.uri.path()).parse()?;
    let (head, mut rest) = client.request(Request::from_parts(parts, body)).await?.into_parts();
    let first = match hold {
        true => rest.frame().await.transpose()?.and_then(|frame| frame.into_data().ok()),
        false => None,
    };
    Ok(Response::from_parts(head, Passed { first, rest }))
}

/// 运行时要一直留着，丢掉它中转就停了。
fn start_relay(mock: &str, hold: bool) -> io::Result<(String, Runtime)> {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let addr = listener.local_addr()?.to_string();
    let mock: Arc<str> = mock.into();
    runtime.spawn(async move {
        let mut connector = HttpConnector::new();
        connector.set_nodelay(true);
        let client: Client<HttpConnector, Incoming> = Client::builder(TokioExecutor::new()).build(connector);
        loop {
            let stream = match listener.accept().await {
                Ok((stream, _)) => stream,
                Err(e) => return eprintln!("中转接受连接失败：{e}"),
            };
            if let Err(e) = stream.set_nodelay(true) {
                eprintln!("中转设置连接失败：{e}");
            }
            let (client, mock) = (client.clone(), mock.clone());
            let service = service_fn(move |request| pass(client.clone(), mock.clone(), hold, request));
            tokio::spawn(async move {
                if let Err(e) = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await {
                    eprintln!("中转连接出错：{e}");
                }
            });
        }
    });
    Ok((addr, runtime))
}

/// 一个被测对象。
struct Arm {
    name: String,
    conn: Conn,
    addr: String,
    key: String,
}

impl Arm {
    fn new(name: &str, addr: &str, key: &str) -> Result<Arm, String> {
        let conn = Conn::connect(addr).map_err(|e| format!("连不上 {name}（{addr}）：{e}"))?;
        Ok(Arm { name: name.into(), conn, addr: addr.into(), key: key.into() })
    }
}

#[derive(Default)]
struct Samples {
    /// 第一块，从上游写出到客户端收到。
    first: Vec<f64>,
    /// 后面的每一块，同上。
    later: Vec<f64>,
    /// 从客户端发请求到全部收完。
    total: Vec<f64>,
    /// 客户端读了几次。
    reads: Vec<f64>,
    /// 从客户端发请求到上游收完请求头。
    headed: Vec<f64>,
}

fn micros(from: u64, to: u64) -> f64 {
    (to as f64 - from as f64) / 1e3
}

fn plain(arm: &mut Arm, req: &[u8], pause: u64, body: &mut Vec<u8>, out: &mut Samples) -> Result<(), String> {
    let fail = |e: io::Error| format!("请求失败：{e}");
    let start = now();
    // 有停顿时先发一半，看上游是不是已经收到了请求。
    let (early, late) = req.split_at(if pause > 0 { req.len() / 2 } else { 0 });
    if pause > 0 {
        arm.conn.stream.write_all(early).map_err(fail)?;
        thread::sleep(Duration::from_millis(pause));
    }
    arm.conn.stream.write_all(late).map_err(fail)?;
    let status = arm.conn.message(body).map_err(fail)?;
    let end = now();
    if !status.starts_with("HTTP/1.1 200") {
        return Err(format!("{}：非 200 响应：{status} {}", arm.name, String::from_utf8_lossy(body)));
    }
    out.total.push(micros(start, end));
    out.headed.push(micros(start, HEADED.load(Relaxed)));
    Ok(())
}

fn stream(arm: &mut Arm, req: &[u8], count: usize, buf: &mut Vec<u8>, out: &mut Samples) -> Result<(), String> {
    let fail = |e: io::Error| format!("流式请求失败：{e}");
    let start = now();
    arm.conn.stream.write_all(req).map_err(fail)?;
    buf.clear();
    let mut chunk = [0u8; 1 << 16];
    let (mut seen, mut scanned, mut reads) = (0, 0, 0u32);
    let (mut body, mut headed, mut done) = (Chunked::default(), false, false);
    while !done {
        let n = arm.conn.stream.read(&mut chunk).map_err(fail)?;
        let at = now();
        if n == 0 {
            return Err(format!("{}：流断了，收到 {}", arm.name, String::from_utf8_lossy(buf)));
        }
        reads += 1;
        if headed {
            done = body.feed(&chunk[..n])?;
        } else {
            buf.extend_from_slice(&chunk[..n]);
            if let Some(end) = memmem::find(buf, b"\r\n\r\n") {
                headed = true;
                done = body.feed(&buf[end + 4..])?;
            }
        }
        while let Some(i) = memmem::find(&body.text[scanned..], MARK) {
            scanned += i + MARK.len();
            if seen < count {
                let took = micros(WROTE[seen].load(Relaxed), at);
                if seen == 0 { out.first.push(took) } else { out.later.push(took) }
            }
            seen += 1;
        }
        if !buf.starts_with(b"HTTP/1.1 200") {
            return Err(format!("{}：非 200 响应：{}", arm.name, String::from_utf8_lossy(buf)));
        }
    }
    if seen != count {
        return Err(format!("{}：应该有 {count} 块内容，收到 {seen} 块", arm.name));
    }
    out.total.push(micros(start, now()));
    out.reads.push(f64::from(reads));
    Ok(())
}

fn percentile(v: &mut [f64], p: usize) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[(v.len() * p).div_ceil(100).max(1) - 1]
}

/// 解开分块编码。不解开的话，块的边界可能正好落在要找的文字中间。
#[derive(Default)]
struct Chunked {
    raw: Vec<u8>,
    pos: usize,
    /// 当前块还差多少字节。
    left: usize,
    text: Vec<u8>,
}

impl Chunked {
    /// 返回流是不是已经收完。
    fn feed(&mut self, bytes: &[u8]) -> Result<bool, String> {
        self.raw.extend_from_slice(bytes);
        loop {
            let n = self.left.min(self.raw.len() - self.pos);
            self.text.extend_from_slice(&self.raw[self.pos..self.pos + n]);
            self.pos += n;
            self.left -= n;
            if self.left > 0 {
                return Ok(false);
            }
            // 上一块末尾的换行跳过去，下一行是长度。
            let rest = &self.raw[self.pos..];
            let skip = if rest.starts_with(b"\r\n") { 2 } else { 0 };
            let Some(end) = memmem::find(&rest[skip..], b"\r\n") else { return Ok(false) };
            let size = std::str::from_utf8(&rest[skip..skip + end]).unwrap_or("?");
            self.left = usize::from_str_radix(size, 16).map_err(|e| format!("分块长度 {size:?} 不对：{e}"))?;
            if self.left == 0 {
                return Ok(rest.ends_with(b"0\r\n\r\n"));
            }
            self.pos += skip + end + 2;
        }
    }
}

struct Case {
    name: &'static str,
    path: &'static str,
    model: &'static str,
    size: usize,
    /// 流式的块数，0 是非流式。
    chunks: usize,
    /// 请求发到一半停多少毫秒。
    pause: u64,
    rounds: usize,
    block: usize,
}

/// 各个对象一轮一轮交替着测，每轮换一个起点。
fn measure(case: &Case, arms: &mut [Arm]) -> Result<(), String> {
    let reqs: Vec<Vec<u8>> = arms.iter().map(|arm| request(arm, case)).collect();
    let mut all: Vec<Samples> = arms.iter().map(|_| Samples::default()).collect();
    let mut body = Vec::new();
    for round in 0..case.rounds + 2 {
        for turn in 0..arms.len() {
            let i = (round + turn) % arms.len();
            // 前两轮热身，不算数。
            let mut warmup = Samples::default();
            let out = if round < 2 { &mut warmup } else { &mut all[i] };
            for _ in 0..case.block {
                if case.chunks > 0 {
                    stream(&mut arms[i], &reqs[i], case.chunks, &mut body, out)?;
                } else {
                    plain(&mut arms[i], &reqs[i], case.pause, &mut body, out)?;
                }
            }
        }
    }
    println!("\n## {}，每个对象 {} 次\n", case.name, case.rounds * case.block);
    if case.chunks > 0 {
        println!("| 对象 | 首块 p50 | 首块 p99 | 后续块 p50 | 后续块 p99 | 全程 p50 | 全程 p99 | 读次数 p50 |");
        println!("|---|---|---|---|---|---|---|---|");
    } else {
        println!("| 对象 | p50 | p99 | 前半 p50 | 后半 p50 | 上游收到请求头 p50 |");
        println!("|---|---|---|---|---|---|");
    }
    for (arm, s) in arms.iter().zip(&mut all) {
        if case.chunks > 0 {
            let [a, b, c] = [&mut s.first, &mut s.later, &mut s.total].map(|v| (percentile(v, 50), percentile(v, 99)));
            let reads = percentile(&mut s.reads, 50);
            println!(
                "| {} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {reads} |",
                arm.name, a.0, a.1, b.0, b.1, c.0, c.1
            );
        } else {
            let (early, late) = s.total.split_at_mut(case.rounds * case.block / 2);
            let halves = (percentile(early, 50), percentile(late, 50));
            let whole = (percentile(&mut s.total, 50), percentile(&mut s.total, 99));
            let headed = percentile(&mut s.headed, 50);
            println!(
                "| {} | {:.1} | {:.1} | {:.1} | {:.1} | {headed:.1} |",
                arm.name, whole.0, whole.1, halves.0, halves.1
            );
        }
    }
    Ok(())
}

#[cfg(windows)]
fn memory() -> Result<(f64, f64), String> {
    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_nonpaged: usize,
        quota_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private_usage: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, out: *mut ProcessMemoryCountersEx, cb: u32) -> i32;
    }
    let mut c = ProcessMemoryCountersEx::default();
    let cb = std::mem::size_of::<ProcessMemoryCountersEx>() as u32;
    c.cb = cb;
    // SAFETY: c 的布局与 PROCESS_MEMORY_COUNTERS_EX 一致，cb 是它的大小。
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, cb) } == 0 {
        return Err(format!("读取进程内存失败：{}", io::Error::last_os_error()));
    }
    const MIB: f64 = 1024.0 * 1024.0;
    Ok((c.working_set as f64 / MIB, c.private_usage as f64 / MIB))
}

#[cfg(not(windows))]
fn memory() -> Result<(f64, f64), String> {
    Err("只支持在 Windows 上读取进程内存".into())
}

fn admin(conn: &mut Conn, addr: &str, token: &str, method: &str, path: &str, body: &str) -> Result<Value, String> {
    let req = format!(
        "{method} {path} HTTP/1.1\r\nhost: {addr}\r\nx-elaina-admin: {token}\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    conn.stream.write_all(req.as_bytes()).map_err(|e| format!("管理请求发送失败：{e}"))?;
    let mut out = Vec::new();
    let status = conn.message(&mut out).map_err(|e| format!("管理响应读取失败：{e}"))?;
    if !status.starts_with("HTTP/1.1 2") {
        return Err(format!("{method} {path} 失败：{status} {}", String::from_utf8_lossy(&out)));
    }
    serde_json::from_slice(&out).map_err(|e| format!("{method} {path} 返回的不是 JSON：{e}"))
}

const MODELS: [&str; 4] = ["bench", "bench-g0x200", "bench-g1000x10", "bench-g1000x210"];

/// 在本进程里跑的一个网关。
struct Local {
    gateway: Gateway,
    addr: String,
    token: String,
    /// 客户端密钥。
    key: String,
}

/// 起一个网关，配好指向模拟上游的渠道。
fn start_gateway(dir: &Path, mock: &str, plugins: bool) -> Result<Local, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
    let gateway = Gateway::start(dir.to_path_buf(), Some(format!("127.0.0.1:{port}")))?;
    let url = gateway.url();
    let (addr, token) =
        url.strip_prefix("http://").and_then(|u| u.split_once("/#t=")).ok_or_else(|| "网关地址格式不符".to_string())?;
    let mut control = Conn::connect(addr).map_err(|e| e.to_string())?;
    let base = format!("http://{mock}");
    let endpoint =
        |protocol: &str| json!({"protocol": protocol, "status": "yes", "prefix": format!("{base}/v1"), "reason": ""});
    let channel = json!({
        "name": "bench",
        "base_url": base,
        "key": "not-a-real-key",
        "discovery": {
            "base_url": base,
            "vendor": "other",
            "endpoints": [endpoint("chat"), endpoint("responses"), endpoint("messages")],
            "models": MODELS,
            "quota": [],
            "hidden_tokens": null,
            "latency_ms": null,
            "checked_at_ms": 0
        }
    });
    admin(&mut control, addr, token, "POST", "/api/upstreams", &channel.to_string())?;
    let list = admin(&mut control, addr, token, "GET", "/api/plugins", "")?;
    let on: Vec<&str> = list["items"]
        .as_array()
        .ok_or("插件列表格式不符")?
        .iter()
        .filter(|p| p["enabled"] == true)
        .filter_map(|p| p["id"].as_str())
        .collect();
    if !plugins {
        for id in &on {
            admin(&mut control, addr, token, "POST", &format!("/api/plugins/{id}/disable"), "{}")?;
        }
    }
    println!("{}的插件：{}", if plugins { "默认开着" } else { "关掉" }, on.join(" "));
    let client = admin(&mut control, addr, token, "GET", "/api/clients/default/key", "")?;
    let key = client["key"].as_str().ok_or("取不到客户端密钥")?.to_owned();
    Ok(Local { addr: addr.to_owned(), token: token.to_owned(), key, gateway })
}

/// 日志写了多少，有没有丢。
fn log_report(local: &Local, dir: &Path, sent: usize) -> Result<(), String> {
    // 写线程攒批，稍等再读计数。
    thread::sleep(Duration::from_millis(200));
    let mut control = Conn::connect(&local.addr).map_err(|e| e.to_string())?;
    let state = admin(&mut control, &local.addr, &local.token, "GET", "/api/state", "")?;
    let count = |key: &str| state[key].as_u64().ok_or_else(|| format!("状态里没有 {key}"));
    let (dropped, failed) = (count("dropped")?, count("write_errors")?);
    let bytes = std::fs::metadata(dir.join("telemetry.db")).map_err(|e| format!("读取日志大小失败：{e}"))?.len();
    let each = bytes as f64 / (sent as u64).saturating_sub(dropped).max(1) as f64;
    println!("日志：{sent} 个请求，{bytes} 字节，平均每个 {each:.1} 字节；丢弃 {dropped}，写失败 {failed}");
    Ok(())
}

/// 数网关的线程分配了几次内存。平时只多一次读标志。
struct Counting;

static COUNTING: AtomicBool = AtomicBool::new(false);
static ALLOCATED: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// 压测客户端和模拟上游自己的线程，不算。
    static OURS: Cell<bool> = const { Cell::new(false) };
}

fn note_allocation() {
    if COUNTING.load(Relaxed) && !OURS.try_with(Cell::get).unwrap_or(true) {
        ALLOCATED.fetch_add(1, Relaxed);
    }
}

// SAFETY: 参数原样交给系统分配器，只多数一次。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        unsafe { System.dealloc(at, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_allocation();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        note_allocation();
        unsafe { System.realloc(at, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetCurrentThread() -> isize;
    fn QueryProcessCycleTime(process: isize, cycles: *mut u64) -> i32;
    fn QueryThreadCycleTime(thread: isize, cycles: *mut u64) -> i32;
}

/// 本进程所有线程用掉的 CPU 周期。`GetProcessTimes` 按 15.6 毫秒的时钟抽样，量不了微秒。
fn process_cycles() -> u64 {
    let mut cycles = 0;
    // SAFETY: 伪句柄总是有效，指针指向活着的变量。
    let ok = unsafe { QueryProcessCycleTime(GetCurrentProcess(), &mut cycles) };
    assert_ne!(ok, 0, "读取进程周期数失败：{}", io::Error::last_os_error());
    cycles
}

/// 每微秒多少周期。空转 5 次各 50 毫秒，取最大的：被打断只会让它变小。
fn cycles_per_us() -> f64 {
    let read = || {
        let mut cycles = 0;
        // SAFETY: 同上。
        let ok = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
        assert_ne!(ok, 0, "读取线程周期数失败：{}", io::Error::last_os_error());
        cycles
    };
    let once = |_| {
        let (from, start) = (read(), Instant::now());
        while start.elapsed() < Duration::from_millis(50) {
            std::hint::spin_loop();
        }
        (read() - from) as f64 / (start.elapsed().as_secs_f64() * 1e6)
    };
    (0..5).map(once).fold(0.0, f64::max)
}

/// 前三个一按按钮就花钱，sample 是写插件的例子，都不开。
const LEFT_OUT: [&str; 4] = ["ft-anchor", "codex-guard", "replay", "sample"];
/// 架构第 22 节：全开比全关，每个直通请求多花的 CPU 不合格线。
const CPU_LIMIT_US: f64 = 100.0;
const PAIRS: usize = 8;
/// 等写线程把日志写完，它的 CPU 也算在请求头上。
const SETTLE: Duration = Duration::from_millis(500);

/// 打开或关掉所有不花钱的插件，返回开着几个。
fn switch(control: &mut Conn, local: &Local, on: bool) -> Result<usize, String> {
    let list = admin(control, &local.addr, &local.token, "GET", "/api/plugins", "")?;
    let mut running = 0;
    for plugin in list["items"].as_array().ok_or("插件列表格式不符")? {
        let id = plugin["id"].as_str().ok_or("插件没有编号")?;
        let on = on && !LEFT_OUT.contains(&id);
        let (action, body) =
            if on { ("enable", json!({"sha256": plugin["sha256"]}).to_string()) } else { ("disable", "{}".into()) };
        let path = format!("/api/plugins/{id}/{action}");
        let now = admin(control, &local.addr, &local.token, "POST", &path, &body)?;
        if on && now["stopped"] != "" {
            return Err(format!("插件 {id} 没有运行：{}", now["stopped"]));
        }
        running += usize::from(on);
    }
    Ok(running)
}

fn exchange(arm: &mut Arm, req: &[u8], case: &Case, body: &mut Vec<u8>, out: &mut Samples) -> Result<(), String> {
    match case.chunks {
        0 => plain(arm, req, 0, body, out),
        count => stream(arm, req, count, body, out),
    }
}

/// 流每多一块，多几次内存分配：长短两种流相减，剩下的就是多出来的 200 块花的。
fn per_chunk(arm: &mut Arm, paced: &[Case; 2], body: &mut Vec<u8>) -> Result<f64, String> {
    let mut counts = [0.0; 2];
    for (count, case) in counts.iter_mut().zip(paced) {
        let req = request(arm, case);
        exchange(arm, &req, case, body, &mut Samples::default())?;
        thread::sleep(SETTLE);
        ALLOCATED.store(0, Relaxed);
        COUNTING.store(true, Relaxed);
        exchange(arm, &req, case, body, &mut Samples::default())?;
        COUNTING.store(false, Relaxed);
        *count = ALLOCATED.load(Relaxed) as f64;
    }
    Ok((counts[1] - counts[0]) / 200.0)
}

/// 第 22 节的不合格线，微秒：附加延迟的中位数和 p99。没有定的是无穷大。
type Limits = (f64, f64);

/// 插件全关和全开轮流测。每轮两边各跑一遍，先后顺序逐轮对调，机器忽快忽慢时两边一起变。
fn compare(dir: &Path, dlls: &Path) -> Result<(), String> {
    let io_err = |e: io::Error| e.to_string();
    let folder = dir.join("plugins");
    std::fs::create_dir_all(&folder).map_err(io_err)?;
    for entry in std::fs::read_dir(dlls).map_err(io_err)? {
        let from = entry.map_err(io_err)?.path();
        if let Some(name) = from.file_name().filter(|_| from.extension().is_some_and(|e| e == "dll")) {
            std::fs::copy(&from, folder.join(name)).map_err(io_err)?;
        }
    }
    OURS.set(true);
    let rate = cycles_per_us();
    let mock = start_mock(0).map_err(io_err)?;
    let local = start_gateway(dir, &mock, true)?;
    let mut control = Conn::connect(&local.addr).map_err(io_err)?;
    let mut ask = |method: &str, path: &str, body: &Value| {
        admin(&mut control, &local.addr, &local.token, method, path, &body.to_string())
    };
    // 两个账号，选账号的插件才有得选。预算只为让插件真的去数。
    let upstream = ask("GET", "/api/state", &json!({}))?["channels"][0]["id"].clone();
    ask("POST", &format!("/api/upstreams/{upstream}/accounts"), &json!({"keys": "not-a-real-key-2"}))?;
    let revision = ask("GET", "/api/state", &json!({}))?["revision"].clone();
    let budget = json!({"feature.ft-key-budget.day_requests": {"default": 1_000_000_000}});
    ask("PATCH", "/api/config", &json!({"revision": revision, "set": budget}))?;

    let case = |name, path, model, size, chunks, block| Case {
        name,
        path,
        model,
        size,
        chunks,
        pause: 0,
        rounds: PAIRS,
        block,
    };
    let none = f64::INFINITY;
    let cases: [(Case, Limits); 5] = [
        (case("Chat 1 KB", CHAT, "bench", 1 << 10, 0, 1000), (250.0, 500.0)),
        (case("Messages 1 KB", MESSAGES, "bench", 1 << 10, 0, 1000), (250.0, 500.0)),
        (case("Chat 1 MiB", CHAT, "bench", 1 << 20, 0, 60), (5000.0, none)),
        (case("Messages 1 MiB", MESSAGES, "bench", 1 << 20, 0, 60), (5000.0, none)),
        (case("Chat 流式 200 块，首块", CHAT, "bench-g0x200", 1 << 10, 200, 100), (none, 500.0)),
    ];
    let paced =
        [case("短流", CHAT, "bench-g1000x10", 1 << 10, 10, 1), case("长流", CHAT, "bench-g1000x210", 1 << 10, 210, 1)];

    let mut direct = Arm::new("直连", &mock, "x")?;
    let mut proxied = Arm::new("网关", &local.addr, &local.key)?;
    let mut body = Vec::new();
    let mut alone: Vec<Vec<f64>> = vec![Vec::new(); cases.len()];
    let mut through: Vec<[Vec<f64>; 2]> = vec![Default::default(); cases.len()];
    let mut cpu: Vec<[Vec<f64>; 2]> = vec![Default::default(); cases.len()];
    let mut idle: [Vec<f64>; 2] = Default::default();
    let mut allocated: [Vec<f64>; 2] = Default::default();
    let mut running = 0;
    let used = |from: u64| (process_cycles() - from) as f64 / rate;
    // 第 0 轮是预热，不算。
    for round in 0..=PAIRS {
        for on in [round % 2 == 1, round % 2 == 0] {
            let side = usize::from(on);
            running = running.max(switch(&mut control, &local, on)?);
            thread::sleep(SETTLE);
            let from = process_cycles();
            thread::sleep(SETTLE);
            if round > 0 {
                idle[side].push(used(from) / SETTLE.as_secs_f64());
            }
            for (at, (case, _)) in cases.iter().enumerate() {
                let (straight, req) = (request(&direct, case), request(&proxied, case));
                for _ in 0..case.block / 10 {
                    exchange(&mut proxied, &req, case, &mut body, &mut Samples::default())?;
                }
                thread::sleep(SETTLE);
                let (mut with, mut without) = (Samples::default(), Samples::default());
                let from = process_cycles();
                for _ in 0..case.block {
                    exchange(&mut proxied, &req, case, &mut body, &mut with)?;
                }
                thread::sleep(SETTLE);
                let spent = used(from) / case.block as f64;
                for _ in 0..case.block / 2 {
                    exchange(&mut direct, &straight, case, &mut body, &mut without)?;
                }
                if round > 0 {
                    let took = |s: Samples| if case.chunks > 0 { s.first } else { s.total };
                    cpu[at][side].push(spent);
                    through[at][side].extend(took(with));
                    alone[at].extend(took(without));
                }
            }
            let each = per_chunk(&mut proxied, &paced, &mut body)?;
            if round > 0 {
                allocated[side].push(each);
            }
        }
    }
    // 最小中转只转发，它的次数就是 hyper 和运行时自己的。
    let relay = start_relay(&mock, false).map_err(io_err)?;
    let bare = per_chunk(&mut Arm::new("最小中转", &relay.0, "x")?, &paced, &mut body)?;
    drop(relay);
    // 重新打开，插件自己的计数从零开始，只看一种请求。
    let (split, _) = &cases[1];
    switch(&mut control, &local, false)?;
    switch(&mut control, &local, true)?;
    let req = request(&proxied, split);
    for _ in 0..split.block {
        exchange(&mut proxied, &req, split, &mut body, &mut Samples::default())?;
    }
    thread::sleep(SETTLE);
    let state = admin(&mut control, &local.addr, &local.token, "GET", "/api/state", "")?;
    local.gateway.shutdown();

    let limit = |v: f64| if v.is_finite() { format!("{v:.0}") } else { "没有定".into() };
    println!("\n插件全关对全开（开 {running} 个）。{PAIRS} 轮，每轮两边各测一遍，先后逐轮对调。单位微秒。");
    println!("附加延迟是经网关减直连，只报告，不判定：公用机器的底噪到 500 微秒。\n");
    println!("| 场景 | 直连 p50 / p99 | 全关多出 p50 / p99 | 全开多出 p50 / p99 | 不合格线 p50 / p99 |");
    println!("|---|---|---|---|---|");
    for (((case, limits), alone), [off, on]) in cases.iter().zip(&mut alone).zip(&mut through) {
        let [d, off, on] = [alone, off, on].map(|v| (percentile(v, 50), percentile(v, 99)));
        println!(
            "| {} | {:.0} / {:.0} | {:.0} / {:.0} | {:.0} / {:.0} | {} / {} |",
            case.name,
            d.0,
            d.1,
            off.0 - d.0,
            off.1 - d.1,
            on.0 - d.0,
            on.1 - d.1,
            limit(limits.0),
            limit(limits.1),
        );
    }
    println!("\nCPU 时间是整个进程的，含写日志的线程，也含压测客户端和模拟上游。后两样两边一样多，相减就没了。\n");
    println!("| 场景 | 全关 | 全开 | 多花，{PAIRS} 轮的中位数 | 最小到最大 | 不合格线 | 理想值 | 结果 |");
    println!("|---|---|---|---|---|---|---|---|");
    let mut good = true;
    for ((case, _), [off, on]) in cases.iter().zip(&mut cpu) {
        let mut more: Vec<f64> = off.iter().zip(on.iter()).map(|(off, on)| on - off).collect();
        let mid = percentile(&mut more, 50);
        good &= mid <= CPU_LIMIT_US;
        println!(
            "| {} | {:.1} | {:.1} | {mid:.1} | {:.1} 到 {:.1} | {CPU_LIMIT_US:.0} | 30 | {} |",
            case.name,
            percentile(off, 50),
            percentile(on, 50),
            more[0],
            more[more.len() - 1],
            if mid <= CPU_LIMIT_US { "合格" } else { "不合格" },
        );
    }
    let [off, on] = idle.map(|mut v| percentile(&mut v, 50));
    println!("\n没有请求时每秒用的 CPU：全关 {off:.0} 微秒，全开 {on:.0} 微秒。\n");
    let [off, on] = allocated.map(|mut v| percentile(&mut v, 50));
    println!(
        "直通流每多一块多几次内存分配（不合格线 0）：全关 {off:.3}，全开 {on:.3}，最小中转 {bare:.3}。外部 DLL 自己的分配数不到。\n"
    );
    let plugins = state["plugins"].as_array().ok_or("状态里没有插件")?;
    let number = |plugin: &Value, key: &str| plugin[key].as_f64().unwrap_or(f64::NAN);
    let mut each: Vec<(f64, f64, &str)> = plugins
        .iter()
        .map(|p| (number(p, "calls") / split.block as f64, number(p, "mean_ns") / 1e3, p["id"].as_str().unwrap_or("?")))
        .map(|(calls, took, id)| (calls * took, calls, id))
        .filter(|(took, ..)| *took >= 0.1)
        .collect();
    each.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("{}，插件自己的调用每个请求共用多少微秒（抽样估算，不含写库和框架），小于 0.1 的不列：\n", split.name);
    println!("| 插件 | 微秒 | 调用次数 |");
    println!("|---|---|---|");
    for (took, calls, id) in &each {
        println!("| {id} | {took:.1} | {calls:.1} |");
    }
    println!(
        "| 合计 | {:.1} | {:.1} |\n",
        each.iter().map(|e| e.0).sum::<f64>(),
        each.iter().map(|e| e.1).sum::<f64>()
    );
    for plugin in plugins {
        if plugin["errors"] != 0 || plugin["enabled"] == true && plugin["stopped"] != "" {
            good = false;
            println!(
                "插件 {} 出错 {} 次：{} {}",
                plugin["id"], plugin["errors"], plugin["stopped"], plugin["last_error"]
            );
        }
    }
    println!("日志丢弃 {}，写失败 {}。", state["dropped"], state["write_errors"]);
    if good && state["dropped"] == 0 && state["write_errors"] == 0 { Ok(()) } else { Err("有一项不合格".into()) }
}

fn run(dir: &Path) -> Result<(), String> {
    let io_err = |e: io::Error| e.to_string();
    let (mut port, mut targets) = (0, Vec::new());
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} 后面缺少内容"));
        match arg.as_str() {
            "--mock-port" => port = value()?.parse().map_err(|e| format!("端口不对：{e}"))?,
            // 另外起好的网关：名字=地址=客户端密钥。
            "--target" => targets.push(value()?),
            "--all-on" => return compare(dir, Path::new(&value()?)),
            _ => return Err(format!("不认识的参数 {arg}")),
        }
    }
    let mock = start_mock(port).map_err(io_err)?;
    println!("内存 MiB（工作集, 私有）：{:.1?}", memory()?);
    let relay = start_relay(&mock, false).map_err(io_err)?;
    let holding = start_relay(&mock, true).map_err(io_err)?;
    let on = start_gateway(&dir.join("on"), &mock, true)?;
    let off = start_gateway(&dir.join("off"), &mock, false)?;

    let arms = |streaming: bool| -> Result<Vec<Arm>, String> {
        let mut arms = vec![Arm::new("直连", &mock, "x")?, Arm::new("最小中转", &relay.0, "x")?];
        if streaming {
            arms.push(Arm::new("最小中转，等首块", &holding.0, "x")?);
        }
        for target in &targets {
            let mut parts = target.splitn(3, '=');
            let (Some(name), Some(addr), Some(key)) = (parts.next(), parts.next(), parts.next()) else {
                return Err("--target 要写成 名字=地址=密钥".into());
            };
            arms.push(Arm::new(name, addr, key)?);
        }
        arms.push(Arm::new("网关", &on.addr, &on.key)?);
        arms.push(Arm::new("网关，插件全关", &off.addr, &off.key)?);
        Ok(arms)
    };
    let case = |name, path, model, size, (chunks, pause), (rounds, block)| Case {
        name,
        path,
        model,
        size,
        chunks,
        pause,
        rounds,
        block,
    };
    let cases = [
        case("1 KB 非流式", CHAT, "bench", 1 << 10, (0, 0), (60, 40)),
        case("1 MiB 非流式", CHAT, "bench", 1 << 20, (0, 0), (60, 4)),
        case("1 MiB 非流式，Responses，发到一半停 5 ms", RESPONSES, "bench", 1 << 20, (0, 5), (30, 2)),
        case("连发 200 块", CHAT, "bench-g0x200", 1 << 10, (200, 0), (60, 10)),
        case("隔 1 ms 发 10 块", CHAT, "bench-g1000x10", 1 << 10, (10, 0), (100, 4)),
    ];
    for case in &cases {
        measure(case, &mut arms(case.chunks > 0)?)?;
    }
    println!("\n内存 MiB（工作集, 私有）：{:.1?}", memory()?);
    log_report(&on, &dir.join("on"), cases.iter().map(|case| (case.rounds + 2) * case.block).sum())?;
    for local in [on, off] {
        local.gateway.shutdown();
    }
    Ok(())
}

fn main() -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("elainahub-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let result = run(&dir);
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        eprintln!("删除临时目录 {} 失败：{e}", dir.display());
    }
    result
}
