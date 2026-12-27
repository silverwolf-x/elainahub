# 58 ft-cost：花费

**形态**（卡 01、02）：内置插件，`record`；`detail_lost` 时按用量估算。

## 用户看到什么
请求、渠道、账号、按天的美元金额。查不到价写「未定价」，不写 0。只按官方美元价算，没有倍率。

## 别人怎么做，弱在哪
- gpt-load `internal/pricing/quote.go:66-143、165-174`：先归互斥类别再乘价。
- GoModel `internal/usage/cost.go:177-235`。
- 弱点：中转实际扣费与官方价不同，算出的只是估算。

## 选择
Actions 每天合并 LiteLLM 与 models.dev，推到分支 `prices` 的 `assets/prices.json`，不开 PR。网关每 24 小时取一次（`[[feed]]`，带 ETag，走总代理，上限 4 MiB），整份检查通过才换（检查哪些见 80-next 的“B 价格”）。分支还没建出来（404 且从没取到过）时不报错，用内嵌表，24 小时后再看。两源对不上、但照官网核过的价写在 `prices.mjs` 的 `REVIEWED` 里，现在是 qwen4-max、qwen3.8-flash、qwen3.7-plus。gemini-2.5-pro、gemini-3.5-flash 不在 Google 现行价格页上，仍未定价。内嵌一份垫底，手写价格优先；整数纳美元；写线程计价；两源差超 1%、单次变超 50%、缓存读价高于输入价的条目不自动更新。别家托管的模型不收：模型名属于哪家，就只收哪家的价。
价表的键就是官方名。带日期的、`-latest` 的、只差标点的写法，厂商和每一档价格都和不带日期的名字完全一样时，写进主名字的 `same`；有一档不同就各自留一条，没有不带日期的名字时也不并。
用量按未缓存输入、缓存读、缓存写（分 TTL）、输出四类互斥归一。
关掉插件就不联网。

## 算法与复杂度
查价 O(log 模型数)，每请求 4 次乘加。

| 项 | 下界 | 计划 | 建议（改计划） |
|---|---|---|---|
| 价表 | 会用到的模型 | 压缩后 ≤300 KB | 生成期裁到常用厂商，文本内嵌不压缩（估 30 到 60 KB） |
| 历史价 | 计价时单价 | `ft_cost_price` 带生效时间 | 不变 |
| 热路径 | 0 | 0 | 0 |
| 行数（估） | | 250 + 脚本 100 | 同 |

## 数据
`ft_cost`、`ft_cost_hourly`（架构原样，含 `n_unpriced`）。约 20 字节/请求（估）。失败但计费的尝试也计。

主程序只在 `src/cost.rs` 读这几张表：请求列表和实时推送的花费、请求详情的 `bill`、`/api/usage` 的 `cost_usd` 和 `unpriced`、托盘面板的合计。实时推送在提交之后才查，花费和请求在同一个事务里写。
`ft_cost_price` 的 `note` 已经写明用了哪一档、长上下文价、低谷价，账单直接用它。账单各行先按皮美元累加再取整，加起来正好等于入账的纳美元；对不上时不给算式，写明原因。
单价每次都按主键查有没有存过。以前记在内存里，日志库损坏换新以后，用过的单价就再也不会写进去。

读的代价，在 Python 3 自带的 SQLite 3.55 上用 10 万个请求、9.5 万行小时汇总、内存库量出来的中位数，`EXPLAIN QUERY PLAN` 都走主键：一页 100 行 0.14 毫秒，1000 行 1.4 毫秒，一张账单 0.002 毫秒，按模型汇总 24 小时 0.7 毫秒、30 天 24 毫秒。按来源筛选没有索引，最坏扫完 10 万行，3.8 毫秒。

## 热路径开销
零。

## 误报与措辞
「按公开价估算」。上游没报用量记未知。订阅账号显示「按 API 价折算」。

## 失败路径
工作流任一来源拉不到：任务失败可见，沿用旧价表。网关取不到或检查不过：继续用旧的，一小时后再试，原因在 `GET /api/prices` 的 `error` 和插件页。内嵌表解析失败：构建期就失败。用量缺失或部分：金额标「不完整」。乘法溢出用饱和运算并标记。队列丢明细：按汇总估算并计 `n_estimated`。

## 和官网核对（2026-12-28）
- OpenAI 定价页：“use Short for requests with up to 272,000 input tokens, including cached input. Above 272,000 input tokens, Long rates apply to all input and output tokens in that request.” 价表用 `over: 272000`，输入总量含缓存，超过才用，整个请求都按长上下文价，一致。
- OpenAI Fast mode 页：“`service_tier: "priority"` and `service_tier: "fast"` have the same”价格，GPT-5.6 及更早的响应写 `priority`，之后的写 `fast`。价表没有 `fast` 那一档时用 `priority`。
- DeepSeek 定价页：“Peak hours are 01:00 - 04:00 and 06:00 - 10:00 UTC, Monday through Friday, excluding Chinese public holidays.” 价表的低谷时段一致，周末全天低谷。中国法定节假日全天低谷没有表达，节假日的高峰时段会多算一倍。官网只写规则，没给日期清单，所以价表里不列。

## 文件
`plugins/ft-cost/`、`assets/prices.json`、`.github/workflows/prices.yml`、存储、界面。

## 验收（mock）
四种协议各一个用量样本，金额与手算一致；未知模型「未定价」；队列满时小时花费仍增加。

## 需要用户定夺
订阅账号默认显示折算价并标注。
