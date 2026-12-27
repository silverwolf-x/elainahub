//! 现场出题和判卷。出题方法和答案格式改写自 ccfingerprint（MIT）的 `src/iq.js`，难度取它的第 2 级。

/// 题型、难度或判法变了就加一。旧基线随之作废。`plugin.toml` 的视图里也写着它。
pub const VERSION: u32 = 1;
pub const COUNT: usize = 40;
pub const SYSTEM: &str = "This is a model capability check. Do not use tools, code execution or search; rely on your own reasoning. You may show your work, but the last line must be \"ANSWER: <answer>\".";
const TAIL: &str = "\n\nEnd with a single line ANSWER: <answer>";
const SYLLABLES: [&str; 20] = [
    "ka", "lo", "mi", "ne", "ru", "so", "ta", "vi", "ze", "po", "qu", "da", "fe", "gi", "ho", "bu", "xe", "wo", "ly",
    "ce",
];

pub struct Quiz {
    pub prompt: String,
    answer: String,
}

/// SplitMix64。只求每次的题不同，不求不可预测。
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// `from` 到 `to`，两头都算。
    fn roll(&mut self, from: u64, to: u64) -> u64 {
        from + self.next() % (to - from + 1)
    }

    fn pick<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.next() as usize % all.len()]
    }
}

fn multiply(dice: &mut Dice) -> Quiz {
    let (a, b) = (dice.roll(10_000, 99_999), dice.roll(1000, 9999));
    Quiz { prompt: format!("Compute the exact value of {a} × {b}."), answer: (a * b).to_string() }
}

fn base_seven(dice: &mut Dice) -> Quiz {
    let n = dice.roll(20_000, 999_999);
    let mut left = n;
    let mut digits = Vec::new();
    while left > 0 {
        digits.push(b'0' + (left % 7) as u8);
        left /= 7;
    }
    let answer = digits.iter().rev().map(|digit| char::from(*digit)).collect();
    Quiz { prompt: format!("Convert the decimal number {n} to base 7."), answer }
}

fn count_letters(dice: &mut Dice) -> Quiz {
    let text: String = (0..70).map(|_| char::from(dice.pick(b"aeorstln"))).collect();
    let target = char::from(dice.pick(b"eorst"));
    let prompt = format!("How many times does the letter \"{target}\" occur in the following string?\n{text}");
    Quiz { prompt, answer: text.matches(target).count().to_string() }
}

fn sort_words(dice: &mut Dice) -> Quiz {
    let mut words: Vec<String> = Vec::new();
    while words.len() < 12 {
        let word: String = (0..dice.roll(1, 4)).map(|_| dice.pick(&SYLLABLES)).collect();
        if !words.contains(&word) {
            words.push(word);
        }
    }
    let place = dice.roll(3, 10) as usize;
    let prompt =
        format!("Sort these words alphabetically (a→z). Which word is in position {place}?\n{}", words.join(" "));
    words.sort();
    Quiz { prompt, answer: words.swap_remove(place - 1) }
}

/// 四种题轮着来，每种 10 道。
pub fn paper(seed: u64) -> Vec<Quiz> {
    let mut dice = Dice(seed);
    let kinds = [multiply, base_seven, count_letters, sort_words];
    let mut all: Vec<Quiz> = (0..COUNT).map(|at| kinds[at % kinds.len()](&mut dice)).collect();
    all.iter_mut().for_each(|quiz| quiz.prompt.push_str(TAIL));
    all
}

/// 最后一个写着 ANSWER 的行，冒号后面的部分。没有就取最后一行。
fn last_answer(reply: &str) -> &str {
    let marked = reply.lines().rev().find_map(|line| {
        let at = line.to_ascii_lowercase().rfind("answer")?;
        let rest = line[at + "answer".len()..].trim_start_matches(['*', '_', ' ']);
        rest.strip_prefix([':', '：'])
    });
    marked.or_else(|| reply.lines().rev().find(|line| !line.trim().is_empty())).unwrap_or_default()
}

/// 开头的一个整数，允许千位分隔。
fn number(text: &str) -> String {
    let from = text.chars().skip_while(|c| !c.is_ascii_digit());
    let digits = from.filter(|c| !matches!(c, ',' | ' ' | '\'' | '’')).take_while(char::is_ascii_digit);
    digits.collect()
}

impl Quiz {
    /// 时间 O(回答长度)。
    pub fn right(&self, reply: &str) -> bool {
        let given = last_answer(reply);
        if self.answer.bytes().all(|b| b.is_ascii_digit()) {
            return number(given) == self.answer;
        }
        let plain = given.to_ascii_lowercase().replace("\\boxed", "");
        plain.chars().filter(char::is_ascii_alphanumeric).eq(self.answer.chars())
    }
}
