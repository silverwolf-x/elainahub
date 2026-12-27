//! 给用户看的横幅，和推给界面的实时事件。窗口程序没有控制台，出错只能从这里让人看见。
use std::collections::BTreeMap;
use std::panic::PanicHookInfo;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{Notify, mpsc};

use crate::now_ms;
use crate::types::Fault;

/// 每个界面连接最多积压多少条。满了就断开，界面会重连并重拉状态。
const BACKLOG: usize = 256;
/// 告诉页面口令作废了，直接显示登录，不当成断线。
const REVOKED: &[u8] = b"event: revoked\ndata: {}\n\n";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Banner {
    /// 同一件事只有一条，再次发生时更新。
    pub code: String,
    /// info、warn、error。
    pub level: &'static str,
    pub message_zh: String,
    pub message_en: String,
    pub time_ms: i64,
}

/// 一个渠道用不了，或没检测完。
pub(crate) struct Trouble {
    pub(crate) name: String,
    pub(crate) level: &'static str,
    pub(crate) cause: Fault,
    pub(crate) why: String,
    /// 已经有接口和模型。
    pub(crate) usable: bool,
    /// 会自动再试。
    pub(crate) again: bool,
}

/// 渠道的问题是谁发现的。各写各的，互不覆盖。
#[derive(Clone, Copy)]
pub(crate) enum Finder {
    Check,
    Warm,
}

#[derive(Default)]
pub struct Notices {
    banners: Mutex<BTreeMap<String, Banner>>,
    /// 下标是 `Finder`，键是渠道编号。
    troubles: Mutex<[BTreeMap<u32, Trouble>; 2]>,
}

impl Notices {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Banner>> {
        self.banners.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn raise(&self, level: &'static str, code: &str, zh: impl Into<String>, en: impl Into<String>) {
        let banner =
            Banner { code: code.to_owned(), level, message_zh: zh.into(), message_en: en.into(), time_ms: now_ms() };
        self.lock().insert(banner.code.clone(), banner);
    }

    pub fn clear(&self, code: &str) {
        self.lock().remove(code);
    }

    /// 换掉 `finder` 上次说的全部问题，每一类原因一条横幅。话没变的不动，用户关掉的就不会再冒出来。
    /// 时间 O(渠道数 · log 渠道数)。
    pub(crate) fn channels(&self, finder: Finder, found: BTreeMap<u32, Trouble>) {
        let mut all = self.troubles.lock().unwrap_or_else(PoisonError::into_inner);
        all[finder as usize] = found;
        // 同一个渠道两边都说了，算一次。
        let mut causes: BTreeMap<&Fault, BTreeMap<u32, &Trouble>> = BTreeMap::new();
        for (id, trouble) in all.iter().flatten() {
            causes.entry(&trouble.cause).or_default().entry(*id).or_insert(trouble);
        }
        let mut now = BTreeMap::new();
        for (cause, group) in causes {
            let code = match cause {
                Fault::Key => "channels.key".to_owned(),
                Fault::Address => "channels.address".to_owned(),
                Fault::Proxy(proxy) => format!("channels.proxy.{proxy}"),
                Fault::Unreachable => "channels.unreachable".to_owned(),
                Fault::List => "channels.list".to_owned(),
                Fault::Internal => "channels.internal".to_owned(),
            };
            let group: Vec<&Trouble> = group.into_values().collect();
            let level = if group.iter().any(|t| t.level == "warn") { "warn" } else { "info" };
            now.insert(code, (level, tell(cause, &group)));
        }
        let mut banners = self.lock();
        banners.retain(|code, _| !code.starts_with("channels.") || now.contains_key(code));
        for (code, (level, (message_zh, message_en))) in now {
            if banners.get(&code).is_none_or(|old| old.message_zh != message_zh || old.level != level) {
                banners.insert(code.clone(), Banner { code, level, message_zh, message_en, time_ms: now_ms() });
            }
        }
    }

    /// 删掉说的事已经不存在的横幅。
    pub(crate) fn retain(&self, keep: impl Fn(&str) -> bool) {
        self.lock().retain(|code, _| keep(code));
    }

    /// 最严重的在前。
    pub fn list(&self) -> Vec<Banner> {
        let mut all: Vec<Banner> = self.lock().values().cloned().collect();
        all.sort_by_key(|b| match b.level {
            "error" => 0,
            "warn" => 1,
            _ => 2,
        });
        all
    }
}

/// 一条横幅里最多点名几个渠道，最多列几种说明。
const NAMED: usize = 8;
const REASONS: usize = 4;

/// 同一类原因的渠道合起来怎么说：中文，英文。
fn tell(cause: &Fault, all: &[&Trouble]) -> (String, String) {
    let names = |group: &[&Trouble]| {
        let zh: String = group.iter().take(NAMED).map(|t| format!("「{}」", t.name)).collect();
        let en: Vec<String> = group.iter().take(NAMED).map(|t| format!("\"{}\"", t.name)).collect();
        let en = en.join(", ");
        match group.len().saturating_sub(NAMED) {
            0 => (zh, en),
            more => (format!("{zh}等 {} 个", group.len()), format!("{en} and {more} more")),
        }
    };
    let mut reasons: BTreeMap<&str, Vec<&Trouble>> = BTreeMap::new();
    for trouble in all {
        reasons.entry(&trouble.why).or_default().push(trouble);
    }
    let (state, state_en) = match cause {
        Fault::Proxy(_) | Fault::Unreachable => {
            ("检测没成功，暂时不能用", "could not be checked and cannot be used yet")
        }
        _ if all.iter().all(|t| t.usable) => ("没检测完，但已经能用", "only partly checked but already usable"),
        _ if all.iter().any(|t| t.usable) => ("没检测完", "not fully checked"),
        _ => ("检测没成功，暂时不能用", "could not be checked and cannot be used yet"),
    };
    // 几种原因后面跟着同一句解释时，解释只写一遍。
    let tail = reasons.keys().next().and_then(|why| why.rsplit_once('。')).map(|(_, tail)| tail);
    let ending = tail.map(|tail| format!("。{tail}"));
    let shared = ending.as_deref().filter(|end| reasons.len() > 1 && reasons.keys().all(|why| why.ends_with(end)));
    let (why, why_en) = if let [(why, _)] = reasons.iter().collect::<Vec<_>>()[..] {
        ((*why).to_owned(), (*why).to_owned())
    } else {
        let each = reasons.iter().take(REASONS).map(|(why, group)| {
            let (zh, en) = names(group);
            let why = shared.and_then(|end| why.strip_suffix(end)).unwrap_or(why);
            (format!("{zh}{why}"), format!("{en} {why}"))
        });
        let (mut zh, mut en): (Vec<String>, Vec<String>) = each.unzip();
        if reasons.len() > REASONS {
            zh.push("其余的原因在各自的渠道页上".to_owned());
            en.push("see each channel's page for the rest".to_owned());
        }
        let (mut zh, mut en) = (zh.join("；"), en.join("; "));
        if let (Some(end), Some(tail)) = (shared, tail) {
            zh.push_str(end);
            en = format!("{en}. {tail}");
        }
        (zh, en)
    };
    let (next, next_en) = if all.iter().all(|t| t.again) {
        ("会自动再试", "This will be retried automatically.")
    } else if all.iter().any(|t| t.again) {
        (
            "有的会自动再试，其余的修好后请点「重新检测」",
            "Some will be retried; for the rest, fix it and click \"Check again\".",
        )
    } else {
        ("不会自动再试，修好后请点「重新检测」", "This will not be retried. Fix it, then click \"Check again\".")
    };
    let (zh, en) = names(all);
    (format!("渠道{zh}{state}：{why}。{next}。"), format!("Channel {en} {state_en}: {why_en}. {next_en}"))
}

/// 恐慌钩子全进程只有一个，它要报到哪里去。
static PANICS: Mutex<Weak<Notices>> = Mutex::new(Weak::new());

pub(crate) fn take_panics(notices: &Arc<Notices>) {
    *PANICS.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(notices);
}

/// 后台任务恐慌后进程还在跑，用横幅说出来，不占住出错的线程。
/// 只有写死的原因才显示：拼出来的可能带着请求内容或密钥。
pub fn report_panic(info: &PanicHookInfo<'_>) {
    let notices = PANICS.lock().unwrap_or_else(PoisonError::into_inner).upgrade();
    let Some(notices) = notices else { return };
    let mut at = info.location().map_or_else(|| "?".to_owned(), |l| format!("{}:{}", l.file(), l.line()));
    let code = format!("panic.{at}");
    if let Some(why) = info.payload().downcast_ref::<&'static str>() {
        at = format!("{at}，{why}");
    }
    notices.raise(
        "error",
        &code,
        format!("程序内部出错（{at}），正在做的那件事没有完成，软件还在运行。反复出现时请重启软件。"),
        format!(
            "Internal error ({at}). One task was not finished; the app is still running. Restart it if this repeats."
        ),
    );
}

/// 打开着的 `GET /api/live` 连接。
#[derive(Default)]
pub(crate) struct Live {
    /// 前一项是“用手机口令连上的”。
    all: Mutex<Vec<(bool, mpsc::Sender<Bytes>)>>,
    opened: Notify,
}

impl Live {
    fn lock(&self) -> MutexGuard<'_, Vec<(bool, mpsc::Sender<Bytes>)>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `first` 是连上后马上收到的内容。`phone` 是用的手机口令，电脑上的页面是 None。
    /// `known` 在锁里再认一次口令：认完身份到订上之间口令可能刚被作废，那样的连接收完就结束。
    pub(crate) fn subscribe(
        &self,
        first: Bytes,
        phone: Option<&str>,
        known: impl FnOnce(&str) -> bool,
    ) -> mpsc::Receiver<Bytes> {
        let (tx, rx) = mpsc::channel(BACKLOG);
        // 刚建的通道是空的，一定放得下。
        let _ = tx.try_send(first);
        let mut all = self.lock();
        if phone.is_none_or(known) {
            all.push((phone.is_some(), tx));
            self.opened.notify_one();
        } else {
            let _ = tx.try_send(Bytes::from_static(REVOKED));
        }
        rx
    }

    /// 等到有人连上来。
    pub(crate) async fn opened(&self) {
        self.opened.notified().await;
    }

    pub(crate) fn watched(&self) -> bool {
        let mut all = self.lock();
        all.retain(|(_, tx)| !tx.is_closed());
        !all.is_empty()
    }

    pub(crate) fn send(&self, frame: Bytes) {
        self.lock().retain(|(_, tx)| tx.try_send(frame.clone()).is_ok());
    }

    /// 手机口令换了或作废了：用它开的连接马上结束。
    pub(crate) fn revoke_phones(&self) {
        self.lock().retain(|(phone, tx)| {
            // 积压满了放不下也照样关掉；页面重连时得到 403，一样回到登录。
            if *phone {
                let _ = tx.try_send(Bytes::from_static(REVOKED));
            }
            !*phone
        });
    }

    /// 结束所有连接，退出时不用等它们。
    pub(crate) fn close(&self) {
        self.lock().clear();
    }
}

pub(crate) fn frame(event: &str, data: &Value) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}
