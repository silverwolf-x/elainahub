//! 把 assets/prices.json 变成排好序的静态表。价表有错就编译失败，运行时不用再解析。
use std::collections::BTreeMap;
use std::path::Path;
use std::{env, fs};

use serde_json::{Value, json};

#[path = "src/names.rs"]
mod names;

/// 单价存成每个 token 多少皮美元（一万亿分之一），等于每百万 token 的美元数乘一百万。
fn pico(row: &Value, field: &str) -> Option<u64> {
    let dollars = row.get(field)?.as_f64().unwrap_or_else(|| panic!("{field} 不是数字：{row}"));
    assert!((0.0..=1e6).contains(&dollars), "{field} 超出范围：{row}");
    Some((dollars * 1e6).round() as u64)
}

/// `2027-01-01T08:00:00Z` → Unix 毫秒。
fn moment(text: &str) -> i64 {
    let part = |range: std::ops::Range<usize>| -> i64 {
        text.get(range).and_then(|t| t.parse().ok()).unwrap_or_else(|| panic!("时间读不懂：{text}"))
    };
    assert!(text.len() == 20 && text.ends_with('Z'), "时间要写成 2027-01-01T08:00:00Z：{text}");
    let (year, month, day) = (part(0..4), part(5..7), part(8..10));
    // 从三月起算，闰日落在年末。
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1 - 719_468;
    ((days * 24 + part(11..13)) * 60 + part(14..16)) * 60_000 + part(17..19) * 1000
}

fn row(row: &Value) -> String {
    let must = |field| pico(row, field).unwrap_or_else(|| panic!("缺 {field}：{row}"));
    let tier = match row["tier"].as_str() {
        None => "Standard",
        Some("flex") => "Flex",
        Some("priority") => "Priority",
        Some("ultrafast") => "Ultrafast",
        Some("fast") => "Fast",
        Some(other) => panic!("不认识的档位 {other}"),
    };
    let from = row["from"].as_str().map_or(0, moment);
    let week: Vec<String> = row["week"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|span| match (span[0].as_u64(), span[1].as_u64()) {
            (Some(start), Some(end)) if start < end && end <= 7 * 1440 => format!("({start}, {end})"),
            _ => panic!("时段不对：{span}"),
        })
        .collect();
    format!(
        "Row {{ tier: Tier::{tier}, over: {}, from_ms: {from}, week: &[{}], rates: Rates {{ input: {}, read: {:?}, \
         write: {:?}, write_1h: {:?}, output: {} }} }}",
        row["over"].as_u64().unwrap_or(0),
        week.join(", "),
        must("in"),
        pico(row, "read"),
        pico(row, "write"),
        pico(row, "write_1h"),
        must("out"),
    )
}

fn main() {
    let path = Path::new(&env::var("CARGO_MANIFEST_DIR").expect("cargo sets it")).join("../../assets/prices.json");
    println!("cargo:rerun-if-changed={}", path.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/names.rs");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("读不了 {}：{e}", path.display()));
    let table: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("价表不是有效的 JSON：{e}"));
    let models = table["models"].as_object().filter(|m| !m.is_empty()).expect("价表里没有模型");
    let mut all = BTreeMap::new();
    let mut official: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (name, entry) in models {
        match entry["same"].as_str() {
            Some(main) if models.contains_key(main) => official.entry(main).or_default().push(name),
            Some(main) => panic!("{name} 的 same 指向价表里没有的 {main}"),
            None => {
                official.entry(name).or_default();
            }
        }
        let more = entry["more"].as_array().into_iter().flatten().map(row);
        let rows: Vec<String> = std::iter::once(row(entry)).chain(more).collect();
        let line = format!("&[{}]", rows.join(", "));
        if let Some(old) = all.insert(names::key(name), line.clone()) {
            assert!(old == line, "{name} 和另一个模型是同一个键，价格却不同");
        }
    }
    let rows: String = all.iter().map(|(key, rows)| format!("    ({key:?}, {rows}),\n")).collect();
    let updated = table["updated"].as_str().expect("价表没有 updated");
    let official =
        official.iter().map(|(name, same)| json!({"name": name, "vendor": models[*name]["vendor"], "same": same}));
    let official = official.collect::<Value>().to_string();
    let code = format!(
        "pub static UPDATED: &str = {updated:?};\npub static MODELS: &str = {official:?};\n\
         pub static PRICES: &[(&str, &[Row])] = &[\n{rows}];\n"
    );
    let out = Path::new(&env::var("OUT_DIR").expect("cargo sets it")).join("prices.rs");
    fs::write(&out, code).unwrap_or_else(|e| panic!("写不了 {}：{e}", out.display()));
}
