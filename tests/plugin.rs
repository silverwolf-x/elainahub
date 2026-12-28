//! 同一份样例插件，编成 DLL 和编译进主程序，走完全部钩子，结果逐一相同。
#![cfg(feature = "sample")]
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use bytes::Bytes;
use elaina_plugin::{Candidate, event, outcome};
use elainahub::config::FeatureConfig;
use elainahub::parse::parse;
use elainahub::plugins::{Ended, Opening, Plugins};
use elainahub::redact::HeaderRules;
use elainahub::secrets::Secrets;
use elainahub::sqlite::Db;
use elainahub::types::{AttemptState, PluginView, Protocol, ReqFacts, RequestRecord, RequestState, Transport, Try};
use hyper::HeaderMap;
use serde_json::json;

const SECRET: &str = "sk-plugin-must-not-see";

fn build_dll() -> PathBuf {
    let status = Command::new(env!("CARGO"))
        // 依赖的特性和测试构建配齐，编好的依赖直接用，不再另编一套。
        .args(["rustc", "-p", "sample", "--features", "dll,elaina-plugin/clock,serde_json/raw_value"])
        .args(["--crate-type", "cdylib", "--verbose"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .expect("cargo");
    assert!(status.success());
    Path::new(env!("CARGO_TARGET_TMPDIR")).parent().expect("target").join("debug/sample.dll")
}

fn headers(all: &[(&'static str, &str)]) -> HeaderMap {
    all.iter().map(|(name, value)| (name.parse().expect("name"), value.parse().expect("value"))).collect()
}

fn request(id: u64, extra: &[(&'static str, &str)]) -> RequestState {
    let mut all = vec![("authorization", SECRET), ("x-sample-session", "s1"), ("user-agent", "test")];
    all.extend(extra);
    RequestState {
        id,
        client: "default".into(),
        protocol: Protocol::Messages,
        operation: 0,
        agent: 0,
        class: 0,
        path: "/messages".into(),
        model: "asked".into(),
        facts: ReqFacts::default(),
        stream: true,
        complete: true,
        body_bytes: 2,
        headers: headers(&all),
        login: 0,
        models: Vec::new(),
    }
}

fn settings(plugins: &Plugins, form: &str, panic: &str) -> BTreeMap<String, FeatureConfig> {
    let mut feature = FeatureConfig { source: form.into(), ..FeatureConfig::default() };
    feature.settings = json!({"rename": {"asked": "used"}, "avoid": [7], "retry_empty": true, "panic": panic})
        .as_object()
        .expect("object")
        .clone();
    let sha256 = page(plugins).sha256;
    plugins.approve("sample", Some(&sha256), &mut feature).expect("approve");
    BTreeMap::from([("sample".into(), feature)])
}

fn page(plugins: &Plugins) -> PluginView {
    plugins.views().into_iter().find(|v| v.id == "sample").expect("listed")
}

fn run(form: &str, dll: &Path, secrets: &Arc<Secrets>) -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("plugin-{form}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("plugins")).expect("dir");
    if form == "dll" {
        std::fs::copy(dll, dir.join("plugins/sample.dll")).expect("copy");
    }
    let seen = walk(form, &dir, secrets);
    assert!(!dir.join("plugins/.running").exists(), "正常退出没有删掉标记");
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        eprintln!("加载过的副本要等进程退出才能删：{e}");
    }
    seen
}

/// 走一遍全部钩子，把看得到的结果都写下来。
fn walk(form: &str, dir: &Path, secrets: &Arc<Secrets>) -> String {
    let mut seen = String::new();
    let chosen =
        BTreeMap::from([("sample".to_owned(), FeatureConfig { source: form.into(), ..FeatureConfig::default() })]);
    let plugins = Plugins::load(dir, &chosen);
    plugins.attach(secrets.clone());
    assert!(!page(&plugins).enabled, "没有启用就在运行");
    let plugins = plugins.rebuild(&settings(&plugins, form, "none"));
    let info = page(&plugins);
    assert_eq!((info.form.as_str(), info.stopped.as_str()), (if form == "dll" { "dll" } else { "builtin" }, ""));

    let mut req = request(1 << 20, &[]);
    assert!(plugins.request(&mut req, &|_| true).is_none());
    writeln!(seen, "{} {:016x}", req.model, req.facts.session).expect("write");
    let reply = plugins.request(&mut request(2 << 20, &[("x-sample-reply", "pong")]), &|_| true);
    writeln!(seen, "{reply:?}").expect("write");

    let candidate = |account, inflight| Candidate {
        channel: 1,
        account,
        weight: 1,
        used_permille: u16::MAX,
        inflight,
        reset_at_ms: 0,
    };
    writeln!(seen, "{:?}", plugins.pick(&req, &[candidate(7, 0), candidate(8, 2), candidate(9, 1)])).expect("write");

    let attempt =
        AttemptState { req: &req, seq: 1, protocol: Protocol::Messages, channel: 1, account: 8, model: "used" };
    let mut outgoing = headers(&[("x-sample-session", "s1"), ("user-agent", "test")]);
    plugins.outbound(&attempt, &mut outgoing).expect("outbound");
    writeln!(seen, "{outgoing:?}").expect("write");
    plugins.head(&attempt, 200, &headers(&[("request-id", "r1")]), false).expect("head");
    let ended = Ended { outcome: outcome::EMPTY, rule: 0, status: 200, committed: false, duration_ms: 5 };
    let again = plugins.end(&attempt, &ended).expect("end");
    let late = plugins.end(&attempt, &Ended { committed: true, ..ended }).expect("end");
    writeln!(seen, "{again} {late}").expect("write");

    let converter = plugins.converter(Protocol::Chat, Protocol::Chat).expect("converter");
    let opening = Opening {
        from: Protocol::Chat,
        to: Protocol::Chat,
        stream: true,
        req: &req,
        quirks: "{}",
        model: "used",
        body: br#"{"messages":[],"model":"asked"}"#,
    };
    let (body, mut conversion) = converter.open(&opening).expect("open");
    let mut chunks = vec![body];
    conversion.event(event::SSE, "delta", b"{\"n\":1}", &mut chunks).expect("event");
    conversion.event(event::END, "", b"", &mut chunks).expect("event");
    writeln!(seen, "{chunks:?} {:?}", conversion.losses()).expect("write");

    let mut record = RequestRecord::new(req.clone(), 1_700_000_000_000, plugins.clone());
    record.outcome = outcome::OK;
    record.status = 200;
    record.tries = [(1, 503), (2, 200)]
        .map(|(seq, status)| Try {
            seq,
            channel_id: 1,
            account_id: 8,
            channel: "c".into(),
            account: "a".into(),
            protocol: Protocol::Messages,
            transport: Transport::Sse,
            model_sent: "used".into(),
            official: None,
            status,
            duration_ms: 5,
            ttft_ms: Some(1),
            rule: 0,
            why: "tier",
            body_bytes: 2,
            req_headers: HeaderMap::new(),
            res_headers: HeaderMap::new(),
            events: vec![Bytes::new()],
            partial: false,
            turnstate_removed: false,
            losses: Vec::new(),
        })
        .into();
    let db = Db::open(&dir.join("test.db"), false).expect("db");
    // 旧库少一列，补上之后旧行还在。
    db.exec("CREATE TABLE ft_sample (time_ms INTEGER, request INTEGER, seq INTEGER, PRIMARY KEY (request, seq))")
        .and_then(|()| db.exec("INSERT INTO ft_sample VALUES (1700000000000, 1048576, 0)"))
        .expect("old table");
    assert!(plugins.migrate(&db).is_empty());
    let parsed = parse(record, secrets, &HeaderRules::from_feature(None).expect("rules"));
    let errors = db.transaction(|tx| Ok(plugins.record(&parsed, tx).errors)).expect("transaction");
    assert!(errors.is_empty(), "{errors:?}");
    for at in 0..2 {
        writeln!(seen, "{}", plugins.view("sample", at, 1 << 20, 0, &db).expect("view")).expect("write");
    }
    let mut stmt = db.prepare("SELECT * FROM ft_sample ORDER BY seq").expect("select");
    while stmt.step().expect("step") {
        let row: Vec<String> = (0..stmt.columns()).map(|at| format!("{:?}", stmt.column(at))).collect();
        writeln!(seen, "{}", row.join(" ")).expect("write");
    }
    drop(stmt);

    // 出错的钩子被跳过，第三次之后停用，原因看得到，再启用就恢复。
    let plugins = plugins.rebuild(&settings(&plugins, form, "pick"));
    for _ in 0..3 {
        assert!(plugins.pick(&req, &[candidate(7, 0)]).prefer.is_none());
    }
    writeln!(seen, "{}", page(&plugins).stopped).expect("write");
    let plugins = plugins.rebuild(&settings(&plugins, form, "none"));
    assert_eq!(page(&plugins).stopped, "");
    assert_eq!(plugins.pick(&req, &[candidate(8, 0)]).prefer, Some(0));

    assert_eq!(dir.join("plugins/.running").exists(), form == "dll");
    seen
}

#[test]
fn dll_and_builtin_behave_the_same() {
    let secrets = Arc::new(Secrets::new().expect("secrets"));
    let builtin = run("builtin", Path::new(""), &secrets);
    let dll = run("dll", &build_dll(), &secrets);
    assert_eq!(builtin, dll);
    for wanted in [
        "used ",
        "pong",
        "x-sample",
        "true false",
        r#"\"model\":\"used\""#,
        "event: delta",
        "内部错误：设置要求 pick 出错",
    ] {
        assert!(builtin.contains(wanted), "缺少 {wanted}：\n{builtin}");
    }
    assert!(!builtin.contains(SECRET));
    assert_eq!(builtin.lines().filter(|l| l.starts_with("Int(1700000000000)")).count(), 3, "{builtin}");
}
