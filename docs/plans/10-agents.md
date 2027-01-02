# 10 认出客户端（agent-claude-code、agent-codex）

## 用户看到什么
日志里显示是 Claude Code、Codex 还是其他，是主对话、子代理还是起标题的小请求。两个客户端里都能看到网关的模型列表。

## 别人怎么做，弱在哪
- axonhub `internal/server/middleware/trace.go:185-213`（Apache-2.0）：从 `metadata.user_id` 取会话。
- CLIProxyAPI `internal/api/server_routes.go:675-715`（MIT）：按 `client_version` 参数、`anthropic-version` 头或 `claude-cli` 前缀决定模型列表形状。不同：默认列表本来就兼容 Anthropic 形状，插件只接 Claude Code，不按 `anthropic-version` 认。
- 9router `src/sse/handlers/chat.js:39-50`（MIT）：读 `x-claude-code-request-class`。
- sub2api `openai_codex_models_handler.go:18-130`（LGPL）：把 Codex 模型目录做成完整代理，太重。
- v0.1 只有一种合并形状的列表，也不认类别。

## 选择
两个内置插件，各只用 `request` 钩子：
| | Claude Code | Codex |
|---|---|---|
| 认出 | `user-agent` 以 `claude-cli` 开头，或有 `x-claude-code-session-id` | `user-agent` 或 `originator` 以 `codex` 开头，或有 `x-codex-turn-metadata` |
| 会话 | `x-claude-code-session-id` 加 `x-claude-code-agent-id` | `session_id`、`thread_id` 或元数据里的同名字段 |
| 类别（主程序认，见 94） | `x-claude-code-request-class`；没有时，有 agent-id 算子代理 | 元数据里的任务类型；`x-openai-subagent` 算子代理 |
| 模型列表 | Anthropic 形状。ID 不含 `claude` 或 `anthropic` 的显示为 `claude-via-名字`。只给 Claude Code：拉列表时它的 `user-agent` 是 `claude-code/版本`（2.1.358 实测），也认上面两样 | `{"models": [...]}` |
其他客户端用核心默认列表（兼容 OpenAI 和 Anthropic 两种形状，带能力字段，见 13）。

`claude-via-名字` 是核心里的一条隐藏别名，请求回来能找到原模型。Codex 的模型目录只列网关已有的模型；走登录直通时，核心先向官方取目录，再把网关别名追加进去（计划 11.3），取不到就只返回网关自己的名单，并留一条横幅。

向官方取目录最多等 4 秒，因为 Codex 自己只等 5 秒。官方返回 200 以外的状态也算取不到。请求里只有客户端自己的登录，网关密钥在入口就拿掉了。网关的模型排在官方的后面，同名以官方为准，官方的 `ETag` 原样带回。`agent-codex` 关着时只有官方目录，因为没有人把网关的模型写成 Codex 的形状。

需要用户设的环境变量在接入页给出：`CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY=1`（显示列表）、`CLAUDE_CODE_GATEWAY_HINT_HEADERS=1`（报类别）。

| 项 | 下界 | 计划 | 本方案 |
|---|---|---|---|
| 每请求 | 读几个头 | `AgentProfile` trait 对象 | 两次插件调用，各至多 5 次取头 |
| 分配 | 0 | 会话字符串 | 0，直接算 HMAC |
| 行数（估） | | 各 250 | 各 110 |

加一种新客户端就是新建一个插件目录。

## 不做
不改写、不补造任何客户端标识。认错了只影响日志、场景规则和订阅账号能否使用，不影响转发。

## 失败路径
元数据 JSON 坏了：当作没有。模型列表为空：返回空数组，不报错。Codex 目录字段随版本变化：未知字段不影响，缺字段可能看不到模型——Codex 当前要哪些字段，本机没有它的源码，**没有核实**，实现时要在 Actions 里用真实 `codex` 确认。

## 文件
`plugins/agent-claude-code/`、`plugins/agent-codex/`。

## 验收
录制的头各一组，类别与会话正确；三种列表形状正确，100 ms 内返回且不重定向；伪造 UA 的普通客户端不会因此拿到登录直通（还要求真带登录凭据）。在 Actions 里用真实的 `claude` 和 `codex` 各完成一轮带工具的对话（计划 PR 14）。
