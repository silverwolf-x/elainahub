//! 连上游：代理、目标地址检查、连接池。
//! 取客户端 O(1)。地址检查只在新建连接时做，O(解析出的地址数)。
use std::collections::HashMap;
use std::error::Error;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use std::{fmt, io, iter, vec};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hyper::Uri;
use hyper::header::HeaderValue;
use hyper::rt::{Read, ReadBufCursor, Write};
use hyper_rustls::{ConfigBuilderExt, HttpsConnector, MaybeHttpsStream};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{Connected, Connection, HttpConnector};
use hyper_util::client::legacy::connect::dns::{GaiResolver, Name};
use hyper_util::client::legacy::connect::proxy::{SocksV5, Tunnel};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use percent_encoding::percent_decode_str;
use rustls::{CertificateError, ClientConfig};
use tokio::net::{TcpSocket, TcpStream};
use tower_service::Service;

use crate::accounts::Account;
use crate::accounts::oauth;
use crate::config::Channel;
use crate::forward::upload::SendBody;
use crate::forward::ws;
use crate::said::{self, Said};
use crate::types::AccountKind;

/// 建连、代理握手和 TLS 加起来的上限。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
// 与 AxonHub 一样空闲 90 秒。64 条可容纳 50 并发的一整批 HTTP/1 连接。
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const IDLE_PER_HOST: usize = 64;
/// 代理的连接池多久不用就关。
const PROXY_KEEP: Duration = Duration::from_secs(600);
/// 明确要求直连，不沿用上一级的代理。
const DIRECT: &str = "direct";

/// 不在 169.254.0.0/16 里的云元数据地址：阿里云、Azure、Oracle。
const METADATA_V4: [Ipv4Addr; 3] =
    [Ipv4Addr::new(100, 100, 100, 200), Ipv4Addr::new(168, 63, 129, 16), Ipv4Addr::new(192, 0, 0, 192)];
/// 都在私网段里，打开「允许内网地址」也不放行。
const METADATA_V6: [Ipv6Addr; 7] = [
    // AWS：EC2 和 EKS Pod Identity。
    Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254),
    Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x23),
    // GCP、Oracle、Scaleway、Linode。
    Ipv6Addr::new(0xfd20, 0xce, 0, 0, 0, 0, 0, 0x254),
    Ipv6Addr::new(0xfd00, 0xc1, 0, 0, 0, 0, 0xa9fe, 0xa9fe),
    Ipv6Addr::new(0xfd00, 0x42, 0, 0, 0, 0, 0, 0x42),
    Ipv6Addr::new(0xfd00, 0xa9fe, 0xa9fe, 0, 0, 0, 0, 1),
    // OpenStack 和 Hetzner。
    Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0xa9fe, 0xa9fe),
];
/// 走代理时只看得到域名。
const METADATA_NAMES: [&str; 3] = ["metadata.google.internal", "metadata.goog", "metadata.tencentyun.com"];

type BoxError = Box<dyn Error + Send + Sync>;
type Tcp = TokioIo<TcpStream>;
/// 到第一跳的连接。只有 `https://` 代理会是加密的。
type Hop = MaybeHttpsStream<Tcp>;
type Connecting<T> = Pin<Box<dyn Future<Output = Result<T, BoxError>> + Send>>;

pub type HttpClient = Client<Connect, SendBody>;

/// 连接失败的原因。
#[derive(Debug)]
enum DialError {
    Rejected(Said),
    Unavailable(Said),
}

impl DialError {
    fn said(&self) -> &Said {
        match self {
            Self::Rejected(said) | Self::Unavailable(said) => said,
        }
    }
}

impl fmt::Display for DialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.said().text(said::DEFAULT))
    }
}

impl Error for DialError {}

/// 代理用不了。单独一个类型，好让人知道是哪个代理。
#[derive(Debug)]
struct ProxyDown {
    proxy: Arc<str>,
    why: Said,
}

impl ProxyDown {
    fn say(&self) -> Said {
        Said::new("upstream.proxy_down").with("proxy", &*self.proxy).with("why", self.why.clone())
    }
}

impl fmt::Display for ProxyDown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.say().text(said::DEFAULT))
    }
}

impl Error for ProxyDown {}

/// 这个错误出在代理上时，是哪个代理。
pub(crate) fn dead_proxy(error: &(dyn Error + 'static)) -> Option<String> {
    let own = error.downcast_ref::<ProxyDown>().map(|down| down.proxy.to_string());
    own.or_else(|| error.source().and_then(dead_proxy))
}

enum Reach {
    Public,
    Private,
    Metadata,
}

/// 一个客户端可以连哪些主机。每种一个连接池。
#[derive(Clone, Copy)]
enum Allow {
    Public,
    Private,
    /// 只连官方服务。登录账号用它，地址写成什么令牌都到不了别处。
    Official,
}

impl Allow {
    fn private(self) -> bool {
        match self {
            Allow::Public => false,
            Allow::Private => true,
            Allow::Official => oauth::endpoints().local,
        }
    }
}

/// 198.18.0.0/15 算公网：Clash 的 fake-ip 用这一段。
fn reach(ip: IpAddr) -> Reach {
    let ip = match ip.to_canonical() {
        // NAT64 里嵌着真正的 IPv4 地址。
        IpAddr::V6(v6) if v6.segments()[..6] == [0x64, 0xff9b, 0, 0, 0, 0] => {
            let [.., a, b, c, d] = v6.octets();
            IpAddr::V4(Ipv4Addr::new(a, b, c, d))
        }
        // 6to4 也嵌着一个。
        IpAddr::V6(v6) if v6.segments()[0] == 0x2002 => {
            let [_, _, a, b, c, d, ..] = v6.octets();
            IpAddr::V4(Ipv4Addr::new(a, b, c, d))
        }
        ip => ip,
    };
    let (metadata, private) = match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            let shared = a == 100 && (64..128).contains(&b);
            let local = a == 0 || v4.is_loopback() || v4.is_private() || v4.is_multicast() || v4.is_broadcast();
            (v4.is_link_local() || METADATA_V4.contains(&v4), shared || local)
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            let ranged = first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80 || v6.is_multicast();
            (METADATA_V6.contains(&v6), ranged || v6.is_loopback() || v6.is_unspecified())
        }
    };
    if metadata {
        Reach::Metadata
    } else if private {
        Reach::Private
    } else {
        Reach::Public
    }
}

fn rejected(key: &'static str, host: &str) -> DialError {
    DialError::Rejected(Said::new(key).with("host", host))
}

fn unresolved(host: &str) -> DialError {
    DialError::Unavailable(Said::new("upstream.unresolved").with("host", host))
}

pub(crate) fn permanent_connect_error(error: &(dyn Error + 'static)) -> bool {
    if let Some(error) = error.downcast_ref::<DialError>() {
        return matches!(error, DialError::Rejected(_));
    }
    if let Some(error) = error.downcast_ref::<rustls::Error>() {
        return matches!(error, rustls::Error::InvalidCertificate(_));
    }
    if let Some(error) = error.downcast_ref::<io::Error>() {
        return error.get_ref().is_some_and(|inner| permanent_connect_error(inner));
    }
    error.source().is_some_and(permanent_connect_error)
}

fn metadata(host: &str) -> DialError {
    rejected("upstream.metadata", host)
}

fn private(host: &str) -> DialError {
    rejected("upstream.private", host)
}

fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.octets()[0] == 100 && ip.octets()[1] & 0xC0 == 64,
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

/// 地址里写明了是本机或内网。用户自己填的，等于已经允许。
pub(crate) fn private_url(url: &str) -> bool {
    let host = url.parse::<Uri>().ok().and_then(|uri| Some(uri.host()?.trim_matches(['[', ']']).to_ascii_lowercase()));
    host.is_some_and(|host| match host.parse::<IpAddr>() {
        Ok(ip) => private_ip(ip),
        Err(_) => {
            !host.contains('.') || [".local", ".lan", ".internal", ".home.arpa"].iter().any(|s| host.ends_with(s))
        }
    })
}

fn named(host: &str, ip: IpAddr) -> String {
    if host.trim_matches(['[', ']']).parse() == Ok(ip) { host.to_owned() } else { format!("{host} ({ip})") }
}

fn check_ip(host: &str, ip: IpAddr, allow_private: bool) -> Result<(), DialError> {
    match reach(ip) {
        Reach::Metadata => Err(metadata(&named(host, ip))),
        Reach::Private if !allow_private => Err(private(&named(host, ip))),
        _ => Ok(()),
    }
}

/// 不解析域名就能判断的部分。走代理时域名由代理解析，只有这一道检查。
fn check_host(uri: &Uri, allow: Allow) -> Result<(), DialError> {
    let host = uri.host().unwrap_or_default();
    if matches!(allow, Allow::Official) && !oauth::is_official(uri) {
        return Err(rejected("upstream.official_only", host));
    }
    let allow_private = allow.private();
    let bare = host.trim_matches(['[', ']']).trim_end_matches('.').to_ascii_lowercase();
    if let Ok(ip) = bare.parse() {
        return check_ip(host, ip, allow_private);
    }
    if METADATA_NAMES.contains(&bare.as_str()) {
        return Err(metadata(host));
    }
    if !allow_private && (bare == "localhost" || bare.ends_with(".localhost")) {
        return Err(private(host));
    }
    // 顶级域名不会以数字开头。`127.1`、`0x7f000001` 这类写法能绕过上面的检查。
    if bare.rsplit('.').next().is_none_or(|last| last.is_empty() || last.as_bytes()[0].is_ascii_digit()) {
        return Err(rejected("upstream.host_invalid", host));
    }
    Ok(())
}

/// 解析域名，任何一个结果不许访问就整个拒绝。
#[derive(Clone)]
struct Checked {
    allow_private: bool,
}

impl Service<Name> for Checked {
    type Response = vec::IntoIter<SocketAddr>;
    type Error = BoxError;
    type Future = Connecting<Self::Response>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, name: Name) -> Self::Future {
        let allow_private = self.allow_private;
        Box::pin(async move {
            let host = name.as_str();
            let found = tokio::net::lookup_host((host, 0)).await;
            let found: Vec<SocketAddr> = found.map_err(|_| unresolved(host))?.collect();
            for address in &found {
                check_ip(host, address.ip(), allow_private)?;
            }
            Ok(found.into_iter())
        })
    }
}

/// 本机地址自己连，端口关着时马上失败；别的地址照旧交给 hyper-util。
#[derive(Clone)]
struct Nearby<R = GaiResolver>(HttpConnector<R>);

/// 目标写的是本机时，给出主机名和端口。
fn loopback(uri: &Uri) -> Option<(String, u16)> {
    let host = uri.host()?.trim_matches(['[', ']']);
    let local = host.parse::<IpAddr>().map_or_else(|_| host.eq_ignore_ascii_case("localhost"), |ip| ip.is_loopback());
    let usual = if uri.scheme_str() == Some("https") { 443 } else { 80 };
    local.then(|| (host.to_owned(), uri.port_u16().unwrap_or(usual)))
}

/// Windows 被拒绝后还会重发 SYN，127.0.0.1 要约 2 秒才报错。本机不会丢包，不用重发。
#[cfg(windows)]
fn no_syn_retry(socket: &TcpSocket) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawSocket;
    use std::ptr::null_mut;

    const SIO_TCP_INITIAL_RTO: u32 = 0x9800_0011;
    #[link(name = "ws2_32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn WSAIoctl(
            socket: usize, code: u32, input: *const c_void, input_size: u32, output: *mut c_void, output_size: u32,
            returned: *mut u32, overlapped: *mut c_void, completion: *mut c_void,
        ) -> i32;
    }

    // TCP_INITIAL_RTO_PARAMETERS：2 字节 Rtt，全 1 是沿用系统值；1 字节 MaxSynRetransmissions，
    // 0xfe 是 TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS；1 字节对齐。
    let wanted = [0xff_u8, 0xff, 0xfe, 0];
    let raw = socket.as_raw_socket() as usize;
    let input = (&raw const wanted).cast();
    let size = size_of_val(&wanted) as u32;
    let mut returned = 0;
    // SAFETY: 套接字在调用期间有效；输入指向上面的结构体，长度一致；同步调用，没有输出缓冲区。
    let done = unsafe {
        WSAIoctl(raw, SIO_TCP_INITIAL_RTO, input, size, null_mut(), 0, &mut returned, null_mut(), null_mut())
    };
    if done == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

async fn connect_local(address: SocketAddr) -> io::Result<TcpStream> {
    let socket = if address.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
    #[cfg(windows)]
    if let Err(why) = no_syn_retry(&socket) {
        log::warn!("关不掉 {address} 的 SYN 重发，端口关着时会多等几秒：{why}");
    }
    let stream = socket.connect(address).await?;
    if let Err(why) = stream.set_nodelay(true) {
        log::warn!("{address} 设不了 TCP_NODELAY：{why}");
    }
    Ok(stream)
}

impl<R> Service<Uri> for Nearby<R>
where
    HttpConnector<R>: Service<Uri, Response = Tcp>,
    <HttpConnector<R> as Service<Uri>>::Error: Error + Send + Sync + 'static,
    <HttpConnector<R> as Service<Uri>>::Future: Send + 'static,
{
    type Response = Tcp;
    type Error = BoxError;
    type Future = Connecting<Tcp>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.0.poll_ready(context).map_err(Into::into)
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let Some((host, port)) = loopback(&uri) else {
            let connecting = self.0.call(uri);
            return Box::pin(async move { Ok(connecting.await?) });
        };
        Box::pin(async move {
            let mut failed = None;
            let found = tokio::net::lookup_host((host.as_str(), port)).await?;
            for address in found.filter(|a| a.ip().is_loopback()) {
                match connect_local(address).await {
                    Ok(stream) => return Ok(TokioIo::new(stream)),
                    Err(why) => failed = Some(why),
                }
            }
            Err(failed.map_or_else(|| unresolved(&host).into(), BoxError::from))
        })
    }
}

#[derive(Clone)]
enum Via {
    Direct(Nearby<Checked>),
    /// `http://` 和 `https://` 代理，一律用 CONNECT。
    Http(Tunnel<HttpsConnector<Nearby>>),
    Socks(SocksV5<Nearby>),
}

/// 连到上游主机，还没有到上游的 TLS。
#[derive(Clone)]
struct Dial {
    via: Via,
    allow: Allow,
    /// 代理的地址，不含账号密码。
    proxy: Arc<str>,
}

impl Service<Uri> for Dial {
    type Response = Hop;
    type Error = BoxError;
    type Future = Connecting<Hop>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        if let Err(e) = check_host(&uri, self.allow) {
            return Box::pin(async move { Err(e.into()) });
        }
        let proxy = self.proxy.clone();
        match &mut self.via {
            Via::Direct(tcp) => {
                let connecting = tcp.call(uri);
                Box::pin(async move { Ok(MaybeHttpsStream::Http(connecting.await?)) })
            }
            Via::Http(tunnel) => {
                let connecting = tunnel.call(uri);
                Box::pin(async move { connecting.await.map_err(|e| proxy_error(&proxy, &e)) })
            }
            Via::Socks(tunnel) => {
                let connecting = tunnel.call(uri);
                Box::pin(
                    async move { connecting.await.map(MaybeHttpsStream::Http).map_err(|e| proxy_error(&proxy, &e)) },
                )
            }
        }
    }
}

/// 库没有导出代理错误的类型，只能认文字。认不出时退回笼统的说法。
fn proxy_error(proxy: &Arc<str>, error: &(dyn Error + 'static)) -> BoxError {
    let text = error.to_string();
    let has = |marks: &[&str]| marks.iter().any(|m| text.contains(m));
    let why = if has(&["underlying connection"]) {
        match reason(error) {
            Some(why) => Said::new("upstream.proxy_unreachable_why").with("why", why),
            None => Said::new("upstream.proxy_unreachable"),
        }
    } else if has(&["authorization required", "credentials", "authentication"]) {
        Said::new("upstream.proxy_login")
    } else if has(&["unsuccessful", "io error", "unexpected end"]) {
        Said::new("upstream.proxy_refused")
    } else {
        Said::new("upstream.proxy_failed")
    };
    Box::new(ProxyDown { proxy: proxy.clone(), why })
}

/// 到上游的完整连接，含 TLS，总时间不超过 `CONNECT_TIMEOUT`。
#[derive(Clone)]
pub struct Connect(HttpsConnector<Dial>);

/// HTTP/1 每次 checkout 时 capture_connection 克隆连接扩展，冻结发送前的写入进度。
/// 后续 get_extras 再克隆时保留原快照。每次写入 O(1)，每条物理连接 O(1) 空间。
struct Writes {
    bytes: Arc<AtomicU64>,
    start: Option<u64>,
}

impl Clone for Writes {
    fn clone(&self) -> Self {
        Self { bytes: self.bytes.clone(), start: self.start.or_else(|| Some(self.bytes.load(Relaxed))) }
    }
}

pub(crate) fn unwritten(capture: &hyper_util::client::legacy::connect::CaptureConnection) -> Option<bool> {
    let mut extensions = hyper::http::Extensions::new();
    capture.connection_metadata().as_ref()?.get_extras(&mut extensions);
    let writes = extensions.get::<Writes>()?;
    let start = writes.start?;
    // 只有确认本次零写入才能安全重试。返回是否复用了旧连接。
    (writes.bytes.load(Relaxed) == start).then_some(start != 0)
}

pub struct Stream(MaybeHttpsStream<Hop>, Arc<AtomicU64>);

impl Stream {
    fn written(&self, result: Poll<io::Result<usize>>) -> Poll<io::Result<usize>> {
        if let Poll::Ready(Ok(n)) = result {
            self.1.fetch_add(n as u64, Relaxed);
        }
        result
    }
}

impl Connection for Stream {
    fn connected(&self) -> Connected {
        self.0.connected().extra(Writes { bytes: self.1.clone(), start: None })
    }
}

impl Read for Stream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: ReadBufCursor<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl Write for Stream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.0).poll_write(cx, buf);
        self.written(result)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.0.is_write_vectored()
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.0).poll_write_vectored(cx, bufs);
        self.written(result)
    }
}

impl Service<Uri> for Connect {
    type Response = Stream;
    type Error = BoxError;
    type Future = Connecting<Self::Response>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let connecting = self.0.call(uri);
        Box::pin(async move {
            match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
                Ok(connected) => connected.map(|io| Stream(io, Arc::default())),
                Err(_) => {
                    let say = Said::new("upstream.connect_timeout").with("seconds", CONNECT_TIMEOUT.as_secs());
                    Err(DialError::Unavailable(say).into())
                }
            }
        })
    }
}

struct Proxy {
    socks: bool,
    address: Uri,
    login: Option<(String, String)>,
    label: String,
}

fn parse_proxy(text: &str) -> Result<Proxy, Said> {
    let forms = || Said::new("upstream.proxy_forms");
    if text.len() > 4096 || text.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(Said::new("upstream.proxy_chars"));
    }
    let (scheme, rest) = text.split_once("://").ok_or_else(forms)?;
    let scheme = scheme.to_ascii_lowercase();
    let (socks, secure, usual) = match scheme.as_str() {
        "http" => (false, false, 80),
        "https" => (false, true, 443),
        "socks5" | "socks5h" => (true, false, 1080),
        _ => return Err(forms()),
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (login, host) = match rest.rsplit_once('@') {
        Some((login, host)) => (Some(login), host),
        None => (None, rest),
    };
    if host.contains(['/', '?', '#']) {
        return Err(Said::new("upstream.proxy_path"));
    }
    let wrong = || Said::new("upstream.proxy_invalid").with("proxy", mask_proxy(text));
    let authority: hyper::http::uri::Authority = host.parse().map_err(|_| wrong())?;
    let port = if authority.port().is_some() { authority.port_u16().unwrap_or(0) } else { usual };
    if authority.host().is_empty() || port == 0 {
        return Err(wrong());
    }
    let login = match login {
        None => None,
        Some(login) => {
            let (user, password) = login.split_once(':').unwrap_or((login, ""));
            let decode = |s: &str| percent_decode_str(s).decode_utf8().map(|s| s.into_owned()).map_err(|_| wrong());
            let pair = (decode(user)?, decode(password)?);
            if pair.0.len() > 255 || pair.1.len() > 255 {
                return Err(Said::new("upstream.proxy_login_long"));
            }
            Some(pair)
        }
    };
    let address = format!("{}://{}:{port}/", if secure { "https" } else { "http" }, authority.host());
    Ok(Proxy {
        socks,
        address: address.parse().map_err(|_| wrong())?,
        login,
        label: format!("{scheme}://{}:{port}", authority.host()),
    })
}

/// 去掉代理地址里的账号和密码，给界面和错误信息用。
pub fn mask_proxy(text: &str) -> String {
    match text.rsplit_once('@') {
        None => text.to_owned(),
        Some((before, host)) => match before.split_once("://") {
            Some((scheme, _)) => format!("{scheme}://***@{host}"),
            None => format!("***@{host}"),
        },
    }
}

/// 界面交回来的代理地址，账号和密码还遮着时换成 `real` 里的。端口和主机可以改。
pub fn unmask_proxy(text: &str, real: Option<&str>) -> Result<String, Said> {
    let Some((scheme, host)) = text.split_once("://***@") else { return Ok(text.to_owned()) };
    let login = real.and_then(|real| real.split_once("://")?.1.rsplit_once('@')).map(|(login, _)| login);
    let login = login.ok_or_else(|| Said::new("upstream.proxy_masked"))?;
    Ok(format!("{scheme}://{login}@{host}"))
}

fn tcp<R>(mut http: HttpConnector<R>) -> HttpConnector<R> {
    http.set_nodelay(true);
    http.enforce_http(false);
    http
}

fn tls() -> Arc<ClientConfig> {
    let provider = Arc::new(rustls_graviola::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("graviola supports the default TLS versions")
        .with_webpki_roots()
        .with_no_client_auth();
    Arc::new(config)
}

fn pooled(dial: Dial, tls: &Arc<ClientConfig>) -> HttpClient {
    Client::builder(TokioExecutor::new())
        .pool_idle_timeout(IDLE_TIMEOUT)
        .pool_max_idle_per_host(IDLE_PER_HOST)
        .pool_timer(TokioTimer::new())
        .build(Connect(HttpsConnector::from((dial, tls.clone()))))
}

fn direct(allow: Allow, tls: &Arc<ClientConfig>) -> HttpClient {
    let via = Via::Direct(Nearby(tcp(HttpConnector::new_with_resolver(Checked { allow_private: allow.private() }))));
    pooled(Dial { via, allow, proxy: "".into() }, tls)
}

fn through(proxy: Proxy, allow: Allow, tls: &Arc<ClientConfig>) -> Result<HttpClient, Said> {
    let Proxy { socks, address, login, label } = proxy;
    // 代理自己的地址由用户指定，常在本机，不检查。
    let first = Nearby(tcp(HttpConnector::new()));
    let via = if socks {
        let socks = SocksV5::new(address, first);
        Via::Socks(match login {
            Some((user, password)) => socks.with_auth(user, password),
            None => socks,
        })
    } else {
        let tunnel = Tunnel::new(address, HttpsConnector::from((first, tls.clone())));
        Via::Http(match login {
            Some((user, password)) => {
                let basic = format!("Basic {}", STANDARD.encode(format!("{user}:{password}")));
                tunnel.with_auth(HeaderValue::from_str(&basic).map_err(|_| Said::new("upstream.proxy_login"))?)
            }
            None => tunnel,
        })
    };
    Ok(pooled(Dial { via, allow, proxy: label.into() }, tls))
}

/// 账号的代理优先，其次渠道，最后全局。
pub(crate) fn first_proxy<'a>(account: &'a str, channel: &'a str, global: &'a str) -> &'a str {
    [account, channel, global].into_iter().find(|p| !p.is_empty()).unwrap_or_default()
}

struct Held {
    client: HttpClient,
    used: Instant,
}

/// 每个代理地址一个连接池，按需创建。
pub struct Upstreams {
    tls: Arc<ClientConfig>,
    /// 下标是 `Allow`。
    direct: [HttpClient; 3],
    proxied: Mutex<HashMap<String, [Option<Held>; 3]>>,
    /// 上游 WebSocket 的空闲连接。
    pub(crate) sockets: Arc<ws::Pool<ws::Socket>>,
}

impl Upstreams {
    pub fn new() -> Upstreams {
        let tls = tls();
        Upstreams {
            direct: [Allow::Public, Allow::Private, Allow::Official].map(|allow| direct(allow, &tls)),
            tls,
            proxied: Mutex::default(),
            sockets: Arc::default(),
        }
    }

    /// `proxy` 是已经按账号、渠道、全局选好的：空串和 `direct` 是直连。代理用不了时报错，绝不改走直连，否则真实 IP 会泄漏。
    pub fn client(&self, proxy: &str, allow_private: bool) -> Result<HttpClient, Said> {
        self.pick(proxy, if allow_private { Allow::Private } else { Allow::Public })
    }

    fn pick(&self, proxy: &str, allow: Allow) -> Result<HttpClient, Said> {
        let slot = allow as usize;
        if proxy.is_empty() || proxy == DIRECT {
            return Ok(self.direct[slot].clone());
        }
        let mut proxied = self.proxied.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = proxied.get_mut(proxy).and_then(|pair| pair[slot].as_mut()) {
            held.used = Instant::now();
            return Ok(held.client.clone());
        }
        let client = through(parse_proxy(proxy)?, allow, &self.tls)?;
        let held = Held { client: client.clone(), used: Instant::now() };
        proxied.entry(proxy.to_owned()).or_default()[slot] = Some(held);
        Ok(client)
    }

    /// `global` 是设置里的全局代理。
    pub fn for_account(&self, channel: &Channel, account: &Account, global: &str) -> Result<HttpClient, Said> {
        let config = account.config();
        let proxy = first_proxy(&config.proxy, &channel.proxy, global);
        match account.kind {
            AccountKind::ApiKey => self.client(proxy, channel.allow_private),
            _ => self.official(proxy),
        }
    }

    /// 只连得上官方服务，别的主机在拨号前就拒绝。
    pub fn official(&self, proxy: &str) -> Result<HttpClient, Said> {
        if oauth::endpoints().broken {
            return Err(Said::new("upstream.test_endpoint"));
        }
        self.pick(proxy, Allow::Official)
    }

    /// 关掉很久没用的代理连接池。正在进行的请求不受影响。
    pub(crate) fn sweep(&self) {
        self.sockets.sweep();
        self.proxied.lock().unwrap_or_else(PoisonError::into_inner).retain(|_, pair| {
            for held in pair.iter_mut() {
                if held.as_ref().is_some_and(|h| h.used.elapsed() > PROXY_KEEP) {
                    *held = None;
                }
            }
            pair.iter().any(Option::is_some)
        });
    }
}

impl Default for Upstreams {
    fn default() -> Upstreams {
        Upstreams::new()
    }
}

/// 直连、不限制内网的客户端，给测试和工具用。
pub fn http_client() -> HttpClient {
    direct(Allow::Private, &tls())
}

fn tls_reason(error: &rustls::Error) -> Said {
    use rustls::Error as E;
    Said::new(match error {
        E::InvalidCertificate(why) => match why {
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => "upstream.cert_expired",
            CertificateError::UnknownIssuer => "upstream.cert_issuer",
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => "upstream.cert_name",
            _ => "upstream.cert_invalid",
        },
        E::InvalidMessage(_) => "upstream.not_https",
        E::AlertReceived(alert) => {
            return Said::new("upstream.tls_refused").with("detail", format!("{alert:?}"));
        }
        _ => "upstream.tls_failed",
    })
}

fn io_reason(error: &io::Error) -> Option<Said> {
    use io::ErrorKind as K;
    Some(Said::new(match error.kind() {
        K::ConnectionRefused => "upstream.refused",
        K::TimedOut => "upstream.timeout",
        K::ConnectionReset | K::ConnectionAborted | K::BrokenPipe => "upstream.reset",
        K::UnexpectedEof => "upstream.eof",
        K::NetworkUnreachable | K::HostUnreachable | K::NotConnected => "upstream.no_network",
        _ => return error.raw_os_error().map(|code| Said::new("upstream.os_error").with("code", code)),
    }))
}

fn hyper_reason(error: &hyper::Error) -> Option<Said> {
    Some(Said::new(if error.is_incomplete_message() {
        "upstream.incomplete"
    } else if error.is_parse() {
        "upstream.not_http"
    } else if error.is_timeout() {
        "upstream.reply_timeout"
    } else if error.is_canceled() || error.is_closed() {
        "upstream.closed"
    } else {
        return None;
    }))
}

fn reason(error: &(dyn Error + 'static)) -> Option<Said> {
    if let Some(error) = error.downcast_ref::<DialError>() {
        return Some(error.said().clone());
    }
    if let Some(down) = error.downcast_ref::<ProxyDown>() {
        return Some(down.say());
    }
    if let Some(tls) = error.downcast_ref::<rustls::Error>() {
        return Some(tls_reason(tls));
    }
    if let Some(io) = error.downcast_ref::<io::Error>() {
        // `source` 会跳过包在里面的那一层。
        return io.get_ref().and_then(|inner| reason(inner)).or_else(|| io_reason(io));
    }
    let hyper = || error.downcast_ref::<hyper::Error>().and_then(hyper_reason);
    error.source().and_then(reason).or_else(hyper)
}

/// 网络错误是怎么回事。
pub fn explain(error: &(dyn Error + 'static)) -> Said {
    let deepest = || iter::successors(Some(error), |&e| e.source()).last().map(ToString::to_string);
    reason(error).unwrap_or_else(|| Said::new("upstream.network").with("detail", deepest()))
}
