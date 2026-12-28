//! 四种协议的真实用量形状，从记录一路走到金额，和手算的一致。算错的钱没人看得出来。
#![cfg(all(feature = "ft-cost", feature = "ft-key-budget"))]
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use elaina_plugin::outcome;
use elainahub::Gateway;
use elainahub::config::FeatureConfig;
use elainahub::cost::{self, CostState};
use elainahub::parse::{Parsed, parse};
use elainahub::plugins::Plugins;
use elainahub::redact::HeaderRules;
use elainahub::secrets::Secrets;
use elainahub::sqlite::{Db, DbError};
use elainahub::store::Store;
use elainahub::types::{
    Protocol, ReqFacts, RequestFilter, RequestRecord, RequestState, StorageConfig, Transport, Try, Usage, UsageBy,
    UsageState,
};
use elainahub::upstream::http_client;
use flate2::Compression;
use flate2::write::GzEncoder;
use http_body_util::BodyExt;
use hyper::{HeaderMap, Request};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

const HOUR: i64 = 3_600_000;

fn record(n: u64, model: &str, events: &[&'static str], plugins: &Arc<Plugins>) -> RequestRecord {
    let time_ms = 1_800_000_000_000 + n as i64;
    let request = RequestState {
        id: (time_ms as u64) << 10,
        client: "default".into(),
        protocol: Protocol::Chat,
        operation: 0,
        agent: 0,
        class: 0,
        path: "/".into(),
        model: model.into(),
        facts: ReqFacts::default(),
        stream: true,
        complete: true,
        body_bytes: 2,
        headers: HeaderMap::new(),
        login: 0,
        models: Vec::new(),
    };
    let mut record = RequestRecord::new(request, time_ms, plugins.clone());
    record.outcome = outcome::OK;
    record.status = 200;
    record.tries.push(Try {
        seq: 1,
        channel_id: 1,
        account_id: 8,
        channel: "c".into(),
        account: "a".into(),
        protocol: Protocol::Chat,
        transport: Transport::Sse,
        model_sent: model.into(),
        official: None,
        status: 200,
        duration_ms: 5,
        ttft_ms: Some(1),
        rule: 0,
        why: "tier",
        body_bytes: 2,
        req_headers: HeaderMap::new(),
        res_headers: HeaderMap::new(),
        events: events.iter().map(|e| Bytes::from_static(e.as_bytes())).collect(),
        partial: false,
        turnstate_removed: false,
        losses: Vec::new(),
    });
    record
}

fn ask(rt: &Runtime, gateway: &Gateway, method: &str, path: &str, body: String) -> Value {
    let url = gateway.url();
    let (base, token) = url.split_once("/#t=").expect("url");
    let request = Request::builder().method(method).uri(format!("{base}{path}")).header("x-elaina-admin", token);
    let request = request.body(Bytes::from(body).into()).expect("request");
    rt.block_on(async {
        let response = http_client().request(request).await.expect("send");
        let status = response.status();
        let body = response.into_body().collect().await.expect("read").to_bytes();
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body));
        serde_json::from_slice(&body).expect("json")
    })
}

/// 让价表下载马上失败的代理：接下连接就断开。连没人听的端口，Windows 要重试约两秒才报错。
fn dead_proxy() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("proxy");
    let config = format!("[server]\nproxy = \"http://{}\"\n", listener.local_addr().expect("addr"));
    std::thread::spawn(move || listener.incoming().for_each(|one| drop(one.expect("accept"))));
    config
}

/// 代替 LiteLLM 的网站：问什么都回 `body` 现在的内容，写明是 gzip。
fn serve(body: Arc<Mutex<Vec<u8>>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let lines = BufReader::new(&stream).lines().map(|line| line.expect("read").to_lowercase());
            let asked: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
            assert!(asked.iter().any(|line| line == "accept-encoding: gzip"), "{asked:?}");
            let body = body.lock().expect("body").clone();
            let head = "HTTP/1.1 200 OK\r\ncontent-encoding: gzip\r\nconnection: close\r\ncontent-length: ";
            write!(stream, "{head}{}\r\n\r\n", body.len()).expect("head");
            stream.write_all(&body).expect("write");
        }
    });
    base
}

fn gzip(text: &str) -> Vec<u8> {
    let mut all = GzEncoder::new(Vec::new(), Compression::fast());
    all.write_all(text.as_bytes()).expect("gzip");
    all.finish().expect("gzip")
}

/// LiteLLM 的形状。前两个和内嵌的价表同价，后面的内嵌价表里没有。
fn litellm() -> Value {
    json!({
        "sample_spec": {
            "litellm_provider": "one of the providers", "mode": "one of: chat, embedding",
            "deprecation_date": "date when the model becomes deprecated", "input_cost_per_token": 0.0
        },
        "gpt-5.2": {
            "litellm_provider": "openai", "mode": "chat", "supported_endpoints": ["/v1/responses"],
            "input_cost_per_token": 1.75e-6, "cache_read_input_token_cost": 1.75e-7, "output_cost_per_token": 1.4e-5,
            "input_cost_per_token_flex": 8.75e-7, "cache_read_input_token_cost_flex": 8.75e-8,
            "output_cost_per_token_flex": 7e-6, "input_cost_per_token_priority": 3.5e-6,
            "cache_read_input_token_cost_priority": 3.5e-7, "output_cost_per_token_priority": 2.8e-5
        },
        "claude-haiku-5-5": {
            "litellm_provider": "anthropic", "mode": "chat",
            "input_cost_per_token": 1e-7, "cache_read_input_token_cost": 1e-8,
            "cache_creation_input_token_cost": 1.25e-7, "cache_creation_input_token_cost_above_1hr": 2e-7,
            "output_cost_per_token": 5e-7, "input_cost_per_token_above_100k_tokens": 5e-7,
            "cache_read_input_token_cost_above_100k_tokens": 5e-8,
            "cache_creation_input_token_cost_above_100k_tokens": 6.25e-7,
            "cache_creation_input_token_cost_above_1hr_above_100k_tokens": 1e-6,
            "output_cost_per_token_above_100k_tokens": 2.5e-6
        },
        "gpt-99": {
            "litellm_provider": "openai", "mode": "responses", "deprecation_date": "2999-01-01",
            "input_cost_per_token": 5e-6, "cache_creation_input_token_cost": 6.25e-6,
            "cache_creation_input_token_cost_above_12hr": 9e-6, "output_cost_per_token": 3e-5,
            "input_cost_per_token_above_272k_tokens_priority": 2e-5,
            "output_cost_per_token_above_272k_tokens_priority": 9e-5
        },
        "claude-opus-99": {
            "litellm_provider": "anthropic", "mode": "chat", "provider_specific_entry": {"us": 1.1, "fast": 2},
            "input_cost_per_token": 4e-6, "cache_creation_input_token_cost": 5e-6,
            "cache_creation_input_token_cost_above_1hr": 8e-6, "output_cost_per_token": 2e-5
        },
        "deepseek/deepseek-v99": {
            "litellm_provider": "deepseek", "mode": "chat", "input_cost_per_token": 3e-7, "output_cost_per_token": 1.2e-6,
            "off_peak_pricing": {
                "input_cost_per_token": 1.5e-7, "output_cost_per_token": 6e-7,
                "windows": [
                    {"hours_utc": ["04:00-06:00", "10:00-00:00"], "weekdays": [1, 5]},
                    {"hours_utc": "00:00-00:00", "weekdays": [7]}
                ]
            }
        },
        "dashscope/qwen99": {
            "litellm_provider": "dashscope", "mode": "chat", "tiered_pricing": [
                {"range": [0, 256000], "input_cost_per_token": 4e-7, "output_cost_per_token": 1.6e-6},
                {"range": [256000, 1000000], "input_cost_per_token": 1.2e-6, "output_cost_per_token": 4.8e-6}
            ]
        },
        // 同名的有一条没填价，用填了的。
        "gemini/gemini-99": {
            "litellm_provider": "gemini", "mode": "chat", "input_cost_per_token": 0, "output_cost_per_token": 0
        },
        "gemini-99": {
            "litellm_provider": "gemini", "mode": "chat", "input_cost_per_token": 3e-7, "output_cost_per_token": 2.5e-6
        },
        // 过了退役日的，和别家托管的，都不收。
        "gpt-98": {
            "litellm_provider": "openai", "mode": "chat", "deprecation_date": "2020-01-01",
            "input_cost_per_token": 1e-6, "output_cost_per_token": 1e-6
        },
        "mistral/deepseek-v98": {
            "litellm_provider": "mistral", "mode": "chat", "input_cost_per_token": 1e-6, "output_cost_per_token": 1e-6
        }
    })
}

/// 收下一份错的价表，之后每个请求都会算错钱。网站给出一份，走真实的下载，看用的是哪个价。
fn only_believable_prices_are_used(dir: &Path, base: &str, site: &Mutex<Vec<u8>>) {
    const PATH: &str = "/BerriAI/litellm/main/model_prices_and_context_window.json";
    const PRICE: &str = "/models/gpt-5.2/in";
    const SURCHARGE: &str = "/models/claude-haiku-5-5/more/0/in";
    const OVER: &str = "/models/claude-haiku-5-5/more/0/over";
    type Change = fn(&str, &Value) -> Option<(String, Value)>;
    let built: Value = serde_json::from_str(include_str!("../assets/prices.json")).expect("prices");
    let price = |all: &Value, at: &str| all.pointer(at).and_then(Value::as_f64);
    let [old, surcharge, over] = [PRICE, SURCHARGE, OVER].map(|at| price(&built, at).expect("price"));
    let feeds = dir.join("feeds");
    std::fs::create_dir_all(&feeds).expect("dir");
    let rt = Runtime::new().expect("runtime");
    let start = || Gateway::start(dir.to_path_buf(), Some("127.0.0.1:0".into())).expect("start");
    let good = litellm();
    let set = |to: f64| {
        let mut table = good.clone();
        table["gpt-5.2"]["input_cost_per_token"] = to.into();
        table
    };
    // 把长上下文那一档的五个价换成 `change` 给的，`None` 是去掉。它收到标准价的名字和价。
    let long = |change: Change| {
        let mut table = good.clone();
        let entry = table["claude-haiku-5-5"].as_object_mut().expect("entry");
        let all = std::mem::take(entry);
        for (name, value) in &all {
            match name.strip_suffix("_above_100k_tokens") {
                Some(short) => entry.extend(change(short, &all[short])),
                None => entry.extend([(name.clone(), value.clone())]),
            }
        }
        table
    };
    let none = long(|_, _| None);
    let flat = long(|short, base| Some((format!("{short}_above_100k_tokens"), base.clone())));
    let moved = long(|short, base| {
        let five = base.as_f64().expect("price") * 5.0;
        Some((format!("{short}_above_1000k_tokens"), five.into()))
    });
    let mut fewer = good.clone();
    fewer.as_object_mut().expect("models").remove("gpt-5.2");
    let cut = gzip(&good.to_string());
    let cut = cut[..cut.len() / 2].to_vec();
    let send = |table: Value| (gzip(&table.to_string()), true);
    // 正常的调价收下。变成 0、差一千倍、少了型号、少了长上下文价，都仍按原来的价。没下载完和没有模型的整份不收。
    let per_token = old / 1e6;
    let cases = [
        (send(set(per_token * 2.0)), PRICE, old * 2.0),
        (send(set(0.0)), PRICE, old),
        (send(fewer), PRICE, old),
        (send(none), SURCHARGE, surcharge),
        (send(moved), OVER, over),
        (send(flat), SURCHARGE, surcharge),
        ((cut, false), PRICE, old),
        ((gzip("{}"), false), PRICE, old),
        (send(set(per_token * 1000.0)), PRICE, old),
    ];
    for (n, ((body, fine), at, used)) in cases.into_iter().enumerate() {
        std::fs::remove_dir_all(&feeds).expect("clean");
        *site.lock().expect("site") = body;
        let gateway = start();
        let got = ask(&rt, &gateway, "POST", "/api/prices/refresh", String::new());
        assert_eq!(price(&got, at), Some(used), "{n} {at}");
        assert_eq!(got["error"] == "", fine, "{n} {}", got["error"]);
        gateway.shutdown();
    }
    // 最后那份还存着。用户确认了千倍价，就用它，重启也不变回去。
    let gateway = start();
    let got = ask(&rt, &gateway, "POST", "/api/prices/refresh", String::new());
    // 从 LiteLLM 换算来的：长上下文价、快速档、1 小时缓存写、低谷时段、分段价。
    let want = json!({
        "gpt-99": {
            "vendor": "openai", "in": 5.0, "write": 6.25, "out": 30.0,
            "more": [{"tier": "priority", "over": 272_000, "in": 20.0, "out": 90.0}]
        },
        "claude-opus-99": {
            "vendor": "anthropic", "in": 4.0, "write": 5.0, "write_1h": 8.0, "out": 20.0,
            "more": [{"tier": "fast", "in": 8.0, "write": 10.0, "write_1h": 16.0, "out": 40.0}]
        },
        "deepseek-v99": {
            "vendor": "deepseek", "in": 0.3, "out": 1.2,
            "more": [{
                "week": [[240, 360], [600, 1440], [6000, 6120], [6360, 7200], [8640, 10_080]], "in": 0.15, "out": 0.6
            }]
        },
        "qwen99": {
            "vendor": "alibaba", "in": 0.4, "out": 1.6, "more": [{"over": 256_000, "in": 1.2, "out": 4.8}]
        },
        "gemini-99": {"vendor": "google", "in": 0.3, "out": 2.5},
        "gpt-98": null,
        "deepseek-v98": null
    });
    for (name, want) in want.as_object().expect("want") {
        assert_eq!(&got["models"][name], want, "{name}");
    }
    let got = ask(&rt, &gateway, "POST", "/api/prices/accept", json!({"models": ["gpt-5.2"]}).to_string());
    assert_eq!((price(&got, PRICE), &got["held"]), (Some(old * 1000.0), &json!([])));
    gateway.shutdown();
    let gateway = start();
    // 一启动就得是存盘的价，不等定时任务。
    let got = ask(&rt, &gateway, "GET", "/api/prices", String::new());
    assert_eq!(price(&got, PRICE), Some(old * 1000.0));
    gateway.shutdown();
    // 存盘的那份日期在未来，作废，用内嵌的。
    let mut future = built;
    future["updated"] = "2099-01-01".into();
    future["models"]["gpt-5.2"]["in"] = (old * 2.0).into();
    *site.lock().expect("site") = gzip(&good.to_string());
    std::fs::write(feeds.join("ft-cost.prices.data"), future.to_string()).expect("data");
    let note = json!({"url": format!("{base}{PATH}"), "fetched_ms": 1}).to_string();
    std::fs::write(feeds.join("ft-cost.prices.json"), note).expect("note");
    let gateway = start();
    let got = ask(&rt, &gateway, "GET", "/api/prices", String::new());
    assert_eq!(price(&got, PRICE), Some(old));
    gateway.shutdown();
}

/// 归错了就按别人的价收钱。走真实的网关：渠道列出这些写法，看 `/api/state` 归到谁。
fn names_fold_to_the_priced_model(dir: &Path) {
    let folded = [
        ("deepseek-v4-flash", "deepseek-flash"),
        ("DeepSeek-V4.1-Flash", "deepseek-flash"),
        ("deepseek-ai/DeepSeek-Flash", "deepseek-flash"),
        ("[官转]claude-sonnet-4-6", "claude-sonnet-4-6"),
        ("claude-opus-4-6-20260205-thinking", "claude-opus-4-6"),
        ("openai/gpt-5.2-2025-12-11", "gpt-5.2"),
        // 单独的型号，价格不同，不能并。
        ("kimi-k3.1-pro-highspeed", "kimi-k3.1-pro-highspeed"),
        // 价表里没有，不能猜。
        ("gemini-3-pro-preview", ""),
    ];
    std::fs::create_dir_all(dir).expect("dir");
    // 代理连不上，下载不到新价表，只用内嵌的那份。
    std::fs::write(dir.join("config.toml"), dead_proxy()).expect("config");
    let gateway = Gateway::start(dir.to_path_buf(), Some("127.0.0.1:0".into())).expect("start");
    let rt = Runtime::new().expect("runtime");
    let ask = |method: &str, path: &str, body: String| ask(&rt, &gateway, method, path, body);
    let channel = json!({
        "name": "relay", "base_url": "http://127.0.0.1:9", "key": "sk-relay-test",
        "discovery": {
            "base_url": "http://127.0.0.1:9", "vendor": "other", "models": folded.map(|(sent, _)| sent), "quota": [],
            "hidden_tokens": null, "latency_ms": null, "checked_at_ms": 0,
            "endpoints": [{"protocol": "chat", "status": "yes", "prefix": "http://127.0.0.1:9/v1", "reason": ""}]
        }
    });
    ask("POST", "/api/upstreams", channel.to_string());
    let state = ask("GET", "/api/state", String::new());
    let mut got = BTreeMap::new();
    for name in state["names"].as_array().expect("names") {
        for member in name["members"].as_array().expect("members") {
            got.insert(member["model"].as_str().expect("model"), name["official"].as_str().expect("official"));
        }
    }
    for one in state["unnamed"].as_array().expect("unnamed") {
        got.insert(one["model"].as_str().expect("model"), "");
    }
    assert_eq!(got, BTreeMap::from(folded));
    gateway.shutdown();
}

#[test]
fn cost_of_every_protocol_matches_hand_arithmetic() {
    let site = Arc::new(Mutex::new(Vec::new()));
    let base = serve(site.clone());
    // SAFETY: CI 让每个测试各占一个进程，这时还没有别的线程读环境变量。
    unsafe { std::env::set_var("ELAINAHUB_TEST_ENDPOINT", &base) };
    let secrets = Secrets::new().map(Arc::new).expect("secrets");
    let rules = HeaderRules::from_feature(None).expect("rules");
    let prices = json!({"by-hand": "3/15/0.3/3.75/6", "tiny": "0.0015/0.0025/0.0005"});
    let settings = json!({"prices": prices}).as_object().expect("object").clone();
    let feature = FeatureConfig { enabled: Some(true), settings, ..FeatureConfig::default() };
    let dir = Path::new(super::TMP).join(format!("cost-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let load = |feature: &FeatureConfig| {
        let budget = FeatureConfig { enabled: Some(true), ..FeatureConfig::default() };
        let all = BTreeMap::from([("ft-cost".to_owned(), feature.clone()), ("ft-key-budget".to_owned(), budget)]);
        let plugins = Plugins::load(&dir, &all);
        plugins.attach(secrets.clone());
        plugins
    };
    let plugins = load(&feature);
    let db = Db::open(&dir.join("test.db"), false).expect("db");
    assert!(plugins.migrate(&db).is_empty());
    // 写错的手写价：写盘前就拒收；程序启动时配置里已经是错的，按默认设置照常运行，不能停掉计价。
    let mut bad = feature.clone();
    bad.settings = json!({"prices": {"by-hand": "abc"}}).as_object().expect("object").clone();
    assert!(plugins.try_settings(&BTreeMap::from([("ft-cost".to_owned(), bad.clone())])).is_err());
    assert!(load(&bad).views().iter().any(|one| one.id == "ft-cost" && one.stopped.is_empty()));
    let save = |parsed: &Parsed| {
        let errors = db.transaction(|tx| Ok(plugins.record(parsed, tx).errors)).expect("transaction");
        assert!(errors.is_empty(), "{errors:?}");
    };

    // 每百万 token：输入 3，输出 15，缓存读 0.3，缓存写 3.75，1 小时缓存写 6 美元。金额单位是十亿分之一美元。
    let samples: [(&[&'static str], i64); 4] = [
        // 600×3 + 400×0.3 + 50×15 = 2670
        (
            &[r#"{"choices":[{"finish_reason":"stop"}],"usage":{"prompt_tokens":1000,"completion_tokens":50,
                "prompt_tokens_details":{"cached_tokens":400},"completion_tokens_details":{"reasoning_tokens":20}}}"#],
            2_670_000,
        ),
        // 500×3 + 1500×0.3 + 100×15 = 3450
        (
            &[r#"{"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":2000,
                "input_tokens_details":{"cached_tokens":1500},"output_tokens":100,
                "output_tokens_details":{"reasoning_tokens":40}}}}"#],
            3_450_000,
        ),
        // 10×3 + 2000×0.3 + 200×3.75 + 100×6 + 200×15 = 4980
        (
            &[
                r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":2000,
                "cache_creation_input_tokens":300,"cache_creation":{"ephemeral_5m_input_tokens":200,
                "ephemeral_1h_input_tokens":100},"output_tokens":1}}}"#,
                r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":200}}"#,
            ],
            4_980_000,
        ),
        // 1000×3 + 200×0.3 + (80+20)×15 = 4560
        (
            &[r#"{"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":1200,
                "cachedContentTokenCount":200,"candidatesTokenCount":80,"thoughtsTokenCount":20}}"#],
            4_560_000,
        ),
    ];
    for (n, (events, _)) in (0..).zip(samples) {
        save(&parse(record(n, "by-hand", events, &plugins), &secrets, &rules));
    }
    let costs = db.rows("SELECT cost_nano FROM ft_cost ORDER BY time_ms", &[], |r| r.int(0)).expect("costs");
    assert_eq!(costs, samples.map(|(_, nano)| nano));
    let hourly = |column: &str| db.int(&format!("SELECT sum({column}) FROM ft_cost_hourly"), &[]).expect("hourly");
    let total: i64 = costs.iter().sum();
    assert_eq!((hourly("n"), hourly("cost_nano")), (4, total));

    // 查不到价是未知，不是 0。
    save(&parse(record(9, "nobody-knows-this", samples[0].0, &plugins), &secrets, &rules));
    assert_eq!(db.int("SELECT count(*) FROM ft_cost WHERE cost_nano IS NULL", &[]).expect("null"), 1);
    assert_eq!((hourly("n_unpriced"), hourly("cost_nano")), (1, total));

    // 一批没提交成会整批回滚，再写一次。明细和汇总都只能算一次：又是 2670。
    let again = parse(record(10, "by-hand", samples[0].0, &plugins), &secrets, &rules);
    let failed = db.transaction(|tx| {
        assert!(plugins.record(&again, tx).errors.is_empty());
        Err::<(), _>(DbError::new(13, "磁盘满"))
    });
    assert!(failed.is_err());
    assert_eq!((hourly("n"), hourly("cost_nano")), (5, total));
    save(&again);
    let total = total + 2_670_000;
    assert_eq!((hourly("n"), hourly("cost_nano")), (6, total));

    // 队列满时只剩合起来的用量，钱照样要加上：1000×3 + 100×15 = 4500。
    let mut lost = parse(record(HOUR as u64, "by-hand", &[], &plugins), &secrets, &rules);
    lost.detail_lost = 7;
    lost.tries.clear();
    lost.usage = Usage { input: 1000, output: 100, ..Usage::default() };
    lost.usage_state = UsageState::Partial;
    save(&lost);
    assert_eq!((hourly("n_estimated"), hourly("n"), hourly("cost_nano")), (7, 13, total + 4_500_000));
    // 同一小时同一格只有一行，换了小时另起一行。
    let cells = "SELECT n FROM ft_cost_hourly WHERE model = 'by-hand' ORDER BY hour";
    assert_eq!(db.rows(cells, &[], |r| r.int(0)).expect("cells"), [5, 7]);

    // 中转的写法按官方名计价：claude-sonnet-4-6 也是 3/15/0.3。
    let mut relay = record(11, "[官转]claude-sonnet-4-6", samples[0].0, &plugins);
    relay.tries[0].official = Some("claude-sonnet-4-6".into());
    save(&parse(relay, &secrets, &rules));
    let last = "SELECT cost_nano FROM ft_cost ORDER BY time_ms DESC LIMIT 1";
    assert_eq!(db.int(last, &[]).expect("relay"), 2_670_000);

    drop(db);

    // 从写进日志库到接口读出来：账单各行加起来就是那个请求的钱，按小时、模型、渠道汇总也都等于各请求之和。
    let table: Value = serde_json::from_str(include_str!("../assets/prices.json")).expect("prices");
    let long = |(name, entry): (&String, &Value)| Some((name.clone(), entry["more"][0]["over"].as_u64()?));
    let (long, over) = table["models"].as_object().expect("models").iter().find_map(long).expect("over");
    let event = format!(
        r#"{{"choices":[{{"finish_reason":"stop"}}],"usage":{{"prompt_tokens":{},"completion_tokens":7,
        "prompt_tokens_details":{{"cached_tokens":333}}}}}}"#,
        over + 1
    );
    let event: &'static str = event.leak();
    let mut records: Vec<_> =
        (0..).zip(samples).map(|(n, (events, _))| record(n, "by-hand", events, &plugins)).collect();
    records.push(record(4, &long, &[event], &plugins));
    records.push(record(5, "nobody-knows-this", samples[0].0, &plugins));
    // 1500 + 500 + 2500 皮美元，各行分别取整会多出一纳美元。
    let tiny = r#"{"choices":[{"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1,
        "prompt_tokens_details":{"cached_tokens":1}}}"#;
    records.push(record(6, "tiny", &[tiny], &plugins));
    // 换过两次渠道：第一次失败不计费，第二次计了费，第三次成功。
    let mut moved = record(7, "by-hand", samples[0].0, &plugins);
    let last = moved.tries.remove(0);
    moved.tries.push(Try { channel_id: 3, status: 500, events: Vec::new(), ..last.clone() });
    moved.tries.push(Try { seq: 2, channel_id: 2, ..last.clone() });
    moved.tries.push(Try { seq: 3, ..last });
    records.push(moved);
    let store = Store::open(&dir, secrets.clone()).expect("store");
    store.configure(StorageConfig::default(), rules, plugins.clone());
    let count = records.len();
    let held = records.remove(4);
    let id = held.req.id;
    records.into_iter().for_each(|r| store.submit(r));
    // 写不进花费表的请求算作没有价格，不会悄悄少一笔；修好后清理时补算，下面的合计里就有它。
    let run = |sql: &'static str| store.write(move |tx| tx.exec(sql)).expect("sql");
    run("CREATE TRIGGER broken BEFORE INSERT ON ft_cost BEGIN SELECT RAISE(ABORT, 'broken'); END");
    store.submit(held);
    run("DROP TRIGGER broken");
    let missing = || {
        let total = store.read(|db| cost::since(db, &plugins, 0)).expect("since").expect("on");
        let one = store.read(|db| cost::of(db, &plugins, &[id])).expect("of")[&id];
        (total.unpriced, one.state)
    };
    assert_eq!(missing(), (2, CostState::Unpriced));
    // 花费插件自己的页面（按天那张表）也要说少了几个。
    let page = |store: &Store| {
        let page = store.read(|db| Ok(plugins.view("ft-cost", 5, 0, 0, db))).expect("read").expect("page");
        page["rows"].as_array().expect("rows").iter().map(|row| row[3].as_i64().expect("unpriced")).sum::<i64>()
    };
    assert_eq!(page(&store), 2);
    store.clean();
    let started = Instant::now();
    while missing() != (1, CostState::Ok) {
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", missing());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(page(&store), 1);
    store.close();

    // 补算出来的钱也要加到密钥的累计里，不然能超过上限。预算按现在的日期记，所以这个请求是现在的。
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock").as_millis() as i64;
    let late = dir.join("budget");
    std::fs::create_dir_all(&late).expect("dir");
    let store2 = Store::open(&late, secrets.clone()).expect("store");
    store2.configure(StorageConfig::default(), HeaderRules::from_feature(None).expect("rules"), plugins.clone());
    let run = |sql: &'static str| store2.write(move |tx| tx.exec(sql)).expect("sql");
    let used = || {
        let sql = "SELECT n, cost_nano, unpriced FROM ft_key_budget";
        store2.read(|db| db.rows(sql, &[], |r| (r.int(0), r.int(1), r.int(2)))).expect("budget")
    };
    run("CREATE TRIGGER broken BEFORE INSERT ON ft_cost BEGIN SELECT RAISE(ABORT, 'broken'); END");
    store2.submit(record((now - 1_800_000_000_000) as u64, "by-hand", samples[0].0, &plugins));
    run("DROP TRIGGER broken");
    assert_eq!(used(), [(1, 0, 1)]);
    store2.clean();
    let started = Instant::now();
    while used() != [(1, samples[0].1, 0)] {
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", used());
        std::thread::sleep(Duration::from_millis(5));
    }
    store2.close();

    let nano = |usd: f64| (usd * 1e9).round() as i64;
    let page = RequestFilter { limit: 100, ..RequestFilter::default() };
    let mut items = store.list(&page).expect("list");
    store.read(|db| cost::fill(db, &plugins, &mut items)).expect("fill");
    assert_eq!(items.len(), count);
    let mut spent = 0;
    let mut notes = String::new();
    for item in &items {
        let bill = store.read(|db| cost::bill(db, &plugins, item.id)).expect("bill");
        let lines = bill.iter().flat_map(|one| one["lines"].as_array().expect("lines"));
        let sum: i64 = lines.map(|line| nano(line["usd"].as_f64().expect("usd"))).sum();
        assert_eq!(sum, nano(item.cost_usd.unwrap_or_default()), "{bill:?}");
        assert_eq!(item.cost_usd.is_none(), item.cost_state == CostState::Unpriced, "{item:?}");
        spent += sum;
        bill.iter().for_each(|one| notes.push_str(one["note"].as_str().expect("note")));
    }
    assert_eq!(items.iter().filter(|r| r.cost_state == CostState::Unpriced).count(), 1);
    assert_eq!((nano(items[0].cost_usd.expect("moved")), nano(items[1].cost_usd.expect("tiny"))), (5_340_000, 5));
    assert!(notes.contains("长上下文价、事后补算（"), "{notes}");
    // 两个写法归到同一个名字，并成一行。
    let rename = |key: String| if key == "tiny" { "by-hand".to_owned() } else { key };
    for by in [UsageBy::Hour, UsageBy::Model, UsageBy::Upstream, UsageBy::Client] {
        let range = (items[0].time_ms - HOUR, items[0].time_ms);
        let mut rows = store.usage(by, range, &rename).expect("usage");
        store.read(|db| cost::usage(db, &plugins, by, range, &rename, &mut rows)).expect("cost");
        assert_eq!(rows.iter().map(|r| r.requests).sum::<u64>(), count as u64, "{by:?}");
        let sum: i64 = rows.iter().map(|r| nano(r.cost_usd.unwrap_or_default())).sum();
        assert_eq!((sum, rows.iter().filter_map(|r| r.unpriced).sum::<u64>()), (spent, 1), "{by:?}");
    }
    // 关掉插件就没有花费，不是 0，也不出错。
    let off = load(&FeatureConfig { enabled: Some(false), ..feature });
    store.read(|db| cost::fill(db, &off, &mut items)).expect("off");
    assert!(items.iter().all(|r| r.cost_usd.is_none() && r.cost_state == CostState::Off));

    drop(store);
    names_fold_to_the_priced_model(&dir.join("gateway"));
    only_believable_prices_are_used(&dir.join("saved"), &base, &site);
    std::fs::remove_dir_all(&dir).expect("clean");
}
