//! 把 Responses WebSocket 的每轮请求交给普通流式转发。
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{ACCEPT, CONNECTION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, UPGRADE};
use hyper::upgrade::OnUpgrade;
use hyper::{Method, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, split};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep, timeout};

use super::{CLOSE, Decoder, HANDSHAKE, MAX_MESSAGE, PING, PONG, READ, TEXT, accept_key, client_key, pack};
use crate::accounts::client_login::Login;
use crate::config::Role;
use crate::forward::outgoing::HOP_BY_HOP;
use crate::forward::proxy::{self, Call, Engine};
use crate::forward::tap::{Event, Frames, MAX_WIRE_EVENT};
use crate::server::{Body, error_reply};
use crate::store::next_id;
use crate::types::Protocol;

const PENDING: usize = 4;
const IDLE: Duration = Duration::from_secs(5 * 60);
const LIFETIME: Duration = Duration::from_secs(60 * 60);
const HEARTBEAT: Duration = Duration::from_secs(25);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

struct Session {
    key: String,
    query: String,
    agent: u8,
    headers: HeaderMap,
    credentials: HeaderMap,
    login: Login,
}

pub(crate) fn upgrade(
    engine: &Arc<Engine>,
    call: Call<'_>,
    body: Incoming,
    downstream: OnUpgrade,
    alive: mpsc::Sender<()>,
) -> Response<Body> {
    let mut session = Session {
        key: call.client.key.clone(), query: call.query, agent: call.agent,
        headers: call.headers, credentials: call.credentials, login: call.login,
    };
    let Some(key) = client_key(&session.headers, &session.credentials, &body) else {
        return error_reply(Protocol::Responses, StatusCode::BAD_REQUEST, "Expected a version 13 WebSocket upgrade");
    };
    let response = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header("sec-websocket-accept", accept_key(key))
        .body(Body::empty()).expect("valid WebSocket handshake");
    let listed: Vec<HeaderName> = session.headers.get_all(CONNECTION).iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| name.trim().parse().ok())
        .collect();
    for name in listed {
        session.headers.remove(name);
    }
    for name in HOP_BY_HOP {
        session.headers.remove(name);
    }
    for headers in [&mut session.headers, &mut session.credentials] {
        let names: Vec<_> = headers.keys().filter(|name| name.as_str().starts_with("sec-websocket-")).cloned().collect();
        for name in names {
            headers.remove(name);
        }
    }
    session.headers.remove(CONTENT_ENCODING);
    session.headers.remove(CONTENT_LENGTH);
    session.headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    session.headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
    let engine = engine.clone();
    tokio::spawn(async move {
        let _alive = alive;
        let mut stop = engine.stopped.clone();
        tokio::select! {
            biased;
            _ = stop.changed() => {}
            _ = async {
                if let Ok(Ok(downstream)) = timeout(HANDSHAKE, downstream).await {
                    session.serve(&engine, TokioIo::new(downstream)).await;
                }
            } => {}
        }
    });
    response
}

enum Output {
    Text(Bytes),
    Flushed(oneshot::Sender<()>),
}

impl Session {
    async fn serve(self, engine: &Arc<Engine>, io: impl AsyncRead + AsyncWrite + Unpin) {
        let (reader, mut writer) = split(io);
        let (requests, pending) = mpsc::channel(PENDING);
        let (pongs, controls) = mpsc::channel(16);
        let (events, output) = mpsc::channel(1);
        let mut wire = BytesMut::new();
        let close = tokio::select! {
            biased;
            close = read(reader, requests, pongs) => close,
            _ = sleep(LIFETIME) => Some(close_code(1001)),
            _ = write(&mut writer, &mut wire, controls, output) => None,
            code = self.run(engine, pending, events) => code.map(close_code),
        };
        // 已经写了一半的数据帧时只能断开，插入关闭帧会破坏分帧。
        if let Some(close) = close && wire.is_empty() {
            let _ = timeout(Duration::from_secs(1), send_frame(&mut writer, &mut wire, CLOSE, &close)).await;
        }
    }

    async fn run(
        &self,
        engine: &Arc<Engine>,
        mut pending: mpsc::Receiver<Bytes>,
        output: mpsc::Sender<Output>,
    ) -> Option<u16> {
        loop {
            let message = match timeout(IDLE, pending.recv()).await {
                Ok(Some(message)) => message,
                Ok(None) => return None,
                Err(_) => return Some(1000),
            };
            let snapshot = engine.app.snapshot();
            let Some(client) = snapshot.client(&self.key).filter(|client| client.config.role == Role::Inference) else {
                return Some(1008);
            };
            match create(&message) {
                Ok(body) => {
                    let call = Call {
                        id: next_id(), start: Instant::now(), client, protocol: Protocol::Responses,
                        agent: self.agent, method: Method::POST, path: "/responses".to_owned(),
                        query: self.query.clone(), headers: self.headers.clone(),
                        credentials: self.credentials.clone(), login: self.login.clone(),
                    };
                    drop(message);
                    let response = proxy::forward(engine, &snapshot, call, Full::new(body)).await;
                    deliver(response, &output).await?;
                }
                Err((code, message)) => {
                    send(&output, error_event(400, json!({
                        "type": "invalid_request_error", "code": code, "message": message,
                    }))).await?;
                }
            }
            let (flushed, done) = oneshot::channel();
            output.send(Output::Flushed(flushed)).await.ok()?;
            done.await.ok()?;
        }
    }
}

fn close_code(code: u16) -> Bytes {
    Bytes::copy_from_slice(&code.to_be_bytes())
}

async fn read(mut reader: impl AsyncRead + Unpin, requests: mpsc::Sender<Bytes>, pongs: mpsc::Sender<Bytes>) -> Option<Bytes> {
    let mut decoder = Decoder { masked: true, ..Decoder::default() };
    let mut buffer = [0; READ];
    loop {
        let size = reader.read(&mut buffer).await.ok()?;
        if size == 0 {
            return None;
        }
        let mut close = None;
        let mut overflow = false;
        let decoded = decoder.decode(&buffer[..size], &mut |opcode, data| {
            let queued = match opcode {
                TEXT => requests.try_send(Bytes::copy_from_slice(data)).is_ok(),
                PING => pongs.try_send(Bytes::copy_from_slice(data)).is_ok(),
                CLOSE => {
                    close = Some(Bytes::copy_from_slice(data));
                    true
                }
                _ => true,
            };
            if !queued {
                overflow = true;
                return Err(io::Error::other("websocket queue full"));
            }
            Ok(())
        });
        if decoded.is_err() {
            return Some(close_code(if overflow { 1008 } else { 1002 }));
        }
        if close.is_some() {
            return close;
        }
    }
}

async fn write(
    writer: &mut (impl AsyncWrite + Unpin),
    wire: &mut BytesMut,
    mut controls: mpsc::Receiver<Bytes>,
    mut output: mpsc::Receiver<Output>,
) -> Option<()> {
    let mut heartbeat = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let (opcode, payload) = tokio::select! {
            biased;
            _ = heartbeat.tick() => (PING, Bytes::new()),
            payload = controls.recv() => (PONG, payload?),
            event = output.recv() => match event? {
                Output::Text(text) => (TEXT, text),
                Output::Flushed(flushed) => {
                    let _ = flushed.send(());
                    continue;
                }
            }
        };
        timeout(WRITE_TIMEOUT, send_frame(writer, wire, opcode, &payload)).await.ok()?.ok()?;
    }
}

async fn send_frame(writer: &mut (impl AsyncWrite + Unpin), wire: &mut BytesMut, opcode: u8, payload: &[u8]) -> io::Result<()> {
    pack(wire, true, opcode, payload, false)?;
    writer.write_all(wire).await?;
    writer.flush().await?;
    wire.clear();
    Ok(())
}

type Fields<'a> = BTreeMap<String, &'a RawValue>;

fn create(message: &[u8]) -> Result<Bytes, (&'static str, &'static str)> {
    let mut body: Fields<'_> = serde_json::from_slice(message)
        .map_err(|_| ("invalid_json", "response.create must be a valid JSON object"))?;
    let kind = body.remove("type").and_then(|value| serde_json::from_str::<String>(value.get()).ok());
    if kind.as_deref() != Some("response.create") {
        return Err(("invalid_type", "Expected a response.create message"));
    }
    if body.get("stream").is_some_and(|value| value.get() != "true") {
        return Err(("invalid_stream", "Responses WebSocket requires stream=true"));
    }
    body.insert("stream".to_owned(), serde_json::from_str("true").expect("valid JSON"));
    serde_json::to_vec(&body).map(Bytes::from).map_err(|_| ("invalid_json", "Invalid response.create body"))
}

fn error_event(status: u16, error: Value) -> Bytes {
    json!({"type": "error", "status": status, "error": error}).to_string().into()
}

async fn send(output: &mpsc::Sender<Output>, bytes: Bytes) -> Option<()> {
    output.send(Output::Text(bytes)).await.ok()
}

async fn deliver(response: Response<Body>, output: &mpsc::Sender<Output>) -> Option<()> {
    let status = response.status();
    let sse = response.headers().get(CONTENT_TYPE).is_some_and(|value| {
        value.as_bytes().starts_with(b"text/event-stream")
    });
    if status.is_success() && sse {
        return stream(response.into_body(), output).await;
    }
    let body = Limited::new(response.into_body(), MAX_MESSAGE - 1024).collect().await.ok()
        .and_then(|body| serde_json::from_slice::<Value>(&body.to_bytes()).ok());
    if !status.is_success() {
        let error = body.and_then(|mut value| value.get_mut("error").filter(|error| error.is_object()).map(std::mem::take))
            .unwrap_or_else(|| json!({"type": "api_error", "message": status.canonical_reason().unwrap_or("Request failed")}));
        return send(output, error_event(status.as_u16(), error)).await;
    }
    if let Some(body) = body
        && let Some(kind) = match body["status"].as_str() {
            Some("completed") => Some("response.completed"),
            Some("failed") => Some("response.failed"),
            Some("incomplete") => Some("response.incomplete"),
            _ => None,
        }
        && let Some(created) = created(&body)
    {
        send(output, created).await?;
        let terminal = json!({"type": kind, "response": body}).to_string();
        if terminal.len() <= MAX_MESSAGE {
            return send(output, terminal.into()).await;
        }
    }
    send(output, failed(None)).await
}

fn created(response: &Value) -> Option<Bytes> {
    let id = response["id"].as_str().filter(|id| !id.is_empty() && id.len() <= 1024)?;
    Some(json!({"type":"response.created", "response": {
        "id":id, "object":"response", "status":"in_progress", "output":[],
        "model":response.get("model").and_then(Value::as_str).filter(|model| model.len() <= 1024),
        "created_at":response.get("created_at").and_then(Value::as_u64),
    }}).to_string().into())
}

fn failed(id: Option<&str>) -> Bytes {
    json!({"type":"response.failed", "response": {
        "id":id, "object":"response", "status":"failed", "output":[],
        "error":{"code":"server_error", "message":"Responses stream ended without a valid terminal event"},
    }}).to_string().into()
}

#[derive(Deserialize)]
struct Kind {
    #[serde(rename = "type")]
    name: Option<String>,
}

fn event(event: &Event<'_>) -> Result<Option<(String, Bytes)>, ()> {
    let data = event.data.trim_ascii();
    if !event.cut.is_empty() {
        return Err(());
    }
    if data.is_empty() || data == b"[DONE]" {
        return Ok(None);
    }
    if !data.starts_with(b"{") {
        return Err(());
    }
    let kind: Kind = serde_json::from_slice(data).map_err(|_| ())?;
    if let Some(name) = kind.name {
        return Ok(Some((name, Bytes::copy_from_slice(event.data))));
    }
    let mut fields: Fields<'_> = serde_json::from_slice(data).map_err(|_| ())?;
    let name = match std::str::from_utf8(event.name).map_err(|_| ())? {
        "" if fields.contains_key("error") => "error",
        "" => return Err(()),
        name => name,
    };
    let name_json = RawValue::from_string(json!(name).to_string()).map_err(|_| ())?;
    fields.insert("type".to_owned(), &name_json);
    let bytes = serde_json::to_vec(&fields).map_err(|_| ())?;
    if bytes.len() > MAX_MESSAGE {
        return Err(());
    }
    Ok(Some((name.to_owned(), bytes.into())))
}

async fn stream(mut body: Body, output: &mpsc::Sender<Output>) -> Option<()> {
    let mut frames = Frames::new(MAX_WIRE_EVENT);
    let mut opened = false;
    let mut id = None;
    let mut ended = false;
    loop {
        let (bytes, eof) = match body.frame().await {
            Some(Ok(frame)) => match frame.into_data() {
                Ok(bytes) => (bytes, false),
                Err(_) => continue,
            },
            _ => (Bytes::from_static(b"\n\n"), true),
        };
        let mut rest = &bytes[..];
        while !rest.is_empty() && !ended {
            let mut item = Ok(None);
            let used = frames.feed(rest, |value| {
                item = event(value);
                matches!(item, Ok(None))
            });
            match item {
                Ok(Some((kind, data))) => {
                    ended = matches!(kind.as_str(), "response.completed" | "response.failed" | "response.incomplete"
                        | "response.cancelled" | "response.canceled" | "error");
                    if !opened && (kind == "response.created" || kind == "response.in_progress" || ended)
                        && let Some(response) = crate::forward::scan::member(&data, "response")
                            .and_then(|response| serde_json::from_slice::<Value>(response).ok())
                    {
                        if kind != "response.created" && let Some(created) = created(&response) {
                            send(output, created).await?;
                            opened = true;
                        }
                        id = response.get("id").and_then(Value::as_str)
                            .filter(|id| id.len() <= 1024).map(str::to_owned);
                    }
                    opened |= kind == "response.created";
                    send(output, data).await?;
                }
                Ok(None) => break,
                Err(()) => return send(output, failed(id.as_deref())).await,
            }
            rest = &rest[used..];
        }
        // 终止事件之后仍按普通转发流程收尾和记账。
        if eof {
            return if ended { Some(()) } else { send(output, failed(id.as_deref())).await };
        }
    }
}
