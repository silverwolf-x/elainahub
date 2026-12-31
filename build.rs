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
    generate("locales.rs", &embed("pub static LOCALES", "ui/locales", "gateway."));
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon = fs::read("installer/icon.ico").unwrap_or_else(|e| panic!("读 installer/icon.ico 失败：{e}"));
    let path = Path::new(&env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("elainahub.res");
    fs::write(&path, resources(&icon, &version)).unwrap_or_else(|e| panic!("写 {} 失败：{e}", path.display()));
    println!("cargo:rustc-link-arg-bins={}", path.display());
}

/// 图标和文件属性里的版本信息，写成链接器直接认的 .res。图标的资源号是 1，托盘按它取。
fn resources(icon: &[u8], version: &str) -> Vec<u8> {
    let (group, frames) = icon_group(icon);
    // 开头的空条目是 .res 的标记。
    let mut file = entry(0, 0, 0, &[]);
    for (id, frame) in (1..).zip(frames) {
        file.extend(entry(3, id, 0x409, frame));
    }
    file.extend(entry(14, 1, 0x409, &group));
    file.extend(entry(16, 1, 0x409, &version_info(version)));
    file
}

fn entry(kind: u16, id: u16, language: u16, data: &[u8]) -> Vec<u8> {
    let mut entry = Vec::with_capacity(32 + data.len() + 3);
    entry.extend((data.len() as u32).to_le_bytes());
    entry.extend(32_u32.to_le_bytes());
    // 0xffff 表示后面是编号，不是名字。再后面依次是数据版本、内存标志、语言、版本和特征。
    entry.extend([0xffff, kind, 0xffff, id, 0, 0, 0, language, 0, 0, 0, 0].into_iter().flat_map(u16::to_le_bytes));
    entry.extend(data);
    align(&mut entry);
    entry
}

fn align(data: &mut Vec<u8>) {
    data.resize(data.len().next_multiple_of(4), 0);
}

/// .ico 的目录每项 16 字节，最后 4 字节是图在文件里的位置。资源里改成 2 字节的编号，图另外存。
fn icon_group(icon: &[u8]) -> (Vec<u8>, Vec<&[u8]>) {
    let number = |at: usize| u32::from_le_bytes(*icon[at..].first_chunk().expect("icon.ico is cut off")) as usize;
    let count = usize::from(icon[4]);
    let mut group = icon[..6].to_vec();
    let mut frames = Vec::new();
    for (id, item) in (1_u16..).zip(icon[6..6 + count * 16].chunks_exact(16)) {
        group.extend(&item[..12]);
        group.extend(id.to_le_bytes());
        let at = 6 + usize::from(id - 1) * 16;
        let (size, start) = (number(at + 8), number(at + 12));
        frames.push(&icon[start..start + size]);
    }
    (group, frames)
}

fn version_info(version: &str) -> Vec<u8> {
    let [major, minor, patch] = ["MAJOR", "MINOR", "PATCH"].map(|part| {
        let value = env::var(format!("CARGO_PKG_VERSION_{part}")).expect("cargo sets CARGO_PKG_VERSION_*");
        value.parse::<u32>().unwrap_or_else(|e| panic!("版本号 {value} 不是数字：{e}"))
    });
    let number = [major << 16 | minor, patch << 16];
    // VS_FIXEDFILEINFO：标记、结构版本、文件版本、产品版本、标志掩码、标志、系统（NT）、类型（程序）、子类型、日期。
    let fixed = [0xfeef_04bd, 0x1_0000, number[0], number[1], number[0], number[1], 0x3f, 0, 0x4_0004, 1, 0, 0, 0];
    let fixed: Vec<u8> = fixed.into_iter().flat_map(u32::to_le_bytes).collect();
    let name = env::var("CARGO_PKG_NAME").expect("cargo sets CARGO_PKG_NAME");
    let file = env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");
    let texts = [("FileDescription", &*name), ("FileVersion", &*file), ("ProductName", &*name), ("ProductVersion", version)];
    let texts = texts.map(|(key, text)| node(key, true, &wide(text), &[]));
    // 语言中立，文字用 UTF-16。
    let table = node("000004b0", true, &[], &texts);
    let language = node("Translation", false, &[0, 0, 0xb0, 0x04], &[]);
    let parts = [node("StringFileInfo", true, &[], &[table]), node("VarFileInfo", true, &[], &[language])];
    node("VS_VERSION_INFO", false, &fixed, &parts)
}

/// 版本信息的一节：总长、值的长度、值是不是文字、名字、值、下一层，各部分按 4 字节对齐。
fn node(name: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut node = vec![0_u8; 6];
    node.extend(wide(name));
    align(&mut node);
    node.extend(value);
    for child in children {
        align(&mut node);
        node.extend(child);
    }
    let length = if text { value.len() / 2 } else { value.len() };
    let head = [node.len() as u16, length as u16, u16::from(text)];
    for (at, value) in node.chunks_exact_mut(2).zip(head) {
        at.copy_from_slice(&value.to_le_bytes());
    }
    node
}

/// 以 0 结尾的 UTF-16。
fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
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
