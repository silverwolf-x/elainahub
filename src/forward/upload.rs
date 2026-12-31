//! 收完并扫描客户端请求体再选路。JSON 块保留在内存，multipart 块保存到临时文件。
use std::collections::VecDeque;
use std::io;
use std::ops::Range;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::StatusCode;
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use tokio::io::AsyncWriteExt;
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout, timeout_at};

use crate::forward::multipart::{Form, Multipart};
use crate::forward::scan::Scan;
use crate::forward::spool::{self, Reader, Spool};
use crate::said::Said;

/// 仅用于拒收后的后台续读。
const DRAIN_BYTES: u64 = 64 * 1024 * 1024;
/// 超过它的请求体，换到另一个任务里归还内存。
const LARGE: u64 = 64 * 1024;
/// 收正文时这么久一块都没来就放弃，占着的额度还回去。和 sub2api 的默认值一样。
const IDLE: Duration = Duration::from_secs(120);
const LINGER: Duration = Duration::from_secs(2);
static DRAINS: Semaphore = Semaphore::const_new(64);
static VIDEO_SPOOLS: Semaphore = Semaphore::const_new(8);
const VIDEO_LIMIT: u64 = 64 * 1024 * 1024;
static KEPT: AtomicU64 = AtomicU64::new(0);
static ADMIT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static FREED: tokio::sync::Notify = tokio::sync::Notify::const_new();

#[derive(Default)]
struct Share(u64);

impl Share {
    async fn reserve(&mut self, bytes: u64, limit: u64) {
        loop {
            if KEPT.try_update(Relaxed, Relaxed, |used| {
                used.checked_add(bytes).filter(|&n| n <= limit)
            }).is_ok() {
                self.0 += bytes;
                return;
            }
            FREED.notified().await;
        }
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        if self.0 != 0 {
            KEPT.fetch_sub(self.0, Relaxed);
            FREED.notify_one();
        }
    }
}

/// 仅累计真正等待的时间，客户端上传和上游执行不消耗排队时间。
pub(crate) async fn wait<T>(left: &mut Option<Duration>, work: impl Future<Output = T>) -> Option<T> {
    let Some(budget) = left else { return Some(work.await) };
    let start = Instant::now();
    let result = timeout(*budget, work).await;
    *budget = budget.saturating_sub(start.elapsed());
    result.ok()
}


/// 客户端没有把一个能用的请求体发完：该回的状态码和原因。
#[derive(Clone, Debug)]
pub(crate) struct Unread {
    pub(crate) status: StatusCode,
    pub(crate) reason: Said,
    /// 客户端断开了，回什么都收不到。
    pub(crate) gone: bool,
}

impl Unread {
    fn too_large(limit: u64) -> Unread {
        let reason = Said::new("attempt.body_too_large").with("mib", limit >> 20);
        Unread { status: StatusCode::PAYLOAD_TOO_LARGE, reason, gone: false }
    }

    fn busy(limit: u64) -> Unread {
        let reason = Said::new("attempt.bodies_too_large").with("mib", limit >> 20);
        Unread { status: StatusCode::TOO_MANY_REQUESTS, reason, gone: false }
    }

    fn bad(reason: Said) -> Unread {
        Unread { status: StatusCode::BAD_REQUEST, reason, gone: false }
    }

    fn spool(error: io::Error) -> Unread {
        let reason = Said::new("error.multipart_storage").with("detail", error.to_string());
        Unread { status: StatusCode::INSUFFICIENT_STORAGE, reason, gone: false }
    }

    fn slow() -> Unread {
        Unread { status: StatusCode::REQUEST_TIMEOUT, reason: Said::new("attempt.body_cut"), gone: false }
    }

    fn gone(reason: Said) -> Unread {
        Unread { status: StatusCode::BAD_REQUEST, reason, gone: true }
    }
}

fn unreadable(error: &dyn std::error::Error) -> Said {
    Said::new("error.body_unread").with("detail", error.to_string())
}

/// 给仍在上传的客户端留时间读到错误响应。时间 O(丢弃字节数)，额外空间 O(1)。
fn drain(mut source: impl HttpBody<Data = Bytes, Error: std::error::Error + Send> + Send + Unpin + 'static) {
    if source.is_end_stream() {
        return;
    }
    let Ok(permit) = DRAINS.try_acquire() else {
        log::warn!("请求体续读并发已满，放弃复用");
        return;
    };
    let until = Instant::now() + LINGER;
    tokio::spawn(async move {
        let _permit = permit;
        let mut dropped = 0;
        while Instant::now() < until {
            match timeout_at(until, source.frame()).await {
                Ok(Some(Ok(frame))) => {
                    dropped += frame.data_ref().map_or(0, |d| d.len() as u64);
                    if dropped >= DRAIN_BYTES {
                        if !source.is_end_stream() {
                            log::warn!("请求体续读达到 {DRAIN_BYTES} 字节，放弃复用");
                        }
                        return;
                    }
                }
                Ok(Some(Err(error))) => {
                    log::warn!("请求体续读失败，放弃复用：{error}");
                    return;
                }
                Ok(None) => return,
                Err(_) => break,
            }
        }
        log::warn!("请求体续读到期，放弃复用");
    });
}

#[derive(Default)]
struct Kept {
    chunks: Vec<Bytes>,
    file: Option<Arc<Spool>>,
    share: Share,
}

pub(crate) struct Upload {
    kept: Mutex<Kept>,
    size: u64,
    pub(crate) scan: Scan,
    pub(crate) form: Option<Form>,
}

impl Upload {
    pub(crate) async fn read(
        mut source: impl HttpBody<Data = Bytes, Error: std::error::Error + Send> + Send + Unpin + 'static,
        scan: Scan, multipart: Option<Multipart>,
        config: &crate::config::Config, left: &mut Option<Duration>,
    ) -> (Upload, Result<(), Unread>) {
        let mut upload = Upload { kept: Mutex::default(), size: 0, scan, form: None };
        let received = upload.receive(&mut source, multipart, config, left).await;
        if received.as_ref().is_err_and(|unread| !unread.gone) {
            drain(source);
        }
        (upload, received)
    }

    async fn receive(
        &mut self,
        source: &mut (impl HttpBody<Data = Bytes, Error: std::error::Error> + Unpin),
        multipart: Option<Multipart>,
        config: &crate::config::Config, left: &mut Option<Duration>,
    ) -> Result<(), Unread> {
        let total = source.size_hint().exact();
        let pool = u64::from(config.max_total_body_mb) << 20;
        let video = multipart.as_ref().is_some_and(Multipart::is_video);
        let cap = if video { VIDEO_LIMIT } else { u64::MAX };
        let max = [pool, u64::from(config.max_body_mb) << 20].into_iter()
            .filter(|&n| n != 0).fold(cap, u64::min);
        if total.is_some_and(|n| n > max) {
            return Err(Unread::too_large(max));
        }
        let slot = if video {
            Some(VIDEO_SPOOLS.try_acquire().map_err(|_| Unread {
                status: StatusCode::SERVICE_UNAVAILABLE,
                reason: Said::new("error.video_spool_busy"),
                gone: false,
            })?)
        } else {
            None
        };
        let Kept { chunks, file, share } = self.kept.get_mut().unwrap_or_else(PoisonError::into_inner);
        // 已知长度一次预留。分块上传独占增长权，防止多个半份正文互等。
        let _growing = if pool == 0 || total == Some(0) {
            None
        } else {
            let turn = wait(left, ADMIT.lock()).await.ok_or_else(|| Unread::busy(pool))?;
            if let Some(n) = total {
                wait(left, share.reserve(n, pool)).await.ok_or_else(|| Unread::busy(pool))?;
                None
            } else {
                Some(turn)
            }
        };
        let mut spooled = match multipart {
            Some(form) => Some((form, spool::create().await.map_err(Unread::spool)?)),
            None => None,
        };
        loop {
            let Some(frame) = timeout(IDLE, source.frame()).await.map_err(|_| Unread::slow())? else { break };
            let frame = frame.map_err(|e| Unread::gone(unreadable(&e)))?;
            let Ok(chunk) = frame.into_data() else { continue };
            self.size += chunk.len() as u64;
            if self.size > max {
                return Err(Unread::too_large(max));
            }
            if total.is_none() && pool != 0 {
                wait(left, share.reserve(chunk.len() as u64, pool)).await.ok_or_else(|| Unread::busy(pool))?;
            }
            let bad = |key| Unread::bad(Said::new(key));
            if let Some((form, out)) = &mut spooled {
                for block in chunk.chunks(spool::BLOCK) {
                    form.feed(block).map_err(bad)?;
                }
                out.write_all(&chunk).await.map_err(Unread::spool)?;
            } else {
                self.scan.feed(&chunk).map_err(bad)?;
                chunks.push(chunk);
            }
        }
        if total.is_some_and(|total| total != self.size) {
            return Err(Unread::gone(Said::new("attempt.body_cut")));
        }
        if let Some((form, mut out)) = spooled {
            self.form = Some(form.finish().map_err(|key| Unread::bad(Said::new(key)))?);
            out.flush().await.map_err(Unread::spool)?;
            *file = Some(Arc::new(Spool::new(out.into_std().await, slot)));
        }
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// 整个请求体拼成一段。提交之后不能再用。
    pub(crate) fn whole(&self) -> Bytes {
        let chunks = &mut self.lock().chunks;
        if chunks.len() > 1 {
            *chunks = vec![chunks.concat().into()];
        }
        chunks.first().cloned().unwrap_or_default()
    }

    /// 发一次要用的请求体。`rename` 是要替换的字节范围和新内容。
    pub(crate) fn body(&self, rename: Option<(&Range<usize>, Bytes)>) -> SendBody {
        let kept = self.lock();
        match &kept.file {
            Some(file) => SendBody::spooled(file.clone(), self.size, rename),
            None => SendBody::new(kept.chunks.clone(), self.size, rename),
        }
    }

    /// 目前留着的请求体。
    pub(crate) fn kept(&self) -> Vec<Bytes> {
        self.lock().chunks.clone()
    }

    /// 已经提交，不会再重放。
    pub(crate) fn release(&self) {
        let Kept { chunks, file, share } = std::mem::take(&mut *self.lock());
        drop(file);
        drop(share);
        // 归还大块内存要几十微秒。当前任务写完回复头才会轮到新任务，不挡首块。
        if self.size > LARGE && !chunks.is_empty()
            && let Ok(runtime) = Handle::try_current()
        {
            runtime.spawn(async move { drop(chunks) });
        }
    }
}

fn splice(chunks: Vec<Bytes>, range: &Range<usize>, name: &Bytes) -> VecDeque<Bytes> {
    let mut out = VecDeque::with_capacity(chunks.len() + 2);
    let mut start = 0;
    for chunk in chunks {
        let end = start + chunk.len();
        let before = chunk.slice(..range.start.clamp(start, end) - start);
        let after = chunk.slice(range.end.clamp(start, end) - start..);
        if !before.is_empty() {
            out.push_back(before);
        }
        if (start..end).contains(&range.start) {
            out.push_back(name.clone());
        }
        if !after.is_empty() {
            out.push_back(after);
        }
        start = end;
    }
    out
}

/// 发给上游的请求体，长度总是已知。
pub struct SendBody {
    queue: VecDeque<Bytes>,
    file: Option<Box<Reader>>,
    remaining: u64,
}

#[derive(Debug)]
pub struct UploadReadError(io::Error);

impl UploadReadError {
    pub(super) fn reason(error: &(dyn std::error::Error + 'static)) -> Option<Said> {
        std::iter::successors(Some(error), |&cause| cause.source())
            .find_map(|cause| cause.downcast_ref::<Self>())
            .map(|error| Said::new("error.multipart_storage").with("detail", error.to_string()))
    }
}

impl std::fmt::Display for UploadReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for UploadReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl SendBody {
    pub(crate) fn new(chunks: Vec<Bytes>, length: u64, rename: Option<(&Range<usize>, Bytes)>) -> SendBody {
        match rename {
            Some((range, name)) => SendBody {
                remaining: length - range.len() as u64 + name.len() as u64,
                queue: splice(chunks, range, &name),
                file: None,
            },
            None => SendBody { queue: chunks.into(), file: None, remaining: length },
        }
    }
    fn spooled(file: Arc<Spool>, length: u64, rename: Option<(&Range<usize>, Bytes)>) -> Self {
        let remaining = rename.as_ref().map_or(length, |(range, name)| {
            length - range.len() as u64 + name.len() as u64
        });
        Self { queue: VecDeque::new(), file: Some(Box::new(Reader::new(file, length, rename))), remaining }
    }
}

impl From<Bytes> for SendBody {
    fn from(body: Bytes) -> SendBody {
        SendBody { remaining: body.len() as u64, queue: VecDeque::from([body]), file: None }
    }
}

impl HttpBody for SendBody {
    type Data = Bytes;
    type Error = UploadReadError;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, UploadReadError>>> {
        let this = self.get_mut();
        let chunk = match &mut this.file {
            Some(file) => std::task::ready!(file.poll(cx)),
            None => this.queue.pop_front().map(Ok),
        };
        Poll::Ready(chunk.map(|chunk| match chunk {
            Ok(chunk) => {
                this.remaining -= chunk.len() as u64;
                Ok(Frame::data(chunk))
            }
            Err(error) => {
                this.remaining = 0;
                log::warn!("读取媒体暂存文件失败（{:?}）", error.kind());
                Err(UploadReadError(error))
            }
        }))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
}
