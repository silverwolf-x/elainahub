//! 额度快用完的账号先不用。读响应头和保存窗口在主程序里，这里只在选路时给意见。
//! 规则见 docs/plans/56-ft-quota-window.md。
//!
//! `pick` 时间 O(候选数)。没有账号要回避时不分配。
use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

use elaina_plugin::{Host, Out, PickView, Plugin, hook, plugin};
use serde_json::Value as Json;

/// 主程序用它表示不知道用了多少。
const UNKNOWN: u16 = u16::MAX;

struct Quota {
    /// 千分比。
    limit: AtomicU16,
}

fn permille(settings: &str) -> Result<u16, String> {
    let all: Json = serde_json::from_str(settings).map_err(|e| elaina_plugin::said!("settings_bad", detail = e.to_string()).to_string())?;
    let percent = all["percent"].as_u64().and_then(|p| u16::try_from(p).ok()).ok_or(elaina_plugin::said!("percent_int").to_string())?;
    Ok(percent.saturating_mul(10))
}

fn now_ms() -> i64 {
    // 时钟早于 1970 年时当作 0：窗口都没有重置，结果是照常回避。
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

impl Plugin for Quota {
    const HOOKS: u32 = hook::PICK;
    type Convert = ();

    fn create(_host: Host, settings: &str) -> Result<Self, String> {
        Ok(Quota { limit: AtomicU16::new(permille(settings)?) })
    }

    fn configure(&self, settings: &str) -> Result<(), String> {
        self.limit.store(permille(settings)?, Relaxed);
        Ok(())
    }

    /// 不知道什么时候重置的不回避：一直不用它，就再也收不到新的数字。全都要回避时主程序会忽略。
    fn pick(&self, view: &PickView<'_>, out: &Out) -> Result<(), String> {
        let all = view.candidates.items();
        let limit = self.limit.load(Relaxed);
        if all.len() < 2 {
            return Ok(());
        }
        for candidate in all.iter().filter(|c| c.used_permille != UNKNOWN && c.used_permille >= limit) {
            if candidate.reset_at_ms > now_ms() {
                out.avoid(candidate.account, &elaina_plugin::said!("avoid_quota", percent = candidate.used_permille / 10).to_string());
            }
        }
        Ok(())
    }
}

plugin!(Quota);
