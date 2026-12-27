# elainahub 架构设计

本文说明系统由哪些部分组成、各部分怎么协作、为什么这样选。落地顺序见 [PLAN.md](../PLAN.md)，构建流程见 [ci.md](ci.md)，借鉴来源与证据见 [research/README.md](research/README.md)。

文中的 Rust 签名是设计草案，还没有编译过。性能数字除非写明“实测”，都是目标。

## 1. 三条设计原则

1. **同协议不转换。** 客户端和上游说同一种协议时，网关只替换 `model` 字段，其余字节原样转发。延迟最低，也不会弄坏 thinking 签名和提示词缓存。
2. **判断与 IO 分开。** 选谁、是否重试、是否冷却，都由纯函数和状态机决定。网络、磁盘、时钟在外层。这样每一条路由规则都能脱离网络测试。
3. **只有装配点知道具体实现。** 其余模块只认识 `elaina-contract` 里的类型和 trait。换掉任何一块，改动不会越过它自己的 crate。

## 2. 比较过的三种形状

| 形状 | 做法 | 结论 |
|---|---|---|
| A. 插件流水线 | 一个大核心，所有功能都是请求和响应钩子，类似 bifrost | 否决。核心会不断膨胀（bifrost 的 `core/bifrost.go` 有 12,783 行），每个 chunk 都要过一遍钩子，插件之间靠隐式顺序耦合 |
| B. 纯核心加端口 | 路由、协议、转换是无 IO 的库；中间一个薄的转发循环；存储、上游、界面实现端口 | **选用**。每份状态只有一个所有者，调用方只需知道自己的端口 |
| C. 只做组合 | 直接部署 CLIProxyAPI 加 agentgateway，自己只写配置和面板 | 作为退路保留。见第 3 节 |

## 3. 为什么不直接用现成的网关

| 候选 | 能给我们什么 | 缺什么或代价 |
|---|---|---|
| CLIProxyAPI（Go，MIT） | 协议细节最全，客户端兼容最好 | 一个竞品测得它空闲约 50 MB，issue #7946 有涨到 2.3 GB 被杀的案例。单个冷却文件 6,528 行。用量历史要靠外部面板落库（推断） |
| respan-gateway（Rust，MIT/Apache） | 四协议转换、小 crate 划分、TOML 配置 | 在 `crates/` 和 `apps/` 里搜索 `count_tokens`、`responses/compact`、`affinity`、`cooldown`、`sqlite` 均为 0 命中。同协议也会重新编码（`schema/exchange.rs` 写明 “Nothing here reuses the bytes”） |
| GoModel（Go，MIT） | 控制台最轻，virtual model 概念好 | 空闲约 48 MiB，代码全在 `internal/`，不能当库用，配置导出有缺口 |
| gpt-load v2（Go，MIT） | 路由和健康判断的结构最好 | 二进制 126.6 MB，配置只在数据库里 |
| magpie（Go，MIT） | 目标最接近，功能最强 | 非测试 Go 代码约 110 万行，Linux 命令行版约 125 MB |
| agentgateway / aisix（Rust，Apache-2.0） | 性能好，直通做法正确 | 面向企业和 Kubernetes；转换层与主程序耦合，没有发布成库 |

没有一个项目同时满足“字节直通、额度感知冷却、会话粘性、按官方请求类别路由、本地用量库、几十 MB 以内”。自研部分只覆盖这个缺口，协议转换这块最大的轮子直接用现成的库。

**退路：** 如果 PLAN 里的关口 G1 不通过，就停止自研，改走形状 C，部署 CLIProxyAPI 或 GoModel。

## 4. 进程与部署

```mermaid
flowchart LR
    c["Claude Code、Codex、<br/>OpenCode、其他 SDK"] -->|"127.0.0.1:8417"| hub["elainahub<br/>单个静态二进制"]
    hub --> api["官方 API、兼容 API、<br/>本地模型"]
    hub -.->|"可选，默认不启用"| cpa["CLIProxyAPI<br/>独立进程"]
    hub <--> data[("数据目录<br/>~/.elainahub 或 /data")]
```

数据目录里的文件：

| 文件 | 内容 |
|---|---|
| `config.toml` | 唯一的配置来源，可手改，可用 git 管理 |
| `secrets.enc` | 加密的密钥 |
| `telemetry.db` | 请求日志、用量、价格、冷却快照。删掉仍能启动 |
| `bodies.db` | 失败请求的正文。随时可删 |

不依赖 Postgres、Redis、Node 或 Python。MCP 聚合、上下文压缩、订阅登录都不进主进程。

## 5. 模块

下图的箭头是**编译期依赖**，从使用者指向被使用者。除图下注明的以外，模块之间没有画出的依赖都不允许存在。

```mermaid
flowchart TB
    app["apps/elainahub<br/>唯一装配点"]
    app --> server["elaina-server"] & admin["elaina-admin"] & route["elaina-route"] & trans["elaina-translate"] & upstream["elaina-upstream"] & config["elaina-config"] & tele["elaina-telemetry"]
    server --> relay["elaina-relay"]
    relay --> wire["elaina-wire"]
    wire --> contract["elaina-contract<br/>类型和 trait"]
    server & relay & admin & route & trans & upstream & config & tele --> contract
    trans --> respan["respan 转换库<br/>第三方，只在这里出现"]

    classDef base fill:#dcfce7,stroke:#16a34a,color:#14532d
    classDef root fill:#dbeafe,stroke:#2563eb,color:#1e3a8a
    classDef ext fill:#f3f4f6,stroke:#6b7280,color:#374151,stroke-dasharray:4 3
    class contract base
    class app root
    class respan ext
```

装配点还直接依赖 relay、wire 和 contract，图中省略。

| crate | 职责 | 允许依赖 | 单独替换时影响谁 |
|---|---|---|---|
| `elaina-contract` | 类型和 trait，无 IO | `bytes`、`http`、`futures-core`、`async-trait`、`serde` | 全部，所以要小而稳 |
| `elaina-wire` | SSE 分帧、JSON 顶层扫描与拼接、用量提取、事件分类、上游错误归一化 | contract | relay |
| `elaina-route` | 选择、冷却、错误判定、会话粘性、故障转移状态机 | contract | 无 |
| `elaina-translate` | 跨协议转换，封装 `respan-gateway-conversation-http` | contract | 无 |
| `elaina-upstream` | HTTP 客户端、代理、拨号检查、凭据注入。只返回原始状态、头和正文 | contract | 无 |
| `elaina-config` | TOML 读写、校验、热重载、密钥加密 | contract | 无 |
| `elaina-telemetry` | SQLite 写入与查询、计价、保留策略 | contract | 无 |
| `elaina-relay` | 转发循环：执行状态机给出的步骤 | contract、wire | server |
| `elaina-server` | 数据面 HTTP 入口、鉴权、`/v1/models` | contract、relay | 无 |
| `elaina-admin` | 管理 API、内嵌界面 | contract | 无 |
| `apps/elainahub` | 唯一装配点 | 全部 | 不适用 |
| `tools/*`、`xtask` | mock 上游、压测、依赖方向检查、价格合并 | 不进发布产物 | 无 |
| `ui/` | Svelte 5 界面，只通过管理 API 工作 | 管理 API | 可整个删除 |

**边界怎么保证。**

- Cargo 不允许引用没有声明的 crate，循环依赖直接编译失败。
- `xtask arch` 读取 `cargo metadata`，与上表比对，多一条依赖就让 CI 失败。
- 单文件超过 800 行告警，超过 1,500 行失败。测试和生成文件除外。
- 错误归一化放在 `elaina-wire`，因为 HTTP 错误和 SSE 里的错误事件必须走同一段代码。
- 第三方转换库的类型不得出现在 `elaina-translate` 的公开签名里。

最后一条最重要。respan 只有三个月历史，我们必须能在一个 crate 内换掉它。

## 6. 核心类型

```rust
pub enum Protocol { Messages, Responses, Chat, Gemini }
pub enum Operation { Generate, CountTokens, Compact }
pub enum RequestClass { Main, Subagent, Workflow, Compaction, Auxiliary, Unknown }

pub struct Inbound {
    pub id: RequestId,              // (unix_ms << 10) | seq，保证小于 2^53
    pub protocol: Protocol,
    pub op: Operation,
    pub client: ClientId,
    pub class: RequestClass,
    pub session: Option<SessionKey>,
    pub model: ModelName,
    pub stream: bool,
    pub headers: http::HeaderMap,
    pub body: bytes::Bytes,         // 克隆只加引用计数
}

/// 编译配置时算好，请求期间只读。
pub struct Candidate {
    pub upstream: UpstreamId,
    pub endpoint: EndpointId,       // 上游加协议地址
    pub protocol: Protocol,
    pub model: UpstreamModel,
    pub credential: CredentialRef,
    pub weight: u32,
}
pub enum CredentialRef { Stored(CredentialId), ClientOwned }  // ClientOwned 即登录直通

/// 上游的结果先变成这个类型，再交给判定函数。
pub enum AttemptOutcome {
    Success { usage: Usage, empty: bool },
    Rejected { status: u16, kind: ErrorKind, limits: RateLimits }, // kind 由 wire 归一化得出
    NotSent(ConnectError),
    Unknown(LostReason),            // 可能已送达，但没有任何输出
    Undecodable,                    // 2xx，但正文无法解析
    Broken(LostReason),             // 提交之后才断
    Untranslatable,                 // 请求无法转成该候选的协议，未发出
    Local(LocalError),              // 网关自己的问题
    ClientGone,
}

/// 时间由调用方传入。超时用 mono，冷却用 wall_ms。
/// 单调时钟不保证计入休眠时间，笔记本合盖后用它算 5 小时冷却会偏晚。
pub struct Now { pub mono: Instant, pub wall_ms: i64 }
```

用量按互斥类别保存，只在协议边界归一化一次：

```rust
pub struct Usage {
    pub in_uncached: u64,
    pub in_cache_read: u64,
    pub in_cache_write: Vec<(TtlSecs, u64)>,
    pub out_total: u64,
    pub out_reasoning: u64,         // out_total 的子集
    pub state: UsageState,          // Complete | Partial | Missing
}
```

原因是两家口径相反：Anthropic 的 `input_tokens` 不含缓存，OpenAI 的包含。混用会算出重复费用，甚至负数。

## 7. 端口

端口只为真实的边界而设，不为假想的扩展预留。

```rust
// 路由
pub trait Router: Send + Sync {
    fn begin(&self, q: RouteQuery, now: Now) -> Result<Box<dyn Failover>, RouteError>;
    fn explain(&self, q: RouteQuery, now: Now) -> Explanation;   // 与 begin 共用同一段选择代码
}
/// 一次请求的故障转移状态机。不做 IO，不读时钟。
pub trait Failover: Send {
    fn step(&mut self, last: Option<AttemptOutcome>, now: Now) -> Step;
}
pub enum Step {
    Attempt(Candidate),
    StripAndRetry(Candidate),       // 只用于 Responses 的加密推理内容，每请求至多一次
    Sleep(Duration),
    Done,
    Fail(Failure),
}
pub trait HealthControl: Send + Sync {
    fn list(&self, now: Now) -> Vec<HealthEntry>;
    fn clear(&self, key: &HealthKey);
    fn restore(&self, saved: Vec<HealthEntry>);                  // 启动时调用一次
}

// 上游
#[async_trait]
pub trait Upstream: Send + Sync {
    async fn send(&self, c: &Candidate, req: OutboundRequest) -> Result<UpstreamResponse, SendError>;
}

// 协议转换
pub trait Translator: Send + Sync {
    fn request(&self, r: Route2, body: Bytes, caps: &ModelCaps) -> Result<Translated, TranslateError>;
    fn response(&self, r: Route2, body: Bytes, ctx: &RequestCtx) -> Result<Translated, TranslateError>;
    fn stream(&self, r: Route2, ctx: RequestCtx) -> Box<dyn StreamTranslator>;
}
pub trait StreamTranslator: Send {
    fn push(&mut self, frame: Bytes, out: &mut Vec<Bytes>) -> Result<(), TranslateError>;
    fn end(&mut self, end: StreamEnd, out: &mut Vec<Bytes>);
}

// 遥测
pub trait Observer: Send + Sync {
    fn record(&self, e: RequestRecord);          // 不得阻塞，满了就降级并计数
    fn save_health(&self, h: Vec<HealthEntry>);
}
#[async_trait]
pub trait TelemetryQuery: Send + Sync {
    async fn requests(&self, f: RequestFilter, page: Page) -> Result<Vec<RequestRow>, QueryError>;
    async fn request(&self, id: RequestId) -> Result<Option<RequestDetail>, QueryError>;
    async fn usage(&self, f: UsageFilter) -> Result<Vec<UsageRow>, QueryError>;
    fn subscribe(&self) -> BoxStream<'static, RequestRow>;       // 按完成顺序
    fn dropped(&self) -> DropCounters;
    fn saved_health(&self) -> Result<Vec<HealthEntry>, QueryError>;
}

// 配置与密钥
pub trait ConfigStore: Send + Sync {
    fn current(&self) -> Arc<Snapshot>;
    fn validate(&self, edit: &ConfigEdit) -> Result<(), ConfigError>;
    fn apply(&self, base: Revision, edit: ConfigEdit) -> Result<Revision, ConfigError>;
    fn backups(&self) -> Vec<BackupMeta>;
    fn rollback(&self, base: Revision, to: BackupId) -> Result<Revision, ConfigError>;
}
pub trait SecretStore: Send + Sync {
    fn put(&self, id: &SecretId, value: Secret) -> Result<(), ConfigError>;
    fn delete(&self, id: &SecretId) -> Result<(), ConfigError>;
    fn list(&self) -> Vec<SecretMeta>;           // 只有名字和末 4 位
}
/// 只交给 upstream，用来注入密钥。admin 拿不到这个端口。
pub trait SecretReader: Send + Sync {
    fn get(&self, id: &SecretId) -> Option<Secret>;
}
/// 交给 server 和 admin。只回答“是谁”，不返回密钥。
pub trait Authenticator: Send + Sync {
    fn client(&self, presented: &[u8]) -> Option<ClientId>;
    fn is_admin(&self, presented: &[u8]) -> bool;
}
```

几件容易没人负责的事，归属如下：

- 各协议的错误正文、流内错误事件和保活由 `elaina-wire` 编码，直通和转换共用。
- 请求体扫描和场景规则由 `elaina-relay` 执行。server 只负责鉴权和 HTTP。
- R41 的“剥离加密推理内容”由 `elaina-wire` 实现。
- `ModelCaps`（上下文长度、最大输出、是否支持工具等）来自价格数据里附带的模型信息，`config.toml` 可以覆盖。

`Route2` 是一对协议：客户端说的和上游说的。用量总是在转换**之前**按上游协议提取，这样转换库算错也不影响账目。

请求改写钩子（脱敏、压缩）首版不做。等第一个真实需求出现，再加一个“每请求一次、返回字节区间补丁”的 trait。流式 chunk 不提供钩子。按第三方数据估算，1,000 个 chunk 逐个跨 WASM 边界约花 22 ms，每请求一次进程间调用约 0.03 ms，差别在调用次数。

## 8. 一次请求怎么走

```mermaid
flowchart TB
    a["接收请求"] --> b{"Host、Origin、<br/>密钥都合格？"}
    b -->|否| rej["拒绝"]
    b -->|是| c["申请内存预算，读入请求体"]
    c --> d["扫描一次：模型、是否流式、会话标识"]
    d --> e["套用场景规则，确定模型"]
    e --> f{"状态机 step<br/>下一步？"}
    f -->|尝试候选| g{"与上游<br/>同协议？"}
    f -->|等短冷却| w["等待至多 5 秒"] --> f
    f -->|无可用候选<br/>或不该重试| err["返回错误"]
    g -->|是| h["只替换 model，其余字节不动"]
    g -->|否| i["协议转换"]
    h & i --> j["发往上游"]
    j --> k{"提交前<br/>失败了？"}
    k -->|是，归一化结果| f
    k -->|否| m["提交：释放请求体<br/>从此不再换上游"]
    m --> n["逐帧转发，旁路读用量"]
    n --> o["写入记录，不阻塞"]
    err --> o

    classDef commit fill:#dcfce7,stroke:#16a34a,color:#14532d
    classDef bad fill:#fee2e2,stroke:#dc2626,color:#7f1d1d
    class m commit
    class rej,err bad
```

### 8.1 请求体零拷贝替换

扫描器只找顶层键的字节区间，不建 JSON 树。替换 `model` 时，发出的正文由三段组成：前缀切片、新值、后缀切片。前后缀共享原缓冲区，额外内存是 O(1)。模型名不变时直接发送原缓冲区。

顶层 `model` 重复出现时返回 400。这能避免网关和上游对同一请求理解不一致。

复杂度：时间 O(正文长度)，额外空间 O(1)。候选选择时间 O(候选数)，不查数据库。

### 8.2 提交点

网关先扣住 `message_start`、`response.created`、空 role chunk 这类前导事件，因为提前发出去就不能再换上游。满足任一条件就提交：

- 出现前导白名单以外的任何事件，包括文本、thinking 和工具参数增量。
- 前导达到 64 个事件或 256 KiB。

**预算用完时。** 提交前总预算是 240 秒，小于 Claude Code 经网关时的 300 秒空闲超时。到点时如果当前尝试已收到前导且连接还活着，就直接提交，不杀掉一个正在思考的请求。否则返回错误。

**提交前不向客户端发任何字节。** 这样所有失败都能带着真实状态码和限流头返回。Claude Code 要靠原始的 400 和 401 自行恢复，提前发 200 会破坏它。

**提交后的保活只用于转换流。** 直通时上游的字节全部原样转发，上游真的沉默 180 秒就会被流空闲超时结束，早于客户端的 300 秒，不需要保活。转换流不同：上游可能一直在发 ping 或无法转换的事件，客户端却什么也收不到。所以转换流连续 30 秒没有输出、而上游仍在活动时，网关补发一个：

| 客户端协议 | 保活内容 |
|---|---|
| Messages | `event: ping`，协议允许它出现任意次 |
| Responses、Chat、Gemini | SSE 注释行 `: keepalive` |

Codex 是否接受注释行还没有验证，由 PR 03 用真实客户端测试。不接受就对它关闭保活。

提交后永不换上游。流中断时发送该协议的原生错误事件，绝不补一个假的 `message_stop` 或 `[DONE]`。

### 8.3 并发与内存上限

| 限制 | 默认 | 超出时 |
|---|---|---|
| 单个请求体（解压后） | 32 MiB | 413 |
| 全进程在途请求体 | 128 MiB | 429，带 `Retry-After: 1` |
| 单个 SSE 帧 | 16 MiB | 视为上游错误 |
| 遥测队列 | 4,096 条 | 用量并入内存汇总，丢明细并计数 |
| 正文队列 | 32 MiB | 丢正文并计数 |

Go 和 Rust 的网关都出过请求体堆积导致的内存事故（CLIProxyAPI #7946，agentgateway #3184），所以总量上限是必需的。

## 9. 路由与故障转移

### 9.1 模型

用户只学一个概念：**模型**。它同时是别名、分组和故障转移链。

- 一个模型有若干**层**，数组顺序就是优先级。
- 一层有若干**目标**，每个目标是上游加上游模型名。
- 目标乘以该上游的每个密钥，得到候选。
- 同一层里，原生协议的候选优先于需要转换的。

冷却和跳过都按范围进行：

| 范围 | 由什么组成 | 对应的下一步 |
|---|---|---|
| 端点 | 上游加协议地址 | “换端点”：本次请求跳过该地址上的所有候选 |
| 路由 | 端点加上游模型 | “换路由”：跳过该地址上这个模型的所有密钥 |
| 密钥 | 上游的一把密钥 | “换候选”：只跳过当前候选 |
| 密钥加模型 | 密钥、上游模型、操作 | 同上 |

“结果未知”按换端点处理，且全程只允许一次。

### 9.2 选择顺序

1. 最高的可用层。
2. 该会话绑定的候选，如果它就在这一层。
3. 平滑加权轮询。

“可用”指上述四个范围都不在冷却中。“密钥加模型”里带上操作，是因为 `count_tokens` 的限流与生成互相独立，不能让它拖累主对话。全部冷却时再试一轮，但只越过猜测出来的冷却，不越过上游明确给出的重置时间。

`count_tokens` 和 `compact` 只选同协议候选，不做转换。

绑定只影响首选，不影响是否重试。这条规则直接对应 new-api #4541 和 CLIProxyAPI #8943 的缺陷。

### 9.3 会话标识

依次取：

1. Claude Code 的 `x-claude-code-session-id` 加 `x-claude-code-agent-id`，或 Codex 的会话头。
2. 正文里的 `prompt_cache_key`，或 `metadata.user_id` 中的会话 ID。
3. system 前 4 KiB 加首条用户消息前 4 KiB 的哈希。

绑定表的键包含公开模型名，保留 1 小时，最多 10,000 条，请求成功后才写入。

### 9.4 场景路由

Claude Code 在设置 `CLAUDE_CODE_GATEWAY_HINT_HEADERS=1` 后，会用 `x-claude-code-request-class` 标明请求类别：`main`、`subagent`、`workflow`、`compaction`、`auxiliary`。我们按它路由，不猜。没有这个头时，用 agent ID 判断是否子代理，再没有就走默认。

### 9.5 错误判定表

规则是数据，不是散落的 `if`。自上而下，先命中先生效。命中的编号写进请求日志，误判时能直接定位到一行。

下表的“密钥加模型”都含操作。

| 编号 | 条件 | 惩罚范围 | 下一步 | 冷却：基数 / 上限 / 阈值 |
|---|---|---|---|---|
| R00 | 客户端取消 | 无 | 停止 | 无 |
| R01 | 网关本地错误 | 无 | 停止 | 永不惩罚上游 |
| R02 | 登录直通候选返回 401 或 403 | 无 | 停止，原样返回 | 无。让客户端自己刷新登录 |
| R14 | 请求无法转成该候选的协议 | 无 | 换候选 | 无 |
| R15 | 提交后断流，或提交后流空闲超时 | 路由 | 停止 | 10 s / 5 min / 3 |
| R10 | DNS、拒连、TLS 失败，请求未发出 | 端点 | 换端点 | 10 s / 5 min / 3 |
| R11 | 复用连接断开，零响应字节 | 无 | 结果未知 | 无 |
| R12 | 首事件超时（只用于流式） | 路由 | 结果未知 | 30 s / 5 min / 2 |
| R13 | 只收到前导就断流 | 路由 | 结果未知 | 10 s / 5 min / 3 |
| R16 | 其余“已发出但没有可用结果”：新连接断开、前导后一直沉默、非流式正文中断或超时 | 路由 | 结果未知 | 10 s / 5 min / 3 |
| R20 | 5 小时或 7 天窗口用尽 | 密钥，或密钥加模型 | 换候选 | 按上游重置时间 |
| R21 | 余额不足，有账单证据 | 密钥 | 换候选 | 30 min / 6 h / 1，并提醒 |
| R22 | 其他 429 | 密钥加模型 | 换候选 | 有重置头就用，否则 10 s / 30 min / 1 |
| R23 | 含义不明的 402 | 密钥加模型 | 换候选 | 60 s / 5 min / 2 |
| R31 | 401 或密钥无效 | 密钥 | 换候选 | 5 min / 1 h / 1，连续 3 次停用 |
| R32 | Cloudflare 拦截页 | 端点 | 换端点 | 60 s / 10 min / 1 |
| R33 | 地区不支持 | 路由 | 换路由 | 30 min / 6 h / 1 |
| R40 | 模型不存在或无模型权限，不论 403 还是 404 | 密钥加模型 | 换候选 | 10 min / 6 h / 1 |
| R43 | 其余 404 | 无 | 换路由 | 无，提示检查地址 |
| R34 | 其余 403 | 密钥 | 换候选 | 5 min / 1 h / 1 |
| R41 | Responses 的加密推理内容被拒 | 无 | 剥离后同候选重试一次 | 无 |
| R42 | 其余 4xx：上下文超长、参数错误、内容策略、thinking 签名被拒 | 无 | 停止，原样返回 | 无 |
| R50 | 503、529、过载 | 路由 | 换路由 | 有 `Retry-After` 就用，否则 10 s / 5 min / 3 |
| R51 | 其余 5xx | 路由 | 换路由 | 10 s / 5 min / 3 |
| R60 | 2xx 但无法解码 | 无 | 停止 | 可能已计费，不重放 |
| R61 | 正常结束但没有内容 | 无 | 算成功 | 无 |
| R99 | 未识别 | 无 | 换路由 | 无 |

Messages 的 thinking 签名被拒时，网关不动手。Claude Code 收到原始 400 会自己去掉旧的 thinking 块再重试，这是[官方文档](https://code.claude.com/docs/en/llm-gateway-protocol.md)写明的行为。网关改写历史反而可能引发同一个错误。

补充规则：

- SSE 里的错误事件先归一化，再进同一张表。HTTP 503 和流内 `overloaded_error` 得到相同结果。
- 提交之后收到流内错误时，惩罚照表执行，下一步一律是停止。
- “结果未知”时，允许换候选重放一次，第二次结果未知就停止。这条先于 4 次上限生效。最坏情况是多付一次输入费用，换来 agent 会话不中断。可用 `replay_unknown = false` 关闭。
- 同一冷却窗口内再次失败不加重惩罚。恢复前发出的旧请求晚到，不会重新冷却已恢复的密钥。
- 每个请求最多尝试 4 次，最多写 3 次猜测性惩罚。防止一个坏请求冷却整个池。
- 全池耗尽时返回全池最早的恢复时间，不是最后一个失败者的。

**已做的验证：** 用 JavaScript 写了选择与冷却逻辑的原型，随机生成 4,000 个配置、160,000 次请求。没有出现越过明确冷却、同一轮重复选同一候选、超过 4 次尝试的情况。只有一个候选且处于猜测冷却时仍能放行。这只验证选择逻辑，不代表 Rust 实现正确，也没有覆盖上表后来新增的 R02、R14、R15、R16。原型是一次性脚本，已删除；PR 05 会用同样的不变量重新做随机测试。

### 9.6 默认时限

| 参数 | 流式 | 非流式 |
|---|---|---|
| 建连加 TLS | 10 s | 10 s |
| 首事件 | 120 s | 不适用 |
| 流空闲 | 180 s | 不适用 |
| 提交前总预算 | 240 s | 600 s |
| 等待短冷却 | 至多 5 s，每请求一次 | 同左 |

上游连接池：每主机空闲 16 个，保留 90 秒，启用 HTTP/2。

非流式请求（包括 `count_tokens` 和 `compact`）在完整响应到达前没有任何信号，所以不用首事件超时，否则长思考会被误判成故障。

不做：对冲请求、健康评分、P2C、排队系统、后台探测、LLM 选模型。理由见 [02-routing.md](research/02-routing.md) 第 7 节。

## 10. 协议转换

| 客户端 → 上游 | Messages | Responses | Chat | Gemini |
|---|---|---|---|---|
| Messages | 直通 | 转换 | 转换 | 转换 |
| Responses | 转换 | 直通 | 转换 | 转换 |
| Chat | 转换 | 转换 | 直通 | 转换 |
| Gemini（第二阶段） | 转换 | 转换 | 转换 | 直通 |

一个上游可以同时提供多种协议。例如 DeepSeek 同时有 Anthropic 和 OpenAI 端点，配置里都写上，Claude Code 和 Codex 各走各的直通。**多数请求因此不经过转换**，这也是对第三方转换库最有效的风险控制。

转换规则：

- 签名带来源。发给别家时丢弃并记录，绝不伪造。axonhub 会随机生成签名，这是反例。
- 丢失的字段按 JSON 路径写进日志。
- thinking 立即转发，不缓冲。
- `max_tokens` 缺失时按模型目录填写。respan 默认填 4,096，会截断长输出，必须覆盖。
- 不换算 temperature。
- 上游没有结束事件就断开时，输出错误事件。

库的选择：首选 `respan-gateway-conversation-http =0.3.0`，锁定精确版本。备选 `switchyard-translation`，但它没有 Gemini，也会丢块级 `cache_control`。如果 respan 停更，许可证允许把源码收进仓库自己维护。

## 11. 配置

用 TOML，不用 YAML。原因是 `toml_edit` 能在界面保存时保留注释和排版，“手改文件”和“界面修改”就不再冲突。

```toml
schema = 1

[server]
listen = "127.0.0.1:8417"
allowed_hosts = []                    # 本机名字自动允许，反向代理域名写这里

[[client]]
id = "laptop"
key = "secret:client.laptop"

[[upstream]]
id = "anthropic"
endpoints = { messages = "https://api.anthropic.com" }

[[upstream.key]]
id = "main"
secret = "secret:anthropic.main"

[[upstream]]
id = "claude-login"
preset = "anthropic"                  # 地址由预设决定
auth = "client"                       # 用 Claude Code 自己的登录，网关不保存

[[upstream]]
id = "deepseek"
endpoints = { messages = "https://api.deepseek.com/anthropic", chat = "https://api.deepseek.com/v1" }
proxy = "socks5h://127.0.0.1:7890"    # 可选，每个上游单独设

[[upstream.key]]
id = "a"
secret = "env:DEEPSEEK_API_KEY"
weight = 2

[[model]]
name = "claude-opus-5-6"

[[model.tier]]                        # 第一层
targets = [{ upstream = "anthropic", model = "claude-opus-5-6" }]

[[model.tier]]                        # 第一层不可用时
targets = [{ upstream = "deepseek", model = "deepseek-v4-pro" }]

[[model]]
name = "cheap"

[[model.tier]]
targets = [{ upstream = "deepseek", model = "deepseek-v4-flash" }]

[[scene]]
class = "auxiliary"                   # 标题、摘要等小请求
model = "cheap"
```

示例里的地址和模型名仅作格式演示，落地时以各家文档为准。

规则：

1. 文件是唯一来源。界面通过同一个 `ConfigStore` 写回，不另存一份。
2. 所有对象按 `id` 寻址。写入带版本号，冲突返回 409。
3. 保存步骤：校验、备份、写临时文件、fsync、原子改名、替换内存快照。备份失败就拒绝保存。保留 10 份。
4. 热重载失败时继续用旧快照，并在界面和日志里报错。
5. 冷却和绑定存在快照之外，改配置不会清空它们。
6. 环境变量优先于文件，只支持少数几个：`ELAINA_LISTEN`、`ELAINA_DATA_DIR`、`ELAINA_MASTER_KEY`。被环境变量覆盖的字段在界面上只读，并注明来源。
7. 密钥只写引用：`secret:名字` 或 `env:变量`。文件里出现疑似明文密钥时，启动告警。

## 12. 存储

三种数据分开放，因为丢失的代价不同。

| 文件 | 可丢吗 | 写法 |
|---|---|---|
| `secrets.enc` | 不可 | 原子改名加 fsync，XChaCha20-Poly1305。主密钥来自 `ELAINA_MASTER_KEY`，没有就用数据目录里权限 0600 的 `master.key`。管理密钥的哈希也存在这里 |
| `telemetry.db` | 可以 | WAL，`synchronous=NORMAL`，专用写线程 |
| `bodies.db` | 可以 | 同上，可直接删文件 |

写入流程：请求结束时非阻塞入队。写线程取走已排队的全部记录，每批最多 256 条、最多等 1 秒，一个事务写完明细、尝试和小时汇总。写失败重试 3 次，仍失败就保留内存汇总，并在界面显示。绝不静默丢弃。

保留：明细 90 天，小时汇总永久，正文 7 天且不超过 256 MiB。每小时小批删除，再做增量回收。**永不自动执行 VACUUM**，axonhub 有 90 GB 库自动 VACUUM 挂起全部请求的事故（#3141）。

重启后只恢复**明确冷却**和停用状态。猜测出来的冷却直接丢弃，让上游重新得到机会。

请求 ID 取自开始时间，耗时长的请求会晚入库。所以实时列表按完成顺序推送，不用“ID 大于上次”来找新记录。

正文默认只存失败请求，先脱敏再入队。全量记录要手动打开。

```sql
PRAGMA auto_vacuum = INCREMENTAL;       -- 必须在建表前设置，否则增量回收无效
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;               -- 每个连接都要设

CREATE TABLE price_version (
  id INTEGER PRIMARY KEY, upstream TEXT NOT NULL, model TEXT NOT NULL,
  effective_from_ms INTEGER NOT NULL, source TEXT NOT NULL,
  rates TEXT NOT NULL CHECK (json_valid(rates)),
  UNIQUE (upstream, model, effective_from_ms, source));

CREATE TABLE request (
  id INTEGER PRIMARY KEY,               -- (unix_ms << 10) | seq
  duration_ms INTEGER NOT NULL, ttft_ms INTEGER, gen_ms INTEGER,
  client TEXT NOT NULL, session TEXT, class TEXT,
  proto_in TEXT NOT NULL, proto_out TEXT,
  model_req TEXT NOT NULL, model_up TEXT, upstream TEXT, credential TEXT,
  stream INTEGER NOT NULL CHECK (stream IN (0,1)), status INTEGER NOT NULL,
  outcome TEXT NOT NULL CHECK (outcome IN ('ok','error','canceled','incomplete')),
  rule_id TEXT, err_msg TEXT, attempts INTEGER NOT NULL DEFAULT 1,
  in_uncached INTEGER NOT NULL DEFAULT 0 CHECK (in_uncached >= 0),
  in_cache_read INTEGER NOT NULL DEFAULT 0 CHECK (in_cache_read >= 0),
  in_cache_write INTEGER NOT NULL DEFAULT 0 CHECK (in_cache_write >= 0),
  cache_write_ttl TEXT CHECK (cache_write_ttl IS NULL OR json_valid(cache_write_ttl)),
  out_tokens INTEGER NOT NULL DEFAULT 0 CHECK (out_tokens >= 0),
  out_reasoning INTEGER NOT NULL DEFAULT 0,
  usage_state TEXT NOT NULL CHECK (usage_state IN ('complete','partial','missing','na')),
  cost_nano INTEGER,                    -- 十亿分之一美元。未知价格为 NULL，不写 0
  price_id INTEGER REFERENCES price_version(id));
CREATE INDEX request_err ON request (rule_id, id) WHERE outcome <> 'ok';
CREATE INDEX request_session ON request (session, id) WHERE session IS NOT NULL;

CREATE TABLE attempt (
  request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE, seq INTEGER NOT NULL,
  upstream TEXT NOT NULL, credential TEXT, model_up TEXT NOT NULL,
  status INTEGER, rule_id TEXT, duration_ms INTEGER NOT NULL, upstream_request_id TEXT,
  usage TEXT CHECK (usage IS NULL OR json_valid(usage)),  -- 重放时，失败的那次也可能计费
  cost_nano INTEGER,
  PRIMARY KEY (request_id, seq)) WITHOUT ROWID;

CREATE TABLE usage_hourly (             -- 没有选出上游时，upstream 等列写空字符串
  hour INTEGER NOT NULL, upstream TEXT NOT NULL, credential TEXT NOT NULL,
  model TEXT NOT NULL, client TEXT NOT NULL,
  n INTEGER NOT NULL, n_err INTEGER NOT NULL, n_unpriced INTEGER NOT NULL, n_no_detail INTEGER NOT NULL,
  in_uncached INTEGER NOT NULL, in_cache_read INTEGER NOT NULL, in_cache_write INTEGER NOT NULL,
  out_tokens INTEGER NOT NULL, out_reasoning INTEGER NOT NULL, cost_nano INTEGER NOT NULL,
  ttft_sum_ms INTEGER NOT NULL, ttft_n INTEGER NOT NULL, gen_sum_ms INTEGER NOT NULL, gen_tokens INTEGER NOT NULL,
  PRIMARY KEY (hour, upstream, credential, model, client)) WITHOUT ROWID;

CREATE TABLE health_state (             -- 重启后仍要遵守的冷却
  scope TEXT NOT NULL, key TEXT NOT NULL, until_ms INTEGER NOT NULL,
  disabled INTEGER NOT NULL CHECK (disabled IN (0,1)), rule_id TEXT NOT NULL,
  PRIMARY KEY (scope, key)) WITHOUT ROWID;

-- bodies.db，同样先设 auto_vacuum 和 journal_mode
CREATE TABLE body (
  id INTEGER PRIMARY KEY, request_id INTEGER NOT NULL, kind INTEGER NOT NULL,
  day INTEGER NOT NULL, state INTEGER NOT NULL, raw_len INTEGER NOT NULL,
  data BLOB,                            -- zstd
  UNIQUE (request_id, kind));
CREATE INDEX body_day ON body (day);
```

**已做的验证：** 在 SQLite 3.54.1 上用磁盘文件写入 100,000 条合成数据。平均 249.5 字节/请求，按每天 1,000 次约 91 MB/年。每批 50 条的提交耗时中位数 0.29 ms，p99 为 7.63 ms。按会话、按错误、按时间的查询都走主键或索引。测试用的是 Node 内置驱动和这台 Windows 机器，Rust 与 Linux 上的数字会不同。

上面的语句在初版基础上给 `attempt` 加了两列，修改后重新执行过一遍，建表和写入都通过，体积和耗时没有重测。

**一处修正：** 调研报告建议 ID 用 `毫秒 << 20`。它超出 JavaScript 的安全整数，浏览器会显示错误的 ID。改为 `<< 10` 后每毫秒可容纳 1,024 个，到 2248 年才溢出。

## 13. 价格与成本

- GitHub Actions 每周拉取 LiteLLM 和 models.dev，合并成精简的 `prices.json`，通过 PR 进入仓库。
- LiteLLM 为主，因为只有它同时有 1 小时缓存写、12 小时缓存写、batch 和分层价。models.dev 用来校验。
- 两源差异超过 1%、单次变化超过 50%、缓存读价高于输入价时，该条不自动更新，等人工看。
- 二进制内嵌一份，离线可用。`config.toml` 里的手写价格优先。
- 金额用整数。未知价格显示“未定价”，不显示 0。

## 14. 客户端兼容

| 客户端 | 需要的端点 | 要点 |
|---|---|---|
| Claude Code | `POST /v1/messages`、`/v1/messages/count_tokens`、`GET /v1/models?limit=1000` | `anthropic-beta`、`anthropic-version`、限流头、`retry-after` 原样传递。要显示我们的模型列表，需设 `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY=1`，它默认关闭。发现请求 3 秒超时，不能重定向，ID 必须含 `claude` 或 `anthropic` |
| Codex | `POST /v1/responses`、`/v1/responses/compact`、`GET /v1/models?client_version=…` | 必须以 `response.completed` 结束。两种接法见下 |
| OpenCode、Cline、其他 SDK | `POST /v1/chat/completions`、`GET /v1/models` | 模型列表附上下文长度和价格 |
| Cursor | 同上 | 请求来自 Cursor 服务器，本机地址不可用，需要公网 HTTPS |

Anthropic 官方说明 Claude Code 经网关使用非 Claude 模型不在支持范围内。技术上可行，出问题时官方不负责。

`/v1/models` 按请求特征返回三种形状：

1. 带 `client_version`：Codex 目录。
2. 带 `anthropic-version` 或 User-Agent 以 `claude-cli` 开头：Anthropic 列表。非 Claude 模型显示为 `claude-via-名字`，否则会被 Claude Code 过滤。
3. 其他：OpenAI 列表。

上游不支持 `count_tokens` 时返回 404，让 Claude Code 使用自己的估算。上游不支持 `compact` 时明确报错，不悄悄降级。

**Codex 的两种接法。** Codex 按供应商 ID 给历史会话分组。换了 ID，`codex resume` 就看不到旧会话，会话文件本身还在。

| 接法 | 旧会话 | ChatGPT 登录直通 |
|---|---|---|
| 内置 `openai` 供应商，只设 `openai_base_url`，网关密钥当作 API key | 仍可见 | 不支持 |
| 自定义供应商 `elainahub`，网关密钥放在 `x-elaina-key` | 需切回原供应商才可见 | 支持 |

接入页默认给第一种，选择登录直通时给第二种，并写明影响。自定义供应商的 ID 固定不变，避免再次分组。

**登录直通时的模型列表。**

- Claude Code：凭据只放在自定义头里时，它会跳过模型发现。接入页改为给出 `ANTHROPIC_CUSTOM_MODEL_OPTION` 等模型变量。
- Codex：官方要求把 `/models` 转发给 `chatgpt.com/backend-api/codex`。网关转发该请求，再把自己的别名追加进去。

## 15. 管理 API 与界面

管理 API 前缀 `/admin/api/v1`，与数据面使用不同的密钥。

| 资源 | 操作 |
|---|---|
| `/config` | 读取、校验、按版本号更新、列出备份、回滚 |
| `/secrets` | 新增、替换、删除。只写不读，读取只返回末 4 位 |
| `/requests` | 分页列表、详情（含每次尝试和命中的规则）、SSE 实时流 |
| `/usage` | 按小时、模型、上游、客户端汇总 |
| `/health` | 各候选的冷却状态，手动解除 |
| `/explain` | 输入模型和请求类别，返回会选谁、为什么 |
| `/connect` | 为客户端新建一把密钥，并返回填好密钥的配置片段。完整密钥只在这一次响应里出现 |

界面共五页：概览、上游、模型、请求、接入。中文和英文，深色和浅色，手机可用。

- 概览只有三张图：花费、首 token 时间、缓存命中率。
- 请求页显示路由过程：试了谁、为什么失败、为什么换。
- 用 Svelte 5 静态构建，压缩后不超过 150 KB。参考值是 GoModel 整个控制台压缩包 0.6 MB。
- 编译时关掉 `ui` 特性，网关照常工作。

## 16. 安全

AI 网关是真实攻击目标。CISA 已知利用目录收录了 LiteLLM 的 4 个 CVE，LiteLLM 在 2026 年两次被投毒。

| 威胁 | 做法 |
|---|---|
| 恶意网页访问本机端口 | 所有路由检查 Host 白名单。推理接口拒绝所有带 Origin 的请求。管理接口只接受与 Host 完全同源的 Origin。`Origin: null` 一律拒绝。默认无 CORS。本机访问也要密钥 |
| 误暴露到公网 | 程序默认只监听 `127.0.0.1`。容器内必须监听 `0.0.0.0` 才能映射端口，所以示例一律写 `-p 127.0.0.1:8417:8417` |
| 默认口令 | 没有。首次启动生成随机管理密钥，在终端或容器日志里显示一次，只存哈希。丢失时用 `elainahub admin reset-key` 重置 |
| 客户端密钥泄漏 | 推理密钥永远不能调管理接口 |
| 上游重定向带走密钥 | 不跟随跨源重定向 |
| 上游地址指向内网 | 拨号时检查 IP。云元数据地址永远拒绝，私网地址需要该上游设 `allow_private = true` |
| 日志泄密 | 日志字段用白名单。`Authorization`、`x-api-key`、`Cookie` 永不落盘 |
| 压缩炸弹 | 解压后的字节计入在途预算 |
| 远程执行 | 管理 API 不接受命令、脚本或文件路径 |
| 供应链 | 依赖白名单、版本锁定、更新冷却 7 天、Actions 固定到 commit |

`198.18.0.0/15` 默认放行。Clash 和 mihomo 的 fake-ip 模式会把域名解析到这个网段，拦截它会让使用透明代理的机器全部连不上。上游配置了代理时，DNS 由代理负责，只检查字面 IP。

## 17. 订阅账号

三家官方条款都禁止把订阅登录当通用 API 使用，原文和链接见 [06-perf-sec-ci.md](research/06-perf-sec-ci.md) 第 4 节。OpenAI 的条款写明 “Do not provide general-purpose API access for other tools or unrelated requests”。

| 方式 | 处理 |
|---|---|
| 官方 API 密钥、按密钥出售的编程套餐、本地模型 | 内置支持 |
| Claude Code 带自己的 claude.ai 登录，经网关访问 Anthropic | 内置支持，称为**登录直通** |
| Codex 带自己的 ChatGPT 登录，经网关访问 `chatgpt.com/backend-api/codex` | 内置支持，同样是登录直通。OpenAI 有[专门文档](https://learn.chatgpt.com/docs/enterprise/connect-to-a-gateway#sign-in-with-chatgpt-through-a-gateway)，只允许发往 OpenAI 自家推理 |
| 把订阅拿给其他客户端用 | 核心不做。你可以自己运行 CLIProxyAPI，在 elainahub 里它只是一个普通上游。这样隔离了代码，但不改变违反条款和封号的风险 |

登录直通的规则：

- 上游配置写 `auth = "client"`，表示用客户端自带的凭据。这类上游的地址写死为官方主机，不能改。
- 这类候选只在三个条件同时成立时参与选择：协议相同、来自对应的官方客户端、请求里确实带着登录凭据。
- 客户端凭据只发给这类上游。转移到别的上游时，先删掉 `Authorization`、`x-api-key`、`Cookie`、`ChatGPT-Account-ID` 以及 `anthropic-beta` 里的 OAuth 值，再注入那个上游自己的密钥。
- 上游返回 401 或 403 时原样交给客户端，让它刷新登录。网关不冷却，也不停用。
- 凭据只在内存里经过，不存储、不写日志、不借给别的客户端。
- 网关自己的密钥放在 `x-elaina-key`，转发前删除。

OpenAI 的这份文档放在企业版目录下。个人套餐是否同样适用没有验证。真实登录不能放进 Actions，所以要等 v0.1 发布后，由你在自己的机器上确认。

## 18. 性能目标

这些是目标，由 G1 关口首次验证。参考值来自 onthebench.ai，测试方自己也参赛：Rust 网关附加延迟中位数 81 到 228 µs，空闲内存 7.4 到 35.8 MiB。Go 最好的是 347 µs 和 47.7 MiB。

| 指标 | 不合格线 | 理想值 |
|---|---|---|
| 1 KB 直通附加延迟 p50 | 0.25 ms | 0.15 ms |
| 1 KB 直通附加延迟 p99 | 0.50 ms | 0.30 ms |
| 附加首事件时间 p99 | 0.50 ms | 0.30 ms |
| 1 MiB 请求附加延迟 p50 | 5 ms | 1.5 ms |
| 空闲内存 | 25 MiB | 12 MiB |
| 突发后 60 秒的内存 | 空闲值加 15 MiB | 加 5 MiB |
| Linux x64 二进制 | 20 MB | 12 MB |
| 冷启动到可服务 | 300 ms | 50 ms |

实现手段：Tokio 工作线程默认不超过 2 个；提交后立即释放请求体；流式转发不解析 JSON，只在用量事件上解析；SQLite 缓存 4 MiB，关闭 mmap；发布构建用 thin LTO 和单 codegen unit。内存分配器用系统默认还是 mimalloc，由 G1 实测决定。

## 19. 明确不做

| 不做 | 理由 |
|---|---|
| 多用户、计费、充值、签到 | 单用户项目，这是同类项目复杂度的最大来源 |
| 必须依赖 Postgres 或 Redis | 违背最低资源目标 |
| 语义缓存 | agent 每轮输入都不同。bifrost #7501 自报 66% 的近似问题答错 |
| 上下文压缩 | 三组独立测试没有发现稳定省钱，还可能破坏提示词缓存。想试可在客户端装 rtk |
| 内置 MCP 网关 | 与模型请求不在同一路径。需要时旁挂 agentgateway |
| WASM 或动态库插件 | bifrost 已弃用 WASM。要改行为就改代码，由 Actions 出包 |
| 指纹伪装、MITM | 条款和封号风险 |
| 桌面程序 | 浏览器界面足够 |
| 默认遥测上报 | 不收集任何数据 |
