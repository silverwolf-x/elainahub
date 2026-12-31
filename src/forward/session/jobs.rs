use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use elaina_plugin::{operation, outcome};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Body as HttpBody, Incoming};
use hyper::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE};
use hyper::{Method, Request, Response, StatusCode, Uri};
use serde::Deserialize;
use tokio::sync::watch;
use tokio::time::{Instant, timeout};

use super::{Ready, Start, prepare, read_failure, send, upstream_error};
use crate::forward::encoding::encoded;
use crate::forward::multipart::Multipart;
use crate::forward::outgoing::HOP_BY_HOP;
use crate::forward::privacy;
use crate::forward::proxy::{Call, Engine, reject};
use crate::forward::references::{BindError, Kind, Reference, valid_session_id};
use crate::forward::relay::{Answer, Log, Pipe, Relay};
use crate::forward::scan::{Scan, member};
use crate::forward::tap::{Frames, Output, interaction};
use crate::forward::upload::{SendBody, Upload};
use crate::forward::upstream::HttpClient;
use crate::routing::rules::Lost;
use crate::said::Said;
use crate::server::{Body, error_reply};
use crate::store::interaction::Backfill;
use crate::store::parse::{Interaction, InteractionEvent, InteractionUsage};
use crate::types::{HeaderSend, Protocol, Transport, Try};
use crate::{Snapshot, now_ms, sha256};

const JSON_LIMIT: usize = 32 * 1024 * 1024;
const JSON_WAIT: Duration = Duration::from_secs(120);
const PREAMBLE_LIMIT: usize = 1024 * 1024;
const DEFAULT_VIDEO_MODEL: &str = "sora-2";
pub(crate) const ROLLBACK_WHY: &str = "attempt.session_rollback";

pub(crate) struct Target<'a> {
    pub(crate) path: &'a str,
    base: &'static str,
    version: Option<&'static str>,
    resource: Kind,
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
            ("/interactions", Kind::Interaction),
            ("/videos/generations", Kind::Video),
            ("/video/generations", Kind::Video),
            ("/videos", Kind::Video),
        ]
            .into_iter()
            .find_map(|(base, resource)| rest.strip_prefix(base)
                .filter(|tail| tail.is_empty() || tail.starts_with('/'))
                .map(|_| (base, resource)))?;
        if resource == Kind::Video && version == Some("v1beta") {
            return None;
        }
        Some(Self { path: rest, base, version, resource })
    }

    pub(crate) fn protocol(&self) -> Protocol {
        if self.resource == Kind::Interaction { Protocol::Gemini } else { Protocol::Chat }
    }

    fn action(&self, method: &Method) -> Result<Action<'a>, StatusCode> {
        let path: &'a str = self.path;
        let tail = &path[self.base.len()..];
        if tail.is_empty() {
            return (*method == Method::POST).then_some(Action::Create).ok_or(StatusCode::METHOD_NOT_ALLOWED);
        }
        let tail = tail.strip_prefix('/').expect("recognized resource path");
        let (id, subpath) = tail.split_once('/').map_or((tail, None), |(id, rest)| (id, Some(rest)));
        if !valid_session_id(id) {
            return Err(StatusCode::NOT_FOUND);
        }
        match (self.resource, subpath) {
            (_, None) if *method == Method::GET => Ok(Action::Get(id)),
            (_, None) if *method == Method::DELETE => Ok(Action::Delete(id)),
            (Kind::Interaction, Some("cancel")) if *method == Method::POST => Ok(Action::Cancel(id)),
            (Kind::Video, Some("content")) if *method == Method::GET => Ok(Action::Download(id)),
            (_, None) | (Kind::Interaction, Some("cancel")) | (Kind::Video, Some("content")) => Err(StatusCode::METHOD_NOT_ALLOWED),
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

    fn send(self, renamed: Option<(&str, &str)>, log: &mut Log) -> Result<SendBody, Said> {
        match (self, renamed) {
            (Self::Multipart(_), Some(_)) => Err(Said::new("error.video_model_alias")),
            (Self::Multipart(body), None) => Ok(body),
            (Self::Json(mut bytes), rename) => {
                if privacy::may_have_client_metadata(&bytes)
                    && let Some((edited, loss)) = privacy::project_body(&bytes)?
                {
                    bytes = edited;
                    log.this().losses.push(loss.into());
                }
                match rename {
                    Some((field, model)) => sent_body(bytes, field, model),
                    None => Ok(bytes.into()),
                }
            }
        }
    }
}

pub(in crate::forward) enum Terminal {
    Complete,
    Failed(Bytes),
    Canceled,
    Incomplete,
}

/// 查询的旁路用量绝不写入查询尝试本身。
struct Query {
    id: Arc<str>,
    target: u64,
    store: crate::store::Store,
    plugins: Arc<crate::plugins::Plugins>,
    usage: InteractionUsage,
    identified: bool,
}

pub(crate) struct Events {
    query: Option<Query>,
    frames: Frames,
    created: Option<String>,
    pub(in crate::forward) terminal: Option<Terminal>,
}

impl Events {
    fn new(query: Option<Query>) -> Self {
        Self { query, frames: Frames::new(PREAMBLE_LIMIT), created: None, terminal: None }
    }

    pub(in crate::forward) fn unclosed(&self) -> bool {
        self.frames.unclosed()
    }

    pub(in crate::forward) fn feed(&mut self, chunk: &[u8], log: &mut Log) -> Result<usize, Said> {
        let Self { query, frames, created, terminal } = self;
        if terminal.is_some() {
            return Ok(0);
        }
        let (mut content, mut output) = (false, Output::default());
        let mut invalid = None;
        let attempt = log.this();
        let whole = frames.feed(chunk, |event| {
            if !event.cut.is_empty() || event.data.len() > PREAMBLE_LIMIT {
                attempt.partial = true;
                invalid = Some(Said::new("error.session_response_limit"));
                return false;
            }
            if event.name == b"step.start" {
                output.merge(interaction(event.data));
                return true;
            }
            let checkpoint = matches!(event.name, b"interaction.status_update" | b"step.stop");
            if !checkpoint && !matches!(event.name,
                b"" | b"interaction.created" | b"interaction.completed" | b"interaction.cancelled" | b"error" | b"step.delta")
            {
                return true;
            }
            if event.name.is_empty() && event.data.trim_ascii().is_empty() {
                return true;
            }
            let value = match serde_json::from_slice::<InteractionEvent>(event.data) {
                Ok(value) => value,
                Err(error) => {
                    log::warn!("交互流事件无法解析，位置 {}:{}", error.line(), error.column());
                    if checkpoint {
                        return true;
                    }
                    invalid = Some(Said::new("attempt.invalid_terminal"));
                    return false;
                }
            };
            let kind = value.event_type.as_deref().map_or(event.name, str::as_bytes);
            if !event.name.is_empty() && event.name != kind {
                if checkpoint {
                    log::warn!("交互流累计用量事件的类型与 SSE 事件名不一致");
                    return true;
                }
                invalid = Some(Said::new("attempt.invalid_terminal"));
                return false;
            }
            if let Some(query) = query {
                for id in [value.interaction_id.as_deref(), value.interaction.as_ref().and_then(|v| v.id.as_deref())]
                    .into_iter().flatten()
                {
                    if id != query.id.as_ref() {
                        invalid = Some(Said::new("error.session_response"));
                        return false;
                    }
                    query.identified = true;
                }
            }
            let report = query.as_mut().map(|q| &mut q.usage).or_else(|| attempt.interaction.as_deref_mut());
            match kind {
                b"interaction.created" if created.is_none() => {
                    if let Some(mut interaction) = value.interaction {
                        *created = interaction.id.take();
                        if let Some(report) = report {
                            interaction.observe(report, None);
                        }
                    }
                    if created.is_none() {
                        invalid = Some(Said::new("error.session_response"));
                    }
                }
                b"interaction.completed" => {
                    let finish = match value.interaction.as_ref().filter(|v| v.status.is_some()) {
                        None => Some("completed"),
                        Some(interaction) => interaction.finish(),
                    };
                    *terminal = match finish {
                        Some("failed") => Some(Terminal::Failed(Bytes::copy_from_slice(event.data))),
                        Some("cancelled") => Some(Terminal::Canceled),
                        Some("incomplete") => Some(Terminal::Incomplete),
                        Some(_) => Some(Terminal::Complete),
                        None => {
                            invalid = Some(Said::new("attempt.invalid_terminal"));
                            None
                        }
                    };
                    if let Some(report) = report {
                        let mut value = value;
                        let interaction = value.interaction.take();
                        value.observe(report, false, finish);
                        if let Some(interaction) = interaction {
                            interaction.observe(report, finish);
                        }
                    }
                }
                b"interaction.cancelled" => {
                    *terminal = Some(Terminal::Canceled);
                    if let Some(report) = report {
                        let mut value = value;
                        let interaction = value.interaction.take();
                        value.observe(report, false, Some("cancelled"));
                        if let Some(interaction) = interaction {
                            interaction.observe(report, Some("cancelled"));
                        }
                    }
                }
                b"interaction.status_update" | b"step.stop" | b"step.delta" => {
                    let delta = kind == b"step.delta";
                    content |= delta;
                    if delta {
                        output.merge(interaction(event.data));
                    }
                    if let Some(report) = report {
                        value.observe(report, delta, None);
                    }
                }
                b"error" => *terminal = Some(Terminal::Failed(Bytes::copy_from_slice(event.data))),
                b"step.start" => output.merge(interaction(event.data)),
                _ => {}
            }
            terminal.is_none() && invalid.is_none()
        });
        log.stepped(content, output);
        if invalid.is_none() && terminal.is_some() && let Some(query) = query.take() && query.identified {
            backfill(query);
        }
        invalid.map_or(Ok(whole), Err)
    }

    pub(crate) fn cut_event(message: &str) -> Bytes {
        let data = serde_json::json!({
            "event_type": "error",
            "error": {"code": "upstream_cut", "message": message}
        });
        format!("event: error\ndata: {data}\n\n").into()
    }
}

async fn json_bytes<B>(body: B, limit: usize) -> Result<Bytes, (StatusCode, Said)>
where
    B: HttpBody<Data = Bytes, Error: Into<Box<dyn std::error::Error + Send + Sync>>>,
{
    match timeout(JSON_WAIT, Limited::new(body, limit).collect()).await {
        Ok(Ok(bytes)) => Ok(bytes.to_bytes()),
        Ok(Err(error)) if error.is::<LengthLimitError>() => Err((StatusCode::PAYLOAD_TOO_LARGE,
            Said::new("attempt.body_too_large").with("mib", limit >> 20))),
        Ok(Err(error)) => {
            log::warn!("读取任务正文失败：{error}");
            Err((StatusCode::BAD_REQUEST, Said::new("attempt.body_cut")))
        }
        Err(_) => Err((StatusCode::REQUEST_TIMEOUT, Said::new("attempt.body_cut"))),
    }
}

fn sent_body(bytes: Bytes, field: &str, sent: &str) -> Result<SendBody, Said> {
    let Some(raw) = member(&bytes, field) else {
        let mut value = serde_json::from_slice::<serde_json::Value>(&bytes).map_err(json_error)?;
        let object = value.as_object_mut().ok_or_else(|| Said::new("error.session_body"))?;
        object.insert(field.into(), sent.into());
        return serde_json::to_vec(&value).map(|bytes| Bytes::from(bytes).into()).map_err(json_error);
    };
    let start = raw.as_ptr() as usize - bytes.as_ptr() as usize;
    let end = start + raw.len();
    let size = bytes.len() as u64;
    let replacement = Bytes::from(serde_json::Value::from(sent).to_string());
    Ok(SendBody::new(vec![bytes], size, Some((&(start..end), replacement))))
}

fn json_error(error: serde_json::Error) -> Said {
    log::warn!("任务 JSON 无法处理，位置 {}:{}", error.line(), error.column());
    Said::new("error.session_body")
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
    let request_id = call.id;
    let unread = |status, reason: Said| {
        let message = reason.text(&snapshot.config.language);
        log::warn!("任务请求 {request_id}：{message}");
        error_reply(protocol, status, &message)
    };
    let action = match target.action(&call.method) {
        Ok(action) => action,
        Err(StatusCode::NOT_FOUND) => return fail(StatusCode::NOT_FOUND, "error.path_unknown"),
        Err(status) => return fail(status, "error.session_method"),
    };
    if call.headers.get(CONTENT_ENCODING).is_some_and(|value| value != "identity") {
        return fail(StatusCode::UNSUPPORTED_MEDIA_TYPE, "error.body_compressed");
    }
    let creating = matches!(action, Action::Create);
    let video = target.resource == Kind::Video;
    // 客户端来查后台的交互任务。查到结束时，它的用量要补回创建它的那条请求。
    let querying = matches!(action, Action::Get(_)) && target.resource == Kind::Interaction;
    if video && target.base != "/videos" {
        call.path = format!("/videos{}", &target.path[target.base.len()..]);
    }
    let multipart = if video && creating {
        let content_type = match call.headers.get(CONTENT_TYPE).map(|value| value.to_str()).transpose() {
            Ok(value) => value.unwrap_or_default(),
            Err(_) => return unread(StatusCode::BAD_REQUEST, Said::new("error.session_body")),
        };
        match Multipart::from_content_type(content_type) {
            Ok(multipart) => multipart.map(Multipart::video),
            Err(key) => return unread(StatusCode::BAD_REQUEST, Said::new(key)),
        }
    } else {
        None
    };
    let form = multipart.is_some();
    let (create, payload, upload) = if let Some(multipart) = multipart {
        let mut left = (snapshot.config.wait_timeout != 0).then(|| Duration::from_secs(snapshot.config.wait_timeout.into()));
        let reading = Upload::read(body, Scan::new(false), Some(multipart), &snapshot.config, &mut left);
        let mut stop = engine.stopped.clone();
        let (upload, received) = tokio::select! {
            biased;
            _ = stop.changed() => return fail(StatusCode::SERVICE_UNAVAILABLE, "attempt.shutting_down"),
            upload = reading => upload,
        };
        if let Err(error) = received {
            return unread(error.status, error.reason);
        }
        let form = upload.form.as_ref().expect("multipart upload was parsed");
        let create = Create { model: form.model.as_ref().map(|(name, _)| name.clone()), stream: Some(form.stream), ..Create::default() };
        let body = upload.body(None);
        (create, Payload::Multipart(body), Some(upload))
    } else if creating {
        let limit = [snapshot.config.max_body_mb, snapshot.config.max_total_body_mb].into_iter()
            .filter(|&size| size > 0).fold(JSON_LIMIT, |limit, mib| limit.min((mib as usize).saturating_mul(1 << 20)));
        let bytes = match json_bytes(body, limit).await {
            Ok(bytes) => bytes,
            Err((status, why)) => return unread(status, why),
        };
        let create = match serde_json::from_slice::<Create>(&bytes) {
            Ok(create) => create,
            Err(error) => return unread(StatusCode::BAD_REQUEST, json_error(error)),
        };
        (create, Payload::Json(bytes), None)
    } else if matches!(action, Action::Cancel(_)) {
        let bytes = match json_bytes(body, 64 * 1024).await {
            Ok(bytes) => bytes,
            Err((status, why)) => return unread(status, why),
        };
        (Create::default(), Payload::Json(bytes), None)
    } else {
        if !body.is_end_stream() {
            return fail(StatusCode::BAD_REQUEST, "error.session_body");
        }
        (Create::default(), Payload::Json(Bytes::new()), None)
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
    let reference: Option<Reference> = match id {
        Some(id) if valid_session_id(id) => Some((target.resource, id.into())),
        Some(_) => return fail(StatusCode::NOT_FOUND, "error.session_reference"),
        None => None,
    };
    let bound = match engine.references.resolve(client_scope, reference.as_slice()) {
        Ok(bound) => bound,
        Err(_) => return unread(StatusCode::BAD_REQUEST, Said::new("attempt.reference_conflict")),
    };
    let previous = bound.as_ref().and_then(|bound| bound.owner.session.as_deref());
    let (model, field) = match (&create.model, &create.agent) {
        (Some(model), None) if !model.is_empty() => (Some(model.as_str()), "model"),
        (None, Some(agent)) if !agent.is_empty() => (Some(agent.as_str()), "agent"),
        (None, None) if !creating => (previous.map(|previous| &*previous.model), "model"),
        (None, None) if video => (Some(DEFAULT_VIDEO_MODEL), "model"),
        _ => return fail(StatusCode::BAD_REQUEST, "error.session_model"),
    };
    let reservation = if creating && (video || create.store != Some(false)) {
        let Some(place) = engine.references.reserve(client_scope, target.resource) else {
            return fail(StatusCode::SERVICE_UNAVAILABLE, "error.session_capacity");
        };
        Some(place)
    } else {
        None
    };
    let start = Start {
        operation: if creating { operation::GENERATE } else { operation::TASK_QUERY },
        model,
        stream: create.stream.unwrap_or(false),
        body_bytes: payload.size(),
        bound: bound.as_ref(),
        reference: reference.as_ref().map(|_| {
            if creating { "previous_interaction_id" } else if video { "video_id" } else { "interaction_id" }
        }),
        version: if video { None } else { target.version },
        query_model: None,
    };
    let Ready { mut log, client, mut request, mut owner } = match prepare(engine, snapshot, call, start).await {
        Ok(ready) => ready,
        Err(response) => return response,
    };
    // 登记的引用记下是哪条请求建的，客户端后来查到后台任务结束时把账补回给它。
    owner.request_id = request_id;
    let sent = log.this().model_sent.clone();
    let renamed = (creating && (model != Some(sent.as_str())
        || video && !form && create.model.is_none())).then_some((field, sent.as_str()));
    let body = match payload.send(renamed, &mut log) {
        Ok(send) => send,
        Err(error) => return reject(log, StatusCode::BAD_REQUEST, error),
    };
    if let Some(bound) = &bound && log.account().is_none_or(|account| !bound.accepts(&account)) {
        return reject(log, StatusCode::GONE, Said::new("error.session_reference"));
    }
    let length = body.size_hint().exact().expect("buffered request");
    if length > 0 {
        request.headers_mut().insert(CONTENT_LENGTH, length.into());
    }
    log.this().body_bytes = length;
    *request.body_mut() = body;
    let cancel_uri = (reservation.is_some() && !video).then(|| request.uri().clone());
    let mut stop = engine.stopped.clone();
    let first = log.first_timeout();
    let response = match send(&mut log, &client, request, &mut stop, first, false).await {
        Ok(response) => response,
        Err((status, why)) => return reject(log, status, why),
    };
    drop(upload);
    if response.status().is_redirection() || response.status().is_informational() {
        return reject(log, StatusCode::BAD_GATEWAY, Said::new("attempt.redirect"));
    }
    if !response.status().is_success() {
        return upstream_error(log, response).await;
    }
    if let Err(error) = log.upstream_headers(response.headers(), false) {
        return reject(log, StatusCode::INTERNAL_SERVER_ERROR, error);
    }
    if matches!(action, Action::Delete(_))
        && let (Some(reference), Some(bound)) = (&reference, &bound)
    {
        engine.references.remove_session(client_scope, reference, bound);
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
        return bad_reply(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response"));
    }
    let empty = body.is_end_stream();
    let body = log.decode(&mut head, body);
    if (sse || reservation.is_some()) && encoded(&head.headers) {
        return bad_reply(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response_encoding"));
    }
    if creating && !video {
        log.this().interaction = Some(Box::default());
    }
    let query = match (&reference, &bound) {
        (Some((_, id)), Some(bound)) if querying && bound.owner.request_id != 0 => Some(Query {
            id: id.clone(), target: bound.owner.request_id,
            store: engine.app.store.clone(), plugins: snapshot.plugins.clone(),
            usage: InteractionUsage::default(), identified: false,
        }),
        _ => None,
    };
    if !sse {
        if let Some(place) = reservation {
            let bytes = match json_bytes(body, JSON_LIMIT).await {
                Ok(bytes) => bytes,
                Err((status, why)) => return bad_reply(log, if status == StatusCode::REQUEST_TIMEOUT {
                    StatusCode::GATEWAY_TIMEOUT
                } else { StatusCode::BAD_GATEWAY }, why),
            };
            let mut created = match serde_json::from_slice::<Interaction>(&bytes) {
                Ok(created) => created,
                Err(error) => {
                    json_error(error);
                    return bad_reply(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response"));
                }
            };
            let id = created.id.take();
            if let Some(report) = &mut log.this().interaction {
                let finish = created.finish();
                created.observe(report, finish);
            }
            let Some(id) = id else {
                return bad_reply(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response"));
            };
            if let Err(error) = place.bind(&(target.resource, id.as_str().into()), owner) {
                return bind_failed(log, &id, error, &client, cancel_uri, &mut stop).await;
            }
            head.headers.remove(CONTENT_LENGTH);
            return complete(log, head, bytes);
        }
        if querying && !empty {
            let bytes = match json_bytes(body, JSON_LIMIT).await {
                Ok(bytes) => bytes,
                Err((status, why)) => return bad_reply(log, if status == StatusCode::REQUEST_TIMEOUT {
                    StatusCode::GATEWAY_TIMEOUT
                } else { StatusCode::BAD_GATEWAY }, why),
            };
            if let Some(mut query) = query {
                let Ok(interaction) = serde_json::from_slice::<Interaction>(&bytes) else {
                    return bad_reply(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response"));
                };
                if interaction.id.as_deref() != Some(query.id.as_ref()) {
                    return bad_reply(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response"));
                }
                let finish = interaction.finish();
                interaction.observe(&mut query.usage, finish);
                backfill(query);
            }
            head.headers.remove(CONTENT_LENGTH);
            return complete(log, head, bytes);
        }
        if empty {
            return complete(log, head, Bytes::new());
        }
    }
    if sse {
        head.headers.remove(CONTENT_LENGTH);
        log.record().req.stream = true;
        log.this().transport = Transport::Sse;
    }
    let mut answer = Answer::new(head, body, Pipe::Direct);
    answer.sse = sse;
    answer.interactions = sse.then(|| Box::new(Events::new(query)));
    answer.interaction_body = (creating && !video && !sse).then(Default::default);
    if let Some(place) = reservation {
        let preamble = async {
            let mut bytes = 0;
            while let Some(chunk) = answer.source.as_mut().expect("interaction source").frame().await {
                let frame = chunk.map_err(|error| {
                    Said::new("attempt.stream_broken").with("detail", log.masked(error.to_string()))
                })?;
                let Ok(data) = frame.into_data() else { continue };
                if !data.is_empty() {
                    log.first_byte(Instant::now());
                }
                bytes += data.len();
                let result = answer.feed(data, &mut log);
                let events = answer.interactions.as_ref().expect("streaming interaction");
                if bytes > PREAMBLE_LIMIT {
                    return Err(Said::new("error.session_response_limit"));
                }
                if result.is_err() || events.created.is_some() || matches!(events.terminal, Some(Terminal::Failed(_))) {
                    return result;
                }
                if events.terminal.is_some() {
                    return Err(Said::new("error.session_response"));
                }
            }
            log.upstream_end();
            answer.last_event(&mut log)?;
            let events = answer.interactions.as_ref().expect("streaming interaction");
            if events.created.is_some() || matches!(events.terminal, Some(Terminal::Failed(_))) {
                Ok(())
            } else {
                Err(Said::new("error.session_response"))
            }
        };
        let created = tokio::select! {
            biased;
            _ = stop.changed() => return reject(log, StatusCode::SERVICE_UNAVAILABLE, Said::new("attempt.shutting_down")),
            created = timeout(JSON_WAIT, preamble) => created,
        };
        let result = match created {
            Ok(result) => result,
            Err(_) => return bad_reply(log, StatusCode::GATEWAY_TIMEOUT,
                Said::new("attempt.no_reply").with("seconds", JSON_WAIT.as_secs())),
        };
        let id = answer.interactions.as_mut().expect("streaming interaction").created.take();
        if let Some(id) = id {
            if let Err(error) = place.bind(&(target.resource, id.as_str().into()), owner) {
                return bind_failed(log, &id, error, &client, cancel_uri, &mut stop).await;
            }
            if let Err(why) = result {
                let id = log.masked(id);
                return bad_reply(log, StatusCode::BAD_GATEWAY,
                    Said::new("error.session_created_stream").with("id", id).with("why", why));
            }
        } else if let Err(why) = result {
            return bad_reply(log, StatusCode::BAD_GATEWAY, why);
        }
    }
    log.record().status = answer.head.status.as_u16();
    log.record().res_headers.clone_from(&answer.head.headers);
    if !sse {
        log.succeed(&answer.head.headers);
    }
    let status = answer.head.status;
    let headers = std::mem::take(&mut answer.head.headers);
    let keepalive = Duration::from_secs(snapshot.config.stream_keepalive.into());
    let mut relay = Relay::new(log, answer, keepalive);
    relay.stop_on(engine.stopped.clone());
    let mut response = Response::new(Body::Proxied(Box::new(relay)));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

fn bad_reply(mut log: Log, status: StatusCode, reason: Said) -> Response<Body> {
    let rule = log.classify(0, &Default::default(), &[], Some(Lost::Undecodable)).rule;
    log.end(outcome::ERROR, rule);
    let message = log.masked(reason.text(&log.language()));
    log::warn!("任务请求 {}：{message}", log.record().req.id);
    reject(log, status, reason)
}

async fn bind_failed(
    mut log: Log, id: &str, error: BindError, client: &HttpClient, uri: Option<Uri>, stop: &mut watch::Receiver<bool>,
) -> Response<Body> {
    let (reason, can_cancel) = match error {
        BindError::Invalid => (Said::new("error.session_response"), false),
        BindError::Conflict { can_cancel } => (Said::new("attempt.reference_conflict"), can_cancel),
    };
    let shown = log.masked(id.to_owned());
    let shown: String = shown.chars().flat_map(char::escape_debug).collect();
    let request_id = log.record().req.id;
    log::warn!("任务请求 {request_id} 的上游编号 {shown} 登记失败：{}", reason.text(&log.language()));
    let cleanup = match uri {
        Some(uri) if can_cancel => match cancel(&mut log, client, uri, id, stop).await {
            Ok(()) => Said::new("error.session_canceled"),
            Err(why) => {
                let detail = log.masked(why.text(&log.language()));
                log::warn!("任务请求 {request_id} 的上游编号 {shown} 取消失败：{detail}");
                Said::new("error.session_cancel_failed").with("why", detail)
            }
        },
        _ => Said::new("error.session_cancel_unavailable"),
    };
    bad_reply(log, StatusCode::BAD_GATEWAY,
        Said::new("error.session_bind").with("id", shown).with("why", reason).with("cleanup", cleanup))
}

async fn cancel(
    log: &mut Log, client: &HttpClient, uri: Uri, id: &str, stop: &mut watch::Receiver<bool>,
) -> Result<(), Said> {
    let path = format!("{}/{id}/cancel", uri.path());
    let mut parts = uri.into_parts();
    parts.path_and_query = Some(path.parse().map_err(|_| Said::new("error.session_response"))?);
    let mut request = Request::new(Bytes::new().into());
    *request.method_mut() = Method::POST;
    *request.uri_mut() = Uri::from_parts(parts).map_err(|_| Said::new("error.session_response"))?;
    let previous = log.this().clone();
    let mut headers = previous.req_headers.clone();
    for name in [CONTENT_LENGTH, CONTENT_TYPE] {
        headers.remove(name);
    }
    *request.headers_mut() = headers;
    let rule = log.classify(0, &Default::default(), &[], Some(Lost::Undecodable)).rule;
    let pick = log.end(outcome::ERROR, rule).expect("a created task has an upstream attempt");
    log.begin(pick, Try {
        seq: previous.seq + 1,
        status: 0,
        started_ms: now_ms(),
        duration_ms: 0,
        rule: 0,
        error: None,
        ttft_ms: None,
        timing: Default::default(),
        body_bytes: 0,
        head_send: HeaderSend::NotSent,
        res_headers: Default::default(),
        interaction: None,
        why: ROLLBACK_WHY,
        ..previous
    });
    let response = send(log, client, request, stop, Duration::from_secs(15), false)
        .await.map_err(|(_, why)| why)?;
    let status = response.status();
    if !status.is_success() {
        let (_, reason, rule) = read_failure(log, response).await;
        log.end(outcome::ERROR, rule);
        return Err(reason.unwrap_or_else(|| Said::new("attempt.status").with("status", status.as_u16())));
    }
    let result = log.upstream_headers(response.headers(), false);
    log.end(if result.is_ok() { outcome::OK } else { outcome::ERROR }, 0);
    result
}

fn complete(mut log: Log, head: hyper::http::response::Parts, bytes: Bytes) -> Response<Body> {
    log.record().status = head.status.as_u16();
    log.record().res_headers.clone_from(&head.headers);
    log.record().outcome = outcome::OK;
    log.succeed(&head.headers);
    log.end(outcome::OK, 0);
    Response::from_parts(head, Body::Full(Full::new(bytes)))
}

/// 客户端查到后台的交互任务结束时，把用量和费用补回创建它的那条请求。
fn backfill(query: Query) {
    let Query { target, usage, store, plugins, .. } = query;
    let Some((usage, tier)) = usage.finished() else { return };
    tokio::spawn(async move {
        // 创建那条请求可能还在写进库，过一会儿再补。
        for wait in [0_u64, 200, 500, 1000, 2000, 4000, 8000] {
            if wait != 0 {
                tokio::time::sleep(Duration::from_millis(wait)).await;
            }
            match store.backfill(plugins.clone(), target, usage, tier.clone()) {
                Ok(Backfill::Missing) => {}
                Ok(_) => return,
                Err(why) => {
                    let text = why.say().text(crate::said::DEFAULT);
                    log::warn!("后台任务 {target} 的用量补不上：{text}");
                    return;
                }
            }
        }
        log::warn!("后台任务 {target} 的用量补不上：创建它的请求还没写进库");
    });
}
