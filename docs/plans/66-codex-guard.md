# 66 codex-guard：Codex 防降智

**形态**：默认编译进来的插件，`pick`、`record`、`task`。取代 `probe`。总设计见 80 的 G 节，证据见 `docs/research/08-degradation.md`。

## 状态机
| 现在 | 事件 | 变成 |
|---|---|---|
| unknown、clear | 被动信号，且不在冷却期 | suspect，马上测 |
| unknown、clear | 手动检测命中 | suspect，30 分钟后复检 |
| suspect | 连着 2 轮命中 | degraded，选路避开 |
| suspect | 一轮正常 | clear |
| suspect | 连着 3 轮说不准 | unknown，不再花钱 |
| degraded | 连着 2 轮正常 | clear，自动放回 |
| degraded | 命中或说不准 | 不变，过 6 小时再测 |
| 任何 | 手动放回 | unknown |

被动信号从不直接下结论。避开不等于停用：同一层候选全被避开时，主程序照样用它。

## 信号和检测
- 被动：上游回报的模型和发出的不同；没有指定 `top_p` 却回报 0.98；安全缓冲头写着关闭。头缺失不算，研究里没有依据。后两条只看 `gpt-6.3-astra`。
- 主动：10 毫秒音频、`top_p`，各 1 个请求。第一轮默认只用音频，复检默认两种都用。两种结果不一致记为说不准。
- 数字指纹还没有搬进来，`ft-fingerprint`（导入外部报告）留到那时再删。

## 花额度
自动检测只用 Codex 登录的账号，不用客户端自带的登录。冷却 12 小时，避开后每 6 小时再测，每个账号每天（UTC）至多 8 个请求。请求都写进请求记录。

## 接口
`GET /api/guard` 返回 `{items: [...]}`，`POST /api/guard/{账号}/check`、`POST /api/guard/{账号}/release`。插件没开时报错。

## 复杂度
选路 O(候选数 × 避开的账号数)，没有避开的账号时只看一眼空名单。
