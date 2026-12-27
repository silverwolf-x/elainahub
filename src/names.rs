//! 把中转起的模型名归到官方名。只在生成配置快照时匹配，请求路径上只查表。
//! 默认规则在 `assets/names.toml`。
use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex_lite::Regex;
use serde::Deserialize;

#[derive(Deserialize)]
struct File {
    name: BTreeMap<String, Rule>,
}

#[derive(Deserialize)]
struct Rule {
    pattern: String,
}

type Rules = BTreeMap<String, Regex>;

static BUILTIN: LazyLock<Result<Rules, String>> = LazyLock::new(|| {
    let file: File = toml_edit::de::from_str(include_str!("../assets/names.toml")).map_err(|e| e.to_string())?;
    let compile = |(name, rule): (String, Rule)| match Regex::new(&rule.pattern) {
        Ok(regex) => Ok((name, regex)),
        Err(e) => Err(format!("模型名规则 {name} 写错了：{e}")),
    };
    file.name.into_iter().map(compile).collect()
});

/// `model` 的官方名。和官方名只差大小写的直接算；否则要恰好一条规则匹配，匹配到两条的不归类。
/// 时间 O(规则数 × 名字长度)，空间 O(1)。
pub(crate) fn official(model: &str) -> Result<Option<&'static str>, String> {
    let rules = BUILTIN.as_ref().map_err(Clone::clone)?;
    let model = model.to_lowercase();
    if let Some((name, _)) = rules.get_key_value(&model) {
        return Ok(Some(name));
    }
    let mut hits = rules.iter().filter(|(_, regex)| regex.is_match(&model));
    Ok(match (hits.next(), hits.next()) {
        (Some((name, _)), None) => Some(name),
        _ => None,
    })
}
