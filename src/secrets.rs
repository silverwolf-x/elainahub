//! 解开后的凭据。只在账号模块、鉴权和脱敏里出现。
use std::collections::BTreeMap;
use std::io;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use aws_lc_rs::{hmac, rand};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;

use crate::types::Secret;

/// 短于它的值不拿来做全文匹配，否则会把普通文字一起盖掉。
const MIN_KNOWN: usize = 8;

#[derive(Clone)]
enum Slot {
    Open(Secret),
    /// 解不开的密文。留着原样写回，换回原来的 Windows 账户还能用。
    Sealed(String),
}

type Slots = BTreeMap<String, Slot>;

pub struct Secrets {
    slots: RwLock<Slots>,
    fingerprint: hmac::Key,
}

/// `Secrets::save_point` 的结果。
pub struct SavePoint(Slots);

impl Secrets {
    pub fn new() -> Result<Secrets, String> {
        let fingerprint = hmac::Key::generate(hmac::HMAC_SHA256, &rand::SystemRandom::new())
            .map_err(|_| "系统随机数不可用".to_string())?;
        Ok(Secrets { slots: RwLock::default(), fingerprint })
    }

    fn read(&self) -> RwLockReadGuard<'_, Slots> {
        self.slots.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, Slots> {
        self.slots.write().unwrap_or_else(|e| e.into_inner())
    }

    /// `reference` 是配置里的 `secret:名字` 或 `env:变量`。
    pub fn resolve(&self, reference: &str) -> Option<Secret> {
        match reference.split_once(':')? {
            ("secret", name) => self.get(name),
            ("env", name) => std::env::var(name).ok().map(Secret::ApiKey),
            _ => None,
        }
    }

    pub fn get(&self, name: &str) -> Option<Secret> {
        match self.read().get(name)? {
            Slot::Open(secret) => Some(secret.clone()),
            Slot::Sealed(_) => None,
        }
    }

    pub fn put(&self, name: &str, secret: Secret) -> io::Result<()> {
        self.write().insert(name.to_owned(), Slot::Open(secret));
        Ok(())
    }

    pub fn remove(&self, name: &str) {
        self.write().remove(name);
    }

    pub(crate) fn save_point(&self) -> SavePoint {
        SavePoint(self.read().clone())
    }

    pub(crate) fn roll_back(&self, to: SavePoint) {
        *self.write() = to.0;
    }

    /// 载入一段密文。解不开时返回原因，密文留着。
    pub(crate) fn load_sealed(&self, name: &str, sealed: String) -> Result<(), String> {
        let (slot, result) = match open(&sealed) {
            Ok(key) => (Slot::Open(Secret::ApiKey(key)), Ok(())),
            Err(e) => (Slot::Sealed(sealed), Err(e)),
        };
        self.write().insert(name.to_owned(), slot);
        result
    }

    pub(crate) fn sealed(&self, name: &str) -> Result<String, String> {
        match self.read().get(name) {
            None => Ok(String::new()),
            Some(Slot::Sealed(text)) => Ok(text.clone()),
            Some(Slot::Open(Secret::ApiKey(key))) => seal(key),
            Some(Slot::Open(Secret::OAuth(_))) => Err("这个版本的配置文件存不下登录账号".into()),
        }
    }

    fn any(&self, mut hit: impl FnMut(&str) -> bool) -> bool {
        self.read().values().any(|slot| match slot {
            Slot::Open(Secret::ApiKey(key)) => key.len() >= MIN_KNOWN && hit(key),
            Slot::Open(Secret::OAuth(t)) => [&t.access, &t.refresh].iter().any(|s| s.len() >= MIN_KNOWN && hit(s)),
            Slot::Sealed(_) => false,
        })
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

    /// 能看出“是不是同一个”，看不出是谁。
    pub fn fingerprint(&self, value: &[u8]) -> u64 {
        let tag = hmac::sign(&self.fingerprint, value);
        tag.as_ref().iter().take(8).fold(0, |all, b| all << 8 | u64::from(*b))
    }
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

fn seal(plain: &str) -> Result<String, String> {
    Ok(hex(&dpapi(plain.as_bytes(), true)?))
}

fn open(sealed: &str) -> Result<String, String> {
    let data = unhex(sealed).ok_or("密文格式错误")?;
    String::from_utf8(dpapi(&data, false)?).map_err(|_| "密钥不是有效文本".to_string())
}
