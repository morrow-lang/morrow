//! Property tests: `test "name"(x: T, ...) { ... }` blocks run on generated, shrunk inputs.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use morrow::fuzz::{DEFAULT_SAMPLE_CASES, DEFAULT_SEED};
use morrow::{
    CompileLimits, CompileOptions, FuzzOptions, HostValue, Limits, Program, SourceSet,
    TestCaseResult, TestReport, TrapKind, TypeRef, compile_with_options, decode, encode,
    replay_transcript, run_tests, run_tests_with, runnable_view,
};

fn compile(source: &str, include_tests: bool) -> Result<Arc<Program>, Vec<String>> {
    let mut sources = SourceSet::new();
    sources.add("app", source).unwrap();
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    compile_with_options(&sources, "app", &options).map_err(|err| {
        err.diagnostics()
            .iter()
            .map(|d| format!("{}: {}", d.code, d.message))
            .collect()
    })
}

fn build(source: &str) -> Arc<Program> {
    let program = compile(source, true).unwrap_or_else(|diags| panic!("{diags:?}"));
    // Parameterized tests need no bytecode format change: the image roundtrips unchanged.
    assert_eq!(
        encode(&decode(&encode(&program)).unwrap()),
        encode(&program)
    );
    program
}

fn fuzz(program: &Program) -> TestReport {
    run_tests_with(program, Limits::default(), &FuzzOptions::fuzz())
}

fn result<'r>(report: &'r TestReport, name: &str) -> &'r TestCaseResult {
    report
        .results
        .iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("no test `{name}`"))
}

/// Minimized arguments of a failing property, as typed JSON.
fn minimized(report: &TestReport, name: &str) -> String {
    let case = result(report, name);
    assert!(!case.passed, "`{name}` passed");
    let failure = case.fuzz.as_ref().unwrap().failure.as_ref().unwrap();
    failure.minimized_json.clone()
}

const PASSING: &str = r#"
fn rev(xs: List<Int>) -> List<Int> {
    let mut out: List<Int> = []
    for x in xs {
        out = [x].concat(out)
    }
    out
}

test "reverse is an involution"(xs: List<Int>) {
    assert_eq(rev(rev(xs)), xs)
    assert_eq(rev(xs), xs.reverse())
}

test "max commutes"(a: Int, b: Int) {
    assert_eq(a.max(b), b.max(a))
}

test "sort is idempotent"(xs: List<String>) {
    assert_eq(xs.sort().sort(), xs.sort())
}

test "maps stay sorted"(m: Map<String, Float>) {
    assert_eq(m.keys(), m.keys().sort())
}

test "plain test" {
    assert_eq(1 + 1, 2)
}
"#;

#[test]
fn passing_properties_run_every_case() {
    let program = build(PASSING);
    let report = fuzz(&program);
    assert!(report.all_passed(), "{}", report.to_json());
    for name in [
        "reverse is an involution",
        "max commutes",
        "sort is idempotent",
        "maps stay sorted",
    ] {
        let fuzz = result(&report, name).fuzz.as_ref().unwrap();
        assert_eq!(fuzz.cases_run, 256, "{name}");
        assert_eq!(fuzz.seed, DEFAULT_SEED);
        assert!(fuzz.failure.is_none());
    }
    let plain = result(&report, "plain test");
    assert!(plain.fuzz.is_none());

    // A plain `run_tests` runs a bounded deterministic sample.
    let sample = run_tests(&program, Limits::default());
    assert!(sample.all_passed());
    let fuzz = result(&sample, "max commutes").fuzz.as_ref().unwrap();
    assert_eq!(fuzz.cases_run, DEFAULT_SAMPLE_CASES);
    assert_eq!(run_tests(&program, Limits::default()), sample);
}

const FAILING: &str = r#"
record Point {
    x: Int,
    y: Int,
}

enum Shape {
    Dot,
    Circle(Int),
    Rect(Int, Int),
}

test "ints stay small"(n: Int) {
    assert(n < 1000)
}

test "negatives stay small"(n: Int) {
    assert(n > -50)
}

test "strings are short"(s: String) {
    assert(s.char_len() < 3)
}

test "lists have no big numbers"(xs: List<Int>) {
    for x in xs {
        assert(x <= 10)
    }
}

test "points are near the origin"(p: Point) {
    assert(p.x + p.y < 5)
}

test "shapes are dots"(s: Shape) {
    match s {
        Shape::Dot => {}
        _ => assert(false),
    }
}

test "options are none"(o: Option<Int>) {
    assert(o.is_none())
}

test "results are ok"(r: Result<String, Int>) {
    assert(r.is_ok())
}
"#;

#[test]
fn failing_properties_shrink_to_minimal_counterexamples() {
    let program = build(FAILING);
    let report = fuzz(&program);
    assert_eq!(report.failed, 8, "{}", report.to_json());
    assert_eq!(minimized(&report, "ints stay small"), "[1000]");
    assert_eq!(minimized(&report, "negatives stay small"), "[-50]");
    assert_eq!(minimized(&report, "strings are short"), r#"["aaa"]"#);
    assert_eq!(minimized(&report, "lists have no big numbers"), "[[11]]");
    assert_eq!(
        minimized(&report, "points are near the origin"),
        r#"[{"x":5,"y":0}]"#
    );
    assert_eq!(minimized(&report, "shapes are dots"), r#"[{"Circle":0}]"#);
    assert_eq!(minimized(&report, "options are none"), "[0]");
    assert_eq!(minimized(&report, "results are ok"), r#"[{"Err":0}]"#);
    for case in &report.results {
        let trap = case.trap.as_ref().unwrap();
        assert_eq!(trap.kind, TrapKind::AssertionFailed, "{}", case.name);
        let failure = case.fuzz.as_ref().unwrap().failure.as_ref().unwrap();
        assert_eq!(&failure.trap, trap);
        assert_eq!(case.stats, trap.stats);
    }
    let json = report.to_json();
    assert!(
        json.contains(r#""fuzz":{"seed":"1592590343","cases_run":"#),
        "{json}"
    );
    assert!(json.contains(r#""minimized_args":[1000]"#), "{json}");
}

#[test]
fn same_seed_reproduces_and_cases_are_independent_of_other_tests() {
    let program = build(FAILING);
    let options = FuzzOptions {
        seed: 42,
        ..FuzzOptions::fuzz()
    };
    let a = run_tests_with(&program, Limits::default(), &options);
    let b = run_tests_with(&program, Limits::default(), &options);
    assert_eq!(a, b);

    // Adding another test does not change the cases of the existing ones.
    let extended = format!("{FAILING}\ntest \"extra\"(b: Bool) {{\n    assert(b || !b)\n}}\n");
    let c = run_tests_with(&build(&extended), Limits::default(), &options);
    // (Transcripts differ only in the program digest.)
    let summary = |case: &TestCaseResult| {
        let fuzz = case.fuzz.as_ref().unwrap();
        let failure = fuzz.failure.as_ref().unwrap();
        (
            fuzz.cases_run,
            failure.case_index,
            failure.original_args.clone(),
            failure.minimized_args.clone(),
        )
    };
    for case in &a.results {
        assert_eq!(
            summary(case),
            summary(result(&c, &case.name)),
            "{}",
            case.name
        );
    }
}

#[test]
fn shrinking_keeps_the_failure_identity() {
    // Large inputs fail one assertion and small non-empty ones another; shrinking must not
    // switch from the first failure to the second.
    let source = r#"
test "two failures"(xs: List<Int>) {
    if xs.len() >= 4 {
        assert(false)
    }
    if xs.len() > 0 {
        assert_eq(xs.len(), 0)
    }
}
"#;
    let program = build(source);
    let report = fuzz(&program);
    let case = result(&report, "two failures");
    let failure = case.fuzz.as_ref().unwrap().failure.as_ref().unwrap();
    let original = failure.original_args[0].clone();
    let HostValue::List(original) = original else {
        panic!("expected a list");
    };
    let expected_len = if original.len() >= 4 { 4 } else { 1 };
    let HostValue::List(items) = &failure.minimized_args[0] else {
        panic!("expected a list");
    };
    assert_eq!(items.len(), expected_len);
    assert!(items.iter().all(|v| *v == HostValue::Int(0)));
}

#[test]
fn transcripts_replay_against_the_runnable_view() {
    let source = r#"
extern fn lookup(key: String) -> Int

fn total(keys: List<String>) -> Int {
    keys.fold(0, |acc, k| acc + lookup(k))
}

test "lookups stay small"(keys: List<String>) {
    mock lookup = |key| key.byte_len()
    assert(total(keys) < 4)
}
"#;
    let program = build(source);
    let report = fuzz(&program);
    let case = result(&report, "lookups stay small");
    let failure = case.fuzz.as_ref().unwrap().failure.as_ref().unwrap();
    // One 4-byte character is a shorter counterexample than four 1-byte ones.
    assert_eq!(failure.minimized_json, "[[\"\u{10000}\"]]");
    let transcript = failure.transcript.as_ref().unwrap();
    assert_eq!(transcript.export, "test lookups stay small");
    assert_eq!(transcript.args, failure.minimized_args);
    assert_eq!(transcript.calls.len(), 1);
    assert_eq!(transcript.calls[0].reply, Ok(HostValue::Int(4)));

    let view = runnable_view(&program);
    let replayed = replay_transcript(&view, transcript).unwrap();
    assert_eq!(
        replayed.outcome.unwrap_err().kind,
        TrapKind::AssertionFailed
    );
    // The saved runnable image replays it too, and its JSON roundtrips.
    let image = decode(&encode(&view)).unwrap();
    let parsed = morrow::Transcript::from_json(&transcript.to_json()).unwrap();
    assert!(replay_transcript(&image, &parsed).is_ok());
    // The production program cannot start a test function.
    assert!(replay_transcript(&program, transcript).is_err());
}

#[test]
fn oversized_inputs_are_discarded_not_failures() {
    let source = r#"
test "anything goes"(xs: List<String>) {
    assert(xs.len() >= 0)
}
"#;
    let program = build(source);
    let limits = Limits {
        memory_bytes: 256,
        ..Limits::default()
    };
    let report = run_tests_with(&program, limits, &FuzzOptions::fuzz());
    assert!(report.all_passed(), "{}", report.to_json());
    let fuzz = result(&report, "anything goes").fuzz.as_ref().unwrap();
    assert!(fuzz.discarded > 0);
    assert_eq!(fuzz.cases_run + fuzz.discarded, 256);
}

#[test]
fn out_of_fuel_failures_shrink_by_kind() {
    let source = r#"
test "loops are short"(n: Int) {
    let mut i = 0
    while i < n {
        i += 1
    }
}
"#;
    let program = build(source);
    let limits = Limits {
        fuel: 2_000,
        ..Limits::default()
    };
    let report = run_tests_with(&program, limits, &FuzzOptions::fuzz());
    let case = result(&report, "loops are short");
    assert_eq!(case.trap.as_ref().unwrap().kind, TrapKind::OutOfFuel);
    let failure = case.fuzz.as_ref().unwrap().failure.as_ref().unwrap();
    let HostValue::Int(n) = failure.minimized_args[0] else {
        panic!("expected an int");
    };
    // The smallest count that exhausts the fuel budget, give or take loop granularity.
    assert!((100..=1_000).contains(&n), "{n}");
}

#[test]
fn test_parameters_lower_into_the_test_signature() {
    let program = build(FAILING);
    let test = program
        .tests
        .iter()
        .find(|t| t.name == "lists have no big numbers")
        .unwrap();
    let func = &program.funcs[usize::try_from(test.func_idx).unwrap()];
    assert_eq!(func.sig.params, vec![TypeRef::List(Box::new(TypeRef::Int))]);
    assert!(!func.is_export);
    // Production builds contain no tests at all.
    let production = compile(FAILING, false).unwrap();
    assert_eq!(production.tests, Vec::new());
}

#[test]
fn invalid_test_parameters_are_diagnosed() {
    let unknown = compile("test \"t\"(x: Nope) {}\n", true).unwrap_err();
    assert!(
        unknown.iter().any(|d| d.starts_with("E0103")),
        "{unknown:?}"
    );

    let duplicate = compile("test \"t\"(x: Int, x: Int) {}\n", true).unwrap_err();
    assert!(
        duplicate
            .iter()
            .any(|d| d == "E0104: parameter `x` is declared more than once"),
        "{duplicate:?}"
    );

    let mismatch = compile("test \"t\"(x: Int) {\n    let s: String = x\n}\n", true).unwrap_err();
    assert!(
        mismatch.iter().any(|d| d.starts_with("E0200")),
        "{mismatch:?}"
    );

    // Mocks run on their own and only see the extern's arguments.
    let capture = compile(
        "extern fn now() -> Int\n\ntest \"t\"(x: Int) {\n    mock now = || x\n    assert_eq(now(), x)\n}\n",
        true,
    )
    .unwrap_err();
    assert!(
        capture.iter().any(|d| d.starts_with("E0103")),
        "{capture:?}"
    );
}
