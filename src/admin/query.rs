//! 只读查询和检测接口。
use hyper::StatusCode;
use serde_json::{Map, Value, json};

use super::{Failure, Outcome};
use crate::App;
use crate::sqlite::{Db, DbError, Value as Cell};
use crate::store::put_finding;
use crate::types::Finding;

/// 一页最多多少行。
const PAGE: usize = 1000;
/// 筛选只看内存里最近的这么多条。
const SCAN: usize = 10_000;

/// 要等别的部分合进来才有的功能。写明白，不假装成功。
pub(super) fn unavailable(what: &str) -> Failure {
    Failure::new(
        StatusCode::NOT_IMPLEMENTED,
        "not_ready",
        format!("这个版本还不支持{what}"),
        "Not available in this build yet",
    )
}

impl From<DbError> for Failure {
    fn from(e: DbError) -> Failure {
        let en = format!("The log database cannot answer: {}", e.message);
        Failure::new(StatusCode::SERVICE_UNAVAILABLE, "storage", format!("查询日志失败：{}", e.message), en)
    }
}

/// 查询串里的参数。空值当作没写。
struct Query(Vec<(String, String)>);

impl Query {
    fn parse(query: Option<&str>) -> Result<Query, Failure> {
        let mut all = Vec::new();
        for (name, value) in query.into_iter().flat_map(|q| q.split('&')).filter_map(|pair| pair.split_once('=')) {
            if !value.is_empty() {
                all.push((name.to_owned(), super::decode(&value.replace('+', " "))?));
            }
        }
        Ok(Query(all))
    }

    fn text(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    fn number(&self, name: &str) -> Result<Option<u64>, Failure> {
        let parse = |v: &str| v.parse().map_err(|_| Failure::bad(format!("{name} 无效")));
        self.text(name).map(parse).transpose()
    }
}

/// 新的在前。`upstream` 是渠道名，`outcome` 是 ok 或 error。
pub(super) fn requests(app: &App, query: Option<&str>) -> Outcome {
    let query = Query::parse(query)?;
    let limit = query.number("limit")?.map_or(100, |n| usize::try_from(n).unwrap_or(PAGE)).min(PAGE);
    let before = query.number("before")?;
    let (upstream, model) = (query.text("upstream"), query.text("model"));
    let failed = match query.text("outcome") {
        None => None,
        Some("ok") => Some(false),
        Some("error") => Some(true),
        Some(_) => return Err(Failure::bad("outcome 只能是 ok 或 error")),
    };
    if upstream.is_none() && model.is_none() && failed.is_none() {
        return Ok(json!({ "items": app.store.recent(limit, before) }));
    }
    let mut items = app.store.recent(SCAN, before);
    items.retain(|r| {
        upstream.is_none_or(|u| r.channel == u)
            && model.is_none_or(|m| r.model == m)
            && failed.is_none_or(|f| f == (r.aborted || !(200..300).contains(&r.status)))
    });
    items.truncate(limit);
    Ok(json!({ "items": items }))
}

pub(super) fn request(app: &App, id: &str) -> Outcome {
    let missing = || Failure::missing("这条请求");
    let id: u64 = id.parse().map_err(|_| missing())?;
    let found = app.store.recent(1, id.checked_add(1));
    found.into_iter().find(|r| r.id == id).map(|r| json!(r)).ok_or_else(missing)
}

/// 每行一个对象，列名由调用方给。
fn rows(db: &Db, sql: &str, args: &[Cell<'_>], names: &[String]) -> Result<Vec<Value>, DbError> {
    let mut statement = db.prepare(sql)?;
    for (at, value) in (1..).zip(args) {
        statement.bind(at, *value)?;
    }
    let mut all = Vec::new();
    while statement.step()? {
        let cells = (0..).zip(names).map(|(at, name)| {
            let value = match statement.column(at) {
                Cell::Null => Value::Null,
                Cell::Int(v) => v.into(),
                Cell::Real(v) => v.into(),
                Cell::Text(v) => v.into(),
                Cell::Blob(v) => crate::secrets::hex(v).into(),
            };
            (name.clone(), value)
        });
        all.push(Value::Object(cells.collect::<Map<_, _>>()));
    }
    Ok(all)
}

const SUMS: &str = "SUM(in_uncached), SUM(in_cache_read), SUM(in_cache_write), SUM(out_tokens), SUM(out_reasoning)";
const SUM_NAMES: [&str; 5] = ["input", "cache_read", "cache_write", "output", "reasoning"];

fn names(first: &[&str]) -> Vec<String> {
    first.iter().chain(&SUM_NAMES).map(|name| (*name).to_owned()).collect()
}

/// 从小时汇总表分组求和。默认最近 7 天。
pub(super) fn usage(app: &App, query: Option<&str>) -> Outcome {
    let query = Query::parse(query)?;
    let key = match query.text("by").unwrap_or("hour") {
        "hour" => "hour * 3600000",
        "model" => "model",
        "upstream" => "channel_id",
        "account" => "account_id",
        "client" => "client",
        _ => return Err(Failure::bad("by 只能是 hour、model、upstream、account、client")),
    };
    let hours = query.number("hours")?.unwrap_or(7 * 24).min(24 * 3660) as i64;
    let from = crate::now_ms().div_euclid(3_600_000) - hours;
    let sql = format!(
        "SELECT {key}, SUM(n), SUM(n_err), {SUMS}, SUM(ttft_sum_ms) / NULLIF(SUM(ttft_n), 0) \
         FROM usage_hourly WHERE hour > ?1 GROUP BY 1 ORDER BY 1"
    );
    let mut names = names(&["key", "requests", "errors"]);
    names.push("ttft_ms".into());
    Ok(json!({ "items": app.store.read(|db| rows(db, &sql, &[Cell::Int(from)], &names))? }))
}

/// 同一段时间里各渠道、账号、模型的表现，按尝试统计。`window` 是小时数，默认 24。
pub(super) fn compare(app: &App, query: Option<&str>) -> Outcome {
    let hours = Query::parse(query)?.number("window")?.unwrap_or(24).min(24 * 3660) as i64;
    // 请求编号的高位就是开始时间。
    let from = (crate::now_ms() - hours * 3_600_000) << 10;
    let sql = format!(
        "SELECT channel_id, account_id, model_sent, COUNT(*), SUM(status NOT BETWEEN 200 AND 299), {SUMS}, \
         CAST(AVG(ttft_ms) AS INTEGER) FROM attempt WHERE request_id >= ?1 GROUP BY 1, 2, 3 ORDER BY 1, 2, 3"
    );
    let mut names = names(&["channel_id", "account_id", "model", "tries", "errors"]);
    names.push("ttft_ms".into());
    Ok(json!({ "items": app.store.read(|db| rows(db, &sql, &[Cell::Int(from)], &names))? }))
}

/// 检测程序按游标读事实。`next` 是下一页的 `after`。
pub(super) fn facts(app: &App, query: Option<&str>) -> Outcome {
    let query = Query::parse(query)?;
    let after = query.number("after")?.and_then(|n| i64::try_from(n).ok()).unwrap_or(0);
    let limit = query.number("limit")?.unwrap_or(100).clamp(1, PAGE as u64) as i64;
    let items = app.store.read(|db| {
        let columns = rows(db, "SELECT name FROM pragma_table_info('ft_facts')", &[], &["name".to_owned()])?;
        if columns.is_empty() {
            return Ok(None);
        }
        let columns = columns.iter().filter_map(|c| c["name"].as_str().map(str::to_owned));
        let names: Vec<String> = std::iter::once("cursor".to_owned()).chain(columns).collect();
        let sql = "SELECT rowid, * FROM ft_facts WHERE rowid > ?1 ORDER BY rowid LIMIT ?2";
        rows(db, sql, &[Cell::Int(after), Cell::Int(limit)], &names).map(Some)
    })?;
    let Some(items) = items else {
        let zh = "没有事实可读，先启用 ft-facts 插件";
        return Err(Failure::new(StatusCode::NOT_FOUND, "no_facts", zh, "No facts yet. Enable the ft-facts plugin."));
    };
    let next = items.last().map_or(json!(after), |last| last["cursor"].clone());
    Ok(json!({ "items": items, "next": next }))
}

/// 正文是一条结论，或一组。
pub(super) fn findings(app: &App, given: Value) -> Outcome {
    let given = match given {
        Value::Array(all) => all,
        one => vec![one],
    };
    if given.is_empty() || given.len() > 100 {
        return Err(Failure::bad("一次写 1 到 100 条结论"));
    }
    let mut all: Vec<Finding> = Vec::new();
    for (at, finding) in given.into_iter().enumerate() {
        let finding = serde_json::from_value(finding);
        all.push(finding.map_err(|e| Failure::bad(format!("第 {} 条结论无效：{e}", at + 1)))?);
    }
    for (at, finding) in all.iter().enumerate() {
        let limits = [("detector", &finding.detector, 64), ("dedup_key", &finding.dedup_key, 200)];
        for (field, text, max) in limits {
            if text.is_empty() || text.chars().count() > max {
                return Err(Failure::bad(format!("第 {} 条的 {field} 要有 1 到 {max} 个字", at + 1)));
            }
        }
        let size = json!(finding).to_string().len();
        if size > 8 * 1024 {
            return Err(Failure::bad(format!("第 {} 条有 {size} 字节，最多 8192", at + 1)));
        }
    }
    let saved = all.len();
    // 读连接将来是只读的。A3 的写入口合进来后换成它。
    app.store.read(|db| db.transaction(|tx| all.iter().try_for_each(|finding| put_finding(tx, finding))))?;
    Ok(json!({ "saved": saved }))
}

pub(super) fn storage(app: &App) -> Value {
    json!(app.store.counters())
}

pub(super) fn clean(_app: &App) -> Outcome {
    Err(unavailable("手动清理日志"))
}
