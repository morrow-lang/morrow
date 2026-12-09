//! DST workload 4: freeze-to-bytes execution checkpoints (`MRCK` v1).
//!
//! Drives every program through `Vm::start` and `Vm::resume` with random slice sizes and,
//! at random suspension points (both `Step::Yielded` and `Step::HostCall`), freezes the run
//! with `Vm::snapshot`, thaws the bytes into a brand-new `Vm` with `Vm::restore`, and keeps
//! running there. The final value or trap (message, frames, and stats) must equal the
//! uninterrupted blocking call bit for bit.
//!
//! Every round trip also checks that the restored VM holds exactly the same live object
//! count and live logical bytes as the original, and that re-snapshotting it reproduces the
//! very same bytes (the encoding is canonical and restore loses nothing).

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use morrow::{
    FastPlan, HostValue, Limits, Outcome, PendingCall, Program, RestoredState, Step, Trap, Vm,
};

use crate::corpus::{self, Case, execute_detailed};
use crate::dst::{
    DST_LIMITS, DstConfig, DstFailure, Rng, compile_with_testhost, generate_program,
    slice_base_program,
};
use crate::testhost::{TesthostDispatch, deferred_reply};

/// Counters of workload 4.
#[derive(Debug, Default)]
pub struct Workload4Stats {
    pub seeds: u64,
    pub programs: u64,
    pub corpus_cases: u64,
    /// Round trips taken while the run had yielded.
    pub yielded_roundtrips: u64,
    /// Round trips taken while the run waited on a deferred host call.
    pub pending_roundtrips: u64,
    pub checkpoint_bytes: u64,
    pub failures: Vec<DstFailure>,
}

impl fmt::Display for Workload4Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} programs + {} corpus cases, {} yielded and {} pending checkpoint round trips \
             ({} bytes), {} failures",
            self.programs,
            self.corpus_cases,
            self.yielded_roundtrips,
            self.pending_roundtrips,
            self.checkpoint_bytes,
            self.failures.len()
        )
    }
}

/// Counters of one checkpointed run.
#[derive(Debug, Clone, Copy, Default)]
struct Counters {
    yielded: u64,
    pending: u64,
    bytes: u64,
}

/// Freeze `vm` and thaw it into a fresh VM, checking the round trip is exact.
fn roundtrip(
    vm: &mut Vm,
    program: &Program,
    pending: Option<&PendingCall>,
    limits: Limits,
    counters: &mut Counters,
) -> Result<Vm, String> {
    let bytes = vm
        .snapshot(program, pending)
        .map_err(|e| format!("snapshot failed: {e}"))?;
    let mut thawed = Vm::new();
    let state = thawed
        .restore(program, &bytes, limits)
        .map_err(|e| format!("restore of a genuine checkpoint failed: {e}"))?;
    let expected = pending.map_or(RestoredState::Yielded, |call| {
        RestoredState::HostCall(call.clone())
    });
    if state != expected {
        return Err(format!(
            "restored state {state:?} differs from {expected:?}"
        ));
    }
    if thawed.live_objects() != vm.live_objects() || thawed.live_bytes() != vm.live_bytes() {
        return Err(format!(
            "restored arena differs: objects {} vs {}, bytes {} vs {}",
            thawed.live_objects(),
            vm.live_objects(),
            thawed.live_bytes(),
            vm.live_bytes()
        ));
    }
    if thawed.stats() != vm.stats() {
        return Err(format!(
            "restored stats differ: {:?} vs {:?}",
            thawed.stats(),
            vm.stats()
        ));
    }
    let again = thawed
        .snapshot(program, pending)
        .map_err(|e| format!("re-snapshot failed: {e}"))?;
    if again != bytes {
        return Err(String::from("re-snapshot of the restored VM differs"));
    }
    if pending.is_some() {
        counters.pending = counters.pending.saturating_add(1);
    } else {
        counters.yielded = counters.yielded.saturating_add(1);
    }
    counters.bytes = counters
        .bytes
        .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    // The original run is abandoned; its arena must still drain completely.
    vm.cancel();
    if vm.live_objects() != 0 || vm.live_bytes() != 0 {
        return Err(String::from("cancelling the original run leaked memory"));
    }
    Ok(thawed)
}

/// Run `func(args)` stepwise with random slices and random checkpoint round trips.
#[allow(clippy::too_many_arguments)]
fn execute_checkpointed(
    program: &Program,
    func: &str,
    args: &[HostValue],
    limits: Limits,
    deferred: bool,
    planned: bool,
    rng: &mut Rng,
    counters: &mut Counters,
) -> Result<Result<Outcome, Trap>, String> {
    let (export_idx, _) = program
        .find_export(func)
        .ok_or_else(|| format!("export `{func}` not found"))?;
    let plan = FastPlan::compile(program);
    let mut host = TesthostDispatch::new(program, deferred);
    let mut vm = Vm::new();
    if let Err(trap) = vm.start(program, export_idx, args, limits) {
        return Ok(Err(trap));
    }
    // Checkpoint right after `start`, before any instruction ran, some of the time.
    if rng.chance(20) {
        vm = roundtrip(&mut vm, program, None, limits, counters)?;
    }
    let max_slices = limits.fuel.saturating_add(2);
    let mut slices = 0u64;
    let out = loop {
        slices = slices.saturating_add(1);
        if slices > max_slices {
            return Err(String::from("checkpointed run made no progress"));
        }
        let slice = if rng.chance(10) {
            u64::MAX
        } else {
            rng.below(48).saturating_add(1)
        };
        let step = if planned {
            vm.resume_planned(program, &plan, &mut host, slice)
        } else {
            vm.resume(program, &mut host, slice)
        };
        match step {
            Ok(Step::Done(outcome)) => break Ok(outcome),
            Ok(Step::Yielded) => {
                if rng.chance(35) {
                    vm = roundtrip(&mut vm, program, None, limits, counters)?;
                }
            }
            Ok(Step::HostCall(call)) => {
                if rng.chance(60) {
                    vm = roundtrip(&mut vm, program, Some(&call), limits, counters)?;
                }
                let name = host.extern_name(call.extern_idx).unwrap_or("");
                let (reply, host_fuel) = deferred_reply(name, &call.args);
                if let Err(trap) = vm.provide(program, reply, host_fuel) {
                    break Err(trap);
                }
            }
            Err(trap) => break Err(trap),
        }
    };
    if vm.live_objects() != 0 || vm.live_bytes() != 0 || vm.is_suspended() {
        return Err(String::from("arena not empty after the checkpointed run"));
    }
    Ok(out)
}

fn describe(raw: &Result<Outcome, Trap>) -> String {
    match raw {
        Ok(outcome) => format!("{outcome:?}"),
        Err(trap) => format!("{trap:?}"),
    }
}

/// Compare a checkpointed run of `func(args)` against the blocking reference, in each host
/// mode the program supports.
fn check_program(
    program: &std::sync::Arc<Program>,
    func: &str,
    args: &[HostValue],
    limits: Limits,
    uses_host: bool,
    rng: &mut Rng,
    counters: &mut Counters,
) -> Result<(), String> {
    let mut vm = Vm::new();
    let blocking = execute_detailed(program, func, args, limits, uses_host, &mut vm)?;
    let modes: &[bool] = if uses_host { &[false, true] } else { &[false] };
    for &deferred in modes {
        let planned = rng.chance(50);
        let stepped = execute_checkpointed(
            program, func, args, limits, deferred, planned, rng, counters,
        )?;
        if stepped != blocking {
            return Err(format!(
                "checkpointed run (deferred={deferred}, planned={planned}) differs from the \
                 blocking call:\n  checkpointed: {}\n  blocking:     {}",
                describe(&stepped),
                describe(&blocking)
            ));
        }
    }
    Ok(())
}

const fn merge(stats: &mut Workload4Stats, counters: Counters) {
    stats.yielded_roundtrips = stats.yielded_roundtrips.saturating_add(counters.yielded);
    stats.pending_roundtrips = stats.pending_roundtrips.saturating_add(counters.pending);
    stats.checkpoint_bytes = stats.checkpoint_bytes.saturating_add(counters.bytes);
}

/// Check one corpus run case with a checkpointed replay seeded by `seed`.
fn check_case(case: &Case, seed: u64, counters: &mut Counters) -> Result<bool, String> {
    let Some(call) = &case.call else {
        return Ok(false);
    };
    let sources = corpus::source_set(&case.source, &case.libs)?;
    let Ok(program) = morrow::compile(
        &sources,
        corpus::ROOT_MODULE,
        &morrow::CompileLimits::default(),
    ) else {
        return Ok(false);
    };
    let mut rng = Rng::new(seed ^ 0xC4EC_4901_7E57_0000);
    check_program(
        &program,
        &call.func,
        &call.args,
        case.limits,
        case.host,
        &mut rng,
        counters,
    )?;
    Ok(true)
}

/// Run workload 4: every corpus run case, then generated programs over the seed range.
pub fn run_workload4(config: DstConfig, corpus_root: Option<&Path>) -> Workload4Stats {
    let mut stats = Workload4Stats::default();
    if let Some(root) = corpus_root {
        let paths = match corpus::discover(root) {
            Ok(paths) => paths,
            Err(message) => {
                stats.failures.push(DstFailure {
                    workload: "workload4",
                    seed: 0,
                    message,
                    source: None,
                });
                Vec::new()
            }
        };
        for path in paths {
            let mut counters = Counters::default();
            let result = corpus::load_case(root, &path).and_then(|case| {
                check_case(&case, config.start, &mut counters).map(|ran| (case, ran))
            });
            match result {
                Ok((_, true)) => stats.corpus_cases = stats.corpus_cases.saturating_add(1),
                Ok((_, false)) => {}
                Err(message) => stats.failures.push(DstFailure {
                    workload: "workload4",
                    seed: config.start,
                    message: format!("corpus case {}: {message}", path.display()),
                    source: None,
                }),
            }
            merge(&mut stats, counters);
        }
    }
    for seed in config.start..config.start.saturating_add(config.seeds) {
        stats.seeds = stats.seeds.saturating_add(1);
        for src in [generate_program(seed), slice_base_program(seed)] {
            let mut counters = Counters::default();
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                let program = compile_with_testhost(&src)?;
                let mut rng = Rng::new(seed ^ 0xC4EC_0000_0000_0001);
                check_program(
                    &program,
                    "main",
                    &[],
                    DST_LIMITS,
                    true,
                    &mut rng,
                    &mut counters,
                )
            }));
            stats.programs = stats.programs.saturating_add(1);
            merge(&mut stats, counters);
            let message = match outcome {
                Ok(Ok(())) => continue,
                Ok(Err(message)) => message,
                Err(_) => String::from("panic while checking seed"),
            };
            stats.failures.push(DstFailure {
                workload: "workload4",
                seed,
                message,
                source: Some(src),
            });
        }
    }
    stats
}
