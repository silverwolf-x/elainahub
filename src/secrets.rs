//! 解开后的凭据，和存放它们的 `secrets.dat`。凭据只在账号模块、鉴权和脱敏里出现。
//!
//! 文件是 `{名字: Secret}` 的 JSON，整体用 DPAPI 加密，换电脑或 Windows 账户就解不开。
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard};

use aws_lc_rs::hmac;
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;

use crate::config::{disk, random_hex};
use crate::notice::Notices;
use crate::now_ms;
use crate::types::Secret;

/// 短于它的值不拿来做全文匹配，否则会把普通文字一起盖掉。
const MIN_KNOWN: usize = 8;
/// 换掉的旧值再记住多少个，上游可能还会回显它们。
const RETIRED: usize = 64;
/// 程序自己用的，不属于任何账号或客户端。
const HMAC_KEY: &str = "internal.hmac";

type Slots = BTreeMap<String, Secret>;

pub struct Secrets {
    /// `None` 表示只在内存里。
    path: Option<PathBuf>,
    notices: Arc<Notices>,
    slots: RwLock<Slots>,
    /// 用过的环境变量。它们的值也要脱敏。
    env: RwLock<BTreeMap<String, String>>,
    retired: RwLock<VecDeque<String>>,
    /// 写文件期间持有，读的人不用等。
    writing: Mutex<()>,
    /// 文件读不出来又没能改名留存时，写入会盖掉它，所以一律拒绝。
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
        slots.insert(HMAC_KEY.into(), Secret::ApiKey(hex.clone()));
        Ok(Secrets {
            path,
            notices,
            slots: RwLock::new(slots),
            env: RwLock::default(),
            retired: RwLock::default(),
            writing: Mutex::default(),
            blocked,
            fingerprint: hmac::Key::new(hmac::HMAC_SHA256, hex.as_bytes()),
        })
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
                Loaded::Missing => (Slots::new(), true),
                Loaded::Damaged(why) => {
                    lost(&notices, &why);
                    (Slots::new(), true)
                }
                Loaded::Unreadable(e) => {
                    lost(&notices, &e.to_string());
                    (Slots::new(), true)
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
                            format!("secrets.dat could not be opened; the backup is in use. Original kept as {}.", kept.display()),
                        );
                        (slots, true)
                    }
                    _ => {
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

    /// `reference` 是配置里的 `secret:名字` 或 `env:变量`。
    pub fn resolve(&self, reference: &str) -> Option<Secret> {
        match reference.split_once(':')? {
            ("secret", name) => self.get(name),
            ("env", name) => {
                let value = std::env::var(name).ok().filter(|v| !v.is_empty())?;
                self.env.write().unwrap_or_else(PoisonError::into_inner).insert(name.to_owned(), value.clone());
                Some(Secret::ApiKey(value))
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
        let mut slots = self.slots.write().unwrap_or_else(PoisonError::into_inner);
        let mut retired = self.retired.write().unwrap_or_else(PoisonError::into_inner);
        let old: Vec<String> = slots.values().flat_map(values).map(str::to_owned).collect();
        for value in old {
            if value.len() >= MIN_KNOWN && !next.values().flat_map(values).any(|v| v == value) {
                retired.push_back(value);
            }
        }
        let extra = retired.len().saturating_sub(RETIRED);
        retired.drain(..extra);
        *slots = next;
    }

    /// 删掉没人引用的，返回删了几个。
    pub(crate) fn retain(&self, used: impl Fn(&str) -> bool) -> io::Result<usize> {
        let gone: Vec<(String, Option<Secret>)> = read(&self.slots)
            .keys()
            .filter(|name| *name != HMAC_KEY && !used(name))
            .map(|name| (name.clone(), None))
            .collect();
        let count = gone.len();
        if count > 0 {
            self.put_many(gone)?;
        }
        Ok(count)
    }

    fn any(&self, mut hit: impl FnMut(&str) -> bool) -> bool {
        let mut known = |v: &str| v.len() >= MIN_KNOWN && hit(v);
        read(&self.slots).values().flat_map(values).any(&mut known)
            || read(&self.env).values().any(|v| known(v))
            || read(&self.retired).iter().any(|v| known(v))
    }

    pub fn found_in(&self, text: &str) -> bool {
        self.any(|known| text.contains(known))
    }

    /// 把已知的每个密钥换成 `[redacted]`。
    pub fn mask(&self, mut text: String) -> String {
        self.any(|known| {
            if text.contains(known) {
                text = text.replace(known, "[redacted]");
            }
            false
        });
        text
    }

    /// 能看出“是不是同一个”，看不出是谁。重启后不变。
    pub fn fingerprint(&self, value: &[u8]) -> u64 {
        let tag = hmac::sign(&self.fingerprint, value);
        tag.as_ref().iter().take(8).fold(0, |all, b| all << 8 | u64::from(*b))
    }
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

fn lost(notices: &Notices, why: &str) {
    notices.raise(
        "error",
        "secrets",
        format!("保存的密钥解不开（{why}）。换过 Windows 账户或电脑时会这样。渠道和设置都在，请重新填写各账号的密钥。"),
        "Saved keys cannot be decrypted, which happens after changing the Windows account or PC. Channels and settings are intact; please enter the keys again.",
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
    let result = unsafe {
        if seal {
            CryptProtectData(&input, PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        }
    };
    result.map_err(|e| format!("DPAPI 失败：{e}"))?;
    // SAFETY: on success DPAPI returns a LocalAlloc'd buffer of cbData bytes that we own.
    unsafe {
        let copy = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(out.pbData.cast())));
        Ok(copy)
    }
}


/// v0.1 把每个密钥单独加密成十六进制。
pub(crate) fn open_v1(sealed: &str) -> Result<String, String> {
    let data = unhex(sealed).ok_or("密文格式错误")?;
    String::from_utf8(dpapi(&data, false)?).map_err(|_| "密钥不是有效文本".to_string())
}
