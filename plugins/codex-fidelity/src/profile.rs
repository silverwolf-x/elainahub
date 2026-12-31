//! Only protocol versions may be selected. Each preset has its own manual Core history.
pub fn valid_selection(selection: &str) -> bool {
    if selection.is_empty() || selection == "off" {
        return true;
    }
    let Some((preset, mode)) = selection.split_once('/') else { return false };
    matches!(preset, "cli" | "desktop") && (mode == "latest"
        || mode.strip_prefix("lag-").and_then(|lag| lag.parse::<usize>().ok()).is_some_and(|lag| (1..=10).contains(&lag))
        || mode.parse::<semver::Version>().is_ok())
}

pub fn history(text: &str) -> Option<Vec<String>> {
    let mut versions = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if !text.trim().is_empty() {
        for item in text.split(',').map(str::trim) {
            item.parse::<semver::Version>().ok()?;
            if !seen.insert(item) { return None }
            versions.push(item.to_owned());
        }
    }
    Some(versions)
}
