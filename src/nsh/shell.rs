//! 窗口、托盘和单实例。照 ../shell.rs 裁剪，只把 WebView2 换成 NSH 的 `AppView` 子窗口。
//! 正式移植时改 ../shell.rs 本身，不会留两份。
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use elainahub::Gateway;
use nsh_platform_windows::windows::Win32::System::Ole::OleInitialize;
use nsh_platform_windows::{AppOptions, AppView, Root};
use windows::Win32::Foundation::{
    COLORREF, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT,
    WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GetMonitorInfoW, HDC, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, w};

use crate::ui;

const CONTROL_MESSAGE: PCWSTR = w!("elainahub.control");
const CONTROL_SHOW: usize = 0;
const CONTROL_QUIT: usize = 1;
const DEFAULT_SIZE: (i32, i32) = (1100, 760);
const MIN_SIZE: (i32, i32) = (1000, 560);
const TRAY_MESSAGE: u32 = WM_APP + 1;
const TRAY_ID: u32 = 1;
const MENU_OPEN: i32 = 1;
const MENU_QUIT: i32 = 2;

pub fn message_box(text: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("elainahub"), MB_ICONERROR | MB_SETFOREGROUND);
    }
}

pub fn set_dpi_awareness() -> Result<(), String> {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .map_err(|e| format!("无法设置 DPI 感知：{e}"))
}

pub struct Instance {
    name: HSTRING,
    pub already_running: bool,
}

impl Instance {
    pub fn claim(data_dir: &Path) -> Result<Self, String> {
        let canonical =
            std::fs::canonicalize(data_dir).map_err(|e| format!("无法访问数据目录 {}：{e}", data_dir.display()))?;
        let hash = canonical
            .to_string_lossy()
            .to_lowercase()
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
        let name = HSTRING::from(format!("elainahub-{hash:016x}"));
        let mutex = HSTRING::from(format!("Local\\elainahub-{hash:016x}"));
        unsafe { CreateMutexW(None, false, &mutex) }.map_err(|e| format!("无法创建单实例锁：{e}"))?;
        let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        Ok(Self { name, already_running })
    }

    pub fn activate(&self) -> Result<(), String> {
        let message = unsafe { RegisterWindowMessageW(CONTROL_MESSAGE) };
        let hwnd = unsafe { FindWindowW(&self.name, PCWSTR::null()) }
            .map_err(|e| format!("elainahub 已在运行，但找不到它的窗口：{e}"))?;
        unsafe { PostMessageW(Some(hwnd), message, WPARAM(CONTROL_SHOW), LPARAM(0)) }
            .map_err(|e| format!("无法唤起已运行的窗口：{e}"))
    }
}

struct App {
    hwnd: HWND,
    icon: HICON,
    control_message: u32,
    taskbar_message: u32,
    gateway: RefCell<Option<Gateway>>,
    view: RefCell<Option<Rc<AppView>>>,
}

fn system_dark() -> bool {
    let mut light = 1u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut size),
        )
    };
    if status.is_err() && status != ERROR_FILE_NOT_FOUND {
        log::warn!("读取系统主题失败：{}", status.0);
    }
    status.is_ok() && light == 0
}

fn work_area(hwnd: HWND) -> windows::core::Result<(RECT, i32)> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info).ok()?;
        Ok((info.rcWork, GetDpiForWindow(hwnd) as i32))
    }
}

fn place(hwnd: HWND) -> windows::core::Result<()> {
    let (work, dpi) = work_area(hwnd)?;
    let (room_w, room_h) = (work.right - work.left, work.bottom - work.top);
    let width = (DEFAULT_SIZE.0 * dpi / 96).min(room_w);
    let height = (DEFAULT_SIZE.1 * dpi / 96).min(room_h);
    let (x, y) = (work.left + (room_w - width) / 2, work.top + (room_h - height) / 2);
    unsafe { SetWindowPos(hwnd, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE) }
}

fn focus(view: &AppView) {
    // The result is the window that had the focus, so an error can also mean that none had it.
    let previous = unsafe { SetFocus(Some(view.hwnd())) };
    if unsafe { GetFocus() } != view.hwnd() {
        log::warn!("切换焦点失败：{previous:?}");
    }
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

impl App {
    fn report(&self, what: &str, result: windows::core::Result<()>) {
        if let Err(e) = result {
            message_box(&format!("{what}失败：{e}"));
        }
    }

    fn view(&self) -> Option<Rc<AppView>> {
        self.view.borrow().clone()
    }

    fn show(&self) {
        unsafe {
            let command = if IsIconic(self.hwnd).as_bool() { SW_RESTORE } else { SW_SHOW };
            let _ = ShowWindow(self.hwnd, command);
            let _ = SetForegroundWindow(self.hwnd);
        }
        if self.view().is_none() {
            self.report("打开界面", self.open_view());
        }
    }

    fn open_view(&self) -> windows::core::Result<()> {
        let options = AppOptions { app_id: "elainahub".into(), title: "elainahub".into(), ..AppOptions::default() };
        let view = AppView::new(Some(self.hwnd), options)?;
        *self.view.borrow_mut() = Some(view.clone());
        self.fit(&view)?;
        view.load(Root::of::<ui::App>().into());
        focus(&view);
        Ok(())
    }

    fn fit(&self, view: &AppView) -> windows::core::Result<()> {
        let mut area = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut area)?;
            MoveWindow(view.hwnd(), 0, 0, area.right, area.bottom, true)
        }
    }

    /// 界面整个销毁，托盘里只剩网关。
    fn close_view(&self) {
        let view = self.view.borrow_mut().take();
        if let Some(view) = view {
            self.report("关闭界面", unsafe { DestroyWindow(view.hwnd()) });
        }
    }

    fn apply_theme(&self) {
        let dark = BOOL::from(system_dark());
        let titled = unsafe {
            DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                std::mem::size_of::<BOOL>() as u32,
            )
        };
        self.report("设置标题栏颜色", titled);
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        self.report("刷新标题栏", unsafe { SetWindowPos(self.hwnd, None, 0, 0, 0, 0, flags) });
    }

    fn erase(&self, dc: HDC) -> bool {
        let color = if system_dark() { COLORREF(0x0018_1a1c) } else { COLORREF(0x00ee_f1f2) };
        unsafe {
            let mut all = RECT::default();
            if GetClientRect(self.hwnd, &mut all).is_err() {
                return false;
            }
            let brush = CreateSolidBrush(color);
            let filled = FillRect(dc, &all, brush) != 0;
            let _ = DeleteObject(brush.into());
            filled
        }
    }

    fn destroy(&self) {
        self.report("关闭窗口", unsafe { DestroyWindow(self.hwnd) });
    }

    fn shutdown_gateway(&self) {
        let gateway = self.gateway.borrow_mut().take();
        if let Some(gateway) = gateway {
            gateway.shutdown();
        }
    }

    fn tray_data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: TRAY_MESSAGE,
            hIcon: self.icon,
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().zip("elainahub".encode_utf16()) {
            *slot = unit;
        }
        data
    }

    fn add_tray(&self) {
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &self.tray_data()) }.as_bool() {
            self.report("添加托盘图标", Err(windows::core::Error::from_thread()));
        }
    }

    fn tray_menu(&self) {
        let chosen = (|| -> windows::core::Result<i32> {
            unsafe {
                let menu = CreatePopupMenu()?;
                AppendMenuW(menu, MF_STRING, MENU_OPEN as usize, w!("打开"))?;
                AppendMenuW(menu, MF_STRING, MENU_QUIT as usize, w!("退出"))?;
                let mut at = POINT::default();
                GetCursorPos(&mut at)?;
                let _ = SetForegroundWindow(self.hwnd);
                let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, self.hwnd, None);
                PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0))?;
                DestroyMenu(menu)?;
                Ok(chosen.0)
            }
        })();
        match chosen {
            Ok(MENU_OPEN) => self.show(),
            Ok(MENU_QUIT) => self.destroy(),
            Ok(_) => {}
            Err(e) => self.report("打开托盘菜单", Err(e)),
        }
    }

    fn handle(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match message {
            WM_SIZE if wparam.0 != SIZE_MINIMIZED as usize => {
                if let Some(view) = self.view() {
                    self.report("调整界面大小", self.fit(&view));
                }
            }
            WM_SETFOCUS => {
                if let Some(view) = self.view() {
                    focus(&view);
                }
            }
            WM_DPICHANGED => {
                // SAFETY: for WM_DPICHANGED, lparam points to the suggested window rectangle.
                let to = unsafe { *(lparam.0 as *const RECT) };
                let (width, height) = (to.right - to.left, to.bottom - to.top);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                let moved = unsafe { SetWindowPos(self.hwnd, None, to.left, to.top, width, height, flags) };
                self.report("适配缩放", moved);
            }
            WM_ERASEBKGND => {
                if self.erase(HDC(wparam.0 as *mut _)) {
                    return Some(LRESULT(1));
                }
            }
            WM_SETTINGCHANGE => {
                self.apply_theme();
                // Windows sends this to top-level windows only, and NSH reads the system theme when it gets it.
                if let Some(view) = self.view() {
                    unsafe { SendMessageW(view.hwnd(), message, Some(wparam), Some(lparam)) };
                }
            }
            WM_GETMINMAXINFO => match work_area(self.hwnd) {
                Ok((work, dpi)) => {
                    // SAFETY: for WM_GETMINMAXINFO, lparam points to a MINMAXINFO.
                    let limits = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                    limits.ptMinTrackSize.x = (MIN_SIZE.0 * dpi / 96).min(work.right - work.left);
                    limits.ptMinTrackSize.y = (MIN_SIZE.1 * dpi / 96).min(work.bottom - work.top);
                    return Some(LRESULT(0));
                }
                Err(e) => self.report("限制窗口大小", Err(e)),
            },
            WM_CLOSE => {
                if self.gateway.borrow().as_ref().is_some_and(Gateway::close_to_tray) {
                    let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
                    self.close_view();
                } else {
                    self.destroy();
                }
                return Some(LRESULT(0));
            }
            WM_ENDSESSION if wparam.0 != 0 => {
                self.shutdown_gateway();
                self.destroy();
                return Some(LRESULT(0));
            }
            WM_DESTROY => {
                self.close_view();
                unsafe {
                    // Fails only when the icon was never added.
                    let _ = Shell_NotifyIconW(NIM_DELETE, &self.tray_data());
                    PostQuitMessage(0);
                }
                return Some(LRESULT(0));
            }
            TRAY_MESSAGE => {
                match lparam.0 as u32 {
                    WM_LBUTTONUP => self.show(),
                    WM_RBUTTONUP => self.tray_menu(),
                    _ => {}
                }
                return Some(LRESULT(0));
            }
            m if m == self.control_message => {
                match wparam.0 {
                    CONTROL_SHOW => self.show(),
                    CONTROL_QUIT => self.destroy(),
                    _ => {}
                }
                return Some(LRESULT(0));
            }
            m if m == self.taskbar_message => {
                // Fails when there is no icon, which is the restart case.
                let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.tray_data()) };
                self.add_tray();
            }
            _ => {}
        }
        None
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let app = APP.with(|app| app.borrow().clone());
    match app.and_then(|app| app.handle(message, wparam, lparam)) {
        Some(result) => result,
        None => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// 运行窗口，直到用户退出，再关掉网关。
pub fn run(gateway: Gateway, instance: &Instance) -> Result<(), String> {
    let app = match create(instance) {
        Ok(app) => app,
        Err(e) => {
            gateway.shutdown();
            return Err(format!("无法创建窗口：{e}"));
        }
    };
    *app.gateway.borrow_mut() = Some(gateway);
    APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));
    app.apply_theme();
    app.report("摆放窗口", place(app.hwnd));
    app.add_tray();
    app.show();

    let mut message = MSG::default();
    let result = loop {
        match unsafe { GetMessageW(&mut message, None, 0, 0) }.0 {
            0 => break Ok(()),
            -1 => break Err(format!("消息循环出错：{}", windows::core::Error::from_thread())),
            _ => unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            },
        }
    };
    app.shutdown_gateway();
    APP.with(|slot| slot.borrow_mut().take());
    result
}

fn create(instance: &Instance) -> windows::core::Result<Rc<App>> {
    unsafe {
        OleInitialize(None)?;
        let module = HINSTANCE(GetModuleHandleW(PCWSTR::null())?.0);
        // Resource id 1 is what build.rs gives the icon.
        let resource = PCWSTR(std::ptr::without_provenance(1));
        let large = LoadIconW(Some(module), resource)?;
        let (width, height) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        let small = HICON(LoadImageW(Some(module), resource, IMAGE_ICON, width, height, LR_DEFAULTCOLOR)?.0);
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            hIcon: large,
            hIconSm: small,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: PCWSTR(instance.name.as_ptr()),
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            &instance.name,
            w!("elainahub"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(module),
            None,
        )?;
        Ok(Rc::new(App {
            hwnd,
            icon: small,
            control_message: RegisterWindowMessageW(CONTROL_MESSAGE),
            taskbar_message: RegisterWindowMessageW(w!("TaskbarCreated")),
            gateway: RefCell::new(None),
            view: RefCell::new(None),
        }))
    }
}
