//! 后台跑的 Gemini Interactions 任务：创建时只有编号，客户端查到结束时，用量和费用补回创建它的那条请求。
use std::convert::Infallible;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener as BlockingListener;
use std::time::{Duration, Instant};

use bytes::Bytes;
use elainahub::Gateway;
use elainahub::forward::upstream::{HttpClient, http_client};
use http_body_util::BodyExt;
use hyper::body::{Body, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;

const LONG: &str = "gemini-3.1-pro-preview";
const START: &str = "event: interaction.created\ndata: {\"interaction\":{\"id\":\"late\",\"usage\":{\"total_input_tokens\":100}}}\n\n";
const END: &str = "event: interaction.completed\ndata: {\"interaction\":{\"id\":\"late\"}}\n\n";
const RESULT: &str = "event: interaction.completed\ndata: {\"interaction\":{\"id\":\"late\",\"service_tier\":\"priority\",\"usage\":{\"total_input_tokens\":210000,\"total_output_tokens\":10}}}\n\n";

/// 让查询拿到终态后，创建流仍然超过 700ms 才入库。
struct Reply {
    first: Option<Bytes>,
    delay: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

impl Body for Reply {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>)
        -> std::task::Poll<Option<Result<Frame<Bytes>, Infallible>>>
    {
        use std::task::Poll;
        if let Some(bytes) = self.first.take() {
            return Poll::Ready(Some(Ok(Frame::data(bytes))));
        }
        if let Some(delay) = &mut self.delay {
            std::task::ready!(delay.as_mut().poll(cx));
            self.delay = None;
            return Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(END.as_bytes())))));
        }
        Poll::Ready(None)
    }
}

/// 内嵌价表里的价：每百万 token 输入 0.3、缓存读 0.03、输出 2.5 美元。
const MODEL: &str = "gemini-3.5-flash-lite";
/// 只用来放一个失败的后台任务，价格不用手算。
const FAILED: &str = "gemini-3.5-flash";
/// 后台任务的创建回复：只有编号，没有用量。
const CREATED_ONE: &str =
    r#"{"id":"int_one","status":"in_progress","model":"gemini-3.5-flash-lite"}"#;
const CREATED_TWO: &str = r#"{"id":"int_two","status":"in_progress","model":"gemini-3.5-flash"}"#;
/// 查到时已经跑完，带用量：输入 1200 含缓存 200，输出 50 加思考 10。
const DONE_ONE: &str = r#"{"id":"int_one","status":"completed","model":"gemini-3.5-flash-lite",
    "usage":{"total_input_tokens":1200,"total_cached_tokens":200,"total_output_tokens":50,"total_thought_tokens":10}}"#;
/// 失败的任务没有用量，费用只能仍是未知。
const FAILED_TWO: &str = r#"{"id":"int_two","status":"failed","model":"gemini-3.5-flash"}"#;

/// 1000×0.3 + 200×0.03 + (50+10)×2.5 = 456，单位是每百万美元的价折成的美元。
const COST: f64 = 0.000456;

fn gzip(text: &str) -> Vec<u8> {
    let mut all = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    all.write_all(text.as_bytes()).expect("gzip");
    all.finish().expect("gzip")
}

/// 假装是下载价表的网站：回一份没有模型的表，网关只拒收这一份，继续用内嵌的价，金额才能手算。
fn dead_prices() -> String {
    let listener = BlockingListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let body = gzip("{}");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            {
                let lines = BufReader::new(&stream).lines().map_while(Result::ok);
                lines.take_while(|line| !line.is_empty()).for_each(drop);
            }
            let head = "HTTP/1.1 200 OK\r\ncontent-encoding: gzip\r\nconnection: close\r\ncontent-length: ";
            write!(stream, "{head}{}\r\n\r\n", body.len()).expect("head");
            stream.write_all(&body).expect("write");
        }
    });
    base
}

/// 假上游：创建时只给编号，查询时给结束的交互。
async fn upstream(listener: TcpListener) {
    loop {
        let (stream, _) = listener.accept().await.expect("accept");
        tokio::spawn(async move {
            let service = service_fn(|request: Request<Incoming>| async move {
                let (parts, body) = request.into_parts();
                let body = body.collect().await.expect("body").to_bytes();
                let path = parts.uri.path().to_owned();
                let reply = match (parts.method.as_str(), path.as_str()) {
                    ("POST", "/v1beta/interactions") if body.windows(LONG.len()).any(|w| w == LONG.as_bytes()) => START,
                    ("GET", "/v1beta/interactions/late") => RESULT,
                    ("GET", "/v1beta/interactions/int_two") if parts.headers.contains_key("x-wrong-id") => DONE_ONE,
                    ("POST", "/v1beta/interactions") if body.windows(MODEL.len()).any(|w| w == MODEL.as_bytes()) => CREATED_ONE,
                    ("POST", "/v1beta/interactions") => CREATED_TWO,
                    ("GET", "/v1beta/interactions/int_one") => DONE_ONE,
                    ("GET", "/v1beta/interactions/int_two") => FAILED_TWO,
                    _ => r#"{"error":"unknown"}"#,
                };
                let mut response = Response::new(Reply {
                    first: Some(Bytes::from(reply)),
                    delay: (reply == START).then(|| Box::pin(tokio::time::sleep(Duration::from_millis(1200)))),
                });
                *response.status_mut() = StatusCode::OK;
                let mime = if reply.starts_with("event:") { "text/event-stream" } else { "application/json" };
                response.headers_mut().insert("content-type", mime.parse().expect("header"));
                Ok::<_, Infallible>(response)
            });
            // 客户端连接关掉就算了。
            let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
        });
    }
}

fn channel(base: String) -> Value {
    json!({
        "name": "interactions",
        "base_url": base,
        "key": "sk-upstream-good",
        "discovery": {
            "base_url": base, "vendor": "other", "models": [MODEL, FAILED, LONG], "quota": [],
            "latency_ms": null, "checked_at_ms": 0,
            "endpoints": [{"protocol": "gemini", "status": "yes", "prefix": base, "reason": {"key": "detect.manual", "args": {}}}]
        }
    })
}

/// 顺着几层字段读下去。
fn pick<'a>(value: &'a Value, at: &[&str]) -> &'a Value {
    at.iter().fold(value, |one, field| &one[*field])
}

struct Api {
    rt: Runtime,
    client: HttpClient,
}

impl Api {
    fn send(&self, method: &str, url: &str, headers: &[(&str, &str)], body: String) -> (u16, Bytes) {
        let mut request = Request::builder().method(method).uri(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Bytes::from(body).into()).expect("request");
        self.rt.block_on(async {
            let response = self.client.request(request).await.expect("send");
            let status = response.status().as_u16();
            (status, response.into_body().collect().await.expect("read").to_bytes())
        })
    }

    fn admin(&self, gateway: &Gateway, method: &str, path: &str, body: Value) -> Value {
        let url = gateway.url();
        let (base, token) = url.split_once("/#t=").expect("url");
        let (status, bytes) = self.send(
            method,
            &format!("{base}{path}"),
            &[("host", base.trim_start_matches("http://")), ("x-elaina-admin", token)],
            body.to_string(),
        );
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&bytes));
        serde_json::from_slice(&bytes).expect("json")
    }

    /// 等到写进库的客户端请求有 `n` 条。写盘在另一个线程上，补账也在另一个任务里。
    fn at_least(&self, gateway: &Gateway, n: usize) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let items = self.admin(gateway, "GET", "/api/requests?origin=client", json!(null))["items"]
                .as_array()
                .expect("items")
                .clone();
            if items.len() >= n || Instant::now() > deadline {
                return items;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn cost_of_a_finished_background_task_goes_back_to_the_request_that_created_it() {
    let api = Api { rt: Runtime::new().expect("runtime"), client: http_client() };
    let listener = api.rt.block_on(TcpListener::bind("127.0.0.1:0")).expect("bind");
    let mock = format!("http://{}", listener.local_addr().expect("addr"));
    api.rt.spawn(upstream(listener));
    let site = dead_prices();
    // SAFETY: CI 让每个测试各占一个进程，这时还没有别的线程读环境变量。
    unsafe { std::env::set_var("ELAINAHUB_TEST_ENDPOINT", &site) };
    let dir = super::tmp().join(format!("interactions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let gateway = Gateway::start(dir.clone(), Some("127.0.0.1:0".into())).expect("start");
    let made = api.admin(&gateway, "POST", "/api/upstreams", channel(format!("{mock}/v1")));
    assert!(made["id"].as_u64().is_some(), "{made}");
    let key = api.admin(&gateway, "GET", "/api/clients/default/key", json!(null))["key"]
        .as_str()
        .expect("key")
        .to_owned();
    let base = gateway.url().split_once("/#t=").expect("url").0.to_owned();
    let bearer = format!("Bearer {key}");
    let headers = [("authorization", bearer.as_str()), ("content-type", "application/json")];

    // 创建后台任务：回复里只有编号，费用是未知。
    let (status, created) = api.send(
        "POST",
        &format!("{base}/v1beta/interactions"),
        &headers,
        json!({"model": MODEL, "store": true}).to_string(),
    );
    assert_eq!((status, created.as_ref()), (200, CREATED_ONE.as_bytes()));
    let items = api.at_least(&gateway, 1);
    assert_eq!(items.len(), 1, "{items:?}");
    let create = items[0]["id"].clone();
    assert_eq!((&items[0]["model"], &items[0]["task_query"]), (&json!(MODEL), &json!(false)), "{items:?}");
    assert_eq!((&items[0]["cost_state"], &items[0]["cost_usd"]), (&json!("unknown"), &Value::Null), "{items:?}");

    // 两个查询同时到达，也只在创建它的那条请求上收一次。
    let (url, headers) = (format!("{base}/v1beta/interactions/int_one"), headers);
    let answers = std::thread::scope(|scope| {
        let ask = || api.send("GET", &url, &headers, String::new());
        let (left, right) = (scope.spawn(ask), scope.spawn(ask));
        [left.join().expect("query"), right.join().expect("query")]
    });
    for (status, answer) in &answers {
        assert_eq!((*status, answer.as_ref()), (200, DONE_ONE.as_bytes()));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let items = loop {
        let items = api.at_least(&gateway, 3);
        let settled = items.iter().any(|one| one["id"] == create && one["cost_state"] == json!("ok"));
        if items.len() >= 3 && settled || Instant::now() > deadline {
            break items;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(items.len(), 3, "{items:?}");
    let by = |task_query: bool| -> Vec<Value> {
        items.iter().filter(|one| one["task_query"] == json!(task_query)).cloned().collect()
    };
    let asked = by(true);
    assert_eq!(asked.len(), 2, "{items:?}");
    // 查询自己不计费，也不带用量。
    for one in &asked {
        assert_eq!((&one["cost_state"], &one["cost_usd"]), (&json!("ok"), &json!(0.0)), "{one}");
        assert_eq!((&one["usage"]["input"], &one["usage"]["output"]), (&json!(0), &json!(0)), "{one}");
    }
    // 用量和费用补到了创建它的那条请求上，查两次也只有一份。
    let created = by(false);
    let one = &created[0];
    assert_eq!(one["id"], create, "{one}");
    assert_eq!(one["cost_state"], json!("ok"), "{one}");
    assert!((one["cost_usd"].as_f64().expect("usd") - COST).abs() < 1e-12, "{one}");
    assert_eq!(one["usage"]["input"], json!(1000), "{one}");
    assert_eq!(one["usage"]["cache_read"], json!(200), "{one}");
    assert_eq!(one["usage"]["output"], json!(60), "{one}");
    assert_eq!(one["usage"]["reasoning"], json!(10), "{one}");

    // 看板的合计和小时汇总跟着一起变。
    let totals = api.admin(&gateway, "GET", "/api/requests/totals?origin=client", json!(null));
    assert_eq!(totals["count"], json!(3), "{totals}");
    assert_eq!(totals["usage"]["input"], json!(1000), "{totals}");
    assert_eq!(totals["usage"]["output"], json!(60), "{totals}");
    assert!((totals["cost_usd"].as_f64().expect("usd") - COST).abs() < 1e-12, "{totals}");
    let hourly = api.admin(&gateway, "GET", "/api/usage?by=hour", json!(null))["items"]
        .as_array()
        .expect("items")
        .clone();
    let sum = |at: &[&str]| hourly.iter().map(|one| pick(one, at).as_u64().expect("sum")).sum::<u64>();
    assert_eq!((sum(&["requests"]), sum(&["usage", "input"]), sum(&["usage", "output"])), (3, 1000, 60), "{hourly:?}");
    let usd: f64 = hourly.iter().map(|one| one["cost_usd"].as_f64().unwrap_or_default()).sum();
    assert!((usd - COST).abs() < 1e-12, "{hourly:?}");

    // 失败的任务没有用量，费用仍是未知；它的查询也不收钱。
    let (status, created) = api.send(
        "POST",
        &format!("{base}/v1beta/interactions"),
        &headers,
        json!({"model": FAILED, "store": true}).to_string(),
    );
    assert_eq!((status, created.as_ref()), (200, CREATED_TWO.as_bytes()));
    let (status, answer) = api.send("GET", &format!("{base}/v1beta/interactions/int_two"), &headers, String::new());
    assert_eq!((status, answer.as_ref()), (200, FAILED_TWO.as_bytes()));
    let items = api.at_least(&gateway, 5);
    assert_eq!(items.len(), 5, "{items:?}");
    let failed = items.iter().find(|one| one["model"] == json!(FAILED) && one["task_query"] == json!(false));
    let failed = failed.unwrap_or_else(|| panic!("{items:?}"));
    assert_eq!((&failed["cost_state"], &failed["cost_usd"]), (&json!("unknown"), &Value::Null), "{failed}");
    assert_eq!((&failed["usage"]["input"], &failed["usage"]["output"]), (&json!(0), &json!(0)), "{failed}");
    let totals = api.admin(&gateway, "GET", "/api/requests/totals?origin=client", json!(null));
    assert_eq!(totals["count"], json!(5), "{totals}");
    assert_eq!(totals["cost_counts"], json!({"ok": 4, "unknown": 1}), "{totals}");
    let wrong = [("authorization", bearer.as_str()), ("x-wrong-id", "1")];
    let (status, _) = api.send("GET", &format!("{base}/v1beta/interactions/int_two"), &wrong, String::new());
    assert_eq!(status, 502);

    // 创建和查询两次都故障，欠账只能保留终态那一份。解除故障后按实际 priority 长档补算。
    let db = elainahub::store::sqlite::Db::open(&dir.join("telemetry.db"), false).unwrap();
    db.busy_timeout(Duration::from_secs(3)).unwrap();
    db.exec("CREATE TRIGGER broken BEFORE INSERT ON ft_cost BEGIN SELECT RAISE(ABORT, 'broken'); END").unwrap();
    let request = Request::post(format!("{base}/v1beta/interactions"))
        .header("authorization", &bearer).header("content-type", "application/json")
        .body(Bytes::from(json!({"model":LONG,"store":true,"stream":true}).to_string()).into()).unwrap();
    let mut body = api.rt.block_on(async { api.client.request(request).await.unwrap().into_body() });
    let frame = api.rt.block_on(body.frame()).unwrap().unwrap().into_data().unwrap();
    assert!(String::from_utf8_lossy(&frame).contains("late"));
    let (status, answer) = api.send("GET", &format!("{base}/v1beta/interactions/late"), &headers, String::new());
    assert_eq!((status, answer.as_ref()), (200, RESULT.as_bytes()));
    api.rt.block_on(body.collect()).unwrap();
    let wait = |sql: &str, expected| {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let actual = db.int(sql, &[]).unwrap();
            if actual == expected { break }
            assert!(Instant::now() < deadline, "{sql}: {actual}");
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    wait("SELECT count(*) FROM attempt a JOIN attempt_cost_input i USING(request_id,seq)
        WHERE a.model_sent='gemini-3.1-pro-preview' AND a.in_uncached=210000 AND a.tier_reported='priority'
        AND a.usage_state=0 AND i.context=210000", 1);
    wait("SELECT count(*) FROM unbilled WHERE detail LIKE '%210000%' AND detail LIKE '%priority%'", 1);
    wait("SELECT count(*) FROM unbilled", 1);
    db.exec("DROP TRIGGER broken").unwrap();
    api.admin(&gateway, "POST", "/api/storage/clean", json!({}));
    wait("SELECT count(*) FROM unbilled", 0);
    // 210000 × 7.2 + 10 × 32.4，按纳美元存储。
    wait("SELECT count(*) FROM request WHERE in_uncached=210000 AND cost_nano=1512324000", 1);
    wait("SELECT sum(in_uncached) FROM usage_hourly", 211000);
    drop(db);
    gateway.shutdown();
}
