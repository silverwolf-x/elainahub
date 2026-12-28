//! 外部插件文件：找出来、读清单、按哈希放副本、加载。
//! 读清单时把文件当普通数据，用户点启用之前不执行里面的任何代码。
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read};
use std::mem::{MaybeUninit, offset_of};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::Arc;
use std::time::SystemTime;

use aws_lc_rs::digest;
use elaina_plugin::{ABI, ENTRY, EntryFn, MANIFEST_MAGIC, VTable};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetThreadErrorMode,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

use super::coded;
use super::manifest::Manifest;
use crate::said::Said;
use crate::secrets::hex;
use crate::wide;

/// 比它大的不看，免得把别的大文件整个读进内存。
const MAX_FILE: u64 = 64 * 1024 * 1024;
const LOADED: &str = ".loaded";
/// 只允许别人同时读，检查过的内容在加载前就改不了。
const SHARE_READ: u32 = 1;

/// `plugins/` 里的一个 DLL。
pub struct File {
    /// 不带路径的文件名。
    pub name: String,
    pub path: PathBuf,
    pub sha256: String,
    pub manifest: Result<Arc<Manifest>, String>,
    len: u64,
    modified: Option<SystemTime>,
}

fn sha256(data: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, data).as_ref())
}

fn wrong_abi(theirs: u32) -> String {
    let key = if theirs > ABI { "error.plugin.host_old" } else { "error.plugin.abi_old" };
    coded(Said::new(key).with("theirs", theirs).with("ours", ABI))
}

/// 标记后面是 4 字节小端长度和清单原文。标记末尾的数字是接口版本。O(文件长度)。
fn embedded(data: &[u8]) -> Result<&str, String> {
    let stem = &MANIFEST_MAGIC[..MANIFEST_MAGIC.len() - 2];
    let mut other = None;
    for at in memchr::memmem::find_iter(data, stem) {
        let rest = &data[at + stem.len()..];
        let Some((version, rest)) =
            rest.iter().take(10).position(|b| *b == 0).map(|end| (&rest[..end], &rest[end + 1..]))
        else {
            continue;
        };
        let Some(version) = std::str::from_utf8(version).ok().and_then(|v| v.parse::<u32>().ok()) else { continue };
        if version != ABI {
            other = Some(version);
            continue;
        }
        let text = rest
            .split_first_chunk::<4>()
            .and_then(|(len, rest)| rest.get(..u32::from_le_bytes(*len) as usize))
            .and_then(|text| std::str::from_utf8(text).ok());
        if let Some(text) = text {
            return Ok(text);
        }
    }
    Err(other.map_or_else(|| coded(Said::new("error.plugin.not_plugin")), wrong_abi))
}

/// 列出目录里的 DLL。没变过的沿用 `known` 里的结果，所以常见情况只有一次列目录。
pub fn scan(dir: &Path, known: &[Arc<File>]) -> Result<Vec<Arc<File>>, String> {
    let failed = |e: std::io::Error| {
        coded(Said::new("error.plugin.read_dir").with("path", dir.display().to_string()).with("detail", e.to_string()))
    };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(e)),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        let path = entry.path();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata();
        let (len, modified) = meta.as_ref().map_or((0, None), |m| (m.len(), m.modified().ok()));
        let same = |f: &&Arc<File>| f.path == path && f.len == len && modified.is_some() && f.modified == modified;
        if let Some(old) = known.iter().find(same) {
            files.push(old.clone());
            continue;
        }
        let read = match &meta {
            Ok(_) if len > MAX_FILE => Err(coded(Said::new("error.plugin.too_big").with("mib", MAX_FILE >> 20))),
            _ => fs::read(&path).map_err(|e| coded(Said::new("error.plugin.read").with("detail", e.to_string()))),
        };
        let (sha256, manifest) = match read {
            Err(why) => (String::new(), Err(why)),
            Ok(data) => (sha256(&data), embedded(&data).and_then(Manifest::parse).map(Arc::new)),
        };
        files.push(Arc::new(File { name, path, sha256, manifest, len, modified }));
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

fn stuck(e: std::io::Error) -> String {
    coded(Said::new("error.plugin.clean").with("detail", e.to_string()))
}

/// 删掉不再对应任何文件的旧副本。只在启动时调用，那时还没有加载任何东西。
pub fn clean(dir: &Path, files: &[Arc<File>]) -> Result<(), String> {
    let entries = match fs::read_dir(dir.join(LOADED)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(stuck(e)),
    };
    for entry in entries {
        let path = entry.map_err(stuck)?.path();
        if !files.iter().any(|f| path.file_stem().is_some_and(|stem| stem == f.sha256.as_str())) {
            fs::remove_file(&path).map_err(|e| {
                coded(Said::new("error.plugin.delete").with("path", path.display().to_string()).with("detail", e.to_string()))
            })?;
        }
    }
    Ok(())
}

/// 加载 `file` 的副本。运行的是副本，所以原文件随时能替换。
pub fn load(dir: &Path, file: &File) -> Result<VTable, String> {
    let folder = dir.join(LOADED);
    let copy = folder.join(format!("{}.dll", file.sha256));
    let failed = |e: std::io::Error| {
        coded(Said::new("error.plugin.copy").with("path", copy.display().to_string()).with("detail", e.to_string()))
    };
    let open = || -> std::io::Result<(fs::File, bool)> {
        let mut held = OpenOptions::new().read(true).share_mode(SHARE_READ).open(&copy)?;
        let mut data = Vec::new();
        held.read_to_end(&mut data)?;
        Ok((held, sha256(&data) == file.sha256))
    };
    // 副本不在、读不了或内容不对，都重做一份；重做不成再报错。
    let mut held = open().ok().filter(|(_, good)| *good);
    if held.is_none() {
        fs::create_dir_all(&folder).map_err(failed)?;
        fs::copy(&file.path, &copy).map_err(failed)?;
        held = Some(open().map_err(failed)?).filter(|(_, good)| *good);
    }
    // 握着文件直到加载完。
    let Some(_held) = held else { return Err(coded(Said::new("error.plugin.stale"))) };
    map(&copy)
}

fn map(path: &Path) -> Result<VTable, String> {
    // 相对路径会让系统去别的目录找，这里必须是完整路径。
    let path = std::path::absolute(path).map_err(|e| coded(Said::new("error.plugin.path").with("detail", e.to_string())))?;
    let entry = CString::new(ENTRY).map_err(|e| e.to_string())?;
    // SAFETY: 用户确认过这个文件。句柄从不释放，所以取到的函数指针一直有效。
    unsafe {
        let mut old = 0;
        // 坏文件会让系统弹窗并卡住这个线程。设不上时最多是弹窗，照常加载。
        let quiet = SetThreadErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX, &mut old) != 0;
        let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
        let module = LoadLibraryExW(wide(&path).as_ptr(), null_mut(), flags);
        let why = std::io::Error::last_os_error();
        if quiet {
            // 恢复的是刚读出来的值，不会失败。
            SetThreadErrorMode(old, null_mut());
        }
        if module.is_null() {
            // 系统的文字里 %1 代表文件名。
            // 系统的文字里 %1 代表文件名。
            return Err(coded(Said::new("error.plugin.load").with("detail", why.to_string().replace("%1", "DLL"))));
        }
        let found = GetProcAddress(module, entry.as_ptr().cast());
        let found = found.ok_or_else(|| coded(Said::new("error.plugin.no_export").with("name", ENTRY)))?;
        let table = std::mem::transmute::<unsafe extern "system" fn() -> isize, EntryFn>(found)();
        read_table(table)
    }
}

/// 旧插件的表比较短，缺的钩子当作没有。
///
/// # Safety
/// `table` 是插件入口返回的指针，至少前 8 字节可读，`size` 如实填写。
unsafe fn read_table(table: *const VTable) -> Result<VTable, String> {
    if table.is_null() {
        return Err(coded(Said::new("error.plugin.no_vtable")));
    }
    // SAFETY: 由调用方保证。
    let (abi, size) = unsafe { ((*table).abi, (*table).size as usize) };
    if abi != ABI {
        return Err(wrong_abi(abi));
    }
    let required = offset_of!(VTable, request);
    if size < required {
        return Err(coded(Said::new("error.plugin.vtable")));
    }
    let mut own = MaybeUninit::<VTable>::zeroed();
    // SAFETY: 两边都至少有这么长。没有复制到的部分是零，也就是 `None`。
    unsafe {
        std::ptr::copy_nonoverlapping(table.cast::<u8>(), own.as_mut_ptr().cast::<u8>(), size.min(size_of::<VTable>()));
        let start = own.as_ptr().cast::<usize>();
        let must = [offset_of!(VTable, create), offset_of!(VTable, configure), offset_of!(VTable, destroy)];
        if must.into_iter().any(|at| *start.byte_add(at) == 0) {
            return Err(coded(Said::new("error.plugin.vtable")));
        }
        Ok(own.assume_init())
    }
}
