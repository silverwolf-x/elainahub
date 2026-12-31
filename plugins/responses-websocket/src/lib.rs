//! Responses 入站连接读取本策略实例的已校验设置。套接字和流的生命周期由转发层管理。
use elaina_plugin::{Host, Plugin, plugin};

struct ResponsesWebSocket;

impl Plugin for ResponsesWebSocket {
    const HOOKS: u32 = 0;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(Self)
    }
}

plugin!(ResponsesWebSocket);
