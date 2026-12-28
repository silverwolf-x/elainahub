# Claude 侧压缩：调研结论（只调研，未改代码）

路径前缀：我们的源码 = tmp/wt-admin-redesign；网关 = tmp/ref。

## 0. Claude 的几种压缩

| 种类 | 线上长什么样 | 依据 |
|---|---|---|
| Claude Code /compact、自动压缩 | 普通 /v1/messages，最后一条 user 消息以 "CRITICAL: Respond with TEXT ONLY. Do NOT call any tools." 开头 | sub2api/backend/internal/service/gateway_claude_oauth_body.go:1321-1354（注明是 2.1.282；full/partial 变体） |
| 旧式压缩提示 | system 以 "You are a helpful AI assistant tasked with summarizing conversations" 开头 | cc-switch/src-tauri/src/proxy/copilot_optimizer.rs:181-188；sub2api .../gateway_service.go:482 |
| 阈值压缩 | beta compact-2026-01-12 + context_management.edits[compact_20260112]；响应有 compaction 块、usage.iterations；流里一个 compaction_delta | 官方 build-with-claude/compaction-threshold |
| 按需压缩（新） | beta compact-2026-09-04 + 顶层 compaction:{type:"summarize"}；stop_reason="compaction"；块带 signature，整块在 content_block_start 里，没有 delta；顶层 input_tokens 为 0 | 官方 build-with-claude/compaction-on-demand |
| clear_tool_uses / clear_thinking | 上下文编辑，不是摘要。clear_thinking 常态就带，不能当压缩信号 | CLIProxyAPI/internal/runtime/executor/claude_executor_cloaking.go:3238 |
| microcompact | 各网关源码没找到识别 | - |

官方原文（compaction-threshold）："The top-level input_tokens and output_tokens do not include compaction iteration usage. ... sum across all entries in the usage.iterations array."

## 1. 共识（至少两家）

| 做法 | 谁 |
|---|---|
| 用 "TEXT ONLY" 开场白认 Claude Code 压缩 | sub2api gateway_claude_oauth_body.go:1323；cc-switch copilot_optimizer.rs:203；claude-code-router gateway/context-archive/protocol.ts:264-271（三句全中才算，最严） |
| 用 summarizing system 前缀认 | cc-switch copilot_optimizer.rs:184；sub2api gateway_service.go:482 |
| 读 usage.iterations 分项 | bifrost core/providers/anthropic/anthropic.go:869-884；agentgateway crates/llm/src/types/messages.rs:370-384；CLIProxyAPI internal/runtime/executor/helps/usage_helpers.go:3151；magpie internal/gateway/anthropic.go:2430-2439 |
| 把 iterations 计进费用 | bifrost types.go:2236-2250（compaction 轮加进顶层）；agentgateway crates/llm/src/lib.rs:521（有分项就按分项计价）。magpie 只加 advisor_message（anthropic.go:2552），不算 compaction。CLIProxyAPI 只透传分项（redisqueue/plugin.go:212），计价没找到 |
| 处理流里的 compaction_delta | magpie gather_messages.go:131；claude-code-hub src/lib/langfuse/stream-final-output-anthropic.ts:97-110；bifrost core/providers/anthropic/responses.go:4213 |

认出来后做什么（各不相同）：sub2api 把缓存 TTL 压到 5m（:1315）；cc-switch 把 Copilot 请求记为 agent，不算高级请求（copilot_optimizer.rs:134）；claude-code-router 把提示词换成自己的交接任务（protocol.ts:218-262）。我们只做观测，不改请求。
new-api、axonhub、ccx、octopus、respan-gateway 的 Claude 压缩识别：没找到。querySource、cc_entrypoint、max_tokens 当压缩特征：没找到。

## 2. 我们缺什么、哪里出错

1. **漏算钱（最重）**。src/store/parse.rs:320-344 只读顶层 usage，src、plugins/cost、plugins/translate、plugins/agent-claude-code 里 rg 不到 "iterations"。阈值压缩漏掉压缩那一轮（官方例子 180000 in / 3500 out）；按需压缩顶层为 0，整笔记成约 0。plugins/cost/src/lib.rs:42-57 只按这些 Tokens 算。
2. **认不出 Claude Code 压缩**。plugins/agent-claude-code/src/lib.rs:50-58 只看 x-claude-code-request-class；不开 CLAUDE_CODE_GATEWAY_HINT_HEADERS 时是 UNKNOWN 或 SUBAGENT。src/store/parse.rs:407-412 的 kind 也只看头。
3. **页面看不到**。kind 写进尝试事实（src/store/parse.rs:453），ui/src/pages/Requests.tsx 和 src/store/query.rs 里没找到展示它的地方。没有压缩前后 tokens。
4. **转 OpenAI 上游丢东西**。请求历史里的 compaction 块走 plugins/translate/src/messages.rs:206-209，被丢，只记 loss；摘要是被压缩历史的唯一内容，模型会失忆。context_management / compaction 参数不会被上游执行。
5. **响应方向丢块**（Claude 上游、别的客户端协议）。messages.rs:557-570 不认 compaction 块，:599 compaction_delta 记成 loss。stop_reason="compaction" 落到 End（:525-533）。同协议直通走原样透传，不受影响。
6. usage_of（messages.rs:504-513）同样不读 iterations，转换后客户端看到的用量偏小。
7. beta 头：src/server.rs:220-233 只摘 oauth-*，compact-* 保留。没问题。扫描器（parse.rs）对 compaction_delta 无依赖，透传不丢。

## 3. 建议（按价值排序，行数为估计）

1. 计价补 iterations：src/store/parse.rs，约 25 行，O(k)，k=分项数。只把 type=="compaction" 的 input/output/cache 加到顶层（同 bifrost）；注意现在按字段取 max 合并（parse.rs:323），要先在一份 usage 内求和再 merge。顺带存 compaction 分项的输入量 = 压缩前 tokens。advisor/fallback 分项模型不同，另案。
2. 认出 Claude Code 压缩：plugins/agent-claude-code/src/lib.rs，约 35 行，未命中时 O(1)、命中检查 O(n)。先认官方头；没有头时，仅对 Claude Code 客户端看最后一条 user（含其后的 system 消息，sub2api:1325-1348 说工具循环中会这样合并）的文本块是否以开场白开头。必须用 starts_with，不用 contains：用户贴源码或日志会误判（cc-switch 用 contains，:203）。插件的 REQUEST 钩子要能拿到 body（待确认）。整包 JSON 解析会超微秒级，应从尾部取最后一条消息。
   误判风险：starts_with 低；提示词随版本改动会漏判，漏判只少一个标记。
3. 认出接口自带压缩：同处或 parse.rs，约 15 行，O(n) 一次扫描。信号用响应事实（iterations 里有 compaction，或 stop_reason=compaction），不用 "请求带了 compact_20260112"（带了不等于触发；claude-code-router protocol.ts:194-197 按带了就算）。
4. 页面展示：src/store/query.rs + ui/src/pages/Requests.tsx，约 40 行，O(1)/行。"压缩"徽章、前 = 压缩轮输入（Claude Code 自压：本请求输入），后 = 压缩轮输出（自压：本请求输出；下一轮真实上下文要看同会话下一请求）、费用、耗时、成败（HTTP 成功且有非空摘要；按需压缩看 stop_reason=compaction）。
5. 转换：plugins/translate/src/messages.rs 约 15 行，O(n)。历史 compaction 块的 content 非空时转成普通文本（agentgateway types/messages.rs:727-735 就把它当消息文本）；只有密文时保留 loss 并让它可见。响应方向的 compaction 块同样转文本。
6. 按需压缩的 signature 往返、clear_tool_uses 的 applied_edits 展示：先不做。

## 没查到 / 未验证
- 限时内没核对 context_management.applied_edits 各家处理；microcompact 线上特征没找到。
- 没用真实 Claude Code 抓包验证开场白；依据是 sub2api 注释和另两家代码。
- 没跑任何测试。
