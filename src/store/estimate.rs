//! 写线程按官方价累计窗口涨幅。读数相同只延长这一档，账号视图只读内存。
use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use super::sqlite::{Db, Value::{Int, Text}};
use super::{Shared, Store, lock};
use crate::types::QuotaWindow;

const KEEP: usize = 10;
const LEVELS: usize = 128;
const REQUESTS: usize = 4096;
// 30 秒延迟和 0.8 权重都是模拟假设，未经真实上游验证。
const LAG_MS: i64 = 30_000;
const WEIGHT: f64 = 0.8;
// Codex 实测整数点。Claude 未知，保守按整点留余量。
const STEP: f64 = 1.0;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS quota_history (
 account INTEGER, hours INTEGER, tier TEXT, history TEXT,
 PRIMARY KEY(account,hours,tier)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS request_finished ON request(account_id, ((id >> 10) + duration_ms));";

#[derive(Serialize, Deserialize)]
struct Level {
    first: i64,
    last: i64,
    used: f64,
    reset: i64,
    broken: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct History {
    levels: Vec<Level>,
    segments: Vec<(i64, f64, f64)>,
    lower: f64,
}

pub(super) struct Total {
    tier: String,
    seen: i64,
    value: f64,
    estimated: bool,
}

pub(super) type Totals = HashMap<(u32, i64), Total>;

fn hours(w: &QuotaWindow) -> Option<i64> {
    match w.label.as_str() {
        "5h" => Some(5),
        "7d" => Some(168),
        _ => None,
    }
}

impl Store {
    pub(crate) fn quota_totals(&self, id: u32, tier: &str, windows: &mut [QuotaWindow]) {
        let totals = lock(&self.shared.estimates);
        for w in windows {
            let Some(h) = hours(w) else { continue };
            let own = totals.get(&(id, h)).filter(|v| v.tier == tier);
            let lower = own.map_or(0.0, |v| v.value);
            let (value, source) = if own.is_some_and(|v| v.estimated) {
                (lower, "estimate")
            } else if !tier.ends_with(':') && let Some(peer) = totals.iter()
                .filter(|((_, duration), v)| *duration == h && v.tier == tier && v.estimated)
                .map(|(_, v)| v).max_by_key(|v| v.seen)
                && peer.value > lower
            {
                (peer.value, "borrowed")
            } else if lower > 0.0 {
                (lower, "lower")
            } else {
                (0.0, "pending")
            };
            w.total_usd = (value > 0.0).then_some(value);
            w.quota_source = Some(source.into());
        }
    }

    pub(crate) fn quota_reading(&self, id: u32, tier: &str, w: &QuotaWindow) {
        let Some(h) = hours(w) else { return };
        let tier = tier.to_owned();
        let level = Level { first: w.seen_at_ms, last: w.seen_at_ms, used: w.used_percent,
            reset: w.reset_at_ms, broken: false };
        let shared = self.shared.clone();
        lock(&self.shared.queue).jobs.push_back(Box::new(move |result| {
            match result {
                Ok(db) => shared.calculate(db, id, h, tier, Some(level)),
                Err(e) => log::warn!("额度读数写入失败 {id}/{h}h: {e}"),
            }
        }));
        self.shared.wake.notify_one();
    }
}

impl Shared {
    pub(super) fn reload_quota(&self, db: &Db) {
        match db.rows("SELECT account,hours,tier,history FROM quota_history", &[],
            |r| (r.int(0) as u32, r.int(1), r.text(2), r.text(3))) {
            Ok(rows) => {
                let mut totals = Totals::new();
                for (id, h, tier, data) in rows {
                    match serde_json::from_str::<History>(&data) {
                        Ok(history) => {
                            let total = history.total(tier);
                            if totals.get(&(id, h)).is_none_or(|old| old.seen < total.seen) {
                                totals.insert((id, h), total);
                            }
                        }
                        Err(e) => log::warn!("额度历史解析失败 {id}/{h}h: {e}"),
                    }
                }
                *lock(&self.estimates) = totals;
            }
            Err(e) => log::warn!("读取额度历史失败: {e}"),
        }
    }

    pub(super) fn refresh_quota(&self, db: &Db, id: u32) {
        for h in [5, 168] {
            let tier = lock(&self.estimates).get(&(id, h)).map(|v| v.tier.clone());
            if let Some(tier) = tier {
                self.calculate(db, id, h, tier, None);
            }
        }
    }

    fn calculate(&self, db: &Db, id: u32, h: i64, tier: String, reading: Option<Level>) {
        match History::update(db, id, h, &tier, reading) {
            Ok(history) => {
                lock(&self.estimates).insert((id, h), history.total(tier));
            }
            Err(e) => log::warn!("额度估算失败 {id}/{h}h: {e}"),
        }
    }
}

impl History {
    fn total(&self, tier: String) -> Total {
        let (cost, rise) = self.segments.iter().fold((0.0, 0.0), |(c, d), &(_, fee, delta)| (c + fee, d + delta));
        let value = if rise > 0.0 { self.lower.max(100.0 * cost / rise) } else { self.lower };
        Total { tier, value, estimated: rise > 0.0, seen: self.levels.last().map_or(0, |v| v.last) }
    }

    fn update(db: &Db, id: u32, h: i64, tier: &str, reading: Option<Level>) -> Result<Self, Box<dyn std::error::Error>> {
        let account = Int(id.into());
        let old = db.rows("SELECT history FROM quota_history WHERE account=?1 AND hours=?2 AND tier=?3",
            &[account, Int(h), Text(tier)], |r| r.text(0))?.pop();
        let mut history: Self = old.as_deref().map(serde_json::from_str::<Self>).transpose()?.unwrap_or_default();
        if let Some(next) = reading {
            let levels = &mut history.levels;
            if levels.last().is_some_and(|prev| next.first <= prev.last) {
                return Ok(history);
            }
            if let Some(prev) = levels.last_mut() && next.reset == prev.reset && next.used == prev.used {
                if !prev.broken {
                    prev.broken = db.int("SELECT NOT EXISTS (SELECT 1 FROM (SELECT cost_state,cost_nano FROM request INDEXED BY request_finished
                        WHERE account_id=?1 AND ((id >> 10) + duration_ms)>?2
                        AND ((id >> 10) + duration_ms)<=?3 LIMIT ?4) WHERE cost_state=0 AND cost_nano>0)",
                        &[account, Int(prev.last), Int(next.last), Int(REQUESTS as i64)])? != 0;
                }
                prev.last = next.last;
            } else {
                if levels.len() == LEVELS {
                    levels.remove(0);
                }
                levels.push(next);
            }
        }
        history.recompute(db, id)?;
        let data = serde_json::to_string(&history)?;
        if old.as_deref() != Some(data.as_str()) {
            db.run("INSERT OR REPLACE INTO quota_history VALUES (?1,?2,?3,?4)",
                &[account, Int(h), Text(tier), Text(&data)])?;
        }
        Ok(history)
    }

    fn recompute(&mut self, db: &Db, id: u32) -> Result<(), super::sqlite::DbError> {
        let levels = &self.levels;
        let (Some(first), Some(last)) = (levels.first(), levels.last()) else { return Ok(()) };
        let mut bills = db.rows("SELECT id >> 10, (id >> 10) + duration_ms, cost_nano,
            cost_state != 0 OR cost_nano IS NULL FROM request INDEXED BY request_finished
            WHERE account_id=?1 AND ((id >> 10) + duration_ms)>?2 AND ((id >> 10) + duration_ms)<=?3
            ORDER BY ((id >> 10) + duration_ms) DESC LIMIT ?4",
            &[Int(id.into()), Int(first.first), Int(last.last), Int(REQUESTS as i64 + 1)],
            |r| (r.int(0), r.int(1), r.int(2) as f64 / 1e9, r.int(3) != 0))?;
        let cutoff = if bills.len() > REQUESTS { bills.pop().map_or(0, |r| r.1) } else { 0 };
        bills.reverse();
        let mut safe = vec![0.0; levels.len()];
        let (mut paid, mut settled) = (0, 0);
        let mut anchor = false;
        for (i, level) in levels.iter().enumerate() {
            let mut cost = 0.0;
            let mut valid = false;
            let mut missing = false;
            while paid < bills.len() && bills[paid].1 <= level.first {
                let (_, end, fee, unknown) = bills[paid];
                cost += fee;
                missing |= unknown;
                valid |= i > 0 && end > levels[i - 1].last && fee > 0.0;
                paid += 1;
            }
            if i > 0 {
                let prev = &levels[i - 1];
                let delta = level.used - prev.used;
                valid &= !missing && prev.first >= cutoff && level.reset == prev.reset
                    && level.reset > level.first && delta > 0.0 && level.used < 100.0;
                if missing && prev.first >= cutoff {
                    self.segments.retain(|s| s.0 != level.first && levels.get(i + 1).is_none_or(|next| s.0 != next.first));
                }
                if valid && anchor && !prev.broken {
                    self.segments.retain(|s| s.0 != level.first);
                    self.segments.push((level.first, cost, delta));
                }
                anchor = valid;
            }
            if level.reset <= level.last || level.used >= 100.0 { continue; }
            while settled < bills.len() && bills[settled].1 <= level.last - LAG_MS {
                let (start, _, fee, unknown) = bills[settled];
                if !unknown && let Some(k) = levels.partition_point(|l| l.first <= start).checked_sub(1) {
                    safe[k] += fee;
                }
                settled += 1;
            }
            let mut sum = 0.0;
            for j in (0..=i).rev() {
                let earlier = &levels[j];
                if earlier.reset != level.reset || (j < i && earlier.used > levels[j + 1].used) { break; }
                sum += safe[j];
                self.lower = self.lower.max(100.0 * WEIGHT * sum / (level.used - earlier.used + STEP));
            }
        }
        self.segments.sort_unstable_by_key(|s| s.0);
        self.segments.drain(..self.segments.len().saturating_sub(KEEP));
        Ok(())
    }
}
