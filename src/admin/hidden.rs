//! 隐藏提示词：发一句 hi，看上游计了多少输入 token。规则见 docs/plans/64-hidden-prompt.md。
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use hyper::{Method, Request};
use serde_json::{Value, json};

use crate::config::{Channel, Config};
use crate::types::{AccountKind, Availability, Endpoint, HiddenCheck, Protocol};
use crate::{App, chain, now_ms, proxy_for};

/// 一句 hi 不该超过这么多 token。
pub(super) const THRESHOLD: u32 = 100;
const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REPLY: usize = 4 * 1024 * 1024;
const NOT_CHAT: [&str; 9] = ["embed", "image", "tts", "whisper", "audio", "rerank", "moderation", "realtime", "dall-e"];

/// 界面要的结论文字和今日影响。`requests` 是这个账号今天的请求数。
pub(super) fn view(check: &HiddenCheck, requests: u64) -> Value {
    let (verdict, zh, en) = match check.tokens {
        Some(n) if n > THRESHOLD => (
            "signal",
            format!("上游每次多计约 {n} 输入 token（可能注入了提示词，也可能是计费规则）"),
            format!(
                "The upstream counts about {n} extra input tokens per request (an injected prompt or a billing rule)"
            ),
        ),
        Some(_) => ("no_evidence", "未见证据".into(), "No evidence".into()),
        None if check.checked_at_ms == 0 => ("insufficient", "还没有测成过".into(), "Not measured yet".into()),
        None => ("insufficient", "无法判断：上游没有报告用量".into(), "Unknown: no usage was reported".into()),
    };
    let extra = check.tokens.filter(|n| *n > THRESHOLD).map_or(0, |n| u64::from(n) * requests);
    json!({
        "account": check.account,
        "model": check.model,
        "tokens": check.tokens,
        "checked_at_ms": check.checked_at_ms,
        "error": check.error,
        "verdict": verdict,
        "message_zh": zh,
        "message_en": en,
        "requests_today": requests,
        "extra_tokens_today": extra,
    })
}

/// 记下一次测量。失败时旧的数值和日期留着，只写原因。
pub(super) fn note(all: &mut Vec<HiddenCheck>, account: u32, model: &str, result: Result<Option<u32>, String>) {
    let mine = |c: &HiddenCheck| c.account == account && (c.model == model || c.model.is_empty());
    match result {
        Ok(tokens) => {
            all.retain(|c| !mine(c));
            let checked_at_ms = now_ms();
            all.push(HiddenCheck { account, model: model.into(), tokens, checked_at_ms, error: String::new() });
        }
        Err(error) => match all.iter_mut().find(|c| mine(c)) {
            Some(old) => old.error = error,
            None => {
                all.push(HiddenCheck { account, model: model.into(), tokens: None, checked_at_ms: 0, error });
            }
        },
    }
}

/// 从模型名猜该走哪个协议，和它的端点。
fn endpoint<'a>(channel: &'a Channel, model: &str) -> Option<&'a Endpoint> {
    let family = if model.contains("claude") {
        Some(Protocol::Messages)
    } else if model.contains("gemini") {
        Some(Protocol::Gemini)
    } else {
        None
    };
    let all = &channel.discovery.endpoints;
    let usable = |e: &&Endpoint| e.status != Availability::No && !e.prefix.is_empty();
    all.iter()
        .filter(usable)
        .find(|e| Some(e.protocol) == family)
        .or_else(|| all.iter().filter(usable).find(|e| e.status == Availability::Yes))
        .or_else(|| all.iter().find(usable))
}

/// 默认测哪个模型：上次测过的，其次第一个聊天模型。
pub(super) fn default_model(channel: &Channel, account: u32) -> Option<String> {
    let last = channel.hidden.iter().rev().find(|c| c.account == account && !c.model.is_empty());
    let first = || {
        let models = channel.discovery.models.iter().chain(channel.aliases.values());
        models.into_iter().find(|m| {
            let name = m.to_ascii_lowercase();
            !NOT_CHAT.iter().any(|mark| name.contains(mark))
        })
    };
    last.map(|c| &c.model).or_else(first).cloned()
}

fn input_tokens(protocol: Protocol, body: &Value) -> Option<u32> {
    let at = |path: &str| body.pointer(path).and_then(Value::as_u64);
    let tokens = match protocol {
        Protocol::Chat => at("/usage/prompt_tokens"),
        Protocol::Responses => at("/usage/input_tokens"),
        Protocol::Messages => at("/usage/input_tokens").map(|input| {
            let cached = ["/usage/cache_creation_input_tokens", "/usage/cache_read_input_tokens"];
            cached.into_iter().filter_map(at).fold(input, u64::saturating_add)
        }),
        Protocol::Gemini => at("/usageMetadata/promptTokenCount"),
    };
    tokens.map(|n| u32::try_from(n).unwrap_or(u32::MAX))
}

/// 发一个请求。`Ok(None)` 是上游没有报告用量。
pub(super) async fn measure(
    app: &App,
    config: &Config,
    channel: &Channel,
    account: u32,
    model: &str,
) -> Result<Option<u32>, String> {
    let account = app.pool.get(account).ok_or("账号不存在")?;
    if account.kind != AccountKind::ApiKey {
        return Err("登录账号只服务官方客户端，不能用来检测".into());
    }
    let endpoint = endpoint(channel, model).ok_or("渠道没有可用的端点")?;
    let prefix = endpoint.prefix.trim_end_matches('/');
    let name = model.strip_prefix("models/").unwrap_or(model);
    let messages = json!([{"role": "user", "content": "hi"}]);
    let (path, body) = match endpoint.protocol {
        Protocol::Chat => ("/chat/completions".into(), json!({"model": model, "messages": messages})),
        Protocol::Responses => ("/responses".into(), json!({"model": model, "input": "hi"})),
        Protocol::Messages => ("/messages".into(), json!({"model": model, "messages": messages, "max_tokens": 16})),
        Protocol::Gemini => (
            format!("/models/{name}:generateContent"),
            json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}], "generationConfig": {"maxOutputTokens": 16}}),
        ),
    };
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if endpoint.protocol == Protocol::Messages {
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    }
    app.pool.auth(&account).await.map_err(|e| e.to_string())?.apply(endpoint.protocol, &mut headers);
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("{prefix}{path}"))
        .body(Bytes::from(body.to_string()).into())
        .map_err(|e| format!("请求无法构造：{e}"))?;
    *request.headers_mut() = headers;
    let own = account.config();
    let client = app.upstreams.client(proxy_for(config, channel, &own.proxy), channel.allow_private)?;
    let exchange = async {
        let response = client.request(request).await.map_err(|e| format!("请求失败：{}", chain(&e)))?;
        let status = response.status();
        let body = Limited::new(response.into_body(), MAX_REPLY).collect().await;
        let body = body.map_err(|e| format!("读取响应失败：{e}"))?.to_bytes();
        if !status.is_success() {
            let text: String = String::from_utf8_lossy(&body).chars().take(200).collect();
            return Err(format!("上游返回 {}：{text}", status.as_u16()));
        }
        let body = serde_json::from_slice(&body).map_err(|_| "上游回的不是 JSON".to_string())?;
        Ok(input_tokens(endpoint.protocol, &body))
    };
    tokio::time::timeout(TIMEOUT, exchange).await.map_err(|_| format!("{} 秒超时", TIMEOUT.as_secs()))?
}
