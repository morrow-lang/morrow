//! Sandboxed runner for `test "..." { ... }` blocks compiled with `include_tests: true`.
//!
//! Each test runs on a fresh `Vm` under the given limits. Host calls never reach a real
//! host: an extern mocked by the test runs its mock on a second `Vm` (its fuel is charged to
//! the test), and any other extern fails with `HostError`.

use morrow_bytecode::Program;
use morrow_core::json::JsonWriter;
use morrow_core::{HostError, HostValue, Limits, RunStats, Trap};
use morrow_vm::{Host, HostCtx, HostReply, Outcome, Step, Vm};

/// How deeply mocks may call other mocked externs.
const MAX_MOCK_DEPTH: u32 = 16;

/// Result of one test case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestCaseResult {
    pub name: String,
    pub passed: bool,
    /// The trap that failed the test, if any.
    pub trap: Option<Trap>,
    pub stats: RunStats,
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
            w.push_char('}');
        }
        w.push_raw("]}");
        w.into_string()
    }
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

/// Run `func_idx` to completion, answering host calls from `mocks`.
fn drive(
    program: &Program,
    func_idx: u32,
    args: &[HostValue],
    limits: Limits,
    mocks: &[(u32, u32)],
    depth: u32,
) -> Result<Outcome, Trap> {
    let mut vm = Vm::new();
    vm.start(program, func_idx, args, limits)?;
    loop {
        match vm.resume(program, &mut DeferAll, u64::MAX)? {
            Step::Done(outcome) => return Ok(outcome),
            Step::Yielded => {}
            Step::HostCall(pending) => {
                let name = extern_name(program, pending.extern_idx);
                let mock = mocks
                    .iter()
                    .find(|(ext, _)| *ext == pending.extern_idx)
                    .map(|(_, mock)| *mock);
                let (reply, fuel) = match mock {
                    Some(_) if depth >= MAX_MOCK_DEPTH => (
                        Err(HostError::new(format!(
                            "mock for `{name}` nested deeper than {MAX_MOCK_DEPTH} calls"
                        ))),
                        0,
                    ),
                    Some(mock_idx) => {
                        match drive(
                            program,
                            mock_idx,
                            &pending.args,
                            limits,
                            mocks,
                            depth.saturating_add(1),
                        ) {
                            Ok(outcome) => (Ok(outcome.value), outcome.stats.fuel_used),
                            Err(trap) => {
                                // A failing assertion inside a mock fails the test as-is.
                                vm.cancel();
                                return Err(Trap {
                                    message: format!("in mock for `{name}`: {}", trap.message),
                                    ..trap
                                });
                            }
                        }
                    }
                    None => (
                        Err(HostError::new(format!(
                            "extern `{name}` is not mocked in this test"
                        ))),
                        0,
                    ),
                };
                vm.provide(program, reply, fuel)?;
            }
        }
    }
}

/// Program view in which test and mock functions may be started like exports.
fn runnable_view(program: &Program) -> Program {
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

/// Run every test in `program.tests`, in order, each on a fresh `Vm` under `limits`.
///
/// A test passes when its body returns without trapping. `program` must have been compiled
/// with `include_tests: true`; otherwise it has no tests and the report is empty.
pub fn run_tests(program: &Program, limits: Limits) -> TestReport {
    let view = runnable_view(program);
    let mut report = TestReport::default();
    for test in &view.tests {
        let result = drive(&view, test.func_idx, &[], limits, &test.mocks, 0);
        let case = match result {
            Ok(outcome) => TestCaseResult {
                name: test.name.clone(),
                passed: true,
                trap: None,
                stats: outcome.stats,
            },
            Err(trap) => TestCaseResult {
                name: test.name.clone(),
                passed: false,
                stats: trap.stats,
                trap: Some(trap),
            },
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
