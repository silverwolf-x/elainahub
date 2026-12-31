# 构建与发布

GitHub Actions 只编译、打包和跑一次 `cargo check`，不跑测试，也不查格式和 clippy。测试在本机跑，本机什么都不编译，界面和安装包也不例外。版本都不锁定，工具、动作和依赖跟最新的大版本。

## 什么时候跑什么

| 触发 | 任务 | 做什么 |
|---|---|---|
| 发往 dev、main 或 release/** 的 PR 转正式（`land.mjs` 发起） | `build` | 只改了文档就失败。按组件输入分流，上传一份 `build`，保留 7 天 |
| 推送任何分支（含 dev、main，合并也算），且改了会影响 `cargo check` 的文件（清单见 `check.yml`） | `check.yml` 的 `check` | 只查语法、类型、借用和警告。功能分支的旧运行取消，dev 和 main 的不取消 |
| 开 PR、转草稿 | 无 | 不建运行 |
| 合并进 main，且改了 `Cargo.toml`、`.cargo/`、`ci.yml` 或 `check.sh` | `build` | 编同样的 Rust，存缓存，不传产物 |
| 手动，任何分支运行 `gh workflow run ci.yml --ref 分支名` | `build` | 编 Rust 和界面，上传一份 `build`，存缓存 |
| 手动，带 `-f test_build=true` | `program` | 编一份发布版主程序和外部插件 DLL，和正式版是同一个任务，传产物 `program`（留 7 天，含 `cargo-timing.html`）。不用缓存，不发布 |
| 标签 `v*` | `program` 和 `release` | `program` 在 Linux 上编主程序和外部插件 DLL。`release` 同时在 Windows 上核对标签、生成发版说明、打包界面，等前者编完，取来产物，打带 `ui/` 目录的便携包和安装包，正式版建成草稿 Release，beta 公开为预发布版 |

- `build` 在 Linux 上交叉编 Windows 程序，所有 PR 都等它。改了界面时，它在后台打包网页和托盘面板，同时编 Rust，两样都好了再组包，界面失败它也失败。只改 Rust 的 PR 不打包界面，从旧运行取。
- `release` 要等 `program`，但不写 `needs`：那样 Windows 要等主程序编完才开机。它每 3 秒查一次 `program` 的结果，失败就跟着失败。
- `release` 单独一个任务，因为它要 `contents: write` 建 Release，而任务的权限不能按事件变，并进 `build` 会让 PR 也拿到。页面上没轮到的那个显示“跳过”，是正常的。
- 推送后先看 `check` 过没过（`gh run watch`，或看 GitHub 页面），过了再触发完整编译。`check` 用和 `build` 相同的目标平台、目标和特性跑 `cargo check --workspace --tests`，警告算失败。它不链接、不打包、不传产物，所以查不出链接错误，也不查界面文字、CI 脚本、格式和 clippy，不跑测试。缓存名和 `build` 分开。推送触发的运行只能取本分支和 main 的缓存，取不到 dev 的，main 上跑过一次后，新分支都能取它存的。只改文档或界面（`ui/locales` 除外）不跑。一次推送带几个提交时只查最新那个。从旧 dev 拉出来的分支没有 `check.yml`，合一次 dev 才会有。直接合进 dev 的 PR 不再编，合出来编不过由 dev 上的这次检查报出来。
- 推送不代表写完，所以不触发编译。写完了跑 `node .github/scripts/land.mjs --build <PR 号>`，脚本把 PR 转草稿再转正式，触发一次。发往 dev 和 main 的 PR 一样。同一个 PR 又触发时，取消还没编完的旧运行。
- main 的分支规则按名字要求 `build` 通过。要改名，就连仓库设置里的规则一起改；不能加路径过滤，没跑就合不了。发往 main 的 PR 触发以后又有新提交，要再触发一次。
- PR 用实际检出的合并提交与首父提交比较输入键。Rust 输入含 SDK、插件源码和内嵌的 `instructions.md`，界面输入含 UI 源码、`ui.sh`、`i18n.mjs` 和 `first-screen.mjs`。CI 里的工具链与构建策略也参与计算。只改界面时跳过 Cargo 和 Rust 缓存。打包界面时设 `CARGO=none`。`nsh package` 不查类型，类型错误和缺的翻译由 `i18n.mjs` 里的 `nsh check` 拦下。
- `build` 用[后台步骤](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#jobsjob_idstepsbackground)装工具链、检出代码、取增量数据，三样同时开始。检出完就找旧产物、解析依赖、取依赖缓存，编 Rust 前用 `wait` 等前面的都做完。打包界面也是后台步骤，用 `nice` 降低优先级，组包前用 `wait-all` 等它。界面没改时那一步被跳过，`wait-all` 不等被跳过的步骤。`release` 在后台装 NSH、打包界面、生成发版说明、下载解开 Inno Setup，再等 `program` 编完。等待时任一边失败，任务就失败。
- 编译器警告判为失败（`CARGO_BUILD_WARNINGS=deny`）。不要设 `RUSTFLAGS`，它会盖掉 `.cargo/config.toml` 里的参数。

## 开发版和发布版

都在 `ubuntu-latest` 上编 `x86_64-pc-windows-gnullvm`，C 运行库用 Windows 自带的 UCRT（`api-ms-win-crt-*`）。

| | PR、手动、合进 main | 发布版、测试版、插件 DLL |
|---|---|---|
| 优化 | 没有 | 有 |
| 托盘面板 | 用 NSH 的 Windows 运行库链接，版本信息和 manifest 来自 `ui/tray.res` | NSH 官方办法 |

- 仓库里没有 C 代码要编，所以 Linux 上不装 mingw，也不下微软的 SDK。链接用 Rust 自带的 `rust-lld`，运行库和导入库用官方的 `rust-mingw` 包，参数在 `.cargo/config.toml`。
- NSH 官方只支持在 Windows 上打 Windows 桌面包，Linux 上打的托盘面板只给 PR 的产物用，发布版不用。`ui.sh` 在 Linux 上下载最新版 NSH 的 Linux 包和 Windows 包，校验官方的 sha256，前者取 `nsh`，后者取运行库，再用 Rust 自带的 `rust-lld` 链接。
- `nsh` 在 Linux 上不能往程序里写资源，所以版本信息和 manifest 放在 `ui/tray.res`，随链接带进去。它取自官方办法打出的托盘程序。NSH 改了 manifest，或 `nsh.json` 改了名字、版本、加了图标，要重新取一份。
- 链接失败时 `nsh` 只警告，换成一份没有版本信息和 manifest 的预编程序。`ui.sh` 会检查这两样，缺一样就失败。
- 加依赖时不能带进 C 代码，否则 Linux 上找不到交叉编译器，编译会失败。
- PR 的产物用了 Rust 还没转正的开关 `-Zthreads`：编本仓库的 crate 时，编译前端用多线程。它靠 `RUSTC_BOOTSTRAP=1` 打开，写在 `check.sh` 的 `job_build` 里，只包住本仓库的 crate。依赖、发布版、测试版和插件 DLL 都不用：同一台机器上，发布版主程序开和不开都是 80 秒（运行 52969067713）。编译器更新后若出问题，删掉那一段就恢复。
- 两边优化不同：PR 的产物编过、测过，不等于发布版没问题。发版前在本机测草稿里的便携包。

## 编译和合进 dev

```sh
node .github/scripts/land.mjs --build <PR 号>
node .github/scripts/land.mjs <PR 号>@<审过的提交>… [--dry-run]
```

`--build` 编 PR 的最新提交：已经编成功就直接报运行地址，正在编就等，没编过才触发一次。失败时打印运行地址并退出 1，最多等 35 分钟。编的是这个提交和当时 dev 合起来的结果。和目标分支有冲突，或者最后一个提交带 `[skip ci]`，GitHub 都不会编，脚本直接报出来。

第二种按给的顺序一个接一个合。PR 要发往 `dev`，最新提交就是审过的那个。没有成功的编译，就先走上面同一段。

| 编译之后 dev 的变化 | 脚本怎么做 |
|---|---|
| 没动，或动了但没冲突、两边改的文件不重叠 | 直接合，不再编 |
| 两边改了同一个文件，但没冲突 | 把 dev 合进分支并推送，再编一次，成功才合 |
| 有冲突 | 列出文件，跳过 |

合完读回提交，核对标题和正文，打印 dev 的新提交号。没合好的打印原因，接着合下一个，最后退出 1。推过合并提交后中断的，重跑时用脚本打印的新提交号。`--dry-run` 只检查和预览，不编译、不推送、不合并。

## 配套产物

`build` 包含主程序、测试程序、`tests.json`、测试用的 `sample.dll`、每个 crate 的编译耗时报告 `cargo-timing.html`、`ui/`、`tray/` 和 `manifest.json`。清单记录检出提交和 PR head、输入键、管理 API 方法和 DTO 的源码摘要、SDK ABI，以及每个组件实际用的工具链和依赖解析记录。Rust 附上编译时的 `Cargo.lock`，界面记录 NSH 版本和已安装组件。除清单自身外，每个文件都有 SHA-256。日志里总会印出最慢的 20 个编译单元，编译失败、没有产物时也能看。产物里的程序去掉了符号表，调用栈里没有函数名，panic 的文件和行号还在。组包和本机验收还检查 `ui/index.html` 及其 `nsh-app` 数据引用的本地资源，包括首屏生成的 HTML 和样式压缩副本。

输入未变时，从最近 7 天内同仓成功编出该组件的 CI 运行取回整份源产物。GitHub 下载动作按产物 ID 下载并校验归档摘要。组包器重算输入键，核对来源 ABI 和复用文件的摘要。找不到可复用的产物就在本次运行里现编这个组件，日志里写明；输入匹配但产物缺失或过期的运行记一行日志后跳过。查询失败、摘要无效、下载或校验失败仍然终止组包。每个复用组件保留原工具链、运行、尝试次数及源产物 ID。本次新编的组件记录本次运行和尝试次数，产物 ID 在上传后由 GitHub 分配。

回滚时使用之前的整包。标签运行每次全量编译发布版并生成便携包和安装包。网关启动时从随包界面加载摘要，并在 `GET /api/session` 和 `live` 的 `hello` 里返回。网页以自己加载的界面为准，重连后看到不同摘要时刷新一次。会话存储不可用时，刷新标记随地址保留，直到页面加载了该版本。

## 版本号和发版

见 [docs/agents/release.md](agents/release.md)。

## 本机测试

```sh
node .github/scripts/test-local.mjs <PR 号或运行号> [测试名…] [--keep]
```

测试名是函数名，整个匹配，可以给几个；源码里没有就报错退出。不给就跑全部。

脚本在 `tmp/` 下创建以运行号开头的目录，下载并校验完整的 `build`。缺件、摘要错配或清单和运行对不上时退出。校验通过后逐个运行测试程序，并和清单中实际检出提交的 `#[test]` 对名字。有失败或漏跑时退出 1。测试程序的 `LOCALAPPDATA` 和 `TEMP` 指向临时目录。

- `tests/` 里的测试编成一个程序 `it`（`tests/main.rs`），加文件要在那里登记。
- 没有单元测试的目标在清单里写 `test = false`、`bench = false`，往里加 `#[test]` 时编译会失败。
- 产物里的 `elainahub.exe` 是开发版，旁边有 `portable.txt`，可用 `--keep` 留下来手动验收。

界面检查（要本机有官方 Edge、Chrome 或 chrome-headless-shell，只用无头模式，不弹窗口）：

```sh
node .github/scripts/test-ui.mjs 程序目录 [--only 页面,页面] [--out 目录] [--stress]
```

程序目录是一个带 `elainahub.exe` 和 `ui/` 的目录，放在项目的 `tmp/` 下，测完删掉。两种来源：

- PR 的产物：`test-local.mjs PR号 测试名 --keep` 会把整份 `build`（主程序和 `ui/` 在同一层）留在打印出的 `tmp/` 目录里。
- 发布或草稿的便携包：把 `elainahub-portable-x64.zip` 解到 `tmp/` 下的新目录。

默认跑常规场景；`dev` 合进 main 前的全量测试也跑这个默认场景。`--stress` 另加一万条请求和几百个渠道的重压场景，并记录耗时和内存，只在要看性能时手动带。`--only` 的页面名是 `board`、`requests`、`channels`、`models`、`plugins`、`settings`、`login`，写错直接退出。

没问题退出 0，有问题（含没进到目标页）退出 1，环境不对退出 2。每次运行在 `tmp/test-ui`（或 `--out`）下新建 `run-*` 目录放截图和按页面拼的 `总览-*.png`，目录里原有的东西不动。CI 上不跑。托盘面板是原生窗口，测不到。

## 现在哪里都不查的

格式、clippy、一个插件都不带的编译、托盘和面板、安装包的安装和升级。外部插件 DLL（`sample` 除外）和发布版主程序在打标签或手动带 `test_build` 时编。

## 公用动作和缓存

检出和依赖缓存用 `actions/checkout` 和 `Swatinem/rust-cache`。Linux 上直接用镜像自带的稳定版，只补目标的标准库和同一版的 `rust-mingw`，镜像更新它就跟着更新，所以会比最新稳定版晚几周。依赖要求更新的 Rust 时，cargo 报出包名和版本，编译失败。发布版也用镜像自带的这一版。每次编 Rust 时解析最新依赖并按 lockfile 编译。NSH 不存缓存（两个包 281 MB，会挤掉 Rust 缓存），配套产物按组件输入键查找。

Rust 有两份缓存：

| 缓存 | 存什么 | 名字里有什么 | 用不上的时候 |
|---|---|---|---|
| `Swatinem/rust-cache` | 编好的依赖 | 环境变量、Rust 版本和 `Cargo.lock` 的摘要 | 依赖变了，没变的那些仍能用 |
| `actions/cache` | 本仓库各个 crate 的增量数据 | `rustc -vV` 的摘要、`Cargo.lock` 的摘要、运行号 | 取 `rustc` 相同的最新一份，先找这个 PR 自己存的，再找目标分支和 main 的。`Cargo.lock` 不同时，依赖变了的 crate 从头编，其余照用。Rust 版本一变就整份用不上 |

增量数据让 rustc 只重编改过和受影响的部分。它按源码内容比较，检出后文件时间变新不影响。取它不等检出，所以不管 `Cargo.lock` 是否相同，也不管这次要不要编 Rust：不编时白取一次，但不耽误别的。数据放在仓库外的 `~/incremental`，因为检出会清空仓库目录，`job_build` 用符号链接接进 `target`。从头编时开增量会变慢，但没取到依赖也相同的数据时，编完就存，所以总是开着。增量目录按 crate 名加编号命名，编号由包、依赖和 rustc 版本算出，换了编号的不会读到旧数据。旧目录 rustc 不删，`job_build` 编完删掉这次没用到的，免得越存越大。

两份缓存都在传完产物后存，编译或组包失败就不存。依赖缓存同名就不重存。增量数据在 `dev` 和 main 上每次存一份新的，在 PR 和功能分支上只在没取到 `Cargo.lock` 也相同的那份时存。PR 存的只有它自己能取，所以同一个 PR 第二次编就快了；`dev` 和 main 存的，发往它们的 PR 都能取。仓库的缓存上限是 10 GB，满了先删最久没用的。`dev` 攒了不少改动后跑一次 `gh workflow run ci.yml --ref dev`，PR 编得更快。`program` 不用缓存，里面只有 Linux 上编的调试版依赖。新的 Rust 稳定版出来后旧缓存对不上，PR 会从头编，`build` 要一分多钟：跑一次 `gh workflow run ci.yml --ref main`（`dev` 同理）。整批换依赖时改 `ci.yml` 里的 `shared-key`，免得取回一堆用不上的旧依赖。

比两次运行的快慢，不要直接比总秒数：分到的机器快慢能差 1.6 倍。先用两份 `cargo-timing.html` 里同名、没改过的依赖算出机器差别，再比改过的部分。实测：102db22f 没有缓存，从头编，`build` 52 秒，其中 Rust 24 秒、等界面 15 秒（运行 52950288256，那时界面还在另一台机器上打包）。同样从头编，0c21dd22 是 68 秒，其中 Rust 41 秒（运行 52948317832），那台机器慢 1.36 倍。

两份缓存都取到时，127a3bc3 的整个 `build` 任务用 24 秒，其中 Rust 7 秒（运行 52959428048）。那次网关源码没有改动，只改了一处测试，是最好的情况。真改到 `base` 会更慢，还没量过。

## 发布版的编法

写在 `check.sh` 的 `job_exe` 里：`opt-level = 3`，跨 crate 优化（ThinLTO）由 rust-lld 在链接时做，从头编，不开增量。PR 的产物没有优化，不能用来测速。要测速就编测试版：`gh workflow run ci.yml --ref dev -f test_build=true`，下载 `program`。插件 DLL 按 `Cargo.toml` 的 `[profile.release]` 编（fat LTO）。

## 安装包

`release` 每次从官方仓库取 Inno Setup 的最新正式版，按 `installer/elainahub.iss` 打出 64 位安装程序（`SetupArchitecture=x64`），中文用它自带的翻译。取不到、打包失败或有警告都会让发版失败。只在打标签时跑，PR 验不到这一步。
