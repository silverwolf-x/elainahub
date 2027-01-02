//! 中间表示。每个协议只要一个读取函数和一个写出函数，不必两两互写。
//! 文本都借用请求原文，图片只在写出时复制一次。
//! 移植自 pansy `crates/pansy-gateway/src/ir.rs`（MIT，提交 2c32011），改成借用，补了缓存断点、结构化输出和来源标记。
use std::borrow::Cow;

use elaina_plugin::protocol;

use crate::custom_tools::Form;
use crate::json::{Fields, Kind, Node, escape};
use crate::search::Search;

pub type Text<'a> = Cow<'a, str>;

pub fn unsupported() -> String {
    elaina_plugin::said!("unsupported_media").to_string()
}

/// Chat 和 Responses 都用字符串或块数组。文件编号只在原厂有意义，不能当成空内容。
pub fn content_parts<'a>(
    content: Option<Node<'a>>,
    mut read: impl FnMut(Node<'a>) -> Option<Part<'a>>,
) -> Result<Vec<Part<'a>>, String> {
    let mut parts = Vec::new();
    match content.map(|n| n.kind) {
        Some(Kind::Text(text)) if !text.is_empty() => parts.push(Part::Text(Block::new(text))),
        Some(Kind::List(items)) => {
            for item in items {
                if item.str("type") == Some("refusal") && item.get("refusal").and_then(Node::text).is_none() {
                    return Err("A refusal content block requires a refusal string".to_owned());
                }
                let missing = match item.str("type") {
                    Some("file" | "input_file") => Some("file"),
                    Some("input_image" | "output_image" | "image_url") => Some("image"),
                    Some("input_audio") => Some("audio"),
                    Some("video_url") => Some("video"),
                    _ => None,
                };
                if let Some(part) = read(item).or_else(|| missing.map(Part::Missing)) {
                    parts.push(part);
                }
            }
        }
        _ => {}
    }
    Ok(parts)
}

#[derive(Default)]
pub struct Request<'a> {
    pub system: Vec<Block<'a>>,
    pub messages: Vec<Message<'a>>,
    pub tools: Vec<Tool<'a>>,
    pub tool_choice: Option<Choice<'a>>,
    /// 联网搜索，厂商自己执行。
    pub search: Option<Search<'a>>,
    pub parallel: Option<bool>,
    pub max_tokens: Option<u64>,
    /// 数字照原文搬，不换算、不改写法。
    pub temperature: Option<&'a str>,
    pub top_p: Option<&'a str>,
    pub top_k: Option<&'a str>,
    pub stop: Vec<Text<'a>>,
    pub reasoning: Option<Reasoning>,
    pub format: Option<Format<'a>>,
    pub verbosity: Option<Text<'a>>,
    pub tier: Option<Text<'a>>,
    pub user: Option<Text<'a>>,
    /// OpenAI 客户端的 `prompt_cache_key`。和用户标识分开存，各写各的。
    pub cache_key: Option<Text<'a>>,
    /// Messages 顶层的自动断点。
    pub cache: Option<Mark<'a>>,
    /// Chat 客户端要不要末尾的用量块。
    pub usage_chunk: bool,
    /// 客户端说了不要看思考。
    pub hide_thoughts: bool,
    pub seed: Option<&'a str>,
    pub presence_penalty: Option<&'a str>,
    pub frequency_penalty: Option<&'a str>,
    pub logprobs: Option<u8>,
}

/// 一段文字，和它后面的缓存断点。
#[derive(Clone)]
pub struct Block<'a> {
    pub seal: Option<Seal<'a>>,
    pub text: Text<'a>,
    pub cache: Option<Mark<'a>>,
}

impl<'a> Block<'a> {
    pub fn new(text: impl Into<Text<'a>>) -> Self {
        Block { seal: None, text: text.into(), cache: None }
    }
}

#[derive(Clone, Copy)]
pub struct Mark<'a> {
    /// `cache_control` 的原文，带着有效期。
    pub raw: &'a str,
    /// 丢掉时报告的路径。
    pub path: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    User,
    Assistant,
    System,
    Developer,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
            Self::Developer => "developer",
        }
    }
}

pub struct Message<'a> {
    pub role: Role,
    pub parts: Vec<Part<'a>>,
}

pub enum Part<'a> {
    Text(Block<'a>),
    Refusal(Block<'a>),
    Media(Media<'a>),
    /// 原厂的文件编号等无法跨协议读取的附件，留到知道所在轮次时再处理。
    Missing(&'static str),
    /// 历史里服务端工具的调用或结果；还没有结果的带上去掉它时记的损失路径。按目标适配时落成文字或去掉。
    Hosted(Block<'a>, Option<&'static str>),
    Thinking(Thinking<'a>),
    Call(Call<'a>),
    Result(ToolResult<'a>),
}

/// 图片或文件。
pub struct Media<'a> {
    pub seal: Option<Seal<'a>>,
    pub image: bool,
    pub source: Source<'a>,
    pub name: Option<Text<'a>>,
    /// OpenAI 的图片清晰度。
    pub detail: Option<Text<'a>>,
    pub cache: Option<Mark<'a>>,
}

impl Media<'_> {
    pub fn chat_audio_format(&self) -> Option<&'static str> {
        let Source::Data { mime, .. } = &self.source else { return None };
        let mime = mime.split(';').next()?.trim();
        if ["audio/wav", "audio/x-wav"].iter().any(|kind| mime.eq_ignore_ascii_case(kind)) {
            Some("wav")
        } else if ["audio/mpeg", "audio/mp3"].iter().any(|kind| mime.eq_ignore_ascii_case(kind)) {
            Some("mp3")
        } else {
            None
        }
    }

    /// 声明的 MIME 优先，缺省时才看扩展名。
    pub fn kind_av(&self) -> Option<&'static str> {
        match &self.source {
            Source::Data { mime, .. } | Source::Url(_, Some(mime)) => match mime.split('/').next()? {
                "audio" => Some("audio"),
                "video" => Some("video"),
                _ => None,
            },
            Source::Url(url, None) if !self.image => {
                let path = url.split(['?', '#']).next()?;
                match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
                    "mp4" | "mov" | "webm" => Some("video"),
                    "mp3" | "wav" | "ogg" | "flac" | "m4a" => Some("audio"),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

pub enum Source<'a> {
    Data { mime: Text<'a>, data: Text<'a> },
    Url(Text<'a>, Option<Text<'a>>),
}

pub struct Thinking<'a> {
    pub text: Text<'a>,
    pub seal: Option<Seal<'a>>,
}

/// 厂商对推理的签名，只有它自己认。
#[derive(Clone)]
pub struct Seal<'a> {
    pub vendor: Text<'a>,
    pub value: Text<'a>,
    /// 整段推理都是密文（`redacted_thinking`）。
    pub redacted: bool,
}

pub struct Call<'a> {
    pub seal: Option<Seal<'a>>,
    pub id: Text<'a>,
    pub name: Text<'a>,
    /// JSON 原文。自定义工具是原始输入。
    pub args: Text<'a>,
    pub custom: bool,
    pub cache: Option<Mark<'a>>,
}

pub struct ToolResult<'a> {
    pub id: Text<'a>,
    /// Gemini 靠名字配对。
    pub name: Option<Text<'a>>,
    /// 只有文字和图片。
    pub parts: Vec<Part<'a>>,
    pub failed: bool,
    pub cache: Option<Mark<'a>>,
}

impl ToolResult<'_> {
    /// 文字部分拼成一段，给只收字符串的协议。
    pub fn text(&self) -> Text<'_> {
        joined(self.parts.iter().filter_map(|p| if let Part::Text(b) = p { Some(&b.text) } else { None }), "\n")
    }

    pub fn media(&self) -> impl Iterator<Item = &Media<'_>> {
        self.parts.iter().filter_map(|p| if let Part::Media(m) = p { Some(m) } else { None })
    }
}

pub struct Tool<'a> {
    pub name: Text<'a>,
    /// Codex 给 MCP 工具分的组。
    pub namespace: Option<Text<'a>>,
    pub description: Option<Text<'a>>,
    /// 参数的 JSON Schema 原文。自定义工具是它的语法。
    pub schema: Text<'a>,
    pub strict: bool,
    pub form: Form,
    pub cache: Option<Mark<'a>>,
}

pub enum Choice<'a> {
    Auto,
    None,
    Required,
    Search,
    Tool(Text<'a>),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    /// 从低到高，下标就是 `about::EFFORTS` 的下标。
    pub const ALL: [Effort; 7] =
        [Effort::None, Effort::Minimal, Effort::Low, Effort::Medium, Effort::High, Effort::Xhigh, Effort::Max];

    pub fn parse(name: &str) -> Option<Effort> {
        Some(match name.to_ascii_lowercase().as_str() {
            "none" => Effort::None,
            "minimal" => Effort::Minimal,
            "low" => Effort::Low,
            "medium" => Effort::Medium,
            "high" => Effort::High,
            "xhigh" => Effort::Xhigh,
            "max" => Effort::Max,
            _ => return None,
        })
    }

    /// OpenAI 的写法，最高一档叫 xhigh。
    pub fn openai(self) -> &'static str {
        match self {
            Effort::None => "none",
            Effort::Minimal => "minimal",
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh | Effort::Max => "xhigh",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Reasoning {
    pub effort: Option<Effort>,
    pub budget: Option<u64>,
}

impl Reasoning {
    /// 入口共用：给了强度或预算照写；只要求显示思考（或预算写负数）时开着、强度由模型定；都没写不开。照 CLIProxyAPI。
    pub fn read(effort: Option<Effort>, budget: Option<u64>, shown: bool) -> Option<Reasoning> {
        (effort.is_some() || budget.is_some() || shown).then_some(Reasoning { effort, budget })
    }

    /// 开着，强度由模型定。
    pub fn auto(&self) -> bool {
        self.effort.is_none() && self.budget.is_none()
    }

    pub fn off(&self) -> bool {
        self.effort == Some(Effort::None) || self.budget == Some(0)
    }

    /// 只给了预算时折算成强度。档位照 AxonHub。
    pub fn effort(&self) -> Option<Effort> {
        self.effort.or_else(|| {
            self.budget.map(|b| match b {
                0 => Effort::None,
                ..=5000 => Effort::Low,
                ..=15000 => Effort::Medium,
                ..=30000 => Effort::High,
                _ => Effort::Xhigh,
            })
        })
    }

    /// 只给了强度时折算成预算。Gemini 的档位，照 AxonHub。
    pub fn budget(&self) -> u64 {
        self.budget.unwrap_or(match self.effort {
            Some(Effort::None) => 0,
            Some(Effort::Minimal) => 1024,
            Some(Effort::Low) => 1024,
            Some(Effort::Medium) | None => 8192,
            Some(Effort::High) => 24_576,
            Some(Effort::Xhigh | Effort::Max) => 63_999,
        })
    }
}

pub enum Format<'a> {
    Json,
    Schema { name: Option<Text<'a>>, description: Option<Text<'a>>, schema: Text<'a>, strict: bool },
}

/// 目标协议没有的字段，在客户端协议里叫什么。
#[derive(Clone, Copy)]
pub enum Field {
    Seed,
    PresencePenalty,
    FrequencyPenalty,
    Temperature,
    TopP,
    TopK,
    Stop,
    Parallel,
    Reasoning,
    Verbosity,
    Tier,
    User,
    Format,
    Thinking,
    Failed,
    Orphan,
    Unanswered,
    FileName,
    Choice,
}

impl Field {
    pub fn path(self, client: u8) -> &'static str {
        let all: [&'static str; 4] = match self {
            Field::Temperature => ["temperature", "temperature", "temperature", "generationConfig.temperature"],
            Field::TopP => ["top_p", "top_p", "top_p", "generationConfig.topP"],
            Field::TopK => ["top_k", "top_k", "top_k", "generationConfig.topK"],
            Field::Stop => ["stop", "stop", "stop_sequences", "generationConfig.stopSequences"],
            Field::Parallel => [
                "parallel_tool_calls",
                "parallel_tool_calls",
                "tool_choice.disable_parallel_tool_use",
                "toolConfig.functionCallingConfig",
            ],
            Field::Reasoning => ["reasoning_effort", "reasoning", "thinking", "generationConfig.thinkingConfig"],
            Field::Seed => ["seed", "seed", "seed", "generationConfig.seed"],
            Field::PresencePenalty => {
                ["presence_penalty", "presence_penalty", "presence_penalty", "generationConfig.presencePenalty"]
            }
            Field::FrequencyPenalty => {
                ["frequency_penalty", "frequency_penalty", "frequency_penalty", "generationConfig.frequencyPenalty"]
            }
            Field::Verbosity => ["verbosity", "text.verbosity", "verbosity", "verbosity"],
            Field::Tier => ["service_tier", "service_tier", "service_tier", "service_tier"],
            Field::User => ["user", "prompt_cache_key", "metadata.user_id", "user"],
            Field::Format => {
                ["response_format", "text.format", "output_config.format", "generationConfig.responseJsonSchema"]
            }
            Field::Thinking => [
                "messages[].reasoning_content",
                "input[].reasoning",
                "messages[].content[].thinking",
                "contents[].parts[].thought",
            ],
            Field::Failed => [
                "messages[].is_error",
                "input[].is_error",
                "messages[].content[].is_error",
                "contents[].parts[].functionResponse.response.error",
            ],
            Field::Orphan => [
                "messages[].tool_call_id",
                "input[].call_id",
                "messages[].content[].tool_use_id",
                "contents[].parts[].functionResponse",
            ],
            Field::Unanswered => [
                "messages[].tool_calls[]",
                "input[].function_call",
                "messages[].content[].tool_use",
                "contents[].parts[].functionCall",
            ],
            Field::FileName => [
                "messages[].content[].file.filename",
                "input[].content[].filename",
                "messages[].content[].title",
                "contents[].parts[].inlineData.displayName",
            ],
            Field::Choice => ["tool_choice", "tool_choice", "tool_choice", "toolConfig.functionCallingConfig"],
        };
        all[usize::from(client.min(protocol::GEMINI))]
    }
}

/// 转换时丢掉的字段。去重，至多 32 条。
#[derive(Default)]
pub struct Losses {
    pub list: Vec<String>,
    /// 前多少条已经报给主程序。
    pub told: usize,
}

const MAX_LOSSES: usize = 32;

impl Losses {
    pub fn add(&mut self, path: &str) {
        if self.list.len() < MAX_LOSSES && !self.list.iter().any(|p| p == path) {
            self.list.push(path.to_owned());
        }
    }

    /// 对象里剩下的都是没读懂的键。空值和 false 写不写都一样，不算丢失。
    pub fn rest(&mut self, prefix: &str, fields: Fields<'_>) {
        for (key, value) in fields.remaining() {
            let blank = match &value.kind {
                Kind::Null | Kind::Bool(false) => true,
                Kind::List(items) => items.is_empty(),
                Kind::Object(fields) => fields.0.is_empty(),
                _ => false,
            };
            if !blank {
                self.add(&format!("{prefix}{key}"));
            }
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Stop {
    #[default]
    End,
    MaxTokens,
    ToolUse,
    Sequence,
    Refusal,
    Pause,
}

/// `input` 含缓存读写，`output` 含推理。
#[derive(Clone, Copy, Default)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
    pub input_details: crate::token_details::TokenDetails,
    pub output_details: crate::token_details::TokenDetails,
}

impl Usage {
    /// 流里分几次报告，每次只有一部分，取最大的。
    pub fn merge(&mut self, other: Usage) {
        self.input = self.input.max(other.input);
        self.output = self.output.max(other.output);
        self.cache_read = self.cache_read.max(other.cache_read);
        self.cache_write = self.cache_write.max(other.cache_write);
        self.reasoning = self.reasoning.max(other.reasoning);
    }
}

/// 保留用户上传的轮次边界，工具结果仍和该轮的正文放在一起。
pub fn push<'a>(messages: &mut Vec<Message<'a>>, role: Role, parts: Vec<Part<'a>>) {
    match messages.last_mut() {
        _ if parts.is_empty() => {}
        Some(last) if last.role == role && (role != Role::User
            || matches!(parts.first(), Some(Part::Result(_)))
            || matches!(last.parts.last(), Some(Part::Result(_)))) => last.parts.extend(parts),
        _ => messages.push(Message { role, parts }),
    }
}

/// 只有一段时不复制。
pub fn joined<'b>(texts: impl Iterator<Item = &'b Text<'b>>, between: &str) -> Text<'b> {
    let mut out = Cow::Borrowed("");
    for text in texts.filter(|t| !t.is_empty()) {
        if out.is_empty() {
            out = Cow::Borrowed(&**text);
        } else {
            let whole = out.to_mut();
            whole.push_str(between);
            whole.push_str(text);
        }
    }
    out
}

/// `data:` 网址拆成类型和 base64。
pub fn source_of<'a>(url: Text<'a>) -> Source<'a> {
    let split = |url: &str| {
        let (meta, _) = url.strip_prefix("data:")?.split_once(',')?;
        Some((meta.strip_suffix(";base64")?.len(), meta.len()))
    };
    let Some((mime, meta)) = split(&url) else { return Source::Url(url, None) };
    let (mime, data) = ("data:".len().."data:".len() + mime, "data:".len() + meta + 1);
    match url {
        Cow::Borrowed(url) => Source::Data { mime: url[mime].into(), data: url[data..].into() },
        Cow::Owned(url) => Source::Data { mime: url[mime].to_owned().into(), data: url[data..].to_owned().into() },
    }
}

/// 图片写成网址。
pub fn write_url(out: &mut String, source: &Source<'_>) {
    out.push('"');
    match source {
        Source::Url(url, _) => escape(out, url),
        Source::Data { mime, data } => {
            out.push_str("data:");
            escape(out, mime);
            out.push_str(";base64,");
            escape(out, data);
        }
    }
    out.push('"');
}

/// 字符串，或一组带 `text` 的块。
pub fn text_of<'a>(node: Node<'a>) -> Text<'a> {
    match node.kind {
        Kind::Text(text) => text,
        Kind::List(items) => {
            let texts: Vec<Text<'a>> = items
                .into_iter()
                .filter_map(|item| match item.kind {
                    Kind::Text(text) => Some(text),
                    Kind::Object(mut fields) => fields.text("text"),
                    _ => None,
                })
                .collect();
            match <[Text<'a>; 1]>::try_from(texts) {
                Ok([one]) => one,
                Err(texts) => joined(texts.iter(), "\n").into_owned().into(),
            }
        }
        _ => "".into(),
    }
}

/// 上游的错误码归到哪个状态。各家叫法不同，认不出的当上游故障。
pub fn status_of_code(code: &str) -> u16 {
    let has = |names: &[&str]| names.iter().any(|name| code.contains(name));
    if has(&["rate_limit", "quota", "RESOURCE_EXHAUSTED"]) {
        429
    } else if has(&["context_length", "invalid_request", "INVALID_ARGUMENT"]) {
        400
    } else if has(&["overloaded", "UNAVAILABLE"]) {
        503
    } else {
        502
    }
}
