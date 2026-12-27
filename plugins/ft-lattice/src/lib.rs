//! gpt-5.5 的推理 token 常停在 518n-2。这里只数次数，读时聚合，不存状态。
use elaina_plugin::{Host, Out, Plugin, RecordView, TryView, Value, hook, plugin};
use serde_json::json;

/// `Tokens::reported` 里推理 token 的位。
const REASONING: u8 = 1 << 1;
const VERSION: u32 = 1;
const STEP: u64 = 518;
const MODEL: &str = "gpt-5.5";
/// 这三个阈值也写在 `plugin.toml` 的视图里，要一起改。
const MIN_SAMPLES: i64 = 50;
const MIN_HITS: i64 = 5;
const MIN_PERCENT: i64 = 1;
const DAY_MS: i64 = 86_400_000;
const WINDOW_MS: i64 = 7 * DAY_MS;

const COUNT: &str = "SELECT count(*), count(*) FILTER (WHERE (reasoning_tokens + 2) % 518 = 0) FROM ft_facts
WHERE time_ms >= ?1 AND channel_id = ?2 AND account_id = ?3 AND model_sent = ?4 AND reasoning_tokens > 0
  AND status BETWEEN 200 AND 299";

struct Lattice {
    host: Host,
}

/// 命中的才返回发出的模型名。
fn hit<'a>(t: &TryView<'a>) -> Option<&'a str> {
    let model = t.model_sent.text()?;
    let watched = model.get(..MODEL.len()).is_some_and(|head| head.eq_ignore_ascii_case(MODEL));
    let known = t.tokens.reported & REASONING != 0 && t.tokens.reasoning > 0 && (200..300).contains(&t.status);
    (watched && known && (t.tokens.reasoning + 2).is_multiple_of(STEP)).then_some(model)
}

impl Lattice {
    fn pair(&self, sql: &str, args: &[Value<'_>]) -> Result<[i64; 2], String> {
        let mut found = [0; 2];
        self.host.select(sql, args, |row| {
            for (to, from) in found.iter_mut().zip(row) {
                *to = from.int().unwrap_or(0);
            }
        })?;
        Ok(found)
    }

    /// 只在命中时跑。时间 O(最近 7 天的尝试数)，当天报过就是 O(log n)。
    fn judge(&self, view: &RecordView<'_>, t: &TryView<'_>, model: &str, out: &Out) -> Result<(), String> {
        let table = "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'ft_facts'";
        if self.pair(table, &[])?[0] == 0 {
            return Ok(()); // 事实功能没开过，插件页已经提示要先打开它。
        }
        let key = format!("{}:{}:{model}:{}", t.channel, t.account, view.time_ms / DAY_MS);
        let told = "SELECT count(*) FROM ft_findings WHERE detector = 'ft-lattice' AND version = ?1 AND dedup_key = ?2";
        if self.pair(told, &[VERSION.into(), key.as_str().into()])?[0] > 0 {
            return Ok(());
        }
        let args = [(view.time_ms - WINDOW_MS).into(), t.channel.into(), t.account.into(), model.into()];
        let [n, hits] = self.pair(COUNT, &args)?;
        if n >= MIN_SAMPLES && hits >= MIN_HITS && hits * 100 >= n * MIN_PERCENT {
            let finding = json!({
                "detector": "ft-lattice", "version": VERSION, "created_ms": view.time_ms,
                "channel_id": t.channel, "account_id": t.account, "model": model,
                "verdict": "drift", "metric": "reasoning_518n_minus_2",
                "before": 1.0 / STEP as f64, "after": hits as f64 / n as f64,
                "sample": [view.request.id, t.seq], "dedup_key": key,
            });
            out.finding(&finding.to_string());
        }
        Ok(())
    }
}

impl Plugin for Lattice {
    const HOOKS: u32 = hook::RECORD;
    type Convert = ();

    fn create(host: Host, _settings: &str) -> Result<Self, String> {
        Ok(Lattice { host })
    }

    /// 没有命中时每次尝试一次取模。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        for t in view.tries.items() {
            if let Some(model) = hit(t) {
                self.judge(view, t, model, out)?;
            }
        }
        Ok(())
    }
}

plugin!(Lattice);
