//! NSH 界面原型：同一个网关，界面换成原生控件。结论见 docs/plans/nsh-ui.md。
#![windows_subsystem = "windows"]

mod api;
mod shell;
mod ui;

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use elainahub::Gateway;

fn main() {
    std::panic::set_hook(Box::new(|info| shell::message_box(&format!("程序内部错误：{info}"))));
    if let Err(error) = run() {
        shell::message_box(&error);
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or("没有 LOCALAPPDATA 环境变量。")?;
    let dir = PathBuf::from(local).join("elainahub");
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建数据目录 {}：{e}", dir.display()))?;
    let instance = shell::Instance::claim(&dir)?;
    if instance.already_running {
        return instance.activate();
    }
    start_log(&dir)?;
    shell::set_dpi_awareness()?;
    let gateway = Gateway::start(dir, None)?;
    api::connect(&gateway.url())?;
    shell::run(gateway, &instance)
}

/// NSH 只用 `log` 报告自己的错误，不接就看不到。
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
            nsh_platform_windows::debug_output(&format!("写 nsh.log 失败：{e}\n"));
        }
    }

    fn flush(&self) {}
}

fn start_log(dir: &Path) -> Result<(), String> {
    let file = File::options()
        .create(true)
        .append(true)
        .open(dir.join("nsh.log"))
        .map_err(|e| format!("无法打开 nsh.log：{e}"))?;
    log::set_boxed_logger(Box::new(FileLog(Mutex::new(file)))).map_err(|e| format!("无法启用日志：{e}"))?;
    log::set_max_level(log::LevelFilter::Warn);
    Ok(())
}
