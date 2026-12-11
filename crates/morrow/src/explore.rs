//! Branch-coverage exploration of one pure export.
//!
//! [`explore_export`] runs an export on many inputs, one instruction at a time, and records
//! which way every source branch went. Each branch edge gets a classification that never
//! overstates what is known:
//!
//! - [`BranchStatus::Reached`]: a real [`Vm`] run took the edge; the simplest such input is
//!   kept as its witness and reproduces it.
//! - [`BranchStatus::UnreachableProven`]: no input can take the edge. Claimed only after
//!   ordered exhaustive enumeration of an explicit finite [`InputDomain`] (unreachable
//!   *within that domain*), or after the bounded interval explorer (feature `symbolic`)
//!   followed every path to its end without an unsupported instruction or budget cut and
//!   found the edge's constraints infeasible over the declared domain.
//! - [`BranchStatus::Uncovered`]: neither of the above. This is not a claim of
//!   unreachability.
//!
//! The search has three tiers:
//!
//! 1. **Coverage-guided search**: boundary seeds (`0`, `1`, `-1`, and every integer constant
//!    of the program, plus or minus one, combined in graded order), then `SplitMix64` cases.
//!    Inputs that reach new edges join a corpus whose parameters are mutated toward the
//!    boundary values to unlock nested branches.
//! 2. **Bounded exhaustive enumeration** of a finite domain that fits the case budget.
//! 3. **Bounded symbolic interval exploration** over `Int` and `Bool` parameters. Inputs it
//!    derives for uncovered edges are only reported after a real VM run reaches the edge.
//!
//! Coverage is observed from outside the VM through `Vm::resume(.., 1)` and
//! `Vm::position()`; the interpreter loop is unchanged. Everything is deterministic: no OS
//! randomness, clock, or I/O.

#[cfg(feature = "symbolic")]
mod symbolic;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use morrow_bytecode::opcode::Op;
use morrow_bytecode::{BranchKind, DebugSidecar, Program, stack_heights};
use morrow_core::json::JsonWriter;
use morrow_core::{HostValue, Limits, Trap, TrapKind, TypeRef};
use morrow_vm::{Step, Vm};

pub use crate::compare::{InputDomain, ParamDomain, VerificationStatus};
use crate::compare::{
    boundary_seeds, const_ints, input_cost, reached_externs, write_opt_str as json_opt_str,
    write_strings as json_strings, write_values as json_values,
};
use crate::fuzz::{
    DeferHost, SplitMix64, boundary_ints, boundary_values, case_seed, generate_case,
    generate_from_tape, op_at,
};
use crate::testgen::display_value;

/// Node budget for reading one branch condition off the operand stack.
const CONDITION_INSPECT_NODES: usize = 64;
/// Most boundary integers tried per parameter while mutating corpus inputs.
const MAX_MUTATION_INTS: usize = 48;
/// Tape mutations queued per corpus input of a non-scalar signature.
const TAPE_MUTATIONS: u64 = 16;

// -------------------------------------------------------------------------------------------
// Public types
// -------------------------------------------------------------------------------------------

/// What is known about one direction of a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchStatus {
    /// A real VM run took this edge.
    Reached,
    /// No input in the declared domain can take this edge (exhaustive enumeration or a
    /// sound interval proof).
    UnreachableProven,
    /// Not reached and not proven unreachable.
    Uncovered,
}

impl BranchStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reached => "reached",
            Self::UnreachableProven => "unreachable_proven",
            Self::Uncovered => "uncovered",
        }
    }
}

/// Coverage of one source branch: its `true` edge (condition held) and `false` edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchCoverageItem {
    pub func_idx: u32,
    /// The conditional jump instruction.
    pub pc: u32,
    pub kind: BranchKind,
    pub source: Option<String>,
    pub line: Option<u32>,
    pub col: Option<u32>,
    pub true_reached: bool,
    pub false_reached: bool,
    /// Simplest input seen taking the `true` edge.
    pub true_witness: Option<Vec<HostValue>>,
    /// Simplest input seen taking the `false` edge.
    pub false_witness: Option<Vec<HostValue>>,
    pub true_status: BranchStatus,
    pub false_status: BranchStatus,
}

/// An input that made the export trap during exploration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExploreTrapWitness {
    pub args: Vec<HostValue>,
    pub args_display: Vec<String>,
    pub kind: TrapKind,
    pub message: String,
    pub func_name: Option<String>,
    pub line: Option<u32>,
    pub col: Option<u32>,
}

/// How to explore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExploreOptions {
    pub seed: u64,
    /// Most concrete VM runs.
    pub cases: u64,
    pub limits: Limits,
    /// Explicit finite input domain; inputs are drawn from it when given.
    pub domain: Option<InputDomain>,
    /// Enumerate every input of `domain` (when its cardinality fits `cases`).
    pub exhaustive: bool,
    /// Run the bounded interval explorer (needs the `symbolic` feature).
    pub symbolic: bool,
    /// Most symbolic path states.
    pub max_symbolic_states: usize,
    /// Most instructions observed per concrete run (and per symbolic path).
    pub max_steps_per_run: usize,
}

impl Default for ExploreOptions {
    fn default() -> Self {
        Self {
            seed: crate::fuzz::DEFAULT_SEED,
            cases: 1024,
            limits: Limits::default(),
            domain: None,
            exhaustive: false,
            symbolic: cfg!(feature = "symbolic"),
            max_symbolic_states: 4096,
            max_steps_per_run: 200_000,
        }
    }
}

/// Result of [`explore_export`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExploreReport {
    pub status: VerificationStatus,
    pub export: String,
    /// Concrete VM runs, including symbolic witness checks.
    pub cases_run: u64,
    /// Branch edges (two per branch).
    pub total_edges: usize,
    pub reached_edges: usize,
    pub proven_unreachable_edges: usize,
    pub branches: Vec<BranchCoverageItem>,
    pub traps_found: Vec<ExploreTrapWitness>,
    pub note: Option<String>,
}

impl ExploreReport {
    /// Canonical JSON form of the report.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"status\":\"");
        w.push_raw(self.status.as_str());
        w.push_raw("\",\"export\":");
        w.push_str(&self.export);
        w.push_raw(",\"cases_run\":");
        w.push_u64(self.cases_run);
        w.push_raw(",\"total_edges\":");
        push_usize(&mut w, self.total_edges);
        w.push_raw(",\"reached_edges\":");
        push_usize(&mut w, self.reached_edges);
        w.push_raw(",\"proven_unreachable_edges\":");
        push_usize(&mut w, self.proven_unreachable_edges);
        w.push_raw(",\"branches\":[");
        for (i, item) in self.branches.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            write_item(&mut w, item);
        }
        w.push_raw("],\"traps_found\":[");
        for (i, trap) in self.traps_found.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"args\":");
            json_values(&mut w, &trap.args);
            w.push_raw(",\"args_display\":");
            json_strings(&mut w, &trap.args_display);
            w.push_raw(",\"kind\":");
            w.push_str(trap.kind.as_str());
            w.push_raw(",\"message\":");
            w.push_str(&trap.message);
            w.push_raw(",\"function\":");
            json_opt_str(&mut w, trap.func_name.as_deref());
            w.push_raw(",\"line\":");
            push_opt_u32(&mut w, trap.line);
            w.push_raw(",\"col\":");
            push_opt_u32(&mut w, trap.col);
            w.push_char('}');
        }
        w.push_raw("],\"note\":");
        json_opt_str(&mut w, self.note.as_deref());
        w.push_char('}');
        w.into_string()
    }
}

fn push_usize(w: &mut JsonWriter, n: usize) {
    w.push_u64(u64::try_from(n).unwrap_or(u64::MAX));
}

fn push_opt_u32(w: &mut JsonWriter, n: Option<u32>) {
    match n {
        Some(n) => w.push_u32(n),
        None => w.push_null(),
    }
}

fn write_item(w: &mut JsonWriter, item: &BranchCoverageItem) {
    w.push_raw("{\"func_idx\":");
    w.push_u32(item.func_idx);
    w.push_raw(",\"pc\":");
    w.push_u32(item.pc);
    w.push_raw(",\"kind\":\"");
    w.push_raw(item.kind.as_str());
    w.push_raw("\",\"source\":");
    json_opt_str(w, item.source.as_deref());
    w.push_raw(",\"line\":");
    push_opt_u32(w, item.line);
    w.push_raw(",\"col\":");
    push_opt_u32(w, item.col);
    for (name, status, witness) in [
        ("true", item.true_status, &item.true_witness),
        ("false", item.false_status, &item.false_witness),
    ] {
        w.push_raw(",\"");
        w.push_raw(name);
        w.push_raw("\":{\"status\":\"");
        w.push_raw(status.as_str());
        w.push_raw("\",\"witness\":");
        match witness {
            Some(args) => json_values(w, args),
            None => w.push_null(),
        }
        w.push_char('}');
    }
    w.push_char('}');
}

/// Why exploration could not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExploreError {
    ExportNotFound(String),
    /// The export reaches host externs, so its branches depend on more than its arguments.
    ImpureExport {
        export: String,
        externs: Vec<String>,
    },
    InvalidDomain(String),
    /// The sidecar describes a different program.
    SidecarMismatch {
        expected: String,
        actual: String,
    },
    /// The bytecode failed verification.
    InvalidProgram(String),
}

impl fmt::Display for ExploreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExportNotFound(name) => write!(f, "export `{name}` not found in program"),
            Self::ImpureExport { export, externs } => write!(
                f,
                "export `{export}` reaches host externs ({}); only pure exports can be explored",
                externs.join(", ")
            ),
            Self::InvalidDomain(msg) => write!(f, "invalid input domain: {msg}"),
            Self::SidecarMismatch { expected, actual } => write!(
                f,
                "debug sidecar is for program {expected}, but the program is {actual}"
            ),
            Self::InvalidProgram(msg) => write!(f, "invalid program: {msg}"),
        }
    }
}

impl std::error::Error for ExploreError {}

// -------------------------------------------------------------------------------------------
// Branch sites and observed runs
// -------------------------------------------------------------------------------------------

/// One conditional jump being tracked.
#[derive(Debug, Clone)]
struct Site {
    func_idx: u32,
    pc: u32,
    kind: BranchKind,
    /// `true` for `JumpIfTrue`: the jump is taken when the condition holds.
    jump_if: bool,
    target: u32,
}

/// Functions reachable from `root` through `Call` instructions, sorted.
fn reachable_funcs(program: &Program, root: u32) -> BTreeSet<u32> {
    let mut seen = BTreeSet::new();
    let mut work = vec![root];
    while let Some(func_idx) = work.pop() {
        if !seen.insert(func_idx) {
            continue;
        }
        let Some(func) = usize::try_from(func_idx)
            .ok()
            .and_then(|i| program.funcs.get(i))
        else {
            continue;
        };
        for pc in 0..func.code_len {
            if let Some((Op::Call, callee)) = op_at(program, func_idx, pc)
                && !seen.contains(&callee)
            {
                work.push(callee);
            }
        }
    }
    seen
}

/// The source branch sites of the code reachable from `export_idx`.
fn collect_sites(
    program: &Program,
    sidecar: Option<&DebugSidecar>,
    export_idx: u32,
) -> Result<Vec<Site>, ExploreError> {
    let funcs = reachable_funcs(program, export_idx);
    let mut heights: BTreeMap<u32, Vec<Option<u32>>> = BTreeMap::new();
    for &func_idx in &funcs {
        let idx = usize::try_from(func_idx)
            .map_err(|_| ExploreError::InvalidProgram(String::from("function index overflow")))?;
        let h = stack_heights(program, idx).map_err(|e| ExploreError::InvalidProgram(e.message))?;
        heights.insert(func_idx, h);
    }
    let reachable_pc = |func_idx: u32, pc: u32| {
        heights
            .get(&func_idx)
            .and_then(|h| h.get(usize::try_from(pc).ok()?).copied())
            .flatten()
            .is_some()
    };
    let conditional = |func_idx: u32, pc: u32| match op_at(program, func_idx, pc) {
        Some((Op::JumpIfFalse, target)) => Some((false, target)),
        Some((Op::JumpIfTrue, target)) => Some((true, target)),
        _ => None,
    };
    let mut sites: BTreeMap<(u32, u32), Site> = BTreeMap::new();
    match sidecar {
        Some(sidecar) => {
            for branch in &sidecar.branches {
                if !branch.kind.is_source_branch()
                    || !funcs.contains(&branch.func_idx)
                    || !reachable_pc(branch.func_idx, branch.pc)
                {
                    continue;
                }
                if let Some((jump_if, target)) = conditional(branch.func_idx, branch.pc) {
                    sites.entry((branch.func_idx, branch.pc)).or_insert(Site {
                        func_idx: branch.func_idx,
                        pc: branch.pc,
                        kind: branch.kind,
                        jump_if,
                        target,
                    });
                }
            }
        }
        None => {
            for &func_idx in &funcs {
                let len = usize::try_from(func_idx)
                    .ok()
                    .and_then(|i| program.funcs.get(i))
                    .map_or(0, |f| f.code_len);
                for pc in 0..len {
                    if !reachable_pc(func_idx, pc) {
                        continue;
                    }
                    if let Some((jump_if, target)) = conditional(func_idx, pc) {
                        sites.insert(
                            (func_idx, pc),
                            Site {
                                func_idx,
                                pc,
                                kind: BranchKind::Synthetic,
                                jump_if,
                                target,
                            },
                        );
                    }
                }
            }
        }
    }
    Ok(sites.into_values().collect())
}

/// How an observed run ended.
enum RunEnd {
    Returned,
    Trapped(Trap),
    /// The VM refused the arguments at start.
    Rejected,
    /// `max_steps_per_run` cut the run short.
    StepLimit,
}

/// Edges one run took, by site index and condition value.
struct Observation {
    edges: Vec<(usize, bool)>,
    end: RunEnd,
}

/// The simplest input seen taking one edge.
#[derive(Debug, Clone)]
struct Witness {
    args: Vec<HostValue>,
    cost: (u128, usize),
}

struct Explorer<'p> {
    program: &'p Program,
    export_idx: u32,
    params: &'p [TypeRef],
    options: &'p ExploreOptions,
    sites: Vec<Site>,
    /// Site index by function, then pc.
    site_at: BTreeMap<u32, BTreeMap<u32, usize>>,
    true_w: Vec<Option<Witness>>,
    false_w: Vec<Option<Witness>>,
    traps: BTreeMap<TrapKey, ExploreTrapWitness>,
    cases_run: u64,
    rejected: u64,
    step_limited: u64,
    seen: BTreeSet<Vec<HostValueKey>>,
}

/// Trap kind name and source position: one witness is kept per distinct trap.
type TrapKey = (&'static str, Option<(u32, u32)>);

/// Ordering key for deduplicating inputs (`HostValue` itself is not `Ord`).
type HostValueKey = String;

fn key_of(args: &[HostValue]) -> Vec<HostValueKey> {
    args.iter().map(HostValue::format_canonical).collect()
}

impl Explorer<'_> {
    fn site_index(&self, func_idx: u32, pc: u32) -> Option<usize> {
        self.site_at.get(&func_idx)?.get(&pc).copied()
    }

    fn reached(&self, site: usize, cond: bool) -> bool {
        let slot = if cond { &self.true_w } else { &self.false_w };
        slot.get(site).is_some_and(Option::is_some)
    }

    fn all_reached(&self) -> bool {
        self.true_w.iter().all(Option::is_some) && self.false_w.iter().all(Option::is_some)
    }

    /// Run `args` one instruction at a time, recording every tracked branch it takes.
    fn observe(&self, args: &[HostValue]) -> Observation {
        let program = self.program;
        let mut edges = Vec::new();
        let mut vm = Vm::new();
        if vm
            .start(program, self.export_idx, args, self.options.limits)
            .is_err()
        {
            return Observation {
                edges,
                end: RunEnd::Rejected,
            };
        }
        let mut steps = 0_usize;
        loop {
            if steps >= self.options.max_steps_per_run {
                vm.cancel();
                return Observation {
                    edges,
                    end: RunEnd::StepLimit,
                };
            }
            steps = steps.saturating_add(1);
            let before = vm.position();
            let site = before.and_then(|p| self.site_index(p.func_idx, p.pc));
            // A jump to the next instruction leaves no trace in the pc; read the condition.
            let pre_cond = site.and_then(|i| {
                let s = self.sites.get(i)?;
                (s.target == s.pc.saturating_add(1)).then(|| read_condition(&vm, program))?
            });
            match vm.resume(program, &mut DeferHost, 1) {
                Ok(Step::Yielded) => {
                    if let (Some(i), Some(before)) = (site, before) {
                        let after = vm.position();
                        let cond = pre_cond.or_else(|| {
                            let s = self.sites.get(i)?;
                            let after = after.filter(|a| a.depth == before.depth)?;
                            Some(if after.pc == s.target {
                                s.jump_if
                            } else {
                                !s.jump_if
                            })
                        });
                        if let Some(cond) = cond {
                            edges.push((i, cond));
                        }
                    }
                }
                Ok(Step::Done(_)) => {
                    return Observation {
                        edges,
                        end: RunEnd::Returned,
                    };
                }
                Ok(Step::HostCall(pending)) => {
                    let stats = vm.stats();
                    vm.cancel();
                    return Observation {
                        edges,
                        end: RunEnd::Trapped(Trap {
                            kind: TrapKind::HostError,
                            message: format!(
                                "unexpected host call to extern {}",
                                pending.extern_idx
                            ),
                            frames: Vec::new(),
                            omitted_frames: 0,
                            stats,
                        }),
                    };
                }
                Err(trap) => {
                    return Observation {
                        edges,
                        end: RunEnd::Trapped(trap),
                    };
                }
            }
        }
    }

    /// Run `args` (once per distinct input) and record its coverage. Returns whether it
    /// reached an edge no earlier run reached; `None` when the input was already run.
    fn run(&mut self, args: &[HostValue]) -> Option<bool> {
        if !self.seen.insert(key_of(args)) {
            return None;
        }
        let observation = self.observe(args);
        match &observation.end {
            RunEnd::Rejected => {
                self.rejected = self.rejected.saturating_add(1);
                return Some(false);
            }
            RunEnd::StepLimit => self.step_limited = self.step_limited.saturating_add(1),
            RunEnd::Returned => {}
            RunEnd::Trapped(trap) => self.record_trap(args, trap),
        }
        self.cases_run = self.cases_run.saturating_add(1);
        let cost = input_cost(args);
        let mut new_edge = false;
        for (site, cond) in observation.edges {
            let slots = if cond {
                &mut self.true_w
            } else {
                &mut self.false_w
            };
            let Some(slot) = slots.get_mut(site) else {
                continue;
            };
            match slot {
                Some(existing) if existing.cost <= cost => {}
                Some(existing) => {
                    existing.args = args.to_vec();
                    existing.cost = cost;
                }
                None => {
                    new_edge = true;
                    *slot = Some(Witness {
                        args: args.to_vec(),
                        cost,
                    });
                }
            }
        }
        Some(new_edge)
    }

    fn record_trap(&mut self, args: &[HostValue], trap: &Trap) {
        let frame = trap.frames.first();
        let key = (trap.kind.as_str(), frame.map(|f| (f.line, f.col)));
        let cost = input_cost(args);
        let replace = self
            .traps
            .get(&key)
            .is_none_or(|existing| input_cost(&existing.args) > cost);
        if replace {
            self.traps.insert(
                key,
                ExploreTrapWitness {
                    args: args.to_vec(),
                    args_display: args
                        .iter()
                        .map(|a| display_value(a, &self.program.types))
                        .collect(),
                    kind: trap.kind,
                    message: trap.message.clone(),
                    func_name: frame.map(|f| f.func_name.clone()),
                    line: frame.map(|f| f.line),
                    col: frame.map(|f| f.col),
                },
            );
        }
    }

    const fn budget_left(&self) -> bool {
        self.cases_run.saturating_add(self.rejected) < self.options.cases
    }

    fn in_domain(&self, args: &[HostValue]) -> bool {
        self.options
            .domain
            .as_ref()
            .is_none_or(|domain| domain.contains(args))
    }

    // ---------------------------------------------------------------------------------------
    // Tier 1: coverage-guided search
    // ---------------------------------------------------------------------------------------

    fn search(&mut self) {
        let program = self.program;
        let params = self.params;
        let consts = const_ints(program);
        let half = usize::try_from(self.options.cases / 2).unwrap_or(usize::MAX);
        let mut seeds: VecDeque<Vec<HostValue>> = boundary_seeds(params, &consts, half)
            .unwrap_or_default()
            .into_iter()
            .filter(|args| self.in_domain(args))
            .collect();
        let mutation_ints = boundary_ints(&consts, MAX_MUTATION_INTS);
        let mut mutations: VecDeque<Vec<HostValue>> = VecDeque::new();
        let mut rng = SplitMix64::new(case_seed(self.options.seed, "explore-mutate", 0));
        let mut domain_rng = SplitMix64::new(case_seed(self.options.seed, "explore-domain", 0));
        let mut random_index = 0_u64;
        let mut idle = 0_u64;
        let mut turn = 0_u64;
        while self.budget_left() && !self.all_reached() {
            turn = turn.wrapping_add(1);
            // Alternate corpus mutations with seeds, then fall back to random inputs.
            let next = if turn.is_multiple_of(2) {
                mutations.pop_front().or_else(|| seeds.pop_front())
            } else {
                seeds.pop_front().or_else(|| mutations.pop_front())
            };
            let (args, tape) = match next {
                Some(args) => (args, None),
                None => {
                    if let Some(domain) = &self.options.domain {
                        match domain.sample(&mut domain_rng) {
                            Some(args) => (args, None),
                            None => break,
                        }
                    } else {
                        let case = generate_case(
                            &program.types,
                            params,
                            self.options.seed,
                            &program_export_name(program, self.export_idx),
                            random_index,
                        );
                        random_index = random_index.saturating_add(1);
                        match case {
                            Some((args, tape)) => (args, Some(tape)),
                            None => break,
                        }
                    }
                }
            };
            match self.run(&args) {
                Some(true) => {
                    idle = 0;
                    self.enqueue_mutations(
                        &args,
                        tape.as_deref(),
                        &mutation_ints,
                        &mut rng,
                        &mut mutations,
                    );
                }
                Some(false) => idle = 0,
                None => {
                    // Duplicates do not use the budget; stop if nothing new turns up.
                    idle = idle.saturating_add(1);
                    if idle > self.options.cases.saturating_mul(4).max(64) {
                        break;
                    }
                }
            }
        }
    }

    fn enqueue_mutations(
        &self,
        args: &[HostValue],
        tape: Option<&[u64]>,
        ints: &[i64],
        rng: &mut SplitMix64,
        out: &mut VecDeque<Vec<HostValue>>,
    ) {
        let scalar: Option<Vec<Vec<HostValue>>> = self
            .params
            .iter()
            .map(|ty| boundary_values(ty, ints))
            .collect();
        if let Some(per_param) = scalar {
            for (i, values) in per_param.iter().enumerate() {
                for value in values {
                    if args.get(i) == Some(value) {
                        continue;
                    }
                    let mut candidate = args.to_vec();
                    if let Some(slot) = candidate.get_mut(i) {
                        *slot = value.clone();
                    }
                    if self.in_domain(&candidate) {
                        out.push_back(candidate);
                    }
                }
            }
            return;
        }
        // Non-scalar signature: edit single draws of the input's tape.
        let Some(tape) = tape else {
            return;
        };
        for _ in 0..TAPE_MUTATIONS {
            let mut candidate = tape.to_vec();
            let len = u64::try_from(candidate.len()).unwrap_or(0);
            let Some(pos) = rng.next_u64().checked_rem(len) else {
                break;
            };
            let raw = rng.next_u64();
            if let Some(slot) = usize::try_from(pos).ok().and_then(|p| candidate.get_mut(p)) {
                *slot = if raw.trailing_zeros() >= 2 {
                    0
                } else {
                    raw.wrapping_shr(2)
                };
            }
            if let Some((mutated, _)) =
                generate_from_tape(&self.program.types, self.params, &candidate)
                && self.in_domain(&mutated)
            {
                out.push_back(mutated);
            }
        }
    }

    // ---------------------------------------------------------------------------------------
    // Tier 2: exhaustive enumeration
    // ---------------------------------------------------------------------------------------

    /// Run every input of the domain; `true` when each one ran to completion.
    fn exhaustive(&mut self, domain: &InputDomain) -> Option<bool> {
        let iter = domain.iter_ordered(self.options.cases)?;
        let mut complete = true;
        for args in iter {
            let before = (self.rejected, self.step_limited);
            if self.run(&args).is_some() && (self.rejected, self.step_limited) != before {
                complete = false;
            }
        }
        Some(complete)
    }
}

fn program_export_name(program: &Program, idx: u32) -> String {
    usize::try_from(idx)
        .ok()
        .and_then(|i| program.funcs.get(i))
        .map_or_else(String::new, |f| f.name.clone())
}

/// Read the `Bool` on top of the innermost operand stack.
fn read_condition(vm: &Vm, program: &Program) -> Option<bool> {
    let inspection = vm.inspect(program, CONDITION_INSPECT_NODES);
    match inspection.frames.first()?.stack.last()? {
        morrow_vm::DebugValue::Bool(b) => Some(*b),
        _ => None,
    }
}

// -------------------------------------------------------------------------------------------
// Entry point
// -------------------------------------------------------------------------------------------

/// Explore the branch coverage of export `export` (see the module docs).
pub fn explore_export(
    program: &Program,
    sidecar: Option<&DebugSidecar>,
    export: &str,
    options: &ExploreOptions,
) -> Result<ExploreReport, ExploreError> {
    let (export_idx, func) = program
        .find_export(export)
        .ok_or_else(|| ExploreError::ExportNotFound(export.to_owned()))?;
    let externs = reached_externs(program, export_idx);
    if !externs.is_empty() {
        return Err(ExploreError::ImpureExport {
            export: export.to_owned(),
            externs,
        });
    }
    if let Some(sidecar) = sidecar {
        let actual = crate::schema::program_sha256(program);
        if sidecar.program_sha256 != actual {
            return Err(ExploreError::SidecarMismatch {
                expected: sidecar.program_sha256.clone(),
                actual,
            });
        }
    }
    let params = func.sig.params.as_slice();
    if let Some(domain) = &options.domain {
        domain
            .validate(params)
            .map_err(ExploreError::InvalidDomain)?;
    }
    let sites = collect_sites(program, sidecar, export_idx)?;
    let mut site_at: BTreeMap<u32, BTreeMap<u32, usize>> = BTreeMap::new();
    for (i, site) in sites.iter().enumerate() {
        site_at.entry(site.func_idx).or_default().insert(site.pc, i);
    }
    let count = sites.len();
    let mut explorer = Explorer {
        program,
        export_idx,
        params,
        options,
        sites,
        site_at,
        true_w: vec![None; count],
        false_w: vec![None; count],
        traps: BTreeMap::new(),
        cases_run: 0,
        rejected: 0,
        step_limited: 0,
        seen: BTreeSet::new(),
    };
    let mut notes: Vec<String> = Vec::new();
    if sidecar.is_none() {
        notes.push(String::from(
            "no debug sidecar: branches are the raw conditional jumps of the bytecode",
        ));
    }

    // Tier 2, else tier 1.
    let mut exhaustive_complete = false;
    match (&options.domain, options.exhaustive) {
        (Some(domain), true) => match explorer.exhaustive(domain) {
            Some(true) => exhaustive_complete = true,
            Some(false) => notes.push(String::from(
                "some domain inputs were refused or hit the step limit; enumeration is \
                 incomplete",
            )),
            None => {
                notes.push(format!(
                    "domain cardinality {} exceeds the case budget of {}; searched instead",
                    domain
                        .cardinality()
                        .map_or_else(|| String::from("(overflows u64)"), |c| c.to_string()),
                    options.cases
                ));
                explorer.search();
            }
        },
        (None, true) => {
            notes.push(String::from(
                "exhaustive mode needs an explicit input domain; searched instead",
            ));
            explorer.search();
        }
        _ => explorer.search(),
    }

    // Tier 3.
    let mut proof = SymbolicOutcome::default();
    if options.symbolic && !exhaustive_complete && !explorer.all_reached() {
        proof = run_symbolic(&mut explorer, func.local_count, &mut notes);
    } else if options.symbolic && !cfg!(feature = "symbolic") {
        notes.push(String::from(
            "symbolic exploration is not available in this build (feature `symbolic`)",
        ));
    }

    Ok(build_report(
        &explorer,
        export,
        exhaustive_complete,
        &proof,
        options.symbolic,
        notes,
    ))
}

/// What the symbolic tier established.
#[derive(Debug, Default)]
struct SymbolicOutcome {
    /// Every path was followed to its end, so infeasible edges are proven unreachable.
    complete: bool,
    /// Edges with a feasible symbolic path, by site index and condition.
    feasible: BTreeSet<(usize, bool)>,
}

#[cfg(feature = "symbolic")]
fn run_symbolic(
    explorer: &mut Explorer<'_>,
    local_count: u32,
    notes: &mut Vec<String>,
) -> SymbolicOutcome {
    let program = explorer.program;
    let options = explorer.options;
    let mut bounds = Vec::with_capacity(explorer.params.len());
    let mut is_bool = Vec::with_capacity(explorer.params.len());
    for (i, ty) in explorer.params.iter().enumerate() {
        let hull = options
            .domain
            .as_ref()
            .and_then(|d| d.params.get(i))
            .and_then(ParamDomain::int_hull);
        let (lo, hi, b) = match (ty, hull) {
            (TypeRef::Int, Some((lo, hi))) => (lo, hi, false),
            (TypeRef::Int, None) if options.domain.is_none() => (i64::MIN, i64::MAX, false),
            (TypeRef::Bool, Some((lo, hi))) => (lo.max(0), hi.min(1), true),
            (TypeRef::Bool, None) if options.domain.is_none() => (0, 1, true),
            _ => {
                notes.push(String::from(
                    "symbolic exploration supports only Int and Bool parameters; skipped",
                ));
                return SymbolicOutcome::default();
            }
        };
        bounds.push((lo, hi));
        is_bool.push(b);
    }
    let export_sites: BTreeMap<u32, usize> = explorer
        .site_at
        .get(&explorer.export_idx)
        .cloned()
        .unwrap_or_default();
    let result = symbolic::explore(
        program,
        &symbolic::Request {
            func_idx: explorer.export_idx,
            local_count,
            bounds: &bounds,
            is_bool: &is_bool,
            sites: &export_sites,
            max_states: options.max_symbolic_states,
            max_steps: options.max_steps_per_run,
        },
    );
    // Verify candidate inputs for still-uncovered edges on the real VM.
    for (&(site, cond), boxes) in &result.feasible {
        for input_box in boxes {
            if explorer.reached(site, cond) {
                break;
            }
            for args in symbolic::candidates(input_box, &is_bool) {
                if explorer.reached(site, cond) {
                    break;
                }
                if explorer.in_domain(&args) {
                    explorer.run(&args);
                }
            }
        }
    }
    match &result.incomplete {
        Some(reason) => notes.push(format!(
            "symbolic exploration was incomplete ({reason}); no unreachability was proven"
        )),
        None => notes.push(format!(
            "symbolic exploration followed every path ({} states)",
            result.states
        )),
    }
    SymbolicOutcome {
        complete: result.incomplete.is_none(),
        feasible: result.feasible.keys().copied().collect(),
    }
}

#[cfg(not(feature = "symbolic"))]
fn run_symbolic(
    _explorer: &mut Explorer<'_>,
    _local_count: u32,
    notes: &mut Vec<String>,
) -> SymbolicOutcome {
    notes.push(String::from(
        "symbolic exploration is not available in this build (feature `symbolic`)",
    ));
    SymbolicOutcome::default()
}

fn build_report(
    explorer: &Explorer<'_>,
    export: &str,
    exhaustive_complete: bool,
    proof: &SymbolicOutcome,
    symbolic_requested: bool,
    mut notes: Vec<String>,
) -> ExploreReport {
    let program = explorer.program;
    let status_of = |site: usize, cond: bool| {
        if explorer.reached(site, cond) {
            BranchStatus::Reached
        } else if exhaustive_complete || (proof.complete && !proof.feasible.contains(&(site, cond)))
        {
            BranchStatus::UnreachableProven
        } else {
            BranchStatus::Uncovered
        }
    };
    let mut branches = Vec::with_capacity(explorer.sites.len());
    for (i, site) in explorer.sites.iter().enumerate() {
        let location = program.lookup_debug(site.func_idx, site.pc);
        let witness = |slots: &[Option<Witness>]| {
            slots
                .get(i)
                .and_then(Option::as_ref)
                .map(|w| w.args.clone())
        };
        let true_witness = witness(&explorer.true_w);
        let false_witness = witness(&explorer.false_w);
        branches.push(BranchCoverageItem {
            func_idx: site.func_idx,
            pc: site.pc,
            kind: site.kind,
            source: location.and_then(|(src, _, _)| src.map(String::from)),
            line: location.map(|(_, line, _)| line),
            col: location.map(|(_, _, col)| col),
            true_reached: true_witness.is_some(),
            false_reached: false_witness.is_some(),
            true_witness,
            false_witness,
            true_status: status_of(i, true),
            false_status: status_of(i, false),
        });
    }
    let statuses = || {
        branches
            .iter()
            .flat_map(|b| [b.true_status, b.false_status])
    };
    let reached_edges = statuses().filter(|s| *s == BranchStatus::Reached).count();
    let proven_unreachable_edges = statuses()
        .filter(|s| *s == BranchStatus::UnreachableProven)
        .count();
    let total_edges = branches.len().saturating_mul(2);
    let classified = reached_edges.saturating_add(proven_unreachable_edges) == total_edges;
    let status = if exhaustive_complete {
        VerificationStatus::ExhaustiveWithinDomain
    } else if proven_unreachable_edges > 0 && classified {
        VerificationStatus::Proven
    } else if explorer.cases_run == 0
        || (symbolic_requested && cfg!(feature = "symbolic") && !proof.complete && !classified)
    {
        VerificationStatus::Inconclusive
    } else {
        VerificationStatus::Searched
    };
    if explorer.step_limited > 0 {
        notes.push(format!(
            "{} runs hit the step limit of {}",
            explorer.step_limited, explorer.options.max_steps_per_run
        ));
    }
    if explorer.rejected > 0 {
        notes.push(format!(
            "{} inputs were refused by the VM at start",
            explorer.rejected
        ));
    }
    if status == VerificationStatus::Searched && !classified {
        notes.push(String::from(
            "uncovered edges were not reached by bounded search; this is not a proof that \
             they are unreachable",
        ));
    }
    ExploreReport {
        status,
        export: export.to_owned(),
        cases_run: explorer.cases_run,
        total_edges,
        reached_edges,
        proven_unreachable_edges,
        branches,
        traps_found: explorer.traps.values().cloned().collect(),
        note: (!notes.is_empty()).then(|| notes.join("; ")),
    }
}
