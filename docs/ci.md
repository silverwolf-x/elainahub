# 构建与发布

GitHub Actions 只编译和打包，不跑测试，也不查格式和 clippy。测试在本机跑，本机什么都不编译，界面和安装包也不例外。版本都不锁定，工具、动作和依赖跟最新的大版本。

## 每种事件最多一个任务

| 触发 | 任务 | 做什么 |
|---|---|---|
| 发往 `dev` 或 main 的 PR，不是草稿（转正式，或正式后再推送） | `build` | 只改了文档就失败。按改动分流（见下），传产物 `build`（留 7 天）和 `ui`（留 30 天） |
| 草稿 PR | 无 | `build` 显示“跳过” |
| 合并进 main，且改了 `Cargo.toml`、`.cargo/`、`ci.yml` 或 `check.sh` | `build` | 编同样的 Rust，缓存名变了才存，不传产物 |
| 手动，任何分支：`gh workflow run ci.yml --ref 分支名` | `build` | Rust 和界面都编，传产物 `build` 和 `ui`。只有 `dev` 和 main 存缓存 |
| 手动，带 `-f test_build=true` | `build` | 只编一份测试版主程序，编译方式和正式版相同，传产物 `test-build`（留 7 天）。不存缓存，不发布 |
| 标签 `v*` | `release` | 生成发版说明，核对标签和版本，打包界面，编发布版主程序和外部插件 DLL，打带 `ui/` 目录的便携包和安装包，建成草稿 Release |

- `release` 单独一个任务，因为它要 `contents: write` 建 Release，而任务的权限不能按事件变，并进 `build` 会让 PR 也拿到。页面上没轮到的那个显示“跳过”，是正常的。
- 平时推送不编译（合进 `dev` 也不编）。GitHub 把跳过的必需检查当成通过，草稿本身合不了；`gh pr ready` 之后等新的 `build` 显示成功再合，它出现之前页面上还是上一次的“跳过”。转正式后还要改，先 `gh pr ready --undo`。
- main 的分支规则按名字要求 `build` 通过。要改名，就连仓库设置里的规则一起改；不能加路径过滤，没跑就合不了。PR 的最后一个提交不要写 `[skip ci]`。
- `build` 按 PR 改到的文件分流：只改 `ui/` 和文档时不恢复 Rust 缓存、不跑 cargo；改了 `ui/`、`ci.yml` 或 `ui.sh` 才打包界面（`ui.sh`：`nsh check`、`build`、`test`、`package` 打网页和托盘面板，打包时 `CARGO=none`）。NSH 用官方的 `native-shell/setup-nsh` 装最新正式版。
- 编译器警告判为失败（`CARGO_BUILD_WARNINGS=deny`）。不要设 `RUSTFLAGS`，它会盖掉 `.cargo/config.toml` 里的静态 CRT。

## 版本号

只在 `check.sh` 的 `version` 里算，经环境变量 `ELAINA_VERSION` 交给 `build.rs`，写进 exe 属性的“产品版本”。网页每个界面（侧栏、窄屏底部、登录页）、设置页和托盘面板都显示完整版本号；登录页的版本来自 `GET session`，没登录、通过 Host 检查就能看到。

| 构建 | 版本号 |
|---|---|
| 标签 `v0.2.1` | `0.2.1` |
| PR、测试版 | `0.2.2-dev.28+ga50bc54`：标签之后第 28 个提交。PR 用分支的提交号 |
| 本机随手编 | `0.2.1-dev` |

`-dev` 前面是下一个版本：`Cargo.toml` 和最近的标签相同就补丁号加一，已经改得更新就直接用。写成 `0.2.1-dev.N` 会比 `0.2.1` 旧，自动更新会把开发版换成更老的正式版。`+` 后面不参与比较。正式版的标签就对应唯一的提交，不用再带提交号；开发版没有标签，才带。发给上游和插件源的版本仍是 `Cargo.toml` 里的，不带提交号。

## 本机测试

```sh
node .github/scripts/test-local.mjs PR号或运行号 [--keep]
```

它下载那次运行的 `build` 产物到 `tmp/local-运行号`，`ui` 产物放进其中的 `ui/`；缺哪一半会说明（没有 `build` 就不跑测试）。然后每个测试单独一个进程、一个接一个跑，和该提交源码里的 `#[test]` 对名字，有失败或漏跑就退出 1。不启动主程序，`LOCALAPPDATA`、`TEMP` 等都指进这个目录。全部通过才合并。

- `tests/` 里的测试编成一个程序 `it`（`tests/main.rs`），加文件要在那里登记。
- 没有单元测试的目标在清单里写 `test = false`、`bench = false`，往里加 `#[test]` 时编译会失败。
- 产物里的 `elainahub.exe` 是开发版，旁边有 `portable.txt`，可用 `--keep` 留下来手动验收。

界面压力测试（要本机有官方 Edge、Chrome 或 chrome-headless-shell，只用无头模式）：

```sh
node .github/scripts/test-ui.mjs 程序目录 [--only 页面,页面] [--out 目录]
```

程序目录里放 `build` 产物，`ui` 产物直接下载到同一层（得到 `ui/index.html`）。没问题退出 0，有问题退出 1，环境不对退出 2。截图和按页面拼的 `总览-*.png` 默认在 `tmp/test-ui`。平时开发用 `--only`，`dev` 合进 main 前跑全部。CI 上不跑。托盘面板是原生窗口，测不到。

## 现在哪里都不查的

格式、clippy、一个插件都不带的编译、托盘和面板、安装包的安装和升级。外部插件 DLL（`sample` 除外）要到打标签时才编，发布版主程序在打标签或手动带 `test_build` 时编。

## 公用动作和缓存

检出、工具链、依赖缓存、分流分别是 `actions/checkout`、`dtolnay/rust-toolchain@stable`、`Swatinem/rust-cache`、`dorny/paths-filter`。工具链和依赖每次取最新版。只缓存依赖，本仓库的 crate 每次重编；cargo 按内容判断新旧（`-Zchecksum-freshness`）还只有 nightly 有。

缓存只在合进 main 后和在 `dev`、main 上手动运行时存，PR、标签和功能分支只读。新的 Rust 稳定版出来后旧缓存对不上，PR 会从头编，要几分钟：跑一次 `gh workflow run ci.yml --ref main`（`dev` 同理）。

## 发布版的编法

写在 `check.sh` 的 `job_exe` 里：跨 crate 优化由 rust-lld 在链接时做。PR 的产物没有优化，不能用来测速。要测速就编测试版：`gh workflow run ci.yml --ref dev -f test_build=true`，下载 `test-build`。插件 DLL 按 `Cargo.toml` 的 `[profile.release]` 编（fat LTO）。

## 安装包

`release` 每次从官方仓库取 Inno Setup 的最新正式版，按 `installer/elainahub.iss` 打出 64 位安装程序（`SetupArchitecture=x64`），中文用它自带的翻译。取不到、打包失败或有警告都会让发版失败。只在打标签时跑，PR 验不到这一步。

## 发新版

1. 版本号放进发版前最后一个功能 PR，不单独开 PR。全量测试用这个 PR 的产物做。
2. 开 `dev` 到 main 的 PR。它的 `build` 会用最新的工具链和依赖编一遍，没通过先修。`dev` 和测过的代码一样就不重测。
3. 用普通 merge 合并，合并提交就是新版本的提交：`gh pr merge 号 --merge --subject "release: v版本号"`。标签打在这个提交上，等 `release` 建出草稿。
4. 下载草稿里的便携包，解到项目的 `tmp/` 里在本机测，测完删掉。
5. 通过后公开草稿：`gh release edit 标签名 --draft=false`。

发版说明按 `.github/cliff.toml` 自动生成，发布后可以在网页上改。不兼容的提交标题加 `!`，会单列一组。
