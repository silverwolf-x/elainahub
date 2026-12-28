# D：构建方案与最快写入路径

> **与最终方案的关系。** 统一构建配置、头字典存储和成批写入被采纳。mimalloc 是否使用由 G1 实测决定。各仓库的 commit 见 [README.md](README.md)。文中 `tmp/` 下的脚本、数据库和克隆只留在本机，不在仓库里。文中 `PLAN.md` 和架构文档的行号指第一版规划。


日期 2026-12-27。只读源码，没有做任何 Rust 构建。标记：自报 = 对方自己的数字；推断 = 我的推理；实测 = 本机 Node 跑出。

提交号：nsh e89cf5f，cargo-huacnlee 50f8038，codex-proxy-rs（下称 codex）f292d40，aisix b2a819c，respan 1bfda57，agentgateway（agw）86fef7a，pansy 2c32011，gpt-load d100660，GoModel 51e11f6，CLIProxyAPI（CPA）41c5a70。路径都相对 tmp/ref/。

## 0. 应改计划的地方

1. **架构第 12 节不能把头放进 `attempt ... WITHOUT ROWID`。** 实测约 2.1 KB 的 JSON 头占到 4,820 B/请求，每行独占一个溢出页。
2. 头用“字典集合 + 易变值数组”。实测 570 B/请求（含请求行和 2 个索引）。
3. 写线程不必“最多等 1 秒”。改为取到一条就把队列里现有的一起提交，上限 256。
4. 队列要加字节预算，不能只限条数。
5. 插件 DLL 用 fat LTO（原计划 thin）。主程序后来改成由 rust-lld 在链接时优化，见 [ci.md](../ci.md)。`panic = "unwind"`。
6. musl 默认分配器要换。mimalloc 与 25 MiB 空闲内存线可能冲突，G1 必须测。

## 第一部分：构建

### 1.1 NSH 的“编译好”是什么

| 做法 | 证据 | 对我们 |
|---|---|---|
| release：opt 3、fat LTO、cgu=1 | nsh/Cargo.toml:684-687 | 采用 |
| 冷代码按包设 `opt-level="s"`，热路径保持 3 | nsh/Cargo.toml:750 起；注释在其上方 | G1 量过体积和延迟后再用 |
| 预编译 runner 加 link kit。打包时只链接应用用到的部件，不需要装 Rust | nsh/crates/nsh-cli/src/runner_link.rs:1-22 | 不适用。靠链接器门控符号实现，复杂。我们用 Cargo feature |
| 每次改动记录体积前后值 | nsh/docs/dev/performance.md:466-485（自报：14.0→12.31 MB，该批改动含非 profile 项） | 采用（CI 门禁） |
| CI 关增量和 dev 调试信息 | nsh/.github/workflows/windows.yml:63-64 | 采用 |
| 依赖缓存只由 main 保存 | nsh/.github/actions/cargo/action.yml:101-131 | 采用 |
| `[profile.web]` 用 z、strip、abort | nsh/Cargo.toml:853 起 | 不适用（浏览器下载的 wasm） |
| 自建 runner 与回退 | nsh/.github/actions/runners/action.yml | 不适用 |

推断：用户听到的“编译很好”多半指 link kit。它解决的是“应用开发者不装工具链也能打包”。网关没有这个需求。

不要照抄它的 CI 结构。最近 100 个成功运行里，各 PR 工作流的墙钟中位数是 134 到 202 分钟（`gh api`，含排队，样本多为 1 到 26）。抽查单个 job 最长 55.5 分钟。

**huacnlee/cargo**
- 改了什么：固定的共享构建目录、跨 worktree 复用、自动回收、dev 依赖不带调试信息（cargo-huacnlee/README.md 的 “What changes”）。
- 为什么：多 worktree、多 agent 的机器磁盘爆满。自报 5 个 worktree 从 8.5 分钟、33.6 GB 降到 1.6 分钟、5.1 GB。
- NSH 在 CI 里用它：action.yml:43-80，`curl | sh` 安装固定版本。
- 对 GitHub Actions：托管 runner 每次是新机器、单一检出，主要卖点用不上（推断）。README 没给 CI 数字。
- **不采用。** 多一个供应链入口和一个分叉的构建工具。

### 1.2 六个仓库对比

| 仓库 | release profile | 分配器 | Linux 目标与工具 | 缓存 |
|---|---|---|---|---|
| nsh | fat, cgu1 | 系统 | gnu 原生；Windows 另有 gnullvm + rust-lld | actions/cache，main 保存 |
| codex | thin, cgu1, strip symbols, **abort**（backend/Cargo.toml:58-63） | 未见自定义 | gnu 原生；Docker 版在 rust 镜像里构建（.github/actions/build-binary）；Windows `crt-static`（:32） | rust-cache |
| aisix | fat, cgu1, strip debuginfo（Cargo.toml:294-300）；稳定 tag 做 PGO（scripts/build-image-binary.sh） | jemalloc，仅 linux-gnu（crates/aisix-server/src/main.rs:19-29） | gnu 原生 | rust-cache，main 保存 |
| respan | thin, cgu1（Cargo.toml:107-109） | 未见 | gnu 原生，arm 用原生 runner | rust-cache |
| agw | fat, cgu1（Cargo.toml:328-330） | Linux jemalloc；arm64 musl 用 mimalloc（agentgateway-app/src/lib.rs） | **musl** 原生 + musl-tools（release.yml:399-440） | 自定义缓存，main 保存 |
| pansy | 根和 desktop 的 Cargo.toml 未见 profile 段 | 未见 | 用 NSH CLI 打包，原生 runner | rust-cache |

六个仓库的 .github 里没搜到 sccache、mold、cross、cargo-zigbuild。链接器特例只有 agw 的 Windows 测试用 lld-link（pull_request.yml:33）。

**发布体积**（`gh api releases`，最新带附件的版本，MB = 10^6 字节）

| 项目 | Linux x64 | macOS arm64 | Windows x64 | 形式 |
|---|---:|---:|---:|---|
| respan v0.4.0 | 10.7 | 9.8 | 10.5 | 压缩包 |
| codex v3.70.0-rc.3 | 31.2 | 25.3 | 27.4 | 压缩包 |
| agw v1.9.0-alpha.1 | 104.0 | 97.4 | 116.0 | 裸二进制 |
| nsh v0.11.1 CLI | 127.6 | 114.5 | 143.7 | 压缩包，含整个工具链 |
| pansy 0.1.7 | 41.1 | 38.4 | 36.9 | 桌面应用 |
| aisix | 无发布附件，只有镜像 | | | |

压缩包与裸二进制不能直接比。

**CI 实测**（抽一次成功运行，按 jobs API 的起止时间算）

| 项目 | PR/主线检查 | 发布或镜像 | 构建步骤 |
|---|---|---|---|
| respan | 100 次中位 4.1 分 | 44.8 job 分钟 | Linux 2.9，mac arm 6.1，Win 6.8 |
| codex | 中位 9 到 11 分 | 92.2 job 分钟 | Linux x64 7.5，mac arm 8.7，Win 12.3 |
| aisix | 中位 8.8 分，19 job 合计 62.5 | 镜像 35.6 job 分钟 | 5.8 到 7.8 |
| agw | 中位 12.8 分 | 151.7 job 分钟 | musl x64 12.0，musl arm 22.9，mac 42.3，Win 26.8 |
| pansy | 无 PR 检查 | 84.2 job 分钟 | 8.7 到 20.9 |

公开仓库用标准托管 runner 免费（https://docs.github.com/en/actions/reference/runners/github-hosted-runners ）。x64/arm Linux 和 Windows 为 4 vCPU 16 GB，macOS arm 为 3 核 7 GB。

### 1.3 推荐的唯一 profile 组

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
opt-level = 1          # 先例 agentgateway/Cargo.toml
```

- 不设第二个 release profile。main 和 tag 用同一份，这样 main 上量的就是发出去的。
- fat 比 thin 的好处只有 aisix 自报（Cargo.toml:295-297）。代价是链接时间。G1 同时量 thin；p99 和体积无差就退回 thin。
- 按包 `opt-level` 暂不写。`panic`、`lto` 不能按包覆盖（cargo 文档 profiles）。
- 不做 PGO。以后有稳定压测集再考虑（aisix 的做法是失败即中止）。
- `strip` 后 panic 仍带源码位置，回溯没有函数名（推断）。

### 1.4 panic：决定用 unwind

- abort 下一个请求里的 panic 会杀掉整个进程，所有在途流一起断。
- `catch_unwind` 抓不到 abort（https://doc.rust-lang.org/std/panic/fn.catch_unwind.html ）。
- codex 设了 abort，又在 gateway-host/src/workers.rs:530、562 用 `catch_unwind`。推断：发布版里这层隔离无效。
- 做法：HTTP 层放 `CatchPanicLayer` 返回 500（响应头已发出时只能断流，推断）。每个功能钩子外包一层 catch，出错就停用该功能并计数，逐个隔离的写法参考 respan/crates/core/src/lifecycle.rs:90-94，停用是我们自己加的。写线程 panic 要重启并计数。
- 代价：展开表增大体积，数值未测。

### 1.5 目标、分配器、链接器

| 产物 | runner | 工具 |
|---|---|---|
| x86_64-unknown-linux-musl | ubuntu-24.04 | cargo + musl-tools |
| aarch64-unknown-linux-musl | ubuntu-24.04-arm | 同上，原生 |
| aarch64-apple-darwin | macos-15 | 原生 |
| x86_64-pc-windows-msvc | windows-2025 | 原生，`crt-static` |
| 容器 amd64/arm64 | ubuntu | 只复制上面的二进制进 scratch/distroless-static |

- 不用 cross、zigbuild、mold。原生 runner 都有。
- x86_64 gnu 从 1.90 起默认 rust-lld。官方公告没提 musl（https://blog.rust-lang.org/2025/09/01/rust-lld-on-1.90.0-stable ）。
- 未验证：reqwest 0.13 默认 TLS 提供者（aws-lc-rs）在 musl 上的构建依赖。G1 试；麻烦就改 ring。

**分配器：musl 用 mimalloc，其他用系统默认。**
- 一篇第三方测试（自报，M1 Docker，https://dev.to/slima4/rust-musl-vs-glibc-my-binary-was-slower-on-4-cores-than-on-2-1ok ）：纯分配微基准 2 线程 musl 3.3、mimalloc 146、jemalloc 173 百万次/秒；服务吞吐 2 核 16k 对 42k。
- 同一测试的空闲内存 33 对 60 MiB。另一测试里 mimalloc v3 内存很高（自报）。
- arm64 musl 上 jemalloc 构建失败（agw release.yml:412，指向 tikv/jemallocator#146）。所以不选 jemalloc。
- G1 门槛：空闲 RSS 超 25 MiB 或突发后超 40 MiB，就改回系统分配器，前提是 p99 仍达标。mimalloc 版本本次未定。

### 1.6 CI 设计与开发反馈

PR（只 Linux x64 gnu，dev profile，`CARGO_INCREMENTAL=0`）：

| job | 内容 |
|---|---|
| check | `cargo check --locked --all-targets`，另查 `--no-default-features` |
| lint | fmt、clippy、依赖方向 |
| test | nextest，含 mock 上游 e2e 和确定性门禁（3.5 节） |

- 三个 job 并行，check 最先报错。
- 同一分支旧运行自动取消。缓存只由 main 保存，PR 只恢复。
- 缓存只缓依赖（rust-cache 默认）。小 crate 能并行编译。
- main：release musl x64，跑 e2e、体积门禁。tag：四个目标加镜像。夜间：性能和每个 feature 单独开关的编译矩阵。
- 耗时目标 PR 6 分钟以内。依据是 respan 4.1、codex 9 到 11 分钟；我们能否达到未验证。

## 第二部分：写入路径

### 2.1 实测

机器：16 线程笔记本 CPU，32 GB 内存，Windows 11，NVMe 固态盘，开测前 CPU 1% 到 6%。Node 26.14.0，SQLite 3.54.1，磁盘文件，WAL，cache 4 MB。每项 5 次，各配置交替。**Rust、Linux 上数字会不同。** 头是我自编的 Claude/Codex 头集（每向 21 到 26 个，两向 JSON 约 2,130 B），不是抓包。每“请求” = 1 条 request 行 + 1 条 attempt 行。脚本 tmp/bench/logbench.mjs，原始输出 tmp/bench/results.txt。脚本核对了行数。

**提交批量**（字典方案，请求/秒，中位 [最小-最大]）

| synchronous | 1 | 16 | 64 | 256 |
|---|---|---|---|---|
| OFF | 33.8k [24.9-35.5] | 75.9k [58.1-82.7] | 81.2k [72.4-93.6] | 75.6k [67.2-99.5] |
| NORMAL | 14.7k [12.0-15.4] | 52.2k [37.2-54.0] | 72.2k [51.1-74.7] | 88.8k [59.1-92.0] |
| FULL | 491 [490-492] | 7.6k [7.5-7.6] | 27.0k [16.4-27.0] | 48.3k [38.2-53.8] |

- 限制因素：FULL 是 fsync。提交 p50 约 2.0 ms，批 1 就是 1/2 ms ≈ 500，CPU/墙钟只有 0.17。
- NORMAL/OFF 批量 16 以上，CPU/墙钟 0.76 到 1.06，单核 CPU 限制。
- NORMAL 批 1 提交 p50 0.027 ms。批 1 只跑 2,000 行。
- NORMAL 下 64 与 256 范围重叠，不下结论。

**头存储**（NORMAL，批 64，4 万请求）

| 方案 | B/请求 | 请求/秒 | 说明 |
|---|---:|---|---|
| 不存头 | 159 | 149k [143-164] | 基线 |
| JSON 文本，WITHOUT ROWID | 4,820 | 18.0k [14.7-19.3] | 计划现状的写法 |
| JSON 文本，rowid 表 | 4,265 | 22.9k [19.9-24.0] | 仍是一页一行 |
| 字典，稳定对 + 易变对 | 993 | 40.2k [35.2-46.4] | |
| **字典，模板 + 易变值数组** | **570** | 45.8k [44.5-68.7] | 推荐，保留头顺序 |
| 字典，整组哈希 | 2,966 | 9.6k [7.7-12.3] | 8 万个集合，去重全失效 |
| 逐行 zstd | 4,816 | 4.5k | 1,039 B 刚过溢出阈值 |
| 逐行 zstd + 8.5 KB 样本字典 | 378 | 4.1k | |

- 页分析（tmp/bench/explain.mjs，dbstat）：WITHOUT ROWID 有 40,000 个溢出页对 40,000 行，每页空 2,433 B。rowid 表 40,000 叶页对 40,000 行。
- zstd 两行的**速率无效**。单独循环每次只要 17 到 26 µs，放进插入循环却约 230 µs/请求，CPU/墙钟 1.8 到 2.0，提交 p99 约 0.5 s。推断是 Node 原生缓冲和 GC。只用它的体积。
- 推荐方案的限制因素：单核 CPU。CPU profile 里编码、哈希、GC 合计过半，其余主要是语句执行。Rust 上比例会变，未验证。
- 字典两种写法的速率范围重叠，只能说体积更小。
- 按每天 1,000 请求：570 B 约 208 MB/年，4,820 B 约 1.76 GB/年（计算）。
- zstd 字典再省约 190 B/请求。要管理字典版本，不值得。

**索引**（模板方案，10 万请求）

| 二级索引数 | 请求/秒 | B/请求 |
|---|---|---:|
| 0 | 67.4k [51.5-83.3] | 534 |
| 2（计划现状） | 71.4k [46.4-71.6] | 571 |
| 4 | 45.8k [33.8-48.5] | 634 |

0 和 2 无可测差异。4 个明显变慢。保留 2 个。

**多行 insert**（256 行/事务）：每句 1、16、64 行为 484k、511k、485k 行/秒，范围互相接近。没有值得做的收益，用预编译单行。

**写入时读最新 50 条**（预装 10 万行，独立只读连接）

| 写入 | p50 ms | p99 ms | 最大 ms |
|---|---:|---:|---:|
| 空闲 | 0.122 | 0.35 | 0.8 |
| 100 请求/秒 | 0.135 | 0.29 | 16.2 |
| 2,000 请求/秒 | 0.126 | 0.28 | 15.4 |
| 全速（约 78k/秒） | 0.115 | 0.25 | 1.2 |

WAL 下写入不拖慢这个主键倒序查询。查询没有 join 头表。

### 2.2 别人怎么写

| 项目 | 队列 | 批 | 满了 | 存储 |
|---|---|---|---|---|
| gpt-load | 4096（internal/requestlog/service.go:22） | 500 或 1 s（:23-24；worker.go:807-838） | 丢并计数（service.go:252-258） | SQLite WAL；未见设 synchronous（storage/sqlite.go:155-162），推断为默认 FULL |
| GoModel | 1000（config/config.go:210） | 100 或 5 s（requestlog/constants.go:15；logger.go:170-200） | 丢并告警（logger.go:80-88） | 头是 TEXT 列；WAL+NORMAL（storage/sqlite.go:105） |
| codex | 4096 条且 64 MiB（gateway-store/src/postgres/execution_buffer.rs:21-24） | 逐条写（:604 起），多 lane | 丢并计数（:259-261） | PostgreSQL |
| aisix | 事件 16,384（aisix-server/src/telemetry.rs:93）；日志行 32,768（aisix-obs/src/log_writer.rs:56） | 100（telemetry.rs:55） | 丢新的并计数 | 上报控制面，专用线程写日志 |
| CPA | 每流 100 个分块（internal/logging/request_logger_writer.go:236） | 逐块拷贝追加临时文件（request_logger_streaming.go:270-280） | **静默丢分块**（:101-104；api/middleware/response_writer.go:119-121） | 文件 |

CPA 的静默丢弃正是我们要禁止的：日志缺块却没人知道。

### 2.3 设计

**通道。** `std::sync::mpsc::sync_channel` 或 crossbeam 有界通道。一个专用 OS 线程持有唯一写连接。
- 上限 2,048 条且 8 MiB，先到为准（数值是提议，未测）。
- 其中 1/4 预留给失败记录（参考 codex :72-100、:259）。
- 只用 `try_send`。满了丢弃、计数、界面显示。绝不阻塞请求。
- 写失败重试 3 次；整批仍失败就逐条重试，隔离坏记录（GoModel store_sql.go:339-370）。错误进日志和计数器，不吞。
- 关闭时限时 2 秒排空，没写完的报数（codex :26、:646 起）。

**批规则。** 阻塞取 1 条，再 `try_recv` 到 256 条或队空，立即提交。不设定时器。低负载时批 1，NORMAL 下 0.027 ms；高负载自然变大。

**同步级别。** `synchronous=NORMAL`。断电可能丢最后几个事务，日志可接受。FULL 批 1 只有 491/秒。

**DDL**（tmp/bench/ddl.sql 已在内存库执行，级联和孤儿回收通过）

```sql
CREATE TABLE header_set(
  id   INTEGER PRIMARY KEY,
  hash BLOB NOT NULL UNIQUE,      -- 模板的 128 位哈希
  data TEXT NOT NULL CHECK (json_valid(data)) -- [[名,值或null],...] 保序
);
CREATE TABLE attempt_header(        -- 故意是 rowid 表
  request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE,
  seq        INTEGER NOT NULL,
  req_set    INTEGER NOT NULL REFERENCES header_set(id),
  req_var    TEXT NOT NULL,         -- 只有易变值的数组
  res_set    INTEGER REFERENCES header_set(id),
  res_var    TEXT,
  PRIMARY KEY (request_id, seq)
);
-- 保留任务里回收
DELETE FROM header_set WHERE id NOT IN (SELECT req_set FROM attempt_header
  UNION SELECT res_set FROM attempt_header WHERE res_set IS NOT NULL);
```

- 易变名单放在一处：`date`、`content-length`、各种 request-id、`cf-ray`、`traceparent`、会话 id、`*-remaining/-reset/-utilization/-used-percent/-after-seconds`、耗时头。
- **风险：** 漏掉一个易变头，去重就失效（上表 2,966 B）。对策：统计新集合速率；超阈值时告警。
- 写线程缓存哈希到 id（1,024 项）。回收后清缓存。
- 客户端 IP、URL 查询串不进头表。

**入队前脱敏。** 类型 `RedactedHeaders` 只有一个构造函数，日志端口只收它。
- 按名匹配，整值换成 `[redacted]`，不留首尾字符。
- 规则取 GoModel/internal/requestlog/header_redaction.go:1-60 的宽匹配：以 key、auth、token 结尾，或含 authorization、api-key、secret、password、signature、jwt；保留幂等键等例外。
- 另加 cookie、set-cookie、chatgpt-account-id、x-elaina-key。查询串里的凭据也删（aisix-obs/src/genai.rs:77）。
- CPA 的掩码保留首尾 4 位，2 字符以内原样返回（internal/util/provider.go:191-200）。不学。

**流式转发规则**（缓冲数值未测）
1. 上游给的 `Bytes` 直接转发，不复制内容。
2. 只做 SSE 分帧。只有事件名是用量、错误、结束时才解析 JSON。
3. 每块立即下发，不设定时刷新；客户端连接开 TCP_NODELAY；SSE 不压缩。
4. 分帧缓冲只存跨块的半行。初始 8 KiB，单事件上限 4 MiB，超限只停止扫描用量并计数，字节照转。
5. 每个尝试结束发一条记录。没有逐块写库。
6. 客户端中途断开，用 Drop 守卫补记录（aisix-obs/src/access_log.rs:24-55）。
7. 正文只在要存时才保留，按上限截断并标记。

复杂度：转发每块 O(块长) 时间、O(半行) 空间；记录每请求 O(头字节) 时间和空间；队列空间有界。

### 2.4 CI 门禁指标

| 时机 | 指标 | 线 |
|---|---|---|
| PR | 直通 1 KB 请求的分配次数 | 不高于基线 |
| PR | 稳态每个 SSE 块的分配 | 0 |
| PR | 固定样本写 1,000 请求的库大小 | ≤ 800 B/请求 |
| PR | 同一样本的 header_set 行数 | 恒定（本实验为 4） |
| PR | 写线程卡住时请求仍完成，丢弃计数 > 0 | 必须 |
| main | musl x64 体积 | 12 理想，20 失败 |
| 夜间 | 附加 p50/p99、首事件 p99、空闲与突发后 RSS | 架构第 18 节 |
| 夜间 | 写入请求/秒、最新 50 条 p99、丢弃数 | ≥ 5,000；≤ 20 ms；0 |

只有前两类确定性指标拦 PR。写入流程的 e2e 测试属于“静默且代价大”，只留一个。

## 第三部分：解耦

| 建议 | 唯一归属 | 接口 | 改或删时不动 |
|---|---|---|---|
| profile、链接、CI | 根 Cargo.toml 与 .github/ | 无代码接口 | 所有 crate |
| 分配器 | apps/elainahub/src/alloc.rs | feature `mimalloc` | 所有库 crate |
| panic 隔离 | elaina-relay（钩子边界） | 钩子调用包装，返回“已停用” | 各功能 crate |
| 脱敏 | elaina-contract（强制项，不可关） | `RedactedHeaders::from(&HeaderMap)` | 转发、存储 |
| 队列、批、排空 | elaina-telemetry | `trait Recorder { fn try_record(&self, Record) -> Accepted }` | relay 只认端口 |
| 头字典 | elaina-f-headers | 写线程内 `trait RecordExt { migrate, write(tx), sweep(tx) }` | request 表、转发路径 |
| 流式规则与分帧 | elaina-wire | `fn feed(&mut self, &Bytes) -> events` | 存储、路由 |
| 指标门禁 | tools/bench、xtask | 读二进制和 mock | 产品代码 |

与现架构的差别：第 2 节否决了“插件流水线”。这里是少数固定钩子点，不是任意链。需要在架构文档里写清。

## 第四部分：功能提取表

钩子用统一名字。“无”表示构建期或记录模块内部技术，不该单独开关。
许可：nsh、codex、aisix、agw 为 Apache-2.0；respan 为 MIT/Apache；GoModel、gpt-load、CPA 为 MIT。都允许移植并保留声明。仍建议按行为重写；下表“可移植”仅指许可允许（只看了 LICENSE 文件头，未做法律审查）。
“关闭时不变”中：编译移除是零开销；运行时关闭是装配时不注册，热路径只剩一次空列表判断。

| 功能 | 好在哪（机制） | 来源 path:line @提交 | 许可处理 | 我方模块 | 钩子 | 热路径代价 | 关闭时不变 |
|---|---|---|---|---|---|---|---|
| 有界非阻塞记录队列 | 慢盘只丢记录，不拖请求，丢多少可见 | aisix-obs/src/log_writer.rs:56-110 @b2a819c；GoModel requestlog/logger.go:60-88 @51e11f6 | 可移植 | elaina-telemetry | after completion | 一次移动加 try_send | 转发字节与时序 |
| 字节预算 + 失败记录预留 | 大记录撑不爆内存；出事时记录最不容易丢 | codex …/execution_buffer.rs:21-24,72-100,259 @f292d40 | 可移植 | elaina-telemetry | 无 | 两次原子操作 | 端口签名 |
| 按量成批 | 一次提交摊多行 | gpt-load requestlog/worker.go:807-838 @d100660 | 可移植 | elaina-telemetry | 无 | 0（写线程） | 请求线程 |
| 失败批逐条重试 | 一条坏记录不拖垮整批 | GoModel requestlog/store_sql.go:339-370 @51e11f6 | 可移植 | elaina-telemetry | 无 | 0 | 正常路径 |
| 限时排空 | 退出不挂死，未写数量可见 | codex …/execution_buffer.rs:26,646-690 @f292d40 | 可移植 | elaina-telemetry | 无 | 0 | 请求路径 |
| 宽匹配脱敏 | 宁可多删，未知密钥头也拦住 | GoModel requestlog/header_redaction.go:1-60 @51e11f6 | 可移植 | elaina-contract | attempt end | 每头一次名字匹配 | 强制项，不可关 |
| 查询串脱敏 | 密钥也常在 URL 里 | aisix-obs/src/genai.rs:77 @b2a819c | 可移植 | elaina-contract | inbound scanned | 有查询串才做 | 同上 |
| 中断也有记录 | 流被丢弃时由 Drop 补记，不漏取消请求 | aisix-obs/src/access_log.rs:24-55 @b2a819c | 可移植 | elaina-relay | after completion | 一个守卫对象 | 记录关闭时为空操作 |
| 头字典去重 | 稳定部分只存一次，体积 4,820→570 B | 本次实测设计，无外部来源 | 自研 | elaina-f-headers | attempt end | 请求线程只搬头；编码在写线程 | request/attempt 表、日志页其余部分 |
| 钩子 panic 隔离 | 插件出错只停插件 | respan crates/core/src/lifecycle.rs:90-94 @1bfda57（只有隔离，停用是自研） | 可移植 | elaina-relay | 全部钩子 | 不 panic 时近似 0 | 其他钩子 |
| 失败正文落盘（非逐块丢） | 大响应不占内存 | CPA internal/logging/request_logger_streaming.go:86-105,270-280 @41c5a70 | 只按行为重写，改掉静默丢 | elaina-f-bodies | event tap, attempt end | 开启时每块一次 Bytes 克隆 | 转发流 |
| 堆统计与画像 | 线上查内存问题 | aisix-server/src/main.rs:19-60 @b2a819c | 按行为 | elaina-f-diag（与 jemalloc 绑定，先不做） | 无 | 采样开销未测 | 默认构建 |
| 冷代码按体积优化 | 二进制变小，热路径不动 | nsh/Cargo.toml:750 起 @e89cf5f | 只取做法 | 根 Cargo.toml | 无 | 冷代码变慢 | 源码 |

检测降智、路由、额度类功能不在本任务范围，未提取。

## 没证明的

- 没有编译任何 Rust。体积、编译时间、内存、延迟全部未验证。
- fat LTO 对本项目的收益、mimalloc 的 RSS、aws-lc-rs 在 musl 上能否顺利构建，都要等 G1。
- 写入数字只是 Node 在 Windows 上的。头集是自编的。没测大于 10 万行的库、长期保留删除、磁盘满、多尝试请求。
- 孤儿回收在大库上的耗时没测。
- CI 时间多为单次抽样。nsh 墙钟含排队。
- 别人的队列行为来自读代码，没有运行。

未增删任何项目测试。脚本和结果按要求保留在 tmp/bench/（logbench.mjs、explain.mjs、prof.mjs、profrun.mjs、ddl.sql、ddlcheck.mjs、results.txt、db/、prof-dictpos/）。
