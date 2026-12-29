//! 读价表。编译时拿它检查内嵌的那份，运行时拿它读内嵌的和下载的，规则只有一套。
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use elaina_plugin::About;
use serde_json::{Value as Json, json};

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

/// 一个官方模型。
pub struct Model {
    /// 官方名，原样。
    pub name: String,
    pub vendor: String,
    /// 同一个模型的其他官方写法：带日期的、别名。价格完全一样。
    pub same: Vec<String>,
    pub rows: Vec<Row>,
    pub about: Option<Card>,
}

pub struct Card {
    pub info: About,
    pub retires: Option<Box<str>>,
    pub released: Option<Box<str>>,
}

/// 不收的原因，形状同 `said!` 的结果。
#[derive(Debug)]
pub struct Why(pub Json);

pub fn why(key: &str, args: Json) -> Why {
    Why(json!({ "key": key, "args": args }))
}

impl From<serde_json::Error> for Why {
    fn from(e: serde_json::Error) -> Why {
        why("prices_not_json", json!({ "line": e.line(), "column": e.column() }))
    }
}

pub struct Table {
    /// 原文，界面要看时才再解析。
    pub text: Cow<'static, str>,
    /// 价格最后变动的日期，`2027-01-01`。
    pub updated: Arc<str>,
    /// 同一天，从 1970-01-01 数的天数。
    pub day: i64,
    /// 是 `merge` 并好存下来的，不是刚下载的。
    pub checked: bool,
    pub models: Vec<Model>,
    /// 每种写法的键在 `models` 里的下标。
    index: HashMap<String, usize>,
}

fn pico(row: &Json, field: &str) -> Result<Option<u64>, String> {
    let Some(value) = row.get(field) else { return Ok(None) };
    let dollars = value.as_f64().filter(|v| (0.0..=1e6).contains(v));
    dollars.map(|v| Some((v * 1e6).round() as u64)).ok_or_else(|| format!("{field} = {value}"))
}

/// 从 `shape` 那样的文字里取一段数字。只收数字，`+1` 这种不收。
fn part(text: &str, range: Range<usize>) -> Option<i64> {
    text.get(range).filter(|t| t.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()
}

/// `2027-01-01` → 从 1970-01-01 数的天数。没有的日子（2 月 30 日）不收。
pub fn day(text: &str) -> Option<i64> {
    if text.len() != 10 || text.get(4..5) != Some("-") || text.get(7..8) != Some("-") {
        return None;
    }
    let (year, month, day) = (part(text, 0..4)?, part(text, 5..7)?, part(text, 8..10)?);
    if year == 0 {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let longest = match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=longest).contains(&day) {
        return None;
    }
    // 从三月起算，闰日落在年末。
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    Some(365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1 - 719_468)
}

/// `2027-01-01T08:00:00Z` → Unix 毫秒。
pub fn moment(text: &str) -> Option<i64> {
    if text.len() != 20 || !text.ends_with('Z') {
        return None;
    }
    let days = day(text.get(..10)?)?;
    let (hour, minute, second) = (part(text, 11..13)?, part(text, 14..16)?, part(text, 17..19)?);
    let real = hour < 24 && minute < 60 && second < 60;
    real.then_some(((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000)
}

fn span(pair: &Json) -> Option<(u16, u16)> {
    let at = |n: usize| u16::try_from(pair.get(n)?.as_u64()?).ok();
    let (from, to) = (at(0)?, at(1)?);
    (from < to && to <= 7 * 1440).then_some((from, to))
}

fn about(value: &Json) -> Option<Card> {
    let [context, output, can, efforts, thinks, effort, wire, retires, released] = value.as_array()?.as_slice() else {
        return None;
    };
    let wide = |v: &Json| u32::try_from(v.as_u64()?).ok();
    let narrow = |v: &Json| u8::try_from(v.as_u64()?).ok();
    let about = About {
        context: wide(context)?,
        output: wide(output)?,
        can: u16::try_from(can.as_u64()?).ok()?,
        efforts: narrow(efforts)?,
        thinks: narrow(thinks)?,
        effort: narrow(effort)?,
        wire: narrow(wire)?,
    };
    let retires = match retires {
        Json::Null => None,
        date => Some(date.as_str()?.into()),
    };
    let released = match released {
        Json::Null => None,
        Json::String(date) => Some(date.as_str().into()),
        other => Some(other.to_string().into()),
    };
    Some(Card { info: about, retires, released })
}

fn row(row: &Json) -> Result<Row, String> {
    let must = |field| pico(row, field)?.ok_or_else(|| field.to_owned());
    let bad = |what: &str| format!("{what} = {}", row[what]);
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
    pub fn parse(text: Cow<'static, str>) -> Result<Table, Why> {
        let all: Json = serde_json::from_str(&text)?;
        let date = all["updated"].as_str().unwrap_or_default();
        let day = day(date).ok_or_else(|| {
            why("prices_date", json!({ "date": date }))
        })?;
        let given = all["models"].as_object().filter(|m| !m.is_empty());
        let given = given.ok_or_else(|| why("prices_empty", json!({})))?;
        let mut models: Vec<Model> = Vec::with_capacity(given.len());
        let mut index = HashMap::new();
        for (name, entry) in given {
            // 具体哪里不对不翻译：字段名和数字。
            let bad = |what: String| why("prices_entry", json!({ "model": name, "detail": what }));
            let more = entry["more"].as_array().into_iter().flatten();
            let rows = std::iter::once(entry).chain(more).map(row).collect::<Result<Vec<_>, _>>().map_err(bad)?;
            let vendor = entry["vendor"].as_str().ok_or_else(|| bad("vendor".to_owned()))?.to_owned();
            let text = |v: &Json| v.as_str().map(str::to_owned);
            let same = match entry.get("same") {
                None => Some(Vec::new()),
                Some(all) => all.as_array().and_then(|all| all.iter().map(text).collect()),
            };
            let same: Vec<String> = same.ok_or_else(|| bad("same".to_owned()))?;
            for each in std::iter::once(name).chain(&same) {
                if let Some(old) = index.insert(key(each), models.len()).and_then(|at: usize| models.get(at))
                    && old.rows != rows
                {
                    return Err(why("prices_conflict", json!({ "model": each, "other": old.name })));
                }
            }
            let about = match entry.get("about") {
                None => None,
                Some(value) => Some(about(value).ok_or_else(|| bad("about".to_owned()))?),
            };
            models.push(Model { name: name.clone(), vendor, same, rows, about });
        }
        let (updated, checked) = (date.into(), all["checked"] == true);
        Ok(Table { text, updated, day, checked, models, index })
    }

    /// `key` 是 `names::key` 的结果。O(1)。
    pub fn rows(&self, key: &str) -> Option<&[Row]> {
        self.index.get(key).and_then(|at| self.models.get(*at)).map(|m| m.rows.as_slice())
    }
}
