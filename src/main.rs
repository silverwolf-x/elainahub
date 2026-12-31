#![windows_subsystem = "windows"]

mod shell;

use elainahub::said::{self, Said};
use elainahub::{Gateway, wide};
use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::os::windows::io::IntoRawHandle;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, mpsc};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, CTRL_BREAK_EVENT, CTRL_C_EVENT, GetStdHandle, STD_ERROR_HANDLE,
    STD_HANDLE, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetStdHandle,
};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows_sys::core::BOOL;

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
        if !headless || std_handle(STD_ERROR_HANDLE).is_none() || writeln!(std::io::stderr(), "错误：{error}").is_err() {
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
fn data_dir(chosen: Option<PathBuf>) -> Result<PathBuf, Said> {
    let dir = match chosen.or_else(|| std::env::var_os("ELAINA_DATA_DIR").filter(|d| !d.is_empty()).map(PathBuf::from))
    {
        Some(dir) => dir,
        None => {
            let exe = std::env::current_exe().map_err(|e| Said::new("config.exe_path").with("detail", e.to_string()))?;
            let folder = exe.parent().ok_or_else(|| Said::new("config.exe_folder"))?;
            if folder.join("portable.txt").exists() {
                folder.join("data")
            } else {
                let local = std::env::var_os("LOCALAPPDATA").ok_or_else(|| Said::new("config.no_localappdata"))?;
                PathBuf::from(local).join("elainahub")
            }
        }
    };
    let failed = |key, e: std::io::Error| Said::new(key).with("path", dir.display().to_string()).with("detail", e.to_string());
    std::fs::create_dir_all(&dir).map_err(|e| failed("config.folder_failed", e))?;
    std::path::absolute(&dir).map_err(|e| failed("config.folder_invalid", e))
}

/// 读到设置之前就停下的，用默认语言说。
fn plain(say: Said) -> String {
    say.text(said::DEFAULT)
}

/// 启动失败时用设置里的语言。配置读不出来就用默认语言，要报的是启动失败本身。
fn language(dir: &std::path::Path) -> String {
    let config = std::fs::read_to_string(dir.join("config.toml")).ok();
    let config = config.and_then(|text| toml_edit::de::from_str::<serde_json::Value>(&text).ok());
    config.and_then(|c| Some(c.get("language")?.as_str()?.to_owned())).unwrap_or_else(|| said::DEFAULT.to_owned())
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

/// 加密库 graviola 缺指令集时要到第一次建 TLS 才恐慌，而且不查 BMI2，所以启动时先查。
fn check_cpu() -> Result<(), String> {
    if graviola::util::is_cpu_supported() && is_x86_feature_detected!("bmi2") {
        return Ok(());
    }
    Err("这台电脑的处理器缺少 elainahub 需要的指令（AES、PCLMULQDQ、AVX2、BMI1、BMI2、ADX）。\
        需要英特尔第 5 代酷睿或 AMD 锐龙及更新的型号，奔腾和赛扬多数不行。虚拟机要把处理器设成和主机一致。".into())
}

fn run(args: Args) -> Result<(), String> {
    check_cpu()?;
    let autostart = autostart(args.data.as_ref())?;
    let (dir, problem) = match data_dir(args.data) {
        Ok(dir) => (dir, None),
        Err(why) if args.headless => return Err(plain(why)),
        // 打不开窗口，用户就没有地方看原因。先用临时目录开起来。
        Err(why) => (data_dir(Some(std::env::temp_dir().join("elainahub"))).map_err(plain)?, Some(why)),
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
    let gateway = Gateway::start(dir.clone(), listen_override()).map_err(|why| why.text(&language(&dir)))?;
    if let Some(why) = problem {
        gateway.warn(
            "data_dir_fallback",
            Said::new("notice.data_dir_fallback").with("path", dir.display().to_string()).with("detail", why),
        );
    }
    if let Err(why) = logging {
        gateway.warn("log_file", Said::new("notice.log_file").with("detail", why));
    }
    shell::run(gateway, &instance, autostart, args.tray).map_err(|why| why.text(&language(&dir)))
}

/// 追加写，上次崩溃的原因要留着。
struct FileLog(Mutex<File>);

impl log::Log for FileLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn
            || metadata.level() == log::Level::Info && metadata.target() == "elainahub::forward::unserved"
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!("{} {}: {}\n", record.level(), record.target(), record.args());
        debug_output(&line);
        let written = self
            .0
            .lock()
            .map_err(|e| e.to_string())
            .and_then(|mut file| file.write_all(line.as_bytes()).map_err(|e| e.to_string()));
        if let Err(e) = written {
            debug_output(&format!("写 elainahub.log 失败：{e}\n"));
        }
    }

    fn flush(&self) {}
}

fn debug_output(text: &str) {
    unsafe { OutputDebugStringW(wide(text).as_ptr()) };
}

fn start_log(dir: &std::path::Path) -> Result<(), Said> {
    let path = dir.join("elainahub.log");
    // 超过 1 MiB 时换一份新的，只留上一份。
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1024 * 1024) {
        std::fs::rename(&path, dir.join("elainahub.log.1"))
            .map_err(|e| Said::new("config.log_rotate").with("detail", e.to_string()))?;
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
    let file = file.map_err(|e| Said::new("config.log_open").with("detail", e.to_string()))?;
    log::set_boxed_logger(Box::new(FileLog(Mutex::new(file))))
        .map_err(|e| Said::new("config.log_start").with("detail", e.to_string()))?;
    log::set_max_level(log::LevelFilter::Info);
    Ok(())
}

fn run_headless(dir: PathBuf) -> Result<(), String> {
    let (stop, stopped) = mpsc::channel();
    STOP.set(stop).map_err(|_| "停止信号被重复初始化。")?;
    if unsafe { SetConsoleCtrlHandler(Some(on_console), 1) } == 0 {
        return Err(format!("无法注册 Ctrl+C 处理：{}", std::io::Error::last_os_error()));
    }
    shell::watch_quit(STOP.get().ok_or("停止信号丢失。")?.clone())?;
    let gateway = Gateway::start(dir.clone(), listen_override()).map_err(|why| why.text(&language(&dir)))?;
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
    1
}

fn std_handle(kind: STD_HANDLE) -> Option<HANDLE> {
    let handle = unsafe { GetStdHandle(kind) };
    (!handle.is_null() && handle != INVALID_HANDLE_VALUE).then_some(handle)
}

/// A windows-subsystem exe starts without a console: keep redirected handles, else use the parent's.
fn attach_console() -> Result<(), String> {
    let kinds = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    let inherited = kinds.map(std_handle);
    // Failing means there is no parent console (scheduled task, service wrapper): run without output.
    let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0;
    for (kind, old) in kinds.into_iter().zip(inherited) {
        let handle = match old {
            Some(handle) => handle,
            None if attached => {
                let console = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("CONOUT$")
                    .map_err(|e| format!("无法打开控制台：{e}"))?;
                console.into_raw_handle()
            }
            None => continue,
        };
        if unsafe { SetStdHandle(kind, handle) } == 0 {
            return Err(format!("无法设置标准输出：{}", std::io::Error::last_os_error()));
        }
    }
    Ok(())
}
