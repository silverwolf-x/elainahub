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
## src/types.rs 新增
```rust
pub struct ReqFacts { pub effort: Option<Box<str>>, pub tier: Option<Box<str>>, pub top_p: Option<f64>, pub session: u64, pub prefix: u64 }
pub enum Transport { Http, Sse }
pub struct Try { pub seq: u8, pub channel_id: u32, pub account_id: u32, pub model_sent: String, pub status: u16, pub duration_ms: u32, pub ttft_ms: Option<u32>, pub rule: u8, pub req_headers: HeaderMap,
    pub res_headers: HeaderMap, pub events: Vec<Bytes>, pub turnstate_removed: bool, }
pub struct AttemptFacts { pub transport: Transport, pub kind: Option<String>, pub model_sent: String, pub model_hdr: Option<String>, pub model_first: Option<String>, pub model_last: Option<String>,
    pub effort_sent: Option<String>, pub effort_reported: Option<String>, pub tier_sent: Option<String>, pub tier_reported: Option<String>, pub top_p_sent: Option<f64>, pub top_p_reported: Option<f64>,
    pub reasoning_tokens: Option<u32>, pub cache_read: Option<u64>, pub finish: Option<String>, pub fallback: Option<String>, pub safety: Option<String>, pub system_fingerprint: Option<String>,
    pub upstream_request_id: Option<String>, pub ttft_ms: Option<u32>, pub body_bytes: u64, pub partial: bool }
pub enum Verdict { Mismatch { field: String, sent: String, reported: String }, DeclaredFallback { from: String, to: String }, Drift { metric: String, before: f64, after: f64 }, Signal { kind: String,
    detail: String }, NoEvidence, Insufficient }
pub struct Finding { pub detector: String, pub version: u32, pub created_ms: i64, pub channel_id: u32, pub account_id: u32, pub model: String, pub verdict: Verdict, pub sample: Option<(u64, u8)>,
    pub dedup_key: String }
pub struct QuotaWindow { pub label: String, pub used_permille: u16, pub reset_at_ms: i64, pub seen_at_ms: i64 }
```
改动：`Record` 加 `id: u64`、`req: ReqFacts`、`tries: Vec<Try>`（`attempts: u8` 由长度得出，`req_headers/res_headers` 保留客户端一侧）；`Usage` 加 `state: UsageState`（Complete、Partial、Missing）；`RequestView` 加 `tries: Vec<TryView>`（= `seq, channel, account, model_sent, status, duration_ms, ttft_ms, rule, facts`）与 `cost_nano: Option<i64>`；`ChannelView` 加 `price_permille: u32`、`windows: Vec<QuotaWindow>`。功能开关 `features: u32` 放配置快照。
## 日志格式增量
ReqFacts 的 session、prefix 为 0 表示没有；Try 是一次尝试；events 是元数据事件切片，写线程解析。 默认 SQLite（架构 17 节的表原样）。增量：`ft_facts` 加 `cache_read`、`upstream_request_id`、`session`、`prefix`；`ft_findings.verdict` 增 `signal`（改计划）；`body` 加 `hash`；`request` 加 `replay_of`（74）；余额表 `bill(channel,time,balance,currency)`（71）。
不为过渡给 `.elog` 加帧：存储（W0）先行。现有 `.elog` 历史不迁移，保留文件到过期。
## 独立工作件
| 件 | 内容 | 依赖 |
|---|---|---|
| W0 | winsqlite3 试链、存储层、保留期（51、68） | |
| W1 | 请求扫描扩展、响应事件口、Try/Record（52） | 合并性能分支 |
| W2 | 脱敏、头、turn-state（53、55） | W1 |
| W3 | 模型检查、`/facts` `/findings`、检测密钥（54） | W0、W1 |
| W4 | 提交点、空回复、额度（56、57） | W1；与调度负责人对齐 |
| W5 | 花费、正文（58、59） | W0、W1 |
| W6 | 对比页与界面（67） | W3、W5 |
| W7 | 探测、隐藏提示、缓存、二版三模块（60 到 66） | W3 |
| W8 | 71 到 74（待批） | W5、W6 |
测试：全仓库少于 10 个。只把头脱敏、turn-state 隔离并入现有流程测试；其余用 `tmp/` 一次性脚本验收后删除。
## 现有代码里先要修的
`proxy.rs`：只按 6 个头名脱敏，其他密钥类头与 turn-state 原样落盘（53）；故障转移把 `x-codex-turn-state` 带给别家（55）；收到响应头即提交，没有计划 9.2 的提交点（57）。
## 需要用户定夺（汇总，详见各卡）
单 crate；winsqlite3；DPAPI；逐对字典；std 哈希；系统压缩与整体去重；网关内指纹打分；音频/top_p 按钮；各阈值（95%、50/5/1%、30/2 倍、5 对、512 MiB）；71 到 74 是否做。
