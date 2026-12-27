//! 四个方向的头。脱敏和存储在主程序里，这个插件拥有开关、设置和视图，都写在 `plugin.toml`。
//! 不再存一份，所以一个钩子也不用。
use elaina_plugin::{Host, Plugin, plugin};

struct Headers;

impl Plugin for Headers {
    const HOOKS: u32 = 0;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(Headers)
    }
}

plugin!(Headers);
