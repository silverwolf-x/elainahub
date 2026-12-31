//! Windows 自带的压缩，不用带一个压缩库。特性 `xpress` 打开才编译。
use std::ffi::c_void;
use std::io::Error;
use std::ptr;

/// 最快的一种。实测 1 MiB 的请求 JSON 约 1 毫秒，压到约 7%。
const XPRESS_HUFF: u32 = 4;
/// ERROR_INSUFFICIENT_BUFFER
const NO_ROOM: i32 = 122;

type Open = unsafe extern "system" fn(u32, *const c_void, *mut *mut c_void) -> i32;
type Work = unsafe extern "system" fn(*mut c_void, *const c_void, usize, *mut c_void, usize, *mut usize) -> i32;
type Close = unsafe extern "system" fn(*mut c_void) -> i32;

// 写成 raw-dylib，链接时不用找导入库。Linux 上交叉编用的 rust-mingw 包里没有 cabinet 的。
#[link(name = "cabinet", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateCompressor(algorithm: u32, allocator: *const c_void, handle: *mut *mut c_void) -> i32;
    fn Compress(
        handle: *mut c_void,
        input: *const c_void,
        len: usize,
        output: *mut c_void,
        room: usize,
        used: *mut usize,
    ) -> i32;
    fn CloseCompressor(handle: *mut c_void) -> i32;
    fn CreateDecompressor(algorithm: u32, allocator: *const c_void, handle: *mut *mut c_void) -> i32;
    fn Decompress(
        handle: *mut c_void,
        input: *const c_void,
        len: usize,
        output: *mut c_void,
        room: usize,
        used: *mut usize,
    ) -> i32;
    fn CloseDecompressor(handle: *mut c_void) -> i32;
}

fn run((open, work, close): (Open, Work, Close), input: &[u8], room: usize) -> Result<Vec<u8>, Error> {
    let mut handle = ptr::null_mut();
    // SAFETY: `handle` 是本函数的变量；空的分配器表示用系统默认的。
    if unsafe { open(XPRESS_HUFF, ptr::null(), &raw mut handle) } == 0 {
        return Err(Error::last_os_error());
    }
    let mut output = vec![0_u8; room];
    let mut used = 0;
    // SAFETY: 两块内存的长度和传进去的一致，`handle` 刚打开。
    let done = unsafe {
        work(handle, input.as_ptr().cast(), input.len(), output.as_mut_ptr().cast(), room, &raw mut used) != 0
    };
    // 关闭会改掉错误码，先读。
    let result = if done { Ok(()) } else { Err(Error::last_os_error()) };
    // SAFETY: `handle` 只关这一次，之后不再用。
    if unsafe { close(handle) } == 0 {
        return Err(Error::last_os_error());
    }
    output.truncate(used);
    result.map(|()| output)
}

/// 压不小时返回 `None`。
pub fn pack(input: &[u8]) -> Result<Option<Vec<u8>>, Error> {
    match run((CreateCompressor, Compress, CloseCompressor), input, input.len()) {
        Err(e) if e.raw_os_error() == Some(NO_ROOM) => Ok(None),
        result => result.map(Some),
    }
}

/// `len` 是原文长度。
pub fn unpack(input: &[u8], len: usize) -> Result<Vec<u8>, Error> {
    run((CreateDecompressor, Decompress, CloseDecompressor), input, len)
}
