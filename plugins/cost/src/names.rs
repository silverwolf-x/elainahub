//! 价表的键。编译期生成价表和运行时查价用同一个写法。

/// 小写，去掉路由前缀，点换成横线：`anthropic/claude-opus-5.6` 和 `claude-opus-5-6` 是同一个键。
pub fn key(model: &str) -> String {
    model.rsplit('/').next().unwrap_or(model).to_lowercase().replace(['.', '@'], "-")
}
