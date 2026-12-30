//! 没算成的花费。花费插件出错或被自动停用时，算钱要用的东西记在 `unbilled`，和请求在同一个事务里写。
//! 合计把它们算进“没有价格”（见 `cost.rs`）。写线程清理时补算，算成一条删一条，再把钱补到请求那一行和小时汇总上。
use std::sync::Arc;

use elaina_plugin::operation;
use serde::{Deserialize, Serialize};

use super::writer::lost_record;
use super::{HOUR_MS, Hour, HourKey, cost};
use crate::plugins::{PRICES, PluginError, Plugins};
use crate::said::Said;
use crate::store::parse::{Parsed, ParsedTry};
use crate::store::redact::HeaderList;
use crate::store::sqlite::{Db, DbError, Tx, Value};
use crate::types::{AttemptFacts, Origin, Protocol, Usage, UsageState};

/// 一个事务补算这么多条。
const CHUNK: usize = 256;

/// 一次尝试里决定价钱的东西。`attempt` 表没有档位，明细也会先过期，所以自己存一份。
#[derive(Serialize, Deserialize)]
struct Owed {
    time_ms: i64,
    seq: u32,
    channel: u32,
    account: u32,
    status: u16,
    #[serde(default)]
    operation: u8,
    sent: String,
    official: Option<String>,
    tier_sent: Option<String>,
    tier_reported: Option<String>,
    usage: Usage,
    state: UsageState,
    context: u64,
    /// 丢了明细的，是合起来的几个请求。有明细的是 0。
    lost: u32,
    cell: Cell,
}

/// 这个请求记在小时汇总的哪一格。
#[derive(Clone, Serialize, Deserialize)]
struct Cell {
    channel: u32,
    account: u32,
    model: String,
    key: String,
    protocol: u8,
    own: bool,
}

/// 首字前失败且没报用量的尝试不进补算队列。
pub(super) fn billed(p: &Parsed) -> impl Iterator<Item = &ParsedTry> {
    let last = p.tries.last().map(|t| t.seq);
    p.tries.iter().filter(move |t| match p.operation {
        operation::ALPHA_SEARCH => last == Some(t.seq) && elaina_plugin::search_billed(t.status, t.rule, p.outcome),
        operation::GENERATE | operation::COMPACT => {
            elaina_plugin::billed(t.status, t.rule, t.facts.ttft_ms.is_some(), t.usage_state != UsageState::Missing)
        }
        _ => false,
    })
}

/// 每次要计费的尝试一行；丢了明细的合成一行。O(尝试数)。
pub(super) fn put(tx: &Tx<'_>, p: &Parsed, key: &HourKey) -> Result<(), DbError> {
    let mut add = tx.cached("INSERT INTO unbilled (request_id, seq, detail) VALUES (?1,?2,?3)")?;
    let mut add = |owed: &Owed| {
        let detail = serde_json::to_string(owed)
            .map_err(|e| DbError::new(1, Said::new("error.db.usage_write").with("detail", e.to_string())))?;
        add.run(&[Value::Int(p.id as i64), Value::Int(owed.seq.into()), Value::Text(&detail)])
    };
    let cell = Cell {
        channel: key.channel,
        account: key.account,
        model: key.model.clone(),
        key: key.client.to_string(),
        protocol: key.protocol as u8,
        own: key.origin.is_own(),
    };
    if p.detail_lost > 0 {
        if p.operation == operation::MODERATION {
            return Ok(());
        }
        return add(&Owed {
            time_ms: p.time_ms,
            seq: 0,
            channel: p.channel_id,
            account: p.account_id,
            status: 0,
            operation: p.operation,
            sent: p.model.clone(),
            official: None,
            tier_sent: None,
            tier_reported: None,
            usage: p.usage,
            state: p.usage_state,
            context: 0,
            lost: p.detail_lost,
            cell,
        });
    }
    billed(p).try_for_each(|t| {
        add(&Owed {
            time_ms: p.time_ms,
            seq: t.seq,
            channel: t.channel_id,
            account: t.account_id,
            status: t.status,
            operation: p.operation,
            sent: t.facts.model_sent.clone(),
            official: t.official.as_deref().map(str::to_owned),
            tier_sent: t.facts.tier_sent.clone(),
            tier_reported: t.facts.tier_reported.clone(),
            usage: t.usage,
            state: t.usage_state,
            context: t.context,
            lost: 0,
            cell: cell.clone(),
        })
    })
}

/// 还原成只有这一次尝试的记录。
fn restore(id: i64, owed: &Owed, plugins: &Arc<Plugins>) -> Parsed {
    let key = HourKey {
        hour: owed.time_ms.div_euclid(HOUR_MS),
        channel: owed.channel,
        account: owed.account,
        model: owed.sent.clone(),
        client: owed.cell.key.as_str().into(),
        origin: Origin::Client,
        // 花费不看接口。
        protocol: Protocol::Chat,
    };
    let hour = Hour { n: owed.lost.into(), usage: owed.usage, ..Hour::default() };
    let mut p = lost_record(&key, &hour, id as u64, plugins);
    p.operation = owed.operation;
    if owed.lost > 0 {
        return p;
    }
    p.time_ms = owed.time_ms;
    p.tries.push(ParsedTry {
        seq: owed.seq,
        channel_id: owed.channel,
        account_id: owed.account,
        channel: "".into(),
        account: "".into(),
        official: owed.official.as_deref().map(Into::into),
        protocol: p.protocol,
        status: owed.status,
        started_ms: None,
        duration_ms: 0,
        rule: 0,
        why: "",
        error: None,
        facts: AttemptFacts {
            model_sent: owed.sent.clone(),
            tier_sent: owed.tier_sent.clone(),
            tier_reported: owed.tier_reported.clone(),
            ..AttemptFacts::default()
        },
        timing: Default::default(),
        final_output: None,
        usage: owed.usage,
        usage_state: owed.state,
        compacted: None,
        context: owed.context,
        req_headers: HeaderList::new(),
        res_headers: HeaderList::new(),
        stream_headers: HeaderList::new(),
        header_trace: None,
        turnstate_removed: false,
        losses: Vec::new(),
    });
    p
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

/// 算成了一次：欠账删掉，请求的钱重算，多出来的补到当时记的那一格。
fn paid(tx: &Tx<'_>, row: i64, request: i64, owed: &Owed, before: cost::Cost) -> Result<(), DbError> {
    tx.run("DELETE FROM unbilled WHERE id = ?1", &[Value::Int(row)])?;
    let now = cost::settled(tx, request, true, true)?;
    let nano = |cost: cost::Cost| cost.nano.unwrap_or_default();
    let priced = if before.nano.is_none() && now.nano.is_some() { owed.lost.max(1) } else { 0 };
    let cell = &owed.cell;
    tx.run(
        "UPDATE usage_hourly SET cost_nano = cost_nano + ?1, n_unpriced = n_unpriced - ?2
         WHERE hour = ?3 AND channel_id = ?4 AND account_id = ?5 AND model = ?6 AND key = ?7 AND protocol = ?8 AND own = ?9",
        &[
            Value::Int(nano(now).saturating_sub(nano(before))),
            Value::Int(priced.into()),
            Value::Int(owed.time_ms.div_euclid(HOUR_MS)),
            Value::Int(cell.channel.into()),
            Value::Int(cell.account.into()),
            Value::Text(&cell.model),
            Value::Text(&cell.key),
            Value::Int(cell.protocol.into()),
            Value::Int(cell.own.into()),
        ],
    )?;
    // 丢了明细的没有这一行。
    let nano = now.nano.map_or(Value::Null, Value::Int);
    let set = "UPDATE request SET cost_nano = ?1, cost_state = ?2 WHERE id = ?3";
    tx.run(set, &[nano, Value::Int(now.state as i64), Value::Int(request)])
}

/// 补算最旧的一批。出错就停：那条排到最后，下次清理再试，免得插件因此被停用。
pub(super) fn settle(db: &Db, plugins: &Arc<Plugins>) -> Result<Settled, DbError> {
    let read = |text: &str| {
        serde_json::from_str::<Owed>(text).map_err(|e| Said::new("error.db.usage_read").with("detail", e.to_string()))
    };
    let sql = "SELECT id, request_id, detail FROM unbilled ORDER BY id LIMIT ?1";
    let rows = db.rows(sql, &[Value::Int(CHUNK as i64)], |r| (r.int(0), r.int(1), read(&r.text(2))))?;
    if rows.is_empty() {
        return Ok(Settled::default());
    }
    db.transaction(|tx| {
        let mut all = Settled::default();
        let made = cost::made(tx)?;
        for (id, request, owed) in &rows {
            let before = cost::settled(tx, *request, true, made)?;
            let (paid_for, mut errors) = match owed {
                Ok(owed) => {
                    let got = plugins.price(&restore(*request, owed, plugins), tx);
                    (Some(owed).filter(|_| !got.unbilled), got.errors)
                }
                Err(why) => {
                    let reason = serde_json::Value::from(why.clone()).to_string();
                    (None, vec![PluginError { plugin: PRICES.to_owned(), reason }])
                }
            };
            if !tx.in_transaction() {
                return Err(DbError::new(13, Said::new("error.db.rolled_back")));
            }
            let Some(owed) = paid_for else {
                let last = "UPDATE unbilled SET id = (SELECT max(id) + 1 FROM unbilled) WHERE id = ?1";
                tx.run(last, &[Value::Int(*id)])?;
                let why = errors.iter_mut().find(|e| e.plugin == PRICES).map(|e| std::mem::take(&mut e.reason));
                let why = why.map_or_else(|| Said::new("error.db.no_plugin"), |why| crate::plugins::said(PRICES, &why));
                let reason = serde_json::Value::from(Said::new("error.db.owed_retry").with("why", why)).to_string();
                all.errors.push(PluginError { plugin: PRICES.to_owned(), reason });
                return Ok(all);
            };
            // 价钱已经算成，跟着它走的插件（预算）没记上：不拖住补算，只报出来。
            all.errors.append(&mut errors);
            all.done += 1;
            paid(tx, *id, *request, owed, before)?;
        }
        all.more = rows.len() == CHUNK;
        Ok(all)
    })
}
