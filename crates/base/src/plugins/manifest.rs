//! 清单的解析和检查，以及设置按清单的校验。都只在加载和改配置时跑。
use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Map, Value};

use super::{coded, said};
use crate::said::Said;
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
    #[serde(default)]
    #[expect(dead_code, reason = "设置说明由管理界面从清单 JSON 读取")]
    note: Value,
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
    pub label: Value,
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
    label: Value,
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    confirm: Value,
}

/// `[[same]]` 的一条：同协议请求满足它时要经过本插件，其余同协议请求直通、不调用插件。
/// 一条里写了的条件都要满足，没写的不看；除了 `marked`，都只看生成请求。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Same {
    pub protocols: Vec<Protocol>,
    /// 渠道预设的编号，如 `bailian`。
    #[serde(default)]
    pub vendors: Vec<String>,
    /// 渠道和模型要求回传历史思考，由 `reasoning.toml` 认出。
    #[serde(default)]
    pub replay: bool,
    /// 请求类别，写法同请求记录，如 `compaction`。
    #[serde(default, rename = "class")]
    class_name: Option<String>,
    #[serde(skip)]
    pub class: Option<u8>,
    /// 正文里要出现的原文。
    #[serde(default)]
    pub mentions: Option<String>,
    /// 正文带网关写进历史的标记。单独成一条，不和别的条件合写。
    #[serde(default)]
    pub marked: bool,
    /// 插件出错时请求失败，不带着原文照发。
    #[serde(default)]
    pub strict: bool,
}

/// 插件页按它分组。写了别的值，加载时报错。
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Group {
    Route,
    Detect,
    Record,
    Client,
}

/// 主程序定时下载的几份文件，拼成 `{"名字": 内容}` 交给插件。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feed {
    pub name: String,
    /// 只许 https。`{}` 换成 `parts` 里的名字就是那一份的地址。
    pub url: String,
    pub parts: Vec<String>,
    /// 几小时下载一次，写的是本插件一个整数设置的键，用户能改。
    pub hours: String,
}

impl Feed {
    pub fn at(&self, part: &str) -> String {
        self.url.replace("{}", part)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    pub order: u32,
    #[expect(dead_code, reason = "界面从清单 JSON 里读；列在这里是为了认出写错的值")]
    group: Group,
    /// 界面图标表里的名字，没写或不认识的画插头。
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    icon: String,
    #[serde(default)]
    pub name: Value,
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    about: Value,
    /// 关掉会怎样。
    #[serde(default)]
    #[expect(dead_code, reason = "同上")]
    off: Value,
    /// 运行时说的话，键对应 `{ zh, en }`。页面从清单 JSON 里读，弹通知时网关在这里查。
    #[serde(default)]
    pub text: Value,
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
    /// 同协议请求什么时候要经过本插件，见 [`Same`]。
    #[serde(default)]
    pub same: Vec<Same>,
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
            return Err(coded(Said::new("error.plugin.twice").with("name", format!("{what} {name}"))));
        }
    }
    Ok(())
}

impl Setting {
    fn check(&self) -> Result<(), String> {
        if !is_name(&self.key) || RESERVED.contains(&self.key.as_str()) {
            return Err(coded(Said::new("error.plugin.setting_key").with("name", self.key.as_str())));
        }
        if (self.kind == Kind::Choice) == self.choices.is_empty() {
            return Err(coded(Said::new("error.plugin.choices").with("name", self.key.as_str())));
        }
        self.accept(&self.default).map_err(|why| {
            coded(Said::new("error.plugin.setting_default").with("name", self.key.as_str()).with("why", said("", &why)))
        })
    }

    fn accept(&self, value: &Value) -> Result<(), String> {
        let scalar = |v: &Value| !v.is_object() && !v.is_array() && !v.is_null();
        let number = |v: f64| {
            if self.min.is_some_and(|min| v < min) || self.max.is_some_and(|max| v > max) {
                let side = |v: Option<f64>| v.map_or("∞".to_owned(), |v| v.to_string());
                return Err(coded(Said::new("error.plugin.range").with("min", side(self.min)).with("max", side(self.max))));
            }
            Ok(())
        };
        match self.kind {
            Kind::Bool if value.is_boolean() => Ok(()),
            Kind::Bool => Err(coded(Said::new("error.plugin.want_bool"))),
            Kind::Int => number(value.as_i64().ok_or_else(|| coded(Said::new("error.plugin.want_int")))? as f64),
            Kind::Num => number(value.as_f64().ok_or_else(|| coded(Said::new("error.plugin.want_num")))?),
            Kind::Text if value.is_string() => Ok(()),
            Kind::Text => Err(coded(Said::new("error.plugin.want_text"))),
            Kind::Choice => {
                let known = value.as_str().is_some_and(|v| self.choices.iter().any(|c| c == v));
                known.then_some(()).ok_or_else(|| coded(Said::new("error.plugin.one_of").with("options", self.choices.clone())))
            }
            // 值也可以是一层对象，里面只放文字和数字。
            Kind::Map if value.as_object().is_some_and(|all| {
                all.values().all(|v| scalar(v) || v.as_object().is_some_and(|one| one.values().all(scalar)))
            }) => Ok(()),
            Kind::Map => Err(coded(Said::new("error.plugin.want_map"))),
            Kind::List if value.as_array().is_some_and(|all| all.iter().all(scalar)) => Ok(()),
            Kind::List => Err(coded(Said::new("error.plugin.want_list"))),
        }
    }
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let bad = |e: &dyn std::fmt::Display| coded(Said::new("error.plugin.manifest").with("why", said("", &e.to_string())));
        let mut manifest: Manifest = toml_edit::de::from_str(text).map_err(|e| bad(&e))?;
        manifest.json = toml_edit::de::from_str(text).map_err(|e| bad(&e))?;
        manifest.check().map_err(|why| bad(&why))?;
        Ok(manifest)
    }

    fn check(&mut self) -> Result<(), String> {
        let id = &self.id;
        if !is_name(&id.replace('-', "_")) || id.contains('_') || TAKEN.contains(&id.as_str()) {
            return Err(coded(Said::new("error.plugin.bad_id").with("id", id.as_str())));
        }
        for setting in &self.settings {
            setting.check()?;
        }
        once("setting", self.settings.iter().map(|s| s.key.as_str()))?;
        for feed in &self.feeds {
            let https = |part: &String| {
                is_name(part) && feed.at(part).parse::<hyper::Uri>().is_ok_and(|u| u.scheme_str() == Some("https"))
            };
            let parts = feed.url.contains("{}") && !feed.parts.is_empty() && feed.parts.iter().all(https);
            let hours = |s: &Setting| s.key == feed.hours && s.kind == Kind::Int && s.min.is_some_and(|min| min >= 1.0);
            if !is_name(&feed.name) || !parts || !self.settings.iter().any(hours) {
                return Err(coded(Said::new("error.plugin.bad_feed").with("name", feed.name.as_str())));
            }
        }
        once("feed", self.feeds.iter().map(|f| f.name.as_str()))?;
        once("action", self.actions.iter().map(|a| a.id.as_str()))?;
        for text in &self.converts {
            let protocol = |name: &str| {
                serde_json::from_value(Value::from(name)).map_err(|_| coded(Said::new("error.plugin.protocol").with("name", name)))
            };
            let (from, to) = text.split_once('>').ok_or_else(|| coded(Said::new("error.plugin.converts").with("text", text.as_str())))?;
            self.pairs.push((protocol(from)?, protocol(to)?));
        }
        for same in &mut self.same {
            let bad = |text: &str| coded(Said::new("error.plugin.same").with("text", text));
            if same.protocols.is_empty() {
                return Err(bad("protocols"));
            }
            if let Some(p) = same.protocols.iter().find(|&&p| !self.pairs.contains(&(p, p))) {
                return Err(bad(&format!("protocols: {p:?}")));
            }
            if same.marked && (!same.vendors.is_empty() || same.replay || same.class_name.is_some() || same.mentions.is_some()) {
                return Err(bad("marked"));
            }
            if let Some(name) = &same.class_name {
                let code = crate::forward::scan::CLASSES.iter().find(|(one, _)| one == name).map(|(_, code)| *code);
                same.class = Some(code.ok_or_else(|| bad(&format!("class: {name}")))?);
            }
        }
        let base = format!("ft_{}", id.replace('-', "_"));
        for table in &mut self.tables {
            table.full = if table.name.is_empty() { base.clone() } else { format!("{base}_{}", table.name) };
            let names: Vec<&str> = table.columns().map(|(name, _)| name).collect();
            if !(table.name.is_empty() || is_name(&table.name))
                || names.is_empty()
                || names.len() != table.columns.len()
            {
                return Err(coded(Said::new("error.plugin.bad_table").with("name", table.full.as_str())));
            }
            once("column", names.iter().copied())?;
            if let Some(key) = table.key.iter().find(|key| !names.contains(&key.as_str())) {
                return Err(coded(Said::new("error.plugin.bad_key").with("name", table.full.as_str()).with("key", key.as_str())));
            }
            if table.keep_days.is_some() && !names.contains(&"time_ms") {
                return Err(coded(Said::new("error.plugin.keep_days").with("name", table.full.as_str())));
            }
            let is_key = |name: &str| table.key.iter().any(|k| k == name);
            let adds = |name: &str| table.add.iter().any(|a| a == name);
            let sums = table.columns().filter(|(name, kind)| adds(name) && !is_key(name) && *kind == "INTEGER");
            if sums.count() != table.add.len() || (table.key.is_empty() && !table.add.is_empty()) {
                return Err(coded(Said::new("error.plugin.bad_add").with("name", table.full.as_str())));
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
        once("table", self.tables.iter().map(|t| t.full.as_str()))?;
        if let Some(view) = self.views.iter().find(|v| v.sql.trim().is_empty() || v.columns.is_empty()) {
            return Err(coded(Said::new("error.plugin.bad_view").with("name", view.label.to_string())));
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
            setting.accept(value).map_err(|why| {
                coded(Said::new("error.plugin.setting").with("name", setting.key.as_str()).with("why", said("", &why)))
            })?;
            all.insert(setting.key.clone(), value.clone());
        }
        let unknown = given.keys().filter(|k| !all.contains_key(*k) && !RESERVED.contains(&k.as_str())).cloned();
        let unknown = unknown.collect();
        Ok((Value::Object(all.into_iter().collect()), unknown))
    }
}
