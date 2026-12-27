//! 监听、鉴权和分派。
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use hyper::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, HeaderMap, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

use crate::config::Role;
use crate::types::Protocol;
use crate::{App, Client};
use crate::{admin, proxy};

pub(crate) enum Body {
    Full(Full<Bytes>),
    Proxied(Box<proxy::Tap>),
    Live(admin::live::Feed),
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        match self.get_mut() {
            Body::Full(full) => Pin::new(full).poll_frame(cx).map(|f| f.map(|r| r.map_err(|never| match never {}))),
            Body::Proxied(tap) => tap.poll_frame(cx),
            Body::Live(feed) => feed.poll(cx).map(|chunk| chunk.map(|bytes| Ok(Frame::data(bytes)))),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Body::Full(full) => full.is_end_stream(),
            Body::Proxied(tap) => tap.is_end_stream(),
            Body::Live(_) => false,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Body::Full(full) => full.size_hint(),
            Body::Proxied(tap) => tap.size_hint(),
            Body::Live(_) => SizeHint::default(),
        }
    }
}

pub(crate) fn reply(status: StatusCode, content_type: &'static str, body: Bytes) -> Response<Body> {
    let mut response = Response::new(Body::Full(Full::new(body)));
    *response.status_mut() = status;
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

pub(crate) fn json_reply(status: StatusCode, value: &Value) -> Response<Body> {
    reply(status, "application/json", Bytes::from(value.to_string()))
}

/// 代理路径上由网关自己产生的错误，形状兼容 OpenAI 和 Anthropic 客户端。
pub(crate) fn gateway_error(status: StatusCode, message: &str) -> Response<Body> {
    json_reply(status, &json!({"type": "error", "error": {"type": "gateway_error", "message": message}}))
}

/// 返回协议和拼在上游前缀后面的路径。
fn protocol_of(path: &str) -> Option<(Protocol, &str)> {
    if let Some(rest) = path.strip_prefix("/v1beta") {
        let target = rest.strip_prefix("/models/")?;
        return target.contains(':').then_some((Protocol::Gemini, rest));
    }
    let rest = path.strip_prefix("/v1").filter(|r| r.starts_with('/')).unwrap_or(path);
    let under = |base: &str| rest.strip_prefix(base).is_some_and(|tail| tail.is_empty() || tail.starts_with('/'));
    if rest == "/chat/completions" {
        Some((Protocol::Chat, rest))
    } else if under("/responses") {
        Some((Protocol::Responses, rest))
    } else if under("/messages") {
        Some((Protocol::Messages, rest))
    } else {
        None
    }
}

fn authorized<'a>(headers: &HeaderMap, query: Option<&str>, clients: &'a [Client]) -> Option<&'a Client> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let bearer = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()?.strip_prefix("Bearer "));
    let given = [bearer, header("x-api-key"), header("x-goog-api-key")];
    clients.iter().find(|client| {
        let key = Some(client.key.as_str());
        given.contains(&key) || query.is_some_and(|q| q.split('&').any(|p| p.strip_prefix("key=") == key))
    })
}

fn model_list(names: &[String]) -> Value {
    let data: Vec<Value> = names
        .iter()
        .map(|id| {
            json!({"id": id, "object": "model", "type": "model", "display_name": id,
                   "created": 0, "created_at": "1970-01-01T00:00:00Z", "owned_by": "elainahub"})
        })
        .collect();
    json!({"object": "list", "data": data, "has_more": false,
           "first_id": names.first(), "last_id": names.last()})
}

async fn route(app: Arc<App>, request: Request<Incoming>) -> Response<Body> {
    let path = request.uri().path();
    if path.starts_with("/api/") {
        return admin::handle(app, request).await;
    }
    if request.method() == Method::GET && (path == "/" || path == "/index.html") {
        let mut page = reply(
            StatusCode::OK,
            "text/html; charset=utf-8",
            Bytes::from_static(include_str!(concat!(env!("OUT_DIR"), "/ui.html")).as_bytes()),
        );
        page.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return page;
    }
    let lists_models = request.method() == Method::GET && matches!(path, "/v1/models" | "/models");
    let protocol = protocol_of(path).map(|(p, rest)| (p, rest.to_owned()));
    if !lists_models && protocol.is_none() {
        return gateway_error(StatusCode::NOT_FOUND, "未知路径");
    }
    let snapshot = app.snapshot();
    let client = authorized(request.headers(), request.uri().query(), &snapshot.clients);
    let Some(client) = client.filter(|c| c.config.role == Role::Inference) else {
        return gateway_error(StatusCode::UNAUTHORIZED, "网关密钥无效");
    };
    let client = client.id.clone();
    match protocol {
        Some((protocol, rest)) => proxy::forward(app, snapshot, client, protocol, rest, request).await,
        None => json_reply(StatusCode::OK, &model_list(&snapshot.routes.names)),
    }
}

pub(crate) async fn serve(listener: TcpListener, app: Arc<App>, mut stopped: watch::Receiver<bool>) {
    let (alive, mut drained) = mpsc::channel::<()>(1);
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = stopped.changed() => break,
        };
        let stream = match accepted {
            Ok((stream, _)) => stream,
            Err(e) => {
                eprintln!("接受连接失败：{e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        if let Err(e) = stream.set_nodelay(true) {
            eprintln!("设置 TCP_NODELAY 失败：{e}");
        }
        let app = app.clone();
        let alive = alive.clone();
        let mut stopped = stopped.clone();
        tokio::spawn(async move {
            let service = service_fn(move |request| {
                let app = app.clone();
                async move { Ok::<_, Infallible>(route(app, request).await) }
            });
            // 不给 hyper 定时器：它会在空闲 30 秒后关掉客户端的长连接。
            let connection = http1::Builder::new().serve_connection(TokioIo::new(stream), service);
            let mut connection = std::pin::pin!(connection);
            // 连接级错误基本是客户端断开，请求记录里已经标记 aborted。
            tokio::select! {
                _ = connection.as_mut() => {}
                _ = stopped.changed() => {
                    connection.as_mut().graceful_shutdown();
                    let _ = connection.await;
                }
            }
            drop(alive);
        });
    }
    drop(listener);
    drop(alive);
    // 所有连接任务丢掉发送端后 recv 返回 None。超时的由运行时关闭时中止。
    if tokio::time::timeout(Duration::from_secs(3), drained.recv()).await.is_err() {
        eprintln!("仍有请求未完成，强制结束");
    }
}
