//! 按公开价估算每次尝试的花费。只在写线程上算，请求路径上没有开销。
//!
//! 用量由主程序归成互斥的几类：未命中的输入、缓存读、缓存写（分两种时长）、输出，各乘各的价再相加。
//! 长上下文价优先于档位价，做法移植自 gpt-load `internal/pricing/quote.go`（MIT）。
//! 金额是整数，单位是十亿分之一美元。
mod names;
mod prices;

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use elaina_plugin::{Host, Live, Out, Plugin, RecordView, Str, Tokens, TryView, Value, hook, operation, plugin};
use serde_json::{Value as Json, json};

use prices::{Manual, Price, Rates, Terms, Tier, find};

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;
/// `Tokens::state` 的值。
const PARTIAL: u8 = 1;
const MISSING: u8 = 2;

/// 存进 `state` 列。含义见清单。
#[derive(Clone, Copy, PartialEq)]
enum State {
    Exact,
    Partial,
    Unpriced,
    Unknown,
    CacheGuessed,
    Capped,
}

/// 各类用量乘单价，单位皮美元。第二项表示有缓存用量没有自己的价，按输入价算了。
fn charge(tokens: &Tokens, rates: &Rates) -> (u128, bool) {
    let hour = tokens.cache_write_1h.min(tokens.cache_write);
    let parts = [
        (tokens.input, Some(rates.input)),
        (tokens.cache_read, rates.read),
        (tokens.cache_write - hour, rates.write),
        (hour, rates.write_1h.or(rates.write)),
        (tokens.output, Some(rates.output)),
    ];
    let guessed = parts.iter().any(|(n, price)| *n > 0 && price.is_none())
        || (hour > 0 && rates.write_1h.is_none() && rates.write.is_some());
    let total = parts.iter().map(|(n, price)| u128::from(*n) * u128::from(price.unwrap_or(rates.input))).sum();
    (total, guessed)
}

/// 乘渠道倍率（千分比），四舍五入到纳美元。放不下就封顶。
fn nano(pico: u128, permille: u32) -> (i64, bool) {
    let nano = (pico * u128::from(permille) + 500_000) / 1_000_000;
    i64::try_from(nano).map_or((i64::MAX, true), |v| (v, false))
}

/// 本机时区的第几天。winsqlite3 没有编入时区换算，所以写的时候就算好。
fn local_day(ms: i64) -> i64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FileTimeToLocalFileTime(utc: *const [u32; 2], local: *mut [u32; 2]) -> i32;
    }
    /// 1601 年到 1970 年，单位 100 纳秒。
    const OFFSET: i64 = 116_444_736_000_000_000;
    let utc = (ms * 10_000 + OFFSET).cast_unsigned();
    let mut local = [0; 2];
    // SAFETY: FILETIME 是两个 u32，低位在前；两个指针都指向本函数里的数组。
    let done = unsafe { FileTimeToLocalFileTime(&[utc as u32, (utc >> 32) as u32], &mut local) } != 0;
    let shifted = (i64::from(local[1]) << 32 | i64::from(local[0])) - OFFSET;
    if done { shifted.div_euclid(DAY_MS * 10_000) } else { ms.div_euclid(DAY_MS) }
}

/// 一次尝试要不要计、怎么计。
struct Bill {
    channel: u32,
    account: u32,
    cost: Option<i64>,
    price: Option<i64>,
    permille: u32,
    state: State,
}

/// 小时汇总的一格。
#[derive(Clone, Copy, Default)]
struct Hour {
    n: i64,
    cost: i64,
    unpriced: i64,
    unknown: i64,
    incomplete: i64,
    estimated: i64,
}

impl Hour {
    fn add(&mut self, bill: &Bill, count: i64, estimated: bool) {
        let one = |state: State| if bill.state == state { count } else { 0 };
        self.n += count;
        self.cost = self.cost.saturating_add(bill.cost.unwrap_or(0));
        self.unpriced += one(State::Unpriced);
        self.unknown += one(State::Unknown);
        self.incomplete += one(State::Partial) + one(State::CacheGuessed) + one(State::Capped);
        self.estimated += if estimated { count } else { 0 };
    }
}

struct Cost {
    host: Host,
    manual: Live<Manual>,
    /// 确认已在 `ft_cost_price` 里的编号。
    stored: Mutex<HashSet<i64>>,
    /// 渠道最近一次的倍率。丢了明细的合并记录不带倍率，用它补。
    permille: Mutex<HashMap<u32, u32>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn settings(text: &str) -> Result<Manual, String> {
    let all: Json = serde_json::from_str(text).map_err(|e| format!("设置读不懂：{e}"))?;
    Manual::parse(&all["prices"])
}

/// FNV-1a。同一种单价算出同一个编号，不用先查最大编号。
fn fingerprint(text: &str) -> i64 {
    let hash = |h: u64, b: u8| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    text.bytes().fold(0xcbf2_9ce4_8422_2325, hash).cast_signed()
}

impl Cost {
    /// 记下用到的单价，返回编号。平时只查一次内存；每种单价头两次要查一次库。
    fn price_id(&self, model: &str, price: &Price, time_ms: i64, out: &Out) -> Result<i64, String> {
        let dollars = |v: u64| v as f64 / 1e6;
        let r = &price.rates;
        let rates = json!({
            "in": dollars(r.input), "read": r.read.map(dollars), "write": r.write.map(dollars),
            "write_1h": r.write_1h.map(dollars), "out": dollars(r.output), "note": price.note,
        })
        .to_string();
        let id = fingerprint(&format!("{model}|{}|{rates}", price.source));
        if lock(&self.stored).contains(&id) {
            return Ok(id);
        }
        let mut found = false;
        self.host.select("SELECT id FROM ft_cost_price WHERE id = ?1", &[id.into()], |_| found = true)?;
        if found {
            // 查得到才记住：刚写的那行可能随事务回滚。
            lock(&self.stored).insert(id);
        } else {
            let row = [id.into(), time_ms.into(), model.into(), price.source.into(), rates.as_str().into()];
            out.row("price", &row);
        }
        Ok(id)
    }

    fn bill(&self, model: &str, tokens: &Tokens, terms: Terms, blank: Bill, out: &Out) -> Result<Bill, String> {
        if tokens.state == MISSING {
            return Ok(Bill { state: State::Unknown, ..blank });
        }
        let Some(price) = find(&self.manual.get(), blank.channel, model, terms) else {
            return Ok(Bill { state: State::Unpriced, ..blank });
        };
        let (pico, guessed) = charge(tokens, &price.rates);
        let (cost, capped) = nano(pico, blank.permille);
        let state = match (capped, tokens.state, guessed) {
            (true, ..) => State::Capped,
            (_, PARTIAL, _) => State::Partial,
            (_, _, true) => State::CacheGuessed,
            _ => State::Exact,
        };
        Ok(Bill { cost: Some(cost), price: Some(self.price_id(model, &price, terms.time_ms, out)?), state, ..blank })
    }

    /// 失败的尝试没报用量就当作没计费。成功却没报用量的，金额未知。
    fn attempt(&self, view: &RecordView<'_>, t: &TryView<'_>, out: &Out) -> Result<Option<Bill>, String> {
        lock(&self.permille).insert(t.channel, t.price_permille);
        if t.tokens.state == MISSING && !(200..300).contains(&t.status) {
            return Ok(None);
        }
        // 按上游报的档位计价，没报才看请求里写的。
        let tier = [t.tier_reported, t.tier_sent].iter().find_map(Str::text).map_or(Tier::Standard, Tier::of);
        let n = &t.tokens;
        let context = n.input.saturating_add(n.cache_read).saturating_add(n.cache_write);
        let terms = Terms { tier, context, time_ms: view.time_ms };
        let blank = Bill {
            channel: t.channel,
            account: t.account,
            cost: None,
            price: None,
            permille: t.price_permille,
            state: State::Unknown,
        };
        let bill = self.bill(t.model_sent.text().unwrap_or_default(), n, terms, blank, out)?;
        out.row(
            "",
            &[
                (view.request.id >> 10).into(),
                view.request.id.into(),
                t.seq.into(),
                bill.cost.into(),
                bill.price.into(),
                bill.permille.into(),
                (bill.state as u8).into(),
            ],
        );
        Ok(Some(bill))
    }

    /// 加到小时汇总上。每格一次查询、一次写入。
    fn add(&self, view: &RecordView<'_>, bill: &Bill, model: &str, new: Hour, out: &Out) -> Result<(), String> {
        let hour = view.time_ms.div_euclid(HOUR_MS);
        let client = view.request.client.text().unwrap_or_default();
        let key: [Value<'_>; 5] = [hour.into(), bill.channel.into(), bill.account.into(), model.into(), client.into()];
        let mut old = [0; 6];
        self.host.select(
            "SELECT n, cost_nano, n_unpriced, n_unknown, n_incomplete, n_estimated FROM ft_cost_hourly
             WHERE hour = ?1 AND channel_id = ?2 AND account_id = ?3 AND model = ?4 AND client = ?5",
            &key,
            |row| old.iter_mut().zip(row).for_each(|(slot, v)| *slot = v.int().unwrap_or(0)),
        )?;
        let added = [new.n, new.cost, new.unpriced, new.unknown, new.incomplete, new.estimated];
        let sums = [0, 1, 2, 3, 4, 5].map(|at| Value::Int(added[at].saturating_add(old[at])));
        let mut row = key.to_vec();
        row.push(local_day(view.time_ms).into());
        row.extend(sums);
        out.row("hourly", &row);
        Ok(())
    }
}

impl Plugin for Cost {
    const HOOKS: u32 = hook::RECORD;
    type Convert = ();

    fn create(host: Host, text: &str) -> Result<Self, String> {
        Ok(Cost { host, manual: Live::new(settings(text)?), stored: Mutex::default(), permille: Mutex::default() })
    }

    fn configure(&self, text: &str) -> Result<(), String> {
        self.manual.set(settings(text)?);
        Ok(())
    }

    /// 时间 O(尝试数 × log 模型数)。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        if view.detail_lost > 0 {
            let model = view.request.model.text().unwrap_or_default();
            let blank = Bill {
                channel: view.channel,
                account: view.account,
                cost: None,
                price: None,
                permille: lock(&self.permille).get(&view.channel).copied().unwrap_or(1000),
                state: State::Unknown,
            };
            // 合起来的用量超过长上下文的门槛，不说明单个请求超过。档位也不知道。都按标准价。
            let terms = Terms { tier: Tier::Standard, context: 0, time_ms: view.time_ms };
            let bill = self.bill(model, &view.tokens, terms, blank, out)?;
            let mut hour = Hour::default();
            hour.add(&bill, view.detail_lost.into(), true);
            return self.add(view, &bill, model, hour, out);
        }
        if !matches!(view.request.operation, operation::GENERATE | operation::COMPACT) {
            return Ok(());
        }
        let mut hours: Vec<(Bill, &str, Hour)> = Vec::new();
        for t in view.tries.items() {
            let Some(bill) = self.attempt(view, t, out)? else { continue };
            let model = t.model_sent.text().unwrap_or_default();
            let same = |b: &Bill, m: &str| (b.channel, b.account, m) == (bill.channel, bill.account, model);
            if let Some(at) = hours.iter().position(|(b, m, _)| same(b, m)) {
                hours[at].2.add(&bill, 1, false);
            } else {
                let mut hour = Hour::default();
                hour.add(&bill, 1, false);
                hours.push((bill, model, hour));
            }
        }
        hours.iter().try_for_each(|(bill, model, hour)| self.add(view, bill, model, *hour, out))
    }
}

plugin!(Cost);
