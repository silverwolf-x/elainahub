//! 历史里由服务端跑的工具调用和结果，写成文字。只取可读的字段，base64 和密文不带。

use crate::json::{Fields, Kind, Node};
use crate::search;

/// Messages 的服务端工具调用块和结果块。不是这两类的给 `None`。时间和空间 O(块长度)。
/// 调用和结果分在两块，这里不配对：Messages 转出去的目标没有一个要按“没有结果”去掉它。
pub fn history(block: &Node<'_>) -> Option<String> {
    if let Some(text) = search::history(block) {
        return Some(text);
    }
    let kind = block.str("type")?;
    let input = block.get("input").map_or("{}", |n| n.raw);
    let name = block.str("name").unwrap_or_default();
    let mut text = match kind {
        "server_tool_use" => return Some(format!("[{name}: {input}]")),
        "mcp_tool_use" => {
            return Some(format!("[MCP tool {}/{name}: {input}]", block.str("server_name").unwrap_or_default()));
        }
        "mcp_tool_result" if block.get("is_error").and_then(Node::as_bool) == Some(true) => "[MCP tool error]".to_owned(),
        "mcp_tool_result" => "[MCP tool result]".to_owned(),
        "web_fetch_tool_result" | "code_execution_tool_result" | "bash_code_execution_tool_result"
        | "text_editor_code_execution_tool_result" | "tool_search_tool_result" => {
            format!("[{}]", kind.replace("_tool_result", " result"))
        }
        _ => return None,
    };
    if let Some(content) = block.get("content") {
        words(content, &mut text);
    }
    Some(text)
}

/// Responses 的 `code_interpreter_call`、`file_search_call`、`mcp_call`；没有结果时一并给出损失路径。字段见官方类型：
/// https://github.com/openai/openai-python/tree/main/src/openai/types/responses
/// 时间和空间 O(项长度)。
pub fn item(kind: &str, item: &mut Fields<'_>, status: Option<&str>) -> (String, Option<&'static str>) {
    let state = match status {
        Some("failed") => " failed",
        _ if search::unanswered(status) => " incomplete",
        _ => "",
    };
    let mut unanswered = search::unanswered(status);
    let (path, text) = match kind {
        "code_interpreter_call" => {
            let mut text = format!("[Code interpreter{state}]");
            for node in item.take("code").iter().chain(&item.list("outputs")) {
                words(node, &mut text);
            }
            ("input[].code_interpreter_call", text)
        }
        "file_search_call" => {
            let queries = item.list("queries");
            let queries = queries.iter().filter_map(Node::text).collect::<Vec<_>>().join(", ");
            let mut text = format!("[File search{state}: {queries}]");
            item.list("results").iter().for_each(|node| words(node, &mut text));
            ("input[].file_search_call", text)
        }
        _ => {
            let [server, name, input] = ["server_label", "name", "arguments"].map(|key| item.text(key).unwrap_or_default());
            let mut text = format!("[MCP tool{state} {server}/{name}: {input}]");
            let (output, error) = (item.take("output"), item.take("error"));
            // `status` 可省：没写又没有输出和错误，也是没有结果。
            unanswered |= status.is_none() && output.is_none() && error.is_none();
            if let Some(output) = output {
                words(&output, &mut text);
            }
            if let Some(error) = error {
                text.push_str("\nError:");
                words(&error, &mut text);
            }
            ("input[].mcp_call", text)
        }
    };
    (text, unanswered.then_some(path))
}

/// `data:[类型][;参数],内容` 形式的数据网址。`data: 42` 这样的普通文字不算。时间 O(文字长度)。
fn data_url(text: &str) -> bool {
    text.strip_prefix("data:").and_then(|rest| rest.split_once(',')).is_some_and(|(head, _)| !head.contains(char::is_whitespace))
}

/// 结果里可读的部分，一段一行。只认列出的键，图片和文件的数据（`data`、`blob`、`encrypted_*`）因此不会带上。
fn words(node: &Node<'_>, out: &mut String) {
    match &node.kind {
        Kind::Text(text) if !text.is_empty() && !data_url(text) => {
            out.push('\n');
            out.push_str(text);
        }
        Kind::List(items) => items.iter().for_each(|item| words(item, out)),
        Kind::Object(_) => {
            // 文件查看结果里的图片和 PDF，`content` 是 base64。
            let binary = matches!(node.str("file_type"), Some("image" | "pdf"));
            for key in ["filename", "url", "title", "text", "logs", "stdout", "stderr", "lines", "tool_name",
                "tool_references", "content", "source", "message", "error_code", "error_message"]
            {
                match node.get(key) {
                    Some(source) if key == "source" => {
                        if let Some(data) = source.get("data").filter(|_| source.str("type") == Some("text")) {
                            words(data, out);
                        }
                    }
                    Some(value) if !(binary && key == "content") => words(value, out),
                    _ => {}
                }
            }
            if node.number("return_code") != 0 {
                out.push_str(&format!("\nexit code {}", node.number("return_code")));
            }
        }
        _ => {}
    }
}
