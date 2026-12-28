# elainahub 架构设计

本文说明系统由哪些部分组成、各部分怎么协作、为什么这样选。落地顺序见 [PLAN.md](../PLAN.md)，每个功能的来源见 [features.md](features.md)，构建流程见 [ci.md](ci.md)，证据见 [research/README.md](research/README.md)。

文中的 Rust 签名是设计草案，还没有编译过。性能数字除非写明“实测”，都是目标。

## 1. 五条设计原则

1. **只做网关。** 程序开一个端口，任何客户端接上就能用里面的模型。它不修改客户端的配置文件，也不管理客户端。
2. **核心小，功能全是模块。** 核心只做转发、选路和记账。其余每个功能独占一个目录，有自己的开关、来源说明和表。
3. **同协议不转换。** 客户端和上游说同一种协议时，网关只替换 `model` 字段，其余字节原样转发。延迟最低，也不会弄坏 thinking 签名和提示词缓存。
4. **请求路径不碰数据库。** 选路、鉴权、额度都读内存。写库在另一个线程，写不动也不影响请求。
5. **判断与 IO 分开。** 选谁、是否重试、是否冷却，都由纯函数和状态机决定。每条规则都能脱离网络测试。

## 2. 比较过的四种形状

| 形状 | 做法 | 结论 |
|---|---|---|
| A. 任意插件链 | 所有功能都是请求和响应中间件，类似 bifrost 和 axonhub | 否决。bifrost 的 `core/bifrost.go` 有 12,783 行，axonhub 每个请求串行走约 30 个中间件。每个分块都要过一遍，顺序靠隐式约定 |
| B. 纯核心加端口 | 路由、协议是无 IO 的库，中间一个薄的转发循环 | 第一版规划的选择。边界清楚，但粘性、计价等功能写进了核心，不能单独拔掉 |
| C. 只做组合 | 直接部署别人的网关，自己只写配置和面板 | 作为退路保留。见第 3 节 |
| D. 小核心加固定钩子 | B 的核心，加八个固定钩子点。每个功能是一个独立 crate，只实现它需要的钩子 | **选用**。功能可以随时插拔，核心不随功能变大 |

D 与 A 的差别有三处。钩子只有八个，位置固定。文本增量不经过任何钩子。每个功能的顺序和它会改写的字段都写在清单里，冲突在 CI 就失败，不靠约定。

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

**功能和底座是两回事。** 上表只说明为什么不整个拿来用。这些项目的好功能都被拆出来，做成我们自己的模块，见 [features.md](features.md)。

## 4. 进程与部署

```mermaid
flowchart LR
    c["Claude Code、Codex、Gemini CLI、<br/>OpenCode、其他 SDK"] -->|"一个端口 8417"| hub["elainahub<br/>单个静态二进制"]
    hub --> api["官方 API、兼容 API、<br/>本地模型"]
    hub -.->|"可选，当作普通上游"| cpa["CLIProxyAPI 等<br/>独立进程"]
    det["外部检测程序<br/>任何语言"] -.->|"只读事实，写回结论"| hub
    hub <--> data[("数据目录<br/>~/.elainahub 或 /data")]
```

数据目录里的文件：

| 文件 | 内容 |
|---|---|
| `config.toml` | 唯一的配置来源，可手改，可用 git 管理 |
| `secrets.enc` | 加密的密钥 |
| `telemetry.db` | 请求日志、用量、往返头、事实、花费。删掉仍能启动 |
| `bodies.db` | 失败请求的正文，由 `ft-bodies` 使用。随时可删 |

不依赖 Postgres、Redis、Node 或 Python。

监听地址默认是 `127.0.0.1`，只有本机能连。要让局域网里的其他设备接入，把 `listen` 改成 `0.0.0.0:8417`，每台设备发一把自己的密钥。没有密钥的请求一律拒绝，不存在匿名访问。

## 5. 模块

### 5.1 目录

```text
crates/      核心，10 个 crate。没有它们网关不能工作
features/    功能模块，每个目录一个 crate。删掉任何一个，其余照常编译
channels/    渠道预设，纯数据，每家一个 TOML 文件
apps/        elainahub，唯一装配点
ui/          网页界面，可整个去掉（已定，还没做：改成 NSH TSX，打包后放在程序旁边，面板是单独的进程）
tools/       mock 上游、压测。不进发布产物
xtask/       依赖检查、功能清单生成、价格合并
```

### 5.2 依赖方向

箭头是**编译期依赖**，从使用者指向被使用者。没有画出的依赖都不允许存在。

```mermaid
flowchart TB
    app["apps/elainahub<br/>唯一装配点，知道所有模块"]
    subgraph feats["features/：互相不认识"]
        direction LR
        fa["agent-*<br/>客户端模式"]
        fc["cred-*<br/>凭据来源"]
        ft["translate-*<br/>协议转换"]
        fp["ft-* 纯逻辑"]
        fs["ft-* 带自己的表"]
    end
    subgraph core["crates/：核心"]
        direction LR
        server["server"]
        admin["admin"]
        relay["relay"]
        route["route"]
        wire["wire"]
        upstream["upstream"]
        config["config"]
        tele["telemetry"]
        store["store<br/>写库引擎"]
    end
    contract["elaina-contract<br/>类型、端口、钩子"]
    respan["respan 转换库<br/>第三方"]

    app --> feats & core
    server --> relay --> wire
    tele & fs --> store
    ft --> respan
    core --> contract
    feats --> contract

    classDef base fill:#dcfce7,stroke:#16a34a,color:#14532d
    classDef root fill:#dbeafe,stroke:#2563eb,color:#1e3a8a
    classDef feat fill:#f3e8ff,stroke:#9333ea,color:#581c87
    classDef ext fill:#f3f4f6,stroke:#6b7280,color:#374151,stroke-dasharray:4 3
    class contract base
    class app root
    class fa,fc,ft,fp,fs feat
    class respan ext
```

| 核心 crate | 唯一职责 | 允许依赖 |
|---|---|---|
| `elaina-contract` | 类型、端口、钩子、脱敏器 `Redactor`。无 IO | `bytes`、`http`、`futures-core`、`async-trait`、`serde`、`serde_json`、`hmac`、`sha2` |
| `elaina-wire` | SSE 分帧、JSON 顶层扫描与拼接、用量提取、错误归一化 | contract |
| `elaina-route` | 选候选、冷却、判定表、故障转移状态机 | contract |
| `elaina-relay` | 转发循环，在固定位置调用钩子 | contract、wire |
| `elaina-upstream` | HTTP 客户端、代理、拨号检查、注入 API 密钥 | contract |
| `elaina-config` | TOML 读写、校验、热重载、密钥加密、渠道预设 | contract |
| `elaina-store` | SQLite 写线程、队列、成批提交、建表版本、清理，以及给功能表用的 `Table` 接口。不含任何业务表 | contract |
| `elaina-telemetry` | 请求、尝试、小时汇总、健康状态四张基础表和查询。在后台依次运行各检测器 | contract、store |
| `elaina-server` | 数据面 HTTP 入口、鉴权、把凭据从请求里拆出来、解析 Gemini 网址 | contract、relay |
| `elaina-admin` | 管理 API、内嵌界面 | contract |

功能模块只能依赖 `elaina-contract`。需要存数据的再加 `elaina-store`。**功能之间不能互相依赖。** 一个功能需要另一个的结果时，只能经过契约里的类型，对方不在就按“没有数据”处理。

### 5.3 改什么，只动哪里

| 你想改 | 只动 | 不受影响 |
|---|---|---|
| 降智的判断方法 | `features/ft-model-check`，或新建一个检测模块，或写一个外部脚本 | 转发、日志、其他检测 |
| 记录哪些头、存多久 | `features/ft-headers` 和它的配置段 | 用量、花费、转发 |
| 新增一家渠道 | `channels/` 里加一个 TOML 文件 | 全部代码 |
| 新增一种 agent | `features/agent-名字` | 其他 agent |
| 换掉协议转换库 | `features/translate-respan` | 同协议直通、路由 |
| 某一处转换细节 | 对应的 `ft-` 模块，例如签名、推理回传 | 其他转换 |
| 会话粘性、场景规则 | `features/ft-affinity`、`ft-scene` | 故障转移 |
| 重试与冷却规则 | `crates/elaina-route` 的判定表 | 所有功能模块 |
| 写库速度 | `crates/elaina-store` | 所有表的定义 |
| 价格算法 | `features/ft-cost` | 用量数据 |
| 界面 | `ui/`（NSH TSX，一份源码出网页和托盘面板，面板是单独的进程） | 网关本身 |
| 编译参数、内存分配器 | 根 `Cargo.toml`、`apps/elainahub/src/alloc.rs` | 全部模块 |

### 5.4 边界怎么保证

- Cargo 不允许引用没有声明的 crate，循环依赖直接编译失败。
- `xtask arch` 读取 `cargo metadata`，与 5.2 的规则**双向**比对。多一条依赖会失败，文档里写了却不存在的也会失败。做法来自 codex-proxy-rs 的 `tests/architecture.rs`。
- 夜间 CI 把每个功能单独去掉编译一次，再把功能全部去掉编译一次。
- 单文件超过 800 行告警，超过 1,500 行失败。测试和生成文件除外。
- 第三方转换库的类型不得出现在 `translate-respan` 的公开签名里。

## 6. 功能模块怎么插拔

### 6.1 三种插拔方式

| 方式 | 怎么做 | 什么时候生效 | 代价 |
|---|---|---|---|
| 开关 | `config.toml` 里 `[feature.名字] enabled = false`，或界面上点一下 | 下一个请求 | 关掉后每个钩子点只剩一次空列表判断。很小，但不是零 |
| 编译裁剪 | 去掉对应的 Cargo 特性，由 Actions 出包 | 新版本 | 代码不存在，代价为零 |
| 外部程序 | 任何语言写的程序，用检测密钥读事实，再写回结论 | 随时 | 不在请求路径上 |

不做动态库和 WASM。Rust 没有稳定的动态库接口，WASM 逐块跨边界太贵。按第三方数据估算，1,000 个分块约 22 ms。codex-proxy-rs 走子进程插件，要维护九版通信协议和一张 55 行的兼容表。

### 6.2 八个钩子

| # | 钩子 | 时机 | 能做什么 | 每请求调用次数 |
|---|---|---|---|---|
| 1 | `inbound` | 扫描完请求，选路之前 | 改模型名、拒绝请求 | 1 |
| 2 | `rank` | 选候选之前 | 给出首选和回避对象 | 1 |
| 3 | `outbound` | 每次发往上游之前 | 返回字节补丁和头的增删 | 每次尝试 |
| 4 | `head` | 收到上游响应头 | 只读 | 每次尝试 |
| 5 | `event` | 流里的元数据和结束事件。非流式响应解析后也触发 | 只读 | 每次尝试几次 |
| 6 | `convert` | 转换路径上，每个内容块的开始、工具参数增量、结束 | 改写这个块 | 仅转换时 |
| 7 | `attempt_end` | 每次尝试结束，还没提交时。成功的也算 | 改判结果，例如空回复算失败 | 每次尝试 |
| 8 | `done` | 请求结束，客户端已收完 | 附加要存的数据 | 1 |

**文本和推理的增量不经过任何钩子。** 只有核心本来就要解析的事件才会分发，所以开多少功能都不会让流变慢。`convert` 会看到工具参数的增量，但它只存在于转换路径，直通时不调用。

有些功能不是钩子，而是一整块能力，例如一种客户端、一个凭据来源、一个检测器。所以功能交出的是一组**零件**，钩子只是其中一种：

```rust
pub trait Feature: Send + Sync {
    /// 内嵌的 feature.toml。装配点和 xtask 读的是同一个文件。
    fn manifest(&self) -> &'static str;
    /// 生成配置快照时调用。关闭的功能也会校验配置，但它的零件不进快照。
    /// 状态留在 self 里，所以重载配置不会清空粘性表这类数据。
    fn configure(&self, cfg: &serde_json::Value) -> Result<Parts, FeatureError>;
}

#[derive(Default)]
pub struct Parts {
    pub hooks: Hooks,                                       // 八个可选的钩子
    pub agent: Option<Arc<dyn AgentProfile>>,               // agent-*
    pub credential: Option<Arc<dyn CredentialSource>>,      // cred-*
    pub translator: Option<Arc<dyn Translator>>,            // translate-*，同时只能启用一个
    pub detector: Option<Arc<dyn Detector>>,                // ft-model-check 等
    pub facts: Option<Arc<dyn FactSource>>,                 // ft-facts
    pub findings: Option<Arc<dyn FindingSink>>,             // ft-facts
    pub view: Option<Arc<dyn FeatureView>>,                 // 把自己的数据交给管理 API
}

#[derive(Default)]
pub struct Hooks {
    pub inbound: Option<Arc<dyn InboundHook>>,
    pub rank: Option<Arc<dyn RankHook>>,
    pub outbound: Option<Arc<dyn OutboundHook>>,
    pub head: Option<Arc<dyn HeadHook>>,
    pub event: Option<Arc<dyn EventHook>>,
    pub convert: Option<Arc<dyn ConvertHook>>,
    pub attempt_end: Option<Arc<dyn AttemptEndHook>>,
    pub done: Option<Arc<dyn DoneHook>>,
}

pub trait InboundHook: Send + Sync {
    fn inbound(&self, ctx: &RequestCtx, out: &mut InboundEdit) -> Result<(), Reject>;   // 只能改模型名
}
pub trait RankHook: Send + Sync {
    fn rank(&self, ctx: &RequestCtx, hint: &mut RankHint);      // 首选一个，回避若干
}
pub trait OutboundHook: Send + Sync {
    /// 正文仍是客户端的协议。直通和转换都会经过这里。
    fn before(&self, ctx: &AttemptCtx, body: &Bytes, slot: &mut Slot, out: &mut Patches) -> Result<(), HookError> { Ok(()) }
    /// 只在转换路径上调用，正文已是上游的协议。
    fn after(&self, ctx: &AttemptCtx, original: &Bytes, body: &Bytes, slot: &mut Slot, out: &mut Patches) -> Result<(), HookError> { Ok(()) }
}
pub trait HeadHook: Send + Sync {
    fn head(&self, ctx: &AttemptCtx, sent: &SentFacts, status: u16, h: &http::HeaderMap, slot: &mut Slot);
}
pub trait EventHook: Send + Sync {
    fn event(&self, ctx: &AttemptCtx, ev: &MetaEvent, slot: &mut Slot);   // MetaEvent 里没有文本
}
pub trait ConvertHook: Send + Sync {
    fn block(&self, ctx: &AttemptCtx, ev: &mut BlockEvent, slot: &mut Slot) -> Result<(), HookError>;
}
pub trait AttemptEndHook: Send + Sync {
    /// 返回 Some 表示改判。连接都没建立的失败也会调用，这时 sent 为 None。
    fn end(&self, ctx: &AttemptCtx, sent: Option<&SentFacts>, out: &AttemptOutcome, slot: &mut Slot) -> Option<AttemptOutcome>;
}
pub trait DoneHook: Send + Sync {
    /// slots 是本功能在每次尝试里留下的东西，按尝试顺序排列。
    fn done(&self, ctx: &RequestCtx, end: &RequestEnd, slots: &mut [Slot], rec: &mut RequestRecord);
}
```

**钩子拿得到的数据。** 每个功能需要什么，都逐个对过：

```rust
/// 一次请求期间不变。
pub struct RequestCtx<'a> { pub inbound: &'a Inbound, pub scan: &'a BodyScan, pub redact: &'a Redactor }

pub struct AttemptCtx<'a> {
    pub req: &'a RequestCtx<'a>,
    pub seq: u8,                    // 从 1 开始
    pub candidate: &'a Candidate,
    pub channel: &'a ChannelInfo,   // 渠道编号、厂商、怪癖。签名还给原厂、回传推理都靠它
    pub converted: bool,
}
/// 真正发出去的东西。由 upstream 在发送后交回，失败的尝试也有。
pub struct SentFacts {
    pub model: UpstreamModel, pub effort: Option<Str>, pub tier: Option<Str>, pub top_p: Option<f64>,
    pub body_bytes: u64,
    pub headers: SentHeaders,       // 不透明，只有 Redactor 能打开
}
/// 放中间结果的地方，每个功能每次尝试一格，由 relay 保管。
/// 功能不需要全局表，请求取消时跟着一起释放。
#[derive(Default)]
pub struct Slot(Option<Box<dyn Any + Send>>);

/// 转换路径上的一个块。推理块不论有没有签名都会触发。
pub enum BlockEvent<'a> {
    Start { kind: &'a mut BlockKind, name: &'a mut Str },          // 普通函数可以在这里改成自定义工具
    ToolArgs { json: &'a mut Bytes },
    End {
        signature: &'a mut Option<Str>,         // ft-signature 改它
        carry: &'a mut Option<Bytes>,           // 没有签名的推理，由 ft-reasoning-carry 封装在这里
        reasoning: Option<&'a str>,             // 推理全文只在转换路径上攒，至多 1 MiB
    },
}
pub struct RequestEnd {
    pub outcome: Outcome,
    pub winner: Option<(u8, Candidate)>,        // 第几次尝试成功、是哪个上游和密钥。粘性靠它
    pub client_headers: http::HeaderMap,        // 发给客户端的头
}

/// rank 钩子的输出。
pub struct RankHint { pub prefer: Option<Target>, pub avoid: Vec<Target> }
pub struct Target { pub upstream: UpstreamId, pub credential: Option<CredentialId> }   // None 表示整个上游

/// 只读，没有文本。核心从响应头以外的地方读到什么，就发什么。
pub enum MetaEvent<'a> {
    Headers(&'a http::HeaderMap),               // 流内带的头
    Reported { model: Option<&'a str>, effort: Option<&'a str>, tier: Option<&'a str>, top_p: Option<f64>, fingerprint: Option<&'a str> },
    Safety(&'a str),
    Fallback { by: &'a str },                   // Claude 声明的服务端回退
    Finish { reason: &'a str },
    Usage(&'a Usage),
}

/// done 到落库的唯一通道。
pub struct RequestRecord {
    pub base: RequestRow,                       // 对应 request 表
    pub attempts: Vec<AttemptRecord>,           // 对应 attempt 表
    pub enabled: Arc<FeatureSet>,
    pub redact: Arc<Redactor>,                  // 写线程给正文脱敏用
    attachments: Vec<Attachment>,               // 只能用 attach() 加
}
impl RequestRecord {
    /// class 决定队列满时先丢谁：Body、Headers、Detail。bytes 计入队列预算。
    pub fn attach<T: Any + Send>(&mut self, feature: FeatureId, class: DropClass, bytes: usize, data: T);
    pub fn attached<T: Any>(&self, feature: FeatureId) -> Option<&T>;
}
pub struct AttemptRecord {
    pub seq: u8, pub candidate: Candidate, pub why: Why, pub status: Option<u16>, pub rule_id: Option<RuleId>,
    pub duration_ms: u32, pub ttft_ms: Option<u32>, pub usage: Option<Usage>,
    pub losses: Vec<Loss>,                      // 转换库报出来的丢失，ft-loss-report 读它
}
/// 小时汇总的增量。
pub struct UsageDelta {
    pub hour: i64, pub upstream: UpstreamId, pub credential: CredentialId, pub model: ModelName, pub client: ClientId,
    pub n: u32, pub n_err: u32, pub usage: Usage,
    pub detail_lost: bool,                      // 明细被丢时，花费只能估算
}
```

`BodyScan` 只含顶层键的字节区间，外加三个按需取用的值：`metadata.user_id`、`prompt_cache_key`、首条用户消息的前 4 KiB。

**带表的功能** 另外导出一个 `Table`，由写线程按清单顺序调用。接口在 `elaina-store`，因为契约里不应出现 SQLite：

```rust
pub trait Table: Send {
    fn database(&self) -> Database { Database::Telemetry }       // ft-bodies 返回 Bodies
    fn migrate(&self, tx: &Tx, from: u32) -> Result<u32, StoreError>;
    fn write(&mut self, tx: &Tx, r: &RequestRecord) -> Result<(), StoreError>;
    /// 小时汇总。队列满、明细被丢弃时也会调用，所以花费不会漏。
    fn fold(&mut self, tx: &Tx, d: &UsageDelta) -> Result<(), StoreError> { Ok(()) }
    fn prune(&self, tx: &Tx, now_ms: i64) -> Result<u64, StoreError>;
}
```

功能自己要读库，或者要在请求之外写库（例如外部程序交来的结论），用 `StoreHandle`。装配点在创建功能时把它交进去：

```rust
pub struct StoreHandle { /* 由 elaina-store 提供 */ }
impl StoreHandle {
    /// 只读连接，与写线程互不阻塞。
    pub async fn read<T>(&self, f: impl FnOnce(&ReadConn) -> Result<T, StoreError> + Send) -> Result<T, StoreError>;
    /// 交给唯一的写线程，在一个事务里执行。只供后台使用，钩子里不许调用。
    pub async fn write<T>(&self, f: impl FnOnce(&Tx) -> Result<T, StoreError> + Send) -> Result<T, StoreError>;
}
```

`RequestRecord` 带着当时启用了哪些功能。功能关掉后，它的 `write` 和 `fold` 不再被调用，`prune` 照常，旧数据到期仍会清掉。

装配点为每个功能写一行注册，交入 `StoreHandle`（需要时），拿回 `Feature` 和可选的 `Table`。

### 6.3 每个功能的清单文件

```toml
# features/ft-headers/feature.toml
id = "ft-headers"
summary = "记录往返四个方向的头"
group = "降智"
release = "v0.1"
default = true
order = 100                           # 同一个钩子里的先后，不允许重复
why = "稳定部分只存一次，会变的部分单独存"  # 好在哪里，进 features.md
hooks = ["inbound", "head", "event", "attempt_end", "done"]
parts = ["view"]                      # 钩子以外还提供什么
writes = []                           # 会改写哪些字段。两个功能写同一字段，CI 失败
cost = "每个头分档一次，敏感头算一次 HMAC"
without = "用量和事实照常"            # 关掉后还剩什么
on_panic = "disable"                  # 或 fail_request，用于安全相关的功能
tables = ["ft_headers_set", "ft_headers"]

[[source]]
repo = "ENTERPILOT/GoModel"
commit = "51e11f61467fef933a47bf82334d39f0db1697ae"
path = "internal/requestlog/entry_capture.go:54-72"
license = "MIT"
mode = "port"                         # port 移植，reimplement 重写，idea 思路，depend 依赖，spec 按官方文档
```

`xtask features` 读取全部清单，生成 [features.md](features.md) 里的功能表和 `THIRD_PARTY_NOTICES.md`。第二版的模块还没有代码，清单先集中写在 `features/planned.toml`。表格以外的章节手写，生成时不动。文档与代码不一致时 CI 失败。来源是 LGPL、AGPL、GPL 或没有许可证的，`mode` 不允许写 `port`。

### 6.4 规则

- **出错只伤自己。** 每次钩子调用都包一层 `catch_unwind`。`disable` 类功能 panic 后停用，计数并在界面显示，请求继续。`fail_request` 类功能出错则本次请求失败，因为跳过它会泄漏凭据或发错签名。逐个隔离钩子 panic 的做法来自 respan `lifecycle.rs:90-94`，停用出错的功能是我们自己加的。
- **补丁重叠算错误。** 两个补丁改到同一段字节时返回 R01，并写明是哪两个功能。CI 的 `writes` 检查应当提前拦住它。
- **每个功能自带表。** 表名以功能名开头，有自己的结构版本号。停用后数据保留，`elainahub feature purge 名字` 才删除。
- **配置错误不生效。** 某个功能的配置无效时，整个新快照被拒绝，旧的继续用。关闭的功能也校验。
- **正在进行的请求不受影响。** 它拿着旧快照直到结束。

### 6.5 不能关的部分

这些是正确性和安全的底线，做成开关只会得到错误的结果：头和日志的脱敏、凭据隔离、代理失败不走直连、并行工具调用排队、截断检测、推理内容立即转发、结束事件后短等用量。

## 7. 核心类型

这里只写会影响模块分工的类型。编号、错误、分页这类名字自明的小类型在 PR 04 定义。

```rust
pub enum Protocol { Messages, Responses, Chat, Gemini }
pub enum Operation { Generate, CountTokens, Compact }
pub enum RequestClass { Main, Subagent, Workflow, Compaction, Auxiliary, Unknown }

pub struct Inbound {
    pub id: RequestId,              // max(上次 + 1, unix_ms << 10)，小于 2^53，时钟回拨也不重复
    pub protocol: Protocol,
    pub op: Operation,
    pub client: ClientId,
    pub agent: AgentId,              // 哪种客户端，由 agent 模块认出
    pub class: RequestClass,
    pub session: Option<SessionKey>,
    pub model: ModelName,
    pub stream: bool,
    pub uri: http::Uri,             // 已删掉凭据参数。其余查询参数直通时原样转发
    pub headers: http::HeaderMap,   // 已经不含任何凭据
    pub removed: Vec<(HeaderName, u32)>, // 被拆走的凭据头，只有名字和长度，供 ft-headers 记录
    pub body: bytes::Bytes,         // 克隆只加引用计数
}

/// 编译配置时算好。登录直通的那一种，状态机返回时填入本次请求的凭据哈希。
pub struct Candidate {
    pub upstream: UpstreamId,
    pub endpoint: EndpointId,       // 上游加协议地址
    pub protocol: Protocol,
    pub model: UpstreamModel,
    pub credential: CredentialRef,
    pub weight: u32,
}
/// 版本随密钥内容变化。换了新密钥，旧冷却自动失效。
pub enum CredentialRef {
    Stored(CredentialId, SecretVersion),
    ClientOwned(CredentialHash),    // 登录直通。凭据的 HMAC，各账号的冷却互不影响
}

/// 上游的结果先变成这个类型，再交给判定函数。
pub enum AttemptOutcome {
    Success { usage: Usage, has_content: bool },
    EmptyRejected { usage: Usage },  // ft-empty-guard 把空回复改判成失败
    Rejected { status: u16, kind: ErrorKind, limits: RateLimits, raw: Bytes }, // kind 由 wire 归一化得出。raw 是错误正文，至多 64 KiB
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

**凭据在入口就拆走。** server 收到请求后，先把所有密钥档的头和网址里的凭据参数移进 `ClientCredentials`。它**不在** `Inbound` 里，只作为单独的参数交给 `Authenticator` 和 `CredentialSource`，钩子的上下文里没有它。`headers` 里从此没有凭据，任何转发和记录都从它出发，所以忘记删除也不会泄漏。

`Redactor` 是唯一能把头和错误文本变成可存内容的东西，每个请求一个，规则见第 13 节。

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

## 8. 端口

端口只为真实的边界而设，不为假想的扩展预留。`RouteQuery` 含模型、协议、操作、客户端权限、`RankHint`，以及各登录直通上游的凭据哈希。

```rust
// 路由。RouteQuery 里带着 rank 钩子给出的首选和回避，路由不知道它们来自哪个功能
pub trait Router: Send + Sync {
    fn begin(&self, q: RouteQuery, now: Now) -> Result<Box<dyn Failover>, RouteError>;
}
/// 一次请求的故障转移状态机。不做 IO，不读时钟。
pub trait Failover: Send {
    fn step(&mut self, last: Option<AttemptOutcome>, now: Now) -> Step;
    /// 提交时调用。之后不论什么结果，step 只返回 Done 或 Fail。
    fn committed(&mut self);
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
    /// 请求里带路径，因为 Gemini 的模型名和流式开关在网址里。
    /// 响应和错误都带 SentHeaders，即注入凭据之后真正发出的头。
    async fn send(&self, c: &Candidate, req: OutboundRequest) -> Result<UpstreamResponse, SendError>;
}

// 协议转换
pub trait Translator: Send + Sync {             // features/translate-respan 实现
    fn request(&self, r: Route2, body: Bytes, caps: &ModelCaps) -> Result<Translated, TranslateError>;
    fn response(&self, r: Route2, body: Bytes, ctx: &RequestCtx, hook: BlockFn) -> Result<Translated, TranslateError>;
    fn stream(&self, r: Route2, ctx: RequestCtx) -> Box<dyn StreamTranslator>;
}
pub trait StreamTranslator: Send {
    fn push(&mut self, frame: Bytes, hook: BlockFn, out: &mut Vec<Bytes>) -> Result<(), TranslateError>;
    fn end(&mut self, end: StreamEnd, hook: BlockFn, out: &mut Vec<Bytes>);
    fn take_losses(&mut self) -> Vec<Loss> { vec![] }           // 转换库报得出来的丢失
}
pub struct Translated { pub body: Bytes, pub losses: Vec<Loss> }
/// 在解码之后、编码之前，对每个块调用一次。relay 用它依次执行各功能的 convert 钩子。
pub type BlockFn<'a> = &'a mut dyn FnMut(BlockEvent<'_>) -> Result<(), HookError>;

// 记录
pub trait Recorder: Send + Sync {
    fn try_record(&self, r: RequestRecord) -> Accepted;   // 不得阻塞。满了就降级，并返回降到哪一级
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
/// 由 config 实现，因为只有它知道全部密钥。配置里的所有密钥预先编成一个匹配器，
/// 随快照共享；每个请求再加上客户端自己带来的凭据。
pub trait RedactorFactory: Send + Sync {
    fn for_request(&self, creds: &ClientCredentials) -> Arc<Redactor>;
}
/// 交给 server 和 admin。只回答“是谁”，不返回密钥。
pub trait Authenticator: Send + Sync {
    fn identify(&self, presented: &ClientCredentials) -> Option<Principal>;
}
pub enum Principal { Client(ClientId), Admin, Detector(ClientId) }
```

几件容易没人负责的事，归属如下：

- 各协议的错误正文、流内错误事件和保活由 `elaina-wire` 编码，直通和转换共用。
- 请求体扫描由 `elaina-relay` 执行，场景规则在 `ft-scene`。server 只负责鉴权、拆凭据和 HTTP。
- Gemini 的网址由 server 解析成 `Inbound`，由 `elaina-wire` 改写。去掉任何 agent 模块，四种协议的入口都还在。
- 结束事件到达后，客户端立即收到，relay 再读上游至多 1 秒（`tail_wait_ms`），接住晚到的用量，然后才调用 `done`。做法来自 axonhub。
- R41 的“剥离加密推理内容”由 `elaina-wire` 实现。
- `ModelCaps`（上下文长度、最大输出、是否支持工具等）来自模型目录 `assets/models.json`，`config.toml` 可以覆盖。目录归核心，去掉 `ft-cost` 不影响它。

`Route2` 是一对协议：客户端说的和上游说的。用量总是在转换**之前**按上游协议提取，这样转换库算错也不影响账目。

再加几个给功能模块用的端口：

```rust
/// 一种客户端的全部差异。每个 agent 模块实现一个。
pub trait AgentProfile: Send + Sync {
    fn matches(&self, h: &http::HeaderMap, uri: &http::Uri) -> bool;
    fn identity(&self, h: &http::HeaderMap, uri: &http::Uri, scan: &BodyScan) -> Identity;  // 会话、类别、任务类型
    /// 模型列表的形状。登录直通时 relay 先向官方取一份，作为 upstream 传入，这里只管合并。
    fn models(&self, list: &[ModelInfo], upstream: Option<&Bytes>) -> Bytes;
    fn keepalive(&self) -> Option<Bytes>;                        // 转换流的保活内容，None 表示不发
}
/// 凭据从哪来。API 密钥由 upstream 内置，其他来源是模块。
#[async_trait]
pub trait CredentialSource: Send + Sync {
    fn kind(&self) -> &'static str;                              // 对应配置里的 auth
    /// 能用就返回凭据的哈希。relay 在选路之前调用，把结果放进 RouteQuery。
    fn eligible(&self, ctx: &RequestCtx, creds: &ClientCredentials, u: &UpstreamId) -> Option<CredentialHash>;
    async fn apply(&self, ctx: &RequestCtx, creds: &ClientCredentials, c: &Candidate, h: &mut http::HeaderMap) -> Result<(), CredentialError>;
}
/// 事实由 ft-facts 保存，检测器分页读取。
pub trait FactSource: Send + Sync {
    fn facts(&self, after: FactPos, limit: u32) -> Result<FactPage, QueryError>;   // 附带丢失计数
}
pub trait FindingSink: Send + Sync {
    fn put(&self, f: Vec<Finding>) -> Result<(), QueryError>;                      // 外部程序用。dedup_key 相同则更新
    fn load(&self, det: DetectorId) -> Result<(FactPos, Vec<u8>), QueryError>;     // 检测器上次的游标和状态
    /// 结论、状态和游标在同一个事务里写，中途崩溃不会重复也不会漏。
    fn checkpoint(&self, det: DetectorId, pos: FactPos, state: &[u8], f: Vec<Finding>) -> Result<(), QueryError>;
}
/// 功能把自己存的数据交给管理 API。admin 按功能编号合并，不认识内容。
pub trait FeatureView: Send + Sync {
    fn details(&self, ids: &[RequestId]) -> Result<Vec<Option<Value>>, QueryError>;
    fn summary(&self, f: &UsageFilter) -> Result<Option<Value>, QueryError>;
}
/// 给功能页用。由装配点实现，出错次数来自 relay。
pub trait FeatureRegistry: Send + Sync {
    fn list(&self) -> Vec<FeatureStatus>;       // 编号、是否启用、是否因 panic 停用、出错次数、来源
}
/// 检测器。无 IO，不读时钟，看不到请求正文。
pub trait Detector: Send + Sync {
    fn id(&self) -> (&'static str, u32);                         // 名字和版本
    fn needs(&self) -> &'static [&'static str] { &[] }           // 还要哪些功能的数据，例如 ["ft-headers"]
    /// state 由核心保存。重启后接着算，不用从头重放。
    fn scan(&self, rows: &[FactRow], state: &mut Vec<u8>) -> Vec<Finding>;
}
/// AttemptFacts 是 ft_facts 的一行，加上从 attempt 表连接得到的 upstream 和 credential。
pub struct FactRow { pub facts: AttemptFacts, pub extra: BTreeMap<&'static str, Value> }
```

检测循环在 `elaina-telemetry` 里：依次读一页事实，按 `needs` 从对应功能的 `FeatureView` 取附加数据，调用 `scan`，再用 `checkpoint` 写回。这个循环在后台，不占请求时间。

## 9. 一次请求怎么走

紫色是钩子。关掉对应功能，这一步就不存在。

```mermaid
flowchart TB
    a["接收请求<br/>先拆走全部凭据"] --> b{"Host、Origin、<br/>密钥都合格？"}
    b -->|否| rej["拒绝"]
    b -->|是| c["申请内存预算，读入请求体"]
    c --> d["扫描一次：模型、是否流式"]
    d --> e["认出 agent、会话、类别"]
    e --> h1[/"钩子 inbound<br/>场景规则、记录客户端头"/]
    h1 --> h2[/"钩子 rank<br/>会话粘性、额度回避"/]
    h2 --> f{"状态机 step<br/>下一步？"}
    f -->|尝试候选| h3[/"钩子 outbound.before<br/>签名清洗、turn-state 隔离"/]
    f -->|等短冷却| w["等待至多 5 秒"] --> f
    f -->|无可用候选<br/>或不该重试| err["返回错误"]
    f -->|"成功：非流式，<br/>或没有内容"| m
    h3 --> g{"与上游<br/>同协议？"}
    g -->|是| h["只替换 model，其余字节不动"]
    g -->|否| i["协议转换"] --> h4[/"钩子 outbound.after<br/>推理回传、缓存断点"/]
    h & h4 --> j["注入该上游的凭据，发送"]
    j --> h6[/"钩子 head、event<br/>记录收发的头和事实"/]
    h6 --> k{"提交前<br/>就结束了？"}
    k -->|"是，成功失败都算"| h7[/"钩子 attempt_end<br/>空回复改判"/] --> f
    k -->|"否，出现了内容"| m["提交：释放请求体<br/>从此不再换上游"]
    m --> n["逐帧转发，旁路读用量"]
    n --> h8[/"钩子 done<br/>附加头、事实、正文"/]
    err --> h8
    h8 --> o["入队，不阻塞"]
    o -.-> db["写线程成批落盘"]

    classDef commit fill:#dcfce7,stroke:#16a34a,color:#14532d
    classDef bad fill:#fee2e2,stroke:#dc2626,color:#7f1d1d
    classDef hook fill:#f3e8ff,stroke:#9333ea,color:#581c87
    classDef off fill:#f3f4f6,stroke:#6b7280,color:#374151,stroke-dasharray:4 3
    class m commit
    class rej,err bad
    class h1,h2,h3,h4,h6,h7,h8 hook
    class db off
```

### 9.1 请求体零拷贝替换

扫描器只找顶层键的字节区间，不建 JSON 树。替换 `model` 时，发出的正文由三段组成：前缀切片、新值、后缀切片。前后缀共享原缓冲区，额外内存是 O(1)。模型名不变时直接发送原缓冲区。

**一个例外。** 正文里带有我们自己的签名标记时，要先清洗再发。平时这只是一次字节搜索。见第 12 节的 `ft-signature`。

Gemini 的模型名、是否流式和操作都在网址里，正文没有 `model`。这时替换的是网址，正文一个字节都不动。

顶层 `model` 重复出现时返回 400。这能避免网关和上游对同一请求理解不一致。

复杂度：时间 O(正文长度)，额外空间 O(1)。候选选择时间 O(候选数)，不查数据库。

### 9.2 提交点

网关先扣住 `message_start`、`response.created`、空 role chunk 这类前导事件，因为提前发出去就不能再换上游。满足任一条件就提交：

- 出现第一个内容事件，包括文本、thinking 和工具参数增量，或者不认识的事件。
- 前导达到 64 个事件或 256 KiB。

**没有内容就正常结束时，不自动提交。** 先调用 `attempt_end`。没有功能改判，就把这次空回复原样交给客户端。`ft-empty-guard` 改判成 `EmptyRejected`，状态机就换下一个候选。relay 留着最近一次空回复，它只有前导，很小。候选都用完时，有空回复就交付空回复，不把它变成错误。

**非流式响应** 收完整个正文后走同一条路：先 `attempt_end`，再由状态机决定交付还是换候选。

**预算用完时。** 提交前总预算是 240 秒，小于 Claude Code 经网关时的 300 秒空闲超时。到点时如果当前尝试已收到前导且连接还活着，就直接提交，不杀掉一个正在思考的请求。否则返回错误。

**提交前不向客户端发任何字节。** 这样所有失败都能带着真实状态码和限流头返回。Claude Code 要靠原始的 400 和 401 自行恢复，提前发 200 会破坏它。

**提交后的保活只用于转换流。** 直通时上游的字节全部原样转发，上游真的沉默 180 秒就会被流空闲超时结束，早于客户端的 300 秒，不需要保活。转换流不同：上游可能一直在发 ping 或无法转换的事件，客户端却什么也收不到。所以转换流连续 30 秒没有输出、而上游仍在活动时，网关补发一个：

| 客户端协议 | 保活内容 |
|---|---|
| Messages | `event: ping`，协议允许它出现任意次 |
| Responses、Chat、Gemini | SSE 注释行 `: keepalive` |

Codex 是否接受注释行还没有验证，由 PR 03 用真实客户端测试。不接受就对它关闭保活。

提交后永不换上游。流中断时发送该协议的原生错误事件，绝不补一个假的 `message_stop` 或 `[DONE]`。

### 9.3 压缩

- 发往上游固定写 `Accept-Encoding: identity`，不转发客户端的值。上游若返回压缩流，网关就读不到用量、模型名和内容事件。aisix 出于同样的原因也这样做。
- 上游仍然压缩时，原样转发给客户端，收到响应头就提交，用量记为 `missing` 并计数。
- 客户端发来压缩的请求体时，解压后再转发，删掉 `content-encoding` 并重算长度。

### 9.4 并发与内存上限

| 限制 | 默认 | 超出时 |
|---|---|---|
| 单个请求体 | 64 MiB | 413 |
| 全进程在途请求体 | 128 MiB。写了长度的一开始就占满，没写的收多少占多少。提交、出错、取消都归还 | 429，带 `Retry-After: 1` |
| 单个 SSE 帧 | 16 MiB | 视为上游错误 |
| 记录队列 | 2,048 条且 8 MiB，四分之一留给失败记录 | 先丢正文，再丢头，再丢明细，用量永远并入内存汇总。每种都计数 |

Go 和 Rust 的网关都出过请求体堆积导致的内存事故（CLIProxyAPI #7946，agentgateway #3184），所以总量上限是必需的。

## 10. 路由与故障转移

### 10.1 模型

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

“结果未知”全程只允许重放一次。复用连接断开（R11）时，在**同一个候选**上换一条新连接重放，因为多数情况只是连接池里的旧连接过期了。其余的结果未知按换端点处理。只配了一家上游时，这条区别决定了对话会不会中断。

登录直通的候选按凭据的 HMAC 区分账号。A 账号额度用尽，不影响用 B 账号的客户端。

### 10.2 选择顺序

1. 最高的可用层。
2. 去掉功能模块要求**回避**的候选。只有同一层还剩别的可用候选时才去掉，否则照用，不下沉到下一层。`ft-quota-window` 用它。
3. 功能模块给出的**首选**，如果它还在。`ft-affinity` 用它实现会话粘性。
4. 平滑加权轮询。

回避优先于首选。主力只有一把密钥时，额度快用完也继续用它，直到真的用尽，不浪费剩余额度。

“可用”指上述四个范围都不在冷却中。“密钥加模型”里带上操作，是因为 `count_tokens` 的限流与生成互相独立，不能让它拖累主对话。全部冷却时再试一轮，但只越过猜测出来的冷却，不越过上游明确给出的重置时间。

`count_tokens` 和 `compact` 只选同协议候选，不做转换。

首选只影响第一次选谁，不影响是否重试。这条规则直接对应 new-api #4541 和 CLIProxyAPI #8943 的缺陷。

### 10.3 会话标识与粘性（`ft-affinity`）

会话标识由 agent 模块给出，依次取：

1. Claude Code 的 `x-claude-code-session-id` 加 `x-claude-code-agent-id`，或 Codex 的会话头。
2. 正文里的 `prompt_cache_key`，或 `metadata.user_id` 中的会话 ID。
3. system 前 4 KiB 加首条用户消息前 4 KiB 的哈希。

绑定表的键包含公开模型名，保留 1 小时，最多 10,000 条，请求成功后才写入。

### 10.4 场景路由（`ft-scene`）

请求类别由主程序认出，`ft-scene` 只负责“类别到模型”的映射。

Claude Code 在设置 `CLAUDE_CODE_GATEWAY_HINT_HEADERS=1` 后，会用 `x-claude-code-request-class` 标明请求类别：`main`、`subagent`、`workflow`、`compaction`、`auxiliary`。我们按它路由。没有这个头时，压缩看正文的开头句子，再用 agent ID 判断是否子代理，再没有就走默认。

客户端密钥的模型权限按**改写之前**的名字判断。场景规则是你自己写的，不算越权。请求了没有配置的模型时，返回该协议的 404。

### 10.5 错误判定表

规则是数据，不是散落的 `if`。自上而下，先命中先生效。命中的编号写进请求日志，误判时能直接定位到一行。

下表的“密钥加模型”都含操作。

| 编号 | 条件 | 惩罚范围 | 下一步 | 冷却：基数 / 上限 / 阈值 |
|---|---|---|---|---|
| R00 | 客户端取消 | 无 | 停止 | 无 |
| R01 | 网关本地错误 | 无 | 停止 | 永不惩罚上游 |
| R02 | 登录直通候选返回 401 或 403 | 无 | 停止，原样返回 | 无。让客户端自己刷新登录 |
| R14 | 请求无法转成该候选的协议 | 无 | 换候选 | 无 |
| R15 | 提交后断流、没有结束标记就关了流，或提交后流空闲超时 | 路由 | 停止 | 10 s / 5 min / 3 |
| R10 | DNS、拒连、TLS 失败，请求未发出 | 端点 | 换端点 | 10 s / 5 min / 3 |
| R11 | 复用连接断开，零响应字节 | 无 | 结果未知，同候选换新连接 | 无 |
| R12 | 首事件超时（只用于流式） | 路由 | 结果未知 | 30 s / 5 min / 2 |
| R13 | 只收到前导就断流 | 路由 | 结果未知 | 10 s / 5 min / 3 |
| R16 | 其余“已发出但没有可用结果”：新连接断开、前导后一直沉默、非流式正文中断或超时 | 路由 | 结果未知 | 10 s / 5 min / 3 |
| R20 | 5 小时或 7 天窗口用尽，看响应头；400、402、429 时再看错误正文里的恢复时间 | 密钥，或密钥加模型 | 换候选 | 按上游重置时间 |
| R21 | 余额不足，有账单证据 | 密钥 | 换候选 | 30 min / 6 h / 1，并提醒 |
| R22 | 其他 429 | 密钥加模型 | 换候选 | 有重置头就用，否则 10 s / 30 min / 1 |
| R23 | 含义不明的 402 | 密钥加模型 | 换候选 | 60 s / 5 min / 2 |
| R31 | 401 或密钥无效 | 密钥 | 换候选 | 5 min / 1 h / 1，连续 3 次停用 |
| R32 | Cloudflare 拦截页 | 端点 | 换端点 | 60 s / 10 min / 1 |
| R33 | 地区不支持 | 路由 | 换路由 | 30 min / 6 h / 1 |
| R40 | 模型不存在或无模型权限，不论 403 还是 404 | 密钥加模型 | 换候选 | 10 min / 6 h / 1 |
| R45 | 压缩请求返回 404、405、501，或明说不支持压缩 | 无 | 同一账号改用新写法一次，再不行就停，报 400 | 无，不冷却。模型不存在归 R40 |
| R43 | 其余 404 | 无 | 换路由 | 无，提示检查地址 |
| R44 | 3xx 跳转 | 无 | 换路由 | 无，提示检查地址。跳转地址只进日志，从不交给客户端。没有别的候选时返回 502，写明渠道和要跳去的主机 |
| R34 | 其余 403 | 密钥 | 换候选 | 5 min / 1 h / 1 |
| R41 | Responses 的加密推理内容被拒 | 无 | 剥离后同候选重试一次 | 无 |
| R46 | 剥离后仍被拒，对话里有压缩密文 | 无 | 换候选 | 无 |
| R42 | 其余 4xx：上下文超长、参数错误、内容策略、thinking 签名被拒 | 无 | 停止，原样返回 | 无 |
| R50 | 503、529、过载 | 路由 | 换路由 | 有 `Retry-After` 就用，否则 10 s / 5 min / 3 |
| R51 | 其余 5xx | 路由 | 换路由 | 10 s / 5 min / 3 |
| R60 | 2xx 但无法解码 | 无 | 停止 | 可能已计费，不重放 |
| R61 | `EmptyRejected`：`ft-empty-guard` 把空回复改判成失败 | 无 | 换候选。用完时交付最近一次空回复 | 无 |
| R99 | 未识别 | 无 | 换路由 | 无 |

Messages 的 thinking 签名被拒时，网关不动手。Claude Code 收到原始 400 会自己去掉旧的 thinking 块再重试，这是[官方文档](https://code.claude.com/docs/en/llm-gateway-protocol.md)写明的行为。网关改写历史反而可能引发同一个错误。

补充规则：

- SSE 里的错误事件先归一化，再进同一张表。HTTP 503 和流内 `overloaded_error` 得到相同结果。
- 提交之后收到流内错误时，惩罚照表执行，下一步一律是停止。
- “结果未知”时，允许重放一次，第二次结果未知就停止。这条先于 4 次上限生效。最坏情况是多付一次输入费用，换来 agent 会话不中断。可用 `[server]` 里的 `replay_unknown = false` 关闭，R11 也不再重放。
- 同一冷却窗口内再次失败不加重惩罚。恢复前发出的旧请求晚到，不会重新冷却已恢复的密钥。
- 每个请求最多尝试 4 次，最多写 3 次猜测性惩罚。防止一个坏请求冷却整个池。
- 上游配置了代理而代理不通时，按 R10 处理。**绝不改走直连**，否则真实 IP 会泄漏。
- 冷却的键包含密钥版本。换上新密钥后立即可用。
- 全池耗尽时返回全池最早的恢复时间，不是最后一个失败者的。

**已做的验证：** 用 JavaScript 写了选择与冷却逻辑的原型，随机生成 4,000 个配置、160,000 次请求。没有出现越过明确冷却、同一轮重复选同一候选、超过 4 次尝试的情况。只有一个候选且处于猜测冷却时仍能放行。这只验证选择逻辑，不代表 Rust 实现正确，也没有覆盖上表后来新增的 R02、R14、R15、R16，以及“回避”和“同候选重放”两条规则。原型是一次性脚本，已删除；PLAN 的 PR 05 会用同样的不变量重新做随机测试。

### 10.6 默认时限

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

## 11. 渠道、账号、密钥与 agent

四个概念分开，互不牵连：

| 概念 | 回答什么 | 配置里的位置 | 加一个新的要动哪里 |
|---|---|---|---|
| **渠道** | 这家厂商怎么连：地址、协议、鉴权头、怪癖 | `channels/*.toml`，也可写在配置里 | 加一个数据文件 |
| **上游** | 我在这家的一个接入点：代理、分组、上限 | `[[upstream]]` | 改配置 |
| **凭据** | 用哪个账号或密钥 | `[[upstream.key]]` 或 `auth` | 改配置 |
| **agent** | 谁在用网关：Claude Code、Codex、其他 | 自动识别 | 加一个 `agent-*` 模块 |

另有**客户端密钥** `[[client]]`，决定谁可以接入、能用哪些模型。

### 11.1 渠道是数据，不是代码

```toml
# channels/deepseek.toml
id = "deepseek"
endpoints = { messages = "https://api.deepseek.com/anthropic", chat = "https://api.deepseek.com/v1" }
auth_header = "bearer"                # bearer、x-api-key、x-goog-api-key 三选一

[quirks]
carry_reasoning = true                # 工具轮次必须带回推理，ft-reasoning-carry 读它
count_tokens = false
```

怪癖用数据表达的做法来自 pansy 的 `quirks.toml`。它只影响**经过转换**的请求，直通请求不受影响。预设内嵌在程序里，配置里同名字段优先，所以厂商改了地址不必等新版本。

首批预设：Anthropic、OpenAI、Gemini、DeepSeek、Kimi、智谱、OpenRouter、Ollama、vLLM，以及“通用 OpenAI 兼容”和“通用 Anthropic 兼容”。地址以落地时各家文档为准。

### 11.2 凭据的四种来源

| 来源 | 写法 | 谁实现 | 能否多个账号 |
|---|---|---|---|
| API 密钥 | `secret = "secret:名字"` | `elaina-upstream` | 能。同一上游放多把，有权重、单独冷却、单独代理 |
| 客户端自带登录 | `auth = "client"` | `features/cred-client-login` | 能。谁的客户端就用谁的登录，网关不保存 |
| 外部账号程序 | 普通上游，地址指向 CLIProxyAPI 等 | 不需要代码 | 由那个程序管理 |
| 以后的新来源 | `auth = "模块名"` | 新建 `features/cred-*` | 由模块决定 |

一把密钥的完整写法：

```toml
[[upstream.key]]
id = "work"
secret = "secret:openai.work"
weight = 2
proxy = "socks5h://127.0.0.1:7890"    # 覆盖上游的代理。代理不通时报错，不改走直连
headers = { "openai-organization" = "org-example" }   # 这把密钥专用的头。值也可以写 "secret:名字"
enabled = true
```

订阅账号的边界见第 21 节。核心不内置订阅登录，也不把订阅拿给别的客户端用。

### 11.3 agent 模式

每种 agent 的差异收在一个模块里。没有匹配上的走内置的通用模式。

| agent | 模块 | 端点 | 差异 |
|---|---|---|---|
| Claude Code | `agent-claude-code` | `/v1/messages`、`/v1/messages/count_tokens`、`/v1/models` | 从头和 `metadata.user_id` 取会话。请求类别来自 `x-claude-code-request-class`。模型 ID 必须含 `claude` 或 `anthropic` |
| Codex | `agent-codex` | `/v1/responses`、`/v1/responses/compact`、`/v1/models` | 从 `x-codex-turn-metadata` 取任务类型。模型目录是另一种形状。必须以 `response.completed` 结束 |
| Gemini CLI | 内置通用模式 | `/v1beta/models/{模型}:generateContent`、`:streamGenerateContent`、`:countTokens` | 模型名在网址里，密钥可能在 `?key=`。这两件都由核心处理，所以不需要单独的模块 |
| OpenCode、Cline、SDK | 内置通用模式 | `/v1/chat/completions`、`/v1/models` | 模型列表附上下文长度 |
| Cursor | 内置通用模式 | 同上 | 请求来自 Cursor 服务器，需要公网 HTTPS |

兼容要点：

- `anthropic-beta`、`anthropic-version`、限流头和 `retry-after` 原样传递。
- Claude Code 要显示我们的模型列表，需设 `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY=1`，它默认关闭。发现请求 3 秒超时，不能重定向。非 Claude 模型显示为 `claude-via-名字`，否则会被过滤。
- Anthropic 官方说明 Claude Code 经网关使用非 Claude 模型不在支持范围内。技术上可行，出问题时官方不负责。
- 上游不支持 `count_tokens` 时返回 404，让 Claude Code 用自己的估算。上游不支持 `compact` 时明确报错，不悄悄降级。
- 登录直通时，Codex 的 `/models` 要转发给 `chatgpt.com/backend-api/codex`，由 relay 发出这个请求，`agent-codex` 把网关自己的别名追加进去。Claude Code 会跳过模型发现，需要用户自己设模型变量。

**网关不写客户端配置。** 界面只给地址和密钥，不读也不写客户端的任何文件。Codex 按供应商 ID 给历史会话分组，换 ID 后旧会话不在列表里：

| 接法 | 旧会话 | ChatGPT 登录直通 |
|---|---|---|
| 内置 `openai` 供应商，只改 `openai_base_url`，网关密钥当作 API key | 仍可见 | 不支持，因为 `Authorization` 被网关密钥占用 |
| 自定义供应商，网关密钥放在 `x-elaina-key` | 需切回原供应商才可见 | 支持 |

## 12. 协议转换

| 客户端 → 上游 | Messages | Responses | Chat | Gemini |
|---|---|---|---|---|
| Messages | 直通 | 转换 | 转换 | 转换 |
| Responses | 转换 | 直通 | 转换 | 转换 |
| Chat | 转换 | 转换 | 直通 | 转换 |
| Gemini | 第二版 | 第二版 | 第二版 | 直通 |

一个上游可以同时提供多种协议，配置里都写上，Claude Code 和 Codex 各走各的直通。**多数请求因此不经过转换。** axonhub 的作者也说过，转换的价值越来越低，因为多数上游已经提供三种格式。

转换由可换的零件拼成，每个缺口一个模块：

| 模块 | 补什么 | 不补会怎样 |
|---|---|---|
| `translate-respan` | 四协议的主体转换，封装 `respan-gateway-conversation-http =0.3.0` | 只剩直通 |
| `ft-signature` | 转换时把签名写成 `elaina:厂商:签名`，只还给原厂；Claude 的原文随签名一起封装；Gemini 用官方占位符 | respan 会把别家签名当成 Responses 自己的发出去 |
| `ft-reasoning-carry` | 给 DeepSeek、Kimi 带回 `reasoning_content`。它们的推理没有签名，所以在块结束时把全文封装给客户端保管。它写 `carry`，不碰 `signature`，与上一个模块互不冲突 | respan 会静默丢掉，工具轮次被拒 |
| `ft-custom-tools` | Codex 的自定义工具（如 `apply_patch`）与普通函数互转。请求里的工具列表和历史都转，响应里逐块转回 | respan 会丢掉这类工具 |
| `ft-cache-marks` | 缓存断点超过 4 个时裁剪 | 上游返回 400 |
| `ft-loss-report` | 把请求的字段路径和已知支持清单比对，丢了哪些写进自己的表。respan 丢字段时不报告，所以由我们比对。首版只管请求侧 | 丢了也不知道 |

**一个没有覆盖的情况。** 直通不改签名，所以签名上没有厂商标记。如果同一段对话先走 Anthropic，换到 DeepSeek 的 Messages 地址，再换回来，历史里会带着 DeepSeek 的签名，Anthropic 可能返回 400。Claude Code 收到后会自己去掉旧的 thinking 再试，其他客户端不一定会。这是推断。mock 上游证明不了真实厂商的行为，所以 CI 只检查转发的字节，真实结果等 v0.1 之后用真实密钥确认，再决定要不要补标记。

首选 respan 的理由是四协议都有、许可证宽松、没有 IO。它是**可换的依赖，不是底座**。换成 `switchyard-translation` 或自己的实现，只动 `translate-respan` 一个目录。

自定义工具和签名两例是**必过项**。转换库补不上它们，就换库。

转换端口的硬性要求，任何实现都必须满足，由一致性用例保证：

- 收到推理增量，50 ms 内必须有输出。签名只跟在块尾，不许为等签名而攒住内容。axonhub 慢的主因就在这里。
- 并行工具调用不交错，后来的块排队。
- 上游没有结束事件就断开时，输出错误事件，不补假的结束。
- `max_tokens` 缺失时按模型目录填写。respan 默认填 4,096，会截断长输出，必须覆盖。
- 不换算 temperature。

axonhub 的转换代码 `llm/` 是 LGPL-3.0。我们学它的行为，自己造用例，独立实现，不翻译代码。

## 13. 往返头记录（`ft-headers`）

一次请求有四组头，全部记录：

| 方向 | 什么时候取 | 存在哪一行 |
|---|---|---|
| 客户端 → 网关 | 收到请求 | `seq = 0` 的请求侧 |
| 网关 → 上游 | 注入凭据之后，交给 HTTP 库之前 | `seq = n` 的请求侧 |
| 上游 → 网关 | 收到响应头 | `seq = n` 的响应侧 |
| 网关 → 客户端 | 提交时，或返回错误时 | `seq = 0` 的响应侧 |

流内也可能带头，例如 `response.headers` 和 `response.metadata` 事件，由 `event` 钩子接住，走同一套规则，存在响应侧的 `stream` 一节里。HTTP 库最后自己补的 `Host`、`Content-Length` 不在记录里。WebSocket 的握手头属于连接，不算作后续响应的头。

凭据由 `elaina-upstream` 最后注入，所以“实际发出的头”由它随响应或错误一起交回。交回的是不透明的 `SentHeaders`，功能模块看不到内容，只能交给 `Redactor`。

**脱敏在入队之前完成，而且只有一个出口。** 核心为每个请求建立一个 `Redactor`。它认得配置里的**全部**密钥、客户端这次带来的凭据，以及本机的 HMAC 密钥。它只有两个方法：

- `headers(头, 策略)` 按下表分四档。策略来自 `ft-headers` 的配置，但改不了密钥档。
- `text(文本)` 用于错误信息和正文。已知密钥一律换成 `[redacted]`，再截断到上限。

`request.err_msg` 和 `bodies.db` 的正文都要先过 `text`。正文较大，这一步放在写线程上做。会话标识在构造时就已经是 HMAC，数据库里没有原文。

保证的范围要说清楚：它挡得住网关知道的全部密钥和名字像密钥的头，挡不住藏在陌生头里、网关从没见过的秘密。

| 档 | 哪些头 | 存什么 |
|---|---|---|
| 密钥 | `authorization`、`x-api-key`、`cookie`、`set-cookie`、`x-elaina-key`，以及名字以 key、auth、authorization、token 结尾或含 secret、password、signature 的头，以及 `x-codex-turn-state`、账号里自定义的请求头 | 长度；满 12 个字符的再露末尾 4 个 |
| 已知信号 | `openai-model`、`x-codex-*` 的额度和安全字段、限流头、`user-agent`、beta 开关、请求 ID | 原值 |
| 未知 | 其余 | 请求头和响应头都存原值，至多 4096 字节。`location` 去掉查询串 |

未知的头默认存原值，因为以后的检测方法很可能要用到今天还不认识的头。**不论哪一档，存原值之前都先查一遍**：值里只要含有任何已知密钥，就只存长度。`record` 里指定的头也不例外。两个默认值都能改：

```toml
[feature.ft-headers]
enabled = true
keep_days = 14
unknown_response = "value"            # value、length 二选一
unknown_request = "value"
record = ["x-my-header"]              # 指定的头存原值。密钥档不可覆盖
```

**存储。** 同一客户端的头大多不变，所以稳定部分存成模板，只存一次，每行只存会变的值。四个方向一起，实测每请求增加 863 字节。按每天 1,000 次、保留 14 天，约 12 MB。

不再被引用的模板每天清理一次。

风险是漏掉一个会变的头，去重就失效。写线程统计新模板的速率，超过阈值时在界面告警，并指出是哪个头。

## 14. 降智的检测与防护

### 14.1 我们知道什么

“降智”不是一件事，不能用一个分数判断：

| 情况 | 证据 | 网关能做什么 |
|---|---|---|
| 厂商因安全原因改派模型 | 官方。Codex 客户端自己就比较 `openai-model` 头 | 逐请求比对并提示 |
| 账号受限后被临时降级 | 官方帮助中心承认，没说换成哪个模型 | 同上，但可能漏报 |
| 静默换成更小的模型 | 多名用户自报，官方未确认 | 同上，另加主动指纹 |
| 中转站换模型 | 有学术测试支持 | 主动指纹，换上游 |
| 推理被提前截断 | 对 gpt-5.5 有清楚证据，对 5.6 没有 | 只统计 |
| 客户端自己改了默认值 | 官方复盘 | 记录推理强度，前后对比 |

### 14.2 结构

数据只朝一个方向走。换检测方法不碰转发，换转发不碰检测。

```mermaid
flowchart LR
    subgraph hot["请求路径"]
        hk["ft-facts、ft-headers<br/>只读钩子"]
    end
    hk -->|"入队"| db[("事实和头")]
    db --> d1["ft-model-check<br/>模型不一致"]
    db --> d3["你以后写的检测模块"]
    db -->|"GET /facts，检测密钥"| ext["外部检测程序<br/>Python、JS 都行"]
    fp["lm-detector<br/>主动指纹，手动运行"] -.->|"像普通客户端一样连网关"| hot
    d1 & d2 & d3 --> f[("结论")]
    ext & fp -->|"POST /findings"| f
    f --> ui["界面"]

    classDef hook fill:#f3e8ff,stroke:#9333ea,color:#581c87
    classDef store fill:#fef3c7,stroke:#d97706,color:#78350f
    classDef ext fill:#f3f4f6,stroke:#6b7280,color:#374151,stroke-dasharray:4 3
    class hk,d1,d2,d3 hook
    class db,f store
    class ext,fp ext
```

你还没想好检测方法，这没有关系。事实从第一天开始攒，方法以后随时加，两条路都留好了：

- **写成模块。** 实现 `Detector`，只有 `id` 和 `scan` 两个必写的函数。`needs` 里写上 `ft-headers`，就能同时拿到四个方向的头。累计状态由核心保存，重启后接着算。升级版本号后，会从头重放旧事实。
- **写成脚本。** 用检测密钥分页读 `/facts`，加上 `?with=ft-headers` 就附带头。算完写回 `/findings`。不用编译，不用重启网关。

头只保留 14 天，事实保留 90 天。所以重放更早的事实时没有头，检测器要能接受“没有”。想多留就改 `keep_days`。

主动指纹程序像普通客户端一样连网关。网关不在回包里加自己的头；要对应到具体请求，按时间、模型和密钥到请求记录里找。对应不上也能写结论，只是没有样本。

### 14.3 先做的检测：模型不一致

`ft-model-check` 比较网关实际发出的模型和服务器报告的模型。报告从三处读：响应头、流内的头、正文的首个和末个模型名。中转改了一处，另一处仍可能露出来。

- 不发额外请求，不看界面上选的模型。Codex 的标题任务本来就用小模型，只能逐请求比。
- 只忽略大小写、路由前缀、日期后缀，和 `:free`、`:thinking` 这类路由标签。`:8b` 这样的大小标签要比较。其他别名由用户填写，不做模糊匹配。
- Claude 的服务端回退会写明由谁回答，记为“声明的回退”，不写成造假。
- **一致只表示“未见证据”，不表示正常。** 有账号确认受限，字段仍写原模型。
- 同时显示覆盖率：多少次尝试带有模型报告。
- 首版只提示，不自动换号或冷却。

### 14.4 防护

| 做法 | 作用 | 归属 |
|---|---|---|
| 原样转发 | 保证网关自己不造成降级 | 核心 |
| 换账号时清掉 `x-codex-turn-state` | 官方约定它不能跨轮次、跨账号使用 | 离开登录直通时由核心强制；多把密钥之间由 `ft-turnstate`。响应头和流内的值都认。不知道是谁签发的，一律删掉 |
| 记录推理强度、档位、`top_p` | 能看出是客户端改了默认值，还是服务器变了 | `ft-facts` |
| 手动换上游 | 受限是账号级或中转级时有效 | 路由配置 |
| 会话粘性 | 只为缓存命中，没有证据能防降智 | `ft-affinity` |

### 14.5 不做的

| 做法 | 出处 | 理由 |
|---|---|---|
| 采集并注入 turn-state | ccodex-sleep-state | 违反官方约定，用户自测无效 |
| 指纹浏览器、每号一个住宅 IP | GPT-downgrade-notes | 规避风控 |
| 折叠续写 | CodexCont、codexcomp | 对 5.6 的 192 次自测收益为 0，还要缓冲答案、隐藏多轮费用 |
| 命中就重试 | codex-retry-gateway | 重复计费，把成功变成失败 |
| 用 `top_p` 或安全缓冲头下结论 | cpr-jzjc | 没有公布对照数据。只记录 |
| 自动定时探测 | 无 | 花钱。用登录直通的凭据做探测也越界 |

lm-detector 的指纹值得用，但它是闭集排名。作者自测 178 组里第一名对了 166 组。至少换题测两轮，并和官方接口对照。

## 15. 快速读写

### 15.1 axonhub 为什么慢，我们怎么防

axonhub 不是每个请求都慢。换算协议只花毫秒，慢在别处。完整证据见 [09-axonhub-latency.md](research/09-axonhub-latency.md)。

| 它的问题 | 量级 | 我们的规则 | 怎么验证 |
|---|---|---|---|
| 等签名到了才放出推理 | 数十秒到 300 秒，自报 | 推理增量立即转发 | mock 发推理后停 5 秒，客户端 50 ms 内看到 |
| 发送前两次同步写库 | 我们的模拟：200 KB 正文 5 到 8 ms，8 路并发最坏 2.5 秒 | 请求路径零数据库访问 | 让写线程停 10 秒，首字节不变 |
| 写库失败让请求失败 | 整个请求 | 队列满就降级并计数 | 数据库只读时请求仍成功 |
| 数据库忙被报成“密钥无效” | 整个请求 | 鉴权只读内存 | 锁住数据库再请求 |
| 90 GB 库自动 VACUUM | 1 小时以上，自报 | 永不自动 VACUUM，分批删 | 清理期间压测 |
| 失败后固定睡 1 秒 | 每次 1 秒 | 换上游不等待 | 首个上游返回 500，总增量不超过 5 ms |
| 预读上限 8 MiB | 取决于上游 | 上限 64 个事件或 256 KiB，推理也算内容 | 首个推理增量即提交 |
| 直通默认关，开了也先转换一遍 | 毫秒 | 同协议不解析成结构体 | 除 `model` 外字节一致 |
| 整个响应在内存里存两份 | 随响应变大 | 只留增量统计 | 100 MB 的流，内存不增长 |
| 每个请求对日志表求和算配额 | 随日志变多 | 内存计数器 | 百万行日志下延迟不变 |
| 约 30 个中间件串行 | 未测 | 核心是直线代码，功能走钩子 | `xtask arch` |
| 首字时间不含写库 | 面板看不出慢 | 单独记录网关自己花的时间 | 见 15.2 |

codex-proxy-rs 发送前约有 3 次 PostgreSQL 和 6 到 7 次 Redis 访问，是同一类问题。

### 15.2 让慢看得见

每个请求记两个数，直接显示在请求列表里：

- `gw_pre_us`：收完请求，到第一次发往上游，网关自己花了多久。
- `gw_first_us`：可以提交的事件到达后，多久写给客户端。

两者之和就是网关的额外耗时。上游慢还是网关慢，一眼能分清。

### 15.3 读：流式转发

1. 上游给的 `Bytes` 直接转发，不复制内容。
2. 只做 SSE 分帧。只有用量、错误、结束和元数据事件才解析 JSON。
3. 每块立即下发，不定时攒批。客户端连接开 `TCP_NODELAY`，SSE 不压缩。
4. 分帧缓冲只存跨块的半行。
5. 客户端中途断开时，由守卫对象补上记录，不漏掉取消的请求。

复杂度：每块时间 O(块长)，空间 O(半行)。直通请求额外空间 O(1)，加上有上限的预读。

### 15.4 写：一个专用线程

`elaina-store` 是唯一会写数据库的模块，任何功能要存数据都经过它。

1. 请求线程只做一次 `try_send`。队列有条数和字节两个上限。
2. 写线程取到一条，就把队列里现有的一起取走，至多 256 条，立即提交。不设定时器，低负载时延迟最低，高负载时批自然变大。
3. `synchronous = NORMAL`。断电可能丢最后几条日志，换来小批提交快约 30 倍。
4. 写失败重试 3 次。整批仍失败就逐条重试，隔离坏记录，其余照写。做法来自 GoModel。一批最多 256 条，逐条的代价有上限。
5. 队列满时先丢正文，再丢头，最后丢明细。用量永远并入内存汇总，花费按汇总照算。明细丢了，对应的事实也就没有了，`/facts` 会返回丢失的次数。每一级都计数并显示。
6. 退出时限时 2 秒写完，没写完的报数量。
7. 写线程 panic 时重启并计数。

**实测。** Node 加 SQLite 3.54.1，16 线程笔记本，Windows，NVMe，4 万请求，每批 64。整组重复 3 次，每次每项跑 5 遍取中位数。这台机器有快慢两档，同一程序能差 1.6 倍，所以速度写成三个中位数的范围。字节数三次完全相同。Rust 和 Linux 上会不同。

| 打开的功能 | 字节/请求 | 请求/秒 |
|---|---:|---:|
| 只有基础日志 | 362 | 4.9 万到 7.8 万 |
| 加 `ft-facts` | 505 | 3.5 万到 6.1 万 |
| 加上游两个方向的头 | 793 | 2.5 万到 4.1 万 |
| 加全部四个方向的头 | 1,225 | 1.7 万到 2.9 万 |
| 头、事实、花费全开 | 1,391 | 1.5 万到 2.4 万 |

限制因素是单个 CPU 核心，不是磁盘。个人使用的峰值远低于最后一行。头不能直接存成 JSON。另一组测试里，两个方向的头存成 JSON 后每请求共 4,820 字节，同一张表不存头是 159 字节，因为每行独占一个溢出页。那组测试的表结构不同，不能和上表直接相减。

提交方式的差别更大。逐条提交时，`FULL` 每秒 491 个请求，`NORMAL` 每秒 1.47 万个。

## 16. 配置

用 TOML，不用 YAML。原因是 `toml_edit` 能在界面保存时保留注释和排版，“手改文件”和“界面修改”就不再冲突。

```toml
schema = 1

[server]
listen = "127.0.0.1:8417"             # 局域网共用时改成 0.0.0.0:8417
allowed_hosts = []                    # 本机名字自动允许，反向代理域名写这里

[[client]]
id = "laptop"
key = "secret:client.laptop"
models = ["*"]                        # 这把密钥能用哪些模型

[[client]]
id = "my-detector"
key = "secret:client.detector"
role = "detector"                     # 只能读事实、写结论。默认是 "client"

[[upstream]]
id = "anthropic"
channel = "anthropic"                 # 地址、协议、鉴权头来自 channels/anthropic.toml

[[upstream.key]]
id = "main"
secret = "secret:anthropic.main"

[[upstream]]
id = "claude-login"
channel = "anthropic"
auth = "client"                       # 用 Claude Code 自己的登录，网关不保存

[[upstream]]
id = "deepseek"
channel = "deepseek"
proxy = "socks5h://127.0.0.1:7890"    # 可选，每个上游单独设。带密码时写 "secret:名字"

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

[[upstream]]
id = "my-relay"                       # 没有预设的渠道，直接写地址
endpoints = { responses = "https://relay.example.com/v1" }
auth_header = "bearer"

[[upstream.key]]
id = "a"
secret = "secret:my-relay.a"

[feature.ft-scene]                    # 每个功能一段，写法统一
enabled = true
rules = [{ class = "auxiliary", model = "cheap" }]   # 标题、摘要等小请求

[feature.ft-headers]
keep_days = 14
```

示例里的地址和模型名仅作格式演示，落地时以各家文档为准。

规则：

1. 文件是唯一来源。界面通过同一个 `ConfigStore` 写回，不另存一份。
2. 所有对象按 `id` 寻址。写入带版本号，冲突返回 409。
3. 保存步骤：校验、备份、写临时文件、fsync、原子改名、替换内存快照。备份失败就拒绝保存。保留 10 份。
4. 热重载失败时继续用旧快照，并在界面和日志里报错。
5. 冷却和绑定存在快照之外，改配置不会清空它们。
6. 环境变量优先于文件，只支持少数几个：`ELAINA_LISTEN`、`ELAINA_DATA_DIR`、`ELAINA_MASTER_KEY`。被环境变量覆盖的字段在界面上只读，并注明来源。
7. 功能段不写就用清单里的默认值。写了不存在的功能名或字段，配置无效，并提示最接近的名字。这个版本没有编译进来的功能只告警“未包含在此构建中”，不影响启动，所以完整版和 slim 可以共用一份配置。
8. 密钥只写引用：`secret:名字` 或 `env:变量`。文件里出现疑似明文密钥时，启动告警。

## 17. 存储

三种数据分开放，因为丢失的代价不同。

| 文件 | 可丢吗 | 写法 |
|---|---|---|
| `secrets.enc` | 不可 | 原子改名加 fsync，XChaCha20-Poly1305。主密钥来自 `ELAINA_MASTER_KEY`，没有就用数据目录里权限 0600 的 `master.key`。管理密钥的哈希也存在这里 |
| `telemetry.db` | 可以 | WAL，`synchronous=NORMAL`，专用写线程 |
| `bodies.db` | 可以 | 同上，可直接删文件 |

保留：明细和事实 90 天，头 14 天，结论 1 年，小时汇总永久，正文 7 天且不超过 256 MiB。`ft-bodies` 只存**提交之前**就失败的请求，因为提交时请求体已经释放。它在 `attempt_end` 里留一个引用，提交后的断流不会经过这里。单个正文超过 1 MiB 时截断并标记。每小时小批删除，再做增量回收。**永不自动执行 VACUUM。**

重启后只恢复**明确冷却**和停用状态。猜测出来的冷却直接丢弃，让上游重新得到机会。

请求 ID 取自开始时间，耗时长的请求会晚入库。所以实时列表按完成顺序推送，检测器用 `ft_facts.pos` 当游标，都不用“ID 大于上次”来找新记录。

每个功能的表由它自己创建和升级。下面放在一起只为方便看。

```sql
PRAGMA auto_vacuum = INCREMENTAL;       -- 必须在建表前设置
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;               -- 每个连接都要设

-- ── elaina-store：每个模块自己的表结构版本 ──
CREATE TABLE module_schema (module TEXT PRIMARY KEY, version INTEGER NOT NULL) WITHOUT ROWID;

-- ── elaina-telemetry：基础日志 ──
CREATE TABLE request (
  id INTEGER PRIMARY KEY,               -- max(上次 + 1, unix_ms << 10)
  duration_ms INTEGER NOT NULL, ttft_ms INTEGER, gen_ms INTEGER,
  gw_pre_us INTEGER,                    -- 收完请求到首次发往上游，网关自己花的时间
  gw_first_us INTEGER,                  -- 可提交的事件到达后，多久写给客户端
  client TEXT NOT NULL, agent TEXT NOT NULL, class TEXT,
  session INTEGER,                      -- HMAC 的前 64 位，不是原文
  proto_in TEXT NOT NULL, proto_out TEXT,
  model_req TEXT NOT NULL, model_up TEXT, upstream TEXT, credential TEXT,
  stream INTEGER NOT NULL CHECK (stream IN (0,1)), status INTEGER NOT NULL,
  outcome TEXT NOT NULL CHECK (outcome IN ('ok','error','canceled','incomplete')),
  rule_id TEXT, err_msg TEXT,           -- err_msg 已过 Redactor
  skipped TEXT CHECK (skipped IS NULL OR json_valid(skipped)),  -- 选路时跳过了谁、因为哪条规则
  attempts INTEGER NOT NULL DEFAULT 1,
  in_uncached INTEGER NOT NULL DEFAULT 0 CHECK (in_uncached >= 0),
  in_cache_read INTEGER NOT NULL DEFAULT 0 CHECK (in_cache_read >= 0),
  in_cache_write INTEGER NOT NULL DEFAULT 0 CHECK (in_cache_write >= 0),
  cache_write_ttl TEXT CHECK (cache_write_ttl IS NULL OR json_valid(cache_write_ttl)),
  out_tokens INTEGER NOT NULL DEFAULT 0 CHECK (out_tokens >= 0),
  out_reasoning INTEGER NOT NULL DEFAULT 0,
  usage_state TEXT NOT NULL CHECK (usage_state IN ('complete','partial','missing','na')));
CREATE INDEX request_err ON request (id) WHERE outcome <> 'ok';
CREATE INDEX request_session ON request (session, id) WHERE session IS NOT NULL;

CREATE TABLE attempt (                  -- seq 从 1 开始
  request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE, seq INTEGER NOT NULL,
  upstream TEXT NOT NULL, credential TEXT, model_up TEXT NOT NULL,
  why TEXT NOT NULL CHECK (why IN ('tier','prefer','avoid','replay','strip')),  -- 为什么选它
  status INTEGER, rule_id TEXT, duration_ms INTEGER NOT NULL, upstream_request_id TEXT,
  usage TEXT CHECK (usage IS NULL OR json_valid(usage)),  -- 重放时，失败的那次也可能计费
  PRIMARY KEY (request_id, seq)) WITHOUT ROWID;

CREATE TABLE usage_hourly (             -- 没有选出上游时，upstream 等列写空字符串
  hour INTEGER NOT NULL, upstream TEXT NOT NULL, credential TEXT NOT NULL,
  model TEXT NOT NULL, client TEXT NOT NULL,
  n INTEGER NOT NULL, n_err INTEGER NOT NULL, n_no_detail INTEGER NOT NULL,
  in_uncached INTEGER NOT NULL, in_cache_read INTEGER NOT NULL, in_cache_write INTEGER NOT NULL,
  out_tokens INTEGER NOT NULL, out_reasoning INTEGER NOT NULL,
  ttft_sum_ms INTEGER NOT NULL, ttft_n INTEGER NOT NULL, gen_sum_ms INTEGER NOT NULL, gen_tokens INTEGER NOT NULL,
  gw_sum_us INTEGER NOT NULL, gw_n INTEGER NOT NULL,   -- 网关自身耗时，概览图用
  protocol INTEGER NOT NULL,            -- 客户端用的接口
  PRIMARY KEY (hour, upstream, credential, model, client, protocol)) WITHOUT ROWID;

CREATE TABLE health_state (             -- 重启后仍要遵守的冷却
  scope TEXT NOT NULL, key TEXT NOT NULL, until_ms INTEGER NOT NULL,
  disabled INTEGER NOT NULL CHECK (disabled IN (0,1)), rule_id TEXT NOT NULL,
  PRIMARY KEY (scope, key)) WITHOUT ROWID;

-- ── ft-headers：往返头 ──
CREATE TABLE ft_headers_set (           -- 同一组头只存一次，会变的值留空
  id INTEGER PRIMARY KEY, hash BLOB NOT NULL UNIQUE,
  data TEXT NOT NULL CHECK (json_valid(data)));
CREATE TABLE ft_headers (               -- 故意用 rowid 表，见下文实测
  request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL,                 -- 0 是客户端一侧，1 起对应第几次尝试
  req_set INTEGER NOT NULL REFERENCES ft_headers_set(id), req_var TEXT NOT NULL,
  res_set INTEGER REFERENCES ft_headers_set(id), res_var TEXT,
  PRIMARY KEY (request_id, seq));

-- ── ft-facts：降智检测要用的事实和结论 ──
CREATE TABLE ft_facts (
  pos INTEGER PRIMARY KEY AUTOINCREMENT, -- 按完成顺序递增，检测器用它当游标
  request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE, seq INTEGER NOT NULL,
  transport TEXT NOT NULL, kind TEXT,
  model_sent TEXT NOT NULL, model_hdr TEXT, model_first TEXT, model_last TEXT,
  effort_sent TEXT, effort_reported TEXT, tier_sent TEXT, tier_reported TEXT,
  top_p_sent REAL, top_p_reported REAL, reasoning_tokens INTEGER,
  finish TEXT, fallback TEXT, safety TEXT, system_fingerprint TEXT,
  ttft_ms INTEGER, body_bytes INTEGER NOT NULL);
CREATE INDEX ft_facts_request ON ft_facts (request_id);
CREATE TABLE ft_findings (
  id INTEGER PRIMARY KEY, detector TEXT NOT NULL, version INTEGER NOT NULL,
  created_ms INTEGER NOT NULL, upstream TEXT NOT NULL, credential TEXT, model TEXT NOT NULL,
  verdict TEXT NOT NULL CHECK (verdict IN ('mismatch','declared_fallback','drift','no_evidence','insufficient')),
  detail TEXT NOT NULL CHECK (json_valid(detail)),
  sample_request INTEGER, sample_seq INTEGER,   -- 统计型结论没有样本，留空
  dedup_key TEXT NOT NULL,              -- 检测器自己给。同一个键再次写入就更新
  CHECK ((sample_request IS NULL) = (sample_seq IS NULL)),
  UNIQUE (detector, version, dedup_key));
CREATE INDEX ft_findings_sample ON ft_findings (sample_request) WHERE sample_request IS NOT NULL;
CREATE TABLE ft_detector_state (
  detector TEXT NOT NULL, version INTEGER NOT NULL, pos INTEGER NOT NULL,
  state BLOB NOT NULL,                  -- 检测器的累计状态
  PRIMARY KEY (detector, version)) WITHOUT ROWID;

-- ── ft-loss-report：转换丢了什么，只有真的丢了才有行 ──
CREATE TABLE ft_loss_report (
  request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE, seq INTEGER NOT NULL,
  losses TEXT NOT NULL CHECK (json_valid(losses)),
  PRIMARY KEY (request_id, seq)) WITHOUT ROWID;

-- ── ft-cost：价格与花费 ──
CREATE TABLE ft_cost_price (
  id INTEGER PRIMARY KEY, upstream TEXT NOT NULL, model TEXT NOT NULL,
  effective_from_ms INTEGER NOT NULL, source TEXT NOT NULL,
  rates TEXT NOT NULL CHECK (json_valid(rates)),
  UNIQUE (upstream, model, effective_from_ms, source));
CREATE TABLE ft_cost (                  -- seq 从 1 开始，与 attempt 对应
  request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE, seq INTEGER NOT NULL,
  cost_nano INTEGER,                    -- 十亿分之一美元。未知价格为 NULL，不写 0
  price_id INTEGER REFERENCES ft_cost_price(id),
  PRIMARY KEY (request_id, seq)) WITHOUT ROWID;
CREATE TABLE ft_cost_hourly (
  hour INTEGER NOT NULL, upstream TEXT NOT NULL, credential TEXT NOT NULL, model TEXT NOT NULL, client TEXT NOT NULL,
  cost_nano INTEGER NOT NULL, n_unpriced INTEGER NOT NULL,
  n_estimated INTEGER NOT NULL,         -- 明细丢失时分层价只能按基础价估
  PRIMARY KEY (hour, upstream, credential, model, client)) WITHOUT ROWID;

-- ── ft-bodies：单独的 bodies.db，同样先设 auto_vacuum 和 journal_mode ──
CREATE TABLE body (
  id INTEGER PRIMARY KEY, request_id INTEGER NOT NULL, kind INTEGER NOT NULL,
  day INTEGER NOT NULL, state INTEGER NOT NULL, raw_len INTEGER NOT NULL,
  data BLOB,                            -- zstd
  UNIQUE (request_id, kind));
CREATE INDEX body_day ON body (day);
```

**已做的验证。** `telemetry.db` 的语句在 SQLite 3.54.1 上建库并写入 4 万个请求。外键检查 0 处错误，删除请求会级联删掉它的头和事实，检测器按游标读取走主键。没有样本的结论能写入多条，同一个 `dedup_key` 只更新不重复。明细被丢时事实写不进去，小时花费仍能写。体积和速度见 15.4。没有测超过 10 万行的库、长期保留删除和磁盘写满。

请求 ID 用 `毫秒 << 10`，不用 `<< 20`。后者超出 JavaScript 的安全整数，浏览器会显示错误的 ID。

## 18. 价格与花费（`ft-cost`）

- 网关每 24 小时直接下载 LiteLLM 的公开价表（gzip，带 ETag），插件在本机换算成精简的形状再存盘。中间没有工作流，也没有单独的分支。
- 用 LiteLLM，因为只有它同时有 1 小时缓存写、各档位、低谷价和分层价。只收各家官方的现役文本模型，过了退役日的和过时的名字不收。
- 和正在用的比，差十倍以上、变成 0、少了原来有的价，就沿用旧价，等用户确认。
- 二进制内嵌一份，离线可用。`config.toml` 里的手写价格优先。
- 金额用整数。未知价格显示“未定价”，不显示 0。
- 计价在写线程上做，不占请求时间。去掉 `ft-cost` 后，用量照记，只是没有金额。

## 19. 管理 API 与界面

管理 API 前缀 `/admin/api/v1`，与数据面使用不同的密钥。

| 资源 | 操作 |
|---|---|
| `/config` | 读取、校验、按版本号更新、列出备份、回滚 |
| `/secrets` | 新增、替换、删除。只写不读，读取只返回末 4 位 |
| `/clients` | 新建、停用客户端密钥和检测密钥。完整密钥只在新建的响应里出现一次 |
| `/features` | 列出每个功能：状态、来源仓库、出错次数。开关写回 `config.toml` |
| `/requests` | 分页列表、SSE 实时流。详情里有每次尝试、选它的原因、跳过了谁、命中的规则，以及各功能交出的数据，例如四个方向的头和花费 |
| `/usage` | 按小时、模型、上游、客户端汇总，附各功能的汇总，例如花费和额度窗口 |
| `/health` | 各候选的冷却状态，手动解除 |
| `/facts`、`/findings` | 外部检测程序读事实、写结论。用**检测密钥**，它不能做其他任何事 |

功能的数据由 `FeatureView` 按编号合并进来，admin 不认识内容。去掉一个功能，对应的字段就消失，接口不报错。

“输入一个模型，预告会选谁”的 `/explain` 放到第二版。真实选路会先经过粘性和额度这些钩子，预告做不到完全一致。首版在每条请求里记下真实的选择原因，比预告更可靠。

界面共六页：概览、请求、渠道、模型、插件、设置。中文和英文，深色和浅色，手机可用。

- 概览只有四张图：花费、首 token 时间、网关自身耗时、缓存命中率。
- 请求页显示路由过程：试了谁、为什么失败、为什么换。旁边是往返头和检测结论。
- 功能页就是模块清单，每个模块一行，有开关和来源链接。
- 设置页管网络、访问密钥、数据和备份、外观、关于。
- 用 NSH TSX 写一份，网页打包成静态文件放在程序旁的 `ui/`，托盘面板打成单独的 `tray/elainahub-tray.exe`：点图标时启动，收起就退出，凭环境变量里的一次性口令登录。图标、菜单、通知由主程序管。网页首次打开约 1.5～2 MB [估计]。见 [plans/93-one-ui.md](plans/93-one-ui.md)。原定的 Svelte 5、不超过 150 KB 作废。

## 20. 安全

AI 网关是真实攻击目标。CISA 已知利用目录收录了 LiteLLM 的 4 个 CVE，LiteLLM 在 2026 年两次被投毒。

| 威胁 | 做法 |
|---|---|
| 恶意网页访问本机端口 | 所有路由检查 Host 白名单。推理接口拒绝所有带 Origin 的请求。管理接口只接受与 Host 完全同源的 Origin。`Origin: null` 一律拒绝。默认无 CORS。本机访问也要密钥 |
| 误暴露到公网 | 程序默认只监听 `127.0.0.1`。容器内必须监听 `0.0.0.0` 才能映射端口，所以示例一律写 `-p 127.0.0.1:8417:8417` |
| 默认口令 | 没有。首次启动生成随机管理密钥，在终端或容器日志里显示一次，只存哈希。丢失时用 `elainahub admin reset-key` 重置 |
| 客户端密钥泄漏 | 推理密钥永远不能调管理接口。每把密钥可限定模型，可单独停用 |
| 检测密钥泄漏 | 只能读事实和已脱敏的头、写结论。读不到正文、密钥和配置 |
| 网关密钥被转发给上游 | 凭据在入口就从请求里拆走，后面的模块看不到。放在 `Authorization`、`x-api-key`、`x-goog-api-key`、`x-elaina-key` 或 `?key=` 都一样。只有登录直通的候选会显式取回客户端自己的登录 |
| 代理失效暴露真实 IP | 代理不通就报错，不改走直连 |
| 上游重定向带走密钥 | 不跟随跨源重定向 |
| 上游地址指向内网 | 拨号时检查 IP。云元数据地址永远拒绝，私网地址需要该上游设 `allow_private = true` |
| 日志泄密 | 头按第 13 节分四档。`Authorization`、`x-api-key`、`Cookie` 的值永不落盘。错误信息和正文先过 `Redactor` 再存。读配置时，代理网址里的密码会被遮住 |
| 压缩炸弹 | 解压后的字节计入在途预算 |
| 远程执行 | 管理 API 不接受命令、脚本或文件路径 |
| 供应链 | 依赖白名单、版本锁定、更新冷却 7 天、Actions 固定到 commit |

`198.18.0.0/15` 默认放行。Clash 和 mihomo 的 fake-ip 模式会把域名解析到这个网段，拦截它会让使用透明代理的机器全部连不上。上游配置了代理时，DNS 由代理负责，只检查字面 IP。

## 21. 订阅账号

三家官方条款都禁止把订阅登录当通用 API 使用，原文和链接见 [06-perf-sec-ci.md](research/06-perf-sec-ci.md) 第 4 节。OpenAI 的条款写明 “Do not provide general-purpose API access for other tools or unrelated requests”。

| 方式 | 处理 |
|---|---|
| 官方 API 密钥、按密钥出售的编程套餐、本地模型 | 内置支持 |
| Claude Code 带自己的 claude.ai 登录，经网关访问 Anthropic | 内置支持，称为**登录直通** |
| Codex 带自己的 ChatGPT 登录，经网关访问 `chatgpt.com/backend-api/codex` | 内置支持，同样是登录直通。OpenAI 有[专门文档](https://learn.chatgpt.com/docs/enterprise/connect-to-a-gateway#sign-in-with-chatgpt-through-a-gateway)，只允许发往 OpenAI 自家推理 |
| 把订阅拿给其他客户端用 | 核心不做。你可以自己运行 CLIProxyAPI，在 elainahub 里它只是一个普通上游。这样隔离了代码，但不改变违反条款和封号的风险 |

登录直通的规则：

- 由 `features/cred-client-login` 实现，可以整个去掉。
- 上游配置写 `auth = "client"`，表示用客户端自带的凭据。这类上游的地址写死为官方主机，不能改。
- 这类候选只在三个条件同时成立时参与选择：协议相同、来自对应的官方客户端、请求里确实带着登录凭据。
- 客户端凭据只发给这类上游。它平时锁在 `ClientCredentials` 里，只有 `cred-client-login` 能取出，所以转移到别家时不需要“记得删除”。`ChatGPT-Account-ID`、`x-codex-turn-state` 和 `anthropic-beta` 里的 OAuth 值同样只在这类上游放行。
- 上游返回 401 或 403 时原样交给客户端，让它刷新登录。网关不冷却，也不停用。
- 网关不用它做后台探测。
- 凭据只在内存里经过，不存储、不写日志、不借给别的客户端。
- 使用登录直通时，网关自己的密钥放在 `x-elaina-key`，因为 `Authorization` 被客户端的登录占用。

OpenAI 的这份文档放在企业版目录下。个人套餐是否同样适用没有验证。真实登录不能放进 Actions，所以要等 v0.1 发布后，由你在自己的机器上确认。

## 22. 性能目标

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
| 全部功能打开比全部关闭，每个直通请求多花的 CPU 时间（进程内微基准） | 100 µs | 30 µs |
| 请求路径上的数据库访问 | 0 次 | 0 次 |
| 直通时每个分块的内存分配 | 0 次 | 0 次 |

功能的代价用进程内微基准判定，不用端到端延迟。公用 runner 的底噪允许到 0.5 ms，拿它去量 0.1 ms 的差值没有意义。端到端差值只报告，不作门槛。

实现手段：Tokio 工作线程默认不超过 2 个；提交后立即释放请求体；流式转发不解析 JSON，只在用量事件上解析；SQLite 缓存 4 MiB，关闭 mmap。构建参数见 [ci.md](ci.md) 第 6 节。

musl 自带的分配器在多核下慢，候选是 mimalloc。但一份第三方测试里，它的空闲内存是 60 MiB，自带的是 33 MiB，可能与 25 MiB 的线冲突。由 G1 实测决定。

## 23. 明确不做

| 不做 | 理由 |
|---|---|
| 多用户、计费、充值、签到 | 单用户项目，这是同类项目复杂度的最大来源 |
| 必须依赖 Postgres 或 Redis | 违背最低资源目标 |
| 语义缓存 | agent 每轮输入都不同。bifrost #7501 自报 66% 的近似问题答错 |
| 上下文压缩 | 三组独立测试没有发现稳定省钱，还可能破坏提示词缓存。想试可在客户端装 rtk |
| 内置 MCP 网关 | 与模型请求不在同一路径。需要时旁挂 agentgateway |
| WASM 或动态库插件 | 见 6.1。功能用编译期模块加运行时开关，检测可以用外部程序 |
| 写入或还原客户端配置 | 只做网关 |
| 指纹伪装、MITM、turn-state 注入、为躲风控换 IP | 条款和封号风险 |
| 内置订阅账号池 | 条款禁止。需要时把外部账号程序当普通上游 |
| 桌面程序 | 管理页用浏览器。托盘面板是单独的小程序，见 [plans/93-one-ui.md](plans/93-one-ui.md) |
| 默认遥测上报 | 不收集任何数据 |
