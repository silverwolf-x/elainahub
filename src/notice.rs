//! 给用户看的横幅，和推给界面的实时事件。窗口程序没有控制台，出错只能从这里让人看见。
use std::collections::BTreeMap;
use std::panic::PanicHookInfo;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{Notify, mpsc};

use crate::now_ms;
use crate::said::Said;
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
    pub say: Said,
    pub time_ms: i64,
}

/// 一个渠道用不了，或没检测完。
pub(crate) struct Trouble {
    /// 渠道在配置里排第几，横幅照这个先后点名。
    pub(crate) at: usize,
    pub(crate) name: String,
    pub(crate) level: &'static str,
    pub(crate) cause: Fault,
    pub(crate) why: Said,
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

    pub fn raise(&self, level: &'static str, code: &str, say: impl Into<Said>) {
        let banner = Banner { code: code.to_owned(), level, say: say.into(), time_ms: now_ms() };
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
            let mut group: Vec<&Trouble> = group.into_values().collect();
            group.sort_by_key(|t| t.at);
            let level = if group.iter().any(|t| t.level == "warn") { "warn" } else { "info" };
            now.insert(code, (level, tell(cause, &group)));
        }
        let mut banners = self.lock();
        banners.retain(|code, _| !code.starts_with("channels.") || now.contains_key(code));
        for (code, (level, say)) in now {
            if banners.get(&code).is_none_or(|old| old.say != say || old.level != level) {
                banners.insert(code.clone(), Banner { code, level, say, time_ms: now_ms() });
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

/// 同一类原因的渠道合起来怎么说。
fn tell(cause: &Fault, all: &[&Trouble]) -> Said {
    let names = |group: &[&Trouble]| {
        let some: Vec<&str> = group.iter().take(NAMED).map(|t| t.name.as_str()).collect();
        if group.len() <= NAMED {
            return Value::from(some);
        }
        Said::new("notice.names_more").with("names", some).with("n", group.len()).into()
    };
    let mut reasons: Vec<(&Said, Vec<&Trouble>)> = Vec::new();
    for trouble in all {
        match reasons.iter_mut().find(|(why, _)| **why == trouble.why) {
            Some((_, group)) => group.push(trouble),
            None => reasons.push((&trouble.why, vec![trouble])),
        }
    }
    let key = match cause {
        Fault::Proxy(_) | Fault::Unreachable => "notice.channels_down",
        _ if all.iter().all(|t| t.usable) => "notice.channels_usable",
        _ if all.iter().any(|t| t.usable) => "notice.channels_partial",
        _ => "notice.channels_down",
    };
    let why = if let [(why, _)] = &reasons[..] {
        Value::from((*why).clone())
    } else {
        let each = reasons.iter().take(REASONS);
        let mut each: Vec<Said> = each
            .map(|(why, group)| Said::new("notice.channel_reason").with("names", names(group)).with("detail", (*why).clone()))
            .collect();
        if reasons.len() > REASONS {
            each.push(Said::new("notice.more_reasons"));
        }
        each.into()
    };
    let next = if all.iter().all(|t| t.again) {
        "notice.retry_all"
    } else if all.iter().any(|t| t.again) {
        "notice.retry_some"
    } else {
        "notice.retry_none"
    };
    Said::new(key).with("names", names(all)).with("why", why).with("next", Said::new(next))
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
    notices.raise("error", &code, Said::new("notice.panic").with("detail", at));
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
