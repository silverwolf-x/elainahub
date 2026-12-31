# Pi 经网关访问 Claude 的实现与验收

基线为 `dev` 的 `f8b732e8`。这里的 Pi 指用 elainahub 访问密钥向网关发推理请求的客户端。Claude 凭据归网关账号所有。Pi 自身向厂商执行 `/login` 发生的授权页错误，要到 Pi 的登录实现定位。

## 事实与交付边界

- #191 附的是 Claude CLI 成功返回 200 的请求。#183 结案时把官方客户端特征适配留在 #191。#205 的 Pi 事件是 Responses 转 Messages 后缺联网搜索。三者均未提供此次 Pi 请求的第一次上游失败响应。[原始请求](https://github.com/silverwolf-x/elainahub/issues/191) · [#183 结案](https://github.com/silverwolf-x/elainahub/issues/183#issuecomment-8223417260) · [#205 结案](https://github.com/silverwolf-x/elainahub/issues/205#issuecomment-8223419902)
- 假设 A 是凭据或计费权益限制，假设 B 是网关翻译错误，假设 C 是入口访问密钥、本地配置或模型选路失败。交付时必须指出本次复现命中哪一项。即使以前有成功记录，也要分别确认此次请求的入口协议、目标账号种类以及出站状态。[Pi 有过成功的订阅调用](https://github.com/earendil-works/pi/pull/13015) · [Pi 的模型版本错误样例](https://github.com/earendil-works/pi/issues/11989)
- 目标一是让操作员能为 Pi 选择提供商允许的 Messages 服务并完成工具调用。目标二是让网关遇到针对客户端的明确拒绝时停止这次请求、解释原因，并保护该账号在其他获准客户端上的可用性。订阅用量和按量 API 费用分别核算，切换账单来源由操作员在网关现有配置中明确选择。

## 同业源码如何影响实现

| 项目 | 可验证的行为 | 采纳的决定 |
| --- | --- | --- |
| Magpie（yetone/magpie） | 固定版本以 Claude Code 自己的登录失败信号区分须重新登录和暂时不能刷新，拒绝标记随该份凭据失效。它还按 Messages 的工具 ID 验证请求与工具结果配对。[登录失败分类](https://github.com/yetone/magpie/blob/2cd4f5c330c40ec4e31f9fae2fd7243bd47a0ac7/internal/provider/claude_auth.go) · [工具配对测试](https://github.com/yetone/magpie/blob/2cd4f5c330c40ec4e31f9fae2fd7243bd47a0ac7/internal/gateway/anthropic_tool_pairing_test.go) | 保留拒绝原因及影响范围，给实际工具回合做断言，不把一次不兼容的请求标成账号整体失效。 |
| AxonHub | Claude Code 有单独的出站适配器。用户仍报告渠道测试被上游拒绝，#1280 更新了文档。[源码](https://github.com/looplj/axonhub/blob/877525024e510bb521ba8d3cfbbb38560ecaa28e/llm/transformer/anthropic/claudecode/outbound.go) · [问题](https://github.com/looplj/axonhub/issues/1277) · [维护状态](https://github.com/looplj/axonhub/pull/1280) | 登录成功、探测成功、Pi 推理成功分别记录，不能互相代替。 |
| sub2api | 分组可限制客户端，备用分组显式配置。服务能单独识别凭据仅限 Claude Code 的上游拒绝。[分组测试](https://github.com/Wei-Shaw/sub2api/blob/0cc9f5da4aadcc557fd0dad2be1b2b3e73ad12df/backend/internal/handler/gateway_handler_claude_code_fallback_test.go#L168) · [错误分类](https://github.com/Wei-Shaw/sub2api/blob/bc026cca91877a4a5d252628797b412952cbc54d/backend/internal/service/gateway_service.go#L464-L491) | 将请求适用范围的拒绝和凭据失效分开，禁止因此惩罚整号。沿用现有选路，不加自动转付费的规则。 |
| new-api | Claude 适配器用 API key 请求 Messages。[认证实现](https://github.com/QuantumNous/new-api/blob/2bd23b463c1d5d390d812975a8cf4e168361ae46/relay/channel/claude/adaptor.go#L105-L120) | Pi 经普通 API key 渠道应能作为独立对照；用同一条用户消息验证同协议和跨协议两个入口。 |

Magpie 在该版本启动真正的 Claude Code 进程。它把调用方的工具暴露为 MCP 工具，向调用方返回工具调用；下一条 HTTP 请求带来对应结果时，同一进程继续当前轮次。会话取消、进程存活和调用 ID 配对因此都属于这个方案的实现成本。[Magpie 订阅适配器](https://github.com/yetone/magpie/blob/2cd4f5c330c40ec4e31f9fae2fd7243bd47a0ac7/internal/gateway/claude_subscription.go#L3-L28)

**凭据归属决定实现路径。** Anthropic 的公开说明要求第三方产品采用 API key 或支持的云服务。另一种明确列出的用法是运行未经修改的官方 Claude Code，让每个最终用户通过官方流程用自己的凭据登录并承担用量，保留所有内建认证选项。Magpie 的源码证明工具桥接可以实现；它没有证明任意 Pi 请求都享有订阅内额度。网关共享订阅凭据池不能作为该模式的凭据来源。[官方说明](https://code.claude.com/docs/en/legal-and-compliance)

## 个人订阅执行模式（独立功能 PR）

1. 在网关外提供单用户、可禁用的本机适配服务，仅监听 loopback。沿用网关现有自定义 Messages 渠道连接该服务。协议翻译继续由现有插件处理。用户显式选择这个渠道，并自行在原版 Claude Code 中登录。网关只保存本机适配服务的访问配置，既不接收订阅令牌，也不扫描登录文件。管理员应能看见该请求由本机 Claude Code 执行、费用由该用户的厂商账号承担。
2. 第一版只接收 Messages 文本和显式声明的调用方工具。将输入映射为官方 CLI 支持的结构化输入，将输出事件映射回 Messages 内容块、用量和终止事件。在首次上游调用前拒绝未实现的输入块。仅向该轮暴露 Pi 声明的工具，隔离工作目录，禁用自动执行本机命令和文件工具；所有 Pi 工具由 Pi 执行。以真实 CLI 支持的权限设置通过工具隔离验收后才启用。
3. 以本机调用方和会话标识隔离进程。维护当前待回填的工具调用 ID；收到结果后只恢复其所属进程。跨会话、未知 ID 和重复回填返回明确错误。进程退出、客户端取消或网关停机须解除等待并回收其子进程。限制并发进程数和闲置时间，达到上限返回忙碌错误；已出首个事件的请求不得自动重放。并发和超时的初始实现取单进程、单活动回合、闲置五分钟，作为首版保守默认值写入功能 PR。
4. 单独的真实验收必须使用 Pi、用户自行登录的原版 CLI 和限定的模型。先完成空工具文本回合，再完成一次只读工具往返并检查 ID、终止事件和回合数；取消等待中的工具调用后检查子进程回收。保留一份禁用本机执行后相同只读工具正常由 Pi 执行的记录。记录厂商实际返回的拒绝或计费信息，无法观测的额度归类写未知。另一个 API key 对照成功不能替代本项。该功能分支独立于下面的错误分类 PR。

## 没有说明的 429

Pi 经 Responses 入口使用 Claude 登录账号时，在 v0.2.5-beta.4（含 #237，特征适配默认关）上仍能遇到上游 429。这种 429 不带 `anthropic-ratelimit-unified-*` 头，正文说明只有上游原词 `Error`，网关没有改写。它不含 R36、R37 的明示短语，按 R22 处理。原因未定：可能是用途或计费限制、临时限流，也可能是出站请求的差异。别的客户端成功过，不能证明当前凭据有效，也不能证明用途受限。

同业做法：

- sub2api 把没有重置时间的 Anthropic 429 当作“可能不是真实限流”，只短时回避账号，不断言原因。[源码](https://github.com/Wei-Shaw/sub2api/blob/0cc9f5da4aadcc557fd0dad2be1b2b3e73ad12df/backend/internal/service/ratelimit_service.go#L1354-L1365)
- AxonHub 的 Claude Code 出站默认补官方客户端特征，所以它的成功不能说明原样转发也会被接受。[源码](https://github.com/looplj/axonhub/blob/2096d872ab9ffacb235f38f55bd6feaa490e75f8/llm/transformer/anthropic/claudecode/outbound.go)

定位要在隔离的便携版网关里做：只加载一个登录账号，不配别的候选，特征适配保持关闭。用同版 Pi、同一模型和合成输入，Messages 与 Responses 各发一次，每次最多 64 输出 token，不重试。R22 会冷却账号和模型，第二次发送前要等冷却结束，并核对两次都真正发到了上游。只有 Responses 失败时，才比对出站字段并修转换。两次都失败只能排除“仅跨协议转换出错”，不能单凭这一点断定用途受限。

## 手填 OAuth 令牌和 PI-Desktop 对齐

PI-Desktop 0.25.2 的网页登录和手填 Key 最后走同一个发送函数：Key 里含 `sk-ant-oat` 就只发 `Authorization: Bearer` 和 OAuth beta，不看渠道地址。网关原先只在保存时、只在官方渠道里认这种令牌，自定义地址和换过值的环境变量会把它当 API 密钥发进 `x-api-key`，也不带 OAuth beta。现在发送和检测都按令牌本身认，刷新令牌在发送前一律拒绝，入口规则见 [04](04-login-import.md#官方渠道的登录和粘贴)。

PI 还会把 User-Agent 换成 `claude-cli`、加 `x-app: cli` 和官方身份句。网关对应的是默认关闭的 `claude_adaptation`，这里不改它，也不把这处差异当成上面 429 的原因。

## 编码顺序

1. **从第一条尝试判定故障位置。** 用现有请求详情查看入口、目标协议、账号类型、请求来源、首次尝试的状态和机器错误码。复制经脱敏的短错误类别即可。入口 401 且无上游尝试，检查 Pi 使用的网关密钥；无候选且无出站，检查该密钥可见模型及渠道；上游普通 401 按原有刷新规则处理；上游明确限制客户端或计费权益，走第 2 步；仅 Responses 失败、Messages 对照成功，走第 4 步。上游 429、普通 403、余额不足、连接中断各自维持原分类。缺这次请求时仍可编码并验证下述有公开样例的行为，PR 中标为待 Pi 实例复核。
2. **明确的上游限制先于通用 4xx 判定。** 在 `src/routing/rules.rs` 的 `Facts` / `RULES` 中复用已解析的 codes 与 message；适用范围限 `AccountKind::Claude`、生成请求以及有上游拒绝依据的 4xx。为上游明确表达「此 OAuth 凭据仅限 Claude Code」及「第三方需独立用量」的已核实错误分别记录原因。精确匹配稳定错误码，缺少错误码时只接受已知完整特征短语；泛词 OAuth、Claude、额度或单个 403 都不能命中。给规则分配未使用的稳定编号，放在 R20/R21/R23 和 R35/R31/R34 前、已提交和传输错误之后；结果为 `Scope::None / Next::Stop / cool=None`。不刷新、不重放、不冻结账号，不创建失败后的隐式付费候选。真实凭据过期仍可刷新一次；明确的模型版本错误保留厂商说明并指导核对实际客户端版本。
3. **复用错误出口。** `src/forward/proxy.rs` 的 `fail` 已通过 `classify`、`punish`、`end` 和 `Next::Stop` 返回首次上游错误。复核首次 HTTP 失败以及 `src/forward/relay.rs` 的 `Log::rejection` 对 SSE 错误的记录。客户拿到原入口协议能读取的终止错误；请求详情的规则说明用 `ui/locales/gateway.zh.toml` 与 `gateway.en.toml` 的同一编号，保留原始状态及脱敏原因。已发数据时不另起请求。核对 `src/accounts/mod.rs::ask_hi` 的直接 `rules::bad_key` 路径，如同一明示拒绝会触发 `refused`，与正常转发共享识别条件，显示探测失败原因；普通 API key 的检测及 OAuth 刷新接口保留各自契约。
4. **跨协议差异只有在可重放的样例上改。** 从 Pi 的最短失败请求提取模型、消息、一个无副作用工具、流式开关和出错字段，使用合成内容重建。把同一语义分别发往 Messages 和 Responses。网关若在发出前拒绝，定位转换错误；若出站后只有跨协议失败，比对操作名、参数 schema、调用 ID、工具结果以及最终停止事件。根据首个不同字段，仅改 `plugins/translate/src/responses.rs` 或 Messages 方向实际负责该字段的编解码函数；沿用已有工具调用 ID 和错误映射。两条都被上游明确拒绝时不修改翻译插件。正常的 `HeaderSet::apply` 已区分 Messages API key 与 Claude Bearer，并为后者合并 OAuth beta。不得以生成 CLI 身份、伪造用户或会话标识来取得第三方调用资格。
5. **把支持的接入路径交给用户。** 在现有网关建可访问目标模型的官方 API key 或获许可的兼容服务渠道，使用已有客户端密钥及模型映射将测试模型限定到该渠道。在 Pi 使用自定义 provider，配置本网关地址、适配器及测试模型，密钥经环境变量引用。先测 Messages 入口，再以实际 Pi 请求采用的入口复测。明示拒绝时指出可选方案及计费来源；保持用户原先选择，用户另行选择付费渠道后才发送下一条请求。

## Pi 配置与对照请求

用独立的自定义 provider ID（例如 `elaina-test`），避免 Pi 优先从内置提供商已保存的登录信息取凭据。配置文件的 `providers.elaina-test.apiKey` 填环境变量引用 `$ELAINA_TEST_KEY`，`models[0].id` 填本次网关实际可见的模型 ID。入口 A 用 `anthropic-messages`，目标请求路径为 `/v1/messages`；入口 B 用 `openai-responses`，目标路径为 `/v1/responses`。按所测 Pi 版本的 SDK 组装规则设置 `baseUrl`，在请求详情核对最终路径，尤其注意重复的 `/v1`。Pi 版本和加载的 provider ID 一并写入验收记录。探测工具或 HTTP 请求与 Pi 本身分别记录。[Pi 自定义 provider 配置](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/models.md)

先固定一样的模型、账号和渠道，关闭客户端重试，仅切换入口协议。上游若拒绝指定 OAuth 用途，到此记录拒绝；另开独立对照，显式选已获准的 API key 渠道，在同一个 Pi 版本完成一轮工具调用。前一项报告能否使用所测 OAuth 权益，后一项报告 Pi 与网关的工具协议是否互通。不能用 API key 的成功抵扣 OAuth 的失败。

## 验收与合并

| 场景 | 验收信号 |
| --- | --- |
| 明示仅限官方客户端或第三方额度不足 | 假上游提供已核实的拒绝格式，逐项检查一次尝试、无刷新、无换号、账号健康状态不变、原因正确。后续独立的合法请求还能使用该账号。 |
| 普通凭据失效、普通限流、其他渠道同名错误 | 回归 R35/R31、R22 等已有行为；普通 API key 和 Codex 不命中新规则。覆盖同一 HTTP 状态但不同消息的负例。 |
| 流内错误 | 200 后首个 SSE 错误，以及已输出文本后收到错误，各只返回一个客户端可识别的终止错误。记录尝试数和脱敏原因，检查没有重放。 |
| Pi 成功路径 | 用允许的上游运行 Pi 本身，首轮返回文本或发起一个只读工具调用，若有工具则回送结果并收到终止事件。记录 Pi 版本、入口、渠道类型、请求条数、HTTP/SSE 状态、用量。脚本直接发 HTTP 只能标记为协议测试。 |

在 `tests/flow.rs::failover_stream_usage_and_restart` 的同一场景表补正负例，复用现有假上游模拟指定错误。PR 编译成功后本机仅跑 `node .github/scripts/test-local.mjs <PR号> failover_stream_usage_and_restart`。有翻译变更时在对应已有一致性测试里补字段，并单跑那个测试。真实场景复用 `.github/scripts/live.mjs` 的便携版、隔离目录和脱敏机制，手动提供 Pi 的为本网关配置的测试环境；额度上限按所有实际出站尝试计算，含探测、工具回合和客户端重试，最多 6 次、每轮最多 64 输出 token。达上限立即结束，清理临时目录。没有获准渠道或真实客户端时，成功路径记为未验证。

更新 `PROTOCOLS.md` 的账号出站、失败判定及实际验证状态，并同步 `docs/architecture.md` 路由规则表。正常请求不新增解析、网络请求、缓存或数据库字段；失败路径复用受限长度的正文，按错误长度 B 做常数次比较，增量时间 O(B)，增量空间 O(1)。不增加依赖。功能 PR 正文写“部分解决 #191”，保留 Codex、客户端特征自动更新与其他独立议题的现状；单独的计划文件等功能代码一起进 dev。
