use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=installer/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=channels");
    println!("cargo:rerun-if-changed=ui/locales");
    println!("cargo:rerun-if-env-changed=ELAINA_VERSION");
    // 线上由 check.sh 算好传进来，本机随手编的没有提交号。
    let version = env::var("ELAINA_VERSION").unwrap_or_else(|_| {
        format!("{}-dev", env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION"))
    });
    println!("cargo:rustc-env=ELAINA_VERSION={version}");
    generate("plugins.rs", &plugins());
    generate("presets.rs", &embed("pub static PRESETS", "channels", ""));
    generate("locales.rs", &embed("static LOCALES", "ui/locales", "gateway."));
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("installer/icon.ico").set("ProductVersion", &version);
    if let Err(e) = resource.compile() {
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

/// 目录里以 `prefix` 开头的 TOML 文件：去掉开头和扩展名的名字，和原文。
fn embed(item: &str, dir: &str, prefix: &str) -> String {
    let root = env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let entries: String = names(dir)
        .iter()
        .filter_map(|file| Some((file.strip_prefix(prefix)?.strip_suffix(".toml")?, Path::new(&root).join(dir).join(file))))
        .map(|(name, path)| format!("    ({name:?}, include_str!({path:?})),\n"))
        .collect();
    format!("{item}: &[(&str, &str)] = &[\n{entries}];\n")
}
