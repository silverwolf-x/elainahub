//! 一个请求的记录，以及提交之后发给客户端的正文。
//! 每块时间 O(块长)，直通时不复制、不分配。日志的整理（提取用量、脱敏）推迟到写线程。
mod catalog;

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use elaina_plugin::{agent, event, operation, outcome};
use http_body_util::BodyExt;
use hyper::HeaderMap;
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use hyper::header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue};
use hyper::http::response::Parts;
use serde_json::json;
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tokio::time::{Instant, Sleep, sleep_until};

use crate::App;
use crate::accounts::{Account, Job, op_of};
use crate::flights::Flight;
use crate::forward::adapt::Restore;
use crate::forward::encoding::{self, Decoded};
use crate::forward::events::{Events, Terminal};
use crate::forward::native::{Api, generates};
use crate::forward::references::{self, Publish};
use crate::forward::scan::member;
use crate::forward::tap::{Event, MAX_EVENT, MAX_WIRE_EVENT, Output, Tap, type_of};
use crate::forward::upload::Upload;
use crate::resends;
use crate::forward::ws;
use crate::plugins::{Conversion, Converter};
use crate::routing::route::Pick;
use crate::routing::rules::{self, Lost, Seen, classify};
use crate::said::Said;
use crate::secrets::Secrets;
use crate::store::redact::{self, Known};
use crate::types::{AccountKind, AttemptState, CompactKind, Decision, Next, Protocol, RequestRecord, Scope, Try};

const MAX_ERROR: usize = 300;
/// 上游这么久没有新字节，就当流断了。
const IDLE: Duration = Duration::from_secs(180);
/// 结束事件之后，最多再等这么久让上游关流。
const LINGER: Duration = Duration::from_secs(2);
const DRAIN_BYTES: usize = 64 * 1024;
/// 全进程最多续读一池 HTTP/1 连接，满时直接关闭，不排队。
static DRAINS: Semaphore = Semaphore::const_new(64);
/// 一次写最多合并这么多。hyper 的写缓冲最多排 16 段。
const BATCH: usize = 16;
const BATCH_BYTES: usize = 64 * 1024;
/// 上游接连两次说没有才写。hyper 在同一轮里会连着问两遍，第二遍时上游的连接任务还没轮到。
const ASKS: u8 = 2;
/// 直通时没收完的事件最多扣这么多，再长就边收边发。
const MAX_TAIL: usize = 1024 * 1024;

pub(crate) fn millis(since: Instant) -> u32 {
    u32::try_from(since.elapsed().as_millis()).unwrap_or(u32::MAX)
}

/// 正在进行的一次尝试。`pick` 占着账号的一个并发位。
pub struct Live {
    pick: Pick,
    began_ms: u32,
}

/// 一个请求的记录。无论正常结束、出错还是客户端断开，都在 Drop 里交一次。
pub struct Log {
    app: Arc<App>,
    /// 只在 Drop 里拿走。
    record: Option<Box<RequestRecord>>,
    /// 在途表里的这一行，Drop 时移除。
    flight: Arc<Flight>,
    pub upload: Option<Arc<Upload>>,
    pub start: Instant,
    live: Option<Live>,
    pub tap: Option<Tap>,
    /// 上游说完，或者整段响应准备好的时间。额度归档按它算。
    complete: Option<u32>,
    /// 最后一段响应交给客户端的时间，或者失败、取消的时间。
    handed: Option<u32>,
    /// 这次尝试有没有收到过有效内容、正文。
    reached: [bool; 2],
    /// 已经有字节交给客户端。
    committed: bool,
    pub early: Option<Arc<AtomicBool>>,
    pub skip_request_body: bool,
    pub skip_record: bool,
    /// 客户端写的模型名，请求体收完才有。失败了按它认重发；插件之后可能改 `req.model`。
    pub asked: Option<String>,
    /// 失败的回复交出去之前算好的请求体指纹，那时正文还没放掉。
    hashed: Option<u64>,
    failure_counted: bool,
    pub upstream_failure: Option<Arc<dyn Fn() + Send + Sync>>,
    pub upstream_success: Option<Box<dyn Fn() + Send + Sync>>,
    /// 这个请求已经按猜测冷却过几次。
    guesses: u8,
}

/// 每个请求最多写这么多次猜测的冷却，免得一个坏请求冷却整个池。
const MAX_GUESSES: u8 = 3;

impl Log {
    pub fn new(app: Arc<App>, record: RequestRecord, start: Instant) -> Log {
        let flight = app.flights.start(&record, start);
        let record = Some(Box::new(record));
        Log {
            app, record, flight, upload: None, start, live: None, tap: None, complete: None, handed: None, reached: [false; 2],
            committed: false, early: None, skip_request_body: false, skip_record: false, asked: None, hashed: None, guesses: 0,
            failure_counted: false, upstream_failure: None, upstream_success: None,
        }
    }

    pub fn early(&self) -> bool {
        self.early.as_ref().is_some_and(|early| early.load(Relaxed))
    }

    pub fn record(&mut self) -> &mut RequestRecord {
        self.record.as_mut().expect("record is only taken in drop")
    }

    /// 当前这次尝试。
    pub fn this(&mut self) -> &mut Try {
        self.record().tries.last_mut().expect("a try is recorded before it is sent")
    }

    /// 在途表先显示模型，不等选完渠道。
    pub fn named(&self) {
        let record = self.record.as_deref().expect("record is only taken in drop");
        self.flight.named(&record.req, &record.credentials, &self.app.secrets);
    }

    pub fn routing(&mut self) -> (&mut RequestRecord, &Flight, &Secrets) {
        (self.record.as_deref_mut().expect("record is only taken in drop"), &self.flight, &self.app.secrets)
    }

    /// 先记下再发：客户端在等响应头时断开，日志里也要有这次尝试。
    pub fn begin(&mut self, pick: Pick, entry: Try) {
        let req = &self.record.as_deref().expect("record is only taken in drop").req;
        self.flight.routed(req, &entry.model_sent, pick.protocol, pick.channel.id, pick.account.id);
        self.live = Some(Live { pick, began_ms: millis(self.start) });
        self.reached = [false; 2];
        self.failure_counted = false;
        self.record().tries.push(entry);
    }

    /// 把当前尝试的上游情况告诉在途表。
    pub fn show(&mut self) {
        let this = self.record.as_deref().and_then(|record| record.tries.last()).expect("a try is recorded before it is sent");
        self.flight.upstream(this.upstream_ws, this.status, this.transport);
    }

    pub fn account(&self) -> Option<Arc<Account>> {
        self.live.as_ref().map(|live| live.pick.account.clone())
    }

    pub fn publisher(&self, index: Arc<references::References>, scope: references::Scope,
        socket: Option<ws::Binding>,
    ) -> Option<Publish> {
        let live = self.live.as_ref()?;
        let req = &self.record.as_ref()?.req;
        (live.pick.protocol == Protocol::Responses && req.protocol == Protocol::Responses && req.path == "/responses")
            .then(|| Publish {
                index,
                scope,
                owner: references::Owner::new(&live.pick, req.login, socket),
                request_id: req.id,
                pending: Default::default(),
            })
    }

    /// 从这里拿到的正文是明文，`head` 也已经改成明文的样子。
    pub fn decode(&mut self, head: &mut Parts, body: Incoming) -> Source {
        let source = encoding::decode(head, body);
        self.this().timing.decoded = matches!(source, Source::Decoded(_));
        source
    }

    /// 当前渠道的流中断超时，取自请求开始时的配置快照。
    pub fn stream_timeout(&self) -> Duration {
        self.live.as_ref().map_or(IDLE, |live| Duration::from_secs(live.pick.channel.stream_timeout.into()))
    }

    /// 当前渠道的首字超时。
    pub fn first_timeout(&self) -> Duration {
        Duration::from_secs(self.live.as_ref().map_or(600, |live| live.pick.channel.first_timeout.into()))
    }

    pub fn kind(&self) -> AccountKind {
        self.live.as_ref().map_or(AccountKind::ApiKey, |live| live.pick.account.kind)
    }

    pub fn note_upstream_failure(&mut self) {
        if !self.failure_counted && let Some(failure) = &self.upstream_failure {
            self.failure_counted = true;
            failure();
        }
    }

    /// 响应头成功，但正文或流内事件报了错。内部探测只记录判定，不在这里操作号池。
    pub fn rejection(&mut self, error: &[u8]) -> Decision {
        self.note_upstream_failure();
        self.classify(rules::normalize(error), &HeaderMap::new(), error, None)
    }

    pub fn classify(&mut self, status: u16, headers: &HeaderMap, body: &[u8], lost: Option<Lost>) -> Decision {
        classify(&Seen {
            status,
            headers,
            body,
            lost,
            op: self.record().req.operation,
            kind: self.kind(),
            now_ms: crate::now_ms(),
            renewed: true,
            stripped: true,
            auto_cache: false,
            remote: false,
            sealed: false,
        })
    }

    /// 是不是一次压缩。
    pub fn compacts(&self) -> Option<CompactKind> {
        self.record.as_deref()?.req.facts.compact
    }

    pub fn prompt_rules_hit(&self) -> bool {
        self.record.as_deref().is_some_and(|record| !record.body_rules.is_empty())
    }

    /// 回复定下来了，正文不会再重放，放掉它。失败的先算指纹给重发认领用，成功的不算。失败时 O(正文)。
    pub fn release(&mut self, status: u16, outcome: u8) {
        let Some(upload) = &self.upload else { return };
        if crate::store::failed(status, outcome) && self.asked.is_some()
            && self.record.as_deref().is_some_and(|record| record.req.facts.session_known)
        {
            self.hashed = resends::hash(upload);
        }
        upload.release();
    }

    /// 提交前就失败时，把请求正文留给要它的插件。
    pub fn keep_request(&mut self) {
        if let Some(upload) = &self.upload
            && let Some(record) = &mut self.record
            && !self.skip_request_body
            && record.body_rules.is_empty()
            && !upload.scan.codex_metadata()
            && !upload.scan.billing_candidate()
            && !(record.req.protocol == Protocol::Messages && upload.scan.messages_user())
            && record.plugins.keeps_body()
        {
            record.body = upload.kept();
        }
    }

    pub fn sent(&mut self) {
        let now = millis(self.start);
        let timing = &mut self.this().timing;
        timing.sent_ms = Some(now);
        timing.first_byte_ms = None;
        let record = self.record.as_deref().expect("record is only taken in drop");
        let seq = record.tries.len() as u32;
        let changed = record.efforts.iter().find(|(at, _)| *at == seq).map(|(_, effort)| effort.as_deref());
        self.flight.sending(changed, &record.req, &record.credentials, &self.app.secrets);
    }

    pub fn first_byte(&mut self, at: Instant) {
        let ms = u32::try_from(at.saturating_duration_since(self.start).as_millis()).unwrap_or(u32::MAX);
        self.this().timing.first_byte_ms.get_or_insert(ms);
    }

    pub fn upstream_end(&mut self) {
        let now = millis(self.start);
        self.this().timing.upstream_end_ms.get_or_insert(now);
    }

    pub fn complete(&mut self, at: Option<u32>) {
        self.complete = at.or_else(|| Some(millis(self.start)));
    }

    /// 刚交出一段响应，后面不会再有内容。再交一段就往后挪。
    fn handed_last(&mut self) {
        let now = millis(self.start);
        self.handed = Some(now);
        self.flight.handed(now);
    }

    /// 流到头、失败或取消。已经交完最后一段的不动。
    fn closed(&mut self) {
        let start = self.start;
        self.handed.get_or_insert_with(|| millis(start));
    }

    /// 首个有效内容、首段正文交给了客户端。
    fn delivered(&mut self, [content, text]: [bool; 2]) {
        let now = millis(self.start);
        let record = self.record.as_deref_mut().expect("record is only taken in drop");
        if !record.req.stream {
            return;
        }
        if content && record.ttft_ms.is_none() {
            record.ttft_ms = Some(now);
            self.flight.first(now);
        }
        if text {
            record.first_text_ms.get_or_insert(now);
        }
    }

    /// 保留非流正文的计费用标记。
    pub fn first_body(&mut self) {
        let elapsed = millis(self.start);
        self.this().ttft_ms.get_or_insert(elapsed);
    }

    /// 交互流的一段。来过增量就留计费用的标记，空增量不算首字。
    pub(super) fn stepped(&mut self, delta: bool, output: Output) {
        let now = millis(self.start);
        let this = self.this();
        if delta {
            this.ttft_ms.get_or_insert(now);
        }
        if output.any() {
            this.timing.first_content_ms.get_or_insert(now);
        }
        // 后台任务的用量查到结束时再补，不估。查询没有 `interaction`，也不算。
        if this.interaction.as_ref().is_some_and(|report| !report.background) {
            this.received = this.received.saturating_add(output.bytes);
        }
        self.reached[0] |= output.any() || output.call;
        self.reached[1] |= output.text;
    }

    fn observe(&mut self, chunk: &Bytes, each: impl FnMut(&Event<'_>)) -> Option<usize> {
        let tap = self.tap.as_mut()?;
        let whole = tap.feed_events(chunk, each);
        let progress = tap.progress();
        let ended = tap.ended() || tap.failed().is_some();
        self.reached[0] |= progress.blocks != 0 || progress.call;
        self.reached[1] |= progress.text;
        if progress.blocks != 0 || ended {
            let now = millis(self.start);
            let timing = &mut self.this().timing;
            if ended {
                timing.upstream_end_ms.get_or_insert(now);
            }
            if progress.blocks != 0 {
                let first = timing.first_content_ms.is_none();
                timing.first_content_ms.get_or_insert(now);
                timing.last_output_ms = Some(now);
                if progress.text {
                    timing.first_text_ms.get_or_insert(now);
                }
                if first {
                    self.this().ttft_ms = Some(now);
                }
            }
        }
        Some(whole)
    }

    fn keep_stream(&mut self) {
        if let Some(tap) = self.tap.take() {
            self.this().timing.unknown_event = tap.unknown().map(Into::into);
            self.this().received = tap.received();
            self.keep(tap.into_events());
        }
    }

    pub fn keep(&mut self, (events, partial): (Vec<Bytes>, bool)) {
        let this = self.this();
        this.events = events;
        this.partial = partial;
    }

    /// 上游的响应头，或者流内事件带来的头。出错表示请求必须失败（R01），前提是还没有提交。
    pub fn upstream_headers(&mut self, headers: &HeaderMap, in_stream: bool) -> Result<(), Said> {
        let Some(live) = &self.live else { return Ok(()) };
        if in_stream || !(200..300).contains(&self.record.as_ref().map_or(0, |r| last_status(r))) {
            self.app.pool.observe(&live.pick.account, headers);
        }
        self.with_attempt(|record, attempt| record.plugins.head(attempt, last_status(record), headers, in_stream))
            .unwrap_or(Ok(()))
            .map_err(Into::into)
    }

    fn with_attempt<T>(&self, call: impl FnOnce(&RequestRecord, &AttemptState<'_>) -> T) -> Option<T> {
        let record = self.record.as_deref()?;
        let this = record.tries.last()?;
        let attempt = AttemptState {
            req: &record.req,
            seq: this.seq,
            protocol: this.protocol,
            channel: this.channel_id,
            account: this.account_id,
            model: &this.model_sent,
        };
        Some(call(record, &attempt))
    }

    /// 上游给出了可用的响应。
    pub fn succeed(&mut self, headers: &HeaderMap) {
        let Some(live) = &self.live else { return };
        let Some(job) = self.job(&live.pick) else { return };
        self.app.pool.succeed(&live.pick.account, &live.pick.gate, &job, headers);
    }

    /// 最近一次尝试在账号和地址上算哪一格。
    fn job(&self, pick: &Pick) -> Option<Job<'_>> {
        let record = self.record.as_deref()?;
        let this = record.tries.last()?;
        Some(Job { model: &this.model_sent, op: op_of(&record.req, pick.protocol), login: record.req.login })
    }

    /// 能不能马上再发给它。地址正被别的请求试探时不能。
    pub fn enter(&self, pick: &Pick) -> bool {
        self.job(pick).is_none_or(|job| pick.gate.enter(&job, crate::now_ms()))
    }

    /// 请求自己的错和还能就地修好的，不算账号的错。
    pub fn punish(&mut self, decision: &Decision) {
        let harmless = decision.scope == Scope::None
            && matches!(
                decision.next,
                Next::Stop | Next::Retry | Next::StripOnce | Next::RefreshOnce | Next::CompactOnce
            );
        let guessed = decision.rule != 31 && decision.scope != Scope::None && decision.until_ms.is_none();
        let last = self.record.as_deref().and_then(|r| r.tries.last()).map(|t| (t.status, t.started_ms));
        let Some((status, started_ms)) = last else { return };
        // 连不上和明说服务不了的，错不在请求，不限次数。
        let counted = guessed && decision.rule != 10 && !rules::unavailable(decision.rule, status);
        if harmless || counted && self.guesses >= MAX_GUESSES {
            return;
        }
        self.guesses += u8::from(counted);
        let Some(live) = &self.live else { return };
        let Some(job) = self.job(&live.pick) else { return };
        self.app.pool.punish(&live.pick.account, &live.pick.gate, &job, decision, started_ms);
    }

    /// 当前这次尝试结束，每次尝试只有第一次调用有效。返回归还的候选。
    pub fn end(&mut self, outcome: u8, rule: u8) -> Option<Pick> {
        let live = self.live.take()?;
        self.keep_stream();
        let committed = self.committed;
        let now = millis(self.start);
        let this = self.this();
        this.rule = rule;
        if matches!(outcome, outcome::CANCELED | outcome::ERROR) && this.error.is_none() {
            this.error = Some(Said::rule(rule));
        }
        this.timing.cleanup_ms = Some(now);
        let stopped = this.timing.upstream_end_ms.unwrap_or(now);
        this.duration_ms = stopped.saturating_sub(this.timing.sent_ms.unwrap_or(live.began_ms));
        let took_ms = this.duration_ms;
        // 用户中途按停的，上游已经建好了缓存。数 token 走单独的限流，不说明这个账号能用。
        if outcome == outcome::OK && let Some(success) = &self.upstream_success {
            success();
        }
        let served = outcome == outcome::OK || outcome == outcome::CANCELED && committed;
        if let Some(record) = self.record.as_deref().filter(|_| served)
            && matches!(record.req.operation, operation::GENERATE | operation::COMPACT)
        {
            self.app.pool.sticky().bind(&record.req, live.pick.account.id, took_ms);
        }
        Some(live.pick)
    }

    /// 给客户端的报错用哪种语言。
    pub fn language(&self) -> String {
        self.app.config().language.clone()
    }

    /// 给客户端看的文字里不能有任何凭据。
    pub fn masked(&mut self, text: String) -> String {
        self.masked_text(text, MAX_ERROR)
    }

    pub fn masked_text(&mut self, text: String, max: usize) -> String {
        let app = self.app.clone();
        let record = self.record();
        let known = Known::new(&app.secrets, [&record.req.headers, &record.credentials])
            .with_values(record.error_identifiers.as_deref().unwrap_or_default());
        redact::text(text, &known, max)
    }
}

fn last_status(record: &RequestRecord) -> u16 {
    record.tries.last().map_or(0, |t| t.status)
}

impl Drop for Log {
    fn drop(&mut self) {
        self.end(outcome::CANCELED, 0);
        self.app.flights.end(self.flight.id);
        if self.skip_record {
            return;
        }
        let Some(mut record) = self.record.take() else { return };
        let now = millis(self.start);
        record.duration_ms = self.complete.unwrap_or(now);
        record.total_ms = self.handed.unwrap_or(now);
        if self.early() {
            record.status = 200;
            record.res_headers = early_headers();
            record.early_headers = true;
        }
        if !record.body_rules.is_empty() && !record.error_body.is_empty() {
            record.error_body = Bytes::new();
            record.error.get_or_insert_with(|| Said::new("attempt.private_error"));
        }
        if record.error_body.is_empty() && record.error.is_none() {
            record.error_identifiers = None;
        }
        // 在客户端拿到结果之前记好，它紧接着重发时才认得出。
        // 流式已经交出过内容才断的不算，和旧库搬迁一个口径。
        if crate::store::failed(record.status, record.outcome) && record.ttft_ms.is_none()
            && let (Some(model), Some(upload)) = (self.asked.take(), &self.upload)
        {
            self.app.resends.failed(&record.req, model, self.hashed.or_else(|| resends::hash(upload)));
        }
        let last = Submission { app: self.app.clone(), record: Some(record) };
        // hyper 先丢掉正文，再把最后一块写出去。交记录要唤醒写线程，放到另一个任务里，不挡那一块。
        if let Ok(runtime) = Handle::try_current() {
            runtime.spawn(async move { drop(last) });
        }
    }
}

/// 在 Drop 里交，这样运行时正在关闭、任务没机会跑时也不会丢。
struct Submission {
    app: Arc<App>,
    record: Option<Box<RequestRecord>>,
}

impl Drop for Submission {
    fn drop(&mut self) {
        let Some(mut record) = self.record.take() else { return };
        // 切片会拖住整个读缓冲，排队之前换成自己的内存。
        for kept in record.tries.iter_mut().filter(|t| t.interaction.is_none()).flat_map(|t| &mut t.events) {
            *kept = Bytes::copy_from_slice(kept);
        }
        self.app.store.submit(*record);
    }
}

/// 上游的字节怎么变成客户端的字节。
pub enum Pipe {
    Direct,
    Convert(Box<Convert>),
}

pub struct Convert {
    conversion: Conversion,
    /// 出过错的转换不能再用。
    broken: bool,
    /// 有它就能在转换出错之后改发原文：两边协议相同，插件又允许跳过。
    fallback: Option<Converter>,
}

impl Convert {
    pub fn new(conversion: Conversion, fallback: Option<Converter>) -> Convert {
        Convert { conversion, broken: false, fallback }
    }

    fn event(&mut self, kind: u8, data: &[u8], out: &mut VecDeque<Bytes>) -> Result<(), Said> {
        let mut pieces = Vec::new();
        let done = translate(&mut self.conversion, &mut self.broken, &self.fallback, (kind, "", data), &mut pieces);
        out.extend(pieces);
        done
    }

}

fn mask_ai_sdk_error(piece: Bytes, log: &mut Log) -> Result<Bytes, Said> {
    let Some(data) = piece.strip_prefix(b"data: ").filter(|data| {
        data.starts_with(b"{\"errorText\":") || data.starts_with(b"{\"type\":\"error\",")
    }) else { return Ok(piece) };
    #[derive(serde::Deserialize)]
    struct ErrorEvent {
        #[serde(rename = "errorText")]
        message: String,
    }
    let error: ErrorEvent = serde_json::from_slice(data)
        .map_err(|error| Said::new("error.detail").with("detail", error.to_string()))?;
    Ok(ai_sdk_error(&log.masked_text(error.message, usize::MAX)))
}

fn ai_sdk_error(message: &str) -> Bytes {
    format!("data: {}\n\n", json!({"type": "error", "errorText": message})).into()
}

/// 转换一个事件。出错之后能改发原文就改发原文。
fn translate(
    conversion: &mut Conversion,
    broken: &mut bool,
    fallback: &Option<Converter>,
    (kind, name, data): (u8, &str, &[u8]),
    out: &mut Vec<Bytes>,
) -> Result<(), Said> {
    if !*broken {
        let Err(why) = conversion.event(kind, name, data, out) else { return Ok(()) };
        *broken = true;
        let Some(plugin) = fallback.as_ref().filter(|_| kind != event::CUT) else { return Err(why.into()) };
        plugin.complain(&why);
    } else if fallback.is_none() || kind == event::CUT {
        return Err(Said::new("attempt.convert_stopped"));
    }
    match kind {
        event::SSE => {
            if !name.is_empty() {
                out.push(format!("event: {name}\n").into());
            }
            for line in data.split(|b| *b == b'\n') {
                out.push([b"data: ", line, b"\n"].concat().into());
            }
            out.push(Bytes::from_static(b"\n"));
        }
        event::BODY => out.push(Bytes::copy_from_slice(data)),
        _ => {}
    }
    Ok(())
}

/// 回答从哪里读。
pub enum Source {
    Http(Incoming),
    Decoded(Box<Decoded>),
    Socket(Box<ws::Live>),
}

impl Source {
    /// 上游 HTTP 连接上的正文，解压的取里面那层。
    fn into_http(self) -> Option<Incoming> {
        match self {
            Source::Http(body) => Some(body),
            Source::Decoded(body) => body.into_body().into_http(),
            Source::Socket(_) => None,
        }
    }
}

impl HttpBody for Source {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        match self.get_mut() {
            Source::Http(body) => Pin::new(body).poll_frame(cx).map_err(io::Error::other),
            Source::Decoded(body) => body.poll_frame(cx),
            Source::Socket(live) => Pin::new(&mut **live).poll_frame(cx),
        }
    }
}

/// 上游的一个响应，可能还没收完。
pub struct Answer {
    pub head: Parts,
    /// 已经收到、还没给客户端的。
    pub ready: VecDeque<Bytes>,
    /// `None` 表示收完了，或者不再读了。
    pub source: Option<Source>,
    pub pipe: Pipe,
    pub interactions: Option<Box<Events>>,
    pub interaction_body: Option<BytesMut>,
    pub sse: bool,
    /// 失败时留给日志的正文，至多 64 KiB。
    pub error: Bytes,
    pub error_cut: bool,
    /// 还没收完的事件。扣着它，断流时客户端手里就没有半截的数据。
    tail: Vec<Bytes>,
    tail_bytes: usize,
    /// 有一个事件只交出去了一半。
    torn: bool,
    bad_frame: bool,
    pub publish: Option<Publish>,
    pub preamble: bool,
    in_comment: bool,
    /// 回给客户端前要还原工具名前缀时这里有状态。
    pub restore: Option<Restore>,
    catalog: Option<catalog::Metadata>,
    /// 直通时，`ready` 里第几块带着首个有效内容、首段正文，从 1 数，0 是没有。
    marks: [usize; 2],
    /// 转换过的看写出去的流。找到首段正文就不用了。
    outgoing: Option<Box<Tap>>,
}

impl Answer {
    pub fn new(head: Parts, source: Source, pipe: Pipe) -> Answer {
        Answer {
            head,
            ready: VecDeque::new(),
            source: Some(source),
            pipe,
            interactions: None,
            interaction_body: None,
            sse: false,
            error: Bytes::new(),
            error_cut: false,
            tail: Vec::new(),
            tail_bytes: 0,
            torn: false,
            bad_frame: false,
            publish: None,
            preamble: true,
            in_comment: false,
            restore: None,
            catalog: None,
            marks: [0; 2],
            outgoing: None,
        }
    }

    pub fn watch_catalog(&mut self, account: Arc<Account>, model: String) {
        let catalog = catalog::Metadata { account, model };
        for name in ["x-models-etag", "x-model-etag"] {
            if let Some(tag) = self.head.headers.remove(name) && let Ok(value) = tag.to_str() {
                catalog.observe(name, value);
            }
        }
        self.catalog = Some(catalog);
    }

    pub fn rewrites_body(&self) -> bool {
        self.restore.is_some() || self.catalog.is_some()
    }

    pub fn clean_catalog_body(&mut self) {
        let Some(catalog) = &self.catalog else { return };
        let chunks = self.ready.make_contiguous();
        let replacement = match chunks {
            [] => None,
            [only] => catalog.json(only),
            many => catalog.json(&many.concat()),
        };
        if let Some(new) = replacement {
            self.replace(new.into());
            self.head.headers.remove(CONTENT_LENGTH);
        }
    }

    /// 要交的内容整个换成一段。
    pub fn replace(&mut self, body: Bytes) {
        self.ready = [body].into();
        self.marks = self.marks.map(|at| at.min(1));
    }

    /// `before` 之后新收到的首个内容，就在刚放进 `ready` 的最后一块里。
    fn mark(&mut self, before: [bool; 2], log: &Log) {
        for ((mark, before), now) in self.marks.iter_mut().zip(before).zip(log.reached) {
            if now && !before {
                *mark = self.ready.len();
            }
        }
    }

    /// 取下一块交给客户端，带着首个内容的顺便记时。直通 O(1)，转换过的 O(块长)，找到首段正文为止。
    fn next(&mut self, log: &mut Log) -> Option<Bytes> {
        let chunk = self.ready.pop_front()?;
        let mut found = self.marks.map(|at| at == 1);
        self.marks = self.marks.map(|at| at.saturating_sub(1));
        if let Some(tap) = &mut self.outgoing {
            tap.feed(&chunk);
            let progress = tap.progress();
            found = [progress.blocks != 0 || progress.call, progress.text];
            if progress.text {
                self.outgoing = None;
            }
        }
        if found != [false; 2] {
            log.delivered(found);
        }
        Some(chunk)
    }

    /// 只吃流开头的注释和空行。首个字段即使只到了一个字节也原样留给 SSE 解析器。
    pub fn strip_comments(&mut self, chunk: &mut Bytes) {
        let mut at = 0;
        while at < chunk.len() {
            if !self.in_comment {
                match chunk[at] {
                    b'\r' | b'\n' => {
                        at += 1;
                        continue;
                    }
                    b':' => self.in_comment = true,
                    _ => {
                        self.preamble = false;
                        break;
                    }
                }
            }
            let Some(end) = memchr::memchr(b'\n', &chunk[at..]) else {
                *chunk = Bytes::new();
                return;
            };
            at += end + 1;
            self.in_comment = false;
        }
        *chunk = chunk.slice(at..);
    }

    pub fn feed(&mut self, chunk: Bytes, log: &mut Log) -> Result<(), Said> {
        let before = log.reached;
        let whole = self.inspect(&chunk, log)?;
        // WebSocket 不会自己收尾，终止事件由旁路认。
        if let (Some(Source::Socket(live)), Some(tap)) = (&mut self.source, &log.tap)
            && (tap.ended() || tap.failed().is_some())
        {
            // 没说完就停的回答，连接不再用。
            live.over(tap.failed().is_none() && !tap.incomplete());
        }
        if matches!(self.pipe, Pipe::Direct) {
            let chunk = if self.interactions.as_ref().is_some_and(|events| events.terminal.is_some())
                || log.tap.as_ref().is_some_and(|tap| tap.ended() || tap.failed().is_some())
            {
                chunk.slice(..whole)
            } else {
                chunk
            };
            self.pass(chunk, whole);
            self.mark(before, log);
            if whole != 0
                && self.interactions.as_ref().is_some_and(|events| matches!(events.terminal, Some(Terminal::Failed(_))))
            {
                self.mask_interaction_error(log);
            }
        }
        Ok(())
    }

    fn inspect(&mut self, chunk: &Bytes, log: &mut Log) -> Result<usize, Said> {
        if let Some(events) = &mut self.interactions {
            let whole = events.feed(chunk, log)?;
            let pending = if whole == 0 { self.tail_bytes + chunk.len() } else { chunk.len() - whole };
            if events.terminal.is_none() && pending > MAX_TAIL {
                return Err(Said::new("error.session_response_limit"));
            }
            return Ok(whole);
        }
        if let Some(body) = &mut self.interaction_body {
            if chunk.len() <= MAX_EVENT - body.len() {
                body.extend_from_slice(chunk);
            } else {
                self.interaction_body = None;
                log.this().partial = true;
            }
        }
        let mut pieces = Vec::new();
        let mut result = Ok(());
        let restore = &self.restore;
        let catalog = &self.catalog;
        let pipe = &mut self.pipe;
        let publish = &mut self.publish;
        let Some(whole) = log.observe(chunk, |frame| {
            if result.is_ok() && type_of(frame.name, frame.data) == b"response.completed"
                && let Some(writer) = publish.as_mut()
            {
                writer.response(member(frame.data, "response").unwrap_or_default(), true);
            }
            if result.is_ok() && let Pipe::Convert(convert) = &mut *pipe {
                let name = std::str::from_utf8(frame.name)
                    .map_err(|error| Said::new("error.detail").with("detail", error.to_string()));
                let cleaned = catalog.as_ref().and_then(|meta| meta.json(frame.data));
                let data = cleaned.as_deref().unwrap_or(frame.data);
                let restored = restore.as_ref().and_then(|names| names.json(data));
                result = name.and_then(|name| {
                    translate(&mut convert.conversion, &mut convert.broken, &convert.fallback,
                        (event::SSE, name, restored.as_deref().unwrap_or(data)), &mut pieces)
                });
            }
        }) else {
            if !chunk.is_empty() {
                log.first_body();
            }
            return Ok(chunk.len());
        };
        let tap = log.tap.as_ref().expect("observe found an event tap");
        if tap.oversized() {
            self.bad_frame = true;
            return Err(Said::new("error.detail").with("detail", "An upstream SSE event exceeds 8 MiB"));
        }
        if tap.invalid_terminal() {
            self.bad_frame = true;
            return Err(Said::new("attempt.invalid_terminal"));
        }
        if let Pipe::Convert(convert) = &mut self.pipe
            && log.record().req.path == "/ai-sdk"
        {
            let masked = pieces.into_iter().try_for_each(|piece| {
                self.ready.push_back(mask_ai_sdk_error(piece, log)?);
                Ok(())
            });
            result = result.and(masked).inspect_err(|_| convert.broken = true);
        } else {
            self.ready.extend(pieces);
        }
        if self.rewrites_body() && matches!(self.pipe, Pipe::Direct)
            && (if whole == 0 { self.tail_bytes + chunk.len() } else { chunk.len() - whole }) > MAX_WIRE_EVENT
        {
            return Err(Said::new("attempt.whole_reply_large"));
        }
        self.bad_frame |= result.is_err();
        result.map(|()| whole)
    }

    /// 交出前 `whole` 个字节，剩下的等收完整个事件。无需改名时不复制。
    fn pass(&mut self, mut chunk: Bytes, whole: usize) {
        if whole > 0 {
            self.torn = false;
            let mut complete = chunk.split_to(whole);
            if self.rewrites_body() {
                if self.tail_bytes != 0 {
                    self.tail.push(complete);
                    complete = self.tail.concat().into();
                    self.tail.clear();
                    self.tail_bytes = 0;
                }
                if let Some(new) = self.catalog.as_ref().and_then(|meta| meta.events(&complete)) {
                    complete = new.into();
                }
                if let Some(new) = self.restore.as_ref().and_then(|restore| restore.events(&complete)) {
                    complete = new.into();
                }
            } else {
                self.flush();
            }
            self.ready.push_back(complete);
        }
        if chunk.is_empty() {
            return;
        }
        self.tail_bytes += chunk.len();
        self.tail.push(chunk);
        if self.interactions.is_none() && !self.rewrites_body() && (self.torn || self.tail_bytes > MAX_TAIL) {
            self.flush();
            self.torn = true;
        }
    }

    /// 扣着的字节原样交出去。
    pub fn flush(&mut self) {
        self.ready.extend(self.tail.drain(..));
        self.tail_bytes = 0;
    }

    /// 上游的错误里可能带着我们的密钥，交给客户端之前遮住。没有就一个字节都不动。
    pub fn mask(&mut self, secrets: &Secrets) {
        let whole = self.ready.make_contiguous().concat();
        let text = String::from_utf8_lossy(&whole);
        if secrets.found_in(&text) {
            let shown = secrets.mask(text.into_owned());
            self.replace(shown.into());
            self.head.headers.remove(CONTENT_LENGTH);
        }
    }

    fn mask_interaction_error(&mut self, log: &mut Log) {
        let raw = self.ready.make_contiguous().concat();
        let shown = log.masked_text(String::from_utf8_lossy(&raw).into_owned(), usize::MAX);
        self.replace(shown.into());
    }

    /// 已经收到、还没给客户端的开头几百字节，报错时用。
    pub fn heard(&self) -> Vec<u8> {
        self.ready.iter().chain(&self.tail).flat_map(|chunk| chunk.iter().copied()).take(MAX_ERROR).collect()
    }

    /// 上游关了流。最后一个事件没有空行收尾，但内容完整，就照样算数。返回有没有这样的事件。
    pub fn last_event(&mut self, log: &mut Log) -> Result<bool, Said> {
        if !log.tap.as_ref().is_some_and(Tap::unclosed)
            && !self.interactions.as_ref().is_some_and(|events| events.terminal.is_none() && events.unclosed())
        {
            return Ok(false);
        }
        let blank = Bytes::from_static(b"\n\n");
        if self.interactions.is_some() {
            self.feed(blank, log)?;
        } else {
            let before = log.reached;
            let whole = self.inspect(&blank, log)?;
            if matches!(self.pipe, Pipe::Direct) {
                self.pass(blank.slice(..whole), whole);
                self.mark(before, log);
            }
        }
        Ok(true)
    }

    /// 非流式正文收完了，整个交给转换器。
    pub fn convert_body(&mut self) -> Result<(), Said> {
        if self.restore.is_none() && matches!(self.pipe, Pipe::Direct) {
            return Ok(());
        }
        let mut body = self.ready.make_contiguous().concat();
        if let Some(new) = self.restore.take().and_then(|names| names.json(&body)) {
            body = new;
        }
        self.ready.clear();
        if let Pipe::Convert(convert) = &mut self.pipe {
            return convert.event(event::BODY, &body, &mut self.ready);
        }
        self.ready.push_back(body.into());
        Ok(())
    }

    pub fn publish_body(&mut self) {
        let Some(publish) = self.publish.as_mut() else { return };
        match self.ready.make_contiguous() {
            [] => {}
            [body] => publish.response(body, false),
            chunks => publish.response(&chunks.concat(), false),
        }
    }

    pub fn publish_references(&mut self) {
        if let Some(publish) = self.publish.take() {
            publish.commit();
        }
    }

    /// 上游正常结束：直通的把剩下的原样交出，转换的由插件收尾。
    pub fn end(&mut self) -> Result<(), Said> {
        match &mut self.pipe {
            Pipe::Convert(convert) => convert.event(event::END, &[], &mut self.ready),
            Pipe::Direct => {
                self.flush();
                Ok(())
            }
        }
    }

    pub fn take_losses(&mut self) -> Vec<Box<str>> {
        match std::mem::replace(&mut self.pipe, Pipe::Direct) {
            Pipe::Convert(convert) => convert.conversion.losses(),
            Pipe::Direct => Vec::new(),
        }
    }
}

/// 该协议原生的流内错误事件。绝不补假的结束。
pub fn cut_event(protocol: Protocol, message: &str) -> Bytes {
    let text = match protocol {
        Protocol::Messages => format!(
            "event: error\ndata: {}\n\n",
            json!({"type": "error", "error": {"type": "api_error", "message": message}})
        ),
        Protocol::Responses => format!(
            "event: response.failed\ndata: {}\n\n",
            json!({"type": "response.failed", "response": {"object": "response", "status": "failed", "output": [],
                   "error": {"code": "server_error", "message": message}}})
        ),
        Protocol::Chat => format!(
            "data: {}\n\n",
            json!({"error": {"message": message, "type": "server_error", "param": null, "code": "upstream_cut"}})
        ),
        Protocol::Gemini => {
            format!("data: {}\n\n", json!({"error": {"code": 502, "message": message, "status": "UNAVAILABLE"}}))
        }
    };
    text.into()
}

pub fn early_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers
}

pub fn ping(protocol: Protocol, client: u8, opened: bool) -> Bytes {
    Bytes::from_static(match protocol {
        Protocol::Messages => b"event: ping\ndata: {\"type\":\"ping\"}\n\n",
        // Codex 只认事件。其他 Responses 客户端在 response.created 之前只能收注释。
        Protocol::Responses if opened || client == agent::CODEX => b"data: {\"type\":\"keepalive\"}\n\n",
        _ => b": keepalive\n\n",
    })
}

/// 提交之后的响应正文。
pub struct Relay {
    log: Log,
    answer: Answer,
    /// 正在把攒下的一批交出去。
    emitting: bool,
    returned_at: Option<Instant>,
    gathered: usize,
    /// 攒着的时候，上游接连几次说没有。
    asked: u8,
    /// 上游最近一次来字节，和客户端最近一次收到字节。
    heard: Instant,
    spoke: Instant,
    linger: Option<Instant>,
    /// 上游这么久没有新字节，就当流断了。
    idle: Duration,
    keepalive: Duration,
    timer: Option<Pin<Box<Sleep>>>,
    broken: Option<io::Error>,
    /// 客户端已经拿到过正文，Responses 的流里也就有了 `response.created`。
    opened: bool,
    shutdown: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl Relay {
    pub fn new(mut log: Log, mut answer: Answer, keepalive: Duration) -> Relay {
        let now = Instant::now();
        log.committed = true;
        if answer.sse && matches!(answer.pipe, Pipe::Convert(_)) {
            let req = &log.record().req;
            answer.outgoing = Some(Box::new(Tap::outgoing(req.protocol, Api::of(&req.path))));
        }
        let idle = log.stream_timeout();
        let mut relay = Relay {
            log,
            answer,
            emitting: true,
            returned_at: None,
            gathered: 0,
            asked: 0,
            heard: now,
            spoke: now,
            linger: None,
            idle,
            keepalive,
            timer: None,
            broken: None,
            opened: false,
            shutdown: None,
        };
        relay.watch();
        relay
    }

    pub fn stop_on(&mut self, mut stopped: tokio::sync::watch::Receiver<bool>) {
        self.shutdown = Some(Box::pin(async move {
            let _closed = stopped.changed().await;
        }));
    }

    pub fn poll_frame(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        if let Some(at) = self.returned_at.take() {
            self.heard = self.heard + at.elapsed();
            self.timer = None;
        }
        if self.answer.source.is_some()
            && self.shutdown.as_mut().is_some_and(|stop| stop.as_mut().poll(cx).is_ready())
        {
            self.shutdown = None;
            self.interrupt(Said::new("attempt.shutting_down"), Lost::Local);
        }
        loop {
            if self.answer.source.is_some() && self.linger.is_some_and(|until| Instant::now() >= until) {
                self.finish();
            }
            if self.emitting || self.answer.source.is_none() {
                if let Some(chunk) = self.answer.next(&mut self.log) {
                    // 结束事件之后只剩等上游关流，不算进总用时。
                    if self.linger.is_some() || self.is_end_stream() {
                        self.log.handed_last();
                    }
                    if !self.opened && matches!(self.answer.pipe, Pipe::Convert(_)) {
                        self.opened = chunk.starts_with(b"event: response.created\n");
                    }
                    self.returned_at = Some(Instant::now());
                    return Poll::Ready(Some(Ok(Frame::data(chunk))));
                }
                self.emitting = false;
                self.gathered = 0;
            }
            let Some(source) = &mut self.answer.source else {
                self.log.closed();
                return Poll::Ready(self.broken.take().map(Err));
            };
            match Pin::new(source).poll_frame(cx) {
                Poll::Ready(Some(Ok(frame))) => {
                    let Ok(chunk) = frame.into_data() else { continue };
                    self.take(chunk);
                    // 上游一次发来的几块要一次写出去。让连接任务先跑一轮，看后面还有没有；没有就马上发，不等时间。
                    let full = self.answer.ready.len() >= BATCH || self.gathered >= BATCH_BYTES;
                    if !full && self.answer.source.is_some() {
                        cx.waker().wake_by_ref();
                        return Poll::Pending;
                    }
                    self.emit();
                }
                Poll::Ready(Some(Err(e))) => {
                    let detail = self.log.masked(e.to_string());
                    self.cut(Said::new("attempt.stream_broken").with("detail", detail))
                }
                Poll::Ready(None) => {
                    self.log.upstream_end();
                    self.finish();
                }
                Poll::Pending if !self.answer.ready.is_empty() => {
                    self.asked += 1;
                    if self.asked < ASKS {
                        cx.waker().wake_by_ref();
                        return Poll::Pending;
                    }
                    self.emit();
                }
                Poll::Pending => {
                    if self.wait(cx).is_pending() {
                        return Poll::Pending;
                    }
                }
            }
        }
    }

    fn emit(&mut self) {
        self.spoke = self.spoke.max(self.heard);
        self.emitting = true;
        self.asked = 0;
    }

    fn take(&mut self, chunk: Bytes) {
        self.heard = Instant::now();
        if !chunk.is_empty() {
            self.log.first_byte(self.heard);
        }
        self.gathered += chunk.len();
        self.log.flight.received(chunk.len());
        self.asked = 0;
        if let Err(reason) = self.answer.feed(chunk, &mut self.log) {
            return self.cut(reason);
        }
        self.watch();
    }

    /// 看旁路有没有新发现。
    fn watch(&mut self) {
        if self.linger.is_none()
            && let Some(terminal) = self.answer.interactions.as_ref().and_then(|events| events.terminal.as_ref())
        {
            if matches!(terminal, Terminal::Complete) {
                let headers = self.log.this().res_headers.clone();
                self.log.succeed(&headers);
            }
            self.linger = Some(Instant::now() + LINGER);
            self.timer = None;
        }
        let Some(tap) = &mut self.log.tap else { return };
        if matches!(self.answer.pipe, Pipe::Direct) {
            self.opened |= tap.created();
        }
        let over = tap.ended() || tap.failed().is_some();
        // 已经提交，插件报错也挽回不了这个请求。错误记在插件自己的账上。
        if let Some(headers) = tap.take_headers() {
            if let Err(reason) = self.log.upstream_headers(&headers, true) {
                log::warn!("流已提交，响应头插件报错：{}", reason.text(&self.log.language()));
            }
        }
        if over && self.linger.is_none() {
            self.linger = Some(Instant::now() + LINGER);
            self.timer = None;
        }
    }

    /// 上游没有新字节。返回 Ready 表示状态变了，再看一遍。
    fn wait(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        loop {
            let keeping = self.answer.sse && !self.keepalive.is_zero() && matches!(self.answer.pipe, Pipe::Convert(_));
            let silent = self.linger.or_else(|| (!self.idle.is_zero()).then(|| self.heard + self.idle));
            let ping = keeping.then(|| self.spoke + self.keepalive);
            let Some(next) = silent.into_iter().chain(ping).min() else { return Poll::Pending };
            let timer = self.timer.get_or_insert_with(|| Box::pin(sleep_until(next)));
            if timer.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            let now = Instant::now();
            if now < next {
                timer.as_mut().reset(next);
                continue;
            }
            self.timer = None;
            if self.linger.is_some() {
                self.finish();
            } else if silent.is_some_and(|at| now >= at) {
                self.cut(Said::new("attempt.silent").with("seconds", self.idle.as_secs()));
            } else {
                self.spoke = now;
                self.ping();
            }
            return Poll::Ready(());
        }
    }

    /// 给客户端补一个保活。
    fn ping(&mut self) {
        // 半个事件已经交出去时插话会拼坏它。
        if self.answer.torn {
            return;
        }
        let req = &self.log.record().req;
        self.answer.ready.push_back(ping(req.protocol, req.agent, self.opened));
    }

    /// 此接口的 SSE 流需要收到结束事件。
    fn marked(&self) -> bool {
        let path = self.log.record.as_deref().map_or("", |r| &r.req.path);
        matches!(self.upstream(), Protocol::Messages | Protocol::Responses)
            || generates(path)
            || matches!(Api::of(path), Some(Api::Completion | Api::ImageEdit | Api::Transcription | Api::Speech | Api::AiSdk))
    }

    /// 这个协议的流是不是已经说完。
    fn done(&self) -> bool {
        if self.answer.bad_frame {
            return false;
        }
        if let Some(events) = &self.answer.interactions {
            return matches!(events.terminal, Some(Terminal::Complete));
        }
        let Some(tap) = &self.log.tap else { return false };
        let strict = matches!(self.upstream(), Protocol::Messages | Protocol::Responses);
        tap.ended() || !strict && tap.finished()
    }

    fn upstream(&self) -> Protocol {
        self.log.record.as_deref().and_then(|r| r.tries.last()).map_or(Protocol::Chat, |t| t.protocol)
    }

    /// 上游关了流。
    fn finish(&mut self) {
        if let Err(e) = self.answer.last_event(&mut self.log) {
            return self.cut(e);
        }
        if let Some(events) = &self.answer.interactions {
            if events.terminal.is_none() {
                return self.cut(Said::new("attempt.unfinished"));
            }
            self.watch();
        }
        if self.failed_inside() {
            return;
        }
        // 只缺 `[DONE]` 的中转很多，说过停下的原因就算说完。两样都没有，客户端分不清是断了还是答完了。
        if self.log.tap.is_some() && !self.done() && self.marked() {
            return self.cut(Said::new("attempt.unfinished"));
        }
        self.answer.source = None;
        match self.answer.end() {
            Ok(()) => self.settle(outcome::OK, 0, None),
            Err(e) => self.cut(e),
        }
    }

    /// 上游自己在流里报了错。原文已经给了客户端。
    fn failed_inside(&mut self) -> bool {
        if self.answer.bad_frame {
            return false;
        }
        if let Some(terminal) = self.answer.interactions.as_ref().and_then(|events| events.terminal.as_ref()) {
            let (outcome, rule, why) = match terminal {
                Terminal::Complete => return false,
                Terminal::Failed(error) => {
                    let decision = self.log.rejection(error);
                    self.log.punish(&decision);
                    self.log.record().error_body = self.log.masked_text(
                        String::from_utf8_lossy(error).into_owned(), usize::MAX).into();
                    (outcome::INCOMPLETE, decision.rule, None)
                }
                Terminal::Canceled => (outcome::CANCELED, 0, None),
                Terminal::Incomplete => (outcome::INCOMPLETE, 0, Some(Said::new("attempt.session_incomplete"))),
            };
            self.answer.source = None;
            self.settle(outcome, rule, why);
            return true;
        }
        let Some(error) = self.log.tap.as_ref().and_then(Tap::failed).cloned() else { return false };
        if matches!(&self.answer.pipe, Pipe::Convert(c) if c.broken && c.fallback.is_none()) {
            return false;
        }
        self.answer.source = None;
        self.answer.flush();
        let decision = self.log.rejection(&error);
        self.log.punish(&decision);
        self.log.this().error = Some(rules::message(&error).map_or_else(
            || Said::new("attempt.stream_error"),
            |detail| Said::new("error.detail").with("detail", detail),
        ));
        self.log.record().error_body = error;
        self.settle(outcome::INCOMPLETE, decision.rule, None);
        true
    }

    fn cut(&mut self, reason: Said) {
        self.interrupt(reason, Lost::Committed);
    }

    fn interrupt(&mut self, mut reason: Said, lost: Lost) {
        self.answer.source = None;
        // 收到一半的事件不给客户端，否则它会和后面的错误事件拼成一条坏数据。
        self.answer.tail.clear();
        if self.failed_inside() {
            return;
        }
        // 该说的都说完了，之后连接怎么断都不影响客户端。
        if !self.answer.bad_frame && (self.log.tap.as_ref().is_some_and(Tap::ended)
            || self.answer.interactions.is_some() && self.done())
        {
            let detail = self.log.masked(reason.text(&self.log.language()));
            log::debug!("上游结束事件之后读取停止：{detail}");
            match self.answer.end() {
                Ok(()) => return self.settle(outcome::OK, 0, None),
                Err(error) => reason = error,
            }
        }
        let decision = classify(&Seen {
            status: 0,
            headers: &HeaderMap::new(),
            body: &[],
            lost: Some(lost),
            op: 0,
            kind: self.log.kind(),
            now_ms: crate::now_ms(),
            renewed: true,
            stripped: true,
            auto_cache: false,
            remote: false,
            sealed: false,
        });
        self.log.punish(&decision);
        let text = reason.text(&self.log.language());
        if self.answer.sse {
            let message = self.log.masked(text.clone());
            let told = match &mut self.answer.pipe {
                // 转换器什么都没说，也由网关来说。
                Pipe::Convert(convert) if !convert.broken => {
                    let before = self.answer.ready.len();
                    match convert.event(event::CUT, message.as_bytes(), &mut self.answer.ready) {
                        Ok(()) => self.answer.ready.len() > before,
                        Err(error) => {
                            log::warn!("转换流内错误失败：{}", error.text(&self.log.language()));
                            false
                        }
                    }
                }
                _ => false,
            };
            if !told {
                let req = &self.log.record().req;
                let native = if self.answer.interactions.is_some() {
                    Events::cut_event(&message)
                } else if Api::of(&req.path) == Some(Api::AiSdk) {
                    ai_sdk_error(&message)
                } else {
                    cut_event(req.protocol, &message)
                };
                if self.answer.torn {
                    self.answer.ready.push_back(Bytes::from_static(b"\n\n"));
                }
                self.answer.ready.push_back(native);
            }
        } else {
            self.broken = Some(io::Error::other(text));
        }
        self.settle(outcome::INCOMPLETE, decision.rule, Some(reason));
    }

    fn settle(&mut self, mut outcome: u8, rule: u8, error: Option<Said>) {
        if outcome == outcome::OK && self.log.tap.as_ref().is_some_and(|tap| !tap.compacted())
            && self.log.compacts() == Some(CompactKind::Remote)
        {
            outcome = outcome::EMPTY;
        }
        let upstream_end = self.log.this().timing.upstream_end_ms;
        self.log.complete(upstream_end);
        self.keep_interaction_body(outcome != outcome::OK);
        let losses = self.answer.take_losses();
        if !losses.is_empty() {
            self.log.this().losses.extend(losses);
        }
        // 已经定过结果的响应（错误正文、空回复）只是在把剩下的发完。
        if self.log.end(outcome, rule).is_some() {
            if outcome == outcome::OK {
                self.answer.publish_references();
            }
            if let Some(reason) = &error {
                self.log.this().error = Some(reason.clone());
            }
            let record = self.log.record();
            record.outcome = outcome;
            record.error = error;
        }
    }

    fn keep_interaction_body(&mut self, partial: bool) {
        if let Some(body) = self.answer.interaction_body.take().filter(|body| !body.is_empty()) {
            self.log.keep((vec![body.freeze()], partial));
        }
    }

    pub fn is_end_stream(&self) -> bool {
        self.answer.source.is_none() && self.answer.ready.is_empty() && self.broken.is_none()
    }

    pub fn size_hint(&self) -> SizeHint {
        if self.answer.source.is_some() || self.broken.is_some() {
            return SizeHint::default();
        }
        SizeHint::with_exact(self.answer.ready.iter().map(|c| c.len() as u64).sum())
    }
}

/// 复用只值得等到原期限。时间 O(尾部字节)，空间 O(一帧)。
fn drain(mut body: Incoming, until: Instant) {
    let Ok(runtime) = Handle::try_current() else {
        log::warn!("HTTP/1 续读取消，运行时不可用");
        return;
    };
    let Ok(permit) = DRAINS.try_acquire() else {
        log::warn!("HTTP/1 续读并发已满，放弃复用");
        return;
    };
    runtime.spawn(async move {
        let _permit = permit;
        let mut remaining = DRAIN_BYTES;
        while Instant::now() < until {
            match tokio::time::timeout_at(until, body.frame()).await {
                Ok(Some(Ok(frame))) => {
                    if let Some(chunk) = frame.data_ref() {
                        remaining = remaining.saturating_sub(chunk.len());
                        if remaining == 0 {
                            if !body.is_end_stream() {
                                log::warn!("HTTP/1 续读达到 {DRAIN_BYTES} 字节，放弃复用");
                            }
                            return;
                        }
                    }
                }
                Ok(Some(Err(error))) => {
                    log::warn!("HTTP/1 续读失败，放弃复用：{error}");
                    return;
                }
                Ok(None) => return,
                Err(_) => break,
            }
        }
        log::warn!("HTTP/1 续读到期，放弃复用");
    });
}

impl Drop for Relay {
    fn drop(&mut self) {
        // 还有没交出去的，客户端是现在才断开的。
        if self.answer.ready.is_empty() {
            self.log.closed();
        } else {
            self.log.handed_last();
        }
        if self.answer.interaction_body.is_some()
            && let Some(Source::Http(body)) = &self.answer.source
            && body.is_end_stream()
        {
            self.log.upstream_end();
            self.finish();
        }
        self.keep_interaction_body(true);
        if self.answer.source.is_none() || self.failed_inside() {
            return;
        }
        if !self.answer.bad_frame && self.log.tap.as_ref().is_some_and(Tap::ended) {
            if let Some(body) = self.answer.source.take().and_then(Source::into_http)
                && matches!(self.answer.head.version, hyper::Version::HTTP_10 | hyper::Version::HTTP_11)
                && let Some(until) = self.linger
                && !body.is_end_stream()
            {
                drain(body, until);
            }
            return self.settle(outcome::OK, 0, None);
        }
    }
}
