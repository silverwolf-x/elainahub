//! 客户端请求体的直通转发。收到一块就往上游送一块，已收到的块按引用计数保留，换渠道时重放。
//! 时间 O(请求体)，不拷贝；保留的块最多 MAX_BODY 字节，最后一个候选不保留。
use std::collections::VecDeque;
use std::io;
use std::mem;
use std::ops::Range;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker, ready};

use bytes::Bytes;
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};

pub const MAX_BODY: u64 = 64 * 1024 * 1024;

struct State {
    source: Option<Incoming>,
    chunks: Vec<Bytes>,
    keep: bool,
    received: u64,
    /// 分块编码的请求体要收完才知道长度。
    total: Option<u64>,
    /// 只有编号等于它的那次尝试可以继续读 `source`。
    attempt: u32,
    waker: Option<Waker>,
    failed: Option<String>,
}

impl State {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        loop {
            let Some(source) = &mut self.source else { return Poll::Ready(None) };
            let error = match ready!(Pin::new(source).poll_frame(cx)) {
                Some(Ok(frame)) => {
                    let Ok(chunk) = frame.into_data() else { continue };
                    self.received += chunk.len() as u64;
                    if self.received <= MAX_BODY {
                        if self.total == Some(self.received) {
                            self.source = None;
                        }
                        if self.keep {
                            self.chunks.push(chunk.clone());
                        }
                        return Poll::Ready(Some(Ok(chunk)));
                    }
                    too_large()
                }
                Some(Err(e)) => io::Error::other(e),
                None if self.total.is_none_or(|total| total == self.received) => {
                    self.total = Some(self.received);
                    self.source = None;
                    return Poll::Ready(None);
                }
                None => io::ErrorKind::UnexpectedEof.into(),
            };
            self.source = None;
            self.failed = Some(error.to_string());
            return Poll::Ready(Some(Err(error)));
        }
    }

    async fn discard(mut self) {
        while let Some(Ok(_)) = std::future::poll_fn(|cx| self.poll_next(cx)).await {}
    }
}

fn too_large() -> io::Error {
    io::Error::new(io::ErrorKind::FileTooLarge, format!("超过 {} MiB", MAX_BODY >> 20))
}

pub(crate) struct Upload(Mutex<State>);

impl Upload {
    pub(crate) fn new(source: Incoming) -> io::Result<Arc<Upload>> {
        let total = source.size_hint().exact();
        if total.is_some_and(|n| n > MAX_BODY) {
            return Err(too_large());
        }
        Ok(Arc::new(Upload(Mutex::new(State {
            source: (total != Some(0)).then_some(source),
            chunks: Vec::new(),
            keep: true,
            received: 0,
            total,
            attempt: 0,
            waker: None,
            failed: None,
        }))))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 选定渠道之前由转发循环自己读。
    pub(crate) async fn next(&self) -> Option<io::Result<Bytes>> {
        std::future::poll_fn(|cx| self.lock().poll_next(cx)).await
    }

    /// 请求体的长度。分块编码且没收完时是已收到的字节数。
    pub(crate) fn size(&self) -> u64 {
        let state = self.lock();
        state.total.unwrap_or(state.received)
    }

    pub(crate) fn sized(&self) -> bool {
        self.lock().total.is_some()
    }

    /// 客户端没有把请求体发完的原因。
    pub(crate) fn failed(&self) -> Option<String> {
        self.lock().failed.clone()
    }

    /// 开始一次新的尝试，上一次随即失效。`rename` 是要替换的字节范围和新内容。
    pub(crate) fn attempt(self: &Arc<Self>, rename: Option<(&Range<usize>, Bytes)>, last: bool) -> SendBody {
        let mut state = self.lock();
        state.attempt += 1;
        state.keep = !last;
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
        let chunks = if last { mem::take(&mut state.chunks) } else { state.chunks.clone() };
        let mut remaining = state.total.unwrap_or(state.received);
        let queue = match rename {
            Some((range, name)) => {
                remaining = remaining - range.len() as u64 + name.len() as u64;
                splice(chunks, range, &name)
            }
            None => chunks.into(),
        };
        SendBody { queue, remaining, rest: Some((self.clone(), state.attempt)) }
    }
}

impl Drop for Upload {
    /// 提前回了响应时把剩下的请求体读掉。直接关连接会让还在发送的客户端收到复位，看不到响应。
    fn drop(&mut self) {
        let state = self.0.get_mut().unwrap_or_else(PoisonError::into_inner);
        if state.source.is_none() {
            return;
        }
        // 运行时关闭时没有句柄，连接本来就要断。
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let rest = State {
                source: state.source.take(),
                chunks: Vec::new(),
                keep: false,
                received: state.received,
                total: state.total,
                attempt: 0,
                waker: None,
                failed: None,
            };
            runtime.spawn(rest.discard());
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
                    return Poll::Ready(Some(Err(io::Error::other("已换到下一个渠道"))));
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
