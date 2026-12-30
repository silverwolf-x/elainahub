//! 入账：网关和插件自己发往上游的推理请求，都从这里发、从这里记，和客户端的请求进同一张表。
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use elaina_plugin::{agent, class, outcome, uncertain};
use http_body_util::BodyExt;
use hyper::header::CONTENT_TYPE;
use hyper::{HeaderMap, Request};
use tokio::time::{Instant, timeout};

use crate::config::Channel;
use crate::forward::proxy::operation;
use crate::forward::relay::{Log, millis};
use crate::forward::scan::Scan;
use crate::forward::tap::{self, Reply, Tap};
use crate::forward::upload::SendBody;
use crate::forward::upstream::{HttpClient, dead_proxy, explain};
use crate::said::Said;
use crate::store::next_id;
use crate::types::{Origin, Protocol, RequestRecord, RequestState, Transport, Try};
use crate::{App, now_ms};

/// 失败时留给日志的错误正文。
const MAX_ERROR_BODY: usize = 64 * 1024;

/// 请求记在谁名下。渠道还没有保存时编号是 0，名字是主机名。
pub(crate) struct Payer<'a> {
    pub(crate) app: &'a Arc<App>,
    pub(crate) origin: Origin,
    pub(crate) channel: (u32, Arc<str>),
    pub(crate) account: (u32, Arc<str>),
}

impl<'a> Payer<'a> {
    /// 已经保存的渠道。账号 0 是还没有保存的密钥。
    pub(crate) fn of(app: &'a Arc<App>, origin: Origin, channel: &Channel, account: u32) -> Payer<'a> {
        let label = channel.accounts.iter().find(|a| a.id == account).map_or("", |a| a.label.as_str());
        Payer { app, origin, channel: (channel.id, channel.name.as_str().into()), account: (account, label.into()) }
    }

    /// 价表里这个模型的价钱，挑测试模型用。
    pub(crate) fn price(&self, model: &str) -> Option<f64> {
        self.app.snapshot().routes.index.price(model)
    }

    /// 发之前先开好记录，在 Drop 里交：发到一半退出也在。`path` 接在前缀后面，`model` 在正文和路径里都没写时才用。
    /// `headers` 是真正发出去的，含凭据，落盘时遮住。O(正文长度)。
    pub(crate) fn open(&self, protocol: Protocol, path: &str, model: &str, headers: &HeaderMap, body: &Bytes) -> Log {
        let path = path.split('?').next().unwrap_or_default();
        let mut scan = Scan::new(protocol == Protocol::Gemini);
        // 读不懂的正文也照发，只是记录里少几项。
        if let Err(why) = scan.feed(body) {
            log::warn!("内部请求信息提取不完整：{why}");
        }
        let named = match protocol {
            Protocol::Gemini => path.trim_start_matches("/models/").rsplit_once(':').map(|(name, _)| name.to_owned()),
            _ => scan.model().map(|(name, _)| name.clone()),
        };
        let model = named.unwrap_or_else(|| model.to_owned());
        let req = RequestState {
            id: next_id(),
            client: "".into(),
            protocol,
            operation: operation(path),
            agent: agent::OTHER,
            class: class::UNKNOWN,
            path: path.to_owned(),
            model: model.clone(),
            facts: scan.facts(&self.app.secrets),
            stream: scan.stream() || path.ends_with(":streamGenerateContent"),
            complete: true,
            body_bytes: body.len() as u64,
            headers: HeaderMap::new(),
            login: 0,
            models: Vec::new(),
        };
        let snapshot = self.app.snapshot();
        let official = snapshot.routes.index.official(&model).cloned();
        let mut record = RequestRecord::new(req, now_ms(), snapshot.plugins.clone());
        record.origin = self.origin.clone();
        // 渠道没保存时这把密钥还不在保险箱里，靠它遮住上游的回显。
        record.credentials = headers.clone();
        record.tries.push(Try {
            seq: 1,
            channel_id: self.channel.0,
            account_id: self.account.0,
            channel: self.channel.1.clone(),
            account: self.account.1.clone(),
            protocol,
            transport: Transport::Http,
            model_sent: model,
            status: 0,
            started_ms: record.time_ms,
            duration_ms: 0,
            ttft_ms: None,
            timing: Default::default(),
            rule: 0,
            error: None,
            official,
            why: "attempt.own",
            body_bytes: body.len() as u64,
            req_headers: headers.clone(),
            head_send: crate::types::HeaderSend::Unknown,
            ws_head: None,
            res_headers: HeaderMap::new(),
            events: Vec::new(),
            interaction: None,
            partial: false,
            turnstate_removed: false,
            losses: Vec::new(),
            upstream_ws: false,
            ws_conn: 0,
            ws_fallback: 0,
            ws_error: None,
        });
        Log::new(self.app.clone(), record, Instant::now())
    }
}

/// 上游给了什么。出错时，已经收到的部分也在。
#[derive(Default)]
pub(crate) struct Got {
    /// 0 表示没有收到响应头。
    pub(crate) status: u16,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Bytes,
    /// 收完了。超过上限时是 false，但不算出错。
    pub(crate) whole: bool,
    /// 多久收到响应头。
    pub(crate) head_ms: u32,
    /// 多久收到第一段正文。
    first_ms: Option<u32>,
    /// 连都没连上。
    pub(crate) unreachable: bool,
    /// 没连上是因为这个代理。
    pub(crate) proxy: Option<String>,
    pub(crate) error: Option<Said>,
}

/// 发一个请求，至多收 `cap` 字节。花钱的要带 `log`；读模型列表、查余额不花钱，不带。
pub(crate) async fn send(
    client: &HttpClient,
    request: Request<SendBody>,
    limit: Duration,
    cap: usize,
    mut log: Option<&mut Log>,
) -> Got {
    let start = Instant::now();
    let mut got = Got::default();
    let mut all = BytesMut::new();
    let mut stream = None;
    let protocol = log.as_deref_mut().map(|log| log.this().protocol);
    let exchange = async {
        let response = client.request(request).await.map_err(|e| {
            got.proxy = dead_proxy(&e);
            (e.is_connect(), explain(&e))
        })?;
        got.head_ms = millis(start);
        let (parts, mut incoming) = response.into_parts();
        got.status = parts.status.as_u16();
        got.headers = parts.headers;
        while let Some(frame) = incoming.frame().await {
            let frame = frame.map_err(|e| (false, Said::new("attempt.read_failed").with("why", explain(&e))))?;
            if let Ok(chunk) = frame.into_data() && !chunk.is_empty() {
                let room = cap - all.len();
                if all.is_empty()
                    && let Some(protocol) = protocol
                    && (200..300).contains(&got.status)
                {
                    let text = tap::without_bom(&chunk);
                    if got.headers.get(CONTENT_TYPE).is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"))
                        || [b"data:".as_slice(), b"event:", b":"].iter().any(|p| text.starts_with(p))
                    {
                        stream = Some(Tap::new(protocol));
                    }
                }
                if let Some(tap) = &mut stream {
                    tap.feed(&chunk.slice(..chunk.len().min(room)));
                }
                if stream.as_ref().is_none_or(Tap::content) {
                    got.first_ms.get_or_insert_with(|| millis(start));
                }
                all.extend_from_slice(&chunk[..chunk.len().min(room)]);
                if chunk.len() > room {
                    return Ok(());
                }
            }
        }
        got.whole = true;
        Ok::<(), (bool, Said)>(())
    };
    let late = |_| Err((false, Said::new("attempt.read_timeout").with("seconds", limit.as_secs())));
    if let Err((unreachable, why)) = timeout(limit, exchange).await.unwrap_or_else(late) {
        got.unreachable = unreachable;
        got.error = Some(why);
    }
    got.body = all.freeze();
    if let Some(log) = log {
        if let Some(tap) = &mut stream && got.whole && tap.unclosed() {
            tap.feed(&Bytes::from_static(b"\n\n"));
            if tap.content() {
                got.first_ms.get_or_insert_with(|| millis(start));
            }
        }
        note(log, &got, stream.as_ref());
    }
    got
}

fn note(log: &mut Log, got: &Got, stream: Option<&Tap>) {
    let took = millis(log.start);
    let ok = (200..300).contains(&got.status);
    let mut first = got.first_ms.filter(|_| ok);
    let error = match stream {
        Some(tap) => tap.failed(),
        None if ok && got.whole => match tap::judge_body(log.this().protocol, &got.body) {
            Reply::Failed => {
                first = None;
                Some(&got.body)
            }
            Reply::Empty => {
                first = None;
                None
            }
            _ => None,
        },
        None => None,
    };
    let rule = if got.status == 0 && !got.unreachable && got.error.is_some() {
        uncertain::TIMEOUT
    } else {
        error.map_or(0, |body| log.rejection(body).rule)
    };
    let record = log.record();
    record.status = got.status;
    record.outcome = if !ok || error.is_some() && first.is_none() {
        outcome::ERROR
    } else if !got.whole || error.is_some() {
        outcome::INCOMPLETE
    } else {
        outcome::OK
    };
    if got.error.is_some() {
        record.error.clone_from(&got.error);
    } else if !ok || error.is_some() {
        let body = error.unwrap_or(&got.body);
        record.error_body = body.slice(..body.len().min(MAX_ERROR_BODY));
    }
    let this = log.this();
    this.status = got.status;
    this.error.clone_from(&got.error);
    this.duration_ms = took;
    this.rule = rule;
    this.ttft_ms = first;
    if stream.is_some() {
        this.transport = Transport::Sse;
    }
    this.res_headers = got.headers.clone();
    this.events = vec![got.body.clone()];
    this.partial = !got.whole;
}
