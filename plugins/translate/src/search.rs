//! 联网搜索：Claude 的 `web_search_*`、Responses 的 `web_search`、Gemini 的 `googleSearch` 互转。
//! 做法同 AxonHub。不同处：上游搜不了时告诉模型和 Claude 客户端；我们写给客户端的搜索块带记号，
//! 发回 Anthropic 时换成文字（造不出 `encrypted_content`，原样发回会被拒）。时间和空间 O(来源总长)。
use elaina_plugin::protocol;

use crate::flow::{Flow, Searched};
use crate::ir::{Block, Losses, Request, Text};
use crate::json::{self, Fields, Kind, List, Node, Object};
use crate::{Context, models};

/// 只认这两版 Claude 的搜索工具，别的版本按原厂专属工具处理。
pub const CLAUDE: [&str; 2] = ["web_search_20250305", "web_search_20260209"];
/// 我们造的搜索块的编号开头。带 `elaina:`：主程序看到它，同协议直通时才交给本插件清洗。
pub const OURS: &str = "srvtoolu_elaina:";
/// 上游搜不了时加在系统提示词最后。
const NOTE: &str = "Web search is unavailable for this request. Do not claim or imply that you searched the web; \
                    if the answer needs a search, say that you could not search.";

/// 客户端声明的联网搜索。列表和位置是 JSON 原文。
pub struct Search<'a> {
    /// 客户端写的类型，记丢失和报错用。
    pub kind: Text<'a>,
    pub name: Text<'a>,
    max_uses: Option<&'a str>,
    allowed: Option<&'a str>,
    blocked: Option<&'a str>,
    location: Option<&'a str>,
}

impl<'a> Search<'a> {
    /// Messages 把域名写在工具上，Responses 写在 `filters` 里。
    pub fn read(kind: Text<'a>, mut tool: Fields<'a>, losses: &mut Losses) -> Search<'a> {
        let filled = |node: Option<Node<'a>>| {
            node.filter(|n| !matches!(&n.kind, Kind::Null) && !matches!(&n.kind, Kind::List(l) if l.is_empty()))
                .map(|n| n.raw)
        };
        let name = tool.text("name").unwrap_or("web_search".into());
        let mut filters = tool.fields("filters").unwrap_or_default();
        let allowed = filled(tool.take("allowed_domains").or_else(|| filters.take("allowed_domains")));
        let blocked = filled(tool.take("blocked_domains").or_else(|| filters.take("blocked_domains")));
        let max_uses = filled(tool.take("max_uses"));
        let location = filled(tool.take("user_location"));
        losses.rest("tools[].filters.", filters);
        losses.rest("tools[].", tool);
        Search { kind, name, max_uses, allowed, blocked, location }
    }

    pub fn bare(kind: Text<'a>) -> Search<'a> {
        Search { kind, name: "web_search".into(), max_uses: None, allowed: None, blocked: None, location: None }
    }

    fn location(&self, o: &mut Object<'_>) {
        let Some(Ok(place)) = self.location.map(|raw| json::parse(raw.as_bytes())) else { return };
        o.object("user_location", |o| {
            o.str("type", place.str("type").unwrap_or("approximate"));
            for key in ["city", "country", "region", "timezone"] {
                if let Some(value) = place.str(key) {
                    o.str(key, value);
                }
            }
        });
    }

    pub fn write_responses(&self, list: &mut List<'_>, losses: &mut Losses) {
        list.object(|o| {
            o.str("type", "web_search");
            if let Some(domains) = self.allowed {
                o.object("filters", |o| o.raw("allowed_domains", domains));
            }
            self.location(o);
        });
        if self.max_uses.is_some() {
            losses.add("tools[].max_uses");
        }
        if self.blocked.is_some() {
            losses.add("tools[].blocked_domains");
        }
    }

    pub fn write_claude(&self, list: &mut List<'_>) {
        list.object(|o| {
            o.str("type", CLAUDE[0]);
            o.str("name", "web_search");
            for (key, value) in
                [("max_uses", self.max_uses), ("allowed_domains", self.allowed), ("blocked_domains", self.blocked)]
            {
                if let Some(value) = value {
                    o.raw(key, value);
                }
            }
            self.location(o);
        });
    }

    pub fn write_gemini(&self, list: &mut List<'_>, losses: &mut Losses) {
        list.object(|o| o.object("googleSearch", |_| {}));
        for (given, path) in [
            (self.max_uses, "tools[].max_uses"),
            (self.allowed, "tools[].allowed_domains"),
            (self.blocked, "tools[].blocked_domains"),
            (self.location, "tools[].user_location"),
        ] {
            if given.is_some() {
                losses.add(path);
            }
        }
    }
}

/// 上游能不能搜。不能的去掉工具、告诉模型；返回值是“这个请求只为搜索而来，却搜不了”。
pub fn settle(request: &mut Request<'_>, context: &mut Context<'_>, upstream: u8) -> Result<bool, String> {
    let Some(search) = &request.search else { return Ok(false) };
    let can = match upstream {
        protocol::RESPONSES => true,
        // 兼容站的 Messages 接口执行不了 Anthropic 的服务端工具。
        protocol::MESSAGES => {
            context.vendor == "anthropic"
                && models::claude(context.model).is_some()
                && !request.tools.iter().any(|tool| tool.name == "web_search")
        }
        // Gemini 不许搜索和函数声明混用。
        protocol::GEMINI => context.model.to_ascii_lowercase().contains("gemini") && request.tools.is_empty(),
        _ => false,
    };
    if can {
        return Ok(false);
    }
    context.hosted(&search.kind)?;
    context.losses.add(&format!("tools[].{}", search.kind));
    request.search = None;
    request.system.push(Block::new(NOTE));
    Ok(request.tools.is_empty())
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
    let mut text = match action.and_then(|a| a.str("query")) {
        Some(query) => format!("[Web search: {query}]"),
        None => "[Web search]".to_owned(),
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
    query: String,
    /// `queries` 数组原文。
    queries: String,
    sources: Vec<(String, String)>,
    status: String,
    sent: bool,
}

/// Responses 上游做过的搜索。同一次会报好几遍，来源可能只在结束事件里，标题只在引用里。
#[derive(Default)]
pub struct Found {
    calls: Vec<Call>,
    cited: Vec<(String, String)>,
}

impl Found {
    /// 一份快照。缺的字段不代表删掉。
    pub fn item(&mut self, item: &Node<'_>, flow: &mut Flow) {
        let Some(id) = item.str("id").filter(|id| !id.is_empty()) else {
            return flow.losses.add("response.output[].web_search_call");
        };
        let action = item.get("action");
        // 打开网页、页内查找不是搜索。
        if action.and_then(|a| a.str("type")).is_some_and(|kind| kind != "search") {
            return;
        }
        let at = self.calls.iter().position(|c| c.id == id).unwrap_or_else(|| {
            self.calls.push(Call { id: id.to_owned(), ..Call::default() });
            self.calls.len() - 1
        });
        let call = &mut self.calls[at];
        if let Some(status) = item.str("status").filter(|_| !matches!(&*call.status, "completed" | "failed")) {
            status.clone_into(&mut call.status);
        }
        let Some(action) = action else { return };
        if let Some(query) = action.str("query").filter(|q| !q.is_empty()) {
            query.clone_into(&mut call.query);
        }
        if let Some(queries) = action.get("queries").filter(|_| !action.list("queries").is_empty()) {
            queries.raw.clone_into(&mut call.queries);
        }
        for source in action.list("sources") {
            let Some(url) = source.str("url").filter(|u| web(u)) else { continue };
            let title = source.str("title").unwrap_or_default().trim();
            match call.sources.iter_mut().find(|s| s.0 == url) {
                Some(old) if !title.is_empty() => title.clone_into(&mut old.1),
                Some(_) => {}
                None => call.sources.push((url.to_owned(), title.to_owned())),
            }
        }
    }

    pub fn cite(&mut self, annotation: &Node<'_>) {
        let Some(url) = annotation.str("url").filter(|u| web(u)) else { return };
        let title = annotation.str("title").unwrap_or_default();
        match self.cited.iter_mut().find(|s| s.0 == url) {
            Some(old) if !title.is_empty() => title.clone_into(&mut old.1),
            Some(_) => {}
            None => self.cited.push((url.to_owned(), title.to_owned())),
        }
    }

    /// 回答结束时写给客户端。
    pub fn flush(&mut self, flow: &mut Flow) {
        let only = self.calls.len() == 1;
        let titles: std::collections::HashMap<String, &str> =
            self.cited.iter().filter(|c| !c.1.is_empty()).map(|(url, title)| (bare_url(url), title.as_str())).collect();
        for call in self.calls.iter_mut().filter(|c| !c.sent) {
            call.sent = true;
            let failed = !matches!(&*call.status, "" | "completed");
            let mut sources = std::mem::take(&mut call.sources);
            // 引用说的是整段回答，只有一次搜索时才知道是它的。
            if sources.is_empty() && only {
                sources.clone_from(&self.cited);
            }
            for (url, title) in &mut sources {
                if title.is_empty() {
                    *title = titles.get(&bare_url(url)).map_or_else(|| url.clone(), |t| (*t).to_owned());
                }
            }
            let mut input = String::new();
            json::object(&mut input, |o| {
                if !call.query.is_empty() {
                    o.str("query", &call.query);
                }
                if !call.queries.is_empty() {
                    o.raw("queries", &call.queries);
                }
            });
            let id = format!("{OURS}{}", crate::signature::plain_id(&call.id));
            flow.searched(Searched { id, input, sources, failed });
        }
    }
}

/// 写给 Messages 客户端的 `server_tool_use` 块里除输入外的字段。
pub fn use_head(o: &mut Object<'_>, found: &Searched) {
    o.str("type", "server_tool_use");
    o.str("id", &found.id);
    o.str("name", "web_search");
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
