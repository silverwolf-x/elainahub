//! 过期清理和磁盘预算。写线程空闲时一次做一小步，有新记录就先写记录。从不执行 VACUUM。
use std::collections::HashSet;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use super::query::each_pair;
use super::writer::{Writer, header_key, id_at};
use super::{DAY_MS, lock, owed};
use crate::now_ms;
use crate::said::Said;
use crate::store::sqlite::{Db, DbError, Value};

/// `meta` 表里的键，累计删掉的正文、头、明细行数。
pub(super) const TRIMMED: [&str; 3] = ["trimmed_bodies", "trimmed_headers", "trimmed_details"];
const EVERY: Duration = Duration::from_secs(3600);
const FIRST: Duration = Duration::from_secs(60);
/// 超出总上限时，两次清理至少隔这么久。
const HURRY: Duration = Duration::from_secs(60);
const CHUNK: i64 = 1000;
/// 正文大，一次少删些。
const BODY_CHUNK: i64 = 50;
/// 空闲页不到这么多就留着复用，免得反复收缩又长大。
const SPARE_PAGES: i64 = 1024;
const VACUUM_PAGES: i64 = 256;
/// 时间往前跳超过它就先停下，过一天仍是这个时间才信。
const JUMP_MS: i64 = 7 * DAY_MS;
/// 头字典不超过它就不值得回收。
const MIN_PAIRS: i64 = 1024;
/// 正文插件的表。它的行最先删。
const BODIES: &str = "\"ft_bodies\"";

#[derive(Clone, Copy)]
enum Step {
    Start,
    Headers,
    Details,
    Findings,
    Plugins,
    Trim,
    Unbilled,
    Unpriced,
    Pairs,
    /// 扫到了这个键，一次读一块头。
    Sweep(i64),
    Vacuum,
    Finish,
}

pub struct Cleaner {
    next: Instant,
    last: Option<Instant>,
    step: Option<Step>,
    forced: bool,
    trimming: bool,
    trimmed: bool,
    removed_details: bool,
    /// 缺价请求重算到哪了。`None` 是价格没变过，不用扫。启动时从头扫一遍。
    recost: Option<owed::Cursor>,
    /// 这一轮有没算成的，下次清理从头再试。
    recost_failed: bool,
    /// 这一轮只为补算和重算而跑，没清过期的，不能推迟下次清理。
    partial: bool,
}

impl Cleaner {
    pub fn new() -> Cleaner {
        let next = Instant::now() + FIRST;
        Cleaner {
            next, last: None, step: None, forced: false, trimming: false, trimmed: false, removed_details: false,
            recost: Some(owed::START), recost_failed: false, partial: false,
        }
    }

    pub(super) fn is_due(&self, now: Instant) -> bool {
        self.step.is_some() || now >= self.next
    }

    pub(super) fn next_at(&self) -> Instant {
        self.next
    }

    pub(super) fn force(&mut self) {
        self.step = Some(Step::Start);
        self.forced = true;
        self.partial = false;
    }

    /// 超出总上限，不等到整点。
    pub(super) fn hurry(&mut self) {
        let now = Instant::now();
        if self.last.is_none_or(|last| now >= last + HURRY) {
            self.next = self.next.min(now);
        }
    }

    /// 花费插件重新运行了，等价表交给它就去补算，不等到整点。
    pub fn soon(&mut self) {
        // 马上补一轮欠账：直接从补算那一步开始。正清到一半的从头再走一遍，免得已经过了那一步。
        self.partial = self.step.is_none();
        self.step = Some(if self.partial { Step::Unbilled } else { Step::Start });
    }

    /// 价格可能变了：“未定价”的从头重算一遍。
    pub fn recost(&mut self) {
        self.recost = Some(owed::START);
        self.recost_failed = false;
        self.soon();
    }

    fn done(&mut self) {
        let now = Instant::now();
        let (next, last) = if self.partial { (self.next, self.last) } else { (now + EVERY, Some(now)) };
        *self = Cleaner { next, last, recost: self.recost, recost_failed: self.recost_failed, ..Cleaner::new() };
    }
}

fn meta(db: &Db, key: &str) -> Result<Option<i64>, DbError> {
    let rows = db.rows("SELECT value FROM meta WHERE key = ?1", &[Value::Text(key)], |r| r.int(0))?;
    Ok(rows.first().copied())
}

fn set_meta(db: &Db, key: &str, value: Option<i64>) -> Result<(), DbError> {
    match value {
        Some(v) => db.run("INSERT OR REPLACE INTO meta VALUES (?1, ?2)", &[Value::Text(key), Value::Int(v)]),
        None => db.run("DELETE FROM meta WHERE key = ?1", &[Value::Text(key)]),
    }
}

/// 时间可信时返回 `None`，否则返回暂停清理的原因。
fn check_clock(db: &Db, now: i64, forced: bool) -> Result<Option<Said>, DbError> {
    let last = meta(db, "last_seen_ms")?.unwrap_or(now);
    let jump = meta(db, "jump_ms")?.filter(|at| *at <= now);
    if forced || now - last <= JUMP_MS || jump.is_some_and(|at| now - at >= DAY_MS) {
        set_meta(db, "last_seen_ms", Some(now))?;
        set_meta(db, "jump_ms", None)?;
        return Ok(None);
    }
    if jump.is_none() {
        set_meta(db, "jump_ms", Some(now))?;
    }
    let days = (now - last) / DAY_MS;
    Ok(Some(Said::new("attempt.clock_jump").with("days", days)))
}

/// 插件表里带 `time_ms` 列的那些，名字已加引号。
fn plugin_tables(db: &Db) -> Result<Vec<String>, DbError> {
    let sql = r"SELECT m.name FROM sqlite_master m, pragma_table_info(m.name) c
        WHERE m.type = 'table' AND m.name LIKE 'ft\_%' ESCAPE '\' AND c.name = 'time_ms'";
    db.rows(sql, &[], |r| format!("\"{}\"", r.text(0).replace('"', "\"\"")))
}

fn delete_headers(db: &Db, before: i64) -> Result<i64, DbError> {
    db.run(
        "DELETE FROM headers WHERE key IN (SELECT key FROM headers WHERE key < ?1 ORDER BY key LIMIT ?2)",
        &[Value::Int(before), Value::Int(CHUNK)],
    )?;
    Ok(db.changes().into())
}

/// 删掉编号小于 `before` 的最旧一批明细。返回这批里最大的编号和行数。
fn delete_details(db: &Db, before: i64) -> Result<Option<(i64, i64)>, DbError> {
    let last = db.int(
        "SELECT max(id) FROM (SELECT id FROM request WHERE id < ?1 ORDER BY id LIMIT ?2)",
        &[Value::Int(before), Value::Int(CHUNK)],
    )?;
    if last == 0 {
        return Ok(None);
    }
    db.transaction(|tx| {
        tx.run("DELETE FROM headers WHERE key < ?1", &[Value::Int(header_key(last + 1, 0))])?;
        tx.run("DELETE FROM attempt_timing WHERE request_id <= ?1", &[Value::Int(last)])?;
        tx.run("DELETE FROM attempt_result WHERE request_id <= ?1", &[Value::Int(last)])?;
        tx.run("DELETE FROM request_search WHERE request_id <= ?1", &[Value::Int(last)])?;
        // 连接的编号在它每一轮之前取，先按主键的开头缩小范围。
        tx.run("DELETE FROM request_connection WHERE connection <= ?1 AND request_id <= ?1", &[Value::Int(last)])?;
        tx.run("DELETE FROM attempt_search WHERE request_id <= ?1", &[Value::Int(last)])?;
        tx.run("DELETE FROM attempt WHERE request_id <= ?1", &[Value::Int(last)])?;
        tx.run("DELETE FROM request_timing WHERE request_id <= ?1", &[Value::Int(last)])?;
        tx.run("DELETE FROM request_info WHERE id <= ?1", &[Value::Int(last)])?;
        tx.run("DELETE FROM request WHERE id <= ?1", &[Value::Int(last)])?;
        Ok(Some((last, tx.changes().into())))
    })
}

/// 记下键大于 `after` 的一块头用到的字典项。返回这块最后的键，扫完了是 `None`。O(这块头的字节)。
fn mark_pairs(db: &Db, after: i64, used: &mut HashSet<i64>) -> Result<Option<i64>, DbError> {
    let mut rows = db.prepare("SELECT key, req, res, stream FROM headers WHERE key > ?1 ORDER BY key LIMIT ?2")?;
    rows.bind_all(&[Value::Int(after), Value::Int(CHUNK)])?;
    let (mut last, mut seen) = (after, 0);
    while rows.step()? {
        last = rows.int(0);
        seen += 1;
        for at in 1..4 {
            if let Value::Blob(blob) = rows.column(at) {
                each_pair(blob, |id, _, _| {
                    used.insert(id);
                });
            }
        }
    }
    Ok((seen == CHUNK).then_some(last))
}

/// 删掉没用到的字典项。O(字典项数)。
fn delete_pairs(db: &Db, used: &HashSet<i64>) -> Result<(), DbError> {
    let all = db.rows("SELECT id FROM header_pair", &[], |r| r.int(0))?;
    db.transaction(|tx| {
        let mut delete = tx.prepare("DELETE FROM header_pair WHERE id = ?1")?;
        all.iter().filter(|id| !used.contains(id)).try_for_each(|id| delete.run(&[Value::Int(*id)]))
    })
}

impl Writer {
    /// 一小步至多删一千个请求的行，或收回一兆空间。
    pub(super) fn clean_step(&mut self, db: &Db) -> Result<(), DbError> {
        self.shared.cleaning.store(true, Relaxed);
        let step = self.cleaner.step.unwrap_or(Step::Start);
        let next = self.run_step(db, step);
        self.cleaner.step = next.as_ref().ok().copied().flatten();
        if self.cleaner.step.is_none() {
            if self.cleaner.removed_details {
                let _ = self.shared.live.send(None);
            }
            self.cleaner.done();
            self.shared.cleaning.store(false, Relaxed);
        }
        next.map(|_| ())
    }

    fn run_step(&mut self, db: &Db, step: Step) -> Result<Option<Step>, DbError> {
        let now = now_ms();
        let before = |days: u32| now - i64::from(days.max(1)) * DAY_MS;
        Ok(Some(match step {
            Step::Start => {
                let paused = check_clock(db, now, self.cleaner.forced)?;
                let go = paused.is_none();
                lock(&self.shared.status).clean_paused = paused;
                if go {
                    // 图片删不掉只记一笔，别的照常清。
                    if let Err(e) = crate::images::sweep(&self.shared.dir, &self.storage) {
                        self.shared.write_errors.fetch_add(1, Relaxed);
                        self.shared.note(Said::new("error.db.images").with("detail", e.to_string()));
                    }
                    // 过期的冷却只在同一个账号再出事时才会被盖掉，删掉的账号就永远留着。
                    db.run("DELETE FROM health_state WHERE disabled = 0 AND until_ms <= ?1", &[Value::Int(now)])?;
                    Step::Headers
                } else {
                    Step::Trim
                }
            }
            Step::Headers => {
                let gone = delete_headers(db, header_key(id_at(before(self.headers.keep_days)), 0))?;
                if gone == CHUNK { Step::Headers } else { Step::Details }
            }
            Step::Details => match delete_details(db, id_at(before(self.storage.detail_days)))? {
                Some(_) => {
                    self.cleaner.removed_details = true;
                    Step::Details
                }
                None => Step::Findings,
            },
            Step::Findings => {
                db.run(
                    "DELETE FROM ft_findings WHERE id IN (SELECT id FROM ft_findings WHERE created_ms < ?1 LIMIT ?2)",
                    &[Value::Int(before(self.storage.finding_days)), Value::Int(CHUNK)],
                )?;
                if i64::from(db.changes()) == CHUNK { Step::Findings } else { Step::Plugins }
            }
            Step::Plugins => match self.plugins.as_ref().map_or(Ok(0), |p| p.prune(db, now, CHUNK as usize)) {
                Ok(0) => Step::Trim,
                Ok(_) => Step::Plugins,
                Err(e) => {
                    self.shared.plugin_errors.fetch_add(1, Relaxed);
                    self.shared.note(Said::new("error.db.plugin_clean").with("detail", e.to_string()));
                    Step::Trim
                }
            },
            Step::Trim => {
                let pages = db.int("PRAGMA page_count", &[])? - db.int("PRAGMA freelist_count", &[])?;
                let used = u64::try_from(pages * db.int("PRAGMA page_size", &[])?).unwrap_or(0);
                let limit = self.limit_bytes();
                // 一旦动手就多删一成，免得每小时都来一次。
                let goal = if self.cleaner.trimming { limit / 10 * 9 } else { limit };
                self.cleaner.trimming = used > goal && self.trim(db)?;
                self.cleaner.trimmed |= self.cleaner.trimming;
                if self.cleaner.trimming { Step::Trim } else { Step::Unbilled }
            }
            // 第一次清理在启动一分钟后，那时上次下载的价表已经交给插件。
            Step::Unbilled => match self.plugins.as_ref().filter(|p| p.prices_running()).map(|p| owed::settle(db, p)) {
                None => Step::Unpriced,
                Some(Ok(all)) => {
                    self.shared.report_plugins(all.errors);
                    if all.done > 0 {
                        for account in all.accounts {
                            self.shared.refresh_quota(db, account);
                        }
                        // 发送失败只会是没有人订阅。
                        let _ = self.shared.live.send(None);
                    }
                    if all.more { Step::Unbilled } else { Step::Unpriced }
                }
                Some(Err(e)) => {
                    self.shared.write_errors.fetch_add(1, Relaxed);
                    self.shared.note(Said::new("error.db.owed").with("detail", e.to_string()));
                    Step::Unpriced
                }
            },
            Step::Unpriced => {
                let plugins = self.plugins.as_ref().filter(|p| p.prices_running());
                match self.cleaner.recost.zip(plugins) {
                    None => Step::Pairs,
                    Some((from, p)) => {
                        let mut all = owed::Settled::default();
                        let next = owed::recost(db, p, from, &mut all);
                        // 中途出错时已经提交的那部分照样要刷新。
                        self.shared.report_plugins(all.errors);
                        if let Some(e) = all.failed {
                            self.cleaner.recost_failed = true;
                            self.shared.write_errors.fetch_add(1, Relaxed);
                            self.shared.note(Said::new("error.db.owed").with("detail", e.to_string()));
                        }
                        if all.done > 0 {
                            for account in all.accounts {
                                self.shared.refresh_quota(db, account);
                            }
                            // 发送失败只会是没有人订阅。
                            let _ = self.shared.live.send(None);
                        }
                        match next {
                            Ok(Some(next)) => {
                                self.cleaner.recost = Some(next);
                                Step::Unpriced
                            }
                            Ok(None) => {
                                self.cleaner.recost = std::mem::take(&mut self.cleaner.recost_failed).then_some(owed::START);
                                Step::Pairs
                            }
                            // 游标不动，下次清理接着这一块算。
                            Err(e) => {
                                self.shared.write_errors.fetch_add(1, Relaxed);
                                self.shared.note(Said::new("error.db.owed").with("detail", e.to_string()));
                                Step::Pairs
                            }
                        }
                    }
                }
            }
            Step::Pairs => {
                let last = meta(db, "pairs_ms")?.unwrap_or(0);
                let many = db.int("SELECT count(*) FROM header_pair", &[])? > MIN_PAIRS;
                let due = self.cleaner.forced || (many && (now - last).abs() >= DAY_MS);
                if due { Step::Sweep(i64::MIN) } else { Step::Vacuum }
            }
            // 块之间照常写记录，写线程把新行用到的项记进同一个集合，删的时候不会误删。
            Step::Sweep(after) => match self.used_pairs(db, after == i64::MIN)? {
                // 中途缓存丢过，记下的不全，从头扫。
                None => Step::Sweep(i64::MIN),
                Some(used) => match mark_pairs(db, after, used)? {
                    Some(last) => Step::Sweep(last),
                    None => {
                        delete_pairs(db, used)?;
                        self.forget_cache();
                        set_meta(db, "pairs_ms", Some(now))?;
                        Step::Vacuum
                    }
                },
            },
            Step::Vacuum => {
                let spare = if self.cleaner.forced || self.cleaner.trimmed { 0 } else { SPARE_PAGES };
                let free = db.int("PRAGMA freelist_count", &[])?;
                if free > spare {
                    db.exec(&format!("PRAGMA incremental_vacuum({VACUUM_PAGES})"))?;
                }
                let shrunk = db.int("PRAGMA freelist_count", &[])? < free;
                if shrunk { Step::Vacuum } else { Step::Finish }
            }
            Step::Finish => {
                // 只为补算和重算跑的那一轮没清过期的，不算清理过。
                if !self.cleaner.partial {
                    set_meta(db, "last_clean_ms", Some(now))?;
                    lock(&self.shared.status).last_clean_ms = now;
                }
                // 有读者占着时收不完，下次再收。
                db.exec("PRAGMA wal_checkpoint(TRUNCATE)")?;
                self.measure();
                return Ok(None);
            }
        }))
    }

    /// 超过总上限时删最旧的一批：先正文，再头，最后明细和插件的行。没有东西可删时返回 false。
    fn trim(&mut self, db: &Db) -> Result<bool, DbError> {
        let tables = plugin_tables(db)?;
        let mut gone = [0; 3];
        if tables.iter().any(|t| t == BODIES) {
            db.run(
                &format!(
                    "DELETE FROM {BODIES} WHERE time_ms <= (SELECT max(time_ms) FROM
                     (SELECT time_ms FROM {BODIES} ORDER BY time_ms LIMIT ?1))"
                ),
                &[Value::Int(BODY_CHUNK)],
            )?;
            gone[0] = i64::from(db.changes());
        }
        if gone[0] == 0 {
            gone[1] = delete_headers(db, i64::MAX)?;
        }
        if gone == [0; 3]
            && let Some((last, n)) = delete_details(db, i64::MAX)?
        {
            gone[2] = n;
            self.cleaner.removed_details = true;
            for table in tables.iter().filter(|t| *t != BODIES) {
                db.run(&format!("DELETE FROM {table} WHERE time_ms <= ?1"), &[Value::Int(last >> 10)])?;
            }
        }
        let mut total = lock(&self.shared.status).trimmed;
        for at in (0..3).filter(|at| gone[*at] > 0) {
            total[at] += gone[at].unsigned_abs();
            set_meta(db, TRIMMED[at], i64::try_from(total[at]).ok())?;
        }
        lock(&self.shared.status).trimmed = total;
        Ok(gone != [0; 3])
    }
}
