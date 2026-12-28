# 站点导入：把一个 new-api / sub2api 站点整个导进来（只读调研，未编译、未联网、未实测任何站点）

路径省略前缀：M=metapi/src/server，N=new-api，S=sub2api/backend/internal，根都在 tmp/ref。

## 结论
- 用户记的网关就是 metapi："中转站的中转站"，聚合 New API / Sub2API（metapi/README_CN.md 开头）。
- "整站导入"在读过源码的项目里只有 metapi 一家做全，不算共识。all-api-hub 只在 README 里被提到（metapi/README_CN.md:446），没有源码，未核实。
- 有共识的只有"用站点凭据查余额"。

## 对照表
| 功能 | 谁有（file:line） | 他们的叫法 | 我们现在 | 取不取 |
|---|---|---|---|---|
| 查站点余额 | M/services/platforms/newApi.ts:1124；claude-code-hub/src/lib/provider-balance/endpoints.ts:33-37（共识） | 余额 | 有 src/accounts/balance.rs:52-55（用密钥查） | 取：账户余额另用站点凭据查 |
| 系统访问令牌+用户 ID | M/services/platforms/base.ts:69；cc-switch/src-tauri/src/deeplink/mod.rs:197-200（共识） | 系统访问令牌 | 没有 | 取：首选登录方式 |
| 站点实体（一站多账号多密钥） | 仅 metapi M/db/schema.ts:12,70,102 | 站点/账号/令牌 | 没有（src/config/mod.rs:70 只有渠道） | 取：用户点名 |
| 自动识别平台 | 仅 metapi web/pages/Sites.tsx:252,1069 | 平台类型（可自动检测） | 没有 | 取：少填一项 |
| 账号密码登录 | 仅 metapi M/services/platforms/newApi.ts:773、sub2api.ts:728 | 账号密码 | 没有 | 取：密码用完即丢 |
| Cookie 登录 | 仅 metapi newApi.ts:1270-1275 | 会话 Cookie | 没有 | 不取：易过期、权限过大 |
| 拉分组和倍率 | 仅 metapi newApi.ts:1259、sub2api.ts:383-387 | 分组 | 没有 | 取 |
| 列出/创建分组密钥 | 仅 metapi newApiTokenList.ts:55,82、newApi.ts:1230、sub2api.ts:486 | 令牌 | 没有 | 取；界面叫"密钥" |
| 公告 | 仅 metapi newApiProtocol.ts:114、sub2api.ts:964、schema.ts:593 | 站点公告 | 没有 | 取：只显示 |
| 签到 | 仅 metapi newApi.ts:80 | 签到 | 没有 | 不取：有 Turnstile，像刷号 |
| sub2api 作为普通上游类型 | gpt-load/internal/channel/modules/sub2api.go:9-38；octopus/web/src/lib/channel-presets.tsx:42（New API 预设） | 预设 | 有 channels/ 预设和 balance.rs | 已有，复用 |

## 上游接口（已对服务端路由）
| 用途 | new-api（N/router/api-router.go） | sub2api（S/server/routes） |
|---|---|---|
| 登录 | POST /api/user/login :81（Turnstile）；2FA /login/2fa :82 | POST /api/v1/auth/login auth.go:38；2fa :41 |
| 续期 | /api/user/auth/refresh :77（Cookie） | POST /api/v1/auth/refresh auth.go:54 |
| 分组+倍率 | GET /api/user/self/groups :99，回 {ratio,desc}，auto 的 ratio 是字符串（N/controller/group.go:26-54） | GET /api/v1/groups/available、/groups/rates user.go:95-96 |
| 分组里的模型 | GET /api/pricing :38，每个模型带 enable_groups（N/model/pricing.go:46；controller/pricing.go:42-70） | GET /api/v1/channels/available user.go:102（handler/available_channel_handler.go:54-62,105-118） |
| 列密钥 | GET /api/token/ :296，打码（controller/token.go:57-62）；明文 POST /api/token/:id/key :300，严格限流 | GET /api/v1/keys user.go:85 |
| 建密钥 | POST /api/token/ :301，只回 success（token.go:365-384），要再列一次按名字找 | POST /api/v1/keys user.go:87，{name,group_id}（handler/api_key_handler.go:34-36） |
| 余额 | GET /api/user/self :100 | metapi 用 /api/v1/auth/me（sub2api.ts:681） |
| 公告/状态 | /api/notice :32、/api/status :28 | /api/v1/announcements user.go:125 |

注意：这份 new-api 源码里没搜到 New-Api-User 头，但 metapi 要发它（base.ts:69,282）。旧部署大概率需要（推断），有用户 ID 就发。
sub2api 的 channels/available 能否被站长关掉没核实；拿不到时用新建的密钥调 /v1/models。

## 同步规则（照 metapi，加保守项）
1. 上游密钥没了或停用：本地停用并标"站点已删除"，不删（M/services/accountTokenService.ts:56-64,638-648）。
2. 列表读取失败、翻页中断、401：什么都不改（sub2api.ts:495-499 注释同义）。
3. 打码值对不上唯一一条时不认（accountTokenService.ts:642-647）。
4. 分组消失：对应渠道停用并标记。模型消失：从发现结果里去掉，手写别名保留。
5. 新分组：只提示"有 N 个新分组"，不自动建渠道、不自动建密钥。
6. 同步不覆盖用户改过的名称、优先级、权重、开关。

## 建议的界面
入口：渠道页"添加"菜单里加"导入站点"。三步。

第 1 步 站点
| 字段 | 控件 | 默认 | 一行帮助 |
|---|---|---|---|
| 站点地址 | 输入框 | 空 | 首页地址，不带 /v1 |
| 类型 | 药丸 自动/New API/Sub2API | 自动 | 读 /api/status 识别 |
| 登录方式 | 分段按钮，随类型变 | New API：访问令牌；Sub2API：账号密码 | |
| 访问令牌 + 用户 ID | 密码框 + 数字框 | 空 | 站点"个人设置"里生成 |
| 账号 + 密码 | 两个输入框 | 空 | 密码只用一次，不保存 |
| 刷新令牌 | 密码框（仅 Sub2API） | 空 | 站点开了人机验证时用 |

第 2 步 分组（表格）
列：勾选 | 分组（名称+说明） | 倍率药丸"0.8×" | 模型（数量，点开是药丸） | 密钥（下拉：已有密钥打码 / "创建密钥"） | 渠道名（默认"站点 · 分组"，可改）。
- 默认全不勾；表头"全选"。"创建密钥"默认不选中，没密钥的行勾上时才变成它。
- 底部写明："将创建 N 个密钥、导入 M 个渠道"，按钮"导入"。
- auto 分组倍率显示"自动"。

第 3 步 结果：逐行 成功 / 失败原因。部分失败保留成功项，"重试"只跑失败行，先按名字查已建密钥，不重复建。

渠道列表：站点是一行组标题：名称、类型药丸、余额、公告图标（有未读点）、上次同步时间、"同步"、"打开站点"、"…"（重新登录 / 删除站点）。
下面缩进的是普通渠道，和手工渠道一样可测试、改优先级、权重、别名、开关。删除站点时问"渠道一起删 / 保留为普通渠道"，不删站点上的密钥。
官方价：费用仍只按官方美元价算。分组倍率只作信息药丸，不进费用、不进选路；悬停写"站点倍率，仅供参考"。余额按站点 quota_per_unit 换算（src/accounts/balance.rs:127-146）。

## 需要的后端
- 配置：加 sites[{id,name,url,kind,user_id}]；Channel 加可选 site{id,group}（src/config/mod.rs:70）。账号、选路不变。
- 凭据：访问令牌、刷新令牌、密钥都进现有 DPAPI 保险箱（src/secrets.rs:13,106），配置只存引用。metapi 只加密密码（M/services/accountCredentialService.ts:12-37），访问令牌是普通文本列（schema.ts:75，推断未加密），我们不照做。
- 接口：探测类型、登录（含 2FA 第二步）、列分组和模型、列/建密钥、导入、同步。
- 同步：手动按钮 + 低频定时；复用余额的退避（src/accounts/mod.rs:856-864）。串行请求，读明文密钥逐个、遇 429 停。
- 复杂度：分组×模型一次遍历 pricing，O(模型数×分组数) 时间和空间。
- 按项目规则应做成插件，并先写 docs/plans/。

## 风险
- 站点条款可能禁止脚本登录或批量建密钥，导入页写一句提醒。
- Turnstile / 验证码（api-router.go:81；S/handler/auth_handler.go:186）和 2FA 会让密码登录失败：提示改用访问令牌或刷新令牌，不绕过验证。
- 限流：sub2api 登录 20 次/分（auth.go:38）；new-api 读密钥走 CriticalRateLimit（api-router.go:300）。
- 访问令牌权限等于整个账号（能充值、删密钥），泄露比单个密钥严重。
- sub2api 刷新令牌可能每次轮换（推断，未核实），换到新的要立刻落盘。
- 没验证：任何真实站点的返回形状；旧版 new-api / 分叉的兼容性。
