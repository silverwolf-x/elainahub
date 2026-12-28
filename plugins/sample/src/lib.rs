//! 样例插件：每个钩子各做一件看得见的小事。照着它写新插件，写法说明在 `elaina_plugin` 的文档里。
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use elaina_plugin::{
    AttemptView, ConvertView, EndView, HeadView, Host, Live, Out, PickView, Plugin, RecordView, RequestView, TaskView,
    Value, event, hook, outcome, plugin, task,
};
use serde_json::{Value as Json, json};

struct Settings {
    tag: String,
    rename: serde_json::Map<String, Json>,
    avoid: Vec<u64>,
    retry_empty: bool,
    note_ms: u64,
    panic: String,
}

impl Settings {
    /// 主程序已按清单校验过类型和范围，这里只取值。
    fn parse(text: &str) -> Result<Settings, String> {
        let all: Json = serde_json::from_str(text).map_err(|e| elaina_plugin::said!("settings_bad", detail = e.to_string()).to_string())?;
        let text = |key: &str| all[key].as_str().unwrap_or_default().to_owned();
        Ok(Settings {
            tag: text("tag"),
            rename: all["rename"].as_object().cloned().unwrap_or_default(),
            avoid: all["avoid"].as_array().into_iter().flatten().filter_map(Json::as_u64).collect(),
            retry_empty: all["retry_empty"].as_bool().unwrap_or_default(),
            note_ms: all["note_ms"].as_u64().unwrap_or(u64::MAX),
            panic: text("panic"),
        })
    }

    fn trip(&self, hook: &str) {
        assert!(self.panic != hook, "设置要求 {hook} 出错");
    }
}

struct Sample {
    host: Host,
    settings: Live<Settings>,
    /// 收到过多少次响应头。改设置不清零，停用再启用才清零。
    answered: AtomicU64,
}

impl Plugin for Sample {
    const HOOKS: u32 = hook::REQUEST
        | hook::PICK
        | hook::OUTBOUND
        | hook::HEAD
        | hook::END
        | hook::RECORD
        | hook::TASK
        | hook::CONVERT;
    /// 是不是流式。
    type Convert = bool;

    fn create(host: Host, settings: &str) -> Result<Self, String> {
        Ok(Sample { host, settings: Live::new(Settings::parse(settings)?), answered: AtomicU64::new(0) })
    }

    fn configure(&self, settings: &str) -> Result<(), String> {
        self.settings.set(Settings::parse(settings)?);
        Ok(())
    }

    /// 从头里认会话，按表换模型，自己回答 `x-sample-reply`。
    fn request(&self, view: &RequestView<'_>, out: &Out) -> Result<(), String> {
        let settings = self.settings.get();
        settings.trip("request");
        if let Some(session) = view.headers.find("x-sample-session") {
            out.session(session);
        }
        if let Some(to) = view.model.text().and_then(|from| settings.rename.get(from)).and_then(Json::as_str) {
            out.model(to);
        }
        if let Some(reply) = view.headers.find("x-sample-reply") {
            out.respond(200, "text/plain; charset=utf-8", reply.as_bytes());
        }
        Ok(())
    }

    /// 回避列出的账号，首选在途最少的。
    fn pick(&self, view: &PickView<'_>, out: &Out) -> Result<(), String> {
        let settings = self.settings.get();
        settings.trip("pick");
        let all = view.candidates.items();
        for candidate in all.iter().filter(|c| settings.avoid.contains(&u64::from(c.account))) {
            out.avoid(candidate.account, &elaina_plugin::said!("avoid_setting").to_string());
        }
        if let Some(idle) = all.iter().min_by_key(|c| c.inflight) {
            out.prefer(idle.account);
        }
        Ok(())
    }

    fn outbound(&self, view: &AttemptView<'_>, out: &Out) -> Result<(), String> {
        let settings = self.settings.get();
        settings.trip("outbound");
        if !settings.tag.is_empty() {
            out.set_header("x-sample", &settings.tag);
        }
        if view.headers.find("x-sample-session").is_some() {
            out.remove_header("x-sample-session");
        }
        Ok(())
    }

    fn head(&self, view: &HeadView<'_>) {
        self.settings.get().trip("head");
        if view.in_stream == 0 {
            self.answered.fetch_add(1, Relaxed);
        }
    }

    fn end(&self, view: &EndView<'_>) -> bool {
        let settings = self.settings.get();
        settings.trip("end");
        settings.retry_empty && view.outcome == outcome::EMPTY && view.committed == 0
    }

    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        let settings = self.settings.get();
        settings.trip("record");
        for t in view.tries.items() {
            out.row(
                "",
                &[
                    view.time_ms.into(),
                    view.request.id.into(),
                    t.seq.into(),
                    t.account.into(),
                    t.model_sent.into(),
                    t.status.into(),
                    // SQLite 的整数有符号，按位存。
                    Value::Int(view.request.session.cast_signed()),
                    self.answered.load(Relaxed).into(),
                ],
            );
        }
        if u64::from(view.duration_ms) > settings.note_ms {
            self.host.note(1, &elaina_plugin::said!("took", id = view.request.id, duration = view.duration_ms).to_string());
        }
        Ok(())
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        self.settings.get().trip("task");
        match (view.kind, view.name.text().unwrap_or_default()) {
            (task::ACTION, "count") => {
                let mut rows = 0;
                self.host.select("SELECT count(*) FROM ft_sample", &[], |row| {
                    rows = row.first().and_then(Value::int).unwrap_or_default();
                })?;
                out.result(&json!({ "rows": rows }).to_string());
            }
            (task::ACTION, "ping") => {
                // 参数就是要代发的请求，形状见 `Out::send`。
                out.send("ping", view.data.text().ok_or(elaina_plugin::said!("args_not_text").to_string())?);
                out.result(&json!({ "sent": true }).to_string());
            }
            (task::ACTION, "channels") => out.result(&self.host.channels()?),
            (task::ACTION, "notify") => {
                let args = view.data.text().unwrap_or_default();
                out.notify(&elaina_plugin::said!("notify_title").to_string(), &elaina_plugin::said!("notify_body", args = args).to_string());
                out.result(&json!({ "sent": true }).to_string());
            }
            (task::REPLY, tag) => {
                let body = view.data.text().unwrap_or_default();
                let short: String = body.chars().take(200).collect();
                self.host.note(0, &elaina_plugin::said!("reply", tag = tag, status = view.status, short = short).to_string());
            }
            _ => {}
        }
        Ok(())
    }

    /// 同协议，只换模型名：正文归插件写，主程序不再替它换。
    fn convert_open(&self, view: &ConvertView<'_>, out: &Out) -> Result<bool, String> {
        self.settings.get().trip("convert");
        let body = view.body.bytes().unwrap_or_default();
        let mut parsed: Json = serde_json::from_slice(body).map_err(|e| elaina_plugin::said!("body_bad", detail = e.to_string()).to_string())?;
        let wanted = view.model.text().unwrap_or_default();
        match parsed.get_mut("model") {
            Some(model) if *model != wanted => {
                *model = wanted.into();
                out.bytes(parsed.to_string().as_bytes());
            }
            _ => out.bytes(body),
        }
        Ok(view.stream != 0)
    }

    fn convert_event(&self, stream: &mut bool, kind: u8, name: &str, data: &[u8], out: &Out) -> Result<(), String> {
        match kind {
            event::SSE if *stream => {
                if !name.is_empty() {
                    out.bytes(format!("event: {name}\n").as_bytes());
                }
                out.bytes(b"data: ");
                out.bytes(data);
                out.bytes(b"\n\n");
            }
            event::BODY => out.bytes(data),
            _ => {}
        }
        Ok(())
    }
}

plugin!(Sample);
