# C. axonhub：延迟、转换质量、许可证

> **与最终方案的关系。** 十四条防慢规则和功能抽取表被采纳。`llm/` 是 LGPL-3.0，只学行为，不翻译代码。各仓库的 commit 见 [README.md](README.md)。文中 `tmp/` 下的脚本、数据库和克隆只留在本机，不在仓库里。文中 `PLAN.md` 和架构文档的行号指第一版规划。


日期 2026-12-27。只读源码和 GitHub 数据，没有运行 axonhub，也没有编译任何克隆。

标记：**自报**＝issue 或 PR 作者的数字，我没有复现。**推断**＝由代码或数字推出，没有实测。没有标记的行号都是我读过的代码。

路径缩写（都在 `tmp/ref/axonhub` 下，HEAD `19146b4`，2026-12-25）：`orch/`＝`internal/server/orchestrator/`，`biz/`＝`internal/server/biz/`，`api/`＝`internal/server/api/`，`tf/`＝`llm/transformer/`。

## 0. 结论

| 你的说法 | 判断 | 依据 |
|---|---|---|
| 网关额外延迟很长 | **部分路径成立，不是每个请求都慢** | 转换层把推理攒到签名到达才发：同一上游 1.0 s 变 46.3 s（[#2641](https://github.com/looplj/axonhub/issues/2641)，自报）。另一条路径首 token 只多约 50 ms（[#3197](https://github.com/looplj/axonhub/pull/3197)，自报） |
| 协议转换做得好 | **覆盖面和维护成立，保真有硬伤** | 90 天 165 次提交，291 个测试文件。但它会随机伪造 thinking 签名（`tf/anthropic/inbound_stream.go:77-80`） |

三个要点：

1. **最新发布版 v1.0.0-rc.6 仍有推理缓冲。** 修复 [#3225](https://github.com/looplj/axonhub/pull/3225) 在它之后 9 个提交。rc.6 的 `responses/inbound_stream.go:71,548-551` 还在往 `pendingReasoning` 里攒。
2. **HEAD 也没修全。** Responses 上游 → Claude 客户端仍然缓冲（见 1.4）。
3. **我们选的 respan 也有两个缺口**：发往 Chat 上游时丢掉历史推理；把别家签名当成自己的发给 Responses。两个都用我们自己的独立模块补（第 4 节）。

## 1. 延迟：一次流式请求的全过程

### 1.1 发往上游之前（全部同步）

| 步骤 | 做什么 | 位置 |
|---|---|---|
| 中间件 | 全局 5 个，API 组 8 个 | `internal/server/routes.go:69-77,246-257` |
| 鉴权 | 查缓存，未命中查库 | `biz/api_key.go:1028` |
| Trace | 缓存 1 分钟；未命中 SELECT，可能 INSERT | `biz/request_identity_cache.go:38`，`biz/trace.go:74-95` |
| Claude Code trace | 默认开，多读一遍完整请求体 | `internal/server/middleware/trace.go:192-202` |
| 系统设置 | 7 项，内存缓存 5 分钟 | `orch/request_settings.go:26-50` |
| 管道 | 约 30 个中间件，分 9 个阶段遍历 | `orch/orchestrator.go:318-407` |
| 入站解析 | 整个 JSON 反序列化成统一结构 | `tf/openai/inbound.go:53` |
| 配额 | **仅当密钥设了配额**：每请求对 `usage_logs` 做 COUNT 和 SUM，无缓存 | `orch/quota.go:25-30`，`biz/quota.go:87-116` |
| 选渠道 | 内存计算，没看到查库；有互斥锁 | `orch/load_balancer.go:149,294-334` |
| **存请求** | 事务一：正文分块、SHA-256、INSERT、提交 | `biz/request.go:438-614` |
| 更新 trace | 单独一次 UPDATE | `biz/request.go:597-607` |
| 出站编码 | 整个 JSON 再序列化 | `orch/outbound.go:658-786` |
| **存执行记录** | 事务二：上游版正文再存一份 | `biz/request.go:617-784` |
| 限流 | 渠道并发和 RPM 排队 | `orch/orchestrator.go:394-398` |

- 正文 ≥32 KiB 时切成 4–64 KiB 的块（`biz/request_body_chunks.go:37-41`）。
- 按代码数，Postgres 上一次请求在发送前约有 **11 次数据库往返**（我的计数，未抓包）。
- 写库失败会让请求失败，不只是变慢。
- **直通默认关闭**（`biz/system.go:1921-1932`）。打开后仍先做完整转换，再丢掉结果（`orch/pass_through.go:211-293`）。

### 1.2 首字节之前

- 默认开启重试（`biz/system_default.go:79-89`）。流会先预读到第一段有意义的内容，之前连响应头都不发（`llm/pipeline/stream.go:205-302`，`api/chat.go:132,328`）。上限 1,024 个事件或 8 MiB。
- 每次失败重试固定等 **1,000 ms**（`llm/pipeline/pipeline.go:396-406`）。

### 1.3 每个分块，以及结束之后

| 阶段 | 工作 | 位置 |
|---|---|---|
| 每块 | 复制字节 | `llm/httpclient/decoder.go:387` |
| 每块 | 反序列化一次，序列化一次 | `tf/anthropic/outbound_stream.go:125`，`inbound_stream.go:510` |
| 每块 | 三个结束事件跟踪器各扫一遍 | `orch/outbound.go:143-171`，`orch/inbound.go:112-133`，`api/chat.go:344` |
| 每块 | 上下游事件各存一份在内存，**关闭“保存分块”也照样攒** | 同上 |
| 每块 | 写客户端时持锁，逐个 flush | `orch/stream_lifecycle.go:215-234` |
| 结束后 | 重新解析全部分块来聚合，做两遍 | `orch/outbound.go:387`，`orch/inbound.go:455` |
| 结束后 | 3 次写库：用量、执行、请求（含响应正文和头） | `biz/usage_log.go:192`，`biz/request.go:913-1007,1284-1386` |

每块没有数据库操作。结束事件先送达客户端，再写库；但连接和渠道并发名额要等写完才释放（`api/chat.go:164-174`，`orch/inbound.go:311-315`）。

默认值：保存请求体开，保存响应体开，保存分块关（`biz/system_default.go:71-77`）。数据库是 SQLite WAL（`conf/conf.go:337`），没有设 `synchronous`，因此应为 FULL（推断）。

### 1.4 HEAD 残留的缓冲

- `tf/openai/responses/outbound_stream.go:585-606`：每个推理增量都带上条目 ID。
- `tf/anthropic/inbound_stream.go:657-660`：只要有条目 ID，就只存进 `pendingReasoningContent`，不输出。
- 同文件 `:739-740` 和 `closeThinkingBlock`：条目完成或下一个块开始时才一次吐出。

所以 **Claude Code 经 axonhub 用 GPT 时，整段思考期间看不到推理**。这是读代码得出的，没有实跑。

### 1.5 GitHub 上的数字（全部自报）

| 来源 | 数字 | 说明 |
|---|---|---|
| [#2641](https://github.com/looplj/axonhub/issues/2641) | 直连 1.0–1.5 s；经 Responses 出站 **46.3 s**；经 Chat 出站 1.4 s | 缓冲来自 [#2054](https://github.com/looplj/axonhub/pull/2054) |
| [#3224](https://github.com/looplj/axonhub/issues/3224) | 首段约 2 s，之后静默 **300 s** 超时 | #3225 修复 |
| [#3246](https://github.com/looplj/axonhub/pull/3246) | 数据库跨主机：3.85–4.63 s；同机房：1.21–2.66 s | 样本很小，上游也有波动；PR 未合并 |
| [#3301](https://github.com/looplj/axonhub/pull/3301) | 请求侧转换：1 KB 24 µs，200 KB 2.67 ms | PR 未合并。**转换的 CPU 只有毫秒级** |
| [#3141](https://github.com/looplj/axonhub/issues/3141) | 90 GB SQLite 自动 VACUUM，全站卡住 1 小时以上 | 请求挂 3,600 s 后返回 401 |
| [#1230](https://github.com/looplj/axonhub/issues/1230) | `database is locked` 变成“密钥无效” | 存储故障伪装成鉴权错误 |

反例：[#1763](https://github.com/looplj/axonhub/issues/1763) 的 2 分钟首字是报告者自己的代理配错。[#1638](https://github.com/looplj/axonhub/issues/1638) 说每个请求多 10 秒，没有找到原因。仓库没有开 Discussions。

### 1.6 我的模拟：发送前的写库要多久

用 Python sqlite3 按 axonhub 的语句顺序重放（事务一、UPDATE、事务二）。**这不是 axonhub 本身**，只计数据库时间，跑了两遍。

| 场景（本机） | FULL p50 | NORMAL p50 | 最坏一次（FULL） |
|---|---|---|---|
| 4 KB 正文 | 5.0–6.0 ms | 0.12–0.13 ms | 18 ms |
| 200 KB，历史增长（大半去重） | 6.6–6.9 ms | 0.7–0.8 ms | 16 ms |
| 200 KB，全新 | 7.6–7.7 ms | 1.2 ms | 44 ms |
| 1 MB，全新 | 29–31 ms | 22–24 ms | 53 ms |
| 200 KB，8 个写者连续写 | 7.6–7.8 ms | 1.7–1.9 ms | **1.5–2.5 s** |

参照：入队一条记录 p50 0.1 µs。

- 小正文时，FULL 与 NORMAL 的差主要来自 3 次提交各自刷盘。
- 本地健康磁盘上，写库只有几毫秒。**它解释不了秒级延迟**，除非出现写锁争用、远程数据库或超大库。
- 8 个写者之间没有停顿，比个人使用更苛刻。

脚本 `tmp/bench/axonhub_presend/sim.py`，结果 `results.txt`。整个目录 587 MB，按要求保留。

### 1.7 根因排序

| 名次 | 根因 | 量级 | 证据强度 |
|---|---|---|---|
| 1 | 转换层等签名才放出推理 | 数十秒到 300 s | **已证实**：代码 + 自报数字 + 修复 PR。HEAD 仍剩一条路径 |
| 2 | 数据库争用、膨胀、VACUUM | 秒到小时 | **已证实**：#3141、#1230；模拟出现 1.5–2.5 s 尾部 |
| 3 | 发送前两次同步事务，外加远程数据库 | 本地几毫秒；远程＝11×往返 | 代码**已证实**；秒级影响只有自报 |
| 4 | 失败重试固定等 1 s | 每次 1 s | 代码**已证实**；频率未知 |
| 5 | 预读期间不发响应头 | 取决于上游首个内容 | 代码**已证实**；体感影响是推断 |
| 6 | 设了配额时每请求聚合 | 随日志表增长 | 代码**已证实**；没有数字 |
| 7 | 重复 JSON 转换、内存累积 | 毫秒级 | 自报 |

另外，它显示的首字时间很可能**不含**第一次写库：计时钩子在存请求之后、存执行之前（`orch/orchestrator.go:380,386`，推断）。看面板发现不了这部分。

## 2. 转换质量

### 2.1 axonhub `llm/`

- **结构**：以 OpenAI Chat 为原型的统一结构，加每家的 `Inbound` 和 `Outbound`。流是拉取式。近 30 个供应商目录。
- **规模**：非测试 69,591 行，测试 107,791 行，1,894 个 `func Test`，146 个测试数据文件。
- **纯度**：不引用数据库；但 87 个非测试转换文件引用 `net/http`，不是纯库。
- **维护**：90 天 165 次提交，51 位作者。fix 114，feat 27。约 69% 是修 bug，说明活跃，也说明问题多。
- **签名**：没有签名就用随机 UUID 充数（`tf/anthropic/inbound_stream.go:299,412`，`inbound_convert.go:588`）。下一轮这段思考会被整段丢弃，见仍未合并的 [#3257](https://github.com/looplj/axonhub/pull/3257)。
- **cache_control**：处理最细。上限 4 个，超出裁剪，区分 1 小时和默认时长（`tf/anthropic/ensure_cache_control.go:11,21-75`）。但它会**主动注入**断点。
- **用量**：转 Claude 时从输入里减去缓存读写，避免重复计（`tf/anthropic/usage.go:94-110`）。
- **截断**：流干净结束却没有停止原因时，Claude 编码器会补一个 `end_turn`（`inbound_stream.go:530-573`）。外层另有检查（`orch/stream_outcome.go:132`），合起来的效果没有验证。

未关闭的转换问题：[#3282](https://github.com/looplj/axonhub/issues/3282) Gemini 丢结束原因；[#2303](https://github.com/looplj/axonhub/issues/2303) Responses→Chat 丢工具；[#2044](https://github.com/looplj/axonhub/issues/2044) 子代理必须开直通才能用；[#3185](https://github.com/looplj/axonhub/pull/3185) 工具结果缺内容；[#3111](https://github.com/looplj/axonhub/pull/3111) 缓存写入漏计。

作者自己在 #2054 里说，现在转换的价值越来越低，多数上游已提供三种格式。**这支持我们“直通优先”。**

### 2.2 六个方案对比

提交数是 2026-09-28 起、只算转换目录。

| | respan 0.3.0 | Switchyard | pansy `ir.rs`+`proto/` | codex-proxy-rs | CLIProxyAPI | axonhub `llm/` |
|---|---|---|---|---|---|---|
| 语言 | Rust | Rust | Rust | Rust | Go | Go |
| 协议 | 四种 + Bedrock | Chat、Responses、Messages、Converse；**无 Gemini** | 四种 | **入口只有 Chat**，转到另三种 | 四种 + 多种私有 | 四种 + 近 30 家 |
| 无 IO | 是 | 是 | 这两处是；整个 crate 含 axum、reqwest | 是 | 否，签名在全局缓存 | 否 |
| 许可证 | MIT 或 Apache-2.0 | Apache-2.0 | MIT | Apache-2.0 | MIT | **LGPL-3.0** |
| 能否直接依赖 | crates.io | crates.io | 只能抄代码 | `publish=false` | 不能 | 不能 |
| 提交 / 作者 | 125 / 14 | 83 / 14 | 9 / 1，11-21 后没动 | 70 / 3 | 327 / 8 | 165 / 51 |

### 2.3 十五个缺陷的保真度

编号见 `docs/research/01-protocol.md` 第 4 节。结论来自**读代码**，没有跑测试。“—”＝不适用，“?”＝没查清。

| # | 缺陷 | respan | Switchyard | pansy | codex-proxy | CLIProxy | axonhub |
|---|---|---|---|---|---|---|---|
| 1 | thinking 签名 | 部分 a | 好 b | 好 c | 缺 d | 部分 | **缺，伪造** |
| 2 | Gemini 签名 | 好 e | — | 好 c | 占位符 | 好 | 好 |
| 3 | 回传 reasoning_content | **缺** f | 部分 g | 好 h | — | 好 i | 好 j |
| 4 | 推理字段名 | 部分 | 好 g | 部分 | ? | 好 | 部分 |
| 5 | 流被缓冲 | 好 | ? | 好 | ? | 部分 k | **部分** |
| 6 | 块位置 | 好 | 部分 g | ? | — | ? | 部分 |
| 7 | 工具配对 | ? | ? | ? | ? | ? | 部分 |
| 8 | 并行工具 | 好 l | 好 l | **部分** l | ? | 好 k | 部分 |
| 9 | schema 和顺序 | ? | ? | ? | ? | ? | 部分 |
| 10 | cache_control | 部分 m | 只留顶层 | **缺** m | 只留工具 | 好 | 好 |
| 11 | 事件顺序 | 好 | ? | ? | ? | ? | ? |
| 12 | completed 快照 | ? | ? | ? | ? | ? | ? |
| 13 | 截断 | 好 n | 好 n | 好 n | 好 n | 执行层处理 | 部分 |
| 14 | 用量 | 好 | ? | 部分 | ? | ? | 部分 |
| 15 | 未知字段 | 部分 o | 好，有诊断 | 缺 | 好，直接报错 | ? | 部分 |

证据（respan 在 `crates/formats/conversation-http/src/`，Switchyard 在 `crates/switchyard-translation/src/`，pansy 在 `crates/pansy-gateway/src/`，codex-proxy 在 `backend/crates/gateway-protocol/src/chat_completions/`）：

- **a** 本家逐字保留；但 `responses/request/write.rs:268` 注明：任何签名都当成 Responses 自己的写出，由它的上层网关去剥离。我们没有那个上层。
- **b** 把 Claude 的原文和签名一起封进带前缀的 `encrypted_content`：`codecs/responses/mod.rs:85-103`。
- **c** 签名写成 `pansy:<厂商>:<签名>`，只还给原厂；直通时也清洗：`proto/mod.rs:138-145,166-200`。Gemini 占位符：`proto/gemini.rs:15,337`。
- **d** `messages/stream.rs:221` 直接忽略签名。
- **e** `gemini/mod.rs:116`，`gemini/request.rs:372`。
- **f** `openai/request.rs:312-316`：历史推理静默丢弃。Chat 到 Chat 不受影响。
- **g** 请求里写的是 `reasoning`，不是 `reasoning_content`：`codecs/openai_chat/buffered.rs:1098,1132`；读取时两种都认：`:580-607`。没有签名时给 Claude 写空签名：`codecs/anthropic/buffered.rs:1184-1192`。
- **h** 按供应商开关：`proto/mod.rs:161-163`，`proto/chat.rs:317`。
- **i** `internal/translator/openai/claude/openai_claude_request.go:205-220`。
- **j** `tf/deepseek/outbound.go:103-131`，缺失时补空串。
- **k** 工具块打开期间到达的文字先缓冲：`internal/translator/openai/claude/openai_claude_response.go:83,604`。Codex→Claude 是即时的。
- **l** respan 和 Switchyard 都让后来的块排队：`anthropic/encode.rs:131-143`，`codecs/stream.rs:68-71`。pansy 只记一个当前工具，参数交错时会重复开块（`proto/chat.rs:709-731`，推断）。
- **m** respan 发 OpenAI 时换成 `prompt_cache_breakpoint`（`schema/values.rs:122-139`）。pansy 的 `src` 和 `tests` 里搜不到 `cache_control`。
- **n** respan `schema/values.rs:864-869`；Switchyard `helpers.rs:544-557`；pansy `server.rs:1211,1234`；codex-proxy `messages/stream.rs:300-305`。
- **o** 非测试代码有 93 处 `WARN` 注释，其中 66 处写明丢弃。那只是注释，运行时没有报告。

## 3. 许可证

axonhub 主体是 Apache-2.0，`llm/` 是 LGPL-3.0，`llm/bedrock/` 另有声明（`NOTICE` 第 2–4 条）。我们计划用 Apache-2.0。以下是我的理解，不是法律意见。

| 可以 | 条件 |
|---|---|
| 阅读，学习行为和结论 | 用自己的话写规格，再独立实现 |
| 借测试**思路** | 自己造输入和期望值。不复制 `testdata` 文件和测试代码 |
| 用自己录的真实流做对照 | 数据来自我们自己的请求 |
| 当独立进程运行，走 HTTP | FSF 认为套接字通信[通常是两个程序](https://www.gnu.org/licenses/gpl-faq.html#MereAggregation)。若分发它，要附许可证和源码 |
| 参考 `llm/` 以外的代码 | Apache-2.0：保留声明，注明修改 |

| 不可以 | 原因 |
|---|---|
| 把 `llm/` 的 Go 逐行译成 Rust，再标 Apache-2.0 | FSF：[翻译成另一种语言算修改](https://www.gnu.org/licenses/gpl-faq.html#TranslateCode)，译本受原版权约束 |
| 照搬它的结构体、常量表、函数划分 | 同样可能构成改编（推断） |
| 静态链接后不管 | LGPL §4 要求附声明、允许替换该库 |
| 让 AI“参考这个文件改写成 Rust” | 工具不改变性质（推断） |

**做法**：写规格的人可以看 `llm/`；写代码的代理只拿规格和我们自己的用例。需要抄代码时，只抄 pansy（MIT）、respan（MIT/Apache）、Switchyard（Apache-2.0）。

## 4. 推荐方案：抽功能，不找底座

转换只认一个端口：`Translator{request,response,stream}`。第一个实现是 respan `=0.3.0` 的适配 crate，它是**可换的依赖，不是底座**。修补和增强都是我们自己的 crate，不写进适配层。

- 先用 respan 的理由：四种协议都有，许可证宽松，无 IO。它的转换代码有 15,586 行非测试代码，自己重写是最大的一块工作，可以推后。
- 不想要第三方时：端口不变，以 pansy `proto/`（MIT，4,384 行含测试）为参照，逐个协议替换。它丢缓存标记，并行工具有疑点，两处要重做。
- 插入点：respan 的流是“解码器 → 逐事件 → 编码器”（`wires/http/src/codec.rs:20-66`），中间可以改事件。**请求历史能否同样插手，要原型编译才算数。** 补不上就把 respan 源码收进仓库改，或换 Switchyard。
- 不把 axonhub 当旁路进程：多一跳，还会带回第 1 节的问题。

### 4.1 功能抽取表

提交：pansy `2c32011`，Switchyard `718e0ef`，respan `1bfda57`，CLIProxyAPI `41c5a70`，axonhub `19146b4`。“移植”＝可以译写，须保留版权声明。“重写”＝只能按行为独立实现。模块名省略前缀 `elaina-feat-`。

| 功能 | 好在哪里（机制） | 来源 | 许可证 | 模块 | 钩子 | 开启时热路径代价 | 关闭后 |
|---|---|---|---|---|---|---|---|
| 签名带厂商标记 | 签名只有原厂认；记下来源，换模型时才知道该丢哪个 | pansy `proto/mod.rs:138-145,166-200` | MIT，移植 | `seal` | 转换事件、出站请求 | 每个签名拼一次串；直通请求搜一次字节 | 转换结果不带签名；直通不变 |
| 原文随签名封装 | 签名覆盖原文；Responses 只有摘要位，一起封装才能还原 | Switchyard `codecs/responses/mod.rs:85-103` | Apache，移植 | `envelope` | 同上 | 每个推理块编码一次 | Claude 推理不跨轮保留 |
| Gemini 占位签名 | 外来的工具调用没有签名会被拒；官方允许占位符 | respan `gemini/request.rs:355-376` | MIT/Apache，移植 | `gemini-sig` | 出站请求 | 扫一遍当前轮的 parts | 非 Gemini 上游不变 |
| 推理回传 | DeepSeek、Kimi 的工具轮次要求带回推理 | pansy `proto/chat.rs:316-318` | MIT，移植 | `carry` | 出站请求 | 每条助手消息一次 | 其他上游不变 |
| 缓存断点上限 | 超过 4 个会被拒；先裁剪就不报错 | CLIProxyAPI `claude_executor_cloaking.go:5299,5466`；axonhub `ensure_cache_control.go` | 前者 MIT，移植；后者 LGPL，重写 | `cachemark` | 出站请求 | 数一遍断点 | 直通本来就不动 |
| 丢失诊断 | 每次有损转换留记录，也可设成拒绝 | Switchyard `util.rs:55-68`，`diagnostic.rs` | Apache，移植 | `lossreport` | 出站请求、转换事件 | 只在丢字段时分配 | 照样转换，只是不报告 |
| 空回复切换 | 提交前发现“成功但没内容”，换上游而客户端无感 | axonhub `llm/pipeline/empty_response.go:29-75`，`stream.go:205-302` | **LGPL，重写** | `emptyguard` | 事件旁路、尝试结束 | 提交前每事件一次判断；提交后为零 | 空回复原样给客户端 |
| 会话识别 | 从 Claude Code 的 `metadata.user_id` 取会话号，不要客户端配置 | axonhub `middleware/trace.go:185-213` | Apache，移植 | `session` | 入站扫描 | 复用已有扫描，取一个字段 | 粘滞失效，路由照常 |
| 会话粘滞 | 同会话回到同一上游，提示词缓存才命中；只存内存 | axonhub `biz/request.go:2130-2153` | Apache，移植 | `sticky` | 选候选、尝试结束 | 一次哈希查找 | 按优先级选 |
| 尾部用量 | 有的上游在结束事件后才报用量；限 1 s、256 个、1 MiB | axonhub `orch/stream_lifecycle.go:17-36` | Apache，移植 | `tailusage` | 完成后 | 客户端无感；上游连接多占至多 1 s | 少数请求缺用量 |
| 正文分块去重 | 代理每轮重发全部历史；按内容切块只存新增部分 | axonhub `biz/request_body_chunks.go:70-117` | Apache，移植 | `bodystore` | 完成后 | 只加一次引用计数，哈希在写线程 | 只存用量和头 |
| 双向头记录 | 头先放内存，结束时一起写，不为头单独等数据库 | axonhub `orch/request_execution.go:66-86`，`biz/request.go:842-847` | Apache，移植 | `headers` | 出站请求、响应头、完成后 | 克隆四份头表 | 用量照记 |
| 密钥配额 | 按密钥限次数和费用。它每请求查库，我们改用内存计数 | axonhub `biz/quota.go:87-116` | Apache，按新机制重写 | `quota` | 选候选、完成后 | 一次原子读 | 不限额 |

**统一接口**：每个 crate 只导出 `register(配置) -> Option<Hooks>`，只实现表中列出的钩子，彼此不引用。钩子类型放在 `elaina-contract`，只有组装根知道有哪些功能。`seal` 另导出 `scrub(协议, &Bytes) -> Option<Bytes>`，没有标记就返回 `None`。

**关闭时的代价**：编译时去掉＝代码不存在，代价为零。运行时关闭＝加载配置时不注册，每个钩子只剩一次空列表判断，不是严格的零。

**现有七个钩子缺一个。** 事件旁路应当只读；`seal` 和 `envelope` 要改事件。建议加“转换事件”钩子，只在转换路径上存在，直通路径完全不经过。

**不拆成开关的**：并行工具排队（Switchyard `codecs/stream.rs:68-71`）、截断检测（respan `schema/values.rs:864-869`）、推理立即转发。关掉它们只会得到错误输出，所以属于转换端口的契约，用一致性用例保证。

**降智检测**以后也是一个 `feat` crate，只用响应头和事件旁路。它必须读**转换前**的上游字节，重编码会改掉判断依据。

### 4.2 检查表：axonhub 为什么慢，我们怎样防

| # | 它的问题 | 我们的规则 | 归属 | 怎样验证 |
|---|---|---|---|---|
| 1 | 等签名才发推理 | 收到推理增量就必须有输出；签名只跟在块尾 | translate | 假上游发推理后停 5 s，客户端须在 50 ms 内看到 |
| 2 | 发送前两次事务 | 请求路径**零**数据库写入，只入队 | telemetry | 让写线程阻塞 10 s，首字节不变 |
| 3 | 写库失败让请求失败 | 队列满就丢记录并计数 | telemetry | 换成只读数据库，请求仍成功 |
| 4 | 正文默认全存 | 默认只存用量和头；正文只存失败的，7 天 | telemetry | 库大小随请求数而非正文增长 |
| 5 | 自动 VACUUM 锁库 | 不自动 VACUUM；分批删除 | telemetry | 清理期间压测 |
| 6 | 数据库忙被报成 401 | 密钥在内存快照里核对，鉴权不碰数据库 | config | 锁住数据库再请求 |
| 7 | 直通默认关，开了也先转换 | 同协议不解析成结构体，只替换 `model` | wire、relay | 除 `model` 外字节一致 |
| 8 | 重试固定睡 1 s | 换上游不等待；只有同一上游冷却才等 | route | 第一个上游 500，总增量不超过几毫秒 |
| 9 | 预读上限 8 MiB | 上限 64 个事件或 256 KiB；推理增量算内容 | relay | 首个推理增量即提交 |
| 10 | 每请求聚合配额 | 用内存计数器，启动时加载一次 | feat-quota | 百万行日志下延迟不变 |
| 11 | 整个响应攒两份 | 只留增量统计和固定大小尾部 | wire | 100 MB 流，内存不增长 |
| 12 | 写客户端时持锁 | 每个请求独占自己的状态 | relay | 代码审查 |
| 13 | 首字指标漏掉写库 | 记四个时刻：接收、发出、上游首字节、客户端首字节 | telemetry | 四者之差＝网关自身耗时 |
| 14 | 约 30 个中间件串行 | 核心是直线代码；功能走钩子，关闭即不注册 | relay | 依赖检查 |

核心路径复杂度：直通为时间 O(正文字节)、每块 O(块大小)，额外空间 O(1) 加固定上限的预读；转换为时间 O(正文字节)，空间 O(正文字节)。

## 5. 应改动计划的地方

1. **第一阶段的 5 个试跑用例要加 2 个**：Claude 客户端 → DeepSeek 类 Chat 上游，带工具的第二轮必须带回 `reasoning_content`；会话从 Claude 切到 GPT，外来签名不得发出。
2. **“直通只换 `model`”要加一个例外**：正文含我们自己的签名标记时要清洗。平时只是一次字节搜索。
3. **删掉 `elainahub connect` 写配置的计划**（`PLAN.md:142`）。新目标是绝不改客户端配置。
4. **增加双向头记录**（`feat-headers`）。现有设计没有存头的位置。鉴权头必须脱敏。
5. **Gemini 入口提前**（现为第二阶段，`PLAN.md:143`）。目标里包含 Gemini CLI。
6. **crate 划分改为“小核心 + 每功能一个 crate”**，并增加“转换事件”钩子。
7. **SQLite 保持 NORMAL**。模拟显示小正文的提交快约 40–50 倍，代价是断电可能丢最后几条日志。

## 6. 没有验证的

- 没有运行 axonhub，所有秒级数字都是自报。#2641 和 #3224 的原始抓包没有看到。
- “Claude Code 经 HEAD 仍被缓冲”只来自读代码。
- 数据库往返 11 次是数代码得来；SQLite 的 FULL 是按默认值推断。
- 模拟用 CPython 自带的 SQLite 3.55.0，axonhub 用纯 Go 的 modernc 驱动，绝对值会不同。
- 十五项对比没有跑任何测试；“?”就是没查清。第 7、9、12 项各家基本都没查。
- respan 读的是仓库 12-23 的 HEAD，没有与 crates.io 的 0.3.0 逐字比对。
- 各功能模块能否接进 respan、钩子的实际开销，都没有编译或测量。
- Claude Code 是否接受带自定义前缀的签名，没有测试。
- 许可证部分没有律师意见。
