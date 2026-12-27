//! 给用户看的横幅，和推给界面的实时事件。窗口程序没有控制台，出错只能从这里让人看见。
use std::collections::BTreeMap;
use std::panic::PanicHookInfo;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{Notify, mpsc};

use crate::now_ms;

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

#[derive(Default)]
pub struct Notices(Mutex<BTreeMap<String, Banner>>);

impl Notices {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Banner>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn raise(&self, level: &'static str, code: &str, zh: impl Into<String>, en: impl Into<String>) {
        let banner =
            Banner { code: code.to_owned(), level, message_zh: zh.into(), message_en: en.into(), time_ms: now_ms() };
        self.lock().insert(banner.code.clone(), banner);
    }

    pub fn clear(&self, code: &str) {
        self.lock().remove(code);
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
