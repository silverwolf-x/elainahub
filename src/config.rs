//! 配置读写、DPAPI 和由配置生成的只读路由快照。
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::sync::Arc;

use hyper::header::HeaderValue;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;

use crate::types::{Availability, Discovery, Protocol};

pub const DEFAULT_LISTEN: &str = "127.0.0.1:8417";

#[derive(Clone, Debug)]
pub struct Channel {
    pub id: u32,
    pub name: String,
    pub enabled: bool,
    /// 空串表示解密失败，此时 `sealed` 保留原密文，避免保存时丢失。
    pub key: String,
    pub sealed: String,
    pub discovery: Discovery,
    pub aliases: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub listen: String,
    pub client_key: String,
    pub close_to_tray: bool,
    pub next_id: u32,
    /// 顺序即优先级。
    pub channels: Vec<Channel>,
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
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut buf)
        .map_err(|_| "系统随机数不可用".to_string())?;
    Ok(hex(&buf))
}

pub fn new_client_key() -> Result<String, String> {
    Ok(format!("eh-{}", random_hex(24)?))
}

fn hex(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    data.iter()
        .flat_map(|b| [DIGITS[usize::from(b >> 4)] as char, DIGITS[usize::from(b & 15)] as char])
        .collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| (c as char).to_digit(16);
    if s.len() % 2 != 0 {
        return None;
    }
    s.as_bytes().chunks(2).map(|p| Some((digit(p[0])? * 16 + digit(p[1])?) as u8)).collect()
}

fn dpapi(data: &[u8], seal: bool) -> Result<Vec<u8>, String> {
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr().cast_mut() };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `input` borrows `data` for the call only; DPAPI does not write through it.
    let result = unsafe {
        if seal {
            CryptProtectData(&input, PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        }
    };
    result.map_err(|e| format!("DPAPI 失败：{e}"))?;
    // SAFETY: on success DPAPI returns a LocalAlloc'd buffer of cbData bytes that we own.
    unsafe {
        let copy = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(out.pbData.cast())));
        Ok(copy)
    }
}

fn seal(plain: &str) -> Result<String, String> {
    Ok(hex(&dpapi(plain.as_bytes(), true)?))
}

fn open(sealed: &str) -> Result<String, String> {
    let data = unhex(sealed).ok_or("密文格式错误")?;
    String::from_utf8(dpapi(&data, false)?).map_err(|_| "密钥不是有效文本".to_string())
}

impl Config {
    /// 文件不存在时生成默认配置并写盘。损坏的文件报错，不覆盖。
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = match fs::read(path) {
            Ok(t) => t,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let config = Config {
                    listen: DEFAULT_LISTEN.into(),
                    client_key: new_client_key()?,
                    close_to_tray: false,
                    next_id: 1,
                    channels: Vec::new(),
                };
                config.save(path)?;
                return Ok(config);
            }
            Err(e) => return Err(format!("读取配置失败 {}：{e}", path.display())),
        };
        let disk: Disk = serde_json::from_slice(&text)
            .map_err(|e| format!("配置文件损坏 {}：{e}", path.display()))?;
        let channels = disk
            .channels
            .into_iter()
            .map(|c| {
                let (key, sealed) = match open(&c.key) {
                    Ok(k) => (k, String::new()),
                    Err(e) => {
                        eprintln!("渠道 {} 的密钥无法解密：{e}", c.name);
                        (String::new(), c.key)
                    }
                };
                Channel {
                    id: c.id,
                    name: c.name,
                    enabled: c.enabled,
                    key,
                    sealed,
                    discovery: c.discovery,
                    aliases: c.aliases,
                }
            })
            .collect();
        let client_key = open(&disk.client_key)
            .map_err(|e| format!("无法解密网关密钥（配置来自另一台电脑或另一个账户？）：{e}"))?;
        Ok(Config {
            listen: disk.listen,
            client_key,
            close_to_tray: disk.close_to_tray,
            next_id: disk.next_id,
            channels,
        })
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let channels = self
            .channels
            .iter()
            .map(|c| {
                Ok(DiskChannel {
                    id: c.id,
                    name: c.name.clone(),
                    enabled: c.enabled,
                    key: if c.key.is_empty() { c.sealed.clone() } else { seal(&c.key)? },
                    discovery: c.discovery.clone(),
                    aliases: c.aliases.clone(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let disk = Disk {
            listen: self.listen.clone(),
            client_key: seal(&self.client_key)?,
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

/// 某渠道在某协议上的上游。
pub struct Upstream {
    pub id: u32,
    pub name: String,
    pub prefix: String,
    pub key: String,
    pub key_header: HeaderValue,
    pub bearer: HeaderValue,
}

#[derive(Clone)]
pub struct Candidate {
    pub upstream: Arc<Upstream>,
    /// 上游模型名与客户端请求的不同时才有值。
    pub rename: Option<Arc<str>>,
}

#[derive(Default)]
pub struct Table {
    models: HashMap<String, Vec<Candidate>>,
    /// 没有模型列表的渠道，接受任何模型。
    wildcard: Vec<Candidate>,
    /// 支持该协议的全部渠道，给不带模型的子路径用。
    pub any: Vec<Candidate>,
}

impl Table {
    pub fn candidates(&self, model: &str) -> &[Candidate] {
        self.models.get(model).unwrap_or(&self.wildcard)
    }
}

pub struct Snapshot {
    pub client_key: String,
    pub tables: [Table; 4],
    pub model_names: Vec<String>,
}

pub fn header_value(text: &str) -> Result<HeaderValue, String> {
    let mut v = HeaderValue::from_str(text).map_err(|_| "密钥含有不能放进请求头的字符".to_string())?;
    v.set_sensitive(true);
    Ok(v)
}

fn listed(model: &str) -> &str {
    model.strip_prefix("models/").unwrap_or(model)
}

impl Snapshot {
    pub fn build(config: &Config) -> Snapshot {
        let mut tables: [Table; 4] = Default::default();
        let mut all = BTreeSet::new();
        let active: Vec<&Channel> =
            config.channels.iter().filter(|c| c.enabled && !c.key.is_empty()).collect();
        for c in &active {
            all.extend(c.discovery.models.iter().map(|m| listed(m).to_owned()));
            all.extend(c.aliases.keys().cloned());
        }
        for protocol in Protocol::ALL {
            let table = &mut tables[protocol as usize];
            for c in &active {
                let Some(endpoint) = c
                    .discovery
                    .endpoints
                    .iter()
                    .find(|e| e.protocol == protocol && e.status != Availability::No)
                else {
                    continue;
                };
                let (Ok(key_header), Ok(bearer)) =
                    (header_value(&c.key), header_value(&format!("Bearer {}", c.key)))
                else {
                    eprintln!("渠道 {} 的密钥含非法字符，已跳过", c.name);
                    continue;
                };
                let upstream = Arc::new(Upstream {
                    id: c.id,
                    name: c.name.clone(),
                    prefix: endpoint.prefix.trim_end_matches('/').to_owned(),
                    key: c.key.clone(),
                    key_header,
                    bearer,
                });
                let plain = Candidate { upstream: upstream.clone(), rename: None };
                table.any.push(plain.clone());
                let own: BTreeSet<&str> = c.discovery.models.iter().map(|m| listed(m)).collect();
                if own.is_empty() {
                    table.wildcard.push(plain.clone());
                }
                for name in &all {
                    let rename = c.aliases.get(name).filter(|to| *to != name);
                    if own.is_empty() || own.contains(name.as_str()) || c.aliases.contains_key(name) {
                        table.models.entry(name.clone()).or_default().push(Candidate {
                            upstream: upstream.clone(),
                            rename: rename.map(|to| Arc::from(to.as_str())),
                        });
                    }
                }
            }
        }
        Snapshot { client_key: config.client_key.clone(), tables, model_names: all.into_iter().collect() }
    }
}
