//! 认出各种账号文件。规则见 docs/plans/04-login-import.md。时间 O(文字长)。
//! 原因里从不带凭据。
use std::path::PathBuf;

use serde_json::Value;

use crate::accounts::header_value;
use crate::accounts::oauth;
use crate::now_ms;
use crate::routing::rules::date_ms;
use crate::said::Said;
use crate::types::{AccountKind, OAuthTokens, Secret};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 1000;

/// 一次可以粘贴多个。每一条要么是账号，要么是没认出来的原因。原因里不含凭据。
pub fn parse_import(text: &str) -> Vec<Result<(AccountKind, Secret), Said>> {
    if text.len() > MAX_BYTES {
        return vec![Err(Said::new("error.importing.too_big"))];
    }
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return vec![Err(Said::new("error.importing.empty"))];
    }
    // 一行一个令牌。刷新令牌导入后马上换出访问令牌；Claude 的访问令牌直接用，不能续期。
    let lines = || text.lines().map(str::trim).filter(|line| !line.is_empty());
    if lines().all(|line| line.starts_with("rt_") || line.starts_with("sk-ant-")) {
        return lines().take(MAX_ENTRIES).map(token_line).collect();
    }
    let mut out = Vec::new();
    // 几个文件接在一起粘贴也认。
    for value in serde_json::Deserializer::from_str(text).into_iter::<Value>() {
        match value {
            Ok(Value::Array(items)) => out.extend(items.iter().map(one)),
            Ok(item) => out.push(one(&item)),
            Err(e) => out.push(Err(Said::new("error.importing.json").with("line", e.line()))),
        }
        if out.len() > MAX_ENTRIES {
            out.truncate(MAX_ENTRIES);
            out.push(Err(Said::new("error.importing.limit").with("max", MAX_ENTRIES)));
            break;
        }
    }
    if out.is_empty() { vec![Err(Said::new("error.importing.none"))] } else { out }
}

/// sk-ant-admin 开头的管理密钥不能调用模型，哪个入口都不收。
pub(crate) fn refuse_admin_key(key: &str) -> Result<(), Said> {
    if key.starts_with("sk-ant-admin") { Err(Said::new("error.importing.admin_key")) } else { Ok(()) }
}

fn token_line(line: &str) -> Result<(AccountKind, Secret), Said> {
    let kind = if line.starts_with("rt_") {
        AccountKind::Codex
    } else if line.starts_with("sk-ant-ort") {
        AccountKind::Claude
    } else if oauth::claude_token(line) {
        header_value(line)?;
        return Ok((AccountKind::Claude, oauth::setup_token(line.to_owned())));
    } else {
        refuse_admin_key(line)?;
        return Err(Said::new("error.importing.kind"));
    };
    header_value(line)?;
    let tokens = OAuthTokens {
        access: String::new(),
        refresh: line.to_owned(),
        expires_at_ms: 1,
        subject: String::new(),
        email: String::new(),
        plan: String::new(),
        origin: oauth::origin(line),
    };
    Ok((kind, Secret::OAuth(tokens)))
}

fn one(value: &Value) -> Result<(AccountKind, Secret), Said> {
    let text = |pointer: &str| value.pointer(pointer).and_then(Value::as_str).map(str::trim).unwrap_or_default();
    let first = |pointers: &[&str]| pointers.iter().map(|p| text(p)).find(|t| !t.is_empty()).unwrap_or_default();
    let time = |pointer: &str| date_ms(text(pointer)).unwrap_or(0);
    let (kind, access, refresh, expires_at_ms) = if value.get("claudeAiOauth").is_some_and(Value::is_object) {
        let expires = value["claudeAiOauth"]["expiresAt"].as_i64().unwrap_or(0);
        (AccountKind::Claude, text("/claudeAiOauth/accessToken"), text("/claudeAiOauth/refreshToken"), expires)
    } else if value.get("tokens").is_some_and(Value::is_object) {
        (AccountKind::Codex, text("/tokens/access_token"), text("/tokens/refresh_token"), 0)
    } else if !text("/OPENAI_API_KEY").is_empty() {
        let key = text("/OPENAI_API_KEY");
        header_value(key)?;
        return Ok((AccountKind::ApiKey, Secret::ApiKey(key.to_owned())));
    } else {
        let kind = match text("/type") {
            "codex" => AccountKind::Codex,
            "claude" => AccountKind::Claude,
            _ => return Err(Said::new("error.importing.kind")),
        };
        (kind, text("/access_token"), text("/refresh_token"), time("/expired"))
    };
    // 访问令牌的位置上放着刷新令牌：不能发出去，有刷新令牌就马上换一个新的。
    let misplaced = oauth::refuse_refresh(access).err();
    let access = if misplaced.is_some() { "" } else { access };
    // 有没有刷新令牌只影响能不能续期。
    let fixed = refresh.is_empty() && kind == AccountKind::Claude && oauth::claude_token(access);
    if refresh.is_empty() && !fixed {
        return Err(misplaced.unwrap_or_else(|| Said::new("error.importing.no_refresh")));
    }
    if fixed && expires_at_ms > 0 && expires_at_ms <= now_ms() {
        return Err(Said::new("login.setup_token_dead"));
    }
    header_value(access)?;
    let mut tokens = OAuthTokens {
        access: access.to_owned(),
        refresh: refresh.to_owned(),
        expires_at_ms,
        subject: first(&["/tokens/account_id", "/account_id", "/account_uuid", "/account/uuid"]).to_owned(),
        email: first(&["/email", "/account/email_address"]).to_owned(),
        plan: if fixed {
            oauth::SETUP_PLAN.to_owned()
        } else {
            first(&["/claudeAiOauth/subscriptionType", "/plan_type", "/organization_type"]).to_owned()
        },
        origin: oauth::origin(if fixed { access } else { refresh }),
    };
    if kind == AccountKind::Codex {
        oauth::fill_codex(&mut tokens, first(&["/tokens/id_token", "/id_token"]));
    }
    if fixed {
        // 没写到期时间就是不知道，不编一个。
        tokens.expires_at_ms = tokens.expires_at_ms.max(0);
    } else if access.is_empty() || tokens.expires_at_ms <= 0 {
        // 没写到期时间就当作已经过期，马上刷新一次。
        tokens.expires_at_ms = 1;
    }
    Ok((kind, Secret::OAuth(tokens)))
}

fn unread(path: &std::path::Path, e: std::io::Error) -> Said {
    Said::new("error.importing.unread").with("path", path.display().to_string()).with("detail", e.to_string())
}

/// 读本机的登录文件。只有用户点了按钮才能调用。
pub fn read_local(kind: AccountKind) -> Result<String, Said> {
    let (variable, folder, name) = match kind {
        AccountKind::Codex => ("CODEX_HOME", ".codex", "auth.json"),
        AccountKind::Claude => ("CLAUDE_CONFIG_DIR", ".claude", ".credentials.json"),
        _ => return Err(Said::new("error.importing.local_kind")),
    };
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let folder = set(variable).or_else(|| Some(set("USERPROFILE")?.join(folder))).ok_or_else(|| Said::new("error.importing.no_home"))?;
    let path = folder.join(name);
    let size = std::fs::metadata(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Said::new("error.importing.not_found").with("path", path.display().to_string()),
        _ => unread(&path, e),
    })?;
    if size.len() > MAX_BYTES as u64 {
        return Err(Said::new("error.importing.file_big").with("path", path.display().to_string()));
    }
    std::fs::read_to_string(&path).map_err(|e| unread(&path, e))
}
