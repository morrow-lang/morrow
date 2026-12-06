//! Realistic modules in canonical form, shared by parser and formatter tests.

/// Host interface module for a zdeck-style completion host.
pub const ZDECK_HOST: &str = r"/// Host functions provided by zdeck.
pub record Branch {
    name: String,
    is_head: Bool,
}

pub enum GitError {
    NotARepo,
    Failed(String, Int),
}

pub extern fn git_branches(prefix: String) -> Result<List<Branch>, GitError>

pub extern fn log(message: String)
";

/// zdeck-style hook module: completion candidates scored from host data.
pub const ZDECK: &str = r#"import zdeck

const MAX_RESULTS: Int = 20

pub record Candidate {
    label: String,
    detail: Option<String>,
    score: Int,
}

pub enum Kind {
    Branch,
    Tag(String),
    Remote(String, String),
}

/// Complete branch names that start with `prefix`.
pub fn complete(prefix: String, limit: Int) -> Result<List<Candidate>, zdeck.GitError> {
    let branches = zdeck.git_branches(prefix)?
    let mut out: List<Candidate> = []
    for branch in branches {
        if out.len() >= limit.min(MAX_RESULTS) {
            break
        }
        // Prefer the current branch.
        let bonus = if branch.is_head { 10 } else { 0 }
        let score = score_of(branch.name, prefix) + bonus
        out.push(Candidate(label: branch.name, detail: None, score: score))
    }
    Ok(out)
}

pub fn ok(s: String) -> Bool { s.starts_with("g") }

fn score_of(name: String, prefix: String) -> Int {
    if name == prefix {
        return 100
    } else if name.is_empty() {
        return 0
    }
    let base = if name.starts_with(prefix) { 50 } else { 0 }
    base - name.char_len()
}

fn describe(kind: Kind) -> String {
    match kind {
        Kind::Branch => "branch",
        Kind::Tag(name) => f"tag {name}",
        Kind::Remote(remote, name) => f"{remote}/{name}",
    }
}

fn explain(err: zdeck.GitError) -> String {
    match err {
        zdeck.GitError::NotARepo => "not a git repository",
        zdeck.GitError::Failed(msg, code) => {
            zdeck.log(f"git failed ({code}): {msg}")
            f"error {code}"
        },
    }
}
"#;

/// lithra-style data module: maps, loops, nested patterns, and arithmetic.
pub const LITHRA: &str = r#"import lithra

const THRESHOLD: Float = 0.75

const MIN_SCORE = -9223372036854775808

const LABEL = "lithra\t\u{1f}"

pub record Stats {
    count: Int,
    total: Float,
    buckets: Map<String, Int>,
}

pub fn summarize(values: List<Float>) -> Stats {
    let mut stats = Stats(count: 0, total: 0.0, buckets: [:])
    let mut i = 0
    while i < values.len() {
        let v = values[i]
        stats.count += 1
        stats.total += v

        let key = if v >= THRESHOLD { "high" } else { "low" }
        let prev = stats.buckets.get(key).unwrap_or(0)
        stats.buckets[key] = prev + 1
        i += 1
    }
    stats
}

pub fn classify(r: Result<Option<Int>, String>) -> String {
    match r {
        Ok(Some(0)) => "zero",
        Ok(Some(-1)) => "minus one",
        Ok(Some(n)) => f"n={n}, double={n * 2}, {{braces}}",
        Ok(None) => "none",
        Err(e) => f"error: {e}",
    }
}

pub fn render(stats: Stats) -> String {
    let mut lines: List<String> = []
    for key, count in stats.buckets {
        lines.push(f"{key}: {count}")
    }
    lines.join("\n")
}

pub fn parse_all(items: List<String>) -> Option<List<Int>> {
    let mut out: List<Int> = []
    for item in items {
        out.push(item.trim().parse_int()?)
    }
    Some(out)
}

pub fn shade(level: lithra.Level, gain: Float) -> Int {
    let scaled = match level {
        lithra.Level::Dim => 1,
        lithra.Level::Bright(n) => n * 2,
    }
    let weights = [
        1.5e-4,
        2.0,
        -(3.0 - gain),
    ]
    let total = (scaled + 1) * 3 % 7 - -scaled
    if !(total > 0 && gain <= 1.0) || weights.is_empty() {
        return MIN_SCORE
    }
    (total.to_float() * weights[0]).round().to_int()
}

pub fn ranges(n: Int) -> Int {
    let mut sum = 0
    for i in 0..n * 2 {
        sum += i
        continue
    }
    sum
}
"#;
