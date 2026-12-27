# 06 性能、安全、合规、许可证与 CI

> **与最终方案的关系。** 安全、合规和 CI 结论被采纳。**语言结论没有采纳**：本报告推荐 Go，总体规划选 Rust，理由见 [PLAN.md](../../PLAN.md)。第 4 节里 ChatGPT 登录一行也已更新：OpenAI 官方文档允许 Codex 带自己的登录经网关访问 OpenAI 自家推理。 各仓库的 commit 见 [README.md](README.md)。

核对日期 2026-12-27。源码路径均相对 各仓库根目录。只读调研，没有构建、安装或运行任何参考仓库。

**标注约定**：〔自报〕项目自己公布的数字；〔参赛者自测〕测试方本身是被测产品之一；〔二手〕只看到搜索摘要或转述；〔推断〕我的判断；〔未验证〕没有拿到证据。未标注的来自一手源码、官方页面或 `gh api` 输出。

## 0. 结论先行
| # | 结论 | 依据 |
|---|---|---|
| 1 | 选 **Go 1.27**。Rust 运行时确实更省，但差距约 0.1–0.3 ms 和十几到四十 MiB，单用户很难感知 | §1.1、§1.4 |
| 2 | 真正吃内存的是请求体生命周期和缓冲上限，Go 与 Rust 网关都因此 OOM 过 | §1.3 |
| 3 | 禁止本地构建时，每个编译错误要付一次 CI 往返。Go 的 CI 总耗时明显更低 | §1.5 |
| 4 | 供应链是头号风险。LiteLLM 在 2026 年两次被投毒，第一次的入口是 CI 里的 Trivy | §3.1 |
| 5 | 三家厂商都禁止用订阅 OAuth 做通用代理。Claude 只有一条有文档的路：未修改的 Claude Code 设 `ANTHROPIC_BASE_URL`，网关只透传 | §4 |
| 6 | MIT 和 Apache-2.0 可复制。sub2api（LGPL）与 gproxy（AGPL）只读思路，不抄代码 | §5 |
| 7 | 公开仓库更合适：标准 runner 免费，且可用 artifact attestations | §6.2 |

## 1. 语言选择
### 1.1 横向数据：onthebench.ai〔参赛者自测〕
测试方是 Busbar 团队，Busbar 自己也在榜。方法：AWS m7g.4xlarge，网关绑 4 核，每个网关独占一台，上游为 mock，原始 JSON 公开在 github.com/GetBusbar/benchmarking 的 `results/snapshots`，最近快照 2026-12-26。页面：onthebench.ai 的 `/gateways/performance`、`/gateways/memory`、`/gateways/streaming`。

| 网关 | 语言 | 附加 p50/p99 µs | CPU µs/req | 最大 req/s | 空闲 RSS MiB | 稳态 RSS MiB | 附加首事件 p50/p99 µs |
|---|---|---|---|---|---|---|---|
| Busbar | Rust | 81 / 91 | 71 | 61,336 | 7.4 | 21.5 | 158 / 231 |
| AISIX | Rust | 151 / 181 | 152 | 32,457 | 33.8 | 68.4 | 288 / 424 |
| agentgateway | Rust | 228 / 267 | 210 | 19,987 | 35.8 | 56.5 | 335 / 575 |
| GoModel 0.2.15 | Go | 347 / 493 | 446 | 7,535 | 47.7 | 89.4 | 478 / 621 |
| Bifrost | Go | 603 / 958 | 902 | 4,540 | 166.6 | 1,037.9（每分钟涨 59.9） | 781 / 846 |
| Kong | 见页面 | 214 / 408 | 225 | 22,208 | 406.2 | 617.5 | 105,866 / 106,308 |
| APISIX | 见页面 | 175 / 340 | 185 | 31,837 | 196.6 | 233.6 | 10,577 / 11,106 |
| Higress | 见页面 | 696 / 907 | 691 | 6,545 | 1,162.8 | 1,152.6 | 865 / 1,154 |
| Portkey | TS / Node | 1,081 / 3,422 | 1,490 | 914 | 125.1 | 243.8 | 27,333 / 28,646 |
| LiteLLM | Python | 16,185 / 18,220 | 17,100 | 63 | 841.6 | 892.8 | 18,310 / 19,781 |

读法：
- 同为 Go，GoModel 与 Bifrost 的空闲内存差 3.5 倍，稳态差 11.6 倍。实现方式的影响不小于语言。
- Kong、APISIX 的普通请求很快，首事件却慢 10–106 ms。只测非流式会漏掉 AI 网关最重要的指标。
- 多数网关的事件间隔附加值约为 0。

### 1.2 厂商自报与第三方数据
| 来源 | 数字 | 方法与缺陷 |
|---|---|---|
| `bifrost/README.md:232-240` | 11 µs @ 5k RPS（t3.xlarge） | 〔自报〕`bifrost/docs/benchmarking/t3.xl.mdx:52` 注明不含 JSON 编码与 HTTP 调用。官方 benchmark 文档同时列出响应解析 2.11–11.3 ms、峰值内存 1,312–3,340 MB。不能当端到端开销 |
| `respan-gateway/README.md:298-302` | 附加 p50 0.07 ms，56,734 req/s，31 MB | 〔自报〕README 没写方法 |
| `gproxy/README.md` 约 250–280 行 | 1 连接 p50 0.34 / p99 0.50 ms；28,303 rps；开元数据日志后 7,765 rps | 〔自报〕Ryzen 7 8745H，loopback mock，oha 1.16.0。价值在于显示**同步写日志很贵** |
| enterpilot.io 2026-06 博文 | GoModel 1.8/6.9 ms、37 MB、冷启动 0.56 s；Bifrost 2.5/18.3 ms、143 MB、7.1 s；Portkey 9.7/30.5 ms、112 MB；LiteLLM 30.6/39.3 ms、2.3 GB、25.5 s | 〔自报〕GoModel 作者自测，8,000 请求，并发 10，两轮 |
| `olla/readme.md:61` | 内存 < 50 MB | 〔自报〕 |
| computingforgeeks.com | Bifrost p50 约 2.4 ms、空闲 128 MB；LiteLLM 30–55 ms、541 MB | 〔二手〕页面被 Cloudflare 拦截，只读到摘要 |

不同测试之间不可横比。GoModel 在 onthebench 是 347 µs，在自家博文是 1.8 ms，差异来自方法。

可复用的方法：`aisix/bench/onthebench/README.md`（绑核、测量台底噪、25 s 窗口、至少 4 次重复、压测后 RSS 回落曲线）。

### 1.3 单用户网关真正的瓶颈
| 排序 | 瓶颈 | 证据 | 对策 |
|---|---|---|---|
| 1 | 上游 TTFT 与网络往返，量级远大于网关开销 | 〔推断〕没有测真实上游 | 复用连接、快速故障转移 |
| 2 | 冷连接的 DNS、TCP、TLS 握手。单用户流量稀疏，空闲连接容易过期 | 〔推断〕GoModel 空闲超时 90 s | HTTP/2 + ping，可选预热 |
| 3 | 大请求体的反复解析与拷贝 | 见下表 | 单次扫描，局部拼接 |
| 4 | 请求体在整个流期间不释放 | CLIProxyAPI #9194、#9243 | 首字节后释放，必要时才留副本 |
| 5 | 流式缓冲与 flush 时机 | §1.1 中 Kong、Portkey | 每次读后立即 flush |

**JSON 成本**〔自报〕（`sub2api/docs/moego-json-batching.md:74-136`，Go 1.27.3，单核 Xeon Skylake）：

| 操作 | 逐次 sjson 或完整解码 | 批量或预检 |
|---|---|---|
| 1 MiB，6 处修改 | 3.816 ms / 6.34 MB 分配 | 0.756 ms / 1.06 MB |
| 8 MiB，6 处修改 | 23.2 ms / 50.4 MB | 5.35 ms / 8.4 MB |
| 4 MiB 完整解码与预检 | 38 ms / 28.7 MB | 8–14 ms / 约 10 B |

Claude Code 与 Codex 的长上下文请求常带大包体〔推断〕。1 MiB 时，做法之差约 3 ms，是上表 GoModel 与三个 Rust 网关路由开销之差（0.12–0.27 ms）的 11 倍以上。

**内存事故**（GitHub issues 与 advisories）：

| 项目 | 语言 | 现象 |
|---|---|---|
| CLIProxyAPI #7946 | Go | 3.5 GiB 主机涨到约 2.3 GB 被 OOM kill。负载为 10–20 并发流，单请求 300k–900k token |
| CLIProxyAPI #8549、#9344 | Go | zstd 解压内存；请求增加在途请求体总预算 |
| sub2api #7884 | Go | 约 10 并发时 4.5 GB |
| agentgateway #3184 | **Rust** | RSS 为在途字节的 2.3–2.5 倍，只有单体上限，没有总量上限，超限即 OOMKill |
| agentgateway #1536 | **Rust** | Tokio 任务泄漏 |
| gpt-load GHSA-8g2f | Go | 128 MB 解压导致 OOM |

结论：换成 Rust 不会自动解决这类问题。必须同时有单体上限、**全进程在途字节总预算**和请求体提前释放。

### 1.4 空闲内存与产物体积
- Rust：respan-gateway 10.1 MB tar.gz，gproxy headless 17.2 MB zip，agentgateway 96.2 MB 裸二进制。
- Go：olla 6.2 MB tar.gz（空闲约 40 MB〔自报，`olla/docs/content/compare/overview.md:37`〕），GoModel 19.5 MB，CLIProxyAPI 29 MB，gpt-load 126 MB 裸二进制。

体积数据来自 `gh api` 最新 release。功能多少比语言更决定体积。`smg/Cargo.toml` 注明 opt-level 从 z 改为 3，二进制从 53 MB 涨到 80 MB，换来每请求 CPU 减半。

### 1.5 真实 CI 耗时（`gh api` runs/jobs，2026-12 成功运行）
| 仓库 | 语言 | PR 检查：墙钟 / job 合计 | 发布：墙钟 / job 合计 | 关键步骤 |
|---|---|---|---|---|
| olla | Go | 约 3 / 7–9 min | 3–4 / 3–3.7 min | 单 runner 出全部目标；race 测试 90 s |
| GoModel | Go | 3.5–7 / 8–16 min | 8–10 / 13–16 min | 构建 42 s；性能守卫 job 34 s；QEMU 镜像 253 s |
| CLIProxyAPI | Go | 约 3 / 2.6–3.3 min | 8 / 30–37 min | 构建 61 s |
| sub2api | Go | 15 / 20–22 min | 合计 18 min | |
| respan-gateway | Rust | 3–5 / 6–7 min | 9–12 / 31–45 min | Linux 161–175 s；Windows 409 s；Intel Mac 564 s |
| aisix | Rust | 8–9 / 62–63 min | 镜像合计 34–39 min | 二进制 351–467 s |
| agentgateway | Rust | 6–15 / 21–40 min | 43–53 / 152–166 min | macOS 2,538 s |
| Switchyard | Rust | 7–10 / 38–41 min | 未查 | Rust job 540 s |
| gproxy | Rust | 54 / 71.5 min | 未查 | cargo test 1,038 s |
| smg | Rust | 37–38 / 220–273 min | 未查 | |

- 小型 Rust 依赖图可以接受（respan）。大型图的合计分钟数是 Go 的数倍到数十倍。
- 单次编译反馈：Go 约 40–60 s，Rust 约 2–4 min〔推断，由上述步骤估算，不含排队〕。
- AI 写 Rust 需要更多次编译迭代〔推断，没有对照实验〕。借用检查器也会拦下一部分并发错误，这是 Rust 的真实收益。GoModel 的 GHSA-8qm9（池化缓冲区竞态）正是 Go 会放过的一类错误。

### 1.6 三选一
| 维度 | Go | Rust | TypeScript |
|---|---|---|---|
| 附加延迟 | 347 µs 起 | **81–228 µs** | 1,081 µs（Portkey） |
| 附加首事件 | 478 µs 起 | **158–335 µs** | 27 ms（Portkey） |
| 空闲 RSS | 约 48 MiB | **7–36 MiB** | 125 MiB |
| 无本地构建的反馈速度 | **最快** | 慢 | 快，但没有单一静态二进制 |
| 交叉编译 | **一台 Linux 出全部目标** | macOS、Windows 通常要原生 runner | 不适用 |
| 可复用宽松许可代码 | **CLIProxyAPI、GoModel、gpt-load（MIT）；bifrost、olla（Apache）** | respan、aisix、agentgateway、smg、Switchyard | 本组没有 |
| 内存安全与竞态 | 需 `-race` 和纪律 | **编译期保证** | 单线程 |

工具链现状：Go 稳定版 1.27.5（go.dev/dl），Rust 稳定版 1.101.0。Go 1.27 的 `encoding/json/v2` 与 `jsontext` 已进标准库，v1 也改用新实现，官方称反序列化明显更快；Go 1.26 起默认 Green Tea GC，官方预期 GC 开销降 10–40%（go.dev/doc/go1.26、go1.27）。

## 2. 源码中的低开销技术
### 2.1 值得采用
| 技术 | 位置 | 要点 | elainahub 用法 |
|---|---|---|---|
| 池化 32 KB 拷贝缓冲，读后即 flush | `GoModel/internal/server/stream_support.go:14-70` | 透传不解析 | 默认流路径 |
| 首事件先缓冲再提交响应头 | `gpt-load/internal/gateway/stream.go:16-85`；GoModel `primeStream` | 提交前仍可换上游 | 故障转移边界 |
| 下游写超时 | `gpt-load/internal/gateway/stream.go:18` | 30 s，防慢客户端占资源 | 采用 |
| flush 返回错误 | `CLIProxyAPI/internal/httpwire/flush.go:10-31`；`olla .../streaming_helpers.go:49-53` | 客户端断开即取消上游 | 用 `http.ResponseController` |
| HTTP/2 与存活探测 | `GoModel/internal/httpclient/client.go:286-289` | `ForceAttemptHTTP2` + `HTTP2Config` ping，默认 15 s（`:97`） | 采用，解决死连接 |
| 关闭自动解压 | `olla/internal/adapter/proxy/olla/service.go:174-205` | `DisableCompression: true` | 透传时采用 |
| 顶层成员局部改写 | `GoModel/internal/server/messages_native.go:205`（带 fuzz） | 只换 `model`，其余字节不动 | 核心原语 |
| RawValue 扫描与拼接 | `smg/model_gateway/src/routers/http/request_body.rs:85,139,164` | 单次扫描 | Go 用 `jsontext` 实现 |
| 字节级透传 | `respan-gateway/crates/formats/passthrough-http/src/lib.rs:3` | 同协议不转换 | 同协议默认走透传 |
| 自动 GOMEMLIMIT | `gpt-load/internal/platform/memlimit/memlimit.go:40-75` | min(cgroup, 物理内存) 的 80%，尊重用户设置 | 采用，个人机上另设更低上限 |
| 缩减二进制 | `GoModel/Makefile:50-58` | `grpcnotrace` 省约 15 MB；检查 `ReflectMethod` 防止死代码消除失效 | 不引 gRPC，保留检查 |
| 分配上限测试 | `GoModel/tests/perf/hotpath_test.go` | allocs/op、bytes/op 超限即失败 | PR 硬门禁 |

### 2.2 看过但不用，或以后再说
| 技术 | 位置 | 理由 |
|---|---|---|
| jemalloc | `aisix/crates/aisix-server/src/main.rs:19-75`；`smg/model_gateway/src/lib.rs:129` | Rust 专用。aisix 注明分配器 CPU 从约 15% 降到约 6%，还需后台 purge 才能让 RSS 回落 |
| fat LTO + `codegen-units=1` | agentgateway `Cargo.toml:328-330`、aisix `:294-300`、smg `:196-206` | Rust 专用。respan 选 thin LTO（`:107-109`） |
| PGO | 只有 aisix 使用；`aisix/RELEASING.md:60` 称每次 main 推送多约 20 min | 本组 Go 仓库都没有 `default.pgo`。M3 以后由 Actions 采样生成再评估 |
| sonic | bifrost | 汇编与 JIT 依赖。有 json/v2 后先不引 |
| moego | CLIProxyAPI `go.mod:6`、sub2api `go.mod:8` | 仍是 alpha |
| 连接预热 | 本组没有发现预热上游 TLS 的实现 | 自研小功能，收益〔推断〕，默认关，测出收益再开 |

热路径复杂度目标：透传请求时间 O(n)、单次扫描，额外空间 O(1)（不含请求体）；流式每块 O(块大小) 时间、O(32 KB) 空间。

## 3. 安全事件与威胁模型
### 3.1 事件
CISA KEV（目录版本 2026.12.23，直接读取）收录：LiteLLM 四项 CVE-2026-42208、-42271、-59822、-40217；Trivy CVE-2026-33634；tj-actions CVE-2025-30066。AI 网关已是真实攻击目标。下表的 GHSA/CVE 除标注外，取自各仓库的 security advisories（`gh api`）。

| 类别 | 事件 | 教训 |
|---|---|---|
| **供应链** | LiteLLM PyPI 1.82.7/1.82.8 投毒，2026-03-24，GHSA-5mg7-485q-xm76；令牌经 Trivy 事件泄漏（docs.litellm.ai/blog/security-update-march-2026） | CI 不用长期发布令牌 |
| 供应链 | Trivy GHSA-69fq-xp46-6x23：trivy-action 77 个标签中 76 个被劫持，2026-03-19 | Actions 固定 SHA，不信标签 |
| 供应链 | LiteLLM 1.107.0 与 Docker 浮动标签，2026-10-21，约 2 小时（Microsoft 安全博客 2026-10-23） | 部署固定 digest，依赖设冷却期 |
| 认证前注入 | CVE-2026-42208：校验 key 时 SQL 注入，36 小时内被利用〔二手：thehackernews〕 | 全部参数化 |
| 认证绕过 | LiteLLM GHSA-pr9m（未认证拿 admin）；GHSA-6g5v（Content-Type 大小写）；bifrost GHSA-ch26（realtime） | 认证放最外层，默认拒绝 |
| 远程执行 | bifrost GHSA-86gf（MCP stdio）、GHSA-2qp8（插件路径）；9router CVE-2026-46339 | Web API 不得配置命令或插件路径 |
| SSRF | bifrost CVE-2026-54534，随后 CVE-2026-55245（黑名单不全）；Portkey CVE-2025-66405；new-api CVE-2025-59146 → -62155 → -42339 | 一次次补黑名单会失败，要在拨号时校验 IP |
| DNS rebinding | GoModel GHSA-2qr4；Ollama CVE-2024-28224；MCP SDK CVE-2025-66414、-66416 | 本机也不可信，需 Host 白名单 |
| 重定向泄密 | gpt-load GHSA-wqp8（`x-api-key` 随跨域跳转泄漏）；LiteLLM GHSA-3j2q | 拒绝跨源重定向 |
| 日志泄密 | LiteLLM CVE-2026-147684；gpt-load GHSA-9p2w、GHSA-v6w2；envoy ai-gateway | 日志字段用白名单 |
| 资源耗尽 | CLIProxyAPI GHSA-j4xx（fd）、GHSA-4w5v（zstd 炸弹）；new-api CVE-2026-64868 | 所有缓冲有界 |
| 解析歧义 | sub2api GHSA-p3r4（重复 `model` 键）、CVE-2026-73079（路径穿越） | 拒绝重复键，规范化路径 |
| 本地判断伪造 | 9router CVE-2026-55641、-56675、-56681、-55501 | 不用 Host 或 X-Forwarded-For 判断本机 |
| 默认密钥 | 9router CVE-2026-49352（硬编码 JWT secret） | 首次启动随机生成 |

aisix、olla、gproxy、respan、smg、one-api 没有公开 advisory。这不代表安全。

### 3.2 威胁模型
资产按价值排序：上游 API key、请求正文（代码与隐私）、额度与账单、宿主机。

| 攻击者 | 路径 | 控制 | 优先级 |
|---|---|---|---|
| 被投毒的依赖或 Action | CI 构建、更新 | SHA 固定、`actions.lock`、冷却期、OIDC、少依赖、attestation | P0 |
| 恶意网页 | 浏览器访问 `127.0.0.1`、DNS rebinding | Host 白名单、Origin 检查、默认无 CORS、本机也要 token | P0 |
| 互联网扫描 | 误绑公网 | 默认绑 loopback；绑其他地址时必须显式配置且强制认证 | P0 |
| 恶意或被控的上游 | 重定向、超大响应、压缩炸弹 | 拒跨源跳转、响应与解压上限 | P1 |
| 泄漏的客户端 key | 调管理接口、刷额度 | 数据面与管理面分权，每 key 预算 | P1 |
| 同机其他进程或备份 | 读数据库或配置 | key 加密落盘，文件权限 0600 | P1 |
| 恶意 MCP 或工具 | 命令执行、内网访问 | 核心不做 stdio MCP | P2（功能推迟） |

### 3.3 安全基线（验收清单）
1. 默认监听 `127.0.0.1`。所有路由都检查 Host 白名单，管理面加查 Origin。除健康检查外都要认证。
2. 首启生成 256 位管理 token，只显示一次，库中存哈希，常数时间比较。
3. 管理面独立 listener 或独立 scope。推理 key 永远不能调管理接口。
4. 出站拨号：解析、校验、直接拨已校验的 IP。做法参考 `bifrost/core/network/ssrf.go:163-210`，覆盖 CGNAT、6to4、NAT64、Teredo。Ollama 等内网上游按「主机 + 端口」显式放行，云元数据地址永远拒绝。
5. 不跟随跨源重定向（参考 `olla/internal/adapter/factory/client.go:62-95`）。
6. 单体上限 32 MiB（可调），在途总预算默认 128 MiB，超出返回 413 或 429；解压后同样计入预算。
7. 请求头、读空闲、写均有超时。流式用空闲超时，不用总超时。
8. key 用 AES-256-GCM 或 XChaCha20-Poly1305 加密，主密钥来自 OS keyring、环境变量或文件。
9. 日志只写白名单字段。正文默认不记，`Authorization`、`Cookie`、`x-api-key` 永不落盘，上游错误先脱敏。
10. SQL 全参数化。拒绝重复的 `model` 键。路径先规范化再匹配。
11. Web API 不接受命令、插件路径或任意可执行内容。

## 4. 合规（官方页面，读取于 2026-12-27）
| 厂商 | 条款原文（节选） | 来源 | 结论 |
|---|---|---|---|
| Anthropic | "Anthropic does not permit third-party developers to offer Claude.ai login into their own applications, or to route requests through Free, Pro, Max, or Ultra plan credentials on behalf of their users. Moreover, developers may not collect, store, or intermediate Claude.ai credentials or session tokens" | code.claude.com/docs/en/legal-and-compliance | 不得采集或存储 OAuth token |
| Anthropic | "Use of third-party tools that misrepresent their identity to Anthropic's servers, attempt to route third-party traffic against subscription limits ... is prohibited" | support.claude.com/en/articles/13189465 | 不得伪装 Claude Code |
| Anthropic | "Requests still route through the gateway, but a saved claude.ai login remains the active credential ... Gateways that pass this traffic on to Anthropic must forward `Authorization` and the OAuth capability in `anthropic-beta`" | code.claude.com/docs/en/llm-gateway | **允许**：未修改的 Claude Code 经网关透传 |
| Anthropic | "doesn't support routing Claude Code to non-Claude models through any gateway" | 同上 | 技术可行但官方不支持 |
| OpenAI | "Use the user's plan only for the application they connected. Do not provide general-purpose API access for other tools or unrelated requests." 另禁止轮换账号、池化、转售；token 须存本地 | openai.com/policies/sign-in-with-chatgpt-terms（2026-11-04 生效）§3.1 | 用 ChatGPT 套餐做通用网关被禁止，单用户也一样 |
| OpenAI | 不得 "circumvent any rate limits or restrictions" | openai.com/policies/row-terms-of-use（2026-01-01 生效） | 不做多号轮换 |
| Google | 禁止在官方 Antigravity runtime 之外 "using entitlements or credentials (such as OAuth tokens)"，禁止把 harness 当 "raw model proxy" | antigravity.google/terms（约 2026-12-01 改版） | 禁止。违规可能停用 Antigravity，条款称不影响整个 Google 账号 |
| Google | "Directly accessing the services powering Gemini CLI ... using third-party software ... is a violation"，可导致账号停用或终止 | geminicli.com/docs/resources/tos-privacy | 禁止 |

**elainahub 立场**

| 接入方式 | 核心内置 | 说明 |
|---|---|---|
| 各家 API key、Ollama 等本地模型 | 是 | 默认路径 |
| Claude 订阅，未修改的 Claude Code 透传 | 是 | 只转发 `Authorization`，不存储、不记录、不用于其他客户端。`anthropic-beta` 与 `anthropic-version` 原样转发，SSE `ping` 不缓冲 |
| ChatGPT、Gemini CLI、Antigravity 订阅 OAuth | 否 | 违反条款，有封号风险 |
| 用户坚持要用订阅代理 | 外部模块 | 用户自行运行 CLIProxyAPI 进程，elainahub 只把它当普通 HTTP 上游，默认不启用，界面写明风险。隔离不改变其违规性质 |

是否承担最后一行的风险由用户决定。

## 5. 许可证
目标项目建议用 **Apache-2.0**（含专利授权），MIT 也可行。

| 来源许可 | 本组仓库 | 复制代码 | 作为依赖 | 义务 |
|---|---|---|---|---|
| MIT | GoModel、CLIProxyAPI、gpt-load | 可以 | 可以 | 保留版权与许可文本 |
| Apache-2.0 | agentgateway、bifrost、aisix、olla、Switchyard、smg | 可以 | 可以 | 保留声明与 NOTICE，注明修改 |
| MIT OR Apache-2.0 | respan-gateway | 可以 | 可以 | 任选其一 |
| MPL-2.0 | 依赖中可能出现 | 避免 | 可以，不改源文件 | 文件级 copyleft，允许静态链接（Mozilla MPL FAQ Q8、Q11、Q13） |
| LGPL-3.0 | sub2api | **不可** | 避免 | §4 Combined Works（`sub2api/LICENSE:79`）。Go 静态链接需让用户能重新链接〔推断〕 |
| AGPL-3.0 | gproxy | **不可** | **不可** | §13 网络使用也要提供源码（`gproxy/LICENSE:540`） |

- ASF 政策把 MIT、Apache 列为 A 类，MPL 列为 B 类（apache.org/legal/resolved.html）。LGPL 与 AGPL 属 X 类是通行说法，本次没有截到原文〔未验证〕。
- 只读思路不等于翻译代码。把 sub2api 的实现逐行改写成新代码仍可能构成衍生作品〔推断，非法律意见〕。
- 执行：根目录放 `THIRD_PARTY_NOTICES`（参考 gpt-load 的 `third_party/` 做法），移植的文件头注明来源仓库与 commit，CI 用许可证白名单拦截。

## 6. GitHub Actions 设计
### 6.1 版本与 SHA（`gh api`，2026-12-27）
| Action | 版本 | commit SHA |
|---|---|---|
| actions/checkout | v7.0.1 | `3d3c42e5aac5ba805825da76410c181273ba90b1` |
| actions/setup-go | v7.1.0 | `d8cbb8045d7f43706b9177cceb36c1f91a6644d5` |
| actions/cache | v6.1.0 | `55cc8345863c7cc4c66a329aec7e433d2d1c52a9` |
| actions/upload-artifact | v7.0.2 | `cf430e030ddbb5b0abf93d22962f4752f3646cd9` |
| actions/download-artifact | v8.0.2 | `9000827ccba6bdab643e8b6fd33ac0654aef8333` |
| actions/attest | v4.2.2 | `1e69f48acb82d1966a394da916b4c1698aa569d6` |
| actions/dependency-review-action | v5.0.1 | `bbc44d14a204704ccc493733616cd1e93a0321ec` |
| goreleaser/goreleaser-action | v7.3.0（GoReleaser v2.20.7） | `a4f02ab5355a589de60d917a659ce617ed19b3de` |
| docker/setup-buildx-action | v4.4.1 | `f87e5991a6d7451dcb8d9637bfbc97413f497069` |
| docker/login-action | v4.8.0 | `8aa5831fb8d48d8f76594c7ddde61ae58019f550` |
| golangci/golangci-lint-action | v10.0.0（lint v2.16.0） | `7ea8a6a1a5d2fe712d3dd4b2c555144a110eb5b6` |
| golang/govulncheck-action | v1.1.0 | `032d45514ae346b1db93c04b0c90b841c370344f` |
| zizmorcore/zizmor-action | v0.9.2（zizmor v1.33.1） | `1b4550e929643b8b26a62303c6bd64814271a4f1` |
| step-security/harden-runner | v2.24.1 | `2729a7c62761011636927c1fdd6ae297c79cf96c` |

actionlint 为 v1.7.12。不用 trivy-action，扫描需要时选 anchore/scan-action v7.4.3（`11983a512817154c80a9db660c1a184be7513ed6`）。执行时须重新核对版本。

### 6.2 平台事实
| 主题 | 事实 | 来源 |
|---|---|---|
| 费用 | 公开仓库标准 runner 免费。私有 Free 每月 $12 额度，Linux x64 $0.006/min，约 2,000 min；macOS $0.062/min | docs.github.com/en/billing/concepts/product-billing/github-actions |
| 规格 | 公开 Linux 4 vCPU / 16 GB，私有 2 vCPU / 8 GB；两者都有 `ubuntu-24.04-arm` | docs.github.com/en/actions/reference/runners/github-hosted-runners |
| Attestation | Free、Pro、Team 只支持公开仓库 | docs.github.com/en/actions/concepts/security/artifact-attestations |
| 锁文件 | `gh actions-lock` 生成 `.github/workflows/actions.lock`，含传递依赖；不覆盖 reusable workflow | docs.github.com/en/actions/concepts/security/workflow-dependency-lockfiles |
| `GITHUB_TOKEN` | 其触发的事件不启动新运行；`workflow_dispatch` 与 `repository_dispatch` 例外；它开的 PR 运行需人工批准 | docs.github.com/en/actions/concepts/security/github_token |
| Dependabot | `cooldown` 只管版本更新，默认 3 天；安全更新不受限 | docs.github.com/en/code-security/reference/supply-chain-security/dependabot-options-reference |

### 6.3 选型
| 决策 | 选择 | 理由 |
|---|---|---|
| 发布工具 | GoReleaser v2 | olla、GoModel、sub2api 都用。本组没有仓库用 cargo-dist（v0.34.0） |
| 多架构 | Go 交叉编译 + 只做 COPY 的镜像 | 不需要 QEMU。olla 用 `dockers_v2`；GoModel 走 QEMU 花 253 s。若改 Rust，按 aisix 用原生 amd64 与 arm64 runner，再合并 manifest（`docker-image.yml:709,801-854`） |
| 签名 | `actions/attest` + OIDC | 无长期密钥。私有仓库改用 cosign keyless |
| Go 缓存 | 按 commit 做 key 并回退前缀 | setup-go 只在 `go.sum` 变化时存缓存，见 `GoModel/.github/actions/go-cache/action.yml` |
| 缓存隔离 | 发布 workflow 不读 PR 写的缓存 | 防缓存投毒〔推断〕 |
| 依赖更新 | Dependabot，冷却 7 天 | 比 Renovate 少一个第三方应用 |
| 性能回归 | 自写分配上限 + 成对延迟对比 | 不引 CodSpeed 等外部服务 |
| e2e | 仓库内 Go mock 上游，回放 SSE 固定样本 | 无需真实 key，结果确定 |

### 6.4 没有本地构建时会坏的步骤
| 步骤 | 失败原因 | 在 Actions 中的解法 |
|---|---|---|
| `go.sum` | 新增 import 后哈希缺失 | `bot-tidy` 跑 `go mod tidy`；CI 用 `go mod tidy -diff` 检查 |
| gofmt | Go 1.27 改了对齐规则 | `bot-tidy` 格式化；CI 用 `gofmt -l` |
| 代码生成（sqlc、OpenAPI） | 产物没提交 | `bot-tidy` 跑 `go generate`；CI 用 `git diff --exit-code`。首选少用生成 |
| golden 文件 | 预期输出要人写 | `bot-tidy` 带 `update_golden` 输入，差异在 PR 中审阅 |
| golangci-lint | 新版 Go 导出数据格式不兼容 | 两者同时升级，见 `GoModel/.github/workflows/test.yml:101` |
| 前端 lockfile | 没有本地包管理器 | 同一 bot 任务生成。安装时禁用脚本 |
| Windows、macOS 专属错误 | Linux 交叉编译能过但运行失败 | PR 跑交叉 `go vet`，main 上跑 Windows 冒烟 |
| `actions.lock` | 由 gh 扩展生成 | 先在 Actions 里生成并经 PR 提交 |
| bot 提交后 CI 不触发 | `GITHUB_TOKEN` 限制 | bot 末尾用 `gh workflow run ci.yml --ref <branch>` |

首次提交会遇到「没有 `go.sum`」的问题。先合入 `bot-tidy.yml`，再由它生成 `go.sum`。

## 7. 最终推荐
### 7.1 语言与工具链
| 项 | 选择 |
|---|---|
| 语言 | Go 1.27.x，`go.mod` 写明 `toolchain` |
| HTTP | 标准库 `net/http`，不引 Web 框架 |
| JSON | `encoding/json/v2` + `jsontext`；热路径只扫描顶层键并拼接。基准证明不够时才引 gjson/sjson |
| 存储 | `modernc.org/sqlite`（无 cgo；GoModel `go.mod:64`、sub2api `go.mod:67` 已用）；用量异步批量写 |
| 构建 | `CGO_ENABLED=0`、`-trimpath`、`-ldflags "-s -w"` |
| 运行 | 自动 GOMEMLIMIT + 在途字节预算 |
| 镜像 | distroless static 或 scratch，非 root |
| 模块边界 | 借鉴 respan-gateway 的 core / wires / formats / vendors / plugins 分层（`crates/` 下 37 个 `Cargo.toml`）。Go 用 `internal/` 包加依赖方向检查，单 module，不拆多仓 |

### 7.2 Workflow 清单
所有文件顶层 `permissions: contents: read`，checkout 设 `persist-credentials: false`，设 `concurrency` 与 `timeout-minutes`。禁用 `pull_request_target`。

| 文件 | 触发 | 额外权限 | 内容 |
|---|---|---|---|
| `ci.yml` | PR、push main、dispatch | 无 | tidy/格式/生成检查、vet、lint、`-race` 测试、mock e2e、交叉编译、二进制体积、**分配上限** |
| `bot-tidy.yml` | dispatch | `contents: write`、`pull-requests: write`、`actions: write` | 生成 `go.sum`、格式、代码、golden，推到非 main 分支，再触发 CI |
| `perf.yml` | 每晚、dispatch | 无 | 延迟、首事件、RSS、回落、冷启动；结果存 artifact |
| `security.yml` | PR、每周 | `security-events: write`（仅上传 SARIF 的 job） | govulncheck、dependency-review、许可证白名单、zizmor、actionlint |
| `release.yml` | tag `v*` | `contents`、`packages`、`id-token`、`attestations` 均 write，只给发布 job | 复跑测试、GoReleaser 出二进制和多架构镜像、attest、先草稿后发布；用受保护的 environment |
| `dependabot.yml`（配置） | 每周 | 不适用 | gomod、github-actions、docker，冷却 7 天，分组 |

### 7.3 性能预算
以下是**目标，不是实测**。空闲 RSS 与延迟目标都比表中 GoModel 的实测更紧，M0 必须先验证。

| 指标 | 门槛 | 理想 | CI 测法 | 性质 |
|---|---|---|---|---|
| 1 KB 透传 allocs/op、bytes/op | M0 实测值 +10% | 逐步收紧 | `testing.AllocsPerRun`、`-benchmem` | **PR 硬门禁** |
| 1 MiB 透传额外分配 | ≤ 请求体 × 1.1 | ≤ 64 KB（真流式） | `-benchmem` | **PR 硬门禁** |
| 二进制 linux/amd64 | ≤ 25 MB | ≤ 15 MB | `stat` | **PR 硬门禁** |
| 压缩镜像 | ≤ 15 MB | ≤ 10 MB | registry manifest 各层求和 | 发布门禁 |
| 附加延迟 1 KB，并发 1 | p50 ≤ 0.5 ms，p99 ≤ 1 ms | p50 ≤ 0.3 ms | 同 runner 直连与经网关交替成对，至少 5 轮取中位数 | 每晚，连续两次超限开 issue |
| 附加首事件 | p99 ≤ 1 ms | ≤ 0.6 ms | mock 在事件里带单调时间戳 | 每晚 |
| 事件间隔附加 | p99 ≤ 0.2 ms | 约 0 | 同上 | 每晚 |
| 1 MiB 请求附加 | ≤ 5 ms | ≤ 1.5 ms | 同上 | 每晚 |
| 空闲 RSS | ≤ 30 MiB | ≤ 20 MiB | 启动 60 s 后读 `/proc/<pid>/status` 的 `VmRSS` | 每晚，发布前必过 |
| 突发后回落 | 60 s 内 ≤ 空闲 + 15 MiB | + 5 MiB | 120 KiB 请求体压 60 s 后采样 | 每晚 |
| 冷启动到就绪 | ≤ 0.3 s | ≤ 0.1 s | 轮询健康端点 | 每晚 |

共享 runner 噪声大，所以延迟不做 PR 门禁，只用确定性的分配和体积来拦。每次延迟运行都要先记录直连底噪。底噪 p99 超过 0.5 ms 时，本次结果作废并明确标为无效，不算通过。

### 7.4 反方意见
| 反对理由 | 强度 | 回应 |
|---|---|---|
| 用户明确要最低开销，Rust 在延迟、CPU、内存上全面胜出（Busbar 空闲 7.4 MiB，GoModel 47.7 MiB） | **强** | 事实成立。若内存是唯一目标，应选 Rust |
| respan-gateway 是可信的 Rust 底座：MIT/Apache，37 个小 crate，Linux 发布构建约 175 s，产物 10 MB，CI 3–5 min | **强** | 项目只有 3 个月（2026-09-25 创建），接口可能大变。它证明小型 Rust 图的 CI 成本可控，削弱了结论 3 |
| Rust 编译期拦截数据竞争，更适合 AI 写的代码 | 中 | 用 `-race`、少共享状态、少用池来缓解，不能等同 |
| onthebench 由参赛者运行 | 中 | Go 与 Rust 的相对次序与 respan 自报一致，但两者都有利益关系 |
| 直接用 GoModel 或 olla，不必自研 | 中 | 由总体规划比较，本报告只给证据 |

**推翻条件（M0 骨架，在 Actions 中测）**：只含监听、认证、一个上游、SSE 透传、SQLite 的 Go 骨架，如果空闲 RSS > 30 MiB 或附加 p99 > 1 ms，且一轮优化后仍不达标，就改用 Rust，以 respan-gateway 和 aisix 为参考。M0 之前不写业务模块，切换成本最低。

## 8. 未验证
- computingforgeeks、deepinspect、agentgateway 对比博文：只读到搜索摘要。
- respan-gateway 自报基准的方法。
- 真实上游的 TTFT 分布，以及连接预热的收益。
- Go 骨架的空闲 RSS 与延迟，本表预算均为目标。
- 一次编译反馈的时间差，以及 AI 写 Go 与 Rust 的迭代次数差。
- one-api 的 CVE-2026-81027 与 CVE-2025-3801 未修复：仅见社区清单。
- Google AI Ultra 第三方应用试点的范围与期限。
- OpenAI 的开源应用接入页与 "Connect to a gateway" 页正文未读，执行前应补读，可能改变 §4 中 OpenAI 一行的可行方案。
- ASF 对 LGPL/AGPL 的分类原文；gnu.org 返回 403。
- bot 推送后 `workflow_dispatch` 的结果能否满足必需检查，须在 M0 实测。
