use elainahub::Gateway;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{
    COLORREF, E_POINTER, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT,
    POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GetMonitorInfoW, HDC, InvalidateRect, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};

const CONTROL_MESSAGE: PCWSTR = w!("elainahub.control");
const CONTROL_SHOW: usize = 0;
const CONTROL_QUIT: usize = 1;
const CONTROL_RESTART_UI: usize = 2;
/// A WebView2 that dies again this soon after a restart is not coming back on its own.
const RESTART_LOOP: Duration = Duration::from_secs(30);
// At 96 dpi. The minimum keeps the channel table free of a horizontal scroll bar.
const DEFAULT_SIZE: (i32, i32) = (1100, 760);
const MIN_SIZE: (i32, i32) = (1000, 560);
const TRAY_MESSAGE: u32 = WM_APP + 1;
/// `App::notes` has something to show.
const NOTE_MESSAGE: u32 = WM_APP + 2;
const TRAY_ID: u32 = 1;
const MENU_OPEN: i32 = 1;
const MENU_QUIT: i32 = 2;
const RUNTIME_MISSING: &str = "未检测到 Microsoft Edge WebView2 运行时。\n请从官方地址下载安装后重新打开 elainahub：\nhttps://developer.microsoft.com/microsoft-edge/webview2/";

pub fn message_box(text: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("elainahub"), MB_ICONERROR | MB_SETFOREGROUND);
    }
}

pub fn set_dpi_awareness() -> Result<(), String> {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .map_err(|e| format!("无法设置 DPI 感知：{e}"))
}

/// One instance per data directory: the mutex and the window class share a name derived from it.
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
        // The uninstaller waits on this fixed name, whatever the data directory is.
        unsafe { CreateMutexW(None, false, w!("Local\\elainahub-running")) }
            .map_err(|e| format!("无法创建运行标记：{e}"))?;
        Ok(Self { name, already_running })
    }

    pub fn activate(&self) -> Result<(), String> {
        let message = unsafe { RegisterWindowMessageW(CONTROL_MESSAGE) };
        // The first instance may still be starting its gateway, so its window can lag the mutex.
        for _ in 0..50 {
            if let Ok(hwnd) = unsafe { FindWindowW(&self.name, PCWSTR::null()) } {
                let mut process = 0;
                unsafe {
                    GetWindowThreadProcessId(hwnd, Some(&mut process));
                    // Refused when we are not the foreground process; the window then only flashes.
                    let _ = AllowSetForegroundWindow(process);
                    return PostMessageW(Some(hwnd), message, WPARAM(CONTROL_SHOW), LPARAM(0))
                        .map_err(|e| format!("无法唤起已运行的窗口：{e}"));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Err("elainahub 已在运行，但没有可打开的窗口（可能处于无窗口模式）。".into())
    }
}

/// Gives a windowless (`--headless`) instance a hidden window, so the installer, the uninstaller and
/// sign-out can ask it to quit; without one they can only leave its exe locked.
pub fn watch_quit(stop: mpsc::Sender<()>) -> Result<(), String> {
    let (ready, created) = mpsc::channel();
    std::thread::spawn(move || {
        let window = quit_window();
        let ok = window.is_ok();
        QUIT.with(|slot| *slot.borrow_mut() = Some(stop));
        // The receiver is blocked in recv below, so this cannot fail.
        let _ = ready.send(window);
        if ok {
            let mut message = MSG::default();
            while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
                unsafe { DispatchMessageW(&message) };
            }
        }
    });
    created.recv().map_err(|e| format!("退出监听线程异常结束：{e}"))?
}

thread_local! {
    static QUIT: RefCell<Option<mpsc::Sender<()>>> = const { RefCell::new(None) };
}

fn quit_window() -> Result<(), String> {
    let failed = |e: windows::core::Error| format!("无法创建退出监听窗口：{e}");
    unsafe {
        let module = HINSTANCE(GetModuleHandleW(PCWSTR::null()).map_err(failed)?.0);
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(quit_proc),
            hInstance: module,
            lpszClassName: w!("elainahub.headless"),
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(failed(windows::core::Error::from_thread()));
        }
        // Top level, not message-only: broadcasts skip message-only windows.
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class.lpszClassName,
            w!("elainahub"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module),
            None,
        )
        .map_err(failed)?;
    }
    Ok(())
}

unsafe extern "system" fn quit_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let control = unsafe { RegisterWindowMessageW(CONTROL_MESSAGE) };
    let ending = message == WM_ENDSESSION && wparam.0 != 0;
    if ending || message == WM_CLOSE || (message == control && wparam.0 == CONTROL_QUIT) {
        QUIT.with(|slot| {
            if let Some(stop) = slot.borrow().as_ref() {
                // A send error means the main thread is already shutting down.
                let _ = stop.send(());
            }
        });
        if ending {
            // Windows may kill the process as soon as this returns.
            std::thread::sleep(Duration::from_secs(5));
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// Only web addresses: anything else would let the page start programs.
fn browse(hwnd: HWND, uri: &str) {
    if !uri.starts_with("https://") && !uri.starts_with("http://") {
        return;
    }
    let none = PCWSTR::null();
    let code = unsafe { ShellExecuteW(Some(hwnd), w!("open"), &HSTRING::from(uri), none, none, SW_SHOWNORMAL) };
    // By contract a result above 32 is success.
    if code.0 as usize <= 32 {
        message_box(&format!("打不开浏览器（错误码 {}）。请复制这个网址，自己打开：\n{uri}", code.0 as usize));
    }
}

enum Web {
    Closed,
    Pending(u64),
    Ready(ICoreWebView2Controller),
}

struct App {
    hwnd: HWND,
    user_data: HSTRING,
    url: HSTRING,
    icon: HICON,
    control_message: u32,
    taskbar_message: u32,
    gateway: RefCell<Option<Gateway>>,
    web: RefCell<Web>,
    generation: Cell<u64>,
    restarted: Cell<Option<Instant>>,
    /// Title and text of the notifications plugins asked for.
    notes: mpsc::Receiver<(String, String)>,
}

/// Cuts what does not fit, between characters, and keeps the closing zero.
fn fill(slot: &mut [u16], text: &str) {
    let mut at = 0;
    for c in text.chars() {
        let mut pair = [0; 2];
        let units = c.encode_utf16(&mut pair);
        if at + units.len() >= slot.len() {
            break;
        }
        slot[at..at + units.len()].copy_from_slice(units);
        at += units.len();
    }
}

fn system_dark() -> Result<bool, u32> {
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
    // A missing value means the user never left the light default.
    if status.is_err() && status != ERROR_FILE_NOT_FOUND {
        return Err(status.0);
    }
    Ok(status.is_ok() && light == 0)
}

/// The page's `--bg`, so neither the empty window nor a loading WebView flashes another colour.
fn background(dark: bool) -> (u8, u8, u8) {
    if dark { (0x1c, 0x1a, 0x18) } else { (0xf2, 0xf1, 0xee) }
}

/// The work area of the window's monitor and the window's dpi.
fn work_area(hwnd: HWND) -> windows::core::Result<(RECT, i32)> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info).ok()?;
        Ok((info.rcWork, GetDpiForWindow(hwnd) as i32))
    }
}

/// Default size, shrunk to the screen and centred: 1100x760 does not fit a 1366x768 laptop at 125%.
fn place(hwnd: HWND) -> windows::core::Result<()> {
    let (work, dpi) = work_area(hwnd)?;
    let (room_w, room_h) = (work.right - work.left, work.bottom - work.top);
    let width = (DEFAULT_SIZE.0 * dpi / 96).min(room_w);
    let height = (DEFAULT_SIZE.1 * dpi / 96).min(room_h);
    let (x, y) = (work.left + (room_w - width) / 2, work.top + (room_h - height) / 2);
    unsafe { SetWindowPos(hwnd, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE) }
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

impl App {
    // No RefCell borrow is held across a Win32 or COM call: those can re-enter the window procedure.
    fn controller(&self) -> Option<ICoreWebView2Controller> {
        match &*self.web.borrow() {
            Web::Ready(controller) => Some(controller.clone()),
            _ => None,
        }
    }

    fn is_pending(&self, generation: u64) -> bool {
        matches!(*self.web.borrow(), Web::Pending(current) if current == generation)
    }

    fn report(&self, what: &str, result: windows::core::Result<()>) {
        if let Err(e) = result {
            let title = HSTRING::from(format!("elainahub - {what}失败：{e}"));
            if unsafe { SetWindowTextW(self.hwnd, &title) }.is_err() {
                message_box(&title.to_string_lossy());
            }
        }
    }

    fn show(self: &Rc<Self>) {
        unsafe {
            let command = if IsIconic(self.hwnd).as_bool() { SW_RESTORE } else { SW_SHOW };
            let _ = ShowWindow(self.hwnd, command);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.open_web();
    }

    fn open_web(self: &Rc<Self>) {
        if !matches!(*self.web.borrow(), Web::Closed) {
            return;
        }
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        *self.web.borrow_mut() = Web::Pending(generation);
        let app = self.clone();
        let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, environment| {
            if app.is_pending(generation) {
                let created = result
                    .and_then(|()| environment.ok_or_else(|| E_POINTER.into()))
                    .and_then(|environment| app.create_controller(environment, generation));
                if let Err(e) = created {
                    app.web_failed(e);
                }
            }
            Ok(())
        }));
        let started = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &self.user_data,
                None::<&ICoreWebView2EnvironmentOptions>,
                &handler,
            )
        };
        if let Err(e) = started {
            self.web_failed(e);
        }
    }

    fn create_controller(
        self: &Rc<Self>,
        environment: ICoreWebView2Environment,
        generation: u64,
    ) -> windows::core::Result<()> {
        let app = self.clone();
        let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
            let created: windows::core::Result<ICoreWebView2Controller> =
                result.and_then(|()| controller.ok_or_else(|| E_POINTER.into()));
            match created {
                // The window went to the tray while WebView2 was starting.
                Ok(controller) if !app.is_pending(generation) => {
                    app.report("关闭界面", unsafe { controller.Close() });
                }
                Ok(controller) => {
                    if let Err(e) = app.attach(controller) {
                        app.web_failed(e);
                    }
                }
                Err(e) if app.is_pending(generation) => app.web_failed(e),
                Err(_) => {}
            }
            Ok(())
        }));
        unsafe { environment.CreateCoreWebView2Controller(self.hwnd, &handler) }
    }

    fn attach(&self, controller: ICoreWebView2Controller) -> windows::core::Result<()> {
        *self.web.borrow_mut() = Web::Ready(controller.clone());
        unsafe {
            let (r, g, b) = background(system_dark().unwrap_or(false));
            controller.cast::<ICoreWebView2Controller2>()?.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 255,
                R: r,
                G: g,
                B: b,
            })?;
            // A dropped file would replace the page, and nothing leads back to it.
            controller.cast::<ICoreWebView2Controller4>()?.SetAllowExternalDrop(false)?;
            let mut bounds = RECT::default();
            GetClientRect(self.hwnd, &mut bounds)?;
            controller.SetBounds(bounds)?;
            controller.SetIsVisible(!IsIconic(self.hwnd).as_bool())?;
            let webview = controller.CoreWebView2()?;
            if !cfg!(debug_assertions) {
                let settings = webview.Settings()?;
                settings.SetAreDevToolsEnabled(false)?;
                settings.SetAreDefaultContextMenusEnabled(false)?;
            }
            let (hwnd, restart, page) = (self.hwnd, self.control_message, self.generation.get());
            let failed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                args.ProcessFailedKind(&mut kind)?;
                // GPU and utility processes are restarted by WebView2; a dead browser or renderer
                // leaves a blank window. Posted, because the controller is closed to recover.
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                    || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                {
                    PostMessageW(Some(hwnd), restart, WPARAM(CONTROL_RESTART_UI), LPARAM(page as isize))?;
                }
                Ok(())
            }));
            let mut token = 0;
            webview.add_ProcessFailed(&failed, &mut token)?;
            // The page opens sign-in and source links in a new tab. Those belong in the user's browser,
            // where they are already signed in.
            let opened = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                args.SetHandled(true)?;
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                browse(hwnd, &take_pwstr(uri));
                Ok(())
            }));
            webview.add_NewWindowRequested(&opened, &mut token)?;
            webview.Navigate(&self.url)?;
            controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
        }
    }

    fn close_web(&self) {
        let previous = std::mem::replace(&mut *self.web.borrow_mut(), Web::Closed);
        if let Web::Ready(controller) = previous {
            self.report("关闭界面", unsafe { controller.Close() });
        }
    }

    fn web_failed(&self, error: windows::core::Error) {
        self.close_web();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        message_box(&format!("无法打开界面：{error}\n网关仍在运行，可从托盘图标重试或退出。"));
    }

    fn restart_web(self: &Rc<Self>, page: u64) {
        // Both a dead renderer and a dead browser can report for the same crash. On a slow machine the second
        // report arrives after the next page is up, and must not count as that page crashing too.
        if page != self.generation.get() || !matches!(*self.web.borrow(), Web::Ready(_)) {
            return;
        }
        let now = Instant::now();
        if self.restarted.replace(Some(now)).is_some_and(|last| now - last < RESTART_LOOP) {
            self.close_web();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            message_box("界面进程反复退出。\n网关仍在运行，可从托盘图标重试或退出。");
            return;
        }
        self.close_web();
        if unsafe { IsWindowVisible(self.hwnd) }.as_bool() {
            self.open_web();
        }
    }

    fn apply_theme(&self) {
        let dark = system_dark().unwrap_or_else(|code| {
            if let Some(gateway) = self.gateway.borrow().as_ref() {
                gateway.warn(
                    "theme",
                    format!("读不出系统的深浅色设置，先用浅色（错误码 {code}）。"),
                    format!("The system colour theme could not be read, using light (error {code})."),
                );
            }
            false
        });
        let value = BOOL::from(dark);
        let titled = unsafe {
            DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const value).cast(),
                std::mem::size_of::<BOOL>() as u32,
            )
        };
        self.report("设置标题栏颜色", titled);
        // The caption keeps its old colour until the frame is recalculated.
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        let framed = unsafe { SetWindowPos(self.hwnd, None, 0, 0, 0, 0, flags) };
        self.report("刷新标题栏", framed);
        // Fails only for a destroyed window.
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, true) };
    }

    fn erase(&self, dc: HDC) -> bool {
        let (r, g, b) = background(system_dark().unwrap_or(false));
        unsafe {
            let mut all = RECT::default();
            if GetClientRect(self.hwnd, &mut all).is_err() {
                return false;
            }
            let brush = CreateSolidBrush(COLORREF(u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16));
            let filled = FillRect(dc, &all, brush) != 0;
            let _ = DeleteObject(brush.into());
            filled
        }
    }

    fn hide_to_tray(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.close_web();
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
        fill(&mut data.szTip, "elainahub");
        data
    }

    fn add_tray(&self) {
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &self.tray_data()) }.as_bool() {
            self.report("添加托盘图标", Err(windows::core::Error::from_thread()));
        }
    }

    /// Never takes the focus. The system keeps no copy, and shows nothing while "do not disturb" is on: the event list
    /// is what the user can always come back to.
    fn balloon(&self, title: &str, text: &str) {
        let mut data = self.tray_data();
        data.uFlags |= NIF_INFO;
        fill(&mut data.szInfoTitle, title);
        // An empty text would remove a balloon instead of showing one.
        fill(&mut data.szInfo, if text.is_empty() { title } else { text });
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            self.report("弹出通知", Err(windows::core::Error::from_thread()));
        }
    }

    fn tray_menu(self: &Rc<Self>) {
        let chosen = (|| -> windows::core::Result<i32> {
            unsafe {
                let menu = CreatePopupMenu()?;
                AppendMenuW(menu, MF_STRING, MENU_OPEN as usize, w!("打开"))?;
                AppendMenuW(menu, MF_STRING, MENU_QUIT as usize, w!("退出"))?;
                let mut at = POINT::default();
                GetCursorPos(&mut at)?;
                // Without foreground status the menu does not close on an outside click.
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

    fn handle(self: &Rc<Self>, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match message {
            WM_SIZE => {
                if let Some(controller) = self.controller() {
                    let minimized = wparam.0 == SIZE_MINIMIZED as usize;
                    let resized = unsafe {
                        controller.SetIsVisible(!minimized).and_then(|()| {
                            if minimized {
                                return Ok(());
                            }
                            let mut bounds = RECT::default();
                            GetClientRect(self.hwnd, &mut bounds)?;
                            controller.SetBounds(bounds)
                        })
                    };
                    self.report("调整界面大小", resized);
                }
            }
            WM_MOVE => {
                if let Some(controller) = self.controller() {
                    self.report("移动界面", unsafe { controller.NotifyParentWindowPositionChanged() });
                }
            }
            WM_SETFOCUS => {
                if let Some(controller) = self.controller() {
                    let focused = unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
                    self.report("切换焦点", focused);
                }
            }
            WM_DPICHANGED => {
                // SAFETY: for WM_DPICHANGED, lparam points to the suggested window rectangle.
                let to = unsafe { *(lparam.0 as *const RECT) };
                let moved = unsafe {
                    SetWindowPos(
                        self.hwnd,
                        None,
                        to.left,
                        to.top,
                        to.right - to.left,
                        to.bottom - to.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
                self.report("适配缩放", moved);
            }
            WM_ERASEBKGND => {
                if self.erase(HDC(wparam.0 as *mut _)) {
                    return Some(LRESULT(1));
                }
            }
            // Sent when the user switches between light and dark, among other things.
            WM_SETTINGCHANGE => self.apply_theme(),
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
                let to_tray = self.gateway.borrow().as_ref().is_some_and(|g| g.close_to_tray());
                if to_tray {
                    self.hide_to_tray();
                } else {
                    self.destroy();
                }
                return Some(LRESULT(0));
            }
            // Sign-out, shutdown and the installer's Restart Manager may kill us right after this.
            WM_ENDSESSION if wparam.0 != 0 => {
                self.shutdown_gateway();
                self.destroy();
                return Some(LRESULT(0));
            }
            WM_DESTROY => {
                self.close_web();
                unsafe {
                    // Fails only when the icon was never added.
                    let _ = Shell_NotifyIconW(NIM_DELETE, &self.tray_data());
                    PostQuitMessage(0);
                }
                return Some(LRESULT(0));
            }
            TRAY_MESSAGE => {
                match lparam.0 as u32 {
                    WM_LBUTTONUP | NIN_BALLOONUSERCLICK => self.show(),
                    WM_RBUTTONUP => self.tray_menu(),
                    _ => {}
                }
                return Some(LRESULT(0));
            }
            NOTE_MESSAGE => {
                while let Ok((title, text)) = self.notes.try_recv() {
                    self.balloon(&title, &text);
                }
                return Some(LRESULT(0));
            }
            m if m == self.control_message => {
                match wparam.0 {
                    CONTROL_SHOW => self.show(),
                    CONTROL_QUIT => self.destroy(),
                    CONTROL_RESTART_UI => self.restart_web(lparam.0 as u64),
                    _ => {}
                }
                return Some(LRESULT(0));
            }
            // Explorer restarted and dropped every tray icon. Windows also sends this on a dpi change,
            // with the icon still there, where adding it again fails.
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

/// Runs the window until the user quits, then shuts the gateway down.
pub fn run(gateway: Gateway, data_dir: &Path, instance: &Instance) -> Result<(), String> {
    let (tell, notes) = mpsc::channel();
    let app = match create(gateway.url(), data_dir, instance, notes) {
        Ok(app) => app,
        Err(e) => {
            gateway.shutdown();
            return Err(e);
        }
    };
    let window = app.hwnd.0 as usize;
    gateway.on_notify(move |title, text| {
        // Both fail only after the window is gone, and the tray icon with it. The event list still has the message.
        let _ = tell.send((title, text));
        let _ = unsafe { PostMessageW(Some(HWND(window as *mut _)), NOTE_MESSAGE, WPARAM(0), LPARAM(0)) };
    });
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

fn create(
    url: String,
    data_dir: &Path,
    instance: &Instance,
    notes: mpsc::Receiver<(String, String)>,
) -> Result<Rc<App>, String> {
    let mut version = PWSTR::null();
    let found = unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    if found.is_err() || take_pwstr(version).is_empty() {
        return Err(RUNTIME_MISSING.into());
    }
    let failed = |e: windows::core::Error| format!("无法创建窗口：{e}");
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(failed)?;
        let module = HINSTANCE(GetModuleHandleW(PCWSTR::null()).map_err(failed)?.0);
        // Resource id 1 is what build.rs gives the icon.
        let resource = PCWSTR(std::ptr::without_provenance(1));
        let large = LoadIconW(Some(module), resource).map_err(failed)?;
        let small = LoadImageW(
            Some(module),
            resource,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR,
        )
        .map_err(failed)?;
        let small = HICON(small.0);
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            hIcon: large,
            hIconSm: small,
            hCursor: LoadCursorW(None, IDC_ARROW).map_err(failed)?,
            lpszClassName: PCWSTR(instance.name.as_ptr()),
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(failed(windows::core::Error::from_thread()));
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            &instance.name,
            w!("elainahub"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(module),
            None,
        )
        .map_err(failed)?;
        Ok(Rc::new(App {
            hwnd,
            user_data: HSTRING::from(data_dir.join("webview").as_path()),
            url: HSTRING::from(url),
            icon: small,
            control_message: RegisterWindowMessageW(CONTROL_MESSAGE),
            taskbar_message: RegisterWindowMessageW(w!("TaskbarCreated")),
            gateway: RefCell::new(None),
            web: RefCell::new(Web::Closed),
            generation: Cell::new(0),
            restarted: Cell::new(None),
            notes,
        }))
    }
}
