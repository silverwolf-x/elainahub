//! 逐次尝试比对发出的和上游报告的模型、强度、档位。只提示，不影响选路。
//!
//! 写请求时当场比一次。之后每分钟按 `attempt` 表的行号补漏，停用期间和出错时漏掉的请求这样补上；
//! 判定规则变了就加 [`VERSION`]，旧事实会重新算一遍。两条路走同一个 [`Check::judge`]。
mod names;
mod same;

use std::collections::HashMap;
use std::mem::{replace, take};
use std::sync::{Mutex, PoisonError};

use elaina_plugin::{
    Host, Live, Out, Plugin, RecordView, Str, TaskView, TryView, Value, class, hook, operation, plugin, task,
};
use serde_json::{Value as Json, json};

use names::Aliases;
use same::same_model;

const VERSION: u32 = 2;
/// 补算时一次看多少行事实。
const PAGE: i64 = 5000;
/// 记住多少个会话最近用的模型，两代各一半。
const SESSIONS: usize = 1024;

const MODEL: u8 = 1;
const FALLBACK: u8 = 2;
const EFFORT: u8 = 4;
const TIER: u8 = 8;

/// 一次成功的尝试里要比对的东西，来自刚解析好的记录，或 `attempt` 表的一行。
struct Fact<'a> {
    time_ms: i64,
    request: i64,
    seq: i64,
    channel: i64,
    account: i64,
    model: &'a str,
    /// 响应头、正文首个、正文末个。
    reported: [Option<&'a str>; 3],
    effort: [Option<&'a str>; 2],
    tier: [Option<&'a str>; 2],
    fallback: Option<&'a str>,
}

impl<'a> Fact<'a> {
    /// 只有成功的推理请求才比。计数和模型列表本来就不带模型报告。
    fn of(view: &RecordView<'a>, t: &TryView<'a>) -> Option<Fact<'a>> {
        let generates = matches!(view.request.operation, operation::GENERATE | operation::COMPACT);
        if !generates || t.rule != 0 || !(200..300).contains(&t.status) {
            return None;
        }
        let text = |s: Str<'a>| s.text();
        Some(Fact {
            time_ms: (view.request.id >> 10).cast_signed(),
            request: view.request.id.cast_signed(),
            seq: t.seq.into(),
            channel: t.channel.into(),
            account: t.account.into(),
            model: text(t.model_sent).unwrap_or_default(),
            reported: [t.model_head, t.model_first, t.model_last].map(text),
            effort: [t.effort_sent, t.effort_reported].map(text),
            tier: [t.tier_sent, t.tier_reported].map(text),
            fallback: text(t.fallback),
        })
    }

    /// 列的次序见 [`REPLAY`]。
    fn row(row: &'a [Value<'a>]) -> Option<Fact<'a>> {
        let [time_ms, request, seq, channel, account, model, texts @ ..] = row else { return None };
        let [head, first, last, effort, effort_back, tier, tier_back, fallback] = texts else { return None };
        Some(Fact {
            time_ms: time_ms.int()?,
            request: request.int()?,
            seq: seq.int()?,
            channel: channel.int()?,
            account: account.int()?,
            model: model.text().unwrap_or_default(),
            reported: [head.text(), first.text(), last.text()],
            effort: [effort.text(), effort_back.text()],
            tier: [tier.text(), tier_back.text()],
            fallback: fallback.text(),
        })
    }
}

const REPLAY: &str = "SELECT r.id >> 10, f.request_id, f.seq, f.channel_id, f.account_id, f.model_sent, f.model_hdr,
  f.model_first, f.model_last, f.effort_sent, f.effort_reported, f.tier_sent, f.tier_reported, f.fallback
FROM attempt f JOIN request r ON r.id = f.request_id
WHERE f.rowid > ?1 AND f.rowid <= ?2 AND f.rule = 0 AND f.status BETWEEN 200 AND 299 AND r.operation IN (0, 2)
  AND NOT EXISTS (SELECT 1 FROM ft_model_check c WHERE c.time_ms = r.id >> 10 AND c.request_id = f.request_id
    AND c.seq = f.seq AND c.version = ?3)";

type Rank = fn(&str) -> Option<usize>;

/// 认识的强度从低到高。不认识的词不比。
fn effort_rank(name: &str) -> Option<usize> {
    let all = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
    all.iter().position(|known| known.eq_ignore_ascii_case(name))
}

/// `auto` 和不认识的词没有高低，不比。
fn tier_rank(name: &str) -> Option<usize> {
    let all: [&[&str]; 4] =
        [&["flex"], &["default", "standard", "standard_only"], &["priority", "fast"], &["ultrafast"]];
    all.iter().position(|same| same.iter().any(|known| known.eq_ignore_ascii_case(name)))
}

/// 请求写明了、上游也报了，而且报的更低。
fn lowered([sent, back]: [Option<&str>; 2], rank: Rank) -> Option<(&str, &str)> {
    let (sent, back) = (sent?, back?);
    (rank(back)? < rank(sent)?).then_some((sent, back))
}

/// 会话一直在用的模型，和刚出现、还没有连着用两次的模型。
#[derive(Default)]
struct Used {
    steady: String,
    fresh: String,
}

/// 满一代就丢掉更早的一代，查和写都是 O(1)。
#[derive(Default)]
struct Sessions {
    young: HashMap<u64, Used>,
    old: HashMap<u64, Used>,
}

impl Sessions {
    /// 旧的和新的都连着用过两次才算换，返回原来的。标题这类一次性的小请求排在开头或混在中间都不算。
    fn changed(&mut self, session: u64, model: &str) -> Option<String> {
        let mut used = self.young.remove(&session).or_else(|| self.old.remove(&session)).unwrap_or_default();
        let mut before = None;
        if used.steady == model {
            used.fresh.clear();
        } else if used.fresh == model {
            before = Some(replace(&mut used.steady, take(&mut used.fresh)));
        } else {
            model.clone_into(&mut used.fresh);
        }
        if self.young.len() >= SESSIONS / 2 {
            self.old = take(&mut self.young);
        }
        self.young.insert(session, used);
        before.filter(|b| !b.is_empty())
    }
}

struct Check {
    host: Host,
    aliases: Live<Aliases>,
    sessions: Mutex<Sessions>,
}

fn settings(text: &str) -> Result<Aliases, String> {
    let all: Json = serde_json::from_str(text).map_err(|e| elaina_plugin::said!("settings_bad", detail = e.to_string()).to_string())?;
    Aliases::parse(&all["aliases"])
}

impl Check {
    /// 时间 O(名字总长)。写一行结果，有问题再写结论。
    fn judge(&self, fact: &Fact<'_>, out: &Out) {
        let aliases = self.aliases.get();
        let mut flags = 0;
        let finding = |verdict: Json, key: &str| {
            let mut all = json!({
                "detector": "model-check", "version": VERSION, "created_ms": fact.time_ms,
                "channel_id": fact.channel, "account_id": fact.account, "model": fact.model,
                "sample": [fact.request, fact.seq], "dedup_key": format!("{}:{}:{key}", fact.request, fact.seq),
            });
            if let (Some(all), Json::Object(verdict)) = (all.as_object_mut(), verdict) {
                all.extend(verdict);
            }
            out.finding(&all.to_string());
        };
        // 太长时主程序会截断它，那就读不成 JSON，原文照样写进结论。
        let raw = fact.fallback.unwrap_or("[]");
        let fallbacks: Vec<Json> =
            serde_json::from_str(raw).unwrap_or_else(|_| vec![json!({"from": fact.model, "to": raw})]);
        for (at, one) in fallbacks.iter().enumerate() {
            flags |= FALLBACK;
            let name = |key: &str| one[key].as_str().unwrap_or_default();
            finding(
                json!({"verdict": "declared_fallback", "from": name("from"), "to": name("to")}),
                &format!("fallback{at}"),
            );
        }
        // 声明过的回退不再当作不一致。
        let explained = |model: &str| {
            let mut names = fallbacks.iter().filter_map(|f| f["to"].as_str());
            names.any(|to| same_model(to, model) || to.starts_with('[') && to.contains(model))
        };
        let mut told: [&str; 3] = [""; 3];
        for (at, field) in ["model_hdr", "model_first", "model_last"].into_iter().enumerate() {
            let Some(model) = fact.reported[at].filter(|m| !told.contains(m)) else { continue };
            if fact.model.is_empty() || aliases.same(fact.model, model) || explained(model) {
                continue;
            }
            told[at] = model;
            flags |= MODEL;
            finding(json!({"verdict": "mismatch", "field": field, "sent": fact.model, "reported": model}), field);
        }
        let ranked: [(u8, &str, _, Rank); 2] =
            [(EFFORT, "effort", fact.effort, effort_rank), (TIER, "tier", fact.tier, tier_rank)];
        for (flag, field, pair, rank) in ranked {
            if let Some((sent, back)) = lowered(pair, rank) {
                flags |= flag;
                finding(json!({"verdict": "mismatch", "field": field, "sent": sent, "reported": back}), field);
            }
        }
        let seen = fact.reported.iter().any(Option::is_some);
        let ids = [fact.time_ms, fact.request, fact.seq, fact.channel, fact.account].map(Value::Int);
        let [time, request, seq, channel, account] = ids;
        out.row(
            "",
            &[time, request, seq, channel, account, fact.model.into(), seen.into(), flags.into(), VERSION.into()],
        );
    }

    /// 同一会话里客户端自己换了模型，单列一条，不算上游的问题。每个会话的每种换法只记一次。
    fn session(&self, view: &RecordView<'_>, last: &TryView<'_>, out: &Out) {
        let (request, session) = (view.request, view.request.session);
        let main = matches!(request.class, class::MAIN | class::UNKNOWN) && request.operation == operation::GENERATE;
        let Some(model) = request.model.text().filter(|m| main && session != 0 && !m.is_empty()) else { return };
        let before = self.sessions.lock().unwrap_or_else(PoisonError::into_inner).changed(session, model);
        if let Some(before) = before.filter(|b| !same_model(b, model)) {
            let finding = json!({
                "detector": "model-check", "version": VERSION, "created_ms": request.id >> 10,
                "channel_id": last.channel, "account_id": last.account, "model": model,
                "verdict": "signal", "kind": "client_model_changed", "detail": format!("{before} → {model}"),
                "sample": [request.id, last.seq], "dedup_key": format!("{session:016x}:{before}>{model}"),
            });
            out.finding(&finding.to_string());
        }
    }

    fn number(&self, sql: &str, args: &[Value<'_>]) -> Result<i64, String> {
        let mut found = 0;
        self.host.select(sql, args, |row| found = row.first().and_then(Value::int).unwrap_or(0))?;
        Ok(found)
    }

    /// 从游标往后补一页。时间 O(页内行数)。
    fn catch_up(&self, out: &Out) -> Result<(), String> {
        let ready = "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN
            ('ft_model_check', 'ft_model_check_cursor')";
        if self.number(ready, &[])? < 2 {
            return Ok(());
        }
        let cursor = "SELECT pos FROM ft_model_check_cursor WHERE version = ?1";
        let saved = self.number(cursor, &[VERSION.into()])?;
        let last = self.number("SELECT max(rowid) FROM attempt", &[])?;
        // 表清空后行号从头再来，游标也回到头。重看过的行主键和去重键相同，不会多出来。
        let from = if last < saved { 0 } else { saved };
        let to = last.min(from + PAGE);
        if to == saved {
            return Ok(());
        }
        let mut bad = 0;
        self.host.select(REPLAY, &[from.into(), to.into(), VERSION.into()], |row| match Fact::row(row) {
            Some(fact) => self.judge(&fact, out),
            None => bad += 1,
        })?;
        if bad > 0 {
            // 坏行重读还是坏的，报一次就跳过，不能让补判停住。
            self.host.note(1, &elaina_plugin::said!("rows_skipped", from = from, to = to, bad = bad).to_string());
        }
        out.row("cursor", &[VERSION.into(), to.into()]);
        Ok(())
    }
}

impl Plugin for Check {
    const HOOKS: u32 = hook::RECORD | hook::TASK;
    type Convert = ();

    fn create(host: Host, text: &str) -> Result<Self, String> {
        Ok(Check { host, aliases: Live::new(settings(text)?), sessions: Mutex::default() })
    }

    fn configure(&self, text: &str) -> Result<(), String> {
        self.aliases.set(settings(text)?);
        Ok(())
    }

    /// 时间 O(尝试数 × 名字长度)。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        let tries = view.tries.items();
        tries.iter().filter_map(|t| Fact::of(view, t)).for_each(|fact| self.judge(&fact, out));
        if let Some(last) = tries.last() {
            self.session(view, last, out);
        }
        Ok(())
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        if view.kind == task::TICK { self.catch_up(out) } else { Ok(()) }
    }
}

plugin!(Check);
