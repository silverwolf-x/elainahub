//! 解开后的凭据，和存放它们的 `secrets.dat`。凭据只在账号模块、鉴权和脱敏里出现。
//!
//! 文件是 `{名字: Secret}` 的 JSON，整体用 DPAPI 加密，换电脑或 Windows 账户就解不开。
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard};

use aws_lc_rs::hmac;
use serde_json::Value;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

use crate::config::{disk, random_hex};
use crate::notice::Notices;
use crate::types::{Finding, Secret};
use crate::{mask, now_ms, redact};

/// 程序自己用的，不属于任何账号或客户端。
const INTERNAL: &str = "internal.";
const HMAC_KEY: &str = "internal.hmac";
/// 手机打开管理页用的长期口令。用户在界面上点了才有。
pub(crate) const PHONE: &str = "internal.phone";

type Slots = BTreeMap<String, Secret>;

pub struct Secrets {
    /// `None` 表示只在内存里。
    path: Option<PathBuf>,
    notices: Arc<Notices>,
    slots: RwLock<Slots>,
    /// 这次运行里见过的全部明文。换掉或删掉的也留着：用旧密钥发出的请求可能还没写日志。
    seen: RwLock<BTreeSet<String>>,
    /// 写文件期间持有，读的人不用等。
    writing: Mutex<()>,
    /// 文件或它的备份读不出来、又没能改名留存时，写入会盖掉它，所以一律拒绝。
    blocked: Option<String>,
    fingerprint: hmac::Key,
}

enum Loaded {
    Missing,
    Good(Slots),
    Damaged(String),
    Unreadable(io::Error),
}

fn load(path: &Path) -> Loaded {
    let sealed = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == ErrorKind::NotFound => return Loaded::Missing,
        Err(e) => return Loaded::Unreadable(e),
    };
    let slots = dpapi(&sealed, false)
        .and_then(|plain| serde_json::from_slice(&plain).map_err(|_| "解开后的内容不完整".to_string()));
    match slots {
        Ok(slots) => Loaded::Good(slots),
        Err(why) => Loaded::Damaged(why),
    }
}

/// `secrets.dat` 旁边内容相同的第二份。
fn spare(path: &Path) -> PathBuf {
    path.with_extension("bak")
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

impl Secrets {
    /// 只在内存里的一份。
    pub fn new() -> Result<Secrets, String> {
        Secrets::with(None, Arc::default(), Slots::new(), None)
    }

    fn with(
        path: Option<PathBuf>,
        notices: Arc<Notices>,
        mut slots: Slots,
        blocked: Option<String>,
    ) -> Result<Secrets, String> {
        let hex = match slots.get(HMAC_KEY) {
            Some(Secret::ApiKey(hex)) => hex.clone(),
            _ => random_hex(32)?,
        };
        let fingerprint = hmac::Key::new(hmac::HMAC_SHA256, hex.as_bytes());
        slots.insert(HMAC_KEY.into(), Secret::ApiKey(hex));
        let secrets = Secrets {
            path,
            notices,
            slots: RwLock::default(),
            seen: RwLock::default(),
            writing: Mutex::default(),
            blocked,
            fingerprint,
        };
        secrets.adopt(slots);
        Ok(secrets)
    }

    /// 打开数据目录里的 `secrets.dat`。坏了就用备份，都不行就从空的开始，原因写进横幅，不会失败。
    pub fn open(dir: &Path, notices: Arc<Notices>) -> Result<Secrets, String> {
        let path = dir.join("secrets.dat");
        let mut blocked = None;
        let (slots, stale) = match load(&path) {
            Loaded::Good(slots) => {
                let stale = !slots.contains_key(HMAC_KEY) || !spare(&path).exists();
                (slots, stale)
            }
            Loaded::Missing => match load(&spare(&path)) {
                Loaded::Good(slots) => {
                    notices.raise(
                        "warn",
                        "secrets",
                        "secrets.dat 不见了，已从 secrets.bak 恢复。",
                        "secrets.dat was missing and has been restored from secrets.bak.",
                    );
                    (slots, true)
                }
                Loaded::Missing => {
                    if has_references(dir) {
                        lost(&notices, "secrets.dat 和 secrets.bak 都不见了");
                    }
                    (Slots::new(), true)
                }
                Loaded::Damaged(why) => {
                    lost(&notices, &why);
                    (Slots::new(), true)
                }
                Loaded::Unreadable(e) => {
                    blocked = Some(format!("secrets.dat 不见了，备份 secrets.bak 又读不出来：{e}"));
                    (Slots::new(), false)
                }
            },
            Loaded::Damaged(why) => {
                let kept = path.with_extension(format!("{}.bad", now_ms()));
                if let Err(e) = disk::rename(&path, &kept) {
                    blocked = Some(format!("secrets.dat 已损坏，又没能改名留存：{e}"));
                }
                match load(&spare(&path)) {
                    Loaded::Good(slots) => {
                        notices.raise(
                            "warn",
                            "secrets",
                            format!("secrets.dat 打不开（{why}），已改用备份。原文件留作 {}。", kept.display()),
                            format!(
                                "secrets.dat could not be opened; the backup is in use. Original kept as {}.",
                                kept.display()
                            ),
                        );
                        (slots, true)
                    }
                    // 可能只是暂时被别的程序占着。现在写入会盖掉唯一的一份。
                    Loaded::Unreadable(e) => {
                        blocked = Some(format!("secrets.dat 打不开（{why}），备份 secrets.bak 又读不出来：{e}"));
                        (Slots::new(), false)
                    }
                    Loaded::Missing | Loaded::Damaged(_) => {
                        lost(&notices, &why);
                        (Slots::new(), true)
                    }
                }
            }
            Loaded::Unreadable(e) => {
                blocked = Some(format!("读不出 secrets.dat：{e}"));
                match load(&spare(&path)) {
                    Loaded::Good(slots) => (slots, false),
                    _ => (Slots::new(), false),
                }
            }
        };
        if let Some(why) = &blocked {
            notices.raise(
                "error",
                "secrets_blocked",
                format!("{why}。处理好之前不能保存密钥，重新打开软件后再试。"),
                "secrets.dat cannot be read or set aside. Keys cannot be saved until this is fixed and the app restarted.",
            );
        }
        let secrets = Secrets::with(Some(path), notices, slots, blocked)?;
        if stale && let Err(e) = secrets.put_many(Vec::new()) {
            secrets.notices.raise(
                "error",
                "secrets_write",
                format!("写不进 secrets.dat：{e}"),
                format!("Cannot write secrets.dat: {e}"),
            );
        }
        Ok(secrets)
    }

    /// 横幅。日志线程没有别的路把失败告诉用户。
    pub(crate) fn notices(&self) -> &Notices {
        &self.notices
    }

    /// `reference` 是配置里的 `secret:名字` 或 `env:变量`。
    pub fn resolve(&self, reference: &str) -> Option<Secret> {
        match reference.split_once(':')? {
            // 程序自己用的不能借配置当成别的密钥用，比如拿手机口令当客户端密钥。
            ("secret", name) => self.get(name).filter(|_| !name.starts_with(INTERNAL)),
            ("env", name) => {
                let secret = Secret::ApiKey(std::env::var(name).ok().filter(|v| !v.is_empty())?);
                self.remember(&secret);
                Some(secret)
            }
            _ => None,
        }
    }

    pub fn get(&self, name: &str) -> Option<Secret> {
        read(&self.slots).get(name).cloned()
    }

    /// 落盘成功才返回，也才生效。时间 O(全部密钥的字节数)，两次 fsync。
    pub fn put(&self, name: &str, secret: Secret) -> io::Result<()> {
        self.put_many(vec![(name.to_owned(), Some(secret))])
    }

    /// 一次写入多个，`None` 是删除。要么全部生效，要么都不生效。
    pub(crate) fn put_many(&self, changes: Vec<(String, Option<Secret>)>) -> io::Result<()> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut next = read(&self.slots).clone();
        apply(&mut next, changes);
        if let Some(path) = &self.path {
            if let Some(why) = &self.blocked {
                return Err(io::Error::other(why.clone()));
            }
            let sealed = dpapi(&serde_json::to_vec(&next)?, true).map_err(io::Error::other)?;
            disk::replace(path, &sealed)?;
            match disk::replace(&spare(path), &sealed) {
                Ok(()) => self.notices.clear("secrets_spare"),
                Err(e) => self.notices.raise(
                    "warn",
                    "secrets_spare",
                    format!("密钥已保存，但备份 secrets.bak 写不进去：{e}"),
                    format!("Keys were saved, but the backup secrets.bak could not be written: {e}"),
                ),
            }
            self.notices.clear("secrets_write");
        }
        self.adopt(next);
        Ok(())
    }

    /// 只放进内存。磁盘写不进去时用它撑到用户处理好。
    pub(crate) fn hold(&self, changes: Vec<(String, Option<Secret>)>) {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut next = read(&self.slots).clone();
        apply(&mut next, changes);
        self.adopt(next);
    }

    fn adopt(&self, next: Slots) {
        next.iter().filter(|(name, _)| hides(name)).for_each(|(_, secret)| self.remember(secret));
        *self.slots.write().unwrap_or_else(PoisonError::into_inner) = next;
    }

    /// 从这一刻起，这个值不会再出现在日志、横幅和接口里。
    pub(crate) fn remember(&self, secret: &Secret) {
        for value in values(secret) {
            if !value.is_empty() && !read(&self.seen).contains(value) {
                self.seen.write().unwrap_or_else(PoisonError::into_inner).insert(value.to_owned());
            }
        }
    }

    /// 账号和客户端的密钥名，不含程序自己用的。
    pub(crate) fn names(&self) -> Vec<String> {
        read(&self.slots).keys().filter(|name| !name.starts_with(INTERNAL)).cloned().collect()
    }

    /// 删掉没人引用的。
    pub(crate) fn retain(&self, used: impl Fn(&str) -> bool) -> io::Result<()> {
        let gone: Vec<_> = self.names().into_iter().filter(|name| !used(name)).map(|name| (name, None)).collect();
        if gone.is_empty() { Ok(()) } else { self.put_many(gone) }
    }

    pub fn found_in(&self, text: &str) -> bool {
        mask::appears(text, read(&self.seen).iter().map(String::as_str))
    }

    /// 把见过的每个密钥换成 `[redacted]`。
    pub fn mask(&self, text: String) -> String {
        self.mask_with(text, &[])
    }

    /// 同上，另外再遮住 `more` 里的值。
    pub fn mask_with(&self, text: String, more: &[String]) -> String {
        mask::mask(text, read(&self.seen).iter().chain(more).map(String::as_str))
    }

    /// 遮住管理接口的回答。只动文字值，不动字段名和 `ready` 这类固定的说法，界面还要认它们。
    pub(crate) fn mask_json(&self, value: &mut Value) {
        self.mask_field("", value);
    }

    /// 检测器写的结论，入库前遮住里面的密钥。只留 `verdict` 不动，它是固定的几种。
    pub(crate) fn mask_finding(&self, finding: &Finding) -> Result<Finding, String> {
        fn walk(secrets: &Secrets, value: &mut Value) {
            match value {
                Value::String(text) => *text = secrets.mask(std::mem::take(text)),
                Value::Array(all) => all.iter_mut().for_each(|v| walk(secrets, v)),
                Value::Object(all) => {
                    all.iter_mut().filter(|(name, _)| *name != "verdict").for_each(|(_, v)| walk(secrets, v));
                }
                _ => {}
            }
        }
        let mut value = serde_json::to_value(finding).map_err(|e| format!("结论写不成 JSON：{e}"))?;
        walk(self, &mut value);
        serde_json::from_value(value).map_err(|e| format!("结论读不懂：{e}"))
    }

    fn mask_field(&self, field: &str, value: &mut Value) {
        match value {
            Value::String(text) => mask::mask_field(field, text, read(&self.seen).iter().map(String::as_str)),
            Value::Array(all) => all.iter_mut().for_each(|v| self.mask_field(field, v)),
            Value::Object(all) => all.iter_mut().for_each(|(name, v)| self.mask_field(name, v)),
            _ => {}
        }
    }

    /// 能看出“是不是同一个”，看不出是谁。重启后不变。
    pub fn fingerprint(&self, value: &[u8]) -> u64 {
        let tag = hmac::sign(&self.fingerprint, value);
        tag.as_ref().iter().take(8).fold(0, |all, b| all << 8 | u64::from(*b))
    }
}

/// 账号自己加的头也加密存放，名字是 `header.头名.账号编号`。头名不像凭据的不去遮：`production` 这样的值到处都会撞上。
fn hides(name: &str) -> bool {
    let header = name.strip_prefix("header.").and_then(|rest| rest.rsplit_once('.'));
    header.is_none_or(|(header, _)| redact::is_secret(header))
}

fn apply(slots: &mut Slots, changes: Vec<(String, Option<Secret>)>) {
    for (name, secret) in changes {
        match secret {
            Some(secret) => slots.insert(name, secret),
            None => slots.remove(&name),
        };
    }
}

fn values(secret: &Secret) -> impl Iterator<Item = &str> {
    let (first, second) = match secret {
        Secret::ApiKey(key) => (key.as_str(), None),
        Secret::OAuth(t) => (t.access.as_str(), Some(t.refresh.as_str())),
    };
    std::iter::once(first).chain(second)
}

/// 配置里引用了保存的密钥，说明不是第一次用。配置读不出来时，配置模块自己会报。
fn has_references(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("config.toml")).is_ok_and(|text| text.contains("\"secret:"))
}

fn lost(notices: &Notices, why: &str) {
    notices.raise(
        "error",
        "secrets",
        format!("保存的密钥用不了（{why}）。换过 Windows 账户或电脑时会这样。渠道和设置都在，请重新填写各账号的密钥，客户端的密钥也要重新生成。以前日志里的密钥指纹和以后的对不上。"),
        "Saved keys cannot be used, which happens after changing the Windows account or PC. Channels and settings are intact; please enter the account keys again and create new client keys. Key fingerprints in earlier logs cannot be compared with new ones.",
    );
}

pub(crate) fn hex(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    data.iter().flat_map(|b| [DIGITS[usize::from(b >> 4)] as char, DIGITS[usize::from(b & 15)] as char]).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| (c as char).to_digit(16);
    if !s.len().is_multiple_of(2) {
        return None;
    }
    s.as_bytes().chunks(2).map(|p| Some((digit(p[0])? * 16 + digit(p[1])?) as u8)).collect()
}

fn dpapi(data: &[u8], seal: bool) -> Result<Vec<u8>, String> {
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr().cast_mut() };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `input` borrows `data` for the call only; DPAPI does not write through it.
    let done = unsafe {
        if seal {
            CryptProtectData(&input, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        }
    };
    if done == 0 {
        return Err(format!("DPAPI 失败：{}", io::Error::last_os_error()));
    }
    // SAFETY: on success DPAPI returns a LocalAlloc'd buffer of cbData bytes that we own.
    unsafe {
        let copy = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(copy)
    }
}

/// v0.1 把每个密钥单独加密成十六进制。
pub(crate) fn open_v1(sealed: &str) -> Result<String, String> {
    let data = unhex(sealed).ok_or("密文格式错误")?;
    String::from_utf8(dpapi(&data, false)?).map_err(|_| "密钥不是有效文本".to_string())
}
