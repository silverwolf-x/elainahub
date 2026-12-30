//! 管理接口：谁能调、调哪个、出错怎么说。各资源在子模块里，约定见 docs/plans/17-admin-api-ui.md。
mod accounts;
mod hidden;
pub(crate) mod live;
mod phone;
mod plugins;
mod query;
mod sites;
pub(crate) use sites::{Wallet, check_balance};
mod state;
mod trial;
mod upstreams;
pub(crate) mod webui;

use std::collections::BTreeSet;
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
use crate::config::{self, Config, EditError, Role, SiteOrder};
use crate::forward::upstream::unmask_proxy;
use crate::said::Said;
use crate::server::{Body, json_reply};
use crate::types::Secret;
use crate::update;

pub(crate) use upstreams::{discover_channel, usable_key};

const MAX_BODY: usize = 4 * 1024 * 1024;

/// 给界面的错误。`code` 给程序判断，`say` 给人看。
#[derive(Debug)]
pub(super) struct Failure {
    status: StatusCode,
    code: &'static str,
    say: Said,
}

type Outcome = Result<Value, Failure>;

impl Failure {
    fn new(status: StatusCode, code: &'static str, say: impl Into<Said>) -> Failure {
        Failure { status, code, say: say.into() }
    }

    fn bad(say: impl Into<Said>) -> Failure {
        Failure::new(StatusCode::BAD_REQUEST, "invalid", say)
    }

    fn missing(key: &'static str) -> Failure {
        Failure::new(StatusCode::NOT_FOUND, "not_found", Said::new(key))
    }

    fn upstream(say: impl Into<Said>) -> Failure {
        Failure::new(StatusCode::BAD_GATEWAY, "upstream", say)
    }

    fn internal(say: impl Into<Said>) -> Failure {
        Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", say)
    }
}

impl From<EditError> for Failure {
    fn from(e: EditError) -> Failure {
        match e {
            EditError::Conflict => {
                Failure::new(StatusCode::CONFLICT, "conflict", Said::new("error.config_conflict"))
            }
            EditError::Broken(why) => {
                let say = Said::new("error.config_broken").with("detail", why);
                Failure::new(StatusCode::CONFLICT, "config_broken", say)
            }
            EditError::Invalid(say) => Failure::bad(say),
            EditError::Missing(say) => Failure::new(StatusCode::NOT_FOUND, "not_found", say),
            EditError::Disk(why) => Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "disk", why),
        }
    }
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, Failure> {
    // 空正文当作空对象，省得没有参数的操作也要写 {}。
    let body = if body.is_empty() { b"{}" } else { body };
    serde_json::from_slice(body).map_err(|e| Failure::bad(Said::new("error.body_invalid").with("detail", e.to_string())))
}

/// 网址里的 `%XX`。坏的 `%` 原样留着。
fn decode(text: &str) -> Result<String, Failure> {
    let decoded = percent_encoding::percent_decode_str(text).decode_utf8();
    decoded.map(|text| text.into_owned()).map_err(|_| Failure::bad(Said::new("error.url_escape")))
}

/// Host 去掉端口。
fn host_name(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    }
}

fn is_local(name: &str) -> bool {
    matches!(name, "127.0.0.1" | "localhost" | "[::1]")
}

/// 请求是不是这台电脑上的浏览器发的：对端是回环地址，Host 是本机名（不算用户允许的别名）。
fn this_machine(headers: &HeaderMap, allowed_hosts: &[String], loopback: bool) -> bool {
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    loopback && same_site(headers, allowed_hosts) && host.is_some_and(|host| is_local(host_name(host)))
}

/// 页名拼进网址 `#` 后面交给 ShellExecuteW 打开，不经过 cmd。只收页名和编码后的参数用得到的字符，没有空格和引号。
fn page_name(body: &[u8]) -> Result<String, Failure> {
    #[derive(Deserialize)]
    struct Page {
        open: String,
    }
    let Page { open } = parse(body)?;
    if !open.bytes().all(|b| b.is_ascii_alphanumeric() || b"/?=&_-%.".contains(&b)) {
        return Err(query::invalid("open", &open));
    }
    Ok(open)
}

/// 让托盘程序在默认浏览器里打开带一次性票的页面。
fn show_page(app: &App, page: String) -> Result<(), Failure> {
    let open = app.panel.get().ok_or_else(|| Failure::missing("error.panel_missing"))?;
    open(page).map_err(|e| Failure::internal(Said::new("error.panel_silent").with("detail", e.to_string())))
}

/// 不带令牌就能让这台电脑打开管理页。回答里绝不带令牌、票或网址：局域网设备能伪造 Host，本机反向代理会把
/// 外来连接变成回环，所以就算被外面的人调到，最多是这台电脑弹一个网页，拿不到权限。
async fn open_session(app: &App, headers: &HeaderMap, loopback: bool, body: Incoming) -> Outcome {
    if !this_machine(headers, &app.config().allowed_hosts, loopback) || app.panel.get().is_none() {
        return Err(Failure::new(StatusCode::FORBIDDEN, "forbidden", Said::new("error.forbidden")));
    }
    let body = Limited::new(body, 4096).collect().await;
    let body = body.map_err(|e| Failure::bad(Said::new("error.body_unread").with("detail", e.to_string())))?.to_bytes();
    let page = page_name(&body)?;
    if !app.may_open() {
        return Err(Failure::new(StatusCode::TOO_MANY_REQUESTS, "too_soon", Said::new("error.panel_recent")));
    }
    show_page(app, page)?;
    Ok(json!({}))
}

/// 挡住别的网页和 DNS 重绑定：Host 必须是本机或用户允许的名字，Origin 要么没有，要么就是它自己。
fn same_site(headers: &HeaderMap, allowed_hosts: &[String]) -> bool {
    let Some(host) = headers.get(HOST).and_then(|v| v.to_str().ok()) else { return false };
    let name = host_name(host);
    let local = is_local(name);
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
    let refused = || Failure::new(StatusCode::FORBIDDEN, "forbidden", Said::new("error.forbidden"));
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
    Failure::missing("error.client_missing")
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
        return Err(Failure::bad(Said::new("error.client_key_given")));
    }
    if app.config().clients.iter().any(|c| c.id == id) {
        return Err(Failure::new(
            StatusCode::CONFLICT,
            "exists",
            Said::new("error.client_exists").with("id", id),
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
        _ => Err(Failure::new(StatusCode::CONFLICT, "key_lost", Said::new("error.key_lost"))),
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
                    return Err(EditError::Invalid(Said::new("config.header_masked").with("name", *name)));
                }
                None => {}
            }
            return Ok(());
        }
        _ => return Ok(()),
    };
    *text = unmask_proxy(text, real.map(String::as_str)).map_err(EditError::invalid)?;
    Ok(())
}

fn patch_config(app: &Arc<App>, patch: Patch) -> Outcome {
    let Some(revision) = patch.revision else {
        return Err(Failure::bad(Said::new("error.revision_missing")));
    };
    let listen = app.config().listen.clone();
    app.update(Some(revision), |draft| {
        patch.set.into_iter().try_for_each(|(path, mut value)| {
            let parts = config::split(&path);
            let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
            unmask(&draft.now, &parts, &mut value)?;
            draft.set_path(&path, &value)
        })?;
        draft.follow_address()?;
        // 原来手动排的站点里，刚改成按倍率排的现在排好；还是手动的不会动。
        let manual: Vec<u32> = draft.now.sites.iter().filter(|s| s.order == SiteOrder::Manual).map(|s| s.id).collect();
        manual.into_iter().try_for_each(|site| draft.arrange(site, &[]))
    })?;
    app.warm();
    let now = app.config();
    Ok(json!({ "revision": now.revision, "restart_required": now.listen != listen }))
}

fn backups(app: &App) -> Outcome {
    let all = app.backups().map_err(|e| Failure::internal(Said::new("error.backups_read").with("detail", e.to_string())))?;
    Ok(json!({ "items": all }))
}

/// 撤销删除。`channel` 空着时 `ids` 是渠道，否则是这个渠道的账号。删的是站点时 `site` 是它，`ids` 是它的渠道。
#[derive(Deserialize)]
struct Undelete {
    channel: Option<u32>,
    ids: BTreeSet<u32>,
    site: Option<u32>,
}

fn undelete(app: &Arc<App>, back: Undelete) -> Outcome {
    app.put_back(back.channel, &back.ids, back.site)?;
    app.warm();
    Ok(json!({ "revision": app.config().revision }))
}

#[derive(Deserialize)]
struct Preview {
    name: String,
    pattern: String,
}

/// 这个模型的规则存成 `pattern` 后，渠道列出的名字里哪些归到它。
fn preview(app: &App, ask: Preview) -> Outcome {
    let snapshot = app.snapshot();
    let models = snapshot
        .routes
        .index
        .preview(&snapshot.plugins.models(), &snapshot.config.names, &ask.name, &ask.pattern)
        .map_err(Failure::bad)?;
    Ok(json!({ "models": models }))
}

async fn dispatch(app: &Arc<App>, method: &str, path: &[&str], query: Option<&str>, body: &[u8]) -> Outcome {
    let id = |s: &str| s.parse::<u32>().map_err(|_| Failure::missing("error.id_invalid"));
    match (method, path) {
        ("GET", ["state"]) => Ok(state::state(app)),
        ("PATCH", ["config"]) => patch_config(app, parse(body)?),
        ("POST", ["config", "undelete"]) => undelete(app, parse(body)?),
        ("GET", ["config", "backups"]) => backups(app),
        ("POST", ["names", "preview"]) => preview(app, parse(body)?),
        ("POST", ["config", "backups", n, "restore"]) => {
            app.restore(n.parse().map_err(|_| Failure::missing("error.backup_missing"))?)?;
            Ok(json!({ "revision": app.config().revision }))
        }

        ("GET", ["sites"]) => Ok(sites::list(app)),
        ("POST", ["sites", "look"]) => sites::look(app, parse(body)?).await,
        // 另起任务：页面关了、等到超时了，也要做完。
        ("POST", ["sites", "import"]) => {
            tokio::spawn(sites::import(app.clone(), parse(body)?)).await.map_err(sites::crashed)?
        }
        ("POST", ["sites", "stop"]) => Ok(sites::stop(app)),
        ("POST", ["sites", n, "login"]) => tokio::spawn(sites::log_in(app.clone(), id(n)?, parse(body)?)).await.map_err(sites::crashed)?,
        ("POST", ["sites", n, "sync"]) => tokio::spawn(sites::sync(app.clone(), id(n)?)).await.map_err(sites::crashed)?,
        ("POST", ["try"]) => trial::run(app, parse(body)?).await,
        ("POST", ["discover"]) => upstreams::discover_address(app, parse(body)?).await,
        ("POST", ["upstreams"]) => upstreams::create(app, parse(body)?).await,
        ("POST", ["upstreams", n, "spend"]) => upstreams::spend(app, id(n)?).await,
        ("POST", ["upstreams", n, "rediscover"]) => upstreams::rediscover(app, id(n)?).await,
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
        ("POST", ["login", ticket, "device"]) => {
            let status = app.logins.device(ticket).await;
            status.map(|status| json!(status)).map_err(|why| Failure::new(StatusCode::BAD_GATEWAY, "login", why))
        }

        ("DELETE", ["accounts", n]) => accounts::delete(app, id(n)?),
        ("POST", ["accounts", n, action @ ("reset" | "refresh" | "quota" | "reset-credit")]) => {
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

        ("GET", ["requests"]) => query::requests(app, query),
        ("GET", ["requests", "totals"]) => query::totals(app, query),
        ("GET", ["requests", "values"]) => query::values(app, query),
        ("GET", ["requests", id]) => query::request(app, id),
        ("POST", ["requests", id, "cost"]) => query::reprice(app, id),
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
        ("GET", ["guard"]) => plugins::guard(app).await,

        ("GET", ["plugins"]) => Ok(plugins::list(app)),
        ("POST", ["plugins", "resume"]) => plugins::resume(app),
        ("POST", ["plugins", id, "enable"]) => plugins::enable(app, &decode(id)?, &parse(body)?),
        ("POST", ["plugins", id, "disable"]) => plugins::disable(app, &decode(id)?),
        ("POST", ["plugins", id, "action", name]) => plugins::action(app, &decode(id)?, &decode(name)?, body).await,
        ("DELETE", ["plugins", id]) => plugins::uninstall(app, &decode(id)?),
        ("GET", ["plugins", id, "view", at]) => query::plugin_view(app, &decode(id)?, at, query),
        _ => Err(Failure::missing("error.api_missing")),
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
    let refused = || Failure::new(StatusCode::FORBIDDEN, "ticket", Said::new("error.ticket_used"));
    if !same_site(headers, &app.config().allowed_hosts) {
        return Err(refused());
    }
    let body = Limited::new(body, 1024).collect().await;
    let body = body.map_err(|e| Failure::bad(Said::new("error.body_unread").with("detail", e.to_string())))?.to_bytes();
    let token = app.redeem(&parse::<Ticket>(&body)?.ticket).ok_or_else(refused)?;
    Ok(json!({ "token": token }))
}

async fn answer(
    app: &Arc<App>,
    parts: &Parts,
    path: &[&str],
    loopback: bool,
    ui_digest: Option<&str>,
    body: Incoming,
) -> Result<Answer, Failure> {
    // 还没有口令，只查来源。
    if (parts.method.as_str(), path) == ("POST", &["session"][..]) {
        return session(app, &parts.headers, body).await.map(Answer::Key);
    }
    // 登录页要知道能给哪种登录办法，也显示版本号，所以没登录就能看到版本。
    if (parts.method.as_str(), path) == ("GET", &["session"][..]) {
        let config = app.config();
        if !same_site(&parts.headers, &config.allowed_hosts) {
            return Err(Failure::new(StatusCode::FORBIDDEN, "forbidden", Said::new("error.forbidden")));
        }
        let local = this_machine(&parts.headers, &config.allowed_hosts, loopback);
        let tray = local && app.panel.get().is_some();
        return Ok(Answer::Json(json!({
            "tray": tray, "local": local, "language": config.language,
            "version": env!("ELAINA_VERSION"), "ui_digest": ui_digest,
        })));
    }
    if (parts.method.as_str(), path) == ("POST", &["session", "open"][..]) {
        return open_session(app, &parts.headers, loopback, body).await.map(Answer::Json);
    }
    let caller = caller(app, &parts.headers)?;
    if caller == Caller::Detector && !matches!(path, ["facts" | "findings"]) {
        return Err(Failure::new(StatusCode::FORBIDDEN, "detector_only", Said::new("error.detector_only")));
    }
    match (parts.method.as_str(), path) {
        ("GET", ["live"]) => {
            let token = parts.headers.get("x-elaina-admin").and_then(|v| v.to_str().ok());
            return Ok(Answer::Live(live::open(app, token.filter(|token| *token != app.admin_token), ui_digest)));
        }
        ("GET", ["clients", id, "key"]) => return client_key(app, &decode(id)?).map(Answer::Key),
        _ => {}
    }
    let body = Limited::new(body, MAX_BODY).collect().await;
    let body = body.map_err(|e| Failure::bad(Said::new("error.body_unread").with("detail", e.to_string())))?.to_bytes();
    if let ["phone"] = path {
        return phone::handle(app, parts.method.as_str()).await.map(Answer::Key);
    }
    // 用的是这台电脑的管理口令，不是手机口令。
    let local = parts.headers.get("x-elaina-admin").is_some_and(|token| token == app.admin_token.as_str());
    // 回答里是凭据明文，走不打码的回复（带 no-store，不进日志）。
    if let ("POST", ["accounts", n, "secret"]) = (parts.method.as_str(), path) {
        let id = n.parse().map_err(|_| Failure::missing("error.id_invalid"))?;
        return accounts::secret(app, id, local, parse(&body)?).map(Answer::Key);
    }
    if let ("POST", ["panel"]) = (parts.method.as_str(), path) {
        let page = page_name(&body)?;
        // 手机口令不能动电脑上的窗口。
        if !local {
            return Err(Failure::missing("error.panel_missing"));
        }
        show_page(app, page)?;
        return Ok(Answer::Json(json!({})));
    }
    if let ("POST", ["update", "install"]) = (parts.method.as_str(), path) {
        let ticket = update::install(app).map_err(|why| Failure::new(StatusCode::CONFLICT, "update", why))?;
        // 手机口令重启后照样能用，也不能拿它换到管理口令。
        return Ok(Answer::Key(json!({ "ticket": local.then_some(ticket) })));
    }
    dispatch(app, parts.method.as_str(), path, parts.uri.query(), &body).await.map(Answer::Json)
}

pub(crate) async fn handle(
    app: Arc<App>, request: Request<Incoming>, loopback: bool, ui_digest: Option<&str>,
) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let path: Vec<&str> = parts.uri.path().strip_prefix("/api/").unwrap_or_default().split('/').collect();
    let (status, mut body) = match answer(&app, &parts, &path, loopback, ui_digest, body).await {
        Ok(Answer::Live(response)) => return response,
        Ok(Answer::Key(key)) => return no_store(json_reply(StatusCode::OK, &key)),
        Ok(Answer::Json(value)) => (StatusCode::OK, value),
        Err(e) => (e.status, json!({ "error": { "code": e.code, "say": e.say } })),
    };
    app.secrets.mask_json(&mut body);
    no_store(json_reply(status, &body))
}

fn no_store(mut response: Response<Body>) -> Response<Body> {
    response.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
