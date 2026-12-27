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

发往 s1 的 PR 只跑快的三个 job。其余检查在进 s1 之后、进 main 之前跑。

| job | 内容 | 产物 | 发往 s1 的 PR | 推送 s1 和 main、发往 main 的 PR、手动、发布 |
|---|---|---|---|---|
| `lint` | 格式、全部目标的 clippy | 格式不对时给 fmt.patch | 跑 | 跑 |
| `test` | 全部测试 | 不优化的 elainahub.exe | 跑 | 跑 |
| `bare` | 一个插件都不带：clippy，加转发测试 | 无 | 跑 | 跑 |
| `rest` | 默认插件逐个去掉各跑一次 clippy，再跑文档测试 | 无 | 不跑 | 跑 |
| `package` | 发布构建、插件 DLL、便携包、安装包 | zip、setup.exe | 不跑 | 跑 |
| `bench` | 发布参数编译 `examples/bench.rs` | bench.exe | 不跑 | 跑 |

主程序的源码里没有按插件写的条件编译，登记表由 `build.rs` 生成。所以 `bare` 能编译，去掉其中一个插件几乎必然也能编译。

PR 里要拿安装包或压测程序，就手动触发一次：`gh workflow run build.yml --ref 分支名`。

产物不再打包，`gh run download` 取不了，用 API：

```sh
gh api repos/silverwolf-x/elainahub/actions/runs/RUN/artifacts
gh api repos/silverwolf-x/elainahub/actions/artifacts/ID/zip > 文件名
```

## 跨运行复用编译结果

`lint`、`test`、`bare` 用 `.github/scripts/check.sh`。s1 和 main 每次推送后保存整个 `target/`，包括增量数据。PR 从最近一份接着编译，自己不保存。

- cargo 按修改时间判断要不要重编，而检出的文件时间都是现在。存缓存时用 `git ls-tree` 记下每个文件的哈希，恢复后把没变的文件和目录改回 2000 年。cargo 的 `checksum-freshness` 能做同样的事，但只有 nightly 能用。
- 依赖的源码不进缓存，只留 `Cargo.toml` 和入口文件。工具链、`Cargo.lock`、`Cargo.toml`、`.cargo/`、`build.yml` 或 `check.sh` 有变化时，从 `registry/cache` 重新解开。
- PR 沿用缓存里的 `Cargo.lock`。s1 和 main 每次取最新的依赖版本。上面几样有变化时，它们从头编译，免得旧产物越积越多。
- 编译参数：不优化，不带调试信息，开增量，用 rust-lld 链接。这些只写在工作流的环境变量里，不影响发布构建。
- 每份缓存在每个分支上只留最新的，由 `prune` 删掉旧的。

## 发布构建的准备步骤（`.github/actions/setup`）

1. 关掉 8.3 短文件名。`aws-lc-sys` 用短路径登记依赖文件，缓存恢复后短名会换序号，导致它和 rustls 全部重编。
2. runner 预装的 stable 超过 84 天（约两个版本）才 `rustup update`；标签构建总是更新。
3. `cargo generate-lockfile`，让缓存键跟着依赖版本走。
4. `rust-cache`：只有 s1 和 main 保存。手动触发的分支只能读到 main 的。

## 警告

- 编译器和 clippy 的警告由 `lint` 判为失败。格式按 `rustfmt.toml`（宽 120）。
- Inno Setup 输出里有 `Warning` 行时打包失败。
- 不要在工作流里设 `RUSTFLAGS`，它会盖掉 `.cargo/config.toml` 里的静态 CRT。

## 构建参数

- `lto = "fat"`、`codegen-units = 1`。实测 thin 在冷缓存时快 40 秒，热缓存只快 6 秒，而运行速度优先，所以保留 fat。
- TLS 用 rustls 的 aws-lc-rs 后端，带后量子密钥交换。它比 ring 大约多 0.96 MB。
