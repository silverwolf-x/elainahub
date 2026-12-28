//! `config.toml` 到 `Config`。每个错误都说得出在第几行。
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::ops::Range;

use hyper::Uri;
use hyper::header::{HeaderName, HeaderValue};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value as Json};
use toml_edit::{Document, Item, Key, TableLike, Value};

use super::UpdateChannel;
use super::{
    Cache, Channel, ClientConfig, Config, DEFAULT_LISTEN, FeatureConfig, ModelConfig, ModelTarget, ModelTier,
    NameConfig, Role,
};
use crate::discover;
use crate::names;
use crate::redact::HeaderRules;
use crate::types::{AccountConfig, AccountKind, Availability, Discovery, Endpoint, Protocol, Secret, StorageConfig};

/// 配置哪里不对。
#[derive(Clone, Debug)]
pub(crate) struct Problem {
    line: Option<usize>,
    message: String,
}

impl Problem {
    pub(super) fn new(message: impl Into<String>) -> Problem {
        Problem { line: None, message: message.into() }
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(line) = self.line {
            write!(f, "第 {line} 行：")?;
        }
        f.write_str(&self.message)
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
}

impl<'a> Node<'a> {
    fn problem(&self, span: Option<Range<usize>>, message: impl Into<String>) -> Problem {
        let line = span.or_else(|| self.span.clone()).map(|s| line_of(self.text, s.start));
        Problem { line, message: message.into() }
    }

    /// 指着某个键报错。
    fn wrong(&self, key: &str, message: impl Into<String>) -> Problem {
        self.problem(self.table.key(key).and_then(Key::span), message)
    }

    fn known(&self, names: &[&str]) -> Result<(), Problem> {
        for (key, _) in self.table.iter() {
            if !names.contains(&key) {
                let near = names.iter().map(|n| (distance(key, n), n)).min().filter(|(d, _)| *d <= 2);
                let hint = near.map(|(_, n)| format!("，是不是想写 {n}")).unwrap_or_default();
                return Err(self.wrong(key, format!("不认识 {key}{hint}")));
            }
        }
        Ok(())
    }

    fn get<T>(&self, key: &str, what: &str, take: impl Fn(&'a Item) -> Option<T>) -> Result<Option<T>, Problem> {
        match self.table.get(key).filter(|item| !item.is_none()) {
            None => Ok(None),
            Some(item) => take(item).map(Some).ok_or_else(|| self.wrong(key, format!("{key} 应为{what}"))),
        }
    }

    fn text(&self, key: &str) -> Result<String, Problem> {
        Ok(self.get(key, "文字", |item| item.as_str().map(str::to_owned))?.unwrap_or_default())
    }

    fn required(&self, key: &str) -> Result<String, Problem> {
        let text = self.text(key)?;
        if text.trim().is_empty() { Err(self.wrong(key, format!("缺少 {key}"))) } else { Ok(text) }
    }

    fn flag(&self, key: &str) -> Result<Option<bool>, Problem> {
        self.get(key, " true 或 false", |item| item.as_bool())
    }

    fn number<T: TryFrom<i64>>(&self, key: &str, default: T, range: &str) -> Result<T, Problem> {
        let what = format!(" {range} 的整数");
        Ok(self.get(key, &what, |item| T::try_from(item.as_integer()?).ok())?.unwrap_or(default))
    }

    fn positive(&self, key: &str, default: u32) -> Result<u32, Problem> {
        let range = "1 到 4294967295";
        let value = self.number(key, default, range)?;
        if value == 0 { Err(self.wrong(key, format!("{key} 应为 {range} 的整数"))) } else { Ok(value) }
    }

    fn id(&self) -> Result<u32, Problem> {
        match self.number("id", 0u32, "1 到 4294967295")? {
            0 => Err(self.wrong("id", "缺少 id，它是从 1 开始的编号")),
            id => Ok(id),
        }
    }

    /// 几个固定的词之一。
    fn choice<T: DeserializeOwned>(&self, key: &str, options: &str) -> Result<Option<T>, Problem> {
        self.get(key, &format!(" {options} 之一"), |item| serde_json::from_value(item.as_str()?.into()).ok())
    }

    fn list(&self, key: &str) -> Result<Option<Vec<String>>, Problem> {
        self.get(key, "文字列表", |item| item.as_array()?.iter().map(|v| Some(v.as_str()?.to_owned())).collect())
    }

    fn map(&self, key: &str) -> Result<BTreeMap<String, String>, Problem> {
        let pairs = self.get(key, "名字到文字的表", |item| {
            item.as_table_like()?.iter().map(|(k, v)| Some((k.to_owned(), v.as_str()?.to_owned()))).collect()
        })?;
        Ok(pairs.unwrap_or_default())
    }

    fn child(&self, key: &str) -> Result<Option<Node<'a>>, Problem> {
        let table = self.get(key, "一张表", |item| item.as_table_like())?;
        let span = self.table.key(key).and_then(Key::span);
        Ok(table.map(|table| Node { text: self.text, table, span }))
    }

    /// `[[key]]`，或写成一行的表的列表。
    fn rows(&self, key: &str) -> Result<Vec<Node<'a>>, Problem> {
        let text = self.text;
        let rows = self.get(key, &format!("一组表，写成 [[{key}]]"), |item| match item {
            Item::ArrayOfTables(all) => {
                Some(all.iter().map(|table| Node { text, table, span: table.span() }).collect::<Vec<_>>())
            }
            Item::Value(Value::Array(all)) => {
                all.iter().map(|v| Some(Node { text, table: v.as_inline_table()?, span: v.span() })).collect()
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
pub(crate) fn check_listen(listen: &str) -> Result<SocketAddr, String> {
    let address: SocketAddr = listen.parse().map_err(|_| "监听地址格式应为 IP:端口".to_string())?;
    if !matches!(address.ip(), IpAddr::V4(ip) if ip == Ipv4Addr::LOCALHOST || ip.is_unspecified())
        || address.port() == 0
    {
        return Err("监听地址只能是 127.0.0.1:端口 或 0.0.0.0:端口".into());
    }
    Ok(address)
}

fn check_url(url: &str) -> Result<(), String> {
    let uri: Uri = url.parse().map_err(|_| "地址无效".to_string())?;
    if !matches!(uri.scheme_str(), Some("http" | "https")) || uri.host().is_none_or(str::is_empty) {
        return Err("地址要以 http:// 或 https:// 开头".into());
    }
    if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err("地址里不能带用户名或密码".into());
    }
    Ok(())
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
    Err(node.wrong("proxy", "proxy 要以 http://、https://、socks5:// 或 socks5h:// 开头，或写 direct"))
}

fn account(node: &Node<'_>, secret: Lookup<'_>) -> Result<AccountConfig, Problem> {
    node.known(&[
        "id",
        "label",
        "kind",
        "secret",
        "enabled",
        "priority",
        "weight",
        "concurrency",
        "rpm",
        "proxy",
        "headers",
        "note",
    ])?;
    let id = node.id()?;
    let mut headers = node.map("headers")?;
    for (name, value) in &mut headers {
        // 解不开就留着引用原文，这个账号会停用并说明原因，不会把引用当成值发出去。
        if let Some(Secret::ApiKey(real)) = is_reference(value).then(|| secret(value)).flatten() {
            *value = real;
        }
        if HeaderName::try_from(name).is_err() || HeaderValue::from_str(value).is_err() {
            return Err(node.wrong("headers", format!("{name} 不能用作请求头")));
        }
    }
    let label = node.text("label")?;
    Ok(AccountConfig {
        id,
        label,
        kind: node.choice("kind", "api_key、codex、claude、client_login")?.unwrap_or(AccountKind::ApiKey),
        secret: node.text("secret")?,
        enabled: node.flag("enabled")?.unwrap_or(true),
        priority: node.number("priority", 0, "0 到 65535")?,
        weight: node.number("weight", 1, "0 到 65535")?,
        concurrency: node.number("concurrency", 0, "0 到 4294967295")?,
        rpm: node.number("rpm", 0, "0 到 4294967295")?,
        proxy: proxy(node, secret)?,
        headers,
        note: node.text("note")?,
    })
}

/// 没起名的账号按它在渠道里的顺序编号，账号和渠道共用的内部编号不给人看。
fn numbered(mut accounts: Vec<AccountConfig>) -> Vec<AccountConfig> {
    for (n, account) in accounts.iter_mut().enumerate() {
        if account.label.is_empty() {
            account.label = format!("账号 {}", n + 1);
        }
    }
    accounts
}

fn upstream(node: &Node<'_>, cache: &Cache, secret: Lookup<'_>) -> Result<Channel, Problem> {
    node.known(&[
        "id",
        "name",
        "enabled",
        "channel",
        "base_url",
        "endpoints",
        "models",
        "priority",
        "weight",
        "strategy",
        "sticky",
        "proxy",
        "allow_private",
        // 旧版的中转倍率。认得它才不会报错，不再起作用。
        "price_permille",
        "aliases",
        "account",
    ])?;
    let id = node.id()?;
    let preset = node.text("channel")?;
    if !preset.is_empty() && discover::preset(&preset).is_none() {
        let all: Vec<&str> = discover::presets().iter().map(|p| p.id.as_str()).collect();
        return Err(node.wrong("channel", format!("没有叫 {preset} 的预设，可以写 {}，或去掉这一行", all.join("、"))));
    }
    let found = cache.get(&id).cloned().unwrap_or_default();
    let mut base_url = node.text("base_url")?;
    if !base_url.is_empty() {
        check_url(&base_url).map_err(|e| node.wrong("base_url", e))?;
    }
    let fresh = found.discovery.filter(|_| found.from == base_url);
    let mut discovery = fresh.unwrap_or_else(|| Discovery {
        base_url: String::new(),
        vendor: "other".into(),
        endpoints: Vec::new(),
        models: Vec::new(),
        quota: Vec::new(),
        hidden_tokens: None,
        latency_ms: None,
        checked_at_ms: 0,
    });
    for (name, url) in node.map("endpoints")? {
        let protocol: Protocol = serde_json::from_value(name.as_str().into())
            .map_err(|_| node.wrong("endpoints", format!("{name} 不是 chat、responses、messages、gemini 之一")))?;
        check_url(&url).map_err(|e| node.wrong("endpoints", format!("{name}：{e}")))?;
        let endpoint = Endpoint {
            protocol,
            status: Availability::Yes,
            prefix: prefix(protocol, &url),
            reason: "写在 config.toml 里".into(),
            manual: true,
        };
        match discovery.endpoints.iter_mut().find(|e| e.protocol == protocol) {
            Some(old) => *old = endpoint,
            None => discovery.endpoints.push(endpoint),
        }
        if base_url.is_empty() {
            base_url = url;
        }
    }
    if discovery.base_url.is_empty() {
        discovery.base_url = base_url.clone();
    }
    if let Some(models) = node.list("models")? {
        discovery.models = models;
    }
    Ok(Channel {
        id,
        name: node.required("name")?,
        enabled: node.flag("enabled")?.unwrap_or(true),
        preset,
        priority: node.number("priority", 0, "0 到 65535")?,
        weight: node.number("weight", 1, "0 到 65535")?,
        strategy: node.choice("strategy", "priority、weighted、least_used、least_inflight")?.unwrap_or_default(),
        sticky: node.flag("sticky")?.unwrap_or(true),
        proxy: proxy(node, secret)?,
        allow_private: node.flag("allow_private")?.unwrap_or(false),
        aliases: node.map("aliases")?,
        accounts: numbered(node.rows("account")?.iter().map(|a| account(a, secret)).collect::<Result<_, _>>()?),
        base_url,
        discovery,
        hidden: found.hidden,
    })
}

fn client(node: &Node<'_>) -> Result<ClientConfig, Problem> {
    node.known(&["id", "key", "models", "enabled", "role"])?;
    let id = node.required("id")?;
    if id.chars().count() > 64 || id.chars().any(char::is_control) {
        return Err(node.wrong("id", "客户端的 id 最长 64 个字，不能有换行"));
    }
    Ok(ClientConfig {
        id,
        key: node.text("key")?,
        models: node.list("models")?.unwrap_or_else(|| vec!["*".into()]),
        enabled: node.flag("enabled")?.unwrap_or(true),
        role: node.choice("role", "inference、detector")?.unwrap_or(Role::Inference),
    })
}

fn model(node: &Node<'_>, channels: &[Channel]) -> Result<ModelConfig, Problem> {
    node.known(&["name", "tier"])?;
    let mut tiers = Vec::new();
    for tier in node.rows("tier")? {
        tier.known(&["targets"])?;
        let mut targets = Vec::new();
        for target in tier.rows("targets")? {
            target.known(&["upstream", "model", "weight"])?;
            let upstream = target.number("upstream", 0u32, "1 到 4294967295")?;
            if !channels.iter().any(|c| c.id == upstream) {
                return Err(target.wrong("upstream", format!("没有编号为 {upstream} 的渠道")));
            }
            let weight = target.number("weight", 1, "0 到 65535")?;
            targets.push(ModelTarget { upstream, model: target.required("model")?, weight });
        }
        tiers.push(ModelTier { targets });
    }
    Ok(ModelConfig { name: node.required("name")?, tiers })
}

/// 解析并检查整份配置。时间和空间都是 O(文件字节数)。
pub(super) fn read(text: &str, cache: &Cache, secret: Lookup<'_>) -> Result<Config, Problem> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err(Problem::new("文件是空的"));
    }
    let doc = Document::parse(text).map_err(|e| Problem {
        line: e.span().map(|s| line_of(text, s.start)),
        message: format!("TOML 写法有误（{}）", e.message()),
    })?;
    let root = Node { text, table: doc.as_table(), span: None };
    root.known(&[
        "schema", "next_id", "language", "server", "window", "storage", "update", "client", "upstream", "model", "name", "feature",
    ])?;
    let schema = root.number("schema", 2u32, "0 到 4294967295")?;
    if schema != 2 {
        return Err(root.wrong("schema", format!("这个版本只认识 schema = 2，文件里是 {schema}")));
    }
    let mut config = Config { next_id: root.number("next_id", 1u32, "1 到 4294967295")?, ..Config::default() };
    let language = root.text("language")?;
    if !language.is_empty() {
        config.language = language;
    }
    if let Some(server) = root.child("server")? {
        server.known(&["listen", "allowed_hosts", "proxy", "replay_unknown"])?;
        let listen = server.text("listen")?;
        config.listen = if listen.is_empty() { DEFAULT_LISTEN.into() } else { listen };
        check_listen(&config.listen).map_err(|e| server.wrong("listen", e))?;
        config.allowed_hosts = server.list("allowed_hosts")?.unwrap_or_default();
        config.proxy = proxy(&server, secret)?;
        config.replay_unknown = server.flag("replay_unknown")?.unwrap_or(true);
    }
    if let Some(window) = root.child("window")? {
        window.known(&["close_to_tray"])?;
        config.close_to_tray = window.flag("close_to_tray")?.unwrap_or(false);
    }
    if let Some(update) = root.child("update")? {
        update.known(&["channel", "auto"])?;
        config.update.channel = match update.text("channel")?.as_str() {
            "" | "release" => UpdateChannel::Release,
            "prerelease" => UpdateChannel::Prerelease,
            _ => return Err(update.wrong("channel", "channel 只能是 release 或 prerelease")),
        };
        config.update.auto = update.flag("auto")?.unwrap_or(true);
    }
    if let Some(storage) = root.child("storage")? {
        storage.known(&["detail_days", "finding_days", "max_mb"])?;
        let usual = StorageConfig::default();
        config.storage = StorageConfig {
            detail_days: storage.positive("detail_days", usual.detail_days)?,
            finding_days: storage.positive("finding_days", usual.finding_days)?,
            max_mb: storage.positive("max_mb", usual.max_mb)?,
        };
    }
    let mut keys: BTreeMap<String, String> = BTreeMap::new();
    for node in root.rows("client")? {
        let client = client(&node)?;
        // 停用的不参与认人，启用时会再查。
        if let Some(Secret::ApiKey(key)) = client.enabled.then(|| secret(&client.key)).flatten()
            && let Some(other) = keys.insert(key, client.id.clone())
        {
            let message = format!("客户端 {other} 和 {} 的密钥相同，分不清请求是谁发的", client.id);
            return Err(node.wrong("key", message));
        }
        if config.clients.iter().any(|c| c.id == client.id) {
            return Err(node.wrong("id", format!("客户端 {} 重复了", client.id)));
        }
        config.clients.push(client);
    }
    let mut accounts = BTreeSet::new();
    for node in root.rows("upstream")? {
        let channel = upstream(&node, cache, secret)?;
        if config.channel(channel.id).is_some() {
            return Err(node.wrong("id", format!("渠道编号 {} 重复了", channel.id)));
        }
        if let Some(twice) = channel.accounts.iter().find(|a| !accounts.insert(a.id)) {
            let message = format!("账号编号 {} 重复了，所有渠道的账号编号都不能相同", twice.id);
            return Err(node.wrong("account", message));
        }
        config.channels.push(channel);
    }
    config.channels.sort_by_key(|c| c.priority);
    for node in root.rows("model")? {
        let model = model(&node, &config.channels)?;
        if config.models.iter().any(|m| m.name == model.name) {
            return Err(node.wrong("name", format!("模型 {} 重复了", model.name)));
        }
        config.models.push(model);
    }
    if let Some(all) = root.child("name")? {
        for (name, _) in all.table.iter() {
            let Some(node) = all.child(name)? else { continue };
            node.known(&["pattern", "enabled"])?;
            let pattern = Some(node.text("pattern")?).filter(|pattern| !pattern.is_empty());
            if let Some(pattern) = &pattern {
                names::compile(pattern).map_err(|why| node.wrong("pattern", why))?;
            }
            let enabled = node.flag("enabled")?.unwrap_or(true);
            config.names.insert(name.to_owned(), NameConfig { pattern, enabled });
        }
    }
    if let Some(features) = root.child("feature")? {
        for (id, _) in features.table.iter() {
            let Some(node) = features.child(id)? else { continue };
            let settings = node.table.iter().filter(|(k, _)| !matches!(*k, "enabled" | "use"));
            let source = node.text("use")?;
            if !matches!(source.as_str(), "" | "builtin" | "dll") {
                let message = format!("插件 {id} 的 use 不能是 {source}，可以写 builtin、dll，或去掉这一行");
                return Err(node.wrong("use", message));
            }
            let feature = FeatureConfig {
                enabled: node.flag("enabled")?,
                source,
                settings: settings.map(|(k, v)| (k.to_owned(), to_json(v))).collect(),
            };
            config.features.insert(id.to_owned(), feature);
        }
        let headers = HeaderRules::from_feature(config.features.get("ft-headers"));
        config.headers = headers.map_err(|e| features.wrong("ft-headers", e))?;
    }
    let used = config.channels.iter().map(|c| c.id).chain(accounts).max().unwrap_or(0);
    config.next_id = config.next_id.max(used.saturating_add(1));
    Ok(config)
}
