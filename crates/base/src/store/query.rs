//! 管理接口用的查询，全部走只读连接。
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use elaina_plugin::{class, operation, outcome};
use serde::Serialize;

use super::writer::{header_key, id_at, state_code};
use super::{HOUR_MS, Hour, Store, add_usage, lock};
use crate::forward::scan::{class_name, same_model};
use crate::now_ms;
use crate::routing::rules::{describe, not_upstream};
use crate::said::Said;
use crate::secrets::Secrets;
use crate::store::cost::{self, CostCounts, CostState, NANO};
use crate::store::redact::{HeaderList, read_back};
use crate::store::sqlite::{Db, DbError, Stmt, Value};
use crate::types::{
    AttemptTiming, Compact, CompactKind, CompareRow, Generation, HeaderSend, HeaderTrace, HealthRow, Protocol, RequestDetail, RequestQuery, RequestSort, RequestTotals, Search,
    RequestView, ResultFilter, StorageView, Transport, TransportFilter, TryView, Usage, UsageBy, UsageRow, UsageState,
};

const TOKENS: &str = "in_uncached, in_cache_read, in_cache_write, in_cache_write_1h, out_tokens, out_reasoning";
macro_rules! succeeded {
    () => {
        "(r.outcome = 0 AND r.status BETWEEN 1 AND 399)"
    };
}
/// 接上算进输出速率的那次尝试，不算的 `gen_ms`、`gen_tokens` 是 NULL。口径和 `super::rate` 是同一个，改一处要改另一处。
/// 0、2 是生成和压缩（`operation::token_priced`），3 是 `Protocol::Gemini`。子查询改列名，免得和 `request` 重名。
macro_rules! rated_join {
    () => {
        concat!(
            "LEFT JOIN (SELECT request_id, seq, model_sent AS gen_model, duration_ms AS gen_ms, out_tokens AS gen_tokens,
                protocol AS gen_protocol, finish AS gen_finish, usage_state AS gen_state FROM attempt) g ON g.request_id = r.id
                AND g.seq = (SELECT attempts FROM request_info WHERE id = r.id) AND ", succeeded!(), "
                AND r.operation IN (0, 2) AND g.gen_state = 0 AND g.gen_tokens > 0 AND g.gen_ms > 0
                AND (g.gen_protocol <> 3 OR g.gen_finish IS NOT NULL)"
        )
    };
}
pub(super) const RATED: &str = rated_join!();
/// 按页中编号取请求。
const PAGE: &str = concat!("SELECT r.id, r.protocol, i.channel, r.model, i.reported, i.mismatch, r.status, i.attempts, r.stream,
    r.outcome, i.gw_us, r.ttft_ms, coalesce(d.total_ms, r.duration_ms), i.error, r.in_uncached, r.in_cache_read, r.in_cache_write,
    r.in_cache_write_1h, r.out_tokens, r.out_reasoning, i.plugin, r.origin, r.key, r.client, r.channel_id,
    r.account_id, i.account, r.sent, i.sent_protocol, i.transport, r.effort, i.effort_sent, i.tier, i.tier_used,
    r.session, r.class, r.compact, r.compact_before, i.compact_out, (SELECT n FROM request_search WHERE request_id = r.id), i.upstream_ws,
    r.cost_nano, c.state, c.pending, g.gen_ms, g.gen_tokens, r.operation,
    coalesce(r.tries, i.attempts)
    FROM json_each(?1) j CROSS JOIN request r ON r.id = j.value CROSS JOIN request_info i ON i.id = r.id
    LEFT JOIN request_cost c ON c.request_id = r.id
    LEFT JOIN request_timing d ON d.request_id = r.id
    ", rated_join!(), " ORDER BY j.key");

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
pub fn said(text: String) -> serde_json::Value {
    serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text))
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
pub fn usage(row: &Stmt<'_>, at: i32) -> Usage {
    Usage {
        input: small(row, at),
        cache_read: small(row, at + 1),
        cache_write: small(row, at + 2),
        cache_write_1h: small(row, at + 3),
        output: small(row, at + 4),
        reasoning: small(row, at + 5),
    }
}

pub fn protocol(row: &Stmt<'_>, at: i32) -> Option<Protocol> {
    let known = Protocol::ALL.into_iter().find(|p| *p as i64 == row.int(at));
    known.filter(|_| !row.is_null(at))
}

pub fn usage_state(code: i64) -> UsageState {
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
    secrets: &'a Secrets,
    seen: HashMap<i64, (String, String)>,
}

impl<'a> Pairs<'a> {
    fn new(db: &'a Db, secrets: &'a Secrets) -> Result<Pairs<'a>, DbError> {
        let lookup = db.prepare("SELECT name, value FROM header_pair WHERE id = ?1")?;
        Ok(Pairs { lookup, secrets, seen: HashMap::new() })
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
                let pair = if found {
                    (self.lookup.text(0), self.lookup.text(1))
                } else {
                    ("[缺少头字段字典项]".into(), String::new())
                };
                self.lookup.reset();
                self.seen.insert(id, pair);
            }
            let (known_name, known_value) = self.seen.get(&id).map_or(("", ""), |(n, v)| (n, v));
            let name = name.unwrap_or(known_name);
            out.push((name.to_owned(), read_back(name, value.unwrap_or(known_value), self.secrets)));
        }
        Ok(out)
    }
}

/// 从第 `at` 列起：种类、压缩前、摘要。
fn compact(row: &Stmt<'_>, at: i32, failed: bool) -> Option<Compact> {
    let kind = CompactKind::ALL.into_iter().find(|kind| *kind as i64 == row.int(at)).filter(|_| !row.is_null(at))?;
    Some(Compact { kind, before: small(row, at + 1), out: small(row, at + 2), failed })
}

/// `priced` 是花费插件开着。关掉就不显示花费。
fn view(row: &Stmt<'_>) -> RequestView {
    let model = row.text(3);
    let own: u32 = small(row, 7);
    let sent = maybe_text(row, 27).unwrap_or_else(|| if own > 0 { model.clone() } else { String::new() });
    let cost = cost::cost(row, 41);
    let failed = !super::succeeded(small(row, 6), small(row, 9));
    RequestView {
        search: Search::of(small(row, 46), small(row, 39), !failed),
        id: small(row, 0),
        time_ms: row.int(0) >> 10,
        protocol: protocol(row, 1).unwrap_or(Protocol::Chat),
        task_query: row.int(46) == i64::from(operation::TASK_QUERY),
        search_api: row.int(46) == i64::from(operation::ALPHA_SEARCH),
        channel: row.text(2),
        model,
        reported_model: row.text(4),
        model_mismatch: row.int(5) != 0,
        status: small(row, 6),
        // 含并进这一行的更早几次请求。
        attempts: small(row, 47),
        stream: row.int(8) != 0,
        aborted: [outcome::CANCELED, outcome::INCOMPLETE].map(i64::from).contains(&row.int(9)),
        gw_us: small(row, 10),
        ttft_ms: maybe(row, 11),
        generation: Generation { gen_ms: small(row, 44), gen_tokens: small(row, 45) },
        duration_ms: small(row, 12),
        error: said(row.text(13)),
        usage: usage(row, 14),
        origin: row.text(21),
        plugin: row.text(20),
        key: row.text(22),
        client: row.text(23),
        class: class_name(small(row, 35)),
        compact: compact(row, 36, failed),
        result: result_name(small(row, 9)),
        channel_id: small(row, 24),
        account_id: small(row, 25),
        account: row.text(26),
        upstream_model: sent,
        upstream_protocol: protocol(row, 28),
        transport: (!row.is_null(29)).then(|| if row.int(29) == 1 { Transport::Sse } else { Transport::Http }),
        effort: maybe_text(row, 30),
        effort_sent: maybe_text(row, 31),
        tier: maybe_text(row, 32),
        tier_used: maybe_text(row, 33),
        session: (!row.is_null(34)).then(|| format!("{:016x}", row.int(34))),
        cost_usd: cost.usd(),
        cost_state: cost.state,
        cost_pending: cost.pending,
        cost_peak: None,
        cost_over: None,
        upstream_ws: row.int(40) != 0,
    }
}

#[derive(Default)]
struct Heads {
    req: HeaderList,
    res: HeaderList,
    stream: HeaderList,
    trace: Option<HeaderTrace>,
    early: Option<bool>,
}

fn headers(db: &Db, pairs: &mut Pairs<'_>, id: i64) -> Result<HashMap<u32, Heads>, DbError> {
    let mut rows = db.prepare(
        "SELECT h.key, h.req, h.res, h.stream, t.early, t.ws, t.send
         FROM headers h LEFT JOIN header_trace t ON h.key = t.key
         WHERE h.key BETWEEN ?1 AND ?2",
    )?;
    rows.bind_all(&[Value::Int(header_key(id, 0)), Value::Int(header_key(id, u8::MAX))])?;
    let mut out = HashMap::new();
    while rows.step()? {
        let trace = if rows.is_null(6) {
            None
        } else {
            let send = match rows.int(6) {
                n if n == HeaderSend::NotSent as i64 => HeaderSend::NotSent,
                n if n == HeaderSend::Http as i64 => HeaderSend::Http,
                n if n == HeaderSend::Websocket as i64 => HeaderSend::Websocket,
                n if n == HeaderSend::ReusedWebsocket as i64 => HeaderSend::ReusedWebsocket,
                _ => HeaderSend::Unknown,
            };
            let (mut ws_request, mut ws_response): (HeaderList, HeaderList) = if rows.is_null(5) {
                Default::default()
            } else {
                serde_json::from_str(&rows.text(5)).map_err(|_| DbError::new(1, Said::new("error.db.header_trace")))?
            };
            for (name, value) in ws_request.iter_mut().chain(&mut ws_response) {
                *value = read_back(name, value, pairs.secrets);
            }
            Some(HeaderTrace { send, ws_request, ws_response })
        };
        let groups = Heads {
            req: pairs.decode(rows.column(1))?,
            res: pairs.decode(rows.column(2))?,
            stream: pairs.decode(rows.column(3))?,
            early: (!rows.is_null(4)).then(|| rows.int(4) != 0),
            trace,
        };
        out.insert((rows.int(0) & 0xff) as u32, groups);
    }
    Ok(out)
}

/// 一段 SQL 条件和它的参数。值只走绑定，不拼进句子。
struct Filter {
    sql: String,
    values: Vec<Bound>,
}

/// 参数的值，自己带着文字。
#[derive(Clone)]
enum Bound {
    Int(i64),
    Text(String),
}

impl Bound {
    fn value(&self) -> Value<'_> {
        match self {
            Bound::Int(v) => Value::Int(*v),
            Bound::Text(v) => Value::Text(v),
        }
    }
}

impl Filter {
    fn and(&mut self, clause: &str, values: impl IntoIterator<Item = Bound>) {
        self.sql.push_str(" AND ");
        self.sql.push_str(clause);
        self.values.extend(values);
    }

    fn values(&self) -> Vec<Value<'_>> {
        self.values.iter().map(Bound::value).collect()
    }
}

/// 搜索的字对得上哪些：模型名、渠道名、账号名、报错，会话编号的开头，或整个请求编号。
/// 重发链上任一编号都找到整条链，列表只列其中看得见的那一行；Responses WebSocket 握手的编号找到这条连接的每一轮。
/// 名字和报错各查一次小表，每条请求只比模型名和编号。
fn words(filter: &mut Filter, q: &str) {
    let like: String = q.chars().flat_map(|c| [Some('\\').filter(|_| "%_\\".contains(c)), Some(c)]).flatten().collect();
    let like = Bound::Text(format!("%{like}%"));
    let mut any = String::from(
        r"r.model LIKE ? ESCAPE '\' OR r.sent LIKE ? ESCAPE '\'
        OR r.channel_id IN (SELECT id FROM label WHERE kind = 0 AND name LIKE ? ESCAPE '\')
        OR r.account_id IN (SELECT id FROM label WHERE kind = 1 AND name LIKE ? ESCAPE '\')
        OR r.id IN (SELECT id FROM request_info WHERE error IS NOT NULL AND error LIKE ? ESCAPE '\')",
    );
    let mut values = vec![like; 5];
    let hex = (6..=16).contains(&q.len()) && q.bytes().all(|b| b.is_ascii_hexdigit());
    if hex && let Ok(start) = u64::from_str_radix(q, 16) {
        // 开头相同的编号连成一段。位模式不变地存成有符号数，这一段仍然连着。
        let rest = 64 - 4 * q.len() as u32;
        let low = start << rest;
        let high = low | ((1u64 << rest) - 1);
        any.push_str(" OR r.session BETWEEN ? AND ?");
        values.extend([Bound::Int(low as i64), Bound::Int(high as i64)]);
    }
    if q.len() >= 13 && let Ok(id) = q.parse() {
        // 链上任一编号都对上整条链：先走到最后一条，再带上并进它的每一条，合计和不筛选时一样按原始条数算。
        // 重发链上的编号只增不减，不会绕圈。O(链长 × log 请求数 + 这条连接的轮数)。
        any.push_str(
            " OR r.id IN (WITH RECURSIVE tail(id) AS (SELECT ? UNION ALL
                SELECT p.resent_by FROM tail JOIN request p ON p.id = tail.id WHERE p.resent_by IS NOT NULL),
              chain(id) AS (SELECT max(id) FROM tail UNION ALL
                SELECT p.id FROM chain JOIN request p ON p.resent_by = chain.id)
              SELECT id FROM chain)
            OR r.id IN (SELECT request_id FROM request_connection WHERE connection = ?)",
        );
        values.extend([Bound::Int(id), Bound::Int(id)]);
    }
    filter.and(&format!("({any})"), values);
}

/// 和小时汇总用的 `super::succeeded`、`super::failed` 是同一个口径。两列都不会是 NULL。
const SUCCEEDED: &str = succeeded!();
/// 含空响应和不完整。取消的（3）只有没给过内容、又有尝试败在上游的才算，哪些规则不算见 `not_upstream`。
/// 只有取消的行才查 `attempt`，走它的主键，每行 O(log 尝试总数 + 这条的尝试数)。
const FAILED: &str = concat!("(CASE r.outcome WHEN 3 THEN r.ttft_ms IS NULL AND r.status <> 101 AND EXISTS (
    SELECT 1 FROM attempt f WHERE f.request_id = r.id AND f.rule NOT IN (", not_upstream!(sql), ")) ELSE NOT ", succeeded!(), " END)");
/// 最后一次尝试走上游 WebSocket 的。条件要和 `writer::open` 里的部分索引一字不差，才用得上它。
const WS: &str = "(SELECT id FROM request_info WHERE upstream_ws = 1)";

fn conditions(q: &RequestQuery) -> Filter {
    // 边答边压的是主对话，按压缩筛时也要有它。
    let kind = if q.class == Some(class::COMPACTION) { "r.compact IS NOT NULL AND ? >= 0" } else { "r.class = ?" };
    let searched = "(r.operation = ? OR r.id IN (SELECT request_id FROM request_search))";
    let is_search = format!("(r.operation = {}) = ?", operation::ALPHA_SEARCH);
    let number = |v: Option<i64>| v.map(Bound::Int);
    let text = |v: &Option<String>| v.clone().map(Bound::Text);
    let time = |ms: i64| id_at(ms.min(i64::MAX >> 10));
    let given = [
        ("r.id >= ?", number(q.since.map(time))),
        ("r.id < ?", number(q.until.map(time))),
        ("r.id <= ?", number(q.upto.map(|id| i64::try_from(id).unwrap_or(i64::MAX)))),
        ("r.channel_id = ?", number(q.channel.map(i64::from))),
        ("r.account_id = ?", number(q.account.map(i64::from))),
        ("r.client = ?", text(&q.client)),
        ("r.protocol = ?", number(q.protocol.map(|p| p as i64))),
        (is_search.as_str(), q.search_api.map(|v| Bound::Int(v.into()))),
        ("r.status = ?", number(q.status.map(i64::from))),
        ("r.effort = ?", text(&q.effort)),
        (kind, number(q.class.map(i64::from))),
        ("r.session = ?", number(q.session.map(|v| v as i64))),
        ("r.key = ?", text(&q.key)),
        (searched, q.search.then_some(Bound::Int(operation::ALPHA_SEARCH.into()))),
        ("r.origin = ?", text(&q.origin).filter(|_| q.origin.as_deref() != Some("external"))),
    ];
    let mut filter = Filter { sql: String::from("1"), values: Vec::new() };
    for (clause, value) in given {
        if let Some(value) = value {
            filter.and(clause, [value]);
        }
    }
    match q.result {
        None => {}
        Some(ResultFilter::Ok) => filter.and(SUCCEEDED, []),
        Some(ResultFilter::Error) => filter.and(FAILED, []),
        Some(ResultFilter::Canceled) => filter.and(&format!("r.outcome = 3 AND NOT {FAILED}"), []),
        Some(ResultFilter::Only(code)) => filter.and("r.outcome = ?", [Bound::Int(code.into())]),
    }
    match q.transport {
        None => {}
        Some(TransportFilter::Ws) => filter.and(&format!("r.id IN {WS}"), []),
        Some(TransportFilter::Stream) => filter.and(&format!("r.stream <> 0 AND r.id NOT IN {WS}"), []),
        Some(TransportFilter::Sync) => filter.and(&format!("r.stream = 0 AND r.id NOT IN {WS}"), []),
    }
    if !q.models.is_empty() {
        let names = q.models.iter().cloned().map(Bound::Text);
        let n = vec!["?"; q.models.len()].join(",");
        filter.and(&format!("(r.model IN ({n}) OR r.sent IN ({n}))"), names.clone().chain(names));
    }
    if q.origin.as_deref() == Some("external") {
        filter.and("r.origin NOT IN ('probe','hidden','test')", []);
    }
    if !q.cost_states.is_empty() {
        let n = vec!["?"; q.cost_states.len()].join(",");
        filter.and(&format!("c.state IN ({n})"), q.cost_states.iter().map(|&state| Bound::Int(state as i64)));
    }
    if let Some(q) = &q.q {
        words(&mut filter, q);
    }
    filter
}

/// 排序用的列。
fn sort_key(sort: RequestSort) -> &'static str {
    match sort {
        RequestSort::Time => "r.id",
        RequestSort::Input => "(r.in_uncached + r.in_cache_read + r.in_cache_write)",
        RequestSort::Output => "r.out_tokens",
        // 没有输入时除以 0，得 NULL。
        RequestSort::CacheRate => "(r.in_cache_read * 1.0 / (r.in_uncached + r.in_cache_read + r.in_cache_write))",
        RequestSort::Cost => "r.cost_nano",
        RequestSort::Duration => "coalesce((SELECT total_ms FROM request_timing WHERE request_id = r.id), r.duration_ms)",
        RequestSort::Ttft => "r.ttft_ms",
    }
}

/// 并进别的行的不单独列。翻页钉住时，重发它的那条还没算进来，它就照常列，不会丢行。
fn shown(q: &RequestQuery) -> String {
    let until = q.until.map(|ms| id_at(ms.min(i64::MAX >> 10)) - 1);
    let upto = q.upto.map(|id| i64::try_from(id).unwrap_or(i64::MAX));
    match until.into_iter().chain(upto).min() {
        Some(last) => format!("(r.resent_by IS NULL OR r.resent_by > {last})"),
        None => "r.resent_by IS NULL".to_owned(),
    }
}

/// 一页。先在 `request` 上挑出编号，再按编号取要显示的。没有数的排最后，一样的新的在前。
fn search(db: &Db, q: &RequestQuery) -> Result<Vec<RequestView>, DbError> {
    let mut filter = conditions(q);
    let key = sort_key(q.sort);
    let way = if q.asc { "ASC" } else { "DESC" };
    let order = if q.sort == RequestSort::Time { format!("r.id {way}") } else { format!("{key} IS NULL, {key} {way}, r.id DESC") };
    filter.values.extend([Bound::Int(i64::try_from(q.limit).unwrap_or(i64::MAX)), Bound::Int(q.offset.into())]);
    let source = if !q.cost_states.is_empty() { "request_cost c JOIN request r ON r.id = c.request_id" } else { "request r" };
    let sql = format!("SELECT r.id FROM {source} WHERE {} AND {} ORDER BY {order} LIMIT ? OFFSET ?", filter.sql, shown(q));
    let ids = db.rows(&sql, &filter.values(), |r| r.int(0))?;
    by_ids(db, &ids)
}

pub(super) fn by_ids(db: &Db, ids: &[i64]) -> Result<Vec<RequestView>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = serde_json::json!(ids).to_string();
    let mut out = db.rows(PAGE, &[Value::Text(&ids)], view)?;
    cost::marks(db, &mut out)?;
    Ok(out)
}

fn totals(db: &Db, q: &RequestQuery) -> Result<RequestTotals, DbError> {
    let filter = conditions(q);
    let states = CostState::ALL.map(|state| format!("sum(c.state = {})", state as i64)).join(", ");
    let sql = format!(
        "SELECT count(*), sum({FAILED}), sum(in_uncached), sum(in_cache_read),
         sum(in_cache_write), sum(in_cache_write_1h), sum(out_tokens), sum(out_reasoning),
         sum(CASE WHEN {SUCCEEDED} THEN ttft_ms END), count(CASE WHEN {SUCCEEDED} THEN ttft_ms END),
         sum(CASE WHEN {SUCCEEDED} THEN coalesce(d.total_ms, r.duration_ms) END), min(id) >> 10, max(id) >> 10, total(cost_nano), count(cost_nano),
         sum(compact IS NOT NULL AND {SUCCEEDED}), total(CASE WHEN compact IS NOT NULL THEN cost_nano END),
         count(CASE WHEN compact IS NOT NULL THEN cost_nano END), sum(g.gen_ms), sum(g.gen_tokens), sum({SUCCEEDED}), {states},
         sum({shown})
         FROM request r LEFT JOIN request_cost c ON c.request_id = r.id
         LEFT JOIN request_timing d ON d.request_id = r.id {RATED} WHERE {}",
        filter.sql,
        shown = shown(q)
    );
    let row = |r: &Stmt<'_>| {
        let count: u64 = small(r, 0);
        let mut costs = CostCounts::default();
        for (state, column) in CostState::ALL.into_iter().zip(21..) {
            costs.add(state, small(r, column));
        }
        costs.add(CostState::Unclassified, count.saturating_sub(costs.total()));
        RequestTotals {
            count,
            rows: small(r, 21 + CostState::ALL.len() as i32),
            failed: small(r, 1),
            usage: usage(r, 2),
            ttft_sum_ms: small(r, 8),
            ttft_n: small(r, 9),
            duration_sum_ms: small(r, 10),
            duration_n: small(r, 20),
            gen_ms: small(r, 18),
            gen_tokens: small(r, 19),
            first_ms: (!r.is_null(11)).then(|| r.int(11)),
            last_ms: (!r.is_null(12)).then(|| r.int(12)),
            cost_usd: (r.int(14) > 0).then(|| cost::real(r, 13) / NANO),
            cost_counts: costs,
            compactions: small(r, 15),
            compaction_cost_usd: (r.int(17) > 0).then(|| cost::real(r, 16) / NANO),
            account_changes: None,
        }
    };
    let mut all = db.rows(&sql, &filter.values(), row)?.pop().unwrap_or_default();
    if q.session.is_some() {
        // 没有选出账号的不算换过。
        let sql = format!(
            "SELECT count(*) FROM (SELECT r.account_id AS now, lag(r.account_id) OVER (ORDER BY r.id) AS old
             FROM request r LEFT JOIN request_cost c ON c.request_id = r.id WHERE {} AND r.account_id <> 0) WHERE now <> old",
            filter.sql
        );
        all.account_changes = u64::try_from(db.int(&sql, &filter.values())?).ok();
    }
    Ok(all)
}

fn tries(db: &Db, id: i64, heads: &mut HashMap<u32, Heads>) -> Result<Vec<TryView>, DbError> {
    let sql = format!(
        "SELECT a.seq, coalesce(c.name, (SELECT channel FROM request_info WHERE id = a.request_id)), k.name, a.model_sent, a.status, a.duration_ms, a.rule, a.why, a.usage_state,
         a.channel_id, a.account_id, a.body_bytes, {TOKENS}, a.protocol, a.official,
         a.upstream_ws, a.ws_conn, a.ws_fallback, a.ws_error,
         t.seq, t.sent_ms, t.first_byte_ms, t.first_content_ms, t.first_text_ms, t.last_output_ms,
         t.upstream_end_ms, t.cleanup_ms, t.unknown_event, x.started_ms, x.error, a.effort_sent, a.effort_reported,
         a.model_last, a.tier_sent, a.tier_reported, a.top_p_sent, a.top_p_reported
         FROM attempt a
         LEFT JOIN attempt_timing t ON t.request_id = a.request_id AND t.seq = a.seq
         LEFT JOIN attempt_result x ON x.request_id = a.request_id AND x.seq = a.seq
         LEFT JOIN label c ON c.kind = 0 AND c.id = a.channel_id
         LEFT JOIN label k ON k.kind = 1 AND k.id = a.account_id
         WHERE a.request_id = ?1 ORDER BY a.seq"
    );
    db.rows(&sql, &[Value::Int(id)], |r| {
        let seq = small(r, 0);
        let heads = heads.remove(&seq).unwrap_or_default();
        let timing = (!r.is_null(24)).then(|| AttemptTiming {
            sent_ms: maybe(r, 25),
            first_byte_ms: maybe(r, 26),
            first_content_ms: maybe(r, 27),
            first_text_ms: maybe(r, 28),
            last_output_ms: maybe(r, 29),
            upstream_end_ms: maybe(r, 30),
            cleanup_ms: maybe(r, 31),
            unknown_event: maybe_text(r, 32).map(String::into_boxed_str),
            ..AttemptTiming::default()
        });
        let ttft_ms = timing.as_ref().and_then(|t| t.first_content_ms?.checked_sub(t.sent_ms?));
        let model_sent = r.text(3);
        let model_last = maybe_text(r, 37);
        let model_matches_sent = !model_sent.is_empty()
            && model_last.as_deref().is_some_and(|model| same_model(&model_sent, model));
        TryView {
            seq,
            channel: r.text(1),
            account: r.text(2),
            model_sent,
            official: (!r.is_null(19)).then(|| r.text(19)),
            status: small(r, 4),
            started_ms: (!r.is_null(33)).then(|| r.int(33)),
            duration_ms: small(r, 5),
            ttft_ms,
            timing,
            rule: match small::<u8>(r, 6) {
                0 => 0.into(),
                id => describe(id).into(),
            },
            why: said(r.text(7)),
            error: maybe_text(r, 34).map(said),
            usage: usage(r, 12),
            usage_state: usage_state(r.int(8)),
            channel_id: small(r, 9),
            account_id: small(r, 10),
            body_bytes: small(r, 11),
            req_headers: heads.req,
            res_headers: heads.res,
            stream_headers: heads.stream,
            header_trace: heads.trace,
            protocol: protocol(r, 18),
            upstream_ws: r.int(20) != 0,
            ws_conn: r.int(21).unsigned_abs(),
            ws_fallback: small(r, 22),
            ws_error: maybe_text(r, 23),
            effort_sent: maybe_text(r, 35),
            effort_reported: maybe_text(r, 36),
            model_last,
            model_matches_sent,
            tier_sent: maybe_text(r, 38),
            tier_reported: maybe_text(r, 39),
            top_p_sent: (!r.is_null(40)).then(|| cost::real(r, 40)),
            top_p_reported: (!r.is_null(41)).then(|| cost::real(r, 41)),
        }
    })
}

/// 详情里最多带出这么多条更早的请求。
const EARLIER: usize = 1000;

/// 并进这一行的更早几次请求里的尝试，按时间排，不带请求头。没有尝试的那条（选路前就被拒）用请求自己的结果补一项。
/// 只带最近的 `EARLIER` 条，第二个值是没带的条数。走 `request_resent` 索引，O(并进来的条数 × log + 尝试数)。
fn earlier(db: &Db, id: i64) -> Result<(Vec<TryView>, u64), DbError> {
    let mut ids = db.rows(
        "WITH RECURSIVE s(id) AS (SELECT id FROM request WHERE resent_by = ?1
           UNION ALL SELECT p.id FROM s JOIN request p ON p.resent_by = s.id)
         SELECT id FROM s",
        &[Value::Int(id)],
        |r| r.int(0),
    )?;
    if ids.is_empty() {
        return Ok((Vec::new(), 0));
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let omitted = ids.len().saturating_sub(EARLIER) as u64;
    ids.truncate(EARLIER);
    let ids = serde_json::json!(ids).to_string();
    let found = db.rows(
        "SELECT r.id, i.attempts, r.status, coalesce(d.total_ms, r.duration_ms), i.error, r.channel_id, r.account_id,
           i.channel, i.account, i.body_bytes
         FROM json_each(?1) j CROSS JOIN request r ON r.id = j.value CROSS JOIN request_info i ON i.id = r.id
         LEFT JOIN request_timing d ON d.request_id = r.id ORDER BY r.id",
        &[Value::Text(&ids)],
        |r| (r.int(0), r.int(1), TryView {
            seq: 0,
            status: small(r, 2),
            started_ms: Some(r.int(0) >> 10),
            duration_ms: small(r, 3),
            error: maybe_text(r, 4).map(said),
            channel_id: small(r, 5),
            account_id: small(r, 6),
            channel: r.text(7),
            account: r.text(8),
            body_bytes: small(r, 9),
            model_sent: String::new(),
            official: None,
            ttft_ms: None,
            timing: None,
            rule: 0.into(),
            why: said(String::new()),
            usage: Usage::default(),
            usage_state: UsageState::Missing,
            req_headers: Vec::new(),
            res_headers: Vec::new(),
            stream_headers: Vec::new(),
            header_trace: None,
            protocol: None,
            upstream_ws: false,
            ws_conn: 0,
            ws_fallback: 0,
            ws_error: None,
            effort_sent: None,
            effort_reported: None,
            model_last: None,
            model_matches_sent: true,
            tier_sent: None,
            tier_reported: None,
            top_p_sent: None,
            top_p_reported: None,
        }),
    )?;
    let mut all = Vec::with_capacity(found.len());
    for (request, attempts, ended) in found {
        let got = if attempts > 0 { tries(db, request, &mut HashMap::new())? } else { Vec::new() };
        if got.is_empty() {
            all.push(ended);
        } else {
            all.extend(got);
        }
    }
    Ok((all, omitted))
}

fn detail(db: &Db, secrets: &Secrets, id: u64) -> Result<Option<RequestDetail>, DbError> {
    let key = i64::try_from(id).unwrap_or(i64::MAX);
    let mut views = by_ids(db, &[key])?;
    let Some(view) = views.pop() else { return Ok(None) };
    let mut all = headers(db, &mut Pairs::new(db, secrets)?, key)?;
    let tries = tries(db, key, &mut all)?;
    let (earlier, earlier_omitted) = earlier(db, key)?;
    let client = all.remove(&0).unwrap_or_default();
    let mut rest =
        db.prepare("SELECT r.operation, i.agent, r.outcome, i.body_bytes, i.skipped,
            (SELECT first_text_ms FROM request_timing WHERE request_id = r.id)
            FROM request r JOIN request_info i ON i.id = r.id WHERE r.id = ?1")?;
    rest.bind(1, Value::Int(key))?;
    if !rest.step()? {
        // 两次查询之间被清理掉了。
        return Ok(None);
    }
    let bad = |e: serde_json::Error| DbError::new(1, Said::new("error.db.skipped").with("detail", e.to_string()));
    let skipped = if rest.is_null(4) { Vec::new() } else { serde_json::from_str(&rest.text(4)).map_err(bad)? };
    Ok(Some(RequestDetail {
        view,
        first_text_ms: maybe(&rest, 5),
        req_headers: client.req,
        sent_headers: client.res,
        early_headers: client.early,
        operation: small(&rest, 0),
        agent: small(&rest, 1),
        outcome: small(&rest, 2),
        body_bytes: small(&rest, 3),
        skipped,
        earlier,
        earlier_omitted,
        tries,
    }))
}

fn usage_rows(
    db: &Db,
    by: UsageBy,
    (from_ms, to_ms): (i64, i64),
    own: bool,
    rename: &dyn Fn(String) -> String,
) -> Result<Vec<UsageRow>, DbError> {
    let ((key, name), group) = (by.columns(), by.group());
    // 渠道和账号看上游的首字，不把选路、排队和别家的重试算给它。
    let by_upstream = matches!(by, UsageBy::Upstream | UsageBy::Account);
    let first = if by_upstream { "sum(upstream_sum_ms), sum(upstream_n)" } else { "sum(ttft_sum_ms), sum(ttft_n)" };
    let (source, charges, which) = if by == UsageBy::Minute {
        // 主键的高位就是开始时间，只碰这段里开始的行。列名照小时汇总。
        let rows = format!(
            "(SELECT ((r.id >> 10) + r.duration_ms) / 60000 * 60000 AS minute, 1 AS n, {FAILED} AS n_err,
              cost_nano IS NULL AS n_unpriced, {TOKENS},
              CASE WHEN {SUCCEEDED} THEN ttft_ms END AS ttft_sum_ms, ttft_ms IS NOT NULL AND {SUCCEEDED} AS ttft_n,
              g.gen_ms AS window_ms, g.gen_tokens AS generated_tokens, cost_nano
              FROM request r {RATED}
              WHERE r.id BETWEEN ?1 AND ?2 AND (origin IN ('probe', 'hidden', 'test')) = ?3)"
        );
        let charges = "SELECT ((r.id >> 10) + r.duration_ms) / 60000 * 60000 AS minute,
            c.state, 1 AS n, 1 AS listed FROM request r JOIN request_cost c ON c.request_id = r.id
            WHERE r.id BETWEEN ?1 AND ?2 AND (r.origin IN ('probe', 'hidden', 'test')) = ?3";
        (rows, format!("({charges})"), [id_at(from_ms), id_at(to_ms.min(i64::MAX >> 11)) | 1023, own.into()])
    } else {
        const CELL: &str = "USING (hour, channel_id, account_id, model, key, protocol, own)";
        let upstream = if by_upstream { format!("LEFT JOIN usage_upstream_hourly {CELL}") } else { String::new() };
        let rows = format!("usage_hourly LEFT JOIN usage_rate_hourly {CELL} {upstream}
                    WHERE hour BETWEEN ?1 AND ?2 AND own = ?3");
        let charges = "(SELECT * FROM usage_cost_hourly WHERE hour BETWEEN ?1 AND ?2 AND own = ?3)";
        (rows, charges.to_owned(), [from_ms.div_euclid(HOUR_MS), to_ms.div_euclid(HOUR_MS), own.into()])
    };
    let sql = format!(
        "SELECT CAST({key} AS TEXT), {name}, sum(n), sum(n_err), sum(n_unpriced), {},
         {first}, sum(window_ms), sum(generated_tokens), total(cost_nano)
         FROM {source} GROUP BY {group} ORDER BY {group}",
        TOKENS.split(", ").map(|column| format!("sum({column})")).collect::<Vec<_>>().join(", ")
    );
    let which = which.map(Value::Int);
    let found = db.rows(&sql, &which, |r| {
        let sums = Hour {
            n: small(r, 2),
            errors: small(r, 3),
            without_cost: small(r, 4),
            usage: usage(r, 5),
            ttft_sum: small(r, 11),
            ttft_n: small(r, 12),
            gen_ms: small(r, 13),
            gen_tokens: small(r, 14),
            cost: cost::real(r, 15) as i64,
            // 按渠道和账号分时，上游首字已经放在 ttft 里。
            ..Hour::default()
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
    let mut counts = vec![(CostCounts::default(), CostCounts::default()); all.len()];
    let sql = format!(
        "SELECT CAST({key} AS TEXT), {name}, state, sum(n), sum(listed) FROM {charges} GROUP BY {group}, state",
    );
    let mut charges = db.prepare(&sql)?;
    charges.bind_all(&which)?;
    while charges.step()? {
        let (id, _, _) = by.merged(charges.text(0), charges.text(1), rename);
        if let Some(at) = at.get(&id) {
            let state = CostState::from_code(charges.int(2));
            counts[*at].0.add(state, small(&charges, 3));
            counts[*at].1.add(state, small(&charges, 4));
        }
    }
    let row = |((key, name, sums), (mut counts, listed)): ((String, String, Hour), (CostCounts, CostCounts))| {
        counts.add(CostState::Unclassified, sums.n.saturating_sub(counts.total()));
        UsageRow {
            key,
            name,
            requests: sums.n,
            errors: sums.errors,
            usage: sums.usage,
            ttft_sum_ms: sums.ttft_sum,
            ttft_n: sums.ttft_n,
            gen_ms: sums.gen_ms,
            gen_tokens: sums.gen_tokens,
            cost_usd: (sums.n > sums.without_cost).then_some(sums.cost as f64 / NANO),
            cost_counts: counts,
            cost_listed: listed,
        }
    };
    Ok(all.into_iter().zip(counts).map(row).collect())
}

/// O(窗口内的尝试数)。
fn compare_rows(db: &Db, from_ms: i64) -> Result<Vec<CompareRow>, DbError> {
    let sql = format!(
        "SELECT channel_id, account_id, model_sent, status, rule, t.first_content_ms - t.sent_ms, usage_state, {TOKENS}
         FROM attempt a LEFT JOIN attempt_timing t ON t.request_id = a.request_id AND t.seq = a.seq
         WHERE a.request_id >= ?1"
    );
    let mut stmt = db.prepare(&sql)?;
    stmt.bind(1, Value::Int(id_at(from_ms)))?;
    let mut groups: HashMap<(u32, u32, String), (CompareRow, Vec<u32>)> = HashMap::new();
    while stmt.step()? {
        let (row, ttft) = groups.entry((small(&stmt, 0), small(&stmt, 1), stmt.text(2))).or_default();
        let (status, rule) = (stmt.int(3), stmt.int(4));
        let ok = (200..400).contains(&status) && rule == 0;
        row.tries += 1;
        // 没收到回复又没命中失败规则的是取消。
        row.errors += u64::from(!ok && (status, rule) != (0, 0));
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
    /// 一页请求，顺序和起点见 `RequestQuery`。按时间排时走主键，O(offset + limit + 没筛中的)；按别的列排要扫一遍
    /// 按费用分类、时间排序使用分类和请求编号的复合索引。
    pub fn search(&self, query: &RequestQuery) -> Result<Vec<RequestView>, DbError> {
        self.read(|db| db.snapshot(|db| search(db, query)))
    }

    /// 全部符合条件的合计，不管翻到哪一页。扫一遍窄表里的 k 条，O(k)；空间 O(1)，按会话筛时 O(k)。
    pub fn totals(&self, query: &RequestQuery) -> Result<RequestTotals, DbError> {
        self.read(|db| db.snapshot(|db| totals(db, query)))
    }

    pub fn detail(&self, id: u64, plugins: &crate::plugins::Plugins) -> Result<Option<serde_json::Value>, DbError> {
        self.read(|db| db.snapshot(|db| {
            let Some(detail) = detail(db, &self.shared.secrets, id)? else { return Ok(None) };
            let mut result = serde_json::json!(detail);
            result["bill"] = cost::bill(db, plugins, id)?.into();
            result["can_reprice"] = (plugins.prices_running() && db.int(
                "SELECT EXISTS (SELECT 1 FROM attempt_cost_input WHERE request_id = ?1)", &[Value::Int(id as i64)],
            )? != 0).into();
            Ok(Some(result))
        }))
    }

    /// 发给过上游的模型名。O(小时汇总的行数)。
    pub fn models(&self) -> Result<Vec<String>, DbError> {
        self.read(|db| db.rows("SELECT DISTINCT model FROM usage_hourly ORDER BY model", &[], |r| r.text(0)))
    }

    /// 来过的客户端程序。O(请求数)。
    pub fn clients(&self) -> Result<Vec<String>, DbError> {
        let sql = "SELECT DISTINCT client FROM request WHERE client <> '' ORDER BY client";
        self.read(|db| db.rows(sql, &[], |r| r.text(0)))
    }

    /// 小时汇总。`own` 是只看网关自己发的（检测和测试），否则只看别人发的。`rename` 之后同名的并成一行。
    /// O(时间段内的汇总行数)；按分钟是 O(log 请求数 + 时间段内的请求数)。
    pub fn usage(
        &self,
        by: UsageBy,
        range: (i64, i64),
        own: bool,
        rename: &dyn Fn(String) -> String,
    ) -> Result<Vec<UsageRow>, DbError> {
        self.read(|db| db.snapshot(|db| usage_rows(db, by, range, own, rename)))
    }

    /// 各类各占多少字节。要扫一遍头和正文、列一遍数据目录，只在打开存储页时调。O(头和正文的行数 + 文件数)。
    pub fn parts(&self) -> Result<Vec<StoragePart>, DbError> {
        let (headers, bodies, used, mut free) = self.read(|db| {
            let headers = db.int(
                "SELECT (SELECT ifnull(sum(ifnull(length(req), 0) + ifnull(length(res), 0) + ifnull(length(stream), 0)), 0)
                 FROM headers) + (SELECT ifnull(sum(length(CAST(name AS BLOB)) + ifnull(length(CAST(value AS BLOB)), 0)), 0)
                 FROM header_pair) + (SELECT ifnull(sum(length(CAST(ws AS BLOB))), 0) FROM header_trace)",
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
        let mut images = 0;
        match fs::read_dir(dir.join(crate::images::DIR)) {
            Ok(all) => {
                for entry in all {
                    images += entry.and_then(|e| e.metadata()).map_err(io_failed)?.len();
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
            ("images", images),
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
                        tx.run("DELETE FROM attempt_timing", &[])?;
                        tx.run("DELETE FROM attempt_result", &[])?;
                        tx.run("DELETE FROM request_search", &[])?;
                        tx.run("DELETE FROM request_connection", &[])?;
                        tx.run("DELETE FROM attempt_search", &[])?;
                        tx.run("DELETE FROM attempt", &[])?;
                        tx.run("DELETE FROM request_timing", &[])?;
                        tx.run("DELETE FROM request_info", &[])?;
                        tx.run("DELETE FROM request", &[])?;
                    }
                    Ok(())
                })?;
                if all {
                    let _ = self.shared.live.send(None);
                }
                // 头字典和空出来的页由清理收走。
                self.clean();
            }
            // 正在写的 elainahub.log 不删。
            "logs" => gone(fs::remove_file(dir.join("elainahub.log.1")))?,
            "prices" => gone(fs::remove_dir_all(dir.join("feeds")))?,
            "images" => gone(fs::remove_dir_all(dir.join(crate::images::DIR)))?,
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
