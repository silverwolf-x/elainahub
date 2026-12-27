//! 认出各种账号文件和成批粘贴的密钥。规则见 docs/plans/04-login-import.md。时间 O(文字长)。
//! 原因里从不带凭据。
use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::Value;

use crate::accounts::header_value;
use crate::oauth;
use crate::types::{AccountKind, OAuthTokens, Secret};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 1000;

/// 一次可以粘贴多个。每一条要么是账号，要么是没认出来的原因。原因里不含凭据。
pub fn parse_import(text: &str) -> Vec<Result<(AccountKind, Secret), String>> {
    if text.len() > MAX_BYTES {
        return vec![Err("内容超过 4 MiB".into())];
    }
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return vec![Err("内容是空的".into())];
    }
    let mut out = Vec::new();
    // 几个文件接在一起粘贴也认。
    for value in serde_json::Deserializer::from_str(text).into_iter::<Value>() {
        match value {
            Ok(Value::Array(items)) => out.extend(items.iter().map(one)),
            Ok(item) => out.push(one(&item)),
            Err(e) => out.push(Err(format!("第 {} 行起不是完整的 JSON，请粘贴整个文件", e.line()))),
        }
        if out.len() > MAX_ENTRIES {
            out.truncate(MAX_ENTRIES);
            out.push(Err(format!("一次最多导入 {MAX_ENTRIES} 个，后面的没有导入")));
            break;
        }
    }
    if out.is_empty() { vec![Err("里面没有账号".into())] } else { out }
}

fn one(value: &Value) -> Result<(AccountKind, Secret), String> {
    let text = |pointer: &str| value.pointer(pointer).and_then(Value::as_str).map(str::trim).unwrap_or_default();
    let first = |pointers: &[&str]| pointers.iter().map(|p| text(p)).find(|t| !t.is_empty()).unwrap_or_default();
    let time = |pointer: &str| oauth::parse_time(text(pointer)).unwrap_or(0);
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
            _ => return Err("不是 Codex、Claude Code 或 CLIProxyAPI 的账号文件".into()),
        };
        (kind, text("/access_token"), text("/refresh_token"), time("/expired"))
    };
    if refresh.is_empty() {
        return Err("缺少刷新令牌，导入后用不了多久就会失效".into());
    }
    header_value(access)?;
    let mut tokens = OAuthTokens {
        access: access.to_owned(),
        refresh: refresh.to_owned(),
        // 没写到期时间就当作已经过期，马上刷新一次。
        expires_at_ms,
        subject: first(&["/tokens/account_id", "/account_id", "/account_uuid", "/account/uuid"]).to_owned(),
        email: first(&["/email", "/account/email_address"]).to_owned(),
        plan: first(&["/claudeAiOauth/subscriptionType", "/plan_type", "/organization_type"]).to_owned(),
        origin: oauth::origin(refresh),
    };
    if kind == AccountKind::Codex {
        oauth::fill_codex(&mut tokens, first(&["/tokens/id_token", "/id_token"]));
    }
    if tokens.expires_at_ms <= 0 {
        tokens.expires_at_ms = 1;
    }
    Ok((kind, Secret::OAuth(tokens)))
}

/// 成批粘贴的一把密钥。
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NewKey {
    pub key: String,
    /// 没写时为空。
    pub name: String,
}

/// 一行一把，可以写成 `密钥,名称`。空行跳过。失败的给出第几行和原因。
pub fn parse_keys(text: &str) -> Vec<Result<NewKey, (u32, String)>> {
    let mut seen: HashMap<&str, u32> = HashMap::new();
    let lines = (1..).zip(text.trim_start_matches('\u{feff}').lines().map(str::trim));
    let mut out = Vec::new();
    for (line, content) in lines.filter(|(_, content)| !content.is_empty()) {
        if out.len() == MAX_ENTRIES {
            out.push(Err((line, format!("一次最多 {MAX_ENTRIES} 把，从这一行起没有导入"))));
            break;
        }
        let (key, name) = content.split_once([',', '，']).unwrap_or((content, ""));
        let (key, name) = (key.trim(), name.trim());
        let checked = if key.is_empty() {
            Err("这一行没有密钥".to_owned())
        } else if key.contains(char::is_whitespace) {
            Err("密钥中间有空格，可能粘贴了别的内容".to_owned())
        } else if let Some(first) = seen.get(key) {
            Err(format!("和第 {first} 行重复"))
        } else {
            header_value(key).map(|_| NewKey { key: key.to_owned(), name: name.to_owned() })
        };
        if checked.is_ok() {
            seen.insert(key, line);
        }
        out.push(checked.map_err(|why| (line, why)));
    }
    out
}

/// 读本机的登录文件。只有用户点了按钮才能调用。
pub fn read_local(kind: AccountKind) -> Result<String, String> {
    let (variable, folder, name) = match kind {
        AccountKind::Codex => ("CODEX_HOME", ".codex", "auth.json"),
        AccountKind::Claude => ("CLAUDE_CONFIG_DIR", ".claude", ".credentials.json"),
        _ => return Err("只能从本机导入 Codex 或 Claude Code 的登录".into()),
    };
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let folder = set(variable).or_else(|| Some(set("USERPROFILE")?.join(folder))).ok_or("找不到用户目录")?;
    let path = folder.join(name);
    let size = std::fs::metadata(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("没有找到 {}，这台电脑可能没有登录过", path.display()),
        _ => format!("读不了 {}：{e}", path.display()),
    })?;
    if size.len() > MAX_BYTES as u64 {
        return Err(format!("{} 超过 4 MiB，不像登录文件", path.display()));
    }
    std::fs::read_to_string(&path).map_err(|e| format!("读不了 {}：{e}", path.display()))
}

