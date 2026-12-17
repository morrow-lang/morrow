//! Registry of the deterministic simulation workloads.
//!
//! The soak runner (`morrow-soak`) and the fast-loop tests (`tests/dst_tests.rs`) both go
//! through [`WORKLOADS`], so a workload registered here is run, merged, counted, reported,
//! and coverage-checked everywhere at once.
//!
//! Each workload exposes the same shape: a run function over a [`DstConfig`], a statistics
//! type with `merge`, `vm_runs`, `counters`, and `check_coverage`, and a one-line `Display`.
//! Workloads that follow that contract register with one [`contract_workload!`] line.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::checkpoint::{Workload4Stats, run_workload4};
use crate::dst::{
    DstConfig, DstFailure, Workload1Stats, Workload2Stats, Workload3Stats, run_workload1,
    run_workload2, run_workload3,
};

/// Coverage thresholds apply only from this many seeds on; smaller runs are replays.
pub const MIN_COVERAGE_SEEDS: u64 = 20;

/// Up to this many chunks per worker thread, so a slow chunk does not idle the others.
const CHUNKS_PER_THREAD: u64 = 8;

/// Chunks beyond one per thread hold at least this many seeds, because every chunk pays
/// the workload's setup (workload 2 compiles its eleven base programs, for example).
const MIN_CHUNK_SEEDS: u64 = 32;

/// How a workload's VM run count was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmRuns {
    /// Every VM execution was counted as it happened.
    Counted(u64),
    /// Derived from other counters because the workload does not count runs yet.
    Estimated(u64),
}

impl VmRuns {
    pub const fn total(self) -> u64 {
        match self {
            Self::Counted(n) | Self::Estimated(n) => n,
        }
    }

    pub const fn method(self) -> &'static str {
        match self {
            Self::Counted(_) => "counted",
            Self::Estimated(_) => "estimated",
        }
    }
}

/// Static description of a registered workload.
#[derive(Debug, Clone, Copy)]
pub struct WorkloadInfo {
    /// Number used by `--only` and `--weights` (`1` for `workload1`).
    pub number: u64,
    /// Name used in [`DstFailure::workload`] and as the soak JSON section key.
    pub id: &'static str,
    pub title: &'static str,
    /// Seeds per fast-loop test run (debug build, `mise run check`) when
    /// `MORROW_DST_SEEDS` is unset.
    pub fast_loop_seeds: u64,
    /// Default soak seeds as a percentage of the campaign's base seed count. Cheap,
    /// high-yield workloads get more than 100; expensive fixed-template ones get less.
    pub weight_percent: u64,
    /// Whether the run also replays the conformance corpus. The soak passes the corpus root
    /// to one shard only, so the fixed corpus runs once per campaign.
    pub uses_corpus: bool,
}

impl WorkloadInfo {
    /// Seed count for a campaign of `base` seeds at `weight_percent`, rounded up so a
    /// one-seed replay never rounds to zero.
    pub const fn weighted_seeds(base: u64, weight_percent: u64) -> u64 {
        base.saturating_mul(weight_percent).div_ceil(100)
    }
}

/// Result of a coverage check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Coverage {
    /// Fewer than [`MIN_COVERAGE_SEEDS`] seeds ran, so thresholds were not checked.
    Skipped,
    Met,
    Missed(String),
}

/// Type-erased, merged result of one workload over a seed range.
#[derive(Debug, Clone)]
pub struct WorkloadReport {
    pub info: WorkloadInfo,
    pub config: DstConfig,
    pub seeds: u64,
    /// Failures sorted by seed.
    pub failures: Vec<DstFailure>,
    pub vm_runs: VmRuns,
    /// Stable counters in report order.
    pub counters: Vec<(&'static str, u64)>,
    pub coverage: Coverage,
    /// The statistics' one-line `Display`.
    pub summary: String,
}

impl WorkloadReport {
    /// Command that replays `seed` of this workload alone.
    pub fn replay_command(&self, seed: u64) -> String {
        format!(
            "cargo run --release -p morrow-conformance --bin morrow-soak -- --only {n} --weights {n}=100 --start {seed} --seeds 1",
            n = self.info.number
        )
    }
}

/// A registered workload.
pub trait Workload: Sync {
    fn info(&self) -> &WorkloadInfo;

    /// Run `config` across `threads` worker threads and merge the shards. `corpus_root` is
    /// given to exactly one shard. Errors only when a worker thread itself panicked.
    fn run_sharded(
        &self,
        config: DstConfig,
        corpus_root: Option<&Path>,
        threads: usize,
    ) -> Result<WorkloadReport, String>;

    /// Run `config` on the calling thread.
    fn run(&self, config: DstConfig, corpus_root: Option<&Path>) -> Result<WorkloadReport, String> {
        self.run_sharded(config, corpus_root, 1)
    }

    /// Seed range for a fast-loop test: `MORROW_DST_SEEDS` and `MORROW_DST_SEED_START`
    /// override everything; otherwise this workload's `fast_loop_seeds` from seed 0.
    fn fast_loop_config(&self) -> DstConfig {
        config_from_env(self.info().fast_loop_seeds)
    }
}

/// Seed range from `MORROW_DST_SEED_START` / `MORROW_DST_SEEDS`, defaulting the seed count
/// to `default_seeds` when `MORROW_DST_SEEDS` is unset or unparsable.
pub fn config_from_env(default_seeds: u64) -> DstConfig {
    let env = DstConfig::from_env();
    let explicit = std::env::var("MORROW_DST_SEEDS").is_ok_and(|v| v.trim().parse::<u64>().is_ok());
    DstConfig {
        start: env.start,
        seeds: if explicit { env.seeds } else { default_seeds },
    }
}

/// A workload described by plain function pointers over its statistics type `S`.
pub struct Def<S> {
    pub info: WorkloadInfo,
    pub run: fn(DstConfig, Option<&Path>) -> S,
    pub merge: fn(&mut S, S),
    pub seeds: fn(&S) -> u64,
    pub failures: fn(&S) -> &[DstFailure],
    pub vm_runs: fn(&S) -> VmRuns,
    pub counters: fn(&S) -> Vec<(&'static str, u64)>,
    pub check_coverage: fn(&S) -> Result<(), String>,
}

/// One unit of work handed to a worker thread.
#[derive(Clone, Copy)]
struct Chunk {
    config: DstConfig,
    corpus: bool,
}

/// Split `config` into contiguous chunks, plus one seedless corpus chunk first when wanted.
fn chunks(config: DstConfig, threads: usize, corpus: bool) -> Vec<Chunk> {
    let mut out = Vec::new();
    if corpus {
        out.push(Chunk {
            config: DstConfig {
                start: config.start,
                seeds: 0,
            },
            corpus: true,
        });
    }
    if config.seeds == 0 {
        return out;
    }
    let threads = u64::try_from(threads).unwrap_or(1).max(1);
    let count = config
        .seeds
        .div_ceil(MIN_CHUNK_SEEDS)
        .clamp(threads, threads.saturating_mul(CHUNKS_PER_THREAD))
        .min(config.seeds);
    let base = config.seeds.checked_div(count).unwrap_or(0);
    let rem = config.seeds.checked_rem(count).unwrap_or(0);
    let mut cursor = config.start;
    for idx in 0..count {
        let len = base.saturating_add(u64::from(idx < rem));
        out.push(Chunk {
            config: DstConfig {
                start: cursor,
                seeds: len,
            },
            corpus: false,
        });
        cursor = cursor.saturating_add(len);
    }
    out
}

impl<S: Default + fmt::Display + Send> Def<S> {
    fn run_chunk(&self, chunk: Chunk, corpus_root: Option<&Path>) -> S {
        let root = if chunk.corpus { corpus_root } else { None };
        (self.run)(chunk.config, root)
    }

    fn report(&self, config: DstConfig, stats: &S) -> WorkloadReport {
        let seeds = (self.seeds)(stats);
        let mut failures = (self.failures)(stats).to_vec();
        failures.sort_by_key(|f| f.seed);
        let coverage = if seeds < MIN_COVERAGE_SEEDS {
            Coverage::Skipped
        } else {
            match (self.check_coverage)(stats) {
                Ok(()) => Coverage::Met,
                Err(message) => Coverage::Missed(message),
            }
        };
        WorkloadReport {
            info: self.info,
            config,
            seeds,
            failures,
            vm_runs: (self.vm_runs)(stats),
            counters: (self.counters)(stats),
            coverage,
            summary: stats.to_string(),
        }
    }
}

impl<S: Default + fmt::Display + Send> Workload for Def<S> {
    fn info(&self) -> &WorkloadInfo {
        &self.info
    }

    fn run_sharded(
        &self,
        config: DstConfig,
        corpus_root: Option<&Path>,
        threads: usize,
    ) -> Result<WorkloadReport, String> {
        let work = chunks(
            config,
            threads,
            self.info.uses_corpus && corpus_root.is_some(),
        );
        let workers = threads.clamp(1, work.len().max(1));
        if workers == 1 {
            let mut total = S::default();
            for chunk in &work {
                (self.merge)(&mut total, self.run_chunk(*chunk, corpus_root));
            }
            return Ok(self.report(config, &total));
        }
        let next = AtomicUsize::new(0);
        let shards: Result<Vec<S>, String> = thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let mut local = S::default();
                        while let Some(chunk) = work.get(next.fetch_add(1, Ordering::Relaxed)) {
                            (self.merge)(&mut local, self.run_chunk(*chunk, corpus_root));
                        }
                        local
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .map_err(|_| format!("{} worker thread panicked", self.info.id))
                })
                .collect()
        });
        let mut total = S::default();
        for shard in shards? {
            (self.merge)(&mut total, shard);
        }
        Ok(self.report(config, &total))
    }
}

/// Register a workload that follows the shared contract: `$run(DstConfig) -> $stats`, and
/// `$stats` has public `seeds` and `failures` fields plus `merge`, `vm_runs`, `counters`,
/// and `check_coverage` methods.
#[macro_export]
macro_rules! contract_workload {
    ($info:expr, $run:path, $stats:ty) => {
        &$crate::workload::Def::<$stats> {
            info: $info,
            run: |config, _| $run(config),
            merge: <$stats>::merge,
            seeds: |s| s.seeds,
            failures: |s| s.failures.as_slice(),
            vm_runs: |s| $crate::workload::VmRuns::Counted(s.vm_runs()),
            counters: <$stats>::counters,
            check_coverage: <$stats>::check_coverage,
        }
    };
}

/// Every workload, in report order.
pub static WORKLOADS: &[&dyn Workload] = &[
    &WORKLOAD1, &WORKLOAD2, &WORKLOAD3,
    &WORKLOAD4,
    // Workload 5: refinement and contract soundness.
    // contract_workload!(WorkloadInfo { number: 5, id: "workload5", title: "refinement and contract soundness", fast_loop_seeds: 250, weight_percent: 100, uses_corpus: false }, crate::refine::run_workload5, crate::refine::Workload5Stats),
    // Workload 6: structure-aware checkpoint mutation.
    // contract_workload!(WorkloadInfo { number: 6, id: "workload6", title: "checkpoint mutation fuzzer", fast_loop_seeds: 250, weight_percent: 100, uses_corpus: false }, crate::checkpoint_fuzz::run_workload6, crate::checkpoint_fuzz::Workload6Stats),
];

/// Find a workload by number (`3`), short name (`w3`), or id (`workload3`).
pub fn find(selector: &str) -> Option<&'static dyn Workload> {
    let s = selector.trim();
    let number = s
        .strip_prefix("workload")
        .or_else(|| s.strip_prefix('w'))
        .unwrap_or(s)
        .parse::<u64>()
        .ok()?;
    WORKLOADS
        .iter()
        .copied()
        .find(|w| w.info().number == number)
}

fn add_counts<K: Ord>(into: &mut BTreeMap<K, u64>, from: BTreeMap<K, u64>) {
    for (k, v) in from {
        let e = into.entry(k).or_insert(0);
        *e = e.saturating_add(v);
    }
}

fn check(conditions: &[(bool, &str)]) -> Result<(), String> {
    let missed: Vec<&str> = conditions
        .iter()
        .filter(|(ok, _)| !ok)
        .map(|(_, what)| *what)
        .collect();
    if missed.is_empty() {
        Ok(())
    } else {
        Err(missed.join("; "))
    }
}

// ---------------------------------------------------------------------------------------
// Workload 1: differential oracle, `FastPlan` parity, and fault injection
// ---------------------------------------------------------------------------------------

static WORKLOAD1: Def<Workload1Stats> = Def {
    info: WorkloadInfo {
        number: 1,
        id: "workload1",
        title: "oracle + FastPlan + faults",
        fast_loop_seeds: 10_000,
        weight_percent: 100,
        uses_corpus: false,
    },
    run: |config, _| run_workload1(config),
    merge: merge_w1,
    seeds: |s| s.seeds,
    failures: |s| s.failures.as_slice(),
    vm_runs: |s| VmRuns::Counted(s.vm_runs),
    counters: counters_w1,
    check_coverage: coverage_w1,
};

fn merge_w1(into: &mut Workload1Stats, from: Workload1Stats) {
    into.seeds = into.seeds.saturating_add(from.seeds);
    into.values = into.values.saturating_add(from.values);
    add_counts(&mut into.traps, from.traps);
    into.oracle_agreed = into.oracle_agreed.saturating_add(from.oracle_agreed);
    into.oracle_skipped = into.oracle_skipped.saturating_add(from.oracle_skipped);
    into.fault_injections = into.fault_injections.saturating_add(from.fault_injections);
    into.vm_runs = into.vm_runs.saturating_add(from.vm_runs);
    into.total_fuel = into.total_fuel.saturating_add(from.total_fuel);
    into.max_mem_peak = into.max_mem_peak.max(from.max_mem_peak);
    into.failures.extend(from.failures);
}

fn counters_w1(s: &Workload1Stats) -> Vec<(&'static str, u64)> {
    vec![
        ("values", s.values),
        ("oracle_agreed", s.oracle_agreed),
        ("oracle_skipped", s.oracle_skipped),
        ("fault_injections", s.fault_injections),
        ("total_fuel", s.total_fuel),
        ("max_mem_peak", s.max_mem_peak),
    ]
}

fn coverage_w1(s: &Workload1Stats) -> Result<(), String> {
    check(&[
        (
            s.oracle_agreed.saturating_mul(2) >= s.seeds,
            "the oracle compared fewer than half of the seeds",
        ),
        (s.fault_injections > 0, "no fault was injected"),
        (s.vm_runs > 0, "no VM run"),
    ])
}

// ---------------------------------------------------------------------------------------
// Workload 2: bytecode mutation fuzzer
// ---------------------------------------------------------------------------------------

static WORKLOAD2: Def<Workload2Stats> = Def {
    info: WorkloadInfo {
        number: 2,
        id: "workload2",
        title: "bytecode mutation fuzzer",
        fast_loop_seeds: 100_000,
        weight_percent: 1000,
        uses_corpus: false,
    },
    run: |config, _| run_workload2(config),
    merge: merge_w2,
    seeds: |s| s.iterations,
    failures: |s| s.failures.as_slice(),
    vm_runs: |s| VmRuns::Counted(s.exports_run),
    counters: counters_w2,
    check_coverage: coverage_w2,
};

fn merge_w2(into: &mut Workload2Stats, from: Workload2Stats) {
    into.iterations = into.iterations.saturating_add(from.iterations);
    into.decode_rejected = into.decode_rejected.saturating_add(from.decode_rejected);
    into.decoded = into.decoded.saturating_add(from.decoded);
    into.exports_run = into.exports_run.saturating_add(from.exports_run);
    into.values = into.values.saturating_add(from.values);
    add_counts(&mut into.traps, from.traps);
    add_counts(&mut into.mutations, from.mutations);
    into.failures.extend(from.failures);
}

fn counters_w2(s: &Workload2Stats) -> Vec<(&'static str, u64)> {
    vec![
        ("mutated_images", s.iterations),
        ("decode_rejected", s.decode_rejected),
        ("decoded", s.decoded),
        ("exports_run", s.exports_run),
        ("values", s.values),
    ]
}

fn coverage_w2(s: &Workload2Stats) -> Result<(), String> {
    check(&[
        (s.decode_rejected > 0, "no mutated image was rejected"),
        (s.decoded > 0, "no mutated image decoded"),
        (s.exports_run > 0, "no mutated export ran"),
        (s.mutations.len() >= 2, "fewer than two mutation kinds ran"),
    ])
}

// ---------------------------------------------------------------------------------------
// Workload 3: stepped slicing, cancellation, and planned/unplanned lockstep
// ---------------------------------------------------------------------------------------

static WORKLOAD3: Def<Workload3Stats> = Def {
    info: WorkloadInfo {
        number: 3,
        id: "workload3",
        title: "slicing + cancel + lockstep",
        fast_loop_seeds: 2_500,
        weight_percent: 25,
        uses_corpus: false,
    },
    run: |config, _| run_workload3(config),
    merge: merge_w3,
    seeds: |s| s.seeds,
    failures: |s| s.failures.as_slice(),
    vm_runs: vm_runs_w3,
    counters: counters_w3,
    check_coverage: coverage_w3,
};

fn merge_w3(into: &mut Workload3Stats, from: Workload3Stats) {
    into.seeds = into.seeds.saturating_add(from.seeds);
    into.programs = into.programs.saturating_add(from.programs);
    into.values = into.values.saturating_add(from.values);
    add_counts(&mut into.traps, from.traps);
    into.single_step_slices = into
        .single_step_slices
        .saturating_add(from.single_step_slices);
    into.random_slices = into.random_slices.saturating_add(from.random_slices);
    into.provided = into.provided.saturating_add(from.provided);
    into.cancelled_mid_run = into
        .cancelled_mid_run
        .saturating_add(from.cancelled_mid_run);
    into.cancelled_pending = into
        .cancelled_pending
        .saturating_add(from.cancelled_pending);
    into.finished_before_cancel = into
        .finished_before_cancel
        .saturating_add(from.finished_before_cancel);
    into.lockstep_runs = into.lockstep_runs.saturating_add(from.lockstep_runs);
    into.lockstep_slices = into.lockstep_slices.saturating_add(from.lockstep_slices);
    into.checkpoint_parity = into
        .checkpoint_parity
        .saturating_add(from.checkpoint_parity);
    into.restores = into.restores.saturating_add(from.restores);
    into.recorded_host_calls = into
        .recorded_host_calls
        .saturating_add(from.recorded_host_calls);
    into.boundary_traps = into.boundary_traps.saturating_add(from.boundary_traps);
    into.failures.extend(from.failures);
}

/// Workload 3 does not count VM runs. Per program it makes six (blocking, 1-fuel slices,
/// random slices, the cancelled run, the follow-up program, and the rerun), and every
/// lockstep run drives two VMs.
const fn vm_runs_w3(s: &Workload3Stats) -> VmRuns {
    VmRuns::Estimated(
        s.programs
            .saturating_mul(6)
            .saturating_add(s.lockstep_runs.saturating_mul(2)),
    )
}

fn counters_w3(s: &Workload3Stats) -> Vec<(&'static str, u64)> {
    vec![
        ("programs", s.programs),
        ("values", s.values),
        ("single_step_slices", s.single_step_slices),
        ("random_slices", s.random_slices),
        ("host_calls_provided", s.provided),
        ("cancelled_mid_run", s.cancelled_mid_run),
        ("cancelled_pending", s.cancelled_pending),
        ("finished_before_cancel", s.finished_before_cancel),
        ("lockstep_runs", s.lockstep_runs),
        ("lockstep_slices", s.lockstep_slices),
        ("checkpoint_parity", s.checkpoint_parity),
        ("restores", s.restores),
        ("recorded_host_calls", s.recorded_host_calls),
        ("boundary_traps", s.boundary_traps),
    ]
}

fn coverage_w3(s: &Workload3Stats) -> Result<(), String> {
    check(&[
        (
            s.programs == s.seeds.saturating_mul(3),
            "not every seed checked its three programs",
        ),
        (s.cancelled_mid_run > 0, "no run was cancelled mid-flight"),
        (s.provided > 0, "no host call was deferred"),
        (
            s.cancelled_pending > 0,
            "no run was cancelled while awaiting a host reply",
        ),
        (
            s.single_step_slices > s.random_slices,
            "single-instruction slicing did not split runs",
        ),
        (s.lockstep_runs > 0, "no planned/unplanned lockstep run"),
        (s.checkpoint_parity > 0, "no checkpoint parity comparison"),
        (s.restores > 0, "no lockstep run continued after a restore"),
        (
            s.recorded_host_calls > 0,
            "no host call sequence was compared",
        ),
        (
            s.boundary_traps > 0,
            "no lockstep run hit a fuel or memory boundary",
        ),
    ])
}

// ---------------------------------------------------------------------------------------
// Workload 4: checkpoint freeze and thaw
// ---------------------------------------------------------------------------------------

static WORKLOAD4: Def<Workload4Stats> = Def {
    info: WorkloadInfo {
        number: 4,
        id: "workload4",
        title: "checkpoint freeze + thaw",
        fast_loop_seeds: 5_000,
        weight_percent: 50,
        uses_corpus: true,
    },
    run: run_workload4,
    merge: merge_w4,
    seeds: |s| s.seeds,
    failures: |s| s.failures.as_slice(),
    vm_runs: vm_runs_w4,
    counters: counters_w4,
    check_coverage: coverage_w4,
};

fn merge_w4(into: &mut Workload4Stats, from: Workload4Stats) {
    into.seeds = into.seeds.saturating_add(from.seeds);
    into.programs = into.programs.saturating_add(from.programs);
    into.corpus_cases = into.corpus_cases.saturating_add(from.corpus_cases);
    into.yielded_roundtrips = into
        .yielded_roundtrips
        .saturating_add(from.yielded_roundtrips);
    into.pending_roundtrips = into
        .pending_roundtrips
        .saturating_add(from.pending_roundtrips);
    into.checkpoint_bytes = into.checkpoint_bytes.saturating_add(from.checkpoint_bytes);
    into.failures.extend(from.failures);
}

/// Workload 4 does not count VM runs. Each generated program runs blocking plus one
/// checkpointed run per host mode (two); corpus cases are counted at the one-mode minimum.
const fn vm_runs_w4(s: &Workload4Stats) -> VmRuns {
    VmRuns::Estimated(
        s.programs
            .saturating_mul(3)
            .saturating_add(s.corpus_cases.saturating_mul(2)),
    )
}

fn counters_w4(s: &Workload4Stats) -> Vec<(&'static str, u64)> {
    vec![
        ("programs", s.programs),
        ("corpus_cases", s.corpus_cases),
        ("yielded_roundtrips", s.yielded_roundtrips),
        ("pending_roundtrips", s.pending_roundtrips),
        ("checkpoint_bytes", s.checkpoint_bytes),
    ]
}

fn coverage_w4(s: &Workload4Stats) -> Result<(), String> {
    check(&[
        (s.corpus_cases > 30, "too few corpus cases ran"),
        (
            s.programs == s.seeds.saturating_mul(2),
            "not every seed checked its two programs",
        ),
        (s.yielded_roundtrips > 0, "no yielded run was checkpointed"),
        (
            s.pending_roundtrips > 0,
            "no run waiting on a host call was checkpointed",
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_cover_the_range_once() {
        let config = DstConfig {
            start: 7,
            seeds: 1003,
        };
        let parts = chunks(config, 5, true);
        assert!(parts[0].corpus);
        assert_eq!(parts[0].config.seeds, 0);
        assert!(parts[1..].iter().all(|c| !c.corpus));
        let mut cursor = 7;
        for c in &parts[1..] {
            assert_eq!(c.config.start, cursor);
            cursor += c.config.seeds;
        }
        assert_eq!(cursor, 7 + 1003);
        assert_eq!(chunks(DstConfig { start: 0, seeds: 3 }, 16, false).len(), 3);
        assert_eq!(
            chunks(
                DstConfig {
                    start: 0,
                    seeds: 250
                },
                16,
                false
            )
            .len(),
            16
        );
        assert_eq!(
            chunks(
                DstConfig {
                    start: 0,
                    seeds: 1 << 20
                },
                16,
                false
            )
            .len(),
            128
        );
        assert!(chunks(DstConfig { start: 0, seeds: 0 }, 4, false).is_empty());
    }

    #[test]
    fn weights_round_up() {
        assert_eq!(WorkloadInfo::weighted_seeds(1, 10), 1);
        assert_eq!(WorkloadInfo::weighted_seeds(20_000, 25), 5_000);
        assert_eq!(WorkloadInfo::weighted_seeds(1_000, 400), 4_000);
    }

    #[test]
    fn registry_is_ordered_and_findable() {
        for (idx, w) in WORKLOADS.iter().enumerate() {
            assert_eq!(w.info().number, u64::try_from(idx).unwrap() + 1);
            assert_eq!(w.info().id, format!("workload{}", idx + 1));
        }
        assert_eq!(find("3").unwrap().info().id, "workload3");
        assert_eq!(find("w2").unwrap().info().id, "workload2");
        assert_eq!(find("workload4").unwrap().info().id, "workload4");
        assert!(find("x").is_none());
    }

    /// A statistics type shaped like the workload contract, to prove the macro registers it.
    #[derive(Debug, Default)]
    struct ContractStats {
        seeds: u64,
        failures: Vec<DstFailure>,
        runs: u64,
    }

    impl fmt::Display for ContractStats {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "contract: seeds={} runs={}", self.seeds, self.runs)
        }
    }

    impl ContractStats {
        fn merge(&mut self, other: Self) {
            self.seeds = self.seeds.saturating_add(other.seeds);
            self.runs = self.runs.saturating_add(other.runs);
            self.failures.extend(other.failures);
        }
        const fn vm_runs(&self) -> u64 {
            self.runs
        }
        fn counters(&self) -> Vec<(&'static str, u64)> {
            vec![("runs", self.runs)]
        }
        fn check_coverage(&self) -> Result<(), String> {
            if self.runs > 0 {
                Ok(())
            } else {
                Err(String::from("no run"))
            }
        }
    }

    fn run_contract(config: DstConfig) -> ContractStats {
        ContractStats {
            seeds: config.seeds,
            failures: Vec::new(),
            runs: config.seeds.saturating_mul(2),
        }
    }

    static CONTRACT: &[&dyn Workload] = &[contract_workload!(
        WorkloadInfo {
            number: 9,
            id: "workload9",
            title: "contract",
            fast_loop_seeds: 1,
            weight_percent: 100,
            uses_corpus: false,
        },
        run_contract,
        ContractStats
    )];

    #[test]
    fn contract_workloads_register_with_the_macro() {
        let report = CONTRACT[0]
            .run_sharded(
                DstConfig {
                    start: 0,
                    seeds: 40,
                },
                None,
                3,
            )
            .unwrap();
        assert_eq!(report.seeds, 40);
        assert_eq!(report.vm_runs, VmRuns::Counted(80));
        assert_eq!(report.counters, [("runs", 80)]);
        assert_eq!(report.coverage, Coverage::Met);
    }

    #[test]
    fn sharded_run_matches_single_thread() {
        let config = DstConfig {
            start: 11,
            seeds: 10,
        };
        for w in WORKLOADS {
            let one = w.run(config, None).unwrap();
            let many = w.run_sharded(config, None, 4).unwrap();
            assert_eq!(one.counters, many.counters, "{}", w.info().id);
            assert_eq!(one.vm_runs, many.vm_runs, "{}", w.info().id);
            assert_eq!(one.seeds, config.seeds, "{}", w.info().id);
            assert_eq!(many.seeds, config.seeds, "{}", w.info().id);
        }
    }
}
