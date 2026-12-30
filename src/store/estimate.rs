use std::collections::HashMap;

use super::sqlite::{Db, DbError, Value::Int};
use super::{Shared, Store, lock};
use crate::types::QuotaWindow;

const POINTS: i64 = 3;
const KEEP: usize = 10;
const QUANTILE: f64 = 0.8;
const BAND: (f64, f64) = (0.7, 1.5);
const ROWS: i64 = POINTS * KEEP as i64 * 10 + 2;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS quota_jump (
 account INTEGER, hours INTEGER, seen INTEGER, reset INTEGER, used INTEGER,
 previous INTEGER, delta INTEGER, PRIMARY KEY(account,hours,seen)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS request_finished ON request(account_id, ((id >> 10) + duration_ms));";

pub(super) type Totals = HashMap<(u32, i64), (i64, Option<f64>)>;

fn hours(w: &QuotaWindow) -> Option<i64> {
    match w.label.as_str() {
        "5h" => Some(5),
        "7d" => Some(168),
        _ => None,
    }
}

fn estimate(segments: &[(f64, f64)]) -> Option<f64> {
    let recent = &segments[segments.len().saturating_sub(KEEP)..];
    let mut rates: Vec<_> = recent.iter().map(|(cost, points)| cost / points).collect();
    rates.sort_unstable_by(f64::total_cmp);
    if rates.is_empty() {
        return None;
    }
    let reference = rates[(rates.len() as f64 * QUANTILE).ceil() as usize - 1];
    let (mut sum, mut weight) = (0.0, 0.0);
    for &(cost, points) in recent {
        if (reference * BAND.0..=reference * BAND.1).contains(&(cost / points)) {
            sum += cost;
            weight += points;
        }
    }
    (weight > 0.0).then(|| 100.0 * sum / weight)
}

impl Store {
    pub(crate) fn quota_totals(&self, id: u32, windows: &mut [QuotaWindow]) {
        let totals = lock(&self.shared.estimates);
        for w in windows {
            w.total_usd = hours(w).and_then(|h| totals.get(&(id, h))?.1);
        }
    }

    pub(crate) fn quota_jump(&self, id: u32, old: &QuotaWindow, new: &QuotaWindow) {
        let Some(h) = hours(new) else { return };
        let (seen, previous, reset) = (new.seen_at_ms, old.seen_at_ms, new.reset_at_ms);
        let used = i64::from(new.used_permille);
        let delta = if reset == old.reset_at_ms && reset > seen && seen > previous {
            used - i64::from(old.used_permille)
        } else { 0 };
        let shared = self.shared.clone();
        lock(&self.shared.queue).jobs.push_back(Box::new(move |result| {
            let saved = result.and_then(|db| {
                db.transaction(|tx| {
                    tx.run("INSERT OR REPLACE INTO quota_jump VALUES (?1,?2,?3,?4,?5,?6,?7)",
                        &[Int(id.into()), Int(h), Int(seen), Int(reset), Int(used), Int(previous), Int(delta)])?;
                    tx.run("DELETE FROM quota_jump WHERE account=?1 AND hours=?2 AND seen <=
                        (SELECT seen FROM quota_jump WHERE account=?1 AND hours=?2 ORDER BY seen DESC LIMIT 1 OFFSET ?3)",
                        &[Int(id.into()), Int(h), Int(ROWS)])
                })?;
                shared.calculate(db, id, h)
            });
            if let Err(e) = saved {
                log::warn!("额度跳变写入或估算失败 {id}/{h}h: {e}");
            }
        }));
        self.shared.wake.notify_one();
    }
}

impl Shared {
    pub(super) fn reload_quota(&self, db: &Db) {
        let keys = db.rows("SELECT DISTINCT account,hours FROM quota_jump", &[], |r| (r.int(0) as u32, r.int(1)));
        match keys {
            Ok(keys) => {
                for (id, h) in keys {
                    if let Err(e) = self.calculate(db, id, h) {
                        log::warn!("额度估算失败 {id}/{h}h: {e}");
                    }
                }
            }
            Err(e) => log::warn!("读取额度跳变失败: {e}"),
        }
    }

    pub(super) fn refresh_quota(&self, db: &Db, id: u32, finished: i64) {
        for h in [5, 168] {
            let late = lock(&self.estimates).get(&(id, h)).is_some_and(|v| finished <= v.0);
            if late && let Err(e) = self.calculate(db, id, h) {
                log::warn!("额度估算失败 {id}/{h}h: {e}");
            }
        }
    }

    fn calculate(&self, db: &Db, id: u32, h: i64) -> Result<(), DbError> {
        let jumps = db.rows("SELECT seen,reset,used,previous,delta FROM quota_jump
            WHERE account=?1 AND hours=?2 ORDER BY seen", &[Int(id.into()), Int(h)],
            |r| (r.int(0), r.int(1), r.int(2), r.int(3), r.int(4)))?;
        let mut segments = Vec::new();
        let mut anchor = None;
        let (mut points, mut nano) = (0, 0.0);
        for &(seen, reset, used, previous, delta) in &jumps {
            if !(1..=10).contains(&delta) || used >= 1000 {
                anchor = None;
                continue;
            }
            let start = anchor.map_or(previous, |(at, _, _)| at);
            let mut rows = db.cached("SELECT sum(cost_nano), max(cost_state != 0 OR cost_nano IS NULL),
                max(((id >> 10) + duration_ms) > ?4 AND cost_nano > 0 AND cost_state=0)
                FROM request WHERE account_id=?1 AND ((id >> 10) + duration_ms) > ?2
                AND ((id >> 10) + duration_ms) <= ?3")?;
            rows.bind_all(&[Int(id.into()), Int(start), Int(seen), Int(previous)])?;
            if !rows.step()? || rows.int(2) == 0 || rows.int(1) != 0 {
                anchor = None;
                continue;
            }
            if let Some((at, end, last)) = anchor
                && end == reset && at <= previous && last + delta == used
            {
                points += delta;
                nano += rows.int(0) as f64;
                if points >= POINTS * 10 {
                    segments.push((nano / 1e9, points as f64 / 10.0));
                    (points, nano) = (0, 0.0);
                }
            } else {
                (points, nano) = (0, 0.0);
            }
            anchor = Some((seen, reset, used));
        }
        if let Some(last) = jumps.last() {
            lock(&self.estimates).insert((id, h), (last.0, estimate(&segments)));
        }
        Ok(())
    }
}
