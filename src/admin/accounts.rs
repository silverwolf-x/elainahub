//! 账号：粘贴密钥、导入、登录、删除和单个操作。
use std::collections::HashMap;
use std::sync::Arc;

use hyper::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, Outcome};
use crate::accounts::import::{parse_import, read_local, refuse_admin_key};
use crate::accounts::oauth::{self, OnLogin};
use crate::accounts::{Place, header_value, utc};
use crate::config::{Config, Draft, EditError};
use crate::said::Said;
use crate::secrets::Secrets;
use crate::types::{AccountKind, ImportReport, Secret};
use crate::{App, channels::discover, now_ms, proxy_for};

/// 一次最多导入多少个。
const MAX_IMPORT: usize = 1000;
/// 导入时同时刷新几个过期的令牌。
const REFRESH_AT_ONCE: usize = 4;

fn exists(config: &Config, channel: u32) -> Result<(), EditError> {
    config.channel(channel).map(|_| ()).ok_or_else(|| EditError::Missing(Said::new("error.channel_missing")))
}

/// 这个渠道已有的密钥和访问令牌，和它们的账号编号。时间 O(账号数)。
pub(super) fn known_keys(config: &Config, secrets: &Secrets, channel: u32) -> HashMap<String, u32> {
    let accounts = config.channel(channel).map(|c| c.accounts.as_slice()).unwrap_or_default();
    let key = |reference: &str| match secrets.resolve(reference) {
        Some(Secret::ApiKey(key)) => Some(key),
        Some(Secret::OAuth(t)) => Some(t.access),
        _ => None,
    };
    accounts.iter().filter_map(|a| Some((key(&a.secret)?, a.id))).collect()
}

/// `env:变量` 是引用环境变量，换成它现在的值。别的就是密钥本身。
fn real_key(app: &App, key: &str) -> Result<String, Said> {
    if !key.starts_with("env:") {
        return Ok(key.to_owned());
    }
    match app.secrets.resolve(key) {
        Some(Secret::ApiKey(value)) => Ok(value),
        _ => Err(Said::new("login.env_missing")),
    }
}

/// 一把新密钥有没有问题。
fn problem(key: &str, value: &str) -> Option<Said> {
    let odd = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’');
    if key.is_empty() {
        Some(Said::new("login.line_empty"))
    } else if key.starts_with("secret:") {
        Some(Said::new("login.key_reference"))
    } else if let Err(why) = refuse_admin_key(value) {
        Some(why)
    } else if let Err(why) = oauth::refuse_refresh(value) {
        Some(why)
    } else if value.contains(odd) {
        Some(Said::new("login.key_spaces"))
    } else {
        header_value(value).err()
    }
}

/// 官方渠道是哪一家。别的渠道（中转、本地）返回空，密钥的样子不做限制。
pub(super) fn family(preset: &str, base_url: &str) -> &'static str {
    ["anthropic", "openai", "codex"]
        .into_iter()
        .find(|id| {
            let official = discover::preset(id).map(|p| p.base_url.as_str());
            preset == *id || official.and_then(|url| base_url.strip_prefix(url))
                .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
        })
        .unwrap_or_default()
}

/// 按前缀认出粘贴的是什么。`true` 是 Claude 的长期令牌。认错家、少粘一截在这里说明。
/// 前缀和长度没有官方文档，长度下限 80 是按常见长度（约 108）留的余量。
fn recognize(family: &str, value: &str) -> Result<bool, Said> {
    let anthropic = value.starts_with("sk-ant-");
    let openai = value.starts_with("sk-proj-") || value.starts_with("sk-svcacct-");
    match family {
        "anthropic" if openai => Err(Said::new("login.key_openai")),
        "openai" | "codex" if anthropic => Err(Said::new("login.key_anthropic")),
        "codex" => Err(Said::new("login.codex_only")),
        "anthropic" if !value.starts_with("sk-ant-api") && !oauth::claude_token(value) => {
            Err(Said::new("login.anthropic_credential"))
        }
        "anthropic" if value.len() < 80 => Err(Said::new("login.key_short")),
        "anthropic" => Ok(oauth::claude_token(value)),
        _ => Ok(false),
    }
}

/// 只解开官方渠道的已知赋值写法，不执行命令，也不改中转密钥。
fn pasted<'a>(app: &App, family: &str, input: &'a str) -> Result<(&'a str, String, AccountKind), Said> {
    fn unquote(s: &str) -> &str {
        for (left, right) in [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’'), ('`', '`')] {
            if let Some(value) = s.strip_prefix(left).and_then(|v| v.strip_suffix(right)) {
                return value.trim();
            }
        }
        s
    }
    let mut key = input;
    if family == "anthropic" {
        key = unquote(key);
        if let Some((command, rest)) = key.split_once(char::is_whitespace)
            && (command == "export" || command.eq_ignore_ascii_case("set"))
        {
            key = unquote(rest.trim());
        }
        if let Some((name, value)) = key.split_once('=') {
            let name = name.trim().trim_start_matches("$env:");
            if matches!(name, "CLAUDE_CODE_OAUTH_TOKEN" | "ANTHROPIC_OAUTH_TOKEN" | "ANTHROPIC_API_KEY" | "ANTHROPIC_AUTH_TOKEN") {
                key = unquote(value.trim());
            }
        }
    }
    let value = checked(app, key)?;
    let kind = if recognize(family, &value)? { AccountKind::Claude } else { AccountKind::ApiKey };
    Ok((key, value, kind))
}

/// 一行拆成密钥和名称。
pub(super) fn split(line: &str) -> (&str, &str) {
    line.split_once([',', '，', '\t']).map_or((line, ""), |(key, label)| (key.trim(), label.trim()))
}

/// 换掉环境变量引用，并看它有没有问题。
pub(super) fn checked(app: &App, key: &str) -> Result<String, Said> {
    let value = real_key(app, key)?;
    problem(key, &value).map_or(Ok(value), Err)
}

/// 每行一把密钥，可以写成 `密钥,名称`。空行跳过，重复和写错的逐条说明。识别和去重期望 O(输入字节数 + 账号数)。
/// `known` 是渠道已有的密钥，收下的会加进去。
/// `family` 由调用的人给：刚新建的渠道还不在 `draft.now` 里，这里查不到它是哪一家。
pub(super) fn paste(
    app: &App,
    draft: &mut Draft,
    (channel, family): (u32, &str),
    text: &str,
    known: &mut HashMap<String, u32>,
    report: &mut ImportReport,
) -> Result<(), EditError> {
    let mut tokens = None;
    for (line, text) in (1u32..).zip(text.lines()) {
        let text = text.trim();
        if text.is_empty() {
            report.blank += 1;
            continue;
        }
        let (key, label) = split(text);
        let result = pasted(app, family, key).and_then(|found| {
            let other = known.get(&found.1).copied().or_else(|| {
                if found.2 != AccountKind::Claude {
                    return None;
                }
                tokens.get_or_insert_with(|| app.pool.setup_tokens()).get(&found.1).copied()
            });
            if let Some(id) = other {
                return Err(Said::new("login.key_twice").with("id", id));
            }
            if report.added.len() >= MAX_IMPORT {
                return Err(Said::new("login.too_many").with("max", MAX_IMPORT));
            }
            Ok(found)
        });
        let (key, value, kind) = match result {
            Ok(found) => found,
            Err(problem) => {
                report.rejected.push((line, problem));
                continue;
            }
        };
        let id = draft.new_id();
        let secret = credential(draft, id, kind, key).map_err(EditError::Invalid)?;
        let account = json!({ "label": label, "kind": kind, "secret": secret });
        draft.set(&["upstream", &channel.to_string(), "account", &id.to_string()], &account)?;
        known.insert(value, id);
        if let Some(name) = key.strip_prefix("env:") {
            report.notes.push((id, Said::new("login.env_kept").with("line", line).with("name", name)));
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

/// 环境变量只保存引用，明文另存新槽，避免覆盖备份仍引用的旧凭据。
fn credential(draft: &mut Draft, id: u32, kind: AccountKind, key: &str) -> Result<String, Said> {
    if kind == AccountKind::ApiKey || key.starts_with("env:") {
        return Ok(key.to_owned());
    }
    let name = format!("account.{id}-{}", crate::config::random_hex(8)?);
    draft.keep(name.clone(), oauth::setup_token(key.to_owned()));
    Ok(format!("secret:{name}"))
}

#[derive(Deserialize)]
pub(super) struct Reveal {
    /// 有值是改成它，没有是查看。
    value: Option<String>,
}

/// 查看或改一个账号的凭据。回答带明文，只能走不打码的回复。`local` 是本机口令登录的会话，手机口令的不给。
pub(super) fn secret(app: &Arc<App>, id: u32, local: bool, ask: Reveal) -> Outcome {
    if !local {
        return Err(Failure::new(StatusCode::FORBIDDEN, "local_only", Said::new("error.local_only")));
    }
    if let Some(value) = &ask.value {
        let changed = app.update(None, |draft| replace(app, draft, id, value.trim()))?;
        if changed {
            check_limits(app.clone(), id);
        }
        return Ok(json!({}));
    }
    let config = app.config();
    let (_, account) = config.account(id).ok_or_else(|| Failure::missing("error.account_missing"))?;
    let content = match (account.kind, app.secrets.resolve(&account.secret)) {
        (AccountKind::ClientLogin, _) => return Err(Failure::bad(Said::new("login.client_login_secret"))),
        // 引用环境变量的给引用本身，原样存回去不会变成明文。
        (_, _) if account.secret.starts_with("env:") => account.secret.clone(),
        (AccountKind::ApiKey, Some(Secret::ApiKey(key))) => key,
        // 长期令牌没有刷新令牌，只有它本身。
        (_, Some(Secret::OAuth(t))) if t.refresh.is_empty() => t.access,
        (_, Some(Secret::OAuth(_))) => app.pool.export(&[id]).map_err(Failure::bad)?,
        _ => return Err(Failure::bad(Said::new("login.token_unread"))),
    };
    // 只记什么时候看过，不记内容。日志只收 warn 以上。
    log::warn!("{} 查看了账号 {id} 的凭据", utc(now_ms()));
    Ok(json!({ "content": content }))
}

/// 换掉一个账号的凭据，名称、优先级和统计都留着。
fn replace(app: &App, draft: &mut Draft, id: u32, value: &str) -> Result<bool, EditError> {
    let now = draft.now.clone();
    let (channel, account) =
        now.account(id).ok_or_else(|| EditError::Missing(Said::new("error.account_missing")))?;
    let invalid = |key: &'static str| EditError::Invalid(Said::new(key));
    if account.kind == AccountKind::ClientLogin {
        return Err(invalid("login.client_login_secret"));
    }
    let old = app.secrets.resolve(&account.secret);
    let long = account.kind == AccountKind::Claude && (account.secret.starts_with("env:")
        || matches!(&old, Some(Secret::OAuth(t)) if t.refresh.is_empty()));
    if account.kind == AccountKind::ApiKey || long && !value.starts_with(['{', '[']) && !value.starts_with("sk-ant-ort") {
        let family = family(&channel.preset, &channel.base_url);
        let (key, real, kind) = pasted(app, family, value).map_err(EditError::Invalid)?;
        if let Some(&other) = known_keys(&now, &app.secrets, channel.id).get(&real)
            && other != id
        {
            return Err(EditError::Invalid(Said::new("login.key_twice").with("id", other)));
        }
        if kind == AccountKind::Claude
            && let Some(&other) = app.pool.setup_tokens().get(&real)
            && other != id
        {
            return Err(EditError::Invalid(Said::new("login.key_twice").with("id", other)));
        }
        let secret = credential(draft, id, kind, key).map_err(EditError::Invalid)?;
        let fields = json!({ "kind": kind, "secret": secret });
        draft.set(&["upstream", &channel.id.to_string(), "account", &id.to_string()], &fields)?;
        return Ok(kind != account.kind);
    }
    let name = account.secret.strip_prefix("secret:").ok_or_else(|| invalid("login.token_unread"))?;
    let Some(Secret::OAuth(old)) = old else { return Err(invalid("login.token_unread")) };
    let mut parsed = parse_import(value);
    match (parsed.pop(), parsed.is_empty()) {
        (Some(Ok((kind, Secret::OAuth(mut new)))), true) if kind == account.kind => {
            if new.plan.is_empty() && !long {
                new.plan = old.plan;
            }
            draft.keep(name.to_owned(), Secret::OAuth(new));
            Ok(long)
        }
        (Some(Err(why)), true) => Err(EditError::Invalid(why)),
        _ => Err(invalid("login.one_same_kind")),
    }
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
        let now = draft.now.clone();
        let old = now.channel(channel).ok_or_else(|| EditError::Missing(Said::new("error.channel_missing")))?;
        match new.kind {
            None | Some(AccountKind::ApiKey) => {
                let mut known = known_keys(&now, &app.secrets, channel);
                paste(app, draft, (channel, family(&old.preset, &old.base_url)), &new.keys, &mut known, &mut report)
            }
            Some(AccountKind::ClientLogin) => {
                let id = draft.new_id();
                report.added.push(id);
                draft.set(
                    &["upstream", &channel.to_string(), "account", &id.to_string()],
                    &json!({ "label": new.label, "kind": "client_login" }),
                )
            }
            Some(AccountKind::Codex | AccountKind::Claude) => {
                Err(EditError::Invalid(Said::new("login.use_login")))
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
    let mut tokens = match secret {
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
        if !tokens.refresh.is_empty() {
            let old = now.account(*id).and_then(|(_, a)| a.secret.strip_prefix("secret:"));
            draft.keep(old.map_or_else(|| format!("account.{id}"), str::to_owned), Secret::OAuth(tokens));
        }
        report.notes.push((*id, Said::new("login.same_twice")));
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
        // 同一个令牌只是补到期时间，这次没写的编号和邮箱留着。
        if let Some(Secret::OAuth(old)) = app.secrets.resolve(&account.secret)
            && old.access == tokens.access
        {
            for (new, old) in [(&mut tokens.subject, old.subject), (&mut tokens.email, old.email)] {
                if new.is_empty() {
                    *new = old;
                }
            }
        }
        seen.insert(who, account.id);
        draft.keep(name.to_owned(), Secret::OAuth(tokens));
        report.updated.push(account.id);
        if owner.id != channel {
            report.notes.push((account.id, Said::new("login.elsewhere").with("name", owner.name.as_str())));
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
        let owner = draft.now.channel(channel).ok_or_else(|| EditError::Missing(Said::new("error.channel_missing")))?;
        let family = family(&owner.preset, &owner.base_url);
        let mut seen = HashMap::new();
        for (at, item) in (1u32..).zip(parsed) {
            match item {
                Ok((_, Secret::ApiKey(key))) if key.starts_with("env:") || problem(&key, &key).is_some() => {
                    let why = problem(&key, &key);
                    report.rejected.push((at, why.unwrap_or_else(|| Said::new("login.env_in_file"))));
                }
                Ok((kind, Secret::ApiKey(key))) if family == "anthropic" => {
                    let account = match recognize(family, &key) {
                        Ok(true) => (AccountKind::Claude, oauth::setup_token(key)),
                        Ok(false) => (kind, Secret::ApiKey(key)),
                        Err(why) => {
                            report.rejected.push((at, why));
                            continue;
                        }
                    };
                    place(app, draft, channel, account, &mut seen, &mut report)?;
                }
                // 登录账号固定发往官方。单独的访问令牌要发往自定义地址，得填在密钥栏里。
                Ok((_, Secret::OAuth(t))) if t.refresh.is_empty() && family != "anthropic" => {
                    report.rejected.push((at, Said::new("error.importing.kind")));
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
        matches!(secret, Some(Secret::OAuth(t)) if !t.refresh.is_empty() && t.expires_at_ms <= now_ms())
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
            let done = task.await.unwrap_or_else(|e| Err(Said::new("login.refresh_crashed").with("detail", e.to_string())));
            if let Err(why) = done {
                report.notes.push((id, Said::new("login.expired_unrefreshed").with("why", why)));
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
        let app = weak.upgrade().ok_or_else(|| Said::new("login.exiting"))?;
        let mut report = ImportReport::default();
        app.update(None, |draft| {
            exists(&draft.now, channel)?;
            place(&app, draft, channel, (kind, secret), &mut HashMap::new(), &mut report)
        })?;
        let id = report.added.iter().chain(&report.updated).copied().next();
        let id = id.ok_or_else(|| Said::new("login.not_saved"))?;
        check_limits(app, id);
        Ok(id)
    });
    let proxy = proxy_for(&config, owner, "");
    let (ticket, status) = app.logins.start(kind, &app.upstreams, proxy, &config.language, done).await.map_err(login_failed)?;
    let mut body = json!(status);
    body["ticket"] = ticket.into();
    Ok(body)
}

fn check_limits(app: Arc<App>, id: u32) {
    app.notices.clear(&format!("usage.{id}"));
    if let Some(account) = app.pool.get(id) {
        tokio::spawn(async move { app.pool.limits(&app, account, true).await });
    }
}

fn login_failed(why: Said) -> Failure {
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
    let Some(account) = app.pool.get(id) else {
        return Err(Failure::missing("error.account_missing"));
    };
    if action == "quota" && !account.plan_quota() {
        if let Some(site) = app.pool.wallet_of(id) {
            return Ok(json!({ "balance": super::check_balance(app, site).await }));
        }
        let balance = app.pool.balance(id).await.map_err(Failure::upstream)?;
        return Ok(json!({ "balance": balance }));
    }
    let message = match action {
        "reset" => {
            app.pool.reset(id);
            Ok(None)
        }
        "reset-credit" => app.pool.use_reset_credit(id).await.map(Some),
        "refresh" => app.pool.refresh(id).await.map(|()| Some(Said::new("login.refreshed"))),
        _ => app.pool.limits(app, account, false).await.map(|note| Some(note.unwrap_or_else(|| Said::new("login.usage_updated")))),
    };
    message.map(|message| json!({ "message": message })).map_err(Failure::upstream)
}
