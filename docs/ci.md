# 构建与发布

全部在 GitHub Actions 上，本机不编译。版本都不锁定：action 跟大版本号，Rust 用 stable，依赖不提交 `Cargo.lock`。工具链和依赖只在手动 `refresh` 时换成最新的，平时所有运行都用缓存里的那一套。

## 触发

| 工作流 | 触发 | 做什么 |
|---|---|---|
| `build.yml` | 推送 next 和 main、PR（都只在代码或构建文件变化时）、手动、被调用 | 见下面 |
| `guard.yml` | 发往 main 的 PR | 只改了文档就失败。main 的分支规则要求它通过 |
| `release.yml` | 标签 `v*` | 先核对标签和 `Cargo.toml` 的版本一致、`docs/releases/标签名.md` 存在，再调用 `build.yml`，用那份说明建 GitHub Release，同时用同一份产物跑 `gui.yml` |
| `gui.yml` | 手动、被 `release.yml` 调用 | 两台机器分着测托盘面板和安装包。不编译，用这个分支最近一次 build 的产物，也可以用 `-f run=编号` 指定 |
| `real.yml` | 手动 | 装官方的 claude 和 codex，各做完一次带工具的对话，上游是假的，不用真密钥。工作流进了 main 才能触发 |
| `soak.yml` | 手动 | 加固：攻击脚本、插件全开对全关的压测、6 分钟浸泡（`-f minutes=` 可以加长）、体积和内存，四项同时跑。用一次完整运行的产物。结果见 [security.md](security.md)。工作流进了 main 才能触发 |

同一分支的旧运行自动取消。存缓存的运行（见下）不取消，排队一个接一个跑，排着的只留最新的。分支上只改文档的提交加 `[skip ci]`，PR 的最后一个提交不要加，不然必过的 `guard` 不会跑，合不了。用户下令之前不打标签。

## 什么时候跑什么

| job | 内容 | PR | 手动、手动加 `full` | main 的后台运行、`refresh` |
|---|---|---|---|---|
| `lint` | 格式、全部目标的 clippy，再在一个插件都不带时查一遍。格式不对时给 fmt.patch | 跑 | 跑 | 跑 |
| `test` | 全部测试 | 跑 | 跑 | 跑 |
| `trial` | 不优化的便携版 `elainahub-debug` | 跑 | 不跑 | 跑，给 PR 留缓存 |
| `exe` | 主程序和全部插件 DLL。加了 `full` 接着在这台机器上装配便携包、插件包、安装包 | 不跑 | 跑 | 跑，出包后就地快速压测一遍 |
| `bare` | 一个插件都不带时的转发测试 | 不跑 | 不跑 | 跑 |
| `rest` | 默认插件逐个去掉各跑一次 clippy，分给三台机器 | 不跑 | 不跑 | 跑 |

发往 next 和 main 的 PR 跑的一样。推送 next 和 main 先找测过的运行（见下一节），找不到才跑 PR 那三项。

主程序和安装包不让 PR 和合并等。推送 main 时 `ship` 另起一个后台运行（就是在 main 上手动加 `-f full=true`），出安装包，跑全部检查，通过后存一份新缓存。它没通过时已经合并了，只会在 main 上看到一次红的手动运行，缓存不更新，发布标签会停在同一个错误上。

发布标签按代码的 tree 哈希和依赖的编号取那一份。还没编完就等它，最多等 15 分钟。它失败、还在排队、产物过期或等超时，标签自己跑一次完整运行，没通过就不发布。

PR 里只改了 `src/ui/`、`installer/` 或文档时，`lint`、`bare` 和 `test` 直接跳过，只有 `trial` 编出试用的程序。依据是缓存里记的文件哈希：存缓存的那次全部通过了，Rust 没变，结论就不变。

主程序只有一种编法，写在 `check.sh` 的 `job_exe` 里。测的、压测的和发布的是同一份。插件 DLL 也只有一种，参数在 `Cargo.toml` 的 `[profile.release]` 和 `job_dll` 里。两种编法不同，见“构建参数”。

主程序的源码里没有按插件写的条件编译，登记表由 `build.rs` 生成。所以一个插件都不带能编译，去掉其中一个几乎必然也能编译。所以 `rest`、`bare` 和压测都只在 main 的后台运行里跑，合并进 main 后才会发现问题。

## 测过的代码不再编译

squash 合并后，目标分支上的代码通常和 PR 最后一次测的一字不差，git 的 tree 哈希相同。

- `test` 每次上传一个小产物，名字是 `tree-哈希-编号-checks`，完整运行由 `exe` 上传 `tree-哈希-编号-full`。编号代表一套工具链和 `Cargo.lock`，就是换它们的那次 `refresh` 的运行编号。名字只说明那次测的是哪份代码、用的是哪套依赖。
- 推送 next、main 和发布标签时，`reuse` 先按哈希找。编号取自 main 上现在的工具链缓存，所以 `refresh` 之后，旧依赖编的不会被当成新的。推送两种都认，标签只认 full。
- 只有整个运行的结论是 success 才算通过，没跑完、取消、有一项失败的都不算。产物会发布出去，所以只认本仓库分支的运行，不认 fork 的。
- 标签还要把主程序、DLL 和三个包搬到自己这次运行里，后面的发布和测试照旧从这次运行取。搬完才算找到。
- 找不到、查询出错、产物过期（90 天）或搬运失败，都照常全跑，不会当成通过。
- PR 测完以后目标分支又进了别的改动，合并出来的代码就没测过，也照常全跑。

试用一个 PR，不用跑完整运行：`gh run download 运行编号 -n elainahub-debug` 得到便携版，数据放在它自己的目录里。它没有优化，不能拿来测速度和体积。

要拿安装包，就手动触发一次：`gh workflow run build.yml --ref 分支名 -f full=true`。

便携包、插件包和安装包没有再打包，`gh run download` 取不了，用 API：

```sh
gh api repos/silverwolf-x/elainahub/actions/runs/RUN/artifacts
gh api repos/silverwolf-x/elainahub/actions/artifacts/ID/zip > 文件名
```

## 跨运行复用编译结果

编译和测试都用 `.github/scripts/check.sh`。缓存里是整个 `target/`，包括增量数据和主程序的链接结果。它存在 main 的缓存里，所有分支、PR 和标签都读得到。

- **谁来存。** main 的后台运行接着上一份缓存编，全部通过后存一份新的，删掉旧的。有一项没通过，`prune` 就删掉这次存的，大家接着用旧的。其他运行只读不存。发往 next 的 PR 离缓存的距离，就是 next 比 main 多出来的改动。
- **什么时候换工具链和依赖。** 只有两种情况：发新版之前，或修安全漏洞。手动跑 `gh workflow run build.yml --ref main -f refresh=true`。它从头编，跑全部检查，通过后大家一起换。没通过就谁也不换。
- **新加依赖。** 在 `Cargo.toml` 里加，cargo 在缓存里的 `Cargo.lock` 上补这一个，别的不动。
- **缓存丢了。** GitHub 会删 7 天没人用的，总共超过 10 GB 也会删。运行照常从头编，要几分钟，能通过，摘要里会写明。工具链那份还在时依赖版本不变。跑一次 `gh workflow run build.yml --ref main -f full=true` 就又有了，下次合并进 main 也会补上。
- **不会一直变大。** 主程序的链接结果超过 300 MB 就删最久没用的。`target/` 比从头编那次大出一半时，后台运行从头编一次再存，依赖版本不变。

其他分支不能存同名的缓存：PR 先读目标分支的，next 上的旧缓存会一直盖住 main 的新缓存。所以 `refresh` 只在 main 上跑。

- cargo 按修改时间判断要不要重编，而检出的文件时间都是现在。存缓存时用 `git ls-tree` 记下每个文件的哈希，恢复后把没变的文件和目录改回 2000 年。cargo 的 `checksum-freshness` 能做同样的事，但只有 nightly 能用。
- 工具链、`Cargo.lock` 和这一套的编号单独存一份缓存，所有 job 共用，恢复到 D 盘。它在 C 盘上第一次读要十几秒。
- 依赖的源码不进缓存，只留 `Cargo.toml` 和 `cargo metadata` 列出的入口文件。删完用 `cargo metadata --offline` 再读一遍，读不出，或者构建要用的部分变了，就失败，不存。工具链、`Cargo.lock`、`Cargo.toml`、`.cargo/`、`CARGO_` 开头的编译参数，或 `check.sh` 里调用 cargo 的行有变化时，从 `registry/cache` 重新解开。改 CI 的其他部分不算。
- 没有单元测试的目标在清单里写 `test = false`、`bench = false`，不然每个都会再编一遍测试版。往里加 `#[test]` 不会跑，`lint` 看到就判为失败。
- 上面几样变过时，其他运行也接着缓存里的编译，只重编变了的部分。
- `tests/` 里的测试并在库的测试程序里（`src/lib.rs` 末尾），本仓库的代码只编一遍，只链接一个程序。`check.sh` 先列出测试，再让每个测试各占一个进程同时跑。没列出测试、测试没真的跑、源码里的测试没跑到，都判为失败。加一个 `tests/` 文件要在 `src/lib.rs` 里登记，忘了也会因为对不上而失败。
- 测试和检查的编译参数：不优化，不带调试信息，开增量，用 rust-lld 链接。这些只写在工作流的环境变量里，不影响发布构建。
- 每份缓存只留最新的一个。总共只有 10 GB，满了 GitHub 会删最久没用的。

## 警告

- 编译器和 clippy 的警告由 `lint` 判为失败。格式按 `rustfmt.toml`（宽 120）。
- Inno Setup 输出里有 `Warning` 行时打包失败。
- 不要在工作流里设 `RUSTFLAGS`，它会盖掉 `.cargo/config.toml` 里的静态 CRT。

## 构建参数

- 主程序的跨 crate 优化由 rust-lld 在链接时做（`-Clinker-plugin-lto`，级别 3），结果按模块存进缓存，没变的模块不重做。依赖各编成一个单元，本仓库的 crate 分成 256 个单元、开增量。跨模块内联的上限从 100 降到 30：改一个到处用的小函数时，要重做的模块少得多。
- 换掉的是 fat LTO，改一行要重新链接三分钟，现在 3 到 33 秒。同一台机器轮流测 8 轮，1 KB 请求经过网关的中位数都是 69.3 微秒，连发 200 块时每块 25.5 对 26.0 微秒，体积 21.1 对 20.6 MB（[试验](https://github.com/silverwolf-x/elainahub/actions/runs/52220292988)）。
- 插件 DLL 仍用 fat LTO、`codegen-units = 1`。源码没变就不重编。
- 按体积编译（`opt-level = "z"`）的那几个 crate 写在 `Cargo.toml`，对主程序照样有效。
- TLS 用 rustls 的 aws-lc-rs 后端，带后量子密钥交换。它比 ring 大约多 0.96 MB。

## 发新版

1. 手动跑 `gh workflow run build.yml --ref main -f refresh=true`，换成最新的工具链和依赖。
2. 等它变绿。没绿就先修，不发。
3. 合并要发的改动（版本号、发布说明）进 main，等后台运行变绿。
4. 打标签。它取第 3 步编好的那一份，依赖就是第 1 步换的。找不到就自己完整编一次。
