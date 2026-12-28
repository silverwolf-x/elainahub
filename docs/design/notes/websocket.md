# 请求日志里的 WebSocket：归“接口类型”、归“流式”，还是单独一个传输字段

路径相对 tmp/ref/<项目>/，另有说明除外。“推断”表示没有读到直接证据。

## 1. 各项目怎么存、怎么显示

| 项目 | 日志里存在哪 | 值 / 界面文字 | 可筛选 | 退回 HTTP 怎么表现 | 证据 |
|---|---|---|---|---|---|
| sub2api | 并进请求类型 request_type（早期是独立布尔 openai_ws_mode） | 1 sync 2 stream 3 ws_v2 4 cyber 5 live；界面 同步/流式/WS/Live | 是 | 有账号级 http_bridge（客户端 WS、上游 HTTP）；日志仍按 ws_v2 记（推断） | backend/internal/service/usage_log.go:17-23,81-84；backend/migrations/060、061；frontend/src/i18n/locales/zh/dashboard.ts:412-420；UsageFilters.vue:277-280；account.go:2461 |
| new-api | 只有 is_stream；Realtime 另在 other 里记 ws=true | Responses WS 记成流式 | 未见 WS 筛选 | 未见 | model/log.go:71；relay/responses_websocket.go（info.IsStream = true，约 :307、:335）；service/log_info_generate.go:299 |
| axonhub | 请求表只有 format 和 stream，没有传输列；传输是渠道端点设置 | http / websocket（渠道编辑里像一种接口格式） | 日志不可 | 未见 | internal/ent/schema/request.go:82,118；frontend/src/features/channels/data/schema.ts:69；channels-action-dialog.tsx:131,992 |
| claude-code-hub | 独立的客户端传输字段，放在供应商链记录里 | clientTransport http/websocket；另记降级原因 | 未见列表筛选 | responses_ws_attempted / responses_ws_fallback，带原因；客户端 WS 保持打开 | src/types/message.ts:42-43,236-254；src/drizzle/schema.ts:958-961 |
| CLIProxyAPI | 用量记录里的上游传输字段 | upstream_transport：websocket、websocket_relay、HTTP | 本体无列表 | 记实际走的那条 | sdk/cliproxy/usage/upstream.go:18,68-99 |
| ccLoad | 独立布尔 upstream_websocket，与 is_streaming 并列 | 渠道名角标“ws” | 未见 | 只有真走原生 WS 才有角标 | internal/model/log.go:97-98；web/assets/js/logs.js:376-379；proxy_forward.go:3641 |
| codex-proxy-rs | 两个独立字段 client_transport、upstream_transport | websocket→WS、http_sse→SSE、http/http_json→HTTP | 未见 | 两端各记各的 | backend/migrations/0001_initial.sql:328,338；frontend/src/components/usage-records-table/presenter.ts:66-87 |
| metapi | 两端各一个传输字段，编码在协议元数据里 | http / sse / websocket | 未核对 | upstreamTransport 取最后一次派发的值 | src/shared/proxyLogMeta.d.ts:19,30,37；proxyLogMeta.js:58-59 |
| bifrost | 并进请求类型（接口种类），流式另有 stream 列 | websocket_responses“WebSocket Responses”、realtime、realtime.turn | 类型可筛 | 未见 | core/schemas/bifrost.go:238；ui/lib/constants/logs.ts:167-169,415-417；framework/logstore/tables.go:504 |
| cpamp | 日志未见传输字段；WS 是凭据开关 | “为该认证文件开启 Responses API 的 websocket 传输” | 否 | 无 | apps/web/src/i18n/locales/zh-CN.json:1393-1414 |
| ccx | 有 Responses WS 入口；日志字段没查到 | 未核对 | 未核对 | 未核对 | backend-go/main.go:847-851 |
| gpt-load、octopus、9router、GoModel、agentgateway、magpie | 请求日志里没搜到 WS 传输字段（agentgateway 把 realtime 当输入格式） | - | - | - | agentgateway: crates/agentgateway/src/telemetry/log.rs:1577 |

小结：独立传输字段 5 家（cch、CLIProxyAPI、ccLoad、codex-proxy-rs、metapi）；和流式并成一个字段 1 家（sub2api）；进请求类型 1 家（bifrost）。

## 2. 技术上差在哪

- 路径不变：仍是 /v1/responses，握手是 GET 升级；每轮发一个 response.create。https://learn.microsoft.com/en-us/azure/foundry/openai/how-to/websockets
- 请求体和 HTTP 创建请求一样，但 stream、background 这类传输字段不适用。同上。
- 事件和顺序与 Responses 流式事件一致，所以没有“非流式 WebSocket 响应”：结果总是逐事件推回。同上。
- 续接靠 previous_response_id，只发增量；连接内缓存最近一次响应；预热 generate:false；一条连接同时只跑一个响应，不复用；最长 60 分钟。同上。
- 计费：微软这页没写单独价格。用量按每个 response 结算，各项目也这样做（第 4 节）。OpenAI 官方页 developers.openai.com/api/docs/guides/websocket-mode 本环境抓不到，没有直接核对。
- Codex 客户端把它叫传输：追踪标签 responses_websocket / responses_http，供应商能力叫 supports_websockets；握手被 426 拒绝则本会话改走 HTTP，另有 5 分钟冷却（网页摘要，未逐行核对）。https://raw.githubusercontent.com/openai/codex/main/codex-rs/core/src/client.rs
- Realtime API 是另一套接口（/v1/realtime…），传输有 WebRTC 和 WebSocket。https://developers.openai.com/api/docs/guides/realtime
- Gemini Live 也是另一套接口：BidiGenerateContent，消息类型和 generateContent 不同。https://aistudio.google.com/api-reference/live
- 所以“WebSocket”本身不指一种接口。Responses over WS 仍是 Responses；Realtime、Live 才是新接口类型，应按接口名记，不叫“WebSocket”。

## 3. 两端可以不一样

- 客户端 WS、上游 HTTP：cch 每帧转成内部 HTTP POST（server.js:5-20）；metapi 用 app.inject（src/server/proxy-core/surfaces/responsesWebsocketSurface.ts:337）；sub2api 有 http_bridge（account.go:2461）；ccLoad 在原生 WS 和 HTTP/SSE 上游间桥接（www/assets/locales/zh-CN.js:143）。
- 客户端 HTTP、上游 WS：codex-proxy-rs 的样例数据有 client http_sse + upstream websocket（frontend/src/views/theme/fixtures/dashboard.ts:482-483）。
- 结论：一个字段装不下两端。sub2api 的单一 request_type 分不出“WS 进、HTTP 出”，还把“是否流式”和“走什么连接”混在一起。

## 4. 一条连接多轮：记几行

| 项目 | 记法 | 证据 |
|---|---|---|
| sub2api | 每轮一次用量记录 | backend/internal/handler/openai_gateway_handler.go:3912（AfterTurn）、:3996 |
| new-api | 每个 response.create 单独预扣、结算、失败退款 | relay/responses_websocket.go:262-345 |
| axonhub | 每轮调一次完整请求管线，即每轮一条请求 | internal/server/api/responses_websocket.go:300-325 |
| cch | 每帧一个内部 HTTP 请求，即每轮一条 | server.js:11-16 |
| metapi | 每轮 app.inject 一次 | responsesWebsocketSurface.ts:337 |
| ccLoad | 按轮执行、按轮占槽；每轮一行是推断 | proxy_responses_websocket.go:185,668,708 |
| bifrost | Realtime 按轮记（realtime.turn） | transports/bifrost-http/handlers/realtime_turn_pipeline.go:36 |

共识是一轮一行。看过的项目里没有一家按连接记一行。计费上也应按轮：每轮有自己的用量、状态、耗时，模型和账号策略可能变，连接可能中途断。
我们的 mock“一条连接一行、写 3 轮”要改。想看连接关系，就给每行记会话或连接号，详情里写“本连接第 2 轮”，或按它折叠分组。

## 5. 我们现状

- tmp/wt-admin-redesign/src/types.rs:477-483：Transport 只有 Http、Sse，记在每次尝试（Try.transport），含义其实是“上游回包是否流式”。
- tmp/wt-admin-redesign/docs/plans/91-backend-backlog.md:17 已写“WebSocket 是接口的连接方式，归到接口列；记握手、每轮用量、有没有退回 HTTP”。
- docs/plans/90-refactor.md:222 打算给 Transport 加一项；只加一项记不了客户端那一端。

## 6. 三个方案

A 新的接口类型
- 好：一眼可见，一个筛选框。bifrost 这么做。
- 坏：同一路径、同一请求体、同一套事件被拆成两类；按接口统计和路由时 Responses 被劈开；两端不同时不知道算哪类。

B 流式 / 非流式旁的第三个值
- 好：列最省，sub2api 这么做，WS 一定是逐事件返回。
- 坏：问的是两件事（是否逐段返回、走什么连接）；筛“流式”会漏掉 WS；表达不了上下游不同；sub2api 为此做了两次迁移（060、061）。

C 单独的传输字段（客户端、上游各一个）
- 好：两端和降级都记得清；接口和流式的统计不受影响；多数项目这么做。
- 坏：多两列存储（各 1 字节量级，未实测）；界面要决定摆哪。

## 7. 建议

数据上选 C：client_transport 和 upstream_transport 独立存，接口仍是 Responses，流式仍记“流式”，一轮一行。
界面上按用户的直觉放进“接口”格：写 Responses，旁边一个小 WS 标；两端不同写“WS→HTTP”，退回原因放详情；筛选单独一个“连接：HTTP / WebSocket”。
Realtime 和 Gemini Live 以后要做时，作为新的接口类型加，和“WS 标”不是一回事。

什么能推翻它：官方出现只在 WebSocket 上有、请求体和计价都不同的 Responses 变体（那就该归 A）；或者我们确定永远两端一致且不做降级（那 B 也够用）；或 OpenAI 按连接时长收费（那要有连接级记录）。
