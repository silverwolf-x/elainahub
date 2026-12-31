//! 在 TOML 原文上改字段。没碰到的字节，包括注释、空行和换行符，原样保留。
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::Value as Json;
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value};

use super::read::{Problem, decimal, is_reference, read, to_json};
use super::{Cache, Config};
use crate::said::Said;
use crate::secrets::Secrets;
use crate::types::Secret;

/// 改不成的原因。
#[derive(Clone, Debug)]
pub(crate) enum EditError {
    /// 别处先改了。
    Conflict,
    /// 磁盘上的文件有错，还没修好。
    Broken(Said),
    Invalid(Said),
    /// 要改的东西不存在。
    Missing(Said),
    Disk(Said),
}

impl EditError {
    pub(crate) fn invalid(say: impl Into<Said>) -> EditError {
        EditError::Invalid(say.into())
    }
}

impl From<EditError> for Said {
    fn from(e: EditError) -> Said {
        match e {
            EditError::Conflict => Said::new("error.config_conflict"),
            EditError::Broken(why) => Said::new("error.config_broken").with("detail", why),
            EditError::Invalid(say) | EditError::Missing(say) | EditError::Disk(say) => say,
        }
    }
}

impl From<Problem> for EditError {
    fn from(problem: Problem) -> EditError {
        EditError::Invalid(problem.say)
    }
}

/// 检查过、可以落盘的一份新配置。
pub(crate) struct Prepared {
    pub(crate) text: String,
    pub(crate) cache: Cache,
    pub(crate) config: Config,
    /// 落盘前要先存好的密钥。
    pub(crate) secrets: Vec<(String, Secret)>,
    /// 原文里不认识、没有生效的键。
    pub(super) ignored: Vec<Problem>,
}

/// 把原文里的明文密钥换成引用，再解析检查。
pub(super) fn prepare(
    text: &str,
    mut cache: Cache,
    mut staged: Vec<(String, Secret)>,
    secrets: &Secrets,
) -> Result<Prepared, Problem> {
    let text = scrub(text, &mut staged, secrets);
    let (config, ignored) = {
        let lookup = |reference: &str| {
            let fresh = reference
                .strip_prefix("secret:")
                .and_then(|name| staged.iter().rev().find(|(n, _)| n == name).map(|(_, s)| s.clone()));
            fresh.or_else(|| secrets.resolve(reference))
        };
        read(&text, &cache, &lookup)?
    };
    cache.retain(|id, _| config.channel(*id).is_some());
    Ok(Prepared { text, cache, config, secrets: staged, ignored })
}

/// 改了一半的配置。
pub(crate) struct Draft {
    /// 改之前的样子。
    pub(crate) now: Arc<Config>,
    pub(crate) cache: Cache,
    text: String,
    doc: DocumentMut,
    secrets: Vec<(String, Secret)>,
    /// 这次改动里已经发出去的编号。
    issued: Vec<u32>,
    /// 内容是从备份放回来的，里面不认识的键是用户自己以前写的，不拦。
    restored: bool,
}

impl Draft {
    pub(super) fn new(text: &str, cache: &Cache, now: Arc<Config>) -> Result<Draft, EditError> {
        let doc = parse(text)?;
        Ok(Draft { restored: false, issued: Vec::new(), now, cache: cache.clone(), text: text.to_owned(), doc, secrets: Vec::new() })
    }

    /// 渠道、账号和站点共用的随机编号，写成三十六进制正好 6 位。编号里看不出先后。
    /// 范围有二十一亿多个，不记删掉过哪些。时间 O(现有条目数)。
    pub(crate) fn new_id(&mut self) -> u32 {
        const LOW: u32 = 36u32.pow(5);
        const SPAN: u64 = (36u32.pow(6) - LOW) as u64;
        loop {
            let mut buf = [0u8; 8];
            graviola::random::fill(&mut buf).expect("系统取不到随机数");
            let id = LOW + (u64::from_le_bytes(buf) % SPAN) as u32;
            let used = self.issued.contains(&id)
                || self.now.channel(id).is_some()
                || self.now.account(id).is_some()
                || self.now.sites.iter().any(|site| site.id == id);
            if !used {
                self.issued.push(id);
                return id;
            }
        }
    }

    /// 新渠道的名字：和现有的重名就在后面加 2、3……。用户自己改名不走这里。时间 O(渠道数²)。
    pub(crate) fn free_name(&self, name: &str) -> String {
        let added = self.doc.get("upstream").and_then(Item::as_array_of_tables);
        let added = added.into_iter().flat_map(ArrayOfTables::iter).filter_map(|t| t.get("name").and_then(Item::as_str));
        let taken: BTreeSet<&str> = self.now.channels.iter().map(|c| c.name.as_str()).chain(added).collect();
        free(name, |name| taken.contains(name))
    }

    /// 和这次改动一起保存一个密钥。配置里用 `secret:名字` 引用它。
    pub(crate) fn keep(&mut self, name: String, secret: Secret) {
        self.secrets.push((name, secret));
    }

    /// 改一个字段。`null` 是删掉它，恢复默认值。
    /// `upstream`、`client`、`account`、`model` 后面跟编号或名字；对整个条目写一个对象时，没有就新建。
    pub(crate) fn set(&mut self, path: &[&str], value: &Json) -> Result<(), EditError> {
        set(self.doc.as_table_mut(), Level::Root, path, value)
    }

    /// `upstream.1.name`；`upstream` 本身写编号列表是给渠道排先后，`upstream.1` 写 `null` 是删掉这个渠道，`site.1` 写 `null` 是连同它的渠道一起删掉；名字里有点号时写成 `/model/gpt-4.1/targets`，其中 `~1` 是斜杠，`~0` 是波浪号。
    pub(crate) fn set_path(&mut self, path: &str, value: &Json) -> Result<(), EditError> {
        let parts = split(path);
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        if matches!(parts.as_slice(), ["schema", ..]) {
            return Err(EditError::Invalid(Said::new("config.path_fixed").with("path", path)));
        }
        match (parts.as_slice(), value) {
            (["upstream"], Json::Array(ids)) => {
                let ids: Vec<u32> = ids.iter().filter_map(|id| id.as_u64()?.try_into().ok()).collect();
                self.order(&ids)
            }
            (["upstream", id], Json::Null) => {
                self.unused(id)?;
                self.set(&parts, value)
            }
            (["site", id], Json::Null) => {
                let site = id.parse().ok().and_then(|id: u32| self.now.sites.iter().find(|site| site.id == id));
                let mine: BTreeSet<u32> = site.into_iter().flat_map(|site| site.groups.values().copied()).collect();
                mine.iter().try_for_each(|id| self.unused(&id.to_string()))?;
                let all = entries(self.doc.as_table_mut(), "upstream")?;
                all.retain(|table| number(table).is_none_or(|id| !mine.contains(&id)));
                self.set(&parts, value)
            }
            _ => self.set(&parts, value),
        }
    }

    /// 把一个账号连同编号挪到另一个渠道，统计和名字跟着编号走。时间 O(渠道数 + 账号数)。
    pub(crate) fn move_account(&mut self, from: u32, to: u32, account: u32) -> Result<(), EditError> {
        let missing = || EditError::Missing(Said::new("error.account_missing"));
        let all = entries(self.doc.as_table_mut(), "upstream")?;
        let at = |all: &ArrayOfTables, id| all.iter().position(|table| number(table) == Some(id));
        let (from, to) = (at(all, from).ok_or_else(missing)?, at(all, to).ok_or_else(missing)?);
        let list = entries(all.get_mut(from).ok_or_else(missing)?, "account")?;
        let found = at(list, account).ok_or_else(missing)?;
        let mut moved = list.get(found).cloned().ok_or_else(missing)?;
        list.remove(found);
        unplace(&mut moved);
        entries(all.get_mut(to).ok_or_else(missing)?, "account")?.push(moved);
        Ok(())
    }

    /// 照 `from` 的设置建一个没有账号的渠道，紧跟在它后面。时间 O(渠道数)。
    pub(crate) fn split_channel(&mut self, from: u32, name: &str) -> Result<u32, EditError> {
        let (id, name) = (self.new_id(), self.free_name(name));
        let all = entries(self.doc.as_table_mut(), "upstream")?;
        let mut tables: Vec<Table> = std::mem::take(all).into_iter().collect();
        let at = tables.iter().position(|table| number(table) == Some(from));
        let at = at.ok_or_else(|| EditError::Missing(Said::new("error.channel_missing")))?;
        let mut copy = tables[at].clone();
        copy.remove("account");
        put(&mut copy, "id", &id.into())?;
        put(&mut copy, "name", &name.into())?;
        tables.insert(at + 1, copy);
        tables.iter_mut().for_each(unplace);
        *all = tables.into_iter().collect();
        Ok(id)
    }

    /// 改之前还有模型指着的渠道不能删，说出是哪些。时间 O(模型数 × 目标数)。
    fn unused(&self, id: &str) -> Result<(), EditError> {
        let Some(channel) = id.parse().ok().and_then(|id| self.now.channel(id)) else { return Ok(()) };
        let users = self.now.models.iter().filter(|m| m.targets.iter().any(|t| t.upstream == channel.id));
        let users: Vec<&str> = users.map(|m| m.name.as_str()).collect();
        if users.is_empty() {
            return Ok(());
        }
        let say = Said::new("error.channel_in_use").with("channel", channel.name.as_str()).with("models", users);
        Err(EditError::Invalid(say))
    }

    /// 新分组（`fresh`，刚加在最末尾）挪到这个站点别的分组后面；站点按倍率排时，再把它的分组在自己占着的位置里从低到高放，
    /// 一样的保持原来的先后，没有倍率的最后。别的渠道一个都不动。时间 O(渠道数 × 新分组数 + 渠道数 log 渠道数)。
    pub(crate) fn arrange(&mut self, site: u32, fresh: &[u32]) -> Result<(), EditError> {
        let sites = entries(self.doc.as_table_mut(), "site")?;
        let Some(row) = sites.iter().find(|row| number(row) == Some(site)) else { return Ok(()) };
        let ratios = row.get("ratios").and_then(Item::as_table_like);
        let ratio = |name: &str| ratios.and_then(|all| decimal(all.get(name)?)).unwrap_or(f64::INFINITY);
        let groups = row.get("groups").and_then(Item::as_table_like).into_iter().flat_map(|all| all.iter());
        let mine: BTreeMap<u32, f64> = groups.filter_map(|(name, id)| Some((id_of(id)?, ratio(name)))).collect();
        let manual = row.get("order").and_then(Item::as_str) == Some("manual");

        let now: Vec<u32> = entries(self.doc.as_table_mut(), "upstream")?.iter().filter_map(number).collect();
        let mut next = now.clone();
        if !fresh.is_empty()
            && let Some(last) = now.iter().rposition(|id| mine.contains_key(id) && !fresh.contains(id))
        {
            next.retain(|id| !fresh.contains(id));
            drop(next.splice(last + 1..last + 1, fresh.iter().copied()));
        }
        if !manual {
            let mut ranked: Vec<u32> = next.iter().copied().filter(|id| mine.contains_key(id)).collect();
            ranked.sort_by(|a, b| mine[a].total_cmp(&mine[b]));
            let places = next.iter_mut().filter(|id| mine.contains_key(&**id));
            places.zip(ranked).for_each(|(place, id)| *place = id);
        }
        if next == now { Ok(()) } else { self.order(&next) }
    }

    /// 按这些编号重新排渠道，没写到的留在后面。渠道的先后就是选路的先后。时间 O(渠道数 log 渠道数)。
    fn order(&mut self, ids: &[u32]) -> Result<(), EditError> {
        let at: BTreeMap<u32, usize> = ids.iter().copied().zip(0..).collect();
        let all = entries(self.doc.as_table_mut(), "upstream")?;
        let mut tables: Vec<Table> = std::mem::take(all).into_iter().collect();
        tables.sort_by_key(|table| number(table).and_then(|id| at.get(&id).copied()).unwrap_or(ids.len()));
        tables.iter_mut().for_each(unplace);
        *all = tables.into_iter().collect();
        Ok(())
    }

    /// 把删掉的渠道（有 `owner` 时是那个渠道的账号）按一份备份原样放回原来的位置，已经在的不动。
    /// 它们在站点里的分组、倍率和密钥一起接回去；站点也删了的，连站点放回。`site` 是要放回的站点，没有分组的也能放回。
    /// 备份里不全时什么都不改，回 `false`；删掉以后又重新导入过的报错。`dropped` 是删渠道时丢掉的探测结果。时间 O(备份字节数)。
    pub(crate) fn put_back(
        &mut self,
        (owner, ids): (Option<u32>, &BTreeSet<u32>),
        site: Option<u32>,
        backup: &str,
        dropped: &Cache,
    ) -> Result<bool, EditError> {
        let mut old = parse(backup)?;
        let sites: Vec<Table> = entries(old.as_table_mut(), "site")?.iter().cloned().collect();
        if let Some(site) = site
            && !sites.iter().any(|row| number(row) == Some(site))
            && !self.now.sites.iter().any(|row| row.id == site)
        {
            return Ok(false);
        }
        let Some(old) = siblings(&mut old, owner)? else { return Ok(false) };
        let Some(all) = siblings(&mut self.doc, owner)? else { return Ok(false) };
        let here: BTreeSet<u32> = all.iter().filter_map(number).collect();
        let there: BTreeSet<u32> = old.iter().filter_map(number).collect();
        if !ids.iter().all(|id| here.contains(id) || there.contains(id)) {
            return Ok(false);
        }
        if owner.is_none() {
            // 删掉以后又导了一遍的不能再放回，否则会多出不属于任何站点却照样选路的分组，或两个一样的站点。
            for row in &sites {
                let id = number(row);
                let groups = row.get("groups").and_then(Item::as_table_like).into_iter().flat_map(|all| all.iter());
                let mine: Vec<(&str, u32)> =
                    groups.filter_map(|(name, at)| Some((name, id_of(at).filter(|at| ids.contains(at))?))).collect();
                if mine.is_empty() && !(id.is_some() && id == site) {
                    continue;
                }
                let base = row.get("base_url").and_then(Item::as_str).unwrap_or_default();
                let user = row.get("user").and_then(Item::as_str).unwrap_or_default();
                let pasted = row.get("secret").and_then(Item::as_str).unwrap_or_default().is_empty();
                let reimported = self.now.sites.iter().any(|now| {
                    (now.base_url == base && now.user == user && now.secret.is_empty() == pasted)
                        && (Some(now.id) != id || id == site)
                });
                // 分组名在站点里换了编号，或者原来的编号已经给了别的渠道。
                let taken = self.now.sites.iter().find(|now| Some(now.id) == id).is_some_and(|now| {
                    mine.iter().any(|(name, at)| now.groups.get(*name).map_or(here.contains(at), |new| new != at))
                });
                if reimported || taken {
                    return Err(EditError::Invalid(Said::new("error.undo_reimported")));
                }
            }
        }
        self.restored = true;
        // 放在备份里它后面第一个还在的前面，没有就放最后。
        let (mut before, mut waiting) = (BTreeMap::new(), Vec::new());
        for table in old.iter() {
            let Some(id) = number(table) else { continue };
            if here.contains(&id) {
                before.insert(id, std::mem::take(&mut waiting));
            } else if ids.contains(&id) {
                waiting.push(table.clone());
            }
        }
        let mut tables: Vec<Table> = Vec::new();
        for table in std::mem::take(all) {
            tables.extend(number(&table).and_then(|id| before.remove(&id)).unwrap_or_default());
            tables.push(table);
        }
        tables.append(&mut waiting);
        tables.iter_mut().for_each(unplace);
        *all = tables.into_iter().collect();
        if owner.is_none() {
            let found = ids.iter().filter(|id| !here.contains(id)).filter_map(|id| Some((*id, dropped.get(id)?.clone())));
            self.cache.extend(found);
        }
        let all = entries(self.doc.as_table_mut(), "site")?;
        // 拿回了分组的站点。
        let mut regrouped = Vec::new();
        for mut old in sites {
            let id = number(&old);
            let groups = old.get("groups").and_then(Item::as_table_like);
            let owns = groups.is_some_and(|all| all.iter().any(|(_, id)| id_of(id).is_some_and(|id| ids.contains(&id))));
            if owner.is_none() && owns {
                regrouped.extend(id);
            }
            if let Some(now) = all.iter_mut().find(|now| number(now) == id) {
                relink(now, &old);
            } else if owner.is_none() && (owns || (id.is_some() && id == site)) {
                unplace(&mut old);
                all.push(old);
            }
        }
        // 删着的时候倍率可能变了，按倍率排的站点照现在的重排；手动排的不动。
        regrouped.into_iter().try_for_each(|site| self.arrange(site, &[]))?;
        Ok(true)
    }

    /// 站点只记还在的：渠道删了就去掉它的分组和倍率，账号删了就去掉它的密钥。粘贴来的站点没有登录，分组去光了也去掉。
    /// 时间 O((渠道数 + 账号数) log 账号数)。
    fn tidy_sites(&mut self) -> Result<(), EditError> {
        if !self.doc.contains_key("site") {
            return Ok(());
        }
        let (mut channels, mut accounts, mut off) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        let closed = |table: &dyn TableLike| table.get("enabled").and_then(Item::as_bool) == Some(false);
        for upstream in rows(self.doc.as_table_mut(), "upstream") {
            let id = upstream.get("id").and_then(id_of);
            channels.extend(id);
            off.extend(id.filter(|_| closed(upstream)));
            for account in rows(upstream, "account") {
                let id = account.get("id").and_then(id_of);
                accounts.extend(id);
                off.extend(id.filter(|_| closed(account)));
            }
        }
        let mut spent = BTreeSet::new();
        for site in rows(self.doc.as_table_mut(), "site") {
            keep_only(site, "groups", |_, id| id_of(id).is_some_and(|id| channels.contains(&id)));
            // 账号删掉了的密钥记成不要的，同步不再加回来。
            let dropped = site.get("keys").and_then(Item::as_table_like).into_iter().flat_map(|all| all.iter());
            let dropped: Vec<i64> = dropped
                .filter(|(_, id)| !id_of(id).is_some_and(|id| accounts.contains(&id)))
                .filter_map(|(token, _)| token.parse().ok())
                .collect();
            if !dropped.is_empty() && !site.contains_key("skipped") {
                site.insert("skipped", Item::Value(Value::Array(Array::new())));
            }
            if let Some(skipped) = site.get_mut("skipped").and_then(Item::as_array_mut) {
                for token in dropped {
                    if !skipped.iter().any(|one| one.as_integer() == Some(token)) {
                        skipped.push(token);
                    }
                }
            }
            keep_only(site, "keys", |_, id| id_of(id).is_some_and(|id| accounts.contains(&id)));
            // 同步停用的记录只留现在还关着的：用户自己打开过就不算了。
            if let Some(stopped) = site.get_mut("stopped").and_then(Item::as_array_mut) {
                stopped.retain(|one| one.as_integer().and_then(|id| u32::try_from(id).ok()).is_some_and(|id| off.contains(&id)));
            }
            let groups = site.get("groups").and_then(Item::as_table_like).into_iter().flat_map(|all| all.iter());
            let groups: BTreeSet<String> = groups.map(|(name, _)| name.to_owned()).collect();
            keep_only(site, "ratios", |name, _| groups.contains(name));
            if groups.is_empty() && site.get("secret").and_then(Item::as_str).is_none_or(str::is_empty) {
                spent.extend(site.get("id").and_then(id_of));
            }
        }
        if !spent.is_empty() {
            let all = entries(self.doc.as_table_mut(), "site")?;
            all.retain(|site| number(site).is_none_or(|id| !spent.contains(&id)));
        }
        Ok(())
    }

    /// 渠道地址改了，原来在旧地址（同协议、主机、端口）上的手写接口跟着搬到新地址，路径不变：
    /// 不然请求和密钥还发往旧地址。在别处的手写接口不动。时间 O(渠道数²)，只在改配置时跑。
    pub(crate) fn follow_address(&mut self) -> Result<(), EditError> {
        let Some(all) = self.doc.get_mut("upstream").and_then(Item::as_array_of_tables_mut) else {
            return Ok(());
        };
        for table in all.iter_mut() {
            let id = table.get("id").map(to_json);
            let old = self.now.channels.iter().find(|c| id == Some(c.id.into()));
            let new = table.get("base_url").and_then(Item::as_str).map(str::to_owned);
            let (Some(old), Some(mut new)) = (old.map(|c| c.base_url.as_str()), new) else { continue };
            // 改过的地址整理好再存。写错的留着，后面的配置检查会说明。
            if let Ok((tidied, _)) = crate::channels::discover::normalize(&new)
                && tidied != old
                && tidied != new
            {
                put(table, "base_url", &tidied.as_str().into())?;
                new = tidied;
            }
            let (from, to) = (origin(old), origin(&new));
            if from.is_empty() || to.is_empty() || from.eq_ignore_ascii_case(to) {
                continue;
            }
            let Some(own) = table.get_mut("endpoints").and_then(Item::as_table_like_mut) else { continue };
            let moved: Vec<(String, String)> = own
                .iter()
                .filter_map(|(name, url)| {
                    let url = url.as_str()?;
                    origin(url)
                        .eq_ignore_ascii_case(from)
                        .then(|| (name.to_owned(), format!("{to}{}", &url[from.len()..])))
                })
                .collect();
            for (name, url) in moved {
                put(own, &name, &url.into())?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self, secrets: &Secrets) -> Result<Prepared, EditError> {
        self.tidy_sites()?;
        let text = weave(&self.text, &self.doc.to_string());
        let cache = self.cache.clone();
        let next = prepare(&text, self.cache, self.secrets, secrets)?;
        // 手改时放过的不认识的键，接口新写进来的仍然拒绝：只比改动前后多了哪些。时间 O(文件字节数 + 键数²)。
        if !self.restored && !next.ignored.is_empty() {
            let mut before = prepare(&self.text, cache, Vec::new(), secrets)?.ignored;
            for one in &next.ignored {
                let Some(at) = before.iter().position(|old| old.say == one.say) else {
                    return Err(EditError::Invalid(one.say.clone()));
                };
                before.swap_remove(at);
            }
        }
        Ok(next)
    }
}

fn parse(text: &str) -> Result<DocumentMut, EditError> {
    let doc = text.trim_start_matches('\u{feff}').parse::<DocumentMut>();
    doc.map_err(|e| EditError::Invalid(Said::new("config.toml").with("detail", e.message())))
}

fn id_of(item: &Item) -> Option<u32> {
    item.as_integer()?.try_into().ok()
}

/// 渠道、账号和站点的编号。
fn number(table: &Table) -> Option<u32> {
    id_of(table.get("id")?)
}

/// 没人用的名字：重名就在后面加 2、3……
pub(crate) fn free(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut free = name.to_owned();
    let mut n = 1;
    while taken(&free) {
        n += 1;
        free = format!("{name} {n}");
    }
    free
}

/// 只留下 `stays` 的键。
fn keep_only(table: &mut dyn TableLike, key: &str, stays: impl Fn(&str, &Item) -> bool) {
    let Some(table) = table.get_mut(key).and_then(Item::as_table_like_mut) else { return };
    let gone = table.iter().filter(|(name, item)| !stays(name, item));
    let gone: Vec<String> = gone.map(|(name, _)| name.to_owned()).collect();
    for name in gone {
        table.remove(&name);
    }
}

/// 把站点以前记着、现在没有的都接回去。其中渠道和账号不在的，由 [`Draft::tidy_sites`] 去掉。
fn relink(now: &mut Table, old: &Table) {
    for key in ["groups", "ratios", "keys"] {
        let Some(from) = old.get(key) else { continue };
        if !now.contains_key(key) {
            now.insert(key, from.clone());
            continue;
        }
        let Some(to) = now.get_mut(key).and_then(Item::as_table_like_mut) else { continue };
        for (name, item) in from.as_table_like().into_iter().flat_map(|all| all.iter()) {
            if !to.contains_key(name) {
                to.insert(name, item.clone());
            }
        }
    }
}

/// 全部渠道，或者 `owner` 这个渠道的全部账号；没有这个渠道是 `None`。
fn siblings(doc: &mut DocumentMut, owner: Option<u32>) -> Result<Option<&mut ArrayOfTables>, EditError> {
    let all = entries(doc.as_table_mut(), "upstream")?;
    let Some(owner) = owner else { return Ok(Some(all)) };
    all.iter_mut().find(|table| number(table) == Some(owner)).map(|table| entries(table, "account")).transpose()
}

/// `协议://主机:端口` 这一段；不是网址就是空串。
fn origin(url: &str) -> &str {
    let Some(start) = url.find("://").map(|at| at + 3) else { return "" };
    let end = url[start..].find(['/', '?', '#']).map_or(url.len(), |at| start + at);
    &url[..end]
}

/// 见 [`Draft::set_path`]。
pub(crate) fn split(path: &str) -> Vec<String> {
    match path.strip_prefix('/') {
        Some(rest) => rest.split('/').map(|p| p.replace("~1", "/").replace("~0", "~")).collect(),
        None => path.split('.').map(str::to_owned).collect(),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Root,
    Upstream,
    Feature,
    Other,
}

/// 由条目组成的键，和条目里当编号用的键。
fn entry_key(level: Level, key: &str) -> Option<&'static str> {
    match (level, key) {
        (Level::Root, "upstream" | "client" | "site") | (Level::Upstream, "account") => Some("id"),
        (Level::Root, "model") => Some("name"),
        _ => None,
    }
}

fn set(table: &mut dyn TableLike, level: Level, path: &[&str], value: &Json) -> Result<(), EditError> {
    let Some((key, rest)) = path.split_first().filter(|(key, _)| !key.is_empty()) else {
        return Err(EditError::Invalid(Said::new("config.path_empty")));
    };
    if let Some(id_key) = entry_key(level, key) {
        let Some((id, rest)) = rest.split_first() else {
            return Err(EditError::Invalid(Said::new("config.path_entry").with("key", *key)));
        };
        let below = if *key == "upstream" { Level::Upstream } else { Level::Other };
        return set_entry(entries(table, key)?, (*key, id_key, *id), below, rest, value);
    }
    if rest.is_empty() {
        return match value {
            Json::Object(fields) if level == Level::Feature => {
                fields.iter().try_for_each(|(field, value)| set(table, level, &[*key, field.as_str()], value))
            }
            _ => put(table, key, value),
        };
    }
    let below = if level == Level::Root && matches!(*key, "feature" | "name") { Level::Feature } else { Level::Other };
    if !table.contains_key(key) {
        if value.is_null() {
            return Ok(());
        }
        let mut child = Table::new();
        child.set_implicit(below == Level::Feature);
        let whole = matches!(level, Level::Root | Level::Feature);
        table.insert(key, if whole { child.into() } else { Item::Value(InlineTable::new().into()) });
    }
    let child = table.get_mut(key).and_then(Item::as_table_like_mut);
    let child = child.ok_or_else(|| EditError::Invalid(Said::new("config.need_table").with("key", *key)))?;
    set(child, below, rest, value)?;
    // 一个模型名的改动都删掉以后，不留空表。
    if (level, *key) == (Level::Root, "name")
        && value.is_null()
        && child.get(rest[0]).and_then(Item::as_table_like).is_some_and(TableLike::is_empty)
    {
        child.remove(rest[0]);
    }
    Ok(())
}

fn set_entry(
    all: &mut ArrayOfTables,
    (key, id_key, id): (&str, &str, &str),
    below: Level,
    rest: &[&str],
    value: &Json,
) -> Result<(), EditError> {
    let label = |table: &Table| match table.get(id_key).map(to_json) {
        Some(Json::String(text)) => text,
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let at = all.iter().position(|table| label(table) == id);
    let missing = || EditError::Missing(Said::new("error.entry_missing").with("kind", key).with("id", id));
    if rest.first().is_some_and(|field| *field == "id") {
        return Err(EditError::Invalid(Said::new("config.id_fixed")));
    }
    if !rest.is_empty() {
        let entry = at.and_then(|at| all.get_mut(at)).ok_or_else(missing)?;
        return set(entry, below, rest, value);
    }
    match value {
        Json::Null => {
            all.remove(at.ok_or_else(missing)?);
            Ok(())
        }
        Json::Object(fields) => {
            let at = match at {
                Some(at) => at,
                None => {
                    let numbered = matches!(key, "upstream" | "account" | "site");
                    let name = match id.parse::<i64>() {
                        Ok(number) if numbered => Value::from(number),
                        _ => Value::from(id),
                    };
                    let mut entry = Table::new();
                    entry.insert(id_key, Item::Value(name));
                    all.push(entry);
                    all.len() - 1
                }
            };
            let entry = all.get_mut(at).ok_or_else(missing)?;
            // 名字写在最前面，手改时好认。
            let mut fields: Vec<_> = fields.iter().filter(|(field, _)| *field != id_key).collect();
            fields.sort_by_key(|(field, _)| !matches!(field.as_str(), "name" | "label"));
            for (field, value) in fields {
                set(entry, below, &[field.as_str()], value)?;
            }
            Ok(())
        }
        _ => Err(EditError::Invalid(Said::new("config.need_object").with("key", key).with("id", id))),
    }
}

/// 取出 `[[key]]`，没有就新建。写成一行的列表会改成分开的表。
fn entries<'t>(table: &'t mut dyn TableLike, key: &str) -> Result<&'t mut ArrayOfTables, EditError> {
    if table.get(key).is_none_or(|item| item.as_array().is_some_and(Array::is_empty)) {
        table.insert(key, ArrayOfTables::new().into());
    }
    let wrong = || EditError::Invalid(Said::new("config.need_rows").with("key", key));
    let item = table.get_mut(key).ok_or_else(wrong)?;
    if !item.is_array_of_tables() {
        match std::mem::take(item).into_array_of_tables() {
            Ok(all) => *item = all.into(),
            Err(old) => {
                *item = old;
                return Err(wrong());
            }
        }
    }
    item.as_array_of_tables_mut().ok_or_else(wrong)
}

/// 忘掉这张表和它里面的表在原文的位置，写出时才照现在的先后。
fn unplace(table: &mut Table) {
    table.set_position(None);
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(inner) => unplace(inner),
            Item::ArrayOfTables(all) => all.iter_mut().for_each(unplace),
            _ => {}
        }
    }
}

/// 写一个值。旧值前后的空白和注释留着；值没变就一个字节都不动。
fn put(table: &mut dyn TableLike, key: &str, value: &Json) -> Result<(), EditError> {
    if value.is_null() {
        table.remove(key);
        return Ok(());
    }
    if table.get(key).is_some_and(|old| to_json(old) == *value) {
        return Ok(());
    }
    let mut value = to_toml(value).map_err(|e| EditError::Invalid(Said::new(e).with("key", key)))?;
    match table.get_mut(key).and_then(Item::as_value_mut) {
        Some(old) => {
            *value.decor_mut() = old.decor().clone();
            *old = value;
        }
        None => {
            table.insert(key, Item::Value(value));
        }
    }
    Ok(())
}

/// 出错时给出语言文件里的键。
fn to_toml(value: &Json) -> Result<Value, &'static str> {
    Ok(match value {
        Json::Null => return Err("config.value_null"),
        Json::Bool(v) => (*v).into(),
        Json::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(v), _) => v.into(),
            (None, Some(v)) if !n.is_u64() => v.into(),
            _ => return Err("config.value_big"),
        },
        Json::String(v) => v.into(),
        Json::Array(all) => all.iter().map(to_toml).collect::<Result<Array, _>>()?.into(),
        Json::Object(all) => {
            let mut table = InlineTable::new();
            for (key, value) in all {
                table.insert(key.as_str(), to_toml(value)?);
            }
            table.into()
        }
    })
}

/// 代理网址里带了账号。有的代理只凭用户名放行，所以没有密码也算密钥。
fn has_login(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.rsplit_once('@').is_some_and(|(login, _)| !login.is_empty())
}

/// 把 `table` 里的明文换成引用，明文放进 `staged`。
fn take(
    table: &mut dyn TableLike,
    (key, base): (&str, &str),
    plain: fn(&str) -> bool,
    staged: &mut Vec<(String, Secret)>,
    secrets: &Secrets,
) {
    let Some(text) = table.get(key).and_then(Item::as_str).filter(|t| !t.is_empty() && !is_reference(t) && plain(t))
    else {
        return;
    };
    let text = text.to_owned();
    // 同名的旧密钥可能还被备份引用，不覆盖它。
    let free = |name: &String| {
        !staged.iter().any(|(n, _)| n == name)
            && match secrets.get(name) {
                None => true,
                Some(Secret::ApiKey(old)) => old == text,
                Some(Secret::OAuth(_)) => false,
            }
    };
    let name = std::iter::once(base.to_owned()).chain((2..).map(|n| format!("{base}-{n}"))).find(free);
    let Some(name) = name else { return };
    let mut reference = Value::from(format!("secret:{name}"));
    if let Some(old) = table.get_mut(key).and_then(Item::as_value_mut) {
        *reference.decor_mut() = old.decor().clone();
        *old = reference;
        staged.push((name, Secret::ApiKey(text)));
    }
}

fn rows<'t>(table: &'t mut dyn TableLike, key: &str) -> Vec<&'t mut dyn TableLike> {
    match table.get_mut(key) {
        Some(Item::ArrayOfTables(all)) => all.iter_mut().map(|t| t as &mut dyn TableLike).collect(),
        Some(Item::Value(Value::Array(all))) => {
            all.iter_mut().filter_map(|v| v.as_inline_table_mut()).map(|t| t as &mut dyn TableLike).collect()
        }
        _ => Vec::new(),
    }
}

/// 原文里没有明文密钥时一个字节都不变。写法有错时原样返回，由 `read` 报告。
fn scrub(text: &str, staged: &mut Vec<(String, Secret)>, secrets: &Secrets) -> String {
    let Ok(mut doc) = text.trim_start_matches('\u{feff}').parse::<DocumentMut>() else { return text.to_owned() };
    let before = staged.len();
    let id = |table: &dyn TableLike| match table.get("id").map(to_json) {
        Some(Json::String(text)) => text,
        Some(other) => other.to_string(),
        None => "0".to_owned(),
    };
    if let Some(server) = doc.get_mut("server").and_then(Item::as_table_like_mut) {
        take(server, ("proxy", "proxy.default"), has_login, staged, secrets);
    }
    for client in rows(doc.as_table_mut(), "client") {
        let name = format!("client.{}", id(client));
        take(client, ("key", &name), |_| true, staged, secrets);
    }
    for site in rows(doc.as_table_mut(), "site") {
        let name = format!("site.{}", id(site));
        take(site, ("secret", &name), |_| true, staged, secrets);
    }
    for upstream in rows(doc.as_table_mut(), "upstream") {
        let name = format!("proxy.{}", id(upstream));
        take(upstream, ("proxy", &name), has_login, staged, secrets);
        let name = format!("admin.{}", id(upstream));
        take(upstream, ("admin_key", &name), |_| true, staged, secrets);
        for account in rows(upstream, "account") {
            let id = id(account);
            take(account, ("secret", &format!("account.{id}")), |_| true, staged, secrets);
            take(account, ("proxy", &format!("proxy.account.{id}")), has_login, staged, secrets);
            let Some(headers) = account.get_mut("headers").and_then(Item::as_table_like_mut) else { continue };
            let names: Vec<String> = headers.iter().map(|(name, _)| name.to_owned()).collect();
            for name in names {
                let base = format!("header.{}.{id}", name.to_ascii_lowercase());
                take(headers, (&name, &base), |_| true, staged, secrets);
            }
        }
    }
    if staged.len() == before { text.to_owned() } else { weave(text, &doc.to_string()) }
}

/// `toml_edit` 只写 \n，也不写 BOM。开头和结尾没变的行取原文，改过的行用原文的换行符。
fn weave(old: &str, new: &str) -> String {
    let (bom, old) = match old.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", old),
    };
    let ending = if old.contains("\r\n") { "\r\n" } else { "\n" };
    let old: Vec<&str> = old.split_inclusive('\n').collect();
    let new: Vec<&str> = new.split_inclusive('\n').collect();
    let head = old.iter().zip(&new).take_while(same).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(same).count();
    let mut out = String::from(bom);
    for line in &old[..head] {
        push_line(&mut out, line, ending);
    }
    for line in &new[head..new.len() - tail] {
        push_line(&mut out, bare(line), ending);
        out.push_str(ending);
    }
    for line in &old[old.len() - tail..] {
        push_line(&mut out, line, ending);
    }
    out
}

fn bare(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn same(pair: &(&&str, &&str)) -> bool {
    bare(pair.0) == bare(pair.1)
}

/// 上一行可能是没有换行符的旧末行，先补上。
fn push_line(out: &mut String, line: &str, ending: &str) {
    if !out.is_empty() && !out.ends_with('\n') && out != "\u{feff}" {
        out.push_str(ending);
    }
    out.push_str(line);
}
