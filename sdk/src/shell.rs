//! 外壳：把 `impl Plugin` 变成 [`VTable`]。每次调用都接住 panic，不让它越过 C 边界。
//! 只给 [`plugin!`](crate::plugin) 宏和主程序用。
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Once;

use crate::{
    ABI, AttemptView, BodyState, BodyView, ConvertView, HeadView, Host, MANIFEST_MAGIC, Out, PickView, Plugin, RecordView,
    RequestView, Str, TaskView, This, VTable, WireView, hook, op, status,
};

pub use crate::help::{raw, values};

thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
    static PLACE: RefCell<String> = const { RefCell::new(String::new()) };
}

/// 插件里的 panic 由外壳接住并报告，不走进程原来的钩子：主程序的钩子会弹窗并卡住转发。
/// DLL 有自己的一份标准库，两种形态各装各的。
fn quiet_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let old = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !INSIDE.get() {
                return old(info);
            }
            let place = info.location().map(|at| format!("（{}:{}）", at.file(), at.line()));
            PLACE.set(place.unwrap_or_default());
        }));
    });
}

fn guard<T>(run: impl FnOnce() -> T) -> Result<T, String> {
    INSIDE.set(true);
    let result = catch_unwind(AssertUnwindSafe(run));
    INSIDE.set(false);
    result.map_err(|payload| {
        let why = reason(&*payload);
        // 载荷的析构也可能 panic，这里已经没有人能接。漏掉它只有几十字节。
        std::mem::forget(payload);
        why
    })
}

fn reason(payload: &(dyn Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("没有说明");
    format!("内部错误：{text}{}", PLACE.take())
}

fn report(out: &Out, why: &str) {
    out.put(op::ERROR, 1, why.into(), Str::NONE);
}

fn finish(out: &Out, result: Result<Result<u8, String>, String>) -> u8 {
    match result {
        Ok(Ok(code)) => code,
        Ok(Err(why)) => {
            out.error(&why);
            status::FAILED
        }
        Err(why) => {
            report(out, &why);
            status::PANICKED
        }
    }
}

// SAFETY（以下全部）：`this` 是同一张表的 `create` 返回的、还没 `destroy` 的实例；
// 视图和 `out` 由主程序保证在本次调用期间有效。

extern "C" fn create<P: Plugin>(host: *const Host, settings: Str<'_>, out: *const Out) -> This {
    quiet_panics();
    let (host, out) = unsafe { (*host, &*out) };
    match guard(|| P::create(host, settings.text().unwrap_or("{}"))) {
        Ok(Ok(plugin)) => Box::into_raw(Box::new(plugin)).cast_const().cast(),
        Ok(Err(why)) => {
            out.error(&why);
            std::ptr::null()
        }
        Err(why) => {
            report(out, &why);
            std::ptr::null()
        }
    }
}

extern "C" fn configure<P: Plugin>(this: This, settings: Str<'_>, out: *const Out) -> u8 {
    let (plugin, out) = unsafe { (&*this.cast::<P>(), &*out) };
    finish(out, guard(|| plugin.configure(settings.text().unwrap_or("{}")).map(|()| status::OK)))
}

extern "C" fn destroy<P: Plugin>(this: This) -> u8 {
    let plugin = unsafe { Box::from_raw(this.cast_mut().cast::<P>()) };
    guard(move || drop(plugin)).map_or(status::PANICKED, |()| status::OK)
}

macro_rules! hooks {
    ($($name:ident: $view:ident => |$plugin:ident, $input:ident, $output:ident| $run:expr;)*) => {$(
        extern "C" fn $name<P: Plugin>(this: This, view: *const $view<'_>, out: *const Out) -> u8 {
            let ($plugin, $input, $output) = unsafe { (&*this.cast::<P>(), &*view, &*out) };
            finish($output, guard(|| $run))
        }
    )*};
}

hooks! {
    request: RequestView => |plugin, view, out| plugin.request(view, out).map(|()| status::OK);
    pick: PickView => |plugin, view, out| plugin.pick(view, out).map(|()| status::OK);
    wire: WireView => |plugin, view, out| plugin.wire(view, out).map(|()| status::OK);
    outbound: AttemptView => |plugin, view, out| plugin.outbound(view, out).map(|()| status::OK);
    head: HeadView => |plugin, view, out| {
        plugin.head(view);
        Ok(status::OK)
    };
    record: RecordView => |plugin, view, out| plugin.record(view, out).map(|()| status::OK);
    task: TaskView => |plugin, view, out| plugin.task(view, out).map(|()| status::OK);
}

extern "C" fn body<P: Plugin>(
    this: This, view: *const BodyView<'_>, saved: *mut *mut c_void, out: *const Out,
) -> u8 {
    let (plugin, view, saved, out) = unsafe { (&*this.cast::<P>(), &*view, &mut *saved, &*out) };
    let mut fresh = None;
    let state = unsafe { (*saved).cast::<BodyState>().as_mut() }.unwrap_or(&mut fresh);
    let code = finish(out, guard(|| plugin.body(view, state, out).map(|()| status::OK)));
    if (*saved).is_null() && fresh.is_some() {
        *saved = Box::into_raw(Box::new(fresh)).cast();
    }
    code
}

extern "C" fn body_close(state: *mut c_void) -> u8 {
    let state = unsafe { Box::from_raw(state.cast::<BodyState>()) };
    guard(move || drop(state)).map_or(status::PANICKED, |()| status::OK)
}

extern "C" fn convert_open<P: Plugin>(this: This, view: *const ConvertView<'_>, out: *const Out) -> *mut c_void {
    let (plugin, view, out) = unsafe { (&*this.cast::<P>(), &*view, &*out) };
    match guard(|| plugin.convert_open(view, out)) {
        Ok(Ok(state)) => Box::into_raw(Box::new(state)).cast(),
        Ok(Err(why)) => {
            out.error(&why);
            std::ptr::null_mut()
        }
        Err(why) => {
            report(out, &why);
            std::ptr::null_mut()
        }
    }
}

extern "C" fn convert_event<P: Plugin>(
    this: This,
    state: *mut c_void,
    kind: u8,
    name: Str<'_>,
    data: Str<'_>,
    out: *const Out,
) -> u8 {
    let (plugin, state, out) = unsafe { (&*this.cast::<P>(), &mut *state.cast::<P::Convert>(), &*out) };
    let (name, data) = (name.text().unwrap_or_default(), data.bytes().unwrap_or_default());
    finish(out, guard(|| plugin.convert_event(state, kind, name, data, out).map(|()| status::OK)))
}

extern "C" fn convert_close<P: Plugin>(_this: This, state: *mut c_void) -> u8 {
    let state = unsafe { Box::from_raw(state.cast::<P::Convert>()) };
    guard(move || drop(state)).map_or(status::PANICKED, |()| status::OK)
}

extern "C" fn models<P: Plugin>(this: This, out: *const Out) -> u8 {
    let (plugin, out) = unsafe { (&*this.cast::<P>(), &*out) };
    let run = || {
        let list = plugin.models()?;
        if !list.is_empty() {
            out.put(op::RESULT, 0, list.as_str().into(), Str::NONE);
        }
        Ok(status::OK)
    };
    finish(out, guard(run))
}

/// 没写进 `HOOKS` 的钩子在表里是空的。
pub const fn vtable<P: Plugin>() -> VTable {
    const fn on<P: Plugin>(bit: u32) -> bool {
        P::HOOKS & bit != 0
    }
    let convert = on::<P>(hook::CONVERT);
    VTable {
        abi: ABI,
        size: size_of::<VTable>() as u32,
        hooks: P::HOOKS,
        create: create::<P>,
        configure: configure::<P>,
        destroy: destroy::<P>,
        request: if on::<P>(hook::REQUEST) { Some(request::<P>) } else { None },
        pick: if on::<P>(hook::PICK) { Some(pick::<P>) } else { None },
        outbound: if on::<P>(hook::OUTBOUND) { Some(outbound::<P>) } else { None },
        body: if on::<P>(hook::BODY) { Some(body::<P>) } else { None },
        body_close: if on::<P>(hook::BODY) { Some(body_close) } else { None },
        head: if on::<P>(hook::HEAD) { Some(head::<P>) } else { None },
        record: if on::<P>(hook::RECORD) { Some(record::<P>) } else { None },
        task: if on::<P>(hook::TASK) { Some(task::<P>) } else { None },
        convert_open: if convert { Some(convert_open::<P>) } else { None },
        convert_event: if convert { Some(convert_event::<P>) } else { None },
        convert_close: if convert { Some(convert_close::<P>) } else { None },
        models: Some(models::<P>),
        wire: if on::<P>(hook::WIRE) { Some(wire::<P>) } else { None },
    }
}

/// 标记，4 字节小端长度，清单原文。
pub const fn embedded_len(manifest: &str) -> usize {
    MANIFEST_MAGIC.len() + 4 + manifest.len()
}

pub const fn embed<const N: usize>(manifest: &str) -> [u8; N] {
    let text = manifest.as_bytes();
    let len = (text.len() as u32).to_le_bytes();
    let mut all = [0; N];
    let mut at = 0;
    while at < N {
        let prefix = MANIFEST_MAGIC.len();
        all[at] = if at < prefix { MANIFEST_MAGIC[at] }
            else if at < prefix + 4 { len[at - prefix] }
            else { text[at - prefix - 4] };
        at += 1;
    }
    all
}

/// 导出一个插件。清单是 `Cargo.toml` 旁边的 `plugin.toml`。
///
/// 总是生成 `pub static ENTRY`，给编译进主程序时登记用。开了 `dll` 特性才导出 [`ENTRY`](crate::ENTRY)
/// 符号并把清单嵌进文件，否则两个内置插件会撞名。
#[macro_export]
macro_rules! plugin {
    ($plugin:ty) => {
        pub static ENTRY: $crate::Entry = $crate::Entry {
            manifest: include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/plugin.toml")),
            vtable: &$crate::shell::vtable::<$plugin>(),
        };

        #[cfg(feature = "dll")]
        const _: () = {
            const MANIFEST: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/plugin.toml"));
            static EMBEDDED: [u8; $crate::shell::embedded_len(MANIFEST)] = $crate::shell::embed(MANIFEST);

            #[unsafe(no_mangle)]
            extern "C" fn elaina_plugin_entry() -> *const $crate::VTable {
                // 没人引用的静态变量会被链接器丢掉，主程序就读不到清单。
                std::hint::black_box(&EMBEDDED);
                ENTRY.vtable
            }
        };
    };
}
