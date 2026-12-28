//! 按官方美元价算每次尝试的花费。只在写线程上算，请求路径上没有开销。
//!
//! 用量由主程序归成互斥的几类：未命中的输入、缓存读、缓存写（分两种时长）、输出，各乘各的价再相加。
//! 长上下文价优先于档位价，做法移植自 gpt-load `internal/pricing/quote.go`（MIT）。
//! 金额是整数，单位是十亿分之一美元。
mod litellm;
mod merge;
mod names;
mod prices;
mod table;

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use elaina_plugin::{
    Host, Live, Out, Plugin, RecordView, Str, TaskView, Tokens, TryView, clock, hook, op, operation, plugin, task,
};
use serde_json::{Value as Json, json};

use merge::merge;
use prices::{Manual, Price, Terms, date, find, priced};
use table::{Rates, Table, Tier, Why, why};

/// 联不上网时用的那份。
const EMBEDDED: &str = include_str!("../../../assets/prices.json");

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;
/// 价表的日期最多比今天晚几天。时区差一天，电脑的钟再慢一天。
const AHEAD_DAYS: i64 = 2;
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

/// 四舍五入到纳美元。放不下就封顶。
fn nano(pico: u128) -> (i64, bool) {
    let nano = (pico + 500) / 1000;
    i64::try_from(nano).map_or((i64::MAX, true), |v| (v, false))
}

/// 一次尝试要不要计、怎么计。
struct Bill {
    channel: u32,
    account: u32,
    cost: Option<i64>,
    price: Option<i64>,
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
    table: Live<Table>,
    /// 内嵌价表的日期。
    built: Arc<str>,
}

fn settings(text: &str) -> Result<Manual, String> {
    let all: Json = serde_json::from_str(text).map_err(|e| format!("设置读不懂：{e}"))?;
    Manual::parse(&all["prices"])
}

/// FNV-1a。同一种单价算出同一个编号，不用先查最大编号。文字前面带长度，不知道的价和 0 不一样。
fn fingerprint(model: &str, price: &Price) -> i64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut eat = |bytes: &[u8]| {
        hash = bytes.iter().fold(hash, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3));
    };
    for text in [model, &price.source, &price.note] {
        eat(&(text.len() as u64).to_le_bytes());
        eat(text.as_bytes());
    }
    let r = &price.rates;
    for rate in [Some(r.input), r.read, r.write, r.write_1h, Some(r.output)] {
        eat(&rate.unwrap_or(u64::MAX).to_le_bytes());
    }
    hash.cast_signed()
}

/// 加到小时汇总上。清单里写了这几列往上加，所以不用先读旧值；整批回滚时加的也一起撤掉，重写不会多加。
fn add(view: &RecordView<'_>, bill: &Bill, model: &str, new: Hour, out: &Out) {
    out.row(
        "hourly",
        &[
            view.time_ms.div_euclid(HOUR_MS).into(),
            bill.channel.into(),
            bill.account.into(),
            model.into(),
            view.request.client.text().unwrap_or_default().into(),
            clock::day(clock::local_ms(view.time_ms)).into(),
            new.n.into(),
            new.cost.into(),
            new.unpriced.into(),
            new.unknown.into(),
            new.incomplete.into(),
            new.estimated.into(),
        ],
    );
}

impl Cost {
    /// 换上下载的或上次存盘的价表。返回要存盘的内容，`None` 表示照原样存。
    fn renew(&self, view: &TaskView<'_>, out: &Out) -> Result<Option<String>, Why> {
        let text = view.data.text().ok_or_else(|| why("内容不是文字", "it is not text"))?;
        // `status` 是 0 表示上次存盘的，已经换算过；刚下载的是 LiteLLM 的原样。
        let text = if view.status == 0 {
            text.to_owned()
        } else {
            // LiteLLM 没写日期，用今天的。电脑的钟慢了，也不比内嵌的早。
            let today = date(view.now_ms);
            litellm::convert(text, &today, today.as_str().max(&self.built))?
        };
        let table = Table::parse(Cow::Owned(text))?;
        let ahead = table.day - view.now_ms.div_euclid(DAY_MS);
        if ahead > AHEAD_DAYS {
            return Err(why(
                format!("它写的更新日期 {} 比今天晚 {ahead} 天。电脑的日期不对也会这样", table.updated),
                format!(
                    "it is dated {}, {ahead} days ahead of today; a wrong PC clock also causes this",
                    table.updated
                ),
            ));
        }
        let now = self.table.get();
        // 正在用的日期比今天晚（收下时允许晚两天）就不拿它比，免得之后的好表被挡住。
        // 比程序内嵌的还旧的任何时候都不收。
        let older = table.updated < now.updated && now.day <= view.now_ms.div_euclid(DAY_MS);
        if older || table.updated < self.built {
            return match now.text {
                // 刚升级程序时，内嵌的可以比网上的新，不算出错。
                Cow::Borrowed(_) => Ok(None),
                Cow::Owned(_) => Err(why(
                    format!("它是 {} 的，比正在用的 {} 旧", table.updated, now.updated),
                    format!("it is dated {}, older than the one in use ({})", table.updated, now.updated),
                )),
            };
        }
        // 并过的不再和内嵌的比，否则用户点过的“用新价”重启后又被扣下。
        if view.status == 0 && table.checked {
            self.table.set(table);
            out.put(op::MODELS, 0, Str::NONE, Str::NONE);
            return Ok(None);
        }
        let table = merge(&table, &now, &HashSet::new(), view.now_ms)?;
        let text = table.text.clone().into_owned();
        self.table.set(table);
        out.put(op::MODELS, 0, Str::NONE, Str::NONE);
        Ok(Some(text))
    }

    /// 用户确认了几个型号的新价。返回要存盘的内容。
    fn accept(&self, view: &TaskView<'_>, out: &Out) -> Result<String, String> {
        let args: Json = serde_json::from_str(view.data.text().unwrap_or_default()).map_err(|e| e.to_string())?;
        let names: HashSet<&str> = args["models"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
        let now = self.table.get();
        let mut all: Json = serde_json::from_str(&now.text).map_err(|e| e.to_string())?;
        let offered = all["offered"].take();
        if offered.is_null() {
            return Err("没有等着确认的价格".to_owned());
        }
        all["models"] = offered;
        let table = Table::parse(all.to_string().into()).and_then(|next| merge(&next, &now, &names, view.now_ms));
        let table = table.map_err(|why| why.zh)?;
        let text = table.text.clone().into_owned();
        self.table.set(table);
        out.put(op::MODELS, 0, Str::NONE, Str::NONE);
        Ok(text)
    }

    /// 记下用到的单价，返回编号。每次都按主键查：库坏了会换成空的，记在内存里就再也不写了。
    fn price_id(&self, model: &str, price: &Price, time_ms: i64, out: &Out) -> Result<i64, String> {
        let id = fingerprint(model, price);
        let mut found = false;
        self.host.select("SELECT id FROM ft_cost_price WHERE id = ?1", &[id.into()], |_| found = true)?;
        if !found {
            let dollars = |v: u64| v as f64 / 1e6;
            let r = &price.rates;
            let rates = json!({
                "in": dollars(r.input), "read": r.read.map(dollars), "write": r.write.map(dollars),
                "write_1h": r.write_1h.map(dollars), "out": dollars(r.output), "note": price.note,
            })
            .to_string();
            let row = [id.into(), time_ms.into(), model.into(), (&*price.source).into(), rates.as_str().into()];
            out.row("price", &row);
        }
        Ok(id)
    }

    /// `prices` 是这笔账取的那一份手写价和价表：认名字和查价用同一份，中途换表也不会串。
    fn bill(
        &self,
        prices: (&Manual, &Table),
        model: &str,
        tokens: &Tokens,
        terms: Terms,
        blank: Bill,
        out: &Out,
    ) -> Result<Bill, String> {
        if tokens.state == MISSING {
            return Ok(Bill { state: State::Unknown, ..blank });
        }
        let Some(price) = find(prices.0, prices.1, blank.channel, model, terms) else {
            return Ok(Bill { state: State::Unpriced, ..blank });
        };
        let (pico, guessed) = charge(tokens, &price.rates);
        let (cost, capped) = nano(pico);
        let state = match (capped, tokens.state, guessed) {
            (true, ..) => State::Capped,
            (_, PARTIAL, _) => State::Partial,
            (_, _, true) => State::CacheGuessed,
            _ => State::Exact,
        };
        Ok(Bill { cost: Some(cost), price: Some(self.price_id(model, &price, terms.time_ms, out)?), state, ..blank })
    }

    /// 失败的尝试没报用量就当作没计费。成功却没报用量的，金额未知。
    fn attempt(
        &self,
        prices: (&Manual, &Table),
        view: &RecordView<'_>,
        (at, t): (usize, &TryView<'_>),
        model: &str,
        out: &Out,
    ) -> Result<Option<Bill>, String> {
        if t.tokens.state == MISSING && !(200..300).contains(&t.status) {
            return Ok(None);
        }
        // 按上游报的档位计价，没报才看请求里写的。
        let tier = [t.tier_reported, t.tier_sent]
            .iter()
            .find_map(Str::text)
            .map_or(Tier::Standard, |name| Tier::known(name).unwrap_or(Tier::Standard));
        let n = &t.tokens;
        let all = n.input.saturating_add(n.cache_read).saturating_add(n.cache_write);
        let context = view.try_context(at).unwrap_or(all);
        let terms = Terms { tier, context, time_ms: view.time_ms, late: view.late() };
        let blank = Bill { channel: t.channel, account: t.account, cost: None, price: None, state: State::Unknown };
        let bill = self.bill(prices, model, n, terms, blank, out)?;
        out.row(
            "",
            &[
                (view.request.id >> 10).into(),
                view.request.id.into(),
                t.seq.into(),
                bill.cost.into(),
                bill.price.into(),
                (bill.state as u8).into(),
            ],
        );
        Ok(Some(bill))
    }
}

impl Plugin for Cost {
    const HOOKS: u32 = hook::RECORD | hook::TASK;
    type Convert = ();

    fn create(host: Host, text: &str) -> Result<Self, String> {
        let table = Table::parse(Cow::Borrowed(EMBEDDED)).map_err(|why| why.zh)?;
        let built = table.updated.clone();
        Ok(Cost { host, manual: Live::new(settings(text)?), table: Live::new(table), built })
    }

    fn configure(&self, text: &str) -> Result<(), String> {
        self.manual.set(settings(text)?);
        Ok(())
    }

    /// 收下载的价表，用上用户确认的新价，或把正在用的价表给界面看。
    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        let answer = match (view.kind, view.name.text()) {
            (task::FEED, Some("prices")) => match self.renew(view, out) {
                Ok(None) => return Ok(()),
                Ok(Some(text)) => json!({ "save": text }),
                Err(why) => json!({ "zh": why.zh, "en": why.en }),
            },
            (task::ACTION, Some("accept")) => json!({ "save": self.accept(view, out)? }),
            (task::ACTION, Some("prices")) => {
                let table = self.table.get();
                let mut all: Json = serde_json::from_str(&table.text).map_err(|e| e.to_string())?;
                json!({ "updated": &*table.updated, "models": all["models"].take(), "held": all["held"].take() })
            }
            _ => return Ok(()),
        };
        out.put(op::RESULT, 0, answer.to_string().as_str().into(), Str::NONE);
        Ok(())
    }

    /// 正在用的那份价表里的官方名，内嵌的或下载的。时间 O(型号数)。
    fn models(&self) -> Result<String, String> {
        let table = self.table.get();
        let all = table.models.iter().map(|m| {
            let row = m.rows.iter().find(|r| r.tier == table::Tier::Standard && r.over == 0);
            // 皮美元每 token 换成美元每百万 token。
            let price = row.map(|r| (r.rates.input + r.rates.output) as f64 / 1e6);
            json!({ "name": m.name, "vendor": m.vendor, "same": m.same, "price": price })
        });
        Ok(all.collect::<Json>().to_string())
    }

    /// 时间 O(尝试数 × 档数)。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        let (manual, table) = (self.manual.get(), self.table.get());
        let prices: (&Manual, &Table) = (&manual, &table);
        if view.detail_lost > 0 {
            let model = view.request.model.text().unwrap_or_default();
            let blank =
                Bill { channel: view.channel, account: view.account, cost: None, price: None, state: State::Unknown };
            // 合起来的用量超过长上下文的门槛，不说明单个请求超过。档位也不知道。都按标准价。
            let terms = Terms { tier: Tier::Standard, context: 0, time_ms: view.time_ms, late: view.late() };
            let bill = self.bill(prices, model, &view.tokens, terms, blank, out)?;
            let mut hour = Hour::default();
            hour.add(&bill, view.detail_lost.into(), true);
            add(view, &bill, model, hour, out);
            return Ok(());
        }
        if !matches!(view.request.operation, operation::GENERATE | operation::COMPACT) {
            return Ok(());
        }
        let mut hours: Vec<(Bill, &str, Hour)> = Vec::new();
        for (at, t) in view.tries.items().iter().enumerate() {
            // 按官方名计价。用户给中转的写法单独定过价就照他的；官方名没有价（用户自己起的名字）就看原来的写法。
            let sent = t.model_sent.text().unwrap_or_default();
            let official = view.try_official(at).filter(|_| !manual.has(t.channel, sent));
            let model = official.filter(|name| priced(&manual, &table, t.channel, name)).unwrap_or(sent);
            let Some(bill) = self.attempt(prices, view, (at, t), model, out)? else { continue };
            let same = |b: &Bill, m: &str| (b.channel, b.account, m) == (bill.channel, bill.account, model);
            if let Some(at) = hours.iter().position(|(b, m, _)| same(b, m)) {
                hours[at].2.add(&bill, 1, false);
            } else {
                let mut hour = Hour::default();
                hour.add(&bill, 1, false);
                hours.push((bill, model, hour));
            }
        }
        hours.iter().for_each(|(bill, model, hour)| add(view, bill, model, *hour, out));
        Ok(())
    }
}

plugin!(Cost);
