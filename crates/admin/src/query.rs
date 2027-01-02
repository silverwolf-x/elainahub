//! 只读查询和检测接口。
use std::collections::BTreeSet;

use elaina_plugin::{operation, outcome};
use hyper::StatusCode;
use serde_json::{Map, Value, json};

use super::{Failure, Outcome};
use base::forward::scan::CLASSES;
use base::said::Said;
use base::store::put_finding;
use base::store::sqlite::{Db, DbError, Value as Cell};
use base::types::{Finding, Protocol, RequestQuery, RequestSort, ResultFilter, TransportFilter, UsageBy};
use base::store::cost::CostState;
use base::{App, now_ms};

/// 一页最多多少行。
const PAGE: usize = 1000;
/// 搜索的字最多多少个。
const MAX_WORDS: usize = 200;
const HOUR_MS: i64 = 3_600_000;
/// 十年。
const MAX_HOURS: u64 = 24 * 3660;

impl From<DbError> for Failure {
    fn from(e: DbError) -> Failure {
        let code = if e.is_interrupted() { "timeout" } else { "storage" };
        let say = Said::new("error.storage").with("detail", e.message);
        Failure::new(StatusCode::SERVICE_UNAVAILABLE, code, say)
    }
}

pub(super) fn invalid(name: &str, detail: impl Into<String>) -> Failure {
    Failure::bad(Said::new("error.param_invalid").with("name", name).with("detail", detail.into()))
}

fn choice(name: &str, options: &[&str]) -> Failure {
    Failure::bad(Said::new("error.param_choice").with("name", name).with("options", options.to_vec()))
}

/// `at` 从 0 数。
fn bad_finding(at: usize, why: Said) -> Failure {
    Failure::bad(Said::new("error.finding_invalid").with("n", at + 1).with("why", why))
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
        let parse = |v: &str| v.parse().map_err(|_| invalid(name, ""));
        self.text(name).map(parse).transpose()
    }

    fn flag(&self, name: &str) -> Result<Option<bool>, Failure> {
        match self.text(name) {
            None => Ok(None),
            Some("1" | "true") => Ok(Some(true)),
            Some("0" | "false") => Ok(Some(false)),
            Some(_) => Err(choice(name, &["1", "0"])),
        }
    }

    /// 往前数这么多小时，从什么时候开始。
    fn since(&self, name: &str, default: u64) -> Result<i64, Failure> {
        let hours = self.number(name)?.unwrap_or(default).min(MAX_HOURS);
        Ok(now_ms() - hours as i64 * HOUR_MS)
    }
}

/// 筛选条件，列表和合计共用。`result` 的 ok、error、canceled、off 互不重叠，加起来是全部。
/// 参数和返回的形状见 docs/plans/101-requests-board.md 和 105-request-filters-and-paging.md。
/// `limit` 超过一页的上限就按上限取；`offset`、`upto` 不是数或装不下的报 400。
fn filter(app: &App, query: &Query) -> Result<RequestQuery, Failure> {
    let result = |given: &str| match given {
        "ok" => Ok(ResultFilter::Ok),
        "error" => Ok(ResultFilter::Error),
        "empty" => Ok(ResultFilter::Only(outcome::EMPTY)),
        "canceled" => Ok(ResultFilter::Only(outcome::CANCELED)),
        "incomplete" => Ok(ResultFilter::Only(outcome::INCOMPLETE)),
        "off" => Ok(ResultFilter::Only(outcome::OFF)),
        _ => Err(choice("result", &["ok", "error", "empty", "canceled", "incomplete", "off"])),
    };
    let transport = |given: &str| {
        let known = serde_json::from_value::<TransportFilter>(given.into());
        known.map_err(|_| choice("transport", &["ws", "stream", "sync"]))
    };
    let text = |name: &str| query.text(name).map(str::to_owned);
    let protocol = |given: &str| {
        let known = serde_json::from_value::<Protocol>(given.into());
        known.map_err(|_| choice("protocol", &["chat", "responses", "messages", "gemini"]))
    };
    let session = |given: &str| u64::from_str_radix(given, 16).map_err(|_| invalid("session", ""));
    let class = |given: &str| {
        let known = CLASSES.iter().find(|(name, _)| *name == given).map(|(_, code)| *code);
        known.ok_or_else(|| choice("class", &CLASSES.map(|(name, _)| name)))
    };
    let sort = |given: &str| {
        let known = serde_json::from_value::<RequestSort>(given.into());
        known.map_err(|_| choice("sort", &["time", "input", "output", "cache_rate", "cost", "duration", "ttft"]))
    };
    let q = text("q").map(|q| q.trim().to_owned()).filter(|q| !q.is_empty());
    if q.as_ref().is_some_and(|q| q.chars().count() > MAX_WORDS) {
        return Err(Failure::bad(Said::new("error.length").with("name", "q").with("max", MAX_WORDS)));
    }
    let filter = RequestQuery {
        limit: query.number::<usize>("limit")?.unwrap_or(100).clamp(1, PAGE),
        sort: query.text("sort").map(sort).transpose()?.unwrap_or_default(),
        asc: query.flag("asc")? == Some(true),
        offset: query.number("offset")?.unwrap_or(0),
        upto: query.number("upto")?,
        channel: query.number("channel")?,
        account: query.number("account")?,
        client: text("client"),
        models: query.text("model").map(|name| same_model(app, name)).transpose()?.unwrap_or_default(),
        result: query.text("result").map(result).transpose()?,
        status: query.number("status")?,
        origin: text("origin"),
        since: query.number("since")?,
        until: query.number("until")?,
        protocol: query.text("protocol").filter(|v| *v != "search").map(protocol).transpose()?,
        search_api: query.text("protocol").map(|v| v == "search"),
        transport: query.text("transport").map(transport).transpose()?,
        effort: text("effort").map(|given| if given == "unset" { String::new() } else { given }),
        session: query.text("session").map(session).transpose()?,
        class: query.text("class").filter(|v| *v != "search").map(class).transpose()?,
        search: query.text("class").is_some_and(|v| v == "search"),
        key: text("key"),
        q,
        cost_states: query.text("cost_state").map(|value| serde_json::from_value::<CostState>(value.into()).ok()
            .filter(|state| *state != CostState::Unclassified)
            .map(|state| vec![state])
            .ok_or_else(|| choice("cost_state", &["ok", "partial", "unpriced", "unknown", "off", "pending"])))
            .transpose()?.unwrap_or_default(),
    };
    let known = ["client", "plugin", "probe", "hidden", "test", "external"];
    if filter.origin.as_deref().is_some_and(|given| !known.contains(&given)) {
        return Err(choice("origin", &known));
    }
    Ok(filter)
}

/// 一个官方名的各种写法：按它筛，中转改过写法的也算。O(发过的模型数)。
fn same_model(app: &App, name: &str) -> Result<Vec<String>, Failure> {
    let snapshot = app.snapshot();
    let index = &snapshot.routes.index;
    let mut all = app.store.models()?;
    all.retain(|sent| sent != name && index.official(sent).is_some_and(|official| &**official == name));
    all.push(name.to_owned());
    Ok(all)
}

/// 一页。翻页用 `offset`，用 `upto` 钉住第一页时最新的那条。
pub(super) fn requests(app: &App, query: Option<&str>) -> Outcome {
    let filter = filter(app, &Query::parse(query)?)?;
    Ok(json!({ "items": app.store.search(&filter)? }))
}

/// 同样条件的合计，不管翻到了哪一页。
pub(super) fn totals(app: &App, query: Option<&str>) -> Outcome {
    let filter = filter(app, &Query::parse(query)?)?;
    Ok(json!(app.store.totals(&filter)?))
}

/// 筛选里能选的值，只列来过的。模型归到官方名。
pub(super) fn values(app: &App, query: Option<&str>) -> Outcome {
    let items = match Query::parse(query)?.text("field") {
        Some("model") => {
            let snapshot = app.snapshot();
            let index = &snapshot.routes.index;
            let name = |sent: String| index.official(&sent).map_or(sent, |official| official.to_string());
            let names: BTreeSet<String> = app.store.models()?.into_iter().filter(|sent| !sent.is_empty()).map(name).collect();
            names.into_iter().collect()
        }
        Some("client") => app.store.clients()?,
        _ => return Err(choice("field", &["model", "client"])),
    };
    Ok(json!({ "items": items }))
}

/// 一条请求和它的账单。插件对它的说法由网页按插件分别查。
pub(super) fn request(app: &App, id: &str) -> Outcome {
    let missing = || Failure::missing("error.request_missing");
    let id: u64 = id.parse().map_err(|_| missing())?;
    app.store.detail(id, &app.snapshot().plugins)?.ok_or_else(missing)
}

pub(super) fn reprice(app: &App, id: &str) -> Outcome {
    let id = id.parse().map_err(|_| Failure::missing("error.request_missing"))?;
    let plugins = app.snapshot().plugins.clone();
    if !plugins.prices_running() {
        return Err(Failure::bad(Said::new("error.plugin.not_running").with("id", "cost")));
    }
    if !app.store.reprice(plugins, id)? {
        return Err(Failure::missing("bill.reprice_missing"));
    }
    Ok(json!({}))
}

/// 插件的一个视图。`subject` 是请求、账号或渠道的编号，`hours` 是往前看多久，默认 7 天。
pub(super) fn plugin_view(app: &App, id: &str, at: &str, query: Option<&str>) -> Outcome {
    let at = at.parse().map_err(|_| Failure::missing("error.view_missing"))?;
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
                Cell::Blob(v) => base::secrets::hex(v).into(),
            };
            (name.clone(), value)
        });
        all.push(Value::Object(cells.collect::<Map<_, _>>()));
    }
    Ok(all)
}

/// 小时汇总，默认最近 7 天。`from_ms` 指定从什么时候起，按整点算；`by=minute` 最多往前一小时。不含网关自己发的，`own=1` 只看它们。
pub(super) fn usage(app: &App, query: Option<&str>) -> Outcome {
    let query = Query::parse(query)?;
    let by = query.text("by").unwrap_or("hour");
    let by: UsageBy = serde_json::from_value(by.into())
        .map_err(|_| choice("by", &["minute", "hour", "day", "model", "hour_model", "upstream", "account", "key", "protocol"]))?;
    let from = match query.number("from_ms")? {
        Some(from) => from,
        None => now_ms() - 7 * 24 * HOUR_MS,
    };
    let from = if by == UsageBy::Minute { from.max(now_ms() - HOUR_MS) } else { from };
    // 不含 `to_ms`。汇总按小时存，所以取它前一毫秒所在的那一小时为止。
    let to = query.number::<i64>("to_ms")?.map_or_else(now_ms, |to| to.saturating_sub(1));
    let own = query.flag("own")? == Some(true);
    let snapshot = app.snapshot();
    // 用量按发出的名字存，读的时候归到官方名。
    let by_model = matches!(by, UsageBy::Model | UsageBy::HourModel);
    let rename = |key: String| match snapshot.routes.index.official(&key).filter(|_| by_model) {
        Some(official) => official.to_string(),
        None => key,
    };
    let items = app.store.usage(by, (from, to), own, &rename)?;
    // 只有托盘面板按天取。
    if by == UsageBy::Day {
        app.panel_served();
    }
    Ok(json!({ "items": items }))
}

/// 同一段时间里各渠道、账号、模型的表现，按尝试统计。`window` 是小时数，默认 24。
pub(super) fn compare(app: &App, query: Option<&str>) -> Outcome {
    let from = Query::parse(query)?.since("window", 24)?;
    Ok(json!({ "items": app.store.compare(from)? }))
}

/// `facts` 返回的字段，次序同查询。
const FACT_NAMES: &str = "cursor, pos, time_ms, request_id, seq, channel_id, account_id, status, transport, kind, \
    model_asked, model_sent, model_hdr, model_first, model_last, effort_sent, effort_reported, tier_sent, tier_reported, \
    top_p_sent, top_p_reported, reasoning_tokens, cache_read, finish, fallback, safety, system_fingerprint, \
    upstream_request_id, ttft_ms, duration_ms, body_bytes, partial, session, prefix";

/// 检测程序按游标读事实。`next` 是下一页的 `after`。
pub(super) fn facts(app: &App, query: Option<&str>) -> Outcome {
    let query = Query::parse(query)?;
    let after: i64 = query.number("after")?.unwrap_or(0);
    let limit = query.number::<i64>("limit")?.unwrap_or(100).clamp(1, PAGE as i64);
    let names: Vec<String> = FACT_NAMES.split(", ").map(str::to_owned).collect();
    // operation 和 class 的编号见 sdk。
    let sql = "SELECT a.rowid, a.rowid, r.id >> 10, a.request_id, a.seq, a.channel_id, a.account_id, a.status, a.transport,
        CASE r.operation WHEN 1 THEN 'count_tokens' WHEN 3 THEN 'models' WHEN ?3 THEN 'task_query' ELSE CASE r.class
            WHEN 1 THEN 'main' WHEN 2 THEN 'subagent' WHEN 3 THEN 'workflow' WHEN 4 THEN 'compaction'
            WHEN 5 THEN 'auxiliary' END END,
        r.model, a.model_sent, a.model_hdr, a.model_first, a.model_last, a.effort_sent, a.effort_reported, a.tier_sent,
        a.tier_reported, a.top_p_sent, a.top_p_reported, a.reasoning_tokens, a.cache_read, a.finish, a.fallback, a.safety,
        a.system_fingerprint, a.upstream_request_id, a.ttft_ms, a.duration_ms, a.body_bytes, a.partial, r.session, a.prefix
        FROM attempt a JOIN request r ON r.id = a.request_id WHERE a.rowid > ?1 ORDER BY a.rowid LIMIT ?2";
    let items = app.store.read(|db| rows(db, sql, &[Cell::Int(after), Cell::Int(limit), Cell::Int(operation::TASK_QUERY.into())], &names))?;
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
        return Err(Failure::bad(Said::new("error.findings_count")));
    }
    let mut all: Vec<Finding> = Vec::new();
    for (at, finding) in given.into_iter().enumerate() {
        let finding = serde_json::from_value(finding);
        all.push(finding.map_err(|e| bad_finding(at, Said::new("error.detail").with("detail", e.to_string())))?);
    }
    for (at, finding) in all.iter().enumerate() {
        let limits = [("detector", &finding.detector, 64), ("dedup_key", &finding.dedup_key, 200)];
        for (field, text, max) in limits {
            if text.is_empty() || text.chars().count() > max {
                return Err(bad_finding(at, Said::new("error.length").with("name", field).with("max", max)));
            }
        }
        let size = json!(finding).to_string().len();
        if size > 8 * 1024 {
            return Err(bad_finding(at, Said::new("error.too_big").with("bytes", size).with("max", 8 * 1024)));
        }
        finding.verdict.check().map_err(|why| bad_finding(at, why))?;
    }
    let plugins = app.snapshot().plugins.listed();
    let config = app.config();
    for finding in &all {
        if !config.channels.iter().any(|c| c.id == finding.channel_id) {
            return Err(Failure::bad(Said::new("error.channel_missing")));
        }
        // 插件自己的结论，插件关掉就不收。
        if let Some(plugin) = plugins.iter().find(|p| p.id == finding.detector && !(p.enabled && p.stopped.is_none()))
        {
            let say = Said::new("error.plugin_off").with("id", plugin.id.as_str());
            return Err(Failure::new(StatusCode::CONFLICT, "plugin_off", say));
        }
    }
    for finding in &mut all {
        *finding = app.secrets.mask_finding(finding).map_err(Failure::bad)?;
    }
    let saved = all.len();
    app.store.write(move |tx| all.iter().try_for_each(|finding| put_finding(tx, finding)))?;
    Ok(json!({ "saved": saved }))
}

/// 清掉一类。
pub(super) fn clear(app: &App, kind: &str) -> Outcome {
    if !app.store.clear(kind)? {
        return Err(Failure::bad(Said::new("error.clean_kind")));
    }
    Ok(json!({}))
}

/// 清理在后台做，进度看 `GET storage` 的 `cleaning`。
pub(super) fn clean(app: &App) -> Value {
    app.store.clean();
    json!({})
}
