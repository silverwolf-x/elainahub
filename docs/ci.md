# 构建与发布

全部在 GitHub Actions 上，本机不编译。版本都不锁定：action 跟大版本号，Rust 用 stable，`Cargo.lock` 每次现生成。

## 触发

| 工作流 | 触发 | 做什么 |
|---|---|---|
| `build.yml` | 推送 next 和 main、PR（都只在代码或构建文件变化时）、手动、被调用 | 见下面两张表 |
| `guard.yml` | 发往 main 的 PR | 只改了文档就失败。main 的分支规则要求它通过 |
| `release.yml` | 标签 `v*` | 先核对标签和 `Cargo.toml` 的版本一致、`docs/releases/标签名.md` 存在，再调用 `build.yml`，用那份说明建 GitHub Release，同时用同一份产物跑 `gui.yml` |
| `gui.yml` | 手动、被 `release.yml` 调用 | 两台机器分着测托盘面板和安装包。不编译，用这个分支最近一次 build 的产物，也可以用 `-f run=编号` 指定 |
| `real.yml` | 手动 | 装官方的 claude 和 codex，各做完一次带工具的对话，上游是假的，不用真密钥。工作流进了 main 才能触发 |
| `soak.yml` | 手动 | 加固：攻击脚本、插件全开对全关的压测、6 分钟浸泡（`-f minutes=` 可以加长）、体积和内存，四项同时跑。用一次完整运行的产物，数字要加 `-f lto=fat`。结果见 [security.md](security.md)。工作流进了 main 才能触发 |

同一分支的旧运行自动取消。推送 next 的例外：在跑的跑完，好把缓存存下，排队的只留最新一个。分支上只改文档的提交加 `[skip ci]`，PR 的最后一个提交不要加，不然必过的 `guard` 不会跑，合不了。用户下令之前不打标签。

## 什么时候跑什么

| job | 内容 | PR、推送 next | 手动 | 完整运行 |
|---|---|---|---|---|
| `lint` | 格式、全部目标的 clippy，再在一个插件都不带时查一遍。格式不对时给 fmt.patch | 跑 | 跑 | 跑 |
| `test` | 全部测试，附不优化的便携版 `elainahub-debug` | 跑 | 跑 | 跑，另加文档测试 |
| `bare` | 一个插件都不带时的转发测试 | 跑 | 跑 | 跑 |
| `exe`、`dll` | 主程序、全部插件 DLL。`exe` 编完就地快速压测一遍 | 不跑 | 跑 | 跑 |
| `rest` | 默认插件逐个去掉各跑一次 clippy，分给三台机器 | 不跑 | 不跑 | 跑 |
| `package` | 用 `exe` 和 `dll` 的产物装配便携包、插件包、安装包 | 不跑 | 不跑 | 跑 |

完整运行指：发往 main 的 PR、推送 main、发布标签，或者手动加 `-f full=true`。推送 main 时另跑一份 thin 的主程序，只为给下一个发往 main 的 PR 存缓存。

PR 里只改了 `src/ui/`、`installer/` 或文档时，`lint`、`bare` 和测试直接跳过，只编出试用的程序。依据是缓存里记的文件哈希：存缓存的那次全部通过了，Rust 没变，结论就不变。合并后推送 next 会照常全跑。

| LTO | 用在哪 | 参数 |
|---|---|---|
| thin | 发往 main 的 PR、手动 | 16 个编译单元，系统链接器 |
| fat | 推送 main、发布标签、手动加 `-f full=true -f lto=fat`，还有全部插件 DLL | 和 `Cargo.toml` 一致，1 个编译单元 |

发布标签打在 main 的提交上，直接用推送 main 时编好并存下的那一份，依赖和工具链也沿用那一次的，所以发布的就是在 main 上测过的。

用户拿到的程序只出自 fat。同一份源码，三台机器各测五轮，1 KB 请求经过网关的中位数：fat 是 67、68、122 微秒，thin 是 68、69、131 微秒，不做 LTO 是 78、81、142 微秒。所以 thin 的压测数字只会偏慢，不做 LTO 的数字不能用。体积分别是 9.75、11.07、11.39 MB。

主程序的源码里没有按插件写的条件编译，登记表由 `build.rs` 生成。所以一个插件都不带能编译，去掉其中一个几乎必然也能编译。

试用一个 PR，不用跑完整运行：`gh run download 运行编号 -n elainahub-debug` 得到便携版，数据放在它自己的目录里。它没有优化，不能拿来测速度和体积。

要拿安装包，就手动触发一次：`gh workflow run build.yml --ref 分支名 -f full=true`。手动运行只读得到自己分支和 main 的缓存，main 上没有的依赖要从头编译。

便携包、插件包和安装包没有再打包，`gh run download` 取不了，用 API：

```sh
gh api repos/silverwolf-x/elainahub/actions/runs/RUN/artifacts
gh api repos/silverwolf-x/elainahub/actions/artifacts/ID/zip > 文件名
```

## 跨运行复用编译结果

除 `package` 外都用 `.github/scripts/check.sh`。next 和 main 每次推送后保存整个 `target/`，包括增量数据。PR 从目标分支最近的一份接着编译，自己不保存。GitHub 只让 PR 读目标分支和 main 的缓存，所以收 PR 的分支必须自己存一份。`rest` 读 `lint` 的缓存。不同 LTO 的产物不能共用，缓存分开存。

- cargo 按修改时间判断要不要重编，而检出的文件时间都是现在。存缓存时用 `git ls-tree` 记下每个文件的哈希，恢复后把没变的文件和目录改回 2000 年。cargo 的 `checksum-freshness` 能做同样的事，但只有 nightly 能用。
- 工具链单独存一份缓存，所有 job 共用，恢复到 D 盘。它在 C 盘上第一次读要十几秒。推送 next、main 和发往 main 的 PR，如果 stable 换了，就换成新的。推送 main 和发往 main 的 PR 还会先升到最新的 stable。
- 依赖的源码不进缓存，只留 `Cargo.toml` 和 `cargo metadata` 列出的入口文件。删完用 `cargo metadata --offline` 再读一遍，读不出，或者构建要用的部分变了，就失败，不存。工具链、`Cargo.lock`、`Cargo.toml`、`.cargo/`、`build.yml` 或 `check.sh` 有变化时，从 `registry/cache` 重新解开。
- 推送 next、main 和发往 main 的 PR 取最新的依赖版本，其他触发沿用缓存里的 `Cargo.lock`。发往 main 的 PR 和合并后的推送用同样新的版本，新版 clippy 或依赖带来的问题在 PR 上就能看到。
- 没有单元测试的目标在清单里写 `test = false`、`bench = false`，不然每个都会再编一遍测试版。往里加 `#[test]` 不会跑，`lint` 看到就判为失败。
- 上面几样变过时，推送的运行从头编译，存下的缓存里就没有旧产物。PR 和手动运行接着缓存里的编译，只重编变了的部分。
- 测试和检查的编译参数：不优化，不带调试信息，开增量，用 rust-lld 链接。这些只写在工作流的环境变量里，不影响发布构建。
- 每份缓存在每个分支上只留最新的一个，新的存好以后由 `prune` 删掉旧的。总共只有 10 GB，满了 GitHub 会删最久没用的。

## 警告

- 编译器和 clippy 的警告由 `lint` 判为失败。格式按 `rustfmt.toml`（宽 120）。
- Inno Setup 输出里有 `Warning` 行时打包失败。
- 不要在工作流里设 `RUSTFLAGS`，它会盖掉 `.cargo/config.toml` 里的静态 CRT。

## 构建参数

- 发布用 `lto = "fat"`、`codegen-units = 1`：体积最小，速度和 thin 相同或略快。代价是只重编主程序也要约 140 秒，thin 是 53 秒。
- TLS 用 rustls 的 aws-lc-rs 后端，带后量子密钥交换。它比 ring 大约多 0.96 MB。
