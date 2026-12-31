//! 主程序用到的 Windows 接口：窗口、托盘、控制台和注册表。只声明用到的，照 windows-sys 0.101 的 x64 定义抄，名字和系统一致。
//! 不用 windows-sys：为这些声明要多编四秒多。库里零星用到的写在用的地方。
#![allow(dead_code, non_camel_case_types, non_snake_case, non_upper_case_globals)]
use std::ffi::c_void;

pub type BOOL = i32;
pub type HANDLE = *mut c_void;
pub type HICON = *mut c_void;
pub type HKEY = *mut c_void;
pub type HWND = *mut c_void;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type PCWSTR = *const u16;
pub type STD_HANDLE = u32;
pub type WIN32_ERROR = u32;
pub type WPARAM = usize;

pub const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
pub const COINIT_APARTMENTTHREADED: i32 = 2;
pub const COINIT_DISABLE_OLE1DDE: i32 = 4;
pub const CTRL_BREAK_EVENT: u32 = 1;
pub const CTRL_C_EVENT: u32 = 0;
pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: *mut c_void = -4_isize as _;
pub const ERROR_ALREADY_EXISTS: WIN32_ERROR = 183;
pub const ERROR_FILE_NOT_FOUND: WIN32_ERROR = 2;
pub const ERROR_SUCCESS: WIN32_ERROR = 0;
pub const HKEY_CURRENT_USER: HKEY = -2147483647_isize as _;
pub const IMAGE_ICON: u32 = 1;
pub const INVALID_HANDLE_VALUE: HANDLE = -1_isize as _;
pub const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 8192;
pub const JobObjectExtendedLimitInformation: i32 = 9;
pub const LR_DEFAULTCOLOR: u32 = 0;
pub const MB_ICONERROR: u32 = 16;
pub const MB_SETFOREGROUND: u32 = 65536;
pub const MF_CHECKED: u32 = 8;
pub const MF_GRAYED: u32 = 1;
pub const MF_STRING: u32 = 0;
pub const MF_UNCHECKED: u32 = 0;
pub const NIF_ICON: u32 = 2;
pub const NIF_INFO: u32 = 16;
pub const NIF_MESSAGE: u32 = 1;
pub const NIF_TIP: u32 = 4;
pub const NIM_ADD: u32 = 0;
pub const NIM_DELETE: u32 = 2;
pub const NIM_MODIFY: u32 = 1;
pub const NIN_BALLOONUSERCLICK: u32 = 1029;
pub const REG_SZ: u32 = 1;
pub const RRF_RT_REG_SZ: u32 = 2;
pub const SM_CXSMICON: i32 = 49;
pub const SM_CYSMICON: i32 = 50;
pub const STD_ERROR_HANDLE: STD_HANDLE = -12_i32 as u32;
pub const STD_OUTPUT_HANDLE: STD_HANDLE = -11_i32 as u32;
pub const SW_SHOWNORMAL: i32 = 1;
pub const TPM_RETURNCMD: u32 = 256;
pub const TPM_RIGHTBUTTON: u32 = 2;
pub const WM_APP: u32 = 32768;
pub const WM_CLOSE: u32 = 16;
pub const WM_DESTROY: u32 = 2;
pub const WM_ENDSESSION: u32 = 22;
pub const WM_LBUTTONDOWN: u32 = 513;
pub const WM_LBUTTONUP: u32 = 514;
pub const WM_NULL: u32 = 0;
pub const WM_RBUTTONUP: u32 = 517;
pub const WS_EX_TOOLWINDOW: u32 = 128;
pub const WS_POPUP: u32 = 0x8000_0000;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Default)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
pub struct MSG {
    pub hwnd: HWND,
    pub message: u32,
    pub wParam: WPARAM,
    pub lParam: LPARAM,
    pub time: u32,
    pub pt: POINT,
}

#[repr(C)]
pub struct WNDCLASSEXW {
    pub cbSize: u32,
    pub style: u32,
    pub lpfnWndProc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
    pub cbClsExtra: i32,
    pub cbWndExtra: i32,
    pub hInstance: *mut c_void,
    pub hIcon: HICON,
    pub hCursor: *mut c_void,
    pub hbrBackground: *mut c_void,
    pub lpszMenuName: PCWSTR,
    pub lpszClassName: PCWSTR,
    pub hIconSm: HICON,
}

#[repr(C)]
pub struct NOTIFYICONDATAW {
    pub cbSize: u32,
    pub hWnd: HWND,
    pub uID: u32,
    pub uFlags: u32,
    pub uCallbackMessage: u32,
    pub hIcon: HICON,
    pub szTip: [u16; 128],
    pub dwState: u32,
    pub dwStateMask: u32,
    pub szInfo: [u16; 256],
    pub uVersion: u32,
    pub szInfoTitle: [u16; 64],
    pub dwInfoFlags: u32,
    pub guidItem: [u32; 4],
    pub hBalloonIcon: HICON,
}

#[repr(C)]
pub struct NOTIFYICONIDENTIFIER {
    pub cbSize: u32,
    pub hWnd: HWND,
    pub uID: u32,
    pub guidItem: [u32; 4],
}

#[repr(C)]
#[derive(Default)]
pub struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
    pub PerProcessUserTimeLimit: i64,
    pub PerJobUserTimeLimit: i64,
    pub LimitFlags: u32,
    pub MinimumWorkingSetSize: usize,
    pub MaximumWorkingSetSize: usize,
    pub ActiveProcessLimit: u32,
    pub Affinity: usize,
    pub PriorityClass: u32,
    pub SchedulingClass: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    pub BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION,
    /// IO_COUNTERS，六个 u64。
    pub IoInfo: [u64; 6],
    pub ProcessMemoryLimit: usize,
    pub JobMemoryLimit: usize,
    pub PeakProcessMemoryUsed: usize,
    pub PeakJobMemoryUsed: usize,
}

macro_rules! zeroed {
    ($($name:ident)*) => {$(
        impl Default for $name {
            fn default() -> Self {
                // SAFETY: 里面只有整数、裸指针、整数数组和可空的函数指针，全 0 都有效。
                unsafe { std::mem::zeroed() }
            }
        }
    )*};
}
zeroed!(MSG WNDCLASSEXW NOTIFYICONDATAW NOTIFYICONIDENTIFIER);

/// 以 0 结尾的 UTF-16 常量，只收 ASCII。
macro_rules! w {
    ($text:literal) => {{
        const WIDE: &[u16; $text.len() + 1] = &$crate::win::utf16($text);
        WIDE.as_ptr()
    }};
}
pub(crate) use w;

pub const fn utf16<const N: usize>(text: &str) -> [u16; N] {
    let bytes = text.as_bytes();
    let mut wide = [0u16; N];
    let mut at = 0;
    while at < bytes.len() {
        assert!(bytes[at].is_ascii());
        wide[at] = bytes[at] as u16;
        at += 1;
    }
    wide
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn AssignProcessToJobObject(hjob: HANDLE, hprocess: HANDLE) -> BOOL;
    pub fn AttachConsole(dwprocessid: u32) -> BOOL;
    pub fn CreateJobObjectW(lpjobattributes: *const c_void, lpname: PCWSTR) -> HANDLE;
    pub fn CreateMutexW(lpmutexattributes: *const c_void, binitialowner: BOOL, lpname: PCWSTR) -> HANDLE;
    pub fn GetLastError() -> WIN32_ERROR;
    pub fn GetModuleHandleW(lpmodulename: PCWSTR) -> *mut c_void;
    pub fn GetStdHandle(nstdhandle: STD_HANDLE) -> HANDLE;
    pub fn OutputDebugStringW(lpoutputstring: PCWSTR);
    pub fn SetConsoleCtrlHandler(handlerroutine: Option<unsafe extern "system" fn(ctrltype: u32) -> BOOL>, add: BOOL) -> BOOL;
    pub fn SetInformationJobObject(hjob: HANDLE, jobobjectinformationclass: i32, lpjobobjectinformation: *const c_void, cbjobobjectinformationlength: u32) -> BOOL;
    pub fn SetStdHandle(nstdhandle: STD_HANDLE, hhandle: HANDLE) -> BOOL;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn AllowSetForegroundWindow(dwprocessid: u32) -> BOOL;
    pub fn AppendMenuW(hmenu: *mut c_void, uflags: u32, uidnewitem: usize, lpnewitem: PCWSTR) -> BOOL;
    pub fn CreatePopupMenu() -> *mut c_void;
    pub fn CreateWindowExW(dwexstyle: u32, lpclassname: PCWSTR, lpwindowname: PCWSTR, dwstyle: u32, x: i32, y: i32, nwidth: i32, nheight: i32, hwndparent: HWND, hmenu: *mut c_void, hinstance: *mut c_void, lpparam: *const c_void) -> HWND;
    pub fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    pub fn DestroyMenu(hmenu: *mut c_void) -> BOOL;
    pub fn DestroyWindow(hwnd: HWND) -> BOOL;
    pub fn DispatchMessageW(lpmsg: *const MSG) -> LRESULT;
    pub fn FindWindowW(lpclassname: PCWSTR, lpwindowname: PCWSTR) -> HWND;
    pub fn GetCursorPos(lppoint: *mut POINT) -> BOOL;
    pub fn GetDpiForWindow(hwnd: HWND) -> u32;
    pub fn GetMessageW(lpmsg: *mut MSG, hwnd: HWND, wmsgfiltermin: u32, wmsgfiltermax: u32) -> BOOL;
    pub fn GetSystemMetrics(nindex: i32) -> i32;
    pub fn GetWindowThreadProcessId(hwnd: HWND, lpdwprocessid: *mut u32) -> u32;
    pub fn LoadImageW(hinst: *mut c_void, name: PCWSTR, r#type: u32, cx: i32, cy: i32, fuload: u32) -> HANDLE;
    pub fn MessageBoxW(hwnd: HWND, lptext: PCWSTR, lpcaption: PCWSTR, utype: u32) -> i32;
    pub fn PostMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> BOOL;
    pub fn PostQuitMessage(nexitcode: i32);
    pub fn RegisterClassExW(param0: *const WNDCLASSEXW) -> u16;
    pub fn RegisterWindowMessageW(lpstring: PCWSTR) -> u32;
    pub fn SetForegroundWindow(hwnd: HWND) -> BOOL;
    pub fn SetProcessDpiAwarenessContext(value: *mut c_void) -> BOOL;
    pub fn TrackPopupMenu(hmenu: *mut c_void, uflags: u32, x: i32, y: i32, nreserved: i32, hwnd: HWND, prcrect: *const RECT) -> BOOL;
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn ShellExecuteW(hwnd: HWND, lpoperation: PCWSTR, lpfile: PCWSTR, lpparameters: PCWSTR, lpdirectory: PCWSTR, nshowcmd: i32) -> *mut c_void;
    pub fn Shell_NotifyIconGetRect(identifier: *const NOTIFYICONIDENTIFIER, iconlocation: *mut RECT) -> i32;
    pub fn Shell_NotifyIconW(dwmessage: u32, lpdata: *const NOTIFYICONDATAW) -> BOOL;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn RegDeleteKeyValueW(hkey: HKEY, lpsubkey: PCWSTR, lpvaluename: PCWSTR) -> WIN32_ERROR;
    pub fn RegGetValueW(hkey: HKEY, lpsubkey: PCWSTR, lpvalue: PCWSTR, dwflags: u32, pdwtype: *mut u32, pvdata: *mut c_void, pcbdata: *mut u32) -> WIN32_ERROR;
    pub fn RegSetKeyValueW(hkey: HKEY, lpsubkey: PCWSTR, lpvaluename: PCWSTR, dwtype: u32, lpdata: *const c_void, cbdata: u32) -> WIN32_ERROR;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn CoInitializeEx(pvreserved: *const c_void, dwcoinit: u32) -> i32;
}
