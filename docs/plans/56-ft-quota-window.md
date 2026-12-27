# 56 ft-quota-window：额度窗口

**形态**（卡 01、02）：读头和窗口状态在核心（`accounts.rs`），账号页和「剩余额度多的先用」都要它；本插件只做 `pick` 里的回避。

## 用户看到什么
每渠道/账号：5 小时、7 天（或主、次）已用百分比、重置时间、数据时间。快用完时请求详情写「回避：额度 96%」。

## 别人怎么做，弱在哪
- cpamp `apps/manager-server/internal/usage/claude_quota_headers.go:194-211`：解析 `anthropic-ratelimit-unified-*`。
- ccLoad `internal/util/classifier.go:778-810`：从限流信息定恢复时间。
- 现状 `health.rs` 只存百分比字符串，没有重置时间，不参与选路。

## 选择
从每次响应头读，零额外请求。读 `anthropic-ratelimit-unified-{5h,7d}-{utilization,reset}`、`x-codex-{primary,secondary}-{used-percent,window-minutes,reset-at}`。结构 `{used_permille:u16, reset_at:i64, seen_at:i64}`，每账号最多 2 个。
选路：任一窗口 ≥95% 且未过重置时间，且**同层**还有别的可用候选，则回避（计划语义）。过了重置时间视为未知。键为账号；多账号落地前为渠道。
放弃：主动查额度接口；跨层下沉（计划明确不做）。

## 算法与复杂度
读头 O(1)；选路 O(C)。

| 项 | 下界 | 计划 | 建议 |
|---|---|---|---|
| 状态 | 每账号 2 组数 | head + rank 钩子 | 选路函数里一个判断 |
| 分配/请求 | 0 | `RankHint.avoid` Vec | 0（位图） |
| 行数（估） | | 180 | 90 |

## 数据
不建表。原始头在 `ft-headers`。重启后为空，首个响应后恢复。

## 热路径开销
至多 10 次头查找加一次锁（现状同级）。

## 误报与措辞
上游自报；中转常不给或给假值；多设备共用账号时滞后。显示「上游自报，N 分钟前」。无头：「无额度数据」，不猜。

## 失败路径
数值解析失败、超过 100、重置时间在过去：忽略该窗口并计数。429 冷却照常（在核心里），与本功能开关无关。

## 文件
`src/health.rs`、`src/proxy.rs`、`src/admin.rs`、`src/ui.html`。

## 验收（mock）
回 96% 与未来重置时间：两渠道同层时下次走另一个；只有一个时照常用；重置时间过后恢复。

## 需要用户定夺
阈值 95%（计划没给数字，我定的）。更低换号更早、浪费额度；更高更容易撞 429。
