//! 解开 ft-bodies 用 Windows 自带压缩存下的正文。
use std::ffi::c_void;
use std::io::Error;
use std::ptr;

const XPRESS_HUFF: u32 = 4;

#[link(name = "cabinet")]
unsafe extern "system" {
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

/// `len` 是原文长度。
pub fn unpack(input: &[u8], len: usize) -> Result<Vec<u8>, Error> {
    let mut handle = ptr::null_mut();
    // SAFETY: `handle` 是本函数的变量；空的分配器表示用系统默认的。
    if unsafe { CreateDecompressor(XPRESS_HUFF, ptr::null(), &raw mut handle) } == 0 {
        return Err(Error::last_os_error());
    }
    let mut output = vec![0_u8; len];
    let mut used = 0;
    // SAFETY: 两块内存的长度和传进去的一致，`handle` 刚打开。
    let done = unsafe {
        Decompress(handle, input.as_ptr().cast(), input.len(), output.as_mut_ptr().cast(), len, &raw mut used) != 0
    };
    // 关闭会改掉错误码，先读。
    let result = if done { Ok(()) } else { Err(Error::last_os_error()) };
    // SAFETY: `handle` 只关这一次，之后不再用。
    if unsafe { CloseDecompressor(handle) } == 0 {
        return Err(Error::last_os_error());
    }
    output.truncate(used);
    result.map(|()| output)
}
