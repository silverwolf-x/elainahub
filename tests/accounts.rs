//! 坏了会无声地丢失用户账号的那一件事：刷新令牌只能用一次，新的必须先存好再用。
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use elainahub::accounts::Pool;
use elainahub::config::{AccountConfig, Channel};
use elainahub::secrets::Secrets;
use elainahub::types::{AccountKind, Discovery, OAuthTokens, Protocol, Secret, Strategy};
use elainahub::upstream::Upstreams;
use hyper::HeaderMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 每次都换一个新的刷新令牌，慢一点，让并发的请求撞在一起。
async fn token_server(listener: TcpListener, hits: Arc<AtomicUsize>) {
    loop {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let hits = hits.clone();
        tokio::spawn(async move {
            let mut request = Vec::new();
            while !String::from_utf8_lossy(&request).contains("refresh_token=old-refresh") {
                assert_ne!(stream.read_buf(&mut request).await.expect("read"), 0, "请求里没有旧的刷新令牌");
            }
            let hit = hits.fetch_add(1, SeqCst) + 1;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let body =
                format!(r#"{{"access_token":"access-{hit}","refresh_token":"refresh-{hit}","expires_in":3600}}"#);
            let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
            stream.write_all((head + &body).as_bytes()).await.expect("write");
            stream.shutdown().await.expect("shutdown");
            // 请求没读完就关，Windows 会发 RST，对方连回复都收不到。
            while stream.read_buf(&mut request).await.is_ok_and(|n| n > 0) {}
        });
    }
}

#[test]
fn many_requests_refresh_once_and_save_first() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).expect("bind");
    let address = listener.local_addr().expect("address");
    // SAFETY: 这个文件只有一个测试，运行时的线程都还没有读过环境变量。
    unsafe { std::env::set_var("ELAINAHUB_TEST_ENDPOINT", format!("http://{address}")) };
    let hits = Arc::new(AtomicUsize::new(0));
    runtime.spawn(token_server(listener, hits.clone()));

    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("accounts-{}", std::process::id()));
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
        quota: Vec::new(),
        hidden_tokens: None,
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
        weight: 1,
        concurrency: 0,
        rpm: 0,
        proxy: String::new(),
        headers: BTreeMap::new(),
    };
    let channel = Channel {
        id: 1,
        name: "codex".into(),
        enabled: true,
        preset: String::new(),
        priority: 0,
        weight: 1,
        strategy: Strategy::default(),
        sticky: true,
        proxy: String::new(),
        allow_private: false,
        price_permille: 1000,
        aliases: BTreeMap::new(),
        accounts: vec![account],
        base_url: String::new(),
        discovery,
        hidden: Vec::new(),
    };
    let pool = Arc::new(Pool::new(secrets.clone(), Arc::new(Upstreams::new())));
    pool.sync(&[channel]);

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
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
