# 压缩请求：除 Codex、Claude Code 以外的调研

只读调研，没改代码，没跑网关。"我方"= tmp/wt-admin-redesign。网关路径相对 tmp/ref。限时内完成，末尾列出没查的。

## 1. 其他客户端怎么压缩

magpie 按提示词认。系统提示在前 2048 字节内匹配，或最后一条 user 消息匹配：magpie/internal/gateway/compacting.go:23,26,56,97。引用提示词的记忆文件会误判，所以限定前缀（同文件 :15-22）。

| 客户端 | 特征 | 出处 |
|---|---|---|
| Gemini CLI | 系统提示 "You are a specialized system component responsible for distilling chat history into a structured XML <state_snapshot>"；末条 user 以 "First, reason in your scratchpad. Then, generate the updated <state_snapshot>." 结尾 | compacting.go:34；[chatCompressionService.ts:815-828](https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/context/chatCompressionService.ts#L815) |
| Qwen Code | 系统提示 "You are the component that summarizes a conversation when..."；内部 purpose=chat-compression（源码里没看到它进请求头） | compacting.go:36；[chatCompressionService.ts:1309-1331](https://github.com/QwenLM/qwen-code/blob/main/packages/core/src/services/chatCompressionService.ts#L1309) |
| OpenCode | "You are a context summarization agent."；旧版与 Claude 同句 | compacting.go:28,30（它引的源文件路径现在 404，没核到原文） |
| Pi | "You are a context summarization assistant."；cacheRetention=none，另给 sessionId；回了工具调用就报错 | [utils.ts:162](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/src/core/compaction/utils.ts#L162)、[compaction.ts:632,749](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/src/core/compaction/compaction.ts#L632) |
| Kimi CLI | 系统提示 "...compacts conversation context."；空工具集 | [compaction.py:17,126-129](https://github.com/MoonshotAI/kimi-cli/blob/main/src/kimi_cli/soul/compaction.py#L126) |
| Roo | "You are a helpful AI assistant tasked with summarizing conversations."，正文写明不许调工具 | [condense/index.ts:112-118](https://github.com/RooCodeInc/Roo-Code/blob/main/src/core/condense/index.ts#L112) |
| Cline | "Summarize the provided coding session into a concise continuation note..."（magpie 表里没有） | [agentic-compaction.ts:192](https://github.com/cline/cline/blob/main/sdk/packages/core/src/extensions/context/agentic-compaction.ts#L192) |
| Crush | "You are writing the checkpoint for a coding session..."（magpie 表里没有） | [summary.md:1](https://github.com/charmbracelet/crush/blob/main/internal/agent/templates/summary.md) |
| DeepSeek Harness | 头 x-deepseek-harness-compact；或 "You are now acting as a compaction engine..." | codex_backend.go:2770；compacting.go:75 |
| Droid、Grok CLI、oh-my-pi | 没找到（没查它们的源码） | |

可靠头只有 Codex 和 DSH 有。其余靠提示词。"tools 为空"只在 Kimi 源码里确认。

## 2. 网关认哪些请求用途

| 项目 | 认什么、凭什么 | 处理 |
|---|---|---|
| magpie | 子代理/压缩/审批/记忆/起标题：x-openai-subagent、x-openai-memgen-request、turn-metadata 的 thread source（codex_backend.go:2762-2770）。单独端点压缩（conversation_kind.go:38）。Claude 自动模式检查、子代理摘要靠正文，记成 *_inferred（observe.go:84-118；usage/purpose.go）。无工具的小请求记 auxiliary（observe.go:70） | 打标记；规则可把压缩改给别的模型（provider/grouprule.go:84；rules.go:410） |
| sub2api | max_tokens=1+haiku 探活；"[SUGGESTION MODE:"；起标题 / "Warmup"（handler/gateway_handler.go:2628-2690）；input 里的 compaction_trigger（service/openai_compact_body_signal.go:274） | 按账号开关，本地假回复（gateway_handler.go:418-428）；压缩限定走 OpenAI 系（server/routes/gateway.go:743,926）；用量记 NativeCompactionV2（service/usage_log.go:182） |
| claude-code-hub | 探活：单条 "foo"/"count"（proxy/session.ts:1415-1434）；Warmup（:1447） | 本地回，costUsd=null，blockedBy=warmup（proxy/warmup-guard.ts:92-115）；探活失败特殊处理（forwarder.ts:3231,3386） |
| 9router | Warmup、"count"、起标题（open-sse/utils/bypassHandler.js:33-86） | 本地假回复 |
| bifrost | 类别头含 auxiliary/compaction（plugins/routing/complexitysession.go:29,228） | 压缩算"带会话前缀的旁路请求"：跟代理档位，不换模型以免丢缓存，不写状态（:38-45） |
| ccx | compact 端点；子代理路由（handlers/responses/compact.go:195-222） | 子代理走专用渠道池 |

联网搜索、看图等是 magpie 自己发的请求，靠内部 UA 认（codex_backend.go:2773 起）。

## 3. 网关自己替客户端压缩

- headroom：只压缓存热区以外（headroom/docs/content/docs/context-management.mdx:12）。靠结果确定性保缓存（transforms/thinking_compactor.py:15-19）。改压缩级别会打爆缓存（headroom/README.md:261）。
- headroom 的副作用：压缩让上报用量变小，客户端自动压缩被推迟，撞上限后陷入"每隔一条压一次"（proxy/context_guard.py:1-10，现场报告）。
- CLIProxyAPI：插件接管本地压缩回合（internal/pluginhost/compaction.go:16-40）；用 Claude 做摘要时要自己换算 cached_tokens（internal/runtime/executor/claude_executor_compaction.go:87-90,281）。
- ccLoad：自造密文前缀 ccload-compact-v1:，别家密文直接报错（internal/app/responses_compaction.go:21-75）。代价是历史绑死在这个网关。
- 命中率实测数字：这次没查到。

## 4. 会话视图里的压缩点

- magpie：调用行带 Compaction 和 compact_ms（internal/sessions/calls.go:54,62）；时长取 compact_boundary 的 compactMetadata.durationMs（:1199-1209）；Codex 认 "compacted" 行（:733,1527）。
- cc-switch：compact_boundary 单独成事件，摘要并进去（src-tauri/src/session_manager/providers/claude.rs:538,580）；Codex 多种压缩记录去重成一个（codex.rs:897-910）。
- ccodex-sleep-state：只做 v1→v2 桥接（internal/gateway/compact.go:26-60），展示没找到。codexcomp：压缩请求不做续写（codexcomp/fold.py:248-255,378-385），展示没找到。cpamp：展示没找到。

## 结论一：共识（至少两家）

| 做法 | 谁 |
|---|---|
| 客户端自报头优先 | magpie、bifrost |
| body 里 compaction_trigger 就是压缩 | magpie（native_compaction.go:56-60）、sub2api（:274）、codexcomp（fold.py:252） |
| 预热/起标题本地回，不花钱 | sub2api、claude-code-hub、9router |
| 压缩密文别家读不了，明确报错或限定厂家 | sub2api、ccLoad |
| 不改写缓存前缀 | headroom、bifrost |
| 会话里把压缩画成单独事件 | magpie、cc-switch |

## 结论二：我们缺什么、哪里会错

1. 转换会丢 compaction_trigger。plugins/translate/src/responses.rs 只拦密文项（:222-224），trigger 落到 :226-228 记成 loss 就继续。转给别家时变成普通一轮，客户端拿不到 compaction 项。读码推断，没实跑。
2. 只认头。agent-codex/src/lib.rs:71-76、agent-claude-code/src/lib.rs:49-55。src、plugins、sdk 里搜 compaction_trigger 没有命中。src/forward/proxy.rs:104-112 只认 /compact 路径。Codex 元数据不完整就丢弃（agent-codex :72），v2 压缩会漏。
3. 其他客户端全是 UNKNOWN。后果：model-check/src/lib.rs:220 把 UNKNOWN 当主对话，压缩换小模型会报"会话换了模型"；scene 的"压缩用哪个模型"（plugin.toml:29-33）不生效。
4. 记录里的 kind 只来自头（src/store/parse.rs:407-412,509），不是识别出的类别。
5. ui/src/pages/Requests.tsx 的行里没看到压缩标记和前后对比；界面没有会话页。
6. 成败只看通用结果，没查 v2 回复里有没有 compaction 项（magpie gathered.go:71、sub2api 探测会查）。
7. scene 换压缩模型会丢提示词缓存（bifrost 的理由，complexitysession.go:38-41）。默认空，没问题。

## 结论三：建议（按价值）

| # | 做什么 | 文件 | 行数 | 复杂度 |
|---|---|---|---|---|
| 1 | 转换路径遇 compaction_trigger 明确报错（或只选同协议渠道） | plugins/translate/src/responses.rs | 3-10 | O(1)/项 |
| 2 | 扫描时看末条 input 是否 compaction_trigger，置 COMPACTION | src/forward/scan.rs、src/forward/proxy.rs | 约30 | O(1) 额外（搭现有扫描） |
| 3 | 记录和请求页用识别出的类别 | src/store/parse.rs、ui/src/pages/Requests.tsx | 约40 | O(1)/行 |
| 4 | 请求页显示：前=input+cache_read+cache_write，后=output，加费用、用时、成败 | ui/src/pages/Requests.tsx | 约30 | O(1)/行 |
| 5 | 提示词表认其他客户端，只查系统提示和末条 user 的前 2 KiB，标"推断" | 新插件（需先确认插件能读正文） | 约60 | O(k·2KiB)，k≈10 |
| 6 | v2/单独端点回复没有 compaction 项或摘要为空，记失败 | src/store/parse.rs | 约20 | O(1)/事件 |
| 7 | 会话里标压缩点（同 session 下一轮输入当"压缩后上下文"） | 查询接口和页面 | 约80 | O(n)，n=会话请求数 |

不建议：网关自己压缩（缓存和客户端阈值都会出问题）。预热本地假回复先不做（违背原样透传）。

## 没查的

Droid、Grok CLI、oh-my-pi 源码；axonhub、claude-code-router、cpamp 的用途识别只做了关键词搜索，没找到可引用的识别逻辑；agentgateway、aisix、gproxy、Switchyard 的压缩转换；缓存命中实测。
