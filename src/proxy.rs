//! 转发、故障转移和响应旁路。
//! 请求路径的开销是 O(请求体) 时间（一次扫描，改名时一次拷贝），旁路每请求 O(1) 额外空间。
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use hyper::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue,
    RETRY_AFTER,
};
use hyper::{Method, Request, Response, StatusCode, Uri};

use crate::App;
use crate::config::{Candidate, Snapshot, Upstream};
use crate::scan;
use crate::server::{Body, gateway_error};
use crate::store::Store;
use crate::types::{Protocol, Record, Usage};

const HEAD: usize = 4 * 1024;
const TAIL: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024 * 1024;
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
    record: Option<Record>,
    start: Instant,
    head: Vec<u8>,
    tail: Vec<u8>,
    sent_model: String,
    secrets: [String; 2],
}

impl Log {
    fn record(&mut self) -> &mut Record {
        self.record.as_mut().expect("record is only taken in drop")
    }

    fn tap(&mut self, chunk: &[u8]) {
        let start = self.start;
        let record = self.record();
        if record.ttft_ms == 0 {
            record.ttft_ms = millis(start).max(1);
        }
        let room = HEAD - self.head.len();
        self.head.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if chunk.len() >= TAIL {
            self.tail.clear();
            self.tail.extend_from_slice(&chunk[chunk.len() - TAIL..]);
        } else {
            self.tail.extend_from_slice(chunk);
            if self.tail.len() > 2 * TAIL {
                self.tail.drain(..self.tail.len() - TAIL);
            }
        }
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        let Some(mut record) = self.record.take() else { return };
        record.duration_ms = millis(self.start);
        let tail = &self.tail[self.tail.len().saturating_sub(TAIL)..];
        if (200..300).contains(&record.status) {
            record.usage = scan::usage(&self.head, tail);
            if let Some(model) = scan::reported_model(&self.head, tail) {
                record.model_mismatch = !self.sent_model.is_empty()
                    && !scan::same_model(&self.sent_model, &model);
                record.reported_model = model;
            }
        } else if record.error.is_empty() && !self.head.is_empty() {
            let text = String::from_utf8_lossy(&self.head).into_owned();
            record.error = redact(text, &[&self.secrets[0], &self.secrets[1]]);
        }
        self.store.submit(record);
    }
}

pub(crate) struct Tap {
    inner: Incoming,
    log: Log,
}

impl Tap {
    pub(crate) fn poll_frame(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let polled = Pin::new(&mut self.inner).poll_frame(cx);
        match &polled {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref() {
                    self.log.tap(data);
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
        if !HOP_BY_HOP.contains(&n)
            && !NOT_FORWARDED.contains(&n)
            && !listed.iter().any(|l| l.eq_ignore_ascii_case(n))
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
        text.push_str("：");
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

/// 请求体里的模型名及其字节范围，或 Gemini 路径里的模型名。
fn requested_model(
    protocol: Protocol,
    path: &str,
    body: &[u8],
) -> Option<(String, std::ops::Range<usize>)> {
    if protocol == Protocol::Gemini {
        let start = "/models/".len();
        let end = path.rfind(':')?;
        return Some((path.get(start..end)?.to_owned(), start..end));
    }
    let range = scan::find_model(body)?;
    let raw = &body[range.clone()];
    let name = if raw.contains(&b'\\') {
        serde_json::from_slice(&body[range.start - 1..=range.end]).ok()?
    } else {
        std::str::from_utf8(raw).ok()?.to_owned()
    };
    Some((name, range))
}

pub(crate) async fn forward(
    app: Arc<App>,
    snapshot: Arc<Snapshot>,
    protocol: Protocol,
    path: String,
    request: Request<Incoming>,
) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let body = match Limited::new(body, MAX_BODY).collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(e) => {
            return gateway_error(StatusCode::PAYLOAD_TOO_LARGE, &format!("读取请求体失败：{e}"));
        }
    };
    let start = Instant::now();
    let mut mark = start;
    let mut gateway_time = Duration::ZERO;

    let found = requested_model(protocol, &path, &body);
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
        record: Some(Record {
            time_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64),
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
            req_headers: loggable(&parts.headers, &[&snapshot.client_key]),
            res_headers: Vec::new(),
        }),
        start,
        head: Vec::new(),
        tail: Vec::new(),
        sent_model: String::new(),
        secrets: [snapshot.client_key.clone(), String::new()],
    };

    let usable = usable(&app, candidates);
    let Some(last) = usable.len().checked_sub(1) else {
        let message = format!("没有渠道提供模型 {model}");
        let record = log.record();
        record.status = 404;
        record.aborted = false;
        record.error = redact(message.clone(), &[&snapshot.client_key]);
        return gateway_error(StatusCode::NOT_FOUND, &message);
    };

    for (index, candidate) in usable.into_iter().enumerate() {
        let upstream = &candidate.upstream;
        let mut send_path = path.clone();
        let mut send_body = body.clone();
        if let (Some(rename), Some((_, range))) = (&candidate.rename, &found) {
            if protocol == Protocol::Gemini {
                send_path.replace_range(range.clone(), rename);
            } else {
                let quoted = serde_json::Value::from(&**rename).to_string();
                let escaped = &quoted[1..quoted.len() - 1];
                let mut spliced = Vec::with_capacity(body.len() + escaped.len());
                spliced.extend_from_slice(&body[..range.start]);
                spliced.extend_from_slice(escaped.as_bytes());
                spliced.extend_from_slice(&body[range.end..]);
                send_body = Bytes::from(spliced);
            }
        }
        log.sent_model = candidate.rename.as_deref().unwrap_or(model).to_owned();
        log.secrets[1].clone_from(&upstream.key);
        let record = log.record();
        record.channel.clone_from(&upstream.name);
        record.attempts = u8::try_from(index + 1).unwrap_or(u8::MAX);

        let uri = match upstream_uri(&upstream.prefix, &send_path, parts.uri.query()) {
            Ok(uri) => uri,
            Err(message) => {
                app.health.failure(upstream.id, 0, None);
                if index < last {
                    continue;
                }
                let record = log.record();
                record.status = 502;
                record.aborted = false;
                record.error = redact(message.clone(), &[&upstream.key]);
                return gateway_error(StatusCode::BAD_GATEWAY, &message);
            }
        };
        let mut outgoing = Request::new(Full::new(send_body));
        *outgoing.method_mut() = parts.method.clone();
        *outgoing.uri_mut() = uri;
        *outgoing.headers_mut() = upstream_headers(&parts.headers, protocol, upstream);

        gateway_time += mark.elapsed();
        let sent = tokio::time::timeout(HEADER_TIMEOUT, app.client.request(outgoing)).await;
        mark = Instant::now();

        let response = match sent {
            Ok(Ok(response)) => response,
            failed => {
                let message = match failed {
                    Ok(Err(e)) => format!("上游连接失败：{}", error_chain(&e)),
                    _ => "等待上游响应超时".to_owned(),
                };
                let message = redact(message, &[&upstream.key, &snapshot.client_key]);
                app.health.failure(upstream.id, 0, None);
                if index < last {
                    continue;
                }
                let record = log.record();
                record.status = 502;
                record.aborted = false;
                record.error.clone_from(&message);
                return gateway_error(StatusCode::BAD_GATEWAY, &message);
            }
        };

        let (mut head, inner) = response.into_parts();
        let status = head.status.as_u16();
        app.health.observe(upstream.id, &head.headers);
        let retryable = matches!(status, 401..=404 | 408 | 429 | 500..=599);
        if head.status.is_success() {
            app.health.success(upstream.id);
        } else if retryable {
            let retry_after = head
                .headers
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok()?.trim().parse::<u64>().ok());
            app.health.failure(upstream.id, status, retry_after);
            if index < last {
                continue;
            }
        }

        let event_stream = head
            .headers
            .get(CONTENT_TYPE)
            .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
        let res_headers = loggable(&head.headers, &[&upstream.key, &snapshot.client_key]);
        for name in HOP_BY_HOP {
            head.headers.remove(name);
        }
        gateway_time += mark.elapsed();
        let record = log.record();
        record.status = status;
        record.stream = event_stream || path.ends_with(":streamGenerateContent");
        record.res_headers = res_headers;
        record.gw_us = u32::try_from(gateway_time.as_micros()).unwrap_or(u32::MAX);
        return Response::from_parts(head, Body::Proxied(Box::new(Tap { inner, log })));
    }
    unreachable!("the last candidate always returns")
}
