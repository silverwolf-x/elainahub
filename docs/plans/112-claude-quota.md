# Claude 账号的限额和 API 花费

## 限额

`POST /api/accounts/{id}/quota` 是唯一入口。账号自己决定怎么查：OAuth 登录走官方用量接口；长期令牌和官方 Anthropic 渠道的 API 密钥发一次 hi 读 `anthropic-ratelimit-unified-*` 头；其余密钥查余额。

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

AxonHub、sub2api、new-api 按自己记下的请求算花费，查上游的只有余额接口；Anthropic 没有余额接口，也没见它们用 Admin 密钥查组织花费。这里和它们不同，是因为同一组织的额度还被别的程序用，只有官方账单是全的。
