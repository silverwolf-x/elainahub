//! 手动测试：测这个模型像谁，可以顺带量隐藏提示词。会计费，和别的请求一样记下来。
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
use crate::{App, accounts::oauth, now_ms, store::cost};

#[derive(Deserialize)]
pub(super) struct Trial {
    channel_id: u32,
    /// 没写就用第一个启用的 API 密钥账号，没有就用 Codex、Claude 账号。
    account_id: Option<u32>,
    /// 空着就挑渠道里最便宜的模型。
    #[serde(default)]
    model: String,
    /// 同时发一句 hi 量隐藏提示词。
    #[serde(default)]
    hidden: bool,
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

/// 用一个账号问一句话，回答记进账号状态。出错表示没有发出去。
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
    let started_ms = now_ms();
    let asked = discover::ask(&payer, &client, to, say, off, forced, &apply).await;
    if let Ok(reply) = &asked.sent {
        app.pool.tested(&account, to.1, model, reply, started_ms);
    }
    Ok((protocol, asked))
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

/// 三题一起发，不用一题等一题。每题一个请求，来源是 test。
/// 返回每题答的文字，没答成的是空的，和最后一个没答成的原因。
async fn answers(
    app: &Arc<App>,
    channel: &Channel,
    account: u32,
    model: &str,
    prompts: &[&str],
) -> Result<(Vec<String>, Option<Said>), Said> {
    let (mut texts, mut failed) = (Vec::new(), None);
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
            let Some((protocol, asked)) = sent? else { continue };
            let said = match asked.sent {
                Ok(reply) if reply.ok() => match reply.json() {
                    Some(body) => {
                        let text = answer(protocol, &body);
                        if text.trim().is_empty() { Err(silent(protocol, &body, asked.usage.reasoning)) } else { Ok(text) }
                    }
                    None => Err(Said::new("detect.not_json")),
                },
                Ok(reply) => Err(reply.describe("")),
                Err(failure) => Err(failure.message),
            };
            texts.push(said.unwrap_or_else(|why| {
                failed = Some(why);
                String::new()
            }));
        }
    }
    Ok((texts, failed))
}

/// 题目和打分在 model-fingerprint 插件里，这里只管发。插件关着就在发之前报错。
/// 隐藏提示词和它同时测，各报各的错。时间等于最慢的那个请求。
pub(super) async fn run(app: &Arc<App>, trial: Trial) -> Outcome {
    let config = app.config();
    let channel = config.channel(trial.channel_id).ok_or_else(|| Failure::missing("error.channel_missing"))?;
    let usable = |kind: AccountKind| channel.accounts.iter().find(|a| a.enabled && a.kind == kind).map(|a| a.id);
    let first = || {
        usable(AccountKind::ApiKey).or_else(|| usable(AccountKind::Codex)).or_else(|| usable(AccountKind::Claude))
    };
    let account = trial.account_id.or_else(first);
    let account = account.ok_or_else(|| Failure::bad(Said::new("error.no_key_account")))?;
    let snapshot = app.snapshot();
    let given = Some(trial.model.trim().to_owned()).filter(|model| !model.is_empty());
    let given = given.or_else(|| hidden::default_model(channel, &|model| snapshot.routes.index.price(model)));
    let given = given.ok_or_else(|| Failure::bad(Said::new("error.model_missing")))?;
    let model = channel.aliases.get(&given).filter(|to| !to.is_empty()).unwrap_or(&given);
    let set = snapshot.plugins.action(PLUGIN, "prompts", "{}").await.map_err(Failure::bad)?;
    let prompts: Vec<&str> = set["prompts"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let hidden = async {
        match trial.hidden {
            true => hidden::check(app, channel, account, model).await,
            false => Ok(Value::Null),
        }
    };
    let (asked, hidden) = tokio::join!(answers(app, channel, account, model, &prompts), hidden);
    let (texts, mut failed) = asked.map_err(Failure::bad)?;
    let args = json!({
        "channel": channel.id, "account": account, "model": model, "seed": set["seed"], "texts": texts,
    });
    let mut found = snapshot.plugins.action(PLUGIN, "score", &args.to_string()).await.map_err(Failure::bad)?;
    if failed.is_none() && found["valid"] == 0 {
        failed = Some(Said::new("detect.few_numbers"));
    }
    found["account"] = json!(account);
    found["model"] = json!(model);
    found["error"] = json!(failed.map(|why| app.secrets.mask_said(why, &[])));
    found["hidden"] = hidden?;
    Ok(found)
}
