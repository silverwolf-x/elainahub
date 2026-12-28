//! 手动测试：往一个渠道发一句真的话，看它答什么、用了多少。会计费，和别的请求一样记下来。
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, Outcome, hidden};
use crate::channels::discover::{self, Asked};
use crate::config::Channel;
use crate::said::Said;
use crate::store::ledger::Payer;
use crate::types::{AccountKind, Availability, Endpoint, Origin, Protocol};
use crate::{App, accounts::oauth, store::cost};

/// 会思考的模型要先想完才开口，太小就没有文字。
const MOST: u32 = 256;
const MAX_TEXT: usize = 4000;

#[derive(Deserialize)]
pub(super) struct Trial {
    channel_id: u32,
    /// 没写就用第一个启用的 API 密钥账号，没有就用 Codex、Claude 账号。
    account_id: Option<u32>,
    /// 空着就挑渠道里最便宜的模型。
    #[serde(default)]
    model: String,
    #[serde(default)]
    text: String,
}

const PLUGIN: &str = "model-fingerprint";
/// 一题要报三百来个数。关不掉推理的模型还要先想，这只是上限，按实际用量收费。
const NUMBERS_MOST: u32 = 8192;

/// 按各家官方写法关掉推理，关不掉的调到最低；不知道怎么写的模型什么都不带。
fn reasoning_off(protocol: Protocol, model: &str) -> Option<(&'static str, Value)> {
    let name = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
    let is = |starts: &[&str]| starts.iter().any(|start| name.starts_with(start));
    let effort = || {
        if is(&["gpt-5."]) || is(&["gpt-6"]) {
            Some("none")
        } else if is(&["gpt-5"]) {
            Some("minimal")
        } else {
            is(&["o1", "o3", "o4"]).then_some("low")
        }
    };
    let disabled = || ("thinking", json!({"type": "disabled"}));
    match protocol {
        Protocol::Messages => Some(disabled()),
        Protocol::Chat if is(&["deepseek", "glm", "kimi"]) => Some(disabled()),
        Protocol::Chat => effort().map(|effort| ("reasoning_effort", json!(effort))),
        Protocol::Responses => effort().map(|effort| ("reasoning", json!({"effort": effort}))),
        Protocol::Gemini if is(&["gemini-2.5-flash"]) => Some(("thinkingConfig", json!({"thinkingBudget": 0}))),
        Protocol::Gemini if is(&["gemini-3"]) => Some(("thinkingConfig", json!({"thinkingLevel": "low"}))),
        Protocol::Gemini => None,
    }
}

/// 回了 200 却没有正文：把停下的原因和推理用量说出来。
fn silent(protocol: Protocol, body: &Value, reasoning: u64) -> Said {
    let at = match protocol {
        Protocol::Chat => "/choices/0/finish_reason",
        Protocol::Responses => "/incomplete_details/reason",
        Protocol::Messages => "/stop_reason",
        Protocol::Gemini => "/candidates/0/finishReason",
    };
    let reason = body.pointer(at).and_then(Value::as_str).unwrap_or("-");
    Said::new("detect.no_text").with("reason", reason).with("reasoning", reasoning)
}

#[derive(Deserialize)]
pub(super) struct Fingerprint {
    channel_id: u32,
    account_id: Option<u32>,
    /// 空着就用隐藏提示词默认测的那个模型。
    #[serde(default)]
    model: String,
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

/// 用一个账号问一句话。出错表示没有发出去。
pub(super) async fn ask(
    app: &Arc<App>,
    origin: Origin,
    channel: &Channel,
    account: u32,
    model: &str,
    say: (&str, u32),
    quiet: bool,
) -> Result<(Protocol, Asked), Said> {
    let account = app.pool.get(account).filter(|a| a.channel == channel.id);
    let account = account.ok_or_else(|| Said::new("error.account_missing"))?;
    // Codex 登录账号只有官方的 Responses 一个地址，正文要过它的硬要求。
    let (protocol, prefix, forced) = match account.kind {
        AccountKind::ApiKey => {
            let found = endpoint(channel, model).ok_or_else(|| Said::new("detect.no_base"))?;
            (found.protocol, Arc::<str>::from(found.prefix.as_str()), None)
        }
        AccountKind::Codex => {
            let official = oauth::official(account.kind, Protocol::Responses);
            let prefix = official.ok_or_else(|| Said::new("detect.no_base"))?;
            (Protocol::Responses, prefix, discover::preset("codex").map(|p| &p.forced))
        }
        AccountKind::Claude => {
            let official = oauth::official(account.kind, Protocol::Messages);
            (Protocol::Messages, official.ok_or_else(|| Said::new("detect.no_base"))?, None)
        }
        AccountKind::ClientLogin => return Err(Said::new("detect.login_untestable")),
    };
    let client = app.upstreams.for_account(channel, &account, &app.config().proxy)?;
    let auth = app.pool.auth(&account).await?;
    let payer = Payer::of(app, origin, channel, account.id);
    let apply = |protocol, headers: &mut hyper::HeaderMap| auth.apply(protocol, headers);
    let to = (protocol, prefix.trim_end_matches('/'), model);
    let off = quiet.then(|| reasoning_off(protocol, model)).flatten();
    Ok((protocol, discover::ask(&payer, &client, to, say, off, forced, &apply).await))
}

/// 答的文字，不含思考。
fn answer(protocol: Protocol, body: &Value) -> String {
    let list = |value: &Value, at: &str| value.pointer(at).and_then(Value::as_array).cloned().unwrap_or_default();
    let parts: Vec<Value> = match protocol {
        Protocol::Chat => {
            return body.pointer("/choices/0/message/content").and_then(Value::as_str).unwrap_or_default().into();
        }
        Protocol::Responses => list(body, "/output").iter().flat_map(|one| list(one, "/content")).collect(),
        Protocol::Messages => list(body, "/content"),
        Protocol::Gemini => list(body, "/candidates/0/content/parts"),
    };
    parts.iter().filter(|part| part["thought"] != true).filter_map(|part| part["text"].as_str()).collect()
}

/// 这一次请求花了多少。记录由写线程落盘，最多等 1 秒；花费插件没开、没有单价或还没写完时是空。
pub(super) async fn cost(app: &App, id: u64) -> Result<Option<f64>, Failure> {
    let plugins = app.snapshot().plugins.clone();
    if !plugins.prices_running() {
        return Ok(None);
    }
    for _ in 0..40 {
        let costs = app.store.read(|db| cost::of(db, &plugins, &[id]))?;
        if let Some(found) = costs.get(&id) {
            return Ok(found.usd);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(None)
}

/// 模型指纹：题目和打分在 model-fingerprint 插件里，这里只管发。插件关着就在发之前报错。
/// 每题一个请求，来源是 test，照样记账。
pub(super) async fn fingerprint(app: &Arc<App>, ask_for: Fingerprint) -> Outcome {
    let config = app.config();
    let channel = config.channel(ask_for.channel_id).ok_or_else(|| Failure::missing("error.channel_missing"))?;
    let usable = |kind: AccountKind| channel.accounts.iter().find(|a| a.enabled && a.kind == kind).map(|a| a.id);
    let first = || {
        usable(AccountKind::ApiKey).or_else(|| usable(AccountKind::Codex)).or_else(|| usable(AccountKind::Claude))
    };
    let account = ask_for.account_id.or_else(first);
    let account = account.ok_or_else(|| Failure::bad(Said::new("error.no_key_account")))?;
    let given = Some(ask_for.model.trim().to_owned()).filter(|model| !model.is_empty());
    let given = given.or_else(|| {
        let snapshot = app.snapshot();
        hidden::default_model(channel, &|model| snapshot.routes.index.price(model))
    });
    let given = given.ok_or_else(|| Failure::bad(Said::new("error.model_missing")))?;
    let model = channel.aliases.get(&given).filter(|to| !to.is_empty()).unwrap_or(&given);
    let plugins = app.snapshot().plugins.clone();
    let set = plugins.action(PLUGIN, "prompts", "{}").await.map_err(Failure::bad)?;
    let (mut texts, mut failed) = (Vec::new(), None);
    let prompts: Vec<&str> = set["prompts"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    // 三题一起发，不用一题等一题。
    for group in prompts.chunks(3) {
        let one = |i: usize| {
            let prompt = group.get(i).copied();
            async move {
                match prompt {
                    Some(prompt) => {
                        let say = (prompt, NUMBERS_MOST);
                        ask(app, Origin::Test, channel, account, model, say, true).await.map(Some)
                    }
                    None => Ok(None),
                }
            }
        };
        let (first, second, third) = tokio::join!(one(0), one(1), one(2));
        for sent in [first, second, third] {
            let Some((protocol, asked)) = sent.map_err(Failure::bad)? else { continue };
            let text = match &asked.sent {
                Ok(reply) if reply.ok() => match reply.json() {
                    Some(body) => {
                        let text = answer(protocol, &body);
                        if text.trim().is_empty() {
                            failed = Some(silent(protocol, &body, asked.usage.reasoning));
                        }
                        text
                    }
                    None => {
                        failed = Some(Said::new("detect.not_json"));
                        String::new()
                    }
                },
                Ok(reply) => {
                    failed = Some(reply.describe(""));
                    String::new()
                }
                Err(failure) => {
                    failed = Some(failure.message.clone());
                    String::new()
                }
            };
            texts.push(text);
        }
    }
    let args = json!({
        "channel": channel.id, "account": account, "model": model, "seed": set["seed"], "texts": texts,
    });
    let mut found = plugins.action(PLUGIN, "score", &args.to_string()).await.map_err(Failure::bad)?;
    if failed.is_none() && found["valid"] == 0 {
        failed = Some(Said::new("detect.few_numbers"));
    }
    found["account"] = json!(account);
    found["model"] = json!(model);
    found["error"] = json!(failed.map(|why| app.secrets.mask_said(why, &[])));
    Ok(found)
}

/// 上游答错了也回 200：状态码和原因都在正文里，请求已经记下。
pub(super) async fn run(app: &Arc<App>, trial: Trial) -> Outcome {
    let config = app.config();
    let channel = config.channel(trial.channel_id).ok_or_else(|| Failure::missing("error.channel_missing"))?;
    let snapshot = app.snapshot();
    let price = |model: &str| snapshot.routes.index.price(model);
    let cheapest = || discover::pick_model(Protocol::Chat, discover::listed_models(channel), &price);
    let given = Some(trial.model.trim()).filter(|model| !model.is_empty()).or_else(cheapest).unwrap_or_default();
    if given.is_empty() {
        return Err(Failure::bad(Said::new("error.model_missing")));
    }
    if trial.text.chars().count() > MAX_TEXT {
        return Err(Failure::bad(Said::new("error.length").with("name", "text").with("max", MAX_TEXT)));
    }
    let model = channel.aliases.get(given).filter(|to| !to.is_empty()).map_or(given, String::as_str);
    let usable = |kind: AccountKind| channel.accounts.iter().find(|a| a.enabled && a.kind == kind).map(|a| a.id);
    let first = || {
        usable(AccountKind::ApiKey).or_else(|| usable(AccountKind::Codex)).or_else(|| usable(AccountKind::Claude))
    };
    let account = trial.account_id.or_else(first);
    let account = account.ok_or_else(|| Failure::bad(Said::new("error.no_key_account")))?;
    let text = if trial.text.trim().is_empty() { "hi" } else { trial.text.as_str() };
    let asked = ask(app, Origin::Test, channel, account, model, (text, MOST), false).await;
    let (protocol, asked) = asked.map_err(Failure::bad)?;
    let (body, error) = match &asked.sent {
        Ok(reply) if reply.ok() => match reply.json() {
            Some(body) => (body, None),
            None => (Value::Null, Some(Said::new("detect.not_json"))),
        },
        Ok(reply) => (Value::Null, Some(reply.describe(""))),
        Err(failure) => (Value::Null, Some(failure.message.clone())),
    };
    if let (Ok(reply), Some(used), Some(account)) = (&asked.sent, endpoint(channel, model), app.pool.get(account)) {
        app.pool.tested(&account, used.prefix.trim_end_matches('/'), model, reply);
    }
    // 什么都没发时没有记录，界面就不给链接，也没有花费可查。
    let sent = Some(asked.id).filter(|id| *id > 0);
    let cost_usd = match sent {
        Some(id) => cost(app, id).await?,
        None => None,
    };
    Ok(json!({
        "cost_usd": cost_usd,
        "request_id": sent,
        "status": asked.status,
        "ttft_ms": asked.ttft_ms,
        "duration_ms": asked.duration_ms,
        "model_reported": body["model"].as_str().or_else(|| body["modelVersion"].as_str()),
        "usage": asked.usage,
        "text": answer(protocol, &body),
        "error": error,
    }))
}
