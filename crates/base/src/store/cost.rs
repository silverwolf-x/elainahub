//! 花费。钱由 `cost` 插件算好，每次尝试一行，存在它自己的表里。写线程在同一个事务里把它加进请求那一行和小时汇总，
//! 合计、排序和看板只读那两处。列表的计价标记和账单算式读插件的表。
//! `unbilled` 记录尚未完成的计价。请求分类和小时统计随金额在同一个事务更新。
use elaina_plugin::{operation, outcome};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};
use serde_json::{Value as Json, json};

use super::{HourKey, request_hour, writer::state_code};
use crate::forward::events::ROLLBACK_WHY;
use crate::plugins::Plugins;
use crate::said::Said;
use crate::store::sqlite::{Db, DbError, Stmt, Tx, Value};
use crate::types::{HeaderSend, RequestView, UsageState};

pub(super) const NANO: f64 = 1e9;
/// `ft_cost` 的 `state`，含义见 `cost` 的清单。
const PARTIAL: i64 = 1;
const UNPRICED: i64 = 2;
const UNKNOWN: i64 = 3;
const CACHE_GUESSED: i64 = 4;
const CAPPED: i64 = 5;
const HEAD_TRACE: &str =
    "LEFT JOIN header_trace h ON a.seq BETWEEN 1 AND 255 AND h.key = ((a.request_id << 8) | a.seq)";
pub(super) const MULTIPLE_TRIES: &str =
    "EXISTS (SELECT 1 FROM attempt WHERE request_id = r.id AND why <> ?1 LIMIT 1 OFFSET 1)";

pub(super) fn rollback_why() -> String {
    json!(Said::new(ROLLBACK_WHY)).to_string()
}

fn confirmed_unsent(row: &Stmt<'_>, at: i32) -> bool {
    !row.is_null(at) && row.int(at) == HeaderSend::NotSent as i64
}

pub(super) fn search_billable(status: u16, rule: u8, result: u8, may_have_sent: bool) -> bool {
    may_have_sent && (elaina_plugin::search_billed(status, rule, result)
        || elaina_plugin::search_uncertain(status, rule, result))
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CostState {
    Ok = 0,
    /// 用量不全、缺少档位价格、金额封顶或有一部分没算出来。
    Partial = 1,
    /// 没有价格。
    Unpriced = 2,
    /// 缺少用量，或按次调用的结果不明。
    Unknown = 3,
    /// 当时没开计价。
    Off = 4,
    Pending = 5,
    #[default]
    Unclassified = 6,
}

impl CostState {
    pub(super) const ALL: [Self; 7] = [
        Self::Ok, Self::Partial, Self::Unpriced, Self::Unknown, Self::Off, Self::Pending, Self::Unclassified,
    ];

    /// 界面合成“费用不全”的几个状态。
    pub const INCOMPLETE: [Self; 3] = [Self::Partial, Self::Unknown, Self::Unclassified];

    pub(super) fn from_code(code: i64) -> Self {
        Self::ALL.get(code as usize).copied().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct CostCounts([u64; 7]);

impl CostCounts {
    pub fn add(&mut self, state: CostState, count: u64) {
        self.0[state as usize] += count;
    }

    pub fn total(self) -> u64 {
        self.0.into_iter().sum()
    }
}

impl Serialize for CostCounts {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_map(None)?;
        for (state, n) in CostState::ALL.into_iter().zip(self.0).filter(|(_, n)| *n > 0) {
            out.serialize_entry(&state, &n)?;
        }
        out.end()
    }
}

/// 一个请求的钱，含每一次尝试。
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Cost {
    /// 十亿分之一美元。旧记录的金额可能有值但分类已不可考。
    pub nano: Option<i64>,
    pub state: CostState,
    pub pending: bool,
}

impl Cost {
    pub fn usd(self) -> Option<f64> {
        self.nano.map(|nano| nano as f64 / NANO)
    }
}

/// 数字太大时 SQLite 会给浮点数。
pub fn real(row: &Stmt<'_>, at: i32) -> f64 {
    match row.column(at) {
        Value::Int(v) => v as f64,
        Value::Real(v) => v,
        _ => 0.0,
    }
}

/// 从第 `at` 列起：金额、分类、是否待补算。
pub fn cost(row: &Stmt<'_>, at: i32) -> Cost {
    Cost {
        nano: (!row.is_null(at)).then(|| row.int(at)),
        state: if row.is_null(at + 1) { CostState::Unclassified } else { CostState::from_code(row.int(at + 1)) },
        pending: row.int(at + 2) != 0,
    }
}

/// 一个请求花了多少。还没落盘是 `None`。
pub fn of(db: &Db, id: u64) -> Result<Option<Cost>, DbError> {
    let id = Value::Int(i64::try_from(id).unwrap_or(i64::MAX));
    Ok(db.rows(
        "SELECT r.cost_nano, c.state, c.pending FROM request r LEFT JOIN request_cost c ON c.request_id = r.id WHERE r.id = ?1",
        &[id], |r| cost(r, 0),
    )?.pop())
}

/// 插件的表建好了没有。`ft_cost_price` 最后建。
pub fn made(db: &Db) -> Result<bool, DbError> {
    Ok(db.int("SELECT count(*) FROM sqlite_master WHERE name = 'ft_cost_price'", &[])? > 0)
}

/// 按主键扫描一次已记账的尝试。每条只访问一次，金额用整数累加。
pub fn settled(db: &Db, id: i64, billed: bool, made: bool, multiple: bool) -> Result<Cost, DbError> {
    let pending = db.int("SELECT EXISTS (SELECT 1 FROM unbilled WHERE request_id = ?1)", &[Value::Int(id)])? != 0;
    let (mut sum, mut estimated, mut missing_price, mut missing_usage, mut unclassified) =
        (None::<i64>, false, false, false, false);
    if made {
        let mut rows = db.cached("SELECT cost_nano, state FROM ft_cost WHERE time_ms = ?1 AND request_id = ?2")?;
        rows.bind_all(&[Value::Int(id >> 10), Value::Int(id)])?;
        while rows.step()? {
            if rows.is_null(0) {
                missing_price |= rows.int(1) == UNPRICED;
                missing_usage |= rows.int(1) == UNKNOWN;
                unclassified |= !matches!(rows.int(1), UNPRICED | UNKNOWN);
            } else {
                let total = sum.unwrap_or_default();
                let nano = rows.int(0);
                estimated |= state_of(rows.int(1)) != CostState::Ok || total.checked_add(nano).is_none();
                sum = Some(total.saturating_add(nano));
            }
        }
    }
    use CostState::{Off, Ok as Exact, Partial, Pending, Unknown, Unpriced};
    let (state, nano) = match sum {
        None if missing_usage && multiple => (Partial, None),
        None if missing_price => (Unpriced, None),
        None if missing_usage => (Unknown, None),
        None if pending => (Pending, None),
        None if unclassified => (CostState::Unclassified, None),
        None if billed => (Off, None),
        None => (Exact, Some(0)),
        Some(_) if missing_price || missing_usage || pending || estimated || unclassified => (Partial, sum.filter(|&nano| nano != 0)),
        Some(_) => (Exact, sum),
    };
    Ok(Cost { nano, state, pending })
}

fn state_of(code: i64) -> CostState {
    match code {
        PARTIAL | CACHE_GUESSED | CAPPED => CostState::Partial,
        UNPRICED => CostState::Unpriced,
        UNKNOWN => CostState::Unknown,
        0 => CostState::Ok,
        _ => CostState::Unclassified,
    }
}

pub(super) const TABLES: &str = "
CREATE TABLE IF NOT EXISTS request_cost (
  request_id INTEGER PRIMARY KEY, state INTEGER NOT NULL, pending INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS request_cost_state ON request_cost (state, request_id);
CREATE TABLE IF NOT EXISTS attempt_cost_input (
  request_id INTEGER NOT NULL, seq INTEGER NOT NULL, context INTEGER NOT NULL, time_ms INTEGER NOT NULL,
  PRIMARY KEY (request_id, seq)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS usage_cost_hourly (
  hour INTEGER NOT NULL, channel_id INTEGER NOT NULL, account_id INTEGER NOT NULL,
  model TEXT NOT NULL, key TEXT NOT NULL, protocol INTEGER NOT NULL, own INTEGER NOT NULL,
  state INTEGER NOT NULL, n INTEGER NOT NULL, listed INTEGER NOT NULL,
  PRIMARY KEY (hour, channel_id, account_id, model, key, protocol, own, state)) WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS request_cost_delete BEFORE DELETE ON request BEGIN
  UPDATE usage_cost_hourly SET listed = listed - 1
   WHERE hour = (OLD.id >> 10) / 3600000 AND channel_id = OLD.channel_id AND account_id = OLD.account_id
     AND model = coalesce(OLD.sent, OLD.model) AND key = OLD.key AND protocol = OLD.protocol
     AND own = (OLD.origin IN ('probe', 'hidden', 'test'))
     AND state = (SELECT state FROM request_cost WHERE request_id = OLD.id);
  DELETE FROM request_cost WHERE request_id = OLD.id;
  DELETE FROM attempt_cost_input WHERE request_id = OLD.id;
END;";

pub fn open(tx: &Tx<'_>) -> Result<(), DbError> {
    tx.exec(TABLES)?;
    tx.run("INSERT OR IGNORE INTO meta SELECT 'cost_history_end', coalesce(max(id), 0) FROM request", &[])?;
    tx.run("INSERT OR IGNORE INTO meta VALUES ('cost_history_after', 0)", &[])
}

/// 从留存的请求和尝试重建分类。只推进本次提交的数据范围。
pub(super) fn recover_history(db: &Db) -> Result<Option<bool>, DbError> {
    const CHUNK: usize = 256;
    let from = db.int("SELECT value FROM meta WHERE key = 'cost_history_after'", &[])?;
    let stop = db.int("SELECT value FROM meta WHERE key = 'cost_history_end'", &[])?;
    if from >= stop {
        return Ok(None);
    }
    db.transaction(|tx| {
        let sql = format!("SELECT r.id, r.cost_nano, r.cost_state, r.operation,
             r.channel_id, r.account_id, coalesce(r.sent, r.model), r.key, r.protocol, r.origin IN ('probe', 'hidden', 'test'),
             {MULTIPLE_TRIES}, r.outcome
             FROM request r WHERE r.id > ?2 AND r.id <= ?3 AND NOT EXISTS
               (SELECT 1 FROM request_cost c WHERE c.request_id = r.id)
             ORDER BY r.id LIMIT ?4");
        let rollback = rollback_why();
        let rows = tx.rows(&sql, &[Value::Text(&rollback), Value::Int(from), Value::Int(stop), Value::Int(CHUNK as i64)], |r| {
            (r.int(0), (!r.is_null(1)).then(|| r.int(1)), CostState::from_code(r.int(2)), r.int(3) as u8,
                Cell { channel: r.int(4) as u32, account: r.int(5) as u32, model: r.text(6), key: r.text(7),
                    protocol: r.int(8) as u8, own: r.int(9) != 0 }, r.int(10) != 0, r.int(11) as u8)
        })?;
        let made = made(tx)?;
        let mut attempts = tx.cached(&format!(
            "SELECT a.seq, a.status, a.rule, a.ttft_ms, a.usage_state, h.send FROM attempt a
             {HEAD_TRACE} WHERE a.request_id = ?1 AND a.why <> ?2 ORDER BY a.seq DESC"
        ))?;
        for (id, nano, old, op, cell, multiple, result) in &rows {
            let search = *op == operation::ALPHA_SEARCH;
            let token_priced = operation::token_priced(*op);
            let multiple = *multiple && token_priced;
            let mut billed = false;
            let mut missing_cancel = None;
            if search || token_priced {
                attempts.bind_all(&[Value::Int(*id), Value::Text(&rollback)])?;
                let mut canceled = *result == outcome::CANCELED;
                while attempts.step()? {
                    let status = attempts.int(1) as u16;
                    let rule = attempts.int(2) as u8;
                    let has_usage = attempts.int(4) != state_code(UsageState::Missing);
                    let sent = !confirmed_unsent(&attempts, 5);
                    let sent_cancel = canceled && sent;
                    billed = if search {
                        search_billable(status, rule, *result, sent)
                    } else {
                        sent && elaina_plugin::billed(status, rule, !attempts.is_null(3), has_usage, sent_cancel)
                    };
                    if billed {
                        if sent_cancel && (search || status == 0 && rule == 0 && !has_usage) {
                            missing_cancel = Some(attempts.int(0));
                        }
                        break;
                    }
                    if search {
                        break;
                    }
                    canceled = false;
                }
                attempts.reset();
            }
            let observed = settled(tx, *id, billed, made, multiple)?;
            if let Some(seq) = missing_cancel {
                // 无用量时不会查长上下文价。已选中的尝试也供账单和重算使用。
                tx.cached("INSERT OR IGNORE INTO attempt_cost_input VALUES (?1, ?2, 0, ?3)")?
                    .run(&[Value::Int(*id), Value::Int(seq), Value::Int(*id >> 10)])?;
                if *old != CostState::Off {
                    let state = if multiple { CostState::Partial } else { CostState::Unknown };
                    let before = Cost { nano: *nano, ..Cost::default() };
                    let now = Cost { state, nano: nano.filter(|&n| n != 0), ..observed };
                    replace(tx, *id, cell, request_hour(*id), 1, 1, before, now)?;
                    continue;
                }
            }
            let state = match (nano, observed.state) {
                (Some(_), state) if *nano == observed.nano => state,
                (None, CostState::Partial) if observed.nano.is_none() => CostState::Partial,
                (Some(_), _) if *old == CostState::Partial => CostState::Partial,
                (Some(_), _) | (None, CostState::Ok | CostState::Partial) => CostState::Unclassified,
                (None, CostState::Off) if matches!(old, CostState::Off | CostState::Unknown | CostState::Unpriced) => *old,
                (None, CostState::Off) => CostState::Unclassified,
                (None, state) => state,
            };
            classify(tx, *id, Cost { state, nano: *nano, ..observed })?;
            count_hour(tx, cell, request_hour(*id), state, 1, 1)?;
        }
        let more = rows.len() == CHUNK;
        let after = if more { rows[CHUNK - 1].0 } else { stop };
        tx.run("UPDATE meta SET value = ?1 WHERE key = 'cost_history_after'", &[Value::Int(after)])?;
        Ok(Some(more))
    })
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Cell {
    pub channel: u32,
    pub account: u32,
    pub model: String,
    pub key: String,
    pub protocol: u8,
    pub own: bool,
}

impl From<&HourKey> for Cell {
    fn from(key: &HourKey) -> Self {
        Self {
            channel: key.channel, account: key.account, model: key.model.clone(), key: key.client.to_string(),
            protocol: key.protocol as u8, own: key.origin.is_own(),
        }
    }
}

impl Cell {
    pub fn key(&self, hour: i64) -> [Value<'_>; 7] {
        [
            Value::Int(hour), Value::Int(self.channel.into()), Value::Int(self.account.into()),
            Value::Text(&self.model), Value::Text(&self.key), Value::Int(self.protocol.into()), Value::Int(self.own.into()),
        ]
    }
}

pub(super) fn count_hour(
    tx: &Tx<'_>, cell: &Cell, hour: i64, state: CostState, n: i64, listed: i64,
) -> Result<(), DbError> {
    if state == CostState::Unclassified {
        return Ok(());
    }
    let [bucket, channel, account, model, client, protocol, own] = cell.key(hour);
    if n < 0 {
        let change = "UPDATE usage_cost_hourly SET n = n + ?9, listed = listed + ?10
            WHERE hour = ?1 AND channel_id = ?2 AND account_id = ?3 AND model = ?4 AND key = ?5
              AND protocol = ?6 AND own = ?7 AND state = ?8 AND n >= -?9 AND listed >= -?10";
        tx.cached(change)?.run(&[
            bucket, channel, account, model, client, protocol, own, Value::Int(state as i64), Value::Int(n), Value::Int(listed),
        ])?;
        if tx.changes() != 1 {
            return Err(DbError::new(1, Said::new("error.db.cost_bucket").with("hour", hour)));
        }
        return Ok(());
    }
    let add = "INSERT INTO usage_cost_hourly VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
        ON CONFLICT DO UPDATE SET n = n + excluded.n, listed = listed + excluded.listed";
    tx.cached(add)?.run(&[bucket, channel, account, model, client, protocol, own, Value::Int(state as i64), Value::Int(n), Value::Int(listed)])
}

pub fn classify(tx: &Tx<'_>, id: i64, cost: Cost) -> Result<(), DbError> {
    let sql = "INSERT INTO request_cost VALUES (?1,?2,?3)
        ON CONFLICT (request_id) DO UPDATE SET state = excluded.state, pending = excluded.pending";
    tx.cached(sql)?.run(&[Value::Int(id), Value::Int(cost.state as i64), Value::Int(cost.pending.into())])
}

pub fn replace(
    tx: &Tx<'_>, id: i64, cell: &Cell, hour: i64, n: i64, listed: i64, old: Cost, now: Cost,
) -> Result<(), DbError> {
    if old.state != now.state {
        count_hour(tx, cell, hour, old.state, -n, -listed)?;
        count_hour(tx, cell, hour, now.state, n, listed)?;
    }
    let [bucket, channel, account, model, client, protocol, own] = cell.key(hour);
    let diff = now.nano.unwrap_or_default().saturating_sub(old.nano.unwrap_or_default());
    let unknown = i64::from(now.nano.is_none()) - i64::from(old.nano.is_none());
    if diff != 0 || unknown != 0 {
        tx.cached(
            "UPDATE usage_hourly SET cost_nano = cost_nano + ?1, n_unpriced = n_unpriced + ?2
             WHERE hour = ?3 AND channel_id = ?4 AND account_id = ?5 AND model = ?6 AND key = ?7 AND protocol = ?8 AND own = ?9",
        )?.run(&[Value::Int(diff), Value::Int(unknown * n), bucket, channel, account, model, client, protocol, own])?;
        if tx.changes() != 1 {
            return Err(DbError::new(1, Said::new("error.db.cost_bucket").with("hour", hour)));
        }
    }
    if listed > 0 {
        tx.cached("UPDATE request SET cost_nano = ?1, cost_state = ?2 WHERE id = ?3")?
            .run(&[now.nano.map_or(Value::Null, Value::Int), Value::Int(now.state as i64), Value::Int(id)])?;
        classify(tx, id, now)?;
    }
    Ok(())
}

/// 每百万 token 的美元价：缓存读和输入。只有计过价的模型才有，插件关掉后仍按最后一次的价。
pub fn price(db: &Db, model: &str) -> Result<Option<(Option<f64>, f64)>, DbError> {
    if !made(db)? {
        return Ok(None);
    }
    let sql = "SELECT json_extract(rates, '$.read'), json_extract(rates, '$.in') FROM ft_cost_price
        WHERE model = ?1 ORDER BY from_ms DESC LIMIT 1";
    let known = |r: &Stmt<'_>, at| (!r.is_null(at)).then(|| real(r, at));
    let mut found = db.rows(sql, &[Value::Text(model)], |r| known(r, 1).map(|input| (known(r, 0), input)))?;
    Ok(found.pop().flatten())
}

/// 按页中下标合并各次计费。固定先读页，再用时间和请求编号定位尝试。
pub(super) fn marks(db: &Db, page: &mut [RequestView]) -> Result<(), DbError> {
    if page.is_empty() || !made(db)? {
        return Ok(());
    }
    let ids = page.iter().map(|r| r.id).collect::<Vec<_>>();
    let ids = json!(ids).to_string();
    let mut rows = db.cached(
        "SELECT j.key, json_extract(p.rates, '$.note'), json_extract(p.rates, '$.over')
         FROM json_each(?1) j CROSS JOIN ft_cost c CROSS JOIN ft_cost_price p
         WHERE c.time_ms = (j.value >> 10) AND c.request_id = j.value
           AND c.cost_nano > 0 AND p.id = c.price_id"
    )?;
    rows.bind(1, Value::Text(&ids))?;
    while rows.step()? {
        let item = &mut page[rows.int(0) as usize];
        if let Value::Text(note) = rows.column(1)
            && note.split(", ").any(|part| part == "peak")
        {
            item.cost_peak = Some(true);
        }
        if rows.int(2) > 0 {
            item.cost_over = item.cost_over.max(Some(rows.int(2) as u64));
        }
    }
    Ok(())
}

/// 插件存的价格说明编号换成页面能翻译的话。
fn spell(note: &str) -> Vec<Said> {
    let one = |part: &str| {
        if let Some(date) = part.strip_prefix("late own ") {
            return Said::new("bill.late_own").with("date", date);
        }
        if let Some(date) = part.strip_prefix("late ") {
            return Said::new("bill.late").with("date", date);
        }
        match part {
            "peak" => Said::new("bill.peak"),
            "off-peak" => Said::new("bill.off_peak"),
            _ if part.starts_with("> ") => Said::new("bill.long_context"),
            _ if part.starts_with("no ") => Said::new("bill.no_tier"),
            tier => Said::new("bill.tier").with("tier", tier),
        }
    };
    note.split(", ").filter(|part| !part.is_empty()).map(one).collect()
}

/// 每一类用量一行；没用到的也列单价，1h 缓存写用到了才列。各行先按皮美元累加再取整，所以加起来正好等于入账的纳美元。
fn lines(tokens: [i64; 5], rates: &Json, stored: i64) -> Option<Vec<Json>> {
    let [input, read, write, hour, output] = tokens;
    let hour = hour.min(write);
    // 每百万 token 的美元数乘一百万，就是每个 token 的皮美元。
    let rate = |field: &str| rates[field].as_f64().map(|dollars| (dollars * 1e6).round() as u128);
    let base = rate("in")?;
    let kinds = [
        ("input", input, base),
        ("cache_read", read, rate("read").unwrap_or(base)),
        ("cache_write", write - hour, rate("write").unwrap_or(base)),
        ("cache_write_1h", hour, rate("write_1h").or_else(|| rate("write")).unwrap_or(base)),
        ("output", output, rate("out")?),
    ];
    let nano = |pico: u128| i64::try_from((pico + 500) / 1000).unwrap_or(i64::MAX);
    let mut sum = 0;
    let mut all = Vec::new();
    for (kind, tokens, rate) in kinds.into_iter().filter(|(kind, tokens, _)| *tokens > 0 || *kind != "cache_write_1h") {
        let before = nano(sum);
        sum += u128::from(tokens.unsigned_abs()) * rate;
        let usd = (nano(sum) - before) as f64 / NANO;
        all.push(json!({ "kind": kind, "tokens": tokens, "per_million": rate as f64 / 1e6, "usd": usd }));
    }
    (nano(sum) == stored).then_some(all)
}

/// 一个请求的计价算式，每次尝试一项。
pub fn bill(db: &Db, plugins: &Plugins, id: u64) -> Result<Vec<Json>, DbError> {
    if !made(db)? {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT a.seq, r.operation, c.seq, c.cost_nano, c.state, p.source, p.rates,
           a.in_uncached, a.in_cache_read, a.in_cache_write, a.in_cache_write_1h, a.out_tokens,
           EXISTS (SELECT 1 FROM unbilled u WHERE u.request_id = a.request_id AND u.seq = a.seq),
           a.status, a.rule, a.ttft_ms, a.usage_state, r.outcome,
           a.seq = (SELECT max(seq) FROM attempt WHERE request_id = ?1), rc.state, i.seq, h.send,
           a.request_id > (SELECT value FROM meta WHERE key = 'cost_history_end'), a.why <> ?2
         FROM attempt a JOIN request r ON r.id = a.request_id
         LEFT JOIN ft_cost c ON c.time_ms = (a.request_id >> 10) AND c.request_id = a.request_id AND c.seq = a.seq
         LEFT JOIN request_cost rc ON rc.request_id = a.request_id
         LEFT JOIN attempt_cost_input i ON i.request_id = a.request_id AND i.seq = a.seq
         {HEAD_TRACE}
         LEFT JOIN ft_cost_price p ON p.id = c.price_id WHERE a.request_id = ?1 ORDER BY a.seq"
    );
    let id = Value::Int(i64::try_from(id).unwrap_or(i64::MAX));
    let bad = |e: serde_json::Error| DbError::new(1, Said::new("error.db.price").with("detail", e.to_string()));
    let owed = if plugins.prices_running() {
        "bill.pending"
    } else {
        "bill.stopped"
    };
    let rollback = rollback_why();
    let all = db.rows(&sql, &[id, Value::Text(&rollback)], |r| {
        let mut one = json!({ "seq": r.int(0), "state": CostState::Off, "usd": null, "source": r.text(5),
            "note": [], "lines": [] });
        let op = r.int(1) as u8;
        // 搜索的单价填在费用插件里，不在模型页。
        if op == operation::ALPHA_SEARCH {
            one["search"] = true.into();
        }
        if r.is_null(2) {
            let status = r.int(13) as u16;
            let rule = r.int(14) as u8;
            let result = r.int(17) as u8;
            let last = r.int(18) != 0;
            let has_usage = r.int(16) != state_code(UsageState::Missing);
            let sent = !confirmed_unsent(r, 21);
            // 老记录的取消仍可从已落盘的计价输入确认。
            let sent_cancel = result == outcome::CANCELED && last && (r.is_null(19) || !r.is_null(20));
            let search = op == operation::ALPHA_SEARCH;
            let billed = if !sent || r.int(23) == 0 {
                false
            } else if !r.is_null(19) && r.int(22) != 0 {
                // 新记录的计价输入覆盖所有尝试，且不随请求头一起过期。
                !r.is_null(20)
            } else if search {
                last && search_billable(status, rule, result, sent && (result != outcome::CANCELED || sent_cancel))
            } else {
                operation::token_priced(op)
                    && elaina_plugin::billed(status, rule, !r.is_null(15), has_usage, sent_cancel)
            };
            if r.int(12) != 0 {
                one["state"] = json!(CostState::Pending);
                one["pending"] = true.into();
                one["note"] = json!([Said::new(owed)]);
            } else if !billed {
                one["state"] = json!(CostState::Ok);
                one["usd"] = 0.0.into();
                one["note"] = json!([Said::new("bill.free")]);
            } else if r.is_null(19) || r.int(19) != CostState::Off as i64 {
                let unknown = if search { elaina_plugin::search_uncertain(status, rule, result) } else { !has_usage };
                let state = if unknown {
                    CostState::Unknown
                } else {
                    CostState::Unclassified
                };
                one["state"] = json!(state);
            }
            return Ok(one);
        }
        one["state"] = json!(state_of(r.int(4)));
        let mut note = Vec::new();
        if operation::token_priced(op)
            && r.int(16) != state_code(UsageState::Complete)
            && r.int(17) == i64::from(outcome::INCOMPLETE)
            && r.int(18) != 0
        {
            note.push(Said::new("upstream.incomplete"));
        }
        if r.is_null(3) {
            one["note"] = json!(note);
            return Ok(one);
        }
        let stored = r.int(3);
        one["usd"] = (stored as f64 / NANO).into();
        if r.is_null(6) {
            note.push(Said::new("bill.price_lost"));
            one["note"] = json!(note);
            return Ok(one);
        }
        let rates: Json = serde_json::from_str(&r.text(6)).map_err(bad)?;
        note.extend(spell(rates["note"].as_str().unwrap_or_default()));
        match r.int(4) {
            CACHE_GUESSED => note.push(Said::new("bill.cache_guessed")),
            CAPPED => note.push(Said::new("bill.capped")),
            _ => {}
        }
        if let Some(rate) = rates["per_call"].as_f64() {
            note.push(Said::new("bill.per_call").with("usd", rate));
        } else {
            match lines([7, 8, 9, 10, 11].map(|at| r.int(at)), &rates, stored) {
                Some(lines) => one["lines"] = lines.into(),
                None => note.push(Said::new("bill.mismatch")),
            }
        }
        if r.text(5) == "manual" {
            one["source"] = "".into();
            note.insert(0, Said::new("bill.manual"));
        }
        one["note"] = json!(note);
        Ok(one)
    })?;
    all.into_iter().collect()
}
