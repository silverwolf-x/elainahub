//! 每把客户端密钥的次数和金额上限。规则见 docs/plans/14-client-keys.md 的「预算」。
//!
//! `request` 是 O(1)：查两次哈希表，锁里只比几个整数。`record` 是 O(这个客户端在途的请求数)，另有两次按主键的查询。
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use elaina_plugin::{
    Host, Live, Out, Plugin, RecordView, RequestView, TaskView, Value, clock, hook, operation, plugin, protocol, task,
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
    /// 每天的累计，和表里的行一样。换日时从这里重算，钟拨回去也接得上。
    days: BTreeMap<i64, Used>,
    day: Used,
    month: Used,
    /// 放行了还没有记账的请求。次数上限把它们也算上，所以并发时也不会超。
    running: Vec<u64>,
}

impl Client {
    /// O(这个月有记录的天数)。
    fn turn(&mut self, today: i64) {
        let first = today / 100 * 100;
        self.day = self.days.get(&today).copied().unwrap_or_default();
        self.month = Used::default();
        self.days.range(first..first + 100).for_each(|(_, used)| self.month.add(*used));
    }
}

#[derive(Default)]
struct Books {
    /// 累计算到哪一天，例如 20261227，按电脑的时区。0 是还没从表里读出来。
    day: i64,
    clients: HashMap<String, Client>,
    /// 花费查不到，已经告诉过用户。
    cost_lost: bool,
}

impl Books {
    /// 换了日子才重算。往前是过了零点，往回是钟拨准了或换了时区。
    fn roll(&mut self, today: i64) {
        if self.day != today {
            self.clients.values_mut().for_each(|client| client.turn(today));
            self.day = today;
        }
    }
}

struct Budget {
    host: Host,
    limits: Live<HashMap<String, Limits>>,
    books: Mutex<Books>,
}

struct Now {
    time_ms: i64,
    /// 例如 20261227。
    day: i64,
    /// 本地时间比 UTC 早多少分钟。
    shift: i64,
}

fn now() -> Now {
    let time_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let local = clock::local_ms(time_ms);
    Now { time_ms, day: clock::date(local), shift: (local - time_ms) / 60_000 }
}

/// `month` 是 202612 这样的数。
fn days_in(month: i64) -> i64 {
    let year = month / 100;
    match month % 100 {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 离重置还有多少秒：下一个零点，`month` 为真时是下月 1 日的零点。中间换夏令时的话差一小时。
fn wait(now: &Now, month: bool) -> u32 {
    const DAY: i64 = 86_400;
    let local = now.time_ms + now.shift * 60_000;
    let today = DAY - local.div_euclid(1000).rem_euclid(DAY);
    let rest = if month { days_in(now.day / 100) - now.day % 100 } else { 0 };
    u32::try_from(today + rest * DAY).unwrap_or(u32::MAX)
}

/// 到了哪个上限，和是不是按月的。没到就是 `None`。
fn over(limits: &Limits, client: &Client) -> Option<(String, bool)> {
    let running = client.running.len() as i64;
    let day = ("今天", limits.day, client.day, "明天", false);
    let month = ("本月", limits.month, client.month, "下月 1 日", true);
    [day, month].into_iter().find_map(|(name, limit, used, reset, monthly)| {
        let amount = match limit {
            Limit { count: Some(max), .. } if used.count + running >= max => format!("{max} 次"),
            Limit { nano: Some(max), .. } if used.nano >= max => format!("{} 美元", max as f64 / NANO),
            _ => return None,
        };
        Some((format!("{name}的上限（{amount}）用完了，{reset} 0 点重置"), monthly))
    })
}

fn refuse(view: &RequestView<'_>, out: &Out, why: &str, seconds: u32) {
    let body = match view.protocol {
        protocol::MESSAGES => json!({"type": "error", "error": {"type": "rate_limit_error", "message": why}}),
        protocol::GEMINI => json!({"error": {"code": 429, "message": why, "status": "RESOURCE_EXHAUSTED"}}),
        _ => json!({"error": {"message": why, "type": "rate_limit_error", "param": null, "code": null}}),
    };
    out.respond(429, "application/json", body.to_string().as_bytes());
    out.retry_after(seconds);
}

impl Budget {
    fn books(&self) -> MutexGuard<'_, Books> {
        self.books.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 表里留着的每一天。钟可能拨来拨去，所以不只读本月。
    fn saved(&self) -> Result<HashMap<String, Client>, String> {
        const SQL: &str = "SELECT client, day, n, cost_nano, unpriced FROM ft_key_budget";
        let mut clients: HashMap<String, Client> = HashMap::new();
        let mut whole = true;
        self.host.select(SQL, &[], |row| {
            if let [Value::Text(client), Value::Int(day), Value::Int(count), Value::Int(nano), Value::Int(unpriced)] =
                row
            {
                let used = Used { count: *count, nano: *nano, unpriced: *unpriced };
                let client = clients.entry(client.text().unwrap_or_default().to_owned()).or_default();
                client.days.insert(*day, used);
            } else {
                whole = false;
            }
        })?;
        whole.then_some(clients).ok_or_else(|| "表里有读不懂的行".into())
    }

    /// 启动后从表里读一次累计。查询时不拿锁，不挡转发。
    fn load(&self, today: i64) -> Result<(), String> {
        if self.books().day != 0 {
            return Ok(());
        }
        let clients = self.saved()?;
        let mut books = self.books();
        // 另一个线程可能刚读过，它的数已经在往上加。
        if books.day == 0 {
            books.clients = clients;
            books.roll(today);
        }
        Ok(())
    }

    /// 表里这个客户端某一天的累计。和要写的行在同一个事务里读：上一批没写成时读到的是回滚后的数，重写不会多算。
    fn counted(&self, name: &str, day: i64) -> Result<Used, String> {
        const SQL: &str = "SELECT n, cost_nano, unpriced FROM ft_key_budget WHERE client = ?1 AND day = ?2";
        let mut used = Used::default();
        self.host.select(SQL, &[name.into(), day.into()], |row| {
            if let [Value::Int(count), Value::Int(nano), Value::Int(unpriced)] = row {
                used = Used { count: *count, nano: *nano, unpriced: *unpriced };
            }
        })?;
        Ok(used)
    }

    /// 这个请求花了多少。没有价格时没有值。编号的高位就是时间，带上它才用得到主键。
    fn cost(&self, id: u64, out: &Out) -> Option<i64> {
        const SQL: &str = "SELECT sum(cost_nano) FROM ft_cost WHERE time_ms = (?1 >> 10) AND request_id = ?1";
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

    /// 以前没算成的一次尝试补算出了钱，加到当时记的那天，免得超过金额上限。次数当时已经记过。
    fn late(&self, view: &RecordView<'_>, name: &str, out: &Out) -> Result<(), String> {
        const COST: &str = "SELECT sum(cost_nano) FILTER (WHERE seq = ?2), count(cost_nano) FROM ft_cost
            WHERE time_ms = (?1 >> 10) AND request_id = ?1";
        // 请求完成时才记，可能已经过了零点。
        const DAY: &str = "SELECT day FROM ft_key_budget WHERE client = ?1 AND day IN (?2, ?3)
            ORDER BY unpriced = 0, day LIMIT 1";
        // 丢了明细的本来就只记次数。
        let Some(one) = view.tries.items().first() else { return Ok(()) };
        let mut found = None;
        self.host.select(COST, &[view.request.id.into(), one.seq.into()], |row| {
            if let [Value::Int(nano), Value::Int(priced)] = row {
                found = Some((*nano, *priced));
            }
        })?;
        let Some((nano, priced)) = found else { return Ok(()) };
        let day = |ms: i64| clock::date(clock::local_ms(ms));
        let days = [name.into(), day(view.time_ms).into(), day(view.time_ms + 86_400_000).into()];
        let mut day = None;
        self.host.select(DAY, &days, |row| day = row.first().and_then(Value::int))?;
        // 当时预算没开，没有记过这个请求。
        let Some(day) = day else { return Ok(()) };
        let mut used = self.counted(name, day)?;
        used.nano = used.nano.saturating_add(nano);
        // 一个请求只记过一次“没有价格”，算出第一笔钱时去掉。
        used.unpriced = (used.unpriced - i64::from(priced == 1)).max(0);
        let mut books = self.books();
        let today = books.day;
        let client = books.clients.entry(name.to_owned()).or_default();
        client.days.insert(day, used);
        client.turn(today);
        drop(books);
        save(name, day, used, out);
        Ok(())
    }
}

fn save(name: &str, day: i64, used: Used, out: &Out) {
    let now = now();
    out.row(
        "",
        &[
            now.time_ms.into(),
            now.shift.into(),
            name.into(),
            day.into(),
            used.count.into(),
            used.nano.into(),
            used.unpriced.into(),
        ],
    );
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
        let why = if books.day == 0 {
            // 放行就可能越过上限。这次拒绝的记录会让 `record` 马上去读。
            Some(("刚启动，还没读出已经用了多少，请马上重试".into(), 1))
        } else {
            let now = now();
            books.roll(now.day);
            let client = books.clients.entry(name.clone()).or_default();
            let why = over(limits, client);
            if why.is_none() {
                client.running.push(view.id);
            }
            why.map(|(why, monthly)| (why, wait(&now, monthly)))
        };
        drop(books);
        if let Some((why, seconds)) = why {
            refuse(view, out, &format!("客户端 {name}：{why}"), seconds);
        }
        Ok(())
    }

    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        if let Err(why) = self.load(now().day) {
            // 不算插件出错：停用它，上限就没有了。读出来之前有上限的客户端都会被拒绝。
            out.error(&format!("读不出已经用了多少：{why}"));
            return Ok(());
        }
        let Some(name) = view.request.client.text() else { return Ok(()) };
        if view.late() {
            // 不算插件出错，理由同上。
            if let Err(why) = self.late(view, name, out) {
                out.error(&format!("补算的花费没有加到累计里，金额上限会偏松：{why}"));
            }
            return Ok(());
        }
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

        let now = now();
        // 查询时不拿锁，不挡转发。
        let old = self.counted(name, now.day);
        let mut books = self.books();
        let today = books.day;
        let client = books.clients.entry(name.to_owned()).or_default();
        if lost > 0 {
            // 不知道是哪几个，去掉最早的。
            client.running.drain(..client.running.len().min(lost as usize));
        } else {
            client.running.retain(|id| *id != view.request.id);
        }
        if more.count == 0 {
            return Ok(());
        }
        let mut used = old.unwrap_or_else(|why| {
            out.error(&format!("读不出今天的累计，先按内存里的算：{why}"));
            client.days.get(&now.day).copied().unwrap_or_default()
        });
        used.add(more);
        client.days.insert(now.day, used);
        // 日子由 `request` 去换，这里只按它现在算到的那天重算。
        client.turn(today);
        drop(books);
        save(name, now.day, used, out);
        Ok(())
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        if view.kind == task::TICK
            && let Err(why) = self.load(now().day)
        {
            out.error(&format!("读不出已经用了多少：{why}"));
        }
        Ok(())
    }
}

plugin!(Budget);
