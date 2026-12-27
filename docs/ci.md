# 构建与发布：全部在 GitHub Actions

本机不编译、不安装依赖、不生成锁文件。本文说明有哪些工作流、谁有什么权限，以及没有本地构建时哪些步骤会坏、怎么补。

以下工作流都还没有运行过。版本和 commit 于 2026-12-27 通过 GitHub API 查到，执行时要重新核对。

## 1. 工作流

| 文件 | 触发 | 额外权限 | 做什么 |
|---|---|---|---|
| `bot.yml` | 手动 | `contents`、`actions` 可写（只给推送 job） | 在指定分支上生成 `Cargo.lock`、格式化、更新快照和前端锁文件，提交后触发 `ci.yml` 和 `security.yml` |
| `ci.yml` | PR、推送 main、手动 | 无 | PR 上：编译、格式、clippy、依赖方向、功能清单、测试、e2e、分配次数。main 上另加发布构建、体积和三个平台冒烟 |
| `perf.yml` | 每晚、手动 | `issues` 可写（只给开 issue 的 job） | 延迟、首事件、内存、冷启动、写库速度，以及逐个去掉功能的编译矩阵。结果存为 artifact |
| `security.yml` | PR、每周、手动 | `security-events` 可写（只给上传结果的 job） | cargo-deny、依赖审查、zizmor、actionlint |
| `prices.yml` | 每周、手动 | `contents`、`pull-requests` 可写 | 合并价格数据，有变化才开 PR |
| `release.yml` | 标签 `v*` | `contents`、`packages`、`id-token`、`attestations` 可写（只给发布 job） | 构建各平台二进制和镜像，生成来源证明，先出草稿再发布 |
| `dependabot.yml` | 每周 | 不适用 | cargo、npm、github-actions、docker，更新冷却 7 天 |

所有工作流遵守：

- 顶层 `permissions: contents: read`，只在需要的 job 上放宽。
- `actions/checkout` 设 `persist-credentials: false`。需要推送的 job 是例外：`bot.yml` 和 `prices.yml` 的推送 job。这些 job 不运行仓库里的代码。
- 每个 job 设 `timeout-minutes`，同一分支的旧运行自动取消。
- 不使用 `pull_request_target`。
- 外部输入先放进环境变量，再在脚本里引用。
- Action 固定到完整 commit。
- 依赖缓存只由 main 保存，PR 只读取。发布工作流不读取 PR 写入的缓存。
- CI 里关掉增量编译：`CARGO_INCREMENTAL=0`。

## 2. 没有本地构建时会坏的步骤

| 步骤 | 为什么坏 | 怎么补 |
|---|---|---|
| `Cargo.lock` | 新增依赖后锁文件过期 | `bot.yml` 生成；CI 用 `--locked` 检查 |
| 固定工具链缺组件 | 固定版本会另装一套最小工具链，不含 rustfmt 和 clippy | `rust-toolchain.toml` 写明 `components = ["rustfmt", "clippy"]` |
| 格式 | 手写代码与 rustfmt 有出入 | `bot.yml` 运行 `cargo fmt`；CI 用 `--check` |
| 前端锁文件 | 本机不装包 | `bot.yml` 运行 `pnpm install --lockfile-only --ignore-scripts` |
| 快照 | 预期输出要生成 | `bot.yml` 带 `update_snapshots` 输入，差异在 PR 里人工看 |
| 机器人提交后 CI 不触发 | GitHub 不让 `GITHUB_TOKEN` 的推送触发新运行 | 推送后用 `gh workflow run` 触发 `ci.yml` 和 `security.yml`，手动触发是例外情形 |
| 机器人开的 PR 不自动检查 | GitHub 要求有写权限的人批准这类运行 | 价格更新的 PR 由维护者点一次批准。频率是每周，负担很小 |
| 手动触发找不到工作流 | `workflow_dispatch` 只认默认分支上的文件 | 首批提交直接进 main，带上 `bot.yml`、最小 `ci.yml` 和最小 Cargo 工作区。其他手动工作流的验收放在合入之后 |
| 编译产物混进提交 | 机器人执行 `git add -A` | 首个提交就带 `.gitignore`，忽略 `target/`、`tmp/`、`node_modules/` |
| Actions 不能开 PR | 仓库默认关闭这项权限 | PR 01 在仓库设置里打开“允许 Actions 创建 PR” |
| 手动触发时依赖审查没有对比范围 | 没有 PR 上下文 | 给 dependency-review 传 `base-ref: main` 和 `head-ref` 当前提交 |
| 锁文件冲突 | 并行的 PR 都改 `Cargo.lock` | 不手工合并，变基后重跑 `bot.yml` |
| 编译错误反馈慢 | 每次都要等 runner | `cargo check` 单独成 job 并最先完成；缓存依赖编译结果 |

机器人不会在 main 上运行，只接受其他分支。

## 3. `bot.yml` 草案

分成两个 job。生成 job 会运行依赖里的构建脚本，所以只有只读权限。推送 job 有写权限，但只套用补丁，不运行任何项目代码。

```yaml
name: bot
on:
  workflow_dispatch:
    inputs:
      update_snapshots: { type: boolean, default: false }
permissions:
  contents: read
concurrency:
  group: bot-${{ github.ref }}
jobs:
  generate:
    if: github.ref != 'refs/heads/main'
    runs-on: ubuntu-24.04
    timeout-minutes: 15
    outputs:
      changed: ${{ steps.diff.outputs.changed }}
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with: { persist-credentials: false }
      - run: cargo metadata --format-version 1 > /dev/null   # 按需补全 Cargo.lock，不升级已锁版本
      - run: cargo fmt --all
      - if: inputs.update_snapshots
        run: INSTA_UPDATE=always cargo test --workspace
      - id: diff
        run: |
          git add -A
          git diff --cached --binary > "$RUNNER_TEMP/bot.patch"
          if [ -s "$RUNNER_TEMP/bot.patch" ]; then echo "changed=true" >> "$GITHUB_OUTPUT"; fi
      - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2
        with: { name: patch, path: "${{ runner.temp }}/bot.patch" }
  push:
    needs: generate
    if: needs.generate.outputs.changed == 'true'
    runs-on: ubuntu-24.04
    timeout-minutes: 5
    permissions:
      contents: write
      actions: write
    env:
      BRANCH: ${{ github.ref_name }}
      GH_TOKEN: ${{ github.token }}
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - uses: actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333 # v8.0.2
        with: { name: patch, path: "${{ runner.temp }}" }
      - run: |
          git apply --index "$RUNNER_TEMP/bot.patch"
          git config user.name  "github-actions[bot]"
          git config user.email "41898282+github-actions[bot]@users.noreply.github.com"
          git commit -m "chore: sync generated files"
          git push origin "HEAD:$BRANCH"
          gh workflow run ci.yml --ref "$BRANCH"
          gh workflow run security.yml --ref "$BRANCH"
```

`security.yml` 在 PR 02 才出现，PR 01 的版本不含最后一行。前端锁文件的步骤在 PR 17 加入。

## 4. PR 检查的结构

```mermaid
flowchart LR
    subgraph pr["每个 PR，只编译 Linux x64，开发参数"]
        direction TB
        check["check<br/>完整功能能否编译<br/>去掉全部功能能否编译"]
        lint["lint<br/>格式、clippy、依赖方向、<br/>功能清单、文件长度"]
        test["test<br/>单元、一致性、e2e、分配次数"]
        ui["ui<br/>类型检查、压缩后体积"]
    end
    subgraph mainb["合入 main 后，发布参数"]
        direction TB
        rel["musl 构建<br/>体积门禁、e2e"]
        smoke["Windows、macOS 冒烟"]
    end
    subgraph night["每晚"]
        direction TB
        perf["延迟、内存、写库速度"]
        matrix["逐个去掉功能编译，<br/>记录每个功能占多少体积"]
    end
    pr --> mainb --> night
```

- 三个 Rust job 并行，check 最先报错。
- 功能都是小 crate，能并行编译。改一个功能，只有它自己和装配点要重编。
- respan-gateway 是规模相近的 Rust 仓库，它的 PR 检查中位数是 4.1 分钟，codex-proxy-rs 是 9 到 11 分钟。我们的目标是热缓存 6 分钟以内，超过 10 分钟视为不合格。能否做到还没有验证。

**延迟不作为常规 PR 门禁。** 公用 runner 噪声太大。PR 只拦确定性的指标：

| 指标 | 线 | 在哪拦 |
|---|---|---|
| 直通 1 KB 请求的分配次数 | 不高于基线 | PR |
| 直通时每个 SSE 分块的分配 | 0 | PR |
| 固定样本写入后的库大小，功能全开 | 1,600 字节/请求 | PR |
| 写线程卡住时请求仍完成，降级计数大于 0 | 必须 | PR |
| Linux x64 二进制体积 | 20 MB 失败，12 MB 理想 | main |

规划里各 PR 写的微基准时间只做记录，超过所写数值的 3 倍才拦。端到端延迟只在 G1、G2 和发布前判定，用下一节的方法。

## 5. 夜间性能测试

方法：同一台 runner 上，直连 mock 和经过网关交替进行，至少 5 轮，取中位数之差。

| 指标 | 怎么测 |
|---|---|
| 附加延迟 | 压测工具对 mock 上游，1 KB 和 1 MiB 两种请求体，并发 1 和 16 |
| 附加首事件时间 | mock 在事件里写入单调时钟时间戳 |
| 空闲内存 | 启动 60 秒后读 `/proc/<pid>/status` 的 `VmRSS` |
| 突发后回落 | 120 KiB 请求体压 60 秒，停 60 秒后再读 |
| 冷启动 | 从启动进程到健康检查返回 200 |
| 功能的代价 | 进程内微基准：全部功能打开与全部关闭，比较每请求 CPU 时间和分配次数。端到端差值只报告 |
| 写库速度 | 固定样本写 10 万请求，记录每秒请求数和 p99 提交时间 |

每次先测直连底噪。底噪 p99 超过 0.5 ms 时，本次标为**无效**，不算通过。连续两晚超标自动开 issue。连续 3 次无效时，改为报告成对差值的 95% 置信区间，用区间上界判定。

## 6. 构建参数与发布产物

### 6.1 只有一套发布参数

```toml
[profile.release]
opt-level = 3
lto = "fat"
codegen-units = 1
panic = "unwind"
strip = "symbols"

[profile.dev]
debug = "line-tables-only"

[profile.dev.package.libsqlite3-sys]
opt-level = 1
```

| 选择 | 理由 | 参考 |
|---|---|---|
| 一套参数，main 和标签共用 | 在 main 上量的，就是发出去的 | 自定 |
| `lto = "fat"`，单 codegen unit | 体积和速度最好，代价是链接慢。G1 同时量 thin，没有差别就退回 | nsh、aisix、agentgateway |
| `panic = "unwind"` | 用 abort 时，一个请求出错会杀掉整个进程，断掉所有对话。钩子的隔离也要靠它 | codex-proxy-rs 设了 abort，又在代码里用 `catch_unwind`，推断它的隔离在发布版里无效 |
| `strip = "symbols"` | 变小，出错时仍有源码位置 | codex-proxy-rs |
| 冷代码按体积优化 | 先不写。G1 量过体积和延迟，再给 rustls、价格等冷代码单独设 `opt-level = "s"` | nsh |
| musl 用 mimalloc | musl 自带分配器多核下慢。与空闲内存目标可能冲突，由 G1 决定 | agentgateway 的 arm64 版 |

不用 cross、zigbuild、mold、sccache：调研的六个 Rust 仓库都没用，原生 runner 已经够。不用 huacnlee/cargo：它省的是多个工作区的磁盘，而托管 runner 每次都是新机器，还多一个供应链入口。不做 PGO，等有稳定的压测集再说。

### 6.2 两种包

| 包 | 内容 | 给谁 |
|---|---|---|
| `elainahub` | 全部第一版功能和界面 | 默认 |
| `elainahub-slim` | 只有核心：直通、选路、日志。没有界面、转换和降智功能 | 只要最小占用 |

想要别的组合，手动触发 `release.yml` 时填写功能列表，Actions 按列表出包。

### 6.3 产物

| 目标 | runner | 说明 |
|---|---|---|
| `x86_64-unknown-linux-musl` | ubuntu-24.04 | 静态链接，装 musl-tools |
| `aarch64-unknown-linux-musl` | ubuntu-24.04-arm | 原生编译，不用 QEMU |
| `aarch64-apple-darwin` | macos-15 | 未做苹果公证，首次打开需手动放行 |
| `x86_64-pc-windows-msvc` | windows-2025 | 未签名，SmartScreen 会提示 |
| 容器镜像 amd64、arm64 | ubuntu | 只复制上面的二进制，非 root 用户，推送到 GHCR |

每个产物附 SHA-256 和 `actions/attest` 来源证明。来源证明在免费账号上只支持公开仓库。

## 7. 固定的版本

| Action | 版本 | commit |
|---|---|---|
| actions/checkout | v7.0.1 | `3d3c42e5aac5ba805825da76410c181273ba90b1` |
| actions/cache | v6.1.0 | `55cc8345863c7cc4c66a329aec7e433d2d1c52a9` |
| actions/upload-artifact | v7.0.2 | `cf430e030ddbb5b0abf93d22962f4752f3646cd9` |
| actions/download-artifact | v8.0.2 | `9000827ccba6bdab643e8b6fd33ac0654aef8333` |
| actions/attest | v4.2.2 | `1e69f48acb82d1966a394da916b4c1698aa569d6` |
| actions/setup-node | v7.2.0 | `8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce` |
| actions/dependency-review-action | v5.0.1 | `bbc44d14a204704ccc493733616cd1e93a0321ec` |
| Swatinem/rust-cache | v2.9.3 | `d1527c8f67ef9af357290475d4af4b0fab8f12e0` |
| taiki-e/install-action | v2.91.10 | `fa9a24974447b01f323a039fb99616ba813a2037` |
| pnpm/action-setup | v6.1.1 | `73e46992e05b19abd31f2f3c20e0e7370d762115` |
| docker/setup-buildx-action | v4.4.1 | `f87e5991a6d7451dcb8d9637bfbc97413f497069` |
| docker/login-action | v4.8.0 | `8aa5831fb8d48d8f76594c7ddde61ae58019f550` |
| docker/build-push-action | v7.4.0 | `c3c9e263c25d99ce0380d002d59b67737d91b0dc` |
| EmbarkStudios/cargo-deny-action | v2.1.5 | `bb119f768ea239e765aeaef5769558d4f21213aa` |
| zizmorcore/zizmor-action | v0.9.2 | `1b4550e929643b8b26a62303c6bd64814271a4f1` |

工具链：Rust 1.101.0，写在 `rust-toolchain.toml`。主要库的版本：axum 0.8.9、tokio 1.55.0、reqwest 0.13.5、rustls 0.23.49、rusqlite 0.44.0、toml_edit 0.25.22、zstd 0.14.6、serde_json 1.0.157、arc-swap 1.9.5、chacha20poly1305 0.11.0。

## 8. 还没验证的平台行为

- 由 `workflow_dispatch` 触发的 CI 结果，能否满足分支保护里的必需检查。
- GitHub 登录令牌没有 `workflow` 权限。通过 SSH 推送工作流文件应该不受影响，PR 01 会验证。
- reqwest 默认的 TLS 库 aws-lc-rs 能否在 musl 上顺利构建。不行就换 ring。
- 在 CI 里运行真实的 `claude` 和 `codex` 命令行，接到网关和 mock 上。这能抓住协议不兼容，但不确定它们能否在没有登录的情况下完整跑通。
