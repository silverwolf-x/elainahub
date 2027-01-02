# 功能清单：每个功能来自哪里，融进哪个模块

可关的功能是 `plugins/` 下的插件，选路类功能在主程序里。“功能（位置）”列上行是功能名，下行是现在的代码位置。表中“钩子”列是设计阶段的叫法，现在的钩子见架构文档 6.2。

本文手工维护。

**怎么读“来源”。** 链接指向固定的提交和行号。“移植”表示许可证允许改写代码，要保留版权声明。“重写”表示只能学行为，自己实现。“思路”表示只借想法。“依赖”表示直接引用发布的库。“规则”表示按官方文档做。

**代价**是按算法推断的，没有测过。G1 会测全部打开与全部关闭的差值。任何功能在配置里关掉后，每个钩子点只剩一次空列表判断；编译时去掉则完全没有。

## 1. 可插拔的功能

### 客户端模式

| 功能（位置） | 做什么 | 好在哪里 | 来源 | 钩子 | 热路径代价 | 关掉后 | 默认 | 状态 |
|---|---|---|---|---|---|---|---|---|
| `agent-claude-code`<br/>`plugins/agent-claude-code` | 认出 Claude Code：会话、请求类别、模型列表形状 | 会话先看官方请求头，没有才从正文的 `metadata.user_id` 取，不要求用户配置 | [Claude Code 官方文档](https://code.claude.com/docs/en/llm-gateway-protocol.md)，规则<br/>[axonhub `middleware/trace.go:185-213`](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/middleware/trace.go#L185-L213)，移植<br/>[CLIProxyAPI `api/server_routes.go:675-715`](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/api/server_routes.go#L675-L715)，移植 | 身份识别 | 读几个头，最多再取正文一个字段 | 其他客户端 | 开 | 已做 |
| `codex-fidelity`<br/>`plugins/codex-fidelity` | Codex 识别、模型目录、版本门槛和官方登录请求适配 | Codex 的模型目录和别家形状不同，发错就看不到模型 | [codex `src/responses_metadata.rs:187-194`](https://github.com/openai/codex/blob/0b24cbb599bfce78ebcde2736dac3182bdb2e810/codex-rs/core/src/responses_metadata.rs#L187-L194)，思路<br/>[sub2api `handler/openai_codex_models_handler.go:18-130`](https://github.com/Wei-Shaw/sub2api/blob/97961b43669befc1e4f8eb8771405adcc60d889c/backend/internal/handler/openai_codex_models_handler.go#L18-L130)，思路<br/>[sub2api `routes/gateway.go:86`](https://github.com/Wei-Shaw/sub2api/blob/97961b43669befc1e4f8eb8771405adcc60d889c/backend/internal/server/routes/gateway.go#L86)，思路 | 身份识别 | 每请求读几个头 | 其他客户端 | 开 | 已做 |

### 凭据

| 功能（位置） | 做什么 | 好在哪里 | 来源 | 钩子 | 热路径代价 | 关掉后 | 默认 | 状态 |
|---|---|---|---|---|---|---|---|---|
| `cred-client-login`<br/>`crates/proxy/src/client_login.rs` | 用客户端自带的登录访问官方 | 凭据只经过内存，只发给官方主机，合规边界最清楚 | [OpenAI 官方文档](https://learn.chatgpt.com/docs/enterprise/connect-to-a-gateway#sign-in-with-chatgpt-through-a-gateway)，规则 | 凭据端口 | 每次尝试检查一次来源 | API 密钥照常可用 | 开 | 已做 |

### 协议转换

见 [PROTOCOLS.md](../PROTOCOLS.md)：做到哪一步、测到什么程度、抄了谁的源码。

- **模型画的图给 Claude、Codex 客户端**。图与签名按记录原子存储。Messages 和带 codex User-Agent 的 Responses 客户端收到本机或限时授权链接；仅 Messages 输入转协议时还原助手消息里的同源图，图过期后用文字占位。见 [PROTOCOLS.md](../PROTOCOLS.md) 第 2、3 节，计划见 docs/plans/114-claude-images.md

### 选路

设置保存后对新请求生效，无需重启。数字可选常用值或自定义整数。

- **账号隔离**。客户端 Cookie 从不发给上游。Codex 轮次状态只回给签发它的出站身份，来源未知时删除。
- **客户端特征适配**。`claude_adaptation` 和 `codex_adaptation` 默认开，只给官方 Claude、Codex 登录账号发往对应官方地址的生成请求补客户端特征，真实官方客户端透传；新标识按本机密钥和账号编号生成，不搬运被隐私过滤删掉的值。
- **转发 → 账号选择**。等空位的时间默认不限（0 秒），账号名额和正文额度共用。
- **转发 → 失败与超时**。最大尝试次数默认不限（0 次），包含首次。等上游响应默认 600 秒，内容后流式空闲默认 180 秒。渠道可跟随全局或指定秒数，设 0 关闭对应限制。结果不明时默认报错，非流式请求可开启一次重发。
- **转发 → SSE 保活和流式时限**。从收到请求起，默认 60 秒先发送 SSE 响应头，每隔 30 秒保活。等首字时，上游连续 300 秒无字节或请求达到 600 秒绝对时限即结束。各项可单独调节，设 0 关闭对应计时。
- **高级**。单个请求正文和请求正文总上限均以 MiB 计，默认不限（0）。只限制上传。总额度不足时排队，默认内存占用随并发正文总量增长。

| 功能（位置） | 做什么 | 好在哪里 | 来源 | 钩子 | 热路径代价 | 关掉后 | 默认 | 状态 |
|---|---|---|---|---|---|---|---|---|
| 核心 `sticky_minutes`<br/>`crates/base/src/routing/sticky.rs` | 同一会话回到同一上游 | 提示词缓存只在同一处命中。只影响首选，不影响重试 | [gpt-load `gateway/affinity.go:19-91`](https://github.com/tbphp/gpt-load/blob/d10066049c55db8bf4648ac39dac28ca4f0d2a9e/internal/gateway/affinity.go#L19-L91)，移植<br/>[axonhub `biz/request.go:2130-2153`](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/biz/request.go#L2130-L2153)，移植 | rank、done | 一次哈希查找 | 按层和权重选 | 开 | 已做 |
| `scene`<br/>`plugins/scene` | 标题、摘要这类小请求走便宜模型 | 按官方请求头分类，不猜 | [Claude Code 官方文档](https://code.claude.com/docs/en/llm-gateway-protocol.md)，规则 | inbound | 查一次表 | 全部请求用原来的模型 | 开 | 已做 |
| 核心 `quota_percent`<br/>`crates/base/src/routing/route.rs` | 显示 5 小时和 7 天额度，按最近 10 段官方价和总涨幅估算 Codex、Claude 整份额度，显示下界或参考同套餐账号，快用完时少选它 | 参考 claude-terminal 的 `limits` 和 magpie 的 `window_spend`。从每次响应头里还原，不额外发请求。“快用完时少选”是我们自己加的，只在同层还有别家时生效 | [cpamp `usage/claude_quota_headers.go:194-211`](https://github.com/cpamp-hq/cpamp/blob/0b7a8c15a198f840da35a5f7fcde92069b270585/apps/manager-server/internal/usage/claude_quota_headers.go#L194-L211)，移植<br/>[ccLoad `util/classifier.go:778-810`](https://github.com/caidaoli/ccLoad/blob/86c91c586a019be2e9c5486e4844c08ce328b5f3/internal/util/classifier.go#L778-L810)，移植 | head、rank | 读几个头，一次原子写 | 额度用尽后的冷却照常，它在核心里 | 开 | 已做 |
| 核心 `retry_empty`<br/>`crates/proxy/src/lib.rs` | 成功但没内容时换一家 | 空回复不算提交，所以还能换一家，客户端无感 | [axonhub `pipeline/empty_response.go:29-75`](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/llm/pipeline/empty_response.go#L29-L75)，重写<br/>[9router `services/emptyFailover.js:152-197`](https://github.com/decolua/9router/blob/e6214d74f5830fb8f2301cdf449d471031f0e154/open-sse/services/emptyFailover.js#L152-L197)，移植 | attempt_end | 提交前一次判断 | 空回复原样给客户端 | 关 | 已做 |
| 账号的并发和每分钟上限<br/>账号设置 `concurrency`、`rpm`（`crates/base/src/accounts/mod.rs`） | 每个上游的并发和每分钟上限 | 不等上游报 429 就先排开 | [axonhub `orchestrator/channel_limiter.go:69`](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/orchestrator/channel_limiter.go#L69)，移植<br/>[axonhub `orchestrator/channel_request_tracker.go:48-64`](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/orchestrator/channel_request_tracker.go#L48-L64)，移植 | rank | 一次原子加减 | 不限 | 关 | 已做 |
| 核心 `claude_adaptation`、`codex_adaptation`<br/>`crates/base/src/forward/adapt.rs` | 给官方 Claude、Codex 登录账号发往对应官方地址的生成请求补官方客户端特征：头、身份句、按账号的 user_id、工具名前缀和 `?beta=true`。只对非官方客户端，第三方和 API 密钥不改 | 让官方后端把网关的登录账号请求当成官方 CLI。标识按账号派生，换账号换一组，不复用被隐私删掉的客户端值 | [#191](https://github.com/silverwolf-x/elainahub/issues/191)，规则<br/>[axonhub `anthropic/claudecode/outbound.go:21-48`](https://github.com/looplj/axonhub/blob/f444826/llm/transformer/anthropic/claudecode/outbound.go#L21-L48)，重写<br/>[axonhub `openai/codex/outbound.go:306-396`](https://github.com/looplj/axonhub/blob/f444826/llm/transformer/openai/codex/outbound.go#L306-L396)，重写<br/>[CLIProxyAPI `helps/claude_device_profile.go`](https://github.com/router-for-me/CLIProxyAPI/blob/d7cf8b6/internal/runtime/executor/helps/claude_device_profile.go)，思路<br/>sub2api 只对登录账号且非 Claude Code 客户端做，条件对照见 #191 | 无，核心转发 | 没命中时每次尝试两次 O(1) 判定，命中才改正文（时间 O(正文)）和头 | 客户端请求原样发 | 开 | 已做 |

### 降智

| 功能（位置） | 做什么 | 好在哪里 | 来源 | 钩子 | 热路径代价 | 关掉后 | 默认 | 状态 |
|---|---|---|---|---|---|---|---|---|
| 核心：事实<br/>`crates/base/src/store/parse.rs` | 记录每次尝试的模型、推理强度等事实 | 响应头、流内的头、正文三处都读，改一处藏不住 | [codex `sse/responses.rs:207-226`](https://github.com/openai/codex/blob/0b24cbb599bfce78ebcde2736dac3182bdb2e810/codex-rs/codex-api/src/sse/responses.rs#L207-L226)，移植<br/>[codex-retry-gateway `gateway.mjs:445-474`](https://github.com/nonononull/codex-retry-gateway/blob/ef7fc5a0f9da125b91431cd99bcf6fd9387a53b2/gateway.mjs#L445-L474)，重写 | head、event、done | 读几个字段 | 转发和用量 | 开 | 已做 |
| 核心：往返头<br/>`crates/base/src/store/redact.rs`、`crates/base/src/store/writer.rs` | 记录往返四个方向的头 | 稳定部分只存一次，四个方向只多 863 字节 | [GoModel `requestlog/entry_capture.go:54-72`](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/requestlog/entry_capture.go#L54-L72)，移植<br/>[axonhub `orchestrator/request_execution.go:66-86`](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/orchestrator/request_execution.go#L66-L86)，移植 | inbound、head、event、attempt_end、done | 每个头分档一次，敏感头算一次 HMAC | 用量和事实 | 开 | 已做 |
| `model-check`<br/>`plugins/model-check` | 发现服务器换了模型 | 官方客户端用的就是这个办法，不花额外请求 | [codex `session/mod.rs:5619-5657`](https://github.com/openai/codex/blob/0b24cbb599bfce78ebcde2736dac3182bdb2e810/codex-rs/core/src/session/mod.rs#L5619-L5657)，移植<br/>[chatgpt-route-inspector `core/assessment.ts:24-28`](https://github.com/Liu-Bot24/chatgpt-route-inspector/blob/e674207f35838d564b8c6a7742f5c3367cbbc643/src/core/assessment.ts#L24-L28)，重写 | 检测器 | 无，后台运行 | 全部转发 | 开 | 已做 |
| `ft-fingerprint`<br/>无（报告导入已删；主动检测见 `plugins/model-fingerprint`） | 导入指纹检测报告（已删，理由见 docs/plans/66） | 靠模型选数的习惯认模型，不信它自报的名字 | [lm-detector `src/lib.rs:164-182`](https://github.com/Ikaleio/lm-detector/blob/8256f190c9cccb72e16ad0d2827e057644f657df/sdk/rust/src/lib.rs#L164-L182)，思路<br/>[lm-detector `src/lib.rs:236-243`](https://github.com/Ikaleio/lm-detector/blob/8256f190c9cccb72e16ad0d2827e057644f657df/sdk/rust/src/lib.rs#L236-L243)，思路 | 结论接口 | 无 | 全部。探测由外部程序发起 | 关 | 未做 |

### 记账

| 功能（位置） | 做什么 | 好在哪里 | 来源 | 钩子 | 热路径代价 | 关掉后 | 默认 | 状态 |
|---|---|---|---|---|---|---|---|---|
| `cost`<br/>`plugins/cost` | 算出每个请求花多少钱 | 先把用量归成互斥的几类再乘价格，不会重复算 | [gpt-load `pricing/quote.go:66-143`](https://github.com/tbphp/gpt-load/blob/d10066049c55db8bf4648ac39dac28ca4f0d2a9e/internal/pricing/quote.go#L66-L143)，移植<br/>[gpt-load `pricing/quote.go:165-174`](https://github.com/tbphp/gpt-load/blob/d10066049c55db8bf4648ac39dac28ca4f0d2a9e/internal/pricing/quote.go#L165-L174)，移植<br/>[GoModel `usage/cost.go:177-235`](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/usage/cost.go#L177-L235)，思路 | 写线程 | 无，在写线程算 | 用量照记，没有金额 | 开 | 已做 |
| `bodies`<br/>`plugins/bodies` | 保存失败请求的正文，方便排查 | 只存提交前就失败的，做法来自 CLIProxyAPI。按内容分块去重来自 axonhub，放第二版 | [axonhub `biz/request_body_chunks.go:70-117`](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/biz/request_body_chunks.go#L70-L117)，移植<br/>[CLIProxyAPI `middleware/request_logging.go:68-74`](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/api/middleware/request_logging.go#L68-L74)，移植<br/>[CLIProxyAPI `middleware/response_writer.go:406`](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/api/middleware/response_writer.go#L406)，移植 | attempt_end、done | 不延长请求体的寿命。脱敏和压缩在写线程 | 日志没有正文 | 开 | 已做 |

说明：

- 往返头记录的体积是实测，设计阶段原型测得，见架构文档 15.4。
- `cred-client-login` 默认编译进来，但要你添加客户端自带登录的账号 才会用到。
- 客户端特征适配的独立开关默认关闭，可在“插件 → Codex 客户端能力 → 设置”编辑，文件位置是 `[feature.codex-fidelity]`。插件默认开启。用例见 `tests/client_adaptation.rs`，真实登录账号尚未验证。适配版本号写在常量里。
- axonhub 的 `llm/` 目录是 LGPL-3.0，其余部分是 Apache-2.0，所以同一个仓库会同时出现“移植”和“重写”。
- 界面 `ui/` 也能整个去掉，思路来自 GoModel 的轻量控制台。

## 2. 核心里借鉴的机制

这些不做成开关，因为关掉只会出错或变慢。

| 机制 | 好在哪里 | 来源 | 所在位置 |
|---|---|---|---|
| 一个字段的字节替换 | 只改 `model`，其余字节不动，签名和缓存都不坏 | [aisix `src/model_echo.rs:81-124`](https://github.com/api7/aisix/blob/b2a819c6de0397f732b21733a197ca19da1e701b/crates/aisix-proxy/src/model_echo.rs#L81-L124)，移植<br/>[GoModel `server/messages_native.go:205`](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/server/messages_native.go#L205)，思路 | `crates/base/src/forward/scan.rs`、`crates/base/src/forward/upload.rs` |
| 关闭自动解压 | 流原样通过，不多一次解压和缓冲 | [olla `olla/service.go:174-205`](https://github.com/thushan/olla/blob/d1935161ab266985777d53b67452ec9538e3c972/internal/adapter/proxy/olla/service.go#L174-L205)，思路 | `crates/base/src/forward/outgoing.rs` |
| 判定结果是一个值 | 范围、是否重试、冷却到何时、规则编号，日志能指到一行 | [gpt-load `health/decision.go:70-80`](https://github.com/tbphp/gpt-load/blob/d10066049c55db8bf4648ac39dac28ca4f0d2a9e/internal/health/decision.go#L70-L80)，移植 | `crates/base/src/routing/rules.rs` |
| 渠道自己定重试的状态码 | 上游回错状态码时用户改下一步，不等发版 | [axonhub `orchestrator/retry.go:35-60`](https://github.com/looplj/axonhub/blob/f444826/internal/server/orchestrator/retry.go#L35-L60)，移植<br/>[magpie `gateway/retry_rules.go:72-86`](https://github.com/yetone/magpie/blob/3c6f0fc/internal/gateway/retry_rules.go#L72-L86)，移植 | `crates/base/src/routing/rules.rs` steer、`crates/proxy/src/lib.rs` fail |
| 失败分类枚举 | 一处分类，全程通用 | [bifrost `schemas/failureclass.go:20-55`](https://github.com/maximhq/bifrost/blob/d53e3f8fb720b9b76f874bcc62a0af2173301482/core/schemas/failureclass.go#L20-L55)，移植 | `crates/base/src/routing/rules.rs` |
| 从错误正文读恢复时间 | 有的厂商不给头，只在正文里写何时恢复 | [pansy `src/upstream.rs:246-325`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/upstream.rs#L246-L325)，移植 | `crates/base/src/routing/rules.rs` |
| 提交点 | 先扣住前导事件，出错还能换上游 | [claude-code-hub `stream-gate/stream-content-gate.ts`](https://github.com/ding113/claude-code-hub/blob/9c7e4ea8cdd9bafa10e7cfafc60e94c48016d9e4/src/app/v1/_lib/proxy/stream-gate/stream-content-gate.ts)，移植<br/>[gpt-load `gateway/encrypted_recovery.go:48`](https://github.com/tbphp/gpt-load/blob/d10066049c55db8bf4648ac39dac28ca4f0d2a9e/internal/gateway/encrypted_recovery.go#L48)，思路 | `crates/base/src/forward/tap.rs`、`crates/proxy/src/lib.rs` |
| 别名、分组、转移链合成一个概念 | 用户只学“模型”一个词 | [GoModel `virtualmodels/types.go:53`](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/virtualmodels/types.go#L53)，思路 | `crates/base/src/routing/route.rs` |
| 记下选择的原因 | 每条请求都写明为什么选它、跳过了谁 | [metapi `services/tokenRouter.ts:2093`](https://github.com/cita-777/metapi/blob/672577f81095e44364b10a56912ecf02f363d763/src/server/services/tokenRouter.ts#L2093)，思路 | `crates/base/src/routing/route.rs` |
| 网址里的模型名和密钥 | Gemini 不把模型名放在正文，四种协议的入口都由核心解析 | [agentgateway `types/detect.rs:171-201`](https://github.com/agentgateway/agentgateway/blob/86fef7a4034564027111ff532c3616bde0888550/crates/llm/src/types/detect.rs#L171-L201)，思路<br/>[CLIProxyAPI `config_access/provider.go:65-84`](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/access/config_access/provider.go#L65-L84)，思路 | `src/server.rs` |
| 结束事件后短等用量 | 有的上游最后才报用量，不等就漏记。客户端不受影响 | [axonhub `orchestrator/stream_lifecycle.go:16-37`](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/orchestrator/stream_lifecycle.go#L16-L37)，移植 | `crates/base/src/forward/relay.rs` |
| 上游可以压缩回复 | 省上游到网关的流量，请求头更接近客户端。网关自己解开读用量 | [CLIProxyAPI `helps/response_decode.go:40-155`](https://github.com/router-for-me/CLIProxyAPI/blob/ca3da71e2d62c4a08c41539b24cbb854a0c85db5/internal/runtime/executor/helps/response_decode.go#L40-L155)，思路<br/>[agentgateway `compression/mod.rs:122-165`](https://github.com/agentgateway/agentgateway/blob/5bf338eea1709e5c0938a6decdda0af548fa32d8/crates/agentgateway/src/http/compression/mod.rs#L122-L165)，思路 | `crates/base/src/forward/encoding.rs` |
| 配置原子写，备份失败就不保存 | 写一半断电也不丢配置 | [ccx `config/config_loader.go:641-665`](https://github.com/BenedictKing/ccx/blob/8a53a09f23ac2bc19e714ec7a3c347dc785c962c/backend-go/internal/config/config_loader.go#L641-L665)，移植<br/>[ccx `config/config_file.go:51-103`](https://github.com/BenedictKing/ccx/blob/8a53a09f23ac2bc19e714ec7a3c347dc785c962c/backend-go/internal/config/config_file.go#L51-L103)，移植 | `crates/base/src/config/file.rs`、`crates/base/src/config/disk.rs` |
| 厂商怪癖用数据写 | 加渠道不改代码 | [pansy `src/quirks.toml`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-core/src/quirks.toml)，思路 | `channels/` |
| 有界队列，满了只丢记录 | 慢盘不拖请求，丢多少看得见 | [aisix `src/log_writer.rs:56-110`](https://github.com/api7/aisix/blob/b2a819c6de0397f732b21733a197ca19da1e701b/crates/aisix-obs/src/log_writer.rs#L56-L110)，移植<br/>[GoModel `requestlog/logger.go:60-88`](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/requestlog/logger.go#L60-L88)，移植 | `crates/base/src/store/mod.rs` |
| 字节预算，失败记录留额度 | 大记录撑不爆内存，出事时的记录最不容易丢 | [codex-proxy-rs `postgres/execution_buffer.rs:21-100`](https://github.com/zyycn/codex-proxy-rs/blob/f292d403b49d8739a429bc8ee1ca1f1d588b889e/backend/crates/gateway-store/src/postgres/execution_buffer.rs#L21-L100)，移植 | `crates/base/src/store/mod.rs` |
| 失败批逐条重试 | 一条坏记录不拖垮整批 | [GoModel `requestlog/store_sql.go:339-370`](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/requestlog/store_sql.go#L339-L370)，移植 | `crates/base/src/store/writer.rs` |
| 请求头默认显示，只遮凭据 | 排查时看得到原值，凭据按头名、网关见过的密钥和值的样子三道拦 | [axonhub `httpclient/utils.go:272-360`](https://github.com/looplj/axonhub/blob/2096d872ab9ffacb235f38f55bd6feaa490e75f8/llm/httpclient/utils.go#L272-L360)，思路<br/>[CLIProxyAPI `util/provider.go:232-248`](https://github.com/router-for-me/CLIProxyAPI/blob/ca3da71e2d62c4a08c41539b24cbb854a0c85db5/internal/util/provider.go#L232-L248)、[`util/secret_redaction.go:8-35`](https://github.com/router-for-me/CLIProxyAPI/blob/ca3da71e2d62c4a08c41539b24cbb854a0c85db5/internal/util/secret_redaction.go#L8-L35)，思路<br/>[GoModel `requestlog/header_redaction.go:1-60`](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/requestlog/header_redaction.go#L1-L60)，移植 | `crates/base/src/store/redact.rs` |
| 中断也有记录 | 流被丢弃时由守卫补记 | [aisix `src/lib.rs:1113-1160`](https://github.com/api7/aisix/blob/b2a819c6de0397f732b21733a197ca19da1e701b/crates/aisix-proxy/src/lib.rs#L1113-L1160)，移植 | `crates/base/src/forward/relay.rs` |
| 钩子出错只停那个功能 | 一个模块的错不影响其他 | [respan-gateway `src/lifecycle.rs:90-94`](https://github.com/respanai/respan-gateway/blob/1bfda572988ff062ee9ffe11ce168514a0b6d48f/crates/core/src/lifecycle.rs#L90-L94)，移植 | `crates/base/src/plugins/instance.rs` |
| 依赖方向双向检查 | 边界靠 CI 守，不靠自觉 | [codex-proxy-rs `tests/architecture.rs:566-661`](https://github.com/zyycn/codex-proxy-rs/blob/f292d403b49d8739a429bc8ee1ca1f1d588b889e/backend/apps/gateway/tests/architecture.rs#L566-L661)，移植 | 未做 |
| 热路径分配次数设上限 | 变慢时 PR 就失败，不受 runner 噪声影响 | [GoModel `streaming/sse_line_endings_test.go:180-186`](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/streaming/sse_line_endings_test.go#L180-L186)，思路 | 未做 |
| 冷代码按体积优化，记录体积变化 | 程序变小，热路径不变慢 | [nsh `Cargo.toml:750`](https://github.com/longbridge/nsh/blob/e89cf5ff3eede5eb614814305775af6fe3307ca0/Cargo.toml#L750)，思路 | 未做 |
| 兼容表由测试生成 | 文档不会和行为脱节 | [pansy `tests/compat.rs`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/tests/compat.rs)，移植 | 未做 |

## 3. 看过，决定不做

| 功能 | 出处 | 理由 |
|---|---|---|
| 折叠续写 | CodexCont、codexcomp、cpa-plugin-codexcomp | 对 GPT-5.6 的 192 次自测收益为 0，还要缓冲答案 |
| 命中就重试 | codex-retry-gateway | 重复计费，把成功变成失败 |
| turn-state 采集和注入 | ccodex-sleep-state | 违反官方约定，GPL-3.0 |
| 固定考题测降智 | codex-candy-eval | 题目和答案已公开 |
| 为签名攒住推理 | axonhub | 首个推理内容从 1 秒变 46 秒，自报 |
| 伪造 thinking 签名 | axonhub | 下一轮整段推理被丢弃 |
| 请求路径上写库 | axonhub、codex-proxy-rs | 延迟的来源 |
| 子进程插件协议 | codex-proxy-rs | 九版协议，兼容表 55 行 |
| 预编译 runner 再链接的打包方式 | nsh | 解决的是桌面应用打包，网关用不上 |
| Cargo 分支 | huacnlee/cargo | 主要省多工作区的磁盘，托管 runner 每次都是新机器 |
| 语义缓存、上下文压缩 | bifrost、headroom | 答错或破坏提示词缓存 |

## 4. 怎样加一个新功能

1. 在 `plugins/<id>/` 下写 `Cargo.toml`、`plugin.toml` 和 `src/lib.rs`，例子见 `plugins/sample`。
2. 只实现需要的钩子。要存数据就在清单里声明表。
3. 在根 `Cargo.toml` 加依赖和同名特性；要编进主程序再写进 `default`。

## 用户定下的规则
- 只按官方美元价计价，不用倍率。渠道倍率 `price_permille` 已去掉，
- 价格从 models.dev v2 同步（`cost`，定时更新，只收各家官方文本模型，内嵌一份垫底；来源没有的旧型号用内嵌那份里最后的价）。单价异常的型号沿用旧价，用户点“用新价”才换。手写价格优先于价表。
- 模型页每家里按发布日期从新到旧排，没有日期的排最后。日期和价格来自同一份数据。
- 模型名按官方名归类。客户端用官方名或原名都能请求，计价用官方名。
- 去掉没有意义的确认框。能撤销的直接做，再给“撤销”；只有删数据和作废密钥才确认。
- 不要接入指南。不要 GPT-5.5 降智检测（`ft-lattice`）。
- 管理页只有网页一套，不为桌面端另写一遍。
- 占用保持很低。动画只用 CSS 的 transform 和 opacity，并遵守 prefers-reduced-motion。
