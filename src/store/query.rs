//! 管理接口用的查询，全部走只读连接。
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use elaina_plugin::{class, outcome};
use serde::Serialize;

use super::writer::{header_key, id_at, state_code};
use super::{HOUR_MS, Hour, Store, add_usage, lock};
use crate::forward::scan::class_name;
use crate::now_ms;
use crate::routing::rules::describe;
use crate::said::Said;
use crate::store::cost::CostState;
use crate::store::redact::HeaderList;
use crate::store::sqlite::{Db, DbError, Stmt, Value};
use crate::types::{
    Compact, CompactKind, CompareRow, HealthRow, Protocol, RequestDetail, RequestQuery, RequestTotals, RequestView,
    StorageView, Transport, TryView, Usage, UsageBy, UsageRow, UsageState,
};

const TOKENS: &str = "in_uncached, in_cache_read, in_cache_write, in_cache_write_1h, out_tokens, out_reasoning";
const LIST: &str = "SELECT r.id, r.protocol, r.channel, r.model, r.reported, r.mismatch, r.status, r.attempts, r.stream,
    r.outcome, r.gw_us, r.ttft_ms, r.duration_ms, r.error, r.in_uncached, r.in_cache_read, r.in_cache_write,
    r.in_cache_write_1h, r.out_tokens, r.out_reasoning, r.plugin, r.origin, r.key, r.client, r.channel_id,
    r.account_id, r.account, a.model_sent, a.protocol, r.transport, r.effort, r.effort_sent, r.tier, r.tier_used, r.session,
    r.class, r.compact, r.compact_before, r.compact_out, CASE WHEN r.compact IS NULL THEN NULL ELSE (
        SELECT n.in_uncached + n.in_cache_read + n.in_cache_write
            - CASE WHEN n.compact IS NULL THEN 0 ELSE n.compact_before END
        FROM request n WHERE n.session = r.session AND n.id > r.id AND n.operation = 0 AND n.class IN (0, 1)
            AND n.outcome = 0 AND n.usage_state <> 2 ORDER BY n.id LIMIT 1) END, a.upstream_ws
    FROM request r LEFT JOIN attempt a ON a.request_id = r.id AND a.seq = r.attempts";
/// `r` 是该计价的请求：生成或压缩，并且有一次尝试报了用量或成功了。和 `cost.rs` 的口径相同。
const PRICED: &str = "r.operation IN (0, 2) AND EXISTS (SELECT 1 FROM attempt a WHERE a.request_id = r.id
    AND (a.usage_state <> 2 OR a.status BETWEEN 200 AND 299))";

/// 占用的一类。`bytes` 的算法见 docs/plans/91-backend-backlog.md。
#[derive(Serialize)]
pub struct StoragePart {
    pub kind: &'static str,
    pub bytes: u64,
}

/// 数据目录里的一个文件算哪一类。当前的主数据库不在这里，它按内容分。
fn file_kind(name: &str) -> Option<&'static str> {
    if name.starts_with("telemetry.") && name.contains(".bad") {
        Some("backups")
    } else if name == "elainahub.log" || name == "elainahub.log.1" {
        Some("logs")
    } else if name.starts_with("config.") && name != "config.json" {
        Some("config_backups")
    } else if name == "telemetry.db-wal" {
        Some("free")
    } else {
        None
    }
}

fn io_failed(e: std::io::Error) -> DbError {
    DbError::new(10, Said::new("error.db.data_io").with("detail", e.to_string()))
}

/// 装不下的数字当作 0，只会来自被别的程序改过的库。
fn small<T: TryFrom<i64> + Default>(row: &Stmt<'_>, at: i32) -> T {
    T::try_from(row.int(at)).unwrap_or_default()
}

fn maybe(row: &Stmt<'_>, at: i32) -> Option<u32> {
    (!row.is_null(at)).then(|| small(row, at))
}

fn maybe_text(row: &Stmt<'_>, at: i32) -> Option<String> {
    (!row.is_null(at)).then(|| row.text(at))
}

/// 库里存的一句 `Said`。空的还是空串。
pub(super) fn said(text: String) -> serde_json::Value {
    serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text))
}

/// 数据库算的平均值。一行都没有时为空。
fn mean(row: &Stmt<'_>, at: i32) -> Option<u32> {
    if let Value::Real(v) = row.column(at) { Some(v.round() as u32) } else { None }
}

/// 界面和 `result` 参数的写法。
pub(super) fn result_name(code: u8) -> &'static str {
    match code {
        outcome::OK => "ok",
        outcome::EMPTY => "empty",
        outcome::CANCELED => "canceled",
        outcome::INCOMPLETE => "incomplete",
        _ => "error",
    }
}

/// 从第 `at` 列起连续六列，顺序同 `TOKENS`。
pub(super) fn usage(row: &Stmt<'_>, at: i32) -> Usage {
    Usage {
        input: small(row, at),
        cache_read: small(row, at + 1),
        cache_write: small(row, at + 2),
        cache_write_1h: small(row, at + 3),
        output: small(row, at + 4),
        reasoning: small(row, at + 5),
    }
}

fn protocol(row: &Stmt<'_>, at: i32) -> Option<Protocol> {
    let known = Protocol::ALL.into_iter().find(|p| *p as i64 == row.int(at));
    known.filter(|_| !row.is_null(at))
}

fn usage_state(code: i64) -> UsageState {
    let known = [UsageState::Complete, UsageState::Partial];
    known.into_iter().find(|s| state_code(*s) == code).unwrap_or(UsageState::Missing)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn varint(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let (b, rest) = self.0.split_first()?;
            self.0 = rest;
            v |= u64::from(b & 0x7f) << shift;
            if *b < 0x80 {
                return Some(v);
            }
        }
        None
    }

    fn text(&mut self) -> Option<&'a str> {
        let len = usize::try_from(self.varint()?).ok()?;
        let (text, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        std::str::from_utf8(text).ok()
    }
}

/// 解开写线程存的一组头：字典编号、写在行里的名字、写在行里的值。编号为 0 时才有名字。
pub(super) fn each_pair<'a>(blob: &'a [u8], mut each: impl FnMut(i64, Option<&'a str>, Option<&'a str>)) {
    let mut reader = Reader(blob);
    while let Some(tag) = reader.varint() {
        let id = (tag >> 1) as i64;
        let name = if id == 0 { reader.text() } else { None };
        let value = if tag & 1 == 1 { reader.text() } else { None };
        each(id, name, value);
    }
}

struct Pairs<'a> {
    lookup: Stmt<'a>,
    seen: HashMap<i64, (String, String)>,
}

impl<'a> Pairs<'a> {
    fn new(db: &'a Db) -> Result<Pairs<'a>, DbError> {
        let lookup = db.prepare("SELECT name, value FROM header_pair WHERE id = ?1")?;
        Ok(Pairs { lookup, seen: HashMap::new() })
    }

    fn decode(&mut self, value: Value<'_>) -> Result<HeaderList, DbError> {
        let Value::Blob(blob) = value else { return Ok(HeaderList::new()) };
        let mut found = Vec::new();
        each_pair(blob, |id, name, value| found.push((id, name, value)));
        let mut out = HeaderList::with_capacity(found.len());
        for (id, name, value) in found {
            if id != 0 && !self.seen.contains_key(&id) {
                self.lookup.bind(1, Value::Int(id))?;
                let found = self.lookup.step()?;
                let pair = if found { (self.lookup.text(0), self.lookup.text(1)) } else { Default::default() };
                self.lookup.reset();
                self.seen.insert(id, pair);
            }
            let (known_name, known_value) = self.seen.get(&id).map_or(("", ""), |(n, v)| (n, v));
            out.push((name.unwrap_or(known_name).to_owned(), value.unwrap_or(known_value).to_owned()));
        }
        Ok(out)
    }
}

/// 从第 `at` 列起：种类、压缩前、摘要、压缩后。
fn compact(row: &Stmt<'_>, at: i32) -> Option<Compact> {
    let kind = CompactKind::ALL.into_iter().find(|kind| *kind as i64 == row.int(at)).filter(|_| !row.is_null(at))?;
    let after = (!row.is_null(at + 3)).then(|| small(row, at + 3));
    Some(Compact { kind, before: small(row, at + 1), out: small(row, at + 2), after })
}

fn view(row: &Stmt<'_>) -> RequestView {
    RequestView {
        id: small(row, 0),
        time_ms: row.int(0) >> 10,
        protocol: protocol(row, 1).unwrap_or(Protocol::Chat),
        channel: row.text(2),
        model: row.text(3),
        reported_model: row.text(4),
        model_mismatch: row.int(5) != 0,
        status: small(row, 6),
        attempts: small(row, 7),
        stream: row.int(8) != 0,
        aborted: [outcome::CANCELED, outcome::INCOMPLETE].map(i64::from).contains(&row.int(9)),
        gw_us: small(row, 10),
        ttft_ms: maybe(row, 11),
        duration_ms: small(row, 12),
        error: said(row.text(13)),
        usage: usage(row, 14),
        origin: row.text(21),
        plugin: row.text(20),
        key: row.text(22),
        client: row.text(23),
        class: class_name(small(row, 35)),
        compact: compact(row, 36),
        result: result_name(small(row, 9)),
        channel_id: small(row, 24),
        account_id: small(row, 25),
        account: row.text(26),
        upstream_model: row.text(27),
        upstream_protocol: protocol(row, 28),
        transport: (!row.is_null(29)).then(|| if row.int(29) == 1 { Transport::Sse } else { Transport::Http }),
        effort: maybe_text(row, 30),
        effort_sent: maybe_text(row, 31),
        tier: maybe_text(row, 32),
        tier_used: maybe_text(row, 33),
        session: (!row.is_null(34)).then(|| format!("{:016x}", row.int(34))),
        cost_usd: None,
        cost_state: CostState::Off,
        cost_pending: false,
        upstream_ws: row.int(40) != 0,
    }
}

/// 一条请求的几组头：第几次尝试，发出、收到、流内。
fn headers(db: &Db, pairs: &mut Pairs<'_>, id: i64) -> Result<Vec<(u8, [HeaderList; 3])>, DbError> {
    let mut rows = db.prepare("SELECT key, req, res, stream FROM headers WHERE key BETWEEN ?1 AND ?2 ORDER BY key")?;
    rows.bind_all(&[Value::Int(header_key(id, 0)), Value::Int(header_key(id, u8::MAX))])?;
    let mut out = Vec::new();
    while rows.step()? {
        let lists = [pairs.decode(rows.column(1))?, pairs.decode(rows.column(2))?, pairs.decode(rows.column(3))?];
        out.push(((rows.int(0) & 0xff) as u8, lists));
    }
    Ok(out)
}

/// 拼出 WHERE 后面的条件和它们的参数。值只走绑定。
fn conditions<'q>(db: &Db, q: &'q RequestQuery, outcomes: &[u8]) -> Result<(String, Vec<Value<'q>>), DbError> {
    // 边答边压的是主对话，按压缩筛时也要有它。
    let kind = if q.class == Some(class::COMPACTION) { "r.compact IS NOT NULL AND ? >= 0" } else { "r.class = ?" };
    let number = |v: Option<i64>| v.map(Value::Int);
    let time = |ms: i64| id_at(ms.min(i64::MAX >> 10));
    let given = [
        ("r.id < ?", number(q.before.map(|v| i64::try_from(v).unwrap_or(i64::MAX)))),
        ("r.channel_id = ?", number(q.channel.map(i64::from))),
        ("r.account_id = ?", number(q.account.map(i64::from))),
        ("r.client = ?", q.client.as_deref().map(Value::Text)),
        ("r.model = ?", q.model.as_deref().map(Value::Text)),
        ("r.id >= ?", number(q.since.map(time))),
        ("r.id < ?", number(q.until.map(time))),
        ("r.protocol = ?", number(q.protocol.map(|p| p as i64))),
        ("r.stream = ?", number(q.stream.map(i64::from))),
        ("r.effort = ?", q.effort.as_deref().map(Value::Text)),
        (kind, number(q.class.map(i64::from))),
        ("r.session = ?", number(q.session.map(|v| v as i64))),
        ("r.key = ?", q.key.as_deref().map(Value::Text)),
        (
            "instr(lower(r.model || char(10) || coalesce(r.error, '')), lower(?)) > 0",
            q.q.as_deref().map(Value::Text),
        ),
        ("r.origin = ?", q.origin.as_deref().filter(|o| *o != "external").map(Value::Text)),
    ];
    let mut sql = String::from("1");
    let mut values = Vec::new();
    if !outcomes.is_empty() {
        // 带上 <> 0 才用得到 request_outcome 索引。
        if !outcomes.contains(&outcome::OK) {
            sql.push_str(" AND r.outcome <> 0");
        }
        sql.push_str(&format!(" AND r.outcome IN ({})", vec!["?"; outcomes.len()].join(",")));
        values.extend(outcomes.iter().map(|one| Value::Int((*one).into())));
    }
    for (clause, value) in given {
        if let Some(value) = value {
            sql.push_str(" AND ");
            sql.push_str(clause);
            values.push(value);
        }
    }
    if q.origin.as_deref() == Some("external") {
        sql.push_str(" AND r.origin NOT IN ('probe','hidden','test')");
    }
    if q.unpriced {
        // 和 `totals` 的 `cost_unknown` 同一个口径。没有花费表就一条也不算。
        if has_costs(db)? {
            sql.push_str(&format!(
                " AND NOT EXISTS (SELECT 1 FROM ft_cost c WHERE c.time_ms = (r.id >> 10) AND c.request_id = r.id
                 AND c.cost_nano IS NOT NULL) AND {PRICED}"
            ));
        } else {
            sql.push_str(" AND 0");
        }
    }
    Ok((sql, values))
}

/// 插件开过才有这张表，`ft_cost_hourly` 最后建。
fn has_costs(db: &Db) -> Result<bool, DbError> {
    Ok(db.int("SELECT count(*) FROM sqlite_master WHERE name = 'ft_cost_hourly'", &[])? > 0)
}

/// 每种结果各走一次索引再合并：一条 `IN` 会把命中的全排一遍序。
fn search(db: &Db, q: &RequestQuery) -> Result<Vec<RequestView>, DbError> {
    let any: Option<&[u8]> = q.outcomes.is_empty().then_some(&[]);
    let mut out = Vec::new();
    for outcomes in q.outcomes.chunks(1).chain(any) {
        let (filter, mut values) = conditions(db, q, outcomes)?;
        values.push(Value::Int(i64::try_from(q.limit).unwrap_or(i64::MAX)));
        out.extend(db.rows(&format!("{LIST} WHERE {filter} ORDER BY r.id DESC LIMIT ?"), &values, view)?);
    }
    out.sort_unstable_by_key(|r| std::cmp::Reverse(r.id));
    out.truncate(q.limit);
    Ok(out)
}

fn totals(db: &Db, q: &RequestQuery, priced: bool) -> Result<RequestTotals, DbError> {
    let (filter, values) = conditions(db, q, &q.outcomes)?;
    let priced = priced && has_costs(db)?;
    let cost = if priced {
        "(SELECT sum(c.cost_nano) FROM ft_cost c WHERE c.time_ms = (r.id >> 10) AND c.request_id = r.id)"
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT count(*), sum(outcome <> 0 OR status = 0 OR status >= 400), sum(in_uncached), sum(in_cache_read),
         sum(in_cache_write), sum(in_cache_write_1h), sum(out_tokens), sum(out_reasoning), avg(ttft_ms),
         avg(duration_ms), min(id) >> 10, max(id) >> 10, count(cost), total(cost), sum(cost IS NULL AND {PRICED}),
         sum(compact IS NOT NULL), total(CASE WHEN compact IS NOT NULL THEN cost END)
         FROM (SELECT r.*, {cost} AS cost FROM request r WHERE {filter}) r"
    );
    let row = |r: &Stmt<'_>| {
        let usage = usage(r, 2);
        let input = usage.input + usage.cache_read + usage.cache_write;
        let (known, unknown): (u64, u64) = (small(r, 12), small(r, 14));
        let sum = |at| if let Value::Real(v) = r.column(at) { v / 1e9 } else { 0.0 };
        let costs = priced && (known > 0 || unknown == 0);
        RequestTotals {
            count: small(r, 0),
            failed: small(r, 1),
            usage,
            cache_rate: (input > 0).then(|| usage.cache_read as f64 / input as f64),
            cost_usd: costs.then(|| sum(13)),
            cost_unknown: priced.then_some(unknown),
            compactions: small(r, 15),
            compaction_cost_usd: costs.then(|| sum(16)),
            ttft_ms: mean(r, 8),
            duration_ms: mean(r, 9),
            first_ms: (!r.is_null(10)).then(|| r.int(10)),
            last_ms: (!r.is_null(11)).then(|| r.int(11)),
            account_changes: None,
        }
    };
    let mut all = db.rows(&sql, &values, row)?.pop().unwrap_or_default();
    if q.session.is_some() {
        // 没有选出账号的不算换过。
        let sql = format!(
            "SELECT count(*) FROM (SELECT r.account_id AS now, lag(r.account_id) OVER (ORDER BY r.id) AS old
             FROM request r WHERE {filter} AND r.account_id <> 0) WHERE now <> old"
        );
        all.account_changes = u64::try_from(db.int(&sql, &values)?).ok();
    }
    Ok(all)
}

fn detail(db: &Db, id: u64) -> Result<Option<RequestDetail>, DbError> {
    let key = i64::try_from(id).unwrap_or(i64::MAX);
    let mut views = db.rows(&format!("{LIST} WHERE r.id = ?1"), &[Value::Int(key)], view)?;
    let Some(view) = views.pop() else { return Ok(None) };
    let mut all: HashMap<u8, [HeaderList; 3]> = headers(db, &mut Pairs::new(db)?, key)?.into_iter().collect();
    let sql = format!(
        "SELECT a.seq, coalesce(c.name, (SELECT channel FROM request WHERE id = a.request_id)), k.name, a.model_sent, a.status, a.duration_ms, a.ttft_ms, a.rule, a.why, a.usage_state,
         a.channel_id, a.account_id, a.body_bytes, {TOKENS}, a.protocol, a.official,
         a.upstream_ws, a.ws_conn, a.ws_fallback, a.ws_error FROM attempt a
         LEFT JOIN label c ON c.kind = 0 AND c.id = a.channel_id
         LEFT JOIN label k ON k.kind = 1 AND k.id = a.account_id
         WHERE a.request_id = ?1 ORDER BY a.seq"
    );
    let tries = db.rows(&sql, &[Value::Int(key)], |r| {
        let seq = small(r, 0);
        let [req_headers, res_headers, stream_headers] = all.remove(&seq).unwrap_or_default();
        TryView {
            seq,
            channel: r.text(1),
            account: r.text(2),
            model_sent: r.text(3),
            official: (!r.is_null(20)).then(|| r.text(20)),
            status: small(r, 4),
            duration_ms: small(r, 5),
            ttft_ms: maybe(r, 6),
            rule: match small::<u8>(r, 7) {
                0 => 0.into(),
                id => describe(id).into(),
            },
            why: said(r.text(8)),
            usage: usage(r, 13),
            usage_state: usage_state(r.int(9)),
            channel_id: small(r, 10),
            account_id: small(r, 11),
            body_bytes: small(r, 12),
            req_headers,
            res_headers,
            stream_headers,
            protocol: protocol(r, 19),
            upstream_ws: r.int(21) != 0,
            ws_conn: r.int(22).unsigned_abs(),
            ws_fallback: small(r, 23),
            ws_error: maybe_text(r, 24),
        }
    })?;
    let [req_headers, sent_headers, _] = all.remove(&0).unwrap_or_default();
    let mut rest =
        db.prepare("SELECT operation, agent, outcome, body_bytes, skipped FROM request WHERE id = ?1")?;
    rest.bind(1, Value::Int(key))?;
    if !rest.step()? {
        // 两次查询之间被清理掉了。
        return Ok(None);
    }
    let bad = |e: serde_json::Error| DbError::new(1, Said::new("error.db.skipped").with("detail", e.to_string()));
    let skipped = if rest.is_null(4) { Vec::new() } else { serde_json::from_str(&rest.text(4)).map_err(bad)? };
    Ok(Some(RequestDetail {
        view,
        req_headers,
        sent_headers,
        operation: small(&rest, 0),
        agent: small(&rest, 1),
        outcome: small(&rest, 2),
        body_bytes: small(&rest, 3),
        skipped,
        tries,
    }))
}

fn usage_rows(
    db: &Db,
    by: UsageBy,
    (from_ms, to_ms): (i64, i64),
    rename: &dyn Fn(String) -> String,
) -> Result<Vec<UsageRow>, DbError> {
    let ((key, name), group) = (by.columns(), by.group());
    let sql = format!(
        "SELECT CAST({key} AS TEXT), {name}, sum(n), sum(n_err - n_probe_err), sum(n_no_detail), sum(in_uncached),
         sum(in_cache_read), sum(in_cache_write), sum(in_cache_write_1h), sum(out_tokens), sum(out_reasoning),
         sum(ttft_sum_ms), sum(ttft_n), sum(gen_sum_ms), sum(gen_tokens), sum(gw_sum_us), sum(gw_n),
         sum(n_probe) FROM usage_hourly WHERE hour BETWEEN ?1 AND ?2 GROUP BY {group} ORDER BY {group}"
    );
    let hours = [Value::Int(from_ms.div_euclid(HOUR_MS)), Value::Int(to_ms.div_euclid(HOUR_MS))];
    let found = db.rows(&sql, &hours, |r| {
        let sums = Hour {
            n: small(r, 2),
            errors: small(r, 3),
            no_detail: small(r, 4),
            usage: usage(r, 5),
            ttft_sum: small(r, 11),
            ttft_n: small(r, 12),
            gen_ms: small(r, 13),
            gen_tokens: small(r, 14),
            gw_sum: small(r, 15),
            gw_n: small(r, 16),
            probes: small(r, 17),
            // `errors` 在 SQL 里已经扣掉了探测失败。
            probe_errors: 0,
        };
        let (id, key, name) = by.merged(r.text(0), r.text(1), rename);
        (id, key, name, sums)
    })?;
    let mut at: HashMap<(String, Option<String>), usize> = HashMap::with_capacity(found.len());
    let mut all: Vec<(String, String, Hour)> = Vec::with_capacity(found.len());
    for (id, key, name, sums) in found {
        if let Some(at) = at.get(&id) {
            all[*at].2.add(&sums);
        } else {
            at.insert(id, all.len());
            all.push((key, name, sums));
        }
    }
    let mean = |sum: u64, n: u64| sum.checked_div(n).and_then(|v| u32::try_from(v).ok());
    let row = |(key, name, sums): (String, String, Hour)| UsageRow {
        key,
        name,
        requests: sums.n,
        errors: sums.errors,
        probes: sums.probes,
        no_detail: sums.no_detail,
        usage: sums.usage,
        ttft_ms: mean(sums.ttft_sum, sums.ttft_n),
        tokens_per_s: (sums.gen_ms > 0).then_some(sums.gen_tokens as f64 * 1000.0 / sums.gen_ms as f64),
        gw_us: mean(sums.gw_sum, sums.gw_n),
        ..UsageRow::default()
    };
    Ok(all.into_iter().map(row).collect())
}

/// O(窗口内的尝试数)。
fn compare_rows(db: &Db, from_ms: i64) -> Result<Vec<CompareRow>, DbError> {
    let sql = format!(
        "SELECT channel_id, account_id, model_sent, status, rule, ttft_ms, usage_state, {TOKENS} FROM attempt
         WHERE request_id >= ?1"
    );
    let mut stmt = db.prepare(&sql)?;
    stmt.bind(1, Value::Int(id_at(from_ms)))?;
    let mut groups: HashMap<(u32, u32, String), (CompareRow, Vec<u32>)> = HashMap::new();
    while stmt.step()? {
        let (row, ttft) = groups.entry((small(&stmt, 0), small(&stmt, 1), stmt.text(2))).or_default();
        let ok = (200..400).contains(&stmt.int(3)) && stmt.int(4) == 0;
        row.tries += 1;
        row.errors += u64::from(!ok);
        row.usage_missing += u64::from(ok && usage_state(stmt.int(6)) == UsageState::Missing);
        add_usage(&mut row.usage, &usage(&stmt, 7));
        ttft.extend(maybe(&stmt, 5));
    }
    let labels = db.rows("SELECT kind, id, name FROM label", &[], |r| ((r.int(0), small(r, 1)), r.text(2)))?;
    let labels: HashMap<(i64, u32), String> = labels.into_iter().collect();
    let name = |kind, id| labels.get(&(kind, id)).cloned().unwrap_or_default();
    let mut out: Vec<CompareRow> = groups
        .into_iter()
        .map(|((channel_id, account_id, model), (row, mut ttft))| {
            let middle = ttft.len() / 2;
            let ttft_ms = (!ttft.is_empty()).then(|| *ttft.select_nth_unstable(middle).1);
            let (channel, account) = (name(0, channel_id), name(1, account_id));
            CompareRow { channel_id, account_id, channel, account, model, ttft_ms, ..row }
        })
        .collect();
    out.sort_by(|a, b| (a.channel_id, a.account_id, &a.model).cmp(&(b.channel_id, b.account_id, &b.model)));
    Ok(out)
}

impl Store {
    /// 新的在前。只按时间、渠道、账号、密钥、模型、会话、失败的结果之一筛是 O(log n + limit)；
    /// 再加别的条件，要往回扫这一项和时间范围里的记录。
    pub fn search(&self, query: &RequestQuery) -> Result<Vec<RequestView>, DbError> {
        self.read(|db| search(db, query))
    }

    /// 全部符合条件的合计。`priced` 是计价插件开着。O(k log n)，k 是上面说的要扫的记录数；空间 O(1)，按会话筛时 O(k)。
    pub fn totals(&self, query: &RequestQuery, priced: bool) -> Result<RequestTotals, DbError> {
        self.read(|db| totals(db, query, priced))
    }

    pub fn detail(&self, id: u64) -> Result<Option<RequestDetail>, DbError> {
        self.read(|db| detail(db, id))
    }

    /// 小时汇总。`rename` 之后同名的并成一行。O(时间段内的汇总行数)。
    pub fn usage(
        &self,
        by: UsageBy,
        range: (i64, i64),
        rename: &dyn Fn(String) -> String,
    ) -> Result<Vec<UsageRow>, DbError> {
        self.read(|db| usage_rows(db, by, range, rename))
    }

    /// 各类各占多少字节。要扫一遍头和正文、列一遍数据目录，只在打开存储页时调。O(头和正文的行数 + 文件数)。
    pub fn parts(&self) -> Result<Vec<StoragePart>, DbError> {
        let (headers, bodies, used, mut free) = self.read(|db| {
            let headers = db.int(
                "SELECT (SELECT ifnull(sum(ifnull(length(req), 0) + ifnull(length(res), 0) + ifnull(length(stream), 0)), 0)
                 FROM headers) + (SELECT ifnull(sum(length(CAST(name AS BLOB)) + ifnull(length(CAST(value AS BLOB)), 0)), 0)
                 FROM header_pair)",
                &[],
            )?;
            let made = db.int("SELECT count(*) FROM sqlite_master WHERE name = 'ft_bodies'", &[])? > 0;
            let bodies = if made {
                db.int("SELECT ifnull(sum(length(CAST(data AS BLOB))), 0) FROM ft_bodies", &[])?
            } else {
                0
            };
            let size = db.int("PRAGMA page_size", &[])?;
            let free = db.int("PRAGMA freelist_count", &[])?;
            let used = (db.int("PRAGMA page_count", &[])? - free) * size;
            let bytes = |n: i64| u64::try_from(n).unwrap_or(0);
            Ok((bytes(headers), bytes(bodies), bytes(used), bytes(free * size)))
        })?;
        // 剩下的是请求记录、汇总、插件的表和索引。
        let rest = used.saturating_sub(headers + bodies);
        let dir = &self.shared.dir;
        let (mut backups, mut logs, mut configs, mut prices) = (0, 0, 0, 0);
        for entry in fs::read_dir(dir).map_err(io_failed)? {
            let entry = entry.map_err(io_failed)?;
            let total = match file_kind(&entry.file_name().to_string_lossy()) {
                Some("backups") => &mut backups,
                Some("logs") => &mut logs,
                Some("config_backups") => &mut configs,
                Some("free") => &mut free,
                _ => continue,
            };
            *total += entry.metadata().map_err(io_failed)?.len();
        }
        match fs::read_dir(dir.join("feeds")) {
            Ok(all) => {
                for entry in all {
                    prices += entry.and_then(|e| e.metadata()).map_err(io_failed)?.len();
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(io_failed(e)),
        }
        let all = [
            ("requests", rest),
            ("headers", headers),
            ("bodies", bodies),
            ("logs", logs),
            ("backups", backups),
            ("config_backups", configs),
            ("prices", prices),
            ("free", free),
        ];
        Ok(all.into_iter().map(|(kind, bytes)| StoragePart { kind, bytes }).collect())
    }

    /// 清掉一类。`false` 是没有这一类或这一类不能清。小时汇总不动。
    pub fn clear(&self, kind: &str) -> Result<bool, DbError> {
        let dir = &self.shared.dir;
        let gone = |done: std::io::Result<()>| match done {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(io_failed(e)),
            _ => Ok(()),
        };
        match kind {
            "requests" | "headers" => {
                let all = kind == "requests";
                self.write(move |tx| {
                    tx.run("DELETE FROM headers", &[])?;
                    if all {
                        tx.run("DELETE FROM attempt", &[])?;
                        tx.run("DELETE FROM request", &[])?;
                    }
                    Ok(())
                })?;
                // 头字典和空出来的页由清理收走。
                self.clean();
            }
            // 正在写的 elainahub.log 不删。
            "logs" => gone(fs::remove_file(dir.join("elainahub.log.1")))?,
            "prices" => gone(fs::remove_dir_all(dir.join("feeds")))?,
            "backups" => {
                for entry in fs::read_dir(dir).map_err(io_failed)? {
                    let entry = entry.map_err(io_failed)?;
                    if file_kind(&entry.file_name().to_string_lossy()) == Some("backups") {
                        gone(fs::remove_file(entry.path()))?;
                    }
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// 从 `from_ms` 到现在，各渠道、账号、模型的对比。
    pub fn compare(&self, from_ms: i64) -> Result<Vec<CompareRow>, DbError> {
        self.read(|db| compare_rows(db, from_ms))
    }

    /// 这些账号最后一次请求的时间（没有请求是 0）。走 `request_account` 索引，O(账号数 × log 请求数)。
    pub fn last_used(&self, accounts: impl Iterator<Item = u32>) -> Result<Vec<(u32, i64)>, DbError> {
        let sql = "SELECT max(id) FROM request WHERE account_id = ?1";
        self.read(|db| accounts.map(|id| Ok((id, db.int(sql, &[Value::Int(id.into())])? >> 10))).collect())
    }

    /// 重启前存下、现在仍要遵守的冷却和停用。
    pub fn health(&self) -> Result<Vec<HealthRow>, DbError> {
        let sql = "SELECT scope, key, until_ms, disabled, rule FROM health_state WHERE disabled <> 0 OR until_ms > ?1";
        self.read(|db| {
            db.rows(sql, &[Value::Int(now_ms())], |r| HealthRow {
                scope: r.text(0),
                key: r.text(1),
                until_ms: r.int(2),
                disabled: r.int(3) != 0,
                rule: small(r, 4),
            })
        })
    }

    /// 存储的现状，O(log 请求数)。设置页开着时几秒读一次，不能逐页统计。
    pub fn storage(&self) -> StorageView {
        let s = &self.shared;
        let get = |n: &AtomicU64| n.load(Relaxed);
        let times = self.read(|db| {
            let created = db.int("SELECT value FROM meta WHERE key = 'created_ms'", &[])?;
            Ok((created, db.int("SELECT min(id) FROM request", &[])? >> 10))
        });
        let times_error = times.as_ref().err().map(DbError::say);
        let (history_from_ms, oldest_ms) = times.unwrap_or_default();
        let status = lock(&s.status);
        StorageView {
            error: status.error.clone(),
            last_error: status.last_error.clone(),
            last_error_ms: status.last_error_ms,
            disk_bytes: get(&s.db_bytes),
            limit_bytes: u64::from(status.keep.max_mb.max(1)) * 1024 * 1024,
            times_error,
            history_from_ms,
            oldest_ms,
            bodies_lost: get(&s.bodies_lost),
            headers_lost: get(&s.headers_lost),
            details_lost: get(&s.details_lost),
            write_errors: get(&s.write_errors),
            parse_errors: get(&s.parse_errors),
            plugin_errors: get(&s.plugin_errors),
            restarts: get(&s.restarts),
            cleaning: s.cleaning.load(Relaxed),
            last_clean_ms: status.last_clean_ms,
            clean_paused: status.clean_paused.clone(),
            trimmed: status.trimmed,
            keep: status.keep.clone(),
            keep_headers_days: status.keep_headers_days,
        }
    }
}
