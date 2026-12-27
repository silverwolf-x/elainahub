//! 解开后的凭据。只在账号模块、鉴权和脱敏里出现。
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Range;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use aws_lc_rs::{hmac, rand};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;

use crate::types::Secret;

#[derive(Clone)]
enum Slot {
    Open(Secret),
    /// 解不开的密文。留着原样写回，换回原来的 Windows 账户还能用。
    Sealed(String),
}

type Slots = BTreeMap<String, Slot>;

pub struct Secrets {
    slots: RwLock<Slots>,
    /// 这次运行里见过的全部明文。换掉或删掉的也留着：用旧密钥发出的请求可能还没写日志。
    seen: RwLock<BTreeSet<String>>,
    fingerprint: hmac::Key,
}

/// `Secrets::save_point` 的结果。
pub struct SavePoint(Slots);

impl Secrets {
    pub fn new() -> Result<Secrets, String> {
        let fingerprint = hmac::Key::generate(hmac::HMAC_SHA256, &rand::SystemRandom::new())
            .map_err(|_| "系统随机数不可用".to_string())?;
        Ok(Secrets { slots: RwLock::default(), seen: RwLock::default(), fingerprint })
    }

    fn read(&self) -> RwLockReadGuard<'_, Slots> {
        self.slots.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, Slots> {
        self.slots.write().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn remember(&self, secret: &Secret) {
        let mut seen = self.seen.write().unwrap_or_else(|e| e.into_inner());
        let values = match secret {
            Secret::ApiKey(key) => vec![key],
            Secret::OAuth(t) => vec![&t.access, &t.refresh],
        };
        for value in values {
            if !value.is_empty() && !seen.contains(value) {
                seen.insert(value.clone());
            }
        }
    }

    /// `reference` 是配置里的 `secret:名字` 或 `env:变量`。
    pub fn resolve(&self, reference: &str) -> Option<Secret> {
        match reference.split_once(':')? {
            ("secret", name) => self.get(name),
            ("env", name) => std::env::var(name).ok().map(Secret::ApiKey).inspect(|s| self.remember(s)),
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
        self.remember(&secret);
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
            Ok(key) => {
                let secret = Secret::ApiKey(key);
                self.remember(&secret);
                (Slot::Open(secret), Ok(()))
            }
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

    pub fn found_in(&self, text: &str) -> bool {
        self.seen.read().unwrap_or_else(|e| e.into_inner()).iter().any(|known| text.contains(known.as_str()))
    }

    /// 把见过的每个密钥换成 `[redacted]`。
    pub fn mask(&self, text: String) -> String {
        self.mask_with(text, &[])
    }

    /// 同上，另外再遮住 `more` 里的值。
    pub fn mask_with(&self, text: String, more: &[String]) -> String {
        let seen = self.seen.read().unwrap_or_else(|e| e.into_inner());
        mask(text, seen.iter().chain(more))
    }

    /// 能看出“是不是同一个”，看不出是谁。
    pub fn fingerprint(&self, value: &[u8]) -> u64 {
        let tag = hmac::sign(&self.fingerprint, value);
        tag.as_ref().iter().take(8).fold(0, |all, b| all << 8 | u64::from(*b))
    }
}

/// KMP：找出全部命中，包括自己和自己重叠的。
fn each_match(text: &[u8], word: &[u8], mut hit: impl FnMut(Range<usize>)) {
    if word.is_empty() || word.len() > text.len() {
        return;
    }
    // `back[i]`：word 的前 i + 1 个字节里，最长的既是前缀又是后缀的长度。
    let mut back = vec![0; word.len()];
    let mut len = 0;
    for i in 1..word.len() {
        while len > 0 && word[i] != word[len] {
            len = back[len - 1];
        }
        len += usize::from(word[i] == word[len]);
        back[i] = len;
    }
    let mut len = 0;
    for (at, byte) in text.iter().enumerate() {
        while len > 0 && *byte != word[len] {
            len = back[len - 1];
        }
        len += usize::from(*byte == word[len]);
        if len == word.len() {
            hit(at + 1 - len..at + 1);
            len = back[len - 1];
        }
    }
}

/// 先在原文上找出全部命中，合并重叠的，再一次换掉。逐个替换会漏：短的先换掉，长的就只剩半截认不出来。
/// 时间 O(密钥数 × 文字长 + 命中数 log 命中数)，内容再重复也一样。
fn mask<'a>(text: String, known: impl Iterator<Item = &'a String>) -> String {
    let mut hits: Vec<Range<usize>> = Vec::new();
    for value in known {
        each_match(text.as_bytes(), value.as_bytes(), |hit| match hits.last_mut() {
            Some(last) if last.end >= hit.start && last.start <= hit.start => last.end = last.end.max(hit.end),
            _ => hits.push(hit),
        });
    }
    if hits.is_empty() {
        return text;
    }
    hits.sort_by_key(|hit| hit.start);
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for hit in hits {
        if hit.start >= done {
            out.push_str(&text[done..hit.start]);
            if hit.start > done || done == 0 {
                out.push_str("[redacted]");
            }
        }
        done = done.max(hit.end);
    }
    out.push_str(&text[done..]);
    out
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
