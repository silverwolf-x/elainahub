//! 粘性会话：记住每个会话上次成功用的账号，下次首选它。规则见 docs/plans/08-affinity.md。
//!
//! `pick` 时间 O(候选数)，另看至多 8 格；`end` 看至多 8 格。都不加锁，插件自己不分配。
use std::hash::{BuildHasher, RandomState};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use elaina_plugin::{EndView, Host, Out, PickView, Plugin, RequestView, hook, operation, outcome, plugin};
use serde_json::Value as Json;

/// 每格 16 字节，共 256 KB。
const SLOTS: usize = 16_384;
/// 一个会话只会放在这么多个相邻的格子里。都满了就挤掉最久没用的。
const REACH: usize = 8;

#[derive(Clone, Copy)]
struct Bond {
    account: u32,
    /// 最近一次成功的时间，从插件启动算起的秒数。0 是空格子。
    used: u32,
}

/// `check` 存的是会话的键异或 `bond`。两个线程同时写一格时键对不上，读的人当作没有，所以不用锁。
#[derive(Default)]
struct Slot {
    check: AtomicU64,
    bond: AtomicU64,
}

impl Slot {
    fn read(&self) -> (u64, Bond) {
        let bond = self.bond.load(Relaxed);
        (self.check.load(Relaxed) ^ bond, Bond { account: (bond >> 32) as u32, used: bond as u32 })
    }

    fn write(&self, key: u64, bond: Bond) {
        let bond = u64::from(bond.account) << 32 | u64::from(bond.used);
        self.bond.store(bond, Relaxed);
        self.check.store(key ^ bond, Relaxed);
    }
}

struct Affinity {
    /// 第一次绑定时才分配。
    table: OnceLock<Box<[Slot]>>,
    hasher: RandomState,
    started: Instant,
    /// 多少秒没用就忘掉。
    keep: AtomicU32,
}

fn seconds(settings: &str) -> Result<u32, String> {
    let all: Json = serde_json::from_str(settings).map_err(|e| elaina_plugin::said!("settings_bad", detail = e.to_string()).to_string())?;
    let minutes = all["minutes"].as_u64().and_then(|m| u32::try_from(m).ok()).ok_or(elaina_plugin::said!("minutes_int").to_string())?;
    Ok(minutes.saturating_mul(60))
}

fn near(table: &[Slot], key: u64) -> impl Iterator<Item = &Slot> {
    (0..REACH).map(move |step| &table[(key as usize).wrapping_add(step) % SLOTS])
}

impl Affinity {
    /// 不知道是哪个会话时没有键。
    fn key(&self, request: &RequestView<'_>) -> Option<u64> {
        let parts = (request.session, request.model.bytes(), request.client.bytes());
        (request.session != 0).then(|| self.hasher.hash_one(parts))
    }

    fn now(&self) -> u32 {
        // 加一，免得刚启动时的绑定看起来像空格子。
        u32::try_from(self.started.elapsed().as_secs()).unwrap_or(u32::MAX).saturating_add(1)
    }

    fn find(&self, key: u64) -> Option<Bond> {
        let mut found = near(self.table.get()?, key).map(Slot::read).filter(|(owner, _)| *owner == key);
        found.next().map(|(_, bond)| bond)
    }

    /// `began` 是这次尝试开始的时间。会话在那之后已经搬到别的账号，就不搬回来。
    fn bind(&self, key: u64, bond: Bond, began: u32) {
        let table = self.table.get_or_init(|| (0..SLOTS).map(|_| Slot::default()).collect());
        let rank = |slot: &&Slot| match slot.read() {
            (owner, _) if owner == key => 0,
            (_, old) => u64::from(old.used) + 1,
        };
        let Some(slot) = near(table, key).min_by_key(rank) else { return };
        let (owner, old) = slot.read();
        if owner != key || old.account == bond.account || old.used <= began {
            slot.write(key, bond);
        }
    }
}

impl Plugin for Affinity {
    const HOOKS: u32 = hook::PICK | hook::END;
    type Convert = ();

    fn create(_host: Host, settings: &str) -> Result<Self, String> {
        Ok(Affinity {
            table: OnceLock::new(),
            hasher: RandomState::new(),
            started: Instant::now(),
            keep: AtomicU32::new(seconds(settings)?),
        })
    }

    fn configure(&self, settings: &str) -> Result<(), String> {
        self.keep.store(seconds(settings)?, Relaxed);
        Ok(())
    }

    /// 绑定的账号不在候选里，说明它在冷却、停用、到上限，或不在最高可用层：这次不管，成功后绑定会改到新账号。
    fn pick(&self, view: &PickView<'_>, out: &Out) -> Result<(), String> {
        let all = view.candidates.items();
        if all.len() > 1
            && let Some(bond) = self.key(view.request).and_then(|key| self.find(key))
            && self.now().saturating_sub(bond.used) < self.keep.load(Relaxed)
            && all.iter().any(|c| c.account == bond.account)
        {
            out.prefer(bond.account);
        }
        Ok(())
    }

    fn end(&self, view: &EndView<'_>) -> bool {
        let request = view.attempt.request;
        // 用户中途按停的，上游已经建好了缓存。数 token 走单独的限流，不说明这个账号能用。
        let served = view.outcome == outcome::OK || (view.outcome == outcome::CANCELED && view.committed != 0);
        if served
            && matches!(request.operation, operation::GENERATE | operation::COMPACT)
            && let Some(key) = self.key(request)
        {
            let now = self.now();
            let began = now.saturating_sub(view.duration_ms / 1000);
            self.bind(key, Bond { account: view.attempt.account, used: now }, began);
        }
        false
    }
}

plugin!(Affinity);
