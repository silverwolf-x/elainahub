//! 界面到进程内网关的管理接口。和网页界面走同一套 HTTP 接口，库代码不用改。
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::OnceLock;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;

struct Endpoint {
    address: String,
    token: String,
}

static GATEWAY: OnceLock<Endpoint> = OnceLock::new();

/// `url` 是 `Gateway::url()`：`http://地址/#t=令牌`。
pub fn connect(url: &str) -> Result<(), String> {
    let (address, token) =
        url.strip_prefix("http://").and_then(|u| u.split_once("/#t=")).ok_or("网关地址格式不符")?;
    GATEWAY
        .set(Endpoint { address: address.into(), token: token.into() })
        .map_err(|_| "网关地址被重复设置".into())
}

/// 会阻塞，要放在后台线程上调用。
pub fn call(method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let Endpoint { address, token } = GATEWAY.get().ok_or("网关还没有启动")?;
    let failed = |e: std::io::Error| format!("无法连接网关：{e}");
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut stream = TcpStream::connect(address).map_err(failed)?;
    if method == "GET" {
        stream.set_read_timeout(Some(Duration::from_secs(10))).map_err(failed)?;
    }
    let request = format!(
        "{method} {path} HTTP/1.1\r\nhost: {address}\r\nx-elaina-admin: {token}\r\nconnection: close\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).map_err(failed)?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).map_err(failed)?;
    let split = response.windows(4).position(|w| w == b"\r\n\r\n").ok_or("网关的响应不完整")?;
    let head = String::from_utf8_lossy(&response[..split]);
    let status = head.split(' ').nth(1).unwrap_or_default().to_owned();
    let value: Value =
        serde_json::from_slice(&response[split + 4..]).map_err(|e| format!("网关返回的内容不是 JSON：{e}"))?;
    if status.starts_with('2') {
        return Ok(value);
    }
    Err(value["error"].as_str().map_or_else(|| format!("请求失败，状态码 {status}"), str::to_owned))
}

pub fn get<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    serde_json::from_value(call("GET", path, None)?).map_err(|e| format!("网关返回的内容和界面不匹配：{e}"))
}
