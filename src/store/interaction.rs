//! 后台跑的 Gemini Interactions 任务：创建时只有编号，客户端后来查到结束才带着用量。
//! 那时候把用量和费用补回创建它的那条请求，请求、那次尝试和小时汇总在同一个事务里改。
//! 只补还没有用量的创建请求，所以查多少次、同时查几次都只收一次。
//! 网关重启后编号对不上的任务不补，费用仍是未知。
use std::sync::Arc;

use super::cost::{self, Cell};
use super::query::{protocol, usage, usage_state};
use super::redact::HeaderList;
use super::writer::{lost_record, state_code, tokens};
use super::{Hour, HourKey, Store, request_hour};
use crate::plugins::Plugins;
use crate::said::Said;
use crate::store::parse::{Parsed, ParsedTry};
use crate::store::sqlite::{DbError, Stmt, Tx, Value};
use crate::types::{AttemptFacts, Origin, Protocol, Usage, UsageState};

/// 补账的结果。
pub(crate) enum Backfill {
    /// 这次补上了用量和费用。
    Done,
    /// 创建它的请求已经有用量，不改。
    Already,
    /// 创建它的请求还没写进库。
    Missing,
}

impl Store {
    /// 把后台任务结束时的用量和费用补回创建它的那条请求。`target` 是创建请求的编号。
    pub(crate) fn backfill(&self, plugins: Arc<Plugins>, target: u64, usage: Usage) -> Result<Backfill, DbError> {
        let done = self.write(move |tx| record(tx, &plugins, target as i64, usage))?;
        if matches!(done, Backfill::Done) {
            // 旧请求的钱变了，看板要重新读一遍合计。
            let _ = self.shared.live.send(None);
        }
        Ok(done)
    }
}

/// 创建那条请求和它最后一次尝试。长上下文的输入从计价输入取，明细删了也还在。
const PICK: &str = "SELECT r.operation, r.outcome, r.status, r.channel_id, r.account_id, coalesce(r.sent, r.model),
    r.key, r.protocol, r.origin IN ('probe', 'hidden', 'test'),
    r.in_uncached, r.in_cache_read, r.in_cache_write, r.in_cache_write_1h, r.out_tokens, r.out_reasoning, r.usage_state,
    a.seq, a.model_sent, a.official, a.tier_sent, a.tier_reported, a.rule, a.status,
    coalesce(i.time_ms, r.id >> 10), coalesce(i.context, 0)
    FROM request r JOIN attempt a ON a.request_id = r.id AND a.seq = (SELECT max(seq) FROM attempt WHERE request_id = ?1)
    LEFT JOIN attempt_cost_input i ON i.request_id = a.request_id AND i.seq = a.seq
    WHERE r.id = ?1";

struct Target {
    operation: u8,
    outcome: u8,
    status: u16,
    channel: u32,
    account: u32,
    model: String,
    client: String,
    protocol: Protocol,
    own: bool,
    usage: Usage,
    state: UsageState,
    seq: u32,
    sent: String,
    official: Option<String>,
    tier_sent: Option<String>,
    tier_reported: Option<String>,
    rule: u8,
    attempt_status: u16,
    time_ms: i64,
    context: u64,
}

impl Target {
    fn read(tx: &Tx<'_>, request: i64) -> Result<Option<Target>, DbError> {
        let text = |row: &Stmt<'_>, at: i32| (!row.is_null(at)).then(|| row.text(at));
        Ok(tx.rows(PICK, &[Value::Int(request)], |r| Target {
            operation: r.int(0) as u8,
            outcome: r.int(1) as u8,
            status: r.int(2) as u16,
            channel: r.int(3) as u32,
            account: r.int(4) as u32,
            model: r.text(5),
            client: r.text(6),
            protocol: protocol(r, 7).unwrap_or(Protocol::Chat),
            own: r.int(8) != 0,
            usage: usage(r, 9),
            state: usage_state(r.int(15)),
            seq: r.int(16) as u32,
            sent: r.text(17),
            official: text(r, 18),
            tier_sent: text(r, 19),
            tier_reported: text(r, 20),
            rule: r.int(21) as u8,
            attempt_status: r.int(22) as u16,
            time_ms: r.int(23),
            context: r.int(24) as u64,
        })?.pop())
    }
}

fn record(tx: &Tx<'_>, plugins: &Arc<Plugins>, request: i64, usage: Usage) -> Result<Backfill, DbError> {
    let Some(row) = Target::read(tx, request)? else { return Ok(Backfill::Missing) };
    if row.state != UsageState::Missing {
        return Ok(Backfill::Already);
    }
    let before = cost::of(tx, request as u64)?.unwrap_or_default();
    let priced = plugins.price(&credit(&row, request, usage, plugins), tx);
    if priced.unbilled {
        let why = priced.errors.into_iter().next()
            .map_or_else(|| Said::new("error.db.no_plugin"), |e| crate::plugins::said(&e.plugin, &e.reason));
        return Err(DbError::new(1, why));
    }
    if !tx.in_transaction() {
        return Err(DbError::new(13, Said::new("error.db.rolled_back")));
    }
    let rollback = cost::rollback_why();
    let multiple = tx.int(
        "SELECT EXISTS (SELECT 1 FROM attempt WHERE request_id = ?1 AND why <> ?2 LIMIT 1 OFFSET 1)",
        &[Value::Int(request), Value::Text(&rollback)],
    )? != 0;
    let now = cost::settled(tx, request, true, cost::made(tx)?, multiple)?;
    let cell = Cell {
        channel: row.channel,
        account: row.account,
        model: row.model.clone(),
        key: row.client.clone(),
        protocol: row.protocol as u8,
        own: row.own,
    };
    cost::replace(tx, request, &cell, request_hour(request), 1, 1, before, now)?;
    // 用量补到那次尝试、请求和它所在的那一小时上。创建时这几处都还没有用量。
    let old = row.usage;
    let add = Usage {
        input: usage.input.saturating_sub(old.input),
        cache_read: usage.cache_read.saturating_sub(old.cache_read),
        cache_write: usage.cache_write.saturating_sub(old.cache_write),
        cache_write_1h: usage.cache_write_1h.saturating_sub(old.cache_write_1h),
        output: usage.output.saturating_sub(old.output),
        reasoning: usage.reasoning.saturating_sub(old.reasoning),
    };
    let state = Value::Int(state_code(UsageState::Complete));
    let [a, b, c, d, e, f] = tokens(&add);
    tx.cached("UPDATE attempt SET in_uncached = ?1, in_cache_read = ?2, in_cache_write = ?3, in_cache_write_1h = ?4,
        out_tokens = ?5, out_reasoning = ?6, usage_state = ?7 WHERE request_id = ?8 AND seq = ?9")?
        .run(&[a, b, c, d, e, f, state, Value::Int(request), Value::Int(row.seq.into())])?;
    let [a, b, c, d, e, f] = tokens(&add);
    tx.cached("UPDATE request SET in_uncached = in_uncached + ?1, in_cache_read = in_cache_read + ?2,
        in_cache_write = in_cache_write + ?3, in_cache_write_1h = in_cache_write_1h + ?4,
        out_tokens = out_tokens + ?5, out_reasoning = out_reasoning + ?6, usage_state = ?7 WHERE id = ?8")?
        .run(&[a, b, c, d, e, f, state, Value::Int(request)])?;
    let [a, b, c, d, e, f] = tokens(&add);
    tx.cached("UPDATE usage_hourly SET in_uncached = in_uncached + ?1, in_cache_read = in_cache_read + ?2,
        in_cache_write = in_cache_write + ?3, in_cache_write_1h = in_cache_write_1h + ?4,
        out_tokens = out_tokens + ?5, out_reasoning = out_reasoning + ?6
        WHERE hour = ?7 AND channel_id = ?8 AND account_id = ?9 AND model = ?10 AND key = ?11
          AND protocol = ?12 AND own = ?13")?
        .run(&[
            a, b, c, d, e, f, Value::Int(request_hour(request)), Value::Int(row.channel.into()),
            Value::Int(row.account.into()), Value::Text(&row.model), Value::Text(&row.client),
            Value::Int(row.protocol as i64), Value::Int(row.own.into()),
        ])?;
    // 小时汇总那一格是创建时建的，少了就对不上合计。
    if tx.changes() != 1 {
        return Err(DbError::new(1, Said::new("error.db.cost_bucket").with("hour", request_hour(request))));
    }
    Ok(Backfill::Done)
}

/// 只有这次尝试的请求，给价格插件算钱。和 `owed.rs` 补算花费时还原的是一条路子。
fn credit(row: &Target, request: i64, usage: Usage, plugins: &Arc<Plugins>) -> Parsed {
    let key = HourKey {
        hour: request_hour(request),
        channel: row.channel,
        account: row.account,
        model: row.model.clone(),
        client: row.client.as_str().into(),
        origin: Origin::Client,
        protocol: row.protocol,
    };
    let mut parsed = lost_record(&key, &Hour { n: 1, usage, ..Hour::default() }, request as u64, plugins);
    parsed.operation = row.operation;
    parsed.outcome = row.outcome;
    parsed.status = row.status;
    parsed.time_ms = row.time_ms;
    parsed.usage = usage;
    parsed.usage_state = UsageState::Complete;
    parsed.detail_lost = 0;
    parsed.tries.push(ParsedTry {
        seq: row.seq,
        channel_id: row.channel,
        account_id: row.account,
        channel: "".into(),
        account: "".into(),
        official: row.official.as_deref().map(Into::into),
        protocol: row.protocol,
        status: row.attempt_status,
        started_ms: None,
        duration_ms: 0,
        rule: row.rule,
        why: "",
        error: None,
        facts: AttemptFacts {
            model_sent: row.sent.clone(),
            tier_sent: row.tier_sent.clone(),
            tier_reported: row.tier_reported.clone(),
            ..AttemptFacts::default()
        },
        timing: Default::default(),
        final_output: None,
        usage,
        usage_state: UsageState::Complete,
        compacted: None,
        context: row.context,
        req_headers: HeaderList::new(),
        res_headers: HeaderList::new(),
        stream_headers: HeaderList::new(),
        header_trace: None,
        losses: Vec::new(),
    });
    parsed
}
