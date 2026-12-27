//! 会话状态只还给签发它的账号。规则见 docs/plans/55-ft-turnstate.md。
//! 同一个请求里换账号时的删除在主程序里，这里管不同的请求之间。
//!
//! 转发时的两个钩子都是 O(1)。没有这个头时只查一次头；有时算一次哈希、加一次锁，不分配。
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::sync::{Mutex, MutexGuard, PoisonError};

use elaina_plugin::{AttemptView, HeadView, Headers, Host, Out, Plugin, RecordView, hook, plugin};

const HEADER: &str = "x-codex-turn-state";
/// 记住这么多个值，再多就忘掉最早的。忘掉的下次会被删除，不会串号。
const KEPT: usize = 1024;

/// 不用 `Headers::find`：值不是 UTF-8 时它说没有，这个头就会漏过去。
fn state<'a>(headers: &Headers<'a>) -> Option<&'a [u8]> {
    (headers.get)(headers.ctx, HEADER.into()).bytes()
}

struct Issued {
    /// 值的哈希和签发它的账号。
    by: HashMap<u64, u32>,
    order: VecDeque<u64>,
}

struct TurnState {
    /// 进程内随机，哈希不落盘。
    hasher: RandomState,
    issued: Mutex<Issued>,
}

impl TurnState {
    fn issued(&self) -> MutexGuard<'_, Issued> {
        self.issued.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Plugin for TurnState {
    const HOOKS: u32 = hook::OUTBOUND | hook::HEAD | hook::RECORD;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        let issued = Issued { by: HashMap::with_capacity(KEPT + 1), order: VecDeque::with_capacity(KEPT + 1) };
        Ok(TurnState { hasher: RandomState::new(), issued: Mutex::new(issued) })
    }

    fn outbound(&self, view: &AttemptView<'_>, out: &Out) -> Result<(), String> {
        if let Some(value) = state(&view.headers) {
            let issuer = self.issued().by.get(&self.hasher.hash_one(value)).copied();
            if issuer != Some(view.account) {
                out.remove_header(HEADER);
            }
        }
        Ok(())
    }

    fn head(&self, view: &HeadView<'_>) {
        let Some(value) = state(&view.headers) else { return };
        let key = self.hasher.hash_one(value);
        let mut issued = self.issued();
        if issued.by.insert(key, view.attempt.account).is_none() {
            issued.order.push_back(key);
        }
        if issued.order.len() > KEPT
            && let Some(oldest) = issued.order.pop_front()
        {
            issued.by.remove(&oldest);
        }
    }

    /// 删过的写一行，请求详情里能看到。主程序因为换账号删的也算。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        for t in view.tries.items().iter().filter(|t| t.turnstate_removed != 0) {
            out.row("", &[view.time_ms.into(), view.request.id.into(), t.seq.into()]);
        }
        Ok(())
    }
}

plugin!(TurnState);
