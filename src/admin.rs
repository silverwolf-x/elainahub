//! 管理接口：谁能调、调哪个、出错怎么说。各资源在子模块里，约定见 docs/plans/17-admin-api-ui.md。
mod accounts;
mod hidden;
pub(crate) mod live;
mod phone;
mod plugins;
mod query;
mod state;
mod trial;
mod upstreams;

use std::sync::Arc;

use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::header::{AUTHORIZATION, CACHE_CONTROL, HOST, HeaderMap, HeaderValue, ORIGIN};
use hyper::http::request::Parts;
use hyper::{Request, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::App;
use crate::accounts::{MASK, masked};
use crate::config::{self, Config, EditError, Role};
use crate::server::{Body, json_reply};
use crate::types::Secret;
use crate::update;
use crate::upstream::unmask_proxy;

pub(crate) use upstreams::{discover_channel, usable_key};

const MAX_BODY: usize = 4 * 1024 * 1024;

/// 给界面的错误。`code` 不变，文字可以改。
#[derive(Debug)]
pub(super) struct Failure {
    status: StatusCode,
    code: &'static str,
    zh: String,
    en: String,
}

type Outcome = Result<Value, Failure>;

impl Failure {
    fn new(status: StatusCode, code: &'static str, zh: impl Into<String>, en: impl Into<String>) -> Failure {
        Failure { status, code, zh: zh.into(), en: en.into() }
    }

    fn bad(zh: impl Into<String>) -> Failure {
        let zh = zh.into();
        let en = format!("Invalid request: {zh}");
        Failure::new(StatusCode::BAD_REQUEST, "invalid", zh, en)
    }

    fn missing(what: &str) -> Failure {
        Failure::new(StatusCode::NOT_FOUND, "not_found", format!("{what}不存在"), "Not found")
    }

    fn upstream(why: impl Into<String>) -> Failure {
        let zh = why.into();
        let en = format!("The upstream request failed: {zh}");
        Failure::new(StatusCode::BAD_GATEWAY, "upstream", zh, en)
    }

    fn internal(why: impl Into<String>) -> Failure {
        let zh = why.into();
        let en = format!("Internal error: {zh}");
        Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", zh, en)
    }
}

impl From<EditError> for Failure {
    fn from(e: EditError) -> Failure {
        let mut zh = e.to_string();
        // 调接口的人看不到配置文件，行号对他没用，只留字段的说明。
        if matches!(e, EditError::Invalid(_))
            && let Some((_, rest)) = zh.strip_prefix("第 ").and_then(|s| s.split_once(" 行："))
        {
            zh = rest.to_owned();
        }
        match e {
            EditError::Conflict => Failure::new(
                StatusCode::CONFLICT,
                "conflict",
                zh,
                "The configuration was changed elsewhere. Refresh and try again.",
            ),
            EditError::Broken(why) => Failure::new(
                StatusCode::CONFLICT,
                "config_broken",
                zh,
                format!("config.toml was not applied. Fix it or restore a backup first: {why}"),
            ),
            EditError::Invalid(_) => Failure::bad(zh),
            EditError::Missing(_) => {
                let en = format!("Not found: {zh}");
                Failure::new(StatusCode::NOT_FOUND, "not_found", zh, en)
            }
            EditError::Disk(_) => {
                let en = format!("Could not save: {zh}");
                Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "disk", zh, en)
            }
        }
    }
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, Failure> {
    // 空正文当作空对象，省得没有参数的操作也要写 {}。
    let body = if body.is_empty() { b"{}" } else { body };
    serde_json::from_slice(body).map_err(|e| Failure::bad(format!("请求格式错误：{e}")))
}

/// 网址里的 `%XX`。
fn decode(text: &str) -> Result<String, Failure> {
    let wrong = || Failure::bad("网址里的转义无效");
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        rest = tail;
        if first != b'%' {
            out.push(first);
            continue;
        }
        let hex = tail.get(..2).and_then(|h| std::str::from_utf8(h).ok()).ok_or_else(wrong)?;
        out.push(u8::from_str_radix(hex, 16).map_err(|_| wrong())?);
        rest = &tail[2..];
    }
    String::from_utf8(out).map_err(|_| wrong())
}

/// 挡住别的网页和 DNS 重绑定：Host 必须是本机或用户允许的名字，Origin 要么没有，要么就是它自己。
fn same_site(headers: &HeaderMap, allowed_hosts: &[String]) -> bool {
    let Some(host) = headers.get(HOST).and_then(|v| v.to_str().ok()) else { return false };
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    let local = matches!(name, "127.0.0.1" | "localhost" | "[::1]");
    let allowed = allowed_hosts.iter().any(|h| h.eq_ignore_ascii_case(host) || h.eq_ignore_ascii_case(name));
    let origin_ok = |origin: &HeaderValue| {
        let Ok(origin) = origin.to_str() else { return false };
        // 用户自己架的 HTTPS 反向代理，网页的来源是 https。
        origin.strip_prefix("http://") == Some(host) || allowed && origin.strip_prefix("https://") == Some(host)
    };
    (local || allowed) && headers.get(ORIGIN).is_none_or(origin_ok)
}

#[derive(PartialEq)]
enum Caller {
    Admin,
    Detector,
}

fn caller(app: &App, headers: &HeaderMap) -> Result<Caller, Failure> {
    let refused = || Failure::new(StatusCode::FORBIDDEN, "forbidden", "无权访问", "Access denied");
    let snapshot = app.snapshot();
    if !same_site(headers, &snapshot.config.allowed_hosts) {
        return Err(refused());
    }
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if text("x-elaina-admin").is_some_and(|token| token == app.admin_token || phone::knows(app, token)) {
        return Ok(Caller::Admin);
    }
    let bearer = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()?.strip_prefix("Bearer "));
    let client =
        [bearer, text("x-api-key"), text("x-elaina-key")].into_iter().flatten().find_map(|k| snapshot.client(k));
    match client {
        Some(client) if client.config.role == Role::Detector => Ok(Caller::Detector),
        _ => Err(refused()),
    }
}

fn client_missing() -> Failure {
    Failure::missing("客户端")
}

#[derive(Deserialize)]
struct NewClient {
    id: String,
    #[serde(flatten)]
    fields: Map<String, Value>,
}

fn add_client(app: &App, new: NewClient) -> Outcome {
    let id = new.id.trim().to_owned();
    if new.fields.contains_key("key") {
        return Err(Failure::bad("密钥由网关生成，不能自己指定"));
    }
    if app.config().clients.iter().any(|c| c.id == id) {
        return Err(Failure::new(
            StatusCode::CONFLICT,
            "exists",
            format!("客户端 {id} 已经有了"),
            format!("Client {id} already exists"),
        ));
    }
    let mut fields = new.fields;
    fields.insert("key".into(), config::new_client_key().map_err(Failure::internal)?.into());
    app.update(None, |draft| draft.set(&["client", &id], &Value::Object(fields)))?;
    Ok(json!({ "id": id }))
}

fn client_key(app: &App, id: &str) -> Outcome {
    let config = app.config();
    let client = config.clients.iter().find(|c| c.id == id).ok_or_else(client_missing)?;
    match app.secrets.resolve(&client.key) {
        Some(Secret::ApiKey(key)) => Ok(json!({ "key": key })),
        _ => Err(Failure::new(
            StatusCode::CONFLICT,
            "key_lost",
            "这把密钥解不开，请重新生成",
            "This key cannot be decrypted. Generate a new one.",
        )),
    }
}

fn new_key(app: &App, id: &str) -> Outcome {
    let key = config::new_client_key().map_err(Failure::internal)?;
    app.update(None, |draft| draft.set(&["client", id, "key"], &key.into()))?;
    Ok(json!({}))
}

#[derive(Deserialize)]
struct Patch {
    revision: Option<u64>,
    set: Map<String, Value>,
}

/// 界面拿到的请求头和代理密码是遮住的。没改的原样交回来，这里换成真的值。请求头改了名或改了一半的认不出，拒绝。
/// 对整个条目写一个对象时，里面的也换。
fn unmask(now: &Config, path: &[&str], value: &mut Value) -> Result<(), EditError> {
    let text = match value {
        Value::Object(given) => {
            return given.iter_mut().try_for_each(|(name, value)| {
                let deeper: Vec<&str> = path.iter().copied().chain([name.as_str()]).collect();
                unmask(now, &deeper, value)
            });
        }
        Value::String(text) => text,
        _ => return Ok(()),
    };
    let channel = |id: &str| now.channel(id.parse().ok()?);
    let account = |id: &str| Some(now.account(id.parse().ok()?)?.1);
    let real = match path {
        ["server", "proxy"] => Some(&now.proxy),
        ["upstream", id, "proxy"] => channel(id).map(|c| &c.proxy),
        ["upstream", _, "account", id, "proxy"] => account(id).map(|a| &a.proxy),
        ["upstream", _, "account", id, "headers", name] => {
            let real = account(id).and_then(|a| a.headers.get(*name));
            match real.filter(|real| *text == masked(real)) {
                Some(real) => text.clone_from(real),
                None if text.starts_with(MASK) => {
                    return Err(EditError::Invalid(format!("请求头 {name} 的值是遮住的，请填完整的值")));
                }
                None => {}
            }
            return Ok(());
        }
        _ => return Ok(()),
    };
    *text = unmask_proxy(text, real.map(String::as_str)).map_err(EditError::Invalid)?;
    Ok(())
}

fn patch_config(app: &Arc<App>, patch: Patch) -> Outcome {
    let Some(revision) = patch.revision else {
        return Err(Failure::bad("缺少 revision，先读一次 /api/state"));
    };
    let listen = app.config().listen.clone();
    app.update(Some(revision), |draft| {
        patch.set.into_iter().try_for_each(|(path, mut value)| {
            let parts = config::split(&path);
            let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
            unmask(&draft.now, &parts, &mut value)?;
            draft.set_path(&path, &value)
        })?;
        draft.follow_address()
    })?;
    app.warm();
    let now = app.config();
    Ok(json!({ "revision": now.revision, "restart_required": now.listen != listen }))
}

fn backups(app: &App) -> Outcome {
    let all = app.backups().map_err(|e| Failure::internal(format!("读不出备份：{e}")))?;
    Ok(json!({ "items": all }))
}

#[derive(Deserialize)]
struct Export {
    ids: Vec<u32>,
}

#[derive(Deserialize)]
struct Preview {
    pattern: String,
}

/// 渠道列出的名字里，这个正则会匹配哪些。
fn preview(app: &App, ask: Preview) -> Outcome {
    let snapshot = app.snapshot();
    let models = snapshot.routes.index.preview(&ask.pattern).map_err(Failure::bad)?;
    Ok(json!({ "models": models }))
}

async fn dispatch(app: &Arc<App>, method: &str, path: &[&str], query: Option<&str>, body: &[u8]) -> Outcome {
    let id = |s: &str| s.parse::<u32>().map_err(|_| Failure::missing("编号"));
    match (method, path) {
        ("GET", ["state"]) => Ok(state::state(app)),
        ("PATCH", ["config"]) => patch_config(app, parse(body)?),
        ("GET", ["config", "backups"]) => backups(app),
        ("POST", ["names", "preview"]) => preview(app, parse(body)?),
        ("POST", ["config", "backups", n, "restore"]) => {
            app.restore(n.parse().map_err(|_| Failure::missing("备份"))?)?;
            Ok(json!({ "revision": app.config().revision }))
        }

        ("POST", ["try"]) => trial::run(app, parse(body)?).await,
        ("POST", ["discover"]) => upstreams::discover_address(app, parse(body)?).await,
        ("POST", ["upstreams"]) => upstreams::create(app, parse(body)?).await,
        ("DELETE", ["upstreams", n]) => upstreams::delete(app, id(n)?),
        ("POST", ["upstreams", n, "rediscover"]) => upstreams::rediscover(app, id(n)?, parse(body)?).await,
        ("GET", ["upstreams", n, "hidden"]) => hidden::history(app, id(n)?),
        ("POST", ["upstreams", n, "accounts"]) => accounts::add(app, id(n)?, parse(body)?),
        ("POST", ["upstreams", n, "import"]) => accounts::import(app, id(n)?, parse(body)?).await,
        ("POST", ["upstreams", n, "login"]) => accounts::login(app, id(n)?, parse(body)?).await,

        ("GET", ["login", ticket]) => accounts::login_status(app, ticket),
        ("DELETE", ["login", ticket]) => {
            app.logins.cancel(ticket);
            Ok(json!({}))
        }
        ("POST", ["login", ticket, "callback"]) => accounts::login_callback(app, ticket, parse(body)?).await,

        ("DELETE", ["accounts", n]) => accounts::delete(app, id(n)?),
        ("POST", ["accounts", n, action @ ("reset" | "test" | "refresh" | "usage" | "balance" | "reset-credit")]) => {
            accounts::act(app, id(n)?, action).await
        }

        ("POST", ["clients"]) => add_client(app, parse(body)?),
        ("DELETE", ["clients", id]) => {
            let id = decode(id)?;
            app.update(None, |draft| draft.set(&["client", &id], &Value::Null))?;
            Ok(json!({}))
        }
        ("POST", ["clients", id, "key"]) => new_key(app, &decode(id)?),

        ("GET", ["update"]) => Ok(update::status(app)),
        ("POST", ["update", "check"]) => {
            update::check(app).await;
            Ok(update::status(app))
        }
        ("POST", ["update", "install"]) => {
            update::install(app).await.map_err(|why| {
                let en = format!("Could not install the update: {why}");
                Failure::new(StatusCode::CONFLICT, "update", why, en)
            })?;
            Ok(json!({}))
        }

        ("GET", ["requests"]) => query::requests(app, query),
        ("GET", ["requests", id]) => query::request(app, id),
        ("GET", ["requests", id, "headers"]) => query::headers(app, id),
        ("GET", ["usage"]) => query::usage(app, query),
        ("GET", ["compare"]) => query::compare(app, query),
        ("GET", ["facts"]) => query::facts(app, query),
        ("POST", ["findings"]) => query::findings(app, parse(body)?),
        ("GET", ["storage"]) => Ok(json!(app.store.storage())),
        ("POST", ["storage", "clean"]) => Ok(query::clean(app)),
        ("GET", ["storage", "parts"]) => Ok(json!({ "items": app.store.parts()? })),
        ("POST", ["storage", "clean", kind]) => query::clear(app, kind),

        ("GET", ["prices"]) => plugins::prices(app, false).await,
        ("POST", ["prices", "refresh"]) => plugins::prices(app, true).await,
        ("POST", ["prices", "accept"]) => plugins::accept_prices(app, parse(body)?).await,
        ("GET", ["guard"]) => plugins::guard(app, "list", 0, json!({})).await,
        ("POST", ["guard", n, action @ ("check" | "release")]) => {
            plugins::guard(app, action, id(n)?, parse(body)?).await
        }

        ("GET", ["plugins"]) => Ok(plugins::list(app)),
        ("POST", ["plugins", "resume"]) => plugins::resume(app),
        ("POST", ["plugins", id, "enable"]) => plugins::enable(app, &decode(id)?, &parse(body)?),
        ("POST", ["plugins", id, "disable"]) => plugins::disable(app, &decode(id)?),
        ("POST", ["plugins", id, "action", name]) => plugins::action(app, &decode(id)?, &decode(name)?, body).await,
        ("DELETE", ["plugins", id]) => plugins::uninstall(app, &decode(id)?),
        ("GET", ["plugins", id, "view", at]) => query::plugin_view(app, &decode(id)?, at, query),
        _ => Err(Failure::missing("接口")),
    }
}

enum Answer {
    Json(Value),
    /// 会给出密钥的回答，不能遮。
    Key(Value),
    Live(Response<Body>),
}

#[derive(Deserialize)]
struct Ticket {
    ticket: String,
}

/// 用托盘给的一次性口令换管理口令。
async fn session(app: &App, headers: &HeaderMap, body: Incoming) -> Outcome {
    let refused = || {
        let en = "This link has already been used or has expired. Open the page from the tray again.";
        Failure::new(StatusCode::FORBIDDEN, "ticket", "这个链接用过了或已过期，请从托盘重新打开", en)
    };
    if !same_site(headers, &app.config().allowed_hosts) {
        return Err(refused());
    }
    let body = Limited::new(body, 1024).collect().await;
    let body = body.map_err(|e| Failure::bad(format!("读取请求失败：{e}")))?.to_bytes();
    let token = app.redeem(&parse::<Ticket>(&body)?.ticket).ok_or_else(refused)?;
    Ok(json!({ "token": token }))
}

async fn answer(app: &Arc<App>, parts: &Parts, path: &[&str], body: Incoming) -> Result<Answer, Failure> {
    // 还没有口令，只查来源。
    if (parts.method.as_str(), path) == ("POST", &["session"][..]) {
        return session(app, &parts.headers, body).await.map(Answer::Key);
    }
    let caller = caller(app, &parts.headers)?;
    if caller == Caller::Detector && !matches!(path, ["facts" | "findings"]) {
        return Err(Failure::new(
            StatusCode::FORBIDDEN,
            "detector_only",
            "检测密钥只能读事实、写结论",
            "Detector keys may only read facts and write findings",
        ));
    }
    match (parts.method.as_str(), path) {
        ("GET", ["live"]) => {
            let token = parts.headers.get("x-elaina-admin").and_then(|v| v.to_str().ok());
            return Ok(Answer::Live(live::open(app, token.filter(|token| *token != app.admin_token))));
        }
        ("GET", ["clients", id, "key"]) => return client_key(app, &decode(id)?).map(Answer::Key),
        _ => {}
    }
    let body = Limited::new(body, MAX_BODY).collect().await;
    let body = body.map_err(|e| Failure::bad(format!("读取请求失败：{e}")))?.to_bytes();
    if let ["phone"] = path {
        return phone::handle(app, parts.method.as_str()).await.map(Answer::Key);
    }
    // 导出的内容就是令牌，走不打码的回复（带 no-store，不进日志）。
    if let ("POST", ["accounts", "export"]) = (parts.method.as_str(), path) {
        let ask: Export = parse(&body)?;
        let content = app.pool.export(&ask.ids).map_err(Failure::bad)?;
        return Ok(Answer::Key(json!({ "content": content })));
    }
    if let ("POST", ["panel"]) = (parts.method.as_str(), path) {
        // 手机口令不能动电脑上的窗口。
        let local = parts.headers.get("x-elaina-admin").is_some_and(|token| token == app.admin_token.as_str());
        let act = app.panel.get().filter(|_| local).ok_or_else(|| Failure::missing("托盘面板"))?;
        act(parse(&body)?).map_err(|e| Failure::internal(format!("托盘没有回应：{e}")))?;
        return Ok(Answer::Json(json!({})));
    }
    dispatch(app, parts.method.as_str(), path, parts.uri.query(), &body).await.map(Answer::Json)
}

pub(crate) async fn handle(app: Arc<App>, request: Request<Incoming>) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let path: Vec<&str> = parts.uri.path().strip_prefix("/api/").unwrap_or_default().split('/').collect();
    let (status, mut body) = match answer(&app, &parts, &path, body).await {
        Ok(Answer::Live(response)) => return response,
        Ok(Answer::Key(key)) => return no_store(json_reply(StatusCode::OK, &key)),
        Ok(Answer::Json(value)) => (StatusCode::OK, value),
        Err(e) => (e.status, json!({ "error": { "code": e.code, "message_zh": e.zh, "message_en": e.en } })),
    };
    app.secrets.mask_json(&mut body);
    no_store(json_reply(status, &body))
}

fn no_store(mut response: Response<Body>) -> Response<Body> {
    response.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
