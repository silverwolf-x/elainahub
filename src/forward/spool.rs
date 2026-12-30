//! 临时文件存原始媒体请求。每次上游尝试按偏移读取，连接切换时互不改变文件位置。
use std::fs::{File, OpenOptions};
use std::io;
use std::ops::Range;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use bytes::{Bytes, BytesMut};
use tokio::sync::SemaphorePermit;
use tokio::task::{JoinHandle, spawn_blocking};

pub(crate) const BLOCK: usize = 64 * 1024;

pub(super) struct Spool {
    file: File,
    _slot: Option<SemaphorePermit<'static>>,
}

impl Spool {
    pub(super) fn new(file: File, slot: Option<SemaphorePermit<'static>>) -> Self {
        Self { file, _slot: slot }
    }
}

pub(crate) async fn create() -> io::Result<tokio::fs::File> {
    let file = spawn_blocking(|| {
        let name = format!("elainahub-upload-{}-{}", std::process::id(), crate::store::next_id());
        let path = std::env::temp_dir().join(name);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
            options.custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        #[cfg(unix)]
        std::fs::remove_file(&path)?;
        Ok::<_, io::Error>(file)
    }).await.map_err(io::Error::other)??;
    let mut file = tokio::fs::File::from_std(file);
    file.set_max_buf_size(BLOCK);
    Ok(file)
}

fn read(file: &File, at: u64, size: usize) -> io::Result<Bytes> {
    let mut block = BytesMut::zeroed(size);
    #[cfg(windows)]
    let n = std::os::windows::fs::FileExt::seek_read(file, &mut block, at)?;
    #[cfg(unix)]
    let n = std::os::unix::fs::FileExt::read_at(file, &mut block, at)?;
    if n == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    block.truncate(n);
    Ok(block.freeze())
}

pub(crate) struct Reader {
    file: Arc<Spool>,
    at: u64,
    end: u64,
    edit: Option<(Range<u64>, Bytes)>,
    read: Option<JoinHandle<io::Result<Bytes>>>,
}

impl Reader {
    pub(super) fn new(file: Arc<Spool>, end: u64, edit: Option<(&Range<usize>, Bytes)>) -> Self {
        let edit = edit.map(|(range, bytes)| (range.start as u64..range.end as u64, bytes));
        Self { file, at: 0, end, edit, read: None }
    }

    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        if let Some((range, bytes)) = self.edit.take_if(|(range, _)| range.start == self.at) {
            self.at = range.end;
            return Poll::Ready(Some(Ok(bytes)));
        }
        if self.at == self.end {
            return Poll::Ready(None);
        }
        let task = self.read.get_or_insert_with(|| {
            let at = self.at;
            let stop = self.edit.as_ref().map_or(self.end, |(range, _)| range.start);
            let size = (stop - at).min(BLOCK as u64) as usize;
            let file = self.file.clone();
            spawn_blocking(move || read(&file.file, at, size))
        });
        let result = ready!(Pin::new(task).poll(cx));
        self.read = None;
        let result = result.map_err(io::Error::other).and_then(|read| read);
        match &result {
            Ok(bytes) => self.at += bytes.len() as u64,
            Err(_) => self.at = self.end,
        }
        Poll::Ready(Some(result))
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(read) = &self.read {
            read.abort();
        }
    }
}
