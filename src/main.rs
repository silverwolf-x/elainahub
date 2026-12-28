#![windows_subsystem = "windows"]

mod shell;
mod view;

use elainahub::Gateway;
use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::os::windows::io::IntoRawHandle;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, mpsc};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, CTRL_BREAK_EVENT, CTRL_C_EVENT, GetStdHandle, STD_ERROR_HANDLE,
    STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetStdHandle,
};
use windows::core::BOOL;

struct Args {
    headless: bool,
    /// 开机启动时带上，只留托盘图标。
    tray: bool,
    data: Option<PathBuf>,
}

static STOP: OnceLock<mpsc::Sender<()>> = OnceLock::new();

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let headless = args.iter().any(|a| a == "--headless");
    let console = if headless { attach_console() } else { Ok(()) };
    let main_thread = std::thread::current().id();
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // 只有主线程恐慌才会结束进程。别的线程有外壳接住，弹窗会一直卡住它们。
        if std::thread::current().id() != main_thread {
            elainahub::notice::report_panic(info);
        } else if !headless {
            return shell::message_box(&format!("程序内部错误：{info}"));
        }
        print(info);
    }));
    if let Err(error) = console.and_then(|()| parse(args)).and_then(run) {
        // Writing to a missing handle "succeeds", so check that there is somewhere to write.
        let has_stderr = unsafe { GetStdHandle(STD_ERROR_HANDLE) }.is_ok_and(|h| !h.is_invalid());
        if !headless || !has_stderr || writeln!(std::io::stderr(), "错误：{error}").is_err() {
            shell::message_box(&error);
        }
        std::process::exit(1);
    }
}

fn parse(args: Vec<OsString>) -> Result<Args, String> {
    let mut parsed = Args { headless: false, tray: false, data: None };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--headless" {
            parsed.headless = true;
        } else if arg == "--tray" {
            parsed.tray = true;
        } else if arg == "--data" {
            let dir = args.next().ok_or("--data 后面需要一个目录。")?;
            parsed.data = Some(PathBuf::from(dir));
        } else if arg == "--safe" {
            elainahub::plugins::safe_start();
        } else {
            return Err(format!("无法识别的参数：{}", arg.to_string_lossy()));
        }
    }
    Ok(parsed)
}

/// 先看 `--data`，再看 `ELAINA_DATA_DIR`。
fn data_dir(chosen: Option<PathBuf>) -> Result<PathBuf, String> {
    let dir = match chosen.or_else(|| std::env::var_os("ELAINA_DATA_DIR").filter(|d| !d.is_empty()).map(PathBuf::from))
    {
        Some(dir) => dir,
        None => {
            let exe = std::env::current_exe().map_err(|e| format!("无法获取程序路径：{e}"))?;
            let folder = exe.parent().ok_or("无法获取程序所在目录。")?;
            if folder.join("portable.txt").exists() {
                folder.join("data")
            } else {
                let local = std::env::var_os("LOCALAPPDATA").ok_or("没有 LOCALAPPDATA 环境变量。")?;
                PathBuf::from(local).join("elainahub")
            }
        }
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建数据目录 {}：{e}", dir.display()))?;
    std::path::absolute(&dir).map_err(|e| format!("数据目录无效 {}：{e}", dir.display()))
}

fn listen_override() -> Option<String> {
    std::env::var("ELAINA_LISTEN").ok().filter(|v| !v.is_empty())
}

/// 开机启动时运行的命令，数据目录和这次一样。
fn autostart(data: Option<&PathBuf>) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法获取程序路径：{e}"))?;
    let mut command = format!("\"{}\" --tray", exe.display());
    if let Some(dir) = data {
        let dir = std::path::absolute(dir).map_err(|e| format!("数据目录无效 {}：{e}", dir.display()))?;
        command += &format!(" --data \"{}\"", dir.display().to_string().trim_end_matches('\\'));
    }
    Ok(command)
}

fn run(args: Args) -> Result<(), String> {
    let autostart = autostart(args.data.as_ref())?;
    let (dir, problem) = match data_dir(args.data) {
        Ok(dir) => (dir, None),
        Err(why) if args.headless => return Err(why),
        // 打不开窗口，用户就没有地方看原因。先用临时目录开起来。
        Err(why) => (data_dir(Some(std::env::temp_dir().join("elainahub")))?, Some(why)),
    };
    let instance = shell::Instance::claim(&dir)?;
    if instance.already_running {
        if args.headless {
            return Err("这个数据目录已经有一个 elainahub 在运行。".into());
        }
        return if args.tray { Ok(()) } else { instance.activate() };
    }
    if args.headless {
        return run_headless(dir);
    }
    shell::set_dpi_awareness()?;
    let logging = start_log(&dir);
    let gateway = Gateway::start(dir.clone(), listen_override())?;
    if let Some(why) = problem {
        gateway.warn(
            "data_dir_fallback",
            format!("{why}。这次用的是临时目录 {}，原来的设置没有载入。", dir.display()),
            format!("The data folder is unavailable ({why}); using {} for now.", dir.display()),
        );
    }
    if let Err(why) = logging {
        gateway.warn("panel_log", why.clone(), format!("Panel errors will not be logged: {why}"));
    }
    shell::run(gateway, &instance, autostart, args.tray)
}

/// 追加写，上次崩溃的原因要留着。NSH 只用 `log` 报告自己的错误，不接就看不到。
struct FileLog(Mutex<File>);

impl log::Log for FileLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!("{} {}: {}\n", record.level(), record.target(), record.args());
        nsh_platform_windows::debug_output(&line);
        let written = self
            .0
            .lock()
            .map_err(|e| e.to_string())
            .and_then(|mut file| file.write_all(line.as_bytes()).map_err(|e| e.to_string()));
        if let Err(e) = written {
            nsh_platform_windows::debug_output(&format!("写 panel.log 失败：{e}\n"));
        }
    }

    fn flush(&self) {}
}

fn start_log(dir: &std::path::Path) -> Result<(), String> {
    let path = dir.join("panel.log");
    // 超过 1 MiB 时换一份新的，只留上一份。
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1024 * 1024) {
        std::fs::rename(&path, dir.join("panel.log.1")).map_err(|e| format!("无法轮换 panel.log：{e}"))?;
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
    let file = file.map_err(|e| format!("无法打开 panel.log：{e}"))?;
    log::set_boxed_logger(Box::new(FileLog(Mutex::new(file)))).map_err(|e| format!("无法启用日志：{e}"))?;
    log::set_max_level(log::LevelFilter::Warn);
    Ok(())
}
fn run_headless(dir: PathBuf) -> Result<(), String> {
    let (stop, stopped) = mpsc::channel();
    STOP.set(stop).map_err(|_| "停止信号被重复初始化。")?;
    unsafe { SetConsoleCtrlHandler(Some(on_console), true) }.map_err(|e| format!("无法注册 Ctrl+C 处理：{e}"))?;
    shell::watch_quit(STOP.get().ok_or("停止信号丢失。")?.clone())?;
    let gateway = Gateway::start(dir, listen_override())?;
    let mut out = std::io::stdout();
    let printed = writeln!(out, "elainahub 已启动：{}", gateway.url()).and_then(|()| out.flush());
    let waited = match &printed {
        Ok(()) => stopped.recv().map_err(|e| format!("等待停止信号失败：{e}")),
        Err(e) => Err(format!("无法写入标准输出：{e}")),
    };
    gateway.shutdown();
    waited
}

unsafe extern "system" fn on_console(kind: u32) -> BOOL {
    if let Some(stop) = STOP.get() {
        // A send error means the main thread is already shutting down.
        let _ = stop.send(());
    }
    if kind != CTRL_C_EVENT && kind != CTRL_BREAK_EVENT {
        // Windows kills the process as soon as this returns for close, logoff and shutdown.
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    true.into()
}

/// A windows-subsystem exe starts without a console: keep redirected handles, else use the parent's.
fn attach_console() -> Result<(), String> {
    let kinds = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    let inherited = kinds.map(|kind| unsafe { GetStdHandle(kind) }.ok().filter(|h| !h.is_invalid()));
    // Failing means there is no parent console (scheduled task, service wrapper): run without output.
    let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok();
    for (kind, old) in kinds.into_iter().zip(inherited) {
        let handle = match old {
            Some(handle) => handle,
            None if attached => {
                let console = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("CONOUT$")
                    .map_err(|e| format!("无法打开控制台：{e}"))?;
                HANDLE(console.into_raw_handle() as _)
            }
            None => continue,
        };
        unsafe { SetStdHandle(kind, handle) }.map_err(|e| format!("无法设置标准输出：{e}"))?;
    }
    Ok(())
}
