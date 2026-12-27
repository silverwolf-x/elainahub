//! 渠道：探测、新建、删除、重测。
use std::sync::Arc;

use hyper::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Failure, Outcome, accounts, hidden, state};
use crate::config::{Channel, Config, EditError, Found, private_url};
use crate::discover::{discover, normalize};
use crate::ledger::Payer;
use crate::types::{Discovery, ImportReport, Origin, Secret};
use crate::{App, mask, proxy_for};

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
) -> Result<Discovery, String> {
    let client = payer.app.upstreams.client(proxy, private)?;
    // 这把密钥可能还没有保存，全局的遮盖认不出它。
    let hide = |text: String| mask::mask(text, std::iter::once(key));
    discover(payer, &client, base_url, key).await.map_err(hide)
}

/// 按渠道自己的地址和代理探测，用这个账号的密钥。结果还没有保存。
pub(crate) async fn discover_channel(
    app: &Arc<App>,
    channel: &Channel,
    (account, key): (u32, &str),
) -> Result<Found, String> {
    let config = app.config();
    let payer = Payer::of(app, Origin::Probe, channel, account);
    let proxy = proxy_for(&config, channel, "");
    let discovery = probe(&payer, proxy, channel.allow_private, &channel.base_url, key).await?;
    Ok(Found { from: channel.base_url.clone(), discovery: Some(discovery), hidden: channel.hidden.clone() })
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
            let channel = config.channel(id).ok_or_else(|| Failure::missing("渠道"))?;
            let found = given.map(|key| (0, key)).or_else(|| usable_key(app, channel, None));
            let payer = Payer::of(app, Origin::Probe, channel, found.as_ref().map_or(0, |(id, _)| *id));
            let base_url = ask.base_url.unwrap_or_else(|| channel.base_url.clone());
            (base_url, found, proxy_for(&config, channel, &ask.proxy), channel.allow_private, payer)
        }
        None => {
            let base_url = ask.base_url.ok_or_else(|| Failure::bad("缺少地址"))?;
            let private = private_url(&base_url);
            let (_, host) = normalize(&base_url).map_err(Failure::upstream)?;
            let payer = Payer {
                app,
                origin: Origin::Probe,
                channel: (0, host.into()),
                account: (0, "".into()),
                price_permille: 1000,
            };
            let proxy = if ask.proxy.is_empty() { config.proxy.as_str() } else { ask.proxy.as_str() };
            (base_url, given.map(|key| (0, key)), proxy, private, payer)
        }
    };
    let (_, key) = found.filter(|(_, key)| !key.is_empty()).ok_or_else(|| Failure::bad("缺少密钥"))?;
    let found = probe(&payer, proxy, private || ask.allow_private, &base_url, &key).await.map_err(Failure::upstream)?;
    Ok(json!(found))
}

/// 新渠道排在最后一层。
fn last_priority(config: &Config) -> u16 {
    config.channels.iter().map(|c| c.priority).max().map_or(0, |p| p.saturating_add(1))
}

/// 正文是 `[[upstream]]` 的字段，另加 `keys`（每行一把）和 `discovery`（探测结果，没有就在后台探测）。
pub(super) fn add(app: &Arc<App>, mut fields: Map<String, Value>) -> Outcome {
    let text = |value: Option<Value>| match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text),
        Some(_) => Err(Failure::bad("key、keys 和 base_url 要写成文字")),
    };
    let keys = [text(fields.remove("key"))?, text(fields.remove("keys"))?];
    let keys = keys.into_iter().filter(|k| !k.is_empty()).collect::<Vec<_>>().join("\n");
    let discovery: Option<Discovery> = fields
        .remove("discovery")
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| Failure::bad(format!("discovery 无效：{e}")))?;
    let base_url = text(fields.get("base_url").cloned())?.trim().to_owned();
    if base_url.is_empty() && !fields.contains_key("endpoints") && !fields.contains_key("channel") {
        return Err(Failure::bad("缺少地址"));
    }
    if fields.contains_key("account") || fields.contains_key("id") {
        return Err(Failure::bad("编号由网关分配，账号用 keys 添加"));
    }
    if !base_url.is_empty() {
        fields.insert("base_url".into(), base_url.as_str().into());
        // 用户自己填的内网地址，等于已经允许。
        if private_url(&base_url) && !fields.contains_key("allow_private") {
            fields.insert("allow_private".into(), true.into());
        }
    }
    let mut report = ImportReport::default();
    let id = app.update(None, |draft| {
        let id = draft.new_id();
        fields.entry("priority").or_insert_with(|| last_priority(&draft.now).into());
        draft.set(&["upstream", &id.to_string()], &Value::Object(fields))?;
        accounts::paste(app, draft, id, &keys, &mut report)?;
        if discovery.is_some() {
            draft.cache.insert(id, Found { from: base_url, discovery, hidden: Vec::new() });
        }
        Ok(id)
    })?;
    app.warm();
    Ok(json!({ "id": id, "accounts": report }))
}

pub(super) fn delete(app: &Arc<App>, id: u32) -> Outcome {
    let config = app.config();
    let users = config.models.iter().filter(|m| m.tiers.iter().any(|t| t.targets.iter().any(|t| t.upstream == id)));
    let users: Vec<&str> = users.map(|m| m.name.as_str()).collect();
    if !users.is_empty() {
        return Err(Failure::new(
            StatusCode::CONFLICT,
            "in_use",
            format!("这些模型还在用这个渠道，先改它们：{}", users.join("、")),
            format!("These models still use the channel: {}", users.join(", ")),
        ));
    }
    app.update(None, |draft| {
        let missing = || EditError::Missing("渠道不存在".into());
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
    let old = config.channel(id).ok_or_else(|| Failure::missing("渠道"))?;
    let no_key = || Failure::bad("这个渠道没有可用的 API 密钥账号");
    let (account, key) = usable_key(app, old, again.account).ok_or_else(no_key)?;
    let mut channel = old.clone();
    if !again.hidden_only && !channel.base_url.is_empty() {
        let found = discover_channel(app, &channel, (account, &key)).await.map_err(Failure::upstream)?;
        app.update(None, |draft| {
            draft.cache.insert(id, found);
            Ok(())
        })?;
        app.warm();
        let config = app.config();
        channel = config.channel(id).ok_or_else(|| Failure::missing("渠道"))?.clone();
    }
    if let Some(model) = again.model.or_else(|| hidden::default_model(&channel, account)) {
        let measured = hidden::measure(app, &channel, account, &model).await;
        let measured = measured.map_err(|why| app.secrets.mask(why));
        app.update(None, |draft| {
            let entry = draft.cache.entry(id).or_default();
            if let (Ok(tokens), Some(discovery)) = (&measured, &mut entry.discovery) {
                discovery.hidden_tokens = tokens.filter(|n| *n > hidden::THRESHOLD);
            }
            hidden::note(&mut entry.hidden, account, &model, measured);
            Ok(())
        })?;
    }
    let config = app.config();
    let channel = config.channel(id).ok_or_else(|| Failure::missing("渠道"))?;
    Ok(json!(state::channel(app, channel)))
}
