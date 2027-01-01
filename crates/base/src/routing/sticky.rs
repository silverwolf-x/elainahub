//! 粘性会话：记住每个会话上次成功用的账号，下次先用它。规则见 docs/plans/08-affinity.md。
//!
//! 粘性选路、轮次状态归属和搜索结果编号的来源共用固定容量的表，每次查和记只看 8 格。
use std::hash::{BuildHasher, RandomState};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use crate::types::RequestState;

const SLOTS: usize = 16_384;
/// 一个会话只会放在这么多个相邻的格子里。
const REACH: usize = 8;

#[derive(Default)]
struct Slot {
    check: AtomicU64,
    owner: AtomicU64,
    used: AtomicU64,
}

impl Slot {
    fn read(&self) -> (u64, u64, u32) {
        let used = self.used.load(Relaxed);
        let owner = self.owner.load(Relaxed);
        (self.check.load(Relaxed) ^ owner ^ used, owner, used as u32)
    }

    fn write(&self, key: u64, owner: u64, used: u32) {
        let used = u64::from(used);
        self.owner.store(owner, Relaxed);
        self.used.store(used, Relaxed);
        self.check.store(key ^ owner ^ used, Relaxed);
    }
}

pub struct Sticky {
    /// 第一次记的时候才分配。
    table: OnceLock<Box<[Slot]>>,
    writes: Mutex<()>,
    hasher: RandomState,
    started: Instant,
}

impl Default for Sticky {
    fn default() -> Sticky {
        Sticky { table: OnceLock::new(), writes: Mutex::new(()), hasher: RandomState::new(), started: Instant::now() }
    }
}

fn near(table: &[Slot], key: u64) -> impl Iterator<Item = &Slot> {
    (0..REACH).map(move |step| &table[(key as usize).wrapping_add(step) % SLOTS])
}

impl Sticky {
    /// 会话只认客户端自己带来的标识，不知道是哪个会话时没有键。
    fn key(&self, req: &RequestState) -> Option<u64> {
        let session = req.facts.session;
        (session != 0).then(|| self.hasher.hash_one((0u8, session, req.model.as_str(), &*req.client)))
    }

    fn now(&self) -> u32 {
        // 加一，免得刚启动时记的看起来像空格子。
        u32::try_from(self.started.elapsed().as_secs()).unwrap_or(u32::MAX).saturating_add(1)
    }

    /// 这个会话上次成功用的账号。超过 `keep` 秒没用就忘掉。
    pub fn find(&self, req: &RequestState, keep: u32) -> Option<u32> {
        let key = self.key(req)?;
        let (account, used) = self.get(key)?;
        (self.now().saturating_sub(used) < keep).then_some(account as u32)
    }

    /// 请求成功后记下账号。`took_ms` 是这次尝试用的时间：会话在那期间已经换到别的账号，就不换回来。
    pub fn bind(&self, req: &RequestState, account: u32, took_ms: u32) {
        let Some(key) = self.key(req) else { return };
        let _write = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = self.slot(key);
        let (stored, old, used) = slot.read();
        let now = self.now();
        let account = u64::from(account);
        if used == 0 || stored != key || old == account || used <= now.saturating_sub(took_ms / 1000) {
            slot.write(key, account, now);
        }
    }

    fn get(&self, key: u64) -> Option<(u64, u32)> {
        near(self.table.get()?, key).map(Slot::read)
            .find_map(|(stored, owner, used)| (stored == key && used != 0).then_some((owner, used)))
    }

    fn slot(&self, key: u64) -> &Slot {
        let table = self.table.get_or_init(|| (0..SLOTS).map(|_| Slot::default()).collect());
        let rank = |slot: &&Slot| match slot.read() {
            (owner, _, used) if owner == key && used != 0 => 0,
            (_, _, used) => u64::from(used) + 1,
        };
        near(table, key).min_by_key(rank).expect("a nonempty probe range")
    }

    pub fn owner(&self, scope: u64, value: &[u8]) -> Option<u64> {
        let key = self.hasher.hash_one((1u8, scope, value));
        let _write = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
        self.get(key).map(|(owner, _)| owner)
    }

    /// 搜索结果编号是哪个账号给的。编号只在同一个客户端的同一个会话里有效。
    pub fn cited(&self, client: &str, session: &str, reference: &[u8]) -> Option<u32> {
        self.get(self.hasher.hash_one((2u8, client, session, reference))).map(|(account, _)| account as u32)
    }

    /// 记下搜索结果编号是谁给的，给过多次认最近的。
    pub fn cite(&self, client: &str, session: &str, reference: &[u8], account: u32) {
        let key = self.hasher.hash_one((2u8, client, session, reference));
        let _write = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
        self.slot(key).write(key, account.into(), self.now());
    }

    pub fn issued(&self, scope: u64, value: &[u8], owner: u64) {
        let key = self.hasher.hash_one((1u8, scope, value));
        let _write = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = self.slot(key);
        let (stored, previous, used) = slot.read();
        let owner = if stored == key && used != 0 && previous != owner { 0 } else { owner };
        slot.write(key, owner, self.now());
    }
}
