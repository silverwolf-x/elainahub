//! 写插件用的便利方法。都是对契约里原始字段的薄包装，不分配。
use std::any::Any;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, PoisonError, RwLock};

use crate::{Headers, Host, List, Out, Str, Value, op, status};

/// 能随时换掉的值，通常是解析好的设置。读的一方拿到一份引用，换的时候不受影响。
pub struct Live<T>(RwLock<Arc<T>>);

impl<T> Live<T> {
    pub fn new(value: T) -> Live<T> {
        Live(RwLock::new(Arc::new(value)))
    }

    pub fn get(&self) -> Arc<T> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn set(&self, value: T) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(value);
    }
}

/// 回调从主程序那边进来，panic 不能穿过 C 边界：先接住，回到插件这边再继续。
struct Caught<F> {
    call: F,
    panic: Option<Box<dyn Any + Send>>,
    error: Option<String>,
}

impl<F> Caught<F> {
    fn new(call: F) -> Caught<F> {
        Caught { call, panic: None, error: None }
    }

    fn run(&mut self, work: impl FnOnce(&mut F)) {
        if self.panic.is_none()
            && let Err(panic) = catch_unwind(AssertUnwindSafe(|| work(&mut self.call)))
        {
            self.panic = Some(panic);
        }
    }

    fn finish(self) -> Result<(), String> {
        if let Some(panic) = self.panic {
            resume_unwind(panic);
        }
        self.error.map_or(Ok(()), Err)
    }
}

impl<'a> Headers<'a> {
    /// 第一个叫这个名字的头。没有、不是 UTF-8，或者是凭据时返回 `None`。
    pub fn find(&self, name: &str) -> Option<&'a str> {
        (self.get)(self.ctx, name.into()).text()
    }

    /// 逐个看所有的头。同名的各看一次。
    pub fn visit(&self, call: impl FnMut(&str, &[u8])) {
        extern "C" fn one<F: FnMut(&str, &[u8])>(ctx: *mut c_void, name: Str<'_>, value: Str<'_>) {
            // SAFETY: `ctx` 是下面传出去的 `caught`，主程序只在 `each` 期间回调。
            let caught = unsafe { &mut *ctx.cast::<Caught<F>>() };
            caught.run(|call| call(name.text().unwrap_or_default(), value.bytes().unwrap_or_default()));
        }
        fn visitor<F: FnMut(&str, &[u8])>(_: &Caught<F>) -> crate::Visit {
            one::<F>
        }
        let mut caught = Caught::new(call);
        let visit = visitor(&caught);
        (self.each)(self.ctx, visit, (&raw mut caught).cast());
        if let Some(panic) = caught.panic {
            resume_unwind(panic);
        }
    }
}

impl Out {
    fn text(&self, op: u32, n: u64, a: &str) {
        self.put(op, n, a.into(), Str::NONE);
    }

    /// 给用户看的一句话。返回 `Err` 时外壳会替你写，不用再调。
    pub fn error(&self, why: &str) {
        self.text(op::ERROR, 0, why);
    }

    /// request：换成另一个模型。
    pub fn model(&self, name: &str) {
        self.text(op::MODEL, 0, name);
    }

    /// request：编号见 [`crate::agent`]。请求类别由主程序认。
    pub fn identity(&self, agent: u8) {
        self.put(op::IDENTITY, u64::from(agent), Str::NONE, Str::NONE);
    }

    /// request：不转发，直接回复。
    pub fn respond(&self, status: u16, content_type: &str, body: &[u8]) {
        self.put(op::RESPOND, u64::from(status), content_type.into(), Str::new(body));
    }

    /// pick：回避这个账号。`why` 会出现在请求详情里。
    pub fn avoid(&self, account: u32, why: &str) {
        self.text(op::AVOID, u64::from(account), why);
    }

    /// outbound：删掉一个头。
    pub fn remove_header(&self, name: &str) {
        self.text(op::REMOVE_HEADER, 0, name);
    }

    /// outbound：设一个头。凭据头和逐跳头会被拒绝。
    pub fn set_header(&self, name: &str, value: &str) {
        self.put(op::SET_HEADER, 0, name.into(), value.into());
    }

    /// convert：发给下一方的字节。
    pub fn bytes(&self, bytes: &[u8]) {
        self.put(op::BYTES, 0, Str::new(bytes), Str::NONE);
    }

    /// convert：丢掉的字段路径。
    pub fn loss(&self, path: &str) {
        self.text(op::LOSS, 0, path);
    }

    /// convert：写进上游请求的推理强度，请求记录里显示它。
    pub fn effort(&self, word: &str) {
        self.text(op::EFFORT, 0, word);
    }

    /// record、task：往清单里的表写一行。`table` 是清单里的 `name`，没写就是空串。值的次序和列相同。
    pub fn row(&self, table: &str, values: &[Value<'_>]) {
        self.put(op::ROW, values.len() as u64, table.into(), raw(values));
    }

    /// record、task：一条结论，JSON，形状同 `POST /api/findings`。
    pub fn finding(&self, json: &str) {
        self.text(op::FINDING, 0, json);
    }

    /// record、task：弹一条系统通知。
    pub fn notify(&self, title: &str, body: &str) {
        self.put(op::NOTIFY, 0, title.into(), body.into());
    }

    /// task：代发一个请求，结果用 [`crate::task::REPLY`] 送回，`name` 是 `tag`。
    ///
    /// `request` 是 JSON：`{channel, account, model, path, body, headers}`。`account` 是 0 时用渠道的第一个可用账号。
    /// `path` 是 `/v1` 之后的部分，例如 `/responses`；不是推理路径时拼在渠道地址后面。`body` 是 null 时发 GET，
    /// 是字符串时原样发送它的字节，别的会重新排版，也会补上 `model`。`headers` 是对象，可省略；
    /// 里面有凭据、代理或连接层的头时整个请求被拒绝。推理请求会记进请求日志，写明是哪个插件发的。
    pub fn send(&self, tag: &str, request: &str) {
        self.put(op::SEND, 0, tag.into(), request.into());
    }

    /// task ACTION：给用户看的结果，JSON。
    pub fn result(&self, json: &str) {
        self.text(op::RESULT, 0, json);
    }
}

/// [`op::ROW`] 和 [`op::QUERY_ROW`] 用同一种写法传一行。
#[doc(hidden)]
pub fn raw<'a>(values: &'a [Value<'_>]) -> Str<'a> {
    Str { ptr: values.as_ptr().cast(), len: size_of_val(values), life: PhantomData }
}

/// 还原 [`op::ROW`] 或 [`op::QUERY_ROW`] 里的一行。长度或对齐不对时返回 `None`。
#[doc(hidden)]
pub fn values<'a>(raw: Str<'a>, count: u64) -> Option<&'a [Value<'a>]> {
    let count = usize::try_from(count).ok()?;
    let start = raw.ptr.cast::<Value<'a>>();
    if start.is_null() || !start.is_aligned() || count.checked_mul(size_of::<Value<'a>>())? != raw.len {
        return None;
    }
    // SAFETY: 长度和对齐刚查过；内容按契约是 `count` 个 `Value`，在 `'a` 内有效。
    Some(unsafe { std::slice::from_raw_parts(start, count) })
}

impl Host {
    /// 写进插件页的事件列表。level：0 信息，1 警告，2 错误。
    pub fn note(&self, level: u8, text: &str) {
        (self.log)(self.ctx, level, text.into());
    }

    /// 一条只读的 SELECT，每行调用一次 `row`。只能在 `record` 和 `task` 里用。
    pub fn select(&self, sql: &str, args: &[Value<'_>], row: impl FnMut(&[Value<'_>])) -> Result<(), String> {
        extern "C" fn put<F: FnMut(&[Value<'_>])>(ctx: *mut c_void, op: u32, n: u64, a: Str<'_>, b: Str<'_>) {
            // SAFETY: `ctx` 是下面传出去的 `caught`，主程序只在 `query` 期间回调。
            let caught = unsafe { &mut *ctx.cast::<Caught<F>>() };
            match op {
                op::ERROR => caught.error = Some(a.text().unwrap_or("查询失败").to_owned()),
                op::QUERY_ROW => match values(b, n) {
                    Some(row) => caught.run(|call| call(row)),
                    None => caught.error = Some("无法解析主程序返回的数据行".into()),
                },
                _ => {}
            }
        }
        fn out<F: FnMut(&[Value<'_>])>(caught: &mut Caught<F>) -> Out {
            Out { ctx: (&raw mut *caught).cast(), put: put::<F> }
        }
        let mut caught = Caught::new(row);
        let rows = out(&mut caught);
        let code = (self.query)(self.ctx, sql.into(), List::new(args), rows);
        if code != status::OK && caught.error.is_none() {
            caught.error = Some("查询失败".into());
        }
        caught.finish()
    }
}

impl Host {
    /// 所有渠道，JSON 数组。只能在 `record` 和 `task` 里用。
    ///
    /// 每项是 `{id, name, vendor, base_url, enabled, protocols, models, aliases, accounts}`。`protocols` 是这个渠道
    /// 能接的协议名；`aliases` 是客户端模型名到上游模型名；`accounts` 每项是 `{id, label, kind, enabled}`，
    /// `kind` 是 `api_key`、`codex`、`claude` 或 `client_login`。没有密钥和代理。
    pub fn channels(&self) -> Result<String, String> {
        extern "C" fn put(ctx: *mut c_void, op: u32, _n: u64, a: Str<'_>, _b: Str<'_>) {
            // SAFETY: `ctx` 是下面传出去的 `told`，主程序只在这次调用期间回调。
            let told = unsafe { &mut *ctx.cast::<Result<String, String>>() };
            let text = a.text().unwrap_or("主程序返回的内容不是字符串").to_owned();
            match op {
                op::RESULT => *told = Ok(text),
                op::ERROR => *told = Err(text),
                _ => {}
            }
        }
        let mut told = Err("主程序未返回渠道列表".to_owned());
        (self.channels)(self.ctx, Out { ctx: (&raw mut told).cast(), put });
        told
    }

    /// 存一张图，返回文件路径。
    pub fn keep(&self, url: &str, seal: &str) -> Result<String, String> {
        image_call(|out| (self.keep_image)(self.ctx, url.into(), seal.into(), out)).map(|(path, _)| path)
    }

    /// 读回存过的图：data URL 和签名。
    pub fn load(&self, name: &str) -> Result<(String, String), String> {
        image_call(|out| (self.load_image)(self.ctx, name.into(), out))
    }
}

fn image_call(call: impl FnOnce(Out)) -> Result<(String, String), String> {
    extern "C" fn put(ctx: *mut c_void, op: u32, _n: u64, a: Str<'_>, b: Str<'_>) {
        // SAFETY: `ctx` 是下面传出去的 `told`，主程序只在这次调用期间回调。
        let told = unsafe { &mut *ctx.cast::<Result<(String, String), String>>() };
        let text = |s: Str<'_>| s.text().unwrap_or_default().to_owned();
        match op {
            op::RESULT => *told = Ok((text(a), text(b))),
            op::ERROR => *told = Err(text(a)),
            _ => {}
        }
    }
    let mut told = Err("the host returned nothing".to_owned());
    call(Out { ctx: (&raw mut told).cast(), put });
    told
}

impl<'a> Value<'a> {
    pub fn int(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&'a str> {
        match self {
            Value::Text(v) => v.text(),
            _ => None,
        }
    }
}

macro_rules! from_int {
    ($($from:ty),*) => {$(
        impl From<$from> for Value<'_> {
            fn from(v: $from) -> Self {
                Value::Int(i64::from(v))
            }
        }
    )*};
}
from_int!(u8, u16, u32, i64, bool);

/// 数据库里的整数是有符号的，超出的按最大值存。
impl From<u64> for Value<'_> {
    fn from(v: u64) -> Self {
        Value::Int(i64::try_from(v).unwrap_or(i64::MAX))
    }
}

/// 契约里用 NaN 表示没有。
impl From<f64> for Value<'_> {
    fn from(v: f64) -> Self {
        if v.is_nan() { Value::Null } else { Value::Real(v) }
    }
}

impl<'a> From<&'a str> for Value<'a> {
    fn from(v: &'a str) -> Self {
        Value::Text(v.into())
    }
}

/// 视图里没有的文本存成 NULL。
impl<'a> From<Str<'a>> for Value<'a> {
    fn from(v: Str<'a>) -> Self {
        if v.bytes().is_some() { Value::Text(v) } else { Value::Null }
    }
}

impl<'a, T: Into<Value<'a>>> From<Option<T>> for Value<'a> {
    fn from(v: Option<T>) -> Self {
        v.map_or(Value::Null, Into::into)
    }
}
