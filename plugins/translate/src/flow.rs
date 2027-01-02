//! 上游的响应怎么变成客户端的响应。读取函数把每个事件拆成几步交给 `Flow`，它排好次序再写出。
//! 每个增量当场写出，不等签名，也不等用量。时间 O(事件长度)。
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};

use elaina_plugin::{Host, mark, protocol};

use crate::carry;
use crate::custom_tools::{Decoder, Form};
use crate::ir::{Losses, Stop, Usage};
use crate::json::{self, Kind, Node, Object};
use crate::logprobs::Scores;
use crate::names::{Name, Names};
use crate::signature;
use crate::token_details::TokenDetails;

/// 读上游的响应。
pub trait Reader: Send {
    /// 流里的一个事件。
    fn event(&mut self, name: &str, data: &Node<'_>, flow: &mut Flow) -> Result<(), String>;
    /// 非流式的整个正文。上游报错时返回 `Err`。
    fn body(&mut self, data: &Node<'_>, flow: &mut Flow) -> Result<(), String>;
    /// 流正常结束，把还攥着的几个字交出来。
    fn done(&mut self, _flow: &mut Flow) {}
    /// 没说停止原因就断开，但看得出已经说完了。
    fn settled(&self) -> bool {
        false
    }
}

/// 错误码可能是字符串也可能是数字。时间 O(1)。
fn text_or_number<'n>(node: &'n Node<'_>, key: &str) -> Option<&'n str> {
    node.get(key).and_then(|value| value.text().or_else(|| matches!(value.kind, Kind::Number).then_some(value.raw)))
}

/// 回答引用的一个网址。位置按字符计，只有 OpenAI 系的上游给。
#[derive(Clone)]
pub struct Cite {
    pub url: String,
    pub title: String,
    pub span: Option<(u64, u64)>,
}

impl Cite {
    /// Chat 套在 `url_citation` 里，Responses 和 Messages 摊平写。没有网址的不是这一种。
    pub fn read(node: &Node<'_>) -> Option<Cite> {
        let inner = node.get("url_citation").unwrap_or(node);
        let at = |key| inner.get(key).and_then(Node::as_u64);
        Some(Cite {
            url: inner.str("url").filter(|u| !u.is_empty())?.to_owned(),
            title: inner.str("title").unwrap_or_default().to_owned(),
            span: at("start_index").zip(at("end_index")),
        })
    }

    pub fn fields(&self, o: &mut Object<'_>) {
        o.str("url", &self.url);
        o.str("title", &self.title);
        if let Some((start, end)) = self.span {
            o.put("start_index", start);
            o.put("end_index", end);
        }
    }
}

/// 上游报告的一次联网搜索及其结果状态。
#[derive(Clone)]
pub struct Searched {
    pub id: String,
    pub queries: Vec<String>,
    /// 网址和标题。
    pub sources: Vec<(String, String)>,
    pub status: SearchStatus,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SearchStatus {
    Completed,
    Failed,
    Incomplete,
    InProgress,
}

/// 按客户端的协议写。每个方法都把字节追加到 `out`。块一个一个来，不会交错。
pub trait Writer: Send {
    fn start(&mut self, id: &str, model: &str, out: &mut String);
    fn text(&mut self, text: &str, out: &mut String);
    fn refusal(&mut self, text: &str, out: &mut String) {
        self.text(text, out);
    }
    fn text_boundary(&mut self, _out: &mut String) {}
    fn thinking(&mut self, text: &str, out: &mut String);
    /// 一张图，data URL 或网址；Messages 客户端收到的是要写成正文块的链接文字。见 `Flow::image`。
    fn image(&mut self, _url: &str, _out: &mut String) {}
    /// 下一个工具调用的 Gemini 思考签名。只有 Chat 客户端放得下。
    fn sign(&mut self, _seal: &str) {}
    /// 搜索过程和来源，与客户端执行的函数调用分开。
    fn searched(&mut self, _found: &Searched, _out: &mut String) {}
    /// 正文引用的网址。
    fn cite(&mut self, _cite: &Cite, _out: &mut String) {}
    /// 推理块结束，带着给客户端的签名。
    fn seal(&mut self, seal: Option<&str>, out: &mut String);
    fn call(&mut self, id: &str, name: &str, origin: Option<&Name>, out: &mut String);
    fn args(&mut self, text: &str, out: &mut String);
    fn call_end(&mut self, out: &mut String);
    fn finish(&mut self, stop: Stop, usage: &Usage, out: &mut String);
    fn error(&mut self, message: &str, code: &str, out: &mut String);
    fn logprobs(&mut self, _tokens: String) {}
    /// 上游回报的服务层级。Chat、Responses 客户端原样带回（sub2api、agentgateway 都这么做），别的不写。
    fn tier(&mut self, _tier: &str) {}
}

/// 工具参数的 JSON 有没有写完整。
#[derive(Default)]
struct Shape {
    depth: u32,
    quoted: bool,
    escaped: bool,
    started: bool,
}

impl Shape {
    fn feed(&mut self, text: &str) {
        for byte in text.bytes() {
            match byte {
                _ if self.escaped => self.escaped = false,
                b'\\' if self.quoted => self.escaped = true,
                b'"' => self.quoted = !self.quoted,
                _ if self.quoted => {}
                b'{' | b'[' => {
                    self.depth += 1;
                    self.started = true;
                }
                b'}' | b']' => self.depth = self.depth.saturating_sub(1),
                _ => {}
            }
        }
    }

    fn whole(&self) -> bool {
        self.started && self.depth == 0
    }
}

struct Open {
    slot: u64,
    shape: Shape,
    /// 要变回自定义工具时才有。
    decoder: Option<Decoder>,
    empty: bool,
    custom: bool,
    /// Claude Code 的 `Read` 参数攒齐再发。
    held: Option<String>,
}

enum Waiting {
    Call { slot: u64, id: String, name: String, args: String, ended: bool, seal: String },
    Boundary,
    Text(String),
    Refusal(String),
    Image(String),
    Cite(Cite),
    Search(Searched),
    Thinking(String),
    Seal(String, bool, Option<&'static str>),
}

/// GPT 常给 `Read` 填空的 `pages`，Claude Code 会因此报参数错。时间和空间 O(参数长度)。
fn without_empty_pages(args: &str) -> Cow<'_, str> {
    let Ok(Node { kind: Kind::Object(fields), .. }) = json::parse(args.as_bytes()) else { return args.into() };
    if !fields.0.iter().any(|(k, v)| k == "pages" && v.text() == Some("")) {
        return args.into();
    }
    let mut out = String::with_capacity(args.len());
    json::object(&mut out, |o| {
        let kept = fields.0.iter().filter(|(k, v)| !(k == "pages" && v.text() == Some("")));
        kept.for_each(|(k, v)| o.raw(k, v.raw));
    });
    out.into()
}

pub struct Flow {
    client: u8,
    upstream: u8,
    pub(crate) vendor: String,
    /// 上游没说模型名时用它。
    model: String,
    writer: Box<dyn Writer>,
    names: Names,
    keep_seals: bool,
    carry: bool,
    /// 上游没给签名时写给 Claude 客户端的思考补伪造签名。
    forge: bool,
    seed: u64,
    forged: u64,
    pub out: String,
    pub losses: Losses,
    hide: bool,
    pub usage: Usage,
    /// 上游给的错误码，空串是没给。
    code: String,
    stop: Option<Stop>,
    complete_body: bool,
    refused: bool,
    expect_logprobs: bool,
    scores: Scores,
    begun: bool,
    finished: bool,
    called: bool,
    open: Option<Open>,
    waiting: VecDeque<Waiting>,
    // 绝对队号不随 pop_front 移动。只有并行调用才分配索引。
    positions: HashMap<u64, usize>,
    front: usize,
    ids: Ids,
    cited: HashSet<(String, Option<(u64, u64)>)>,
    links: Option<Links>,
    /// 正在写的推理块。封装 Claude 的签名时要原文，其余情况是空的。
    thought: Option<String>,
}

pub struct Setup {
    pub client: u8,
    pub seed: u64,
    pub upstream: u8,
    pub vendor: String,
    pub model: String,
    pub names: Names,
    pub logprobs: bool,
    pub keep_seals: bool,
    pub carry: bool,
    /// 给没有签名的思考补伪造签名。
    pub forge: bool,
    pub losses: Losses,
    /// Gemini 和 Messages 客户端说了不要看思考：上游照样给的也不写文字，签名照旧。
    pub hide: bool,
    /// Claude 和 Codex 客户端拿图片链接。
    pub links: Option<Links>,
}

/// 图存在主程序里，回给客户端链接。
pub struct Links {
    pub host: Host,
    /// 网关实际监听地址或管理员设置的外部地址。
    pub base: String,
    pub local: bool,
    pub client: String,
    pub source: String,
}

impl Links {
    /// 存下图，返回要给客户端的几行。时间 O(图的长度)。
    fn keep(&self, url: &str, seal: &str) -> String {
        if data_url(url).is_none() {
            return url.to_owned();
        }
        let record = serde_json::json!([self.local, self.client, self.source, seal]).to_string();
        match self.host.keep(url, &record) {
            Ok(path) => {
                let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
                let link = format!("{}/images/{name}", self.base);
                // 前后留换行：`claude -p` 把相邻的正文块直接拼在一起。
                format!("\n{link}\n")
            }
            Err(why) => {
                self.host.note(2, &why);
                elaina_plugin::said!("image_lost", detail = why).to_string()
            }
        }
    }
}

impl Flow {
    pub fn new(setup: Setup, writer: Box<dyn Writer>) -> Flow {
        let Setup {
            seed, client, upstream, vendor, model, names, logprobs, keep_seals, carry, forge, losses, hide, links,
        } = setup;
        Flow {
            links,
            client,
            upstream,
            vendor,
            model,
            writer,
            names,
            keep_seals,
            carry,
            forge,
            seed,
            forged: 0,
            out: String::new(),
            losses,
            hide: hide && matches!(client, protocol::GEMINI | protocol::MESSAGES),
            usage: Usage::default(),
            code: String::new(),
            stop: None,
            complete_body: false,
            refused: false,
            expect_logprobs: logprobs,
            scores: Scores::default(),
            begun: false,
            finished: false,
            called: false,
            open: None,
            waiting: VecDeque::new(),
            positions: HashMap::new(),
            front: 0,
            ids: Ids::new(seed),
            cited: HashSet::new(),
            thought: None,
        }
    }

    /// 收到不是流的整个正文，改成攒好再一次写出。
    pub fn whole(&mut self, writer: Box<dyn Writer>) {
        self.writer = writer;
        self.complete_body = true;
    }

    pub fn is_complete_body(&self) -> bool {
        self.complete_body
    }

    pub fn expects_logprobs(&self) -> bool {
        self.expect_logprobs
    }

    pub fn logprobs(&mut self, scores: Option<&Node<'_>>, has_text: bool) -> Result<(), String> {
        self.scores.read(scores, has_text, self.expect_logprobs, self.client)
    }

    pub fn token_details(&mut self, input: TokenDetails, output: TokenDetails) {
        match self.client {
            protocol::CHAT if output.has_images() => self.losses.add("response.usage.output.image_tokens"),
            protocol::CHAT | protocol::GEMINI => {}
            _ if !input.is_empty() || !output.is_empty() => self.losses.add("response.usage.token_modalities"),
            _ => {}
        }
        self.usage.input_details = input;
        self.usage.output_details = output;
    }

    pub fn tier(&mut self, tier: Option<&str>) {
        if let Some(tier) = tier {
            self.writer.tier(tier);
        }
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    pub fn started(&self) -> bool {
        self.begun
    }

    /// 上游说过它为什么停。
    pub fn stopped(&self) -> bool {
        self.stop.is_some()
    }

    pub fn start(&mut self, id: &str, model: &str) {
        if !std::mem::replace(&mut self.begun, true) {
            let model = if model.is_empty() { &self.model } else { model };
            self.writer.start(id, model, &mut self.out);
        }
    }

    pub fn text_boundary(&mut self) {
        if !self.queued(|| Waiting::Boundary) {
            self.cited.clear();
            self.writer.text_boundary(&mut self.out);
        }
    }

    pub fn text(&mut self, text: &str) {
        if text.is_empty() || self.queued(|| Waiting::Text(text.to_owned())) {
            return;
        }
        self.end_thought();
        self.writer.text(text, &mut self.out);
    }

    pub fn refusal(&mut self, text: &str) {
        if !self.complete_body && self.client != protocol::RESPONSES {
            self.text(text);
        } else if !self.queued(|| Waiting::Refusal(text.to_owned())) {
            self.end_thought();
            if std::mem::replace(&mut self.refused, true) && self.client != protocol::RESPONSES {
                self.losses.add("response.refusal.blocks");
            }
            self.writer.refusal(text, &mut self.out);
        }
    }

    /// 画出来的图走客户端协议自己的图片位置。不写进正文：下一轮会当文字发回来按 Token 计费。
    /// `seal` 是图上带的 Gemini 签名，只有 Claude 客户端的图和它一起存。
    /// 时间和空间 O(图的长度)。
    pub fn image(&mut self, url: &str, seal: &str) -> Result<(), String> {
        let embedded = data_url(url);
        let fits = match self.client {
            protocol::CHAT => !self.complete_body || embedded.is_some() || url.starts_with("https://") || url.starts_with("http://"),
            protocol::RESPONSES | protocol::GEMINI => embedded.is_some(),
            crate::aisdk::CLIENT => true,
            _ => self.links.is_some(),
        };
        if !fits || self.complete_body && embedded.is_some_and(|(mime, data)| !mime.starts_with("image/") || data.is_empty()) {
            if self.complete_body {
                return Err(elaina_plugin::said!("image_output_unsupported").to_string());
            }
            self.losses.add("response.images");
            return Ok(());
        }
        // 链接文字：Messages 客户端只给它，Codex 跟在图后面。
        let link = self.links.as_ref().map(|links| links.keep(url, if self.keep_seals { seal } else { "" }));
        match link {
            Some(link) if self.client == protocol::MESSAGES => self.send_image(&link),
            link => {
                self.send_image(url)?;
                if let Some(link) = link {
                    self.text(&link);
                }
                Ok(())
            }
        }
    }

    /// 这张图的签名是不是和图一起存，不另外交给客户端。
    pub fn stores_seals(&self) -> bool {
        self.client == protocol::MESSAGES && self.links.is_some()
    }

    fn send_image(&mut self, url: &str) -> Result<(), String> {
        if !self.queued(|| Waiting::Image(url.to_owned())) {
            self.write_image(url);
        }
        Ok(())
    }

    fn write_image(&mut self, url: &str) {
        self.end_thought();
        self.writer.image(url, &mut self.out);
    }

    /// 上游重发同一条只算一次。
    /// 时间 O(网址长度)，空间 O(引用总长)。
    pub fn cite(&mut self, cite: Cite) {
        if self.queued(|| Waiting::Cite(cite.clone())) {
            return;
        }
        if !self.cited.insert((cite.url.clone(), cite.span)) {
            return;
        }
        self.end_thought();
        self.writer.cite(&cite, &mut self.out);
    }

    pub fn searched(&mut self, found: Searched) {
        if self.queued(|| Waiting::Search(found.clone())) {
            return;
        }
        self.start("", "");
        self.end_thought();
        self.writer.searched(&found, &mut self.out);
    }

    pub fn thinking(&mut self, text: &str) {
        if text.is_empty() || self.hide || self.queued(|| Waiting::Thinking(text.to_owned())) {
            return;
        }
        self.start("", "");
        let thought = self.thought.get_or_insert_default();
        if self.client == protocol::RESPONSES && self.upstream == protocol::MESSAGES && self.keep_seals {
            thought.push_str(text);
        }
        self.writer.thinking(text, &mut self.out);
    }

    /// 上游对刚才那段推理的签名。推理可以是空的。
    pub fn seal(&mut self, value: &str, redacted: bool) {
        self.seal_from(None, value, redacted);
    }

    /// 内容块签名和思考签名分开标记，不能转移到后面的调用。
    pub fn seal_from(&mut self, of: Option<&'static str>, value: &str, redacted: bool) {
        if value.is_empty() || self.queued(|| Waiting::Seal(value.to_owned(), redacted, of)) {
            return;
        }
        if redacted {
            self.end_thought();
        }
        self.start("", "");
        let thought = self.thought.take();
        let text = thought.as_deref().unwrap_or_default();
        let source = of.map(|kind| format!("{kind}@{}", self.vendor));
        let vendor = source.as_deref().unwrap_or(&self.vendor);
        let sealed = self.keep_seals
            .then(|| signature::for_client(self.client, self.upstream, vendor, text, value, redacted))
            .flatten();
        if sealed.is_none() {
            self.losses.add("response.thoughtSignature");
        }
        if sealed.is_some() || thought.is_some() {
            self.writer.seal(sealed.as_deref(), &mut self.out);
        }
    }

    /// 推理后面来了别的东西，还没有签名：做上记号，下一轮好放回去。
    /// 写给 Claude 客户端时按设置补一个伪造签名，读回来一样当没签名。
    fn end_thought(&mut self) {
        self.start("", "");
        if self.thought.take().is_some() {
            let mark = if self.forge && self.client == protocol::MESSAGES {
                let token = signature::forged(self.seed, self.forged);
                self.forged += 1;
                signature::for_client(self.client, self.upstream, signature::FORGED, "", &token, false)
            } else {
                self.carry
                    .then(|| signature::for_client(self.client, self.upstream, carry::VENDOR, "", "", false))
                    .flatten()
            };
            self.writer.seal(mark.as_deref(), &mut self.out);
        }
    }

    /// `slot` 由读取函数起，每个调用不同。
    pub fn call(&mut self, slot: u64, id: &str, name: &str) {
        self.signed_call(slot, id, name, "");
    }

    /// 时间均摊 O(参数总长度 + 事件数)，空间 O(并行排队的内容)。单调用直接写出。
    pub fn signed_call(&mut self, slot: u64, id: &str, name: &str, seal: &str) {
        while self.upstream != protocol::RESPONSES && self.open.as_ref().is_some_and(|o| o.shape.whole()) {
            self.close();
            self.drain();
        }
        if self.open.is_some() {
            let (id, name) = (id.to_owned(), name.to_owned());
            self.positions.insert(slot, self.front + self.waiting.len());
            self.waiting.push_back(Waiting::Call {
                slot, id, name, args: String::new(), ended: false, seal: seal.to_owned(),
            });
            return;
        }
        let generated;
        let id = if id.is_empty() && !seal.is_empty() && self.keep_seals {
            generated = self.ids.next("call_sig_");
            &generated
        } else {
            id
        };
        if !seal.is_empty() && self.keep_seals {
            match self.client {
                protocol::CHAT => self.writer.sign(seal),
                protocol::MESSAGES | protocol::RESPONSES => {
                    let vendor = if self.upstream == protocol::CHAT { "gemini" } else { &self.vendor };
                    let tag = format!("{}call@{vendor}:{}:{id}{seal}", mark::SEAL, id.len());
                    self.start("", "");
                    self.thought = None;
                    self.writer.seal(Some(&tag), &mut self.out);
                }
                _ => self.losses.add("response.thoughtSignature"),
            }
        }
        self.end_thought();
        self.called = true;
        let origin = self.names.find(name);
        let custom = origin.is_some_and(|n| n.form == Form::Custom);
        self.writer.call(id, name, origin, &mut self.out);
        let held = (self.client == protocol::MESSAGES && name == "Read").then(String::new);
        let decoder = custom.then(Decoder::new);
        self.open = Some(Open { slot, shape: Shape::default(), decoder, empty: true, custom, held });
    }

    pub fn args(&mut self, slot: u64, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        if let Some(open) = self.open.as_ref().filter(|o| o.slot == slot) {
            // 百炼在参数写完后再发一个 `{}`，接上去就不是 JSON 了。
            if !(self.upstream == protocol::CHAT && open.shape.whole() && text.trim() == "{}") {
                self.write_args(text);
            }
            return Ok(());
        }
        if let Some(&at) = self.positions.get(&slot)
            && let Waiting::Call { args, .. } = &mut self.waiting[at - self.front]
        {
            args.push_str(text);
            return Ok(());
        }
        // 写出去的块已经关上，再补只会让客户端执行错的命令。
        if text.trim().is_empty() { Ok(()) } else { Err(elaina_plugin::said!("late_arguments").to_string()) }
    }

    fn write_args(&mut self, text: &str) {
        let Some(open) = self.open.as_mut().filter(|_| !text.is_empty()) else { return };
        open.shape.feed(text);
        open.empty = false;
        if let Some(held) = &mut open.held {
            return held.push_str(text);
        }
        let Some(decoder) = &mut open.decoder else { return self.writer.args(text, &mut self.out) };
        let mut plain = String::new();
        decoder.feed(text, &mut plain);
        if !plain.is_empty() {
            self.writer.args(&plain, &mut self.out);
        }
    }

    pub fn call_end(&mut self, slot: u64) {
        if self.open.as_ref().is_some_and(|o| o.slot == slot) {
            self.close();
            return self.drain();
        }
        if let Some(&at) = self.positions.get(&slot)
            && let Waiting::Call { ended, .. } = &mut self.waiting[at - self.front]
        {
            *ended = true;
        }
    }

    /// 关上正在写的工具调用。
    fn close(&mut self) {
        let Some(open) = self.open.take() else { return };
        if let Some(held) = open.held.filter(|held| !held.is_empty()) {
            self.writer.args(&without_empty_pages(&held), &mut self.out);
        } else if let Some(decoder) = open.decoder {
            let mut plain = String::new();
            decoder.finish(&mut plain);
            if !plain.is_empty() {
                self.writer.args(&plain, &mut self.out);
            }
        } else if open.empty && !open.custom {
            // 没有参数的调用，有的客户端会去解析空串。
            self.writer.args("{}", &mut self.out);
        }
        self.writer.call_end(&mut self.out);
    }

    /// 工具调用还没写完时，后来的内容先排队。参数已经完整的可以先关上。
    fn queued(&mut self, item: impl FnOnce() -> Waiting) -> bool {
        while self.upstream != protocol::RESPONSES && self.open.as_ref().is_some_and(|o| o.empty || o.shape.whole()) {
            self.close();
            self.drain();
        }
        if self.open.is_none() {
            return false;
        }
        self.waiting.push_back(item());
        true
    }

    /// 写出排队的内容，直到又有一个没写完的调用。
    fn drain(&mut self) {
        while self.open.is_none()
            && let Some(next) = self.waiting.pop_front()
        {
            self.front += 1;
            match next {
                Waiting::Boundary => self.text_boundary(),
                Waiting::Text(text) => self.text(&text),
                Waiting::Refusal(text) => self.refusal(&text),
                Waiting::Image(url) => self.write_image(&url),
                Waiting::Cite(cite) => self.cite(cite),
                Waiting::Search(found) => self.searched(found),
                Waiting::Thinking(text) => self.thinking(&text),
                Waiting::Seal(value, redacted, of) => self.seal_from(of, &value, redacted),
                Waiting::Call { slot, id, name, args, ended, seal } => {
                    self.positions.remove(&slot);
                    self.signed_call(slot, &id, &name, &seal);
                    self.write_args(&args);
                    if ended || self.upstream != protocol::RESPONSES && !self.waiting.is_empty()
                        && self.open.as_ref().is_some_and(|o| o.shape.whole())
                    {
                        self.close();
                    }
                }
            }
        }
    }

    pub fn stop(&mut self, stop: Stop) {
        self.stop.get_or_insert(stop);
    }

    /// 上游说完了。
    pub fn finish(&mut self) {
        if self.finished {
            return;
        }
        while self.open.is_some() || !self.waiting.is_empty() {
            // 明确报长度上限时保留截断状态，客户端工具会把不完整的命令变成空命令。
            // 没有停止原因时，每个排队调用在写出前都要检查，不能只看第一个。
            if self.upstream == protocol::CHAT && self.stop.is_none()
                && self.open.as_ref().is_some_and(|o| o.shape.started && !o.shape.whole())
            {
                return self.fail("The upstream disconnected before finishing");
            }
            self.close();
            self.drain();
        }
        self.end_thought();
        let stop = match self.stop.unwrap_or_default() {
            Stop::End if self.called => Stop::ToolUse,
            stop => stop,
        };
        if stop == Stop::Pause && !matches!(self.client, protocol::MESSAGES | protocol::RESPONSES) {
            self.losses.add("response.stop_reason.pause_turn");
        }
        if self.refused && stop != Stop::Refusal && matches!(self.client, protocol::MESSAGES | protocol::GEMINI) {
            self.losses.add("response.refusal.finish_reason");
        }
        self.finished = true;
        if let Some(tokens) = std::mem::take(&mut self.scores).into_tokens() {
            self.writer.logprobs(tokens);
        }
        self.writer.finish(stop, &self.usage, &mut self.out);
    }

    /// 记下错误体里的错误码，之后的 `fail` 带给客户端：客户端靠它决定压缩还是重试。
    pub fn code_from(&mut self, body: &Node<'_>) {
        let error = body.get("error").unwrap_or(body);
        let nested = error.get("message").filter(|message| message.is_object());
        let code = ["code", "status", "type"].into_iter().find_map(|key| text_or_number(error, key)).or_else(|| {
            nested.and_then(|message| ["code", "type"].into_iter().find_map(|key| text_or_number(message, key)))
        });
        if let Some(code) = code {
            code.clone_into(&mut self.code);
        }
    }

    /// 用客户端协议的错误事件收尾，不补假的结束。
    pub fn fail(&mut self, message: &str) {
        if !std::mem::replace(&mut self.finished, true) {
            let mut message = Cow::Borrowed(message);
            if let Some(marker) = elaina_plugin::rejected(&self.code, &message) {
                if marker == "prompt_too_long" {
                    "context_length_exceeded".clone_into(&mut self.code);
                }
                // Claude Code 靠这个固定标记决定压缩或去掉旧推理重试。
                if self.client == protocol::MESSAGES {
                    message = format!("capability_rejected: {marker} {message}").into();
                }
            }
            self.writer.error(&message, &self.code, &mut self.out);
        }
    }
}

/// 本次转换里不重复的编号。
pub struct Ids {
    seed: u64,
    next: u32,
}

impl Ids {
    pub fn new(seed: u64) -> Ids {
        Ids { seed, next: 0 }
    }

    pub fn next(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}{:016x}{:04x}", self.seed, self.next)
    }

    /// 上游给了就用上游的。
    pub fn or_new(&mut self, id: &str, prefix: &str) -> String {
        if id.is_empty() { self.next(prefix) } else { id.to_owned() }
    }
}

/// 一次写完的响应里的一块。
pub enum Piece {
    Text(String, std::ops::Range<usize>),
    Refusal(String),
    Image(String),
    Search(Searched),
    Thinking { text: String, seal: Option<String> },
    Call { id: String, name: String, namespace: Option<String>, form: Form, args: String, seal: Option<String> },
}

#[derive(Default)]
pub struct Answer {
    pub tools: Option<std::sync::Arc<crate::responses::ToolSettings>>,
    pub id: String,
    pub model: String,
    pub pieces: Vec<Piece>,
    pub stop: Stop,
    pub usage: Usage,
    pub tier: String,
    pub cites: Vec<Cite>,
    pub logprobs: Option<String>,
}

impl Answer {
    pub fn refusal(&self) -> Option<String> {
        let mut parts = self.pieces.iter().filter_map(|piece| match piece {
            Piece::Refusal(text) => Some(text.as_str()),
            _ => None,
        });
        let mut text = parts.next()?.to_owned();
        for part in parts {
            text.push_str(part);
        }
        Some(text)
    }
}

/// 非流式：先攒着，结束时一次写出。
pub struct Collector {
    answer: Answer,
    write: fn(&Answer, &mut Ids, &mut String),
    ids: Ids,
    fresh: bool,
    boundary: bool,
    sign: Option<String>,
}

impl Collector {
    pub fn new(ids: Ids, tools: Option<std::sync::Arc<crate::responses::ToolSettings>>, write: fn(&Answer, &mut Ids, &mut String)) -> Collector {
        Collector { answer: Answer { tools, ..Answer::default() }, write, ids, fresh: true, boundary: false, sign: None }
    }
}

impl Writer for Collector {
    fn logprobs(&mut self, tokens: String) {
        self.answer.logprobs = Some(tokens);
    }

    fn tier(&mut self, tier: &str) {
        tier.clone_into(&mut self.answer.tier);
    }

    fn start(&mut self, id: &str, model: &str, _out: &mut String) {
        id.clone_into(&mut self.answer.id);
        model.clone_into(&mut self.answer.model);
    }

    fn text_boundary(&mut self, _out: &mut String) {
        self.boundary = true;
    }

    fn text(&mut self, text: &str, _out: &mut String) {
        let at = self.answer.cites.len();
        match self.answer.pieces.last_mut() {
            Some(Piece::Text(last, _)) if !self.boundary => last.push_str(text),
            _ => self.answer.pieces.push(Piece::Text(text.to_owned(), at..at)),
        }
        self.boundary = false;
    }

    fn refusal(&mut self, text: &str, _out: &mut String) {
        self.answer.pieces.push(Piece::Refusal(text.to_owned()));
    }

    fn image(&mut self, url: &str, _out: &mut String) {
        self.answer.pieces.push(Piece::Image(url.to_owned()));
    }

    fn sign(&mut self, seal: &str) {
        self.sign = Some(seal.to_owned());
    }

    fn searched(&mut self, found: &Searched, _out: &mut String) {
        self.answer.pieces.push(Piece::Search(found.clone()));
    }

    fn cite(&mut self, cite: &Cite, _out: &mut String) {
        self.answer.cites.push(cite.clone());
        if let Some(Piece::Text(_, range)) = self.answer.pieces.last_mut() {
            range.end = self.answer.cites.len();
        }
    }

    fn thinking(&mut self, text: &str, _out: &mut String) {
        match self.answer.pieces.last_mut() {
            Some(Piece::Thinking { text: last, .. }) if !self.fresh => last.push_str(text),
            _ => self.answer.pieces.push(Piece::Thinking { text: text.to_owned(), seal: None }),
        }
        self.fresh = false;
    }

    fn seal(&mut self, value: Option<&str>, _out: &mut String) {
        let value = value.map(str::to_owned);
        match self.answer.pieces.last_mut() {
            Some(Piece::Thinking { seal, .. }) if !self.fresh => *seal = value,
            _ => self.answer.pieces.push(Piece::Thinking { text: String::new(), seal: value }),
        }
        self.fresh = true;
    }

    fn call(&mut self, id: &str, name: &str, origin: Option<&Name>, _out: &mut String) {
        let id = self.ids.or_new(id, "call_");
        self.answer.pieces.push(Piece::Call {
            id,
            seal: self.sign.take(),
            name: origin.map_or(name, |n| &n.name).to_owned(),
            namespace: origin.and_then(|n| n.namespace.clone()),
            form: origin.map_or(Form::Function, |n| n.form),
            args: String::new(),
        });
    }

    fn args(&mut self, text: &str, _out: &mut String) {
        if let Some(Piece::Call { args, .. }) = self.answer.pieces.last_mut() {
            args.push_str(text);
        }
    }

    fn call_end(&mut self, _out: &mut String) {}

    fn finish(&mut self, stop: Stop, usage: &Usage, out: &mut String) {
        self.answer.stop = stop;
        self.answer.usage = *usage;
        (self.write)(&self.answer, &mut self.ids, out);
    }

    /// 非流式的错误由主程序写，这里不会走到。
    fn error(&mut self, _message: &str, _code: &str, _out: &mut String) {}
}

/// data URL 拆成类型和 base64。
pub fn data_url(url: &str) -> Option<(&str, &str)> {
    url.strip_prefix("data:")?.split_once(";base64,")
}

/// Unix 秒。
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs())
}
