//! 插件的登记与分发。规则见 docs/plans/01-plugin-framework.md。
//! S0 只有接口：每个钩子都是空操作。A4 填实现。
use bytes::Bytes;
use hyper::HeaderMap;

use crate::parse::Parsed;
use crate::sqlite::Tx;
use crate::types::{AttemptState, Protocol, RequestState};

mod registry {
    use elaina_plugin::Entry;

    include!(concat!(env!("OUT_DIR"), "/plugins.rs"));
}

/// 编译进主程序的插件，由 `build.rs` 按启用的 Cargo 特性生成。
pub use registry::BUILTIN;

/// 插件要求不转发，直接回复。
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub content_type: String,
    pub body: Bytes,
}

/// 对一批候选的意见。下标对应传进来的候选数组。
#[derive(Clone, Default, Debug)]
pub struct Advice {
    pub prefer: Option<usize>,
    /// 位图。第 64 个以后的候选不能被回避。
    pub avoid: u64,
    /// 账号编号和给人看的回避原因。
    pub reasons: Vec<(u32, Box<str>)>,
}

#[derive(Clone, Debug)]
pub struct PluginError {
    pub plugin: String,
    pub reason: String,
}

/// 一对协议的转换器。S0 没有插件能提供它，所以没有任何值。
pub enum Converter {}

pub struct Opening<'a> {
    pub from: Protocol,
    pub to: Protocol,
    pub stream: bool,
    pub req: &'a RequestState,
    /// 渠道的怪癖，JSON 对象。
    pub quirks: &'a str,
    pub model: &'a str,
    pub body: &'a [u8],
}

impl Converter {
    /// 返回发给上游的正文和这次转换的状态。出错表示这个请求转不了（R14）。
    pub fn open(&self, _opening: &Opening<'_>) -> Result<(Bytes, Conversion), String> {
        match *self {}
    }
}

/// 一次进行中的转换。
pub enum Conversion {}

impl Conversion {
    /// `kind` 见 `elaina_plugin::event`。要发给客户端的字节追加到 `out`。
    pub fn event(&mut self, _kind: u8, _name: &str, _data: &[u8], _out: &mut Vec<Bytes>) -> Result<(), String> {
        match *self {}
    }

    /// 转换时丢掉的字段路径。
    pub fn losses(self) -> Vec<Box<str>> {
        match self {}
    }
}

/// 一份配置快照里启用的插件。旧请求拿着旧的一份跑完。
#[derive(Default)]
pub struct Plugins {}

impl Plugins {
    /// 选路前调用一次。返回值不为空时直接回复客户端。
    pub fn request(&self, _req: &mut RequestState) -> Option<Reply> {
        None
    }

    pub fn pick(&self, _req: &RequestState, _all: &[elaina_plugin::Candidate]) -> Advice {
        Advice::default()
    }

    /// 改将要发出的头。这时还没有注入凭据。出错表示请求必须失败（R01）。
    pub fn outbound(&self, _attempt: &AttemptState<'_>, _headers: &mut HeaderMap) -> Result<(), String> {
        Ok(())
    }

    pub fn head(&self, _attempt: &AttemptState<'_>, _status: u16, _headers: &HeaderMap, _in_stream: bool) {}

    /// 返回 true 表示这次尝试不算数，换下一个。`outcome` 见 `elaina_plugin::outcome`。
    pub fn end(&self, _attempt: &AttemptState<'_>, _outcome: u8, _rule: u8) -> bool {
        false
    }

    pub fn converter(&self, _from: Protocol, _to: Protocol) -> Option<Converter> {
        None
    }

    /// 在写线程上、一批请求共用的事务里调用。
    pub fn record(&self, _record: &Parsed, _tx: &Tx<'_>) -> Vec<PluginError> {
        Vec::new()
    }

    /// 有启用的插件要读请求正文。
    pub fn needs_body(&self) -> bool {
        false
    }
}
