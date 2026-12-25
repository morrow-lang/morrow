//! Sandboxed runner for `test "..." { ... }` blocks compiled with `include_tests: true`.
//!
//! Each test runs on a fresh `Vm` under the given limits. Host calls never reach a real
//! host: an extern mocked by the test runs its mock on a second `Vm` (its fuel is charged to
//! the test), and any other extern fails with `HostError`.
//!
//! A property test (`test "name"(x: Int) { ... }`) runs once per generated case, each on a
//! fresh `Vm`; see [`crate::fuzz`] for generation and shrinking.
//!
//! A test body that calls `assume(cond)` returns `false` when an assumption does not hold.
//! A property case that returns `false` is discarded, not failed; a property test whose
//! generated cases were all discarded, or a plain test that returns `false`, fails as
//! inconclusive because it checked nothing.

use std::collections::BTreeMap;

use morrow_bytecode::{Program, TestDesc};
use morrow_core::json::JsonWriter;
use morrow_core::{HostError, HostValue, Limits, RunStats, Trap, TrapKind, TypeRef};
use morrow_vm::{Host, HostCtx, HostReply, Outcome, PendingCall, Step, Vm};

use crate::config::value_to_typed_json;
use crate::fuzz::{CaseOutcome, FuzzOptions, FuzzReport, fuzz_property};
use crate::transcript::{Recorder, Transcript};

/// How deeply mocks may call other mocked externs.
const MAX_MOCK_DEPTH: u32 = 16;

/// Result of one test case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestCaseResult {
    pub name: String,
    pub passed: bool,
    /// The trap that failed the test, if any (for a property test: of the minimized case).
    pub trap: Option<Trap>,
    /// Plain tests: the run's counters. Property tests: the failing minimized case's, or
    /// the largest `fuel_used` and `mem_peak` over the passing cases.
    pub stats: RunStats,
    /// Sampling and shrinking results of a property test; `None` for a plain test.
    pub fuzz: Option<FuzzReport>,
}

/// Results of every test in a program, in declaration order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestReport {
    pub results: Vec<TestCaseResult>,
    pub passed: usize,
    pub failed: usize,
}

impl TestReport {
    /// Whether every test passed (also `true` when there are no tests).
    pub const fn all_passed(&self) -> bool {
        self.failed == 0
    }

    /// Canonical JSON report: `{"ok", "passed", "failed", "tests": [...]}`.
    ///
    /// Each test has `"fuzz": null`, or for a property test `{"seed", "cases_run",
    /// "discarded", "shrink_steps", "failure"}`, where `seed` is a decimal string and
    /// `failure` is `null` or `{"case_index", "original_args", "minimized_args"}` with the
    /// arguments as typed JSON arrays (see [`args_to_typed_json`]).
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":");
        w.push_bool(self.all_passed());
        w.push_raw(",\"passed\":");
        w.push_u64(u64::try_from(self.passed).unwrap_or(u64::MAX));
        w.push_raw(",\"failed\":");
        w.push_u64(u64::try_from(self.failed).unwrap_or(u64::MAX));
        w.push_raw(",\"tests\":[");
        for (i, result) in self.results.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"name\":");
            w.push_str(&result.name);
            w.push_raw(",\"passed\":");
            w.push_bool(result.passed);
            w.push_raw(",\"fuel_used\":");
            w.push_u64(result.stats.fuel_used);
            w.push_raw(",\"mem_peak\":");
            w.push_u64(result.stats.mem_peak);
            w.push_raw(",\"trap\":");
            match &result.trap {
                Some(trap) => w.push_raw(&trap.to_json()),
                None => w.push_null(),
            }
            w.push_raw(",\"fuzz\":");
            match &result.fuzz {
                Some(fuzz) => write_fuzz_json(&mut w, fuzz),
                None => w.push_null(),
            }
            w.push_char('}');
        }
        w.push_raw("]}");
        w.into_string()
    }
}

/// Typed JSON of `args` (one element per parameter, as `morrow run` and `json.decode` read
/// them); `null` where a value cannot be rendered.
pub fn args_to_typed_json(program: &Program, params: &[TypeRef], args: &[HostValue]) -> String {
    let mut w = JsonWriter::new();
    w.push_char('[');
    for (i, (ty, value)) in params.iter().zip(args).enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        match value_to_typed_json(program, ty, value) {
            Ok(json) => w.push_raw(&json),
            Err(_) => w.push_null(),
        }
    }
    w.push_char(']');
    w.into_string()
}

fn write_fuzz_json(w: &mut JsonWriter, fuzz: &FuzzReport) {
    w.push_raw("{\"seed\":");
    w.push_str(&fuzz.seed.to_string());
    w.push_raw(",\"cases_run\":");
    w.push_u64(fuzz.cases_run);
    w.push_raw(",\"discarded\":");
    w.push_u64(fuzz.discarded);
    w.push_raw(",\"shrink_steps\":");
    w.push_u64(fuzz.shrink_steps());
    w.push_raw(",\"failure\":");
    match &fuzz.failure {
        Some(failure) => {
            w.push_raw("{\"case_index\":");
            w.push_u64(failure.case_index);
            w.push_raw(",\"original_args\":");
            w.push_raw(&failure.original_json);
            w.push_raw(",\"minimized_args\":");
            w.push_raw(&failure.minimized_json);
            w.push_char('}');
        }
        None => w.push_null(),
    }
    w.push_char('}');
}

/// Host that defers every call so the runner can answer it from the test's mocks.
struct DeferAll;

impl Host for DeferAll {
    fn call(
        &mut self,
        _extern_idx: u32,
        _args: &[HostValue],
        _ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        Err(HostError::new("test runner defers every host call"))
    }

    fn call_step(
        &mut self,
        _extern_idx: u32,
        _args: &[HostValue],
        _ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        Ok(HostReply::Pending)
    }
}

fn extern_name(program: &Program, extern_idx: u32) -> &str {
    usize::try_from(extern_idx)
        .ok()
        .and_then(|idx| program.externs.get(idx))
        .map_or("<unknown>", |ext| ext.qualified_name.as_str())
}

/// Why a test run did not return.
enum RunError {
    /// `Vm::start` refused the run (e.g. arguments too large for the memory limit).
    Start(Trap),
    /// The run trapped (in the test body or in one of its mocks).
    Trap(Trap),
}

/// The mocks bound for one test execution and how often each mocked extern was called.
///
/// A mock declared with one parameter more than its extern takes the 0-based ordinal of
/// the call among this execution's calls to that extern (nested mock calls included).
struct MockState<'m> {
    mocks: &'m [(u32, u32)],
    calls: BTreeMap<u32, i64>,
}

impl<'m> MockState<'m> {
    const fn new(mocks: &'m [(u32, u32)]) -> Self {
        Self {
            mocks,
            calls: BTreeMap::new(),
        }
    }

    /// Ordinal of the next call to `extern_idx`, counting it.
    fn next_ordinal(&mut self, extern_idx: u32) -> i64 {
        let count = self.calls.entry(extern_idx).or_insert(0);
        let ordinal = *count;
        *count = count.saturating_add(1);
        ordinal
    }
}

/// Whether mock function `mock_idx` takes a trailing call ordinal after `extern_idx`'s
/// parameters.
fn takes_ordinal(program: &Program, extern_idx: u32, mock_idx: u32) -> bool {
    let ext_params = usize::try_from(extern_idx)
        .ok()
        .and_then(|i| program.externs.get(i))
        .map(|ext| ext.sig.params.len());
    let mock_params = usize::try_from(mock_idx)
        .ok()
        .and_then(|i| program.funcs.get(i))
        .map(|func| func.sig.params.len());
    matches!((ext_params, mock_params), (Some(e), Some(m)) if e.checked_add(1) == Some(m))
}

/// Answer a deferred host call from the test's mocks: the reply and the fuel to charge.
///
/// `Err` is a trap inside the mock, which fails the test as-is.
fn answer(
    program: &Program,
    pending: &PendingCall,
    limits: Limits,
    state: &mut MockState<'_>,
    depth: u32,
) -> Result<(Result<HostValue, HostError>, u64), Trap> {
    let name = extern_name(program, pending.extern_idx);
    let mock = state
        .mocks
        .iter()
        .find(|(ext, _)| *ext == pending.extern_idx)
        .map(|(_, mock)| *mock);
    match mock {
        Some(_) if depth >= MAX_MOCK_DEPTH => Ok((
            Err(HostError::new(format!(
                "mock for `{name}` nested deeper than {MAX_MOCK_DEPTH} calls"
            ))),
            0,
        )),
        Some(mock_idx) => {
            let ordinal = state.next_ordinal(pending.extern_idx);
            let mut args = pending.args.clone();
            if takes_ordinal(program, pending.extern_idx, mock_idx) {
                args.push(HostValue::Int(ordinal));
            }
            match drive(
                program,
                mock_idx,
                &args,
                limits,
                state,
                depth.saturating_add(1),
            ) {
                Ok(outcome) => Ok((Ok(outcome.value), outcome.stats.fuel_used)),
                Err(RunError::Start(trap) | RunError::Trap(trap)) => Err(Trap {
                    message: format!("in mock for `{name}`: {}", trap.message),
                    ..trap
                }),
            }
        }
        None => Ok((
            Err(HostError::new(format!(
                "extern `{name}` is not mocked in this test"
            ))),
            0,
        )),
    }
}

/// Run `func_idx` to completion as one fresh test execution, answering host calls from
/// `mocks` (call ordinals start at 0).
fn run_with_mocks(
    program: &Program,
    func_idx: u32,
    args: &[HostValue],
    limits: Limits,
    mocks: &[(u32, u32)],
) -> Result<Outcome, RunError> {
    drive(
        program,
        func_idx,
        args,
        limits,
        &mut MockState::new(mocks),
        0,
    )
}

/// Run `func_idx` to completion, answering host calls from the mocks in `state`.
fn drive(
    program: &Program,
    func_idx: u32,
    args: &[HostValue],
    limits: Limits,
    state: &mut MockState<'_>,
    depth: u32,
) -> Result<Outcome, RunError> {
    let mut vm = Vm::new();
    vm.start(program, func_idx, args, limits)
        .map_err(RunError::Start)?;
    loop {
        match vm
            .resume(program, &mut DeferAll, u64::MAX)
            .map_err(RunError::Trap)?
        {
            Step::Done(outcome) => return Ok(outcome),
            Step::Yielded => {}
            Step::HostCall(pending) => match answer(program, &pending, limits, state, depth) {
                Ok((reply, fuel)) => vm.provide(program, reply, fuel).map_err(RunError::Trap)?,
                Err(trap) => {
                    vm.cancel();
                    return Err(RunError::Trap(trap));
                }
            },
        }
    }
}

/// Record one run of `test` with `args` on the runnable `view` as a replayable transcript.
///
/// Mock replies are recorded as host replies with the mock's fuel as host fuel. A trap
/// inside a mock is recorded as a `HostError` reply carrying the mock's trap message, so
/// the transcript replays to a `HostError` trap at the call site.
pub fn record_test_case(
    view: &Program,
    test: &TestDesc,
    args: &[HostValue],
    limits: Limits,
) -> Option<Transcript> {
    let func = usize::try_from(test.func_idx)
        .ok()
        .and_then(|idx| view.funcs.get(idx))?;
    let mut recorder = Recorder::new(view, &func.name, args, limits).ok()?;
    let mut state = MockState::new(&test.mocks);
    let mut vm = Vm::new();
    if recorder.start(&mut vm).is_ok() {
        loop {
            match recorder.resume(&mut vm, &mut DeferAll, u64::MAX) {
                Ok(Step::Done(_)) | Err(_) => break,
                Ok(Step::Yielded) => {}
                Ok(Step::HostCall(pending)) => {
                    let (reply, fuel) = match answer(view, &pending, limits, &mut state, 0) {
                        Ok(answered) => answered,
                        Err(trap) => (Err(HostError::new(trap.message)), trap.stats.fuel_used),
                    };
                    if recorder.provide(&mut vm, reply, fuel).is_err() {
                        break;
                    }
                }
            }
        }
    }
    vm.cancel();
    recorder.finish()
}

/// Program view in which test and mock functions may be started like exports.
///
/// Transcripts of test runs (see [`record_test_case`]) are recorded against this view, so
/// `replay_transcript(&runnable_view(&program), &transcript)` reproduces them.
pub fn runnable_view(program: &Program) -> Program {
    let mut view = program.clone();
    let mut entry_points: Vec<u32> = Vec::new();
    for test in &program.tests {
        entry_points.push(test.func_idx);
        entry_points.extend(test.mocks.iter().map(|(_, mock)| *mock));
    }
    for idx in entry_points {
        if let Some(func) = usize::try_from(idx)
            .ok()
            .and_then(|i| view.funcs.get_mut(i))
        {
            func.is_export = true;
        }
    }
    view
}

/// Parameter types of `test` (empty for a plain test).
pub fn test_params<'p>(program: &'p Program, test: &TestDesc) -> &'p [TypeRef] {
    usize::try_from(test.func_idx)
        .ok()
        .and_then(|idx| program.funcs.get(idx))
        .map_or(&[], |func| func.sig.params.as_slice())
}

/// Run every test in `program.tests` with the default bounded sample for property tests
/// ([`FuzzOptions::sample`]).
///
/// A test passes when its body returns without trapping. `program` must have been compiled
/// with `include_tests: true`; otherwise it has no tests and the report is empty.
pub fn run_tests(program: &Program, limits: Limits) -> TestReport {
    run_tests_with(program, limits, &FuzzOptions::sample())
}

/// Run every test in `program.tests`, in order, each run on a fresh `Vm` under `limits`.
///
/// Plain tests run once. Property tests run `options.cases` generated cases; the first
/// failing case is shrunk and recorded as a replayable transcript.
pub fn run_tests_with(program: &Program, limits: Limits, options: &FuzzOptions) -> TestReport {
    run_selected_tests(program, limits, options, |_| true)
}

/// Like [`run_tests_with`], but only the tests `select` accepts.
///
/// Leaving tests out changes nothing about the others: a property test generates the same
/// cases, and transcripts still replay against [`runnable_view`] of the whole program.
pub fn run_selected_tests(
    program: &Program,
    limits: Limits,
    options: &FuzzOptions,
    select: impl Fn(&TestDesc) -> bool,
) -> TestReport {
    let view = runnable_view(program);
    let mut report = TestReport::default();
    for test in view.tests.iter().filter(|test| select(test)) {
        let params = test_params(&view, test);
        let case = if params.is_empty() {
            plain_case(&view, test, limits)
        } else {
            property_case(&view, test, params, limits, options)
        };
        if case.passed {
            report.passed = report.passed.saturating_add(1);
        } else {
            report.failed = report.failed.saturating_add(1);
        }
        report.results.push(case);
    }
    report
}

/// A test whose body calls `assume(...)` returns `false` when an assumption did not hold.
const fn assumption_failed(outcome: &Outcome) -> bool {
    matches!(outcome.value, HostValue::Bool(false))
}

/// The failure reported for a test that checked nothing because `assume(...)` discarded it.
const fn inconclusive(message: String, stats: RunStats) -> Trap {
    Trap {
        kind: TrapKind::AssertionFailed,
        message,
        frames: Vec::new(),
        omitted_frames: 0,
        stats,
    }
}

fn plain_case(view: &Program, test: &TestDesc, limits: Limits) -> TestCaseResult {
    match run_with_mocks(view, test.func_idx, &[], limits, &test.mocks) {
        Ok(outcome) if assumption_failed(&outcome) => TestCaseResult {
            name: test.name.clone(),
            passed: false,
            trap: Some(inconclusive(
                String::from(
                    "inconclusive: an assume(...) condition was false, so the test checked nothing",
                ),
                outcome.stats,
            )),
            stats: outcome.stats,
            fuzz: None,
        },
        Ok(outcome) => TestCaseResult {
            name: test.name.clone(),
            passed: true,
            trap: None,
            stats: outcome.stats,
            fuzz: None,
        },
        Err(RunError::Start(trap) | RunError::Trap(trap)) => TestCaseResult {
            name: test.name.clone(),
            passed: false,
            stats: trap.stats,
            trap: Some(trap),
            fuzz: None,
        },
    }
}

fn property_case(
    view: &Program,
    test: &TestDesc,
    params: &[TypeRef],
    limits: Limits,
    options: &FuzzOptions,
) -> TestCaseResult {
    let (mut fuzz, stats) =
        fuzz_property(
            &view.types,
            params,
            &test.name,
            options,
            |args| match run_with_mocks(view, test.func_idx, args, limits, &test.mocks) {
                Ok(outcome) if assumption_failed(&outcome) => CaseOutcome::Discarded,
                Ok(outcome) => CaseOutcome::Passed(outcome.stats),
                Err(RunError::Start(_)) => CaseOutcome::Discarded,
                Err(RunError::Trap(trap)) => CaseOutcome::Failed(trap),
            },
        );
    let mut trap = fuzz.failure.as_mut().map(|failure| {
        failure.original_json = args_to_typed_json(view, params, &failure.original_args);
        failure.minimized_json = args_to_typed_json(view, params, &failure.minimized_args);
        failure.transcript = record_test_case(view, test, &failure.minimized_args, limits);
        failure.trap.clone()
    });
    if trap.is_none() && fuzz.cases_run == 0 && fuzz.discarded > 0 {
        trap = Some(inconclusive(
            format!(
                "inconclusive: all {} generated cases were discarded by assume(...)",
                fuzz.discarded
            ),
            stats,
        ));
    }
    TestCaseResult {
        name: test.name.clone(),
        passed: trap.is_none(),
        trap,
        stats,
        fuzz: Some(fuzz),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

    use super::*;
    use crate::{CompileLimits, CompileOptions, SourceSet, compile_with_options};

    fn report(source: &str) -> TestReport {
        let mut sources = SourceSet::new();
        sources.add("app", source).unwrap();
        let options = CompileOptions {
            limits: CompileLimits::default(),
            include_tests: true,
        };
        let program = compile_with_options(&sources, "app", &options)
            .unwrap_or_else(|err| panic!("{:?}", err.diagnostics()));
        run_tests_with(&program, Limits::default(), &FuzzOptions::fuzz())
    }

    fn case<'r>(report: &'r TestReport, name: &str) -> &'r TestCaseResult {
        report.results.iter().find(|r| r.name == name).unwrap()
    }

    #[test]
    fn assume_discards_cases_and_shrinks_within_the_assumption() {
        let report = report(
            r#"
test "non-negative numbers stay small"(x: Int) {
    assume(x >= 0)
    assert(x < 1000)
}

test "assumed non-negative"(x: Int) {
    assume(x >= 0)
    assert(x >= 0)
}

test "abs is non-negative"(x: Int) {
    assume(x > -1000000 && x < 1000000)
    let a = if x < 0 { -x } else { x }
    assert(a >= 0)
}
"#,
        );
        let small = case(&report, "non-negative numbers stay small");
        assert!(!small.passed);
        let failure = small.fuzz.as_ref().unwrap().failure.as_ref().unwrap();
        // The counterexample satisfies the assumption, and shrinking keeps it there.
        assert_eq!(failure.minimized_json, "[1000]");

        let assumed = case(&report, "assumed non-negative");
        assert!(assumed.passed, "{assumed:?}");
        let fuzz = assumed.fuzz.as_ref().unwrap();
        assert!(fuzz.discarded > 0 && fuzz.cases_run > 0, "{fuzz:?}");

        let abs = case(&report, "abs is non-negative");
        assert!(abs.passed, "{abs:?}");
        assert!(abs.fuzz.as_ref().unwrap().cases_run > 0);
    }

    #[test]
    fn all_discarded_cases_are_inconclusive() {
        let report = report(
            r#"
test "impossible"(x: Int) {
    assume(x > 0 && x < 0)
    assert(false)
}

test "plain discard" {
    assume(false)
}
"#,
        );
        let impossible = case(&report, "impossible");
        assert!(!impossible.passed);
        let fuzz = impossible.fuzz.as_ref().unwrap();
        assert_eq!(fuzz.cases_run, 0);
        assert!(fuzz.failure.is_none());
        let trap = impossible.trap.as_ref().unwrap();
        assert_eq!(
            trap.message,
            format!(
                "inconclusive: all {} generated cases were discarded by assume(...)",
                fuzz.discarded
            )
        );

        let plain = case(&report, "plain discard");
        assert!(!plain.passed);
        assert!(
            plain
                .trap
                .as_ref()
                .unwrap()
                .message
                .contains("an assume(...) condition was false"),
            "{plain:?}"
        );
        assert_eq!(report.failed, 2);
    }
}
