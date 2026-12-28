//! 出问题时请主程序弹系统通知。只在写线程上看结果，不碰转发路径。
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use elaina_plugin::{
    Host, Live, Out, Plugin, RecordView, TaskView, TryView, Value, hook, operation, outcome, plugin, task,
};
use serde_json::{Value as Json, json};

const HOUR_MS: i64 = 3_600_000;
/// 记到这么多件事时清掉过期的。
const MANY: usize = 256;
/// 换一个渠道也没有用的结局：客户端取消、本地错误、客户端自己的登录被拒、断在半路、请求本身有误、正文读不懂。
const NOT_THE_CHANNEL: [u8; 6] = [0, 1, 2, 15, 42, 60];

struct Settings {
    all_failed: bool,
    key_invalid: bool,
    model_changed: bool,
}

fn settings(text: &str) -> Result<Settings, String> {
    let all: Json = serde_json::from_str(text).map_err(|e| elaina_plugin::said!("settings_bad", detail = e.to_string()).to_string())?;
    let on = |key: &str| all[key].as_bool().ok_or_else(|| elaina_plugin::said!("setting_missing", key = key).to_string());
    Ok(Settings { all_failed: on("all_failed")?, key_invalid: on("key_invalid")?, model_changed: on("model_changed")? })
}

struct Notify {
    host: Host,
    settings: Live<Settings>,
    /// 每件事上次弹的时间。
    told: Mutex<HashMap<String, i64>>,
}

/// 账号不能用时的通知正文，按原因分句。
fn refused(rule: u8, channel: &str, account: &str) -> Option<serde_json::Value> {
    Some(match rule {
        21 => elaina_plugin::said!("down_balance", channel = channel, account = account),
        23 => elaina_plugin::said!("down_payment", channel = channel, account = account),
        31 => elaina_plugin::said!("down_key", channel = channel, account = account),
        34 => elaina_plugin::said!("down_forbidden", channel = channel, account = account),
        _ => return None,
    })
}

impl Notify {
    /// 一小时内第一次发生这件事。均摊 O(1)。
    fn fresh(&self, what: String, now: i64) -> bool {
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        if told.len() >= MANY {
            told.retain(|_, at| now - *at < HOUR_MS);
        }
        // 时间往回拨时也弹。
        if told.get(&what).is_some_and(|at| (0..HOUR_MS).contains(&(now - at))) {
            return false;
        }
        told.insert(what, now);
        true
    }

    /// 渠道（0）或账号（1）的名字。
    fn name(&self, kind: u8, id: u32) -> Result<String, String> {
        let mut name = None;
        self.host.select("SELECT name FROM label WHERE kind = ?1 AND id = ?2", &[kind.into(), id.into()], |row| {
            name = row.first().and_then(Value::text).map(str::to_owned);
        })?;
        Ok(name.unwrap_or_else(|| format!("#{id}")))
    }

    fn key(&self, t: &TryView<'_>, now: i64, out: &Out) -> Result<(), String> {
        let Some(body) = refused(t.rule, &self.name(0, t.channel)?, &self.name(1, t.account)?) else { return Ok(()) };
        if self.fresh(format!("key {} {}", t.account, t.rule), now) {
            out.notify(&elaina_plugin::said!("account_down").to_string(), &body.to_string());
        }
        Ok(())
    }

    fn failed(&self, view: &RecordView<'_>, now: i64, out: &Out) {
        let tries = view.tries.items();
        let generates = matches!(view.request.operation, operation::GENERATE | operation::COMPACT);
        // 一次都没发出时，4xx 是网关或别的插件拒绝的，不是渠道坏了。
        let hopeless = tries.last().map_or(view.status >= 500, |t| !NOT_THE_CHANNEL.contains(&t.rule));
        if view.outcome != outcome::ERROR || !generates || !hopeless {
            return;
        }
        let model = view.request.model.text().unwrap_or("?");
        if !self.fresh(format!("failed {model}"), now) {
            return;
        }
        let mut channels: Vec<u32> = tries.iter().map(|t| t.channel).collect();
        channels.sort_unstable();
        channels.dedup();
        let text = match channels.len() {
            0 => elaina_plugin::said!("no_channel").to_string(),
            n => elaina_plugin::said!("all_failed", n = n, status = view.status).to_string(),
        };
        out.notify(&elaina_plugin::said!("model_failed", model = model).to_string(), &text);
    }

    /// 读 ft-model-check 刚写下的结论。O(这个请求的结论数)，走索引。
    fn changed(&self, view: &RecordView<'_>, now: i64, out: &Out) -> Result<(), String> {
        const SQL: &str =
            "SELECT channel_id, account_id, json_extract(detail, '$.sent'), json_extract(detail, '$.reported')
            FROM ft_findings WHERE sample_request = ?1 AND detector = 'ft-model-check' AND verdict = 'mismatch'
            AND json_extract(detail, '$.field') LIKE 'model%'";
        let mut found = Vec::new();
        self.host.select(SQL, &[view.request.id.into()], |row| {
            if let [Value::Int(channel), Value::Int(account), sent, reported] = row {
                let text = |v: &Value<'_>| v.text().unwrap_or("?").to_owned();
                found.push((*channel as u32, *account as u32, text(sent), text(reported)));
            }
        })?;
        for (channel, account, sent, reported) in found {
            if self.fresh(format!("model {account} {sent} {reported}"), now) {
                let (channel, account) = (self.name(0, channel)?, self.name(1, account)?);
                out.notify(&elaina_plugin::said!("mismatch").to_string(), &elaina_plugin::said!("mismatch_body", channel = channel, account = account, sent = sent, reported = reported).to_string());
            }
        }
        Ok(())
    }
}

impl Plugin for Notify {
    const HOOKS: u32 = hook::RECORD | hook::TASK;
    type Convert = ();

    fn create(host: Host, text: &str) -> Result<Self, String> {
        Ok(Notify { host, settings: Live::new(settings(text)?), told: Mutex::default() })
    }

    fn configure(&self, text: &str) -> Result<(), String> {
        self.settings.set(settings(text)?);
        Ok(())
    }

    /// 时间 O(尝试数)。要弹的时候才查名字。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        if view.detail_lost > 0 {
            return Ok(());
        }
        let on = self.settings.get();
        let now = view.time_ms + i64::from(view.duration_ms);
        if on.key_invalid {
            view.tries.items().iter().try_for_each(|t| self.key(t, now, out))?;
        }
        if on.all_failed {
            self.failed(view, now, out);
        }
        if on.model_changed { self.changed(view, now, out) } else { Ok(()) }
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        if view.kind == task::ACTION && view.name.text() == Some("test") {
            out.notify(&elaina_plugin::said!("test_title").to_string(), &elaina_plugin::said!("test_body").to_string());
            out.result(&json!({ "sent": true }).to_string());
        }
        Ok(())
    }
}

plugin!(Notify);
