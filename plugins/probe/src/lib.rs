//! 两个手动探测：音频收不收得到，默认 top_p 是多少。请求和判定移植自 cpr-jzjc（MIT）。
//! 只在用户按下按钮时发，每次至多 2 个请求，一个完了再发下一个，不重试。
mod answer;

use std::sync::{Mutex, MutexGuard, PoisonError};

use elaina_plugin::{Host, Out, Plugin, TaskView, hook, plugin, task};
use serde_json::{Value as Json, json};

use answer::{Fault, read, short};

const VERSION: u32 = 1;
/// 规则绑定这一个模型。换模型要连音频和采样值的期望一起换。
const MODEL: &str = "gpt-6.3-astra";
const TOP_P_LOW: f64 = 0.98;
const TOP_P_NORMAL: f64 = 1.0;
/// 过了这么久还没有结果，就当作丢了。主程序的代发至多等 120 秒。视图里也写着它。
const GIVE_UP_MS: i64 = 600_000;
/// cpr-jzjc 的 `demo.wav`：10 毫秒，8 kHz，8 位，单声道。
const WAV: &str = "UklGRnQAAABXQVZFZm10IBAAAAABAAEAQB8AAEAfAAABAAgAZGF0YVAAAAB0aImYkIaSjX2gcWh/cJyRY4N4jGRza45qZY1xkWFpk5tzlZqNe315f51pmXWEk4eenZZri2hxZJJ0n5hyeW+HimGGgImAnoZzhHVtbHWXmg==";

/// 一个探测的结果。`state` 的取值见 `plugin.toml` 的视图。
struct Half {
    state: &'static str,
    detail: String,
    top_p: Option<f64>,
}

impl Half {
    fn new(state: &'static str, detail: impl Into<String>) -> Half {
        Half { state, detail: detail.into(), top_p: None }
    }

    fn waiting(&self) -> bool {
        self.state == "waiting"
    }
}

struct Run {
    time_ms: i64,
    channel: u32,
    account: u32,
    audio: Half,
    top_p: Half,
}

impl Run {
    fn send(&self, name: &str, body: Json, out: &Out) {
        let request = json!({
            "channel": self.channel, "account": self.account, "model": MODEL, "path": "/responses", "body": body,
        });
        out.send(&format!("{}:{name}", self.time_ms), &request.to_string());
    }

    fn save(&self, out: &Out) {
        let (audio, top_p) = (&self.audio, &self.top_p);
        out.row(
            "",
            &[
                self.time_ms.into(),
                self.channel.into(),
                self.account.into(),
                MODEL.into(),
                audio.state.into(),
                audio.detail.as_str().into(),
                top_p.top_p.into(),
                top_p.state.into(),
                top_p.detail.as_str().into(),
            ],
        );
    }

    /// 两个都有结果后写至多一条结论。有一个没测成、另一个又没有特征时，什么都不说。
    fn conclude(&self, out: &Out) {
        let signal = matches!(self.audio.state, "rejected" | "absent") || self.top_p.state == "low";
        let verdict = if signal {
            let value = self.top_p.top_p.map_or(self.top_p.state.to_owned(), |v| v.to_string());
            json!({"verdict": "signal", "kind": "probe", "detail": format!("audio={}, top_p={value}", self.audio.state)})
        } else if self.audio.state == "accepted" && self.top_p.state == "normal" {
            json!({"verdict": "no_evidence"})
        } else {
            return;
        };
        let mut finding = json!({
            "detector": "probe", "version": VERSION, "created_ms": self.time_ms,
            "channel_id": self.channel, "account_id": self.account, "model": MODEL,
            "sample": null, "dedup_key": format!("{}:{}", self.account, self.time_ms),
        });
        if let (Some(all), Json::Object(verdict)) = (finding.as_object_mut(), verdict) {
            all.extend(verdict);
        }
        out.finding(&finding.to_string());
    }
}

fn audio_body() -> Json {
    json!({
        "model": MODEL,
        "input": [{"role": "user", "content": [
            {"type": "input_audio", "audio_url": format!("data:audio/wav;base64,{WAV}")},
            {"type": "input_text", "text": "Answer only AUDIO if there is an audio attachment, otherwise answer NONE."},
        ]}],
        "instructions": "Answer concisely.",
        "stream": true,
        "store": false,
    })
}

/// 不写 `top_p`，看上游自己用多少。
fn top_p_body() -> Json {
    json!({
        "model": MODEL,
        "input": [{"role": "user", "content": [{"type": "input_text", "text": "Reply with only OK."}]}],
        "instructions": "Answer concisely.",
        "reasoning": {"effort": "low"},
        "stream": true,
        "store": false,
    })
}

fn failed(status: u16, fault: &Fault) -> Half {
    let code = if fault.code.is_empty() { String::new() } else { format!("（{}）", fault.code) };
    let status = if matches!(status, 0 | 200) { String::new() } else { format!("HTTP {status}：") };
    Half::new("failed", format!("{status}{}{code}", fault.message))
}

fn refusal(data: &str) -> Fault {
    serde_json::from_str(data).map_or_else(|_| Fault::new(short(data)), |body| Fault::of(&body))
}

/// 只认明确的说法。单独一个 400 可能是任何参数的问题。
fn audio(status: u16, data: &str) -> Half {
    let fault = match status {
        200 => match read(data) {
            Ok(answer) => {
                let reply = answer.text.trim();
                return match reply {
                    _ if reply.eq_ignore_ascii_case("AUDIO") => Half::new("accepted", ""),
                    _ if reply.eq_ignore_ascii_case("NONE") => Half::new("absent", ""),
                    "" => Half::new("unclear", "回复是空的"),
                    _ => Half::new("unclear", format!("回复是：{}", short(reply))),
                };
            }
            Err(fault) => fault,
        },
        0 => Fault::new(short(data)),
        _ => refusal(data),
    };
    let message = fault.message.trim_end_matches('.');
    let says = |code: &str, text: &str| fault.code == code || message.eq_ignore_ascii_case(text);
    if !matches!(status, 200 | 400 | 422) {
        failed(status, &fault)
    } else if says("audio_too_short", "The audio input is too short") {
        // 能嫌它短，说明音频送到了。
        Half::new("accepted", fault.message)
    } else if says("audio_input_not_supported", "Audio input is not supported by this model") {
        Half::new("rejected", fault.message)
    } else {
        failed(status, &fault)
    }
}

fn top_p(status: u16, data: &str) -> Half {
    let answer = match status {
        200 => read(data),
        0 => Err(Fault::new(short(data))),
        _ => Err(refusal(data)),
    };
    let value = match answer {
        Ok(answer) => answer.top_p,
        Err(fault) => return failed(status, &fault),
    };
    let near = |to: f64| value.is_some_and(|v| (v - to).abs() < 0.0005);
    let half = if near(TOP_P_LOW) {
        Half::new("low", "")
    } else if near(TOP_P_NORMAL) {
        Half::new("normal", "")
    } else if value.is_some() {
        Half::new("unclear", "不是已知的两个值")
    } else {
        Half::new("unclear", "上游没有报告 top_p")
    };
    Half { top_p: value, ..half }
}

struct Probe {
    host: Host,
    runs: Mutex<Vec<Run>>,
}

impl Probe {
    fn runs(&self) -> MutexGuard<'_, Vec<Run>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 不能探测的原因。空的表示可以。不花钱。
    fn refuse(&self, channel: u32, account: u32) -> Result<Option<String>, String> {
        let all: Json = serde_json::from_str(&self.host.channels()?).map_err(|e| format!("渠道列表读不懂：{e}"))?;
        let list = |value: &Json| value.as_array().cloned().unwrap_or_default();
        let Some(channel) = list(&all).into_iter().find(|c| c["id"] == channel) else {
            return Ok(Some("在账号页按这个按钮，才知道要探测哪个账号".into()));
        };
        let Some(account) = list(&channel["accounts"]).into_iter().find(|a| a["id"] == account) else {
            return Ok(Some("渠道里没有这个账号".into()));
        };
        if account["kind"] == "client_login" {
            return Ok(Some("这个账号用客户端自己的登录，不拿它探测".into()));
        }
        if !list(&channel["protocols"]).iter().any(|p| p == "responses") {
            return Ok(Some("这个渠道不收 Responses 请求，这两种探测用不了".into()));
        }
        let models = list(&channel["models"]);
        let aliases = channel["aliases"].as_object().into_iter().flat_map(|all| all.values());
        if !models.is_empty() && !models.iter().chain(aliases).any(|m| m == MODEL) {
            return Ok(Some(format!("这个渠道的模型列表里没有 {MODEL}，规则只对它有效")));
        }
        Ok(None)
    }

    fn start(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        let args: Json =
            serde_json::from_str(view.data.text().unwrap_or("{}")).map_err(|e| format!("参数读不懂：{e}"))?;
        let number = |key: &str| args[key].as_u64().and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
        let (channel, account) = (number("channel"), number("account"));
        let not_sent = |why: &str| out.result(&json!({"没有发出请求": why}).to_string());
        if let Some(why) = self.refuse(channel, account)? {
            not_sent(&why);
            return Ok(());
        }
        let mut runs = self.runs();
        runs.retain(|run| view.now_ms - run.time_ms < GIVE_UP_MS);
        if runs.iter().any(|run| run.account == account) {
            not_sent("这个账号上一次探测还没有结果");
            return Ok(());
        }
        // 时间就是这次探测的编号，也是行的主键。
        let time_ms = runs.iter().map(|run| run.time_ms + 1).fold(view.now_ms, i64::max);
        let waiting = || Half::new("waiting", "");
        let run = Run { time_ms, channel, account, audio: waiting(), top_p: waiting() };
        run.save(out);
        runs.push(run);
        runs[runs.len() - 1].send("audio", audio_body(), out);
        out.result(&json!({"已开始": "共 2 个请求。结果写在这个账号的“手动探测”表里，每个至多等 2 分钟"}).to_string());
        Ok(())
    }

    fn reply(&self, view: &TaskView<'_>, out: &Out) {
        let (run, name) = view.name.text().and_then(|tag| tag.split_once(':')).unwrap_or_default();
        let data = String::from_utf8_lossy(view.data.bytes().unwrap_or_default());
        let mut runs = self.runs();
        let Some(at) = runs.iter().position(|r| r.time_ms.to_string() == run) else {
            return self.host.note(1, "有一个探测的回信来得太晚，没有用");
        };
        let found = &mut runs[at];
        if name == "audio" {
            found.audio = audio(view.status, &data);
            // 密钥、额度或网络的问题，第二个也不会成功，不再花钱。
            if matches!(view.status, 200 | 400 | 422) {
                found.send("top_p", top_p_body(), out);
            } else {
                found.top_p = Half::new("failed", "音频那个请求没有成功，所以没有发");
            }
        } else {
            found.top_p = top_p(view.status, &data);
        }
        found.save(out);
        if !found.top_p.waiting() {
            runs.swap_remove(at).conclude(out);
        }
    }
}

impl Plugin for Probe {
    const HOOKS: u32 = hook::TASK;
    type Convert = ();

    fn create(host: Host, _settings: &str) -> Result<Self, String> {
        Ok(Probe { host, runs: Mutex::default() })
    }

    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        match view.kind {
            task::ACTION => self.start(view, out)?,
            task::REPLY => self.reply(view, out),
            _ => {}
        }
        Ok(())
    }
}

plugin!(Probe);
