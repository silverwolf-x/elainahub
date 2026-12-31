//! 系统自带 `winsqlite3.dll` 的薄封装。一个连接只在一个线程上用。
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::time::{Duration, Instant};

use crate::said::{self, Said};

mod ffi {
    use super::{c_char, c_int, c_void};

    #[link(name = "winsqlite3", kind = "raw-dylib")]
    unsafe extern "system" {
        pub fn sqlite3_open_v2(path: *const c_char, db: *mut *mut c_void, flags: c_int, vfs: *const c_char) -> c_int;
        pub fn sqlite3_close_v2(db: *mut c_void) -> c_int;
        pub fn sqlite3_busy_timeout(db: *mut c_void, ms: c_int) -> c_int;
        pub fn sqlite3_busy_handler(
            db: *mut c_void,
            check: Option<unsafe extern "system" fn(*mut c_void, c_int) -> c_int>,
            ctx: *mut c_void,
        ) -> c_int;
        pub fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
        pub fn sqlite3_changes(db: *mut c_void) -> c_int;
        pub fn sqlite3_get_autocommit(db: *mut c_void) -> c_int;
        pub fn sqlite3_progress_handler(
            db: *mut c_void,
            every: c_int,
            check: Option<unsafe extern "system" fn(*mut c_void) -> c_int>,
            ctx: *mut c_void,
        );
        pub fn sqlite3_exec(
            db: *mut c_void,
            sql: *const c_char,
            row: *const c_void,
            ctx: *mut c_void,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn sqlite3_prepare_v2(
            db: *mut c_void,
            sql: *const c_char,
            len: c_int,
            stmt: *mut *mut c_void,
            tail: *mut *const c_char,
        ) -> c_int;
        pub fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
        pub fn sqlite3_step(stmt: *mut c_void) -> c_int;
        pub fn sqlite3_reset(stmt: *mut c_void) -> c_int;
        pub fn sqlite3_clear_bindings(stmt: *mut c_void) -> c_int;
        pub fn sqlite3_bind_null(stmt: *mut c_void, at: c_int) -> c_int;
        pub fn sqlite3_bind_int64(stmt: *mut c_void, at: c_int, value: i64) -> c_int;
        pub fn sqlite3_bind_double(stmt: *mut c_void, at: c_int, value: f64) -> c_int;
        pub fn sqlite3_bind_text(stmt: *mut c_void, at: c_int, text: *const u8, len: c_int, free: isize) -> c_int;
        pub fn sqlite3_bind_blob(stmt: *mut c_void, at: c_int, data: *const u8, len: c_int, free: isize) -> c_int;
        pub fn sqlite3_column_count(stmt: *mut c_void) -> c_int;
        pub fn sqlite3_column_type(stmt: *mut c_void, at: c_int) -> c_int;
        pub fn sqlite3_column_int64(stmt: *mut c_void, at: c_int) -> i64;
        pub fn sqlite3_column_double(stmt: *mut c_void, at: c_int) -> f64;
        pub fn sqlite3_column_blob(stmt: *mut c_void, at: c_int) -> *const u8;
        pub fn sqlite3_column_bytes(stmt: *mut c_void, at: c_int) -> c_int;
    }
}

const ROW: c_int = 100;
const DONE: c_int = 101;
const INTERRUPT: c_int = 9;
const TOO_BIG: c_int = 18;
const MISUSE: c_int = 21;
const OPEN_READONLY: c_int = 1;
const OPEN_READWRITE_CREATE: c_int = 2 | 4;
/// 连接自己不加锁，由“一个连接一个线程”保证。
const OPEN_NOMUTEX: c_int = 0x8000;
/// 让 SQLite 在绑定时复制一份。
const TRANSIENT: isize = -1;
/// 每执行这么多条虚拟机指令看一次时间，约合几十微秒。
const STEPS_PER_CHECK: c_int = 4096;
/// 一个连接至多留这么多条编译好的语句。满了就全部丢掉重来：平时只有三十来条，满了说明有插件在拼语句。
const MAX_KEPT: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbError {
    pub code: i32,
    pub message: Said,
}

impl DbError {
    pub fn new(code: i32, message: Said) -> DbError {
        DbError { code, message }
    }

    pub(super) fn read_timeout() -> DbError {
        DbError::new(INTERRUPT, Said::new("error.detail").with("detail", "interrupted"))
    }

    pub fn is_interrupted(&self) -> bool {
        self.code & 0xff == INTERRUPT
    }

    /// 带上 SQLite 错误码的整句。
    pub fn say(&self) -> Said {
        Said::new("error.db.sqlite").with("code", self.code).with("why", self.message.clone())
    }

    /// 别的连接占着，过一会儿就好。
    pub fn is_busy(&self) -> bool {
        matches!(self.code & 0xff, 5 | 6)
    }

    /// 和数据内容无关的失败：权限、内存、只读、读写错误、磁盘满、打不开、文件损坏。逐条重试没有用。
    pub fn is_environment(&self) -> bool {
        self.is_busy() || self.is_corrupt() || matches!(self.code & 0xff, 3 | 7 | 8 | 10 | 13 | 14 | 15 | 23)
    }

    pub fn is_corrupt(&self) -> bool {
        matches!(self.code & 0xff, 11 | 26)
    }
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.say().text(said::DEFAULT))
    }
}

impl std::error::Error for DbError {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value<'a> {
    Null,
    Int(i64),
    Real(f64),
    Text(&'a str),
    Blob(&'a [u8]),
}

pub struct Db {
    raw: *mut c_void,
    read_only: bool,
    deadline: Cell<Option<Instant>>,
    /// 编译好、现在没人用的语句。
    kept: RefCell<HashMap<Box<str>, *mut c_void>>,
}

// SAFETY: `Db` is not `Sync`, so a connection is only ever used by the thread that owns it.
unsafe impl Send for Db {}

fn c_text(text: &str) -> Result<CString, DbError> {
    CString::new(text).map_err(|_| DbError { code: MISUSE, message: Said::new("error.db.nul") })
}

impl Db {
    pub fn open(path: &Path, read_only: bool) -> Result<Db, DbError> {
        Db::open_until(path, read_only, None)
    }

    pub(super) fn open_until(path: &Path, read_only: bool, deadline: Option<Instant>) -> Result<Db, DbError> {
        let name = path.to_str().ok_or_else(|| DbError { code: MISUSE, message: Said::new("error.db.path") })?;
        let name = c_text(name)?;
        let flags = OPEN_NOMUTEX | if read_only { OPEN_READONLY } else { OPEN_READWRITE_CREATE };
        let mut raw = ptr::null_mut();
        // SAFETY: `name` outlives the call and `raw` is a valid out pointer.
        let code = unsafe { ffi::sqlite3_open_v2(name.as_ptr(), &mut raw, flags, ptr::null()) };
        // Even a failed open returns a handle that has to be closed, which `Db` does on drop.
        let db = Db { raw, read_only, deadline: Cell::new(None), kept: RefCell::default() };
        db.check(code)?;
        // 每个连接最多缓存 256 KiB 的页，默认是 2 MiB。遥测库的写连接例外，打开后改成 2 MiB，见 `writer::open`。
        let cache = |db: &Db| db.exec("PRAGMA cache_size = -256");
        if let Some(end) = deadline {
            db.bounded_until(end, cache)?;
        } else {
            db.busy_timeout(Duration::from_secs(5))?;
            cache(&db)?;
        }
        Ok(db)
    }

    fn check(&self, code: c_int) -> Result<(), DbError> {
        if code == 0 { Ok(()) } else { Err(self.error(code)) }
    }

    fn error(&self, code: c_int) -> DbError {
        // SAFETY: errmsg accepts a null handle and always returns a NUL-terminated string.
        let message = unsafe { CStr::from_ptr(ffi::sqlite3_errmsg(self.raw)) }.to_string_lossy().into_owned();
        DbError { code, message: Said::new("error.detail").with("detail", message) }
    }

    /// 执行一条或多条不带参数、不要结果的语句。
    pub fn exec(&self, sql: &str) -> Result<(), DbError> {
        let sql = c_text(sql)?;
        // SAFETY: the handle is open and `sql` outlives the call.
        self.check(unsafe { ffi::sqlite3_exec(self.raw, sql.as_ptr(), ptr::null(), ptr::null_mut(), ptr::null_mut()) })
    }

    pub fn prepare(&self, sql: &str) -> Result<Stmt<'_>, DbError> {
        let len = c_int::try_from(sql.len()).map_err(|_| DbError { code: TOO_BIG, message: Said::new("error.db.long") })?;
        let mut raw = ptr::null_mut();
        // SAFETY: `sql` outlives the call and its length is given.
        let code = unsafe { ffi::sqlite3_prepare_v2(self.raw, sql.as_ptr().cast(), len, &mut raw, ptr::null_mut()) };
        self.check(code)?;
        if raw.is_null() {
            return Err(DbError { code: MISUSE, message: Said::new("error.db.empty") });
        }
        Ok(Stmt { raw, db: self, keep: None })
    }

    /// 和 `prepare` 一样，但用完留给下一次，同一句不再编译。给每个请求都要执行的语句用。
    /// 表结构变了由 SQLite 自己重新编译。
    pub fn cached(&self, sql: &str) -> Result<Stmt<'_>, DbError> {
        if let Some((sql, raw)) = self.kept.borrow_mut().remove_entry(sql) {
            return Ok(Stmt { raw, db: self, keep: Some(sql) });
        }
        let mut stmt = self.prepare(sql)?;
        stmt.keep = Some(sql.into());
        Ok(stmt)
    }

    fn forget(&self) {
        // SAFETY: the statements in the map are ours, and nobody is using them.
        self.kept.borrow_mut().drain().for_each(|(_, raw)| unsafe {
            ffi::sqlite3_finalize(raw);
        });
    }

    /// 执行一条写语句。
    pub fn run(&self, sql: &str, values: &[Value<'_>]) -> Result<(), DbError> {
        self.prepare(sql)?.run(values)
    }

    /// 查询全部行，每行交给 `each`。
    pub fn rows<T>(
        &self,
        sql: &str,
        values: &[Value<'_>],
        mut each: impl FnMut(&Stmt<'_>) -> T,
    ) -> Result<Vec<T>, DbError> {
        let mut stmt = self.prepare(sql)?;
        stmt.bind_all(values)?;
        let mut out = Vec::new();
        while stmt.step()? {
            out.push(each(&stmt));
        }
        Ok(out)
    }

    /// 第一行第一列。没有行或是 NULL 时为 0。
    pub fn int(&self, sql: &str, values: &[Value<'_>]) -> Result<i64, DbError> {
        let mut stmt = self.prepare(sql)?;
        stmt.bind_all(values)?;
        Ok(if stmt.step()? { stmt.int(0) } else { 0 })
    }

    pub fn busy_timeout(&self, limit: Duration) -> Result<(), DbError> {
        let ms = c_int::try_from(limit.as_millis()).unwrap_or(c_int::MAX);
        // SAFETY: the handle is open.
        self.check(unsafe { ffi::sqlite3_busy_timeout(self.raw, ms) })
    }

    pub fn in_transaction(&self) -> bool {
        // SAFETY: the handle is open.
        unsafe { ffi::sqlite3_get_autocommit(self.raw) == 0 }
    }

    /// 里面的语句总共超过 `limit` 就中断，返回 `SQLITE_INTERRUPT`。
    pub fn bounded<T>(&self, limit: Duration, work: impl FnOnce(&Db) -> Result<T, DbError>) -> Result<T, DbError> {
        self.bounded_until(Instant::now() + limit, work)
    }

    fn deadline_ptr(&self) -> *mut c_void {
        (&raw const self.deadline).cast_mut().cast()
    }

    unsafe extern "system" fn wait_busy(end: *mut c_void, _: c_int) -> c_int {
        // SAFETY: SQLite calls back synchronously while the connection is borrowed.
        let end = unsafe { &*end.cast::<Cell<Option<Instant>>>() };
        let Some(end) = end.get() else { return 0 };
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return 0;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
        c_int::from(Instant::now() < end)
    }

    pub(super) fn bounded_until<T>(&self, end: Instant, work: impl FnOnce(&Db) -> Result<T, DbError>) -> Result<T, DbError> {
        unsafe extern "system" fn late(end: *mut c_void) -> c_int {
            // SAFETY: SQLite calls back synchronously while the connection is borrowed.
            let end = unsafe { &*end.cast::<Cell<Option<Instant>>>() };
            c_int::from(end.get().is_some_and(|end| Instant::now() >= end))
        }
        struct Clear<'a>(&'a Db, Option<Instant>);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                self.0.deadline.set(self.1);
                if self.1.is_none() {
                    // SAFETY: The handle is open. A null callback removes the handler.
                    unsafe { ffi::sqlite3_progress_handler(self.0.raw, 0, None, ptr::null_mut()) };
                    if self.0.read_only {
                        // SAFETY: On this open handle, SQLite clears the callback before returning.
                        let code = unsafe { ffi::sqlite3_busy_handler(self.0.raw, None, ptr::null_mut()) };
                        if code != 0 {
                            log::warn!("取消数据库读取等待回调失败，SQLite 错误码 {code}");
                        }
                    }
                }
            }
        }
        let previous = self.deadline.get();
        let end = previous.map_or(end, |old| old.min(end));
        if Instant::now() >= end {
            return Err(DbError::read_timeout());
        }
        self.deadline.set(Some(end));
        let _clear = Clear(self, previous);
        if previous.is_none() {
            let deadline = self.deadline_ptr();
            // SAFETY: The handle is open and Clear removes both callbacks before the borrow ends.
            unsafe { ffi::sqlite3_progress_handler(self.raw, STEPS_PER_CHECK, Some(late), deadline) };
            if self.read_only {
                self.check(unsafe { ffi::sqlite3_busy_handler(self.raw, Some(Self::wait_busy), deadline) })?;
            }
        }
        work(self)
    }

    /// 上一条写语句改了几行。
    pub fn changes(&self) -> i32 {
        // SAFETY: the handle is open.
        unsafe { ffi::sqlite3_changes(self.raw) }
    }

    /// 出错就整个回滚。
    pub fn transaction<T>(&self, work: impl FnOnce(&Tx<'_>) -> Result<T, DbError>) -> Result<T, DbError> {
        self.transact("BEGIN IMMEDIATE", work)
    }

    pub fn snapshot<T>(&self, work: impl FnOnce(&Db) -> Result<T, DbError>) -> Result<T, DbError> {
        self.transact("BEGIN", |tx| work(tx))
    }

    fn transact<T>(&self, begin: &str, work: impl FnOnce(&Tx<'_>) -> Result<T, DbError>) -> Result<T, DbError> {
        self.exec(begin)?;
        let result = work(&Tx(self)).and_then(|value| self.exec("COMMIT").map(|()| value));
        result.map_err(|mut error| {
            // 磁盘满这类错误，SQLite 自己已经回滚了。
            if self.in_transaction()
                && let Err(e) = self.exec("ROLLBACK")
            {
                error.message = Said::new("error.db.rollback").with("why", error.message).with("then", e.message);
            }
            error
        })
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        self.forget();
        // SAFETY: the handle is ours and closed once; close_v2 accepts null.
        unsafe { ffi::sqlite3_close_v2(self.raw) };
    }
}

/// 一个打开的事务。插件的 `record` 只拿得到它。
pub struct Tx<'a>(&'a Db);

impl std::ops::Deref for Tx<'_> {
    type Target = Db;

    fn deref(&self) -> &Db {
        self.0
    }
}

pub struct Stmt<'a> {
    raw: *mut c_void,
    db: &'a Db,
    /// 用完留着时是它的原文。
    keep: Option<Box<str>>,
}

impl Stmt<'_> {
    /// `at` 从 1 开始。值会被复制。
    pub fn bind(&mut self, at: i32, value: Value<'_>) -> Result<(), DbError> {
        let len = |n: usize| c_int::try_from(n).map_err(|_| DbError { code: TOO_BIG, message: Said::new("error.db.big") });
        // SAFETY: the statement is live; SQLite copies text and blobs before returning (TRANSIENT).
        let code = unsafe {
            match value {
                Value::Null => ffi::sqlite3_bind_null(self.raw, at),
                Value::Int(v) => ffi::sqlite3_bind_int64(self.raw, at, v),
                Value::Real(v) => ffi::sqlite3_bind_double(self.raw, at, v),
                Value::Text(v) => ffi::sqlite3_bind_text(self.raw, at, v.as_ptr(), len(v.len())?, TRANSIENT),
                Value::Blob(v) => ffi::sqlite3_bind_blob(self.raw, at, v.as_ptr(), len(v.len())?, TRANSIENT),
            }
        };
        self.db.check(code)
    }

    /// 有下一行时返回 true。
    pub fn step(&mut self) -> Result<bool, DbError> {
        // SAFETY: the statement is live.
        match unsafe { ffi::sqlite3_step(self.raw) } {
            ROW => Ok(true),
            DONE => Ok(false),
            code => Err(self.db.error(code)),
        }
    }

    pub fn bind_all(&mut self, values: &[Value<'_>]) -> Result<(), DbError> {
        for (at, value) in (1..).zip(values) {
            self.bind(at, *value)?;
        }
        Ok(())
    }

    /// 绑定全部参数，执行到底，再复位，供反复使用的写语句。
    pub fn run(&mut self, values: &[Value<'_>]) -> Result<(), DbError> {
        self.bind_all(values)?;
        let stepped = self.step();
        self.reset();
        stepped.map(|_| ())
    }

    pub fn reset(&mut self) {
        // SAFETY: the statement is live. reset repeats the error that step already returned.
        unsafe { ffi::sqlite3_reset(self.raw) };
    }

    /// 不是整数时为 0。
    pub fn int(&self, at: i32) -> i64 {
        if let Value::Int(v) = self.column(at) { v } else { 0 }
    }

    pub fn is_null(&self, at: i32) -> bool {
        self.column(at) == Value::Null
    }

    /// 不是文字时为空串。
    pub fn text(&self, at: i32) -> String {
        if let Value::Text(v) = self.column(at) { v.to_owned() } else { String::new() }
    }

    pub fn columns(&self) -> i32 {
        // SAFETY: the statement is live.
        unsafe { ffi::sqlite3_column_count(self.raw) }
    }

    /// 当前行的第 `at` 列，从 0 开始。下一次 `step` 之前有效。
    pub fn column(&self, at: i32) -> Value<'_> {
        // SAFETY: the statement is live, and the borrow of `self` keeps step and reset from freeing the row.
        unsafe {
            let bytes = || {
                let data = ffi::sqlite3_column_blob(self.raw, at);
                let len = ffi::sqlite3_column_bytes(self.raw, at) as usize;
                if data.is_null() { &[][..] } else { std::slice::from_raw_parts(data, len) }
            };
            match ffi::sqlite3_column_type(self.raw, at) {
                1 => Value::Int(ffi::sqlite3_column_int64(self.raw, at)),
                2 => Value::Real(ffi::sqlite3_column_double(self.raw, at)),
                3 => std::str::from_utf8(bytes()).map_or_else(|_| Value::Blob(bytes()), Value::Text),
                4 => Value::Blob(bytes()),
                _ => Value::Null,
            }
        }
    }
}

impl Drop for Stmt<'_> {
    fn drop(&mut self) {
        let Some(sql) = self.keep.take() else {
            // SAFETY: the statement is ours and finalized once. finalize repeats the error that step already returned.
            unsafe { ffi::sqlite3_finalize(self.raw) };
            return;
        };
        self.reset();
        // SAFETY: the statement is live. 绑着的正文可能很大，不留着。
        unsafe { ffi::sqlite3_clear_bindings(self.raw) };
        if self.db.kept.borrow().len() >= MAX_KEPT {
            self.db.forget();
        }
        if let Some(twin) = self.db.kept.borrow_mut().insert(sql, self.raw) {
            // 同一句同时用了两份，只留一份。
            // SAFETY: `twin` came out of the map, so nobody else has it.
            unsafe { ffi::sqlite3_finalize(twin) };
        }
    }
}
