//! 清单的解析和检查，以及设置按清单的校验。都只在加载和改配置时跑。
use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::types::Protocol;

/// `[feature.<id>]` 里主程序自己用的键，插件的设置不能叫这些名字。
const RESERVED: [&str; 3] = ["enabled", "use", super::PIN];
/// 核心自己的表或目录用掉的名字。
const TAKEN: [&str; 2] = ["findings", "body"];

#[derive(Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnError {
    #[default]
    Skip,
    Fail,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Bool,
    Int,
    Num,
    Text,
    Choice,
    Map,
    List,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub default: Value,
    pub min: Option<f64>,
    pub max: Option<f64>,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    #[expect(dead_code, reason = "界面从清单 JSON 里读；列在这里是为了认出写错的键")]
    label: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    #[serde(default)]
    pub name: String,
    pub columns: Vec<String>,
    #[serde(default)]
    pub key: Vec<String>,
    /// 主键相同时往上加的整数列，别的列换成新的。加在库里做，插件不用先读旧值，回滚重写也不会多加。
    #[serde(default)]
    pub add: Vec<String>,
    pub keep_days: Option<u32>,
    /// 数据库里的全名。
    #[serde(skip)]
    pub full: String,
    #[serde(skip)]
    pub insert: String,
}

impl Table {
    /// 列名和 SQLite 类型。`check` 之后不会出错。
    pub fn columns(&self) -> impl Iterator<Item = (&str, &'static str)> {
        self.columns.iter().filter_map(|c| column(c))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Slot {
    Request,
    Account,
    Channel,
    Compare,
    Overview,
    Page,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    #[expect(dead_code, reason = "界面从清单 JSON 里读；列在这里是为了认出写错的键")]
    slot: Slot,
    pub sql: String,
    pub columns: Vec<Value>,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub label: Value,
}

/// 按钮按下后要用户先选什么。
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Ask {
    Channel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub id: String,
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    slot: Option<Slot>,
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    ask: Vec<Ask>,
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    label: Value,
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    confirm: Value,
}

/// 插件页按它分组。写了别的值，加载时报错。
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Group {
    Client,
    Route,
    Convert,
    Cost,
    Detect,
    Record,
    Notify,
}

/// 主程序定时下载、交给插件的文件。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feed {
    pub name: String,
    /// 只许 https。
    pub url: String,
    pub hours: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    pub order: u32,
    #[expect(dead_code, reason = "界面从清单 JSON 里读；列在这里是为了认出写错的值")]
    group: Group,
    #[serde(default)]
    pub name: Value,
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    about: Value,
    /// 关掉会怎样。
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    off: Value,
    /// 会改请求。
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    edits: bool,
    /// 会多花钱。
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    spends: bool,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub on_error: OnError,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub tick: bool,
    /// `record` 也看插件和网关自己发的请求。
    #[serde(default)]
    pub plugin_requests: bool,
    #[serde(default)]
    converts: Vec<String>,
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    source: Vec<Value>,
    #[serde(default, rename = "setting")]
    pub settings: Vec<Setting>,
    #[serde(default, rename = "feed")]
    pub feeds: Vec<Feed>,
    #[serde(default, rename = "table")]
    pub tables: Vec<Table>,
    #[serde(default, rename = "view")]
    pub views: Vec<View>,
    #[serde(default, rename = "action")]
    pub actions: Vec<Action>,
    /// `converts` 解析后的样子。
    #[serde(skip)]
    pub pairs: Vec<(Protocol, Protocol)>,
    /// 原文转成 JSON，给界面用。
    #[serde(skip)]
    pub json: Value,
}

/// `[a-z][a-z0-9_]*`，拿来当表名和列名。
fn is_name(text: &str) -> bool {
    text.len() <= 40
        && text.starts_with(|c: char| c.is_ascii_lowercase())
        && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn column(text: &str) -> Option<(&str, &'static str)> {
    let (name, kind) = text.split_once(' ')?;
    let kind = match kind.trim() {
        "int" => "INTEGER",
        "real" => "REAL",
        "text" => "TEXT",
        "blob" => "BLOB",
        _ => return None,
    };
    is_name(name).then_some((name, kind))
}

fn once<'a>(what: &str, names: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for name in names {
        if !seen.insert(name) {
            return Err(format!("{what} {name} 写了两次"));
        }
    }
    Ok(())
}

impl Setting {
    fn check(&self) -> Result<(), String> {
        if !is_name(&self.key) || RESERVED.contains(&self.key.as_str()) {
            return Err(format!("设置的键 {} 不能用", self.key));
        }
        if (self.kind == Kind::Choice) == self.choices.is_empty() {
            return Err(format!("设置 {}：choice 要写 choices，别的类型不能写", self.key));
        }
        self.accept(&self.default).map_err(|why| format!("设置 {} 的默认值不对：{why}", self.key))
    }

    fn accept(&self, value: &Value) -> Result<(), String> {
        let scalar = |v: &Value| !v.is_object() && !v.is_array() && !v.is_null();
        let number = |v: f64| {
            if self.min.is_some_and(|min| v < min) || self.max.is_some_and(|max| v > max) {
                let side = |v: Option<f64>| v.map_or("不限".to_owned(), |v| v.to_string());
                return Err(format!("要在 {} 到 {} 之间", side(self.min), side(self.max)));
            }
            Ok(())
        };
        match self.kind {
            Kind::Bool if value.is_boolean() => Ok(()),
            Kind::Bool => Err("要是 true 或 false".into()),
            Kind::Int => number(value.as_i64().ok_or("要是整数")? as f64),
            Kind::Num => number(value.as_f64().ok_or("要是数字")?),
            Kind::Text if value.is_string() => Ok(()),
            Kind::Text => Err("要是文字".into()),
            Kind::Choice => {
                let known = value.as_str().is_some_and(|v| self.choices.iter().any(|c| c == v));
                known.then_some(()).ok_or_else(|| format!("只能是 {}", self.choices.join("、")))
            }
            Kind::Map if value.as_object().is_some_and(|all| all.values().all(scalar)) => Ok(()),
            Kind::Map => Err("要是一张表，值是文字、数字或开关".into()),
            Kind::List if value.as_array().is_some_and(|all| all.iter().all(scalar)) => Ok(()),
            Kind::List => Err("要是一个列表，每项是文字、数字或开关".into()),
        }
    }
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let bad = |e: &dyn std::fmt::Display| format!("清单读不懂：{e}");
        let mut manifest: Manifest = toml_edit::de::from_str(text).map_err(|e| bad(&e))?;
        manifest.json = toml_edit::de::from_str(text).map_err(|e| bad(&e))?;
        manifest.check().map_err(|why| bad(&why))?;
        Ok(manifest)
    }

    fn check(&mut self) -> Result<(), String> {
        let id = &self.id;
        if !is_name(&id.replace('-', "_")) || id.contains('_') || TAKEN.contains(&id.trim_start_matches("ft-")) {
            return Err(format!("id {id} 不能用，只能是小写字母、数字和 -"));
        }
        for setting in &self.settings {
            setting.check()?;
        }
        once("设置", self.settings.iter().map(|s| s.key.as_str()))?;
        for feed in &self.feeds {
            let https = feed.url.parse::<hyper::Uri>().is_ok_and(|u| u.scheme_str() == Some("https"));
            if !is_name(&feed.name) || !https || !(1..=720).contains(&feed.hours) {
                return Err(format!("feed {} 不对：地址要以 https:// 开头，hours 在 1 到 720 之间", feed.name));
            }
        }
        once("feed", self.feeds.iter().map(|f| f.name.as_str()))?;
        once("按钮", self.actions.iter().map(|a| a.id.as_str()))?;
        for text in &self.converts {
            let protocol = |name: &str| {
                serde_json::from_value(Value::from(name)).map_err(|_| format!("converts 里不认识的协议 {name}"))
            };
            let (from, to) = text.split_once('>').ok_or_else(|| format!("converts 要写成 a>b：{text}"))?;
            self.pairs.push((protocol(from)?, protocol(to)?));
        }
        let base = format!("ft_{}", id.strip_prefix("ft-").unwrap_or(id).replace('-', "_"));
        for table in &mut self.tables {
            table.full = if table.name.is_empty() { base.clone() } else { format!("{base}_{}", table.name) };
            let names: Vec<&str> = table.columns().map(|(name, _)| name).collect();
            if !(table.name.is_empty() || is_name(&table.name))
                || names.is_empty()
                || names.len() != table.columns.len()
            {
                return Err(format!("表 {} 的名字或列写得不对，列要写成 \"名字 int|real|text|blob\"", table.full));
            }
            once("列", names.iter().copied())?;
            if let Some(key) = table.key.iter().find(|key| !names.contains(&key.as_str())) {
                return Err(format!("表 {} 的主键 {key} 不是它的列", table.full));
            }
            if table.keep_days.is_some() && !names.contains(&"time_ms") {
                return Err(format!("表 {} 写了 keep_days，就要有 time_ms 列", table.full));
            }
            let is_key = |name: &str| table.key.iter().any(|k| k == name);
            let adds = |name: &str| table.add.iter().any(|a| a == name);
            let sums = table.columns().filter(|(name, kind)| adds(name) && !is_key(name) && *kind == "INTEGER");
            if sums.count() != table.add.len() || (table.key.is_empty() && !table.add.is_empty()) {
                return Err(format!("表 {} 的 add 只能写主键以外的 int 列，每列一次，表还要有主键", table.full));
            }
            let marks: Vec<String> = (1..=names.len()).map(|n| format!("?{n}")).collect();
            let rest = names.iter().filter(|name| !is_key(name)).map(|name| {
                // 加到放不下时 SQLite 会改用小数，封顶在最大的整数。
                let sum = format!("min({}, ifnull(\"{name}\", 0) + excluded.\"{name}\")", i64::MAX);
                format!("\"{name}\" = {}", if adds(name) { sum } else { format!("excluded.\"{name}\"") })
            });
            let (verb, tail) = if table.add.is_empty() {
                ("INSERT OR REPLACE", String::new())
            } else {
                ("INSERT", format!(" ON CONFLICT DO UPDATE SET {}", rest.collect::<Vec<_>>().join(",")))
            };
            let (into, marks) = (names.join("\",\""), marks.join(","));
            let insert = format!("{verb} INTO {} (\"{into}\") VALUES ({marks}){tail}", table.full);
            table.insert = insert;
        }
        once("表", self.tables.iter().map(|t| t.full.as_str()))?;
        if let Some(view) = self.views.iter().find(|v| v.sql.trim().is_empty() || v.columns.is_empty()) {
            return Err(format!("视图要有 sql 和 columns：{}", view.label));
        }
        Ok(())
    }

    /// 要读请求正文。
    pub fn needs_body(&self) -> bool {
        self.needs.iter().any(|n| n == "body")
    }

    /// 配置盖在默认值上面，得到交给插件的设置。第二项是清单里没有的键。
    pub fn settings(&self, given: &Map<String, Value>) -> Result<(Value, Vec<String>), String> {
        let mut all = BTreeMap::new();
        for setting in &self.settings {
            let value = given.get(&setting.key).unwrap_or(&setting.default);
            setting.accept(value).map_err(|why| format!("设置 {} 不对：{why}", setting.key))?;
            all.insert(setting.key.clone(), value.clone());
        }
        let unknown = given.keys().filter(|k| !all.contains_key(*k) && !RESERVED.contains(&k.as_str())).cloned();
        let unknown = unknown.collect();
        Ok((Value::Object(all.into_iter().collect()), unknown))
    }
}
