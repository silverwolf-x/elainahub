//! 丢数据的可能：保存到一半被强杀。顺带查账号导入和手机口令。
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use bytes::Bytes;
use elainahub::Gateway;
use elainahub::forward::upstream::http_client;
use http_body_util::BodyExt;
use hyper::Request;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

const CHILD: &str = "ELAINA_TEST_SAVE_LOOP";
/// 四组同时进行，各用各的目录，每组连续强杀五次。
const LANES: u64 = 4;
const KILLS: u64 = 5;

fn start(dir: &Path) -> Gateway {
    Gateway::start(dir.to_path_buf(), Some("127.0.0.1:0".into())).expect("start")
}

fn admin(rt: &Runtime, gateway: &Gateway, method: &str, path: &str, body: Value) -> Value {
    let url = gateway.url();
    let (base, token) = url.split_once("/#t=").expect("url");
    let request = Request::builder()
        .method(method)
        .uri(format!("{base}{path}"))
        .header("x-elaina-admin", token)
        .body(Bytes::from(body.to_string()).into())
        .expect("request");
    rt.block_on(async {
        let response = http_client().request(request).await.expect("send");
        let status = response.status().as_u16();
        let body = response.into_body().collect().await.expect("read").to_bytes();
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body));
        serde_json::from_slice(&body).expect("json")
    })
}

fn discovery() -> Value {
    json!({
        "base_url": "http://127.0.0.1:9", "vendor": "other", "models": ["m"], "quota": [], "hidden_tokens": null,
        "latency_ms": null, "checked_at_ms": 5,
        "endpoints": [{"protocol": "chat", "status": "yes", "prefix": "http://127.0.0.1:9/v1", "reason": {"key": "detect.manual"}}]
    })
}

/// 建两个渠道，各一把密钥。返回它们的编号。
fn seed(rt: &Runtime, gateway: &Gateway) -> [u64; 2] {
    [("甲", "sk-old-a"), ("乙", "sk-old-b")].map(|(name, key)| {
        let fields = json!({"name": name, "base_url": "http://127.0.0.1:9/v1", "keys": key,
            "discovery": discovery()});
        admin(rt, gateway, "POST", "/api/upstreams", fields)["id"].as_u64().expect("id")
    })
}

/// 子进程存上第一次之后写这个文件，父进程看到了才开始数时间。
fn saving(dir: &Path) -> PathBuf {
    dir.with_extension("saving")
}

/// 名称、别名和密钥里写同一个数，重启后三个必须仍是同一个数。
fn save_forever(dir: &Path) {
    let (rt, gateway) = (Runtime::new().expect("runtime"), start(dir));
    let state = admin(&rt, &gateway, "GET", "/api/state", json!({}));
    let channel = format!("/upstream/{}", state["channels"][1]["id"]);
    let secret = format!("{channel}/account/{}/secret", state["channels"][1]["accounts"][0]["id"]);
    let mut revision = state["revision"].clone();
    for n in 0..=9999 {
        let name = format!("n{n:04}");
        let set = json!({
            format!("{channel}/name"): name, format!("{channel}/aliases"): {"a": name}, &secret: format!("sk-crash-{n:04}")
        });
        let saved = admin(&rt, &gateway, "PATCH", "/api/config", json!({"revision": revision, "set": set}));
        revision = saved["revision"].clone();
        if n == 0 {
            std::fs::write(saving(dir), "").expect("write");
        }
    }
}

#[test]
fn survive_kills_while_saving() {
    if let Some(dir) = std::env::var_os(CHILD) {
        return save_forever(Path::new(&dir));
    }
    let rt = Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("elainahub-config-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let gateway = start(&dir);
    let [first, _] = seed(&rt, &gateway);
    // 团队里两个人的账号编号相同，一起导入不能只剩一个。
    let files = ["a@x.test", "b@x.test"].map(|who| {
        json!({"type": "codex", "access_token": format!("at-{who}"), "refresh_token": format!("rt-{who}"),
            "account_id": "team", "email": who, "expired": "2099-01-01T00:00:00Z"})
        .to_string()
    });
    let done = admin(&rt, &gateway, "POST", &format!("/api/upstreams/{first}/import"), json!({ "content": files }));
    assert_eq!(done["added"].as_array().map(Vec::len), Some(2), "{done}");
    // 换掉手机口令，用旧口令开着的事件流要马上结束。
    let phone = admin(&rt, &gateway, "POST", "/api/phone", json!({}));
    let url = gateway.url();
    let (base, _) = url.split_once("/#t=").expect("url");
    let request = Request::builder()
        .uri(format!("{base}/api/live"))
        .header("x-elaina-admin", phone["key"].as_str().expect("key"))
        .body(Bytes::new().into())
        .expect("request");
    let stream = rt.block_on(http_client().request(request)).expect("send");
    assert_eq!(stream.status().as_u16(), 200);
    admin(&rt, &gateway, "POST", "/api/phone", json!({}));
    let rest =
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), stream.into_body().collect()).await });
    let rest = rest.expect("旧口令的事件流没有结束").expect("read").to_bytes();
    assert!(String::from_utf8_lossy(&rest).contains("event: revoked"));
    gateway.shutdown();

    std::thread::scope(|scope| {
        for lane in 0..LANES {
            let dir = dir.join(format!("lane{lane}"));
            scope.spawn(move || kill_while_saving(lane, &dir));
        }
    });
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

fn kill_while_saving(lane: u64, dir: &Path) {
    let rt = Runtime::new().expect("runtime");
    std::fs::create_dir_all(dir).expect("dir");
    let gateway = start(dir);
    seed(&rt, &gateway);
    gateway.shutdown();
    for kill in (0..KILLS).map(|k| k * LANES + lane) {
        let mut child = Command::new(std::env::current_exe().expect("exe"))
            .args(["--exact", "config::survive_kills_while_saving"])
            .env(CHILD, dir)
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn");
        let began = Instant::now();
        while !saving(dir).exists() {
            assert!(began.elapsed() < Duration::from_secs(30), "第 {kill} 次：子进程 30 秒都没存上");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(kill * 37 % 150));
        child.kill().expect("kill");
        child.wait().expect("wait");
        std::fs::remove_file(saving(dir)).expect("remove");
        let gateway = start(dir);
        let state = admin(&rt, &gateway, "GET", "/api/state", json!({}));
        // 连不上那个假上游只是提示。
        let problems = state["banners"].as_array().expect("banners").iter().filter(|b| b["level"] != "info");
        assert_eq!(problems.collect::<Vec<_>>(), Vec::<&Value>::new(), "第 {kill} 次强杀");
        let channel = &state["channels"][1];
        let name = channel["name"].as_str().expect("name");
        assert_ne!(name, "乙", "第 {kill} 次：存好的又丢了");
        assert_eq!(channel["aliases"]["a"], name);
        assert_eq!(channel["accounts"][0]["key_tail"], name[1..]);
        assert_eq!(channel["accounts"][0]["status"]["state"], "ready");
        gateway.shutdown();
    }
}
