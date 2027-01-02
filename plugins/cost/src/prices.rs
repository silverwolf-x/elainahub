//! 价表、手写价格和选哪一档。
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use elaina_plugin::{Tokens, clock};
use serde_json::Value as Json;

use crate::names::key;
use crate::table::{Model, Rates, Row, Table, Tier, date, nano, pico};

const WEEK: i64 = 7 * 1440;
/// 1970-01-01 是星期四。周一零点算 0。
const EPOCH_MINUTE: i64 = 3 * 1440;

// DeepSeek 中国法定节假日全天按空闲价，只列周一到周五的放假日。
// https://api-docs.deepseek.com/quick_start/pricing
// https://www.gov.cn/zhengce/content/202611/content_7085101.htm
// 每年国务院公布放假安排后，按升序补入下一年的日期。
const DEEPSEEK_HOLIDAYS: &[i64] = &[
    20270101, 20270205, 20270208, 20270209, 20270210, 20270211, 20270212, 20270405, 20270503, 20270504,
    20270505, 20270609, 20270915, 20271001, 20271004, 20271005, 20271006, 20271007,
];

impl Row {
    fn open(&self, minute: i64) -> bool {
        self.week.is_empty() || self.week.iter().any(|(from, to)| (i64::from(*from)..i64::from(*to)).contains(&minute))
    }
}

/// 决定用哪一档的几件事。
#[derive(Clone, Copy)]
pub struct Terms {
    pub tier: Tier,
    /// 输入总量，含缓存。
    pub context: u64,
    pub time_ms: i64,
    /// 是事后补算的，要在说明里写出用的是哪天的价。
    pub late: bool,
}

/// 先看生效时间，再看长上下文，再看档位，最后看空闲时段。O(档数)，档数至多十几。
fn pick(rows: &[Row], Terms { tier, context, time_ms, .. }: Terms, holiday: bool) -> Option<&Row> {
    // OpenAI 把 `priority` 改名叫 `fast`，新模型的响应里写 `fast`，价表还叫 `priority`。
    let renamed = tier == Tier::Fast && !rows.iter().any(|r| r.tier == Tier::Fast);
    let tier = if renamed { Tier::Priority } else { tier };
    let minute = (time_ms.div_euclid(60_000) + EPOCH_MINUTE).rem_euclid(WEEK);
    let since = rows.iter().map(|r| r.from_ms).filter(|from| *from <= time_ms).max()?;
    rows.iter()
        .filter(|r| r.from_ms == since && (r.over == 0 || context > r.over) && (holiday || r.open(minute)))
        .filter(|r| r.tier == tier || r.tier == Tier::Standard)
        .max_by_key(|r| (r.over, r.tier == tier, !r.week.is_empty()))
}

/// 去掉日期后缀和 `-latest`。只在原名查不到时用。
fn undated(name: &str) -> Option<&str> {
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-');
    let mut cut = None;
    // 从短到长试，后缀里数字够三位才算日期。
    for (at, _) in name.rmatch_indices('-').take_while(|(at, _)| *at >= base.len()) {
        if name[at..].bytes().filter(u8::is_ascii_digit).count() >= 3 {
            cut = Some(&name[..at]);
            break;
        }
    }
    cut.or_else(|| name.strip_suffix("-latest")).filter(|rest| !rest.is_empty())
}

fn listed<'a>(table: &'a Table, model: &str) -> Option<&'a Model> {
    let mut name = model;
    loop {
        if let Some(found) = table.model(name) {
            return Some(found);
        }
        name = undated(name)?;
    }
}

/// 用户给一个模型写的价。没写的那几项用价表的。
#[derive(Clone, Copy, Default)]
struct Own {
    rates: Option<Rates>,
    search: Option<u64>,
    alpha_search: Option<u64>,
}

impl Own {
    /// `输入/输出/…` 一串文字，或 `{in, out, read?, write?, write_1h?, search?, alpha_search?}`；对象里可以只有搜索价。
    fn read(value: &Json) -> Option<Own> {
        let Some(all) = value.as_object() else {
            // 只填一个 0 是确认免费。插件设置页把它存成数字。
            let free = value.as_f64() == Some(0.0) || value.as_str().is_some_and(|t| t.trim() == "0");
            let parts = if free { "0/0" } else { value.as_str()? }.split('/');
            let prices: Vec<u64> = parts
                .map(|p| p.trim().parse::<f64>().ok().filter(|v| (0.0..=1e6).contains(v)))
                .map(|p| p.map(|dollars| (dollars * 1e6).round() as u64))
                .collect::<Option<_>>()?;
            if !(2..=5).contains(&prices.len()) {
                return None;
            }
            let rest = |at: usize| prices.get(at).copied();
            let rates = Rates { input: prices[0], output: prices[1], read: rest(2), write: rest(3), write_1h: rest(4) };
            return Some(Own { rates: Some(rates), ..Own::default() });
        };
        const FIELDS: [&str; 7] = ["in", "out", "read", "write", "write_1h", "search", "alpha_search"];
        if all.is_empty() || all.keys().any(|k| !FIELDS.contains(&k.as_str())) {
            return None;
        }
        let token = |field| pico(value, field).ok();
        let rates = if FIELDS[..5].iter().any(|field| all.contains_key(*field)) {
            Some(Rates {
                input: token("in")??,
                output: token("out")??,
                read: token("read")?,
                write: token("write")?,
                write_1h: token("write_1h")?,
            })
        } else {
            None
        };
        Some(Own { rates, search: nano(value, "search").ok()?, alpha_search: nano(value, "alpha_search").ok()? })
    }
}

/// 用户写的价格。键是模型，或 `渠道编号/模型`。
#[derive(Default)]
pub struct Manual {
    rates: HashMap<String, Own>,
    searches: HashMap<u32, u64>,
    /// 配置里的原样，给界面看。
    pub own: Json,
}

impl Manual {
    pub fn parse(map: &Json, search: &Json) -> Result<Manual, String> {
        let mut all = HashMap::new();
        for (name, text) in map.as_object().into_iter().flatten() {
            let own = Own::read(text).ok_or_else(|| elaina_plugin::said!("price_bad", model = name).to_string())?;
            let name = name.trim();
            let channel = name.split_once('/').and_then(|(id, model)| Some((id.parse::<u32>().ok()?, model)));
            all.insert(channel.map_or_else(|| key(name), |(id, model)| format!("{id}/{}", key(model))), own);
        }
        let mut searches = HashMap::new();
        for (channel, usd) in search.as_object().into_iter().flatten() {
            let bad = || elaina_plugin::said!("search_price_bad", channel = channel).to_string();
            let id = if channel == "default" {
                0
            } else {
                channel.parse::<u32>().ok().filter(|id| *id != 0).ok_or_else(bad)?
            };
            let amount = usd.as_f64().filter(|usd| (0.0..=1e6).contains(usd)).ok_or_else(bad)?;
            if searches.insert(id, (amount * 1e9).round() as u64).is_some() {
                return Err(bad());
            }
        }
        Ok(Manual { rates: all, searches, own: map.clone() })
    }

    /// 手写的每次搜索价。独立搜索先看按渠道写的那份，再看模型自己的。`names` 是这次尝试的几种写法。
    pub fn search(&self, channel: u32, names: [Option<&str>; 2], alone: bool) -> Option<u64> {
        let channel_wide = || self.searches.get(&channel).or_else(|| self.searches.get(&0)).copied();
        alone.then(channel_wide).flatten().or_else(|| {
            let of = |own: Own| own.alpha_search.filter(|_| alone).or(own.search);
            names.into_iter().flatten().find_map(|name| self.find(channel, &key(name), of))
        })
    }

    /// 用户给这个写法单独定过价。
    pub fn has(&self, channel: u32, model: &str) -> bool {
        self.find(channel, &key(model), |own| own.rates).is_some()
    }

    /// 先看这个渠道写的，没写这一项再看不分渠道的。
    fn find<T>(&self, channel: u32, model: &str, of: impl Fn(Own) -> Option<T>) -> Option<T> {
        if self.rates.is_empty() {
            return None;
        }
        let own = |name: &str| self.rates.get(name).copied().and_then(&of);
        own(&format!("{channel}/{model}")).or_else(|| own(model))
    }
}

/// 这个名字有没有价：用户定的，或价表里的。O(1)。
pub fn priced(manual: &Manual, table: &Table, channel: u32, model: &str) -> bool {
    let model = key(model);
    manual.find(channel, &model, |own| own.rates).is_some() || listed(table, &model).is_some()
}

/// 价表里这个型号每次搜索的价，单位纳美元。`alone` 是独立搜索接口。
pub fn search_listed(table: &Table, model: &str, alone: bool) -> Option<u64> {
    let model = listed(table, &key(model))?;
    model.alpha_search.filter(|_| alone).or(model.search)
}

/// 查到的价，和给人看的来源说明。
pub struct Price {
    pub rates: Rates,
    pub source: Arc<str>,
    pub note: String,
    pub over: Option<u64>,
}

/// 本机日期。
pub(crate) fn today() -> String {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    date(clock::local_ms(ms))
}

/// 时间 O(档数)。
pub fn find(manual: &Manual, table: &Table, channel: u32, model: &str, terms: Terms, tokens: &Tokens) -> Option<Price> {
    let model = key(model);
    if let Some(rates) = manual.find(channel, &model, |own| own.rates) {
        let note = if terms.late { format!("late own {}", today()) } else { String::new() };
        return Some(Price { rates, source: "manual".into(), note, over: None });
    }
    let rows = listed(table, &model)?.rows.as_slice();
    // 高峰时段内，北京日期和 UTC 日期相同。
    let holiday = model.starts_with("deepseek-") && DEEPSEEK_HOLIDAYS.binary_search(&clock::date(terms.time_ms)).is_ok();
    let row = pick(rows, terms, holiday)?;
    let amount = |r: &Row| crate::nano(crate::charge(tokens, &r.rates).0).0;
    let cheaper = |other: &Row| amount(other) < amount(row);
    let mut note = Vec::new();
    if row.tier != Tier::Standard {
        // 写上游报的叫法：`fast` 借用 `priority` 价时仍写 `fast`。
        note.push(terms.tier.name().to_owned());
    } else if terms.tier != Tier::Standard {
        note.push(format!("no {} price", terms.tier.name()));
    }
    let mut over = None;
    if row.over > 0 {
        note.push(if row.over.is_multiple_of(1000) {
            format!("> {}k", row.over / 1000)
        } else {
            format!("> {}", row.over)
        });
        if pick(rows, Terms { context: 0, ..terms }, holiday).is_some_and(cheaper) {
            over = Some(row.over);
        }
    }
    if !row.week.is_empty() {
        note.push("off-peak".to_owned());
    } else if rows.iter().any(|r| {
        !r.week.is_empty() && r.from_ms == row.from_ms && r.tier == row.tier && r.over == row.over && cheaper(r)
    }) {
        note.push("peak".to_owned());
    }
    if terms.late {
        note.push(format!("late {}", table.updated));
    }
    Some(Price { rates: row.rates, source: table.updated.clone(), note: note.join(", "), over })
}
