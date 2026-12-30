//! 决定哪些插件该运行，并据此生成快照和插件页。
//!
//! 结果只由配置、`plugins/` 目录和自动停用记录决定，和先后顺序无关，所以重启前后一致。
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, LazyLock};

use elaina_plugin::Entry;
use serde_json::Value;

use super::instance::Instance;
use super::manifest::{Manifest, OnError};
use super::{BUILTIN, Core, PIN, Plugins, coded, dll, said};
use crate::config::FeatureConfig;
use crate::said::Said;
use crate::types::PluginView;

type Features = BTreeMap<String, FeatureConfig>;

struct Builtin {
    entry: &'static Entry,
    manifest: Result<Arc<Manifest>, String>,
}

/// 内置插件的清单只解析一次。
static BUILTINS: LazyLock<Vec<Builtin>> = LazyLock::new(|| {
    let parse = |entry: &&'static Entry| Builtin { entry, manifest: Manifest::parse(entry.manifest).map(Arc::new) };
    BUILTIN.iter().map(parse).collect()
});

/// 同一个编号能从哪里来。
#[derive(Clone, Copy, Default)]
struct Choice<'a> {
    builtin: Option<(&'static Entry, &'a Arc<Manifest>)>,
    file: Option<(&'a Arc<dll::File>, &'a Arc<Manifest>)>,
}

enum Source {
    Builtin(&'static Entry),
    Dll(Arc<dll::File>),
    Missing,
}

/// 插件页的一行，也是要不要运行它的结论。
struct Row {
    id: String,
    source: Source,
    manifest: Option<Arc<Manifest>>,
    /// 用户要它运行。
    wanted: bool,
    /// 不能运行的原因。空串表示可以。
    refused: String,
    /// 不能运行是因为和别的插件撞车。
    clash: bool,
    warning: String,
    settings: Value,
}

impl Row {
    fn sha256(&self) -> &str {
        if let Source::Dll(file) = &self.source { &file.sha256 } else { "" }
    }

    fn runs(&self) -> bool {
        self.wanted && self.refused.is_empty()
    }

    fn is(&self, plugin: &Instance) -> bool {
        self.id == plugin.id() && self.sha256() == plugin.sha256
    }
}

impl Core {
    /// 目录里现在有哪些 DLL。读不了目录时沿用上一次的，同一个原因只记一条事件。
    pub fn scan(&self) -> Vec<Arc<dll::File>> {
        let known = self.state().files.clone();
        let found = dll::scan(&self.dir, &known);
        let mut state = self.state();
        let why = match found {
            Ok(files) => {
                state.folder.clear();
                state.files.clone_from(&files);
                return files;
            }
            Err(why) => why,
        };
        let fresh = state.folder != why;
        state.folder.clone_from(&why);
        drop(state);
        if fresh {
            self.event("", "error", "", &why);
        }
        known
    }
}

fn pinned(feature: &FeatureConfig) -> &str {
    feature.settings.get(PIN).and_then(Value::as_str).unwrap_or_default()
}

/// 每个插件一行。运行中的排在前面，撞车时先到先得。
fn plan(core: &Core, files: &[Arc<dll::File>], features: &Features, running: &[Arc<Instance>]) -> Vec<Row> {
    let (paused, stops) = {
        let state = core.state();
        (state.paused.clone(), state.stops.clone())
    };
    let none = FeatureConfig::default();
    let mut rows = Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let broken = |id: &str, source: Source, why: String| Row {
        id: id.to_owned(),
        source,
        manifest: None,
        wanted: false,
        refused: why,
        clash: false,
        warning: String::new(),
        settings: Value::Null,
    };

    let mut found: BTreeMap<&str, Choice<'_>> = BTreeMap::new();
    for Builtin { entry, manifest } in BUILTINS.iter() {
        match manifest {
            Ok(m) => found.entry(&m.id).or_default().builtin = Some((*entry, m)),
            Err(why) => rows.push(broken("builtin", Source::Builtin(entry), why.clone())),
        }
    }
    for file in files {
        match &file.manifest {
            Ok(m) => match &mut found.entry(&m.id).or_default().file {
                Some((first, _)) => {
                    let why = coded(Said::new("error.plugins.duplicate").with("id", m.id.as_str()).with("name", first.name.as_str()));
                    rows.push(broken(&file.name, Source::Dll(file.clone()), why));
                }
                empty => *empty = Some((file, m)),
            },
            Err(why) => rows.push(broken(&file.name, Source::Dll(file.clone()), why.clone())),
        }
    }

    for (id, choice) in found {
        seen.insert(id);
        let feature = features.get(id).unwrap_or(&none);
        let prefers_file = feature.source == "dll";
        let mut warning = String::new();
        let (source, manifest) = match (choice.builtin, choice.file) {
            (Some((entry, m)), None) => {
                if prefers_file {
                    warning = coded(Said::new("error.plugins.no_file"));
                }
                (Source::Builtin(entry), m)
            }
            (Some((entry, m)), Some(_)) if !prefers_file => (Source::Builtin(entry), m),
            (_, Some((file, m))) => (Source::Dll(file.clone()), m),
            (None, None) => continue,
        };
        let (settings, bad) = match manifest.settings(&feature.settings) {
            Ok((settings, unknown)) => {
                if !unknown.is_empty() {
                    warning = coded(Said::new("error.plugins.unknown_settings").with("names", unknown.join(", ")));
                }
                (settings, String::new())
            }
            Err(why) => (Value::Object(feature.settings.clone()), why),
        };
        let mut row = Row {
            id: id.to_owned(),
            source,
            manifest: Some(manifest.clone()),
            wanted: false,
            refused: bad,
            clash: false,
            warning,
            settings,
        };
        match &row.source {
            Source::Dll(file) => {
                row.wanted = feature.enabled == Some(true);
                let pin = pinned(feature);
                if row.wanted && !paused.is_empty() {
                    row.refused.clone_from(&paused);
                } else if row.wanted && pin != file.sha256 {
                    row.refused = coded(Said::new("error.plugins.file_changed"));
                }
            }
            _ => row.wanted = feature.enabled.unwrap_or(manifest.default),
        }
        if let Some(why) = stops.get(id).filter(|_| row.wanted) {
            row.refused.clone_from(why);
        }
        rows.push(row);
    }
    for (id, feature) in features.iter().filter(|(id, _)| !seen.contains(id.as_str())) {
        let mut row = broken(id, Source::Missing, coded(Said::new("error.plugins.not_found")));
        row.settings = Value::Object(feature.settings.clone());
        row.wanted = feature.enabled == Some(true);
        rows.push(row);
    }
    refuse_conflicts(&mut rows, running);
    rows
}

/// 次序、表名和转换的协议对都只能有一个主人。O(n log n)。
fn refuse_conflicts(rows: &mut [Row], running: &[Arc<Instance>]) {
    let mut turn: Vec<usize> = (0..rows.len()).filter(|at| rows[*at].runs()).collect();
    turn.sort_by_key(|at| {
        let row = &rows[*at];
        let old = running.iter().any(|p| row.is(p));
        (!old, !matches!(row.source, Source::Builtin(_)), row.id.clone())
    });
    let mut taken: BTreeMap<String, String> = BTreeMap::new();
    for at in turn {
        let Some(manifest) = rows[at].manifest.clone() else { continue };
        let order = Said::new("error.plugin.claim_order").with("n", manifest.order);
        let mut claims = vec![(format!("order {}", manifest.order), order)];
        claims.extend(manifest.tables.iter().map(|t| {
            (format!("table {}", t.full), Said::new("error.plugin.claim_table").with("name", t.full.as_str()))
        }));
        claims.extend(manifest.pairs.iter().map(|(from, to)| {
            let pair = Said::new("error.plugin.claim_pair").with("from", format!("{from:?}"));
            (format!("{from:?}>{to:?}"), pair.with("to", format!("{to:?}")))
        }));
        match claims.iter().find_map(|(key, what)| taken.get(key).map(|owner| (what, owner))) {
            Some((what, owner)) => {
                rows[at].refused = coded(Said::new("error.plugins.taken").with("what", what.clone()).with("owner", owner.as_str()));
                rows[at].clash = true;
            }
            None => taken.extend(claims.into_iter().map(|(key, _)| (key, manifest.id.clone()))),
        }
    }
    let on: BTreeSet<String> = rows.iter().filter(|r| r.runs()).map(|r| r.id.clone()).collect();
    for row in rows.iter_mut().filter(|r| r.runs()) {
        let Some(manifest) = &row.manifest else { continue };
        let absent: Vec<&str> =
            manifest.needs.iter().map(String::as_str).filter(|n| *n != "body" && !on.contains(*n)).collect();
        if !absent.is_empty() {
            row.warning = coded(Said::new("error.plugins.needs").with("names", absent.join(", ")));
        }
    }
}

impl Plugins {
    /// 按新配置生成一份。没变的插件沿用原来的实例和状态，改了设置的只调用 `configure`。
    ///
    /// 设置改在共用的实例上，所以旧请求也会看到新设置。保存失败要退回时，用旧配置再调用一次。
    pub fn rebuild(self: &Arc<Self>, features: &Features) -> Arc<Plugins> {
        let core = self.core.clone();
        let rows = plan(&core, &core.scan(), features, &self.all);
        // 用户关掉它，就不再记着它为什么被停用。
        core.state().stops.retain(|id, _| !rows.iter().any(|r| r.id == *id && !r.wanted));
        let paused = core.state().paused.clone();
        let refused = rows.iter().filter(|r| r.wanted && !r.refused.is_empty() && r.refused != paused);
        let refused = refused.map(|r| (r.id.clone(), r.refused.clone())).collect();
        let mut next = Plugins { core: core.clone(), features: features.clone(), refused, ..Plugins::default() };
        for row in rows.into_iter().filter(Row::runs) {
            let old = self.all.iter().find(|p| {
                row.is(p) && !p.stopped() && (p.vtable.body.is_none() || p.has_settings(&row.settings))
            });
            let id = row.id.clone();
            let made = match old {
                Some(old) => {
                    // 本来就按默认设置运行的，仍然不收时保留原来的说法。
                    if let Err(why) = old.configure(row.settings)
                        && old.defaults().is_empty()
                    {
                        old.complain(&why);
                    }
                    Ok(old.clone())
                }
                None => start_or_default(&core, &row).map(|plugin| {
                    // 进快照之前就换上存盘的价表，第一笔账单不会用内嵌的。
                    if let Some(data_dir) = core.dir.parent() {
                        super::feed::restore(data_dir, &plugin);
                    }
                    Arc::new(plugin)
                }),
            };
            match made {
                Ok(plugin) => next.all.push(plugin),
                Err(why) => {
                    let why = coded(Said::new("error.plugins.start_failed").with("why", said(&id, &why)));
                    core.event(&id, "error", "", &why);
                    next.failed.insert(id, why);
                }
            }
        }
        next.all.sort_by_key(|p| p.manifest.order);
        next.arrange();
        Arc::new(next)
    }

    /// 写盘之前，用改过的设置另建一个不进快照的实例试一遍，有一个不收就整份不写。
    /// 关着的内置插件也查，不然打开时才发现。没在运行的外部插件不为此加载。
    pub fn try_settings(&self, features: &Features) -> Result<(), Said> {
        for row in plan(&self.core, &self.core.scan(), features, &self.all) {
            let given = |all: &Features| all.get(&row.id).map(|f| f.settings.clone()).unwrap_or_default();
            let loadable = matches!(row.source, Source::Builtin(_)) || row.runs();
            if !loadable || row.manifest.is_none() || given(&self.features) == given(features) {
                continue;
            }
            start(&self.core, &row, row.settings.clone()).map_err(|why| {
                Said::new("error.plugin.settings_refused").with("id", row.id.as_str()).with("why", said(&row.id, &why))
            })?;
        }
        Ok(())
    }

    /// 保存配置之前调用：改动过的插件，设置要合清单，开着的不能和别的撞车。
    pub fn check(&self, features: &Features) -> Result<(), Said> {
        let same = |id: &str| {
            let json = |all: &Features| all.get(id).and_then(|f| serde_json::to_value(f).ok());
            json(&self.features) == json(features)
        };
        for row in plan(&self.core, &self.core.scan(), features, &self.all).iter().filter(|r| !same(&r.id)) {
            let Some(manifest) = &row.manifest else { continue };
            if let Some(feature) = features.get(&row.id) {
                manifest.settings(&feature.settings).map_err(|why| bad_plugin(&row.id, &why))?;
            }
            if row.clash {
                return Err(bad_plugin(&row.id, &row.refused));
            }
        }
        Ok(())
    }

    /// 用户点了启用：改好它的配置，并忘掉自动停用的原因。外部文件要给出界面上显示的哈希，
    /// 和现在的文件不同就拒绝。
    pub fn approve(&self, id: &str, sha256: Option<&str>, feature: &mut FeatureConfig) -> Result<(), Said> {
        // 用内置还是外部文件由 `feature` 说了算，它可能刚改过。
        let mut features = self.features.clone();
        features.insert(id.to_owned(), feature.clone());
        let rows = plan(&self.core, &self.core.scan(), &features, &self.all);
        let row = rows.iter().find(|r| r.id == id && r.manifest.is_some()).ok_or_else(|| Said::new("error.plugin.unknown").with("id", id))?;
        if let Source::Dll(file) = &row.source {
            if sha256 != Some(file.sha256.as_str()) {
                return Err(Said::new("error.plugin.stale"));
            }
            feature.settings.insert(PIN.to_owned(), file.sha256.clone().into());
        }
        feature.enabled = Some(true);
        self.core.state().stops.remove(id);
        Ok(())
    }

    /// 删掉外部插件的文件。它写过的表留着。
    pub fn uninstall(&self, id: &str) -> Result<(), Said> {
        let files = self.core.scan();
        let mine = |f: &&Arc<dll::File>| f.name == id || f.manifest.as_ref().is_ok_and(|m| m.id == id);
        let file = files.iter().find(mine).ok_or_else(|| Said::new("error.plugin.no_external").with("id", id))?;
        std::fs::remove_file(&file.path).map_err(|e| {
            Said::new("error.plugin.delete").with("path", file.path.display().to_string()).with("detail", e.to_string())
        })
    }

    /// 认得的所有插件的清单，不管开没开。
    pub(super) fn known(&self) -> Vec<Arc<Manifest>> {
        let files = self.core.scan();
        let outside = files.iter().filter_map(|f| f.manifest.as_ref().ok());
        let mut all: BTreeMap<&str, &Arc<Manifest>> = outside.map(|m| (m.id.as_str(), m)).collect();
        all.extend(BUILTINS.iter().filter_map(|b| b.manifest.as_ref().ok()).map(|m| (m.id.as_str(), m)));
        // 两种形态的表可能不同，运行中的那份说了算。
        all.extend(self.all.iter().map(|p| (p.id(), &p.manifest)));
        all.into_values().cloned().collect()
    }

    /// 插件页的数据，包括停用的和加载失败的。会重新看一遍目录，新放进来的文件马上看得到。
    pub fn views(&self) -> Vec<PluginView> {
        self.pages(&self.core.scan())
    }

    /// 同上，用上一次看到的目录，不碰磁盘。
    pub fn listed(&self) -> Vec<PluginView> {
        let files = self.core.state().files.clone();
        self.pages(&files)
    }

    fn pages(&self, files: &[Arc<dll::File>]) -> Vec<PluginView> {
        let rows = plan(&self.core, files, &self.features, &self.all);
        rows.into_iter().map(|row| self.page(row)).collect()
    }

    /// 启用了却没有运行的，和正在让请求失败的：编号、是不是停着、原因。只看内存，O(启用的插件数)。
    /// 文件在这之后被换掉或删掉，要到打开插件页或改配置时才看得到。
    pub(crate) fn troubles(&self) -> Vec<(String, bool, Said)> {
        let off = self.refused.iter().chain(&self.failed).map(|(id, why)| (id.clone(), true, why.clone()));
        let mut all: Vec<_> = off.collect();
        for plugin in &self.all {
            if plugin.stopped() {
                let why = self.core.state().stops.get(plugin.id()).cloned();
                all.push((plugin.id().to_owned(), true, why.unwrap_or_else(|| plugin.last_error())));
            } else if plugin.must_not_skip() && plugin.errors.load(Relaxed) > 0 {
                all.push((plugin.id().to_owned(), false, plugin.last_error()));
            }
        }
        all.into_iter().map(|(id, off, why)| {
            let why = said(&id, &why);
            (id, off, why)
        })
        .collect()
    }

    /// 按默认设置运行着的插件：编号、这种语言的名字、设置没收下的原因。O(启用的插件数)。
    pub(crate) fn on_defaults(&self, language: &str) -> Vec<(String, String, Said)> {
        let each = self.all.iter().filter_map(|plugin| {
            let why = plugin.defaults();
            let named = &plugin.manifest.name;
            let name = named[language].as_str().or_else(|| named["zh"].as_str()).unwrap_or(plugin.id()).to_owned();
            (!why.is_empty()).then(|| (plugin.id().to_owned(), name, said(plugin.id(), &why)))
        });
        each.collect()
    }

    fn page(&self, row: Row) -> PluginView {
        let live = self.all.iter().find(|p| p.id() == row.id && row.manifest.is_some());
        let count = |of: fn(&Instance) -> u64| live.map_or(0, |p| of(p));
        let mut stopped = if row.wanted { row.refused.clone() } else { String::new() };
        if row.manifest.is_none() {
            stopped.clone_from(&row.refused);
        }
        if stopped.is_empty() && row.wanted && !live.is_some_and(|p| row.is(p) && !p.stopped()) {
            let failed = self.failed.get(&row.id).cloned();
            stopped = failed.unwrap_or_else(|| coded(Said::new("error.plugins.not_running")));
        }
        let mut warning = row.warning.clone();
        if let Some(plugin) = live {
            if row.is(plugin) {
                let own = plugin.warning();
                if !own.is_empty() {
                    warning = own;
                }
            } else {
                warning = coded(Said::new("error.plugins.old_file"));
            }
        }
        let told = |why: &str| (!why.is_empty()).then(|| said(&row.id, why));
        PluginView {
            stopped: told(&stopped),
            warning: told(&warning),
            last_error: told(&live.map(|p| p.last_error()).unwrap_or_default()),
            version: row.manifest.as_ref().map(|m| m.version.clone()).unwrap_or_default(),
            form: match row.source {
                Source::Builtin(_) => "builtin",
                Source::Dll(_) => "dll",
                Source::Missing => "missing",
            }
            .into(),
            enabled: row.wanted,
            manifest: row.manifest.as_ref().map(|m| m.json.clone()).unwrap_or_default(),
            sha256: row.sha256().to_owned(),
            settings: row.settings,
            calls: count(|p| p.calls.load(Relaxed)),
            errors: count(|p| p.errors.load(Relaxed)),
            ignored: count(|p| p.ignored.load(Relaxed)),
            mean_ns: count(Instance::mean_ns),
            last_error_ms: live.map(|p| p.last_error_ms()).unwrap_or_default(),
            id: row.id,
        }
    }
}

fn bad_plugin(id: &str, why: &str) -> Said {
    Said::new("error.plugin.bad").with("id", id).with("why", said(id, why))
}

/// 配置里的设置插件不收（手改写错，程序启动时没有上一份好的）：按默认设置运行并写明，不能停掉计价。
fn start_or_default(core: &Arc<Core>, row: &Row) -> Result<Instance, String> {
    start(core, row, row.settings.clone()).or_else(|why| {
        let Some(manifest) = &row.manifest else { return Err(why) };
        if manifest.on_error == OnError::Fail {
            return Err(why);
        }
        let (defaults, _) = manifest.settings(&Default::default())?;
        let plugin = start(core, row, defaults)?;
        plugin.run_on_defaults(&why);
        let told = coded(Said::new("error.plugins.defaults").with("why", super::said(&row.id, &why)));
        plugin.complain(&told);
        core.event(&row.id, "error", "", &told);
        Ok(plugin)
    })
}

fn start(core: &Arc<Core>, row: &Row, settings: Value) -> Result<Instance, String> {
    let sha256 = row.sha256().to_owned();
    let vtable = match &row.source {
        Source::Builtin(entry) => *entry.vtable,
        Source::Dll(file) => {
            core.mark()?;
            dll::load(&core.dir, file)?
        }
        Source::Missing => return Err(coded(Said::new("error.plugin.gone"))),
    };
    let manifest = row.manifest.clone().ok_or_else(|| coded(Said::new("error.plugin.no_manifest")))?;
    if vtable.hooks & elaina_plugin::hook::CONVERT != 0 && manifest.pairs.is_empty() {
        return Err(coded(Said::new("error.plugin.no_converts")));
    }
    if vtable.body.is_some() != vtable.body_close.is_some() {
        return Err(coded(Said::new("error.plugin.body_slots")));
    }
    Instance::create(core, manifest, vtable, sha256, settings)
}
