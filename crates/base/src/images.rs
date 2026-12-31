//! 每次签发一个随机授权名，时间、来源、签名和图片作为一条不可变记录原子发布。
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

pub const DIR: &str = "images";
const LINK_MS: i64 = 15 * 60 * 1000;
const TYPES: [(&str, &str); 4] = [("png", "image/png"), ("jpg", "image/jpeg"), ("webp", "image/webp"), ("gif", "image/gif")];

/// 只认 64 位小写十六进制加已知扩展名，所以拼不出别的目录。返回图片类型。
pub fn mime_of(name: &str) -> Option<&'static str> {
    let (hash, ext) = name.split_once('.')?;
    let hex = hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    TYPES.iter().find(|t| hex && t.0 == ext).map(|t| t.1)
}

/// 存一张 data URL 图，返回文件路径。写盘时让出工作线程，别的流照走。时间和空间 O(图的长度)。
pub fn keep(data_dir: &Path, url: &str, seal: &str) -> Result<PathBuf, String> {
    let (mime, data) = url.strip_prefix("data:").and_then(|u| u.split_once(";base64,")).ok_or("not a base64 data URL")?;
    let ext = TYPES.iter().find(|t| t.1 == mime).map(|t| t.0).ok_or_else(|| format!("unsupported image type {mime}"))?;
    let write = || -> Result<PathBuf, String> {
        let bytes = STANDARD.decode(data).map_err(|e| e.to_string())?;
        // 前 4 字节供转换器在读盘前核算展开预算，其余 224 位是随机能力令牌。
        let size = u32::try_from(url.len() + seal.len()).map_err(|_| "image too large")?;
        let mut id = [0u8; 32];
        id[..4].copy_from_slice(&size.to_be_bytes());
        graviola::random::fill(&mut id[4..]).map_err(|_| "random unavailable")?;
        let name = crate::secrets::hex(&id);
        let dir = data_dir.join(DIR);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!("{name}.{ext}"));
        let part = path.with_added_extension("part");
        let record = [&crate::now_ms().to_be_bytes()[..], &(seal.len() as u32).to_be_bytes(), seal.as_bytes(), &bytes].concat();
        if let Err(error) = fs::write(&part, record).and_then(|_| fs::rename(&part, &path)) {
            let _ = fs::remove_file(part);
            return Err(error.to_string());
        }
        Ok(path)
    };
    off_worker(write)
}

/// HTTP 只读图片字节，不能读出随图保存的来源和签名。非本机授权 15 分钟失效。
pub fn read(path: &Path, peer_local: Option<bool>) -> io::Result<(Vec<u8>, String)> {
    let missing = || io::Error::from(ErrorKind::NotFound);
    let mut record = fs::read(path)?;
    let issued = i64::from_be_bytes(record.get(..8).ok_or_else(missing)?.try_into().unwrap());
    let len = u32::from_be_bytes(record.get(8..12).ok_or_else(missing)?.try_into().unwrap()) as usize;
    let end = 12usize.checked_add(len).ok_or_else(missing)?;
    let seal = std::str::from_utf8(record.get(12..end).ok_or_else(missing)?).map_err(|_| missing())?;
    if let Some(local) = peer_local {
        let local_only = seal.starts_with("[true,");
        if local_only && !local || !local_only && !(0..LINK_MS).contains(&crate::now_ms().saturating_sub(issued)) {
            return Err(missing());
        }
    }
    let seal = seal.to_owned();
    record.drain(..end);
    Ok((record, seal))
}

pub fn load(data_dir: &Path, name: &str) -> Result<(String, String), String> {
    let mime = mime_of(name).ok_or("not an image name")?;
    let path = data_dir.join(DIR).join(name);
    off_worker(|| {
        let (bytes, seal) = read(&path, None).map_err(|e| e.to_string())?;
        Ok((format!("data:{mime};base64,{}", STANDARD.encode(bytes)), seal))
    })
}

fn off_worker<T>(work: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current() {
        Ok(h) if h.runtime_flavor() == RuntimeFlavor::MultiThread => tokio::task::block_in_place(work),
        _ => work(),
    }
}

/// 删掉过期的，再从最旧的删到总量上限以内。没有这个目录不算错。时间 O(n log n)，空间 O(n)。
pub fn sweep(data_dir: &Path, storage: &crate::types::StorageConfig) -> io::Result<()> {
    if storage.image_days == 0 && storage.image_max_mb == 0 {
        return Ok(());
    }
    let entries = match fs::read_dir(data_dir.join(DIR)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    let mut failure = None;
    for entry in entries {
        let item = entry.and_then(|e| {
            let meta = e.metadata()?;
            Ok((meta.modified()?, meta.len(), e.path()))
        });
        match item {
            Ok(item) if item.2.file_name().and_then(|s| s.to_str()).and_then(mime_of).is_some() => files.push(item),
            Ok(_) => (),
            Err(e) => failure = Some(e),
        }
    }
    files.sort_unstable_by_key(|item| item.0);
    let now = SystemTime::now();
    let mut total: u64 = files.iter().map(|item| item.1).sum();
    for (time, len, path) in files {
        let expired = storage.image_days != 0 && now.duration_since(time).unwrap_or_default().as_secs() / 86400 >= u64::from(storage.image_days);
        let over = storage.image_max_mb != 0 && total > u64::from(storage.image_max_mb) << 20;
        if expired || over {
            match fs::remove_file(path) {
                Ok(()) => total -= len,
                Err(e) => failure = Some(e),
            }
        }
    }
    failure.map_or(Ok(()), Err)
}
