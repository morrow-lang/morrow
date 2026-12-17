//! DST workload 6: structure-aware mutation fuzzing of `MRCK` checkpoints and `MRSE`
//! envelopes.
//!
//! Seed count defaults to 250; raise it for soak runs with `MORROW_DST_SEEDS=2000` and shift
//! the range with `MORROW_DST_SEED_START`.

use morrow_conformance::checkpoint_fuzz::{KNOWN_ISSUES, run_workload6};
use morrow_conformance::dst::DstConfig;

#[test]
fn dst_workload6_checkpoint_and_envelope_mutation_fuzzer() {
    let config = DstConfig::from_env();
    let stats = run_workload6(config);
    println!("seed range {}..+{}: {stats}", config.start, config.seeds);
    println!(
        "per kind (total/framing/deep/restored): {}",
        stats.kind_table()
    );
    let report = stats
        .failures
        .iter()
        .take(5)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n\n");
    assert!(
        stats.failures.is_empty(),
        "{} workload6 failure(s); first ones:\n{report}",
        stats.failures.len()
    );
    assert_eq!(stats.seeds, config.seeds);
    if stats.known_issue_hits > 0 {
        println!(
            "{} failure(s) matched KNOWN_ISSUES: {:?}",
            stats.known_issue_hits,
            KNOWN_ISSUES.iter().map(|k| k.name).collect::<Vec<_>>()
        );
    }
    if config.seeds >= 20
        && let Err(missing) = stats.check_coverage()
    {
        panic!("workload6 coverage too low: {missing}");
    }
}
