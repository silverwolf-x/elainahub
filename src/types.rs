//! 模块之间共享的类型。序列化形状就是管理 API 的契约。
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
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
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Availability {
    Yes,
    No,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(PartialEq))]
pub struct Endpoint {
    pub protocol: Protocol,
    pub status: Availability,
    /// 完整前缀。拼上客户端路径里 `/v1`（Gemini 是 `/v1beta`）之后的部分就是上游地址。
    pub prefix: String,
    /// 判定依据，给人看。
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(PartialEq))]
pub struct Quota {
    /// 例如“账户余额 · CNY”“5小时窗口”。
    pub label: String,
    /// 已格式化的值，例如“480.38”“84%”。
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "nsh", derive(PartialEq))]
pub struct Discovery {
    pub base_url: String,
    /// 服务商标识，由域名和模型名推断：deepseek、openai、codex、anthropic、gemini、other。
    pub vendor: String,
    pub endpoints: Vec<Endpoint>,
    pub models: Vec<String>,
    pub quota: Vec<Quota>,
    /// 上游注入的隐藏提示词的估计 token 数。None 表示没有发现或没有测。
    pub hidden_tokens: Option<u32>,
    pub latency_ms: Option<u32>,
    pub checked_at_ms: i64,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// 未命中缓存的输入。
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// 含推理。
    pub output: u64,
    pub reasoning: u64,
}

/// 一次请求结束后交给写线程的记录。
#[derive(Clone, Debug)]
pub struct Record {
    pub time_ms: i64,
    pub protocol: Protocol,
    pub channel: String,
    pub model: String,
    /// 响应里自报的模型。空串表示没有读到。
    pub reported_model: String,
    pub model_mismatch: bool,
    /// 返回给客户端的状态码。0 表示客户端在收到响应前断开。
    pub status: u16,
    /// 尝试过几个候选。
    pub attempts: u8,
    pub stream: bool,
    /// 流没有正常结束。
    pub aborted: bool,
    /// 网关自身耗时，微秒。
    pub gw_us: u32,
    pub ttft_ms: u32,
    pub duration_ms: u32,
    pub usage: Usage,
    /// 失败原因，已脱敏，至多 300 字节。
    pub error: String,
    /// 客户端请求头，已去掉凭据。
    pub req_headers: Vec<(String, String)>,
    /// 上游响应头。
    pub res_headers: Vec<(String, String)>,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "nsh", derive(Deserialize, PartialEq))]
pub struct RequestView {
    pub id: u64,
    pub time_ms: i64,
    pub protocol: Protocol,
    pub channel: String,
    pub model: String,
    pub reported_model: String,
    pub model_mismatch: bool,
    pub status: u16,
    pub attempts: u8,
    pub stream: bool,
    pub aborted: bool,
    pub gw_us: u32,
    pub ttft_ms: u32,
    pub duration_ms: u32,
    pub usage: Usage,
    pub error: String,
    pub req_headers: Vec<(String, String)>,
    pub res_headers: Vec<(String, String)>,
}

#[derive(Clone, Default, Debug, Serialize)]
pub struct Stats {
    /// 今天（UTC）的累计。
    pub requests: u64,
    pub errors: u64,
    pub usage: Usage,
    /// 今天网关自身耗时的中位数与 P99，微秒。
    pub gw_p50_us: u32,
    pub gw_p99_us: u32,
    /// 最近 24 小时，每小时请求数，旧的在前。
    pub hourly: Vec<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "nsh", derive(Deserialize, PartialEq))]
pub struct ChannelView {
    pub id: u32,
    pub name: String,
    pub enabled: bool,
    pub key_tail: String,
    pub discovery: Discovery,
    /// 客户端模型名到上游模型名。
    pub aliases: std::collections::BTreeMap<String, String>,
    /// 还要冷却多少秒。0 表示可用。
    pub cooldown_s: u32,
    pub cooldown_reason: String,
    /// 最近至多 13 次结果，旧的在前，true 是成功。
    pub recent: Vec<bool>,
}

/// store.rs 对外的接口：
/// `Store::open(dir: &Path) -> io::Result<Store>`，`Store` 可廉价 Clone。
/// `store.submit(|| Record)` 不阻塞，满了丢弃并计数。闭包在写线程上执行。
/// `store.recent(limit: usize, before: Option<u64>) -> Vec<RequestView>`
/// `store.stats() -> Stats`
/// `store.counters() -> Counters`
/// `store.close()` 写完队列后返回，可重复调用。
#[derive(Clone, Copy, Default, Debug, Serialize)]
pub struct Counters {
    pub dropped: u64,
    pub write_errors: u64,
    pub truncated_bytes: u64,
    pub disk_bytes: u64,
}
