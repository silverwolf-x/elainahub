//! 定期读余额，和同期估算的花费比较。读余额走主程序的代发，结算在下一次定时调用里做。
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

use elaina_plugin::{Host, Live, Out, Plugin, RecordView, TaskView, Value, hook, plugin, task};
use serde_json::{Value as Json, json};

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 1440 * MINUTE_MS;
/// 读到余额后等这么久再结算，让同期的请求都写进日志。
const SETTLE_MS: i64 = 2 * MINUTE_MS;
/// 上游的扣费会迟到。区间开始前这么久之内有请求，就不算“没有请求”。
const LATE_MS: i64 = 5 * MINUTE_MS;
/// 代发至多 120 秒，超过这么久就是程序中途退出了。
const LOST_MS: i64 = 10 * MINUTE_MS;
/// 余额的舍入误差。
const CENT: f64 = 0.01;
/// 一段流量之后还要读几次：一次算账，再一次看流量停了以后还扣不扣。
const READS: u8 = 2;
/// DeepSeek 的形状，和 sub2api 的形状。
const PATHS: [&str; 2] = ["/user/balance", "/v1/usage"];

struct Settings {
    every_ms: i64,
    idle_ms: i64,
    per_day: i64,
    rates: HashMap<String, f64>,
}

fn settings(text: &str) -> Result<Settings, String> {
    let all: Json = serde_json::from_str(text).map_err(|e| elaina_plugin::said!("settings_bad", detail = e.to_string()).to_string())?;
    let int = |key: &str| all[key].as_i64().ok_or_else(|| elaina_plugin::said!("setting_missing", key = key).to_string());
    let mut rates = HashMap::from([("USD".to_owned(), 1.0)]);
    for (name, value) in all["rates"].as_object().into_iter().flatten() {
        let rate = amount(value).filter(|rate| *rate > 0.0);
        rates.insert(name.trim().to_uppercase(), rate.ok_or_else(|| elaina_plugin::said!("rate_bad", currency = name).to_string())?);
    }
    let minutes = int("every_min")? * MINUTE_MS;
    Ok(Settings { every_ms: minutes, idle_ms: int("idle_hours")? * 60 * MINUTE_MS, per_day: int("per_day")?, rates })
}

fn amount(value: &Json) -> Option<f64> {
    let number = value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())?;
    number.is_finite().then_some(number)
}

/// 余额和币种。小于 0 是不限额。`before` 是上次的币种，有几个币种时接着读同一个。
fn balance(body: &str, before: &str) -> Option<(f64, String)> {
    let body: Json = serde_json::from_str(body).ok()?;
    if let Some(all) = body["balance_infos"].as_array() {
        let all = all.iter().filter_map(|one| {
            Some((amount(&one["total_balance"])?, one["currency"].as_str().unwrap_or("USD").to_uppercase()))
        });
        let all: Vec<_> = all.collect();
        let same = all.iter().find(|(_, currency)| currency == before);
        return same.or_else(|| all.iter().find(|(left, _)| *left > 0.0)).or(all.first()).cloned();
    }
    let left = amount(body.get("remaining").or_else(|| body.get("balance"))?)?;
    Some((left, body["unit"].as_str().unwrap_or("USD").to_uppercase()))
}

/// 一个账号。
#[derive(Clone, Copy)]
struct Place {
    channel: u32,
    account: u32,
}

/// 一次查询，写成表里的一行。
#[derive(Clone, Default)]
struct Reading {
    time: i64,
    account: i64,
    channel: i64,
    state: String,
    sent: i64,
    path: i64,
    balance: Option<f64>,
    currency: String,
    note: String,
    /// 和上一次比，余额少了多少。
    lost: Option<f64>,
    lost_usd: Option<f64>,
    spent: Option<Spent>,
}

/// 一段时间里的尝试。
#[derive(Clone, Copy, Default)]
struct Spent {
    est_nano: i64,
    n: i64,
    blind: i64,
}

impl Reading {
    const COLUMNS: &str = "time_ms, account_id, channel_id, state, sent, path, balance, currency, note";

    fn of(row: &[Value<'_>]) -> Reading {
        let int = |at: usize| row.get(at).and_then(Value::int).unwrap_or(0);
        let text = |at: usize| row.get(at).and_then(Value::text).unwrap_or_default().to_owned();
        Reading {
            time: int(0),
            account: int(1),
            channel: int(2),
            state: text(3),
            sent: int(4),
            path: int(5),
            balance: row.get(6).and_then(Value::real),
            currency: text(7),
            note: text(8),
            ..Reading::default()
        }
    }

    fn save(&self, out: &Out) {
        let row = [
            self.time.into(),
            self.account.into(),
            self.channel.into(),
            self.state.as_str().into(),
            self.sent.into(),
            self.path.into(),
            self.balance.into(),
            self.currency.as_str().into(),
            self.note.as_str().into(),
            self.lost.into(),
            self.lost_usd.into(),
            self.spent.map(|s| s.est_nano).into(),
            self.spent.map(|s| s.n).into(),
            self.spent.map(|s| s.blind).into(),
        ];
        out.row("", &row);
    }
}

struct Bill {
    host: Host,
    settings: Live<Settings>,
    /// 有过成功请求的账号，还要读几次余额。
    owed: Mutex<HashMap<u32, u8>>,
    /// 到了每天的上限，已经说过一次。
    capped: AtomicBool,
}

impl Bill {
    fn owed(&self) -> MutexGuard<'_, HashMap<u32, u8>> {
        self.owed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn readings(&self, rest: &str, args: &[Value<'_>]) -> Result<Vec<Reading>, String> {
        let mut all = Vec::new();
        let sql = format!("SELECT {} FROM ft_bill_check {rest}", Reading::COLUMNS);
        self.host.select(&sql, args, |row| all.push(Reading::of(row)))?;
        Ok(all)
    }

    fn number(&self, sql: &str, args: &[Value<'_>]) -> Result<i64, String> {
        let mut found = 0;
        self.host.select(sql, args, |row| found = row.first().and_then(Value::int).unwrap_or(0))?;
        Ok(found)
    }

    /// 24 小时内还能发几个请求。
    fn room(&self, now: i64, out: &Out) -> Result<i64, String> {
        // 比现在还晚的是钟走快时写的，不算。
        let sql = "SELECT sum(sent) FROM ft_bill_check WHERE time_ms > ?1 AND time_ms <= ?2";
        let sent = self.number(sql, &[(now - DAY_MS).into(), now.into()])?;
        let most = self.settings.get().per_day;
        let full = sent >= most;
        if !self.capped.swap(full, Relaxed) && full {
            out.error(&elaina_plugin::said!("limit_reached", sent = sent, most = most).to_string());
        }
        Ok(most - sent)
    }

    /// 这个账号最近一次查询。
    fn last(&self, account: u32, before: i64) -> Result<Option<Reading>, String> {
        let rest = "WHERE account_id = ?1 AND time_ms < ?2 ORDER BY time_ms DESC LIMIT 1";
        Ok(self.readings(rest, &[account.into(), before.into()])?.pop())
    }

    /// 发出一次查询：先记一行，再发。
    fn ask(reading: &Reading, out: &Out) {
        let path = PATHS[usize::from(reading.path == 1)];
        reading.save(out);
        let request =
            json!({ "channel": reading.channel, "account": reading.account, "model": "", "path": path, "body": null });
        out.send(&reading.time.to_string(), &request.to_string());
    }

    fn start(place: Place, last: Option<&Reading>, now: i64, out: &Out) {
        // 上次读成功的地址接着用。
        let path = last.filter(|l| l.balance.is_some()).map_or(0, |l| l.path);
        let currency = last.map(|l| l.currency.clone()).unwrap_or_default();
        let (account, channel) = (place.account.into(), place.channel.into());
        let state = "sent".into();
        Bill::ask(&Reading { time: now, account, channel, state, sent: 1, path, currency, ..Reading::default() }, out);
    }

    /// 能读余额的账号：启用的、用密钥的。
    fn places(&self) -> Result<Vec<Place>, String> {
        let text = self.host.channels()?;
        let all: Json = serde_json::from_str(&text).map_err(|e| elaina_plugin::said!("channels_bad", detail = e.to_string()).to_string())?;
        let id = |one: &Json| one["id"].as_u64().and_then(|id| u32::try_from(id).ok());
        let mut places = Vec::new();
        for channel in all.as_array().into_iter().flatten().filter(|c| c["enabled"] == true) {
            for account in channel["accounts"].as_array().into_iter().flatten() {
                if account["enabled"] == true
                    && account["kind"] == "api_key"
                    && let (Some(channel), Some(account)) = (id(channel), id(account))
                {
                    places.push(Place { channel, account });
                }
            }
        }
        Ok(places)
    }

    /// 给到时间的账号发查询。O(账号数)，每个账号一次按主键倒着走的查询。
    fn poll(&self, now: i64, out: &Out) -> Result<(), String> {
        let settings = self.settings.get();
        let mut room = None;
        for place in self.places()? {
            let owed = self.owed().get(&place.account).copied().unwrap_or(0);
            if owed == 0 && settings.idle_ms == 0 {
                continue;
            }
            let last = self.last(place.account, now)?;
            let age = last.as_ref().map_or(i64::MAX, |l| now - l.time);
            // 没有余额可读的，一天再试一次。
            let hopeless = last.as_ref().is_some_and(|l| matches!(l.state.as_str(), "none" | "unlimited"));
            let every = if hopeless { DAY_MS } else { settings.every_ms };
            let idle = settings.idle_ms > 0 && age >= settings.idle_ms;
            if age < every || owed == 0 && !idle {
                continue;
            }
            let left = match room {
                Some(left) => left,
                None => self.room(now, out)?,
            };
            if left <= 0 {
                return Ok(());
            }
            room = Some(left - 1);
            Bill::start(place, last.as_ref(), now, out);
            if let Some(owed) = self.owed().get_mut(&place.account) {
                *owed = owed.saturating_sub(1);
            }
        }
        Ok(())
    }

    /// 收到余额，或者知道为什么没有。
    fn reply(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        let time: i64 = view.name.text().and_then(|t| t.parse().ok()).ok_or(elaina_plugin::said!("tag_bad").to_string())?;
        let rest = "WHERE time_ms = ?1 AND account_id = ?2 AND state = 'sent'";
        let Some(mut reading) = self.readings(rest, &[time.into(), view.account.into()])?.pop() else {
            return Err(elaina_plugin::said!("reply_unknown").to_string());
        };
        let body = view.data.text().unwrap_or_default();
        let found = if view.status == 200 { balance(body, &reading.currency) } else { None };
        if let Some((left, currency)) = found {
            reading.state = if left < 0.0 { "unlimited".into() } else { "new".into() };
            reading.balance = (left >= 0.0).then_some(left);
            reading.currency = currency;
            // 第一个地址没有读到时留下的话，不再有用。
            reading.note.clear();
            reading.save(out);
            return Ok(());
        }
        // 0 是没连上，401、403、429 和 5xx 说明接口在，只是这次没读到。
        let broken = matches!(view.status, 0 | 401 | 403 | 429 | 500..);
        let knew = self.last(view.account, time)?.is_some_and(|l| l.path == reading.path && l.balance.is_some());
        let short: String = body.trim().chars().take(200).collect();
        reading.note = match view.status {
            0 => short.clone(),
            200 => elaina_plugin::said!("no_balance", path = PATHS[usize::from(reading.path == 1)], short = short).to_string(),
            status => elaina_plugin::said!("status_reply", path = PATHS[usize::from(reading.path == 1)], status = status, short = short).to_string(),
        };
        let untried = !knew && view.status != 0 && reading.sent == 1;
        if untried && self.room(view.now_ms, out)? > 0 {
            reading.path = 1 - reading.path;
            reading.sent = 2;
            Bill::ask(&reading, out);
            return Ok(());
        }
        if untried {
            reading.note = elaina_plugin::said!("untried", detail = short).to_string();
        }
        // 两个地址都试过，才能说没有余额接口。
        reading.state = if broken || knew || untried { "failed".into() } else { "none".into() };
        reading.save(out);
        Ok(())
    }

    /// 在这段时间里结束的尝试。O(区间前一小时到区间末的尝试数)。
    fn spent(&self, account: i64, from: i64, to: i64) -> Result<Spent, String> {
        let priced = self.number("SELECT count(*) FROM sqlite_master WHERE name = 'ft_cost'", &[])? > 0;
        // ft_cost 的 state：1 用量不全，2 未定价，3 没报用量。
        let (cost, join) = if priced {
            let join = "LEFT JOIN ft_cost c ON c.time_ms = (a.request_id >> 10) AND c.request_id = a.request_id AND c.seq = a.seq";
            ("sum(c.cost_nano), sum(c.cost_nano IS NULL OR c.state IN (1, 2, 3))", join)
        } else {
            ("0, count(*)", "")
        };
        let sql = format!(
            "SELECT count(*), {cost} FROM attempt a JOIN request r ON r.id = a.request_id {join}
            WHERE a.request_id BETWEEN ?2 AND ?3 AND a.account_id = ?1 AND a.status BETWEEN 200 AND 299
            AND (a.request_id >> 10) + r.duration_ms > ?4 AND (a.request_id >> 10) + r.duration_ms <= ?5"
        );
        let args = [account.into(), ((from - 60 * MINUTE_MS) << 10).into(), (to << 10).into(), from.into(), to.into()];
        let mut spent = Spent::default();
        self.host.select(&sql, &args, |row| {
            let int = |at: usize| row.get(at).and_then(Value::int).unwrap_or(0);
            spent = Spent { n: int(0), est_nano: int(1), blind: int(2) };
        })?;
        Ok(spent)
    }

    /// 和上一次余额比。O(区间里的尝试数)。
    fn settle(&self, mut now: Reading, out: &Out) -> Result<(), String> {
        let rest = "WHERE account_id = ?1 AND time_ms < ?2 AND state <> 'sent' ORDER BY time_ms DESC LIMIT 1";
        let before = self.readings(rest, &[now.account.into(), now.time.into()])?.pop();
        let known = before.as_ref().and_then(|b| b.balance).zip(now.balance);
        let (Some(before), Some((old, new))) = (before, known) else {
            now.state = "first".into();
            now.save(out);
            return Ok(());
        };
        if before.currency != now.currency {
            now.state = "currency".into();
            now.save(out);
            return Ok(());
        }
        let lost = old - new;
        let spent = self.spent(now.account, before.time, now.time)?;
        now.lost = Some(lost);
        now.lost_usd = self.settings.get().rates.get(&now.currency).map(|rate| lost * rate);
        now.spent = Some(spent);
        now.state = if lost < -CENT / 2.0 {
            "topup".into()
        } else if lost > CENT && self.spent(now.account, before.time - LATE_MS, now.time)?.n == 0 {
            "idle".into()
        } else {
            "ok".into()
        };
        now.save(out);
        if now.state == "idle" {
            let sql = "SELECT group_concat(name, ' / ') FROM (SELECT name FROM label
                WHERE kind = 0 AND id = ?1 OR kind = 1 AND id = ?2 ORDER BY kind)";
            let mut place = String::new();
            self.host.select(sql, &[now.channel.into(), now.account.into()], |row| {
                place = row.first().and_then(Value::text).unwrap_or_default().to_owned();
            })?;
            let currency = &now.currency;
            out.notify(
                &elaina_plugin::said!("idle_title").to_string(),
                &elaina_plugin::said!("idle_body", place = place, lost = format!("{lost:.2}"), currency = currency).to_string(),
            );
        }
        Ok(())
    }

    fn tick(&self, now: i64, out: &Out) -> Result<(), String> {
        let day = now - DAY_MS;
        // 上一次还没结算时，后一次要等它。每个账号的读数从旧到新。
        for reading in self.readings("WHERE time_ms > ?1 AND state = 'new' ORDER BY time_ms", &[day.into()])? {
            if reading.time <= now - SETTLE_MS {
                self.settle(reading, out)?;
            }
        }
        for mut reading in self.readings("WHERE time_ms > ?1 AND state = 'sent'", &[day.into()])? {
            if reading.time <= now - LOST_MS {
                reading.state = "failed".into();
                reading.note = elaina_plugin::said!("reply_lost").to_string();
                reading.save(out);
            }
        }
        self.poll(now, out)
    }

    /// 用户要求现在就查。
    fn read(&self, args: &str, now: i64, out: &Out) -> Result<Json, String> {
        let args: Json = serde_json::from_str(args).map_err(|e| elaina_plugin::said!("args_bad", detail = e.to_string()).to_string())?;
        let account = args["account"].as_u64().ok_or(elaina_plugin::said!("account_unnamed").to_string())?;
        let place = self.places()?.into_iter().find(|p| u64::from(p.account) == account);
        let place = place.ok_or(elaina_plugin::said!("account_unsupported").to_string())?;
        let last = self.last(place.account, now)?;
        if last.as_ref().is_some_and(|l| now - l.time < MINUTE_MS) {
            return Err(elaina_plugin::said!("just_read").to_string());
        }
        if self.room(now, out)? <= 0 {
            return Err(elaina_plugin::said!("daily_limit").to_string());
        }
        Bill::start(place, last.as_ref(), now, out);
        Ok(json!({ "sent": true, "note": elaina_plugin::said!("sent") }))
    }
}

impl Plugin for Bill {
    const HOOKS: u32 = hook::RECORD | hook::TASK;
    type Convert = ();

    fn create(host: Host, text: &str) -> Result<Self, String> {
        Ok(Bill { host, settings: Live::new(settings(text)?), owed: Mutex::default(), capped: AtomicBool::new(false) })
    }

    fn configure(&self, text: &str) -> Result<(), String> {
        self.settings.set(settings(text)?);
        Ok(())
    }

    /// 记下哪些账号有流量。O(尝试数)。
    fn record(&self, view: &RecordView<'_>, _out: &Out) -> Result<(), String> {
        for t in view.tries.items().iter().filter(|t| (200..300).contains(&t.status)) {
            self.owed().insert(t.account, READS);
        }
        Ok(())
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        match (view.kind, view.name.text().unwrap_or_default()) {
            (task::TICK, _) => self.tick(view.now_ms, out),
            (task::REPLY, _) => self.reply(view, out),
            (task::ACTION, "read") => {
                // 查不了不算插件出错。
                let answer = self.read(view.data.text().unwrap_or_default(), view.now_ms, out);
                out.result(&answer.unwrap_or_else(|why| json!({ "error": why })).to_string());
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

plugin!(Bill);
