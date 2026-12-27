#![windows_subsystem = "windows"]

mod shell;

use elainahub::Gateway;
use std::ffi::OsString;
use std::io::Write;
use std::os::windows::io::IntoRawHandle;
use std::path::PathBuf;
use std::sync::{OnceLock, mpsc};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, CTRL_BREAK_EVENT, CTRL_C_EVENT, GetStdHandle, STD_ERROR_HANDLE,
    STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetStdHandle,
};
use windows::core::BOOL;

struct Args {
    headless: bool,
    data: Option<PathBuf>,
}

static STOP: OnceLock<mpsc::Sender<()>> = OnceLock::new();

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let headless = args.iter().any(|a| a == "--headless");
    let console = if headless { attach_console() } else { Ok(()) };
    if !headless {
        std::panic::set_hook(Box::new(|info| {
            shell::message_box(&format!("程序内部错误：{info}"));
        }));
    }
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
    let mut parsed = Args { headless: false, data: None };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--headless" {
            parsed.headless = true;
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

fn data_dir(chosen: Option<PathBuf>) -> Result<PathBuf, String> {
    let dir = match chosen {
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

fn run(args: Args) -> Result<(), String> {
    let dir = data_dir(args.data)?;
    let instance = shell::Instance::claim(&dir)?;
    if instance.already_running {
        if args.headless {
            return Err("这个数据目录已经有一个 elainahub 在运行。".into());
        }
        return instance.activate();
    }
    if args.headless {
        return run_headless(dir);
    }
    shell::set_dpi_awareness()?;
    let gateway = Gateway::start(dir.clone(), None)?;
    shell::run(gateway, &dir, &instance)
}

fn run_headless(dir: PathBuf) -> Result<(), String> {
    let (stop, stopped) = mpsc::channel();
    STOP.set(stop).map_err(|_| "停止信号被重复初始化。")?;
    unsafe { SetConsoleCtrlHandler(Some(on_console), true) }.map_err(|e| format!("无法注册 Ctrl+C 处理：{e}"))?;
    shell::watch_quit(STOP.get().ok_or("停止信号丢失。")?.clone())?;
    let gateway = Gateway::start(dir, None)?;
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
