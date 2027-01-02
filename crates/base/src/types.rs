//! 模块之间共享的类型。序列化形状就是管理 API 的契约。
use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use hyper::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::plugins::Plugins;
use crate::said::Said;
use crate::store::cost::{CostCounts, CostState};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum Protocol {
    Chat = 0,
    Responses = 1,
    Messages = 2,
    Gemini = 3,
}

impl Protocol {
    pub const ALL: [Protocol; 4] = [Self::Chat, Self::Responses, Self::Messages, Self::Gemini];
}

/// 一个协议端点的发现结果。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Availability {
    Yes,
    No,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Endpoint {
    pub protocol: Protocol,
    pub status: Availability,
    /// 完整前缀。拼上客户端路径里 `/v1`（Gemini 是 `/v1beta`）之后的部分就是上游地址。
    pub prefix: String,
    /// 判定依据，给人看。
    pub reason: Said,
    /// 用户在配置里写的，不是探测出来的。
    #[serde(default)]
    pub manual: bool,
}

/// 一个端点前缀对模型原生联网搜索的明确声明。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebSearchModels {
    pub prefix: String,
    pub models: BTreeMap<String, bool>,
}

/// 交给转换器的候选能力。没有结论时不传这一项。
#[derive(Serialize)]
pub struct WebSearchSupport {
    pub supported: bool,
    pub source: &'static str,
    pub max_uses: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Discovery {
    pub base_url: String,
    /// 服务商标识，由域名和模型名推断：deepseek、openai、codex、anthropic、gemini、other。
    pub vendor: String,
    pub endpoints: Vec<Endpoint>,
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages_web_search: Option<WebSearchModels>,
    /// 检测时查到的余额，或没查到的原因。
    pub quota: Vec<Said>,
    pub latency_ms: Option<u32>,
    pub checked_at_ms: i64,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// 未命中缓存的输入。
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// `cache_write` 里按 1 小时计价的部分。
    pub cache_write_1h: u64,
    /// 含推理。
    pub output: u64,
    pub reasoning: u64,
}

impl Usage {
    /// 全部输入，含缓存。
    pub fn context(&self) -> u64 {
        self.input.saturating_add(self.cache_read).saturating_add(self.cache_write)
    }
}

/// 上下文压缩是谁做的。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CompactKind {
    /// 客户端让模型写一段摘要。
    Prompt = 0,
    /// 原厂压成密文。
    Remote = 1,
    /// 原厂在回答途中压了一次。
    Inline = 2,
}

impl CompactKind {
    pub const ALL: [CompactKind; 3] = [Self::Prompt, Self::Remote, Self::Inline];
}

/// 压缩前后的 tokens。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
pub struct Compact {
    pub kind: CompactKind,
    /// 送去压缩的全部输入，含缓存。
    pub before: u64,
    /// 摘要的输出。
    pub out: u64,
    /// 这条请求没成功。读和推给界面时按结果判断。
    pub failed: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Search {
    /// 独立搜索算 1；对话里是回复中实际发生的次数。
    pub count: u32,
    /// 只有独立搜索会失败；对话里记下的搜索已经发生过。
    pub failed: bool,
}

impl Search {
    pub fn of(op: u8, count: u32, ok: bool) -> Option<Search> {
        if op == elaina_plugin::operation::ALPHA_SEARCH {
            Some(Search { count: 1, failed: !ok })
        } else {
            (count > 0).then_some(Search { count, failed: false })
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RequestView {
    pub search: Option<Search>,
    /// 最后一次尝试走的是上游 WebSocket。
    pub upstream_ws: bool,
    pub id: u64,
    pub time_ms: i64,
    pub protocol: Protocol,
    pub task_query: bool,
    /// 独立搜索接口 `/alpha/search`。`protocol` 记的是 Chat（选账号用），界面另列。
    pub search_api: bool,
    pub channel: String,
    pub model: String,
    pub reported_model: String,
    pub model_mismatch: bool,
    pub status: u16,
    pub attempts: u32,
    pub stream: bool,
    pub aborted: bool,
    pub gw_us: u32,
    /// 从收到请求到首个有效内容交给客户端，含选路、重试和转换。没交出内容、或不是流式的为空。
    pub ttft_ms: Option<u32>,
    #[serde(flatten)]
    pub generation: Generation,
    /// 从收到请求到交出最后一段响应，或失败、取消。
    pub duration_ms: u32,
    pub usage: Usage,
    /// 一句 `Said`，没有错误时是空串。
    pub error: Value,
    /// 谁发的：`client`、`plugin`、`probe`、`hidden`、`test`。
    pub origin: String,
    /// 代发它的插件。别人发的是空的。
    pub plugin: String,
    /// 用的哪个访问密钥。网关自己发的是空的。
    pub key: String,
    /// 客户端程序，取自 `user-agent`，去掉版本。没有写时为空。
    pub client: String,
    /// 请求的类别，写法见 `scan::CLASSES`。
    pub class: &'static str,
    pub compact: Option<Compact>,
    /// `ok`、`empty`、`error`、`canceled`、`incomplete`。
    pub result: &'static str,
    /// 最后一次尝试的渠道和账号。0 表示没有选出来，或渠道还没有保存。
    pub channel_id: u32,
    pub account_id: u32,
    /// 当时的账号名。
    pub account: String,
    /// 最后一次尝试发出的模型名和接口。没有发给任何上游时为空。
    pub upstream_model: String,
    pub upstream_protocol: Option<Protocol>,
    /// 上游怎么回的。没有收到响应头时为空。
    pub transport: Option<Transport>,
    /// 下面几项 `None` 是不知道，空串是客户端没有写。
    pub effort: Option<String>,
    pub effort_sent: Option<String>,
    pub tier: Option<String>,
    /// 上游回报的档位。没有回报时为空。
    pub tier_used: Option<String>,
    /// 客户端自己带来的会话编号的 HMAC，十六进制。用开头几句话算出来的不给。
    pub session: Option<String>,
    /// 官方价折合多少美元，由 `cost` 填。没算出来时为空。
    pub cost_usd: Option<f64>,
    pub cost_state: CostState,
    pub cost_pending: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_peak: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_over: Option<u64>,
}

/// 查花费的设置。密钥本身不给，只说有没有。
#[derive(Serialize, Clone, Debug)]
pub struct SpendView {
    pub has_key: bool,
    pub credit: f64,
    pub credit_day: u8,
    pub credit_since: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ChannelView {
    pub id: u32,
    pub name: String,
    /// 渠道自己的开关。所在站点关着时，它开着也不参与选路。
    pub enabled: bool,
    pub strategy: Strategy,
    pub sticky: bool,
    /// Responses 接口走上游 WebSocket。
    pub websocket: bool,
    /// 渠道自己写的值；空的是跟全局。
    pub own_strategy: Option<Strategy>,
    pub own_sticky: Option<bool>,
    pub own_stream_timeout: Option<u32>,
    pub own_first_timeout: Option<u32>,
    /// 代理里的密码已遮住。
    pub proxy: String,
    pub accounts: Vec<AccountView>,
    /// 官方 Anthropic 渠道才有。
    pub spend: Option<SpendView>,
    pub discovery: Discovery,
    /// `discovery.models` 是手写的列表，盖过自动发现。
    pub models_written: bool,
    /// 配置里手动标明的联网搜索能力；自动发现的那份在 `discovery.messages_web_search`。
    pub web_search: std::collections::BTreeMap<Protocol, WebSearchModels>,
    /// 客户端模型名到上游模型名。
    pub aliases: std::collections::BTreeMap<String, String>,
    pub base_url: String,
    /// 预设名。空串表示没有用预设。
    pub preset: String,
    /// 生效的原生 Responses 压缩能力，渠道声明优先于预设。
    pub compact: Availability,
    pub allow_private: bool,
    /// 隐藏提示词的检测记录，带结论文字和今日影响。
    pub hidden: Vec<Value>,
    /// 检测到哪一步了。空的是测完了，或不用检测。
    pub check: Option<Check>,
}

/// 站点导入到哪了，按密钥数。
#[derive(Default, Serialize)]
pub struct Importing {
    pub done: usize,
    pub total: usize,
    pub failed: usize,
    /// 用户叫停了，不再开新的。
    #[serde(skip)]
    pub stop: bool,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct Check {
    /// waiting、running、failed。
    pub state: &'static str,
    /// 用哪个账号的密钥测的。
    pub account: u32,
    /// 上次没成的原因，和它的说明。
    pub cause: Option<Fault>,
    pub reason: Option<Said>,
    /// 什么时候自动再试（毫秒时间戳）。0 表示不会。
    pub retry_ms: i64,
}

/// 渠道用不了是哪一类原因。同一类的渠道并成一条横幅，界面也按它判断，不认文字。
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    Key,
    Address,
    /// 哪个代理，不含账号密码。
    Proxy(String),
    Unreachable,
    /// 模型列表暂时读不到。
    List,
    /// 网关自己的问题：存不下、内部出错。
    Internal,
}

#[derive(Clone, Default, Debug, Serialize)]
pub struct Counters {
    /// 日志现在写不进去的原因。
    pub error: Option<Said>,
    pub dropped: u64,
    pub write_errors: u64,
    pub truncated_bytes: u64,
    pub disk_bytes: u64,
}

/// 同一渠道里优先级相同的账号怎么挑。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    /// 轮流，最久没轮到的先用。
    #[default]
    RoundRobin,
    Random,
    /// 剩余额度最多的先用。没有额度数据的按 50% 算。
    MostLeft,
    /// 正在进行的请求最少的先用。
    LeastBusy,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    ApiKey,
    /// ChatGPT 登录。后端只有 Responses，别家协议的请求转换后用它。
    Codex,
    /// claude.ai 登录。后端只有 Messages，别家协议的请求转换后用它。
    Claude,
    /// 客户端自带的登录，网关不保存。
    ClientLogin,
}

/// 配置文件里的一个账号。密钥只有引用。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountConfig {
    pub id: u32,
    pub label: String,
    pub kind: AccountKind,
    /// `secret:名字` 或 `env:变量`。`ClientLogin` 为空。
    #[serde(default)]
    pub secret: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// 小的先用，只在渠道内部比。
    #[serde(default)]
    pub priority: u16,
    /// 同时进行的请求上限。0 表示不限。
    #[serde(default)]
    pub concurrency: u32,
    /// 每分钟请求上限。0 表示不限。
    #[serde(default)]
    pub rpm: u32,
    /// 覆盖渠道的代理。空串表示沿用渠道的。
    #[serde(default)]
    pub proxy: String,
    /// 只给这个账号加的头。
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    /// 用户自己写的备注。
    #[serde(default)]
    pub note: String,
}

fn yes() -> bool {
    true
}

/// 解开后的凭据。只在账号模块和注入凭据的那一步出现。
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Secret {
    ApiKey(String),
    OAuth(OAuthTokens),
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTokens {
    pub access: String,
    pub refresh: String,
    pub expires_at_ms: i64,
    /// ChatGPT 的 account_id，或 Anthropic 的 account uuid。导入去重靠它。
    pub subject: String,
    pub email: String,
    pub plan: String,
    /// 刚导入时那个刷新令牌的摘要。刷新之后靠它认出同一个文件又导入了一次。
    #[serde(default)]
    pub origin: String,
}

/// 账号为什么停用。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// 刷新令牌被另一个程序用过。
    Reused,
    Revoked,
    Expired,
    /// 上游连续拒绝账号凭据。
    Refused,
    /// 账号被限制或封停。
    Banned,
}

impl Cause {
    pub fn say(self) -> Said {
        Said::new(match self {
            Cause::Reused => "reason.reused",
            Cause::Revoked => "reason.revoked",
            Cause::Expired => "reason.expired",
            Cause::Refused => return Said::rule(31),
            Cause::Banned => "reason.banned",
        })
    }
}

/// 停用记录里界面要用的部分。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub cause: Cause,
    pub at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AccountStatus {
    Ready,
    Disabled,
    /// 达到并发或每分钟上限。
    Full,
    Refreshing,
    Cooling {
        until_ms: i64,
        rule: u8,
        reason: Said,
    },
    /// 刷新令牌失效，要重新登录。
    NeedsLogin {
        reason: Said,
        #[serde(flatten)]
        stop: Option<Stop>,
    },
    /// 上游明确说账号被限制或停用。
    Restricted {
        reason: Said,
        #[serde(flatten)]
        stop: Option<Stop>,
    },
}

/// 上游自报的一个额度窗口。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindow {
    /// 整份窗口额度折合的美元金额。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_usd: Option<f64>,
    /// 金额来源标明自估、借值、下界或待估。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_source: Option<String>,
    /// 上游报告的已用百分数，统一保留六位小数。
    #[serde(skip)]
    pub used_percent: f64,
    /// `5h`、`7d`，或上游给的名字。
    pub label: String,
    pub used_permille: u16,
    /// 0 表示不知道。
    pub reset_at_ms: i64,
    pub seen_at_ms: i64,
}

/// 账号的一部分暂时不能用：某个地址，或某个模型。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LimitView {
    /// 给人看的范围。
    pub what: Said,
    pub until_ms: i64,
    pub rule: u8,
    pub reason: Said,
}

/// Codex 账号手里的额度重置券。
#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
pub struct ResetCredits {
    pub available: u64,
    /// 最早到期的一张。
    pub expires_ms: Option<i64>,
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct AccountView {
    pub id: u32,
    pub label: String,
    pub note: String,
    pub kind: AccountKind,
    /// API 密钥的末 4 位。登录账号为空。
    pub key_tail: String,
    pub email: String,
    pub plan: String,
    pub enabled: bool,
    pub priority: u16,
    pub concurrency: u32,
    pub rpm: u32,
    /// 代理里的密码已遮住。
    pub proxy: String,
    pub status: AccountStatus,
    /// 只影响一部分请求的冷却，整个账号仍可用。
    pub limited: Vec<LimitView>,
    /// 要让用户知道的问题，比如令牌没能保存。
    pub notice: Vec<Said>,
    pub windows: Vec<QuotaWindow>,
    /// 用密钥的账号查到的余额。还没查过是空。
    pub balance: Option<crate::accounts::balance::Balance>,
    /// 查的是限额窗口（登录账号和官方 Anthropic 密钥），其余查余额。
    pub plan_quota: bool,
    /// 最近一次查限额的时间（0 是还没查过），和没查到或没返回限额的原因。
    pub usage_checked_ms: i64,
    pub usage_error: Option<Said>,
    /// 订阅到期时间和重置券。查不到是空，不当成 0。
    pub plan_expires_ms: Option<i64>,
    pub reset_credits: Option<ResetCredits>,
    pub inflight: u32,
    pub token_expires_at_ms: Option<i64>,
    pub last_error: Option<Said>,
    pub last_used_ms: i64,
    /// 另外要带的请求头。值已遮住，原样交回来就是不改。
    pub headers: std::collections::BTreeMap<String, String>,
    /// 最近几次成没成，新的在后。
    pub recent: Vec<bool>,
}

/// 冷却落在哪里。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    None,
    /// 渠道加协议地址。
    Endpoint,
    /// 地址加上游模型。
    Route,
    Account,
    /// 账号、上游模型和操作。
    AccountModel,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Next {
    /// 原样交给客户端。
    Stop,
    Candidate,
    Route,
    Endpoint,
    /// 剥掉加密推理后同一候选重试，全程至多一次。
    StripOnce,
    /// 刷新登录后同一账号重试，全程至多一次。
    RefreshOnce,
    /// 同一账号改用新写法压缩，全程至多一次。
    CompactOnce,
    /// 暂态失败。先试原候选，额度用完后按失败范围换候选。
    Retry,
}

/// 判定表的一行结果。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Decision {
    /// 61 对应 R61。
    pub rule: u8,
    pub scope: Scope,
    pub next: Next,
    /// 上游明确给出的恢复时间。`None` 时按表里的基数和上限退避。
    pub until_ms: Option<i64>,
}

/// 请求正文一遍扫描得到的事实。
#[derive(Clone, Debug, Default)]
pub struct ReqFacts {
    pub effort: Option<Box<str>>,
    pub tier: Option<Box<str>>,
    pub top_p: Option<f64>,
    /// 0 表示不知道。
    pub session: u64,
    /// 编号是客户端自己带来的。否则是用开头几句话算的，只用来选账号。
    pub session_known: bool,
    /// 正文前 4 KiB 的 HMAC 前 64 位。不足 4 KiB 为 0。
    pub prefix: u64,
    /// 这是一次压缩请求。边答边压的要看响应，不在这里。
    pub compact: Option<CompactKind>,
    /// 正文里字符串值的字节数，不含图片、文件和密文。上游没给用量时估输入用，不入库。
    pub text_bytes: u64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    #[default]
    Http,
    Sse,
}

/// 输出速率的分子和分母：`gen_ms` 是最后一次尝试从发给上游到上游说完的时间，`gen_tokens` 是它的输出（含推理）。
/// 不算速率的两个都是 0，见 `store` 的 `rate`。
#[derive(Clone, Debug, Default, Serialize)]
pub struct Generation {
    pub gen_ms: u32,
    pub gen_tokens: u64,
}

/// 相对请求到达的原始毫秒。
#[derive(Clone, Debug, Default, Serialize)]
pub struct AttemptTiming {
    pub sent_ms: Option<u32>,
    pub first_byte_ms: Option<u32>,
    pub first_content_ms: Option<u32>,
    pub first_text_ms: Option<u32>,
    pub last_output_ms: Option<u32>,
    pub upstream_end_ms: Option<u32>,
    pub cleanup_ms: Option<u32>,
    /// 上游压缩过，网关已经解开。
    #[serde(skip)]
    pub decoded: bool,
    pub unknown_event: Option<Box<str>>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum HeaderSend {
    NotSent = 0,
    #[default]
    Unknown = 1,
    Http = 2,
    Websocket = 3,
    ReusedWebsocket = 4,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HeaderTrace {
    pub send: HeaderSend,
    pub ws_request: Vec<(String, String)>,
    pub ws_response: Vec<(String, String)>,
}

/// 热路径交给写线程的一次尝试。写线程解析后得到 `AttemptFacts`。
#[derive(Clone, Debug)]
pub struct Try {
    pub seq: u32,
    pub channel_id: u32,
    pub account_id: u32,
    pub channel: Arc<str>,
    pub account: Arc<str>,
    pub protocol: Protocol,
    pub transport: Transport,
    pub model_sent: String,
    /// `model_sent` 归到的官方名，计价用它。
    pub official: Option<Arc<str>>,
    /// 0 表示没有收到响应头。
    pub status: u16,
    pub started_ms: i64,
    pub duration_ms: u32,
    pub ttft_ms: Option<u32>,
    pub timing: AttemptTiming,
    pub rule: u8,
    pub error: Option<Said>,
    /// 为什么选它，是语言文件里 `attempt.` 开头的键。
    pub why: &'static str,
    pub body_bytes: u64,
    /// 准备发给上游的头。写线程脱敏后才入库。
    pub req_headers: HeaderMap,
    pub head_send: HeaderSend,
    pub ws_head: Option<(HeaderMap, HeaderMap)>,
    pub res_headers: HeaderMap,
    /// 元数据与结束事件的切片，至多 8 条、256 KiB。
    pub events: Vec<Bytes>,
    pub interaction: Option<Box<crate::store::parse::InteractionUsage>>,
    /// 流里收到的文字、思考和工具参数有多少 UTF-8 字节。上游没给用量时估输出用，不入库。
    pub received: u64,
    /// 流里发生的网页搜索次数。非流式的由写线程从正文里数。
    pub searches: u32,
    pub partial: bool,
    pub losses: Vec<Box<str>>,
    /// 这次走的是上游 WebSocket。
    pub upstream_ws: bool,
    /// 连接编号，进程内递增，0 是没有。
    pub ws_conn: u64,
    /// 退回 HTTP 的原因，取值见 `ws::FALLBACK_*`，0 是没退回。
    pub ws_fallback: u8,
    pub ws_error: Option<String>,
}

#[derive(Clone, Default, Debug, Serialize)]
pub struct AttemptFacts {
    pub transport: Transport,
    pub upstream_ws: bool,
    pub ws_conn: u64,
    pub ws_fallback: u8,
    pub ws_error: Option<String>,
    pub model_sent: String,
    pub model_hdr: Option<String>,
    pub model_first: Option<String>,
    pub model_last: Option<String>,
    pub effort_sent: Option<String>,
    pub effort_reported: Option<String>,
    pub tier_sent: Option<String>,
    pub tier_reported: Option<String>,
    pub top_p_sent: Option<f64>,
    pub top_p_reported: Option<f64>,
    pub reasoning_tokens: Option<u32>,
    pub cache_read: Option<u64>,
    pub finish: Option<String>,
    pub fallback: Option<String>,
    pub safety: Option<String>,
    pub system_fingerprint: Option<String>,
    pub upstream_request_id: Option<String>,
    pub ttft_ms: Option<u32>,
    pub body_bytes: u64,
    /// 0 完整，1 有事件没留全，2 响应压缩过，读不了。
    pub partial: u8,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageState {
    Complete,
    Partial,
    #[default]
    Missing,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    Mismatch {
        field: String,
        sent: String,
        reported: String,
    },
    DeclaredFallback {
        from: String,
        to: String,
    },
    Drift {
        metric: String,
        before: f64,
        after: f64,
    },
    Signal {
        kind: String,
        detail: String,
    },
    /// 指纹这类闭集排名，分数高的在前。
    Ranking {
        top: Vec<Ranked>,
        challenges: u32,
        built_at: String,
    },
    NoEvidence,
    Insufficient,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ranked {
    pub model: String,
    pub score: f64,
}

impl Verdict {
    /// 形状对、但内容不能收的，说出原因。
    pub fn check(&self) -> Result<(), Said> {
        const MOST: usize = 50;
        let Verdict::Ranking { top, built_at, .. } = self else { return Ok(()) };
        let fits = |text: &str, max: usize| (1..=max).contains(&text.chars().count());
        if !(1..=MOST).contains(&top.len()) {
            return Err(Said::new("error.finding.top").with("max", MOST));
        }
        if !fits(built_at, 64) {
            return Err(Said::new("error.finding.built_at"));
        }
        if top.iter().any(|one| !fits(&one.model, 200)) {
            return Err(Said::new("error.finding.model"));
        }
        if top.iter().any(|one| !one.score.is_finite()) {
            return Err(Said::new("error.finding.score"));
        }
        Ok(())
    }
}

/// `POST /api/findings` 的正文，也是插件写结论的形状。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub detector: String,
    pub version: u32,
    pub created_ms: i64,
    pub channel_id: u32,
    /// 0 表示整个渠道。
    pub account_id: u32,
    pub model: String,
    #[serde(flatten)]
    pub verdict: Verdict,
    /// 请求编号和第几次尝试。
    pub sample: Option<(u64, u32)>,
    pub dedup_key: String,
}

/// 收到请求后逐步填好的事实。选路、插件和写线程读同一份。
#[derive(Clone, Debug)]
pub struct RequestState {
    /// `max(上次 + 1, unix_ms << 10)`，小于 2^53。
    pub id: u64,
    /// 客户端密钥的编号，不是密钥。
    pub client: Arc<str>,
    pub protocol: Protocol,
    /// 编号见 `elaina_plugin::operation`。
    pub operation: u8,
    /// 编号见 `elaina_plugin::agent` 和 `class`。
    pub agent: u8,
    pub class: u8,
    /// 拼在上游前缀后面的路径。
    pub path: String,
    /// 客户端要的模型名。
    pub model: String,
    pub facts: ReqFacts,
    pub stream: bool,
    /// 正文已收完，`facts` 可信。
    pub complete: bool,
    pub body_bytes: u64,
    /// 客户端请求头。
    pub headers: HeaderMap,
    /// 客户端自带登录的 HMAC 前 64 位。0 表示没有带。
    pub login: u64,
    /// 只在 `operation::MODELS` 时非空。
    pub models: Vec<String>,
}

/// 插件看到的一次尝试。
pub struct AttemptState<'a> {
    pub req: &'a RequestState,
    /// 从 1 开始。
    pub seq: u32,
    /// 发往上游的协议。
    pub protocol: Protocol,
    pub channel: u32,
    pub account: u32,
    pub model: &'a str,
}

/// 请求是谁发的。除了客户端，都是网关自己发的，不影响选路，也不算进客户端的统计。
#[derive(Clone, Default, PartialEq, Eq, Hash, Debug)]
pub enum Origin {
    #[default]
    Client,
    Plugin {
        plugin: Arc<str>,
    },
    /// 看地址支持哪些接口。
    Probe,
    /// 测隐藏提示词。
    Hidden,
    /// 用户点了测试。
    Test,
}

impl Origin {
    /// 界面和日志库里的写法。
    pub fn name(&self) -> &'static str {
        match self {
            Origin::Client => "client",
            Origin::Plugin { .. } => "plugin",
            Origin::Probe => "probe",
            Origin::Hidden => "hidden",
            Origin::Test => "test",
        }
    }

    pub fn is_client(&self) -> bool {
        matches!(self, Origin::Client)
    }

    /// 网关自己发的：接口检测、隐藏提示词、用户点的测试。不算进失败数和成功率。
    pub fn is_own(&self) -> bool {
        matches!(self, Origin::Probe | Origin::Hidden | Origin::Test)
    }

    /// 代发它的插件。不是插件发的就是空的。
    pub fn plugin(&self) -> &str {
        match self {
            Origin::Plugin { plugin } => plugin,
            _ => "",
        }
    }
}

/// 一次请求结束后交给写线程的记录。
#[derive(Clone)]
pub struct RequestRecord {
    pub req: RequestState,
    pub origin: Origin,
    /// 从 `req.headers` 里拿走的客户端凭据，只用来在落盘前遮住上游的回显。
    /// S0 还没有拿走，所以是空的；A1 填。
    pub credentials: HeaderMap,
    pub time_ms: i64,
    /// 编号见 `elaina_plugin::outcome`。
    pub outcome: u8,
    /// 返回给客户端的状态码。0 表示客户端在收到响应前断开。
    pub status: u16,
    pub gw_us: u32,
    /// 从收到请求到上游说完，或整段响应准备好。额度归档和插件用它。
    pub duration_ms: u32,
    /// 从收到请求到交出最后一段响应，或失败、取消。
    pub total_ms: u32,
    /// 首个有效内容和首段正文交给客户端的时间。上游那边的时间在每次尝试的 `timing` 里。
    pub ttft_ms: Option<u32>,
    pub first_text_ms: Option<u32>,
    /// 发给客户端的头。
    pub res_headers: HeaderMap,
    pub early_headers: bool,
    pub tries: Vec<Try>,
    /// 选路时跳过了谁：账号、规则或功能给出的原因。
    pub skipped: Vec<(u32, Said)>,
    /// 网关自己产生的错误，不含上游正文。
    pub error: Option<Said>,
    /// 提交前失败时的请求正文，只在有插件需要时保留。
    pub body: Vec<Bytes>,
    /// 失败时的上游错误正文，至多 64 KiB。
    pub error_body: Bytes,
    /// 官方 Messages 上游可能回显的元数据值，只用于遮罩错误。
    pub error_identifiers: Option<Vec<String>>,
    /// 正文经过转换的尝试：第几次，转换后写的强度。不在里面的和客户端要的一样。
    pub efforts: Vec<(u32, Option<Box<str>>)>,
    pub body_rules: Vec<(u32, Box<str>)>,
    /// 这个请求在重发哪一条失败的，见 `resends`。
    pub resends: Option<u64>,
    /// 服务这次请求的那组插件。写线程用同一组跑 `record`。
    pub plugins: Arc<Plugins>,
}

impl RequestRecord {
    pub fn new(req: RequestState, time_ms: i64, plugins: Arc<Plugins>) -> RequestRecord {
        RequestRecord {
            req,
            origin: Origin::Client,
            credentials: HeaderMap::new(),
            time_ms,
            outcome: elaina_plugin::outcome::CANCELED,
            status: 0,
            gw_us: 0,
            duration_ms: 0,
            total_ms: 0,
            ttft_ms: None,
            first_text_ms: None,
            res_headers: HeaderMap::new(),
            early_headers: false,
            tries: Vec::new(),
            skipped: Vec::new(),
            error: None,
            body: Vec::new(),
            error_body: Bytes::new(),
            error_identifiers: None,
            efforts: Vec::new(),
            body_rules: Vec::new(),
            resends: None,
            plugins,
        }
    }
}

/// 请求详情里的一次尝试。
#[derive(Clone, Debug, Serialize)]
pub struct TryView {
    pub upstream_ws: bool,
    pub ws_conn: u64,
    /// 0 没退回；1 冷却中，2 握手状态码，3 连不上，4 超时，5 升级失败，6 请求体不是 JSON。
    pub ws_fallback: u8,
    pub ws_error: Option<String>,
    pub seq: u32,
    pub channel: String,
    pub account: String,
    pub model_sent: String,
    /// 归到的官方名。没有归类和旧记录是 `None`。
    pub official: Option<String>,
    pub status: u16,
    pub started_ms: Option<i64>,
    pub duration_ms: u32,
    pub ttft_ms: Option<u32>,
    pub timing: Option<AttemptTiming>,
    /// 一句 `Said`，没有命中规则时是 0。
    pub rule: Value,
    pub why: Value,
    pub error: Option<Value>,
    pub usage: Usage,
    pub usage_state: UsageState,
    pub channel_id: u32,
    pub account_id: u32,
    pub body_bytes: u64,
    /// 准备给上游的头，值已脱敏。过了保留期为空。
    pub req_headers: Vec<(String, String)>,
    pub header_trace: Option<HeaderTrace>,
    pub res_headers: Vec<(String, String)>,
    pub effort_sent: Option<String>,
    pub effort_reported: Option<String>,
    pub model_last: Option<String>,
    pub model_matches_sent: bool,
    pub tier_sent: Option<String>,
    pub tier_reported: Option<String>,
    pub top_p_sent: Option<f64>,
    pub top_p_reported: Option<f64>,
    /// 流内事件带来的头。
    pub stream_headers: Vec<(String, String)>,
    /// 发往上游的协议。和请求的不同就是经过了转换。旧记录没有。
    pub protocol: Option<Protocol>,
}

/// 请求列表按哪一列排。没有数的总是在最后。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestSort {
    #[default]
    Time,
    /// 全部输入，含缓存。
    Input,
    Output,
    CacheRate,
    Cost,
    Duration,
    Ttft,
}

/// 请求页按结果筛。`Ok`、`Error`、`Canceled` 合起来是全部，互不重叠。
#[derive(Clone, Copy, Debug)]
pub enum ResultFilter {
    Ok,
    /// 失败的，含空响应、不完整，和上游先失败、没等到内容就取消的。口径同 `RequestTotals::failed`。
    Error,
    /// 取消的，不含已经算进 `Error` 的。
    Canceled,
    /// 只要这一种，编号见 `elaina_plugin::outcome`。
    Only(u8),
}

/// 请求页按传输方式筛。三种合起来是全部，互不重叠。
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportFilter {
    /// 最后一次尝试走的是上游 WebSocket。
    Ws,
    /// 流式，没走上游 WebSocket。
    Stream,
    /// 非流式，没走上游 WebSocket。
    Sync,
}

/// 请求页的全部筛选条件，都要满足。`None` 和空的表示不限。
#[derive(Clone, Default, Debug)]
pub struct RequestQuery {
    pub limit: usize,
    pub sort: RequestSort,
    /// 从小到大、从旧到新。
    pub asc: bool,
    /// 跳过前面这么多条。
    pub offset: u32,
    /// 只要编号不大于它的，含。翻页时钉住，新来的请求不会把行往后挤。
    pub upto: Option<u64>,
    pub channel: Option<u32>,
    pub account: Option<u32>,
    /// 客户端程序。
    pub client: Option<String>,
    /// 客户端要的或发给上游的是其中一个就算，要完全一样。
    pub models: Vec<String>,
    pub result: Option<ResultFilter>,
    /// 回给客户端的状态码，0 是没有回。
    pub status: Option<u16>,
    /// 谁发的，写法同 `Origin::name`；`external` 是除网关自己发的（probe、hidden、test）外全部。
    pub origin: Option<String>,
    /// 从这个 Unix 毫秒起，含。
    pub since: Option<i64>,
    /// 到这个 Unix 毫秒止，不含。
    pub until: Option<i64>,
    /// 客户端用的接口。
    pub protocol: Option<Protocol>,
    /// 按接口筛时同时给：true 只要独立搜索，false 不要它。
    pub search_api: Option<bool>,
    pub transport: Option<TransportFilter>,
    /// 空串是客户端没有写强度的。
    pub effort: Option<String>,
    pub session: Option<u64>,
    /// 编号见 `elaina_plugin::class`。
    pub class: Option<u8>,
    /// 只看搜过网页的和独立搜索。
    pub search: bool,
    /// 访问密钥的编号。
    pub key: Option<String>,
    /// 模型、渠道、账号的名字或报错里有这一段，会话编号以它开头，或就是这个请求编号。不分英文字母的大小写。
    pub q: Option<String>,
    /// 空的是不按费用筛。
    pub cost_states: Vec<CostState>,
}

/// 符合条件的全部请求的合计，不受翻页影响。
#[derive(Clone, Default, Debug, Serialize)]
pub struct RequestTotals {
    pub count: u64,
    /// 列表里有几行：重发并进一行的只算一行，翻页用它。别的数都按原始条数。
    pub rows: u64,
    /// 口径和小时汇总的 `errors` 相同。
    pub failed: u64,
    pub usage: Usage,
    /// 已知金额的合计。
    pub cost_usd: Option<f64>,
    pub cost_counts: CostCounts,
    /// 压缩了几次，含边答边压的。
    pub compactions: u64,
    /// 压缩花的钱。边答边压的算整个请求的。什么时候为空同 `cost_usd`。
    pub compaction_cost_usd: Option<f64>,
    /// 给和、次数，不给平均：界面还要把正在来的请求合进去。首字和总耗时只算成功的。
    pub ttft_sum_ms: u64,
    pub ttft_n: u64,
    pub duration_sum_ms: u64,
    pub duration_n: u64,
    /// 算速率的那些请求的尝试用时和输出之和，口径同 `Generation`。
    pub gen_ms: u64,
    pub gen_tokens: u64,
    /// 最早和最晚一条的开始时间。
    pub first_ms: Option<i64>,
    pub last_ms: Option<i64>,
    /// 相邻两条换了账号的次数。只在按会话筛时有。
    pub account_changes: Option<u64>,
}

/// 一条请求的全部记录。插件写的数据由各自的视图给出。
#[derive(Clone, Debug, Serialize)]
pub struct RequestDetail {
    #[serde(flatten)]
    pub view: RequestView,
    /// 从收到请求到首段正文交给客户端。没有正文和旧记录为空。
    pub first_text_ms: Option<u32>,
    /// 客户端发来的头。
    pub req_headers: Vec<(String, String)>,
    /// 网关发给客户端的头。
    pub sent_headers: Vec<(String, String)>,
    pub early_headers: Option<bool>,
    pub operation: u8,
    pub agent: u8,
    /// 编号见 `elaina_plugin::outcome`。
    pub outcome: u8,
    pub body_bytes: u64,
    /// 跳过的账号和原因。
    pub skipped: Vec<(u32, Said)>,
    /// 并进这一行的更早几次请求里的尝试，按时间排，不带请求头。不和 `tries` 混：账单和插件按 `seq` 对。
    pub earlier: Vec<TryView>,
    /// 更早的请求里没带出来的条数。
    pub earlier_omitted: u64,
    pub tries: Vec<TryView>,
}

/// 用量按什么分组。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageBy {
    /// `key` 是请求完成的那一分钟的起点。只看最近一小时，从请求表现算。
    Minute,
    Hour,
    /// `key` 是网关这台机器当天零点的毫秒数。
    Day,
    Model,
    /// `key` 是小时，`name` 是模型。
    HourModel,
    Upstream,
    Account,
    /// 接入密钥。
    Key,
    /// 客户端用的接口。
    Protocol,
}

impl UsageBy {
    /// 分组的列和名字。
    pub fn columns(self) -> (&'static str, &'static str) {
        match self {
            UsageBy::Minute => ("minute", "NULL"),
            UsageBy::Hour => ("hour * 3600000", "NULL"),
            UsageBy::Day => ("CAST(strftime('%s', hour * 3600, 'unixepoch', 'localtime', 'start of day', 'utc') AS INTEGER) * 1000", "NULL"),
            UsageBy::Model => ("model", "NULL"),
            UsageBy::HourModel => ("hour * 3600000", "model"),
            UsageBy::Key => ("key", "NULL"),
            // 数字是 `Protocol` 的编号。
            UsageBy::Protocol => (
                "CASE protocol WHEN 0 THEN 'chat' WHEN 1 THEN 'responses' WHEN 2 THEN 'messages' ELSE 'gemini' END",
                "NULL",
            ),
            UsageBy::Upstream => ("channel_id", "(SELECT name FROM label WHERE kind = 0 AND label.id = channel_id)"),
            UsageBy::Account => ("account_id", "(SELECT name FROM label WHERE kind = 1 AND label.id = account_id)"),
        }
    }

    /// `GROUP BY` 和排序用的列。只有按小时和模型分要两列。
    pub fn group(self) -> &'static str {
        match self {
            UsageBy::HourModel => "hour, model",
            _ => self.columns().0,
        }
    }

    /// 模型名归到官方名，并给出合并用的键。
    pub(crate) fn merged(
        self,
        key: String,
        name: String,
        rename: &dyn Fn(String) -> String,
    ) -> ((String, Option<String>), String, String) {
        if self == UsageBy::HourModel {
            let name = rename(name);
            ((key.clone(), Some(name.clone())), key, name)
        } else {
            let key = rename(key);
            ((key.clone(), None), key, name)
        }
    }
}

/// 小时汇总表按 `UsageBy` 合并后的一行。明细丢了也算在内。
#[derive(Clone, Default, Debug, Serialize)]
pub struct UsageRow {
    /// 分钟或小时起点的 Unix 毫秒、模型名、渠道或账号编号、接入密钥编号、接口名。
    pub key: String,
    /// 渠道和账号的名字，其余为空。
    pub name: String,
    pub requests: u64,
    /// 失败的次数，口径同 `RequestTotals::failed`。
    pub errors: u64,
    /// 算成功率的条数：`ignore_canceled` 开着时不含取消又不算失败的，关着时同 `requests`。0 是没有样本。
    /// 成功率 = 1 − `errors` ÷ `rated`，按请求的最终结果算。
    pub rated: u64,
    /// 分不出取消的条数：升级时明细已过保留期、删了或丢了的小时，见 `writer::fill_cancels`。
    /// 大于 0 时这些请求的 `errors` 和 `rated` 是旧口径，成功率只是估计。
    pub unknown: u64,
    pub usage: Usage,
    /// 首字毫秒数的和、有首字的次数，只算成功的。按渠道和账号分时是上游首字，从发送算；其余是请求首字。
    /// 给和、次数，几行才能合成一个平均。
    pub ttft_sum_ms: u64,
    pub ttft_n: u64,
    /// 算速率的那些请求的尝试用时和输出之和，口径同 `Generation`。
    pub gen_ms: u64,
    pub gen_tokens: u64,
    /// 已知金额的合计。
    pub cost_usd: Option<f64>,
    pub cost_counts: CostCounts,
    pub cost_listed: CostCounts,
}

/// 对比页的一行：渠道、账号、上游模型。按尝试统计，不按请求。
#[derive(Clone, Default, Debug, Serialize)]
pub struct CompareRow {
    pub channel_id: u32,
    pub account_id: u32,
    pub channel: String,
    pub account: String,
    pub model: String,
    pub tries: u64,
    pub errors: u64,
    /// 算成功率的尝试数，口径同 `UsageRow::rated`，但按每次尝试算：没收到回复又没命中失败规则的是取消。
    pub rated: u64,
    /// 首字中位数。没有数据时为空。
    pub ttft_ms: Option<u32>,
    pub usage: Usage,
    /// 成功但上游没有报告用量的次数。
    pub usage_missing: u64,
}

/// 要跨重启保留的冷却或停用。只存上游明确给出恢复时间的，猜测的不存。
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct HealthRow {
    /// 由账号模块命名，例如 `account`、`account_model`。
    pub scope: String,
    pub key: String,
    pub until_ms: i64,
    pub disabled: bool,
    pub rule: u8,
}

/// 日志保留多久、占多少磁盘。头的保留天数在配置的 `[headers]` 里。
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    /// 图片按整条记录清理。0 表示该项不限。
    pub image_days: u32,
    pub image_max_mb: u32,
    /// 请求明细。插件表各自有清单里写的天数。
    pub detail_days: u32,
    pub finding_days: u32,
    /// 数据库总上限。超了按正文、头、明细的顺序删最旧的，小时汇总不删。
    pub max_mb: u32,
}

impl Default for StorageConfig {
    fn default() -> StorageConfig {
        StorageConfig { image_days: 0, image_max_mb: 0, detail_days: 90, finding_days: 365, max_mb: 512 }
    }
}

/// 设置页的存储一栏。
#[derive(Clone, Default, Debug, Serialize)]
pub struct StorageView {
    /// 现在写不进去的原因。
    pub error: Option<Said>,
    /// 最近一次出过的问题，已经恢复也留着。
    pub last_error: Option<Said>,
    pub last_error_ms: i64,
    pub disk_bytes: u64,
    pub limit_bytes: u64,
    /// 下面两个时间读不出来的原因。
    pub times_error: Option<Said>,
    /// 这个数据库从什么时候开始记。v0.1 的日志不迁移。
    pub history_from_ms: i64,
    /// 现存最早一条明细的时间。0 表示没有。
    pub oldest_ms: i64,
    /// 写不过来时先后丢掉的正文、头、明细条数。用量没有丢。
    pub bodies_lost: u64,
    pub headers_lost: u64,
    pub details_lost: u64,
    pub write_errors: u64,
    /// 上游响应里读不懂的事件数。
    pub parse_errors: u64,
    pub plugin_errors: u64,
    /// 写线程崩溃后重启的次数。
    pub restarts: u64,
    pub cleaning: bool,
    pub last_clean_ms: i64,
    /// 自动清理暂停的原因。
    pub clean_paused: Option<Said>,
    /// 因为超过总上限删掉的正文、头、明细行数，累计。
    pub trimmed: [u64; 3],
    pub keep: StorageConfig,
    pub keep_headers_days: u32,
}

/// 插件页的一行。
#[derive(Clone, Debug, Serialize)]
pub struct PluginView {
    pub id: String,
    pub version: String,
    /// builtin、dll、missing。
    pub form: String,
    pub enabled: bool,
    /// 停用、拒绝加载或安全启动的原因。没有表示正常。
    pub stopped: Option<crate::said::Said>,
    /// 不影响运行、但用户该知道的事，例如依赖的插件没开、操作被拒绝。
    pub warning: Option<crate::said::Said>,
    /// 清单原文转成 JSON，界面据此画设置、视图和按钮。
    pub manifest: Value,
    pub settings: Value,
    /// 外部文件的 SHA-256。
    pub sha256: String,
    pub calls: u64,
    pub errors: u64,
    /// 被拒绝、不认识或和别的插件撞车的操作数。
    pub ignored: u64,
    /// 抽样得到的平均每次调用纳秒数。
    pub mean_ns: u64,
    pub last_error: Option<crate::said::Said>,
    pub last_error_ms: i64,
}

/// 导入一批账号的结果。不含任何凭据。
#[derive(Clone, Default, Debug, Serialize)]
pub struct ImportReport {
    pub added: Vec<u32>,
    /// 同一个账号已存在，令牌已更新。
    pub updated: Vec<u32>,
    /// 第几条、为什么没导入。
    pub rejected: Vec<(u32, Said)>,
    /// 跳过的空行数。
    pub blank: u32,
    /// 已导入，但有话要说的账号：编号和原因。
    pub notes: Vec<(u32, Said)>,
}

/// 发一句 hi，看上游计了多少输入 token。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HiddenCheck {
    pub account: u32,
    /// 空串是 v0.1 留下的，那时没有记。
    pub model: String,
    /// `None` 表示上游没有报告用量，无法判断。
    pub tokens: Option<u32>,
    /// 0 表示还没有测成过。
    pub checked_at_ms: i64,
    /// 最近一次没测成的原因。旧的数值和日期留着。
    pub error: Option<Said>,
    /// 每次测成的时间和结果，新的在后。
    #[serde(default)]
    pub past: Vec<(i64, Option<u32>)>,
    /// 最近一次测成用的请求编号，查这次花了多少。0 是没记。
    #[serde(default)]
    pub request: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LoginStatus {
    /// 等用户在浏览器里完成。
    Waiting {
        url: String,
        expires_at_ms: i64,
        /// 在等浏览器跳回来。没在等时只能粘贴网址。
        listening: bool,
        /// 要让用户知道的情况，比如哪个端口被占用。
        note: Option<Said>,
        /// 设备码登录时要人输入的码。
        code: Option<String>,
    },
    Done {
        account: u32,
    },
    Failed {
        reason: Said,
    },
}
