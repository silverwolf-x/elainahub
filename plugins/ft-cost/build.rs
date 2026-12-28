//! 用运行时的同一套规则检查 assets/prices.json，有错就编译失败。
use std::path::Path;
use std::{env, fs};

#[path = "src/names.rs"]
mod names;
#[path = "src/table.rs"]
#[expect(dead_code, reason = "这里只解析，不查价")]
mod table;

fn main() {
    let path = Path::new(&env::var("CARGO_MANIFEST_DIR").expect("cargo sets it")).join("../../assets/prices.json");
    println!("cargo:rerun-if-changed={}", path.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/names.rs");
    println!("cargo:rerun-if-changed=src/table.rs");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("读不了 {}：{e}", path.display()));
    if let Err(why) = table::Table::parse(text.into()) {
        panic!("{}：{}", path.display(), why.zh);
    }
}
