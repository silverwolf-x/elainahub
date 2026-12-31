//! 上游在响应头里自报的额度窗口。时间 O(头数)。
use hyper::HeaderMap;
use hyper::header::{HeaderName, HeaderValue};

use crate::types::QuotaWindow;

const fn name(text: &'static str) -> HeaderName {
    HeaderName::from_static(text)
}

/// Claude 每个窗口一组头：`…-5h-utilization`（0 到 1 的小数）和 `…-5h-reset`（Unix 秒）。
const CLAUDE: &str = "anthropic-ratelimit-unified-";
/// Fable 周限额的窗口名。响应头和用量接口的几种写法都归到它，界面按它显示名字。
pub(crate) const FABLE_WEEK: &str = "7d fable";
/// 名字、已用（百分数）、窗口长度（分钟）、重置时间（Unix 秒）。
static CODEX: [(&str, HeaderName, HeaderName, HeaderName); 2] = [
    (
        "primary",
        name("x-codex-primary-used-percent"),
        name("x-codex-primary-window-minutes"),
        name("x-codex-primary-reset-at"),
    ),
    (
        "secondary",
        name("x-codex-secondary-used-percent"),
        name("x-codex-secondary-window-minutes"),
        name("x-codex-secondary-reset-at"),
    ),
];

/// 窗口长度换成 `5h`、`7d` 这样的标签。
pub(crate) fn label(minutes: i64) -> Option<String> {
    match minutes {
        ..=0 => None,
        m if m % 1440 == 0 => Some(format!("{}d", m / 1440)),
        m if m % 60 == 0 => Some(format!("{}h", m / 60)),
        m => Some(format!("{m}m")),
    }
}

/// 百分数统一保留六位小数，同时生成界面使用的千分比。
pub(super) fn usage(percent: f64) -> Option<(f64, u16)> {
    let rounded = (percent * 1_000_000.0).round() / 1_000_000.0;
    (rounded.is_finite() && percent >= 0.0)
        .then(|| (rounded, (percent * 10.0).round().min(1000.0) as u16))
}

/// Unix 秒换成毫秒。2001 年以前和 2286 年以后的不认。
pub(crate) fn reset_ms(seconds: i64) -> Option<i64> {
    (1_000_000_000..10_000_000_000).contains(&seconds).then(|| seconds * 1000)
}

/// 返回读到的窗口，和读不懂的头的个数。
pub(super) fn read(headers: &HeaderMap, now_ms: i64) -> (Vec<QuotaWindow>, u32) {
    let mut bad = 0;
    let mut windows = Vec::new();
    let text = |name: &HeaderName| headers.get(name).map(|v| v.to_str().unwrap_or_default().trim());
    let mut push = |label: String, used: &str, scale: f64, reset: Option<&str>| {
        let Some((used_percent, used_permille)) = used.parse::<f64>().ok()
            .and_then(|v| usage(v * (100.0 / scale))) else {
            bad += 1;
            return;
        };
        let reset_at_ms = match reset.map(|text| text.parse().ok().and_then(reset_ms)) {
            None => 0,
            Some(Some(at)) => at,
            Some(None) => {
                bad += 1;
                0
            }
        };
        windows.push(QuotaWindow { total_usd: None, quota_source: None, used_percent, label, used_permille, reset_at_ms, seen_at_ms: now_ms });
    };
    for (name, used) in headers {
        let window = name.as_str().strip_prefix(CLAUDE).and_then(|rest| rest.strip_suffix("-utilization"));
        // 只认时间窗口。`overage` 这类不是窗口，不能参与选路。
        let Some(window) = window.filter(|w| w.starts_with(|c: char| c.is_ascii_digit())) else { continue };
        let reset = headers.get(format!("{CLAUDE}{window}-reset"));
        let plain = |v: &HeaderValue| v.to_str().unwrap_or_default().trim().to_owned();
        // Fable 的周限额在响应头里叫 `7d_oi`。只算某个模型的窗口标签里都带空格，见 `State::fullest`。
        let label = if window == "7d_oi" { FABLE_WEEK.to_owned() } else { window.replace('_', " ") };
        push(label, &plain(used), 1.0, reset.map(plain).as_deref());
    }
    for (name, used, minutes, reset) in &CODEX {
        if let Some(value) = text(used) {
            let length = text(minutes).and_then(|m| m.parse().ok()).and_then(label);
            push(length.unwrap_or_else(|| (*name).to_owned()), value, 100.0, text(reset));
        }
    }
    (windows, bad)
}
