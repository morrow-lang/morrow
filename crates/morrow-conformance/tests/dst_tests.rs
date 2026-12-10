//! Deterministic simulation testing workloads.
//!
//! Seed count defaults to 250 per workload; raise it for soak runs with
//! `MORROW_DST_SEEDS=5000` and shift the range with `MORROW_DST_SEED_START`.

use morrow_conformance::checkpoint::run_workload4;
use morrow_conformance::corpus::default_corpus_root;
use morrow_conformance::dst::{DstConfig, run_workload1, run_workload2, run_workload3};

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

#[test]
fn dst_workload3_stepped_slicing_and_cancellation() {
    let config = DstConfig::from_env();
    let stats = run_workload3(config);
    println!("seed range {}..+{}: {stats}", config.start, config.seeds);
    assert!(
        stats.failures.is_empty(),
        "{} workload3 failure(s); first ones:\n{}",
        stats.failures.len(),
        report(&stats.failures)
    );
    assert_eq!(stats.seeds, config.seeds);
    assert_eq!(stats.programs, config.seeds.saturating_mul(3));
    if config.seeds >= 20 {
        assert!(
            stats.cancelled_mid_run > 0,
            "no run was cancelled mid-flight"
        );
        assert!(stats.provided > 0, "no host call was deferred");
        assert!(
            stats.cancelled_pending > 0,
            "no run was cancelled while awaiting a host reply"
        );
        assert!(
            stats.single_step_slices > stats.random_slices,
            "single-instruction slicing did not split runs"
        );
        assert!(stats.lockstep_runs > 0, "no planned/unplanned lockstep run");
        assert!(
            stats.checkpoint_parity > 0,
            "no checkpoint parity comparison"
        );
        assert!(
            stats.restores > 0,
            "no lockstep run continued after a restore"
        );
        assert!(
            stats.recorded_host_calls > 0,
            "no host call sequence was compared"
        );
        assert!(
            stats.boundary_traps > 0,
            "no lockstep run hit a fuel or memory boundary"
        );
    }
}

#[test]
fn dst_workload4_checkpoint_freeze_and_thaw() {
    let config = DstConfig::from_env();
    let root = default_corpus_root();
    let stats = run_workload4(config, Some(&root));
    println!("seed range {}..+{}: {stats}", config.start, config.seeds);
    assert!(
        stats.failures.is_empty(),
        "{} workload4 failure(s); first ones:\n{}",
        stats.failures.len(),
        report(&stats.failures)
    );
    assert_eq!(stats.seeds, config.seeds);
    assert!(stats.corpus_cases > 30, "too few corpus cases ran");
    if config.seeds >= 20 {
        assert!(
            stats.yielded_roundtrips > 0,
            "no yielded run was checkpointed"
        );
        assert!(
            stats.pending_roundtrips > 0,
            "no run waiting on a host call was checkpointed"
        );
    }
}
