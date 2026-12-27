//! 客户端自己执行、别的协议却没有的工具。原厂自己执行的（网页搜索等）不在这里。
//!
//! 自定义工具：Codex 的 `apply_patch` 收一段自由文本，别的协议没有这种工具，
//! 所以换成只有一个 `input` 字符串参数的函数，语法写进说明；模型调用它时再变回来。
//! 做法来自 pansy `proto/responses.rs:78-101、582-606`（MIT，提交 2c32011）。它等整段参数到齐，这里边到边解。
//!
//! 固定格式的工具：Anthropic 的 bash、编辑器、记忆，OpenAI 的 local_shell、shell、apply_patch、tool_search。
//! 参数由厂商定死，请求里不写，所以换成函数时把说明和 schema 补上。格式照两家 SDK 的类型写：
//! `openai-python` 的 `types/responses/`，`anthropic-sdk-python` 的 `types/beta/`，`claude-quickstarts` 的编辑器。
//! 操作屏幕的 computer 不转：它的坐标按 Claude 或 OpenAI 看图的比例给，别的模型算不准，会点错地方。
use crate::ir::{Text, Tool};
use crate::json::{self, Fields, Kind, Node, Unescape};

/// 工具在客户端协议里是哪一种，决定调用怎么变回去。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Form {
    #[default]
    Function,
    Custom,
    LocalShell,
    Shell,
    Patch,
    Search,
}

impl Form {
    /// Responses 的工具类型。返回 `None` 的由原厂执行，或者转不了。
    pub fn of_tool(kind: &str, tool: &Fields<'_>) -> Option<Form> {
        let says = |key: &str| tool.0.iter().find(|(k, _)| k == key).map(|(_, v)| v);
        let place = says("environment").and_then(|e| e.str("type")).unwrap_or("local");
        Some(match kind {
            "function" => Form::Function,
            "custom" => Form::Custom,
            "local_shell" => Form::LocalShell,
            "shell" if place == "local" => Form::Shell,
            "apply_patch" => Form::Patch,
            "tool_search" if says("execution").and_then(Node::text) == Some("client") => Form::Search,
            _ => return None,
        })
    }

    pub fn of_call(item: &str) -> Form {
        let all = [Form::Custom, Form::LocalShell, Form::Shell, Form::Patch, Form::Search];
        all.into_iter().find(|form| form.item() == item).unwrap_or_default()
    }

    /// 换成函数后叫什么。
    pub fn name(self) -> &'static str {
        match self {
            Form::Function | Form::Custom => "",
            Form::LocalShell => "local_shell",
            Form::Shell => "shell",
            Form::Patch => "apply_patch",
            Form::Search => "tool_search",
        }
    }

    /// Responses 里这种调用的 `type`。
    pub fn item(self) -> &'static str {
        match self {
            Form::Function => "function_call",
            Form::Custom => "custom_tool_call",
            Form::LocalShell => "local_shell_call",
            Form::Shell => "shell_call",
            Form::Patch => "apply_patch_call",
            Form::Search => "tool_search_call",
        }
    }

    /// 参数写在哪个键里。
    pub fn key(self) -> &'static str {
        match self {
            Form::Function | Form::Search => "arguments",
            Form::Custom => "input",
            Form::LocalShell | Form::Shell => "action",
            Form::Patch => "operation",
        }
    }

    /// 参数是字符串，边到边写。其余的是对象，到齐了才写得出来。
    pub fn streams(self) -> bool {
        matches!(self, Form::Function | Form::Custom)
    }

    /// 说明和 schema。`tool_search` 的由客户端自己写。
    pub fn documented(self) -> Option<(&'static str, &'static str)> {
        match self {
            Form::LocalShell => Some((
                "Runs one command on the user's machine and returns its output.",
                r#"{"type":"object","properties":{"command":{"type":"array","items":{"type":"string"},"description":"The program and its arguments."},"working_directory":{"type":"string","description":"Where to run it."},"timeout_ms":{"type":"integer","description":"Time limit in milliseconds."},"env":{"type":"object","additionalProperties":{"type":"string"},"description":"Environment variables to set."}},"required":["command"]}"#,
            )),
            Form::Shell => Some((
                "Runs shell commands on the user's machine and returns stdout, stderr and the exit code of each.",
                r#"{"type":"object","properties":{"commands":{"type":"array","items":{"type":"string"},"description":"Shell commands to run, in order."},"timeout_ms":{"type":"integer","description":"Time limit in milliseconds."},"max_output_length":{"type":"integer","description":"Maximum number of characters to capture from the output."}},"required":["commands"]}"#,
            )),
            Form::Patch => Some((
                "Creates, updates or deletes one file. For create_file, `diff` holds the whole file with every line prefixed by +. For update_file, `diff` holds hunks: a line starting with @@ (optionally followed by the enclosing function or class), then context lines prefixed by a space, removed lines by - and added lines by +, with about 3 lines of context and no line numbers. delete_file has no `diff`.",
                r#"{"type":"object","properties":{"type":{"type":"string","enum":["create_file","update_file","delete_file"]},"path":{"type":"string","description":"Path of the file."},"diff":{"type":"string","description":"Diff to apply."}},"required":["type","path"]}"#,
            )),
            Form::Function | Form::Custom | Form::Search => None,
        }
    }

    /// 历史里的调用换成函数参数：去掉空值，和函数里没有的 `type`。
    pub fn arguments<'a>(self, value: Node<'a>) -> Text<'a> {
        let fields = match value.kind {
            Kind::Object(fields) => fields,
            Kind::Text(text) => return text,
            _ => return "{}".into(),
        };
        let mut out = String::with_capacity(value.raw.len());
        json::object(&mut out, |o| {
            for (key, value) in fields.0.iter().filter(|(_, v)| !matches!(v.kind, Kind::Null)) {
                if self != Form::LocalShell || key != "type" {
                    o.raw(key, value.raw);
                }
            }
        });
        out.into()
    }

    /// 模型写的参数变回客户端要的对象。读不懂（多半是写到一半被截断）时命令留空：
    /// 客户端会报错，模型看得到，不会执行半条命令。
    pub fn payload(self, args: &str) -> String {
        let fields = json::parse(args.as_bytes()).ok().and_then(Node::into_fields).unwrap_or_default().0;
        let has = |key: &str| fields.iter().any(|(k, v)| k == key && !matches!(v.kind, Kind::Null));
        let commands = match self {
            Form::LocalShell => "command",
            Form::Shell => "commands",
            _ => "",
        };
        let mut out = String::with_capacity(args.len() + 32);
        json::object(&mut out, |o| {
            if self == Form::LocalShell {
                o.str("type", "exec");
            }
            for (key, value) in fields.iter().filter(|(key, _)| has(key)) {
                match value.text() {
                    _ if self == Form::LocalShell && key == "type" => {}
                    // 有的模型只有一条命令时不写成数组。
                    Some(one) if key == commands => o.list(key, |l| l.str(one)),
                    _ => o.raw(key, value.raw),
                }
            }
            if !commands.is_empty() && !has(commands) {
                o.raw(commands, "[]");
            }
            if self == Form::LocalShell && !has("env") {
                o.raw("env", "{}");
            }
            if self == Form::Patch && !has("type") {
                o.raw("type", r#""update_file""#);
            }
        });
        out
    }
}

const EDITOR: &str = "Views, creates and edits text files. Commands: `view` shows a file with line numbers, or lists a directory; `create` writes a new file; `str_replace` replaces `old_str`, which must match exactly one place, with `new_str`; `insert` adds text after line `insert_line`, where 0 is the start of the file";

/// Anthropic 定义、客户端执行的工具：说明和 schema。其余的返回 `None`。
/// 调用和结果本来就是普通的 `tool_use` 和 `tool_result`，不用变回来。
pub fn anthropic(kind: &str) -> Option<(String, &'static str)> {
    let (family, date) = kind.rsplit_once('_')?;
    // 这两版插入的文字写在 `new_str` 里，还能撤销。
    let early = matches!(date, "20241022" | "20250124");
    Some(match family {
        "bash" => (
            "Runs a command in a bash session on the user's machine. The session keeps its state between calls. Set `restart` to start a new one.".into(),
            r#"{"type":"object","properties":{"command":{"type":"string","description":"The command to run. Required unless restart is true."},"restart":{"type":"boolean","description":"Restart the session."}}}"#,
        ),
        "text_editor" if early => (
            format!("{EDITOR}, taken from `new_str`; `undo_edit` reverts the last edit to the file."),
            r#"{"type":"object","properties":{"command":{"type":"string","enum":["view","create","str_replace","insert","undo_edit"]},"path":{"type":"string","description":"Absolute path of the file or directory."},"view_range":{"type":"array","items":{"type":"integer"},"description":"For view: first and last line, 1-based. -1 means the end of the file."},"file_text":{"type":"string","description":"For create: the whole content."},"old_str":{"type":"string","description":"For str_replace: the text to replace."},"new_str":{"type":"string","description":"For str_replace: the new text. For insert: the text to add."},"insert_line":{"type":"integer","description":"For insert: the line to add after."}},"required":["command","path"]}"#,
        ),
        "text_editor" => (
            format!("{EDITOR}, taken from `insert_text`."),
            r#"{"type":"object","properties":{"command":{"type":"string","enum":["view","create","str_replace","insert"]},"path":{"type":"string","description":"Absolute path of the file or directory."},"view_range":{"type":"array","items":{"type":"integer"},"description":"For view: first and last line, 1-based. -1 means the end of the file."},"file_text":{"type":"string","description":"For create: the whole content."},"old_str":{"type":"string","description":"For str_replace: the text to replace."},"new_str":{"type":"string","description":"For str_replace: the new text."},"insert_line":{"type":"integer","description":"For insert: the line to add after."},"insert_text":{"type":"string","description":"For insert: the text to add."}},"required":["command","path"]}"#,
        ),
        "memory" => (
            "Keeps notes for later conversations as files under /memories. View that directory before starting a task, and save what will be useful later.".into(),
            r#"{"type":"object","properties":{"command":{"type":"string","enum":["view","create","str_replace","insert","delete","rename"]},"path":{"type":"string","description":"File or directory under /memories. Used by every command except rename."},"view_range":{"type":"array","items":{"type":"integer"},"description":"For view: first and last line."},"file_text":{"type":"string","description":"For create: the whole content."},"old_str":{"type":"string","description":"For str_replace: the text to replace."},"new_str":{"type":"string","description":"For str_replace: the new text."},"insert_line":{"type":"integer","description":"For insert: the line to add at."},"insert_text":{"type":"string","description":"For insert: the text to add."},"old_path":{"type":"string","description":"For rename: the current path."},"new_path":{"type":"string","description":"For rename: the new path."}},"required":["command"]}"#,
        ),
        _ => return None,
    })
}

pub const SCHEMA: &str = r#"{"type":"object","properties":{"input":{"type":"string","description":"The tool's raw input."}},"required":["input"]}"#;

/// 给模型看的说明。
pub fn description(tool: &Tool<'_>) -> String {
    let mut text = tool.description.clone().unwrap_or_default().into_owned();
    let format = json::parse(tool.schema.as_bytes()).ok();
    // Chat 的写法多包一层 `grammar`。
    let grammar = format.as_ref().map(|f| f.get("grammar").unwrap_or(f));
    if let Some(grammar) = grammar.and_then(|f| f.str("definition")) {
        text.push_str("\n\nThe input follows this grammar:\n");
        text.push_str(grammar);
    }
    text
}

/// 历史里的调用换成函数参数。
pub fn arguments(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    json::object(&mut out, |o| o.str("input", input));
    out
}

enum State {
    /// 还没见到 `{"input":"`。
    Opening,
    Inside(Unescape),
    Done,
}

/// 从函数参数里逐段解出原始输入。每段 O(段长)。
pub struct Decoder {
    raw: String,
    state: State,
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder { raw: String::new(), state: State::Opening }
    }

    pub fn feed(&mut self, text: &str, out: &mut String) {
        match &mut self.state {
            State::Opening => {
                self.raw.push_str(text);
                if let Some(at) = opening(&self.raw) {
                    let rest = self.raw.split_off(at);
                    self.state = State::Inside(Unescape::default());
                    self.feed(&rest, out);
                }
            }
            State::Inside(unescape) => {
                if unescape.feed(text, out).is_some() {
                    self.state = State::Done;
                }
            }
            State::Done => {}
        }
    }

    /// 参数到齐了。模型没按约定写参数时，尽量找出它想写的那一段。
    pub fn finish(mut self, out: &mut String) {
        match &mut self.state {
            State::Opening => out.push_str(&salvage(&self.raw)),
            State::Inside(unescape) => unescape.finish(out),
            State::Done => {}
        }
    }
}

fn opening(raw: &str) -> Option<usize> {
    let rest =
        ["{", "\"input\"", ":", "\""].iter().try_fold(raw, |rest, token| rest.trim_start().strip_prefix(token))?;
    Some(raw.len() - rest.len())
}

fn salvage(raw: &str) -> String {
    let Ok(node) = json::parse(raw.as_bytes()) else { return raw.to_owned() };
    let input = node.get("input").or(match &node.kind {
        Kind::Object(fields) if fields.0.len() == 1 => Some(&fields.0[0].1),
        _ => None,
    });
    match input {
        Some(value) => value.text().unwrap_or(value.raw).to_owned(),
        None => raw.to_owned(),
    }
}
