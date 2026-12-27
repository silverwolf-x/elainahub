//! 配置的结构与读写。密钥只有引用，本体在 `Secrets`。
//! S0 仍读写 v0.1 的 `config.json`，只存得下它有的字段；A5 换成 `config.toml` 和 `secrets.dat`。
use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::secrets::{Secrets, hex};
use crate::types::{AccountConfig, AccountKind, Discovery, Secret, Strategy};

pub const DEFAULT_LISTEN: &str = "127.0.0.1:8417";
/// 默认客户端的编号。
pub const DEFAULT_CLIENT: &str = "default";

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    #[default]
    Inference,
    /// 只能读事实、写结论。
    Detector,
}

/// 一把客户端密钥。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientConfig {
    pub id: String,
    /// `secret:名字`。
    pub key: String,
    /// 能用的模型，支持末尾 `*`。
    pub models: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub role: Role,
}

/// 一个渠道，配置文件里叫 `upstream`。
#[derive(Clone, Debug)]
pub struct Channel {
    pub id: u32,
    pub name: String,
    pub enabled: bool,
    /// 预设名，见 `channels/`。空串表示没有用预设。
    pub preset: String,
    /// 小的先用，相同的并为一层。
    pub priority: u16,
    pub weight: u16,
    pub strategy: Strategy,
    /// 同一会话尽量回到同一账号。
    pub sticky: bool,
    pub proxy: String,
    pub allow_private: bool,
    /// 中转倍率，千分比。
    pub price_permille: u32,
    pub aliases: BTreeMap<String, String>,
    pub accounts: Vec<AccountConfig>,
    /// 发现结果，是缓存不是配置。
    pub discovery: Discovery,
}

impl Channel {
    pub fn new(id: u32, name: String, discovery: Discovery) -> Channel {
        Channel {
            id,
            name,
            enabled: true,
            preset: String::new(),
            priority: 0,
            weight: 1,
            strategy: Strategy::default(),
            sticky: true,
            proxy: String::new(),
            allow_private: crate::upstream::looks_private(&discovery.base_url),
            price_permille: 1000,
            aliases: BTreeMap::new(),
            accounts: Vec::new(),
            discovery,
        }
    }

    /// 加一个 API 密钥账号，返回它在 `Secrets` 里的名字。
    pub fn add_api_key(&mut self, id: u32) -> String {
        let name = format!("account.{id}");
        self.accounts.push(AccountConfig {
            id,
            label: self.name.clone(),
            kind: AccountKind::ApiKey,
            secret: format!("secret:{name}"),
            enabled: true,
            priority: 0,
            weight: 1,
            concurrency: 0,
            rpm: 0,
            proxy: String::new(),
            headers: BTreeMap::new(),
        });
        name
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelTarget {
    pub upstream: u32,
    pub model: String,
    pub weight: u16,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ModelTier {
    pub targets: Vec<ModelTarget>,
}

/// 用户自己定义的模型：别名、分组和换路是同一件事。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelConfig {
    pub name: String,
    #[serde(rename = "tier")]
    pub tiers: Vec<ModelTier>,
}

/// 一个插件的开关和设置。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FeatureConfig {
    /// `None` 表示用清单里的默认值。
    pub enabled: Option<bool>,
    /// `dll` 表示同名时用外部文件。
    #[serde(default, rename = "use")]
    pub source: String,
    #[serde(flatten)]
    pub settings: Map<String, Value>,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// 每次保存加一。
    pub revision: u64,
    pub listen: String,
    pub close_to_tray: bool,
    pub next_id: u32,
    pub clients: Vec<ClientConfig>,
    /// 界面上的顺序。
    pub channels: Vec<Channel>,
    pub models: Vec<ModelConfig>,
    pub features: BTreeMap<String, FeatureConfig>,
}

#[derive(Serialize, Deserialize)]
struct Disk {
    listen: String,
    client_key: String,
    close_to_tray: bool,
    next_id: u32,
    channels: Vec<DiskChannel>,
}

#[derive(Serialize, Deserialize)]
struct DiskChannel {
    id: u32,
    name: String,
    enabled: bool,
    key: String,
    discovery: Discovery,
    #[serde(default)]
    aliases: BTreeMap<String, String>,
}

pub fn random_hex(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    rustls::crypto::aws_lc_rs::default_provider()
        .secure_random
        .fill(&mut buf)
        .map_err(|_| "系统随机数不可用".to_string())?;
    Ok(hex(&buf))
}

pub fn new_client_key() -> Result<String, String> {
    Ok(format!("eh-{}", random_hex(24)?))
}

fn default_client() -> ClientConfig {
    ClientConfig {
        id: DEFAULT_CLIENT.into(),
        key: "secret:client.default".into(),
        models: vec!["*".into()],
        enabled: true,
        role: Role::Inference,
    }
}

impl Config {
    fn new() -> Config {
        Config {
            revision: 0,
            listen: DEFAULT_LISTEN.into(),
            close_to_tray: false,
            next_id: 1,
            clients: vec![default_client()],
            channels: Vec::new(),
            models: Vec::new(),
            features: BTreeMap::new(),
        }
    }

    /// 文件不存在时生成默认配置并写盘。损坏的文件报错，不覆盖。
    pub fn load(path: &Path, secrets: &Secrets) -> Result<Config, String> {
        let text = match fs::read(path) {
            Ok(t) => t,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let config = Config::new();
                secrets
                    .put("client.default", Secret::ApiKey(new_client_key()?))
                    .map_err(|e| format!("保存网关密钥失败：{e}"))?;
                config.save(path, secrets)?;
                return Ok(config);
            }
            Err(e) => return Err(format!("读取配置失败 {}：{e}", path.display())),
        };
        let disk: Disk = serde_json::from_slice(&text).map_err(|e| format!("配置文件损坏 {}：{e}", path.display()))?;
        secrets
            .load_sealed("client.default", disk.client_key)
            .map_err(|e| format!("无法解密网关密钥（配置来自另一台电脑或另一个账户？）：{e}"))?;
        let channels = disk
            .channels
            .into_iter()
            .map(|c| {
                let mut channel = Channel::new(c.id, c.name, c.discovery);
                channel.enabled = c.enabled;
                channel.aliases = c.aliases;
                let name = channel.add_api_key(c.id);
                if let Err(e) = secrets.load_sealed(&name, c.key) {
                    eprintln!("渠道 {} 的密钥无法解密：{e}", channel.name);
                }
                channel
            })
            .collect();
        let mut config = Config {
            listen: disk.listen,
            close_to_tray: disk.close_to_tray,
            next_id: disk.next_id,
            channels,
            ..Config::new()
        };
        config.renumber();
        Ok(config)
    }

    /// 界面上的顺序就是优先级。
    pub fn renumber(&mut self) {
        for (at, channel) in (0..).zip(&mut self.channels) {
            channel.priority = at;
        }
    }

    pub fn save(&self, path: &Path, secrets: &Secrets) -> Result<(), String> {
        let channels = self
            .channels
            .iter()
            .map(|c| {
                Ok(DiskChannel {
                    id: c.id,
                    name: c.name.clone(),
                    enabled: c.enabled,
                    key: secrets.sealed(&format!("account.{}", c.id))?,
                    discovery: c.discovery.clone(),
                    aliases: c.aliases.clone(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let disk = Disk {
            listen: self.listen.clone(),
            client_key: secrets.sealed("client.default")?,
            close_to_tray: self.close_to_tray,
            next_id: self.next_id,
            channels,
        };
        let json = serde_json::to_vec_pretty(&disk).map_err(|e| format!("序列化配置失败：{e}"))?;
        let tmp = path.with_extension("json.tmp");
        let write = || -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(&json)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, path)
        };
        write().map_err(|e| format!("写入配置失败 {}：{e}", path.display()))
    }
}
