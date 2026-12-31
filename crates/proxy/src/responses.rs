//! 把 Responses WebSocket 的每轮请求交给普通流式转发。
pub(super) mod state;
pub(crate) use state::{Protection, Turn};
use state::History;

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
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout};

use base::config::Role;
use base::forward::outgoing::HOP_BY_HOP;
use base::forward::tap::{Event, Frames, MAX_WIRE_EVENT};
use base::forward::ws::{CLOSE, Decoder, HANDSHAKE, MAX_MESSAGE, PING, PONG, READ, TEXT, accept_key, client_key, pack};
use base::reply::{Body, error_reply};
use base::store::next_id;
use base::types::Protocol;

use crate::client_login::Login;
use crate::{Call, Engine};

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

pub fn upgrade(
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
    Created(Bytes, Active),
    Terminal(Bytes),
    Flushed(oneshot::Sender<()>),
}

enum Control {
    Pong(Bytes),
    Interrupt { id: String, valid: bool },
}

struct Active {
    id: String,
    sender: Option<oneshot::Sender<base::forward::ws::Interrupt>>,
    submitted: bool,
}

impl Session {
    async fn serve(self, engine: &Arc<Engine>, io: impl AsyncRead + AsyncWrite + Unpin) {
        let (reader, mut writer) = split(io);
        let (requests, pending) = mpsc::channel(PENDING);
        let (pongs, controls) = mpsc::channel(16);
        let (events, output) = mpsc::channel(1);
        let mut wire = BytesMut::new();
        let (activity, heard) = watch::channel(Instant::now());
        let close = tokio::select! {
            biased;
            close = read(reader, requests, pongs, activity) => close,
            _ = disconnected(heard) => Some(close_code(1001)),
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
        mut pending: mpsc::Receiver<(Bytes, OwnedSemaphorePermit)>,
        output: mpsc::Sender<Output>,
    ) -> Option<u16> {
        let (idle, lifetime) = engine.app.snapshot().plugins.active_settings("responses-websocket", |settings| {
            let seconds = |key: &str, fallback: Duration| settings[key].as_u64()
                .map(Duration::from_secs).unwrap_or(fallback);
            (seconds("inbound_idle_seconds", IDLE), seconds("inbound_lifetime_seconds", LIFETIME))
        }).unwrap_or((IDLE, LIFETIME));
        let expires = Instant::now() + lifetime;
        let mut history: Option<History> = None;
        let secrets = &engine.app.secrets;
        let scope = base::forward::scan::session_header(&self.headers)
            .map(|id| (secrets.fingerprint(self.key.as_bytes()), secrets.fingerprint(id)));
        loop {
            let message = tokio::select! {
                biased;
                _ = tokio::time::sleep_until(expires) => {
                    send(&output, error_event(400, json!({"type":"invalid_request_error",
                        "code":"websocket_connection_limit_reached","message":"Open a new Responses WebSocket connection"}))).await?;
                    let (tx, rx) = oneshot::channel();
                    output.send(Output::Flushed(tx)).await.ok()?;
                    rx.await.ok()?;
                    return Some(1000);
                }
                result = timeout(idle, pending.recv()) => match result {
                    Ok(Some((message, _permit))) => message,
                    Ok(None) => return None,
                    Err(_) => return Some(1000),
                }
            };
            let snapshot = engine.app.snapshot();
            let Some(client) = snapshot.client(&self.key).filter(|client| client.config.role == Role::Inference) else {
                return Some(1008);
            };
            match create(&message) {
                Ok((body, standalone)) => {
                    let frame_role = snapshot.plugins.active_settings("codex-guardian", |_| ())
                        .and_then(|_| crate::guardian::classify(None, &message));
                    drop(message);
                    let policy = snapshot.plugins.active_settings("responses-websocket", |value|
                        state::Settings::deserialize(value).ok()).flatten().unwrap_or_default();
                    if !policy.replay {
                        history = None;
                    }
                    let guard = match scope.filter(|_| policy.session_protection)
                        .map(|key| engine.sessions.admit(key, policy.limits)).transpose() {
                        Ok(guard) => guard,
                        Err(denied) => {
                            send(&output, error_event(429, denied.error())).await?;
                            continue;
                        }
                    };
                    let full = history.as_ref().and_then(|previous| previous.full(&body));
                    let initial = policy.replay && standalone;
                    let mut request = body;
                    let mut replaying = false;
                    loop {
                        let call = Call {
                            id: next_id(), start: Instant::now(), client, protocol: Protocol::Responses,
                            agent: self.agent, method: Method::POST, path: "/responses".to_owned(),
                            query: self.query.clone(), headers: self.headers.clone(),
                            credentials: self.credentials.clone(), login: self.login.clone(),
                        };
                        let turn = Arc::new(Turn { guard: guard.clone(), replaying, allow_interrupt: policy.interrupt, ..Default::default() });
                        let response = crate::forward_turn(engine, &snapshot, call, Full::new(request.clone()), Some(turn.clone()), frame_role).await;
                        let mut delivery = Delivery {
                            output: &output, turn, can_replay: !replaying && (initial || full.is_some()),
                            continuation: full.is_some(),
                            missing: false, completed: None,
                        };
                        deliver(response, &mut delivery).await?;
                        if delivery.missing {
                            if let Some(full) = &full { request = full.clone(); }
                            replaying = true;
                            continue;
                        }
                        if let Some(response) = delivery.completed {
                            if let Some(guard) = &guard {
                                guard.success();
                            }
                            if policy.replay {
                                history = History::completed(full.as_deref().unwrap_or(&request), &response);
                            }
                        }
                        break;
                    }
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

async fn disconnected(mut heard: watch::Receiver<Instant>) {
    loop {
        let deadline = *heard.borrow_and_update() + HEARTBEAT + Duration::from_secs(30);
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => return,
            changed = heard.changed() => if changed.is_err() { return; }
        }
    }
}

async fn read(mut reader: impl AsyncRead + Unpin, requests: mpsc::Sender<(Bytes, OwnedSemaphorePermit)>,
    pongs: mpsc::Sender<Control>, activity: watch::Sender<Instant>) -> Option<Bytes> {
    let budget = Arc::new(Semaphore::new(MAX_MESSAGE));
    let mut decoder = Decoder::default();
    decoder.masked = true;
    let mut buffer = [0; READ];
    loop {
        let size = reader.read(&mut buffer).await.ok()?;
        if size == 0 {
            return None;
        }
        let mut close = None;
        let mut overflow = false;
        let decoded = decoder.decode(&buffer[..size], &mut |opcode, data| {
            activity.send_replace(Instant::now());
            let queued = match opcode {
                TEXT => {
                    if serde_json::from_slice::<Kind>(data).ok().and_then(|kind| kind.name).as_deref() == Some("response.interrupt") {
                        let event: Value = serde_json::from_slice(data).map_err(io::Error::other)?;
                        let id = event["response_id"].as_str().filter(|id| id.len() <= 1024).unwrap_or_default();
                        pongs.try_send(Control::Interrupt { id: id.to_owned(), valid: !id.is_empty() && event["mode"] == "discard_partial_items" }).is_ok()
                    } else {
                        budget.clone().try_acquire_many_owned(data.len() as u32).is_ok_and(|permit|
                            requests.try_send((Bytes::copy_from_slice(data), permit)).is_ok())
                    }
                }
                PING => pongs.try_send(Control::Pong(Bytes::copy_from_slice(data))).is_ok(),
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
            return Some(close_code(if overflow { 1013 } else { 1002 }));
        }
        if close.is_some() {
            return close;
        }
    }
}

async fn write(
    writer: &mut (impl AsyncWrite + Unpin),
    wire: &mut BytesMut,
    mut controls: mpsc::Receiver<Control>,
    mut output: mpsc::Receiver<Output>,
) -> Option<()> {
    let mut active: Option<Active> = None;
    let mut receipt: Option<oneshot::Receiver<bool>> = None;
    let mut heartbeat = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let (opcode, payload) = tokio::select! {
            biased;
            result = async { receipt.as_mut().expect("guarded receipt").await }, if receipt.is_some() => {
                receipt = None;
                // true 表示整个帧已刷出；关闭表示结果未知，两者都等待上游终态。
                if !matches!(result, Ok(false)) { continue; }
                let target = active.as_ref()?;
                (TEXT, json!({"type":"response.interrupt.failed","response_id":target.id}).to_string().into())
            },
            _ = heartbeat.tick() => (PING, Bytes::new()),
            control = controls.recv() => match control? {
                Control::Pong(bytes) => (PONG, bytes),
                Control::Interrupt { id, valid } => {
                    if let Some(target) = active.as_mut().filter(|target| valid && target.id == id) {
                        if target.submitted {
                            continue;
                        }
                        if let Some(sender) = target.sender.take() {
                            let frame = json!({"type":"response.interrupt","mode":"discard_partial_items","response_id":id});
                            let (tx, rx) = oneshot::channel();
                            let interrupt = base::forward::ws::Interrupt { payload: frame.to_string().into(), receipt: Some(tx) };
                            if sender.send(interrupt).is_ok() {
                                receipt = Some(rx);
                                target.submitted = true;
                                continue;
                            }
                        }
                    }
                    (TEXT, json!({"type":"response.interrupt.failed","response_id":id}).to_string().into())
                }
            },
            event = output.recv() => match event? {
                Output::Text(text) => (TEXT, text),
                Output::Created(text, target) => {
                    receipt = None;
                    active = Some(target);
                    (TEXT, text)
                }
                Output::Terminal(text) => {
                    receipt = None;
                    active = None;
                    (TEXT, text)
                }
                Output::Flushed(flushed) => {
                    receipt = None;
                    active = None;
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

fn create(message: &[u8]) -> Result<(Bytes, bool), (&'static str, &'static str)> {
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
    let standalone = ["previous_response_id", "conversation", "prompt", "context_management"].iter()
        .all(|key| !body.contains_key(*key));
    serde_json::to_vec(&body).map(|bytes| (Bytes::from(bytes), standalone)).map_err(|_| ("invalid_json", "Invalid response.create body"))
}

fn error_event(status: u16, error: Value) -> Bytes {
    json!({"type": "error", "status": status, "error": error}).to_string().into()
}

async fn send(output: &mpsc::Sender<Output>, bytes: Bytes) -> Option<()> {
    output.send(Output::Text(bytes)).await.ok()
}

struct Delivery<'a> {
    output: &'a mpsc::Sender<Output>,
    turn: Arc<Turn>,
    can_replay: bool,
    continuation: bool,
    missing: bool,
    completed: Option<Value>,
}

impl Delivery<'_> {
    fn retry(&mut self, value: &Value) -> bool {
        let code = "websocket_connection_limit_reached";
        let expired = value["code"] == code || value["error"]["code"] == code || value["response"]["error"]["code"] == code;
        self.missing = self.can_replay && (expired || self.continuation && base::forward::ws::previous_missing(value));
        self.missing
    }

    async fn created(&mut self, data: Bytes, id: Option<&str>) -> Option<()> {
        self.can_replay = false;
        let target = Active {
            id: id.unwrap_or_default().to_owned(),
            sender: self.turn.interrupt.lock().unwrap().take(),
            submitted: false,
        };
        self.output.send(Output::Created(data, target)).await.ok()
    }

    async fn terminal(&self, data: Bytes) -> Option<()> {
        self.output.send(Output::Terminal(data)).await.ok()
    }
}

async fn deliver(response: Response<Body>, delivery: &mut Delivery<'_>) -> Option<()> {
    let status = response.status();
    let sse = response.headers().get(CONTENT_TYPE).is_some_and(|value| {
        value.as_bytes().starts_with(b"text/event-stream")
    });
    if status.is_success() && sse {
        return stream(response.into_body(), delivery).await;
    }
    let body = Limited::new(response.into_body(), MAX_MESSAGE - 1024).collect().await.ok()
        .and_then(|body| serde_json::from_slice::<Value>(&body.to_bytes()).ok());
    if !status.is_success() {
        let error = body.and_then(|mut value| value.get_mut("error").filter(|error| error.is_object()).map(std::mem::take))
            .unwrap_or_else(|| json!({"type": "api_error", "message": status.canonical_reason().unwrap_or("Request failed")}));
        if delivery.retry(&error) { return Some(()) }
        return delivery.terminal(error_event(status.as_u16(), error)).await;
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
        if kind == "response.failed" && delivery.retry(&body) { return Some(()) }
        delivery.created(created, body["id"].as_str()).await?;
        let terminal = json!({"type": kind, "response": body}).to_string();
        if terminal.len() <= MAX_MESSAGE {
            if kind == "response.completed" { delivery.completed = Some(body); }
            return delivery.terminal(terminal.into()).await;
        }
    }
    delivery.terminal(failed(None)).await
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

async fn stream(mut body: Body, delivery: &mut Delivery<'_>) -> Option<()> {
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
                    if matches!(kind.as_str(), "error" | "response.failed") && delivery.can_replay
                        && serde_json::from_slice::<Value>(&data).is_ok_and(|value| delivery.retry(&value))
                    {
                        return Some(());
                    }
                    delivery.can_replay = false;
                    if kind == "response.completed" {
                        delivery.completed = serde_json::from_slice::<Value>(&data).ok()
                            .and_then(|mut value| value.get_mut("response").map(Value::take));
                    }
                    ended = matches!(kind.as_str(), "response.completed" | "response.failed" | "response.incomplete"
                        | "response.cancelled" | "response.canceled" | "error");
                    if !opened && (kind == "response.created" || kind == "response.in_progress" || ended)
                        && let Some(response) = base::forward::scan::member(&data, "response")
                            .and_then(|response| serde_json::from_slice::<Value>(response).ok())
                    {
                        if kind != "response.created" && let Some(created) = created(&response) {
                            delivery.created(created, response["id"].as_str()).await?;
                            opened = true;
                        }
                        id = response.get("id").and_then(Value::as_str)
                            .filter(|id| id.len() <= 1024).map(str::to_owned);
                    }
                    opened |= kind == "response.created";
                    if kind == "response.created" {
                        delivery.created(data, id.as_deref()).await?;
                    } else if ended {
                        delivery.terminal(data).await?;
                    } else {
                        send(delivery.output, data).await?;
                    }
                }
                Ok(None) => break,
                Err(()) => return delivery.terminal(failed(id.as_deref())).await,
            }
            rest = &rest[used..];
        }
        // 终止事件之后仍按普通转发流程收尾和记账。
        if eof {
            return if ended { Some(()) } else { delivery.terminal(failed(id.as_deref())).await };
        }
    }
}
