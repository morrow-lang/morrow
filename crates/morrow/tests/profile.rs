//! Deterministic observed-run profiler: attribution invariants, transcripts, JSON, diffs,
//! and the HTML flame graph.

#![cfg(all(feature = "compiler", feature = "debug"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::missing_const_for_fn,
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::assert_is_empty
)]

use std::sync::Arc;

use morrow::{
    FunctionChange, Host, HostCtx, HostError, HostValue, Limits, Linker, NoopHost, Percent,
    ProfileError, ProfileMode, ProfileOptions, ProfileOutcome, ProfileReport, ProfileThresholds,
    Program, ReplayError, Transcript, Vm, compile_single, diff_profiles, profile_run,
    profile_transcript, render_flamegraph_html,
};

const FIB: &str = "\
fn fib(n: Int) -> Int {
    if n < 2 {
        return n
    }
    fib(n - 1) + fib(n - 2)
}

fn build(n: Int) -> List<Int> {
    let mut out: List<Int> = []
    for i in 0..n {
        out.push(i * i)
    }
    out
}

pub fn main(n: Int) -> Int {
    let squares = build(n)
    fib(n) + squares.len()
}

pub fn divide(a: Int, b: Int) -> Int {
    a / b
}
";

fn compile(src: &str) -> Arc<Program> {
    compile_single("prof", src).unwrap()
}

fn limits() -> Limits {
    Limits {
        fuel: 10_000_000,
        memory_bytes: 1 << 20,
        call_depth: 64,
    }
}

fn profile(program: &Program, export: &str, args: &[HostValue]) -> ProfileReport {
    profile_run(
        program,
        &mut NoopHost,
        export,
        args,
        limits(),
        ProfileOptions::default(),
    )
    .unwrap()
}

fn function<'r>(report: &'r ProfileReport, name: &str) -> &'r morrow::FunctionProfile {
    report
        .functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no function `{name}` in {:?}", report.functions))
}

/// Number of calls `fib(n)` makes to `fib` (including itself).
fn fib_calls(n: u64) -> u64 {
    if n < 2 {
        1
    } else {
        1 + fib_calls(n - 1) + fib_calls(n - 2)
    }
}

#[test]
fn attributes_every_unit_of_fuel_exactly_once() {
    let program = compile(FIB);
    let report = profile(&program, "main", &[HostValue::Int(10)]);

    // The profile agrees with a plain run of the same call.
    let (idx, _) = program.find_export("main").unwrap();
    let outcome = Vm::new()
        .call(
            &program,
            &mut NoopHost,
            idx,
            &[HostValue::Int(10)],
            limits(),
        )
        .unwrap();
    assert_eq!(report.total_fuel, outcome.stats.fuel_used);
    assert_eq!(report.mem_peak, outcome.stats.mem_peak);
    assert_eq!(report.outcome, ProfileOutcome::Value(String::from("65")));
    assert_eq!(report.mode, ProfileMode::Run);
    assert_eq!(report.export, "main");
    assert_eq!(report.args, vec![String::from("10")]);

    // Self fuel partitions the total, and so do the stack paths.
    assert_eq!(report.attributed_fuel(), report.total_fuel);
    let stack_fuel: u64 = report.stacks.iter().map(|s| s.self_fuel).sum();
    assert_eq!(stack_fuel, report.total_fuel);

    let main = function(&report, "main");
    let fib = function(&report, "fib");
    let build = function(&report, "build");
    assert_eq!(main.calls, 1);
    assert_eq!(build.calls, 1);
    assert_eq!(fib.calls, fib_calls(10));
    assert_eq!(main.inclusive_fuel, report.total_fuel);
    // Recursion is not double counted: inclusive fuel of `fib` is everything it ran.
    assert_eq!(
        main.self_fuel + fib.inclusive_fuel + build.inclusive_fuel,
        report.total_fuel
    );
    assert_eq!(fib.inclusive_fuel, fib.self_fuel);
    assert!(fib.inclusive_fuel > build.inclusive_fuel);
    assert_eq!(report.functions[0].name, "main");
    assert_eq!(report.functions[1].name, "fib");
    assert_eq!(main.source.as_deref(), Some("prof"));
    assert_eq!(fib.line, Some(2));
}

#[test]
fn tracks_allocation_volume_and_live_peaks() {
    let program = compile(FIB);
    let report = profile(&program, "main", &[HostValue::Int(12)]);
    let main = function(&report, "main");
    let fib = function(&report, "fib");
    let build = function(&report, "build");
    assert!(build.alloc_bytes > 0, "{build:?}");
    assert!(build.inclusive_alloc_bytes >= build.alloc_bytes);
    assert!(main.inclusive_alloc_bytes >= build.inclusive_alloc_bytes);
    // `fib` allocates only call frames, never heap values.
    assert!(build.peak_live_bytes > 0);
    assert!(main.peak_live_bytes >= build.peak_live_bytes);
    assert!(main.peak_live_bytes <= report.mem_peak);
    // `fib` runs while the squares list is alive, so its peak includes it.
    assert!(fib.peak_live_bytes > 0);
}

#[test]
fn stacks_and_lines_locate_the_hot_path() {
    let program = compile(FIB);
    let report = profile(&program, "main", &[HostValue::Int(8)]);
    let deepest = report.stacks.iter().map(|s| s.path.len()).max().unwrap();
    assert_eq!(deepest, 1 + 8); // main -> fib(8) -> ... -> fib(1)
    let chain = &report.stacks[0];
    assert_eq!(chain.path, vec![String::from("main")]);
    assert!(
        report
            .stacks
            .iter()
            .any(|s| s.path == ["main", "fib", "fib"])
    );
    let paths: Vec<&Vec<String>> = report.stacks.iter().map(|s| &s.path).collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted, "stacks are sorted by path");

    let hottest = &report.lines[0];
    assert_eq!(hottest.source, "prof");
    assert!((2..=5).contains(&hottest.line), "{hottest:?}");
    assert!(report.lines.windows(2).all(|w| w[0].fuel >= w[1].fuel));
    let line_fuel: u64 = report.lines.iter().map(|l| l.fuel).sum();
    assert!(line_fuel <= report.total_fuel);
    assert!(line_fuel > report.total_fuel / 2);
}

#[test]
fn profiles_are_deterministic_and_round_trip_through_json() {
    let program = compile(FIB);
    let a = profile(&program, "main", &[HostValue::Int(9)]);
    let b = profile(&program, "main", &[HostValue::Int(9)]);
    assert_eq!(a, b);
    let json = a.to_json();
    assert_eq!(json, b.to_json());
    assert!(json.starts_with("{\"format\":\"morrow-profile\",\"version\":1,"));
    assert!(json.ends_with("}\n"));
    let parsed = ProfileReport::from_json(&json).unwrap();
    assert_eq!(parsed, a);
    assert_eq!(parsed.to_json(), json);

    assert!(ProfileReport::from_json("{}").is_err());
    let wrong = json.replace("morrow-profile", "something-else");
    assert!(
        ProfileReport::from_json(&wrong)
            .unwrap_err()
            .contains("format")
    );
}

#[test]
fn traps_are_profiled_up_to_the_faulting_instruction() {
    let program = compile(FIB);
    let report = profile(&program, "divide", &[HostValue::Int(1), HostValue::Int(0)]);
    match &report.outcome {
        ProfileOutcome::Trap { kind, .. } => assert_eq!(kind, "DivisionByZero"),
        other => panic!("expected a trap, got {other:?}"),
    }
    assert!(report.total_fuel > 0);
    assert_eq!(report.attributed_fuel(), report.total_fuel);
    assert_eq!(function(&report, "divide").calls, 1);
    let json = report.to_json();
    assert_eq!(ProfileReport::from_json(&json).unwrap(), report);
}

#[test]
fn step_budget_and_missing_exports_are_errors() {
    let program = compile(FIB);
    let err = profile_run(
        &program,
        &mut NoopHost,
        "main",
        &[HostValue::Int(10)],
        limits(),
        ProfileOptions { max_steps: 10 },
    )
    .unwrap_err();
    assert_eq!(err, ProfileError::TooManySteps { max_steps: 10 });
    let err = profile_run(
        &program,
        &mut NoopHost,
        "nope",
        &[],
        limits(),
        ProfileOptions::default(),
    )
    .unwrap_err();
    assert_eq!(err, ProfileError::ExportNotFound(String::from("nope")));
    assert!(err.to_string().contains("nope"));
}

const SHOP: &str = "\
extern fn price(sku: String) -> Int

fn lookup(sku: String) -> Int {
    price(sku)
}

pub fn checkout(qty: Int) -> Int {
    let a = lookup(\"apple\")
    let b = lookup(\"pear\")
    (a + b) * qty
}
";

/// Host that prices every SKU at its length and charges 7 host fuel per call.
struct PriceHost;

impl Host for PriceHost {
    fn call(
        &mut self,
        _extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        ctx.charge_fuel(7)
            .map_err(|e| HostError::new(e.to_string()))?;
        match args.first() {
            Some(HostValue::String(s)) => Ok(HostValue::Int(i64::try_from(s.len()).unwrap())),
            _ => Err(HostError::new("bad args")),
        }
    }
}

fn record_checkout(program: &Arc<Program>) -> Transcript {
    let mut linker = Linker::<()>::new();
    linker
        .bind("price", |ctx, (), args| {
            ctx.charge_fuel(7)
                .map_err(|e| HostError::new(e.to_string()))?;
            match &args[0] {
                HostValue::String(s) => Ok(HostValue::Int(i64::try_from(s.len()).unwrap())),
                _ => Err(HostError::new("bad args")),
            }
        })
        .unwrap();
    let instance = linker.instantiate(program).unwrap();
    let (result, transcript) = instance
        .record(
            &mut Vm::new(),
            &mut (),
            "checkout",
            &[HostValue::Int(3)],
            limits(),
        )
        .unwrap();
    assert!(result.is_ok());
    transcript
}

#[test]
fn transcripts_profile_offline_with_host_fuel_charged_to_the_caller() {
    let program = compile(SHOP);
    let transcript = record_checkout(&program);
    let replayed = profile_transcript(&program, &transcript, ProfileOptions::default()).unwrap();
    let live = profile_run(
        &program,
        &mut PriceHost,
        "checkout",
        &[HostValue::Int(3)],
        limits(),
        ProfileOptions::default(),
    )
    .unwrap();

    assert_eq!(replayed.mode, ProfileMode::Replay);
    assert_eq!(replayed.host_calls, 2);
    assert_eq!(live.host_calls, 2);
    assert_eq!(replayed.total_fuel, transcript.stats.fuel_used);
    assert_eq!(replayed.mem_peak, transcript.stats.mem_peak);
    assert_eq!(replayed.outcome, ProfileOutcome::Value(String::from("27")));
    // Same costs whether the host is live or replayed.
    assert_eq!(replayed.functions, live.functions);
    assert_eq!(replayed.stacks, live.stacks);
    let lookup = function(&replayed, "lookup");
    assert_eq!(lookup.calls, 2);
    assert!(lookup.self_fuel >= 14, "host fuel counts toward the caller");
    assert_eq!(replayed.attributed_fuel(), replayed.total_fuel);
}

#[test]
fn transcripts_for_other_programs_are_rejected() {
    let program = compile(SHOP);
    let transcript = record_checkout(&program);
    let changed = compile(&SHOP.replace("(a + b) * qty", "(a + b) * qty + 1"));
    match profile_transcript(&changed, &transcript, ProfileOptions::default()) {
        Err(ProfileError::Replay(ReplayError::ProgramMismatch { .. })) => {}
        other => panic!("expected a program mismatch, got {other:?}"),
    }
    let mut tampered = transcript;
    tampered.calls[0].args = vec![HostValue::String(String::from("kiwi"))];
    match profile_transcript(&program, &tampered, ProfileOptions::default()) {
        Err(ProfileError::Replay(ReplayError::CallMismatch { index: 0, .. })) => {}
        other => panic!("expected a call mismatch, got {other:?}"),
    }
}

#[test]
fn diffs_flag_regressions_and_judge_budgets() {
    let program = compile(FIB);
    let base = profile(&program, "main", &[HostValue::Int(10)]);
    let head = profile(&program, "main", &[HostValue::Int(12)]);

    let same = diff_profiles(&base, &base, ProfileThresholds::default());
    assert!(same.ok);
    assert!(same.regressions.is_empty() && same.improvements.is_empty());
    assert_eq!(same.unchanged, base.functions.len());
    assert_eq!(same.fuel.delta, 0);

    let strict = ProfileThresholds {
        max_fuel_regression: Some(Percent::parse("5").unwrap()),
        max_memory_regression: None,
    };
    let diff = diff_profiles(&base, &head, strict);
    assert!(!diff.ok);
    assert!(diff.fuel_regressed);
    assert!(!diff.memory_regressed);
    assert!(diff.same_program);
    assert!(diff.fuel.delta > 0);
    assert_eq!(diff.regressions[0].name, "main");
    assert_eq!(diff.regressions[1].name, "fib");
    assert_eq!(diff.regressions[1].change, FunctionChange::Regressed);
    assert_eq!(
        diff.regressions[1].calls.new - diff.regressions[1].calls.old,
        fib_calls(12) - fib_calls(10)
    );

    let lenient = ProfileThresholds {
        max_fuel_regression: Some(Percent::parse("1000").unwrap()),
        max_memory_regression: Some(Percent::parse("1000").unwrap()),
    };
    assert!(diff_profiles(&base, &head, lenient).ok);

    let reverse = diff_profiles(&head, &base, strict);
    assert!(reverse.ok);
    assert!(reverse.regressions.is_empty());
    assert_eq!(reverse.improvements[0].name, "main");
    assert_eq!(reverse.improvements[0].change, FunctionChange::Improved);

    let other = profile(&program, "divide", &[HostValue::Int(4), HostValue::Int(2)]);
    let swapped = diff_profiles(&base, &other, ProfileThresholds::default());
    assert!(
        swapped
            .regressions
            .iter()
            .any(|d| d.name == "divide" && d.change == FunctionChange::Added)
    );
    assert!(
        swapped
            .improvements
            .iter()
            .any(|d| d.name == "fib" && d.change == FunctionChange::Removed)
    );

    let json = diff.to_json();
    assert!(json.starts_with("{\"ok\":false,"));
    assert!(json.contains("\"fuel_regressed\":true"));
    assert!(json.contains("\"max_fuel_regression_pct\":5.00"));
    assert_eq!(json, diff_profiles(&base, &head, strict).to_json());
}

#[test]
fn flamegraph_html_is_self_contained_and_interactive() {
    let program = compile(FIB);
    let report = profile(&program, "main", &[HostValue::Int(6)]);
    let html = render_flamegraph_html(&report);
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains("<title>Morrow profile: main</title>"));
    assert!(html.contains("<script id=\"profile-data\" type=\"application/json\">"));
    assert!(html.contains("\"n\":\"fib\""));
    assert!(html.contains("prefers-color-scheme:dark"));
    assert!(html.contains("id=\"search\""));
    assert!(html.contains("peak live"));
    assert!(!html.contains("src=\"http"), "no external scripts");
    assert!(!html.contains("href=\"http"), "no external stylesheets");
    assert_eq!(html, render_flamegraph_html(&report));
}
