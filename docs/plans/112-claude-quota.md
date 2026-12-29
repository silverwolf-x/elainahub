# Claude 账号的限额和 API 花费

## 限额

`POST /api/accounts/{id}/quota` 手动刷新，渠道停用时也可用。定时任务跳过停用渠道。普通 OAuth 登录走官方用量接口，非官方渠道的 API 密钥查余额。

官方 Anthropic 渠道的长期令牌和 API 密钥从真实响应头读限额。启动后没有窗口时自动探测，换类型后立即探测。每次探测发送 hi，最多输出 1 个 token，会计费，长期令牌可能开启新的 5 小时窗口。长期令牌先问预设里的 Fable，未获得窗口时再问 Haiku，401 则停止并提示重新生成令牌。API 密钥只问一次 Haiku。

查额度和检测渠道共用真实请求的 R31。只记 401 或明确说明密钥失效的 400、403，成功清零，429 即使带有额度窗口也不清零。没有刷新令牌的 Claude 账号在 `key_tail` 中只显示访问令牌末四位。

成功或 429 时读取 `anthropic-ratelimit-unified-{5h,7d,7d_oi}-{utilization,reset}`，其中 `7d_oi` 是 Fable 周限额。普通请求数和 token 速率头不能换算成套餐限额。未查过时 `usage_checked_ms` 为 0。查过后记录毫秒时间，API 密钥未返回窗口时 `usage_error` 为 `login.key_no_limits`，提示粘贴 `claude setup-token` 生成的令牌；该提示不计入失败退避。失败时同一字段显示原因。

## API 花费

做法照 claude-terminal 的 `apiSpend.js`。Admin 密钥（`sk-ant-admin…`）不能调模型，所以它不是账号，是官方 Anthropic 渠道上的设置：选路、检测、指纹、测试、余额轮询都遍历账号，碰不到它。

存储（`[[upstream]]`）：

| 字段 | 作用 |
| --- | --- |
| `admin_key` | Admin 密钥，写进配置后换成 `secret:` 引用 |
| `api_credit` | 额度金额（美元）。0 表示只显示已花 |
| `credit_day` | 每月几号更新，0 表示按自然月 |
| `credit_since` | 一次性赠送额度的发放日 `YYYY-MM-DD`，填了就从这天累计 |

接口：`POST /api/upstreams/{id}/spend`，返回 `spent`、`today`、`estimated`、`unpriced_tokens`、`start`、`resets`、`price_error`。只在打开页面和点刷新时查，不定时。过完的 UTC 日用 cost_report 的官方金额；今天和报告还没出的日子用 usage_report 的 token 数乘价表，界面标 ≈。每份报告最多 24 页，超过就报错。密钥只发给 api.anthropic.com，报错里去掉。

## 和现有网关比

在 `tmp/ref` 的源码里核对过：

| | 做法 | 出处 |
| --- | --- | --- |
| sub2api | OAuth 账号查官方用量接口；响应头的 `7d_oi` 当 Fable 周限额 | `backend/internal/repository/claude_usage_service.go:16`、`backend/internal/service/account_usage_service.go:237`、`:320` |
| AxonHub | 地址是官方时查 OAuth 用量接口，自定义地址发请求读响应头 | `internal/server/biz/provider_quota/claudecode_usage.go:46-61`、`internal/server/biz/provider_quota.go:318-323` |
| new-api | 按渠道类型查余额，Anthropic 不在列表里，返回 `Not implemented yet` | `controller/channel-billing.go:647-678` |

在这三个仓库里搜 `cost_report`、`usage_report/messages`、`sk-ant-admin` 没有命中：没有一家用 Admin 密钥查组织花费。花费部分是照 claude-terminal 加的，理由是同一组织的额度还被别的程序用，只有官方账单是全的。

两家都区分 OAuth 和 API 密钥。长期令牌无法用 OAuth 用量接口，探测走 Messages。参考 sub2api 的无工具请求，使用 Bearer、`anthropic-version: 2023-06-01`、`x-app: cli`、`anthropic-dangerous-direct-browser-access: true`，beta 合并为 `claude-code-20250219,oauth-2025-04-20,interleaved-thinking-2025-05-14`，system 用 Claude Code 文本块。只改长期令牌探测，不改客户端转发。AxonHub 探测固定用 `claude-haiku-4-5`。这里从预设取 `claude-fable-5-2` 和 `claude-haiku-5-5`，为读到 Fable 周限额并随预设更新，避免再维护一份型号表。
