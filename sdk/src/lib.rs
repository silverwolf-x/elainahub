//! elainahub 插件契约，接口版本 1。规则见 `docs/plans/01-plugin-framework.md`，完整例子见 `plugins/sample`。
//!
//! 同一份插件源码有两种链接方式：编译成 DLL 由主程序加载，或作为普通 crate 编译进主程序。
//! 两种方式都经过同一张 [`VTable`]，所以行为相同。
//!
//! # 写一个插件
//!
//! 目录 `plugins/foo/` 里三个文件。`Cargo.toml` 除本 crate 外只用 `serde_json` 和 `memchr`：
//!
//! ```toml
//! [package]
//! name = "foo"
//! version = "0.1.0"
//! edition = "2024"
//! license-file = "../../LICENSE"
//!
//! [lib]
//! doctest = false
//!
//! [features]
//! dll = []
//!
//! [dependencies]
//! elaina-plugin = { path = "../../sdk" }
//! ```
//!
//! `plugin.toml` 是清单，写给主程序和界面看。只有 `id`、`version`、`order` 必填：
//!
//! ```toml
//! id = "foo"                  # 等于目录名和 crate 名
//! version = "0.1.0"
//! order = 700                 # 越小越先，不能和别的启用的插件相同
//! group = "record"            # 必填：client route convert cost detect record notify
//! name = { zh = "名字", en = "Name" }
//! about = { zh = "一句话说明", en = "One sentence" }
//! default = true              # 内置时默认开不开。DLL 总要用户点启用
//! on_error = "skip"           # 或 "fail"：出错时让请求失败（R01），只给跳过会串号的插件用
//! needs = ["body"]            # body：要请求正文。其余是别的插件的 id，没开时界面提示
//! tick = true                 # 启用后马上调用一次 task(TICK)，之后每分钟一次
//! plugin_requests = true      # record 也看插件代发的和网关自己发的（探测、检测、测试）推理请求，它们的 client 是空的。省略就只看客户端发来的
//! converts = ["messages>chat"] # 只有 CONVERT 钩子要写：客户端协议>上游协议
//!
//! [[same]]                    # 同协议请求默认直通、不调用插件。满足任一条才经过 CONVERT，一条里写了的条件都要满足
//! protocols = ["chat"]        # 必填，每个都要在 converts 里写成 chat>chat
//! vendors = ["mistral"]       # 渠道预设编号。以下条件可省略，除 marked 外都只看生成请求
//! replay = true               # 渠道和模型要求回传历史思考
//! class = "compaction"        # 请求类别，写法同请求记录
//! mentions = "固定开头"        # 正文里要出现的原文
//! # marked = true             # 正文带网关写进历史的标记，单独成一条
//! strict = true               # 插件出错时请求失败；不写就带着原文照发
//!
//! [text]                      # 运行时给人看的话，用 [`said!`] 按键给出。参数写 %{n}，名字别和 name、about、off 重复
//! sent = { zh = "发了 %{n} 个", en = "Sent: %{n}" }
//!
//! [[setting]]
//! key = "limit"
//! type = "int"                # bool int num text choice map list
//! default = 3
//! min = 1                     # 可省略
//! max = 9
//! label = { zh = "上限", en = "Limit" }
//! # type = "choice" 时另写 choices = ["a", "b"]
//!
//! [[table]]                   # 表名是 ft_<id>，有 name 时是 ft_<id>_<name>；id 里的 - 换成 _
//! columns = ["time_ms int", "request int", "model text"]  # int real text blob，次序就是 Out::row 的次序
//! key = ["request"]           # 主键，相同的行会被替换。可省略
//! add = ["count"]             # 主键相同时往上加的 int 列，别的列换成新的。汇总用它，不用先查旧值。可省略
//! keep_days = 90              # 按 time_ms 列清理。省略就永久保留
//!
//! [[view]]
//! slot = "request"            # request account channel compare overview page。compare 的前几列要有 channel_id、account_id、model
//! sql = "SELECT model FROM ft_foo WHERE request = ?1"     # ?1 是请求、渠道或账号编号，?2 是起始时间（毫秒）
//! columns = [{ key = "model", kind = "text", label = { zh = "模型", en = "Model" } }]
//!
//! [[action]]
//! id = "check"
//! label = { zh = "检查", en = "Check" }
//! confirm = { zh = "会发一个请求并计费", en = "Sends one billed request" }  # 可省略
//! slot = "request"            # 画在哪里，取值同 [[view]]。省略就在插件页
//! # 参数是 JSON 对象，编号都是整数：request 页给 {request}，channel 页给 {channel}，account 页给 {account, channel}，
//! # 别处是空对象。
//! ```
//!
//! `src/lib.rs` 实现 [`Plugin`]，再用 [`plugin!`] 导出：
//!
//! ```ignore
//! use elaina_plugin::{Host, Live, Out, Plugin, RequestView, hook, plugin};
//!
//! struct Foo {
//!     settings: Live<Settings>,
//! }
//!
//! impl Plugin for Foo {
//!     const HOOKS: u32 = hook::REQUEST;
//!     type Convert = ();
//!
//!     fn create(_host: Host, settings: &str) -> Result<Self, String> {
//!         Ok(Foo { settings: Live::new(Settings::parse(settings)?) })
//!     }
//!     fn configure(&self, settings: &str) -> Result<(), String> {
//!         self.settings.set(Settings::parse(settings)?);
//!         Ok(())
//!     }
//!     fn request(&self, view: &RequestView<'_>, out: &Out) -> Result<(), String> {
//!         if view.headers.find("x-foo").is_some() {
//!             out.model("other-model");
//!         }
//!         Ok(())
//!     }
//! }
//!
//! plugin!(Foo);
//! ```
//!
//! 最后在根 `Cargo.toml` 加两行：`[dependencies]` 里 `foo = { path = "plugins/foo", optional = true }`，
//! `[features]` 里 `foo = ["dep:foo"]`。要编译进主程序，再把 `"foo"` 写进 `default`。
//!
//! # 要知道的事
//!
//! - 设置传进来的是 JSON 对象。主程序已按清单校验并补齐默认值，清单里的每个键都在。
//! - 返回 `Err` 或 panic：这次调用交出的东西全部作废，计一次出错；10 分钟内 3 次就停用。
//!   只想让用户看到一句话、不算出错，用 [`Out::error`] 再返回 `Ok`。
//! - `record` 和 `task` 里写的行在调用返回后才落库，同一次调用里查不到；排在后面的插件查得到。
//! - 一个插件看不到另一个插件的代码。要数据就读它的表，并在 `needs` 里写明。
//! - `task` 里又写行又代发时，先写完再发。写失败就不发。
//! - 有哪些渠道、模型和账号，用 [`Host::channels`] 问。
//! - 压缩用 `xpress`，本机时区用 `clock`：在 `elaina-plugin` 的依赖里写 `features = ["xpress"]`。
//! - 不要自己开线程。周期工作用 `tick`，发请求用 [`Out::send`]，凭据由主程序补。
//!
//! # 跨边界的内存
//!
//! 视图里的指针只在本次调用期间有效；插件要交出的数据写进 [`Out`]，主程序当场复制。
//! 任何一方都不释放对方分配的内存。凭据不出现在任何视图里。
use std::ffi::c_void;
use std::marker::PhantomData;

#[cfg(feature = "clock")]
pub mod clock;
mod help;
#[doc(hidden)]
pub mod shell;
#[cfg(feature = "xpress")]
pub mod xpress;

pub use help::Live;

/// 给人看的一句话：清单 `[text]` 里的键和参数，页面按语言取字。`said!("sent", n = 3)`。
/// 名字以 `_ms` 结尾的参数按时间写，以 `_usd` 结尾的按金额写。用它的插件要依赖 `serde_json`。
///
/// 插件给人看的任何文字都可以是一串文字或它。要 `&str` 的地方传 `&said!("x").to_string()`，
/// JSON 里（按钮回答的 `note`、下载文件的回话）直接放这个值。
#[macro_export]
macro_rules! said {
    ($key:literal $(, $name:ident = $value:expr)* $(,)?) => {
        serde_json::json!({ "key": $key, "args": { $(stringify!($name): $value),* } })
    };
}

/// 接口版本。边界上的结构或编号有任何改动就加一；主程序只加载版本和函数表大小都相同的插件。
macro_rules! plugin_abi {
    ($version:literal) => {
        pub const ABI: u32 = $version;
        pub const MANIFEST_MAGIC: &[u8] = concat!("ELAINA-PLUGIN-", stringify!($version), "\0").as_bytes();
    };
}
plugin_abi!(11);
/// DLL 导出的唯一符号，类型是 [`EntryFn`]。
pub const ENTRY: &str = "elaina_plugin_entry";

/// 借来的字节串。空指针表示“没有”。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Str<'a> {
    ptr: *const u8,
    len: usize,
    life: PhantomData<&'a [u8]>,
}

impl<'a> Str<'a> {
    pub const NONE: Str<'static> = Str { ptr: std::ptr::null(), len: 0, life: PhantomData };

    pub const fn new(bytes: &'a [u8]) -> Self {
        Str { ptr: bytes.as_ptr(), len: bytes.len(), life: PhantomData }
    }

    pub fn bytes(&self) -> Option<&'a [u8]> {
        // SAFETY: 只能由 `new` 或 `NONE` 构造；另一侧按契约保证指针在 `'a` 内有效。
        (!self.ptr.is_null()).then(|| unsafe { std::slice::from_raw_parts(self.ptr, self.len) })
    }

    /// 没有值或不是 UTF-8 时返回 `None`。
    pub fn text(&self) -> Option<&'a str> {
        self.bytes().and_then(|b| std::str::from_utf8(b).ok())
    }
}

impl<'a> From<&'a str> for Str<'a> {
    fn from(s: &'a str) -> Self {
        Str::new(s.as_bytes())
    }
}

/// 借来的数组。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct List<'a, T> {
    ptr: *const T,
    len: usize,
    life: PhantomData<&'a [T]>,
}

impl<'a, T> List<'a, T> {
    pub const fn new(items: &'a [T]) -> Self {
        List { ptr: items.as_ptr(), len: items.len(), life: PhantomData }
    }

    pub fn items(&self) -> &'a [T] {
        // SAFETY: 只能由 `new` 构造；切片指针永不为空。
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

pub type Visit = extern "C" fn(ctx: *mut c_void, name: Str<'_>, value: Str<'_>);

/// 一组头。凭据类的头已经拿掉，写线程里拿到的还经过脱敏。用 `find` 和 `visit` 读。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Headers<'a> {
    pub ctx: *const c_void,
    pub get: extern "C" fn(ctx: *const c_void, name: Str<'_>) -> Str<'a>,
    pub each: extern "C" fn(ctx: *const c_void, visit: Visit, visit_ctx: *mut c_void),
}

/// 协议编号，与主程序的 `Protocol` 一致。
pub mod protocol {
    pub const CHAT: u8 = 0;
    pub const RESPONSES: u8 = 1;
    pub const MESSAGES: u8 = 2;
    pub const GEMINI: u8 = 3;
}

/// 转换时写进客户端历史的标记，都在字符串开头。插件只用这里的常量写，主程序按 `ALL` 找。
pub mod mark {
    /// 签名，后面接 `厂商:签名`。别的标记都以它结尾。
    pub const SEAL: &str = "elaina:";
    /// Messages 搜索块的编号。
    pub const MESSAGES_SEARCH: &str = "srvtoolu_elaina:";
    /// Responses 搜索项的编号。
    pub const RESPONSES_SEARCH: &str = "ws_elaina:";
    pub const ALL: [&str; 3] = [SEAL, MESSAGES_SEARCH, RESPONSES_SEARCH];
}

/// 联网搜索：各协议的搜索工具类型，和什么算一次搜完的搜索。主程序计次、转换插件转写都只认这一份。
pub mod search {
    /// 只认这两版 Claude 的搜索工具，别的版本按原厂专属工具处理。第一个是写给上游的版本。
    pub const CLAUDE_TOOLS: [&str; 2] = ["web_search_20250305", "web_search_20260209"];
    /// Responses 的搜索工具类型。第一个是标准写法，其余是它的别名。
    pub const RESPONSES_TOOLS: [&str; 4] = ["web_search", "web_search_2025_08_26", "web_search_preview", "web_search_preview_2025_03_11"];

    pub fn responses_tool(kind: &str) -> bool {
        RESPONSES_TOOLS.contains(&kind)
    }

    /// Responses `web_search_call` 的 `status` 是不是搜完了。没写的按搜完算（有的中转站不写）。
    /// 一次搜完的搜索要这条和 [`searching`] 都成立。参数是 JSON 字符串里的文字。
    pub fn finished(status: &[u8]) -> bool {
        matches!(status, b"" | b"completed")
    }

    /// `web_search_call` 的 `action.type` 是不是搜索。打开网页、页内查找也是这个类型，不算；没写按搜索。
    pub fn searching(action: &[u8]) -> bool {
        matches!(action, b"" | b"search")
    }

    /// Messages `web_search_tool_result` 的 `content` 原文是结果列表才算搜到。出错块、`pause_turn` 时挂起没执行的都不算，
    /// 和 Claude 计费一致。
    pub fn returned(content: &[u8]) -> bool {
        content.trim_ascii_start().starts_with(b"[")
    }
}

/// 请求要做什么。
pub mod operation {
    pub const GENERATE: u8 = 0;
    pub const COUNT_TOKENS: u8 = 1;
    pub const COMPACT: u8 = 2;
    /// 客户端在取模型列表。`RequestView::models` 有值，插件可以用 [`super::op::RESPOND`] 换一种形状。
    pub const MODELS: u8 = 3;
    pub const ALPHA_SEARCH: u8 = 4;
    pub const MODERATION: u8 = 5;
    /// 查询、取消、删除或下载已经创建的任务。
    pub const TASK_QUERY: u8 = 6;

    pub const fn token_priced(op: u8) -> bool {
        matches!(op, GENERATE | COMPACT)
    }
}

/// 哪种客户端。
pub mod agent {
    pub const OTHER: u8 = 0;
    pub const CLAUDE_CODE: u8 = 1;
    pub const CODEX: u8 = 2;

    /// Codex 多代理 v2 `agent_message` 里的 `encrypted_content` 是不是 OpenAI 官方密文（Fernet 令牌，判别同 magpie）。
    /// 第三方上游在这里放的是明文。O(长度)。
    pub fn sealed(text: &str) -> bool {
        let body = text.strip_suffix("==").or_else(|| text.strip_suffix('=')).unwrap_or(text);
        body.len() > 6 && body.starts_with("gAAAAA") && body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    }
}

/// 请求类别。
pub mod class {
    pub const UNKNOWN: u8 = 0;
    pub const MAIN: u8 = 1;
    pub const SUBAGENT: u8 = 2;
    pub const WORKFLOW: u8 = 3;
    pub const COMPACTION: u8 = 4;
    pub const AUXILIARY: u8 = 5;
    /// Pi 摘要请求的系统提示词用它开头。
    pub const PI_SUMMARY: &str = "You are a context summarization assistant.";
}

#[repr(C)]
pub struct RequestView<'a> {
    pub protocol: u8,
    pub operation: u8,
    pub class: u8,
    pub stream: u8,
    pub id: u64,
    /// 客户端密钥的编号，不是密钥。
    pub client: Str<'a>,
    /// 客户端要的模型名。
    pub model: Str<'a>,
    /// 会话的 HMAC 前 64 位。0 表示不知道。
    pub session: u64,
    /// 收完才有。
    pub effort: Str<'a>,
    /// 收完才有。
    pub tier: Str<'a>,
    /// 收完才有；没有时是 NaN。
    pub top_p: f64,
    pub body_bytes: u64,
    /// 不含凭据参数。
    pub path: Str<'a>,
    pub headers: Headers<'a>,
    /// 只在 `operation::MODELS` 时非空。
    pub models: List<'a, Str<'a>>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Candidate {
    pub channel: u32,
    pub account: u32,
    /// 用得最多的那个额度窗口，千分比。`u16::MAX` 表示不知道。
    pub used_permille: u16,
    pub inflight: u32,
    /// 上面那个窗口的重置时间，Unix 毫秒。0 表示不知道。
    pub reset_at_ms: i64,
}

/// 同一个渠道里当前可用的候选。
#[repr(C)]
pub struct PickView<'a> {
    pub request: &'a RequestView<'a>,
    pub candidates: List<'a, Candidate>,
}

#[repr(C)]
pub struct AttemptView<'a> {
    /// 从 1 开始。
    pub seq: u32,
    /// 发往上游的协议。
    pub protocol: u8,
    pub request: &'a RequestView<'a>,
    pub channel: u32,
    pub account: u32,
    pub model: Str<'a>,
    /// 将要发给上游的头，不含凭据。只在 `outbound` 里有，`head` 里是空的。
    pub headers: Headers<'a>,
}

/// 一个正文输入的插件状态。输入字节变化时主程序重置，同一份输入在换渠道时仍有效。
pub type BodyState = Option<Box<dyn std::any::Any + Send>>;

/// 出站规则所见的正文和过滤过凭据的头。scope_key 仅在本账号和会话内稳定。
#[repr(C)]
pub struct WireView<'a> {
    pub headers: Headers<'a>,
    pub body: Str<'a>,
    pub scope_key: [u8; 32],
}

#[repr(C)]
pub struct BodyView<'a> {
    pub request: &'a RequestView<'a>,
    pub channel: u32,
    pub protocol: u8,
    pub model: Str<'a>,
    pub agent: u8,
    /// 客户端协议的正文，未应用正文插件的改写。
    pub body: Str<'a>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RuleHit<'a> {
    pub seq: u32,
    pub name: Str<'a>,
}

#[repr(C)]
pub struct HeadView<'a> {
    /// 1 表示这些头来自流内事件。
    pub in_stream: u8,
    pub status: u16,
    pub attempt: &'a AttemptView<'a>,
    pub headers: Headers<'a>,
}

pub mod outcome {
    pub const OK: u8 = 0;
    /// 成功结束但没有任何内容。
    pub const EMPTY: u8 = 1;
    pub const ERROR: u8 = 2;
    pub const CANCELED: u8 = 3;
    /// 提交之后断流。
    pub const INCOMPLETE: u8 = 4;
    /// 用户关掉了这个模型，或提供它的渠道全关着，网关在本地拒绝。
    pub const OFF: u8 = 5;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Tokens {
    /// 0 完整，1 部分，2 缺失。
    pub state: u8,
    /// 上游报了哪些字段：第 0 位是 `cache_read`，第 1 位是 `reasoning`。
    /// 只有 [`TryView`] 填它，整条记录的合计里恒为 0。
    pub reported: u8,
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// `cache_write` 里按 1 小时计价的部分。
    pub cache_write_1h: u64,
    /// 含推理。
    pub output: u64,
    pub reasoning: u64,
}

/// 各种结果不明的转发规则，编号也用于尝试记录。
pub mod uncertain {
    pub const FIRST_EVENT: u8 = 12;
    pub const PREAMBLE: u8 = 13;
    pub const COMMITTED: u8 = 15;
    pub const TIMEOUT: u8 = 16;
    pub const REQUEST_TIMEOUT: u8 = 52;
    pub const UNDECODABLE: u8 = 60;
}

fn retry_result_unknown(status: u16, rule: u8) -> bool {
    rule == uncertain::REQUEST_TIMEOUT
        || (status == 0 || (200..300).contains(&status))
            && matches!(rule, uncertain::FIRST_EVENT | uncertain::PREAMBLE | uncertain::TIMEOUT)
}

/// 生成或压缩是否可能已经产生费用。确认未发送的取消不属于 `canceled_after_send`。
pub fn billed(status: u16, rule: u8, has_content: bool, has_usage: bool, canceled_after_send: bool) -> bool {
    let success = (200..300).contains(&status);
    has_usage || has_content || status == 101 || rule == 0 && (success || status == 0 && canceled_after_send)
        || retry_result_unknown(status, rule)
        || (status == 0 || success) && matches!(rule, uncertain::COMMITTED | uncertain::UNDECODABLE)
}

/// 搜索按已完成的原生调用计数。
pub fn search_billed(status: u16, rule: u8, result: u8) -> bool {
    (200..300).contains(&status) && rule == 0 && result == outcome::OK
}

pub fn search_uncertain(status: u16, rule: u8, result: u8) -> bool {
    result == outcome::CANCELED && rule == 0 && (status == 0 || (200..300).contains(&status))
        || retry_result_unknown(status, rule)
}

/// 写线程解析好的一次尝试。没有的文本是 [`Str::NONE`]，没有的小数是 NaN。
#[repr(C)]
pub struct TryView<'a> {
    pub seq: u32,
    pub rule: u8,
    /// 1 表示事件超出上限，事实不完整。2 表示响应压缩过，读不了。
    pub partial: u8,
    pub stream: u8,
    pub status: u16,
    pub channel: u32,
    pub account: u32,
    pub duration_ms: u32,
    /// `u32::MAX` 表示没有首个内容。
    pub ttft_ms: u32,
    /// 上游在这次尝试里搜了几次网页，同一次只数一遍。独立搜索接口恒为 0。
    pub searches: u32,
    pub body_bytes: u64,
    pub tokens: Tokens,
    pub model_sent: Str<'a>,
    pub model_head: Str<'a>,
    pub model_first: Str<'a>,
    pub model_last: Str<'a>,
    pub effort_sent: Str<'a>,
    pub effort_reported: Str<'a>,
    pub tier_sent: Str<'a>,
    pub tier_reported: Str<'a>,
    pub top_p_sent: f64,
    pub top_p_reported: f64,
    pub finish: Str<'a>,
    pub fallback: Str<'a>,
    pub safety: Str<'a>,
    pub fingerprint: Str<'a>,
    pub upstream_request_id: Str<'a>,
    /// 已脱敏。
    pub error: Str<'a>,
    pub response_headers: Headers<'a>,
    /// 转换时丢掉的字段路径，JSON 数组。
    pub losses: Str<'a>,
}

#[repr(C)]
pub struct RecordView<'a> {
    pub body_rules: List<'a, RuleHit<'a>>,
    pub outcome: u8,
    /// 大于 0 表示队列满、明细已丢，这是这么多个请求合起来的用量。这时 `tries` 为空，`request.id` 没有意义。
    pub detail_lost: u32,
    pub status: u16,
    pub request: &'a RequestView<'a>,
    pub time_ms: i64,
    pub duration_ms: u32,
    /// 正文前 4 KiB 的 HMAC 前 64 位。正文不足 4 KiB 时是 0。
    pub prefix: u64,
    /// 最终那次尝试的渠道和账号。0 表示没有选出来。
    pub channel: u32,
    pub account: u32,
    pub tokens: Tokens,
    pub response_headers: Headers<'a>,
    /// 发给费用插件时只含可能产生费用的尝试。
    pub tries: List<'a, TryView<'a>>,
    /// 只在提交前失败、且清单写了 `needs = ["body"]` 时有值。已脱敏。
    pub request_body: Str<'a>,
    /// 上游的错误正文，至多 64 KiB。已脱敏。
    pub error_body: Str<'a>,
    /// 每次尝试发往上游的协议，一次一个字节，次序同 `tries`。用 [`RecordView::try_protocol`] 读。
    pub try_protocols: Str<'a>,
    /// 每次尝试的模型归到的官方名，次序同 `tries`，没有归类的是 [`Str::NONE`]。用 [`RecordView::try_official`] 读。
    pub try_officials: List<'a, Str<'a>>,
    /// 不是新请求，是以前没算成的花费在补算。用 [`RecordView::late`] 读。
    pub late: u8,
    /// 每次尝试里最大的一轮有多少输入，含缓存，次序同 `tries`。用 [`RecordView::try_context`] 读。
    pub try_contexts: List<'a, u64>,
}

impl<'a> RecordView<'a> {
    /// 第 `at` 次尝试（从 0 数）里最大的一轮有多少输入，含缓存。边答边压时一次尝试有几轮，长上下文价按单轮算。
    pub fn try_context(&self, at: usize) -> Option<u64> {
        self.try_contexts.items().get(at).copied()
    }

    /// 第 `at` 次尝试（从 0 数）的模型归到的官方名。没有归类时是 `None`。
    pub fn try_official(&self, at: usize) -> Option<&'a str> {
        self.try_officials.items().get(at)?.text()
    }

    /// 不是新请求，是以前没算成的花费在补算，`tries` 里只有要补的那一次。只叫花费插件。
    pub fn late(&self) -> bool {
        self.late != 0
    }

    /// 第 `at` 次尝试（从 0 数）发往上游的协议。和 `request.protocol` 不同就是经过了转换。
    pub fn try_protocol(&self, at: usize) -> Option<u8> {
        self.try_protocols.bytes()?.get(at).copied()
    }
}

pub mod task {
    /// 用户按了清单里的按钮。`name` 是按钮编号，`data` 是参数 JSON。
    pub const ACTION: u8 = 0;
    /// [`super::op::SEND`] 的结果。`name` 是当时给的标记，`data` 是响应正文，至多 1 MiB。
    pub const REPLY: u8 = 1;
    /// 清单写了 `tick = true` 才调用。表建好后马上一次，之后每分钟一次；头两次可能隔不到一分钟。
    pub const TICK: u8 = 2;
    /// 清单里 `[[feed]]` 的内容，启动后和每次更新后各一次。`name` 是它的名字，
    /// `data` 刚下载时是 `{"份名": 内容}`，`parts` 里每份一项；上次存盘的是插件自己交的。
    /// 多久下载一次由 `hours` 点名的那个整数设置决定，主程序自己读，插件不用管。
    /// `status` 是 200 表示刚下载的，0 表示上次存盘的。用 [`super::op::RESULT`] 回话：
    /// 不收就交 `{"zh": 原因, "en": 原因}` 或一个字符串，主程序继续用旧的；
    /// 收下刚下载的就交 `{"save": 要存盘的正文}`；存盘的那份不用改就不用交。
    pub const FEED: u8 = 3;
}

#[repr(C)]
pub struct TaskView<'a> {
    pub kind: u8,
    /// `REPLY` 的上游状态码。0 表示没有连上，原因在 `data`。
    pub status: u16,
    pub channel: u32,
    pub account: u32,
    pub now_ms: i64,
    pub name: Str<'a>,
    pub data: Str<'a>,
}

/// 价表对一个模型的说法。全是 0 表示价表里没有它。
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct About {
    /// 最多输入、输出多少 token。0 是没写。
    pub context: u32,
    pub output: u32,
    /// 第几位对应 [`about::CAN`] 的第几个，只有价表写 true 的才置位。
    pub can: u16,
    /// 第几位对应 [`about::EFFORTS`] 的第几个。0 是没写档位。
    pub efforts: u8,
    /// [`about::THINKS`] 的下标加一。0 是不知道：价表里没有这个模型，或没写它会不会推理。
    pub thinks: u8,
    /// 默认强度：[`about::EFFORTS`] 的下标加一。0 是没写。
    pub effort: u8,
    /// 这个型号的参数写法，见 [`about::NO_SAMPLING`] 起的几位。0 是价表没说。
    pub wire: u8,
}

/// 上游的拒绝能不能对上 Claude Code 认的固定标记
/// （code.claude.com/docs/en/llm-gateway-protocol 的 Automatic retry and error forwarding）。
/// 主程序改写报错和转换插件写流内报错共用这一份。时间 O(正文长度)。
pub fn rejected(code: &str, message: &str) -> Option<&'static str> {
    let text = message.to_ascii_lowercase();
    let says = |any: &[&str]| any.iter().any(|p| text.contains(p));
    let long = [
        "context_length_exceeded",
        "prompt is too long",
        "maximum context length",
        "exceeds the context window",
        "input is too long",
        "input token count exceeds",
        "exceeded model token limit",
        "prompt exceeds max length",
    ];
    if code == "context_length_exceeded" || says(&long) {
        return Some("prompt_too_long");
    }
    let signature = says(&["signature"]) && says(&["thinking", "thought"]) || says(&["bound to a different conversation"]);
    signature.then_some("thinking_signature")
}

pub mod about {
    /// 不收 temperature 这类采样参数。
    pub const NO_SAMPLING: u8 = 1;
    /// 关思考写成 `between_tools`。
    pub const BETWEEN_TOOLS: u8 = 8;
    /// Gemini 写档位、写预算。
    pub const LEVEL: u8 = 16;
    pub const BUDGET: u8 = 32;
    pub const CAN: [&str; 13] = [
        "vision", "pdf", "audio_in", "audio_out", "video_in", "image_out", "tools", "parallel_tools", "tool_choice",
        "schema", "web_search", "cache", "computer",
    ];
    /// 从低到高。
    pub const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
    pub const THINKS: [&str; 4] = ["no", "yes", "always", "default"];
    pub const NO_THINKING: u8 = 1;
    pub const ALWAYS_THINKING: u8 = 3;
}

#[repr(C)]
pub struct ConvertView<'a> {
    /// 客户端说的协议。
    pub from: u8,
    /// 上游说的协议。相同时表示只清洗，不转换。
    pub to: u8,
    pub stream: u8,
    pub request: &'a RequestView<'a>,
    /// 渠道的怪癖，JSON 对象。
    pub quirks: Str<'a>,
    pub model: Str<'a>,
    pub body: Str<'a>,
    /// 价表对 `model` 的说法。
    pub about: About,
}

pub mod event {
    /// 一个完整的 SSE 事件。`name` 可能是空串，`data` 是拼好的 data 行。
    pub const SSE: u8 = 0;
    /// 非流式响应的整个正文。
    pub const BODY: u8 = 1;
    /// 上游正常结束。
    pub const END: u8 = 2;
    /// 上游中断。插件写出该协议的错误事件，不补假的结束。
    pub const CUT: u8 = 3;
}

/// [`Out`] 接受的操作。主程序忽略并计数它不认识的编号，所以新编号不破坏旧程序。
pub mod op {
    /// request：a 是新的模型名。
    pub const MODEL: u32 = 1;
    /// request：n 是 `agent`。请求类别由主程序认。
    pub const IDENTITY: u32 = 3;
    /// request：不再转发，直接回复。n 是状态码，a 是 content-type，b 是正文。
    pub const RESPOND: u32 = 4;
    /// pick：n 是要回避的账号，a 是给人看的原因。
    pub const AVOID: u32 = 6;
    /// outbound：删掉名为 a 的头。
    pub const REMOVE_HEADER: u32 = 7;
    /// outbound：把名为 a 的头设成 b。凭据头和逐跳头会被拒绝并计数。
    pub const SET_HEADER: u32 = 8;
    /// convert 或 body：a 是要发给下一方的字节。convert_open 的 n 是 [super::convert_flags]，正文钩子和响应字节传 0。
    pub const BYTES: u32 = 9;
    /// convert：a 是丢掉的字段路径。
    pub const LOSS: u32 = 10;
    /// record、task：往表 a（清单里的后缀，主表是空串）写一行，b 是 [`List`]<[`Value`]> 的内存，n 是个数。
    pub const ROW: u32 = 11;
    /// record、task：a 是一条结论，形状与 `POST /api/findings` 相同。
    pub const FINDING: u32 = 12;
    /// record、task：弹一条系统通知，a 标题，b 正文。
    pub const NOTIFY: u32 = 13;
    /// task：发一个请求。a 是标记，b 是 `{channel, account, model, path, body, headers}`。主程序补凭据。
    pub const SEND: u32 = 14;
    /// task ACTION：a 是显示给用户的结果 JSON。也用来由 [`Host::channels`] 送回渠道列表。
    pub const RESULT: u32 = 15;
    /// 任何调用：a 是失败原因。界面上显示。n 是 1 表示外壳接住了 panic。
    pub const ERROR: u32 = 16;
    /// record、task：查询的一行，由 [`Host::query`] 送回，b 是 [`Value`] 数组，n 是个数。
    pub const QUERY_ROW: u32 = 17;
    /// task：[`Plugin::models`](super::Plugin::models) 的结果变了，请主程序重新取一次。
    /// 算花费的插件用 n 说有没有原来缺价、现在有价的写法：不是 0 就重算缺价的请求。
    pub const MODELS: u32 = 19;
    /// convert：a 是写进上游请求的推理强度。协议不同的转换写了就要报，主程序不再从正文里找。
    pub const EFFORT: u32 = 20;
    /// body：a 是命中的规则名。
    pub const RULE_HIT: u32 = 21;
    /// body：a 是拒绝本次请求的规则名。
    pub const DENY_BODY: u32 = 22;
    /// wire：只供本次响应恢复的项目别名及原路径。
    pub const RESTORE_PATH: u32 = 23;
}

/// convert_open 的请求字节标志。
pub mod convert_flags {
    /// 插件自动添加了顶层 cache_control，可以去掉后重试。
    pub const AUTO_CACHE: u64 = 1;
    /// 请求可能触发单独计费的操作。`retry_search` 关着时，只有确认未发送或上游直接拒绝才再发。
    pub const NO_REPLAY: u64 = 2;
    /// 同协议时只改了请求，回复不经插件原样转发。
    pub const REQUEST_ONLY: u64 = 4;
    /// 插件给发往 Chat、Messages 的历史回复补了空思考。主程序在上游要求补思考（R47）后重试时靠它判断改没改。
    pub const PADDED: u64 = 8;
}

#[repr(C)]
#[derive(Clone, Copy)]
pub enum Value<'a> {
    Null,
    Int(i64),
    Real(f64),
    Text(Str<'a>),
    Blob(Str<'a>),
}

/// 插件往外交东西的唯一出口。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Out {
    pub ctx: *mut c_void,
    pub put: extern "C" fn(ctx: *mut c_void, op: u32, n: u64, a: Str<'_>, b: Str<'_>),
}

impl Out {
    pub fn put(&self, op: u32, n: u64, a: Str<'_>, b: Str<'_>) {
        (self.put)(self.ctx, op, n, a, b);
    }
}

/// 主程序给插件的服务，实例存在期间一直有效。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Host {
    pub ctx: *const c_void,
    /// level：0 信息，1 警告，2 错误。
    pub log: extern "C" fn(ctx: *const c_void, level: u8, text: Str<'_>),
    /// 只读查询，一条 SELECT。只能在 record 和 task 里调用，否则经 [`op::ERROR`] 报错。至多 1 万行或 2 秒。
    pub query: extern "C" fn(ctx: *const c_void, sql: Str<'_>, args: List<'_, Value<'_>>, rows: Out) -> u8,
    /// 渠道列表，用 [`op::RESULT`] 或 [`op::ERROR`] 送回一次。只能在 record 和 task 里调用。
    pub channels: extern "C" fn(ctx: *const c_void, out: Out),
    /// 把一张 data URL 图存进数据目录，`seal` 是随图的签名（可空）。用 [`op::RESULT`] 送回文件路径，或 [`op::ERROR`]。
    pub keep_image: extern "C" fn(ctx: *const c_void, url: Str<'_>, seal: Str<'_>, out: Out),
    /// 按文件名读回存过的图。[`op::RESULT`] 的 a 是 data URL，b 是签名；读不到是 [`op::ERROR`]。
    pub load_image: extern "C" fn(ctx: *const c_void, name: Str<'_>, out: Out),
}

// SAFETY: 主程序保证 `ctx` 指向可在任意线程共享的数据。
unsafe impl Send for Host {}
// SAFETY: 同上。
unsafe impl Sync for Host {}

/// 调用结果。
pub mod status {
    pub const OK: u8 = 0;
    /// 插件自己报告的错误，原因已写进 [`super::op::ERROR`]。
    pub const FAILED: u8 = 1;
    /// 由外壳捕获到 panic。
    pub const PANICKED: u8 = 3;
}

/// `Plugin::HOOKS` 的位。没写的钩子，主程序不会调用。
pub mod hook {
    pub const REQUEST: u32 = 1;
    pub const PICK: u32 = 1 << 1;
    pub const OUTBOUND: u32 = 1 << 2;
    pub const HEAD: u32 = 1 << 3;
    pub const RECORD: u32 = 1 << 5;
    pub const TASK: u32 = 1 << 6;
    pub const CONVERT: u32 = 1 << 7;
    pub const BODY: u32 = 1 << 8;
    pub const WIRE: u32 = 1 << 9;
}

pub type This = *const c_void;

/// 边界上唯一的函数表。`Option` 为空表示不提供这个钩子。返回 `u8` 的都返回 [`status`]。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VTable {
    pub abi: u32,
    pub size: u32,
    pub hooks: u32,
    /// 失败时返回空指针，原因写进 `out`。
    pub create: extern "C" fn(host: *const Host, settings: Str<'_>, out: *const Out) -> This,
    pub configure: extern "C" fn(this: This, settings: Str<'_>, out: *const Out) -> u8,
    pub destroy: extern "C" fn(this: This) -> u8,
    pub request: Option<extern "C" fn(This, *const RequestView<'_>, *const Out) -> u8>,
    pub pick: Option<extern "C" fn(This, *const PickView<'_>, *const Out) -> u8>,
    pub outbound: Option<extern "C" fn(This, *const AttemptView<'_>, *const Out) -> u8>,
    pub body: Option<extern "C" fn(This, *const BodyView<'_>, *mut *mut c_void, *const Out) -> u8>,
    pub body_close: Option<extern "C" fn(*mut c_void) -> u8>,
    pub head: Option<extern "C" fn(This, *const HeadView<'_>, *const Out) -> u8>,
    pub record: Option<extern "C" fn(This, *const RecordView<'_>, *const Out) -> u8>,
    pub task: Option<extern "C" fn(This, *const TaskView<'_>, *const Out) -> u8>,
    /// 写出上游请求正文并返回本次转换的状态。空指针表示这个请求转不了（R14）。
    pub convert_open: Option<extern "C" fn(This, *const ConvertView<'_>, *const Out) -> *mut c_void>,
    pub convert_event: Option<extern "C" fn(This, *mut c_void, u8, Str<'_>, Str<'_>, *const Out) -> u8>,
    pub convert_close: Option<extern "C" fn(This, *mut c_void) -> u8>,
    /// 用 [`op::RESULT`] 送回官方型号的列表，见 [`Plugin::models`]。
    pub models: Option<extern "C" fn(This, *const Out) -> u8>,
    pub wire: Option<extern "C" fn(This, *const WireView<'_>, *const Out) -> u8>,
}

pub type EntryFn = extern "C" fn() -> *const VTable;

/// 编译进主程序时登记的东西。`plugin!` 宏生成它。
pub struct Entry {
    pub manifest: &'static str,
    pub vtable: &'static VTable,
}

/// 插件作者实现的接口。所有方法都可能被多个线程同时调用。
///
/// 热路径钩子（request、pick、outbound、body、head、convert）里不做 IO，不等锁，不睡眠；存取图片走 [`Host`]，主程序负责不卡住别的请求。
/// 没有配置项要更新的插件不必覆盖 `configure`。
pub trait Plugin: Send + Sync + Sized + 'static {
    const HOOKS: u32;
    /// 转换状态。不做转换的插件写 `()`。
    type Convert: Send;

    fn create(host: Host, settings: &str) -> Result<Self, String>;
    /// 换设置。状态留在 `self` 里。失败时旧设置继续有效。
    fn configure(&self, _settings: &str) -> Result<(), String> {
        Ok(())
    }
    fn request(&self, _view: &RequestView<'_>, _out: &Out) -> Result<(), String> {
        Ok(())
    }
    fn pick(&self, _view: &PickView<'_>, _out: &Out) -> Result<(), String> {
        Ok(())
    }
    fn wire(&self, _view: &WireView<'_>, _out: &Out) -> Result<(), String> {
        Ok(())
    }
    fn outbound(&self, _view: &AttemptView<'_>, _out: &Out) -> Result<(), String> {
        Ok(())
    }
    fn body(&self, _view: &BodyView<'_>, _state: &mut BodyState, _out: &Out) -> Result<(), String> {
        Ok(())
    }
    fn head(&self, _view: &HeadView<'_>) {}
    fn record(&self, _view: &RecordView<'_>, _out: &Out) -> Result<(), String> {
        Ok(())
    }
    fn task(&self, _view: &TaskView<'_>, _out: &Out) -> Result<(), String> {
        Ok(())
    }
    /// 官方型号，JSON 数组：`[{name, vendor, same: [..]}]`。`same` 是同一个模型的别的官方写法，价格也相同。
    /// 主程序用它把中转起的名字归到官方名。建配置快照时取一次；之后变了就在 task 里送一次 [`op::MODELS`]。
    fn models(&self) -> Result<String, String> {
        Ok(String::new())
    }
    fn convert_open(&self, _view: &ConvertView<'_>, _out: &Out) -> Result<Self::Convert, String> {
        Err("不支持转换".into())
    }
    fn convert_event(
        &self,
        _state: &mut Self::Convert,
        _kind: u8,
        _name: &str,
        _data: &[u8],
        _out: &Out,
    ) -> Result<(), String> {
        Ok(())
    }
}
