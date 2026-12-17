//! Deterministic simulation testing workloads, fast-loop tier.
//!
//! Every registered workload runs its own default seed count (`fast_loop_seeds` in
//! `src/workload.rs`) across the available cores. `MORROW_DST_SEEDS` and
//! `MORROW_DST_SEED_START` override the range for every workload, for soaks and replays:
//! `MORROW_DST_SEED_START=<seed> MORROW_DST_SEEDS=1 cargo nextest run -p morrow-conformance --test dst_tests`.

use std::thread;

use morrow_conformance::corpus::default_corpus_root;
use morrow_conformance::workload::{Coverage, find};

/// Run one registered workload over its fast-loop range; `Err` describes what went wrong.
fn run_fast_loop(selector: &str) -> Result<(), String> {
    let workload = find(selector).ok_or_else(|| format!("{selector} is not registered"))?;
    let config = workload.fast_loop_config();
    let threads = thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let root = default_corpus_root();
    let report = workload.run_sharded(config, Some(&root), threads)?;
    println!(
        "seed range {}..+{}: {} ({} VM runs, {})",
        config.start,
        config.seeds,
        report.summary,
        report.vm_runs.total(),
        report.vm_runs.method()
    );
    if !report.failures.is_empty() {
        let first = report
            .failures
            .iter()
            .take(5)
            .map(|f| format!("{f}\nreplay: {}", report.replay_command(f.seed)))
            .collect::<Vec<_>>()
            .join("\n\n");
        return Err(format!(
            "{} {} failure(s); first ones:\n{first}",
            report.failures.len(),
            report.info.id
        ));
    }
    if report.seeds != config.seeds {
        return Err(format!(
            "{} ran {} seeds, expected {}",
            report.info.id, report.seeds, config.seeds
        ));
    }
    if let Coverage::Missed(message) = &report.coverage {
        return Err(format!("{} coverage missed: {message}", report.info.id));
    }
    Ok(())
}

macro_rules! fast_loop_test {
    ($name:ident, $selector:literal) => {
        #[test]
        fn $name() {
            if let Err(message) = run_fast_loop($selector) {
                panic!("{message}");
            }
        }
    };
}

fast_loop_test!(
    dst_workload1_differential_oracle_and_fault_injection,
    "workload1"
);
fast_loop_test!(dst_workload2_bytecode_mutation_fuzzer, "workload2");
fast_loop_test!(dst_workload3_stepped_slicing_and_cancellation, "workload3");
fast_loop_test!(dst_workload4_checkpoint_freeze_and_thaw, "workload4");

// Workloads 5 and 6 keep their own test files (`dst_refine.rs`, `dst_checkpoint_fuzz.rs`);
// once registered in `src/workload.rs` they can move here as one line each:
// fast_loop_test!(dst_workload5_refinement_soundness, "workload5");
// fast_loop_test!(dst_workload6_checkpoint_mutation, "workload6");

/// The soak JSON keys of workloads 1 to 3 must stay stable for existing report consumers.
#[test]
fn soak_report_keys_stay_stable() {
    let legacy: [(&str, &[&str]); 3] = [
        (
            "workload1",
            &[
                "oracle_agreed",
                "oracle_skipped",
                "fault_injections",
                "total_fuel",
                "max_mem_peak",
            ],
        ),
        (
            "workload2",
            &[
                "mutated_images",
                "decode_rejected",
                "decoded",
                "exports_run",
            ],
        ),
        (
            "workload3",
            &[
                "programs",
                "single_step_slices",
                "random_slices",
                "host_calls_provided",
                "cancelled_mid_run",
                "cancelled_pending",
            ],
        ),
    ];
    let config = morrow_conformance::dst::DstConfig { start: 0, seeds: 2 };
    for (id, keys) in legacy {
        let report = find(id).unwrap().run(config, None).unwrap();
        for key in keys {
            assert!(
                report.counters.iter().any(|(k, _)| k == key),
                "{id} lost soak JSON key `{key}`"
            );
        }
    }
}
