//! 联网搜索：Claude 的 `web_search_*`、Responses 的 `web_search`、Gemini 的 `googleSearch` 互转。
//! 做法同 AxonHub。不同处：上游搜不了时告诉模型和 Claude 客户端；我们写给客户端的搜索块带记号，
//! 发回 Anthropic 时换成文字（造不出 `encrypted_content`，原样发回会被拒）。时间和空间 O(来源总长)。
use elaina_plugin::protocol;

use crate::flow::{Flow, Searched};
use crate::ir::{Block, Choice, Losses, Request, Text};
use crate::json::{self, Fields, Kind, List, Node, Object};
use crate::Context;

/// 只认这两版 Claude 的搜索工具，别的版本按原厂专属工具处理。
pub const CLAUDE: [&str; 2] = ["web_search_20250305", "web_search_20260209"];
/// 我们造的搜索块的编号开头。带 `elaina:`：主程序看到它，同协议直通时才交给本插件清洗。
pub const OURS: &str = "srvtoolu_elaina:";
/// 上游搜不了时加在系统提示词最后。
const NOTE: &str = "Web search is unavailable for this request. Do not claim or imply that you searched the web; \
                    if the answer needs a search, say that you could not search.";

/// 客户端声明的联网搜索。域名列表保留 JSON 原文。
pub struct Search<'a> {
    /// 客户端写的类型，记丢失和报错用。
    pub kind: Text<'a>,
    pub name: Text<'a>,
    pub max_uses: Option<u64>,
    allowed: Option<&'a str>,
    blocked: Option<&'a str>,
    location: Option<Node<'a>>,
    cached_only: bool,
}

impl<'a> Search<'a> {
    /// Messages 把域名写在工具上，Responses 写在 `filters` 里。
    pub fn read(request: &mut Request<'a>, kind: Text<'a>, mut tool: Fields<'a>, losses: &mut Losses) -> Result<(), String> {
        let cached_only = tool.take("external_web_access").and_then(|n| n.as_bool()) == Some(false);
        if request.search.is_some() {
            return Err(elaina_plugin::said!("search_limits").to_string());
        }
        let invalid = || elaina_plugin::said!("search_limits").to_string();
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
        request.search = Some(Search { kind, name, max_uses, allowed, blocked, location, cached_only });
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

/// 保留搜索范围和次数上限。时间 O(工具数)，额外空间 O(1)。
pub fn settle(request: &mut Request<'_>, context: &mut Context<'_>, upstream: u8) -> Result<(), String> {
    let Some(search) = &mut request.search else { return Ok(()) };
    if matches!(request.tool_choice, Some(Choice::None)) {
        request.search = None;
        return Ok(());
    }
    let forced = match &mut request.tool_choice {
        Some(Choice::Tool(name)) if *name == search.name || *name == search.kind => {
            *name = "web_search".into();
            true
        }
        Some(Choice::Required) => request.tools.is_empty(),
        _ => false,
    };
    let only = request.tools.is_empty();
    let vendor = context.quirks.str("vendor");
    let relay = vendor.is_none() && (forced || only);
    let model_supports_search = context.about.can & (1 << 10) != 0;
    let reason = match upstream {
        protocol::MESSAGES if !context.settings.claude_search => Some("claude_search=false"),
        protocol::MESSAGES if !model_supports_search => Some("supports_web_search!=true"),
        _ => None,
    };
    let can = !search.cached_only && model_supports_search && match upstream {
        protocol::RESPONSES => (relay || matches!(vendor, Some("openai" | "codex"))) && search.blocked.is_none(),
        protocol::MESSAGES => reason.is_none() && matches!(vendor, None | Some("" | "anthropic"))
            && !(search.allowed.is_some() && search.blocked.is_some())
            && !request.tools.iter().any(|tool| tool.name == "web_search"),
        protocol::GEMINI => (relay || vendor == Some("gemini")) && only
            && search.allowed.is_none() && search.blocked.is_none(),
        _ => false,
    };
    let caps_search = upstream == protocol::MESSAGES
        || (upstream == protocol::RESPONSES && vendor == Some("openai") && context.quirk("codex_login") != Some(true));
    let unavailable = || match reason {
        Some(reason) => elaina_plugin::said!("search_unavailable", reason = reason).to_string(),
        None => elaina_plugin::said!("search_limits").to_string(),
    };
    if search.max_uses.is_some() && (!can || !caps_search) {
        return Err(unavailable());
    }
    if can {
        if upstream == protocol::GEMINI && forced {
            context.losses.add("tool_choice");
            request.tool_choice = None;
        }
        return Ok(());
    }
    if forced || (only && context.client == protocol::MESSAGES) || search.allowed.is_some() || search.blocked.is_some()
        || (!context.settings.drop_hosted && reason.is_some())
    {
        return Err(unavailable());
    }
    context.hosted(&search.kind)?;
    let loss = match reason {
        Some(reason) => format!("tools[].{} ({reason})", search.kind),
        None => format!("tools[].{}", search.kind),
    };
    context.losses.add(&loss);
    request.search = None;
    request.system.push(Block::new(NOTE));
    Ok(())
}

/// Claude 的参数增量按块收集，结果按 tool_use_id 配对。只提取公开字段。
#[derive(Default)]
pub struct Claude {
    active: Option<(u64, String, String)>,
    queries: std::collections::HashMap<String, String>,
}

impl Claude {
    pub fn start(&mut self, index: u64, block: &Node<'_>) {
        let id = block.str("id").unwrap_or_default().to_owned();
        if let Some(query) = block.at(&["input", "query"]).and_then(Node::text) {
            self.queries.insert(id, query.to_owned());
        } else {
            self.active = Some((index, id, String::new()));
        }
    }

    pub fn delta(&mut self, index: u64, text: &str, flow: &mut Flow) {
        if let Some((at, _, input)) = &mut self.active && *at == index {
            input.push_str(text);
        } else {
            flow.losses.add("response.server_tool_use.input");
        }
    }

    pub fn end(&mut self, index: u64) -> Result<(), String> {
        if let Some((_, id, input)) = self.active.take_if(|(at, ..)| *at == index) {
            let node = json::parse(input.as_bytes())?;
            self.queries.insert(id, node.str("query").unwrap_or_default().to_owned());
        }
        Ok(())
    }

    pub fn result(&mut self, block: &Node<'_>, flow: &mut Flow) {
        let id = block.str("tool_use_id").unwrap_or_default();
        let query = self.queries.remove(id).unwrap_or_else(|| {
            flow.losses.add("response.web_search_tool_result.tool_use_id");
            String::new()
        });
        let sources = block.list("content").iter().filter_map(|result| {
            let url = result.str("url").filter(|u| web(u))?;
            Some((url.to_owned(), result.str("title").unwrap_or(url).to_owned()))
        }).collect();
        let failed = !matches!(block.get("content").map(|n| &n.kind), Some(Kind::List(_)));
        flow.searched(Searched { id: id.to_owned(), queries: vec![query], sources, failed });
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

/// Codex 历史里的 `web_search_call`。
pub fn call_history(action: Option<&Node<'_>>) -> String {
    let queries = action.map(|a| a.list("queries")).unwrap_or_default();
    let mut text = if !queries.is_empty() {
        format!("[Web search: {}]", queries.iter().filter_map(Node::text).collect::<Vec<_>>().join(", "))
    } else {
        action.and_then(|a| a.str("query")).map_or_else(|| "[Web search]".to_owned(), |q| format!("[Web search: {q}]"))
    };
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
    fn add(&mut self, node: &Node<'_>) {
        let Some(url) = node.str("url").filter(|u| web(u)) else { return };
        let title = node.str("title").unwrap_or_default().trim();
        let at = self.positions.entry(url.to_owned()).or_insert_with(|| {
            self.rows.push((url.to_owned(), String::new()));
            self.rows.len() - 1
        });
        if !title.is_empty() {
            title.clone_into(&mut self.rows[*at].1);
        }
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
            call.sources.add(source);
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
            let failed = !matches!(&*call.status, "" | "completed");
            let mut sources = call.sources.rows;
            if sources.is_empty() && only && !failed {
                sources.clone_from(&self.cited.rows);
            }
            for (url, title) in &mut sources {
                if title.is_empty() {
                    *title = titles.get(&bare_url(url)).map_or_else(|| url.clone(), |t| (*t).to_owned());
                }
            }
            let id = format!("{OURS}{}", crate::signature::plain_id(&call.id));
            flow.searched(Searched { id, queries: call.queries, sources, failed });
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
    if found.failed {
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
