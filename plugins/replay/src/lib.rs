//! 把失败的请求发给另一个渠道一次。先准备、看清楚发给谁，再确认发出。
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use elaina_plugin::{
    Host, Live, Out, Plugin, RecordView, TaskView, Value, hook, operation, outcome, plugin, protocol, task, xpress,
};
use serde_json::value::RawValue;
use serde_json::{Value as Json, json};

const DAY_MS: i64 = 86_400_000;
/// 准备之后多久内要确认。
const VALID_MS: i64 = 10 * 60_000;
/// 主程序遮住密钥时写的字。
const MASK: &str = "[redacted]";
/// 只留回复的开头。
const SHOWN: usize = 500;
/// 影响上游怎么理解正文的头。别的头和凭据都不带。
const HEADERS: [&str; 3] = ["anthropic-version", "anthropic-beta", "openai-beta"];

fn settings(text: &str) -> Result<i64, String> {
    let all: Json = serde_json::from_str(text).map_err(|e| format!("设置读不懂：{e}"))?;
    all["per_day"].as_i64().ok_or_else(|| "设置里没有 per_day".into())
}

/// 用户看过、还没确认的一次重放。
struct Pending {
    request: i64,
    channel: u64,
    until: i64,
}

/// 要发出去的东西。
struct Plan {
    channel: u64,
    channel_name: String,
    vendor: String,
    account: u64,
    account_name: String,
    model: String,
    path: String,
    headers: Json,
    body: String,
}

/// 正文顶层的 `model` 换成 `to`，别的字节都不动。O(正文长度)。
fn rename(body: &str, to: &str) -> Result<String, String> {
    let fields: BTreeMap<String, &RawValue> =
        serde_json::from_str(body).map_err(|e| format!("正文不是 JSON 对象：{e}"))?;
    let old = fields.get("model").ok_or("正文里没有 model")?.get();
    // `old` 是从 `body` 里借来的一段。
    let start = old.as_ptr().addr() - body.as_ptr().addr();
    Ok(format!("{}{}{}", &body[..start], Json::from(to), &body[start + old.len()..]))
}

/// 回报的模型，和上游有没有在正文里报错。SSE 只看前面和错误事件。O(回复长度)。
fn read_reply(body: &str) -> (Option<String>, bool) {
    let model = |one: &Json| {
        let places = [&one["model"], &one["modelVersion"], &one["message"]["model"], &one["response"]["model"]];
        places.into_iter().find_map(Json::as_str).map(str::to_owned)
    };
    let wrong = |one: &Json| {
        !one["error"].is_null() || !one["response"]["error"].is_null() || matches!(one["type"].as_str(), Some("error"))
    };
    if let Ok(whole) = serde_json::from_str::<Json>(body) {
        return (model(&whole), wrong(&whole));
    }
    let mut events = body.lines().filter_map(|line| line.strip_prefix("data:"));
    let first =
        events.clone().take(5).filter_map(|data| serde_json::from_str::<Json>(data).ok()).find_map(|e| model(&e));
    let failed = events
        .any(|data| data.contains("\"error\"") && serde_json::from_str::<Json>(data).is_ok_and(|event| wrong(&event)));
    (first, failed)
}

struct Replay {
    host: Host,
    per_day: Live<i64>,
    pending: Mutex<Option<Pending>>,
}

impl Replay {
    fn pending(&self) -> MutexGuard<'_, Option<Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 存下的正文。不是原样的不给：发出去就不是原来的请求了。
    fn body(&self, request: i64, sent_bytes: i64) -> Result<String, String> {
        let mut tables = 0;
        let ready = "SELECT count(*) FROM sqlite_master WHERE name IN ('ft_bodies', 'ft_bodies_ref')";
        self.host.select(ready, &[], |row| tables = row.first().and_then(Value::int).unwrap_or(0))?;
        if tables < 2 {
            return Err("先启用插件 ft-bodies，之后失败的请求才能重放".into());
        }
        let sql = "SELECT b.raw_len, b.state, b.data FROM ft_bodies_ref r JOIN ft_bodies b ON b.hash = r.hash
            WHERE r.time_ms = (?1 >> 10) AND r.request_id = ?1 AND r.kind = 0";
        let mut found = Err("没有存这个请求的正文，或者已经删除，不能重放".to_owned());
        self.host.select(sql, &[request.into()], |row| {
            let int = |at: usize| row.get(at).and_then(Value::int).unwrap_or(0);
            let (len, state) = (int(0), int(1));
            found = match row.get(2) {
                _ if state & 1 != 0 => Err("正文太长，存的时候截断过，不能重放".into()),
                Some(Value::Text(text)) => text.text().map(str::to_owned).ok_or_else(|| "正文不是文字".into()),
                Some(Value::Blob(packed)) => {
                    xpress::unpack(packed.bytes().unwrap_or_default(), usize::try_from(len).unwrap_or(0))
                        .map_err(|e| format!("正文解压失败：{e}"))
                        .and_then(|raw| String::from_utf8(raw).map_err(|_| "正文不是文字".into()))
                }
                _ => Err("正文已经删除，不能重放".into()),
            };
        })?;
        let body = found?;
        if body.contains(MASK) {
            return Err("正文里有密钥，存的时候遮住了，不能重放".into());
        }
        if body.len() as i64 != sent_bytes {
            return Err(format!("存下的正文有 {} 字节，原来的请求有 {sent_bytes} 字节，不能重放", body.len()));
        }
        Ok(body)
    }

    /// 查清楚这个请求能不能发给这个渠道，发什么。O(正文长度 + 渠道数)。
    fn plan(&self, request: i64, channel: u64) -> Result<Plan, String> {
        let mut row = None;
        let sql = "SELECT protocol, operation, model, body_bytes, outcome FROM request WHERE id = ?1";
        self.host.select(sql, &[request.into()], |r| {
            if let [Value::Int(protocol), Value::Int(what), Value::Text(model), Value::Int(bytes), Value::Int(how)] = r
            {
                row = Some((*protocol, *what, model.text().unwrap_or_default().to_owned(), *bytes, *how));
            }
        })?;
        let (spoken, what, asked, bytes, how) = row.ok_or("没有这个请求")?;
        if how == i64::from(outcome::OK) {
            return Err("只能重放失败的请求".into());
        }
        if !matches!(u8::try_from(what), Ok(operation::GENERATE | operation::COMPACT)) {
            return Err("这种请求不能重放".into());
        }
        let mut origin = None;
        let sql = "SELECT path, headers FROM ft_replay_origin WHERE time_ms = (?1 >> 10) AND request_id = ?1";
        self.host.select(sql, &[request.into()], |r| {
            origin = r.first().and_then(Value::text).zip(r.get(1).and_then(Value::text)).map(|(path, headers)| {
                (path.to_owned(), serde_json::from_str::<Json>(headers).unwrap_or_else(|_| json!({})))
            });
        })?;
        let (path, headers) = origin.ok_or("请求失败时这个插件还没有启用，没有记下路径，不能重放")?;
        let body = self.body(request, bytes)?;

        let all: Json = serde_json::from_str(&self.host.channels()?).map_err(|e| format!("渠道列表读不懂：{e}"))?;
        let target = all.as_array().into_iter().flatten().find(|c| c["id"].as_u64() == Some(channel));
        let target = target.ok_or("没有这个渠道")?;
        let text = |one: &Json, key: &str| one[key].as_str().unwrap_or_default().to_owned();
        let channel_name = text(target, "name");
        let spoken = match u8::try_from(spoken) {
            Ok(protocol::CHAT) => "chat",
            Ok(protocol::RESPONSES) => "responses",
            Ok(protocol::MESSAGES) => "messages",
            _ => "gemini",
        };
        if !target["protocols"].as_array().into_iter().flatten().any(|p| p == spoken) {
            return Err(format!("渠道「{channel_name}」不接 {spoken} 协议，重放不做转换"));
        }
        let model = target["aliases"][&asked].as_str().unwrap_or(&asked).to_owned();
        let models: Vec<&str> = target["models"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
        if !models.is_empty() && !models.contains(&model.as_str()) {
            return Err(format!("渠道「{channel_name}」没有模型 {model}"));
        }
        let mut accounts = target["accounts"].as_array().into_iter().flatten();
        let account = accounts.find(|a| a["enabled"] == true && a["kind"] != "client_login");
        let account = account.ok_or_else(|| format!("渠道「{channel_name}」没有网关能用的账号"))?;
        // Gemini 的模型写在路径里。
        let (path, body) = if spoken == "gemini" {
            let method = path.rsplit_once(':').ok_or("记下的路径读不懂")?.1;
            let events = if method == "streamGenerateContent" { "?alt=sse" } else { "" };
            (format!("/models/{model}:{method}{events}"), body)
        } else {
            (path, if model == asked { body } else { rename(&body, &model)? })
        };
        Ok(Plan {
            channel,
            channel_name,
            vendor: text(target, "vendor"),
            account: account["id"].as_u64().ok_or("账号没有编号")?,
            account_name: text(account, "label"),
            model,
            path,
            headers,
            body,
        })
    }

    fn room(&self, now: i64) -> Result<(), String> {
        let mut used = 0;
        let sql = "SELECT count(*) FROM ft_replay WHERE time_ms > ?1";
        self.host.select(sql, &[(now - DAY_MS).into()], |row| used = row.first().and_then(Value::int).unwrap_or(0))?;
        let most = *self.per_day.get();
        if used < most { Ok(()) } else { Err(format!("24 小时内已经重放 {used} 次，到了上限 {most}")) }
    }

    fn prepare(&self, request: i64, args: &Json, now: i64) -> Result<Json, String> {
        let channel = args["channel"].as_u64().ok_or("先选一个渠道")?;
        self.room(now)?;
        let plan = self.plan(request, channel)?;
        *self.pending() = Some(Pending { request, channel, until: now + VALID_MS });
        Ok(json!({
            "渠道": plan.channel_name,
            "厂商": plan.vendor,
            "账号": plan.account_name,
            "模型": plan.model,
            "正文字节": plan.body.len(),
            "接下来": "还没有发出。10 分钟内按「确认重放」才会发，会计费，正文会交给上面这个厂商。",
        }))
    }

    /// 只发刚才准备好的那一个，发一次就作废。
    fn send(&self, request: i64, now: i64, out: &Out) -> Result<Json, String> {
        let pending = self.pending().take().filter(|p| p.request == request && now <= p.until);
        let pending = pending.ok_or("先按「换渠道重放…」选渠道，10 分钟内再确认")?;
        self.room(now)?;
        // 渠道可能刚改过，重新查一遍。
        let plan = self.plan(request, pending.channel)?;
        let row = [
            now.into(),
            request.into(),
            plan.channel.into(),
            plan.channel_name.as_str().into(),
            plan.account.into(),
            plan.model.as_str().into(),
            (plan.body.len() as u64).into(),
            "sent".into(),
            0_i64.into(),
            Value::Null,
            Value::Null,
            Value::Null,
        ];
        out.row("", &row);
        let errand = json!({
            "channel": plan.channel, "account": plan.account, "model": "", "path": plan.path, "headers": plan.headers,
            "body": plan.body, "replay_of": request,
        });
        out.send(&now.to_string(), &errand.to_string());
        Ok(
            json!({ "sent": true, "note": format!("已发给「{}」，结果出现在这个请求的「重放对比」里", plan.channel_name) }),
        )
    }

    fn reply(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        let sent: i64 = view.name.text().and_then(|t| t.parse().ok()).ok_or("回信的标记读不懂")?;
        let mut origin = None;
        let sql = "SELECT request_id, channel, model, bytes FROM ft_replay WHERE time_ms = ?1";
        self.host.select(sql, &[sent.into()], |row| {
            if let [Value::Int(request), channel, model, Value::Int(bytes)] = row {
                let text = |v: &Value<'_>| v.text().unwrap_or_default().to_owned();
                origin = Some((*request, text(channel), text(model), *bytes));
            }
        })?;
        let (request, channel, model, bytes) = origin.ok_or("收到一封不认识的回信")?;
        let body = view.data.text().unwrap_or_default();
        let (reported, wrong) = read_reply(body);
        let state = match view.status {
            0 => "lost",
            200..=299 if !wrong => "ok",
            _ => "error",
        };
        let short: String = body.trim().chars().take(SHOWN).collect();
        let row = [
            sent.into(),
            request.into(),
            view.channel.into(),
            channel.as_str().into(),
            view.account.into(),
            model.as_str().into(),
            bytes.into(),
            state.into(),
            view.status.into(),
            (view.now_ms - sent).into(),
            reported.as_deref().into(),
            short.as_str().into(),
        ];
        out.row("", &row);
        Ok(())
    }
}

impl Plugin for Replay {
    const HOOKS: u32 = hook::RECORD | hook::TASK;
    type Convert = ();

    fn create(host: Host, text: &str) -> Result<Self, String> {
        Ok(Replay { host, per_day: Live::new(settings(text)?), pending: Mutex::default() })
    }

    fn configure(&self, text: &str) -> Result<(), String> {
        self.per_day.set(settings(text)?);
        Ok(())
    }

    /// 失败的请求记一行路径和协议头。O(1)。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        let request = view.request;
        let wanted = matches!(request.operation, operation::GENERATE | operation::COMPACT);
        if view.outcome == outcome::OK || view.detail_lost > 0 || !wanted {
            return Ok(());
        }
        let kept: serde_json::Map<String, Json> =
            HEADERS.iter().filter_map(|name| Some(((*name).to_owned(), request.headers.find(name)?.into()))).collect();
        let headers = Json::Object(kept).to_string();
        out.row(
            "origin",
            &[(request.id >> 10).into(), request.id.into(), request.path.into(), headers.as_str().into()],
        );
        Ok(())
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        if view.kind == task::REPLY {
            return self.reply(view, out);
        }
        if view.kind != task::ACTION {
            return Ok(());
        }
        let args: Json =
            serde_json::from_str(view.data.text().unwrap_or_default()).map_err(|e| format!("参数读不懂：{e}"))?;
        // 不能重放不算插件出错，原因直接告诉用户。
        let answer = match (view.name.text().unwrap_or_default(), args["request"].as_i64()) {
            (_, None) => Err("没有说是哪个请求".into()),
            ("prepare", Some(request)) => self.prepare(request, &args, view.now_ms),
            ("send", Some(request)) => self.send(request, view.now_ms, out),
            _ => Err("没有这个按钮".into()),
        };
        out.result(&answer.unwrap_or_else(|why| json!({ "error": why })).to_string());
        Ok(())
    }
}

plugin!(Replay);
