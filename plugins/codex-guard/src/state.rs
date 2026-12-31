//! 一个账号的状态机。只有这里改状态，别处只交事件。
use serde_json::{Value as Json, json};

/// 确认降智要连着几轮命中，放回要连着几轮正常。单次命中的可信度不够。
const ROUNDS: u32 = 2;
/// 只有被动信号时，连着这么多轮说不准就停止检测。
const GIVE_UP: u32 = 3;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;
/// 第一次命中后隔多久复检。
const CONFIRM_AFTER: i64 = 30 * MINUTE;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Unknown,
    Clear,
    Suspect,
    Degraded,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Unknown => "unknown",
            State::Clear => "clear",
            State::Suspect => "suspect",
            State::Degraded => "degraded",
        }
    }

    pub fn parse(name: &str) -> Option<State> {
        [State::Unknown, State::Clear, State::Suspect, State::Degraded].into_iter().find(|s| s.name() == name)
    }
}

pub enum Event {
    /// 被动信号。只触发复测。
    Signal,
    /// 一轮主动检测的结果：命中、正常、说不准。
    Hit,
    Pass,
    Unsure,
    /// 主动检测没有跑完。
    Failed,
    /// 用户手动放回，或者账号已经删除。
    Release,
}

/// 各种间隔，毫秒。
pub struct Pace {
    pub cooldown: i64,
    pub recheck: i64,
}

#[derive(Default)]
pub struct Account {
    pub channel: u32,
    pub state: State,
    /// 朝下一个状态已经连着几轮。
    pub streak: u32,
    pub unsure: u32,
    pub checked_ms: i64,
    /// 下次复测的时间。0 表示不安排。
    pub next_ms: i64,
    /// 这之前的被动信号只记录，不触发复测。
    pub quiet_ms: i64,
    pub day: i64,
    pub sent: u32,
    /// `{种类: {count, detail, time_ms}}`
    pub signals: Json,
    pub last: Json,
}

impl Account {
    pub fn avoided(&self) -> bool {
        self.state == State::Degraded || self.state == State::Suspect && self.streak > 0
    }

    pub fn step(&mut self, event: &Event, now: i64, pace: &Pace) {
        use State::{Clear, Degraded, Suspect, Unknown};
        let settle = |this: &mut Account, state| {
            (this.state, this.streak, this.unsure) = (state, 0, 0);
            (this.next_ms, this.quiet_ms) = (0, now + pace.cooldown);
        };
        match (self.state, event) {
            (Unknown | Clear, Event::Signal) if now >= self.quiet_ms => {
                (self.state, self.streak, self.unsure, self.next_ms) = (Suspect, 0, 0, now);
            }
            (_, Event::Signal) => {}
            (Degraded, Event::Hit) => (self.streak, self.next_ms) = (0, now + pace.recheck),
            (Unknown | Clear, Event::Hit) => {
                (self.state, self.streak, self.unsure, self.next_ms) = (Suspect, 1, 0, now + CONFIRM_AFTER);
            }
            (Suspect, Event::Hit) => {
                self.streak += 1;
                self.unsure = 0;
                self.next_ms = now + CONFIRM_AFTER;
                if self.streak >= ROUNDS {
                    (self.state, self.streak, self.next_ms) = (Degraded, 0, now + pace.recheck);
                }
            }
            (Degraded, Event::Pass) => {
                self.streak += 1;
                self.next_ms = now + pace.recheck;
                if self.streak >= ROUNDS {
                    settle(self, Clear);
                }
            }
            (_, Event::Pass) => settle(self, Clear),
            (Suspect, Event::Unsure) => {
                self.unsure += 1;
                self.next_ms = now + CONFIRM_AFTER;
                if !self.avoided() && self.unsure >= GIVE_UP {
                    settle(self, Unknown);
                }
            }
            (Suspect, Event::Failed) => self.next_ms = now + CONFIRM_AFTER,
            (Degraded, Event::Unsure | Event::Failed) => (self.streak, self.next_ms) = (0, now + pace.recheck),
            (Unknown | Clear, Event::Unsure) => {}
            (_, Event::Failed) => self.next_ms = 0,
            (_, Event::Release) => settle(self, Unknown),
        }
    }

    /// 今天还能发几个。按 UTC 的天算。
    pub fn left(&mut self, now: i64, daily: u32) -> u32 {
        if self.day != now / DAY {
            (self.day, self.sent) = (now / DAY, 0);
        }
        daily.saturating_sub(self.sent)
    }

    pub fn tomorrow(&self) -> i64 {
        (self.day + 1) * DAY
    }

    pub fn note(&mut self, kind: &str, detail: &str, now: i64) {
        let count = self.signals[kind]["count"].as_u64().unwrap_or(0) + 1;
        if !self.signals.is_object() {
            self.signals = json!({});
        }
        self.signals[kind] = json!({"count": count, "detail": detail, "time_ms": now});
    }
}

pub const fn hours(n: i64) -> i64 {
    n * HOUR
}
