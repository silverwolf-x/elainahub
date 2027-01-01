//! 模型的发布日期，取自 models.dev 的 `release_date`，只给模型页排序和展示，不参加计价。
//! AxonHub（`internal/server/biz/catalog_filter.go` 的 `sortModelsByReleaseDate`）和 new-api（`web/src/features/pricing` 的 `release_date`）用的也是它。
//! 只读价表那 12 家官方厂商的型号和日期，其余字段跳过。只写到月的不收：当成月初会排错。
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fmt;
use std::marker::PhantomData;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::{Value as Json, json};

use crate::litellm::VENDORS;
use crate::table::{Why, day, why};

/// 厂商 → 小写型号 → `YYYY-MM-DD`。内嵌的 `releases.json` 和存盘的都是这个形状。
type Dates = BTreeMap<String, BTreeMap<String, String>>;

pub struct Releases(Dates);

/// 对象里只读 `key` 一项，其余跳过。没有这一项是 `None`。
struct Pick<S>(&'static str, S);

impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for Pick<S> {
    type Value = Option<S::Value>;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Self::Value, D::Error> {
        from.deserialize_map(self)
    }
}

impl<'de, S: DeserializeSeed<'de>> Visitor<'de> for Pick<S> {
    type Value = Option<S::Value>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "an object with {}", self.0)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let Pick(want, seed) = self;
        let (mut seed, mut found) = (Some(seed), None);
        while let Some(key) = map.next_key::<String>()? {
            match seed.take_if(|_| key == want) {
                Some(seed) => found = Some(map.next_value_seed(seed)?),
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(found)
    }
}

/// 一家的 `models`：型号到日期。只差大小写的两个型号日期不同，就不知道哪个对，两个都不要。
struct Models;

impl<'de> DeserializeSeed<'de> for Models {
    type Value = BTreeMap<String, String>;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Self::Value, D::Error> {
        from.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Models {
    type Value = BTreeMap<String, String>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("models by id")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut all = BTreeMap::new();
        while let Some(id) = map.next_key::<String>()? {
            let date = map.next_value_seed(Pick("release_date", PhantomData::<Json>))?;
            let Some(date) = date.as_ref().and_then(Json::as_str).filter(|date| day(date).is_some()) else { continue };
            match all.entry(id.to_lowercase()) {
                Entry::Vacant(slot) => {
                    slot.insert(date.to_owned());
                }
                Entry::Occupied(mut slot) if slot.get() != date => {
                    slot.insert(String::new());
                }
                Entry::Occupied(_) => {}
            }
        }
        all.retain(|_, date| !date.is_empty());
        Ok(all)
    }
}

/// models.dev 的整份：厂商到它的信息。
struct Catalog;

impl<'de> Visitor<'de> for Catalog {
    type Value = Dates;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("providers by id")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Dates, A::Error> {
        let mut all = Dates::new();
        while let Some(vendor) = map.next_key::<String>()? {
            if !VENDORS.iter().any(|(_, ours, _)| *ours == vendor) {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            if let Some(models) = map.next_value_seed(Pick("models", Models))?.filter(|models| !models.is_empty()) {
                all.insert(vendor, models);
            }
        }
        Ok(all)
    }
}

impl Releases {
    /// `fresh` 是刚下载的 models.dev 原文，否则是内嵌或存盘的精简形状。返回要存盘的精简形状，`None` 表示照原样存。
    /// 一个认识的日期都没有就整份不要。时间 O(字节数)，空间 O(收下的型号数)。
    pub fn parse(text: &str, fresh: bool) -> Result<(Releases, Option<String>), Why> {
        let dates: Dates = if fresh {
            let mut from = serde_json::Deserializer::from_str(text);
            let dates = from.deserialize_map(Catalog)?;
            from.end()?;
            dates
        } else {
            serde_json::from_str(text)?
        };
        let mut all = dates.iter().flat_map(|(vendor, models)| models.iter().map(move |(id, date)| (vendor, id, date)));
        if let Some((vendor, id, date)) = all.find(|(.., date)| day(date).is_none()) {
            let model = [vendor.as_str(), id.as_str()].join("/");
            return Err(why("releases_date", json!({ "model": model, "date": date })));
        }
        if dates.is_empty() {
            return Err(why("releases_empty", json!({})));
        }
        let save = fresh.then(|| serde_json::to_string(&dates)).transpose()?;
        Ok((Releases(dates), save))
    }

    /// 这一家的这个型号哪天发布。O(名字长度 + log 型号数)。
    pub fn of(&self, vendor: &str, name: &str) -> Option<&str> {
        self.0.get(vendor)?.get(&name.to_lowercase()).map(String::as_str)
    }
}

/// 名字末尾写着的发布日期：`-2025-08-07`、`-20250807`。`-0807`、`-2512` 猜不出年份或日子，不收。
pub fn named(name: &str) -> Option<String> {
    let long = name.len().checked_sub(11).and_then(|at| name.get(at..)).and_then(|tail| tail.strip_prefix('-'));
    if let Some(date) = long.filter(|date| day(date).is_some()) {
        return Some(date.to_owned());
    }
    let (_, digits) = name.rsplit_once('-')?;
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let date = format!("{}-{}-{}", &digits[..4], &digits[4..6], &digits[6..]);
    day(&date).is_some().then_some(date)
}
