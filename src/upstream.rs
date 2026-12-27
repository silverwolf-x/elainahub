use std::time::Duration;

use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioTimer};

use crate::upload::SendBody;

pub type HttpClient = Client<HttpsConnector<HttpConnector>, SendBody>;

/// 每个代理地址一个连接池。
pub struct Upstreams {
    direct: HttpClient,
}

impl Upstreams {
    pub fn new() -> Upstreams {
        Upstreams { direct: http_client() }
    }

    /// 空串是直连。代理用不了时报错，绝不改走直连，否则真实 IP 会泄漏。
    pub fn client(&self, proxy: &str) -> Result<HttpClient, String> {
        if proxy.is_empty() { Ok(self.direct.clone()) } else { Err("这个版本还不支持代理".into()) }
    }
}

impl Default for Upstreams {
    fn default() -> Upstreams {
        Upstreams::new()
    }
}

pub fn http_client() -> HttpClient {
    let mut http = HttpConnector::new();
    http.set_nodelay(true);
    http.enforce_http(false);
    http.set_connect_timeout(Some(Duration::from_secs(10)));
    let https = HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
        .expect("aws-lc-rs supports the default TLS versions")
        .https_or_http()
        .enable_http1()
        .wrap_connector(http);
    Client::builder(TokioExecutor::new())
        .pool_idle_timeout(Duration::from_secs(300))
        .pool_timer(TokioTimer::new())
        .build(https)
}
