//! 后台跑的 Gemini Interactions 任务：创建时只有编号，客户端后来查到结束才带着用量。
//! 那时候把用量和费用补回创建它的那条请求，请求、那次尝试和小时汇总在同一个事务里改。
//! 单写事务以最终尝试的 Complete 为幂等标记；先落最终量，再复用重计价和欠账结算。
use std::sync::Arc;

use super::cost::Cell;
use super::query::{usage, usage_state};
use super::writer::{state_code, tokens};
use super::{Store, cost, owed, request_hour};
use crate::plugins::{PluginError, Plugins};
use crate::said::Said;
use crate::store::sqlite::{DbError, Tx, Value};
use crate::types::{Usage, UsageState};

/// 补账的结果。
pub enum Backfill {
    /// 这次补上了用量和费用。
    Done,
    /// 创建它的请求已经有用量，不改。
    Already,
    /// 创建它的请求还没写进库。
    Missing,
}

impl Store {
    /// 把后台任务结束时的用量和费用补回创建它的那条请求。`target` 是创建请求的编号。
    pub fn backfill(&self, plugins: Arc<Plugins>, target: u64, usage: Usage, tier: Option<String>) -> Result<Backfill, DbError> {
        let shared = self.shared.clone();
        let (done, errors) = self.write(move |tx| {
            let (done, account, errors) = record(tx, &plugins, target as i64, usage, tier.as_deref())?;
            if matches!(done, Backfill::Done) {
                shared.refresh_quota(tx, account);
            }
            Ok((done, errors))
        })?;
        self.shared.report_plugins(errors);
        if matches!(done, Backfill::Done) {
            let _ = self.shared.live.send(None);
        }
        Ok(done)
    }
}

const PICK: &str = concat!("SELECT r.channel_id, r.account_id, coalesce(r.sent, r.model), r.key, ",
    cost::hour_protocol_sql!("r"), ",
    r.origin IN ('probe', 'hidden', 'test'), a.seq, a.usage_state,
    a.in_uncached, a.in_cache_read, a.in_cache_write, a.in_cache_write_1h, a.out_tokens, a.out_reasoning
    FROM request r JOIN attempt a ON a.request_id = r.id
    WHERE r.id = ?1 ORDER BY a.seq DESC LIMIT 1");

fn record(tx: &Tx<'_>, plugins: &Arc<Plugins>, request: i64, final_usage: Usage, tier: Option<&str>)
    -> Result<(Backfill, u32, Vec<PluginError>), DbError>
{
    let row = tx.rows(PICK, &[Value::Int(request)], |r| {
        let cell = Cell {
            channel: r.int(0) as u32, account: r.int(1) as u32, model: r.text(2),
            key: r.text(3), protocol: r.int(4) as u8, own: r.int(5) != 0,
        };
        (cell, r.int(6), usage_state(r.int(7)), usage(r, 8))
    })?.pop();
    let Some((cell, seq, state, old)) = row else { return Ok((Backfill::Missing, 0, vec![])) };
    if state == UsageState::Complete {
        return Ok((Backfill::Already, cell.account, vec![]));
    }
    let state = Value::Int(state_code(UsageState::Complete));
    let tier = tier.map_or(Value::Null, Value::Text);
    let totals = tokens(&final_usage);
    let [a, b, c, d, e, f] = totals;
    // finish 清空：这条的用时只到创建返回，输出速率靠它认出补账的请求（见 `super::rate`）。
    tx.cached("UPDATE attempt SET in_uncached = ?1, in_cache_read = ?2, in_cache_write = ?3, in_cache_write_1h = ?4,
        out_tokens = ?5, out_reasoning = ?6, usage_state = ?7, tier_reported = coalesce(?10, tier_reported),
        reasoning_tokens = ?6, cache_read = ?2, finish = NULL WHERE request_id = ?8 AND seq = ?9")?
        .run(&[a, b, c, d, e, f, state, Value::Int(request), Value::Int(seq), tier])?;
    tx.run("UPDATE request_info SET tier_used = coalesce(?1, tier_used) WHERE id = ?2", &[tier, Value::Int(request)])?;
    let context = i64::try_from(final_usage.context()).unwrap_or(i64::MAX);
    tx.run("INSERT INTO attempt_cost_input (request_id,seq,context,time_ms) VALUES (?1,?2,?3,?1 >> 10)
        ON CONFLICT(request_id,seq) DO UPDATE SET context=excluded.context",
        &[Value::Int(request), Value::Int(seq), Value::Int(context)])?;
    // 终态可能订正较早的累计值，包括把一部分输入重新分到缓存。汇总必须允许负差值。
    let previous = tokens(&old);
    let delta = std::array::from_fn(|i| match (totals[i], previous[i]) {
        (Value::Int(new), Value::Int(old)) => Value::Int(new - old),
        _ => unreachable!(),
    });
    let [a, b, c, d, e, f] = delta;
    tx.cached("UPDATE request SET in_uncached = in_uncached + ?1, in_cache_read = in_cache_read + ?2,
        in_cache_write = in_cache_write + ?3, in_cache_write_1h = in_cache_write_1h + ?4,
        out_tokens = out_tokens + ?5, out_reasoning = out_reasoning + ?6, usage_state = ?7 WHERE id = ?8")?
        .run(&[a, b, c, d, e, f, state, Value::Int(request)])?;
    let [hour, channel, account, model, key, protocol, own] = cell.key(request_hour(request));
    tx.cached("UPDATE usage_hourly SET in_uncached = in_uncached + ?1, in_cache_read = in_cache_read + ?2,
        in_cache_write = in_cache_write + ?3, in_cache_write_1h = in_cache_write_1h + ?4,
        out_tokens = out_tokens + ?5, out_reasoning = out_reasoning + ?6
        WHERE hour = ?7 AND channel_id = ?8 AND account_id = ?9 AND model = ?10 AND key = ?11
          AND protocol = ?12 AND own = ?13")?
        .run(&[a, b, c, d, e, f, hour, channel, account, model, key, protocol, own])?;
    if tx.changes() != 1 {
        return Err(DbError::new(1, Said::new("error.db.cost_bucket").with("hour", request_hour(request))));
    }
    let errors = owed::reprice(tx, plugins, request, true, false, None)?
        .ok_or_else(|| DbError::new(1, Said::new("error.feed.nothing")))?;
    Ok((Backfill::Done, cell.account, errors))
}
