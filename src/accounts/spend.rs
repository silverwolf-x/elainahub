//! 用 Admin 密钥查组织的 API 花费，做法照 claude-terminal 的 apiSpend.js。
//! Admin 密钥不能调模型，它是渠道的设置而不是账号，选路和检测都碰不到它。

use std::collections::BTreeMap;

use bytes::Bytes;
use hyper::header::{HeaderMap, HeaderValue};
use hyper::Method;
use serde::Serialize;
use serde_json::Value;

use crate::accounts::{header_value, oauth, utc};
use crate::channels::discover::{self, PROBE_TIMEOUT};
use crate::config::Channel;
use crate::forward::upstream::{HttpClient, first_proxy};
use crate::said::Said;
use crate::types::{Protocol, Secret};
use crate::{App, now_ms};

const DAY_MS: i64 = 86_400_000;
/// 一页最多 31 天，够查两年前发的额度。
const MAX_PAGES: usize = 24;
/// 服务端网页搜索按次收费：每千次 10 美元。
const WEB_SEARCH_USD: f64 = 0.01;

#[derive(Serialize)]
pub struct Spent {
    pub spent: f64,
    pub today: f64,
    /// 含按价表估算的部分。
    pub estimated: bool,
    /// 价表里没有价钱的 token，没算进花费。
    pub unpriced_tokens: u64,
    /// 从哪天起算，`YYYY-MM-DD`。
    pub start: String,
    /// 哪天重新计。一次性额度是空。
    pub resets: Option<String>,
    /// 价表用不了的原因。
    pub price_error: Option<Said>,
}

fn date(ms: i64) -> String {
    utc(ms)[..10].to_owned()
}

/// 起算日和下次更新日。`day` 是每月几号，0 表示 1 号。最多往前后各走一个月。
fn window(today_ms: i64, day: u8) -> (String, String) {
    let day = usize::from(day.max(1));
    let matches = |ms: i64| date(ms)[8..].parse() == Ok(day);
    let mut start = today_ms;
    while !matches(start) {
        start -= DAY_MS;
    }
    let mut next = today_ms + DAY_MS;
    while !matches(next) {
        next += DAY_MS;
    }
    (date(start), date(next))
}

async fn report(client: &HttpClient, key: &str, url: String) -> Result<Vec<Value>, Said> {
    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", header_value(key)?);
    headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    let (mut all, mut page) = (Vec::new(), String::new());
    for _ in 0..MAX_PAGES {
        let url = format!("{url}{page}");
        let reply = discover::exchange(client, Method::GET, &url, headers.clone(), Bytes::new(), PROBE_TIMEOUT, None)
            .await
            .map_err(|failure| Said::new("spend.unreachable").with("why", failure.message))?;
        if reply.status == 401 {
            return Err(Said::new("spend.invalid"));
        }
        if !reply.ok() {
            return Err(Said::new("spend.refused").with("why", reply.describe(key)));
        }
        let mut body = reply.json().ok_or_else(|| Said::new("spend.unreadable"))?;
        match body["data"].take() {
            Value::Array(buckets) => all.extend(buckets),
            _ => return Err(Said::new("spend.unreadable")),
        }
        if body["has_more"] != true {
            return Ok(all);
        }
        let next = body["next_page"].as_str().ok_or_else(|| Said::new("spend.unreadable"))?;
        page = format!("&page={}", percent_encoding::utf8_percent_encode(next, percent_encoding::NON_ALPHANUMERIC));
    }
    Err(Said::new("spend.too_long"))
}

/// 价表里的一个型号：先按名字，再按别名，最后去掉末尾的日期。
fn price<'a>(models: &'a Value, name: &str) -> Option<&'a Value> {
    fn named<'a>(models: &'a Value, name: &str) -> Option<&'a Value> {
        models.get(name).or_else(|| {
            let same = |m: &&Value| m["same"].as_array().is_some_and(|s| s.iter().any(|n| n == name));
            models.as_object()?.values().find(same)
        })
    }
    named(models, name).or_else(|| {
        let (base, stamp) = name.rsplit_once('-')?;
        (stamp.len() == 8 && stamp.bytes().all(|b| b.is_ascii_digit())).then(|| named(models, base))?
    })
}

/// 一行用量按价表算的美元。没有价钱时返回 token 数。
fn estimate(models: &Value, row: &Value) -> Result<f64, u64> {
    let n = |pointer: &str| row.pointer(pointer).and_then(Value::as_u64).unwrap_or(0);
    let parts = [
        ("in", n("/uncached_input_tokens")),
        ("write", n("/cache_creation/ephemeral_5m_input_tokens")),
        ("write_1h", n("/cache_creation/ephemeral_1h_input_tokens")),
        ("read", n("/cache_read_input_tokens")),
        ("out", n("/output_tokens")),
    ];
    let tokens: u64 = parts.iter().map(|part| part.1).sum();
    let found = row["model"].as_str().and_then(|name| price(models, name)).ok_or(tokens)?;
    let mut usd = 0.0;
    for (field, count) in parts {
        if count != 0 {
            usd += found[field].as_f64().ok_or(tokens)? * count as f64 / 1e6;
        }
    }
    Ok(usd + n("/server_tool_use/web_search_requests") as f64 * WEB_SEARCH_USD)
}

fn day_of(bucket: &Value) -> Result<&str, Said> {
    bucket["starting_at"].as_str().and_then(|at| at.get(..10)).ok_or_else(|| Said::new("spend.unreadable"))
}

/// 时间 O(天数 + 用量行数 × 型号数)，空间 O(天数)。
pub(crate) async fn read(app: &App, channel: &Channel) -> Result<Spent, Said> {
    let Some(Secret::ApiKey(key)) = app.secrets.resolve(&channel.spend.admin_key) else {
        return Err(Said::new("spend.no_key"));
    };
    let api = oauth::official(crate::types::AccountKind::Claude, Protocol::Messages)
        .ok_or_else(|| Said::new("spend.no_key"))?;
    let client = app.upstreams.official(first_proxy("", &channel.proxy, &app.config().proxy))?;
    let now = now_ms();
    let today = date(now);
    let (from, next) = window(now, channel.spend.credit_day);
    let since = &channel.spend.credit_since;
    let start = if since.is_empty() { from } else { since.min(&today).clone() };
    let resets = since.is_empty().then_some(next);
    let url = |path: &str, from: &str, width: &str, more: &str| {
        format!("{api}/organizations/{path}?starting_at={from}T00:00:00Z&bucket_width={width}{more}")
    };
    let past = format!("&ending_at={today}T00:00:00Z&limit=31");
    let by_model = "&group_by%5B%5D=model";
    let finished = async {
        if start >= today {
            return Ok((Vec::new(), Vec::new()));
        }
        tokio::try_join!(
            report(&client, &key, url("cost_report", &start, "1d", &past)),
            report(&client, &key, url("usage_report/messages", &start, "1d", &format!("{past}{by_model}"))),
        )
    };
    let hourly = report(&client, &key, url("usage_report/messages", &today, "1h", &format!("&limit=24{by_model}")));
    let ((cost, daily), hourly) = tokio::try_join!(finished, hourly)?;
    let (models, price_error) = match app.snapshot().plugins.clone().prices().await {
        Ok(mut all) => (all["models"].take(), None),
        Err(why) => (Value::Null, Some(why)),
    };
    let mut official = BTreeMap::new();
    for bucket in &cost {
        let rows = bucket["results"].as_array().filter(|rows| !rows.is_empty());
        let Some(rows) = rows else { continue };
        let mut cents = 0.0;
        for row in rows {
            let amount = row["amount"].as_str().and_then(|text| text.parse::<f64>().ok());
            cents += amount.ok_or_else(|| Said::new("spend.unreadable"))?;
        }
        official.insert(day_of(bucket)?, cents / 100.0);
    }
    let mut found = Spent {
        spent: official.values().sum(),
        today: 0.0,
        estimated: false,
        unpriced_tokens: 0,
        start: start.clone(),
        resets,
        price_error,
    };
    for bucket in daily.iter().chain(&hourly) {
        let day = day_of(bucket)?;
        if official.contains_key(day) {
            continue;
        }
        for row in bucket["results"].as_array().into_iter().flatten() {
            match estimate(&models, row) {
                Ok(usd) => {
                    found.spent += usd;
                    found.today += if day == today { usd } else { 0.0 };
                    found.estimated |= usd > 0.0;
                }
                Err(tokens) => found.unpriced_tokens += tokens,
            }
        }
    }
    Ok(found)
}
