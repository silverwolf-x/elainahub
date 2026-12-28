//! 用户写的别名。
use std::collections::HashMap;

use serde_json::Value as Json;

use super::same::{bare, same_model};

/// 发出的模型（小写）→ 上游可能回的名字。
#[derive(Default)]
pub struct Aliases(HashMap<String, Vec<String>>);

impl Aliases {
    pub fn parse(map: &Json) -> Result<Aliases, String> {
        let mut all = HashMap::new();
        for (sent, names) in map.as_object().into_iter().flatten() {
            let names = names.as_str().ok_or_else(|| elaina_plugin::said!("alias_text", sent = sent).to_string())?;
            let names: Vec<String> = names.split([',', '，']).map(|n| n.trim().to_owned()).collect();
            all.insert(sent.trim().to_lowercase(), names);
        }
        Ok(Aliases(all))
    }

    pub fn same(&self, sent: &str, reported: &str) -> bool {
        let given = || self.0.get(&sent.to_lowercase()).or_else(|| self.0.get(&bare(sent).to_lowercase()));
        same_model(sent, reported) || given().is_some_and(|names| names.iter().any(|n| same_model(n, reported)))
    }
}
