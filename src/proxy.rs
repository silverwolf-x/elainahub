//! 转发、故障转移和响应旁路。
//! 请求体边收边发：找到 `model` 就选渠道并开始发送。时间 O(请求体)，旁路每请求 O(1) 额外空间。
//! 日志的整理（提取用量、脱敏）推迟到写线程。
use std::io;
use std::ops::Range;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use elaina_plugin::outcome;
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use hyper::header::{ACCEPT_ENCODING, CONNECTION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode, Uri};

use crate::accounts::{InFlight, Job};
use crate::redact::{self, Known};
use crate::route::{MAX_TRIES, Pick};
use crate::rules::{Lost, Seen, classify};
use crate::scan::{Found, ModelScan};
use crate::server::{Body, gateway_error};
use crate::store::{Store, next_id};
use crate::types::{AttemptState, Next, Protocol, ReqFacts, RequestRecord, RequestState, Transport, Try};
use crate::upload::Upload;
use crate::{App, Snapshot, now_ms};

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
/// 属于签发它的那个账号，换了账号就不能带过去。
const ACCOUNT_BOUND: [&str; 2] = ["x-codex-turn-state", "chatgpt-account-id"];
const ANTHROPIC_BETA: HeaderName = HeaderName::from_static("anthropic-beta");

fn millis(since: Instant) -> u32 {
    u32::try_from(since.elapsed().as_millis()).unwrap_or(u32::MAX)
}

/// 一个请求的记录。无论正常结束、出错还是客户端断开，都在 Drop 里提交一次。
struct Log {
    store: Store,
    entry: Option<Entry>,
}

struct Entry {
    record: RequestRecord,
    start: Instant,
    /// 当前这次尝试的开始时间。
    sent: Instant,
    /// 占着账号的一个并发位，直到响应结束。
    guard: Option<InFlight>,
    head: Vec<u8>,
    tail: Vec<u8>,
}

impl Log {
    fn entry(&mut self) -> &mut Entry {
        self.entry.as_mut().expect("entry is only taken in drop")
    }

    fn record(&mut self) -> &mut RequestRecord {
        &mut self.entry().record
    }

    /// 当前这次尝试。
    fn this(&mut self) -> &mut Try {
        self.record().tries.last_mut().expect("a try is recorded before it is sent")
    }

    fn tap(&mut self, chunk: &[u8]) {
        let entry = self.entry();
        if let Some(last) = entry.record.tries.last_mut().filter(|t| t.ttft_ms.is_none()) {
            last.ttft_ms = Some(millis(entry.start).max(1));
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

    /// 响应完整交付了。
    fn complete(&mut self) {
        let record = self.record();
        record.outcome = if (200..400).contains(&record.status) { outcome::OK } else { outcome::ERROR };
    }
}

impl Entry {
    /// 当前这次尝试结束。
    fn close_try(&mut self) {
        self.guard = None;
        let elapsed = millis(self.sent);
        if let Some(last) = self.record.tries.last_mut().filter(|t| t.duration_ms == 0) {
            last.duration_ms = elapsed;
        }
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        let Some(mut entry) = self.entry.take() else { return };
        entry.close_try();
        let mut record = entry.record;
        record.duration_ms = millis(entry.start);
        let head = Bytes::from(entry.head);
        if record.status >= 300 {
            record.error_body = head.clone();
        }
        if let Some(last) = record.tries.last_mut() {
            let skip = entry.tail.len().saturating_sub(TAIL);
            last.events = vec![head, Bytes::from(entry.tail).slice(skip..)];
        }
        self.store.submit(record);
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
                    self.log.complete();
                }
            }
            Poll::Ready(Some(Err(e))) => {
                let record = self.log.record();
                record.error = format!("上游流中断：{e}");
                record.outcome = outcome::INCOMPLETE;
            }
            Poll::Ready(None) => self.log.complete(),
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
            self.log.complete();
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

/// 从客户端的头得到发给上游的头，还没有凭据。`moved` 表示这个请求已经换过账号。
/// 返回值第二项表示删掉了别的账号的会话状态。
fn outgoing_headers(client: &HeaderMap, moved: bool) -> (HeaderMap, bool) {
    let listed: Vec<&str> = client
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    let mut out = HeaderMap::with_capacity(client.len() + 2);
    let mut removed = false;
    for (name, value) in client {
        let n = name.as_str();
        if HOP_BY_HOP.contains(&n) || NOT_FORWARDED.contains(&n) || listed.iter().any(|l| l.eq_ignore_ascii_case(n)) {
            continue;
        }
        if moved && ACCOUNT_BOUND.contains(&n) {
            removed = true;
            continue;
        }
        if moved && *name == ANTHROPIC_BETA && memchr::memmem::find(value.as_bytes(), b"oauth-").is_some() {
            removed = true;
            let kept: Vec<&[u8]> = value
                .as_bytes()
                .split(|b| *b == b',')
                .map(<[u8]>::trim_ascii)
                .filter(|beta| !beta.starts_with(b"oauth-"))
                .collect();
            if !kept.is_empty()
                && let Ok(kept) = HeaderValue::from_bytes(&kept.join(&b","[..]))
            {
                out.append(ANTHROPIC_BETA, kept);
            }
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    out.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    (out, removed)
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

/// 把模型名写成 JSON 字符串的内容（不含引号）。
fn escaped(name: &str) -> Bytes {
    let quoted = Bytes::from(serde_json::Value::from(name).to_string());
    quoted.slice(1..quoted.len() - 1)
}

fn operation(path: &str) -> u8 {
    if path.ends_with("/count_tokens") || path.ends_with(":countTokens") {
        elaina_plugin::operation::COUNT_TOKENS
    } else if path.ends_with("/compact") {
        elaina_plugin::operation::COMPACT
    } else {
        elaina_plugin::operation::GENERATE
    }
}

pub(crate) async fn forward(
    app: Arc<App>,
    snapshot: Arc<Snapshot>,
    client: Arc<str>,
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
    let subpath = path.trim_start_matches('/').contains('/') && protocol != Protocol::Chat;
    let route = match &found {
        Some(_) => snapshot.routes.find(protocol, model),
        None if subpath || parts.method != Method::POST => snapshot.routes.any(protocol),
        None => return gateway_error(StatusCode::BAD_REQUEST, "请求里没有 model 字段"),
    };

    let mut req = RequestState {
        id: next_id(),
        client,
        protocol,
        operation: operation(&path),
        agent: 0,
        class: 0,
        stream: path.ends_with(":streamGenerateContent"),
        path,
        model: model.to_owned(),
        facts: ReqFacts::default(),
        complete: false,
        body_bytes: upload.size(),
        headers: parts.headers,
        login: 0,
        models: Vec::new(),
    };
    let plugins = &snapshot.plugins;
    let replied = plugins.request(&mut req);
    let mut log = Log {
        store: app.store.clone(),
        entry: Some(Entry {
            record: RequestRecord::new(req, now_ms(), plugins.clone()),
            start,
            sent: start,
            guard: None,
            head: Vec::new(),
            tail: Vec::new(),
        }),
    };
    if let Some(reply) = replied {
        let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        log.record().status = status.as_u16();
        log.complete();
        let content_type = HeaderValue::from_str(&reply.content_type);
        let mut response = crate::server::reply(status, "application/json", reply.body);
        if let Ok(value) = content_type {
            response.headers_mut().insert(CONTENT_TYPE, value);
        }
        return response;
    }
    let reject = |mut log: Log, status: StatusCode, message: String| {
        let record = log.record();
        let known = Known::new(&app.secrets, [&record.req.headers, &record.credentials]);
        let message = redact::text(message, &known, MAX_ERROR);
        record.status = status.as_u16();
        record.outcome = outcome::ERROR;
        record.error.clone_from(&message);
        gateway_error(status, &message)
    };

    let mut tried: Vec<u32> = Vec::with_capacity(MAX_TRIES);
    let next = |log: &mut Log, tried: &[u32]| -> Option<Pick> {
        let RequestRecord { req, skipped, .. } = log.record();
        route?.next(req, tried, plugins, now_ms(), skipped).ok()
    };
    let Some(mut pick) = next(&mut log, &tried) else {
        let message = format!("没有渠道提供模型 {}", log.record().req.model);
        return reject(log, StatusCode::NOT_FOUND, message);
    };
    let count = route.map_or(0, |r| r.len());

    loop {
        let moved = !tried.is_empty();
        tried.push(pick.slot);
        let last = tried.len() >= count;
        let Pick { account, channel, prefix, gate, rename, protocol: target, why, guard, .. } = pick;
        let started_ms = now_ms();
        let entry = log.entry();
        entry.close_try();
        entry.guard = Some(guard);
        entry.sent = Instant::now();
        let req = &entry.record.req;

        let mut send_path = req.path.clone();
        let mut replace = None;
        if let (Some(name), Some((_, range))) = (&rename, &found) {
            if target == Protocol::Gemini {
                send_path.replace_range(range.clone(), name);
            } else {
                replace = Some((range, escaped(name)));
            }
        }
        let model_sent = rename.as_deref().unwrap_or(&req.model).to_owned();
        let (mut headers, turnstate_removed) = outgoing_headers(&req.headers, moved);
        let attempt = AttemptState {
            req,
            seq: u8::try_from(tried.len()).unwrap_or(u8::MAX),
            protocol: target,
            channel: channel.id,
            account: account.id,
            model: &model_sent,
        };
        let allowed = plugins.outbound(&attempt, &mut headers);
        let this = Try {
            seq: attempt.seq,
            channel_id: channel.id,
            account_id: account.id,
            channel: channel.name.as_str().into(),
            account: account.config().label.as_str().into(),
            price_permille: channel.price_permille,
            protocol: target,
            transport: Transport::Http,
            model_sent,
            status: 0,
            duration_ms: 0,
            ttft_ms: None,
            rule: 0,
            why,
            body_bytes: req.body_bytes,
            req_headers: headers.clone(),
            res_headers: HeaderMap::new(),
            events: Vec::new(),
            partial: false,
            turnstate_removed,
            losses: Vec::new(),
        };
        // 先记下再发：客户端在等响应头时断开，日志里也要有这次尝试。
        log.record().tries.push(this);
        if let Err(message) = allowed {
            // 跳过这种插件会串号，所以整个请求失败（R01）。
            log.this().rule = 1;
            return reject(log, StatusCode::INTERNAL_SERVER_ERROR, message);
        }

        // 任何一步没拿到响应头，都落到同一处处理。
        let auth = app.pool.auth(&account).await.map_err(|e| e.to_string());
        let outgoing = auth.and_then(|auth| {
            auth.apply(target, &mut headers);
            let client = app.upstreams.for_account(&channel, &account)?;
            let mut outgoing = Request::new(upload.attempt(replace, last));
            *outgoing.method_mut() = parts.method.clone();
            *outgoing.uri_mut() = upstream_uri(&prefix, &send_path, parts.uri.query())?;
            *outgoing.headers_mut() = headers;
            Ok((client, outgoing))
        });
        let sent = match outgoing {
            Err(message) => Err((Lost::Connect, message)),
            Ok((client, outgoing)) => {
                gateway_time += mark.elapsed();
                let sent = tokio::time::timeout(HEADER_TIMEOUT, client.request(outgoing)).await;
                mark = Instant::now();
                match sent {
                    Ok(Ok(response)) => Ok(response),
                    Ok(Err(e)) => Err((Lost::Connect, format!("上游连接失败：{}", error_chain(&e)))),
                    Err(_) => Err((Lost::Timeout, "等待上游响应超时".to_owned())),
                }
            }
        };

        let op = log.record().req.operation;
        let mut seen = Seen {
            status: 0,
            headers: &HeaderMap::new(),
            body: &[],
            lost: None,
            op,
            kind: account.kind,
            now_ms: now_ms(),
        };
        let response = match sent {
            Ok(response) => response,
            Err((lost, message)) => {
                // 客户端中途断开：不算渠道失败，也没有完整内容可以重试。状态留 0，表示没等到响应。
                if let Some(reason) = upload.failed() {
                    let message = format!("读取请求体失败：{reason}");
                    log.record().error.clone_from(&message);
                    return gateway_error(StatusCode::BAD_REQUEST, &message);
                }
                seen.lost = Some(lost);
                let decision = classify(&seen);
                let this = log.this();
                this.rule = decision.rule;
                app.pool.punish(&account, &gate, &Job { model: &this.model_sent, op, login: 0 }, &decision, started_ms);
                match next(&mut log, &tried) {
                    Some(other) if tried.len() < MAX_TRIES => {
                        pick = other;
                        continue;
                    }
                    _ => return reject(log, StatusCode::BAD_GATEWAY, message),
                }
            }
        };

        let (mut head, inner) = response.into_parts();
        let status = head.status.as_u16();
        let this = log.this();
        this.status = status;
        this.res_headers.clone_from(&head.headers);
        let event_stream =
            head.headers.get(CONTENT_TYPE).is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
        if event_stream {
            this.transport = Transport::Sse;
        }
        let mut retry = false;
        if head.status.is_success() {
            app.pool.succeed(&account, &gate, &Job { model: &this.model_sent, op, login: 0 }, &head.headers);
        } else {
            app.pool.observe(&account, &head.headers);
            seen.status = status;
            seen.headers = &head.headers;
            let decision = classify(&seen);
            this.rule = decision.rule;
            retry = decision.next != Next::Stop;
            if retry {
                app.pool.punish(&account, &gate, &Job { model: &this.model_sent, op, login: 0 }, &decision, started_ms);
            }
        }
        if retry
            && tried.len() < MAX_TRIES
            && let Some(other) = next(&mut log, &tried)
        {
            pick = other;
            continue;
        }

        for name in HOP_BY_HOP {
            head.headers.remove(name);
        }
        gateway_time += mark.elapsed();
        let record = log.record();
        record.res_headers.clone_from(&head.headers);
        record.status = status;
        record.req.stream |= event_stream;
        record.gw_us = u32::try_from(gateway_time.as_micros()).unwrap_or(u32::MAX);
        return Response::from_parts(head, Body::Proxied(Box::new(Tap { inner, log })));
    }
}
