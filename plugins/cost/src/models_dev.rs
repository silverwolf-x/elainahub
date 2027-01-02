//! 把 models.dev v2 的模型表换算成 `Table::parse` 读的形状。一次只读一个型号，别的供应商和用不到的字段直接跳过。
//! 只收各家官方的文本模型，标了弃用的也收：中转可能还在提供。换算不了的型号整个不要，`merge` 会沿用它的旧价并标出来。
//!
//! 来源用“标准价 + 条件覆盖 + 条件倍数”写价。这里先找出所有会换价的分界点（档位、输入量、日期、一周里的时刻），
//! 再逐格算出价钱，所以条件怎么组合都对。出现不认识的条件就不收这个型号，不猜。
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::iter::once;

use elaina_plugin::about::{self, CAN, EFFORTS};
use serde::de::{Deserialize, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::{Map, Value as Json, json};

use crate::names::key;
use crate::table::{Tier, Why, moment, why};

/// 供应商，和它自己的模型名怎么开头。别家也会托管这些模型，价格不是官方价，所以名字像别家的不收。
const VENDORS: [(&str, &[&str]); 12] = [
    ("anthropic", &["claude"]),
    ("openai", &["gpt", "chatgpt", "codex"]),
    ("google", &["gemini", "gemma"]),
    ("deepseek", &["deepseek"]),
    ("moonshotai", &["kimi", "moonshot"]),
    ("zai", &["glm", "zai-glm"]),
    ("minimax", &["minimax"]),
    ("xai", &["grok"]),
    ("xiaomi", &["mimo"]),
    ("meta", &["llama", "muse"]),
    ("mistral", &["mistral", "ministral", "magistral", "codestral", "devstral", "pixtral", "voxtral"]),
    ("alibaba", &["qwen", "qwq", "qvq"]),
];
/// 不按文本词元计价的。
const NOT_TEXT: [&str; 10] =
    ["audio", "realtime", "tts", "image", "live", "lyria", "robotics", "omni", "transcribe", "deep-research"];
/// 官网写明由 `deepseek-flash` 代答、按它收费的写法，中转还常用。
/// <https://api-docs.deepseek.com/quick_start/pricing>
const FLASH: &str = "deepseek-flash";
const FLASH_NAMES: [&str; 3] = ["deepseek-v4-flash", "deepseek-v4-flash-vision-exp", "deepseek-v4.1-flash"];

/// 一个型号里要看的字段。
const WANTED: [&str; 8] =
    ["type", "status", "release_date", "cost", "limit", "capabilities", "modalities", "api"];

/// 价表里的字段名，它在来源的哪一边、哪个位置。写了几处的取第一处。
/// 分开写了隐式和显式缓存的（千问），读价取隐式那个；写价只有显式缓存才有。12 小时缓存写没有对应的用量，不收。
const FIELDS: [(&str, &str, &[&str]); 5] = [
    ("in", "input", &["/price"]),
    ("read", "input", &["/cache/read", "/cache/explicit/read"]),
    (
        "write",
        "input",
        &[
            "/cache/write",
            "/cache/write/5m",
            "/cache/write/30m",
            "/cache/explicit/write",
            "/cache/explicit/write/5m",
            "/cache/explicit/write/30m",
        ],
    ),
    ("write_1h", "input", &["/cache/write/1h", "/cache/explicit/write/1h"]),
    ("out", "output", &["/price"]),
];
/// 每百万词元多少美元，按 `FIELDS` 的顺序。
type Prices = [Option<f64>; 5];

const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const DAY: u64 = 1440;

fn list(all: &Json) -> &[Json] {
    all.as_array().map_or(&[], Vec::as_slice)
}

/// 算价时的情形。区域算全球，不算批量，不算节假日：请求里看不出区域，批量接口不走这里，节假日由 `prices` 查日历。
struct Scene<'a> {
    tier: &'a str,
    context: u64,
    date: &'a str,
    /// 一周里的第几分钟（UTC），周一零点是 0。
    minute: u64,
}

/// 会换价的分界点。
#[derive(Default)]
struct Edges {
    tiers: BTreeSet<&'static str>,
    overs: BTreeSet<u64>,
    dates: BTreeSet<String>,
    minutes: BTreeSet<u64>,
    holiday: bool,
}

impl Edges {
    /// 收下一个条件里的分界点。有不认识的写法就是 `None`。
    fn add(&mut self, when: &Json) -> Option<()> {
        for (what, test) in when.as_object()? {
            match what.as_str() {
                "not" => self.add(test)?,
                "any" | "all" => test.as_array()?.iter().try_for_each(|one| self.add(one))?,
                _ => test.as_object()?.iter().try_for_each(|(op, to)| self.test(what, op, to))?,
            }
        }
        Some(())
    }

    fn test(&mut self, what: &str, op: &str, to: &Json) -> Option<()> {
        let names = if op == "in" { to.as_array()?.as_slice() } else { std::slice::from_ref(to) };
        match (what, op) {
            ("region" | "batch", "equals" | "in") => {}
            ("holiday", "equals") if to == "CN" => self.holiday = true,
            ("service_tier", "equals" | "in") => {
                for name in names {
                    self.tiers.insert(Tier::known(name.as_str()?)?.name());
                }
            }
            ("context", "gt" | "lte") => _ = self.overs.insert(to.as_u64()?),
            ("context", "gte" | "lt") => _ = self.overs.insert(to.as_u64()?.checked_sub(1)?),
            ("date", "gte" | "lt") => {
                moment(&midnight(to.as_str()?))?;
                self.dates.insert(to.as_str()?.to_owned());
            }
            ("utc_days", "equals" | "in") => {
                names.iter().all(|day| DAYS.iter().any(|d| day == d)).then_some(())?;
                self.minutes.extend((0..7).map(|day| day * DAY));
            }
            ("utc_hours", "gte" | "lt") => {
                let (hour, minute) = to.as_str().filter(|text| text.len() == 5)?.split_once(':')?;
                let at = hour.parse::<u64>().ok()? * 60 + minute.parse::<u64>().ok().filter(|m| *m < 60)?;
                (at <= DAY).then_some(())?;
                self.minutes.extend((0..7).map(|day| day * DAY + at).filter(|at| *at < 7 * DAY));
            }
            _ => return None,
        }
        Some(())
    }
}

fn midnight(date: &str) -> String {
    format!("{date}T00:00:00Z")
}

/// 条件成不成立。写法已经由 `Edges::add` 查过。
fn holds(when: &Json, scene: &Scene<'_>) -> bool {
    when.as_object().into_iter().flatten().all(|(what, test)| {
        let value: Json = match what.as_str() {
            "not" => return !holds(test, scene),
            "any" => return list(test).iter().any(|one| holds(one, scene)),
            "all" => return list(test).iter().all(|one| holds(one, scene)),
            "service_tier" => scene.tier.into(),
            "context" => scene.context.into(),
            "date" => scene.date.into(),
            "region" => "global".into(),
            "batch" => false.into(),
            "utc_days" => DAYS[(scene.minute / DAY) as usize].into(),
            "utc_hours" => format!("{:02}:{:02}", scene.minute % DAY / 60, scene.minute % 60).into(),
            _ => Json::Null,
        };
        test.as_object().into_iter().flatten().all(|(op, to)| {
            let order = match (value.as_str(), to.as_str()) {
                (Some(value), Some(to)) => Some(value.cmp(to)),
                _ => value.as_u64().zip(to.as_u64()).map(|(value, to)| value.cmp(&to)),
            };
            match op.as_str() {
                "equals" => value == *to,
                "in" => list(to).contains(&value),
                "gt" => order == Some(Ordering::Greater),
                "gte" => order.is_some_and(Ordering::is_ge),
                "lt" => order == Some(Ordering::Less),
                _ => order.is_some_and(Ordering::is_le),
            }
        })
    })
}

/// 倍数可以只写一个数，也可以按 `text/input/cache/read` 一层层分开写。没写到的不变，读不懂是 `None`。
fn times(factor: &Json, side: &str, path: &str) -> Option<f64> {
    let steps = ["text", side].into_iter().chain(path.split('/').skip(1));
    let found = steps.fold(factor, |at, step| if at.is_number() { at } else { &at[step] });
    if found.is_null() { Some(1.0) } else { found.as_f64() }
}

/// 某个情形下的五个价。没有输入价或输出价、倍数读不懂，是 `None`。
fn prices(cost: &Json, scene: &Scene<'_>) -> Option<Prices> {
    let mut all = Prices::default();
    for ((_, side, paths), price) in FIELDS.iter().zip(&mut all) {
        let base = &cost["text"][side];
        let over = list(&base["overrides"]).iter().filter(|one| holds(&one["when"], scene));
        // 后写的盖先写的，来源里门槛从低到高排。
        let found = once(base).chain(over).filter_map(|one| {
            paths.iter().find_map(|path| Some((*path, one.pointer(path)?.as_f64()?)))
        });
        let Some((path, mut usd)) = found.last() else { continue };
        for one in list(&cost["multipliers"]).iter().filter(|one| holds(&one["when"], scene)) {
            usd *= times(&one["factor"], side, path)?;
        }
        *price = Some((usd * 1e6).round() / 1e6);
    }
    all[0].and(all[4]).map(|_| all)
}

/// 一个型号的全部价格，标准价在最前。没有标准价、价格全是 0（多半是没填）、有一处读不懂，都是 `None`。
/// 时间 O(档位 × 门槛 × 日期 × 时段)，通常不到十格，分时段的几十格。
fn entry(vendor: &str, cost: &Json, today: &str) -> Option<Json> {
    let mut edges = Edges::default();
    for one in ["input", "output"].into_iter().flat_map(|side| list(&cost["text"][side]["overrides"])) {
        edges.add(&one["when"])?;
    }
    for one in list(&cost["multipliers"]) {
        edges.add(&one["when"])?;
        (one["factor"].is_number() || one["factor"].is_object()).then_some(())?;
    }
    // `prices` 里的节假日只对 DeepSeek 生效。
    if edges.holiday && vendor != "deepseek" {
        return None;
    }
    edges.minutes.insert(0);
    let mut rows: Vec<Json> = Vec::new();
    for date in once(today).chain(edges.dates.iter().map(String::as_str).filter(|date| *date > today)) {
        for tier in once("").chain(edges.tiers.iter().copied()) {
            for over in once(0).chain(edges.overs.iter().copied().filter(|over| *over > 0)) {
                // 一周里价钱相同的时段归到一起。
                let mut kinds: Vec<(Prices, Vec<[u64; 2]>)> = Vec::new();
                let ends = edges.minutes.iter().copied().skip(1).chain(once(7 * DAY));
                for (minute, end) in edges.minutes.iter().copied().zip(ends) {
                    let price = prices(cost, &Scene { tier, context: over + 1, date, minute })?;
                    let at = kinds.iter().position(|(known, _)| *known == price).unwrap_or_else(|| {
                        kinds.push((price, Vec::new()));
                        kinds.len() - 1
                    });
                    match kinds[at].1.last_mut() {
                        Some(last) if last[1] == minute => last[1] = end,
                        _ => kinds[at].1.push([minute, end]),
                    }
                }
                // 最贵的当平时价，便宜的写明时段：节假日整天用便宜的那行。
                kinds.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
                for (at, (price, week)) in kinds.into_iter().enumerate() {
                    let mut row = Map::new();
                    if !tier.is_empty() {
                        row.insert("tier".into(), tier.into());
                    }
                    if over > 0 {
                        row.insert("over".into(), over.into());
                    }
                    if date != today {
                        row.insert("from".into(), midnight(date).into());
                    }
                    if at > 0 {
                        row.insert("week".into(), json!(week));
                    }
                    for ((field, ..), price) in FIELDS.iter().zip(price) {
                        if let Some(price) = price {
                            row.insert((*field).into(), price.into());
                        }
                    }
                    rows.push(row.into());
                }
            }
        }
    }
    let more = rows.split_off(1);
    let mut entry = rows.pop().filter(|base| base["in"].as_f64() > Some(0.0) || base["out"].as_f64() > Some(0.0))?;
    if !more.is_empty() {
        entry["more"] = more.into();
    }
    // 来源写的是每千次搜索的价。
    if let Some(search) = cost["web_search"]["price"].as_f64().filter(|usd| *usd > 0.0) {
        entry["search"] = (search / 1000.0).into();
    }
    Some(entry)
}

/// 价表里的 `about`：`[context, output, can, efforts, thinks, effort, wire, deprecated, released]`，含义见 `elaina_plugin::About`。
fn about(name: &str, vendor: &str, raw: &Json) -> Json {
    let (can, limit) = (&raw["capabilities"], &raw["limit"]);
    let think = &can["reasoning"];
    let count = |value: &Json| value.as_u64().and_then(|n| u32::try_from(n).ok());
    let media = |side: &str, kind: &str| {
        list(&raw["modalities"][side]).iter().filter_map(Json::as_str).any(|one| one.starts_with(kind))
    };
    // 指定工具按接口分开写，有一个接口收 `auto` 以外的就算。
    let choice = raw["api"].as_object().into_iter().flatten().any(|(_, api)| {
        list(&api["capabilities"]["tools"]["choice"]).iter().any(|one| one != "auto")
    });
    // 顺序同 `CAN`。并行工具和操作电脑来源没写。
    let able: [bool; CAN.len()] = [
        media("input", "image"),
        media("input", "application/pdf"),
        media("input", "audio"),
        media("output", "audio"),
        media("input", "video"),
        media("output", "image"),
        can["tools"]["supported"] == true,
        false,
        choice,
        can["structured_output"] == true,
        raw["cost"]["web_search"].is_object(),
        !can["cache"].is_null() && can["cache"] != false,
        false,
    ];
    let bits = able.into_iter().enumerate().fold(0u16, |all, (at, yes)| all | u16::from(yes) << at);
    let level = |value: &Json| EFFORTS.iter().position(|e| value == e);
    let efforts = list(&think["effort"]).iter().filter_map(level).fold(0u8, |all, at| all | 1 << at);
    let (kind, value) = (&think["default"]["type"], &think["default"]["value"]);
    let effort = Some(value).filter(|_| kind == "effort").and_then(level).map_or(0, |at| at + 1);
    let thinks = if think["supported"] == false {
        about::NO_THINKING
    } else if think["supported"] != true {
        0
    } else if think["toggle"] != true && efforts & 1 == 0 {
        about::ALWAYS_THINKING
    } else if value == true || effort > 1 {
        4
    } else {
        2
    };
    let mut wire = 0;
    if can["temperature"] == false {
        wire |= about::NO_SAMPLING;
    }
    // 来源没有这一项，官方只有这个型号收。
    if key(name) == "claude-sonnet-5-5" {
        wire |= about::BETWEEN_TOOLS;
    }
    if vendor == "google" && efforts != 0 {
        wire |= about::LEVEL;
    } else if vendor == "google" && think["budget"].is_object() {
        wire |= about::BUDGET;
    }
    let context = count(&limit["input"]).or_else(|| count(&limit["context"])).unwrap_or(0);
    let output = count(&limit["output"]).unwrap_or(0);
    json!([context, output, bits, efforts, thinks, effort, wire, raw["status"] == "deprecated", raw["release_date"].as_str()])
}

struct Found {
    name: String,
    vendor: &'static str,
    /// 来源的键不带斜杠，同名时用它。
    plain: bool,
    entry: Json,
    /// 和价格分开放：能力不同不妨碍带日期的写法并到主名字。
    about: Json,
}

/// 要收的型号。
fn pick(path: &str, vendor: &'static str, raw: &Json, today: &str) -> Option<Found> {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let starts = |marks: &[&str]| marks.iter().any(|mark| name.starts_with(mark));
    let hosted = VENDORS.into_iter().any(|(owner, marks)| owner != vendor && starts(marks));
    if hosted
        || raw["type"] != "chat"
        || NOT_TEXT.iter().any(|mark| name.contains(mark))
        || FLASH_NAMES.contains(&name.as_str())
    {
        return None;
    }
    let entry = entry(vendor, &raw["cost"], today)?;
    Some(Found { vendor, plain: !path.contains('/'), entry, about: about(&name, vendor, raw), name })
}

/// 一个型号里要看的字段，缺的读出来是 null。
struct Raw(Json);

impl<'de> Deserialize<'de> for Raw {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Raw, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Raw;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a model")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Raw, A::Error> {
                let mut all = Map::new();
                while let Some(name) = map.next_key::<String>()? {
                    if WANTED.contains(&name.as_str()) {
                        all.insert(name, map.next_value()?);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(Raw(all.into()))
            }
        }
        from.deserialize_map(Fields)
    }
}

enum Level {
    File,
    Vendor(&'static str),
    Models(&'static str),
}

/// 逐层往下读：文件 → 供应商 → `models` → 型号。
/// `all` 的键是 `names::key`：只差标点的是同一个型号，只留一个，不然两个价会打架。
struct Reader<'a> {
    level: Level,
    today: &'a str,
    all: &'a mut BTreeMap<String, Found>,
}

impl<'de> DeserializeSeed<'de> for Reader<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<(), D::Error> {
        from.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Reader<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a map of models")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(name) = map.next_key::<String>()? {
            let next = match self.level {
                Level::File => VENDORS.into_iter().find(|(vendor, _)| *vendor == name).map(|(v, _)| Level::Vendor(v)),
                Level::Vendor(vendor) => (name == "models").then_some(Level::Models(vendor)),
                Level::Models(vendor) => {
                    let Raw(raw) = map.next_value()?;
                    if let Some(new) = pick(&name, vendor, &raw, self.today) {
                        // 和文件里的先后无关：不带斜杠的优先，再按名字。
                        let rank = |one: &Found| (!one.plain, one.name.clone());
                        let id = key(&new.name);
                        if self.all.get(&id).is_none_or(|old| rank(&new) < rank(old)) {
                            self.all.insert(id, new);
                        }
                    }
                    continue;
                }
            };
            match next {
                Some(level) => map.next_value_seed(Reader { level, today: self.today, all: &mut *self.all })?,
                None => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        Ok(())
    }
}

/// 去掉末尾的 `-latest` 和日期：`-2026-04-23`、`-20260205`、`-0309`。
fn undated(id: &str) -> Option<&str> {
    if let Some(base) = id.strip_suffix("-latest") {
        return Some(base);
    }
    ["-dddd-dd-dd", "-dddddddd", "-dddd"].into_iter().find_map(|shape| {
        let (base, tail) = id.split_at_checked(id.len().checked_sub(shape.len())?)?;
        let fits = tail.bytes().zip(shape.bytes()).all(|(b, s)| if s == b'd' { b.is_ascii_digit() } else { b == s });
        fits.then_some(base)
    })
}

/// 换算整份。`updated` 是今天，已经生效的调价直接取新价，还没到的写成 `from`。读不懂，或里面没有认识的型号，就整份不要。时间 O(字节数)，空间 O(收下的型号数)。
pub fn convert(text: &str, updated: &str) -> Result<String, Why> {
    let mut from = serde_json::Deserializer::from_str(text);
    let mut all = BTreeMap::new();
    Reader { level: Level::File, today: updated, all: &mut all }.deserialize(&mut from)?;
    from.end()?;
    if all.is_empty() {
        return Err(why("prices_unknown", json!({})));
    }
    let mut models = Map::new();
    let mut same: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, one) in &all {
        // 带日期的写法和主名字价格完全一样才并，有一档不同就各留一条。
        let twin = |base: &&str| all.get(*base).is_some_and(|m| m.vendor == one.vendor && m.entry == one.entry);
        let mut main = id.as_str();
        while let Some(base) = undated(main).filter(twin) {
            main = base;
        }
        if main != id {
            same.entry(all[main].name.as_str()).or_default().push(&one.name);
            continue;
        }
        let mut entry = one.entry.clone();
        entry["vendor"] = one.vendor.into();
        entry["about"] = one.about.clone();
        models.insert(one.name.clone(), entry);
    }
    if models.contains_key(FLASH) {
        same.entry(FLASH).or_default().extend(FLASH_NAMES);
    }
    for (main, names) in same {
        if let Some(entry) = models.get_mut(main) {
            entry["same"] = names.into();
        }
    }
    Ok(json!({ "updated": updated, "models": models }).to_string())
}
