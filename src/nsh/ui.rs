//! 四个主要界面：渠道列表、添加渠道、请求列表和详情、设置。颜色和 ../ui.html 相同。
use std::time::Duration;

use elainahub::types::{Availability, ChannelView, Discovery, Protocol, Quota, RequestView};
use nsh_base::{ButtonElement, button, dialog, input, switch};
use nsh_core::prelude::*;
use nsh_platform_windows::windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use nsh_platform_windows::windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api;

const BG: AdaptiveColor = AdaptiveColor::rgb(0xf2f1ee, 0x1c1a18);
const PANEL: AdaptiveColor = AdaptiveColor::rgb(0xf7f6f4, 0x232120);
const CARD: AdaptiveColor = AdaptiveColor::rgb(0xffffff, 0x2a2826);
const HEAD: AdaptiveColor = AdaptiveColor::rgb(0xe2deda, 0x34302d);
const HOVER: AdaptiveColor = AdaptiveColor::rgb(0xece3dd, 0x322b27);
const LINE: AdaptiveColor = AdaptiveColor::rgb(0xd9d5d0, 0x423d39);
const TEXT: AdaptiveColor = AdaptiveColor::rgb(0x26231f, 0xece8e3);
const DIM: AdaptiveColor = AdaptiveColor::rgb(0x6b665f, 0xa8a199);
const CHIP: AdaptiveColor = AdaptiveColor::rgb(0xe9e6e3, 0x3a3633);
const ACCENT: AdaptiveColor = AdaptiveColor::rgb(0xb45a2b, 0xd0753f);
const WHITE: AdaptiveColor = AdaptiveColor::rgb(0xffffff, 0xffffff);
const OK: AdaptiveColor = AdaptiveColor::rgb(0x15914a, 0x4cc47c);
const BAD: AdaptiveColor = AdaptiveColor::rgb(0xc0392b, 0xef7a6b);
const BAR: AdaptiveColor = AdaptiveColor::rgb(0xdfe0e4, 0x4a4743);
const WARN: AdaptiveColor = AdaptiveColor::rgb(0x8a5a00, 0xf0c264);
const WARN_BG: AdaptiveColor = AdaptiveColor::rgb(0xfbeecb, 0x44371a);

const REFRESH: Duration = Duration::from_secs(2);
/// 健康条的格数，和网关保留的最近结果一样多。
const HEALTH: usize = 13;
const MODELS_SHOWN: usize = 5;
const SETTINGS: &str = "/api/settings";

#[derive(Clone, PartialEq, Deserialize)]
struct State {
    version: String,
    listen: String,
    client_key: String,
    close_to_tray: bool,
    channels: Vec<ChannelView>,
}

#[derive(Deserialize)]
struct Requests {
    items: Vec<RequestView>,
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Channels,
    Requests,
    Setup,
}

/// 整个界面共用的状态。
#[derive(Clone, Copy)]
struct Ctx {
    /// 整个界面的所有者。任务挂在它下面，切换页面不会取消。
    app: Owner,
    state: Signal<Option<State>>,
    requests: Signal<Vec<RequestView>>,
    selected: Signal<Option<RequestView>>,
    page: Signal<Page>,
    adding: Signal<bool>,
    /// 上一次操作的结果。
    notice: Signal<String>,
    /// 读不到网关时的原因。
    offline: Signal<String>,
}

impl Ctx {
    fn setting<R>(self, read: impl Fn(&State) -> R) -> Option<R> {
        self.state.with(|s| s.as_ref().map(read))
    }

    fn spawn(self, task: impl Future<Output = ()> + 'static) {
        self.app.run(|| spawn(task));
    }
}

async fn run<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    blocking(work).await.map_err(|e| format!("后台任务失败：{e}"))?
}

fn refresh(ctx: Ctx) {
    let page = ctx.page.get_untracked();
    ctx.spawn(async move {
        let loaded = run(move || {
            let state: State = api::get("/api/state")?;
            let requests: Option<Requests> = match page {
                Page::Requests => Some(api::get("/api/requests?limit=100")?),
                _ => None,
            };
            Ok((state, requests))
        })
        .await;
        match loaded {
            Ok((state, requests)) => {
                ctx.state.set(Some(state));
                if let Some(requests) = requests {
                    ctx.requests.set(requests.items);
                }
                ctx.offline.set(String::new());
            }
            Err(e) => ctx.offline.set(format!("页面上的数据可能已过时。{e}")),
        }
    });
}

fn change(ctx: Ctx, path: impl Into<String>, body: Value, done: &'static str) {
    let path = path.into();
    ctx.spawn(async move {
        match run(move || api::call("PATCH", &path, Some(&body))).await {
            Ok(reply) if reply["restart_required"] == true => ctx.notice.set(format!("{done}，重启后生效")),
            Ok(_) => ctx.notice.set(done.into()),
            Err(e) => ctx.notice.set(e),
        }
        refresh(ctx);
    });
}

#[component]
pub fn App() -> impl IntoElement {
    let ctx = Ctx {
        app: Owner::current(),
        state: signal(None),
        requests: signal(Vec::new()),
        selected: signal(None),
        page: signal(Page::Channels),
        adding: signal(false),
        notice: signal(String::new()),
        offline: signal(String::new()),
    };
    refresh(ctx);
    set_interval(REFRESH, move || refresh(ctx));
    view()
        .flex_1()
        .flex_row()
        .bg(BG)
        .text_color(TEXT)
        .text_size(px(14.0))
        .child(navigation(ctx))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .p(px(16.0))
                .gap(px(12.0))
                .child(banner(ctx.offline))
                .child(banner(ctx.notice))
                .child(dynamic(move || match ctx.page.get() {
                    Page::Channels => channels(ctx).into_element(),
                    Page::Requests => requests(ctx).into_element(),
                    Page::Setup => setup(ctx).into_element(),
                })),
        )
        .child(when(ctx.adding, move || add_dialog(ctx)))
}

fn banner(message: Signal<String>) -> impl IntoElement {
    when(
        move || message.with(|m| !m.is_empty()),
        move || {
            view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(10.0))
                .bg(WARN_BG)
                .child(text(move || message.get()).text_color(WARN).flex_1())
                .child(action("关闭提示", false, move || message.set(String::new())))
        },
    )
}

fn navigation(ctx: Ctx) -> impl IntoElement {
    view()
        .w(px(128.0))
        .flex_none()
        .p(px(8.0))
        .gap(px(4.0))
        .border_r_1()
        .border_color(LINE)
        .child(text("elainahub").text_size(px(15.0)).font_weight(FontWeight::BOLD).p(px(10.0)))
        .child(page_link(ctx, Page::Channels, "渠道"))
        .child(page_link(ctx, Page::Requests, "请求"))
        .child(page_link(ctx, Page::Setup, "接入与设置"))
        .child(view().flex_1())
        .child(small(move || ctx.setting(|s| format!("版本 {}", s.version)).unwrap_or_default()).p(px(10.0)))
}

fn page_link(ctx: Ctx, page: Page, label: &'static str) -> impl IntoElement {
    button()
        .selected(move || ctx.page.get() == page)
        .px(px(10.0))
        .py(px(7.0))
        .rounded(px(8.0))
        .bg(move || if ctx.page.get() == page { HEAD } else { AdaptiveColor::TRANSPARENT })
        .hover(|s| s.bg(HOVER))
        .on_press(move || {
            ctx.page.set(page);
            refresh(ctx);
        })
        .child(text(label).text_color(move || if ctx.page.get() == page { TEXT } else { DIM }))
}

fn small(content: impl IntoReactive<SharedString>) -> Text {
    text(content).text_size(px(12.0)).text_color(DIM)
}

fn action(label: &'static str, primary: bool, run: impl Fn() + 'static) -> ButtonElement {
    button()
        .on_press(run)
        .flex_none()
        .px(px(12.0))
        .py(px(5.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if primary { ACCENT } else { LINE })
        .bg(if primary { ACCENT } else { CARD })
        .hover(|s| s.border_color(ACCENT))
        .active(|s| s.opacity(0.7))
        .disabled_style(|s| s.opacity(0.45))
        .child(text(label).text_color(if primary { WHITE } else { TEXT }))
}

fn field(value: Signal<String>, label: &'static str, placeholder: &'static str) -> Input {
    input()
        .value(move || value.get())
        .on_change(move |v: &str| value.set(v.to_owned()))
        .placeholder(placeholder)
        .placeholder_color(|| color(DIM))
        .label(label)
        .px(px(10.0))
        .py(px(6.0))
        .text_size(px(14.0))
        .text_color(TEXT)
        .bg(CARD)
        .border_1()
        .border_color(LINE)
        .rounded(px(8.0))
        .focus(|s| s.border_color(ACCENT))
}

fn toggle(label: &'static str, on: impl Fn() -> bool + 'static, set: impl Fn(bool) + 'static) -> impl IntoElement {
    switch()
        .checked(on)
        .on_change(move |&on: &bool| set(on))
        .accessibility_label(label)
        .track_class(
            "w-[46px] h-[26px] rounded-full p-[3px] bg-[#d8d4cf] dark:bg-[#55504b] checked:bg-[#b45a2b] dark:checked:bg-[#d0753f]",
        )
        .thumb_class("size-[20px] rounded-full bg-white checked:translate-x-[20px]")
}

fn column(width: f32) -> View {
    view().w(px(width)).flex_none().px(px(6.0))
}

fn heading(label: &'static str) -> Text {
    text(label).text_color(DIM).truncate()
}

fn channels(ctx: Ctx) -> impl IntoElement {
    let filter = signal(String::new());
    let shown = computed(move || -> Vec<ChannelView> {
        let wanted = filter.with(|f| f.trim().to_lowercase());
        ctx.setting(|s| s.channels.iter().filter(|c| c.name.to_lowercase().contains(&wanted)).cloned().collect())
            .unwrap_or_default()
    });
    view()
        .flex_1()
        .gap(px(12.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(field(filter, "按名称筛选渠道", "按名称筛选").flex_1())
                .child(action("添加渠道", true, move || ctx.adding.set(true))),
        )
        .child(
            view()
                .rounded(px(14.0))
                .border_1()
                .border_color(LINE)
                .bg(PANEL)
                .overflow_hidden()
                .child(
                    view()
                        .flex_row()
                        .bg(HEAD)
                        .px(px(10.0))
                        .py(px(12.0))
                        .child(column(150.0).child(heading("名称")))
                        .child(column(100.0).child(heading("服务商")))
                        .child(column(66.0).child(heading("状态")))
                        .child(column(160.0).child(heading("限额")))
                        .child(view().flex_1().px(px(6.0)).child(heading("支持的模型")))
                        .child(column(140.0).child(heading("端点")))
                        .child(column(132.0).child(heading("健康状态"))),
                )
                .child(each(shown, |c: &ChannelView| c.id, move |c, _| channel_row(ctx, c)))
                .child(when(
                    move || shown.with(Vec::is_empty),
                    || view().items_center().p(px(40.0)).child(text("没有可显示的渠道。").text_color(DIM)),
                )),
        )
}

fn channel_row(ctx: Ctx, c: ReadSignal<ChannelView>) -> impl IntoElement {
    let id = c.with_untracked(|c| c.id);
    let rest = move || c.with(|c| c.discovery.models.len().saturating_sub(MODELS_SHOWN));
    view()
        .flex_row()
        .items_center()
        .px(px(10.0))
        .py(px(11.0))
        .border_t_1()
        .border_color(LINE)
        .hover(|s| s.bg(HOVER))
        .child(
            column(150.0)
                .gap(px(4.0))
                .child(text(move || c.with(|c| c.name.clone())).text_size(px(15.0)).truncate())
                .child(when(
                    move || c.with(|c| c.cooldown_s > 0),
                    move || {
                        text(move || c.with(|c| format!("冷却 {} 秒：{}", c.cooldown_s, c.cooldown_reason)))
                            .text_size(px(12.0))
                            .text_color(WARN)
                    },
                )),
        )
        .child(
            column(100.0).child(
                view()
                    .self_start()
                    .px(px(10.0))
                    .py(px(3.0))
                    .rounded(px(13.0))
                    .bg(move || c.with(|c| vendor(&c.discovery.vendor).1))
                    .child(
                        text(move || c.with(|c| vendor(&c.discovery.vendor).0))
                            .text_size(px(13.0))
                            .text_color(move || c.with(|c| vendor(&c.discovery.vendor).2)),
                    ),
            ),
        )
        .child(column(66.0).child(toggle(
            "启用渠道",
            move || c.with(|c| c.enabled),
            move |on| change(ctx, format!("/api/channels/{id}"), json!({ "enabled": on }), "渠道状态已更新"),
        )))
        .child(
            column(160.0)
                .child(each(
                    move || c.with(|c| c.discovery.quota.clone()),
                    |q: &Quota| q.label.clone(),
                    |q, _| {
                        view()
                            .flex_row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(small(move || q.with(|q| q.label.clone())))
                            .child(text(move || q.with(|q| q.value.clone())).text_size(px(12.0)))
                    },
                ))
                .child(when(move || c.with(|c| c.discovery.quota.is_empty()), || small("N/A"))),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .px(px(6.0))
                .flex_row()
                .flex_wrap()
                .gap(px(5.0))
                .child(each(
                    move || c.with(|c| c.discovery.models.iter().take(MODELS_SHOWN).cloned().collect::<Vec<_>>()),
                    String::clone,
                    |m, _| chip(move || m.get()),
                ))
                .child(when(move || rest() > 0, move || chip(move || format!("+{}", rest())))),
        )
        .child(
            column(140.0)
                .flex_row()
                .gap(px(4.0))
                .child(Protocol::ALL.map(|p| endpoint_icon(p, c).into_element())),
        )
        .child(
            column(132.0)
                .flex_row()
                .gap(px(3.0))
                .label(move || c.with(|c| health_text(&c.recent)))
                .child(each(
                    move || c.with(|c| health_bars(&c.recent)),
                    |bar: &(usize, Option<bool>)| bar.0,
                    |bar, _| {
                        view().w(px(6.0)).h(px(32.0)).rounded(px(3.0)).bg(move || match bar.get().1 {
                            None => BAR,
                            Some(true) => OK,
                            Some(false) => BAD,
                        })
                    },
                )),
        )
}

fn chip(label: impl IntoReactive<SharedString>) -> impl IntoElement {
    view()
        .px(px(9.0))
        .py(px(2.0))
        .rounded(px(12.0))
        .bg(CHIP)
        .child(text(label).text_size(px(12.0)).truncate())
}

fn health_bars(recent: &[bool]) -> Vec<(usize, Option<bool>)> {
    let recent = &recent[recent.len().saturating_sub(HEALTH)..];
    let blank = HEALTH - recent.len();
    (0..HEALTH).map(|i| (i, i.checked_sub(blank).map(|i| recent[i]))).collect()
}

fn health_text(recent: &[bool]) -> String {
    match recent.len() {
        0 => "还没有请求".into(),
        n => format!("最近 {n} 次，成功 {} 次", recent.iter().filter(|ok| **ok).count()),
    }
}

/// 名称、底色、字色。
fn vendor(id: &str) -> (&'static str, AdaptiveColor, AdaptiveColor) {
    let both = |bg, fg| (AdaptiveColor::rgb(bg, bg), AdaptiveColor::rgb(fg, fg));
    let (name, (bg, fg)) = match id {
        "codex" => ("Codex", both(0x31736c, 0xffffff)),
        "openai" => ("OpenAI", both(0xdcfce7, 0x0f6b38)),
        "deepseek" => ("DeepSeek", both(0xdbe9fd, 0x1d44b8)),
        "anthropic" => ("Anthropic", both(0xfbe6d8, 0xa4481a)),
        "gemini" => ("Gemini", both(0xe6e3fb, 0x4b3bb5)),
        _ => ("其他", (CHIP, TEXT)),
    };
    (name, bg, fg)
}

fn protocol_name(p: Protocol) -> &'static str {
    match p {
        Protocol::Chat => "Chat",
        Protocol::Responses => "Responses",
        Protocol::Messages => "Messages",
        Protocol::Gemini => "Gemini",
    }
}

fn status_name(status: Availability) -> &'static str {
    match status {
        Availability::Yes => "可用",
        Availability::No => "不可用",
        Availability::Unknown => "未确定",
    }
}

fn endpoint_icon(p: Protocol, c: ReadSignal<ChannelView>) -> impl IntoElement {
    let status = move || {
        c.with(|c| c.discovery.endpoints.iter().find(|e| e.protocol == p).map_or(Availability::Unknown, |e| e.status))
    };
    let (letter, bg, fg) = match p {
        Protocol::Chat => ("C", 0xd3ecfb, 0x0b7fc4),
        Protocol::Responses => ("R", 0xe8defc, 0x6d28d9),
        Protocol::Messages => ("A", 0xfdebd0, 0xd46b00),
        Protocol::Gemini => ("G", 0xdbe7ff, 0x2f5fd0),
    };
    let (bg, fg) = (AdaptiveColor::rgb(bg, bg), AdaptiveColor::rgb(fg, fg));
    view()
        .size(px(28.0))
        .rounded(px(14.0))
        .items_center()
        .justify_center()
        .border_1()
        .border_color(LINE)
        .bg(move || if status() == Availability::Yes { bg } else { CHIP })
        .label(move || format!("{} {}", protocol_name(p), status_name(status())))
        .child(
            text(letter)
                .text_size(px(13.0))
                .font_weight(FontWeight::BOLD)
                .text_color(move || if status() == Availability::Yes { fg } else { DIM }),
        )
}

const REQUEST_COLUMNS: [(&str, f32); 11] = [
    ("时间", 76.0),
    ("渠道", 96.0),
    ("协议", 84.0),
    ("状态", 72.0),
    ("尝试", 44.0),
    ("输入", 60.0),
    ("缓存", 60.0),
    ("输出", 60.0),
    ("首字节 ms", 76.0),
    ("总耗时 ms", 76.0),
    ("网关 µs", 66.0),
];

fn request_cell(r: &RequestView, index: usize) -> String {
    match index {
        0 => local_time(r.time_ms),
        1 => r.channel.clone(),
        2 => protocol_name(r.protocol).into(),
        3 if r.status == 0 => "客户端断开".into(),
        3 => r.status.to_string(),
        4 => r.attempts.to_string(),
        5 => r.usage.input.to_string(),
        6 => r.usage.cache_read.to_string(),
        7 => r.usage.output.to_string(),
        8 => r.ttft_ms.to_string(),
        9 => r.duration_ms.to_string(),
        _ => r.gw_us.to_string(),
    }
}

fn requests(ctx: Ctx) -> impl IntoElement {
    let heads = REQUEST_COLUMNS.map(|(name, width)| column(width).child(heading(name)).into_element());
    view()
        .flex_1()
        .min_h(px(0.0))
        .gap(px(12.0))
        .child(text("请求").text_size(px(18.0)).font_weight(FontWeight::BOLD))
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .rounded(px(14.0))
                .border_1()
                .border_color(LINE)
                .bg(PANEL)
                .overflow_hidden()
                .child(
                    view()
                        .flex_row()
                        .bg(HEAD)
                        .py(px(8.0))
                        .child(heads)
                        .child(view().flex_1().px(px(6.0)).child(heading("模型"))),
                )
                .child(
                    list(move || ctx.requests.with(Vec::len), move |at| request_row(ctx, at))
                        .key_at(move |i| ctx.requests.with_untracked(|r| r.get(i).map(|r| r.id)))
                        .estimated_item_size(px(36.0))
                        .flex_1(),
                ),
        )
        .child(when(move || ctx.selected.with(Option::is_some), move || detail(ctx)))
}

fn request_row(ctx: Ctx, at: Position) -> impl IntoElement {
    let row = computed(move || ctx.requests.with(|r| r.get(at.index()).cloned()));
    let failed = move || row.with(|r| r.as_ref().is_some_and(|r| r.status == 0 || r.status >= 400));
    let cells = std::array::from_fn::<_, { REQUEST_COLUMNS.len() }, _>(|index| {
        let shown = move || row.with(|r| r.as_ref().map(|r| request_cell(r, index)).unwrap_or_default());
        column(REQUEST_COLUMNS[index].1)
            .child(text(shown).text_size(px(13.0)).truncate().text_color(move || match index {
                3 if failed() => BAD,
                3 => OK,
                _ => TEXT,
            }))
            .into_element()
    });
    button()
        .flex_row()
        .items_center()
        .h(px(36.0))
        .border_t_1()
        .border_color(LINE)
        .hover(|s| s.bg(HOVER))
        .on_press(move || ctx.selected.set(row.get_untracked()))
        .child(cells)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .px(px(6.0))
                .child(
                    text(move || row.with(|r| r.as_ref().map(|r| r.model.clone()).unwrap_or_default()))
                        .text_size(px(13.0))
                        .truncate(),
                ),
        )
}

fn detail(ctx: Ctx) -> impl IntoElement {
    let show = move |read: fn(&RequestView) -> String| {
        move || ctx.selected.with(|r| r.as_ref().map(read).unwrap_or_default())
    };
    let headers = move |title: &'static str, read: fn(&RequestView) -> &Vec<(String, String)>| {
        let rows = move || -> Vec<(usize, (String, String))> {
            ctx.selected.with(|r| r.as_ref().map(|r| read(r).iter().cloned().enumerate().collect()).unwrap_or_default())
        };
        view()
            .flex_1()
            .min_w(px(0.0))
            .gap(px(3.0))
            .child(heading(title))
            .child(each(
                rows,
                |row: &(usize, (String, String))| row.0,
                |row, _| text(move || row.with(|(_, (name, value))| format!("{name}: {value}"))).text_size(px(12.0)),
            ))
    };
    view()
        .h(px(250.0))
        .flex_none()
        .rounded(px(14.0))
        .border_1()
        .border_color(LINE)
        .bg(CARD)
        .p(px(14.0))
        .gap(px(8.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .child(text("请求详情").font_weight(FontWeight::BOLD).flex_1())
                .child(action("关闭详情", false, move || ctx.selected.set(None))),
        )
        .child(
            scroll()
                .flex_1()
                .child(text(show(|r| {
                    let model = if r.reported_model.is_empty() { "未读到" } else { &r.reported_model };
                    format!("请求模型 {}，响应模型 {model}，尝试 {} 次", r.model, r.attempts)
                })))
                .child(small(show(|r| {
                    let u = r.usage;
                    format!(
                        "输入 {}，缓存读取 {}，缓存写入 {}，输出 {}，其中推理 {}",
                        u.input, u.cache_read, u.cache_write, u.output, u.reasoning
                    )
                })))
                .child(text(show(|r| r.error.clone())).text_color(BAD))
                .child(
                    view()
                        .flex_row()
                        .gap(px(14.0))
                        .child(headers("请求头", |r| &r.req_headers))
                        .child(headers("响应头", |r| &r.res_headers)),
                ),
        )
}

fn setup(ctx: Ctx) -> impl IntoElement {
    let listen = signal(ctx.state.with_untracked(|s| s.as_ref().map(|s| s.listen.clone()).unwrap_or_default()));
    let revealed = signal(false);
    let row = |name: &'static str| {
        view().flex_row().items_center().gap(px(10.0)).child(text(name).w(px(90.0)).flex_none().text_color(DIM))
    };
    let key = move || {
        let key = ctx.setting(|s| s.client_key.clone()).unwrap_or_default();
        match key.get(..4).filter(|_| !revealed.get()) {
            Some(head) => format!("{head}••••••••"),
            None => key,
        }
    };
    view()
        .flex_1()
        .gap(px(12.0))
        .child(text("接入与设置").text_size(px(18.0)).font_weight(FontWeight::BOLD))
        .child(
            view()
                .rounded(px(14.0))
                .border_1()
                .border_color(LINE)
                .bg(PANEL)
                .p(px(16.0))
                .gap(px(12.0))
                .child(row("接口地址").child(text(move || {
                    ctx.setting(|s| format!("http://{}", s.listen.replacen("0.0.0.0", "127.0.0.1", 1))).unwrap_or_default()
                })))
                .child(
                    row("客户端密钥")
                        .child(text(key).flex_1())
                        .child(action("显示或隐藏", false, move || revealed.update(|r| *r = !*r))),
                )
                .child(
                    row("托盘")
                        .child(toggle(
                            "关闭窗口后留在托盘",
                            move || ctx.setting(|s| s.close_to_tray).unwrap_or_default(),
                            move |on| change(ctx, SETTINGS, json!({ "close_to_tray": on }), "设置已保存"),
                        ))
                        .child(text("关闭窗口后留在托盘，网关继续运行")),
                )
                .child(
                    row("监听地址")
                        .child(field(listen, "监听地址", "127.0.0.1:8417").w(px(220.0)))
                        .child(action("保存监听地址", false, move || {
                            let body = json!({ "listen": listen.with_untracked(|l| l.trim().to_owned()) });
                            change(ctx, SETTINGS, body, "监听地址已保存");
                        })),
                ),
        )
}

fn add_dialog(ctx: Ctx) -> impl IntoElement {
    let (address, key, name) = (signal(String::new()), signal(String::new()), signal(String::new()));
    let found: Signal<Option<Discovery>> = signal(None);
    let busy = signal(false);
    let problem = signal(String::new());
    let close = move || ctx.adding.set(false);
    let discover = move || {
        busy.set(true);
        found.set(None);
        problem.set(String::new());
        let body = json!({ "base_url": address.get_untracked().trim(), "key": key.get_untracked().trim() });
        ctx.spawn(async move {
            let result = run(move || {
                let reply = api::call("POST", "/api/discover", Some(&body))?;
                serde_json::from_value::<Discovery>(reply).map_err(|e| format!("发现结果和界面不匹配：{e}"))
            })
            .await;
            match result {
                Ok(discovery) => {
                    if name.with_untracked(|n| n.trim().is_empty()) {
                        name.set(name_from(&discovery.base_url));
                    }
                    found.set(Some(discovery));
                }
                Err(e) => problem.set(e),
            }
            busy.set(false);
        });
    };
    let save = move || {
        let Some(discovery) = found.get_untracked() else { return };
        let body = json!({
            "name": name.get_untracked().trim(),
            "base_url": discovery.base_url,
            "key": key.get_untracked().trim(),
            "discovery": discovery,
        });
        ctx.spawn(async move {
            match run(move || api::call("POST", "/api/channels", Some(&body))).await {
                Ok(_) => {
                    ctx.notice.set("渠道已添加".into());
                    refresh(ctx);
                    ctx.adding.set(false);
                }
                Err(e) => problem.set(e),
            }
        });
    };
    let summary = move || {
        found.with(|f| {
            let Some(f) = f else { return String::new() };
            let usable: Vec<&str> = f
                .endpoints
                .iter()
                .filter(|e| e.status == Availability::Yes)
                .map(|e| protocol_name(e.protocol))
                .collect();
            format!("可用端点：{}。模型共 {} 个：{}", usable.join("、"), f.models.len(), f.models.join("、"))
        })
    };
    let labelled = |label: &'static str, input: Input| view().gap(px(4.0)).child(text(label)).child(input);
    dialog().animation(ModalAnimation::None).on_cancel(close).child(
        view().flex_1().items_center().justify_center().bg(rgba(0x0000_0066)).child(
            view()
                .w(px(600.0))
                .p(px(20.0))
                .gap(px(12.0))
                .rounded(px(14.0))
                .border_1()
                .border_color(LINE)
                .bg(BG)
                .text_color(TEXT)
                .text_size(px(14.0))
                .child(text("添加渠道").text_size(px(18.0)).font_weight(FontWeight::BOLD))
                .child(labelled("地址", field(address, "地址", "api.example.com").auto_focus(true)))
                .child(labelled("密钥", field(key, "密钥", "").masked(true)))
                .child(labelled("名称", field(name, "名称", "留空时按地址取名")))
                .child(when(busy, || text("正在读取模型列表并探测四个端点，通常几秒到几十秒。").text_color(DIM)))
                .child(when(move || problem.with(|p| !p.is_empty()), move || text(move || problem.get()).text_color(BAD)))
                .child(when(move || found.with(Option::is_some), move || text(summary)))
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .gap(px(8.0))
                        .child(action("取消", false, close))
                        .child(action("自动发现", true, discover).disabled(busy))
                        .child(action("保存", true, save).disabled(move || found.with(Option::is_none))),
                ),
        ),
    )
}

/// 从地址推出渠道名：`https://api.example.com/v1` 得到 `example`，IP 原样返回。
fn name_from(url: &str) -> String {
    let host = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = host.split(['/', ':']).next().unwrap_or_default();
    if host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return host.into();
    }
    let parts: Vec<&str> = host.split('.').filter(|p| !["api", "www", "gateway", "v1"].contains(p)).collect();
    parts.get(parts.len().saturating_sub(2)).map_or(host, |p| *p).into()
}

/// 1601 年到 1970 年的毫秒数。
const UNIX_EPOCH_MS: i64 = 11_644_473_600_000;

fn local_time(unix_ms: i64) -> String {
    let ticks = ((unix_ms + UNIX_EPOCH_MS) * 10_000) as u64;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let converted = unsafe {
        FileTimeToSystemTime(&file, &mut utc).and_then(|()| SystemTimeToTzSpecificLocalTime(None, &utc, &mut local))
    };
    match converted {
        Ok(()) => format!("{:02}:{:02}:{:02}", local.wHour, local.wMinute, local.wSecond),
        Err(e) => format!("时间无效：{e}"),
    }
}
