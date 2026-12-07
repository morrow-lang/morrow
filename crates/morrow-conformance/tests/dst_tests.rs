//! Deterministic simulation testing workloads.
//!
//! Seed count defaults to 250 per workload; raise it for soak runs with
//! `MORROW_DST_SEEDS=5000` and shift the range with `MORROW_DST_SEED_START`.

use morrow_conformance::dst::{DstConfig, run_workload1, run_workload2};

fn report(failures: &[morrow_conformance::dst::DstFailure]) -> String {
    failures
        .iter()
        .take(5)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[test]
fn dst_workload1_differential_oracle_and_fault_injection() {
    let config = DstConfig::from_env();
    let stats = run_workload1(config);
    println!("seed range {}..+{}: {stats}", config.start, config.seeds);
    assert!(
        stats.failures.is_empty(),
        "{} workload1 failure(s); first ones:\n{}",
        stats.failures.len(),
        report(&stats.failures)
    );
    assert_eq!(stats.seeds, config.seeds);
    assert!(
        stats.oracle_agreed > 0 || config.seeds == 0,
        "oracle never compared"
    );
}

#[test]
fn dst_workload2_bytecode_mutation_fuzzer() {
    let config = DstConfig::from_env();
    let stats = run_workload2(config);
    println!("seed range {}..+{}: {stats}", config.start, config.seeds);
    assert!(
        stats.failures.is_empty(),
        "{} workload2 failure(s); first ones:\n{}",
        stats.failures.len(),
        report(&stats.failures)
    );
    assert_eq!(stats.iterations, config.seeds);
}
