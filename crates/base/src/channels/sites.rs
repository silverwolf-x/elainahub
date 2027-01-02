//! new-api 和 sub2api 站点的接口：认出是哪一种、登录、列分组和已有的密钥。只读，不在站点上建、改、删任何东西。
//! 字段出处见 docs/plans/91-backend-backlog.md“站点导入”。
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use hyper::Method;
use hyper::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde_json::{Value, json};

use crate::accounts::balance::{self, Balance};
use crate::channels::discover::{Reply, exchange, key_models};
use crate::config::SiteKind;
use crate::forward::upstream::HttpClient;
use crate::said::Said;

const LIMIT: Duration = Duration::from_secs(20);
/// 一页列多少，也是 new-api 一次最多给几把明文。
pub const PAGE: usize = 100;

pub struct Group {
    pub name: String,
    /// sub2api 的分组编号；new-api 按名字认，这里是 0。
    id: i64,
    /// 读不到，或是 new-api 的 auto，就没有。
    pub ratio: Option<f64>,
    /// sub2api 的接口种类；new-api 没有，是空的。
    pub platform: String,
}

#[derive(Clone)]
pub struct Token {
    pub id: i64,
    pub name: String,
    /// sub2api 只给分组编号，`Site::list` 换成名字。
    group_id: Option<i64>,
    /// 分组名。sub2api 的分组认不出来时是空的。
    pub group: String,
    /// 启用着。
    pub live: bool,
    /// 站点列出来的样子，new-api 的打过码。明文用 `Site::key` 取。
    pub key: String,
}

impl Token {
    /// 没选分组。sub2api 给了分组编号却认不出名字的，是分组没了，不算。
    pub fn ungrouped(&self) -> bool {
        self.group.is_empty() && self.group_id.is_none()
    }

    /// 打过码的只比看得见的头尾，至少要看得见 8 个字符才算。
    pub fn is(&self, key: &str) -> bool {
        let bare = |k: &str| k.strip_prefix("sk-").unwrap_or(k).to_owned();
        let (listed, key) = (bare(&self.key), bare(key));
        match (listed.find('*'), listed.rfind('*')) {
            (Some(from), Some(to)) => {
                let (head, tail) = (&listed[..from], &listed[to + 1..]);
                head.len() + tail.len() >= 8 && key.starts_with(head) && key.ends_with(tail)
            }
            _ => listed == key,
        }
    }
}

/// 登录过的站点。
pub struct Site {
    client: HttpClient,
    base: String,
    pub kind: SiteKind,
    /// new-api 多少额度合 1 美元；sub2api 没有。
    per_unit: Option<f64>,
    headers: HeaderMap,
    /// 登录换来的会话令牌，或者用户给的访问令牌。给报错打码用。
    pub session: String,
}

/// 列密钥时登录好的会话，留给紧接着的导入用。只放内存，不写日志，也不返回给页面。
pub struct Looked {
    /// 地址、账号、密码和代理的摘要，都一样才能用。
    pub mark: [u8; 32],
    pub site: Arc<Site>,
    pub at: Instant,
}

/// 一个站点的余额和查它用的会话。只在内存里。
#[derive(Default)]
pub struct Wallet {
    pub pending: Option<Arc<()>>,
    /// 登录好的会话和它的摘要，下一轮接着用。
    pub session: Option<([u8; 32], Arc<Site>)>,
    /// 还没查过是空的。
    pub balance: Option<Balance>,
    /// 连续查不到几次。
    pub failed: u32,
}

async fn call(
    client: &HttpClient,
    base: &str,
    method: Method,
    path: &str,
    headers: &HeaderMap,
    body: Option<Value>,
) -> Result<Reply, Said> {
    let url = format!("{base}{path}");
    let body = body.map_or_else(Bytes::new, |body| Bytes::from(body.to_string()));
    exchange(client, method, &url, headers.clone(), body, LIMIT, None)
        .await
        .map_err(|failure| {
            if failure.status == 0 {
                Said::new("site.request_failed").with("path", path).with("detail", failure.message)
            } else if (200..300).contains(&failure.status) {
                Said::new("site.read_failed").with("path", path).with("status", failure.status).with("detail", failure.message)
            } else {
                Said::new("site.http_status").with("path", path).with("status", failure.status)
            }
        })
}

/// 两家的外壳：new-api 是 `success`，sub2api 是 `code == 0`，内容都在 `data`。
fn unwrap(kind: SiteKind, path: &str, reply: Reply, show_message: bool) -> Result<Value, Said> {
    let status = reply.status;
    let refused = |detail: &str| Said::new("site.refused").with("path", path).with("status", status).with("detail", detail);
    if !(200..300).contains(&status) {
        if show_message && path.ends_with("/login")
            && let Some(body) = reply.json()
            && let Some(detail) = body["message"].as_str().filter(|detail| !detail.is_empty())
        {
            return Err(refused(detail));
        }
        return Err(Said::new("site.http_status").with("path", path).with("status", status));
    }
    let Some(mut body) = reply.json() else {
        return Err(Said::new("site.bad_answer").with("path", path).with("status", status));
    };
    let ok = match kind {
        SiteKind::NewApi => body["success"].as_bool() == Some(true),
        SiteKind::Sub2api => body["code"].as_i64() == Some(0),
    };
    if !ok {
        if !show_message {
            return Err(Said::new("site.business_error").with("path", path).with("status", status));
        }
        return Err(refused(body["message"].as_str().unwrap_or_default()));
    }
    Ok(body["data"].take())
}

/// 认出是哪一种，和它的公开设置。两家的接口同时问，new-api 的先认。
async fn recognize(client: &HttpClient, base: &str) -> Result<(SiteKind, Value), Said> {
    let none = HeaderMap::new();
    let new_path = "/api/status";
    let sub_path = "/api/v1/settings/public";
    let mut status = pin!(call(client, base, Method::GET, new_path, &none, None));
    let mut settings = pin!(call(client, base, Method::GET, sub_path, &none, None));
    let mut early = None;
    let status = loop {
        tokio::select! {
            got = &mut status => break got,
            got = &mut settings, if early.is_none() => early = Some(got),
        }
    };
    let new_why = match status.and_then(|answer| {
        let status = answer.status;
        let data = unwrap(SiteKind::NewApi, new_path, answer, false)?;
        if data["quota_per_unit"].as_f64().is_some_and(|unit| unit > 0.0) {
            Ok(data)
        } else {
            Err(Said::new("site.unit_missing").with("path", new_path).with("status", status))
        }
    }) {
        Ok(data) => return Ok((SiteKind::NewApi, data)),
        Err(why) => why,
    };
    let settings = match early {
        Some(got) => got,
        None => settings.await,
    };
    settings
        .and_then(|answer| {
            let status = answer.status;
            let data = unwrap(SiteKind::Sub2api, sub_path, answer, false)?;
            if data.is_object() {
                Ok((SiteKind::Sub2api, data))
            } else {
                Err(Said::new("site.bad_answer").with("path", sub_path).with("status", status))
            }
        })
        .map_err(|why| Said::new("site.unknown_kind").with("new_api", new_why).with("sub2api", why))
}

/// 认出是哪一种，再登录。`user` 为空时 `secret` 是访问令牌，否则是密码。
/// 要验证码或两步验证的直接报错，让用户改用令牌。
pub async fn connect(
    client: HttpClient,
    base: &str,
    user: &str,
    user_id: Option<u64>,
    secret: &str,
) -> Result<Site, Said> {
    let (kind, public) = recognize(&client, base).await?;
    let token = if user.is_empty() {
        secret.to_owned()
    } else {
        let captcha = ["turnstile_check", "turnstile_enabled", "tencent_captcha_enabled"];
        if captcha.iter().any(|name| public[*name].as_bool() == Some(true)) {
            return Err(Said::new("site.captcha"));
        }
        // new-api: controller/user.go:63；sub2api: internal/handler/auth_handler.go:76、234。
        let (path, body) = match kind {
            SiteKind::NewApi => ("/api/user/login", json!({ "username": user, "password": secret })),
            SiteKind::Sub2api => ("/api/v1/auth/login", json!({ "email": user, "password": secret })),
        };
        let answer = call(&client, base, Method::POST, path, &HeaderMap::new(), Some(body)).await?;
        let data = unwrap(kind, path, answer, true)?;
        // new-api: service/login_verification.go:15；sub2api: auth_handler.go:286。
        if data.get("flow_token").is_some() || data["requires_2fa"].as_bool() == Some(true) {
            return Err(Said::new("site.two_factor"));
        }
        // new-api: service/auth_session.go:44。
        data["access_token"].as_str().ok_or_else(|| Said::new("site.no_token"))?.to_owned()
    };
    let mut headers = HeaderMap::new();
    let mut bearer = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Said::new("site.token_invalid"))?;
    bearer.set_sensitive(true);
    headers.insert(AUTHORIZATION, bearer);
    // 旧版 new-api 用访问令牌时还要用户编号，是站点要的头。
    if let Some(id) = user_id.filter(|_| kind == SiteKind::NewApi) {
        headers.insert("new-api-user", HeaderValue::from(id));
    }
    let per_unit = public["quota_per_unit"].as_f64().filter(|per| *per > 0.0);
    Ok(Site { client, base: base.to_owned(), kind, per_unit, headers, session: token })
}

impl Site {
    async fn get(&self, path: &str) -> Result<Value, Said> {
        let answer = call(&self.client, &self.base, Method::GET, path, &self.headers, None).await?;
        unwrap(self.kind, path, answer, true)
    }

    /// 登录账户自己的余额，一个请求。
    pub async fn balance(&self) -> Result<Balance, Said> {
        let bad = |path: &str| Said::new("site.bad_answer").with("path", path).with("status", 200);
        match self.kind {
            // new-api: controller/user.go:487、514，quota 是剩下的额度。
            SiteKind::NewApi => {
                let path = "/api/user/self";
                let me = self.get(path).await?;
                let per = self.per_unit.ok_or_else(|| Said::new("balance.unit_missing").with("status", 200))?;
                let left = me["quota"].as_f64().ok_or_else(|| bad(path))?;
                Ok(balance::wallet(left / per, me["used_quota"].as_f64().map(|used| used / per)))
            }
            // sub2api: internal/server/routes/auth.go:257，handler/auth_handler.go:423。
            SiteKind::Sub2api => {
                let path = "/api/v1/auth/me";
                let left = self.get(path).await?["balance"].as_f64().ok_or_else(|| bad(path))?;
                Ok(balance::wallet(left, None))
            }
        }
    }

    /// 全部分组和密钥，停用的密钥也在。互不等待，同时问。时间 O(分组数 + 密钥数)。
    pub async fn list(&self) -> Result<(Vec<Group>, Vec<Token>), Said> {
        // new-api 没指定分组的密钥走用户自己的分组。
        let own = async {
            Ok::<_, Said>(match self.kind {
                SiteKind::NewApi => self.get("/api/user/self").await?["group"].as_str().unwrap_or_default().to_owned(),
                SiteKind::Sub2api => String::new(),
            })
        };
        let (groups, mut tokens, own) = tokio::try_join!(self.groups(), self.tokens(), own)?;
        let names: HashMap<i64, &str> = groups.iter().map(|g| (g.id, g.name.as_str())).collect();
        for token in tokens.iter_mut().filter(|t| t.group.is_empty()) {
            let name = token.group_id.and_then(|id| names.get(&id).copied());
            token.group = name.unwrap_or(&own).to_owned();
        }
        Ok((groups, tokens))
    }

    async fn groups(&self) -> Result<Vec<Group>, Said> {
        match self.kind {
            // controller/group.go:26。
            SiteKind::NewApi => {
                let data = self.get("/api/user/self/groups").await?;
                let all = data.as_object().ok_or_else(|| Said::new("site.bad_answer").with("path", "/api/user/self/groups").with("status", 200))?;
                Ok(all
                    .iter()
                    .map(|(name, group)| Group {
                        name: name.clone(),
                        id: 0,
                        ratio: group["ratio"].as_f64(),
                        platform: String::new(),
                    })
                    .collect())
            }
            // internal/handler/api_key_handler.go:322、344；dto/types.go:93。用户专属倍率盖过分组的。
            SiteKind::Sub2api => {
                let (data, rates) =
                    tokio::try_join!(self.get("/api/v1/groups/available"), self.get("/api/v1/groups/rates"))?;
                let bad = || Said::new("site.bad_answer").with("path", "/api/v1/groups/available").with("status", 200);
                // 字段不全就报错：丢掉它，同步会当成分组没了。
                let read = |group: &Value| {
                    let id = group["id"].as_i64()?;
                    Some(Group {
                        name: group["name"].as_str()?.to_owned(),
                        id,
                        ratio: rates[id.to_string().as_str()].as_f64().or_else(|| group["rate_multiplier"].as_f64()),
                        platform: group["platform"].as_str().unwrap_or_default().to_owned(),
                    })
                };
                data.as_array().ok_or_else(bad)?.iter().map(|group| read(group).ok_or_else(bad)).collect()
            }
        }
    }

    /// 一个分组能用的模型。new-api 按分组问（router/api-router.go:101，controller/user.go:638），sub2api 拿这个分组的一把密钥问 `/v1/models`。
    pub async fn models(&self, group: &Group, key: &str) -> Result<Vec<String>, Said> {
        if self.kind == SiteKind::Sub2api {
            return key_models(&self.client, &self.base, key).await;
        }
        let group = percent_encoding::utf8_percent_encode(&group.name, percent_encoding::NON_ALPHANUMERIC);
        let data = self.get(&format!("/api/user/models?group={group}")).await?;
        // 一个模型都没有时是 null。别的样子是读不懂，不能当成没有模型。
        if !data.is_array() && !data.is_null() {
            return Err(Said::new("site.bad_answer").with("path", "/api/user/models").with("status", 200));
        }
        Ok(data.as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_owned)).collect())
    }

    /// 全部密钥，分组名还没补全。没列全就报错，不当成被删了。
    async fn tokens(&self) -> Result<Vec<Token>, Said> {
        let mut all = Vec::new();
        let mut seen = BTreeSet::new();
        for page in 1.. {
            // new-api: controller/token.go:132、model/token.go:17；sub2api: routes/user.go:85、dto/types.go:56。
            let path = match self.kind {
                SiteKind::NewApi => format!("/api/token/?p={page}&page_size={PAGE}"),
                SiteKind::Sub2api => format!("/api/v1/keys?page={page}&page_size={PAGE}"),
            };
            let bad = || Said::new("site.bad_answer").with("path", path.as_str()).with("status", 200);
            let data = self.get(&path).await?;
            let items = data["items"].as_array().ok_or_else(bad)?;
            let before = seen.len();
            for item in items {
                let id = item["id"].as_i64().ok_or_else(bad)?;
                if !seen.insert(id) {
                    continue;
                }
                let text = |field: &str| item[field].as_str().unwrap_or_default().to_owned();
                let (group, live) = match self.kind {
                    SiteKind::NewApi => (text("group"), item["status"].as_i64().is_none_or(|s| s == 1)),
                    SiteKind::Sub2api => (String::new(), item["status"].as_str().is_none_or(|s| s == "active")),
                };
                let group_id = item["group_id"].as_i64().filter(|_| self.kind == SiteKind::Sub2api);
                all.push(Token { id, name: text("name"), group_id, group, live, key: text("key") });
            }
            // 站点可能把每页条数压小，所以看总数；sub2api 有时只给总数的下限（pkg/response/response.go:31）。
            let exact = data["total_is_lower_bound"].as_bool() != Some(true);
            let total = data["total"].as_u64().filter(|_| exact);
            if total.is_some_and(|total| seen.len() as u64 >= total) || (items.is_empty() && total.is_none()) {
                break;
            }
            // 还没到总数就没有新的了，或者站点不认页码。
            if seen.len() == before {
                return Err(bad());
            }
        }
        Ok(all)
    }

    /// 读明文。失败只写路径和状态码：站点的原话里可能带着明文，这时还不知道该遮哪几个字。
    async fn reveal<T>(&self, path: &str, body: Option<Value>, take: impl Fn(&Value) -> Option<T>) -> Result<T, Said> {
        let answer = call(&self.client, &self.base, Method::POST, path, &self.headers, body).await?;
        let status = answer.status;
        if status == 429 {
            return Err(Said::new("site.key_limited"));
        }
        // new-api 的访问令牌要勾 api_key:reveal 才能读明文，没勾是 403；有的改过的站点只让网页登录的会话读。
        if status == 403 {
            return Err(Said::new("site.key_session"));
        }
        let data = unwrap(self.kind, path, answer, false)?;
        take(&data).ok_or_else(|| Said::new("site.key_refused").with("path", path).with("status", status))
    }

    /// 这个登录能不能读明文。发空的编号名单：new-api 先过限流和权限，再查参数，不会回明文；占一次读明文的限流次数。
    /// 403 是不让读；限流、旧版没有这个接口、网络错误是问不出来。sub2api 列出来的就是明文。
    pub async fn can_reveal(&self) -> Result<bool, Said> {
        if self.kind == SiteKind::Sub2api {
            return Ok(true);
        }
        let path = "/api/token/batch/keys";
        let answer = call(&self.client, &self.base, Method::POST, path, &self.headers, Some(json!({ "ids": [] }))).await?;
        match answer.status {
            403 => Ok(false),
            429 => Err(Said::new("site.key_limited")),
            200..300 if answer.json().is_some_and(|body| body["success"].is_boolean()) => Ok(true),
            status => Err(Said::new("site.bad_answer").with("path", path).with("status", status)),
        }
    }

    /// 一次取多把明文，最多 `PAGE` 把。new-api: controller/token.go:544。旧版没有这个接口。
    pub async fn batch(&self, ids: &[i64]) -> Result<BTreeMap<i64, String>, Said> {
        let read = |data: &Value| {
            let keys = data["keys"].as_object()?;
            Some(keys.iter().filter_map(|(id, key)| Some((id.parse().ok()?, prefixed(key.as_str()?)))).collect())
        };
        self.reveal("/api/token/batch/keys", Some(json!({ "ids": ids })), read).await
    }

    /// 一把密钥的明文。new-api: controller/token.go:190。
    pub async fn key(&self, id: i64) -> Result<String, Said> {
        self.reveal(&format!("/api/token/{id}/key"), None, |data| data["key"].as_str().map(prefixed)).await
    }
}

/// new-api 存的密钥不带开头的 `sk-`。
fn prefixed(key: &str) -> String {
    if key.starts_with("sk-") { key.to_owned() } else { format!("sk-{key}") }
}
