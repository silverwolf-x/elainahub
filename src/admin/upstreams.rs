//! 渠道：探测、新建、删除、重测。
use std::sync::Arc;

use hyper::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Failure, Outcome, accounts, hidden, state};
use crate::config::{Channel, EditError, Found, private_url};
use crate::discover::{self, Broken, discover, normalize};
use crate::ledger::Payer;
use crate::said::Said;
use crate::types::{AccountKind, Availability, Discovery, Endpoint, Fault, ImportReport, Origin, Protocol, Secret};
use crate::upstream::mask_proxy;
use crate::{App, oauth, proxy_for};

/// 只有登录账号的渠道没有可读的模型列表，给页面和测试用预设的 `login_names` 和唯一的官方接口。
/// 只用于显示和挑测试模型，选路仍看 `channel.discovery`，没列出的官方模型照样能请求。
pub(super) fn shown(channel: &Channel) -> Discovery {
    let mut discovery = channel.discovery.clone();
    if !discovery.models.is_empty() || channel.accounts.iter().any(|a| a.kind == AccountKind::ApiKey) {
        return discovery;
    }
    let protocol = match channel.accounts.first().map(|a| a.kind) {
        Some(AccountKind::Codex) => Protocol::Responses,
        Some(AccountKind::Claude) => Protocol::Messages,
        Some(AccountKind::ClientLogin) if channel.preset == "anthropic" => Protocol::Messages,
        Some(AccountKind::ClientLogin) => Protocol::Responses,
        _ => return discovery,
    };
    let preset = discover::preset(if protocol == Protocol::Responses { "codex" } else { "anthropic" });
    discovery.models = preset.map(|p| p.login_names.clone()).unwrap_or_default();
    if let Some(prefix) = oauth::official(AccountKind::ClientLogin, protocol) {
        discovery.endpoints = vec![Endpoint {
            protocol,
            status: Availability::Yes,
            prefix: prefix.to_string(),
            reason: Said::new("detect.login_fixed"),
            manual: false,
        }];
    }
    discovery
}

/// 探测用哪个账号的密钥：指定的，否则第一个启用的 API 密钥账号。
pub(crate) fn usable_key(app: &App, channel: &Channel, account: Option<u32>) -> Option<(u32, String)> {
    let mut accounts: Vec<_> = channel.accounts.iter().filter(|a| account.map_or(a.enabled, |id| a.id == id)).collect();
    accounts.sort_by_key(|a| a.priority);
    accounts.into_iter().find_map(|a| match app.secrets.resolve(&a.secret)? {
        Secret::ApiKey(key) => Some((a.id, key)),
        Secret::OAuth(_) => None,
    })
}

async fn probe(
    payer: &Payer<'_>,
    proxy: &str,
    private: bool,
    base_url: &str,
    key: &str,
    old: Option<&Discovery>,
    early: Option<&(dyn Fn(Discovery) + Send + Sync)>,
) -> Result<Discovery, Broken> {
    let client = payer.app.upstreams.client(proxy, private);
    let client = client.map_err(|why| Broken::fixed(Fault::Proxy(mask_proxy(proxy)), why))?;
    // 这把密钥可能还没有保存，全局的遮盖认不出它。
    let hide = |broken: Broken| Broken { why: payer.app.secrets.mask_said(broken.why, &[key.to_owned()]), ..broken };
    discover(payer, &client, base_url, key, old, early).await.map_err(hide)
}

/// 按渠道自己的地址和代理探测，用这个账号的密钥。结果还没有保存。
pub(crate) async fn discover_channel(
    app: &Arc<App>,
    channel: &Channel,
    (account, key): (u32, &str),
    early: Option<&(dyn Fn(Discovery) + Send + Sync)>,
) -> Result<Found, Broken> {
    let config = app.config();
    let payer = Payer::of(app, Origin::Probe, channel, account);
    let proxy = proxy_for(&config, channel, "");
    // 原来探测到过什么：这次半途失败时不能冲掉它。手写的模型不算。
    let old = app.file().found(channel.id).filter(|f| f.from == channel.base_url).and_then(|f| f.discovery.clone());
    let discovery = probe(&payer, proxy, channel.allow_private, &channel.base_url, key, old.as_ref(), early).await?;
    Ok(Found {
        from: channel.base_url.clone(),
        discovery: Some(discovery),
        partial: false,
        hidden: channel.hidden.clone(),
    })
}

#[derive(Deserialize)]
pub(super) struct Address {
    id: Option<u32>,
    base_url: Option<String>,
    key: Option<String>,
    #[serde(default)]
    proxy: String,
    #[serde(default)]
    allow_private: bool,
}

/// 新建渠道前先看看这个地址能做什么。
pub(super) async fn discover_address(app: &Arc<App>, ask: Address) -> Outcome {
    let config = app.config();
    let given = ask.key.map(|k| accounts::real_key(app, k.trim())).transpose().map_err(Failure::bad)?;
    let (base_url, found, proxy, private, payer) = match ask.id {
        Some(id) => {
            let channel = config.channel(id).ok_or_else(|| Failure::missing("error.channel_missing"))?;
            let found = given.map(|key| (0, key)).or_else(|| usable_key(app, channel, None));
            let payer = Payer::of(app, Origin::Probe, channel, found.as_ref().map_or(0, |(id, _)| *id));
            let base_url = ask.base_url.unwrap_or_else(|| channel.base_url.clone());
            (base_url, found, proxy_for(&config, channel, &ask.proxy), channel.allow_private, payer)
        }
        None => {
            let base_url = ask.base_url.ok_or_else(|| Failure::bad(Said::new("error.address_missing")))?;
            let (base_url, host) = normalize(&base_url).map_err(Failure::upstream)?;
            let private = private_url(&base_url);
            let payer = Payer { app, origin: Origin::Probe, channel: (0, host.into()), account: (0, "".into()) };
            let proxy = if ask.proxy.is_empty() { config.proxy.as_str() } else { ask.proxy.as_str() };
            (base_url, given.map(|key| (0, key)), proxy, private, payer)
        }
    };
    let (_, key) = found.filter(|(_, key)| !key.is_empty()).ok_or_else(|| Failure::bad(Said::new("error.key_missing")))?;
    let found =
        probe(&payer, proxy, private || ask.allow_private, &base_url, &key, None, None).await.map_err(Failure::upstream)?;
    Ok(json!(found))
}

/// 官方预设有哪几种登录方式。
pub(super) fn logins(preset: &str) -> &'static [&'static str] {
    match preset {
        "anthropic" => &["oauth", "api_key", "setup_token", "client"],
        "openai" => &["oauth", "api_key", "client"],
        "codex" => &["oauth", "client"],
        _ => &["api_key"],
    }
}

/// 密钥和登录方式对不对得上。时间 O(文字长)。
fn check_keys(login: &str, fields: &Map<String, Value>) -> Result<(), Failure> {
    let keys = ["key", "keys"].iter().filter_map(|name| fields.get(*name)?.as_str()).collect::<Vec<_>>().join("\n");
    let mut lines = keys.lines().map(str::trim).filter(|line| !line.is_empty()).peekable();
    let needs_keys = matches!(login, "api_key" | "setup_token");
    if needs_keys && lines.peek().is_none() {
        return Err(Failure::bad(Said::new("error.key_missing")));
    }
    if !needs_keys && lines.peek().is_some() {
        return Err(Failure::bad(Said::new("error.key_unneeded")));
    }
    if login == "setup_token" && lines.any(|line| !line.starts_with("sk-ant-oat")) {
        return Err(Failure::bad(Said::new("error.setup_token_invalid")));
    }
    if login == "api_key" && lines.any(|line| line.starts_with("sk-ant-oat")) {
        return Err(Failure::bad(Said::new("error.setup_token_given")));
    }
    Ok(())
}

/// `POST /api/upstreams`。带 `login` 时按预设一次建好渠道和账号，没建成账号就不留渠道。
/// `oauth` 的账号在网页上登录完才出现，回答里的 `login` 和 `upstreams/{id}/login` 的回答一样。
pub(super) async fn create(app: &Arc<App>, mut fields: Map<String, Value>) -> Outcome {
    let Some(login) = fields.remove("login") else { return add(app, fields) };
    let login = login.as_str().unwrap_or_default().to_owned();
    // 接口里叫 preset，配置文件里这个键叫 channel。
    let id = fields.remove("preset").as_ref().and_then(Value::as_str).unwrap_or_default().to_owned();
    let preset = discover::preset(&id).ok_or_else(|| Failure::bad(Said::new("error.preset_missing")))?;
    let language = app.config().language.clone();
    let name = preset.name_in(&language);
    if !logins(&id).contains(&login.as_str()) {
        return Err(Failure::bad(Said::new("error.login_unsupported").with("name", name)));
    }
    check_keys(&login, &fields)?;
    fields.insert("channel".into(), id.as_str().into());
    fields.entry("name").or_insert_with(|| name.into());
    fields.entry("base_url").or_insert_with(|| preset.base_url.as_str().into());
    let mut made = add(app, fields)?;
    let channel =
        made["id"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| Failure::bad(Said::new("error.channel_unmade")))?;
    let finished = match login.as_str() {
        "client" => {
            let new = accounts::NewAccounts {
                keys: String::new(),
                kind: Some(AccountKind::ClientLogin),
                label: String::new(),
            };
            accounts::add(app, channel, new).map(|report| made["accounts"] = report)
        }
        "oauth" => {
            let kind = if id == "anthropic" { AccountKind::Claude } else { AccountKind::Codex };
            let started = accounts::login(app, channel, accounts::Login { kind }).await;
            started.map(|status| made["login"] = status)
        }
        _ if made["accounts"]["added"].as_array().is_some_and(|added| !added.is_empty()) => Ok(()),
        _ => Err(Failure::bad(
            Said::deserialize(&made["accounts"]["rejected"][0][1])
                .unwrap_or_else(|_| Said::new("error.no_usable_key")),
        )),
    };
    if let Err(why) = finished {
        delete(app, channel)?;
        return Err(why);
    }
    Ok(made)
}

/// 正文是 `[[upstream]]` 的字段，另加 `keys`（每行一把）和 `discovery`（探测结果，没有就在后台探测）。
pub(super) fn add(app: &Arc<App>, mut fields: Map<String, Value>) -> Outcome {
    let text = |value: Option<Value>| match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text),
        Some(_) => Err(Failure::bad(Said::new("error.not_text"))),
    };
    let keys = [text(fields.remove("key"))?, text(fields.remove("keys"))?];
    let keys = keys.into_iter().filter(|k| !k.is_empty()).collect::<Vec<_>>().join("\n");
    let discovery: Option<Discovery> = fields
        .remove("discovery")
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| Failure::bad(Said::new("error.param_invalid").with("name", "discovery").with("detail", e.to_string())))?;
    let mut base_url = text(fields.get("base_url").cloned())?.trim().to_owned();
    if base_url.is_empty() && !fields.contains_key("endpoints") && !fields.contains_key("channel") {
        return Err(Failure::bad(Said::new("error.address_missing")));
    }
    if fields.contains_key("account") || fields.contains_key("id") {
        return Err(Failure::bad(Said::new("error.id_given")));
    }
    if !base_url.is_empty() {
        // 没写名字就用主机名，和页面一样。地址写错由后面的配置检查说明。
        if let Ok((tidied, host)) = normalize(&base_url) {
            base_url = tidied;
            let short = host.strip_prefix("api.").or_else(|| host.strip_prefix("www.")).unwrap_or(&host);
            fields.entry("name").or_insert_with(|| short.into());
        }
        fields.insert("base_url".into(), base_url.as_str().into());
        // 用户自己填的内网地址，等于已经允许。
        if private_url(&base_url) && !fields.contains_key("allow_private") {
            fields.insert("allow_private".into(), true.into());
        }
    }
    let mut report = ImportReport::default();
    let id = app.update(None, |draft| {
        let id = draft.new_id();
        draft.set(&["upstream", &id.to_string()], &Value::Object(fields))?;
        accounts::paste(app, draft, id, &keys, &mut report)?;
        if discovery.is_some() {
            draft.cache.insert(id, Found { from: base_url, discovery, ..Found::default() });
        }
        Ok(id)
    })?;
    app.warm();
    Ok(json!({ "id": id, "accounts": report }))
}

pub(super) fn delete(app: &Arc<App>, id: u32) -> Outcome {
    let config = app.config();
    let users = config.models.iter().filter(|m| m.targets.iter().any(|t| t.upstream == id));
    let users: Vec<&str> = users.map(|m| m.name.as_str()).collect();
    if !users.is_empty() {
        return Err(Failure::new(
            StatusCode::CONFLICT,
            "in_use",
            Said::new("error.channel_in_use").with("models", users),
        ));
    }
    app.update(None, |draft| {
        let missing = || EditError::Missing(Said::new("error.channel_missing"));
        draft.now.channel(id).ok_or_else(missing)?;
        draft.set(&["upstream", &id.to_string()], &Value::Null)
    })?;
    app.warm();
    Ok(json!({}))
}

#[derive(Deserialize)]
pub(super) struct Again {
    /// 只重测隐藏提示词，不重新探测端点。
    #[serde(default)]
    hidden_only: bool,
    account: Option<u32>,
    model: Option<String>,
}

/// 重新探测，再测一次隐藏提示词。探测本身失败时什么都不改。
pub(super) async fn rediscover(app: &Arc<App>, id: u32, again: Again) -> Outcome {
    let config = app.config();
    let old = config.channel(id).ok_or_else(|| Failure::missing("error.channel_missing"))?;
    let found_key = usable_key(app, old, again.account);
    // 登录账号没有可探测的地址和列表（见 `shown`），只在能发请求时测隐藏提示词。
    let login = || {
        let mut enabled = old.accounts.iter().filter(|a| again.account.map_or(a.enabled, |id| a.id == id));
        enabled.find(|a| a.kind != AccountKind::ApiKey).map(|a| (a.id, a.kind))
    };
    let (account, key) = match found_key {
        Some((account, key)) => (account, Some(key)),
        None => {
            let (account, kind) = login().ok_or_else(|| Failure::bad(Said::new("error.no_key_account")))?;
            if kind == AccountKind::ClientLogin {
                return Ok(json!(state::channel(app, old)));
            }
            (account, None)
        }
    };
    let mut channel = old.clone();
    if let Some(key) = key.filter(|_| !again.hidden_only && !channel.base_url.is_empty()) {
        let found = discover_channel(app, &channel, (account, &key), None).await.map_err(Failure::upstream)?;
        app.update(None, |draft| {
            draft.cache.insert(id, found);
            Ok(())
        })?;
        // 检测通了，之前查余额留下的错就过时了；丢掉后几秒内重新查。和自动检测一样。
        app.pool.forget_balance(id, true);
        app.warm();
        let config = app.config();
        channel = config.channel(id).ok_or_else(|| Failure::missing("error.channel_missing"))?.clone();
    }
    if let Some(model) = again.model.or_else(|| hidden::default_model(&channel, account)) {
        let measured = hidden::measure(app, &channel, account, &model).await;
        let measured = measured.map_err(|why| app.secrets.mask_said(why, &[]));
        app.update(None, |draft| {
            let entry = draft.cache.entry(id).or_default();
            if let (Ok((tokens, _)), Some(discovery)) = (&measured, &mut entry.discovery) {
                discovery.hidden_tokens = tokens.filter(|n| *n > hidden::THRESHOLD);
            }
            hidden::note(&mut entry.hidden, account, &model, measured);
            Ok(())
        })?;
    }
    let config = app.config();
    let channel = config.channel(id).ok_or_else(|| Failure::missing("error.channel_missing"))?;
    Ok(json!(state::channel(app, channel)))
}
