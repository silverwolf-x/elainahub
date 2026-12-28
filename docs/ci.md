# 构建与发布

全部在 GitHub Actions 上，本机不编译。版本都不锁定：action 跟大版本号，Rust 用 stable，依赖不提交 `Cargo.lock`。工具链和依赖只在手动 `refresh` 时换成最新的，平时都用缓存里的那一套。

## 一次改动两个任务

代码只有一个工作流 `ci.yml`。每种触发只跑一个任务，各占一台 Windows 机器。

| 触发 | 任务 | 做什么 |
|---|---|---|
| 发往 main 的 PR | `guard` | 只改了文档就失败。然后查格式，clippy 带全部插件和一个都不带各查一遍，编译并跑全部测试 |
| 合并进 main | `ship` | 同样的检查，再编主程序和插件 DLL，打便携包、插件包和安装包，存缓存，再用这个主程序和安装包跑窗口测试 |
| 标签 `v*` | `release` | 核对标签和说明，取 main 上同一个提交的产物来发布，不编译 |
| 手动，在 main 上 | `ship` | 加 `-f refresh=true` 换成最新的工具链和依赖，从头编。不加就和合并后一样 |

- main 的分支规则要求名叫 `guard` 的检查通过，所以它不能改名，也不能加路径过滤。PR 的最后一个提交不要写 `[skip ci]`，不然它不跑，合不了。
- 同一个 PR 的旧运行自动取消。main 上的运行不取消，排队一个接一个跑。GitHub 只留最新一个排着的，连着合并好几个时，中间的会被取消。要给中间那个提交打标签，先重跑它的运行。
- 推送其他分支不跑。以后都直接往 main 开 PR。
- 格式不对时，`guard` 的产物里有 `fmt.patch`，用 `git apply` 套上。

主程序只有一种编法，写在 `check.sh` 的 `job_exe` 里，测的和发布的是同一份。窗口测试先装一个 0.0.1 的安装包，再升级到要发布的那个，截图和结果在产物 `gui` 里。

三个包没有再打包，`gh run download` 取不了，用 API：

```sh
gh api repos/silverwolf-x/elainahub/actions/runs/RUN/artifacts
gh api repos/silverwolf-x/elainahub/actions/artifacts/ID/zip > 文件名
```

## 缓存

编译和测试都用 `.github/scripts/check.sh`。缓存有两份，只有 `ship` 存，所有 PR 都读得到：

- `target-`：整个 `target/`（包括增量数据和主程序的链接结果）和依赖的下载。每次 `ship` 都换。
- `stable-`：工具链、`Cargo.lock` 和这一套的编号。只有 `refresh` 后才换。工具链在 C 盘上第一次读要十几秒，所以恢复到 D 盘。

规则：

- 编译、检查、测试、打包都通过后，`ship` 就存缓存，存好才删旧的。前面有一步没通过就不存，大家接着用上一份。窗口测试排在存缓存之后，它失败时运行照样失败，缓存留下。
- **新加依赖。** 在 `Cargo.toml` 里加，cargo 在缓存里的 `Cargo.lock` 上补这一个，别的不动。
- **缓存丢了。** GitHub 会删 7 天没人用的，总共超过 10 GB 也会删。运行照常从头编，能通过，摘要里会写明。下一次 `ship` 会补上，也可以手动跑 `gh workflow run ci.yml --ref main`。
- **不会一直变大。** 主程序的链接结果超过 300 MB 就删最久没用的。`target/` 比第一次存时大出一半，`ship` 就从头编一次再存，依赖版本不变。
- cargo 按修改时间判断要不要重编，而检出的文件时间都是现在。存缓存时用 `git ls-tree` 记下每个文件的哈希，恢复后把没变的文件和目录改回 2000 年。
- 依赖的源码不进缓存，只留 `Cargo.toml` 和 `cargo metadata` 列出的入口文件，删完再读一遍，读不出就失败，不存。编译环境变了，就从 `registry/cache` 重新解开。
- main 存第一份新缓存之前，先用旧流程的 `check-test` 和 `check-lint`，依次解到同一个 `target/`，再把文件时间改成一样。存过以后，`ci.yml` 里标着的那几行就可以删。

## 测试和警告

- `tests/` 里的测试并在库的测试程序里（`src/lib.rs` 末尾），只链接一个程序。`check.sh` 让每个测试各占一个进程同时跑，没列出、没真的跑、和源码对不上，都判为失败。加一个 `tests/` 文件要在 `src/lib.rs` 里登记。
- 没有单元测试的目标在清单里写 `test = false`、`bench = false`，不然每个都会再编一遍测试版。往里加 `#[test]` 不会跑，`check.sh` 看到就判为失败。
- 编译器和 clippy 的警告判为失败。格式按 `rustfmt.toml`（宽 120）。Inno Setup 输出里有 `Warning` 行时打包失败。
- 不要在工作流里设 `RUSTFLAGS`，它会盖掉 `.cargo/config.toml` 里的静态 CRT。

## 构建参数

- 主程序的跨 crate 优化由 rust-lld 在链接时做（`-Clinker-plugin-lto`，级别 3），结果按模块存进缓存，没变的模块不重做。依赖各编成一个单元，本仓库的 crate 分成 256 个单元、开增量。跨模块内联的上限从 100 降到 30：改一个到处用的小函数时，要重做的模块少得多。
- 换掉的是 fat LTO，改一行要重新链接三分钟，现在 3 到 33 秒。同一台机器轮流测 8 轮，1 KB 请求经过网关的中位数都是 69.3 微秒，连发 200 块时每块 25.5 对 26.0 微秒，体积 21.1 对 20.6 MB（[试验](https://github.com/silverwolf-x/elainahub/actions/runs/52220292988)）。
- 插件 DLL 仍用 fat LTO、`codegen-units = 1`。源码没变就不重编。
- 按体积编译（`opt-level = "z"`）的那几个 crate 写在 `Cargo.toml`，对主程序照样有效。
- TLS 用 rustls 的 aws-lc-rs 后端，带后量子密钥交换。它比 ring 大约多 0.96 MB。

## 发新版

1. 手动跑 `gh workflow run ci.yml --ref main -f refresh=true`，换成最新的工具链和依赖。没变绿就先修，不发。
2. 合并要发的改动（版本号、`docs/releases/标签名.md`）进 main，等 `ship` 变绿。
3. 给这个提交打标签。main 上没有它通过的运行，发布就失败，并写明原因。
