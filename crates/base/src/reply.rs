//! 发给客户端的响应：正文的几种来源，和网关自己产生的回复。
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use hyper::header::{CONTENT_TYPE, HeaderValue};
use hyper::{Response, StatusCode};
use serde_json::{Value, json};

use crate::flights::Feed;
use crate::forward::relay::Relay;
use crate::types::Protocol;

/// 提前提交的响应体持有原转发任务。丢弃正文会一起取消它。
pub struct Waiting {
    task: Pin<Box<dyn Future<Output = Response<Body>> + Send>>,
    ping: Bytes,
    started: bool,
    interval: Duration,
    next: Option<Pin<Box<tokio::time::Sleep>>>,
}

pub enum Body {
    Waiting(Box<Waiting>),
    Full(Full<Bytes>),
    Proxied(Box<Relay>),
    Live(Feed),
}

impl Body {
    pub fn waiting(
        ping: Bytes,
        interval: Duration,
        task: Pin<Box<dyn Future<Output = Response<Body>> + Send>>,
    ) -> Self {
        Self::Waiting(Box::new(Waiting { task, ping, started: false, interval, next: None }))
    }

    pub fn empty() -> Body {
        Body::Full(Full::default())
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let body = self.get_mut();
        match body {
            Body::Waiting(wait) => {
                if !wait.started {
                    wait.started = true;
                    if !wait.interval.is_zero() {
                        wait.next = Some(Box::pin(tokio::time::sleep(wait.interval)));
                    }
                    return Poll::Ready(Some(Ok(Frame::data(wait.ping.clone()))));
                }
                if let Poll::Ready(ready) = wait.task.as_mut().poll(cx) {
                    *body = ready.into_body();
                    return Pin::new(body).poll_frame(cx);
                }
                let Some(next) = &mut wait.next else { return Poll::Pending };
                if next.as_mut().poll(cx).is_pending() {
                    return Poll::Pending;
                }
                next.as_mut().reset(tokio::time::Instant::now() + wait.interval);
                Poll::Ready(Some(Ok(Frame::data(wait.ping.clone()))))
            }
            Body::Full(full) => Pin::new(full).poll_frame(cx).map(|f| f.map(|r| r.map_err(|never| match never {}))),
            Body::Proxied(relay) => relay.poll_frame(cx),
            Body::Live(feed) => feed.poll(cx).map(|chunk| chunk.map(|bytes| Ok(Frame::data(bytes)))),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Body::Full(full) => full.is_end_stream(),
            Body::Proxied(relay) => relay.is_end_stream(),
            Body::Waiting(_) | Body::Live(_) => false,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Body::Full(full) => full.size_hint(),
            Body::Proxied(relay) => relay.size_hint(),
            Body::Waiting(_) | Body::Live(_) => SizeHint::default(),
        }
    }
}

pub fn reply(status: StatusCode, content_type: &'static str, body: Bytes) -> Response<Body> {
    let mut response = Response::new(Body::Full(Full::new(body)));
    *response.status_mut() = status;
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

pub fn json_reply(status: StatusCode, value: &Value) -> Response<Body> {
    reply(status, "application/json", Bytes::from(value.to_string()))
}

/// 挂在回复上：请求页里没有这条请求，不能给客户端编号。
#[derive(Clone)]
pub struct Unrecorded;

/// 网关自己写的错误文字，末尾带上请求编号，写法和 new-api 一样。客户端靠前面的字判断，只能加在最后。
pub fn numbered(message: &str, id: u64) -> String {
    format!("{message} (request id: {id})")
}

/// 还没开始记录就拒绝时的错误，用客户端那种协议的形状。
pub fn error_reply(protocol: Protocol, status: StatusCode, message: &str) -> Response<Body> {
    let mut response = coded_reply(protocol, status, message, None);
    response.extensions_mut().insert(Unrecorded);
    response
}

/// 推理接口上由网关自己产生的错误，带上上游给的错误码。只有 OpenAI 的两种形状有 `code`。
pub fn coded_reply(protocol: Protocol, status: StatusCode, message: &str, code: Option<String>) -> Response<Body> {
    let kind = match status.as_u16() {
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        400..=499 => "invalid_request_error",
        503 => "overloaded_error",
        _ => "api_error",
    };
    let value = match protocol {
        Protocol::Messages => json!({"type": "error", "error": {"type": kind, "message": message}}),
        Protocol::Chat | Protocol::Responses => {
            json!({"error": {"message": message, "type": kind, "param": null, "code": code}})
        }
        Protocol::Gemini => {
            let name = match status.as_u16() {
                401 => "UNAUTHENTICATED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RESOURCE_EXHAUSTED",
                400..=499 => "INVALID_ARGUMENT",
                503 => "UNAVAILABLE",
                504 => "DEADLINE_EXCEEDED",
                _ => "INTERNAL",
            };
            json!({"error": {"code": status.as_u16(), "message": message, "status": name}})
        }
    };
    json_reply(status, &value)
}

/// 插件要求直接回复。
pub fn plugin_reply(plugin: crate::plugins::Reply) -> Response<Body> {
    let status = StatusCode::from_u16(plugin.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = reply(status, "application/json", plugin.body);
    if let Ok(kind) = HeaderValue::from_str(&plugin.content_type) {
        response.headers_mut().insert(CONTENT_TYPE, kind);
    }
    response
}
