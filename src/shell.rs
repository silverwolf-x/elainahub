//! 托盘图标、单实例和面板的窗口。面板里画什么在 view.rs。
use elainahub::Gateway;
use nsh_platform_windows::windows::Win32::System::Ole::OleInitialize;
use nsh_platform_windows::{AppOptions, AppView};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW,
    NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::view;

const CONTROL_MESSAGE: PCWSTR = w!("elainahub.control");
const CONTROL_SHOW: usize = 0;
const CONTROL_QUIT: usize = 1;
/// 96 dpi 时的大小，屏幕放不下就缩。
const SIZE: (i32, i32) = (380, 620);
/// 点图标收起面板时，按下的那一刻窗口先失去焦点。这段时间内的按下算“收起”，不再打开。
const TOGGLE: Duration = Duration::from_millis(250);
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const TRAY_MESSAGE: u32 = WM_APP + 1;
/// `App::notes` has something to show.
const NOTE_MESSAGE: u32 = WM_APP + 2;
/// 面板里按了什么，见 `post`。
const ACTION_MESSAGE: u32 = WM_APP + 3;
const TRAY_ID: u32 = 1;
const MENU_OPEN: i32 = 1;
const MENU_AUTOSTART: i32 = 2;
const MENU_QUIT: i32 = 3;

/// 面板里的按钮。
#[derive(Clone, Copy)]
pub enum Action {
    /// 打开管理页，可以直接到某个请求。
    Open(Option<u64>),
    Quit,
}

/// 交给窗口过程去做：按钮的处理函数里不能销毁它所在的界面。
pub fn post(window: usize, action: Action) {
    let (what, id) = match action {
        Action::Open(id) => (MENU_OPEN, id.unwrap_or_default()),
        Action::Quit => (MENU_QUIT, 0),
    };
    let (what, id) = (WPARAM(what as usize), LPARAM(id as isize));
    if let Err(e) = unsafe { PostMessageW(Some(HWND(window as *mut _)), ACTION_MESSAGE, what, id) } {
        log::error!("面板的操作没有送到窗口：{e}");
    }
}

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

/// 用默认浏览器打开。
fn browse(hwnd: HWND, url: &str) {
    let none = PCWSTR::null();
    let code = unsafe { ShellExecuteW(Some(hwnd), w!("open"), &HSTRING::from(url), none, none, SW_SHOWNORMAL) };
    // By contract a result above 32 is success.
    if code.0 as usize <= 32 {
        message_box(&format!(
            "打不开浏览器（错误码 {}）。请在一分钟内复制这个网址，自己打开：\n{url}",
            code.0 as usize
        ));
    }
}

fn autostarts() -> Result<bool, String> {
    let status = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, w!("elainahub"), RRF_RT_REG_SZ, None, None, None) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    status.ok().map(|()| true).map_err(|e| format!("读不出开机启动的设置：{e}"))
}

fn set_autostart(command: Option<&str>) -> Result<(), String> {
    let status = match command {
        Some(command) => {
            let text: Vec<u16> = command.encode_utf16().chain([0]).collect();
            let bytes = (text.len() * 2) as u32;
            let data = Some(text.as_ptr().cast());
            unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("elainahub"), REG_SZ.0, data, bytes) }
        }
        None => unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("elainahub")) },
    };
    status.ok().map_err(|e| format!("开机启动没有改成：{e}"))
}

struct App {
    hwnd: HWND,
    icon: HICON,
    control_message: u32,
    taskbar_message: u32,
    /// 开机启动时运行的命令。
    autostart: String,
    gateway: RefCell<Option<Gateway>>,
    view: RefCell<Option<Rc<AppView>>>,
    hidden: Cell<Option<Instant>>,
    /// 这次按下图标是为了收起。
    closing: Cell<bool>,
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

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

impl App {
    // No RefCell borrow is held across a Win32 or COM call: those can re-enter the window procedure.
    fn report(&self, what: &str, result: windows::core::Result<()>) {
        if let Err(e) = result {
            message_box(&format!("{what}失败：{e}"));
        }
    }

    fn view(&self) -> Option<Rc<AppView>> {
        self.view.borrow().clone()
    }

    fn show(&self) {
        if self.view().is_none() {
            let opened = self.place().and_then(|()| self.open_view());
            if opened.is_err() {
                self.hide();
            }
            self.report("打开面板", opened);
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            // Refused when the user is typing elsewhere; the panel is topmost, so it is still seen.
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.focus();
    }

    fn focus(&self) {
        if let Some(view) = self.view() {
            // The result is the window that had the focus, so an error can also mean that none had it.
            let _ = unsafe { SetFocus(Some(view.hwnd())) };
        }
    }

    fn open_view(&self) -> windows::core::Result<()> {
        let Some(feed) = self.gateway.borrow().as_ref().map(Gateway::panel) else { return Ok(()) };
        let options = AppOptions { app_id: "elainahub".into(), title: "elainahub".into(), ..AppOptions::default() };
        let view = AppView::new(Some(self.hwnd), options)?;
        *self.view.borrow_mut() = Some(view.clone());
        let mut area = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut area)?;
            MoveWindow(view.hwnd(), 0, 0, area.right, area.bottom, true)?;
        }
        view.load(view::root(feed, self.hwnd.0 as usize).into());
        Ok(())
    }

    /// 界面整个销毁，数据也不再取。
    fn hide(&self) {
        let view = self.view.borrow_mut().take();
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        if let Some(view) = view {
            self.hidden.set(Some(Instant::now()));
            self.report("收起面板", unsafe { DestroyWindow(view.hwnd()) });
        }
    }

    /// 贴着托盘图标，留在那块屏幕的工作区里。图标在哪都行：任务栏可以在四边。
    fn place(&self) -> windows::core::Result<()> {
        let icon = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            ..Default::default()
        };
        let mut at = POINT::default();
        match unsafe { Shell_NotifyIconGetRect(&icon) } {
            Ok(rect) => at = POINT { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 },
            // No taskbar right now: the mouse is the next best place.
            Err(_) => unsafe { GetCursorPos(&mut at)? },
        }
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let quiet = SWP_NOZORDER | SWP_NOACTIVATE;
        unsafe {
            GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut info).ok()?;
            let work = info.rcWork;
            // The window has the dpi of the monitor it is on, so move it there first.
            SetWindowPos(self.hwnd, None, work.left, work.top, 0, 0, quiet | SWP_NOSIZE)?;
            let dpi = GetDpiForWindow(self.hwnd) as i32;
            let gap = 8 * dpi / 96;
            let width = (SIZE.0 * dpi / 96).min(work.right - work.left - 2 * gap);
            let height = (SIZE.1 * dpi / 96).min(work.bottom - work.top - 2 * gap);
            let x = (at.x - width / 2).clamp(work.left + gap, work.right - gap - width);
            let y = (at.y - height / 2).clamp(work.top + gap, work.bottom - gap - height);
            SetWindowPos(self.hwnd, None, x, y, width, height, quiet)
        }
    }

    fn open_page(&self, request: Option<u64>) {
        let url = self.gateway.borrow().as_ref().map(|gateway| gateway.open_url(request));
        match url {
            Some(Ok(url)) => browse(self.hwnd, &url),
            Some(Err(e)) => message_box(&e),
            None => {}
        }
        self.hide();
    }

    fn toggle_autostart(&self) {
        let changed = autostarts().and_then(|on| set_autostart((!on).then_some(self.autostart.as_str())));
        if let Err(e) = changed {
            message_box(&e);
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

    fn tray_menu(&self) {
        let ticked = match autostarts() {
            Ok(true) => MF_CHECKED,
            Ok(false) => MF_UNCHECKED,
            Err(e) => {
                log::error!("{e}");
                MF_GRAYED
            }
        };
        let chosen = (|| -> windows::core::Result<i32> {
            unsafe {
                let menu = CreatePopupMenu()?;
                AppendMenuW(menu, MF_STRING, MENU_OPEN as usize, w!("打开管理页"))?;
                AppendMenuW(menu, MF_STRING | ticked, MENU_AUTOSTART as usize, w!("开机启动"))?;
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
            Ok(MENU_OPEN) => self.open_page(None),
            Ok(MENU_AUTOSTART) => self.toggle_autostart(),
            Ok(MENU_QUIT) => self.destroy(),
            Ok(_) => {}
            Err(e) => self.report("打开托盘菜单", Err(e)),
        }
    }

    fn handle(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match message {
            WM_ACTIVATE if wparam.0 & 0xffff == WA_INACTIVE as usize => self.hide(),
            WM_SETFOCUS => self.focus(),
            // Windows sends this to top-level windows only, and NSH reads the system theme when it gets it.
            WM_SETTINGCHANGE => {
                if let Some(view) = self.view() {
                    unsafe { SendMessageW(view.hwnd(), message, Some(wparam), Some(lparam)) };
                }
            }
            WM_CLOSE => {
                self.hide();
                return Some(LRESULT(0));
            }
            ACTION_MESSAGE => {
                match wparam.0 as i32 {
                    MENU_OPEN => self.open_page(u64::try_from(lparam.0).ok().filter(|id| *id != 0)),
                    MENU_QUIT => self.destroy(),
                    _ => {}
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
                self.hide();
                unsafe {
                    // Fails only when the icon was never added.
                    let _ = Shell_NotifyIconW(NIM_DELETE, &self.tray_data());
                    PostQuitMessage(0);
                }
                return Some(LRESULT(0));
            }
            TRAY_MESSAGE => {
                match lparam.0 as u32 {
                    WM_LBUTTONDOWN => {
                        self.closing.set(self.hidden.get().is_some_and(|at| at.elapsed() < TOGGLE));
                    }
                    WM_LBUTTONUP => {
                        if !self.closing.take() {
                            self.show();
                        }
                    }
                    NIN_BALLOONUSERCLICK => self.show(),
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

/// Runs the tray until the user quits, then shuts the gateway down. `quiet` keeps the panel closed at first.
pub fn run(gateway: Gateway, instance: &Instance, autostart: String, quiet: bool) -> Result<(), String> {
    let (tell, notes) = mpsc::channel();
    let app = match create(instance, autostart, notes) {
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
    app.add_tray();
    if !quiet {
        app.show();
    }

    let mut message = MSG::default();
    let result = loop {
        match unsafe { GetMessageW(&mut message, None, 0, 0) }.0 {
            0 => break Ok(()),
            -1 => break Err(format!("消息循环出错：{}", windows::core::Error::from_thread())),
            _ if message.message == WM_KEYDOWN && message.wParam.0 == usize::from(VK_ESCAPE.0) => app.hide(),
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

fn create(instance: &Instance, autostart: String, notes: mpsc::Receiver<(String, String)>) -> Result<Rc<App>, String> {
    let failed = |e: windows::core::Error| format!("无法创建窗口：{e}");
    unsafe {
        OleInitialize(None).map_err(|e| format!("无法初始化 OLE：{e}"))?;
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
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            &instance.name,
            w!("elainahub"),
            WS_POPUP | WS_CLIPCHILDREN,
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
        let round = DWMWCP_ROUND;
        let size = std::mem::size_of_val(&round) as u32;
        // Windows 10 has no round corners and refuses; the panel is then square.
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), size);
        Ok(Rc::new(App {
            hwnd,
            autostart,
            icon: small,
            control_message: RegisterWindowMessageW(CONTROL_MESSAGE),
            taskbar_message: RegisterWindowMessageW(w!("TaskbarCreated")),
            gateway: RefCell::new(None),
            view: RefCell::new(None),
            hidden: Cell::new(None),
            closing: Cell::new(false),
            notes,
        }))
    }
}
