//! 数据目录里的 `config.toml`、`discovery.json` 和备份：载入、保存、回滚、发现手改。
use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::json;

use super::edit::prepare;
use super::{Cache, Config, DEFAULT_CLIENT, Draft, EditError, Prepared, disk, new_client_key};
use crate::notice::Notices;
use crate::now_ms;
use crate::secrets::Secrets;
use crate::types::Secret;

const BACKUPS: usize = 10;

pub(super) const TEMPLATE: &str = r#"# elainahub 的配置。可以手改，保存后几秒内生效；在界面里修改不会动这里的注释。
# 密钥不写在这里。写进来的明文会被搬到 secrets.dat，原处换成引用。
schema = 2

[server]
listen = "127.0.0.1:8417"

[[client]]
id = "default"
key = "secret:client.default"
models = ["*"]
"#;

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Backup {
    /// 编号就是保存的时间，Unix 毫秒。
    pub(crate) n: u64,
    pub(crate) bytes: u64,
}

pub(crate) struct ConfigFile {
    pub(super) dir: PathBuf,
    pub(super) secrets: Arc<Secrets>,
    pub(super) notices: Arc<Notices>,
    /// 正在用的原文。里面没有明文密钥。
    pub(super) text: String,
    cache: Cache,
    stamp: Option<(SystemTime, u64)>,
    /// 磁盘上的 `config.toml` 没有被采用的原因。这时不接受修改，免得盖掉用户正在改的文件。
    pub(super) broken: Option<String>,
    pub(crate) now: Arc<Config>,
}

impl ConfigFile {
    /// 打开数据目录。文件有错时用最近的备份，再不行用默认配置，原因写进横幅；不改动有错的文件。
    pub(crate) fn open(dir: &Path, secrets: Arc<Secrets>, notices: Arc<Notices>) -> Result<ConfigFile, String> {
        let mut file = ConfigFile {
            dir: dir.to_owned(),
            cache: load_cache(dir, &notices),
            secrets,
            notices,
            text: String::new(),
            stamp: None,
            broken: None,
            now: Arc::default(),
        };
        let loaded = match file.read_disk() {
            Ok(Some(text)) => {
                file.shelve_v1();
                file.adopt(&text)
            }
            Ok(None) if file.v1().exists() => file.upgrade(),
            Ok(None) => file.create(),
            Err(why) => Err(why),
        };
        if let Err(why) = loaded {
            file.fall_back(why)?;
        }
        if file.now.clients.is_empty()
            && file.broken.is_none()
            && let Err(e) = file.add_client()
        {
            file.notices.raise(
                "error",
                "client",
                format!("没有客户端密钥，自动生成也失败了：{e}"),
                format!("There is no client key and creating one failed: {e}"),
            );
        }
        Ok(file)
    }

    /// 只测完一半的渠道。
    pub(crate) fn partial(&self) -> BTreeSet<u32> {
        self.cache.iter().filter(|(_, found)| found.partial).map(|(id, _)| *id).collect()
    }

    fn path(&self) -> PathBuf {
        self.dir.join("config.toml")
    }

    pub(super) fn read_disk(&self) -> Result<Option<String>, String> {
        match fs::read_to_string(self.path()) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) if e.kind() == ErrorKind::InvalidData => Err("文件不是 UTF-8 编码".into()),
            Err(e) => Err(format!("读不出文件：{e}")),
        }
    }

    /// 只有内容有错才失败。存不了盘时先用着。
    fn adopt(&mut self, text: &str) -> Result<(), String> {
        let next = self.check(text).map_err(|e| e.to_string())?;
        if let Err(e) = self.keep_secrets(&next).and_then(|()| self.commit(&next)) {
            self.run_unsaved(next, &e.to_string());
        }
        Ok(())
    }

    /// 磁盘写不进去也要能用：配置和密钥先放在内存里，下次保存成功时一起写出。
    pub(super) fn run_unsaved(&mut self, next: Prepared, why: &str) {
        self.secrets.hold(next.secrets.into_iter().map(|(name, secret)| (name, Some(secret))).collect());
        self.text = next.text;
        self.cache = next.cache;
        self.now = Arc::new(next.config);
        self.stamp = self.stamp_now();
        self.notices.raise(
            "error",
            "config_unsaved",
            format!("配置没能保存，现在只在内存里，关掉软件就会丢：{why}"),
            format!("The configuration could not be saved and exists only in memory: {why}"),
        );
    }

    /// 解析检查一份原文，不改动任何东西。
    pub(crate) fn check(&self, text: &str) -> Result<Prepared, EditError> {
        Ok(prepare(text, self.cache.clone(), Vec::new(), &self.secrets)?)
    }

    fn create(&mut self) -> Result<(), String> {
        self.default_key()?;
        if self.backups().is_ok_and(|all| !all.is_empty()) {
            self.notices.raise(
                "warn",
                "config_new",
                "没有找到 config.toml，已新建一份。以前的配置还在备份里，可以回滚。",
                "config.toml was not found, so a new one was created. Earlier versions are in the backups.",
            );
        }
        self.adopt(TEMPLATE)
    }

    /// 模板引用的那把密钥，没有就生成。
    fn default_key(&self) -> Result<(), String> {
        let name = format!("client.{DEFAULT_CLIENT}");
        if self.secrets.get(&name).is_none() {
            let key = Secret::ApiKey(new_client_key()?);
            if let Err(e) = self.secrets.put(&name, key.clone()) {
                self.secrets.hold(vec![(name, Some(key))]);
                self.notices.raise(
                    "error",
                    "secrets_write",
                    format!("网关密钥没能保存，重新打开软件后会变：{e}"),
                    format!("The gateway key could not be saved and will change after a restart: {e}"),
                );
            }
        }
        Ok(())
    }

    fn add_client(&mut self) -> Result<(), String> {
        let key = new_client_key()?;
        let mut draft = self.draft().map_err(|e| e.to_string())?;
        draft
            .set(&["client", DEFAULT_CLIENT], &json!({"key": key, "models": ["*"]}))
            .and_then(|()| self.finish(draft))
            .and_then(|next| {
                self.keep_secrets(&next)?;
                self.commit(&next)
            })
            .map_err(|e| e.to_string())
    }

    fn fall_back(&mut self, why: String) -> Result<(), String> {
        let backup = self.backups().unwrap_or_default().into_iter().find_map(|b| {
            let text = fs::read_to_string(self.backup_path(b.n)).ok()?;
            self.check(&text).ok()
        });
        let from = if backup.is_some() { "最近的备份" } else { "默认配置" };
        let next = match backup {
            Some(next) => next,
            None => {
                if let Err(e) = self.default_key() {
                    self.notices.raise("error", "secrets_write", e.clone(), e);
                }
                self.check(TEMPLATE).map_err(|e| e.to_string())?
            }
        };
        self.text = next.text;
        self.now = Arc::new(next.config);
        self.stamp = self.stamp_now();
        self.mark_broken(why, from);
        Ok(())
    }

    /// 手改的文件解析得过，但用不了。
    pub(crate) fn reject(&mut self, why: String) {
        self.mark_broken(why, "改动之前的配置");
    }

    /// 继续用手上的配置，并让用户看到文件哪里不对。
    fn mark_broken(&mut self, why: String, using: &str) {
        self.notices.raise(
            "error",
            "config",
            format!("config.toml 有错，没有采用，现在用的是{using}。{why}"),
            format!("config.toml has an error and was not applied; an earlier configuration is in use. {why}"),
        );
        self.broken = Some(why);
    }

    /// 从现在的配置开始改。
    pub(crate) fn draft(&self) -> Result<Draft, EditError> {
        match &self.broken {
            Some(why) => Err(EditError::Broken(why.clone())),
            None => Draft::new(&self.text, &self.cache, self.now.clone()),
        }
    }

    pub(crate) fn finish(&self, draft: Draft) -> Result<Prepared, EditError> {
        draft.finish(&self.secrets)
    }

    /// 每次都在 `commit` 之前调用，配置里的引用才不会指向不存在的密钥。
    pub(crate) fn keep_secrets(&self, next: &Prepared) -> Result<(), EditError> {
        if next.secrets.is_empty() {
            return Ok(());
        }
        let staged = next.secrets.iter().map(|(name, secret)| (name.clone(), Some(secret.clone()))).collect();
        self.secrets.put_many(staged).map_err(|e| EditError::Disk(format!("保存密钥失败：{e}")))
    }

    /// 备份、写文件、换上新配置。任何一步失败，手上的和磁盘上的配置都还是旧的。
    pub(crate) fn commit(&mut self, next: &Prepared) -> Result<(), EditError> {
        if next.text != self.text && !self.text.is_empty() {
            self.back_up().map_err(|e| EditError::Disk(format!("备份失败，所以没有保存：{e}")))?;
        }
        let failed = |what: &str, e: std::io::Error| EditError::Disk(format!("写 {what} 失败：{e}"));
        let cache = |cache: &Cache| serde_json::to_vec_pretty(cache).map_err(|e| failed("discovery.json", e.into()));
        let found = cache(&next.cache)?;
        if found != cache(&self.cache)? {
            disk::replace(&self.dir.join("discovery.json"), &found).map_err(|e| failed("discovery.json", e))?;
        }
        if !matches!(self.read_disk(), Ok(Some(text)) if text == next.text) {
            disk::replace(&self.path(), next.text.as_bytes()).map_err(|e| failed("config.toml", e))?;
        }
        self.text = next.text.clone();
        self.cache = next.cache.clone();
        self.now = Arc::new(Config { revision: self.now.revision + 1, ..next.config.clone() });
        self.stamp = self.stamp_now();
        self.broken = None;
        for code in ["config", "config_missing", "config_unsaved"] {
            self.notices.clear(code);
        }
        Ok(())
    }

    pub(crate) fn stamp_now(&self) -> Option<(SystemTime, u64)> {
        let meta = fs::metadata(self.path()).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    /// 文件在上次读写之后被人动过。只看修改时间和大小，不读内容。
    pub(crate) fn touched(&self) -> bool {
        self.stamp_now() != self.stamp
    }

    /// 读手改过的文件，没有变化时是 `None`。出错时横幅已经写好。
    pub(crate) fn reread(&mut self) -> Result<Option<Prepared>, EditError> {
        self.stamp = self.stamp_now();
        let text = match self.read_disk() {
            Ok(Some(text)) => text,
            Ok(None) => {
                self.notices.raise(
                    "warn",
                    "config_missing",
                    "config.toml 不见了。现在的配置继续使用，下次在界面里修改时会重新写出。",
                    "config.toml is gone. The current settings stay in use and will be written again on the next change.",
                );
                return Ok(None);
            }
            Err(why) => {
                self.reject(why.clone());
                return Err(EditError::Broken(why));
            }
        };
        if text == self.text {
            self.broken = None;
            self.notices.clear("config");
            return Ok(None);
        }
        match self.check(&text) {
            Ok(next) => Ok(Some(next)),
            Err(e) => {
                let why = e.to_string();
                self.reject(why.clone());
                Err(EditError::Broken(why))
            }
        }
    }

    fn backup_path(&self, n: u64) -> PathBuf {
        self.dir.join("backups").join(format!("config-{n}.toml"))
    }

    /// 新的在前。
    pub(crate) fn backups(&self) -> std::io::Result<Vec<Backup>> {
        let entries = match fs::read_dir(self.dir.join("backups")) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut all = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let n = name.to_str().and_then(|n| n.strip_prefix("config-")?.strip_suffix(".toml")?.parse().ok());
            if let Some(n) = n {
                all.push(Backup { n, bytes: entry.metadata()?.len() });
            }
        }
        all.sort_by_key(|b| std::cmp::Reverse(b.n));
        Ok(all)
    }

    fn back_up(&self) -> std::io::Result<()> {
        fs::create_dir_all(self.dir.join("backups"))?;
        let all = self.backups()?;
        let last = all.first().map_or(0, |b| b.n);
        if last > 0 && fs::read(self.backup_path(last)).is_ok_and(|old| old == self.text.as_bytes()) {
            return Ok(());
        }
        let n = now_ms().unsigned_abs().max(last + 1);
        disk::replace(&self.backup_path(n), self.text.as_bytes())?;
        for old in all.iter().skip(BACKUPS - 1) {
            fs::remove_file(self.backup_path(old.n))?;
        }
        Ok(())
    }

    pub(crate) fn backup(&self, n: u64) -> Result<String, EditError> {
        fs::read_to_string(self.backup_path(n)).map_err(|e| match e.kind() {
            ErrorKind::NotFound => EditError::Missing("没有这份备份".into()),
            _ => EditError::Disk(format!("读不出这份备份：{e}")),
        })
    }

    /// 准备回滚到一份备份。现在的配置会先被备份，所以回滚也能撤销。
    pub(crate) fn restore(&self, text: &str) -> Result<Prepared, EditError> {
        if self.broken.is_some() && self.path().exists() {
            let copied = fs::copy(self.path(), self.dir.join("config.bad.toml"));
            copied.map_err(|e| EditError::Disk(format!("留存有错的 config.toml 失败，所以没有回滚：{e}")))?;
        }
        let mut draft = Draft::new(text, &self.cache, self.now.clone())?;
        draft.set(&["next_id"], &self.now.next_id.into())?;
        draft.finish(&self.secrets)
    }

    /// 删掉配置和备份都不再引用的密钥。备份还引用着的留下，回滚后账号才能用。
    pub(crate) fn tidy(&self) {
        let unused = |texts: &[String], name: &str| !texts.iter().any(|text| mentions(text, name));
        let tidied = (|| {
            if self.broken.is_some()
                || !self.secrets.names().iter().any(|n| unused(std::slice::from_ref(&self.text), n))
            {
                return Ok(());
            }
            let mut texts = vec![self.text.clone()];
            for backup in self.backups()? {
                texts.push(fs::read_to_string(self.backup_path(backup.n))?);
            }
            self.secrets.retain(|name| !unused(&texts, name))
        })();
        match tidied {
            Ok(()) => self.notices.clear("secrets_tidy"),
            Err(e) => self.notices.raise(
                "warn",
                "secrets_tidy",
                format!("删除不再使用的密钥失败，下次保存时再试：{e}"),
                format!("Removing unused keys failed and will be retried on the next save: {e}"),
            ),
        }
    }
}

/// 原文里提到了这个密钥。连收尾的引号一起找，否则 `account.1` 会被当成 `account.10`。
/// 不解析 TOML：注释掉的账号，密钥也要留着。
fn mentions(text: &str, name: &str) -> bool {
    let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
    ['"', '\'']
        .iter()
        .any(|end| text.contains(&format!("secret:{name}{end}")) || text.contains(&format!("secret:{escaped}{end}")))
}

fn load_cache(dir: &Path, notices: &Notices) -> Cache {
    let loaded = match fs::read(dir.join("discovery.json")) {
        Ok(data) => serde_json::from_slice(&data).map_err(|e| e.to_string()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Cache::new()),
        Err(e) => Err(e.to_string()),
    };
    loaded.unwrap_or_else(|e| {
        notices.raise(
            "warn",
            "discovery",
            format!("discovery.json 读不出来，会重新探测各渠道：{e}"),
            format!("discovery.json could not be read; channels will be probed again: {e}"),
        );
        Cache::new()
    })
}
