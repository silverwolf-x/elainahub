# B 降智：已知事实、检测方法与接口

> **与最终方案的关系。** 先做“请求的模型对比服务器报告的模型”，主动探测放在网关外面。折叠续写、命中重试和 turn-state 注入都不做。各仓库的 commit 见 [README.md](README.md)。文中 `tmp/` 下的脚本、数据库和克隆只留在本机，不在仓库里。文中 `PLAN.md` 和架构文档的行号指第一版规划。


取证日 2026-12-27。标记：**[官]** 厂商文档或官方源码；**[自报]** 单方测量；**[推断]** 我的推理；**[算]** 我跑过的计算。
仓库路径省略 `tmp/ref/`。`codex@0b24cbb` 指 `openai/codex` 提交 `0b24cbb599bf`，路径省略 `codex-rs/`。

## 1. 结论

1. **“降智”是五件事，不能用一个分数判断。** 见第 2 节。
2. **最先做的检测器是“请求的模型对比服务器报告的模型”。** 它被动、零额外请求，而且是 Codex 官方客户端自己用的办法。
3. **它会漏报。** 报告一致，只能写“未见证据”，不能写“正常”。
4. **数字指纹是目前最好的主动补充。** 它是闭集排名，不是身份证明。放在网关外面，手动跑。
5. **516 规则已过时。** 它只对 gpt-5.5 有清楚证据，对 5.6 折叠续写的正确率收益是 0。
6. **`x-codex-turn-state` 的长度已失效，注入无效。** 官方还明确禁止跨轮次使用。
7. **安全缓冲头不是降智标志。** 只记录，不判断。
8. **计划要改四处：** 每次尝试记录事实和脱敏后的头；换凭据时删除 `x-codex-turn-state`；每个检测功能一个独立 crate；删掉 `PLAN.md:142` 的“一键写入客户端配置”，它与纯网关目标冲突。

## 2. 实际知道什么

| 类型 | 已知事实 | 证据强度 |
|---|---|---|
| 厂商安全改派 | Codex 把 `OpenAI-Model` 定义为“后端安全改派时可能与请求不同”（`codex@0b24cbb codex-api/src/common.rs:211-213`）。不同就发改派事件，原因写成高风险网络活动（`core/src/session/mod.rs:5619-5657`） | [官] 强 |
| 账号受限 | 帮助中心写明，可疑活动可能导致 “temporary downgrade”（[文章](https://help.openai.com/en/articles/10258669-troubleshooting-model-feature-access-issues)）。没有说换成哪个模型，也没有说会不会提示 | [官] 中 |
| 静默换成 Luna | 用户抓包：926 个响应里 764 个的 `response.model` 是 `gpt-5.6-luna`，请求的是 `gpt-6-astra`（[46632 评论](https://github.com/openai/codex/issues/46632#issuecomment-5774312472)）。82.5% [算]。12 月多份报告只有指纹和音频证据（[70216](https://github.com/openai/codex/issues/70216)、[69123](https://github.com/openai/codex/issues/69123)） | [自报] 中，多人独立，但官方未确认 |
| 推理被截断 | gpt-5.5 停在 516 的比例异常：在达到 516 的响应中占 44.0%（[30364](https://github.com/openai/codex/issues/30364)）。随机落点是 1/518，约高 228 倍 [算] | [自报] 现象强，原因未知 |
| 客户端或配置变化 | Anthropic 2026-04-23 复盘：Claude Code 改了默认推理强度、丢了 thinking 历史、改了提示词。“The API was not impacted.”（[原文](https://www.anthropic.com/engineering/april-23-postmortem)） | [官] 强 |

**Claude。**

- 官方称 “We never reduce model quality due to demand, time of day, or server load.”（[2025-09 复盘](https://www.anthropic.com/engineering/a-postmortem-of-three-recent-issues)）。同一篇承认路由错误等基础设施缺陷曾降低质量。
- 现在有公开的服务端回退，要由请求方启用。安全分类器拒绝后换模型，之后约 1 小时可能直接走回退模型。响应会写明是谁答的（[文档](https://platform.claude.com/docs/en/build-with-claude/refusals-and-fallback/server-side-fallback)）。
- 没有找到 Claude 静默换模型的可靠证据。

**中转站。** 换模型是真实风险。学术测试在 2024 年夏天发现，31 个 Llama 接口里有 11 个的输出分布与官方权重不同（[arXiv 2410.20247](https://arxiv.org/abs/2410.20247)）。另一篇认为只靠软件检测不可靠，细微替换容易漏（[arXiv 2504.04715](https://arxiv.org/abs/2504.04715)）。

**要纠正的说法。**

- “官方 23 分钟关闭 29353”不对。关闭者是提交人自己（该 issue 的 events 接口）。
- 30364 由 `etraut-openai` 以 completed 关闭。我取到的 188 条评论里没有带维护者标记的说明，**不能当作已修复**。
- “只针对第三方客户端”不成立。官方 CLI 也有。一份测试中，`codex exec` 用两种登录各 18/20 命中，不带工具的裸请求 0/20（[评论](https://github.com/openai/codex/issues/30364#issuecomment-4886072266)，[自报]）。

## 3. (a) 被动信号

额外请求都是 0。

| 信号 | 字段和读取位置 | 误报与漏报 | 现状 | 用法 |
|---|---|---|---|---|
| **服务器报告的模型** | 头 `openai-model`；流内 `response.headers` 或顶层 `headers` 里的 `openai-model`、`x-openai-model`（`codex@0b24cbb codex-api/src/sse/responses.rs:57-61, 212-226, 328-338`）；正文 `response.model`（`codex-retry-gateway/gateway.mjs:445-454`）；Messages 的 `model` | 误报低，来自别名和日期后缀。**漏报真实存在**：有账号被客服确认受限，字段仍写 Astra（[评论](https://github.com/openai/codex/issues/46632#issuecomment-5886998165)）。中转可改写 | 有效 | **首发** |
| **Claude 回退** | `usage.iterations[].type == "fallback_message"`；`content[].type == "fallback"` 的 `from`、`to`、`trigger`（[文档](https://platform.claude.com/docs/en/build-with-claude/refusals-and-fallback/server-side-fallback/responses)）。流中途回退时 `message_start` 仍写原模型，必须再读最后的 `message_delta` | 很低 | 有效，beta | **首发** |
| 推理强度、服务档位 | 请求 `reasoning.effort`、`output_config.effort`；响应 `service_tier`、`usage.speed`。OpenAI 说明返回值可能与请求不同（`openai-python` 的 `chat_completion.py`） | 低。能识别客户端悄悄改默认值 | 有效 | 首发时展示 |
| `top_p` | `response.top_p`（`cpr-jzjc/backend/src/passive.rs:283-309`、`host.rs:1035,1053`）。规则：请求 Astra、未指定该值、返回 0.98 算命中，1.0 算未命中（`docs/usage.md:77`） | **未知**。仓库没有公布对照数据，作者也说不能单独证明 | 社区在用，随时会变 | 只记录 |
| 安全缓冲 | 头 `x-codex-safety-buffering-enabled`、`-faster-model`；流内 `response.metadata` 的 `metadata.type = safety_buffering` 与 `retry_model`（`codex-api/src/sse/responses.rs:295-325`）。cpr-jzjc 把“关闭”和“缺失”都当命中（`passive.rs:155-178`） | **高**。官方代码只用头取备用模型名，`enabled` 不起门控作用（`safety_buffering.rs:8-20, 49-66`）。有人 57/57 都是 true（[53291](https://github.com/openai/codex/issues/53291)） | 字段有效，“缺失即降智”无依据 | 只记录 |
| `518n-2` | `usage.output_tokens_details.reasoning_tokens`（`codexcomp/codexcomp/fold.py:56-65`） | 单次巧合约 0.19% [算]，但命中不等于答错。5.6 的失败多数不在格点上 | gpt-5.5 有效，其余**过时** | 按模型统计占比，不逐条报警 |
| 推理量下降 | 同字段的分布（`ccfingerprint/src/iq.js:739-740`） | 高。题目难度变化就会波动 | 有效但弱 | 以后做，需分层比较 |
| 输入 token 漂移 | 相同请求的输入 token 数不同（`ccfingerprint/src/verify.js:454-455`） | 真实对话几乎没有相同请求。缓存和估算也会干扰 | 有效 | 只用于主动探测 |
| `system_fingerprint` | 只在 Chat 响应里。`openai-python` 的 `responses/response.py` 没有它 | 它表示后端配置变化，不表示变差 | 用途窄 | 有就记录 |
| turn-state 长度 | `x-codex-turn-state`，个人 292、异常 312（`ccodex-sleep-state/README.md:64-71`） | 曾与换模型强相关，但 9 月 28 日起有账号全部变成 780（上述 46632 评论） | **过时** | 不做 |
| 网页改派字段 | `resolved_model_slug` 优先于 `server_ste_metadata.model_slug`（`chatgpt-route-inspector/src/core/assessment.ts:31-32`、`README.md:45`） | 低 | 有效，但只在 ChatGPT 网页 | 网关看不到，不做 |

两个常见误报来源：

1. **后台请求本来就用 Luna。** 生成标题写死了 `gpt-5.6-luna`（`tui/src/app/thread_title.rs:42`），后台安全审查也用它（`ext/guardian-v3/src/housekeeper_sampler.rs:80`）。所以必须**逐请求**比较，不能拿界面上选的模型去比。
2. **WebSocket 握手头不属于后续响应。** 复用连接时要清掉 `openai-model` 和 turn-state（借鉴 `codex-proxy-rs/backend/crates/providers/openai/src/transport/websocket/exchange/mod.rs:68-85`）。

## 4. (b) 主动探测

| 方法 | 做法与成本 | 误报 | 现状 | 结论 |
|---|---|---|---|---|
| **数字指纹** `lm-detector`（现名 dubias） | 让模型写约 300 个 1 到 355 的整数。一轮 3 个请求 | 见下 | 参考库更新到 12-22 | **采用**，外部运行 |
| 分词器探测，同仓库 | 约 12 个请求，最多 22 个（`docs/content/docs/principles/tokenizer.mdx:25`） | 分不出同家族换型号。中转自算 token 会误导（`:14, :51-56`） | 有效 | 只查“别家冒充” |
| 音频 `cpr-jzjc` | 向 `gpt-6.3-astra` 发 10 毫秒音频，看是否拒绝（`docs/usage.md:111-121`） | 有人做了对照：6.3 接受，6.2 和 5.6 Luna 拒绝（[评论](https://github.com/openai/codex/issues/69123#issuecomment-7889172874)，[自报]）。中转丢掉音频会误报 | 有效，只适用 6.3 | 可作复核 |
| 音频数蜂鸣 `ccfingerprint` | 3 段随机音频（`src/audio.js:97-105`） | 作者说没在官方接口实测（`README.md:157-159`） | 实验 | 暂不用 |
| 随机题和长期锚点 `ccfingerprint` | `iq` 标准档 23 题；锚点 121 个请求，之后每次 13 个（`README.md:229, 242-243`） | 设计较好：每次新题，有显著性门槛。检出时间是模拟值 | 有效 | 适合 API 密钥，订阅太贵 |
| 糖果题 `codex-candy-eval` | 固定一题，答案 21 | **高**。题目和答案已公开。Luna 正常时也全错（[codexcomp 11](https://github.com/dzshzx/codexcomp/issues/11)） | 对新模型区分力弱 | 不用 |
| 画鹈鹕 `GPT-downgrade-notes` | 人看图（`README.md:37-50`） | 很高，主观，无对照 | 弱 | 不用 |

**指纹到底有多准：**

- 固定测试集 178 组，第一名正确 166 组，93.3%（`ranking.mdx:149-158`，[自报]）。95% 区间 88.6% 到 96.1% [算]。
- 置信度达到 75% 的 166 组里错 8 组，其中 3 组认成别家（`results.mdx:25-27`）。错误率 4.8%，区间 2.5% 到 9.2% [算]。
- 作者反复用这套题调过算法，承认它不是独立准确率（`ranking.mdx:160`）。库外误报没有测（`holdout/report/latest.md:5`）。
- `gpt-6.1-sol` 会显示成 `gpt-6-astra`，因为底模相同（`results.mdx:41`）。
- 粗略估算：先验 5%、误报取 9.2% 时，一次命中的可信度约 35%，两次独立命中约 84% [算]。独立性是假设。所以**至少换题两轮，并加官方对照**。

## 5. (c) 缓解办法

| 办法 | 证据 | 决定 |
|---|---|---|
| **原样转发** | 不会引入新的降级，也不能修复上游的降级 | 保持现有设计 |
| **换上游** | 只有在受限是账号级或中转级时才有用 | 由用户决定。首版不自动换 |
| 会话粘性 | 对缓存有用。没有证据能防降智。Anthropic 旧案例里，粘性反而让人持续落在坏服务器上 | 保留，不宣传防降智 |
| 折叠续写：`CodexCont`、`codexcomp`、`cpa-plugin-codexcomp` | gpt-5.5 糖果题 15% 升到 90%（[30364 评论](https://github.com/openai/codex/issues/30364#issuecomment-4893087004)，[自报]）。5.6 共 192 次，收益 0。codexcomp 仓库已归档 | **不做**。要缓冲答案、改写流、隐藏多轮费用。CodexCont 自称是对该机制的“明确绕过”（`README_zh.md:15`） |
| 命中即重试或续写：`codex-retry-gateway` | 丢掉命中的整轮输出，次数用完返回 502（`README.md:17-18`） | **不做**。重复计费，还把成功变成失败 |
| 过滤安全缓冲提示（[opencodex 3652](https://github.com/lidge-jun/opencodex/pull/3652)） | 该提示的默认动作会把会话切到弱模型 | 不过滤。改为在界面提示“客户端自己换了模型” |

cpa-plugin 默认还对 5.6 Luna 和 Terra 续写（`README.md:8`），与上面的 0 收益数据矛盾。

## 6. (d) 不能做的事

| 仓库 | 判定 |
|---|---|
| **ccodex-sleep-state** | **属于 (d)**。它用用户凭据从多个代理出口发探测请求，按长度挑选 turn-state，再注入以后的请求（`internal/gateway/engine.go:133, 357-407`、`handler.go:112-175`）。官方约定是 “must not send it between different turns”（`codex@0b24cbb core/src/client.rs:421-424`）。随机 A/B 约 70 条流没有效果（46632 评论，只测了同流重放）。它自己声明不绕过 401、403、429（`docs/compliance.md:11`），这点应如实写明。GPL-3.0，不能抄进 Apache-2.0 项目 |
| **GPT-downgrade-notes** | **第 70 到 74 行的建议属于 (d)**：指纹浏览器、每号一个住宅 IP。其余测试说明不属于 |
| CodexCont、codexcomp、cpa-plugin-codexcomp、codex-retry-gateway | 没看到伪造凭据或冒充客户端。属于绕过上游行为的灰色地带，按第 5 节不做 |
| cpr-jzjc、cpr-jzjc-lilos | 检测本身不属于。自动停用和移组服务于订阅账号池，我们不照搬 |
| lm-detector、ccfingerprint、codex-candy-eval、chatgpt-route-inspector | 不属于 |

本项目的硬规则：不采集、存储或跨轮次重放 turn-state；不伪造客户端标识；不为躲避判定换 IP；不删除厂商安全提示；不用登录直通的凭据做后台探测。

**许可证。** MIT：cpr-jzjc 两个版本、lm-detector、codexcomp、CodexCont、cpa-plugin、ccfingerprint、GPT-downgrade-notes。**没有许可证**：codex-retry-gateway（文件列表和 README 中未见）、codex-candy-eval、chatgpt-route-inspector。这三个只能借想法。

## 7. 每次尝试必须记录的事实

原则：记原始值，不记结论。缺失写 NULL，不猜。

| 字段 | 来源 |
|---|---|
| `request_id, seq, upstream, credential, proto_out` | 已有 |
| `transport` | http、sse、ws |
| `model_client, model_sent` | 客户端写的，网关实际发的 |
| `model_hdr` | `openai-model` 或 `x-openai-model`，取最后一次 |
| `model_first, model_last` | 正文首个和最终报告的模型 |
| `fallback` | `[{from,to,trigger}]` |
| `effort_sent, effort_reported` | 请求和响应 |
| `tier_sent, tier_reported` | 含 Anthropic 的 speed |
| `top_p_sent, top_p_reported` | 必须分开，否则无法区分默认值 |
| `usage_raw` | 已有，保留原始 JSON，含 `iterations` 和推理 token |
| `finish` | `stop_reason`、`incomplete_details`、流内错误码 |
| `ttft_ms, duration_ms, body_bytes` | 按**每次尝试**记，不只按请求 |
| `request_kind` | Codex 的 `x-codex-turn-metadata.request_kind`（turn、prewarm、compaction、memory，`core/src/responses_metadata.rs:187-194`）或 Claude Code 请求类别 |
| `safety_buffer` | 头的原值、备用模型名、是否见到流内事件 |
| `system_fingerprint, upstream_request_id` | 有就记 |

**头的处理：四档，请求和响应都用。**

| 档 | 请求头 | 响应头 |
|---|---|---|
| **存原值** | `user-agent, originator, version, accept, content-type, content-encoding, openai-beta, anthropic-version, anthropic-beta, x-stainless-*, x-claude-code-request-class, x-codex-beta-features` | `openai-model, x-openai-model, x-codex-safety-buffering-*, x-codex-plan-type, x-codex-active-limit, x-codex-*-used-percent, x-codex-*-window-minutes, x-codex-*-reset-at, x-reasoning-included, x-models-etag, x-model-etag, x-request-id, x-oai-request-id, request-id, cf-ray, openai-processing-ms, openai-version, anthropic-ratelimit-*, x-ratelimit-*, retry-after, server, date, content-type` |
| **HMAC** | `chatgpt-account-id, openai-organization, openai-project, x-codex-turn-state, x-codex-turn-metadata, x-codex-window-id, x-codex-installation-id, x-codex-parent-thread-id`、各类会话 ID、`x-client-request-id, traceparent, x-forwarded-for` | `x-codex-turn-state, openai-organization, anthropic-organization-id` |
| **只存长度** | `authorization, proxy-authorization, x-api-key, x-goog-api-key, cookie, x-elaina-key` | `set-cookie` |
| **未知头** | 只存名字和长度 | 同左 |

- HMAC 用本机随机密钥，加入头名，截断到 64 位。不能用裸哈希，短 ID 可被枚举。
- **流内也有头。** `response.headers`、`response.metadata`、`codex.response.metadata` 会带 turn-state，必须走同一套规则。失败正文落盘前也一样。
- Gemini 的 `?key=` 在网址里，记录网址前要删掉。

**体积 [算]：** 合成数据 10 万行，事实 372 字节/次，双向头 1,229 字节/次。每天 1,000 次时，事实约 136 MB/年，头保留 14 天约 17 MB。原计划约 91 MB/年（`docs/architecture.md:624`），所以头要单独建表、短期保留。脚本 `tmp/bench/b_degrade_calc.py`。Rust 热路径耗时没有测。

## 8. 检测功能的接口

数据只朝一个方向走：钩子产生事实，telemetry 落盘，检测器读取，admin 展示。检测器不认识路由器，也收不到请求正文。

```rust
// elaina-contract
pub enum Verdict {
    Mismatch { sent: String, reported: String },
    DeclaredFallback { from: String, to: String },
    Drift { metric: &'static str, before: f64, after: f64 },
    NoEvidence,            // 有数据，没发现问题。不等于正常
    Insufficient,          // 缺字段或样本不够
}
pub struct Finding {
    pub detector: &'static str, pub version: u32,
    pub upstream: UpstreamId, pub credential: Option<CredentialId>,
    pub verdict: Verdict,
    pub samples: Vec<(RequestId, u8)>,   // 可回查到具体尝试
}
pub trait FactSink: Send + Sync {        // telemetry 实现，不阻塞，满了丢弃并计数
    fn put(&self, f: AttemptFacts);
}
pub trait FactSource: Send + Sync {      // telemetry 实现，只读，分页
    fn facts(&self, after: FactCursor, limit: u32) -> Result<FactPage, QueryError>;
}
pub trait FindingStore: Send + Sync {    // 按检测器、版本、样本幂等
    fn put(&self, f: &[Finding]) -> Result<(), QueryError>;
}
pub trait Detector: Send {               // 每个检测 crate 实现一个。无 IO，不读时钟
    fn id(&self) -> (&'static str, u32);
    fn scan(&mut self, facts: &[AttemptFacts]) -> Vec<Finding>;
}
```

签名是草案，没有编译。模型比较的时间 O(尝试数)，额外空间 O(一页)。升级版本后可从头重放旧事实。检测器出错要在界面显示，不影响转发。

**开关怎么做到不花钱：**

- 编译时：每个功能是 `apps/elainahub` 的可选依赖。去掉后没有代码，热路径成本为零。
- 运行时：配置快照为每个钩子点建一个列表，关掉的功能不进列表。剩下的成本是每个钩子点判断一次空列表。这很小，但**不是严格的零**，也没有测过。
- 事件钩子只收 wire 为提取用量本来就解析的元数据和终止事件。文本增量不分发。这样不违反架构里“流式 chunk 不提供钩子”的决定。
- 功能之间不互相依赖。事实功能关掉时，检测器得到 `Insufficient`，不报错。

## 9. 功能提取表

我们不选底座，只取机制，每个功能自己实现。`ft-` 是 `elaina-ft-` 的缩写。成本是按算法推断的，没有测。

| 功能 | 为什么好（机制） | 来源和提交 | 许可证 | 我们的模块 | 钩子 | 热路径成本 | 关掉后不变的部分 |
|---|---|---|---|---|---|---|---|
| 收集服务器报告的模型等事实 | 头、流内头、正文三处都读。中转改了一处，另一处仍可能露出来 | `codex@0b24cbb codex-api/src/sse/responses.rs:57-61, 207-226`；`codex-retry-gateway@ef7fc5a gateway.mjs:445-474` | Apache-2.0，可移植；后者无许可证，只按行为重写 | `ft-facts` | 出站请求、响应头、事件、尝试结束 | 每次尝试读几个字段，一次入队 | 转发字节、用量、账目 |
| 双向头快照 | 先认出传输方式，再解释“缺头”。WebSocket 的握手头不当作本次响应的头 | `cpr-jzjc@546e761 backend/src/passive.rs:222-282` | MIT，可移植。脱敏四档是我们自己的设计 | `ft-headers` | 入站、出站请求、响应头 | O(头数)，每个敏感头一次 HMAC | 收发的头。基础日志仍不写密钥，这条在核心里 |
| **模型不一致检测** | 逐请求比较，不看界面选择。改派由服务器自己说出，不靠猜 | `codex@0b24cbb core/src/session/mod.rs:5619-5657` | Apache-2.0，可移植 | `ft-model-check` | 完成后 | 0，后台读库 | 全部转发和事实 |
| 排除后台任务 | 标题等专用任务本来就用小模型，不拿来判降级 | `chatgpt-route-inspector@e674207 src/core/assessment.ts:24-28` | 无许可证，只按行为重写 | 并入 `ft-model-check` | 完成后 | 0 | 同上 |
| turn-state 隔离 | 该值属于签发它的账号和轮次。换账号就清空，避免串号 | `codex@0b24cbb core/src/client.rs:414-425` | Apache-2.0，可移植 | `ft-turnstate` | 响应头记签发者，出站请求比对 | 一次 HMAC 加一次查表，O(1) | 路由选择。关掉后原样转发，会违反官方约定，所以默认开 |
| 复用 WS 时清掉旧响应头 | 头归响应，不归连接。否则上一轮的模型会算到下一轮 | `codex-proxy-rs@f292d40 …/websocket/exchange/mod.rs:68-85` | Apache-2.0，可移植 | 并入 WS 传输模块，不单独开关 | 响应头 | 每轮 O(头数) | HTTP 路径 |
| `518n-2` 占比 | 一个整数取模就能统计，不看正文 | `codexcomp@9287224 codexcomp/fold.py:24, 56-65` | MIT，可移植 | `ft-lattice` | 完成后 | 0 | 全部。不续写，不重试 |
| 指纹报告导入 | 模型“随机”选数时有稳定偏好，靠分布认模型，不信自报名字 | `lm-detector@8256f19 sdk/rust/src/lib.rs:237, 268`、`sample.rs:545` | MIT，可移植。首版只读它的 JSON | `ft-fingerprint` | 无 | 0 | 网关全部。探测由外部 `fpd` 当普通客户端发起 |
| 自有基线长期对比 | 先钉住自己的正常表现，再少量复查。不依赖别人的榜单，还能算出最小可检出降幅 | `ccfingerprint@12c8a64 src/baseline.js:113, 120, 150, 204` | MIT，可移植 | `ft-anchor`，以后做 | 无 | 0 | 同上 |

**探测怎么接。** 要测某一把密钥，就给它单独配一个上游条目和模型名，再让 `fpd` 连网关的同一个端口。登录直通账号由用户自己运行 `fpd --codex-cli`，网关不借用那份凭据。探测会花钱，不设默认定时。

**`ft-turnstate` 的细节。** 登录直通未切换时原样转发；故障转移离开这份登录时必须删除，现有计划的剥离清单漏了它。网关自己持有的多账号则查表：内存里存“HMAC 到凭据”的定长表。凭据相同就原样转发；不同或未知就删除。删除的代价是丢一次上游粘性 [推断]。

**共用底座改动很小：** `elaina-contract` 加上面的类型；`elaina-telemetry` 加三张独立的表 `attempt_fact`、`attempt_header`、`finding`；`elaina-admin` 加 `GET /admin/api/v1/findings`。删掉三张表，原有 `request`、`attempt` 和账目不受影响。

**看过但不提取：** 折叠续写、命中重试、turn-state 采集注入、`top_p` 和安全缓冲判定、固定考题。理由见第 3 到 6 节。

## 10. 先做哪个

**第一：`ft-model-check`，连同它需要的 `ft-facts`。** 随直通网关之后的第一个版本发布。

1. 比较 `model_sent` 与头、正文首尾、`fallback`。Claude 回退写成 `DeclaredFallback`，不写“疑似造假”。
2. 只忽略大小写和日期快照后缀。其余别名由用户填写，不做模糊匹配。
3. 同时显示**覆盖率**：多少次尝试带有模型报告。
4. 同一会话里 `model_sent` 自己变了，单独显示为“客户端换了模型”。
5. 只提示，不自动冷却或换号。

验收用录制样本：一致、头不一致、正文不一致、Claude 流中途回退、标题请求用 Luna、完全没有报告。最后一项必须得到 `Insufficient`。

**第二：** `ft-headers` 和 `ft-turnstate`。后者要在多账号切换上线之前完成。
**第三：** `ft-fingerprint`，和被动结果并排显示。
**第四：** `ft-lattice`，只对 gpt-5.5。
**暂缓：** `top_p`、安全缓冲、推理量漂移。先积累事实，有标注样本再决定。

## 11. 没能证明的

- OpenAI 是否在 12 月有意把受限账号换成 Luna。没有找到官方确认。`degrade2-luna` 字符串只见于 cpr-jzjc 的 `README.md:6` 和一条推文的转述。
- 12 月的案例里 `response.model` 写什么。找到的抓包来自 9 月。**这决定首发检测器现在能抓到多少。**
- `top_p = 0.98` 是不是 Luna 的默认值，误报率多少。
- 指纹在真实账号、不同推理强度和库外模型上的误报率。
- 所有引用的社区数据我都没有复现，也没有发过真实模型请求。网页内容经抓取工具摘要，社区论坛有一页返回 404。
