//! 隐藏提示词：发一句 hi，看上游计了多少输入 token。规则见 docs/plans/64-hidden-prompt.md。
use std::sync::Arc;

use serde_json::{Value, json};

use super::{Failure, Outcome, trial};
use crate::config::Channel;
use crate::sqlite::{Db, DbError, Stmt, Value as Cell};
use crate::types::{HiddenCheck, Origin};
use crate::{App, now_ms};

/// 一句 hi 不该超过这么多 token。
pub(super) const THRESHOLD: u32 = 100;
/// 每个账号和模型留多少次测量。
const PAST: usize = 20;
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
            let checked_at_ms = now_ms();
            let mut past = Vec::new();
            for old in all.iter().filter(|c| mine(c)) {
                past.extend(&old.past);
                // 有历史之前测的那一次。
                if old.past.is_empty() && old.checked_at_ms > 0 {
                    past.push((old.checked_at_ms, old.tokens));
                }
            }
            past.push((checked_at_ms, tokens));
            past.drain(..past.len().saturating_sub(PAST));
            all.retain(|c| !mine(c));
            all.push(HiddenCheck { account, model: model.into(), tokens, checked_at_ms, error: String::new(), past });
        }
        Err(error) => match all.iter_mut().find(|c| mine(c)) {
            Some(old) => old.error = error,
            None => {
                let model = model.into();
                all.push(HiddenCheck { account, model, tokens: None, checked_at_ms: 0, error, past: Vec::new() });
            }
        },
    }
}

/// 每百万 token 的美元价：缓存读和输入。只有 ft-cost 计过价的模型才有。
fn price(db: &Db, model: &str) -> Result<Option<(Option<f64>, f64)>, DbError> {
    if db.int("SELECT count(*) FROM sqlite_master WHERE name = 'ft_cost_price'", &[])? == 0 {
        return Ok(None);
    }
    let sql = "SELECT json_extract(rates, '$.read'), json_extract(rates, '$.in') FROM ft_cost_price
        WHERE model = ?1 ORDER BY from_ms DESC LIMIT 1";
    let real = |r: &Stmt<'_>, at| match r.column(at) {
        Cell::Real(v) => Some(v),
        Cell::Int(v) => Some(v as f64),
        _ => None,
    };
    let mut found = db.rows(sql, &[Cell::Text(model)], |r| real(r, 1).map(|input| (real(r, 0), input)))?;
    Ok(found.pop().flatten())
}

/// 一个渠道的每项测量：历次结果，今天因此多计多少 token、折合多少美元。
/// 钱给上下限：多出来的部分按缓存价还是按输入价收，从外面看不出来。没有缓存价时下限是 0。
/// O(测量数 × 今天的汇总行数)。
pub(super) fn history(app: &App, id: u32) -> Outcome {
    let config = app.config();
    let channel = config.channel(id).ok_or_else(|| Failure::missing("渠道"))?;
    let today = now_ms().div_euclid(86_400_000) * 24;
    let items = app.store.read(|db| {
        let one = |check: &HiddenCheck| {
            let sql = "SELECT sum(n - n_err) FROM usage_hourly
                WHERE hour >= ?1 AND channel_id = ?2 AND account_id = ?3 AND model = ?4";
            let which =
                [Cell::Int(today), Cell::Int(id.into()), Cell::Int(check.account.into()), Cell::Text(&check.model)];
            let requests = u64::try_from(db.int(sql, &which)?).unwrap_or_default();
            let extra = f64::from(check.tokens.filter(|n| *n > THRESHOLD).unwrap_or_default());
            let rate = extra * f64::from(channel.price_permille) / 1e9;
            let usd = price(db, &check.model)?.map(|(read, input)| {
                let (a, b) = (read.unwrap_or_default() * rate, input * rate);
                [a.min(b), a.max(b)]
            });
            let mut shown = view(check, requests);
            shown["extra_usd_per_request"] = json!(usd);
            shown["extra_usd_today"] = json!(usd.map(|both| both.map(|v| v * requests as f64)));
            shown["past"] = json!(check.past);
            Ok(shown)
        };
        channel.hidden.iter().map(one).collect::<Result<Vec<_>, DbError>>()
    })?;
    Ok(json!({ "items": items }))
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

/// 发一句 hi。`Ok(None)` 是上游没有报告用量。
pub(super) async fn measure(app: &Arc<App>, channel: &Channel, account: u32, model: &str) -> Result<Option<u32>, String> {
    let (_, asked) = trial::ask(app, Origin::Hidden, channel, account, model, ("hi", 16)).await?;
    let input = asked.input();
    let reply = asked.sent.map_err(|failure| failure.message)?;
    if !reply.ok() {
        return Err(reply.describe(""));
    }
    if reply.json().is_none() {
        return Err("上游回的不是 JSON".into());
    }
    Ok(input)
}
