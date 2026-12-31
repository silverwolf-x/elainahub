# #191 客户端特征适配

状态：按用户决定实现「仅对网关里的官方登录账号、发往对应官方目标的生成请求补官方客户端特征」。#191 的第一条评论是 Claude Code 的对照，第三条评论是 Codex 的参考。真实官方客户端保持原样透传，API 密钥账号和第三方渠道不做伪装。

## 开关

配置项放在 `[server]`，默认关，可在界面“设置 → 转发 → 官方请求适配”打开，也可通过 `config.toml` 或管理接口 `PATCH /api/config { "revision": 1, "set": { "/server/claude_adaptation": true } }` 打开（示例 revision 需换成 GET /api/state 返回的当前值）：

- `claude_adaptation`：Claude 登录账号发往官方 Claude 的生成请求。
- `codex_adaptation`：Codex 登录账号发往官方 Codex 的生成请求。

没有做成插件：响应里还原工具名需要改回给客户端的流，补 `?beta=true` 需要改地址，插件的 body/outbound 钩子都碰不到这两处；核心转发里的出站隐私过滤也是同样位置。界面在“设置 → 转发 → 官方请求适配”有这两个开关（`ui/src/pages/Settings.tsx`、`ui/src/pages/settings/api.ts`、`ui/locales/app.{zh,en}.toml`），管理接口 `PATCH /api/config` 和 `config.toml` 同样可改。后续把这些能力收进默认可插拔插件时，开关、默认值和分组（例如一组“官方请求适配”，含 `claude_adaptation`、`codex_adaptation` 和计费行）一起迁过去；本 PR 先留在 `[server]`。

## 生效条件

同时满足才适配：

- 开关打开，且是生成接口（`/messages`、`/responses`）的生成请求，不是数 Token、压缩或其它接口。
- 账号是网关保存的登录账号（Claude 账号读 `AccountKind::Claude`，Codex 账号读 `AccountKind::Codex`）。客户端自带的登录（`ClientLogin`）和 API 密钥账号不改。
- 目标地址是对应官方地址（与 `oauth::official` 相同）。第三方中转、站点导入渠道不改。
- 客户端不是官方客户端：Claude Code 按 `user-agent: claude-cli/...` 识别，Codex 按 `originator`/`user-agent` 以 `codex` 开头识别（`src/server.rs` 的 `agent_of`，agent 插件可以改判）。官方客户端原样透传。

## Claude Code（`src/forward/adapt.rs`）

常量与做法主要学 AxonHub `llm/transformer/anthropic/claudecode`，条件参考 #191 对照表：sub2api 只对「登录账号 + 非 Claude Code 客户端」做，我们相同。

- 请求头：`User-Agent` 换成 `claude-cli/2.1.358 (external, cli)`；`Anthropic-Version`、`Anthropic-Dangerous-Direct-Browser-Access`、`X-App`、`X-Stainless-*` 缺才补，客户端有的以客户端为准；`Anthropic-Beta` 把官方列表和客户端已有的 beta 合并去重，不覆盖。
- 正文 `system`：最前面是计费行（见下一节“计费行”），紧跟固定块 `You are Claude Code, Anthropic's official CLI for Claude.` 并标 `cache_control: ephemeral`。已有身份句就不重复加，保留原位置。正文里已有 4 个 `cache_control` 时不带缓存标记，免得超过 Claude 的上限。
- `metadata.user_id`：按账号生成新版 JSON 写法（`device_id` 64 位十六进制、`account_uuid`、`session_id`）。设备号和账号号由本机密钥加账号编号派生，重启不变、换账号就变；会话号优先沿用客户端 `metadata.user_id` 里的会话编号，其次用会话头，同样按账号隔离。客户端原来的值不再发送。
- 工具名：按尝试为非服务端工具加 `proxy_`，保留原生前缀，冲突或超长时用唯一短名。声明、指定工具、历史调用共用映射；在 Messages 整包或完整 SSE 事件转协议前，只还原映射命中的 `tool_use.name`。
- 地址：补 `?beta=true`，已有的不重复。
- 计费行：官方 Claude 登录账号（`AccountKind::Claude` 和 `ClientLogin`）发往官方 Claude 地址的 Messages 生成请求，出站隐私保留计费行（`privacy::keeps_billing`），由 `send_body` 按最终正文封签。适配时把 `system` 最前的计费行重写成 `x-anthropic-billing-header: cc_version=2.1.358.<指纹>; cc_entrypoint=cli; cch=00000;`：指纹照首条用户消息的 UTF-16 码元 4、7、20（不够补 `0`）加盐 `59cf53e54c78` 和版本做 SHA-256 取前 3 位十六进制；已有计费行只改这一行，同一段其余文字保留。最后对整份正文（模型名已换好）算 XXH64（种子 `0x6e52736ac806831e`，取低 20 位）写 5 位小写十六进制，原地替换 `cch=00000;`。真实官方客户端透传只封占位，不改版本和来源；正文没有占位就不动。第三方渠道和 API 密钥账号照旧删掉计费行（`privacy::MessagesPrivacy`）。参考 sub2api（LGPL-3.0，只参考算法和常量后独立重写，xxh64 用本仓库 `zstd.rs` 校验和那套实现加种子），见 PROTOCOLS.md 第 2 节。`fake_signature` 在 translate 插件里，默认开，界面在“插件 → 接口格式转换 → 设置”；上游没给签名时写给 Messages 客户端的 `elaina:forged:<48 位 Base64>` 由流种子和序号确定性算出，读回来当没签名，绝不发给真实厂商（参考 AxonHub `generateSignature`，加了标记并去掉随机性）。

## Codex（`src/forward/adapt.rs`）

条件同上，目标改成官方 Codex 地址的 `/responses` 生成请求。客户端是官方 Codex（`originator` 或 `user-agent` 以 `codex` 开头）时原样透传。做法学 AxonHub `llm/transformer/openai/codex` 和 #191 第三条评论：

- 身份头：`User-Agent` 换成 `codex_exec/0.180.0 (Windows 10.0.26200; x86_64) vscode/1.151.1 (codex_exec; 0.180.0)`，`originator` 强制成 `codex_exec`，客户端原来的值不再发；不补 `version`、`x-codex-installation-id` 和 `conversation_id`（真实 0.180.0 不发这几个头）。
- 关联头：`session-id`、`thread-id`、`x-codex-window-id`（`<session>:0`）、`x-client-request-id`、`x-codex-turn-metadata`（`installation_id`、`session_id`、`thread_id`、`turn_id`、`window_id`、`request_kind`、`thread_source`、`sandbox: none`、`turn_started_at_unix_ms`）。`x-codex-beta-features`（`network_proxy,prevent_idle_sleep,remote_compaction_v2`）客户端没带才补。
- 桌面头（#259）：沿用官方 Codex 登录生成请求的适配条件，在清理隐私和归属头后补缺。参考 codex-proxy-rs v3.71.0 的 Desktop WebView，`oai-did` 默认用按账号派生的安装 UUID，`x-openai-web-frontend`、`x-openai-codex-window-type`、`x-openai-codex-desktop-version`、`x-openai-codex-desktop-build-flavor` 分别默认用 `codex_webview`、`electron`、`26.1218.51550`、`prod`。参考实现的 `oai-app-brand` 用于用量查询，Claude Code 继续使用自己的特征头。
- 标识来源：安装号、会话号、轮次号、请求号都由本机密钥和账号编号派生（HMAC 出来的 UUID），换账号就换一组，同一账号同一会话保持稳定。会话种子只用隐私过滤没删的会话头，没有就用客户端密钥编号，绝不读取被删的 `x-codex-turn-metadata` / `session-id` / `thread-id` / `x-codex-installation-id` / `x-codex-window-id` 等客户端值。`request_kind` 保留隐私过滤后剩下的协议字段。
- 正文：已有的 `client_metadata.originator` 同步成 `codex_exec`，不改其它字段；没有就不加。
- `x-openai-internal-codex-responses-lite` 只在客户端明确发 `true` 时保留，和 AxonHub 相同。


## 和出站隐私的关系

AGENTS.md 的出站隐私仍然先执行：客户端的 `x-codex-turn-metadata`、`client_metadata`、独立的会话/线程/安装/窗口头照删，畸形整块舍弃。适配在隐私过滤之后补网关自己的值，且绝不把删掉的客户端值抄到别的字段：

- Claude 的 `metadata.user_id` 是网关按账号派生的新值；会话号可以沿用客户端声明的会话编号，但它是换过一层（按账号和本机密钥）的新编号。
- Codex 的会话、线程、窗口、安装、轮次标识同样是网关按账号派生的值，会话种子只取隐私过滤保留的会话头或客户端密钥编号，不读取被隐私规则删除的客户端字段。

## 取舍与未验证

- 版本号写死在常量里（Claude `2.1.358`、Codex `0.180.0`），后续跟官方版本要手动改（#191 提到的持续跟版本不在这一版）。
- 工具名只改工具声明和 `tool_choice`，历史里已有的 `tool_use.name` 不改，和 AxonHub 一致；Codex 的 `client_metadata` 只同步 `originator`，不补别的字段。
- 流式响应按字节模式还原，只在适配过工具名时启用；请求不加适配就零额外开销。
- 未验证：没有在真实 Claude、Codex 登录账号上验证上游是否因此接受请求，没测缓存命中变化；本机不编 Rust，代码只做过静态检查，`tests/client_adaptation.rs` 没在本机跑过。计费行的盐值、xxh64 种子和取位照 sub2api 记录的真实 CLI 抓包；sub2api#3358 记新版 CLI 已不发 cch，与 issue 里的抓包有出入。真实 Claude Code 2.1.358 是否发 `cch=00000` 占位、官方是否校验 `cch` 和思考签名没测到，也没在真实 Claude 客户端上验证伪造签名是否让思考块被接受。
