//! 渠道余额：每种接口登记一行，写明怎么认、取哪个地址、怎么读。查余额不花钱，不记请求。
//! 一次读取最多按表发几个 GET，和模型数、请求量无关。
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use hyper::Method;
use hyper::header::HeaderMap;
use serde::Serialize;
use serde_json::Value;

use crate::discover::{PROBE_TIMEOUT, auth_headers, exchange};
use crate::now_ms;
use crate::said::Said;
use crate::types::Protocol;
use crate::upstream::HttpClient;

/// 一次读到的余额。读不到时只有 `error`，数字都空着，绝不写 0。
#[derive(Clone, PartialEq, Debug, Default, Serialize)]
pub struct Balance {
    pub left: Option<f64>,
    pub used: Option<f64>,
    pub total: Option<f64>,
    pub currency: String,
    /// 剩得不多：不到 1 美元或 7 元，或不到已知总额的 5%。给“要留意的账号”用。
    pub low: bool,
    pub unlimited: bool,
    /// 读成功的接口，下次先试它。
    pub source: &'static str,
    pub checked_ms: i64,
    pub error: Option<Said>,
}

struct Kind {
    id: &'static str,
    /// 只对这个域名用；空串是按顺序试的中转站接口。
    host: &'static str,
    path: &'static str,
    read: fn(&Value) -> Option<Balance>,
}

const KINDS: &[Kind] = &[
    // https://api-docs.deepseek.com/api/get-user-balance
    Kind { id: "deepseek", host: "api.deepseek.com", path: "/user/balance", read: deepseek },
    // https://platform.moonshot.cn/docs/api/misc ；国内站人民币，国际站美元。
    Kind { id: "moonshot", host: "api.moonshot.cn", path: "/v1/users/me/balance", read: |b| moonshot(b, "CNY") },
    Kind { id: "moonshot", host: "api.moonshot.ai", path: "/v1/users/me/balance", read: |b| moonshot(b, "USD") },
    // https://openrouter.ai/docs/api-reference/api-keys/get-current-api-key
    Kind { id: "openrouter", host: "openrouter.ai", path: "/api/v1/key", read: openrouter },
    // https://docs.siliconflow.cn/cn/api-reference/userinfo/get-user-info
    Kind { id: "siliconflow", host: "api.siliconflow.cn", path: "/v1/user/info", read: |b| siliconflow(b, "CNY") },
    Kind { id: "siliconflow", host: "api.siliconflow.com", path: "/v1/user/info", read: |b| siliconflow(b, "USD") },
    // new-api: router/api-router.go:310-315，controller/token.go:231。
    Kind { id: "new-api", host: "", path: "/api/usage/token/", read: new_api },
    // sub2api: backend/internal/handler/gateway_handler.go:2029-2173。
    Kind { id: "sub2api", host: "", path: "/v1/usage", read: sub2api },
    // one-api 改版和仿 DeepSeek 的中转。
    Kind { id: "deepseek", host: "", path: "/user/balance", read: deepseek },
];

fn amount(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok()).filter(|n| n.is_finite())
}

fn money(left: f64, currency: &str) -> Balance {
    Balance { left: Some(left), currency: currency.to_owned(), ..Balance::default() }
}

fn deepseek(body: &Value) -> Option<Balance> {
    let all = body.get("balance_infos")?.as_array()?;
    let has_money = |i: &&Value| i.get("total_balance").and_then(amount).is_some_and(|n| n != 0.0);
    let one = all.iter().find(has_money).or_else(|| all.first())?;
    Some(money(amount(one.get("total_balance")?)?, one.get("currency")?.as_str()?))
}

fn moonshot(body: &Value, currency: &str) -> Option<Balance> {
    Some(money(amount(body.pointer("/data/available_balance")?)?, currency))
}

fn siliconflow(body: &Value, currency: &str) -> Option<Balance> {
    Some(money(amount(body.pointer("/data/totalBalance")?)?, currency))
}

fn openrouter(body: &Value) -> Option<Balance> {
    let data = body.get("data")?;
    let limit = data.get("limit")?;
    let used = data.get("usage").and_then(amount);
    if limit.is_null() {
        return Some(Balance { used, unlimited: true, currency: "USD".into(), ..Balance::default() });
    }
    let left = amount(data.get("limit_remaining")?)?;
    Some(Balance { used, total: amount(limit), ..money(left, "USD") })
}

/// new-api 给的是额度单位，默认 500000 合 1 美元（common/constants.go:22）。
const DEFAULT_PER_UNIT: f64 = 500_000.0;

fn new_api(body: &Value) -> Option<Balance> {
    let data = body.get("data")?;
    let usd = |name: &str| data.get(name).and_then(amount).map(|n| n / DEFAULT_PER_UNIT);
    let used = usd("total_used");
    if data.get("unlimited_quota")?.as_bool()? {
        return Some(Balance { used, unlimited: true, currency: "USD".into(), ..Balance::default() });
    }
    Some(Balance { used, total: usd("total_granted"), ..money(usd("total_available")?, "USD") })
}

fn sub2api(body: &Value) -> Option<Balance> {
    let left = amount(body.get("remaining").or_else(|| body.get("balance"))?)?;
    let currency = body.get("unit").and_then(Value::as_str).unwrap_or("USD");
    // 不限额的订阅回 -1。
    if left < 0.0 {
        return Some(Balance { unlimited: true, currency: currency.to_owned(), ..Balance::default() });
    }
    Some(money(left, currency))
}

fn low(found: &Balance) -> bool {
    let Some(left) = found.left else { return false };
    let floor = match found.currency.as_str() {
        "USD" => 1.0,
        "CNY" => 7.0,
        _ => 0.0,
    };
    left < floor || found.total.is_some_and(|total| total > 0.0 && left < total * 0.05)
}

/// new-api 站点可以改“多少额度合 1 美元”，记一小时。
static PER_UNIT: LazyLock<Mutex<HashMap<String, (f64, Instant)>>> = LazyLock::new(Mutex::default);
const PER_UNIT_TTL: Duration = Duration::from_secs(3600);

async fn per_unit(client: &HttpClient, base: &str) -> Result<f64, Said> {
    if let Some(known) = PER_UNIT.lock().unwrap_or_else(PoisonError::into_inner).get(base)
        && known.1.elapsed() < PER_UNIT_TTL
    {
        return Ok(known.0);
    }
    let url = format!("{base}/api/status");
    let reply = exchange(client, Method::GET, &url, HeaderMap::new(), Bytes::new(), PROBE_TIMEOUT, None)
        .await
        .map_err(|failure| Said::new("balance.unit_unread").with("why", failure.message))?;
    let found = reply.json().filter(|_| reply.ok()).and_then(|body| amount(body.pointer("/data/quota_per_unit")?));
    let per = found
        .filter(|n| *n > 0.0)
        .ok_or_else(|| Said::new("balance.unit_missing").with("status", reply.status))?;
    PER_UNIT.lock().unwrap_or_else(PoisonError::into_inner).insert(base.to_owned(), (per, Instant::now()));
    Ok(per)
}

/// new-api 先按默认值读出来，这里换成站点自己的换算。
fn rescale(found: Balance, per: f64) -> Balance {
    let fix = |n: Option<f64>| n.map(|n| n * DEFAULT_PER_UNIT / per);
    Balance { left: fix(found.left), used: fix(found.used), total: fix(found.total), ..found }
}

/// `base` 是不带 `/v1` 的站点地址。`last` 是上次成功的接口。
pub async fn read(client: &HttpClient, base: &str, key: &str, last: &str) -> Balance {
    let checked_ms = now_ms();
    let failed = |error: Said| Balance { checked_ms, error: Some(error), ..Balance::default() };
    let host = base.rsplit("://").next().unwrap_or(base).split(['/', ':']).next().unwrap_or_default();
    if matches!(host, "api.openai.com" | "api.anthropic.com") {
        return failed(Said::new("balance.official"));
    }
    let mut kinds: Vec<&Kind> = KINDS.iter().filter(|k| k.host == host).collect();
    if kinds.is_empty() {
        kinds = KINDS.iter().filter(|k| k.host.is_empty()).collect();
        kinds.sort_by_key(|k| k.id != last);
    }
    let headers: HeaderMap = auth_headers(Protocol::Chat, key);
    // 报最有用的那个原因：密钥没权限、格式变了、网络不通，最后才是不支持。
    let mut worst = (0, Said::new("balance.unsupported"));
    for kind in kinds {
        let url = format!("{base}{}", kind.path);
        let (rank, why) = match exchange(client, Method::GET, &url, headers.clone(), Bytes::new(), PROBE_TIMEOUT, None)
            .await
        {
            Err(failure) => (1, Said::new("balance.unreachable").with("why", failure.message)),
            Ok(reply) if matches!(reply.status, 401 | 403) => (3, Said::new("balance.denied").with("status", reply.status)),
            // 404 和网页是没有这个接口；别的错照实说。
            Ok(reply) if matches!(reply.status, 404 | 405) || (reply.status < 400 && !reply.ok()) => continue,
            Ok(reply) if !reply.ok() => {
                (2, Said::new("balance.refused").with("path", kind.path).with("why", reply.describe(key)))
            }
            Ok(reply) => match reply.json().as_ref().and_then(kind.read) {
                Some(mut found) => {
                    if kind.id == "new-api" {
                        match per_unit(client, base).await {
                            Ok(per) => found = rescale(found, per),
                            Err(why) => return failed(why),
                        }
                    }
                    let low = low(&found);
                    return Balance { source: kind.id, checked_ms, low, ..found };
                }
                None => (2, Said::new("balance.unreadable").with("path", kind.path)),
            },
        };
        if rank > worst.0 {
            worst = (rank, why);
        }
    }
    failed(worst.1)
}
