//! 各协议的真实用量形状，从记录一路走到金额，和手算的一致。算错的钱没人看得出来。
#![cfg(feature = "cost")]
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use elaina_plugin::{operation, outcome, uncertain};
use elainahub::Gateway;
use base::config::FeatureConfig;
use base::forward::scan::Scan;
use base::forward::tap::Tap;
use base::forward::upstream::http_client;
use base::plugins::Plugins;
use base::said::Said;
use base::secrets::Secrets;
use base::store::Store;
use base::store::cost::{self, CostState};
use base::store::parse::{Parsed, parse};
use base::store::sqlite::{Db, DbError};
use base::types::{
    CompactKind, HeaderSend, Protocol, ReqFacts, RequestQuery, RequestRecord, RequestSort, RequestState, RequestView, StorageConfig,
    Transport, Try, Usage, UsageBy, UsageState,
};
use flate2::Compression;
use flate2::write::GzEncoder;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{HeaderMap, Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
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
        started_ms: time_ms,
        duration_ms: 5,
        ttft_ms: Some(1),
        timing: Default::default(),
        rule: 0,
        error: None,
        why: "tier",
        body_bytes: 2,
        req_headers: HeaderMap::new(),
        head_send: Default::default(),
        ws_head: None,
        res_headers: HeaderMap::new(),
        events: events.iter().map(|e| Bytes::from_static(e.as_bytes())).collect(),
        interaction: None,
        received: 0,
        searches: 0,
        partial: false,
        losses: Vec::new(),
        upstream_ws: false,
        ws_conn: 0,
        ws_fallback: 0,
        ws_error: None,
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

/// 供应商和它那份文件，压好的。空的是下载失败。
type Files = BTreeMap<String, Vec<u8>>;

/// 代替 models.dev 的网站：按供应商回 `files` 现在的内容，写明是 gzip。没写的供应商一个型号都没有。
fn serve(files: Arc<Mutex<Files>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    std::thread::spawn(move || {
        let answer = |mut stream: TcpStream| -> std::io::Result<()> {
            let mut asked = Vec::new();
            for line in BufReader::new(&stream).lines() {
                let line = line?.to_lowercase();
                if line.is_empty() {
                    break;
                }
                asked.push(line);
            }
            if asked.is_empty() {
                return Ok(());
            }
            assert!(asked.iter().any(|line| line == "accept-encoding: gzip"), "{asked:?}");
            let path = asked[0].strip_prefix("get /experimental/v2.0/providers/").and_then(|rest| rest.split_once(".json "));
            let vendor = path.expect("path").0;
            let body = files.lock().expect("files").get(vendor).cloned().unwrap_or_else(|| gzip(r#"{"models": {}}"#));
            let status = if body.is_empty() { "500 Internal Server Error" } else { "200 OK" };
            let head = "content-encoding: gzip\r\nconnection: close\r\ncontent-length: ";
            write!(stream, "HTTP/1.1 {status}\r\n{head}{}\r\n\r\n", body.len())?;
            stream.write_all(&body)
        };
        for stream in listener.incoming() {
            // 有一份失败，网关就断开其余几份，这边会读写出错。该收到的没收到，下面比价钱时会看出来。
            if let Err(e) = answer(stream.expect("accept")) {
                eprintln!("{e}");
            }
        }
    });
    base
}

fn gzip(text: &str) -> Vec<u8> {
    let mut all = GzEncoder::new(Vec::new(), Compression::fast());
    all.write_all(text.as_bytes()).expect("gzip");
    all.finish().expect("gzip")
}

fn files(table: &Value) -> Files {
    table.as_object().expect("vendors").iter().map(|(name, one)| (name.clone(), gzip(&one.to_string()))).collect()
}

/// models.dev v2 各家的文件，键是供应商。`gpt-5.2` 和 `claude-haiku-5-5` 同内嵌的价，其他内嵌价表里没有。
/// `gpt-96` 的条件不认识，`deepseek-v98` 是别家托管的，都不收。`gemini-99` 有一条没填价，用填了的。
const MODELS_DEV: &str = r#"{
  "openai": {"id": "openai", "models": {
    "gpt-5.2": {"type": "chat", "cost": {
      "text": {"input": {"price": 1.75, "cache": {"read": 0.175}}, "output": {"price": 14}},
      "multipliers": [
        {"when": {"service_tier": {"equals": "priority"}}, "factor": {"text": 2}},
        {"when": {"service_tier": {"equals": "flex"}}, "factor": {"text": {"input": {"price": 0.5, "cache": {"read": 0.5}}, "output": 0.5}}}
      ]
    }},
    "gpt-99": {"type": "chat", "release_date": "2026-12-01",
      "modalities": {"input": ["text", "image/png"], "output": ["text"]},
      "capabilities": {"tools": {"supported": true}, "structured_output": true, "temperature": false,
        "reasoning": {"supported": true, "effort": ["low", "high"], "default": {"type": "effort", "value": "high"}}},
      "limit": {"context": 1050000, "input": 922000, "output": 128000},
      "cost": {
        "text": {
          "input": {"price": 5, "cache": {"write": {"30m": 6.25, "12h": 9}}, "overrides": [
            {"when": {"context": {"gt": 272000}}, "price": 10, "cache": {"write": {"30m": 12.5, "12h": 18}}}
          ]},
          "output": {"price": 30, "overrides": [{"when": {"context": {"gt": 272000}}, "price": 45}]}
        },
        "web_search": {"price": 10},
        "multipliers": [
          {"when": {"service_tier": {"equals": "priority"}}, "factor": {"text": 2}},
          {"when": {"not": {"region": {"equals": "global"}}}, "factor": {"text": 1.1}},
          {"when": {"batch": {"equals": true}}, "factor": {"text": 0.5}}
        ]
      }
    },
    "gpt-98": {"type": "chat", "status": "deprecated", "cost": {"text": {"input": {"price": 1}, "output": {"price": 1}}}},
    "gpt-97": {"type": "chat", "cost": {
      "text": {
        "input": {"price": 1, "overrides": [{"when": {"date": {"gte": "2999-01-01"}, "not": {"batch": {"equals": true}}}, "price": 3}]},
        "output": {"price": 2}
      },
      "multipliers": [{"when": {"date": {"lt": "2020-01-01"}}, "factor": {"text": 0.5}}]
    }},
    "gpt-96": {"type": "chat", "cost": {
      "text": {"input": {"price": 1}, "output": {"price": 2}},
      "multipliers": [{"when": {"moon": {"equals": "full"}}, "factor": {"text": 2}}]
    }}
  }},
  "anthropic": {"id": "anthropic", "models": {
    "claude-haiku-5-5": {"type": "chat", "cost": {"text": {
      "input": {"price": 0.1, "cache": {"read": 0.01, "write": {"5m": 0.125, "1h": 0.2}}, "overrides": [
        {"when": {"context": {"gt": 100000}}, "price": 0.5, "cache": {"read": 0.05, "write": {"5m": 0.625, "1h": 1}}}
      ]},
      "output": {"price": 0.5, "overrides": [{"when": {"context": {"gt": 100000}}, "price": 2.5}]}
    }}},
    "claude-opus-99": {"type": "chat", "cost": {
      "text": {"input": {"price": 4, "cache": {"write": {"5m": 5, "1h": 8}}}, "output": {"price": 20}},
      "multipliers": [
        {"when": {"service_tier": {"equals": "fast"}}, "factor": {"text": 2}},
        {"when": {"region": {"equals": "us"}}, "factor": {"text": 1.1}}
      ]
    }}
  }},
  "deepseek": {"id": "deepseek", "models": {
    "deepseek-v99": {"type": "chat", "cost": {
      "text": {"input": {"price": 0.15}, "output": {"price": 0.6, "reasoning": 0.6}},
      "multipliers": [{"when": {
        "utc_days": {"in": ["mon", "fri"]},
        "any": [
          {"all": [{"utc_hours": {"gte": "01:00"}}, {"utc_hours": {"lt": "04:00"}}]},
          {"all": [{"utc_hours": {"gte": "06:00"}}, {"utc_hours": {"lt": "10:00"}}]}
        ],
        "not": {"holiday": {"equals": "CN"}}
      }, "factor": 2}]
    }}
  }},
  "xai": {"id": "xai", "models": {
    "grok-99": {"type": "chat", "cost": {"text": {
      "input": {"price": 2, "overrides": [{"when": {"context": {"gte": 200000}}, "price": 4}]},
      "output": {"price": 6, "overrides": [{"when": {"context": {"gte": 200000}}, "price": 12}]}
    }}}
  }},
  "alibaba": {"id": "alibaba", "models": {
    "qwen99": {"type": "chat", "cost": {"text": {
      "input": {"price": 0.4, "cache": {"read": 0.08, "explicit": {"read": 0.04, "write": 0.5}}, "overrides": [
        {"when": {"context": {"gt": 256000}}, "price": 1.2, "cache": {"read": 0.24, "explicit": {"read": 0.12, "write": 1.5}}}
      ]},
      "output": {"price": 1.6, "overrides": [{"when": {"context": {"gt": 256000}}, "price": 4.8}]}
    }}}
  }},
  "google": {"id": "google", "models": {
    "google/gemini-99": {"type": "chat", "cost": {"text": {"input": {"price": 0}, "output": {"price": 0}}}},
    "gemini-99": {"type": "chat",
      "capabilities": {"reasoning": {"supported": true, "toggle": true, "budget": {"max": 24576}}},
      "cost": {"text": {"input": {"price": 0.3}, "output": {"price": 2.5}}}
    }
  }},
  "mistral": {"id": "mistral", "models": {
    "deepseek-v98": {"type": "chat", "cost": {"text": {"input": {"price": 1}, "output": {"price": 1}}}}
  }}
}"#;

/// 收下一份错的价表，之后每个请求都会算错钱。网站给出一份，走真实的下载，看用的是哪个价。
fn only_believable_prices_are_used(dir: &Path, site: &Mutex<Files>) {
    const PRICE: &str = "/models/gpt-5.2/in";
    const SURCHARGE: &str = "/models/claude-haiku-5-5/more/0/in";
    const OVER: &str = "/models/claude-haiku-5-5/more/0/over";
    let built: Value = serde_json::from_str(include_str!("../plugins/cost/prices.json")).expect("prices");
    let price = |all: &Value, at: &str| all.pointer(at).and_then(Value::as_f64);
    let [old, surcharge, over] = [PRICE, SURCHARGE, OVER].map(|at| price(&built, at).expect("price"));
    let feeds = dir.join("feeds");
    std::fs::create_dir_all(&feeds).expect("dir");
    let rt = Runtime::new().expect("runtime");
    let start = || Gateway::start(dir.to_path_buf(), Some("127.0.0.1:0".into())).expect("start");
    let good: Value = serde_json::from_str(MODELS_DEV).expect("models.dev");
    let set = |to: f64| {
        let mut table = good.clone();
        table["openai"]["models"]["gpt-5.2"]["cost"]["text"]["input"]["price"] = to.into();
        table
    };
    // 长上下文那一档换成：超过多少才用、五个价是标准价的几倍。`None` 是去掉这一档。
    let long = |to: Option<(u64, f64)>| {
        let mut table = good.clone();
        let text = &mut table["anthropic"]["models"]["claude-haiku-5-5"]["cost"]["text"];
        let (input, output) = to.map_or((json!([]), json!([])), |(gt, times)| {
            let [input, read, write, hour, output] = [0.1, 0.01, 0.125, 0.2, 0.5].map(|usd| usd * times);
            let when = json!({"context": {"gt": gt}});
            let cache = json!({"read": read, "write": {"5m": write, "1h": hour}});
            (json!([{"when": when, "price": input, "cache": cache}]), json!([{"when": when, "price": output}]))
        });
        text["input"]["overrides"] = input;
        text["output"]["overrides"] = output;
        table
    };
    let none = long(None);
    let flat = long(Some((100_000, 1.0)));
    let moved = long(Some((1_000_000, 5.0)));
    let mut fewer = good.clone();
    fewer["openai"]["models"].as_object_mut().expect("models").remove("gpt-5.2");
    let mut odd = set(old * 2.0);
    odd["openai"]["models"]["gpt-5.2"]["cost"]["multipliers"][0]["when"] = json!({"moon": {"equals": "full"}});
    // 别家都是好的新价，只有 Google 那份不对。
    let google = |body: Vec<u8>| {
        let mut all = files(&set(old * 2.0));
        all.insert("google".to_owned(), body);
        (all, false)
    };
    let cut = files(&good).remove("google").expect("google");
    let cut = cut[..cut.len() / 2].to_vec();
    let send = |table: Value| (files(&table), true);
    // 正常的调价收下。变成 0、差一千倍、少了型号、有不认识的条件、少了长上下文价，都仍按原来的价。有一家没下载完、读不懂或下载失败就整次不收。
    let cases = [
        (send(set(old * 2.0)), PRICE, old * 2.0),
        (send(set(0.0)), PRICE, old),
        (send(fewer), PRICE, old),
        (send(odd), PRICE, old),
        (send(none), SURCHARGE, surcharge),
        (send(moved), OVER, over),
        (send(flat), SURCHARGE, surcharge),
        (google(cut), PRICE, old),
        (google(gzip("{}")), PRICE, old),
        (google(Vec::new()), PRICE, old),
        (send(set(old * 1000.0)), PRICE, old),
    ];
    for (n, ((body, fine), at, used)) in cases.into_iter().enumerate() {
        std::fs::remove_dir_all(&feeds).expect("clean");
        *site.lock().expect("site") = body;
        let gateway = start();
        let got = ask(&rt, &gateway, "POST", "/api/prices/refresh", String::new());
        assert_eq!(price(&got, at), Some(used), "{n} {at}");
        assert_eq!(got["error"].is_null(), fine, "{n} {}", got["error"]);
        assert!(fine || got["error"].to_string().contains("google"), "{n} {}", got["error"]);
        gateway.shutdown();
    }
    // 最后那份还存着。用户确认了千倍价，就用它，重启也不变回去。
    let gateway = start();
    let got = ask(&rt, &gateway, "POST", "/api/prices/refresh", String::new());
    // 从 models.dev 换算来的：长上下文价（gt、gte）、各档位、5 分钟和 1 小时缓存写、空闲时段、没到日子的调价、能力和弃用标记。
    let want: Value = serde_json::from_str(
        r#"{
        "gpt-99": {
            "vendor": "openai", "search": 0.01, "in": 5.0, "write": 6.25, "out": 30.0,
            "more": [
                {"over": 272000, "in": 10.0, "write": 12.5, "out": 45.0},
                {"tier": "priority", "in": 10.0, "write": 12.5, "out": 60.0},
                {"tier": "priority", "over": 272000, "in": 20.0, "write": 25.0, "out": 90.0}
            ],
            "about": [922000, 128000, 1601, 20, 3, 5, 1, false, "2026-12-01"]
        },
        "gpt-98": {"vendor": "openai", "in": 1.0, "out": 1.0, "about": [0, 0, 0, 0, 0, 0, 0, true, null]},
        "gpt-97": {
            "vendor": "openai", "in": 1.0, "out": 2.0,
            "more": [{"from": "2999-01-01T00:00:00Z", "in": 3.0, "out": 2.0}],
            "about": [0, 0, 0, 0, 0, 0, 0, false, null]
        },
        "gpt-96": null,
        "claude-opus-99": {
            "vendor": "anthropic", "in": 4.0, "write": 5.0, "write_1h": 8.0, "out": 20.0,
            "more": [{"tier": "fast", "in": 8.0, "write": 10.0, "write_1h": 16.0, "out": 40.0}],
            "about": [0, 0, 0, 0, 0, 0, 0, false, null]
        },
        "deepseek-v99": {
            "vendor": "deepseek", "in": 0.3, "out": 1.2,
            "more": [{
                "week": [[0, 60], [240, 360], [600, 5820], [6000, 6120], [6360, 10080]], "in": 0.15, "out": 0.6
            }],
            "about": [0, 0, 0, 0, 0, 0, 0, false, null]
        },
        "grok-99": {
            "vendor": "xai", "in": 2.0, "out": 6.0, "more": [{"over": 199999, "in": 4.0, "out": 12.0}],
            "about": [0, 0, 0, 0, 0, 0, 0, false, null]
        },
        "qwen99": {
            "vendor": "alibaba", "in": 0.4, "read": 0.08, "write": 0.5, "out": 1.6,
            "more": [{"over": 256000, "in": 1.2, "read": 0.24, "write": 1.5, "out": 4.8}],
            "about": [0, 0, 0, 0, 0, 0, 0, false, null]
        },
        "gemini-99": {"vendor": "google", "in": 0.3, "out": 2.5, "about": [0, 0, 0, 0, 2, 0, 32, false, null]},
        "deepseek-v98": null
    }"#,
    )
    .expect("want");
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
    *site.lock().expect("site") = files(&good);
    std::fs::write(feeds.join("cost.prices.data"), future.to_string()).expect("data");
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
            "latency_ms": null, "checked_at_ms": 0,
            "endpoints": [{"protocol": "chat", "status": "yes", "prefix": "http://127.0.0.1:9/v1", "reason": {"key": "detect.manual"}}]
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
    elainahub::init();
    let site = Arc::new(Mutex::new(Files::new()));
    let base = serve(site.clone());
    // SAFETY: CI 让每个测试各占一个进程，这时还没有别的线程读环境变量。
    unsafe { std::env::set_var("ELAINAHUB_TEST_ENDPOINT", &base) };
    let secrets = Secrets::new().map(Arc::new).expect("secrets");
    let prices = json!({"by-hand": "3/15/0.3/3.75/6", "tiny": "0.0015/0.0025/0.0005"});
    let settings = json!({"prices": prices}).as_object().expect("object").clone();
    let feature = FeatureConfig { enabled: Some(true), settings, ..FeatureConfig::default() };
    let dir = super::tmp().join(format!("cost-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let load = |feature: &FeatureConfig| {
        let all = BTreeMap::from([("cost".to_owned(), feature.clone())]);
        let plugins = Plugins::load(&dir, elainahub::BUILTIN, &all);
        plugins.attach(secrets.clone());
        plugins
    };
    let plugins = load(&feature);
    let db = Db::open(&dir.join("test.db"), false).expect("db");
    assert!(plugins.migrate(&db).is_empty());
    // 写错的手写价：写盘前就拒收；程序启动时配置里已经是错的，按默认设置照常运行，不能停掉计价。
    let mut bad = feature.clone();
    bad.settings = json!({"prices": {"by-hand": "abc"}}).as_object().expect("object").clone();
    assert!(plugins.try_settings(&BTreeMap::from([("cost".to_owned(), bad.clone())])).is_err());
    assert!(load(&bad).views().iter().any(|one| one.id == "cost" && one.stopped.is_none()));
    let save = |parsed: &Parsed| {
        let errors = db.transaction(|tx| Ok(plugins.record(parsed, tx).errors)).expect("transaction");
        assert!(errors.is_empty(), "{errors:?}");
    };

    // 累计用量早于停止原因，重复上报也只计一次。
    for (protocol, start, usage, stop, reason) in [
        (
            Protocol::Gemini,
            r#"{"candidates":[{"content":{"parts":[{"text":"hi"}]}}]}"#,
            r#"{"usageMetadata":{"promptTokenCount":1000,"candidatesTokenCount":50}}"#,
            r#"{"candidates":[{"finishReason":"STOP"}]}"#,
            "STOP",
        ),
        (
            Protocol::Chat,
            r#"{"choices":[{"delta":{"content":"hi"}}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":1000,"completion_tokens":50}}"#,
            r#"{"choices":[{"finish_reason":"stop"}],"usage":null}"#,
            "stop",
        ),
    ] {
        let mut tap = Tap::new(protocol);
        for event in [start, usage, usage, stop] {
            tap.feed(&Bytes::from(format!("data: {event}\n\n")));
        }
        let mut r = record(0, "by-hand", &[], &plugins);
        r.req.protocol = protocol;
        let t = &mut r.tries[0];
        t.protocol = protocol;
        (t.events, t.partial) = tap.into_events();
        let parsed = parse(r, &secrets);
        assert_eq!((parsed.usage.input, parsed.usage.output), (1000, 50));
        assert_eq!(parsed.usage_state, UsageState::Complete);
        assert_eq!(parsed.tries[0].facts.finish.as_deref(), Some(reason));
    }

    // 每百万 token：输入 3，输出 15，缓存读 0.3，缓存写 3.75，1 小时缓存写 6 美元。金额单位是十亿分之一美元。
    let samples: [(&[&'static str], i64); 4] = [
        // 600×3 + 400×0.3 + 50×15 = 2670
        (
            &[r#"{"choices":[{"finish_reason":"stop"}],"usage":{"prompt_tokens":1000,"completion_tokens":50,
                "prompt_tokens_details":{"cached_tokens":400},"completion_tokens_details":{"reasoning_tokens":20}}}"#],
            2_670_000,
        ),
        // 500×3 + 1500×0.3 + 100×15 = 3450。开头那份没分缓存，不能和结尾分好的相加。
        (
            &[r#"{"type":"message_start","message":{"usage":{"input_tokens":2000,"output_tokens":1}}}"#,
            r#"{"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":2000,
                "input_tokens_details":{"cached_tokens":1500},"output_tokens":100,
                "output_tokens_details":{"reasoning_tokens":40}}}}"#],
            3_450_000,
        ),
        // 10×3 + 2000×0.3 + 200×3.75 + 100×6 + 200×15 = 4980，
        // 加上总数里没有的压缩那一轮 180000×3 + 3500×15 = 592500，一共 597480
        (
            &[
                r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":2000,
                "cache_creation_input_tokens":300,"cache_creation":{"ephemeral_5m_input_tokens":200,
                "ephemeral_1h_input_tokens":100},"output_tokens":1}}}"#,
                r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":200,
                "input_tokens":10,"cache_read_input_tokens":2000,"cache_creation_input_tokens":300,
                "iterations":[{"type":"compaction","input_tokens":180000,"output_tokens":3500},
                {"type":"message","input_tokens":10,"cache_read_input_tokens":2000,"cache_creation_input_tokens":300,
                "output_tokens":200}]}}"#,
            ],
            597_480_000,
        ),
        // 1000×3 + 200×0.3 + (80+20)×15 = 4560
        (
            &[r#"{"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":1200,
                "cachedContentTokenCount":200,"candidatesTokenCount":80,"thoughtsTokenCount":20}}"#],
            4_560_000,
        ),
    ];
    for (n, (events, _)) in (0..).zip(samples) {
        save(&parse(record(n, "by-hand", events, &plugins), &secrets));
    }
    let costs = db.rows("SELECT cost_nano FROM ft_cost ORDER BY time_ms", &[], |r| r.int(0)).expect("costs");
    assert_eq!(costs, samples.map(|(_, nano)| nano));
    let kept = || {
        let sum = |sql: &str| db.int(&format!("SELECT {sql} FROM ft_cost"), &[]).expect("sum");
        (sum("count(*)"), sum("sum(cost_nano)"))
    };
    let total: i64 = costs.iter().sum();
    assert_eq!(kept(), (4, total));

    // 查不到价是未知，不是 0。
    save(&parse(record(9, "nobody-knows-this", samples[0].0, &plugins), &secrets));
    assert_eq!(db.int("SELECT count(*) FROM ft_cost WHERE cost_nano IS NULL AND state = 2", &[]).expect("null"), 1);
    assert_eq!(kept(), (5, total));

    // 一批没提交成会整批回滚，再写一次。只能算一次：又是 2670。
    let again = parse(record(10, "by-hand", samples[0].0, &plugins), &secrets);
    let failed = db.transaction(|tx| {
        assert!(plugins.record(&again, tx).errors.is_empty());
        Err::<(), _>(DbError::new(13, Said::new("error.detail").with("detail", "磁盘满")))
    });
    assert!(failed.is_err());
    assert_eq!(kept(), (5, total));
    save(&again);
    let total = total + 2_670_000;
    assert_eq!(kept(), (6, total));

    // 队列满时只剩合起来的用量，钱照样要加上：1000×3 + 100×15 = 4500。
    let mut lost = parse(record(HOUR as u64, "by-hand", &[], &plugins), &secrets);
    lost.detail_lost = 7;
    lost.tries.clear();
    lost.usage = Usage { input: 1000, output: 100, ..Usage::default() };
    lost.usage_state = UsageState::Partial;
    save(&lost);
    assert_eq!(kept(), (7, total + 4_500_000));

    // 中转的写法按官方名计价：claude-sonnet-4-6 也是 3/15/0.3。
    let mut relay = record(11, "[官转]claude-sonnet-4-6", samples[0].0, &plugins);
    relay.tries[0].official = Some("claude-sonnet-4-6".into());
    save(&parse(relay, &secrets));
    let last = "SELECT cost_nano FROM ft_cost WHERE seq > 0 ORDER BY time_ms DESC LIMIT 1";
    assert_eq!(db.int(last, &[]).expect("relay"), 2_670_000);

    // DeepSeek 搜索按次收，不看用量：每千次 0.75 美元，一次 0.75 ÷ 1000 = 0.00075 美元。
    let mut search = record(12, "deepseek-flash", &[], &plugins);
    search.req.operation = operation::ALPHA_SEARCH;
    // 就算回复里也数出了搜索，也只按独立搜索收一次。
    search.tries[0].searches = 1;
    save(&parse(search, &secrets));
    assert_eq!(db.int(last, &[]).expect("search"), 750_000);

    // 内嵌价表的各种条件，单位同上：门槛两侧、各档位、空闲时段、到了日子才变的价。第 0 毫秒是 2027-01-15（周五）08:00 UTC。
    let usage = |tier: &str, input: u64| {
        format!(
            r#"{{"choices":[{{"finish_reason":"stop"}}],"service_tier":"{tier}","usage":{{"prompt_tokens":{input},"completion_tokens":10}}}}"#
        )
    };
    // 10×4 + 2000×0.2 + 200×5（5 分钟）+ 100×8（1 小时）+ 200×20 = 6240，快速档 2 倍。
    let claude = |speed: &str| {
        format!(
            r#"{{"type":"message_delta","delta":{{"stop_reason":"end_turn"}},"usage":{{"input_tokens":10,
            "cache_read_input_tokens":2000,"cache_creation_input_tokens":300,"cache_creation":{{
            "ephemeral_5m_input_tokens":200,"ephemeral_1h_input_tokens":100}},"output_tokens":200,"speed":"{speed}"}}}}"#
        )
    };
    let hour = HOUR as u64;
    let march = 1072 * hour;
    for (n, model, event, nano) in [
        // 272000×2.5 + 10×15；272001×5 + 10×22.5
        (20, "gpt-5.4", usage("default", 272_000), 680_150_000),
        (21, "gpt-5.4", usage("default", 272_001), 1_360_230_000),
        // 1000×1.25 + 10×7.5；1000×5 + 10×30，响应写 fast 也是这一档
        (22, "gpt-5.4", usage("flex", 1000), 1_325_000),
        (23, "gpt-5.4", usage("priority", 1000), 5_300_000),
        (24, "gpt-5.4", usage("fast", 1000), 5_300_000),
        // 199999×2 + 10×6；200000×4 + 10×12
        (25, "grok-4.5", usage("default", 199_999), 400_058_000),
        (26, "grok-4.5", usage("default", 200_000), 800_120_000),
        (27, "claude-opus-5-5", claude("standard"), 6_240_000),
        (28, "claude-opus-5-5", claude("fast"), 12_480_000),
        // 高峰 1000×0.3 + 10×1.2，10:00 起减半
        (2 * hour - 1, "deepseek-flash", usage("default", 1000), 312_000),
        (2 * hour, "deepseek-flash", usage("default", 1000), 156_000),
        // 08:00 本是高峰钟点，按空闲价 1000×0.15 + 10×0.6：2027-01-16 是周六，2027-02-05（周五）是春节假期
        (24 * hour, "deepseek-flash", usage("default", 1000), 156_000),
        (21 * 24 * hour, "deepseek-flash", usage("default", 1000), 156_000),
        // 1000×24 + 10×120，2027-03-01 起翻倍
        (march - 1, "gpt-6.2-astra", usage("ultrafast", 1000), 25_200_000),
        (march, "gpt-6.2-astra", usage("ultrafast", 1000), 50_400_000),
    ] {
        let event: &'static str = event.leak();
        let one = record(n, model, &[event], &plugins);
        let sql = format!("SELECT cost_nano FROM ft_cost WHERE time_ms = {}", one.time_ms);
        save(&parse(one, &secrets));
        assert_eq!(db.int(&sql, &[]).expect("cost"), nano, "{model} {n}");
    }

    drop(db);

    // 从写进日志库到接口读出来：账单各行加起来就是那个请求的钱，按小时、模型、渠道汇总也都等于各请求之和。
    let table: Value = serde_json::from_str(include_str!("../plugins/cost/prices.json")).expect("prices");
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
    records[0].time_ms -= 1;
    records.push(record(4, &long, &[event], &plugins));
    records.push(record(5, "nobody-knows-this", samples[0].0, &plugins));
    // 1500 + 500 + 2500 皮美元，各行分别取整会多出一纳美元。
    let tiny = r#"{"choices":[{"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1,
        "prompt_tokens_details":{"cached_tokens":1}}}"#;
    records.push(record(6, "tiny", &[tiny], &plugins));
    // 换过两次渠道：第一次失败不计费，第二次计了费，第三次成功。
    let mut moved = record(7, "by-hand", samples[0].0, &plugins);
    let last = moved.tries.remove(0);
    moved.tries.push(Try { channel_id: 3, status: 500, ttft_ms: None, events: Vec::new(), ..last.clone() });
    moved.tries.push(Try { seq: 2, channel_id: 2, ..last.clone() });
    moved.tries.push(Try { seq: 3, ..last });
    records.push(moved);
    let store = Store::open(&dir, secrets.clone()).expect("store");
    store.configure(StorageConfig::default(), Default::default(), plugins.clone());
    let count = records.len();
    let held = records.remove(4);
    let id = held.req.id;
    records.into_iter().for_each(|r| store.submit(r));
    // 写不进花费表的请求标为待补算。修好后，下一次清理把费用计入合计。
    let run = |sql: &'static str| store.write(move |tx| tx.exec(sql)).expect("sql");
    run("CREATE TRIGGER broken BEFORE INSERT ON ft_cost BEGIN SELECT RAISE(ABORT, 'broken'); END");
    store.submit(held);
    run("DROP TRIGGER broken");
    let classified = |counts: &cost::CostCounts, state: &str| serde_json::to_value(counts).expect("counts")[state].as_u64().unwrap_or(0);
    let missing = || {
        let hours = store.usage(UsageBy::Hour, (0, i64::MAX), false, true, &|key| key).expect("usage");
        let one = store.read(|db| cost::of(db, id)).expect("of").expect("held");
        let count = |state| hours.iter().map(|r| classified(&r.cost_counts, state)).sum::<u64>();
        (count("unpriced"), count("pending"), one.state, one.pending)
    };
    assert_eq!(missing(), (1, 1, CostState::Pending, true));
    store.clean();
    let started = Instant::now();
    while missing() != (1, 0, CostState::Ok, false) {
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", missing());
        std::thread::sleep(Duration::from_millis(5));
    }

    let nano = |usd: f64| (usd * 1e9).round() as i64;
    let page = RequestQuery { limit: 100, ..RequestQuery::default() };
    let list = |query: &RequestQuery| store.search(query).expect("list");
    let items = list(&page);
    assert_eq!(items.len(), count);
    let compact: Vec<_> = items.iter().filter_map(|r| r.compact).map(|c| (c.kind, c.before, c.out)).collect();
    assert_eq!(compact, [(CompactKind::Inline, 180_000, 3500)]);
    let mut spent = 0;
    let mut notes = String::new();
    for item in &items {
        let bill = store.read(|db| cost::bill(db, &plugins, item.id)).expect("bill");
        let lines = bill.iter().flat_map(|one| one["lines"].as_array().expect("lines"));
        let sum: i64 = lines.map(|line| nano(line["usd"].as_f64().expect("usd"))).sum();
        assert_eq!(sum, nano(item.cost_usd.unwrap_or_default()), "{bill:?}");
        assert_eq!(item.cost_usd.is_none(), item.cost_state == CostState::Unpriced, "{item:?}");
        spent += sum;
        bill.iter().for_each(|one| notes.push_str(&one["note"].to_string()));
    }
    assert_eq!(items.iter().filter(|r| r.cost_state == CostState::Unpriced).count(), 1);
    assert_eq!((nano(items[0].cost_usd.expect("moved")), nano(items[1].cost_usd.expect("tiny"))), (5_340_000, 5));
    assert!(notes.contains("\"bill.long_context\"") && notes.contains("\"bill.late\""), "{notes}");
    assert_eq!(items.iter().find(|r| r.id == id).expect("long").cost_over, Some(over));
    assert!(items.iter().filter(|r| r.id != id).all(|r| r.cost_over.is_none()));
    // 两个写法归到同一个名字，并成一行。
    let rename = |key: String| if key == "tiny" { "by-hand".to_owned() } else { key };
    for by in [UsageBy::Hour, UsageBy::Model, UsageBy::Upstream, UsageBy::Key] {
        let range = (items[0].time_ms - HOUR, items[0].time_ms);
        let rows = store.usage(by, range, false, true, &rename).expect("usage");
        if by == UsageBy::Hour {
            assert_eq!(rows.len(), 1);
        }
        assert_eq!(rows.iter().map(|r| r.requests).sum::<u64>(), count as u64, "{by:?}");
        let sum: i64 = rows.iter().map(|r| nano(r.cost_usd.unwrap_or_default())).sum();
        assert_eq!((sum, rows.iter().map(|r| classified(&r.cost_counts, "unpriced")).sum::<u64>()), (spent, 1), "{by:?}");
        assert_eq!(rows.iter().map(|r| classified(&r.cost_listed, "unpriced")).sum::<u64>(), 1, "{by:?}");
    }
    let totals = store.totals(&page).expect("totals");
    assert_eq!((totals.count, totals.cost_usd.map(nano), classified(&totals.cost_counts, "unpriced")), (count as u64, Some(spent), 1));
    let unpriced = RequestQuery { cost_states: vec![CostState::Unpriced], ..page.clone() };
    assert_eq!(list(&unpriced).len(), 1);
    assert_eq!(store.totals(&unpriced).expect("totals").count, 1);
    // 按花费排，一页两条接着翻，不丢不重。没有价格的排最后，一样多的新的在前。
    // 翻完第一页进来一个排在前面的新请求，钉住了 `upto`，后面的页不能错位。
    let first = RequestQuery { limit: 2, sort: RequestSort::Cost, ..RequestQuery::default() };
    let pinned = RequestQuery { upto: Some(items[0].id), ..first.clone() };
    let mut paged: Vec<RequestView> = list(&pinned);
    let late = record(8, "by-hand", samples[2].0, &plugins);
    let late_id = late.req.id;
    store.submit(late);
    // 写线程先写完排着的请求，才轮到它。
    store.write(|_| Ok(())).expect("written");
    assert!(list(&first).iter().any(|r| r.id == late_id));
    loop {
        let next = list(&RequestQuery { offset: paged.len() as u32, ..pinned.clone() });
        if next.is_empty() {
            break;
        }
        paged.extend(next);
    }
    assert_eq!(store.totals(&pinned).expect("totals").count, count as u64);
    let rank = |r: &RequestView| (Reverse(r.cost_usd.map(nano)), Reverse(r.id));
    let mut sorted: Vec<_> = items.iter().map(rank).collect();
    sorted.sort_unstable();
    assert_eq!(paged.iter().map(rank).collect::<Vec<_>>(), sorted);

    // 两次尝试里一次缺价：请求是“部分”，填价后只补缺价的那次。
    let mut half = record(500, "by-hand", samples[0].0, &plugins);
    let second = half.tries.remove(0);
    half.tries.push(Try { model_sent: "half-price".into(), ..second.clone() });
    half.tries.push(Try { seq: 2, ..second });
    let half_id = half.req.id;
    store.submit(half);
    store.write(|_| Ok(())).expect("written");
    let cost = store.read(|db| cost::of(db, half_id)).expect("of").expect("cost");
    assert_eq!((cost.state, cost.nano), (CostState::Partial, Some(2_670_000)));

    // 补上单价：缺价的按现价重算，算好的金额不动，小时汇总仍等于明细之和。再改一次价也不重算已经算好的。
    let before = list(&page);
    for (extra, rate) in [("other", "1/1"), ("nobody-knows-this", "3/15/0.3/3.75/6"), ("nobody-knows-this", "300/1500")] {
        let mut priced = feature.clone();
        priced.settings["prices"][extra] = json!(rate);
        if extra != "other" {
            priced.settings["prices"]["half-price"] = json!("3/15/0.3/3.75/6");
        }
        store.configure(StorageConfig::default(), Default::default(), load(&priced));
        if extra == "other" {
            continue;
        }
        let started = Instant::now();
        while store.totals(&unpriced).expect("totals").count != 0 {
            assert!(started.elapsed() < Duration::from_secs(10), "unpriced left");
            std::thread::sleep(Duration::from_millis(5));
        }
        let after = list(&page);
        for (old, new) in before.iter().zip(&after) {
            let want = if old.id == half_id { 5_340_000 } else { old.cost_usd.map_or(2_670_000, nano) };
            assert_eq!((old.id, new.cost_usd.map(nano)), (new.id, Some(want)));
        }
        let hours = store.usage(UsageBy::Hour, (0, i64::MAX), false, true, &|key| key).expect("usage");
        assert_eq!(hours.iter().map(|r| nano(r.cost_usd.unwrap_or_default())).sum::<i64>(),
            after.iter().map(|r| nano(r.cost_usd.unwrap_or_default())).sum::<i64>());
        assert_eq!(hours.iter().map(|r| classified(&r.cost_counts, "unpriced")).sum::<u64>(), 0);
    }

    // 对话里的搜索按次另收，同一次出现在几个事件里只算一遍，每次尝试各算各的。Claude 以用量里报的次数为准。
    let claude = [
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"web_search_tool_result","tool_use_id":"s1","content":[{"type":"web_search_result","url":"u"}]}}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":1000,"output_tokens":50,"server_tool_use":{"web_search_requests":2}}}"#,
    ];
    const DONE: &str = r#"{"type":"response.output_item.done","item":{"type":"web_search_call","id":"ws1","status":"completed","action":{"type":"search"}}}"#;
    let openai = [
        DONE,
        r#"{"type":"response.completed","response":{"status":"completed","output":[{"type":"web_search_call","id":"ws1","status":"completed","action":{"type":"search"}}],"usage":{"input_tokens":1000,"output_tokens":10}}}"#,
    ];
    let failed = [DONE, r#"{"type":"response.failed","response":{"status":"failed"}}"#];
    let gemini = [r#"{"candidates":[{"finishReason":"STOP","groundingMetadata":{"webSearchQueries":["a","b"]}}],"usageMetadata":{"promptTokenCount":1000,"candidatesTokenCount":10}}"#];
    use Protocol::{Gemini, Messages, Responses};
    let mut waiting = 0;
    for (n, model, protocol, tries, state, want, per_call, count) in [
        // 1000×3 + 50×15 = 3750，加 2×0.01
        (600, "claude-sonnet-4-6", Messages, &[&claude[..]][..], CostState::Ok, 23_750_000, json!(0.01), 2),
        // 1000×2.5 + 10×15 = 2650，加 1×0.01
        (601, "gpt-5.4", Responses, &[&openai[..]][..], CostState::Ok, 12_650_000, json!(0.01), 1),
        // 1000×1.5 + 10×7.5 = 1575，加 2×0.014
        (602, "gemini-2.5-pro", Gemini, &[&gemini[..]][..], CostState::Ok, 29_575_000, json!(0.014), 2),
        // 高峰 1000×0.3 + 10×1.2 = 312，搜索含在里面
        (603, "deepseek-flash", Responses, &[&openai[..]][..], CostState::Ok, 312_000, json!(0.0), 1),
        // 第一次搜完就失败、没给用量，只收搜索费；第二次照常
        (604, "gpt-5.4", Responses, &[&failed[..], &openai[..]][..], CostState::Partial, 22_650_000, json!(0.01), 1),
        // 搜索没有单价：Token 费照算
        (605, "by-hand", Messages, &[&claude[..]][..], CostState::Partial, 3_750_000, Value::Null, 2),
    ] {
        let mut r = record(n, model, &[], &plugins);
        r.req.protocol = protocol;
        let first = r.tries.remove(0);
        for (at, events) in (0..).zip(tries) {
            let mut tap = Tap::new(protocol);
            for event in *events {
                tap.feed(&Bytes::from(format!("data: {event}\n\n")));
            }
            let (rule, searches) = (if tap.failed().is_some() { 20 } else { 0 }, tap.searches());
            r.tries.push(Try { seq: at + 1, protocol, rule, searches, ttft_ms: None, events: tap.into_events().0, ..first.clone() });
        }
        waiting = r.req.id;
        store.submit(r);
        store.write(|_| Ok(())).expect("written");
        let cost = store.read(|db| cost::of(db, waiting)).expect("of").expect("cost");
        assert_eq!((cost.state, cost.nano), (state, Some(want)), "{n}");
        let bill = store.read(|db| cost::bill(db, &plugins, waiting)).expect("bill");
        let usd = |one: &Value| {
            let lines = one["lines"].as_array().expect("lines").iter();
            lines.chain([&one["searches"]]).map(|line| nano(line["usd"].as_f64().expect("usd"))).sum::<i64>()
        };
        assert_eq!(bill.iter().map(usd).sum::<i64>(), want, "{bill:?}");
        for one in &bill {
            assert_eq!((&one["searches"]["per_call"], &one["searches"]["count"]), (&per_call, &json!(count)), "{bill:?}");
        }
    }
    // 填上搜索单价后补算：3750 加 2×0.02。
    let mut priced = feature.clone();
    priced.settings["prices"]["by-hand"] = json!({"in": 3, "out": 15, "read": 0.3, "write": 3.75, "write_1h": 6, "search": 0.02});
    store.configure(StorageConfig::default(), Default::default(), load(&priced));
    let started = Instant::now();
    while store.read(|db| cost::of(db, waiting)).expect("of").expect("cost").nano != Some(43_750_000) {
        assert!(started.elapsed() < Duration::from_secs(10), "search not repriced");
        std::thread::sleep(Duration::from_millis(5));
    }

    // WebSocket 建连成功，流里报错。第一字即使在 0 ms 到达，也不能把随后断掉的尝试当成免费。
    for (n, delta, state, first) in [(9, "", CostState::Ok, "ok"), (10, "hi", CostState::Partial, "unknown")] {
        let mut tap = Tap::new(Protocol::Responses);
        tap.feed(&Bytes::from(format!(
            "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"{delta}\"}}\n\n\
             data: {{\"type\":\"response.failed\",\"response\":{{\"status\":\"failed\"}}}}\n\n"
        )));
        assert!(tap.failed().is_some());
        let ttft_ms = tap.content().then_some(0);
        let mut r = record(n, "by-hand", samples[0].0, &plugins);
        let id = r.req.id;
        let success = r.tries.remove(0);
        r.tries.push(Try {
            upstream_ws: true,
            protocol: Protocol::Responses,
            rule: 20,
            ttft_ms,
            events: tap.into_events().0,
            ..success.clone()
        });
        r.tries.push(Try { seq: 2, ..success });
        store.submit(r);
        store.write(|_| Ok(())).expect("written");
        let cost = store.read(|db| cost::of(db, id)).expect("of").expect("cost");
        assert_eq!((cost.state, cost.nano), (state, Some(samples[0].1)));
        let bill = store.read(|db| cost::bill(db, &plugins, id)).expect("bill");
        assert_eq!(bill[0]["state"], first);
        assert_eq!(bill[0]["usd"], if ttft_ms.is_none() { json!(0.0) } else { Value::Null });
        if ttft_ms.is_none() {
            assert_eq!(bill[0]["note"][0]["key"], "bill.free");
        }
        assert_eq!(bill[1]["state"], "ok");
    }
    let mut cut = record(11, "by-hand", &[], &plugins);
    cut.outcome = outcome::INCOMPLETE;
    cut.tries[0].rule = 15;
    let id = cut.req.id;
    store.submit(cut);
    store.write(|_| Ok(())).expect("written");
    let bill = store.read(|db| cost::bill(db, &plugins, id)).expect("bill");
    assert_eq!(bill[0]["state"], "unknown");
    assert_eq!(bill[0]["note"][0]["key"], "upstream.incomplete");

    const ZERO: &str = r#"{"type":"response.completed","response":{"usage":{"input_tokens":0,"output_tokens":0}}}"#;
    const TEXT: &str = r#"{"type":"response.output_text.delta","delta":"hi"}"#;
    const CREATED: &str = r#"{"type":"response.created","response":{"usage":{"input_tokens":100,"output_tokens":1}}}"#;
    const EMPTY: &str = r#"{"type":"response.completed","response":{"usage":{}}}"#;
    const UNRECOGNIZED: &str = r#"{"type":"response.incomplete","response":{"usage":{"other_tokens":1}}}"#;
    for (n, events, has_content, retry, usage_state, state, nano) in [
        (12, &[TEXT, ZERO][..], true, None, UsageState::Missing, CostState::Unknown, None),
        (13, &[][..], false, None, UsageState::Missing, CostState::Unknown, None),
        (14, &[EMPTY][..], false, None, UsageState::Missing, CostState::Unknown, None),
        (15, &[UNRECOGNIZED][..], false, None, UsageState::Missing, CostState::Unknown, None),
        (16, &[][..], false, Some(samples[0].0), UsageState::Missing, CostState::Partial, Some(samples[0].1)),
        (17, &[][..], false, Some(&[][..]), UsageState::Missing, CostState::Partial, None),
        (18, &[ZERO][..], false, None, UsageState::Complete, CostState::Ok, Some(0)),
        (19, &[ZERO][..], false, Some(&[][..]), UsageState::Complete, CostState::Partial, None),
        (20, &[CREATED, TEXT, ZERO][..], true, None, UsageState::Missing, CostState::Unknown, None),
        (21, &[CREATED, TEXT, EMPTY][..], true, None, UsageState::Missing, CostState::Unknown, None),
        (22, &[CREATED, TEXT, UNRECOGNIZED][..], true, None, UsageState::Missing, CostState::Unknown, None),
        (23, &[CREATED, ZERO][..], false, None, UsageState::Complete, CostState::Ok, Some(0)),
    ] {
        let mut r = record(n, "by-hand", events, &plugins);
        r.req.path = "/responses".into();
        r.req.protocol = Protocol::Responses;
        let t = &mut r.tries[0];
        t.protocol = Protocol::Responses;
        t.ttft_ms = has_content.then_some(1);
        if events.is_empty() {
            r.status = 502;
            r.outcome = outcome::ERROR;
            t.rule = uncertain::PREAMBLE;
        }
        if let Some(events) = retry {
            let next = Try {
                seq: 2,
                ttft_ms: (!events.is_empty()).then_some(1),
                rule: if events.is_empty() { uncertain::PREAMBLE } else { 0 },
                events: events.iter().map(|event| Bytes::from_static(event.as_bytes())).collect(),
                ..t.clone()
            };
            r.tries.push(next);
            if !events.is_empty() {
                r.status = 200;
                r.outcome = outcome::OK;
            }
        }
        let id = r.req.id;
        let parsed = parse(r.clone(), &secrets);
        assert_eq!(parsed.tries[0].usage_state, usage_state);
        store.submit(r);
        store.write(|_| Ok(())).expect("written");
        let cost = store.read(|db| cost::of(db, id)).expect("of").expect("cost");
        assert_eq!((cost.state, cost.nano), (state, nano));
        let bill = store.read(|db| cost::bill(db, &plugins, id)).expect("bill");
        if usage_state == UsageState::Missing {
            assert_eq!(bill[0]["state"], "unknown");
            assert_eq!(bill[0]["usd"], Value::Null);
        } else {
            assert_eq!(bill[0]["state"], "ok");
            assert_eq!(bill[0]["usd"], json!(0.0));
        }
    }

    // 上游没给全用量，按内容估：字节数 ÷ 4 向上取整。两种请求正文的文字都是 400 字节，折 100 个输入：
    // 7（模型名）+ 4（user）+ 389；7 + 4 + 4（text）+ 369 + 9（image_url）+ 3（url）+ 4（file），两段图片数据不计。
    let plain = json!({"model":"by-hand","messages":[{"role":"user","content":format!("{}a", "a ".repeat(194))}]}).to_string();
    let image = json!({"model":"by-hand","messages":[{"role":"user","content":[
        {"type":"text","text":format!("{}a", "a ".repeat(184))},
        {"type":"image_url","image_url":{"url":format!("data:image/png;base64,{}", "A".repeat(900))}},
        {"type":"file","data":"iVBOR/+0".repeat(250)}]}]}).to_string();
    // “你好”6 字节，思考写了两遍只算一遍 5 字节，工具参数 9 字节，共 20 字节，折 5 个输出。
    const REPLY: &str = r#"{"choices":[{"delta":{"content":"\u4f60\u597d","reasoning_content":"abcde","reasoning":"abcde",
        "tool_calls":[{"function":{"arguments":"{\"a\": 10}"}}]}}]}"#;
    let reply = REPLY.replace('\n', "");
    let start = r#"{"type":"message_start","message":{"usage":{"input_tokens":1000,"output_tokens":1}}}"#;
    let text = r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"abcdefghijklmnopqrst"}}"#;
    let stop = r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#;
    let whole = r#"{"choices":[{"message":{"content":"abcdefghijklmnopqrst"},"finish_reason":"stop"}]}"#;
    let before = r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":60,"completion_tokens":1}}"#;
    let empty = r#"{"choices":[{"delta":{"role":"assistant","content":""}}]}"#;
    for (n, protocol, body, events, result, session, tokens, state, nano) in [
        // 取消：100×3 + 5×15 = 375
        (36, Protocol::Chat, &plain, &[reply.as_str()][..], outcome::CANCELED, 0, (100, 0, 5), CostState::Partial, Some(375_000)),
        // 断流，报过输入：1000×3 + 5×15 = 3075
        (37, Protocol::Messages, &plain, &[start, text][..], outcome::INCOMPLETE, 0, (1000, 0, 5), CostState::Partial, Some(3_075_000)),
        // 成功却没给用量，流式和非流式
        (38, Protocol::Chat, &plain, &[reply.as_str(), stop][..], outcome::OK, 0, (100, 0, 5), CostState::Partial, Some(375_000)),
        (39, Protocol::Chat, &plain, &[whole][..], outcome::OK, 0, (100, 0, 5), CostState::Partial, Some(375_000)),
        // 没收到内容
        (40, Protocol::Chat, &plain, &[empty][..], outcome::CANCELED, 0, (0, 0, 0), CostState::Unknown, None),
        // 同一会话上一条的输入是 60：60×3 + 1×15 = 195，40×3 + 60×0.3 + 5×15 = 213
        (41, Protocol::Chat, &plain, &[before][..], outcome::OK, 7, (60, 0, 1), CostState::Ok, Some(195_000)),
        (42, Protocol::Chat, &plain, &[reply.as_str()][..], outcome::CANCELED, 7, (40, 60, 5), CostState::Partial, Some(213_000)),
        (43, Protocol::Chat, &image, &[reply.as_str()][..], outcome::CANCELED, 0, (100, 0, 5), CostState::Partial, Some(375_000)),
    ] {
        let mut scan = Scan::new(false);
        // 切在图片数据中间，跨块也要认得出来。
        let (left, right) = body.as_bytes().split_at(body.len() - (body.len() / 2).min(1500));
        scan.feed(left).expect("scan");
        scan.feed(right).expect("scan");
        let mut r = record(n, "by-hand", &[], &plugins);
        r.req.protocol = protocol;
        r.req.facts = scan.facts(&secrets);
        (r.req.facts.session, r.req.facts.session_known) = (session, session != 0);
        r.outcome = result;
        let t = &mut r.tries[0];
        t.protocol = protocol;
        if events == [whole] {
            t.transport = Transport::Http;
            t.events = vec![Bytes::from_static(whole.as_bytes())];
        } else {
            let mut tap = Tap::new(protocol);
            for event in events {
                tap.feed(&Bytes::from(format!("data: {event}\n\n")));
            }
            t.ttft_ms = tap.content().then_some(1);
            t.received = tap.received();
            (t.events, t.partial) = tap.into_events();
        }
        let id = r.req.id;
        store.submit(r);
        store.write(|_| Ok(())).expect("written");
        let cost = store.read(|db| cost::of(db, id)).expect("of").expect("cost");
        assert_eq!((cost.state, cost.nano), (state, nano), "case {n}");
        let rows = list(&page);
        let usage = rows.iter().find(|r| r.id == id).expect("estimated").usage;
        assert_eq!((usage.input, usage.cache_read, usage.output), tokens, "case {n}");
    }

    for (n, send, status, rule, result, state, nano, usd) in [
        (24, HeaderSend::Http, 0, 0, outcome::CANCELED, CostState::Unknown, None, Value::Null),
        (25, HeaderSend::NotSent, 0, 0, outcome::CANCELED, CostState::Ok, Some(0), json!(0.0)),
        (26, HeaderSend::NotSent, 0, 17, outcome::ERROR, CostState::Ok, Some(0), json!(0.0)),
        (27, HeaderSend::NotSent, 0, 18, outcome::ERROR, CostState::Ok, Some(0), json!(0.0)),
        (28, HeaderSend::Unknown, 0, uncertain::FIRST_EVENT, outcome::ERROR, CostState::Unknown, None, Value::Null),
        (29, HeaderSend::Websocket, 200, uncertain::PREAMBLE, outcome::ERROR, CostState::Unknown, None, Value::Null),
        (30, HeaderSend::Unknown, 0, uncertain::TIMEOUT, outcome::ERROR, CostState::Unknown, None, Value::Null),
        (31, HeaderSend::Http, 408, uncertain::REQUEST_TIMEOUT, outcome::ERROR, CostState::Unknown, None, Value::Null),
        (32, HeaderSend::NotSent, 0, uncertain::FIRST_EVENT, outcome::ERROR, CostState::Ok, Some(0), json!(0.0)),
    ] {
        let mut r = record(n, "by-hand", &[], &plugins);
        r.outcome = result;
        r.status = if result == outcome::CANCELED { 0 } else { 502 };
        let attempt = &mut r.tries[0];
        attempt.status = status;
        attempt.rule = rule;
        attempt.ttft_ms = None;
        attempt.head_send = send;
        let id = r.req.id;
        store.submit(r);
        store.write(|_| Ok(())).expect("written");
        let cost = store.read(|db| cost::of(db, id)).expect("of").expect("cost");
        assert_eq!((cost.state, cost.nano), (state, nano));
        let bill = store.read(|db| cost::bill(db, &plugins, id)).expect("bill");
        assert_eq!(bill[0]["state"], json!(state));
        assert_eq!(bill[0]["usd"], usd);
    }

    for (n, op, status, result, rollback, state) in [
        (33, operation::TASK_QUERY, 200, outcome::OK, false, CostState::Ok),
        (34, operation::GENERATE, 200, outcome::ERROR, true, CostState::Unknown),
        (35, operation::GENERATE, 101, outcome::CANCELED, false, CostState::Unknown),
    ] {
        let mut r = record(n, "by-hand", &[], &plugins);
        r.req.operation = op;
        r.outcome = result;
        r.status = if rollback { 502 } else { status };
        r.tries[0].status = status;
        r.tries[0].ttft_ms = None;
        r.tries[0].head_send = if status == 101 { HeaderSend::Websocket } else { HeaderSend::Http };
        if rollback {
            let created = r.tries[0].clone();
            r.tries.push(Try { seq: 2, why: "attempt.session_rollback", ..created });
        }
        let id = r.req.id;
        let nano = (state == CostState::Ok).then_some(0);
        store.submit(r);
        store.write(|_| Ok(())).expect("written");
        let cost = store.read(|db| cost::of(db, id)).expect("of").expect("cost");
        assert_eq!((cost.state, cost.nano), (state, nano));
        let bill = store.read(|db| cost::bill(db, &plugins, id)).expect("bill");
        assert_eq!(bill.len(), 1 + usize::from(rollback));
        assert_eq!(bill[0]["state"], json!(state));
        if rollback {
            assert_eq!(bill[1]["state"], "ok");
            assert_eq!(bill[1]["usd"], json!(0.0));
        }
    }

    // 基准时间是周五 08:00 UTC，10:00 起为空闲时段。
    for (hour, peak, key) in [
        (0, Some(true), "bill.peak"),
        (2, None, "bill.off_peak"),
        (21 * 24, None, "bill.off_peak"),
    ] {
        let r = record(1000 + hour * HOUR as u64, "deepseek-flash", samples[0].0, &plugins);
        let id = r.req.id;
        store.submit(r);
        store.write(|_| Ok(())).expect("written");
        let rows = list(&page);
        let row = rows.iter().find(|r| r.id == id).expect("timed rate");
        assert_eq!((row.cost_peak, row.cost_over), (peak, None));
        let bill = store.read(|db| cost::bill(db, &plugins, id)).expect("bill");
        assert_eq!(bill[0]["note"][0]["key"], key);
    }

    store.close();
    drop(store);

    let usage = json!({"total_input_tokens":1200, "total_cached_tokens":200, "total_tool_use_tokens":7,
        "total_output_tokens":80, "total_thought_tokens":20, "total_tokens":1307});
    let full = (1007, 200, 100, 20);
    let sse = |kind: &str, data: Value| format!("event: {kind}\ndata: {data}\n\n");
    let created = |id: &str| sse("interaction.created", json!({"interaction":{"id":id,"status":"in_progress"}}));
    let status = sse("interaction.status_update", json!({"usage":{"total_input_tokens":1400,"total_output_tokens":1}}));
    let stop = sse("step.stop", json!({"usage":{"total_input_tokens":1200,"total_output_tokens":4},
        "step_usage":{"total_input_tokens":9999,"total_output_tokens":99}}));
    let delta = sse("step.delta", json!({"delta":{"type":"text","text":"hi"},
        "metadata":{"total_usage":{"total_input_tokens":1000,"total_output_tokens":9,"total_thought_tokens":1}}}));
    // 事件的形状照官方 OpenAPI。这几种都不是模型的内容，标注里的 text 也不是。
    let blank = [
        sse("step.start", json!({"index":0,"step":{"type":"user_input","content":[{"type":"text","text":"hi"}]}})),
        sse("step.start", json!({"index":1,"step":{"type":"model_output"}})),
        sse("step.delta", json!({"index":1,"delta":{"type":"thought_signature","signature":"c2ln"}})),
        sse("step.delta", json!({"index":1,"delta":{"type":"text_annotation_delta","annotations":[{"type":"word_info","text":"hi"}]}})),
        delta.replace("\"hi\"", "\"\""),
    ].concat();
    let thought = sse("step.delta", json!({"index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":"hm"}}}));
    let opening = sse("step.start", json!({"index":0,"step":{"type":"model_output","content":[{"type":"text","text":"hi"}]}}));
    let call = sse("step.start", json!({"index":0,"step":{"type":"function_call","id":"call-1","name":"now","arguments":{}}}));
    let completed = sse("interaction.completed", json!({"event_type":"interaction.completed", "interaction":{
        "id":"i-complete", "status":"requires_action", "steps":[{"type":"model_output","text":"x".repeat(300_000)}], "usage":usage}}));
    let canceled = sse("interaction.cancelled", json!({"event_type":"interaction.cancelled", "interaction_id":"i-canceled", "usage":usage}));
    let unary = json!({"id":"i-unary","status":"completed","usage":usage}).to_string();
    let unstored = json!({"id":"i-unstored","status":"completed","usage":{
        "total_input_tokens":2,"total_cached_tokens":5,"total_tool_use_tokens":4,"total_output_tokens":3}}).to_string();
    let background = json!({"id":"i-background","status":"in_progress"}).to_string();
    let cases = [
        (false, true, unary, UsageState::Complete, CostState::Ok, full, Some(4_581_000)),
        (false, false, unstored, UsageState::Complete, CostState::Ok, (1, 5, 3, 0), Some(49_500)),
        (true, true, format!("{}{status}{stop}{delta}{completed}", created("i-complete")), UsageState::Complete, CostState::Ok, full, Some(4_581_000)),
        (true, true, format!("{}{status}{stop}", created("i-stop")), UsageState::Partial, CostState::Partial, (1200, 0, 4, 0), Some(3_660_000)),
        (true, true, format!("{}{status}{stop}{delta}", created("i-delta")), UsageState::Partial, CostState::Partial, (1000, 0, 10, 1), Some(3_150_000)),
        // 空增量照样记用量和费用，只是没有首字。
        (true, true, format!("{}{status}{stop}{blank}", created("i-blank")), UsageState::Partial, CostState::Partial, (1000, 0, 10, 1), Some(3_150_000)),
        (true, true, format!("{}{call}{completed}", created("i-call")), UsageState::Complete, CostState::Ok, full, Some(4_581_000)),
        (true, true, format!("{}{thought}{completed}", created("i-thought")), UsageState::Complete, CostState::Ok, full, Some(4_581_000)),
        (true, true, format!("{}{opening}{completed}", created("i-opening")), UsageState::Complete, CostState::Ok, full, Some(4_581_000)),
        (true, true, format!("{}{canceled}", created("i-canceled")), UsageState::Complete, CostState::Ok, full, Some(4_581_000)),
        (false, true, background, UsageState::Missing, CostState::Unknown, (0, 0, 0, 0), None),
    ];
    let rt = Runtime::new().expect("runtime");
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).expect("bind");
    let upstream = format!("http://{}/v1beta", listener.local_addr().expect("addr"));
    let replies: Vec<_> = cases.iter().map(|(stream, _, body, ..)| (*stream, Bytes::copy_from_slice(body.as_bytes()))).collect();
    let mut serve_interactions = rt.spawn(async move {
        let replies = Mutex::new(replies.into_iter());
        while replies.lock().expect("replies").len() != 0 {
            let (socket, _) = listener.accept().await.expect("accept");
            let replies = &replies;
            let service = service_fn(move |request: Request<Incoming>| async move {
                if request.method() == Method::HEAD {
                    return Ok::<_, Infallible>(Response::new(Full::new(Bytes::new())));
                }
                // 后台余额、倍率探测用 GET，404 表示假上游没有这些接口。
                if request.method() == Method::GET {
                    let mut response = Response::new(Full::new(Bytes::new()));
                    *response.status_mut() = StatusCode::NOT_FOUND;
                    return Ok(response);
                }
                assert_eq!(request.method(), Method::POST);
                assert_eq!(request.uri().path(), "/v1beta/interactions");
                request.into_body().collect().await.expect("read request");
                let (stream, reply) = replies.lock().expect("replies").next().expect("interaction reply");
                let response = Response::builder()
                    .header("content-type", if stream { "text/event-stream" } else { "application/json" })
                    .body(Full::new(reply)).expect("response");
                Ok(response)
            });
            http1::Builder::new().keep_alive(false).serve_connection(TokioIo::new(socket), service).await.expect("serve interaction");
        }
    });
    let interaction_dir = dir.join("interactions");
    std::fs::create_dir_all(&interaction_dir).expect("dir");
    std::fs::write(interaction_dir.join("config.toml"), "[feature.cost.prices]\nby-hand = '3/15/0.3/3.75/6'\n").expect("config");
    let gateway = Gateway::start(interaction_dir, Some("127.0.0.1:0".into())).expect("start");
    let admin = |method: &str, path: &str, body: String| ask(&rt, &gateway, method, path, body);
    let upstream_added = admin("POST", "/api/upstreams", json!({
        "name": "interactions", "base_url":upstream, "key":"fixture-key",
        "discovery":{"base_url":upstream,"vendor":"other","models":["by-hand"],"quota":[],
            "latency_ms":null,"checked_at_ms":0,"endpoints":[{"protocol":"gemini","status":"yes","prefix":upstream,"reason":{"key":"detect.manual"}}]}
    }).to_string());
    let channel = upstream_added["id"].as_u64().expect("channel id");
    // 默认列表也含后台请求，只等这组交互的记录写入。
    let requests = format!("/api/requests?origin=client&protocol=gemini&channel={channel}");
    let client = admin("GET", "/api/clients/default/key", String::new());
    let auth = client["key"].as_str().expect("key");
    let url = gateway.url();
    let (gateway_base, _) = url.split_once("/#t=").expect("url");
    let mut fixture_finished = false;
    for (n, (stream, stored, reply, state, price, tokens, amount)) in cases.into_iter().enumerate() {
        let request = Request::post(format!("{gateway_base}/v1beta/interactions")).header("x-goog-api-key", auth)
            .header("content-type", "application/json")
            .body(Bytes::from(json!({"model":"by-hand","input":"hi","stream":stream,"store":stored,
                "background":state == UsageState::Missing}).to_string()).into()).expect("request");
        let (status, received) = rt.block_on(async {
            let receive = async {
                let response = http_client().request(request).await.expect("send");
                let status = response.status();
                (status, response.into_body().collect().await.expect("read").to_bytes())
            };
            tokio::pin!(receive);
            tokio::select! {
                biased;
                // 先检查假上游的断言，避免只看到网关返回的 502。
                result = &mut serve_interactions, if !fixture_finished => {
                    result.expect("interaction fixture");
                    fixture_finished = true;
                    receive.await
                }
                result = &mut receive => result,
            }
        });
        assert_eq!(status, 200, "interaction {n}: {}", String::from_utf8_lossy(&received));
        assert!(received.starts_with(reply.as_bytes()));
        let start = Instant::now();
        let id = loop {
            let page = admin("GET", &requests, String::new());
            let items = page["items"].as_array().expect("items");
            if items.len() > n {
                break items[0]["id"].as_u64().expect("id");
            }
            assert!(start.elapsed() < Duration::from_secs(5), "request {n} was not recorded");
            std::thread::sleep(Duration::from_millis(5));
        };
        let detail = admin("GET", &format!("/api/requests/{id}"), String::new());
        let (input, cache_read, output, reasoning) = tokens;
        assert_eq!(detail["usage"], json!({"input":input,"cache_read":cache_read,"cache_write":0,
            "cache_write_1h":0,"output":output,"reasoning":reasoning}));
        assert_eq!(detail["tries"][0]["usage_state"], json!(state));
        // 文字、思考和无参数的工具调用有首字，空增量、标注、累计用量和结束事件没有。
        let text = reply.contains(&delta) || reply.contains(&opening);
        let first = text || reply.contains(&call) || reply.contains(&thought);
        assert_eq!((detail["ttft_ms"].is_number(), detail["first_text_ms"].is_number()), (first, text), "{detail}");
        assert_eq!((detail["cost_state"].clone(), detail["cost_usd"].as_f64().map(nano)), (json!(price), amount));
    }
    if !fixture_finished {
        rt.block_on(serve_interactions).expect("interaction fixture");
    }
    gateway.shutdown();

    names_fold_to_the_priced_model(&dir.join("gateway"));
    only_believable_prices_are_used(&dir.join("saved"), &site);
    std::fs::remove_dir_all(&dir).expect("clean");
}
