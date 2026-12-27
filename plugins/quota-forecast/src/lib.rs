//! 从响应头里读额度，按最近的速率估计什么时候用完。只在写线程上跑。
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use elaina_plugin::{Headers, Host, Out, Plugin, RecordView, hook, plugin};

const MINUTE_MS: i64 = 60_000;
/// 只看最近 30 分钟，至多 32 个点。
const WINDOW_MS: i64 = 30 * MINUTE_MS;
const POINTS: usize = 32;
/// 点数或跨度不到这么多时不估计。
const FEWEST: usize = 3;
const SHORTEST_MS: i64 = 10 * MINUTE_MS;
/// 并行的请求回报的先后不准：降一个百分点以内当作没看见，降得更多才是清零了。
const WOBBLE: f64 = 0.01;
/// 上游报的重置时间会差几秒。
const SAME_RESET_MS: i64 = 2 * MINUTE_MS;

const CLAUDE: [(&str, &str, &str); 2] = [
    ("5h", "anthropic-ratelimit-unified-5h-utilization", "anthropic-ratelimit-unified-5h-reset"),
    ("7d", "anthropic-ratelimit-unified-7d-utilization", "anthropic-ratelimit-unified-7d-reset"),
];
const CODEX: [(&str, &str, &str, &str); 2] = [
    ("primary", "x-codex-primary-used-percent", "x-codex-primary-window-minutes", "x-codex-primary-reset-at"),
    ("secondary", "x-codex-secondary-used-percent", "x-codex-secondary-window-minutes", "x-codex-secondary-reset-at"),
];

/// 上游回报的一个窗口。`used` 是 0 到 1，`reset_ms` 是 0 表示没说。
struct Report {
    quota: String,
    used: f64,
    reset_ms: i64,
}

fn length(minutes: Option<i64>, name: &str) -> String {
    match minutes {
        Some(m) if m > 0 && m % 1440 == 0 => format!("{}d", m / 1440),
        Some(m) if m > 0 && m % 60 == 0 => format!("{}h", m / 60),
        Some(m) if m > 0 => format!("{m}m"),
        _ => name.to_owned(),
    }
}

fn reports(headers: &Headers<'_>) -> Vec<Report> {
    let int = |name: &str| headers.find(name).and_then(|text| text.trim().parse::<i64>().ok());
    let share = |name: &str, whole: f64| {
        let used = headers.find(name)?.trim().parse::<f64>().ok()? / whole;
        (0.0..=1.0).contains(&used).then_some(used)
    };
    let reset = |name: &str| int(name).filter(|s| (1_000_000_000..10_000_000_000).contains(s)).map_or(0, |s| s * 1000);
    let claude = CLAUDE.iter().filter_map(|(quota, used, at)| {
        Some(Report { quota: (*quota).to_owned(), used: share(used, 1.0)?, reset_ms: reset(at) })
    });
    let codex = CODEX.iter().filter_map(|(name, used, minutes, at)| {
        Some(Report { quota: length(int(minutes), name), used: share(used, 100.0)?, reset_ms: reset(at) })
    });
    claude.chain(codex).collect()
}

#[derive(Default)]
struct Ring {
    reset_ms: i64,
    /// 时间和已用，从旧到新。
    points: VecDeque<(i64, f64)>,
}

impl Ring {
    /// 返回这个点有没有用上。均摊 O(1)。
    fn add(&mut self, at: i64, used: f64, reset_ms: i64, now: i64) -> bool {
        if let Some(&(last, before)) = self.points.back() {
            // 钟走快过又拨回来，以前的点就落在将来，不能再用。并行的请求只会比上一个点早，不会比现在晚。
            let ahead = last > now + MINUTE_MS;
            if at < last && !ahead {
                return false;
            }
            let moved = (reset_ms - self.reset_ms).abs() > SAME_RESET_MS;
            if ahead || moved || used < before - WOBBLE {
                self.points.clear();
            } else if used < before {
                return false;
            }
        }
        self.reset_ms = reset_ms;
        while self.points.front().is_some_and(|(first, _)| at - first > WINDOW_MS) {
            self.points.pop_front();
        }
        // 一分钟以内只留最后一个，32 个点就够 30 分钟。
        let n = self.points.len();
        if n >= 2 && at - self.points[n - 2].0 < MINUTE_MS {
            self.points.pop_back();
        }
        if self.points.len() == POINTS {
            self.points.pop_front();
        }
        self.points.push_back((at, used));
        true
    }

    fn span(&self) -> i64 {
        self.points.back().zip(self.points.front()).map_or(0, |(last, first)| last.0 - first.0)
    }

    /// 首尾两点连线，到 100% 的时间。O(1)。
    fn empty_ms(&self) -> Option<i64> {
        let (first, last) = (self.points.front()?, self.points.back()?);
        let grown = last.1 - first.1;
        if self.points.len() < FEWEST || self.span() < SHORTEST_MS || grown <= 0.0 {
            return None;
        }
        Some(last.0 + ((1.0 - last.1) * self.span() as f64 / grown) as i64)
    }
}

struct Forecast {
    /// 每个账号的每个窗口。至多账号数的四倍。
    rings: Mutex<HashMap<(u32, String), Ring>>,
}

impl Plugin for Forecast {
    const HOOKS: u32 = hook::RECORD;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(Forecast { rings: Mutex::default() })
    }

    fn configure(&self, _settings: &str) -> Result<(), String> {
        Ok(())
    }

    /// 时间 O(尝试数)，头的个数固定。没有额度头的响应什么都不写。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let mut started = view.time_ms;
        for t in view.tries.items() {
            let took = if t.ttft_ms == u32::MAX { t.duration_ms } else { t.ttft_ms };
            let at = started + i64::from(took);
            started += i64::from(t.duration_ms);
            let mut found = reports(&t.response_headers);
            if found.is_empty() {
                found = reports(&t.stream_headers);
            }
            for Report { quota, used, reset_ms } in found {
                let mut rings = self.rings.lock().unwrap_or_else(PoisonError::into_inner);
                let ring = rings.entry((t.account, quota.clone())).or_default();
                if !ring.add(at, used, reset_ms, now) {
                    continue;
                }
                let (empty, points, span) = (ring.empty_ms().unwrap_or(0), ring.points.len() as u64, ring.span());
                drop(rings);
                let row = [
                    t.account.into(),
                    quota.as_str().into(),
                    at.into(),
                    used.into(),
                    reset_ms.into(),
                    empty.into(),
                    points.into(),
                    span.into(),
                ];
                out.row("", &row);
            }
        }
        Ok(())
    }
}

plugin!(Forecast);
