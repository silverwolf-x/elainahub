//! 花费。钱由 `cost` 插件算好，每次尝试一行，存在它自己的表里。写线程在同一个事务里把它加进请求那一行和小时汇总，
//! 列表、合计、排序和看板只读那两处。只有账单的算式还读插件的表。
//! 用户开着花费插件却出错没算成的，记在主程序的 `unbilled` 里，算作没有价格，补算后再加（见 `owed.rs`）。
use elaina_plugin::operation;
use serde::Serialize;
use serde_json::{Value as Json, json};

use super::writer::state_code;
use crate::plugins::Plugins;
use crate::said::Said;
use crate::store::sqlite::{Db, DbError, Stmt, Value};
use crate::types::UsageState;

pub(super) const NANO: f64 = 1e9;
/// `ft_cost` 的 `state`，含义见 `cost` 的清单。
const PARTIAL: i64 = 1;
const UNPRICED: i64 = 2;
const UNKNOWN: i64 = 3;
const CACHE_GUESSED: i64 = 4;
const CAPPED: i64 = 5;

/// 数字是 `request.cost_state` 存的。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CostState {
    Ok = 0,
    /// 用量不全、缺少档位价格、金额封顶或有一部分没算出来。
    Partial = 1,
    /// 没有价格。
    Unpriced = 2,
    /// 上游没报用量。
    Unknown = 3,
    /// 没有花费数据。
    #[default]
    Off = 4,
}

/// 一个请求的钱，含每一次尝试。
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Cost {
    /// 十亿分之一美元。只有 `Ok` 和 `Partial` 有。
    pub nano: Option<i64>,
    pub state: CostState,
}

impl Cost {
    pub fn usd(self) -> Option<f64> {
        self.nano.map(|nano| nano as f64 / NANO)
    }
}

/// 数字太大时 SQLite 会给浮点数。
pub(super) fn real(row: &Stmt<'_>, at: i32) -> f64 {
    match row.column(at) {
        Value::Int(v) => v as f64,
        Value::Real(v) => v,
        _ => 0.0,
    }
}

/// 从第 `at` 列起：`cost_nano`、`cost_state`。
pub(super) fn cost(row: &Stmt<'_>, at: i32) -> Cost {
    use CostState::{Ok, Partial, Unknown, Unpriced};
    let known = [Ok, Partial, Unpriced, Unknown].into_iter().find(|state| *state as i64 == row.int(at + 1));
    Cost { nano: (!row.is_null(at)).then(|| row.int(at)), state: known.unwrap_or_default() }
}

/// 一个请求花了多少。还没落盘是 `None`。
pub fn of(db: &Db, id: u64) -> Result<Option<Cost>, DbError> {
    let id = Value::Int(i64::try_from(id).unwrap_or(i64::MAX));
    Ok(db.rows("SELECT cost_nano, cost_state FROM request WHERE id = ?1", &[id], |r| cost(r, 0))?.pop())
}

/// 插件的表建好了没有。`ft_cost_price` 最后建。
pub(super) fn made(db: &Db) -> Result<bool, DbError> {
    Ok(db.int("SELECT count(*) FROM sqlite_master WHERE name = 'ft_cost_price'", &[])? > 0)
}

/// 把一个请求已经算好的各次尝试加起来。`billed` 是它有没有该计价的尝试，`made` 见上。按主键读，O(尝试数)。
pub(super) fn settled(db: &Db, id: i64, billed: bool, made: bool) -> Result<Cost, DbError> {
    let one = |sql: &str, values: &[Value<'_>]| {
        let mut stmt = db.cached(sql)?;
        stmt.bind_all(values)?;
        stmt.step()?;
        Ok::<_, DbError>((stmt.int(0), stmt.int(1), stmt.int(2), stmt.int(3), real(&stmt, 4)))
    };
    let (owed, ..) = one("SELECT count(*) FROM unbilled WHERE request_id = ?1", &[Value::Int(id)])?;
    let (tries, priced, partial, unpriced, sum) = if made {
        let sql = "SELECT count(*), count(cost_nano), sum(state IN (1, 5)), sum(state = 2), total(cost_nano)
            FROM ft_cost WHERE time_ms = ?1 AND request_id = ?2";
        one(sql, &[Value::Int(id >> 10), Value::Int(id)])?
    } else {
        Default::default()
    };
    let state = match (tries + owed, priced) {
        // 该计价却没有记录，是插件那时没开。
        (0, _) if billed => CostState::Off,
        (0, _) => CostState::Ok,
        (_, 0) if unpriced + owed > 0 => CostState::Unpriced,
        (_, 0) => CostState::Unknown,
        (tries, priced) if priced < tries || partial > 0 => CostState::Partial,
        _ => CostState::Ok,
    };
    let known = matches!(state, CostState::Ok | CostState::Partial);
    Ok(Cost { nano: known.then_some(sum as i64), state })
}

fn state_of(code: i64) -> CostState {
    match code {
        PARTIAL | CAPPED => CostState::Partial,
        UNPRICED => CostState::Unpriced,
        UNKNOWN => CostState::Unknown,
        _ => CostState::Ok,
    }
}

/// 每百万 token 的美元价：缓存读和输入。只有计过价的模型才有，插件关掉后仍按最后一次的价。
pub(crate) fn price(db: &Db, model: &str) -> Result<Option<(Option<f64>, f64)>, DbError> {
    if !made(db)? {
        return Ok(None);
    }
    let sql = "SELECT json_extract(rates, '$.read'), json_extract(rates, '$.in') FROM ft_cost_price
        WHERE model = ?1 ORDER BY from_ms DESC LIMIT 1";
    let known = |r: &Stmt<'_>, at| (!r.is_null(at)).then(|| real(r, at));
    let mut found = db.rows(sql, &[Value::Text(model)], |r| known(r, 1).map(|input| (known(r, 0), input)))?;
    Ok(found.pop().flatten())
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

/// 一个请求的计价算式，每次尝试一项。没开时是空的。
pub fn bill(db: &Db, plugins: &Plugins, id: u64) -> Result<Vec<Json>, DbError> {
    if !plugins.prices_wanted() || !made(db)? {
        return Ok(Vec::new());
    }
    let sql = "SELECT a.seq, r.operation, c.seq, c.cost_nano, c.state, p.source, p.rates,
           a.in_uncached, a.in_cache_read, a.in_cache_write, a.in_cache_write_1h, a.out_tokens,
           EXISTS (SELECT 1 FROM unbilled u WHERE u.request_id = a.request_id AND u.seq = a.seq),
           a.status, a.rule, a.ttft_ms, a.usage_state, r.outcome,
           a.seq = (SELECT max(seq) FROM attempt WHERE request_id = ?1)
         FROM attempt a JOIN request r ON r.id = a.request_id
         LEFT JOIN ft_cost c ON c.time_ms = (a.request_id >> 10) AND c.request_id = a.request_id AND c.seq = a.seq
         LEFT JOIN ft_cost_price p ON p.id = c.price_id WHERE a.request_id = ?1 ORDER BY a.seq";
    let id = Value::Int(i64::try_from(id).unwrap_or(i64::MAX));
    let bad = |e: serde_json::Error| DbError::new(1, Said::new("error.db.price").with("detail", e.to_string()));
    let owed = if plugins.prices_running() {
        "bill.pending"
    } else {
        "bill.stopped"
    };
    let all = db.rows(sql, &[id], |r| {
        let mut one = json!({ "seq": r.int(0), "state": CostState::Off, "usd": null, "source": r.text(5),
            "note": [], "lines": [] });
        if r.is_null(2) {
            let billed = match r.int(1) as u8 {
                operation::ALPHA_SEARCH => r.int(18) != 0
                    && elaina_plugin::search_billed(r.int(13) as u16, r.int(14) as u8, r.int(17) as u8),
                operation::GENERATE | operation::COMPACT => elaina_plugin::billed(
                    r.int(13) as u16,
                    r.int(14) as u8,
                    !r.is_null(15),
                    r.int(16) != state_code(UsageState::Missing),
                ),
                _ => false,
            };
            if r.int(12) != 0 {
                one["state"] = json!(CostState::Unpriced);
                one["pending"] = true.into();
                one["note"] = json!([Said::new(owed)]);
            } else if !billed {
                one["state"] = json!(CostState::Ok);
                one["usd"] = 0.0.into();
                one["note"] = json!([Said::new("bill.free")]);
            }
            return Ok(one);
        }
        one["state"] = json!(state_of(r.int(4)));
        let mut note = Vec::new();
        if r.int(16) != state_code(UsageState::Complete)
            && r.int(17) == i64::from(elaina_plugin::outcome::INCOMPLETE)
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
