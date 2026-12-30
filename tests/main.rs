//! 全部测试编成一个程序。运行时让每个测试各占一个进程，accounts 会改环境变量。

/// 测试把数据写在这里：测试程序旁边的 tmp 目录。程序是在别的机器上编的，不能用编译时的路径。
fn tmp() -> std::path::PathBuf {
    let dir = std::env::current_exe().expect("exe").with_file_name("tmp");
    std::fs::create_dir_all(&dir).expect("tmp");
    dir
}

mod accounts;
mod client_adaptation;
mod config;
mod cost;
mod flow;
mod interactions;
mod plugin;
