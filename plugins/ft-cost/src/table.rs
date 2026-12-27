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

/// 一个官方模型。
pub struct Model {
    /// 官方名，原样。
    pub name: String,
    pub vendor: String,
    /// 同一个模型的其他官方写法：带日期的、别名。价格完全一样。
    pub same: Vec<String>,
    pub rows: Vec<Row>,
}

pub struct Table {
    /// 原文，界面要看时才再解析。
    pub text: Cow<'static, str>,
    /// 价格最后变动的日期，`2027-01-01`。
    pub updated: Arc<str>,
    pub models: Vec<Model>,
    /// 每种写法的键在 `models` 里的下标。
    index: HashMap<String, usize>,
}

fn pico(row: &Json, field: &str) -> Result<Option<u64>, String> {
    let Some(value) = row.get(field) else { return Ok(None) };
    let dollars = value.as_f64().filter(|v| (0.0..=1e6).contains(v));
    dollars.map(|v| Some((v * 1e6).round() as u64)).ok_or_else(|| format!("{field} 不对：{value}"))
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

/// 差到一百倍，多半是来源把单位写错了。
const WILD: u64 = 100;

impl Table {
    /// 有一处不对就整份不要。时间和空间都是 O(字节数)。
    pub fn parse(text: Cow<'static, str>) -> Result<Table, String> {
        let all: Json = serde_json::from_str(&text).map_err(|e| format!("价表不是有效的 JSON：{e}"))?;
        let updated = all["updated"].as_str().filter(|d| d.len() == 10).ok_or("价表没有 updated")?;
        let given = all["models"].as_object().filter(|m| !m.is_empty()).ok_or("价表里没有模型")?;
        let mut models: Vec<Model> = Vec::with_capacity(given.len());
        let mut index = HashMap::new();
        for (name, entry) in given {
            let more = entry["more"].as_array().into_iter().flatten();
            let rows = std::iter::once(entry).chain(more).map(row).collect::<Result<Vec<_>, _>>();
            let rows = rows.map_err(|why| format!("{name} 的 {why}"))?;
            let vendor = entry["vendor"].as_str().ok_or_else(|| format!("{name} 没有 vendor"))?.to_owned();
            let text = |v: &Json| v.as_str().map(str::to_owned);
            let same = match entry.get("same") {
                None => Some(Vec::new()),
                Some(all) => all.as_array().and_then(|all| all.iter().map(text).collect()),
            };
            let same: Vec<String> = same.ok_or_else(|| format!("{name} 的 same 不对"))?;
            for each in std::iter::once(name).chain(&same) {
                if let Some(old) = index.insert(key(each), models.len()).and_then(|at: usize| models.get(at))
                    && old.rows != rows
                {
                    return Err(format!("{each} 和 {} 是同一个键，价格却不同", old.name));
                }
            }
            models.push(Model { name: name.clone(), vendor, same, rows });
        }
        let updated = updated.into();
        Ok(Table { text, updated, models, index })
    }

    /// 和正在用的 `now` 比：价钱突然没了，或差一百倍以上，就整份不要。新型号没有旧价，拿它自己的标准价比各档。
    /// 时间 O(档数)。
    pub fn believable(&self, now: &Table) -> Result<(), String> {
        for model in &self.models {
            let Some(base) = now.rows(&key(&model.name)).unwrap_or(&model.rows).first() else { continue };
            for row in &model.rows {
                let (old, new) = (&base.rates, &row.rates);
                let pairs = [
                    ("in", Some(old.input), Some(new.input)),
                    ("out", Some(old.output), Some(new.output)),
                    ("read", old.read, new.read),
                    ("write", old.write, new.write),
                    ("write_1h", old.write_1h, new.write_1h),
                ];
                for (field, old, new) in pairs {
                    let (Some(old @ 1..), Some(new)) = (old, new) else { continue };
                    // 缓存可以变成免费的，输入和输出不会。
                    let gone = new == 0 && matches!(field, "in" | "out");
                    if gone || new > 0 && (new / WILD >= old || old / WILD >= new) {
                        let dollars = |v: u64| v as f64 / 1e6;
                        let (old, new) = (dollars(old), dollars(new));
                        return Err(format!("{} 的 {field} 从 {old} 美元变成 {new} 美元，不像真的", model.name));
                    }
                }
            }
        }
        Ok(())
    }

    /// `key` 是 `names::key` 的结果。O(1)。
    pub fn rows(&self, key: &str) -> Option<&[Row]> {
        self.index.get(key).and_then(|at| self.models.get(*at)).map(|m| m.rows.as_slice())
    }
}
