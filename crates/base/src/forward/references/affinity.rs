//! 仅限实际签发端点的负载均衡 Cookie，不保留客户端 Cookie。
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use hyper::{HeaderMap, Uri};
use hyper::header::{HeaderValue, SET_COOKIE};
use tokio::time::Instant;

pub struct Affinity {
    endpoint: Uri,
    authorization: [u8; 32],
    until: Instant,
    value: HeaderValue,
}

impl Affinity {
    fn authorization(request: &HeaderMap) -> Option<[u8; 32]> {
        let values = request.get_all(hyper::header::AUTHORIZATION);
        let mut values = values.iter();
        let value = values.next()?.to_str().ok()?;
        if value.trim().is_empty() || values.next().is_some() { return None; }
        Some(crate::sha256(value))
    }

    pub fn capture(url: &str, request: &HeaderMap, headers: &HeaderMap) -> Option<Arc<Self>> {
        if !headers.contains_key(SET_COOKIE) { return None; }
        let endpoint: Uri = url.parse().ok()?;
        let mut parts = [None, None];
        let mut ttl = Duration::from_secs(1800);
        for header in headers.get_all(SET_COOKIE) {
            let mut fields = header.to_str().ok()?.split(';').map(str::trim);
            let pair = fields.next()?;
            let Some((name, value)) = pair.split_once('=') else { continue };
            let index = match name { "__oailb" => 0, "__cflb" => 1, _ => continue };
            if parts[index].is_some() || header.as_bytes().len() > 8192 || value.is_empty()
                || !value.bytes().all(|b| matches!(b, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e)) {
                return None;
            }
            for field in fields {
                let (key, arg) = field.split_once('=').unwrap_or((field, ""));
                if key.eq_ignore_ascii_case("secure") && endpoint.scheme_str() != Some("https") { return None; }
                if key.eq_ignore_ascii_case("domain") {
                    let host = endpoint.host()?.to_ascii_lowercase();
                    let domain = arg.trim_start_matches('.').to_ascii_lowercase();
                    if domain.is_empty() || !(host == domain || host.ends_with(&format!(".{domain}"))) { return None; }
                }
                if key.eq_ignore_ascii_case("path") {
                    let rest = endpoint.path().strip_prefix(arg)?;
                    if !arg.starts_with('/') || !(rest.is_empty() || arg.ends_with('/') || rest.starts_with('/')) { return None; }
                }
                if key.eq_ignore_ascii_case("max-age") { ttl = ttl.min(Duration::from_secs(arg.parse().ok()?)); }
                if key.eq_ignore_ascii_case("expires") {
                    ttl = ttl.min(httpdate::parse_http_date(arg).ok()?.duration_since(SystemTime::now()).ok()?);
                }
            }
            parts[index] = Some(pair);
        }
        let pairs: Vec<_> = parts.into_iter().flatten().collect();
        if pairs.is_empty() || ttl.is_zero() { return None; }
        let mut value = HeaderValue::from_str(&pairs.join("; ")).ok()?;
        value.set_sensitive(true);
        Some(Arc::new(Self { endpoint, authorization: Self::authorization(request)?, value, until: Instant::now() + ttl }))
    }

    pub fn cookie(&self, url: &Uri, request: &HeaderMap) -> Option<HeaderValue> {
        (self.until > Instant::now() && self.endpoint.scheme() == url.scheme()
            && self.endpoint.authority() == url.authority() && self.endpoint.path_and_query() == url.path_and_query()
            && self.authorization == Self::authorization(request)?)
            .then(|| self.value.clone())
    }
}
