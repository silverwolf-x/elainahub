//! 插件的表：建表、补列、清理、写行，以及插件和界面的只读查询。
use std::time::{Duration, Instant};

use elaina_plugin::shell::raw;
use elaina_plugin::{Out, Str, clock, op};
use serde_json::{Value as Json, json};

use super::coded;
use super::manifest::{Table, View};
use crate::now_ms;
use crate::said::Said;
use crate::store::sqlite::{Db, DbError, Value};

/// 插件一次查询的上限。
const QUERY_ROWS: usize = 10_000;
const QUERY_TIME: Duration = Duration::from_secs(2);
/// 一个视图最多画多少行。
const VIEW_ROWS: usize = 1000;

/// 插件交来的一个值，复制过来等调用结束再写。
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Cell {
    pub fn copy(value: &elaina_plugin::Value<'_>) -> Result<Cell, String> {
        Ok(match value {
            elaina_plugin::Value::Null => Cell::Null,
            elaina_plugin::Value::Int(v) => Cell::Int(*v),
            elaina_plugin::Value::Real(v) => Cell::Real(*v),
            elaina_plugin::Value::Text(v) => Cell::Text(v.text().ok_or_else(|| coded(Said::new("error.plugin.not_utf8")))?.to_owned()),
            elaina_plugin::Value::Blob(v) => Cell::Blob(v.bytes().unwrap_or_default().to_vec()),
        })
    }

    fn sql(&self) -> Value<'_> {
        match self {
            Cell::Null => Value::Null,
            Cell::Int(v) => Value::Int(*v),
            Cell::Real(v) => Value::Real(*v),
            Cell::Text(v) => Value::Text(v),
            Cell::Blob(v) => Value::Blob(v),
        }
    }
}

impl Table {
    /// 现有的列和它是不是主键。空的表示表还没建。
    fn existing(&self, db: &Db) -> Result<Vec<(String, bool)>, DbError> {
        let mut stmt = db.prepare("SELECT name, pk FROM pragma_table_info(?1)")?;
        stmt.bind(1, Value::Text(&self.full))?;
        let mut all = Vec::new();
        while stmt.step()? {
            if let (Value::Text(name), Value::Int(pk)) = (stmt.column(0), stmt.column(1)) {
                all.push((name.to_owned(), pk != 0));
            }
        }
        Ok(all)
    }

    /// 建表，或给旧表补上新列。从不删列。
    pub fn migrate(&self, db: &Db) -> Result<(), String> {
        let failed = |e: DbError| coded(Said::new("error.plugin.create_table").with("name", self.full.as_str()).with("detail", e.to_string()));
        let old = self.existing(db).map_err(failed)?;
        let is_key = |name: &str| self.key.iter().any(|k| k == name);
        if old.is_empty() {
            let mut parts: Vec<String> = self.columns().map(|(name, kind)| format!("\"{name}\" {kind}")).collect();
            if !self.key.is_empty() {
                parts.push(format!("PRIMARY KEY (\"{}\")", self.key.join("\",\"")));
            }
            // 多列主键的表按主键存一份就够，不再另存行号和索引。
            let tail = if self.key.len() > 1 { " WITHOUT ROWID" } else { "" };
            db.exec(&format!("CREATE TABLE {} ({}){tail}", self.full, parts.join(","))).map_err(failed)?;
        } else {
            if old.iter().any(|(name, pk)| *pk != is_key(name))
                || self.key.iter().any(|k| !old.iter().any(|o| o.0 == *k))
            {
                return Err(coded(Said::new("error.plugin.key_changed").with("name", self.full.as_str())));
            }
            for (name, kind) in self.columns().filter(|(name, _)| !old.iter().any(|o| o.0 == *name)) {
                db.exec(&format!("ALTER TABLE {} ADD COLUMN \"{name}\" {kind}", self.full)).map_err(failed)?;
            }
        }
        if self.keep_days.is_some() && self.key.first().is_none_or(|k| k != "time_ms") {
            db.exec(&format!("CREATE INDEX IF NOT EXISTS {0}_time ON {0} (time_ms)", self.full)).map_err(failed)?;
        }
        Ok(())
    }

    /// 删过期的行。表可能还没建过，那就没有可删的。
    pub fn prune(&self, db: &Db, now_ms: i64, limit: usize) -> Result<usize, DbError> {
        let Some(days) = self.keep_days else { return Ok(0) };
        if self.existing(db)?.is_empty() {
            return Ok(0);
        }
        let id = if self.key.is_empty() { "rowid".to_owned() } else { format!("\"{}\"", self.key.join("\",\"")) };
        let mut stmt = db.prepare(&format!(
            "DELETE FROM {0} WHERE ({id}) IN (SELECT {id} FROM {0} WHERE time_ms < ?1 LIMIT ?2)",
            self.full
        ))?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        stmt.run(&[Value::Int(now_ms - i64::from(days) * 86_400_000), Value::Int(limit)])?;
        Ok(usize::try_from(db.changes()).unwrap_or_default())
    }

    pub fn write(&self, db: &Db, row: &[Cell]) -> Result<(), String> {
        if row.len() != self.columns.len() {
            let width = Said::new("error.plugin.width").with("name", self.full.as_str()).with("n", row.len());
            return Err(coded(width.with("columns", self.columns.len())));
        }
        let values: Vec<Value<'_>> = row.iter().map(Cell::sql).collect();
        db.cached(&self.insert)
            .and_then(|mut stmt| stmt.run(&values))
            .map_err(|e| coded(Said::new("error.plugin.write_table").with("name", self.full.as_str()).with("detail", e.to_string())))
    }
}

/// 只读查询。包进子查询后，能通过编译的只有 SELECT，写不了任何东西。
fn select(sql: &str, limit: usize) -> String {
    format!("SELECT * FROM (\n{sql}\n) LIMIT {}", limit + 1)
}

/// 替插件跑一条查询，逐行送回。时间 O(结果行数)，外加 SQLite 自己的开销。到了时限就中断。
pub fn query(db: &Db, sql: &str, args: &[elaina_plugin::Value<'_>], rows: &Out) -> Result<(), String> {
    db.bounded(QUERY_TIME, |db| Ok(walk(db, sql, args, rows))).unwrap_or_else(|e| Err(e.to_string()))
}

fn walk(db: &Db, sql: &str, args: &[elaina_plugin::Value<'_>], rows: &Out) -> Result<(), String> {
    let started = Instant::now();
    let failed = |e: DbError| match started.elapsed() {
        spent if spent >= QUERY_TIME => coded(Said::new("error.plugin.query_slow").with("n", QUERY_TIME.as_secs())),
        _ => coded(Said::new("error.plugin.query").with("detail", e.to_string())),
    };
    let mut stmt = db.cached(&select(sql, QUERY_ROWS)).map_err(failed)?;
    for (at, arg) in (1..).zip(args) {
        stmt.bind(at, Cell::copy(arg)?.sql()).map_err(failed)?;
    }
    for count in 0.. {
        if !stmt.step().map_err(failed)? {
            break;
        }
        if count == QUERY_ROWS {
            return Err(coded(Said::new("error.plugin.query_rows").with("n", QUERY_ROWS)));
        }
        let row: Vec<elaina_plugin::Value<'_>> = (0..stmt.columns())
            .map(|at| match stmt.column(at) {
                Value::Null => elaina_plugin::Value::Null,
                Value::Int(v) => elaina_plugin::Value::Int(v),
                Value::Real(v) => elaina_plugin::Value::Real(v),
                Value::Text(v) => elaina_plugin::Value::Text(v.into()),
                Value::Blob(v) => elaina_plugin::Value::Blob(Str::new(v)),
            })
            .collect();
        rows.put(op::QUERY_ROW, row.len() as u64, Str::NONE, raw(&row));
    }
    Ok(())
}

/// 跑一个视图。`subject` 绑到 ?1，`since_ms` 绑到 ?2，本机时间比 UTC 早多少毫秒绑到 ?3。
pub fn view(db: &Db, view: &View, subject: i64, since_ms: i64) -> Result<Json, String> {
    let failed = |e: DbError| coded(Said::new("error.plugin.view").with("detail", e.to_string()));
    let mut stmt = db.prepare(&select(&view.sql, VIEW_ROWS)).map_err(failed)?;
    // 语句里最大的参数是几，SQLite 就允许绑到几。
    let used = (1..=3).rev().find(|n| view.sql.contains(&format!("?{n}"))).unwrap_or(0);
    let now = now_ms();
    for (at, value) in (1..).zip([subject, since_ms, clock::local_ms(now) - now].into_iter().take(used)) {
        stmt.bind(at, Value::Int(value)).map_err(failed)?;
    }
    let mut rows = Vec::new();
    while rows.len() < VIEW_ROWS && stmt.step().map_err(failed)? {
        let row: Vec<Json> = (0..stmt.columns())
            .map(|at| match stmt.column(at) {
                Value::Null => Json::Null,
                Value::Int(v) => v.into(),
                Value::Real(v) => v.into(),
                Value::Text(v) => v.into(),
                Value::Blob(v) => coded(Said::new("error.plugin.blob").with("n", v.len())).into(),
            })
            .collect();
        rows.push(row);
    }
    let more = rows.len() == VIEW_ROWS && stmt.step().map_err(failed)?;
    Ok(json!({ "label": view.label, "columns": view.columns, "rows": rows, "more": more }))
}
