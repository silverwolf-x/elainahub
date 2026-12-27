//! 模型到候选的表，以及每次尝试选谁。
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::accounts::{Account, InFlight, Pool};
use crate::config::{Channel, Config};
use crate::plugins::Plugins;
use crate::types::{Availability, Protocol, RequestState};

/// 一次请求最多尝试几次。
pub const MAX_TRIES: usize = 4;

#[derive(Clone)]
struct Target {
    channel: Arc<Channel>,
    account: Arc<Account>,
    protocol: Protocol,
    prefix: Arc<str>,
    /// 上游模型名与客户端请求的不同时才有值。
    rename: Option<Arc<str>>,
}

/// 选中的候选。`guard` 在响应结束时归还在途计数。
pub struct Pick {
    pub account: Arc<Account>,
    pub channel: Arc<Channel>,
    /// 完整前缀，拼上请求路径就是上游地址。
    pub prefix: Arc<str>,
    pub rename: Option<Arc<str>>,
    /// 发往上游的协议。
    pub protocol: Protocol,
    /// 为什么选它，见 `Try::why`。
    pub why: &'static str,
    pub guard: InFlight,
}

#[derive(Default)]
pub struct Route(Vec<Target>);

impl Route {
    /// 候选数。
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 选下一个没试过的账号。`tried` 是试过的账号编号。没有可用的就返回最早恢复时间，0 表示不知道。
    /// 开始时就在冷却的跳过，记进 `skipped`；全在冷却就试最早恢复的那一个。
    /// 第一次选要看完全部候选，才分得清谁是开始时就在冷却。途中才进冷却的仍然试，那是别的请求造成的。时间 O(候选数)。
    pub fn next(
        &self,
        _req: &RequestState,
        tried: &[u32],
        _plugins: &Plugins,
        now_ms: i64,
        skipped: &mut Vec<(u32, Box<str>)>,
    ) -> Result<Pick, i64> {
        let mut ready = None;
        let mut soonest: Option<(i64, &Target)> = None;
        for target in &self.0 {
            if tried.contains(&target.account.id) {
                continue;
            }
            match target.account.cooling(now_ms) {
                None if tried.is_empty() => ready = ready.or(Some(target)),
                None => return Ok(target.pick("tier")),
                Some(until) => {
                    if tried.is_empty() {
                        skipped.push((target.account.id, "冷却中".into()));
                    } else if skipped.iter().any(|(id, _)| *id == target.account.id) {
                        continue;
                    }
                    if soonest.is_none_or(|(t, _)| until < t) {
                        soonest = Some((until, target));
                    }
                }
            }
        }
        ready.or(soonest.map(|(_, target)| target)).map(|target| target.pick("tier")).ok_or(0)
    }
}

impl Target {
    fn pick(&self, why: &'static str) -> Pick {
        Pick {
            account: self.account.clone(),
            channel: self.channel.clone(),
            prefix: self.prefix.clone(),
            rename: self.rename.clone(),
            protocol: self.protocol,
            why,
            guard: InFlight::new(&self.account),
        }
    }
}

#[derive(Default)]
struct Table {
    models: HashMap<String, Route>,
    /// 没有模型列表的渠道，接受任何模型。
    wildcard: Route,
    /// 支持该协议的全部渠道，给不带模型的子路径用。
    any: Route,
}

pub struct Routes {
    tables: [Table; 4],
    /// 对外列出的模型名，已排序去重。
    pub names: Vec<String>,
}

fn listed(model: &str) -> &str {
    model.strip_prefix("models/").unwrap_or(model)
}

impl Routes {
    pub fn build(config: &Config, pool: &Pool) -> Result<Routes, String> {
        let mut channels: Vec<Arc<Channel>> =
            config.channels.iter().filter(|c| c.enabled).map(|c| Arc::new(c.clone())).collect();
        channels.sort_by_key(|c| c.priority);
        let usable = |c: &Channel| -> Vec<Arc<Account>> {
            let mut accounts: Vec<_> = c.accounts.iter().filter(|a| a.enabled).collect();
            accounts.sort_by_key(|a| a.priority);
            accounts.into_iter().filter_map(|a| pool.get(a.id)).filter(|a| a.has_auth()).collect()
        };
        let active: Vec<(Arc<Channel>, Vec<Arc<Account>>)> = channels
            .into_iter()
            .map(|c| {
                let accounts = usable(&c);
                (c, accounts)
            })
            .filter(|(_, accounts)| !accounts.is_empty())
            .collect();
        let mut all = BTreeSet::new();
        for (c, _) in &active {
            all.extend(c.discovery.models.iter().map(|m| listed(m).to_owned()));
            all.extend(c.aliases.keys().cloned());
        }
        let mut tables: [Table; 4] = Default::default();
        for protocol in Protocol::ALL {
            let table = &mut tables[protocol as usize];
            for (c, accounts) in &active {
                let Some(endpoint) =
                    c.discovery.endpoints.iter().find(|e| e.protocol == protocol && e.status != Availability::No)
                else {
                    continue;
                };
                let prefix: Arc<str> = endpoint.prefix.trim_end_matches('/').into();
                let targets = |rename: Option<&String>| -> Vec<Target> {
                    let rename: Option<Arc<str>> = rename.map(|to| to.as_str().into());
                    accounts
                        .iter()
                        .map(|account| Target {
                            channel: c.clone(),
                            account: account.clone(),
                            protocol,
                            prefix: prefix.clone(),
                            rename: rename.clone(),
                        })
                        .collect()
                };
                table.any.0.extend(targets(None));
                let own: BTreeSet<&str> = c.discovery.models.iter().map(|m| listed(m)).collect();
                if own.is_empty() {
                    table.wildcard.0.extend(targets(None));
                }
                for name in &all {
                    if own.is_empty() || own.contains(name.as_str()) || c.aliases.contains_key(name) {
                        let rename = c.aliases.get(name).filter(|to| *to != name);
                        table.models.entry(name.clone()).or_default().0.extend(targets(rename));
                    }
                }
            }
        }
        Ok(Routes { tables, names: all.into_iter().collect() })
    }

    pub fn find(&self, protocol: Protocol, model: &str) -> Option<&Route> {
        let table = &self.tables[protocol as usize];
        Some(table.models.get(model).unwrap_or(&table.wildcard)).filter(|route| !route.is_empty())
    }

    /// 不带模型名的请求用。
    pub fn any(&self, protocol: Protocol) -> Option<&Route> {
        Some(&self.tables[protocol as usize].any).filter(|route| !route.is_empty())
    }

    /// 每个用得到的上游地址前缀，给预热连接用。
    pub fn prefixes(&self) -> impl Iterator<Item = &str> {
        self.tables.iter().flat_map(|t| &t.any.0).map(|target| &*target.prefix)
    }
}
