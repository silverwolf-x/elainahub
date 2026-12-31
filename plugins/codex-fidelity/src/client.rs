//! 请求入口和 Codex 模型目录共用的客户端识别。

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Desktop,
    Cli,
    Remote,
}

const CLI: &[&str] = &[
    "codex_cli_rs",
    "codex-cli",
    "codex-tui",
    "codex_exec",
    "codex_vscode",
    "codex_sdk_ts",
    "codex_python_sdk",
    "codex-app-server",
    "codex-app-server-sdk",
    "codex_mcp_server",
];
const DESKTOP: &str = "Codex Desktop";

fn separator(c: char) -> bool {
    c.is_ascii_whitespace() || matches!(c, '(' | ')' | ';' | ',' | '[' | ']')
}

fn product(token: &str) -> (&str, Option<&str>) {
    token.split_once('/').map_or((token, None), |(name, version)| (name, Some(version)))
}

fn desktop_prefix(agent: &str) -> Option<&str> {
    let (name, tail) = agent.split_at_checked(DESKTOP.len())?;
    (name.eq_ignore_ascii_case(DESKTOP) && (tail.is_empty() || tail.starts_with('/') || tail.starts_with(separator)))
        .then_some(tail)
}

fn suffix(comment: &str) -> Option<(&str, &str)> {
    let comment = comment.split_once(')')?.0;
    let (name, version) = comment.split_once(';')?;
    Some((name.trim_ascii(), version.trim_ascii()))
}

fn is_cli(name: &str) -> bool {
    CLI.iter().any(|known| name.eq_ignore_ascii_case(known))
}

fn remote(name: &str) -> bool {
    name.strip_prefix("codex_chatgpt_").and_then(|name| name.strip_suffix("_remote"))
        .is_some_and(|platform| !platform.is_empty()
            && platform.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
}

fn final_client(agent: &str) -> Option<&str> {
    let (name, version) = agent.rsplit_once(" (")?.1.strip_suffix(')')?.split_once(';')?;
    let version = version.trim_ascii();
    (!version.is_empty() && !version.contains(['(', ')', ';', ',']) && !version.contains(char::is_whitespace))
        .then_some(name)
}

fn cli_product(agent: &str) -> Option<(&str, Option<&str>)> {
    let mut depth: usize = 0;
    for part in agent.split_inclusive(['(', ')']) {
        if depth == 0 {
            let matched = part.split(separator).map(product).find(|(name, _)| is_cli(name));
            if matched.is_some() {
                return matched;
            }
        }
        if part.ends_with('(') {
            depth += 1;
        } else if part.ends_with(')') {
            depth = depth.saturating_sub(1);
        }
    }
    None
}

pub(crate) fn identify<'a>(
    user_agent: Option<&'a str>, originator: Option<&str>, version_header: Option<&'a str>,
) -> Option<(Kind, Option<&'a str>)> {
    let agent = user_agent?.trim_ascii();
    let desktop = desktop_prefix(agent);
    let cli = cli_product(agent);
    if desktop.is_none() && cli.is_none() {
        return None;
    }
    let app = agent.split('(').skip(1).filter_map(suffix)
        .find_map(|(name, version)| name.eq_ignore_ascii_case(DESKTOP).then_some(version));

    if desktop.is_some() || app.is_some() || originator.is_some_and(|name| name.eq_ignore_ascii_case(DESKTOP)) {
        let core = match desktop {
            Some(tail) => tail.strip_prefix('/').and_then(|tail| tail.split(separator).next()),
            None => product(agent.split(separator).next()?).1,
        };
        let version = version_header.filter(|version| Some(*version) != core);
        if app.is_none() && version.is_none() && let Some(name) = final_client(agent) {
            if name.eq_ignore_ascii_case("codex-tui") {
                return Some((Kind::Cli, core));
            }
            if version_header.is_none() && remote(name) {
                return Some((Kind::Remote, None));
            }
        }
        return Some((Kind::Desktop, version.or(app)));
    }

    cli.map(|(_, version)| (Kind::Cli, version))
}
