//! `config.toml` 到 `Config`。每个错误都说得出在第几行。
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::ops::{Range, RangeInclusive};

use hyper::header::{HeaderName, HeaderValue};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value as Json};
use toml_edit::{Document, Item, Key, TableLike, Value};

use super::UpdateChannel;
use super::{
    Cache, Channel, ClientConfig, Config, DEFAULT_LISTEN, FeatureConfig, ModelConfig, ModelTarget, NameConfig, Role,
    SiteConfig, SpendConfig, host,
};
use crate::accounts::import::refuse_admin_key;
use crate::channels::cloud::Cloud;
use crate::channels::discover;
use crate::channels::names;
use crate::said::Said;
use crate::store::redact::HeaderRules;
use crate::types::{AccountConfig, AccountKind, Availability, Discovery, Endpoint, Protocol, Secret, StorageConfig, WebSearchModels};

/// 配置哪里不对。
#[derive(Clone, Debug)]
pub(crate) struct Problem {
    line: Option<usize>,
    /// 调接口的人看不到配置文件，只给他这一句。
    pub(super) say: Said,
}

impl Problem {
    /// 给手改文件的人看，带行号。
    pub(super) fn located(self) -> Said {
        match self.line {
            Some(line) => Said::new("config.at_line").with("line", line).with("why", self.say),
            None => self.say,
        }
    }
}

/// 从引用取出密钥。
pub(super) type Lookup<'a> = &'a dyn Fn(&str) -> Option<Secret>;

pub(crate) fn is_reference(text: &str) -> bool {
    text.starts_with("secret:") || text.starts_with("env:")
}

/// 一张表，和它在文件里的位置。
struct Node<'a> {
    text: &'a str,
    table: &'a dyn TableLike,
    span: Option<Range<usize>>,
    /// 不认识的键都记到这里。
    ignored: &'a RefCell<Vec<Problem>>,
}

impl<'a> Node<'a> {
    /// 指着某个键报错。
    fn wrong(&self, key: &str, say: impl Into<Said>) -> Problem {
        let span = self.table.key(key).and_then(Key::span).or_else(|| self.span.clone());
        Problem { line: span.map(|s| line_of(self.text, s.start)), say: say.into() }
    }

    /// 不认识的键不生效，只记下来：新旧版本的程序读同一份配置，多一个键不能让别的设置丢掉。
    fn known(&self, names: &[&str]) {
        for (key, _) in self.table.iter() {
            if !names.contains(&key) {
                let near = names.iter().map(|n| (distance(key, n), n)).min().filter(|(d, _)| *d <= 2);
                let say = match near {
                    Some((_, near)) => Said::new("config.unknown_near").with("near", *near),
                    None => Said::new("config.unknown"),
                };
                self.ignored.borrow_mut().push(self.wrong(key, say.with("key", key)));
            }
        }
    }

    /// `wrong` 是写错时的话，参数 `key` 在这里补上。
    fn get<T>(&self, key: &str, wrong: Said, take: impl Fn(&'a Item) -> Option<T>) -> Result<Option<T>, Problem> {
        match self.table.get(key).filter(|item| !item.is_none()) {
            None => Ok(None),
            Some(item) => take(item).map(Some).ok_or_else(|| self.wrong(key, wrong.with("key", key))),
        }
    }

    fn text(&self, key: &str) -> Result<String, Problem> {
        Ok(self.get(key, Said::new("config.need_text"), |item| item.as_str().map(str::to_owned))?.unwrap_or_default())
    }

    fn minimum_version(&self, key: &str) -> Result<String, Problem> {
        let value = self.text(key)?;
        if !value.is_empty() && semver::Version::parse(&value).is_err() {
            return Err(self.wrong(key, Said::new("error.detail").with("detail", format!("{key}: expected a SemVer version (for example, 1.2.3) or an empty string"))));
        }
        Ok(value)
    }

    fn required(&self, key: &str) -> Result<String, Problem> {
        let text = self.text(key)?;
        if text.trim().is_empty() { Err(self.wrong(key, Said::new("config.missing").with("key", key))) } else { Ok(text) }
    }

    fn flag(&self, key: &str) -> Result<Option<bool>, Problem> {
        self.get(key, Said::new("config.need_flag"), |item| item.as_bool())
    }

    fn number<T: TryFrom<i64>>(&self, key: &str, default: T, range: RangeInclusive<u32>) -> Result<T, Problem> {
        let take = |item: &Item| {
            let n = item.as_integer().filter(|n| u32::try_from(*n).is_ok_and(|n| range.contains(&n)))?;
            T::try_from(n).ok()
        };
        let wrong = Said::new("config.need_number").with("min", *range.start()).with("max", *range.end());
        Ok(self.get(key, wrong, take)?.unwrap_or(default))
    }

    fn id(&self) -> Result<u32, Problem> {
        match self.number("id", 0, 1..=u32::MAX)? {
            0 => Err(self.wrong("id", Said::new("config.missing_id"))),
            id => Ok(id),
        }
    }

    /// 几个固定的词之一。
    fn choice<T: DeserializeOwned>(&self, key: &str, options: &[&str]) -> Result<Option<T>, Problem> {
        let wrong = Said::new("config.need_choice").with("options", options);
        self.get(key, wrong, |item| serde_json::from_value(item.as_str()?.into()).ok())
    }

    fn list(&self, key: &str) -> Result<Option<Vec<String>>, Problem> {
        self.get(key, Said::new("config.need_list"), |item| item.as_array()?.iter().map(|v| Some(v.as_str()?.to_owned())).collect())
    }

    fn map(&self, key: &str) -> Result<BTreeMap<String, String>, Problem> {
        let pairs = self.get(key, Said::new("config.need_map"), |item| {
            item.as_table_like()?.iter().map(|(k, v)| Some((k.to_owned(), v.as_str()?.to_owned()))).collect()
        })?;
        Ok(pairs.unwrap_or_default())
    }

    fn child(&self, key: &str) -> Result<Option<Node<'a>>, Problem> {
        let table = self.get(key, Said::new("config.need_table"), |item| item.as_table_like())?;
        let span = self.table.key(key).and_then(Key::span);
        Ok(table.map(|table| Node { text: self.text, table, span, ignored: self.ignored }))
    }

    /// `[[key]]`，或写成一行的表的列表。
    fn rows(&self, key: &str) -> Result<Vec<Node<'a>>, Problem> {
        let (text, ignored) = (self.text, self.ignored);
        let rows = self.get(key, Said::new("config.need_rows"), |item| match item {
            Item::ArrayOfTables(all) => {
                Some(all.iter().map(|table| Node { text, table, span: table.span(), ignored }).collect::<Vec<_>>())
            }
            Item::Value(Value::Array(all)) => {
                all.iter().map(|v| Some(Node { text, table: v.as_inline_table()?, span: v.span(), ignored })).collect()
            }
            _ => None,
        })?;
        Ok(rows.unwrap_or_default())
    }
}

fn line_of(text: &str, at: usize) -> usize {
    text.as_bytes()[..at.min(text.len())].iter().filter(|b| **b == b'\n').count() + 1
}

/// 编辑距离，用来猜写错的名字。
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let swap = corner + usize::from(x != *y);
            corner = row[j + 1];
            row[j + 1] = swap.min(row[j] + 1).min(corner + 1);
        }
    }
    row[b.len()]
}

/// 小数，写成整数也行。
pub(super) fn decimal(item: &Item) -> Option<f64> {
    item.as_float().or_else(|| item.as_integer().map(|n| n as f64)).filter(|n| n.is_finite())
}

pub(super) fn to_json(item: &Item) -> Json {
    match item {
        Item::None => Json::Null,
        Item::Value(value) => value_json(value),
        Item::Table(table) => object(table),
        Item::ArrayOfTables(all) => all.iter().map(|table| object(table)).collect(),
    }
}

fn value_json(value: &Value) -> Json {
    match value {
        Value::String(v) => v.value().as_str().into(),
        Value::Integer(v) => (*v.value()).into(),
        Value::Float(v) => (*v.value()).into(),
        Value::Boolean(v) => (*v.value()).into(),
        Value::Datetime(v) => v.value().to_string().into(),
        Value::Array(all) => all.iter().map(value_json).collect(),
        Value::InlineTable(table) => object(table),
    }
}

fn object(table: &dyn TableLike) -> Json {
    Json::Object(table.iter().map(|(k, v)| (k.to_owned(), to_json(v))).collect::<Map<String, Json>>())
}

/// 窗口总是连 127.0.0.1，所以只收得到本机连接的地址才能用。
pub(crate) fn check_listen(listen: &str) -> Result<SocketAddr, Said> {
    let address: SocketAddr = listen.parse().map_err(|_| Said::new("config.listen_form"))?;
    if !matches!(address.ip(), IpAddr::V4(ip) if ip == Ipv4Addr::LOCALHOST || ip.is_unspecified())
        || address.port() == 0
    {
        return Err(Said::new("config.listen_ip"));
    }
    Ok(address)
}

/// 手写的端点前缀。没有版本段时补上；以 `/` 结尾表示原样使用。
fn prefix(protocol: Protocol, url: &str) -> String {
    let last = url.rsplit('/').next().unwrap_or_default();
    if url.ends_with('/') {
        url.trim_end_matches('/').to_owned()
    } else if last.strip_prefix('v').is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit())) {
        url.to_owned()
    } else {
        format!("{url}{}", if protocol == Protocol::Gemini { "/v1beta" } else { "/v1" })
    }
}

/// 空串沿用上一级，`direct` 是明确直连。引用在这里解开，解不开就保留引用原文：
/// 它不是有效的代理地址，连接会失败，而不会改走直连。
fn proxy(node: &Node<'_>, secret: Lookup<'_>) -> Result<String, Problem> {
    let written = node.text("proxy")?;
    let url = match is_reference(&written).then(|| secret(&written)) {
        Some(Some(Secret::ApiKey(url))) => url,
        _ => written,
    };
    let schemes = ["http://", "https://", "socks5://", "socks5h://"];
    if url.is_empty() || url == "direct" || is_reference(&url) || schemes.iter().any(|s| url.starts_with(s)) {
        return Ok(url);
    }
    Err(node.wrong("proxy", Said::new("config.proxy_form")))
}

fn account(node: &Node<'_>, secret: Lookup<'_>) -> Result<AccountConfig, Problem> {
    node.known(&[
        "id",
        "label",
        "kind",
        "secret",
        "enabled",
        "priority",
        "concurrency",
        "rpm",
        "proxy",
        "headers",
        "note",
    ]);
    let id = node.id()?;
    let mut headers = node.map("headers")?;
    for (name, value) in &mut headers {
        // 解不开就留着引用原文，这个账号会停用并说明原因，不会把引用当成值发出去。
        if let Some(Secret::ApiKey(real)) = is_reference(value).then(|| secret(value)).flatten() {
            *value = real;
        }
        if HeaderName::try_from(name).is_err() || HeaderValue::from_str(value).is_err() {
            return Err(node.wrong("headers", Said::new("config.header_invalid").with("name", name.as_str())));
        }
    }
    let key = node.text("secret")?;
    // 引用换成实际的值再看，`env:` 和 `secret:` 也拦得住。
    let real = if is_reference(&key) { secret(&key) } else { Some(Secret::ApiKey(key.clone())) };
    if let Some(Secret::ApiKey(real)) = real
        && let Err(why) = refuse_admin_key(&real)
    {
        return Err(node.wrong("secret", why));
    }
    let label = node.text("label")?;
    Ok(AccountConfig {
        id,
        label,
        kind: node.choice("kind", &["api_key", "codex", "claude", "client_login"])?.unwrap_or(AccountKind::ApiKey),
        secret: key,
        enabled: node.flag("enabled")?.unwrap_or(true),
        priority: node.number("priority", 0, 0..=u16::MAX.into())?,
        concurrency: node.number("concurrency", 0, 0..=u32::MAX)?,
        rpm: node.number("rpm", 0, 0..=u32::MAX)?,
        proxy: proxy(node, secret)?,
        headers,
        note: node.text("note")?,
    })
}

const STRATEGIES: &[&str] = &["round_robin", "random", "most_left", "least_busy"];

fn upstream(node: &Node<'_>, usual: &Config, cache: &Cache, secret: Lookup<'_>) -> Result<Channel, Problem> {
    node.known(&[
        "id",
        "name",
        "enabled",
        "channel",
        "base_url",
        "endpoints",
        "models",
        "strategy",
        "sticky",
        "websocket",
        "web_search",
        "stream_timeout",
        "first_timeout",
        "proxy",
        "allow_private",
        "aliases",
        "account",
        "admin_key",
        "api_credit",
        "credit_day",
        "credit_since",
    ]);
    let id = node.id()?;
    let preset = node.text("channel")?;
    if !preset.is_empty() && discover::preset(&preset).is_none() {
        let all: Vec<&str> = discover::presets().iter().map(|p| p.id.as_str()).collect();
        let say = Said::new("config.preset_unknown").with("preset", preset).with("options", all);
        return Err(node.wrong("channel", say));
    }
    let found = cache.get(&id).cloned().unwrap_or_default();
    let cloud = Cloud::of(&preset);
    let mut endpoints = node.map("endpoints")?;
    let mut base_url = node.text("base_url")?;
    let mut cloud_manual = false;
    if let Some(cloud) = cloud {
        let has_base = !base_url.is_empty();
        if has_base {
            base_url = cloud.chat_prefix(&base_url).map_err(|why| node.wrong("base_url", why))?.0;
        }
        for (name, url) in &mut endpoints {
            if url == "off" {
                continue;
            }
            let protocol: Protocol = serde_json::from_value(name.as_str().into())
                .map_err(|_| node.wrong("endpoints", Said::new("config.protocol_unknown").with("name", name.as_str())))?;
            if !cloud.supports(protocol) {
                return Err(node.wrong("endpoints", Said::new("config.cloud_protocol").with("name", name.as_str())));
            }
            let address = cloud.address(protocol, url).map_err(|why| node.wrong("endpoints", why))?;
            if base_url.is_empty() {
                base_url = address.base;
            } else if base_url != address.base {
                return Err(node.wrong("endpoints", Said::new("config.cloud_address_conflict")));
            }
            *url = address.prefix;
        }
        if base_url.is_empty() {
            return Err(node.wrong("base_url", Said::new("error.address_missing")));
        }
        if !has_base {
            endpoints.entry("chat".into()).or_insert_with(|| "off".into());
        }
        cloud_manual = !cloud.discovers(&base_url) || endpoints.contains_key("chat")
            || endpoints.values().any(|url| url != "off");
    } else if !base_url.is_empty() {
        base_url = discover::normalize(&base_url).map_err(|e| node.wrong("base_url", e))?.0;
    }
    let accounts: Vec<AccountConfig> = node.rows("account")?.iter().map(|a| account(a, secret)).collect::<Result<_, _>>()?;
    if cloud.is_some() && accounts.iter().any(|account| account.kind != AccountKind::ApiKey) {
        return Err(node.wrong("account", Said::new("config.cloud_key_only")));
    }
    // 换成只用登录以后，以前拿密钥测到的就不算数了。
    let keyed = accounts.is_empty() || accounts.iter().any(|a| a.kind == AccountKind::ApiKey);
    let fresh = found.discovery.filter(|_| keyed && found.from == base_url);
    let mut discovery = fresh.unwrap_or_else(|| Discovery {
        base_url: String::new(),
        vendor: "other".into(),
        endpoints: Vec::new(),
        models: Vec::new(),
        messages_web_search: None,
        quota: Vec::new(),
        latency_ms: None,
        checked_at_ms: 0,
    });
    if cloud.is_some() {
        discovery.base_url.clone_from(&base_url);
        discovery.vendor.clone_from(&preset);
        discovery.endpoints.retain(|e| !cloud_manual && e.protocol == Protocol::Chat && e.prefix == base_url);
    }
    if cloud_manual && !endpoints.contains_key("chat") {
        discovery.endpoints.push(Endpoint {
            protocol: Protocol::Chat,
            status: Availability::Yes,
            prefix: base_url.clone(),
            reason: Said::new("detect.manual"),
            manual: true,
        });
    }
    for (name, url) in endpoints {
        let protocol: Protocol = serde_json::from_value(name.as_str().into())
            .map_err(|_| node.wrong("endpoints", Said::new("config.protocol_unknown").with("name", name.as_str())))?;
        let mut manual = |endpoint: Endpoint| match discovery.endpoints.iter_mut().find(|e| e.protocol == protocol) {
            Some(old) => *old = endpoint,
            None => discovery.endpoints.push(endpoint),
        };
        let reason = Said::new("detect.manual");
        if url == "off" {
            manual(Endpoint { protocol, status: Availability::No, prefix: String::new(), reason, manual: true });
            continue;
        }
        if cloud.is_some() {
            manual(Endpoint { protocol, status: Availability::Yes, prefix: url, reason, manual: true });
            continue;
        }
        let bad = |why: Said| Said::new("config.endpoint_invalid").with("name", name.as_str()).with("why", why);
        // 结尾的 `/` 表示原样使用，整理时会去掉，这里补回来。
        let raw = url.ends_with('/');
        let mut url = discover::normalize_endpoint(&url).map_err(|why| node.wrong("endpoints", bad(why)))?.0;
        if raw {
            url.push('/');
        }
        manual(Endpoint { protocol, status: Availability::Yes, prefix: prefix(protocol, &url), reason, manual: true });
        if base_url.is_empty() {
            base_url = discover::normalize(&url).map_err(|why| node.wrong("endpoints", bad(why)))?.0;
        }
    }
    // 旧发现缓存和手填端点也按实际地址判断，不能按渠道名排除中转站。
    for endpoint in &mut discovery.endpoints {
        if discover::ignores_effort(endpoint.protocol, &endpoint.prefix) {
            endpoint.status = Availability::No;
            endpoint.reason = Said::new("detect.no_address");
        }
    }
    if discovery.base_url.is_empty() {
        discovery.base_url = base_url.clone();
    }
    let models = node.list("models")?;
    let models_written = models.is_some();
    if let Some(models) = models {
        discovery.models = models;
    }
    let admin_key = node.text("admin_key")?;
    let real = if is_reference(&admin_key) { secret(&admin_key) } else { Some(Secret::ApiKey(admin_key.clone())) };
    if let Some(Secret::ApiKey(real)) = real
        && !real.is_empty()
        && !real.starts_with("sk-ant-admin")
    {
        return Err(node.wrong("admin_key", Said::new("config.admin_key")));
    }
    let credit_since = node.text("credit_since")?;
    let dated = credit_since.len() == 10
        && credit_since.bytes().enumerate().all(|(at, b)| if at == 4 || at == 7 { b == b'-' } else { b.is_ascii_digit() });
    if !credit_since.is_empty() && !dated {
        return Err(node.wrong("credit_since", Said::new("config.credit_since")));
    }
    let spend = SpendConfig {
        admin_key,
        credit: node.get("api_credit", Said::new("config.need_decimal"), decimal)?.unwrap_or(0.0),
        credit_day: node.number("credit_day", 0, 0..=28)?,
        credit_since,
    };
    let own_strategy = node.choice("strategy", STRATEGIES)?;
    let own_sticky = node.flag("sticky")?;
    let timeout = |key: &str| {
        let wrong = Said::new("config.need_number").with("min", 0).with("max", u32::MAX);
        node.get(key, wrong, |item| u32::try_from(item.as_integer()?).ok())
    };
    let own_first_timeout = timeout("first_timeout")?;
    let own_stream_timeout = timeout("stream_timeout")?;
    let own_enabled = node.flag("enabled")?.unwrap_or(true);
    Ok(Channel {
        id,
        name: node.required("name")?,
        enabled: own_enabled,
        own_enabled,
        preset,
        strategy: own_strategy.unwrap_or(usual.strategy),
        sticky: own_sticky.unwrap_or(usual.sticky),
        websocket: node.flag("websocket")?.unwrap_or(false),
        own_strategy,
        own_sticky,
        stream_timeout: own_stream_timeout.unwrap_or(usual.stream_timeout),
        own_stream_timeout,
        first_timeout: own_first_timeout.unwrap_or(usual.first_timeout),
        own_first_timeout,
        proxy: proxy(node, secret)?,
        allow_private: node.flag("allow_private")?.unwrap_or(false),
        wallet: None,
        aliases: node.map("aliases")?,
        accounts,
        spend,
        base_url,
        discovery,
        models_written,
        web_search: web_search(node)?,
        hidden: found.hidden,
    })
}

fn web_search(node: &Node<'_>) -> Result<BTreeMap<Protocol, WebSearchModels>, Problem> {
    let Some(search) = node.child("web_search")? else { return Ok(BTreeMap::new()) };
    let mut protocols = BTreeMap::new();
    for (name, _) in search.table.iter() {
        let protocol: Protocol = serde_json::from_value(name.into())
            .map_err(|_| search.wrong(name, Said::new("config.protocol_unknown").with("name", name)))?;
        let Some(entry) = search.child(name)? else { continue };
        entry.known(&["prefix", "models"]);
        let address = entry.required("prefix")?;
        let prefix = discover::normalize_endpoint(&address).map_err(|why| entry.wrong("prefix", why))?.0;
        let models = entry.get("models", Said::new("config.need_map"), |item| {
            item.as_table_like()?.iter().map(|(name, value)| Some((name.to_owned(), value.as_bool()?))).collect()
        })?.unwrap_or_default();
        protocols.insert(protocol, WebSearchModels { prefix, models });
    }
    Ok(protocols)
}

fn client(node: &Node<'_>) -> Result<ClientConfig, Problem> {
    node.known(&["id", "key", "models", "enabled", "role"]);
    let id = node.required("id")?;
    if id.chars().count() > 64 || id.chars().any(char::is_control) {
        return Err(node.wrong("id", Said::new("config.client_id")));
    }
    Ok(ClientConfig {
        id,
        key: node.text("key")?,
        models: node.list("models")?.unwrap_or_else(|| vec!["*".into()]),
        enabled: node.flag("enabled")?.unwrap_or(true),
        role: node.choice("role", &["inference", "detector"])?.unwrap_or(Role::Inference),
    })
}

fn model(node: &Node<'_>, channels: &[Channel]) -> Result<ModelConfig, Problem> {
    node.known(&["name", "targets"]);
    let mut targets = Vec::new();
    for target in node.rows("targets")? {
        target.known(&["upstream", "model"]);
        let upstream = target.number("upstream", 0u32, 1..=u32::MAX)?;
        if !channels.iter().any(|c| c.id == upstream) {
            return Err(target.wrong("upstream", Said::new("config.channel_unknown").with("id", upstream)));
        }
        targets.push(ModelTarget { upstream, model: target.required("model")? });
    }
    Ok(ModelConfig { name: node.required("name")?, targets })
}

fn site(node: &Node<'_>) -> Result<SiteConfig, Problem> {
    node.known(&[
        "id", "name", "enabled", "order", "kind", "base_url", "user", "user_id", "secret", "groups", "ratios", "keys",
        "skipped", "stopped",
    ]);
    let numbers = |key: &str| {
        node.get(key, Said::new("config.need_list"), |item| {
            item.as_array()?.iter().map(toml_edit::Value::as_integer).collect::<Option<BTreeSet<i64>>>()
        })
    };
    let stopped = numbers("stopped")?.unwrap_or_default().into_iter().filter_map(|id| u32::try_from(id).ok()).collect();
    let ids = |field: &str| -> Result<BTreeMap<String, u32>, Problem> {
        let Some(child) = node.child(field)? else { return Ok(BTreeMap::new()) };
        child.table.iter().map(|(name, _)| child.number(name, 0, 1..=u32::MAX).map(|id| (name.to_owned(), id))).collect()
    };
    let mut ratios = BTreeMap::new();
    if let Some(child) = node.child("ratios")? {
        for (name, _) in child.table.iter() {
            ratios.extend(child.get(name, Said::new("config.need_decimal"), decimal)?.map(|ratio| (name.to_owned(), ratio)));
        }
    }
    let base_url = node.required("base_url")?;
    let name = node.text("name")?;
    let secret = node.text("secret")?;
    let kind = node.choice("kind", &["new_api", "sub2api"])?;
    if kind.is_none() && !secret.is_empty() {
        return Err(node.wrong("kind", Said::new("config.missing").with("key", "kind")));
    }
    Ok(SiteConfig {
        id: node.id()?,
        name: if name.trim().is_empty() { host(&base_url).to_owned() } else { name },
        enabled: node.flag("enabled")?.unwrap_or(true),
        order: node.choice("order", &["ratio", "manual"])?.unwrap_or_default(),
        kind,
        base_url,
        user: node.text("user")?,
        user_id: node.table.get("user_id").map(|_| node.number("user_id", 0u32, 0..=u32::MAX)).transpose()?.map(u64::from),
        secret,
        groups: ids("groups")?,
        ratios,
        keys: ids("keys")?,
        skipped: numbers("skipped")?.unwrap_or_default(),
        stopped,
    })
}

/// 解析并检查整份配置。时间和空间都是 O(文件字节数)。
pub(super) fn read(text: &str, cache: &Cache, secret: Lookup<'_>) -> Result<(Config, Vec<Problem>), Problem> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err(Problem { line: None, say: Said::new("config.empty") });
    }
    let doc = Document::parse(text).map_err(|e| Problem {
        line: e.span().map(|s| line_of(text, s.start)),
        say: Said::new("config.toml").with("detail", e.message()),
    })?;
    let ignored = RefCell::new(Vec::new());
    let root = Node { text, table: doc.as_table(), span: None, ignored: &ignored };
    root.known(&[
        "schema", "language", "server", "window", "storage", "update", "client", "site", "upstream", "model", "name", "feature", "headers",
    ]);
    let schema = root.number("schema", 2u32, 0..=u32::MAX)?;
    if schema != 2 {
        return Err(root.wrong("schema", Said::new("config.schema").with("schema", schema)));
    }
    let mut config = Config::default();
    let language = root.text("language")?;
    if !language.is_empty() {
        config.language = language;
    }
    if let Some(server) = root.child("server")? {
        server.known(&[
            "listen", "allowed_hosts", "image_base_url", "proxy", "auto_enable_models", "sticky_minutes", "quota_percent", "retry_empty",
            "retry_search", "claude_adaptation", "codex_adaptation",
            "require_codex_client", "min_codex_desktop_version", "min_codex_cli_version",
            "strategy", "sticky", "max_tries", "max_same_channel_retries", "retry_delay_ms", "stream_timeout", "first_timeout",
            "stream_header_after", "stream_keepalive", "stream_preamble_idle", "stream_progress_timeout",
            "max_body_mb", "max_total_body_mb", "wait_timeout",
        ]);
        let listen = server.text("listen")?;
        config.listen = if listen.is_empty() { DEFAULT_LISTEN.into() } else { listen };
        check_listen(&config.listen).map_err(|e| server.wrong("listen", e))?;
        config.allowed_hosts = server.list("allowed_hosts")?.unwrap_or_default();
        config.image_base_url = server.text("image_base_url")?.trim_end_matches('/').to_owned();
        if !config.image_base_url.is_empty() && !config.image_base_url.parse::<hyper::Uri>().is_ok_and(|uri| {
            matches!(uri.scheme_str(), Some("http" | "https")) && uri.authority().is_some_and(|a| !a.as_str().contains('@'))
                && uri.query().is_none()
        }) {
            return Err(server.wrong("image_base_url", Said::new("error.detail").with("detail", "Expected an HTTP(S) base URL")));
        }
        config.proxy = proxy(&server, secret)?;
        config.auto_enable_models = server.flag("auto_enable_models")?.unwrap_or(true);
        config.sticky_minutes = server.number("sticky_minutes", config.sticky_minutes, 0..=1440)?;
        config.quota_percent = server.number("quota_percent", config.quota_percent, 0..=100)?;
        config.retry_empty = server.flag("retry_empty")?.unwrap_or(false);
        config.retry_search = server.flag("retry_search")?.unwrap_or(true);
        config.claude_adaptation = server.flag("claude_adaptation")?.unwrap_or(false);
        config.codex_adaptation = server.flag("codex_adaptation")?.unwrap_or(false);
        config.require_codex_client = server.flag("require_codex_client")?.unwrap_or(false);
        config.min_codex_desktop_version = server.minimum_version("min_codex_desktop_version")?;
        config.min_codex_cli_version = server.minimum_version("min_codex_cli_version")?;
        config.max_body_mb = server.number("max_body_mb", config.max_body_mb, 0..=u32::MAX)?;
        config.max_total_body_mb = server.number("max_total_body_mb", config.max_total_body_mb, 0..=u32::MAX)?;
        config.wait_timeout = server.number("wait_timeout", config.wait_timeout, 0..=u32::MAX)?;
        config.max_tries = server.number("max_tries", config.max_tries, 0..=u32::MAX)?;
        config.max_same_channel_retries = server.number("max_same_channel_retries", config.max_same_channel_retries, 0..=u32::MAX)?;
        config.retry_delay_ms = server.number("retry_delay_ms", config.retry_delay_ms, 0..=u32::MAX)?;
        config.stream_timeout = server.number("stream_timeout", config.stream_timeout, 0..=u32::MAX)?;
        config.first_timeout = server.number("first_timeout", config.first_timeout, 0..=u32::MAX)?;
        config.stream_header_after = server.number("stream_header_after", config.stream_header_after, 0..=u32::MAX)?;
        config.stream_keepalive = server.number("stream_keepalive", config.stream_keepalive, 0..=u32::MAX)?;
        config.stream_preamble_idle = server.number("stream_preamble_idle", config.stream_preamble_idle, 0..=u32::MAX)?;
        config.stream_progress_timeout = server.number("stream_progress_timeout", config.stream_progress_timeout, 0..=u32::MAX)?;
        config.strategy = server.choice("strategy", STRATEGIES)?.unwrap_or_default();
        config.sticky = server.flag("sticky")?.unwrap_or(true);
    }
    if let Some(window) = root.child("window")? {
        window.known(&["close_to_tray"]);
        config.close_to_tray = window.flag("close_to_tray")?.unwrap_or(false);
    }
    if let Some(update) = root.child("update")? {
        update.known(&["channel", "auto"]);
        config.update.channel = match update.text("channel")?.as_str() {
            "" | "release" => UpdateChannel::Release,
            "prerelease" => UpdateChannel::Prerelease,
            _ => {
                let say = Said::new("config.need_choice").with("options", &["release", "prerelease"][..]);
                return Err(update.wrong("channel", say.with("key", "channel")));
            }
        };
        config.update.auto = update.flag("auto")?.unwrap_or(true);
    }
    if let Some(node) = root.child("headers")? {
        node.known(&["enabled", "keep_days"]);
        let usual = HeaderRules::default();
        config.headers = HeaderRules {
            enabled: node.flag("enabled")?.unwrap_or(true),
            keep_days: node.number("keep_days", usual.keep_days, 1..=3650)?,
        };
    }
    if let Some(storage) = root.child("storage")? {
        storage.known(&["image_days", "image_max_mb", "detail_days", "finding_days", "max_mb"]);
        let usual = StorageConfig::default();
        config.storage = StorageConfig {
            image_days: storage.number("image_days", usual.image_days, 0..=u32::MAX)?,
            image_max_mb: storage.number("image_max_mb", usual.image_max_mb, 0..=u32::MAX)?,
            detail_days: storage.number("detail_days", usual.detail_days, 1..=u32::MAX)?,
            finding_days: storage.number("finding_days", usual.finding_days, 1..=u32::MAX)?,
            max_mb: storage.number("max_mb", usual.max_mb, 1..=u32::MAX)?,
        };
    }
    let mut keys: BTreeMap<String, String> = BTreeMap::new();
    for node in root.rows("client")? {
        let client = client(&node)?;
        // 停用的不参与认人，启用时会再查。
        if let Some(Secret::ApiKey(key)) = client.enabled.then(|| secret(&client.key)).flatten()
            && let Some(other) = keys.insert(key, client.id.clone())
        {
            let say = Said::new("config.same_key").with("one", other).with("other", client.id);
            return Err(node.wrong("key", say));
        }
        if config.clients.iter().any(|c| c.id == client.id) {
            return Err(node.wrong("id", Said::new("config.client_twice").with("id", client.id)));
        }
        config.clients.push(client);
    }
    for node in root.rows("site")? {
        config.sites.push(site(&node)?);
    }
    let off = config.sites.iter().filter(|site| !site.enabled).flat_map(|site| site.groups.values().copied());
    let off: BTreeSet<u32> = off.collect();
    // 余额记在站点上的渠道。贴密钥来的站点没有登录，仍逐个密钥查。
    let shared = config.sites.iter().filter(|site| site.logged());
    let shared: BTreeMap<u32, (u32, String)> = shared
        .flat_map(|site| site.groups.values().map(|channel| (*channel, (site.id, site.base_url.clone()))))
        .collect();
    let mut accounts = BTreeSet::new();
    for node in root.rows("upstream")? {
        let mut channel = upstream(&node, &config, cache, secret)?;
        channel.enabled &= !off.contains(&channel.id);
        channel.wallet =
            shared.get(&channel.id).filter(|(_, base)| *base == channel.base_url).map(|(site, _)| *site);
        if config.channel(channel.id).is_some() {
            return Err(node.wrong("id", Said::new("config.channel_twice").with("id", channel.id)));
        }
        if let Some(twice) = channel.accounts.iter().find(|a| !accounts.insert(a.id)) {
            return Err(node.wrong("account", Said::new("config.account_twice").with("id", twice.id)));
        }
        config.channels.push(channel);
    }
    for node in root.rows("model")? {
        let model = model(&node, &config.channels)?;
        if config.models.iter().any(|m| m.name == model.name) {
            return Err(node.wrong("name", Said::new("config.model_twice").with("name", model.name)));
        }
        config.models.push(model);
    }
    if let Some(all) = root.child("name")? {
        for (name, _) in all.table.iter() {
            let Some(node) = all.child(name)? else { continue };
            node.known(&["pattern", "enabled", "split"]);
            let pattern = Some(node.text("pattern")?).filter(|pattern| !pattern.is_empty());
            if let Some(pattern) = &pattern {
                names::compile(pattern).map_err(|why| node.wrong("pattern", why))?;
            }
            let enabled = node.flag("enabled")?;
            let split = node.flag("split")?.unwrap_or(true);
            config.names.insert(name.to_owned(), NameConfig { pattern, enabled, split });
        }
    }
    if let Some(features) = root.child("feature")? {
        for (id, _) in features.table.iter() {
            let Some(node) = features.child(id)? else { continue };
            let settings = node.table.iter().filter(|(k, _)| !matches!(*k, "enabled" | "use"));
            let source = node.text("use")?;
            if !matches!(source.as_str(), "" | "builtin" | "dll") {
                let say = Said::new("config.feature_use").with("id", id).with("source", source);
                return Err(node.wrong("use", say));
            }
            let feature = FeatureConfig {
                enabled: node.flag("enabled")?,
                source,
                settings: settings.map(|(k, v)| (k.to_owned(), to_json(v))).collect(),
            };
            config.features.insert(id.to_owned(), feature);
        }
    }
    Ok((config, ignored.into_inner()))
}
