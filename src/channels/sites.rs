//! new-api 和 sub2api 站点的接口：认出是哪一种、登录、列分组和密钥、建密钥。
//! 字段出处见 docs/plans/91-backend-backlog.md“站点导入”。
use std::time::Duration;

use bytes::Bytes;
use hyper::Method;
use hyper::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde_json::{Value, json};

use crate::channels::discover::exchange;
use crate::config::SiteKind;
use crate::forward::upstream::HttpClient;
use crate::said::Said;

const LIMIT: Duration = Duration::from_secs(20);
const PAGE: usize = 100;

pub(crate) struct Group {
    pub(crate) name: String,
    /// sub2api 的分组编号；new-api 按名字认，这里是 0。
    id: i64,
    /// 读不到，或是 new-api 的 auto，就没有。
    pub(crate) ratio: Option<f64>,
    pub(crate) description: String,
}

pub(crate) struct Token {
    id: i64,
    pub(crate) group: String,
    /// new-api 的列表只给打过码的，这里是空的，用 `Site::key` 取。
    key: String,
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
    async fn ask(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Said> {
        let answer = call(&self.client, &self.base, method, path, &self.headers, body).await?;
        unwrap(self.kind, path, answer)
    }

    async fn get(&self, path: &str) -> Result<Value, Said> {
        self.ask(Method::GET, path, None).await
    }

    pub(crate) async fn groups(&self) -> Result<Vec<Group>, Said> {
        match self.kind {
            // controller/group.go:26。
            SiteKind::NewApi => {
                let data = self.get("/api/user/self/groups").await?;
                let all = data.as_object().ok_or_else(|| Said::new("site.bad_answer").with("path", "/api/user/self/groups").with("status", 200))?;
                Ok(all
                    .iter()
                    .filter(|(name, _)| *name != "auto")
                    .map(|(name, group)| Group {
                        name: name.clone(),
                        id: 0,
                        ratio: group["ratio"].as_f64(),
                        description: group["desc"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect())
            }
            // internal/handler/api_key_handler.go:322、344；dto/types.go:93。用户专属倍率盖过分组的。
            SiteKind::Sub2api => {
                let data = self.get("/api/v1/groups/available").await?;
                let rates = self.get("/api/v1/groups/rates").await?;
                let all = data.as_array().ok_or_else(|| Said::new("site.bad_answer").with("path", "/api/v1/groups/available").with("status", 200))?;
                Ok(all
                    .iter()
                    .filter_map(|group| {
                        let id = group["id"].as_i64()?;
                        Some(Group {
                            name: group["name"].as_str()?.to_owned(),
                            id,
                            ratio: rates[id.to_string().as_str()].as_f64().or_else(|| group["rate_multiplier"].as_f64()),
                            description: group["description"].as_str().unwrap_or_default().to_owned(),
                        })
                    })
                    .collect())
            }
        }
    }

    /// new-api 一个分组里能用的模型（controller/user.go:638）。sub2api 要拿密钥问 `/v1/models`，建成渠道后的探测会做。
    pub(crate) async fn models(&self, group: &str) -> Result<Vec<String>, Said> {
        if self.kind == SiteKind::Sub2api {
            return Ok(Vec::new());
        }
        let group = percent_encoding::utf8_percent_encode(group, percent_encoding::NON_ALPHANUMERIC);
        let data = self.get(&format!("/api/user/self/models?group={group}")).await?;
        Ok(data.as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_owned)).collect())
    }

    /// 启用着的密钥。`groups` 用来把 sub2api 的分组编号换成名字。时间 O(密钥数 × 分组数)。
    pub(crate) async fn tokens(&self, groups: &[Group]) -> Result<Vec<Token>, Said> {
        // new-api 没指定分组的密钥走用户自己的分组。
        let own = match self.kind {
            SiteKind::NewApi => self.get("/api/user/self").await?["group"].as_str().unwrap_or_default().to_owned(),
            SiteKind::Sub2api => String::new(),
        };
        let mut all = Vec::new();
        for page in 1.. {
            // new-api: controller/token.go:132、model/token.go:17；sub2api: routes/user.go:85、dto/types.go:56。
            let path = match self.kind {
                SiteKind::NewApi => format!("/api/token/?p={page}&page_size={PAGE}"),
                SiteKind::Sub2api => format!("/api/v1/keys?page={page}&page_size={PAGE}"),
            };
            let data = self.get(&path).await?;
            let items = data["items"].as_array().ok_or_else(|| Said::new("site.bad_answer").with("path", path.as_str()).with("status", 200))?;
            all.extend(items.iter().filter_map(|item| {
                let id = item["id"].as_i64()?;
                match self.kind {
                    SiteKind::NewApi => {
                        let group = item["group"].as_str().filter(|g| !g.is_empty()).unwrap_or(&own).to_owned();
                        (item["status"].as_i64() == Some(1)).then(|| Token { id, group, key: String::new() })
                    }
                    SiteKind::Sub2api => {
                        let group = groups.iter().find(|g| Some(g.id) == item["group_id"].as_i64())?.name.clone();
                        let key = item["key"].as_str()?.to_owned();
                        (item["status"].as_str() == Some("active")).then(|| Token { id, group, key })
                    }
                }
            }));
            // 站点可能把每页条数压小，所以看总数。
            let total = data["total"].as_u64().unwrap_or_default();
            if items.is_empty() || (page as u64).saturating_mul(items.len() as u64) >= total {
                break;
            }
        }
        Ok(all)
    }

    /// 一把密钥的明文。new-api: controller/token.go:190。
    pub(crate) async fn key(&self, token: &Token) -> Result<String, Said> {
        if self.kind == SiteKind::Sub2api {
            return Ok(token.key.clone());
        }
        let path = format!("/api/token/{}/key", token.id);
        let data = self.ask(Method::POST, &path, None).await?;
        let key = data["key"].as_str().ok_or_else(|| Said::new("site.bad_answer").with("path", path.as_str()).with("status", 200))?;
        Ok(if key.starts_with("sk-") { key.to_owned() } else { format!("sk-{key}") })
    }

    /// 在这个分组里新建一把密钥。new-api 的回答里没有新密钥，回空，要再列一次才拿得到。
    pub(crate) async fn make(&self, group: &Group) -> Result<Option<String>, Said> {
        let name: String = format!("elainahub-{}", group.name).chars().take(30).collect();
        match self.kind {
            // controller/token.go:299。
            SiteKind::NewApi => {
                let body = json!({ "name": name, "group": group.name, "unlimited_quota": true, "expired_time": -1 });
                self.ask(Method::POST, "/api/token/", Some(body)).await?;
                Ok(None)
            }
            // internal/handler/api_key_handler.go:34。
            SiteKind::Sub2api => {
                let body = json!({ "name": name, "group_id": group.id });
                let data = self.ask(Method::POST, "/api/v1/keys", Some(body)).await?;
                data["key"].as_str().map(|key| Some(key.to_owned())).ok_or_else(|| Said::new("site.key_unmade"))
            }
        }
    }

    /// 这个分组里已有的第一把密钥，没有就新建一把。
    pub(crate) async fn key_for(&self, groups: &[Group], tokens: &[Token], group: &Group) -> Result<String, Said> {
        if tokens.iter().any(|t| t.group == group.name) {
            return self.key_in(tokens, &group.name).await;
        }
        match self.make(group).await? {
            Some(key) => Ok(key),
            None => self.key_in(&self.tokens(groups).await?, &group.name).await,
        }
    }

    /// 这个分组里第一把密钥的明文。
    pub(crate) async fn key_in(&self, tokens: &[Token], group: &str) -> Result<String, Said> {
        let token = tokens.iter().find(|t| t.group == group).ok_or_else(|| Said::new("site.key_unmade"))?;
        self.key(token).await
    }
}
