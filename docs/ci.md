# 构建与发布

全部在 GitHub Actions 上，本机不编译。版本都不锁定：action 跟大版本号，Rust 用 stable，`Cargo.lock` 每次现生成。

## 触发

| 工作流 | 触发 | 做什么 |
|---|---|---|
| `build.yml` | 推送 main、PR（都只在代码或构建文件变化时）、手动、被调用 | 检查、测试、打包 |
| `release.yml` | 标签 `v*` | 调用 `build.yml`，再建 GitHub Release |

同一分支的旧运行自动取消。只改文档的提交加 `[skip ci]`。用户下令之前不打标签。

## 四个并行 job

| job | 内容 | 产物 | 缓存 |
|---|---|---|---|
| `lint` | `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings` | 无 | `lint` |
| `test` | `cargo test` | 无 | `test` |
| `package` | 发布构建、便携包、安装包 | zip、setup.exe | `release` |
| `bench` | 发布参数编译 `examples/bench.rs`，不拖慢打包 | bench.exe | 读 `release`，不保存 |

产物不再打包，`gh run download` 取不了，用 API：

```sh
gh api repos/silverwolf-x/elainahub/actions/runs/RUN/artifacts
gh api repos/silverwolf-x/elainahub/actions/artifacts/ID/zip > 文件名
```

## 公共准备步骤（`.github/actions/setup`）

1. 关掉 8.3 短文件名。`aws-lc-sys` 用短路径登记依赖文件，缓存恢复后短名会换序号，导致它和 rustls 全部重编。
2. runner 预装的 stable 超过 84 天（约两个版本）才 `rustup update`；标签构建总是更新。
3. `cargo generate-lockfile`，让缓存键跟着依赖版本走。
4. `rust-cache`：只有 main 和 PR 保存。手动触发的分支运行只读，能读到 main 的缓存。

## 警告

- 编译器和 clippy 的警告由 `lint` 判为失败。格式按 `rustfmt.toml`（宽 120）。
- Inno Setup 输出里有 `Warning` 行时打包失败。
- 不要在工作流里设 `RUSTFLAGS`，它会盖掉 `.cargo/config.toml` 里的静态 CRT。

## 构建参数

- `lto = "fat"`、`codegen-units = 1`。实测 thin 在冷缓存时快 40 秒，热缓存只快 6 秒，而运行速度优先，所以保留 fat。
- TLS 用 rustls 的 aws-lc-rs 后端，带后量子密钥交换。它比 ring 大约多 0.96 MB。
