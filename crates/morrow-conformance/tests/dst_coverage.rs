//! Coverage guards for DST workloads 1 and 2: generated programs mostly run to completion
//! while a separate hazard population keeps trap paths covered, and mutated images reach
//! validation and planned/unplanned execution.
//!
//! The fast-loop runs and their `check_coverage()` live in `dst_tests.rs`; these tests pin
//! the exact accounting on a small fixed seed range.

use morrow_conformance::dst::{
    DstConfig, DstFailure, HAZARD_EVERY, MUTANTS_PER_SEED, Workload1Stats, Workload2Stats,
    generate_program, is_hazard_seed, run_workload1, run_workload2,
};

/// Large enough for the coverage thresholds, small enough to stay cheap.
const FIXED: DstConfig = DstConfig {
    start: 0,
    seeds: 200,
};

fn report(failures: &[DstFailure]) -> String {
    failures
        .iter()
        .take(5)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[test]
fn dst_workload1_completes_most_programs_and_keeps_hazards() {
    let config = FIXED;
    let stats = run_workload1(config);
    println!("seed range {}..+{}: {stats}", config.start, config.seeds);
    assert!(
        stats.failures.is_empty(),
        "{} workload1 failure(s); first ones:\n{}",
        stats.failures.len(),
        report(&stats.failures)
    );
    assert_eq!(stats.seeds, config.seeds);
    assert!(stats.vm_runs() >= stats.seeds.saturating_mul(4));
    if config.seeds >= 20 {
        stats.check_coverage().unwrap();
    }
}

#[test]
fn dst_workload2_mutants_reach_validation_and_execution() {
    let config = FIXED;
    let stats = run_workload2(config);
    println!("seed range {}..+{}: {stats}", config.start, config.seeds);
    assert!(
        stats.failures.is_empty(),
        "{} workload2 failure(s); first ones:\n{}",
        stats.failures.len(),
        report(&stats.failures)
    );
    assert_eq!(stats.iterations, config.seeds);
    assert_eq!(stats.images, config.seeds.saturating_mul(MUTANTS_PER_SEED));
    assert_eq!(
        stats.decode_rejected + stats.decoded + stats.unchanged,
        stats.images
    );
    assert!(stats.executed <= stats.decoded);
    assert_eq!(stats.vm_runs(), stats.exports_run * 2);
    if config.seeds >= 20 {
        stats.check_coverage().unwrap();
    }
}

#[test]
fn hazard_programs_are_every_fifth_seed() {
    for seed in 0..40u64 {
        assert_eq!(is_hazard_seed(seed), seed % HAZARD_EVERY == 0);
        // Safe programs guard their reads with bound or key checks.
        let src = generate_program(seed);
        if !is_hazard_seed(seed) && src.contains("[0]") {
            assert!(
                src.contains(".len()"),
                "seed {seed} has no bound check:\n{src}"
            );
        }
    }
}

#[test]
fn sharded_stats_merge_to_the_single_run() {
    let whole = DstConfig {
        start: 0,
        seeds: 24,
    };
    let (a, b) = (
        DstConfig {
            start: 0,
            seeds: 10,
        },
        DstConfig {
            start: 10,
            seeds: 14,
        },
    );

    let single = run_workload1(whole);
    let mut merged = Workload1Stats::default();
    merged.merge(run_workload1(a));
    merged.merge(run_workload1(b));
    assert_eq!(merged.counters(), single.counters());
    assert_eq!(merged.traps, single.traps);

    let single = run_workload2(whole);
    let mut merged = Workload2Stats::default();
    merged.merge(run_workload2(a));
    merged.merge(run_workload2(b));
    assert_eq!(merged.counters(), single.counters());
    assert_eq!(merged.mutations, single.mutations);
}
