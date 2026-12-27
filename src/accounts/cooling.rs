//! 冷却：一个账号或一个上游地址的哪个范围，歇到什么时候。
//! 没有冷却时判断只读一个原子量；有冷却时 O(记录数)，至多 64 条。
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

const MAX_MARKS: usize = 64;
/// 不分操作。
pub(super) const ANY_OP: u8 = u8::MAX;

/// 基数、上限（秒）、连续失败几次才冷却。见 docs/architecture.md 10.5。
fn backoff(rule: u8) -> (i64, i64, u32) {
    match rule {
        12 => (30, 300, 2),
        21 | 33 => (1800, 21_600, 1),
        22 => (10, 1800, 1),
        23 => (60, 300, 2),
        31 | 34 => (300, 3600, 1),
        32 => (60, 600, 1),
        40 => (600, 21_600, 1),
        _ => (10, 300, 3),
    }
}

/// 冷却落在哪一格。模型为空串表示不分模型，`login` 只有用客户端自带登录的账号才有。
#[derive(Clone, Copy)]
pub(super) struct Key<'a> {
    pub login: u64,
    pub model: &'a str,
    pub op: u8,
}

/// 一段正在生效的冷却。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Block {
    pub until_ms: i64,
    /// 上游明确给的时间。猜的在没有别的办法时可以越过，明确的不行。
    pub sure: bool,
    pub rule: u8,
}

struct Mark {
    login: u64,
    model: Box<str>,
    op: u8,
    block: Block,
    /// 连续失败次数。
    fails: u32,
    /// 已经猜过几轮，每轮翻倍。
    rounds: u32,
}

impl Mark {
    fn is(&self, key: Key<'_>) -> bool {
        self.login == key.login && *self.model == *key.model && self.op == key.op
    }

    fn covers(&self, key: Key<'_>) -> bool {
        self.login == key.login
            && (self.model.is_empty() || *self.model == *key.model)
            && (self.op == ANY_OP || self.op == key.op)
    }
}

#[derive(Default)]
pub struct Cooling {
    /// 最晚的恢复时间。0 表示没有任何记录，1 表示只有失败计数。
    latest: AtomicI64,
    marks: Mutex<Vec<Mark>>,
}

impl Cooling {
    fn marks(&self) -> MutexGuard<'_, Vec<Mark>> {
        self.marks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self, marks: &[Mark]) {
        self.latest.store(marks.iter().map(|m| m.block.until_ms.max(1)).max().unwrap_or(0), Relaxed);
    }

    /// 明确的优先，其次看谁更晚。
    pub(super) fn check(&self, key: Key<'_>, now_ms: i64) -> Option<Block> {
        if self.latest.load(Relaxed) <= now_ms {
            return None;
        }
        let marks = self.marks();
        let active = marks.iter().filter(|m| m.block.until_ms > now_ms && m.covers(key)).map(|m| m.block);
        active.max_by_key(|b| (b.sure, b.until_ms))
    }

    /// `stated` 是上游明确给的恢复时间，没有就按表退避。返回是不是记下了更晚的明确时间。
    pub(super) fn punish(&self, key: Key<'_>, rule: u8, stated: Option<i64>, started_ms: i64, now_ms: i64) -> bool {
        if stated.is_some_and(|until| until <= now_ms) {
            return false;
        }
        let mut marks = self.marks();
        let at = marks.iter().position(|m| m.is(key)).unwrap_or_else(|| {
            if marks.len() == MAX_MARKS {
                let soonest = marks.iter().enumerate().min_by_key(|(_, m)| m.block.until_ms).map_or(0, |(at, _)| at);
                marks.swap_remove(soonest);
            }
            let block = Block { until_ms: 0, sure: false, rule };
            marks.push(Mark { login: key.login, model: key.model.into(), op: key.op, block, fails: 0, rounds: 0 });
            marks.len() - 1
        });
        let mark = &mut marks[at];
        let mut later = false;
        match stated {
            Some(until_ms) => {
                later = !(mark.block.sure && mark.block.until_ms >= until_ms);
                if later {
                    mark.block = Block { until_ms, sure: true, rule };
                }
            }
            // 恢复之前发出的请求晚到，不加重，也不重新冷却。
            None if started_ms < mark.block.until_ms => {}
            None => {
                let (base, cap, threshold) = backoff(rule);
                mark.fails += 1;
                mark.block.rule = rule;
                if mark.fails >= threshold {
                    let seconds = (base << mark.rounds.min(16)).min(cap);
                    mark.rounds += 1;
                    mark.block = Block { until_ms: now_ms + seconds * 1000, sure: false, rule };
                }
            }
        }
        self.publish(&marks);
        later
    }

    /// 成功一次：失败计数和猜测的冷却作废，上游明确说的留着。
    pub(super) fn succeed(&self, key: Key<'_>, now_ms: i64) {
        if self.latest.load(Relaxed) == 0 {
            return;
        }
        let mut marks = self.marks();
        marks.retain(|m| !m.covers(key) || (m.block.sure && m.block.until_ms > now_ms));
        self.publish(&marks);
    }

    /// 全部作废，把其中明确的交给 `forget`。
    pub(super) fn reset(&self, forget: impl Fn(Key<'_>)) {
        let marks = std::mem::take(&mut *self.marks());
        self.publish(&[]);
        for m in marks.iter().filter(|m| m.block.sure) {
            forget(Key { login: m.login, model: &m.model, op: m.op });
        }
    }

    /// 正在生效的，给界面看：模型、是不是整体、冷却。
    pub(super) fn active(&self, now_ms: i64) -> Vec<(String, u8, Block)> {
        let marks = self.marks();
        let active = marks.iter().filter(|m| m.block.until_ms > now_ms);
        active.map(|m| (m.model.to_string(), m.op, m.block)).collect()
    }
}
