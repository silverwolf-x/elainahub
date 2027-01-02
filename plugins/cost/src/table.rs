//! 价表的结构，和它存盘的写法。内嵌的和存盘的从文字读进来，下载的由 `models_dev` 直接换算成这个结构。
use std::collections::HashMap;
use std::iter::once;
use std::ops::Range;
use std::sync::Arc;

use elaina_plugin::{About, clock};
use serde_json::{Map, Value as Json, json};

use crate::names::key;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Tier {
    Standard,
    /// Anthropic 的快速模式。它自己的 `priority` 是预付容量，价格不变。
    Fast,
    Flex,
    Priority,
    Ultrafast,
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

impl Rates {
    /// 价表里的字段名和价。
    pub fn fields(&self) -> [(&'static str, Option<u64>); 5] {
        [
            ("in", Some(self.input)),
            ("read", self.read),
            ("write", self.write),
            ("write_1h", self.write_1h),
            ("out", Some(self.output)),
        ]
    }
}

/// 皮美元每 token 换成美元每百万 token。
pub fn dollars(pico: u64) -> f64 {
    pico as f64 / 1e6
}

/// 一档价格和它在什么条件下用。
#[derive(Clone, PartialEq, Eq, Debug)]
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
#[derive(Clone, PartialEq, Eq)]
pub struct Model {
    /// 官方名，原样。
    pub name: String,
    pub vendor: String,
    /// 同一个模型的其他官方写法：带日期的、别名。价格完全一样。
    pub same: Vec<String>,
    /// 标准价在最前，至少有它。
    pub rows: Vec<Row>,
    /// 对话里每次搜索另收多少纳美元。0 是不另收，`None` 是不知道。
    pub search: Option<u64>,
    /// 独立搜索接口每次多少纳美元。没写就同 `search`。分开是因为 DeepSeek 对话里的搜索只收 Token，独立搜索按次收。
    pub alpha_search: Option<u64>,
    /// 能力、来源有没有标弃用、发布日期。没写的是 `None`。
    pub about: Option<Details>,
    /// 价表里没了，沿用的是最后的价。写的是哪天没的。
    pub kept: Option<Arc<str>>,
}

pub type Details = (About, bool, Option<Box<str>>);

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
    /// 价格最后变动的日期，`2027-01-01`。
    pub updated: Arc<str>,
    /// 同一天，从 1970-01-01 数的天数。
    pub day: i64,
    /// 按名字排。
    pub models: Vec<Arc<Model>>,
    /// 沿用旧价的型号和原因，给界面看。
    pub held: Json,
    /// 有沿用旧价的型号时，下载的原样。用户点“用新价”时再并一次。
    pub offered: Vec<Arc<Model>>,
    /// 每种写法的键在 `models` 里的下标。
    index: HashMap<String, usize>,
}

pub fn pico(row: &Json, field: &str) -> Result<Option<u64>, String> {
    let Some(value) = row.get(field) else { return Ok(None) };
    let dollars = value.as_f64().filter(|v| (0.0..=1e6).contains(v));
    dollars.map(|v| Some((v * 1e6).round() as u64)).ok_or_else(|| format!("{field} = {value}"))
}

/// 每次多少美元，换成纳美元。
pub fn nano(row: &Json, field: &str) -> Result<Option<u64>, String> {
    let Some(value) = row.get(field) else { return Ok(None) };
    let dollars = value.as_f64().filter(|v| (0.0..=1e6).contains(v));
    dollars.map(|v| Some((v * 1e9).round() as u64)).ok_or_else(|| format!("{field} = {value}"))
}

/// 从 `shape` 那样的文字里取一段数字。只收数字，`+1` 这种不收。
fn part(text: &str, range: Range<usize>) -> Option<i64> {
    text.get(range).filter(|t| t.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()
}

/// `2027-01-01` → 从 1970-01-01 数的天数。没有的日子（2 月 30 日）不收。
fn day(text: &str) -> Option<i64> {
    if text.len() != 10 || text.get(4..5) != Some("-") || text.get(7..8) != Some("-") {
        return None;
    }
    let (year, month, day) = (part(text, 0..4)?, part(text, 5..7)?, part(text, 8..10)?);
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

/// Unix 毫秒 → `2026-12-28`。
pub fn date(ms: i64) -> String {
    let date = clock::date(ms);
    format!("{}-{:02}-{:02}", date / 10_000, date / 100 % 100, date % 100)
}

/// `moment` 反过来。
fn stamp(ms: i64) -> String {
    let second = ms.div_euclid(1000).rem_euclid(86_400);
    format!("{}T{:02}:{:02}:{:02}Z", date(ms), second / 3600, second / 60 % 60, second % 60)
}

fn span(pair: &Json) -> Option<(u16, u16)> {
    let at = |n: usize| u16::try_from(pair.get(n)?.as_u64()?).ok();
    let (from, to) = (at(0)?, at(1)?);
    (from < to && to <= 7 * 1440).then_some((from, to))
}

fn about(value: &Json) -> Option<Details> {
    let [context, output, can, efforts, thinks, effort, wire, deprecated, released] = value.as_array()?.as_slice() else {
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
    Some((about, deprecated.as_bool()?, released.as_str().map(Into::into)))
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

/// 有的才写。
fn put(all: &mut Map<String, Json>, name: &str, value: Option<Json>) {
    if let Some(value) = value {
        all.insert(name.to_owned(), value);
    }
}

impl Row {
    fn json(&self) -> Map<String, Json> {
        let mut all = Map::new();
        put(&mut all, "tier", (self.tier != Tier::Standard).then(|| self.tier.name().into()));
        put(&mut all, "over", (self.over > 0).then(|| self.over.into()));
        put(&mut all, "from", (self.from_ms > 0).then(|| stamp(self.from_ms).into()));
        put(&mut all, "week", (!self.week.is_empty()).then(|| json!(self.week)));
        for (name, pico) in self.rates.fields() {
            put(&mut all, name, pico.map(|pico| dollars(pico).into()));
        }
        all
    }
}

impl Model {
    /// 官方名和其他写法。
    pub fn names(&self) -> impl Iterator<Item = &String> {
        once(&self.name).chain(&self.same)
    }

    fn read(name: &str, entry: &Json) -> Result<Model, String> {
        let more = entry["more"].as_array().into_iter().flatten();
        let text = |v: &Json| v.as_str().map(str::to_owned);
        let same = match entry.get("same") {
            None => Some(Vec::new()),
            Some(all) => all.as_array().and_then(|all| all.iter().map(text).collect()),
        };
        Ok(Model {
            name: name.to_owned(),
            vendor: text(&entry["vendor"]).ok_or("vendor")?,
            same: same.ok_or("same")?,
            rows: once(entry).chain(more).map(row).collect::<Result<_, _>>()?,
            search: nano(entry, "search")?,
            alpha_search: nano(entry, "alpha_search")?,
            about: entry.get("about").map(|value| about(value).ok_or("about")).transpose()?,
            kept: entry["kept"].as_str().map(Into::into),
        })
    }

    /// `[context, output, can, efforts, thinks, effort, wire, deprecated, released]`，含义见 `elaina_plugin::About`。
    pub fn details(&self) -> Option<Json> {
        let (a, deprecated, released) = self.about.as_ref()?;
        Some(json!([a.context, a.output, a.can, a.efforts, a.thinks, a.effort, a.wire, deprecated, released]))
    }

    fn json(&self) -> Json {
        let mut rows = self.rows.iter().map(Row::json);
        let mut all = rows.next().unwrap_or_default();
        let more: Vec<_> = rows.collect();
        put(&mut all, "more", (!more.is_empty()).then(|| more.into()));
        put(&mut all, "vendor", Some(self.vendor.as_str().into()));
        put(&mut all, "same", (!self.same.is_empty()).then(|| json!(self.same)));
        put(&mut all, "search", self.search.map(|nano| (nano as f64 / 1e9).into()));
        put(&mut all, "alpha_search", self.alpha_search.map(|nano| (nano as f64 / 1e9).into()));
        put(&mut all, "about", self.details());
        put(&mut all, "kept", self.kept.as_deref().map(Json::from));
        all.into()
    }
}

/// 名字到条目，存盘和界面用的写法。
pub fn listed(models: &[Arc<Model>]) -> Json {
    models.iter().map(|model| (model.name.as_str(), model.json())).collect()
}

fn read(all: &Json) -> Result<Vec<Arc<Model>>, Why> {
    let one = |(name, entry): (&String, &Json)| {
        // 具体哪里不对不翻译：字段名和数字。
        let bad = |what: String| why("prices_entry", json!({ "model": name, "detail": what }));
        Model::read(name, entry).map(Arc::new).map_err(bad)
    };
    all.as_object().into_iter().flatten().map(one).collect()
}

impl Table {
    /// 日期不对、没有型号、同一种写法有两个价，就整份不要。时间 O(型号数 × log 型号数)，空间 O(写法数)。
    pub fn new(date: &str, mut models: Vec<Arc<Model>>, held: Json, offered: Vec<Arc<Model>>) -> Result<Table, Why> {
        let day = day(date).ok_or_else(|| why("prices_date", json!({ "date": date })))?;
        if models.is_empty() {
            return Err(why("prices_empty", json!({})));
        }
        models.sort_by(|a, b| a.name.cmp(&b.name));
        let mut index = HashMap::new();
        for (at, model) in models.iter().enumerate() {
            for name in model.names() {
                if let Some(old) = index.insert(key(name), at).map(|old: usize| &models[old])
                    && old.rows != model.rows
                {
                    return Err(why("prices_conflict", json!({ "model": name, "other": old.name })));
                }
            }
        }
        Ok(Table { updated: date.into(), day, models, held, offered, index })
    }

    /// 读内嵌的或存盘的。时间和空间都是 O(字节数)。
    pub fn parse(text: &str) -> Result<Table, Why> {
        let mut all: Json = serde_json::from_str(text)?;
        let held = all["held"].take();
        Table::new(all["updated"].as_str().unwrap_or_default(), read(&all["models"])?, held, read(&all["offered"])?)
    }

    /// 除了日期都一样。
    pub fn same_as(&self, other: &Table) -> bool {
        self.models == other.models && self.held == other.held && self.offered == other.offered
    }

    /// 存盘的内容，`parse` 反过来。
    pub fn text(&self) -> String {
        let (models, offered) = (listed(&self.models), listed(&self.offered));
        json!({ "updated": &*self.updated, "models": models, "held": self.held, "offered": offered }).to_string()
    }

    /// `key` 是 `names::key` 的结果。O(1)。
    pub fn model(&self, key: &str) -> Option<&Model> {
        self.index.get(key).map(|at| &*self.models[*at])
    }

    pub fn rows(&self, key: &str) -> Option<&[Row]> {
        self.model(key).map(|m| m.rows.as_slice())
    }
}
