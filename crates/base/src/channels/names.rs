//! 把中转起的模型名归到官方名。官方名来自插件的 `models()`（`cost` 的价表），这里不另存名字。
//! 建配置快照时归好类，请求路径上只查表。规则见 docs/plans/13-models.md。
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use elaina_plugin::{About, about};
use regex_lite::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::NameConfig;
use crate::said::Said;

/// 插件报上来的一个官方型号。`same` 是它的别的官方写法。
#[derive(Clone, PartialEq, Debug, Deserialize)]
pub struct Model {
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub same: Vec<String>,
    /// 标准档每百万 token 的输入价加输出价，只用来挑最便宜的模型做测试。
    #[serde(default)]
    pub price: Option<f64>,
    /// `[context, output, can, efforts, thinks, effort, wire, deprecated, released]`，含义见 `elaina_plugin::About`。
    #[serde(default)]
    pub about: Option<Card>,
}

pub type Card = (u32, u32, u16, u8, u8, u8, u8, bool, Option<String>);

pub struct Rule {
    pub official: Arc<str>,
    pub vendor: String,
    price: Option<f64>,
    about: Option<Card>,
    pub pattern: String,
    pub builtin: bool,
    /// 用户写了自己的正则。只开关过的不算。
    pub changed: bool,
    pub enabled: bool,
    /// 用户明确写的开或关，没写是 `None`。
    pub set: Option<bool>,
    /// 用户写了正则才有，这时不再用默认规则。
    regex: Option<Regex>,
    /// 价表里有它的带日期版本，而且不是同一个模型，所以不认别的日期。
    strict: bool,
    /// 有渠道提供它，不管用的是哪种写法。
    offered: bool,
}

#[derive(Default)]
pub struct Names {
    pub rules: Vec<Rule>,
    /// 压紧的官方名到规则。
    keys: HashMap<String, usize>,
    /// 用户写了正则的规则。
    custom: Vec<usize>,
    /// 用户只开关、没有归类的名字。
    toggles: BTreeMap<String, bool>,
    /// 用户关掉了强度拆分的名字。
    unsplit: BTreeSet<String>,
    /// 渠道列出的名字，建快照时归好。
    known: HashMap<String, Option<usize>>,
    any_off: bool,
    /// 没写开关的名字算停用。
    restrict: bool,
}

/// 中转写在模型名末尾的强度，AxonHub 和 new-api 认的那几个。
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

impl Rule {
    /// `/api/state` 里的 `about`，价表没有就是 null。
    pub fn card(&self) -> Value {
        let Some((context, output, can, efforts, thinks, effort, _, deprecated, released)) = &self.about else {
            return Value::Null;
        };
        let list = |all: &[&'static str], bits: u16| named(all, bits).collect::<Vec<_>>();
        json!({
            "context": (*context > 0).then_some(context),
            "output": (*output > 0).then_some(output),
            "can": list(&about::CAN, *can),
            "efforts": list(&about::EFFORTS, u16::from(*efforts)),
            "thinks": at(&about::THINKS, *thinks),
            "effort": at(&about::EFFORTS, *effort),
            "deprecated": deprecated,
            "released": released,
        })
    }

    /// 发布日期，价表没写就没有。
    pub fn released(&self) -> Option<&str> {
        self.about.as_ref()?.8.as_deref()
    }
}

/// 位集里置位的名字，顺序同 `all`（见 `elaina_plugin::about`）。
pub fn named(all: &[&'static str], bits: u16) -> impl DoubleEndedIterator<Item = &'static str> {
    all.iter().enumerate().filter(move |(at, _)| bits & 1 << at != 0).map(|(_, name)| *name)
}

/// `n` 是 `all` 的下标加一，0 是没写。
pub fn at(all: &[&'static str], n: u8) -> Option<&'static str> {
    usize::from(n).checked_sub(1).and_then(|at| all.get(at).copied())
}

/// 整个匹配，不用自己写 `^` 和 `$`，不分大小写。
pub(crate) fn compile(pattern: &str) -> Result<Regex, Said> {
    Regex::new(&format!("^(?i:{pattern})$")).map_err(|e| Said::new("error.start.regex").with("detail", e.to_string()))
}

/// 去掉末尾的一个日期：`-2025-08-07`、`-20250807`、`-250807`、`-0807`。
fn undated(name: &str) -> Option<&str> {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let long = name.len().checked_sub(11).and_then(|at| name.split_at_checked(at)).filter(|(_, tail)| {
        let parts: Vec<&str> = tail.split('-').collect();
        matches!(parts.as_slice(), ["", y, m, d] if y.len() == 4 && m.len() == 2 && [*y, *m, *d].into_iter().all(digits))
    });
    let short = || name.rsplit_once('-').filter(|(_, tail)| matches!(tail.len(), 4 | 6 | 8) && digits(tail));
    long.or_else(short).map(|(rest, _)| rest).filter(|rest| !rest.is_empty())
}

/// 去掉中转加在末尾的说法：`-free`，和 Claude 的 `-thinking`（同一个型号、同一个价，只是中转替你开了思考）。
/// 别家的 `-thinking` 是单独的型号，不能去。
fn unmark(mut name: &str) -> &str {
    let claude = name.starts_with("claude");
    while let Some(rest) = name.strip_suffix("-free").or_else(|| name.strip_suffix("-thinking").filter(|_| claude)) {
        name = rest;
    }
    name
}

/// 干净的名字：小写，去掉厂商路径、方括号标签和中转加的后缀，分隔符都写成一个横线。末尾有日期时，第二个是去掉日期的。
fn clean(model: &str) -> (String, Option<String>) {
    fn untag(mut text: &str) -> &str {
        loop {
            text = text.trim_start();
            let close = match text.chars().next() {
                Some('[') => ']',
                Some('【') => '】',
                _ => return text,
            };
            let Some((_, rest)) = text.split_once(close) else { return text };
            text = rest;
        }
    }
    let text = untag(model);
    let text = untag(text.rsplit('/').next().unwrap_or(text)).trim().to_lowercase();
    let all: Vec<char> = text.chars().collect();
    let digit = |at: Option<usize>| at.and_then(|at| all.get(at)).is_some_and(char::is_ascii_digit);
    let mut out = String::with_capacity(text.len());
    for (at, &c) in all.iter().enumerate() {
        // 有人把 5.6 写成 5p6。
        let point = c == 'p' && digit(at.checked_sub(1)) && digit(Some(at + 1));
        if !point && !matches!(c, '-' | '.' | '_' | ':' | '@') && !c.is_whitespace() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let full = unmark(out.trim_end_matches('-'));
    (full.to_owned(), undated(full).map(|base| unmark(base).to_owned()))
}

/// 逐个看横线：两边都是数字的留着（`5-6` 不是 `56`），别的换成 `other`。
fn hyphens(clean: &str, other: &str) -> String {
    let bytes = clean.as_bytes();
    let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
    let mut out = String::with_capacity(clean.len() + 8);
    let mut buffer = [0; 4];
    for (at, c) in clean.char_indices() {
        match c {
            '-' if at > 0 && digit(at - 1) && digit(at + 1) => out.push('-'),
            '-' => out.push_str(other),
            c if other.is_empty() => out.push(c),
            c => out.push_str(&regex_lite::escape(c.encode_utf8(&mut buffer))),
        }
    }
    out
}

/// 查表的键，有没有横线都一样。
fn key(clean: &str) -> String {
    hyphens(clean, "")
}

/// 中转的免费版或默认开思考的版本。同一个渠道里有别的写法时不先用它。
pub(crate) fn is_marked(model: &str) -> bool {
    let name = model.to_lowercase();
    name.ends_with("free") || name.contains("claude") && name.ends_with("thinking")
}

impl Names {
    /// `models` 是空的（插件关着）时不归类，只留下用户的开关。时间 O(型号数 + 用户规则数)。
    pub fn new(models: &[Model], user: &BTreeMap<String, NameConfig>, restrict: bool) -> Result<Names, Said> {
        let mut names = Names { restrict, ..Names::default() };
        for model in models {
            let own = user.get(&model.name);
            let pattern = own.and_then(|own| own.pattern.as_deref());
            names.add(&model.name, &model.vendor, pattern, own)?;
            let at = names.rules.len() - 1;
            names.rules[at].builtin = true;
            names.rules[at].price = model.price;
            names.rules[at].about.clone_from(&model.about);
            // 用户改了规则也登记：内置表认得的叫法只有被用户规则明确分走才离开（见 direct）。
            for name in std::iter::once(&model.name).chain(&model.same) {
                names.keys.entry(key(&clean(name).0)).or_insert(at);
            }
        }
        for name in models.iter().flat_map(|m| std::iter::once(&m.name).chain(&m.same)) {
            let (full, base) = clean(name);
            let of = |clean: &str| names.keys.get(&key(clean)).copied();
            if let Some(at) = base.and_then(|base| of(&base)).filter(|at| of(&full) != Some(*at)) {
                names.rules[at].strict = true;
            }
        }
        names.unsplit = user.iter().filter(|(_, own)| !own.split).map(|(name, _)| name.clone()).collect();
        for (name, own) in user.iter().filter(|(name, _)| !models.iter().any(|m| m.name == **name)) {
            match own.pattern.as_deref().filter(|_| !models.is_empty()) {
                Some(pattern) => names.add(name, "", Some(pattern), Some(own))?,
                None => {
                    if let Some(on) = own.enabled {
                        names.toggles.insert(name.clone(), on);
                    }
                }
            }
        }
        names.any_off = restrict || names.rules.iter().any(|r| !r.enabled) || names.toggles.values().any(|on| !on);
        Ok(names)
    }

    fn add(&mut self, name: &str, vendor: &str, pattern: Option<&str>, own: Option<&NameConfig>) -> Result<(), Said> {
        if pattern.is_some() {
            self.custom.push(self.rules.len());
        }
        self.rules.push(Rule {
            official: name.into(),
            vendor: vendor.to_owned(),
            price: None,
            about: None,
            pattern: pattern.map_or_else(|| hyphens(&clean(name).0, "-?"), str::to_owned),
            builtin: false,
            changed: pattern.is_some(),
            enabled: own.and_then(|own| own.enabled).unwrap_or(!self.restrict),
            set: own.and_then(|own| own.enabled),
            regex: pattern.map(compile).transpose().map_err(|why| Said::new("error.start.model_regex").with("name", name).with("why", why))?,
            strict: false,
            offered: false,
        });
        Ok(())
    }

    /// 整个名字认得就用它；认不得时看末尾是不是强度。时间 O(名字长度 × (1 + 用户规则数))。
    fn search(&self, model: &str) -> Option<usize> {
        self.direct(model).or_else(|| self.split(model).map(|(at, _)| at))
    }

    /// 名字末尾带强度、去掉后是已知模型时，返回那条规则和强度。`qwen4-max` 里的 `qwen4` 不认识，不拆。
    fn split(&self, model: &str) -> Option<(usize, &'static str)> {
        if self.unsplit.contains(model) {
            return None;
        }
        let full = clean(model).0;
        EFFORTS.into_iter().find_map(|effort| {
            let base = full.strip_suffix(effort)?.strip_suffix('-')?;
            Some((self.direct(base)?, effort))
        })
    }

    /// 这个名字是拆出来的时，拆出的强度。
    pub fn effort(&self, model: &str) -> Option<&'static str> {
        if self.direct(model).is_some() {
            return None;
        }
        self.split(model).map(|(_, effort)| effort)
    }

    /// 用户关掉了这个名字的强度拆分。
    pub fn is_unsplit(&self, model: &str) -> bool {
        self.unsplit.contains(model)
    }

    /// 优先级只写在这里：用户正则 > 内置表。内置的默认正则只给人看，不参与匹配。
    /// 用户规则匹配到两条就不归类；然后查表：先看完整的名字，再看去掉日期的。
    fn direct(&self, model: &str) -> Option<usize> {
        if self.rules.is_empty() {
            return None;
        }
        if let Some(at) = self.custom.iter().find(|at| self.rules[**at].official.eq_ignore_ascii_case(model)) {
            return Some(*at);
        }
        let (full, base) = clean(model);
        // 原名、干净的名字、去掉日期的，中一个就算。
        let fits = |at: &&usize| {
            let rule = &self.rules[**at];
            let fits = |name: &str| rule.regex.as_ref().is_some_and(|regex| regex.is_match(name));
            fits(model) || fits(&full) || !rule.strict && base.as_deref().is_some_and(fits)
        };
        let mut hits = self.custom.iter().filter(fits);
        match (hits.next(), hits.next()) {
            (Some(at), None) => return Some(*at),
            (Some(_), Some(_)) => return None,
            _ => {}
        }
        let of = |clean: &str| self.keys.get(&key(clean)).copied();
        of(&full).or_else(|| base.and_then(|base| of(&base)).filter(|at| !self.rules[*at].strict))
    }

    /// 记住渠道列出的一个名字。
    pub fn learn(&mut self, model: &str) {
        if !self.known.contains_key(model) {
            let found = self.search(model);
            if let Some(at) = found {
                self.rules[at].offered = true;
            }
            self.known.insert(model.to_owned(), found);
        }
    }

    pub fn find(&self, model: &str) -> Option<usize> {
        self.known.get(model).copied().unwrap_or_else(|| self.search(model))
    }

    /// 有渠道提供，或用户写过开关的名字。从没见过的不算，O(1)（渠道列出过的名字）。
    pub fn knows(&self, model: &str) -> bool {
        let official = |at: usize| {
            let rule = &self.rules[at];
            *rule.official == *model && (rule.offered || rule.set.is_some())
        };
        self.known.contains_key(model) || self.toggles.contains_key(model) || self.find(model).is_some_and(official)
    }

    pub fn official(&self, model: &str) -> Option<&Arc<str>> {
        self.find(model).map(|at| &self.rules[at].official)
    }

    /// 价表里这个模型是哪家的，不认识就是空串。
    pub fn vendor(&self, model: &str) -> &str {
        self.find(model).map_or("", |at| &self.rules[at].vendor)
    }

    /// 价表对这个模型能力的说法，给转换插件。不认识就全是 0。O(1)（渠道列出过的名字）。
    pub fn about(&self, model: &str) -> About {
        let card = self.find(model).and_then(|at| self.rules[at].about.as_ref());
        card.map_or_else(About::default, |&(context, output, can, efforts, thinks, effort, wire, ..)| About {
            context,
            output,
            can,
            efforts,
            thinks,
            effort,
            wire,
        })
    }

    /// 价表里这个模型的价钱（输入加输出），挑测试模型用。不认识的和标了弃用的没有。
    pub fn price(&self, model: &str) -> Option<f64> {
        let rule = &self.rules[self.find(model)?];
        rule.price.filter(|_| !rule.about.as_ref().is_some_and(|card| card.7))
    }

    /// 这个名字或它归到的官方名是停用的：明确关掉，或开了限制模型而没有明确打开。
    pub fn is_off(&self, model: &str) -> bool {
        self.any_off
            && match self.find(model) {
                Some(at) => !self.rules[at].enabled || self.toggles.get(model) == Some(&false),
                None => !self.toggles.get(model).copied().unwrap_or(!self.restrict),
            }
    }

    /// 这个名字或它归到的官方名被明确关掉了。
    pub fn denied(&self, model: &str) -> bool {
        self.toggles.get(model) == Some(&false)
            || self.find(model).is_some_and(|at| self.rules[at].set == Some(false))
    }

    /// `official` 的规则存成 `pattern` 后，渠道列出的名字里哪些归到它。和真正归类是同一套函数。
    /// 规则改过时重建一份，时间 O(型号数 + 名字数 × 名字长度 × (1 + 用户规则数))。
    pub fn preview(&self, models: &[Model], user: &BTreeMap<String, NameConfig>, official: &str, pattern: &str) -> Result<Vec<&str>, Said> {
        let same = self.rules.iter().any(|r| *r.official == *official && r.pattern == pattern);
        let changed = if same {
            None
        } else {
            let mut user = user.clone();
            let own = user.entry(official.to_owned()).or_insert(NameConfig { pattern: None, enabled: None, split: true });
            own.pattern = Some(pattern.to_owned());
            Some(Names::new(models, &user, self.restrict)?)
        };
        let next = changed.as_ref().unwrap_or(self);
        let fits = |model: &&str| next.official(model).is_some_and(|found| **found == *official);
        let mut all: Vec<&str> = self.known.keys().map(String::as_str).filter(fits).collect();
        all.sort_unstable();
        Ok(all)
    }
}
