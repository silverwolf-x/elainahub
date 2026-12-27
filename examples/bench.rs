//! 直连与经网关的延迟对比。单个可执行文件，拷到别的机器上直接运行。

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use elainahub::Gateway;
use serde_json::{json, Value};

const ROUNDS: usize = 5;
const CHUNKS: usize = 200;

struct Conn {
    stream: TcpStream,
    buf: Vec<u8>,
    pos: usize,
}

impl Conn {
    fn new(stream: TcpStream) -> io::Result<Conn> {
        stream.set_nodelay(true)?;
        Ok(Conn { stream, buf: Vec::with_capacity(1 << 16), pos: 0 })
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

    /// 读一条完整的 HTTP 消息，返回首行和正文首块到达的时刻。
    fn message(&mut self, body: &mut Vec<u8>) -> io::Result<(String, Instant)> {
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
        let mut first_body = None;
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
                first_body.get_or_insert_with(Instant::now);
                self.line()?;
            }
        } else {
            self.take(length, body)?;
        }
        Ok((first_line, first_body.unwrap_or_else(Instant::now)))
    }
}

fn invalid(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

fn mock_reply(conn: &mut Conn, stream: bool) -> io::Result<()> {
    const HEADERS: &str = "HTTP/1.1 200 OK\r\nserver: mock\r\ndate: Thu, 01 Jan 2026 00:00:00 GMT\r\n\
        x-request-id: req_0123456789abcdef0123456789abcdef\r\ncf-ray: 8f0000000000abcd-SJC\r\n\
        cache-control: no-cache\r\n";
    if !stream {
        let body = r#"{"id":"chatcmpl-bench","object":"chat.completion","model":"bench","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":1,"total_tokens":13}}"#;
        let response = format!(
            "{HEADERS}content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        return conn.stream.write_all(response.as_bytes());
    }
    let head =
        format!("{HEADERS}content-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n");
    conn.stream.write_all(head.as_bytes())?;
    let chunk = |data: &str| format!("{:x}\r\n{data}\r\n", data.len());
    let delta = chunk("data: {\"id\":\"chatcmpl-bench\",\"object\":\"chat.completion.chunk\",\"model\":\"bench-stream\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"token \"}}]}\n\n");
    for _ in 0..CHUNKS - 1 {
        conn.stream.write_all(delta.as_bytes())?;
    }
    let last = chunk("data: {\"model\":\"bench-stream\",\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":199}}\n\ndata: [DONE]\n\n");
    conn.stream.write_all(last.as_bytes())?;
    conn.stream.write_all(b"0\r\n\r\n")
}

fn mock_serve(stream: TcpStream) -> io::Result<()> {
    let mut conn = Conn::new(stream)?;
    let mut body = Vec::new();
    loop {
        conn.message(&mut body)?;
        let stream = body[..body.len().min(64)].windows(12).any(|w| w == b"bench-stream");
        mock_reply(&mut conn, stream)?;
    }
}

fn start_mock() -> io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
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

fn request(addr: &str, auth: &str, model: &str, size: usize, stream: bool) -> Vec<u8> {
    let prefix = format!(
        r#"{{"model":"{model}","stream":{stream},"messages":[{{"role":"user","content":""#
    );
    let suffix = r#""}]}"#;
    let fill = size.saturating_sub(prefix.len() + suffix.len());
    let body = format!("{prefix}{}{suffix}", "x".repeat(fill));
    format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: {addr}\r\nauthorization: Bearer {auth}\r\n\
         content-type: application/json\r\naccept: application/json\r\nuser-agent: elainahub-bench/1\r\n\
         x-stainless-lang: js\r\nx-stainless-os: Windows\r\nx-stainless-arch: x64\r\n\
         x-stainless-runtime: node\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

#[derive(Default)]
struct Samples {
    total: Vec<f64>,
    first: Vec<f64>,
}

fn exchange(conn: &mut Conn, req: &[u8], body: &mut Vec<u8>, out: &mut Samples) -> Result<(), String> {
    let start = Instant::now();
    conn.stream.write_all(req).map_err(|e| format!("发送请求失败：{e}"))?;
    let (status, first) = conn.message(body).map_err(|e| format!("读取响应失败：{e}"))?;
    let total = start.elapsed();
    if !status.starts_with("HTTP/1.1 200") {
        return Err(format!("非 200 响应：{status} {}", String::from_utf8_lossy(body)));
    }
    out.total.push(total.as_secs_f64() * 1e6);
    out.first.push((first - start).as_secs_f64() * 1e6);
    Ok(())
}

fn percentile(v: &mut [f64], p: usize) -> f64 {
    v.sort_by(f64::total_cmp);
    v[(v.len() * p).div_ceil(100).max(1) - 1]
}

fn row(name: &str, direct: &mut [f64], gateway: &mut [f64]) {
    let (d50, d99) = (percentile(direct, 50), percentile(direct, 99));
    let (g50, g99) = (percentile(gateway, 50), percentile(gateway, 99));
    println!(
        "| {name} | {d50:.1} | {d99:.1} | {g50:.1} | {g99:.1} | {:.1} | {:.1} |",
        g50 - d50,
        g99 - d99
    );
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

fn admin(
    conn: &mut Conn,
    addr: &str,
    token: &str,
    method: &str,
    path: &str,
    body: &str,
) -> Result<Value, String> {
    let req = format!(
        "{method} {path} HTTP/1.1\r\nhost: {addr}\r\nx-elaina-admin: {token}\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    conn.stream.write_all(req.as_bytes()).map_err(|e| format!("管理请求发送失败：{e}"))?;
    let mut out = Vec::new();
    let (status, _) = conn.message(&mut out).map_err(|e| format!("管理响应读取失败：{e}"))?;
    if !status.starts_with("HTTP/1.1 2") {
        return Err(format!("{method} {path} 失败：{status} {}", String::from_utf8_lossy(&out)));
    }
    serde_json::from_slice(&out).map_err(|e| format!("{method} {path} 返回的不是 JSON：{e}"))
}

fn log_bytes(dir: &Path) -> io::Result<u64> {
    std::fs::read_dir(dir.join("log"))?
        .map(|e| e.and_then(|e| e.metadata()).map(|m| m.len()))
        .sum()
}

fn run(dir: &Path) -> Result<(), String> {
    let io_err = |e: io::Error| e.to_string();
    let mock = start_mock().map_err(io_err)?;
    let before = memory()?;

    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map_err(io_err)?
        .port();
    let gateway = Gateway::start(dir.to_path_buf(), Some(format!("127.0.0.1:{port}")))?;
    let url = gateway.url();
    let (addr, token) = url
        .strip_prefix("http://")
        .and_then(|u| u.split_once("/#t="))
        .ok_or_else(|| "网关地址格式不符".to_string())?;
    let idle = memory()?;

    let mut control = Conn::connect(addr).map_err(io_err)?;
    let base = format!("http://{mock}");
    let channel = json!({
        "name": "bench",
        "base_url": base,
        "key": "not-a-real-key",
        "discovery": {
            "base_url": base,
            "vendor": "other",
            "endpoints": [{"protocol": "chat", "status": "yes", "prefix": format!("{base}/v1"), "reason": ""}],
            "models": ["bench", "bench-stream"],
            "quota": [],
            "hidden_tokens": null,
            "latency_ms": null,
            "checked_at_ms": 0
        }
    });
    admin(&mut control, addr, token, "POST", "/api/channels", &channel.to_string())?;
    let state = admin(&mut control, addr, token, "GET", "/api/state", "")?;
    let client_key = state["client_key"].as_str().ok_or("状态里没有 client_key")?.to_string();

    let mut direct = Conn::connect(&mock).map_err(io_err)?;
    let mut proxied = Conn::connect(addr).map_err(io_err)?;
    let mut body = Vec::new();
    let mut sent = 0usize;

    println!("延迟单位为微秒；差值是两组分位数相减。model 字段位于请求体开头。");
    println!("| 场景 | 直连 p50 | 直连 p99 | 网关 p50 | 网关 p99 | 差值 p50 | 差值 p99 |");
    println!("|---|---|---|---|---|---|---|");
    let cases = [
        ("1 KB", "bench", 1024, false, 2000, 200),
        ("1 MiB", "bench", 1 << 20, false, 100, 10),
        ("流式 200 块", "bench-stream", 1024, true, 100, 10),
    ];
    for (name, model, size, stream, count, warmup) in cases {
        let direct_req = request(&mock, "not-a-real-key", model, size, stream);
        let gateway_req = request(addr, &client_key, model, size, stream);
        let mut scratch = Samples::default();
        for _ in 0..warmup {
            exchange(&mut direct, &direct_req, &mut body, &mut scratch)?;
            exchange(&mut proxied, &gateway_req, &mut body, &mut scratch)?;
        }
        let (mut d, mut g) = (Samples::default(), Samples::default());
        for _ in 0..ROUNDS {
            for _ in 0..count {
                exchange(&mut direct, &direct_req, &mut body, &mut d)?;
            }
            for _ in 0..count {
                exchange(&mut proxied, &gateway_req, &mut body, &mut g)?;
            }
        }
        sent += warmup + ROUNDS * count;
        if stream {
            row(&format!("{name}，首块"), &mut d.first, &mut g.first);
            row(&format!("{name}，全程"), &mut d.total, &mut g.total);
        } else {
            row(name, &mut d.total, &mut g.total);
        }
    }

    let loaded = memory()?;
    // 写线程攒批，稍等再读计数。
    thread::sleep(Duration::from_millis(200));
    let state = admin(&mut control, addr, token, "GET", "/api/state", "")?;
    gateway.shutdown();

    println!();
    println!("进程内存 MiB（工作集 / 私有），同一进程内含压测客户端和模拟上游：");
    println!("  启动网关前 {:.1} / {:.1}", before.0, before.1);
    println!("  网关空闲时 {:.1} / {:.1}", idle.0, idle.1);
    println!("  压测结束后 {:.1} / {:.1}", loaded.0, loaded.1);

    let count = |key: &str| state[key].as_u64().ok_or_else(|| format!("状态里没有 {key}"));
    let (dropped, write_errors) = (count("dropped")?, count("write_errors")?);
    let records = (sent as u64).saturating_sub(dropped);
    let bytes = log_bytes(dir).map_err(|e| format!("读取日志大小失败：{e}"))?;
    println!(
        "日志：{records} 条，{bytes} 字节，平均每条 {:.1} 字节；丢弃 {dropped}，写失败 {write_errors}",
        bytes as f64 / records.max(1) as f64
    );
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
