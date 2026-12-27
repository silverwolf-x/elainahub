//! 浏览器登录和令牌刷新的协议部分。规则见 docs/plans/04 和 05。S0 只有接口，A2 填实现。
use crate::types::{AccountKind, LoginStatus, Secret};
use crate::upstream::HttpClient;

/// 登录成功后由调用方保存账号，返回账号编号。
pub type OnLogin = Box<dyn FnOnce(Secret) -> Result<u32, String> + Send>;

/// 进行中的登录。每家同时只有一个，新的顶掉旧的。
#[derive(Default)]
pub struct Logins {}

impl Logins {
    /// 返回查进度用的编号和授权网址。网址由界面打开。
    pub async fn start(
        &self,
        _kind: AccountKind,
        _client: HttpClient,
        _done: OnLogin,
    ) -> Result<(String, LoginStatus), String> {
        Err("这个版本还不支持登录".into())
    }

    pub fn status(&self, _ticket: &str) -> Option<LoginStatus> {
        None
    }

    /// 用户把跳转后的网址粘回来。
    pub async fn callback(&self, _ticket: &str, _url: &str) -> Result<LoginStatus, String> {
        Err("没有这个登录".into())
    }

    pub fn cancel(&self, _ticket: &str) {}
}
