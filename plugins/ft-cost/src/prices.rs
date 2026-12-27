//! 价表、手写价格和选哪一档。
use std::collections::HashMap;

use serde_json::Value as Json;

use crate::names::key;

include!(concat!(env!("OUT_DIR"), "/prices.rs"));

const WEEK: i64 = 7 * 1440;
/// 1970-01-01 是星期四。周一零点算 0。
const EPOCH_MINUTE: i64 = 3 * 1440;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    Standard,
    Flex,
    Priority,
    Ultrafast,
    /// Anthropic 的快速模式。它自己的 `priority` 是预付容量，价格不变。
    Fast,
}

impl Tier {
    pub fn of(name: &str) -> Tier {
        let known = [Tier::Flex, Tier::Priority, Tier::Ultrafast, Tier::Fast];
        known.into_iter().find(|t| t.name().eq_ignore_ascii_case(name)).unwrap_or(Tier::Standard)
    }

    pub fn name(self) -> &'static str {
        match self {
            Tier::Standard => "standard",
            Tier::Flex => "flex",
            Tier::Priority => "priority",
            Tier::Ultrafast => "ultrafast",
            Tier::Fast => "fast",
        }
    }
}

/// 每个 token 多少皮美元。`None` 是不知道。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rates {
    pub input: u64,
    pub read: Option<u64>,
    pub write: Option<u64>,
    pub write_1h: Option<u64>,
    pub output: u64,
}

/// 一档价格和它在什么条件下用。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Row {
    pub tier: Tier,
    /// 输入总量超过它才用。
    pub over: u64,
    /// 从什么时候起用。
    pub from_ms: i64,
    /// 只在一周的这些分钟里用（UTC，周一零点是 0）。空的表示一直用。
    pub week: &'static [(u16, u16)],
    pub rates: Rates,
}

impl Row {
    fn open(&self, minute: i64) -> bool {
        self.week.is_empty() || self.week.iter().any(|(from, to)| (i64::from(*from)..i64::from(*to)).contains(&minute))
    }
}

/// 决定用哪一档的三件事。
#[derive(Clone, Copy)]
pub struct Terms {
    pub tier: Tier,
    /// 输入总量，含缓存。
    pub context: u64,
    pub time_ms: i64,
}

/// 先看生效时间，再看长上下文，再看档位，最后看低谷时段。O(档数)，档数至多十几。
fn pick(rows: &'static [Row], Terms { tier, context, time_ms }: Terms) -> Option<&'static Row> {
    let minute = (time_ms.div_euclid(60_000) + EPOCH_MINUTE).rem_euclid(WEEK);
    let since = rows.iter().map(|r| r.from_ms).filter(|from| *from <= time_ms).max()?;
    rows.iter()
        .filter(|r| r.from_ms == since && (r.over == 0 || context > r.over) && r.open(minute))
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

fn embedded(model: &str) -> Option<&'static [Row]> {
    let find = |name: &str| PRICES.binary_search_by(|(known, _)| (*known).cmp(name)).ok().map(|at| PRICES[at].1);
    let mut name = model;
    loop {
        if let Some(rows) = find(name) {
            return Some(rows);
        }
        name = undated(name)?;
    }
}

/// 用户写的价格。键是模型，或 `渠道编号/模型`。
#[derive(Default)]
pub struct Manual(HashMap<String, Rates>);

impl Manual {
    pub fn parse(map: &Json) -> Result<Manual, String> {
        let mut all = HashMap::new();
        for (name, text) in map.as_object().into_iter().flatten() {
            let bad = || format!("{name} 的价格写得不对，要写成 输入/输出/缓存读/缓存写/1 小时缓存写，例如 3/15/0.3");
            let parts = text.as_str().ok_or_else(bad)?.split('/');
            let prices: Option<Vec<u64>> = parts
                .map(|p| p.trim().parse::<f64>().ok().filter(|v| (0.0..=1e6).contains(v)))
                .map(|p| p.map(|dollars| (dollars * 1e6).round() as u64))
                .collect();
            let prices = prices.filter(|p| (2..=5).contains(&p.len())).ok_or_else(bad)?;
            let rest = |at: usize| prices.get(at).copied();
            let rates = Rates { input: prices[0], output: prices[1], read: rest(2), write: rest(3), write_1h: rest(4) };
            let name = name.trim();
            let channel = name.split_once('/').and_then(|(id, model)| Some((id.parse::<u32>().ok()?, model)));
            all.insert(channel.map_or_else(|| key(name), |(id, model)| format!("{id}/{}", key(model))), rates);
        }
        Ok(Manual(all))
    }

    /// 用户给这个写法单独定过价。
    pub fn has(&self, channel: u32, model: &str) -> bool {
        self.find(channel, &key(model)).is_some()
    }

    fn find(&self, channel: u32, model: &str) -> Option<Rates> {
        if self.0.is_empty() {
            return None;
        }
        self.0.get(&format!("{channel}/{model}")).or_else(|| self.0.get(model)).copied()
    }
}

/// 查到的价，和给人看的来源说明。
pub struct Price {
    pub rates: Rates,
    pub source: &'static str,
    pub note: String,
}

/// 时间 O(log 模型数)，加上档数。
pub fn find(manual: &Manual, channel: u32, model: &str, terms: Terms) -> Option<Price> {
    let model = key(model);
    if let Some(rates) = manual.find(channel, &model) {
        return Some(Price { rates, source: "手写", note: String::new() });
    }
    let row = pick(embedded(&model)?, terms)?;
    let mut note = Vec::new();
    if row.tier != Tier::Standard {
        note.push(row.tier.name().to_owned());
    } else if terms.tier != Tier::Standard {
        note.push(format!("no {} price", terms.tier.name()));
    }
    if row.over > 0 {
        note.push(format!("> {}k", row.over / 1000));
    }
    if !row.week.is_empty() {
        note.push("off-peak".to_owned());
    }
    Some(Price { rates: row.rates, source: UPDATED, note: note.join(", ") })
}
