use std::convert::Infallible;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use elainahub::Gateway;
use elainahub::upstream::{HttpClient, http_client};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;

const SSE: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"model\":\"real-model-20250101\",\"usage\":{\"input_tokens\":11,\"cache_read_input_tokens\":3,\"output_tokens\":1}}}\n\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n\n";

#[derive(Default)]
struct Seen {
    path: String,
    headers: String,
    body: String,
}

async fn upstream(seen: Arc<Mutex<Vec<Seen>>>, listener: TcpListener) {
    loop {
        let (stream, _) = listener.accept().await.expect("accept");
        let seen = seen.clone();
        tokio::spawn(async move {
            let service = service_fn(move |request: Request<Incoming>| {
                let seen = seen.clone();
                async move {
                    let (parts, body) = request.into_parts();
                    let body = body.collect().await.expect("body").to_bytes();
                    let path = parts.uri.path().to_owned();
                    let mut response = Response::new(Full::new(Bytes::from_static(b"busy")));
                    if parts.method != Method::POST {
                        return Ok::<_, Infallible>(response);
                    }
                    if path.starts_with("/bad/") {
                        *response.status_mut() = hyper::StatusCode::SERVICE_UNAVAILABLE;
                    } else {
                        *response.body_mut() = Full::new(Bytes::from_static(SSE.as_bytes()));
                        response.headers_mut().insert(
                            "content-type",
                            "text/event-stream".parse().expect("header"),
                        );
                    }
                    seen.lock().expect("lock").push(Seen {
                        path,
                        headers: format!("{:?}", parts.headers),
                        body: String::from_utf8_lossy(&body).into_owned(),
                    });
                    Ok(response)
                }
            });
            // The client may drop pooled connections at shutdown.
            let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
        });
    }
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
        let request = request.body(Full::new(Bytes::from(body))).expect("request");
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

    fn records(&self, gateway: &Gateway) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let value = self.admin(gateway, "GET", "/api/requests", json!(null));
            let items = value["items"].as_array().expect("items").clone();
            if !items.is_empty() || Instant::now() > deadline {
                return items;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn channel(base: String) -> Value {
    json!({
        "name": base.rsplit('/').nth(1).unwrap_or_default(),
        "base_url": base,
        "key": if base.contains("/bad") { "sk-upstream-bad" } else { "sk-upstream-good" },
        "discovery": {
            "base_url": base, "vendor": "other", "models": ["real-model"], "quota": [],
            "hidden_tokens": null, "latency_ms": null, "checked_at_ms": 0,
            "endpoints": [{"protocol": "messages", "status": "yes", "prefix": base, "reason": "test"}]
        }
    })
}

fn start(dir: &Path) -> Gateway {
    Gateway::start(dir.to_path_buf(), Some("127.0.0.1:0".into())).expect("start")
}

#[test]
fn failover_stream_usage_and_restart() {
    let api = Api { rt: Runtime::new().expect("runtime"), client: http_client() };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = api.rt.block_on(TcpListener::bind("127.0.0.1:0")).expect("bind");
    let mock = format!("http://{}", listener.local_addr().expect("addr"));
    api.rt.spawn(upstream(seen.clone(), listener));

    let dir = std::env::temp_dir().join(format!("elainahub-flow-{}", std::process::id()));
    let gateway = start(&dir);
    let first = api.admin(&gateway, "POST", "/api/channels", channel(format!("{mock}/bad/v1")));
    let second = api.admin(&gateway, "POST", "/api/channels", channel(format!("{mock}/good/v1")));
    for id in [&first["id"], &second["id"]] {
        let path = format!("/api/channels/{id}");
        api.admin(&gateway, "PATCH", &path, json!({"aliases": {"my-alias": "real-model"}}));
    }
    let key = api.admin(&gateway, "GET", "/api/state", json!(null))["client_key"]
        .as_str()
        .expect("key")
        .to_owned();

    let base = gateway.url().split_once("/#t=").expect("url").0.to_owned();
    let sent = r#"{"messages":[{"role":"user","content":"\"model\""}],"model":"my-alias","stream":true}"#;
    let (status, received) = api.send(
        "POST",
        &format!("{base}/v1/messages"),
        &[("x-api-key", &key), ("content-type", "application/json")],
        sent.to_owned(),
    );
    assert_eq!(status, 200);
    assert_eq!(received, Bytes::from_static(SSE.as_bytes()));
    {
        let seen = seen.lock().expect("lock");
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1].path, "/good/v1/messages");
        assert_eq!(seen[1].body, sent.replace("my-alias", "real-model"));
        assert!(seen[1].headers.contains("sk-upstream-good"));
        assert!(!seen.iter().any(|s| s.headers.contains(&key)));
    }

    let check = |items: Vec<Value>| {
        assert_eq!(items.len(), 1);
        let r = &items[0];
        assert_eq!(r["model"], "my-alias");
        assert_eq!(r["status"], 200);
        assert_eq!(r["attempts"], 2);
        assert_eq!(r["aborted"], false);
        assert_eq!(r["model_mismatch"], false);
        assert_eq!(r["usage"]["input"], 11);
        assert_eq!(r["usage"]["cache_read"], 3);
        assert_eq!(r["usage"]["output"], 7);
    };
    check(api.records(&gateway));
    gateway.shutdown();

    let gateway = start(&dir);
    check(api.records(&gateway));
    gateway.shutdown();
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
