//! 无排队时仅原子增减。慢路径按账号 FIFO，K 个账号各 W 人，登记和撤销 O(K log(W+1))，空间 O(K)。
use super::{Account, AccountConfig, Gate, InFlight, Unfit, lock, rpm_window};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, atomic::{AtomicU64, Ordering::{Acquire, AcqRel, Relaxed, Release}}};
use tokio::sync::{Notify, futures::Notified};

const QUEUED: u64 = 1 << 32;
const RESERVED: u64 = 1 << 33;
static NEXT: AtomicU64 = AtomicU64::new(1);

pub fn limits(config: &AccountConfig) -> u64 {
    u64::from(config.rpm) << 32 | u64::from(config.concurrency)
}

struct Entry {
    wake: Arc<Notify>,
    gate: Arc<Gate>,
}

type Line = BTreeMap<u64, Entry>;

/// 账号的队，和等地址恢复的请求。
#[derive(Default)]
pub(super) struct Queues(Mutex<HashMap<usize, Line>>, Notify);

impl Queues {
    /// 有地址或登录恢复了，等着的都重选一次。
    pub(super) fn recovered(&self) {
        self.1.notify_waiters();
    }

    pub(super) fn changed_gate(&self, gate: &Gate) {
        for line in lock(&self.0).values() {
            for entry in line.values().filter(|e| std::ptr::eq(&*e.gate, gate)) {
                entry.wake.notify_one();
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Lane {
    pub(super) count: AtomicU64,
    head: AtomicU64,
}

impl Lane {
    fn key(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }

}

impl Account {
    fn lane(&self, reserved: bool) -> &Lane {
        &self.lanes[usize::from(reserved)]
    }

    pub(crate) fn queue_key(&self, reserved: bool) -> usize {
        self.lane(reserved).key()
    }

    /// 等任何一个地址或登录恢复。
    pub(crate) fn recovery(&self) -> Notified<'_> {
        self.queues.1.notified()
    }

    pub fn changed(&self) {
        for lane in &self.lanes {
            if lane.count.load(Acquire) & QUEUED != 0
                && let Some(line) = lock(&self.queues.0).get(&lane.key())
            {
                for entry in line.values() {
                    entry.wake.notify_one();
                }
            }
        }
    }

    fn bounds(&self, reserved: u32) -> (u32, u32) {
        let packed = self.limits.load(Relaxed);
        let n = if reserved == 0 { packed as u32 } else { reserved };
        (if n == 0 { u32::MAX } else { n }, (packed >> 32) as u32)
    }

}

impl Lane {
    fn eligible(&self, state: u64, id: u64, limit: u32) -> bool {
        let reserved = u32::from(state & RESERVED != 0);
        (state as u32 - reserved) < limit
            && (state & QUEUED == 0 || id != 0 && self.head.load(Acquire) == id)
    }

}

impl Account {
    pub fn full(&self, id: u64, now: i64, reserved: u32) -> Option<Unfit> {
        let (limit, rpm) = self.bounds(reserved);
        let lane = self.lane(reserved != 0);
        if !lane.eligible(lane.count.load(Acquire), id, limit) {
            return Some(Unfit::Busy(now + 1000));
        }
        if rpm != 0 {
            let (window, left) = rpm_window(self.minute.load(Relaxed));
            if window as u32 >= rpm {
                return Some(Unfit::Minute(now + left));
            }
        }
        None
    }
}

impl InFlight {
    pub fn take(account: &Arc<Account>, id: u64, reserved: u32) -> Option<Self> {
        let (limit, rpm) = account.bounds(reserved);
        let lane = account.lane(reserved != 0);
        lane.count.try_update(AcqRel, Acquire, |state| {
            lane.eligible(state, id, limit).then(|| {
                if state & RESERVED != 0 { state & !RESERVED } else { state + 1 }
            })
        }).ok()?;
        let guard = Self(account.clone(), reserved != 0);
        if rpm != 0 {
            account.minute.try_update(Relaxed, Relaxed, |packed| {
                let (window, _) = rpm_window(packed);
                ((window as u32) < rpm).then(|| window + 1)
            }).ok()?;
        }
        Some(guard)
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let a = &self.0;
        let lane = a.lane(self.1);
        if lane.count.try_update(AcqRel, Acquire, |s| (s & QUEUED == 0).then(|| s - 1)).is_ok() {
            return;
        }
        let queues = lock(&a.queues.0);
        // 第一个归还者把名额留给队首。其余归还正常减计数，排队标志阻止插队。
        let old = lane.count.update(AcqRel, Acquire, |s| {
            if s & (QUEUED | RESERVED) == QUEUED { s | RESERVED } else { s - 1 }
        });
        if old & QUEUED != 0 && let Some(line) = queues.get(&lane.key())
            && let Some((_, first)) = line.first_key_value()
        {
            first.wake.notify_one();
        }
    }
}

pub struct Ticket {
    pub id: u64,
    pub wake: Arc<Notify>,
    accounts: HashMap<usize, (Arc<Account>, bool)>,
}

impl Ticket {
    pub fn new() -> Self {
        Self { id: NEXT.fetch_add(1, Relaxed), wake: Arc::default(), accounts: HashMap::new() }
    }

    // 登记后必须重新选一次，覆盖从观察到满位到置位之间的释放和配置变化。
    pub fn sync(&mut self, wanted: HashMap<usize, (Arc<Account>, Arc<Gate>, bool)>) -> bool {
        let Some(a) = self.accounts.values().next().map(|v| &v.0).or_else(|| wanted.values().next().map(|v| &v.0)) else {
            return false;
        };
        let queues = a.queues.clone();
        let mut lines = lock(&queues.0);
        self.accounts.retain(|key, (account, reserved)| {
            let lane = account.lane(*reserved);
            if wanted.contains_key(key) { return true }
            let line = lines.get_mut(key).expect("registered account");
            let first = lane.head.load(Relaxed) == self.id;
            line.remove(&self.id);
            if first {
                if let Some((&id, entry)) = line.first_key_value() {
                    lane.head.store(id, Release);
                    entry.wake.notify_one();
                } else {
                    lane.head.store(0, Release);
                    lane.count.update(AcqRel, Acquire, |state| {
                        u64::from(state as u32) - u64::from(state & RESERVED != 0)
                    });
                    lines.remove(key);
                }
            }
            false
        });
        let mut added = false;
        for (key, (account, gate, reserved)) in wanted {
            let lane = account.lane(reserved);
            if self.accounts.contains_key(&key) { continue }
            let line = lines.entry(key).or_default();
            line.insert(self.id, Entry { wake: self.wake.clone(), gate });
            lane.count.fetch_or(QUEUED, AcqRel);
            lane.head.store(*line.first_key_value().expect("inserted").0, Release);
            self.accounts.insert(key, (account, reserved));
            added = true;
        }
        added
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.sync(HashMap::new());
    }
}
