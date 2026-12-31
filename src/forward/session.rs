use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::digest::{Context as DigestContext, SHA256};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use elaina_plugin::{class, operation, outcome};
use hyper::body::{Body as _, Incoming};
use hyper::header::{CONNECTION, CONTENT_ENCODING, CONTENT_LENGTH, HeaderMap, HeaderValue, LOCATION, UPGRADE};
use hyper::upgrade::OnUpgrade;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::{client::legacy::connect::capture_connection, rt::TokioIo};
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use tokio::io::split;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, timeout};

use crate::forward::encoding::encoded;
use crate::forward::outgoing::{HOP_BY_HOP, outgoing_headers, upstream_uri, wire_headers};
use crate::forward::privacy;
use crate::forward::proxy::{Call, Engine, read_error, reject, reject_missing_model};
use crate::forward::references::{BindError, Bound, Kind, Owner, REALTIME_TTL, Session};
use crate::forward::relay::{Answer, Log, Pipe};
use crate::forward::upload::{SendBody, UploadReadError, wait};
use crate::forward::upstream::{HttpClient, explain, permanent_connect_error, unwritten};
use crate::forward::ws;
use crate::routing::route::{Queue, Tried};
use crate::routing::rules::Lost;
use crate::said::Said;
use crate::server::{Body, error_reply};
use crate::types::{HeaderSend, ReqFacts, RequestRecord, RequestState, Transport, Try};
use crate::{Snapshot, now_ms};

pub(crate) mod jobs;
pub(crate) fn is_native(path: &str) -> bool {
    matches!(path, "/realtime" | "/interactions" | "/videos")
        || path.starts_with("/interactions/") || path.starts_with("/videos/")
}

struct Ready {
    log: Log,
    client: HttpClient,
    request: Request<SendBody>,
    owner: Owner,
}

struct Start<'a> {
    operation: u8,
    model: Option<&'a str>,
    stream: bool,
    body_bytes: u64,
    bound: Option<&'a Bound>,
    reference: Option<&'static str>,
    version: Option<&'static str>,
    query_model: Option<Range<usize>>,
}

async fn prepare(
    engine: &Engine,
    snapshot: &Snapshot,
    call: Call<'_>,
    start: Start<'_>,
) -> Result<Ready, Response<Body>> {
    let Start { operation, model, stream, body_bytes, bound, reference, version, query_model } = start;
    let app = &engine.app;
    let plugins = &snapshot.plugins;
    let mut log = Log::new(
        app.clone(),
        RequestRecord::new(
            RequestState {
                id: call.id,
                client: call.client.id.clone(),
                protocol: call.protocol,
                operation,
                agent: call.agent,
                class: class::UNKNOWN,
                stream,
                path: call.path,
                model: model.unwrap_or_default().to_owned(),
                facts: ReqFacts::default(),
                complete: true,
                body_bytes,
                headers: call.headers,
                login: 0,
                models: Vec::new(),
            },
            now_ms(),
            plugins.clone(),
        ),
        call.start,
    );
    log.record().credentials = call.credentials;
    if !model.map_or_else(|| call.client.allows_all(), |model| call.client.allows(model)) {
        let reason = model.map_or_else(|| Said::new("error.model_unnamed"),
            |model| Said::new("error.model_denied").with("model", model));
        return Err(reject(log, StatusCode::FORBIDDEN, reason));
    }
    let route = match model {
        Some(model) => snapshot.routes.find(call.protocol, model),
        None => snapshot.routes.any(call.protocol),
    };
    let unknown = |field| Said::new("attempt.reference_account_unknown").with("field", field);
    let Some(route) = route else {
        return Err(match reference {
            Some(field) => reject(log, StatusCode::NOT_FOUND, unknown(field)),
            None => reject_missing_model(log, app, snapshot, false),
        });
    };
    log.named();
    let mut queue = Queue::default();
    let mut owner = bound.map(|bound| &bound.owner);
    let sole;
    if let Some(field) = reference.filter(|_| owner.is_none()) {
        let Some(one) = route.sole_reference_owner(&log.record().req) else {
            return Err(reject(log, StatusCode::BAD_REQUEST, unknown(field)));
        };
        sole = one;
        owner = Some(&sole);
    }
    let tries = Tried::default();
    let RequestRecord { req, skipped, .. } = log.record();
    let mut stopped = engine.stopped.clone();
    let mut left = (snapshot.config.wait_timeout != 0).then(|| Duration::from_secs(snapshot.config.wait_timeout.into()));
    if let Some(until) = bound.and_then(|bound| bound.until) {
        let ttl = until.saturating_duration_since(Instant::now());
        left = Some(left.map_or(ttl, |limit| limit.min(ttl)));
    }
    let budget = left;
    let pick = tokio::select! {
        biased;
        _ = stopped.changed() => return Err(reject(log, StatusCode::SERVICE_UNAVAILABLE, Said::new("attempt.shutting_down"))),
        picked = wait(&mut left, route.pick(req, &tries, owner, plugins, skipped, budget, &mut queue, |_| {})) => picked,
    };
    queue.finish();
    if bound.and_then(|bound| bound.until).is_some_and(|until| until <= Instant::now()) {
        return Err(reject(log, StatusCode::GONE, Said::new("error.session_reference")));
    }
    let Some(Ok(pick)) = pick else {
        let reason = if let Some(field) = reference {
            Said::new("attempt.reference_unavailable").with("field", field)
        } else {
            Said::new("attempt.no_native_account")
        };
        return Err(reject(log, StatusCode::SERVICE_UNAVAILABLE, reason));
    };
    if bound.is_some_and(|bound| !bound.accepts(&pick.account)) {
        return Err(reject(log, StatusCode::GONE, Said::new("error.session_reference")));
    }
    let auth = match app.pool.auth(&pick.account).await {
        Ok(auth) => auth,
        Err(error) => return Err(reject(log, StatusCode::BAD_GATEWAY, error)),
    };
    let previous = owner.and_then(|owner| owner.session.as_deref());
    let prefix: Arc<str> = match version {
        Some(version) if pick.prefix.ends_with("/v1beta") || pick.prefix.ends_with("/v1") => {
            format!("{}/{version}", pick.prefix.rsplit_once('/').expect("version suffix").0).into()
        }
        None if previous.is_some() => previous.expect("known session").prefix.clone(),
        _ => pick.prefix.clone(),
    };
    let mut headers = outgoing_headers(&log.record().req.headers, true);
    auth.apply(call.protocol, &mut headers);
    let losses = privacy::headers(&mut headers);
    let authorization = authorization_scope(&headers);
    if previous.is_some_and(|old| {
        old.version != auth.version || old.prefix != prefix || old.authorization != authorization
    }) {
        return Err(reject(log, StatusCode::GONE, Said::new("error.session_reference")));
    }
    let mut owner = Owner::new(&pick, 0, None);
    owner.session = Some(Arc::new(Session {
        version: auth.version,
        authorization,
        prefix: prefix.clone(),
        model: model.unwrap_or_default().into(),
    }));
    let upstream = match app.upstreams.for_account(&pick.channel, &pick.account, &snapshot.config.proxy) {
        Ok(client) => client,
        Err(error) => return Err(reject(log, StatusCode::BAD_GATEWAY, error)),
    };
    let sent = pick.rename.as_deref().or(model).unwrap_or_default().to_owned();
    let mut query = call.query;
    if let Some(range) = query_model {
        let encoded = percent_encoding::utf8_percent_encode(&sent, percent_encoding::NON_ALPHANUMERIC);
        query.replace_range(range, &encoded.to_string());
    }
    let query = query.split('&').filter(|part| {
        let name = part.split_once('=').map_or(*part, |(name, _)| name);
        let name = percent_decode_str(name).decode_utf8_lossy();
        !part.is_empty() && !matches!(name.to_ascii_lowercase().as_str(), "key" | "api_key" | "access_token" | "x-goog-api-key")
    }).collect::<Vec<_>>().join("&");
    let url = format!("{prefix}{}{}{query}", log.record().req.path, if query.is_empty() { "" } else { "?" });
    wire_headers(&url, None, &mut headers);
    let uri = match upstream_uri(&url, false, &mut headers) {
        Ok(uri) => uri,
        Err(error) => return Err(reject(log, StatusCode::BAD_GATEWAY, error)),
    };
    let entry = Try {
        seq: 1,
        channel_id: pick.channel.id,
        account_id: pick.account.id,
        channel: pick.channel.name.as_str().into(),
        account: pick.account.config().label.as_str().into(),
        protocol: call.protocol,
        transport: Transport::Http,
        official: snapshot.routes.index.official(&sent).cloned(),
        model_sent: sent,
        status: 0,
        started_ms: now_ms(),
        duration_ms: 0,
        ttft_ms: None,
        timing: Default::default(),
        rule: 0,
        error: None,
        why: pick.why,
        body_bytes,
        req_headers: HeaderMap::new(),
        head_send: HeaderSend::NotSent,
        ws_head: None,
        res_headers: HeaderMap::new(),
        events: Vec::new(),
        interaction: None,
        partial: false,
        losses,
        upstream_ws: false,
        ws_conn: 0,
        ws_fallback: 0,
        ws_error: None,
    };
    log.begin(pick, entry);
    let mut request = Request::new(Bytes::new().into());
    *request.method_mut() = call.method;
    *request.uri_mut() = uri;
    *request.headers_mut() = headers;
    Ok(Ready { log, client: upstream, request, owner })
}

fn authorization_scope(headers: &HeaderMap) -> [u8; 32] {
    let mut digest = DigestContext::new(&SHA256);
    for name in ["authorization", "x-api-key", "x-goog-api-key", "openai-organization", "openai-project", "x-goog-user-project"] {
        let values = headers.get_all(name);
        digest.update(&(values.iter().count() as u64).to_be_bytes());
        for value in values {
            digest.update(&(value.as_bytes().len() as u64).to_be_bytes());
            digest.update(value.as_bytes());
        }
    }
    let mut scope = [0; 32];
    scope.copy_from_slice(digest.finish().as_ref());
    scope
}

fn offers_upgrade(headers: &HeaderMap) -> bool {
    headers.get(UPGRADE).is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
        && headers.get_all(CONNECTION).iter().filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(',')).any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
}

async fn send(
    log: &mut Log,
    client: &HttpClient,
    mut request: Request<SendBody>,
    stop: &mut watch::Receiver<bool>,
    budget: Duration,
    websocket: bool,
) -> Result<Response<Incoming>, (StatusCode, Said)> {
    let capture = capture_connection(&mut request);
    log.this().req_headers.clone_from(request.headers());
    let response = tokio::select! {
        biased;
        _ = stop.changed() => return Err((StatusCode::SERVICE_UNAVAILABLE, Said::new("attempt.shutting_down"))),
        response = async {
            log.sent();
            log.this().head_send = HeaderSend::Unknown;
            if budget.is_zero() { Ok(client.request(request).await) } else { timeout(budget, client.request(request)).await }
        } => response,
    };
    let (status, reason, lost) = match response {
        Ok(Ok(response)) => {
            let this = log.this();
            this.status = response.status().as_u16();
            this.res_headers.clone_from(response.headers());
            this.head_send = if websocket {
                this.ws_head = Some((this.req_headers.clone(), this.res_headers.clone()));
                HeaderSend::Websocket
            } else {
                HeaderSend::Http
            };
            return Ok(response);
        }
        Ok(Err(error)) => {
            let not_written = unwritten(&capture);
            if error.is_connect() || not_written.is_some() {
                log.this().head_send = HeaderSend::NotSent;
            }
            let lost = if error.is_connect() {
                if permanent_connect_error(&error) { Lost::BadEndpoint } else { Lost::Connect }
            } else {
                match not_written {
                    Some(true) => Lost::Reused,
                    Some(false) => Lost::Connect,
                    None => Lost::Timeout,
                }
            };
            if let Some(reason) = UploadReadError::reason(&error) {
                (StatusCode::INSUFFICIENT_STORAGE, reason, Lost::Local)
            } else {
                (StatusCode::BAD_GATEWAY, Said::new("attempt.connect_failed").with("why", explain(&error)), lost)
            }
        }
        Err(_) if capture.connection_metadata().is_none() => {
            log.this().head_send = HeaderSend::NotSent;
            (StatusCode::GATEWAY_TIMEOUT, Said::rule(17), Lost::UnsentTimeout)
        }
        Err(_) => (StatusCode::GATEWAY_TIMEOUT, Said::new("attempt.no_reply").with("seconds", budget.as_secs()), Lost::Timeout),
    };
    let decision = log.classify(0, &HeaderMap::new(), &[], Some(lost));
    log.punish(&decision);
    log.end(outcome::ERROR, decision.rule);
    Err((status, reason))
}

async fn read_failure(log: &mut Log, response: Response<Incoming>) -> (Answer, Option<Said>, u8) {
    let (mut head, body) = response.into_parts();
    let hook = log.upstream_headers(&head.headers, false);
    let headers = head.headers.clone();
    for name in HOP_BY_HOP {
        head.headers.remove(name);
    }
    head.headers.remove(LOCATION);
    let source = log.decode(&mut head, body);
    let compressed = encoded(&head.headers);
    let mut answer = Answer::new(head, source, Pipe::Direct);
    let unread = if compressed {
        Some(Said::new("error.session_response_encoding"))
    } else {
        read_error(&mut answer, log, None).await.or_else(|| answer.error_cut.then(|| {
            Said::new("attempt.stream_broken").with("detail", "incomplete upstream error body")
        }))
    };
    let decision = log.classify(answer.head.status.as_u16(), &headers, &answer.error, None);
    log.punish(&decision);
    if !answer.error.is_empty() && !answer.error_cut {
        log.record().error_body = log.masked_text(String::from_utf8_lossy(&answer.error).into_owned(), usize::MAX).into();
    }
    (answer, unread.or_else(|| hook.err()), decision.rule)
}

async fn upstream_error(mut log: Log, response: Response<Incoming>) -> Response<Body> {
    let (mut answer, unread, rule) = read_failure(&mut log, response).await;
    log.end(outcome::ERROR, rule);
    if let Some(why) = unread {
        return reject(log, StatusCode::BAD_GATEWAY, why);
    }
    let status = answer.head.status;
    let body = answer.ready.make_contiguous().concat();
    let body = log.masked_text(String::from_utf8_lossy(&body).into_owned(), usize::MAX);
    answer.head.headers.remove(CONTENT_LENGTH);
    let record = log.record();
    record.status = status.as_u16();
    record.res_headers.clone_from(&answer.head.headers);
    record.outcome = outcome::ERROR;
    Response::from_parts(answer.head, Body::Full(http_body_util::Full::new(body.into())))
}

pub(crate) async fn realtime(
    engine: &Engine,
    snapshot: &Snapshot,
    call: Call<'_>,
    body: Incoming,
    downstream: OnUpgrade,
    alive: mpsc::Sender<()>,
) -> Response<Body> {
    let fail = |status, key| error_reply(call.protocol, status, &Said::new(key).text(&snapshot.config.language));
    if call.method != Method::GET {
        return fail(StatusCode::METHOD_NOT_ALLOWED, "error.session_method");
    }
    let keys = call.credentials.get_all("sec-websocket-key");
    let mut keys = keys.iter();
    let key = keys.next().and_then(|key| key.to_str().ok())
        .filter(|key| key.len() == 24 && STANDARD.decode(key).is_ok_and(|value| value.len() == 16));
    let Some(key) = key.filter(|_| keys.next().is_none() && offers_upgrade(&call.headers)
        && call.headers.get("sec-websocket-version").is_some_and(|v| v == "13")
        && body.is_end_stream()) else {
        return fail(StatusCode::BAD_REQUEST, "error.realtime_upgrade");
    };
    let key = key.to_owned();
    let protocols = call.headers.get_all("sec-websocket-protocol");
    if protocols.iter().any(|value| {
        value.to_str().map_or(true, |value| value.split(',').any(|token| token.trim() != "realtime"))
    }) {
        return fail(StatusCode::BAD_REQUEST, "error.realtime_protocol");
    }
    let has_protocol = protocols.iter().next().is_some();
    let (model, range) = match crate::forward::native::query_model(&call.query) {
        Ok(Some(model)) => model,
        Ok(None) => return fail(StatusCode::BAD_REQUEST, "error.model_field"),
        Err(why) => return fail(StatusCode::BAD_REQUEST, why),
    };
    let scope = crate::sha256(&call.client.key);
    let start = Start {
        operation: operation::GENERATE,
        model: Some(&model), stream: true, body_bytes: 0, bound: None, reference: None, version: None, query_model: Some(range),
    };
    let Ready { mut log, client, mut request, owner } = match prepare(engine, snapshot, call, start).await {
        Ok(ready) => ready,
        Err(response) => return response,
    };
    let headers = request.headers_mut();
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert("sec-websocket-version", HeaderValue::from_static("13"));
    headers.insert("sec-websocket-key", key.parse().expect("validated handshake key"));
    headers.remove("sec-websocket-extensions");
    log.this().upstream_ws = true;
    log.show();
    let index = engine.references.clone();
    let Some(place) = index.reserve(scope, Kind::Realtime) else {
        return reject(log, StatusCode::SERVICE_UNAVAILABLE, Said::new("error.session_capacity"));
    };
    let mut stop = engine.stopped.clone();
    let mut response = match send(&mut log, &client, request, &mut stop, ws::HANDSHAKE, true).await {
        Ok(response) => response,
        Err((status, why)) => return reject(log, status, why),
    };
    if response.status().is_client_error() || response.status().is_server_error() {
        return upstream_error(log, response).await;
    }
    let selected_headers = response.headers().get_all("sec-websocket-protocol");
    let mut selected = selected_headers.iter();
    let wrong_protocol = selected.next().is_some_and(|value| value != "realtime" || !has_protocol)
        || selected.next().is_some();
    if wrong_protocol || response.status() != StatusCode::SWITCHING_PROTOCOLS
        || !offers_upgrade(response.headers()) || !ws::accepted(response.headers(), &key)
        || response.headers().contains_key("sec-websocket-extensions")
    {
        return reject(log, StatusCode::BAD_GATEWAY, Said::new("error.realtime_upstream"));
    }
    if let Err(error) = log.upstream_headers(response.headers(), false) {
        return reject(log, StatusCode::INTERNAL_SERVER_ERROR, error);
    }
    let upstream = hyper::upgrade::on(&mut response);
    let (mut head, _) = response.into_parts();
    for name in HOP_BY_HOP {
        if name != "connection" && name != "upgrade" {
            head.headers.remove(name);
        }
    }
    head.headers.remove(CONTENT_LENGTH);
    head.headers.remove(CONTENT_ENCODING);
    head.headers.remove(LOCATION);
    head.headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    log.record().status = StatusCode::SWITCHING_PROTOCOLS.as_u16();
    log.record().outcome = outcome::CANCELED;
    log.record().res_headers.clone_from(&head.headers);
    tokio::spawn(async move {
        let _alive = alive;
        let mut place = Some(place);
        let mut bound = None;
        let mut rule = 0;
        let mut metadata_loss = None;
        let tunnel = async {
            let (downstream, upstream) = timeout(ws::HANDSHAKE, async { tokio::try_join!(downstream, upstream) })
                .await.map_err(io::Error::other)?.map_err(io::Error::other)?;
            let (from_client, to_client) = split(TokioIo::new(downstream));
            let (from_server, to_server) = split(TokioIo::new(upstream));
            let outgoing = ws::relay_messages(from_client, to_server, true, |opcode, raw| {
                if opcode != ws::TEXT || !privacy::may_have_client_metadata(raw) {
                    return Ok(None);
                }
                let edit = privacy::project_body(raw).map_err(|why| io::Error::other(why.text(crate::said::DEFAULT)))?;
                Ok(edit.map(|(body, loss)| {
                    metadata_loss = Some(loss);
                    body
                }))
            });
            let incoming = ws::relay_messages(from_server, to_client, false, |opcode, raw| {
                if opcode == ws::CLOSE && raw.len() > 2 {
                    let text = String::from_utf8_lossy(&raw[2..]);
                    let shown = log.masked_text(text.into_owned(), usize::MAX);
                    let mut payload = raw[..2].to_vec();
                    payload.extend_from_slice(shown[..shown.floor_char_boundary(123)].as_bytes());
                    return Ok(Some(payload.into()));
                }
                if opcode != ws::TEXT {
                    return Ok(None);
                }
                let event: RealtimeEvent = serde_json::from_slice(raw).map_err(|error| {
                    io::Error::other(format!("invalid Realtime event at {}:{}", error.line(), error.column()))
                })?;
                if event.kind == "session.created" && let Some(place) = place.take() {
                    let id = event.session.and_then(|session| session.id)
                        .ok_or_else(|| io::Error::other("Realtime session.created has no session ID"))?;
                    let reference = (Kind::Realtime, id.as_str().into());
                    let binding = place.bind(&reference, owner.clone()).map_err(|error| {
                        let id = log.masked(id);
                        let reason = match error {
                            BindError::Invalid => "invalid ID",
                            BindError::Conflict { .. } => "reference conflict",
                        };
                        io::Error::other(format!("Realtime session {id} could not be registered ({reason})"))
                    })?;
                    bound = Some((reference, binding));
                    let headers = log.this().res_headers.clone();
                    log.succeed(&headers);
                } else if event.kind == "error" {
                    let decision = log.rejection(raw);
                    log.punish(&decision);
                    rule = decision.rule;
                    let shown = log.masked_text(String::from_utf8_lossy(raw).into_owned(), usize::MAX);
                    log.record().error_body = Bytes::copy_from_slice(shown.as_bytes());
                    return Ok(Some(shown.into()));
                }
                Ok(None)
            });
            tokio::pin!(outgoing, incoming);
            let close = Duration::from_secs(2);
            let (code, other) = tokio::select! {
                code = &mut outgoing => {
                    let Some(code) = code? else { return Ok(outcome::CANCELED) };
                    (code, timeout(close, incoming).await)
                }
                code = &mut incoming => {
                    let Some(code) = code? else { return Ok(outcome::CANCELED) };
                    (code, timeout(close, outgoing).await)
                }
            };
            let other = other.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "websocket close handshake timed out"))??;
            if let Some(code) = [Some(code), other].into_iter().flatten().find(|code| !matches!(code, 1000 | 1001 | 1005)) {
                return Err(io::Error::other(format!("websocket closed with code {code}")));
            }
            Ok(if other.is_some() { outcome::OK } else { outcome::CANCELED })
        };
        let terminal = tokio::select! {
            biased;
            _ = stop.changed() => Ok(outcome::CANCELED),
            _ = sleep(REALTIME_TTL) => Ok(outcome::CANCELED),
            terminal = tunnel => terminal,
        };
        let result = match terminal {
            Ok(result) => result,
            Err(error) => {
                let detail = log.masked(error.to_string());
                log::warn!("实时请求 {}：{detail}", log.record().req.id);
                log.record().error = Some(Said::new("attempt.stream_broken").with("detail", detail));
                outcome::INCOMPLETE
            }
        };
        if let Some((reference, bound)) = bound {
            index.remove_session(scope, &reference, &bound);
        }
        if let Some(loss) = metadata_loss {
            log.this().losses.push(loss.into());
        }
        log.record().outcome = result;
        log.end(result, rule);
    });
    Response::from_parts(head, Body::empty())
}

#[derive(Deserialize)]
struct RealtimeEvent {
    #[serde(rename = "type")]
    kind: String,
    session: Option<RealtimeSession>,
}

#[derive(Deserialize)]
struct RealtimeSession {
    id: Option<String>,
}
