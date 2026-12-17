//! Multi-threaded deterministic simulation soak runner for Morrow.
//!
//! Runs every workload registered in `morrow_conformance::workload::WORKLOADS`, one after
//! another, each sharded across worker threads with `std::thread::scope`. Each workload runs
//! `--seeds` scaled by its weight (`--weights`), starting at `--start`. The fixed conformance
//! corpus of workload 4 runs once per campaign. Writes JSON, a Markdown summary, and a
//! failure report with a replay command per failing seed.

use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::Instant;

use morrow_conformance::corpus::default_corpus_root;
use morrow_conformance::dst::{DstConfig, DstFailure};
use morrow_conformance::workload::{
    Coverage, VmRuns, WORKLOADS, Workload, WorkloadInfo, WorkloadReport, find,
};
use morrow_core::json::JsonWriter;

/// Base seeds of the long campaign (`mise run soak-long`); each workload scales it by its
/// weight.
const DEFAULT_SOAK_SEEDS: u64 = 5_200_000;
const RUNS_PER_DAY_MODEL: f64 = 1_000.0;
const DAYS_PER_YEAR: f64 = 365.25;

struct Args {
    start: u64,
    seeds: u64,
    threads: usize,
    /// Selected workload numbers, in registry order.
    only: Vec<u64>,
    /// Weight overrides in percent, by workload number.
    weights: BTreeMap<u64, u64>,
    out: Option<String>,
    summary_md: Option<String>,
    failure_report: Option<String>,
    help: bool,
}

impl Args {
    fn weight(&self, info: &WorkloadInfo) -> u64 {
        self.weights
            .get(&info.number)
            .copied()
            .unwrap_or(info.weight_percent)
    }
}

/// One workload's merged result and wall time.
struct Ran {
    report: WorkloadReport,
    weight_percent: u64,
    wall_secs: f64,
}

struct ReportSummary<'a> {
    args: &'a Args,
    elapsed_secs: f64,
    ran: &'a [Ran],
    vm_runs_counted: u64,
    vm_runs_estimated: u64,
    simulated_years: f64,
    total_failures: usize,
    coverage_misses: usize,
}

impl ReportSummary<'_> {
    const fn total_vm_runs(&self) -> u64 {
        self.vm_runs_counted.saturating_add(self.vm_runs_estimated)
    }

    fn first_failure(&self) -> Option<&DstFailure> {
        self.ran.iter().find_map(|r| r.report.failures.first())
    }
}

fn parse_u64(flag: &str, val: &str) -> Result<u64, String> {
    val.trim()
        .parse::<u64>()
        .map_err(|e| format!("invalid {flag} `{val}`: {e}"))
}

fn lookup(selector: &str) -> Result<u64, String> {
    find(selector)
        .map(|w| w.info().number)
        .ok_or_else(|| format!("unknown workload `{selector}` (registered: {})", list()))
}

fn list() -> String {
    WORKLOADS
        .iter()
        .map(|w| w.info().number.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_only(val: &str, only: &mut Vec<u64>) -> Result<(), String> {
    for part in val.split(',').filter(|p| !p.trim().is_empty()) {
        let number = lookup(part)?;
        if !only.contains(&number) {
            only.push(number);
        }
    }
    Ok(())
}

fn parse_weights(val: &str, weights: &mut BTreeMap<u64, u64>) -> Result<(), String> {
    for part in val.split(',').filter(|p| !p.trim().is_empty()) {
        let (name, pct) = part
            .split_once('=')
            .ok_or_else(|| format!("invalid --weights entry `{part}`; expected N=PERCENT"))?;
        weights.insert(lookup(name)?, parse_u64("--weights percent", pct)?);
    }
    Ok(())
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        start: 0,
        seeds: DEFAULT_SOAK_SEEDS,
        threads: thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get),
        only: Vec::new(),
        weights: BTreeMap::new(),
        out: None,
        summary_md: None,
        failure_report: None,
        help: false,
    };
    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        let mut value = || {
            iter.next()
                .ok_or_else(|| format!("missing value for {arg}"))
        };
        match arg.as_str() {
            "--start" => args.start = parse_u64("--start", &value()?)?,
            "--seeds" => args.seeds = parse_u64("--seeds", &value()?)?,
            "--threads" => {
                let val = value()?;
                args.threads = val
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --threads `{val}`: {e}"))?;
                if args.threads == 0 {
                    return Err(String::from("--threads must be >= 1"));
                }
            }
            "--only" => parse_only(&value()?, &mut args.only)?,
            "--weights" => parse_weights(&value()?, &mut args.weights)?,
            "--out" => args.out = Some(value()?),
            "--summary-md" => args.summary_md = Some(value()?),
            "--failure-report" => args.failure_report = Some(value()?),
            "--help" | "-h" => args.help = true,
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    Ok(args)
}

fn usage() -> String {
    let mut out = String::from(
        "Usage: morrow-soak [--start N] [--seeds N] [--threads N] [--only W[,W..]]\n\
         \x20                  [--weights W=PERCENT[,..]] [--out PATH] [--summary-md PATH]\n\
         \x20                  [--failure-report PATH]\n\n",
    );
    let _ = writeln!(
        out,
        "Each workload runs `--seeds` x its weight / 100 seeds (rounded up) from `--start`.\n\
         Default: --start 0 --seeds {DEFAULT_SOAK_SEEDS} --threads <num_cpus>, every workload.\n\n\
         Registered workloads (default weight):"
    );
    for w in WORKLOADS {
        let info = w.info();
        let _ = writeln!(
            out,
            "  {}  {:<32} {:>5}%",
            info.number, info.title, info.weight_percent
        );
    }
    out
}

fn push_f64(w: &mut JsonWriter, value: f64) {
    w.push_raw(&format!("{value:.2}"));
}

fn push_count(w: &mut JsonWriter, n: usize) {
    w.push_u64(u64::try_from(n).unwrap_or(u64::MAX));
}

fn format_workload_json(w: &mut JsonWriter, ran: &Ran) {
    let report = &ran.report;
    w.push_raw(",\n  ");
    w.push_str(report.info.id);
    w.push_raw(": {\n    \"seeds\": ");
    w.push_u64(report.seeds);
    for (key, value) in &report.counters {
        if matches!(*key, "seeds" | "vm_runs" | "failures") {
            continue;
        }
        w.push_raw(",\n    ");
        w.push_str(key);
        w.push_raw(": ");
        w.push_u64(*value);
    }
    w.push_raw(",\n    \"vm_runs\": ");
    w.push_u64(report.vm_runs.total());
    w.push_raw(",\n    \"vm_runs_method\": ");
    w.push_str(report.vm_runs.method());
    w.push_raw(",\n    \"weight_percent\": ");
    w.push_u64(ran.weight_percent);
    w.push_raw(",\n    \"seed_start\": ");
    w.push_u64(report.config.start);
    w.push_raw(",\n    \"wall_seconds\": ");
    push_f64(w, ran.wall_secs);
    w.push_raw(",\n    \"coverage\": ");
    match &report.coverage {
        Coverage::Skipped => w.push_str("skipped"),
        Coverage::Met => w.push_str("met"),
        Coverage::Missed(message) => w.push_str(&format!("missed: {message}")),
    }
    w.push_raw(",\n    \"failures\": ");
    push_count(w, report.failures.len());
    w.push_raw("\n  }");
}

fn format_report_json(summary: &ReportSummary<'_>) -> String {
    let mut w = JsonWriter::new();
    w.push_raw("{\n  \"version\": ");
    w.push_str(env!("CARGO_PKG_VERSION"));
    w.push_raw(",\n  \"seed_start\": ");
    w.push_u64(summary.args.start);
    w.push_raw(",\n  \"seeds_per_workload\": ");
    w.push_u64(summary.args.seeds);
    w.push_raw(",\n  \"threads\": ");
    push_count(&mut w, summary.args.threads);
    w.push_raw(",\n  \"elapsed_seconds\": ");
    push_f64(&mut w, summary.elapsed_secs);
    w.push_raw(",\n  \"total_failures\": ");
    push_count(&mut w, summary.total_failures);
    w.push_raw(",\n  \"coverage_misses\": ");
    push_count(&mut w, summary.coverage_misses);
    w.push_raw(",\n  \"first_failure\": ");
    if let Some(fail) = summary.first_failure() {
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
    w.push_u64(summary.total_vm_runs());
    w.push_raw(",\n  \"vm_runs_counted\": ");
    w.push_u64(summary.vm_runs_counted);
    w.push_raw(",\n  \"vm_runs_estimated\": ");
    w.push_u64(summary.vm_runs_estimated);
    w.push_raw(",\n  \"usage_model_runs_per_day\": 1000");
    w.push_raw(",\n  \"simulated_years\": ");
    push_f64(&mut w, summary.simulated_years);
    w.push_raw(",\n  \"workloads_run\": [");
    for (idx, ran) in summary.ran.iter().enumerate() {
        if idx > 0 {
            w.push_raw(", ");
        }
        w.push_str(ran.report.info.id);
    }
    w.push_raw("]");
    for ran in summary.ran {
        format_workload_json(&mut w, ran);
    }
    w.push_raw("\n}\n");
    w.into_string()
}

fn format_summary_md(summary: &ReportSummary<'_>) -> String {
    let status = if summary.total_failures == 0 && summary.coverage_misses == 0 {
        "PASS"
    } else {
        "FAIL"
    };
    let mut out = String::new();
    let _ = writeln!(out, "## Morrow DST Soak Summary ({status})\n");
    let _ = writeln!(
        out,
        "- **Seeds:** `{}` base seeds from `{}`, scaled per workload by its weight, across `{}` threads in `{:.2}s`",
        summary.args.seeds, summary.args.start, summary.args.threads, summary.elapsed_secs
    );
    let _ = writeln!(
        out,
        "- **Simulated volume:** `{}` VM runs (`{}` counted, `{}` estimated; `{:.2}` years at 1,000 runs/day)",
        summary.total_vm_runs(),
        summary.vm_runs_counted,
        summary.vm_runs_estimated,
        summary.simulated_years
    );
    let _ = writeln!(
        out,
        "- **Failures:** `{}` (coverage misses: `{}`)\n",
        summary.total_failures, summary.coverage_misses
    );
    let _ = writeln!(
        out,
        "| Workload | Seeds (weight) | VM runs | Wall | Counters | Failures |"
    );
    let _ = writeln!(out, "| --- | ---: | ---: | ---: | --- | ---: |");
    for ran in summary.ran {
        let r = &ran.report;
        let counters = r
            .counters
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            out,
            "| {} ({}) | {} ({}%) | {} ({}) | {:.1}s | {} | {} |",
            r.info.id,
            r.info.title,
            r.seeds,
            ran.weight_percent,
            r.vm_runs.total(),
            r.vm_runs.method(),
            ran.wall_secs,
            counters,
            r.failures.len()
        );
    }
    out
}

fn format_failure_report(summary: &ReportSummary<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "### Simulation failures ({} total, {} coverage misses)\n",
        summary.total_failures, summary.coverage_misses
    );
    for ran in summary.ran {
        if let Coverage::Missed(message) = &ran.report.coverage {
            let _ = writeln!(
                out,
                "- **Coverage miss in `{}`:** {message}\n",
                ran.report.info.id
            );
        }
    }
    let failures = summary
        .ran
        .iter()
        .flat_map(|r| r.report.failures.iter().map(move |f| (r, f)));
    for (idx, (ran, failure)) in failures.take(10).enumerate() {
        let _ = writeln!(
            out,
            "#### Failure {}: `{}` (seed `{}`)\n",
            idx.saturating_add(1),
            failure.workload,
            failure.seed
        );
        let _ = writeln!(
            out,
            "```sh\n{}\n```\n",
            ran.report.replay_command(failure.seed)
        );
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

fn selected(args: &Args) -> Vec<&'static dyn Workload> {
    WORKLOADS
        .iter()
        .copied()
        .filter(|w| args.only.is_empty() || args.only.contains(&w.info().number))
        .collect()
}

fn run_campaign(args: &Args) -> Result<Vec<Ran>, String> {
    let corpus_root = default_corpus_root();
    let mut ran = Vec::new();
    for workload in selected(args) {
        let info = workload.info();
        let weight_percent = args.weight(info);
        let config = DstConfig {
            start: args.start,
            seeds: WorkloadInfo::weighted_seeds(args.seeds, weight_percent),
        };
        eprintln!(
            "{}: {} seeds from {} ({}% of {}) ...",
            info.id, config.seeds, config.start, weight_percent, args.seeds
        );
        if config.start.checked_add(config.seeds).is_none() {
            return Err(format!(
                "{}: seed range {}..+{} overflows u64",
                info.id, config.start, config.seeds
            ));
        }
        let started = Instant::now();
        let report = workload.run_sharded(config, Some(&corpus_root), args.threads)?;
        if report.seeds != config.seeds {
            return Err(format!(
                "{}: ran {} seeds, expected {}",
                info.id, report.seeds, config.seeds
            ));
        }
        let wall_secs = started.elapsed().as_secs_f64();
        eprintln!(
            "{}: done in {wall_secs:.1}s, {} VM runs ({}), {} failure(s)",
            info.id,
            report.vm_runs.total(),
            report.vm_runs.method(),
            report.failures.len()
        );
        ran.push(Ran {
            report,
            weight_percent,
            wall_secs,
        });
    }
    Ok(ran)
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
        print!("{}", usage());
        return ExitCode::SUCCESS;
    }

    let started = Instant::now();
    let ran = match run_campaign(&args) {
        Ok(ran) => ran,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let elapsed_secs = started.elapsed().as_secs_f64();

    let mut vm_runs_counted = 0u64;
    let mut vm_runs_estimated = 0u64;
    for r in &ran {
        match r.report.vm_runs {
            VmRuns::Counted(n) => vm_runs_counted = vm_runs_counted.saturating_add(n),
            VmRuns::Estimated(n) => vm_runs_estimated = vm_runs_estimated.saturating_add(n),
        }
    }
    let total_failures = ran
        .iter()
        .fold(0usize, |n, r| n.saturating_add(r.report.failures.len()));
    let coverage_misses = ran
        .iter()
        .filter(|r| matches!(r.report.coverage, Coverage::Missed(_)))
        .count();
    let summary = ReportSummary {
        args: &args,
        elapsed_secs,
        ran: &ran,
        vm_runs_counted,
        vm_runs_estimated,
        simulated_years: u64_to_f64_lossy(vm_runs_counted.saturating_add(vm_runs_estimated))
            / (RUNS_PER_DAY_MODEL * DAYS_PER_YEAR),
        total_failures,
        coverage_misses,
    };

    let report = format_report_json(&summary);
    println!("{report}");

    if let Some(path) = &args.out
        && let Err(err) = write_file_creating_parents(path, &report)
    {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }
    if let Some(path) = &args.summary_md
        && let Err(err) = write_file_creating_parents(path, &format_summary_md(&summary))
    {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }

    if total_failures == 0 && coverage_misses == 0 {
        return ExitCode::SUCCESS;
    }
    if let Some(path) = &args.failure_report
        && let Err(err) = write_file_creating_parents(path, &format_failure_report(&summary))
    {
        eprintln!("error: {err}");
    }
    eprintln!(
        "SOAK FAILED with {total_failures} failure(s) and {coverage_misses} coverage miss(es):"
    );
    for r in &ran {
        if let Coverage::Missed(message) = &r.report.coverage {
            eprintln!("{}: coverage missed: {message}", r.report.info.id);
        }
        for failure in r.report.failures.iter().take(5) {
            eprintln!(
                "{failure}\nreplay: {}",
                r.report.replay_command(failure.seed)
            );
        }
    }
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_report_has_a_replay_command_per_failure() {
        let mut report = find("3")
            .unwrap()
            .run(
                DstConfig {
                    start: 40,
                    seeds: 1,
                },
                None,
            )
            .unwrap();
        report.failures.push(DstFailure {
            workload: "workload3",
            seed: 41,
            message: String::from("slice_fuel=1 differs"),
            source: Some(String::from("pub fn main() -> Int { 1 }\n")),
        });
        report.coverage = Coverage::Missed(String::from("no lockstep run"));
        let ran = [Ran {
            report,
            weight_percent: 25,
            wall_secs: 0.5,
        }];
        let args = Args {
            start: 40,
            seeds: 4,
            threads: 2,
            only: vec![3],
            weights: BTreeMap::new(),
            out: None,
            summary_md: None,
            failure_report: None,
            help: false,
        };
        let summary = ReportSummary {
            args: &args,
            elapsed_secs: 1.0,
            ran: &ran,
            vm_runs_counted: 0,
            vm_runs_estimated: 42,
            simulated_years: 0.0,
            total_failures: 1,
            coverage_misses: 1,
        };
        let md = format_failure_report(&summary);
        assert!(
            md.contains("--only 3 --weights 3=100 --start 41 --seeds 1"),
            "{md}"
        );
        assert!(
            md.contains("Coverage miss in `workload3`:** no lockstep run"),
            "{md}"
        );
        assert!(md.contains("pub fn main() -> Int { 1 }"), "{md}");
        let json = format_report_json(&summary);
        assert!(json.contains("\"first_failure\": {\"workload\": \"workload3\", \"seed\": 41"));
        assert!(json.contains("\"coverage\": \"missed: no lockstep run\""));
        assert!(format_summary_md(&summary).starts_with("## Morrow DST Soak Summary (FAIL)"));
    }

    #[test]
    fn parses_only_and_weights() {
        let mut only = Vec::new();
        parse_only("w3, 1,3", &mut only).unwrap();
        assert_eq!(only, [3, 1]);
        let mut weights = BTreeMap::new();
        parse_weights("workload2=5,4=0", &mut weights).unwrap();
        assert_eq!(weights.get(&2), Some(&5));
        assert_eq!(weights.get(&4), Some(&0));
        assert!(parse_weights("2", &mut weights).is_err());
        assert!(parse_only("7", &mut only).is_err());
    }
}
