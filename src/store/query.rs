//! 管理接口用的查询，全部走只读连接。
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use elaina_plugin::outcome;

use super::writer::{header_key, id_at, state_code};
use super::{HOUR_MS, Hour, Store, add_usage, lock};
use crate::cost::CostState;
use crate::now_ms;
use crate::redact::HeaderList;
use crate::sqlite::{Db, DbError, Stmt, Value};
use crate::types::{
    CompareRow, HealthRow, Protocol, RequestDetail, RequestFilter, RequestView, StorageView, TryView, Usage, UsageBy,
    UsageRow, UsageState,
};

const TOKENS: &str = "in_uncached, in_cache_read, in_cache_write, in_cache_write_1h, out_tokens, out_reasoning";
const LIST: &str = "SELECT r.id, r.protocol, coalesce(l.name, r.host), r.model, r.reported, r.mismatch, r.status, r.attempts, r.stream,
    r.outcome, r.gw_us, r.ttft_ms, r.duration_ms, r.error, r.in_uncached, r.in_cache_read, r.in_cache_write,
    r.in_cache_write_1h, r.out_tokens, r.out_reasoning, r.plugin, r.replay_of,
    coalesce(r.origin, iif(r.plugin IS NULL, 'client', 'plugin')), r.client
    FROM request r LEFT JOIN label l ON l.kind = 0 AND l.id = r.channel_id";

/// 装不下的数字当作 0，只会来自被别的程序改过的库。
fn small<T: TryFrom<i64> + Default>(row: &Stmt<'_>, at: i32) -> T {
    T::try_from(row.int(at)).unwrap_or_default()
}

fn maybe(row: &Stmt<'_>, at: i32) -> Option<u32> {
    (!row.is_null(at)).then(|| small(row, at))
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
        incomplete: row.int(9) == i64::from(outcome::INCOMPLETE),
        gw_us: small(row, 10),
        ttft_ms: maybe(row, 11),
        duration_ms: small(row, 12),
        error: row.text(13),
        usage: usage(row, 14),
        origin: row.text(22),
        plugin: row.text(20),
        replay_of: (!row.is_null(21)).then(|| small(row, 21)),
        client: row.text(23),
        cost_usd: None,
        cost_state: CostState::Off,
        cost_pending: false,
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

fn list(db: &Db, f: &RequestFilter) -> Result<Vec<RequestView>, DbError> {
    // 带上 <> 0 才用得到 request_outcome 索引。
    let outcome = if f.outcome == Some(outcome::OK) { "r.outcome = ?" } else { "r.outcome <> 0 AND r.outcome = ?" };
    let number = |v: Option<i64>| v.map(Value::Int);
    let given = [
        ("r.id < ?", number(f.before.map(|v| i64::try_from(v).unwrap_or(i64::MAX)))),
        ("r.channel_id = ?", number(f.channel.map(i64::from))),
        ("r.account_id = ?", number(f.account.map(i64::from))),
        (outcome, number(f.outcome.map(i64::from))),
        ("r.client = ?", f.client.as_deref().map(Value::Text)),
        ("instr(lower(r.model), lower(?)) > 0", f.model.as_deref().map(Value::Text)),
        ("coalesce(r.origin, iif(r.plugin IS NULL, 'client', 'plugin')) = ?", f.origin.as_deref().map(Value::Text)),
    ];
    let mut sql = format!("{LIST} WHERE 1");
    let mut values = Vec::new();
    for (clause, value) in given {
        if let Some(value) = value {
            sql.push_str(" AND ");
            sql.push_str(clause);
            values.push(value);
        }
    }
    sql.push_str(" ORDER BY r.id DESC LIMIT ?");
    values.push(Value::Int(i64::try_from(f.limit).unwrap_or(i64::MAX)));
    db.rows(&sql, &values, view)
}

fn detail(db: &Db, id: u64) -> Result<Option<RequestDetail>, DbError> {
    let key = i64::try_from(id).unwrap_or(i64::MAX);
    let mut views = db.rows(&format!("{LIST} WHERE r.id = ?1"), &[Value::Int(key)], view)?;
    let Some(view) = views.pop() else { return Ok(None) };
    let mut all: HashMap<u8, [HeaderList; 3]> = headers(db, &mut Pairs::new(db)?, key)?.into_iter().collect();
    let sql = format!(
        "SELECT a.seq, coalesce(c.name, (SELECT host FROM request WHERE id = a.request_id)), k.name, a.model_sent, a.status, a.duration_ms, a.ttft_ms, a.rule, a.why, a.usage_state,
         a.channel_id, a.account_id, a.body_bytes, {TOKENS}, a.protocol, a.official FROM attempt a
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
            rule: small(r, 7),
            why: r.text(8),
            usage: usage(r, 13),
            usage_state: usage_state(r.int(9)),
            channel_id: small(r, 10),
            account_id: small(r, 11),
            body_bytes: small(r, 12),
            req_headers,
            res_headers,
            stream_headers,
            protocol: protocol(r, 19),
        }
    })?;
    let [req_headers, sent_headers, _] = all.remove(&0).unwrap_or_default();
    let mut rest =
        db.prepare("SELECT operation, agent, class, outcome, session, body_bytes, skipped FROM request WHERE id = ?1")?;
    rest.bind(1, Value::Int(key))?;
    if !rest.step()? {
        // 两次查询之间被清理掉了。
        return Ok(None);
    }
    let bad = |e| DbError::new(1, format!("跳过的账号读不出来：{e}"));
    let skipped = if rest.is_null(6) { Vec::new() } else { serde_json::from_str(&rest.text(6)).map_err(bad)? };
    Ok(Some(RequestDetail {
        view,
        req_headers,
        sent_headers,
        operation: small(&rest, 0),
        agent: small(&rest, 1),
        class: small(&rest, 2),
        outcome: small(&rest, 3),
        session: if rest.is_null(4) { String::new() } else { format!("{:016x}", rest.int(4)) },
        body_bytes: small(&rest, 5),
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
    let (key, name) = by.columns();
    let sql = format!(
        "SELECT CAST({key} AS TEXT), {name}, sum(n), sum(n_err), sum(n_no_detail), sum(in_uncached),
         sum(in_cache_read), sum(in_cache_write), sum(in_cache_write_1h), sum(out_tokens), sum(out_reasoning),
         sum(ttft_sum_ms), sum(ttft_n), sum(gen_sum_ms), sum(gen_tokens), sum(gw_sum_us), sum(gw_n)
         FROM usage_hourly WHERE hour BETWEEN ?1 AND ?2 GROUP BY {key} ORDER BY {key}"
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
        };
        (rename(r.text(0)), r.text(1), sums)
    })?;
    let mut at: HashMap<String, usize> = HashMap::with_capacity(found.len());
    let mut all: Vec<(String, String, Hour)> = Vec::with_capacity(found.len());
    for (key, name, sums) in found {
        if let Some(at) = at.get(&key) {
            all[*at].2.add(&sums);
        } else {
            at.insert(key.clone(), all.len());
            all.push((key, name, sums));
        }
    }
    let mean = |sum: u64, n: u64| sum.checked_div(n).and_then(|v| u32::try_from(v).ok());
    let row = |(key, name, sums): (String, String, Hour)| UsageRow {
        key,
        name,
        requests: sums.n,
        errors: sums.errors,
        no_detail: sums.no_detail,
        usage: sums.usage,
        ttft_ms: mean(sums.ttft_sum, sums.ttft_n),
        tokens_per_s: (sums.gen_ms > 0).then(|| sums.gen_tokens as f64 * 1000.0 / sums.gen_ms as f64),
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
    /// 新的在前。按编号或失败的结果翻页是 O(log n + limit)；按模型、渠道筛选要往回扫，至多 O(n)。
    pub fn list(&self, filter: &RequestFilter) -> Result<Vec<RequestView>, DbError> {
        self.read(|db| list(db, filter))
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

    /// 从 `from_ms` 到现在，各渠道、账号、模型的对比。
    pub fn compare(&self, from_ms: i64) -> Result<Vec<CompareRow>, DbError> {
        self.read(|db| compare_rows(db, from_ms))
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

    /// 存储的现状。要逐页统计各表大小，O(数据库页数)，只给设置页用。
    pub fn storage(&self) -> StorageView {
        let s = &self.shared;
        let get = |n: &AtomicU64| n.load(Relaxed);
        let times = self.read(|db| {
            let created = db.int("SELECT value FROM meta WHERE key = 'created_ms'", &[])?;
            Ok((created, db.int("SELECT min(id) FROM request", &[])? >> 10))
        });
        let tables = self.read(|db| {
            let sql = "SELECT m.tbl_name, sum(s.pgsize) FROM dbstat s JOIN sqlite_master m ON m.name = s.name
                WHERE s.aggregate = TRUE GROUP BY 1 ORDER BY 2 DESC";
            db.rows(sql, &[], |r| (r.text(0), small(r, 1)))
        });
        let tables_error = times.as_ref().err().or(tables.as_ref().err()).map(ToString::to_string).unwrap_or_default();
        let (history_from_ms, oldest_ms) = times.unwrap_or_default();
        let status = lock(&s.status);
        StorageView {
            error: status.error.clone(),
            last_error: status.last_error.clone(),
            last_error_ms: status.last_error_ms,
            disk_bytes: get(&s.db_bytes) + get(&s.legacy_bytes),
            legacy_bytes: get(&s.legacy_bytes),
            limit_bytes: u64::from(status.keep.max_mb.max(1)) * 1024 * 1024,
            tables: tables.unwrap_or_default(),
            tables_error,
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
