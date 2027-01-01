//! 隐藏提示词：发一句 hi，看上游计了多少输入 token。规则见 docs/plans/64-hidden-prompt.md。
use std::sync::Arc;

use serde_json::{Value, json};

use super::{Failure, Outcome, trial};
use base::channels::discover;
use base::config::Channel;
use base::said::Said;
use base::store::sqlite::{DbError, Value as Cell};
use base::types::{HiddenCheck, Origin, Protocol};
use base::{App, now_ms};

/// 一句 hi 不该超过这么多 token。
const THRESHOLD: u32 = 100;
/// 每个账号和模型留多少次测量。
const PAST: usize = 20;
/// 界面要的结论文字。
pub(super) fn view(check: &HiddenCheck) -> Value {
    let (verdict, say) = match check.tokens {
        Some(n) if n > THRESHOLD => ("signal", Said::new("check.hidden_signal").with("n", n)),
        Some(_) => ("no_evidence", Said::new("check.hidden_none")),
        None if check.checked_at_ms == 0 => ("insufficient", Said::new("check.hidden_unmeasured")),
        None => ("insufficient", Said::new("check.hidden_unknown")),
    };
    json!({
        "account": check.account,
        "model": check.model,
        "tokens": check.tokens,
        "checked_at_ms": check.checked_at_ms,
        "error": check.error,
        "verdict": verdict,
        "say": say,
    })
}

/// 记下一次测量，返回给界面的样子。失败时旧的数值和日期留着，只写原因。
fn note(
    all: &mut Vec<HiddenCheck>,
    account: u32,
    model: &str,
    result: Result<(Option<u32>, u64), Said>,
) -> Option<Value> {
    let mine = |c: &HiddenCheck| c.account == account && (c.model == model || c.model.is_empty());
    match result {
        Ok((tokens, request)) => {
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
            all.push(HiddenCheck {
                account,
                model: model.into(),
                tokens,
                checked_at_ms,
                error: None,
                past,
                request,
            });
        }
        Err(why) => match all.iter_mut().find(|c| mine(c)) {
            Some(old) => old.error = Some(why),
            None => {
                let model = model.into();
                let past = Vec::new();
                all.push(HiddenCheck { account, model, tokens: None, checked_at_ms: 0, error: Some(why), past, request: 0 });
            }
        },
    }
    all.iter().find(|c| mine(c)).map(view)
}

/// 量一次，记进渠道。上游答错、没答的原因在返回的 `error` 里，出错表示没有记下。
pub(super) async fn check(app: &Arc<App>, channel: &Channel, account: u32, model: &str) -> Outcome {
    let measured = measure(app, channel, account, model).await.map_err(|why| app.secrets.mask_said(why, &[]));
    let mut shown = None;
    app.update(None, |draft| {
        shown = note(&mut draft.cache.entry(channel.id).or_default().hidden, account, model, measured);
        Ok(())
    })?;
    Ok(json!(shown))
}

/// 一个渠道的每项测量：历次结果，今天因此多计多少 token、折合多少美元。
/// 钱给上下限：多出来的部分按缓存价还是按输入价收，从外面看不出来。没有缓存价时下限是 0。
/// O(测量数 × 今天的汇总行数)。
pub(super) fn history(app: &App, id: u32) -> Outcome {
    let config = app.config();
    let channel = config.channel(id).ok_or_else(|| Failure::missing("error.channel_missing"))?;
    let priced = app.snapshot().plugins.prices_wanted();
    let items = app.store.read(|db| {
        // 今天按本地零点算，和界面其余的“今天”一样。
        let today = db.int("SELECT CAST(strftime('%s', 'now', 'localtime', 'start of day', 'utc') AS INTEGER) / 3600", &[])?;
        let one = |check: &HiddenCheck| {
            // 取消的也算：已经发给上游的照样计输入。
            let sql = "SELECT sum(n - n_err) FROM usage_hourly
                WHERE hour >= ?1 AND channel_id = ?2 AND account_id = ?3 AND model = ?4 AND own = 0";
            let which =
                [Cell::Int(today), Cell::Int(id.into()), Cell::Int(check.account.into()), Cell::Text(&check.model)];
            let requests = u64::try_from(db.int(sql, &which)?).unwrap_or_default();
            let extra = check.tokens.filter(|n| *n > THRESHOLD).unwrap_or_default();
            let rate = f64::from(extra) / 1e6;
            let usd = base::store::cost::price(db, &check.model)?.map(|(read, input)| {
                let (a, b) = (read.unwrap_or_default() * rate, input * rate);
                [a.min(b), a.max(b)]
            });
            let mut shown = view(check);
            shown["requests_today"] = json!(requests);
            shown["extra_tokens_today"] = json!(u64::from(extra) * requests);
            shown["extra_usd_per_request"] = json!(usd);
            shown["extra_usd_today"] = json!(usd.map(|both| both.map(|v| v * requests as f64)));
            shown["past"] = json!(check.past);
            let spent = base::store::cost::of(db, check.request)?.filter(|_| priced);
            shown["cost_usd"] = json!(spent.and_then(|cost| cost.usd()));
            Ok(shown)
        };
        channel.hidden.iter().map(one).collect::<Result<Vec<_>, DbError>>()
    })?;
    Ok(json!({ "items": items }))
}

/// 默认测哪个模型：列出的里面按价表挑最便宜的，一个没列出就用别名指向的。
pub(super) fn default_model(channel: &Channel, price: &dyn Fn(&str) -> Option<f64>) -> Option<String> {
    let aliased = || channel.aliases.values().find(|to| !to.is_empty()).map(String::as_str);
    let picked = discover::pick_model(Protocol::Chat, discover::listed_models(channel), price);
    picked.or_else(aliased).map(str::to_owned)
}

/// 发一句 hi。返回上游计的输入 token（没报告用量是空的）和请求编号。
async fn measure(
    app: &Arc<App>,
    channel: &Channel,
    account: u32,
    model: &str,
) -> Result<(Option<u32>, u64), Said> {
    let (_, asked) = trial::ask(app, Origin::Hidden, channel, account, model, ("hi", 16), false).await?;
    let (input, id) = (asked.input(), asked.id);
    // 等记录落盘，页面马上就能读到这次花了多少。这里读不到不算没测成：页面取历史时会再读，那时报错。
    if id > 0 {
        drop(trial::cost(app, id).await);
    }
    let reply = asked.sent.map_err(|failure| failure.message)?;
    if !reply.ok() {
        return Err(reply.describe(""));
    }
    if reply.json().is_none() {
        return Err(Said::new("detect.not_json"));
    }
    Ok((input, id))
}
