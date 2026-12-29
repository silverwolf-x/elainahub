//! models.dev 只提供日期，不参加价格合并。只反序列化官方厂商的型号和日期。
use std::collections::HashMap;
use std::fmt;

use serde::de::{Deserialize, Deserializer, Error, IgnoredAny, MapAccess, Visitor};
use serde_json::{Value as Json, json};

use crate::litellm::VENDORS;
use crate::table::{Model, Table, Why, day, why};

/// 只读对象中指定的一项，其余值直接跳过。
struct Field<T, R>(&'static str, fn(T) -> R);

impl<'de, T: Deserialize<'de>, R> Visitor<'de> for Field<T, R> {
    type Value = R;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "an object containing {}", self.0)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<R, A::Error> {
        let Field(name, wrap) = self;
        let mut found = None;
        while let Some(key) = map.next_key::<String>()? {
            if key != name {
                map.next_value::<IgnoredAny>()?;
            } else if found.is_some() {
                return Err(A::Error::duplicate_field(name));
            } else {
                found = Some(wrap(map.next_value()?));
            }
        }
        found.ok_or_else(|| A::Error::missing_field(name))
    }
}

struct Entry(String);
struct Provider(HashMap<String, Entry>);

impl<'de> Deserialize<'de> for Entry {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        from.deserialize_map(Field("release_date", Entry))
    }
}

impl<'de> Deserialize<'de> for Provider {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        from.deserialize_map(Field("models", Provider))
    }
}

type Dates = HashMap<String, HashMap<String, String>>;
pub struct Releases(Dates);

struct Catalog;

impl<'de> Visitor<'de> for Catalog {
    type Value = Dates;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("models.dev catalog")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Dates, A::Error> {
        let mut dates = Dates::new();
        while let Some(vendor) = map.next_key::<String>()? {
            if vendor != "zhipuai" && !VENDORS.iter().any(|(_, id, _)| *id == vendor) {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            let Provider(entries) = map.next_value()?;
            let models = dates.entry(vendor.clone()).or_default();
            for (mut id, Entry(date)) in entries {
                // 只写到月的不能当作月初发布。
                if date.len() == 7 && day(&format!("{date}-01")).is_some() {
                    continue;
                }
                id.make_ascii_lowercase();
                if let Some(old) = models.get(&id) && *old != date {
                    return Err(A::Error::custom(format!("{vendor}/{id}: {old} / {date}")));
                }
                models.insert(id, date);
            }
        }
        Ok(dates)
    }
}

fn bad(detail: impl fmt::Display) -> Why {
    why("releases_bad", json!({ "detail": detail.to_string() }))
}

impl Releases {
    pub fn embedded(table: &Table, host: &elaina_plugin::Host) -> Self {
        let mut dates = Dates::new();
        for model in &table.models {
            if let Some(date) = model.about.as_ref().and_then(|a| a.released.as_deref()) {
                if day(date).is_none() {
                    host.note(1, &bad(format!("prices.json / {}: {date}", model.name)).0.to_string());
                    continue;
                }
                dates.entry(model.vendor.clone()).or_default().insert(model.name.to_ascii_lowercase(), date.into());
            }
        }
        Self(dates)
    }

    pub fn parse(text: &str, cached: bool) -> Result<(Self, Option<String>), Why> {
        let dates: Dates = if cached {
            serde_json::from_str(text).map_err(bad)?
        } else {
            let mut from = serde_json::Deserializer::from_str(text);
            let dates = from.deserialize_map(Catalog).map_err(bad)?;
            from.end().map_err(bad)?;
            dates
        };
        if dates.values().all(HashMap::is_empty) {
            return Err(why("prices_unknown", json!({})));
        }
        for (vendor, models) in &dates {
            for (id, date) in models {
                if day(date).is_none() {
                    return Err(bad(format!("{vendor}/{id}: {date}")));
                }
            }
        }
        let save = (!cached).then(|| serde_json::to_string(&dates)).transpose().map_err(bad)?;
        Ok((Self(dates), save))
    }

    pub fn about(&self, model: &Model) -> Option<Json> {
        // 同价的不同版本可能不同日发布，不从 same 推断主型号的日期。
        let id = model.name.to_ascii_lowercase();
        let get = |vendor: &str| self.0.get(vendor)?.get(&id);
        let released = get(&model.vendor)
            .or_else(|| if model.vendor == "zai" { get("zhipuai") } else { None })
            .cloned()
            .or_else(|| suffix(&id));
        let a = model.about.as_ref().map(|card| card.info).unwrap_or_default();
        let retires = model.about.as_ref().and_then(|card| card.retires.as_deref());
        if released.is_none() && retires.is_none() && a == Default::default() {
            return None;
        }
        Some(json!([a.context, a.output, a.can, a.efforts, a.thinks, a.effort, a.wire, retires, released]))
    }
}

fn suffix(id: &str) -> Option<String> {
    if let Some((_, date)) = id.split_at_checked(id.len().saturating_sub(11))
        && let Some(date) = date.strip_prefix('-')
        && day(date).is_some()
    {
        return Some(date.into());
    }
    let (_, digits) = id.rsplit_once('-')?;
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let date = format!("{}-{}-{}", &digits[..4], &digits[4..6], &digits[6..]);
    day(&date).map(|_| date)
}
