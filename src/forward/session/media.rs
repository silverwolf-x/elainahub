use std::io::{self, SeekFrom};
use std::path::PathBuf;
use std::time::Duration;

use http_body_util::{BodyDataStream, BodyExt};
use hyper::StatusCode;
use hyper::body::{Body as _, Incoming};
use tokio::fs::File;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::config::{Config, random_hex};
use crate::forward::upload::SendBody;
use crate::said::Said;

pub(super) const DEFAULT_MODEL: &str = "sora-2";
const LIMIT: u64 = 64 * 1024 * 1024;
const MODEL_LIMIT: usize = 256;
const BLOCK: usize = 32 * 1024;
const IDLE: Duration = Duration::from_secs(120);
static SPOOLS: Semaphore = Semaphore::const_new(8);

pub(super) async fn read(
    dir: PathBuf,
    config: &Config,
    mut body: Incoming,
    content_type: &str,
) -> Result<(SendBody, Option<String>), (StatusCode, Said)> {
    let invalid = || (StatusCode::BAD_REQUEST, Said::new("error.video_form"));
    let disk = |error: io::Error| {
        log::warn!("视频上传暂存失败（{:?}）", error.kind());
        (StatusCode::INSUFFICIENT_STORAGE, Said::new("error.video_spool"))
    };
    let parse = |error: multer::Error| {
        if let multer::Error::StreamReadFailed(error) = &error {
            let kind = error.downcast_ref::<io::Error>().map_or(io::ErrorKind::Other, io::Error::kind);
            return disk(kind.into());
        }
        log::warn!("视频 multipart 解析失败（{:?}）", std::mem::discriminant(&error));
        invalid()
    };
    let boundary = multer::parse_boundary(content_type).map_err(parse)?;
    if boundary.is_empty() || boundary.len() > 70 {
        return Err(invalid());
    }
    let limit = [config.max_body_mb, config.max_total_body_mb].into_iter()
        .filter(|&mib| mib != 0).fold(LIMIT, |limit, mib| limit.min(u64::from(mib) << 20));
    let large = || (StatusCode::PAYLOAD_TOO_LARGE, Said::new("attempt.body_too_large").with("mib", limit >> 20));
    if body.size_hint().lower() > limit {
        return Err(large());
    }
    let slot = SPOOLS.try_acquire().map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, Said::new("error.video_spool_busy")))?;
    let name = random_hex(16).map_err(|why| (StatusCode::INTERNAL_SERVER_ERROR, why))?;
    let path = dir.join(format!(".video-upload-{name}"));
    let file = tokio::task::spawn_blocking(move || open(path)).await.map_err(|error| disk(io::Error::other(error.to_string())))?;
    let mut file = File::from_std(file.map_err(disk)?);
    file.set_max_buf_size(BLOCK);
    let mut length = 0;
    loop {
        let frame = timeout(IDLE, body.frame()).await
            .map_err(|_| (StatusCode::REQUEST_TIMEOUT, Said::new("attempt.body_cut")))?;
        let Some(frame) = frame else { break };
        let frame = frame.map_err(|error| {
            log::warn!("读取视频上传时断开：{error}");
            (StatusCode::BAD_REQUEST, Said::new("attempt.body_cut"))
        })?;
        let Ok(bytes) = frame.into_data() else { continue };
        length += bytes.len() as u64;
        if length > limit {
            return Err(large());
        }
        file.write_all(&bytes).await.map_err(disk)?;
    }
    file.flush().await.map_err(disk)?;
    file.seek(SeekFrom::Start(0)).await.map_err(disk)?;
    let mut reader = file.try_clone().await.map_err(disk)?;
    reader.set_max_buf_size(BLOCK);
    let stream = BodyDataStream::new(SendBody::from_file(reader, length, None));
    let limits = multer::SizeLimit::new().whole_stream(limit).per_header(16 * 1024).for_field("model", MODEL_LIMIT as u64);
    let mut multipart = multer::Multipart::with_constraints(stream, boundary, multer::Constraints::new().size_limit(limits));
    let mut model = None;
    while let Some(field) = multipart.next_field().await.map_err(parse)? {
        if field.name() == Some("client_metadata") {
            return Err((StatusCode::BAD_REQUEST, Said::new("error.private_metadata").with("field", "client_metadata")));
        }
        if field.name() != Some("model") {
            continue;
        }
        if model.is_some() || field.file_name().is_some() {
            return Err(invalid());
        }
        let value = field.bytes().await.map_err(parse)?;
        let value = std::str::from_utf8(&value).map_err(|error| {
            log::warn!("视频 multipart 的模型字段不是 UTF-8，位置 {}", error.valid_up_to());
            invalid()
        })?;
        if value.is_empty() {
            return Err(invalid());
        }
        model = Some(value.to_owned());
    }
    drop(multipart);
    file.seek(SeekFrom::Start(0)).await.map_err(disk)?;
    Ok((SendBody::from_file(file, length, Some(slot)), model))
}

fn open(path: PathBuf) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE};
        options.attributes(FILE_ATTRIBUTE_TEMPORARY).custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&path)?;
    #[cfg(not(windows))]
    std::fs::remove_file(path)?;
    Ok(file)
}
