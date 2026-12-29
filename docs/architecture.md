# elainahub 架构

本文描述现在的代码。功能来源见 [features.md](features.md)，范围和默认选择见 [PLAN.md](../PLAN.md)，构建见 [ci.md](ci.md)，研究记录见 [research/README.md](research/README.md)。类型和表结构以代码为准，本文只指到文件。

## 1. 设计原则

1. 只做网关。开一个端口，不读写客户端的配置文件。
2. 只有转发、路由、账号、存储、鉴权写死，其余是插件。
3. 同协议不转换：只改必须改的字节，签名和提示词缓存不受影响。
4. 请求路径不访问数据库。写库在单独的线程，写不进去也照常转发。
5. 失败判定是一张纯函数规则表，和 IO 分开。

## 2. 形状

小核心加固定钩子。没有任意中间件链，文本增量不经过钩子（协议转换除外）。插件只依赖 `sdk/`。

## 3. 为什么自己写

没有一个现成网关同时做到字节直通、按额度冷却、会话粘性、本地用量库和低资源占用。别家的做法按“至少两家共识”吸收，来源见 [features.md](features.md)。

## 4. 进程与部署

只支持 Windows。主程序 `elainahub.exe` 带系统托盘（`src/shell.rs`）和网页；托盘面板是单独的 `tray/elainahub-tray.exe`。默认监听 `127.0.0.1:8417`，客户端必须带密钥。

数据目录依次取：命令行指定、环境变量 `ELAINA_DATA_DIR`、程序旁有 `portable.txt` 时的 `data/`、`%LOCALAPPDATA%\elainahub`。

| 文件 | 内容 |
|---|---|
| `config.toml` | 唯一的配置来源，可手改 |
| `secrets.dat` | 凭据，DPAPI 加密，换电脑或 Windows 账户解不开 |
| `discovery.json` | 渠道探测结果的缓存，删掉会重新探测 |
| `backups/` | 配置备份，保留 10 份 |
| `telemetry.db` | 请求、尝试、头、汇总、健康状态和插件的表。删掉仍能启动 |

## 5. 模块

### 5.1 目录

```text
src/            main、shell（托盘）、lib、server、secrets、said（多语言文案）、types、notice、tasks、update
src/forward/    转发：proxy、relay、upload、scan、tap、outgoing、upstream、compact、ws
src/routing/    route（选账号）、rules（失败判定）、sticky（会话粘性）
src/accounts/   账号状态、冷却、额度、余额、登录、令牌刷新、导入、登录直通
src/channels/   渠道探测、模型名归类、new-api 和 sub2api 站点导入
src/store/      请求记录、写线程、查询、清理、脱敏、费用、SQLite
src/admin/      管理接口和网页
src/config/     配置读写
src/plugins/    插件加载和分发
sdk/            插件接口 elaina-plugin
plugins/        插件，每个目录一个 crate
channels/       渠道预设
ui/             NSH TSX 界面，网页和托盘面板共用
installer/      安装包和图标
tests/          公开接口测试
```

### 5.2 依赖方向

插件只依赖 `sdk/`，不引用主程序的类型，互相不依赖代码；要别的插件的数据就读它的表，并在清单 `needs` 里写明。

## 6. 插件

### 6.1 插拔方式

| 方式 | 做法 |
|---|---|
| 开关 | 界面插件页，或 `config.toml` 的 `[feature.<id>] enabled` |
| 编进主程序 | 根 `Cargo.toml` 的 `default` 特性列表 |
| 外部 DLL | 同一份源码编成 DLL，由 `src/plugins/dll.rs` 加载；同名时用 `use = "dll"` 选外部的。DLL 要用户点启用 |

内置和外部走同一张 C 函数表（`sdk/src/lib.rs` 的 `VTable`）。现有 12 个插件，`notify` 和 `sample` 默认不编进主程序。

### 6.2 钩子

| 钩子 | 时机 |
|---|---|
| `request` | 读到请求之后、路由之前：改模型名、直接应答或拒绝 |
| `pick` | 选账号时：给出要回避的候选 |
| `outbound` | 发往上游之前：增删请求头 |
| `head` | 收到上游响应头 |
| `record` | 请求结束后，在写线程上：写自己的表、结论、通知 |
| `task` | 后台周期任务，可代发请求 |
| `convert` | 协议转换：改写请求正文和响应事件 |

另有 `models`：交出官方型号列表，供模型名归类。热路径钩子里不做 IO、不等锁。每个钩子只放启用了的插件，没人用时只是一次空判断。

### 6.3 清单

`plugins/<id>/plugin.toml` 声明名称、顺序、分组、设置项、表、页面视图和按钮。字段说明在 `sdk/src/lib.rs` 开头。

### 6.4 规则

- 返回错误或 panic 时，这次交出的内容作废；10 分钟内 3 次就停用。
- `on_error = "fail"` 的插件出错时请求失败（R01），只给跳过会串号的插件用。
- 表名是 `ft_<id>`，按清单的 `keep_days` 清理。
- 凭据不出现在交给插件的任何视图里。

### 6.5 不能关的部分

脱敏、凭据隔离、代理失败不走直连。

## 7. 核心类型

跨模块的类型在 `src/types.rs`：协议 `Protocol`（Chat、Responses、Messages、Gemini）、账号种类 `AccountKind`（API 密钥、Codex 登录、Claude 登录、客户端自带登录）、负载均衡策略 `Strategy`、失败结果 `Scope` 和 `Next`。插件看到的视图在 `sdk/src/lib.rs`。

## 8. 内部边界

| 边界 | 文件 |
|---|---|
| 入口和鉴权 | `src/server.rs`、`src/admin/mod.rs` |
| 路由表和选账号 | `src/routing/route.rs` |
| 连上游（代理、地址检查、连接池） | `src/forward/upstream.rs` |
| 记录入队 | `src/store/mod.rs` |
| 配置读、改、备份 | `src/config/` |

## 9. 一次请求怎么走

1. `server.rs` 查路径、`Host`、`Origin` 和客户端密钥，把全部凭据从请求头里移出。
2. `upload.rs` 收完整个请求体（边收边用 `scan.rs` 扫描），然后才选账号和发送。最长收 600 秒，超时回 408；重试的总时限从收完算起。
3. 插件 `request`，然后 `route.rs` 选账号，插件 `pick`、`outbound`。
4. 同协议只替换要改的字段；否则调用转换插件。
5. 失败按 10.5 判定，决定换谁或停止。
6. 出现内容就提交，`relay.rs` 逐块转发，记录入队。

支持的入口：`/v1/chat/completions`、`/v1/embeddings`、`/v1/images/generations`、`/v1/responses`（含子路径）、`/v1/messages`（含子路径）、`/v1/models`、`/v1beta/models/{模型}:…`。`/v1` 前缀可省。

### 9.1 请求体

不建 JSON 树，只找要改的字节区间。收到的块按引用计数保留到提交，换账号时重放。时间和空间 O(请求体)。

选路前收完，和 AxonHub（`llm/httpclient/utils.go`）、sub2api（`ReadRequestBodyWithPrealloc`）一样。`stream`、会话、强度、是否压缩都可能写在正文末尾；只看到 `model` 就往下走，会拿没收完的结果做判断（流式请求曾被当成非流式）。代价只是客户端传得慢时晚一点开始转发，本机和局域网上传几乎没有差别。

写明长度的请求体一开始就占满全进程的内存额度（单个最多 64 MiB，合计 128 MiB），分块编码的收多少占多少。一直不发数据的连接占到超时或断开为止，两个声明 64 MiB 的这种连接会让别的请求收到 429。另有 120 秒空闲超时（每收到一块重新计时，超时回 408），占着的额度随之归还。照 sub2api 的默认值（`request_body_read_timeout_seconds` 120）；AxonHub 只有默认不开的整段 `read_timeout`。要它是因为额度是全进程共用的，停住的连接不能占满 600 秒。

发给 Codex 登录账号、这次只能走 HTTP（渠道没开 WebSocket、握手失败、冷却中、被关闭帧退回）而正文带 `previous_response_id` 时，回 400，`code` 是 `previous_response_not_found`。AxonHub（`llm/transformer/openai/codex/outbound.go`）删掉这个字段照发；我们不删，因为客户端可能只发了新增内容，删了会答非所问还照样扣费。WebSocket 续接原样发。

### 9.2 提交点

提交前只扣住前导事件（`src/forward/tap.rs`），不向客户端发任何字节，所以失败时还能换账号，并带真实状态码返回。出现内容事件，或扣住的事件达到 64 个或 256 KiB，就提交。

- 正常结束但没有内容：默认原样交给客户端；开了 `retry_empty` 按 R61 换账号，都用完时交付最近一次空回复。
- 非流式响应收完整个正文后再判定，上限 32 MiB。
- 提交后永不换账号。流中断时不伪造结束事件。
- 转换流空闲 30 秒补保活，直通流仅排队时补。Messages 发 ping，Codex 发 keepalive 事件，其他 Responses 客户端在 response.created 之前收到注释，之后收到 keepalive 事件。Chat 和 Gemini 收到注释。
- SSE 流式请求从第一条完整注释起等 60 秒，受原提交总预算和空闲期限约束。前导注释不占事件预算，不重复透传。只要开始收到事件字段就退出注释判定。排队提交后不再换账号，从发给上游算起 10 分钟仍无正文就发流内错误。客户端是否重试由其自行决定。
- 结束事件之后最多再等 2 秒收用量。

提交前总预算见 10.6。

### 9.3 压缩

发往上游固定要求不压缩，否则读不到用量和内容事件。对话压缩请求（`/responses/compact`）在上游不支持时由 `src/forward/compact.rs` 改成新写法，见 [plans/94-compaction.md](plans/94-compaction.md)。

### 9.4 内存上限

| 限制 | 值 |
|---|---|
| 单个请求体 | 64 MiB |
| 全进程保留的请求体 | 128 MiB |
| 单个 SSE 帧 | 16 MiB |
| 记录队列 | 4096 条且 32 MiB，满了按正文、头、明细的顺序丢，用量不丢 |

## 10. 路由与故障转移

### 10.1 模型

渠道列出的模型名归到官方名下（`src/channels/names.rs`），强度后缀（如 `-high`）拆出来，客户端要的强度有带后缀的写法就用它。用户也可以在 `[[model]]` 里定义自己的模型：一串按先后使用的目标（渠道加上游模型名）。

### 10.2 选择顺序

1. 会话上次成功用的账号，能用就先用，不管在第几个渠道。
2. 渠道按配置列表的顺序，渠道没有权重和分级。
3. 渠道内先按账号优先级（小的先用），同级按负载均衡策略：轮询（默认）、随机、剩余额度优先、最低并发优先。
4. 插件回避的、额度用到 `quota_percent` 的靠后，只在同一渠道还有别的账号时生效。

全部在冷却时，越过猜测出来的冷却再试；上游给了明确恢复时间的不越过。客户端自带的登录只能用请求里带来的凭据。

冷却范围：账号、账号加上游模型和操作、渠道加协议地址、地址加上游模型。上游给了恢复时间的冷却存盘，重启后仍遵守（`src/accounts/health.rs`）。

### 10.3 会话粘性（`src/routing/sticky.rs`）

键是会话标识、模型名和客户端密钥。会话标识先取客户端自己带的头或正文字段（顺序见 [plans/91](plans/91-backend-backlog.md)），都没有才用开头几句算一个。固定 16384 格（256 KiB），不加锁，查和记 O(1)；超过 `sticky_minutes`（默认 60，0 关闭）没用就忘掉。

### 10.4 场景路由

主程序认请求类别（`x-claude-code-request-class` 头或请求内容），插件 `scene` 把小请求换到指定模型。

### 10.5 错误判定表

实现在 `src/routing/rules.rs`。自上而下，先命中先生效，编号写进请求记录。冷却三个数是基数、上限、连续失败几次才开始。

| 编号 | 条件 | 范围 | 下一步 | 冷却 |
|---|---|---|---|---|
| R00 | 客户端取消 | 无 | 停止 | 无 |
| R01 | 网关本地错误 | 无 | 停止 | 无 |
| R02 | 客户端自带登录返回 401 或 403 | 无 | 停止，原样返回 | 无 |
| R14 | 请求转不成该候选的协议 | 无 | 换账号 | 无 |
| R15 | 提交后断流或长时间没有内容 | 地址加模型 | 停止 | 10 s / 5 min / 3 |
| R10 | 没连上，请求没发出 | 地址 | 跳过该地址 | 10 s / 5 min / 3 |
| R11 | 复用的旧连接断开，零响应字节 | 无 | 同账号换新连接，至多一次 | 无 |
| R12 | 流式请求等不到首个事件 | 地址加模型 | 结果未知 | 30 s / 5 min / 2 |
| R13 | 只收到前导就断了 | 地址加模型 | 结果未知 | 10 s / 5 min / 3 |
| R16 | 其余已发出但没有可用结果 | 地址加模型 | 结果未知 | 10 s / 5 min / 3 |
| R60 | 2xx 但正文无法解析 | 无 | 停止 | 无 |
| R61 | 开了 `retry_empty`，空回复改判失败 | 无 | 换账号 | 无 |
| R20 | 额度窗口用尽：429 的响应头，或 400、402、429 正文里的恢复时间 | 账号，只限单个模型时为账号加模型 | 换账号 | 按上游给的时间 |
| R21 | 400、402、403、429 且写明余额不足或欠费 | 账号 | 换账号 | 30 min / 6 h / 1 |
| R22 | 其他 429 | 账号加模型 | 换账号 | 有重置时间就用，否则 10 s / 30 min / 1 |
| R23 | 其他 402 | 账号加模型 | 换账号 | 60 s / 5 min / 2 |
| R35 | Codex、Claude 登录账号返回 401，还没刷新过 | 无 | 刷新登录后同账号重试一次 | 无 |
| R31 | 401，或 400、403 写明密钥无效 | 账号 | 换账号 | 5 min / 1 h / 1，连续 3 次停用账号 |
| R32 | 403、503 的 Cloudflare 拦截页 | 地址 | 跳过该地址 | 60 s / 10 min / 1 |
| R33 | 400、403、451 且写明地区不支持 | 地址加模型 | 换地址或模型 | 30 min / 6 h / 1 |
| R45 | 要原厂压缩而上游不会（404、405、501 或明说不支持） | 无 | 同账号改用新写法一次 | 无 |
| R40 | 模型不存在或无权限 | 账号加模型 | 换账号 | 10 min / 6 h / 1 |
| R43 | 其余 404 | 无 | 换地址或模型 | 无 |
| R44 | 3xx | 无 | 换地址或模型 | 无 |
| R34 | 其余 403 | 账号 | 换账号 | 5 min / 1 h / 1 |
| R41 | 加密推理内容被拒 | 无 | 剥掉后同账号重试一次 | 无 |
| R47 | 上游要求历史回复带回 thinking（DeepSeek 思考模式） | 无 | 补空的 thinking 块，同账号重试一次 | 无 |
| R46 | 剥掉后仍被拒，对话里有压缩密文 | 无 | 换账号 | 无 |
| R50 | 503、529，或 5xx 且写明过载 | 地址加模型 | 换地址或模型 | 有 `Retry-After` 就用，否则 10 s / 5 min / 3 |
| R42 | 其余 4xx | 无 | 停止，原样返回 | 无 |
| R51 | 其余 5xx | 地址加模型 | 换地址或模型 | 10 s / 5 min / 3 |
| R99 | 未识别 | 无 | 换地址或模型 | 无 |

- R41、R46、R47 不用于 `count_tokens`。
- 流内错误事件先换算成状态码（`rules::normalize`），走同一张表。
- “结果未知”全程只重放一次；`replay_unknown = false` 时不重放。
- 一个请求最多发给上游 `max_tries` 次（默认 4），最多写 3 次猜测性冷却。
- 代理不通按没连上处理，不改走直连。

### 10.6 默认时限

| 项 | 默认 | 说明 |
|---|---|---|
| 建连 | 10 s | `upstream.rs` |
| 首字超时 `first_timeout` | 120 s | 全局可设 10–240，渠道可覆盖 |
| 流中断超时 `stream_timeout` | 180 s | 全局可设 10–3600，渠道可覆盖 |
| 提交前总预算，流式 | 240 s | `proxy.rs` 的 `STREAM_BUDGET` |
| 提交前总预算，非流式 | 600 s | `PLAIN_BUDGET`；压缩请求提交后的空闲时限也用它 |
| 排队提交 / 放弃 | 60 s / 600 s | `QUEUE_COMMIT` 从首条完整注释算，`QUEUE_LIMIT` 从发给上游算 |
| 读错误正文 | 10 s | `ERROR_BODY_WAIT` |
| 等短冷却 | 至多 5 s | `route.rs` 的 `WAIT` |
| 空闲连接 | 90 s，每主机 64 个 | HTTP/1.1，复用标记跟随物理连接 |

上游 WebSocket（`ws.rs`）：握手 15 s，发送 60 s，连接最长 50 分钟，空闲也留到 50 分钟（AxonHub 的默认值；续接只认原来那条连接），请求超过 1 MiB 按 1 MiB 分片、片间回 pong，仅握手回退、请求分片未发完或首消息前收到 1013 时退回 HTTP 并冷却 30 秒，其他关闭共用结果未知的重放预算。带明确会话头的 Codex 账号同一条连接的下一轮只发新增的 `input` 和 `previous_response_id`，对不上发全量，见 `docs/plans/96-websocket.md`。 续接记录每轮 1 MiB，空闲合计 32 MiB。

## 11. 渠道、账号与客户端密钥

| 概念 | 说明 | 配置 |
|---|---|---|
| 渠道预设 | 厂商的地址、协议和鉴权头 | `channels/*.toml`，编进程序 |
| 渠道 | 一个接入点：Base URL、代理、策略、账号 | `[[upstream]]` |
| 账号 | 一个 API 密钥或一份登录 | `[[upstream.account]]` |
| 客户端密钥 | 谁能接入、能用哪些模型；角色是推理或检测 | `[[client]]` |

### 11.1 渠道

用户给一个 Base URL，`src/channels/discover.rs` 探测端点和模型，结果缓存在 `discovery.json`，手写的 `endpoints` 和 `models` 优先。new-api 和 sub2api 站点上已有的密钥可以导成渠道（`src/channels/sites.rs`，配置 `[[site]]`），也可以粘贴密钥不登录。对站点只读。同一分组的密钥放进一个 `[[upstream]]`；先把明文读齐，再把站点和渠道一次写进配置；同时只许一个导入，能停止，导过的站点能接着导。一个 `[[site]]` 在页面上是一个渠道，它的 `[[upstream]]` 是分组；先后仍是全部 `[[upstream]]` 的总顺序，所以不同站点的分组可以交错。站点有自己的名字、开关（关掉时在读配置时算进每个分组，请求路径不变）和排法：按倍率排时，导入和同步后只在它自己占着的位置里从低到高重排，手动时不动。见 [plans/111](plans/111-channel-groups.md)。只有登录账号的渠道没有东西可探测，页面上按账号种类给出官方接口。

### 11.2 凭据来源

API 密钥；Codex 和 Claude 账号登录（`src/accounts/oauth.rs`，自动刷新见 `refresh.rs`）；导入文件（`import.rs`）；客户端自带登录（`client_login.rs`，只发给官方主机，不保存）。账号可有自己的代理和请求头。

### 11.3 客户端识别

插件 `agent-claude-code` 和 `agent-codex` 识别客户端并给出它要的模型列表。其余客户端按通用格式处理。网关不写客户端配置。

## 12. 协议转换

插件 `translate`。清单的 `converts` 列出支持的方向，每对只能有一个插件管。渠道有客户端用的接口就原样转发，没有才挑一个转换；渠道的 `endpoints` 写 `off` 可以关掉一个接口。转不了按 R14 换账号。签名、推理回传、自定义工具、缓存断点和丢失报告见 [plans/12](plans/12-translate-parts.md)。

## 13. 往返头记录

四个方向的头都记录：客户端到网关、网关到上游、上游到网关、网关到客户端。流内带的头另存一节。存储在 `headers` 和 `header_pair` 表（`src/store/writer.rs`）。

落盘前脱敏（`src/store/redact.rs`），关不掉。规则分档：

| 档 | 哪些头 | 存什么 |
|---|---|---|
| 密钥 | 鉴权、Cookie、名字像密钥的头、账号自定义头 | 遮住的值 |
| 已知信号 | `user-agent`、限流和额度、请求 ID 等 | 原值 |
| 未知 | 其余 | 默认原值；可改成只存长度 |

值里含任何已知密钥时一律遮住。单个值至多 4096 字节，一组头至多 16 KiB。`[headers]` 可关闭记录、改保留天数（默认 14）、指定存原值的头，但改不了密钥档。遮挡不了藏在陌生头里、网关从没见过的秘密。

## 14. 降智的检测与防护

### 14.1 能知道什么

上游回报的模型名、推理强度、档位、`top_p`、推理 Token 数记在 `attempt` 表。模型一致只表示没发现证据。

### 14.2 结构

转发只记事实，检测在写线程和后台任务上读事实、写结论（`ft_findings`）。外部程序用检测角色的密钥读 `GET /api/facts`、写 `POST /api/findings`。

### 14.3 检测插件

| 插件 | 做什么 |
|---|---|
| `model-check` | 比较发出的模型和上游回报的模型 |
| `codex-guard` | 复测疑似降智的 Codex 账号并优先用别的，会花钱 |
| `model-fingerprint` | 测试时让模型生成随机数，按分布匹配模型，会花钱 |

### 14.4 防护

`turnstate` 在换账号时清掉上一账号的 Codex 会话状态。

### 14.5 不做

采集注入 turn-state、伪装指纹、命中就重试、折叠续写。

## 15. 快速读写

### 15.1 慢的来源和对应做法

| 别家的问题 | 这里的做法 |
|---|---|
| 攒住推理等签名 | 内容事件一到就提交转发 |
| 请求路径同步写库 | 只入队 |
| 整个响应缓存两份 | 流式只留有上限的片段 |
| 分不清网关慢还是上游慢 | 每个请求记网关自身耗时 |

### 15.2 让慢看得见

请求记录有 `gw_us`、首字延迟和总耗时。

### 15.3 流式转发

直通时不复制、不分配，每块 O(块长)；用量提取和脱敏推迟到写线程。

### 15.4 写线程

`src/store/writer.rs`：唯一的写者，一批至多 256 条，最多等 10 ms。写不进去时记录留在队列里重试。清理（`clean.rs`）每小时一次，分批删，从不执行 `VACUUM`。

设计阶段用 Node 加 SQLite 原型测得四个方向的头每请求增加 863 字节；现在的表结构没有重测。

## 16. 配置

TOML，用 `toml_edit` 保留注释和排版。读取和校验在 `src/config/read.rs`，默认值在 `src/config/mod.rs`，不认识的键不生效，其余照常，横幅里列出行号和键名；值写错则整份不生效，沿用上一份。接口不能写进新的不认识的键。顶层节：`server`、`window`、`storage`、`update`、`headers`、`client`、`site`、`upstream`、`model`、`name`、`feature`。密钥只写引用 `secret:名字`。手改文件会被发现并载入。规则见 [plans/16](plans/16-config-storage.md)。

## 17. 存储

`telemetry.db` 用系统的 SQLite。主要的表：`request`（筛选、排序和合计要用的列）、`request_info`（显示时才读的）、`attempt`、`headers`、`header_pair`、`label`、`usage_hourly`、`health_state`、`ft_findings`、`unbilled` 和各插件的表；建表语句在 `src/store/writer.rs`。版本记在 `PRAGMA user_version`，版本不同或损坏的库改名后另建，不迁移。默认明细保留 90 天、结论 365 天、总量 512 MB，小时汇总不删。

## 18. 价格与费用

插件 `cost` 按官方美元定价在写线程上计价，内嵌 `plugins/cost/prices.json`，并定时下载新价表；异常变动等用户确认。未定价显示为未定价，不显示 0。见 [plans/58](plans/58-cost.md)。

## 19. 管理接口与界面

接口前缀 `/api/`，请求头 `x-elaina-admin` 带管理令牌（每次启动随机生成）。只有换票和登录页用的 `/api/session`、`/api/session/open` 不要令牌（见 [plans/107](plans/107-sign-in-page.md)）。路由全部列在 `src/admin/mod.rs` 的 `dispatch`：状态和配置、站点、渠道和账号、登录、客户端密钥、更新、请求、用量、对比、事实和结论、存储、价格、插件；另有 `/api/live` 实时推送。请求和用量接口的字段见 [plans/91](plans/91-backend-backlog.md)，请求的翻页（`offset`、`upto`）和筛选见 [plans/105](plans/105-request-filters-and-paging.md)。

界面是 `ui/` 的 NSH TSX，六页：仪表盘、请求、渠道、模型、插件、设置。托盘打开网页时带一次性访问令牌（60 秒内有效）；登录页在本机能让托盘程序这样打开。见 [plans/93](plans/93-one-ui.md)，托盘面板见 [plans/104](plans/104-tray-panel.md)。

安装版在设置页点一次就更新（`src/update.rs`）：下载并核对 SHA-256，等在途请求结束（最多 5 分钟），静默运行安装包。安装包关掉程序、换好文件，再按原来的参数把程序开回来，没装成也开。打开着的页面用一次性票换新的管理口令，看到版本变了就重新加载。安装包在下次启动半分钟后删掉。便携版不支持。

## 20. 安全

| 威胁 | 做法 |
|---|---|
| 恶意网页访问本机端口 | 检查 `Host`；推理接口拒绝带 `Origin` 的请求；管理接口只认同源 |
| 网关密钥或客户端凭据泄漏给上游 | 入口处全部移出请求头，发送时只注入选中账号的凭据 |
| 检测密钥泄漏 | 只能读事实、写结论 |
| 代理失效暴露真实 IP | 报错，不改走直连 |
| 上游地址指向内网 | 建连时查 IP；元数据地址拒绝，私网地址需渠道设 `allow_private` |
| 日志泄密 | 第 13 节；错误正文同样脱敏 |

## 21. 订阅账号

网关里存着的 Codex、Claude 登录账号可给任何客户端用，按需转换协议（用户要求）。这违反厂商条款，封号风险由用户承担。客户端自带登录只走同协议、只发给官方主机，401 和 403 原样返回。

## 22. 并发

下表的本项目路径从 `src/` 算起。参考项目只取源码里能核对的做法。

| 阶段 | 参考 | 本机网关的取舍 |
|---|---|---|
| 监听 | aisix 的 `aisix-server/src/main.rs:3707–3728` 用 socket2 排队 4096，只有 Unix 复用地址 | `lib.rs` 的 `bind` 在 Windows 传 `SOMAXCONN_HINT(4096)`，即 -4096。普通正数在本机只能排约 200 条。其他系统传 4096。`server.rs` 的 `serve` 遇到资源错误等 50 毫秒再接 |
| 调度 | gproxy 的 `gproxy/src/lib.rs:116` 用 Tokio 多线程运行时 | `lib.rs` 的 `Gateway::start` 用 Tokio 默认并行度，可用 `TOKIO_WORKER_THREADS` 指定。`forward/proxy.rs` 的 `apart` 处理超过 256 KiB 的正文时让出调度，省去专用线程池 |
| 正文 | new-api 的 `common/body_storage.go:153–185` 支持写临时文件 | `forward/upload.rs` 按块复用，单请求 64 MiB，重放正文合计 128 MiB，避免正文落盘。拒收后最多同时续读 64 条，每条最多 2 秒、64 MiB，给客户端读错误回复的机会 |
| 上游连接 | sub2api 的 `backend/internal/repository/http_upstream.go:971–979` 可按账号收紧池容量 | `forward/upstream.rs` 的 `pooled` 和 `pick` 按代理及访问权限复用 HTTP/1 连接，每主机最多保留 64 条空闲连接，90 秒回收，避免每个账号养一套空闲池 |
| 名额占用 | 见 `fix/account-concurrency` 的 PR | 由该 PR 说明 |
| 限流 | aisix 的 `aisix-proxy/src/routing.rs:208–229` 优先采用 Retry-After，再加随机延迟 | `routing/rules.rs` 的 `retry_after` 读取恢复时间，`forward/proxy.rs` 的 `run` 同时限制次数和总时间，健康候选不用等固定退避 |
| 流 | new-api 的 `relay/helper/stream_scanner.go:298` 用 10 条消息缓冲读写 | `forward/relay.rs` 的 `poll_frame` 由下游驱动读取，慢客户端不会再积一条独立预读队列。中断时释放上游，已结束的 HTTP/1 响应才限时排空 |
| 共享状态 | gproxy 的 `gproxy-core/src/lib.rs:93` 用 ArcSwap 发布快照 | `lib.rs` 的 `snapshot` 在读锁内只克隆 Arc。未发现需要换掉读锁的证据，省一个依赖 |
| 日志和用量 | Bifrost 的 `plugins/logging/writer.go:221,997` 攒批，队列满可丢日志 | `store/mod.rs` 的 `push` 先舍正文、再舍头、再汇总用量，`store/writer.rs` 单线程批写 SQLite，避免转发等待磁盘 |
| 退出 | new-api 的 `main.go:272–283,353–369` 分阶段停止接收和记账 | `server.rs` 给连接 3 秒收尾，`lib.rs` 的 `shutdown` 先停运行时再关存储，给取消记录提交机会。桌面退出不无限等待，磁盘长期不可写时仍可能丢记录 |

单进程不需要 Redis 协调。暂不设置慢请求头期限，避免误关本机空闲长连接。等待人数、并行建连、重试抖动和额外正文预算都缺少瓶颈证据，暂不加限制或设置。更新交接窗口另行处理。

## 23. 性能目标

目标值，本文没有新的实测。全插件开关对比见 [security.md](security.md)。

| 指标 | 不合格线 |
|---|---|
| 1 KB 直通附加延迟 p50 / p99 | 0.25 ms / 0.50 ms |
| 空闲内存 | 25 MiB |
| 冷启动到可服务 | 300 ms |
| 请求路径数据库访问 | 0 次 |

## 24. 明确不做

多用户、充值和按用户计费；依赖 Postgres 或 Redis；语义缓存；上下文裁剪式压缩；内置 MCP 网关；写入客户端配置；指纹伪装、MITM、为躲风控换 IP。
