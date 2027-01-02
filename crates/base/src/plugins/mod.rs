//! 插件的登记和分发。规则见 docs/plans/01-plugin-framework.md，契约见 `sdk/`。
//!
//! 每个钩子一个数组，只放启用了的插件，所以没人用的钩子只是一次空判断。
//! 一次钩子 O(启用的插件数)，视图在栈上，插件没有交出操作时不分配。
mod dll;
mod feed;
mod instance;
mod manifest;
mod plan;
mod table;
mod task;
mod view;

pub use manifest::Same;

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use bytes::Bytes;
use elaina_plugin::{BodyView, Entry, RuleHit, Str, hook, operation, status};
use hyper::Uri;
use hyper::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::channels::{discover, names::Model};
use crate::config::FeatureConfig;
use crate::reply::numbered;
use crate::said::{self as locale, Said};
use crate::secrets::Secrets;
use crate::store::parse::Parsed;
use crate::store::put_finding;
use crate::store::sqlite::{Db, DbError, Tx};
use crate::types::{AttemptState, Availability, Protocol, RequestState};
use crate::{App, now_ms};

use instance::{Instance, Op, Reads, Sink, allow, reading};

/// `[feature.<id>]` 里记着用户确认过的外部文件哈希的键。
pub const PIN: &str = "sha256";

/// 管价格的插件。
pub(crate) const PRICES: &str = "cost";
const PROMPT_RULES: &str = "prompt-rules";

/// 事件列表的长度。
const EVENTS: usize = 200;
/// 同一条通知一小时内只记一次。
const REPEAT_MS: i64 = 3_600_000;

/// 插件给人看的话变成 [`Said`]：一串文字原样放进 `detail`，`said!` 的 JSON 见 [`scoped`]。
pub fn said(plugin: &str, told: &str) -> Said {
    let mut value = Value::from(told);
    scoped(plugin, &mut value);
    Said::deserialize(&value).unwrap_or_else(|_| Said::new("error.detail").with("detail", told))
}

/// 把插件交来的值里每一处 `said!`（对象或它写成的字符串，嵌在参数和列表里的也算）换成页面认的对象，
/// 键补上 `plugin.<id>.`。带点的是网关自己的键。别的值不动。时间 O(值的大小 × 嵌套层数)。
fn scoped(plugin: &str, value: &mut Value) {
    match value {
        Value::String(text) if text.starts_with('{') => {
            if let Ok(mut inner) = serde_json::from_str::<Value>(text)
                && inner["key"].is_string()
                && inner["args"].is_object()
            {
                scoped(plugin, &mut inner);
                *value = inner;
            }
        }
        Value::Array(all) => all.iter_mut().for_each(|one| scoped(plugin, one)),
        Value::Object(map) => {
            if map.get("args").is_some_and(Value::is_object)
                && let Some(Value::String(key)) = map.get_mut("key")
                && !key.contains('.')
            {
                *key = format!("plugin.{plugin}.{key}");
            }
            map.values_mut().for_each(|one| scoped(plugin, one));
        }
        _ => {}
    }
}

/// 没有页面时写成文字：插件的键在它清单的 `[text]` 里查，别的在网关的语言文件里查。
pub fn plain(plugin: &str, told: &str, words: &Value, language: &str) -> String {
    written(said(plugin, told).into(), words, language)
}

fn written(mut told: Value, words: &Value, language: &str) -> String {
    if let Some(args) = told["args"].as_object_mut() {
        args.values_mut().for_each(|one| render(one, words, language));
    }
    let own = told["key"].as_str().and_then(|key| key.strip_prefix("plugin.")?.rsplit('.').next());
    let phrase = own.and_then(|key| words[key][language].as_str().or_else(|| words[key]["zh"].as_str()));
    let Some(phrase) = phrase else {
        return Said::deserialize(&told).map_or_else(|_| told.to_string(), |said| said.text(language));
    };
    told["args"].as_object().into_iter().flatten().fold(phrase.to_owned(), |all, (name, value)| {
        all.replace(&format!("%{{{name}}}"), &locale::show(name, value, language))
    })
}

/// 参数里的另一句话先写成文字。
fn render(value: &mut Value, words: &Value, language: &str) {
    if value.get("key").is_some() {
        *value = written(value.take(), words, language).into();
    } else if let Value::Array(all) = value {
        all.iter_mut().for_each(|one| render(one, words, language));
    }
}

/// 网关自己的话，写成能和插件的话存在一处的字符串。
fn coded(said: Said) -> String {
    Value::from(said).to_string()
}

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
    /// 位图。第 64 个以后的候选不能被回避。全部都回避时原样给出，由选路决定照常用。
    pub avoid: u64,
    /// 账号编号和给人看的回避原因。
    pub reasons: Vec<(u32, Said)>,
}

#[derive(Clone, Debug)]
pub struct PluginError {
    pub plugin: String,
    pub reason: String,
}

#[derive(Default)]
pub struct BodyStates(Vec<Option<BodySlot>>);

struct BodySlot {
    input: Bytes,
    plugin: Arc<Instance>,
    state: *mut c_void,
}

// SAFETY: SDK BODY 状态要求 Send。只由持有本次请求的任务使用，并由同一个插件释放。
unsafe impl Send for BodySlot {}

impl Drop for BodySlot {
    fn drop(&mut self) {
        if let Some(close) = self.plugin.vtable.body_close.filter(|_| !self.state.is_null())
            && close(self.state) != status::OK
        {
            self.plugin.complain(&coded(Said::new("error.plugin.body_close")));
        }
    }
}

pub struct BodyEdit {
    pub body: Option<Bytes>,
    pub rules: Vec<Box<str>>,
    pub denied: Option<Said>,
}

pub struct Recorded {
    pub errors: Vec<PluginError>,
    /// 用户开着花费插件，这个请求却没算成。
    pub unbilled: bool,
}

/// 插件留给用户看的一条消息。
#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub time_ms: i64,
    pub plugin: String,
    /// info、warn、error，或 notify（要弹系统通知）。
    pub kind: &'static str,
    /// 只有 notify 有。
    pub title: Option<Said>,
    pub text: Said,
}

/// 弹系统通知的办法：标题和正文。
type Popup = Box<dyn Fn(String, String) + Send + Sync>;

/// 去掉用户名、密码和参数，只留协议、主机和路径。读不懂就不给。
fn plain_url(url: &str) -> String {
    let Ok(uri) = url.parse::<Uri>() else { return String::new() };
    let host = uri.authority().and_then(|a| a.as_str().rsplit('@').next()).unwrap_or_default();
    format!("{}://{host}{}", uri.scheme_str().unwrap_or("http"), uri.path())
}

/// 各份配置快照共用的状态。
pub struct Core {
    /// 数据目录里的 `plugins`。
    dir: PathBuf,
    builtins: Vec<plan::Builtin>,
    app: OnceLock<Weak<App>>,
    secrets: OnceLock<Arc<Secrets>>,
    /// 有托盘图标时才有。
    popup: OnceLock<Popup>,
    /// 写线程建完一批表时通知定时任务。
    migrated: Arc<Notify>,
    state: Mutex<State>,
    faulted: AtomicBool,
}

#[derive(Default)]
struct State {
    /// 外部插件暂停的原因。空串表示没有暂停。
    paused: String,
    /// 本进程写了 `.running`，正常退出时要删。
    marked: bool,
    /// 自动停用的插件和原因。
    stops: BTreeMap<String, String>,
    files: Vec<Arc<dll::File>>,
    /// 现在读不了插件目录的原因。空串表示正常。
    folder: String,
    events: std::collections::VecDeque<Event>,
    /// 选路时出错、又不能跳过的插件：请求编号和原因。到 `outbound` 时让请求失败。
    faults: std::collections::VecDeque<(u64, Said)>,
}

impl Default for Core {
    fn default() -> Core {
        Core::new(PathBuf::new(), Vec::new())
    }
}

impl Core {
    fn new(dir: PathBuf, builtins: Vec<plan::Builtin>) -> Core {
        Core {
            dir,
            builtins,
            app: OnceLock::new(),
            secrets: OnceLock::new(),
            popup: OnceLock::new(),
            migrated: Arc::default(),
            state: Mutex::default(),
            faulted: AtomicBool::new(false),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn known(&self) -> Option<&Secrets> {
        self.secrets.get().map(|s| &**s)
    }

    /// 记一条事件。一小时内重复的通知不记，返回 false。
    fn event(&self, plugin: &str, kind: &'static str, title: &str, text: &str) -> bool {
        let title = (!title.is_empty()).then(|| said(plugin, title));
        let text = said(plugin, text);
        let now = now_ms();
        let mut state = self.state();
        let same = |e: &Event| e.kind == kind && e.plugin == plugin && e.title == title && e.text == text;
        if kind == "notify" && state.events.iter().any(|e| same(e) && (0..REPEAT_MS).contains(&(now - e.time_ms))) {
            return false;
        }
        if state.events.len() == EVENTS {
            state.events.pop_front();
        }
        state.events.push_back(Event {
            time_ms: now,
            plugin: plugin.to_owned(),
            kind,
            title,
            text,
        });
        true
    }

    /// 设置里的语言。程序还没有就绪时是默认的。
    fn language(&self) -> String {
        let app = self.app.get().and_then(Weak::upgrade);
        app.map_or_else(|| locale::DEFAULT.to_owned(), |app| app.config().language.clone())
    }

    /// 插件的通知。没有页面，按设置的语言写成文字。
    fn notify(&self, manifest: &manifest::Manifest, title: &str, text: &str) {
        let id = &manifest.id;
        if !self.event(id, "notify", title, text) {
            return;
        }
        let Some(popup) = self.popup.get() else { return };
        let language = self.language();
        let shown = |told: &str| {
            let text = plain(id, told, &manifest.text, &language);
            match self.known() {
                Some(known) => known.mask(text),
                None => text,
            }
        };
        popup(shown(title), shown(text));
    }

    /// 给插件看的渠道列表，形状见 `Host::channels`。按渠道、端点、账号和模型总量线性遍历。
    fn channels(&self) -> Result<String, String> {
        let app = self.app.get().and_then(Weak::upgrade).ok_or_else(not_ready)?;
        let config = app.config();
        let all = config.channels.iter().map(|c| {
            let found = discover::shown(c);
            let usable = found.endpoints.iter().filter(|e| e.status != Availability::No);
            let accounts = c.accounts.iter();
            json!({
                "id": c.id,
                "name": c.name,
                "vendor": found.vendor,
                "base_url": plain_url(if c.base_url.is_empty() { &found.base_url } else { &c.base_url }),
                "enabled": c.enabled,
                "protocols": usable.map(|e| e.protocol).collect::<Vec<_>>(),
                "models": found.models,
                "aliases": c.aliases,
                "accounts": accounts
                    .map(|a| json!({ "id": a.id, "label": a.label, "kind": a.kind, "enabled": a.enabled }))
                    .collect::<Vec<_>>(),
            })
        });
        // 名字和别名是用户写的，里面可能有密钥。
        let mut all: Value = all.collect();
        app.secrets.mask_json(&mut all);
        Ok(all.to_string())
    }

    fn stop(&self, plugin: &str, reason: &str) {
        self.state().stops.insert(plugin.to_owned(), reason.to_owned());
        self.event(plugin, "error", "", reason);
    }

    fn marker(&self) -> PathBuf {
        self.dir.join(".running")
    }

    /// 加载外部代码之前先留下标记。留不下就不能加载：崩了之后没法知道是它。
    fn mark(&self) -> Result<(), String> {
        let mut state = self.state();
        if !state.marked {
            std::fs::write(self.marker(), "").map_err(|e| {
                coded(Said::new("error.plugin.write").with("path", self.marker().display().to_string()).with("detail", e.to_string()))
            })?;
            state.marked = true;
        }
        Ok(())
    }

    /// 一次调用交出的行要么全写，要么全不写。
    pub fn save(&self, manifest: &manifest::Manifest, tx: &Tx<'_>, ops: Vec<Op>) -> Result<(), String> {
        // 只有一条语句时它自己就是原子的。
        let grouped = ops.len() > 1;
        let sql = |text: &str| {
            let run = || tx.cached(text)?.run(&[]);
            if grouped { run().map_err(|e| e.to_string()) } else { Ok(()) }
        };
        sql("SAVEPOINT plugin")?;
        let wrote = ops.into_iter().try_for_each(|op| match op {
            Op::Row(name, row) => {
                let table = manifest.tables.iter().find(|t| t.name == name);
                table.ok_or_else(|| coded(Said::new("error.plugin.no_table").with("name", name.as_str())))?.write(tx, &row)
            }
            Op::Finding(finding) => {
                let finding = self.known().map_or(Ok(finding.clone()), |known| known.mask_finding(&finding).map_err(coded))?;
                put_finding(tx, &finding).map_err(|e| coded(Said::new("error.plugin.finding").with("detail", e.to_string())))
            }
            Op::Notify(title, text) => {
                self.notify(manifest, &title, &text);
                Ok(())
            }
            _ => Ok(()),
        });
        if wrote.is_err() {
            sql("ROLLBACK TO plugin")?;
        }
        sql("RELEASE plugin")?;
        wrote
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if self.state().marked {
            // 删不掉时没有地方可报；结果是下次启动时外部插件先暂停，用户会看到。
            let _ = std::fs::remove_file(self.marker());
        }
    }
}

/// `--safe`：这次启动不加载外部插件。
static SAFE: AtomicBool = AtomicBool::new(false);

/// 要在 `Gateway::start` 之前调用。
pub fn safe_start() {
    SAFE.store(true, Relaxed);
}

/// 开启的 Codex 客户端能力。版本下限在配置快照建立时解析。
pub struct CodexFidelity {
    pub default_profile: String,
    pub cli_history: Vec<String>,
    pub desktop_history: Vec<String>,
    pub claude_adaptation: bool,
    pub codex_adaptation: bool,
    pub account_request_fields: bool,
    pub catalog_refresh_seconds: u64,
    pub cli_version: Option<semver::Version>,
    pub quota_warmup_seconds: u64,
    pub require_codex_client: bool,
    pub min_desktop: Option<semver::Version>,
    pub min_cli: Option<semver::Version>,
}

impl CodexFidelity {
    pub fn negotiated_version(&self, key_profile: &str) -> Option<hyper::header::HeaderValue> {
        let selection = if key_profile.is_empty() { &self.default_profile } else { key_profile };
        let (preset, mode) = selection.split_once('/')?;
        let history = match preset {
            "cli" => &self.cli_history,
            "desktop" => &self.desktop_history,
            _ => return None,
        };
        let version = if mode == "latest" {
            history.first()?.as_str()
        } else if let Some(lag) = mode.strip_prefix("lag-") {
            history.get(lag.parse::<usize>().ok()?)?.as_str()
        } else {
            mode
        };
        hyper::header::HeaderValue::from_str(version).ok()
    }
}

/// 一份配置快照里启用的插件。旧请求拿着旧的一份跑完。
#[derive(Default)]
pub struct Plugins {
    core: Arc<Core>,
    /// 生成这一份时用的配置。
    features: BTreeMap<String, FeatureConfig>,
    /// 运行中的，按 `order` 排好。
    all: Vec<Arc<Instance>>,
    /// 本来要运行、却没能启动的，以及原因。
    failed: BTreeMap<String, String>,
    /// 用户要它运行、生成这一份时就不能运行的，以及原因。整体暂停的不算。
    refused: BTreeMap<String, String>,
    request: Vec<Arc<Instance>>,
    pick: Vec<Arc<Instance>>,
    outbound: Vec<Arc<Instance>>,
    body: Vec<Arc<Instance>>,
    wire: Vec<Arc<Instance>>,
    head: Vec<Arc<Instance>>,
    record: Vec<Arc<Instance>>,
    converters: Vec<(Protocol, Protocol, Arc<Instance>)>,
    keeps_body: bool,
    codex_fidelity: Option<(Arc<Instance>, CodexFidelity)>,
}

/// 编号的低 10 位在低流量时总是 0，混进毫秒那一段才能 64 取 1。
fn sampled(id: u64) -> bool {
    (id ^ (id >> 10)) & 63 == 0
}

/// 客户端和日志读不到插件的语言表，所以先按设置的语言写成文字。
fn worded(plugin: &Instance, why: &str) -> String {
    plain(plugin.id(), why, &plugin.manifest.text, &plugin.core().language())
}

fn failure(plugin: &Instance, why: &str) -> Said {
    Said::new("error.plugin.failed").with("id", plugin.id()).with("why", worded(plugin, why))
}

fn not_ready() -> String {
    coded(Said::new("error.plugin.not_ready"))
}

impl Plugins {
    /// 启动时调用一次。`dir` 是数据目录，外部插件在它的 `plugins/` 里。`builtins` 是编译进主程序的。
    pub fn load(dir: &Path, builtins: &[&'static Entry], features: &BTreeMap<String, FeatureConfig>) -> Arc<Plugins> {
        let builtins = builtins.iter().map(|entry| plan::Builtin::new(*entry)).collect();
        let core = Arc::new(Core::new(dir.join("plugins"), builtins));
        if let Err(e) = std::fs::create_dir_all(&core.dir) {
            let dir = core.dir.display().to_string();
            core.event("", "error", "", &coded(Said::new("error.plugin.mkdir").with("path", dir).with("detail", e.to_string())));
        }
        let crashed = core.marker().exists();
        if crashed {
            core.state().paused = coded(Said::new("error.plugins.crashed"));
        } else if SAFE.load(Relaxed) {
            core.state().paused = coded(Said::new("error.plugins.safe"));
        }
        if let Err(why) = dll::clean(&core.dir, &core.scan()) {
            core.event("", "warn", "", &why);
        }
        Arc::new(Plugins { core, ..Plugins::default() }).rebuild(features)
    }

    /// 给出会话指纹和凭据过滤要用的密钥。
    pub fn attach(&self, secrets: Arc<Secrets>) {
        // 只有第一次有效，重复调用给的是同一份。
        let _ = self.core.secrets.set(secrets);
    }

    /// 程序就绪后调用一次，要在 tokio 运行时里：开始定时调用，允许插件代发请求。
    pub fn start(app: &Arc<App>) {
        let plugins = app.snapshot().plugins.clone();
        plugins.attach(app.secrets.clone());
        if plugins.core.app.set(Arc::downgrade(app)).is_ok() {
            tokio::spawn(task::ticker(Arc::downgrade(app), plugins.core.migrated.clone()));
        }
    }

    /// 有托盘图标的窗口程序登记怎么弹通知。没有登记就只进事件列表。只有第一次有效。
    pub fn on_notify(&self, popup: Popup) {
        let _ = self.core.popup.set(popup);
    }

    /// 外部插件暂停的原因。没有表示没有暂停。
    pub fn paused(&self) -> Option<Said> {
        let why = self.core.state().paused.clone();
        (!why.is_empty()).then(|| said("", &why))
    }

    /// 现在读不了插件目录的原因。没有表示正常。
    pub fn folder_trouble(&self) -> Option<Said> {
        let why = self.core.state().folder.clone();
        (!why.is_empty()).then(|| said("", &why))
    }

    /// 插件目录又能读了，就撤掉那条原因。只列名字，不读文件。
    pub fn recheck_folder(&self) {
        let readable = match std::fs::read_dir(&self.core.dir) {
            Ok(mut all) => all.all(|entry| entry.is_ok()),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
        if readable {
            self.core.state().folder.clear();
        }
    }

    /// 恢复外部插件。之后要重新生成快照才会加载。
    pub fn resume(&self) -> Result<(), Said> {
        let mut state = self.core.state();
        if !state.marked {
            match std::fs::remove_file(self.core.marker()) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(Said::new("error.plugin.marker").with("detail", e.to_string())),
                _ => {}
            }
        }
        state.paused.clear();
        Ok(())
    }

    /// 插件留下的消息，旧的在前。
    pub fn events(&self) -> Vec<Event> {
        self.core.state().events.iter().cloned().collect()
    }

    /// 用户按了清单里的按钮，返回插件给出的结果。
    pub async fn action(&self, id: &str, name: &str, args: &str) -> Result<Value, Said> {
        let mut told = self.press(id, name, args).await.map_err(|why| said(id, &why))?;
        scoped(id, &mut told);
        Ok(told)
    }

    async fn press(&self, id: &str, name: &str, args: &str) -> Result<Value, String> {
        let plugin = self.running(id)?;
        if !plugin.manifest.actions.iter().any(|a| a.id == name) {
            return Err(coded(Said::new("error.plugin.no_action").with("id", id).with("name", name)));
        }
        let app = self.core.app.get().and_then(Weak::upgrade).ok_or_else(not_ready)?;
        task::action(app, plugin, name, args).await
    }

    /// 正在用的价表，和上次下载的情况。
    pub async fn prices(&self) -> Result<Value, Said> {
        self.price_list().await.map_err(|why| said(PRICES, &why))
    }

    async fn price_list(&self) -> Result<Value, String> {
        let plugin = self.running(PRICES)?;
        let app = self.core.app.get().and_then(Weak::upgrade).ok_or_else(not_ready)?;
        let feed = plugin.manifest.feeds.first().ok_or_else(|| coded(Said::new("error.plugin.no_feed")))?;
        let fetched = feed::state(&app.data_dir, &plugin, feed);
        let mut all = task::action(app, plugin.clone(), "prices", "").await?;
        all["fetched_ms"] = fetched.fetched_ms.into();
        all["error"] = fetched.error.map(Value::from).unwrap_or_default();
        Ok(all)
    }

    /// 马上取一次价表。取不到的原因在 [`Plugins::prices`] 里。
    pub async fn refresh_prices(&self) -> Result<Value, Said> {
        let plugin = self.running(PRICES).map_err(|why| said(PRICES, &why))?;
        let app = self.core.app.get().and_then(Weak::upgrade);
        let app = app.ok_or_else(|| said(PRICES, &not_ready()))?;
        // 原因已经存下，下面读得到。
        let _ = feed::run(app, plugin, true).await;
        self.prices().await
    }

    /// 用户确认了几个型号的新价。`args` 是 `{"models": [名字]}`。
    pub async fn accept_prices(&self, args: &str) -> Result<Value, Said> {
        self.accept(args).await.map_err(|why| said(PRICES, &why))?;
        self.prices().await
    }

    async fn accept(&self, args: &str) -> Result<(), String> {
        let plugin = self.running(PRICES)?;
        let app = self.core.app.get().and_then(Weak::upgrade).ok_or_else(not_ready)?;
        let feed = plugin.manifest.feeds.first().ok_or_else(|| coded(Said::new("error.plugin.no_feed")))?;
        feed::press(app, plugin.clone(), feed, "accept", args).await
    }

    /// 要定时下载文件的。
    fn feeding(&self) -> Vec<Arc<Instance>> {
        let wants = |p: &&Arc<Instance>| {
            !p.manifest.feeds.is_empty() && p.vtable.task.is_some() && p.ready.load(Relaxed) && !p.stopped()
        };
        self.all.iter().filter(wants).cloned().collect()
    }

    /// 这个实例还在用。停用或换掉之后，旧的还会收到晚到的回信。
    fn is_live(&self, plugin: &Arc<Instance>) -> bool {
        !plugin.stopped() && self.all.iter().any(|p| Arc::ptr_eq(p, plugin))
    }

    fn running(&self, id: &str) -> Result<Arc<Instance>, String> {
        let found = self.all.iter().find(|p| p.id() == id && !p.stopped());
        found.cloned().ok_or_else(|| coded(Said::new("error.plugin.not_running").with("id", id)))
    }

    /// Codex 账号的模型目录要不要实时刷新。
    pub fn live_catalog(&self) -> bool {
        self.codex_fidelity().is_some_and(|settings| settings.catalog_refresh_seconds > 0)
    }

    pub fn codex_fidelity(&self) -> Option<&CodexFidelity> {
        self.codex_fidelity.as_ref().filter(|(plugin, _)| !plugin.stopped()).map(|(_, settings)| settings)
    }

    /// 算花费的插件在不在运行。
    pub fn prices_running(&self) -> bool {
        self.running(PRICES).is_ok()
    }

    /// 两份快照里会影响金额的设置不一样：手写的价，和用的是哪份插件文件。
    pub fn price_settings_differ(&self, other: &Plugins) -> bool {
        ["prices", "alpha_search_prices", PIN].into_iter().any(|key| {
            let of = |all: &Plugins| all.features.get(PRICES).and_then(|f| f.settings.get(key).cloned());
            of(self) != of(other)
        })
    }

    /// 用户开着算花费的插件。插件出错停用时，符合条件的请求还会等着补算。
    pub fn prices_wanted(&self) -> bool {
        self.all.iter().any(|p| p.id() == PRICES)
            || self.refused.contains_key(PRICES)
            || self.failed.contains_key(PRICES)
    }

    /// 查一个视图。`subject` 是请求、账号或渠道的编号，`since_ms` 是时间窗的起点。
    /// 返回 `{label, columns, rows, more}`。
    pub fn view(&self, id: &str, at: usize, subject: i64, since_ms: i64, db: &Db) -> Result<Value, Said> {
        let mut shown = self.query(id, at, subject, since_ms, db).map_err(|why| said(id, &why))?;
        // 单元格里可能存着 `said!`。
        if let Some(rows) = shown.get_mut("rows") {
            scoped(id, rows);
        }
        Ok(shown)
    }

    fn query(&self, id: &str, at: usize, subject: i64, since_ms: i64, db: &Db) -> Result<Value, String> {
        let plugin = self.running(id)?;
        let view = plugin.manifest.views.get(at).ok_or_else(|| coded(Said::new("error.plugin.no_view").with("id", id).with("n", at)))?;
        table::view(db, view, subject, since_ms)
    }

    /// 建表、加新列。写线程第一次见到这份插件时调用。
    pub fn migrate(&self, db: &Db) -> Vec<PluginError> {
        let mut errors = Vec::new();
        for plugin in &self.all {
            for table in &plugin.manifest.tables {
                if let Err(reason) = table.migrate(db) {
                    plugin.complain(&reason);
                    let reason = worded(plugin, &reason);
                    errors.push(PluginError { plugin: plugin.id().to_owned(), reason });
                }
            }
        }
        self.all.iter().for_each(|plugin| plugin.ready.store(true, Relaxed));
        self.core.migrated.notify_one();
        errors
    }

    /// 删掉各插件表里过期的行，至多 `limit` 行，返回删了多少。停用的插件也删。
    pub fn prune(&self, db: &Db, now_ms: i64, limit: usize) -> Result<usize, DbError> {
        let mut gone = 0;
        for manifest in self.known() {
            for table in &manifest.tables {
                gone += table.prune(db, now_ms, limit - gone)?;
                if gone >= limit {
                    return Ok(gone);
                }
            }
        }
        Ok(gone)
    }

    /// 选路前调用一次。返回值不为空时直接回复客户端。`offers` 说有没有渠道提供一个模型，没有的不许换过去。
    pub fn request(&self, req: &mut RequestState, offers: &dyn Fn(&str) -> bool) -> Option<Reply> {
        if self.request.is_empty() {
            return None;
        }
        let timed = sampled(req.id);
        let mut owners: [Option<&Instance>; 2] = [None; 2];
        for plugin in self.request.iter().filter(|p| !p.stopped()) {
            let Some(hook) = plugin.vtable.request else { continue };
            let mut sink = Sink::new(allow::REQUEST);
            let result = {
                let models: Vec<Str<'_>> = req.models.iter().map(|m| m.as_str().into()).collect();
                let shown = view::Shown::new(&req.headers, self.core.known());
                let view = view::request(req, shown.headers(), &models);
                plugin.call(&mut sink, timed, true, |this, out| hook(this, &view, out))
            };
            if let Err(why) = result
                && plugin.must_not_skip()
            {
                let mut message = failure(plugin, &why).text(&self.core.language());
                // 取模型列表没有请求记录。
                if req.operation != operation::MODELS {
                    message = numbered(&message, req.id);
                }
                let error = json!({"type": "error", "error": {"type": "gateway_error", "message": message}});
                return Some(Reply {
                    status: 500,
                    content_type: "application/json".into(),
                    body: error.to_string().into(),
                });
            }
            for op in sink.ops {
                let (slot, what) = match op {
                    Op::Respond(reply) => return Some(reply),
                    Op::Model(name) if !offers(&name) => {
                        let kept = req.model.as_str();
                        plugin.complain(&coded(Said::new("error.plugin.no_model").with("name", name.as_str()).with("model", kept)));
                        continue;
                    }
                    Op::Model(_) => (0, "error.plugin.part_model"),
                    Op::Identity(..) => (1, "error.plugin.part_identity"),
                    _ => continue,
                };
                let first = *owners[slot].get_or_insert(plugin);
                if !ptr::eq(first, &**plugin) {
                    plugin.refuse(coded(Said::new("error.plugin.claimed").with("what", Said::new(what)).with("owner", first.id())));
                    continue;
                }
                match op {
                    Op::Model(name) => req.model = name,
                    Op::Identity(agent) => req.agent = agent,
                    _ => {}
                }
            }
        }
        None
    }

    /// 每次选候选前调用。O(插件数 + 候选数)。
    pub fn pick(&self, req: &RequestState, all: &[elaina_plugin::Candidate]) -> Advice {
        let mut advice = Advice::default();
        if self.pick.is_empty() {
            return advice;
        }
        let timed = sampled(req.id);
        let shown = view::Shown::new(&req.headers, self.core.known());
        let request = view::request(req, shown.headers(), &[]);
        let view = elaina_plugin::PickView {
            request: &request,
            candidates: elaina_plugin::List::new(all),
        };
        let at = |account: u64| all.iter().position(|c| u64::from(c.account) == account);
        for plugin in self.pick.iter().filter(|p| !p.stopped()) {
            let Some(hook) = plugin.vtable.pick else { continue };
            let mut sink = Sink::new(allow::PICK);
            if let Err(why) = plugin.call(&mut sink, timed, true, |this, out| hook(this, &view, out))
                && plugin.must_not_skip()
            {
                self.fault(req.id, failure(plugin, &why));
            }
            for op in sink.ops {
                match op {
                    Op::Avoid(account, why) => match at(account) {
                        Some(index) if index < 64 => {
                            advice.avoid |= 1 << index;
                            advice.reasons.push((all[index].account, said(plugin.id(), &why)));
                        }
                        Some(_) => plugin.refuse(coded(Said::new("error.plugin.too_many"))),
                        // 不在这一层的候选，回避不回避都一样。
                        None => {}
                    },
                    _ => {}
                }
            }
        }
        advice
    }

    /// 只保留最近的一些：请求可能还没走到 `outbound` 就结束了。
    fn fault(&self, request: u64, why: Said) {
        let mut state = self.core.state();
        if state.faults.len() == 64 {
            state.faults.pop_front();
        }
        state.faults.push_back((request, why));
        self.core.faulted.store(true, Relaxed);
    }

    /// 改将要发出的头。这时还没有注入凭据。出错表示请求必须失败（R01）。
    pub fn outbound(&self, attempt: &AttemptState<'_>, headers: &mut HeaderMap) -> Result<(), Said> {
        if self.core.faulted.load(Relaxed) {
            let mut state = self.core.state();
            let found = state.faults.iter().position(|(id, _)| *id == attempt.req.id);
            let fault = found.and_then(|at| state.faults.remove(at));
            self.core.faulted.store(!state.faults.is_empty(), Relaxed);
            if let Some((_, why)) = fault {
                return Err(why);
            }
        }
        if self.outbound.is_empty() {
            return Ok(());
        }
        let timed = sampled(attempt.req.id);
        let mut removed = Vec::new();
        let mut set: Vec<(HeaderName, HeaderValue, &Instance)> = Vec::new();
        {
            let shown = view::Shown::new(&attempt.req.headers, self.core.known());
            let request = view::request(attempt.req, shown.headers(), &[]);
            let outgoing = view::Shown::new(headers, self.core.known());
            let view = view::attempt(attempt, &request, outgoing.headers());
            for plugin in self.outbound.iter().filter(|p| !p.stopped()) {
                let Some(hook) = plugin.vtable.outbound else { continue };
                let mut sink = Sink::new(allow::OUTBOUND);
                if let Err(why) = plugin.call(&mut sink, timed, true, |this, out| hook(this, &view, out))
                    && plugin.must_not_skip()
                {
                    return Err(failure(plugin, &why));
                }
                for op in sink.ops {
                    match op {
                        Op::RemoveHeader(name) => removed.push(name),
                        Op::SetHeader(name, value) => match set.iter().find(|(old, _, _)| *old == name) {
                            Some((_, _, first)) => {
                                let header = name.as_str();
                                plugin.refuse(coded(Said::new("error.plugin.header_taken").with("name", header).with("owner", first.id())));
                            }
                            None => set.push((name, value, plugin)),
                        },
                        _ => {}
                    }
                }
            }
        }
        for (name, value, _) in set {
            headers.insert(name, value);
        }
        for name in removed {
            headers.remove(name);
        }
        Ok(())
    }

    /// 读取当前在运行的策略插件已经校验的设置。
    pub fn active_settings<T>(&self, id: &str, read: impl FnOnce(&serde_json::Value) -> T) -> Option<T> {
        let plugin = self.all.iter().find(|p| p.id() == id && !p.stopped())?;
        Some(read(&plugin.settings.lock().unwrap_or_else(PoisonError::into_inner)))
    }

    pub fn wire_enabled(&self) -> bool {
        !self.wire.is_empty()
    }

    pub fn wire_key(&self, req: &RequestState, account: u32, secrets: &Secrets) -> [u8; 32] {
        let session = crate::forward::scan::cache_session(req).map(|id| secrets.fingerprint(id.as_ref()));
        let seed = serde_json::to_vec(&("wire", account, req.client.as_ref(), session)).expect("scope tuple");
        secrets.derive(&seed)
    }

    pub fn wire(&self, headers: &mut HeaderMap, raw: &[u8], scope_key: [u8; 32]) -> Result<Option<Bytes>, Said> {
        self.wire_attempt(headers, raw, scope_key, &mut None)
    }

    pub fn wire_attempt(&self, headers: &mut HeaderMap, raw: &[u8], scope_key: [u8; 32],
        restore: &mut Option<crate::forward::adapt::Restore>) -> Result<Option<Bytes>, Said> {
        let mut edited: Option<Bytes> = None;
        for plugin in &self.wire {
            if plugin.stopped() {
                return Err(failure(plugin, &not_ready()));
            }
            let Some(hook) = plugin.vtable.wire else { continue };
            let shown = view::Shown::new(headers, self.core.known());
            let view = elaina_plugin::WireView {
                headers: shown.headers(), body: Str::new(edited.as_deref().unwrap_or(raw)), scope_key,
            };
            let mut sink = Sink::new(allow::WIRE);
            plugin.call(&mut sink, false, true, |this, out| hook(this, &view, out)).map_err(|why| failure(plugin, &why))?;
            for op in sink.ops {
                match op {
                    Op::RemoveHeader(ref name) | Op::SetHeader(ref name, _)
                        if crate::store::redact::is_secret(name.as_str()) || name.as_str().starts_with("proxy-")
                            || matches!(name.as_str(), "chatgpt-account-id" | "host" | "content-length" | "connection" | "upgrade") =>
                        return Err(failure(plugin, &coded(Said::new("error.plugin.header_forbidden").with("name", name.as_str())))),
                    Op::DenyBody(name) => return Err(failure(plugin, &name)),
                    Op::RestorePath(alias, original) => { restore.get_or_insert_with(Default::default).path(alias, original); }
                    Op::Bytes(bytes, _) => edited = Some(bytes),
                    Op::RemoveHeader(name) => { headers.remove(name); }
                    Op::SetHeader(name, value) => { headers.insert(name, value); }
                    _ => unreachable!("wire operations"),
                }
            }
        }
        Ok(edited)
    }

    pub fn body_enabled(&self) -> bool {
        !self.body.is_empty() || self.features.get(PROMPT_RULES).is_some_and(|f| f.enabled == Some(true))
    }

    pub fn body(
        &self,
        req: &RequestState,
        channel: u32,
        target: Protocol,
        model: &str,
        bytes: &Bytes,
        states: &mut BodyStates,
    ) -> Result<BodyEdit, Said> {
        if let Some(why) = self.failed.get(PROMPT_RULES).or_else(|| self.refused.get(PROMPT_RULES)) {
            return Err(Said::new("error.plugin.failed").with("id", PROMPT_RULES).with("why", said(PROMPT_RULES, why)));
        }
        if self.features.get(PROMPT_RULES).is_some_and(|f| f.enabled == Some(true))
            && !self.body.iter().any(|p| p.id() == PROMPT_RULES && !p.stopped())
        {
            return Err(Said::new("error.plugins.not_running"));
        }
        let mut edit = BodyEdit { body: None, rules: Vec::new(), denied: None };
        let request = view::request(req, view::NO_HEADERS, &[]);
        states.0.resize_with(self.body.len(), || None);
        for (index, plugin) in self.body.iter().enumerate() {
            let Some(hook) = plugin.vtable.body.filter(|_| !plugin.stopped()) else { continue };
            let input = edit.body.as_ref().unwrap_or(bytes);
            let slot = &mut states.0[index];
            let reused = slot.as_ref().is_some_and(|slot| {
                slot.input.as_ptr() == input.as_ptr() && slot.input.len() == input.len()
            });
            if !reused {
                *slot = Some(BodySlot { input: input.clone(), plugin: plugin.clone(), state: ptr::null_mut() });
            }
            let slot = slot.as_mut().expect("this plugin has a body slot");
            let view = BodyView {
                request: &request,
                channel,
                protocol: target as u8,
                model: model.into(),
                agent: req.agent,
                body: Str::new(input),
            };
            let mut sink = Sink::new(allow::BODY);
            plugin.call(&mut sink, sampled(req.id), true, |this, out| hook(this, &view, &mut slot.state, out))
                .map_err(|why| failure(plugin, &why))?;
            for op in sink.ops {
                match op {
                    Op::Bytes(bytes, _) => edit.body = Some(bytes),
                    Op::RuleHit(name) => edit.rules.push(name),
                    Op::DenyBody(name) => {
                        let denied = Said::new("error.body_rule_denied").with("name", &*name);
                        edit.rules.push(name);
                        edit.denied = Some(denied);
                        return Ok(edit);
                    }
                    _ => unreachable!("only body operations are accepted"),
                }
            }
        }
        Ok(edit)
    }

    /// 收到响应头，或流内事件带的头。出错表示请求必须失败（R01），前提是还没有提交。
    pub fn head(
        &self,
        attempt: &AttemptState<'_>,
        status: u16,
        headers: &HeaderMap,
        in_stream: bool,
    ) -> Result<(), Said> {
        if self.head.is_empty() {
            return Ok(());
        }
        let timed = sampled(attempt.req.id);
        let sent = view::Shown::new(&attempt.req.headers, self.core.known());
        let request = view::request(attempt.req, sent.headers(), &[]);
        let attempt = view::attempt(attempt, &request, view::NO_HEADERS);
        let shown = view::Shown::new(headers, self.core.known());
        let view = elaina_plugin::HeadView {
            in_stream: u8::from(in_stream),
            status,
            attempt: &attempt,
            headers: shown.headers(),
        };
        for plugin in self.head.iter().filter(|p| !p.stopped()) {
            let Some(hook) = plugin.vtable.head else { continue };
            let mut sink = Sink::new(allow::NONE);
            if let Err(why) = plugin.call(&mut sink, timed, true, |this, out| hook(this, &view, out))
                && plugin.must_not_skip()
            {
                return Err(failure(plugin, &why));
            }
        }
        Ok(())
    }

    /// 这对协议由谁转换。
    pub fn converter(&self, from: Protocol, to: Protocol) -> Option<Converter> {
        let (_, _, plugin) = self.converters.iter().find(|(f, t, p)| (*f, *t) == (from, to) && !p.stopped())?;
        Some(Converter(plugin.clone()))
    }

    pub fn ai_sdk_converter(&self) -> Option<Converter> {
        let plugin = self.all.iter().find(|plugin| {
            plugin.id() == "translate"
                && !plugin.stopped()
                && plugin.vtable.convert_open.is_some()
                && plugin.manifest.settings.iter().any(|setting| setting.key == "ai_sdk")
        })?;
        Some(Converter(plugin.clone()))
    }

    /// 装了但没启用、能转换这个协议的插件，返回插件页上显示的名字。会看一遍插件目录，只在请求已经失败时用。
    pub fn idle_converter(&self, from: Protocol) -> Option<String> {
        let mut known = self.known().into_iter();
        let idle = |id: &str| self.running(id).is_err();
        let language = self.core.language();
        known
            .find(|m| m.pairs.iter().any(|(f, t)| *f == from && t != f) && idle(&m.id))
            .map(|m| {
                let name = m.name[language.as_str()].as_str().or_else(|| m.name["zh"].as_str());
                name.map_or_else(|| m.id.clone(), str::to_owned)
            })
    }

    /// 在写线程上、一批请求共用的事务里调用。
    pub fn record(&self, record: &Parsed, tx: &Tx<'_>) -> Recorded {
        self.tell(record, tx, false, true)
    }

    pub(crate) fn record_folded(&self, record: &Parsed, tx: &Tx<'_>, billable: bool) -> Recorded {
        self.tell(record, tx, false, billable)
    }

    /// 按当前价格补算请求的尝试。
    pub fn price(&self, record: &Parsed, tx: &Tx<'_>) -> Recorded {
        self.tell(record, tx, true, true)
    }

    fn tell(&self, record: &Parsed, tx: &Tx<'_>, late: bool, billable: bool) -> Recorded {
        let mut done = Recorded { errors: Vec::new(), unbilled: billable && self.prices_wanted() };
        if self.record.is_empty() {
            return done;
        }
        let losses = view::losses(record);
        let mut all_tries = None;
        let mut billable_tries = None;
        let body_rules: Vec<_> = record.body_rules.iter()
            .map(|(seq, name)| RuleHit { seq: *seq, name: name.as_str().into() })
            .collect();
        let request = view::recorded_request(record);
        // 插件和网关自己发的只给说了要看的：别的插件拿它当用户的流量就错了，例如预算和失败通知。
        let everyone = record.origin.is_client();
        let asked = |p: &&Arc<Instance>| if p.id() == PRICES { billable } else { !late };
        let wants = |p: &&Arc<Instance>| !p.stopped() && (everyone || p.manifest.plugin_requests);
        for plugin in self.record.iter().filter(asked).filter(wants) {
            let Some(hook) = plugin.vtable.record else { continue };
            let tries = if plugin.id() == PRICES && !late {
                billable_tries.get_or_insert_with(|| view::Tries::new(record, &losses, record.billable_tries()))
            } else {
                all_tries.get_or_insert_with(|| view::Tries::new(record, &losses, record.tries.iter().enumerate()))
            };
            let view = view::record(record, &request, tries.items(), plugin.manifest.needs_body(), late, &body_rules);
            let mut sink = Sink::new(allow::RECORD);
            let called = reading(Reads::Writer(tx), || {
                plugin.call(&mut sink, sampled(record.id), false, |this, out| hook(this, &view, out))
            });
            let saved = called
                .and_then(|()| self.core.save(&plugin.manifest, tx, sink.ops).inspect_err(|why| plugin.complain(why)));
            match saved {
                Ok(()) => done.unbilled &= plugin.id() != PRICES,
                Err(why) => {
                    let reason = worded(plugin, &why);
                    done.errors.push(PluginError { plugin: plugin.id().to_owned(), reason });
                }
            }
        }
        done
    }

    /// 启用的插件给出的官方型号。没有就是空的，模型名不归类。时间 O(型号数)。
    pub fn models(&self) -> Vec<Model> {
        let mut all = Vec::new();
        for plugin in self.all.iter().filter(|p| !p.stopped()) {
            let Some(models) = plugin.vtable.models else { continue };
            let mut sink = Sink::new(allow::MODELS);
            // 出错的原因 `call` 已经记在插件上。
            if plugin.call(&mut sink, false, false, |this, out| models(this, out)).is_err() {
                continue;
            }
            for op in sink.ops {
                let Op::Result(list) = op else { continue };
                match serde_json::from_value::<Vec<Model>>(list) {
                    Ok(list) => all.extend(list),
                    Err(e) => plugin.complain(&coded(Said::new("error.plugin.bad_models").with("detail", e.to_string()))),
                }
            }
        }
        all
    }

    /// 有启用的插件要记录失败请求的正文，转发要把正文留到能判定成败为止。
    pub fn keeps_body(&self) -> bool {
        self.keeps_body
    }

    /// 要定时调用的。
    fn ticking(&self) -> Vec<Arc<Instance>> {
        let wants =
            |p: &&Arc<Instance>| p.manifest.tick && p.vtable.task.is_some() && p.ready.load(Relaxed) && !p.stopped();
        self.all.iter().filter(wants).cloned().collect()
    }

    /// 按钩子分好数组。`all` 已按 `order` 排好。
    fn arrange(&mut self) {
        self.codex_fidelity = self.running("codex-fidelity").ok().map(|plugin| {
            let settings = {
                let values = plugin.settings.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let flag = |key: &str| values[key].as_bool().unwrap_or(false);
                let version = |key: &str| values[key].as_str().and_then(|text| text.parse().ok());
                CodexFidelity {
                    default_profile: values["default_profile"].as_str().unwrap_or_default().to_owned(),
                    cli_history: crate::config::profile::history(values["cli_history"].as_str().unwrap_or_default()).unwrap_or_default(),
                    desktop_history: crate::config::profile::history(values["desktop_history"].as_str().unwrap_or_default()).unwrap_or_default(),
                    claude_adaptation: flag("claude_adaptation"),
                    codex_adaptation: flag("codex_adaptation"),
                    account_request_fields: flag("account_request_fields"),
                    catalog_refresh_seconds: values["catalog_refresh_seconds"].as_u64().unwrap_or(0),
                    quota_warmup_seconds: values["quota_warmup_seconds"].as_u64().unwrap_or(0),
                    require_codex_client: flag("require_codex_client"),
                    min_desktop: version("min_codex_desktop_version"),
                    min_cli: version("min_codex_cli_version"),
                    cli_version: version("cli_version"),
                }
            };
            (plugin, settings)
        });
        let using = |bit: u32| -> Vec<Arc<Instance>> {
            self.all.iter().filter(|p| p.vtable.hooks & bit != 0).cloned().collect()
        };
        let request = using(hook::REQUEST);
        let record = using(hook::RECORD);
        self.keeps_body = record.iter().any(|p| p.manifest.needs_body());
        self.pick = using(hook::PICK);
        self.outbound = using(hook::OUTBOUND);
        self.body = using(hook::BODY);
        self.wire = using(hook::WIRE);
        self.head = using(hook::HEAD);
        let converters = using(hook::CONVERT);
        self.converters = converters
            .iter()
            .flat_map(|p| p.manifest.pairs.iter().map(move |(from, to)| (*from, *to, p.clone())))
            .collect();
        self.request = request;
        self.record = record;
    }
}

/// 一对协议的转换器。
pub struct Converter(Arc<Instance>);

pub struct Opening<'a> {
    pub from: Protocol,
    pub to: Protocol,
    pub stream: bool,
    pub req: &'a RequestState,
    /// 渠道的怪癖，JSON 对象。
    pub quirks: &'a str,
    pub model: &'a str,
    pub body: &'a [u8],
    /// 价表对 `model` 的说法。
    pub about: elaina_plugin::About,
}

impl Converter {
    pub fn id(&self) -> &str {
        self.0.id()
    }

    /// 出错时要不要让请求失败，而不是跳过。
    pub fn must_not_skip(&self) -> bool {
        self.0.must_not_skip()
    }

    /// 清单里声明的：同协议请求什么时候要经过它。
    pub fn same(&self) -> &[Same] {
        &self.0.manifest.same
    }

    /// 出了错但请求照走，记在插件上给用户看。
    pub fn complain(&self, why: &Said) {
        self.0.complain(&coded(why.clone()));
    }

    /// 返回发给上游的正文和这次转换的状态。出错表示这个请求转不了（R14）。
    pub fn open(&self, opening: &Opening<'_>) -> Result<(Bytes, Conversion), Said> {
        let plugin = &self.0;
        let open = plugin.vtable.convert_open.ok_or_else(|| Said::new("error.plugin.no_convert"))?;
        let timed = sampled(opening.req.id);
        let shown = view::Shown::new(&opening.req.headers, plugin.core().known());
        let request = view::request(opening.req, shown.headers(), &[]);
        // 转换器写进正文的提示要在发送前按当前语言展开。仅传清单中声明的 convert_ 文案。
        let localized;
        let quirks = if opening.from != opening.to && let Some(words) = plugin.manifest.text.as_object() {
            let language = plugin.core().language();
            let mut values: serde_json::Map<String, Value> = serde_json::from_str(opening.quirks)
                .map_err(|e| Said::new("error.detail").with("detail", e.to_string()))?;
            for (key, translations) in words {
                if let Some(name) = key.strip_prefix("convert_")
                    && let Some(text) = translations.get(&language).or_else(|| translations.get("zh"))
                {
                    values.insert(name.to_owned(), text.clone());
                }
            }
            localized = Value::Object(values).to_string();
            localized.as_str()
        } else {
            opening.quirks
        };
        let view = elaina_plugin::ConvertView {
            from: opening.from as u8,
            to: opening.to as u8,
            stream: u8::from(opening.stream),
            request: &request,
            quirks: quirks.into(),
            model: opening.model.into(),
            body: Str::new(opening.body),
            about: opening.about,
        };
        let mut sink = Sink::new(allow::CONVERT);
        let mut state = ptr::null_mut();
        plugin.call(&mut sink, timed, true, |this, out| {
            state = open(this, &view, out);
            if state.is_null() { status::FAILED } else { status::OK }
        })
        .map_err(|why| Said::new("error.detail").with("detail", worded(plugin, &why)))?;
        let mut conversion = Conversion {
            plugin: plugin.clone(), state, sink, losses: Vec::new(), effort: None, timed, broken: false, request_flags: 0,
        };
        let mut parts = Vec::new();
        conversion.request_flags = conversion.take(&mut parts);
        let body = match parts.len() {
            1 => parts.swap_remove(0),
            _ => parts.concat().into(),
        };
        Ok((body, conversion))
    }
}

/// 一次进行中的转换。丢掉它就结束。
pub struct Conversion {
    pub request_flags: u64,
    plugin: Arc<Instance>,
    state: *mut c_void,
    sink: Sink,
    losses: Vec<Box<str>>,
    /// 插件写进上游请求的推理强度。
    pub effort: Option<Box<str>>,
    timed: bool,
    /// 出过错，插件里的状态不能再信。
    broken: bool,
}

// SAFETY: 契约要求 `Plugin::Convert: Send`；`state` 只有这一份引用。
unsafe impl Send for Conversion {}
// SAFETY: 共享引用上没有任何能碰到 `state` 的方法。
unsafe impl Sync for Conversion {}

impl Conversion {
    /// `kind` 见 `elaina_plugin::event`。要发给客户端的字节追加到 `out`。出错后不能再用。
    pub fn event(&mut self, kind: u8, name: &str, data: &[u8], out: &mut Vec<Bytes>) -> Result<(), Said> {
        let hook = self.plugin.vtable.convert_event.filter(|_| !self.broken);
        let hook = hook.ok_or_else(|| Said::new("attempt.convert_stopped"))?;
        let state = self.state;
        let called = self.plugin.call(&mut self.sink, self.timed, true, |this, sink| {
            hook(this, state, kind, name.into(), Str::new(data), sink)
        });
        if let Err(why) = called {
            self.broken = true;
            return Err(Said::new("error.detail").with("detail", worded(&self.plugin, &why)));
        }
        self.take(out);
        Ok(())
    }

    fn take(&mut self, out: &mut Vec<Bytes>) -> u64 {
        let mut flags = 0;
        for op in self.sink.ops.drain(..) {
            match op {
                Op::Bytes(bytes, marked) => {
                    flags |= marked;
                    out.push(bytes);
                }
                Op::Loss(path) => self.losses.push(path),
                Op::Effort(word) => self.effort = Some(word),
                _ => {}
            }
        }
        flags
    }

    /// 转换时丢掉的字段路径。
    pub fn losses(mut self) -> Vec<Box<str>> {
        std::mem::take(&mut self.losses)
    }
}

impl Drop for Conversion {
    fn drop(&mut self) {
        if let Some(close) = self.plugin.vtable.convert_close
            && close(self.plugin.this, self.state) != status::OK
        {
            self.plugin.complain(&coded(Said::new("error.plugin.close")));
        }
    }
}
