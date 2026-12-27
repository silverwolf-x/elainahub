//! 空回复换下一家。规则见 docs/plans/57-ft-empty-guard.md。
//! 什么算空、提交前扣住多少，都由主程序的提交点决定，这里只说“不算数”。O(1)，不分配。
use elaina_plugin::{EndView, Host, Plugin, hook, outcome, plugin};

struct EmptyGuard;

impl Plugin for EmptyGuard {
    const HOOKS: u32 = hook::END;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(EmptyGuard)
    }

    fn end(&self, view: &EndView<'_>) -> bool {
        view.outcome == outcome::EMPTY && view.committed == 0
    }
}

plugin!(EmptyGuard);
