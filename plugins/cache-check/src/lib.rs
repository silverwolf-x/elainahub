//! 数一数本该命中缓存的连续请求命中了几对。
//!
//! 同一渠道、账号、模型、会话、正文前 4 KiB，前一次成功且输入够大，后一次在前一次结束后几分钟内开始，算一对。
use std::collections::HashMap;
use std::mem::take;
use std::sync::{Mutex, PoisonError};

use elaina_plugin::{Host, Live, Out, Plugin, RecordView, hook, operation, outcome, plugin};
use serde_json::Value as Json;

/// 记住多少个会话，两代各一半。
const SESSIONS: usize = 1024;
/// `Tokens::reported` 的位。
const CACHE_READ: u8 = 1;

struct Settings {
    gap_ms: i64,
    min_input: u64,
}

impl Settings {
    fn parse(text: &str) -> Result<Settings, String> {
        let all: Json = serde_json::from_str(text).map_err(|e| format!("设置读不懂：{e}"))?;
        let number = |key: &str| all[key].as_u64().ok_or_else(|| format!("设置里没有 {key}"));
        Ok(Settings { gap_ms: number("gap_min")?.cast_signed() * 60_000, min_input: number("min_input")? })
    }
}

#[derive(PartialEq, Eq, Hash)]
struct Key {
    channel: u32,
    account: u32,
    model: String,
    session: u64,
    prefix: u64,
}

#[derive(Clone, Copy)]
struct Last {
    end_ms: i64,
    input: u64,
}

/// 满一代就丢掉更早的一代，查和写都是 O(1)。
#[derive(Default)]
struct Recent {
    young: HashMap<Key, Last>,
    old: HashMap<Key, Last>,
}

impl Recent {
    /// 记下新的，返回原来的。
    fn swap(&mut self, key: Key, now: Last) -> Option<Last> {
        let before = self.young.remove(&key).or_else(|| self.old.remove(&key));
        if self.young.len() >= SESSIONS / 2 {
            self.old = take(&mut self.young);
        }
        self.young.insert(key, now);
        before
    }
}

struct CacheCheck {
    settings: Live<Settings>,
    recent: Mutex<Recent>,
}

impl Plugin for CacheCheck {
    const HOOKS: u32 = hook::RECORD;
    type Convert = ();

    fn create(_host: Host, text: &str) -> Result<Self, String> {
        Ok(CacheCheck { settings: Live::new(Settings::parse(text)?), recent: Mutex::default() })
    }

    fn configure(&self, text: &str) -> Result<(), String> {
        self.settings.set(Settings::parse(text)?);
        Ok(())
    }

    /// 时间 O(1)。用量不完整的不算。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        let Some(last) = view.tries.items().last() else { return Ok(()) };
        let tokens = &last.tokens;
        let whole = view.outcome == outcome::OK && tokens.state == 0;
        if !whole || view.prefix == 0 || view.request.operation != operation::GENERATE {
            return Ok(());
        }
        let model = last.model_sent.text().unwrap_or_default();
        let key = Key {
            channel: last.channel,
            account: last.account,
            model: model.to_owned(),
            session: view.request.session,
            prefix: view.prefix,
        };
        let input = tokens.input.saturating_add(tokens.cache_read).saturating_add(tokens.cache_write);
        let now = Last { end_ms: view.time_ms + i64::from(view.duration_ms), input };
        let before = self.recent.lock().unwrap_or_else(PoisonError::into_inner).swap(key, now);
        let settings = self.settings.get();
        let Some(before) = before.filter(|b| b.input >= settings.min_input) else { return Ok(()) };
        let gap_ms = view.time_ms - before.end_ms;
        if (0..=settings.gap_ms).contains(&gap_ms) {
            // 上游没报这个字段就是不知道，不能当成没命中。
            let hit = (tokens.reported & CACHE_READ != 0).then_some(tokens.cache_read > 0);
            out.row(
                "",
                &[
                    (view.request.id >> 10).into(),
                    view.request.id.into(),
                    last.channel.into(),
                    last.account.into(),
                    model.into(),
                    hit.into(),
                    gap_ms.into(),
                    input.into(),
                    tokens.cache_read.into(),
                ],
            );
        }
        Ok(())
    }
}

plugin!(CacheCheck);
