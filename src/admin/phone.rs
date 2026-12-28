//! 在手机上打开管理页：一把重启后还能用、随时能作废的口令，和这台电脑在局域网里的地址。
//! 窗口用的口令每次启动都换，手机上存着的链接会失效，所以另给一把。它能改所有设置，默认没有。
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};

use serde_json::json;
use tokio::task::{block_in_place, spawn_blocking};

use super::{Failure, Outcome};
use crate::config::{self, EditError};
use crate::said::Said;
use crate::secrets::{PHONE, raw};
use crate::types::Secret;
use crate::{App, sha256};

fn current(app: &App) -> Option<String> {
    match app.secrets.get(PHONE) {
        Some(Secret::ApiKey(key)) => Some(key),
        _ => None,
    }
}

/// 比摘要，不泄漏比较到第几个字符。
pub(super) fn knows(app: &App, token: &str) -> bool {
    current(app).is_some_and(|key| sha256(&key) == sha256(token))
}

/// 局域网里能连到这台电脑的 IPv4 地址，默认出口的排在最前。
fn addresses() -> io::Result<Vec<Ipv4Addr>> {
    // 空名字代表本机，返回所有网卡的地址。
    let all = ("", 0).to_socket_addrs()?.filter_map(|at| match at {
        SocketAddr::V4(at) if at.ip().is_private() => Some(*at.ip()),
        _ => None,
    });
    let mut all: Vec<Ipv4Addr> = all.collect();
    // UDP 的 connect 不发包，只是问系统会从哪张网卡出去。断网时问不出来，那就不排。
    let route = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|socket| {
        socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9))?;
        socket.local_addr()
    });
    if let Ok(first) = route {
        all.sort_by_key(|ip| IpAddr::V4(*ip) != first.ip());
    }
    Ok(all)
}

/// `GET` 看，`POST` 换一把新的，`DELETE` 作废。`key` 是 null 表示没有。
pub(super) async fn handle(app: &App, method: &str) -> Outcome {
    let change = match method {
        "GET" => None,
        "POST" => Some(Some(Secret::ApiKey(config::random_hex(32).map_err(Failure::internal)?))),
        "DELETE" => Some(None),
        _ => return Err(Failure::missing("error.api_missing")),
    };
    if let Some(secret) = change {
        let saved = block_in_place(|| app.secrets.put_many(vec![(PHONE.into(), secret)]));
        saved.map_err(|e| EditError::Disk(Said::new("config.phone_unsaved").with("why", e)))?;
        app.live.revoke_phones();
    }
    // 问系统要地址可能要等，不能占着转发用的线程。
    let found = spawn_blocking(addresses).await.map_err(|e| Failure::internal(raw(e)))?;
    let (addresses, error) = match found {
        Ok(all) => (all, None),
        Err(e) => (Vec::new(), Some(Said::new("error.addresses_read").with("detail", e.to_string()))),
    };
    Ok(json!({ "key": current(app), "addresses": addresses, "error": error }))
}
