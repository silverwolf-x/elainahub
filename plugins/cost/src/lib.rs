//! 按官方美元价算每次尝试的花费。只在写线程上算，请求路径上没有开销。
//!
//! 用量由主程序归成互斥的几类：未命中的输入、缓存读、缓存写（分两种时长）、输出，各乘各的价再相加。
//! 长上下文价优先于档位价，做法移植自 gpt-load `internal/pricing/quote.go`（MIT）。
//! 金额是整数，单位是十亿分之一美元。
mod litellm;
mod merge;
mod names;
mod prices;
mod releases;
mod table;

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use elaina_plugin::{
    About, Host, Live, Out, Plugin, RecordView, Str, TaskView, Tokens, TryView, hook, op, operation, outcome, plugin,
    task,
};
use serde_json::{Value as Json, json};

use merge::merge;
use prices::{Manual, Price, Terms, date, find, priced, search_listed, today};
use releases::{Releases, named};
use table::{Rates, Table, Tier, Why, why};

/// 联不上网时用的那份。
const EMBEDDED: &str = include_str!("../prices.json");
/// 联不上 models.dev 时用的发布日期，形状同存盘的那份。
const RELEASES: &str = include_str!("../releases.json");

const DAY_MS: i64 = 86_400_000;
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

struct Cost {
    host: Host,
    manual: Live<Manual>,
    table: Live<Table>,
    /// 内嵌价表的日期。
    built: Arc<str>,
    /// 下载的发布日期，没下载过是内嵌的。
    releases: Live<Releases>,
    /// 内嵌的发布日期，补下载的那份里没有的型号。
    embedded: Releases,
}

fn settings(text: &str) -> Result<Manual, String> {
    let all: Json = serde_json::from_str(text).map_err(|e| elaina_plugin::said!("settings_bad", detail = e.to_string()).to_string())?;
    Manual::parse(&all["prices"], &all["alpha_search_prices"])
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
    if let Some(over) = price.over {
        eat(&over.to_le_bytes());
    }
    hash.cast_signed()
}

impl Cost {
    /// 换上下载的或上次存盘的价表。返回要存盘的内容，`None` 表示照原样存。
    fn renew(&self, view: &TaskView<'_>, out: &Out) -> Result<Option<String>, Why> {
        let text = view.data.text().ok_or_else(|| why("not_text", json!({})))?;
        // `status` 是 0 表示上次存盘的，已经换算过；刚下载的是 LiteLLM 的原样。
        let text = if view.status == 0 {
            text.to_owned()
        } else {
            // LiteLLM 没写日期，用今天的。电脑的钟慢了，也不比内嵌的早。
            let today = date(view.now_ms);
            litellm::convert(text, today.as_str().max(&self.built))?
        };
        let table = Table::parse(Cow::Owned(text))?;
        let ahead = table.day - view.now_ms.div_euclid(DAY_MS);
        if ahead > AHEAD_DAYS {
            return Err(why("prices_ahead", json!({ "date": &*table.updated, "days": ahead })));
        }
        let now = self.table.get();
        // 正在用的日期比今天晚（收下时允许晚两天）就不拿它比，免得之后的好表被挡住。
        // 比程序内嵌的还旧的任何时候都不收。
        let older = table.updated < now.updated && now.day <= view.now_ms.div_euclid(DAY_MS);
        if older || table.updated < self.built {
            return match now.text {
                // 刚升级程序时，内嵌的可以比网上的新，不算出错。
                Cow::Borrowed(_) => Ok(None),
                Cow::Owned(_) => Err(why("prices_older", json!({ "date": &*table.updated, "used": &*now.updated }))),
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

    /// 换上下载的或上次存盘的发布日期。返回要存盘的精简形状，`None` 表示照原样存。
    fn renew_releases(&self, view: &TaskView<'_>, out: &Out) -> Result<Option<String>, Why> {
        let text = view.data.text().ok_or_else(|| why("not_text", json!({})))?;
        // `status` 是 0 表示上次存盘的，已经精简过；刚下载的是 models.dev 的原样。
        let (releases, save) = Releases::parse(text, view.status != 0)?;
        self.releases.set(releases);
        out.put(op::MODELS, 0, Str::NONE, Str::NONE);
        Ok(save)
    }

    /// 用户确认了几个型号的新价。返回要存盘的内容。
    fn accept(&self, view: &TaskView<'_>, out: &Out) -> Result<String, String> {
        let args: Json = serde_json::from_str(view.data.text().unwrap_or_default()).map_err(|e| e.to_string())?;
        let names: HashSet<&str> = args["models"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
        let now = self.table.get();
        let mut all: Json = serde_json::from_str(&now.text).map_err(|e| e.to_string())?;
        let offered = all["offered"].take();
        if offered.is_null() {
            return Err(elaina_plugin::said!("nothing_pending").to_string());
        }
        all["models"] = offered;
        let table = Table::parse(all.to_string().into()).and_then(|next| merge(&next, &now, &names, view.now_ms));
        let table = table.map_err(|why| why.0.to_string())?;
        let text = table.text.clone().into_owned();
        self.table.set(table);
        out.put(op::MODELS, 0, Str::NONE, Str::NONE);
        Ok(text)
    }

    /// 记下用到的单价，返回编号。每次都按主键查：库坏了会换成空的，记在内存里就再也不写了。
    fn price_id(&self, model: &str, price: &Price, time_ms: i64, out: &Out) -> Result<i64, String> {
        let id = fingerprint(model, price);
        let dollars = |v: u64| v as f64 / 1e6;
        let r = &price.rates;
        self.store_price(id, time_ms, model, &price.source, out, || json!({
            "in": dollars(r.input), "read": r.read.map(dollars), "write": r.write.map(dollars),
            "write_1h": r.write_1h.map(dollars), "out": dollars(r.output), "note": price.note, "over": price.over,
        }))
    }

    fn store_price(
        &self, id: i64, time_ms: i64, model: &str, source: &str, out: &Out, rates: impl FnOnce() -> Json,
    ) -> Result<i64, String> {
        let mut found = false;
        self.host.select("SELECT id FROM ft_cost_price WHERE id = ?1", &[id.into()], |_| found = true)?;
        if !found {
            let rates = rates().to_string();
            let row = [id.into(), time_ms.into(), model.into(), source.into(), rates.as_str().into()];
            out.row("price", &row);
        }
        Ok(id)
    }

    /// 单价先用手填的（渠道，再 default），没有才用价表里该型号的。
    fn search(&self, (manual, table): (&Manual, &Table), view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        let (seq, channel, official, sent, count, uncertain) = if view.detail_lost > 0 {
            let sent = view.request.model.text();
            (0, view.channel, None, sent, view.detail_lost, view.outcome == outcome::CANCELED)
        } else if let Some(last) = view.tries.items().last() {
            // 写入时只传可能收费的尝试，补算时只还原已选中的尝试。
            let uncertain = !elaina_plugin::search_billed(last.status, last.rule, view.outcome);
            let official = view.try_official(view.tries.items().len() - 1);
            (last.seq, last.channel, official, last.model_sent.text(), 1, uncertain)
        } else {
            return Ok(());
        };
        // 认名字和按词元计价一样：先官方名，没有价再看发出去的写法。
        let listed = || [official, sent].into_iter().flatten().find_map(|name| search_listed(table, name));
        let rate = if uncertain {
            None
        } else {
            let own = manual.search(channel).map(|rate| (rate, None));
            own.or_else(|| listed().map(|rate| (rate, Some(table.updated.clone()))))
        };
        let (amount, price, state) = match rate {
            None if uncertain => (None, None, State::Unknown),
            None => (None, None, State::Unpriced),
            Some((rate, listed)) => {
                let total = u128::from(rate) * u128::from(count);
                let amount = i64::try_from(total).ok();
                let state = if amount.is_some() { State::Exact } else { State::Capped };
                let kind = "/alpha/search";
                let note = match &listed {
                    _ if !view.late() => String::new(),
                    Some(date) => format!("late {date}"),
                    None => format!("late own {}", today()),
                };
                let rates = Rates { input: rate, output: 0, read: None, write: None, write_1h: None };
                let source = listed.unwrap_or_else(|| "manual".into());
                let snap = Price { rates, source, note, over: None };
                let price = self.store_price(fingerprint(kind, &snap), view.time_ms, kind, &snap.source, out, || {
                    json!({ "per_call": rate as f64 / 1e9, "note": snap.note })
                })?;
                (Some(amount.unwrap_or(i64::MAX)), Some(price), state)
            }
        };
        let id = view.request.id;
        out.row("", &[(id >> 10).into(), id.into(), seq.into(), amount.into(), price.into(), (state as u8).into()]);
        Ok(())
    }

    /// 算一笔，记一行。`prices` 是这笔账取的那一份手写价和价表：认名字和查价用同一份，中途换表也不会串。
    fn bill(
        &self,
        prices: (&Manual, &Table),
        view: &RecordView<'_>,
        (seq, channel, model): (u32, u32, &str),
        tokens: &Tokens,
        terms: Terms,
        out: &Out,
    ) -> Result<(), String> {
        let price = if tokens.state == MISSING { None } else { find(prices.0, prices.1, channel, model, terms, tokens) };
        let (cost, price, state) = match price {
            None if tokens.state == MISSING => (None, None, State::Unknown),
            None => (None, None, State::Unpriced),
            Some(price) => {
                let (pico, guessed) = charge(tokens, &price.rates);
                let (cost, capped) = nano(pico);
                // 价表没有这一档、按标准价算的，和用量不全一样：金额不能当准的。
                let untiered = price.note.split(", ").any(|part| part.starts_with("no "));
                let state = match (capped, tokens.state, guessed) {
                    (true, ..) => State::Capped,
                    _ if untiered || tokens.state == PARTIAL => State::Partial,
                    (_, _, true) => State::CacheGuessed,
                    _ => State::Exact,
                };
                (Some(cost), Some(self.price_id(model, &price, terms.time_ms, out)?), state)
            }
        };
        let id = view.request.id;
        out.row("", &[(id >> 10).into(), id.into(), seq.into(), cost.into(), price.into(), (state as u8).into()]);
        Ok(())
    }

    /// 可能产生费用的尝试交给计价。缺用量时费用未知。
    fn attempt(
        &self,
        prices: (&Manual, &Table),
        view: &RecordView<'_>,
        (at, t): (usize, &TryView<'_>),
        model: &str,
        out: &Out,
    ) -> Result<(), String> {
        // 按上游报的档位计价，没报才看请求里写的。
        let tier = [t.tier_reported, t.tier_sent]
            .iter()
            .find_map(Str::text)
            .map_or(Tier::Standard, |name| Tier::known(name).unwrap_or(Tier::Standard));
        let n = &t.tokens;
        let all = n.input.saturating_add(n.cache_read).saturating_add(n.cache_write);
        let context = view.try_context(at).unwrap_or(all);
        let terms = Terms { tier, context, time_ms: view.time_ms, late: view.late() };
        self.bill(prices, view, (t.seq, t.channel, model), n, terms, out)
    }
}

impl Plugin for Cost {
    const HOOKS: u32 = hook::RECORD | hook::TASK;
    type Convert = ();

    fn create(host: Host, text: &str) -> Result<Self, String> {
        let table = Table::parse(Cow::Borrowed(EMBEDDED)).map_err(|why| why.0.to_string())?;
        let built = table.updated.clone();
        let embedded =
            || Releases::parse(RELEASES, false).map(|(releases, _)| releases).map_err(|why| why.0.to_string());
        let (releases, embedded) = (Live::new(embedded()?), embedded()?);
        Ok(Cost { host, manual: Live::new(settings(text)?), table: Live::new(table), built, releases, embedded })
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
                Err(why) => why.0,
            },
            (task::FEED, Some("releases")) => match self.renew_releases(view, out) {
                Ok(None) => return Ok(()),
                Ok(Some(text)) => json!({ "save": text }),
                Err(why) => why.0,
            },
            (task::ACTION, Some("accept")) => json!({ "save": self.accept(view, out)? }),
            (task::ACTION, Some("prices")) => {
                let table = self.table.get();
                let mut all: Json = serde_json::from_str(&table.text).map_err(|e| e.to_string())?;
                json!({ "updated": &*table.updated, "models": all["models"].take(), "held": all["held"].take(), "own": &self.manual.get().own })
            }
            _ => return Ok(()),
        };
        out.put(op::RESULT, 0, answer.to_string().as_str().into(), Str::NONE);
        Ok(())
    }

    /// 正在用的那份价表里的官方名，内嵌的或下载的。发布日期先看下载的，再看内嵌的，最后看名字末尾。时间 O(型号数 × log 型号数)。
    fn models(&self) -> Result<String, String> {
        let (table, releases) = (self.table.get(), self.releases.get());
        let all = table.models.iter().map(|m| {
            let row = m.rows.iter().find(|r| r.tier == table::Tier::Standard && r.over == 0);
            // 皮美元每 token 换成美元每百万 token。
            let price = row.map(|r| (r.rates.input + r.rates.output) as f64 / 1e6);
            let released = releases.of(&m.vendor, &m.name).or_else(|| self.embedded.of(&m.vendor, &m.name));
            let released = released.map(str::to_owned).or_else(|| named(&m.name));
            let about = (m.about.is_some() || released.is_some()).then(|| {
                let (a, retires) =
                    m.about.as_ref().map_or((About::default(), None), |(a, retires)| (*a, retires.as_deref()));
                json!([a.context, a.output, a.can, a.efforts, a.thinks, a.effort, a.wire, retires, released])
            });
            json!({ "name": m.name, "vendor": m.vendor, "same": m.same, "price": price, "about": about })
        });
        Ok(all.collect::<Json>().to_string())
    }

    /// 时间 O(尝试数 × 档数)。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        let (manual, table) = (self.manual.get(), self.table.get());
        let prices: (&Manual, &Table) = (&manual, &table);
        match view.request.operation {
            operation::ALPHA_SEARCH => return self.search(prices, view, out),
            op if !operation::token_priced(op) => return Ok(()),
            _ => {}
        }
        if view.detail_lost > 0 {
            let model = view.request.model.text().unwrap_or_default();
            // 合起来的用量超过长上下文的门槛，不说明单个请求超过。档位也不知道。都按标准价。
            let terms = Terms { tier: Tier::Standard, context: 0, time_ms: view.time_ms, late: view.late() };
            return self.bill(prices, view, (0, view.channel, model), &view.tokens, terms, out);
        }
        view.tries.items().iter().enumerate().try_for_each(|(at, t)| {
            // 按官方名计价。用户给中转的写法单独定过价就照他的；官方名没有价（用户自己起的名字）就看原来的写法。
            let sent = t.model_sent.text().unwrap_or_default();
            let official = view.try_official(at).filter(|_| !manual.has(t.channel, sent));
            let model = official.filter(|name| priced(&manual, &table, t.channel, name)).unwrap_or(sent);
            self.attempt(prices, view, (at, t), model, out)
        })
    }
}

plugin!(Cost);
