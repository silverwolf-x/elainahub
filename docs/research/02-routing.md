# 02 路由、凭据池、故障转移、韧性

> **与最终方案的关系。** 结论被采纳。改动一处：核心不持有 OAuth，所以第 6 节里刷新 token 的分支（R30）没有进入最终设计。 各仓库的 commit 见 [README.md](README.md)。

调研日期 2026-12-27。14 个仓库的浅克隆位于 `<仓库名>/`，下文路径均相对该目录。只读了源码，没有构建、安装或运行任何仓库。
标记：**[推断]** 由源码推出但无直接陈述；**[未验证]** 没有查证；**[自述]** 项目自己的说法。没有标记的陈述都带路径或链接。表内路径省略了公共前缀，按文件名后缀可唯一定位；只写 `:N` 的沿用同格上一个文件。
## 0. 结论
1. **最值得借鉴的结构是 gpt-load v2**：`internal/health`（失败判定）和 `internal/scheduler`（选择）都是纯领域包，不碰 HTTP 和持久化（`gpt-load/internal/health/doc.go:1`、`internal/scheduler/doc.go:1`）。判定结果是一个值：`Category/Scope/Retry/Effect/CooldownUntil/RuleID`（`internal/health/decision.go:70-80`）。
2. **最值得借鉴的规则细节是 ccLoad 和 bifrost**：ccLoad 区分 Anthropic 5h/7d 窗口拒绝与每分钟限流（`ccLoad/internal/util/classifier.go:778-810`），bifrost 有一张干净的失败分类枚举（`bifrost/core/schemas/failureclass.go:20-55`）。
3. **"能否重试"与"是否惩罚"必须是两个独立字段**。aisix 明确分开（`aisix/crates/aisix-proxy/src/cooldown.rs:36-44`）。合在一起是多数 issue 的根源（第 5 节）。
4. **提交点应当是首个语义输出，而不是首字节**。空的 role chunk、`message_start`、`response.created` 提前下发会让本可恢复的失败无法转移（sub2api #7222、#9748，gpt-load #882）。
5. **会话绑定的键必须含上游模型，且绑定不能阻止转移**（sub2api #9670，new-api #4541）。
6. **单用户网关不需要** Redis、对冲请求、健康评分、P2C、排队系统和多层熔断器。一个平滑加权轮询，加一张绑定表，加四类冷却状态就够。
## 1. 各仓库逐项对照
### 1.1 数据模型与选择算法
| 仓库 | 公共模型名 -> 凭据的链路 | 选择算法 | 粘性 |
|---|---|---|---|
| gpt-load | Group（优先级、权重、Models）-> RouteTarget（UpstreamModelID，native/converted）-> Credential（`internal/scheduler/scheduler.go:40-49`） | 最高优先级层，层内 native 优先，再亲和凭据，否则取 stride 进度最小者（`scheduler.go:301-344`，`fair.go:41-137`） | 层内软偏好 |
| ccLoad | Channel（优先级、权重、redirect_model）-> APIKey -> ChannelURL（`.claude/agent-guide/routing.md:10-15`） | 成本限额、时间窗、冷却过滤后做渠道平滑 WRR；Key 先按优先级再平滑 WRR；多 URL 按 1/EWMA(TTFB) 加权随机（`routing.md:10-14`） | 绑定渠道在最高层才生效（`session_affinity.go:139-168`） |
| llmio | Model -> ModelWithProvider（权重、备用标记）-> Provider（`service/chat.go:130-205`） | 加权随机或 Rotor，先主池后备用池（`balancers/balancers.go:23-135`） | 无，会话键只发给上游 |
| GoModel | Virtual model（targets、策略）-> provider/model | RR、cost、failover、plugin；优先有限流余量的目标（`internal/virtualmodels/balancer.go:12-90`） | 6 h，1 万条（`sticky.go:10-16`） |
| new-api | group -> model -> channelID 列表（`model/channel_cache.go:20-134`）-> 多 Key（`model/channel.go:219-267`） | 第 N 次重试取第 N 个优先级层，层内加权随机（`channel_cache.go:171-247`） | 规则式，1 h，10 万条（`channel_affinity_setting.go:117-155`） |
| metapi | tokenRoute（模型模式）-> routeChannel -> account/token -> site | weighted / round_robin / stable_first，混合成本、余额、用量权重（`services/routeRoutingStrategy.ts:1-10`，`src/server/config.ts:177-182`） | 30 min，每会话并发 2（`src/server/config.ts:140-142`） |
| olla | 模型 -> endpoint（优先级、状态），无凭据池 | priority、RR、least-connections（默认，`internal/config/config.go:27`） | 装饰器，10 min，1 万条（`internal/config/config.go:91-94`） |
| agentgateway | Backend -> 优先级桶 -> endpoint（`types/loadbalancer.rs:541-571`） | 无键时 P2C，分数为 `health/(1+延迟*(1+0.1*在途))`（`loadbalancer.rs:1034-1038`）；有键时加权 rendezvous 哈希（`:744-763`） | 哈希，无存储 |
| bifrost | provider/model 链 -> Key（权重） | 加权随机（`core/keyselectors/weightedrandom.go:10-56`），fallback 按配置顺序 | 路由与 Key 两级绑定，默认 1 h（`core/schemas/sessionaffinity.go:75`） |
| CLIProxyAPI | 模型注册表 -> Auth（优先级、权重、每模型状态） | 最高层内 RR（默认）、加权 RR、fill-first（`config.example.yaml:201`） | 默认关，1 h（`config.example.yaml:230-258`） |
| sub2api | group -> account（平台、优先级、并发） | 打分：优先级 1.0、负载 1.0、错误率 0.8、排队 0.7、TTFT 0.5，取前 7 个再加权随机（`backend/internal/config/config.go:2668-2684`，`openai_account_scheduler.go:1015-1064`） | 会话加 3.0，previous_response 加 5.0，或硬粘性 |
| claude-code-hub | provider（优先级、权重、成本倍率）-> endpoint | 最高层加权随机，同层先按成本排序（`provider-selector.ts:1512-1590`） | Redis 绑定，5 min（`src/lib/session-manager.ts:558`） |
| aisix | routing model -> targets（权重、优先级、tags） | weighted、hash ring、cost、latency（`crates/aisix-proxy/src/routing.rs:863-1341`） | 哈希键，本地缓存加存储（`session_affinity.rs:1-110`） |
| axonhub | model -> channel（权重）-> key | 多策略分数相加：错误感知、加权 RR、延迟、限流（`orchestrator.go:59-64`） | trace/thread 上次成功渠道置顶（`candidates.go:791-825`） |
### 1.2 失败分类
"换"指换候选，"冷"指惩罚范围，"回"指直接返回客户端。

| 仓库 | 429 | 401/403 | 400 类 | 404/模型不存在 | 5xx | 网络与超时 |
|---|---|---|---|---|---|---|
| gpt-load（`internal/health/execution_judge.go`） | 换，冷模型或凭据（`:625-681`） | 401 换，累计 3 次拉黑（`:440-448`） | 回（`:479-487`） | 4xx 换且不冷；5xx 跳过组（`:398-439`） | 跳过组，可安全重放才换（`:451-469`） | 未发出则换（`:145-153`）；**可能已发出则停**（`:193-203`） |
| ccLoad（`internal/util/classifier.go`） | 账户额度和 5h/7d 冷凭据（`:628-652`、`:778-790`），其余冷模型 | 换，冷 Key | 上下文超长、内容策略回（`:736-750`、`:829-834`）；泛 400/413 换渠道（`:850`） | 换，冷模型 | 换渠道，冷模型 | DNS、拒连冷渠道（`proxy.md:47-48`） |
| llmio | 权重减三分之一，留在池中 | 本请求移除 | 本请求移除，含 400 | 移除 | 移除 | 移除（`service/chat.go:414-420`） |
| GoModel | 换 | 回 | 回 | 命中短语才换 | 换 | 换（`config/failover_policy.go:11-38`） |
| new-api | 换 | 换，401 可自动禁用（默认关） | 400、408 回 | 换 | 换，504/524 不换 | 见状态码表（`status_code_ranges.go:17-34`） |
| metapi | 换 | 换 | 校验类回 | 模型不支持则换 | 换 | 408/425 换（`proxyRetryPolicy.ts:45-52`） |
| CLIProxyAPI（`auth/conductor_cooldown.go`） | 换，冷模型 | 换，30 min（`:3121-3127`） | 请求错误不换不罚（`:6202-6211`） | 12 h（`:3060-3069`、`:3128-3136`） | 1 min | 1 min |
| aisix | 默认不重试 | 回 | 回 | 回 | 换 | 换；无法解码的 2xx 不重试，因为已计费（`crates/aisix-proxy/src/routing.rs:69-139`） |
| olla | 回（#193 仍在请求此功能） | 回 | 回 | 回 | 回 [推断] | 仅连接错误换（`proxy/core/retry.go:277-292`） |
| agentgateway | 由策略决定 | 由策略决定 | 由策略决定 | 由策略决定 | 默认视为不健康 | 默认视为不健康（`http/health.rs:14-132`） |
| bifrost（`core/failureclass.go:224-328`） | rate_limit：换 Key，用尽后可再选 | credential：本请求永久排除 | caller_fault：推断出的 fallback 不跑，用户写明的仍跑（`core/bifrost.go:6070-6120`） | model_access / model_gone：排除 Key | 500/502/503/504/529 **同 Key** 重试（`:24`） | 网络错误同 Key 重试，超时不重试 |
| sub2api（`service/ratelimit_service.go:433-604`） | 冷账号到重置点 | OAuth 401 冷 10 min 等刷新，API Key 永久禁用 | 只有组织停用、余额不足、KYC 惩罚 | 未逐条核对 | 仅记录，换号 | 换号 |
| claude-code-hub（`proxy/errors.ts:564-571`、`:1000-1073`） | 换，计熔断 | 换，计熔断 | 命中规则回，否则换 | 换，不计熔断 | 换，计熔断 | 先同供应商重试 1 次，不计熔断 |
| axonhub（`llm/httpclient/utils.go:171-185`） | 换渠道，20 s 或 Retry-After | 回 [推断] | 状态码不重试，但仍可能换（#3288） | 同左 | 重试 | 重试 |
### 1.3 冷却公式、Retry-After、熔断
| 仓库 | 公式 | 上游重置信息 | 熔断与恢复 |
|---|---|---|---|
| gpt-load | 固定 1 min，无指数（`execution_judge.go:600-605`） | Retry-After 任意长度；`anthropic-ratelimit-*-reset`、`x-ratelimit-reset*` 封顶 1 h（`internal/health/ratelimit.go:11-57`） | 无熔断器，按请求跳过组，连续 3 次失败拉黑 |
| ccLoad | `clamp(prev*2, 10s, 30min)`；首次 401/402/403 为 5 min，5xx 2 min，超时与 429 为 1 min（`internal/util/time.go:81-130`，`internal/config/defaults.go:67-82`） | 精确重置优先；超过 7 d+1 h 忽略（`classifier.go:105`） | 所有 Key 冷却则升级为渠道冷却；全冷时选最早恢复者 |
| CLIProxyAPI | `1s*2^n`，封顶 30 min（`conductor_refresh.go:62-76`） | Retry-After，下限 10 s（`conductor_cooldown.go:6512-6527`） | **同一窗口内再次失败不升级**（`:6494-6509`）；后来的失败不缩短现有冷却（`:6483-6487`） |
| llmio | 无 | 无 | 5 次打开 60 s，2 次成功关闭；半开无单飞探测，Closed 下成功不清零（`balancers/breaker.go:29-107`） |
| GoModel | 同目标重试 1 s 到 30 s，倍数 2，抖动 0.1，3 次（`config/resilience.go:18-59`） | Retry-After | 5 次打开 30 s，单飞探测，取消时释放探测权（`llmclient/circuit_breaker.go:39-121`） |
| metapi | Fibonacci * 15 s，封顶 30 天（`tokenRouter.ts:139-142`） | 未核对 | 站点连续 3 次失败：60 s / 5 min / 30 min |
| agentgateway | 基数 *（弹出次数+1），默认基数 3 s，无封顶（`http/health.rs:93-134`） | 策略时长优先，其次 Retry-After | 全部弹出时仍选被弹出的端点 |
| aisix | 30 s，最大 600 s，默认不启用（`aisix-core/src/models/model.rs:157-160`） | Retry-After；同目标只等 5 s 以内（`crates/aisix-proxy/src/routing.rs:181-230`） | 无 |
| bifrost | 500 ms * 2^n，封顶 5 s，抖动 ±20%（`core/utils.go:101-109`） | 只记入尝试轨迹 | 无跨请求冷却 [推断：`usedKeyIDs`/`deadKeyIDs` 都是请求内变量，`core/bifrost.go:7696-7697`] |
| sub2api | 429 无重置信息时 5 s（`ratelimit_service.go:76`），403 10 min（`:94`） | 5h 与 7d 都超限取 7d，都不明确取较早者（`:1806-1822`） | 可选 API Key 窗口熔断；EWMA α=0.2（`openai_account_scheduler.go:244`） |
| claude-code-hub | 无逐次冷却 | 未核对 | 5 次打开 **30 min**，2 次成功关闭（`redis/circuit-breaker-config.ts:24-26`） |
| axonhub | 429 无头 20 s（`rate_limit_tracking.go:80`），只延长不缩短（`channel_request_tracker.go:116-125`） | Retry-After | 模型级：3 次半开降权 0.3，5 次打开；探测间隔 5 min，最多 8 倍（`biz/model_circuit_breaker.go:50-56`、`:193-213`） |
| olla | 无 | 无 | 无锁原子状态机，单飞探测带尝试令牌（`resilience/circuit_breaker.go:47-203`）；阈值 5，30 s |
### 1.4 提交点与前导缓冲
| 仓库 | 何时禁止转移 | 前导缓冲 |
|---|---|---|
| gpt-load | 默认在首个非错误数据事件提交 | 仅启用 `empty_response_retry` 时持有 8 事件 / 256 KiB / 5 s（`gateway/empty_response.go:13-20`） |
| ccLoad | 首个语义输出 | 不提交 `created/in_progress/queued/metadata` 和空骨架；未知事件与 server tool 视为输出（`proxy.md:96`）；每 10 s keepalive 不算首字节（`proxy.md:81`） |
| axonhub | 首个有意义内容 | 有重试预算时持有到内容出现，1024 事件 / 8 MiB，**溢出算失败**（`llm/pipeline/stream.go:31-35`、`:235-249`） |
| CLIProxyAPI | 首个 payload | 可选缓冲，默认关，可设 20 s 上限（`config.example.yaml:543-561`） |
| bifrost | 首个 chunk 不是启动错误即提交（`core/providers/utils/stream.go:477-522`） | 1 个 chunk |
| aisix | 配置了 `stream_timeout` 才预读首块（`crates/aisix-proxy/src/routing.rs:348-361`） | 1 块 |
| olla | 任何 Write 或 Flush（`proxy/core/retry.go:65-162`） | 无 |
| claude-code-hub | stream gate 判定出有效内容 | 帧分类器加共享预缓冲预算（`proxy/stream-gate/`） |
| metapi | 首块（`firstByteTimeout.ts:12-80`） | 1 块 |
## 2. 提示缓存亲和
| 仓库 | 会话键来源（按优先级） | 值得注意 |
|---|---|---|
| ccLoad | `X-Claude-Code-Session-Id` 或 `metadata.user_id` 中的 session，加 `X-Claude-Code-Agent-Id`；Codex 需 `Session-Id`，键为 `Thread-Id`（`session_affinity.go:74-134`） | TTL 1 h，理由是对齐最长提示缓存（`:12-14`）；没有显式 ID 就不猜；只在成功后绑定 |
| gpt-load | `prompt_cache_key`，否则 HMAC(accessKey, 协议, 首个 system, 首个 user 文本)，各截 4 KiB（`gateway/affinity.go:19-72`，`dialect/prompt_affinity.go:43-101`） | LRU 1 万条，1 h，成功后按版本 CAS（`affinity/cache.go:113-151`）；配置变更时清空 |
| GoModel | 头规则 -> 体规则 -> `previous_response_id` -> 哈希(模型, system, 到首个 user 为止的消息, tools)（`session/detect.go:60-219`） | 6 h |
| claude-code-hub | 客户端 ID 或前 3 条消息哈希（`session-manager.ts:805-893`）；可选链式前缀指纹 `F_i=H(F_{i-1}, msg_i)`，从深到浅查最近 8 条（`affinity/fingerprint.ts:4-63`） | 只命中 system+tools 不算亲和，避免无关对话粘连 |
| CLIProxyAPI | 显式 ID，否则 Merkle 最长公共前缀（`sdk/cliproxy/session/lcp.go:20-32`） | `lcp.go` 有 2869 行；子代理继承父会话；`rebind-on` any/quota/never |
| sub2api | `metadata.user_id` -> 带 cache_control 的内容 -> 全部消息哈希（`gateway_service.go:1084-1140`） | 第三级键每轮都变，等于没有粘性（#8805）；另有 5 min 摘要链最长前缀 |
| new-api | Codex 取 `prompt_cache_key`，Claude 取 `metadata.user_id`（`channel_affinity_setting.go:117-155`） | 记录每个键的缓存命中；`SkipRetryOnFailure=true` 会阻止转移（#4541） |
| bifrost | 调用方传入会话 ID，按 virtual key 隔离（`core/sessionaffinity.go:14-20`） | 失败即解绑，客户端取消不解绑（`:183-219`），并发首请求先到先绑（`:255-268`） |
| olla | session 头 -> 消息前 512 字节哈希 -> auth 头（`internal/config/config.go:91-94`） | 512 字节多半只覆盖 system [推断]，不同对话会撞键 |
| axonhub | trace/thread 上次成功渠道 | guardian 子请求跟随父渠道（`candidates.go:803-811`） |
| agentgateway / aisix | 用户配置的表达式 / sha256(router, key, session) | rendezvous / 哈希环 |

**采用**：显式会话 ID（含子代理 ID）-> `prompt_cache_key` / `metadata.user_id` 中的 session -> 哈希(system 前 4 KiB, 首个 user 前 4 KiB)。第三级键在整段对话中不变，成本有界。不做最长前缀匹配。
## 3. 对冲、并发、排队、窗口、超时、连接池
| 主题 | 证据 |
|---|---|
| 对冲 | 14 个里只有 claude-code-hub 有完整实现（全仓 `rg -i hedge` 在其余 13 个中只命中 1 个无关文件）。首字节阈值到达后启动备选，主路继续跑，先出首字节者胜（`forwarder.ts:5499-5545`）。最多 2 路，范围 1 到 4（`:216-228`）；仅当供应商 `firstByteTimeoutStreamingMs>0` 才启用，而默认是 0（`:5043-5053`，`provider.constants.ts:79-86`）；输家默认计费（`drizzle/schema.ts:919`） |
| 并发 | gpt-load：进程内计数，超限直接拒绝（`internal/ratelimit/concurrency.go`）。sub2api：Redis 槽位。axonhub：FIFO 信号量，槽位直接移交，**队列默认无界**（`channel_limiter.go:20-150`） |
| 排队 | sub2api：粘性会话最多等 3 个请求、120 s；兜底 100 个、30 s（`backend/internal/config/config.go:2747-2750`）。bifrost：每 provider 1000 并发、5000 缓冲，满时默认阻塞（`schemas/provider.go:20-21`，`core/bifrost.go:7004-7029`）。metapi：每会话并发 2 |
| 5h / 周预算 | claude-code-hub：5h/日/周/月租约，每次切 5%，10 s 回源 DB，出错放行（`drizzle/schema.ts:1060-1064`，`rate-limit/lease-service.ts:224`）。sub2api：账号 5h 成本上限加粘性预留（`backend/internal/service/account.go:3349-3361`）。gpt-load：被动读取响应头中的额度（`subscription/passive_quota.go`） |

| 默认值 | 首字节 / 响应头 | 流空闲 | 总时长 | 重试 | 连接池（空闲总数 / 每主机 / 空闲秒） |
|---|---|---|---|---|---|
| gpt-load | 120 s | 300 s | 600 s | 2 | 100 / 20 / 90（`container/container.go:155-163`） |
| ccLoad | 0（关） | 0，Anthropic 180 s | 非流 600 s | Key 3 | 1024 / 20 / 90 |
| GoModel | 600 s | 300 s | 600 s | 3 | 每主机 512 |
| new-api | 1800 s | 300 s | 0 | 0 | 500 / 100 / 90 |
| bifrost | 无独立默认 | 120 s | 300 s | 0 | 每主机空闲 40、最大 5000，连接最长 300 s（`schemas/provider.go:15-27`） |
| sub2api | 600 s，首输出 0 | 180 s | 无 | 换号 10 | 2560 / 120 / 90（`config.go:2602-2737`） |
| claude-code-hub | 0 | 0 | 0 | 每家 2，最多 20 家 | agent 空闲 60 s |
| axonhub | 可配，默认值未核对 | 未核对 | 未核对 | 3 渠道，每渠道 2 次，间隔 1 s（`biz/system_default.go:79-89`） | 未核对 |
| olla | 无 | 读 10 min | 15 min | 按端点数 | 100 / 25 / 90 |
| CLIProxyAPI | 规定连上后不设超时（`AGENTS.md` Code Conventions），WebSocket 等除外 | 同左 | 同左 | 3 轮，等待上限 30 s | 未核对 |
## 4. 热路径成本
| 仓库 | 每请求读库 | 并发结构 |
|---|---|---|
| gpt-load | 否 | `atomic.Pointer[ConfigSnapshot]`，编译后整体替换（`internal/state/manager.go:15,137`）；调度账本一把互斥锁 |
| aisix | 否 | ArcSwap 快照，每表一个 generation（`aisix-core/src/snapshot.rs:1-120`） |
| agentgateway | 否 | 每桶 `ArcSwap<EndpointGroup>`，读无锁，写串行（`loadbalancer.rs:213-214`、`:541-571`） |
| bifrost | core 不读 [推断] | `atomic.Pointer` 保存插件与 provider 列表，`sync.Map` 保存队列（`core/bifrost.go:148-159`）；请求过 channel 和 worker |
| olla | 否 | 熔断器全原子，粘性用 ttlcache |
| ccLoad | 缓存命中时否 | 只读候选快照；冷却写入 SQL（`storage/sql/cooldown.go`） |
| CLIProxyAPI | 否，文件式 | 管理器锁；`conductor_cooldown.go` 6528 行，`selector.go` 5133 行，是复杂度警告 |
| new-api | 缓存开启时否，关闭时是（`channel_cache.go:144`） | 全局 RWMutex，定期全量重载 |
| axonhub | 重试策略经缓存读取（`biz/system.go:1036-1052`），其余未核对 | 每策略逐候选打分 |
| sub2api | 快照在 Redis，进程内缓存 10 s（`repository/scheduler_cache.go:54-59`）；槽位走 Redis | 分布式状态，单用户不需要 |
| claude-code-hub | 供应商缓存 30 s（`cache/provider-cache.ts:24`）；会话走 Redis | 内存 Map 加 Redis 回写 |
| llmio | 是（其 CLAUDE.md 所述流程） | 熔断器全局锁 |

不可变快照加原子替换的完整范例是 gpt-load、aisix、agentgateway。
## 5. issue 提炼的设计检查单
全部用 `gh api` 读过正文。状态截至 2026-12-27。

| # | 来源 | 问题 | elainahub 的约束 |
|---|---|---|---|
| 1 | [new-api#8063](https://github.com/QuantumNous/new-api/issues/8063) | 重试次数被当成优先级下标，亲和渠道失败后又选到自己（27->27），高优先级层从未尝试 | 用 `tried` 集合，尝试计数与层级无关 |
| 2 | [new-api#4541](https://github.com/QuantumNous/new-api/issues/4541) | 命中亲和后 429 不转移 | 亲和只影响首选，不影响重试 |
| 3 | [CLIProxyAPI#8943](https://github.com/router-for-me/CLIProxyAPI/issues/8943) | 已绑定会话的额度 429 直接返回，新绑定却会转移 | 判定函数不接收"是否已绑定" |
| 4 | [sub2api#9670](https://github.com/Wei-Shaw/sub2api/issues/9670) | 小模型的旁路请求把整个会话改绑到低优先级账号 | 绑定键含上游模型 |
| 5 | [sub2api#8805](https://github.com/Wei-Shaw/sub2api/issues/8805) | 内容哈希覆盖全部消息，每轮都变 | 只哈希 system 与首个 user |
| 6 | [sub2api#7222](https://github.com/Wei-Shaw/sub2api/issues/7222)、[#9748](https://github.com/Wei-Shaw/sub2api/issues/9748) | 空 role chunk 提前提交，后续 overloaded 不能转移 | 提交点为首个语义输出 |
| 7 | [gpt-load#882](https://github.com/tbphp/gpt-load/issues/882) | 同一过载文案，HTTP 503 会转移，SSE 内错误不会 | SSE 错误先归一化，再进同一个判定函数 |
| 8 | [claude-code-hub#1448](https://github.com/ding113/claude-code-hub/issues/1448) | 首块前的 4xx 类 SSE 错误被写死为 502，触发全池重试 | 归一化保留原始错误码 |
| 9 | [claude-code-hub#1491](https://github.com/ding113/claude-code-hub/issues/1491) | 合法结束但无正文（`refusal` 等）被判空流，5 次后熔断 30 min | 有合法终止事件即成功，空内容不惩罚 |
| 10 | [axonhub#2613](https://github.com/looplj/axonhub/issues/2613) | 工具调用增量不算内容，缓冲撑满后请求失败 | 白名单列"前导"，其余都算输出；溢出时提交而非失败 |
| 11 | [sub2api#8234](https://github.com/Wei-Shaw/sub2api/issues/8234) | 含义不明的 402 让一个请求冷却整个号池 | 无账单证据只短冷却；单请求惩罚数有上限 |
| 12 | [CLIProxyAPI#9215](https://github.com/router-for-me/CLIProxyAPI/issues/9215) | 恢复前发出的旧请求晚到，重新冷却健康凭据 | 比较尝试开始时间与恢复时间 |
| 13 | [CLIProxyAPI#6646](https://github.com/router-for-me/CLIProxyAPI/issues/6646)、[#9365](https://github.com/router-for-me/CLIProxyAPI/issues/9365) | 池耗尽时返回最后一个账号的重置时间；数天的额度被表达成可重试 429 | 返回全池最早恢复时间；长窗口用额度耗尽语义 |
| 14 | [gpt-load#1080](https://github.com/tbphp/gpt-load/issues/1080) | 模型冷却结束后进度落后的 Key 独占全部新请求 | 用平滑 WRR，见 6.2 模拟 |
| 15 | [claude-code-hub#1339](https://github.com/ding113/claude-code-hub/issues/1339) | 对冲中慢主路先跑先赢并重新粘住 | 不做对冲 |
| 16 | [Portkey#1797](https://github.com/Portkey-AI/gateway/issues/1797) | 上游中途断流，网关以 200 正常收尾 | 缺终止事件时发协议原生错误事件 |
| 17 | [olla#272](https://github.com/thushan/olla/issues/272) | 后端停止时的 EOF 不算连接错误，返回 502 | EOF/RST 且未提交按结果未知处理，允许一次重放 |
| 18 | [sub2api#8718](https://github.com/Wei-Shaw/sub2api/issues/8718) | 客户端断开后用已取消的 ctx 写绑定失败 | 收尾动作不使用请求 ctx |

另有一条来自源码：换供应商后，历史中的加密 reasoning 和签名 thinking 会被拒绝。bifrost 对此剥离后重试一次（`core/bifrost.go:8293-8337`）。elainahub 应把它放在协议适配层，路由层只提供"改写后同目标重试一次"的动作。
## 6. 推荐方案
### 6.1 数据模型
```
Snapshot (不可变, 原子指针替换)
  models: Map<PublicModel, ModelPlan>
  ModelPlan  { tiers: [Tier] }                 # 数组顺序就是优先级
  Tier       { candidates: [Candidate], wrr }  # wrr 为 current_weight 数组加一把小锁
  Candidate  { route, credential, weight, native,
               st_endpoint, st_route, st_cred, st_cred_model }   # 编译时解析好的状态指针
Route      = (provider, endpoint, upstream_model)
StateRegistry (可变, 按稳定 ID 键控, 跨快照存活)
  HealthState { until, exact, strikes, last_cooled_at, recovered_at, probe_lease, disabled }
BindingTable: LRU+TTL (session_hash, public_model) -> (route_id, credential_id)
```
- 配置与运行时状态分离，热更新不丢冷却，也不清空绑定。绑定指向已删除的候选时自然未命中。
- 选择时每个候选读 4 个状态，不查哈希表，不读库。复杂度：时间 O(n) 每次尝试，n 为该模型候选数；空间 O(候选数 + 绑定上限)。
- 绑定值带 `upstream_model`（在 route 内），键带公共模型名，解决检查项 4。未命中会话键的请求直接走加权轮询。
- 冷却状态异步写盘，启动时只恢复 `exact` 类和 `disabled`。这样重启后不会立刻撞上 5h/7d 窗口。
### 6.2 为什么是平滑 WRR
| 方案 | 取舍 |
|---|---|
| 平滑 WRR（选用） | 不参与的候选不累积欠账，权重精确，状态有界 |
| stride / 最小进度 | 恢复后会补课，必须处处记得重新对齐，gpt-load #1080 就漏了模型冷却 |
| P2C + EWMA | 适合大量同质端点；几把 Key 时样本少，且延迟主要由模型决定 [推断] |
| rendezvous 哈希 | 无状态，但会话只有两三个时容易撞到同一把 Key；临时冷却结束后会话跳回，缓存又失效一次 [推断] |

本次在 REPL 内存中做了一个小模拟：3 个 Key，Key A 在第 100 到 399 次选择期间冷却，之后观察 900 次。结果是 A 回归后连续独占的请求数。stride 指不做重新对齐的版本。

| 权重 A/B/C | 平滑 WRR | stride |
|---|---|---|
| 1/1/1 | 0 | 150 |
| 3/1/1 | 1 | 450 |
| 1/3/3 | 1 | 50 |
### 6.3 伪代码
```
handle(req):
  snap = SNAPSHOT.load(); plan = snap.models[req.model] or return 404
  key  = session_key(req)                      # 第 2 节的三级来源, 可为空
  tried = {}; skip_ep = {}; skip_route = {}; penalties = 0; unknown_replays = 0
  deadline = now + PRECOMMIT_BUDGET; last = null; waited = false
  for attempt in 1..MAX_ATTEMPTS:
    if req.client_gone or now > deadline: break
    c = select(plan, key, tried, skip_ep, skip_route)
    if c is null:
      w = earliest_recovery(plan)              # 全池最早, 不是最后一个失败者的
      if not waited and w - now <= SHORT_WAIT:
        waited = true; tried.clear(); skip_ep.clear(); skip_route.clear()
        sleep(max(w - now, 250ms 加抖动), req.cancel); continue   # 单候选瞬时错误也走这里
      break
    started = now
    out = execute(c, req)                      # 见 stream_attempt
    d = judge(out, op=req.op)                  # 纯函数, 不知道是否命中绑定
    if d.effect != NONE and (d.exact or penalties < MAX_PENALTIES): apply(d, c, started); penalties += 1
    release_probe(c)                           # 任何结局都释放, 含取消
    if d.ok:
      on_success(c, started); if key: BINDINGS.put((key, req.model), c.id); return
    if out.committed: emit_native_error_event(d); return     # 已提交, 永不转移
    last = d
    match d.next:
      STOP            -> return client_error(d)
      REFRESH_SAME    -> if refresh_once(c.credential): retry c (每请求每凭据一次)
                         else tried.add(c)
      REWRITE_SAME    -> if adapter.rewrite_once(req, d): retry c else return client_error(d)
      NEXT            -> tried.add(c)
      NEXT_ENDPOINT   -> tried.add(c); skip_ep.add(c.route.endpoint)
      NEXT_ROUTE      -> tried.add(c); skip_route.add(c.route)
      UNKNOWN_OUTCOME -> if req.op.replayable and unknown_replays == 0:
                           unknown_replays = 1; tried.add(c); skip_ep.add(c.route.endpoint)
                         else return client_error(d)
  return exhausted(last, earliest_recovery(plan))
select(plan, key, tried, skip_ep, skip_route):
  for pass in [HEALTHY, LAST_RESORT]:
    for tier in plan.tiers:
      E = [c in tier if c not in tried and c.route not in skip_route
             and c.route.endpoint not in skip_ep and no state(c).disabled
             and inflight(c.credential) < c.credential.max_inflight
             and usable(c, pass)]
      if any(c.native in E): E = [c in E if c.native]      # 原生协议优先于转换
      if E is empty: continue
      b = BINDINGS.get((key, plan.model)) if key
      pick = b if b in E else (tier.wrr.next(E) if pass == HEALTHY else argmin(E, until))
      if acquire_probe_if_needed(pick): return pick
      retry this tier without pick
  return null
usable(c, pass):
  HEALTHY:     all 4 states: until <= now
  LAST_RESORT: no state has (exact and until > now)        # 只越过"猜测"的冷却
acquire_probe_if_needed: strikes >= 3 且 until 已过期时, CAS 抢 probe_lease(60 s)
wrr.next(E):                                                # 持小锁, O(|E|)
  W = sum(weight of E); for c in E: cur[c] += weight[c]
  p = argmax(E, cur); cur[p] -= W; return p
apply(d, c, started):
  s = state_of(c, d.scope)
  if started < s.recovered_at: return                       # 迟到的旧失败
  if d.exact: s.until = max(s.until, d.until); s.exact = true; s.last_cooled_at = now; return
  if s.until > now: return                                  # 同一窗口不升级
  s.strikes += 1
  if s.strikes < d.threshold: return
  s.until = now + jitter(min(d.base * 2^(s.strikes - d.threshold), d.cap)); s.exact = false; s.last_cooled_at = now
on_success(c, started):
  for s in states(c): if s.strikes > 0 or s.until > 0:
    if started >= s.last_cooled_at: s.strikes = 0; s.until = 0; s.recovered_at = now
stream_attempt(c, req):
  buf = []; headers_sent = false
  loop event = next(upstream, timeout = first_event 或 stream_idle):
    ev = classify(event)                                    # PREAMBLE 白名单, 其余一律 OUTPUT
    ERROR                      -> return Failure(normalize(ev), committed)
    PREAMBLE and not committed -> buf.push(ev)
      if size(buf) > 256 KiB or count > 64: commit(buf)     # 溢出则提交, 不失败
    OUTPUT                     -> commit(buf); forward(ev)
    TERMINAL                   -> commit(buf); forward(ev); return Ok   # 空内容也算成功
    silence > 10 s and not committed -> send ": keepalive" 注释   # 只发 200 头, 不泄露前导
  EOF without TERMINAL         -> return Failure(INCOMPLETE, committed)
```
- 发出 200 头和 SSE 注释不等于提交。上游前导仍是私有的，所以还能转移；代价是此后的失败只能用流内错误事件表达。客户端 SDK 是否都忽略注释行 **[未验证]**，需要在兼容测试中确认，不行就改为等到输出才发头。
- 绑定只在当前最高可用层内生效。主层恢复后会话自动回到主层，与 ccLoad 一致。
- 跨目标转移不退避，与 aisix 一致。同目标不做盲目重试，单凭据场景由 `SHORT_WAIT` 覆盖。
- 单候选时，"猜测"类冷却不会把用户锁死，因为 LAST_RESORT 会放行一次。
### 6.4 失败分类表
自上而下，先命中先生效。优先级：派发状态 > 结构化错误码 > 限流头 > 文案 > HTTP 状态。SSE 错误事件先归一化为 (code, type, message, 等效状态)。

| 规则 | 条件 | 范围 | 下一步 | 冷却（base / cap / 阈值） |
|---|---|---|---|---|
| R00 | 客户端取消 | 无 | STOP | 无。取消前已收到 429 头则仍按 R20 到 R22 处理 |
| R01 | 本地错误：并发满、磁盘、序列化 | 无 | STOP | 永不惩罚上游 |
| R10 | DNS、拒连、TLS、连接超时，请求未发出 | endpoint | NEXT_ENDPOINT | 10 s / 5 min / 3 |
| R11 | 复用连接上 EOF/RST，零响应字节 | 无 | UNKNOWN_OUTCOME | 不惩罚 |
| R12 | 首事件超时 | route | UNKNOWN_OUTCOME | 30 s / 5 min / 2 |
| R13 | 已收到前导后断流，无输出 | route | UNKNOWN_OUTCOME | 10 s / 5 min / 3 |
| R20 | Anthropic unified 5h 或 7d 为 `rejected`，或 Codex `usage_limit_reached` | credential；头或正文指明单模型窗口时为 cred_model | NEXT | exact，两者都超取 7d；大于 8 d 视为无效 |
| R21 | `insufficient_quota`、`credit_balance_exhausted`、带账单证据的 402 | credential | NEXT | 30 min / 6 h / 1，并提醒用户 |
| R22 | 其他 429 或限流标记 | cred_model | NEXT | 有 Retry-After 或 reset 头则 exact；否则 10 s / 30 min / 1 |
| R23 | 无账单证据的 402 | cred_model | NEXT | 60 s / 5 min / 2 |
| R30 | OAuth 401 | credential | REFRESH_SAME | 刷新单飞；仍 401 按 R31 |
| R31 | 401、`invalid_api_key`、`invalid_grant` | credential | NEXT | 5 min / 1 h / 1；明确吊销或连续 3 次则 disabled，改凭据后自动解除 |
| R32 | Cloudflare challenge | endpoint | NEXT_ENDPOINT | 60 s / 10 min / 1 |
| R33 | 地区不支持 | route | NEXT_ROUTE | 30 min / 6 h / 1 |
| R34 | 其他 403 | credential | NEXT | 5 min / 1 h / 1 |
| R40 | `model_not_found`、无模型权限、410 | cred_model | NEXT | 10 min / 6 h / 1 |
| R41 | 加密 reasoning、thinking 签名、未知参数 | 无 | REWRITE_SAME | 无 |
| R42 | 上下文超长、内容策略、参数错误、413、422、其余 400 | 无 | STOP | 无，原样返回 |
| R43 | 不含模型信息的 404 | 无 | NEXT_ROUTE | 无。多半是地址配置错误，记日志 |
| R50 | 529、`overloaded_error`、`server_is_overloaded`、503 | route | NEXT_ROUTE | Retry-After，否则 10 s / 5 min / 3 |
| R51 | 500、502、504、520 到 524 | route | NEXT_ROUTE | 10 s / 5 min / 3 |
| R60 | 2xx 但无法解码（非流式） | 无 | STOP | 可能已计费，不重放 |
| R61 | 合法终止但无内容 | 无 | 成功 | 无 |
| R99 | 未知 | 无 | NEXT_ROUTE | 无，记录 `rule_id=R99` 以便补规则 |

- R20 不换同账号下的其他 Key。账号级凭据应在配置中以 `account_id` 归组，状态指针指向同一个 HealthState。
- `op.replayable`：对话、embeddings、rerank、count_tokens 为真；图像、视频、音频、文件、批处理、`background:true` 为假。后者只在 R10、R2x、R3x、R40 等"上游明确未处理"时转移。5xx 对它们改为 STOP，与 gpt-load 一致（`execution_judge.go:561-578`）。
- **对 R11 到 R13 的分歧**：gpt-load 停止，ccLoad 转移。这里选"文本生成允许重放一次"。单用户最多多付一次输入费用，换来不中断的 agent 会话。应做成可关的开关。
- 池耗尽时：最早恢复在 10 min 内返回 429 加 Retry-After。更久则用协议原生的额度耗尽错误，不发巨大的 Retry-After。具体错误体是否让 Claude Code 和 Codex 停止重试 **[未验证]**。
### 6.5 建议默认值
| 参数 | 值 | 依据 |
|---|---|---|
| MAX_ATTEMPTS | 4 | gpt-load 为 1+2，axonhub 为 1+3 |
| MAX_PENALTIES（非 exact） | 3 | 检查项 11，自定 |
| PRECOMMIT_BUDGET / SHORT_WAIT | 300 s / 5 s | 自定；5 s 参考 aisix |
| 连接 / TLS / 首事件 / 流空闲 | 10 / 10 / 120 / 180 s | 前者参考 ccLoad，120 为 gpt-load，180 为 ccLoad 与 sub2api |
| 非流式总时长 / 下游写停滞 | 600 / 60 s | gpt-load、ccLoad / GoModel |
| 前导缓冲 / keepalive | 64 事件或 256 KiB / 10 s | gpt-load 字节数，ccLoad 与 sub2api 间隔 |
| 绑定 TTL / 上限 | 1 h 滑动 / 10,000 | gpt-load |
| 连接池 | 每主机空闲 16，总 64，空闲 90 s，启用 HTTP/2 | 14 家常见 20 到 120，单用户取小值 |
| 每凭据并发 | 不限，可配，超限跳到下一候选 | gpt-load 的"拒绝不排队" |
### 6.6 模块边界
| 模块 | 输入 -> 输出 | 禁止依赖 |
|---|---|---|
| `judge` | Attempt 结果 -> Decision | 网络、存储、时钟（时间作参数） |
| `health` | Decision -> 状态更新 | HTTP、供应商名 |
| `select` | 快照、状态、绑定、tried -> Candidate | HTTP、供应商名 |
| `affinity` | 请求 -> 会话键；绑定读写 | 选择策略 |
| `failover` | 组合以上四者的循环 | 供应商细节 |
| `commit_gate` | 事件流 -> 前导 / 输出 / 终止 | 路由 |
| 供应商适配 | 原始错误 -> 归一化错误；`rewrite_once` | 路由状态 |

供应商规则应当是数据表（条件 -> 规则 ID），每次尝试把 `rule_id` 写入请求日志。这样误判可以直接定位到一行规则。
## 7. 明确不做
| 不做 | 理由 |
|---|---|
| 对冲请求 | 双倍计费，且有 #1339 的粘性恶性循环。唯一实现默认也不触发 |
| 健康评分、成本/余额/延迟混合权重 | metapi、sub2api、axonhub 都有多项可调权重，几个候选时难以解释。需要省钱就把便宜的放前一层 |
| P2C、EWMA、最少连接 | 面向大规模同质端点 |
| 三态熔断器 | 冷却加 strikes 加探测租约已覆盖 |
| Redis、分布式槽位、租约预算 | 单进程单用户 |
| 排队系统 | `SHORT_WAIT` 一次即可。长队列会把 429 变成客户端超时 |
| 最长前缀匹配、Merkle 会话识别 | CLIProxyAPI 为此写了 2869 行，主流编码客户端已给出显式 ID |
| 状态码自动永久禁用渠道 | 只对明确吊销的凭据禁用 |
| 后台定时探测 | 消耗额度。用真实请求加单飞探测恢复 |
| LLM 或 CEL 智能路由、插件式选择器 | 增加热路径延迟和不可预测性 |
| 用户组、计费倍率、利润门 | 多租户转售需求 |
| 预算硬限制（首版） | 首版只被动读取额度头并展示，之后可加"剩余低于 x% 时跳过" |
## 8. 未能核实
- 没有运行任何网关。默认值来自源码或示例配置，部署后可能被数据库设置覆盖。
- axonhub 的超时与连接池默认值、CLIProxyAPI 连接池、metapi 和 claude-code-hub 对重置头的使用、sub2api 的模型 404 分支未核对。
- GoModel 预算与限流、gpt-load 的 AccessKey 成本限额只看到文件存在。
- SSE 注释 keepalive、额度耗尽错误体、关闭重试提示在 Claude Code、Codex 及官方 SDK 中的实际行为需要抓包验证。
- 各供应商提示缓存的隔离粒度（按 Key、按组织、按工作区）没有查官方文档。若同组织内共享，亲和可以从凭据级放宽到账号级。
- 6.2 的模拟只验证选择顺序，不代表真实延迟或并发。6.3 的伪代码没有执行过。
