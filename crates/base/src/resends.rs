//! 客户端没拿到结果、原样重发时记下它接的是哪一条，请求列表里好并成一行。
//! 只放内存，每个会话留最后一条失败的，重启就忘。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::forward::upload::Upload;
use crate::forward::zstd::xxh64_parts;
use crate::apart;
use crate::types::{Protocol, RequestState};

/// 前一条结束到后一条开始最多隔这么久。
const WINDOW: Duration = Duration::from_secs(15);

struct Failed {
    client: Arc<str>,
    protocol: Protocol,
    path: String,
    model: String,
    size: u64,
    hash: u64,
    id: u64,
    ended: Instant,
}

impl Failed {
    /// 除正文内容以外的各项都对得上。
    fn fits(&self, req: &RequestState, model: &str, started: Instant) -> bool {
        started.checked_duration_since(self.ended).is_some_and(|gap| gap <= WINDOW)
            && self.size == req.body_bytes
            && self.protocol == req.protocol
            && self.client == req.client
            && self.path == req.path
            && self.model == model
    }
}

/// 整个请求体的哈希。正文已经放掉或落了盘的没有。O(正文)，不拼接不复制；大正文让出工作线程，调用方仍等它算完。
pub(crate) fn hash(upload: &Upload) -> Option<u64> {
    let parts = upload.kept();
    let held: u64 = parts.iter().map(|part| part.len() as u64).sum();
    (held == upload.size()).then(|| apart(held as usize, || xxh64_parts(parts.iter().map(|part| &part[..]), 0)))
}

/// 按客户端自己带来的会话编号存。
#[derive(Default)]
pub struct Resends(Mutex<HashMap<u64, Failed>>);

impl Resends {
    fn table(&self) -> MutexGuard<'_, HashMap<u64, Failed>> {
        self.0.lock().unwrap_or_else(|poisoned| {
            log::error!("重发记录表的锁中毒：之前有线程在持锁时崩溃");
            self.0.clear_poison();
            poisoned.into_inner()
        })
    }

    /// 记下一条失败的。`model` 是客户端写的原名，`hash` 是整个请求体的指纹，拿不到正文时是 `None`。O(1)。
    pub(crate) fn failed(&self, req: &RequestState, model: String, hash: Option<u64>) {
        if !req.complete || !req.facts.session_known {
            return;
        }
        let Some(hash) = hash else {
            log::warn!("请求 {} 失败了，但完整请求体已经放掉或落了盘，原样重发不会并成一行", req.id);
            return;
        };
        let one = Failed {
            client: req.client.clone(), protocol: req.protocol, path: req.path.clone(), model,
            size: req.body_bytes, hash, id: req.id, ended: Instant::now(),
        };
        self.table().insert(req.facts.session, one);
    }

    /// 这个请求是不是在重发刚失败的那条。是就取走它并返回它的编号，同时来两条只有一条拿得到。
    /// 别的项对上了才算哈希，平常的请求只多查一次表。
    pub fn claim(&self, req: &RequestState, model: &str, upload: &Upload, started: Instant) -> Option<u64> {
        if !req.facts.session_known {
            return None;
        }
        let session = req.facts.session;
        let (id, wanted) = {
            let table = self.table();
            let one = table.get(&session).filter(|one| one.fits(req, model, started))?;
            (one.id, one.hash)
        };
        if hash(upload)? != wanted {
            return None;
        }
        let mut table = self.table();
        table.get(&session).filter(|one| one.id == id)?;
        table.remove(&session);
        Some(id)
    }

    /// 清掉过了时限的。O(会话数)。
    pub fn sweep(&self) {
        self.table().retain(|_, one| one.ended.elapsed() <= WINDOW);
    }
}
