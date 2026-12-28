//! 没算成的花费。花费插件出错或被自动停用时，算钱要用的东西记在 `unbilled`，和请求在同一个事务里写。
//! 合计把它们算进“没有价格”（见 `cost.rs`）。写线程清理时补算，算成一条删一条。
use std::sync::Arc;

use elaina_plugin::operation;
use serde::{Deserialize, Serialize};

use super::writer::lost_record;
use super::{HOUR_MS, Hour, HourKey};
use crate::plugins::{PRICES, PluginError, Plugins};
use crate::said::Said;
use crate::store::parse::{Parsed, ParsedTry};
use crate::store::redact::HeaderList;
use crate::store::sqlite::{Db, DbError, Stmt, Tx, Value};
use crate::types::{AttemptFacts, Origin, Protocol, Usage, UsageState};

/// 一个事务补算这么多条。
const CHUNK: usize = 256;

/// 一次尝试里决定价钱的东西。`attempt` 表没有档位，明细也会先过期，所以自己存一份。
#[derive(Serialize, Deserialize)]
struct Owed {
    seq: u8,
    status: u16,
    sent: String,
    official: Option<String>,
    tier_sent: Option<String>,
    tier_reported: Option<String>,
    usage: Usage,
    state: UsageState,
    context: u64,
}

/// 每次要计费的尝试一行；丢了明细的合成一行，`request_id` 是空的。O(尝试数)。
pub(super) fn put(tx: &Tx<'_>, p: &Parsed) -> Result<(), DbError> {
    let mut add = tx.cached(
        "INSERT INTO unbilled (time_ms, request_id, seq, channel_id, account_id, model, client, n, detail)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
    )?;
    let mut add = |(channel, account): (u32, u32), model: &str, owed: &Owed| {
        let lost = p.detail_lost > 0;
        let detail = serde_json::to_string(owed).map_err(|e| DbError::new(1, Said::new("error.db.usage_write").with("detail", e.to_string())))?;
        add.run(&[
            Value::Int(p.time_ms),
            if lost { Value::Null } else { Value::Int(p.id as i64) },
            Value::Int(owed.seq.into()),
            Value::Int(channel.into()),
            Value::Int(account.into()),
            Value::Text(model),
            Value::Text(&p.client),
            Value::Int(p.detail_lost.max(1).into()),
            Value::Text(&detail),
        ])
    };
    if p.detail_lost > 0 {
        let owed = Owed {
            seq: 0,
            status: 0,
            sent: String::new(),
            official: None,
            tier_sent: None,
            tier_reported: None,
            usage: p.usage,
            state: p.usage_state,
            context: 0,
        };
        return add((p.channel_id, p.account_id), &p.model, &owed);
    }
    if !matches!(p.operation, operation::GENERATE | operation::COMPACT) {
        return Ok(());
    }
    // 失败又没报用量的不计费，和 `cost` 一样。
    let billed = |t: &&ParsedTry| t.usage_state != UsageState::Missing || (200..300).contains(&t.status);
    p.tries.iter().filter(billed).try_for_each(|t| {
        let owed = Owed {
            seq: t.seq,
            status: t.status,
            sent: t.facts.model_sent.clone(),
            official: t.official.as_deref().map(str::to_owned),
            tier_sent: t.facts.tier_sent.clone(),
            tier_reported: t.facts.tier_reported.clone(),
            usage: t.usage,
            state: t.usage_state,
            context: t.context,
        };
        add((t.channel_id, t.account_id), t.official.as_deref().unwrap_or(&t.facts.model_sent), &owed)
    })
}

/// 还原成只有这一次尝试的记录。小时汇总只往上加，所以逐次补和当时一起算的结果相同。
fn restore(row: &Stmt<'_>, plugins: &Arc<Plugins>) -> Result<Parsed, Said> {
    let owed: Owed = serde_json::from_str(&row.text(8)).map_err(|e| Said::new("error.db.usage_read").with("detail", e.to_string()))?;
    let id = |at| u32::try_from(row.int(at)).unwrap_or_default();
    let time_ms = row.int(1);
    let key = HourKey {
        hour: time_ms.div_euclid(HOUR_MS),
        channel: id(3),
        account: id(4),
        model: row.text(5),
        client: row.text(6).into(),
        origin: Origin::Client,
        // 花费不看接口。
        protocol: Protocol::Chat,
    };
    let hour = Hour { n: row.int(7).unsigned_abs(), usage: owed.usage, ..Hour::default() };
    let mut p = lost_record(&key, &hour, plugins);
    if row.is_null(2) {
        return Ok(p);
    }
    p.id = row.int(2) as u64;
    p.time_ms = time_ms;
    p.detail_lost = 0;
    p.tries.push(ParsedTry {
        seq: owed.seq,
        channel_id: key.channel,
        account_id: key.account,
        channel: "".into(),
        account: "".into(),
        official: owed.official.map(Into::into),
        protocol: p.protocol,
        status: owed.status,
        duration_ms: 0,
        rule: 0,
        why: "",
        facts: AttemptFacts {
            model_sent: owed.sent,
            tier_sent: owed.tier_sent,
            tier_reported: owed.tier_reported,
            ..AttemptFacts::default()
        },
        usage: owed.usage,
        usage_state: owed.state,
        compacted: None,
        context: owed.context,
        req_headers: HeaderList::new(),
        res_headers: HeaderList::new(),
        stream_headers: HeaderList::new(),
        turnstate_removed: false,
        losses: Vec::new(),
    });
    Ok(p)
}

/// 补算一批的结果。
#[derive(Default)]
pub(super) struct Settled {
    /// 算成了几条。
    pub done: usize,
    /// 要不要接着算下一批。
    pub more: bool,
    pub errors: Vec<PluginError>,
}

/// 补算最旧的一批。出错就停：那条排到最后，下次清理再试，免得插件因此被停用。
pub(super) fn settle(db: &Db, plugins: &Arc<Plugins>) -> Result<Settled, DbError> {
    let sql = "SELECT id, time_ms, request_id, channel_id, account_id, model, client, n, detail
        FROM unbilled ORDER BY id LIMIT ?1";
    let rows = db.rows(sql, &[Value::Int(CHUNK as i64)], |r| (r.int(0), restore(r, plugins)))?;
    if rows.is_empty() {
        return Ok(Settled::default());
    }
    db.transaction(|tx| {
        let mut all = Settled::default();
        for (id, owed) in &rows {
            let (failed, mut errors) = match owed {
                Ok(p) => {
                    let got = plugins.price(p, tx);
                    (got.unbilled, got.errors)
                }
                Err(why) => (true, vec![PluginError { plugin: PRICES.to_owned(), reason: serde_json::Value::from(why.clone()).to_string() }]),
            };
            if !tx.in_transaction() {
                return Err(DbError::new(13, Said::new("error.db.rolled_back")));
            }
            if failed {
                let last = "UPDATE unbilled SET id = (SELECT max(id) + 1 FROM unbilled) WHERE id = ?1";
                tx.run(last, &[Value::Int(*id)])?;
                let why = errors.iter_mut().find(|e| e.plugin == PRICES).map(|e| std::mem::take(&mut e.reason));
                let why = why.map_or_else(|| Said::new("error.db.no_plugin"), |why| crate::plugins::said(PRICES, &why));
                let reason = serde_json::Value::from(Said::new("error.db.owed_retry").with("why", why)).to_string();
                all.errors.push(PluginError { plugin: PRICES.to_owned(), reason });
                return Ok(all);
            }
            // 价钱已经算成，跟着它走的插件（预算）没记上：不拖住补算，只报出来。
            all.errors.append(&mut errors);
            all.done += 1;
            tx.run("DELETE FROM unbilled WHERE id = ?1", &[Value::Int(*id)])?;
        }
        all.more = rows.len() == CHUNK;
        Ok(all)
    })
}
