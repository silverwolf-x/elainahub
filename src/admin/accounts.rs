//! 账号：粘贴密钥、导入、登录、删除和单个操作。
use std::collections::HashMap;
use std::sync::Arc;

use hyper::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, Outcome};
use crate::accounts::{Place, header_value};
use crate::config::{Config, Draft, EditError};
use crate::import::{parse_import, read_local};
use crate::oauth::{self, OnLogin};
use crate::said::Said;
use crate::secrets::Secrets;
use crate::types::{AccountKind, ImportReport, OAuthTokens, Secret};
use crate::{App, discover, now_ms, proxy_for};

/// 一次最多导入多少个。
const MAX_IMPORT: usize = 1000;
/// 导入时同时刷新几个过期的令牌。
const REFRESH_AT_ONCE: usize = 4;

fn exists(config: &Config, channel: u32) -> Result<(), EditError> {
    config.channel(channel).map(|_| ()).ok_or_else(|| EditError::Missing(Said::new("error.channel_missing")))
}

/// 这个渠道已有的 API 密钥，和它们的账号编号。
fn known_keys(config: &Config, secrets: &Secrets, channel: u32) -> HashMap<String, u32> {
    let accounts = config.channel(channel).map(|c| c.accounts.as_slice()).unwrap_or_default();
    let key = |reference: &str| match secrets.resolve(reference) {
        Some(Secret::ApiKey(key)) => Some(key),
        _ => None,
    };
    accounts.iter().filter_map(|a| Some((key(&a.secret)?, a.id))).collect()
}

/// `env:变量` 是引用环境变量，换成它现在的值。别的就是密钥本身。
pub(super) fn real_key(app: &App, key: &str) -> Result<String, String> {
    let Some(name) = key.strip_prefix("env:") else { return Ok(key.to_owned()) };
    match app.secrets.resolve(key) {
        Some(Secret::ApiKey(value)) => Ok(value),
        _ => Err(format!("没有名叫 {name} 的环境变量，或者它是空的")),
    }
}

/// 一把新密钥有没有问题。
fn problem(key: &str, value: &str) -> Option<String> {
    let odd = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’');
    if key.is_empty() {
        Some("这一行没有密钥".into())
    } else if key.starts_with("secret:") {
        Some("密钥不能以 secret: 开头".into())
    } else if value.contains(odd) {
        Some("密钥里有空格或引号，多半是多复制了别的文字".into())
    } else {
        header_value(value).err()
    }
}

/// 官方渠道是哪一家。别的渠道（中转、本地）返回空，密钥的样子不做限制。
fn family(config: &Config, channel: u32) -> &'static str {
    let Some(channel) = config.channel(channel) else { return "" };
    ["anthropic", "openai", "codex"]
        .into_iter()
        .find(|id| {
            let official = discover::preset(id).map(|p| p.base_url.as_str());
            channel.preset == *id || official.is_some_and(|url| channel.base_url.starts_with(url))
        })
        .unwrap_or_default()
}

/// 按前缀认出粘贴的是什么。`true` 是 Claude 的长期令牌。认错家、少粘一截在这里说明。
/// 前缀和长度没有官方文档，长度下限 80 是按常见长度（约 108）留的余量。
fn recognize(family: &str, value: &str) -> Result<bool, String> {
    let anthropic = value.starts_with("sk-ant-");
    let openai = value.starts_with("sk-proj-") || value.starts_with("sk-svcacct-");
    match family {
        "anthropic" if openai => Err("这是 OpenAI 的密钥，请加到 OpenAI 渠道".into()),
        "openai" | "codex" if anthropic => Err("这是 Anthropic 的密钥，请加到 Anthropic 渠道".into()),
        "codex" => Err("这个渠道只收 ChatGPT 账号登录，API key 请加到 OpenAI 渠道".into()),
        "anthropic" if value.starts_with("sk-ant-ort") => {
            Err("这是刷新令牌，单独用不了。请用账号登录，或粘贴 claude setup-token 生成的令牌".into())
        }
        "anthropic" if anthropic && value.len() < 80 => Err("这串太短，多半少粘了一截".into()),
        "anthropic" => Ok(value.starts_with("sk-ant-oat")),
        _ => Ok(false),
    }
}

/// 每行一把密钥，可以写成 `密钥,名称`。空行跳过，重复和写错的逐条说明。时间 O(行数 × 账号数)。
pub(super) fn paste(
    app: &App,
    draft: &mut Draft,
    channel: u32,
    text: &str,
    report: &mut ImportReport,
) -> Result<(), EditError> {
    let mut known = known_keys(&draft.now, &app.secrets, channel);
    let family = family(&draft.now, channel);
    for (line, text) in (1u32..).zip(text.lines()) {
        let text = text.trim();
        if text.is_empty() {
            report.blank += 1;
            continue;
        }
        let (key, label) = text.split_once([',', '，', '\t']).map_or((text, ""), |(k, l)| (k.trim(), l.trim()));
        let checked = real_key(app, key).and_then(|value| match (problem(key, &value), known.get(&value)) {
            (Some(problem), _) => Err(problem),
            (None, Some(id)) => Err(format!("这把密钥已经有了，是账号 {id}")),
            _ if report.added.len() >= MAX_IMPORT => Err(format!("一次最多添加 {MAX_IMPORT} 个")),
            _ => Ok(value),
        });
        let checked = checked.and_then(|value| Ok((recognize(family, &value)?, value)));
        let (setup_token, value) = match checked {
            Ok(found) => found,
            Err(problem) => {
                report.rejected.push((line, problem));
                continue;
            }
        };
        let id = if setup_token {
            match put_setup_token(app, draft, channel, label, &value)? {
                Ok(id) => id,
                Err(problem) => {
                    report.rejected.push((line, problem));
                    continue;
                }
            }
        } else {
            let id = draft.new_id();
            put_key(draft, channel, id, label, key)?;
            id
        };
        known.insert(value, id);
        if let Some(name) = key.strip_prefix("env:") {
            report.notes.push((id, format!("第 {line} 行存的是对环境变量 {name} 的引用，用的是它的值")));
        }
        report.added.push(id);
    }
    Ok(())
}

/// 新账号。写进配置的明文在保存时会换成引用。
fn put_key(draft: &mut Draft, channel: u32, id: u32, label: &str, key: &str) -> Result<(), EditError> {
    let label = label.to_owned();
    let account = json!({ "label": label, "kind": "api_key", "secret": key });
    draft.set(&["upstream", &channel.to_string(), "account", &id.to_string()], &account)
}

/// Claude 的长期令牌存成没有刷新令牌、不会到期的 Claude 账号。
fn put_setup_token(
    app: &App,
    draft: &mut Draft,
    channel: u32,
    label: &str,
    token: &str,
) -> Result<Result<u32, String>, EditError> {
    let secret = Secret::OAuth(OAuthTokens {
        access: token.to_owned(),
        refresh: String::new(),
        expires_at_ms: 0,
        subject: String::new(),
        email: String::new(),
        plan: "setup-token".into(),
        origin: oauth::origin(token),
    });
    if let Place::Keep(id) | Place::Update(id) = app.pool.place(channel, &secret) {
        return Ok(Err(format!("这个令牌已经有了，是账号 {id}")));
    }
    let id = draft.new_id();
    let label = label.to_owned();
    let name = format!("account.{id}");
    let account = json!({ "label": label, "kind": "claude", "secret": format!("secret:{name}") });
    draft.set(&["upstream", &channel.to_string(), "account", &id.to_string()], &account)?;
    draft.keep(name, secret);
    Ok(Ok(id))
}

#[derive(Deserialize)]
pub(super) struct NewAccounts {
    #[serde(default)]
    pub(super) keys: String,
    /// 只接受 `client_login`：用客户端自带的登录，网关不保存凭据。
    pub(super) kind: Option<AccountKind>,
    #[serde(default)]
    pub(super) label: String,
}

pub(super) fn add(app: &Arc<App>, channel: u32, new: NewAccounts) -> Outcome {
    let mut report = ImportReport::default();
    app.update(None, |draft| {
        exists(&draft.now, channel)?;
        match new.kind {
            None | Some(AccountKind::ApiKey) => paste(app, draft, channel, &new.keys, &mut report),
            Some(AccountKind::ClientLogin) => {
                let id = draft.new_id();
                let label = if new.label.is_empty() { "客户端自带登录" } else { new.label.as_str() };
                report.added.push(id);
                draft.set(
                    &["upstream", &channel.to_string(), "account", &id.to_string()],
                    &json!({ "label": label, "kind": "client_login" }),
                )
            }
            Some(AccountKind::Codex | AccountKind::Claude) => {
                Err(EditError::Invalid("登录账号请用登录或导入添加".into()))
            }
        }
    })?;
    app.warm();
    Ok(json!(report))
}

/// 放进一个导入或登录得到的账号。同一个人的登录已存在时只换令牌，名称、优先级和统计都留着。
/// `seen` 是这一批里已经放好的：登录的身份（文件里没写就用刷新令牌）或 API 密钥，和账号编号。
fn place(
    app: &App,
    draft: &mut Draft,
    channel: u32,
    (kind, secret): (AccountKind, Secret),
    seen: &mut HashMap<String, u32>,
    report: &mut ImportReport,
) -> Result<(), EditError> {
    let tokens = match secret {
        Secret::ApiKey(key) => {
            let known = known_keys(&draft.now, &app.secrets, channel);
            if let Some(id) = known.get(&key).or_else(|| seen.get(&key)) {
                report.updated.push(*id);
                return Ok(());
            }
            let id = draft.new_id();
            put_key(draft, channel, id, "", &key)?;
            seen.insert(key, id);
            report.added.push(id);
            return Ok(());
        }
        Secret::OAuth(tokens) => tokens,
    };
    let own = [&tokens.subject, &tokens.refresh, &tokens.access].into_iter().find(|s| !s.is_empty());
    // 团队里的几个人共用一个账号编号，靠邮箱区分。
    let who = format!("{kind:?} {} {}", own.map_or("", String::as_str), tokens.email.to_lowercase());
    let now = draft.now.clone();
    if let Some(id) = seen.get(&who) {
        let old = now.account(*id).and_then(|(_, a)| a.secret.strip_prefix("secret:"));
        draft.keep(old.map_or_else(|| format!("account.{id}"), str::to_owned), Secret::OAuth(tokens));
        report.notes.push((*id, "同一个登录在这次导入里不止一份，只留一个账号".into()));
        return Ok(());
    }
    let found = app.pool.place(channel, &Secret::OAuth(tokens.clone()));
    if let Place::Keep(id) = found {
        seen.insert(who, id);
        report.updated.push(id);
        return Ok(());
    }
    let old = match found {
        Place::Update(id) => now.account(id),
        _ => None,
    };
    if let Some((owner, account)) = old
        && let Some(name) = account.secret.strip_prefix("secret:")
    {
        seen.insert(who, account.id);
        draft.keep(name.to_owned(), Secret::OAuth(tokens));
        report.updated.push(account.id);
        if owner.id != channel {
            report.notes.push((account.id, format!("这个登录已在渠道「{}」里，更新了那边的令牌", owner.name)));
        }
        return Ok(());
    }
    let id = draft.new_id();
    let label = tokens.email.clone();
    let name = format!("account.{id}");
    let account = json!({ "label": label, "kind": kind, "secret": format!("secret:{name}") });
    draft.set(&["upstream", &channel.to_string(), "account", &id.to_string()], &account)?;
    seen.insert(who, id);
    draft.keep(name, Secret::OAuth(tokens));
    report.added.push(id);
    Ok(())
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Texts {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
pub(super) struct Import {
    content: Option<Texts>,
    local: Option<AccountKind>,
}

pub(super) async fn import(app: &Arc<App>, channel: u32, from: Import) -> Outcome {
    exists(&app.config(), channel)?;
    let texts = match (from.content, from.local) {
        (Some(Texts::One(text)), None) => vec![text],
        (Some(Texts::Many(all)), None) => all,
        // 只有用户点了按钮才会走到这里。
        (None, Some(kind)) => vec![read_local(kind).map_err(Failure::bad)?],
        _ => return Err(Failure::bad(Said::new("error.import_source"))),
    };
    let parsed: Vec<_> = texts.iter().flat_map(|text| parse_import(text)).collect();
    if parsed.len() > MAX_IMPORT {
        return Err(Failure::bad(Said::new("error.import_count").with("max", MAX_IMPORT).with("n", parsed.len())));
    }
    let mut report = ImportReport::default();
    app.update(None, |draft| {
        exists(&draft.now, channel)?;
        let mut seen = HashMap::new();
        for (at, item) in (1u32..).zip(parsed) {
            match item {
                Ok((_, Secret::ApiKey(key))) if key.starts_with("env:") || problem(&key, &key).is_some() => {
                    let why = problem(&key, &key);
                    report.rejected.push((at, why.unwrap_or_else(|| "导入的文件里不能引用环境变量".into())));
                }
                Ok(account) => place(app, draft, channel, account, &mut seen, &mut report)?,
                Err(why) => report.rejected.push((at, why)),
            }
        }
        Ok(())
    })?;
    let config = app.config();
    let ids: Vec<u32> = report.added.iter().chain(&report.updated).copied().collect();
    let expired = |id: &u32| {
        let secret = config.account(*id).and_then(|(_, a)| app.secrets.resolve(&a.secret));
        matches!(secret, Some(Secret::OAuth(t)) if t.expires_at_ms <= now_ms())
    };
    let ids: Vec<u32> = ids.into_iter().filter(expired).collect();
    // 一个个刷新，账号多时页面要等很久。
    for batch in ids.chunks(REFRESH_AT_ONCE) {
        let running: Vec<_> = batch
            .iter()
            .map(|&id| {
                let app = app.clone();
                (id, tokio::spawn(async move { app.pool.refresh(id).await }))
            })
            .collect();
        for (id, task) in running {
            let done = task.await.unwrap_or_else(|e| Err(format!("刷新任务异常退出：{e}")));
            if let Err(why) = done {
                report.notes.push((id, format!("令牌已过期，刷新没有成功：{why}")));
            }
        }
    }
    app.warm();
    Ok(json!(report))
}

#[derive(Deserialize)]
pub(super) struct Login {
    pub(super) kind: AccountKind,
}

pub(super) async fn login(app: &Arc<App>, channel: u32, login: Login) -> Outcome {
    let config = app.config();
    let owner = config.channel(channel).ok_or_else(|| Failure::missing("error.channel_missing"))?;
    let kind = login.kind;
    if !matches!(kind, AccountKind::Codex | AccountKind::Claude) {
        return Err(Failure::bad(Said::new("error.login_kind")));
    }
    // 登录流程由 App 持有，这里只能弱引用，否则互相引用谁也释放不了。
    let weak = Arc::downgrade(app);
    let done: OnLogin = Box::new(move |secret| {
        let app = weak.upgrade().ok_or("程序正在退出")?;
        let mut report = ImportReport::default();
        app.update(None, |draft| {
            exists(&draft.now, channel)?;
            place(&app, draft, channel, (kind, secret), &mut HashMap::new(), &mut report)
        })
        .map_err(|e| e.to_string())?;
        let id = report.added.iter().chain(&report.updated).copied().next().ok_or("账号没有保存")?;
        tokio::spawn(async move {
            // 查不到额度不影响使用，原因放在横幅里。
            let code = format!("usage.{id}");
            match app.pool.usage(id).await {
                Ok(()) => app.notices.clear(&code),
                Err(why) => app.notices.raise(
                    "info",
                    &code,
                    Said::new("notice.usage_unread").with("id", id).with("detail", why),
                ),
            }
        });
        Ok(id)
    });
    let proxy = proxy_for(&config, owner, "");
    let (ticket, status) = app.logins.start(kind, &app.upstreams, proxy, done).await.map_err(login_failed)?;
    let mut body = json!(status);
    body["ticket"] = ticket.into();
    Ok(body)
}

fn login_failed(why: String) -> Failure {
    Failure::new(StatusCode::BAD_GATEWAY, "login", why)
}

pub(super) fn login_status(app: &App, ticket: &str) -> Outcome {
    app.logins.status(ticket).map(|status| json!(status)).ok_or_else(|| Failure::missing("error.login_missing"))
}

#[derive(Deserialize)]
pub(super) struct Callback {
    url: String,
}

pub(super) async fn login_callback(app: &App, ticket: &str, callback: Callback) -> Outcome {
    let status = app.logins.callback(ticket, callback.url.trim()).await.map_err(login_failed)?;
    Ok(json!(status))
}

pub(super) fn delete(app: &App, id: u32) -> Outcome {
    app.update(None, |draft| {
        let now = draft.now.clone();
        let (channel, _) = now.account(id).ok_or_else(|| EditError::Missing(Said::new("error.account_missing")))?;
        draft.set(&["upstream", &channel.id.to_string(), "account", &id.to_string()], &Value::Null)
    })?;
    Ok(json!({}))
}

pub(super) async fn act(app: &Arc<App>, id: u32, action: &str) -> Outcome {
    if app.pool.get(id).is_none() {
        return Err(Failure::missing("error.account_missing"));
    }
    if action == "balance" {
        let balance = app.pool.balance(id).await.map_err(Failure::upstream)?;
        return Ok(json!({ "balance": balance }));
    }
    let message = match action {
        "reset" => {
            app.pool.reset(id);
            Ok(String::new())
        }
        "test" => app.pool.test(app, id).await,
        "reset-credit" => app.pool.use_reset_credit(id).await,
        "refresh" => app.pool.refresh(id).await.map(|()| "令牌已刷新".into()),
        _ => app.pool.usage(id).await.map(|()| "额度已更新".into()),
    };
    message.map(|message| json!({ "message": message })).map_err(Failure::upstream)
}
