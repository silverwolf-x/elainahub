//! 模型画的图：存进数据目录 `images/`，文件名是内容的 SHA-256，同一张只存一份。
//! 旁边的 `<文件名>.sig` 是随图回来的 Gemini 思考签名。

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

pub const DIR: &str = "images";
const KEEP: Duration = Duration::from_secs(7 * 24 * 3600);
const MAX_BYTES: u64 = 500 * 1024 * 1024;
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
        let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &bytes);
        let name: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let dir = data_dir.join(DIR);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!("{name}.{ext}"));
        put(&path, &bytes).map_err(|e| e.to_string())?;
        if !seal.is_empty() {
            put(&dir.join(format!("{name}.{ext}.sig")), seal.as_bytes()).map_err(|e| e.to_string())?;
        }
        Ok(path)
    };
    off_worker(write)
}

/// 先写临时文件再改名，读的人看不到半张图。
fn put(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let part = path.with_added_extension(format!("{:?}.part", std::thread::current().id()));
    fs::write(&part, bytes)?;
    fs::rename(&part, path)
}

/// 读回一张图：data URL 和它的签名（没有签名是空串）。
pub fn load(data_dir: &Path, name: &str) -> Result<(String, String), String> {
    let mime = mime_of(name).ok_or("not an image name")?;
    let path = data_dir.join(DIR).join(name);
    off_worker(|| {
        let bytes = fs::read(&path).map_err(|e| e.to_string())?;
        let seal = match fs::read_to_string(path.with_added_extension("sig")) {
            Ok(seal) => seal,
            Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.to_string()),
        };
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
pub fn sweep(data_dir: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(data_dir.join(DIR)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let meta = entry.metadata()?;
        files.push((meta.modified()?, meta.len(), entry.path()));
    }
    files.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let oldest = SystemTime::now() - KEEP;
    let mut total = 0;
    for (time, len, path) in files {
        total += len;
        if time < oldest || total > MAX_BYTES {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}
