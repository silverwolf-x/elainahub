# 渠道：地址、调度、Claude 认证、账号查看

路径相对 tmp/ref/；"本仓" 指仓库根。只读了源码，没编译、没运行。限时 5 分钟：gpt-load、octopus 的调度和界面没读到，不算进共识。

## 共识表

| 功能 | 谁有 | 原话/做法 | 本仓现状 | 拿不拿 |
|---|---|---|---|---|
| 缺协议自动补，本机补 http | claude-code-router packages/core/src/providers/url.ts:77-84（一家） | localhost、127.、0.0.0.0、[::1] 补 http | src/channels/discover.rs:245 一律补 https（localhost 会连错） | 拿：这是缺陷 |
| 剥掉端点路径 | claude-code-router url.ts:25、:94 | stripProviderEndpointPath | discover.rs:104、:246 有 | 已有 |
| 版本段缺了才补 | axonhub llm/transformer/url.go:16-50；claude-code-router url.ts:29-37 | 末尾 # 表示原样 | discover.rs:453-465；config/read.rs:222-233（末尾 / 表示原样） | 已有 |
| 优先级小的先用，同级再分配 | claude-code-hub messages/zh-CN/settings/providers/form/strings.json:11-12；sub2api frontend/src/i18n/locales/zh/admin/accounts.ts:1352；CLIProxyAPI config.example.yaml:208 | "数值越小优先级越高" | route.rs:193-202 只有 priority 策略看优先级 | 拿：任何策略都先分级 |
| 轮询 | new-api constant/multi_key_mode.go:7；axonhub internal/objects/channel.go:319；CLIProxyAPI config.example.yaml:201 | "轮询" / round-robin | types.rs:200（加权轮询） | 拿，去掉权重 |
| 随机 | new-api multi_key_mode.go:6；axonhub channel.go:315 | "随机" | 没有 | 拿 |
| 固定顺序/故障转移 | axonhub channel.go:327-330；CLIProxyAPI config.example.yaml:201 | priority / fill-first | types.rs:198 | 拿 |
| 余量优先、最少并发 | 本次只确认本仓有 | - | types.rs:202-204 | 保留，算本仓功能，非共识 |
| 粘性会话，TTL 1 小时 | sub2api backend/internal/service/gateway_service.go:39；CLIProxyAPI config.example.yaml:230-232 | "粘性会话TTL" / session-affinity-ttl 1h | config/read.rs:378 默认开；TTL 和取键来源未核实 | 拿 |
| 拖动排序 | axonhub frontend/src/locales/zh-CN/base.json:200；sub2api .../zh/admin/overview.ts:805、:859；cc-switch src/i18n/locales/zh.json:171 | "拖拽排序" | 渠道按数字排，config/read.rs:501 | 拿（见下） |
| Claude 分 OAuth / Setup Token / API Key / Bedrock / Vertex | sub2api .../zh/admin/accounts.ts:331、:752-788 | "Setup Token（长期有效）" | types.rs:209-219 只有 ApiKey、Claude | 拿前三类，云的后做 |
| 按前缀认粘贴值 | axonhub features/channels/components/channels-action-dialog.tsx:448；cpamp apps/web/src/utils/claudeAuth.ts:63 | { 开头或 sk-ant-oat | admin/accounts.rs:72-83 认 oat、ort | 扩充 |
| 认 settings 的 env 块 | cc-switch src/components/UsageScriptModal.tsx:268-275 | env.ANTHROPIC_AUTH_TOKEN / API_KEY / BASE_URL | 没有 | 拿 |
| 看完整密钥 | new-api router/channel-router.go:42-49（超级管理员、限流、禁缓存、二次验证）；axonhub zh-CN/channels.json:435（点眼睛后才能改） | "查看后才可以编辑" | 只遮到末 4 位 accounts.rs:600-610；整体导出 admin.rs:446-451 | 拿 |
| 下载/改凭据文件 | CLIProxyAPI internal/api/server_management.go:183、:187 | download / fields | 只有导出 accounts.rs:985 | 拿 |

## 地址规则（按顺序执行）
1. 去首尾空白和末尾 /；丢掉 ?查询（如 Azure 要 api-version 另给字段）。带用户名密码则拒绝（已有 discover.rs:260）。
2. 末尾 # ：原样使用，不剥不补（手写配置末尾 / 的现有含义保留）。
3. 没写协议：本机和内网（localhost、*.local、127/8、0.0.0.0、[::1]、10/8、172.16/12、192.168/16）先 http，连不上再 https；公网只用 https，绝不降级，免得密钥明文发出。
4. 写了协议就照用，不换。
5. 反复剥掉端点尾巴：/chat/completions /completions /responses /messages /messages/count_tokens /models /embeddings /models/{m}:generateContent。
6. 再剥末尾 /v1、/v1beta 得到 base；/v4、/v3 以及 /compatible-mode/v1、/api/paas/v4 这类带服务商路径的版本段保留。
7. 探测：已知服务商只用预设前缀。否则模型列表并发试 {base}/v1/models、{base}/models、{base}/v1beta/models（discover.rs:333-338）；base 已带版本段只试 {base}/models。Messages 另试 {base}/anthropic/v1（discover.rs:463）。
8. 401/403 说明路径对、密钥错，不再换地址；404/405 才换下一个候选。界面显示最终生效的完整端点。

| 输入 | base |
|---|---|
| api.openai.com | https://api.openai.com |
| https://api.openai.com/ | https://api.openai.com |
| https://api.openai.com/v1 | https://api.openai.com |
| https://api.openai.com/v1/chat/completions | https://api.openai.com |
| http://relay.example.com/v1 | http://relay.example.com |
| localhost:11434 | http://localhost:11434 |
| 127.0.0.1:8080/v1/responses | http://127.0.0.1:8080 |
| 192.168.1.5:3000 | http://192.168.1.5:3000 |
| relay.example.com:8443/v1/messages | https://relay.example.com:8443 |
| generativelanguage.googleapis.com/v1beta | https://generativelanguage.googleapis.com |
| open.bigmodel.cn/api/paas/v4 | https://open.bigmodel.cn/api/paas/v4 |
| dashscope.aliyuncs.com/compatible-mode/v1 | https://dashscope.aliyuncs.com/compatible-mode（探测补回 /v1） |
| api.deepseek.com/anthropic | https://api.deepseek.com/anthropic（Messages 补 /v1） |
| openrouter.ai/api/v1/models | https://openrouter.ai/api |
| https://x.example.com/custom/path# | https://x.example.com/custom/path（原样） |

## 建议的界面
渠道内"账号与密钥"区，从上到下：
- 调度方式（分段按钮，默认 轮询）：轮询"同一优先级里轮流用"；故障转移"总用排最前的，不可用才换下一个"；随机"同一优先级里随机挑"；余量优先"剩余额度最多的先用"；最少并发"正在处理请求最少的先用"。
- 粘性会话（开关，默认开）："同一会话尽量用同一个账号，利于缓存"。保持时间（下拉，默认 1 小时：5 分钟 / 1 小时 / 24 小时）。
- 账号行的 优先级（整数，默认 0）："数字小的先用；同一数字内按调度方式分配；整组不可用才用下一组"。
- 不显示权重，没有渠道分层。
渠道列表：拖动排序，"同一模型有多个渠道时，排在上面的先用，不可用才往下"。只要一个顺序、没有数字，最简单；别家拖动的是显示顺序，当选路顺序用是我们的决定。

添加账号选 "Claude"，四个子项：
| 子项 | 填什么 | 发的头 |
|---|---|---|
| 订阅登录（浏览器） | 点按钮授权，Pro/Max | Authorization: Bearer + anthropic-beta: oauth-2025-04-20（本仓 accounts.rs:46-49） |
| 订阅长期令牌 | claude setup-token 的值，即 CLAUDE_CODE_OAUTH_TOKEN | 同上，不能刷新 |
| 官方 API 密钥（含企业） | Console 密钥，即 ANTHROPIC_API_KEY | x-api-key + anthropic-version |
| 企业网关/中转 | ANTHROPIC_BASE_URL + ANTHROPIC_AUTH_TOKEN | Authorization: Bearer（若给的是 API_KEY 则 x-api-key） |
帮助语："公司给了网址就选企业网关；只给了 sk-ant-api 开头的密钥选官方 API 密钥。" Bedrock、Vertex 灰置。
自动识别：sk-ant-oat→长期令牌；sk-ant-api→API 密钥；sk-ant-ort→刷新令牌，拒收并说明；sk-ant-sid→网页 sessionKey，暂不支持；sk-ant-admin→管理密钥，不能调模型，拒收；{ 开头→凭据 JSON；其它→企业网关令牌，要求填地址。
粘贴框接受整段 settings.json 或其 env 块：只取上述变量名（允许 1、4 之类数字后缀，逐个成账号）；名字含 OUTDATED 的默认不勾；其它变量忽略；预览列表只显示变量名、类型、末 4 位。只处理用户粘贴的文本，不读用户文件。

账号编辑器（抽屉）：名称、启用、类型（只读）、优先级、并发上限、RPM、代理、附加头、备注；OAuth 另有 邮箱、套餐、账号 ID、权限范围、到期时间（只读，带倒计时）、access token、refresh token（默认遮住，各有 显示、复制）、id token（有才显示）；按钮 立即刷新、重新登录、编辑 JSON（先"显示"才能改，保存前校验）、导出、删除。API 密钥账号：密钥（显示/复制/替换）。

## 需要的后端
- 地址：内网补 http、? 和 # 处理、补充端点尾巴、探测回报最终端点。
- 策略：去权重；先按优先级分组再套策略；加 random；渠道顺序取列表顺序（替换 types.rs 的 priority/weight 和 route.rs:694-705，要做旧配置迁移）。
- 粘性 TTL 可配（现有实现的取键来源和时长要先核实）。
- OAuthTokens（types.rs:277-288）没有 scopes、id token，需加字段。
- 单账号取明文接口：只 POST，走不打码的 no-store 回复（同 admin.rs:446-451），要管理密码二次确认、限流、记审计但不记值。写回 JSON 接口同样保护。
- 认证类型区分 Bearer 网关和 x-api-key；env 块解析。
