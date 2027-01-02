# 协议转换和并发清单

网关接收 Chat Completions、Responses、Claude Messages 和 Gemini 四种格式。这里记录协议转换和并发行为、验证范围及依据。改动任一部分时，同一个 PR 要更新对应行和状态。

## 一眼看懂

- 真实上游的历史记录仅覆盖表中点名的模型和请求。用脚本发送 Claude、Responses 或 Gemini 格式，不代表运行过对应官方客户端。
- 真实客户端单独标注，例如 #144 用 Claude Code 接假上游验证超长压缩。假上游只证明网关收发的内容，不能证明厂商会接受。
- “只读过代码”包括对照官方文档和源码。编译通过不算协议实测。尚未实现的标“没做”。
- #154 未使用真实账号。GPT、Claude、Gemini 官方上游没有逐项验证。
- #154 的 559b7eb、27a37e7 在本机运行 PR 便携版，用脚本接一次性假上游。普通转换请求的 X-Title 已核对，Codex 登录后端只比对代码。
- #233 的厂商历史思考、#213 的后台 Interactions 补账和 #191 的客户端特征适配只读过代码：新增用例在 `plugins/translate/tests/consistency.rs`、`tests/interactions.rs`、`tests/client_adaptation.rs`，仓库里没有本机运行记录（#191 的 plans 注明用例没在本机跑过），也没有打真实上游。#259 的计费行重写和伪造思考签名同样只读过代码，用例在 `tests/client_adaptation.rs` 和 `plugins/translate/tests/consistency.rs` 第 23 条，没有本机运行记录，也没打真实上游。
- #152 的模型画图给客户端只读过代码：存图、取图、下一轮换回图都没有本机运行记录，也没有打真实上游。

## 1. 支持表

每格都同时支持流式和非流式。

| 客户端 ＼ 上游 | Chat | Responses | Messages | Gemini |
|---|---|---|---|---|
| Chat | 直通 | 转换 | 转换 | 转换 |
| Responses | 转换 | 直通 | 转换 | 转换 |
| Messages | 转换 | 转换 | 直通 | 转换 |
| Gemini | 转换 | 转换 | 转换 | 直通 |

- 直通保留原文，按需换模型名、清理签名标记，修正 Messages 的非法工具编号。同协议什么时候过转换插件由插件清单的 `[[same]]` 声明，主程序不认插件名、厂商和客户端，见 [方案](docs/plans/324-plugin-passthrough-declaration.md)。Codex 敏感元数据在每次发往上游前过滤。默认关闭的客户端特征适配在过滤之后补官方客户端特征，见第 2 节。
- 转换只管生成回复的请求。数 Token、图片生成、语音、向量等接口不转换。
- 客户端要整段回复、上游只给流时，网关收齐后拼成一份。
- OpenAI Realtime 的 WebSocket 入口是 GET /v1/realtime，简写 /realtime，仅使用支持原生 Chat 地址的 API 密钥账号。
- Gemini Interactions 支持创建、查询、取消和删除，接受 /v1beta/interactions、/v1/interactions 和简写 /interactions。
- OpenAI 兼容视频支持 POST /v1/videos、GET 和 DELETE /v1/videos/{id}、GET /v1/videos/{id}/content。可省略 /v1，/videos/generations 和 /video/generations 归一为 /videos。
- [OpenAI Realtime WebSocket](https://developers.openai.com/api/docs/guides/realtime-websocket) 使用标准升级和 API 密钥。[AxonHub](https://github.com/looplj/axonhub/blob/a3a36e4/internal/server/routes.go) 和 [new-api](https://github.com/QuantumNous/new-api/blob/06d1b71/router/relay-router.go) 都给实时接口独立入口。
- [Gemini Interactions](https://ai.google.dev/api/interactions) 的资源与事件按官方字段处理，对照 [AxonHub](https://github.com/looplj/axonhub/blob/a3a36e4/internal/server/routes.go) 和 [sub2api](https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/server/routes/gateway.go)。
- 视频沿用 [OpenAI 视频接口](https://developers.openai.com/api/docs/guides/video-generation) 的资源路径。任务生命周期对照 [new-api](https://github.com/QuantumNous/new-api/blob/06d1b71/router/video-router.go) 和 [sub2api](https://github.com/Wei-Shaw/sub2api/blob/920c286/backend/internal/server/routes/gateway.go)。OpenAI 自有 Videos API 于 2026-09-24 停服，当前用途是接兼容上游。[OpenAI 停服记录](https://developers.openai.com/api/docs/deprecations#2026-03-24-sora-2-video-generation-models-and-videos-api)
- 模型画的图单条原子存进 `images/`。`GET /images/<随机授权名>` 只返回图，不返回签名和路径。真实回环连接签发的本机链接只许回环连接读取；局域网或显式配置 `[server] image_base_url` 的 HTTP(S) 外部地址签发 15 分钟授权。地址来自连接本地端点或配置，不信客户端 Host。

### 单次请求接口

这些接口沿用鉴权、模型选路、账号名额和费用记录。它们使用 Chat 渠道的 API 密钥和对应的原生端点。只有登录账号时按无兼容候选处理。

| 接口 | 转发约定 | 状态 |
|---|---|---|
| `/v1/completions` | 保留 `prompt`、`suffix`、流事件和用量。流的内容从 `choices[].text` 识别 | 源码核对 |
| `/v1/moderations` | 保留输入和输出数组顺序。缺省模型为 `omni-moderation-latest`。不计 Token 费用 | 源码核对 |
| `/v1/rerank`、`/jina/v1/rerank` | 共用选路，保留文档和结果下标。上游仅报告输入 Token 时按输入量计费 | 源码核对 |
| `/ai-sdk`、`/v1/ai-sdk` | 转换插件将 UI 消息发给 Chat API 密钥渠道，并返回 [AI SDK UI Message Stream v1](https://ai-sdk.dev/docs/ai-sdk-ui/stream-protocol)。请求体须提供 `model`。启用丢失记录时，记录转换省略的 `source-url`、`source-document`、`data-*` 部件。收到有效的 Chat `[DONE]`，或正常读完且已收到停止原因，都可以收尾。提前断流及错误只返回 `error` 事件。上游错误原因经凭据遮罩后放入 `errorText`，缺少原因时使用固定文案。`strict` 和 logprobs 的完整回复校验用于四协议转换 | 源码核对 |
| `/alpha/search`、`/v1/alpha/search` | Chat 格式的 API 密钥账号和官方 Codex 登录账号都能接，按渠道顺序选，不跟对话的粘性，正文不转换格式。记录里按 Chat 记（选账号用），请求页的接口显示“搜索”，按接口筛选单列一项，选 Chat 不含它；小时汇总和仪表盘按接口排行也单列“搜索”（升级前的小时仍算在 Chat 里）。官方账号发往 `/backend-api/codex/alpha/search`，正文的 `id`（会话编号）换成按账号派生的编号，同一会话不变。`open`、`click`、`find` 用到 `turn0search0` 这类编号时先用给出它的账号，给过多次认最近的，用不了照常选；编号只记在内存的粘性表里，按容量淘汰。保留其余请求字段及上游 HTTP 错误的 `type`、`code`。成功按次计费，失败免费，所以发出后失败也换下一个渠道，每个渠道只问一遍，最后成功的那次计费，前面失败的不计。其余 4xx（R42）、2xx 但读不懂的回复和客户端取消不换。后面还有现在能用的渠道时，一个渠道最多等 10 秒收完回复，没有了等 60 秒，连排队带换渠道最多 120 秒，超时回 504 并写明是搜索接口超时。失败只停这个地址和模型的搜索，不停对话，连不上时仍停整个地址。单价先取费用插件手填的 `alpha_search_prices`（渠道，再 default），没填取价表里该模型的搜索价（models.dev 的 `cost.web_search.price`，OpenAI 是每千次 $10，即官方联网搜索工具的价，`/alpha/search` 是否同价没有依据；来源没写 DeepSeek 的，`deepseek-flash` 和 `deepseek-v4-pro` 按官网每千次 $0.75；换来源后没实测），都没有记未定价。一次请求算一次：DeepSeek 官网按查询收，没有结果的不收，所以空结果会多算，一次带几个查询会少算。发送开始后、结果明确前取消时记费用未知。确认未发送的取消免费 | 源码核对。时限依据：成功样本 6 次，最慢 27.7 秒。[Codex](https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/codex-api/src/endpoint/search.rs) 对它不设总时限，遇到 5xx 和断连默认再发 4 次。官方账号能接参考 AxonHub、CLIProxyAPI、Magpie、sub2api、new-api，只读过源码和文档。DeepSeek 的单价和收法见官网 [Web Search](https://api-docs.deepseek.com/guides/search)、[Codex](https://api-docs.deepseek.com/quick_start/agent_integrations/codex)。逐个渠道换参考 [Magpie](https://github.com/yetone/magpie/blob/74cf6e77920ae8830dfd1eb01d990ccf852ec7c6/internal/gateway/codex_search.go) |
| `/v1/decisions` | 要求 `input` 和非空 `questions` 数组，拒绝 `stream: true` | 源码核对 |
| `/v1/systemone`、`/typesafe/v1/systemone` | JSON 请求使用 `state` 和非空 `questions` 对象。可在请求体或 URL 查询参数中指定模型，两处同时指定时须一致。保留答案的键 | 源码核对 |
| `/v1/audio/speech` | 按块读写音频，保留内容类型。SSE 识别 `speech.audio.done` | 源码核对 |
| `/v1/images/edits` | 保留图片和蒙版的原始字节，识别 `image_edit.completed`。带 `previous_request_id` 的续接拒绝 | 源码核对 |
| `/v1/audio/transcriptions`、`/v1/audio/translations` | 按内容类型返回 JSON、纯文本、字幕或原生 SSE。转写 SSE 识别 `transcript.text.done` | 源码核对 |

multipart 的文件和选路字段可以按任意顺序提交。网关按 64 KiB 文件块读写临时文件，收完正文并检查单一 `model` 后才发给上游。临时磁盘空间为 O(上传字节)，容量限制沿用 `max_body_mb` 和 `max_total_body_mb`。本地文件读写失败返回 HTTP 507。

原生 JSON 接口和 AI SDK 共用 Codex 正文元数据过滤。multipart 请求应用同一套出站头过滤，正文继续按块读取。
`Api::of` 识别的请求级接口跳过引用扫描、解析和登记。唯一引用归属与普通选路共用原生接口和厂商的候选过滤条件。

## 2. 请求怎么转

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 中途 system / developer | Chat、Responses 原位保留。Claude Opus 4.8、5 系列在 user 后且下一轮是 assistant 或已到末尾时用 system。其余 Claude 位置和 Gemini 原位降为 user。角色变化记入损失 | 已实测（假上游） | #154，559b7eb 只测 Chat 与 Responses 双向及 Claude 4.8 的合法位置。27a37e7 另测 Gemini 和 Claude 4.5 原位降级。损失字段只读代码。lib.rs fit_input，[Claude 位置限制](https://platform.claude.com/docs/en/build-with-claude/mid-conversation-system-messages) |
| Codex 客户端元数据 | 发往任何上游前，网关删除安装、父线程、窗口标识头及 `session-id`、`thread-id` 和下划线变体。请求头、正文顶层 `turnMetadata`/`turn_metadata` 和 `client_metadata` 中的轮次元数据共用过滤逻辑，只保留识别到的 `request_kind`，`client_metadata` 另保留 `originator`。百炼、Mistral 改写后的 Chat 正文与云渠道共用发送前清理。元数据畸形时整块删除。无法安全读取外层正文时返回 400。只有正文里出现这些键名，或出现解开后是 ASCII 字母、数字、`_`、`-` 的 `\u00xx` 转义时才读顶层成员，所有键一遍改完、只复制一次正文；客户端原文要不要投影看收正文那一遍的结果，不重扫；转换插件的输入已投影时，它的输出不再投影第二遍 | 只读过代码；预筛和单遍改写的耗时对比见 #207 | `crates/base/src/forward/privacy.rs`、`tests/client_adaptation.rs::codex_adaptation`、基于 codex-proxy-rs v3.71.0 的[出站隐私规则及预算](docs/plans/259-privacy-rules.md)，[Codex 正式版元数据字段](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/responses_metadata.rs) |
| 官方上游的客户端归属头 | `codex-fidelity` 开启时，发往 ChatGPT Codex 或 Anthropic 官方地址前删除 `http-referer`、`x-title`、`x-platform` 及 `x-zcode-*`、`x-os-*`。尝试的丢失报告只记字段名。第三方渠道保留归属头，`x-custom` 保留 | 源码核对，新增断言见 `tests/client_adaptation.rs` | `crates/base/src/forward/privacy.rs`，[AxonHub 归属头名单](https://github.com/looplj/axonhub/blob/f444826/llm/transformer/openai/codex/headers.go#L60-L107) |
| Codex 隐私与重放 | 入站会话仍用于选路和连接复用。自动缓存键不读取已删除的标识。每次尝试处理出站头和正文。HTTP、WebSocket 握手和本轮消息共用过滤结果，WebSocket 重发全量或退回 HTTP 使用同一份已过滤正文 | 只读过代码 | `forward/proxy.rs`、`forward/scan.rs`、`accounts/client_login.rs` |
| Codex 换号清理 | Codex Responses 生成请求在换号或账号归属未知时，出站删除 `previous_response_id`、`response_id`、`conversation` 和四个追踪头 `traceparent`、`tracestate`、`sentry-trace`、`baggage`，并移除未被输入引用的加密推理。保留压缩项及引用指向的推理项，本次按全量输入发送。已登记续接仍须原账号和连接，无法确认归属的续接在路由阶段拒绝。现有 `client_metadata` 白名单始终丢弃 `parent_response_id` 和 `ws_request_header_oai_client_session` | 源码核对，新增断言见 `tests/client_adaptation.rs` | #259，`crates/proxy/src/lib.rs`、`crates/base/src/forward/adapt.rs`、`crates/base/src/forward/scan.rs`、`crates/base/src/forward/privacy.rs`，[CPR v3.71.0 出站账号作用域](https://github.com/zyycn/codex-proxy-rs/blob/v3.71.0/backend/crates/providers/openai/src/transport/request.rs) |
| Codex 子代理任务 | Codex 多代理 v2 用 `agent_message` 传子代理任务和回复，信封在 `input_text`，正文在 `encrypted_content`。第三方上游返回明文，Codex 原样塞进 `encrypted_content`，再发出去模型读不到。原样转发给 Responses 上游时（只在目标是 Responses 时扫），不是官方密文（`gAAAAA` 开头的 Fernet 令牌）的片段改成 `input_text`，官方密文不动。转成其他格式时，信封和明文按原顺序拼成一条用户消息，官方密文别家打不开，记丢失 `input[].agent_message.content[].encrypted_content` | 源码核对；Codex 0.180.0 接第三方中转站实测抓到明文结构，同一中转站对照：明文放 `encrypted_content` 答不出任务，改成 `input_text` 答对。修复后未实测，断言见 `tests/client_adaptation.rs::codex_adaptation`、`plugins/translate/tests/consistency.rs` 第 15 项 | #324，`crates/base/src/forward/adapt.rs`、`plugins/translate/src/responses.rs`；改成 `input_text` 学 CLIProxyAPI `optimize_multi_agent_v2.go`，拼用户消息学 sub2api `chatcompletions_responses_bridge.go`、CLIProxyAPI `claude_openai-responses_request.go`，判别密文学 magpie `codex_backend.go` |
| 客户端特征适配 | `claude_adaptation`（Claude）和 `codex_adaptation`（Codex）位于默认开启的 `codex-fidelity` 插件，两个适配开关默认开（#311：关着时第三方客户端走 Claude 登录账号被上游限流）。在“插件 → Codex 客户端能力 → 设置”编辑，配置文件使用 `[feature.codex-fidelity]`，管理接口使用 `/feature/codex-fidelity/<键>`。旧 `[server]` 键不再生效，已配置的值须移到新位置。插件停用时停止客户端适配、版本门槛、Codex 识别及专用目录、官方头顺序和归属头清理；网关始终执行敏感元数据过滤与账号隔离。只对网关保存的官方登录账号（Claude、Codex）发往对应官方地址的生成请求生效。Claude 的提示词压缩（客户端让模型写摘要，如 Pi、OpenCode）算生成请求，照样补特征，摘要要求原样保留；原厂压缩不补，Codex 的各种压缩请求也不补；网关把 Responses 原生压缩改成自己代写的摘要、发往 Claude 登录账号时，那次生成请求照样补（见“网关摘要与跨协议压缩”）。数 Token、压缩等接口、客户端自带登录、API 密钥账号和第三方渠道都不改。客户端本来就是官方客户端时原样透传：Claude Code 按 `user-agent: claude-cli/...` 识别，Codex 与入站版本门槛共用产品名识别。Claude：`User-Agent` 换 `claude-cli/2.1.358 (external, cli)`，缺的 `anthropic-version`、`x-app`、`x-stainless-*` 等头补上，`anthropic-beta` 和客户端已有的合并去重，`system` 最前加计费行，紧跟固定身份句并标缓存（已有身份句不重复加，正文已有 4 个 `cache_control` 时不带标记；计费行见下一行），补按账号派生的 `x-claude-code-session-id`，与新版 `metadata.user_id` 的会话 UUID 一致，非服务端工具名加 `proxy_` 前缀、回复里去掉，地址补 `?beta=true`。先改正文，改成或确认不用改才补请求头、会话头和 `?beta=true`；`system` 或 `metadata` 是 `null` 时当没写，原位替换；正文不是合法 JSON 对象，或 `system` 不是字符串、`null`、成员全为 `type` 是 `text` 且 `text` 是字符串的对象的数组时，本地回 400（`error.body_invalid`，只写位置），不发上游、不补头；`metadata` 不是对象时丢掉原值，重建成只有 `user_id` 的对象，这次尝试的丢失字段记 `claude_adaptation.metadata.invalid`，不带正文内容。开关关着时不做这项检查，原样转发。Codex：`User-Agent` 换 `codex_exec/0.180.0 (Windows 10.0.26200; x86_64) vscode/1.151.1 (codex_exec; 0.180.0)`，`originator` 强制成 `codex_exec`（不补 `version`、`x-codex-installation-id`、`conversation_id`，真实 0.180.0 不发这几个头），`session-id`、`thread-id`、`x-codex-window-id`、`x-client-request-id`、`x-codex-turn-metadata` 用按账号派生的新值，`x-codex-beta-features` 缺才补 `network_proxy,prevent_idle_sleep,remote_compaction_v2`，`x-openai-internal-codex-responses-lite` 只在客户端明确发 `true` 时保留，`client_metadata.originator` 同步成 `codex_exec`，`client_metadata` 畸形时记 `codex_adaptation.client_metadata.invalid`，随后由隐私过滤整块删除，请求头照补。清理隐私和归属头后补缺的桌面头，`oai-did` 默认用按账号派生的安装 UUID，`x-openai-web-frontend`、`x-openai-codex-window-type`、`x-openai-codex-desktop-version`、`x-openai-codex-desktop-build-flavor` 分别默认用 `codex_webview`、`electron`、`26.1218.51550`、`prod`，客户端明确提供的值优先 | 源码核对，桌面头、metadata 重建、非法 JSON 和 system 本地 400、转义键名、开关关时原样转发的假上游断言见 `tests/client_adaptation.rs`（#315 运行 53181832189 通过）；Pi 提示词压缩补特征和两开关默认开的断言是 #311 新加的，运行结果见该 PR | #191、#259、#301，`crates/base/src/forward/adapt.rs`、`crates/proxy/src/lib.rs`、`crates/base/src/forward/relay.rs`，[plans/191](docs/plans/191-client-adaptation.md) |
| Codex 账号请求字段 | `account_request_fields` 默认关闭。开启后向官方端点发送已存 Codex 账号的非 Guardian、非压缩生成请求时，按所选账号派生 `x-codex-installation-id`，安装号参与 WS 复用键。始终删除客户端自报的 `access_programs` 和 `request_country`。当前没有明确授权来源，模型目录列出 `standard` 时仍省略权限字段。 | HTTP、WS 与回退收包断言见 `tests/client_adaptation.rs` | [各字段来源与条件](docs/plans/259-codex-account-fields.md) |
| Claude 计费行 | `codex-fidelity` 开启时，Claude 登录账号（含客户端自带登录）发往官方 Claude 地址的 Messages 生成请求保留并重写 `system` 最前的计费行：`x-anthropic-billing-header: cc_version=2.1.358.<指纹>; cc_entrypoint=cli; cch=00000;`。指纹照首条用户消息的 UTF-16 码元 4、7、20（不够补 `0`）加盐值和版本做 SHA-256 取前 3 位十六进制；`cch` 在发出去前的最终正文（模型名已换好）上算 XXH64（固定种子）低 20 位的 5 位十六进制，原地替换占位。非官方客户端开启 `claude_adaptation` 时改写版本和来源（已有计费行只改这一行、同一段其余文字保留，紧跟身份句），官方 Claude Code 透传只封占位、不改版本，没有占位就不改正文。第三方渠道和 API 密钥账号照旧删掉计费行 | 只读过代码 | #259，`crates/base/src/forward/adapt.rs`、`crates/base/src/forward/privacy.rs`、`crates/base/src/forward/zstd.rs`、`crates/proxy/src/lib.rs`，[sub2api 计费行](https://github.com/Wei-Shaw/sub2api/blob/e51c9e50b5376cb486a0b7123e5f1ec026d5c526/backend/internal/service/gateway_billing_header.go)与[计费块封签](https://github.com/Wei-Shaw/sub2api/blob/e51c9e50b5376cb486a0b7123e5f1ec026d5c526/backend/internal/service/gateway_billing_block.go)（LGPL-3.0，只参考算法和常量后独立重写）。sub2api#3358 记新版 CLI 已不发 cch，和 issue 里的抓包有出入；真实 2.1.358 是否校验未验证。用例 `tests/client_adaptation.rs` 没在本机跑过 |
| 官方上游请求头顺序 | `codex-fidelity` 开启且同协议发往 Anthropic 或 ChatGPT Codex 官方地址时，最后按客户端顺序重排 HTTP/1 请求头。Codex WebSocket 新连接的握手用独立的顺序，`OpenAI-Beta` 跨行保留其他值，`responses_websockets=2026-02-06` 恰好出现一次。`x-codex-exclude` 和 `x-codex-exclude-stream-fields` 仅在客户端显式提供时透传。回退 HTTP 仍用 HTTP 顺序。Codex 桌面头在两张顺序表里都紧跟 `user-agent`。表外字段和重复头的值按原相对顺序保留；第三方及跨协议请求沿用原组装顺序 | 源码核对，假上游断言见 `tests/client_adaptation.rs` | #191、#259，`crates/base/src/forward/outgoing.rs`，Claude Code 2.1.358 字段样本，codex-proxy-rs v3.71.0 `openai/src/transport/headers.rs` |
| Codex 客户端与版本门槛 | `[feature.codex-fidelity]` 的 `require_codex_client` 默认关，`min_codex_desktop_version` 和 `min_codex_cli_version` 默认空；可在“插件 → Codex 客户端能力 → 设置”或管理接口修改。OpenAI 兼容接口在网关密钥鉴权后、读取正文和升级连接前检查。使用完整 UA 产品名，忽略大小写。CLI 取 UA 中的 Core 版本，Desktop 优先取 `version` 头，缺失或与 UA 前缀的 Core 版本相同时改取 `(Codex Desktop; 应用版本)`。共享 App Server 的 TUI 可用 Core 版本；未声明应用版本的手机远控免版本门槛。要求 Codex 时，未识别客户端返回 403 `codex_client_required`。启用客户端对应下限时，版本缺失或不合法返回 400 `client_version_unavailable`，版本过低返回 400 `client_version_too_old`，报错指向“插件 → Codex 客户端能力 → 设置”，带 `client`、`current_version`、`min_version`。按严格 SemVer 比较，忽略构建元数据 | 源码核对，运行测试待验证 | #259 P1，[实现计划](docs/plans/259-codex-version-gate.md)，`src/server.rs`、`plugins/codex-fidelity/src/client.rs`、`tests/client_adaptation.rs` |
| Codex 客户端版本手动维护 | 管理员在 Codex 客户端能力插件中登记 `desktop_app_version`、`desktop_core_version` 和 `cli_version`。三项默认空，填写时须为完整 SemVer。App 和 Core 仅供本地核对。下次 Codex 登录账号模型目录刷新使用 CLI 版本作为 `client_version`，留空使用 `0.180.0`。入站最低版本门槛独立配置。客户端升级后由管理员更新登记值 | 源码核对，运行测试待验证 | #259，[维护步骤](docs/plans/259-versions.md)，`crates/base/src/accounts/catalog.rs` |
| 适配的标识来源 | 在出站隐私过滤之后补网关自己的值，由本机密钥和账号编号派生（HMAC）：同一账号同一会话稳定，换账号就换一组，重启不变，换库就不同。被隐私过滤删掉的客户端原值绝不搬运到其他字段；Codex 的会话种子只用过滤后保留的会话头或客户端密钥编号，`request_kind` 保留过滤剩下的协议字段。Claude 的会话号可以在客户端声明的会话编号上按账号再派生一层 | 只读过代码 | #191，`crates/base/src/forward/adapt.rs`、`crates/base/src/secrets.rs` derive，项目出站隐私规则 |
| Messages 客户端元数据 | 计费行仅在官方 Messages 登录渠道保留。其余目标在转换前移除计费行，保留同一段里的其他文字。非官方目标移除已识别的账户或设备型 `metadata.user_id`，网关仍用原会话选路。计费块整体移除时记录附带缓存断点的损失 | 只读过代码 | `forward/privacy.rs`，[Anthropic Metadata](https://github.com/anthropics/anthropic-sdk-typescript/blob/main/src/resources/messages/messages.ts) |
| 子任务缓存键 | Codex 登录渠道已有的自动补键使用合法的 `x-claude-code-agent-id`。仅有 Codex 轮次元数据中的线程编号时省略自动键。客户端显式传入的缓存键和会话选路保持原义 | 只读过代码 | `forward/scan.rs`、`channels/discover.rs` |
| 插件代发的账号地址 | 登录账号从界面和插件登记的可用协议中选择该账号支持的协议，使用转发共用的官方地址。API 密钥账号使用渠道探测的端点或渠道基础地址 | 只读过代码 | `plugins/task.rs`、`channels/discover.rs`、`accounts/oauth.rs` |
| 只有系统提示 | Messages 和 Gemini 只收到开头指令时拒绝转换 | 只读过代码 | lib.rs fit_input |
| 图片和文件 | 仅末条 user 直接上传且无法表达时拒绝。旧附件、助手图片和工具结果无法表达时，原位注明类型并记损失。Gemini 可接收助手图片，仅有 file_id 时不跨厂商读取 | 部分实测 | #154，lib.rs fit_media、responses.rs read_item。假上游验证旧文件和助手图片替换、末条 file_id 返回 400。工具结果附件只读代码 |
| 音视频 | Chat 和 Gemini 可传内嵌音频和视频。转 Chat 的内嵌音频只接受 WAV 或 MP3。Chat 不接收音频网址，Messages 和 Responses 不接收音视频。无法表达时按附件所在轮次处理。音频输出请求只支持同协议。 | 源码核对 | [Chat 输入音频](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/chat_completion_content_part_input_audio_param.py)、[Gemini 音频输入](https://ai.google.dev/gemini-api/docs/audio)，#154 假上游实测的范围是本轮 Chat 音频转 Messages 被拒 |
| 文件发给 Claude | PDF 保留。内嵌文本、JSON 和 XML 解码为 UTF-8，无法解码或不支持的类型按上传轮次处理 | 只读过代码 | #154，messages.rs decoded |
| 工具定义 | 函数工具四向互转。没有参数的工具补空的参数表 | 已实测（真实上游） | DeepSeek，251a238（带工具、无参数工具）；补空参数表另经 95c3bc8 假上游 |
| 严格工具到 Gemini | 校验方式写 VALIDATED | 已实测（假上游） | #144 |
| 只能在客户端执行的特殊工具 | apply_patch、shell、编辑器等换成普通函数，回复时变回原样 | 只读过代码 | custom_tools.rs |
| 只有原厂能执行的工具 | 默认去掉并记丢失，可改成换渠道。联网搜索另见下表 | 只读过代码 | lib.rs Context::hosted |
| MCP 工具名 | 拼接成一个名字。`functions` 组等于没分组，查重和拼名用同一套规则：Codex 切模型后同一个工具在 `tools` 和历史 `additional_tools` 各声明一次时只发一份，先声明的（顶层）留下，同 CLIProxyAPI、sub2api。不同工具拼出同名时回错误 | 断言见 consistency.rs 第 20 例；真实 Codex 0.180.0 复测见 #331 的 PR | #144、#331，names.rs、responses.rs |
| Chat 转 Responses 的工具名和调用编号 | 声明、指定工具和历史调用共用一次转换的别名表，避开已占用的合法名称，回复恢复原名。超过 64 个字符的调用编号在调用和结果中使用同一短编号 | 源码核对 | #259，names.rs、consistency.rs |
| Codex 原生 Responses 的思考档位 | 仅当所选账号目录的目标 slug 明确支持 low 且排除 none 时，顶层 reasoning 和 input 中 configuration_update 的显式 none 改为 low | 源码核对 | #259，proxy/src/lib.rs、forward/adapt.rs |
| Codex 原生 Responses 的历史项目 | 仅对普通角色的显式 message，在内容为完整文本、无 encrypted_content 且编号未被引用时省略 item_ 编号。保留工具、引用和多模态项目的编号 | 源码核对 | #259，forward/adapt.rs |
| Codex 历史搜索 | 完整请求有搜索历史且缺声明时补缓存搜索，禁用外网。普通请求补入 tools，显式 Lite 补入 additional_tools 的末尾 compaction_trigger 前。原无工具时禁用调用；已有搜索声明、声明畸形或无工具却显式要求调用时跳过修补 | 源码核对 | #259，forward/adapt.rs、tests/client_adaptation.rs |
| Chat 转换的服务档位 | 发往 Codex 时省略转换产生的 auto、default，保留显式 priority。转 Messages 给 Opus 4.6 实际写出 speed=fast 时保留原 beta，并在缺少时追加 fast-mode-2026-02-01 | 源码核对 | #259，messages.rs、proxy/src/lib.rs、forward/adapt.rs |
| 工具选择 | 必须用、指定某个、只许用几个都带过去；智谱见第 6 节 | 只读过代码 | chat.rs allowed |
| 历史里的调用和结果 | 顺序或配对不对时重排，缺结果的补一句说明 | 只读过代码 | pairs.rs（正常顺序的两轮经 DeepSeek，251a238 通过；重排和补缺没测） |
| 思考强度 | 优先用价表，其次用渠道档位，取最近的非关闭档。官方 Anthropic 的 Chat 请求转 Messages，中转站保留 Chat | 部分实测 | #159，lib.rs fit_effort、discover.rs prefixes。假上游验证 Haiku 4.5 改走 Messages；[官方 Chat 忽略 reasoning_effort](https://platform.claude.com/docs/en/api/openai-sdk) |
| 关掉思考 | 先看价表：档位里有 none 才写 none；没有开关、档位里也没有 none 的算关不掉。DeepSeek 有开关、档位里没有 none，它的 Responses 例外，仍写 none；其他未知型号不猜。无法关闭时降档或省略并记损失 | 部分实测，都在换成 models.dev 之前；换来源后没实测 | #159，models_dev.rs about（models.dev 的 `capabilities.reasoning`）、lib.rs fit_effort。换来源前用假上游验证 Gemini 预算 0 转 [DeepSeek Responses](https://api-docs.deepseek.com/api/create-response/) 为 none |
| MiniMax 关闭思考 | 转到 MiniMax-M3 的 Chat 或 Messages 时用 `thinking.type: disabled`，价表声明强制思考时记有损。M4、M4-Highspeed 和 M3.1-Flash 要求思考，省略关闭字段并记有损。 | 源码核对 | [MiniMax Chat](https://platform.minimax.io/docs/api-reference/text-openai-api#thinking-control)、[MiniMax Messages](https://platform.minimax.io/docs/api-reference/text-anthropic-api#thinking-control) |
| 输出上限 | Claude 手动思考不提高客户端上限。预算触顶时尽量给回答留 4096，思考至少 1024，上限 ≤1024 时关闭思考。压低或取消预算均记损失 | 部分实测 | #159，messages.rs write。Haiku 4.5 假上游验证未指定上限和 2000、1025、1024 三个边界值。[Claude 预算约束](https://platform.claude.com/docs/en/build-with-claude/extended-thinking) |
| 预算与档位 | 0 关闭，正预算依次按 ≤5000、≤15000、≤30000、更大转 low、medium、high、xhigh。反向 Claude 手动预算用 5000、15000、30000，Gemini 用 1024、8192、24576，更高档受上限约束 | 已实测（假上游） | #154，559b7eb 只测 5000、5001、15000、15001、30000、30001 到 Responses 的映射。其余只读代码。ir.rs Reasoning，AxonHub anthropic/thinking.go |
| 不要显示思考 | 传给 Gemini、Claude 上游，回给这两种客户端时滤掉思考文字 | 已实测（假上游） | #144，flow.rs Flow::thinking（假上游只核对了发给 Gemini 的内容） |
| 只要求显示思考 | 没写思考设置不开。只要求显示（Gemini `includeThoughts: true`、Responses 只有 `reasoning.summary`、Gemini 兼容写法 `include_thoughts: true`）或预算写负数时开着、强度由模型定：转 Claude 4.6 起写 adaptive 不带 `output_config.effort`，旧款给最低预算 1024、输出上限小于 5120 时不开并记丢失；转 Responses 只写 `summary: auto`；转 Gemini 只写 `includeThoughts`；转 Chat 不写强度。预算 0 照旧关，`includeThoughts: false` 只隐藏 | 本地回归用例通过，没打真实上游（运行 53281245433，conversion_is_consistent） | #325，ir.rs Reasoning::read、gemini.rs、responses.rs、chat.rs read，messages.rs write，consistency.rs 第 4 条。照 CLIProxyAPI `thinking/summary.go` enableClaudeThinkingForSummaryDoc、`claude_gemini_request.go` 的 -1 |
| 历史思考回传 | DeepSeek、Kimi、GLM、MiMo、MiniMax 要求把历史思考放回去，规则只写在 `crates/base/src/channels/reasoning.toml` 一处：先看渠道预设，没有再按型号名认，主程序每次尝试查一次交给转换插件。同协议 Chat 直通也过转换插件补 `reasoning_content`：原有的字面量保留（空串也算），`null` 换成空串，没有时照抄 `reasoning` 的文字；DeepSeek 每条助手消息都补，其余厂商只补带工具调用的回复。正文明确关掉思考（`reasoning_effort`、`reasoning.effort` 或字符串 `reasoning` 为 `none`，`thinking.type` 为 `disabled`，思考预算 0，`enable_thinking` 为 false）时不补。Chat、Messages 和 Responses 直通及跨协议共用一个策略：关闭回传、显式关闭思考或目标不需要时不恢复 carry 标记。需要回传时保留无签名明文，缺失则按同样规则补占位：Chat 和 Messages 补空的，Responses 见下一行，不用外厂密文。其他厂商的 Chat 直通正文原样发 | 已实测（真实上游）；直通补占位和关掉思考跳过只读过代码 | 251a238 只测 DeepSeek 两轮思考加工具结果。直通补占位见 #233，`chat.rs` reasoning_pad、`carry.rs` muted、`discover.rs` replay、`proxy.rs` outgoing_body，用例 consistency.rs 第 21 条 |
| 发给 Responses 的历史思考 | 直通和跨协议用同一个写法（`carry.rs` reasoning）。DeepSeek 只读 `content` 里的 `reasoning_text`，不认 `summary` 和密文，所以有明文（包括原来只在 `summary` 里的）就写进 `reasoning_text`，没有明文写一个空格，已经写对的原样留着，思考放在这一步的正文和调用前面。实际发往的地址是 `deepseek.com` 或它的子域名才算 DeepSeek 官方：密文一律去掉，只剩密文的记丢失。其他地址都算中转站，即使模型全是 DeepSeek；没有标记的密文可能是它自己的，那一条原样发。MiMo 也写 `reasoning_text`，只有带工具调用的回复缺了才补一个空格。Kimi、GLM、MiniMax 写 `summary_text`，缺失时写空的 `summary`。别的厂商照旧丢弃历史思考。直通遇到 `elaina:carry:` 时，仅在需要回传时去掉标记并保留文字，否则整条去掉 | 已实测（真实上游），只测了 DeepSeek 官方；其余四家和中转站只读过代码 | `responses.rs` write_message、`signature.rs` scrub 和 reasoning_item、`outgoing.rs` quirks，consistency.rs 第 21 条。DeepSeek 官方 `deepseek-flash` 直接实测，历史是提问、思考、工具调用、工具结果：`reasoning_text` 是真实文字或一个空格回 200；空串、空数组、只有 `summary`、只有密文、整条没有、空格放在正文后面都回 400。经网关把摘要加外来密文、只有外来密文、整条没有各发一次，改之前的 `dev` 全是 400，改之后（ffbf4448）全是 200；流式、Responses WebSocket 入站、Chat 转 Responses 也是 200。[DeepSeek 说明](https://api-docs.deepseek.com/guides/responses_api)。[Kimi](https://platform.kimi.ai/docs/api/responses.md) 文档两个字段都认，[MiniMax](https://platform.minimax.io/docs/api-reference/responses-create) 输入写 `summary_text`，[MiMo](https://mimo.mi.com/docs/api/chat/responses) 输入只列了 `reasoning_text`，没写缺了收什么，补空格没验证；GLM 没查到 |
| DeepSeek 历史缺思考块 | 转给它的 Claude 接口补空 thinking 块；Chat 接口补空 `reasoning_content`（`null` 换空串）；Responses 接口见上一行 | 已实测（真实上游）；Chat 补法只读过代码 | 经网关打过真实上游：Chat 客户端转它的 Claude 接口，网关补空块，200。补法只在转换插件里（`chat.rs` reasoning_pad、`signature.rs` scrub、`messages.rs` write），主程序不再另写一份 |
| 结构化输出 | JSON 模式和 JSON Schema 互转。发给 Responses 上游时补一句含 json 的提醒 | 已实测（真实上游） | DeepSeek，251a238（JSON 模式；JSON Schema 没测）；不写严格模式另经 95c3bc8 假上游 |
| 采样参数 | 型号不收时去掉并记丢失；Claude 的 temperature 超过 1 截到 1 | 只读过代码 | messages.rs sampling；chat.rs write_sampling |
| seed 和两个惩罚项 | 带到 Chat、Gemini 上游，其余记丢失 | 已实测（假上游） | #144（假上游只核对了 Gemini） |
| Logprobs 请求 | 同协议直通。Chat 和 Responses 的非流式转换把开关、`top_logprobs` 和 `include` 对应到目标格式，范围为 0 至 20。跨协议流式和涉及 Messages 或 Gemini 的 logprobs 请求拒绝。 | 源码核对 | [Chat 请求](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/completion_create_params.py)、[Responses 请求](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_create_params.py) |
| 历史助理拒答 | Chat 的 `refusal` 和 Responses 的拒答块双向保留。目标为 Chat 时合并多个拒答块并记有损。Messages 和 Gemini 无历史拒答字段，转换拒绝。 | 源码核对 | [Chat 助理消息](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/chat_completion_assistant_message_param.py)、[Responses 输入项](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_input_item_param.py) |
| 严格转换 | “插件 → 接口格式转换 → 设置 → 严格转换”（`strict`）默认关闭，允许省略已识别但无法保留的字段。开启后，请求写好后及 HTTP 完整回复交给客户端前，发现损失报告里的字段即返回带字段路径和开关位置的错误。 | 源码核对 | translate 的 convert_open 与 Turn::event |
| Gemini 兼容写法里的思考预算 | 读 extra_body.google.thinking_config | 已实测（假上游） | #144 |
| 工具编号和结果 | Gemini 按编号取结果，缺编号按同名先后取。转入 Gemini 按调用顺序发结果，不写历史 id。Claude 非法编号两端统一改写，带 64 位哈希 | 已实测（假上游） | #154，559b7eb 只测转入 Gemini 的同名调用逆序结果。27a37e7 另测 Gemini 同轮混用编号与名字，以及 a.b 和 a:b 改写后各自匹配。gemini.rs Calls、pairs.rs、signature.rs plain_id，[Vertex v1 声明](https://github.com/googleapis/googleapis/blob/master/google/cloud/aiplatform/v1/tool.proto) |
| GLM、豆包的用户标识 | 少于 6 个字符不发，超过 128 换成会话编号或哈希 | 只读过代码 | #154，chat.rs |
| 缓存编号和用户标识 | 分开写。超长时换成会话编号或哈希 | 已实测（假上游） | #144，chat.rs |
| 提示词规则 | `prompt-rules` 默认关闭。选路后按客户端正文匹配，命中的规则名记在详情。云渠道的请求及百炼、Mistral 的 Chat 改写沿用规则处理后的正文。受保护文本默认不改。已启用时，规则加载或执行失败停止转发，生成请求等待选路及规则裁决才交付响应头 | 只读过代码 | [配置与复杂度](docs/plans/114-p0-4-prompt-rules.md) |
| 缓存断点 | Claude 最多 4 个，含顶层。先清除身份改变、附件替换处的断点，再按上限裁剪。末条消息降级或改写时不加顶层断点 | 只读过代码 | #151、#154，lib.rs fit_input、cache_marks.rs trim |
| 自动缓存 | 非 Messages 转 Claude，cache_marks 和 auto_cache 默认开。带工具或已有回复、历史和顶层未标且断点不足 4 个时补顶层 ephemeral。明确报 400 拒绝自动字段时，同账号去掉重试一次，共用正文修复次数。带着付费搜索工具时也重试，这时上游还没开始回答 | 只读过代码 | #151，cache_marks.rs wants_auto、routing/rules.rs R48、forward/proxy.rs |
| 联网搜索的转换 | 跨协议仅转换本轮声明并允许的搜索。禁用工具、点名普通函数或从允许列表排除搜索时省略搜索。Responses 可以和普通函数并列声明。点名搜索，或要求必须用工具而只有搜索可用，算必须搜索，其余算可选。许可 `claude_search`（Messages）和 `paid_search`（Responses、Gemini）默认关闭。能力先看本渠道同前缀的配置和模型列表声明，没有就看价表，两处都没有时可选的不搜，必须的照发。请求类别为 `compaction` 时先去掉原生搜索，不加不可用提示，并清掉点名搜索的选择。系统提示词认出是 Pi 摘要的，再去掉普通函数工具、`tool_choice`、`parallel_tool_calls`、`max_tool_calls` 和 `include` 里的 `web_search_call.*`，因为 Pi 收到工具调用就报错，Responses 直通 Responses 也照此处理（直通只记丢失，不按严格转换拒绝）；其他客户端的普通函数工具不变。思考、输出格式、服务档位、日志概率和缓存断点都照普通生成转换、上报或拒绝。缺许可、能力被否或限制保留不了时，搜索和普通函数一起发的，去掉搜索，在系统提示词里告诉模型不能搜，请求照发；必须搜索的，或请求里只有搜索工具（可选的也算，去掉就没用了），按 R14 换候选，耗尽后返回原因（照 sub2api 只带搜索工具才算搜索请求的认法）。丢失路径为 `tools[].web_search (<原因码>)`。许可码为 `search_off_messages` 或 `search_off_native`，能力码为 `search_denied` 或 `search_denied:<source>`，限制码为 `search_limits`，提示词压缩码为 `compaction`；Pi 摘要去掉普通函数工具时另记 `tools[] (compaction)`，去掉的选择和并行开关按原字段名记。严格转换开着时，去掉字段按丢字段拒绝。Messages 的 `max_uses` 照发。上游限不了次数时（Responses 只有官方 API Key 能限，写成 `max_tool_calls`；Gemini 不能限）去掉上限照常搜索，记丢失 `tools[].max_uses`，不再因为带了上限就去掉搜索（sub2api、AxonHub、CLIProxyAPI、new-api、magpie 都丢掉上限照搜）。网关不限搜索次数，可能多花钱；搜索仍要手动打开许可。能力证据里渠道手动写的盖过模型列表的声明，渠道页可逐个模型改。 | 插件测试（consistency 第 20 条）。同样的代码在 PR #312 上做过真实备用（5feacb79，运行 53176829941）：Pi 格式摘要请求在 Opus 429 后换 DeepSeek 直通 Responses，200 且摘要完整，出站无工具和搜索。Pi 客户端本体未测。去掉次数上限：插件测试（第 20 条），真实 Claude Code 接中转站未测。只有搜索时换候选：插件测试（第 20 条），真实 Claude Code 接 DeepSeek 未测 | [#205](https://github.com/silverwolf-x/elainahub/issues/205)、[#326](https://github.com/silverwolf-x/elainahub/issues/326)、[#327](https://github.com/silverwolf-x/elainahub/issues/327)、[#311](https://github.com/silverwolf-x/elainahub/issues/311)、[渠道配置](docs/architecture.md#12-协议转换)、[Messages 模型搜索能力](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/server_tools_capability.py) |
| 原生上下文压缩策略 | 同协议原样保留。跨协议时，Claude Messages 的 `context_management.edits[].type` 为 `compact_*` 时返回与顶层 `compaction` 相同的错误；Responses 的 `context_management` 非空时返回与 `compaction_trigger` 相同的错误。Messages 的其他编辑项只记丢失，请求照发。Claude 的 `compaction` 块带明文摘要，跨协议时取最后一个有摘要的块，换成一条用户消息（开头同网关摘要），丢掉它之前的历史，只有 `signature` 记丢失；`content` 为 null 的没压成，旧历史照发。Responses 的密文压缩项不跨协议恢复；网关自己写的摘要见“网关摘要与跨协议压缩”。 | 拒绝策略：源码核对，插件测试（consistency 第 15 条）；压缩块续接：对照官方文档，插件用例随 #311 的修复加入，真实上游未测 | #311、[按需压缩](https://platform.claude.com/docs/en/build-with-claude/compaction-on-demand)、[阈值压缩](https://platform.claude.com/docs/en/build-with-claude/compaction-threshold)、messages.rs、responses.rs |
| 历史里的图片链接 | 只在 Messages 输入转协议时认助手独立文字块里的同源授权名。按客户端隔离，Gemini 只恢复同渠道、协议、厂商、型号的签名；Chat/Responses 把图补进下一条用户消息。每个名字最多展开一次，按 32 MiB 与请求上限剩余量较小者在加载前限制，已失效或超预算改为占位文字 | 只读过代码 | #152，images.rs |

## 3. 回复怎么转

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 文字 | 四向互转；上游把思考写在正文 think 标签里时拆出来 | 已实测（真实上游） | DeepSeek，251a238（think 标签拆分没测） |
| 思考和签名 | Claude、GPT 的签名打标记带给客户端。Responses 为交错到达的每项思考保存独立的摘要和签名 | 部分实测 | #144 验证原有顺序。本次按输出项收尾的行为为源码核对。responses.rs thought、sealed_off |
| 伪造思考签名 | 上游没给签名时，写给 Messages 客户端的思考块补 `elaina:forged:<48 位 Base64>`，由流种子和序号确定性算出（不用随机数），只在 `signature` 和 `fake_signature` 都开时补；`fake_signature` 默认开，在“插件 → 接口格式转换 → 设置”里改。读回来当没签名：同协议直通保留文字去掉签名，要回传历史思考的厂商照没签名放回文字，绝不把伪造值发给真实厂商；Responses 客户端不补 | 只读过代码 | #259，`plugins/translate/src/signature.rs`、`plugins/translate/src/flow.rs`、`plugins/translate/plugin.toml`，[AxonHub 随机签名](https://github.com/looplj/axonhub/blob/2096d872ab9ffacb235f38f55bd6feaa490e75f8/llm/transformer/anthropic/inbound_stream.go)（Apache-2.0，重写：加标记、可复现）。用例 `plugins/translate/tests/consistency.rs` 第 23 条没在本机跑过 |
| Gemini 签名 | 思考、正文、图片、调用的签名分开。Chat 用 extra_content，Messages 和 Responses 用带来源及调用编号的标记。Chat 目标预设为 gemini 或型号名含 gemini 时回放调用签名，未标厂商不回放 reasoning_details | 部分实测 | #154，flow.rs signed_call、signature.rs bind。假上游核对同名调用、分段正文和无厂商 gemini-3-pro 的 Chat 回放。目标没有承载字段时有损 |
| 工具调用 | 名字或参数晚到时扣住再发；参数只在结束事件里时也能取到 | 已实测（真实上游） | DeepSeek，251a238（带工具两轮）；名字和参数晚到另经假上游，#144 |
| Responses 流式工具参数 | 按调用保存已收到的增量，结束快照逐字节核对前缀，只补缺少的尾部。错配、未完成的调用和参数累计超过 1 MiB 时终止转换 | 源码核对 | responses.rs Upstream，沿用 [new-api 的前缀校验](https://github.com/QuantumNous/new-api/blob/06d1b71/relaykit/relayconvert/internal/oai_responses/to_claude_messages_stream_resp.go) 并将错配显式报错。#183 |
| Claude Code 的 Read 工具 | 去掉 GPT 填的空 pages | 已实测（假上游） | #144，flow.rs without_empty_pages |
| 图片 | Chat 客户端放在 images，Responses 放 image_generation_call，Gemini 放 inlineData | 已实测（假上游） | #144，flow.rs Flow::image |
| 完整回复的图片 | Responses 的 PNG、JPEG、WebP 结果转成有类型的内嵌图。Gemini 的内嵌图可转 Chat 和 Responses，Gemini 的 HTTP(S) 图片网址可转 Chat。目标放不下图片、原厂图片任务失败或缺少结果时返回错误。 | 源码核对 | [Responses 图片项](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_output_item.py)、[Gemini Part](https://ai.google.dev/api/caching#Part) |
| 图片给 Claude、Codex 客户端 | Messages 输出链接，Codex Responses 保留原图并附链接；不给绝对路径。随机授权名含 224 位随机数，图、来源和签名同记录写入和清理。`[storage] image_days` 和 `image_max_mb` 默认 0（不限），可在存储页改保留时间、容量和外部地址，单项删除失败继续清理 | 静态核对，待运行 consistency 第 12 条 | [Messages 输出块](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/content_block.py)、[Claude 收图草稿 #152](https://github.com/silverwolf-x/elainahub/pull/152)、#183，`crates/base/src/images.rs`、`plugins/translate/src/flow.rs` Links |
| 网址引用 | Responses 和 Messages 按正文块保存，Chat 和 Gemini 使用协议级列表。混合路由下，只有字符串以 `elaina:`、`srvtoolu_elaina:`、`ws_elaina:` 开头（`sdk/src/lib.rs` mark）才进入清洗，正文只是提到的照旧直通。开头的 Unicode 转义先解开再判断，只转义部分字母的也认，签名字段和整篇搜索同一套判断，客户端原文在收正文那一遍里就判断好，改过的正文才再搜一遍，未知厂商保留原生 Claude 搜索密文 | 部分实测 | #154 559b7eb 验证同网址跨块独立标题，#153 7d5cbd4 验证四种客户端单块引用。直通策略变更见 PR。flow.rs、signature.rs |
| Messages 联网搜索结果转 Responses | 流式和完整回复按工具调用编号配对。同一调用只交付一次，网址按收到顺序去重。工具错误转 `failed`，只有调用却没有结果在普通结束时转 `incomplete`、`pause_turn` 时转 `in_progress`。原厂错误码写进转换丢失记录，来源写进 `web_search_call.action.sources`。已经返回的搜索换成带状态和来源的历史文字。下一轮转 Messages 时，没有结果的搜索（`incomplete`、`in_progress`、`searching`）不写进历史并记丢失 `input[].web_search_call`，`failed` 和已完成的保留文字；别的目标协议仍都写文字。 | 部分实测：真实 Opus 5.6 上，历史以没有结果的搜索结尾，改前（729edb7b）回预填 400，改后（f42c9068）200。其余源码核对 | [#205](https://github.com/silverwolf-x/elainahub/issues/205)、[Messages 工具错误与暂停](https://platform.claude.com/docs/en/agents-and-tools/tool-use/web-search-tool)、[Responses 搜索结果](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_function_web_search.py) |
| Messages 暂停搜索 | `pause_turn` 是合法暂停，不算停止原因损失。没有结果的搜索保留 `in_progress`；写回 Responses 时，末态 `status` 为 `completed`、`end_turn` 为 `false`，输出项仍是 `in_progress`，不记 `response.server_tool_use.result` 丢失。Messages 客户端收到原来的 `pause_turn`。转 Chat、Gemini 或 AI SDK 仍写成普通结束，并记 `response.stop_reason.pause_turn` 损失，客户端不能自动续写。 | 插件测试（consistency 第 12 条），真实上游未测 | #311，messages.rs、responses.rs、search.rs |
| 其他内置工具的历史 | 跨协议时写成 assistant 文字，含工具名、输入、结果或错误：Responses 的 `code_interpreter_call`、`file_search_call`、`mcp_call`，Messages 的 `server_tool_use`、`mcp_tool_use`、`mcp_tool_result` 和代码执行、网页抓取、工具搜索结果块。只取可读字段，图片、文件、base64、密文不带，也不单独记丢失。网关不执行这些工具，不写成 `tool_use`。超长结果不截断（参考项目没有可照的共识）：AxonHub 和 CLIProxyAPI 丢掉这些项，magpie 视为上游自己跑过的工具。Responses 项状态是 `in_progress`、`searching`、`interpreting`、`calling`、`incomplete`（`mcp_call` 没写状态又没有输出和错误也算）时，转 Messages 去掉并按项目类型记丢失，别的目标保留文字。Messages 输入只会转到别的协议，调用和结果不配对判断。`mcp_approval_request`、`mcp_list_tools` 照旧记丢失，同协议直通不动 | 本地回归用例，没打真实上游 | [#292](https://github.com/silverwolf-x/elainahub/issues/292)，`plugins/translate/src/hosted.rs` |
| 转 Messages 时的预填 | 跨协议转 Messages 时不改同一条 assistant 里的次序，正文可以排在 `tool_use` 后面。型号是 Claude 4.6 及以上（认不出版本的按最新算）时去掉末尾的助手消息并记丢失 `prefill`，去掉后没有消息的不去。收预填的型号，末尾助手消息以思考块结尾时去掉那些思考块并记丢失（“上游不收以思考块结尾的 assistant”只参考了 CLIProxyAPI，没验证）。不补假用户消息，不加报错重试，Messages 直通不动 | 部分实测：真实 Opus 5.6 上，以助手文字结尾改前（729edb7b）回预填 400，改后（f42c9068）200。`tool_use` 后面跟文字、再接工具结果回 200，带思考块、声明服务端搜索工具、两样都带、流式加输出上限 128000 各测过一次。#292 记录里同样结尾的 400 没有复现，原因未知。历史中间只剩思考块的助手消息回 200。以思考块结尾和收预填的旧型号没测 | [#292](https://github.com/silverwolf-x/elainahub/issues/292)，lib.rs fit_claude，[官方的预填范围](https://platform.claude.com/docs/en/build-with-claude/working-with-messages#putting-words-in-claudes-mouth)。做法参考 CLIProxyAPI |
| 联网搜索结果转 Gemini | 响应里的服务端搜索调用和结果按编号队列或最近未回填轮次配对。每轮保留查询和 `completed` / `in_progress`，来源只给第一轮；`groundingSupports` 有内容时只引用其中的 `groundingChunkIndices`，文字区间有值时记 `response.groundingMetadata.groundingSupports[].segment` 损失；没有 supports 时保留全部 `groundingChunks`。Gemini 历史里的搜索调用和结果转成可读文字，不回传建议 HTML 和内部编号。 | 插件测试（consistency 第 12 条），真实上游未测 | #311，gemini.rs、search.rs |
| Responses 流式正文去重 | 按输出项与正文块编号核对结束快照，只补缺少的尾部及引用。完整正文只随末帧到达时照常输出。缺编号时沿用最近的 added 位置。末帧的联网搜索调用也算有效输出 | 部分实测 | #153 验证原有去重。快照补齐和末帧搜索项判定为源码核对。responses.rs Upstream::event、forward/tap.rs output_filled |
| Chat 尾块 | 停止原因和用量同时到也继续读到 [DONE] 或正常流结束，保留迟到内容。无停止原因但有独立用量尾块、有效输出且参数未截断时允许正常结束 | 已实测（假上游） | #154，559b7eb 只测停止原因和用量同到后仍收到迟到正文。其余只读代码。lib.rs、chat.rs settled。上游不结束时仍依赖超时 |
| Responses 客户端收到空回复 | 普通非流式空回复给一条空消息。内容过滤且没有输出时保留空输出列表 | 源码核对 | #154，responses.rs answer |
| 结束原因 | 停止、超长、用工具、停止序列、拒答分别对应 | 只读过代码 | 各协议的 stop_of、stop_text |
| Responses 回程快照 | 创建、进行中和终态快照保留请求中的 `tools`、`tool_choice` 和 `parallel_tool_calls`；未指定时分别为 `[]`、`"auto"`、`true`。Messages 流式拒答的 `delta.stop_details.explanation` 写入独立的 refusal 增量、完成事件、内容块及 `incomplete` 终态，原因是 `content_filter`。 | 源码核对；网关定向回归见 `tests/flow.rs` | — |
| 完整回复的拒答 | 同协议保真。Chat 与 Responses 保留独立拒答，普通模型拒答可以正常结束，内容过滤仍保留过滤状态。Messages 用 `stop_reason: refusal` 和 `stop_details.explanation`，Gemini 候选用 `finishReason: SAFETY` 和 `finishMessage`。目标只有单个说明字段时合并拒答块，原厂分类及不同停止原因的归一化有损。坏的 OpenAI 拒答字段报错。 | 源码核对 | [Chat 字段](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/chat_completion_message.py)、[Responses 字段](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_output_refusal.py)、[Messages 字段](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/refusal_stop_details.py)、[Gemini 字段](https://ai.google.dev/api/generate-content) |
| 完整回复的 logprobs | Chat 与 Responses 保留文本 token、字节、概率和候选顺序。Responses 转 Chat 按正文顺序拼接各块。正文缺少已请求的分数、Responses 所需的字节缺失、拒答 token 分数和目标无法表达的概率结构均报错。 | 源码核对 | [Chat token 字段](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/chat_completion_token_logprob.py)、[Responses token 字段](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_output_text.py) |
| 完整回复的音频 | 同协议保留原厂音频字段。Chat 的音频对象和 Gemini 的内嵌音频跨协议时拒绝，目标协议无法完整表示各自的音频格式和转写字段。 | 源码核对 | [Chat 音频对象](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/chat_completion_audio.py)、[Gemini Part](https://ai.google.dev/api/caching#Part) |
| 用量 | 输入、输出、缓存读写、思考 Token 互转 | 只读过代码 | 各协议的 usage_of、write_usage |
| 完整回复的分类用量 | Chat 与 Gemini 保留目标能表示的输入和输出文本、图片、音频分类。缺省分类省略，显式 0 保留，已知分类和超过原厂总量时拒绝。Chat 输出图片、Gemini 的缓存与工具提示词细分，以及目标为 Responses 或 Messages 的多模态分类记有损。 | 源码核对 | [Chat 细分字段](https://github.com/openai/openai-python/blob/main/src/openai/types/completion_usage.py)、[Gemini UsageMetadata](https://ai.google.dev/api/generate-content#UsageMetadata) |
| 费用统计 | Chat、Messages、Responses、Gemini generateContent 分开保留流式累计用量和停止原因，重复快照不累加。generateContent 两者任一先到都能确认完整用量 | 已实测（假上游） | #148、#158，crates/base/src/forward/tap.rs Watch::see、crates/base/src/store/parse.rs Found::merge、plugins/cost/src/lib.rs record。四协议直通均记为输入 1000、输出 50，未测真实扣费 |
| Gemini Interactions 用量与费用 | 创建读取顶层 `usage` 或 `interaction.completed` 的 `interaction.usage`。`interaction.status_update`、`step.stop` 和 `step.delta.metadata.total_usage` 只保留最新累计值，单步 `step_usage` 不入账。终态带计价字段即完整，只有累计值或断流且已读到用量则记部分，缺用量按“缺用量估算”行处理。单独的 `interaction.cancelled` 读取顶层用量。输入为 `max(0, total_input_tokens − total_cached_tokens + total_tool_use_tokens)`，缓存读为 `total_cached_tokens`，输出为 `total_output_tokens + total_thought_tokens`，推理为 `total_thought_tokens`。输入含缓存、输出与思考分列由官方说明及样例推断，工具提示词独立于输入的证据较弱，沿用 generateContent 将其归入输入的计费口径。 | 源码核对 | [Interactions API](https://aistudio.google.com/api-reference/interactions-api)、[Streaming](https://aistudio.google.com/docs/streaming)、[Long Decode](https://aistudio.google.com/docs/long-decode)，crates/proxy/src/session/jobs.rs、crates/base/src/store/parse.rs |
| 尝试计费 | 确认未发送或上游明确拒绝且无内容、无用量时免计。选路排队时尚未发起的尝试不计费。WebSocket 握手后开始写入本轮请求时才可能计费。响应头前取消时，已发出或发送状态不明且缺用量，费用记为未知。收到 2xx 后中断、缺用量且没收到内容也记为未知，收到内容的按下一行估。文本生成见过内容且最终用量全零时视为缺失。Responses 的完整结束事件覆盖临时用量，空或无法识别的最终用量记为缺失。SSE 和 WebSocket 在转换前按内容记首字，排队保活和暂存到上限都不算 | 部分实测（假上游） | #208，sdk/src/lib.rs billed、store/parse.rs billable_tries、store/cost.rs bill、forward/relay.rs Log::observe、tests/flow.rs failover_stream_usage_and_restart。内部生成探测按正文和流内错误判失败，见 store/ledger.rs note、channels/discover.rs ask。#216，aa75974，failover_stream_usage_and_restart 两遍通过，覆盖提前回应后断流换号、前导后停滞、断开那次费用未知 |
| 搜索标签 | 只认回复里发生的搜索：Responses `output_item.done` 或 `output` 里已完成（`status` 是 completed 或没写）的 `web_search_call`（`action.type` 是 search 或没写），Messages 内容是结果列表的 `web_search_tool_result`（`pause_turn` 时挂起没执行的 `server_tool_use` 和出错的搜索不算，和 Claude 计费次数一致）和 `usage.server_tool_use`（报了大于 0 的次数就以它为准，不和结果块相加），Chat 的 `url_citation`，Gemini 非空的 `webSearchQueries`。流式回复边收边按编号去重计数，不占给用量留的 8 个事件；非流式不超过 256 KiB 的由写线程从正文里数，超过的正文要截断保存，由转发线程趁整段还在时数完（#324：20 次搜索的 Messages 回复约 400 KiB，原来记成空） | 部分实测。真实上游：Responses 流式搜两次记 2 次，只带工具没搜不标，用量和上游一致；Messages 官方 Claude 非流式 5 次（111 KB）和 12 次（246 KB）都记对，超过 256 KiB 的修复见 #324 的 PR。其余格式用假上游 | #308，forward/tap.rs Searches、store/parse.rs attempt。判定和搜索工具类型只写在 `sdk/src/lib.rs` search，转换插件转写搜索状态用同一份 |
| 缺用量估算 | 所有上游同一条规则。上游用量完整就原样用；不全但收到内容就估，字节数除以 4 向上取整，记为部分（`partial`），单条金额前加“≈”；没收到内容且没有用量显示“–”。只估按 Token 计费且可能计费的尝试。上游报过的不改小：输出取已报值和估值中较大的；输入或缓存读写报过就不估输入。没报时按请求里字符串的原文字节估输入，同会话、同上游模型上一条用量完整请求的输入作为缓存读上限。输出只数文字、思考和工具参数。图片、文件、base64 不计（请求里认 `data:` 开头和超过 1 KiB 的纯 base64 串）。后台 Interactions 任务和按次计费的搜索不估。写不过来、折叠进小时汇总的不估。估算值计入合计，合计不加标记；估算的不算输出速率；旧记录不补。客户端断开仍立刻关上游，上游若继续跑完并扣费，估算会偏低 | 部分实测。假数据：Chat 流式和非流式、Messages 断流、同会话缓存、图片不计（tests/cost.rs cost_of_every_protocol_matches_hand_arithmetic）。真实上游：Chat 流式取消 1 条，和手算一致。Responses、Gemini 只读过代码 | `crates/base/src/store/writer.rs` estimate、`store/parse.rs` attempt、`store/mod.rs` rate、fold、`forward/scan.rs` measure、`forward/tap.rs` body_bytes、`ui/src/pages/requests/Cost.tsx` |

## 4. 流式

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 事件顺序 | 按客户端格式重新发事件，内容块一个接一个，不交错 | 已实测（假上游） | flow.rs Flow；#144 |
| 保活 | 可提前回应的 SSE 请求用同一个转发任务等响应。从请求到达默认满 60 秒先发 200 和保活，随后默认每隔 30 秒发一次。上游已发出前导事件时也可提前回应。转换流交付内容后仍可保活。Messages 用 ping，Codex 用 keepalive，Gemini 用空行（两个换行），其他客户端在流开头用 SSE 注释 | 部分实测（假上游）。Gemini 的空行用官方 JS 库 `@google/genai` 1.30.0 和 3.12.0 收过假服务的流，没用真实的 Gemini CLI 和 Antigravity CLI 测过 | #296，#190，forward/proxy.rs forward、server.rs Body::Waiting、forward/relay.rs ping、tests/flow.rs failover_stream_usage_and_restart。#216，aa75974，failover_stream_usage_and_restart 两遍通过，覆盖提前回应后断流换号、前导后停滞、断开那次费用未知 |
| 提前回应后的响应 | 上游晚到的响应头用于判定和记录。压缩的流边解边发，网关不会解的编码按流内错误收尾 | 只读过代码 | #190，forward/proxy.rs receive、deliver，forward/encoding.rs |
| 请求编号 | 有请求记录的推理回复都带 `x-elaina-request-id`，值是请求页那条记录的编号。网关自己写的错误文字（含流内错误）在最后加 `(request id: 编号)`，前面的字不变。上游的错误原文直通时不改正文，换成客户端协议重写的才加。没有请求记录的不给编号：密钥不对、来源不许、地址不认识、没有渠道提供的模型、模型列表。Responses 的 WebSocket 握手也没有记录，连接里每一轮各有编号，只写在网关自己的错误里。客户端原样重发后，链上任一编号都搜到列表里并成的那一行，合计按整条链的原始请求算。编号不发给上游，上游回的同名头会被换掉 | 部分实测（假上游） | #297，0ec28901，测过提前回应的 200 和流内错误，其余只读过代码。写法同 new-api，server.rs infer、reply.rs numbered、proxy/src/lib.rs refused、forward/relay.rs interrupt、proxy/src/responses.rs，tests/flow.rs failover_stream_usage_and_restart。旧编号搜索见 store/query.rs words，tests/flow.rs responses_inbound_websocket |
| 没有渠道提供模型，或上游回 404 | Chat、Responses、Messages 客户端收到 404。没有渠道提供的，Chat、Responses 的 `error.code` 是 `model_not_found`，不留请求记录，登录账号冷却或停用、渠道还在检测时也一样；模型被用户关掉或渠道全关着的不带这个 code，照常记录。列模型和放行是同一个判断：渠道列出的名字、别名、自定义模型，以及没写列表的纯登录渠道认的官方名；带 API 密钥的渠道列表为空时不猜。Gemini 格式收到 400 `INVALID_ARGUMENT`，状态行和正文一致，模型被关掉或渠道全关着时也一样；上游的 404 直通时也重写成网关的 Gemini 错误，保留上游的说明文字，末尾加请求编号。请求记录里请求写 400，那次尝试仍写上游的 404，冷却规则照旧按 404 判。Interactions 接口不走普通转发，它的上游 404 不改。Gemini CLI 交互模式的工具模型收到 404 会清零重试计数、不加延时地重发同一个模型，收到 400 立即停。R40 的冷却挡不住：只剩这个账号时，推算的冷却会被越过；R43 本来就不冷却 | 已实测（真实 Gemini CLI 0.74.1 生成会话摘要，上游是假的，上限 300 次或 10 秒）。改前没有渠道、直通和转 Chat 都在 0.5 到 1.5 秒内发满 300 次，有渠道时每次都打到上游；改后（运行 53307716802）都只发 1 次。上游正文提到模型和没提到模型各测一遍。流式和 Interactions 没测 | #365，routing/route.rs find，crates/proxy/src/lib.rs reject_missing_model（实测见 #365 的 PR）。#346，crates/proxy/src/lib.rs shown_status。[gemini-cli v0.74.1 retry.ts](https://github.com/google-gemini/gemini-cli/blob/v0.74.1/packages/core/src/utils/retry.ts#L446-L456)。没有渠道时 AxonHub 同样回 400：[inbound.go](https://github.com/looplj/axonhub/blob/2858f1cc1a4e47751f091308af9e6de60374f1dc/llm/transformer/gemini/inbound.go#L165-L176) |
| 上游压缩回复 | 向上游要客户端要的和网关会解的编码（zstd、gzip、deflate）的交集，没有就要 identity。流式、非流式和失败回复都解开后再判断、记用量和转发，客户端收到明文。断开或损坏按断流处理并写明原因 | 部分实测 | #226，假上游测过四协议中的 Chat、Responses、Messages 直通和互转，流式与非流式，zstd、gzip、deflate 及叠加，内容、用量、费用、错误判断与不压缩一致。真实中转只在非流式回过 zstd，官方接口未测。zstd 由 forward/zstd.rs 解，2026-12-31 换成自己写的。0c21dd22 用真实中转测过非流式，四种格式各一次，用量和费用核对通过（#254）。流式时中转没有压缩，只用官方 zstd 压好的样本测过。forward/encoding.rs，forward/relay.rs Log::decode，tests/flow.rs failover_stream_usage_and_restart |
| 流超时 | 响应头默认 600 秒。头到达后，内容前无字节默认 300 秒，首个有效内容有自请求到达起 600 秒的绝对期限，重试沿用该期限。内容后渠道段间默认 180 秒。前导不限事件个数，达到 8 MiB 且仍无内容时结束当次尝试，并写明事件数、字节数和最后一个事件的类型。提前回 200 后耗尽重试时，Responses 用 response.failed 收尾 | 部分实测（假上游） | #190、#208，forward/proxy.rs first_deadline、hold、give_up，forward/tap.rs Tap::gate，forward/relay.rs cut_event、Relay::wait，tests/flow.rs failover_stream_usage_and_restart。#216，aa75974，failover_stream_usage_and_restart 两遍通过，覆盖提前回应后断流换号、前导后停滞、断开那次费用未知 |
| 请求首字和总用时 | 从网关收到请求算起，以交给客户端为准，含选路、排队、重试和转换。首字是转换后首个有效内容（非空文字、思考、工具参数、媒体，或带名称和调用标识的工具调用，参数可以是空的）交给下游连接的时刻，首段正文另记。空块、角色、保活、纯用量、结束事件和转换时丢掉的内容不算。非流式和没有输出的没有首字。总用时到交出最后一段响应为止，失败和取消到网关发现的时刻，含客户端收得慢的等待，不含结束事件之后等上游关流、清理和落盘。上游走 WebSocket 时相同。Realtime 一条连接只记一条，没有首字。额度窗口仍按上游说完的时刻归档，不跟着交付时间走。Interactions 看 `step.delta` 和 `step.start` 里有没有内容，签名、引用标注和客户端自己的输入不算。平均值只算成功且有数据的请求，渠道和账号的平均用上游首字 | 本 PR 只读过代码 | [口径和取舍](docs/plans/gateway-request-timing.md)，[Interactions OpenAPI](https://ai.google.dev/api/interactions.openapi.json) StepStart、StepDelta，forward/relay.rs Answer::next、Log::delivered、Log::closed，forward/tap.rs Tap::outgoing，store/writer.rs hour_of、request_timing、usage_upstream_hourly，tests/flow.rs failover_stream_usage_and_restart，tests/cost.rs cost_of_every_protocol_matches_hand_arithmetic |
| 上游首字和输出速率 | 转换前只对已识别的文字、推理、工具参数和媒体输出计时，按次记在尝试上。逐次记录发送、首字节、首内容、首文字、末输出、终止和清理。没有参数的工具调用不算上游首字。输出速率 = 最后一次尝试的输出（含推理）÷ 这次尝试从发给上游到上游说完的时间，流式和非流式都算；只算成功且用量完整的生成和压缩请求（估算的不算），输出和用时都要大于 0。没有结束原因的 Gemini 尝试不算：后台 Interactions 的创建请求很快返回、用量后来才补（补账时清空结束原因）。合计是 Σ输出 ÷ Σ用时。上游不报推理用量又藏着推理时偏低，输出很短时也偏低 | 查询和 7→8 搬迁的 SQL 只在合成 SQLite 库上跑过，没有对真实上游测过 | #192、#279，forward/tap.rs Watch::see，forward/relay.rs Log，store/mod.rs rate，store/query.rs rated_join，store/writer.rs usage_rate_hourly、migrate |
| 中途断流 | Messages 需要 `message_stop`，Responses 需要协议终止事件。终止事件必须包含完整的 JSON 对象。首条终止或错误事件截住后续输出。直通流的末帧只有空行缺失时补齐空行。缺少有效终止事件时发客户端格式的错误，保留已收到的用量。已转发上游错误时按原错误记为未完成 | 部分实测 | 压测 911717f 验证原有直通与转换断流。终止事件、补空行和错误优先级为源码核对。forward/tap.rs、forward/relay.rs |
| SSE 缓冲上限 | 单事件数据最多 8 MiB。合成完整回复、收集压缩结果以及跨协议转换各限 32 MiB。超限报错，直通和转换共用 SSE 分帧 | 源码核对 | forward/tap.rs、forward/relay.rs、forward/proxy.rs、translate/src/lib.rs |
| 上游头的传输记录 | 拟发送头独立记录。有 HTTP 响应才确认 HTTP 请求头已发送。WS 有握手响应才记录握手两端的头。复用只发帧时显示本轮无握手。流内事件和提前回包各自显示 | 只读过代码 | `forward/proxy.rs`、`forward/ws.rs`、`store/query.rs` |
| Responses 功能响应头 | 同协议回传上游的模型表标识、轮次状态及安全缓冲声明。提前回包时记录随后收到的上游头，客户端响应头已在此前提交 | 只读过代码 | `forward/proxy.rs`、`forward/outgoing.rs` |
| 账号隔离 | 客户端 Cookie 从不发给上游。Codex 轮次状态只回给签发它的出站身份，来源未知时删除。同一请求内换号时清除轮次状态和客户端工作区头。客户端特征适配（默认关闭）的新标识在隐私过滤后按账号派生，换号换一组，不搬运被删的客户端原值。规则由网关执行 | 双账号假上游用例见 tests/flow.rs，真实账号未测 | #193、#191，`src/server.rs`、`crates/proxy/src/lib.rs`、`crates/base/src/forward/outgoing.rs`、`crates/base/src/forward/adapt.rs`、`crates/base/src/routing/sticky.rs`、`tests/flow.rs` |
| 客户端中途断开 | 同时关掉到上游的连接 | 已实测（假上游） | 压测 911717f |
| 客户端读得慢 | 慢的流不拖住别的流 | 已实测（假上游） | 压测 911717f（20 条慢读） |
| Chat 工具参数截断 | 未报停止原因且参数结构未闭合时按断流报错。明确报 length 时保留截断状态，Responses 的 local_shell 用空命令 | 只读过代码 | #154，flow.rs finish、custom_tools.rs payload |
| 上游走 WebSocket | 发送仍按 1 MiB 分片。按 RFC 7692 协商 `permessage-deflate`，整条消息解压并检查 UTF-8 后再交给 SSE。单消息压缩前后各限 8 MiB | 部分实测 | #147 验证原有发送分片。本次接收、解压及超限路径为源码核对。forward/ws.rs |
| Responses 上游握手与连接复用 | Responses WebSocket 插件及 `upstream_compression` 默认开启。任一关闭即省略压缩声明并拒绝服务器选用扩展。升级须返回 101、有效的 Upgrade 和 Connection、唯一且匹配的 Accept，且不能选用子协议。复用键同时纳入有效压缩开关、出站 `version`、`originator` 和只在握手时生效的 `x-codex-exclude`、`x-codex-exclude-stream-fields`，任一变化另开连接（学 codex-proxy-rs v3.71.0 `CodexWebSocketPoolKey`）。密钥可选择手工登记的协议版本，全局默认 `off`，版本历史默认空。全量与增量首字段均为 `type: response.create` | 已实测：本地 ws 8.23 上游（压缩、`server_max_window_bits=10`、40 KB 压缩回复）验证复用、换密钥或会话隔离、切版本与压缩后重建；排除头复用见 #283 | `crates/base/src/forward/ws.rs`、`crates/proxy/src/lib.rs`、`tests/client_adaptation.rs`、`tests/flow.rs` |
| WebSocket 只发新增内容 | Codex 按账号、凭据、会话和线程区分连接。同一连接的参数和历史前缀吻合时只发 `previous_response_id` 和新增 `input`。自动续接的首条消息明确回 `previous_response_not_found` 时可用原完整历史再发一次 | 部分实测 | #150 验证自动续接。#193 按线程区分连接只做源码核对。forward/proxy.rs socket、forward/ws.rs |
| Responses 引用 | 仅原生 `/responses` 的已完成回复登记响应 ID 和文件引用。流式以 `response.completed` 为完成证据，非流式要求 `status: completed`。`incomplete` 不登记。登记失败写日志，回复照常交付。绑定使用原下游密钥、渠道、账号、地址、出站身份及适用的 WebSocket 连接。引用冲突或已登记的出站身份变化时，在本地拒绝。混合引用沿用已知绑定。全未知或过期时，仅有一个符合请求条件的原生协议账号才交给上游判断。冷却账号仍计入，转发后不换号重试。Codex 续接仍须原 WebSocket 连接 | 源码核对 | R12、R24、H28、R92、C4、C9、T45、T46、GT49。#193，`forward/proxy.rs`、`forward/references.rs`。文件引用来自 `file_citation` 和 `file_path`。压缩的回复解开后登记，网关不会解的编码或完整 JSON 超过 32 MiB 时跳过。[OpenAI Responses 状态](https://developers.openai.com/api/reference/resources/responses/methods/create) |
| Gemini 缓存引用 | 识别 `cachedContent` 和 `cached_content`。没有有效绑定时，仅有一个符合请求条件的原生 Gemini 账号才原样交给它判断。冷却账号仍计入。无法确定归属时回 400 | 源码核对 | G12。当前基线没有创建 Gemini 缓存的入口 |
| Responses 入站 WebSocket | `GET /v1/responses` 鉴权升级，串行处理流式 `response.create`。最多排队 4 条，合计 8 MiB，超限以 1013 关闭。每 25 秒 ping，55 秒无入站活动关闭，写帧限时 10 秒，业务空闲限时 5 分钟。满 60 分钟先交付在途轮次终态，再报告连接到期 | 专项测试覆盖升级及轮次处理；长时限为源码核对 | #259，`crates/proxy/src/responses.rs` |
| Responses 中断与重放 | 仅已交付的当前 ID 可中断受支持的上游 WS。首个事件交付前遇连接到期或历史引用丢失，只在能重建完整输入时重放一次。上游账号错误只由选路冷却和换号处理，不按会话拦截。入站连接空闲与续用时限可配置，默认 300 / 3600 秒，按新连接生效 | 专项测试覆盖 HTTP 与 WS：三个账号依次失败后，账号恢复，同一会话照常成功 | #259，`docs/plans/259-routing.md` |
| Realtime 双向连接 | 校验上游握手后升级下游，共用 WebSocket 分帧器。转发至多 8 MiB 的 JSON 文本消息及控制帧，发送前处理客户端元数据，交付上游错误前遮罩原文。首个 `session.created` 的编号先登记，连接结束即移除，连接最长 60 分钟。客户端未发关闭帧即断开时只记取消。上游异常断开和协议错误记为不完整并写警告 | 源码核对 | [OpenAI Realtime WebSocket](https://developers.openai.com/api/docs/guides/realtime-websocket)，forward/session.rs、forward/ws.rs |
| Gemini Interactions 续接 | 创建回复及 SSE 的 `interaction.created` 在交付编号前登记。首包和后续块共用事件边界，事件和等待编号的暂存各限 1 MiB。允许 `interaction.completed` 省略状态，`requires_continuation` 结束当前 HTTP 请求并交付续写所需字段。显式取消、失败和不完整结果照常转发。未到终态的断流发原生错误，并保留此前已读到的累计用量 | 源码核对 | [Gemini Interactions API](https://aistudio.google.com/api-reference/interactions-api)、[Long Decode](https://aistudio.google.com/docs/long-decode)，forward/session/jobs.rs、forward/relay.rs |
| Gemini Interactions 后台任务补账 | 创建缺用量或只有部分用量时，客户端之后查询（GET，JSON 或 SSE）的编号匹配且交互已是终态（completed、failed、cancelled、incomplete）且能算出非零用量时，把用量和费用补回创建它的那条请求：请求、最后一次尝试和它所在的那一小时汇总在同一事务里写入尝试最终总量，请求和小时按有符号差额调整。按最终上下文及实际档位重新计价，失败保留新快照待补算，成功清掉旧欠账。只补库里用量未完整的创建请求，所以查多少次、同时查几次都只收一次；创建请求还没写进库时立即尝试，再依次间隔 200、500、1000、2000、4000、8000 毫秒重试，仍找不到就写日志不补。重启后内存里的任务绑定清空，编号对不上就不补，费用保持原样。查询本身仍免费，网关不主动去问上游任务状态 | 只读过代码 | #213，`forward/session/jobs.rs` backfill、`store/interaction.rs`、`store/parse.rs` finished。用例 `tests/interactions.rs` 仓库里没有运行记录 |
| 视频任务 | 先登记再交付编号，查询、下载和删除按绑定选路。multipart 复用单次媒体接口的扫描和暂存，每次读 64 KiB，每份至多 64 MiB，同时至多 8 份。模型缺省 `sora-2`，表单填写上游模型原名 | 源码核对 | OpenAI 视频接口历史文档，forward/session/jobs.rs、forward/multipart.rs、forward/upload.rs |
| 会话与任务引用 | 共用客户端密钥作用域的 16,384 条索引及定时清扫。交互和视频绑定保留 24 小时，Realtime 随连接释放。已有引用冲突在本地拒绝，未知引用仅交给唯一符合条件的原生账号。登记失败显示上游编号，在可以区分任务归属时尝试取消 Gemini 任务 | 源码核对 | forward/references.rs、forward/session.rs、routing/route.rs |
| 会话与任务失败和费用 | 确认没有渠道提供模型时，沿用普通转发的判断，回 404（Gemini 格式回 400），仅在运行日志写入脱敏原因。没有一个登录账号认这个名字时，选路就查不到，也按此处理。上游 HTTP 4xx/5xx 走共用规则，记录编号和冷却或停用。创建和续接走单次发送，按共用规则确认未发送。记录计划发送头及 HTTP 或 WebSocket 握手确认状态。查询、取消、删除、下载及登记失败后的回滚取消均免费。可能计费的创建、续接和 Realtime 缺少用量时按第 3 节“缺用量估算”处理，没收到内容才记费用未知。后台 Interactions 创建缺用量时仍记未知，客户端查询到终态并带用量时补回创建请求（见上表后台任务补账）。 | 源码核对 | forward/proxy.rs、forward/session.rs、forward/session/jobs.rs、sdk/src/lib.rs |
| HTTP 连接复用 | 按物理连接标记是否用过。HTTP/1 已收到结束事件后，最多同时续读 64 条，在原 2 秒期限内读到 64 KiB 就停，最后一帧可能超出 | 部分实测 | #157，crates/base/src/forward/upstream.rs reused、relay.rs drain。假上游延迟 250 ms 收尾仍复用，80 KB 尾部换连接，持续注释约 2 秒关闭。未强制复现端口回收 |

## 5. 出错

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 错误码 | 上游的错误码带给 Chat、Responses 客户端 | 已实测（假上游） | #144，crates/proxy/src/lib.rs |
| 同请求重试 | 流式和非流式在交付有效内容前可重试。R10、R11、R17 确认未发出，或上游回 R50、502、503、520–523、529 时，最多恢复 5 分钟。R18 永久跳过该地址，保留手上的空回复。可能已执行的暂态失败按单渠道次数限制，重发可能重复收费。HTTP 和完整 WebSocket 请求遵守同一规则。带绑定引用只试原账号并保留所需连接，遇到 R18 直接结束。原生扩展接口仅在确认未发出时可重试。跨协议付费联网搜索默认同样重试，见下一行。流内没有状态码的 Chat 错误和其他协议一样按 R99 换渠道 | 本 PR 只读过代码 | #208，routing/rules.rs R10–18、R32、R50–52，forward/proxy.rs run、hold、fail |
| 跨协议付费联网搜索 | 转换器实际写入搜索工具时标记请求。发送前的 R14、建连失败和确认零写入仍可换路或重连。`retry_search` 默认开，可能已发送后也和普通请求一样重试和换渠道，搜索可能已执行，会多收一次费。Messages 上游的搜索词一到就提交，之后不再重发。Responses 上游只有搜索进度、还没有推理或正文时不算有效内容，客户端要整段回复时收完才提交，这两种会重发。开关关着时，可能已发送后保留本次回复或错误，流内错误、5xx、408、空回复、首事件超时及 WebSocket 关闭均不触发重发，WebSocket 请求发送全量。上游嫌正文不合规矩（R41、R46、R47、R48），或用 HTTP 3xx、4xx（408 除外）直接拒绝时没有开始回答，仍按原规则再发或换候选 | 部分实测（假上游） | [#205](https://github.com/silverwolf-x/elainahub/issues/205)，convert_open、forward/proxy.rs、forward/upstream.rs Writes |
| 上下文超长 | 给 Claude 客户端的报错带固定标记，Claude Code 会自动压缩后重发 | 已实测（真实客户端 + 假上游） | #144，sdk rejected（用真实 Claude Code 接假上游试过） |
| 超长的识别 | 按常见英文说法匹配，不保证认全各家 | 只读过代码 | sdk/src/lib.rs rejected |
| 思考签名被拒 | 去掉历史思考在同一账号重试一次，带着付费搜索也重试。“bound to a different conversation” 不论什么状态码都认。顶层 `thinking` 只有是 `enabled` 且最后一条回复调了工具时才改成关闭，`adaptive` 不动 | 已实测（假上游） | #147，crates/base/src/routing/rules.rs R41、forward/scan.rs without_thinking，[官方的处理办法](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/fix-bound-to-a-different-conversation) |
| 思考块和前文对不上 | 别的协议转到官方 Claude 地址，型号会核对前文（Fable、Mythos 5.1 起，Opus、Sonnet、Haiku 5.5 起）、历史里有思考块且 `thinking` 是 `adaptive` 时，主动写 `block_binding.prefix_mismatch_behavior=drop_block` 和 beta 头，上游只丢对不上的块。beta 头在补 Claude Code 特征之前加，适配时和特征并成一行 `anthropic-beta`，不另起一行（#324：旧版另起一行，请求详情第二行看不到 `claude-code-20250219`）。中转站、Bedrock、Vertex 和 Messages 直通不写，靠上一行恢复 | 已实测（假上游；真上游 #348：Codex 压缩 1842064048451584 带 `drop_block` 回 200，出站一行 `anthropic-beta`） | crates/base/src/forward/scan.rs with_drop_block、outgoing.rs binds_thinking，[官方说明](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks)。CLIProxyAPI `claude_executor_request.go:480-522`、ccLoad `anthropic_wire.go:3154-3184` 同样主动写 |
| DeepSeek 要求回传思考 | 上游报缺思考（R47）后同账号重试一次，目标是 Messages 或 Chat 才补：主程序给转换插件加 `reasoning_every`、`reasoning_retry` 怪癖，同协议也过插件，每条历史回复缺思考的补空的（Messages 补 thinking 块，空数组内容不补；Chat 补 `reasoning_content`），不看推理回传开关和客户端关没关思考。插件用 `PADDED` 标志报补没补，没补或没装转换插件时不发，按 R47 报错。Responses 在发送前写好、不靠重试，Gemini 没有对应补法 | 已实测（真实上游）：关掉推理回传，Messages 直通 DeepSeek 官方，带工具调用没思考块的历史，第 1 次 400 记 R47，插件补后第 2 次 200（请求 1842066284681216）；Chat 补法只读过代码 | #148 只测 Claude 接口的 thinking 块。`proxy.rs` strip、outgoing_body，`outgoing.rs` quirks，`carry.rs` Policy |
| 账号额度金额 | 写线程在读数和结算后按最近 10 段官方价与总涨幅估算整份额度，平读仅延长当前档，下次结算更新下界，历史可借自同套餐账号 | 只读过代码 | crates/base/src/store/estimate.rs |
| 限流和额度用完 | 换账号或换渠道，并让出问题的账号冷却 | 只读过代码 | crates/base/src/routing/rules.rs |
| 上游拒绝凭据 | 请求、查额度和渠道检测共用 R31。401 或 400、403 正文明示密钥失效（含 Gemini 的 `API_KEY_INVALID`）才记给被测账号。客户端自带的凭据由 R02 原样返回错误，不影响共享账号。首次冷却 5 分钟，连续 `auto_disable_times` 次停用（默认 3，0 不停用，只冷却）。同时在途的一批只算一次：发出后账号又记过被拒或成功的失败不算，发出前读账号的版本号判定，不看时间。API 密钥提示已失效，Codex 和 Claude 登录提示重新登录，Claude 长期令牌提示重新生成。全部候选冷却也不越过 R31，503 提示“账号凭据已失效”并给出剩余秒数。成功、立即重试或更换凭据可恢复 | 只读过代码 | #172，routing/rules.rs、accounts/mod.rs、channels/discover.rs、routing/route.rs |
| Claude OAuth 使用范围拒绝 | Claude 登录账号的生成请求若明确返回仅限 Claude Code，或明确表示第三方应用使用 extra usage，命中 R36/R37，停止本次请求并返回原因。不刷新、不重试、不换号、不冷却账号。查额度和渠道检测仍走原有 R31 规则 | 已实测（假上游） | #191，`crates/base/src/routing/rules.rs`、`crates/base/src/accounts/mod.rs`、`tests/flow.rs`。假上游给出两种明示拒绝和同状态的普通原因，检查一次尝试、无刷新、账号状态不变和后续合法请求；没有用真实上游验证这两种明示拒绝。没有额度头、说明只有 `Error` 的 429 不算明示拒绝，仍按 R22 处理，原因未定，见 [定位方法](docs/plans/191-pi-claude-oauth.md#没有说明的-429) |
| Claude OAuth 访问令牌鉴权 | `sk-ant-oat` 开头的令牌不论来自登录、`claude setup-token`、Key 栏、导入还是环境变量，发送和渠道检测都只用 `Authorization: Bearer`。Messages 另带 `anthropic-beta: oauth-2025-04-20`，和客户端已有的 beta 合并，不发 `x-api-key`。自定义地址的令牌发往该地址，不改发官方。`sk-ant-api` 照旧。`sk-ant-ort` 不能当密钥保存，环境变量后来换成它时，转发、检测和查余额也都在发送前拒绝。没有刷新令牌的账号用到已知的到期时间为止，过期后停用，不发请求也不刷新；没写到期时间的按未知处理。能续期的账号不会被同一访问令牌的无刷新令牌文件替换 | 已实测（假上游）；最后一句只读过代码 | #191，`crates/base/src/accounts/mod.rs`、`crates/base/src/accounts/oauth.rs`、`crates/base/src/accounts/refresh.rs`、`crates/base/src/accounts/import.rs`、`crates/base/src/accounts/balance.rs`、`crates/base/src/channels/discover.rs`、`crates/admin/src/accounts.rs`。PR #241 的 d5922947 在本机跑过 `tests/client_adaptation.rs` 的 `claude_adaptation`，另用合成令牌接回环假上游，测了官方手填、登录形状导入、自定义地址手填、先检测、环境变量换值、`ANTHROPIC_OAUTH_TOKEN=…` 和普通密钥对照，都通过。假上游的鉴权规则按 PI 的发法设定。没用真实 Claude 令牌和官方上游，存下后才到期的停用没测。最后一句是之后补的修复和断言，还没运行 |
| 登录刷新身份 | 刷新结果明确指向另一个已知工作区，或 Codex 的已知上游用户标识变化时，拒绝安装新凭据并记录刷新错误 | 源码核对 | #193，`accounts/oauth.rs`、`accounts/refresh.rs` |
| 上游回 429 | 换成客户端格式原样带回。换号后别的账号欠费或凭据失效（R21、R23、R31、R34），仍带回这个 429 | 已实测（假上游） | 压测 911717f（直通和转换各 20 次） |
| 处理中的请求体合计额度不足 | 默认不限，设限时等额度，单个正文超过总额度回 413，等额度时还不知道是否流式，不能保活 | 只读过代码 | #163，forward/upload.rs |
| 上游没回内容 | 开了空回复重试时换号；被审核拦下的不重发。Claude 流式回复里的压缩摘要块算有效内容，不记成空回复。`usage.iterations` 里有 `compaction` 只说明压缩跑过并已计费：没写出摘要的仍记成空回复，不算压缩成功，也没有首字时间，只是不换号重发，原样交给客户端 | 已实测（假上游）；压缩摘要块、空摘要不重发的假上游用例随 #311 的修复加入 | #145、#312、[按需压缩](https://platform.claude.com/docs/en/build-with-claude/compaction-on-demand)、[阈值压缩](https://platform.claude.com/docs/en/build-with-claude/compaction-threshold)、forward/tap.rs message_block、compaction_billed |
| 请求发出后断开 | 可重试的流在交付有效内容前沿用同一条请求记录，提前发出的保活不影响换号。交付内容后断流记为不完整。每次尝试各存一行，状态、开始时间、耗时、原因、用量和费用在请求详情查看 | 部分实测（假上游） | #190、#208，forward/proxy.rs run、hold、forward/relay.rs end、store/writer.rs、store/query.rs、tests/flow.rs failover_stream_usage_and_restart。#216，aa75974，failover_stream_usage_and_restart 两遍通过，覆盖提前回应后断流换号、前导后停滞、断开那次费用未知 |
| 上游非 2xx 的报错 | 换成客户端格式，认几种嵌套写法 | 已实测（假上游） | #144，crates/base/src/routing/rules.rs message |

## 6. 各家特例

### 公开 API 渠道

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 官方 Chat Completions 地址 | 百炼、豆包、LongCat、Mistral、NanoGPT、Fireworks、Cerebras、ModelScope、ZenMux、Jina 使用各自的地址前缀及 API 密钥，生成请求走共用 Chat 链路 | 只读过代码 | `channels/*.toml` 中各项的官方文档。Jina 的 Chat 接口当前用于文档 OCR |
| 云平台显式配置 | `bedrock`、`cloudflare`、`vertex` 的端点须使用同一官方 HTTPS 主机和同一账户或项目范围。只填写原生端点时仅启用所填协议。有 `base_url` 时可同时提供 Chat。已有渠道仅以配置地址进行探测 | 只读过代码 | `crates/base/src/channels/cloud.rs`、`crates/base/src/config/read.rs`、`crates/admin/src/upstreams.rs` |
| 云原生端点请求限制 | 选中后发现请求方法、引用、存储或流式要求不受支持时，在这次尝试的 `why` 中记下具体原因，按 R14 继续选路，渠道不冷却。所有候选都因这些限制被拒时，返回带最后一次拒绝原因的 400。正文解析失败直接返回 400。已发排队保活时沿用错误事件收尾 | 只读过代码 | `crates/proxy/src/lib.rs` 的 `attempt`、`fail` 和 `give_up`，`crates/base/src/routing/rules.rs` 的 R14 |
| Amazon Bedrock | Mantle 的 `/v1` 和 Runtime 的 `/openai/v1` 使用 Bedrock API 密钥作为 Bearer。显式 `endpoints.responses` 提供 `store: false` 的无状态生成，支持官方 SSE 和整段回复。默认 `us-east-1` Mantle 的预设保留模型目录和 Chat 探测 | 只读过代码 | [Bedrock Chat Completions](https://docs.aws.amazon.com/bedrock/latest/userguide/inference-chat-completions.html)、[Bedrock Responses](https://docs.aws.amazon.com/bedrock/latest/userguide/inference-responses-api.html)。已存回复与后台任务待接入 |
| Bedrock Anthropic Messages（M53） | 在 Mantle 或 Runtime 显式填写 `endpoints.messages` 为 `https://<bedrock-host>/anthropic/v1`。官方 Messages 请求使用 `x-api-key` 和 `anthropic-version`，回复按原协议转发。`InvokeModelWithResponseStream` 的 AWS 二进制事件流另行接入 | 只读过代码 | [Bedrock Anthropic Messages](https://docs.aws.amazon.com/bedrock/latest/userguide/inference-messages-api.html) |
| Cloudflare Workers AI | `endpoints.chat` 和 `endpoints.responses` 共用 `https://api.cloudflare.com/client/v4/accounts/<account>/ai/v1`，凭据为 Workers AI API token。Responses 仅接收 `@cf/openai/gpt-oss-120b`、`@cf/openai/gpt-oss-20b` 的非流式无状态生成，按实际出站模型筛选候选 | 只读过代码 | [Workers AI 的兼容端点](https://developers.cloudflare.com/workers-ai/configuration/open-ai-compatibility/) |
| Vertex AI | 同一项目位置下，Chat 使用 `/endpoints/openapi`，原生 Gemini 使用显式 `endpoints.gemini` 前缀 `https://<vertex-host>/v1/projects/<project>/locations/<location>/publishers/google`，也可使用 `v1beta1`。生成和流式生成使用用户提供的访问令牌。区域主机须与配置中的位置相同 | 只读过代码 | [Vertex Chat](https://docs.cloud.google.com/gemini/platform/models/migrate/openai/examples)、[Vertex streamGenerateContent](https://docs.cloud.google.com/vertex-ai/generative-ai/docs/reference/rest/v1/projects.locations.publishers.models/streamGenerateContent)。缓存引用、跨协议工具编号及令牌续期待接入 |
| OpenCode Go | 选 `opencode` 渠道类型，用 Go API 密钥。手填 `endpoints.chat` 为 `https://opencode.ai/inference/go/openai/v1`，或手填 `endpoints.messages` 为 `https://opencode.ai/inference/go/anthropic/v1`。客户端提供会话头并经网关原样透传 | 只读过代码 | [Go 的 API 与会话要求](https://opencode.ai/docs/console/go/)、[接口地址](https://opencode.ai/docs/console/harnesses/#base-urls)。官方入口会转换文本模型协议，CT16 不需要在网关维护型号分派表 |
| 百炼关闭思考（H4、CT8） | 转换插件按实际出站模型查可关闭名单。Chat 请求指定 `reasoning_effort: "none"` 时，以 `enable_thinking: false` 取代兼容字段及冲突的开关。跨协议也使用同一名单 | 只读过代码 | [百炼深度思考](https://www.alibabacloud.com/help/en/model-studio/deep-thinking)、`channels/bailian.toml`、`plugins/translate/src/chat.rs` |
| Mistral Chat 历史回放（H54、CT28） | 同协议直通和跨协议都把历史推理写成 `thinking` 块：助手消息的 content 换成 thinking 块（`closed: true`）加正文块，`reasoning_content` 和 `reasoning` 一律删掉，带原生 thinking 块的历史整段保留。只有正文和推理都是简单形状且开着回传时才把明文推理换成块，关掉回传只记丢失。回复里的思考块认三种写法（纯字符串、只有 text 字段的块、type 是 text 的块），`model_length` 算截断。Chat 回复沿直通链路转发 | 只读过代码 | [思考块与多轮对话](https://docs.mistral.ai/inference/conversations/reasoning)、[官方 SDK 的 ThinkChunk](https://github.com/mistralai/client-python/blob/main/src/mistralai/client/models/thinkchunk.py)、`plugins/translate/src/chat.rs`、consistency.rs 第 22 条 |
| Mistral 兼容字段（H43、H54、H56、H81） | 同协议和跨协议请求都清理：删 `user`、`logit_bias`、`store`、`safety_identifier`、`verbosity`、`thinking`、`reasoning_budget`、`reasoning_summary`，`max_completion_tokens` 换成 `max_tokens`、`seed` 换成 `random_seed`（已有原名时不重复），`temperature` 为 0 时 `top_p` 写 1，`metadata` 只留非空字符串的条目、一条不剩整个键去掉，`service_tier` 只放行 `auto`、`standard_only`、`priority`、`fast`，渠道可以关掉 `stream_options`。跨协议放不下或不认的字段（如 `metadata.user_id`、`service_tier`）记入字段损失。回复里工具调用编号是字符串 `"null"` 时按缺失重新生成，停止原因 `model_length` 算截断 | 只读过代码 | [Chat API](https://docs.mistral.ai/api/endpoint/chat)、`plugins/translate/src/chat.rs`、consistency.rs 第 22 条。用黑名单删已知不收的键，AxonHub 是白名单放行，未知字段仍可能 422；跨协议原生历史回放已随上一行做完，未打真实上游 |
| Mistral 和 FastAPI 的错误形状（H71、CT30） | 网关门控和转换插件同时识别：SSE 事件名、`object` 或 `type` 为 `error`，或正文仅有字符串或数组 `detail` 时当错误。带正常 choices 的附加 detail 不算。无状态码的明确错误不按断流重试：`detail` 是字符串就用它，是数组就取第一条的 `msg`；`error.message` 是对象时往下取 `detail`。名为 `error` 的 SSE 事件也报原因。`code`、`status`、`type` 可以是数字，取出来给客户端 | 只读过代码 | [Chat API](https://docs.mistral.ai/api/endpoint/chat)、`plugins/translate/src/chat.rs` message_of、detail_message，`plugins/translate/src/flow.rs` code_from、consistency.rs 第 22 条。HTTP 错误正文仍由主程序原样处理，未验证呈现 |

### DeepSeek
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 缓存命中用量 | 读它自己的字段 | 只读过代码 | chat.rs usage_of |
| 思考强度 | Chat 写 reasoning_effort。关掉时 Chat 和 Messages 写 thinking.type=disabled，Responses 写 reasoning.effort=none | 已实测（假上游） | #144 只测 Chat 关闭。[Chat 和 Messages](https://api-docs.deepseek.com/guides/thinking_mode)、[Responses](https://api-docs.deepseek.com/api/create-response/) |
| 历史思考 | 回传；Claude 接口缺了补空 thinking 块，Chat 接口缺了补空 `reasoning_content`，Responses 接口写 `reasoning_text`、缺了补一个空格，关掉思考时不补 | 已实测（真实上游）；Chat 补法只读过代码 | 见第 2 节 |

### 智谱 GLM
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 工具选择只支持 auto | 指定或必须用改成 auto 并记丢失；渠道可以关掉这条限制 | 只读过代码 | chat.rs write |
| 不许用工具 | 不发工具列表。AxonHub 改成 auto | 已实测（假上游） | #144 |
| GLM 5.3、5.4 强制思考 | 关不掉，只记丢失 | 只读过代码 | chat.rs write；docs.z.ai |

### Kimi
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| kimi-k3 不收 thinking 字段 | 关思考写最低强度并记丢失 | 只读过代码 | chat.rs write；platform.kimi.ai |
| 历史思考 | 回传；Chat 直通只给带工具调用的回复补空的 `reasoning_content`，普通回复原样发，关掉思考时不补 | 只读过代码 | carry.rs、chat.rs reasoning_pad，consistency.rs 第 21 条 |

### Gemini
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 思考签名缺失 | 用谷歌文档给的占位值。是否保留待讨论 | 只读过代码 | gemini.rs NO_SIGNATURE |
| 预算还是档位 | 按价表，没有时按型号名 | 只读过代码 | lib.rs Context::gemini_budget |
| 侧边缓存和多候选 | cachedContent、candidateCount 大于 1 回 400 | 只读过代码 | gemini.rs read |

### OpenRouter
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 推理文字 | 读 reasoning 和 reasoning_details 里的文字 | 只读过代码 | chat.rs reasoning |
| 推理密文和签名回传 | reasoning_details 按 index 归并，缺省用数组位置。拼接 text、summary、data、signature，保留类型、编号和格式。仅回放给同一已标识厂商的 Chat 接口 | 已实测（假上游） | #154，559b7eb 只测两个 index 交错、续片省略类型、同厂回放及未标厂商隔离。其余只读代码。chat.rs keep_detail。未识别扩展字段不保证保留 |
| 生成的图片 | 读 message.images | 只读过代码 | #144，chat.rs |

### Codex
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 原厂登录渠道 | 按它的要求改写请求。Codex 的 `previous_response_id` 只能走原 WebSocket 连接。连接不可用时回 400 `previous_response_not_found` | 部分实测 | #145 验证原 HTTP 拒绝。新绑定路径为源码核对。forward/proxy.rs |
| 出站隐私规则 | Desktop Git 载体按字段编辑；会话与缓存键按账号、客户端和公开会话种子分用途派生，仅改已有字段。项目路径映射限本次发送，最多 1024 项，原值每项最多 4096 字节 | 源码核对，账号隔离和请求隔离断言未运行 | #259，[载体与配置](docs/plans/259-privacy-carriers.md) |
| 响应路径恢复 | 成功 HTTP 响应在协议转换前还原 text、delta、path 和 output_text 中的完整项目别名。SSE 按事件处理，拆在不同 delta 的别名保持匿名。Realtime WebSocket 仅执行出站规则，没有路径恢复 | 源码核对，完整别名与跨事件切分断言未运行 | #259，forward/adapt.rs、forward/relay.rs、proxy/src/session.rs |
| 外部插件 ABI | SDK ABI 11 给 `TryView` 加 `searches`（每次尝试的搜索次数），ABI 10 新增 RESTORE_PATH。宿主检查清单版本、入口 ABI 和函数表大小；旧版外部 DLL 须用新 SDK 重编 | 源码核对，DLL 重编与加载未实测 | #259，sdk/src/lib.rs、sdk/src/shell.rs、plugins/dll.rs |
| Guardian 审核 | 默认开启的 `codex-guardian` 识别 Responses HTTP 或每条入站 WebSocket 帧；冲突、畸形或跨来源拼接的分类作普通请求。三类请求都删除路由提示。出站过滤客户端角色声明，不根据分类签发身份。普通请求按出站模型和 service_tier 重建提示。仅同步 reviewer 移除 service_tier；仅在客户已获准使用且模型启用时默认改用 codex-auto-review，设置 replace_review_model 可关。上游 WS 按角色头和路由提示区分连接。父响应按已认证密钥查找。实际所选账号、上游身份、唯一出站 Authorization 摘要、协议与完整端点均匹配时才可沿用父响应的负载均衡 Cookie | 假上游断言见 tests/client_adaptation.rs；真实账号未测 | #259 P5，[设计与 CPR 对照](docs/plans/259-guardian.md) |
| Codex Responses 正文 | `codex-fidelity` 开启时，仅 Codex 渠道的 Responses 生成请求将输入项的 `system` 改成 `developer`，把 `web_search_2025_08_26` 和两种 `web_search_preview` 别名写成 `web_search`（别名表只在 `sdk/src/lib.rs` search），清除顶层、输入项及其直属 `content`、`output` 块的 `prompt_cache_breakpoint`。跨协议转换已有的搜索工具编码继续使用规范名称 | 源码核对，新增断言见 `tests/client_adaptation.rs` | #259，`crates/base/src/forward/adapt.rs`、`translate/src/search.rs`，[CPR v3.71.0 正文兼容](https://github.com/zyycn/codex-proxy-rs/blob/v3.71.0/backend/crates/providers/openai/src/compat/request.rs) |
| 启动时自带的无编号内容 | 名单内的按用户文字传 | 只读过代码 | #144，responses.rs |
| 网关摘要与跨协议压缩 | 入站先按已认证的 `client.id` 验证并解开本网关写出的摘要项，再进入所有后续尝试，解开后的正文是之后所有改写和发送的底稿（同协议直通也发展开后的普通历史，不回落到原始上传）；摘要认证失败返回 400。渠道可写三态 `compact` 声明原生 Responses 压缩能力，明确的渠道值盖过预设，缺省继承预设；`deepseek` 预设明确为不支持。只有明确需要网关摘要时，旧 `/responses/compact` 才允许转给 Chat、Messages 或其他非 Responses 目标；请求会删除工具、触发项和搜索，其余参数照普通生成转换，目标表达不了的记丢失或拒绝，在历史末尾追加一条用户消息写明摘要要求，客户端的 `instructions` 原样保留（Claude Code、ccLoad、CLIProxyAPI 都这样放；只写进系统提示时，历史以助手消息结尾会被 Claude 当成续写开头，或被当成预填删掉），成功后封装为客户端要求的压缩项。代写摘要发往官方 Claude 登录账号时按普通生成补 Claude Code 特征（`claude_adaptation`），Codex 账号的原生压缩照旧原样透传、不补。声明不支持压缩的 API 密钥渠道即使原生支持 Responses，也直接向同一账号发送这份普通 Responses 摘要请求，不先盲打旧接口或 trigger；官方登录账号和声明支持的渠道继续原生压缩。未知能力的 API 密钥渠道仍先走原厂路径，旧接口 404 后保留原账号改发新式触发；新式触发收到明确不支持压缩的 404、405、501 或“不支持压缩”错误后，同一账号只改一次显式摘要，并按端点记住这个结论（只放内存，重启后重新认）。429、超时和 200 普通回答不写能力结论；盲发 trigger 后得到的普通回答仍返回 400，只有成功完成、未截断的明确摘要请求能封装普通文本；摘要回复形态不合规（如 `created_at` 不是整数、输出不是助手文本）时回 502 写明原因，不把上游回答交给客户端。信封密钥由本机密钥嵌套派生，请求记录里的指纹推不出它 | 假上游入口场景（含代写后下一轮直通和摘要形态不合规回 502）见 `tests/flow.rs`，代写摘要补特征见 `tests/client_adaptation.rs::claude_adaptation`。#312 上曾用真实 Codex 0.180.0 接真实 DeepSeek（渠道 `compact = "no"`）手动压缩和续问通过（3f9a9f94，运行 53175285915）；合到新 dev 后未重测真实 DeepSeek。末尾追加用户消息在 PR #345 上实测（运行 53290537037）：真实 Claude 长期令牌渠道，历史以助手消息结尾的代写压缩 1842062501038080 不再记 `input[].prefill`，下一轮 1842062504815616 答对暗号；修前 1842062267112448 记了 `input[].prefill`。自动压缩、未设该项的渠道未测 | #311，`crates/base/src/forward/compact.rs`、`crates/proxy/src/lib.rs`、`crates/base/src/routing/route.rs`、`crates/base/src/config/read.rs`、`crates/base/src/channels/discover.rs`、`channels/deepseek.toml`、[方案](docs/plans/311-compaction-policy.md) |

### Claude
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 开头的计费标记 | 别家（第三方渠道、API 密钥账号）照旧去掉，免得缓存失效；官方 Claude 登录渠道保留并在发出前封 cch，见第 2 节“Claude 计费行” | 只读过代码 | messages.rs、`forward/privacy.rs`、`forward/adapt.rs` |
| 思考写法 | 按 Claude 版本号判断，不看价表：4.6 起走 adaptive 加 output_config.effort，不发固定预算。旧款用 budget_tokens | 已实测（假上游），在去掉价表标注之前；去掉后没重测 | #154，559b7eb 只测 Opus 4.8 的 high 档和无固定预算。27a37e7 另测 Sonnet 4.5 三档手动预算。其他型号只读代码。lib.rs adaptive，[Claude 自适应思考](https://platform.claude.com/docs/en/build-with-claude/adaptive-thinking) |
| 工具间思考 | 关思考时，`claude-sonnet-5-5` 写 `thinking.type: between_tools`，其他关不掉的型号退到最低档并记丢失。支持的型号按名字写死，没有读官方 Models API | 只读过代码 | models_dev.rs about、messages.rs write |
| 私有请求头 | x-openai- 头不发给别的协议 | 只读过代码 | #145 |

## 7. 速度

请求先校验 UTF-8，再边检查语法边建树，平均时间和空间 O(正文长度)。流式时间按输入和写出的字节线性，跨协议转换最多读 32 MiB 事件，写给 Responses 客户端时保留整份输出。工具配对 O(消息块数)。引用索引在内存最多存 16,384 条，每条 30 分钟到期，每分钟回收到期记录。满时按最早到期淘汰，网关重启清空。单项查写及淘汰为 O(log N)，空间 O(N)。每份正文最多提取 64 个引用，每个 ID 最多 512 字节。

| 项目 | 行为 | 状态 | 依据 |
|---|---|---|---|
| JSON 解析 | 解码孤立代理项时写 U+FFFD。根深度为 0，深度 128 可放空容器。读取重复键取最后值，重复 model 仍在选路前拒绝，原样搬运的 schema 不改写 | 已实测（假上游） | #155，json.rs parse。153 组差分，7 组重复键按新规则变化 |
| 发送强度 | 跨协议由 ABI 5 的 EFFORT 报告每次写出的强度。同协议清洗或强制改写可能影响强度时再读正文 | 已实测（假上游） | #155，lib.rs convert_open。Codex 强制参数、R47 和 R48 两种顺序 |

### 测试版对照

同机、本机假上游，左为 v0.2.1，右为 dev `659f49e`。后者不含 #153、#161 和 #162。来源为 `tmp/perf/bench.mjs` 的 `load` 和 `tmp/perf/base2-v021.log`、`base2-opt.log` 的逐轮记录。

每格取三轮中位数。完成和首事件是成功请求的每轮 P50，吞吐只算成功请求。最后一列单列三轮失败总数，失败较多时不能只看延迟。

| 路径和正文 | 并发 | 完成 ms | 成功请求/秒 | 首事件 ms | 失败合计 |
|---|---:|---:|---:|---:|---:|
| Chat 直通 2 KB | 1 | 0.9 → 0.9 | 1091.3 → 1027.1 | 0.7 → 0.7 | 0 → 0 |
| Chat 直通 2 KB | 10 | 4.1 → 4 | 2429.9 → 2456.5 | 3.8 → 3.7 | 0 → 0 |
| Chat 直通 2 KB | 200 | 39.8 → 67 | 2371.8 → 2467.1 | 39.3 → 66.3 | 0 → 0 |
| Chat 直通 2 KB | 1000 | 386 → 352.3 | 1516.1 → 1592.3 | 292.2 → 233.6 | 629 → 660 |
| Chat 直通 200 KB | 1 | 1.8 → 1.7 | 556.9 → 586.9 | 1.5 → 1.4 | 0 → 0 |
| Chat 直通 200 KB | 50 | 32.8 → 33.1 | 1485.8 → 1455.9 | 17.8 → 19.4 | 0 → 0 |
| Chat 直通 200 KB | 200 | 158 → 127.4 | 1212 → 1407.6 | 55.9 → 47.7 | 0 → 0 |
| Chat 直通 2 MB | 1 | 5.3 → 6.5 | 180.5 → 144.9 | 5.1 → 6.3 | 0 → 0 |
| Chat 直通 2 MB | 50 | 211.4 → 193.3 | 234.9 → 252.5 | 122.3 → 132.7 | 0 → 0 |
| Messages 转 Responses 2 KB | 1 | 1.4 → 1.4 | 689.2 → 659.1 | 0.7 → 0.7 | 0 → 0 |
| Messages 转 Responses 2 KB | 10 | 9.1 → 8.5 | 1086.3 → 1162.6 | 6.1 → 5.8 | 0 → 0 |
| Messages 转 Responses 2 KB | 200 | 218.4 → 182.9 | 885.1 → 1039.5 | 93.4 → 79.1 | 0 → 55 |
| Messages 转 Responses 2 KB | 1000 | 1203.1 → 857.2 | 699.9 → 784.6 | 605 → 389.9 | 473 → 618 |
| Messages 转 Responses 200 KB | 1 | 3.6 → 2.8 | 270 → 352.2 | 3 → 2.1 | 0 → 0 |
| Messages 转 Responses 200 KB | 50 | 142.6 → 99.7 | 348.3 → 501.1 | 77.4 → 57.1 | 31 → 0 |
| Messages 转 Responses 200 KB | 200 | 631 → 407.1 | 322.6 → 469.4 | 318.6 → 161.8 | 255 → 0 |
| Messages 转 Responses 2 MB | 1 | 24.1 → 16.1 | 40.8 → 56 | 23.4 → 15.3 | 0 → 0 |
| Messages 转 Responses 2 MB | 50 | 1174.9 → 262.5 | 43.4 → 187.4 | 995.3 → 185.8 | 56 → 0 |

直通 2 MB、并发 1 的完成时间从 **5.3 增至 6.5 ms**，原因没查清。直通 2 KB、并发 200 也从 39.8 增至 67 ms。两版都出现过连接被拒，不能据此推断 #162 的线程效果。

另测 10 条直通小流与大请求并行时的最大事件间隔。三轮中位数在 200 KB 时为 34.4 → 34.9 ms，2 MB 时为 56.6 → 47.5 ms。

## 8. 和 AxonHub 比

DeepSeek 开启思考时给历史助手消息补 reasoning_content，我们照做：同协议 Chat 直通也给每条助手消息补 `reasoning_content`，明确关掉思考时不补。MiMo 关思考用 thinking disabled。两项都只读过代码。发给 DeepSeek Responses 时历史思考写成 `content` 的 `reasoning_text`。AxonHub 的 `outbound_convert.go` 只写 `summary`，DeepSeek 文档说不认，所以没照它做。

#191 的客户端特征适配学了 AxonHub 的 Claude Code 和 Codex 做法：`claude-cli` 的 User-Agent、`x-stainless-*` 等特征头、官方 beta 列表、固定 system 身份句、`proxy_` 工具名前缀、`?beta=true`、新版 `metadata.user_id`，以及 Codex 的 `codex_exec` 身份、`session-id`/`thread-id`/窗口/轮次元数据（`installation_id` 在 `x-codex-turn-metadata` 里）、`x-codex-beta-features` 和 Responses Lite 只在客户端明确打开时保留。身份与特征头常量现在照网关记录的真实 Claude Code 2.1.358 和 Codex 0.180.0 写（#255）。条件学 sub2api 的「登录账号 + 非 Claude Code 客户端」。和 AxonHub 不同：只对网关里的官方登录账号、发往对应官方地址的生成请求补，默认关，真实官方客户端透传；标识按账号派生（AxonHub 用固定值或客户端值），会话号可以在客户端声明的会话编号上按账号再派一层，被隐私规则删掉的客户端值不搬运；按尝试映射声明、指定工具和历史调用，保留原生前缀，冲突及超长名改用 128 字节以内的别名；在 Messages 事件或整包转协议之前精确还原 tool_use.name，改名时整包上限 32 MiB、SSE 未完事件上限 8 MiB；计费行按 sub2api 的做法单独改写和封签（见第 2 节），AxonHub 只沿用原有计费行、不封签。

学它的：收完整个请求再选路；历史思考签名挂在工具调用上；没有编号的 Codex 启动项名单；推理按项分开；严格工具用 VALIDATED；历史缺思考字段时补占位；官方登录账号的客户端特征（默认关闭）。

和它不一样的：

| 项目 | 我们 | AxonHub | 依据 |
|---|---|---|---|
| 智谱不许用工具 | 不发工具 | 改成 auto，模型仍可能调用工具 | 读代码；假上游验证过我们发的内容 |
| Chat 客户端收图 | 放在 images，正文不变 | 把正文改成数组，只认字符串的客户端会读坏 | 读代码 |
| 丢掉的字段 | 记进请求详情 | 多数不记 | 读代码 |
| 超长报错给 Claude | 带固定标记，能触发自动压缩 | 没找到同类处理 | 假上游加真实 Claude Code |

逐条重审还没做完。待讨论：Gemini 缺签名时的占位值。

## 9. 没做的和没验证的

没做：
- Chat 客户端通过 annotations 接收网址引用。跨协议转 Chat 不提供搜索工具。转 Gemini 仅支持单独声明的搜索及自动选择。仅缓存搜索、打开网页和页内查找没有对应的工具转换；历史里的 `open_page`、`find_in_page` 只转成带网址和查找词的文字。合成事件可能迟至末帧，已关闭的流式正文块不能补写迟到的引用。OpenAI 的上限覆盖所有内置工具，转换只映射可保留的搜索工具。
- Claude 搜索按次收费，另计 Token。费用插件按次数乘单价另计，见“联网搜索次数计费”一行。`pause_turn` 在 Messages 与 Responses 之间保留为暂停，未完成搜索保持 `in_progress`；转 Chat、Gemini 或 AI SDK 会变成普通结束，并记 `response.stop_reason.pause_turn` 损失。与普通工具并列时，等待后续请求的搜索以未完成返回，跨协议历史只保留文字，转 Messages 时没有结果的不带。真实厂商扣费、Pi Desktop 的请求和回包及客户端对无密文引用的处理尚未实测。[Claude 搜索计费与暂停](https://platform.claude.com/docs/en/agents-and-tools/tool-use/web-search-tool)
- Claude 客户端收图（另有人在做）。
- 切换中转站后旧思考签名让官方 Claude 回 400：靠去掉思考重试和主动写 `drop_block`，只用假上游测过。
- 大请求在没有分片的路径上的发送、客户端侧长时间空闲的关闭时间。
- 客户端特征适配的版本号写死在常量里（Claude `2.1.358`、Codex `0.180.0`），不自动跟官方版本；开关在“插件 → Codex 客户端能力 → 设置”。
- 转到 Kimi、GLM、MiniMax Responses 的历史思考只按无签名的 `summary_text` 写。带别家密文的历史切到 DeepSeek 中转站（地址不是 `deepseek.com`）时原样发，中转站要求 `reasoning_text` 的话仍会报 400。历史里有 `web_search_call` 时切到 DeepSeek 官方，只在这一步最前面补一条：后面跟工具调用、跟正文再跟工具调用各实测一次，都是 200。[别的项目](https://github.com/yetone/magpie/issues/10186)报告过 400，更长的历史没测。同协议 Messages 缺思考块仍靠 R47 重试补空块，不主动补。

没验证：
- 标“只读过代码”的各行只过了编译。
- 除 DeepSeek 的直连确认外，转换路径没有逐项打真实上游。
- Claude Code 的自动压缩请求头值没看到。
- 厂商历史思考的 Chat 直通补占位和关掉思考跳过只读过代码；Responses 写法只在 DeepSeek 官方实测过，Kimi、GLM、MiMo、MiniMax 都没打真实上游。
- #213 的后台任务补账只读过代码，用例 `tests/interactions.rs` 仓库里没有运行记录，没有真实 Gemini Interactions 上游验证。
- #191 的客户端特征适配没接真实 Claude、Codex 登录账号验证上游是否接受、缓存命中变化；用例 `tests/client_adaptation.rs` 没在本机跑过。
- #183 的 Mistral 字段清理、思考块写回和错误形状只读过代码：用例在 `plugins/translate/tests/consistency.rs` 第 22 条，仓库里没有本机运行记录，也没打真实 Mistral 或 FastAPI 上游。
- #259 的 Claude 计费行和伪造思考签名只读过代码：用例在 `tests/client_adaptation.rs` 和 `plugins/translate/tests/consistency.rs` 第 23 条，没在本机跑过，也没打真实 Claude 上游。真实 Claude Code 2.1.358 是否会发 `cch=00000` 占位、官方是否校验 `cch` 和思考签名都未验证；sub2api#3358 记录新版 CLI 已不发 cch，和 issue 里的抓包有出入。伪造签名没在真实 Claude 客户端上验证是否会让它接受思考块。
- 价表来源换成 models.dev v2 后，搜索价、思考档位、关思考、自适应思考和工具间思考都没有重新实测。

## 10. 做法出处

| 功能（位置） | 抄的源码 |
|---|---|
| `translate-respan`<br/>`plugins/translate`（自己实现，未用 respan） | [respan-gateway `src/lib.rs:19-27`](https://github.com/respanai/respan-gateway/blob/1bfda572988ff062ee9ffe11ce168514a0b6d48f/crates/formats/conversation-http/src/lib.rs#L19-L27)，依赖 |
| `translate`：签名<br/>`plugins/translate/src/signature.rs` | [pansy `proto/mod.rs:134-201`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/mod.rs#L134-L201)，移植<br/>[Switchyard `responses/mod.rs:85-103`](https://github.com/NVIDIA-NeMo/Switchyard/blob/718e0ef1efcce6eeec84948c45bd72705d3bf3a0/crates/switchyard-translation/src/codecs/responses/mod.rs#L85-L103)，移植 |
| `translate`：推理回传<br/>`plugins/translate/src/carry.rs` | [pansy `proto/chat.rs:317-319`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/chat.rs#L317-L319)，移植<br/>[CLIProxyAPI `claude/openai_claude_request.go:213-226`](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/translator/openai/claude/openai_claude_request.go#L213-L226)，移植<br/>[CLIProxyAPI `claude/openai_claude_request.go:352-360`](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/translator/openai/claude/openai_claude_request.go#L352-L360)，移植 |
| `translate`：自定义工具<br/>`plugins/translate/src/custom_tools.rs` | [pansy `proto/responses.rs:78-101`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/responses.rs#L78-L101)，移植<br/>[pansy `proto/responses.rs:582-606`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/responses.rs#L582-L606)，移植 |
| `translate`：缓存断点<br/>`plugins/translate/src/cache_marks.rs` | [CLIProxyAPI `executor/claude_executor_cloaking.go:5450-5530`](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/runtime/executor/claude_executor_cloaking.go#L5450-L5530)，移植<br/>[axonhub `anthropic/ensure_cache_control.go:225-231`](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/llm/transformer/anthropic/ensure_cache_control.go#L225-L231)，重写 |
| `translate`：丢失报告<br/>`plugins/translate` | [Switchyard `src/util.rs:55-68`](https://github.com/NVIDIA-NeMo/Switchyard/blob/718e0ef1efcce6eeec84948c45bd72705d3bf3a0/crates/switchyard-translation/src/util.rs#L55-L68)，移植<br/>[Switchyard `src/diagnostic.rs`](https://github.com/NVIDIA-NeMo/Switchyard/blob/718e0ef1efcce6eeec84948c45bd72705d3bf3a0/crates/switchyard-translation/src/diagnostic.rs)，移植 |
| `forward`：客户端特征适配（Claude Code）<br/>`crates/base/src/forward/adapt.rs` | [AxonHub `anthropic/claudecode/outbound.go:21-48`](https://github.com/looplj/axonhub/blob/f444826/llm/transformer/anthropic/claudecode/outbound.go#L21-L48)、[`97-206`](https://github.com/looplj/axonhub/blob/f444826/llm/transformer/anthropic/claudecode/outbound.go#L97-L206)，重写<br/>[AxonHub `anthropic/claudecode/constants.go`](https://github.com/looplj/axonhub/blob/f444826/llm/transformer/anthropic/claudecode/constants.go)，重写<br/>条件（登录账号且客户端不是 Claude Code）对照 sub2api，见 #191 |
| `forward`：客户端特征适配（Codex）<br/>`crates/base/src/forward/adapt.rs` | [AxonHub `openai/codex/outbound.go:306-396`](https://github.com/looplj/axonhub/blob/f444826/llm/transformer/openai/codex/outbound.go#L306-L396)，重写<br/>[AxonHub `openai/codex/headers.go:122-139`](https://github.com/looplj/axonhub/blob/f444826/llm/transformer/openai/codex/headers.go#L122-L139)，重写 |
| `translate`：历史思考直通补齐<br/>`plugins/translate/src/chat.rs` | [AxonHub `deepseek/outbound.go:126-131`](https://github.com/looplj/axonhub/blob/f444826/llm/transformer/deepseek/outbound.go#L126-L131)，重写（每条助手消息补空 `reasoning_content`） |
| `translate`：模型画的图给客户端<br/>`plugins/translate/src/flow.rs` Links、`plugins/translate/src/images.rs` | 参考 claude-code-router 存本机文件、回路径和链接的做法，见 [收图计划](docs/plans/114-claude-images.md)。[AxonHub](https://github.com/looplj/axonhub) 在 Messages 出口直接发 `image` 块、sub2api 和 new-api 把 data URL 写进正文，两者都不采用 |
| `forward`：Claude 计费行和 cch 封签<br/>`crates/base/src/forward/adapt.rs`、`crates/base/src/forward/zstd.rs` | [sub2api `gateway_billing_header.go`](https://github.com/Wei-Shaw/sub2api/blob/e51c9e50b5376cb486a0b7123e5f1ec026d5c526/backend/internal/service/gateway_billing_header.go)、[`gateway_billing_block.go`](https://github.com/Wei-Shaw/sub2api/blob/e51c9e50b5376cb486a0b7123e5f1ec026d5c526/backend/internal/service/gateway_billing_block.go)（LGPL-3.0，只参考算法和常量后独立重写；xxh64 用本仓库 zstd 校验和那套实现加种子） |
| `translate`：伪造思考签名<br/>`plugins/translate/src/signature.rs`、`plugins/translate/src/flow.rs` | [AxonHub `anthropic/inbound_stream.go`](https://github.com/looplj/axonhub/blob/2096d872ab9ffacb235f38f55bd6feaa490e75f8/llm/transformer/anthropic/inbound_stream.go)、[`inbound_convert.go`](https://github.com/looplj/axonhub/blob/2096d872ab9ffacb235f38f55bd6feaa490e75f8/llm/transformer/anthropic/inbound_convert.go)（Apache-2.0，重写：加 `elaina:forged:` 标记，由流种子确定性生成，读回来当没签名，不发给真实厂商） |

## 11. 并发

源码路径从 `src/` 算起，SDK 另标。下面两组实测都接本机假上游。

- #162 在合入 #161 前的 `743a2b4` 上测了三轮，每轮 1000 条新连接。客户端被拒从 0/360/16 变为 0/0/0，另有 152 次上游被拒返回 502。65 条慢上传均收到 413，64 条约 2 秒关闭，1 条提前关闭。
- #161 在单工作线程的 `a60371a` 上，单账号 200 个请求全成功，峰值 3。双账号各发 30 和 20 个，全成功，峰值分别为 3 和 2，结束均归零。占满后第 4 个请求等待 100 ms 取消，未发给上游。连续两分钟各放行 4 次，第 5 次均回 429。多线程竞争只推演过。

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 接收连接 | 与 sub2api 交给 HTTP 服务监听不同，Windows 传 -4096，其他系统传 4096，给突发握手留队列。客户端中止就接下一个，其他接受错误提示后等 50 ms，避免空转。拒收正文后最多同时续读 64 条，每条限 2 秒、64 MiB，让客户端读到错误 | 部分实测 | #116、#162，lib.rs bind、server.rs serve、forward/upload.rs drain。未注入句柄不足。对照 sub2api backend/internal/server/http.go:121 |
| 线程和插件 | 用 Tokio 可用并行度，允许 TOKIO_WORKER_THREADS 指定；超过 256 KiB 的同步正文处理用 block_in_place，让其他任务继续运行。与 new-api 分任务读写流不同，不给每条流再建处理队列。插件钩子不统一加锁，SDK 要求 Plugin 可跨线程共享，每份转换状态只由独占引用修改 | 只读过代码 | #162，lib.rs Gateway::start、forward/proxy.rs apart、plugins/instance.rs call、plugins/mod.rs Conversion::event、sdk/src/lib.rs Plugin。未用测试版定线程数，手写 ABI 的 DLL 须遵守同一契约。对照 new-api relay/helper/stream_scanner.go:298 |
| 插件存取图片 | 转换插件经 `Host::keep_image`、`Host::load_image` 读写数据目录的 `images/`，读写盘用 `block_in_place` 让出工作线程，别的请求照走；单线程运行时退化为同步执行。存图先写临时文件再改名，读图不会看到半张 | 只读过代码 | #152、#183，`crates/base/src/images.rs` keep、load、off_worker、put，`crates/base/src/plugins/instance.rs` keep_image、load_image，`sdk/src/help.rs` image_call、keep、load |
| 正文内存 | 单次和合计默认不限。设限后超出单次或合计容量回 413，暂时不足则等额度。拼接、转换的临时副本不计入 | 部分实测 | #163，forward/upload.rs |
| Guardian 预留名额 | Codex 渠道每个账号为 reviewer 独立计数、FIFO 排队，和普通请求共用账号 RPM、健康及授权检查。取消时由原队列摘除。插件设置 reserved_concurrency 默认 5，0 走普通队列。每个新请求读取当时的设置 | 计数隔离断言见 tests/accounts.rs；排队取消为源码核对 | #259 P5，accounts/queue.rs、routing/route.rs |
| 账号和渠道名额 | 并发和 RPM 按账号 FIFO，取消主动摘除。等位默认不限，限流冷却最多等 60 秒，地址故障和令牌刷新失败最多等 5 分钟。客户端断开取消等待和转发 | 部分实测 | #163，accounts、routing/route.rs Route::pick |
| 登录直通额度 | 上游账号标识参与登录指纹，账号冷却按登录区分。客户端登录的额度窗口只供当前响应处理，网关不写入共享账号的额度 | 源码核对 | #193，`accounts/client_login.rs`、`accounts/mod.rs`、`forward/relay.rs` |
| Codex 登录账号模型目录 | 默认每 1800 秒后台更新；目录或单模型版本变化按账号合并刷新。Responses 的 HTTP 响应头、JSON 与 SSE（含 WebSocket 转发）剔除两种模型 ETag。最多同时查 4 个账号；失败保留旧目录，重试从 30 秒逐倍延至 6 小时。 | 源码核对，假上游断言见 `tests/client_adaptation.rs` | #259，[账号运维](docs/plans/259-account-ops.md) |
| 账号限额查询 | Codex 冷却或空闲账号默认每 900 秒预热，只查询官方用量；设为 0 关闭。失败按间隔退避。全局最多 4 个。定时任务跳过已排队或正在查询的账号，同一账号等待期间查到的结果直接复用。更换凭据后旧查询不能覆盖新状态和横幅 | 只读过代码 | crates/base/src/accounts/mod.rs usage_due、limits、checked，src/tasks.rs watch_usage |
| 账号排队保活 | 提前回应保留原排位和请求任务，客户端断开时随响应体释放。等上游头、等内容及重试期间沿用同一条保活路径。生成请求的正文规则按所选渠道、协议与模型执行，改写后的正文可能被本地校验拒绝。绑定引用也可能在排队或鉴权时失效。这两类请求保留最终 HTTP 错误状态，等候期间不提前提交响应头。带元数据且可提前回应的请求先校验外层正文 | 源码核对 | #190、#208，forward/proxy.rs forward、run、choose、attempt、edit_body、missing_reference，server.rs Body::Waiting |
| 连上游 | 按代理和访问权限分池，按目标去重预热；HTTP/1 每主机空闲位从 16 增至 64，覆盖 50 并发，跟随 AxonHub 在 90 秒回收。按物理连接识别复用，结束后限量读尾部，减少新建 TCP 和临时端口耗尽 | 部分实测 | #157，lib.rs warm、forward/upstream.rs pooled、pick、reused。5503 次请求的业务 TCP 从 129 条降至 50 条；第 7 节两版日志中上游 10048 从 433 次降至 0 次，未单独验证各措施的贡献。对照 AxonHub llm/httpclient/client.go:76 |
| 重试和冷却 | 暂态失败后原候选默认再发 2 次，默认等 1000 毫秒，设为 0 时通常等 1 毫秒。确认未发出时，恢复轮选及超出单渠道次数的原候选重试每轮至少等 1000 毫秒，恢复最多 5 分钟。出故障的地址没有别家可换时每 5 秒只放一个请求试探，成功后全部放行。地址加模型的冷却按操作分开记，对话、搜索、数 Token、压缩互不停用，试探和解除也只管自己。独立搜索不在原渠道重发，见单次请求接口。5xx 的 `Retry-After` 不作冷却依据，也不转给客户端。R18 沿用 R10 的地址冷却，当前请求的后续轮次跳过该地址。首内容绝对期限、开始发送次数、取消和关机仍可终止重试。渠道可填 `retry_codes`（重试状态码），400 到 599，码和范围混写：在原账号按单渠道次数再发，用完后内置规则本来停下的改为换下一个候选（magpie 也会问下一个账号），本来换账号、渠道、地址的照原样换；绑定引用仍只试原账号。401、429 也听列表，能刷新登录的 401 先刷新一次。冷却、规则编号和统计照内置规则；没有状态码的失败、客户端自带登录、网关先修再发的、已交付的和按次收费已发出的不听列表 | 已实测（假上游）：409 原账号三次后换下一个渠道、没填时原样返回、全部回 409 时交付最后一个原话，[记录](https://github.com/silverwolf-x/elainahub/pull/321#issuecomment-8310836144)。绑定引用不换号、登录账号先刷新和 no_replay 付费搜索没测 | #208，forward/proxy.rs run、fail，routing/route.rs Tried、Route::pick。单渠道默认值和固定延迟取自 AxonHub。#298，routing/rules.rs steer、Codes，tests/flow.rs failover_stream_usage_and_restart，[方案](docs/plans/298-channel-retry-codes.md)，做法取自 AxonHub 和 magpie |
| 流式转发 | 下游需要数据才继续读上游，靠背压限制预读。与 sub2api 部分路径为计费继续读不同，中途断开就停止上游。空闲期限和 HTTP/1 已结束后的排空见第 4 节 | 部分实测 | #157，forward/relay.rs Relay::poll_frame、drop、drain。假上游测过中途取消和尾部复用，未覆盖所有代理。对照 sub2api backend/internal/service/gateway_forward_compat_stream.go:88 |
| 日志和费用落盘 | 队列限 4096 条、32 MiB，SQLite 写线程每批最多 256 条，正常写完非满批后等 10 ms。为避免转发等待磁盘，超字节预算先去正文再去头，明细放不下就折入小时汇总。连接默认缓存 256 KiB 页，只有写连接给 2 MiB。与 sub2api 默认满队列后同步执行不同 | 只读过代码 | #46，store/mod.rs Queue::push、fold、store/writer.rs run、flush、leave。退出时仍未写入的明细和汇总可能丢失，未保存条数不能还原内容。对照 sub2api backend/internal/service/usage_record_worker_pool.go:178 |
| 客户端重发并行 | 失败请求在交给客户端前记进内存表，每个会话一条，只记客户端自己带会话编号的；失败的回复要放掉正文前先算好指纹，成功的不算、正文照常放掉。流式已经交出内容才断的不记。正文落盘，或回复开始后才失败且正文已放掉的记不下，打警告。同一密钥、协议、路径、模型、字节数和正文 XXH64 在 15 秒内重发才认领，认领在锁内取走，两条同时重发只有一条接上；锁外算哈希，平常请求只多查一次表。大正文算哈希用 `apart` 让出工作线程，记失败仍在交给客户端前完成。写线程在插入新请求的同一事务给旧记录写 `resent_by`、给新记录累加 `tries`，没写上记日志，锁中毒也记日志。列表只列最后一条，重试次数直接读 `tries`（O(1)），详情最多带最近 1000 条更早请求，合计仍按原始条数。重启丢掉内存表，当时那一串接不上；过期项由监听循环清掉 | 只读过代码 | `crates/base/src/resends.rs`、`forward/relay.rs` Drop for Log、`crates/proxy/src/lib.rs` forward_turn、`store/writer.rs` Inserts::add、mark_resends、`store/query.rs` shown、earlier |
| 日志查询连接 | 两条只读连接共用等待，先空出的连接可被借用。等待和执行共用 5 秒截止时间，排队超时和 SQLite 中断均返回 `timeout`。合计超过 1 秒只记录等待和执行耗时。同步磁盘调用返回后才能补判是否超时 | 只读过代码 | #201，store/mod.rs Store::read、Store::close，store/sqlite.rs Db::bounded_until，store/writer.rs close_idle、Writer::connect |
| 请求费用分类与小时读回 | 插件按尝试计价，写线程按请求分类，在同一事务记录金额和小时计数。用请求编号中的时间确定小时，重算沿用实际计价时间。折叠明细时按计价插件快照和计费方式汇总，成功搜索按次数归入小时。补算按请求覆盖。过期明细从可跳转计数中扣除，仍可用欠账输入补齐小时金额和分类。缺少原费用依据的旧欠账保留并报错 。单价设置改动、下载到新价表、费用插件重新运行和程序启动后，写线程按分类索引和花费表主键分批重算明细还在的缺价请求（含部分尝试缺价的），算好的尝试不改，一个请求一个事务，整轮 O(未定价请求数 + 部分请求数 × 尝试数)；仍没价的原样留着，算不成的记错误、下次清理再试。没有计价输入的未定价请求改归部分；明细已清理的不重算，界面按灰色“未定价”计数| 已静态审阅，待实测 | #188、#194、#204，`crates/base/src/store/cost.rs`、`crates/base/src/store/owed.rs`（recost）、`crates/base/src/store/clean.rs`、`tests/cost.rs` cost_of_every_protocol_matches_hand_arithmetic、`crates/base/src/store/writer.rs`、`crates/base/src/store/query.rs` |
| 停机和更新 | 和 new-api 一样分阶段退出，先停接收，给连接 3 秒收尾，再给运行时 1 秒，最后给存储 2 秒处理余项。更新每 200 ms 查看在途请求，最多等 300 秒，避免一直装不上 | 只读过代码 | #135、#162，lib.rs Gateway::shutdown、server.rs serve、store/mod.rs close、update.rs replace。对照 new-api main.go:272 |

### 不照搬的做法

| 做法 | 原因 |
|---|---|
| Redis 名额和租约 | 单进程可用原子计数和守卫归还，无需跨实例协调 |
| 单独给粘性账号排队 120 秒 | 优先换可用账号，所有账号共用等位设置，流式排队保活见并发章 |
| 专用工作线程池 | 已有 Tokio 调度和独立写线程，额外线程会增加常驻内存 |
| 每个账号单独建池 | 同一代理和访问策略下可共享空闲连接，避免重复保留 |
| 上游 HTTP/2 | 现有 HTTP/1 复用已减少新连接，尚未验证代理协商、回退和多路流取消 |

### 没做的和没验证的

| 项目 | 状态 | 原因或边界 |
|---|---|---|
| 慢请求头期限 | 没做 | 本机收益有限，直接启用计时器可能误关空闲长连接 |
| 等待人数上限、并行建连限制、重试抖动、额外正文预算 | 没做 | 没有证据表明这些是瓶颈。等待期限和正文额度按需设置 |
| 更新交接窗口 | 没做 | 在途数归零到安装接手之间仍可能进来新请求，另行处理 |
| 异常退出丢明细 | 只读过代码 | 未测强杀或磁盘持续不可写时的损失量，不保证零丢失 |
| 联网搜索次数计费 | 部分完成：每次尝试的费用 = Token 费 + 搜索次数 × 单价，次数按上游协议的回复数，和转成什么协议给客户端无关 | 重试的每次尝试各算各的，失败但搜过的也收搜索费。DeepSeek 对话内单价为 0，`/alpha/search` 只按独立搜索收一次。没有单价时 Token 费照算，请求记部分，填价后补算。限制：Gemini 免费额度不扣；Gemini 2.5 是否按提问收没核对；Chat 上游只看得出搜过，按 1 次算；队列满折叠进小时汇总的不含搜索费；真实金额没核对。#328，plugins/cost/src/lib.rs、store/cost.rs、tests/cost.rs |
