//! 四种协议的真实用量形状，从记录一路走到金额，和手算的一致。算错的钱没人看得出来。
#![cfg(feature = "ft-cost")]
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use elaina_plugin::outcome;
use elainahub::config::FeatureConfig;
use elainahub::parse::{Parsed, parse};
use elainahub::plugins::Plugins;
use elainahub::redact::HeaderRules;
use elainahub::secrets::Secrets;
use elainahub::sqlite::{Db, DbError};
use elainahub::types::{Protocol, ReqFacts, RequestRecord, RequestState, Transport, Try, Usage, UsageState};
use hyper::HeaderMap;
use serde_json::json;

const HOUR: i64 = 3_600_000;

fn record(n: u64, model: &str, permille: u32, events: &[&'static str], plugins: &Arc<Plugins>) -> RequestRecord {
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
        price_permille: permille,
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
    let samples: [(u32, &[&'static str], i64); 4] = [
        // 600×3 + 400×0.3 + 50×15 = 2670
        (
            1000,
            &[r#"{"choices":[{"finish_reason":"stop"}],"usage":{"prompt_tokens":1000,"completion_tokens":50,
                "prompt_tokens_details":{"cached_tokens":400},"completion_tokens_details":{"reasoning_tokens":20}}}"#],
            2_670_000,
        ),
        // 500×3 + 1500×0.3 + 100×15 = 3450
        (
            1000,
            &[r#"{"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":2000,
                "input_tokens_details":{"cached_tokens":1500},"output_tokens":100,
                "output_tokens_details":{"reasoning_tokens":40}}}}"#],
            3_450_000,
        ),
        // (10×3 + 2000×0.3 + 200×3.75 + 100×6 + 200×15) × 1.5 = 7470
        (
            1500,
            &[
                r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":2000,
                "cache_creation_input_tokens":300,"cache_creation":{"ephemeral_5m_input_tokens":200,
                "ephemeral_1h_input_tokens":100},"output_tokens":1}}}"#,
                r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":200}}"#,
            ],
            7_470_000,
        ),
        // 1000×3 + 200×0.3 + (80+20)×15 = 4560
        (
            1000,
            &[r#"{"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":1200,
                "cachedContentTokenCount":200,"candidatesTokenCount":80,"thoughtsTokenCount":20}}"#],
            4_560_000,
        ),
    ];
    for (n, (permille, events, _)) in (0..).zip(samples) {
        save(&parse(record(n, "by-hand", permille, events, &plugins), &secrets, &rules));
    }
    let costs = db.rows("SELECT cost_nano FROM ft_cost ORDER BY time_ms", &[], |r| r.int(0)).expect("costs");
    assert_eq!(costs, samples.map(|(_, _, nano)| nano));
    let hourly = |column: &str| db.int(&format!("SELECT sum({column}) FROM ft_cost_hourly"), &[]).expect("hourly");
    let total: i64 = costs.iter().sum();
    assert_eq!((hourly("n"), hourly("cost_nano")), (4, total));

    // 查不到价是未知，不是 0。
    save(&parse(record(9, "nobody-knows-this", 1000, samples[0].1, &plugins), &secrets, &rules));
    assert_eq!(db.int("SELECT count(*) FROM ft_cost WHERE cost_nano IS NULL", &[]).expect("null"), 1);
    assert_eq!((hourly("n_unpriced"), hourly("cost_nano")), (1, total));

    // 一批没提交成会整批回滚，再写一次。明细和汇总都只能算一次：又是 2670。
    let again = parse(record(10, "by-hand", 1000, samples[0].1, &plugins), &secrets, &rules);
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
    let mut lost = parse(record(HOUR as u64, "by-hand", 1000, &[], &plugins), &secrets, &rules);
    lost.detail_lost = 7;
    lost.tries.clear();
    lost.usage = Usage { input: 1000, output: 100, ..Usage::default() };
    lost.usage_state = UsageState::Partial;
    save(&lost);
    assert_eq!((hourly("n_estimated"), hourly("n"), hourly("cost_nano")), (7, 13, total + 4_500_000));
    // 同一小时同一格只有一行，换了小时另起一行。
    let cells = "SELECT n FROM ft_cost_hourly WHERE model = 'by-hand' ORDER BY hour";
    assert_eq!(db.rows(cells, &[], |r| r.int(0)).expect("cells"), [5, 7]);

    drop(db);
    std::fs::remove_dir_all(&dir).expect("clean");
}
