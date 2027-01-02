//! 联网搜索：Claude 的 `web_search_*`、Responses 的 `web_search`、Gemini 的 `googleSearch` 互转。
//! 客户端回传的合成搜索结果转成历史文字。时间和空间 O(来源总长)。
use std::collections::HashMap;

use elaina_plugin::{class, mark, protocol};

use crate::flow::{Flow, SearchStatus, Searched};
use crate::ir::{Block, Choice, Losses, Request, Text};
use crate::json::{self, Fields, Kind, List, Node, Object};
use crate::Context;

/// 只认这两版 Claude 的搜索工具，别的版本按原厂专属工具处理。
pub const CLAUDE: [&str; 2] = ["web_search_20250305", "web_search_20260209"];
/// 去掉可选的搜索时加在系统提示词最后。
const NOTE: &str = "Web search is unavailable for this request. Do not claim or imply that you searched the web; \
                    if the answer needs a search, say that you could not search.";
pub fn responses_kind(kind: &str) -> bool {
    matches!(kind, "web_search" | "web_search_2025_08_26" | "web_search_preview" | "web_search_preview_2025_03_11")
}

/// 客户端声明的联网搜索。域名列表保留 JSON 原文。
pub struct Search<'a> {
    pub name: Text<'a>,
    pub max_uses: Option<u64>,
    allowed: Option<&'a str>,
    blocked: Option<&'a str>,
    location: Option<Node<'a>>,
    cached_only: bool,
}

impl<'a> Search<'a> {
    /// Messages 把域名写在工具上，Responses 写在 `filters` 里。
    pub fn read(request: &mut Request<'a>, mut tool: Fields<'a>, losses: &mut Losses) -> Result<(), String> {
        let invalid = || elaina_plugin::said!("search_limits").to_string();
        let live = tool.take("external_web_access").map(|value| value.as_bool().ok_or_else(invalid)).transpose()?;
        if request.search.is_some() {
            return Err(invalid());
        }
        let name = tool.text("name").unwrap_or("web_search".into());
        let mut filters = match tool.take("filters") {
            Some(node) => node.into_fields().ok_or_else(invalid)?,
            None => Fields::default(),
        };
        let mut domains = |keys: &[&str]| {
            let mut list = None;
            for key in keys {
                for node in [tool.take(key), filters.take(key)].into_iter().flatten() {
                    let Kind::List(items) = &node.kind else { return Err(invalid()) };
                    if items.is_empty() {
                        continue;
                    }
                    if list.is_some() || items.iter().any(|v| v.text().is_none_or(|s| s.trim().is_empty())) {
                        return Err(invalid());
                    }
                    list = Some(node.raw);
                }
            }
            Ok(list)
        };
        let allowed = domains(&["allowed_domains"])?;
        let blocked = domains(&["blocked_domains", "excludeDomains", "exclude_domains"])?;
        let max_uses = tool.take("max_uses").as_ref().map(limit).transpose()?;
        let location = tool.take("user_location").filter(Node::is_object);
        losses.rest("tools[].filters.", filters);
        losses.rest("tools[].", tool);
        request.search = Some(Search { name, max_uses, allowed, blocked, location, cached_only: live == Some(false) });
        Ok(())
    }

    fn location(&self, o: &mut Object<'_>) {
        let Some(place) = &self.location else { return };
        let place = place.get("approximate").unwrap_or(place);
        o.object("user_location", |o| {
            o.str("type", place.str("type").unwrap_or("approximate"));
            for key in ["city", "country", "region", "timezone"] {
                if let Some(value) = place.str(key) {
                    o.str(key, value);
                }
            }
        });
    }

    pub fn write_responses(&self, list: &mut List<'_>) {
        list.object(|o| {
            o.str("type", "web_search");
            if let Some(domains) = self.allowed {
                o.object("filters", |o| o.raw("allowed_domains", domains));
            }
            self.location(o);
        });
    }

    pub fn write_claude(&self, list: &mut List<'_>) {
        list.object(|o| {
            o.str("type", CLAUDE[0]);
            o.str("name", "web_search");
            if let Some(limit) = self.max_uses {
                o.put("max_uses", limit);
            }
            for (key, value) in [("allowed_domains", self.allowed), ("blocked_domains", self.blocked)] {
                if let Some(value) = value {
                    o.raw(key, value);
                }
            }
            self.location(o);
        });
    }

    pub fn write_gemini(&self, list: &mut List<'_>, losses: &mut Losses) {
        list.object(|o| o.object("googleSearch", |_| {}));
        if self.location.is_some() {
            losses.add("tools[].user_location");
        }
    }
}

pub fn limit(node: &Node<'_>) -> Result<u64, String> {
    node.raw.parse::<u64>().ok().filter(|limit| *limit > 0)
        .ok_or_else(|| elaina_plugin::said!("search_limits").to_string())
}

/// 必须搜索却搜不了就报错换候选。可选的搜索不能挡请求：去掉它，告诉模型，照常发送。
/// 不看“原厂专属工具处理方式”，联网搜索单独校验。时间 O(工具数)，额外空间 O(1)。
pub fn settle(request: &mut Request<'_>, context: &mut Context<'_>, upstream: u8) -> Result<(), String> {
    if matches!(request.tool_choice, Some(Choice::None | Choice::Tool(_))) {
        request.search = None;
    }
    if context.class == class::COMPACTION && request.search.is_some() {
        if matches!(request.tool_choice, Some(Choice::Search)) {
            request.tool_choice = None;
        }
        context.losses.add("tools[].web_search (compaction)");
        request.search = None;
        return Ok(());
    }
    let Some(search) = &request.search else {
        return if matches!(request.tool_choice, Some(Choice::Search)) {
            Err(elaina_plugin::said!("search_not_declared").to_string())
        } else {
            Ok(())
        };
    };
    let forced = match request.tool_choice {
        Some(Choice::Search) => true,
        Some(Choice::Required) => request.tools.is_empty(),
        _ => false,
    };
    let Err(reason) = searchable(request, search, context, upstream, forced) else {
        // 上游限不了次数时去掉上限照搜，sub2api、AxonHub、CLIProxyAPI、new-api、magpie 都这么做。
        if search.max_uses.is_some() && !limits_uses(context, upstream) {
            context.losses.add("tools[].max_uses");
            request.search.as_mut().expect("search declared").max_uses = None;
        }
        return Ok(());
    };
    // 只带搜索的请求去掉搜索就没用了，和必须搜索一样按 R14 换候选，都不能搜时返回原因。
    if forced || request.tools.is_empty() {
        return Err(reason.message());
    }
    context.losses.add(&reason.loss());
    request.search = None;
    request.system.push(Block::new(NOTE));
    Ok(())
}

enum Blocked {
    Limits,
    OffMessages,
    OffNative,
    Denied(String),
}

impl Blocked {
    fn message(self) -> String {
        match self {
            Self::Limits => elaina_plugin::said!("search_limits").to_string(),
            Self::OffMessages => elaina_plugin::said!("search_off_messages").to_string(),
            Self::OffNative => elaina_plugin::said!("search_off_native").to_string(),
            Self::Denied(source) => elaina_plugin::said!("search_denied", source = source).to_string(),
        }
    }

    fn loss(self) -> String {
        let reason = match self {
            Self::Limits => "search_limits".to_owned(),
            Self::OffMessages => "search_off_messages".to_owned(),
            Self::OffNative => "search_off_native".to_owned(),
            Self::Denied(source) if source.is_empty() => "search_denied".to_owned(),
            Self::Denied(source) => format!("search_denied:{source}"),
        };
        format!("tools[].web_search ({reason})")
    }
}

/// 依次看限制和选择能否保留、收费许可、端点能力，不能搜时给出原因。
fn searchable(
    request: &Request<'_>, search: &Search<'_>, context: &Context<'_>, upstream: u8, forced: bool,
) -> Result<(), Blocked> {
    let messages = upstream == protocol::MESSAGES;
    let preserves = !search.cached_only && match upstream {
        protocol::RESPONSES => search.blocked.is_none(),
        protocol::MESSAGES => !(search.allowed.is_some() && search.blocked.is_some())
            && !request.tools.iter().any(|tool| tool.name == "web_search"),
        protocol::GEMINI => request.tools.is_empty() && search.allowed.is_none() && search.blocked.is_none() && !forced,
        _ => false,
    };
    if !preserves {
        return Err(Blocked::Limits);
    }
    if messages && !context.settings.claude_search {
        return Err(Blocked::OffMessages);
    }
    if !messages && !context.settings.paid_search {
        return Err(Blocked::OffNative);
    }
    let capability = context.quirks.get("web_search");
    let supported = capability.and_then(|value| value.get("supported")).and_then(Node::as_bool);
    // 渠道没说就看价表的 `supports_web_search`。都没说时，必须搜索的照发，由上游决定。
    if !supported.unwrap_or(forced || context.about.can & (1 << 10) != 0) {
        let source = capability.and_then(|value| value.str("source")).unwrap_or_default();
        return Err(Blocked::Denied(source.to_owned()));
    }
    Ok(())
}

/// `max_uses` 是 Messages 的标准字段，别的上游要渠道确认能限制次数（目前只有 OpenAI 官方 API Key）。
fn limits_uses(context: &Context<'_>, upstream: u8) -> bool {
    context.quirks.at(&["web_search", "max_uses"]).and_then(Node::as_bool).unwrap_or(upstream == protocol::MESSAGES)
}

/// Claude 的参数增量按块收集，结果按 tool_use_id 配对。只提取公开字段。
struct ClaudeCall {
    id: String,
    query: Option<String>,
    returned: bool,
}

#[derive(Default)]
pub struct Claude {
    active: Option<(u64, usize, String)>,
    calls: Vec<ClaudeCall>,
    positions: HashMap<String, usize>,
}

impl Claude {
    pub fn start(&mut self, index: u64, block: &Node<'_>, flow: &mut Flow) {
        let Some(id) = block.str("id").filter(|id| !id.is_empty()) else {
            return flow.losses.add("response.server_tool_use.id");
        };
        if self.positions.contains_key(id) {
            return;
        }
        let at = self.calls.len();
        let query = block.at(&["input", "query"]).and_then(Node::text).filter(|q| !q.is_empty()).map(str::to_owned);
        self.calls.push(ClaudeCall { id: id.to_owned(), query, returned: false });
        self.positions.insert(id.to_owned(), at);
        self.active = Some((index, at, String::new()));
    }

    pub fn delta(&mut self, index: u64, text: &str, flow: &mut Flow) {
        if let Some((at, _, input)) = &mut self.active && *at == index {
            input.push_str(text);
        } else {
            flow.losses.add("response.server_tool_use.input");
        }
    }

    pub fn end(&mut self, index: u64) -> Result<(), String> {
        if let Some((_, at, input)) = self.active.take_if(|(at, ..)| *at == index) && !input.is_empty() {
            let node = json::parse(input.as_bytes())?;
            if let Some(query) = node.str("query").filter(|q| !q.is_empty()) {
                self.calls[at].query = Some(query.to_owned());
            }
        }
        Ok(())
    }

    pub fn result(&mut self, block: &Node<'_>, flow: &mut Flow) {
        let Some(id) = block.str("tool_use_id").filter(|id| !id.is_empty()) else {
            return flow.losses.add("response.web_search_tool_result.tool_use_id");
        };
        let at = *self.positions.entry(id.to_owned()).or_insert_with(|| {
            flow.losses.add("response.web_search_tool_result.tool_use_id");
            self.calls.push(ClaudeCall { id: id.to_owned(), query: None, returned: false });
            self.calls.len() - 1
        });
        let call = &mut self.calls[at];
        if std::mem::replace(&mut call.returned, true) {
            return;
        }
        let mut sources = Sources::default();
        let status = match block.get("content") {
            Some(Node { kind: Kind::List(results), .. }) => {
                for result in results {
                    if !sources.add(result) {
                        flow.losses.add("response.web_search_tool_result.content[].url");
                    }
                }
                SearchStatus::Completed
            }
            Some(error) if error.str("type") == Some("web_search_tool_result_error") => {
                let field = "response.web_search_tool_result.content.error_code";
                match error.str("error_code") {
                    Some(code @ ("too_many_requests" | "invalid_tool_input" | "max_uses_exceeded" | "query_too_long"
                        | "request_too_large" | "unavailable")) => flow.losses.add(&format!("{field}.{code}")),
                    _ => flow.losses.add(field),
                }
                SearchStatus::Failed
            }
            _ => {
                flow.losses.add("response.web_search_tool_result.content");
                SearchStatus::Incomplete
            }
        };
        flow.searched(Searched {
            id: id.to_owned(), queries: call.query.take().into_iter().collect(), sources: sources.rows, status,
        });
    }

    pub fn finish(&mut self, flow: &mut Flow, paused: bool) {
        self.active = None;
        self.positions.clear();
        for call in self.calls.drain(..).filter(|call| !call.returned) {
            if !paused {
                flow.losses.add("response.server_tool_use.result");
            }
            flow.searched(Searched {
                id: call.id, queries: call.query.into_iter().collect(), sources: Vec::new(),
                status: if paused { SearchStatus::InProgress } else { SearchStatus::Incomplete },
            });
        }
    }
}

fn web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// 历史里的搜索块换成文字，至少留下查询、标题和网址。不是搜索块的给 `None`。
pub fn history(block: &Node<'_>) -> Option<String> {
    match block.str("type")? {
        "server_tool_use" if block.str("name") == Some("web_search") => {
            let query = block.at(&["input", "query"]).and_then(Node::text);
            Some(query.map_or("[Web search]".to_owned(), |q| format!("[Web search: {q}]")))
        }
        "web_search_tool_result" => {
            let content = block.get("content")?;
            let Kind::List(results) = &content.kind else {
                return Some(format!("[Web search failed: {}]", content.str("error_code").unwrap_or("unavailable")));
            };
            let mut text = "[Web search results]".to_owned();
            for result in results {
                if let Some(url) = result.str("url") {
                    text.push_str(&format!("\n- {}: {url}", result.str("title").unwrap_or(url)));
                }
            }
            Some(text)
        }
        _ => None,
    }
}

/// 服务端工具调用项的这些状态表示还没有结果。
pub fn unanswered(status: Option<&str>) -> bool {
    matches!(status, Some("incomplete" | "in_progress" | "searching" | "interpreting" | "calling"))
}

/// Codex 历史里的 `web_search_call`。三种动作的字段见官方类型：
/// https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_function_web_search.py
pub fn call_history(action: Option<&Node<'_>>, status: Option<&str>) -> String {
    let label = match status {
        Some("failed") => "Web search failed",
        _ if unanswered(status) => "Web search incomplete",
        _ => "Web search",
    };
    let field = |key| action.and_then(|a| a.str(key));
    let queries = action.map(|a| a.list("queries")).unwrap_or_default();
    let what = match field("type") {
        Some("open_page") => field("url").map(|url| format!("open page {url}")),
        Some("find_in_page") => {
            let found = field("pattern").map(|pattern| format!("find \"{pattern}\""));
            match (found, field("url")) {
                (Some(found), Some(url)) => Some(format!("{found} in {url}")),
                (found, url) => found.or_else(|| url.map(|url| format!("find in {url}"))),
            }
        }
        _ if !queries.is_empty() => Some(queries.iter().filter_map(Node::text).collect::<Vec<_>>().join(", ")),
        _ => field("query").map(str::to_owned),
    };
    let mut text = what.map_or_else(|| format!("[{label}]"), |what| format!("[{label}: {what}]"));
    for source in action.map(|a| a.list("sources")).unwrap_or_default() {
        if let Some(url) = source.str("url") {
            text.push_str(&format!("\n- {url}"));
        }
    }
    text
}

/// 比标题时不看 `utm_*` 这类跟踪参数。
fn bare_url(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else { return url.to_owned() };
    let kept: Vec<&str> = query.split('&').filter(|p| !p.starts_with("utm_")).collect();
    if kept.is_empty() { base.to_owned() } else { format!("{base}?{}", kept.join("&")) }
}

#[derive(Default)]
struct Call {
    id: String,
    queries: Vec<String>,
    sources: Sources,
    status: String,
    skip: bool,
}

#[derive(Default)]
struct Sources {
    rows: Vec<(String, String)>,
    positions: std::collections::HashMap<String, usize>,
}

impl Sources {
    fn add(&mut self, node: &Node<'_>) -> bool {
        let Some(url) = node.str("url").filter(|u| web(u)) else { return false };
        let title = node.str("title").unwrap_or_default().trim();
        let at = self.positions.entry(url.to_owned()).or_insert_with(|| {
            self.rows.push((url.to_owned(), String::new()));
            self.rows.len() - 1
        });
        if !title.is_empty() {
            title.clone_into(&mut self.rows[*at].1);
        }
        true
    }
}

/// 事件和结束快照按调用编号合并，保留第一次出现的顺序。平均时间和空间 O(搜索与来源总长)。
#[derive(Default)]
pub struct Found {
    calls: Vec<Call>,
    positions: std::collections::HashMap<String, usize>,
    cited: Sources,
}

impl Found {
    pub fn item(&mut self, item: &Node<'_>, flow: &mut Flow) {
        let Some(id) = item.str("id").filter(|id| !id.is_empty()) else {
            return flow.losses.add("response.output[].web_search_call");
        };
        let at = self.positions.entry(id.to_owned()).or_insert_with(|| {
            self.calls.push(Call { id: id.to_owned(), ..Call::default() });
            self.calls.len() - 1
        });
        let call = &mut self.calls[*at];
        if let Some(status) = item.str("status") {
            status.clone_into(&mut call.status);
        }
        let Some(action) = item.get("action") else { return };
        if action.str("type").is_some_and(|kind| kind != "search") {
            call.skip = true;
            return flow.losses.add("response.web_search_call.action.type");
        }
        if !action.list("queries").is_empty() {
            call.queries = action.list("queries").iter().filter_map(Node::text).map(str::to_owned).collect();
        } else if let Some(q) = action.str("query") && call.queries.is_empty() {
            call.queries.push(q.to_owned());
        }
        for source in action.list("sources") {
            if !call.sources.add(source) {
                flow.losses.add("response.web_search_call.action.sources");
            }
        }
    }

    pub fn cite(&mut self, annotation: &Node<'_>) {
        self.cited.add(annotation);
    }

    pub fn flush(&mut self, flow: &mut Flow) {
        let only = self.calls.len() == 1;
        let titles: std::collections::HashMap<String, &str> = self.cited.rows.iter()
            .filter(|c| !c.1.is_empty()).map(|(url, title)| (bare_url(url), title.as_str())).collect();
        for call in self.calls.drain(..).filter(|c| !c.skip) {
            let status = match call.status.as_str() {
                "" | "completed" => SearchStatus::Completed,
                "failed" => SearchStatus::Failed,
                "in_progress" | "searching" | "interpreting" | "calling" => SearchStatus::InProgress,
                _ => SearchStatus::Incomplete,
            };
            let mut sources = call.sources.rows;
            if sources.is_empty() && only && status == SearchStatus::Completed {
                sources.clone_from(&self.cited.rows);
            }
            for (url, title) in &mut sources {
                if title.is_empty() {
                    *title = titles.get(&bare_url(url)).map_or_else(|| url.clone(), |t| (*t).to_owned());
                }
            }
            let id = format!("{}{}", mark::MESSAGES_SEARCH, crate::signature::plain_id(&call.id));
            flow.searched(Searched { id, queries: call.queries, sources, status });
        }
    }
}

/// 写给 Messages 客户端的 `server_tool_use` 块里除输入外的字段。
pub fn use_head(o: &mut Object<'_>, found: &Searched) {
    o.str("type", "server_tool_use");
    o.str("id", &found.id);
    o.str("name", "web_search");
}

pub fn input(o: &mut Object<'_>, found: &Searched) {
    if let Some(query) = found.queries.first() {
        o.str("query", query);
    }
    if found.queries.len() > 1 {
        o.list("queries", |l| found.queries.iter().for_each(|q| l.str(q)));
    }
}

pub fn citation(o: &mut Object<'_>, cite: &crate::flow::Cite) {
    o.str("type", "web_search_result_location");
    o.str("url", &cite.url);
    o.str("title", &cite.title);
}

/// 结果块。失败给错误块，不写 `encrypted_content`。
pub fn result_block(o: &mut Object<'_>, found: &Searched) {
    o.str("type", "web_search_tool_result");
    o.str("tool_use_id", &found.id);
    if found.status != SearchStatus::Completed {
        return o.object("content", |o| {
            o.str("type", "web_search_tool_result_error");
            o.str("error_code", "unavailable");
        });
    }
    o.list("content", |l| {
        for (url, title) in &found.sources {
            l.object(|o| {
                o.str("type", "web_search_result");
                o.str("url", url);
                o.str("title", title);
            });
        }
    });
}
