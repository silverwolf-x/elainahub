//! 从 v0.1 的 `config.json` 升级。中途断电会重来：`config.toml` 写好之前，旧文件一直是唯一来源。
use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use hyper::Uri;
use serde::Deserialize;
use serde_json::json;

use super::file::TEMPLATE;
use super::{Cache, ConfigFile, Draft, Found, check_listen, disk};
use crate::now_ms;
use crate::secrets::open_v1;
use crate::types::{Discovery, HiddenCheck, Secret};

/// 查各渠道域名是不是内网地址，全部加起来最多等这么久。
const RESOLVE: Duration = Duration::from_secs(2);

#[derive(Deserialize)]
struct V1 {
    listen: String,
    client_key: String,
    #[serde(default)]
    close_to_tray: bool,
    next_id: u32,
    channels: Vec<V1Channel>,
}

#[derive(Deserialize)]
struct V1Channel {
    id: u32,
    name: String,
    enabled: bool,
    key: String,
    discovery: Discovery,
    #[serde(default)]
    aliases: BTreeMap<String, String>,
}

impl ConfigFile {
    pub(super) fn v1(&self) -> PathBuf {
        self.dir.join("config.json")
    }

    /// 已经有 `config.toml` 时，剩下的旧文件只改名留着。
    pub(super) fn shelve_v1(&self) {
        let old = self.v1();
        if !old.exists() {
            return;
        }
        let mut kept = self.dir.join("config.v1.json");
        if kept.exists() {
            kept = self.dir.join(format!("config.v1-{}.json", now_ms()));
        }
        if let Err(e) = disk::rename(&old, &kept) {
            self.notices.raise(
                "warn",
                "upgrade_rename",
                format!("升级已完成，但旧的 config.json 没能改名：{e}"),
                format!("The upgrade is complete, but the old config.json could not be renamed: {e}"),
            );
        }
    }

    pub(super) fn upgrade(&mut self) -> Result<(), String> {
        let raw = fs::read(self.v1()).map_err(|e| format!("读不出 config.json：{e}"))?;
        let old: V1 = serde_json::from_slice(&raw).map_err(|e| {
            format!("旧配置 config.json 读不懂（{e}）。它没有被改动；改名或删掉它再重新打开，会从空配置开始")
        })?;
        let mut cache = Cache::new();
        let mut lost = Vec::new();
        let hosts: Vec<&str> = old.channels.iter().map(|c| c.discovery.base_url.as_str()).collect();
        let private = resolve_private(&hosts);
        let mut draft = Draft::new(TEMPLATE, &cache, self.now.clone()).map_err(|e| e.to_string())?;
        let mut write = || {
            draft.set(&["next_id"], &old.next_id.into())?;
            if check_listen(&old.listen).is_ok() {
                draft.set(&["server", "listen"], &old.listen.as_str().into())?;
            }
            if old.close_to_tray {
                draft.set(&["window", "close_to_tray"], &true.into())?;
            }
            match open_v1(&old.client_key) {
                Ok(key) => draft.keep("client.default".into(), Secret::ApiKey(key)),
                Err(_) => lost.push("客户端 default".to_owned()),
            }
            for ((priority, c), private) in (0u16..).zip(&old.channels).zip(private) {
                let id = c.id.to_string();
                let mut fields = json!({"name": c.name, "base_url": c.discovery.base_url, "priority": priority});
                if !c.enabled {
                    fields["enabled"] = false.into();
                }
                if private {
                    fields["allow_private"] = true.into();
                }
                if !c.aliases.is_empty() {
                    fields["aliases"] = json!(c.aliases);
                }
                draft.set(&["upstream", &id], &fields)?;
                // v0.1 一个渠道一把密钥，账号沿用渠道的编号。
                let name = format!("account.{id}");
                let account = json!({"label": c.name, "kind": "api_key", "secret": format!("secret:{name}")});
                draft.set(&["upstream", &id, "account", &id], &account)?;
                match open_v1(&c.key) {
                    Ok(key) => draft.keep(name, Secret::ApiKey(key)),
                    Err(_) => lost.push(format!("渠道 {}", c.name)),
                }
                cache.insert(c.id, found(c));
            }
            Ok::<(), super::EditError>(())
        };
        write().map_err(|e| e.to_string())?;
        draft.cache = cache;
        let next = self.finish(draft).map_err(|e| format!("旧配置转换后没有通过检查：{e}"))?;
        let same = next.config.channels.len() == old.channels.len()
            && next.config.channels.iter().zip(&old.channels).all(|(new, old)| {
                new.id == old.id
                    && new.name == old.name
                    && new.enabled == old.enabled
                    && new.aliases == old.aliases
                    && new.accounts.len() == 1
            });
        if !same {
            return Err("旧配置转换后和原来对不上，没有保存。请把 config.json 发给开发者（里面的密钥是加密的）".into());
        }
        let written = self.commit(&next, None).map_err(|e| e.to_string()).and_then(|()| match self.read_disk()? {
            Some(text) if text == next.text => Ok(()),
            _ => Err("写出的 config.toml 读回来不一样".to_owned()),
        });
        if let Err(why) = written {
            // 磁盘写不进去也要能用：转换结果先放在内存里，下次启动重新转换。
            self.secrets.hold(next.secrets.into_iter().map(|(name, secret)| (name, Some(secret))).collect());
            self.text = next.text;
            self.now = Arc::new(next.config);
            self.notices.raise(
                "error",
                "config",
                format!("从 v0.1 升级时没能保存新配置：{why}。旧配置照常使用，处理好后重新打开软件会再试。"),
                format!("The configuration upgraded from v0.1 could not be saved: {why}. It is in use from memory; reopen the app to retry."),
            );
            self.broken = Some(why);
            return Ok(());
        }
        self.shelve_v1();
        self.notices.raise(
            "info",
            "upgraded",
            format!(
                "已从 v0.1 升级，{} 个渠道都已转换，旧配置留作 config.v1.json。v0.1 的请求日志不迁移，历史从现在开始。",
                old.channels.len()
            ),
            format!(
                "Upgraded from v0.1 with {} channels; the old file is kept as config.v1.json. Request history starts now.",
                old.channels.len()
            ),
        );
        if !lost.is_empty() {
            self.notices.raise(
                "error",
                "upgrade_keys",
                format!("这些密钥解不开，请重新填写或生成：{}。", lost.join("、")),
                format!("These keys could not be decrypted, please enter them again: {}.", lost.join(", ")),
            );
        }
        Ok(())
    }
}

fn found(c: &V1Channel) -> Found {
    let hidden = c.discovery.hidden_tokens.map(|tokens| HiddenCheck {
        account: c.id,
        model: String::new(),
        tokens: Some(tokens),
        checked_at_ms: c.discovery.checked_at_ms,
        error: String::new(),
    });
    Found { discovery: Some(c.discovery.clone()), hidden: hidden.into_iter().collect() }
}

fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.octets()[0] == 100 && ip.octets()[1] & 0xC0 == 64,
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

fn host(url: &str) -> Option<String> {
    let uri: Uri = url.parse().ok()?;
    Some(uri.host()?.trim_matches(['[', ']']).to_ascii_lowercase())
}

/// 地址里写明了是本机或内网。用户自己填的，等于已经允许。
pub(crate) fn private_url(url: &str) -> bool {
    host(url).is_some_and(|host| match host.parse::<IpAddr>() {
        Ok(ip) => private_ip(ip),
        Err(_) => !host.contains('.') || [".local", ".lan", ".internal", ".home.arpa"].iter().any(|s| host.ends_with(s)),
    })
}

/// v0.1 不检查目标地址。指向内网的域名也要认出来，否则升级后这个渠道突然不能用。
fn resolve_private(urls: &[&str]) -> Vec<bool> {
    let mut private: Vec<bool> = urls.iter().map(|url| private_url(url)).collect();
    let (tx, rx) = mpsc::channel();
    for (at, host) in urls.iter().enumerate().filter(|(at, _)| !private[*at]).filter_map(|(at, u)| Some((at, host(u)?))) {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let inside = (host.as_str(), 443).to_socket_addrs().is_ok_and(|mut all| all.any(|a| private_ip(a.ip())));
            // 接收方超时后就不听了。
            let _ = tx.send((at, inside));
        });
    }
    drop(tx);
    let deadline = Instant::now() + RESOLVE;
    while let Ok((at, inside)) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        private[at] = inside;
    }
    private
}
