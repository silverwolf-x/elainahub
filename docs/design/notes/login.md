# 官方账号的接入和账号设置（源码对照）

路径简写：S=tmp/ref/sub2api，A=tmp/ref/axonhub，P=tmp/ref/CLIProxyAPI，C=tmp/ref/cc-switch，H=tmp/ref/claude-code-hub，R=tmp/ref/codex-proxy-rs；我们的在 src/。
Pi=C:/Program Files/PI-Desktop/resources/app.asar 里的 out/main/chunks/index-eoqL9tos.js（压缩代码，只能给到文件或大行号）。
S 的中文文案在 frontend/src/i18n/locales/zh/admin/accounts.ts，下表记作 S zh。"共识"指两个以上项目都有。

## 共识表

| 功能 | 谁有（文件:行） | 他们的叫法 | 我们现在 | 采纳 |
|---|---|---|---|---|
| 浏览器登录 OAuth | A internal/server/routes.go:141-142；P internal/api/server_management.go:192；Pi :312 | Browser login (default) / 手动授权（S zh:1413） | 有 src/accounts/oauth.rs:591 | 是：保持 |
| 粘贴回调网址 | S frontend/src/components/account/OAuthAuthorizationFlow.vue:1132；P server_management.go:25 | 手动授权 | 有 src/accounts/oauth.rs:650，端口被占才突出（ui/src/pages/channels/Account.tsx） | 是：改成常驻可展开 |
| 设备码登录 (Codex) | P sdk/auth/codex_device.go:27；C src-tauri/src/proxy/providers/codex_oauth_auth.rs:433；Pi :312 | Device code login | 没有 | 是：远程或端口被占时唯一省事的办法 |
| 粘贴或上传 auth.json | S zh:1485；A frontend/.../channels-action-dialog.tsx:1675、routes.go:143；P server_management.go:184 | Codex OAuth auth.json / AT 导入 | 有 src/accounts/import.rs:48、ui/src/pages/channels/Account.tsx | 是：从折叠区提到并列页签 |
| CPA 账号文件 {type,access_token,refresh_token,expired} | P server_management.go:184；我们 | auth-files | 有 src/accounts/import.rs:55 | 是：已有 |
| sub2api 整包导出 (type=sub2api-data) | S backend/internal/handler/admin/account_data.go:21（只有一家） | 导入数据 | 没有 | 是：归到"导入整个网关"那条线做 |
| 裸 refresh_token，多行 | S zh:1480、CreateAccountModal.vue:4070；R 未核对（单项确认） | 手动输入 RT | 没有，只收 JSON | 是：成本低，刷新一次即可补全 |
| 只有 access token | S zh:1484、1486（单项确认） | 手动输入 AT | 拒收 src/accounts/import.rs:62 | 否：到期即失效，维持拒收并说清原因 |
| 批量导入 | S zh:1488（多行）；R backend/crates/gateway-api/src/admin/accounts/import_tasks.rs:18；我们 | 支持多行 / import-tasks | 有 src/accounts/import.rs:28，上限 1000（:13） | 是：加逐条结果表；不做后台任务 |
| 读本机登录文件 | 我们 src/accounts/import.rs 的 read_local；其余项目未核对 | 从本机导入 | 有 ui/src/pages/channels/Account.tsx | 是：保留，须用户点击 |
| Claude：OAuth、粘贴码、凭据文件 | P cmd/server/main.go:1020；A frontend/src/features/channels/data/config_providers.ts:136 | claude-login / Claude Code | 有 src/accounts/import.rs:45（claudeAiOauth） | 是：已有 |
| Claude：sessionKey Cookie 自动授权 | S zh:1414、CreateAccountModal.vue:4069（单项） | Cookie 自动授权 | 没有 | 否：要模拟网页端，风险高且只有一家 |
| Claude：Setup Token | S zh:784（单项确认） | Setup Token（长期有效） | 没有 | 暂缓：单一项目 |
| 登录是渠道类型，不是独立页 | A config_providers.ts:136-147 与 locales/zh-CN/channels.json:767-769（官方/auth.json/第三方）；S CreateAccountModal.vue:302、332（oauth-based/apikey 两张卡） | 认证方式 | 半有：预置渠道里"账号登录"按钮 ui/src/pages/channels/Account.tsx | 是 |
| Responses WebSocket | A zh-CN/channels.json:389、dialog:819；S zh:821-832（多种模式）；P config.example.yaml:918 | WebSocket / WS mode | 没有（src/ 里搜不到） | 是：只给一个开关，不照搬 6 种模式 |
| Fast / priority | C src/components/providers/forms/CodexOAuthSection.tsx:398；H messages/zh-CN/settings/providers/form/sections.json:220；P config.example.yaml:375 | FAST mode / Service Tier 覆写 | 只记账识别 src/forward/scan.rs:91，不能改写 | 是：三选一 |
| 5h / 7d 额度窗口 | S AccountUsageCell.vue:46、57；R backend/crates/gateway-api/tests/admin/errors.rs:418 | 5h / 7d | 有 ui/src/pages/channels/Account.tsx、src/accounts/quota.rs | 是：改成两条进度条加重置时间 |
| 重置额度券 | S zh:611；A internal/server/biz/provider_quota/codex_checker.go:79 | 重置配额 / resets | 有 ui/src/pages/channels/Account.tsx、166，src/admin/mod.rs:338 | 是：已有 |
| 套餐显示 | S zh:868；我们 | 订阅档位 | 有 ui/src/pages/channels/Account.tsx、90 | 是：做成徽标；不做手动覆盖 |
| 图片生成工具开关 | P config.example.yaml:1474；H sections.json:210 | disable-image-generation / imageGeneration | 没有 | 是：跟随客户端/关闭 |
| Compact 模式 | S zh:914-919（单项确认） | 自动/强制开启/强制关闭 | 没有 | 否：单一项目 |
| 只许官方 Codex 客户端 | S zh:871（单项） | 仅允许 Codex 官方客户端 | 没有 | 否：个人网关用不上 |
| originator / User-Agent | Pi（授权网址带 originator）；R 数据面透传客户端值 backend/crates/gateway-api/tests/data_plane/responses/mod.rs:577-684 | originator | 透传 src/routing/route.rs:144、src/server.rs:244 | 是：保持透传，不出开关 |
| 账号隐私（关训练） | S zh:247、252（单项） | 设置隐私 | 没有 | 否：替用户改官方账号设置 |

未查到、不下结论：store 和 prompt_cache_key 的开关（P config.example.yaml:220、1114 只讲缓存键的会话粘性与派生）。

## 建议的界面

### 添加账号（渠道类型为 Codex 或 Claude 时；密钥渠道不变）
新建渠道时先选类型卡片："Codex（ChatGPT 订阅）""Claude（订阅）""API 密钥"。选订阅类型直接进下面的面板。
顶部分段按钮"添加方式"，默认"浏览器登录"：

1. 浏览器登录：按钮[打开登录页]、链接[复制]；文本框"回调网址"（默认折叠）。说明："登录后会自动返回；没返回就把浏览器最后的网址粘到这里。"
2. 设备码（仅 Codex）：只读大字"验证码"、按钮[打开验证页]、状态"等待中/剩余时间"。说明："在任意设备打开验证页，输入这个码。"
3. 粘贴内容：多行文本框"账号内容"加文件选择"选择文件"（可多选）。说明："支持 auth.json、CLIProxyAPI 账号文件、refresh_token，一行一个。"
4. 从本机导入：按钮[读取本机登录]，显示将读的路径（~/.codex/auth.json 或 ~/.claude/.credentials.json）。说明："只在点击时读取一次。"

面板底部固定提示："刷新令牌只能用一次，导入后原客户端可能要重新登录；两边都要用请选浏览器登录。"
多条导入后显示结果表：序号、邮箱、结果（新增/更新/失败）、原因。
"客户端自己的登录"（直通，不保存）保留为单独一行开关。

### 账号卡片
徽标：套餐（Plus/Pro/Team/Max）、状态。两条进度条"5 小时"和"7 天"，各带"几点重置"。"重置券 N 张"加[使用]。"订阅到 日期"。

### ChatGPT 专用（渠道设置里一个分组，只在 Codex 订阅渠道出现）
| 字段 | 控件 | 默认 | 一行说明 |
|---|---|---|---|
| WebSocket 连接上游 | 开关 | 关 | 用 WebSocket 调 Responses 接口，连不上时退回 HTTP。 |
| 服务档位 | 三选一：跟随客户端 / Fast / 标准 | 跟随客户端 | Fast 即 priority，更快也更耗额度。 |
| 图片生成工具 | 二选一：跟随客户端 / 关闭 | 跟随客户端 | 关闭后从请求里去掉 image_generation。 |

顺序：传输、档位、工具。originator、User-Agent、缓存键一律透传，不做设置项。codex-guard 和 agent-codex 是插件，各自在插件页配置，不并进这个分组。

## 需要的后端
- 设备码：调 deviceauth/usercode 和 deviceauth/token（P sdk/auth/codex_device.go:27-30），复用现有登录票据轮询。
- src/accounts/import.rs：识别裸 refresh_token 行（导入时刷新一次，需指明 Codex 或 Claude）；逐条结果带邮箱。
- sub2api-data 包解析（与整网关导入一起）。
- 渠道配置加三个字段：上游 WebSocket、服务档位覆写、图片工具。其中 WebSocket 是新传输实现，工作量最大，应单独写 plan；后两个是请求体改写。
- 复杂度：导入解析 O(文本长度)；档位和工具改写在请求体上一次扫描 O(请求体长度)。

## 没核对的
只读源码，没有运行任何项目，没有编译，也没有联网。R 的导入格式、Gemini 的登录方式、各项目的 store 开关这次没查。
