# v0.2 总设计

这份文档只做总览、对账和分工，细节都在 `docs/plans/` 的卡片里。依据是 `PLAN.md`、`architecture.md`、`features.md` 和用户后来的要求。凡是和计划做法不同的地方都标「改计划」。只有设计，没有实现；没有实测的数字都标「估」。

目标：补回 v0.1 悄悄漏掉的功能，再加上用户后来要的多账号、导入、轮询、粘性会话和插件化。**发布要等用户下令。**

## 1. 结论

- **写死的只有五样**：转发、选路、账号、存储、鉴权。其余是插件，能装、能关、能删；同一份源码既能当 DLL 用，也能改一行编译进主程序（卡 01、02）。
- **账号是一等公民**：一个渠道下任意多个 API 密钥、Codex 登录、Claude 登录或客户端自带登录，带额度、冷却、在途、上限（卡 03 到 06、09）。
- **一遍扫描、一个事件口、一条记录**：所有功能读同样的三样东西，不各自再扫一遍（第 4 节）。
- **不新增重依赖**：现有 76 个 crate。本设计加 `toml_edit`（+8）和代理支持（+3）。避开了 respan（+52）、`rusqlite`（+10）、HTTP/2（+8）、XChaCha20（+16）。数字由脚本按 crates.io 索引算出，近似值。

> **风险**：把订阅账号放进网关使用，可能违反服务商条款，账号可能被封。界面在登录和导入处固定显示这句话。

## 2. 和别的网关比

「有」指 03 号调研覆盖的 13 个网关里的情况。

| 功能 | 谁有 | v0.1 | 决定 | 卡或理由 |
|---|---|---|---|---|
| Messages、Responses、Chat 入站与直通 | 几乎全部 | 有 | 保留 | 07 |
| Gemini 直通 | 11 家 | 有 | 保留 | 07 |
| `count_tokens` | 10 家 | 部分：按普通请求转发，会拖累主对话冷却 | 现在 | 07，操作单独冷却 |
| `/responses/compact` | 10 家 | 部分，同上 | 现在 | 07、11 |
| 三种形状的 `/v1/models` | CPA、sub2api | 一种 | 现在 | 10 |
| embeddings、images 直通 | 多数 | 没有 | 现在：JSON 正文的两个端点只加路径，不解析用量 | 07 |
| audio、rerank、realtime | 约一半 | 没有 | 不做 | 编码场景用不到，realtime 是另一种协议 |
| Responses WebSocket | 约一半 | 没有 | 以后（计划第二版） | Codex 可用 SSE；要引入 WebSocket 库 |
| 协议互转 | 几乎全部 | 没有 | 现在 | 11、12 |
| 多密钥、多账号池 | 全部 | **没有** | 现在 | 03 |
| 账号导入、浏览器登录 | CPA、sub2api、gpt-load、cc-switch | **没有** | 现在 | 04 |
| 令牌自动刷新 | 同上 | **没有** | 现在 | 05 |
| 轮询、权重、优先级、按额度 | 多数 | 只有顺序 | 现在 | 06 |
| 粘性会话 | 多数 | **没有** | 现在 | 08 |
| 并发与每分钟上限 | sub2api、axonhub、new-api | 没有 | 现在，比计划提前 | 06 |
| 按错误类型冷却 | 多数 | 粗略，三档 | 现在，完整判定表 | 07 |
| 首字节前可换人 | cch、gpt-load | **没有，已核实缺陷** | 现在 | 07 |
| 虚拟模型、分层转移 | 多数 | 只有渠道内别名 | 现在 | 13 |
| 场景路由 | CCR、9router | 没有 | 现在 | 13 |
| 多把客户端密钥、模型限制 | 多数 | 一把 | 现在 | 14 |
| 客户端预算 | axonhub、new-api | 没有 | 现在，默认关，比计划提前 | 14 |
| 每渠道、每账号代理 | CPA、CPR、9router | 没有 | 现在 | 15 |
| 额度窗口 | 7 家 | 只有百分比字样 | 现在 | 56 |
| 花费与价格同步 | 多数 | 没有 | 现在 | 58 |
| 请求轨迹、每次尝试 | metapi、octopus | 只有次数 | 现在 | 06、52 |
| 失败正文 | 多数 | 没有 | 现在 | 59 |
| 降智检测 | CPR 插件 | 只比首个模型名 | 现在 | 54 起 |
| 请求重放 | 没有 | 没有 | 外部插件，待批 | 74 |
| 通知 | 5 家 | 没有 | 外部插件，待批；webhook 不做，单人桌面用不上 | 73 |
| 插件 | CCR、cc-switch、cpamp、GoModel | 没有 | 现在 | 01 |
| 配置备份回滚 | 多数 | 没有 | 现在 | 16 |
| 云同步 | cc-switch、metapi | 没有 | 以后（计划第二版） | 订阅令牌同步到两台机器会互相作废，要先想清楚 |
| 改写客户端配置 | cc-switch、9router | 没有 | 不做 | 计划 11.3，只给可复制片段 |
| Playground | 3 家 | 没有 | 不做 | 「测试账号」和重放已覆盖 |
| 手机、PWA | 5 家 | 没有 | 窄屏可用，不做安装 | 17 |
| MCP、skill 管理 | cc-switch、GoModel | 没有 | 不做 | 计划第 6 节 |
| 多用户、充值、支付 | new-api、sub2api | 没有 | 不做 | 单人软件 |
| 指纹伪装、轮换 IP、养号 | 若干 | 没有 | 不做 | 违约且没有尽头 |
| 语义缓存、上下文压缩、自动难度分级 | bifrost、headroom、CCR | 没有 | 不做 | 计划 features 第 3 节 |

## 3. 和计划对账

### 3.1 模块
24 个模块逐个的形态、默认值和卡片在 [02](plans/02-plugin-modules.md)。v0.1 的实际状态：

| 状态 | 模块 |
|---|---|
| 完全没有 | `agent-claude-code`、`agent-codex`、`cred-client-login`、`translate-respan`、`ft-signature`、`ft-reasoning-carry`、`ft-custom-tools`、`ft-cache-marks`、`ft-loss-report`、`ft-affinity`、`ft-scene`、`ft-empty-guard`、`ft-turnstate`、`ft-cost`、`ft-bodies`、`ft-limits`、`ft-key-budget`、`ft-lattice`、`ft-fingerprint`、`ft-anchor` |
| 只有一角 | `ft-quota-window`（百分比，无重置时间，不参与选路）、`ft-facts`（正文首个模型和用量）、`ft-headers`（两个方向，脱敏不全）、`ft-model-check`（只比首个名字） |

24 个都有去处，没有放弃的。第二版的五个里，`ft-limits` 和 `ft-key-budget` 提前，其余三个作为外部插件起步。

### 3.2 核心机制
| 机制 | v0.1 | 去处 |
|---|---|---|
| 一个字段的字节替换 | 有 | 性能分支保留 |
| 关闭自动解压 | 有 | |
| 判定结果是一个值 | 没有 | 07 `Decision` |
| 失败分类枚举 | 没有 | 07 |
| 从错误正文读恢复时间 | 没有 | 07 |
| 提交点 | **没有** | 07 |
| 别名、分组、转移链合一 | 部分 | 13 |
| 记下选择原因 | 没有 | 06 `Try.why`、`skipped` |
| 网址里的模型名和密钥 | 有 | 保留 |
| 结束事件后短等用量 | 没有 | 07：结束事件后最多再等 2 秒，客户端已收完 |
| 要求上游不压缩 | 有 | |
| 配置原子写、备份失败不保存 | 有原子写，没备份 | 16 |
| 厂商怪癖用数据写 | 没有，写在 `discover.rs` 里 | 15 |
| 有界队列只丢记录 | 有 | 68 |
| 字节预算、失败记录留额度 | 没有 | 68 |
| 失败批逐条重试 | 没有 | 68 |
| 头名宽匹配脱敏 | **没有，只认 6 个头名** | 53 |
| 中断也有记录 | 有 | |
| 钩子出错只停那个功能 | 没有 | 01 |
| 依赖方向双向检查 | 没有 | 改计划：插件是独立 crate，只依赖契约，编译器就是检查；不写 `xtask` |
| 热路径分配次数设上限 | 没有 | 验收时测，不进常驻测试 |
| 冷代码按体积优化、记录体积 | 只在构建摘要里写体积 | 保留体积记录；按包设优化级别等有数据再动 |
| 兼容表由测试生成 | 没有 | 改计划：手写在 11 卡，由一致性测试保证，不生成文档 |

## 4. 一个请求怎么走

```text
server   拆出凭据 → 认客户端密钥 → 边收正文边扫描（scan：模型、强度、会话…，一遍）
plugins  request：认客户端、场景改名、预算
route    按模型取层 → 可用账号 → 插件 pick（粘性、回避）→ 选一个
proxy    要等正文吗？直通且信息够：边收边发；转换或需要正文：收完再发
plugins  outbound：删会话状态 → 核心注入凭据 → 发送
tap      分帧；首个内容前扣住；出错 → rules 判定 → 冷却、换人、重放
plugins  end：空回复改判、粘性写入
store    写线程：parse 解析一次 → redact → 插件 record（事实、头、检测、花费、正文）→ 一批一个事务
```

核心路径：时间 O(正文字节 + 响应字节 + 账号数)，额外空间 O(正文引用)。指标照计划 22 节：1 KB 直通附加延迟中位数 ≤ 0.25 ms，全部功能打开多花的 CPU ≤ 100 µs，其中插件框架自身 ≤ 1.5 µs。

**算过的下界和选择**（本机，C 或 Node，三轮取稳定值；Rust 上会不同）：

| 项 | 实测 | 用在哪里 |
|---|---|---|
| 152 次间接调用 | 257 ns | 插件不做两套分发 |
| 1.05 MB 正文按引号扫完 | 198 到 246 µs | 需要全文时的代价可接受 |
| SHA-256 8 KiB | 2.5 µs | 会话哈希、密钥查表 |
| SQLite 基础日志加尝试行 | 281.5 字节/请求，9.3 到 9.6 µs | 写线程，不在热路径 |
| 同样字段的变长整数日志 | 53.7 字节/请求，约 0.1 µs | 见第 6 节第 1 条 |

## 5. 模块之间的签名

共享类型在 `src/types.rs` 的「v0.2 契约」一节，插件契约在 `sdk/src/lib.rs`。S0 之后要改它们先报协调者；A4 只往 `sdk` 里加外壳和 `plugin!` 宏。

```rust
// scan.rs（A1）
pub struct Scan;                                     // 增量，每字节看一次
impl Scan {
    pub fn feed(&mut self, chunk: &[u8]);
    pub fn model(&self) -> Option<(&str, Range<usize>)>;   // 见到就有，不必等完
    pub fn facts(&self) -> ReqFacts;                       // finish 之后完整
    pub fn finish(&mut self) -> Result<(), &'static str>;  // 顶层 model 重复时报错
}
// tap.rs（A1）
pub enum Gate { Hold, Commit, Error(Bytes), Empty }
impl Tap { pub fn feed(&mut self, chunk: &Bytes) -> Gate; pub fn into_events(self) -> (Vec<Bytes>, bool); }
// rules.rs（A1）
pub struct Seen<'a> { pub status: u16, pub headers: &'a HeaderMap, pub body: &'a [u8], pub lost: Option<Lost>, pub op: u8, pub kind: AccountKind }
pub fn classify(seen: &Seen<'_>) -> Decision;
// route.rs（A2）
impl Routes { pub fn build(cfg: &Config, pool: &Pool) -> Result<Routes, String>; pub fn find(&self, p: Protocol, model: &str) -> Option<&Route>; }
impl Route { pub fn next(&self, q: &Query, tried: &[u32], plugins: &Plugins, now_ms: i64) -> Result<Pick, i64>; }  // Err 是最早恢复时间
pub struct Pick { pub account: Arc<Account>, pub channel: Arc<Channel>, pub model: Arc<str>, pub protocol: Protocol, pub why: &'static str, pub guard: InFlight }
// accounts.rs（A2）
impl Pool {
    pub fn punish(&self, a: &Account, c: &Channel, model: &str, op: u8, d: &Decision, started_ms: i64);
    pub fn succeed(&self, a: &Account, c: &Channel, model: &str, op: u8, headers: &HeaderMap);
    pub async fn auth(&self, a: &Account) -> Result<Arc<HeaderSet>, AuthError>;       // 需要时刷新，至多 10 秒
    pub async fn renew(&self, a: &Account, seen_version: u32) -> Result<(), AuthError>; // 401 之后
    pub fn views(&self, channel: u32) -> Vec<AccountView>;
}
// oauth.rs、import.rs（A2）
pub async fn start_login(kind: AccountKind, client: &HttpClient) -> Result<Login, String>;
pub fn parse_import(text: &str) -> Vec<Result<(AccountKind, Secret), String>>;
// upstream.rs（A2）
impl Upstreams { pub fn client(&self, proxy: &str) -> Result<HttpClient, String>; }
// plugins.rs（A4）
impl Plugins {
    pub fn request(&self, req: &mut RequestState) -> Option<Reply>;
    pub fn pick(&self, req: &RequestState, all: &[elaina_plugin::Candidate]) -> Advice;   // 首选与回避位图
    pub fn outbound(&self, a: &AttemptState, headers: &mut HeaderMap) -> Result<(), String>;
    pub fn head(&self, a: &AttemptState, status: u16, headers: &HeaderMap, in_stream: bool);
    pub fn end(&self, a: &AttemptState, outcome: u8, rule: u8) -> bool;                    // true：换下一个
    pub fn converter(&self, from: Protocol, to: Protocol) -> Option<Converter>;
    pub fn record(&self, r: &Parsed, tx: &Tx) -> Vec<PluginError>;                         // 写线程
    pub fn needs_body(&self) -> bool;
}
// store.rs、sqlite.rs、redact.rs、parse.rs（A3）
impl Store { pub fn submit(&self, r: RequestRecord); pub fn read<T>(&self, f: impl FnOnce(&Db) -> Result<T, DbError>) -> Result<T, DbError>; }
pub fn redact(headers: &HeaderMap, known: &Secrets, side: Side) -> Vec<(String, String)>;
// config.rs、secrets.rs（A5）
impl Config { pub fn load(dir: &Path) -> Result<Config, String>; pub fn edit(&mut self, revision: u64, set: &Map<String, Value>) -> Result<(), EditError>; }
impl Secrets { pub fn get(&self, name: &str) -> Option<Secret>; pub fn put(&self, name: &str, s: Secret) -> io::Result<()>; } // 落盘成功才返回
```

## 6. 需要用户定夺

已按默认值往下做，不等答复；改主意时只动对应的卡。

| # | 冲突或选择 | 默认 | 另一种 | 代价 |
|---|---|---|---|---|
| 1 | 计划要 SQLite，用户又要最少磁盘 | 系统自带 `winsqlite3.dll`，不加依赖 | 自制追加日志 | 每请求 281 对 54 字节。每天 1,000 次、90 天是 25 MB 对 5 MB；自制要自己写查询、游标和更新 |
| 2 | 计划用 respan 转换，用户又要少依赖 | 移植 pansy 的 MIT 代码 | respan 加补丁 | 自己多维护约 2,400 行（估），对 52 个 crate |
| 3 | 计划约 33 个 crate、八个 Rust 钩子，用户又要 DLL 插件 | 一个核心 crate、一个契约 crate、每插件一个小 crate | 只静态 | DLL 崩溃会带走进程；多约 130 行（估） |
| 4 | 计划否决动态库 | C 函数表 | WASM | 隔离更好，但多 14 到 64 个 crate，逐块拷贝 |
| 5 | 计划要 HTTP/2 | 只用 HTTP/1.1 | 打开 | 多 8 个 crate，少几次握手 |
| 6 | 计划用 XChaCha20 加主密钥 | DPAPI | 照计划 | 换电脑或 Windows 账户要重填密钥；对 16 个 crate |
| 7 | 客户端密钥只显示一次 | 可随时查看 | 照计划 | 忘了只能重建 |
| 8 | 订阅账号给其他客户端用 | 不允许 | 允许 | 封号风险明显上升，且不伪装多半被拒 |
| 9 | 用官方 client_id 登录 | 用 | 不做浏览器登录 | 未经两家许可；不用就只能走登录直通 |
| 10 | 计划在 Linux、macOS 和容器上也能跑 | 只做 Windows | 恢复跨平台 | DPAPI、`winsqlite3`、窗口都要另写一套 |

## 7. 顺序与分工

同一时刻至多 5 个写代码的 agent，文件互不相交，`proxy.rs` 任何时候只有一个主人。每一步结束：合并、触发一次构建、由**没写过这部分代码的 agent** 按卡片验收，全过才进下一步。W0 到 W8 的内容已并入下表。

**S0 骨架（1 个 agent，串行）。** 前提：性能分支已合入。
建工作区和空文件，把第 5 节的签名、卡 16 的配置结构、写线程交给插件的 `Parsed` 落成能编译的最小实现，v0.1 行为不变；`types.rs` 的旧类型换成新类型；补上 `build.yml` 的 `sdk/**`、`plugins/**`、`channels/**` 路径过滤；`build.rs` 生成插件登记表和预设表。一次构建里顺带试链 `winsqlite3` 和编译 `sdk`。同时先修两个已核实的缺陷：**落盘前按宽匹配脱敏**（53 的规则），**换渠道时删 `x-codex-turn-state`**（07）。
验收：现有流程测试通过，warning 为 0；假密钥放进 30 种头名后数据目录搜不到。

**S1 核心（5 个并行）**
| agent | 文件 | 卡 | 验收要点 |
|---|---|---|---|
| A1 转发 | `proxy.rs upload.rs scan.rs tap.rs rules.rs server.rs tests/flow.rs` | 07、09、52 的扫描与事件口 | **第三个缺陷：提交点**。07 全部条目 |
| A2 账号 | `route.rs accounts.rs oauth.rs import.rs upstream.rs channels/ discover.rs` | 03 到 06、13、15 | 刷新单飞、策略、代理不直连 |
| A3 存储 | `sqlite.rs store.rs parse.rs redact.rs` | 51、53 脱敏、68 | 写线程停 10 秒请求不受影响；强杀不坏库 |
| A4 插件 | `plugins.rs sdk/ plugins/sample/` | 01 | 01 的九条 |
| A5 配置与接口 | `config.rs secrets.rs admin.rs lib.rs main.rs` | 14、16、17 的接口 | 升级、409、崩溃安全 |

**S2 插件与界面（5 个并行，`proxy.rs` 仍归 A1 的续任，只修合并问题）**
| agent | 文件 | 卡 |
|---|---|---|
| B1 转换 | `plugins/translate/ plugins/ft-loss-report/ THIRD_PARTY_NOTICES.md` | 11、12 |
| B2 选路类 | `plugins/{agent-claude-code,agent-codex,ft-affinity,ft-scene,ft-turnstate,ft-quota-window,ft-empty-guard,ft-key-budget}/` | 08、10、13、14、55 到 57 |
| B3 记录类 | `plugins/{ft-facts,ft-headers,ft-model-check,ft-cost,ft-bodies,cache-check}/ assets/prices.json .github/workflows/prices.yml examples/detector.py` | 52 到 54、58、59、65 |
| B4 界面 | `src/ui.html`（或原生界面分支的对应目录） | 17 及各卡的「用户看到什么」 |
| B5 集成 | `proxy.rs admin.rs tests/` | 对比页接口、隐藏提示词重测、真实客户端在 Actions 里跑通（64、67，计划 PR 14） |

S1 里 A5 保留 v0.1 的旧接口，界面照常能用；B4 换完界面后由 B5 删掉旧接口。
计划的 19 个第一版模块到 S2 结束全部就位。

**S3 外部插件（2 到 3 个并行）。** `ft-lattice`、`ft-fingerprint`、`ft-anchor`、`probe`（60 到 62、66）；待批的 `bill-check`、`quota-forecast`、`notify`、`replay`（71 到 74）。安装包和便携包带上 `plugins/*.dll`，默认不启用。
**S4 加固（计划 PR 18）。** 全部功能打开重跑性能指标；架构 20 节逐条攻击；5 小时压测；全仓库审查。然后等用户下令发布。

### 常驻测试（共 7 个，上限 10）
1. 端到端流程（扩充：脱敏、`turn-state` 隔离、提交点）。2. 选路随机不变量。3. 令牌刷新单飞与先落盘。4. 转换一致性表。5. 配置升级与崩溃安全写入。6. 花费归一化。7. 样例插件 DLL 与内置行为一致。
现有的存储单元测试在 S1 由 A3 删除，它测的是被替换的格式。

## 8. 没有验证的

- `sdk/src/lib.rs` 和 `types.rs` 新增部分没有编译过（按要求没有触发构建）。
- `winsqlite3` 在 runner 上能否链接；各依赖对 exe 体积和构建时间的影响。
- 官方登录、刷新、用量接口的参数来自其他项目源码，没有真实账号试过。
- Codex 的模型目录字段、是否发压缩正文、是否接受 SSE 注释行。
- `hyper-util` 是否支持到代理本身的 TLS；请求库能否区分新旧连接断开（R11 与 R16）。
- 行数全是估计。
