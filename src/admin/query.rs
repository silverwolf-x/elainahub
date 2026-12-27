//! 只读查询和检测接口。
use elaina_plugin::outcome;
use hyper::StatusCode;
use serde_json::{Map, Value, json};

use super::{Failure, Outcome};
use crate::sqlite::{Db, DbError, Value as Cell};
use crate::store::put_finding;
use crate::types::{Finding, RequestFilter, UsageBy};
use crate::{App, cost, now_ms};

/// 一页最多多少行。
const PAGE: usize = 1000;
const HOUR_MS: i64 = 3_600_000;
/// 十年。
const MAX_HOURS: u64 = 24 * 3660;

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

    fn number<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>, Failure> {
        let parse = |v: &str| v.parse().map_err(|_| Failure::bad(format!("{name} 无效")));
        self.text(name).map(parse).transpose()
    }

    /// 往前数这么多小时，从什么时候开始。
    fn since(&self, name: &str, default: u64) -> Result<i64, Failure> {
        let hours = self.number(name)?.unwrap_or(default).min(MAX_HOURS);
        Ok(now_ms() - hours as i64 * HOUR_MS)
    }
}

/// 渠道名或编号。删掉的渠道只能用编号查。
fn upstream(app: &App, given: &str) -> Result<u32, Failure> {
    let config = app.config();
    let named = config.channels.iter().find(|c| c.name == given).map(|c| c.id);
    named.or_else(|| given.parse().ok()).ok_or_else(|| Failure::bad(format!("没有叫 {given} 的渠道")))
}

/// 新的在前。`outcome` 的 error 包括一切没有成功的，每种结果各走一次索引再合并。
pub(super) fn requests(app: &App, query: Option<&str>) -> Outcome {
    let query = Query::parse(query)?;
    let outcomes: &[Option<u8>] = match query.text("outcome") {
        None => &[None],
        Some("ok") => &[Some(outcome::OK)],
        Some("error") => {
            &[Some(outcome::EMPTY), Some(outcome::ERROR), Some(outcome::CANCELED), Some(outcome::INCOMPLETE)]
        }
        Some("empty") => &[Some(outcome::EMPTY)],
        Some("canceled") => &[Some(outcome::CANCELED)],
        Some("incomplete") => &[Some(outcome::INCOMPLETE)],
        Some(_) => return Err(Failure::bad("outcome 只能是 ok、error、empty、canceled、incomplete")),
    };
    let mut filter = RequestFilter {
        limit: query.number::<usize>("limit")?.unwrap_or(100).clamp(1, PAGE),
        before: query.number("before")?,
        channel: query.text("upstream").map(|given| upstream(app, given)).transpose()?,
        account: query.number("account")?,
        client: query.text("client").map(str::to_owned),
        model: query.text("model").map(str::to_owned),
        outcome: None,
        origin: query.text("origin").map(str::to_owned),
    };
    let known = ["client", "plugin", "probe", "hidden", "test"];
    if filter.origin.as_deref().is_some_and(|given| !known.contains(&given)) {
        return Err(Failure::bad("origin 只能是 client、plugin、probe、hidden、test"));
    }
    let mut items = Vec::new();
    for outcome in outcomes {
        filter.outcome = *outcome;
        items.extend(app.store.list(&filter)?);
    }
    items.sort_unstable_by_key(|r| std::cmp::Reverse(r.id));
    items.truncate(filter.limit);
    let plugins = app.snapshot().plugins.clone();
    app.store.read(|db| cost::fill(db, &plugins, &mut items))?;
    Ok(json!({ "items": items }))
}

/// 一条请求每次尝试的头，和客户端收发的头。
pub(super) fn headers(app: &App, id: &str) -> Outcome {
    let missing = || Failure::missing("这条请求");
    let detail = app.store.detail(id.parse().map_err(|_| missing())?)?.ok_or_else(missing)?;
    let list = |all: &[(String, String)]| -> Value {
        all.iter().map(|(n, v)| json!({ "name": n, "value": v, "masked": crate::redact::is_masked(v) })).collect()
    };
    let attempts: Vec<Value> = detail
        .tries
        .iter()
        .map(|t| {
            json!({ "seq": t.seq, "channel": t.channel, "account": t.account, "status": t.status,
                "sent": list(&t.req_headers), "received": list(&t.res_headers), "stream": list(&t.stream_headers) })
        })
        .collect();
    let client = json!({ "received": list(&detail.req_headers), "sent": list(&detail.sent_headers) });
    Ok(json!({ "attempts": attempts, "client": client }))
}

/// 一条请求，连同各插件对它的说法。一个插件的视图出错只影响它自己那一块。
pub(super) fn request(app: &App, id: &str) -> Outcome {
    let missing = || Failure::missing("这条请求");
    let id: u64 = id.parse().map_err(|_| missing())?;
    let subject = i64::try_from(id).map_err(|_| missing())?;
    let mut detail = app.store.detail(id)?.ok_or_else(missing)?;
    let plugins = app.snapshot().plugins.clone();
    let bill = app.store.read(|db| {
        cost::fill(db, &plugins, std::slice::from_mut(&mut detail.view))?;
        cost::bill(db, &plugins, id)
    })?;
    let mut detail = json!(detail);
    detail["bill"] = bill.into();
    let mut views = Vec::new();
    for plugin in plugins.listed().iter().filter(|p| p.enabled && p.stopped.is_empty()) {
        for (at, view) in plugin.manifest["view"].as_array().into_iter().flatten().enumerate() {
            if view["slot"] != "request" {
                continue;
            }
            let mut shown = match app.store.read(|db| Ok(plugins.view(&plugin.id, at, subject, 0, db)))? {
                Ok(shown) => shown,
                Err(why) => json!({ "error": why }),
            };
            shown["plugin"] = plugin.id.as_str().into();
            shown["index"] = at.into();
            views.push(shown);
        }
    }
    detail["views"] = views.into();
    Ok(detail)
}

/// 插件的一个视图。`subject` 是请求、账号或渠道的编号，`hours` 是往前看多久，默认 7 天。
pub(super) fn plugin_view(app: &App, id: &str, at: &str, query: Option<&str>) -> Outcome {
    let at = at.parse().map_err(|_| Failure::missing("视图"))?;
    let query = Query::parse(query)?;
    let subject = query.number("subject")?.unwrap_or(0);
    let since = query.since("hours", 7 * 24)?;
    let plugins = app.snapshot().plugins.clone();
    app.store.read(|db| Ok(plugins.view(id, at, subject, since, db)))?.map_err(super::plugins::plugin_failed)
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

/// 小时汇总，默认最近 7 天。`from_ms` 指定从什么时候起，按整点算。
pub(super) fn usage(app: &App, query: Option<&str>) -> Outcome {
    let query = Query::parse(query)?;
    let by = query.text("by").unwrap_or("hour");
    let by: UsageBy = serde_json::from_value(by.into())
        .map_err(|_| Failure::bad("by 只能是 hour、model、upstream、account、client"))?;
    let from = match query.number("from_ms")? {
        Some(from) => from,
        None => query.since("hours", 7 * 24)?,
    };
    let to = now_ms();
    let snapshot = app.snapshot();
    // 用量按发出的名字存，花费按官方名存，读的时候都归到官方名。
    let current = |key: String| match snapshot.routes.index.official(&key).filter(|_| by == UsageBy::Model) {
        Some(official) => official.to_string(),
        None => key,
    };
    let joined = match by {
        UsageBy::Model => app.store.read(|db| cost::joined(db, (from, to), &current))?,
        _ => Default::default(),
    };
    let rename = |key: String| {
        let name = current(key);
        joined.get(&name).cloned().unwrap_or(name)
    };
    let mut items = app.store.usage(by, (from, to), &rename)?;
    app.store.read(|db| cost::usage(db, &snapshot.plugins, by, (from, to), &rename, &mut items))?;
    Ok(json!({ "items": items }))
}

/// 同一段时间里各渠道、账号、模型的表现，按尝试统计。`window` 是小时数，默认 24。
pub(super) fn compare(app: &App, query: Option<&str>) -> Outcome {
    let from = Query::parse(query)?.since("window", 24)?;
    Ok(json!({ "items": app.store.compare(from)? }))
}

/// 检测程序按游标读事实。`next` 是下一页的 `after`。
pub(super) fn facts(app: &App, query: Option<&str>) -> Outcome {
    let query = Query::parse(query)?;
    let after: i64 = query.number("after")?.unwrap_or(0);
    let limit = query.number::<i64>("limit")?.unwrap_or(100).clamp(1, PAGE as i64);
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
        finding.verdict.check().map_err(|why| Failure::bad(format!("第 {} 条的 {why}", at + 1)))?;
    }
    let plugins = app.snapshot().plugins.listed();
    let config = app.config();
    for finding in &all {
        if !config.channels.iter().any(|c| c.id == finding.channel_id) {
            return Err(Failure::bad(format!("没有编号 {} 的渠道", finding.channel_id)));
        }
        // 插件自己的结论，插件关掉就不收。
        if let Some(plugin) = plugins.iter().find(|p| p.id == finding.detector && !(p.enabled && p.stopped.is_empty()))
        {
            let (zh, en) = (format!("先启用插件 {}", plugin.id), format!("Enable the plugin {} first", plugin.id));
            return Err(Failure::new(StatusCode::CONFLICT, "plugin_off", zh, en));
        }
    }
    for finding in &mut all {
        *finding = app.secrets.mask_finding(finding).map_err(Failure::bad)?;
    }
    let saved = all.len();
    app.store.write(move |tx| all.iter().try_for_each(|finding| put_finding(tx, finding)))?;
    Ok(json!({ "saved": saved }))
}

/// 清理在后台做，进度看 `GET storage` 的 `cleaning`。
pub(super) fn clean(app: &App) -> Value {
    app.store.clean();
    json!({})
}
