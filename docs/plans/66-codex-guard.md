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
- 数字指纹不做，理由见下节。

## 花额度
自动检测只用 Codex 登录的账号，不用客户端自带的登录。冷却 12 小时，避开后每 6 小时再测，每个账号每天（UTC）至多 8 个请求。请求都写进请求记录。

## 接口
定时任务每分钟一次，被动信号命中后的复测最多晚 60 秒。按预设登录建渠道时，接口里的 `preset` 写进配置要叫 `channel`。

`GET /api/guard` 返回 `{items: [...]}`，`POST /api/guard/{账号}/check`、`POST /api/guard/{账号}/release`。插件没开时报错。

## 复杂度
选路 O(候选数 × 避开的账号数)，没有避开的账号时只看一眼空名单。

## 数字指纹为什么不做
依据是 lm-detector（MIT，本地副本 `tmp/ref/lm-detector`）的 `holdout/report/latest.md` 和 `data/unified_bank.json`。

- 许可证和覆盖面都不是问题：参考库建于 2026-12-22，89 个模型，含 gpt-5.4 到 gpt-6.3-astra。
- 一次要发 3 个请求，每个让模型写约 300 个数。
- 固定测试集完整组命中 166/178（93.3%），但作者反复用这套题调算法，报告自己说不代表稳定的真实准确率；首次尝试按网页评分流程只有 56.1%。
- 178 个完整组全部标为“证据不足”，不按固定阈值确认身份。它是闭集排名，库外模型也会排到某个库内模型上，拿它判降智、让选路避开账号不可靠。
- 网关里打分要移植它的打分代码（Rust SDK 共 2420 行），还要下载参考数据（`unified_bank.json` 24 MB，`shared_detector.bin` 13 MB）。

`ft-fingerprint` 和 `examples/fingerprint_import.py` 已删。用户少掉的只有一样：在渠道页和插件页看外部 lm-detector 报告的排名（默认关）。想测仍可直接运行 lm-detector，结果在它自己的输出里。以前导入的记录留在库里，按保留期清掉，界面不再显示。
