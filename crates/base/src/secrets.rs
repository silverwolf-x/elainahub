//! 解开后的凭据，和存放它们的 `secrets.dat`。凭据只在账号模块、鉴权和脱敏里出现。
//!
//! 文件是 `{名字: Secret}` 的 JSON，整体用 DPAPI 加密，换电脑或 Windows 账户就解不开。
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard};

use graviola::hashing::Sha256;
use graviola::hashing::hmac::Hmac;
use serde::Deserialize;
use serde_json::Value;

use crate::config::{disk, random_hex};
use crate::notice::Notices;
use crate::now_ms;
use crate::said::Said;
use crate::store::mask::Known;
use crate::store::redact;
use crate::types::{Finding, Secret, StorageConfig};

/// 指纹的派生域，别的派生输入都不以它开头。
const FINGERPRINT_DOMAIN: &[u8] = b"elainahub.fingerprint.v1\0";

/// 程序自己用的，不属于任何账号或客户端。
const INTERNAL: &str = "internal.";
const HMAC_KEY: &str = "internal.hmac";
/// 手机打开管理页用的长期口令。用户在界面上点了才有。
pub const PHONE: &str = "internal.phone";

type Slots = BTreeMap<String, Secret>;

/// 见过的密钥超过这么多，才丢掉换下来超过保留期的。保留期内的一个也不丢，哪怕超过这个数。
const MAX_SEEN: usize = 256;
/// 还在用的密钥记这个时间，永远不过期。
const IN_USE: i64 = i64::MAX;
const DAY_MS: i64 = 86_400_000;

#[derive(Default)]
struct Seen {
    since: BTreeMap<String, i64>,
    /// `since` 里的全部密钥，做好了查找用的索引。
    known: Known,
}

pub struct Secrets {
    /// `None` 表示只在内存里。
    path: Option<PathBuf>,
    notices: Arc<Notices>,
    slots: RwLock<Slots>,
    /// 这次运行里见过的明文和它换下来的时间。换掉或删掉的留到日志过期：用旧密钥发出的请求可能还没写日志。
    seen: RwLock<Seen>,
    /// 换下来的密钥留多久，毫秒。
    keep_ms: AtomicI64,
    /// 写文件期间持有，读的人不用等。
    writing: Mutex<()>,
    /// 文件或它的备份读不出来、又没能改名留存时，写入会盖掉它，所以一律拒绝。
    blocked: Option<Said>,
    /// 已经吃进密钥，每次克隆一份接着算。
    fingerprint: Hmac<Sha256>,
}

enum Loaded {
    Missing,
    Good(Slots),
    Damaged(Said),
    Unreadable(io::Error),
}

fn load(path: &Path) -> Loaded {
    let sealed = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == ErrorKind::NotFound => return Loaded::Missing,
        Err(e) => return Loaded::Unreadable(e),
    };
    let slots = dpapi(&sealed, false)
        .and_then(|plain| serde_json::from_slice(&plain).map_err(|_| Said::new("config.secrets_cut")));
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
    pub fn new() -> Result<Secrets, Said> {
        Secrets::with(None, Arc::default(), Slots::new(), None)
    }

    fn with(
        path: Option<PathBuf>,
        notices: Arc<Notices>,
        mut slots: Slots,
        blocked: Option<Said>,
    ) -> Result<Secrets, Said> {
        let hex = match slots.get(HMAC_KEY) {
            Some(Secret::ApiKey(hex)) => hex.clone(),
            _ => random_hex(32)?,
        };
        let fingerprint = Hmac::new(hex.as_bytes());
        slots.insert(HMAC_KEY.into(), Secret::ApiKey(hex));
        let secrets = Secrets {
            path,
            notices,
            slots: RwLock::default(),
            seen: RwLock::default(),
            keep_ms: AtomicI64::new(i64::from(StorageConfig::default().detail_days) * DAY_MS),
            writing: Mutex::default(),
            blocked,
            fingerprint,
        };
        secrets.adopt(slots);
        Ok(secrets)
    }

    /// 打开数据目录里的 `secrets.dat`。坏了就用备份，都不行就从空的开始，原因写进横幅，不会失败。
    pub fn open(dir: &Path, notices: Arc<Notices>) -> Result<Secrets, Said> {
        let path = dir.join("secrets.dat");
        let mut blocked = None;
        let (slots, stale) = match load(&path) {
            Loaded::Good(slots) => {
                let stale = !slots.contains_key(HMAC_KEY) || !spare(&path).exists();
                (slots, stale)
            }
            Loaded::Missing => match load(&spare(&path)) {
                Loaded::Good(slots) => {
                    notices.raise("warn", "secrets", Said::new("notice.secrets_restored"));
                    (slots, true)
                }
                Loaded::Missing => {
                    if has_references(dir) {
                        lost(&notices, Said::new("config.secrets_gone"));
                    }
                    (Slots::new(), true)
                }
                Loaded::Damaged(why) => {
                    lost(&notices, why);
                    (Slots::new(), true)
                }
                Loaded::Unreadable(e) => {
                    blocked = Some(Said::new("config.secrets_spare_unread").with("detail", e.to_string()));
                    (Slots::new(), false)
                }
            },
            Loaded::Damaged(why) => {
                let kept = path.with_extension(format!("{}.bad", now_ms()));
                if let Err(e) = disk::rename(&path, &kept) {
                    blocked = Some(Said::new("config.secrets_kept_failed").with("detail", e.to_string()));
                }
                match load(&spare(&path)) {
                    Loaded::Good(slots) => {
                        notices.raise(
                            "warn",
                            "secrets",
                            Said::new("notice.secrets_backup")
                                .with("path", kept.display().to_string())
                                .with("detail", why),
                        );
                        (slots, true)
                    }
                    // 可能只是暂时被别的程序占着。现在写入会盖掉唯一的一份。
                    Loaded::Unreadable(e) => {
                        let say = Said::new("config.secrets_both_unread").with("why", why);
                        blocked = Some(say.with("detail", e.to_string()));
                        (Slots::new(), false)
                    }
                    Loaded::Missing | Loaded::Damaged(_) => {
                        lost(&notices, why);
                        (Slots::new(), true)
                    }
                }
            }
            Loaded::Unreadable(e) => {
                blocked = Some(Said::new("config.secrets_unread").with("detail", e.to_string()));
                match load(&spare(&path)) {
                    Loaded::Good(slots) => (slots, false),
                    _ => (Slots::new(), false),
                }
            }
        };
        if let Some(why) = &blocked {
            let say = Said::new("notice.secrets_blocked").with("detail", why.clone());
            notices.raise("error", "secrets_blocked", say);
        }
        let secrets = Secrets::with(Some(path), notices, slots, blocked)?;
        if stale && let Err(e) = secrets.put_many(Vec::new()) {
            let say = Said::new("notice.secrets_unwritten").with("detail", e);
            secrets.notices.raise("error", "secrets_write", say);
        }
        Ok(secrets)
    }

    /// 横幅。日志线程没有别的路把失败告诉用户。
    pub fn notices(&self) -> &Notices {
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
    pub fn put(&self, name: &str, secret: Secret) -> Result<(), Said> {
        self.put_many(vec![(name.to_owned(), Some(secret))])
    }

    /// 一次写入多个，`None` 是删除。要么全部生效，要么都不生效。
    pub fn put_many(&self, changes: Vec<(String, Option<Secret>)>) -> Result<(), Said> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut next = read(&self.slots).clone();
        apply(&mut next, changes);
        if let Some(path) = &self.path {
            if let Some(why) = &self.blocked {
                return Err(why.clone());
            }
            let sealed = dpapi(&serde_json::to_vec(&next).map_err(raw)?, true)?;
            disk::replace(path, &sealed).map_err(raw)?;
            match disk::replace(&spare(path), &sealed) {
                Ok(()) => self.notices.clear("secrets_spare"),
                Err(e) => self.notices.raise(
                    "warn",
                    "secrets_spare",
                    Said::new("notice.secrets_spare").with("detail", e.to_string()),
                ),
            }
            self.notices.clear("secrets_write");
        }
        self.adopt(next);
        Ok(())
    }

    /// 只放进内存。磁盘写不进去时用它撑到用户处理好。
    pub fn hold(&self, changes: Vec<(String, Option<Secret>)>) {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut next = read(&self.slots).clone();
        apply(&mut next, changes);
        self.adopt(next);
    }

    fn adopt(&self, next: Slots) {
        let mut slots = self.slots.write().unwrap_or_else(PoisonError::into_inner);
        {
            let now = now_ms();
            let mut seen = self.seen.write().unwrap_or_else(PoisonError::into_inner);
            for value in slots.values().flat_map(values) {
                if let Some(retired) = seen.since.get_mut(value) {
                    *retired = now;
                }
            }
            for value in next.iter().filter(|(name, _)| hides(name)).flat_map(|(_, secret)| values(secret)) {
                if !value.is_empty() {
                    seen.since.insert(value.to_owned(), IN_USE);
                }
            }
            if seen.since.len() > MAX_SEEN {
                let oldest = now.saturating_sub(self.keep_ms.load(Relaxed));
                seen.since.retain(|_, retired| *retired >= oldest);
            }
            seen.known = Known::new(seen.since.keys());
        }
        *slots = next;
    }

    /// 换下来的密钥至少留这么多天，不能短于日志的保留期。
    pub(crate) fn keep_for(&self, days: u32) {
        self.keep_ms.store(i64::from(days).saturating_mul(DAY_MS), Relaxed);
    }

    /// 从这一刻起，这个值不会再出现在日志、横幅和接口里。
    pub(crate) fn remember(&self, secret: &Secret) {
        for value in values(secret) {
            if !value.is_empty() && read(&self.seen).since.get(value) != Some(&IN_USE) {
                let mut seen = self.seen.write().unwrap_or_else(PoisonError::into_inner);
                if seen.since.insert(value.to_owned(), IN_USE).is_none() {
                    seen.known = Known::new(seen.since.keys());
                }
            }
        }
    }

    /// 账号和客户端的密钥名，不含程序自己用的。
    pub fn names(&self) -> Vec<String> {
        read(&self.slots).keys().filter(|name| !name.starts_with(INTERNAL)).cloned().collect()
    }

    /// 删掉没人引用的。
    pub fn retain(&self, used: impl Fn(&str) -> bool) -> Result<(), Said> {
        let gone: Vec<_> = self.names().into_iter().filter(|name| !used(name)).map(|name| (name, None)).collect();
        if gone.is_empty() { Ok(()) } else { self.put_many(gone) }
    }

    pub fn found_in(&self, text: &str) -> bool {
        read(&self.seen).known.appears(text)
    }

    /// 把见过的每个密钥换成 `[redacted]`。
    pub fn mask(&self, text: String) -> String {
        self.mask_with(text, &[])
    }

    /// 同上，另外再遮住 `more` 里的值。
    pub fn mask_with(&self, text: String, more: &[String]) -> String {
        read(&self.seen).known.mask(text, more)
    }

    /// 遮住一句话的参数，存下来之前用。
    pub fn mask_said(&self, said: Said, more: &[String]) -> Said {
        let mut value = Value::from(said);
        self.mask_all(&mut value, more);
        Said::deserialize(value).unwrap_or_else(raw)
    }

    fn mask_all(&self, value: &mut Value, more: &[String]) {
        match value {
            Value::String(text) => *text = self.mask_with(std::mem::take(text), more),
            Value::Array(all) => all.iter_mut().for_each(|v| self.mask_all(v, more)),
            Value::Object(all) => {
                all.iter_mut().filter(|(name, _)| *name != "verdict").for_each(|(_, v)| self.mask_all(v, more));
            }
            _ => {}
        }
    }

    /// 遮住管理接口的回答。只动文字值，不动字段名和 `ready` 这类固定的说法，界面还要认它们。
    pub fn mask_json(&self, value: &mut Value) {
        mask_fields(&read(&self.seen).known, "", value);
    }

    /// 检测器写的结论，入库前遮住里面的密钥。只留 `verdict` 不动，它是固定的几种。
    pub fn mask_finding(&self, finding: &Finding) -> Result<Finding, Said> {
        let mut value = serde_json::to_value(finding).map_err(raw)?;
        self.mask_all(&mut value, &[]);
        serde_json::from_value(value).map_err(raw)
    }

    /// 能看出“是不是同一个”，看不出是谁。重启后不变。指纹会写进请求记录，单独一个派生域，
    /// 免得客户端送来的值恰好等于别的用途的派生输入，从记录里读出那份密钥的开头。
    pub fn fingerprint(&self, value: &[u8]) -> u64 {
        let mut tag = self.fingerprint.clone();
        tag.update(FINGERPRINT_DOMAIN);
        tag.update(value);
        tag.finish().as_ref().iter().take(8).fold(0, |all, b| all << 8 | u64::from(*b))
    }

    /// 由本机密钥派生一个稳定的 32 字节值。同一个库、同样输入结果不变，换库就不同。
    /// 用于给适配后的请求生成按账号独立的标识，不取自被隐私规则删掉的客户端字段。
    pub fn derive(&self, value: &[u8]) -> [u8; 32] {
        let mut tag = self.fingerprint.clone();
        tag.update(value);
        let mut out = [0u8; 32];
        out.copy_from_slice(tag.finish().as_ref());
        out
    }
}

fn mask_fields(known: &Known, field: &str, value: &mut Value) {
    match value {
        Value::String(text) => known.mask_field(field, text),
        Value::Array(all) => all.iter_mut().for_each(|v| mask_fields(known, field, v)),
        Value::Object(all) => all.iter_mut().for_each(|(name, v)| mask_fields(known, name, v)),
        _ => {}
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

/// 系统或库的原话，不翻译。
pub fn raw(e: impl std::fmt::Display) -> Said {
    Said::new("error.detail").with("detail", e.to_string())
}

fn lost(notices: &Notices, why: Said) {
    notices.raise("error", "secrets", Said::new("notice.secrets_lost").with("detail", why));
}

pub fn hex(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    data.iter().flat_map(|b| [DIGITS[usize::from(b >> 4)] as char, DIGITS[usize::from(b & 15)] as char]).collect()
}

/// DPAPI 收发的一段内存，CRYPT_INTEGER_BLOB。
#[repr(C)]
struct Blob {
    size: u32,
    data: *mut u8,
}

const CRYPTPROTECT_UI_FORBIDDEN: u32 = 1;

#[link(name = "crypt32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CryptProtectData(
        input: *const Blob, about: *const u16, entropy: *const Blob, reserved: *const c_void, prompt: *const c_void,
        flags: u32, output: *mut Blob,
    ) -> i32;
    fn CryptUnprotectData(
        input: *const Blob, about: *mut *mut u16, entropy: *const Blob, reserved: *const c_void, prompt: *const c_void,
        flags: u32, output: *mut Blob,
    ) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
}

fn dpapi(data: &[u8], seal: bool) -> Result<Vec<u8>, Said> {
    let input = Blob { size: data.len() as u32, data: data.as_ptr().cast_mut() };
    let mut out = Blob { size: 0, data: null_mut() };
    // SAFETY: `input` borrows `data` for the call only; DPAPI does not write through it.
    let done = unsafe {
        if seal {
            CryptProtectData(&input, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        }
    };
    if done == 0 {
        return Err(Said::new("config.dpapi").with("detail", io::Error::last_os_error().to_string()));
    }
    // SAFETY: on success DPAPI returns a LocalAlloc'd buffer of cbData bytes that we own.
    unsafe {
        let copy = std::slice::from_raw_parts(out.data, out.size as usize).to_vec();
        LocalFree(out.data.cast());
        Ok(copy)
    }
}
