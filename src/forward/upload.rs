//! 客户端请求体的直通转发。收到一块就扫一遍、往上游送一块，已收到的块按引用计数保留到提交，换候选时重放。
//! 时间 O(请求体)，不拷贝；一个请求最多保留 MAX_BODY 字节，全进程最多 MAX_KEPT 字节。
use std::collections::VecDeque;
use std::io;
use std::ops::Range;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker, ready};

use bytes::Bytes;
use hyper::StatusCode;
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use tokio::runtime::Handle;

use crate::forward::scan::Scan;
use crate::said::Said;

pub const MAX_BODY: u64 = 64 * 1024 * 1024;
/// 全进程留着等重放的请求体，合起来最多这么多。
const MAX_KEPT: u64 = 128 * 1024 * 1024;
/// 超过它的请求体，换到另一个任务里归还内存。
const LARGE: u64 = 64 * 1024;

static KEPT: AtomicU64 = AtomicU64::new(0);

/// 占着的一份额度。不管请求怎么结束，丢掉它就归还。
#[derive(Default)]
struct Share(u64);

impl Share {
    /// 再占 `bytes` 字节。返回 false 表示全进程的额度不够了，什么都没占。
    fn grow(&mut self, bytes: u64) -> bool {
        let fits = |kept: u64| kept.checked_add(bytes).filter(|kept| *kept <= MAX_KEPT);
        let taken = KEPT.try_update(Relaxed, Relaxed, fits).is_ok();
        self.0 += if taken { bytes } else { 0 };
        taken
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        KEPT.fetch_sub(self.0, Relaxed);
    }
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
    fn too_large() -> Unread {
        let reason = Said::new("attempt.body_too_large").with("mib", MAX_BODY >> 20);
        Unread { status: StatusCode::PAYLOAD_TOO_LARGE, reason, gone: false }
    }

    fn busy() -> Unread {
        let reason = Said::new("attempt.bodies_too_large").with("mib", MAX_KEPT >> 20);
        Unread { status: StatusCode::TOO_MANY_REQUESTS, reason, gone: false }
    }

    fn bad(reason: Said) -> Unread {
        Unread { status: StatusCode::BAD_REQUEST, reason, gone: false }
    }

    fn gone(reason: Said) -> Unread {
        Unread { status: StatusCode::BAD_REQUEST, reason, gone: true }
    }
}

fn unreadable(error: &dyn std::error::Error) -> Said {
    Said::new("error.body_unread").with("detail", error.to_string())
}

struct State {
    source: Option<Incoming>,
    chunks: Vec<Bytes>,
    keep: bool,
    /// 长度已知的一开始就占满，未知的收一块占一块。
    share: Share,
    received: u64,
    /// 分块编码的请求体要收完才知道长度。
    total: Option<u64>,
    scan: Scan,
    /// 只有编号等于它的那次尝试可以继续读 `source`。
    attempt: u32,
    waker: Option<Waker>,
    failed: Option<Unread>,
}

impl State {
    /// 让还在读的那次尝试停下。
    fn supersede(&mut self) {
        self.attempt += 1;
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        loop {
            let Some(source) = &mut self.source else { return Poll::Ready(None) };
            let unread = match ready!(Pin::new(source).poll_frame(cx)) {
                Some(Ok(frame)) => {
                    let Ok(chunk) = frame.into_data() else { continue };
                    self.received += chunk.len() as u64;
                    if self.received > MAX_BODY {
                        Unread::too_large()
                    } else if self.keep && self.total.is_none() && !self.share.grow(chunk.len() as u64) {
                        Unread::busy()
                    } else if let Err(reason) = self.scan.feed(&chunk) {
                        Unread::bad(Said::new(reason))
                    } else {
                        if self.total == Some(self.received) {
                            self.source = None;
                        }
                        if self.keep {
                            self.chunks.push(chunk.clone());
                        }
                        return Poll::Ready(Some(Ok(chunk)));
                    }
                }
                Some(Err(e)) => Unread::gone(unreadable(&e)),
                None if self.total.is_none_or(|total| total == self.received) => {
                    self.total = Some(self.received);
                    self.source = None;
                    return Poll::Ready(None);
                }
                None => Unread::gone(Said::new("attempt.body_cut")),
            };
            if let Some(source) = self.source.take()
                && !unread.gone
            {
                drain(source);
            }
            self.failed = Some(unread);
            // 原因在 `failed` 里。
            return Poll::Ready(Some(Err(io::ErrorKind::InvalidData.into())));
        }
    }
}

/// 没收完就回了响应时，把剩下的请求体读掉并丢弃，最多再读 MAX_BODY。
/// 直接关连接会让还在发送的客户端收到复位，看不到响应。
fn drain(mut source: Incoming) {
    // 运行时关闭时没有句柄，连接本来就要断。
    let Ok(runtime) = Handle::try_current() else { return };
    runtime.spawn(async move {
        let mut dropped = 0;
        while dropped <= MAX_BODY {
            match std::future::poll_fn(|cx| Pin::new(&mut source).poll_frame(cx)).await {
                Some(Ok(frame)) => dropped += frame.data_ref().map_or(0, |d| d.len() as u64),
                _ => return,
            }
        }
    });
}

pub(crate) struct Upload(Mutex<State>);

impl Upload {
    pub(crate) fn new(source: Incoming, scan: Scan) -> Result<Arc<Upload>, Unread> {
        let total = source.size_hint().exact();
        let mut share = Share::default();
        let refused = match total.unwrap_or(0) {
            n if n > MAX_BODY => Some(Unread::too_large()),
            n if !share.grow(n) => Some(Unread::busy()),
            _ => None,
        };
        if let Some(unread) = refused {
            drain(source);
            return Err(unread);
        }
        Ok(Arc::new(Upload(Mutex::new(State {
            source: (total != Some(0)).then_some(source),
            chunks: Vec::new(),
            keep: true,
            share,
            received: 0,
            total,
            scan,
            attempt: 0,
            waker: None,
            failed: None,
        }))))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn scan<T>(&self, read: impl FnOnce(&Scan) -> T) -> T {
        read(&self.lock().scan)
    }

    /// 再收一块。返回 false 表示已经收完。选定候选之前由转发循环自己读。
    pub(crate) async fn more(&self) -> Result<bool, Unread> {
        match std::future::poll_fn(|cx| self.lock().poll_next(cx)).await {
            None => self.failed().map_or(Ok(false), Err),
            Some(Ok(_)) => Ok(true),
            Some(Err(e)) => Err(self.failed().unwrap_or_else(|| Unread::gone(unreadable(&e)))),
        }
    }

    /// 请求体的长度。分块编码且没收完时是已收到的字节数。
    pub(crate) fn size(&self) -> u64 {
        let state = self.lock();
        state.total.unwrap_or(state.received)
    }

    pub(crate) fn sized(&self) -> bool {
        self.lock().total.is_some()
    }

    pub(crate) fn complete(&self) -> bool {
        let state = self.lock();
        state.source.is_none() && state.failed.is_none()
    }

    pub(crate) fn failed(&self) -> Option<Unread> {
        self.lock().failed.clone()
    }

    /// 收完整个请求体并拼成一段。提交之后不能再用。
    pub(crate) async fn whole(&self) -> Result<Bytes, Unread> {
        // 上一次尝试可能还在读，让它停下。
        self.lock().supersede();
        while self.more().await? {}
        let mut state = self.lock();
        if state.chunks.len() > 1 {
            state.chunks = vec![state.chunks.concat().into()];
        }
        Ok(state.chunks.first().cloned().unwrap_or_default())
    }

    /// 开始一次新的尝试，上一次随即失效。`rename` 是要替换的字节范围和新内容。
    pub(crate) fn attempt(self: &Arc<Self>, rename: Option<(&Range<usize>, Bytes)>) -> SendBody {
        let mut state = self.lock();
        state.supersede();
        let sent = state.total.unwrap_or(state.received);
        let mut body = SendBody::new(state.chunks.clone(), sent, rename);
        body.rest = Some((self.clone(), state.attempt));
        body
    }

    /// 目前留着的请求体。
    pub(crate) fn kept(&self) -> Vec<Bytes> {
        self.lock().chunks.clone()
    }

    /// 已经提交，不会再重放。
    pub(crate) fn release(&self) {
        let mut state = self.lock();
        state.keep = false;
        state.share = Share::default();
        let (chunks, large) = (std::mem::take(&mut state.chunks), state.received > LARGE);
        drop(state);
        // 归还大块内存要几十微秒。当前任务写完回复头才会轮到新任务，不挡首块。
        if large && let Ok(runtime) = Handle::try_current() {
            runtime.spawn(async move { drop(chunks) });
        }
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        if let Some(source) = self.0.get_mut().unwrap_or_else(PoisonError::into_inner).source.take() {
            drain(source);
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

/// 发给上游的请求体，长度总是已知。先发 `queue`，再从客户端接着读。
pub struct SendBody {
    queue: VecDeque<Bytes>,
    remaining: u64,
    rest: Option<(Arc<Upload>, u32)>,
}

impl SendBody {
    pub(crate) fn new(chunks: Vec<Bytes>, length: u64, rename: Option<(&Range<usize>, Bytes)>) -> SendBody {
        match rename {
            Some((range, name)) => SendBody {
                remaining: length - range.len() as u64 + name.len() as u64,
                queue: splice(chunks, range, &name),
                rest: None,
            },
            None => SendBody { queue: chunks.into(), remaining: length, rest: None },
        }
    }
}

impl From<Bytes> for SendBody {
    fn from(body: Bytes) -> SendBody {
        SendBody { remaining: body.len() as u64, queue: VecDeque::from([body]), rest: None }
    }
}

impl HttpBody for SendBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        let this = self.get_mut();
        let chunk = match (this.queue.pop_front(), &this.rest) {
            (Some(chunk), _) => chunk,
            (None, Some((upload, attempt))) if this.remaining > 0 => {
                let mut state = upload.lock();
                if state.attempt != *attempt {
                    return Poll::Ready(Some(Err(io::ErrorKind::Interrupted.into())));
                }
                match state.poll_next(cx) {
                    Poll::Ready(Some(Ok(chunk))) => chunk,
                    Poll::Ready(Some(Err(e))) => return Poll::Ready(Some(Err(e))),
                    Poll::Ready(None) => return Poll::Ready(None),
                    Poll::Pending => {
                        state.waker = Some(cx.waker().clone());
                        return Poll::Pending;
                    }
                }
            }
            (None, _) => return Poll::Ready(None),
        };
        this.remaining -= chunk.len() as u64;
        Poll::Ready(Some(Ok(Frame::data(chunk))))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
}
