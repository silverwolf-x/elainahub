//! 四种协议的真实用量形状，从记录一路走到金额，和手算的一致。算错的钱没人看得出来。
#![cfg(feature = "ft-cost")]
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use elaina_plugin::outcome;
use elainahub::Gateway;
use elainahub::config::FeatureConfig;
use elainahub::parse::{Parsed, parse};
use elainahub::plugins::Plugins;
use elainahub::redact::HeaderRules;
use elainahub::secrets::Secrets;
use elainahub::sqlite::{Db, DbError};
use elainahub::types::{Protocol, ReqFacts, RequestRecord, RequestState, Transport, Try, Usage, UsageState};
use elainahub::upstream::http_client;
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

/// 归错了就按别人的价收钱。走真实的网关：渠道列出这些写法，看 `/api/state` 归到谁。
fn names_fold_to_the_priced_model(dir: &Path) {
    let folded = [
        ("deepseek-v4-flash", "deepseek-flash"),
        ("DeepSeek-V4.1-Flash", "deepseek-flash"),
        ("deepseek-ai/DeepSeek-Flash", "deepseek-flash"),
        ("[官转]claude-sonnet-4-5", "claude-sonnet-4-5"),
        ("claude-opus-4-5-20251101-thinking", "claude-opus-4-5"),
        ("openai/gpt-5.2-2025-12-11", "gpt-5.2"),
        // 单独的型号，价格不同，不能并。
        ("qwen3-next-80b-a3b-thinking", "qwen3-next-80b-a3b-thinking"),
        // 价表里没有，不能猜。
        ("gemini-3-pro-preview", ""),
    ];
    std::fs::create_dir_all(dir).expect("dir");
    // 代理连不上，下载不到新价表，只用内嵌的那份。
    std::fs::write(dir.join("config.toml"), "[server]\nproxy = \"http://127.0.0.1:9\"\n").expect("config");
    let gateway = Gateway::start(dir.to_path_buf(), Some("127.0.0.1:0".into())).expect("start");
    let url = gateway.url();
    let (base, token) = url.split_once("/#t=").expect("url");
    let rt = Runtime::new().expect("runtime");
    let ask = |method: &str, path: &str, body: String| -> Value {
        let request = Request::builder().method(method).uri(format!("{base}{path}")).header("x-elaina-admin", token);
        let request = request.body(Bytes::from(body).into()).expect("request");
        rt.block_on(async {
            let response = http_client().request(request).await.expect("send");
            let status = response.status();
            let body = response.into_body().collect().await.expect("read").to_bytes();
            assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body));
            serde_json::from_slice(&body).expect("json")
        })
    };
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
    println!("{got:#?}");
    // 接口里的名字已经去掉厂商路径。
    let want = folded.map(|(sent, official)| (sent.rsplit('/').next().unwrap_or(sent), official));
    assert_eq!(got, BTreeMap::from(want));
    gateway.shutdown();
}

#[test]
fn cost_of_every_protocol_matches_hand_arithmetic() {
    let secrets = Secrets::new().map(Arc::new).expect("secrets");
    let rules = HeaderRules::from_feature(None).expect("rules");
    let settings = json!({"prices": {"by-hand": "3/15/0.3/3.75/6"}}).as_object().expect("object").clone();
    let feature = FeatureConfig { enabled: Some(true), settings, ..FeatureConfig::default() };
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cost-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let plugins = Plugins::load(&dir, &BTreeMap::from([("ft-cost".to_owned(), feature)]));
    plugins.attach(secrets.clone());
    let db = Db::open(&dir.join("test.db"), false).expect("db");
    assert!(plugins.migrate(&db).is_empty());
    let save = |parsed: &Parsed| {
        let errors = db.transaction(|tx| Ok(plugins.record(parsed, tx))).expect("transaction");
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
        assert!(plugins.record(&again, tx).is_empty());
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

    // 中转的写法按官方名计价：claude-sonnet-4-5 也是 3/15/0.3。
    let mut relay = record(11, "[官转]claude-sonnet-4-5", samples[0].0, &plugins);
    relay.tries[0].official = Some("claude-sonnet-4-5".into());
    save(&parse(relay, &secrets, &rules));
    let last = "SELECT cost_nano FROM ft_cost ORDER BY time_ms DESC LIMIT 1";
    assert_eq!(db.int(last, &[]).expect("relay"), 2_670_000);

    drop(db);
    names_fold_to_the_priced_model(&dir.join("gateway"));
    std::fs::remove_dir_all(&dir).expect("clean");
}
