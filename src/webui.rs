//! `/new/` 下的新页面：程序旁边 `ui/` 目录里打包好的静态文件，启动时读进内存。
//! 只按表里的名字查，请求路径碰不到磁盘。查找 O(1)，空间是全部文件的字节数。
use std::collections::HashMap;
use std::io;
use std::path::Path;

use bytes::Bytes;
use hyper::header::{
    ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_SECURITY_POLICY, HeaderMap, HeaderValue, LOCATION,
    VARY, X_CONTENT_TYPE_OPTIONS,
};
use hyper::{Response, StatusCode};
use percent_encoding::percent_decode_str;

use crate::notice::Notices;
use crate::server::{Body, reply};

const MISSING: &str = "界面文件缺失：请把完整的 ui 目录放在 elainahub.exe 旁边，再重新打开软件。";
const TEXT: &str = "text/plain; charset=utf-8";
/// NSH 文档给的严格策略，原样用。
const POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
                      img-src 'self' blob: data:; base-uri 'none'";

struct Asset {
    kind: &'static str,
    cache: &'static str,
    plain: Bytes,
    br: Option<Bytes>,
    gz: Option<Bytes>,
}

pub(crate) struct Site {
    /// 相对 `ui/` 的路径。空表示界面文件没读到。
    files: HashMap<String, Asset>,
}

impl Site {
    pub(crate) fn load(notices: &Notices) -> Site {
        let files = open().unwrap_or_else(|e| {
            // 只缺新页面，旧页和转发照常，所以只算提示。
            notices.raise(
                "info",
                "webui",
                format!("{MISSING}（{e}）"),
                format!("The UI files are missing; put the whole ui folder next to elainahub.exe and reopen: {e}"),
            );
            HashMap::new()
        });
        Site { files }
    }

    /// `rest` 是路径里 `/new` 后面的部分。
    pub(crate) fn get(&self, rest: &str, headers: &HeaderMap) -> Response<Body> {
        let mut response = self.find(rest, headers);
        let all = response.headers_mut();
        all.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
        all.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        response
    }

    fn find(&self, rest: &str, headers: &HeaderMap) -> Response<Body> {
        // 页面里是相对地址，少了末尾的斜杠会取到根上。
        let Some(name) = rest.strip_prefix('/') else {
            let mut response = reply(StatusCode::PERMANENT_REDIRECT, TEXT, Bytes::new());
            response.headers_mut().insert(LOCATION, HeaderValue::from_static("/new/"));
            return response;
        };
        if self.files.is_empty() {
            return reply(StatusCode::SERVICE_UNAVAILABLE, TEXT, Bytes::from_static(MISSING.as_bytes()));
        }
        let name = percent_decode_str(name).decode_utf8_lossy();
        // 页面自己的深链接（最后一段没有扩展名）回 index.html。
        let page = !name.rsplit('/').next().unwrap_or_default().contains('.');
        let found = self.files.get(&*name).or_else(|| page.then(|| self.files.get("index.html")).flatten());
        let Some(asset) = found else {
            return reply(StatusCode::NOT_FOUND, TEXT, Bytes::from_static("没有这个文件".as_bytes()));
        };
        let packed = [("br", &asset.br), ("gzip", &asset.gz)]
            .into_iter()
            .find_map(|(coding, body)| body.as_ref().filter(|_| accepts(headers, coding)).map(|body| (coding, body)));
        let body = packed.map_or(&asset.plain, |(_, body)| body).clone();
        let mut response = reply(StatusCode::OK, asset.kind, body);
        let all = response.headers_mut();
        all.insert(CACHE_CONTROL, HeaderValue::from_static(asset.cache));
        if asset.br.is_some() || asset.gz.is_some() {
            all.insert(VARY, HeaderValue::from_static("accept-encoding"));
        }
        if let Some((coding, _)) = packed {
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

fn open() -> io::Result<HashMap<String, Asset>> {
    let root = std::env::current_exe()?.with_file_name("ui");
    let mut all = HashMap::new();
    read(&root, &root, &mut all)?;
    if !all.contains_key("index.html") {
        return Err(io::Error::other("ui 目录里没有 index.html"));
    }
    let names: Vec<String> = all.keys().filter(|n| !n.ends_with(".br") && !n.ends_with(".gz")).cloned().collect();
    let pair = |name: String| {
        let plain = all.remove(&name)?;
        let br = all.remove(&format!("{name}.br"));
        let gz = all.remove(&format!("{name}.gz"));
        let asset = Asset { kind: kind(&name), cache: cache(&name), plain, br, gz };
        Some((name, asset))
    };
    Ok(names.into_iter().filter_map(pair).collect())
}

fn read(root: &Path, dir: &Path, out: &mut HashMap<String, Bytes>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            read(root, &path, out)?;
        } else {
            let name = path.strip_prefix(root).map_err(io::Error::other)?;
            out.insert(name.to_string_lossy().replace('\\', "/"), std::fs::read(&path)?.into());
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
