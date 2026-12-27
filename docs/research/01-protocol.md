# 01 协议转换（Protocol Translation）研究报告

> **与最终方案的关系。** 结论被采纳。落地时首选 respan 的转换库，备选 Switchyard。 各仓库的 commit 见 [README.md](README.md)。


- 日期：2026-12-27。方法：静态阅读浅克隆源码，加 `gh api` 与 crates.io 查询。没有构建、安装或运行任何参考仓库的代码。
- 路径均相对 各仓库根目录。标注：**[推断]** 是由证据得出的判断；**[未验证]** 是没有查到证据；**[自述]** 是项目自己的说法。
- 缩写：Chat = OpenAI Chat Completions，Resp = OpenAI Responses，Msg = Anthropic Messages，Gem = Gemini generateContent。

## 0. 结论

1. **同协议不要转换。** 只改 `model` 字段，其余请求字节和 SSE 帧原样转发，用旁路副本取 usage。aisix（`aisix-proxy/src/messages.rs:5-12`）和 agentgateway（`llm/src/parse/passthrough.rs`）都这样做。第 4 节里大约一半的缺陷只在转换路径上出现 [推断]。
2. **Rust 首选 `respan-gateway-conversation-http`。** 它是查到的 crate 中唯一同时满足以下条件的：宽松许可、已发布到 crates.io、覆盖四种协议、流式增量输出、公开的同步编解码 trait。风险是只有约 3 个月历史，小版本就有破坏性变更。
3. **Go 首选以固定快照 vendor CLIProxyAPI 的转换器（MIT）。** 不要直接依赖它的主模块。ccLoad 已经这样做，并留有同步清单（`ccLoad/internal/protocol/cliproxy/UPSTREAM.md`）。
4. **不要自己从零写四协议转换。** 仅 CLIProxyAPI 的 `internal/translator` 就有 68,329 行非测试代码，测试约 118k 行。
5. **自己写的部分应该很小**：协议端口（接口）、字节直通、单字段拼接、签名来源标记、丢失字段诊断、一致性测试。
6. **测试夹具可以直接复用**：agentgateway（Apache-2.0，约 1,000 个文件）、GoModel（MIT，真实录制）、smg（Apache-2.0，按官方文档整理）。

## 1. 各项目的转换方式

### 1.1 总表

| 项目 | 语言 | 结构 | 覆盖协议 | 同协议请求 | 未知字段 |
|---|---|---|---|---|---|
| axonhub `llm/` | Go | Hub IR，形状接近 Chat | Chat/Resp/Msg/Gem 等 | 默认重编码；可选直通在主仓库 `internal/server/orchestrator/pass_through.go:211`，用 sjson 改 model/effort | 只有 Resp 有原始 sidecar（`llm/provider_extensions.go`）；Msg/Gem 没有对应机制 |
| bifrost `core/` | Go | 双 Hub：Chat IR + Resp IR | 四种 + 大量厂商 | 上下文开关启用 `RawRequestBody`（`core/schemas/chatcompletions.go:26`） | `ExtraParams`（`json:"-"`）；丢弃的参数列入 ExtraFields |
| CLIProxyAPI | Go | N×N，直接改原始 JSON | Chat/Resp/Msg/Gem/Codex/Antigravity/Interactions | 没有注册转换器时返回原 body，只改 `model`（`sdk/translator/registry.go:198-203,245-252`） | 由每个转换器决定；没有统一诊断 |
| new-api `relaykit/` | Go | 成对转换，部分经 Chat 两跳 | 四种 | 不在 relaykit 范围内 | typed DTO，未声明的字段会丢；结果带 `Quality/Steps/Diagnostics` |
| GoModel | Go | Hub，Chat 形状 | Chat/Resp/Msg/Gem | [未验证] | `ExtraFields UnknownJSONFields`（`internal/core/types.go:36`） |
| gproxy-protocol | Rust | N×N，明确拒绝统一 IR（`crates/gproxy-protocol/src/lib.rs:23`） | 四种 + realtime/图像等 | 路由层 `Route::Passthrough`（在 AGPL 的 gproxy-convert 中） | 每个结构有 `rest`，同格式往返保留；**跨协议时不输入也不输出**（`src/transform/mod.rs:4`） |
| respan-gateway | Rust | Hub 事件 IR | 四种 + Bedrock | 重编码：“Nothing here reuses the bytes”（`crates/formats/conversation-http/src/schema/exchange.rs:5`） | `Native` 按格式加键，只有原格式能读，其他格式丢弃 |
| Switchyard | Rust | Hub IR + 诊断 | Chat/Msg/Resp/Bedrock，**无 Gemini**（`crates/protocol/src/format.rs:13`） | 重放保留的 JSON Value，语义相同但字节不同 | `extensions`、`preservation`、`Unknown{provider,raw}` |
| agentgateway `crates/llm` | Rust | Hub IR（`pub(crate)`） | Chat/Resp/Msg → Gem/Bedrock 等 | “Native” 与 “Detect” 两级不翻译；流用旁路解析 | Native 用 flatten `rest`；跨协议丢失由 `Drops` 按路径记录 |
| aisix | Rust | Hub，Chat 形状（`aisix-gateway/src/chat.rs:511`） | 四种（部分经 bridge） | **Msg→Anthropic 逐字节直通** | `extra` flatten + 旁带字段；转 OpenAI 时丢 thinking 历史 |
| smg `crates/protocols` | Rust | 只有类型和校验 | Chat/Resp/Msg/Interactions/realtime | 不适用 | 不是跨厂商转换器 |

说明：agentgateway 的客户端侧 Gemini `:generateContent` 只能发给同协议上游（`crates/llm/README.md` “Native”）。

### 1.2 IR 核心类型对比

| IR | 请求主字段 | 内容块 | 值得借鉴 | 缺点 |
|---|---|---|---|---|
| respan `Input/Content/Output`（`crates/kinds/conversation/src/lib.rs:209,331,578`） | `model, messages, options, user, tools, provider_tools, native` | Text(带 `cache`)、Reasoning、Signature、Withheld、媒体、ToolCall(`arguments: String`)、ToolResult(`is_error`)、Native | cache 标记和签名是一等公民；工具参数保持字符串，不会重排 key | 外来 Native 一律丢弃 |
| Switchyard `LlmRequest`（`crates/protocol/src/llm.rs:552`） | `instructions, messages, tools, sampling, output, reasoning, extensions, preservation` | 另有 Mcp、Refusal、Unknown | 有损策略可选：允许并诊断，或拒绝 | 块级 `cache_control` 没有位置；工具参数是 Value |
| agentgateway `Request`（`conversion/ir/request.rs:8`） | `instructions, history: Vec<Item>, ...` | Message、Reasoning{text,signature}、RedactedReasoning、工具… | 每项带 `Location`，丢失可精确到 `messages[3].content[1]` | 不可外部引用 |
| axonhub `llm.Request/Message`（`llm/model.go:51,368`） | Chat 字段 + 大量子请求 | `ReasoningContent`、`ReasoningSignature`(:409)、`TransformerMetadata map` | Resp 的 raw sidecar 带原始序号 | 所有厂商共用一个签名字段，靠启发式判断来源 |
| aisix `ChatFormat` | OpenAI 形状 | 同 Chat | `reasoning_envelope.rs` 用 AES-256-GCM 封装外来推理状态 | Chat 装不下的内容要靠旁带字段 |

### 1.3 直通：谁真的不改字节

| 做法 | 出处 | 评价 |
|---|---|---|
| 请求只改 `model`；SSE 逐帧转发，只在 `message_start` 改回模型名 | aisix `messages.rs:5-12` [自述，源码注释] | 推荐蓝本 |
| 字节拼接：扫描一次，只替换选中的字符串值，保留 key 顺序、空白和数字写法 | aisix `json_splice.rs:1-22` | 注释指出 `Value` 往返会重排 key，并把 `1e3` 变成 `1000.0`。它服务于 MCP 路径，思路可以搬来改 `model` |
| 帧原样转发，解析器消费单独的副本 | agentgateway `parse/passthrough.rs`（注释 “original frames, including trailers, are forwarded unchanged”） | 推荐的 usage 旁路做法 |
| ojson/sjson 改单字段 | CLIProxyAPI、axonhub | 可用；ojson 仍是 alpha |
| 解析后重新序列化 | respan、Switchyard、bifrost 默认路径 | 有破坏 prompt cache 前缀的风险，见 4 节第 9 项 |

## 2. 流式处理

### 2.1 状态机

| 项目 | 事件形状 | 驱动方式 |
|---|---|---|
| respan | `Start / BlockStart / Delta / BlockEnd / Usage(增量) / Signature / Native / Finish` | 同步 `Decoder::decode(Bytes, &mut Vec<T>)` 与 `Encoder::encode/end`（`crates/wires/http/src/codec.rs:20,56`），易于脱离 HTTP 单测 |
| Switchyard | `MessageStart … ToolCallDelta, Usage, MessageStop, DecodeError, StreamError`，每事件可带原始 JSON | `decode_stream_event / encode_stream_event`（`engine.rs:345,363`） |
| agentgateway | `Event<'a>` 用 `Cow` 借用上游帧（`ir/stream/mod.rs:25`） | `ReadEvents` + `WriteEvents` + `serve`；**文本增量不拷贝**，低开销设计参考 |
| gproxy | 每对协议一个状态机 | 返回 `Converted{value, report}` |
| CLIProxyAPI | 每对一个函数，状态放在 `param *any` | `(ctx, model, 原请求, 译后请求, chunk, *any) [][]byte` |
| axonhub | IR 流仍是 Chat chunk（`*llm.Response`） | 拉取式 `streams.Stream` + 事件队列 |
| bifrost | `BifrostStreamChunk`，多种响应指针的联合（`schemas/bifrost.go:2388`） | channel |
| relaykit | `NewResponseStreamState → ConvertStreamResponseChunk → FinalizeStreamResponse`（`response_registry.go:299,328,372`） | 纯函数 + 状态，接口清晰 |

### 2.2 难点对比

| 难点 | 做得好的 | 有问题或需注意 |
|---|---|---|
| thinking 首字延迟 | respan、Switchyard 增量发送 thinking | **gproxy Chat→Claude**：没有 usage 且调用方没给 `start_usage` 时，所有 chunk 都进 `pending`（`claude_chat/stream/chat_to_claude.rs:149-161`）。Chat 的 usage 在最后一块，所以整条流实际被缓冲。推理内容也到结束才发（README:251）。调用方预填 `start_usage` 只能解决正文缓冲 |
| 签名 | respan：Signature 是独立事件，结束时发 `signature_delta`（`anthropic/encode.rs:144-154`）；aisix：密封信封，不发给外部上游 | axonhub 在没有签名时用随机 UUID **伪造签名**（`inbound_stream.go:77-80,299,412`），多轮回放给真正的 Anthropic 时会被拒 [推断] |
| Gemini `thoughtSignature` | respan、agentgateway（`attach_thought_signatures`，按 call id 回挂） | agentgateway 自己留有 TODO：跨用户轮次未保留 |
| 并行工具调用 | Anthropic 侧必须一次只开一个块：respan、Switchyard（`deferred_anthropic_tools`）和 CLIProxyAPI 都有排队逻辑 | 等待的块会延后，属于协议限制 |
| 结束时的 usage | Chat 上游必须加 `stream_options.include_usage`；开头先发 0，`message_delta` 再发真实值（Switchyard 做法） | CLIProxyAPI #8676：usage-only chunk 先于 finish_reason 时提前结束 |
| 上游中途断流 | respan 没有收到结束事件时返回 `Fault::truncated`（`schema/values.rs:866-868`）；Switchyard 报类型化错误且不补成功事件；agentgateway 的 `finish` 能区分 EOF 与正常结束 | axonhub #2184、bifrost #5040：把截断当成功 |
| 客户端断开 | 以 Drop 收尾：respan `Delivery::drop → Fault::abandoned`（`core/src/gateway.rs`）；aisix 断开时仍上报已累计 usage（`messages.rs:1544-1546`） | bifrost 提供策略：取消、继续跑完、或仅在已计费时跑完（`core/clientdisconnect.go`）。个人网关默认取消即可 |

### 2.3 参数默认值陷阱

| 项 | 证据 |
|---|---|
| Anthropic 必填 `max_tokens` 的默认值不同：Switchyard 64000，respan 4096 | `anthropic/buffered.rs:340`；`anthropic/mod.rs:80,415`。4096 容易截断长输出，elainahub 应按模型目录填写 |
| Switchyard 会把 temperature 在 0-1 与 0-2 之间换算（测试中 0.2 变 0.4） | `anthropic/buffered.rs:90,345`。对用户不透明，不建议采用 |
| respan 拒绝 `n > 1`，也拒绝无法解码的媒体，而不是静默丢弃 | `conversation-http/src/schema/mod.rs` 顶部文档 |

## 3. 能否作为库引用

### 3.1 事实表

| 候选 | 子目录许可 | 发布形式 | 公开入口 | 直接依赖 | 全局状态 / DB | 稳定性 |
|---|---|---|---|---|---|---|
| respan `conversation-http` | MIT OR Apache-2.0 | crates.io 0.3.0（3 个版本，下载 381） | `pub trait Schema` + `openai/anthropic/responses/gemini/bedrock` | 11，其中 6 个是自家 crate；core 引入 tokio(rt,sync) | 未见 | 2026-09-25 创建；v0.3、v0.4 都有破坏性变更 |
| `switchyard-translation` | Apache-2.0 | crates.io 0.5.0（约每月一版，下载约 54k） | `TranslationEngine`、`FormatCodec` 可注册 | 13（含 aws-smithy-*） | 未见 | v0.3、v0.4 声明破坏性变更 |
| `gproxy-protocol` | **MIT**（根目录 AGPL-3.0） | crates.io 4.4.0（111 个版本，下载 2,849） | `transform::generate::*` | 约 16-17 | 无 | 2026-04 起 111 版；9 月以来两次大版本重写 |
| `openai-protocol`（smg） | Apache-2.0 | crates.io 5.0.0（下载 2.6M） | serde 类型 | 约 14（含 smg-worker、tokio） | 无 | 12-14 到 12-24 发了 4 个大版本 |
| agentgateway `agent-llm` | Apache-2.0 | `publish = false`；IR 是 `pub(crate)` | 无 | 约 34（`agent-core/agent-http/cel/tiktoken…`） | 与网关耦合 | 不可引用 |
| aisix | Apache-2.0 | 不在 crates.io | 无 | — | 与代理耦合 | 不可引用 |
| CLIProxyAPI | MIT | Go module `/v8` | `sdk/translator/builtin.Registry()` | 38（gin、pgx、webrtc、redis…） | `signatureCache sync.Map`（`internal/cache/signature_cache.go:39`）、模型目录 `init()`；目录联网刷新要显式调用 `StartModelsUpdater` | v8.0.20→v8.1.38 共 100 个版本，历时约 11 周 |
| relaykit | **AGPL-3.0**，另有 §7 署名条款（`new-api/NOTICE:6-13`） | tag `relaykit/v0.1.0..v0.3.9` | `relayconvert.ConvertRequest/ConvertResponse/…` | **4** | 小型全局注册表；无 DB | README：公开 API 可能在小版本变化 |
| axonhub `llm` | **LGPL-3.0**（`NOTICE` 第 2 条） | 无 `llm/` tag，只能用伪版本 | `transformer.Inbound/Outbound` | 18（google api、oauth2、websocket…） | 小型全局注册表；无 DB | `go.mod:63` 的 `replace` 不会传给使用方，使用方得自己补 |
| bifrost `core` | Apache-2.0 | Go module，有 tag | 转换器绑在 provider 包和 `*BifrostContext` 上 | 33（AWS/Azure SDK、grpc、starlark…） | 无 DB；整体体量大 | 活跃，体量不适合只取转换 |
| GoModel | MIT | 全在 `internal/` | 无法 import | — | — | 只能借鉴或拷贝 |

### 3.2 排名

**Rust**

| 名次 | 候选 | 理由 |
|---|---|---|
| 1 | respan `conversation-http` | 四协议齐全，许可宽松，增量流式，签名与缓存标记有明确位置，codec 是同步的 |
| 2 | `switchyard-translation` | 诊断与有损策略最好，发布节奏稳定；但没有 Gemini，丢块级 cache_control。可按 `FormatCodec` 自补 Gemini |
| 3 | `gproxy-protocol` | 类型最全、成对映射细；但 Chat→Claude 流会缓冲，变动最快 |
| 4 | `openai-protocol` | 只有类型，且大版本太频繁 |

**Go**

| 名次 | 候选 | 理由 |
|---|---|---|
| 1 | CLIProxyAPI 转换器，**vendor 快照** | MIT，实战用户最多（61,363 star，`gh api`），Claude Code/Codex 场景覆盖最深，已有 ccLoad 先例 |
| 2 | relaykit | API 最干净、依赖最少；AGPL 是主要障碍，Claude↔Gemini 要两跳且自评 `discouraged`（README:15-18） |
| 3 | axonhub `llm` | 接口和测试都好；LGPL、无 tag、replace、伪造签名 |
| 4 | bifrost `core` | 许可没问题，但等于引入整个网关 |

许可备注 [推断，非法律意见]：如果 elainahub 仓库公开，或分发二进制，链接 relaykit 会要求整体按 AGPL 发布。LGPL 的 Go 静态链接需要让用户能替换该库，公开源码通常可以满足。选 MIT/Apache 方案就没有这些问题。

## 4. 常见转换缺陷 → 一致性测试清单

来源是各仓库 issue 的**标题**搜索；没有逐条核实正文与根因。

| # | 缺陷 | 证据（示例） | 测试断言 |
|---|---|---|---|
| 1 | 多轮工具调用时 thinking 签名丢失或被改，上游 400 | CLIProxyAPI #420 #3624；bifrost #1149 #5274；new-api #7731 | 签名逐字节回放；外来签名不得发给 Anthropic |
| 2 | Gemini `thoughtSignature` 丢失或编码错误 | CLIProxyAPI #5129 #6636 #9156；bifrost #879 #2210；new-api #2257 | functionCall 的签名在下一轮回到同一个 part |
| 3 | DeepSeek/Kimi 等要求回传 `reasoning_content` | CLIProxyAPI #2999 #4739；new-api #4408 #6939；axonhub #1654 | 工具轮次必须带回 reasoning |
| 4 | 推理字段名不统一（`reasoning` / `reasoning_content` / `reasoning_details`） | CLIProxyAPI #4154；bifrost #6238；axonhub #2893 | 三种输入都能解析，且不重复输出 |
| 5 | 流被缓冲，长时间无输出 | axonhub #2641（报告者测得 46 s）；bifrost #4542 | 每个上游帧到达后，下一次轮询前就有对应输出 |
| 6 | 签名或 thinking 块放错位置、顺序错 | axonhub #1105；CLIProxyAPI #6409；bifrost #5820 | 块顺序和类型与上游一致 |
| 7 | `tool_use` 与 `tool_result` 不配对 | CLIProxyAPI #989 #4112；new-api #4513；bifrost #9591 | 每个调用恰好对应一个结果，顺序正确 |
| 8 | 流式工具调用缺 id/index，或重复 | CLIProxyAPI #2585 #4219；new-api #6223 | 并行两个工具、参数交错，还原后完全一致 |
| 9 | 工具 schema 字段丢失、类型错；key 重排使 prompt cache 失效 | bifrost #6507 #5433 #7169；CLIProxyAPI #7641 #8207；new-api #3022 | 名为 `type` 的属性、无参数工具、嵌套数组；key 顺序不变 |
| 10 | `cache_control` 丢失，或断点超过 4 个 | CLIProxyAPI #7782 #6491 #5429；new-api #5335 #7224；bifrost #8712 #8802；axonhub #1484 #772 | 顶层、system、tool、tool_result、text 五处都保留；总数 ≤4；保留 1h TTL |
| 11 | 事件顺序错、重复 `message_start`、缺 role | CLIProxyAPI #530；bifrost #4556 #7693 | 按协议语法校验事件序列 |
| 12 | `response.completed` 内容为空，或自定义工具输入丢失 | new-api #4362；bifrost #7341；axonhub #2486 | 最终快照等于增量累加结果 |
| 13 | 截断的流被当作成功；中途错误被吞 | axonhub #2184 #2092；CLIProxyAPI #4873；bifrost #5040 | 无结束事件时必须报错，且不得发 `message_stop` 或 `[DONE]` |
| 14 | usage 缺失、为零、重复计数 | new-api #5235 #7241；CLIProxyAPI #9094 #8676 #7909 | 三种结束顺序都得到正确 usage；cached token 不重复计 |
| 15 | 未知字段被静默丢弃，或网关覆盖客户端字段 | bifrost #5764 #5185 #9150 | 同协议字节一致；跨协议时每个丢失都有诊断 |

次要项：空闲上游缺少 keepalive（CLIProxyAPI #5545）；server tool / web search 块丢失（CLIProxyAPI #3132，bifrost #9542）；空文本块带缓存标记导致 400（CLIProxyAPI #6820）；断点注入导致重复计费（bifrost #9416）。

## 5. 可复用的测试夹具

| 来源 | 内容 | 许可 | 用法 |
|---|---|---|---|
| `agentgateway/crates/llm/src/tests/{requests,response}` | 503 个请求文件、516 个响应文件，含输入 JSON 和 insta `.snap`；覆盖截断工具调用、failed/incomplete、refusal、多候选、safety | Apache-2.0 | **覆盖面最好**。先取输入 JSON。`.snap` 是它自己的输出，不能当标准答案 |
| `GoModel/tests/contract/testdata` | 113 个 json/txt/sse：anthropic 8、gemini 16、openai 11、groq 5、xai 6、kimicode 4、golden 63；录制工具 `cmd/recordapi` | MIT | **真实上游响应**，用来校验解码器 |
| `smg/crates/protocols/tests/recorded_cases/{chat_completions,messages}.json` | 从官方文档整理，每例注明来源和偏差 `departures` | Apache-2.0 | 协议语法基准 |
| Switchyard `lossless_roundtrip.rs` | 往返不变性测试 | Apache-2.0 | 借鉴测试方法 |
| CLIProxyAPI 转换器测试 | 约 118k 行，多数对应真实 issue | MIT | 选 Go 时随快照一起 vendor |
| gproxy-protocol `tests/` | 6 个 parity JSON + 大量流式用例 | MIT | 挑流式边界用例 |
| axonhub `testdata`（约 133 个） | 四协议 jsonl 流 | LGPL-3.0 | 可作参考，不复制进仓库 |
| relaykit golden（24 个） | 转换矩阵快照 | AGPL-3.0 | 不复制 |

复制时保留原许可文本，并在 `THIRD_PARTY` 中记录来源 commit。

## 6. 推荐方案

### 6.1 结构

```
client ─► ingress(识别协议) ─► route ─┬─ 同协议 ─► passthrough：拼接 model，帧原样转发，旁路取 usage
                                     └─ 跨协议 ─► translate 端口 ─► 适配器(respan 或 vendored CLIProxyAPI)
```

自有端口保持很小，外部库的类型不得越过它（Rust 示意，未编译）：

```rust
pub enum Protocol { Chat, Responses, Messages, Gemini }
pub trait Translator: Send + Sync {
    fn request(&self, from: Protocol, to: Protocol, body: Bytes, up: &UpstreamCaps) -> Result<Translated>;
    fn stream(&self, from: Protocol, to: Protocol) -> Box<dyn StreamTranslator>;
}
pub trait StreamTranslator: Send {
    fn push(&mut self, frame: Bytes, out: &mut Vec<Bytes>) -> Result<()>;
    fn end(&mut self, end: StreamEnd, out: &mut Vec<Bytes>); // StreamEnd: Eof | UpstreamError(..)
}
pub struct Translated { pub body: Bytes, pub losses: Vec<Loss> } // Loss { path, reason }
```

用同步 push 接口的理由：不绑定运行时和 HTTP 库，可以用夹具直接测，换实现时只改适配器。

### 6.2 直通规则

1. 客户端协议等于上游协议时必须直通。只改 `model`、鉴权头，以及配置明确要求的字段。
2. 改字段用字节拼接，不做 `Value` 往返。
3. SSE 逐帧转发。仅当客户端请求的是别名时，才改回响应里的模型名。
4. usage 从副本解析。解析失败只记日志，不能影响转发。
5. Chat 上游没带 `include_usage` 时，由网关补上；如果客户端没有要求，就过滤掉多出来的 usage-only chunk。
6. 路由优先选同协议上游，这样多数请求不经过转换。

### 6.3 转换规则

| 规则 | 借鉴来源 |
|---|---|
| 签名带来源标记，跨厂商时丢弃并诊断；不伪造签名，不猜来源 | respan `Native` 键控；反例 axonhub |
| 需要保留外来推理状态时，用加密信封放进 `encrypted_content`，且不发给上游（第二阶段再做） | aisix `reasoning_envelope.rs` |
| 丢失的字段按 JSON 路径上报；默认允许，可配置为拒绝 | agentgateway `Drops`、Switchyard 策略、relaykit `ToolLossPolicy` |
| 首个事件立即发出，usage 先为 0，结束时更正；thinking 不缓冲 | Switchyard；反例 gproxy |
| 没有结束事件就输出该协议的错误帧 | respan、Switchyard |
| 客户端断开即取消上游，并记录已得 usage | aisix、respan |
| `max_tokens` 由模型目录决定，不用固定 4096 | 2.3 节 |
| 不换算 temperature，超界时截断并诊断 | 反例 Switchyard |

### 6.4 复杂度

- 直通：时间 O(字节数)，空间 O(单帧大小)；请求体为改 `model` 需要整体缓存一次。
- 转换：时间 O(字节数)；流式空间 O(未闭合块 + 最终快照)。Resp 的 `response.completed` 需要完整输出，因此该方向是 O(输出长度)。

### 6.5 落地顺序

1. 端口 + 直通 + usage 旁路，四协议同协议可用。
2. 导入第 5 节夹具，写第 4 节的一致性测试，只在 GitHub Actions 运行。
3. 接入 respan 适配器，版本用 `=0.3.0` 锁定。跑一致性测试，记录失败项。
4. 失败项先向上游提修复；不能等的就 vendor 该 crate（MIT/Apache 允许）。
5. 若第 3 步在 Claude Code 或 Codex 主路径上失败过多，换第二实现。端口不变。

### 6.6 反对这个方案的理由

| 反对意见 | 分量 | 回应 |
|---|---|---|
| respan 只有 3 个月、下载 381，几乎没有外部使用者 | **高** | 锁版本，用一致性测试把关，必要时 vendor。这项风险没有消除 |
| CLIProxyAPI 的实战验证远多于它；若选 Go，这条优势可能压过其他考虑 | **高** | 主要目标若是 Claude Code/Codex 的订阅账号代理，Go + vendor 是合理的首选。语言由其他工作流一起决定 |
| Hub IR 会丢掉两种协议都懂、但 IR 不懂的字段；gproxy 因此坚持 N×N | 中 | 直通覆盖同协议；跨协议靠诊断暴露缺口 |
| respan 适配器会引入它的 core/http 类型 | 中 | 只在适配器 crate 内出现；依赖没有 reqwest/axum |
| 直通时无法做脱敏、注入提示等改写 | 低 | 个人网关默认不需要；需要时对该路由显式改走解析路径 |
| 自己写更可控 | 低 | 行数与 issue 数量表明长期维护成本高，单人项目不划算 |

## 7. 没有验证的内容

- 所有性能结论都来自读代码，没有基准测试。
- 没有编译 respan 适配器；“可独立使用” 依据的是公开 trait 和依赖清单。
- issue 只读了标题；bifrost 的 tool_use 标题查询被限流后没有重跑。
- `proxy.golang.org` 因 TLS 握手失败无法访问，Go 模块在代理上的可见版本未确认；tag 信息来自 GitHub。
- star、下载量是查询当天的数值，不代表质量。
- 没有深入阅读 sub2api 的 `apicompat`（LGPL-3.0）和 GoModel 的直通路径。
- 夹具是否含需要额外清理的真实账号标识没有检查；导入前要扫描一遍。
