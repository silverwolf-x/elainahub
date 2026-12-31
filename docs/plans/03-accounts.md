# 03 多账号

## 用户看到什么
每个渠道下有一张账号表：名称、类型、邮箱与套餐、状态、5 小时和 7 天额度条、优先级、权重、在途/上限、今日请求与错误、最近错误。可新增、批量粘贴密钥、导入、登录、启停、删除、测试。同一家放多少个 Codex 或 Claude 账号都行。

## 别人怎么做，弱在哪
- sub2api `backend/ent/schema/account.go:41-140`（LGPL，只借想法）：字段最全，但为商业转售设计，带倍率、代理池、分组；状态散在十几列。
- gpt-load（MIT）`internal/scheduler/fair.go`：账号账本在一把全局锁里。
- codex-proxy-rs `selector/scheduling.rs:739-742`（Apache-2.0）：冷却键带凭据版本，换了密钥旧冷却自动失效。这点照做。
- v0.1：一个渠道一把密钥，没有账号概念。

## 选择
「渠道」回答怎么连，「账号」回答用谁的钱。一个渠道有 0 到多个账号，四种类型：`api_key`、`codex`、`claude`、`client_login`。单密钥渠道就是只有一个账号的渠道，没有第二条代码路径。计划的 `[[upstream.key]]` 扩成它。

**订阅账号的边界**：`codex` 账号只服务 Codex 客户端的 Responses 请求，`claude` 账号只服务 Claude Code 的 Messages 请求；不转协议，不改客户端标识，不伪装。界面在添加处写一句：「把订阅账号放进网关可能违反服务商条款，账号可能被封。」

## 数据
配置：`types.rs` 的 `AccountConfig`。运行状态与快照分开，改配置不清空：
```rust
pub struct Account {               // Arc，按 id 存在 accounts::Pool
    pub id: u32, pub version: u32, // 凭据变一次加一
    token: RwLock<Arc<HeaderSet>>, // 拼好的 Authorization 等头，请求只克隆 Arc
    pub cool_until: AtomicI64,     // 整个账号
    models: Mutex<Vec<ModelCool>>, // 账号加模型加操作，通常为空
    has_model_cool: AtomicBool,    // 空时不加锁
    pub inflight: AtomicU32, rpm: AtomicU64, // 分钟号和计数压在一个字里
    windows: Mutex<Vec<QuotaWindow>>, pub used: AtomicU16, // 最多 8 个窗口
    refresh: tokio::sync::Mutex<()>,         // 卡 05
}
```
`inflight` 用守卫对象加减，请求取消时也归还。

| 项 | 下界 | 计划 | 本方案 |
|---|---|---|---|
| 取账号状态 | O(1) | 锁内查表 | 候选里直接存 `Arc<Account>`，O(1)，不查表 |
| 每请求分配 | 0 | 未定 | 0 |
| 依赖 / 行数（估） | 0 | 0 / 计划无账号池 | 0 / 300 |

## 状态与额度
额度来自响应头（卡 56），重启后空着，等第一个响应。登录账号可点「刷新额度」查官方用量接口：Codex `GET chatgpt.com/backend-api/wham/usage`，Claude `GET api.anthropic.com/api/oauth/usage`（出处 pansy `subscription/codex.rs:713`、cc-switch `services/subscription.rs:480-640`，均 MIT）。两个接口没有公开文档，随时可能变。刷新后仍回 401 或 400、403 正文明示密钥失效的账号按 R31 冷却，其他查询失败只显示原因。

## 测试一个账号
登录账号：需要时刷新令牌，再查用量接口，不耗额度。API 密钥：先取模型列表，仍无法判断才发一个最小请求，按钮旁写明会计费。

## 失败路径
密钥解不开（换了 Windows 账户）：状态「密钥不可用，请重填」，其他账号照常。渠道没有可用账号：返回最早恢复时间。重复添加同一密钥：提示已存在，不重复建。删除账号时在途请求跑完；粘性绑定下次命中时发现无效即失效。

## 文件
`src/accounts/mod.rs`、`src/config/mod.rs`、`src/admin/mod.rs`、`ui/src/`。

## 验收（mock）
- 粘贴 20 行密钥（含空行、重复、`密钥,名称`）：得到正确条数和逐条原因。
- 三个账号，一个 401、一个 429、一个正常：请求成功，三者状态各自正确。
- `concurrency = 1` 时两个并发请求落在两个账号；客户端中途断开后在途归零。
- v0.1 的 `config.json` 升级后，每个渠道有一个账号，请求照常。

## 待你定
订阅账号是否允许别的客户端使用。默认不允许（计划 21 节）。打开的代价是更明显的违约和封号风险，而且官方会检查请求形状，不伪装多半会被拒。
