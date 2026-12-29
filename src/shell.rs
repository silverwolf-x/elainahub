//! 托盘图标、菜单、通知和单实例。面板是单独的程序（ui/Tray.tsx），这里只管启动和收起它。
use elainahub::said::{self, Said};
use elainahub::{Gateway, wide};
use std::cell::{Cell, RefCell};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT,
    WIN32_ERROR, WPARAM,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW,
    NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{BOOL, PCWSTR, w};

const CONTROL_MESSAGE: PCWSTR = w!("elainahub.control");
const CONTROL_SHOW: usize = 0;
const CONTROL_QUIT: usize = 1;
/// 点图标收起面板时，按下的那一刻面板先失去焦点、自己退出。这段时间内的按下算“收起”，不再打开。
const TOGGLE: Duration = Duration::from_millis(250);
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = w!("elainahub");
const TRAY_MESSAGE: u32 = WM_APP + 1;
/// `App::notes` has something to show.
const NOTE_MESSAGE: u32 = WM_APP + 2;
/// `App::pages` has something to open.
const PAGE_MESSAGE: u32 = WM_APP + 3;
/// 面板退出了：进程号和退出码。
const EXIT_MESSAGE: u32 = WM_APP + 4;
const TRAY_ID: u32 = 1;
const MENU_OPEN: i32 = 1;
const MENU_AUTOSTART: i32 = 2;
const MENU_QUIT: i32 = 3;

/// 失败时返回 0 的系统调用。要紧跟在调用后面，别的调用会改掉错误码。
fn check(ok: BOOL) -> io::Result<()> {
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// 同上，返回句柄的。
fn made<T>(handle: *mut T) -> io::Result<*mut T> {
    if handle.is_null() { Err(io::Error::last_os_error()) } else { Ok(handle) }
}

pub fn message_box(text: &str) {
    unsafe { MessageBoxW(null_mut(), wide(text).as_ptr(), w!("elainahub"), MB_ICONERROR | MB_SETFOREGROUND) };
}

pub fn set_dpi_awareness() -> Result<(), String> {
    check(unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
        .map_err(|e| format!("无法设置 DPI 感知：{e}"))
}

/// One instance per data directory: the mutex and the window class share a name derived from it.
pub struct Instance {
    name: Vec<u16>,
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
        let mutex = wide(format!("Local\\elainahub-{hash:016x}"));
        made(unsafe { CreateMutexW(null(), 0, mutex.as_ptr()) }).map_err(|e| format!("无法创建单实例锁：{e}"))?;
        let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        // The uninstaller waits on this fixed name, whatever the data directory is.
        made(unsafe { CreateMutexW(null(), 0, w!("Local\\elainahub-running")) })
            .map_err(|e| format!("无法创建运行标记：{e}"))?;
        Ok(Self { name: wide(format!("elainahub-{hash:016x}")), already_running })
    }

    pub fn activate(&self) -> Result<(), String> {
        let message = unsafe { RegisterWindowMessageW(CONTROL_MESSAGE) };
        // The first instance may still be starting its gateway, so its window can lag the mutex.
        for _ in 0..50 {
            let hwnd = unsafe { FindWindowW(self.name.as_ptr(), null()) };
            if !hwnd.is_null() {
                let mut process = 0;
                unsafe {
                    GetWindowThreadProcessId(hwnd, &mut process);
                    // Refused when we are not the foreground process; the panel then opens without the focus.
                    AllowSetForegroundWindow(process);
                    return check(PostMessageW(hwnd, message, CONTROL_SHOW, 0))
                        .map_err(|e| format!("无法唤起已运行的窗口：{e}"));
                }
            }
            std::thread::sleep(Duration::from_millis(100));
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
            while unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0 {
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
    let failed = |e: io::Error| format!("无法创建退出监听窗口：{e}");
    unsafe {
        let module = made(GetModuleHandleW(null())).map_err(failed)?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(quit_proc),
            hInstance: module,
            lpszClassName: w!("elainahub.headless"),
            ..Default::default()
        };
        check(RegisterClassExW(&class).into()).map_err(failed)?;
        // Top level, not message-only: broadcasts skip message-only windows.
        let (name, none) = (class.lpszClassName, null_mut());
        made(CreateWindowExW(0, name, w!("elainahub"), 0, 0, 0, 0, 0, none, none, module, null())).map_err(failed)?;
    }
    Ok(())
}

unsafe extern "system" fn quit_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let control = unsafe { RegisterWindowMessageW(CONTROL_MESSAGE) };
    let ending = message == WM_ENDSESSION && wparam != 0;
    if ending || message == WM_CLOSE || (message == control && wparam == CONTROL_QUIT) {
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
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// 用默认浏览器打开。
fn browse(hwnd: HWND, url: &str) -> Result<(), Said> {
    let code = unsafe { ShellExecuteW(hwnd, w!("open"), wide(url).as_ptr(), null(), null(), SW_SHOWNORMAL) } as usize;
    // By contract a result above 32 is success.
    if code > 32 { Ok(()) } else { Err(Said::new("tray.browser_failed").with("code", code).with("url", url)) }
}

fn registry(status: WIN32_ERROR) -> io::Result<()> {
    if status == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(status as i32)) }
}

fn autostarts() -> Result<bool, Said> {
    let (kind, data, size) = (null_mut(), null_mut(), null_mut());
    let status = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, RRF_RT_REG_SZ, kind, data, size) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    registry(status).map(|()| true).map_err(|e| Said::new("tray.autostart_unread").with("detail", e.to_string()))
}

fn set_autostart(command: Option<&str>) -> Result<(), Said> {
    let status = match command {
        Some(command) => {
            let text = wide(command);
            let bytes = (text.len() * 2) as u32;
            unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, REG_SZ, text.as_ptr().cast(), bytes) }
        }
        None => unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME) },
    };
    registry(status).map_err(|e| Said::new("tray.autostart_failed").with("detail", e.to_string()))
}

/// 开着的面板。丢掉就关上：作业的句柄一关，系统就结束里面的进程。主程序不管怎么退出，句柄都会关。
struct Panel {
    process: u32,
    _job: OwnedHandle,
}

fn job() -> io::Result<OwnedHandle> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = size_of_val(&limits) as u32;
    unsafe {
        let job = OwnedHandle::from_raw_handle(made(CreateJobObjectW(null(), null()))?);
        let what = JobObjectExtendedLimitInformation;
        check(SetInformationJobObject(job.as_raw_handle(), what, (&raw const limits).cast(), size))?;
        Ok(job)
    }
}

struct App {
    hwnd: HWND,
    icon: HICON,
    control_message: u32,
    taskbar_message: u32,
    /// 开机启动时运行的命令。
    autostart: String,
    gateway: RefCell<Option<Gateway>>,
    panel: RefCell<Option<Panel>>,
    /// 面板上次关上的时间。
    hidden: Cell<Option<Instant>>,
    /// 这次按下图标是为了收起。
    closing: Cell<bool>,
    /// Title and text of the notifications plugins asked for.
    notes: mpsc::Receiver<(String, String)>,
    /// 面板要打开的页。
    pages: mpsc::Receiver<String>,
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
    // No RefCell borrow is held across a Win32 call: those can re-enter the window procedure.
    fn report(&self, key: &'static str, result: io::Result<()>) {
        if let Err(e) = result {
            message_box(&self.text(&Said::new(key).with("detail", e.to_string())));
        }
    }

    /// 网关已经关了就用默认语言。
    fn text(&self, say: &Said) -> String {
        self.gateway.borrow().as_ref().map_or_else(|| say.text(said::DEFAULT), |gateway| gateway.text(say))
    }

    /// 面板打不开就开管理页，原因写成横幅。
    fn show(&self) {
        self.hide();
        if let Err(why) = self.open_panel() {
            self.warn(Said::new("notice.panel_unopened").with("detail", why));
            self.open_page("");
        }
    }

    fn warn(&self, say: Said) {
        if let Some(gateway) = self.gateway.borrow().as_ref() {
            gateway.warn("tray_panel", say);
        }
    }

    fn open_panel(&self) -> Result<(), Said> {
        let clicked = Instant::now();
        let (url, ticket, language) = match self.gateway.borrow().as_ref() {
            Some(gateway) => {
                let ticket = gateway.ticket()?;
                gateway.panel_opening(&ticket, clicked);
                (gateway.address(), ticket, gateway.language())
            }
            None => return Ok(()),
        };
        let exe = std::env::current_exe().map_err(|e| Said::new("config.exe_path").with("detail", e.to_string()))?;
        let exe = exe.with_file_name("tray").join("elainahub-tray.exe");
        let path = exe.display().to_string();
        let failed = |e: io::Error| Said::new("tray.program_failed").with("path", path.as_str()).with("detail", e.to_string());
        let (x, y) = self.icon_at().map_err(failed)?;
        let job = job().map_err(failed)?;
        // 口令只能用一次，一分钟作废。命令行别的程序看得到，所以放环境变量。
        let mut child = Command::new(&exe)
            .env("ELAINAHUB_URL", url)
            .env("ELAINAHUB_LANG", language)
            .env("ELAINAHUB_TICKET", ticket)
            .env("ELAINAHUB_AT", format!("{x},{y}"))
            .spawn()
            .map_err(failed)?;
        if let Err(e) = check(unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) }) {
            // 不在作业里，主程序退出时就没有人关它。
            return Err(match child.kill() {
                Ok(()) => failed(e),
                Err(left) => {
                    let say = Said::new("tray.program_stuck").with("path", path).with("detail", e.to_string());
                    say.with("left", left.to_string())
                }
            });
        }
        let (process, window) = (child.id(), self.hwnd as usize);
        // Refused when the user is typing elsewhere; the panel is topmost, so it is still seen.
        unsafe { AllowSetForegroundWindow(process) };
        *self.panel.borrow_mut() = Some(Panel { process, _job: job });
        std::thread::spawn(move || {
            // 读不出退出码也算异常退出。
            let code = child.wait().ok().and_then(|status| status.code()).unwrap_or(-1);
            // Fails only after the window is gone, and nobody asks about the panel then.
            unsafe { PostMessageW(window as HWND, EXIT_MESSAGE, process as usize, code as isize) };
        });
        Ok(())
    }

    fn hide(&self) {
        if self.panel.take().is_some() {
            self.hidden.set(Some(Instant::now()));
        }
    }

    /// 托盘图标的中心，按主屏的缩放换成 NSH 的点。摆在哪由面板自己算。
    fn icon_at(&self) -> io::Result<(i32, i32)> {
        let icon = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            ..Default::default()
        };
        let mut rect = RECT::default();
        let mut at = POINT::default();
        if unsafe { Shell_NotifyIconGetRect(&icon, &mut rect) } >= 0 {
            at = POINT { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 };
        } else {
            // No taskbar right now: the mouse is the next best place.
            check(unsafe { GetCursorPos(&mut at) })?;
        }
        // 这个窗口一直在主屏左上角。0 只在窗口没了时出现。
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as i32;
        Ok((at.x * 96 / dpi, at.y * 96 / dpi))
    }

    fn open_page(&self, page: &str) {
        let url = self.gateway.borrow().as_ref().map(|gateway| gateway.open_url(page));
        if let Some(Err(why)) = url.map(|url| browse(self.hwnd, &url?)) {
            message_box(&self.text(&why));
        }
        self.hide();
    }

    fn toggle_autostart(&self) {
        let changed = autostarts().and_then(|on| set_autostart((!on).then_some(self.autostart.as_str())));
        if let Err(e) = changed {
            message_box(&self.text(&e));
        }
    }

    fn destroy(&self) {
        self.report("tray.close_failed", check(unsafe { DestroyWindow(self.hwnd) }));
    }

    fn shutdown_gateway(&self) {
        let gateway = self.gateway.borrow_mut().take();
        if let Some(gateway) = gateway {
            gateway.shutdown();
        }
    }

    fn tray_data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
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
        self.report("tray.icon_failed", check(unsafe { Shell_NotifyIconW(NIM_ADD, &self.tray_data()) }));
    }

    /// Never takes the focus. The system keeps no copy, and shows nothing while "do not disturb" is on: the event list
    /// is what the user can always come back to.
    fn balloon(&self, title: &str, text: &str) {
        let mut data = self.tray_data();
        data.uFlags |= NIF_INFO;
        fill(&mut data.szInfoTitle, title);
        // An empty text would remove a balloon instead of showing one.
        fill(&mut data.szInfo, if text.is_empty() { title } else { text });
        self.report("tray.notify_failed", check(unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }));
    }

    fn tray_menu(&self) {
        let ticked = match autostarts() {
            Ok(true) => MF_CHECKED,
            Ok(false) => MF_UNCHECKED,
            Err(e) => {
                log::error!("{}", self.text(&e));
                MF_GRAYED
            }
        };
        let [open, autostart, quit] =
            ["tray.open", "tray.autostart", "tray.quit"].map(|key| wide(self.text(&Said::new(key))));
        let chosen = (|| -> io::Result<i32> {
            unsafe {
                let menu = made(CreatePopupMenu())?;
                check(AppendMenuW(menu, MF_STRING, MENU_OPEN as usize, open.as_ptr()))?;
                check(AppendMenuW(menu, MF_STRING | ticked, MENU_AUTOSTART as usize, autostart.as_ptr()))?;
                check(AppendMenuW(menu, MF_STRING, MENU_QUIT as usize, quit.as_ptr()))?;
                let mut at = POINT::default();
                check(GetCursorPos(&mut at))?;
                // Without foreground status the menu does not close on an outside click.
                SetForegroundWindow(self.hwnd);
                let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON;
                let chosen = TrackPopupMenu(menu, flags, at.x, at.y, 0, self.hwnd, null());
                check(PostMessageW(self.hwnd, WM_NULL, 0, 0))?;
                check(DestroyMenu(menu))?;
                Ok(chosen)
            }
        })();
        match chosen {
            Ok(MENU_OPEN) => self.open_page(""),
            Ok(MENU_AUTOSTART) => self.toggle_autostart(),
            Ok(MENU_QUIT) => self.destroy(),
            Ok(_) => {}
            Err(e) => self.report("tray.menu_failed", Err(e)),
        }
    }

    /// 空表示交给系统的默认处理。
    fn handle(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match message {
            // 窗口从来不显示，只有别的程序会发。
            WM_CLOSE => {}
            PAGE_MESSAGE => {
                while let Ok(page) = self.pages.try_recv() {
                    self.open_page(&page);
                }
            }
            EXIT_MESSAGE => {
                // 我们自己关上的已经不在这里了。
                if self.panel.borrow().as_ref().is_some_and(|panel| panel.process as usize == wparam) {
                    self.hide();
                    if lparam != 0 {
                        let code = lparam as i32;
                        self.warn(Said::new("notice.panel_crashed").with("code", format!("{code:#x}")));
                    }
                }
            }
            // Sign-out, shutdown and the installer's Restart Manager may kill us right after this.
            WM_ENDSESSION if wparam != 0 => {
                self.shutdown_gateway();
                self.destroy();
            }
            WM_DESTROY => {
                self.hide();
                unsafe {
                    // Fails only when the icon was never added.
                    Shell_NotifyIconW(NIM_DELETE, &self.tray_data());
                    PostQuitMessage(0);
                }
            }
            TRAY_MESSAGE => match lparam as u32 {
                WM_LBUTTONDOWN => {
                    let just_now = self.hidden.get().is_some_and(|at| at.elapsed() < TOGGLE);
                    self.closing.set(just_now || self.panel.borrow().is_some());
                }
                WM_LBUTTONUP if self.closing.take() => self.hide(),
                WM_LBUTTONUP | NIN_BALLOONUSERCLICK => self.show(),
                WM_RBUTTONUP => self.tray_menu(),
                _ => {}
            },
            NOTE_MESSAGE => {
                while let Ok((title, text)) = self.notes.try_recv() {
                    self.balloon(&title, &text);
                }
            }
            m if m == self.control_message => match wparam {
                CONTROL_SHOW => self.show(),
                CONTROL_QUIT => self.destroy(),
                _ => {}
            },
            // Explorer restarted and dropped every tray icon. Windows also sends this on a dpi change,
            // with the icon still there, where adding it again fails.
            m if m == self.taskbar_message => {
                // Fails when there is no icon, which is the restart case.
                unsafe { Shell_NotifyIconW(NIM_DELETE, &self.tray_data()) };
                self.add_tray();
            }
            _ => return None,
        }
        Some(0)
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
pub fn run(gateway: Gateway, instance: &Instance, autostart: String, quiet: bool) -> Result<(), Said> {
    let (tell, notes) = mpsc::channel();
    let (open, pages) = mpsc::channel();
    let app = match create(instance, autostart, notes, pages) {
        Ok(app) => app,
        Err(e) => {
            gateway.shutdown();
            return Err(e);
        }
    };
    let window = app.hwnd as usize;
    gateway.on_notify(move |title, text| {
        // Both fail only after the window is gone, and the tray icon with it. The event list still has the message.
        let _ = tell.send((title, text));
        unsafe { PostMessageW(window as HWND, NOTE_MESSAGE, 0, 0) };
    });
    // 交给窗口去做：这里是处理请求的线程。窗口没了，下面的通知也会报错。
    gateway.on_panel(move |page| {
        let _ = open.send(page);
        check(unsafe { PostMessageW(window as HWND, PAGE_MESSAGE, 0, 0) })
    });
    *app.gateway.borrow_mut() = Some(gateway);
    APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));
    app.add_tray();
    if !quiet {
        app.show();
    }

    let mut message = MSG::default();
    let result = loop {
        match unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } {
            0 => break Ok(()),
            -1 => break Err(Said::new("tray.start.loop").with("detail", io::Error::last_os_error().to_string())),
            _ => unsafe { DispatchMessageW(&message) },
        };
    };
    app.shutdown_gateway();
    APP.with(|slot| slot.borrow_mut().take());
    result
}

fn create(
    instance: &Instance,
    autostart: String,
    notes: mpsc::Receiver<(String, String)>,
    pages: mpsc::Receiver<String>,
) -> Result<Rc<App>, Said> {
    let failed = |e: io::Error| Said::new("tray.start.window").with("detail", e.to_string());
    unsafe {
        // ShellExecuteW 可能要用 COM。
        let com = CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        if com < 0 {
            return Err(Said::new("tray.start.com").with("detail", io::Error::from_raw_os_error(com).to_string()));
        }
        let module = made(GetModuleHandleW(null())).map_err(failed)?;
        let (width, height) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        // Resource id 1 is what build.rs gives the icon.
        let resource = std::ptr::without_provenance(1);
        let icon = made(LoadImageW(module, resource, IMAGE_ICON, width, height, LR_DEFAULTCOLOR)).map_err(failed)?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            lpszClassName: instance.name.as_ptr(),
            ..Default::default()
        };
        check(RegisterClassExW(&class).into()).map_err(failed)?;
        let (name, none) = (class.lpszClassName, null_mut());
        let hwnd =
            made(CreateWindowExW(WS_EX_TOOLWINDOW, name, w!("elainahub"), WS_POPUP, 0, 0, 0, 0, none, none, module, null()))
                .map_err(failed)?;
        Ok(Rc::new(App {
            hwnd,
            autostart,
            icon,
            control_message: RegisterWindowMessageW(CONTROL_MESSAGE),
            taskbar_message: RegisterWindowMessageW(w!("TaskbarCreated")),
            gateway: RefCell::new(None),
            panel: RefCell::new(None),
            hidden: Cell::new(None),
            closing: Cell::new(false),
            notes,
            pages,
        }))
    }
}
