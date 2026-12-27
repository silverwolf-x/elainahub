//! 两个模型名是不是同一个。只忽略大小写、路由前缀、`:free` 这类路由标签和日期后缀，
//! 其余靠用户写的别名，不做模糊匹配。
use std::collections::HashMap;

use serde_json::Value as Json;

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// 拆成去掉日期后缀的名字，和有没有拆掉东西。认 `-2025-08-07`、`-20250929`、`-09-2025`、
/// `-0613`、`-250115`、`-001`。`-latest` 指向某个带日期的版本，也去掉。
fn undated(name: &str) -> (&str, bool) {
    let cut = |parts: usize| name.rsplitn(parts + 1, '-').collect::<Vec<_>>();
    if let [day, month, year, base] = cut(3)[..]
        && [day, month, year].into_iter().all(digits)
        && (year.len(), month.len(), day.len()) == (4, 2, 2)
    {
        return (base, true);
    }
    if let [year, month, base] = cut(2)[..]
        && digits(year)
        && digits(month)
        && (month.len(), year.len()) == (2, 4)
    {
        return (base, true);
    }
    if let [last, base] = cut(1)[..] {
        let dated = digits(last) && (matches!(last.len(), 4 | 6 | 8) || (last.len() == 3 && last.starts_with('0')));
        if dated || last.eq_ignore_ascii_case("latest") {
            return (base, true);
        }
    }
    (name, false)
}

fn bare(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// 只影响怎么选路，不是另一个模型。和核心 `scan.rs` 的那份相同。
const ROUTING_TAGS: [&str; 9] =
    ["free", "thinking", "online", "nitro", "floor", "extended", "beta", "exacto", "latest"];

/// 去掉路由前缀，分成名字和标签。`:8b` 是大小，不同就是另一个模型。
fn name_and_tag(model: &str) -> (&str, &str) {
    let (name, tag) = bare(model).split_once(':').unwrap_or((bare(model), ""));
    let routing = ROUTING_TAGS.iter().any(|word| tag.eq_ignore_ascii_case(word));
    (name, if routing { "" } else { tag })
}

/// 两边都带日期时，日期也要相同。
pub fn same_model(a: &str, b: &str) -> bool {
    let ((a, tag), (b, other)) = (name_and_tag(a), name_and_tag(b));
    if !tag.eq_ignore_ascii_case(other) {
        return false;
    }
    let (a, b) = (a.replace('@', "-"), b.replace('@', "-"));
    let (a, b) = (a.as_str(), b.as_str());
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let ((x, dated), (y, also)) = (undated(a), undated(b));
    let pinned = |name: &str| !name.to_ascii_lowercase().ends_with("latest");
    x.eq_ignore_ascii_case(y) && !(dated && also && pinned(a) && pinned(b))
}

/// 发出的模型（小写）→ 上游可能回的名字。
#[derive(Default)]
pub struct Aliases(HashMap<String, Vec<String>>);

impl Aliases {
    pub fn parse(map: &Json) -> Result<Aliases, String> {
        let mut all = HashMap::new();
        for (sent, names) in map.as_object().into_iter().flatten() {
            let names = names.as_str().ok_or_else(|| format!("别名 {sent} 的值要是文字"))?;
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
