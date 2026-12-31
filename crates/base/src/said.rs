//! 网关说的话：编号加参数。页面自己翻译，没有页面的地方（客户端报错、托盘菜单、日志）用 [`Said::text`] 翻译。
//! 句子在 `ui/locales/gateway.语言.toml`，根目录的 `build.rs` 列目录嵌进主程序，启动时交进来，加语言不用改这里。
use std::borrow::Cow;
use std::sync::{LazyLock, OnceLock};

use elaina_plugin::clock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::embedded;

/// 没设语言，或设的语言没有文件时用它。
pub const DEFAULT: &str = "zh";

/// 和 `Embedded::locales` 一一对应，哪种语言用到了才解析哪种。
static TABLES: LazyLock<Vec<OnceLock<Value>>> = LazyLock::new(|| embedded().locales.iter().map(|_| OnceLock::new()).collect());

pub fn known(language: &str) -> bool {
    embedded().locales.iter().any(|(name, _)| *name == language)
}

fn phrase(language: &str, key: &str) -> Option<&'static str> {
    let locales = embedded().locales;
    let at = locales.iter().position(|(name, _)| *name == language)?;
    let table = TABLES[at].get_or_init(|| match toml_edit::de::from_str(locales[at].1) {
        Ok(table) => table,
        Err(e) => panic!("gateway.{language}.toml 读不懂：{e}"),
    });
    key.split('.').try_fold(table, |at, part| at.get(part))?.as_str()
}

/// 一句话。参数可以是文字、数字、列表或另一句 `Said`。
/// 名字以 `_ms` 结尾的是 Unix 毫秒，以 `_usd` 结尾的是美元。上游的原话放 `detail`，不翻译。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
    key: Cow<'static, str>,
    #[serde(default)]
    args: Map<String, Value>,
}

impl Said {
    pub fn new(key: &'static str) -> Said {
        Said { key: Cow::Borrowed(key), args: Map::new() }
    }

    pub fn rule(id: u8) -> Said {
        Said { key: Cow::Owned(format!("rule.{id}")), args: Map::new() }
    }

    pub fn with(mut self, name: &str, value: impl Into<Value>) -> Said {
        self.args.insert(name.to_owned(), value.into());
        self
    }

    pub fn arg(&self, name: &str) -> Option<&Value> {
        self.args.get(name)
    }

    /// 时间 O(译文长 + 参数长)。缺译文时退到英文，再退到中文，都没有就写编号。
    pub fn text(&self, language: &str) -> String {
        let language = if known(language) { language } else { DEFAULT };
        let Some(mut rest) = [language, "en", DEFAULT].into_iter().find_map(|one| phrase(one, &self.key)) else {
            return self.key.to_string();
        };
        let mut out = String::with_capacity(rest.len() + 32);
        while let Some((before, (name, after))) =
            rest.split_once("%{").and_then(|(before, tail)| Some((before, tail.split_once('}')?)))
        {
            out.push_str(before);
            if let Some(value) = self.args.get(name) {
                out.push_str(&show(name, value, language));
            }
            rest = after;
        }
        out.push_str(rest);
        out
    }
}

pub fn show(name: &str, value: &Value, language: &str) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(all) => {
            let all: Vec<String> = all.iter().map(|one| show(name, one, language)).collect();
            let key = if value[0].is_object() { "notice.semicolon" } else { "notice.comma" };
            all.join(phrase(language, key).unwrap_or(", "))
        }
        Value::Object(_) => match Said::deserialize(value) {
            Ok(said) => said.text(language),
            Err(_) => value.to_string(),
        },
        Value::Number(n) if name.ends_with("_ms") => n.as_i64().map_or_else(|| n.to_string(), time),
        Value::Number(n) if name.ends_with("_usd") => format!("${:.4}", n.as_f64().unwrap_or_default()),
        _ => value.to_string(),
    }
}

/// 本机时区的年月日和时分。
fn time(at_ms: i64) -> String {
    let local = clock::local_ms(at_ms);
    let (date, minute) = (clock::date(local), local.rem_euclid(86_400_000) / 60_000);
    format!("{}-{:02}-{:02} {:02}:{:02}", date / 10_000, date / 100 % 100, date % 100, minute / 60, minute % 60)
}

impl From<Said> for Value {
    fn from(said: Said) -> Value {
        Value::Object(Map::from_iter([("key".to_owned(), said.key.into()), ("args".to_owned(), said.args.into())]))
    }
}
