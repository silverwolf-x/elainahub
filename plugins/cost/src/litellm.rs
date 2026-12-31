//! 把 LiteLLM 的公开价表换算成 `Table::parse` 读的形状。一次只读一个型号，用不到的字段不建。
//! 只收各家官方的现役文本模型。换算不了的型号整个不要，`merge` 会沿用它的旧价并标出来。
use std::collections::BTreeMap;
use std::fmt;

use elaina_plugin::about::{self, CAN, EFFORTS};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::{Map, Value as Json, json};

use crate::names::key;
use crate::table::{Why, moment, why};

/// LiteLLM 里的供应商、我们叫它什么、它自己的模型名怎么开头。
/// 别家也会托管这些模型，价格不是官方价，所以名字像别家的不收。
const VENDORS: [(&str, &str, &[&str]); 12] = [
    ("anthropic", "anthropic", &["claude"]),
    ("openai", "openai", &["gpt", "chatgpt", "codex"]),
    ("gemini", "google", &["gemini", "gemma"]),
    ("deepseek", "deepseek", &["deepseek"]),
    ("moonshot", "moonshotai", &["kimi", "moonshot"]),
    ("zai", "zai", &["glm", "zai-glm"]),
    ("minimax", "minimax", &["minimax"]),
    ("xai", "xai", &["grok"]),
    ("xiaomi_mimo", "xiaomi", &["mimo"]),
    ("meta", "meta", &["llama", "muse"]),
    ("mistral", "mistral", &["mistral", "ministral", "magistral", "codestral", "devstral", "pixtral", "voxtral"]),
    ("dashscope", "alibaba", &["qwen", "qwq", "qvq"]),
];
/// 不按文本词元计价的。
const NOT_TEXT: [&str; 12] = [
    "container",
    "audio",
    "realtime",
    "tts",
    "image",
    "live",
    "lyria",
    "robotics",
    "omni",
    "transcribe",
    "deep-research",
    "ft:",
];
/// 官网写明由 `deepseek-flash` 代答、按它收费的写法，中转还常用。
/// <https://api-docs.deepseek.com/quick_start/pricing>
const FLASH: &str = "deepseek-flash";
const FLASH_NAMES: [&str; 3] = ["deepseek-v4-flash", "deepseek-v4-flash-vision-exp", "deepseek-v4.1-flash"];

/// 我们的字段名和 LiteLLM 的，顺序一致。
const FIELDS: [&str; 5] = ["in", "read", "write", "write_1h", "out"];
const COSTS: [&str; 5] = [
    "input_cost_per_token",
    "cache_read_input_token_cost",
    "cache_creation_input_token_cost",
    "cache_creation_input_token_cost_above_1hr",
    "output_cost_per_token",
];
const TIERS: [&str; 3] = ["flex", "priority", "ultrafast"];
/// 单价以外还要看的字段。
const OTHERS: [&str; 8] = [
    "litellm_provider",
    "mode",
    "deprecation_date",
    "tiered_pricing",
    "off_peak_pricing",
    "scheduled_pricing",
    "provider_specific_entry",
    "search_context_cost_per_query",
];

/// 能力清单要看的字段，顺序同 `about::CAN`。空的那项（出图）看输出形式。
const CAN_FIELDS: [&str; 13] = [
    "supports_vision",
    "supports_pdf_input",
    "supports_audio_input",
    "supports_audio_output",
    "supports_video_input",
    "",
    "supports_function_calling",
    "supports_parallel_function_calling",
    "supports_tool_choice",
    "supports_response_schema",
    "supports_web_search",
    "supports_prompt_caching",
    "supports_computer_use",
];
const _: () = assert!(CAN_FIELDS.len() == CAN.len());
/// 能力清单里的其他字段。
const ABOUT: [&str; 19] = [
    "supports_sampling_params",
    "supports_adaptive_thinking",
    "supports_between_tools_thinking",
    "gemini_uses_thinking_level",
    "max_input_tokens",
    "max_output_tokens",
    "max_tokens",
    "supported_output_modalities",
    "supports_native_structured_output",
    "supports_reasoning",
    "reasoning_effort_levels",
    "default_reasoning_effort",
    "thinking_always_on",
    "thinking_on_by_default",
    "supports_none_reasoning_effort",
    "supports_minimal_reasoning_effort",
    "supports_low_reasoning_effort",
    "supports_xhigh_reasoning_effort",
    "supports_max_reasoning_effort",
];
/// 逐档标注和它在 `about::EFFORTS` 里的下标。
///
/// 组法参照 LiteLLM 的 `resolve_supported_reasoning_efforts`
/// （<https://github.com/BerriAI/litellm/blob/main/litellm/litellm_core_utils/reasoning_effort_capability.py>，
/// 2026-12-28 查）：有 `reasoning_effort_levels` 就以它为准；一个标注都没有就不猜；`medium`、`high` 总有，
/// `low` 写 false 才没有，`xhigh`、`max` 写 true 才有。
/// 和它不同的一处：它的 `none`、`minimal` 没写也算收，这里写 true 才算，免得发出上游不认的档位。
const FLAGS: [(&str, usize); 5] = [
    ("supports_none_reasoning_effort", 0),
    ("supports_minimal_reasoning_effort", 1),
    ("supports_low_reasoning_effort", 2),
    ("supports_xhigh_reasoning_effort", 5),
    ("supports_max_reasoning_effort", 6),
];
/// 有任意一个标注时的底：`low`、`medium`、`high`。
const BASE_EFFORTS: u8 = 0b001_1100;

/// 什么都没写就是 `None`。价表里的 `about`：`[context, output, can, efforts, thinks, effort, wire, retires]`，含义见 `elaina_plugin::About`。
fn about(raw: &Map<String, Json>) -> Option<Json> {
    let yes = |name: &str| raw.get(name).and_then(Json::as_bool) == Some(true);
    let count = |name: &str| raw.get(name).and_then(Json::as_u64).and_then(|n| u32::try_from(n).ok());
    let level = |v: &Json| v.as_str().and_then(|name| EFFORTS.iter().position(|e| *e == name));
    let mut can = 0u16;
    for (at, field) in CAN_FIELDS.into_iter().enumerate() {
        if yes(field) {
            can |= 1 << at;
        }
    }
    if yes("supports_native_structured_output") {
        can |= 1 << 9;
    }
    let outputs = raw.get("supported_output_modalities").and_then(Json::as_array);
    if outputs.is_some_and(|all| all.iter().any(|m| m == "image")) {
        can |= 1 << 5;
    }
    let flag = |name: &str| raw.get(name).and_then(Json::as_bool);
    let levels = raw.get("reasoning_effort_levels").and_then(Json::as_array);
    let efforts = match levels {
        Some(levels) => levels.iter().filter_map(level).fold(0u8, |all, at| all | 1 << at),
        None if FLAGS.iter().all(|(name, _)| flag(name).is_none()) => 0,
        None => FLAGS.iter().fold(BASE_EFFORTS, |all, &(name, at)| match flag(name) {
            Some(true) => all | 1 << at,
            Some(false) => all & !(1 << at),
            None => all,
        }),
    };
    let thinks: u8 = if flag("supports_reasoning") == Some(false) {
        1
    } else if yes("thinking_always_on") {
        about::ALWAYS_THINKING
    } else if yes("thinking_on_by_default") {
        4
    } else if yes("supports_reasoning") || efforts != 0 {
        2
    } else {
        0
    };
    let context = count("max_input_tokens").unwrap_or(0);
    let output = count("max_output_tokens").or_else(|| count("max_tokens")).unwrap_or(0);
    let effort = raw.get("default_reasoning_effort").and_then(level).map_or(0, |at| at + 1);
    let retires = raw.get("deprecation_date").and_then(Json::as_str);
    let bit = |name: &str, on: u8, off: u8| flag(name).map_or(0, |is| if is { on } else { off });
    let wire = bit("supports_sampling_params", 0, about::NO_SAMPLING)
        | bit("supports_adaptive_thinking", about::ADAPTIVE, about::NOT_ADAPTIVE)
        | bit("supports_between_tools_thinking", about::BETWEEN_TOOLS, 0)
        | bit("gemini_uses_thinking_level", about::LEVEL, about::BUDGET)
        | match levels {
            Some(_) if efforts & 1 == 0 => about::NO_NONE,
            Some(_) => 0,
            None => bit("supports_none_reasoning_effort", 0, about::NO_NONE),
        };
    let said = context > 0 || output > 0 || can > 0 || thinks > 0 || effort > 0 || wire > 0 || retires.is_some();
    said.then(|| json!([context, output, can, efforts, thinks, effort, wire, retires]))
}

/// 门槛和档位。空的档位是标准价，排在最前。
type Kind = (u64, &'static str);
/// 每百万词元多少美元，按 `FIELDS` 的顺序。
type Prices = [Option<f64>; 5];

/// `input_cost_per_token_above_272k_tokens_priority` → 输入、超过 27.2 万、priority。不认识的是 `None`。
fn slot(name: &str) -> Option<(usize, Kind)> {
    let tier = TIERS.into_iter().find_map(|t| Some((name.strip_suffix(t)?.strip_suffix('_')?, t)));
    let (name, tier) = tier.unwrap_or((name, ""));
    let (name, over) = match name.strip_suffix("k_tokens").and_then(|rest| rest.rsplit_once("_above_")) {
        Some((name, thousands)) => (name, thousands.parse::<u64>().ok()?.checked_mul(1000)?),
        None => (name, 0),
    };
    Some((COSTS.iter().position(|cost| *cost == name)?, (over, tier)))
}

/// 凑成整数皮美元再除，0.3 不会变成 0.30000000000000004。
fn dollars(per_token: f64) -> f64 {
    (per_token * 1e12).round() / 1e6
}

/// 一个对象里的全部单价，标准价在最前。少了输入价或输出价的档不要。
/// 不是数字的单价当作没有：原来有的少了，`merge` 会扣下。
fn rows(raw: &Map<String, Json>) -> Option<BTreeMap<Kind, Prices>> {
    let mut all: BTreeMap<Kind, Prices> = BTreeMap::new();
    for (name, value) in raw {
        if let (Some((at, kind)), Some(cost)) = (slot(name), value.as_f64()) {
            all.entry(kind).or_default()[at] = Some(dollars(cost));
        }
    }
    for step in raw.get("tiered_pricing").and_then(Json::as_array).into_iter().flatten() {
        let over = step["range"][0].as_f64().filter(|from| *from >= 0.0)? as u64;
        for (at, cost) in COSTS.iter().enumerate() {
            if let Some(cost) = step[*cost].as_f64() {
                all.entry((over, "")).or_default()[at] = Some(dollars(cost));
            }
        }
    }
    // Anthropic 的快速模式只给倍数。
    let times = raw.get("provider_specific_entry").and_then(|p| p["fast"].as_f64());
    if let (Some(times), Some(base)) = (times, all.get(&(0, ""))) {
        let fast = base.map(|price| price.map(|v| (v * times * 1e6).round() / 1e6));
        all.insert((0, "fast"), fast);
    }
    all.retain(|_, prices| prices[0].is_some() && prices[4].is_some());
    Some(all)
}

/// 写成价表里的一行。
fn row((over, tier): Kind, prices: &Prices, extra: Option<(&str, &Json)>) -> Json {
    let mut row = Map::new();
    if !tier.is_empty() {
        row.insert("tier".into(), tier.into());
    }
    if over > 0 {
        row.insert("over".into(), over.into());
    }
    if let Some((name, value)) = extra {
        row.insert(name.into(), value.clone());
    }
    for (field, price) in FIELDS.into_iter().zip(prices) {
        if let Some(price) = price {
            row.insert(field.into(), (*price).into());
        }
    }
    row.into()
}

/// `04:00-06:00` → 一天里的第几分钟。
fn span(hours: &str) -> Option<(u64, u64)> {
    let minute = |text: &str| {
        let (hour, minute) = text.trim().split_once(':')?;
        let (hour, minute) = (hour.parse::<u64>().ok()?, minute.parse::<u64>().ok()?);
        (hour <= 24 && minute < 60).then_some(hour * 60 + minute)
    };
    let (from, to) = hours.split_once('-')?;
    Some((minute(from)?, minute(to)?)).filter(|(from, to)| *from < 1440 && *to <= 1440)
}

/// 空闲时段换成一周里的第几分钟，周一零点（UTC）是 0。有一段读不懂就都不要。
fn week(off: &Json) -> Option<Json> {
    let one = std::slice::from_ref(off);
    let mut all = Vec::new();
    for window in off.get("windows").map_or(Some(one), |w| w.as_array().map(Vec::as_slice))? {
        let hours = &window["hours_utc"];
        let hours = hours.as_array().map_or(std::slice::from_ref(hours), Vec::as_slice);
        let every: Vec<Json> = (1..=7).map(Json::from).collect();
        for day in window.get("weekdays").map_or(Some(&every), Json::as_array)? {
            let day = day.as_u64().filter(|day| (1..=7).contains(day))? - 1;
            for text in hours {
                let (from, to) = span(text.as_str()?)?;
                // 结束不晚于开始就是过了零点。
                all.push([day * 1440 + from, day * 1440 + if to > from { to } else { 1440 }]);
                if to <= from && to > 0 {
                    let next = (day + 1) % 7 * 1440;
                    all.push([next, next + to]);
                }
            }
        }
    }
    all.sort_unstable();
    (!all.is_empty()).then(|| json!(all))
}

/// 一个型号的全部价格。没有标准价、价格全是 0（多半是没填）、有一处读不懂，都是 `None`。
fn entry(raw: &Map<String, Json>) -> Option<Json> {
    let all = rows(raw)?;
    let base = all.get(&(0, "")).filter(|base| base[0] > Some(0.0) || base[4] > Some(0.0))?;
    let others = all.iter().filter(|(kind, _)| **kind != (0, ""));
    let mut more: Vec<Json> = others.map(|(k, p)| row(*k, p, None)).collect();
    if let Some(off) = raw.get("off_peak_pricing").filter(|off| !off.is_null()) {
        let week = week(off)?;
        more.extend(rows(off.as_object()?)?.iter().map(|(k, p)| row(*k, p, Some(("week", &week)))));
    }
    for next in raw.get("scheduled_pricing").and_then(Json::as_array).into_iter().flatten() {
        let from = next.get("effective_at").filter(|at| at.as_str().and_then(moment).is_some())?;
        more.extend(rows(next.as_object()?)?.iter().map(|(k, p)| row(*k, p, Some(("from", from)))));
    }
    let mut entry = row((0, ""), base, None);
    if !more.is_empty() {
        entry["more"] = more.into();
    }
    // 每次搜索的价。分低中高三档，请求里的档位插件看不到，按默认的 medium；没写或是 0 当作没有。
    let search = raw.get("search_context_cost_per_query").and_then(|all| all["search_context_size_medium"].as_f64());
    if let Some(search) = search.filter(|usd| *usd > 0.0) {
        entry["search"] = search.into();
    }
    Some(entry)
}

struct Found {
    name: String,
    vendor: &'static str,
    /// LiteLLM 的键不带供应商前缀，同名时用它。
    plain: bool,
    entry: Json,
    /// 和价格分开放：能力不同不妨碍带日期的写法并到主名字。
    about: Option<Json>,
}

/// 要收的型号。`today` 是 `2026-12-28`。
fn pick(path: &str, raw: &Map<String, Json>, today: &str) -> Option<Found> {
    let text = |field: &str| raw.get(field).and_then(Json::as_str).unwrap_or_default();
    let (_, vendor, _) = VENDORS.into_iter().find(|(provider, ..)| *provider == text("litellm_provider"))?;
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let starts = |marks: &[&str]| marks.iter().any(|mark| name.starts_with(mark));
    let hosted = VENDORS.into_iter().any(|(_, owner, marks)| owner != vendor && starts(marks));
    let retires = text("deprecation_date");
    if hosted
        || !matches!(text("mode"), "chat" | "responses")
        || NOT_TEXT.iter().any(|mark| name.contains(mark))
        || FLASH_NAMES.contains(&name.as_str())
        || (!retires.is_empty() && retires < today)
    {
        return None;
    }
    Some(Found { vendor, plain: !path.contains('/'), entry: entry(raw)?, about: about(raw), name })
}

/// 一个型号里要看的字段。
struct Raw(Map<String, Json>);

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
                    let name_is = name.as_str();
                    let wanted = OTHERS.contains(&name_is) || ABOUT.contains(&name_is) || CAN_FIELDS.contains(&name_is);
                    if wanted || slot(&name).is_some() {
                        all.insert(name, map.next_value()?);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(Raw(all))
            }
        }
        from.deserialize_map(Fields)
    }
}

/// 整个文件。键是 `names::key`：只差标点的是同一个型号，只留一个，不然两个价会打架。
struct File<'a> {
    today: &'a str,
}

impl<'de> Visitor<'de> for File<'_> {
    type Value = BTreeMap<String, Found>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a map of models")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut all: Self::Value = BTreeMap::new();
        while let Some(path) = map.next_key::<String>()? {
            let Raw(raw) = map.next_value()?;
            let Some(new) = pick(&path, &raw, self.today) else { continue };
            // 和文件里的先后无关：不带前缀的优先，再按名字。
            let rank = |one: &Found| (!one.plain, one.name.clone());
            let id = key(&new.name);
            if all.get(&id).is_none_or(|old| rank(&new) < rank(old)) {
                all.insert(id, new);
            }
        }
        Ok(all)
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

/// 换算整份。读不懂，或里面没有认识的型号，就整份不要。时间 O(字节数)，空间 O(收下的型号数)。
pub fn convert(text: &str, today: &str, updated: &str) -> Result<String, Why> {
    let mut from = serde_json::Deserializer::from_str(text);
    let all = from.deserialize_map(File { today })?;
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
        if let Some(about) = &one.about {
            entry["about"] = about.clone();
        }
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
