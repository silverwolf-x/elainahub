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

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use bytes::Bytes;
use elaina_plugin::{Str, hook, status};
use hyper::Uri;
use hyper::header::{HeaderMap, HeaderName, HeaderValue};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::config::FeatureConfig;
use crate::names::Model;
use crate::parse::Parsed;
use crate::secrets::Secrets;
use crate::sqlite::{Db, DbError, Tx};
use crate::store::put_finding;
use crate::types::{AttemptState, Availability, Protocol, RequestState};
use crate::{App, now_ms};

use instance::{Instance, Op, Reads, Sink, allow, reading};

mod registry {
    use elaina_plugin::Entry;

    include!(concat!(env!("OUT_DIR"), "/plugins.rs"));
}

/// 编译进主程序的插件，由 `build.rs` 按启用的 Cargo 特性生成。
pub use registry::BUILTIN;

/// `[feature.<id>]` 里记着用户确认过的外部文件哈希的键。
pub const PIN: &str = "sha256";

/// 管价格的插件。
pub(crate) const PRICES: &str = "ft-cost";

/// 事件列表的长度。
const EVENTS: usize = 200;
/// 同一条通知一小时内只记一次。
const REPEAT_MS: i64 = 3_600_000;

/// 插件要求不转发，直接回复。
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub content_type: String,
    pub body: Bytes,
    /// 让客户端过多少秒再来。
    pub retry_after: Option<u32>,
}

/// 对一批候选的意见。下标对应传进来的候选数组。
#[derive(Clone, Default, Debug)]
pub struct Advice {
    /// 首选。被回避的不会出现在这里。
    pub prefer: Option<usize>,
    /// 位图。第 64 个以后的候选不能被回避。全部都要回避时是 0。
    pub avoid: u64,
    /// 账号编号和给人看的回避原因。
    pub reasons: Vec<(u32, Box<str>)>,
}

#[derive(Clone, Debug)]
pub struct PluginError {
    pub plugin: String,
    pub reason: String,
}

/// 各插件记完一个请求的结果。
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
    pub title: String,
    pub text: String,
}

/// 一次尝试怎么结束的。
#[derive(Clone, Copy, Debug)]
pub struct Ended {
    /// 见 `elaina_plugin::outcome`。
    pub outcome: u8,
    /// 判定表编号，61 对应 R61。
    pub rule: u8,
    /// 上游的状态码，0 表示没有收到。
    pub status: u16,
    /// 已经有字节发给客户端。
    pub committed: bool,
    pub duration_ms: u32,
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
struct Core {
    /// 数据目录里的 `plugins`。
    dir: PathBuf,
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
    faults: std::collections::VecDeque<(u64, String)>,
}

impl Default for Core {
    fn default() -> Core {
        Core::new(PathBuf::new())
    }
}

impl Core {
    fn new(dir: PathBuf) -> Core {
        Core {
            dir,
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

    fn event(&self, plugin: &str, kind: &'static str, title: &str, text: &str) {
        let now = now_ms();
        let mut state = self.state();
        let same = |e: &Event| e.kind == kind && e.plugin == plugin && e.title == title && e.text == text;
        if kind == "notify" && state.events.iter().any(|e| same(e) && (0..REPEAT_MS).contains(&(now - e.time_ms))) {
            return;
        }
        if state.events.len() == EVENTS {
            state.events.pop_front();
        }
        state.events.push_back(Event {
            time_ms: now,
            plugin: plugin.to_owned(),
            kind,
            title: title.to_owned(),
            text: text.to_owned(),
        });
        drop(state);
        if kind == "notify"
            && let Some(popup) = self.popup.get()
        {
            let shown = |text: &str| self.known().map_or_else(|| text.to_owned(), |known| known.mask(text.to_owned()));
            popup(shown(title), shown(text));
        }
    }

    /// 给插件看的渠道列表，形状见 `Host::channels`。O(渠道数 + 模型数)。
    fn channels(&self) -> Result<String, String> {
        let app = self.app.get().and_then(Weak::upgrade).ok_or("程序还没有就绪")?;
        let config = app.config();
        let all = config.channels.iter().map(|c| {
            let found = &c.discovery;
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
            std::fs::write(self.marker(), "").map_err(|e| format!("写不了 {}：{e}", self.marker().display()))?;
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
                table.ok_or_else(|| format!("清单里没有表 \"{name}\""))?.write(tx, &row)
            }
            Op::Finding(finding) => {
                let finding = self.known().map_or(Ok(finding.clone()), |known| known.mask_finding(&finding))?;
                put_finding(tx, &finding).map_err(|e| format!("写结论失败：{e}"))
            }
            Op::Notify(title, text) => {
                self.event(&manifest.id, "notify", &title, &text);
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
    head: Vec<Arc<Instance>>,
    end: Vec<Arc<Instance>>,
    record: Vec<Arc<Instance>>,
    converters: Vec<(Protocol, Protocol, Arc<Instance>)>,
    needs_body: bool,
    keeps_body: bool,
}

/// 编号的低 10 位在低流量时总是 0，混进毫秒那一段才能 64 取 1。
fn sampled(id: u64) -> bool {
    (id ^ (id >> 10)) & 63 == 0
}

fn failure(plugin: &Instance, why: &str) -> String {
    format!("插件 {} 出错，请求不能继续（R01）：{why}", plugin.id())
}

impl Plugins {
    /// 启动时调用一次。`dir` 是数据目录，外部插件在它的 `plugins/` 里。
    pub fn load(dir: &Path, features: &BTreeMap<String, FeatureConfig>) -> Arc<Plugins> {
        let core = Arc::new(Core::new(dir.join("plugins")));
        if let Err(e) = std::fs::create_dir_all(&core.dir) {
            core.event("", "error", "", &format!("建不了插件目录 {}：{e}", core.dir.display()));
        }
        let crashed = core.marker().exists();
        if crashed {
            core.state().paused = "上次没有正常退出，外部插件已暂停".into();
        } else if SAFE.load(Relaxed) {
            core.state().paused = "这次用 --safe 启动，外部插件已暂停".into();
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
    pub(crate) fn start(app: &Arc<App>) {
        let plugins = app.snapshot().plugins.clone();
        plugins.attach(app.secrets.clone());
        if plugins.core.app.set(Arc::downgrade(app)).is_ok() {
            tokio::spawn(task::ticker(Arc::downgrade(app), plugins.core.migrated.clone()));
        }
    }

    /// 有托盘图标的窗口程序登记怎么弹通知。没有登记就只进事件列表。只有第一次有效。
    pub(crate) fn on_notify(&self, popup: Popup) {
        let _ = self.core.popup.set(popup);
    }

    /// 外部插件暂停的原因。空串表示没有暂停。
    pub fn paused(&self) -> String {
        self.core.state().paused.clone()
    }

    /// 现在读不了插件目录的原因。空串表示正常。
    pub fn folder_trouble(&self) -> String {
        self.core.state().folder.clone()
    }

    /// 插件目录又能读了，就撤掉那条原因。只列名字，不读文件。
    pub(crate) fn recheck_folder(&self) {
        let readable = match std::fs::read_dir(&self.core.dir) {
            Ok(mut all) => all.all(|entry| entry.is_ok()),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
        if readable {
            self.core.state().folder.clear();
        }
    }

    /// 恢复外部插件。之后要重新生成快照才会加载。
    pub fn resume(&self) -> Result<(), String> {
        let mut state = self.core.state();
        if !state.marked {
            match std::fs::remove_file(self.core.marker()) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("删不掉崩溃标记：{e}")),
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
    pub async fn action(&self, id: &str, name: &str, args: &str) -> Result<Value, String> {
        let plugin = self.running(id)?;
        if !plugin.manifest.actions.iter().any(|a| a.id == name) {
            return Err(format!("插件 {id} 没有按钮 {name}"));
        }
        let app = self.core.app.get().and_then(Weak::upgrade).ok_or("程序还没有就绪")?;
        task::action(app, plugin, name, args).await
    }

    /// 正在用的价表，和上次下载的情况。
    pub async fn prices(&self) -> Result<Value, String> {
        let plugin = self.running(PRICES)?;
        let app = self.core.app.get().and_then(Weak::upgrade).ok_or("程序还没有就绪")?;
        let feed = plugin.manifest.feeds.first().ok_or("价格插件没有写从哪里取")?;
        let fetched = feed::state(&app.data_dir, &plugin, feed);
        let mut all = task::action(app, plugin.clone(), "prices", "").await?;
        all["fetched_ms"] = fetched.fetched_ms.into();
        all["error"] = fetched.error.into();
        all["error_en"] = fetched.error_en.into();
        Ok(all)
    }

    /// 马上取一次价表。取不到的原因在 [`Plugins::prices`] 里。
    pub async fn refresh_prices(&self) -> Result<Value, String> {
        let plugin = self.running(PRICES)?;
        let app = self.core.app.get().and_then(Weak::upgrade).ok_or("程序还没有就绪")?;
        // 原因已经存下，下面读得到。
        let _ = feed::run(app, plugin, true).await;
        self.prices().await
    }

    /// 用户确认了几个型号的新价。`args` 是 `{"models": [名字]}`。
    pub async fn accept_prices(&self, args: &str) -> Result<Value, String> {
        let plugin = self.running(PRICES)?;
        let app = self.core.app.get().and_then(Weak::upgrade).ok_or("程序还没有就绪")?;
        let feed = plugin.manifest.feeds.first().ok_or("价格插件没有写从哪里取")?;
        feed::press(app, plugin.clone(), feed, "accept", args).await?;
        self.prices().await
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
        found.cloned().ok_or_else(|| format!("插件 {id} 没有在运行"))
    }

    /// 算花费的插件在不在运行。
    pub(crate) fn prices_running(&self) -> bool {
        self.running(PRICES).is_ok()
    }

    /// 用户开着算花费的插件。它可能因为出错没在运行，那时的请求要算作没有价格，不能当作没开。
    pub(crate) fn prices_wanted(&self) -> bool {
        self.all.iter().any(|p| p.id() == PRICES)
            || self.refused.contains_key(PRICES)
            || self.failed.contains_key(PRICES)
    }

    /// 查一个视图。`subject` 是请求、账号或渠道的编号，`since_ms` 是时间窗的起点。
    /// 返回 `{label, columns, rows, more}`；要的插件没开时返回 `{needs: [编号]}`。
    pub fn view(&self, id: &str, at: usize, subject: i64, since_ms: i64, db: &Db) -> Result<Value, String> {
        let plugin = self.running(id)?;
        let view = plugin.manifest.views.get(at).ok_or_else(|| format!("插件 {id} 没有第 {at} 个视图"))?;
        let closed: Vec<&String> = view.needs.iter().filter(|n| self.running(n).is_err()).collect();
        if !closed.is_empty() {
            return Ok(json!({ "needs": closed }));
        }
        table::view(db, view, subject, since_ms)
    }

    /// 建表、加新列。写线程第一次见到这份插件时调用。
    pub fn migrate(&self, db: &Db) -> Vec<PluginError> {
        let mut errors = Vec::new();
        for plugin in &self.all {
            for table in &plugin.manifest.tables {
                if let Err(reason) = table.migrate(db) {
                    plugin.complain(&reason);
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
        let mut owners: [Option<&Instance>; 3] = [None; 3];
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
                let error =
                    json!({"type": "error", "error": {"type": "gateway_error", "message": failure(plugin, &why)}});
                return Some(Reply {
                    status: 500,
                    content_type: "application/json".into(),
                    body: error.to_string().into(),
                    retry_after: None,
                });
            }
            let retry_after = sink.ops.iter().find_map(|op| match op {
                Op::RetryAfter(seconds) => Some(*seconds),
                _ => None,
            });
            for op in sink.ops {
                let (slot, what) = match op {
                    Op::Respond(reply) => return Some(Reply { retry_after, ..reply }),
                    Op::Model(name) if !offers(&name) => {
                        plugin.complain(&format!("没有渠道提供模型 {name}，这次仍用 {}", req.model));
                        continue;
                    }
                    Op::Model(_) => (0, "模型名"),
                    Op::Session(_) => (1, "会话"),
                    Op::Identity(..) => (2, "客户端身份"),
                    _ => continue,
                };
                let first = *owners[slot].get_or_insert(plugin);
                if !ptr::eq(first, &**plugin) {
                    plugin.refuse(format!("{what}已经由 {} 改过，这次没有采用", first.id()));
                    continue;
                }
                match op {
                    Op::Model(name) => req.model = name,
                    Op::Identity(agent) => req.agent = agent,
                    Op::Session(raw) => match self.core.secrets.get() {
                        Some(secrets) => req.facts.session = secrets.fingerprint(&raw),
                        None => plugin.refuse("程序还没有就绪，会话没有记下".into()),
                    },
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
            size: size_of::<elaina_plugin::PickView<'_>>() as u32,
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
                    Op::Prefer(account) => advice.prefer = advice.prefer.or_else(|| at(account)),
                    Op::Avoid(account, why) => match at(account) {
                        Some(index) if index < 64 => {
                            advice.avoid |= 1 << index;
                            advice.reasons.push((all[index].account, why));
                        }
                        Some(_) => plugin.refuse("候选超过 64 个，后面的不能回避".into()),
                        // 不在这一层的候选，回避不回避都一样。
                        None => {}
                    },
                    _ => {}
                }
            }
        }
        if !all.is_empty() && advice.avoid.count_ones() as usize == all.len() {
            advice.avoid = 0;
            advice.reasons.clear();
        }
        advice.prefer = advice.prefer.filter(|index| *index >= 64 || advice.avoid & (1 << index) == 0);
        advice
    }

    /// 只保留最近的一些：请求可能还没走到 `outbound` 就结束了。
    fn fault(&self, request: u64, why: String) {
        let mut state = self.core.state();
        if state.faults.len() == 64 {
            state.faults.pop_front();
        }
        state.faults.push_back((request, why));
        self.core.faulted.store(true, Relaxed);
    }

    /// 改将要发出的头。这时还没有注入凭据。出错表示请求必须失败（R01）。
    pub fn outbound(&self, attempt: &AttemptState<'_>, headers: &mut HeaderMap) -> Result<(), String> {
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
                                plugin.refuse(format!("{name} 头已经由 {} 设过，这次没有采用", first.id()));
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

    /// 收到响应头，或流内事件带的头。出错表示请求必须失败（R01），前提是还没有提交。
    pub fn head(
        &self,
        attempt: &AttemptState<'_>,
        status: u16,
        headers: &HeaderMap,
        in_stream: bool,
    ) -> Result<(), String> {
        if self.head.is_empty() {
            return Ok(());
        }
        let timed = sampled(attempt.req.id);
        let sent = view::Shown::new(&attempt.req.headers, self.core.known());
        let request = view::request(attempt.req, sent.headers(), &[]);
        let attempt = view::attempt(attempt, &request, view::NO_HEADERS);
        let shown = view::Shown::new(headers, self.core.known());
        let view = elaina_plugin::HeadView {
            size: size_of::<elaina_plugin::HeadView<'_>>() as u32,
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

    /// 一次尝试结束。返回 true 表示不算数，换下一个；已经提交时总是 false。出错表示请求必须失败（R01）。
    pub fn end(&self, attempt: &AttemptState<'_>, ended: &Ended) -> Result<bool, String> {
        if self.end.is_empty() {
            return Ok(false);
        }
        let timed = sampled(attempt.req.id);
        let shown = view::Shown::new(&attempt.req.headers, self.core.known());
        let request = view::request(attempt.req, shown.headers(), &[]);
        let attempt = view::attempt(attempt, &request, view::NO_HEADERS);
        let view = elaina_plugin::EndView {
            size: size_of::<elaina_plugin::EndView<'_>>() as u32,
            outcome: ended.outcome,
            committed: u8::from(ended.committed),
            status: ended.status,
            rule: ended.rule,
            duration_ms: ended.duration_ms,
            attempt: &attempt,
        };
        let mut again = false;
        for plugin in self.end.iter().filter(|p| !p.stopped()) {
            let Some(hook) = plugin.vtable.end else { continue };
            let mut sink = Sink::new(allow::NONE);
            match plugin.call(&mut sink, timed, true, |this, out| hook(this, &view, out)) {
                Ok(code) => again |= code == status::RETRY,
                Err(why) if plugin.must_not_skip() => return Err(failure(plugin, &why)),
                Err(_) => {}
            }
        }
        Ok(again && !ended.committed)
    }

    /// 这对协议由谁转换。
    pub fn converter(&self, from: Protocol, to: Protocol) -> Option<Converter> {
        let (_, _, plugin) = self.converters.iter().find(|(f, t, p)| (*f, *t) == (from, to) && !p.stopped())?;
        Some(Converter(plugin.clone()))
    }

    /// 装了但没启用、能转换这个协议的插件，返回插件页上显示的名字。会看一遍插件目录，只在请求已经失败时用。
    pub fn idle_converter(&self, from: Protocol) -> Option<String> {
        let mut known = self.known().into_iter();
        let idle = |id: &str| self.running(id).is_err();
        known
            .find(|m| m.pairs.iter().any(|(f, t)| *f == from && t != f) && idle(&m.id))
            .map(|m| m.name["zh"].as_str().map_or_else(|| m.id.clone(), str::to_owned))
    }

    /// 在写线程上、一批请求共用的事务里调用。
    pub fn record(&self, record: &Parsed, tx: &Tx<'_>) -> Recorded {
        self.tell(record, tx, false)
    }

    /// 补算一次尝试的花费：让花费插件再算，再告诉跟着花费走的插件（预算）。
    pub(crate) fn price(&self, record: &Parsed, tx: &Tx<'_>) -> Recorded {
        self.tell(record, tx, true)
    }

    fn tell(&self, record: &Parsed, tx: &Tx<'_>, late: bool) -> Recorded {
        let mut done = Recorded { errors: Vec::new(), unbilled: self.prices_wanted() };
        if self.record.is_empty() {
            return done;
        }
        let losses = view::losses(record);
        let protocols: Vec<u8> = record.tries.iter().map(|t| t.protocol as u8).collect();
        let officials: Vec<Str<'_>> =
            record.tries.iter().map(|t| t.official.as_deref().map_or(Str::NONE, Str::from)).collect();
        let contexts: Vec<u64> = record.tries.iter().map(|t| t.context).collect();
        let mut room = view::Tries::default();
        let tries = room.fill(record, &losses);
        let request = view::recorded_request(record);
        // 插件和网关自己发的只给说了要看的：别的插件拿它当用户的流量就错了，例如预算和失败通知。
        let everyone = record.origin.is_client();
        let asked = |p: &&Arc<Instance>| !late || p.id() == PRICES;
        let wants = |p: &&Arc<Instance>| !p.stopped() && (everyone || p.manifest.plugin_requests);
        for plugin in self.record.iter().filter(asked).filter(wants) {
            let Some(hook) = plugin.vtable.record else { continue };
            let each = (tries, &*protocols, &*officials, &*contexts);
            let view = view::record(record, &request, each, plugin.manifest.needs_body(), late);
            let mut sink = Sink::new(allow::RECORD);
            let called = reading(Reads::Writer(tx), || {
                plugin.call(&mut sink, sampled(record.id), false, |this, out| hook(this, &view, out))
            });
            let saved = called
                .map(|_| ())
                .and_then(|()| self.core.save(&plugin.manifest, tx, sink.ops).inspect_err(|why| plugin.complain(why)));
            match saved {
                Ok(()) => done.unbilled &= plugin.id() != PRICES,
                Err(reason) => done.errors.push(PluginError { plugin: plugin.id().to_owned(), reason }),
            }
        }
        done
    }

    /// 启用的插件给出的官方型号。没有就是空的，模型名不归类。时间 O(型号数)。
    pub(crate) fn models(&self) -> Vec<Model> {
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
                    Err(e) => plugin.complain(&format!("型号列表读不懂：{e}")),
                }
            }
        }
        all
    }

    /// 有启用的插件要参与选账号。
    pub fn picks(&self) -> bool {
        self.pick.iter().any(|p| !p.stopped())
    }

    /// 有启用的插件要在选路前读完整的请求正文，转发要先收完再选路。
    pub fn needs_body(&self) -> bool {
        self.needs_body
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
        let using = |bit: u32| -> Vec<Arc<Instance>> {
            self.all.iter().filter(|p| p.vtable.hooks & bit != 0).cloned().collect()
        };
        let request = using(hook::REQUEST);
        let record = using(hook::RECORD);
        self.needs_body = request.iter().any(|p| p.manifest.needs_body());
        self.keeps_body = record.iter().any(|p| p.manifest.needs_body());
        self.pick = using(hook::PICK);
        self.outbound = using(hook::OUTBOUND);
        self.head = using(hook::HEAD);
        self.end = using(hook::END);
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
}

impl Converter {
    /// 出错时要不要让请求失败，而不是跳过。
    pub fn must_not_skip(&self) -> bool {
        self.0.must_not_skip()
    }

    /// 出了错但请求照走，记在插件上给用户看。
    pub fn complain(&self, why: &str) {
        self.0.complain(why);
    }

    /// 返回发给上游的正文和这次转换的状态。出错表示这个请求转不了（R14）。
    pub fn open(&self, opening: &Opening<'_>) -> Result<(Bytes, Conversion), String> {
        let plugin = &self.0;
        let open = plugin.vtable.convert_open.ok_or("插件没有转换功能")?;
        let timed = sampled(opening.req.id);
        let shown = view::Shown::new(&opening.req.headers, plugin.core().known());
        let request = view::request(opening.req, shown.headers(), &[]);
        let view = elaina_plugin::ConvertView {
            size: size_of::<elaina_plugin::ConvertView<'_>>() as u32,
            from: opening.from as u8,
            to: opening.to as u8,
            stream: u8::from(opening.stream),
            request: &request,
            quirks: opening.quirks.into(),
            model: opening.model.into(),
            body: Str::new(opening.body),
        };
        let mut sink = Sink::new(allow::CONVERT);
        let mut state = ptr::null_mut();
        plugin.call(&mut sink, timed, true, |this, out| {
            state = open(this, &view, out);
            if state.is_null() { status::FAILED } else { status::OK }
        })?;
        let mut conversion =
            Conversion { plugin: plugin.clone(), state, sink, losses: Vec::new(), timed, broken: false };
        let mut parts = Vec::new();
        conversion.take(&mut parts);
        let body = match parts.len() {
            1 => parts.swap_remove(0),
            _ => parts.concat().into(),
        };
        Ok((body, conversion))
    }
}

/// 一次进行中的转换。丢掉它就结束。
pub struct Conversion {
    plugin: Arc<Instance>,
    state: *mut c_void,
    sink: Sink,
    losses: Vec<Box<str>>,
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
    pub fn event(&mut self, kind: u8, name: &str, data: &[u8], out: &mut Vec<Bytes>) -> Result<(), String> {
        let hook = self.plugin.vtable.convert_event.filter(|_| !self.broken).ok_or("转换已经中断")?;
        let state = self.state;
        let called = self.plugin.call(&mut self.sink, self.timed, true, |this, sink| {
            hook(this, state, kind, name.into(), Str::new(data), sink)
        });
        if let Err(why) = called {
            self.broken = true;
            return Err(why);
        }
        self.take(out);
        Ok(())
    }

    fn take(&mut self, out: &mut Vec<Bytes>) {
        for op in self.sink.ops.drain(..) {
            match op {
                Op::Bytes(bytes) => out.push(bytes),
                Op::Loss(path) => self.losses.push(path),
                _ => {}
            }
        }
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
            self.plugin.complain("结束转换时内部出错");
        }
    }
}
