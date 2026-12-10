//! Stepped, instruction-by-instruction collection of a [`ProfileReport`] (needs the VM's
//! side-effect-free inspection API).

use std::collections::BTreeMap;

use morrow_bytecode::{DebugEntry, Program};
use morrow_core::{HostError, HostValue, Limits, Trap};
use morrow_vm::{Host, HostCtx, HostReply, Outcome, Step, Vm};

use super::{
    FunctionProfile, LineProfile, PROFILE_VERSION, ProfileError, ProfileMode, ProfileOptions,
    ProfileOutcome, ProfileReport, StackProfile, sort_functions,
};
use crate::schema::program_sha256;
use crate::transcript::{RecordedOutcome, ReplayError, Replayer, TRANSCRIPT_VERSION, Transcript};

fn outcome_of(result: &Result<Outcome, Trap>) -> ProfileOutcome {
    match result {
        Ok(outcome) => ProfileOutcome::Value(outcome.value.format_canonical()),
        Err(trap) => ProfileOutcome::Trap {
            kind: String::from(trap.kind.as_str()),
            message: trap.message.clone(),
        },
    }
}

// -------------------------------------------------------------------------------------------

/// No debug entry for a position.
const NO_ENTRY: u32 = u32::MAX;

/// `Program::debug_entries` sorted by `(func_idx, pc)` for `O(log n)` lookups.
struct LineIndex {
    entries: Vec<DebugEntry>,
}

impl LineIndex {
    fn new(program: &Program) -> Self {
        let mut entries = program.debug_entries.clone();
        // Stable: among equal keys the later table entry stays later and wins, exactly as
        // in `Program::lookup_debug`.
        entries.sort_by_key(|e| (e.func_idx, e.pc));
        Self { entries }
    }

    /// Latest entry of `func_idx` at or before `pc`.
    fn lookup(&self, func_idx: u32, pc: u32) -> u32 {
        let end = self
            .entries
            .partition_point(|e| (e.func_idx, e.pc) <= (func_idx, pc));
        let Some(idx) = end.checked_sub(1) else {
            return NO_ENTRY;
        };
        match self.entries.get(idx) {
            Some(e) if e.func_idx == func_idx => u32::try_from(idx).unwrap_or(NO_ENTRY),
            _ => NO_ENTRY,
        }
    }

    /// First entry of `func_idx`.
    fn first(&self, func_idx: u32) -> Option<&DebugEntry> {
        let idx = self.entries.partition_point(|e| e.func_idx < func_idx);
        self.entries.get(idx).filter(|e| e.func_idx == func_idx)
    }

    fn get(&self, entry: u32) -> Option<&DebugEntry> {
        usize::try_from(entry)
            .ok()
            .and_then(|i| self.entries.get(i))
    }
}

/// One call-tree node (one distinct call-stack path).
struct Node {
    func: u32,
    children: BTreeMap<u32, usize>,
    calls: u64,
    self_fuel: u64,
    alloc: u64,
    peak: u64,
}

/// One activation on the shadow stack.
struct Frame {
    func: u32,
    node: usize,
    entry_fuel: u64,
    entry_alloc: u64,
    max_live: u64,
}

#[derive(Default)]
struct FuncAcc {
    calls: u64,
    self_fuel: u64,
    inclusive_fuel: u64,
    alloc: u64,
    inclusive_alloc: u64,
    peak: u64,
    /// Activations currently on the stack (recursion depth).
    active: u32,
}

#[derive(Default)]
struct LineAcc {
    fuel: u64,
    alloc: u64,
    steps: u64,
}

/// Root sentinel of the call tree.
const ROOT: usize = 0;

struct Collector<'p> {
    program: &'p Program,
    lines: LineIndex,
    nodes: Vec<Node>,
    stack: Vec<Frame>,
    funcs: BTreeMap<u32, FuncAcc>,
    line_acc: BTreeMap<u32, LineAcc>,
    /// Fuel and live bytes after the last observed instruction.
    fuel: u64,
    live: u64,
    /// Running sum of positive live-byte deltas.
    total_alloc: u64,
    steps: u64,
}

impl<'p> Collector<'p> {
    fn new(program: &'p Program) -> Self {
        Self {
            program,
            lines: LineIndex::new(program),
            nodes: vec![Node {
                func: u32::MAX,
                children: BTreeMap::new(),
                calls: 0,
                self_fuel: 0,
                alloc: 0,
                peak: 0,
            }],
            stack: Vec::new(),
            funcs: BTreeMap::new(),
            line_acc: BTreeMap::new(),
            fuel: 0,
            live: 0,
            total_alloc: 0,
            steps: 0,
        }
    }

    fn enter(&mut self, func: u32) {
        let parent = self.stack.last().map_or(ROOT, |f| f.node);
        let existing = self
            .nodes
            .get(parent)
            .and_then(|n| n.children.get(&func))
            .copied();
        let node = existing.unwrap_or_else(|| {
            let idx = self.nodes.len();
            self.nodes.push(Node {
                func,
                children: BTreeMap::new(),
                calls: 0,
                self_fuel: 0,
                alloc: 0,
                peak: 0,
            });
            if let Some(p) = self.nodes.get_mut(parent) {
                p.children.insert(func, idx);
            }
            idx
        });
        if let Some(n) = self.nodes.get_mut(node) {
            n.calls = n.calls.saturating_add(1);
        }
        let acc = self.funcs.entry(func).or_default();
        acc.calls = acc.calls.saturating_add(1);
        acc.active = acc.active.saturating_add(1);
        self.stack.push(Frame {
            func,
            node,
            entry_fuel: self.fuel,
            entry_alloc: self.total_alloc,
            max_live: self.live,
        });
    }

    fn leave(&mut self) {
        let Some(frame) = self.stack.pop() else {
            return;
        };
        let acc = self.funcs.entry(frame.func).or_default();
        acc.active = acc.active.saturating_sub(1);
        if acc.active == 0 {
            acc.inclusive_fuel = acc
                .inclusive_fuel
                .saturating_add(self.fuel.saturating_sub(frame.entry_fuel));
            acc.inclusive_alloc = acc
                .inclusive_alloc
                .saturating_add(self.total_alloc.saturating_sub(frame.entry_alloc));
        }
        acc.peak = acc.peak.max(frame.max_live);
        if let Some(n) = self.nodes.get_mut(frame.node) {
            n.peak = n.peak.max(frame.max_live);
        }
        if let Some(parent) = self.stack.last_mut() {
            parent.max_live = parent.max_live.max(frame.max_live);
        }
    }

    /// Attribute the cost of one instruction (executed at `at` by the innermost frame).
    fn charge(&mut self, fuel_after: u64, live_after: u64, at: Option<(u32, u32)>) {
        let fuel = fuel_after.saturating_sub(self.fuel);
        let alloc = live_after.saturating_sub(self.live);
        if let Some(top) = self.stack.last_mut() {
            top.max_live = top.max_live.max(live_after);
            if let Some(n) = self.nodes.get_mut(top.node) {
                n.self_fuel = n.self_fuel.saturating_add(fuel);
                n.alloc = n.alloc.saturating_add(alloc);
            }
            let acc = self.funcs.entry(top.func).or_default();
            acc.self_fuel = acc.self_fuel.saturating_add(fuel);
            acc.alloc = acc.alloc.saturating_add(alloc);
        }
        if let Some((func, pc)) = at {
            let entry = self.lines.lookup(func, pc);
            if entry != NO_ENTRY {
                let acc = self.line_acc.entry(entry).or_default();
                acc.fuel = acc.fuel.saturating_add(fuel);
                acc.alloc = acc.alloc.saturating_add(alloc);
                acc.steps = acc.steps.saturating_add(1);
            }
        }
        self.total_alloc = self.total_alloc.saturating_add(alloc);
        self.fuel = self.fuel.max(fuel_after);
        self.live = live_after;
    }

    /// Bring the shadow stack in line with the VM's call stack.
    fn sync(&mut self, vm: &Vm) {
        let Some(pos) = vm.position() else {
            return;
        };
        let depth = usize::try_from(pos.depth).unwrap_or(usize::MAX);
        let current = self.stack.len();
        let top = self.stack.last().map(|f| f.func);
        if depth == current && top == Some(pos.func_idx) {
            return;
        }
        if depth == current.saturating_add(1) && current > 0 {
            self.enter(pos.func_idx);
            return;
        }
        if depth.saturating_add(1) == current {
            let below = current
                .checked_sub(2)
                .and_then(|i| self.stack.get(i))
                .map(|f| f.func);
            if below == Some(pos.func_idx) {
                self.leave();
                return;
            }
        }
        self.resync(vm);
    }

    /// Slow path: rebuild the stack difference from a full inspection.
    fn resync(&mut self, vm: &Vm) {
        let inspection = vm.inspect(self.program, 0);
        let funcs: Vec<u32> = inspection.frames.iter().rev().map(|f| f.func_idx).collect();
        let common = self
            .stack
            .iter()
            .zip(&funcs)
            .take_while(|(frame, func)| frame.func == **func)
            .count();
        while self.stack.len() > common {
            self.leave();
        }
        for func in funcs.into_iter().skip(common) {
            self.enter(func);
        }
    }

    fn finish(&mut self) {
        while !self.stack.is_empty() {
            self.leave();
        }
    }

    fn func_name(&self, func: u32) -> String {
        usize::try_from(func)
            .ok()
            .and_then(|i| self.program.funcs.get(i))
            .map_or_else(|| format!("<fn {func}>"), |f| f.name.clone())
    }

    fn source_name(&self, source_id: u32) -> String {
        usize::try_from(source_id)
            .ok()
            .and_then(|i| self.program.debug_sources.get(i))
            .cloned()
            .unwrap_or_else(|| String::from("?"))
    }

    fn functions(&self) -> Vec<FunctionProfile> {
        let mut out: Vec<FunctionProfile> = self
            .funcs
            .iter()
            .map(|(&func, acc)| {
                let first = self.lines.first(func);
                FunctionProfile {
                    name: self.func_name(func),
                    source: first.map(|e| self.source_name(e.source_id)),
                    line: first.map(|e| e.line),
                    calls: acc.calls,
                    self_fuel: acc.self_fuel,
                    inclusive_fuel: acc.inclusive_fuel,
                    alloc_bytes: acc.alloc,
                    inclusive_alloc_bytes: acc.inclusive_alloc,
                    peak_live_bytes: acc.peak,
                }
            })
            .collect();
        sort_functions(&mut out);
        out
    }

    fn line_profiles(&self) -> Vec<LineProfile> {
        let mut by_line: BTreeMap<(String, u32), LineAcc> = BTreeMap::new();
        for (&entry, acc) in &self.line_acc {
            let Some(e) = self.lines.get(entry) else {
                continue;
            };
            let slot = by_line
                .entry((self.source_name(e.source_id), e.line))
                .or_default();
            slot.fuel = slot.fuel.saturating_add(acc.fuel);
            slot.alloc = slot.alloc.saturating_add(acc.alloc);
            slot.steps = slot.steps.saturating_add(acc.steps);
        }
        let mut out: Vec<LineProfile> = by_line
            .into_iter()
            .map(|((source, line), acc)| LineProfile {
                source,
                line,
                fuel: acc.fuel,
                alloc_bytes: acc.alloc,
                steps: acc.steps,
            })
            .collect();
        out.sort_by(|a, b| {
            b.fuel
                .cmp(&a.fuel)
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| a.line.cmp(&b.line))
        });
        out
    }

    fn stacks(&self) -> Vec<StackProfile> {
        let mut out = Vec::new();
        let mut work: Vec<(usize, Vec<String>)> = vec![(ROOT, Vec::new())];
        while let Some((idx, path)) = work.pop() {
            let Some(node) = self.nodes.get(idx) else {
                continue;
            };
            for &child in node.children.values() {
                let Some(c) = self.nodes.get(child) else {
                    continue;
                };
                let mut child_path = path.clone();
                child_path.push(self.func_name(c.func));
                out.push(StackProfile {
                    path: child_path.clone(),
                    calls: c.calls,
                    self_fuel: c.self_fuel,
                    alloc_bytes: c.alloc,
                    peak_live_bytes: c.peak,
                });
                work.push((child, child_path));
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }
}

/// Host wrapper that counts calls and refuses deferred replies.
struct CountingHost<'h> {
    inner: &'h mut dyn Host,
    calls: u64,
}

impl Host for CountingHost<'_> {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        self.calls = self.calls.saturating_add(1);
        self.inner.call(extern_idx, args, ctx)
    }

    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        self.calls = self.calls.saturating_add(1);
        self.inner.call_step(extern_idx, args, ctx)
    }
}

fn extern_name(program: &Program, extern_idx: u32) -> String {
    usize::try_from(extern_idx)
        .ok()
        .and_then(|i| program.externs.get(i))
        .map_or_else(
            || format!("<extern {extern_idx}>"),
            |e| e.qualified_name.clone(),
        )
}

/// Execute one run instruction by instruction, collecting its profile.
fn drive<'p>(
    program: &'p Program,
    host: &mut dyn Host,
    export_idx: u32,
    args: &[HostValue],
    limits: Limits,
    options: ProfileOptions,
) -> Result<(Collector<'p>, Result<Outcome, Trap>), ProfileError> {
    let mut collector = Collector::new(program);
    let mut vm = Vm::new();
    if let Err(trap) = vm.start(program, export_idx, args, limits) {
        collector.fuel = trap.stats.fuel_used;
        return Ok((collector, Err(trap)));
    }
    collector.enter(export_idx);
    // Charging the root frame and importing the arguments belong to the export itself.
    collector.charge(vm.stats().fuel_used, vm.mem_live(), None);
    collector.sync(&vm);
    let result = loop {
        if collector.steps >= options.max_steps {
            vm.cancel();
            return Err(ProfileError::TooManySteps {
                max_steps: options.max_steps,
            });
        }
        let at = vm.position().map(|p| (p.func_idx, p.pc));
        let step = vm.resume(program, host, 1);
        collector.steps = collector.steps.saturating_add(1);
        match step {
            Ok(Step::Yielded) => {
                collector.charge(vm.stats().fuel_used, vm.mem_live(), at);
                collector.sync(&vm);
            }
            Ok(Step::Done(outcome)) => {
                let live = collector.live;
                collector.charge(outcome.stats.fuel_used, live, at);
                break Ok(outcome);
            }
            Ok(Step::HostCall(pending)) => {
                vm.cancel();
                return Err(ProfileError::DeferredHostCall {
                    extern_name: extern_name(program, pending.extern_idx),
                });
            }
            Err(trap) => {
                let live = collector.live;
                collector.charge(trap.stats.fuel_used, live, at);
                break Err(trap);
            }
        }
    };
    collector.finish();
    Ok((collector, result))
}

fn build_report(
    collector: &Collector<'_>,
    mode: ProfileMode,
    export: &str,
    args: &[HostValue],
    limits: Limits,
    host_calls: u64,
    result: &Result<Outcome, Trap>,
) -> ProfileReport {
    let stats = match result {
        Ok(outcome) => outcome.stats,
        Err(trap) => trap.stats,
    };
    ProfileReport {
        version: PROFILE_VERSION,
        mode,
        program_sha256: program_sha256(collector.program),
        export: export.to_owned(),
        args: args.iter().map(HostValue::format_canonical).collect(),
        limits,
        total_fuel: stats.fuel_used,
        mem_peak: stats.mem_peak,
        instructions: collector.steps,
        host_calls,
        outcome: outcome_of(result),
        functions: collector.functions(),
        lines: collector.line_profiles(),
        stacks: collector.stacks(),
    }
}

/// Profile a call of `export` with `args`, answering host calls from `host` (which must
/// reply synchronously).
pub fn profile_run(
    program: &Program,
    host: &mut dyn Host,
    export: &str,
    args: &[HostValue],
    limits: Limits,
    options: ProfileOptions,
) -> Result<ProfileReport, ProfileError> {
    let (export_idx, _) = program
        .find_export(export)
        .ok_or_else(|| ProfileError::ExportNotFound(export.to_owned()))?;
    let mut counting = CountingHost {
        inner: host,
        calls: 0,
    };
    let (collector, result) = drive(program, &mut counting, export_idx, args, limits, options)?;
    Ok(build_report(
        &collector,
        ProfileMode::Run,
        export,
        args,
        limits,
        counting.calls,
        &result,
    ))
}

/// Profile the run recorded in `transcript` offline, answering host calls from the recording.
///
/// Fails unless the run reproduces exactly (same host calls, outcome, and counters), so the
/// profile describes the production run itself.
pub fn profile_transcript(
    program: &Program,
    transcript: &Transcript,
    options: ProfileOptions,
) -> Result<ProfileReport, ProfileError> {
    if transcript.version != TRANSCRIPT_VERSION {
        return Err(ProfileError::Replay(ReplayError::UnsupportedVersion(
            transcript.version,
        )));
    }
    let actual = program_sha256(program);
    if actual != transcript.program_sha256 {
        return Err(ProfileError::Replay(ReplayError::ProgramMismatch {
            expected: transcript.program_sha256.clone(),
            actual,
        }));
    }
    let (export_idx, _) = program.find_export(&transcript.export).ok_or_else(|| {
        ProfileError::Replay(ReplayError::ExportNotFound(transcript.export.clone()))
    })?;
    let mut replayer = Replayer::new(program, &transcript.calls, 0);
    let (collector, result) = drive(
        program,
        &mut replayer,
        export_idx,
        &transcript.args,
        transcript.limits,
        options,
    )?;
    if let Some(divergence) = replayer.divergence.take() {
        return Err(ProfileError::Replay(divergence));
    }
    if replayer.next != transcript.calls.len() {
        return Err(ProfileError::Replay(ReplayError::MissingCalls {
            expected: transcript.calls.len(),
            replayed: replayer.next,
        }));
    }
    let (outcome, stats) = RecordedOutcome::from_result(&result);
    if outcome != transcript.outcome {
        return Err(ProfileError::Replay(ReplayError::OutcomeMismatch {
            expected: transcript.outcome.describe(),
            actual: outcome.describe(),
        }));
    }
    if stats != transcript.stats {
        return Err(ProfileError::Replay(ReplayError::StatsMismatch {
            expected: transcript.stats,
            actual: stats,
        }));
    }
    let calls = u64::try_from(replayer.next).unwrap_or(u64::MAX);
    Ok(build_report(
        &collector,
        ProfileMode::Replay,
        &transcript.export,
        &transcript.args,
        transcript.limits,
        calls,
        &result,
    ))
}
