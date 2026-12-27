//! 上游在响应头里自报的额度窗口。时间 O(1)，头的个数固定。
use hyper::HeaderMap;
use hyper::header::HeaderName;

use crate::types::QuotaWindow;

const fn name(text: &'static str) -> HeaderName {
    HeaderName::from_static(text)
}

/// 标签、已用（0 到 1 的小数）、重置时间（Unix 秒）。
static CLAUDE: [(&str, HeaderName, HeaderName); 2] = [
    ("5h", name("anthropic-ratelimit-unified-5h-utilization"), name("anthropic-ratelimit-unified-5h-reset")),
    ("7d", name("anthropic-ratelimit-unified-7d-utilization"), name("anthropic-ratelimit-unified-7d-reset")),
];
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

/// 比例换成千分比。不是有限的非负数就不认。
pub(crate) fn permille(share: f64) -> Option<u16> {
    (share.is_finite() && share >= 0.0).then(|| (share * 1000.0).round().min(1000.0) as u16)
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
        let Some(used_permille) = used.parse::<f64>().ok().and_then(|v| permille(v / scale)) else {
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
        windows.push(QuotaWindow { label, used_permille, reset_at_ms, seen_at_ms: now_ms });
    };
    for (label, used, reset) in &CLAUDE {
        if let Some(value) = text(used) {
            push((*label).to_owned(), value, 1.0, text(reset));
        }
    }
    for (name, used, minutes, reset) in &CODEX {
        if let Some(value) = text(used) {
            let length = text(minutes).and_then(|m| m.parse().ok()).and_then(label);
            push(length.unwrap_or_else(|| (*name).to_owned()), value, 100.0, text(reset));
        }
    }
    (windows, bad)
}
