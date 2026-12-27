//! 渠道冷却、最近结果和被动额度。纯内存。
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hyper::header::HeaderMap;

use crate::types::Quota;

const RECENT: usize = 13;
const QUOTA_HEADERS: [(&str, &str, f64); 4] = [
    ("anthropic-ratelimit-unified-5h-utilization", "5小时窗口", 100.0),
    ("anthropic-ratelimit-unified-7d-utilization", "7天窗口", 100.0),
    ("x-codex-primary-used-percent", "主窗口", 1.0),
    ("x-codex-secondary-used-percent", "次窗口", 1.0),
];

#[derive(Default)]
struct State {
    until: Option<Instant>,
    reason: String,
    streak: u32,
    recent: VecDeque<bool>,
    quota: Vec<Quota>,
}

impl State {
    fn push(&mut self, ok: bool) {
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(ok);
    }
}

#[derive(Default)]
pub struct View {
    pub cooldown_s: u32,
    pub cooldown_reason: String,
    pub recent: Vec<bool>,
    pub quota: Vec<Quota>,
}

#[derive(Default)]
pub struct Health(Mutex<HashMap<u32, State>>);

impl Health {
    fn lock(&self) -> MutexGuard<'_, HashMap<u32, State>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 仍在冷却时返回恢复时间。
    pub fn cooling(&self, id: u32, now: Instant) -> Option<Instant> {
        self.lock().get(&id)?.until.filter(|t| *t > now)
    }

    pub fn success(&self, id: u32) {
        let mut map = self.lock();
        let s = map.entry(id).or_default();
        s.until = None;
        s.reason.clear();
        s.streak = 0;
        s.push(true);
    }

    /// `status` 为 0 表示连接失败。
    pub fn failure(&self, id: u32, status: u16, retry_after: Option<u64>) {
        let mut map = self.lock();
        let s = map.entry(id).or_default();
        s.push(false);
        let secs = match status {
            404 => return,
            429 => retry_after.unwrap_or(30).min(3600),
            401..=403 => 600,
            _ => {
                s.streak += 1;
                [5, 15, 60][(s.streak.min(3) - 1) as usize]
            }
        };
        s.until = Some(Instant::now() + Duration::from_secs(secs));
        s.reason = if status == 0 { "连接失败".into() } else { format!("HTTP {status}") };
    }

    pub fn observe(&self, id: u32, headers: &HeaderMap) {
        for (header, label, scale) in QUOTA_HEADERS {
            let Some(v) = headers.get(header).and_then(|v| v.to_str().ok()?.parse::<f64>().ok())
            else {
                continue;
            };
            let value = format!("{:.0}%", v * scale);
            let mut map = self.lock();
            let quota = &mut map.entry(id).or_default().quota;
            match quota.iter_mut().find(|q| q.label == label) {
                Some(q) => q.value = value,
                None => quota.push(Quota { label: label.into(), value }),
            }
        }
    }

    pub fn view(&self, id: u32) -> View {
        let map = self.lock();
        let Some(s) = map.get(&id) else { return View::default() };
        let left = s.until.map_or(Duration::ZERO, |t| t.saturating_duration_since(Instant::now()));
        let cooldown_s = left.as_secs_f64().ceil() as u32;
        View {
            cooldown_s,
            cooldown_reason: if cooldown_s > 0 { s.reason.clone() } else { String::new() },
            recent: s.recent.iter().copied().collect(),
            quota: s.quota.clone(),
        }
    }

    pub fn reset(&self, id: u32) {
        if let Some(s) = self.lock().get_mut(&id) {
            s.until = None;
            s.reason.clear();
            s.streak = 0;
        }
    }

    pub fn remove(&self, id: u32) {
        self.lock().remove(&id);
    }
}
