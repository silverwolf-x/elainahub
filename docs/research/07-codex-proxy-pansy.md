# A 组报告：codex-proxy-rs、插件、pansy

> **与最终方案的关系。** 两条转换规则、头脱敏、双向依赖检查和队列字节上限被采纳。不拿这两个项目当底座，只抽功能。各仓库的 commit 见 [README.md](README.md)。文中 `tmp/` 下的脚本、数据库和克隆只留在本机，不在仓库里。文中 `PLAN.md` 和架构文档的行号指第一版规划。


日期：2026-12-27。方法：只读源码。没有编译，没有运行第三方代码。
来源版本：CPR `f292d403`，codex-proxy-plugins `b02d267a`，cpr-jzjc `546e761c`（v3.7.1），pansy `2c320118`，respan-gateway `1bfda572`。

标记：**自报** 是项目自己说的。**推断** 是我读代码得出的判断，没有运行证明。没有标记的，都有文件行号、网址或计数。

路径缩写：
- `CPR/` = codex-proxy-rs，`B/` = `CPR/backend/crates/`
- `J/` = cpr-jzjc，`PG/` = `pansy/crates/pansy-gateway/`，`PC/` = `pansy/crates/pansy-core/`
- `RS/` = `respan-gateway/crates/formats/conversation-http/`

## 0. 结论

| 问题 | 结论 |
|---|---|
| CPR 做底座？ | 不做。必须有 PostgreSQL 和 Redis，源码约 29.3 万行 |
| CPR 做旁路上游？ | 可以，但不需要专门支持。它只是一个普通上游 |
| CPR 的用处 | 零件和规则的来源（Apache-2.0） |
| pansy 做依赖？ | 不做。crate 没有发布，而且连着插件和桌面代码 |
| pansy 的用处 | 三段转换规则、兼容性测试的写法、错误判定词表（MIT） |
| 要不要插件系统 | 不要。检测器做成独立程序，只走 HTTP |

**会改动计划的六件事：**

1. 计划没有保存请求头和响应头的表。`request` 和 `attempt` 两张表都没有这一列（`docs/architecture.md:572-600`）。需求明确要求记录。
2. 检测“降智”要用的信号，必须在网关里顺手提取。事后补不回来。
3. respan 会丢掉 Codex 的 `custom` 工具，例如 `apply_patch`。计划的 5 个试验用例没有覆盖它（`PLAN.md:217`）。
4. respan 的签名不带来源，与计划“签名带来源”的规则冲突（`docs/architecture.md:462`）。
5. `elainahub connect` 会写客户端配置（`PLAN.md:142`），与“纯网关”冲突，应删除。
6. Gemini 入口排在第二阶段（`PLAN.md:143`），但需求把 Gemini CLI 列为客户端。

## 1. CPR 运行需要什么

| 项目 | 事实 | 证据 |
|---|---|---|
| 数据库 | PostgreSQL 18 和 Redis 8，健康后才启动 | `CPR/deploy/compose.yaml:10-14,45-49,87-91` |
| SQLite | 没有这个选项。后端源码搜 `sqlite`、`rusqlite` 无命中，只有 sqlx 的间接依赖 | `CPR/backend/Cargo.toml:65-67`，`Cargo.lock:4531` |
| 镜像 | linux/amd64 压缩后 72.1 MiB，不含 PG 和 Redis | 我读取 GHCR `latest` 清单并相加各层 |
| 发行包 | v3.69.0 linux_amd64 压缩包 29.1 MB | [发布页](https://github.com/zyycn/codex-proxy-rs/releases/tag/v3.69.0) |
| 空闲内存 | 没有写。只说 1 GB 同机部署可从某组参数“开始评估”，并声明不是保证（自报） | `CPR/deploy/README.md:1047-1050` |
| 依赖 | `Cargo.lock` 中 541 个包。pansy 271 个，respan 327 个 | 我用 rg 计数 |
| 源码 | 约 293,060 行 Rust，68 个 SQL 迁移 | 我用 wc 计数 |

计划的二进制上限是 20 MB（`docs/architecture.md:745`）。CPR 压缩后已经超过它。包里是否含前端文件，我没有拆开看。

**协议和账号。** 入口有 Responses、Messages、GenAI、Chat。原生请求只去同协议的上游，只有 Chat 会被转换（`CPR/docs/architecture.md:483-501`）。所以“Claude Code 用 OpenAI 模型”这条路，CPR 不支持。账号有 OpenAI、xAI、Antigravity 三种 OAuth，加 API key（同文件 19、533 行）。没有 Claude OAuth。

**为什么不做底座（推断）：**
- PG 和 Redis 与“单文件、单进程、低内存”直接冲突。
- 换掉存储等于重写 `gateway-store` 的 44,716 行，还有写在 Redis Lua 里的租约规则。
- 多租户、计费账本、多节点，一个人用不到。
- 所有 crate 都是 `publish = false`（`CPR/backend/Cargo.toml:24`），不能当库引用。

**旁路上游。** 想用 OAuth 账号时，可以自己跑 CPR 或 CLIProxyAPI，在 elainahub 里填一个上游地址。核心代码不用改。CPR 还要带两个数据库，因此 CLIProxyAPI 更轻（推断，没有实测内存）。

## 2. crate 边界怎么守

CPR 用一个测试文件守边界：`CPR/backend/apps/gateway/tests/architecture.rs`。

| 检查 | 行 | 我们要不要 |
|---|---|---|
| 冻结全部内部依赖边，与 `cargo metadata` 双向比对，多一条或少一条都失败 | 604-661，1001-1041 | **要** |
| 冻结适配器 crate 的公开模块名单 | 566-595，717-744 | **要** |
| core 不得依赖 HTTP、数据库、Redis、Provider | 55-71 | 要，已被上面的边表覆盖 |
| Provider 之间不互相依赖 | 524-537 | 同上 |
| 用 `syn` 解析 core 内部模块的依赖环 | 74-199 | 不要。我们用小 crate 分开，编译器已经管住 |
| 文件布局和测试镜像规则 | 747 起 | 不要。规则多，收益小 |

它自己承认：这个检查不能代替 Rust 的名称解析（`CPR/docs/architecture.md:269-270`）。

计划的 `xtask arch` 只写了“多一条依赖就失败”（`docs/architecture.md` 第 5 节）。应改成双向：表里有而代码里没有，也失败。这样表不会过期。

## 3. 插件系统

### 3.1 它怎么工作

| 方面 | 做法 | 证据 |
|---|---|---|
| 进程 | 每个插件一个原生子进程。同一系统用户，没有沙箱 | `B/gateway-host/src/process.rs:100-112` |
| 权限 | 清单固定 `trustedProcess`，不接受 `permissions` | `B/gateway-plugin/sdk/docs/manifest.md:121-125` |
| 通信 | stdio 上的自定义二进制帧，RPC v9。宿主只接受 v9 | `sdk/README.md:191` |
| 能力 | 11 种，每种只支持一个版本。middleware 只认 7，scheduler 只认 4 | `B/gateway-plugin/runtime/plugin-host-compatibility.json` |
| 崩溃 | 失败 3 次熔断，稳定 60 秒才恢复 | `runtime/src/generation/restart_circuit.rs:21-28` |

### 3.2 插件看到什么，在不在热路径

| 钩子 | 热路径 | 看到的数据 | 失败时 |
|---|---|---|---|
| middleware（http、request、attempt 等阶段） | **在**。请求要等子进程回答 | 完整的头、正文、SSE 帧。认证头和 Cookie 也不过滤（`sdk/docs/capabilities.md:586`） | 容量满时返回 503，绝不跳过（`sdk/README.md:90`） |
| scheduler、model_router、retry_policy | **在** | 候选账号、模型 | 按声明拒绝或交回内置逻辑（`sdk/src/capability.rs:113-117`） |
| observer | 不在。队列满了就丢，并计数（`runtime/src/adapter/observer.rs:161-325`） | 入口请求信息、编号、模型、用量、终态 | 不影响响应 |

**关键缺口。** observer 的 `RequestCompleted` 没有上游响应头，没有上游声明的模型，也没有 `top_p`（`sdk/src/call/observation.rs:174-200`）。所以 cpr-jzjc 只能把检测器挂在 `attempt` 中间件上，进入热路径（`J/plugin.json:12`）。这是事件字段给少了造成的，不是检测本身需要。

### 3.3 版本兼容的代价

- cpr-jzjc 的 CHANGELOG 有 55 行兼容表，多数只适配很窄的宿主区间（`J/CHANGELOG.md:5-65`）。
- 3.4.0 到 3.7.0 五个版本声明支持 3.70.0，实际只能用于 RC1 和 RC2。原因是 RC3 去掉了 middleware v6（`J/CHANGELOG.md:12`）。
- v1.9.0 时宿主只认 RPC v7，旧包全部失效（`J/docs/releases/v1.9.0.md:3`）。现在是 v9。
- 官方示例仓库也没有跟上。它写的是协议 v7、中间件 v6、调度 v3（`codex-proxy-plugins/README.md:35`），当前宿主是 9、7、4。
- 文档承诺至少 7 个正式版本的兼容窗口（`sdk/docs/manifest.md:51`），兼容文件里却每项只有一个版本。

### 3.4 检测器读什么信号

来自 `J/backend/src/passive.rs`（MIT）：

- 响应头 `x-codex-safety-buffering-enabled` 和 `-faster-model`（222-281 行）。
- `response.created` 等事件里第一个 `top_p` 和 `model`（283-309 行）。先用字节搜索 `top_p`，命中才解析（310-313 行）。
- 客户端自己有没有设置 `top_p`（346-365 行）。设置了就不能当信号。
- 第 1 至 2 行的原则：命中只触发一次主动测试，**从不直接下结论**。

这些信号只对 Codex 后端有意义。它们是否真能说明降智，我没有验证。

### 3.5 一个人够用的最小版本（推断）

不做插件接口，不做 RPC。分成三段：

1. 网关把每次尝试的事实记下来：两边的头、声明的模型、首个 `top_p`、客户端是否设了 `top_p`、用量、耗时。
2. 检测器是独立程序。它用管理 API 读记录，用自己的客户端密钥从正常端口发探测题。
3. 结论先只由检测器自己保存和展示，不自动影响路由。

好处：检测器崩溃、升级、删除，都不碰热路径。接口只有一个 JSON，字段只增不改。

它需要一个小功能：探测请求能指定上游和密钥，否则题目会被故障转移到别处。见 R5。

## 4. 账号处理

| CPR 的规则 | 证据 | 对自有密钥有用吗 |
|---|---|---|
| 冷却可以只针对一个模型，不冻结整个账号 | `CPR/docs/architecture.md:568` | 有。计划已有 |
| 冷却绑定凭据版本。换了密钥，旧请求的失败不再算 | `B/providers/openai/src/credential/selector/scheduling.rs:739-742` | **有，计划没写** |
| 指定的代理失效时，不改走直连 | `CPR/docs/architecture.md:194` | **有，计划没写** |
| 分组为空就是空，不等于全部账号 | 同文件 556-558 | 有。客户端密钥限制上游时同理 |
| 按额度重置时间排序，快过期的先用 | 同文件 580；`B/gateway-core/src/account/scheduling.rs:209-246` | 只对有周期额度的套餐有用，以后再说 |
| 失败率滑动平均加评分选号 | `B/gateway-core/src/account/selection.rs:322-324` | 不要。计划第 9 节已排除 |
| 并发和 RPM 租约放在 Redis | 同文档 632-664 | 规则有用，用进程内计数即可 |
| 每账号代理支持 http、https、socks5、socks5h，Debug 输出脱敏 | `B/gateway-core/src/account/proxy.rs:18-88` | 有 |
| OAuth 刷新、设备身份、伪装请求形态 | `B/providers/openai/src/credential/refresh.rs` | 不要。计划第 17 节已排除 |

## 5. 请求头和响应头

**转发。** CPR 用拒绝名单。去掉逐跳头、`Host`、长度和编码头，去掉 `cf-*`、`x-forwarded-*`、`x-stainless-*`、`sec-fetch-*` 等环境头，再去掉 `Connection` 里点名的头（`B/gateway-protocol/src/http.rs`，`B/gateway-api/src/data_plane/headers.rs:11-79`）。凭据头单独处理（`B/gateway-protocol/src/request.rs:15-20`）。

**记录。** `B/gateway-core/src/diagnostics/capture.rs:190-249` 分三档：

| 档 | 判断 | 保存 |
|---|---|---|
| 秘密 | 名字含 authorization、cookie、api-key、token、secret、password、attestation | `<redacted>` |
| 安全 | 固定的 22 个名字 | 原文，最多 256 字符 |
| 未知 | 其余全部 | 只有长度和 SHA-256 |

最多记 64 个头，名字最长 96 字符。保留同名多值。

**这个分档不能照抄。** 安全名单里没有 `x-codex-safety-buffering-*`，也没有常见的限流余量头。照抄的话，检测器要用的头只剩哈希。我们要反过来：未知头保存原文，秘密头只记“出现过”和长度。代价是新出现的秘密头可能漏网，所以秘密规则用“名字包含”，不用精确匹配（推断）。

**原始转储。** CPR 有完整报文开关，默认关闭（`CPR/deploy/README.md:778-781`），里面含凭据。建议不做这个功能。

## 6. CPR 的热路径

以单机、OpenAI 账号、已绑定会话的请求为例，发出上游请求之前要等：

| 顺序 | 动作 | 存储 | 证据 |
|---|---|---|---|
| 1 | 客户端并发和 RPM 准入 | Redis | `B/gateway-core/src/engine/execution/service.rs:1476-1503`，`B/gateway-store/src/redis/client_admission.rs:305-338` |
| 2 | 预算登记 | PG | `service.rs:884-891` |
| 3 | 查会话绑定 | Redis | `scheduling.rs:911-914` |
| 4 | 读候选账号 | PG | `scheduling.rs:641-680,961-968` |
| 5 | 读账号和模型冷却 | Redis，1 到 2 次 | `scheduling.rs:1140,725-726` |
| 6 | 读在途数和调度状态 | Redis | `scheduling.rs:1149-1155` |
| 7 | 重读凭据 | PG | `scheduling.rs:1535-1543,768-771` |
| 8 | 取得账号租约 | Redis | `scheduling.rs:1564-1580` |
| 9 | 写回会话绑定 | Redis | `scheduling.rs:1637-1646` |

合计约 **3 次 PG、6 到 7 次 Redis**，大多串行（读代码计数，推断）。启用预算端口时才有第 2 步。首次请求还会读额度。集群模式更多。我没有测延迟。

**用量怎么落库。**
- 观察数据：有界队列，4,096 条加 64 MiB，另给关键记录留余量。最多 5 条写入通道。满了就丢并计数。每条通道逐条写，不重试（`B/gateway-store/src/postgres/execution_buffer.rs:21-26,532-640`）。
- 费用：单独的队列，按请求编号幂等，失败重试。进程退出时未写的可能丢失（`CPR/docs/architecture.md:680`）。

**对我们的意义。** 计划的热路径是零数据库调用，应当写成硬性规则并在压测里检查。值得借的是“条数和字节双上限，关键记录有保留份额”。计划的遥测队列已有 4,096 条上限（`docs/architecture.md:331`），但没有字节上限。加上头以后单条会变大，需要补。

## 7. pansy

### 7.1 能不能当 crate 用

不能。
- `publish = false`（`pansy/Cargo.toml:9-13`），只能用 git 依赖或复制源码。
- `pansy-gateway` 依赖 `pansy-core`、`pansy-mask`、`pansy-plugins`（`PG/Cargo.toml`）。后者要在 Bun 上跑插件（自报，`pansy/README.md`）。
- 协议枚举定义在 `pansy-core`（`PG/src/proto/mod.rs:15`）。`pansy-core` 又带着订阅登录和配置文件读写。
- 可以单独搬走的只有 `ir.rs`、`proto/`、`sse.rs`，共约 4,900 行，MIT。

安装包 28 到 40 MB，包含桌面窗口（[发布页](https://github.com/pansy-ai/pansy/releases/tag/pansy-v0.1.7)）。内存没有写。

### 7.2 账号和热路径

| 方面 | 事实 | 证据 |
|---|---|---|
| 密钥 | 一个上游多把密钥，按顺序试。休息中的排最后 | `PG/src/route.rs:458-471` |
| 冷却 | 分“整把密钥”和“密钥加模型”，存在进程内存 | `PG/src/route.rs:59-93` |
| 会话粘性 | 没有。两个 crate 里搜 affinity 和 sticky 无命中 | 我用 rg 搜索 |
| 代理 | 账号优先，其次上游，再次全局。每个代理一个客户端 | `PG/src/server.rs:949-954`，`upstream.rs:18-40` |
| 数据库 | 没有。每次请求检查多个配置文件的修改时间，再加一把锁 | `PC/src/config.rs:184-202` |
| 直通 | **不是字节直通**。正文先解析成 JSON，克隆后再序列化。直通时也会多做一次完整转换解析 | `PG/src/server.rs:532-543,650,847,963` |
| 用量 | 每请求一行 JSONL，在异步线程里同步打开并写文件 | `PC/src/usage.rs:87-95`，`server.rs:154` |
| 请求头 | 直通时只带 `anthropic-version`、`anthropic-beta`、`user-agent` | `PG/src/upstream.rs:140-204` |
| 流式响应头 | 重新生成。上游的限流头和 `x-codex-*` 到不了客户端 | `PG/src/server.rs:1330-1335` |
| 头记录 | 没有 | `PC/src/usage.rs:18-65` |

README 说同协议请求“原样通过”（自报）。内容大体如此，字节不是。计划的字节直通更好，不要学它。

### 7.3 转换质量：pansy 对 respan

| 能力 | pansy | respan |
|---|---|---|
| Codex 的 `custom` 工具 | **保留**。转成带 `input` 字段的函数，回来再还原（`PG/src/proto/responses.rs:78-101,582-606`） | **丢弃**。只认 `function`（`RS/src/responses/request/settings.rs:131-134`）。历史里的 `custom_tool_call` 也变成私有内容（`read.rs:145-155`），别的协议不写（`RS/README.md:32-34`） |
| 签名来源 | **有**。写成 `pansy:厂商:签名`，只还给原厂商（`PG/src/proto/mod.rs:166-201`） | **没有**。类型是裸字符串（`kinds/conversation/src/lib.rs:356-361`）。Responses 的密封内容会被写成 Anthropic 的 `signature`（`read.rs:296-298`，`RS/src/anthropic/mod.rs:226-231`） |
| `cache_control` | 丢弃，搜索无命中 | 文本块保留，工具上的丢弃（`RS/README.md:253-268`） |
| PDF 等文档 | 静默丢弃（`PG/src/proto/anthropic.rs:192-198`） | 支持 |
| 结构化输出、`top_k`、网页搜索 | 转换时没有对应字段（`PG/src/ir.rs:10-27`） | 支持 |
| 缺 `max_tokens` 时 | 32,000（`anthropic.rs:10`） | 4,096（`RS/src/anthropic/mod.rs:80`） |
| 丢失时报告 | 静默（推断，读取器直接跳过） | 静默（`RS/README.md:34`） |
| 测试 | 13 类请求、4 类回答，四协议互转成表 | 转换 crate 内 302 个测试函数（我计数） |

**判断：** respan 覆盖更宽，继续当首选。pansy 在两个点上更对，正好是 Codex 和 Claude Code 混用会踩的点。把 pansy 的这两条规则补在 respan 外层。

**pansy 的测试写法值得学**（`PG/tests/compat.rs`）。每个能力用四种协议各手写一份样本，走“读入、写出、再读回”，结果生成 `docs/compat.md`。代码与表不一致，测试就失败。它的弱点是：用自己的读取器检查自己的输出，也不和真实上游核对。

## 8. 建议

每条都写明归属、接口、删改时不动什么。只有 R4 新增程序。其余都在现有 crate 内，依赖图不加边。
`HeaderLog`、`Signals`、`Pin` 只是数据类型，放在 `elaina-contract`，逻辑归下表的模块。

| 编号 | 做什么 | 来源 | 唯一归属 | 对外接口 | 删改时不动 |
|---|---|---|---|---|---|
| R1 | 头分类与脱敏。秘密只记名字和长度，其余记原文，带条数和字节上限 | CPR `capture.rs:190-249`，规则反转 | `elaina-wire` | `fn header_log(&HeaderMap) -> HeaderLog`，纯函数 | 转发逻辑、存储、路由 |
| R2 | 头记录表。四个方向：客户端进、上游出、上游回、客户端回。单独保留 7 天 | 需求；CPR 只作反例 | `elaina-telemetry` | 仍用 `Observer::record`，记录里加可空字段。查询加 `headers(id)` | relay 流程、用量表、价格 |
| R3 | 提取声明模型、首个 `top_p`、客户端是否设 `top_p`。先搜字节，命中才解析，取到即停 | cpr-jzjc `passive.rs:283-365` | `elaina-wire` | `SignalScan::push(&[u8])`、`finish() -> Signals` | 用量提取、转换、存储结构（存一列 JSON） |
| R4 | 降智检测器。被动命中只触发主动测试 | cpr-jzjc `passive.rs:1-2` | 新的可选程序 `apps/elaina-probe` | 只用管理 API 和正常入口，不引用任何内部 crate | 网关全部代码。删掉目录即可 |
| R5 | 指定上游和密钥。只对有此权限的客户端密钥开放，命中后不转移 | 为 R4 服务，CPR 有类似的固定账号诊断 | `elaina-route` | `RouteQuery.pin: Option<Pin>` | 冷却、判定表、上游 |
| R6 | 签名加来源标记，只还给原厂商。直通时先搜标记，没有就不改字节 | pansy `proto/mod.rs:134-201` | `elaina-translate` | `Translator` 加 `scrub(protocol, Bytes) -> Bytes` | wire、route；无标记的直通请求 |
| R7 | `custom` 工具转函数，再转回 | pansy `responses.rs:78-101,582-606` | `elaina-translate` | 无新接口，内部前后处理 | 全部其他 crate。respan 支持后删掉 |
| R8 | 兼容表由测试生成 | pansy `tests/compat.rs` | `elaina-translate` 的测试 | 生成一份文档 | 发布产物 |
| R9 | 依赖边双向比对，加公开模块名单 | CPR `architecture.rs:566-661` | `xtask` | `xtask arch` | 全部运行代码 |
| R10 | 冷却键带凭据版本 | CPR `scheduling.rs:739-742` | `elaina-route` | `HealthKey` 加版本字段 | 判定表、上游、配置格式 |
| R11 | 遥测队列在 4,096 条之外再加字节上限。满了先丢头，再丢明细，用量照旧并入汇总 | CPR `execution_buffer.rs:21-26` | `elaina-telemetry` | 不变，`dropped()` 已有 | 调用方 |
| R12 | 指定代理失败不改直连 | CPR `architecture.md:194` | `elaina-upstream` | 不变，返回 `NotSent` | 路由照常换候选 |
| R13 | 从错误正文读恢复时间；识别中英文额度词 | pansy `upstream.rs:246-325` | `elaina-wire` | 并入现有错误归一化 | 判定表 |

R3 有一个限制：`response.created` 会带回很长的说明文字。扫描要有字节上限，并进压测。
R11 的具体数值要按我们的内存目标另定。CPR 的 64 MiB 超过我们 25 MiB 的空闲上限，不能照抄。
R13 的词表可能误判。`credit`、`balance` 这类词很宽，只应在 400、402、429 上使用。

**计划文字要改的地方：**
- 删除 `connect` 写配置（`PLAN.md:142`）。界面上只显示可复制的片段，这部分计划已有（`docs/architecture.md:683`）。
- Gemini 入口的**同协议直通**提到 v0.1。跨协议转换留在第二阶段。
- G1 的转换试验加两例：`custom` 工具往返、跨厂商签名。原有门槛是“5 个中 2 个以上无法修补就换库”（`PLAN.md:383`）。这两例都能在外层修补（推断）。
- 第 16 节的日志白名单与“记录请求头”要写清关系：白名单管程序日志，R1 管头记录表。

## 9. 没有证明的事

- CPR 和 pansy 的空闲内存、附加延迟。两边都没有公布，我没有运行。
- CPR 热路径的存储次数来自读代码，没有抓包。
- respan 丢 `custom` 工具、混用签名，来自读代码和它的文档。没有跑样例。必须在 G1 用 Actions 证实。
- Anthropic 收到别家签名会不会报错，没有实测。respan 的注释说 Anthropic 会拒绝未签名的推理。
- R2 的磁盘占用没有算。头的大小因客户端而异，要用真实流量量一次。
- `top_p` 和安全缓冲头能否代表降智，没有独立证据。
- CPR 发行包内是否含前端，没有拆包。
