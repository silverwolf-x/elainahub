//! 写线程：建表、批量写入、出错后的恢复。
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::ErrorKind;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use elaina_plugin::{operation, outcome};

use super::clean::Cleaner;
use super::query::{FAILED, RATED, result_name, said};
use super::{FoldedCost, HOUR_MS, Hour, HourKey, Hours, Item, Job, LostHours, Settings, Shared, failed, fold_hour, lock, next_id, owed, rate, request_hour, succeeded};
use crate::forward::scan::{class_name, same_model};
use crate::now_ms;
use crate::plugins::{PluginError, Plugins};
use crate::said::Said;
use crate::store::cost::{self, Cost};
use crate::types::{Compact, Search};
use crate::store::parse::{Parsed, ParsedTry, compact, parse};
use crate::store::redact::{HeaderList, HeaderRules};
use crate::store::sqlite::{Db, DbError, Stmt, Tx, Value};
use crate::types::{Finding, HealthRow, ReqFacts, RequestView, StorageConfig, Transport, Usage, UsageState};

/// 一个事务至多写这么多条。
const BATCH: usize = 256;
const LINGER: Duration = Duration::from_millis(10);
/// 别的程序占着数据库时，每次等这么久，再隔这么久重试。
const BUSY_WAIT: Duration = Duration::from_millis(250);
const BUSY_RETRY: Duration = Duration::from_millis(100);
const MAX_RETRY: Duration = Duration::from_secs(30);
/// 上次退出时没写完的条数。
const UNSAVED: &str = "telemetry.lost";
const RUNNING: &str = "running";

const MAX_PAIRS: usize = 4096;
/// 一个头名下值的种类超过它，就当作会变的头，值不再进字典。
const MAX_VALUES: usize = 16;
/// 和 `redact::MAX_VALUE` 截断后的长度相当，内容安全策略这类每次都一样的长值也只存一份。
const MAX_PAIR_VALUE: usize = 1100;
const VOLATILE: [&str; 8] =
    ["date", "age", "etag", "expires", "last-modified", "content-length", "cf-ray", "traceparent"];
const VOLATILE_PARTS: [&str; 7] = ["request-id", "session", "thread", "trace", "remaining", "reset", "processing"];

/// 表的版本。改了表就加一。上一版原地搬过来（见 `migrate`），别的版本改名留存，另建新的。
const VERSION: i64 = 8;
const OLD_VERSION: i64 = 7;
/// 库的版本不同。只在程序里用，SQLite 没有这个编号。
const OTHER_VERSION: i32 = -1;

const TIMING: &str = "CREATE TABLE IF NOT EXISTS attempt_timing (
  request_id INTEGER NOT NULL, seq INTEGER NOT NULL, sent_ms INTEGER, first_byte_ms INTEGER,
  first_content_ms INTEGER, first_text_ms INTEGER, last_output_ms INTEGER, upstream_end_ms INTEGER,
  cleanup_ms INTEGER, unknown_event TEXT, PRIMARY KEY (request_id, seq)) WITHOUT ROWID";
/// 算进输出速率的尝试用时和输出，见 `super::rate`。
const DELIVERY: &str = "CREATE TABLE IF NOT EXISTS request_timing (
  request_id INTEGER PRIMARY KEY, total_ms INTEGER NOT NULL, first_text_ms INTEGER)";
const RATE: &str = "CREATE TABLE IF NOT EXISTS usage_rate_hourly (
  hour INTEGER NOT NULL, channel_id INTEGER NOT NULL, account_id INTEGER NOT NULL,
  model TEXT NOT NULL, key TEXT NOT NULL, protocol INTEGER NOT NULL, own INTEGER NOT NULL,
  window_ms INTEGER NOT NULL, generated_tokens INTEGER NOT NULL,
  PRIMARY KEY (hour, channel_id, account_id, model, key, protocol, own)) WITHOUT ROWID";
/// 取消的条数，见 `super::Hour`。主键同 `usage_hourly`，只有取消过的格子才有行。
/// `unknown` 是第一次建表时明细已对不上汇总、分不出取消的条数，见 `fill_cancels`。
const CANCEL: &str = "CREATE TABLE IF NOT EXISTS usage_cancel_hourly (
  hour INTEGER NOT NULL, channel_id INTEGER NOT NULL, account_id INTEGER NOT NULL,
  model TEXT NOT NULL, key TEXT NOT NULL, protocol INTEGER NOT NULL, own INTEGER NOT NULL,
  n_cancel INTEGER NOT NULL, unknown INTEGER NOT NULL,
  PRIMARY KEY (hour, channel_id, account_id, model, key, protocol, own)) WITHOUT ROWID";

/// 一个请求两行：`request` 是筛选、排序和合计要用的，行小，全表扫一遍也快；`request_info` 是显示时才读的。
/// `request_info` 里渠道和账号的名字是当时的。`key` 是访问密钥，`client` 是客户端程序。
/// `sent` 是最后一次发给上游的模型名，和 `model` 一样时是 NULL。`ttft_ms` 只有流式的才有，是内容交给客户端的时间。
/// `duration_ms` 到上游说完为止，额度按它归档；交给客户端用的总时间在 `request_timing`，没有那一行就是一样。
/// `session` 只存客户端自己带来的编号。强度和档位 NULL 是不知道，空串是没有写。
/// `origin` 见 `Origin::name`，`plugin` 只有插件代发的才有。
/// `compact` 见 `CompactKind`，NULL 是没有压缩。`compact_before` 和 `compact_out` 是压缩那一轮的输入和输出。
/// `cost_nano` 是十亿分之一美元，NULL 是没算出来，原因在 `cost_state`，见 `CostState`。
/// `resent_by` 是重发它的那条请求，有值的在列表里并进那一行，见 `crate::resends`。
/// `tries` 是连同并进来的更早几次一共试了几次，写入时累加；NULL 是没有并进来的，看 `request_info.attempts`。
/// `usage_hourly` 的 `own` 是网关自己发的（见 `Origin::is_own`）。`unbilled` 见 `owed.rs`。
const SCHEMA: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value) WITHOUT ROWID;
CREATE TABLE request (
  id INTEGER PRIMARY KEY,
  duration_ms INTEGER NOT NULL, ttft_ms INTEGER,
  key TEXT NOT NULL, client TEXT NOT NULL, protocol INTEGER NOT NULL, operation INTEGER NOT NULL,
  class INTEGER NOT NULL, session INTEGER,
  stream INTEGER NOT NULL, status INTEGER NOT NULL, outcome INTEGER NOT NULL,
  model TEXT NOT NULL, sent TEXT, channel_id INTEGER NOT NULL, account_id INTEGER NOT NULL, effort TEXT,
  in_uncached INTEGER NOT NULL, in_cache_read INTEGER NOT NULL, in_cache_write INTEGER NOT NULL,
  in_cache_write_1h INTEGER NOT NULL, out_tokens INTEGER NOT NULL, out_reasoning INTEGER NOT NULL,
  usage_state INTEGER NOT NULL, origin TEXT NOT NULL, compact INTEGER, compact_before INTEGER,
  cost_nano INTEGER, cost_state INTEGER NOT NULL, resent_by INTEGER, tries INTEGER);
CREATE INDEX request_account ON request (account_id);
CREATE INDEX request_session ON request (session) WHERE session IS NOT NULL;
CREATE TABLE request_info (
  id INTEGER PRIMARY KEY,
  gw_us INTEGER NOT NULL, agent INTEGER NOT NULL, reported TEXT, mismatch INTEGER NOT NULL,
  channel TEXT NOT NULL, account TEXT NOT NULL, attempts INTEGER NOT NULL, body_bytes INTEGER NOT NULL,
  error TEXT, skipped TEXT, effort_sent TEXT, tier TEXT, tier_used TEXT, transport INTEGER, plugin TEXT,
  compact_out INTEGER, sent_protocol INTEGER, upstream_ws INTEGER NOT NULL);
CREATE INDEX request_error ON request_info (error) WHERE error IS NOT NULL;
CREATE TABLE attempt (
  request_id INTEGER NOT NULL, seq INTEGER NOT NULL,
  channel_id INTEGER NOT NULL, account_id INTEGER NOT NULL, model_sent TEXT NOT NULL,
  why TEXT NOT NULL, status INTEGER NOT NULL, rule INTEGER NOT NULL,
  duration_ms INTEGER NOT NULL, ttft_ms INTEGER, body_bytes INTEGER NOT NULL,
  in_uncached INTEGER NOT NULL, in_cache_read INTEGER NOT NULL, in_cache_write INTEGER NOT NULL,
  in_cache_write_1h INTEGER NOT NULL, out_tokens INTEGER NOT NULL, out_reasoning INTEGER NOT NULL,
  usage_state INTEGER NOT NULL, protocol INTEGER NOT NULL, official TEXT,
  transport TEXT NOT NULL, model_hdr TEXT, model_first TEXT, model_last TEXT, effort_sent TEXT, effort_reported TEXT,
  tier_sent TEXT, tier_reported TEXT, top_p_sent REAL, top_p_reported REAL, reasoning_tokens INTEGER, cache_read INTEGER,
  finish TEXT, fallback TEXT, safety TEXT, system_fingerprint TEXT, upstream_request_id TEXT, partial INTEGER NOT NULL,
  upstream_ws INTEGER NOT NULL, ws_conn INTEGER NOT NULL, ws_fallback INTEGER NOT NULL, ws_error TEXT,
  prefix INTEGER,
  PRIMARY KEY (request_id, seq));
CREATE TABLE header_pair (id INTEGER PRIMARY KEY, name TEXT NOT NULL, value TEXT);
CREATE TABLE headers (key INTEGER PRIMARY KEY, req BLOB, res BLOB, stream BLOB);
CREATE TABLE label (kind INTEGER NOT NULL, id INTEGER NOT NULL, name TEXT NOT NULL,
  PRIMARY KEY (kind, id)) WITHOUT ROWID;
CREATE TABLE usage_hourly (
  hour INTEGER NOT NULL, channel_id INTEGER NOT NULL, account_id INTEGER NOT NULL,
  model TEXT NOT NULL, key TEXT NOT NULL, protocol INTEGER NOT NULL, own INTEGER NOT NULL,
  n INTEGER NOT NULL, n_err INTEGER NOT NULL, n_unpriced INTEGER NOT NULL,
  in_uncached INTEGER NOT NULL, in_cache_read INTEGER NOT NULL, in_cache_write INTEGER NOT NULL,
  in_cache_write_1h INTEGER NOT NULL, out_tokens INTEGER NOT NULL, out_reasoning INTEGER NOT NULL,
  ttft_sum_ms INTEGER NOT NULL, ttft_n INTEGER NOT NULL, gen_sum_ms INTEGER NOT NULL, gen_tokens INTEGER NOT NULL,
  cost_nano INTEGER NOT NULL,
  PRIMARY KEY (hour, channel_id, account_id, model, key, protocol, own)) WITHOUT ROWID;
CREATE TABLE health_state (
  scope TEXT NOT NULL, key TEXT NOT NULL, until_ms INTEGER NOT NULL,
  disabled INTEGER NOT NULL, rule INTEGER NOT NULL,
  PRIMARY KEY (scope, key)) WITHOUT ROWID;
CREATE TABLE ft_findings (
  id INTEGER PRIMARY KEY, detector TEXT NOT NULL, version INTEGER NOT NULL, created_ms INTEGER NOT NULL,
  channel_id INTEGER NOT NULL, account_id INTEGER NOT NULL, model TEXT NOT NULL,
  verdict TEXT NOT NULL, detail TEXT NOT NULL,
  sample_request INTEGER, sample_seq INTEGER, dedup_key TEXT NOT NULL,
  UNIQUE (detector, version, dedup_key));
CREATE INDEX ft_findings_sample ON ft_findings (sample_request) WHERE sample_request IS NOT NULL;
CREATE TABLE unbilled (
  id INTEGER PRIMARY KEY, request_id INTEGER NOT NULL, seq INTEGER NOT NULL, detail TEXT NOT NULL);
CREATE INDEX unbilled_request ON unbilled (request_id);
";

/// 请求编号的高位就是开始时间。
pub(super) fn id_at(ms: i64) -> i64 {
    ms.max(0) << 10
}

/// `headers` 的主键。第 0 次是客户端一侧。
pub(super) fn header_key(request: i64, seq: u8) -> i64 {
    request << 8 | i64::from(seq)
}

fn int(v: u64) -> Value<'static> {
    Value::Int(i64::try_from(v).unwrap_or(i64::MAX))
}

fn maybe(v: Option<u32>) -> Value<'static> {
    v.map_or(Value::Null, |v| Value::Int(v.into()))
}

fn optional(text: &Option<String>) -> Value<'_> {
    text.as_deref().map_or(Value::Null, Value::Text)
}

fn nonempty(text: &str) -> Value<'_> {
    if text.is_empty() { Value::Null } else { Value::Text(text) }
}

/// 空串要照样存，它和不知道不是一回事。
fn known(text: &Option<String>) -> Value<'_> {
    text.as_deref().map_or(Value::Null, Value::Text)
}

fn blob(bytes: &[u8]) -> Value<'_> {
    if bytes.is_empty() { Value::Null } else { Value::Blob(bytes) }
}

pub fn tokens(u: &Usage) -> [Value<'static>; 6] {
    [int(u.input), int(u.cache_read), int(u.cache_write), int(u.cache_write_1h), int(u.output), int(u.reasoning)]
}

pub(super) fn state_code(state: UsageState) -> i64 {
    match state {
        UsageState::Complete => 0,
        UsageState::Partial => 1,
        UsageState::Missing => 2,
    }
}

fn open(path: &Path) -> Result<Db, DbError> {
    let db = Db::open(path, false)?;
    db.busy_timeout(BUSY_WAIT)?;
    let version = db.int("PRAGMA user_version", &[])?;
    let empty = version == 0 && db.int("SELECT count(*) FROM sqlite_master", &[])? == 0;
    if version != VERSION && version != OLD_VERSION && !empty {
        return Err(DbError::new(OTHER_VERSION, Said::new("error.db.other_version").with("file", super::FILE)));
    }
    // auto_vacuum 只在建第一张表之前有效。
    db.exec(
        "PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;
         PRAGMA journal_size_limit = 4194304; PRAGMA cache_size = -2048",
    )?;
    if empty {
        db.transaction(|tx| {
            tx.exec(SCHEMA)?;
            tx.exec(&format!("PRAGMA user_version = {VERSION}"))?;
            tx.run("INSERT INTO meta VALUES ('created_ms', ?1)", &[Value::Int(now_ms())])
        })?;
    }
    if version == OLD_VERSION {
        // 搬迁失败时旧库原样留着等下次再试，不能当成坏库改名。
        db.transaction(migrate).map_err(|e| if e.is_corrupt() { DbError::new(1, e.say()) } else { e })?;
    }
    db.exec(TIMING)?;
    db.exec(DELIVERY)?;
    db.exec(RATE)?;
    if db.int("SELECT count(*) FROM sqlite_master WHERE name = 'usage_cancel_hourly'", &[])? == 0 {
        db.transaction(fill_cancels)?;
    }
    // 同一版本的旧库也要有，所以不放进 `SCHEMA`。第一次要扫一遍 `request_info`，之后是空操作。
    db.exec(
        "CREATE INDEX IF NOT EXISTS request_ws ON request_info (upstream_ws) WHERE upstream_ws = 1;
         CREATE INDEX IF NOT EXISTS request_resent ON request (resent_by) WHERE resent_by IS NOT NULL;
         CREATE TABLE IF NOT EXISTS attempt_result (
            request_id INTEGER NOT NULL, seq INTEGER NOT NULL, started_ms INTEGER NOT NULL, error TEXT,
            PRIMARY KEY (request_id, seq)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS request_search (request_id INTEGER PRIMARY KEY, n INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS attempt_search (
            request_id INTEGER NOT NULL, seq INTEGER NOT NULL, n INTEGER NOT NULL, PRIMARY KEY (request_id, seq)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS usage_upstream_hourly (
            hour INTEGER NOT NULL, channel_id INTEGER NOT NULL, account_id INTEGER NOT NULL,
            model TEXT NOT NULL, key TEXT NOT NULL, protocol INTEGER NOT NULL, own INTEGER NOT NULL,
            upstream_sum_ms INTEGER NOT NULL, upstream_n INTEGER NOT NULL,
            PRIMARY KEY (hour, channel_id, account_id, model, key, protocol, own)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS header_trace (key INTEGER PRIMARY KEY, early INTEGER, ws TEXT, send INTEGER);
         CREATE TRIGGER IF NOT EXISTS header_trace_cleanup AFTER DELETE ON headers BEGIN
           DELETE FROM header_trace WHERE key = OLD.key;
         END",
    )?;
    db.transaction(cost::open)?;
    db.exec(super::estimate::SCHEMA)?;
    Ok(db)
}

/// 旧记录按正文插件留的哈希认重发：同一会话、模型、字节数、访问密钥里相邻两条，前一条失败、正文哈希相同、
/// 结束到后一条开始不超过 15 秒。
/// 流式已经交出过内容才断的不算失败；非流式没有列可判断。没装过正文插件的库没有哈希，只加列。O(请求数 × log 请求数)。
fn mark_resends(tx: &Tx<'_>) -> Result<(), DbError> {
    tx.exec(
        "ALTER TABLE request ADD COLUMN resent_by INTEGER;
         ALTER TABLE request ADD COLUMN tries INTEGER",
    )?;
    if tx.int("SELECT count(*) FROM sqlite_master WHERE name = 'ft_bodies_ref'", &[])? == 0 {
        return Ok(());
    }
    // 很早的版本 7 库没有这张表。
    tx.exec(DELIVERY)?;
    tx.exec(
        "WITH sent AS (
           SELECT r.id, (r.outcome <> 0 OR r.status = 0 OR r.status >= 400) AND r.ttft_ms IS NULL AS bad, f.hash,
             (r.id >> 10) + coalesce(d.total_ms, r.duration_ms) AS ended,
             lead(r.id) OVER w AS next, lead(f.hash) OVER w AS next_hash
           FROM request r JOIN request_info i ON i.id = r.id
           LEFT JOIN request_timing d ON d.request_id = r.id
           LEFT JOIN ft_bodies_ref f ON f.time_ms = (r.id >> 10) AND f.request_id = r.id AND f.kind = 0
           WHERE r.session IS NOT NULL AND r.origin = 'client'
           WINDOW w AS (PARTITION BY r.session, r.model, i.body_bytes, r.key ORDER BY r.id)),
         pair AS (SELECT id, next FROM sent
           WHERE bad AND hash = next_hash AND (next >> 10) - ended BETWEEN 0 AND 15000)
         UPDATE request SET resent_by = (SELECT next FROM pair WHERE pair.id = request.id)
         WHERE id IN (SELECT id FROM pair)",
    )?;
    // 每串从最早一条往后累加一次，O(n log n)。
    tx.exec(
        "CREATE INDEX IF NOT EXISTS request_resent ON request (resent_by) WHERE resent_by IS NOT NULL;
         CREATE TEMP TABLE chain (id INTEGER PRIMARY KEY, total INTEGER);
         INSERT INTO chain WITH RECURSIVE c(id, total) AS (
           SELECT r.id, max(i.attempts, 1) FROM request r JOIN request_info i ON i.id = r.id
           WHERE r.resent_by IS NOT NULL AND NOT EXISTS (SELECT 1 FROM request p WHERE p.resent_by = r.id)
           UNION ALL SELECT n.id, c.total + max(i.attempts, 1) FROM c JOIN request o ON o.id = c.id
             JOIN request n ON n.id = o.resent_by JOIN request_info i ON i.id = n.id)
         SELECT id, total FROM c;
         UPDATE request SET tries = (SELECT total FROM chain WHERE chain.id = request.id)
           WHERE id IN (SELECT resent_by FROM request WHERE resent_by IS NOT NULL);
         DROP TABLE chain",
    )
}

/// 版本 7 原地搬到 8：`attempt_timing` 去掉三列，按现有明细补出输出速率的小时汇总，`request` 加 `resent_by`、`tries`。
/// 不用 `DROP COLUMN`，系统的 SQLite 可能太旧。分组的键和 `hour_of` 一样。O(请求数)，只跑一次。
fn migrate(tx: &Tx<'_>) -> Result<(), DbError> {
    // 拿到写锁后再看一次，别的进程可能刚搬完。
    if tx.int("PRAGMA user_version", &[])? != OLD_VERSION {
        return Ok(());
    }
    // 很早的版本 7 库没有这张表。
    tx.exec(TIMING)?;
    tx.exec("ALTER TABLE attempt_timing RENAME TO attempt_timing_old")?;
    tx.exec(TIMING)?;
    tx.exec(
        "INSERT INTO attempt_timing SELECT request_id, seq, sent_ms, first_byte_ms, first_content_ms, first_text_ms,
            last_output_ms, upstream_end_ms, cleanup_ms, unknown_event FROM attempt_timing_old;
         DROP TABLE attempt_timing_old",
    )?;
    tx.exec(RATE)?;
    tx.exec(&format!(
        "INSERT INTO usage_rate_hourly SELECT (r.id >> 10) / {HOUR_MS}, r.channel_id, r.account_id,
            coalesce(nullif(g.gen_model, ''), r.model), r.key, r.protocol, r.origin IN ('probe', 'hidden', 'test'),
            sum(g.gen_ms), sum(g.gen_tokens)
         FROM request r {RATED} WHERE g.gen_ms IS NOT NULL GROUP BY 1, 2, 3, 4, 5, 6, 7"
    ))?;
    tx.exec("DROP TABLE IF EXISTS usage_timing_hourly")?;
    mark_resends(tx)?;
    tx.exec(&format!("PRAGMA user_version = {VERSION}"))
}

/// 第一次建 `usage_cancel_hourly` 时按明细补。一格的明细条数和汇总的 `n` 相同，就按现在的口径重算失败数和取消数，
/// 改正 `n_err`：以前取消全部或部分算失败，也没记取消数。条数不同的（明细过了保留期、删了或丢了）
/// 原样留着，整格记进 `unknown`，成功率显示为估计。格子的键和 `hour_of` 一样。O(请求数 + 汇总行数)，只跑一次。
fn fill_cancels(tx: &Tx<'_>) -> Result<(), DbError> {
    // 拿到写锁后再看一次，别的进程可能刚补完。
    if tx.int("SELECT count(*) FROM sqlite_master WHERE name = 'usage_cancel_hourly'", &[])? > 0 {
        return Ok(());
    }
    tx.exec(CANCEL)?;
    let same = |h: &str| {
        format!("c.hour = {h}.hour AND c.channel_id = {h}.channel_id AND c.account_id = {h}.account_id AND c.model = {h}.model
            AND c.key = {h}.key AND c.protocol = {h}.protocol AND c.own = {h}.own")
    };
    let (cell, row) = (same("h"), same("usage_hourly"));
    tx.exec(&format!(
        "CREATE TEMP TABLE cell AS SELECT (r.id >> 10) / {HOUR_MS} AS hour, r.channel_id, r.account_id,
            coalesce(r.sent, r.model) AS model, r.key, r.protocol, r.origin IN ('probe', 'hidden', 'test') AS own,
            count(*) AS n, sum({FAILED}) AS n_err, sum(r.outcome = 3) AS n_cancel
         FROM request r GROUP BY 1, 2, 3, 4, 5, 6, 7;
         CREATE UNIQUE INDEX temp.cell_key ON cell (hour, channel_id, account_id, model, key, protocol, own);
         INSERT INTO usage_cancel_hourly SELECT h.hour, h.channel_id, h.account_id, h.model, h.key, h.protocol, h.own,
            CASE WHEN c.n = h.n THEN c.n_cancel ELSE 0 END, CASE WHEN c.n = h.n THEN 0 ELSE h.n END
         FROM usage_hourly h LEFT JOIN cell c ON {cell} WHERE c.n IS NOT h.n OR c.n_cancel > 0;
         UPDATE usage_hourly SET n_err = (SELECT c.n_err FROM cell c WHERE {row})
         WHERE n = (SELECT c.n FROM cell c WHERE {row});
         DROP TABLE temp.cell"
    ))
}

/// 头字典和名字，和表里的内容一致。事务失败后整个丢掉重读。
struct Cache {
    names: HashMap<String, Names>,
    pairs: usize,
    next: i64,
    labels: HashMap<(i64, u32), String>,
    /// 清理字典期间记下用到的项。缓存一丢它也没了，清理看到没了就从头扫。
    used: Option<HashSet<i64>>,
}

#[derive(Default)]
struct Names {
    /// 只有名字、值写在行里的那一项。
    id: Option<i64>,
    values: HashMap<String, i64>,
}

fn volatile(name: &str) -> bool {
    VOLATILE.contains(&name) || VOLATILE_PARTS.iter().any(|part| name.contains(part))
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    put_varint(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

impl Cache {
    fn load(db: &Db) -> Result<Cache, DbError> {
        let mut cache = Cache { names: HashMap::new(), pairs: 0, next: 1, labels: HashMap::new(), used: None };
        let mut stmt = db.prepare("SELECT id, name, value FROM header_pair")?;
        while stmt.step()? {
            let id = stmt.int(0);
            let names = cache.names.entry(stmt.text(1)).or_default();
            if stmt.is_null(2) {
                names.id = Some(id);
            } else {
                names.values.insert(stmt.text(2), id);
            }
            cache.pairs += 1;
            cache.next = cache.next.max(id + 1);
        }
        for (key, name) in db.rows("SELECT kind, id, name FROM label", &[], |r| {
            ((r.int(0), u32::try_from(r.int(1)).unwrap_or(0)), r.text(2))
        })? {
            cache.labels.insert(key, name);
        }
        Ok(cache)
    }

    /// 返回字典编号，0 表示名字也写在行里；第二项表示值写在行里。
    fn pair(&mut self, name: &str, value: &str, add: &mut Stmt<'_>) -> Result<(i64, bool), DbError> {
        let room = self.pairs < MAX_PAIRS;
        if !room && !self.names.contains_key(name) {
            return Ok((0, true));
        }
        if !self.names.contains_key(name) {
            self.names.insert(name.to_owned(), Names::default());
        }
        let Some(names) = self.names.get_mut(name) else { return Ok((0, true)) };
        let whole = value.len() <= MAX_PAIR_VALUE && !volatile(name);
        if whole && let Some(id) = names.values.get(value) {
            return Ok((*id, false));
        }
        let whole = whole && room && names.values.len() < MAX_VALUES;
        if !whole && let Some(id) = names.id {
            return Ok((id, true));
        }
        if !room {
            return Ok((0, true));
        }
        let id = self.next;
        add.run(&[Value::Int(id), Value::Text(name), if whole { Value::Text(value) } else { Value::Null }])?;
        self.next += 1;
        self.pairs += 1;
        if whole {
            names.values.insert(value.to_owned(), id);
        } else {
            names.id = Some(id);
        }
        Ok((id, !whole))
    }

    /// 每个头是变长整数 `编号 << 1 | 值在行里`，后面按需跟名字和值。O(头数)。
    fn encode(&mut self, list: &HeaderList, add: &mut Stmt<'_>) -> Result<Vec<u8>, DbError> {
        let mut out = Vec::with_capacity(list.len() * 2);
        for (name, value) in list {
            let (id, inline) = self.pair(name, value, add)?;
            if let Some(used) = &mut self.used {
                used.insert(id);
            }
            put_varint(&mut out, (id as u64) << 1 | u64::from(inline));
            if id == 0 {
                put_text(&mut out, name);
            }
            if inline {
                put_text(&mut out, value);
            }
        }
        Ok(out)
    }

    fn label(&mut self, tx: &Tx<'_>, kind: i64, id: u32, name: &str) -> Result<(), DbError> {
        // 没有编号的各有各的名字，不能共用一个。
        if id == 0 || self.labels.get(&(kind, id)).is_some_and(|old| old == name) {
            return Ok(());
        }
        tx.run(
            "INSERT OR REPLACE INTO label VALUES (?1, ?2, ?3)",
            &[Value::Int(kind), Value::Int(id.into()), Value::Text(name)],
        )?;
        self.labels.insert((kind, id), name.to_owned());
        Ok(())
    }
}

/// 上游报告的模型，和它是否与发出的不同。几处报告不一致时给出不同的那个。
fn reported(t: &ParsedTry) -> (&str, bool) {
    let f = &t.facts;
    let all = [&f.model_last, &f.model_first, &f.model_hdr].map(|m| m.as_deref().unwrap_or_default());
    let mut given = all.into_iter().filter(|m| !m.is_empty());
    let odd = given.clone().find(|m| !f.model_sent.is_empty() && !same_model(&f.model_sent, m));
    (odd.or_else(|| given.next()).unwrap_or_default(), odd.is_some())
}

/// 列表里的一行，不带头。
fn summary(p: &Parsed, cost: Cost) -> RequestView {
    let last = p.tries.last();
    let (reported_model, model_mismatch) = last.map(reported).unwrap_or_default();
    let told = |v: Option<&str>| v.map(str::to_owned).or_else(|| p.complete.then(String::new));
    RequestView {
        upstream_ws: last.is_some_and(|t| t.facts.upstream_ws),
        id: p.id,
        time_ms: p.time_ms,
        protocol: p.protocol,
        task_query: p.operation == operation::TASK_QUERY,
        search_api: p.operation == operation::ALPHA_SEARCH,
        channel: last.map(|t| t.channel.as_ref().to_owned()).unwrap_or_default(),
        model: p.model.clone(),
        reported_model: reported_model.to_owned(),
        model_mismatch,
        status: p.status,
        attempts: p.tries.len() as u32,
        stream: p.stream,
        aborted: matches!(p.outcome, outcome::CANCELED | outcome::INCOMPLETE),
        gw_us: p.gw_us,
        ttft_ms: p.ttft_ms,
        generation: rate(p),
        duration_ms: p.total_ms,
        usage: p.usage,
        error: said(p.error.clone()),
        origin: p.origin.name().into(),
        plugin: p.origin.plugin().to_owned(),
        key: p.client.as_ref().to_owned(),
        client: p.app.clone(),
        class: class_name(p.class),
        compact: p.compact.map(|c| Compact { failed: !succeeded(p.status, p.outcome), ..c }),
        search: Search::of(p.operation, last.map_or(0, |t| t.searches), succeeded(p.status, p.outcome)),
        result: result_name(p.outcome),
        channel_id: p.channel_id,
        account_id: p.account_id,
        account: last.map(|t| t.account.as_ref().to_owned()).unwrap_or_default(),
        upstream_model: last.map(|t| t.facts.model_sent.clone()).unwrap_or_default(),
        upstream_protocol: last.map(|t| t.protocol),
        transport: last.filter(|t| t.status != 0).map(|t| t.facts.transport),
        effort: told(p.facts.effort.as_deref()),
        effort_sent: last.and_then(|t| told(t.facts.effort_sent.as_deref())),
        tier: told(p.facts.tier.as_deref()),
        tier_used: last.and_then(|t| t.facts.tier_reported.clone()),
        session: p.facts.session_known.then(|| format!("{:016x}", p.facts.session)),
        cost_usd: cost.usd(),
        cost_state: cost.state,
        cost_pending: cost.pending,
        cost_peak: None,
        cost_over: None,
    }
}

fn hour_of(p: &Parsed) -> (HourKey, Hour) {
    let last = p.tries.last();
    let good = succeeded(p.status, p.outcome);
    let ttft = p.ttft_ms.filter(|_| good);
    let upstream = last.filter(|_| good).and_then(|t| t.timing.first_content_ms?.checked_sub(t.timing.sent_ms?));
    let generation = rate(p);
    let key = HourKey {
        hour: request_hour(p.id as i64),
        channel: p.channel_id,
        account: p.account_id,
        model: last.map(|t| &t.facts.model_sent).filter(|name| !name.is_empty()).unwrap_or(&p.model).clone(),
        client: p.client.clone(),
        origin: p.origin.clone(),
        protocol: p.protocol,
    };
    let hour = Hour {
        n: 1,
        errors: u64::from(failed(p.status, p.outcome)),
        canceled: u64::from(p.outcome == outcome::CANCELED),
        usage: p.usage,
        ttft_sum: ttft.unwrap_or(0).into(),
        ttft_n: u64::from(ttft.is_some()),
        upstream_sum: upstream.unwrap_or(0).into(),
        upstream_n: u64::from(upstream.is_some()),
        gen_ms: generation.gen_ms.into(),
        gen_tokens: generation.gen_tokens,
        ..Hour::default()
    };
    (key, hour)
}

/// 丢了明细的那些请求，合成一条只有用量的记录给插件，花费才不会漏算。
pub(super) fn lost_record(key: &HourKey, hour: &Hour, id: u64, plugins: &Arc<Plugins>) -> Parsed {
    Parsed {
        id,
        origin: key.origin.clone(),
        time_ms: key.hour * HOUR_MS,
        client: key.client.clone(),
        protocol: key.protocol,
        operation: operation::GENERATE,
        agent: 0,
        class: 0,
        path: String::new(),
        model: key.model.clone(),
        facts: ReqFacts::default(),
        stream: false,
        body_bytes: 0,
        outcome: outcome::OK,
        status: 0,
        gw_us: 0,
        duration_ms: 0,
        total_ms: 0,
        ttft_ms: None,
        first_text_ms: None,
        body_rules: Vec::new(),
        req_headers: HeaderList::new(),
        res_headers: HeaderList::new(),
        early_headers: false,
        complete: false,
        app: String::new(),
        tries: Vec::new(),
        skipped: Vec::new(),
        error: String::new(),
        plugins: plugins.clone(),
        detail_lost: u32::try_from(hour.n).unwrap_or(u32::MAX),
        channel_id: key.channel,
        account_id: key.account,
        usage: hour.usage,
        usage_state: if hour.usage == Usage::default() { UsageState::Missing } else { UsageState::Partial },
        compact: None,
        request_body: String::new(),
        error_body: String::new(),
        unread: 0,
        resends: None,
    }
}

struct Inserts<'a> {
    request: Stmt<'a>,
    resent: Stmt<'a>,
    chained: Stmt<'a>,
    info: Stmt<'a>,
    attempt: Stmt<'a>,
    timing: Stmt<'a>,
    result: Stmt<'a>,
    search: Stmt<'a>,
    delivery: Stmt<'a>,
    headers: Stmt<'a>,
    trace: Stmt<'a>,
    pair: Stmt<'a>,
}

impl<'a> Inserts<'a> {
    fn new(tx: &'a Tx<'_>) -> Result<Inserts<'a>, DbError> {
        Ok(Inserts {
            request: tx.cached(
                "INSERT INTO request VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,
                 ?21,?22,?23,?24,?25,?26,?27,?28,?29,NULL,NULL)",
            )?,
            resent: tx.cached("UPDATE request SET resent_by = ?1 WHERE id = ?2 AND resent_by IS NULL")?,
            chained: tx.cached(
                "UPDATE request SET tries = ?3 + (SELECT coalesce(o.tries, max(i.attempts, 1))
                 FROM request o JOIN request_info i ON i.id = o.id WHERE o.id = ?2) WHERE id = ?1",
            )?,
            info: tx.cached(
                "INSERT INTO request_info VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
            )?,
            attempt: tx.cached(
                "INSERT INTO attempt VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,
                 ?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35,?36,?37,?38,?39,?40,?41,?42,?43)",
            )?,
            timing: tx.cached("INSERT INTO attempt_timing VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)")?,
            result: tx.cached("INSERT INTO attempt_result VALUES (?1,?2,?3,?4)")?,
            search: tx.cached("INSERT INTO request_search VALUES (?1,?2)")?,
            delivery: tx.cached("INSERT INTO request_timing VALUES (?1,?2,?3)")?,
            headers: tx.cached("INSERT INTO headers VALUES (?1,?2,?3,?4)")?,
            trace: tx.cached("INSERT INTO header_trace (key, early, ws, send) VALUES (?1,?2,?3,?4)")?,
            pair: tx.cached("INSERT INTO header_pair VALUES (?1,?2,?3)")?,
        })
    }

    fn add(&mut self, tx: &Tx<'_>, p: &Parsed, cost: Cost, cache: &mut Cache, keep_headers: bool) -> Result<(), DbError> {
        let id = p.id as i64;
        let view = summary(p, cost);
        let skipped = if p.skipped.is_empty() { String::new() } else { serde_json::json!(p.skipped).to_string() };
        let [a, b, c, d, e, f] = tokens(&p.usage);
        self.request.run(&[
            Value::Int(id),
            Value::Int(p.duration_ms.into()),
            maybe(view.ttft_ms),
            Value::Text(&p.client),
            Value::Text(&p.app),
            Value::Int(p.protocol as i64),
            Value::Int(p.operation.into()),
            Value::Int(p.class.into()),
            // 位模式不变，读的时候再转回无符号。
            if p.facts.session_known { Value::Int(p.facts.session as i64) } else { Value::Null },
            Value::Int(p.stream.into()),
            Value::Int(p.status.into()),
            Value::Int(p.outcome.into()),
            Value::Text(&p.model),
            if view.upstream_model == p.model { Value::Null } else { nonempty(&view.upstream_model) },
            Value::Int(p.channel_id.into()),
            Value::Int(p.account_id.into()),
            known(&view.effort),
            a,
            b,
            c,
            d,
            e,
            f,
            Value::Int(state_code(p.usage_state)),
            Value::Text(p.origin.name()),
            p.compact.map_or(Value::Null, |c| Value::Int(c.kind as i64)),
            p.compact.map_or(Value::Null, |c| int(c.before)),
            cost.nano.map_or(Value::Null, Value::Int),
            Value::Int(cost.state as i64),
        ])?;
        if let Some(old) = p.resends {
            self.resent.run(&[Value::Int(id), int(old)])?;
            if tx.changes() == 1 {
                self.chained.run(&[Value::Int(id), int(old), Value::Int(view.attempts.max(1).into())])?;
            } else {
                log::warn!("请求 {old} 没能并入重发它的 {id}：原记录不在库里，或已经并过");
            }
        }
        self.info.run(&[
            Value::Int(id),
            Value::Int(p.gw_us.into()),
            Value::Int(p.agent.into()),
            nonempty(&view.reported_model),
            Value::Int(view.model_mismatch.into()),
            Value::Text(&view.channel),
            Value::Text(&view.account),
            Value::Int(view.attempts.into()),
            int(p.body_bytes),
            nonempty(&p.error),
            nonempty(&skipped),
            known(&view.effort_sent),
            known(&view.tier),
            known(&view.tier_used),
            view.transport.map_or(Value::Null, |t| Value::Int(t as i64)),
            nonempty(&view.plugin),
            p.compact.map_or(Value::Null, |c| int(c.out)),
            view.upstream_protocol.map_or(Value::Null, |p| Value::Int(p as i64)),
            Value::Int(view.upstream_ws.into()),
        ])?;
        if let Some(n) = p.tries.last().map(|t| t.searches).filter(|&n| n > 0) {
            self.search.run(&[Value::Int(id), Value::Int(n.into())])?;
        }
        if p.first_text_ms.is_some() || p.total_ms != p.duration_ms {
            self.delivery.run(&[Value::Int(id), Value::Int(p.total_ms.into()), maybe(p.first_text_ms)])?;
        }
        for t in &p.tries {
            cache.label(tx, 0, t.channel_id, &t.channel)?;
            cache.label(tx, 1, t.account_id, &t.account)?;
            let [a, b, c, d, e, f] = tokens(&t.usage);
            let why = serde_json::json!(Said::new(t.why)).to_string();
            self.attempt.run(&[
                Value::Int(id),
                Value::Int(t.seq.into()),
                Value::Int(t.channel_id.into()),
                Value::Int(t.account_id.into()),
                Value::Text(&t.facts.model_sent),
                Value::Text(&why),
                Value::Int(t.status.into()),
                Value::Int(t.rule.into()),
                Value::Int(t.duration_ms.into()),
                maybe(t.facts.ttft_ms),
                int(t.facts.body_bytes),
                a,
                b,
                c,
                d,
                e,
                f,
                Value::Int(state_code(t.usage_state)),
                Value::Int(t.protocol as i64),
                t.official.as_deref().map_or(Value::Null, Value::Text),
                Value::Text(if t.facts.transport == Transport::Sse { "sse" } else { "http" }),
                optional(&t.facts.model_hdr),
                optional(&t.facts.model_first),
                optional(&t.facts.model_last),
                optional(&t.facts.effort_sent),
                optional(&t.facts.effort_reported),
                optional(&t.facts.tier_sent),
                optional(&t.facts.tier_reported),
                t.facts.top_p_sent.map_or(Value::Null, Value::Real),
                t.facts.top_p_reported.map_or(Value::Null, Value::Real),
                maybe(t.facts.reasoning_tokens),
                t.facts.cache_read.map_or(Value::Null, int),
                optional(&t.facts.finish),
                optional(&t.facts.fallback),
                optional(&t.facts.safety),
                optional(&t.facts.system_fingerprint),
                optional(&t.facts.upstream_request_id),
                Value::Int(t.facts.partial.into()),
                Value::Int(t.facts.upstream_ws.into()),
                int(t.facts.ws_conn),
                Value::Int(t.facts.ws_fallback.into()),
                optional(&t.facts.ws_error),
                // 位模式不变。0 是不知道。
                if p.facts.prefix == 0 { Value::Null } else { Value::Int(p.facts.prefix as i64) },
            ])?;
            let timing = &t.timing;
            self.timing.run(&[
                Value::Int(id), Value::Int(t.seq.into()), maybe(timing.sent_ms), maybe(timing.first_byte_ms),
                maybe(timing.first_content_ms), maybe(timing.first_text_ms), maybe(timing.last_output_ms),
                maybe(timing.upstream_end_ms), maybe(timing.cleanup_ms),
                timing.unknown_event.as_deref().map_or(Value::Null, Value::Text),
            ])?;
            if let Some(started) = t.started_ms {
                self.result.run(&[Value::Int(id), Value::Int(t.seq.into()), Value::Int(started), optional(&t.error)])?;
            }
        }
        if !keep_headers {
            return Ok(());
        }
        let none = HeaderList::new();
        let client = [(0, &p.req_headers, &p.res_headers, &none, None)];
        for (seq, req, res, stream, trace) in client.into_iter().chain(
            p.tries.iter().map(|t| (t.seq, &t.req_headers, &t.res_headers, &t.stream_headers, t.header_trace.as_ref())),
        )
        {
            // headers 键只留 8 位序号，后续尝试仅省略头，明细和费用照存。
            let Ok(seq) = u8::try_from(seq) else { continue };
            if req.is_empty() && res.is_empty() && stream.is_empty() && trace.is_none() {
                continue;
            }
            let req = cache.encode(req, &mut self.pair)?;
            let res = cache.encode(res, &mut self.pair)?;
            let stream = cache.encode(stream, &mut self.pair)?;
            let key = Value::Int(header_key(id, seq));
            self.headers.run(&[key, blob(&req), blob(&res), blob(&stream)])?;
            if let Some(trace) = trace {
                let maps = if trace.ws_request.is_empty() && trace.ws_response.is_empty() {
                    None
                } else {
                    Some(serde_json::to_string(&(&trace.ws_request, &trace.ws_response)).map_err(|_| {
                        DbError::new(1, Said::new("error.db.header_trace"))
                    })?)
                };
                self.trace.run(&[key, Value::Null, optional(&maps), Value::Int(trace.send as i64)])?;
            } else if seq == 0 {
                self.trace.run(&[key, Value::Int(p.early_headers.into()), Value::Null, Value::Null])?;
            }
        }
        Ok(())
    }
}

fn add_hours(tx: &Tx<'_>, hours: &Hours) -> Result<(), DbError> {
    if hours.is_empty() {
        return Ok(());
    }
    let mut upsert = tx.cached(
        "INSERT INTO usage_hourly VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,0,0,?19)
         ON CONFLICT DO UPDATE SET n = n + ?8, n_err = n_err + ?9, n_unpriced = n_unpriced + ?10,
         in_uncached = in_uncached + ?11, in_cache_read = in_cache_read + ?12, in_cache_write = in_cache_write + ?13,
         in_cache_write_1h = in_cache_write_1h + ?14, out_tokens = out_tokens + ?15,
         out_reasoning = out_reasoning + ?16, ttft_sum_ms = ttft_sum_ms + ?17, ttft_n = ttft_n + ?18,
         cost_nano = cost_nano + ?19",
    )?;
    let mut timing = tx.cached(
        "INSERT INTO usage_rate_hourly VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT DO UPDATE SET window_ms = window_ms + ?8, generated_tokens = generated_tokens + ?9",
    )?;
    let mut upstream = tx.cached(
        "INSERT INTO usage_upstream_hourly VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT DO UPDATE SET upstream_sum_ms = upstream_sum_ms + ?8, upstream_n = upstream_n + ?9",
    )?;
    let mut cancel = tx.cached(
        "INSERT INTO usage_cancel_hourly VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0) ON CONFLICT DO UPDATE SET n_cancel = n_cancel + ?8",
    )?;
    for (key, h) in hours {
        let [a, b, c, d, e, f] = tokens(&h.usage);
        upsert.run(&[
            Value::Int(key.hour),
            Value::Int(key.channel.into()),
            Value::Int(key.account.into()),
            Value::Text(&key.model),
            Value::Text(&key.client),
            Value::Int(key.protocol as i64),
            Value::Int(key.origin.is_own().into()),
            int(h.n),
            int(h.errors),
            int(h.without_cost),
            a,
            b,
            c,
            d,
            e,
            f,
            int(h.ttft_sum),
            int(h.ttft_n),
            Value::Int(h.cost),
        ])?;
        if h.gen_ms != 0 {
            timing.run(&[
                Value::Int(key.hour), Value::Int(key.channel.into()), Value::Int(key.account.into()),
                Value::Text(&key.model), Value::Text(&key.client), Value::Int(key.protocol as i64),
                Value::Int(key.origin.is_own().into()), int(h.gen_ms), int(h.gen_tokens),
            ])?;
        }
        if h.canceled != 0 {
            cancel.run(&[
                Value::Int(key.hour), Value::Int(key.channel.into()), Value::Int(key.account.into()),
                Value::Text(&key.model), Value::Text(&key.client), Value::Int(key.protocol as i64),
                Value::Int(key.origin.is_own().into()), int(h.canceled),
            ])?;
        }
        if h.upstream_n != 0 {
            upstream.run(&[
                Value::Int(key.hour), Value::Int(key.channel.into()), Value::Int(key.account.into()),
                Value::Text(&key.model), Value::Text(&key.client), Value::Int(key.protocol as i64),
                Value::Int(key.origin.is_own().into()), int(h.upstream_sum), int(h.upstream_n),
            ])?;
        }
    }
    Ok(())
}

fn put_health(tx: &Tx<'_>, row: &HealthRow) -> Result<(), DbError> {
    let (scope, key) = (Value::Text(&row.scope), Value::Text(&row.key));
    if row.until_ms <= now_ms() && !row.disabled {
        return tx.run("DELETE FROM health_state WHERE scope = ?1 AND key = ?2", &[scope, key]);
    }
    let rest = [Value::Int(row.until_ms), Value::Int(row.disabled.into()), Value::Int(row.rule.into())];
    tx.run("INSERT OR REPLACE INTO health_state VALUES (?1,?2,?3,?4,?5)", &[scope, key, rest[0], rest[1], rest[2]])
}

pub fn put_finding(tx: &Tx<'_>, f: &Finding) -> Result<(), DbError> {
    let bad = |e: serde_json::Error| DbError::new(1, Said::new("error.db.finding").with("detail", e.to_string()));
    let mut detail = serde_json::to_value(&f.verdict).map_err(bad)?;
    let verdict = detail.as_object_mut().and_then(|o| o.remove("verdict"));
    let verdict = verdict.as_ref().and_then(|v| v.as_str()).unwrap_or_default();
    let (request, seq) = f.sample.map_or((Value::Null, Value::Null), |(id, seq)| (int(id), Value::Int(seq.into())));
    tx.run(
        "INSERT INTO ft_findings (detector, version, created_ms, channel_id, account_id, model, verdict, detail,
         sample_request, sample_seq, dedup_key) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT (detector, version, dedup_key) DO UPDATE SET created_ms = ?3, channel_id = ?4, account_id = ?5,
         model = ?6, verdict = ?7, detail = ?8, sample_request = ?9, sample_seq = ?10",
        &[
            Value::Text(&f.detector),
            Value::Int(f.version.into()),
            Value::Int(f.created_ms),
            Value::Int(f.channel_id.into()),
            Value::Int(f.account_id.into()),
            Value::Text(&f.model),
            Value::Text(verdict),
            Value::Text(&detail.to_string()),
            request,
            seq,
            Value::Text(&f.dedup_key),
        ],
    )
}

/// 丢了明细的用量、要存的冷却，跟着下一个事务写。
#[derive(Default)]
struct Extra {
    lost: LostHours,
    health: HashMap<(String, String), HealthRow>,
}

impl Extra {
    fn is_empty(&self) -> bool {
        self.lost.is_empty() && self.health.is_empty()
    }
}

/// 字节数折成 token，向上取整。英文约 4 字节一个，中文 3 字节约 0.75 个。只是近似，不分模型，
/// 和 new-api 缺用量时在本地估算是同一个思路（cd1e97eb，service/usage_helpr.go）。
fn approx_tokens(bytes: u64) -> u64 {
    bytes.div_ceil(4)
}

/// 同一个会话、同一个上游模型，上一条用量完整的请求有多少输入。走 `request_session`。
const PREVIOUS: &str = "SELECT in_uncached + in_cache_read + in_cache_write FROM request
    WHERE session = ?1 AND id < ?2 AND coalesce(sent, model) = ?3 AND usage_state = 0 ORDER BY id DESC LIMIT 1";

/// 可能计费、收到了内容、用量却不全的尝试，按内容补齐，记为不全。上游报过的不改小，报过输入就不估输入。
/// 估过的 `received` 归零，事务失败重写时不会再估一遍。
fn estimate(tx: &Tx<'_>, p: &mut Parsed) -> Result<(), DbError> {
    // 搜索按次计费，不看用量。
    if !operation::token_priced(p.operation) {
        return Ok(());
    }
    let due: Vec<usize> = p.billable_tries()
        .filter(|(_, t)| t.received > 0 && t.usage_state != UsageState::Complete)
        .map(|(at, _)| at)
        .collect();
    for at in due {
        let t = &mut p.tries[at];
        let mut usage = t.usage;
        usage.output = usage.output.max(approx_tokens(t.received));
        if usage.context() == 0 {
            let input = approx_tokens(p.facts.text_bytes);
            let previous = if p.facts.session_known && input > 0 {
                let of = [Value::Int(p.facts.session as i64), Value::Int(p.id as i64), Value::Text(&t.facts.model_sent)];
                tx.rows(PREVIOUS, &of, |r| r.int(0))?.pop()
            } else {
                None
            };
            usage.cache_read = previous.map_or(0, |n| u64::try_from(n).unwrap_or(0)).min(input);
            usage.input = input - usage.cache_read;
            t.context = input;
        }
        (t.usage, t.usage_state, t.received) = (usage, UsageState::Partial, 0);
        if at + 1 == p.tries.len() {
            (p.usage, p.usage_state) = (usage, UsageState::Partial);
            p.compact = compact(p.facts.compact, p.tries.last());
        }
    }
    Ok(())
}

/// 一个事务：插件的行、记录、小时汇总、冷却。时间 O(记录数 × 尝试数 × 头数)。
fn save(
    tx: &Tx<'_>,
    records: &mut [Box<Parsed>],
    extra: &Extra,
    slot: &mut Option<Cache>,
    keep_headers: bool,
) -> Result<Vec<PluginError>, DbError> {
    let cache = match slot {
        Some(cache) => cache,
        None => slot.insert(Cache::load(tx)?),
    };
    let mut errors = Vec::new();
    let mut hours = Hours::new();
    let made = cost::made(tx)?;
    // 磁盘满时 SQLite 会自己回滚，再写就成了一条一个事务。
    let alive = || {
        if tx.in_transaction() {
            Ok(())
        } else {
            Err(DbError::new(13, Said::new("error.db.rolled_back")))
        }
    };
    if !records.is_empty() {
        let mut inserts = Inserts::new(tx)?;
        let mut input = tx.cached("INSERT INTO attempt_cost_input VALUES (?1,?2,?3,?4)")?;
        // 每次尝试搜了几次，重算费用用；`request_search` 只记最后一次的，给列表看。
        let mut searched = tx.cached("INSERT INTO attempt_search VALUES (?1,?2,?3)")?;
        for p in records {
            estimate(tx, p)?;
            let (key, mut hour) = hour_of(p);
            // 插件先记，请求那一行就能带上钱。
            let done = p.plugins.record(p, tx);
            errors.extend(done.errors);
            alive()?;
            if done.unbilled {
                owed::put(tx, p, &key)?;
            }
            let mut billed = false;
            for (_, attempt) in p.billable_tries() {
                billed = true;
                input.run(&[Value::Int(p.id as i64), Value::Int(attempt.seq.into()), int(attempt.context), Value::Int(p.time_ms)])?;
                if attempt.searches > 0 {
                    searched.run(&[Value::Int(p.id as i64), Value::Int(attempt.seq.into()), Value::Int(attempt.searches.into())])?;
                }
            }
            let cost = cost::settled(tx, p.id as i64, billed, made && p.plugins.prices_wanted(), p.multiple_for_cost())?;
            inserts.add(tx, p, cost, cache, keep_headers)?;
            cost::classify(tx, p.id as i64, cost)?;
            cost::count_hour(tx, &cost::Cell::from(&key), key.hour, cost.state, 1, 1)?;
            hour.bill(cost);
            hours.entry(key).or_default().add(&hour);
        }
    }
    for (plugins, folded) in extra.lost.values() {
        for ((key, folded_cost), hour) in folded {
            let billed = *folded_cost != FoldedCost::Free;
            let mut lost = lost_record(key, hour, next_id(), plugins);
            if matches!(folded_cost, FoldedCost::Search | FoldedCost::SearchUnknown) {
                lost.operation = operation::ALPHA_SEARCH;
                if *folded_cost == FoldedCost::SearchUnknown {
                    lost.outcome = outcome::CANCELED;
                }
            }
            let done = plugins.record_folded(&lost, tx, billed);
            errors.extend(done.errors);
            alive()?;
            if done.unbilled {
                owed::put(tx, &lost, key)?;
            }
            let mut hour = *hour;
            let cost = cost::settled(tx, lost.id as i64, billed, made && plugins.prices_wanted(), false)?;
            let cost = if *folded_cost == FoldedCost::Estimate && cost.nano.is_some() {
                Cost { state: cost::CostState::Partial, ..cost }
            } else {
                cost
            };
            hour.bill(cost);
            cost::count_hour(
                tx, &cost::Cell::from(key), key.hour, cost.state, i64::try_from(hour.n).unwrap_or(i64::MAX), 0,
            )?;
            hours.entry(key.clone()).or_default().add(&hour);
        }
    }
    add_hours(tx, &hours)?;
    extra.health.values().try_for_each(|row| put_health(tx, row))?;
    Ok(errors)
}

/// 读连接空闲这么久就关掉。
const READER_IDLE: Duration = Duration::from_secs(60);

/// 关掉空闲的读连接，返回下一次该来看的时间。
fn close_idle(shared: &Shared, now: Instant) -> Option<Instant> {
    let mut readers = lock(&shared.readers);
    let mut closing = [const { None }; super::READERS];
    let busy = readers.free.len() != super::READERS;
    let mut due = busy.then_some(now + READER_IDLE);
    for (at, gone) in (0..readers.free.len()).rev().zip(&mut closing) {
        if let Some((_, used)) = &readers.free[at] {
            let expiry = *used + READER_IDLE;
            if expiry <= now {
                *gone = Some(super::Reader { shared, idle: readers.free.swap_remove(at) });
            } else {
                due = Some(due.map_or(expiry, |next| next.min(expiry)));
            }
        }
    }
    drop(readers);
    for mut reader in closing.into_iter().flatten() {
        drop(reader.idle.take());
    }
    due
}

pub struct Writer {
    pub shared: Arc<Shared>,
    db: Option<Db>,
    cache: Option<Cache>,
    /// 已经建好表的插件快照。只留弱引用，不拖住旧快照的销毁。
    migrated: Vec<Weak<Plugins>>,
    pub plugins: Option<Arc<Plugins>>,
    pub headers: HeaderRules,
    pub storage: StorageConfig,
    batch: VecDeque<Box<Parsed>>,
    /// 逐条写时正在写的那条。写它时崩溃就不再试。
    current: Option<Box<Parsed>>,
    careful: bool,
    extra: Extra,
    jobs: VecDeque<Job>,
    retry: Duration,
    retry_at: Option<Instant>,
    /// 写入时报过损坏，重新打开前要检查。
    suspect: bool,
    closing: Option<Instant>,
    pub(super) cleaner: Cleaner,
}

impl Writer {
    pub fn new(shared: Arc<Shared>) -> Writer {
        Writer {
            shared,
            db: None,
            cache: None,
            migrated: Vec::new(),
            plugins: None,
            headers: HeaderRules::default(),
            storage: StorageConfig::default(),
            batch: VecDeque::new(),
            current: None,
            careful: false,
            extra: Extra::default(),
            jobs: VecDeque::new(),
            retry: Duration::ZERO,
            retry_at: None,
            suspect: false,
            closing: None,
            cleaner: Cleaner::new(),
        }
    }

    /// 在启动线程上打开一次，界面第一次取数时就有历史。
    pub fn start(&mut self) {
        self.show_settings();
        self.last_exit();
        match self.connect() {
            Ok(db) => {
                self.db = Some(db);
                self.measure();
            }
            Err(e) => self.postpone(&e),
        }
    }

    /// 上次退出时丢了多少条。运行期间文件里是 `RUNNING`，正常退出才改掉，所以没机会报的失败这里也看得到。
    fn last_exit(&self) {
        let file = self.shared.dir.join(UNSAVED);
        let lost = match fs::read_to_string(&file) {
            Ok(text) => match text.trim().parse::<u64>() {
                Ok(n) => {
                    self.shared.details_lost.fetch_add(n, Relaxed);
                    Some(Said::new("notice.log_lost").with("n", n))
                }
                Err(_) => Some(Said::new("notice.log_cut")),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => Some(Said::new("notice.log_unread").with("detail", e.to_string())),
        };
        if let Some(say) = lost {
            self.shared.note(say.clone());
            self.shared.secrets.notices().raise("info", "log_lost", say);
        }
        if let Err(e) = fs::write(&file, RUNNING) {
            self.shared.note(Said::new("error.db.write").with("path", file.display().to_string()).with("detail", e.to_string()));
        }
    }

    fn show_settings(&self) {
        let mut status = lock(&self.shared.status);
        status.keep = self.storage.clone();
        status.keep_headers_days = self.headers.keep_days;
    }

    pub(super) fn supervise(mut self) {
        while catch_unwind(AssertUnwindSafe(|| self.run())).is_err() {
            self.shared.restarts.fetch_add(1, Relaxed);
            self.shared.note(Said::new("error.db.crashed"));
            if self.current.take().is_some() {
                self.shared.details_lost.fetch_add(1, Relaxed);
            }
            // 连接在展开时已经关掉，没提交的事务随之回滚。
            self.db = None;
            self.cache = None;
            self.careful = true;
            thread::sleep(BUSY_RETRY);
        }
        self.leave();
    }

    fn run(&mut self) {
        loop {
            let taken = self.receive();
            let full = taken.len() == BATCH;
            self.parse(taken);
            self.answer();
            if self.due() {
                self.attempt();
                // 睡着时不等在条件变量上，submit 就不用付唤醒线程的开销。
                if self.closing.is_none() && !full {
                    thread::sleep(LINGER);
                }
            } else if self.closing.is_none() {
                self.clean();
            }
            if let Some(end) = self.closing {
                let empty = self.batch.is_empty() && self.extra.is_empty() && lock(&self.shared.queue).items.is_empty();
                if empty || Instant::now() >= end {
                    return;
                }
            }
        }
    }

    fn attempt(&mut self) {
        match self.flush() {
            Ok(()) => self.recovered(),
            Err(e) => self.postpone(&e),
        }
    }

    /// 有东西要写，也不在等待重试。
    fn due(&self) -> bool {
        self.retry_at.is_none_or(|at| at <= Instant::now())
            && (self.db.is_none() || !self.batch.is_empty() || !self.extra.is_empty() || self.unmigrated())
    }

    fn unmigrated(&self) -> bool {
        self.plugins.as_ref().is_some_and(|p| !self.is_migrated(p))
    }

    fn is_migrated(&self, plugins: &Arc<Plugins>) -> bool {
        self.migrated.iter().any(|old| std::ptr::eq(old.as_ptr(), Arc::as_ptr(plugins)))
    }

    /// 等到有事可做，取走至多一批。上一批还没写成时不再取，让队列去决定丢什么。
    fn receive(&mut self) -> VecDeque<Box<Item>> {
        let shared = self.shared.clone();
        let mut queue = lock(&shared.queue);
        loop {
            self.closing = queue.closing;
            if let Some(Settings { storage, headers, plugins }) = queue.settings.take() {
                self.storage = storage;
                self.headers = headers;
                let old = self.plugins.as_ref();
                if old.is_some_and(|old| {
                    plugins.prices_running() && (!old.prices_running() || plugins.price_settings_differ(old))
                }) {
                    self.cleaner.recost();
                }
                self.plugins = Some(plugins);
                self.show_settings();
            }
            self.jobs.append(&mut queue.jobs);
            for (key, row) in queue.health.drain() {
                self.extra.health.insert(key, row);
            }
            for (at, (plugins, folded)) in queue.lost.drain() {
                if let Some((_, saved)) = self.extra.lost.get_mut(&at) {
                    for (key, hour) in folded {
                        saved.entry(key).or_default().add(&hour);
                    }
                } else {
                    self.extra.lost.insert(at, (plugins, folded));
                }
            }
            if std::mem::take(&mut queue.clean) {
                self.cleaner.force();
            }
            if std::mem::take(&mut queue.recost) {
                self.cleaner.recost();
            }
            let now = Instant::now();
            if self.batch.is_empty() && !queue.items.is_empty() {
                return queue.take(BATCH);
            }
            if self.due() || !self.jobs.is_empty() || self.closing.is_some_and(|end| end <= now) {
                return VecDeque::new();
            }
            let waiting_retry = self.retry_at.filter(|at| *at > now);
            let next = match (waiting_retry, self.closing) {
                (None, Some(_)) => return VecDeque::new(),
                (Some(at), end) => end.map_or(at, |end| end.min(at)),
                (None, None) if self.cleaner.is_due(now) => return VecDeque::new(),
                (None, None) => self.cleaner.next_at(),
            };
            let next = close_idle(&shared, now).map_or(next, |at| at.min(next));
            queue.waiting = waiting_retry.is_none();
            queue = shared.wake.wait_timeout(queue, next - now).unwrap_or_else(|e| e.into_inner()).0;
            queue.waiting = false;
        }
    }

    fn parse(&mut self, taken: VecDeque<Box<Item>>) {
        for item in taken {
            let secrets = &self.shared.secrets;
            let Ok(p) = catch_unwind(AssertUnwindSafe(|| parse(item.record, secrets))) else {
                self.shared.details_lost.fetch_add(1, Relaxed);
                self.shared.parse_errors.fetch_add(1, Relaxed);
                self.shared.note(Said::new("error.db.parse"));
                continue;
            };
            self.shared.parse_errors.fetch_add(p.unread.into(), Relaxed);
            self.batch.push_back(Box::new(p));
        }
    }

    /// 执行 `Store::write` 交来的事。数据库用不了时立刻回答。
    fn answer(&mut self) {
        while let Some(job) = self.jobs.pop_front() {
            // 先写完排在前面的记录，结论才找得到它们。
            if self.due() {
                self.attempt();
            }
            let why = || lock(&self.shared.status).error.clone().unwrap_or_else(|| Said::new("error.db.closed"));
            job(self.db.as_ref().ok_or_else(|| DbError::new(14, why())));
        }
    }

    fn connect(&mut self) -> Result<Db, DbError> {
        let shared = self.shared.clone();
        // 同一进程的连接共用 WAL 索引。先关掉只读连接，打开或换库期间暂停借出。
        let paused = shared.pause_readers(false);
        let checked = open(&shared.path).and_then(|db| {
            if self.suspect && db.rows("PRAGMA quick_check(1)", &[], |r| r.text(0))? != ["ok"] {
                return Err(DbError::new(11, Said::new("error.db.damaged")));
            }
            Ok(db)
        });
        let db = match checked {
            Err(e) if e.is_corrupt() || e.code == OTHER_VERSION => {
                set_aside(&shared, e.is_corrupt())?;
                open(&shared.path)?
            }
            checked => checked?,
        };
        drop(paused);
        shared.reload_quota(&db);
        self.suspect = false;
        self.cache = None;
        self.migrated.clear();
        let mut status = lock(&shared.status);
        status.last_clean_ms = db.int("SELECT value FROM meta WHERE key = 'last_clean_ms'", &[])?;
        for (at, key) in super::clean::TRIMMED.iter().enumerate() {
            let n = db.int("SELECT value FROM meta WHERE key = ?1", &[Value::Text(key)])?;
            status.trimmed[at] = u64::try_from(n).unwrap_or(0);
        }
        Ok(db)
    }

    fn flush(&mut self) -> Result<(), DbError> {
        let db = match self.db.take() {
            Some(db) => db,
            None => self.connect()?,
        };
        let result = self.save(&db);
        self.keep(db, result.as_ref().err());
        self.measure();
        result
    }

    /// 留着连接下次用。只读、磁盘出错、文件损坏时，旧连接自己好不了，关掉等下次重新打开。
    fn keep(&mut self, db: Db, failed: Option<&DbError>) {
        match failed.filter(|e| e.is_environment() && !e.is_busy()) {
            Some(e) => self.suspect |= e.is_corrupt(),
            None => self.db = Some(db),
        }
    }

    fn save(&mut self, db: &Db) -> Result<(), DbError> {
        let mut fresh: Vec<Arc<Plugins>> = self.plugins.iter().cloned().collect();
        fresh.extend(self.batch.iter().map(|p| p.plugins.clone()));
        fresh.extend(self.extra.lost.values().map(|(plugins, _)| plugins.clone()));
        for plugins in fresh {
            if !self.is_migrated(&plugins) {
                self.migrated.retain(|old| old.strong_count() > 0);
                self.migrated.push(Arc::downgrade(&plugins));
                let errors = plugins.migrate(db);
                self.shared.report_plugins(errors);
            }
        }
        if !self.careful {
            let n = self.batch.len();
            match self.commit(db, n) {
                Ok(()) => return Ok(()),
                Err(e) if e.is_environment() => return Err(e),
                Err(e) => self.shared.note(Said::new("error.db.batch").with("detail", e.to_string())),
            }
            self.careful = true;
        }
        if !self.extra.is_empty()
            && let Err(e) = self.commit(db, 0)
        {
            if e.is_environment() {
                return Err(e);
            }
            self.shared.write_errors.fetch_add(1, Relaxed);
            self.shared.note(Said::new("error.db.extra").with("detail", e.to_string()));
            self.extra = Extra::default();
        }
        while let Some(p) = self.batch.pop_front() {
            let current = self.current.insert(p);
            let one = std::slice::from_mut(current);
            let extra = Extra::default();
            let result = db.transaction(|tx| save(tx, one, &extra, &mut self.cache, self.headers.enabled));
            if result.is_err() {
                self.cache = None;
            }
            let Some(p) = self.current.take() else { continue };
            match result {
                Ok(errors) => self.written(db, std::slice::from_ref(&p), errors),
                Err(e) if e.is_environment() => {
                    self.batch.push_front(p);
                    return Err(e);
                }
                Err(e) => {
                    self.shared.write_errors.fetch_add(1, Relaxed);
                    self.shared.details_lost.fetch_add(1, Relaxed);
                    self.shared.note(Said::new("error.db.one").with("detail", e.to_string()));
                    let (key, hour) = hour_of(&p);
                    let billable = p.billable_tries().next().is_some();
                    let cost = FoldedCost::of(p.operation, p.outcome, billable, &hour.usage);
                    fold_hour(&mut self.extra.lost, &p.plugins, key, &hour, cost);
                }
            }
        }
        self.careful = false;
        Ok(())
    }

    /// 把前 `n` 条和附带的数据放进一个事务。失败时什么都不丢。
    fn commit(&mut self, db: &Db, n: usize) -> Result<(), DbError> {
        let records = &mut self.batch.make_contiguous()[..n];
        let (extra, cache, keep) = (&self.extra, &mut self.cache, self.headers.enabled);
        match db.transaction(|tx| save(tx, records, extra, cache, keep)) {
            Ok(errors) => {
                let written = self.batch.drain(..n).collect::<Vec<_>>();
                self.extra = Extra::default();
                self.written(db, &written, errors);
                Ok(())
            }
            Err(e) => {
                self.cache = None;
                Err(e)
            }
        }
    }

    /// 提交之后才叫它：花费和请求在同一个事务里写，这时已经查得到。
    fn written(&self, db: &Db, records: &[Box<Parsed>], errors: Vec<PluginError>) {
        let mut refreshed = HashSet::new();
        for p in records {
            if refreshed.insert(p.account_id) {
                self.shared.refresh_quota(db, p.account_id);
            }
        }
        self.shared.report_plugins(errors);
        if self.shared.live.receiver_count() == 0 {
            return;
        }
        let ids = records.iter().map(|p| p.id as i64).collect::<Vec<_>>();
        let page = super::query::by_ids(db, &ids).unwrap_or_else(|e| {
            self.shared.note(Said::new("error.db.cost").with("detail", e.to_string()));
            records.iter().map(|p| summary(p, Cost::default())).collect()
        });
        for row in page {
            // 发送失败只会是最后一个订阅者刚走。
            if self.shared.live.send(Some(Arc::new(row))).is_err() {
                break;
            }
        }
    }

    fn recovered(&mut self) {
        self.retry = Duration::ZERO;
        self.retry_at = None;
        lock(&self.shared.status).error = None;
    }

    /// 环境问题：什么都不丢，过一会儿再试。
    fn postpone(&mut self, e: &DbError) {
        if e.is_busy() || self.closing.is_some() {
            self.retry = BUSY_RETRY;
        } else {
            self.retry = (self.retry * 2).clamp(Duration::from_secs(1), MAX_RETRY);
        }
        self.retry_at = Some(Instant::now() + self.retry);
        if !e.is_busy() {
            self.shared.write_errors.fetch_add(1, Relaxed);
        }
        lock(&self.shared.status).error = Some(e.say());
        self.shared.note(e.say());
    }

    /// 刷新磁盘占用。两次文件属性查询。
    pub fn measure(&mut self) {
        let size = |path: PathBuf| fs::metadata(path).map_or(0, |m| m.len());
        let bytes = size(self.shared.path.clone()) + size(beside(&self.shared.path, "-wal"));
        self.shared.db_bytes.store(bytes, Relaxed);
        if bytes > self.limit_bytes() {
            self.cleaner.hurry();
        }
    }

    pub(super) fn limit_bytes(&self) -> u64 {
        u64::from(self.storage.max_mb.max(1)) * 1024 * 1024
    }

    /// 空闲时清理一小步。
    fn clean(&mut self) {
        if !self.cleaner.is_due(Instant::now()) {
            return;
        }
        let Some(db) = self.db.take() else { return };
        match self.clean_step(&db) {
            Ok(()) => self.db = Some(db),
            Err(e) => {
                self.shared.write_errors.fetch_add(1, Relaxed);
                self.shared.note(Said::new("error.db.clean").with("detail", e.to_string()));
                self.keep(db, Some(&e));
            }
        }
    }

    /// 清理字典时记着用到哪些项的集合。`restart` 时换一个空的；缓存丢过就是 `None`。
    pub(super) fn used_pairs(&mut self, db: &Db, restart: bool) -> Result<Option<&mut HashSet<i64>>, DbError> {
        if restart {
            let cache = match &mut self.cache {
                Some(cache) => cache,
                slot => slot.insert(Cache::load(db)?),
            };
            cache.used = Some(HashSet::new());
        }
        Ok(self.cache.as_mut().and_then(|cache| cache.used.as_mut()))
    }

    /// 字典表变了，下次写之前重读。
    pub(super) fn forget_cache(&mut self) {
        self.cache = None;
    }

    fn leave(&mut self) {
        let queue = lock(&self.shared.queue);
        let folded = |hours: &LostHours| hours.values().flat_map(|(_, buckets)| buckets.values()).map(|h| h.n).sum::<u64>();
        let left = (self.batch.len() + queue.items.len()) as u64 + folded(&self.extra.lost) + folded(&queue.lost);
        let file = self.shared.dir.join(UNSAVED);
        let result = if left > 0 { fs::write(&file, left.to_string()) } else { fs::remove_file(&file) };
        if let Err(e) = result
            && (left > 0 || e.kind() != ErrorKind::NotFound)
        {
            self.shared.note(Said::new("error.db.write").with("path", file.display().to_string()).with("detail", e.to_string()));
        }
    }
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// 别的版本建的库和损坏的库都改名留存，不覆盖。
fn set_aside(shared: &Shared, damaged: bool) -> Result<(), DbError> {
    let failed = |e: std::io::Error| DbError::new(14, Said::new("error.db.rename").with("detail", e.to_string()));
    let kept = shared.dir.join(format!("telemetry.{}.bad", now_ms()));
    let size = fs::metadata(&shared.path).map_err(failed)?.len();
    // 主文件放最后：中途失败时下次打开还能认出来，接着改名。
    for suffix in ["-wal", "-shm", ""] {
        let from = beside(&shared.path, suffix);
        if suffix.is_empty() || from.exists() {
            fs::rename(from, beside(&kept, suffix)).map_err(failed)?;
        }
    }
    let (level, code) = if damaged { ("error", "store_damaged") } else { ("info", "store_replaced") };
    let say = Said::new(if damaged { "notice.store_damaged" } else { "notice.store_replaced" });
    let say = say.with("path", kept.display().to_string());
    if damaged {
        shared.set_aside.fetch_add(size, Relaxed);
        shared.note(say.clone());
    }
    shared.secrets.notices().raise(level, code, say);
    Ok(())
}
