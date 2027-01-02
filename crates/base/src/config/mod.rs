//! 配置的结构。读写在下面几个子模块里，规则见 docs/plans/16-config-storage.md。
//!
//! `config.toml` 是唯一来源，这里的类型都由它解析得出。密钥只有引用，本体在 `Secrets`。
pub(crate) mod disk;
mod edit;
mod file;
mod read;
#[path = "../../../../plugins/codex-fidelity/src/profile.rs"]
pub(crate) mod profile;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use crate::forward::upstream::private_url;
pub use edit::{Draft, EditError, Prepared, free, split};
pub use file::{Backup, ConfigFile};
pub(crate) use read::{check_listen, is_reference};

use crate::now_ms;
use crate::routing::rules::Codes;
use crate::said::Said;
use crate::secrets::hex;
use crate::store::redact::HeaderRules;
use crate::types::{
    AccountConfig, AccountKind, Availability, Discovery, HiddenCheck, Protocol, StorageConfig, Strategy, WebSearchModels,
    WebSearchSupport,
};

/// 一个渠道的发现缓存。
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Found {
    /// 用哪个地址探测的。和配置里的 `base_url` 不同就作废重测。
    #[serde(default)]
    pub from: String,
    pub discovery: Option<Discovery>,
    /// 只有端点和模型，余额、延迟和隐藏提示词还没测。重启后靠它接着测完。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    #[serde(default)]
    pub hidden: Vec<HiddenCheck>,
}

/// `discovery.json` 的内容，按渠道编号。删掉会重新探测。
pub type Cache = BTreeMap<u32, Found>;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:8417";
/// 默认客户端的编号。
pub const DEFAULT_CLIENT: &str = "default";

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    #[default]
    Inference,
    /// 只能读事实、写结论。
    Detector,
}

/// 一把客户端密钥。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientConfig {
    pub id: String,
    /// `secret:名字`。
    pub key: String,
    /// 能用的模型，支持末尾 `*`。
    pub models: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub role: Role,
    #[serde(default)]
    pub codex_profile: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteKind {
    NewApi,
    Sub2api,
}

/// 站点里分组的先后怎么来。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteOrder {
    /// 倍率低的先用。
    #[default]
    Ratio,
    /// 用户自己排。
    Manual,
}

/// 一个导入过的站点，页面上是一个渠道，它的每个分组是一个 `[[upstream]]`。
#[derive(Clone, Debug)]
pub struct SiteConfig {
    pub id: u32,
    /// 没写时是 `base_url` 的主机名。
    pub name: String,
    /// 关着时里面的分组都不参与选路，分组自己的开关不变。
    pub enabled: bool,
    pub order: SiteOrder,
    /// 粘贴密钥来的没有登录，不知道是哪一种。
    pub kind: Option<SiteKind>,
    pub base_url: String,
    /// 账号或邮箱。空着时 `secret` 是访问令牌。
    pub user: String,
    pub user_id: Option<u64>,
    /// `secret:名字`，密码或访问令牌。粘贴密钥来的是空的。
    pub secret: String,
    /// 分组名对渠道编号。
    pub groups: BTreeMap<String, u32>,
    /// 分组名对倍率，上次导入或同步时读到的。读不到的没有。
    pub ratios: BTreeMap<String, f64>,
    /// 站点上的密钥编号对账号编号，同步时按它认。
    pub keys: BTreeMap<String, u32>,
    /// 用户不要的密钥编号（导入时没选的、本地删掉的），同步不加回来。
    pub skipped: BTreeSet<i64>,
    /// 同步停用的渠道和账号编号，站点上恢复了就启用。用户关掉的不在里面。
    pub stopped: BTreeSet<u32>,
}

impl SiteConfig {
    /// 存着登录，能同步。
    pub fn logged(&self) -> bool {
        !self.secret.is_empty()
    }
}

/// 地址里的主机。带端口，同一台机器上的两个站点才分得开。
pub fn host(base: &str) -> &str {
    base.split('/').nth(2).unwrap_or(base)
}

/// 查组织 API 花费用的设置，只在官方 Anthropic 渠道上有意义。
#[derive(Clone, Default, Debug)]
pub struct SpendConfig {
    /// `secret:名字`，Admin 密钥。空着时不查。
    pub admin_key: String,
    /// 额度金额（美元），0 表示只显示已花。
    pub credit: f64,
    /// 每月几号更新，0 表示按自然月。
    pub credit_day: u8,
    /// 一次性额度的发放日 `YYYY-MM-DD`。
    pub credit_since: String,
}

/// 一个渠道，配置文件里叫 `upstream`。
#[derive(Clone, Debug)]
pub struct Channel {
    pub id: u32,
    pub name: String,
    /// 能不能参与选路：自己开着，所在的站点也开着。
    pub enabled: bool,
    /// 渠道自己的开关。
    pub own_enabled: bool,
    /// 预设名，见 `channels/`。空串表示没有用预设。
    pub preset: String,
    /// 原生 Responses 压缩能力。渠道写明的值盖过预设，没写就继承预设。
    pub compact: Availability,
    pub strategy: Strategy,
    /// 同一会话尽量回到同一账号。
    pub sticky: bool,
    /// Responses 接口走上游 WebSocket，默认关。
    pub websocket: bool,
    /// 流开始后这么多秒没有新字节就断开。
    pub stream_timeout: u32,
    pub own_stream_timeout: Option<u32>,
    /// 每次尝试等待响应头和首块数据的时限，0 不限。
    pub first_timeout: u32,
    pub own_first_timeout: Option<u32>,
    /// 上游回这些状态码时原地重试，次数用完换下一个候选。空的只用内置规则。
    pub retry_codes: Codes,
    /// 渠道自己写的值；空的是跟全局，上面两个字段已经填好生效值。
    pub own_strategy: Option<Strategy>,
    pub own_sticky: Option<bool>,
    pub proxy: String,
    pub allow_private: bool,
    pub aliases: BTreeMap<String, String>,
    pub accounts: Vec<AccountConfig>,
    pub spend: SpendConfig,
    /// 用户填的地址，重新发现时从它开始。空串表示只用手写的端点。
    pub base_url: String,
    /// 余额记在哪个站点上：是那个站点的分组，这里不再逐个密钥查。贴密钥导入、手工和改过地址的渠道没有。
    pub wallet: Option<u32>,
    /// 生效的端点和模型：发现结果是缓存，存在 `discovery.json`；配置里手写的 `endpoints` 和 `models` 盖过它。
    pub discovery: Discovery,
    /// `models` 是配置里手写的，不是发现结果。
    pub models_written: bool,
    pub web_search: BTreeMap<Protocol, WebSearchModels>,
    /// 隐藏提示词的检测记录。
    pub hidden: Vec<HiddenCheck>,
}

impl Channel {
    pub fn web_search(
        &self, protocol: Protocol, prefix: &str, model: &str, kind: AccountKind,
    ) -> Option<WebSearchSupport> {
        let lookup = |entry: &WebSearchModels| {
            if entry.prefix == prefix { entry.models.get(model).copied() } else { None }
        };
        let configured = self.web_search.get(&protocol).and_then(lookup);
        let advertised = if protocol == Protocol::Messages && kind == AccountKind::ApiKey {
            self.discovery.messages_web_search.as_ref().and_then(lookup)
        } else {
            None
        };
        // 手动写的盖过自动发现的。
        let (supported, source) = match (configured, advertised) {
            (Some(known), _) => (known, "config"),
            (None, Some(known)) => (known, "models"),
            (None, None) => return None,
        };
        let max_uses = match protocol {
            Protocol::Messages => true,
            Protocol::Responses => kind == AccountKind::ApiKey
                && crate::channels::discover::preset("openai").is_some_and(|p| prefix == p.prefix(protocol)),
            _ => false,
        };
        Some(WebSearchSupport { supported, source, max_uses })
    }

    pub(crate) fn has_api_key(&self) -> bool {
        self.accounts.iter().any(|a| a.kind == AccountKind::ApiKey)
    }

    /// 只有登录账号、又没写模型列表。只有它接没列出的名字；有 API 密钥的列表空着多半是没抓到，不猜。
    pub(crate) fn unlisted_login(&self) -> bool {
        self.discovery.models.is_empty() && !self.has_api_key()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelTarget {
    pub upstream: u32,
    pub model: String,
}

/// 用户自己定义的模型：别名、分组和换路是同一件事。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelConfig {
    pub name: String,
    /// 前面的用不了才用后面的。
    pub targets: Vec<ModelTarget>,
}

/// 用户对一个模型名的改动，配置里是 `[name."官方名"]`。
#[derive(Clone, Debug)]
pub struct NameConfig {
    /// 匹配整个干净的名字。`None` 沿用默认规则。
    pub pattern: Option<String>,
    pub enabled: Option<bool>,
    /// 名字末尾的强度要不要拆出来，默认拆。
    pub split: bool,
}

/// 更新查哪一类版本。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Release,
    Prerelease,
}

#[derive(Clone, Copy, Debug)]
pub struct UpdateConfig {
    pub channel: UpdateChannel,
    /// 启动后和每 24 小时查一次。
    pub auto: bool,
}

impl Default for UpdateConfig {
    fn default() -> UpdateConfig {
        UpdateConfig { channel: UpdateChannel::Release, auto: true }
    }
}

/// 一个插件的开关和设置。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FeatureConfig {
    /// `None` 表示用清单里的默认值。
    pub enabled: Option<bool>,
    /// `dll` 表示同名时用外部文件，`builtin` 和空串用内置的。别的值读配置时就拒绝。
    #[serde(default, rename = "use")]
    pub source: String,
    #[serde(flatten)]
    pub settings: Map<String, Value>,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// 每次改动加一。从启动时刻开始数，所以重启前的版本号不会碰巧对上。
    pub revision: u64,
    /// `ui/locales/` 里的语言名。网页、托盘和给客户端的报错都用它。
    pub language: String,
    pub listen: String,
    /// 除本机名字以外，管理接口还接受哪些 Host。反向代理和局域网访问用。
    pub allowed_hosts: Vec<String>,
    pub image_base_url: String,
    /// 全局代理。渠道和账号没有写自己的代理时用它。
    pub proxy: String,
    /// 限制模型：只放行模型页里打开的和自定义的。关着时没写开关的名字都放行。
    pub restrict_models: bool,
    /// 会话多少分钟没有请求就不再固定账号，0 是不固定。
    pub sticky_minutes: u32,
    /// 账号额度用到百分之几就先用别的，0 是不管。
    pub quota_percent: u16,
    /// 回复是空的就换一家重试，会再收一次费。
    pub retry_empty: bool,
    /// 带联网搜索工具的跨协议请求失败后也重试和换渠道，可能多收一次搜索费。
    pub retry_search: bool,
    pub max_body_mb: u32,
    pub max_total_body_mb: u32,
    pub wait_timeout: u32,
    /// 仅计开始发送的尝试，包含首次。0 不限。
    pub max_tries: u32,
    /// 同一候选的暂态重试次数，确认未发送时可在限时内重新轮选。
    pub max_same_channel_retries: u32,
    /// 暂态失败后再次发送前的等待毫秒数，实际至少 1 毫秒。
    pub retry_delay_ms: u32,
    /// 凭据连续被上游拒绝（R31）几次就停用账号。0 不停用，只按 R31 冷却。
    pub auto_disable_times: u32,
    /// 渠道没写时的流中断超时（秒）。
    pub stream_timeout: u32,
    /// 渠道没写时等上游响应头的超时（秒）。
    pub first_timeout: u32,
    pub stream_header_after: u32,
    pub stream_keepalive: u32,
    pub stream_preamble_idle: u32,
    pub stream_progress_timeout: u32,
    /// 渠道没写时用的账号挑法和粘性。
    pub strategy: Strategy,
    pub sticky: bool,
    pub close_to_tray: bool,
    pub clients: Vec<ClientConfig>,
    /// 导入过的站点。
    pub sites: Vec<SiteConfig>,
    /// 照文件里的先后，前面的先用。
    pub channels: Vec<Channel>,
    pub models: Vec<ModelConfig>,
    pub names: BTreeMap<String, NameConfig>,
    pub features: BTreeMap<String, FeatureConfig>,
    pub storage: StorageConfig,
    pub update: UpdateConfig,
    /// 存哪些请求头和响应头、存多久。
    pub headers: HeaderRules,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            revision: now_ms().unsigned_abs(),
            language: crate::said::DEFAULT.into(),
            listen: DEFAULT_LISTEN.into(),
            allowed_hosts: Vec::new(),
            image_base_url: String::new(),
            proxy: String::new(),
            restrict_models: false,
            sticky_minutes: 60,
            quota_percent: 95,
            retry_empty: false,
            retry_search: true,
            max_body_mb: 0,
            max_total_body_mb: 0,
            wait_timeout: 0,
            max_tries: 0,
            max_same_channel_retries: 2,
            retry_delay_ms: 1000,
            auto_disable_times: 3,
            stream_timeout: 180,
            first_timeout: 600,
            stream_header_after: 60,
            stream_keepalive: 30,
            stream_preamble_idle: 300,
            stream_progress_timeout: 600,
            strategy: Strategy::default(),
            sticky: true,
            close_to_tray: false,
            clients: Vec::new(),
            sites: Vec::new(),
            channels: Vec::new(),
            models: Vec::new(),
            names: BTreeMap::new(),
            features: BTreeMap::new(),
            storage: StorageConfig::default(),
            update: UpdateConfig::default(),
            headers: HeaderRules::default(),
        }
    }
}

impl Config {
    pub fn channel(&self, id: u32) -> Option<&Channel> {
        self.channels.iter().find(|c| c.id == id)
    }

    /// 账号和它所在的渠道。
    pub fn account(&self, id: u32) -> Option<(&Channel, &AccountConfig)> {
        self.channels.iter().find_map(|c| Some((c, c.accounts.iter().find(|a| a.id == id)?)))
    }
}

pub fn random_hex(bytes: usize) -> Result<String, Said> {
    let mut buf = vec![0u8; bytes];
    graviola::random::fill(&mut buf).map_err(|_| Said::new("config.random"))?;
    Ok(hex(&buf))
}

pub fn new_client_key() -> Result<String, Said> {
    Ok(format!("eh-{}", random_hex(24)?))
}
