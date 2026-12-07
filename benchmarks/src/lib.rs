//! Shared harness for the Morrow and native Rust benchmark binaries.
//!
//! Every engine (including the C harness in `c/bench_lua.c`) follows the same protocol:
//! 100 untimed warmup iterations, then a fixed number of individually timed iterations on a
//! monotonic clock. Each timed iteration also produces an output string, checked (outside
//! the timed region) to equal the first iteration's output. Results are printed as JSON.

pub mod native;

use std::fmt::Write as _;
use std::time::Instant;

/// Fifty realistic Git branch names, one per line (shared with the Lua harness).
pub const BRANCHES_TXT: &str = include_str!("../scripts/branches.txt");
/// JSON build config digested by `warm_json_digest` (shared with the Lua harness).
pub const CONFIG_JSON: &str = include_str!("../scripts/config.json");

/// Prefix typed by the user in the completion workloads (glob `f**`).
pub const COMPLETE_PREFIX: &str = "f";
/// Default branch, pinned and boosted to weight 1000.
pub const DEFAULT_BRANCH: &str = "main";
/// Sieve upper bound (303 primes).
pub const SIEVE_N: i64 = 2000;
/// Recursive Fibonacci argument (17711, 57,313 calls).
pub const FIB_N: i64 = 22;

/// Untimed iterations before every measurement.
pub const WARMUP: usize = 100;
/// Timed iterations for fast operations.
pub const ITERS_FAST: usize = 2000;
/// Timed iterations for heavier operations.
pub const ITERS_HEAVY: usize = 500;

/// Branch names from `branches.txt`, in file order.
pub fn branches() -> Vec<&'static str> {
    BRANCHES_TXT
        .lines()
        .filter(|line| !line.is_empty())
        .collect()
}

/// One measured workload for one engine.
pub struct Sample {
    pub workload: &'static str,
    pub variant: &'static str,
    pub iterations: usize,
    pub times_ns: Vec<u64>,
    pub output: String,
}

/// Print `message` to stderr and exit with status 1.
pub fn fail(message: &str) -> ! {
    eprintln!("benchmark failure: {message}");
    std::process::exit(1)
}

/// Run `op` `WARMUP` times untimed, then `iterations` times timed one by one.
///
/// `render` turns each result into the comparable output string; it runs outside the timed
/// region, and every iteration must render identically.
pub fn measure<T>(
    workload: &'static str,
    variant: &'static str,
    iterations: usize,
    mut op: impl FnMut() -> T,
    render: impl Fn(&T) -> String,
) -> Sample {
    for _ in 0..WARMUP {
        std::hint::black_box(op());
    }
    let mut times_ns = Vec::with_capacity(iterations);
    let mut output: Option<String> = None;
    for _ in 0..iterations {
        let start = Instant::now();
        let result = std::hint::black_box(op());
        let elapsed = start.elapsed();
        times_ns.push(u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX));
        let text = render(&result);
        match &output {
            None => output = Some(text),
            Some(first) if *first == text => {}
            Some(first) => fail(&format!(
                "{workload}/{variant}: output changed between iterations: {first:?} vs {text:?}"
            )),
        }
    }
    Sample {
        workload,
        variant,
        iterations,
        times_ns,
        output: output.unwrap_or_default(),
    }
}

/// A row for an operation that has no equivalent on this engine.
pub fn not_applicable(workload: &'static str, variant: &'static str) -> Sample {
    Sample {
        workload,
        variant,
        iterations: 0,
        times_ns: Vec::new(),
        output: String::from("n/a"),
    }
}

/// Nearest-rank percentile of sorted nanoseconds, in microseconds.
fn percentile_us(sorted: &[u64], pct: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    // rank = ceil(pct * n / 100), 1-based.
    let rank = (pct * sorted.len()).div_ceil(100).max(1);
    let ns = sorted.get(rank - 1).copied().unwrap_or(0);
    ns_to_us(ns)
}

#[allow(clippy::cast_precision_loss)]
fn ns_to_us(ns: u64) -> f64 {
    ns as f64 / 1000.0
}

fn json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Print every sample as one JSON document on stdout.
#[allow(clippy::cast_precision_loss)]
pub fn print_report(engine: &str, engine_version: &str, samples: &[Sample]) {
    let mut out = String::new();
    out.push_str("{\"engine\":");
    json_string(&mut out, engine);
    out.push_str(",\"engine_version\":");
    json_string(&mut out, engine_version);
    out.push_str(",\"samples\":[");
    for (i, sample) in samples.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let mut sorted = sample.times_ns.clone();
        sorted.sort_unstable();
        let total: u64 = sorted.iter().sum();
        let mean = if sorted.is_empty() {
            0.0
        } else {
            ns_to_us(total) / sorted.len() as f64
        };
        out.push_str("{\"workload\":");
        json_string(&mut out, sample.workload);
        out.push_str(",\"variant\":");
        json_string(&mut out, sample.variant);
        let _ = write!(
            out,
            ",\"warmup\":{},\"iterations\":{},\"p50_us\":{:.3},\"p95_us\":{:.3},\"min_us\":{:.3},\"mean_us\":{:.3},\"output\":",
            if sample.iterations == 0 { 0 } else { WARMUP },
            sample.iterations,
            percentile_us(&sorted, 50),
            percentile_us(&sorted, 95),
            sorted.first().map_or(0.0, |ns| ns_to_us(*ns)),
            mean,
        );
        json_string(&mut out, &sample.output);
        out.push('}');
    }
    out.push_str("]}");
    println!("{out}");
}
