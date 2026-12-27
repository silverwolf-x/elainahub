//! 每把客户端密钥的次数和金额上限。规则见 docs/plans/14-client-keys.md 的「预算」。
//!
//! `request` 是 O(1)：查两次哈希表，锁里只比几个整数。`record` 是 O(这个客户端在途的请求数)，另有一次按主键的查询。
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use elaina_plugin::{
    Host, Live, Out, Plugin, RecordView, RequestView, TaskView, Value, hook, operation, plugin, protocol, task,
};
use serde_json::{Value as Json, json};

/// 金额用整数存，单位是十亿分之一美元。
const NANO: f64 = 1e9;

#[derive(Clone, Copy, Default)]
struct Limit {
    count: Option<i64>,
    nano: Option<i64>,
}

#[derive(Clone, Copy, Default)]
struct Limits {
    day: Limit,
    month: Limit,
}

type Field = fn(&mut Limits) -> &mut Option<i64>;

const FIELDS: [(&str, f64, Field); 4] = [
    ("day_requests", 1.0, |limits| &mut limits.day.count),
    ("day_cost", NANO, |limits| &mut limits.day.nano),
    ("month_requests", 1.0, |limits| &mut limits.month.count),
    ("month_cost", NANO, |limits| &mut limits.month.nano),
];

fn parse(settings: &str) -> Result<HashMap<String, Limits>, String> {
    let all: Json = serde_json::from_str(settings).map_err(|e| format!("设置读不懂：{e}"))?;
    let mut clients: HashMap<String, Limits> = HashMap::new();
    for (key, unit, field) in FIELDS {
        for (client, value) in all[key].as_object().into_iter().flatten() {
            let number = value.as_f64().or_else(|| value.as_str()?.trim().parse().ok());
            let limit = number.filter(|v| v.is_finite() && *v > 0.0);
            let limit = limit.ok_or_else(|| format!("{key} 里 {client} 的上限要大于 0，现在是 {value}"))?;
            *field(clients.entry(client.trim().to_owned()).or_default()) = Some((limit * unit).ceil() as i64);
        }
    }
    Ok(clients)
}

#[derive(Clone, Copy, Default)]
struct Used {
    count: i64,
    nano: i64,
    unpriced: i64,
}

impl Used {
    fn add(&mut self, more: Used) {
        self.count = self.count.saturating_add(more.count);
        self.nano = self.nano.saturating_add(more.nano);
        self.unpriced = self.unpriced.saturating_add(more.unpriced);
    }
}

#[derive(Default)]
struct Client {
    day: Used,
    month: Used,
    /// 放行了还没有记账的请求。次数上限把它们也算上，所以并发时也不会超。
    running: Vec<u64>,
}

/// 现在是哪一天、到什么时候为止。按电脑的时区算。
struct Period {
    /// 例如 20261227。
    day: i64,
    day_end: i64,
    month_end: i64,
    /// 重置那天的日期。
    day_reset: String,
    month_reset: String,
}

#[derive(Default)]
struct Books {
    /// 没有就是还没从表里读出累计。
    period: Option<Period>,
    clients: HashMap<String, Client>,
    /// 花费查不到，已经告诉过用户。
    cost_lost: bool,
}

struct Budget {
    host: Host,
    limits: Live<HashMap<String, Limits>>,
    books: Mutex<Books>,
}

fn now_ms() -> i64 {
    // 时钟早于 1970 年时当作 0，效果是按上次读到的那一天继续计。
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// 到了哪个上限。没到就是 `None`。
fn over(limits: &Limits, client: &Client, period: &Period, now: i64) -> Option<String> {
    let running = client.running.len() as i64;
    let day = ("今天", limits.day, client.day, period.day_end, &period.day_reset);
    let month = ("本月", limits.month, client.month, period.month_end, &period.month_reset);
    [day, month].into_iter().find_map(|(name, limit, used, end, reset)| {
        // 过了零点，新一期还没有记过账。
        let used = if now < end { used } else { Used::default() };
        let amount = match limit {
            Limit { count: Some(max), .. } if used.count + running >= max => format!("{max} 次"),
            Limit { nano: Some(max), .. } if used.nano >= max => format!("{} 美元", max as f64 / NANO),
            _ => return None,
        };
        Some(format!("{name}的上限 {amount} 已经用完，{reset} 0 点重置"))
    })
}

fn refuse(view: &RequestView<'_>, out: &Out, why: &str) {
    let body = match view.protocol {
        protocol::MESSAGES => json!({"type": "error", "error": {"type": "rate_limit_error", "message": why}}),
        protocol::GEMINI => json!({"error": {"code": 429, "message": why, "status": "RESOURCE_EXHAUSTED"}}),
        _ => json!({"error": {"message": why, "type": "rate_limit_error", "param": null, "code": null}}),
    };
    out.respond(429, "application/json", body.to_string().as_bytes());
}

impl Budget {
    fn books(&self) -> MutexGuard<'_, Books> {
        self.books.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn period(&self) -> Result<Period, String> {
        const SQL: &str = "SELECT CAST(strftime('%Y%m%d', 'now', 'localtime') AS INTEGER), \
             CAST(strftime('%s', 'now', 'localtime', 'start of day', '+1 day', 'utc') AS INTEGER) * 1000, \
             CAST(strftime('%s', 'now', 'localtime', 'start of month', '+1 month', 'utc') AS INTEGER) * 1000, \
             date('now', 'localtime', '+1 day'), date('now', 'localtime', 'start of month', '+1 month')";
        let mut found = None;
        self.host.select(SQL, &[], |row| {
            if let [Value::Int(day), Value::Int(day_end), Value::Int(month_end), day_reset, month_reset] = row {
                found = Some(Period {
                    day: *day,
                    day_end: *day_end,
                    month_end: *month_end,
                    day_reset: day_reset.text().unwrap_or_default().to_owned(),
                    month_reset: month_reset.text().unwrap_or_default().to_owned(),
                });
            }
        })?;
        found.ok_or_else(|| "算不出今天的日期".into())
    }

    fn saved(&self, today: i64) -> Result<HashMap<String, Client>, String> {
        const SQL: &str = "SELECT client, day, n, cost_nano, unpriced FROM ft_key_budget WHERE day / 100 = ?1 / 100";
        let mut clients: HashMap<String, Client> = HashMap::new();
        self.host.select(SQL, &[today.into()], |row| {
            if let [Value::Text(client), Value::Int(day), Value::Int(count), Value::Int(nano), Value::Int(unpriced)] =
                row
            {
                let used = Used { count: *count, nano: *nano, unpriced: *unpriced };
                let client = clients.entry(client.text().unwrap_or_default().to_owned()).or_default();
                client.month.add(used);
                if *day == today {
                    client.day = used;
                }
            }
        })?;
        Ok(clients)
    }

    /// 启动后第一次从表里读累计，之后只在过了零点时清零。查询时不拿锁，不挡转发。
    fn turn(&self) -> Result<(), String> {
        let started = match &self.books().period {
            Some(period) if now_ms() < period.day_end => return Ok(()),
            period => period.is_some(),
        };
        let new = self.period()?;
        let saved = if started { HashMap::new() } else { self.saved(new.day)? };
        let mut books = self.books();
        let Books { period, clients, .. } = &mut *books;
        match period {
            None => *clients = saved,
            Some(old) if old.day != new.day => {
                let same_month = old.day / 100 == new.day / 100;
                for client in clients.values_mut() {
                    client.day = Used::default();
                    if !same_month {
                        client.month = Used::default();
                    }
                }
            }
            // 另一个线程刚读过，它的数已经在往上加。
            Some(_) => return Ok(()),
        }
        *period = Some(new);
        Ok(())
    }

    /// 这个请求花了多少。没有价格时没有值。
    fn cost(&self, id: u64, out: &Out) -> Option<i64> {
        const SQL: &str = "SELECT sum(cost_nano) FROM ft_cost WHERE request_id = ?1";
        let mut cost = None;
        let result = self.host.select(SQL, &[id.into()], |row| cost = row.first().and_then(Value::int));
        let lost = result.is_err();
        let known = std::mem::replace(&mut self.books().cost_lost, lost);
        // 不算插件出错：停用它，次数上限也会跟着没有。
        if let Err(why) = result
            && !known
        {
            out.error(&format!("查不到花费，金额上限暂时不起作用：{why}"));
        }
        cost
    }
}

impl Plugin for Budget {
    const HOOKS: u32 = hook::REQUEST | hook::RECORD | hook::TASK;
    type Convert = ();

    fn create(host: Host, settings: &str) -> Result<Self, String> {
        Ok(Budget { host, limits: Live::new(parse(settings)?), books: Mutex::default() })
    }

    fn configure(&self, settings: &str) -> Result<(), String> {
        self.limits.set(parse(settings)?);
        Ok(())
    }

    fn request(&self, view: &RequestView<'_>, out: &Out) -> Result<(), String> {
        let limits = self.limits.get();
        let Some((name, limits)) = view.client.text().and_then(|name| limits.get_key_value(name)) else {
            return Ok(());
        };
        if matches!(view.operation, operation::MODELS | operation::COUNT_TOKENS) {
            return Ok(());
        }
        let mut books = self.books();
        let Books { period, clients, .. } = &mut *books;
        let why = match period {
            Some(period) => {
                let client = clients.entry(name.clone()).or_default();
                let why = over(limits, client, period, now_ms());
                if why.is_none() {
                    client.running.push(view.id);
                }
                why
            }
            // 放行就可能越过上限。这次拒绝的记录会让 `record` 马上去读。
            None => Some("刚启动，还没读出已经用了多少，请马上重试".into()),
        };
        drop(books);
        if let Some(why) = why {
            refuse(view, out, &format!("客户端 {name}：{why}"));
        }
        Ok(())
    }

    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        if let Err(why) = self.turn() {
            // 不算插件出错：停用它，上限就没有了。读出来之前有上限的客户端都会被拒绝。
            out.error(&format!("读不出已经用了多少：{why}"));
            return Ok(());
        }
        let Some(name) = view.request.client.text() else { return Ok(()) };
        let lost = view.detail_lost;
        if lost == 0 && matches!(view.request.operation, operation::MODELS | operation::COUNT_TOKENS) {
            return Ok(());
        }
        // 没有发到上游的不计。
        let more = if lost > 0 && view.channel != 0 {
            Used { count: lost.into(), nano: 0, unpriced: lost.into() }
        } else if !view.tries.items().is_empty() {
            let cost = self.cost(view.request.id, out);
            Used { count: 1, nano: cost.unwrap_or(0), unpriced: cost.is_none().into() }
        } else {
            Used::default()
        };

        let mut books = self.books();
        let Books { period: Some(period), clients, .. } = &mut *books else { return Ok(()) };
        let client = clients.entry(name.to_owned()).or_default();
        if lost > 0 {
            // 不知道是哪几个，去掉最早的。
            client.running.drain(..client.running.len().min(lost as usize));
        } else {
            client.running.retain(|id| *id != view.request.id);
        }
        if more.count == 0 {
            return Ok(());
        }
        client.day.add(more);
        client.month.add(more);
        let (day, used) = (period.day, client.day);
        drop(books);
        out.row(
            "",
            &[now_ms().into(), name.into(), day.into(), used.count.into(), used.nano.into(), used.unpriced.into()],
        );
        Ok(())
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        if view.kind == task::TICK
            && let Err(why) = self.turn()
        {
            out.error(&format!("读不出已经用了多少：{why}"));
        }
        Ok(())
    }
}

plugin!(Budget);
