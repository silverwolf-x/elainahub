//! 客户端请求体。整个收完、边收边扫一遍，然后才选路和发送；收到的块按引用计数保留到提交，换候选时重放。
//! 时间 O(请求体)，不拷贝；一个请求最多保留 MAX_BODY 字节，全进程最多 MAX_KEPT 字节。
use std::collections::VecDeque;
use std::io;
use std::ops::Range;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::StatusCode;
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout, timeout_at};

use crate::forward::scan::Scan;
use crate::said::Said;

pub const MAX_BODY: u64 = 64 * 1024 * 1024;
/// 全进程留着等重放的请求体，合起来最多这么多。
const MAX_KEPT: u64 = 128 * 1024 * 1024;
/// 超过它的请求体，换到另一个任务里归还内存。
const LARGE: u64 = 64 * 1024;
/// 收正文时这么久一块都没来就放弃，占着的额度还回去。和 sub2api 的默认值一样。
const IDLE: Duration = Duration::from_secs(120);
const LINGER: Duration = Duration::from_secs(2);
static DRAINS: Semaphore = Semaphore::const_new(64);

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
fn drain(mut source: Incoming) {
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
                    if dropped >= MAX_BODY {
                        if !source.is_end_stream() {
                            log::warn!("请求体续读达到 {MAX_BODY} 字节，放弃复用");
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

pub(crate) struct Upload {
    /// 收到的块，和它们占着的额度。
    kept: Mutex<(Vec<Bytes>, Share)>,
    size: u64,
    pub(crate) scan: Scan,
}

impl Upload {
    /// 收完整个请求体，最晚到 `until`。出错时也交回已经收到的部分，记录插件要它。时间 O(请求体)。
    pub(crate) async fn read(mut source: Incoming, scan: Scan, until: Instant) -> (Upload, Result<(), Unread>) {
        let mut upload = Upload { kept: Mutex::default(), size: 0, scan };
        let received = timeout_at(until, upload.receive(&mut source)).await.unwrap_or_else(|_| Err(Unread::slow()));
        if received.as_ref().is_err_and(|unread| !unread.gone) {
            drain(source);
        }
        (upload, received)
    }

    async fn receive(&mut self, source: &mut Incoming) -> Result<(), Unread> {
        // 长度已知的一开始就占满，未知的收一块占一块。
        let total = source.size_hint().exact();
        let (chunks, share) = self.kept.get_mut().unwrap_or_else(PoisonError::into_inner);
        match total {
            Some(n) if n > MAX_BODY => return Err(Unread::too_large()),
            Some(n) if !share.grow(n) => return Err(Unread::busy()),
            _ => {}
        }
        loop {
            let Some(frame) = timeout(IDLE, source.frame()).await.map_err(|_| Unread::slow())? else { break };
            let frame = frame.map_err(|e| Unread::gone(unreadable(&e)))?;
            let Ok(chunk) = frame.into_data() else { continue };
            self.size += chunk.len() as u64;
            if self.size > MAX_BODY {
                return Err(Unread::too_large());
            }
            if total.is_none() && !share.grow(chunk.len() as u64) {
                return Err(Unread::busy());
            }
            self.scan.feed(&chunk).map_err(|reason| Unread::bad(Said::new(reason)))?;
            chunks.push(chunk);
        }
        match total {
            Some(total) if total != self.size => Err(Unread::gone(Said::new("attempt.body_cut"))),
            _ => Ok(()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, (Vec<Bytes>, Share)> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// 整个请求体拼成一段。提交之后不能再用。
    pub(crate) fn whole(&self) -> Bytes {
        let chunks = &mut self.lock().0;
        if chunks.len() > 1 {
            *chunks = vec![chunks.concat().into()];
        }
        chunks.first().cloned().unwrap_or_default()
    }

    /// 发一次要用的请求体。`rename` 是要替换的字节范围和新内容。
    pub(crate) fn body(&self, rename: Option<(&Range<usize>, Bytes)>) -> SendBody {
        SendBody::new(self.kept(), self.size, rename)
    }

    /// 目前留着的请求体。
    pub(crate) fn kept(&self) -> Vec<Bytes> {
        self.lock().0.clone()
    }

    /// 已经提交，不会再重放。
    pub(crate) fn release(&self) {
        let (chunks, share) = std::mem::take(&mut *self.lock());
        drop(share);
        // 归还大块内存要几十微秒。当前任务写完回复头才会轮到新任务，不挡首块。
        if self.size > LARGE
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
    remaining: u64,
}

impl SendBody {
    pub(crate) fn new(chunks: Vec<Bytes>, length: u64, rename: Option<(&Range<usize>, Bytes)>) -> SendBody {
        match rename {
            Some((range, name)) => SendBody {
                remaining: length - range.len() as u64 + name.len() as u64,
                queue: splice(chunks, range, &name),
            },
            None => SendBody { queue: chunks.into(), remaining: length },
        }
    }
}

impl From<Bytes> for SendBody {
    fn from(body: Bytes) -> SendBody {
        SendBody { remaining: body.len() as u64, queue: VecDeque::from([body]) }
    }
}

impl HttpBody for SendBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        let this = self.get_mut();
        Poll::Ready(this.queue.pop_front().map(|chunk| {
            this.remaining -= chunk.len() as u64;
            Ok(Frame::data(chunk))
        }))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
}
