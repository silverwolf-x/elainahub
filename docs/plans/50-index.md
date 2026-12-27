# 50 索引：降智检测与可观测性

依据：PLAN.md、architecture.md、features.md。实现比计划轻处在各卡标「改计划」，用户可否决。本分支只有计划，没有实现；行数、体积多为估计。

| 卡 | 内容 | 计划地位 | 可靠度 | 默认 |
|---|---|---|---|---|
| 51 | 框架、存储、调度 | 实现选型 | | |
| 52 ft-facts | 每次尝试事实 | 一版 | 原始记录 | 开 |
| 53 ft-headers | 四向头与脱敏 | 一版 | 原始记录 | 开 |
| 54 ft-model-check | 模型、强度、档位 | 一版；强度档位扩展 | 误报低，**漏报真实存在** | 开 |
| 55 ft-turnstate | 清会话状态 | 一版 | 防护，非检测 | 开 |
| 56 ft-quota-window | 额度窗口 | 一版 | 上游自报 | 开 |
| 57 ft-empty-guard | 空回复换家 | 一版 | 可能重复计费 | 关 |
| 58 ft-cost | 花费 | 一版 | 估算 | 开 |
| 59 ft-bodies | 失败正文 | 一版 | 原始记录 | 开 |
| 60 ft-lattice | 516 格点 | 二版 | 仅 gpt-5.5，弱 | 关 |
| 61 ft-fingerprint | 指纹导入 | 二版 | 中，闭集排名 | 关 |
| 62 ft-anchor | 自身漂移与锚点 | 二版 | 弱；只能测大降幅 | 关 |
| 64 | 隐藏提示词 | 扩展 | 多计量可靠，原因不明 | 手动 |
| 65 | 缓存未生效 | 扩展 | 中偏低 | 开 |
| 66 | 音频、top_p 探测 | 扩展 | 低，经验规则 | 手动 |
| 67、68 | 对比表；保留与磁盘（强度档位检测并入 54，漂移并入 62，故无 63） | 扩展；一版 | | |
| 70 到 74 | 想法与四张卡 | 超出计划 | | 待批 |
## 共享类型
已并入 `src/types.rs` 的「v0.2 契约」一节：`ReqFacts, Transport, Try, AttemptFacts, Verdict, Finding, QuotaWindow, UsageState, TryView, RequestRecord`。
## 日志格式增量
ReqFacts 的 session、prefix 为 0 表示没有；Try 是一次尝试；events 是元数据事件切片，写线程解析。 默认 SQLite（架构 17 节的表原样）。增量：`ft_facts` 加 `cache_read`、`upstream_request_id`、`session`、`prefix`；`ft_findings.verdict` 增 `signal`（改计划）；`body` 加 `hash`；`request` 加 `replay_of`（74）；余额表 `bill(channel,time,balance,currency)`（71）。
不为过渡给 `.elog` 加帧：存储（W0）先行。现有 `.elog` 历史不迁移，保留文件到过期。
## 工作件
W0 到 W8 已并入 [design-v0.2.md](../design-v0.2.md) 第 7 节的统一分工。
测试：全仓库少于 10 个。只把头脱敏、turn-state 隔离并入现有流程测试；其余用 `tmp/` 一次性脚本验收后删除。
## 现有代码里先要修的
`proxy.rs`：只按 6 个头名脱敏，其他密钥类头与 turn-state 原样落盘（53）；故障转移把 `x-codex-turn-state` 带给别家（55）；收到响应头即提交，没有计划 9.2 的提交点（57）。
## 需要用户定夺（汇总，详见各卡）
插件机制（卡 01）；winsqlite3；DPAPI；逐对字典；std 哈希；系统压缩与整体去重；网关内指纹打分；音频/top_p 按钮；各阈值（95%、50/5/1%、30/2 倍、5 对、512 MiB）；71 到 74 是否做。
