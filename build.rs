use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=channels");
    println!("cargo:rerun-if-changed=src/ui");
    generate("plugins.rs", &plugins());
    generate("presets.rs", &presets());
    generate("ui.html", &page());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if let Err(e) = winresource::WindowsResource::new().set_icon("assets/icon.ico").compile() {
        panic!("嵌入图标和版本信息失败：{e}");
    }
}

fn generate(name: &str, text: &str) {
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    fs::write(Path::new(&out).join(name), text).unwrap_or_else(|e| panic!("写 {name} 失败：{e}"));
}

/// 目录里的名字，已排序。目录不存在时为空。
fn names(dir: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .map(|e| e.unwrap_or_else(|e| panic!("读 {dir} 失败：{e}")).file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// 每个启用了 Cargo 特性的 `plugins/` 目录都要导出 `ENTRY`。
fn plugins() -> String {
    let entries: String = names("plugins")
        .iter()
        .filter(|id| env::var_os(format!("CARGO_FEATURE_{}", id.to_uppercase().replace('-', "_"))).is_some())
        .map(|id| format!("    &{}::ENTRY,\n", id.replace('-', "_")))
        .collect();
    format!("pub static BUILTIN: &[&Entry] = &[\n{entries}];\n")
}

/// 把 `src/ui/` 拼成一个页面。`@include 文件名` 独占一行，换成那个文件的内容。
fn page() -> String {
    let read = |name: &str| {
        fs::read_to_string(Path::new("src/ui").join(name)).unwrap_or_else(|e| panic!("读 src/ui/{name} 失败：{e}"))
    };
    read("index.html")
        .lines()
        .map(|line| line.strip_prefix("@include ").map_or_else(|| format!("{line}\n"), read))
        .collect()
}

/// 渠道预设：名字和 TOML 原文。
fn presets() -> String {
    let root = env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let entries: String = names("channels")
        .iter()
        .filter_map(|file| Some((file.strip_suffix(".toml")?, Path::new(&root).join("channels").join(file))))
        .map(|(name, path)| format!("    ({name:?}, include_str!({path:?})),\n"))
        .collect();
    format!("pub static PRESETS: &[(&str, &str)] = &[\n{entries}];\n")
}
