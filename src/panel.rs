//! 托盘面板的数据：在进程内直接读，不走 HTTP。面板开着时才有任务在跑，收起就停。
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast::error::RecvError, watch};
use tokio::task::spawn_blocking;
use tokio::time::MissedTickBehavior;

use crate::sqlite::{Db, DbError, Value};
use crate::types::{AccountStatus, RequestFilter, UsageBy};
use crate::{App, now_ms};

const TICK: Duration = Duration::from_millis(500);
/// 每隔多少个 `TICK` 问一次防降智插件，合 10 秒。
const GUARD_EVERY: u32 = 20;
const RECENT: usize = 5;
const ATTENTION: usize = 3;
/// 额度用掉这么多就提醒，千分之几。
const NEARLY_USED: u16 = 900;

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Panel {
    /// 出错时的原因。空串表示正常。
    pub problem: String,
    /// 今天（本机时区）的花费，美元。没有一笔算得出价钱时为空。
    pub cost: Option<f64>,
    pub requests: u64,
    pub errors: u64,
    pub tokens: u64,
    /// 输入里有多少来自缓存，千分之几。没有输入时为空。
    pub cached_permille: Option<u64>,
    /// 正在处理请求的渠道。
    pub running: Vec<String>,
    pub attention: Vec<Attention>,
    /// 新的在前。
    pub recent: Vec<Recent>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Attention {
    pub account: String,
    pub why: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Recent {
    pub id: u64,
    pub client: String,
    pub channel: String,
    pub model: String,
    pub cost: Option<f64>,
    pub duration_ms: u32,
    pub ok: bool,
}

/// 不用查数据库就能知道的那部分。
#[derive(Clone, Default, PartialEq)]
struct Live {
    problem: String,
    running: Vec<String>,
    attention: Vec<Attention>,
}

/// 确认降智的账号编号，和 `GET /api/guard` 同一份数据。插件没开时为空。
async fn degraded(app: &App) -> Result<Vec<u32>, String> {
    let plugins = app.snapshot().plugins.clone();
    if !plugins.listed().iter().any(|p| p.id == "codex-guard" && p.enabled && p.stopped.is_empty()) {
        return Ok(Vec::new());
    }
    let all = plugins.action("codex-guard", "list", "{}").await?;
    let items = all["items"].as_array().ok_or("防降智插件没有给出账号列表")?;
    let bad = items.iter().filter(|one| one["state"] == "degraded");
    Ok(bad.filter_map(|one| one["account_id"].as_u64()?.try_into().ok()).collect())
}

/// O(账号数)。`degraded` 只有几个。
fn live(app: &App, degraded: &[u32]) -> Live {
    let banners = app.notices.list();
    let problem = banners.into_iter().find(|b| b.level == "error").map(|b| b.message_zh).unwrap_or_default();
    let now = now_ms();
    let mut running = Vec::new();
    let mut attention = Vec::new();
    for channel in app.config().channels.iter().filter(|c| c.enabled) {
        let accounts = app.pool.views(channel.id);
        if accounts.iter().any(|a| a.inflight > 0) {
            running.push(channel.name.clone());
        }
        for account in accounts {
            let fullest = account.windows.iter().filter(|w| w.reset_at_ms == 0 || w.reset_at_ms > now);
            let fullest = fullest.max_by_key(|w| w.used_permille).filter(|w| w.used_permille >= NEARLY_USED);
            let (rank, why) = match (&account.status, fullest) {
                (AccountStatus::Disabled, _) => continue,
                (AccountStatus::NeedsLogin { .. }, _) => (0, "要重新登录".to_owned()),
                (AccountStatus::Restricted { reason }, _) => (1, format!("被上游限制：{reason}")),
                _ if degraded.contains(&account.id) => (2, "Codex 降智，先用别的账号".to_owned()),
                (_, Some(w)) => (3, format!("{} 额度已用 {}%", w.label, w.used_permille / 10)),
                _ => continue,
            };
            attention.push((rank, Attention { account: format!("{} · {}", channel.name, account.label), why }));
        }
    }
    attention.sort_by_key(|(rank, _)| *rank);
    let attention = attention.into_iter().take(ATTENTION).map(|(_, one)| one).collect();
    Live { problem, running, attention }
}

/// 一笔都没算出价钱时为空，不显示成 0。
fn dollars(db: &Db, sql: &str, values: &[Value<'_>]) -> Result<Option<f64>, DbError> {
    let rows = db.rows(sql, values, |r| (r.int(0), r.int(1)))?;
    Ok(rows.first().filter(|(priced, _)| *priced > 0).map(|(_, nano)| *nano as f64 / 1e9))
}

/// 今天的汇总和最近几条。O(今天的小时汇总行数)。
fn read(app: &App, live: Live) -> Result<Panel, DbError> {
    let now = now_ms();
    let store = &app.store;
    let midnight = "SELECT CAST(strftime('%s', 'now', 'localtime', 'start of day', 'utc') AS INTEGER) * 1000";
    let from = store.read(|db| db.int(midnight, &[]))?;
    let mut panel =
        Panel { problem: live.problem, running: live.running, attention: live.attention, ..Panel::default() };
    let (mut input, mut cached) = (0, 0);
    for row in store.usage(UsageBy::Hour, from, now)? {
        panel.requests += row.requests;
        panel.errors += row.errors;
        cached += row.usage.cache_read;
        input += row.usage.input + row.usage.cache_read + row.usage.cache_write;
        panel.tokens += row.usage.input + row.usage.cache_read + row.usage.cache_write + row.usage.output;
    }
    panel.cached_permille = (cached * 1000).checked_div(input);
    let filter = RequestFilter {
        limit: RECENT,
        before: None,
        channel: None,
        account: None,
        client: None,
        model: None,
        outcome: None,
    };
    let recent = store.list(&filter)?;
    let priced = app.snapshot().plugins.listed().iter().any(|p| p.id == "ft-cost" && p.enabled && p.stopped.is_empty());
    store.read(|db| {
        let priced = priced && db.int("SELECT count(*) FROM sqlite_master WHERE name = 'ft_cost_hourly'", &[])? > 0;
        if priced {
            let sql = "SELECT sum(n) - sum(n_unpriced) - sum(n_unknown), sum(cost_nano) FROM ft_cost_hourly
                WHERE hour >= ?1 / 3600000";
            panel.cost = dollars(db, sql, &[Value::Int(from)])?;
        }
        for r in recent {
            let id = Value::Int(r.id as i64);
            let sql = "SELECT sum(state NOT IN (2, 3)), sum(cost_nano) FROM ft_cost
                WHERE time_ms = (?1 >> 10) AND request_id = ?1";
            let cost = if priced { dollars(db, sql, &[id])? } else { None };
            let client = db.rows("SELECT client FROM request WHERE id = ?1", &[id], |row| row.text(0))?;
            let client = client.into_iter().next().filter(|c| !c.is_empty()).unwrap_or(r.plugin);
            panel.recent.push(Recent {
                id: r.id,
                client: if client.is_empty() { "网关".into() } else { client },
                channel: if r.channel.is_empty() { "没有选出渠道".into() } else { r.channel },
                model: r.model,
                cost,
                duration_ms: r.duration_ms,
                ok: r.error.is_empty() && !r.aborted && (200..400).contains(&r.status),
            });
        }
        Ok(())
    })?;
    Ok(panel)
}

/// 有变化才查一次数据库，一秒最多两次。接收端没了就结束。
pub(crate) async fn feed(app: Arc<App>, out: watch::Sender<Option<Arc<Panel>>>) {
    let mut written = app.store.live();
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut shown = None;
    let mut fresh = true;
    let (mut ticks, mut dull, mut unread) = (0u32, Vec::new(), String::new());
    loop {
        tokio::select! {
            () = out.closed() => return,
            request = written.recv() => match request {
                Ok(_) | Err(RecvError::Lagged(_)) => fresh = true,
                Err(RecvError::Closed) => return,
            },
            _ = tick.tick() => {
                if ticks.is_multiple_of(GUARD_EVERY) {
                    match degraded(&app).await {
                        Ok(found) => (dull, unread) = (found, String::new()),
                        // 留着上次的结果。同一个原因只记一次。
                        Err(why) if why != unread => {
                            log::warn!("托盘面板读不出降智状态：{why}");
                            unread = why;
                        }
                        Err(_) => {}
                    }
                }
                ticks = ticks.wrapping_add(1);
                let now = live(&app, &dull);
                if !fresh && shown.as_ref() == Some(&now) {
                    continue;
                }
                fresh = false;
                shown = Some(now.clone());
                let (reader, kept) = (app.clone(), now.clone());
                let failed = |why: String| Panel {
                    problem: format!("读不出今天的数据：{why}"),
                    running: kept.running.clone(),
                    attention: kept.attention.clone(),
                    ..Panel::default()
                };
                let panel = match spawn_blocking(move || read(&reader, now)).await {
                    Ok(Ok(panel)) => panel,
                    Ok(Err(e)) => failed(e.message),
                    Err(e) => failed(e.to_string()),
                };
                if out.send(Some(Arc::new(panel))).is_err() {
                    return;
                }
            }
        }
    }
}
