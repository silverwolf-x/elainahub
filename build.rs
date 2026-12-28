use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=channels");
    println!("cargo:rerun-if-changed=src/ui");
    println!("cargo:rerun-if-changed=ui/locales");
    generate("plugins.rs", &plugins());
    generate("presets.rs", &embed("pub static PRESETS", "channels", ""));
    generate("locales.rs", &embed("static LOCALES", "ui/locales", "gateway."));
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
    check_names(&read);
    read("index.html")
        .lines()
        .map(|line| line.strip_prefix("@include ").map_or_else(|| format!("{line}\n"), read))
        .collect()
}

/// 拼成一页后，重名的顶层定义会让整页空白，`node --check` 逐个文件查不出来；译文表里重复的键会悄悄盖掉前一条。
fn check_names(read: &impl Fn(&str) -> String) {
    let mut defined = std::collections::HashMap::new();
    for file in names("src/ui").into_iter().filter(|f| f.ends_with(".js")) {
        let mut table = String::new();
        for line in read(&file).lines() {
            let code = line.strip_prefix("async ").unwrap_or(line);
            let name =
                ["function ", "const ", "let ", "class "].iter().find_map(|k| code.strip_prefix(k)).map(|rest| {
                    rest.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '$')).collect::<String>()
                });
            if let Some(name) = name.filter(|n| !n.is_empty()) {
                table.clone_from(&name);
                if let Some(first) = defined.insert(name.clone(), file.clone()) {
                    panic!("src/ui 里 {name} 定义了两次：{first} 和 {file}");
                }
            } else if file == "text.js"
                && let Some((key, _)) = line.strip_prefix("  '").and_then(|rest| rest.split_once("':"))
            {
                let entry = format!("{table} '{key}'");
                assert!(defined.insert(entry, file.clone()).is_none(), "src/ui/text.js 的 {table} 里键重复：{key}");
            }
        }
    }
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
