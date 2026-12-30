use std::time::Duration;

use bytes::Bytes;
use elaina_plugin::outcome;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Body as _, Incoming};
use hyper::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE};
use hyper::{Method, Response, StatusCode};
use serde::Deserialize;
use tokio::time::timeout;

use super::references::{Resource, valid_id};
use super::{Ready, Start, media, prepare, upstream_error};
use crate::forward::outgoing::HOP_BY_HOP;
use crate::forward::proxy::{Call, Engine, reject};
use crate::forward::relay::{Answer, Log, Pipe, Relay, Source};
use crate::forward::scan::member;
use crate::forward::tap::Frames;
use crate::forward::upload::SendBody;
use crate::forward::upstream::explain;
use crate::said::Said;
use crate::server::{Body, error_reply};
use crate::types::{Protocol, Transport};
use crate::{Snapshot, sha256};

const JSON_LIMIT: usize = 32 * 1024 * 1024;
const JSON_WAIT: Duration = Duration::from_secs(120);
const PREAMBLE_LIMIT: usize = 1024 * 1024;

pub(crate) struct Target<'a> {
    pub(crate) path: &'a str,
    base: &'static str,
    version: Option<&'static str>,
    resource: Resource,
}

#[derive(Clone, Copy)]
enum Action<'a> {
    Create,
    Get(&'a str),
    Cancel(&'a str),
    Delete(&'a str),
    Download(&'a str),
}

impl<'a> Target<'a> {
    pub(crate) fn parse(path: &'a str) -> Option<Self> {
        let (version, rest) = if let Some(rest) = path.strip_prefix("/v1beta").filter(|rest| rest.starts_with('/')) {
            (Some("v1beta"), rest)
        } else if let Some(rest) = path.strip_prefix("/v1").filter(|rest| rest.starts_with('/')) {
            (Some("v1"), rest)
        } else {
            (None, path)
        };
        let (base, resource) = [
            ("/interactions", Resource::Interaction),
            ("/videos/generations", Resource::Video),
            ("/video/generations", Resource::Video),
            ("/videos", Resource::Video),
        ]
            .into_iter()
            .find_map(|(base, resource)| rest.strip_prefix(base)
                .filter(|tail| tail.is_empty() || tail.starts_with('/'))
                .map(|_| (base, resource)))?;
        if resource == Resource::Video && version == Some("v1beta") {
            return None;
        }
        Some(Self { path: rest, base, version, resource })
    }

    pub(crate) fn protocol(&self) -> Protocol {
        match self.resource {
            Resource::Interaction => Protocol::Gemini,
            Resource::Video => Protocol::Chat,
        }
    }

    fn action(&self, method: &Method) -> Result<Action<'a>, StatusCode> {
        let path: &'a str = self.path;
        let tail = &path[self.base.len()..];
        if tail.is_empty() {
            return (*method == Method::POST).then_some(Action::Create).ok_or(StatusCode::METHOD_NOT_ALLOWED);
        }
        let tail = tail.strip_prefix('/').expect("recognized resource path");
        let (id, subpath) = tail.split_once('/').map_or((tail, None), |(id, rest)| (id, Some(rest)));
        if !valid_id(id) {
            return Err(StatusCode::NOT_FOUND);
        }
        match (self.resource, subpath) {
            (_, None) if *method == Method::GET => Ok(Action::Get(id)),
            (_, None) if *method == Method::DELETE => Ok(Action::Delete(id)),
            (Resource::Interaction, Some("cancel")) if *method == Method::POST => Ok(Action::Cancel(id)),
            (Resource::Video, Some("content")) if *method == Method::GET => Ok(Action::Download(id)),
            (_, None) | (Resource::Interaction, Some("cancel")) | (Resource::Video, Some("content")) => Err(StatusCode::METHOD_NOT_ALLOWED),
            _ => Err(StatusCode::NOT_FOUND),
        }
    }
}

#[derive(Default, Deserialize)]
struct Create {
    model: Option<String>,
    agent: Option<String>,
    previous_interaction_id: Option<String>,
    store: Option<bool>,
    stream: Option<bool>,
    input_reference: Option<MediaReference>,
}

#[derive(Deserialize)]
struct MediaReference {
    file_id: Option<String>,
}

enum Payload {
    Json(Bytes),
    Multipart(SendBody),
}

impl Payload {
    fn size(&self) -> u64 {
        match self {
            Self::Json(bytes) => bytes.len() as u64,
            Self::Multipart(body) => body.size_hint().lower(),
        }
    }

    fn send(self, renamed: Option<(&str, &str)>) -> Result<SendBody, Said> {
        match (self, renamed) {
            (Self::Multipart(_), Some(_)) => Err(Said::new("error.video_model_alias")),
            (Self::Multipart(body), None) => Ok(body),
            (Self::Json(bytes), Some((field, model))) => sent_body(bytes, field, model)
                .ok_or_else(|| Said::new("error.session_model")),
            (Self::Json(bytes), None) => Ok(bytes.into()),
        }
    }
}

#[derive(Deserialize)]
struct Created {
    id: String,
    status: Option<String>,
}

#[derive(Deserialize)]
struct InteractionEvent {
    event_type: String,
    interaction: Option<Created>,
}

pub(crate) struct Events {
    frames: Frames,
    created: Option<String>,
    pub(crate) terminal: Option<bool>,
}

impl Events {
    fn new() -> Self {
        Self { frames: Frames::new(PREAMBLE_LIMIT), created: None, terminal: None }
    }

    pub(crate) fn feed(&mut self, chunk: &[u8], log: &mut Log) -> usize {
        let Self { frames, created, terminal } = self;
        let mut content = false;
        let whole = frames.feed(chunk, |event| {
            if !event.cut.is_empty() {
                return;
            }
            if event.name == b"step.delta" {
                content = true;
                return;
            }
            if !matches!(event.name, b"" | b"interaction.created" | b"interaction.completed" | b"error") {
                return;
            }
            let Ok(value) = serde_json::from_slice::<InteractionEvent>(event.data) else {
                return;
            };
            match value.event_type.as_str() {
                "interaction.created" if created.is_none() => *created = value.interaction.map(|value| value.id),
                "interaction.completed" if terminal.is_none() => {
                    *terminal = value.interaction.and_then(|value| value.status)
                        .map(|status| matches!(status.as_str(), "completed" | "requires_action"));
                }
                "error" if terminal.is_none() => *terminal = Some(false),
                "step.delta" => content = true,
                _ => {}
            }
        });
        if content {
            log.first_content();
        }
        whole
    }

    pub(crate) fn cut_event(message: &str) -> Bytes {
        let data = serde_json::json!({
            "event_type": "error",
            "error": {"code": "upstream_cut", "message": message}
        });
        format!("event: error\ndata: {data}\n\n").into()
    }
}

async fn json_bytes(body: Incoming, limit: usize) -> Result<Bytes, StatusCode> {
    let received = timeout(JSON_WAIT, Limited::new(body, limit).collect()).await;
    match received {
        Ok(Ok(bytes)) => Ok(bytes.to_bytes()),
        Ok(Err(error)) if error.is::<LengthLimitError>() => Err(StatusCode::PAYLOAD_TOO_LARGE),
        Ok(Err(_)) => Err(StatusCode::BAD_REQUEST),
        Err(_) => Err(StatusCode::REQUEST_TIMEOUT),
    }
}

fn sent_body(bytes: Bytes, field: &str, sent: &str) -> Option<SendBody> {
    let Some(raw) = member(&bytes, field) else {
        let mut value = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?;
        value.as_object_mut()?.insert(field.into(), sent.into());
        return serde_json::to_vec(&value).ok().map(|bytes| Bytes::from(bytes).into());
    };
    let start = raw.as_ptr() as usize - bytes.as_ptr() as usize;
    let end = start + raw.len();
    let size = bytes.len() as u64;
    let replacement = Bytes::from(serde_json::Value::from(sent).to_string());
    Some(SendBody::new(vec![bytes], size, Some((&(start..end), replacement))))
}

pub(crate) async fn forward(
    engine: &Engine,
    snapshot: &Snapshot,
    mut call: Call<'_>,
    target: Target<'_>,
    body: Incoming,
) -> Response<Body> {
    let protocol = call.protocol;
    let fail = |status, key| error_reply(protocol, status, &Said::new(key).text(&snapshot.config.language));
    let action = match target.action(&call.method) {
        Ok(action) => action,
        Err(StatusCode::NOT_FOUND) => return fail(StatusCode::NOT_FOUND, "error.path_unknown"),
        Err(status) => return fail(status, "error.session_method"),
    };
    if call.headers.get(CONTENT_ENCODING).is_some_and(|value| value != "identity") {
        return fail(StatusCode::UNSUPPORTED_MEDIA_TYPE, "error.body_compressed");
    }
    let creating = matches!(action, Action::Create);
    let video = target.resource == Resource::Video;
    if video && target.base != "/videos" {
        call.path = format!("/videos{}", &target.path[target.base.len()..]);
    }
    let kind = call.headers.get(CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or_default();
    let form = video && kind.split(';').next().is_some_and(|kind| kind.trim().eq_ignore_ascii_case("multipart/form-data"));
    let (create, payload) = if creating && form {
        let reading = media::read(engine.app.data_dir.clone(), &snapshot.config, body, kind);
        let mut stop = engine.stopped.clone();
        match tokio::select! {
            biased;
            _ = stop.changed() => return fail(StatusCode::SERVICE_UNAVAILABLE, "attempt.shutting_down"),
            upload = reading => upload,
        } {
            Ok((body, model)) => (Create { model, ..Create::default() }, Payload::Multipart(body)),
            Err((status, error)) => return error_reply(protocol, status, &error.text(&snapshot.config.language)),
        }
    } else if creating {
        let limit = [snapshot.config.max_body_mb, snapshot.config.max_total_body_mb].into_iter()
            .filter(|&size| size > 0).fold(JSON_LIMIT, |limit, mib| limit.min((mib as usize).saturating_mul(1 << 20)));
        let bytes = match json_bytes(body, limit).await {
            Ok(bytes) => bytes,
            Err(status) => return fail(status, "error.session_body"),
        };
        let Ok(create) = serde_json::from_slice::<Create>(&bytes) else {
            return fail(StatusCode::BAD_REQUEST, "error.session_body");
        };
        (create, Payload::Json(bytes))
    } else if matches!(action, Action::Cancel(_)) {
        let bytes = match json_bytes(body, 64 * 1024).await {
            Ok(bytes) => bytes,
            Err(status) => return fail(status, "error.session_body"),
        };
        (Create::default(), Payload::Json(bytes))
    } else {
        if !body.is_end_stream() {
            return fail(StatusCode::BAD_REQUEST, "error.session_body");
        }
        (Create::default(), Payload::Json(Bytes::new()))
    };
    if video {
        if create.input_reference.as_ref().is_some_and(|value| value.file_id.is_some()) {
            return fail(StatusCode::BAD_REQUEST, "error.video_file_reference");
        }
        if create.previous_interaction_id.is_some() || create.agent.is_some() || create.stream == Some(true) {
            return fail(StatusCode::BAD_REQUEST, "error.video_create");
        }
    }
    let client_scope = sha256(&call.client.key);
    let id = match action {
        Action::Create => create.previous_interaction_id.as_deref(),
        Action::Get(id) | Action::Cancel(id) | Action::Delete(id) | Action::Download(id) => Some(id),
    };
    let binding = match id {
        Some(id) if valid_id(id) => match engine.native_references.get(client_scope, target.resource, id) {
            Some(binding) => Some(binding),
            None => return fail(StatusCode::NOT_FOUND, "error.session_reference"),
        },
        Some(_) => return fail(StatusCode::NOT_FOUND, "error.session_reference"),
        None => None,
    };
    let previous = binding.as_ref().map(|binding| &binding.owner);
    let (model, field) = match (&create.model, &create.agent, previous) {
        (Some(model), None, _) if !model.is_empty() => (model.as_str(), "model"),
        (None, Some(agent), _) if !agent.is_empty() => (agent.as_str(), "agent"),
        (None, None, Some(previous)) if !creating => (&*previous.model, "model"),
        (None, None, None) if video => (media::DEFAULT_MODEL, "model"),
        _ => return fail(StatusCode::BAD_REQUEST, "error.session_model"),
    };
    let reservation = if creating && (video || create.store != Some(false)) {
        let Some(place) = engine.native_references.reserve(client_scope, target.resource) else {
            return fail(StatusCode::SERVICE_UNAVAILABLE, "error.session_capacity");
        };
        Some(place)
    } else {
        None
    };
    let start = Start {
        model,
        stream: create.stream.unwrap_or(false),
        body_bytes: payload.size(),
        binding: binding.as_deref(),
        version: if video { None } else { target.version },
    };
    let Ready { mut log, client, mut request, owner } = match prepare(engine, snapshot, call, start).await {
        Ok(ready) => ready,
        Err(response) => return response,
    };
    let sent = &log.this().model_sent;
    let renamed = (creating && sent != model).then_some((field, sent.as_str()));
    let send = match payload.send(renamed) {
        Ok(send) => send,
        Err(error) => return reject(log, StatusCode::BAD_REQUEST, error),
    };
    if binding.as_ref().is_some_and(|binding| binding.expires <= Instant::now()) {
        return reject(log, StatusCode::GONE, Said::new("error.session_reference"));
    }
    let length = send.size_hint().exact().expect("buffered request");
    if length > 0 {
        request.headers_mut().insert(CONTENT_LENGTH, length.into());
    }
    log.this().body_bytes = length;
    log.this().req_headers.clone_from(request.headers());
    *request.body_mut() = send;
    let mut stop = engine.stopped.clone();
    let first = log.first_timeout();
    let response = tokio::select! {
        biased;
        _ = stop.changed() => return reject(log, StatusCode::SERVICE_UNAVAILABLE, Said::new("attempt.shutting_down")),
        response = async {
            if first.is_zero() { Ok(client.request(request).await) } else { timeout(first, client.request(request)).await }
        } => response,
    };
    let response = match response {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => return reject(log, StatusCode::BAD_GATEWAY, Said::new("attempt.connect_failed").with("why", explain(&error))),
        Err(_) => return reject(log, StatusCode::GATEWAY_TIMEOUT, Said::new("attempt.no_reply").with("seconds", first.as_secs())),
    };
    log.this().status = response.status().as_u16();
    log.this().res_headers.clone_from(response.headers());
    if response.status().is_redirection() || response.status().is_informational() {
        return reject(log, StatusCode::BAD_GATEWAY, Said::new("attempt.redirect"));
    }
    if !response.status().is_success() {
        return upstream_error(log, response, engine).await;
    }
    if let Err(error) = log.upstream_headers(response.headers(), false) {
        return reject(log, StatusCode::INTERNAL_SERVER_ERROR, error);
    }
    if matches!(action, Action::Delete(_))
        && let Some(binding) = binding
    {
        engine.native_references.remove(&binding);
    }
    let (mut head, body) = response.into_parts();
    for name in HOP_BY_HOP {
        head.headers.remove(name);
    }
    head.headers.remove(hyper::header::LOCATION);
    let sse = head.headers.get(CONTENT_TYPE).is_some_and(|value| {
        value.as_bytes().split(|&byte| byte == b';').next().unwrap_or_default().trim_ascii()
            .eq_ignore_ascii_case(b"text/event-stream")
    });
    if sse && video {
        return reject(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response"));
    }
    if (sse || reservation.is_some()) && head.headers.get(CONTENT_ENCODING).is_some_and(|value| value != "identity") {
        return reject(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response_encoding"));
    }
    if !sse {
        if let Some(place) = reservation {
            let Ok(bytes) = json_bytes(body, JSON_LIMIT).await else {
                return reject(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response"));
            };
            let Ok(created) = serde_json::from_slice::<Created>(&bytes) else {
                return reject(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response"));
            };
            if !place.bind(&created.id, owner) {
                return reject(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response"));
            }
            head.headers.remove(CONTENT_LENGTH);
            return complete(log, head, bytes);
        }
        if body.is_end_stream() {
            return complete(log, head, Bytes::new());
        }
    }
    if sse {
        head.headers.remove(CONTENT_LENGTH);
        log.record().req.stream = true;
        log.this().transport = Transport::Sse;
    }
    let mut answer = Answer::new(head, Source::Http(body), Pipe::Direct);
    answer.sse = sse;
    answer.interactions = sse.then(|| Box::new(Events::new()));
    if let Some(place) = reservation {
        let preamble = async {
            let mut bytes = 0;
            while let Some(chunk) = answer.source.as_mut().expect("interaction source").frame().await {
                let frame = chunk.map_err(|error| {
                    Said::new("attempt.stream_broken").with("detail", log.masked(error.to_string()))
                })?;
                let Ok(data) = frame.into_data() else { continue };
                bytes += data.len();
                if bytes > PREAMBLE_LIMIT {
                    return Err(Said::new("error.session_response_limit"));
                }
                answer.feed(data, &mut log)?;
                let events = answer.interactions.as_mut().expect("streaming interaction");
                if let Some(id) = events.created.take() {
                    return Ok(Some(id));
                }
                if events.terminal == Some(false) {
                    return Ok(None);
                }
            }
            Err(Said::new("error.session_response"))
        };
        let created = tokio::select! {
            biased;
            _ = stop.changed() => return reject(log, StatusCode::SERVICE_UNAVAILABLE, Said::new("attempt.shutting_down")),
            created = timeout(JSON_WAIT, preamble) => created,
        };
        let id = match created {
            Ok(Ok(id)) => id,
            Ok(Err(error)) => return reject(log, StatusCode::BAD_GATEWAY, error),
            Err(_) => return reject(log, StatusCode::GATEWAY_TIMEOUT, Said::new("attempt.no_reply").with("seconds", JSON_WAIT.as_secs())),
        };
        if id.is_some_and(|id| !place.bind(&id, owner)) {
            return reject(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response"));
        }
    }
    log.record().status = answer.head.status.as_u16();
    log.record().res_headers.clone_from(&answer.head.headers);
    if !sse {
        log.succeed(&answer.head.headers);
    }
    let status = answer.head.status;
    let headers = std::mem::take(&mut answer.head.headers);
    let mut relay = Relay::new(log, answer);
    relay.stop_on(engine.stopped.clone());
    let mut response = Response::new(Body::Proxied(Box::new(relay)));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

fn complete(mut log: Log, head: hyper::http::response::Parts, bytes: Bytes) -> Response<Body> {
    log.record().status = head.status.as_u16();
    log.record().res_headers.clone_from(&head.headers);
    log.record().outcome = outcome::OK;
    log.succeed(&head.headers);
    log.end(outcome::OK, 0);
    Response::from_parts(head, Body::Full(Full::new(bytes)))
}
