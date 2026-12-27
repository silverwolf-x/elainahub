# 05 解耦、插件机制、MCP、上下文压缩

> **与最终方案的关系。** 结论大部分被采纳。改动两处：请求改写接口推迟到有真实需求再加；第 7.4 节原写 `axonhub/llm` 是 Apache-2.0，复核 `llm/LICENSE` 后更正为 LGPL-3.0。 各仓库的 commit 见 [README.md](README.md)。

采集时间 2026-12-27。证据为 `仓库/路径:行号`（位于 各仓库根目录）、URL 或本次命令输出。标注：**自报**=项目自称；**摘要**=只读到搜索摘要；**推断**/**未验证**按字面理解。没有构建或运行任何参考项目，所有性能数字都不是本机实测。

## 0. 结论
1. **核心用编译期注册，重功能用独立进程（HTTP）。不做 WASM，不做 `.so`。** bifrost 已弃用 WASM 插件（`bifrost/docs/plugins/writing-wasm-plugin.mdx:2-8`），smg 的 WASM 遇到流式响应直接跳过（`smg/model_gateway/src/middleware/wasm.rs:211-212`），higress 有多起 Wasm 内存 OOM issue。
2. **流式默认逐字节直通。** 需要看 chunk 的模块必须显式声明，请求体不随 chunk 传递。CLIProxyAPI 走过弯路，后来在 schema v3、v5 去掉了每 chunk 附带的请求体和历史。
3. **CLIProxyAPI 以 sidecar 方式运行，不嵌入。** 从 v6.0.0（2025-09-25）到 v8.0.0（2026-09-27）一年里换了两次导入路径，SDK 与 internal 双向依赖。
4. **MCP 不进网关进程，第一版不做。** 需要时旁挂 agentgateway。docker/mcp-gateway 和 metamcp 都已归档。
5. **压缩不进核心，默认关闭。** rtk 装在客户端。三组独立测试均未发现稳定省钱。headroom 只作为可选外部 Filter。

## 1. 各项目的扩展点
### 1.1 接口、顺序、数据形态
| 项目 | 扩展点（签名从简） | 执行顺序 | 插件看到什么 |
|---|---|---|---|
| bifrost | `HTTPTransportPreHook(ctx,*HTTPRequest)(*HTTPResponse,error)` :369；`PreRequestHook(ctx,*BifrostRequest) error` :452；`PreLLMHook` :454；`PostLLMHook` :455；另有 MCP/A2A/Relay/Observability 接口（`bifrost/core/schemas/plugin.go:312-653`） | Pre 按注册序，Post 逆序；PreLLM/PostLLM 每次 fallback 都重跑（:270 起的注释）；另分 pre_builtin / builtin / post_builtin 三组 | HTTP 层是 `[]byte` 副本，LLM 层是解析后的结构 |
| CLIProxyAPI v8 | `Capabilities` 结构（`sdk/pluginapi/types.go:78`）：`AuthProvider` :358、`Scheduler` :779、`ModelRouter` :785、`ProviderExecutor` :1184、`RequestInterceptor` :1817、`StreamChunkInterceptor` :1833 等 | 拦截器分选凭证前、后两段；配置含 `Priority`（`internal/pluginhost/config.go:24`），同级次序未细读 | 原始字节。C ABI v2 用借用视图 `cpa_view_v2{ptr,len}`（`sdk/pluginabi/v2/cliproxy_v2.h`） |
| axonhub（Go 层） | `pipeline.Middleware`：`OnInboundLlmRequest` :28、`OnOutboundRawRequest` :43、`OnOutboundRawStream` :63 等（`llm/pipeline/middleware.go`） | 请求正序，出站响应逆序，入站响应正序；区分每请求与每 attempt | 两种都有：Raw 与统一 Llm 结构 |
| axonhub（JS 层） | `onRequest` / `onAttempt`（`internal/server/plugin/hooks.go:23-24`）、`onEvent`；引擎 moejs | `onAttempt` 在直通之后运行（同文件 passThroughTargets 注释） | JSON 对象 |
| new-api | `pluginkit`：单文件同步 ES module，导出 `buildSubmitRequest`、`parseSubmitResponse` 等（`pluginkit/README.md`） | 宿主驱动；多插件按 key 升序匹配（`pluginkit/v1.md:35`） | 解析后 JSON；连接和 SSE 帧由 Go 持有 |
| claude-code-router | `registerGatewayRequestTransform`、`registerGatewayRoute`、`registerProxyRoute`（`packages/core/src/plugins/service.ts:174-175`） | 注册序（:347 附近的顺序循环） | 解析后 `body?: Record`（:84） |
| agentgateway | trait `RequestPolicy{apply, apply_response}` :88、`BackendPolicy` :119（`crates/policy-core/src/policy.rs`）；CEL 表达式；进程外 ext_authz / ext_proc | Request 每请求，Backend 每次后端尝试；策略间总序未读 | `&mut Request`，body 可为流 |
| aisix | trait `Bridge`（`aisix-gateway/src/bridge.rs:1474`）、`Guardrail`（`aisix-guardrails/src/lib.rs:1108`）、QuickJS 自定义脚本（`custom.rs`） | guardrail 链，细节未读 | 解析后的 `ChatFormat` |
| gproxy | trait `UpstreamKind`（`gproxy-upstream/src/kind.rs:80`）、`Host`（`gproxy-convert/src/host.rs:36`）；每个渠道一个 Cargo feature | 无通用插件链，静态组合 | 类型化协议结构 |
| Switchyard | trait `Algorithm`（`libsy/src/core/algorithm.rs:968`）、`Processor`（`processor.rs:44`）、`FormatCodec`、`StreamCodec`；另有 `/v1/decision` 决策端点 | Request → Decision → ModelResponse 事件 | 厂商中立 IR |
| headroom | 内部 transform 流水线：CacheAligner → ContentRouter → 各压缩器（`README.md:471`） | 固定 | 解析后的 messages |
| smg | WASM 组件 OnRequest / OnResponse（`crates/wasm/README.md:48-49`） | 按模块顺序 | WIT 类型，整块 body |
### 1.2 流式、隔离、版本
| 项目 | 流式 chunk | 失败隔离 | 版本 |
|---|---|---|---|
| bifrost | 每 chunk 逆序调用 `HTTPTransportStreamChunkHook` :419。10 个内置插件都实现了它，多数为接口所迫（推断） | hook 错误只告警不中断。`PostLLMHook` 有 recover（`core/bifrost.go:10802-10812`）；`RunLLMPreHooks` :10674 函数体内没有 recover，外层是否兜底未验证 | Go `plugin.Open`（`framework/plugins/soloader.go:65`），受同工具链限制；旧符号 `PreHook` 有兼容查找 |
| CLIProxyAPI | 每 chunk 一次跨 ABI 调用；ChunkIndex=-1 是头部初始化 | Go panic 被 recover 后熔断插件（`adapters_usage_translation.go:104-130`）；动态库与宿主同进程，段错误会带崩宿主（推断）；默认 `plugins.enabled: false`（`config.example.yaml:1533-1534`） | ABI 版本加 schema 版本，schema 已到 **16**（`sdk/pluginabi/types.go`） |
| axonhub | Go 中间件包装 `streams.Stream`；JS 层在所查 4 个 hook 文件里没有流式导出 | JS 连续失败 20 次停 5 分钟（`invoke.go:21-22`），hook 预算 10 s（`hooks.go:28` 注释） | manifest 声明兼容性 |
| new-api | 可选 SSE reader，由宿主累积 | 5 s 超时、并发 8（`pluginkit/engine.go:23-24`）、每次调用内存上限 :981 | `apiVersion` + semver + JSON Schema；契约自称 unreleased |
| claude-code-router | 该接口只能改请求和响应头，看不到 chunk | `import()` 进同一进程（:986），单个 transform 有 catch :362 | 无 ABI 版本（未见） |
| agentgateway | body 流可送 ext_proc | FailOpen / FailClosed；**body 开始外送后不能再 fail-open**（`ext_proc/processing.rs:402-407`） | Envoy protobuf 协议 |
| aisix | guardrail 默认 **缓存整个响应**再放行（`lib.rs:1108` 起 `stream_output_policy`），可改滑动窗口 | QuickJS 有内存上限和中断（`custom.rs:417,424`）；`fail_open` 可配 | 随 workspace 编译 |
| smg | **跳过**，只打警告（:211-212） | epoch 中断；示例配置 64 MB / 1 s / 4 线程（`crates/wasm/README.md:80-87`） | WIT |
**可借鉴**
- axonhub 把“每请求”和“每 attempt”分开，正反序写进接口注释。
- 不参与流式的模块应在启动时就被排除，而不是每 chunk 调一次空函数。
- CLIProxyAPI 的插件 schema v8 让插件只返回字节区间 patch，由宿主拼接，未改动的字节保持原样。这有利于保护上游 prompt cache。
- agentgateway 的 fail-open 边界是真实约束：流一旦发出就不能悄悄重试。

## 2. 机制对比
### 2.1 数据
| 机制 | 每次调用开销 | 内存 | 二进制 | 开发成本 | 隔离 |
|---|---|---|---|---|---|
| 编译期接口 / trait | 纳秒级；Go `plugin` 包原生调用 12.9 ns 可作上界参考 [A] | 约 0 | 只含选中的模块 | 最低；改动要重编，CI 出包即可 | 无；Go 可 recover panic |
| Go `plugin` (.so) | 12.9 ns [A] | 低 | 每个 .so 独立 | 高：须同工具链、同依赖、同构建参数；**不支持 Windows** [B] | 无 |
| C ABI 动态库（CPA 做法） | 未验证（有 benchmark 代码，无公布结果） | 低 | 小 | 很高：`internal/pluginhost` 非测试 Go 代码 25,245 行 | 差 |
| wazero | 裸调用 184 ns [A]；真实 JSON 业务固定开销 22 µs，开启超时中断后 63 µs [C] | 每个 Go guest 实例约 8 MiB [C] | 宿主约 +3.4 MB（stripped，由 [C] 相减） | 中高：guest 工具链、ABI、内存管理 | 强 |
| Extism on wazero | 空调用 16.4 µs，PR #106 后 0.56 µs [D] | 与 wazero 近似 | 宿主约 +10.9 MB（同上） | 中 | 强 |
| wasmtime | 每请求隔离实例 +17.1 µs（池化）、+25.2 µs（按需）[E，摘要] | 预热槽约 1 MiB 量级 [摘要] | 未验证 | 中高 | 强 |
| hashicorp/go-plugin | 138 µs（net/rpc）[A] | 每插件一个进程 | 每插件一个 | 中 | 进程级 |
| HTTP over UDS / TCP 回环 | p50 28 / 45 µs [F，摘要]；另一来源 29 / 36 µs [G，摘要] | 每个进程各算 | 独立 | 低：任意语言，curl 可测 | 进程级 |
| stdio JSON-RPC | 未找到可信数字 | 进程 | 独立 | 低 | 进程级 |
| CEL / expr | cel-go 91 ns，expr 70 ns [H，作者自测，摘要] | 小 | 中 | 低，只适合条件表达式 | 强，无副作用 |
| goja / QuickJS / Lua | 简单表达式 goja 146 ns [H]；Lua 调 Go 约 0.21 µs [摘要，自报] | 每 VM 另算 | 纯 Go 或 C | 中；主要成本是 body 进出 VM | 中，需自设内存和时间上限 |
| Starlark | 与 goja 同量级 [摘要，竞品自测] | 小 | 小 | 中 | 较强 |

来源：[A] https://github.com/GoCodeAlone/go-plugin-benchmark （未写硬件）；[B] https://pkg.go.dev/plugin ；[C] https://github.com/gpdl49/bonnyread/pull/50 （M1 Pro，机器有其他负载）；[D] https://github.com/extism/go-sdk/pull/106 （已合并）；[E] https://github.com/bytecodealliance/wasmtime/issues/14313 ；[F] https://alexrios.me/blog/network-latency-cost-of-a-hop/ （原页 403，只有摘要）；[G] https://blazed.sh/blog/posts/ethereum-rpc-latency-benchmark/ ；[H] https://github.com/antonmedv/golang-expression-evaluation-comparison

各行来自不同机器和负载，**只能比数量级**。
### 2.2 算一笔账
一次流式回答按 1,000 个 chunk、每 chunk 调一次插件估算：进程内约 13 µs，wazero（22 µs/次）约 22 ms，go-plugin（138 µs/次）约 138 ms。每请求只做一次 UDS 往返则约 0.03 ms。

所以决定成本的不是“进程内还是进程外”，而是**调用粒度**。每请求一次的进程外调用可以忽略；逐 chunk 的不行。
### 2.3 对 elainahub 的选择
| 需求 | 机制 |
|---|---|
| 协议转换、上游、路由、日志 | 编译期注册 |
| 路由条件、开关 | 先用声明式配置；确实不够再加 CEL/expr |
| 订阅 OAuth、压缩、MCP、智能路由 | 独立进程，每请求至多一次 HTTP，或本身就是上游 |
| 第三方不可信代码 | 不支持。单用户没有插件市场需求 |

WASM 的失败案例：bifrost 弃用，改推 webhook；smg 跳过流式；higress 的 #5364、#5514、#5563 都指向 Wasm 内 body 复制和内存增长（摘要）。Caddy 走静态路线：`init()` 里 `RegisterModule`，由 xcaddy 重新编译（https://caddyserver.com/docs/extending-caddy ）。这与“只在 GitHub Actions 构建”吻合。

## 3. 模块边界
### 3.1 实测
口径：`rg --files` 加 `wc -l`，按文件名排除测试、UI、部分生成代码。Rust 文件内嵌的 `#[cfg(test)]` 仍计入，所以 Rust 单文件行数偏高。

| 项目 | 文件/行数 | >2000 行文件 | 最大手写文件 |
|---|---|---|---|
| gproxy | 1805 / 363k | **3** | 2,861 `gproxy-protocol/.../responses/input.rs` |
| new-api | 822 / 198k | **4** | 2,656 `controller/channel.go` |
| axonhub | 857 / 362k（含一个 142k 行的生成文件） | 5 | 2,349 `biz/channel_llm.go` |
| claude-code-router | 248 / 119k | 10 | 7,628 `cli-middleware-runtime.ts` |
| Switchyard | 428 / 171k | 12 | 6,113（experimental）；主线 4,667 `libsy-llm-client/src/client.rs` |
| headroom | 962 / 415k | 27 | 13,907 `proxy/handlers/openai.py` |
| agentgateway | 681 / 290k | 29 | 7,851 `types/agent_xds.rs` |
| CLIProxyAPI | 1209 / 500k | 40 | 6,527 `sdk/cliproxy/auth/conductor_cooldown.go` |
| aisix | 362 / 422k | 57 | 14,602 `aisix-proxy/src/lib.rs` |
| bifrost | 1445 / 773k | 65 | 19,630 `configstore/migrations.go`；核心 12,783 `core/bifrost.go` |
| smg | 2273 / 1,446k | 132 | 19,882 `multimodal/.../transforms.rs` |

| 依赖方向（非测试文件数） | 结果 | 判断 |
|---|---|---|
| bifrost `core` 引用 framework/transports/plugins | **0** | 方向干净，但核心自身巨大 |
| 引用 `bifrost/core/schemas` 的文件 | 925 | 契约包成为全局耦合点 |
| CLIProxyAPI `sdk` 引用 `internal` | **139 / 228** | SDK 是外壳，不是边界 |
| CLIProxyAPI `internal` 引用 `sdk` | 277 | 双向依赖 |
| axonhub `llm` 引用主仓 `internal` | **0** | 独立 go.mod，边界有效 |
| new-api 三个 kit 引用主模块（common/model/service/setting/relay） | **0** | 新拆的模块干净 |
| 引用 new-api `common` | 372 | 老主体仍是单体 |
### 3.2 靠什么执行
| 手段 | 谁在用 | 效果 |
|---|---|---|
| Go 多模块 | bifrost（core、framework、transports、每插件一个 go.mod）；axonhub `llm`；new-api `relaykit/pluginkit/tokenkit` | 反向依赖会直接编译失败。代价是版本联动和 `replace` |
| Go `internal/` | CLIProxyAPI、axonhub | 只挡仓外，不挡仓内互相引用 |
| 自写 linter | bifrost `tests/lint/*` 带 allowlist | 针对具体规则 |
| depguard / gomodguard | 四个 Go 项目里只在 axonhub `.golangci.yml:55,85` 出现，两处都在 `disable:` 列表里（:25 起） | 没有执行 |
| Cargo workspace | gproxy、aisix、agentgateway、smg、Switchyard | 单向无环由 Cargo 保证，但不限制 crate 膨胀 |
| cargo-deny | agentgateway、aisix、headroom | 查许可证和漏洞；没看到用来约束内部分层 |
**好与坏**
- 最好：gproxy。协议、上游、渠道、转换分层，`gproxy-lite` 只复用下层无状态 crate（`crates/gproxy-lite/README.md`）。
- 形式上拆了、实际仍集中：aisix 有约 42% 的 crate 代码在 `aisix-proxy`；agentgateway 有约 64% 在同名主 crate。
- 教训：**crate/包的数量不等于解耦**。要同时限制依赖方向和文件体积。

## 4. CLIProxyAPI：嵌入还是 sidecar
| 维度 | 嵌入 Go SDK | sidecar |
|---|---|---|
| 依赖 | go.mod 111 项（41 直接 + 70 间接），要求 go 1.26.10，含 gin、pgx、go-git、bubbletea、clipboard | 0 |
| 稳定性 | v6 2025-09-25，v7 2026-05-09，v8 2026-09-27，每次都要改导入路径。`docs/sdk-usage.md` 仍写 v6，且示例导入外部不可用的 `internal/config` | 契约是 OpenAI/Claude/Gemini HTTP |
| 发版 | 最近 100 个 release 落在 2026-10-07 到 12-25，约每天 1.3 个 | 换二进制即可，可单独回滚 |
| 全局状态 | 52 个文件含 `init()`；全局模型注册表、translator 注册表、usage manager；会改 logrus 输出（`internal/logging/global_logger.go:167`）和 gin 模式（`internal/api/server.go:147`） | 隔离 |
| 能否只取 OAuth | 难：内置 executor 在 `internal`，由 `Service` 装配（`sdk/cliproxy/service_executors.go:10`）；文档也说单用 Manager 要自己注册 executor | 不需要拆 |
| 语言 | 锁定 Go | 任意 |
| 崩溃 | 共享命运 | 独立重启 |
| 延迟 | 无额外跳 | 回环 p50 约 28–45 µs（见 2.1） |
| 内存 | 同一堆 | 另加空闲约 50 MB RSS，混合负载峰值 198 MB（竞品 cliproxy-rs 对 v8.0.35 的测量）；二进制 71.1 MB |

**结论：sidecar。** 主要代价是内存。issue #7946 报告大上下文流式把进程推到 2.3 GB 后被 OOM（v8.1.1，已关闭），所以要设 `GOMEMLIMIT` 和容器内存上限。

接法：
1. CPA 只监听回环或容器内网，设独立随机 API key。
2. 在 elainahub 里它只是一个普通 `Upstream`：base_url + key + 协议。核心不出现 “CPA” 字样。
3. 客户端协议与 CPA 入口协议相同时走字节直通，不做两次转换。
4. 只在一处做重试。CPA 自带凭证轮换，elainahub 对它不再叠加同上游重试。
5. 管理接口用 `/v8/management`；`/v0/management` 计划 2027-01-01 UTC 退役（`README.md:6`）。
6. 锁定版本和摘要，由 Actions 跑冒烟后再升级。

订阅账号经第三方代理的条款和封号风险没有在本次核实。

## 5. MCP
### 5.1 规范
当前修订 **2026-07-28**（https://modelcontextprotocol.io/specification/2026-07-28/changelog ）：
- 去掉协议级会话和 `Mcp-Session-Id`，去掉 `initialize` 握手，改为无状态；服务端必须实现 `server/discover`。
- 标准传输为 stdio 和 Streamable HTTP（单端点 POST，回 JSON 或请求级 SSE）；去掉 GET 端点与断点续传。
- POST 必带 `Mcp-Method` / `Mcp-Name`，中间层不解析 body 就能路由。
- 列表结果带 `ttlMs` / `cacheScope`；`tools/list` 应保持确定顺序，以提高 prompt cache 命中。
- Roots、Sampling、Logging 弃用。

无状态让聚合网关更简单，但短期内要同时兼容 2025-11-25。
### 5.2 个人用户需要什么
有用：一处配置多客户端共用；工具白名单（减少上下文和误用）；集中保存远端 OAuth 凭证。远程访问时才需要 stdio 转 HTTP。不需要 RBAC、多租户、审计。
### 5.3 候选
| 项目 | 状态 | 评价 |
|---|---|---|
| docker/mcp-gateway | **已归档**（gh api） | 排除 |
| metamcp | **已归档**；README 建议 2–4 GB 内存 | 排除 |
| agentgateway | 活跃，Apache-2.0，Rust | 首选：多路聚合、CEL 工具授权（`examples/mcp-authorization/config.yaml:20-27`）、OpenAPI 转 MCP；源码中两版规范都出现。默认一个 target 失败会让整个聚合 `initialize` 失败（`examples/mcp-multiplex/README.md`），另有 `FailOpen`（`src/mcp/mod.rs:49-57`） |
| mcpproxy-go | 活跃，MIT，Go 单二进制 | 备选：BM25 工具检索、新服务器隔离审批；支持的规范版本未见说明 |
| supergateway | 活跃，MIT，TypeScript | 只做传输桥接时用 |
| bifrost 内置 MCP | 活跃 | `core/mcp` 约 2.1 万行；Code Mode 自报省 58%–92.8% 输入 token。不值得为它引入 bifrost |

**不进程内。** MCP 流量由客户端直连，不在 LLM 请求路径上。stdio 服务器要拉起 node/python 子进程，生命周期和资源都不同。规范刚做了破坏性改版，参考实现的 MCP 部分在 1,600 到 21,000 行之间。

## 6. 上下文压缩
### 6.1 做什么
| | headroom | rtk |
|---|---|---|
| 位置 | 库 / 代理 / MCP（Python ≥3.11，含 onnxruntime） | 客户端 shell hook，单 Rust 二进制 |
| 对象 | 工具结果、日志、JSON、代码 | shell 命令输出；Read/Grep/Glob 默认不经过 |
| 可逆 | CCR：本地存原文，注入 `headroom_retrieve` 工具 | 提示原文位置；`rtk bypass` |
| 自报节省 | 4 场景 21%–57%（`README.md:184-200`） | 最高 90% 命令输出 |
| 自报延迟 | p50 0.21 ms（10K token），1.4 ms（100K） | <25 ms/命令 |
### 6.2 prompt cache 风险
- 缓存按前缀匹配。改历史、改 `tools`、压缩结果逐轮变化都会失效。论文测得缓存省 41%–80% API 成本，工具集变化会使前缀失效（https://arxiv.org/html/2601.06007v2 ）。
- headroom 的对策是只压新增内容，冻结前缀（`README.md:454`）。仍有实例：
  - #4203（已关闭）：延迟加载工具后，下一请求大面积未命中 21.9%，其他请求 0.4%。
  - LiteLLM #60516（open）：只在部分轮次注入 `headroom_retrieve`，该轮缓存读取为 0。
  - 反例：agent-shim #412 首次测量 98.64% 对 98.95%，但直连组只有 2 个会话。
- agentgateway 自己的示例也写明：压缩可能降低质量，或因缓存失效而更贵（`examples/llm-context-compression/README.md`）。
- rtk 在输出进入对话前过滤，不改前缀，**缓存风险低**。
### 6.3 质量与账单
| 研究 | 样本 | 结果 |
|---|---|---|
| Quesma × rtk | 1,740 次 | 总账单 Fable −5%（几乎全来自一个任务）、DeepSeek +5%；通过率 84→83%、71→69% |
| JetBrains × rtk（转引自 docs.agentloops.dev） | 425 对 | 成本中位数 +7.6%（低强度）、+0.1%（高强度）；质量无差异 |
| TokenTrial × rtk #5087 | 每臂 80 次，单一模型 | 每解决任务成本 +36%（CI 17%–53%）；全部解出 |
| headroom 自测 | N=100 | GSM8K 持平；SQuAD v2 / BFCL 97%，**没有给基线** |
| arXiv 2609.32961 | 近 3.5 万次 | token 少不等于更快更省；某设置下 token 约为三分之一，却慢 20%–80% |
| arXiv 2609.26121 | DeepSWE | 可逆压缩对部分模型有益，不可逆有害 |

原因相同：输入大多已命中缓存、单价低；信息被删后 agent 会多跑几轮。

**决定**：不放进网关核心，默认关闭。想试就先在客户端装 rtk，用账单对照，不看 `rtk gain`。headroom 只在“无缓存折扣且工具输出高度重复”的上游上，作为外部 Filter 试用：阈值 ≥16 KiB，失败放行原文，工具定义恒定注入或完全不注入。

## 7. 推荐模块图
### 7.1 进程
```text
客户端(可选 rtk) ──> elainahub ──┬─> 官方 API / 兼容上游
                                 ├─> CLIProxyAPI（订阅 OAuth，独立进程）
                                 └─> 可选外部 Filter（headroom）/ 决策服务（Switchyard）
客户端 ──> agentgateway（可选，MCP 聚合，与 elainahub 无调用关系）
```
### 7.2 模块与依赖方向
| 模块 | 职责 | 可依赖 |
|---|---|---|
| `contract` | 类型与接口，无 IO | 标准库（Rust 另加 http、bytes、futures-core、async-trait） |
| `codec` | 协议转换，封装现成库 | contract |
| `upstream` | HTTP 上游、连接池、凭证注入 | contract |
| `router` | 候选排序、熔断状态 | contract |
| `filter/*` | 可选请求改写，每个一包 | contract |
| `observe` | 用量、日志，异步 | contract |
| `store` | SQLite 等 | contract |
| `pipeline` | 编排、重试、流转发 | **仅 contract** |
| `server` | HTTP 入口、管理 API | contract、pipeline |
| `cmd/elainahub` | 唯一装配点 | 全部 |

规则：
1. 叶子模块互不引用，只有 `cmd` 知道具体实现。
2. `pipeline` 不得引用任何实现包。
3. `contract` 不放业务逻辑，防止变成 bifrost `schemas` 式的全局耦合点。
4. 全部检查在 Actions 跑。Go 用单模块 + `internal/` + depguard 或 go-arch-lint；Rust 用 workspace，加一个读 `cargo metadata` 的依赖方向检查。
5. 单文件超过 800 行告警，1,500 行失败（阈值是建议值，参考 gproxy 的 363k 行里仅 3 个文件超过 2,000 行）。
6. 先不拆多个 go.mod，等某模块真要被外部复用再拆。
### 7.3 最小接口（6 个）
核心路径复杂度：直通为时间 O(字节数)，每流空间 O(缓冲区)；转换多一次 O(字节数) 解析；候选扫描 O(候选数)。

**Go**
```go
package contract

type Protocol string // "openai.chat" | "openai.responses" | "anthropic.messages" | "gemini"

type Request struct {
	ID, Model, Session string
	Protocol           Protocol
	Stream             bool
	Header             http.Header
	Body               []byte // 只读；改写只能通过 Patch
}
type Patch struct { Off, Len int; With []byte } // 未触及的字节保持原样
type Target struct { UpstreamID, Model string; Protocol Protocol }
type Response struct { Status int; Header http.Header; Body io.ReadCloser }

// 仅当客户端协议与上游协议不同时使用。
type Codec interface {
	Pair() (client, upstream Protocol)
	EncodeRequest(ctx context.Context, r *Request, t Target) ([]byte, error)
	DecodeResponse(ctx context.Context, body []byte) ([]byte, error)
	NewStream() StreamCodec // 每个流一个实例，状态不共享
}
type StreamCodec interface {
	Push(frame []byte, emit func([]byte) error) error
	Close(emit func([]byte) error) error
}
type Upstream interface {
	ID() string
	Do(ctx context.Context, t Target, header http.Header, body []byte) (*Response, error)
}
type Router interface {
	Route(ctx context.Context, r *Request) ([]Target, error) // 有序候选
	Report(t Target, o Outcome)                              // 熔断反馈
}
type Filter interface { // 每请求一次，在 Router 之前；没有逐 chunk 钩子
	Name() string
	FailOpen() bool
	Apply(ctx context.Context, r *Request) ([]Patch, error)
}
type Observer interface { Observe(Event) } // 不得阻塞；队列满则丢弃并计数
type Store interface {
	Get(ctx context.Context, ns, key string) ([]byte, error)
	Put(ctx context.Context, ns, key string, val []byte) error
	AppendUsage(ctx context.Context, batch []Usage) error
}
```
**Rust**
```rust
pub struct Request {
    pub id: String, pub model: String, pub session: Option<String>,
    pub protocol: Protocol, pub stream: bool,
    pub headers: http::HeaderMap, pub body: bytes::Bytes, // clone 只加引用计数
}
pub struct Patch { pub range: std::ops::Range<usize>, pub with: bytes::Bytes }
pub struct Target { pub upstream_id: String, pub model: String, pub protocol: Protocol }
pub type ByteStream =
    std::pin::Pin<Box<dyn futures_core::Stream<Item = Result<bytes::Bytes, Error>> + Send>>;
pub struct Response { pub status: http::StatusCode, pub headers: http::HeaderMap, pub body: ByteStream }

pub trait Codec: Send + Sync {
    fn pair(&self) -> (Protocol, Protocol);
    fn encode_request(&self, r: &Request, t: &Target) -> Result<bytes::Bytes, Error>;
    fn decode_response(&self, body: &[u8]) -> Result<bytes::Bytes, Error>;
    fn new_stream(&self) -> Box<dyn StreamCodec>;
}
pub trait StreamCodec: Send {
    fn push(&mut self, frame: &[u8], out: &mut Vec<bytes::Bytes>) -> Result<(), Error>;
    fn close(&mut self, out: &mut Vec<bytes::Bytes>) -> Result<(), Error>;
}
#[async_trait::async_trait]
pub trait Upstream: Send + Sync {
    fn id(&self) -> &str;
    async fn call(&self, t: &Target, h: http::HeaderMap, body: bytes::Bytes) -> Result<Response, Error>;
}
#[async_trait::async_trait]
pub trait Router: Send + Sync {
    async fn route(&self, r: &Request) -> Result<Vec<Target>, Error>;
    fn report(&self, t: &Target, o: Outcome);
}
#[async_trait::async_trait]
pub trait Filter: Send + Sync {
    fn name(&self) -> &'static str;
    fn fail_open(&self) -> bool;
    async fn apply(&self, r: &Request) -> Result<Vec<Patch>, Error>;
}
pub trait Observer: Send + Sync { fn observe(&self, e: Event); }
#[async_trait::async_trait]
pub trait Store: Send + Sync {
    async fn get(&self, ns: &str, key: &str) -> Result<Option<Vec<u8>>, Error>;
    async fn put(&self, ns: &str, key: &str, val: &[u8]) -> Result<(), Error>;
    async fn append_usage(&self, batch: &[Usage]) -> Result<(), Error>;
}
```

以上签名是草案，**没有编译过**。用量统计由 `pipeline` 旁路扫描 SSE 尾部得到，不给 Observer 暴露 chunk。
### 7.4 协议转换复用谁
| 候选 | 许可证 | 可用性 |
|---|---|---|
| `switchyard-translation` 0.5.0（Rust） | Apache-2.0 | 已发布到 crates.io（2026-12-18）；src 15.5k 行；覆盖 Chat、Responses、Messages、Converse；**没有 Gemini** |
| `gproxy-protocol` 4.4.0（Rust） | MIT | 已发布；只是协议类型。gproxy 其余部分为 AGPL-3.0 |
| `axonhub/llm`（Go） | LGPL-3.0（`llm/LICENSE`） | 独立 go.mod、69.6k 行；没有 `llm/` 标签，且 `replace` 了 go-sse（`llm/go.mod:63`），引用方必须复制该 replace |
| `bifrost/core`（Go） | Apache-2.0 | 可引用，但会带入整个核心 |
| new-api `relaykit`（Go） | AGPL-3.0（`relaykit/README.md:297`） | 有传染性义务，谨慎 |

仅从复用看，Rust 更顺手：有已发布、宽松许可、边界干净的转换库。

## 8. 反方意见
1. **也许不该写网关。** CLIProxyAPI 加 agentgateway 已覆盖大部分需求，elainahub 可以只是配置、编排和面板。开工前应列出两者都做不到的具体需求；列不出就不写核心。
2. **sidecar 违背“最低资源”。** 多一个约 50 MB 的空闲进程，高峰可能到数 GB。只用 API key 的人应能完全不启动它。
3. **6 个接口仍可能过多。** `Filter` 目前没有必须的实现，`Store` 可能永远只有 SQLite。可先只留 `Codec`、`Upstream`、`Router`、`Observer`，等第二个实现出现再抽象。
4. **没有动态插件，每次改动都要等 Actions 出包。** 若频繁试验改写逻辑，嵌入 QuickJS/goja 会更快；axonhub、new-api、aisix 都选了 JS。
5. **不给 chunk 钩子会挡住一些功能**，例如流式脱敏、实时改写。需要时应加一个显式声明的接口，而不是预留。
6. **字节 Patch 有局限。** 多个 Filter 的区间会冲突，需要规定顺序应用并重算偏移。
7. **依赖 Switchyard 有版本风险**：0.x，升级可能破坏接口，且缺 Gemini。

## 9. 未能验证
- 所有延迟、内存数字均为第三方，没有在本机或目标机器测过。agentgateway、headroom 的常驻内存没有找到数据。
- CLIProxyAPI C ABI 插件的实际开销；动态库崩溃的后果为推断。
- 标“摘要”的来源没有读到原文；JetBrains 原文未读，alexrios.me 返回 403。
- bifrost `PreLLMHook` panic 是否有外层兜底；agentgateway 策略总序；mcpproxy-go 的规范版本。
- 两版 MCP 规范在 agentgateway 中的支持程度，只按版本字符串出现判断，没有跑一致性测试。
