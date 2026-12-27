//! 和自己的过去比。被动漂移只是清单里的一条视图。这里管主动的锚点：
//! 用户点「记基线」或「复查」，向一个账号发 40 道现场出的题，比较正确率。
//!
//! 开始和结束各写一行，中间的进度只在内存里：两个回信可能同时到，后写的会盖掉先写的。
mod quiz;
mod wire;

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use elaina_plugin::{Host, Live, Out, Plugin, TaskView, Value, hook, plugin, protocol, task};
use serde_json::{Value as Json, json};

use quiz::{COUNT, Quiz, VERSION, paper};

/// 同时在途的请求数。
const PARALLEL: usize = 2;
/// 失败超过这么多题，整次作废。
const MAX_FAILED: usize = 4;
/// 主程序每小时替一个插件至多代发这么多。不够一整次就不开始，免得花了钱又作废。
const PER_HOUR: i64 = 200;
const HOUR_MS: i64 = 3_600_000;
const WEEK_MS: i64 = 7 * 86_400_000;
/// 这么久没有新的回音就不等了。主程序的代发至多等 2 分钟，再加上排队。
const GIVE_UP_MS: i64 = 600_000;

const USUAL: &str = "SELECT a.model_sent, r.protocol FROM attempt a JOIN request r ON r.id = a.request_id
WHERE a.request_id >= ?1 AND a.account_id = ?2 AND a.status BETWEEN 200 AND 299 AND r.operation = 0
  AND r.plugin IS NULL
GROUP BY a.model_sent, r.protocol ORDER BY count(*) DESC, a.model_sent LIMIT 1";

const BASELINE: &str = "SELECT model, protocol, version, right_n, answered, time_ms FROM ft_anchor
WHERE account_id = ?1 AND kind = 'pin' AND state = 'done' AND ?2 IN ('', model) ORDER BY time_ms DESC LIMIT 1";

/// 只有上游明确给了恢复时间的冷却才存盘，猜测的看不到。
const COOLING: &str = "SELECT max(until_ms) FROM health_state WHERE until_ms > ?1 AND (
  scope = 'account' AND json_extract(key, '$[0]') = ?2 AND json_extract(key, '$[3]') IN ('', ?4)
  OR scope = 'address' AND json_extract(key, '$[0]') = ?3 AND json_extract(key, '$[2]') IN ('', ?4))";

/// 最近一小时发了多少，没跑完的按整次算。
const SPENT: &str =
    "SELECT ifnull(sum(CASE WHEN state IN ('running', 'interrupted') THEN ?2 ELSE sent END), 0), min(time_ms)
FROM ft_anchor WHERE time_ms > ?1";

const ABANDONED: &str = "SELECT time_ms, channel_id, account_id, model, protocol, kind, version, state, sent, answered,
  right_n, failed, tokens_in, tokens_out, base_right, base_answered, base_ms, gap, error
FROM ft_anchor WHERE state = 'running'";
/// `state` 在上面那条查询里的位置。
const STATE: usize = 7;

struct Settings {
    model: String,
    /// 没写就看账号平时用哪个。
    protocol: Option<u8>,
}

fn number_of(name: &str) -> Option<u8> {
    wire::NAMES.iter().position(|known| *known == name).map(|at| at as u8)
}

impl Settings {
    fn parse(text: &str) -> Result<Settings, String> {
        let all: Json = serde_json::from_str(text).map_err(|e| format!("设置读不懂：{e}"))?;
        let text = |key: &str| all[key].as_str().unwrap_or_default().trim().to_owned();
        Ok(Settings { model: text("model"), protocol: number_of(&text("protocol")) })
    }
}

#[derive(Clone, Copy)]
struct Score {
    right: usize,
    answered: usize,
}

impl Score {
    fn share(self) -> f64 {
        self.right as f64 / self.answered.max(1) as f64
    }
}

#[derive(Clone, Copy)]
struct Baseline {
    score: Score,
    time_ms: i64,
}

/// 最小可检出降幅，1.96·sqrt(2p(1-p)/n)，百分点。
/// p 限制在 0.2 到 0.8：正确率贴近两端时公式给出的数偏小，会说过头。40 题时约 18 到 22。
fn gap(a: Score, b: Score) -> f64 {
    let p = (a.right + b.right) as f64 / (a.answered + b.answered).max(1) as f64;
    let p = p.clamp(0.2, 0.8);
    let each = 1.0 / a.answered.max(1) as f64 + 1.0 / b.answered.max(1) as f64;
    196.0 * (p * (1.0 - p) * each).sqrt()
}

/// 一次记基线或复查。
struct Run {
    /// 开始时间，也是编号和行的主键。
    id: i64,
    /// 开始或最近一次有回音的时间。
    heard_ms: i64,
    pin: bool,
    /// running stopped void done
    state: &'static str,
    channel: u32,
    account: u32,
    model: String,
    protocol: u8,
    capped: bool,
    baseline: Option<Baseline>,
    paper: Vec<Quiz>,
    sent: usize,
    failed: usize,
    score: Score,
    input: u64,
    output: u64,
    error: String,
}

impl Run {
    fn send_next(&mut self, out: &Out) {
        if self.state != "running" || self.sent == self.paper.len() {
            return;
        }
        let (path, body) = wire::request(self.protocol, &self.model, self.capped, &self.paper[self.sent].prompt);
        let request =
            json!({"channel": self.channel, "account": self.account, "model": self.model, "path": path, "body": body});
        out.send(&format!("{}:{}", self.id, self.sent), &request.to_string());
        self.sent += 1;
    }

    fn take(&mut self, at: usize, reply: Result<wire::Reply, String>) {
        match (reply, self.paper.get(at)) {
            (Ok(reply), Some(quiz)) => {
                self.score.answered += 1;
                self.score.right += usize::from(quiz.right(&reply.text));
                self.input += reply.input;
                self.output += reply.output;
            }
            (Ok(_), None) => {}
            (Err(why), _) => {
                self.failed += 1;
                self.error = why;
                if self.failed > MAX_FAILED && self.state == "running" {
                    self.state = "void";
                }
            }
        }
    }

    /// 发出去的都有了回音，而且不会再发。
    fn over(&self) -> bool {
        let waiting = self.sent - self.score.answered - self.failed;
        waiting == 0 && (self.state != "running" || self.sent == self.paper.len())
    }

    fn progress(&self) -> String {
        let Score { right, answered } = self.score;
        format!("已发 {}/{}，有回答 {answered}，答对 {right}，失败 {}", self.sent, self.paper.len(), self.failed)
    }

    fn save(&self, out: &Out) {
        // 开始时写的那一行还没有数。程序中途关掉的话，留下的是空，不是 0。
        let count = |n: u64| Value::from((self.state != "running").then_some(n));
        let base = self.baseline;
        out.row(
            "",
            &[
                self.id.into(),
                self.channel.into(),
                self.account.into(),
                self.model.as_str().into(),
                self.protocol.into(),
                if self.pin { "pin" } else { "check" }.into(),
                VERSION.into(),
                self.state.into(),
                count(self.sent as u64),
                count(self.score.answered as u64),
                count(self.score.right as u64),
                count(self.failed as u64),
                count(self.input),
                count(self.output),
                base.map(|b| b.score.right as u64).into(),
                base.map(|b| b.score.answered as u64).into(),
                base.map(|b| b.time_ms).into(),
                base.filter(|_| self.state == "done").map(|b| gap(b.score, self.score)).into(),
                self.error.as_str().into(),
            ],
        );
    }

    fn finish(mut self, out: &Out) {
        if self.state == "running" {
            self.state = "done";
        }
        self.save(out);
        let Some(base) = self.baseline.filter(|_| self.state == "done") else { return };
        let (before, after) = (base.score.share(), self.score.share());
        if (before - after) * 100.0 >= gap(base.score, self.score) {
            let finding = json!({
                "detector": "ft-anchor", "version": VERSION, "created_ms": self.id,
                "channel_id": self.channel, "account_id": self.account, "model": self.model,
                "verdict": "drift", "metric": "anchor_accuracy", "before": before, "after": after,
                "sample": null, "dedup_key": format!("{}:{}", self.account, self.id),
            });
            out.finding(&finding.to_string());
        }
    }
}

#[derive(Default)]
struct State {
    runs: Vec<Run>,
    /// 本实例开始过的所有编号。不在里面、又写着正在进行的，是上次没有跑完的。
    started: HashSet<i64>,
}

struct Anchor {
    host: Host,
    settings: Live<Settings>,
    state: Mutex<State>,
}

/// 用户能自己解决的原因，和真正的错误分开：前者不算插件出错。
type Asked<T> = Result<Result<T, String>, String>;

impl Anchor {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 放弃一直没有回音的。写库失败时主程序不会发出请求，回音也就不会来。
    fn give_up(state: &mut State, now_ms: i64, out: &Out) {
        for mut run in state.runs.extract_if(.., |run| (now_ms - run.heard_ms).abs() >= GIVE_UP_MS) {
            if run.state == "running" {
                run.state = "void";
                run.error = "10 分钟没有等到回音，不再等了".into();
            }
            // 这一行要是也没写成，下一分钟会当作中断的收拾掉。
            state.started.remove(&run.id);
            run.finish(out);
        }
    }

    /// 第一行。没有行时是空的。
    fn first(&self, sql: &str, args: &[Value<'_>]) -> Result<Vec<Json>, String> {
        let mut found = Vec::new();
        self.host.select(sql, args, |row| {
            if found.is_empty() {
                found = row.iter().map(|v| v.text().map_or_else(|| json!(v.int()), Json::from)).collect();
            }
        })?;
        Ok(found)
    }

    /// 找出要测的账号、模型和接口。不花钱。
    fn plan(&self, pin: bool, now_ms: i64, channel: u32, account: u32) -> Asked<Run> {
        let settings = self.settings.get();
        let all: Json = serde_json::from_str(&self.host.channels()?).map_err(|e| format!("渠道列表读不懂：{e}"))?;
        let with = |list: &Json, id: u32| list.as_array().into_iter().flatten().find(|one| one["id"] == id).cloned();
        let Some((place, owner)) = with(&all, channel).and_then(|c| with(&c["accounts"], account).map(|a| (c, a)))
        else {
            return Ok(Err("在账号页按这个按钮，才知道要测哪个账号".into()));
        };
        let kind = owner["kind"].as_str().unwrap_or_default();
        if kind == "client_login" {
            return Ok(Err("这个账号用客户端自己的登录，不拿它测".into()));
        }
        if kind == "claude" {
            return Ok(Err("Claude 登录只收 Claude Code 自己的请求，网关不伪装客户端，所以测不了".into()));
        }
        let mut baseline = None;
        let (model, usual) = if pin {
            let args = [((now_ms - WEEK_MS) << 10).into(), account.into()];
            let row = self.first(USUAL, &args)?;
            let known = row.first().and_then(Json::as_str).unwrap_or_default();
            let model = if settings.model.is_empty() { known } else { &settings.model };
            if model.is_empty() {
                return Ok(Err("这个账号最近 7 天没有成功的请求，请先在设置里填模型".into()));
            }
            (model.to_owned(), row.get(1).and_then(Json::as_u64))
        } else {
            let row = self.first(BASELINE, &[account.into(), settings.model.as_str().into()])?;
            let number = |at: usize| row.get(at).and_then(Json::as_u64).unwrap_or(0);
            let Some(model) = row.first().and_then(Json::as_str) else {
                return Ok(Err("这个账号和模型还没有基线，先点「记基线」".into()));
            };
            if number(2) != u64::from(VERSION) {
                return Ok(Err("题型换过版本，旧基线作废，请重新点「记基线」".into()));
            }
            let score = Score { right: number(3) as usize, answered: number(4) as usize };
            baseline = Some(Baseline { score, time_ms: number(5).cast_signed() });
            (model.to_owned(), Some(number(1)))
        };
        let offers = |p: &u8| {
            let name = wire::NAMES.get(usize::from(*p));
            place["protocols"].as_array().into_iter().flatten().any(|n| n.as_str() == name.copied())
        };
        let usual = usual.and_then(|p| u8::try_from(p).ok());
        let order = [protocol::RESPONSES, protocol::MESSAGES, protocol::CHAT, protocol::GEMINI];
        // 复查要和基线走同一个接口，否则比的不是一回事。
        let wanted = if pin {
            settings.protocol.or(usual.filter(offers)).or_else(|| order.into_iter().find(offers))
        } else {
            usual
        };
        let Some(protocol) = wanted.filter(offers) else {
            return Ok(Err("这个渠道没有要用的接口。看看设置里选的接口，或重新检测渠道".into()));
        };
        let args = [now_ms.into(), account.into(), channel.into(), model.as_str().into()];
        if let Some(until) = self.first(COOLING, &args)?.first().and_then(Json::as_i64) {
            let minutes = (until - now_ms) / 60_000 + 1;
            return Ok(Err(format!("账号或渠道在冷却，大约 {minutes} 分钟后再试")));
        }
        let row = self.first(SPENT, &[(now_ms - HOUR_MS).into(), (COUNT as u64).into()])?;
        let number = |at: usize| row.get(at).and_then(Json::as_i64).unwrap_or(0);
        let spent = number(0);
        if spent + COUNT as i64 > PER_HOUR {
            let minutes = (number(1) + HOUR_MS - now_ms) / 60_000 + 1;
            return Ok(Err(format!(
                "插件一小时至多代发 {PER_HOUR} 个请求，已用 {spent} 个，不够再测一次。大约 {minutes} 分钟后再试"
            )));
        }
        Ok(Ok(Run {
            id: now_ms,
            heard_ms: now_ms,
            pin,
            state: "running",
            channel,
            account,
            model,
            protocol,
            capped: kind != "codex",
            baseline,
            paper: paper(now_ms.cast_unsigned() ^ (u64::from(account) << 48)),
            sent: 0,
            failed: 0,
            score: Score { right: 0, answered: 0 },
            input: 0,
            output: 0,
            error: String::new(),
        }))
    }

    fn act(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        let args: Json =
            serde_json::from_str(view.data.text().unwrap_or("{}")).map_err(|e| format!("参数读不懂：{e}"))?;
        let number = |key: &str| args[key].as_u64().and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
        let (channel, account) = (number("channel"), number("account"));
        let say = |key: &str, text: &str| out.result(&json!({ key: text }).to_string());
        let mut state = self.state();
        Anchor::give_up(&mut state, view.now_ms, out);
        let current = state.runs.iter_mut().find(|run| run.account == account);
        if view.name.text() == Some("stop") {
            match current {
                Some(run) => {
                    run.state = "stopped";
                    say("已中止", &format!("不再发新的。{}。已经发出的照常计费", run.progress()));
                }
                None => say("没有中止", "这个账号没有正在进行的测试"),
            }
            return Ok(());
        }
        if let Some(run) = current {
            say("正在进行", &run.progress());
            return Ok(());
        }
        // 编号不能重复，它是行的主键。
        let id = state.started.iter().map(|id| id + 1).fold(view.now_ms, i64::max);
        let mut run = match self.plan(view.name.text() == Some("pin"), id, channel, account)? {
            Ok(run) => run,
            Err(why) => {
                say("没有发出请求", &why);
                return Ok(());
            }
        };
        run.save(out);
        for _ in 0..PARALLEL {
            run.send_next(out);
        }
        let name = wire::NAMES[usize::from(run.protocol)];
        say("已开始", &format!("用 {} 发 {COUNT} 道题，走 {name} 接口。做完写进“锚点”表，再点一次可看进度", run.model));
        state.started.insert(id);
        state.runs.push(run);
        Ok(())
    }

    fn reply(&self, view: &TaskView<'_>, out: &Out) {
        let tag = view.name.text().and_then(|tag| tag.split_once(':'));
        let tag = tag.and_then(|(id, at)| Some((id.parse::<i64>().ok()?, at.parse::<usize>().ok()?)));
        let mut state = self.state();
        let found = tag.and_then(|(id, at)| state.runs.iter().position(|run| run.id == id).map(|run| (run, at)));
        let Some((place, at)) = found else {
            return self.host.note(1, "收到一个对不上号的回信，没有用");
        };
        let run = &mut state.runs[place];
        run.heard_ms = view.now_ms;
        let data = String::from_utf8_lossy(view.data.bytes().unwrap_or_default());
        run.take(at, wire::read(run.protocol, view.status, &data));
        run.send_next(out);
        if run.over() {
            state.runs.swap_remove(place).finish(out);
        }
    }

    /// 程序关掉时没跑完的，改成中断。每分钟一次，平时没有这样的行。
    fn sweep(&self, out: &Out) -> Result<(), String> {
        let table = "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'ft_anchor'";
        if self.first(table, &[])?.first().and_then(Json::as_i64) == Some(0) {
            return Ok(());
        }
        // 先锁再查：开始和结束都要这把锁，不会查到写了一半的状态。
        let state = self.state();
        self.host.select(ABANDONED, &[], |row| {
            if row.first().and_then(Value::int).is_some_and(|id| !state.started.contains(&id)) {
                let mut row = row.to_vec();
                row[STATE] = "interrupted".into();
                out.row("", &row);
            }
        })
    }
}

impl Plugin for Anchor {
    const HOOKS: u32 = hook::TASK;
    type Convert = ();

    fn create(host: Host, settings: &str) -> Result<Self, String> {
        Ok(Anchor { host, settings: Live::new(Settings::parse(settings)?), state: Mutex::default() })
    }

    fn configure(&self, settings: &str) -> Result<(), String> {
        self.settings.set(Settings::parse(settings)?);
        Ok(())
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        match view.kind {
            task::ACTION => self.act(view, out),
            task::REPLY => {
                self.reply(view, out);
                Ok(())
            }
            task::TICK => {
                // 先收拾上次留下的，才不会把这次放弃的也当成中断。
                self.sweep(out)?;
                Anchor::give_up(&mut self.state(), view.now_ms, out);
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

plugin!(Anchor);
