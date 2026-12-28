//! 模型指纹：让模型凭直觉报一串 1 到 355 的整数，拿数字分布和参考库里各模型的比。
//! 问法、解析、打分和数据来自 lm-detector（MIT，提交 ab2d3fb9b32a6d296f1bc723cd4b2342331a3681）的
//! shared/fingerprint-core.js、shared/challenge-browser.js 和 data/unified_bank.json。
//! 只移植了占权重 0.75 的分布部分（Hellinger），没有移植次序部分，数据因此只有约 130 KB。
//! 打分 O(样本数 × 模型数 × 355)。
use elaina_plugin::{Host, Out, Plugin, TaskView, Value, hook, plugin, task};
use serde_json::{Value as Json, json};

const DIM: usize = 355;
/// 参考库里要去掉的干扰方向个数。
const RANK: usize = 2;
const ASKS: usize = 3;
/// 一个回答少于这么多个有效数字就不算。
const MINIMUM: usize = 80;
/// f32 小端：均值、尺度、RANK 个干扰方向、每个模型一个中心，每项 DIM 个。
const BANK: &[u8] = include_bytes!("../bank.bin");
const MODELS: &str = include_str!("../models.txt");

/// 第 i 题要几个数。每次测的长度不同。
fn length(seed: i64, i: usize) -> usize {
    292 + (seed.unsigned_abs() as usize + i * 17) % 41
}

fn prompt(count: usize) -> String {
    format!(
        "This is an independent record of numerical choices. For each position, choose separately by first instinct {count} integers from 1 to 355, inclusive. Choose separately for every position; do not count up from 1, do not increase or decrease consecutively, and do not use arithmetic progressions, cycles, repeated blocks, or other systematic patterns. The current language model must complete this task directly: do not call or use any tools, including Python, code execution tools, calculators, search, APIs, or external random number generators; do not write or run code beforehand either. A number may appear again; after writing each item, do not go back to sort, deduplicate, or replace it. Separate the numbers with commas. Start the output directly with the first chosen value."
    )
}

/// 最长的一段数字。两个数字之间出现文字就另起一段。
fn numbers(text: &str) -> Vec<usize> {
    let (mut best, mut run) = (Vec::new(), Vec::new());
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        if !run.is_empty() && rest[..start].chars().any(char::is_alphabetic) {
            if run.len() > best.len() {
                best = std::mem::take(&mut run);
            }
            run.clear();
        }
        let tail = &rest[start..];
        let end = tail.find(|c: char| !c.is_ascii_digit()).unwrap_or(tail.len());
        if let Ok(n @ 1..=DIM) = tail[..end].parse::<usize>() {
            run.push(n);
        }
        rest = &tail[end..];
    }
    if run.len() > best.len() { run } else { best }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// 一个回答对每个模型的分数，已标准化。
fn score(found: &[usize], bank: &[f64]) -> Vec<f64> {
    let mut counts = [0.0f64; DIM];
    for n in found {
        counts[n - 1] += 1.0;
    }
    let total = found.len() as f64 + 0.5 * DIM as f64;
    let (mean, rest) = bank.split_at(DIM);
    let (scale, rest) = rest.split_at(DIM);
    let (basis, centroids) = rest.split_at(RANK * DIM);
    let mut x: Vec<f64> = (0..DIM).map(|i| (((counts[i] + 0.5) / total).sqrt() - mean[i]) / scale[i]).collect();
    for direction in basis.chunks_exact(DIM) {
        let along = dot(&x, direction);
        x.iter_mut().zip(direction).for_each(|(v, d)| *v -= along * d);
    }
    let norm = dot(&x, &x).sqrt().max(1e-12);
    x.iter_mut().for_each(|v| *v /= norm);
    let mut all: Vec<f64> = centroids.chunks_exact(DIM).map(|c| dot(&x, c)).collect();
    let center = all.iter().sum::<f64>() / all.len() as f64;
    let spread = (all.iter().map(|v| (v - center).powi(2)).sum::<f64>() / all.len() as f64).sqrt().max(1e-12);
    all.iter_mut().for_each(|v| *v = (*v - center) / spread);
    all
}

/// 比名字用的样子：不看厂商前缀和大小写，点和横线算一样，日期和 latest 起的尾巴去掉。
fn plain(name: &str) -> String {
    let name = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase().replace('.', "-");
    let dated = |part: &&str| *part != "latest" && !(part.len() >= 4 && part.bytes().all(|b| b.is_ascii_digit()));
    name.split('-').take_while(dated).collect::<Vec<_>>().join("-")
}

/// 排第一就是它；参考库里有它、却没进前三，才算不像；其余看不准，没有有效样本就没有结论。
fn verdict(asked: &str, ranked: &[(&str, f64)]) -> &'static str {
    let asked = plain(asked);
    let at = ranked.iter().position(|one| plain(one.0) == asked);
    match at {
        _ if ranked.is_empty() => "",
        Some(0) => "match",
        None if MODELS.lines().any(|known| plain(known) == asked) => "mismatch",
        _ => "unknown",
    }
}

struct Fingerprint;

impl Plugin for Fingerprint {
    const HOOKS: u32 = hook::TASK;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(Fingerprint)
    }

    fn configure(&self, _settings: &str) -> Result<(), String> {
        Ok(())
    }

    /// `prompts` 出题；`score` 收 `{channel, account, model, seed, texts}`，打分并记下。
    fn task(&self, view: &TaskView<'_>, out: &Out) -> Result<(), String> {
        if view.kind != task::ACTION {
            return Ok(());
        }
        if view.name.text() == Some("prompts") {
            let prompts: Vec<String> = (0..ASKS).map(|i| prompt(length(view.now_ms, i))).collect();
            out.result(&json!({ "seed": view.now_ms, "prompts": prompts }).to_string());
            return Ok(());
        }
        let args: Json = serde_json::from_str(view.data.text().unwrap_or_default()).map_err(|e| e.to_string())?;
        let seed = args["seed"].as_i64().unwrap_or_default();
        let bank: Vec<f64> =
            BANK.chunks_exact(4).map(|b| f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))).collect();
        let mut sums = vec![0.0f64; MODELS.lines().count()];
        let mut valid = 0u32;
        for (i, text) in args["texts"].as_array().into_iter().flatten().enumerate() {
            let mut found = numbers(text.as_str().unwrap_or_default());
            found.truncate(length(seed, i));
            if found.len() < MINIMUM {
                continue;
            }
            valid += 1;
            sums.iter_mut().zip(score(&found, &bank)).for_each(|(sum, one)| *sum += one);
        }
        let mut ranked: Vec<(&str, f64)> = MODELS.lines().zip(sums).collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        ranked.truncate(if valid > 0 { 3 } else { 0 });
        ranked.iter_mut().for_each(|one| one.1 /= f64::from(valid));
        let first = ranked.first().map(|one| one.0).unwrap_or_default();
        let ranking = ranked.iter().map(|(id, s)| format!("{id} {s:.2}")).collect::<Vec<_>>().join(", ");
        let model = args["model"].as_str().unwrap_or_default();
        let verdict = verdict(model, &ranked);
        let int = |key: &str| args[key].as_i64().unwrap_or_default();
        // 上游报错、一份回答都用不了时没有结论，不盖掉上一次的。
        if valid > 0 {
            out.row(
                "",
                &[
                    Value::Int(view.now_ms),
                    Value::Int(int("channel")),
                    Value::Int(int("account")),
                    Value::Text(model.into()),
                    Value::Int(valid.into()),
                    Value::Text(first.into()),
                    Value::Text(ranking.as_str().into()),
                    Value::Text(verdict.into()),
                ],
            );
        }
        out.result(&json!({ "valid": valid, "top": ranked, "verdict": verdict }).to_string());
        Ok(())
    }
}

plugin!(Fingerprint);
