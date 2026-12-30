//! 管理页：程序旁边 `ui/` 目录里打包好的静态文件。启动时只记下有哪些，浏览器来要时才读盘。
//! 只认表里的名字，拼不出目录外的路径。查找 O(1)，常驻内存只有文件名。转发不经过这里。
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use hyper::header::{
    ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_SECURITY_POLICY, HeaderMap, HeaderValue, VARY,
    X_CONTENT_TYPE_OPTIONS,
};
use hyper::{Response, StatusCode};
use percent_encoding::percent_decode_str;
use tokio::task::spawn_blocking;

use crate::notice::Notices;
use crate::said::Said;
use crate::server::{Body, reply};

const TEXT: &str = "text/plain; charset=utf-8";
/// NSH 文档给的严格策略，原样用。
const POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
                      img-src 'self' blob: data:; base-uri 'none'";

struct Asset {
    kind: &'static str,
    cache: &'static str,
    path: PathBuf,
    br: bool,
    gz: bool,
}

pub(crate) struct Site {
    /// 相对 `ui/` 的路径。
    files: HashMap<String, Asset>,
    /// 界面文件没读到时的提示。
    missing: Option<Said>,
    pub(crate) digest: Option<String>,
}

impl Site {
    pub(crate) fn load(notices: &Notices) -> Site {
        match open() {
            Ok((files, digest)) => Site { files, missing: None, digest },
            Err(e) => {
                // 只缺页面，转发照常，所以只算提示。
                let say = Said::new("notice.webui_missing").with("detail", e.to_string());
                notices.raise("info", "webui", say.clone());
                Site { files: HashMap::new(), missing: Some(say), digest: None }
            }
        }
    }

    /// 页面的地址都在 `#` 后面，所以路径只对应文件。`None` 表示这个路径不是页面的。
    pub(crate) async fn get(&self, path: &str, headers: &HeaderMap, language: &str) -> Option<Response<Body>> {
        let name = percent_decode_str(path.strip_prefix('/')?).decode_utf8_lossy();
        let name = if name.is_empty() { "index.html" } else { &*name };
        let mut response = match (&self.missing, self.files.get(name)) {
            (Some(say), _) if name == "index.html" => {
                reply(StatusCode::SERVICE_UNAVAILABLE, TEXT, say.text(language).into())
            }
            (_, asset) => Self::send(asset?, headers, language).await,
        };
        let all = response.headers_mut();
        all.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
        all.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        Some(response)
    }

    async fn send(asset: &Asset, headers: &HeaderMap, language: &str) -> Response<Body> {
        let packed = [("br", ".br", asset.br), ("gzip", ".gz", asset.gz)]
            .into_iter()
            .find(|(coding, _, there)| *there && accepts(headers, coding));
        let mut path = asset.path.clone().into_os_string();
        path.push(packed.map_or("", |(_, suffix, _)| suffix));
        let read = spawn_blocking(move || std::fs::read(path)).await;
        let body = match read.map_err(io::Error::from).and_then(|read| read) {
            Ok(body) => Bytes::from(body),
            // 程序开着时文件被删或被换掉了。
            Err(e) => {
                let say = Said::new("notice.webui_missing").with("detail", e.to_string());
                return reply(StatusCode::SERVICE_UNAVAILABLE, TEXT, say.text(language).into());
            }
        };
        let mut response = reply(StatusCode::OK, asset.kind, body);
        let all = response.headers_mut();
        all.insert(CACHE_CONTROL, HeaderValue::from_static(asset.cache));
        if asset.br || asset.gz {
            all.insert(VARY, HeaderValue::from_static("accept-encoding"));
        }
        if let Some((coding, ..)) = packed {
            all.insert(CONTENT_ENCODING, HeaderValue::from_static(coding));
        }
        response
    }
}

fn accepts(headers: &HeaderMap, coding: &str) -> bool {
    let values = headers.get_all(ACCEPT_ENCODING).iter().filter_map(|value| value.to_str().ok());
    values.flat_map(|value| value.split(',')).any(|item| {
        let mut parts = item.split(';');
        parts.next().is_some_and(|name| name.trim().eq_ignore_ascii_case(coding))
            && !parts.any(|part| matches!(part.trim(), "q=0" | "q=0.0" | "q=0.00" | "q=0.000"))
    })
}

fn open() -> io::Result<(HashMap<String, Asset>, Option<String>)> {
    let root = std::env::current_exe()?.with_file_name("ui");
    let mut all = HashMap::new();
    list(&root, &root, &mut all)?;
    if !all.contains_key("index.html") {
        return Err(io::Error::other("ui/index.html not found"));
    }
    let digest = all.remove("digest.txt").map(|path| {
        let text = std::fs::read_to_string(path)?;
        let digest = text.trim();
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
            return Err(io::Error::other("ui/digest.txt is not a SHA-256 digest"));
        }
        Ok(digest.to_owned())
    }).transpose()?;
    let names: Vec<String> = all.keys().filter(|n| !n.ends_with(".br") && !n.ends_with(".gz")).cloned().collect();
    let pair = |name: String| {
        let path = all.remove(&name)?;
        let br = all.contains_key(&format!("{name}.br"));
        let gz = all.contains_key(&format!("{name}.gz"));
        let asset = Asset { kind: kind(&name), cache: cache(&name), path, br, gz };
        Some((name, asset))
    };
    Ok((names.into_iter().filter_map(pair).collect(), digest))
}

fn list(root: &Path, dir: &Path, out: &mut HashMap<String, PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            list(root, &path, out)?;
        } else {
            let name = path.strip_prefix(root).map_err(io::Error::other)?.to_string_lossy().replace('\\', "/");
            out.insert(name, path);
        }
    }
    Ok(())
}

/// 类型发错时浏览器不认样式和 wasm，整页白屏。
fn kind(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "woff2" => "font/woff2",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

/// 打包工具给内容固定的文件名（或目录名）里带 10 位哈希，内容变了名字就变。
fn cache(name: &str) -> &'static str {
    let digest = |part: &str| part.len() == 10 && part.bytes().all(|b| b.is_ascii_hexdigit());
    if name == "index.html" {
        "no-store"
    } else if name.split('/').any(|segment| segment.split('.').skip(1).any(digest)) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}
