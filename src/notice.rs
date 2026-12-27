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

    /// 这条横幅的中文，没有就是空。
    pub(crate) fn text(&self, code: &str) -> Option<String> {
        self.lock().get(code).map(|banner| banner.message_zh.clone())
    }

    /// 删掉说的事已经不存在的横幅。
    pub(crate) fn retain(&self, keep: impl Fn(&str) -> bool) {
        self.lock().retain(|code, _| keep(code));
    }

    /// 最严重的在前。
    pub fn list(&self) -> Vec<Banner> {
        let mut all: Vec<Banner> = self.lock().values().cloned().collect();
        // 几个渠道同一个原因，并成一条。时间 O(横幅数²)。
        let cause = |b: &Banner| {
            let tail = b.message_zh.split_once('」')?.1.to_owned();
            b.code.starts_with("discover.").then_some(tail)
        };
        let mut merged: Vec<Banner> = Vec::with_capacity(all.len());
        for next in all {
            let same = cause(&next).and_then(|tail| merged.iter_mut().find(|b| cause(b).as_ref() == Some(&tail)));
            let Some(first) = same else {
                merged.push(next);
                continue;
            };
            if let (Some((name, _)), Some((head, tail))) =
                (next.message_zh.split_once('」'), first.message_zh.split_once('」'))
            {
                let name = name.trim_start_matches("渠道");
                first.message_zh = format!("{head}」{name}」{tail}");
            }
            if let (Some(name), Some((head, tail))) =
                (next.message_en.split('"').nth(1), first.message_en.split_once("\" "))
            {
                first.message_en = format!("{head}\", \"{name}\" {tail}");
            }
        }
        let mut all = merged;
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
    all: Mutex<Vec<mpsc::Sender<Bytes>>>,
    opened: Notify,
}

impl Live {
    fn lock(&self) -> MutexGuard<'_, Vec<mpsc::Sender<Bytes>>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `first` 是连上后马上收到的内容。
    pub(crate) fn subscribe(&self, first: Bytes) -> mpsc::Receiver<Bytes> {
        let (tx, rx) = mpsc::channel(BACKLOG);
        // 刚建的通道是空的，一定放得下。
        let _ = tx.try_send(first);
        self.lock().push(tx);
        self.opened.notify_one();
        rx
    }

    /// 等到有人连上来。
    pub(crate) async fn opened(&self) {
        self.opened.notified().await;
    }

    pub(crate) fn watched(&self) -> bool {
        let mut all = self.lock();
        all.retain(|tx| !tx.is_closed());
        !all.is_empty()
    }

    pub(crate) fn send(&self, frame: Bytes) {
        self.lock().retain(|tx| tx.try_send(frame.clone()).is_ok());
    }

    /// 结束所有连接，退出时不用等它们。
    pub(crate) fn close(&self) {
        self.lock().clear();
    }
}

pub(crate) fn frame(event: &str, data: &Value) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}
