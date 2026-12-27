//! 转发、故障转移和响应旁路。
//! 请求体边收边发：找到 `model` 就选渠道并开始发送。时间 O(请求体)，旁路每请求 O(1) 额外空间。
//! 日志的整理（提取用量、脱敏）推迟到写线程。
use std::io;
use std::ops::Range;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use hyper::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, RETRY_AFTER,
};
use hyper::{Method, Request, Response, StatusCode, Uri};

use crate::App;
use crate::config::{Candidate, Snapshot, Upstream};
use crate::scan::{self, Found, ModelScan};
use crate::server::{Body, gateway_error};
use crate::store::Store;
use crate::types::{Protocol, Record, Usage};
use crate::upload::Upload;

const HEAD: usize = 4 * 1024;
const TAIL: usize = 16 * 1024;
const MAX_ERROR: usize = 300;
const HEADER_TIMEOUT: Duration = Duration::from_secs(600);

const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];
const NOT_FORWARDED: [&str; 9] = [
    "host",
    "content-length",
    "accept-encoding",
    "expect",
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-goog-api-key",
    "cookie",
];
const SECRET_HEADERS: [&str; 6] =
    ["authorization", "proxy-authorization", "x-api-key", "x-goog-api-key", "cookie", "set-cookie"];

fn redact(mut text: String, secrets: &[&str]) -> String {
    for secret in secrets {
        if !secret.is_empty() && text.contains(secret) {
            text = text.replace(secret, "***");
        }
    }
    if text.len() > MAX_ERROR {
        let mut end = MAX_ERROR;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

fn loggable(headers: &HeaderMap, secrets: &[&str]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(name, _)| !SECRET_HEADERS.contains(&name.as_str()))
        .map(|(name, value)| {
            let mut v = String::from_utf8_lossy(value.as_bytes()).into_owned();
            for secret in secrets {
                if !secret.is_empty() && v.contains(secret) {
                    v = v.replace(secret, "***");
                }
            }
            (name.as_str().to_owned(), v)
        })
        .collect()
}

fn millis(since: Instant) -> u32 {
    u32::try_from(since.elapsed().as_millis()).unwrap_or(u32::MAX)
}

/// 一个请求的记录。无论正常结束、出错还是客户端断开，都在 Drop 里提交一次。
struct Log {
    store: Store,
    entry: Option<Entry>,
}

struct Entry {
    record: Record,
    start: Instant,
    head: Vec<u8>,
    tail: Vec<u8>,
    snapshot: Arc<Snapshot>,
    /// 最近一次尝试的上游和改过的模型名。
    upstream: Option<Arc<Upstream>>,
    rename: Option<Arc<str>>,
    req_headers: HeaderMap,
    res_headers: HeaderMap,
}

impl Log {
    fn entry(&mut self) -> &mut Entry {
        self.entry.as_mut().expect("entry is only taken in drop")
    }

    fn record(&mut self) -> &mut Record {
        &mut self.entry().record
    }

    fn tap(&mut self, chunk: &[u8]) {
        let entry = self.entry();
        if entry.record.ttft_ms == 0 {
            entry.record.ttft_ms = millis(entry.start).max(1);
        }
        let room = HEAD - entry.head.len();
        entry.head.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if chunk.len() >= TAIL {
            entry.tail.clear();
            entry.tail.extend_from_slice(&chunk[chunk.len() - TAIL..]);
        } else {
            entry.tail.extend_from_slice(chunk);
            if entry.tail.len() > 2 * TAIL {
                entry.tail.drain(..entry.tail.len() - TAIL);
            }
        }
    }
}

impl Entry {
    fn finish(self) -> Record {
        let mut record = self.record;
        let upstream_key = self.upstream.as_ref().map_or("", |u| u.key.as_str());
        let secrets = [upstream_key, self.snapshot.client_key.as_str()];
        record.req_headers = loggable(&self.req_headers, &secrets[1..]);
        record.res_headers = loggable(&self.res_headers, &secrets);
        let tail = &self.tail[self.tail.len().saturating_sub(TAIL)..];
        if (200..300).contains(&record.status) {
            record.usage = scan::usage(&self.head, tail);
            if let Some(model) = scan::reported_model(&self.head, tail) {
                let sent = self.rename.as_deref().unwrap_or(&record.model);
                record.model_mismatch = !sent.is_empty() && !scan::same_model(sent, &model);
                record.reported_model = model;
            }
        } else if record.error.is_empty() && !self.head.is_empty() {
            record.error = String::from_utf8_lossy(&self.head).into_owned();
        }
        record.error = redact(record.error, &secrets);
        record
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        let Some(mut entry) = self.entry.take() else { return };
        entry.record.duration_ms = millis(entry.start);
        self.store.submit(move || entry.finish());
    }
}

pub(crate) struct Tap {
    inner: Incoming,
    log: Log,
}

impl Tap {
    pub(crate) fn poll_frame(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let polled = Pin::new(&mut self.inner).poll_frame(cx);
        match &polled {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref() {
                    self.log.tap(data);
                } else {
                    // 尾部字段是最后一帧，hyper 发完就不再轮询。
                    self.log.record().aborted = false;
                }
            }
            Poll::Ready(Some(Err(e))) => {
                let message = format!("上游流中断：{e}");
                self.log.record().error = message;
            }
            Poll::Ready(None) => self.log.record().aborted = false,
            Poll::Pending => {}
        }
        polled
    }

    pub(crate) fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    pub(crate) fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // hyper 在长度已知且读完时不会再轮询到 None。
        if self.inner.is_end_stream() {
            self.log.record().aborted = false;
        }
    }
}

fn upstream_uri(prefix: &str, path: &str, query: Option<&str>) -> Result<Uri, String> {
    let mut url = format!("{prefix}{path}");
    let kept = query.into_iter().flat_map(|q| q.split('&')).filter(|p| !p.starts_with("key="));
    for (i, part) in kept.enumerate() {
        url.push(if i == 0 { '?' } else { '&' });
        url.push_str(part);
    }
    url.parse().map_err(|e| format!("上游地址无效：{e}"))
}

fn upstream_headers(client: &HeaderMap, protocol: Protocol, upstream: &Upstream) -> HeaderMap {
    let listed: Vec<&str> = client
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    let mut out = HeaderMap::with_capacity(client.len() + 2);
    for (name, value) in client {
        let n = name.as_str();
        if !HOP_BY_HOP.contains(&n) && !NOT_FORWARDED.contains(&n) && !listed.iter().any(|l| l.eq_ignore_ascii_case(n))
        {
            out.append(name.clone(), value.clone());
        }
    }
    out.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    match protocol {
        Protocol::Messages => {
            out.insert(HeaderName::from_static("x-api-key"), upstream.key_header.clone());
            out.insert(AUTHORIZATION, upstream.bearer.clone());
        }
        Protocol::Gemini => {
            out.insert(HeaderName::from_static("x-goog-api-key"), upstream.key_header.clone());
        }
        Protocol::Chat | Protocol::Responses => {
            out.insert(AUTHORIZATION, upstream.bearer.clone());
        }
    }
    out
}

fn error_chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        text.push('：');
        text.push_str(&s.to_string());
        source = s.source();
    }
    text
}

/// 冷却中的跳过；全部在冷却时只试最早恢复的那一个。
fn usable<'a>(app: &App, all: &'a [Candidate]) -> Vec<&'a Candidate> {
    let now = Instant::now();
    let mut ready = Vec::with_capacity(all.len());
    let mut soonest: Option<(Instant, &Candidate)> = None;
    for candidate in all {
        match app.health.cooling(candidate.upstream.id, now) {
            None => ready.push(candidate),
            Some(until) => {
                if soonest.is_none_or(|(t, _)| until < t) {
                    soonest = Some((until, candidate));
                }
            }
        }
    }
    if ready.is_empty() {
        ready.extend(soonest.map(|(_, c)| c));
    }
    ready
}

/// 把模型名写成 JSON 字符串的内容（不含引号）。
fn escaped(name: &str) -> Bytes {
    let quoted = Bytes::from(serde_json::Value::from(name).to_string());
    quoted.slice(1..quoted.len() - 1)
}

pub(crate) async fn forward(
    app: Arc<App>,
    snapshot: Arc<Snapshot>,
    protocol: Protocol,
    path: String,
    request: Request<Incoming>,
) -> Response<Body> {
    let start = Instant::now();
    let mut mark = start;
    let mut gateway_time = Duration::ZERO;
    let (parts, body) = request.into_parts();

    let unread = |e: io::Error| {
        let status = match e.kind() {
            io::ErrorKind::FileTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            _ => StatusCode::BAD_REQUEST,
        };
        gateway_error(status, &format!("读取请求体失败：{e}"))
    };
    let upload = match Upload::new(body) {
        Ok(upload) => upload,
        Err(e) => return unread(e),
    };
    let mut found: Option<(String, Range<usize>)> = None;
    let mut searching = protocol != Protocol::Gemini;
    if !searching {
        let name = "/models/".len()..path.rfind(':').unwrap_or(0);
        found = path.get(name.clone()).map(|model| (model.to_owned(), name));
    }
    let mut scan = ModelScan::default();
    loop {
        gateway_time += mark.elapsed();
        let received = upload.next().await;
        mark = Instant::now();
        match received {
            None => break,
            Some(Err(e)) => return unread(e),
            Some(Ok(chunk)) if searching => match scan.feed(&chunk) {
                Found::More => {}
                Found::Absent => searching = false,
                Found::Model(name, range) => {
                    found = Some((name, range));
                    searching = false;
                }
            },
            Some(Ok(_)) => {}
        }
        // 长度未知的请求体收完再发，上游就总能拿到 content-length。
        if !searching && upload.sized() {
            break;
        }
    }

    let model = found.as_ref().map_or("", |(name, _)| name.as_str());
    let table = &snapshot.tables[protocol as usize];
    let subpath = path.trim_start_matches('/').contains('/') && protocol != Protocol::Chat;
    let candidates: &[Candidate] = match &found {
        Some(_) => table.candidates(model),
        None if subpath || parts.method != Method::POST => &table.any,
        None => return gateway_error(StatusCode::BAD_REQUEST, "请求里没有 model 字段"),
    };

    let mut log = Log {
        store: app.store.clone(),
        entry: Some(Entry {
            record: Record {
                time_ms: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64),
                protocol,
                channel: String::new(),
                model: model.to_owned(),
                reported_model: String::new(),
                model_mismatch: false,
                status: 0,
                attempts: 0,
                stream: false,
                aborted: true,
                gw_us: 0,
                ttft_ms: 0,
                duration_ms: 0,
                usage: Usage::default(),
                error: String::new(),
                req_headers: Vec::new(),
                res_headers: Vec::new(),
            },
            start,
            head: Vec::new(),
            tail: Vec::new(),
            snapshot: snapshot.clone(),
            upstream: None,
            rename: None,
            req_headers: parts.headers,
            res_headers: HeaderMap::new(),
        }),
    };
    let reject = |mut log: Log, status: StatusCode, message: String| {
        let entry = log.entry();
        entry.record.status = status.as_u16();
        entry.record.aborted = false;
        entry.record.error.clone_from(&message);
        gateway_error(status, &message)
    };

    let usable = usable(&app, candidates);
    let Some(last) = usable.len().checked_sub(1) else {
        return reject(log, StatusCode::NOT_FOUND, format!("没有渠道提供模型 {model}"));
    };

    for (index, candidate) in usable.into_iter().enumerate() {
        let upstream = &candidate.upstream;
        let mut send_path = path.clone();
        let mut rename = None;
        if let (Some(name), Some((_, range))) = (&candidate.rename, &found) {
            if protocol == Protocol::Gemini {
                send_path.replace_range(range.clone(), name);
            } else {
                rename = Some((range, escaped(name)));
            }
        }
        let entry = log.entry();
        entry.upstream = Some(upstream.clone());
        entry.rename.clone_from(&candidate.rename);
        entry.record.channel.clone_from(&upstream.name);
        entry.record.attempts = u8::try_from(index + 1).unwrap_or(u8::MAX);

        let uri = match upstream_uri(&upstream.prefix, &send_path, parts.uri.query()) {
            Ok(uri) => uri,
            Err(message) => {
                app.health.failure(upstream.id, 0, None);
                if index < last {
                    continue;
                }
                return reject(log, StatusCode::BAD_GATEWAY, message);
            }
        };
        let mut outgoing = Request::new(upload.attempt(rename, index == last));
        *outgoing.method_mut() = parts.method.clone();
        *outgoing.uri_mut() = uri;
        *outgoing.headers_mut() = upstream_headers(&entry.req_headers, protocol, upstream);

        gateway_time += mark.elapsed();
        let sent = tokio::time::timeout(HEADER_TIMEOUT, app.client.request(outgoing)).await;
        mark = Instant::now();

        let response = match sent {
            Ok(Ok(response)) => response,
            failed => {
                // 客户端中途断开：不算渠道失败，也没有完整内容可以重试。状态留 0，表示没等到响应。
                if let Some(reason) = upload.failed() {
                    let message = format!("读取请求体失败：{reason}");
                    log.record().error.clone_from(&message);
                    return gateway_error(StatusCode::BAD_REQUEST, &message);
                }
                let message = match failed {
                    Ok(Err(e)) => format!("上游连接失败：{}", error_chain(&e)),
                    _ => "等待上游响应超时".to_owned(),
                };
                app.health.failure(upstream.id, 0, None);
                if index < last {
                    continue;
                }
                let message = redact(message, &[&upstream.key, &snapshot.client_key]);
                return reject(log, StatusCode::BAD_GATEWAY, message);
            }
        };

        let (mut head, inner) = response.into_parts();
        let status = head.status.as_u16();
        app.health.observe(upstream.id, &head.headers);
        let retryable = matches!(status, 401..=404 | 408 | 429 | 500..=599);
        if head.status.is_success() {
            app.health.success(upstream.id);
        } else if retryable {
            let retry_after = head.headers.get(RETRY_AFTER).and_then(|v| v.to_str().ok()?.trim().parse::<u64>().ok());
            app.health.failure(upstream.id, status, retry_after);
            if index < last {
                continue;
            }
        }

        let event_stream =
            head.headers.get(CONTENT_TYPE).is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
        let entry = log.entry();
        entry.res_headers.clone_from(&head.headers);
        for name in HOP_BY_HOP {
            head.headers.remove(name);
        }
        gateway_time += mark.elapsed();
        let record = &mut entry.record;
        record.status = status;
        record.stream = event_stream || path.ends_with(":streamGenerateContent");
        record.gw_us = u32::try_from(gateway_time.as_micros()).unwrap_or(u32::MAX);
        return Response::from_parts(head, Body::Proxied(Box::new(Tap { inner, log })));
    }
    unreachable!("the last candidate always returns")
}
