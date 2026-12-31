//! 交互接口的 SSE 事件：认出开头和结尾，收集用量。
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use crate::forward::relay::Log;
use crate::forward::tap::{Frames, Output, interaction};
use crate::plugins::Plugins;
use crate::said::Said;
use crate::store::Store;
use crate::store::interaction::Backfill;
use crate::store::parse::{InteractionEvent, InteractionUsage};

pub(crate) const PREAMBLE_LIMIT: usize = 1024 * 1024;
/// 上游建好了任务、网关却登记不了，补发的那次取消。
pub(crate) const ROLLBACK_WHY: &str = "attempt.session_rollback";

pub(crate) enum Terminal {
    Complete,
    Failed(Bytes),
    Canceled,
    Incomplete,
}

/// 查询的旁路用量绝不写入查询尝试本身。
pub(crate) struct Query {
    pub(crate) id: Arc<str>,
    pub(crate) target: u64,
    pub(crate) store: Store,
    pub(crate) plugins: Arc<Plugins>,
    pub(crate) usage: InteractionUsage,
    pub(crate) identified: bool,
}

pub(crate) struct Events {
    query: Option<Query>,
    frames: Frames,
    pub(crate) created: Option<String>,
    pub(crate) terminal: Option<Terminal>,
}

impl Events {
    pub(crate) fn new(query: Option<Query>) -> Self {
        Self { query, frames: Frames::new(PREAMBLE_LIMIT), created: None, terminal: None }
    }

    pub(crate) fn unclosed(&self) -> bool {
        self.frames.unclosed()
    }

    pub(crate) fn feed(&mut self, chunk: &[u8], log: &mut Log) -> Result<usize, Said> {
        let Self { query, frames, created, terminal } = self;
        if terminal.is_some() {
            return Ok(0);
        }
        let (mut content, mut output) = (false, Output::default());
        let mut invalid = None;
        let attempt = log.this();
        let whole = frames.feed(chunk, |event| {
            if !event.cut.is_empty() || event.data.len() > PREAMBLE_LIMIT {
                attempt.partial = true;
                invalid = Some(Said::new("error.session_response_limit"));
                return false;
            }
            if event.name == b"step.start" {
                output.merge(interaction(event.data));
                return true;
            }
            let checkpoint = matches!(event.name, b"interaction.status_update" | b"step.stop");
            if !checkpoint && !matches!(event.name,
                b"" | b"interaction.created" | b"interaction.completed" | b"interaction.cancelled" | b"error" | b"step.delta")
            {
                return true;
            }
            if event.name.is_empty() && event.data.trim_ascii().is_empty() {
                return true;
            }
            let value = match serde_json::from_slice::<InteractionEvent>(event.data) {
                Ok(value) => value,
                Err(error) => {
                    log::warn!("交互流事件无法解析，位置 {}:{}", error.line(), error.column());
                    if checkpoint {
                        return true;
                    }
                    invalid = Some(Said::new("attempt.invalid_terminal"));
                    return false;
                }
            };
            let kind = value.event_type.as_deref().map_or(event.name, str::as_bytes);
            if !event.name.is_empty() && event.name != kind {
                if checkpoint {
                    log::warn!("交互流累计用量事件的类型与 SSE 事件名不一致");
                    return true;
                }
                invalid = Some(Said::new("attempt.invalid_terminal"));
                return false;
            }
            if let Some(query) = query {
                for id in [value.interaction_id.as_deref(), value.interaction.as_ref().and_then(|v| v.id.as_deref())]
                    .into_iter().flatten()
                {
                    if id != query.id.as_ref() {
                        invalid = Some(Said::new("error.session_response"));
                        return false;
                    }
                    query.identified = true;
                }
            }
            let report = query.as_mut().map(|q| &mut q.usage).or_else(|| attempt.interaction.as_deref_mut());
            match kind {
                b"interaction.created" if created.is_none() => {
                    if let Some(mut interaction) = value.interaction {
                        *created = interaction.id.take();
                        if let Some(report) = report {
                            interaction.observe(report, None);
                        }
                    }
                    if created.is_none() {
                        invalid = Some(Said::new("error.session_response"));
                    }
                }
                b"interaction.completed" => {
                    let finish = match value.interaction.as_ref().filter(|v| v.status.is_some()) {
                        None => Some("completed"),
                        Some(interaction) => interaction.finish(),
                    };
                    *terminal = match finish {
                        Some("failed") => Some(Terminal::Failed(Bytes::copy_from_slice(event.data))),
                        Some("cancelled") => Some(Terminal::Canceled),
                        Some("incomplete") => Some(Terminal::Incomplete),
                        Some(_) => Some(Terminal::Complete),
                        None => {
                            invalid = Some(Said::new("attempt.invalid_terminal"));
                            None
                        }
                    };
                    if let Some(report) = report {
                        let mut value = value;
                        let interaction = value.interaction.take();
                        value.observe(report, false, finish);
                        if let Some(interaction) = interaction {
                            interaction.observe(report, finish);
                        }
                    }
                }
                b"interaction.cancelled" => {
                    *terminal = Some(Terminal::Canceled);
                    if let Some(report) = report {
                        let mut value = value;
                        let interaction = value.interaction.take();
                        value.observe(report, false, Some("cancelled"));
                        if let Some(interaction) = interaction {
                            interaction.observe(report, Some("cancelled"));
                        }
                    }
                }
                b"interaction.status_update" | b"step.stop" | b"step.delta" => {
                    let delta = kind == b"step.delta";
                    content |= delta;
                    if delta {
                        output.merge(interaction(event.data));
                    }
                    if let Some(report) = report {
                        value.observe(report, delta, None);
                    }
                }
                b"error" => *terminal = Some(Terminal::Failed(Bytes::copy_from_slice(event.data))),
                b"step.start" => output.merge(interaction(event.data)),
                _ => {}
            }
            terminal.is_none() && invalid.is_none()
        });
        log.stepped(content, output);
        if invalid.is_none() && terminal.is_some() && let Some(query) = query.take() && query.identified {
            backfill(query);
        }
        invalid.map_or(Ok(whole), Err)
    }

    pub(crate) fn cut_event(message: &str) -> Bytes {
        let data = serde_json::json!({
            "event_type": "error",
            "error": {"code": "upstream_cut", "message": message}
        });
        format!("event: error\ndata: {data}\n\n").into()
    }
}

/// 客户端查到后台的交互任务结束时，把用量和费用补回创建它的那条请求。
pub(crate) fn backfill(query: Query) {
    let Query { target, usage, store, plugins, .. } = query;
    let Some((usage, tier)) = usage.finished() else { return };
    tokio::spawn(async move {
        // 创建那条请求可能还在写进库，过一会儿再补。
        for wait in [0_u64, 200, 500, 1000, 2000, 4000, 8000] {
            if wait != 0 {
                tokio::time::sleep(Duration::from_millis(wait)).await;
            }
            match store.backfill(plugins.clone(), target, usage, tier.clone()) {
                Ok(Backfill::Missing) => {}
                Ok(_) => return,
                Err(why) => {
                    let text = why.say().text(crate::said::DEFAULT);
                    log::warn!("后台任务 {target} 的用量补不上：{text}");
                    return;
                }
            }
        }
        log::warn!("后台任务 {target} 的用量补不上：创建它的请求还没写进库");
    });
}
