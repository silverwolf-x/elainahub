//! 粘性会话：记住每个会话上次成功用的账号，下次先用它。规则见 docs/plans/08-affinity.md。
//!
//! 查和记都只看 8 格，时间 O(1)，不加锁。空间固定 256 KB，满了就挤掉最久没用的。
use std::hash::{BuildHasher, RandomState};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use crate::types::RequestState;

/// 每格 16 字节。
const SLOTS: usize = 16_384;
/// 一个会话只会放在这么多个相邻的格子里。
const REACH: usize = 8;

/// `check` 存的是会话的键异或 `bond`。两个线程同时写一格时键对不上，读的人当作没有，所以不用锁。
/// `bond` 高 32 位是账号，低 32 位是最近一次成功的时间，从启动算起的秒数，0 是空格子。
#[derive(Default)]
struct Slot {
    check: AtomicU64,
    bond: AtomicU64,
}

impl Slot {
    /// 键、账号和时间。
    fn read(&self) -> (u64, u32, u32) {
        let bond = self.bond.load(Relaxed);
        (self.check.load(Relaxed) ^ bond, (bond >> 32) as u32, bond as u32)
    }
}

pub(crate) struct Sticky {
    /// 第一次记的时候才分配。
    table: OnceLock<Box<[Slot]>>,
    hasher: RandomState,
    started: Instant,
}

impl Default for Sticky {
    fn default() -> Sticky {
        Sticky { table: OnceLock::new(), hasher: RandomState::new(), started: Instant::now() }
    }
}

fn near(table: &[Slot], key: u64) -> impl Iterator<Item = &Slot> {
    (0..REACH).map(move |step| &table[(key as usize).wrapping_add(step) % SLOTS])
}

impl Sticky {
    /// 会话只认客户端自己带来的标识，不知道是哪个会话时没有键。
    fn key(&self, req: &RequestState) -> Option<u64> {
        let session = req.facts.session;
        (session != 0).then(|| self.hasher.hash_one((session, req.model.as_str(), &*req.client)))
    }

    fn now(&self) -> u32 {
        // 加一，免得刚启动时记的看起来像空格子。
        u32::try_from(self.started.elapsed().as_secs()).unwrap_or(u32::MAX).saturating_add(1)
    }

    /// 这个会话上次成功用的账号。超过 `keep` 秒没用就忘掉。
    pub(crate) fn find(&self, req: &RequestState, keep: u32) -> Option<u32> {
        let key = self.key(req)?;
        let (_, account, used) = near(self.table.get()?, key).map(Slot::read).find(|(owner, ..)| *owner == key)?;
        (self.now().saturating_sub(used) < keep).then_some(account)
    }

    /// 请求成功后记下账号。`took_ms` 是这次尝试用的时间：会话在那期间已经换到别的账号，就不换回来。
    pub(crate) fn bind(&self, req: &RequestState, account: u32, took_ms: u32) {
        let Some(key) = self.key(req) else { return };
        let table = self.table.get_or_init(|| (0..SLOTS).map(|_| Slot::default()).collect());
        let rank = |slot: &&Slot| match slot.read() {
            (owner, ..) if owner == key => 0,
            (_, _, used) => u64::from(used) + 1,
        };
        let Some(slot) = near(table, key).min_by_key(rank) else { return };
        let (owner, old, used) = slot.read();
        let now = self.now();
        if owner != key || old == account || used <= now.saturating_sub(took_ms / 1000) {
            let bond = u64::from(account) << 32 | u64::from(now);
            slot.bond.store(bond, Relaxed);
            slot.check.store(key ^ bond, Relaxed);
        }
    }
}
