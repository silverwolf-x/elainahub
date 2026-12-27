//! 花费。钱由 `ft-cost` 插件算好，存在它自己的表里；主程序只在这里读那几张表，管理接口和托盘面板都从这里拿。
//! 插件没开或表还没建时，金额是空的，状态是 `off`，不算出错。
//! 开着却出错没算成的，记在主程序的 `unbilled` 里，算作没有价格。
use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Value as Json, json};

use crate::plugins::Plugins;
use crate::sqlite::{Db, DbError, Stmt, Value};
use crate::types::{RequestView, UsageBy, UsageRow};

const HOUR_MS: i64 = 3_600_000;
const NANO: f64 = 1e9;
/// `ft_cost` 的 `state`，含义见 `ft-cost` 的清单。
const PARTIAL: i64 = 1;
const UNPRICED: i64 = 2;
const UNKNOWN: i64 = 3;
const CACHE_GUESSED: i64 = 4;
const CAPPED: i64 = 5;
/// 插件会计价的操作：生成和压缩。别的不花钱。
const PRICED: &str = "r.operation IN (0, 2)";
/// 插件会计价的尝试：报了用量，或者成功了。失败又没报用量的不计费。
const BILLED: &str = "(a.usage_state <> 2 OR a.status BETWEEN 200 AND 299)";
/// 请求 `r` 有几次尝试没算成。
const OWED: &str = "(SELECT count(*) FROM unbilled u WHERE u.request_id = r.id)";
/// 小时汇总，加上没算成的。
const HOURS: &str =
    "(SELECT hour, channel_id, account_id, model, client, cost_nano, n, n_unpriced + n_unknown AS missing
    FROM ft_cost_hourly
    UNION ALL SELECT time_ms / 3600000, channel_id, account_id, model, client, 0, n, n FROM unbilled)";

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CostState {
    Ok,
    /// 用量不全，或有一部分没算出来。金额是下限。
    Partial,
    /// 没有价格。
    Unpriced,
    /// 上游没报用量。
    Unknown,
    /// 没有花费数据。
    #[default]
    Off,
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Cost {
    pub usd: Option<f64>,
    pub state: CostState,
    /// 有尝试记在 `unbilled` 里，之后会补算。
    pub pending: bool,
}

/// 一段时间的合计。
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Total {
    /// 一次都没算出来时为空。
    pub usd: Option<f64>,
    /// 没算出价钱的次数。
    pub unpriced: u64,
}

/// 有没有花费可读。三张表里 `ft_cost_hourly` 最后建。
fn on(db: &Db, plugins: &Plugins) -> Result<bool, DbError> {
    Ok(plugins.prices_wanted() && db.int("SELECT count(*) FROM sqlite_master WHERE name = 'ft_cost_hourly'", &[])? > 0)
}

/// 数字太大时 SQLite 会给浮点数。
fn real(row: &Stmt<'_>, at: i32) -> f64 {
    match row.column(at) {
        Value::Int(v) => v as f64,
        Value::Real(v) => v,
        _ => 0.0,
    }
}

fn state_of(code: i64) -> CostState {
    match code {
        PARTIAL | CAPPED => CostState::Partial,
        UNPRICED => CostState::Unpriced,
        UNKNOWN => CostState::Unknown,
        _ => CostState::Ok,
    }
}

/// 每个请求花了多少，含每一次尝试。一页只查一次，O(请求数 × 尝试数 × log n)。
/// 没有的编号不在结果里；插件没开时结果是空的。
pub fn of(db: &Db, plugins: &Plugins, ids: &[u64]) -> Result<HashMap<u64, Cost>, DbError> {
    if ids.is_empty() || !on(db, plugins)? {
        return Ok(HashMap::new());
    }
    // 用 CROSS JOIN 定死顺序：先走这一页的编号，再各按主键去取。
    let sql = format!(
        "SELECT r.id, count(c.seq) + {OWED}, count(c.cost_nano), total(c.cost_nano),
           total(c.state IN ({PARTIAL}, {CAPPED})), total(c.state = {UNPRICED}) + {OWED},
           {PRICED} AND EXISTS (SELECT 1 FROM attempt a WHERE a.request_id = r.id AND {BILLED}),
           {OWED}
         FROM json_each(?1) j CROSS JOIN request r ON r.id = j.value
         LEFT JOIN ft_cost c ON c.time_ms = (r.id >> 10) AND c.request_id = r.id GROUP BY r.id"
    );
    let mut stmt = db.cached(&sql)?;
    stmt.bind(1, Value::Text(&json!(ids).to_string()))?;
    let mut all = HashMap::with_capacity(ids.len());
    while stmt.step()? {
        let (tries, priced) = (stmt.int(1), stmt.int(2));
        let state = match (tries, priced) {
            // 该计价却没有记录，是插件那时没开，或者过了保留期。
            (0, _) if stmt.int(6) != 0 => CostState::Off,
            (0, _) => CostState::Ok,
            (_, 0) if real(&stmt, 5) > 0.0 => CostState::Unpriced,
            (_, 0) => CostState::Unknown,
            _ if priced < tries || real(&stmt, 4) > 0.0 => CostState::Partial,
            _ => CostState::Ok,
        };
        let known = matches!(state, CostState::Ok | CostState::Partial);
        let cost = Cost { usd: known.then(|| real(&stmt, 3) / NANO), state, pending: stmt.int(7) > 0 };
        all.insert(u64::try_from(stmt.int(0)).unwrap_or_default(), cost);
    }
    Ok(all)
}

/// 给列表里的每一行填上花费。
pub fn fill(db: &Db, plugins: &Plugins, rows: &mut [RequestView]) -> Result<(), DbError> {
    let ids: Vec<u64> = rows.iter().map(|r| r.id).collect();
    let costs = of(db, plugins, &ids)?;
    for row in rows {
        let cost = costs.get(&row.id).copied().unwrap_or_default();
        (row.cost_usd, row.cost_state, row.cost_pending) = (cost.usd, cost.state, cost.pending);
    }
    Ok(())
}

/// 每百万 token 的美元价：缓存读和输入。只有计过价的模型才有，插件关掉后仍按最后一次的价。
pub(crate) fn price(db: &Db, model: &str) -> Result<Option<(Option<f64>, f64)>, DbError> {
    if db.int("SELECT count(*) FROM sqlite_master WHERE name = 'ft_cost_price'", &[])? == 0 {
        return Ok(None);
    }
    let sql = "SELECT json_extract(rates, '$.read'), json_extract(rates, '$.in') FROM ft_cost_price
        WHERE model = ?1 ORDER BY from_ms DESC LIMIT 1";
    let known = |r: &Stmt<'_>, at| (!r.is_null(at)).then(|| real(r, at));
    let mut found = db.rows(sql, &[Value::Text(model)], |r| known(r, 1).map(|input| (known(r, 0), input)))?;
    Ok(found.pop().flatten())
}

/// 从 `from_ms` 所在的那个小时到现在。O(这段时间的汇总行数)。没开时为空。
pub fn since(db: &Db, plugins: &Plugins, from_ms: i64) -> Result<Option<Total>, DbError> {
    if !on(db, plugins)? {
        return Ok(None);
    }
    let sql = format!("SELECT total(cost_nano), total(n), total(missing) FROM {HOURS} WHERE hour >= ?1");
    let all = db.rows(&sql, &[Value::Int(from_ms.div_euclid(HOUR_MS))], |r| total(r, 0))?;
    Ok(all.first().copied())
}

/// 从第 `at` 列起：纳美元、次数、没算出来的次数。
fn total(row: &Stmt<'_>, at: i32) -> Total {
    let unpriced = real(row, at + 2);
    Total { usd: (real(row, at + 1) > unpriced).then(|| real(row, at) / NANO), unpriced: unpriced as u64 }
}

/// 别名挪了家时，旧账单记在当时的官方名下，用量却按今天的名字归，次数和钱会分成两行。
/// 这里查出这样的名字对，把两个并成一行。返回的表：今天的名字到并到的那个名字。
/// 一次查询，O(时间段内的尝试数)。过了保留期的尝试查不到，那部分还按今天的名字归。
pub fn joined(
    db: &Db,
    (from_ms, to_ms): (i64, i64),
    current: &dyn Fn(String) -> String,
) -> Result<HashMap<String, String>, DbError> {
    let first_id = |hour: i64| Value::Int((hour * HOUR_MS) << 10);
    let range = [first_id(from_ms.div_euclid(HOUR_MS)), first_id(to_ms.div_euclid(HOUR_MS) + 1)];
    let sql = "SELECT DISTINCT model_sent, official FROM attempt
        WHERE request_id >= ?1 AND request_id < ?2 AND official IS NOT NULL";
    let mut map: HashMap<String, String> = HashMap::new();
    for (sent, billed) in db.rows(sql, &range, |r| (r.text(0), r.text(1)))? {
        let (sent, billed) = (current(sent), current(billed));
        let to = map.get(&sent).cloned().unwrap_or(sent);
        let from = map.get(&billed).cloned().unwrap_or_else(|| billed.clone());
        if from != to {
            map.values_mut().filter(|name| **name == from).for_each(|name| name.clone_from(&to));
            map.insert(billed, to.clone());
            map.insert(from, to);
        }
    }
    Ok(map)
}

/// 给用量汇总的每一行填上花费，`rename` 要和取用量时的一样。花费按每次尝试记，用量记在最后一次上，
/// 所以换过渠道或模型的请求会让花费多出几格；那几格单独成行，合计才不会少。
pub fn usage(
    db: &Db,
    plugins: &Plugins,
    by: UsageBy,
    (from_ms, to_ms): (i64, i64),
    rename: &dyn Fn(String) -> String,
    rows: &mut Vec<UsageRow>,
) -> Result<(), DbError> {
    if !on(db, plugins)? {
        return Ok(());
    }
    let (key, name) = by.columns();
    let sql = format!(
        "SELECT CAST({key} AS TEXT), {name}, total(cost_nano), total(n), total(missing)
         FROM {HOURS} WHERE hour BETWEEN ?1 AND ?2 GROUP BY {key} ORDER BY {key}"
    );
    let hours = [Value::Int(from_ms.div_euclid(HOUR_MS)), Value::Int(to_ms.div_euclid(HOUR_MS))];
    let costs = db.rows(&sql, &hours, |r| (rename(r.text(0)), r.text(1), total(r, 2)))?;
    let mut at: HashMap<String, usize> = HashMap::with_capacity(rows.len());
    for (n, row) in rows.iter_mut().enumerate() {
        row.unpriced = Some(0);
        at.insert(row.key.clone(), n);
    }
    for (key, name, cost) in costs {
        let n = *at.entry(key.clone()).or_insert_with(|| {
            rows.push(UsageRow { key, name, ..UsageRow::default() });
            rows.len() - 1
        });
        let row = &mut rows[n];
        row.cost_usd = [row.cost_usd, cost.usd].into_iter().flatten().reduce(|a, b| a + b);
        row.unpriced = Some(row.unpriced.unwrap_or_default() + cost.unpriced);
    }
    // 没发给任何上游就失败的请求没有花费记录。整行都是失败、也没有算不出价钱的尝试时，花费是 0。
    for row in rows.iter_mut() {
        if row.cost_usd.is_none() && row.unpriced == Some(0) && row.requests > 0 && row.errors == row.requests {
            row.cost_usd = Some(0.0);
        }
    }
    Ok(())
}

/// 插件存的价格说明换成界面上的话，各段用顿号隔开。
fn spell(note: &str) -> Vec<String> {
    let one = |part: &str| {
        if let Some(date) = part.strip_prefix("late own ") {
            return format!("事后补算（{date} 的手写价）");
        }
        if let Some(date) = part.strip_prefix("late ") {
            return format!("事后补算（{date} 的价表）");
        }
        match part {
            "off-peak" => "低谷价".to_owned(),
            _ if part.starts_with("> ") => "长上下文价".to_owned(),
            _ if part.starts_with("no ") => "没有这一档的价，按标准价".to_owned(),
            tier => format!("{tier} 档价"),
        }
    };
    note.split(", ").filter(|part| !part.is_empty()).map(one).collect()
}

/// 每一类用量一行。各行先按皮美元累加再取整，所以加起来正好等于入账的纳美元。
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
    for (kind, tokens, rate) in kinds.into_iter().filter(|(_, tokens, _)| *tokens > 0) {
        let before = nano(sum);
        sum += u128::from(tokens.unsigned_abs()) * rate;
        let usd = (nano(sum) - before) as f64 / NANO;
        all.push(json!({ "kind": kind, "tokens": tokens, "per_million": rate as f64 / 1e6, "usd": usd }));
    }
    (nano(sum) == stored).then_some(all)
}

/// 一个请求的计价算式，每次尝试一项。没开时是空的。
pub fn bill(db: &Db, plugins: &Plugins, id: u64) -> Result<Vec<Json>, DbError> {
    if !on(db, plugins)? {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT a.seq, {PRICED} AND {BILLED}, c.seq, c.cost_nano, c.state, p.source, p.rates,
           a.in_uncached, a.in_cache_read, a.in_cache_write, a.in_cache_write_1h, a.out_tokens,
           EXISTS (SELECT 1 FROM unbilled u WHERE u.request_id = a.request_id AND u.seq = a.seq)
         FROM attempt a JOIN request r ON r.id = a.request_id
         LEFT JOIN ft_cost c ON c.time_ms = (a.request_id >> 10) AND c.request_id = a.request_id AND c.seq = a.seq
         LEFT JOIN ft_cost_price p ON p.id = c.price_id WHERE a.request_id = ?1 ORDER BY a.seq"
    );
    let id = Value::Int(i64::try_from(id).unwrap_or(i64::MAX));
    let bad = |e| DbError::new(1, format!("存下的单价读不懂：{e}"));
    let owed = if plugins.prices_running() {
        "计价时出错，稍后会再算"
    } else {
        "计价插件停了，还没算。到插件页把「模型和价格」关掉再打开，约一分钟后补算"
    };
    let all = db.rows(&sql, &[id], |r| {
        let mut one = json!({ "seq": r.int(0), "state": CostState::Off, "usd": null, "source": r.text(5),
            "note": "", "lines": [] });
        if r.is_null(2) {
            if r.int(12) != 0 {
                one["state"] = json!(CostState::Unpriced);
                one["pending"] = true.into();
                one["note"] = owed.into();
            } else if r.int(1) == 0 {
                one["state"] = json!(CostState::Ok);
                one["usd"] = 0.0.into();
                one["note"] = "没有计费".into();
            }
            return Ok(one);
        }
        one["state"] = json!(state_of(r.int(4)));
        if r.is_null(3) {
            return Ok(one);
        }
        let stored = r.int(3);
        one["usd"] = (stored as f64 / NANO).into();
        if r.is_null(6) {
            one["note"] = "当时的单价没有存下来".into();
            return Ok(one);
        }
        let rates: Json = serde_json::from_str(&r.text(6)).map_err(bad)?;
        let mut note = spell(rates["note"].as_str().unwrap_or_default());
        match r.int(4) {
            CACHE_GUESSED => note.push("缓存价未知，按相近的价算".into()),
            CAPPED => note.push("数字太大，已封顶".into()),
            _ => {}
        }
        match lines([7, 8, 9, 10, 11].map(|at| r.int(at)), &rates, stored) {
            Some(lines) => one["lines"] = lines.into(),
            None => note.push("算式和入账的金额对不上".into()),
        }
        one["note"] = note.join("、").into();
        Ok(one)
    })?;
    all.into_iter().collect()
}
