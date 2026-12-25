//! Tests of `morrow::search_states` and the regression tests it generates.

#![cfg(feature = "compiler")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::Arc;

use morrow::{
    ActionSource, CompileOptions, HostValue, InputDomain, Limits, ParamDomain, Program, SourceSet,
    StateFailureKind, StateSearchError, StateSearchOptions, StateSearchReport, TrapKind,
    VerificationStatus, generate_state_test, run_tests, search_states,
};

const RELEASE_FLOW: &str = include_str!("../../../examples/release_flow.mr");

/// The example without the check that a retried version was approved.
fn buggy_release_flow() -> String {
    let buggy = RELEASE_FLOW.replace(
        "s.phase == Phase::Failed && s.approved == s.version",
        "s.phase == Phase::Failed",
    );
    assert_ne!(buggy, RELEASE_FLOW);
    buggy
}

#[track_caller]
fn compile(source: &str) -> Arc<Program> {
    let mut set = SourceSet::new();
    set.add("main", source).unwrap();
    let options = CompileOptions {
        include_tests: true,
        ..CompileOptions::default()
    };
    match morrow::compile_with_options(&set, "main", &options) {
        Ok(program) => program,
        Err(err) => panic!("{}", err.render(morrow::RenderOptions::plain())),
    }
}

fn with_rule(rule: &str) -> StateSearchOptions {
    StateSearchOptions {
        rule: Some(rule.to_owned()),
        ..StateSearchOptions::default()
    }
}

#[track_caller]
fn search(source: &str, options: &StateSearchOptions) -> StateSearchReport {
    search_states(&compile(source), options).unwrap()
}

#[track_caller]
fn search_err(source: &str, options: &StateSearchOptions) -> String {
    search_states(&compile(source), options)
        .unwrap_err()
        .to_string()
}

/// Names of the actions on the failing path.
fn path_names(report: &StateSearchReport) -> Vec<String> {
    report
        .failure
        .as_ref()
        .unwrap()
        .path
        .iter()
        .map(|step| match &step.action {
            HostValue::Variant { variant_name, .. } => variant_name.clone(),
            other => other.format_canonical(),
        })
        .collect()
}

#[test]
fn a_correct_machine_is_exhausted() {
    let report = search(RELEASE_FLOW, &with_rule("only_approved_goes_live"));
    assert_eq!(report.status, VerificationStatus::ExhaustiveWithinDomain);
    assert_eq!(
        (report.actions, report.states, report.transitions),
        (8, 40, 49)
    );
    assert_eq!(report.failure, None);
    assert_eq!(report.note, None);
}

#[test]
fn a_broken_rule_is_reached_by_a_shortest_path() {
    let report = search(&buggy_release_flow(), &with_rule("only_approved_goes_live"));
    assert_eq!(report.status, VerificationStatus::Counterexample);
    assert_eq!(
        path_names(&report),
        [
            "Request", "Approve", "Start", "Timeout", "Edit", "Retry", "Start", "Finish"
        ]
    );
    assert_eq!(report.complete_depth, 7);
    let failure = report.failure.as_ref().unwrap();
    assert_eq!(failure.kind, StateFailureKind::RuleBroken);
    assert!(failure.start.is_some());
    assert!(failure.path.iter().all(|step| step.state.is_some()));
    assert_eq!(
        search(&buggy_release_flow(), &with_rule("only_approved_goes_live")),
        report,
        "the search is deterministic"
    );
}

#[test]
fn a_saved_path_fails_until_the_bug_is_fixed() {
    let buggy = buggy_release_flow();
    let program = compile(&buggy);
    let report = search_states(&program, &with_rule("only_approved_goes_live")).unwrap();
    let test = generate_state_test(&program, &report, "").unwrap();
    assert_eq!(
        test.test_name,
        "only_approved_goes_live holds after 8 actions"
    );
    let run = |source: &str| {
        let program = compile(&format!("{source}\n{}", test.source));
        run_tests(&program, Limits::default())
    };
    assert_eq!(run(&buggy).failed, 1);
    assert!(run(RELEASE_FLOW).all_passed());
}

#[test]
fn a_trap_in_a_step_is_a_failure_with_its_action() {
    let source = "\
pub pure fn init() -> Int { 3 }
pub pure fn step(n: Int, down: Bool) -> Int {
    if down { let _ = 12 / (n - 1)
 n - 1 } else { n }
}
";
    // No rule: the search still reports traps.
    let program = compile(source);
    let report = search_states(&program, &StateSearchOptions::default()).unwrap();
    assert_eq!(report.status, VerificationStatus::Counterexample);
    assert_eq!(path_names(&report), ["true", "true", "true"]);
    let failure = report.failure.as_ref().unwrap();
    let StateFailureKind::Trapped { export, trap } = &failure.kind else {
        panic!("expected a trap, got {:?}", failure.kind);
    };
    assert_eq!(
        (export.as_str(), trap.kind),
        ("step", TrapKind::DivisionByZero)
    );
    assert_eq!(failure.path[1].state, Some(HostValue::Int(1)));
    assert_eq!(failure.path[2].state, None);

    let test = generate_state_test(&program, &report, "").unwrap();
    assert_eq!(
        test.source,
        "test \"step does not trap after 3 actions\" {\n    let s0 = init()\n    \
         let s1 = step(s0, true)\n    let s2 = step(s1, true)\n    let _ = step(s2, true)\n}\n"
    );
    let program = compile(&format!("{source}\n{}", test.source));
    assert_eq!(run_tests(&program, Limits::default()).failed, 1);
}

#[test]
fn the_start_state_is_checked_too() {
    let source = "\
pub pure fn init() -> Int { 0 }
pub pure fn bad_init() -> Int { [1][5] }
pub pure fn step(n: Int, up: Bool) -> Int { n }
pub pure fn positive(n: Int) -> Bool { n > 0 }
";
    let program = compile(source);
    let report = search_states(&program, &with_rule("positive")).unwrap();
    assert_eq!(report.failure.as_ref().unwrap().path, []);
    let test = generate_state_test(&program, &report, "t").unwrap();
    assert_eq!(
        test.source,
        "test \"t\" {\n    let s0 = init()\n    assert(positive(s0))\n}\n"
    );

    let options = StateSearchOptions {
        init: String::from("bad_init"),
        ..with_rule("positive")
    };
    let report = search_states(&program, &options).unwrap();
    let failure = report.failure.as_ref().unwrap();
    assert_eq!(failure.start, None);
    assert!(
        matches!(&failure.kind, StateFailureKind::Trapped { export, .. } if export == "bad_init")
    );
    let test = generate_state_test(&program, &report, "t").unwrap();
    assert_eq!(test.source, "test \"t\" {\n    let _ = bad_init()\n}\n");
}

#[test]
fn the_state_limit_is_inconclusive_and_reports_the_complete_depth() {
    // `n` after k steps is any of 0..=k, so depth k holds one new state.
    let source = "\
pub pure fn init() -> Int { 0 }
pub pure fn step(n: Int, up: Bool) -> Int { if up { n + 1 } else { n } }
pub pure fn small(n: Int) -> Bool { n < 5 }
";
    let limited = |max_states| StateSearchOptions {
        max_states,
        ..with_rule("small")
    };
    // Five states (0 to 4) are allowed; the sixth would break the rule.
    let report = search(source, &limited(5));
    assert_eq!(report.status, VerificationStatus::Inconclusive);
    assert_eq!((report.states, report.complete_depth), (5, 4));
    assert!(report.note.unwrap().contains("limit of 5 states"));
    assert_eq!(
        search(source, &limited(6)).status,
        VerificationStatus::Counterexample
    );
}

#[test]
fn a_limit_equal_to_the_number_of_states_still_completes() {
    let options = |max_states| StateSearchOptions {
        max_states,
        ..with_rule("only_approved_goes_live")
    };
    assert_eq!(
        search(RELEASE_FLOW, &options(40)).status,
        VerificationStatus::ExhaustiveWithinDomain
    );
    assert_eq!(
        search(RELEASE_FLOW, &options(39)).status,
        VerificationStatus::Inconclusive
    );
}

#[test]
fn actions_come_from_the_type_an_export_or_a_domain() {
    let source = "\
pub enum Size { Small, Large }
pub record Order { size: Size, gift: Bool }
pub enum Action { Clear, Add(Order), Tag(Option<Bool>), Flag(Result<Bool, Unit>) }
pub pure fn init() -> Int { 0 }
pub pure fn step(n: Int, a: Action) -> Int { n }
pub pure fn add(n: Int, by: Int) -> Int { (n + by) % 7 }
pub pure fn amounts() -> List<Int> { [2, 4] }
pub pure fn none() -> List<Int> { [] }
";
    // Clear, 2 * 2 orders, None + 2 tags, Ok * 2 + Err.
    let report = search(source, &StateSearchOptions::default());
    assert_eq!((report.actions, report.states), (11, 1));

    let add = |actions| StateSearchOptions {
        step: String::from("add"),
        actions,
        ..StateSearchOptions::default()
    };
    let report = search(source, &add(ActionSource::Export(String::from("amounts"))));
    assert_eq!((report.actions, report.states), (2, 7));
    let domain = InputDomain::new(vec![ParamDomain::IntRange { min: 0, max: 0 }]);
    let report = search(source, &add(ActionSource::Domain(domain)));
    assert_eq!((report.actions, report.states), (1, 1));

    let err = search_err(source, &add(ActionSource::EveryValue));
    assert!(
        err.contains("add a pure export `fn() -> List<Int>`"),
        "{err}"
    );
    let err = search_err(source, &add(ActionSource::Export(String::from("none"))));
    assert_eq!(err, "there are no actions to try");
    let huge = InputDomain::new(vec![ParamDomain::IntRange { min: 0, max: 5000 }]);
    let err = search_err(source, &add(ActionSource::Domain(huge)));
    assert!(err.contains("at most 1024 actions"), "{err}");
    let wrong = InputDomain::new(vec![ParamDomain::BoolBoth]);
    let err = search_err(source, &add(ActionSource::Domain(wrong)));
    assert!(err.contains("invalid action domain"), "{err}");
}

#[test]
fn exports_with_the_wrong_shape_are_refused() {
    let source = "\
extern fn now() -> Int
pub pure fn init() -> Int { 0 }
pub pure fn step(n: Int, a: Bool) -> Int { n }
pub pure fn text_step(n: Int, a: Bool) -> String { \"\" }
pub fn clock_step(n: Int, a: Bool) -> Int { now() }
pub pure fn not_a_rule(n: Int) -> Int { n }
";
    let step = |name: &str| StateSearchOptions {
        step: name.to_owned(),
        ..StateSearchOptions::default()
    };
    assert_eq!(
        search_err(source, &step("text_step")),
        "export `text_step` is `fn(Int, Bool) -> String`, but must be the step function \
         `fn(Int, Action) -> Int` or `fn(Int, Action) -> Option<Int>`"
    );
    assert_eq!(
        search_err(source, &step("missing")),
        "export `missing` not found in program"
    );
    let err = search_states(&compile(source), &step("clock_step")).unwrap_err();
    assert!(
        matches!(err, StateSearchError::ImpureExport { .. }),
        "{err}"
    );
    let err = search_err(source, &with_rule("not_a_rule"));
    assert!(err.contains("must be the rule `fn(Int) -> Bool`"), "{err}");
    let options = StateSearchOptions {
        init: String::from("not_a_rule"),
        ..StateSearchOptions::default()
    };
    let err = search_err(source, &options);
    assert!(err.contains("the start function `fn() -> State`"), "{err}");
}
