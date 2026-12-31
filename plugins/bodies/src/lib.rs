//! 保存失败请求的正文和上游的错误正文。
//!
//! 主程序只在提交前失败时交出正文，已脱敏，已截到 1 MiB（请求正文省掉中间）。这里算哈希、压缩、写表，都在写线程上，
//! 成功的请求没有开销。相同的正文按整体哈希只存一份，重试风暴不会把库撑大。
//! 过期由主程序按 `time_ms` 清理。要提前删的行改写成时间为 0 的空行，内容当场没有，行随下次清理消失。
use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use elaina_plugin::{Host, Live, Out, Plugin, RecordView, TaskView, Value, hook, outcome, plugin, task, xpress};
use serde_json::{Value as Json, json};

const TRUNCATED: i64 = 1;
const UNPACKED: i64 = 2;
/// 短的不压缩，界面能直接显示。
const SMALL: usize = 1024;
/// 一小时内存过的同一份不再重写。
const FRESH_MS: i64 = 3_600_000;
/// 一次至多删这么多份，剩下的下一分钟再删。
const PAGE: i64 = 5000;

struct Bodies {
    host: Host,
    max_bytes: Live<i64>,
    /// 上次检查大小以后写过东西。
    grown: AtomicBool,
}

/// 从库里读出的一份正文。
struct Saved {
    kind: i64,
    raw_len: i64,
    state: i64,
    text: Result<String, String>,
}

fn settings(text: &str) -> Result<i64, String> {
    let all: Json = serde_json::from_str(text).map_err(|e| elaina_plugin::said!("settings_bad", detail = e.to_string()).to_string())?;
    Ok(all["max_mb"].as_i64().ok_or(elaina_plugin::said!("setting_missing").to_string())? << 20)
}

/// 界面给的请求编号，数字或文字都行。空的参数返回 0。
fn wanted(args: &str) -> Result<i64, String> {
    if args.trim().is_empty() {
        return Ok(0);
    }
    let all: Json = serde_json::from_str(args).map_err(|e| elaina_plugin::said!("args_bad", detail = e.to_string()).to_string())?;
    let id = &all["request"];
    if all.is_null() || id.is_null() {
        return Ok(0);
    }
    id.as_i64().or_else(|| id.as_str()?.parse().ok()).ok_or_else(|| elaina_plugin::said!("request_missing").to_string())
}

fn unpack(data: &Value<'_>, raw_len: i64) -> Result<String, String> {
    match data {
        Value::Text(text) => Ok(text.text().unwrap_or_default().to_owned()),
        Value::Blob(packed) => {
            let room = usize::try_from(raw_len).unwrap_or(0);
            let raw = xpress::unpack(packed.bytes().unwrap_or_default(), room).map_err(|e| elaina_plugin::said!("unzip_failed", detail = e.to_string()).to_string())?;
            Ok(String::from_utf8_lossy(&raw).into_owned())
        }
        _ => Err(elaina_plugin::said!("deleted").to_string()),
    }
}

impl Bodies {
    /// 时间 O(正文长度)。压缩后不更小就存原文。
    fn save(&self, time_ms: i64, text: &str, truncated: bool, out: &Out) -> Result<i64, String> {
        let mut hasher = DefaultHasher::new();
        hasher.write(text.as_bytes());
        let hash = hasher.finish().cast_signed();
        let mut have = false;
        self.host.select(
            "SELECT 1 FROM ft_bodies WHERE hash = ?1 AND time_ms > ?2 AND data IS NOT NULL",
            &[hash.into(), (time_ms - FRESH_MS).into()],
            |_| have = true,
        )?;
        if have {
            return Ok(hash);
        }
        let mut state = if truncated { TRUNCATED } else { 0 };
        let packed = if text.len() < SMALL { Ok(None) } else { xpress::pack(text.as_bytes()) };
        let packed = packed.unwrap_or_else(|e| {
            self.host.note(2, &elaina_plugin::said!("zip_failed", detail = e.to_string()).to_string());
            state |= UNPACKED;
            None
        });
        let data = packed.as_deref().map_or(Value::Text(text.into()), |p| Value::Blob(elaina_plugin::Str::new(p)));
        out.row("", &[hash.into(), time_ms.into(), (text.len() as u64).into(), state.into(), data]);
        self.grown.store(true, Relaxed);
        Ok(hash)
    }

    /// 删掉查出来的这些，返回份数。
    fn erase(&self, sql: &str, args: &[Value<'_>], out: &Out) -> Result<u64, String> {
        let mut gone = 0;
        self.host.select(sql, args, |row| {
            if let Some(hash) = row.first() {
                out.row("", &[*hash, 0_i64.into(), 0_i64.into(), 0_i64.into(), Value::Null]);
                gone += 1;
            }
        })?;
        Ok(gone)
    }

    /// 从新到旧累加，超出上限的都删。
    fn shrink(&self, out: &Out) -> Result<(), String> {
        let sql = "SELECT hash FROM (SELECT hash, sum(length(data)) OVER (ORDER BY time_ms DESC, hash) AS total
            FROM ft_bodies WHERE data IS NOT NULL) WHERE total > ?1 LIMIT ?2";
        let gone = self.erase(sql, &[(*self.max_bytes.get()).into(), PAGE.into()], out)?;
        if gone > 0 {
            self.grown.store(true, Relaxed);
            self.host.note(0, &elaina_plugin::said!("trimmed", gone = gone).to_string());
        }
        Ok(())
    }

    fn show(&self, args: &str) -> Result<Json, String> {
        let mut request = wanted(args)?;
        if request == 0 {
            let latest = "SELECT request_id FROM ft_bodies_ref ORDER BY time_ms DESC, request_id DESC LIMIT 1";
            self.host.select(latest, &[], |row| request = row.first().and_then(Value::int).unwrap_or(0))?;
        }
        let sql =
            "SELECT r.kind, b.raw_len, b.state, b.data FROM ft_bodies_ref r LEFT JOIN ft_bodies b ON b.hash = r.hash
            WHERE r.time_ms = (?1 >> 10) AND r.request_id = ?1 ORDER BY r.kind";
        let mut all = Vec::new();
        self.host.select(sql, &[request.into()], |row| {
            let int = |at: usize| row.get(at).and_then(Value::int).unwrap_or(0);
            let text = row.get(3).map_or(Err(elaina_plugin::said!("column_missing").to_string()), |data| unpack(data, int(1)));
            all.push(Saved { kind: int(0), raw_len: int(1), state: int(2), text });
        })?;
        let item = |s: Saved| {
            let (text, error) = s.text.map_or_else(|e| (Json::Null, e.into()), |t| (t.into(), Json::Null));
            let kind = if s.kind == 0 { "request" } else { "error" };
            json!({ "kind": kind, "raw_len": s.raw_len, "truncated": s.state & TRUNCATED != 0, "text": text, "error": error })
        };
        Ok(json!({ "request": request.to_string(), "items": all.into_iter().map(item).collect::<Vec<_>>() }))
    }

    fn clear(&self, out: &Out) -> Result<Json, String> {
        // 一次查询至多一万行，按哈希翻页。
        let page = "SELECT hash FROM ft_bodies WHERE data IS NOT NULL AND hash > ?1 ORDER BY hash LIMIT ?2";
        let last = "SELECT max(hash) FROM (SELECT hash FROM ft_bodies WHERE data IS NOT NULL AND hash > ?1 ORDER BY hash LIMIT ?2)";
        let (mut from, mut gone) = (i64::MIN, 0);
        loop {
            let args = [from.into(), PAGE.into()];
            gone += self.erase(page, &args, out)?;
            let mut to = None;
            self.host.select(last, &args, |row| to = row.first().and_then(Value::int))?;
            let Some(to) = to else { break };
            from = to;
        }
        Ok(json!({ "deleted": gone }))
    }
}

impl Plugin for Bodies {
    const HOOKS: u32 = hook::RECORD | hook::TASK;
    type Convert = ();

    fn create(host: Host, text: &str) -> Result<Self, String> {
        // 上次退出前可能已经超了，启动后先查一次。
        Ok(Bodies { host, max_bytes: Live::new(settings(text)?), grown: AtomicBool::new(true) })
    }

    fn configure(&self, text: &str) -> Result<(), String> {
        self.max_bytes.set(settings(text)?);
        self.grown.store(true, Relaxed);
        Ok(())
    }

    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        if view.outcome == outcome::OK || view.detail_lost > 0 {
            return Ok(());
        }
        for (kind, body) in [(0_u8, view.request_body), (1, view.error_body)] {
            if let Some(text) = body.text().filter(|t| !t.is_empty()) {
                // 主程序省掉请求正文的中间时插一个 U+001E 开头的标记；错误正文只留开头，末尾加省略号。
                let truncated = if kind == 0 { text.contains("\u{1e}…") } else { text.ends_with('…') };
                let hash = self.save(view.time_ms, text, truncated, out)?;
                out.row("ref", &[(view.request.id >> 10).into(), view.request.id.into(), kind.into(), hash.into()]);
            }
        }
        Ok(())
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        match (view.kind, view.name.text().unwrap_or_default()) {
            (task::TICK, _) if self.grown.swap(false, Relaxed) => {
                self.shrink(out).inspect_err(|_| self.grown.store(true, Relaxed))
            }
            (task::ACTION, "show") => {
                // 参数写错不算插件出错。
                let answer = self.show(view.data.text().unwrap_or_default());
                out.result(&answer.unwrap_or_else(|why| json!({ "error": why })).to_string());
                Ok(())
            }
            (task::ACTION, "clear") => {
                out.result(&self.clear(out)?.to_string());
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

plugin!(Bodies);
