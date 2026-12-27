fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if let Err(e) = winresource::WindowsResource::new().set_icon("assets/icon.ico").compile() {
        panic!("嵌入图标和版本信息失败：{e}");
    }
}
