//! 坏了会无声地丢失用户账号的那一件事：刷新令牌只能用一次，新的必须先存好再用。
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base::accounts::Pool;
use base::config::Channel;
use base::forward::upstream::Upstreams;
use base::secrets::Secrets;
use base::types::{
    AccountConfig, AccountKind, AccountStatus, Discovery, HealthRow, OAuthTokens, Protocol, Secret, Strategy,
};
use hyper::HeaderMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

/// 每次都换一个新的刷新令牌，慢一点，让并发的请求撞在一起。拿新令牌再刷新就说它作废了。
/// 查用量先通知 `asked`，等 `answer` 才回复。
async fn token_server(listener: TcpListener, hits: Arc<AtomicUsize>, asked: Arc<Notify>, answer: Arc<Notify>) {
    loop {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let (hits, asked, answer) = (hits.clone(), asked.clone(), answer.clone());
        tokio::spawn(async move {
            let mut request = Vec::new();
            let (status, body) = loop {
                assert_ne!(stream.read_buf(&mut request).await.expect("read"), 0, "请求不完整");
                let text = String::from_utf8_lossy(&request);
                if text.starts_with("GET ") && text.contains("\r\n\r\n") {
                    if text.starts_with("GET /codex/usage ") {
                        asked.notify_one();
                        answer.notified().await;
                    }
                    let window = r#"{"used_percent":1,"limit_window_seconds":18000}"#;
                    break ("200 OK", format!(r#"{{"rate_limit":{{"primary_window":{window}}}}}"#));
                }
                if text.contains("refresh_token=refresh-1") {
                    break ("400 Bad Request", r#"{"error":"invalid_grant"}"#.to_owned());
                }
                if text.contains("refresh_token=old-refresh") {
                    let hit = hits.fetch_add(1, SeqCst) + 1;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let tokens = format!(
                        r#"{{"access_token":"access-{hit}","refresh_token":"refresh-{hit}","expires_in":3600}}"#
                    );
                    break ("200 OK", tokens);
                }
            };
            let head = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
            stream.write_all((head + &body).as_bytes()).await.expect("write");
            stream.shutdown().await.expect("shutdown");
            // 请求没读完就关，Windows 会发 RST，对方连回复都收不到。
            while stream.read_buf(&mut request).await.is_ok_and(|n| n > 0) {}
        });
    }
}

#[test]
fn many_requests_refresh_once_and_save_first() {
    elainahub::init();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).expect("bind");
    let address = listener.local_addr().expect("address");
    // SAFETY: CI 让每个测试各占一个进程，运行时的线程都还没有读过环境变量。
    unsafe { std::env::set_var("ELAINAHUB_TEST_ENDPOINT", format!("http://{address}")) };
    let hits = Arc::new(AtomicUsize::new(0));
    let (asked, answer) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    runtime.spawn(token_server(listener, hits.clone(), asked.clone(), answer.clone()));

    let dir = super::tmp().join(format!("accounts-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let secrets = Arc::new(Secrets::open(&dir, Arc::default()).expect("secrets"));
    let expired = OAuthTokens {
        access: "old-access".into(),
        refresh: "old-refresh".into(),
        expires_at_ms: 1,
        subject: "acct".into(),
        email: String::new(),
        plan: String::new(),
        origin: String::new(),
    };
    secrets.put("account.1", Secret::OAuth(expired)).expect("put");
    let discovery = Discovery {
        base_url: String::new(),
        vendor: String::new(),
        endpoints: Vec::new(),
        models: Vec::new(),
        messages_web_search: None,
        quota: Vec::new(),
        latency_ms: None,
        checked_at_ms: 0,
    };
    let account = AccountConfig {
        id: 1,
        label: String::new(),
        kind: AccountKind::Codex,
        secret: "secret:account.1".into(),
        enabled: true,
        priority: 0,
        concurrency: 1,
        rpm: 0,
        proxy: String::new(),
        headers: BTreeMap::new(),
        note: String::new(),
    };
    let channel = Channel {
        id: 1,
        name: "codex".into(),
        enabled: true,
        own_enabled: true,
        preset: String::new(),
        compact: Default::default(),
        strategy: Strategy::default(),
        sticky: true,
        websocket: false,
        stream_timeout: 180,
        own_stream_timeout: None,
        first_timeout: 120,
        own_first_timeout: None,
        retry_codes: Default::default(),
        pass_codes: Default::default(),
        own_strategy: None,
        own_sticky: None,
        proxy: String::new(),
        allow_private: false,
        wallet: None,
        aliases: BTreeMap::new(),
        accounts: vec![account],
        base_url: String::new(),
        discovery,
        models_written: false,
        web_search: BTreeMap::new(),
        hidden: Vec::new(),
        spend: Default::default(),
    };
    let pool = Arc::new(Pool::new(secrets.clone(), Arc::new(Upstreams::new())));
    pool.sync(std::slice::from_ref(&channel), "", 3);
    {
        use base::accounts::InFlight;
        let account = pool.get(1).expect("account");
        let normal = InFlight::take(&account, 0, 0).expect("regular slot");
        let review = InFlight::take(&account, 0, 1).expect("reserved slot");
        assert!(InFlight::take(&account, 0, 0).is_none());
        assert!(InFlight::take(&account, 0, 1).is_none());
        drop(normal);
        assert!(InFlight::take(&account, 0, 1).is_none());
        drop(review);
        assert_eq!(account.inflight(), 0);
    }
    // 照数据库的做法收停用记录：disabled 为真是存，否则是删。
    let rows = Arc::new(Mutex::new(BTreeMap::new()));
    let kept = rows.clone();
    pool.keep_health(Vec::new(), move |row: HealthRow| {
        let mut rows = kept.lock().expect("rows");
        if row.disabled {
            rows.insert(row.key.clone(), row);
        } else {
            rows.remove(&row.key);
        }
    });

    let requests: Vec<_> = (0..50)
        .map(|_| {
            let (pool, secrets) = (pool.clone(), secrets.clone());
            runtime.spawn(async move {
                let auth = pool.auth(&pool.get(1).expect("account")).await.expect("auth");
                let Some(Secret::OAuth(saved)) = secrets.get("account.1") else { panic!("令牌不见了") };
                assert_eq!(saved.refresh, "refresh-1", "新令牌还没存好就用上了");
                let mut headers = HeaderMap::new();
                auth.apply(Protocol::Responses, &mut headers);
                assert_eq!(headers["authorization"], "Bearer access-1");
            })
        })
        .collect();
    for request in requests {
        runtime.block_on(request).expect("request");
    }
    assert_eq!(hits.load(SeqCst), 1);
    let reopened = Secrets::open(&dir, Arc::default()).expect("reopen");
    let Some(Secret::OAuth(kept)) = reopened.get("account.1") else { panic!("重新打开后令牌不见了") };
    assert_eq!(kept.refresh, "refresh-1", "新令牌没有存到磁盘");

    // 查用量还没回来时账号被停用，回来后恢复了：重启后不能又变回停用。
    let usage = {
        let pool = pool.clone();
        runtime.spawn(async move { pool.usage(1).await })
    };
    runtime.block_on(asked.notified());
    runtime.block_on(pool.refresh(1)).expect_err("作废的令牌应该刷新失败");
    assert_eq!(rows.lock().expect("rows").len(), 1, "停用没有存下来");
    answer.notify_one();
    runtime.block_on(usage).expect("join").expect("usage");
    let restarted = Pool::new(secrets.clone(), Arc::new(Upstreams::new()));
    restarted.sync(std::slice::from_ref(&channel), "", 3);
    let saved = rows.lock().expect("rows").values().cloned().collect();
    restarted.keep_health(saved, |_| {});
    assert!(matches!(restarted.views(&channel)[0].status, AccountStatus::Ready), "重启后又停用了");
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
