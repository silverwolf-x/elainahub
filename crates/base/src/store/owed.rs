//! 没算成的花费。花费插件出错或被自动停用时，算钱要用的东西记在 `unbilled`，和请求在同一个事务里写。
//! 写线程清理时补算，并在同一个事务更新请求金额和小时分类。
use std::{collections::HashSet, sync::Arc};

use elaina_plugin::operation;
use serde::{Deserialize, Serialize};

use super::writer::lost_record;
use super::cost::{Cell, CostState, MULTIPLE_TRIES, rollback_why};
use super::query::{usage, usage_state};
use super::{HOUR_MS, Hour, HourKey, Store, cost, request_hour};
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
    #[serde(default)]
    outcome: u8,
    sent: String,
    official: Option<String>,
    tier_sent: Option<String>,
    tier_reported: Option<String>,
    usage: Usage,
    state: UsageState,
    context: u64,
    #[serde(default)]
    searches: u32,
    /// 丢了明细的，是合起来的几个请求。有明细的是 0。
    lost: u32,
    #[serde(default)]
    classified: bool,
    #[serde(default)]
    multiple: bool,
    cell: Cell,
}

/// 每次要计费的尝试一行；丢了明细的合成一行。O(尝试数)。
pub fn put(tx: &Tx<'_>, p: &Parsed, key: &HourKey) -> Result<(), DbError> {
    let mut insert = tx.cached("INSERT INTO unbilled (request_id, seq, detail) VALUES (?1,?2,?3)")?;
    let mut add = |owed: &Owed| save(&mut insert, p.id as i64, owed);
    let cell = Cell::from(key);
    if p.detail_lost > 0 {
        return add(&Owed {
            time_ms: p.time_ms,
            seq: 0,
            channel: p.channel_id,
            account: p.account_id,
            status: 0,
            operation: p.operation,
            outcome: p.outcome,
            sent: p.model.clone(),
            official: None,
            tier_sent: None,
            tier_reported: None,
            usage: p.usage,
            state: p.usage_state,
            context: 0,
            searches: 0,
            lost: p.detail_lost,
            classified: true,
            multiple: false,
            cell,
        });
    }
    let multiple = p.multiple_for_cost();
    p.billable_tries().try_for_each(|(_, t)| {
        add(&Owed {
            time_ms: p.time_ms,
            seq: t.seq,
            channel: t.channel_id,
            account: t.account_id,
            status: t.status,
            operation: p.operation,
            outcome: p.outcome,
            sent: t.facts.model_sent.clone(),
            official: t.official.as_deref().map(str::to_owned),
            tier_sent: t.facts.tier_sent.clone(),
            tier_reported: t.facts.tier_reported.clone(),
            usage: t.usage,
            state: t.usage_state,
            context: t.context,
            searches: t.searches,
            lost: 0,
            classified: true,
            multiple,
            cell: cell.clone(),
        })
    })
}

fn save(insert: &mut super::sqlite::Stmt<'_>, request: i64, owed: &Owed) -> Result<(), DbError> {
    let detail = serde_json::to_string(owed)
        .map_err(|e| DbError::new(1, Said::new("error.db.usage_write").with("detail", e.to_string())))?;
    insert.run(&[Value::Int(request), Value::Int(owed.seq.into()), Value::Text(&detail)])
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
        protocol: 0,
    };
    let hour = Hour { n: owed.lost.into(), usage: owed.usage, ..Hour::default() };
    let mut p = lost_record(&key, &hour, id as u64, plugins);
    p.operation = owed.operation;
    p.outcome = owed.outcome;
    if owed.lost > 0 {
        return p;
    }
    p.time_ms = owed.time_ms;
    p.tries.push(attempt(owed));
    p
}

fn attempt(owed: &Owed) -> ParsedTry {
    ParsedTry {
        seq: owed.seq,
        channel_id: owed.channel,
        account_id: owed.account,
        channel: "".into(),
        account: "".into(),
        official: owed.official.as_deref().map(Into::into),
        protocol: Protocol::Chat,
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
        usage: owed.usage,
        usage_state: owed.state,
        compacted: None,
        searches: owed.searches,
        context: owed.context,
        received: 0,
        req_headers: HeaderList::new(),
        res_headers: HeaderList::new(),
        stream_headers: HeaderList::new(),
        header_trace: None,
        losses: Vec::new(),
    }
}

/// 价表里有没有价只看这几样：渠道、官方名、发出去的名字、操作类型。
type Named = (u32, Option<String>, String, u8);

fn named(owed: &Owed) -> Named {
    (owed.channel, owed.official.clone(), owed.sent.clone(), owed.operation)
}

/// `unpriced_only` 只把缺价的尝试交给插件，别的尝试的金额不动。
/// `barren` 是这一轮已经算过、确定没价的。尝试全在里面就什么都不做；只有一次尝试、算完仍没价的记进去，
/// 有几次尝试的不记：整个请求没价，不等于每次都没价。
pub fn reprice(
    tx: &Tx<'_>, plugins: &Arc<Plugins>, request: i64, backfill: bool, unpriced_only: bool,
    barren: Option<&mut HashSet<Named>>,
) -> Result<Option<Vec<PluginError>>, DbError> {
    let Some(before) = cost::of(tx, request as u64)? else { return Ok(None) };
    // 只在插件的表建好以后才能引用它。
    let only = if unpriced_only {
        let missing = cost::missing_price(tx)?;
        format!("AND a.seq IN (SELECT f.seq FROM ft_cost f WHERE f.time_ms = ?2 >> 10 AND f.request_id = ?2 AND {missing})")
    } else {
        String::new()
    };
    let protocol = cost::hour_protocol_sql!("r");
    let sql = format!("SELECT a.seq, a.channel_id, a.account_id, a.status, a.model_sent, a.official, a.tier_sent, a.tier_reported,
        a.in_uncached, a.in_cache_read, a.in_cache_write, a.in_cache_write_1h, a.out_tokens, a.out_reasoning, a.usage_state,
        i.context, r.channel_id, r.account_id, coalesce(r.sent, r.model), r.key, {protocol}, r.origin IN ('probe', 'hidden', 'test'), i.time_ms,
        {MULTIPLE_TRIES}, r.operation, r.outcome,
        (SELECT n FROM attempt_search s WHERE s.request_id = i.request_id AND s.seq = i.seq)
        FROM attempt_cost_input i JOIN attempt a USING (request_id, seq) JOIN request r ON r.id = i.request_id
        WHERE i.request_id = ?2 AND a.why <> ?1 {only} ORDER BY i.seq");
    let rollback = rollback_why();
    let rows = tx.rows(&sql, &[Value::Text(&rollback), Value::Int(request)], |r| {
        let text = |column| (!r.is_null(column)).then(|| r.text(column));
        Owed {
            time_ms: r.int(22),
            seq: r.int(0) as u32,
            channel: r.int(1) as u32,
            account: r.int(2) as u32,
            status: r.int(3) as u16,
            operation: r.int(24) as u8,
            outcome: r.int(25) as u8,
            sent: r.text(4),
            official: text(5),
            tier_sent: text(6),
            tier_reported: text(7),
            usage: usage(r, 8),
            state: usage_state(r.int(14)),
            context: r.int(15) as u64,
            searches: r.int(26) as u32,
            lost: 0,
            classified: true,
            multiple: r.int(23) != 0,
            cell: Cell {
                channel: r.int(16) as u32, account: r.int(17) as u32, model: r.text(18),
                key: r.text(19), protocol: r.int(20) as u8, own: r.int(21) != 0,
            },
        }
    })?;
    let Some(first) = rows.first() else { return Ok(None) };
    if barren.as_ref().is_some_and(|known| rows.iter().all(|owed| known.contains(&named(owed)))) {
        return Ok(Some(Vec::new()));
    }
    let got = plugins.price(&restore_request(request, first, &rows[1..], plugins), tx);
    if backfill && (got.unbilled || !plugins.prices_wanted()) {
        // 终态用量不能因为价格插件暂时不可用而回滚；旧费用和旧快照均不能再使用。
        if !tx.in_transaction() {
            return Err(DbError::new(13, Said::new("error.db.rolled_back")));
        }
        tx.run("DELETE FROM unbilled WHERE request_id = ?1", &[Value::Int(request)])?;
        if got.unbilled {
            let mut insert = tx.cached("INSERT INTO unbilled (request_id, seq, detail) VALUES (?1,?2,?3)")?;
            for row in &rows {
                save(&mut insert, request, row)?;
            }
        }
        let now = cost::settled(tx, request, true, false, false)?;
        cost::replace(tx, request, &first.cell, request_hour(request), 1, 1, before, now)?;
        return Ok(Some(got.errors));
    }
    if got.unbilled {
        let why = got.errors.into_iter().next()
            .map_or_else(|| Said::new("error.db.no_plugin"), |e| crate::plugins::said(&e.plugin, &e.reason));
        return Err(DbError::new(1, why));
    }
    paid(tx, request, first, Some(before))?;
    if let Some(known) = barren
        && rows.len() == 1
        && cost::of(tx, request as u64)?.is_some_and(|now| now.state == CostState::Unpriced)
    {
        known.insert(named(first));
    }
    Ok(Some(got.errors))
}

impl Store {
    pub fn reprice(&self, plugins: Arc<Plugins>, id: u64) -> Result<bool, DbError> {
        let Some(errors) = self.write(move |tx| reprice(tx, &plugins, id as i64, false, false, None))? else { return Ok(false) };
        self.shared.report_plugins(errors);
        let shared = self.shared.clone();
        self.write(move |tx| {
            let account = tx.int("SELECT account_id FROM request WHERE id=?1", &[Value::Int(id as i64)])?;
            shared.refresh_quota(tx, account as u32);
            Ok(())
        })?;
        let _ = self.shared.live.send(None);
        Ok(true)
    }
}

/// 补算一批的结果。
#[derive(Default)]
pub struct Settled {
    /// 算成了几条。
    pub done: usize,
    pub accounts: HashSet<u32>,
    /// 要不要接着算下一批。
    pub more: bool,
    pub errors: Vec<PluginError>,
    /// 重算时第一个没算成的原因。
    pub failed: Option<DbError>,
}

/// 重算扫到哪了：先“部分”里有缺价尝试的，再“未定价”的，各按请求编号往后。
pub type Cursor = (CostState, i64);
pub const START: Cursor = (CostState::Partial, 0);

/// 价格变了以后，把明细还在、缺价的请求按现价重算。已经算好的尝试不交给插件，金额不变；仍没价的原样留着。
/// “未定价”里没有计价输入、填了价也算不了的，归到“部分”。返回下一块从哪取，`None` 是扫完了。
/// 一个请求一个事务：金额、尝试、小时汇总和分类一起改，中途退出后再扫不会重复算。
/// 同一块里，名字已经算出没价的“未定价”请求只读不算，也不写库。
/// 走分类索引和插件表主键，整轮读 O(未定价请求数 + 部分请求数 × 尝试数)，调插件和写库 O(补上价的请求数 + 块数 × 每块没价的名字数 + 有几次尝试的请求数 + 部分请求数)。
/// 结果记进 `all`：中途遇到磁盘类错误返回 `Err` 时，已经提交的请求仍在里面。
pub fn recost(db: &Db, plugins: &Arc<Plugins>, (state, after): Cursor, all: &mut Settled) -> Result<Option<Cursor>, DbError> {
    if !cost::made(db)? {
        return Ok(None);
    }
    let missing = cost::missing_price(db)?;
    let protocol = cost::hour_protocol_sql!("r");
    let sql = format!(
        "SELECT c.request_id, c.pending = 0 AND (c.state = ?3 OR EXISTS
           (SELECT 1 FROM ft_cost f WHERE f.time_ms = c.request_id >> 10 AND f.request_id = c.request_id AND {missing})),
           r.channel_id, r.account_id, coalesce(r.sent, r.model), r.key, {protocol}, r.origin IN ('probe', 'hidden', 'test')
         FROM request_cost c JOIN request r ON r.id = c.request_id
         WHERE c.state = ?1 AND c.request_id > ?2 ORDER BY c.request_id LIMIT ?4"
    );
    let found = db.rows(
        &sql,
        &[
            Value::Int(state as i64), Value::Int(after), Value::Int(CostState::Unpriced as i64), Value::Int(CHUNK as i64),
        ],
        |r| (r.int(0), r.int(1) != 0, Cell {
            channel: r.int(2) as u32, account: r.int(3) as u32, model: r.text(4), key: r.text(5),
            protocol: r.int(6) as u8, own: r.int(7) != 0,
        }),
    )?;
    let next = match found.last() {
        Some((last, ..)) if found.len() == CHUNK => Some((state, *last)),
        _ => (state == CostState::Partial).then_some((CostState::Unpriced, 0)),
    };
    let mut barren = HashSet::new();
    for (request, _, cell) in found.into_iter().filter(|(_, wanted, _)| *wanted) {
        let priced = db.transaction(|tx| {
            let Some(before) = cost::of(tx, request as u64)? else { return Ok((Vec::new(), false)) };
            let known = (state == CostState::Unpriced).then_some(&mut barren);
            let errors = match reprice(tx, plugins, request, false, state == CostState::Partial, known)? {
                Some(errors) => errors,
                None => {
                    if state == CostState::Unpriced {
                        let now = cost::Cost { state: CostState::Partial, ..before };
                        cost::replace(tx, request, &cell, request_hour(request), 1, 1, before, now)?;
                    }
                    Vec::new()
                }
            };
            Ok((errors, cost::of(tx, request as u64)? != Some(before)))
        });
        match priced {
            Ok((errors, changed)) => {
                all.errors.extend(errors);
                if changed {
                    all.done += 1;
                    all.accounts.insert(cell.account);
                }
            }
            Err(e) if e.is_environment() => return Err(e),
            // 一个算不成不挡住后面的。一块只报一次，免得插件坏了时刷屏。
            Err(e) => {
                if all.failed.is_none() {
                    all.failed = Some(e);
                }
            }
        }
    }
    Ok(next)
}

fn restore_request(request: i64, first: &Owed, rest: &[Owed], plugins: &Arc<Plugins>) -> Parsed {
    let mut parsed = restore(request, first, plugins);
    parsed.tries.extend(rest.iter().map(attempt));
    parsed
}

fn paid(tx: &Tx<'_>, request: i64, owed: &Owed, saved: Option<cost::Cost>) -> Result<(), DbError> {
    if !tx.in_transaction() {
        return Err(DbError::new(13, Said::new("error.db.rolled_back")));
    }
    let listed = i64::from(saved.is_some());
    let before = saved.unwrap_or_else(|| {
        let state = if owed.classified { cost::CostState::Pending } else { cost::CostState::Unclassified };
        cost::Cost { state, pending: true, nano: None }
    });
    tx.cached("DELETE FROM unbilled WHERE request_id = ?1")?.run(&[Value::Int(request)])?;
    let token_priced = operation::token_priced(owed.operation);
    let mut now = cost::settled(tx, request, true, true, owed.multiple && token_priced)?;
    if now.state == cost::CostState::Off {
        return Err(DbError::new(1, Said::new("error.feed.nothing")));
    }
    if token_priced && owed.lost > 0 && now.nano.is_some() {
        now.state = cost::CostState::Partial;
    }
    let hour = if owed.lost > 0 || !owed.classified { owed.time_ms.div_euclid(HOUR_MS) } else { request_hour(request) };
    cost::replace(tx, request, &owed.cell, hour, owed.lost.max(1).into(), listed, before, now)
}

/// 同一请求的欠账一次补齐，失败的请求排到队尾。
pub fn settle(db: &Db, plugins: &Arc<Plugins>) -> Result<Settled, DbError> {
    let requests = db.rows("SELECT request_id FROM unbilled ORDER BY id LIMIT ?1", &[Value::Int(CHUNK as i64)], |r| r.int(0))?;
    if requests.is_empty() {
        return Ok(Settled::default());
    }
    db.transaction(|tx| {
        let mut all = Settled::default();
        let mut seen = HashSet::with_capacity(requests.len());
        for request in requests.into_iter().filter(|id| seen.insert(*id)) {
            let key = [Value::Int(request)];
            let rows = tx.rows("SELECT detail FROM unbilled WHERE request_id = ?1 ORDER BY id", &key, |r| {
                serde_json::from_str::<Owed>(&r.text(0))
            })?.into_iter().collect::<Result<Vec<_>, _>>();
            let result = match rows {
                Ok(rows) => {
                    let Some(first) = rows.first() else { continue };
                    let saved = cost::of(tx, request as u64)?;
                    if saved.is_none() && first.lost == 0 && !first.classified {
                        // 旧版会逐次补算。明细已删后，无法确认这个请求已经汇总了多少钱。
                        Said::new("bill.reprice_missing")
                    } else {
                        let mut got = plugins.price(&restore_request(request, first, &rows[1..], plugins), tx);
                        if !got.unbilled {
                            paid(tx, request, first, saved)?;
                            all.errors.append(&mut got.errors);
                            all.done += rows.len();
                            all.accounts.insert(first.cell.account);
                            continue;
                        }
                        if !tx.in_transaction() {
                            return Err(DbError::new(13, Said::new("error.db.rolled_back")));
                        }
                        got.errors.iter().find(|e| e.plugin == PRICES)
                            .map_or_else(|| Said::new("error.db.no_plugin"), |e| crate::plugins::said(&e.plugin, &e.reason))
                    }
                }
                Err(e) => Said::new("error.db.usage_read").with("detail", e.to_string()),
            };
            let last = tx.int("SELECT max(id) FROM unbilled", &[])?;
            tx.run("UPDATE unbilled SET id = id + ?1 WHERE request_id = ?2", &[Value::Int(last), key[0]])?;
            let reason = serde_json::Value::from(Said::new("error.db.owed_retry").with("why", result)).to_string();
            all.errors.push(PluginError { plugin: PRICES.to_owned(), reason });
            return Ok(all);
        }
        all.more = tx.int("SELECT EXISTS (SELECT 1 FROM unbilled)", &[])? != 0;
        Ok(all)
    })
}
