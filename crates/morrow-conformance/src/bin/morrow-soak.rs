//! Multi-threaded deterministic simulation soak runner for Morrow.
//!
//! Splits a deterministic seed range across worker threads with `std::thread::scope`,
//! executes all three DST workloads (differential oracle + fault injection + `FastPlan`
//! parity, bytecode mutation fuzzer, and single-instruction slicing + cancellation),
//! and writes JSON, Markdown summary, and failure reports.

use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::Instant;

use morrow_conformance::dst::{
    DstConfig, DstFailure, Workload1Stats, Workload2Stats, Workload3Stats, run_workload1,
    run_workload2, run_workload3,
};
use morrow_core::json::JsonWriter;

const DEFAULT_SOAK_SEEDS: u64 = 520_000;
const RUNS_PER_DAY_MODEL: f64 = 1_000.0;
const DAYS_PER_YEAR: f64 = 365.25;

struct Args {
    start: u64,
    seeds: u64,
    threads: usize,
    out: Option<String>,
    summary_md: Option<String>,
    failure_report: Option<String>,
    help: bool,
}

struct ReportSummary<'a> {
    args: &'a Args,
    elapsed_secs: f64,
    w1: &'a Workload1Stats,
    w2: &'a Workload2Stats,
    w3: &'a Workload3Stats,
    total_vm_runs: u64,
    simulated_years: f64,
    total_failures: usize,
    first_failure: Option<&'a DstFailure>,
}

fn parse_args() -> Result<Args, String> {
    let default_threads = thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let mut start = 0u64;
    let mut seeds = DEFAULT_SOAK_SEEDS;
    let mut threads = default_threads;
    let mut out = None;
    let mut summary_md = None;
    let mut failure_report = None;
    let mut help = false;

    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--start" => {
                let val = iter.next().ok_or("missing value for --start")?;
                start = val
                    .parse::<u64>()
                    .map_err(|e| format!("invalid --start `{val}`: {e}"))?;
            }
            "--seeds" => {
                let val = iter.next().ok_or("missing value for --seeds")?;
                seeds = val
                    .parse::<u64>()
                    .map_err(|e| format!("invalid --seeds `{val}`: {e}"))?;
            }
            "--threads" => {
                let val = iter.next().ok_or("missing value for --threads")?;
                threads = val
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --threads `{val}`: {e}"))?;
                if threads == 0 {
                    return Err(String::from("--threads must be >= 1"));
                }
            }
            "--out" => {
                let val = iter.next().ok_or("missing value for --out")?;
                out = Some(val);
            }
            "--summary-md" => {
                let val = iter.next().ok_or("missing value for --summary-md")?;
                summary_md = Some(val);
            }
            "--failure-report" => {
                let val = iter.next().ok_or("missing value for --failure-report")?;
                failure_report = Some(val);
            }
            "--help" | "-h" => {
                help = true;
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }

    Ok(Args {
        start,
        seeds,
        threads,
        out,
        summary_md,
        failure_report,
        help,
    })
}

fn merge_counts_string(dst: &mut BTreeMap<String, u64>, src: BTreeMap<String, u64>) {
    for (k, v) in src {
        let entry = dst.entry(k).or_insert(0);
        *entry = entry.saturating_add(v);
    }
}

fn merge_counts_static(dst: &mut BTreeMap<&'static str, u64>, src: BTreeMap<&'static str, u64>) {
    for (k, v) in src {
        let entry = dst.entry(k).or_insert(0);
        *entry = entry.saturating_add(v);
    }
}

fn merge_w1(dst: &mut Workload1Stats, src: Workload1Stats) {
    dst.seeds = dst.seeds.saturating_add(src.seeds);
    dst.values = dst.values.saturating_add(src.values);
    merge_counts_string(&mut dst.traps, src.traps);
    dst.oracle_agreed = dst.oracle_agreed.saturating_add(src.oracle_agreed);
    dst.oracle_skipped = dst.oracle_skipped.saturating_add(src.oracle_skipped);
    dst.fault_injections = dst.fault_injections.saturating_add(src.fault_injections);
    dst.vm_runs = dst.vm_runs.saturating_add(src.vm_runs);
    dst.total_fuel = dst.total_fuel.saturating_add(src.total_fuel);
    dst.max_mem_peak = dst.max_mem_peak.max(src.max_mem_peak);
    dst.failures.extend(src.failures);
}

fn merge_w2(dst: &mut Workload2Stats, src: Workload2Stats) {
    dst.iterations = dst.iterations.saturating_add(src.iterations);
    dst.decode_rejected = dst.decode_rejected.saturating_add(src.decode_rejected);
    dst.decoded = dst.decoded.saturating_add(src.decoded);
    dst.exports_run = dst.exports_run.saturating_add(src.exports_run);
    dst.values = dst.values.saturating_add(src.values);
    merge_counts_string(&mut dst.traps, src.traps);
    merge_counts_static(&mut dst.mutations, src.mutations);
    dst.failures.extend(src.failures);
}

fn merge_w3(dst: &mut Workload3Stats, src: Workload3Stats) {
    dst.seeds = dst.seeds.saturating_add(src.seeds);
    dst.programs = dst.programs.saturating_add(src.programs);
    dst.values = dst.values.saturating_add(src.values);
    merge_counts_string(&mut dst.traps, src.traps);
    dst.single_step_slices = dst
        .single_step_slices
        .saturating_add(src.single_step_slices);
    dst.random_slices = dst.random_slices.saturating_add(src.random_slices);
    dst.provided = dst.provided.saturating_add(src.provided);
    dst.cancelled_mid_run = dst.cancelled_mid_run.saturating_add(src.cancelled_mid_run);
    dst.cancelled_pending = dst.cancelled_pending.saturating_add(src.cancelled_pending);
    dst.finished_before_cancel = dst
        .finished_before_cancel
        .saturating_add(src.finished_before_cancel);
    dst.failures.extend(src.failures);
}

fn chunk_configs(start: u64, seeds: u64, threads: usize) -> Vec<DstConfig> {
    if seeds == 0 {
        return Vec::new();
    }
    let worker_count = u64::try_from(threads).unwrap_or(1).clamp(1, seeds);
    let base = seeds.checked_div(worker_count).unwrap_or(0);
    let rem = seeds.checked_rem(worker_count).unwrap_or(0);
    let mut chunks = Vec::new();
    let mut cursor = start;
    for idx in 0..worker_count {
        let len = base.saturating_add(u64::from(idx < rem));
        chunks.push(DstConfig {
            start: cursor,
            seeds: len,
        });
        cursor = cursor.saturating_add(len);
    }
    chunks
}

fn format_report_json(summary: &ReportSummary<'_>) -> String {
    let mut w = JsonWriter::new();
    w.push_raw("{\n");
    w.push_raw("  \"version\": ");
    w.push_str(env!("CARGO_PKG_VERSION"));
    w.push_raw(",\n  \"seed_start\": ");
    w.push_u64(summary.args.start);
    w.push_raw(",\n  \"seeds_per_workload\": ");
    w.push_u64(summary.args.seeds);
    w.push_raw(",\n  \"threads\": ");
    w.push_u64(u64::try_from(summary.args.threads).unwrap_or(1));
    w.push_raw(",\n  \"elapsed_seconds\": ");
    w.push_raw(&format!("{:.2}", summary.elapsed_secs));
    w.push_raw(",\n  \"total_failures\": ");
    w.push_u64(u64::try_from(summary.total_failures).unwrap_or(u64::MAX));
    w.push_raw(",\n  \"first_failure\": ");
    if let Some(fail) = summary.first_failure {
        w.push_raw("{\"workload\": ");
        w.push_str(fail.workload);
        w.push_raw(", \"seed\": ");
        w.push_u64(fail.seed);
        w.push_raw(", \"message\": ");
        w.push_str(&fail.message);
        w.push_raw("}");
    } else {
        w.push_raw("null");
    }
    w.push_raw(",\n  \"total_distinct_vm_runs\": ");
    w.push_u64(summary.total_vm_runs);
    w.push_raw(",\n  \"usage_model_runs_per_day\": 1000");
    w.push_raw(",\n  \"simulated_years\": ");
    w.push_raw(&format!("{:.2}", summary.simulated_years));
    w.push_raw(",\n  \"workload1\": {\n    \"seeds\": ");
    w.push_u64(summary.w1.seeds);
    w.push_raw(",\n    \"oracle_agreed\": ");
    w.push_u64(summary.w1.oracle_agreed);
    w.push_raw(",\n    \"oracle_skipped\": ");
    w.push_u64(summary.w1.oracle_skipped);
    w.push_raw(",\n    \"fault_injections\": ");
    w.push_u64(summary.w1.fault_injections);
    w.push_raw(",\n    \"vm_runs\": ");
    w.push_u64(summary.w1.vm_runs);
    w.push_raw(",\n    \"total_fuel\": ");
    w.push_u64(summary.w1.total_fuel);
    w.push_raw(",\n    \"max_mem_peak\": ");
    w.push_u64(summary.w1.max_mem_peak);
    w.push_raw(",\n    \"failures\": ");
    w.push_u64(u64::try_from(summary.w1.failures.len()).unwrap_or(u64::MAX));
    w.push_raw("\n  },\n  \"workload2\": {\n    \"mutated_images\": ");
    w.push_u64(summary.w2.iterations);
    w.push_raw(",\n    \"decode_rejected\": ");
    w.push_u64(summary.w2.decode_rejected);
    w.push_raw(",\n    \"decoded\": ");
    w.push_u64(summary.w2.decoded);
    w.push_raw(",\n    \"exports_run\": ");
    w.push_u64(summary.w2.exports_run);
    w.push_raw(",\n    \"failures\": ");
    w.push_u64(u64::try_from(summary.w2.failures.len()).unwrap_or(u64::MAX));
    w.push_raw("\n  },\n  \"workload3\": {\n    \"seeds\": ");
    w.push_u64(summary.w3.seeds);
    w.push_raw(",\n    \"programs\": ");
    w.push_u64(summary.w3.programs);
    w.push_raw(",\n    \"single_step_slices\": ");
    w.push_u64(summary.w3.single_step_slices);
    w.push_raw(",\n    \"random_slices\": ");
    w.push_u64(summary.w3.random_slices);
    w.push_raw(",\n    \"host_calls_provided\": ");
    w.push_u64(summary.w3.provided);
    w.push_raw(",\n    \"cancelled_mid_run\": ");
    w.push_u64(summary.w3.cancelled_mid_run);
    w.push_raw(",\n    \"cancelled_pending\": ");
    w.push_u64(summary.w3.cancelled_pending);
    w.push_raw(",\n    \"failures\": ");
    w.push_u64(u64::try_from(summary.w3.failures.len()).unwrap_or(u64::MAX));
    w.push_raw("\n  }\n}\n");
    w.into_string()
}

fn format_summary_md(summary: &ReportSummary<'_>) -> String {
    let status = if summary.total_failures == 0 {
        "PASS"
    } else {
        "FAIL"
    };
    let end_seed = summary.args.start.saturating_add(summary.args.seeds);
    let mut out = String::new();
    let _ = writeln!(out, "## Morrow DST Soak Summary ({status})\n");
    let _ = writeln!(
        out,
        "- **Seed range:** `{}..{}` (`{}` seeds per workload across `{}` threads in `{:.2}s`)",
        summary.args.start,
        end_seed,
        summary.args.seeds,
        summary.args.threads,
        summary.elapsed_secs
    );
    let _ = writeln!(
        out,
        "- **Simulated volume:** `{}` distinct VM runs (`{:.2}` years at 1,000 runs/day)",
        summary.total_vm_runs, summary.simulated_years
    );
    let _ = writeln!(out, "- **Failures:** `{}`\n", summary.total_failures);
    let _ = writeln!(out, "| Workload | Metric | Count | Failures |");
    let _ = writeln!(out, "| --- | --- | ---: | ---: |");
    let _ = writeln!(
        out,
        "| Workload 1 (oracle + `FastPlan` + faults) | Oracle agreed / Fault injections / VM runs | {} / {} / {} | {} |",
        summary.w1.oracle_agreed,
        summary.w1.fault_injections,
        summary.w1.vm_runs,
        summary.w1.failures.len()
    );
    let _ = writeln!(
        out,
        "| Workload 2 (bytecode mutation fuzzer) | Mutated images / Executed exports | {} / {} | {} |",
        summary.w2.iterations,
        summary.w2.exports_run,
        summary.w2.failures.len()
    );
    let _ = writeln!(
        out,
        "| Workload 3 (slicing + cancel) | Single-step slices / Host calls / Cancels | {} / {} / {} | {} |",
        summary.w3.single_step_slices,
        summary.w3.provided,
        summary.w3.cancelled_mid_run,
        summary.w3.failures.len()
    );
    out
}

fn format_failure_report(
    w1: &[DstFailure],
    w2: &[DstFailure],
    w3: &[DstFailure],
    total: usize,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "### Simulation failures ({total} total)\n");
    for (idx, failure) in w1
        .iter()
        .chain(w2.iter())
        .chain(w3.iter())
        .take(10)
        .enumerate()
    {
        let _ = writeln!(
            out,
            "#### Failure {}: `{}` (seed `{}`)\n",
            idx.saturating_add(1),
            failure.workload,
            failure.seed
        );
        let _ = writeln!(out, "```sh");
        let _ = writeln!(
            out,
            "MORROW_DST_SEED_START={} MORROW_DST_SEEDS=1 cargo test --release -p morrow-conformance --test dst_tests -- --nocapture",
            failure.seed
        );
        let _ = writeln!(out, "```\n");
        let _ = writeln!(out, "```text\n{}\n```\n", failure.message);
        if let Some(src) = &failure.source {
            let _ = writeln!(
                out,
                "<details>\n<summary>Generated Morrow source</summary>\n\n```morrow\n{src}```\n</details>\n"
            );
        }
    }
    out
}

fn write_file_creating_parents(path: &str, content: &str) -> Result<(), String> {
    if let Some(parent) = Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory `{}`: {e}", parent.display()))?;
    }
    fs::write(path, content).map_err(|e| format!("failed to write `{path}`: {e}"))
}

fn u64_to_f64_lossy(v: u64) -> f64 {
    let hi = f64::from(u32::try_from(v >> 32).unwrap_or(u32::MAX));
    let lo = f64::from(u32::try_from(v & 0xFFFF_FFFF).unwrap_or(u32::MAX));
    hi.mul_add(4_294_967_296.0, lo)
}

fn print_failures(failures: &[DstFailure]) {
    for failure in failures.iter().take(5) {
        eprintln!("{failure}");
    }
}

fn run_parallel_soak(args: &Args) -> Result<(Workload1Stats, Workload2Stats, Workload3Stats), ()> {
    let chunks = chunk_configs(args.start, args.seeds, args.threads);
    let results: Result<Vec<(Workload1Stats, Workload2Stats, Workload3Stats)>, ()> =
        thread::scope(|scope| {
            let mut handles = Vec::with_capacity(chunks.len());
            for cfg in chunks {
                handles.push(scope.spawn(move || {
                    let w1 = run_workload1(cfg);
                    let w2 = run_workload2(cfg);
                    let w3 = run_workload3(cfg);
                    (w1, w2, w3)
                }));
            }
            let mut out = Vec::with_capacity(handles.len());
            for handle in handles {
                if let Ok(triple) = handle.join() {
                    out.push(triple);
                } else {
                    eprintln!("error: soak worker thread panicked");
                    return Err(());
                }
            }
            Ok(out)
        });

    let results = results?;
    let mut w1 = Workload1Stats::default();
    let mut w2 = Workload2Stats::default();
    let mut w3 = Workload3Stats::default();
    for (p1, p2, p3) in results {
        merge_w1(&mut w1, p1);
        merge_w2(&mut w2, p2);
        merge_w3(&mut w3, p3);
    }
    Ok((w1, w2, w3))
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    if args.help {
        println!(
            "Usage: morrow-soak [--start N] [--seeds N] [--threads N] [--out PATH] [--summary-md PATH] [--failure-report PATH]\n\
             Default: --start 0 --seeds {DEFAULT_SOAK_SEEDS} --threads <num_cpus>"
        );
        return ExitCode::SUCCESS;
    }

    let started = Instant::now();
    let Ok((w1, w2, w3)) = run_parallel_soak(&args) else {
        return ExitCode::FAILURE;
    };

    let elapsed_secs = started.elapsed().as_secs_f64();
    let total_vm_runs = w1
        .vm_runs
        .saturating_add(w2.exports_run)
        .saturating_add(w3.programs.saturating_mul(5));
    let simulated_years = u64_to_f64_lossy(total_vm_runs) / (RUNS_PER_DAY_MODEL * DAYS_PER_YEAR);
    let total_failures = w1
        .failures
        .len()
        .saturating_add(w2.failures.len())
        .saturating_add(w3.failures.len());
    let first_failure = w1
        .failures
        .first()
        .or_else(|| w2.failures.first())
        .or_else(|| w3.failures.first());

    let summary = ReportSummary {
        args: &args,
        elapsed_secs,
        w1: &w1,
        w2: &w2,
        w3: &w3,
        total_vm_runs,
        simulated_years,
        total_failures,
        first_failure,
    };

    let report = format_report_json(&summary);
    println!("{report}");

    if let Some(path) = &args.out
        && let Err(err) = write_file_creating_parents(path, &report)
    {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }

    if let Some(path) = &args.summary_md {
        let md = format_summary_md(&summary);
        if let Err(err) = write_file_creating_parents(path, &md) {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    }

    if total_failures > 0 {
        if let Some(path) = &args.failure_report {
            let md =
                format_failure_report(&w1.failures, &w2.failures, &w3.failures, total_failures);
            if let Err(err) = write_file_creating_parents(path, &md) {
                eprintln!("error: {err}");
            }
        }
        eprintln!("SOAK FAILED with {total_failures} failure(s):");
        print_failures(&w1.failures);
        print_failures(&w2.failures);
        print_failures(&w3.failures);
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
