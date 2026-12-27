//! 断电安全的写文件：临时文件、落盘、原子改名。任何时刻断电，看到的都是完整的旧版或新版。
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
use windows::core::HSTRING;

const ACCESS_DENIED: i32 = 5;
const SHARING_VIOLATION: i32 = 32;

pub(crate) fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = File::create(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    rename(&tmp, path)
}

/// 覆盖目标，改名落盘后才返回。
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (verbatim(from)?, verbatim(to)?);
    let mut tries = 0;
    loop {
        // SAFETY: both strings are NUL-terminated and outlive the call.
        let moved = unsafe { MoveFileExW(&from, &to, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) };
        let Err(e) = moved else { return Ok(()) };
        // HRESULT 的低 16 位是 Win32 错误码。
        let e = io::Error::from_raw_os_error(e.code().0 & 0xFFFF);
        // 杀毒软件和编辑器会短暂占住文件。
        if tries == 10 || !matches!(e.raw_os_error(), Some(ACCESS_DENIED | SHARING_VIOLATION)) {
            return Err(e);
        }
        tries += 1;
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// MoveFileExW 不接受超过 260 个字符的普通路径。
fn verbatim(path: &Path) -> io::Result<HSTRING> {
    let missing = || io::Error::from(io::ErrorKind::InvalidInput);
    let dir = path.parent().ok_or_else(missing)?.canonicalize()?;
    Ok(HSTRING::from(dir.join(path.file_name().ok_or_else(missing)?).as_path()))
}
