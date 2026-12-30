//! 按模型名判断上游收哪些参数。依据是 2026-12 的官方文档，认不出的名字按最宽松的老写法。

/// Claude 的版本号。不是 Claude 时为 `None`，认不出版本时当作最新。
pub fn claude(model: &str) -> Option<(u32, u32)> {
    let model = model.to_ascii_lowercase();
    let (_, rest) = model.split_once("claude")?;
    // 日期也是数字，超过两位的不算版本。
    let mut numbers = rest
        .split(|c: char| !c.is_ascii_digit())
        .filter(|n| !n.is_empty())
        .map(|n| if n.len() <= 2 { n.parse().ok() } else { None });
    match numbers.next().flatten() {
        Some(major) => Some((major, numbers.next().flatten().unwrap_or(0))),
        None => Some((u32::MAX, 0)),
    }
}

/// 收推理预算的 Claude（4.6 之前）一次至多输出多少 token。
pub fn claude_output(model: &str) -> u64 {
    let old = claude(model).is_some_and(|v| v < (4, 5)) && base(model).contains("opus");
    if old { 32_000 } else { 64_000 }
}

fn base(model: &str) -> String {
    model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase()
}

pub fn minimax_can_disable(model_lower: &str) -> Option<bool> {
    match model_lower.rsplit('/').next()? {
        "minimax-m3" => Some(true),
        "minimax-m4" | "minimax-m4-highspeed" | "minimax-m3.1-flash" => Some(false),
        _ => None,
    }
}

/// OpenAI 的推理模型：不收 `max_tokens` 和 `temperature`，收 `reasoning_effort`。
pub fn openai_reasoner(model: &str) -> bool {
    let name = base(model);
    let digit = |s: &str| s.bytes().next().filter(u8::is_ascii_digit);
    name.strip_prefix("gpt-").and_then(digit).is_some_and(|d| d >= b'5')
        || name.strip_prefix('o').and_then(digit).is_some()
        || name.starts_with("codex")
}

/// OpenAI 不会推理的老模型，带上推理参数会报错。
pub fn openai_plain(model: &str) -> bool {
    let name = base(model);
    ["gpt-3", "gpt-4", "chatgpt-4"].iter().any(|old| name.starts_with(old))
}
