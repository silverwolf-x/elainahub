# 上游 WebSocket（Codex 的 Responses）

已实现，代码在 `src/forward/ws.rs`。下文是动手前的调研和方案。标记：【读】看过源码或只看过匹配行；【猜】推断，动手前要核实。
路径简写（都在 `tmp/ref/` 下）：AX = `axonhub/llm/transformer/openai/responses`，CPA = `CLIProxyAPI/internal/runtime/executor`，
CPR = `codex-proxy-rs/backend/crates/providers/openai/src/transport`，S2 = `sub2api/backend/internal/service`。

## 1 共识

| 做法 | 出处 | 标记 |
|---|---|---|
| 握手带 `OpenAI-Beta: responses_websockets=2026-02-06` | AX/websocket_executor.go:34；CPA/codex_websockets_connection.go:29；CPR/headers.rs:315；S2/openai_ws_forwarder.go:18 | 【读】四家 |
| 请求体加 `type: response.create`，删 `stream`、`background`，作为一条文本消息发出 | AX/websocket_executor.go:1182-1202；S2/openai_ws_forwarder_payload.go:210-214（删 background、设 type） | 【读】两家 |
| 按渠道或账号开关，不默认强开 | CPA/codex_websockets_executor.go:157；S2 的模式 off / ctx_pool / passthrough / http_bridge（`config.go:1401-1403`）；AX/../codex/outbound.go:82,166 | 【读】三家 |
| 连接按“账号 + 地址 + 会话 + 影响身份的头”分池 | AX/websocket_executor.go:718-750（没有会话就不进池）；CPR/websocket/pool/state.rs:23-33 | 【读】两家 |
| 一条连接同一时刻只跑一轮，同会话并发要等 | AX/websocket_executor.go:700-703 | 【读】一家 |
| 连接有最长寿命 | AX:49-50（50 分钟）；S2/openai_ws_pool.go:21（60 分钟） | 【读】两家。上游限 60 分钟是【猜】 |
| 空闲读超时 300 秒，握手 15 秒 | CPA/codex_websockets_connection.go:30；CPR/websocket/pool/mod.rs:46、handshake.rs:40 | 【读】 |
| 握手失败退回 HTTP | CPA/codex_websockets_executor.go:170-188（426/404/405/501/502/503）、execute.go:253 | 【读】 |
| 退回后冷却一段时间不再试 | S2/openai_ws_forwarder_support.go:893-940（按账号，没有配置对象时 30 秒）；CPR/websocket/breaker.rs:12-14（30 秒内失败 3 次，停 30 秒，按源站） | 【读】两家 |
| 发出去以后不自动重放 | AX/websocket_executor.go:476-480（只有确认发送前已关闭才换连接） | 【读】一家，和我们现有规矩一致 |
| 续接只发增量并带 `previous_response_id`；对不上就发全量或报错 | AX:1112-1156；CPR/websocket/continuation.rs:67,160-200（model、tools、prompt_cache_key 等全相同才续）；CPA/codex_websockets_duplex.go:212 | 【读】三家 |
| permessage-deflate 压缩 | CPR/websocket/handshake.rs:39,402；AX/websocket_dial.go:75（可选） | 【读】两家 |

## 2 我们接在哪

**连接** 走现有的 `client.request()`（`src/forward/proxy.rs:606-611`）：带 `Connection: Upgrade`、`Upgrade: websocket`、`Sec-WebSocket-Key/Version` 发 GET，
收到 101 后 `hyper::upgrade::on` 拿到裸流。代理、SOCKS、TLS、内网地址检查全部沿用 `src/forward/upstream.rs:530-565`，升级后的连接自动离开 hyper 的池。
【猜】hyper 的 legacy client 经 CONNECT 代理时升级可用，要实测。

**来源** `answer.source` 现在是 `Incoming`（`proxy.rs:702,838,1331` 用 `frame()`）。改成两种来源的枚举，都实现 `http_body::Body`：
WebSocket 那种把每条消息包成 `data: {json}\n\n` 吐出，读到终止事件就结束这一轮并把连接还回池。开销 O(消息长度)，空间 O(消息长度)。
这样 `src/forward/tap.rs`、转换、记账、给客户端的 SSE 都不用动。终止事件：completed / failed / incomplete / cancelled / error；除 completed 外连接丢掉不还（AX:1475-1492【读】）。

**错误** 流里的 `{"type":"error","status":…}` 要按状态码进判定表，和 HTTP 非 2xx 同一条路（AX:1493 会拍平嵌套错误【读】函数名）。
**响应头** 101 的头是整条连接的，复用时是旧的。给客户端的头合成 200 + `text/event-stream`，去掉 `upgrade`、`connection`、`sec-websocket-*`（CPA 的 `stripWebsocketUpgradeResponseHeaders`【读】）。
复用连接上的额度和 turn-state 从事件里来：CPR/websocket/exchange/reducer.rs:77-96 读 rate_limits 事件和元数据事件【读】匹配行。
我们要把这两样交给额度记录和 `turnstate`，事件的确切字段动手时照它核对。
**自己的头** 这几个握手头是协议要求的，不算“我们自己的头”；下游没带的身份头不补造。`OpenAI-Beta` 下游带了就用下游的。要用户知道。

## 3 记录

- 一轮（一个 `response.create`）一条请求记录，用量、首字、用时、花费各算各的。
- `Transport`（`src/types.rs:477`）保持表示流式与否，WebSocket 轮记 `Sse`。另在 `Try` 加 `upstream_ws: bool`、`conn: u64`（0 为没有）、`fallback: u8`（退回原因编号）。
- `client_transport` 现在只会是 http。下游 WebSocket（91 第 47 行也要）不在本篇，做它时再加这一列。
- 改 `store/writer.rs:67,344,484`、`store/query.rs:28,225`、`ui/src/api.ts`。不迁移，旧库改名。

## 4 复用

- 池键：账号 id、地址、代理、客户端密钥、下游会话（`sticky.rs:52` 用的 `facts.session`）、握手头的哈希。没有会话就用完即关。
- 一键一连接；正忙时新开一条不入池的连接，不排队（【我们的决定】，AX 是等；排队会拉高首字时间）。
- 寿命 50 分钟、空闲 5 分钟关，并入现有的 `Upstreams::sweep`。总数设上限（默认值动手时定并写进 PR）。
- 账号停用、换凭据、改代理时丢掉它的连接。

## 5 退回 HTTP

- 握手失败（426/404/405/501/502/503、连不上、超时）：同一账号立即改走 HTTP，记退回原因，这个“账号 + 地址”30 秒内不再试 WebSocket。401/403/429 不退回，按判定表处理。
- 一条消息都没收到就被关闭帧关掉（真中转实测：101 后立即 1013 `no available account`）：上游明说没做，和握手失败一样改走 HTTP 并冷却，`ws_error` 记“码 原因”。没有关闭帧就断的不算没做。等首条消息的期限就是首字超时。
- 复用的连接在发送前已关：换新连接发一次（现有 `SameOnce` / `Lost::Reused`，`proxy.rs:698`）。
- 已经发出后断开：按“可能已送达”处理（`UnknownOnce`），不另写重放。流已提交给客户端就原样结束并记 aborted。

## 6 缓存

- 第一步每轮发全量 `input`，除第 1 节那三个字段外请求体不改。`prompt_cache_key`、同账号（粘性默认开）、同样的头不变，上游缓存命中就不变【猜】，验收时看 `cached_tokens`。
- 客户端自己带了 `previous_response_id` 时，只有复用到产出它的那条连接才转发，否则报错让它发全量（AX:1112-1123【读】）。
- 增量续接已实现，假上游实测通过、没用真账号跑过（`ws.rs` 的 `Create::message`，只对 Codex 账号），规则照 AxonHub 的 `websocket_retention.go`。它只省上传，不省 token【猜】。
  - 只发增量要同时满足：复用的是同一条连接；上一轮正常完成；除 `input`、`client_metadata`、`stream_options`、`access_programs`、`request_country` 外的参数逐字节相同；历史开头逐字节等于上一轮的输入；接着是上一轮的输出（只放过 Codex 回放时省掉的元数据）；之后还有新项，且开头不是模型说的话。
  - 带 `previous_response_id`、`conversation`、`prompt`、`context_management` 的请求不记也不裁。上游回 `previous_response_not_found` 时换连接发一次全量。
  - 时间 O(请求体)：客户端每轮重发整段历史，要核对就得读一遍。AxonHub 解析后重新编码再做哈希，我们直接对原文做一遍。每条连接存 32 字节的输入指纹和上一轮输出（上限 1 MiB，超过就发全量；最多 256 条连接）；AxonHub 单轮上限 16 MiB。
  - 上一轮的输出取 `response.output_item.done`，和 Codex `core/src/client.rs` 的做法一样。

## 7 依赖

不加。
- `tokio-tungstenite` 那套会多编约 10 个包（tungstenite、sha1、digest、rand 一族、utf-8、data-encoding、thiserror 等）【猜，没有 lock 文件，没数过】。CPR 用的还是它的分叉（`providers/openai/Cargo.toml:66,68`）。
- 我们只做客户端，自己写约 180 行【估】：握手 40（SHA-1 用现有 `aws-lc-rs` 的 `SHA1_FOR_LEGACY_USE_ONLY`，掩码用它的随机数）、拆帧含分片 80、组帧 30、ping/close 30。单条消息设上限。
- 不协商 permessage-deflate，不用保存压缩窗口。代价是带宽与不压缩的 HTTP 相同；上游强制要求时握手会失败并退回 HTTP【猜】。

## 8 要改的文件（行数为估）

| 文件 | 内容 | 行 |
|---|---|---|
| 新 `src/forward/ws.rs` | 帧、握手、池、来源 | 330 |
| `src/forward/proxy.rs` | 来源枚举、发送分支、退回 | 80 |
| `src/forward/upstream.rs` | 池挂在 `Upstreams` 上、清理 | 15 |
| `src/lib.rs`、`types.rs`、`store/**` | 模块、三个字段 | 30 |
| `src/config/**`、`admin/upstreams.rs` | 渠道开关“WebSocket”，默认关 | 15 |
| `ui/`、`ui/locales/*` | 开关、记录里的药丸和退回原因 | 25 |

开关只对上游接口是 Responses 的渠道有效；压缩接口（`/responses/compact`）仍走 HTTP【猜】。

## 9 验收

用 `tmp/` 里的一次性假上游（node，支持 101），测完删掉，不加测试文件。
1. 开关关着时只有 HTTP；开着时同一会话连发两轮，假上游只见一次握手，两条记录各有用量，连接编号相同。
2. 两个会话、两个账号、两个客户端密钥各自不共用连接。
3. 握手回 426：同一请求走 HTTP 成功，记录有退回原因；30 秒内第二次不再握手。回 429：账号进冷却，不退回。
4. 空闲时对端关闭：下一轮换连接成功。发出后、首字前关闭：最多重放一次。首字后关闭：记 aborted，不重放。
5. 分片消息、超长消息、连接中途 ping 都正常；经 HTTP 代理和 SOCKS5 代理各通一次。
6. 流里的 error 事件记为失败且状态码正确；客户端收到的头里没有 `sec-websocket-*`。
7. 真账号：第二轮 `cached_tokens` 不低于走 HTTP 时。没有真账号就在 PR 里写明没验证。
