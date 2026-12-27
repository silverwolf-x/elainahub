//! 读价表。编译时拿它检查内嵌的那份，运行时拿它读内嵌的和下载的，规则只有一套。
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use serde_json::Value as Json;

use crate::names::key;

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
    pub fn known(name: &str) -> Option<Tier> {
        let all = [Tier::Flex, Tier::Priority, Tier::Ultrafast, Tier::Fast];
        all.into_iter().find(|t| t.name().eq_ignore_ascii_case(name))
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

/// 每个 token 多少皮美元，等于每百万 token 的美元数乘一百万。`None` 是不知道。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rates {
    pub input: u64,
    pub read: Option<u64>,
    pub write: Option<u64>,
    pub write_1h: Option<u64>,
    pub output: u64,
}

/// 一档价格和它在什么条件下用。
#[derive(PartialEq, Eq, Debug)]
pub struct Row {
    pub tier: Tier,
    /// 输入总量超过它才用。
    pub over: u64,
    /// 从什么时候起用。
    pub from_ms: i64,
    /// 只在一周的这些分钟里用（UTC，周一零点是 0）。空的表示一直用。
    pub week: Vec<(u16, u16)>,
    pub rates: Rates,
}

pub struct Table {
    /// 原文，界面要看时才再解析。
    pub text: Cow<'static, str>,
    /// 价格最后变动的日期，`2027-01-01`。
    pub updated: Arc<str>,
    pub models: HashMap<String, Vec<Row>>,
}

fn pico(row: &Json, field: &str) -> Result<Option<u64>, String> {
    let Some(value) = row.get(field) else { return Ok(None) };
    let dollars = value.as_f64().filter(|v| (0.0..=1e6).contains(v));
    dollars.map(|v| Some((v * 1e6).round() as u64)).ok_or_else(|| format!("{field} 不对：{row}"))
}

/// `2027-01-01T08:00:00Z` → Unix 毫秒。
fn moment(text: &str) -> Option<i64> {
    if text.len() != 20 || !text.ends_with('Z') {
        return None;
    }
    let part = |range: Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (part(0..4)?, part(5..7)?, part(8..10)?);
    // 从三月起算，闰日落在年末。
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1 - 719_468;
    Some(((days * 24 + part(11..13)?) * 60 + part(14..16)?) * 60_000 + part(17..19)? * 1000)
}

fn span(pair: &Json) -> Option<(u16, u16)> {
    let at = |n: usize| u16::try_from(pair.get(n)?.as_u64()?).ok();
    let (from, to) = (at(0)?, at(1)?);
    (from < to && to <= 7 * 1440).then_some((from, to))
}

fn row(row: &Json) -> Result<Row, String> {
    let must = |field| pico(row, field)?.ok_or_else(|| format!("缺 {field}：{row}"));
    let bad = |what: &str| format!("{what} 不对：{row}");
    Ok(Row {
        tier: match row.get("tier") {
            None => Tier::Standard,
            Some(name) => name.as_str().and_then(Tier::known).ok_or_else(|| bad("tier"))?,
        },
        over: row.get("over").map_or(Some(0), Json::as_u64).ok_or_else(|| bad("over"))?,
        from_ms: row.get("from").map_or(Some(0), |v| moment(v.as_str()?)).ok_or_else(|| bad("from"))?,
        week: match row.get("week") {
            None => Vec::new(),
            Some(all) => {
                let spans = all.as_array().and_then(|all| all.iter().map(span).collect::<Option<Vec<_>>>());
                spans.filter(|all| !all.is_empty()).ok_or_else(|| bad("week"))?
            }
        },
        rates: Rates {
            input: must("in")?,
            read: pico(row, "read")?,
            write: pico(row, "write")?,
            write_1h: pico(row, "write_1h")?,
            output: must("out")?,
        },
    })
}

impl Table {
    /// 有一处不对就整份不要。时间和空间都是 O(字节数)。
    pub fn parse(text: Cow<'static, str>) -> Result<Table, String> {
        let all: Json = serde_json::from_str(&text).map_err(|e| format!("价表不是有效的 JSON：{e}"))?;
        let updated = all["updated"].as_str().filter(|d| d.len() == 10).ok_or("价表没有 updated")?;
        let given = all["models"].as_object().filter(|m| !m.is_empty()).ok_or("价表里没有模型")?;
        let mut models = HashMap::with_capacity(given.len());
        for (name, entry) in given {
            let more = entry["more"].as_array().into_iter().flatten();
            let rows = std::iter::once(entry).chain(more).map(row).collect::<Result<Vec<_>, _>>();
            let rows = rows.map_err(|why| format!("{name} 的 {why}"))?;
            let key = key(name);
            if models.get(&key).is_some_and(|old| *old != rows) {
                return Err(format!("{name} 和另一个模型是同一个键，价格却不同"));
            }
            models.insert(key, rows);
        }
        let updated = updated.into();
        Ok(Table { text, updated, models })
    }
}
