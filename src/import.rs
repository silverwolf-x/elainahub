//! 认出各种账号文件。规则见 docs/plans/04-login-import.md。S0 只有接口，A2 填实现。
use crate::types::{AccountKind, Secret};

/// 一次可以粘贴多个。每一条要么是账号，要么是没认出来的原因。原因里不含凭据。
pub fn parse_import(_text: &str) -> Vec<Result<(AccountKind, Secret), String>> {
    vec![Err("这个版本还不支持导入".into())]
}

/// 读本机的登录文件。只有用户点了按钮才能调用。
pub fn read_local(_kind: AccountKind) -> Result<String, String> {
    Err("这个版本还不支持导入".into())
}
