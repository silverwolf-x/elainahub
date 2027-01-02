//! 把 models.dev v2 各家的型号换算成价表的结构。来源的字段名只出现在这里，换来源只改这个文件和清单。
//! 只收各家官方的文本模型，标了弃用的也收：中转可能还在提供。换算不了的型号整个不要，合并时会沿用它的旧价并标出来。
//!
//! 来源用“标准价 + 条件覆盖 + 条件倍数”写价。这里先找出所有会换价的分界点（档位、输入量、日期、一周里的时刻），
//! 再逐格算出价钱，所以条件怎么组合都对。出现不认识的条件就不收这个型号，不猜。
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::iter::once;
use std::sync::Arc;

use elaina_plugin::About;
use elaina_plugin::about::{self, CAN, EFFORTS};
use serde_json::{Value as Json, json};

use crate::names::key;
use crate::table::{Details, Model, Rates, Row, Tier, Why, moment, why};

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
/// 来源没写、官网写明的独立搜索价，单位纳美元：Codex 的 Alpha Search 每千次 0.75 美元，只支持这两个型号。
/// 它们在对话里触发的搜索不按次收，只收 Token。
/// <https://api-docs.deepseek.com/guides/search>、<https://api-docs.deepseek.com/guides/responses_api>
const SEARCH: u64 = 750_000;
const SEARCH_NAMES: [&str; 2] = [FLASH, "deepseek-v4-pro"];

/// 输入、缓存读、缓存写、1 小时缓存写、输出的价在来源的哪一边、哪个位置。写了几处的取第一处。
/// 分开写了隐式和显式缓存的（千问），读价取隐式那个；写价只有显式缓存才有。12 小时缓存写没有对应的用量，不收。
const FIELDS: [(&str, &[&str]); 5] = [
    ("input", &["/price"]),
    ("input", &["/cache/read", "/cache/explicit/read"]),
    (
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
    ("input", &["/cache/write/1h", "/cache/explicit/write/1h"]),
    ("output", &["/price"]),
];
/// 按 `FIELDS` 的顺序，单位同 `Rates`。
type Prices = [Option<u64>; 5];

const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const DAY: u16 = 1440;

fn list(all: &Json) -> &[Json] {
    all.as_array().map_or(&[], Vec::as_slice)
}

/// 算价时的情形。区域算全球，不算批量，不算节假日：请求里看不出区域，批量接口不走这里，节假日由 `prices` 查日历。
struct Scene<'a> {
    tier: Tier,
    context: u64,
    date: &'a str,
    /// 一周里的第几分钟（UTC），周一零点是 0。
    minute: u16,
}

/// 会换价的分界点。
#[derive(Default)]
struct Edges {
    tiers: BTreeSet<Tier>,
    overs: BTreeSet<u64>,
    dates: BTreeSet<String>,
    minutes: BTreeSet<u16>,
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
                    self.tiers.insert(Tier::known(name.as_str()?)?);
                }
            }
            ("context", "gt" | "lte") => _ = self.overs.insert(to.as_u64()?),
            ("context", "gte" | "lt") => _ = self.overs.insert(to.as_u64()?.checked_sub(1)?),
            ("date", "gte" | "lt") => {
                midnight(to.as_str()?)?;
                self.dates.insert(to.as_str()?.to_owned());
            }
            ("utc_days", "equals" | "in") => {
                names.iter().all(|day| DAYS.iter().any(|d| day == d)).then_some(())?;
                self.minutes.extend((0..7).map(|day| day * DAY));
            }
            ("utc_hours", "gte" | "lt") => {
                let at = clock(to)?;
                self.minutes.extend((0..7).map(|day| day * DAY + at).filter(|at| *at < 7 * DAY));
            }
            _ => return None,
        }
        Some(())
    }
}

/// 那天零点的 Unix 毫秒。
fn midnight(date: &str) -> Option<i64> {
    moment(&format!("{date}T00:00:00Z"))
}

/// `08:30` → 一天里的第几分钟，最多 `24:00`。
fn clock(text: &Json) -> Option<u16> {
    let (hour, minute) = text.as_str().filter(|text| text.len() == 5)?.split_once(':')?;
    let at = hour.parse::<u16>().ok().filter(|h| *h <= 24)? * 60 + minute.parse::<u16>().ok().filter(|m| *m < 60)?;
    (at <= DAY).then_some(at)
}

/// 条件成不成立。写法已经由 `Edges::add` 查过。
fn holds(when: &Json, scene: &Scene<'_>) -> bool {
    when.as_object().into_iter().flatten().all(|(what, test)| match what.as_str() {
        "not" => !holds(test, scene),
        "any" => list(test).iter().any(|one| holds(one, scene)),
        "all" => list(test).iter().all(|one| holds(one, scene)),
        "service_tier" => fits(test, |to| Some(scene.tier.name().cmp(to.as_str()?))),
        "context" => fits(test, |to| Some(scene.context.cmp(&to.as_u64()?))),
        "date" => fits(test, |to| Some(scene.date.cmp(to.as_str()?))),
        "region" => fits(test, |to| Some("global".cmp(to.as_str()?))),
        "batch" => fits(test, |to| Some(false.cmp(&to.as_bool()?))),
        "utc_days" => fits(test, |to| Some(DAYS[usize::from(scene.minute / DAY)].cmp(to.as_str()?))),
        "utc_hours" => fits(test, |to| Some((scene.minute % DAY).cmp(&clock(to)?))),
        // 节假日当不是。
        _ => false,
    })
}

/// `{"gte": 值, "lt": 值}` 这样的几个比较都成立。`order` 拿情形里的值和给的值比。
fn fits(test: &Json, order: impl Fn(&Json) -> Option<Ordering>) -> bool {
    test.as_object().into_iter().flatten().all(|(op, to)| match op.as_str() {
        "equals" => order(to) == Some(Ordering::Equal),
        "in" => list(to).iter().any(|to| order(to) == Some(Ordering::Equal)),
        "gt" => order(to) == Some(Ordering::Greater),
        "gte" => order(to).is_some_and(Ordering::is_ge),
        "lt" => order(to) == Some(Ordering::Less),
        _ => order(to).is_some_and(Ordering::is_le),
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
    for ((side, paths), price) in FIELDS.iter().zip(&mut all) {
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
        *price = Some(Some(usd * 1e6).filter(|pico| (0.0..=1e12).contains(pico))?.round() as u64);
    }
    all[0].and(all[4]).map(|_| all)
}

/// 一个型号的全部价格，标准价在最前。没有标准价、价格全是 0（多半是没填）、有一处读不懂，都是 `None`。
/// 时间 O(档位 × 门槛 × 日期 × 时段)，通常不到十格，分时段的几十格。
fn rows(vendor: &str, cost: &Json, today: &str) -> Option<Vec<Row>> {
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
    let mut rows = Vec::new();
    for date in once(today).chain(edges.dates.iter().map(String::as_str).filter(|date| *date > today)) {
        let from_ms = if date == today { 0 } else { midnight(date)? };
        for tier in once(Tier::Standard).chain(edges.tiers.iter().copied()) {
            for over in once(0).chain(edges.overs.iter().copied().filter(|over| *over > 0)) {
                // 一周里价钱相同的时段归到一起。
                let mut kinds: Vec<(Prices, Vec<(u16, u16)>)> = Vec::new();
                let ends = edges.minutes.iter().copied().skip(1).chain(once(7 * DAY));
                for (minute, end) in edges.minutes.iter().copied().zip(ends) {
                    let price = prices(cost, &Scene { tier, context: over + 1, date, minute })?;
                    let at = kinds.iter().position(|(known, _)| *known == price).unwrap_or_else(|| {
                        kinds.push((price, Vec::new()));
                        kinds.len() - 1
                    });
                    match kinds[at].1.last_mut() {
                        Some(last) if last.1 == minute => last.1 = end,
                        _ => kinds[at].1.push((minute, end)),
                    }
                }
                // 最贵的当平时价，便宜的写明时段：节假日整天用便宜的那行。
                kinds.sort_by(|a, b| b.0.cmp(&a.0));
                for (at, ([input, read, write, write_1h, output], mut week)) in kinds.into_iter().enumerate() {
                    if at == 0 {
                        week.clear();
                    }
                    let rates = Rates { input: input?, read, write, write_1h, output: output? };
                    rows.push(Row { tier, over, from_ms, week, rates });
                }
            }
        }
    }
    (rows[0].rates.input > 0 || rows[0].rates.output > 0).then_some(rows)
}

/// 能力、标没标弃用、发布日期。
fn details(name: &str, vendor: &str, raw: &Json) -> Details {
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
    let can_do = able.into_iter().enumerate().fold(0u16, |all, (at, yes)| all | u16::from(yes) << at);
    let level = |value: &Json| EFFORTS.iter().position(|e| value == e).map(|at| at as u8);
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
    let about = About { context, output, can: can_do, efforts, thinks, effort, wire };
    (about, raw["status"] == "deprecated", raw["release_date"].as_str().map(Into::into))
}

/// 换算一个型号，不收的是 `None`。
fn pick(path: &str, vendor: &str, raw: &Json, today: &str) -> Option<Model> {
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
    let rows = rows(vendor, &raw["cost"], today)?;
    // 来源写的是每千次搜索多少美元。
    let search = raw["cost"]["web_search"]["price"].as_f64().filter(|usd| *usd > 0.0);
    let search = search.map(|usd| (usd * 1e3).round() as u64 * 1000);
    let (search, alpha_search) =
        if SEARCH_NAMES.contains(&name.as_str()) { (Some(0), Some(SEARCH)) } else { (search, None) };
    let about = Some(details(&name, vendor, raw));
    Some(Model { name, vendor: vendor.to_owned(), same: Vec::new(), rows, search, alpha_search, about, kept: None })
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

/// 换算整份：`{"供应商": {"models": {型号}}}`。`today` 之前生效的调价直接取新价，还没到的写成有 `from_ms` 的档。
/// 少一家就整份不要。时间 O(字节数 + 型号数 × 格数)，空间 O(字节数)。
pub fn convert(text: &str, today: &str) -> Result<Vec<Arc<Model>>, Why> {
    let file: Json = serde_json::from_str(text)?;
    // 键是 `names::key`：只差标点的是同一个型号，只留一个，不然两个价会打架。来源的键不带斜杠的优先，再按名字。
    let mut all: BTreeMap<String, (bool, Model)> = BTreeMap::new();
    for (vendor, _) in VENDORS {
        let models = file[vendor]["models"].as_object();
        for (path, raw) in models.ok_or_else(|| why("prices_vendor", json!({ "vendor": vendor })))? {
            let Some(new) = pick(path, vendor, raw, today) else { continue };
            let (id, routed) = (key(&new.name), path.contains('/'));
            if all.get(&id).is_none_or(|(had, old)| (routed, &new.name) < (*had, &old.name)) {
                all.insert(id, (routed, new));
            }
        }
    }
    // 带日期的写法和主名字价格完全一样才并，有一档不同就各留一条。能力不同不妨碍。
    let dated = |(id, (_, one)): (&String, &(bool, Model))| {
        let twin = |base: &&str| {
            all.get(*base).is_some_and(|(_, m)| m.vendor == one.vendor && m.rows == one.rows && m.search == one.search && m.alpha_search == one.alpha_search)
        };
        let mut main = id.as_str();
        while let Some(base) = undated(main).filter(twin) {
            main = base;
        }
        (main != id).then(|| (id.clone(), main.to_owned()))
    };
    let dated: Vec<(String, String)> = all.iter().filter_map(dated).collect();
    for (id, main) in dated {
        let name = all.remove(&id).map(|(_, one)| one.name);
        if let Some((_, main)) = all.get_mut(&main) {
            main.same.extend(name);
        }
    }
    if let Some((_, flash)) = all.get_mut(FLASH) {
        flash.same.extend(FLASH_NAMES.map(str::to_owned));
    }
    Ok(all.into_values().map(|(_, model)| Arc::new(model)).collect())
}
