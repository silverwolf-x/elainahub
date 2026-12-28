# 56 额度窗口

**形态**：已并进核心，不是插件。读头在 `src/accounts/mod.rs` 和 `src/accounts/quota.rs`，回避在 `src/routing/route.rs`。设置是 `[server]` 的 `quota_percent`（默认 95，0 关，范围 0 到 100）。账号页和“剩余额度多的先用”都用它的数据。

## 用户看到什么
账号的额度窗口：Claude 是 5 小时、7 天，Codex 是 primary、secondary。存了已用千分比、重置时间和数据时间（`seen_at_ms`）。快用完时请求详情记下选路原因 `attempt.quota`，即“额度已用 N%，先用别的账号”。界面上额度条的具体显示未逐项核对。

## 别人怎么做，弱在哪
- cpamp `apps/manager-server/internal/usage/claude_quota_headers.go:194-211`：解析 `anthropic-ratelimit-unified-*`。
- ccLoad `internal/util/classifier.go:778-810`：从限流信息定恢复时间。
- 旧版 `health.rs` 只存百分比字符串，没有重置时间，不参与选路。

## 选择
每次响应都从头里读，零额外请求。读的头（`src/accounts/quota.rs`）：Claude 的 `anthropic-ratelimit-unified-{5h,7d}-{utilization,reset}`（已用是 0 到 1 的小数，重置是 Unix 秒）；Codex 的 `x-codex-{primary,secondary}-{used-percent,window-minutes,reset-at}`（已用是百分数）。每账号最多 8 个窗口（`WINDOWS = 8`），满了换掉重置时间最早的（`accounts.rs`）。

选路（`src/routing/route.rs`）：取账号所有整体窗口里最满的那个（带空格的按模型细分窗口不算）。已用 ≥ `quota_percent` 且重置时间还没到，就算“快用完”，靠后。

- 只在**同一个渠道**里还有别的可用账号时才回避，不会因此换到下一个渠道（代码注释写明的规则）。
- 过了重置时间视为没有用量，照常用。一直不用它，就再也收不到新的数字。
- `quota_percent = 0` 时完全不管。

放弃：主动查额度接口；跨渠道回避。

## 算法与复杂度
读头：每个响应固定 4 组头查找，一次加锁。选路：O(候选数)，回避用位图（前 64 个候选）。空间：每账号 8 个窗口。

## 数据
不建表。原始头在请求头记录里。重启后为空，首个响应后恢复。

## 误报与措辞
上游自报；中转常不给或给假值；多设备共用账号时滞后。没有数据就不猜，界面写“上游还没有报额度”（`app.zh.toml` 的 `no_quota`）。

## 失败路径
解析失败、重置时间在过去：忽略该窗口，计入 `bad_quota`，登录时提示“读不懂的额度头”（`accounts.rs`）。429 冷却照常（`accounts/cooling.rs`），与本设置无关。

## 验收（本机实测，不写成测试）
回 96% 与未来重置时间：同一渠道两个账号时下次走另一个；只有一个时照常用；重置时间过后恢复。

## 需要用户定夺
默认阈值 95%（计划没给数字，我定的，设置页可选 80、90、95、100）。更低换号更早、浪费额度；更高更容易撞 429。
