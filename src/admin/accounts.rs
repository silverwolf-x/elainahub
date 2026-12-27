//! 账号：粘贴密钥、导入、登录、删除和单个操作。
use std::collections::HashMap;
use std::sync::Arc;

use hyper::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, Outcome};
use crate::accounts::header_value;
use crate::config::{Config, Draft, EditError};
use crate::import::{parse_import, read_local};
use crate::oauth::OnLogin;
use crate::secrets::Secrets;
use crate::types::{AccountKind, ImportReport, Secret};
use crate::{App, now_ms, proxy_for};

/// 一次最多导入多少个。
const MAX_IMPORT: usize = 1000;

fn exists(config: &Config, channel: u32) -> Result<(), EditError> {
    config.channel(channel).map(|_| ()).ok_or_else(|| EditError::Missing("渠道不存在".into()))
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

/// 每行一把密钥，可以写成 `密钥,名称`。空行跳过，重复和写错的逐条说明。时间 O(行数 × 账号数)。
pub(super) fn paste(
    app: &App,
    draft: &mut Draft,
    channel: u32,
    text: &str,
    report: &mut ImportReport,
) -> Result<(), EditError> {
    let mut known = known_keys(&draft.now, &app.secrets, channel);
    for (line, text) in (1u32..).zip(text.lines()) {
        let text = text.trim();
        if text.is_empty() {
            report.blank += 1;
            continue;
        }
        let (key, label) = text.split_once([',', '，', '\t']).map_or((text, ""), |(k, l)| (k.trim(), l.trim()));
        let problem = if key.is_empty() {
            Some("这一行没有密钥".to_owned())
        } else if key.starts_with("secret:") {
            Some("密钥不能以 secret: 开头".to_owned())
        } else if let Some(id) = known.get(key) {
            Some(format!("这把密钥已经有了，是账号 {id}"))
        } else if report.added.len() >= MAX_IMPORT {
            Some(format!("一次最多添加 {MAX_IMPORT} 个"))
        } else {
            header_value(key).err()
        };
        if let Some(problem) = problem {
            report.rejected.push((line, problem));
            continue;
        }
        let id = draft.new_id();
        known.insert(key.to_owned(), id);
        put_key(draft, channel, id, label, key)?;
        report.added.push(id);
    }
    Ok(())
}

/// 新账号。写进配置的明文在保存时会换成引用。
pub(super) fn put_key(draft: &mut Draft, channel: u32, id: u32, label: &str, key: &str) -> Result<(), EditError> {
    let label = if label.is_empty() { format!("账号 {id}") } else { label.to_owned() };
    let account = json!({ "label": label, "kind": "api_key", "secret": key });
    draft.set(&["upstream", &channel.to_string(), "account", &id.to_string()], &account)
}

#[derive(Deserialize)]
pub(super) struct NewAccounts {
    #[serde(default)]
    keys: String,
    /// 只接受 `client_login`：用客户端自带的登录，网关不保存凭据。
    kind: Option<AccountKind>,
    #[serde(default)]
    label: String,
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
/// `seen` 是这一批里已经放好的：登录的身份或 API 密钥，和账号编号。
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
    let who = format!("{kind:?} {}", tokens.subject);
    let now = draft.now.clone();
    if let Some(id) = seen.get(&who) {
        let old = now.account(*id).and_then(|(_, a)| a.secret.strip_prefix("secret:"));
        draft.keep(old.map_or_else(|| format!("account.{id}"), str::to_owned), Secret::OAuth(tokens));
        return Ok(());
    }
    let same = |reference: &str| {
        matches!(app.secrets.resolve(reference), Some(Secret::OAuth(old)) if old.subject == tokens.subject)
    };
    let old = now.channels.iter().find_map(|c| Some((c, c.accounts.iter().find(|a| a.kind == kind && same(&a.secret))?)));
    if let Some((owner, account)) = old.filter(|_| !tokens.subject.is_empty())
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
    let label = if tokens.email.is_empty() { format!("账号 {id}") } else { tokens.email.clone() };
    let name = format!("account.{id}");
    let account = json!({ "label": label, "kind": kind, "secret": format!("secret:{name}") });
    draft.set(&["upstream", &channel.to_string(), "account", &id.to_string()], &account)?;
    if !tokens.subject.is_empty() {
        seen.insert(who, id);
    }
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
        _ => return Err(Failure::bad("content 和 local 要写且只写一个")),
    };
    let parsed: Vec<_> = texts.iter().flat_map(|text| parse_import(text)).collect();
    if parsed.len() > MAX_IMPORT {
        return Err(Failure::bad(format!("一次最多导入 {MAX_IMPORT} 个，这里有 {} 个", parsed.len())));
    }
    let mut report = ImportReport::default();
    app.update(None, |draft| {
        exists(&draft.now, channel)?;
        let mut seen = HashMap::new();
        for (at, item) in (1u32..).zip(parsed) {
            match item {
                Ok(account) => place(app, draft, channel, account, &mut seen, &mut report)?,
                Err(why) => report.rejected.push((at, why)),
            }
        }
        Ok(())
    })?;
    let config = app.config();
    let ids: Vec<u32> = report.added.iter().chain(&report.updated).copied().collect();
    for id in ids {
        let secret = config.account(id).and_then(|(_, a)| app.secrets.resolve(&a.secret));
        if matches!(secret, Some(Secret::OAuth(t)) if t.expires_at_ms <= now_ms())
            && let Err(why) = app.pool.refresh(id).await
        {
            report.notes.push((id, format!("令牌已过期，刷新也失败了，需要重新登录：{why}")));
        }
    }
    app.warm();
    Ok(json!(report))
}

#[derive(Deserialize)]
pub(super) struct Login {
    kind: AccountKind,
}

pub(super) async fn login(app: &Arc<App>, channel: u32, login: Login) -> Outcome {
    let config = app.config();
    let owner = config.channel(channel).ok_or_else(|| Failure::missing("渠道"))?;
    let kind = login.kind;
    if !matches!(kind, AccountKind::Codex | AccountKind::Claude) {
        return Err(Failure::bad("只有 codex 和 claude 能登录"));
    }
    let client = app.upstreams.client(proxy_for(&config, owner, "")).map_err(Failure::upstream)?;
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
                    format!("登录成功，但没查到账号 {id} 的额度：{why}"),
                    format!("Signed in, but the usage of account {id} is unavailable: {why}"),
                ),
            }
        });
        Ok(id)
    });
    let (ticket, status) = app.logins.start(kind, client, done).await.map_err(login_failed)?;
    let mut body = json!(status);
    body["ticket"] = ticket.into();
    Ok(body)
}

fn login_failed(why: String) -> Failure {
    let en = format!("Sign-in failed: {why}");
    Failure::new(StatusCode::BAD_GATEWAY, "login", why, en)
}

pub(super) fn login_status(app: &App, ticket: &str) -> Outcome {
    app.logins.status(ticket).map(|status| json!(status)).ok_or_else(|| Failure::missing("登录"))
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
        let (channel, _) = now.account(id).ok_or_else(|| EditError::Missing("账号不存在".into()))?;
        draft.set(&["upstream", &channel.id.to_string(), "account", &id.to_string()], &Value::Null)
    })?;
    Ok(json!({}))
}

pub(super) async fn act(app: &App, id: u32, action: &str) -> Outcome {
    if app.pool.get(id).is_none() {
        return Err(Failure::missing("账号"));
    }
    let message = match action {
        "reset" => {
            app.pool.reset(id);
            Ok(String::new())
        }
        "test" => app.pool.test(id).await,
        "refresh" => app.pool.refresh(id).await.map(|()| "令牌已刷新".into()),
        _ => app.pool.usage(id).await.map(|()| "额度已更新".into()),
    };
    message.map(|message| json!({ "message": message })).map_err(Failure::upstream)
}
