//! 每次尝试写一行事实。解析在主程序里做过了，这里只管写表。不下结论。
use elaina_plugin::{Host, Out, Plugin, RecordView, TryView, Value, class, hook, operation, plugin};

/// `Tokens::reported` 的位。
const CACHE_READ: u8 = 1;
const REASONING: u8 = 1 << 1;

struct Facts;

/// 不是普通对话的先写操作，再看客户端自报的类别。
fn kind<'a>(view: &RecordView<'a>) -> Option<&'a str> {
    match (view.request.operation, view.request.class) {
        (operation::COUNT_TOKENS, _) => Some("count_tokens"),
        (operation::MODELS, _) => Some("models"),
        (operation::COMPACT, _) | (_, class::COMPACTION) => Some("compaction"),
        (_, class::MAIN) => Some("main"),
        (_, class::SUBAGENT) => Some("subagent"),
        (_, class::WORKFLOW) => Some("workflow"),
        (_, class::AUXILIARY) => Some("auxiliary"),
        _ => view.request.headers.find("x-claude-code-request-class"),
    }
}

/// 指纹按位存，0 表示不知道。
fn print(v: u64) -> Option<Value<'static>> {
    (v != 0).then(|| Value::Int(v.cast_signed()))
}

fn write(view: &RecordView<'_>, t: &TryView<'_>, out: &Out) {
    let counted = |bit: u8, v: u64| (t.tokens.reported & bit != 0).then_some(v);
    let row = [
        Value::Null,
        // 编号的高位就是开始时间。按请求查时先用它走索引。
        (view.request.id >> 10).into(),
        view.request.id.into(),
        t.seq.into(),
        t.channel.into(),
        t.account.into(),
        t.status.into(),
        if t.stream != 0 { "sse" } else { "http" }.into(),
        kind(view).into(),
        view.request.model.into(),
        t.model_sent.into(),
        t.model_head.into(),
        t.model_first.into(),
        t.model_last.into(),
        t.effort_sent.into(),
        t.effort_reported.into(),
        t.tier_sent.into(),
        t.tier_reported.into(),
        t.top_p_sent.into(),
        t.top_p_reported.into(),
        counted(REASONING, t.tokens.reasoning).into(),
        counted(CACHE_READ, t.tokens.cache_read).into(),
        t.finish.into(),
        t.fallback.into(),
        t.safety.into(),
        t.fingerprint.into(),
        t.upstream_request_id.into(),
        (t.ttft_ms != u32::MAX).then_some(t.ttft_ms).into(),
        t.duration_ms.into(),
        t.body_bytes.into(),
        t.partial.into(),
        print(view.request.session).into(),
        print(view.prefix).into(),
    ];
    out.row("", &row);
}

impl Plugin for Facts {
    const HOOKS: u32 = hook::RECORD;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(Facts)
    }

    /// 时间 O(尝试数)。丢了明细的合并记录没有尝试，不写。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        view.tries.items().iter().for_each(|t| write(view, t, out));
        Ok(())
    }
}

plugin!(Facts);
