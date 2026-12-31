# 114 P0 交付计划

状态为**待用户审定**。涉及 #183、#191、#187、#188、#190、[#192](https://github.com/silverwolf-x/elainahub/issues/192)。基线为 `dev` 的 `9fcda51`，代码行号取自 `.worktrees/site-probe-errors`。#181 界面、#152 图片 ABI、#167 脚本一律按未合并处理。

议题归属如下。#183 含七组，按下文专节分给 H、P、Q、T、I、A、M、V 和持续核对。#191 是客户端头动态更新，归 H。#187 的站点探测归 S，其评论中的头字段不翻译问题归 H。#188 归 U 和 F，#190 归 L。以前决定不做的项目全部重新打开，任何分支不得以旧决定为由排除。

## PR 安排

全计划按下表交付，**最多 9 个功能 PR**。每行对应一个分支，同行的工作包共用一次构建、审阅和回滚。按表的次序写入，每次只写一个分支。纯复核结果附到负责该项的 PR；账本 ID、协议方向、接口、厂商和持续核对都不另开 PR。

| PR | 分支 | 前置 PR | 同一份产物的验收 |
| --- | --- | --- | --- |
| 1 | `fix/synchronized-artifacts` | 无 | B 同版组包；缺件和摘要错配必须失败 |
| 2 | `fix/admin-actions-and-costs` | 1 | S、F、U 从管理页动作走到后端再读回：站点探测能显示失败原因，费用分类、计数、点击后的明细一致 |
| 3 | `fix/issue-192-stream-timing` | 1、2 | L、D 共用 Tap 分类及 F 的尝试附表；保活不触发首字，取消后归还名额，核对逐次尝试的时间与用量 |
| 4 | `feat/client-request-adaptation` | 3 | H、P、Q 在同一请求上处理头、正文和提示词；重试不重复注入，换号清除原账号状态 |
| 5 | `fix/protocol-message-conversion` | 4 | T 消息与字段转换；在四种协议间核对输入、完整回复、用量及有损字段处理 |
| 6 | `fix/stream-events-and-references` | 3、5 | T 增量与收尾、I 状态绑定；分片后的完整结果与 PR 5 对齐，断流不报成功，跨账号续接在本地拒绝 |
| 7 | `feat/request-scoped-apis` | 2、5、6 | A/M 单次请求接口；逐接口验证路由、响应格式、流结束和计费，上传按块转发 |
| 8 | `feat/session-and-job-apis` | 6 | A/M 的 realtime、interactions、videos；按同一账号建连或创建任务，核对续接、查询、关闭与资源释放 |
| 9 | `feat/provider-adapters` | 4–8 | V 的 18 家厂商复用前序协议与接口；逐家核对凭据、请求、错误、用量及关闭后的隔离 |

PR 5 和 6 共担 T 的 427 条。只依赖请求或完整回复即可判定的行为归 5；必须跨事件保存状态、处理终止、取消、重试或重放的行为归 6。两者都有的条目由 6 勾选，并引用 5 的字段验收。PR 7 的同一请求可以有多帧输出；需要跨请求引用、任务 ID 或双向连接的接口归 8。接口别名跟随主接口。每个条目只指定一个验收归属，其他 PR 可引用其证据。

X16、X17 的差异随对应功能 PR 处理。#193 仅登记。相同实现或同一次观察可覆盖多个账本 ID，在 PR 中列一次对应关系。

## 实现约束

按 `AGENTS.md` 执行分支、构建和发版流程。每个功能先复用已有源码与界面依据，缺第二家时只补当前决策需要的对照，独有功能注明理由；协议转换先看 AxonHub。每次只写一个分支。费用、账号、选路、鉴权实测本次改动；UI 过 `nsh check` 并只看改动处。其余用代码审阅及必要截图，行为变化同步原测试。全量测试留到发版前。账本用于追踪范围，取消逐条测试、全矩阵运行和专项测速。

直接替换职责重复的旧路径，在同一 PR 改完所有调用方并删去失效字段、依赖和适配层。转发、选路、账号、存储、鉴权留在核心；其余功能由可关闭、可移除的插件提供。UI 消费 API 已确定的结果，厂商适配消费公共转换。插件外载和编入沿用同一实现。库版本不相容时保留原文件，清理历史数据另候用户指令。协议与并发变化同步 `PROTOCOLS.md`。

### 各 PR 的数据归属与复杂度目标

以下为实现预算。固定大小的键才按常数成本计；哈希表标平均成本，需要最坏对数界的有序访问采用树索引。一次读完输入或写出结果至少要访问相应字节。优先消除重复解析、全表检索和累计缓冲的重复拷贝。

| PR | 单一职责与关键路径 | 时间与额外空间 |
| --- | --- | --- |
| 1 | 组包器生成唯一清单，校验端消费它；只编输入变动的组件 | 读 B 字节并记录 F 项文件，时间 O(B+F)，清单 O(F) 加固定读缓冲（路径长度另计） |
| 2 | 存储层统一费用状态、明细和小时汇总，UI 按主键更新；站点探测仅并发读两处 | 单次分类 O(1)；N 条记录的索引写 O(log N)，按匹配索引分页 O(log N+k) 读出 k 行；汇总只读区间内的小时桶。流式读取页外工作空间 O(1)，返回页 O(k) |
| 3 | Tap 给每帧分型一次；每次尝试拥有自己的时钟，费用写入沿用 PR 2 | 读 b 字节事件 O(b)，更新固定个时间点和计数 O(1) 时间、O(1) 额外状态；清理与等待不进入速率分母 |
| 4 | 下游原始输入只解析一次，按目标账号派生发送视图；规则插件只改获准正文段 | 输入 n、输出 w 字节，r 条候选简单路径深度 d 时平均 O(n+r·d+w)，另计正则实际匹配成本；空间 O(n+w) 加编译规则索引。跳过未启用的适配 |
| 5 | 协议适配器解码到共享消息表示，再编码目标协议。工具配对按 ID 建索引 | 普通字段映射平均 O(n+w)，空间 O(n+w)；n、w 为输入输出字节。按协议要求排序、解析嵌套内容或解码媒体时另计对应操作 |
| 6 | 流状态机只管增量和终止；作用域索引只管引用所有者与过期时间 | 顺序追加、终态精确比对，总时间按输入与输出字节线性；单流缓存有总字节上限。N 条绑定按复合主键和到期时间建索引，单项最坏 O(log N)，索引空间 O(N)，清理只取到期项 |
| 7 | 单次请求复用已有选路、计费和协议适配；媒体层只搬运分块 | 转发 B 字节 O(B)，固定大小缓冲 O(块大小)，不随文件增长。确需解析或转换的结构化正文按 PR 5 计 |
| 8 | 会话与任务共用 PR 6 的绑定；创建、查询、下载和取消沿用同一账号 | 每次按标识查绑定 O(log N)，传 B 字节另计 O(B)，每连接按缓冲上限占用空间；不扫描所有会话 |
| 9 | 注册表按渠道类型选择厂商；厂商只处理凭据、地址和专属字段 | 固定厂商类型分派 O(1)，初始化注册表 O(厂商数)；签名读入的字节、公共消息转换和流状态分别按实际输入、PR 5、PR 6 计 |

### 已有同行依据

以下是计划原有的源码对照，历史基线为 AxonHub `f444826`。链接指向调研版本，路由存在只证明入口存在。

- B　[AxonHub][b-a]、[sub2api][b-s]、[new-api][b-n]。三家都把前端和程序一起交付。

- S　[metapi][s-m]、[all-api-hub][s-h]、[new-api GetStatus][s-n]。前两者用 `auth/me` 取证，new-api 提供状态接口。

- F　[AxonHub][f-a]、[sub2api 后端][f-s]、[sub2api 界面][f-su]、[new-api][f-n]。分歧。缺价时 AxonHub 留空，sub2api 告警记 0 且界面显示 `$0`，new-api 默认拒绝。

- U　[AxonHub][u-a]、[new-api][u-n]、[sub2api][u-s]。前两家成功后失效重拉，sub2api 用返回实体写回。

- L　[AxonHub][l-a]、[sub2api compact 保活][l-s]。AxonHub 限制预读并设首事件超时。sub2api 只证实 compact 心跳不算内容。

- D　[AxonHub][d-a]、[sub2api][d-s]、[new-api][d-n]。都识别首个有效数据，判定条件不同。AxonHub 出站时重置起点，sub2api 排除 ping 和 `DONE`，new-api 可传判定函数。

- H　[AxonHub 版本][h-a]、[sub2api 版本][h-s]、[CLIProxyAPI][h-c]、[new-api 透传][h-n]、[sub2api 轮次状态][h-st]。版本来源分别是 npm、正式 release 和客户端参考值。未找到完整、可订阅的头模板。

- P　[AxonHub 工具前缀][p-a]。只核对到一家。

- Q　[AxonHub 执行][q-a]、[new-api 执行][q-n]、[AxonHub 界面][q-au]、[new-api 界面][q-nu]。两家都有覆盖规则和编辑界面，字段须逐个对齐。

- T　工具参数收尾：[AxonHub](https://github.com/looplj/axonhub/blob/a3a36e4/llm/transformer/anthropic/outbound_stream.go)、[new-api](https://github.com/QuantumNous/new-api/blob/06d1b71/relaykit/relayconvert/internal/oai_responses/to_claude_messages_stream_resp.go)、[sub2api](https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/pkg/apicompat/responses_to_anthropic.go)。AxonHub 读 `input_json_delta`。new-api 在结束值以已发参数为前缀时才补尾。sub2api 已发增量则不补尾，区分拒答和工具停止。依据为本地快照，路径已查树，落地前复核版本。其余项目尚未对照。

- I　[AxonHub][i-a]、[sub2api][i-s]。AxonHub 按连接和上一条 ID 续接，sub2api 把状态绑到账号和密钥。绑定范围不同。

- A　[AxonHub 路由][m-a]、[new-api 路由][m-n]、[sub2api 路由][m-s]。rerank 等接口覆盖范围不同。

- M　[AxonHub 路由][m-a]、[new-api 路由][m-n]、[new-api 视频路由][m-v]、[sub2api 路由][m-s]。语音和异步视频覆盖不同。

- V　[AxonHub][v-a]、[new-api][v-n]、[sub2api 界面][v-su]、[new-api 界面][v-nu]。后端复用共同转换，界面按渠道类型显示字段。

[b-a]: https://github.com/looplj/axonhub/blob/a3a36e4/internal/server/static/embed.go
[b-s]: https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/web/embed_on.go
[b-n]: https://github.com/QuantumNous/new-api/blob/06d1b71/main.go
[b-run]: https://github.com/silverwolf-x/elainahub/actions/runs/52558099317
[s-m]: https://github.com/cita-777/metapi/blob/672577f81/src/server/services/platforms/sub2api.ts
[s-h]: https://github.com/qixing-jk/all-api-hub/blob/e783e0fe5/src/services/siteDetection/detectSiteType.ts
[s-n]: https://github.com/QuantumNous/new-api/blob/06d1b71/controller/misc.go
[f-a]: https://github.com/looplj/axonhub/blob/a3a36e4/internal/server/biz/usage_log.go
[f-s]: https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/service/gateway_usage_billing.go
[f-su]: https://github.com/Wei-Shaw/sub2api/blob/920c286/frontend/src/components/admin/usage/UsageTable.vue
[f-n]: https://github.com/QuantumNous/new-api/blob/06d1b71/relay/helper/price.go
[u-a]: https://github.com/looplj/axonhub/blob/a3a36e4/frontend/src/features/channels/data/channels.ts
[u-n]: https://github.com/QuantumNous/new-api/blob/06d1b71/web/src/features/channels/lib/channel-actions.ts
[u-s]: https://github.com/Wei-Shaw/sub2api/blob/920c286/frontend/src/views/admin/AccountsView.vue
[l-a]: https://github.com/looplj/axonhub/blob/a3a36e4/llm/pipeline/stream.go
[l-s]: https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/service/openai_compact_sse_keepalive.go
[d-a]: https://github.com/looplj/axonhub/blob/a3a36e4/internal/server/orchestrator/performance.go
[d-s]: https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/service/gateway_upstream_response.go
[d-n]: https://github.com/QuantumNous/new-api/blob/06d1b71/relay/helper/stream_scanner.go
[h-a]: https://github.com/looplj/axonhub/blob/f444826/internal/server/biz/codex_client_version.go
[h-s]: https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/service/openai_codex_version_sync_service.go
[h-c]: https://github.com/router-for-me/CLIProxyAPI/blob/d7cf8b6/internal/runtime/executor/helps/claude_device_profile.go
[h-n]: https://github.com/QuantumNous/new-api/blob/06d1b71/setting/operation_setting/channel_affinity_setting.go
[h-st]: https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/service/openai_codex_turn_state.go
[h-x]: https://claustodian.dev/data/index.json
[p-a]: https://github.com/looplj/axonhub/blob/f444826/llm/transformer/anthropic/claudecode/outbound.go
[q-a]: https://github.com/looplj/axonhub/blob/a3a36e4/internal/server/orchestrator/override.go
[q-n]: https://github.com/QuantumNous/new-api/blob/06d1b71/relay/common/override.go
[q-au]: https://github.com/looplj/axonhub/blob/a3a36e4/frontend/src/features/channels/components/channels-override-dialog.tsx
[q-nu]: https://github.com/QuantumNous/new-api/blob/06d1b71/web/src/features/channels/components/dialogs/param-override-editor-dialog.tsx
[i-a]: https://github.com/looplj/axonhub/blob/f444826/llm/transformer/openai/responses/websocket_executor.go
[i-s]: https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/service/openai_ws_state_store.go
[m-a]: https://github.com/looplj/axonhub/blob/a3a36e4/internal/server/routes.go
[m-n]: https://github.com/QuantumNous/new-api/blob/06d1b71/router/relay-router.go
[m-v]: https://github.com/QuantumNous/new-api/blob/06d1b71/router/video-router.go
[m-s]: https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/server/routes/gateway.go
[v-a]: https://github.com/looplj/axonhub/blob/a3a36e4/internal/server/biz/channel_llm.go
[v-n]: https://github.com/QuantumNous/new-api/blob/06d1b71/relay/channel/vertex/adaptor.go
[v-su]: https://github.com/Wei-Shaw/sub2api/blob/920c286/frontend/src/components/account/CreateAccountModal.vue
[v-nu]: https://github.com/QuantumNous/new-api/blob/06d1b71/web/src/features/channels/components/drawers/channel-mutate-drawer.tsx

## PR 1　配套产物

### B 同版产物

#### 现状

- `ci.yml:63-137` 按路径分流，一次运行可能只交 `build` 或只交 `ui`。
- `test-local.mjs:31-36` 缺一侧仍继续并可通过。
- `webui.rs:106` 启动时扫描界面目录。`ui/src/api.ts:293-295` 只比较网关版本，单独换界面时旧页面不刷新。
- `ci.yml:67` 的 rust 过滤排除全部 `*.md`，漏掉 `plugins/agent-codex/src/lib.rs:9` 内嵌的 `instructions.md`。
- `ci.yml:68` 的 ui 过滤没列 `.github/scripts/i18n.mjs` 和 `first-screen.mjs`。

组包只交一份 `build`，包含程序、测试程序、tests.json、插件、托盘、界面和清单。修正内嵌 instructions.md 及两个 UI 脚本的路径过滤。清单分别记 checkout 与 PR head SHA、组件输入键、方法与 DTO 摘要、SDK ABI、实际工具链、依赖解析、来源运行与产物 ID，以及除清单自身外每个文件的 SHA-256。

复用同仓可信成功运行的同输入、同 ABI 组件；声明的工具链策略属于输入，原产物实际工具链属于来源。程序和测试件成套取回。组包器按实际 checkout 重算键，缺件、过期（7 天）或摘要错配即报具体错误。沿用现有 build，只需 actions: read；纯 UI 不重编 Rust。test-local 拒绝残包，网关发布 UI 摘要，旧页面遇到新摘要只刷新一次。回滚整包，标签产物全量构建。

## PR 2　管理动作、探测与费用读回

### S 站点探测报错 #187

现状在 `src/channels/sites.rs:115-139`。两个接口并发探测。`status` 请求失败时 `break got?` 直接返回，sub2api 即使可用也不再认。`if let Ok` 丢掉 new-api 的解析错误，最后只报 sub2api 的原因。

步骤如下。

1. 两个探测结果都保留。new-api 成功且带 `quota_per_unit` 时立即返回，保持优先。
2. 其余情况等 sub2api。任一家识别成功即返回。
3. 都失败时错误里同时给出两条原因，含路径和 HTTP 状态，不含请求头和密钥。非 2xx 优先报状态码，不被解析错误盖掉。例如 521 加 HTML 报 521，200 加错误 JSON 报业务错误。
4. new-api 返回成功但缺 `quota_per_unit` 时记为一条明确原因。
5. 站点余额由全站共享，界面展示一次，合计时不按分组重复计。刷新次数另按现有刷新规则。

### F 费用分类

现状在 `src/store/cost.rs:26-37` 和 `81-106`。已有 `ok`、`partial`、`unpriced`、`unknown`、`off`。待结算记录在 `unbilled`，作为 `pending` 附加标记。`state IN (1, 5)` 归为 `partial`。

提案规则如下。

| 条件，按顺序判断 | 状态 | 计入金额 |
| --- | --- | --- |
| 应计费但插件当时未启用且无记录 | `off` | 否 |
| 没有任何已知金额，存在缺价 | `unpriced` | 否 |
| 没有任何已知金额，上游没报用量 | `unknown` | 否 |
| 部分尝试无金额，或含估算、缓存猜价 | `partial` | 是，标为估算 |
| 没有任何已知金额，只有 `pending` | 单列待补算，附 `pending` | 否 |
| 其余，有已知金额（含上游确认的真零） | `ok` | 是 |

判定顺序即优先级，无金额的 `pending` 不能落到 `ok`。真零是算出的 0，估计值归 `partial`，两者分开保存和显示。

1. “未定价”只指 `unpriced`。`unknown`、`off` 分开计数和筛选。
2. 明细筛选、合计、跳转、小时表用同一判定。
3. `usage_hourly` 只有 `n_unpriced`，无法区分三类。旧聚合不猜，能由请求明细重算的重算，其余显示为未分类。
4. 补价和补算按请求键覆盖写。重复执行两次，金额和计数不变。
5. 存储方案供 F 和 D 共用。仿 `writer.rs:191-192` 新增可独立创建的附表，不升 `SCHEMA`，不迁移，不给旧 `gen_*` 列混加新含义。`writer.rs:46` 规定版本变化会让旧库改名另建。

明细、小时附表和预算计数在一个事务按请求键幂等更新；固定分类共享同一判定，金额已知但待补算只计一次。明细到期后保留原值。F、D 新附表沿用各自主表保留期，不升 SCHEMA，也不重新解释旧列。缺少依据的历史标未分类，价格变化由用户发起重算，缓存或推理子项已包含在总量时不重复相加。

### U 界面动作契约

从组件到管理 API 核对全站动作，包括封装控件、快捷键和菜单。只维护一份动作对应的路由、权限、写入和读回契约。本地动作不发请求，连点不重复写，错误可见且状态还原。#188 将 Total.tsx、Requests.tsx、admin/query.rs 和 store/query.rs 的计数、筛选和明细改用 F 的同一状态；点计数后的列表总数与该数字一致。

## PR 3　流超时与首字统计

### L 流请求超时 #190

现状中 `relay.rs:127-128` 首段默认 600 秒，`proxy.rs:1132-1133` 首段和段间分别计时。`log.early` 在 `proxy.rs:521` 置位，表示回包头已提前发出。保活帧在 `relay.rs:610-611`。事件分类在 `tap.rs:331`。

以下数值全部是**待审定提案**，可配置，用户显式设置过的值保持不变。

| 项目 | 提案 |
| --- | --- |
| 提前回应下游的时限 | 60 秒，从收到请求起算，含排队，换渠道不重置 |
| 保活间隔 | 30 秒 |
| 等上游响应头 | 保留现有 600 秒 |
| 已收到响应头、首个内容前无任何字节 | 默认 300 秒 |
| 首个进展的绝对上限 | 600 秒，覆盖一直无响应头和只发注释 |
| 已出内容后的段间空闲 | 保留现有 180 秒 |

步骤如下。

1. 要修的问题是请求长时间没有内容，分两类。上游头未回，以及已回 200 和 `created` 但没有内容。前者到 60 秒按 `log.early` 先发头和保活，后者只补保活。两类都保留同一个在途 `run` future 和同一个尝试，不重复发 `created`。现有 `queued()`（`proxy.rs:520-543`）会重新进入 `run`，只适用于排队，发送中途不能套用。提前提交只增加保活。
   - 只有确认上游未执行且符合重试规则时才换账号。已受理、结果不明或已出内容时不重放。
   - `src/routing/rules.rs:104-106` 的首事件、前导和超时丢失现为 `UnknownOnce`，须按上游是否已受理分支。未受理可换号一次，已受理或结果不明直接结束。代价是少一次自动换号。
   - 单个 `run` future 交给 `Body::waiting`，与它共享 `early` 标记。
   - 无进展绝对期限独立于流的空闲计时。非流请求不套 300 秒无字节上限。
   - 提前提交后响应须为 `identity`，上游仍返回压缩内容时解压后转发。无法解压时只发一个协议错误事件。
   - 合成验收用上游 70 秒后回头的场景，上游只收到 1 次请求。中途取消后名额归零。压缩响应内容不丢。
2. 注释、心跳和 `QUIET` 事件不算进展。无字节上限随任何字节刷新。首个进展上限是绝对期限，首个有效内容到达后结束，之后按段间空闲计时。
3. 回包头发出后出错，用当前协议的 SSE 错误事件结束。非流请求仍返回 HTTP 状态和 JSON。
4. 超时或下游取消后不启动新请求，停止上游读取，归还名额，记一次日志和已知用量。内容已完成后为取用量做的短时等待另算，不按取消或首内容超时处理。
5. 上游响应头晚于回包头到达时，只处理状态和正文，不再尝试改下游头。
6. 更新 `PROTOCOLS.md`。

换账号时首字仍从请求到达算起，费用按每次实际发送分别记。

### D 首字与速率 #192

#### 现状

- `relay.rs:173` 的首字从请求起点算，`relay.rs:255` 的尝试耗时从发送时刻算，两者起点不同。`relay.rs:289` 的请求耗时到记录丢弃为止，含清理。
- `writer.rs:328` 起取末次尝试首字，`writer.rs:383` 起用请求耗时减首字当生成时间。
- `feat/site-page` 的 `requests/cells.tsx:8-12` 在差值小于 100ms 时不给速率。耗时按秒取一位显示，汇总用另一套分子分母。

| 截图显示（首字/总耗时，秒） | 毫秒 | 解释 |
| --- | --- | --- |
| 4.1/4.1 | 4060/4140 | 差 80ms，舍入后相同，不给速率 |
| 2.9/3.0，153 | 构造值 2880/3030，23 token | 差 150ms，23÷0.15≈153，毫秒不是截图实测 |
| 2.8/2.9 无速率 | 未取到 | 显示差 0.1 秒，实际差值可能小于 100ms |
| 10.5/13.1，765 | 未取到 | 现有信息不足以判定算错 |

#### 2026-12-30 截图证据与 PR 3 分析要求

[原图](https://github.com/silverwolf-x/elainahub/issues/192#issuecomment-8208198445) · [八行数据与分析要求](https://github.com/silverwolf-x/elainahub/issues/192#issuecomment-8208210860)

下表抄录用户截图中完整可见的八行。差值和最右列按页面显示值复算。图中未给原始毫秒、尝试编号及取整规则。

| 行时间 | 首字（秒） | 总耗时（秒） | 总耗时减首字（秒） | 输出 token | 显示 t/s | 输出 ÷ 显示总秒数，四舍五入 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 11:01:14 | 6.02 | 10.00 | 3.98 | 146 | 15 | 15 |
| 11:01:09 | 4.81 | 5.00 | 0.19 | 9 | 2 | 2 |
| 11:01:04 | 8.69 | 9.00 | 0.31 | 307 | 34 | 34 |
| 11:00:55 | 5.81 | 13.00 | 7.19 | 316 | 24 | 24 |
| 11:00:42（502） | 不适用 | 7.00 | — | — | — | — |
| 11:00:35 | 3.43 | 3.00 | −0.43 | 9 | 3 | 3 |
| 11:00:33 | 5.78 | 11.00 | 5.22 | 242 | 22 | 22 |
| 11:00:31 | 4.24 | 4.00 | −0.24 | 77 | 19 | 19 |

两行显示的首字耗时超过总耗时。七行成功请求的速率都与输出 token 除以显示总耗时再取整相符。截图能提示要核对的分母和精度，实际计时与计算公式仍需追到数据来源。

PR 3 在本仓对同一组合成请求完成以下核对，原图仅作对照。

1. 列出请求到达、每次发送、首个有效内容、末个有效输出和完成的时刻。把请求与各次尝试分别对齐，标出排队、换号和清理计入哪个区间。对同一起点、同一范围核对首字耗时是否大于完成耗时。
2. 沿事件采集、落库、明细与聚合 API 到界面逐层列出单位、原始值与取整位置。用跨整秒边界的合成时序区分显示精度、存储截断和尝试错配；给出首处出现差异的字段或说明尚未复现。
3. 以输出 307 token、首个有效内容 8690ms、末个有效输出及请求完成均为 9000ms 的合成成功请求对照两种分母。端到端吞吐约 34.1 t/s，生成窗速率约 990.3 t/s。注明分子来源、用量覆盖的尝试和资格条件，再按本节公式核对明细与汇总。
4. 用“首个内容前返回 502”及“已出内容后断流”两种输入，对照耗时、首字是否可用、已知用量和速率缺失原因。PR 附合成事件序列、库值、接口值、界面值与结论，并注明仍缺哪一层证据。

#### 时钟

分别记请求到达、每次实际发送、上游首字节、首个有效内容、首个可见文字、末个有效输出、上游结束、清理完成。先用原始毫秒计算，最后舍入。

#### 步骤

1. 与 L 共用 `Tap` 的事件分类。保活和注释不算内容。推理、可见文字、工具参数分开标。未知事件不算内容，记事件类型。
2. 首字＝首个有效内容−请求到达，另存本次尝试的首字（起点为本次发送）。可见文字单列。非流请求没有首字。
3. 速率分子取成功尝试最终上报的输出 token，只计一次。分母是同一尝试的末个有效输出−首个有效内容。有推理用量时，分子减去推理 token，分母从首个非推理输出算起，内容块也只数非推理的。没有逐 token 时间，结果是观察窗内的平均估算，不是逐 token 真实速度。只有 1 个内容块、有隐藏推理却没有推理用量、分母为空或小于 100ms、时间窗与用量范围对不上时记为不可用。
   - 端到端首字以请求到达为起点，单次尝试首字以本次发送为起点。网关收到上游内容与客户端收到内容是两种时刻，不混用。上面的时钟是网关侧时间。
4. 汇总对同一批合格请求计算 `1000*sum(tokens)/sum(ms)`。缺值记原因（非流、区间过短、时间段未知、取消、旧数据）。
5. 重试、取消、WS 各轮、任意分片用同一套规则。
6. 新时间点和缺失原因随尝试落盘，用 F 第 5 步的附表方案。旧行缺记录时显示“无记录”，不回推。

## PR 4　客户端请求适配与提示词规则

### H 客户端头适配 #191、#187 评论、#183 第 1、2 组

#### 事实

- Codex `rust-v0.180.0` 的 [turn_metadata.rs](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/turn_metadata.rs#L99) 和 [responses_metadata.rs](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/responses_metadata.rs#L434-L511) 会生成工作区路径、Git 远程地址、提交 SHA、沙箱和安装标识。
- 同一份嵌套 JSON 出现在 `x-codex-turn-metadata` 头和正文 `client_metadata` 的同名字段，HTTP 和 WS 都有。`include_internal` 不保护 `workspaces`。
- `proxy.rs:730` 在选传输前记录拟发送头。复用的 WS 连接当轮没有握手，这份记录不代表实际发出。
- `outgoing.rs` 同协议保留原生头，跨协议按前缀清除。同一请求内换号时，`outgoing.rs` 删除轮次状态，`proxy.rs` 删除客户端工作区头。
- `store/redact.rs` 把不认识的头默认按原值落盘，单值上限 4096 字节，一组上限 16 KiB。
- `ui/src/pages/requests/Detail.tsx:38` 拿 `res_headers` 加 `stream_headers` 与 `sent_headers` 比较，流内事件会被显示成回给客户端的头差异。

#### 适配顺序

用户已批准统一出站隐私规则。官方、第三方、目标不明及原样透传均在实际发送前执行。网关删除 `x-codex-turn-metadata`、正文 `client_metadata` 及其同名字段中的安装、设备、会话、线程、轮次、窗口标识、工作区、Git、沙箱权限和分析数据。Codex 单独携带的关联标识头执行同一规则。

HTTP 请求、WebSocket 握手及每条请求消息使用同一规则。每次尝试重新过滤，畸形元数据整块舍弃并记录原因。被删除的值不得转写到其他字段。独立协议字段、用户消息和工具参数保留。

下列模式及其默认值仍待审，适用于统一隐私过滤后可发送的字段。

| 模式 | 适用 | 处理 |
| --- | --- | --- |
| 精简（默认） | 已确认的官方渠道 | 按官方渠道的精简配置发送剩余元数据 |
| 原样 | 同客户端发往同一官方目标，须逐渠道显式选择 | 按模式透传同类客户端的值 |
| 最小投影（固定） | 第三方渠道或目标不明 | 只发上游功能需要的字段 |

先判定目标。第三方或不明目标固定用最小投影，优先于所有开关，不能选原样。原样模式同样执行换号隔离和记录脱敏。已确认的官方目标按客户端×渠道×协议对齐匹配，其余由网关按目标适配。模板校验失败也须执行统一出站隐私规则。

提议的默认精简会改变客户端发出的元数据，可能影响上游的缓存和风控识别。渠道设置里用一句话写明这个后果。

按官方版本维护字段清单。选路先读入站元数据，再按账号和目标派生本次尝试的发送值。换号时按协议处理独立的 `x-codex-turn-state`。日志、详情、复制、导出与旧 header_pair 读回统一遮蔽未知字段和口令。

Claude 的 User-Agent、anthropic-version、x-app、x-stainless-*、anthropic-beta 与 beta=true，以及 Codex 的 originator 和 version 已获准，实现见 `docs/plans/191-client-adaptation.md`：只对官方登录账号发往对应官方目标的生成请求生效，真实官方客户端原样透传，默认关闭。其余字段在逐项获准后才可更改透传规则，并在同一 PR 更新 AGENTS.md。第三方版本索引仅作线索。

版本发现插件每 6 小时读取 [Claude 官方版本](https://downloads.claude.ai/claude-code-releases/latest) 与 [Codex 正式 release](https://api.github.com/repos/openai/codex/releases/latest)。只接收可信本机流量中白名单内的公开兼容字段，排除会话信息和异常版本。版本号与真实样本形成候选，验证并授权后启用，保留前一有效模板以供回滚。请求热路径不联网，插件可停用或移除。

#### 详情页分层

分别显示以下几组，不再跨组比较。

- 准备发送的头。
- 实际传输的头。已记录但没有送出的标“未送出”。复用 WS 且本轮无握手的标“复用连接，本轮无握手”。没有证据的标“未知”。
- 上游 HTTP 回包头、流内事件带来的头、WS 事件。
- 是否提前回包。
- 哪些值被截断。

推理强度出现 `disabled` 和 `medium` 两个值时，分别标出元数据、入站正文和最终发送正文。仅凭这三处不能断定上游实际用了哪一档。

#### 响应头

| 头 | 作用 | 处理 | 合成双端验收 |
| --- | --- | --- | --- |
| `x-models-etag` | 客户端据此判断模型表是否过期 | 同协议原样回传，不替换成网关自己的值 | 假上游给新值，假客户端收到同一值 |
| `x-codex-turn-state` | 同一轮内的路由状态 | 回传给客户端，只回给签发它的出站身份，来源未知时删除，落盘遮住 | 同身份带回，换号和来源未知时删除 |
| `x-codex-safety-buffering-enabled` | 表示上游启用安全缓冲 | 原样回传，详情按上游声明显示 | 有和无各一次，网关不自行补 |
| `x-codex-safety-buffering-faster-model` | 上游给出的更快模型名 | 原样回传，不据此自动改模型 | 客户端收到原名，发送模型不变 |

隐私过滤保留这些功能头。提前回包已发出后才到的上游头无法再进下游响应头，详情标明未送达，不得显示为已回传。轮次状态按网关的账号隔离规则处理。

#### 组合与参照

| 组合 | 要做的事 |
| --- | --- |
| Codex → Codex 渠道 | 同协议保留功能字段，发送前统一过滤敏感元数据 |
| Claude Code → 官方 Messages 渠道 | 同上，合并 `anthropic-beta`，去重并保序 |
| Pi → Codex 渠道、Pi → Claude 渠道 | 按目标模板补齐必需头和正文字段，不当作同协议透传 |
| Claude Code → 普通 Messages 上游、Codex → 普通 Responses 上游 | 按目标投影，去掉官方专属字段，列出丢失项 |
| 协议不同的组合（如 Claude Code → Codex 渠道） | 协议转换后再做头适配，列出丢失项 |

模板须记录官方来源和版本，发送前校验必需字段。校验失败时返回明确错误，详情写明缺项。

竞品做法见 AxonHub `f444826` 的 [codex/headers.go](https://github.com/looplj/axonhub/blob/f444826/llm/transformer/openai/codex/headers.go)、new-api 的[透传清单][h-n]、sub2api 的[轮次状态隔离][h-st]。sub2api 的 `openai_codex_fingerprint.go` 尚无固定提交链接，实施前核对。这些文件不能证明任何一家已经剔除工作区路径。

### P 客户端请求体适配 #183 第 1、2 组

字段映射沿用 PROTOCOLS.md 的对应协议行。

| 项目 | 步骤 | 反例 |
| --- | --- | --- |
| 系统提示词 | 按官方模板判断身份段，缺时按渠道设置添加 | 已有身份段又追加一次 |
| 缓存 | 保留 `cache_control` 和 `prompt_cache_key`，自动断点不超过上游上限 | 覆盖客户端自设断点 |
| `user_id` | 会话编号保留，账号和设备部分按目标账号隔离 | 换号后沿用旧账号标识 |
| 工具名 | 超限或撞保留名时建可逆映射，回包还原 | 客户端收到改过的名字 |
| beta | 按目标能力合并，不支持的列入丢失项 | 盲目全带导致上游 400 |
| 计费标记 | 识别客户端计费段，按渠道类型保留或删除 | 随机内容破坏缓存前缀 |
| 中途 system | 支持的上游原位保留，不支持的就地转为带标记的用户内容 | 一律提到开头改变顺序 |
| 子任务缓存 | 子任务与主会话分开缓存键，会话选路仍可归到同一账号 | 子任务冲掉主会话缓存 |

### Q 提示词规则 #183 第 3 组

做成插件。规则含匹配条件（模型、访问密钥、渠道、客户端）和动作（前置、后置、覆盖正文、打码、拒绝）。规则加载或执行失败时拒绝请求并报原因，不静默跳过。错误和日志不带命中的原文。保护项包括客户端身份段、计费标记、缓存断点之前的内容，默认不改。用户要改保护项须单独打开。

执行顺序固定为覆盖、前置、后置。同一请求重试结果相同。反例是重试后前缀出现两遍，或缓存前缀每次变化。详情显示命中的规则名。简单字段路径按键平均查找，耗时 O(n + r·d + w)，n 为正文字节数，r 为规则数，d 为路径深度，w 为写出的字节数。正则匹配另计实际扫描成本。

## PR 5　通用消息转换

### T 通用协议转换 #183 第 4 组

本表供 PR 5 和 6 共用。PR 5 完成请求及完整回复的字段语义；WS、增量组装、断流、重放及其错误路径在 PR 6 交付。

直接维护 PROTOCOLS.md 的四种入口、四种出口与流/非流状态。受影响的格标记保真、有损或拒绝，同一映射引用一次。

| 项目 | 做法 | 验收与反例 |
| --- | --- | --- |
| 收图 #152 | 图片按统一块传递，输出图回到客户端协议。按 #152 未合并处理 | base64 和 URL 各一次，不能静默丢图 |
| Gemini 签名 | 随对应工具调用或思考块往返 | 第二轮带回原签名，换账号不复用 |
| MiniMax | 单列它的思考和工具字段差异 | 思考内容不混进正文 |
| 搜索 | 统计次数计费，执行次数上限 | 超限有错误，失败搜索不重复计费 |
| refusal | 映射到目标协议的拒答字段 | 不能变成普通成功文本 |
| logprobs | 支持时保结构，不支持时明确拒绝 | 不能返回空数组冒充 |
| 音频 | 输入输出带格式和转写 | 格式不支持时报错 |
| 分类用量 | 文本、图片、音频、缓存、推理分开记 | 各类之和与总量对账，缺值不填 0 |
| WS 压缩、分片、重放 | 解压后按完整消息处理，只重放能确认上游未执行的轮次 | 分片边界任意切结果一致，结果未知或已出内容不重发 |
| 严格模式与断流 | 严格时拒绝有损转换，断流发协议错误事件并记部分用量 | 断流不能发成功结束标记 |

## PR 6　协议流事件、收尾与状态引用

先按 PR 5 的字段语义组装增量，再处理绑定、续接与重放；以同一回复的流式和非流式结果核对两者。

### T 工具参数收尾

1. 现状见 `plugins/translate/src/responses.rs:785-806`。结束事件用 `args.get(已发长度..).unwrap_or_default()` 切尾部，结束值较短或切点不在字符边界时静默当空，也没有比较已发内容。
2. 按工具调用有界保存已发增量，逐字节精确比较，不用哈希代替。超过上限时显式报错。
3. 结束值以已发内容为前缀时只补剩余尾部，完全相同时不补。错配时发协议错误事件并记原因。

每改一格同步更新 `PROTOCOLS.md`。事件处理保持每帧 O(帧长)，缓冲有上限。

### I 有状态引用 #183 第 4 组

把 `previous_response_id` 和文件标识绑定到账号、渠道、下游密钥作用域和过期时间。

1. 回包时登记作用域绑定，按复合键查询。
2. 带引用的请求只能选绑定账号。账号停用或过期时返回明确错误，让客户端重发全量。
3. 不同下游密钥不能读彼此的引用。
4. 过期记录定期清理，条数有上限。

仅在有完整历史且确认上游未执行时允许回退。跨作用域、未知、过期、容量不足时本地拒绝，保留原引用，不静默重放。

## PR 7　单次请求的扩展与媒体接口

### A 扩展接口

按已有资料核定官方处理方式和计费；只有一家覆盖时记录需求依据。透传只解析选路和计费需要的字段。

| 后缀 | 接口 | 独立验收 | 反例 |
| --- | --- | --- | --- |
| `completions` | 旧补全 | 流与非流、用量 | 被改写成对话后丢 `suffix` |
| `moderations` | 审核 | 数组输入顺序一致 | 按 token 错误计费 |
| `rerank` | 重排 | 文档下标对应 | 返回顺序被打乱 |
| `ai-sdk` | AI SDK 数据流 | 官方客户端能解析事件 | 缺结束事件 |
| `alpha-search` | `/alpha/search` | 计次计费 | 失败也扣费 |
| `decisions` | `/v1/decisions` | 非流请求带 `model`、`input`、`questions`，回包按问题对应 | 传 `stream` 时假装支持 |
| `systemone` | `/systemone` | 先按官方来源固定请求和回包结构，再验一发一收 | 凭名字猜字段 |

### M 媒体上传与输出

图像编辑与转写复用分块上传，分开核对媒体字节与返回格式。上传与下载只需 O(缓冲块) 额外空间。音频 translations、上传来源跟随对应媒体接口，视频删除与查询复用任务绑定；/jina/v1/rerank 与 rerank 共用处理器。

| 后缀 | 独立验收 | 反例 |
| --- | --- | --- |
| `image-edits` | multipart 的图和蒙版字节一致 | 整个文件读进内存后重编码 |
| `speech` | 音频边收边发，类型头正确 | 缓冲完才回 |
| `transcriptions` | 各输出格式原样返回 | 把纯文本包成 JSON |

## PR 8　实时会话、状态交互与异步视频

复用 PR 6 的账号绑定和重放条件。提交后结果不明时不重试，防止重复执行或扣费。视频上传、下载沿用分块处理。

### A 会话接口

| 后缀 | 接口 | 独立验收 | 反例 |
| --- | --- | --- | --- |
| `realtime` | 实时双向 | 建连、取消、关闭后名额归零 | 断线后自动重放音频 |
| `interactions` | Gemini Interactions | 状态引用走 I 的绑定 | 换号续会话 |

### M 视频任务

| 后缀 | 独立验收 | 反例 |
| --- | --- | --- |
| `videos` | 创建、查询、下载落在同一账号 | 查询打到别的账号 |

## PR 9　厂商适配与隔离

### V 厂商适配 #183 第 6 组

共用实现沿用同一配置格式。每家仅列能力缺口与专属行为。

| 类别 | 厂商后缀 | 重点反例 |
| --- | --- | --- |
| 云平台 | `bedrock`、`vertex`、`cloudflare` | 签名或项目区域错误被当成限流重试 |
| 订阅和客户端登录 | `copilot`、`antigravity`、`grok`、`cline`、`opencode` | 读取本机登录文件，只允许用户点导入 |
| 国内厂商 | `doubao`、`bailian`、`longcat`、`modelscope` | 私有思考字段丢失 |
| 托管与聚合 | `mistral`、`nanogpt`、`fireworks`、`cerebras`、`zenmux`、`jina` | 不支持的参数原样发出导致 400 |

有厂商差异才加插件代码。按官方资料确定地址、鉴权、协议、模型映射、刷新与过期、终止标记、用量、错误与限流格式。账号和鉴权实测覆盖变更的凭据路径；共用转换及分块行为引用前序 PR。

## 持续核对 #183 第 7 组

1. 每个适配分支在清单里记录所依据的官方版本和竞品提交。
2. 开工时和发版前各比对一次，先看清单列出的文件，再从 upstream 的路由、注册表和调用图查新增文件与接口，并补进清单。发现差异就在对应 ID 下加一行，写明来源链接、受影响格子和处理分支。
3. 客户端身份值优先取自下游请求，缺失时仅在 H 的透传例外获准后使用可信模板。
4. 不新增定时工作流。网关里唯一的定时查询是 H 的版本发现插件。
5. 交接。#152 的图片 ABI 与现行插件 SDK ABI 可能冲突，T 开工前比对两边，版本只升一次。#181 与 U、D 可能改同一批界面文件，#167 脚本与 B 的产物校验相关，开工前按两者当时的合并状态对齐。

反例是只改版本号不核对字段，或把竞品行为当成官方协议。

## 关联需求 #193 账号隔离和降质检测（仅登记）

[#193](https://github.com/silverwolf-x/elainahub/issues/193) 挂接 H、P、I 和现有账号基座，不新增工作包和账号入口，本节不代表已开发。中转站归 #184，本项不重复实现共享探针。

参考与现状如下。

1. 参考 [codex-proxy-rs](https://github.com/zyycn/codex-proxy-rs) 的 credential/affinity.rs 和 transport/websocket/exchange/mod.rs，核对绑定与连接复用。
2. 对照 sub2api 的 `openai_codex_turn_state.go`，轮次状态按签发账号隔离。
3. 降质检测参考生态插件 [cpr-jzjc](https://github.com/Victor-Tau/cpr-jzjc)。它不是 codex-proxy-rs 原生能力，结论不当作原生结论。
4. 降质检测沿用 `plugins/codex-guard/src/state.rs`、`plugins/model-check` 和 `src/accounts/cooling.rs`。现有代码按连续两轮命中判降质、连续两轮正常恢复，效果待验证。

1. 账户健康（含凭据异常）、降质信号、额度与限流、网络故障分开记录。后三类和检测失败不得直接判降质。
2. 绑定下游密钥、实际账号、上游用户与工作区、会话和线程。客户端 Cookie 从不发给上游。轮次状态只回给签发它的出站身份，来源未知时删除。刷新、重试、换号、HTTP 和 WS 续接需隔离身份、限额和历史引用，不安全的续接直接拒绝。换号时清理旧的复用连接。关闭插件后隔离仍有效。
3. 被动判断以零额外上游调用为目标。主动复检设预算，命中后软避让，满足恢复条件后放回。
4. 绑定索引设上限，请求路径只查活跃绑定，不外查，不遍历历史。
5. 账号表显示判定证据、时间和原因，操作后读回结果。

## 待裁定事项

已批准 H 的统一出站隐私删除规则。#191 的客户端头适配例外（Claude Code、Codex 登录账号）也已获准，见上文 H 节和 `docs/plans/191-client-adaptation.md`。超时提案、其余头透传例外与模板启用、旧数据清理仍待用户决定。缺配套产物时自动补编的例外未获准。本文描述计划与观察，功能状态以对应 PR 证据为准。

## 附录 逐项账本

本附录的行号指向 `97-axonhub-translate.md`。账本 ID 的前缀与上文工作包字母是两套命名。写作“包 T”“包 M”的是工作包，写作 `T1`、`M1` 的是账本条目。分包已按 9 组逐条做语义复核，并按场景实际归属改派。复核只定归属，不代表业务已验证。原归类为“不做”或“已有”的条目全部保留并重新核对。

跨组条目由所标的包负责实现和勾选，协同包参与验收。R92、C9、T45 由 I 与 T 一起验收重放，T50 由主包 L 与包 T 一起验收，M67 和 MT28 由 H 与 P 一起验收。T41 另核 `reasoning.context` 原样保留。

账本 517 条的分派计数如下。

| 包 | A | H | I | L | P | T | V | 合计 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 条数 | 3 | 14 | 11 | 4 | 23 | 427 | 35 | 517 |

同一行为的代码位置、实测或截图只在负责的 PR 记录一次，列出覆盖的 ID。标注证据是静态还是实测；没有依据的条目保持未勾选。

<details>
<summary>R1 至 R93，Responses 行为，93 条</summary>

本组关注流与非流两种形态的上下游行为。

- [ ] [R1](97-axonhub-translate.md#L214) Messages/Chat→Codex 上游,请求:长度上限。包 T，重审
- [ ] [R2](97-axonhub-translate.md#L215) 任意→Codex,请求:stream/store。包 T，原记已有，复核
- [ ] [R3](97-axonhub-translate.md#L216) 任意→Codex,请求:include/summary/parallel 默认值。包 T，重审
- [ ] [R4](97-axonhub-translate.md#L217) 任意→Codex,请求:删 user、metadata。包 T，原记已有，复核
- [ ] [R5](97-axonhub-translate.md#L218) 任意→Codex,请求:instructions 缺省。包 T，重审
- [ ] [R6](97-axonhub-translate.md#L219) Chat/Messages→Responses,请求:单条纯文本。包 T，原记已有，复核
- [ ] [R7](97-axonhub-translate.md#L220) system/developer。包 T
- [ ] [R8](97-axonhub-translate.md#L221) Chat→Responses:json_object 但 input 里没有 "json"。包 T
- [ ] [R9](97-axonhub-translate.md#L222) 任意→Responses:response_format/verbosity。包 T，原记已有，复核
- [ ] [R10](97-axonhub-translate.md#L223) Responses→其它:metadata、include、max_tool_calls、truncation、prompt_cache_retention。包 T，原记已有，复核
- [ ] [R11](97-axonhub-translate.md#L224) Responses→Responses:不认识的顶层字段(client_metadata、context_management、prompt 等)。包 T，原记已有，复核
- [ ] [R12](97-axonhub-translate.md#L225) Responses→其它:previous_response_id/conversation/prompt。包 I，重审
- [ ] [R13](97-axonhub-translate.md#L226) 客户端带 stream_id。包 T，重审
- [ ] [R14](97-axonhub-translate.md#L227) Responses→Chat/Messages:连续的 function_call。包 T，原记已有，复核
- [ ] [R15](97-axonhub-translate.md#L228) Responses→Chat/Messages:调用和结果之间插了别的消息。包 T，原记已有，复核
- [ ] [R16](97-axonhub-translate.md#L229) Responses 历史:reasoning 后面跟调用或正文。包 T，原记已有，复核
- [ ] [R17](97-axonhub-translate.md#L230) 多段 reasoning 各带密文。包 T，原记已有，复核
- [ ] [R18](97-axonhub-translate.md#L231) 空内容:响应没有任何输出项。包 T，重审
- [ ] [R19](97-axonhub-translate.md#L232) 空内容:工具结果为空。包 T，原记已有，复核
- [ ] [R20](97-axonhub-translate.md#L233) function_call_output 缺 output。包 T，重审
- [ ] [R21](97-axonhub-translate.md#L234) Codex Desktop 启动类输出没有 call_id(create_thread、goal 等)。包 T
- [ ] [R22](97-axonhub-translate.md#L235) Responses 流:refusal。包 T，原记已有，复核
- [ ] [R23](97-axonhub-translate.md#L236) input 里单独的 input_image / input_file 项(不在 message 里)。包 T
- [ ] [R24](97-axonhub-translate.md#L237) Responses→其它:input_image/input_file 只给 file_id。包 I，重审
- [ ] [R25](97-axonhub-translate.md#L238) 图片 detail。包 T
- [ ] [R26](97-axonhub-translate.md#L239) PDF 没有文件名。包 T，原记已有，复核
- [ ] [R27](97-axonhub-translate.md#L240) 工具结果带图片。包 T，原记已有，复核
- [ ] [R28](97-axonhub-translate.md#L241) Claude→Responses:strict 缺省。包 T，原记已有，复核
- [ ] [R29](97-axonhub-translate.md#L242) 任意→Responses:JSON Schema 清洗。包 T
- [ ] [R30](97-axonhub-translate.md#L243) Responses namespace 工具→其它。包 T，原记已有，复核
- [ ] [R31](97-axonhub-translate.md#L244) 拼接后两个工具撞名。包 P
- [ ] [R32](97-axonhub-translate.md#L245) namespace 组内的自定义工具。包 T，原记已有，复核
- [ ] [R33](97-axonhub-translate.md#L246) Responses→其它:custom 自由文本工具。包 T，原记已有，复核
- [ ] [R34](97-axonhub-translate.md#L247) local_shell/shell/apply_patch/tool_search。包 T，原记已有，复核
- [ ] [R35](97-axonhub-translate.md#L248) additional_tools 项(Responses Lite)。包 T，原记已有，复核
- [ ] [R36](97-axonhub-translate.md#L249) tool_search_output 搜到的工具。包 T，原记已有，复核
- [ ] [R37](97-axonhub-translate.md#L250) tool_choice:allowed_tools 带 tools 清单。包 T
- [ ] [R38](97-axonhub-translate.md#L251) tool_choice 指向的工具被丢掉/没有工具。包 T，原记已有，复核
- [ ] [R39](97-axonhub-translate.md#L252) parallel_tool_calls 且无工具。包 T，原记已有，复核
- [ ] [R40](97-axonhub-translate.md#L253) 工具调用编号。包 T，原记已有，复核
- [ ] [R41](97-axonhub-translate.md#L254) function_call 的 arguments 是对象不是字符串。包 T，原记已有，复核
- [ ] [R42](97-axonhub-translate.md#L255) 上游流:参数只在 done 事件里给。包 T
- [ ] [R43](97-axonhub-translate.md#L256) 上游流:工具名迟到(added 里没名字)。包 T
- [ ] [R44](97-axonhub-translate.md#L257) 上游流:自定义工具 input 只在最终事件。包 T，原记已有，复核
- [ ] [R45](97-axonhub-translate.md#L258) 工具参数残缺(被截断)。包 T
- [ ] [R46](97-axonhub-translate.md#L259) 推理强度换算。包 T
- [ ] [R47](97-axonhub-translate.md#L260) reasoning.effort=none→Responses 上游。包 T
- [ ] [R48](97-axonhub-translate.md#L261) 只给推理预算(无 effort)→Responses。包 T，重审
- [ ] [R49](97-axonhub-translate.md#L262) reasoning.summary/generate_summary/context。包 T，重审
- [ ] [R50](97-axonhub-translate.md#L263) 客户端没给推理但要密文(include)。包 T，原记已有，复核
- [ ] [R51](97-axonhub-translate.md#L264) 上游没给摘要,推理在 content/reasoning_content。包 T，原记已有，复核
- [ ] [R52](97-axonhub-translate.md#L265) 多段摘要。包 T，原记已有，复核
- [ ] [R53](97-axonhub-translate.md#L266) 加密推理:added 是临时值,done 是最终值。包 T
- [ ] [R54](97-axonhub-translate.md#L267) 别家签名混进 Responses 历史。包 T，原记已有，复核
- [ ] [R55](97-axonhub-translate.md#L268) 上游拒绝旧密文(换账号)。包 T，原记已有，复核
- [ ] [R56](97-axonhub-translate.md#L269) 没有密文的 reasoning 回放给 Responses 上游。包 T，原记已有，复核
- [ ] [R57](97-axonhub-translate.md#L270) Claude→Responses:缓存键。包 P
- [ ] [R58](97-axonhub-translate.md#L271) 客户端显式给空缓存键。包 P，原记已有，复核
- [ ] [R59](97-axonhub-translate.md#L272) cache_control 断点→Responses。包 P，原记已有，复核
- [ ] [R60](97-axonhub-translate.md#L273) 上游 response.completed 但 status=failed/cancelled。包 T
- [ ] [R61](97-axonhub-translate.md#L274) status=incomplete 但没有 reason。包 T
- [ ] [R62](97-axonhub-translate.md#L275) response.cancelled 事件。包 T
- [ ] [R63](97-axonhub-translate.md#L276) content_filter。包 T，原记已有，复核
- [ ] [R64](97-axonhub-translate.md#L277) 结束后传输层又出错。包 T，原记已有，复核
- [ ] [R65](97-axonhub-translate.md#L278) 上游没有终态就断流 / 只有 [DONE]。包 T，原记已有，复核
- [ ] [R66](97-axonhub-translate.md#L279) 用量:缓存读、缓存写、推理。包 T
- [ ] [R67](97-axonhub-translate.md#L280) 用量含缓存口径(Messages↔Responses)。包 T，原记已有，复核
- [ ] [R68](97-axonhub-translate.md#L281) 失败的终态也带用量。包 T
- [ ] [R69](97-axonhub-translate.md#L282) 每个分片都塞零用量的上游。包 T，重审
- [ ] [R70](97-axonhub-translate.md#L283) 响应 cost 字段。包 T，重审
- [ ] [R71](97-axonhub-translate.md#L284) Claude/Chat→Responses:web_search。包 T
- [ ] [R72](97-axonhub-translate.md#L285) web_search_call 结果回给客户端、合并多次快照。包 T
- [ ] [R73](97-axonhub-translate.md#L286) Claude 搜索历史→Responses。包 T
- [ ] [R74](97-axonhub-translate.md#L287) 引用/标注 annotations。包 T
- [ ] [R75](97-axonhub-translate.md#L288) 错误码:response.failed/error 转给 Responses 客户端。包 T
- [ ] [R76](97-axonhub-translate.md#L289) 非 2xx 错误正文跨协议。包 T
- [ ] [R77](97-axonhub-translate.md#L290) 错误帧没有 type、字段嵌套、status 是字符串。包 T，原记已有，复核
- [ ] [R78](97-axonhub-translate.md#L291) compaction 项。包 T，重审
- [ ] [R79](97-axonhub-translate.md#L292) 上游没有 /responses/compact。包 T，原记已有，复核
- [ ] [R80](97-axonhub-translate.md#L293) 写给 Responses 客户端:事件次序。包 T，原记已有，复核
- [ ] [R81](97-axonhub-translate.md#L294) 推理项交错、密文晚到。包 T，重审
- [ ] [R82](97-axonhub-translate.md#L295) 终态 response 回显请求字段。包 T，重审
- [ ] [R83](97-axonhub-translate.md#L296) response.metadata/响应头类事件。包 H，重审
- [ ] [R84](97-axonhub-translate.md#L297) 非流式:上游回 SSE 要聚合成整段。包 T
- [ ] [R85](97-axonhub-translate.md#L298) 兼容中转对非流式请求直接回 JSON。包 T，原记已有，复核
- [ ] [R86](97-axonhub-translate.md#L299) Codex 头:Session-Id、turn-state、window-id 等透传。包 H，重审
- [ ] [R87](97-axonhub-translate.md#L300) Codex 伪造身份:假 User-Agent、Originator=自家、假 installation_id/turn-metadata/thread/window/beta 头、假时间戳、Conversation_id、guardian 头。包 H，重审
- [ ] [R88](97-axonhub-translate.md#L301) 删客户端归属头(X-Title、Http-Referer、X-Zcode-* 等)。包 H
- [ ] [R89](97-axonhub-translate.md#L302) Responses Lite 头。包 H
- [ ] [R90](97-axonhub-translate.md#L303) alpha/search(Codex 独立搜索端点)。包 A
- [ ] [R91](97-axonhub-translate.md#L304) WebSocket:复用连接时只发新增 input,前缀按指纹比对。包 T
- [ ] [R92](97-axonhub-translate.md#L305) WebSocket:发送前连接已关才重试;发过就不重放;带 previous_response_id 时报恢复错误。包 I，与 T 协同验收重放
- [ ] [R93](97-axonhub-translate.md#L306) WS 退回 HTTP:去掉 responses_websockets beta 头;Codex 去掉 previous_response_id。包 I

</details>

<details>
<summary>C1 至 C21，C 组，21 条</summary>

本组关注字段映射与显式丢失项。

- [ ] [C1](97-axonhub-translate.md#L312) Codex WS 复用连接,第 2 轮。输入:整段历史 input。期望:只发 previous_response_id + 新增项;对不上就发全量。包 T
- [ ] [C2](97-axonhub-translate.md#L313) WS 连接空闲 10 分钟后来下一轮。期望:还用原连接。包 T
- [ ] [C3](97-axonhub-translate.md#L314) WS 上游发 response.cancelled 后不再发数据、不关连接。期望:立刻结束并丢掉连接。包 T
- [ ] [C4](97-axonhub-translate.md#L315) 复用连接时上游回 error,code=previous_response_not_found。期望:400 同名错误,提示重发全量;连接淘汰。包 I，原记已有，复核
- [ ] [C5](97-axonhub-translate.md#L316) WS 错误帧没有 type:{"error":{"message":"x"},"status":429};status 也可能是字符串。期望:立即结束,状态 429,原因 x。包 T
- [ ] [C6](97-axonhub-translate.md#L317) 连官方 WS。期望:协商 permessage-deflate(不共享字典)。包 T，重审
- [ ] [C7](97-axonhub-translate.md#L318) 发几 MB 的 response.create。期望:按 1MiB 分片,中间能回 pong。包 T
- [ ] [C8](97-axonhub-translate.md#L319) WS 请求正文里有超过 u64 的整数、或工具 schema 的键有特定顺序。期望:数字原样。包 T
- [ ] [C9](97-axonhub-translate.md#L320) 发送前发现旧连接已关。期望:换新连接用原始请求重发;带 previous_response_id 的报恢复错误;写到一半失败不重发。包 I，与 T 协同验收重放
- [ ] [C10](97-axonhub-translate.md#L321) 工具 schema 是 {"type":"object"}(无参工具)。期望:补 properties:{}。包 T
- [ ] [C11](97-axonhub-translate.md#L322) strict=true 的工具,schema 缺 additionalProperties:false 或 required 不全。期望:补齐。包 T，重审
- [ ] [C12](97-axonhub-translate.md#L323) Chat 请求 {"user":"alice"},没有 prompt_cache_key。期望:user 仍是 user,缓存键另算。包 P
- [ ] [C13](97-axonhub-translate.md#L324) Claude 历史里有已执行的搜索(server_tool_use + web_search_tool_result)。期望:写成 assistant 文本,不当待执行函数。包 T
- [ ] [C14](97-axonhub-translate.md#L325) Anthropic 客户端带 web_search 工具;或 tool_choice 点名 web_search。期望:include 加 web_search_call.action.sources;choice 写成 {type:web_search}(有同名函数则仍是 function)。包 T
- [ ] [C15](97-axonhub-translate.md#L326) 写给 Responses 客户端的 function_call_arguments.done。期望:带 name、call_id、namespace。包 T
- [ ] [C16](97-axonhub-translate.md#L327) 还没发出任何事件上游就断了。期望:发 error 事件,code=upstream_eof / timeout。包 T
- [ ] [C17](97-axonhub-translate.md#L328) 非流式客户端走强制流式:done 事件先到 output_index=1 后到 0,终态 output=[]。期望:按序号 [0,1]。包 T
- [ ] [C18](97-axonhub-translate.md#L329) 非流式客户端走强制流式，上游回 response.incomplete,正文只有 delta 没有 output_item.done。期望:保留半截正文。包 T
- [ ] [C19](97-axonhub-translate.md#L330) Codex 账号发 codex-auto-review、拉模型目录。包 V，重审
- [ ] [C20](97-axonhub-translate.md#L331) Codex 客户端带 x-openai-internal-codex-responses-lite,被转到 Chat/Claude 上游,或发往非官方站。期望:删掉。包 H
- [ ] [C21](97-axonhub-translate.md#L332) Responses WS 客户端发 generate:false 预热、stream_id。包 T，重审

</details>

<details>
<summary>T1 至 T53，T 组，53 条</summary>

本组验收约束：同协议原样和跨协议转换分开验收。

- [ ] [T1](97-axonhub-translate.md#L338) 状态异常又带工具调用:status=failed/cancelled/incomplete(无原因),output 里 function_call 参数只有 `{"city":`。期望结束原因 error/cancelled/length,不能是 tool_calls。包 T
- [ ] [T2](97-axonhub-translate.md#L339) 上游事件 response.cancelled / 状态拼作 canceled。包 T
- [ ] [T3](97-axonhub-translate.md#L340) 参数只在 function_call_arguments.done 给,之后直接 completed(output 为空),没有 output_item.done。期望客户端拿到完整 JSON。包 T
- [ ] [T4](97-axonhub-translate.md#L341) added 里没有 name,name/namespace 只在 done 事件给;或参数增量先到、名字最后到。期望客户端收到一个带名字和完整参数的调用。包 T
- [ ] [T5](97-axonhub-translate.md#L342) 增量已发 `{\"city\":`,done 给全量 `{"city":"Paris"}`,id/name 在 done 里重复(issue #2648:SDK 把重复字段拼接,37 字符 id 变 74,下一轮超 64 被拒)。包 T，原记已有，复核
- [ ] [T6](97-axonhub-translate.md#L343) 最终参数只是键顺序/空白不同 → 不重发;大整数 9007199254740992 对 ...993 → 报错。包 T，重审
- [ ] [T7](97-axonhub-translate.md#L344) 事件流里 error 帧没有 type 也没有 event 名:`{"error":{"type":"invalid_request_error","code":"bad_request",...}}`。期望立即失败并带原因。包 T
- [ ] [T8](97-axonhub-translate.md#L345) WS 错误帧:status 是字符串"503"/小数 400.9、code 是数字、嵌套 error 为空串。期望:不可用的 status 归 502 可重试,正文保留原帧。包 T，原记已有，复核
- [ ] [T9](97-axonhub-translate.md#L346) response.failed 的 error.code 是 context_length_exceeded / server_is_overloaded;非流式 status=failed 正文。期望保留 code/type/message/param,客户端错误类不当可重试。包 T
- [ ] [T10](97-axonhub-translate.md#L347) response.failed 没有 code、只有 message;或 response:{} 空对象。包 T，原记已有，复核
- [ ] [T11](97-axonhub-translate.md#L348) 完成事件顶层带字符串 status(`"status":"completed"`),错误事件带数字 status 429。包 T，原记已有，复核
- [ ] [T12](97-axonhub-translate.md#L349) created_at 写成 1786360449.0。包 T，原记已有，复核
- [ ] [T13](97-axonhub-translate.md#L350) 流中途传输出错:还没开始回复发 error 事件;已开始发 response.failed(code=stream_error)。包 T
- [ ] [T14](97-axonhub-translate.md#L351) 两个推理项交错增量 rs_a/rs_b/rs_a,期望增量立即下发、各归各的项、按 output_index 排序。包 T，重审
- [ ] [T15](97-axonhub-translate.md#L352) 没有 id、没有密文的推理增量,遇到消息/工具边界要各自关项;无元数据的密文分片 part1+part2 拼在一起。包 T
- [ ] [T16](97-axonhub-translate.md#L353) 每个 chunk 都带全零 usage(issue #2615,ModelScope),真实用量在末尾只含 usage 的 chunk;或在 finish chunk;或补全 token 合法为 0;或用量先于 finish_reason。包 T，原记已有，复核
- [ ] [T17](97-axonhub-translate.md#L354) 只有 completed、没有 output_item.* 的上游(内容全在 completed.output)。包 T
- [ ] [T18](97-axonhub-translate.md#L355) 重复的 completed / [DONE];完成后源再报错;没有终态就 [DONE]。包 T
- [ ] [T19](97-axonhub-translate.md#L356) 非流式聚合:content_index 为负数或超大要拒绝,不能 panic 或撑爆内存。包 T，原记已有，复核
- [ ] [T20](97-axonhub-translate.md#L357) 聚合时最终 item 没带 annotations,要保留先前增量里收到的。包 T
- [ ] [T21](97-axonhub-translate.md#L358) Chat response_format=json_object,"json" 只在 system 里。期望 input 第一条补 developer 提醒(issue #3004);assistant 或工具参数/结果里的 json 不算(#3005);用户消息里已有则不补。包 T
- [ ] [T22](97-axonhub-translate.md#L359) 零参数工具 schema 只写 `{"type":"object"}`。期望补 `properties:{}`。包 T
- [ ] [T23](97-axonhub-translate.md#L360) Claude tool_choice={type:tool,name:web_search} 对原生 web_search → {"type":"web_search"};同名自定义函数优先;include 追加 web_search_call.action.sources,不重复、不改共享请求。包 T
- [ ] [T24](97-axonhub-translate.md#L361) 两轮历史:上一轮 server_tool_use+结果 回传,同时有个客户端函数也叫 web_search。期望只有客户端那个成为 function_call,搜索历史写成文本(含查询、网址、失败时 unavailable)。包 T
- [ ] [T25](97-axonhub-translate.md#L362) 搜索结果给 Claude 客户端:server_tool_use+web_search_tool_result 成对,重复 done 和终态快照只算一次;来源只在终态才到、或只能从引用里取,也要补上;块不许重叠。包 T
- [ ] [T26](97-axonhub-translate.md#L363) Anthropic web_search 的 max_uses、strict、版本号、allowed_callers 不能漏进 Responses;只映射 allowed_domains 和 user_location(缺 type 补 approximate)。包 T
- [ ] [T27](97-axonhub-translate.md#L364) allowed_tools:往返原样;请求改过工具表后以新清单为准,不回放旧原文。包 T
- [ ] [T28](97-axonhub-translate.md#L365) 历史工具调用的 namespace 指向本轮没声明的组(retired)。期望仍拼成 retired__query。包 T，原记已有，复核
- [ ] [T29](97-axonhub-translate.md#L366) 函数名本身带组前缀(docs__search 同时声明在 docs 组外);tool_choice 里的名字不许改写;组内同名回程要变 docs__docs__search。包 P
- [ ] [T30](97-axonhub-translate.md#L367) Chat/Anthropic/Gemini/Ollama 上游回 docs__search,名字迟到(第二个分片才有)。期望回程拆成 name=search、namespace=docs。包 T
- [ ] [T31](97-axonhub-translate.md#L368) Claude 工具没写 strict → 发 Responses 时显式 strict=false,schema 原样;原生 Responses 请求不补。包 T，原记已有，复核
- [ ] [T32](97-axonhub-translate.md#L369) 工具结果只有图片(Codex view_image)、图文混合、含不支持部分。期望内容数组保序;不支持部分丢掉后为空串。包 T，原记已有，复核
- [ ] [T33](97-axonhub-translate.md#L370) 调用没有 call_id 的输出:create_thread、automation_update、goal_objective、codex_apps_open_page(带 namespace)转 Chat 时变 user 消息;普通 exec_command 缺 call_id 仍当工具结果;output 是数组带图也要保住。包 T
- [ ] [T34](97-axonhub-translate.md#L371) 历史里 reasoning summary 为空且无密文,其后跟 additional_tools / tool_search_call。期望跳过推理项后,原始项的相对位置不变;二次转换不重复。包 T，原记已有，复核
- [ ] [T35](97-axonhub-translate.md#L372) 原文回放的工具表和当前工具表不一致(被改过)时不回放旧原文;没有工具时 tool_choice 必须删。包 T，原记已有，复核
- [ ] [T36](97-axonhub-translate.md#L373) input 项带 reasoning_content(字符串或数组),对象则报错。包 T，重审
- [ ] [T37](97-axonhub-translate.md#L374) 客户端自己给的超长 prompt_cache_key 原样保留;只有网关生成的键才哈希;同一会话不同首条用户消息(含只差一张图)键不同。包 P
- [ ] [T38](97-axonhub-translate.md#L375) 压缩端点:previous_response_id 且没有 input、prompt_cache_options、service_tier 原样过;流式压缩请求报错。包 T，原记已有，复核
- [ ] [T39](97-axonhub-translate.md#L376) Codex 后端:透传正文带 max_output_tokens/max_tokens/max_completion_tokens 时不许透传,并删掉该字段。包 T，重审
- [ ] [T40](97-axonhub-translate.md#L377) Codex 后端:instructions 字段必须在(可为空串)。包 T，重审
- [ ] [T41](97-axonhub-translate.md#L378) 非官方中转时去掉 Responses Lite 头、不改客户端的 reasoning.context;官方保留。包 H，重审，验收另核 reasoning.context
- [ ] [T42](97-axonhub-translate.md#L379) 客户端私有归属头 Http-Referer、X-Title、X-Platform、X-Zcode-*、X-Os-Name 不许到 Codex,X-Custom 照转(issue #2635)。包 H
- [ ] [T43](97-axonhub-translate.md#L380) 伪造身份类断言:假 UA/Originator/Version/installation_id/turn 时间戳/beta 头/guardian 头/Conversation_id。包 H，重审
- [ ] [T44](97-axonhub-translate.md#L381) response.create 里不带 stream、background。包 T，原记已有，复核
- [ ] [T45](97-axonhub-translate.md#L382) 已发出后读失败:不许重发;发送前发现连接已关:无 previous_response_id 的整轮换新连接发一次,带的报"续接不可用"。包 I，重审，与 T 协同验收重放
- [ ] [T46](97-axonhub-translate.md#L383) 上游回 previous_response_not_found → 标记为不可重试的续接错误,不换账号乱试。包 I，原记已有，复核
- [ ] [T47](97-axonhub-translate.md#L384) failed/cancelled/incomplete 结束后连接不回池。包 T，原记已有，复核
- [ ] [T48](97-axonhub-translate.md#L385) 复用连接只发新增 input + previous_response_id;历史被改写或最新输出之外有差异就发全量;指纹忽略对象键序但区分大整数。包 T
- [ ] [T49](97-axonhub-translate.md#L386) 连接池要按组织头和会话分开;没有会话不进池;每请求追踪头不参与键。包 T
- [ ] [T50](97-axonhub-translate.md#L387) 终态后上游不发关闭帧也要结束;应答上游 ping(含大上传期间);空闲超时不算排队和消费慢的时间;超大消息。包 L，重审，与 T 协同
- [ ] [T51](97-axonhub-translate.md#L388) 客户端 stream_id、generate=false 预热帧转 HTTP 必须拒绝,不能变成真生成。包 T，重审
- [ ] [T52](97-axonhub-translate.md#L389) 只对官方后端协商 WS 压缩,不用客户端带来的扩展头。包 T，重审
- [ ] [T53](97-axonhub-translate.md#L390) 客户端在回答中途丢掉流,同一会话马上发下一轮。期望旧连接作废、新开一条。包 T，原记已有，复核

</details>

<details>
<summary>M1 至 M67，Messages，67 条</summary>

本组验收约束：thinking 签名、缓存断点和工具配对在第二轮请求中仍然正确。

- [ ] [M1](97-axonhub-translate.md#L398) Messages 客户端→别家；thinking.type=between_tools。包 T
- [ ] [M2](97-axonhub-translate.md#L399) 别家→Messages；请求没带任何缓存标记（Codex、Chat 客户端用 Claude）。包 P
- [ ] [M3](97-axonhub-translate.md#L400) Messages 客户端（Claude Code）→GPT；Read 工具参数带空的 pages。包 T
- [ ] [M4](97-axonhub-translate.md#L401) Claude Code→别家；联网搜索工具 web_search_20250305/20260209。包 T
- [ ] [M5](97-axonhub-translate.md#L402) Responses 上游→Claude Code；web_search_call 结果。包 T
- [ ] [M6](97-axonhub-translate.md#L403) 引用（citations）：流式 citations_delta、整段 text.citations。包 T
- [ ] [M7](97-axonhub-translate.md#L404) Anthropic 上游流里出现 server_tool_use（转换时）。包 T
- [ ] [M8](97-axonhub-translate.md#L405) Messages→别家；历史里的 server_tool_use / *_tool_result 块。包 T
- [ ] [M9](97-axonhub-translate.md#L406) 预算换档位。包 T
- [ ] [M10](97-axonhub-translate.md#L407) thinking.type=enabled 但没给预算和强度。包 T，重审
- [ ] [M11](97-axonhub-translate.md#L408) adaptive 没给强度。包 T，原记已有，复核
- [ ] [M12](97-axonhub-translate.md#L409) disabled；effort=max/xhigh 到 OpenAI。包 T
- [ ] [M13](97-axonhub-translate.md#L410) output_config.effort 写了不认识的值。包 T
- [ ] [M14](97-axonhub-translate.md#L411) thinking.type、tool_choice.type 不认识。包 T
- [ ] [M15](97-axonhub-translate.md#L412) 别家→Messages；只给强度。包 T，重审
- [ ] [M16](97-axonhub-translate.md#L413) minimal 强度。包 T，原记已有，复核
- [ ] [M17](97-axonhub-translate.md#L414) 开推理时强制工具 tool_choice=any/tool。包 T，原记已有，复核
- [ ] [M18](97-axonhub-translate.md#L415) 温度、top_p、top_k。包 T，原记已有，复核
- [ ] [M19](97-axonhub-translate.md#L416) max_tokens 缺省。包 T
- [ ] [M20](97-axonhub-translate.md#L417) max_tokens ≤0、messages 为空。包 T，重审
- [ ] [M21](97-axonhub-translate.md#L418) 只有 system/developer 消息→Messages。包 T
- [ ] [M22](97-axonhub-translate.md#L419) system/developer 合并。包 T，重审
- [ ] [M23](97-axonhub-translate.md#L420) Messages→别家；messages 里夹 role:system。包 P，重审
- [ ] [M24](97-axonhub-translate.md#L421) 开头的 x-anthropic-billing-header。包 P，原记已有，复核
- [ ] [M25](97-axonhub-translate.md#L422) 连续同角色消息、tool_result 和后续用户文字。包 T，原记已有，复核
- [ ] [M26](97-axonhub-translate.md#L423) 工具调用缺结果、结果无主、顺序乱。包 T，原记已有，复核
- [ ] [M27](97-axonhub-translate.md#L424) 空 text 块。包 T，原记已有，复核
- [ ] [M28](97-axonhub-translate.md#L425) 整条消息的内容类型目标不认（audio、只有 document 等）。包 T，重审
- [ ] [M29](97-axonhub-translate.md#L426) 图片和文件 Messages→别家。包 T，原记已有，复核
- [ ] [M30](97-axonhub-translate.md#L427) 别家→Messages；document 不是 PDF。包 T
- [ ] [M31](97-axonhub-translate.md#L428) tool_result 没有 content。包 T，原记已有，复核
- [ ] [M32](97-axonhub-translate.md#L429) tool_result 的 is_error、结果里的图片、缓存标记。包 T，原记已有，复核
- [ ] [M33](97-axonhub-translate.md#L430) 工具参数是空、null、缺 type 的 schema。包 T，原记已有，复核
- [ ] [M34](97-axonhub-translate.md#L431) strict、cache_control 在工具上。包 P，原记已有，复核
- [ ] [M35](97-axonhub-translate.md#L432) allowed_callers。包 T，重审
- [ ] [M36](97-axonhub-translate.md#L433) Anthropic 客户端执行类工具（bash、text_editor）→别家。包 T，原记已有，复核
- [ ] [M37](97-axonhub-translate.md#L434) tool_choice 映射。包 T，原记已有，复核
- [ ] [M38](97-axonhub-translate.md#L435) 并行工具开关。包 T，原记已有，复核
- [ ] [M39](97-axonhub-translate.md#L436) 工具编号含非法字符。包 T，重审
- [ ] [M40](97-axonhub-translate.md#L437) 工具参数残缺（被截断）。包 T，原记已有，复核
- [ ] [M41](97-axonhub-translate.md#L438) 流在没有结束原因时断开，参数不完整。包 T，重审
- [ ] [M42](97-axonhub-translate.md#L439) 思考签名识别来源。包 T，原记已有，复核
- [ ] [M43](97-axonhub-translate.md#L440) 同为 Messages 协议，中转渠道（DeepSeek、GLM 的签名）换到官方 Claude。包 T
- [ ] [M44](97-axonhub-translate.md#L441) 签名分成多个 signature_delta。包 T
- [ ] [M45](97-axonhub-translate.md#L442) 签名先于推理文字到、多个推理项交错。包 T，重审
- [ ] [M46](97-axonhub-translate.md#L443) 非 Anthropic 上游的推理写给 Claude Code，没有签名。包 T，重审
- [ ] [M47](97-axonhub-translate.md#L444) redacted_thinking 流式和整段。包 T，原记已有，复核
- [ ] [M48](97-axonhub-translate.md#L445) DeepSeek Anthropic 接口：开推理时历史助手消息要有 thinking 块。包 T
- [ ] [M49](97-axonhub-translate.md#L446) 缓存标记超过 4 个。包 P
- [ ] [M50](97-axonhub-translate.md#L447) 客户端标了部分断点时补足断点。包 P
- [ ] [M51](97-axonhub-translate.md#L448) thinking 块、空文字上的缓存标记。包 P，原记已有，复核
- [ ] [M52](97-axonhub-translate.md#L449) 顶层 cache_control（自动缓存）。包 P
- [ ] [M53](97-axonhub-translate.md#L450) Bedrock/Vertex 的顶层缓存标记、版本字段、URL、AWS 事件流、Bearer。包 V，重审
- [ ] [M54](97-axonhub-translate.md#L451) 停止原因。包 T，原记已有，复核
- [ ] [M55](97-axonhub-translate.md#L452) 用量：缓存读写并进输入，写给客户端再拆出。包 T，原记已有，复核
- [ ] [M56](97-axonhub-translate.md#L453) Moonshot 的 cached_tokens、输入已含缓存甚至为负。包 T
- [ ] [M57](97-axonhub-translate.md#L454) 缓存写入按 5 分钟/1 小时分项写给 Messages 客户端。包 T，重审
- [ ] [M58](97-axonhub-translate.md#L455) 推理 token。包 T，原记已有，复核
- [ ] [M59](97-axonhub-translate.md#L456) message_start 时用量未知；结束用量晚到。包 T，原记已有，复核
- [ ] [M60](97-axonhub-translate.md#L457) 重复的 content_block_stop、没有内容时的孤立 stop。包 T，原记已有，复核
- [ ] [M61](97-axonhub-translate.md#L458) ping、未知事件。包 T，原记已有，复核
- [ ] [M62](97-axonhub-translate.md#L459) 流里的错误事件格式各异（zai 等包一层 data）。包 T
- [ ] [M63](97-axonhub-translate.md#L460) 给 Messages 客户端的错误类型。包 T
- [ ] [M64](97-axonhub-translate.md#L461) 非 200 上游错误换成客户端协议格式。包 T，原记已有，复核
- [ ] [M65](97-axonhub-translate.md#L462) 整段回复聚合（上游只给流）。包 T，原记已有，复核
- [ ] [M66](97-axonhub-translate.md#L463) anthropic-beta：老版搜索加 web-search-2025-03-05；多个值合并。包 H
- [ ] [M67](97-axonhub-translate.md#L464) Claude Code 渠道：假 User-Agent 和 X-Stainless 头、假系统提示词、假 user_id、工具名加 proxy_ 前缀、?beta=true。包 H，重审，与 P 协同

</details>

<details>
<summary>MT1 至 MT30，MT 组，30 条</summary>

本组关注请求正文与丢失项记录。

- [ ] [MT1](97-axonhub-translate.md#L470) content 是 null 或数字；system 是数字或非法数组。包 T
- [ ] [MT2](97-axonhub-translate.md#L471) 计费头写成字符串形式的 system，或大小写不同。包 P
- [ ] [MT3](97-axonhub-translate.md#L472) thinking.display=summarized/omitted。包 T
- [ ] [MT4](97-axonhub-translate.md#L473) tool_choice={type:tool} 没有 name。包 T
- [ ] [MT5](97-axonhub-translate.md#L474) 上游先给签名、后给推理文字。包 T
- [ ] [MT6](97-axonhub-translate.md#L475) 两个推理项交错：文字A、文字B、签名A、签名B。包 T
- [ ] [MT7](97-axonhub-translate.md#L476) 结束原因和真实用量在同一块，之后流不关。包 T，重审
- [ ] [MT8](97-axonhub-translate.md#L477) 每块带全零 usage，末尾单独给真值（ModelScope）。包 T，原记已有，复核
- [ ] [MT9](97-axonhub-translate.md#L478) message_start 用量为 0，输入用量在 message_delta（智谱）。包 T，原记已有，复核
- [ ] [MT10](97-axonhub-translate.md#L479) 参数截断但上游明确说了停因。包 T，原记已有，复核
- [ ] [MT11](97-axonhub-translate.md#L480) 断流时参数是 null、数组、数字、空白。包 T，重审
- [ ] [MT12](97-axonhub-translate.md#L481) 只有签名没有推理文字，后接文本或工具。包 T，原记已有，复核
- [ ] [MT13](97-axonhub-translate.md#L482) 只有 server_tool_use/mcp_tool_use 调用就结束。包 T
- [ ] [MT14](97-axonhub-translate.md#L483) Responses 搜索结果整形。包 T
- [ ] [MT15](97-axonhub-translate.md#L484) 搜索调用、结果、正文的流式往返。包 T
- [ ] [MT16](97-axonhub-translate.md#L485) 未知搜索版本；不带版本；名叫 web_search 的普通函数。包 T，原记已有，复核
- [ ] [MT17](97-axonhub-translate.md#L486) 引用没有正文块可挂；引用先于正文到。包 T
- [ ] [MT18](97-axonhub-translate.md#L487) 别家回复里带图片→Claude Code。包 T
- [ ] [MT19](97-axonhub-translate.md#L488) 工具结果里的空文字段。包 T，原记已有，复核
- [ ] [MT20](97-axonhub-translate.md#L489) 工具 parameters 是 null。包 T，原记已有，复核
- [ ] [MT21](97-axonhub-translate.md#L490) thinking 块没有签名；thinking_delta。包 T，原记已有，复核
- [ ] [MT22](97-axonhub-translate.md#L491) 历史里有 apply_patch 这类自定义工具，转给不支持的上游。包 T，原记已有，复核
- [ ] [MT23](97-axonhub-translate.md#L492) Chat 客户端的结束块。包 T，原记已有，复核
- [ ] [MT24](97-axonhub-translate.md#L493) budget_tokens 是负数或 0。包 T，重审
- [ ] [MT25](97-axonhub-translate.md#L494) DeepSeek 上游、客户端给原生预算。包 T
- [ ] [MT26](97-axonhub-translate.md#L495) 流没有 message_stop；或 message_stop 之后才报错。包 T，原记已有，复核
- [ ] [MT27](97-axonhub-translate.md#L496) Ollama/OpenCode 的 Messages 渠道。包 V，重审
- [ ] [MT28](97-axonhub-translate.md#L497) Claude Code 渠道。包 P，重审，与 H 协同
- [ ] [MT29](97-axonhub-translate.md#L498) Bedrock 事件流里的 exception/error 帧。包 V，重审
- [ ] [MT30](97-axonhub-translate.md#L499) tool_use 的参数只放在 content_block_start、没有增量。包 T，原记已有，复核

</details>

<details>
<summary>H1 至 H83，Chat，83 条</summary>

本组验收约束：工具调用编号、顺序和用量在回包中可对账。

- [ ] [H1](97-axonhub-translate.md#L507) 别家→Chat 请求：思考强度。包 T
- [ ] [H2](97-axonhub-translate.md#L508) 别家→DeepSeek：开关思考。包 T
- [ ] [H3](97-axonhub-translate.md#L509) 别家→智谱 GLM：强度。包 T
- [ ] [H4](97-axonhub-translate.md#L510) 别家→百炼：关思考。包 V
- [ ] [H5](97-axonhub-translate.md#L511) 别家→Chat：用户关思考（effort none）。包 T
- [ ] [H6](97-axonhub-translate.md#L512) Chat 进→别家：thinking.type=disabled。包 T
- [ ] [H7](97-axonhub-translate.md#L513) 缓存键 prompt_cache_key（Codex/Chat→Chat）。包 P
- [ ] [H8](97-axonhub-translate.md#L514) 没有缓存键时用会话号补。包 P
- [ ] [H9](97-axonhub-translate.md#L515) 超长 user（Claude Code 的 metadata.user_id）。包 P，重审
- [ ] [H10](97-axonhub-translate.md#L516) max_tokens 与 max_completion_tokens。包 T，原记已有，复核
- [ ] [H11](97-axonhub-translate.md#L517) 推理模型的采样参数。包 T，原记已有，复核
- [ ] [H12](97-axonhub-translate.md#L518) Kimi k2.6/k3 固定采样。包 T
- [ ] [H13](97-axonhub-translate.md#L519) Grok 推理模型。包 T
- [ ] [H14](97-axonhub-translate.md#L520) json_schema 输出格式（DeepSeek/Kimi/智谱）。包 T
- [ ] [H15](97-axonhub-translate.md#L521) stop / n / 老 functions。包 T，原记已有，复核
- [ ] [H16](97-axonhub-translate.md#L522) seed、penalty、logprobs、logit_bias、metadata、store。包 T，原记已有，复核
- [ ] [H17](97-axonhub-translate.md#L523) service_tier、verbosity。包 T，原记已有，复核
- [ ] [H18](97-axonhub-translate.md#L524) stream_options.include_usage。包 T，原记已有，复核
- [ ] [H19](97-axonhub-translate.md#L525) 多条 system 合并。包 T，重审
- [ ] [H20](97-axonhub-translate.md#L526) developer 角色。包 T，原记已有，复核
- [ ] [H21](97-axonhub-translate.md#L527) 同角色相邻消息。包 T，原记已有，复核
- [ ] [H22](97-axonhub-translate.md#L528) 空内容的助手消息。包 T
- [ ] [H23](97-axonhub-translate.md#L529) Responses 的 input_text/output_text 部件。包 T，原记已有，复核
- [ ] [H24](97-axonhub-translate.md#L530) 内容强制数组（LongCat）。包 V，重审
- [ ] [H25](97-axonhub-translate.md#L531) Codex Desktop 无编号的工具通知。包 P
- [ ] [H26](97-axonhub-translate.md#L532) 工具结果里带图。包 T，原记已有，复核
- [ ] [H27](97-axonhub-translate.md#L533) 文件链接（非 data URL 的文档）。包 T
- [ ] [H28](97-axonhub-translate.md#L534) file_id 文件。包 I，重审
- [ ] [H29](97-axonhub-translate.md#L535) 图片 detail。包 T
- [ ] [H30](97-axonhub-translate.md#L536) input_audio、video_url。包 T
- [ ] [H31](97-axonhub-translate.md#L537) 非 function 工具进 Chat。包 T，原记已有，复核
- [ ] [H32](97-axonhub-translate.md#L538) 空参数 schema。包 T，原记已有，复核
- [ ] [H33](97-axonhub-translate.md#L539) strict。包 T，原记已有，复核
- [ ] [H34](97-axonhub-translate.md#L540) 没有工具时的 tool_choice 和 parallel_tool_calls。包 T，原记已有，复核
- [ ] [H35](97-axonhub-translate.md#L541) tool_choice allowed_tools。包 T
- [ ] [H36](97-axonhub-translate.md#L542) GLM 只支持 auto。包 T
- [ ] [H37](97-axonhub-translate.md#L543) GLM 把 none 也改成 auto。包 T，原记已有，复核
- [ ] [H38](97-axonhub-translate.md#L544) 并行工具缺 index（Gemini 兼容端）。包 T，原记已有，复核
- [ ] [H39](97-axonhub-translate.md#L545) 流里参数交错、晚到。包 T，重审
- [ ] [H40](97-axonhub-translate.md#L546) 百炼工具参数后又补一个 {}。包 T
- [ ] [H41](97-axonhub-translate.md#L547) 百炼工具调用后还吐正文。包 T，原记已有，复核
- [ ] [H42](97-axonhub-translate.md#L548) 参数是对象不是字符串（Mistral）。包 T，原记已有，复核
- [ ] [H43](97-axonhub-translate.md#L549) 工具 id 是字符串 "null"（Mistral）。包 V，重审
- [ ] [H44](97-axonhub-translate.md#L550) 调用没结果、结果没调用、编号为空。包 T，原记已有，复核
- [ ] [H45](97-axonhub-translate.md#L551) 正文里的 XML 工具调用（NanoGPT）。包 V，重审
- [ ] [H46](97-axonhub-translate.md#L552) 历史思考回传的字段名。包 T，重审
- [ ] [H47](97-axonhub-translate.md#L553) 哪些模型要回传思考。包 T
- [ ] [H48](97-axonhub-translate.md#L554) DeepSeek 开思考时补空 reasoning_content。包 T
- [ ] [H49](97-axonhub-translate.md#L555) 别家的签名/密文。包 T，原记已有，复核
- [ ] [H50](97-axonhub-translate.md#L556) Gemini thought_signature（extra_content）。包 T
- [ ] [H51](97-axonhub-translate.md#L557) Copilot reasoning_text/opaque。包 V，重审
- [ ] [H52](97-axonhub-translate.md#L558) &lt;think> 标签混在正文。包 T，原记已有，复核
- [ ] [H53](97-axonhub-translate.md#L559) reasoning_details。包 T，原记已有，复核
- [ ] [H54](97-axonhub-translate.md#L560) Mistral 思考块数组。包 V，重审
- [ ] [H55](97-axonhub-translate.md#L561) 停止原因 sensitive（智谱）。包 T
- [ ] [H56](97-axonhub-translate.md#L562) 停止原因 model_length（Mistral）。包 T
- [ ] [H57](97-axonhub-translate.md#L563) finish_reason 是空串（Sensenova）。包 T，原记已有，复核
- [ ] [H58](97-axonhub-translate.md#L564) 用量：缓存读三种写法。包 T，原记已有，复核
- [ ] [H59](97-axonhub-translate.md#L565) 用量：顶层 reasoning_tokens（SGLang）。包 T
- [ ] [H60](97-axonhub-translate.md#L566) 用量：缓存写。包 T
- [ ] [H61](97-axonhub-translate.md#L567) 用量：流里尾部全零占位。包 T，原记已有，复核
- [ ] [H62](97-axonhub-translate.md#L568) 收尾：正常结束但没有 finish_reason。包 T，重审
- [ ] [H63](97-axonhub-translate.md#L569) 收尾：有 [DONE] 没有 finish_reason。包 T
- [ ] [H64](97-axonhub-translate.md#L570) 空 choices 的杂事件。包 T，原记已有，复核
- [ ] [H65](97-axonhub-translate.md#L571) xAI 空 delta 事件。包 T，原记已有，复核
- [ ] [H66](97-axonhub-translate.md#L572) 引用 annotations / citations。包 T
- [ ] [H67](97-axonhub-translate.md#L573) refusal。包 T，重审
- [ ] [H68](97-axonhub-translate.md#L574) OpenRouter 图像输出 delta.images。包 T
- [ ] [H69](97-axonhub-translate.md#L575) audio、logprobs 输出。包 T，重审
- [ ] [H70](97-axonhub-translate.md#L576) 流里的错误事件。包 T
- [ ] [H71](97-axonhub-translate.md#L577) Mistral/FastAPI 错误形状（object=error、detail）。包 T
- [ ] [H72](97-axonhub-translate.md#L578) OpenRouter 错误的 metadata.raw。包 T
- [ ] [H73](97-axonhub-translate.md#L579) 错误的 type、code（如 context_length_exceeded）。包 T
- [ ] [H74](97-axonhub-translate.md#L580) 错误里 code 是数字。包 T，原记已有，复核
- [ ] [H75](97-axonhub-translate.md#L581) 非流式整段回复。包 T，原记已有，复核
- [ ] [H76](97-axonhub-translate.md#L582) 多 choice。包 T，重审
- [ ] [H77](97-axonhub-translate.md#L583) 聚合时坏分块。包 T，原记已有，复核
- [ ] [H78](97-axonhub-translate.md#L584) 空 reasoning_content 保留。包 T，重审
- [ ] [H79](97-axonhub-translate.md#L585) Cerebras 不收 store。包 V，原记已有，复核
- [ ] [H80](97-axonhub-translate.md#L586) ModelScope 不收 metadata。包 V，原记已有，复核
- [ ] [H81](97-axonhub-translate.md#L587) Mistral 字段清理。包 V，重审
- [ ] [H82](97-axonhub-translate.md#L588) 豆包 request_id 用时间戳补造。包 V，重审
- [ ] [H83](97-axonhub-translate.md#L589) Vibe 计费标记剥除、伪装官方客户端的部分。包 P，重审

</details>

<details>
<summary>CT1 至 CT40，CT 组，40 条</summary>

本组验收约束：分片任意切分时结果一致。

- [ ] [CT1](97-axonhub-translate.md#L595) 百炼：工具调用参数 {"loc":"SF"} 发完后，同一 index 又来一片 "{}"（bailian/stream_filter_test IgnoresRedundantEmptyToolArgs）。期望：第二片清空。包 T
- [ ] [CT2](97-axonhub-translate.md#L596) 百炼：三段正文、工具调用、正文 "after tool calls"、finish（DropsTextAfterToolCalls）。期望：前三段照常逐片发，后面那段攒到结束再发。包 T，重审
- [ ] [CT3](97-axonhub-translate.md#L597) Kimi：模型 kimi-k2.7-code、k2.7-code-highspeed、k3.1-pro 带 temperature/top_p/两个 penalty（StripsFixedSamplingParams）。期望：四个都删；kimi-k2-0905-preview、moonshot-v1-8k 保留。包 T
- [ ] [CT4](97-axonhub-translate.md#L598) Grok：grok-3、grok-3-mini、grok-4*（名字含 non-reasoning 的除外）带 stop/penalty；grok-code-fast-1 保留（StripsUnsupportedReasoningParams）。包 T
- [ ] [CT5](97-axonhub-translate.md#L599) DeepSeek：没给强度时（deepseek-reasoner）。期望 thinking.type=enabled，且所有历史助手消息补 reasoning_content ""（Thinking、ReasoningContentFill 六例）。包 T
- [ ] [CT6](97-axonhub-translate.md#L600) GLM-5.3 强度换算：none/minimal/low/未知→low，medium/high→high，xhigh/max→max；5.2：none→关，minimal→low，其余原样；4.x：只发开关（zai/thinking_test）。包 T
- [ ] [CT7](97-axonhub-translate.md#L601) 智谱：模型不是 glm-x.y（如 gpt-4）且带强度。期望 thinking=enabled，删 reasoning_effort（NonGLMStripsReasoningEffort）。包 T
- [ ] [CT8](97-axonhub-translate.md#L602) 百炼：Chat 进带 reasoning_effort none 和 enable_thinking:true（OpenAIInboundReasoningNone）。期望只出 enable_thinking:false。包 V
- [ ] [CT9](97-axonhub-translate.md#L603) Chat 进：顶层 reasoning_budget、reasoning_summary（inbound_test）。期望带到上游。包 T，重审
- [ ] [CT10](97-axonhub-translate.md#L604) Cline 非流式回复包一层 {"success":true,"data":{...choices}}（UnwrapsClineData）。期望剥出 data。包 V，重审
- [ ] [CT11](97-axonhub-translate.md#L605) HTTP 200 或流里 {"success":false,"errors":[{"message":"quota exceeded"}]}（UsesErrorsFallback）。期望报错带 quota exceeded。包 T
- [ ] [CT12](97-axonhub-translate.md#L606) {"success":false,"error":"model not found"}（字符串）。包 T，原记已有，复核
- [ ] [CT13](97-axonhub-translate.md#L607) 余额用尽文案（"Insufficient balance..."）但状态 502：改成 402；"balance service unavailable" 保持原状（MapsBalanceExhaustionTo402 / KeepsStatus）。包 T，原记已有，复核
- [ ] [CT14](97-axonhub-translate.md#L608) Cline：user/system/developer 内容为空 "" 或只有空文本块。期望发 [{"type":"text","text":""}]，助手和 tool 保持 ""（NormalizesOnlyRequiredEmptyContent）。包 V，重审
- [ ] [CT15](97-axonhub-translate.md#L609) Cline 请求加 X-Client-Type: cline-cli（IdentifiesAsClineCLI）。包 H，重审
- [ ] [CT16](97-axonhub-translate.md#L610) OpenCode Go：按模型名分协议，deepseek→chat（带 thinking），grok/gpt→responses，minimax/qwen3→messages，其余 chat（TestRouteForModel）。包 V，重审
- [ ] [CT17](97-axonhub-translate.md#L611) OpenCode 会话头：客户端没给时生成 uuid（GeneratesSessionHeader）。包 H，重审
- [ ] [CT18](97-axonhub-translate.md#L612) 上游流里 usage 块后又来正文，或尾部全零 usage（AccountingProvenance 9 例）。包 T，原记已有，复核
- [ ] [CT19](97-axonhub-translate.md#L613) Perplexity/OpenRouter：顶层 citations 跨多块，去重排序后放回顶层（CitationsTopLevel、WithCitations）。包 T
- [ ] [CT20](97-axonhub-translate.md#L614) annotations 放在 choices[].message（和 delta 同时出现）里；url_citation 为 null 或 url 空要跳过（WithAnnotationsInMessage、WithInvalidAnnotations）。包 T
- [ ] [CT21](97-axonhub-translate.md#L615) 聚合时一行坏 JSON（invalid JSON chunk）。期望跳过继续。包 T，原记已有，复核
- [ ] [CT22](97-axonhub-translate.md#L616) 流里 refusal 分两片、非流式聚合要保留 refusal 字段（PreservesRefusal）。包 T，重审
- [ ] [CT23](97-axonhub-translate.md#L617) 上游 delta.audio、logprobs（PreservesAudio、Logprobs，含多 choice 交错）。包 T，重审
- [ ] [CT24](97-axonhub-translate.md#L618) finish_reason:"safety" 等未知值。包 T
- [ ] [CT25](97-axonhub-translate.md#L619) 流里 event: error，正文 {"error":{"code":"1311","message":..},"request_id":..}（StreamErrorEvent）。包 T
- [ ] [CT26](97-axonhub-translate.md#L620) HTTP 错误 code 是数字（NVIDIA 400 超词元）。包 T，原记已有，复核
- [ ] [CT27](97-axonhub-translate.md#L621) /v1/completions 旧补全接口（completion_*.go；DeepSeek 走 /beta 做补全）。包 A
- [ ] [CT28](97-axonhub-translate.md#L622) Mistral：历史助手带 thinking 块数组+closed:true，或只有 reasoning_content；出站换成 thinking 块，不带 reasoning 字段（ThinkingFromInboundNativeBlocks）。包 V，重审
- [ ] [CT29](97-axonhub-translate.md#L623) Mistral：name 只留在 tool 消息；developer→system；只放行 safe_prompt、prediction、guardrails、repetition_penalty 等原生字段；metadata 空值删掉（request_test）。包 V，重审
- [ ] [CT30](97-axonhub-translate.md#L624) Mistral/FastAPI 错误：{"object":"error","message":{"detail":[{msg}]}}、{"detail":"Invalid API Key"}、数组 detail（TransformError_Bodies 7 例）。包 T
- [ ] [CT31](97-axonhub-translate.md#L625) OpenRouter / NanoGPT：上游流自带 [DONE] 被滤掉，末尾一律补一个（outbound.go TransformStream）。包 V，重审
- [ ] [CT32](97-axonhub-translate.md#L626) OpenRouter 流片段同时有 reasoning 和 reasoning_details summary（or-reasoning-summary.chunk.json）。期望思考只出一遍 "**Planning** the"。包 T，原记已有，复核
- [ ] [CT33](97-axonhub-translate.md#L627) Cline 回复 reasoning_details 多段。期望 text 全部拼起来。包 T，原记已有，复核
- [ ] [CT34](97-axonhub-translate.md#L628) NanoGPT 正文里 &lt;Write ...>、结束标签写成 &lt;/use_tool>、开标签缺 >、&lt;use_tool name=..>（xml_parser_test 13 例）。包 V，重审
- [ ] [CT35](97-axonhub-translate.md#L629) 豆包/智谱 request_id：没给时用时间戳或会话号填。包 V，重审
- [ ] [CT36](97-axonhub-translate.md#L630) assistant 只有思考、没有正文和调用（ReasoningOnlyMessageKeepsContentField）。期望 content:""。包 T，原记已有，复核
- [ ] [CT37](97-axonhub-translate.md#L631) assistant 只有工具调用（ToolCallOnlyMessageKeepsContentField）。期望 content:""，不能是 null 或缺失。包 T
- [ ] [CT38](97-axonhub-translate.md#L632) xAI 订阅：请求带 xAI 命令行的版本号、客户端标识、User-Agent（uses_xAI_CLI_responses_identity）。包 H，重审
- [ ] [CT39](97-axonhub-translate.md#L633) usage.cost 是对象 {"usd":..,"hypercredits":..} 或数字（ObjectShapedUsageCost）。期望不解析失败。包 T，原记已有，复核
- [ ] [CT40](97-axonhub-translate.md#L634) /alpha/search 搜索请求原样转给 OpenAI 兼容上游，429 错误保留 type/code（alpha_search_test）。包 A

</details>

<details>
<summary>G1 至 G78，Gemini 与公共部分，78 条</summary>

本组验收约束：签名随对应内容块往返，换账号不复用。

- [ ] [G1](97-axonhub-translate.md#L642) Gemini客户端→Chat/Responses，结构化输出。包 T
- [ ] [G2](97-axonhub-translate.md#L643) 任意→Gemini，推理档位。包 T
- [ ] [G3](97-axonhub-translate.md#L644) 任意→Gemini 2.0/1.x、tts、image、认不出的名字。包 T
- [ ] [G4](97-axonhub-translate.md#L645) 任意→2.5，预算上下限。包 T
- [ ] [G5](97-axonhub-translate.md#L646) Gemini 2.5 强度换预算。包 T
- [ ] [G6](97-axonhub-translate.md#L647) Gemini客户端→别家，thinkingBudget=-1。包 T，原记已有，复核
- [ ] [G7](97-axonhub-translate.md#L648) Gemini客户端→别家，thinkingLevel=minimal。包 T，原记已有，复核
- [ ] [G8](97-axonhub-translate.md#L649) Gemini客户端→别家，includeThoughts。包 T
- [ ] [G9](97-axonhub-translate.md#L650) 任意→Gemini，采样惩罚和 seed。包 T
- [ ] [G10](97-axonhub-translate.md#L651) Chat→Gemini，max_tokens/stop。包 T，原记已有，复核
- [ ] [G11](97-axonhub-translate.md#L652) 任意→Gemini，多候选。包 T，重审
- [ ] [G12](97-axonhub-translate.md#L653) Gemini客户端，cachedContent。包 I，原记已有，复核
- [ ] [G13](97-axonhub-translate.md#L654) Gemini客户端，snake_case 写法。包 T，原记已有，复核
- [ ] [G14](97-axonhub-translate.md#L655) 任意→Gemini，system/developer。包 T，原记已有，复核
- [ ] [G15](97-axonhub-translate.md#L656) 任意→Gemini，只有 system 没有对话。包 T
- [ ] [G16](97-axonhub-translate.md#L657) Claude Code 等，对话中途的系统消息。包 P，原记已有，复核
- [ ] [G17](97-axonhub-translate.md#L658) 任意→Gemini，同角色相邻消息。包 T，重审
- [ ] [G18](97-axonhub-translate.md#L659) 任意→Gemini，空文字和空消息。包 T，原记已有，复核
- [ ] [G19](97-axonhub-translate.md#L660) 任意→Gemini，远程 URL 的 mimeType。包 T
- [ ] [G20](97-axonhub-translate.md#L661) Gemini客户端→别家，fileData 没给 mimeType。包 T
- [ ] [G21](97-axonhub-translate.md#L662) Gemini客户端→别家，音频和视频。包 T
- [ ] [G22](97-axonhub-translate.md#L663) 任意→Gemini，工具结果里的图片。包 T，原记已有，复核
- [ ] [G23](97-axonhub-translate.md#L664) 任意→Gemini，参数 schema。包 T，原记已有，复核
- [ ] [G24](97-axonhub-translate.md#L665) Gemini客户端→别家，大写类型。包 T
- [ ] [G25](97-axonhub-translate.md#L666) Gemini客户端→别家，引号里的整数。包 T
- [ ] [G26](97-axonhub-translate.md#L667) 任意→Gemini，strict 工具。包 T
- [ ] [G27](97-axonhub-translate.md#L668) Gemini客户端，mode=VALIDATED 或未知。包 T
- [ ] [G28](97-axonhub-translate.md#L669) Gemini客户端→别家，ANY+多个 allowedFunctionNames。包 T
- [ ] [G29](97-axonhub-translate.md#L670) 任意→Gemini，tool_choice auto/none/required/指定。包 T，原记已有，复核
- [ ] [G30](97-axonhub-translate.md#L671) 任意→Gemini，parallel=false。包 T，原记已有，复核
- [ ] [G31](97-axonhub-translate.md#L672) 任意→Gemini，联网搜索/代码执行/URL 读取。包 T
- [ ] [G32](97-axonhub-translate.md#L673) 任意→Gemini，工具调用和结果编号。包 T，重审
- [ ] [G33](97-axonhub-translate.md#L674) Gemini客户端，结果没带 id。包 T，原记已有，复核
- [ ] [G34](97-axonhub-translate.md#L675) Gemini→任意，上游没给调用 id。包 T，原记已有，复核
- [ ] [G35](97-axonhub-translate.md#L676) 任意→Gemini，工具结果形状。包 T，重审
- [ ] [G36](97-axonhub-translate.md#L677) 任意→Gemini，结果里有 $ref。包 T，原记已有，复核
- [ ] [G37](97-axonhub-translate.md#L678) 任意→Gemini，历史里的残缺参数。包 T
- [ ] [G38](97-axonhub-translate.md#L679) 任意→Gemini客户端，流式参数残缺。包 T
- [ ] [G39](97-axonhub-translate.md#L680) 任意→Vertex。包 V，重审
- [ ] [G40](97-axonhub-translate.md#L681) 任意→Gemini 3，别家发起的工具调用没签名。包 T，原记已有，复核
- [ ] [G41](97-axonhub-translate.md#L682) Claude/Chat客户端→Gemini，签名挂哪段。包 T，原记已有，复核
- [ ] [G42](97-axonhub-translate.md#L683) 任意→Gemini，别家签名。包 T，原记已有，复核
- [ ] [G43](97-axonhub-translate.md#L684) 任意→Gemini客户端，签名。包 T，重审
- [ ] [G44](97-axonhub-translate.md#L685) Gemini→任意，独立签名段/签名先于调用。包 T，原记已有，复核
- [ ] [G45](97-axonhub-translate.md#L686) Gemini→任意，停止原因。包 T
- [ ] [G46](97-axonhub-translate.md#L687) Gemini→任意，MALFORMED_FUNCTION_CALL。包 T，原记已有，复核
- [ ] [G47](97-axonhub-translate.md#L688) Gemini→任意，有工具调用但 STOP 晚到。包 T，原记已有，复核
- [ ] [G48](97-axonhub-translate.md#L689) Gemini→任意，promptFeedback 拦截。包 T，原记已有，复核
- [ ] [G49](97-axonhub-translate.md#L690) Gemini→任意，流中途的 error 块。包 T
- [ ] [G50](97-axonhub-translate.md#L691) 任意→Gemini客户端，错误。包 T
- [ ] [G51](97-axonhub-translate.md#L692) Gemini→任意，流没有 finishReason 就断。包 T，原记已有，复核
- [ ] [G52](97-axonhub-translate.md#L693) Gemini→任意，非流式聚合次序。包 T，原记已有，复核
- [ ] [G53](97-axonhub-translate.md#L694) Gemini→任意，responseId 只在部分块。包 T，原记已有，复核
- [ ] [G54](97-axonhub-translate.md#L695) Gemini→任意，用量。包 T，原记已有，复核
- [ ] [G55](97-axonhub-translate.md#L696) 任意→Gemini客户端，用量。包 T，原记已有，复核
- [ ] [G56](97-axonhub-translate.md#L697) Gemini↔任意，分模态用量。包 T，重审
- [ ] [G57](97-axonhub-translate.md#L698) Gemini→任意，联网引用。包 T
- [ ] [G58](97-axonhub-translate.md#L699) 任意→Gemini客户端，只有引用没内容的块。包 T
- [ ] [G59](97-axonhub-translate.md#L700) Gemini→任意，回复里的图片等 inlineData。包 T
- [ ] [G60](97-axonhub-translate.md#L701) Gemini客户端，responseModalities/imageConfig/safetySettings→别家。包 T，原记已有，复核
- [ ] [G61](97-axonhub-translate.md#L702) Gemini 上游流结束。包 T，原记已有，复核
- [ ] [G62](97-axonhub-translate.md#L703) 任意→Vertex，地址和凭证。包 V，重审
- [ ] [G63](97-axonhub-translate.md#L704) Chat→Gemini 的 OpenAI 兼容端点，签名。包 T
- [ ] [G64](97-axonhub-translate.md#L705) Chat→Gemini 的 OpenAI 兼容端点，thinking_config。包 T
- [ ] [G65](97-axonhub-translate.md#L706) Chat→Gemini 的 OpenAI 兼容端点，metadata 和 Google 原生工具。包 T，原记已有，复核
- [ ] [G66](97-axonhub-translate.md#L707) Chat→Gemini 的 OpenAI 兼容端点，错误正文是数组。包 T
- [ ] [G67](97-axonhub-translate.md#L708) Chat→Gemini 的 OpenAI 兼容端点，流里工具调用没有 index。包 T，原记已有，复核
- [ ] [G68](97-axonhub-translate.md#L709) 任意→Antigravity，请求外壳。包 V，重审
- [ ] [G69](97-axonhub-translate.md#L710) 任意→Antigravity，客户端身份。包 V，重审
- [ ] [G70](97-axonhub-translate.md#L711) 任意→Antigravity，系统提示词。包 V，重审
- [ ] [G71](97-axonhub-translate.md#L712) 任意→Antigravity，schema 清洗。包 V，重审
- [ ] [G72](97-axonhub-translate.md#L713) 清洗里的可空字段。包 V，原记已有，复核
- [ ] [G73](97-axonhub-translate.md#L714) 任意→Antigravity，工具模式和模型名。包 V，重审
- [ ] [G74](97-axonhub-translate.md#L715) 任意，空回复重试。包 T
- [ ] [G75](97-axonhub-translate.md#L716) 任意流式，首事件超时和重试前缓存上限。包 L，原记已有，复核
- [ ] [G76](97-axonhub-translate.md#L717) 任意，输出上限。包 T
- [ ] [G77](97-axonhub-translate.md#L718) 任意，渠道级强度映射。包 T
- [ ] [G78](97-axonhub-translate.md#L719) 任意↔任意，缓存标记模型。包 T，原记已有，复核

</details>

<details>
<summary>GT1 至 GT52，GT 组，52 条</summary>

本组验收约束：断流、超限和错误路径不得输出成功结束标记。

- [ ] [GT1](97-axonhub-translate.md#L725) Chat 客户端发 input_audio 或 video_url（outbound_convert_test: audio input、VideoURL、RemoteAudio）。包 T
- [ ] [GT2](97-axonhub-translate.md#L726) Gemini 客户端 fileData 声明了 application/pdf 或 video，URL 形式，转 Chat（filedata_mimetype_test、inbound_convert_test: VideoFileData）。包 T
- [ ] [GT3](97-axonhub-translate.md#L727) Chat 客户端用 extra_body.google.thinking_config 指定思考（thinking_outbound_test、outbound_test: ExtraBody 一组）。包 T
- [ ] [GT4](97-axonhub-translate.md#L728) 历史里别家或 Claude 的思考文字发给 Gemini（outbound_convert_test testdata: thinking request）。包 T，重审
- [ ] [GT5](97-axonhub-translate.md#L729) Gemini 预算换强度。包 T
- [ ] [GT6](97-axonhub-translate.md#L730) 上游流中途发 error 块 503 UNAVAILABLE（outbound_stream_test: ErrorChunk）。包 T
- [ ] [GT7](97-axonhub-translate.md#L731) 上游回多个候选（outbound_stream_test: PreservesMultipartThoughts）。包 T
- [ ] [GT8](97-axonhub-translate.md#L732) 流开头只有元数据、还没有正文时断流（pipeline_retry_test: KeepsMetadataPrivate、FailsClosedAtPreCommitBufferLimit）。包 L，重审
- [ ] [GT9](97-axonhub-translate.md#L733) 终止事件发出后上游读失败 unexpected EOF（responses_disconnect_after_completed_test、responses_truncated_upstream_test）。包 T，原记已有，复核
- [ ] [GT10](97-axonhub-translate.md#L734) 响应事件超过单事件大小上限（pipeline_retry_test: StreamEventTooLarge）。包 T，重审
- [ ] [GT11](97-axonhub-translate.md#L735) 非流式超时按渠道覆盖（response_timeout_test）。包 L，重审
- [ ] [GT12](97-axonhub-translate.md#L736) Antigravity 请求外壳的固定字段（antigravity/envelope.go）。包 V，重审
- [ ] [GT13](97-axonhub-translate.md#L737) 工具结果只有调用编号没有名字（outbound_convert_test: finds name from previous function call by ID）。包 T，原记已有，复核
- [ ] [GT14](97-axonhub-translate.md#L738) 并行工具结果（MultipleToolMessages）。包 T，原记已有，复核
- [ ] [GT15](97-axonhub-translate.md#L739) 并行工具调用只有首个带签名（inbound_convert_test、outbound_convert_test: ThoughtSignature 一组）。包 T，原记已有，复核
- [ ] [GT16](97-axonhub-translate.md#L740) 对象形 tool 结果（tool message with JSON content / non-JSON）。包 T，重审
- [ ] [GT17](97-axonhub-translate.md#L741) 结果里含 $ref 或只含 $defs（JSONSchemaRef、DefsWithoutRef；AxonHub 提交 #2972，修 #2854）。包 T，原记已有，复核
- [ ] [GT18](97-axonhub-translate.md#L742) response_format 带 OpenAI 外壳 name/schema（ResponseFormat 一组）。包 T，原记已有，复核
- [ ] [GT19](97-axonhub-translate.md#L743) 工具 schema 用 const/enum（outbound_convert_parameters_test）。包 T，原记已有，复核
- [ ] [GT20](97-axonhub-translate.md#L744) 快照式 camelCase 与 snake_case 同时给（inbound_alias_test）。包 T，重审
- [ ] [GT21](97-axonhub-translate.md#L745) 只有 developer 消息（outbound_issue2505_test，issue #2505 已关闭）。包 T
- [ ] [GT22](97-axonhub-translate.md#L746) 空文字段挨着图片（outbound_empty_text_test）。包 T，原记已有，复核
- [ ] [GT23](97-axonhub-translate.md#L747) 尾部签名随 stop 到达、没有工具调用（signature_replay_test；inbound_stream_test: FinishOnlyChunk）。包 T，重审
- [ ] [GT24](97-axonhub-translate.md#L748) 签名前缀识别（shared/gemini_test）。包 T，重审
- [ ] [GT25](97-axonhub-translate.md#L749) Gemini 3 按型号给档位和预算上下限（thinking_outbound_test）。包 T
- [ ] [GT26](97-axonhub-translate.md#L750) strict 工具与 tool_choice 组合（strict_test）。包 T
- [ ] [GT27](97-axonhub-translate.md#L751) 引号整数 minItems:"1" 等（ToolSchemaQuotedIntegers；提交 #3175）。包 T
- [ ] [GT28](97-axonhub-translate.md#L752) 只带引用、没有正文的流块（KeepsCitationOnlyChunks；提交 #3201）。包 T
- [ ] [GT29](97-axonhub-translate.md#L753) 引用双向映射（CitationMetadata、GroundingMetadata 一组、integraion_test: GroundingRoundTrip）。包 T
- [ ] [GT30](97-axonhub-translate.md#L754) 工具参数分两块到达（AggregatesToolCallArguments）。包 T，原记已有，复核
- [ ] [GT31](97-axonhub-translate.md#L755) 签名和工具调用同一增量（CarriesReasoningOpaqueOntoToolCall）。包 T，重审
- [ ] [GT32](97-axonhub-translate.md#L756) STOP 在没有 parts 的后续块；每个候选单独记（FinishReasonAfterEarlierToolCall）。包 T，原记已有，复核
- [ ] [GT33](97-axonhub-translate.md#L757) 结束原因全表（FinishReasons，两个文件）。包 T
- [ ] [GT34](97-axonhub-translate.md#L758) 客户端方向结束原因（ConvertLLMToGeminiResponse_FinishReasons）。包 T，原记已有，复核
- [ ] [GT35](97-axonhub-translate.md#L759) 用量（CacheHitCalculation、ToolUsePromptTokens、BidirectionalConsistency）。包 T，原记已有，复核
- [ ] [GT36](97-axonhub-translate.md#L760) 没有 responseId（AllowsMissingResponseID）和没有调用编号（function call without ID）。包 T，原记已有，复核
- [ ] [GT37](97-axonhub-translate.md#L761) 坏 JSON 块、空数据、[DONE]（aggregator_test: SkipInvalidChunks）。包 T，原记已有，复核
- [ ] [GT38](97-axonhub-translate.md#L762) 图片回复和往返（integraion_test: GeminiImageResponse；aggregator_test InlineData）。包 T
- [ ] [GT39](97-axonhub-translate.md#L763) safetySettings、imageConfig、responseModalities 往返（SafetySettings、ImageConfig、ModalitiesRoundTrip）。包 T，原记已有，复核
- [ ] [GT40](97-axonhub-translate.md#L764) Vertex 清 functionCall id、按凭证选地址、逐请求认证配对（ClearFunctionIDs、vertex_base_url_test、credentials_test）。包 V，重审
- [ ] [GT41](97-axonhub-translate.md#L765) 基址带 /v1beta、/v1 或结尾 #（outbound_test: ClenupConfig、WithoutVersionSegment）。包 V，重审
- [ ] [GT42](97-axonhub-translate.md#L766) 安全拦截且无正文是否重试（empty_response_test: moderation terminal、unknown finish reason）。包 T
- [ ] [GT43](97-axonhub-translate.md#L767) 流式请求强制要用量（stream/usage_test）。包 T，原记已有，复核
- [ ] [GT44](97-axonhub-translate.md#L768) 重试次序和上限（pipeline_retry_test: RetryLogic、DoesNotRetryAfterContent、PreCommitError）。包 T，原记已有，复核
- [ ] [GT45](97-axonhub-translate.md#L769) 清洗旧 Schema（antigravity sanitizer 两个测试文件）。包 V，重审
- [ ] [GT46](97-axonhub-translate.md#L770) reasoning_item、model_contract、model_test、tools_test。包 T，原记已有，复核
- [ ] [GT47](97-axonhub-translate.md#L771) 审核拦截的空回复：finish_reason 是 content_filter 或 sensitive，没有正文（empty_response_moderation_integration_test）。包 T
- [ ] [GT48](97-axonhub-translate.md#L772) Chat 上游停因 sensitive（审核拦截回复，sensitive 归一为 content_filter）。包 T
- [ ] [GT49](97-axonhub-translate.md#L773) Responses 续接用的旧回复拿不到（continuation_retry_test）。包 I，原记已有，复核
- [ ] [GT50](97-axonhub-translate.md#L774) 工具重名：普通函数 docs__search 和命名空间 docs 里的 search（namespace_integration_test）。包 T
- [ ] [GT51](97-axonhub-translate.md#L775) 流断在有内容之后，或断在很多元数据之后（responses_retry_integration_test：17 条 response.created）。包 T，原记已有，复核
- [ ] [GT52](97-axonhub-translate.md#L776) response.failed 带 code；非流式回 200 但 status=failed。包 T，原记已有，复核

</details>

### 排除汇总的异常

附录表内归类为“不做”的有 112 条，归类为“已有”的有 196 条。第四节点名 102 个 ID。第四节有而附录未归“不做”的是 R7、H50、CT7。附录归“不做”而第四节漏列的 13 条是 R18、C21、T36、T41、T51、MT27、H46、GT8、GT10、GT11、GT23、GT31、GT41。第四节的汇总数不能当基数，以本账本为准。第四节的范围写法（如 R1–R3）不展开计数。

### 表外新增能力

X 项不计入 517 条。

#### 接口支持矩阵增项

来自 #183 第 5 组。

- [ ] X2 旧补全 `completions`，包 A。与账本 CT27 是同一项，两条用同一份实测证据一起勾选
- [ ] X3 审核 `moderations`，包 A
- [ ] X4 重排 `rerank`，包 A
- [ ] X5 实时 `realtime`，包 A
- [ ] X6 Gemini `interactions`，包 A
- [ ] X7 `ai-sdk` 数据流，包 A
- [ ] X8 `alpha-search`，包 A。与账本 R90、CT40 是同一接口，三条用同一份实测证据一起勾选
- [ ] X9 `decisions`，包 A
- [ ] X10 `systemone`，包 A
- [ ] X11 `image-edits`，包 M
- [ ] X12 `speech`，包 M
- [ ] X13 `transcriptions`，包 M
- [ ] X14 `videos`，包 M

#### 其他增项

- [ ] X1 [#192](https://github.com/silverwolf-x/elainahub/issues/192) TTFT，包 D，与 L 共用分支 `fix/issue-192-stream-timing`
- [ ] X15 提示词规则插件，包 Q

### 待做的复查

- [ ] X16 逐行复查 `PROTOCOLS.md`，缺账本条目的行补 X 编号。
- [ ] X17 固定一个新的 AxonHub commit，核对它与 `f444826` 的差异，逐项对到账本 ID 或新增 X 编号。
