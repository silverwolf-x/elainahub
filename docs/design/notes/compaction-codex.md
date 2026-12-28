# 压缩调研：Codex / GPT 侧

只读源码，没改代码，没运行任何东西。路径省略 `tmp/ref/`；“我方”路径相对仓库根。标“推断”的没实测。

## 零、压缩长什么样

| 种类 | 请求 | 返回 |
|---|---|---|
| 本地压缩 | 普通 /responses 加总结提示词。靠 `x-codex-turn-metadata.request_kind=compaction` 认（Switchyard/crates/switchyard-translation/src/compaction.rs:9-12） | 普通文本 |
| 旧远程压缩 | `POST /responses/compact`，非流式。stream=true 被拒（CLIProxyAPI/sdk/api/handlers/openai/openai_responses_handlers.go:1096-1101；metapi/src/server/proxy-core/surfaces/openAiResponsesSurface.ts:242-249） | `object=response.compaction`，output 含用户消息和 compaction 条目（magpie/internal/gateway/responses_compact.go:34-36,124-139） |
| 新远程压缩 v2 | /responses，stream=true，input 末项 `{"type":"compaction_trigger"}`（sub2api/backend/internal/service/openai_compact_body_signal.go:159-170；claude-code-hub/src/app/v1/_lib/proxy/remote-compaction.ts:7-22），带头 `x-codex-beta-features: remote_compaction_v2`（sub2api/backend/internal/service/openai_compact_body_signal.go:187-192） | 流里恰好一个 compaction 条目（ccodex-sleep-state/internal/gateway/compact.go:148-166） |
| API 参数式 | `context_management`。Codex 上游不认，报 Unsupported parameter（CLIProxyAPI/internal/translator/codex/openai/responses/codex_openai-responses_request.go:348-360） | 被删掉再发 |

- 条目类型：`compaction`、`compaction_summary`、`context_compaction`（codex-proxy-rs/backend/crates/providers/openai/src/transport/websocket/history.rs:67,166），内容在 `encrypted_content`。
- `x-openai-subagent: compact`：我方已认（plugins/agent-codex/src/lib.rs:76）。magpie 把 "compact" 归为 Compaction（magpie/internal/usage/purpose.go:23）。
- `compact_threshold`：源码里没找到请求字段用法。
- 用量：走响应的 `usage`。压缩专用的用量字段没找到。

## 一、各家共识（至少两家）

| 做法 | 出处 |
|---|---|
| 单独认 /responses/compact 端点 | axonhub/internal/server/routes.go:275；new-api/router/relay-router.go:110；claude-code-hub/src/app/v1/_lib/proxy/endpoint-family-catalog.ts:98-103；magpie 见 magpie/internal/gateway/responses_compact.go:47 |
| 认 body 里的 compaction_trigger | sub2api sub2api/backend/internal/service/openai_compact_body_signal.go:159-170；magpie/internal/gateway/native_compaction.go:55-60；codex-proxy-rs/backend/crates/gateway-protocol/src/openai/codex.rs:191-194；claude-code-hub remote-compaction.ts:22；ccLoad ccLoad/internal/app/responses_compaction.go:95-102 |
| 元数据 request_kind 也算 | codex.rs:194（与 trigger 取或）；Switchyard compaction.rs:9-12 |
| 上游不支持要识别（404/405/501 或文案） | sub2api sub2api/backend/internal/service/openai_compact_probe.go:72-90；metapi/src/server/proxy-core/capabilities/responsesCompact.ts:70-79 |
| 两种远程形态互转桥接 | magpie responses_compact.go:100-139；ccodex compact.go:39-40,96；sub2api sub2api/backend/internal/service/openai_compact_body_signal.go:91 |
| 别家上游读不了密文：拒绝，不静默丢 | ccLoad ccLoad/internal/app/proxy_forward.go:3187-3188 和 responses_compaction.go:28；magpie native_compaction.go:15-20 |
| 别家协议要压缩时：网关自己让模型写摘要，封成自家胶囊 | ccLoad ccLoad/internal/app/proxy_forward.go:3199-3215、responses_compaction.go:21,40-90；CLIProxyAPI/internal/runtime/executor/openai_compat_executor.go:382-387 和 helps/compaction_plugin.go:170 |
| compact 可单独指定模型 | sub2api backend/internal/config/config.go:1153-1155、service/account.go:1191-1204；magpie gateway/codex_compact_model.go:14-31 |
| compact 失败不连累账号健康 | CLIProxyAPI/sdk/cliproxy/auth/conductor_cooldown.go:5959-5995；sub2api 用单独能力位 openai_compact_supported（probe.go:126-133） |

只有一家做的（参考）：
- 不支持时换模型、同账号、路径和 trigger 不变重试一次：sub2api openai_compact_fallback.go:261-265。
- 不支持时改走别的端点：metapi responsesCompact.ts:50（回退判定）。
- 密文换账号：magpie 记住谁写的，只发回去；ChatGPT 账号之间可互读（native_compaction.go:8-15）。sub2api 遇账号绑定错误删掉密文重试（openai_account_bound_history.go:15-34），按摘要记无效密文（openai_encrypted_content_lineage.go:86-190）。ccLoad 认 "compaction blob ... could not decode" 错误（proxy_forward.go:4758-4761）。
- 等待中给客户端发 SSE 心跳，因上游长时间无字节：sub2api openai_compact_sse_keepalive.go:43-46。间隔取 StreamKeepaliveInterval（handler/openai_gateway_handler.go:4838-4842）。
- 计价：new-api 对 compact 重新取价后结算（relay/responses_handler.go:59-74,81）。其他家的 compact 专价：没找到。
- compact 专用超时数值：没找到。
- 压缩前后 token 对比展示：没找到。axonhub trace 有 compaction span（internal/server/biz/trace.go:357）。
- octopus：没找到压缩处理。

## 二、我们缺什么、哪里会错

已有：
- `/compact` 路径记为 COMPACT（src/forward/proxy.rs:104-108）。
- 请求分类（plugins/agent-codex/src/lib.rs:74-81），场景标签（src/forward/scan.rs、plugins/scene/src/lib.rs:10）。
- 计价覆盖 COMPACT（plugins/cost/src/lib.rs:367）。用量从 `usage` 读（src/store/parse.rs:309,321-343）。
- 限额按压缩单列（src/accounts/mod.rs:505）。同协议原样转发。

缺口，按严重度：
1. **trigger 转别的协议时被静默丢掉（读码确认）。** translate 只拦 compaction 条目（plugins/translate/src/responses.rs:222-224）。`compaction_trigger` 落到 226-228，记一笔 loss 后继续。v2 是 GENERATE，过得了 src/forward/proxy.rs:1009。结果：别家模型当普通对话回答，Codex 拿不到 compaction 条目。
2. **认不出不带元数据的 v2。** 只看路径、元数据和子代理头（agent-codex lib.rs:63,76）。不看 body。
3. **/compact 不清我们自己的签名（推断）。** `generates` 不含 /responses/compact（src/forward/proxy.rs:115-118）。清洗条件要求 `self.generates`（1014-1016）。混合渠道下历史里的 `elaina:` 签名会原样发给 OpenAI，可能被拒。
4. **密文跨账号没保护。** 粘性只是偏好，账号不在候选就换（src/routing/sticky.rs）。键含模型（65-67），压缩换模型就换键。没有“密文读不了”的识别和处理。
5. **不支持 compact 的上游没有识别。** 我方没找到 404/405/501 的压缩专门处理。可能误冷却账号（未查 cooling 细节）。
6. **看不出前后大小和成败语义。** 没找到“有没有拿到 compaction 条目”的判定。200 但没有条目会记成功。
7. **超时（需实测）。** 非流式 compact 总预算 600 秒（src/forward/proxy.rs:42,630-631）。v2 是流式：首事件 120 秒（39,781）；首事件后静默超过 IDLE 判超时（782,791；180 秒，src/forward/relay.rs:34）。压缩期间长时间静默会被砍。

## 三、建议（按价值排序）

行数是估计。n = 正文字节。

| # | 做什么 | 改哪 | 行数 | 复杂度 |
|---|---|---|---|---|
| 1 | 转协议遇 compaction_trigger 返回 Err，换下一个渠道。和 222 行并列 | plugins/translate/src/responses.rs | 3 | O(1) |
| 2 | 认 v2：Codex 请求且 input 末项是 compaction_trigger，归 COMPACTION。先 memmem 预筛，命中才解析末项。注意现在插件钩子是 REQUEST，正文是否已收完要先确认，不能为此阻塞边收边发；不行就在事后解析线程判 | src/store/parse.rs（优先） | 20 | O(n)，不在请求路径 |
| 3 | 事后记结果：有没有 compaction 条目；没有就算失败。记 input_tokens（压缩前）、output_tokens（压缩产物，含推理）、费用、耗时。“压缩后真实上下文”取同会话下一次请求的输入 | src/store/parse.rs、src/types.rs、src/store/mod.rs、ui/src/pages/Requests.tsx | 60 | 解析 O(n)；查下一次走会话索引 O(log N) |
| 4 | /compact 在混合渠道下也走签名清洗 | src/forward/proxy.rs:1014-1016 | 3 | O(n)，只有 compact |
| 5 | 带 compaction 密文的请求只发给写它的账号；账号不可用就明确报错。记 密文哈希→账号，定长表 | src/routing/sticky.rs | 50 | 请求侧 O(n) 扫描加 O(1) 查表。扫描超微秒级，需只在含 `"compaction` 时做 |
| 6 | compact 上游 404/405/501：换渠道，不冷却账号 | src/forward/proxy.rs、src/accounts/cooling.rs | 20 | O(1) |
| 7 | 压缩请求放宽静默超时到总预算 | src/forward/proxy.rs:779-783 | 5 | O(1) |

先不做：网关代写摘要（ccLoad 式）、端点互转、单独模型、compact 专价、SSE 心跳。理由：要改正文或自造内容，和“原样透传”冲突，或没看到需求。要单独模型时用现有改名规则做，但换模型会换粘性键。

## 还差的

- codex-proxy-rs 的账号粘性和超时、octopus 全量、context_management 在 sub2api 的处理没细查。
- 我方 WebSocket 路径（src/forward/relay.rs）的压缩没查。
- Codex 客户端各版本实际带哪些头，没抓包。
