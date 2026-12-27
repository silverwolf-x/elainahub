# 构建与发布

全部在 GitHub Actions 上，本机不编译。版本都不锁定：action 跟大版本号，Rust 用 stable，`Cargo.lock` 每次现生成。

## 触发

| 工作流 | 触发 | 做什么 |
|---|---|---|
| `build.yml` | 推送 s1 和 main、PR（都只在代码或构建文件变化时）、手动、被调用 | 检查、测试、打包 |
| `release.yml` | 标签 `v*` | 调用 `build.yml`，再建 GitHub Release |
| `real.yml` | 手动 | 装官方的 claude 和 codex，各做完一次带工具的对话，上游是假的，不用真密钥。工作流进了 main 才能触发 |

同一分支的旧运行自动取消。只改文档的提交加 `[skip ci]`。用户下令之前不打标签。

## 平时的 PR 跑什么，合并时跑什么

发往 s1 的 PR 只跑快的一组。其余检查在进 s1 之后、进 main 之前跑。

| 检查 | 发往 s1 的 PR | 推送 s1 和 main、发往 main 的 PR、手动、发布 |
|---|---|---|
| 格式、clippy、测试、不带插件的转发 | 跑 | 跑 |
| 去掉全部插件 | 跑 | 跑 |
| 逐个去掉插件 | 不跑 | 跑 |
| 发布构建、插件 DLL、便携包、安装包、压测程序 | 不跑 | 跑 |

主程序的源码里没有按插件写的条件编译，登记表由 `build.rs` 生成。所以去掉全部插件能编译，去掉其中一个几乎必然能编译。

PR 里要拿安装包或压测程序，就手动触发一次：`gh workflow run build.yml --ref 分支名`。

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
4. `rust-cache`：只有 s1 和 main 保存，免得每个 PR 各存一份，把 10 GB 额度占满。发往 s1 的 PR 能读到 s1 和 main 的缓存。手动触发的分支只能读到 main 的。

## 警告

- 编译器和 clippy 的警告由 `lint` 判为失败。格式按 `rustfmt.toml`（宽 120）。
- Inno Setup 输出里有 `Warning` 行时打包失败。
- 不要在工作流里设 `RUSTFLAGS`，它会盖掉 `.cargo/config.toml` 里的静态 CRT。

## 构建参数

- `lto = "fat"`、`codegen-units = 1`。实测 thin 在冷缓存时快 40 秒，热缓存只快 6 秒，而运行速度优先，所以保留 fat。
- TLS 用 rustls 的 aws-lc-rs 后端，带后量子密钥交换。它比 ring 大约多 0.96 MB。
