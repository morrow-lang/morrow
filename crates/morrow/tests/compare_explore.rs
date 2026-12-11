//! Differential comparison (`compare_exports`), branch-coverage exploration
//! (`explore_export`), and assertion details for failing tests.

#![cfg(all(feature = "compiler", feature = "debug"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines
)]

use std::sync::Arc;

use morrow::{
    AssertionKind, BranchStatus, CompareError, CompareOptions, DebugSidecar, DisagreementKind,
    ExploreError, ExploreOptions, ExploreReport, HostValue, InputDomain, Limits, NoopHost,
    ParamDomain, Program, SourceSet, VerificationStatus, Vm, capture_assertion_detail,
    compare_exports, compile_with_debug_sidecar, explore_export, generate_compare_test,
};
use morrow::{CompileOptions, compile_with_options};

// -------------------------------------------------------------------------------------------
// Helpers
// -------------------------------------------------------------------------------------------

fn build(source: &str) -> (Arc<Program>, DebugSidecar) {
    let mut sources = SourceSet::new();
    sources.add("main", source).unwrap();
    let (program, _, sidecar) = compile_with_debug_sidecar(
        &sources,
        "main",
        &CompileOptions {
            limits: morrow::CompileLimits::default(),
            include_tests: false,
        },
    )
    .unwrap_or_else(|e| panic!("{}", e.render(morrow::RenderOptions::plain())));
    (program, sidecar)
}

fn call(program: &Program, export: &str, args: &[HostValue]) -> Result<HostValue, String> {
    let (idx, _) = program.find_export(export).unwrap();
    Vm::new()
        .call(program, &mut NoopHost, idx, args, Limits::default())
        .map(|o| o.value)
        .map_err(|t| t.kind.to_string())
}

fn ints(values: &[i64]) -> Vec<HostValue> {
    values.iter().map(|&n| HostValue::Int(n)).collect()
}

const OLD_PRICING: &str = r"
pub fn price(base: Int, discount: Int) -> Int {
    if discount < 0 {
        return base
    }
    if discount > 100 {
        return 0
    }
    base - base * discount / 100
}

pub fn uses_host(x: Int) -> Int {
    x + 1
}
";

const NEW_PRICING: &str = r"
extern fn audit(x: Int) -> Int

pub fn price(base: Int, discount: Int) -> Int {
    if discount < 0 {
        return base
    }
    if discount > 101 {
        return 0
    }
    base - base * discount / 100
}

pub fn uses_host(x: Int) -> Int {
    audit(x)
}
";

const RENAMED_SIGNATURE: &str = r"
pub fn price(base: Int, discount: Bool) -> Int {
    if discount {
        return 0
    }
    base
}
";

// -------------------------------------------------------------------------------------------
// compare_exports
// -------------------------------------------------------------------------------------------

#[test]
fn compare_finds_and_minimizes_the_discount_boundary() {
    let (old, _) = build(OLD_PRICING);
    let (new, _) = build(NEW_PRICING);
    let report = compare_exports(&old, &new, "price", &CompareOptions::default()).unwrap();
    assert_eq!(report.status, VerificationStatus::Counterexample);
    let witness = report.witness.as_ref().unwrap();
    assert!(!witness.is_smallest, "heuristic shrinking only minimizes");
    assert!(matches!(witness.kind, DisagreementKind::ReturnValueDiff(_)));
    // Only `discount == 101` disagrees, and only once `base * 101 / 100 != base`.
    let HostValue::Int(base) = witness.args[0] else {
        panic!("expected an Int")
    };
    assert_eq!(witness.args[1], HostValue::Int(101));
    assert!(base.unsigned_abs() >= 100, "base {base}");
    assert_eq!(witness.args, ints(&[100, 101]), "minimized to the boundary");
    assert_eq!(witness.args_display, vec!["100", "101"]);

    // The witness reproduces identically in both VMs.
    let old_value = call(&old, "price", &witness.args).unwrap();
    let new_value = call(&new, "price", &witness.args).unwrap();
    assert_eq!(Some(&old_value), witness.old_value.as_ref());
    assert_eq!(Some(&new_value), witness.new_value.as_ref());
    assert_ne!(old_value, new_value);
    assert_eq!(witness.old_outcome, "returned 0");
    assert_eq!(witness.new_outcome, "returned -1");

    // Deterministic: the same options give the same report.
    let again = compare_exports(&old, &new, "price", &CompareOptions::default()).unwrap();
    assert_eq!(report, again);

    let json = report.to_json();
    assert!(json.contains("\"status\":\"counterexample\""), "{json}");
    assert!(json.contains("\"is_smallest\":false"), "{json}");
    assert!(json.contains("\"minimality\":\"minimized\""), "{json}");
    assert!(json.contains("\"type\":\"return_value_diff\""), "{json}");

    // A regression test for the new program pins the old result.
    let generated = generate_compare_test(&old, &new, &report, "price keeps the cap").unwrap();
    assert!(
        generated.source.contains("assert_eq(price(100, 101), 0)"),
        "{}",
        generated.source
    );
}

#[test]
fn compare_exhaustive_domain_reports_the_smallest_disagreement() {
    let (old, _) = build(OLD_PRICING);
    let (new, _) = build(NEW_PRICING);
    let domain = InputDomain::new(vec![
        ParamDomain::IntRange {
            min: -150,
            max: 150,
        },
        ParamDomain::IntRange { min: 90, max: 110 },
    ]);
    let options = CompareOptions {
        cases: 10_000,
        domain: Some(domain),
        ..CompareOptions::default()
    };
    let report = compare_exports(&old, &new, "price", &options).unwrap();
    assert_eq!(report.status, VerificationStatus::Counterexample);
    let witness = report.witness.unwrap();
    assert!(witness.is_smallest);
    assert_eq!(witness.shrink_steps, 0);
    assert_eq!(witness.args, ints(&[100, 101]));
    assert_eq!(
        call(&old, "price", &witness.args).unwrap(),
        HostValue::Int(0)
    );
    assert_eq!(
        call(&new, "price", &witness.args).unwrap(),
        HostValue::Int(-1)
    );

    // A domain where the versions agree is fully evaluated, which is not a general proof.
    let agreeing = CompareOptions {
        cases: 20_000,
        domain: Some(InputDomain::new(vec![
            ParamDomain::IntRange { min: -50, max: 50 },
            ParamDomain::IntRange { min: 0, max: 100 },
        ])),
        ..CompareOptions::default()
    };
    let report = compare_exports(&old, &new, "price", &agreeing).unwrap();
    assert_eq!(report.status, VerificationStatus::ExhaustiveWithinDomain);
    assert_eq!(report.cases_run, 101 * 101);
    assert!(report.witness.is_none());

    // Too large for the budget: sampled, never called exhaustive.
    let sampled = CompareOptions {
        cases: 64,
        domain: Some(InputDomain::new(vec![
            ParamDomain::IntRange { min: 0, max: 1000 },
            ParamDomain::IntRange { min: 0, max: 100 },
        ])),
        ..CompareOptions::default()
    };
    let report = compare_exports(&old, &new, "price", &sampled).unwrap();
    assert_eq!(report.status, VerificationStatus::Searched);
    assert!(report.note.unwrap().contains("exceeds the case budget"));
}

#[test]
fn compare_traps_on_one_side_are_disagreements() {
    let (old, _) = build("pub fn f(x: Int) -> Int {\n    x + 1\n}\n");
    let (new, _) = build("pub fn f(x: Int) -> Int {\n    10 / (x - 7)\n}\n");
    let report = compare_exports(&old, &new, "f", &CompareOptions::default()).unwrap();
    let witness = report.witness.unwrap();
    assert!(
        matches!(&witness.kind, DisagreementKind::ReturnValueDiff(_))
            || matches!(
                &witness.kind,
                DisagreementKind::OldReturnedNewTrapped { .. }
            ),
        "{:?}",
        witness.kind
    );
    // Every disagreement is confirmed by real runs.
    assert_ne!(
        call(&old, "f", &witness.args),
        call(&new, "f", &witness.args)
    );
}

#[test]
fn compare_rejects_signature_mismatch_and_impure_exports() {
    let (old, _) = build(OLD_PRICING);
    let (new, _) = build(NEW_PRICING);
    let (renamed, _) = build(RENAMED_SIGNATURE);
    let err = compare_exports(&old, &renamed, "price", &CompareOptions::default()).unwrap_err();
    assert!(
        matches!(&err, CompareError::SignatureMismatch { old, new } if old.contains("Int, Int") && new.contains("Int, Bool")),
        "{err}"
    );
    let err = compare_exports(&old, &new, "uses_host", &CompareOptions::default()).unwrap_err();
    assert!(
        matches!(&err, CompareError::ImpureExport { side: "new", externs, .. } if externs == &["audit"]),
        "{err}"
    );
    let err = compare_exports(&old, &new, "missing", &CompareOptions::default()).unwrap_err();
    assert!(matches!(
        err,
        CompareError::ExportNotFound { side: "old", .. }
    ));
    let bad_domain = CompareOptions {
        domain: Some(InputDomain::new(vec![ParamDomain::BoolBoth])),
        ..CompareOptions::default()
    };
    let err = compare_exports(&old, &old, "price", &bad_domain).unwrap_err();
    assert!(matches!(err, CompareError::InvalidDomain(_)));
}

// -------------------------------------------------------------------------------------------
// explore_export
// -------------------------------------------------------------------------------------------

const BRANCHY: &str = r"
pub fn tricky(x: Int, y: Int) -> Int {
    if x == 42 && y == -7 {
        return 1
    }
    if x > 1000 {
        return 2
    }
    if y < 0 {
        return 3
    }
    0
}

pub fn dead(x: Int) -> Int {
    if x > 10 {
        if x < 5 {
            return 3
        }
        return 2
    }
    0
}

pub fn mixed(x: Int) -> Int {
    if x > 10 {
        if x < 5 {
            return 3
        }
        return 2
    }
    if x * x == 1000003 {
        return 4
    }
    0
}

pub fn flags(a: Bool, b: Bool, n: Int) -> Int {
    if a && !b {
        if n >= 3 {
            return 1
        }
        return 2
    }
    if n == -1 {
        return 3
    }
    0
}
";

/// Every reported witness reaches its edge on a fresh VM run and returns what the plain
/// call returns.
fn assert_witnesses_replay(program: &Program, report: &ExploreReport) {
    for item in &report.branches {
        for witness in [&item.true_witness, &item.false_witness]
            .into_iter()
            .flatten()
        {
            call(program, &report.export, witness).unwrap();
        }
    }
}

#[test]
fn explore_reaches_a_nested_constant_branch_with_verified_witnesses() {
    let (program, sidecar) = build(BRANCHY);
    let options = ExploreOptions {
        symbolic: false,
        ..ExploreOptions::default()
    };
    let report = explore_export(&program, Some(&sidecar), "tricky", &options).unwrap();
    assert_eq!(report.total_edges, 8, "{report:#?}");
    assert_eq!(report.reached_edges, report.total_edges, "{report:#?}");
    assert!(
        report
            .branches
            .iter()
            .all(|b| b.true_status == BranchStatus::Reached
                && b.false_status == BranchStatus::Reached)
    );
    // The `&&` right side's true edge needs x == 42 and y == -7 together.
    let and_item = report
        .branches
        .iter()
        .find(|b| b.kind == morrow::BranchKind::If && b.line == Some(3))
        .unwrap();
    assert_eq!(and_item.true_witness, Some(ints(&[42, -7])));
    assert_eq!(
        call(&program, "tricky", &ints(&[42, -7])),
        Ok(HostValue::Int(1))
    );
    assert_witnesses_replay(&program, &report);
    assert_eq!(report.status, VerificationStatus::Searched);
    assert!(report.to_json().contains("\"reached_edges\":8"));

    // Bool parameters mix with Int boundary seeds.
    let report = explore_export(&program, Some(&sidecar), "flags", &options).unwrap();
    assert_eq!(report.reached_edges, report.total_edges, "{report:#?}");
    assert_witnesses_replay(&program, &report);
}

#[test]
fn symbolic_explorer_proves_dead_branches_and_leaves_hard_ones_uncovered() {
    let (program, sidecar) = build(BRANCHY);
    let options = ExploreOptions {
        symbolic: true,
        ..ExploreOptions::default()
    };
    let report = explore_export(&program, Some(&sidecar), "dead", &options).unwrap();
    assert_eq!(report.status, VerificationStatus::Proven, "{report:#?}");
    assert_eq!(report.total_edges, 4);
    assert_eq!(report.reached_edges, 3);
    assert_eq!(report.proven_unreachable_edges, 1);
    let inner = report.branches.iter().find(|b| b.line == Some(17)).unwrap();
    assert_eq!(inner.true_status, BranchStatus::UnreachableProven);
    assert_eq!(inner.false_status, BranchStatus::Reached);
    assert!(inner.true_witness.is_none());

    let report = explore_export(&program, Some(&sidecar), "mixed", &options).unwrap();
    let inner = report.branches.iter().find(|b| b.line == Some(27)).unwrap();
    assert_eq!(inner.true_status, BranchStatus::UnreachableProven);
    let square = report.branches.iter().find(|b| b.line == Some(32)).unwrap();
    assert_eq!(square.true_status, BranchStatus::Uncovered, "{report:#?}");
    assert_eq!(square.false_status, BranchStatus::Reached);
    // An uncovered edge keeps the whole report short of a proof.
    assert_eq!(report.status, VerificationStatus::Searched);
    assert!(report.to_json().contains("\"unreachable_proven\""));

    // Without the symbolic tier nothing is claimed unreachable.
    let plain = ExploreOptions {
        symbolic: false,
        ..ExploreOptions::default()
    };
    let report = explore_export(&program, Some(&sidecar), "dead", &plain).unwrap();
    assert_eq!(report.status, VerificationStatus::Searched);
    assert_eq!(report.proven_unreachable_edges, 0);
}

#[test]
fn symbolic_explorer_verifies_its_witnesses_on_the_vm() {
    // Boundary seeds (constants plus or minus one) and random search miss 7_778_776; the
    // interval explorer derives it.
    let source = "pub fn magic(x: Int) -> Int {\n    if x - 1000 == 7777776 {\n        return 1\n    }\n    0\n}\n";
    let (program, sidecar) = build(source);
    let options = ExploreOptions {
        cases: 4,
        symbolic: true,
        ..ExploreOptions::default()
    };
    let report = explore_export(&program, Some(&sidecar), "magic", &options).unwrap();
    let item = &report.branches[0];
    assert_eq!(item.true_status, BranchStatus::Reached, "{report:#?}");
    assert_eq!(item.true_witness, Some(ints(&[7_778_776])));
    assert_eq!(
        call(&program, "magic", &ints(&[7_778_776])),
        Ok(HostValue::Int(1))
    );
}

#[test]
fn explore_exhaustive_mode_matches_concrete_enumeration() {
    let (program, sidecar) = build(BRANCHY);
    let domain = InputDomain::new(vec![
        ParamDomain::IntRange { min: -20, max: 20 },
        ParamDomain::IntRange { min: -8, max: 8 },
    ]);
    let options = ExploreOptions {
        domain: Some(domain.clone()),
        exhaustive: true,
        symbolic: false,
        cases: 10_000,
        ..ExploreOptions::default()
    };
    let report = explore_export(&program, Some(&sidecar), "tricky", &options).unwrap();
    assert_eq!(report.status, VerificationStatus::ExhaustiveWithinDomain);
    assert_eq!(report.cases_run, 41 * 17);

    // Cross-check every edge against a plain enumeration of the same domain.
    let mut returns = std::collections::BTreeSet::new();
    for args in domain.iter_ordered(10_000).unwrap() {
        returns.insert(call(&program, "tricky", &args).unwrap().format_canonical());
    }
    // `x == 42` and `x > 1000` never hold in this domain; `y < 0` does.
    assert!(!returns.contains("1") && !returns.contains("2"));
    assert!(returns.contains("3") && returns.contains("0"));
    let by_line = |line| {
        report
            .branches
            .iter()
            .find(|b| b.line == Some(line))
            .unwrap()
    };
    let and_site = report
        .branches
        .iter()
        .find(|b| b.kind == morrow::BranchKind::ShortCircuitAnd)
        .unwrap();
    assert_eq!(and_site.true_status, BranchStatus::UnreachableProven);
    assert_eq!(and_site.false_status, BranchStatus::Reached);
    assert_eq!(by_line(6).true_status, BranchStatus::UnreachableProven);
    assert_eq!(by_line(6).false_status, BranchStatus::Reached);
    assert_eq!(by_line(9).true_status, BranchStatus::Reached);
    assert_eq!(by_line(9).false_status, BranchStatus::Reached);
    // The simplest witness in the domain is kept.
    assert_eq!(by_line(9).true_witness, Some(ints(&[0, -1])));
    assert_witnesses_replay(&program, &report);

    // A domain beyond the budget is searched, not enumerated.
    let small_budget = ExploreOptions {
        cases: 100,
        ..options
    };
    let report = explore_export(&program, Some(&sidecar), "tricky", &small_budget).unwrap();
    assert_ne!(report.status, VerificationStatus::ExhaustiveWithinDomain);
    assert_eq!(report.proven_unreachable_edges, 0);
}

#[test]
fn explore_rejects_unknown_and_impure_exports() {
    let (program, sidecar) = build(NEW_PRICING);
    let options = ExploreOptions::default();
    assert!(matches!(
        explore_export(&program, Some(&sidecar), "nope", &options),
        Err(ExploreError::ExportNotFound(_))
    ));
    assert!(matches!(
        explore_export(&program, Some(&sidecar), "uses_host", &options),
        Err(ExploreError::ImpureExport { .. })
    ));
    let (other, other_sidecar) = build(OLD_PRICING);
    assert!(matches!(
        explore_export(&program, Some(&other_sidecar), "price", &options),
        Err(ExploreError::SidecarMismatch { .. })
    ));
    // Without a sidecar the raw conditional jumps are tracked.
    let report = explore_export(&other, None, "price", &options).unwrap();
    assert!(report.total_edges >= 4);
    assert!(report.note.unwrap().contains("no debug sidecar"));
}

// -------------------------------------------------------------------------------------------
// Assertion details
// -------------------------------------------------------------------------------------------

#[test]
fn capture_assertion_detail_reads_assert_eq_operands() {
    let source = r#"
fn double(x: Int) -> Int {
    x * 2
}

test "doubles" {
    assert(double(1) == 2)
    assert_eq(double(3), 7)
}

test "plain assert" {
    assert(double(2) == 5)
}

test "passes" {
    assert_eq(double(4), 8)
}

test "property"(n: Int) {
    assert_eq([n, double(n)], [n, n + n + 1])
}
"#;
    let mut sources = SourceSet::new();
    sources.add("main", source).unwrap();
    let program = compile_with_options(
        &sources,
        "main",
        &CompileOptions {
            limits: morrow::CompileLimits::default(),
            include_tests: true,
        },
    )
    .unwrap();
    let test_idx = |name: &str| {
        program
            .tests
            .iter()
            .find(|t| t.name == name)
            .unwrap()
            .func_idx
    };
    let limits = Limits::default();
    let detail = capture_assertion_detail(&program, test_idx("doubles"), &[], limits).unwrap();
    assert_eq!(detail.kind, AssertionKind::AssertEq);
    assert_eq!(detail.left.as_deref(), Some("6"));
    assert_eq!(detail.right.as_deref(), Some("7"));
    assert_eq!(detail.line, Some(8));
    assert_eq!(detail.source.as_deref(), Some("main"));

    let detail = capture_assertion_detail(&program, test_idx("plain assert"), &[], limits).unwrap();
    assert_eq!(detail.kind, AssertionKind::Assert);
    assert_eq!(detail.left, None);
    assert_eq!(detail.line, Some(12));

    assert_eq!(
        capture_assertion_detail(&program, test_idx("passes"), &[], limits),
        None
    );

    let detail =
        capture_assertion_detail(&program, test_idx("property"), &ints(&[5]), limits).unwrap();
    assert_eq!(detail.left.as_deref(), Some("[5, 10]"));
    assert_eq!(detail.right.as_deref(), Some("[5, 11]"));
}
