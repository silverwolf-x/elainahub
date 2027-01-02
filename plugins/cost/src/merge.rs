//! 把下载的价表并进正在用的那份。逐个型号比：可疑的沿用旧价，等用户点“用新价”；没了的沿用最后的价。
//! 不设期限自动收下：来源坏了几天也不会算错钱。每个型号各管各的，所以一个可疑的价不挡别的型号更新。
use std::collections::{BTreeSet, HashMap, HashSet};
use std::iter::once;
use std::sync::Arc;

use serde_json::{Value as Json, json};

use crate::names::key;
use crate::table::{Model, Row, Table, Tier, Why, dollars};

/// 差到十倍就可疑：官方调价没有这么大的，单位写错至少差十倍。
const WILD: u64 = 10;

/// 同一种档：长上下文价、空闲时段价格、各档位。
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
    let price = |pico: Option<u64>| json!(pico.map(dollars));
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
                all.push(change(row, "row", price(Some(row.rates.input)), Json::Null));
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
            for ((field, old), (_, new)) in was.fields().into_iter().zip(row.rates.fields()) {
                let doubt = match (old, new) {
                    // 原来没有这一项或免费，没有旧价可比，和输入价比。
                    (None | Some(0), Some(new)) => base.input > 0 && new / WILD >= base.input,
                    (Some(old), Some(new)) => wild(old, new),
                    (Some(_), None) => twin.is_some(),
                    (None, None) => false,
                };
                if doubt || (flat && old != new) {
                    all.push(change(row, field, price(old), price(new)));
                }
            }
        }
    }
    all
}

/// 返回并好的价表，和有没有原来查不到价（或搜索价）、现在查得到的写法。`trusted` 里的型号不查。时间 O(写法数 + 型号数 × (档数² + log 型号数))，空间 O(写法数)，没变的型号不复制。
pub fn merge(next: &Table, now: &Table, trusted: &HashSet<&str>, now_ms: i64) -> Result<(Table, bool), Why> {
    let asked = |model: &&Arc<Model>| !trusted.contains(model.name.as_str());
    let mut models: Vec<Arc<Model>> = Vec::with_capacity(next.models.len() + now.models.len());
    let mut held = Vec::new();
    // 不用新价的写法。
    let mut strip: HashSet<String> = HashSet::new();
    for model in now.models.iter().filter(asked) {
        let mut changes: Vec<Json> = Vec::new();
        for rows in model.names().filter_map(|name| next.rows(&key(name))) {
            for one in doubts(&model.rows, rows, now_ms) {
                if !changes.contains(&one) {
                    changes.push(one);
                }
            }
        }
        if !changes.is_empty() {
            held.push(json!({ "name": model.name, "known": true, "changes": changes }));
            strip.extend(model.names().map(|name| key(name)));
            models.push(model.clone());
        }
    }
    for model in next.models.iter().filter(asked) {
        if model.names().any(|name| now.rows(&key(name)).is_some()) {
            continue;
        }
        let changes = doubts(&[], &model.rows, now_ms);
        if !changes.is_empty() {
            held.push(json!({ "name": model.name, "known": false, "changes": changes }));
            strip.extend(model.names().map(|name| key(name)));
        }
    }

    let fine = |name: &String| !strip.contains(&key(name));
    for model in next.models.iter().filter(|model| fine(&model.name)) {
        let mut model = model.clone();
        if !model.same.iter().all(fine) {
            Arc::make_mut(&mut model).same.retain(fine);
        }
        models.push(model);
    }

    // 每种写法现在归在哪个型号下。
    let mut home: HashMap<String, usize> = HashMap::new();
    let mut fresh = false;
    for (at, model) in models.iter().enumerate() {
        for name in model.names().map(|name| key(name)) {
            // 每个生效日期都有标准价（换算时保证），所以有这个型号就是有价。
            fresh |= now.model(&name).is_none_or(|old| {
                old.search.is_none() && model.search.is_some() || old.alpha_search.is_none() && model.alpha_search.is_some()
            });
            home.insert(name, at);
        }
    }
    for model in &now.models {
        let missing: Vec<&String> = model.names().filter(|name| !home.contains_key(&key(name))).collect();
        if missing.is_empty() {
            continue;
        }
        if let Some(at) = model.names().find_map(|name| home.get(&key(name))) {
            // 只少了几种写法，补回去。
            Arc::make_mut(&mut models[*at]).same.extend(missing.into_iter().cloned());
        } else {
            let mut model = model.clone();
            if model.kept.is_none() {
                Arc::make_mut(&mut model).kept = Some(next.updated.clone());
            }
            models.push(model);
        }
    }

    let offered = if held.is_empty() { Vec::new() } else { next.models.clone() };
    Ok((Table::new(&next.updated, models, held.into(), offered)?, fresh))
}
