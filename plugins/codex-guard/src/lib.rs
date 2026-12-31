//! Codex 防降智：被动信号 → 主动复测 → 确认后选路避开 → 定时再测 → 正常了自动放回。
//! 避开不等于停用：没有别的账号可用时，主程序照样用它。检测方法移植自 cpr-jzjc（MIT）。
//! 选路时只查一份避开名单，O(候选数 × 名单长度)；其余都在写日志的线程和后台。
mod answer;
mod rules;
// 和 model-check 用同一个判断，两边的结论才一致。
#[path = "../../model-check/src/same.rs"]
mod same;
mod state;

use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use elaina_plugin::{
    Host, Live, Out, PickView, Plugin, RecordView, TaskView, TryView, hook, operation, plugin, protocol, task,
};
use serde_json::{Value as Json, json};

use rules::{Found, MODEL};
use same::same_model;
use state::{Account, Event, Pace, State, hours};

const VERSION: u32 = 1;
/// 过了这么久还没有结果，就当作丢了。主程序的代发至多等 120 秒。
const GIVE_UP_MS: i64 = 600_000;

struct Settings {
    auto: bool,
    first: Vec<&'static str>,
    confirm: Vec<&'static str>,
    pace: Pace,
    daily: u32,
}

fn methods(name: &str) -> Option<Vec<&'static str>> {
    match name {
        "audio" => Some(vec!["audio"]),
        "top_p" => Some(vec!["top_p"]),
        "both" => Some(vec!["audio", "top_p"]),
        _ => None,
    }
}

impl Settings {
    fn parse(text: &str) -> Result<Settings, String> {
        let all: Json = serde_json::from_str(text).map_err(|e| elaina_plugin::said!("settings_bad", detail = e.to_string()).to_string())?;
        let number = |key: &str| all[key].as_i64().ok_or_else(|| elaina_plugin::said!("setting_int", key = key).to_string());
        let list =
            |key: &str| all[key].as_str().and_then(methods).ok_or_else(|| elaina_plugin::said!("setting_method", key = key).to_string());
        Ok(Settings {
            auto: all["auto"].as_bool().unwrap_or(false),
            first: list("first")?,
            confirm: list("confirm")?,
            pace: Pace { cooldown: hours(number("cooldown_hours")?), recheck: hours(number("recheck_hours")?) },
            daily: u32::try_from(number("daily")?).map_err(|e| elaina_plugin::said!("daily_bad", detail = e.to_string()).to_string())?,
        })
    }
}

/// 正在跑的一轮。
struct Run {
    id: i64,
    todo: Vec<&'static str>,
    done: Vec<(&'static str, Found)>,
}

#[derive(Default)]
struct Book {
    loaded: bool,
    accounts: BTreeMap<u32, Account>,
    runs: BTreeMap<u32, Run>,
}

struct Guard {
    host: Host,
    settings: Live<Settings>,
    book: Mutex<Book>,
    /// 选路要看的名单，和 `book` 分开，免得请求等锁。
    avoided: Live<HashSet<u32>>,
}

const LOAD: &str = "SELECT account, channel, state, streak, unsure, checked_ms, next_ms, quiet_ms, day, sent,
  signals, last FROM ft_codex_guard";

fn save(id: u32, a: &Account, now: i64, out: &Out) {
    let (signals, last) = (a.signals.to_string(), a.last.to_string());
    out.row(
        "",
        &[
            id.into(),
            a.channel.into(),
            a.state.name().into(),
            a.streak.into(),
            a.unsure.into(),
            a.checked_ms.into(),
            a.next_ms.into(),
            a.quiet_ms.into(),
            a.day.into(),
            a.sent.into(),
            signals.as_str().into(),
            last.as_str().into(),
            now.into(),
        ],
    );
}

/// 这次尝试里的被动信号：种类和说明。
fn signals(t: &TryView<'_>) -> Vec<(&'static str, String)> {
    let mut all = Vec::new();
    let sent = t.model_sent.text().unwrap_or_default();
    let mut told = [t.model_head, t.model_first, t.model_last].into_iter().filter_map(|m| m.text());
    if let Some(other) = told.find(|m| !m.is_empty() && !sent.is_empty() && !same_model(sent, m)) {
        all.push(("model", elaina_plugin::said!("signal_model", sent = sent, other = other).to_string()));
    }
    // 下面两条的期望值只对这一个模型有依据。
    if same_model(sent, MODEL) {
        if t.top_p_sent.is_nan() && rules::is_low(t.top_p_reported) {
            all.push(("top_p", elaina_plugin::said!("signal_top_p", value = t.top_p_reported).to_string()));
        }
        let buffer = t.response_headers.find("x-codex-safety-buffering-enabled").map(str::trim);
        if buffer.is_some_and(|v| v.eq_ignore_ascii_case("false") || v == "0") {
            all.push(("safety", elaina_plugin::said!("signal_safety").to_string()));
        }
    }
    all
}

fn list(value: &Json) -> &[Json] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// 渠道列表里的一个账号，连同它的渠道。
fn locate(all: &Json, account: u32) -> Option<(&Json, &Json)> {
    list(all).iter().find_map(|c| Some((c, list(&c["accounts"]).iter().find(|a| a["id"] == account)?)))
}

fn takes_responses(channel: &Json) -> bool {
    list(&channel["protocols"]).iter().any(|p| p == "responses")
}

/// 不能检测的原因。不花钱。
fn refuse(found: Option<(&Json, &Json)>) -> Option<String> {
    let Some((channel, account)) = found else { return Some(elaina_plugin::said!("no_account").to_string()) };
    if account["kind"] == "client_login" {
        return Some(elaina_plugin::said!("client_login").to_string());
    }
    if !takes_responses(channel) {
        return Some(elaina_plugin::said!("no_responses").to_string());
    }
    let models = list(&channel["models"]);
    let mut names = models.iter().chain(channel["aliases"].as_object().into_iter().flat_map(|a| a.values()));
    if !models.is_empty() && !names.any(|m| m.as_str().is_some_and(|m| same_model(m, MODEL))) {
        return Some(elaina_plugin::said!("model_needed", model = MODEL).to_string());
    }
    None
}

impl Guard {
    /// 第一次用时从表里读回来，重启后接着避开。
    fn book(&self) -> Result<MutexGuard<'_, Book>, String> {
        let mut book = self.book.lock().unwrap_or_else(PoisonError::into_inner);
        if !book.loaded {
            let mut accounts = BTreeMap::new();
            let mut bad = 0;
            self.host.select(LOAD, &[], |row| {
                let int = |at: usize| row.get(at).and_then(|v| v.int()).unwrap_or(0);
                let small = |at: usize| u32::try_from(int(at)).unwrap_or(0);
                let text = |at: usize| row.get(at).and_then(|v| v.text()).unwrap_or_default();
                let json = |at: usize| serde_json::from_str::<Json>(text(at));
                let (Some(state), Ok(signals), Ok(last)) = (State::parse(text(2)), json(10), json(11)) else {
                    bad += 1;
                    return;
                };
                let account = Account {
                    channel: small(1),
                    state,
                    streak: small(3),
                    unsure: small(4),
                    checked_ms: int(5),
                    next_ms: int(6),
                    quiet_ms: int(7),
                    day: int(8),
                    sent: small(9),
                    signals,
                    last,
                };
                accounts.insert(small(0), account);
            })?;
            if bad > 0 {
                self.host.note(2, &elaina_plugin::said!("states_bad", bad = bad).to_string());
            }
            (book.accounts, book.loaded) = (accounts, true);
            self.publish(&book);
        }
        Ok(book)
    }

    fn publish(&self, book: &Book) {
        let bad = book.accounts.iter().filter(|(_, a)| a.avoided());
        self.avoided.set(bad.map(|(id, _)| *id).collect());
    }

    /// 开始一轮。返回没有开始的原因。
    fn start(&self, book: &mut Book, id: u32, methods: &[&'static str], now: i64, out: &Out) -> Option<String> {
        if book.runs.contains_key(&id) {
            return Some(elaina_plugin::said!("still_running").to_string());
        }
        let daily = self.settings.get().daily;
        let account = book.accounts.entry(id).or_default();
        let left = account.left(now, daily) as usize;
        if left < methods.len() {
            if account.next_ms != 0 {
                account.next_ms = account.tomorrow();
            }
            save(id, account, now, out);
            let (sent, need) = (account.sent, methods.len());
            return Some(elaina_plugin::said!("daily_used", sent = sent, daily = daily, need = need).to_string());
        }
        if account.next_ms != 0 {
            // 程序中途退出时，过一会儿重来。
            account.next_ms = now + GIVE_UP_MS;
        }
        let run = Run { id: now, todo: methods.to_vec(), done: Vec::new() };
        self.send(account, id, &run, now, out);
        book.runs.insert(id, run);
        None
    }

    /// 发这一轮的下一个请求。次数先记账再发。
    fn send(&self, account: &mut Account, id: u32, run: &Run, now: i64, out: &Out) {
        let Some(method) = run.todo.first() else { return };
        account.sent += 1;
        save(id, account, now, out);
        let body = if *method == "audio" { rules::audio_body() } else { rules::top_p_body() };
        let request =
            json!({"channel": account.channel, "account": id, "model": MODEL, "path": "/responses", "body": body});
        out.send(&format!("{}:{method}", run.id), &request.to_string());
    }

    /// 一轮结束：几种方法都说得准而且一致，才算命中或正常。
    fn finish(&self, book: &mut Book, id: u32, now: i64, out: &Out) {
        let Some(run) = book.runs.remove(&id) else { return };
        let account = book.accounts.entry(id).or_default();
        let failed = run.done.iter().find(|(_, f)| f.state == "failed").map(|(_, f)| f.detail.as_str());
        let no_result = elaina_plugin::said!("no_result").to_string();
        let error = failed.or((!run.todo.is_empty()).then_some(no_result.as_str()));
        let sure: Vec<bool> = run.done.iter().filter_map(|(_, found)| found.hit()).collect();
        let hits = sure.iter().filter(|hit| **hit).count();
        let event = match (hits, sure.len()) {
            _ if error.is_some() => Event::Failed,
            (_, count) if count == 0 || count != run.done.len() => Event::Unsure,
            (0, _) => Event::Pass,
            (hits, all) if hits == all => Event::Hit,
            _ => Event::Unsure,
        };
        let names: Vec<&str> = run.done.iter().map(|(name, _)| *name).collect();
        let seen = run.done.iter().map(|(_, found)| found.model.as_str()).find(|m| !m.is_empty());
        let score = (error.is_none() && !sure.is_empty()).then(|| hits as f64 / sure.len() as f64);
        account.checked_ms = now;
        // 没测成的原因跟着这次结果走：状态不变时页面靠它说明。
        account.last = json!({"method": names.join("+"), "model_seen": seen, "score": score,
            "requests": run.done.len(), "error": error});
        let before = account.state;
        account.step(&event, now, &self.settings.get().pace);
        save(id, account, now, out);
        if account.state != before {
            self.host.note(0, &elaina_plugin::said!("state_changed", id = id, before = before.name(), after = account.state.name()).to_string());
        }
        if matches!(event, Event::Hit) {
            let detail: Vec<String> = run.done.iter().map(|(name, f)| format!("{name}={}", f.state)).collect();
            let finding = json!({
                "detector": "codex-guard", "version": VERSION, "created_ms": now, "channel_id": account.channel,
                "account_id": id, "model": MODEL, "sample": null, "dedup_key": format!("{id}:{}", run.id),
                "verdict": "signal", "kind": "codex-guard", "detail": detail.join(", "),
            });
            out.finding(&finding.to_string());
        }
        self.publish(book);
    }

    fn reply(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        let (run_id, method) = view.name.text().and_then(|tag| tag.split_once(':')).unwrap_or_default();
        let data = String::from_utf8_lossy(view.data.bytes().unwrap_or_default());
        let (id, now) = (view.account, view.now_ms);
        let mut book = self.book()?;
        let Book { accounts, runs, .. } = &mut *book;
        let run = runs.get_mut(&id).filter(|r| r.id.to_string() == run_id && r.todo.first() == Some(&method));
        let Some(run) = run else {
            self.host.note(1, &elaina_plugin::said!("late_reply").to_string());
            return Ok(());
        };
        let found = if method == "audio" { rules::audio(view.status, &data) } else { rules::top_p(view.status, &data) };
        let row = [
            now.into(),
            view.channel.into(),
            id.into(),
            method.into(),
            found.state.into(),
            found.detail.as_str().into(),
            found.top_p.into(),
            found.model.as_str().into(),
        ];
        out.row("check", &row);
        run.done.push((run.todo.remove(0), found));
        // 密钥、额度或网络的问题，下一个也不会成功，不再花钱。
        if !matches!(view.status, 200 | 400 | 422) {
            run.todo.clear();
        }
        if run.todo.is_empty() {
            self.finish(&mut book, id, now, out);
        } else {
            self.send(accounts.entry(id).or_default(), id, run, now, out);
        }
        Ok(())
    }

    fn channels(&self) -> Result<Json, String> {
        serde_json::from_str(&self.host.channels()?).map_err(|e| elaina_plugin::said!("channels_bad", detail = e.to_string()).to_string())
    }

    fn tick(&self, now: i64, out: &Out) -> Result<(), String> {
        let settings = self.settings.get();
        let mut book = self.book()?;
        let lost: Vec<u32> = book.runs.iter().filter(|(_, r)| now - r.id > GIVE_UP_MS).map(|(id, _)| *id).collect();
        for id in lost {
            self.host.note(1, &elaina_plugin::said!("check_timeout", id = id).to_string());
            self.finish(&mut book, id, now, out);
        }
        let due = |(id, a): (&u32, &Account)| {
            ((a.next_ms != 0 && a.next_ms <= now) || (a.next_ms == 0 && a.state == State::Suspect)).then_some(*id)
        };
        let due: Vec<u32> = book.accounts.iter().filter_map(due).filter(|id| !book.runs.contains_key(id)).collect();
        if due.is_empty() || !settings.auto {
            return Ok(());
        }
        let all = self.channels()?;
        let current: BTreeMap<_, _> = list(&all)
            .iter()
            .flat_map(|channel| list(&channel["accounts"]).iter().filter_map(move |account| {
                let id = u32::try_from(account["id"].as_u64()?).ok()?;
                Some((id, (channel, account)))
            }))
            .collect();
        let mut avoided_changed = false;
        for id in due {
            let found = current.get(&id).copied();
            let account = book.accounts.entry(id).or_default();
            if account.next_ms == 0 && found.is_some() {
                continue;
            }
            // 非 Codex 登录账号从手动检测开始，暂停后继续自动复检。
            let other = !account.avoided() && found.is_some_and(|(_, a)| a["kind"] != "codex");
            if let Some(why) = refuse(found).or_else(|| other.then(|| elaina_plugin::said!("not_codex").to_string())) {
                self.host.note(0, &elaina_plugin::said!("account_why", id = id, why = serde_json::from_str::<Json>(&why).unwrap_or_else(|_| why.clone().into())).to_string());
                if found.is_some() {
                    // 账号还在，只取消本次自动检测安排。
                    account.next_ms = 0;
                } else {
                    let before = account.state;
                    avoided_changed |= account.avoided();
                    account.step(&Event::Release, now, &settings.pace);
                    if account.state != before {
                        let text = elaina_plugin::said!("state_changed", id = id, before = before.name(), after = account.state.name()).to_string();
                        self.host.note(0, &text);
                    }
                }
                save(id, account, now, out);
                continue;
            }
            let again = account.avoided();
            let methods = if again { &settings.confirm } else { &settings.first };
            if let Some(why) = self.start(&mut book, id, methods, now, out) {
                self.host.note(0, &elaina_plugin::said!("account_why", id = id, why = serde_json::from_str::<Json>(&why).unwrap_or_else(|_| why.clone().into())).to_string());
            }
        }
        if avoided_changed {
            self.publish(&book);
        }
        Ok(())
    }

    fn action(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        let args: Json =
            serde_json::from_str(view.data.text().unwrap_or("{}")).map_err(|e| elaina_plugin::said!("args_bad", detail = e.to_string()).to_string())?;
        let now = view.now_ms;
        let all = self.channels()?;
        let mut book = self.book()?;
        if view.name.text() == Some("list") {
            out.result(&self.list(&all, &book, now).to_string());
            return Ok(());
        }
        let id = args["account"].as_u64().and_then(|v| u32::try_from(v).ok()).ok_or(elaina_plugin::said!("account_unnamed").to_string())?;
        let settings = self.settings.get();
        if view.name.text() == Some("release") {
            if let Some(account) = book.accounts.get_mut(&id) {
                let before = account.state;
                account.step(&Event::Release, now, &settings.pace);
                save(id, account, now, out);
                if account.state != before {
                    let text = elaina_plugin::said!("released", id = id, before = before.name(), after = account.state.name()).to_string();
                    self.host.note(0, &text);
                }
            }
            book.runs.remove(&id);
            self.publish(&book);
            out.result(&json!({"note": elaina_plugin::said!("released_now", id = id)}).to_string());
            return Ok(());
        }
        let methods = match args["methods"].as_array() {
            None => settings.confirm.clone(),
            Some(names) => {
                let mut all = Vec::new();
                for name in names {
                    let known = name.as_str().filter(|n| *n != "both").and_then(methods);
                    all.extend(known.ok_or_else(|| elaina_plugin::said!("unknown_method", method = name).to_string())?);
                }
                let mut seen = std::collections::BTreeSet::new();
                all.retain(|method| seen.insert(*method));
                all
            }
        };
        if methods.is_empty() {
            return Err(elaina_plugin::said!("pick_method").to_string());
        }
        let found = locate(&all, id);
        let mut why = refuse(found);
        if let (None, Some((channel, _))) = (&why, found) {
            let channel = channel["id"].as_u64().and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
            book.accounts.entry(id).or_default().channel = channel;
            why = self.start(&mut book, id, &methods, now, out);
        }
        out.result(&match why {
            Some(why) => json!({"note": serde_json::from_str::<Json>(&why).unwrap_or_else(|_| why.clone().into())}).to_string(),
            None => json!({"note": elaina_plugin::said!("started", count = methods.len())}).to_string(),
        });
        Ok(())
    }

    /// `GET /api/guard` 的内容。没检测过的账号也列出来。
    fn list(&self, all: &Json, book: &Book, now: i64) -> Json {
        let settings = self.settings.get();
        let today = now / state::DAY;
        let empty = Account::default();
        let mut items = Vec::new();
        for channel in list(all) {
            let responses = takes_responses(channel);
            for account in list(&channel["accounts"]) {
                let id = account["id"].as_u64().and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
                let a = book.accounts.get(&id).unwrap_or(&empty);
                if !responses && !matches!(a.state, State::Suspect | State::Degraded) {
                    continue;
                }
                items.push(json!({
                    "account_id": id, "state": a.state.name(), "avoided": a.avoided(),
                    "signals": a.signals, "checked_ms": a.checked_ms, "next_ms": a.next_ms, "last": a.last,
                    "checking": book.runs.contains_key(&id),
                    "blocked": refuse(Some((channel, account))),
                    // 今天的次数按 UTC 的天算，页面据此在按之前就说清楚。
                    "sent_today": if a.day == today { a.sent } else { 0 }, "daily": settings.daily,
                    "need": settings.confirm.len(), "reset_ms": (today + 1) * state::DAY,
                }));
            }
        }
        json!({"items": items})
    }
}

impl Plugin for Guard {
    const HOOKS: u32 = hook::PICK | hook::RECORD | hook::TASK;
    type Convert = ();

    fn create(host: Host, settings: &str) -> Result<Self, String> {
        let settings = Live::new(Settings::parse(settings)?);
        Ok(Guard { host, settings, book: Mutex::default(), avoided: Live::new(HashSet::new()) })
    }

    fn configure(&self, settings: &str) -> Result<(), String> {
        self.settings.set(Settings::parse(settings)?);
        Ok(())
    }

    fn pick(&self, view: &PickView<'_>, out: &Out) -> Result<(), String> {
        let avoided = self.avoided.get();
        if !avoided.is_empty() {
            for one in view.candidates.items().iter().filter(|c| avoided.contains(&c.account)) {
                out.avoid(one.account, &elaina_plugin::said!("avoid_degraded").to_string());
            }
        }
        Ok(())
    }

    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        if view.request.operation != operation::GENERATE {
            return Ok(());
        }
        for (at, t) in view.tries.items().iter().enumerate() {
            if !(200..300).contains(&t.status) || view.try_protocol(at) != Some(protocol::RESPONSES) {
                continue;
            }
            let found = signals(t);
            if found.is_empty() {
                continue;
            }
            let now = view.time_ms;
            let mut book = self.book()?;
            let account = book.accounts.entry(t.account).or_default();
            account.channel = t.channel;
            for (kind, detail) in &found {
                account.note(kind, detail, now);
                out.row("signal", &[now.into(), view.request.id.into(), t.seq.into(), (*kind).into(), detail.as_str().into()]);
            }
            account.step(&Event::Signal, now, &self.settings.get().pace);
            save(t.account, account, now, out);
        }
        Ok(())
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        match view.kind {
            task::ACTION => self.action(view, out),
            task::REPLY => self.reply(view, out),
            task::TICK => self.tick(view.now_ms, out),
            _ => Ok(()),
        }
    }
}

plugin!(Guard);
