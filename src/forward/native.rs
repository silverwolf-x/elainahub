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
use hyper_util::rt::TokioIo;
use percent_encoding::percent_decode_str;
use tokio::io::{copy, split};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout};

use crate::forward::outgoing::{HOP_BY_HOP, outgoing_headers, upstream_uri, wire_headers};
use crate::forward::proxy::{Call, Engine, read_error, reject};
use crate::forward::relay::{Answer, Log, Pipe, Source};
use crate::forward::upload::{SendBody, wait};
use crate::forward::upstream::{HttpClient, explain};
use crate::forward::ws;
use crate::routing::route::{Native, Queue, Tried};
use crate::said::Said;
use crate::server::{Body, error_reply};
use crate::types::{ReqFacts, RequestRecord, RequestState, Transport, Try};
use crate::{Snapshot, now_ms};

pub(crate) mod jobs;
mod media;
pub(crate) mod references;

use references::{Binding, Owner};

const SESSION_LIMIT: Duration = Duration::from_secs(60 * 60);

struct Ready {
    log: Log,
    client: HttpClient,
    request: Request<SendBody>,
    owner: Owner,
}

struct Start<'a> {
    model: &'a str,
    stream: bool,
    body_bytes: u64,
    binding: Option<&'a Binding>,
    version: Option<&'static str>,
}

async fn prepare(
    engine: &Engine,
    snapshot: &Snapshot,
    call: Call<'_>,
    start: Start<'_>,
) -> Result<Ready, Response<Body>> {
    let Start { model, stream, body_bytes, binding, version } = start;
    let owner = binding.map(|binding| &binding.owner);
    let app = &engine.app;
    let plugins = &snapshot.plugins;
    let mut log = Log::new(
        app.clone(),
        RequestRecord::new(
            RequestState {
                id: call.id,
                client: call.client.id.clone(),
                protocol: call.protocol,
                operation: operation::GENERATE,
                agent: call.agent,
                class: class::UNKNOWN,
                stream,
                path: call.path,
                model: model.to_owned(),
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
        Instant::now(),
    );
    log.record().credentials = call.credentials;
    log.named();
    if !call.client.allows(model) {
        return Err(reject(log, StatusCode::FORBIDDEN, Said::new("error.model_denied").with("model", model)));
    }
    let Some(route) = snapshot.routes.find(call.protocol, model) else {
        return Err(reject(log, StatusCode::NOT_FOUND, Said::new("error.model_unserved").with("model", model)));
    };
    let mut queue = Queue::default();
    queue.native = Some(owner.map_or(Native::ApiKey, |owner| Native::Account {
        channel: owner.channel,
        account: owner.account_id,
    }));
    let tries = Tried::default();
    let RequestRecord { req, skipped, .. } = log.record();
    let mut stopped = engine.stopped.clone();
    let mut left = (snapshot.config.wait_timeout != 0).then(|| Duration::from_secs(snapshot.config.wait_timeout.into()));
    if let Some(binding) = binding {
        let ttl = binding.expires.saturating_duration_since(Instant::now());
        left = Some(left.map_or(ttl, |limit| limit.min(ttl)));
    }
    let budget = left;
    let pick = tokio::select! {
        biased;
        _ = stopped.changed() => return Err(reject(log, StatusCode::SERVICE_UNAVAILABLE, Said::new("attempt.shutting_down"))),
        picked = wait(&mut left, route.pick(req, &tries, plugins, skipped, budget, &mut queue)) => picked,
    };
    queue.finish();
    if binding.is_some_and(|binding| binding.expires <= Instant::now()) {
        return Err(reject(log, StatusCode::GONE, Said::new("error.session_reference")));
    }
    let Some(Some(Ok(pick))) = pick else {
        let key = if owner.is_some() { "attempt.session_account" } else { "attempt.no_native_account" };
        return Err(reject(log, StatusCode::SERVICE_UNAVAILABLE, Said::new(key)));
    };
    let auth = match app.pool.auth(&pick.account).await {
        Ok(auth) => auth,
        Err(error) => return Err(reject(log, StatusCode::BAD_GATEWAY, error)),
    };
    let prefix: Arc<str> = match version {
        Some(version) if pick.prefix.ends_with("/v1beta") || pick.prefix.ends_with("/v1") => {
            format!("{}/{version}", pick.prefix.rsplit_once('/').expect("version suffix").0).into()
        }
        _ => pick.prefix.clone(),
    };
    let (mut headers, _) = outgoing_headers(&log.record().req.headers, true);
    auth.apply(call.protocol, &mut headers);
    let authorization = authorization_scope(&headers);
    if owner.is_some_and(|owner| {
        owner.account.as_ptr() != Arc::as_ptr(&pick.account) || owner.version != auth.version
            || owner.prefix != prefix || owner.authorization != authorization
    }) {
        return Err(reject(log, StatusCode::GONE, Said::new("error.session_reference")));
    }
    let owner = Owner {
        channel: pick.channel.id,
        account: Arc::downgrade(&pick.account),
        account_id: pick.account.id,
        version: auth.version,
        authorization,
        prefix,
        model: model.into(),
    };
    let upstream = match app.upstreams.for_account(&pick.channel, &pick.account, &snapshot.config.proxy) {
        Ok(client) => client,
        Err(error) => return Err(reject(log, StatusCode::BAD_GATEWAY, error)),
    };
    let query = call.query.split('&').filter(|part| {
        let name = part.split_once('=').map_or(*part, |(name, _)| name);
        let name = percent_decode_str(name).decode_utf8_lossy();
        !part.is_empty() && !matches!(name.to_ascii_lowercase().as_str(), "key" | "api_key" | "access_token" | "x-goog-api-key")
    }).collect::<Vec<_>>().join("&");
    let url = format!("{}{}{}{}", owner.prefix, log.record().req.path, if query.is_empty() { "" } else { "?" }, query);
    wire_headers(&url, None, &mut headers);
    let uri = match upstream_uri(&url, false, &mut headers) {
        Ok(uri) => uri,
        Err(error) => return Err(reject(log, StatusCode::BAD_GATEWAY, error)),
    };
    let sent = pick.rename.as_deref().unwrap_or(model).to_owned();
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
        duration_ms: 0,
        ttft_ms: None,
        rule: 0,
        why: pick.why,
        body_bytes,
        req_headers: HeaderMap::new(),
        res_headers: HeaderMap::new(),
        events: Vec::new(),
        partial: false,
        turnstate_removed: false,
        losses: Vec::new(),
        upstream_ws: false,
        ws_conn: 0,
        ws_fallback: 0,
        ws_error: None,
    };
    log.begin(pick, entry, now_ms());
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

async fn upstream_error(mut log: Log, response: Response<Incoming>, engine: &Engine) -> Response<Body> {
    let (mut head, body) = response.into_parts();
    let status = head.status;
    if head.headers.get(CONTENT_ENCODING).is_some_and(|value| value != "identity") {
        return reject(log, StatusCode::BAD_GATEWAY, Said::new("error.session_response_encoding"));
    }
    for name in HOP_BY_HOP {
        head.headers.remove(name);
    }
    head.headers.remove(LOCATION);
    let mut answer = Answer::new(head, Source::Http(body), Pipe::Direct);
    read_error(&mut answer).await;
    if answer.error_cut {
        let why = Said::new("attempt.stream_broken").with("detail", "incomplete upstream error body");
        return reject(log, StatusCode::BAD_GATEWAY, why);
    }
    answer.mask(&engine.app.secrets);
    let body = answer.ready.make_contiguous().concat();
    answer.head.headers.remove(CONTENT_LENGTH);
    let record = log.record();
    record.status = status.as_u16();
    record.res_headers.clone_from(&answer.head.headers);
    record.error_body = answer.error;
    record.outcome = outcome::ERROR;
    log.end(outcome::ERROR, 0);
    Response::from_parts(answer.head, Body::Full(http_body_util::Full::new(Bytes::from(body))))
}

pub(crate) async fn realtime(
    engine: &Engine,
    snapshot: &Snapshot,
    mut call: Call<'_>,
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
    let mut model = None;
    let mut query = Vec::new();
    for part in call.query.split('&') {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        if percent_decode_str(name).decode_utf8_lossy() == "model" {
            let decoded = percent_decode_str(value).decode_utf8().ok().filter(|name| !name.is_empty());
            if model.is_some() || decoded.is_none() {
                return fail(StatusCode::BAD_REQUEST, "error.model_field");
            }
            model = decoded.map(|name| name.into_owned());
        } else if !part.is_empty() {
            query.push(part);
        }
    }
    let Some(model) = model else { return fail(StatusCode::BAD_REQUEST, "error.model_field") };
    call.query = query.join("&");
    let start = Start { model: &model, stream: true, body_bytes: 0, binding: None, version: None };
    let Ready { mut log, client, mut request, .. } = match prepare(engine, snapshot, call, start).await {
        Ok(ready) => ready,
        Err(response) => return response,
    };
    let mut parts = request.uri().clone().into_parts();
    let path = request.uri().path();
    let model = percent_encoding::utf8_percent_encode(&log.this().model_sent, percent_encoding::NON_ALPHANUMERIC);
    let path_query = match request.uri().query() {
        Some(query) => format!("{path}?model={model}&{query}"),
        None => format!("{path}?model={model}"),
    };
    parts.path_and_query = match path_query.parse() {
        Ok(path) => Some(path),
        Err(_) => return reject(log, StatusCode::BAD_REQUEST, Said::new("error.model_field")),
    };
    match hyper::Uri::from_parts(parts) {
        Ok(uri) => *request.uri_mut() = uri,
        Err(_) => return reject(log, StatusCode::BAD_REQUEST, Said::new("error.model_field")),
    }
    let headers = request.headers_mut();
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert("sec-websocket-version", HeaderValue::from_static("13"));
    headers.insert("sec-websocket-key", key.parse().expect("validated handshake key"));
    log.this().upstream_ws = true;
    log.this().req_headers.clone_from(headers);
    let mut stop = engine.stopped.clone();
    let response = tokio::select! {
        biased;
        _ = stop.changed() => return reject(log, StatusCode::SERVICE_UNAVAILABLE, Said::new("attempt.shutting_down")),
        result = timeout(ws::HANDSHAKE, client.request(request)) => result,
    };
    let mut response = match response {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => return reject(log, StatusCode::BAD_GATEWAY, Said::new("attempt.connect_failed").with("why", explain(&error))),
        Err(_) => return reject(log, StatusCode::GATEWAY_TIMEOUT, Said::new("attempt.no_reply").with("seconds", ws::HANDSHAKE.as_secs())),
    };
    log.this().status = response.status().as_u16();
    log.this().res_headers.clone_from(response.headers());
    if response.status().is_client_error() || response.status().is_server_error() {
        return upstream_error(log, response, engine).await;
    }
    let selected_headers = response.headers().get_all("sec-websocket-protocol");
    let mut selected = selected_headers.iter();
    let wrong_protocol = selected.next().is_some_and(|value| value != "realtime" || !has_protocol)
        || selected.next().is_some();
    if wrong_protocol || response.status() != StatusCode::SWITCHING_PROTOCOLS
        || !offers_upgrade(response.headers()) || !ws::accepted(response.headers(), &key)
    {
        return reject(log, StatusCode::BAD_GATEWAY, Said::new("error.realtime_upstream"));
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
        let tunnel = async {
            let (downstream, upstream) = timeout(ws::HANDSHAKE, async { tokio::try_join!(downstream, upstream) })
                .await.map_err(std::io::Error::other)?.map_err(std::io::Error::other)?;
            let (mut from_client, mut to_client) = split(TokioIo::new(downstream));
            let (mut from_server, mut to_server) = split(TokioIo::new(upstream));
            tokio::select! {
                sent = copy(&mut from_client, &mut to_server) => sent.map(|_| outcome::CANCELED),
                sent = copy(&mut from_server, &mut to_client) => sent.map(|_| outcome::INCOMPLETE),
            }
        };
        let terminal = tokio::select! {
            biased;
            _ = stop.changed() => Ok(outcome::CANCELED),
            _ = sleep(SESSION_LIMIT) => Ok(outcome::CANCELED),
            terminal = tunnel => terminal,
        };
        let result = match terminal {
            Ok(result) => result,
            Err(error) => {
                let detail = log.masked(error.to_string());
                log.record().error = Some(Said::new("attempt.stream_broken").with("detail", detail));
                outcome::INCOMPLETE
            }
        };
        log.record().outcome = result;
        log.end(result, 0);
    });
    Response::from_parts(head, Body::empty())
}
