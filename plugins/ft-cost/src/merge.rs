//! 把下载的价表并进正在用的那份。逐个型号比：可疑的沿用旧价，等用户点“用新价”；没了的沿用最后的价。
//! 不设期限自动收下：来源坏了几天也不会算错钱。每个型号各管各的，所以一个可疑的价不挡别的型号更新。
use std::collections::{BTreeSet, HashMap, HashSet};
use std::iter::once;

use serde_json::{Value as Json, json};

use crate::names::key;
use crate::table::{Model, Rates, Row, Table, Tier, Why, why};

/// 差到十倍就可疑：官方调价没有这么大的，单位写错至少差十倍。
const WILD: u64 = 10;

/// 同一种档：长上下文价、低谷价、各档位。
fn kind(row: &Row) -> (Tier, bool, bool) {
    (row.tier, row.over > 0, !row.week.is_empty())
}

/// `moment` 时在用的那批档，门槛低的在前。
fn live(rows: &[Row], moment: i64) -> Vec<&Row> {
    let since = rows.iter().map(|r| r.from_ms).filter(|from| *from <= moment).max();
    let mut all: Vec<&Row> = rows.iter().filter(|r| Some(r.from_ms) == since).collect();
    all.sort_by_key(|r| r.over);
    all
}

/// `all[at]` 在另一份里对应的那一档：同一种里排第几就对第几。
fn twin<'a>(all: &[&Row], at: usize, other: &[&'a Row]) -> Option<&'a Row> {
    let want = kind(all[at]);
    let nth = all[..at].iter().filter(|r| kind(r) == want).count();
    other.iter().copied().filter(|r| kind(r) == want).nth(nth)
}

fn fields(rates: &Rates) -> [(&'static str, Option<u64>); 5] {
    [
        ("in", Some(rates.input)),
        ("read", rates.read),
        ("write", rates.write),
        ("write_1h", rates.write_1h),
        ("out", Some(rates.output)),
    ]
}

fn wild(old: u64, new: u64) -> bool {
    old > 0 && (new == 0 || new / WILD >= old || old / WILD >= new)
}

fn change(row: &Row, field: &str, old: Json, new: Json) -> Json {
    let tier = (row.tier != Tier::Standard).then(|| row.tier.name());
    json!({ "tier": tier, "over": row.over, "week": !row.week.is_empty(), "field": field, "old": old, "new": new })
}

/// 新价里可疑的地方：差十倍以上、变成 0、缓存价或整档没了。`old` 是空的表示新型号，拿它自己的标准价比。
/// 已公布的调价也按它生效那时比。时间 O(档数²)，档数至多十几。
fn doubts(old: &[Row], new: &[Row], now_ms: i64) -> Vec<Json> {
    let dollars = |v: Option<u64>| v.map_or(Json::Null, |v| (v as f64 / 1e6).into());
    let later = new.iter().map(|r| r.from_ms).filter(|from| *from > now_ms);
    let moments: BTreeSet<i64> = once(now_ms).chain(later).collect();
    let mut all = Vec::new();
    for moment in moments {
        let (before, after) = (live(old, moment), live(new, moment));
        if before == after {
            continue;
        }
        for (at, row) in before.iter().enumerate() {
            if twin(&before, at, &after).is_none() {
                all.push(change(row, "row", dollars(Some(row.rates.input)), Json::Null));
            }
        }
        let standard = |rows: &[&Row]| rows.iter().find(|r| kind(r) == (Tier::Standard, false, false)).map(|r| r.rates);
        let Some(base) = standard(&before).or_else(|| standard(&after)) else { continue };
        for (at, row) in after.iter().enumerate() {
            let twin = twin(&after, at, &before);
            if let Some(twin) = twin
                && twin.over != row.over
            {
                all.push(change(row, "over", twin.over.into(), row.over.into()));
            }
            let was = twin.map_or(base, |r| r.rates);
            // 长上下文价变得和标准价一样，等于丢了加价。
            let flat = row.over > 0
                && twin.is_some_and(|t| Some(t.rates) != standard(&before))
                && standard(&after) == Some(row.rates);
            for ((field, old), (_, new)) in fields(&was).into_iter().zip(fields(&row.rates)) {
                let doubt = match (old, new) {
                    // 原来没有这一项或免费，没有旧价可比，和输入价比。
                    (None | Some(0), Some(new)) => base.input > 0 && new / WILD >= base.input,
                    (Some(old), Some(new)) => wild(old, new),
                    (Some(_), None) => twin.is_some(),
                    (None, None) => false,
                };
                if doubt || (flat && old != new) {
                    all.push(change(row, field, dollars(old), dollars(new)));
                }
            }
        }
    }
    all
}

fn names(model: &Model) -> impl Iterator<Item = &String> {
    once(&model.name).chain(&model.same)
}

/// 返回并好的价表。`held` 是沿用旧价的型号和原因，`offered` 是下载的原样，用户点“用新价”时再并一次。
/// `trusted` 里的型号不查。时间 O(写法数 + 型号数 × 档数²)。
pub fn merge(next: &Table, now: &Table, trusted: &HashSet<&str>, now_ms: i64) -> Result<Table, Why> {
    let was: Json = serde_json::from_str(&now.text)?;
    let mut all: Json = serde_json::from_str(&next.text)?;
    let offered = all["models"].clone();
    let mut held = Vec::new();
    let mut strip: HashSet<String> = HashSet::new();
    let mut back: Vec<&Model> = Vec::new();
    for model in now.models.iter().filter(|m| !trusted.contains(m.name.as_str())) {
        let mut changes: Vec<Json> = Vec::new();
        for rows in names(model).filter_map(|name| next.rows(&key(name))) {
            for one in doubts(&model.rows, rows, now_ms) {
                if !changes.contains(&one) {
                    changes.push(one);
                }
            }
        }
        if !changes.is_empty() {
            held.push(json!({ "name": model.name, "known": true, "changes": changes }));
            strip.extend(names(model).map(|name| key(name)));
            back.push(model);
        }
    }
    for model in next.models.iter().filter(|m| !trusted.contains(m.name.as_str())) {
        if names(model).any(|name| now.rows(&key(name)).is_some()) {
            continue;
        }
        let changes = doubts(&[], &model.rows, now_ms);
        if !changes.is_empty() {
            held.push(json!({ "name": model.name, "known": false, "changes": changes }));
            strip.extend(names(model).map(|name| key(name)));
        }
    }

    let models = all["models"].as_object_mut().ok_or_else(|| why("里面没有模型", "it lists no models"))?;
    models.retain(|name, entry| {
        if let Some(same) = entry.get_mut("same").and_then(Json::as_array_mut) {
            same.retain(|name| name.as_str().is_some_and(|name| !strip.contains(&key(name))));
        }
        !strip.contains(&key(name))
    });
    for model in back {
        models.insert(model.name.clone(), was["models"][&model.name].clone());
    }

    // 每种写法现在归在哪个型号下。
    let mut home: HashMap<String, String> = HashMap::new();
    for (name, entry) in models.iter() {
        let same = entry["same"].as_array().into_iter().flatten().filter_map(Json::as_str);
        for each in once(name.as_str()).chain(same) {
            home.insert(key(each), name.clone());
        }
    }
    for model in &now.models {
        let missing: Vec<&String> = names(model).filter(|name| !home.contains_key(&key(name))).collect();
        if missing.is_empty() {
            continue;
        }
        let main = names(model).find_map(|name| home.get(&key(name)));
        if let Some(entry) = main.and_then(|main| models.get_mut(main)).and_then(Json::as_object_mut) {
            // 只少了几种写法，补回去。
            if let Some(same) = entry.entry("same").or_insert_with(|| json!([])).as_array_mut() {
                same.extend(missing.into_iter().map(|name| Json::from(name.as_str())));
            }
        } else {
            let mut entry = was["models"][&model.name].clone();
            if entry["kept"].is_null() {
                entry["kept"] = (*next.updated).into();
            }
            models.insert(model.name.clone(), entry);
        }
    }

    all["offered"] = if held.is_empty() { Json::Null } else { offered };
    all["held"] = held.into();
    all["checked"] = true.into();
    Table::parse(all.to_string().into())
}
