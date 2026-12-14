//! The package recipe example: Morrow tests, deterministic plans, selective invalidation,
//! and host-side validation.

#![cfg(feature = "strict-config")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

#[allow(dead_code)]
#[path = "../examples/recipes.rs"]
mod recipes;

use std::collections::BTreeMap;

use morrow::run_tests;
use recipes::{
    LIMITS, PlanError, Planner, Workspace, check_refs, compile_recipes, plan_diff, render_steps,
    topo_order, validate_plan,
};

fn linux() -> Workspace {
    Workspace::new("X86_64", "Linux")
}

fn planner(capacity: usize) -> Planner {
    Planner::new(compile_recipes(false).unwrap(), capacity).unwrap()
}

#[test]
fn morrow_tests_in_the_recipes_pass() {
    let program = compile_recipes(true).unwrap();
    let report = run_tests(&program, LIMITS);
    assert_eq!((report.passed, report.failed), (5, 0), "{report:?}");
}

#[test]
fn plans_are_deterministic_across_sessions_and_the_memo() {
    let mut cached = planner(64);
    let first = cached.resolve(&linux()).unwrap();
    assert_eq!(first.reused(), Vec::<&str>::new());
    assert_eq!(first.order, ["pcre2", "zlib", "openssl", "ripgrep", "curl"]);

    let again = cached.resolve(&linux()).unwrap();
    assert_eq!(again.evaluated(), Vec::<&str>::new());
    assert_eq!(again.digests(), first.digests());

    let fresh = planner(0).resolve(&linux()).unwrap();
    assert_eq!(fresh.digests(), first.digests());
    assert_eq!(fresh.reused(), Vec::<&str>::new());
}

#[test]
fn pinning_a_shared_dependency_replans_only_its_dependents() {
    let mut planner = planner(64);
    let before = planner.resolve(&linux()).unwrap();
    let after = planner
        .resolve(&linux().pin("zlib", "1.3.2", &"c".repeat(64)))
        .unwrap();

    assert_eq!(after.evaluated(), ["zlib", "openssl", "curl"]);
    assert_eq!(after.reused(), ["pcre2", "ripgrep"]);
    for name in ["pcre2", "ripgrep"] {
        assert_eq!(before.packages[name].digest, after.packages[name].digest);
    }
    for name in ["zlib", "openssl", "curl"] {
        assert_ne!(before.packages[name].digest, after.packages[name].digest);
    }

    let types = &planner.program().types;
    let diff = plan_diff(types, &before.packages["curl"], &after.packages["curl"]);
    assert_eq!(diff.len(), 3, "{diff:#?}");
    assert!(diff[1].starts_with("inputs[\"zlib\"].version replaced: \"1.3.1\" -> \"1.3.2\""));
    let curl = render_steps(types, "curl", &after).unwrap();
    assert!(curl[0].contains("-zlib-1.3.2/dev"), "{curl:?}");
}

#[test]
fn a_feature_switches_deps_flags_and_env_together() {
    let mut planner = planner(64);
    let with_ssl = planner.resolve(&linux()).unwrap();
    let without = planner
        .resolve(&linux().feature("curl", "ssl", false))
        .unwrap();
    assert_eq!(without.packages["curl"].deps, ["zlib"]);
    assert_eq!(without.evaluated(), ["curl"]);

    let types = &planner.program().types;
    let diff = plan_diff(types, &with_ssl.packages["curl"], &without.packages["curl"]);
    let paths: Vec<&str> = diff
        .iter()
        .map(|line| line.split(' ').next().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "features[0]",
            "inputs[\"openssl\"]",
            "env[\"SSL_CERT_FILE\"]",
            "steps[0].args[3]"
        ]
    );
}

#[test]
fn recipes_reject_invalid_requests() {
    let mut planner = planner(64);
    let unknown = planner
        .resolve(&linux().pin("typo", "1.2", "unknown"))
        .unwrap_err();
    assert!(unknown.to_string().contains("unknown package typo"));
    let err = planner
        .resolve(&Workspace::new("Aarch64", "Windows"))
        .unwrap_err();
    assert!(matches!(err, PlanError::Recipe(ref m) if m.ends_with("does not support windows")));
    let err = planner
        .resolve(&linux().feature("ripgrep", "simd", true))
        .unwrap_err();
    assert!(matches!(err, PlanError::Recipe(ref m) if m == "ripgrep has no feature `simd`"));
    let err = planner
        .resolve(&Workspace::new("Sparc", "Linux"))
        .unwrap_err();
    assert!(matches!(err, PlanError::Invalid(ref m) if m.contains("no variant `Sparc`")));
}

#[test]
fn the_host_checks_plans_against_the_lock() {
    let mut planner = planner(64);
    let old = planner.resolve(&linux()).unwrap();
    let new = planner
        .resolve(&linux().pin("zlib", "1.3.2", &"c".repeat(64)))
        .unwrap();
    let types = &planner.program().types;

    let curl = &old.packages["curl"];
    validate_plan(types, &curl.plan, "curl", &curl.deps, &old).unwrap();
    let stale = validate_plan(types, &curl.plan, "curl", &curl.deps, &new).unwrap_err();
    assert!(stale.to_string().contains("planned against a different"));
    let wrong_deps = validate_plan(types, &curl.plan, "curl", &["zlib".into()], &old).unwrap_err();
    assert!(
        wrong_deps
            .to_string()
            .contains("openssl, which is not locked")
    );

    // References outside the declared inputs or to missing outputs are rejected.
    let outputs = &curl.outputs;
    let undeclared = check_refs(types, &curl.plan, "curl", outputs, &["zlib".into()], &old);
    assert!(
        undeclared
            .unwrap_err()
            .to_string()
            .contains("openssl is not an input")
    );
    let ripgrep = &old.packages["ripgrep"];
    let mut no_dev = old.clone();
    no_dev.packages.get_mut("pcre2").unwrap().outputs = vec!["out".into()];
    let missing = check_refs(
        types,
        &ripgrep.plan,
        "ripgrep",
        &ripgrep.outputs,
        &ripgrep.deps,
        &no_dev,
    );
    assert!(missing.unwrap_err().to_string().contains("no `dev` output"));
}

#[test]
fn topo_order_rejects_cycles_and_unknown_packages() {
    let graph = |edges: &[(&str, &[&str])]| -> BTreeMap<String, Vec<String>> {
        edges
            .iter()
            .map(|(n, d)| ((*n).to_owned(), d.iter().map(|s| (*s).to_owned()).collect()))
            .collect()
    };
    let cycle = topo_order(&graph(&[("a", &["b"]), ("b", &["a"]), ("c", &[])]));
    assert!(cycle.unwrap_err().to_string().contains("cycle blocks a, b"));
    let unknown = topo_order(&graph(&[("a", &["z"])]));
    assert!(
        unknown
            .unwrap_err()
            .to_string()
            .contains("unknown package z")
    );
}
