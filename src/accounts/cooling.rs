//! 冷却：一个账号或一个上游地址的哪个范围，歇到什么时候。
//! 没有冷却时判断只读一个原子量；有冷却时 O(记录数)，至多 64 条。
//! 限流、额度和凭据记在账号上，到点才放。超时、5xx 和连不上记在地址上：有别家就绕开，没有别家就每隔
//! `PROBE_MS` 放一个去试探，成功一次全部放行。
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::routing::rules::{self, Cool};
use crate::types::Scope;

const MAX_MARKS: usize = 64;
/// 不分操作。
pub(super) const ANY_OP: u8 = u8::MAX;

/// 出过错的地址多久放一个去试探。
const PROBE_MS: i64 = 5_000;
/// 冷却过了这么久还没人用过，就当它好了，不再一个一个放。
const WARY_MS: i64 = 300_000;

/// 判定表那一行没写退避时用的。
const DEFAULT: Cool = Cool { base_ms: 10_000, max_ms: 300_000, after: 3 };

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
    /// 只有上游明确给的恢复时间需要存盘。
    pub sure: bool,
    pub rule: u8,
}

impl Block {
    pub(crate) fn required(self) -> bool {
        self.sure || self.rule == 31
    }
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
    /// 最早什么时候放下一个试探。记在账号上的恒为 0，不限。
    probe_ms: i64,
}

impl Mark {
    fn is(&self, key: Key<'_>) -> bool {
        self.login == key.login && *self.model == *key.model && self.op == key.op
    }

    /// `alone` 是没有别家可用：推算的冷却只等到下一次试探。
    fn until_ms(&self, alone: bool) -> i64 {
        match alone {
            _ if self.block.required() => self.block.until_ms,
            true => self.probe_ms,
            false => self.block.until_ms.max(self.probe_ms),
        }
    }

    /// 冷却过后还没成功过的，再观察一阵。到什么时候为止。
    fn wary_ms(&self) -> i64 {
        let more = if self.block.required() || self.probe_ms == 0 { 0 } else { WARY_MS };
        self.block.until_ms + more
    }

    fn covers(&self, key: Key<'_>) -> bool {
        self.login == key.login
            && (self.model.is_empty() || *self.model == *key.model)
            && (self.op == ANY_OP
                || self.op == key.op
                // 快速和标准各算各的限流（R22），别的冷却两边都挡。
                || (self.block.rule != 22 && self.op == key.op & !super::FAST))
    }
}

#[derive(Default)]
pub struct Cooling {
    /// 最晚要管到什么时候。0 表示没有任何记录，1 表示只有失败计数。
    latest: AtomicI64,
    marks: Mutex<Vec<Mark>>,
}

impl Cooling {
    fn marks(&self) -> MutexGuard<'_, Vec<Mark>> {
        self.marks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self, marks: &[Mark]) {
        self.latest.store(marks.iter().map(|m| m.wary_ms().max(1)).max().unwrap_or(0), Relaxed);
    }

    /// 不能越过的冷却优先，其次看谁更晚。
    pub(super) fn check(&self, key: Key<'_>, now_ms: i64, alone: bool) -> Option<Block> {
        if self.latest.load(Relaxed) <= now_ms {
            return None;
        }
        let marks = self.marks();
        let covering = marks.iter().filter(|m| m.covers(key));
        let active = covering.map(|m| Block { until_ms: m.until_ms(alone), ..m.block }).filter(|b| b.until_ms > now_ms);
        active.max_by_key(|b| (b.required(), b.until_ms))
    }

    /// 占下这一次试探。没在观察的直接放行，刚被别的请求占走就是 false。
    pub(super) fn enter(&self, key: Key<'_>, now_ms: i64) -> bool {
        if self.latest.load(Relaxed) <= now_ms {
            return true;
        }
        let mut marks = self.marks();
        if marks.iter().any(|m| m.covers(key) && m.until_ms(true) > now_ms) {
            return false;
        }
        for mark in marks.iter_mut().filter(|m| m.covers(key) && m.wary_ms() > now_ms) {
            mark.probe_ms = now_ms + PROBE_MS;
        }
        true
    }

    /// `stated` 是上游明确给的恢复时间，没有就按表退避。返回是不是记下了更晚的明确时间。
    pub(super) fn punish(&self, key: Key<'_>, rule: u8, stated: Option<i64>, started_ms: i64, now_ms: i64) -> bool {
        if stated.is_some_and(|until| until <= now_ms) {
            return false;
        }
        let mut marks = self.marks();
        // R31 单独计退避，验证成功不能清掉同一个账号的额度冷却。
        let at = marks.iter().position(|m| m.is(key) && (m.block.rule == 31) == (rule == 31)).unwrap_or_else(|| {
            if marks.len() == MAX_MARKS {
                let soonest = marks.iter().enumerate().min_by_key(|(_, m)| m.block.until_ms).map_or(0, |(at, _)| at);
                marks.swap_remove(soonest);
            }
            let block = Block { until_ms: 0, sure: false, rule };
            marks.push(Mark { login: key.login, model: key.model.into(), op: key.op, block, fails: 0, rounds: 0, probe_ms: 0 });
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
                let found = rules::rule(rule);
                let cool = found.and_then(|r| r.cool).unwrap_or(DEFAULT);
                mark.fails += 1;
                mark.block.rule = rule;
                if mark.fails >= u32::from(cool.after) {
                    let wait_ms = (cool.base_ms << mark.rounds.min(16)).min(cool.max_ms);
                    mark.rounds += 1;
                    mark.block = Block { until_ms: now_ms + wait_ms, sure: false, rule };
                    if found.is_some_and(|r| matches!(r.scope, Scope::Endpoint | Scope::Route)) {
                        mark.probe_ms = now_ms + PROBE_MS;
                    }
                }
            }
        }
        self.publish(&marks);
        later
    }

    /// 成功一次：失败计数和猜测的冷却作废，上游明确说的留着。返回有没有解除。
    pub(super) fn succeed(&self, key: Key<'_>, now_ms: i64) -> bool {
        if self.latest.load(Relaxed) == 0 {
            return false;
        }
        let mut marks = self.marks();
        let before = marks.len();
        marks.retain(|m| !m.covers(key) || (m.block.sure && m.block.until_ms > now_ms));
        self.publish(&marks);
        marks.len() != before
    }

    pub(super) fn authenticated(&self) {
        if self.latest.load(Relaxed) != 0 {
            let mut marks = self.marks();
            marks.retain(|m| m.block.rule != 31);
            self.publish(&marks);
        }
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
