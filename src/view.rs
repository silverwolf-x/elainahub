//! 托盘面板的样子。只管把 `Panel` 画出来，窗口在 shell.rs。布局参照 AxonHub 桌面端（Apache-2.0），颜色和网页相同。
use std::sync::{Arc, Mutex, PoisonError};

use elainahub::panel::{Attention, Panel, Recent};
use nsh_base::{ButtonElement, button};
use nsh_core::prelude::*;
use nsh_platform_windows::Root;
use tokio::sync::watch;

use crate::shell::{Action, post};

const BG: AdaptiveColor = AdaptiveColor::rgb(0xf2f1ee, 0x1c1a18);
const CARD: AdaptiveColor = AdaptiveColor::rgb(0xffffff, 0x2a2826);
const HOVER: AdaptiveColor = AdaptiveColor::rgb(0xece3dd, 0x322b27);
const LINE: AdaptiveColor = AdaptiveColor::rgb(0xd9d5d0, 0x423d39);
const TEXT: AdaptiveColor = AdaptiveColor::rgb(0x26231f, 0xece8e3);
const DIM: AdaptiveColor = AdaptiveColor::rgb(0x625d56, 0xaca59d);
const ACCENT: AdaptiveColor = AdaptiveColor::rgb(0xb45a2b, 0xd0753f);
const ON_ACCENT: AdaptiveColor = AdaptiveColor::rgb(0xffffff, 0x1c1a18);
const GOOD: AdaptiveColor = AdaptiveColor::rgb(0x0f7038, 0x4cc47c);
const BAD: AdaptiveColor = AdaptiveColor::rgb(0xb83227, 0xf08a7c);
const WARN: AdaptiveColor = AdaptiveColor::rgb(0x7a4f00, 0xf0c264);

type Feed = watch::Receiver<Option<Arc<Panel>>>;

/// 界面由框架自己创建，不能带参数，从这里取数据来源和窗口。
static SOURCE: Mutex<Option<(Feed, usize)>> = Mutex::new(None);

pub fn root(feed: Feed, window: usize) -> Root {
    *SOURCE.lock().unwrap_or_else(PoisonError::into_inner) = Some((feed, window));
    Root::of::<Tray>()
}

#[component]
pub fn Tray() -> impl IntoElement {
    let source = SOURCE.lock().unwrap_or_else(PoisonError::into_inner).take();
    let window = source.as_ref().map(|(_, window)| *window).unwrap_or_default();
    let shown: Signal<Option<Arc<Panel>>> = signal(None);
    if let Some((mut feed, _)) = source {
        spawn(async move {
            // 出错表示网关停了，窗口也正在关。
            while feed.changed().await.is_ok() {
                let next = feed.borrow_and_update().clone();
                shown.set(next);
            }
        });
    }
    view()
        .flex_1()
        .p(px(12.0))
        .gap(px(10.0))
        .bg(BG)
        .text_color(TEXT)
        .text_size(px(13.0))
        .child(dynamic(move || match shown.get() {
            Some(panel) => body(&panel, window).into_element(),
            None => view().flex_1().child(small("正在读取…")).into_element(),
        }))
        .child(footer(window))
}

fn small(content: impl Into<String>) -> Text {
    let content: String = content.into();
    text(content).text_size(px(12.0)).text_color(DIM)
}

fn card() -> View {
    view().p(px(12.0)).rounded(px(12.0)).border_1().border_color(LINE).bg(CARD)
}

fn body(panel: &Panel, window: usize) -> View {
    let mut all = view().flex_1().gap(px(10.0)).child(header(&panel.problem)).child(numbers(panel));
    if let Some(last) = panel.recent.first() {
        all = all.child(route(panel, last));
    }
    if !panel.attention.is_empty() {
        all = all.child(card().gap(px(6.0)).children(panel.attention.iter().map(attention)));
    }
    if panel.recent.is_empty() {
        let empty = view().flex_1().items_center().justify_center().gap(px(6.0));
        return all.child(empty.child(text("还没有请求")).child(small("把客户端接到网关，发一句话，这里就会出现。")));
    }
    all.child(view().children(panel.recent.iter().map(|one| recent(one, window))))
}

fn header(problem: &str) -> View {
    let (state, color) = if problem.is_empty() { ("运行中", GOOD) } else { ("有问题", BAD) };
    let title = view()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(text("elainahub").text_size(px(16.0)).font_weight(FontWeight::BOLD))
        .child(text(state).text_size(px(12.0)).text_color(color));
    let all = view().gap(px(4.0)).child(title);
    if problem.is_empty() { all } else { all.child(text(problem.to_owned()).text_color(BAD)) }
}

fn numbers(panel: &Panel) -> View {
    let one = |label: &'static str, value: String, under: String, color: AdaptiveColor| {
        view()
            .flex_1()
            .gap(px(2.0))
            .child(small(label))
            .child(text(value).text_size(px(17.0)).font_weight(FontWeight::BOLD).text_color(color))
            .child(small(under).text_size(px(11.0)))
    };
    let cached = panel.cached_permille.map(|p| format!("缓存 {}%", p / 10)).unwrap_or_default();
    let failed = if panel.errors > 0 { BAD } else { TEXT };
    // 今天还没有请求时没有花费可言，不写“未定价”。
    let today = if panel.requests == 0 { "—".into() } else { money(panel.cost) };
    let missing = if panel.unpriced > 0 { format!("{} 个没有价格", short(panel.unpriced)) } else { String::new() };
    card()
        .flex_row()
        .gap(px(8.0))
        .child(one("今日花费", today, missing, TEXT))
        .child(one("请求", short(panel.requests), String::new(), TEXT))
        .child(one("词元", short(panel.tokens), cached, TEXT))
        .child(one("失败", short(panel.errors), String::new(), failed))
}

/// 有请求在跑时写正在用的渠道，否则写最近一次的结果。
fn route(panel: &Panel, last: &Recent) -> View {
    let running = !panel.running.is_empty();
    let line = || view().flex_1().h(px(2.0)).bg(if running { ACCENT } else { LINE });
    let (from, channel) = if running {
        ("客户端".to_owned(), panel.running.join("、"))
    } else {
        (last.client.clone(), last.channel.clone())
    };
    let under = if running { "正在进行".to_owned() } else { format!("{} · {}", last.model, spent(last)) };
    card()
        .gap(px(8.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(text(from).truncate())
                .child(line())
                .child(small("网关"))
                .child(line())
                .child(text(channel).truncate()),
        )
        .child(small(under).truncate())
}

fn attention(one: &Attention) -> View {
    view()
        .flex_row()
        .gap(px(8.0))
        .child(text(one.account.clone()).flex_1().truncate())
        .child(text(one.why.clone()).text_color(WARN).truncate())
}

fn recent(one: &Recent, window: usize) -> ButtonElement {
    let id = one.id;
    let title = format!("{} → {}", one.client, one.channel);
    button()
        .on_press(move || post(window, Action::Open(Some(id))))
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(8.0))
        .hover(|s| s.bg(HOVER))
        .child(text(title).text_color(if one.ok { TEXT } else { BAD }).truncate())
        .child(
            view()
                .flex_row()
                .gap(px(8.0))
                .child(small(one.model.clone()).flex_1().truncate())
                .child(small(spent(one)).flex_none()),
        )
}

fn footer(window: usize) -> View {
    let one = |label: &'static str, primary: bool, action: Action| {
        button()
            .on_press(move || post(window, action))
            .px(px(14.0))
            .py(px(6.0))
            .rounded(px(8.0))
            .bg(if primary { ACCENT } else { BG })
            .hover(|s| s.opacity(0.85))
            .child(text(label).text_color(if primary { ON_ACCENT } else { TEXT }))
    };
    view().flex_row().justify_between().child(one("打开管理页", true, Action::Open(None))).child(one(
        "退出",
        false,
        Action::Quit,
    ))
}

fn spent(one: &Recent) -> String {
    let took = match one.duration_ms {
        0..100 => "<0.1".to_owned(),
        ms => format!("{:.1}", f64::from(ms) / 1000.0),
    };
    format!("{} · {took} 秒", money(one.cost))
}

/// 小额多留几位，免得都显示成 0。
fn money(usd: Option<f64>) -> String {
    match usd {
        None => "未定价".into(),
        Some(v) if v > 0.0 && v < 0.0001 => "<$0.0001".into(),
        Some(v) if v > 0.0 && v < 1.0 => format!("${v:.4}"),
        Some(v) => format!("${v:.2}"),
    }
}

fn short(n: u64) -> String {
    match n {
        0..=9_999 => n.to_string(),
        10_000..=999_999 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}m", n as f64 / 1e6),
    }
}
