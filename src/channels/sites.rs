//! new-api 和 sub2api 站点的接口：认出是哪一种、登录、列分组和已有的密钥。只读，不在站点上建、改、删任何东西。
//! 字段出处见 docs/plans/91-backend-backlog.md“站点导入”。
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use bytes::Bytes;
use hyper::Method;
use hyper::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde_json::{Value, json};

use crate::channels::discover::{exchange, key_models};
use crate::config::SiteKind;
use crate::forward::upstream::HttpClient;
use crate::said::Said;

const LIMIT: Duration = Duration::from_secs(20);
/// 一页列多少，也是 new-api 一次最多给几把明文。
pub(crate) const PAGE: usize = 100;

pub(crate) struct Group {
    pub(crate) name: String,
    /// sub2api 的分组编号；new-api 按名字认，这里是 0。
    id: i64,
    /// 读不到，或是 new-api 的 auto，就没有。
    pub(crate) ratio: Option<f64>,
    /// sub2api 的接口种类；new-api 没有，是空的。
    pub(crate) platform: String,
}

pub(crate) struct Token {
    pub(crate) id: i64,
    pub(crate) name: String,
    /// 分组名。sub2api 的分组认不出来时是空的。
    pub(crate) group: String,
    /// 启用着。
    pub(crate) live: bool,
    /// 站点列出来的样子，new-api 的打过码。明文用 `Site::key` 取。
    pub(crate) key: String,
}

impl Token {
    /// 打过码的只比看得见的头尾，至少要看得见 8 个字符才算。
    pub(crate) fn is(&self, key: &str) -> bool {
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
pub(crate) struct Site {
    client: HttpClient,
    base: String,
    pub(crate) kind: SiteKind,
    headers: HeaderMap,
}

async fn call(
    client: &HttpClient,
    base: &str,
    method: Method,
    path: &str,
    headers: &HeaderMap,
    body: Option<Value>,
) -> Result<(u16, Option<Value>), Said> {
    let url = format!("{base}{path}");
    let body = body.map_or_else(Bytes::new, |body| Bytes::from(body.to_string()));
    let reply = exchange(client, method, &url, headers.clone(), body, LIMIT, None)
        .await
        .map_err(|failure| Said::new("site.request_failed").with("path", path).with("detail", failure.message))?;
    Ok((reply.status, reply.json()))
}

/// 两家的外壳：new-api 是 `success`，sub2api 是 `code == 0`，内容都在 `data`。
fn unwrap(kind: SiteKind, path: &str, (status, body): (u16, Option<Value>)) -> Result<Value, Said> {
    let Some(mut body) = body else {
        return Err(Said::new("site.bad_answer").with("path", path).with("status", status));
    };
    let ok = match kind {
        SiteKind::NewApi => body["success"].as_bool() == Some(true),
        SiteKind::Sub2api => body["code"].as_i64() == Some(0),
    };
    if !ok {
        let detail = body["message"].as_str().unwrap_or_default();
        return Err(Said::new("site.refused").with("path", path).with("status", status).with("detail", detail));
    }
    Ok(body["data"].take())
}

/// 认出是哪一种，再登录。`user` 为空时 `secret` 是访问令牌，否则是密码。
/// 要验证码或两步验证的直接报错，让用户改用令牌。
pub(crate) async fn connect(
    client: HttpClient,
    base: &str,
    user: &str,
    user_id: Option<u64>,
    secret: &str,
) -> Result<Site, Said> {
    let none = HeaderMap::new();
    // new-api: router/api-router.go:28；sub2api 的公开设置在 /api/v1/settings/public。
    let status = call(&client, base, Method::GET, "/api/status", &none, None).await?;
    let (kind, public) = match unwrap(SiteKind::NewApi, "/api/status", status) {
        Ok(data) if data.get("quota_per_unit").is_some() => (SiteKind::NewApi, data),
        _ => {
            let path = "/api/v1/settings/public";
            let settings = call(&client, base, Method::GET, path, &none, None).await?;
            let data = unwrap(SiteKind::Sub2api, path, settings).map_err(|why| Said::new("site.unknown_kind").with("why", why))?;
            (SiteKind::Sub2api, data)
        }
    };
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
        let answer = call(&client, base, Method::POST, path, &none, Some(body)).await?;
        let data = unwrap(kind, path, answer)?;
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
    Ok(Site { client, base: base.to_owned(), kind, headers })
}

impl Site {
    async fn get(&self, path: &str) -> Result<Value, Said> {
        let answer = call(&self.client, &self.base, Method::GET, path, &self.headers, None).await?;
        unwrap(self.kind, path, answer)
    }

    pub(crate) async fn groups(&self) -> Result<Vec<Group>, Said> {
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
                let data = self.get("/api/v1/groups/available").await?;
                let rates = self.get("/api/v1/groups/rates").await?;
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

    /// 一个分组能用的模型。new-api 按分组问（controller/user.go:638），sub2api 拿这个分组的一把密钥问 `/v1/models`。
    pub(crate) async fn models(&self, group: &Group, key: &str) -> Result<Vec<String>, Said> {
        if self.kind == SiteKind::Sub2api {
            return key_models(&self.client, &self.base, key).await;
        }
        let group = percent_encoding::utf8_percent_encode(&group.name, percent_encoding::NON_ALPHANUMERIC);
        let data = self.get(&format!("/api/user/self/models?group={group}")).await?;
        Ok(data.as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_owned)).collect())
    }

    /// 全部密钥，停用的也在。`groups` 用来把 sub2api 的分组编号换成名字。没列全就报错，不当成被删了。
    /// 时间 O(密钥数 × 分组数)。
    pub(crate) async fn tokens(&self, groups: &[Group]) -> Result<Vec<Token>, Said> {
        // new-api 没指定分组的密钥走用户自己的分组。
        let own = match self.kind {
            SiteKind::NewApi => self.get("/api/user/self").await?["group"].as_str().unwrap_or_default().to_owned(),
            SiteKind::Sub2api => String::new(),
        };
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
                    SiteKind::NewApi => {
                        let group = Some(text("group")).filter(|g| !g.is_empty()).unwrap_or_else(|| own.clone());
                        (group, item["status"].as_i64().is_none_or(|s| s == 1))
                    }
                    SiteKind::Sub2api => {
                        let group = groups.iter().find(|g| Some(g.id) == item["group_id"].as_i64());
                        let group = group.map(|g| g.name.clone()).unwrap_or_default();
                        (group, item["status"].as_str().is_none_or(|s| s == "active"))
                    }
                };
                all.push(Token { id, name: text("name"), group, live, key: text("key") });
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
        let status = answer.0;
        if status == 429 {
            return Err(Said::new("site.key_limited"));
        }
        let data = unwrap(self.kind, path, answer).ok();
        data.as_ref().and_then(take).ok_or_else(|| Said::new("site.key_refused").with("path", path).with("status", status))
    }

    /// 一次取多把明文，最多 `PAGE` 把。new-api: controller/token.go:544。旧版没有这个接口。
    pub(crate) async fn batch(&self, ids: &[i64]) -> Result<BTreeMap<i64, String>, Said> {
        let read = |data: &Value| {
            let keys = data["keys"].as_object()?;
            Some(keys.iter().filter_map(|(id, key)| Some((id.parse().ok()?, prefixed(key.as_str()?)))).collect())
        };
        self.reveal("/api/token/batch/keys", Some(json!({ "ids": ids })), read).await
    }

    /// 一把密钥的明文。new-api: controller/token.go:190。
    pub(crate) async fn key(&self, id: i64) -> Result<String, Said> {
        self.reveal(&format!("/api/token/{id}/key"), None, |data| data["key"].as_str().map(prefixed)).await
    }
}

/// new-api 存的密钥不带开头的 `sk-`。
fn prefixed(key: &str) -> String {
    if key.starts_with("sk-") { key.to_owned() } else { format!("sk-{key}") }
}
