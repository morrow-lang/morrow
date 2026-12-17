//! DST workload 6: structure-aware mutation fuzzing of `MRCK` checkpoints and `MRSE` envelopes.
//!
//! Each seed compiles three programs (a generated one, a workload 3 slicing base, and a
//! heap-rich base with deferred host calls), runs each once with random slices, and captures
//! genuine checkpoints at reservoir-sampled suspension points (yielded and waiting on a host
//! call). Every genuine checkpoint must thaw and finish exactly like the uninterrupted run.
//!
//! The captured checkpoints are then parsed with the `MRCK` layout and mutated many times:
//! frame fields, heap edges, object kinds and lengths, limits and counters, float bit
//! patterns, map keys, value tags, pending host calls, digests, truncation and extension, plus
//! plain byte flips. Most structured mutants get their `total_len` recomputed so they pass the
//! outer framing and reach the deep validation. Every mutant must either
//!
//! - be rejected with a `CheckpointError` that leaves the VM observably unchanged (no run,
//!   empty arena, same counters, and a sampled follow-up run identical to an untouched VM), or
//! - restore into a state that re-checkpoints canonically and continues sandbox-safely: no
//!   panic, no hang, limits never exceeded, planned and unplanned VMs in lockstep, and an
//!   empty arena once the run finishes or is cancelled after a fuel budget.
//!
//! Forged but well-formed states are allowed by design (`MRCK` cannot tell them from genuine
//! ones), so a restored mutant is never required to be reachable by the program.
//!
//! Sealed `MRSE` envelopes around the genuine checkpoints must reject every mutation of the
//! header, metadata, payload, or tag before the payload reaches the `MRCK` decoder, as well as
//! a wrong key or workflow id. Resealing a mutant with the right key must behave exactly like
//! restoring the bare mutant.

use std::fmt::{self, Write as _};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use morrow::{
    CHECKPOINT_HEADER_LEN, CheckpointError, FastPlan, HostError, HostValue, Limits, Outcome,
    PendingCall, Program, RestoredState, SealError, SealMeta, SealedCheckpointError, Step, Trap,
    TypeRef, Vm, restore_sealed, seal_checkpoint,
};
use morrow_bytecode::{Op, decode_inst, stack_heights};
use morrow_core::limits::{MAX_CALL_DEPTH, MAX_RUN_MEMORY_BYTES};
use morrow_core::{TrapKind, USER_TYPE_START};

use crate::dst::{
    DST_LIMITS, DstConfig, DstFailure, Rng, compile_with_testhost, generate_program,
    slice_base_program,
};
use crate::testhost::{TesthostDispatch, deferred_reply};

const WORKLOAD: &str = "workload6";

/// A product bug this workload found that is not fixed yet.
///
/// A failure whose message contains `symptom` is counted in `known_issue_hits` instead of
/// failing the run, so the test stays green until the lead fixes the bug and removes the
/// entry.
#[derive(Debug, Clone, Copy)]
pub struct KnownIssue {
    pub name: &'static str,
    pub symptom: &'static str,
}

/// Open product bugs found by this workload (empty: none known).
pub const KNOWN_ISSUES: &[KnownIssue] = &[];

/// Structured mutations applied to each genuine checkpoint.
const MUTANTS_PER_CHECKPOINT: u64 = 12;
/// `MRSE` envelope mutations applied to each genuine checkpoint.
const SEAL_MUTANTS_PER_CHECKPOINT: u64 = 4;
/// Yielded and pending checkpoints kept per program (reservoir sampled).
const RESERVOIR: usize = 2;
/// Fuel a restored mutant may burn before both lockstep VMs are cancelled.
const MUTANT_FUEL_BUDGET: u64 = 20_000;
/// Percentage of rejected mutants followed by a full follow-up run on the same VM.
const FOLLOWUP_PCT: u64 = 10;
/// Percentage of mutants also offered to a busy VM, which must refuse them untouched.
const BUSY_PCT: u64 = 10;
/// Failures recorded per seed at most (a broken invariant tends to repeat).
const MAX_FAILURES_PER_SEED: usize = 4;

/// Heap-rich programs whose externs take every pending argument kind.
const RICH_BASES: [&str; 2] = [
    "import testhost

record Point {
    x: Int,
    y: Float,
    label: String,
}

enum Shape {
    Dot(Point),
    Blank,
    Pair(Int, String),
}

extern fn ask(n: Int, tags: List<String>, place: Map<String, Int>, p: Point, s: Option<Shape>) -> Int
extern fn weigh(xs: Map<Int, Float>, r: Result<Int, String>, flag: Bool, u: Unit) -> Int

fn grow(acc: List<Shape>, i: Int) -> List<Shape> {
    let mut out = acc
    let mut k = 0
    while k < 3 {
        k += 1
    }
    out.push(Shape::Dot(Point(x: i + k, y: i.to_float() * 0.25 - 1.5, label: f\"p{i}\")))
    if i % 3 == 0 {
        out.push(Shape::Pair(i, f\"q{i}\"))
    }
    out
}

fn nest(d: Int, inner: List<List<Int>>) -> Int {
    if d == 0 {
        testhost.echo_int(inner.len())
    } else {
        nest(d - 1, [[d, d + 1], [d * 2]].concat(inner)) + 1
    }
}

pub fn main() -> Int {
    let n = {N}
    let shared = [1, 2, 3]
    let alias = shared
    let mut shapes = [Shape::Blank]
    let mut place = [\"b\": 2, \"a\": 1]
    let mut weights = [3: 0.5, 1: -2.25]
    let mut total = 0
    for i in 0..n {
        shapes = grow(shapes, i)
        place.insert(f\"k{i}\", i)
        weights.insert(i * 2, i.to_float() / 3.0)
        total += ask(i, [\"x\", f\"t{i}\"], place, Point(x: i, y: 1.5, label: \"q\"), Some(Shape::Blank))
        let r: Result<Int, String> = if i % 2 == 0 { Ok(i) } else { Err(f\"e{i}\") }
        total += weigh(weights, r, i % 2 == 0, ())
        total += nest(i % 4, [[i]])
    }
    total + alias.len() + shared.len() + shapes.len() + place.len()
}
",
    "import testhost

record Cell {
    id: Int,
    name: String,
    score: Float,
    kids: List<Int>,
}

enum Tree {
    Leaf(Int),
    Node(String, List<Int>),
    Empty,
}

extern fn visit(c: Cell, t: Tree, names: Map<String, List<Int>>) -> Int

fn build(n: Int) -> List<Cell> {
    let mut out: List<Cell> = []
    for i in 0..n {
        out.push(Cell(id: i, name: testhost.echo_str(f\"c{i}\"), score: i.to_float() + 0.5, kids: [i, i * i]))
    }
    out
}

fn walk(cells: List<Cell>, depth: Int) -> Int {
    if depth == 0 {
        return cells.len()
    }
    let mut names: Map<String, List<Int>> = [\"root\": [0]]
    for c in cells {
        names.insert(c.name, c.kids)
    }
    let t = if depth % 2 == 0 { Tree::Node(f\"d{depth}\", [depth]) } else { Tree::Leaf(depth) }
    let head = cells.first().unwrap_or(Cell(id: -1, name: \"none\", score: 0.0, kids: []))
    visit(head, t, names) + walk(cells.slice(1, cells.len()), depth - 1)
}

pub fn main() -> Int {
    let n = {N}
    let cells = build(n)
    let mut scores: Map<Int, Float> = [:]
    for c in cells {
        scores.insert(c.id, c.score * 2.0)
    }
    let empty = visit(Cell(id: 0, name: \"\", score: -0.5, kids: []), Tree::Empty, [:])
    walk(cells, n.min(5)) + scores.len() + empty + testhost.charge_fuel(n)
}
",
];

/// Source of the heap-rich program workload 6 fuzzes for `seed`.
pub fn rich_base_program(seed: u64) -> String {
    let len = u64::try_from(RICH_BASES.len()).unwrap_or(1);
    let pick = usize::try_from(seed.checked_rem(len).unwrap_or(0)).unwrap_or(0);
    let n = seed.checked_rem(5).unwrap_or(0).saturating_add(2);
    RICH_BASES
        .get(pick)
        .map_or_else(String::new, |base| base.replace("{N}", &n.to_string()))
}

// ---------------------------------------------------------------------------------------
// Mutation kinds and statistics
// ---------------------------------------------------------------------------------------

macro_rules! mrck_kinds {
    ($($variant:ident => $name:literal),* $(,)?) => {
        /// Structured `MRCK` mutation families.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum Kind { $($variant),* }
        const KINDS: &[Kind] = &[$(Kind::$variant),*];
        const KIND_NAMES: &[&str] = &[$($name),*];
        /// Counter keys per kind: total, rejected at framing, rejected deep, restored.
        const KIND_KEYS: &[[&str; 4]] = &[$([
            concat!("mrck_", $name),
            concat!("mrck_", $name, "_framing"),
            concat!("mrck_", $name, "_deep"),
            concat!("mrck_", $name, "_restored"),
        ]),*];
    };
}

mrck_kinds! {
    BitFlip => "bitflip",
    ByteSet => "byteset",
    Truncate => "truncate",
    Extend => "extend",
    Header => "header",
    Digest => "digest",
    Limits => "limits",
    Counters => "counters",
    Export => "export",
    FrameField => "frame_field",
    FrameShape => "frame_shape",
    HeapEdge => "heap_edge",
    HeapShape => "heap_shape",
    ObjectField => "object_field",
    Nesting => "nesting",
    Float => "float",
    MapKeys => "map_keys",
    ValueTag => "value_tag",
    IntValue => "int_value",
    ConstStr => "const_str",
    Pending => "pending",
    Transplant => "transplant",
    Teleport => "teleport",
    Stacked => "stacked",
}

/// Kinds that by construction never get past the outer framing.
const FRAMING_ONLY: &[&str] = &["truncate", "digest", "header"];

/// Number of structured `MRCK` mutation kinds.
pub const MRCK_KIND_COUNT: usize = 24;
const _: () = assert!(KINDS.len() == MRCK_KIND_COUNT);

macro_rules! seal_kinds {
    ($($variant:ident => $name:literal),* $(,)?) => {
        /// `MRSE` envelope mutation families.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum SealKind { $($variant),* }
        const SEAL_KINDS: &[SealKind] = &[$(SealKind::$variant),*];
        const SEAL_KEYS: &[&str] = &[$(concat!("mrse_", $name)),*];
    };
}

seal_kinds! {
    BitFlip => "bitflip",
    Truncate => "truncate",
    Extend => "extend",
    Header => "header",
    Lengths => "lengths",
    Meta => "meta",
    Payload => "payload",
    Tag => "tag",
}

/// Number of `MRSE` envelope mutation kinds.
pub const SEAL_KIND_COUNT: usize = 8;
const _: () = assert!(SEAL_KINDS.len() == SEAL_KIND_COUNT);

/// Counters of workload 6.
#[derive(Debug, Default, Clone)]
pub struct Workload6Stats {
    pub seeds: u64,
    pub programs: u64,
    /// Genuine checkpoints captured while the run had yielded (including right after start).
    pub captures_yielded: u64,
    /// Genuine checkpoints captured while the run waited on a deferred host call.
    pub captures_pending: u64,
    pub capture_bytes: u64,
    /// Genuine checkpoints that thawed and finished exactly like the uninterrupted run.
    pub genuine_parity: u64,
    /// Structured `MRCK` mutants restored (identity mutants excluded).
    pub mutants: u64,
    /// Mutations that happened to reproduce the genuine bytes and limits (skipped).
    pub identity_mutants: u64,
    pub rejected_header: u64,
    pub rejected_length: u64,
    pub rejected_truncated: u64,
    pub rejected_trailing: u64,
    pub rejected_limits: u64,
    pub rejected_invalid: u64,
    /// Mutants that restored successfully.
    pub restored: u64,
    /// Restored mutants that finished (value or trap) within the fuel budget.
    pub restored_finished: u64,
    /// Restored mutants that trapped.
    pub restored_trapped: u64,
    /// Restored mutants that trapped with `BadBytecode` (type-confused forged states).
    pub restored_bad_bytecode: u64,
    /// Restored mutants cancelled after the fuel budget.
    pub restored_cancelled: u64,
    /// Restored mutants whose re-checkpoint decoded again to a canonical fixpoint.
    pub reencoded: u64,
    /// Restored mutants whose canonical re-encoding differs from the mutant bytes.
    pub reencoded_changed: u64,
    /// Lockstep slices compared between planned and unplanned VMs.
    pub lockstep_slices: u64,
    /// Rejected mutants followed by a full follow-up run on the same VM.
    pub followups: u64,
    /// Mutants offered to a busy VM, which refused them untouched.
    pub busy_refusals: u64,
    /// Sealed envelope mutants (all rejected before the `MRCK` decoder).
    pub sealed_mutants: u64,
    pub sealed_rejected_auth: u64,
    pub sealed_rejected_parse: u64,
    /// Wrong key, wrong workflow, empty key, and genuine open checks.
    pub sealed_controls: u64,
    /// Mutants resealed with the right key that behaved exactly like the bare mutant.
    pub sealed_forged: u64,
    /// Failures matched by a `KNOWN_ISSUES` entry.
    pub known_issue_hits: u64,
    pub vm_runs: u64,
    /// Per `MRCK` mutation kind: total, rejected at framing, rejected deep, restored.
    pub mrck_kinds: [[u64; 4]; MRCK_KIND_COUNT],
    /// Per `MRSE` mutation kind: mutants tried.
    pub seal_kinds: [u64; SEAL_KIND_COUNT],
    pub failures: Vec<DstFailure>,
}

impl fmt::Display for Workload6Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "workload6: seeds={} programs={} captures={}+{} ({} bytes) genuine_parity={} \
             mutants={} identity={} restored={} (finished={} trapped={} bad_bytecode={} cancelled={} \
             reencoded={} changed={}) rejected[header={} length={} truncated={} trailing={} \
             limits={} invalid={}] lockstep_slices={} followups={} busy={} sealed_mutants={} \
             (auth={} parse={}) sealed_controls={} sealed_forged={} vm_runs={} \
             known_issues={} failures={}",
            self.seeds,
            self.programs,
            self.captures_yielded,
            self.captures_pending,
            self.capture_bytes,
            self.genuine_parity,
            self.mutants,
            self.identity_mutants,
            self.restored,
            self.restored_finished,
            self.restored_trapped,
            self.restored_bad_bytecode,
            self.restored_cancelled,
            self.reencoded,
            self.reencoded_changed,
            self.rejected_header,
            self.rejected_length,
            self.rejected_truncated,
            self.rejected_trailing,
            self.rejected_limits,
            self.rejected_invalid,
            self.lockstep_slices,
            self.followups,
            self.busy_refusals,
            self.sealed_mutants,
            self.sealed_rejected_auth,
            self.sealed_rejected_parse,
            self.sealed_controls,
            self.sealed_forged,
            self.vm_runs,
            self.known_issue_hits,
            self.failures.len()
        )
    }
}

const fn add(into: &mut u64, n: u64) {
    *into = into.saturating_add(n);
}

const fn bump(into: &mut u64) {
    add(into, 1);
}

impl Workload6Stats {
    /// Mutants that got past the outer framing (header, length, truncation).
    pub const fn past_framing(&self) -> u64 {
        self.rejected_trailing
            .saturating_add(self.rejected_limits)
            .saturating_add(self.rejected_invalid)
            .saturating_add(self.restored)
    }

    /// Add another shard's statistics (soak runs shards on threads).
    pub fn merge(&mut self, other: Self) {
        let Self {
            seeds,
            programs,
            captures_yielded,
            captures_pending,
            capture_bytes,
            genuine_parity,
            mutants,
            identity_mutants,
            rejected_header,
            rejected_length,
            rejected_truncated,
            rejected_trailing,
            rejected_limits,
            rejected_invalid,
            restored,
            restored_finished,
            restored_trapped,
            restored_bad_bytecode,
            restored_cancelled,
            reencoded,
            reencoded_changed,
            lockstep_slices,
            followups,
            busy_refusals,
            sealed_mutants,
            sealed_rejected_auth,
            sealed_rejected_parse,
            sealed_controls,
            sealed_forged,
            known_issue_hits,
            vm_runs,
            mrck_kinds,
            seal_kinds,
            failures,
        } = other;
        add(&mut self.seeds, seeds);
        add(&mut self.programs, programs);
        add(&mut self.captures_yielded, captures_yielded);
        add(&mut self.captures_pending, captures_pending);
        add(&mut self.capture_bytes, capture_bytes);
        add(&mut self.genuine_parity, genuine_parity);
        add(&mut self.mutants, mutants);
        add(&mut self.identity_mutants, identity_mutants);
        add(&mut self.rejected_header, rejected_header);
        add(&mut self.rejected_length, rejected_length);
        add(&mut self.rejected_truncated, rejected_truncated);
        add(&mut self.rejected_trailing, rejected_trailing);
        add(&mut self.rejected_limits, rejected_limits);
        add(&mut self.rejected_invalid, rejected_invalid);
        add(&mut self.restored, restored);
        add(&mut self.restored_finished, restored_finished);
        add(&mut self.restored_trapped, restored_trapped);
        add(&mut self.restored_bad_bytecode, restored_bad_bytecode);
        add(&mut self.restored_cancelled, restored_cancelled);
        add(&mut self.reencoded, reencoded);
        add(&mut self.reencoded_changed, reencoded_changed);
        add(&mut self.lockstep_slices, lockstep_slices);
        add(&mut self.followups, followups);
        add(&mut self.busy_refusals, busy_refusals);
        add(&mut self.sealed_mutants, sealed_mutants);
        add(&mut self.sealed_rejected_auth, sealed_rejected_auth);
        add(&mut self.sealed_rejected_parse, sealed_rejected_parse);
        add(&mut self.sealed_controls, sealed_controls);
        add(&mut self.sealed_forged, sealed_forged);
        add(&mut self.known_issue_hits, known_issue_hits);
        add(&mut self.vm_runs, vm_runs);
        for (mine, theirs) in self.mrck_kinds.iter_mut().zip(mrck_kinds) {
            for (a, b) in mine.iter_mut().zip(theirs) {
                add(a, b);
            }
        }
        for (a, b) in self.seal_kinds.iter_mut().zip(seal_kinds) {
            add(a, b);
        }
        self.failures.extend(failures);
    }

    /// Actual VM executions performed (counted, not estimated).
    pub const fn vm_runs(&self) -> u64 {
        self.vm_runs
    }

    /// Stable (key, value) counters for the soak JSON report.
    pub fn counters(&self) -> Vec<(&'static str, u64)> {
        let mut out = vec![
            ("seeds", self.seeds),
            ("programs", self.programs),
            ("captures_yielded", self.captures_yielded),
            ("captures_pending", self.captures_pending),
            ("capture_bytes", self.capture_bytes),
            ("genuine_parity", self.genuine_parity),
            ("mutants", self.mutants),
            ("identity_mutants", self.identity_mutants),
            ("rejected_header", self.rejected_header),
            ("rejected_length", self.rejected_length),
            ("rejected_truncated", self.rejected_truncated),
            ("rejected_trailing", self.rejected_trailing),
            ("rejected_limits", self.rejected_limits),
            ("rejected_invalid", self.rejected_invalid),
            ("past_framing", self.past_framing()),
            ("restored", self.restored),
            ("restored_finished", self.restored_finished),
            ("restored_trapped", self.restored_trapped),
            ("restored_bad_bytecode", self.restored_bad_bytecode),
            ("restored_cancelled", self.restored_cancelled),
            ("reencoded", self.reencoded),
            ("reencoded_changed", self.reencoded_changed),
            ("lockstep_slices", self.lockstep_slices),
            ("followups", self.followups),
            ("busy_refusals", self.busy_refusals),
            ("sealed_mutants", self.sealed_mutants),
            ("sealed_rejected_auth", self.sealed_rejected_auth),
            ("sealed_rejected_parse", self.sealed_rejected_parse),
            ("sealed_controls", self.sealed_controls),
            ("sealed_forged", self.sealed_forged),
            ("known_issue_hits", self.known_issue_hits),
            ("vm_runs", self.vm_runs),
        ];
        for (keys, counts) in KIND_KEYS.iter().zip(&self.mrck_kinds) {
            for (&key, &count) in keys.iter().zip(counts) {
                out.push((key, count));
            }
        }
        for (&key, &count) in SEAL_KEYS.iter().zip(&self.seal_kinds) {
            out.push((key, count));
        }
        out
    }

    /// Per-kind table (`kind total/framing/deep/restored`) for test output.
    pub fn kind_table(&self) -> String {
        let mut parts: Vec<String> = KIND_NAMES
            .iter()
            .zip(&self.mrck_kinds)
            .map(|(name, [t, fr, d, r])| format!("{name}={t}/{fr}/{d}/{r}"))
            .collect();
        parts.extend(
            SEAL_KEYS
                .iter()
                .zip(&self.seal_kinds)
                .map(|(name, n)| format!("{name}={n}")),
        );
        parts.join(" ")
    }

    /// Coverage thresholds; call only after merging all shards, and only from
    /// [`crate::workload::MIN_COVERAGE_SEEDS`] seeds on.
    pub fn check_coverage(&self) -> Result<(), String> {
        let checks: [(bool, &str); 18] = [
            (self.captures_yielded > 0, "no yielded checkpoint captured"),
            (self.captures_pending > 0, "no pending checkpoint captured"),
            (self.genuine_parity > 0, "no genuine checkpoint parity run"),
            (self.mutants > 0, "no mutant restored"),
            // At least a quarter of the mutants must reach the deep validation or restore.
            (
                self.past_framing().saturating_mul(4) >= self.mutants,
                "fewer than 25% of mutants got past the outer framing",
            ),
            // At least 2% of the mutants must restore and continue.
            (
                self.restored.saturating_mul(50) >= self.mutants && self.restored > 0,
                "fewer than 2% of mutants restored",
            ),
            (self.restored_finished > 0, "no restored mutant finished"),
            (self.restored_trapped > 0, "no restored mutant trapped"),
            // Long-running forgeries are rare; demand one only from larger runs.
            (
                self.seeds < 100 || self.restored_cancelled > 0,
                "no restored mutant hit the budget",
            ),
            (
                self.reencoded_changed > 0,
                "no non-canonical mutant restored",
            ),
            (
                self.rejected_invalid > 0,
                "no mutant rejected by deep validation",
            ),
            (self.rejected_limits > 0, "no mutant rejected for limits"),
            (self.followups > 0, "no follow-up run after a rejection"),
            (self.busy_refusals > 0, "no busy VM refusal"),
            (self.sealed_mutants > 0, "no sealed mutant"),
            (
                self.sealed_rejected_auth > 0,
                "no sealed mutant failed authentication",
            ),
            (self.sealed_controls > 0, "no sealed control check"),
            (self.sealed_forged > 0, "no resealed forgery check"),
        ];
        let mut missing: Vec<String> = checks
            .iter()
            .filter(|(ok, _)| !ok)
            .map(|(_, what)| String::from(*what))
            .collect();
        for (name, [total, _, deep, restored]) in KIND_NAMES.iter().zip(&self.mrck_kinds) {
            if *total == 0 {
                missing.push(format!("mutation kind `{name}` never ran"));
            } else if deep.saturating_add(*restored) == 0 && !FRAMING_ONLY.contains(name) {
                missing.push(format!("mutation kind `{name}` never got past the framing"));
            }
        }
        for (name, n) in SEAL_KEYS.iter().zip(&self.seal_kinds) {
            if *n == 0 {
                missing.push(format!("envelope mutation kind `{name}` never ran"));
            }
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(missing.join("; "))
        }
    }

    fn record(&mut self, failure: DstFailure) {
        if KNOWN_ISSUES
            .iter()
            .any(|issue| failure.message.contains(issue.symptom))
        {
            bump(&mut self.known_issue_hits);
        } else {
            self.failures.push(failure);
        }
    }
}

// ---------------------------------------------------------------------------------------
// MRCK parsing and encoding
// ---------------------------------------------------------------------------------------

const OFF_TOTAL_LEN: usize = 12;
const OFF_DIGEST: usize = 16;
const OFF_FRAME_COUNT: usize = 88;

fn u32_of(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn usize_of(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

fn u64_of(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// A checkpoint value, by tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Val {
    Unit,
    Bool(u8),
    Int(i64),
    Float(u64),
    Str(u32),
    Empty(u16, u8),
    Ref(u32),
    /// An unknown tag with no payload.
    Raw(u8),
}

/// A heap object with every field the five object tags use, so a tag can change in place.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Obj {
    tag: u8,
    type_id: u16,
    variant: u8,
    /// Encoded instead of the real length when set.
    declared: Option<u32>,
    bytes: Vec<u8>,
    /// List items, record or variant fields, or map entries flattened as key, value.
    vals: Vec<Val>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrameRec {
    func: u32,
    pc: u32,
    stack_len: u32,
}

/// A parsed `MRCK` checkpoint.
#[derive(Debug, Clone)]
struct Ck {
    header: [u8; CHECKPOINT_HEADER_LEN],
    fuel_limit: u64,
    fuel_used: u64,
    mem_limit: u64,
    mem_peak: u64,
    depth_limit: u32,
    export_idx: u32,
    frames: Vec<FrameRec>,
    objects: Vec<Obj>,
    /// Per frame: locals, then operand stack.
    values: Vec<(Vec<Val>, Vec<Val>)>,
    /// The raw pending section (empty when no host call is pending).
    pending: Vec<u8>,
}

struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.rest.split_at_checked(n)?;
        self.rest = tail;
        Some(head)
    }

    fn arr<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, tail) = self.rest.split_first_chunk::<N>()?;
        self.rest = tail;
        Some(*head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.arr::<1>().map(|[b]| b)
    }

    fn u16(&mut self) -> Option<u16> {
        self.arr().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.arr().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.arr().map(u64::from_le_bytes)
    }

    fn val(&mut self) -> Option<Val> {
        Some(match self.u8()? {
            0 => Val::Unit,
            1 => Val::Bool(self.u8()?),
            2 => Val::Int(i64::from_le_bytes(self.arr()?)),
            3 => Val::Float(self.u64()?),
            4 => Val::Str(self.u32()?),
            5 => Val::Empty(self.u16()?, self.u8()?),
            6 => Val::Ref(self.u32()?),
            _ => return None,
        })
    }

    fn vals(&mut self, n: usize) -> Option<Vec<Val>> {
        if n > self.rest.len() {
            return None;
        }
        (0..n).map(|_| self.val()).collect()
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_val(out: &mut Vec<u8>, v: Val) {
    match v {
        Val::Unit => out.push(0),
        Val::Bool(b) => out.extend_from_slice(&[1, b]),
        Val::Int(n) => {
            out.push(2);
            out.extend_from_slice(&n.to_le_bytes());
        }
        Val::Float(bits) => {
            out.push(3);
            put_u64(out, bits);
        }
        Val::Str(idx) => {
            out.push(4);
            put_u32(out, idx);
        }
        Val::Empty(type_id, variant) => {
            out.push(5);
            put_u16(out, type_id);
            out.push(variant);
        }
        Val::Ref(idx) => {
            out.push(6);
            put_u32(out, idx);
        }
        Val::Raw(tag) => out.push(tag),
    }
}

fn put_vals(out: &mut Vec<u8>, vals: &[Val]) {
    for &v in vals {
        put_val(out, v);
    }
}

fn put_obj(out: &mut Vec<u8>, obj: &Obj) {
    out.push(obj.tag);
    let items = u32_of(obj.vals.len());
    match obj.tag {
        0 => {
            put_u32(out, obj.declared.unwrap_or_else(|| u32_of(obj.bytes.len())));
            out.extend_from_slice(&obj.bytes);
        }
        1 => {
            put_u32(out, obj.declared.unwrap_or(items));
            put_vals(out, &obj.vals);
        }
        2 => {
            put_u32(
                out,
                obj.declared
                    .unwrap_or_else(|| items.checked_div(2).unwrap_or(0)),
            );
            put_vals(out, &obj.vals);
        }
        3 => {
            put_u16(out, obj.type_id);
            put_u32(out, obj.declared.unwrap_or(items));
            put_vals(out, &obj.vals);
        }
        4 => {
            put_u16(out, obj.type_id);
            out.push(obj.variant);
            put_u32(out, obj.declared.unwrap_or(items));
            put_vals(out, &obj.vals);
        }
        _ => {}
    }
}

fn parse_obj(c: &mut Cursor<'_>) -> Option<Obj> {
    let tag = c.u8()?;
    let mut obj = Obj {
        tag,
        type_id: 0,
        variant: 0,
        declared: None,
        bytes: Vec::new(),
        vals: Vec::new(),
    };
    match tag {
        0 => {
            let n = usize_of(c.u32()?);
            obj.bytes = c.take(n)?.to_vec();
        }
        1 => {
            let n = usize_of(c.u32()?);
            obj.vals = c.vals(n)?;
        }
        2 => {
            let n = usize_of(c.u32()?);
            obj.vals = c.vals(n.checked_mul(2)?)?;
        }
        3 => {
            obj.type_id = c.u16()?;
            let n = usize_of(c.u32()?);
            obj.vals = c.vals(n)?;
        }
        4 => {
            obj.type_id = c.u16()?;
            obj.variant = c.u8()?;
            let n = usize_of(c.u32()?);
            obj.vals = c.vals(n)?;
        }
        _ => return None,
    }
    Some(obj)
}

fn local_count(program: &Program, func: u32) -> Option<usize> {
    program
        .funcs
        .get(usize_of(func))
        .map(|f| usize_of(f.local_count))
}

impl Ck {
    fn parse(program: &Program, bytes: &[u8]) -> Option<Self> {
        let mut c = Cursor { rest: bytes };
        let header = c.arr::<CHECKPOINT_HEADER_LEN>()?;
        let fuel_limit = c.u64()?;
        let fuel_used = c.u64()?;
        let mem_limit = c.u64()?;
        let mem_peak = c.u64()?;
        let depth_limit = c.u32()?;
        let export_idx = c.u32()?;
        let frame_count = usize_of(c.u32()?);
        let mut frames = Vec::new();
        for _ in 0..frame_count {
            frames.push(FrameRec {
                func: c.u32()?,
                pc: c.u32()?,
                stack_len: c.u32()?,
            });
        }
        let object_count = usize_of(c.u32()?);
        let mut objects = Vec::new();
        for _ in 0..object_count {
            objects.push(parse_obj(&mut c)?);
        }
        let mut values = Vec::new();
        for frame in &frames {
            let locals = c.vals(local_count(program, frame.func)?)?;
            let stack = c.vals(usize_of(frame.stack_len))?;
            values.push((locals, stack));
        }
        Some(Self {
            header,
            fuel_limit,
            fuel_used,
            mem_limit,
            mem_peak,
            depth_limit,
            export_idx,
            frames,
            objects,
            values,
            pending: c.rest.to_vec(),
        })
    }

    /// Encode, patching `total_len` to the real length when `fix_len` is set.
    fn encode(&self, fix_len: bool) -> Vec<u8> {
        let mut out = self.header.to_vec();
        for v in [
            self.fuel_limit,
            self.fuel_used,
            self.mem_limit,
            self.mem_peak,
        ] {
            put_u64(&mut out, v);
        }
        put_u32(&mut out, self.depth_limit);
        put_u32(&mut out, self.export_idx);
        put_u32(&mut out, u32_of(self.frames.len()));
        for f in &self.frames {
            put_u32(&mut out, f.func);
            put_u32(&mut out, f.pc);
            put_u32(&mut out, f.stack_len);
        }
        put_u32(&mut out, u32_of(self.objects.len()));
        for obj in &self.objects {
            put_obj(&mut out, obj);
        }
        for (locals, stack) in &self.values {
            put_vals(&mut out, locals);
            put_vals(&mut out, stack);
        }
        out.extend_from_slice(&self.pending);
        if fix_len {
            fix_total_len(&mut out);
        }
        out
    }

    fn flags(&self) -> u16 {
        u16::from_le_bytes([
            self.header.get(10).copied().unwrap_or(0),
            self.header.get(11).copied().unwrap_or(0),
        ])
    }

    fn set_flags(&mut self, flags: u16) {
        if let Some(dst) = self.header.get_mut(10..12) {
            dst.copy_from_slice(&flags.to_le_bytes());
        }
    }

    fn digest(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        if let Some(src) = self.header.get(OFF_DIGEST..CHECKPOINT_HEADER_LEN) {
            out.copy_from_slice(src);
        }
        out
    }

    fn set_digest(&mut self, digest: &[u8; 32]) {
        if let Some(dst) = self.header.get_mut(OFF_DIGEST..CHECKPOINT_HEADER_LEN) {
            dst.copy_from_slice(digest);
        }
    }

    /// Every value slot: object fields first, then frame locals and stacks.
    fn slots(&self) -> Vec<Slot> {
        let mut out = Vec::new();
        for (i, obj) in self.objects.iter().enumerate() {
            out.extend((0..obj.vals.len()).map(|j| Slot::Obj(i, j)));
        }
        for (f, (locals, stack)) in self.values.iter().enumerate() {
            out.extend((0..locals.len()).map(|j| Slot::Local(f, j)));
            out.extend((0..stack.len()).map(|j| Slot::Stack(f, j)));
        }
        out
    }

    fn slot(&self, slot: Slot) -> Option<Val> {
        match slot {
            Slot::Obj(i, j) => self.objects.get(i)?.vals.get(j).copied(),
            Slot::Local(f, j) => self.values.get(f)?.0.get(j).copied(),
            Slot::Stack(f, j) => self.values.get(f)?.1.get(j).copied(),
        }
    }

    fn slot_mut(&mut self, slot: Slot) -> Option<&mut Val> {
        match slot {
            Slot::Obj(i, j) => self.objects.get_mut(i)?.vals.get_mut(j),
            Slot::Local(f, j) => self.values.get_mut(f)?.0.get_mut(j),
            Slot::Stack(f, j) => self.values.get_mut(f)?.1.get_mut(j),
        }
    }

    /// Slots whose value satisfies `pred`.
    fn slots_where(&self, pred: impl Fn(Val) -> bool) -> Vec<Slot> {
        self.slots()
            .into_iter()
            .filter(|&s| self.slot(s).is_some_and(&pred))
            .collect()
    }

    /// Rewrite every heap reference through `f`.
    fn map_refs(&mut self, f: impl Fn(u32) -> u32) {
        let all = self
            .objects
            .iter_mut()
            .flat_map(|o| o.vals.iter_mut())
            .chain(
                self.values
                    .iter_mut()
                    .flat_map(|(l, s)| l.iter_mut().chain(s.iter_mut())),
            );
        for v in all {
            if let Val::Ref(idx) = v {
                *idx = f(*idx);
            }
        }
    }

    /// Resize frame `f`'s locals to `func`'s local count, padding with `Int(0)`.
    fn fit_locals(&mut self, program: &Program, f: usize, func: u32) {
        let want = local_count(program, func).unwrap_or(0).min(4096);
        if let Some((locals, _)) = self.values.get_mut(f) {
            locals.resize(want, Val::Int(0));
        }
    }
}

fn fix_total_len(bytes: &mut [u8]) {
    let len = u32_of(bytes.len());
    if let Some(dst) = bytes.get_mut(OFF_TOTAL_LEN..OFF_TOTAL_LEN.saturating_add(4)) {
        dst.copy_from_slice(&len.to_le_bytes());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Obj(usize, usize),
    Local(usize, usize),
    Stack(usize, usize),
}

impl fmt::Display for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Obj(i, j) => write!(f, "object[{i}].vals[{j}]"),
            Self::Local(fr, j) => write!(f, "frame[{fr}].local[{j}]"),
            Self::Stack(fr, j) => write!(f, "frame[{fr}].stack[{j}]"),
        }
    }
}

// ---------------------------------------------------------------------------------------
// MRCK mutations
// ---------------------------------------------------------------------------------------

/// One mutated checkpoint ready to restore.
struct Mutant {
    kind: Kind,
    desc: String,
    bytes: Vec<u8>,
    /// Index of the program to restore over (differs from the capture's for transplants).
    target: usize,
    max: Limits,
}

/// What mutations may consult besides the checkpoint itself.
struct MutCtx<'a> {
    program: &'a Program,
    own: usize,
    /// Digest and `main` export index of every program of the seed.
    others: &'a [([u8; 32], Option<u32>)],
}

const INTERESTING_U8: [u8; 6] = [0, 1, 0x7F, 0x80, 0xFE, 0xFF];

const fn interesting_i64(rng: &mut Rng, old: i64) -> i64 {
    match rng.below(9) {
        0 => 0,
        1 => 1,
        2 => -1,
        3 => i64::MIN,
        4 => i64::MAX,
        5 => old.wrapping_add(1),
        6 => old.wrapping_sub(1),
        7 => old.wrapping_mul(1000),
        _ => i64::from_le_bytes(rng.next_u64().to_le_bytes()),
    }
}

fn interesting_u64(rng: &mut Rng, old: u64) -> u64 {
    match rng.below(7) {
        0 => 0,
        1 => u64::MAX,
        2 => old.saturating_add(1),
        3 => old.saturating_sub(1),
        4 => old.checked_div(2).unwrap_or(0),
        5 => old.saturating_mul(2),
        _ => rng.next_u64(),
    }
}

fn interesting_u32(rng: &mut Rng, old: u32) -> u32 {
    match rng.below(6) {
        0 => 0,
        1 => u32::MAX,
        2 => old.saturating_add(1),
        3 => old.saturating_sub(1),
        4 => old.saturating_add(u32::try_from(rng.below(64)).unwrap_or(0)),
        _ => u32::try_from(rng.below(1 << 20)).unwrap_or(0),
    }
}

fn float_bits(rng: &mut Rng) -> (u64, &'static str) {
    let table: [(u64, &'static str); 12] = [
        (f64::NAN.to_bits(), "NaN"),
        (0x7FF0_0000_0000_0001, "signalling NaN"),
        (0xFFF8_0000_0000_0000, "negative NaN"),
        (f64::INFINITY.to_bits(), "+inf"),
        (f64::NEG_INFINITY.to_bits(), "-inf"),
        ((-0.0f64).to_bits(), "-0.0"),
        (0, "+0.0"),
        (1, "smallest subnormal"),
        (f64::MAX.to_bits(), "MAX"),
        (f64::MIN_POSITIVE.to_bits(), "MIN_POSITIVE"),
        (1.5f64.to_bits(), "1.5"),
        ((-2.25f64).to_bits(), "-2.25"),
    ];
    let i = rng.below_usize(table.len());
    table.get(i).copied().unwrap_or((0, "+0.0"))
}

/// One past the largest nominal type id of `program` (`Option`, `Result`, then user types).
fn type_id_span(program: &Program) -> usize {
    usize::from(USER_TYPE_START).saturating_add(program.types.defs().len())
}

/// A random value of a kind different from `old`.
fn other_value(rng: &mut Rng, old: Val, ck: &Ck, program: &Program) -> Val {
    for _ in 0..8 {
        let v = match rng.below(9) {
            0 => Val::Unit,
            1 => Val::Bool(rng.pick(&[0, 1, 2, 0xFF], 0)),
            2 => Val::Int(interesting_i64(rng, 0)),
            3 => Val::Float(float_bits(rng).0),
            4 => Val::Str(u32_of(
                rng.below_usize(program.strings.len().saturating_add(1)),
            )),
            5 => Val::Empty(
                u16::try_from(rng.below_usize(type_id_span(program))).unwrap_or(0),
                rng.pick(&[0, 1, 2], 0),
            ),
            6 => Val::Ref(u32_of(rng.below_usize(ck.objects.len().max(1)))),
            7 => Val::Raw(u8::try_from(rng.below(249)).unwrap_or(0).saturating_add(7)),
            _ => Val::Ref(u32_of(ck.objects.len())),
        };
        if std::mem::discriminant(&v) != std::mem::discriminant(&old) {
            return v;
        }
    }
    Val::Unit
}

fn pick_slot(rng: &mut Rng, slots: &[Slot]) -> Option<Slot> {
    slots.get(rng.below_usize(slots.len())).copied()
}

/// Prefer a slot matching `pred`; otherwise any slot.
fn pick_slot_pref(rng: &mut Rng, ck: &Ck, pred: impl Fn(Val) -> bool) -> Option<Slot> {
    let preferred = ck.slots_where(pred);
    if !preferred.is_empty() && rng.chance(85) {
        return pick_slot(rng, &preferred);
    }
    pick_slot(rng, &ck.slots())
}

fn set_slot(ck: &mut Ck, slot: Slot, v: Val) -> String {
    let old = ck.slot(slot);
    if let Some(dst) = ck.slot_mut(slot) {
        *dst = v;
    }
    format!("{slot} {old:?} -> {v:?}")
}

/// Byte region a byte-level mutation targets: half the time past the header.
fn byte_pos(rng: &mut Rng, len: usize) -> usize {
    if len > CHECKPOINT_HEADER_LEN && rng.chance(50) {
        CHECKPOINT_HEADER_LEN
            .saturating_add(rng.below_usize(len.saturating_sub(CHECKPOINT_HEADER_LEN)))
    } else {
        rng.below_usize(len)
    }
}

fn mutate_bytes(kind: Kind, genuine: &[u8], rng: &mut Rng) -> (Vec<u8>, String) {
    let mut bytes = genuine.to_vec();
    let mut desc = String::new();
    match kind {
        Kind::BitFlip => {
            for _ in 0..=rng.below(3) {
                let pos = byte_pos(rng, bytes.len());
                let bit = u32::try_from(rng.below(8)).unwrap_or(0);
                if let Some(b) = bytes.get_mut(pos) {
                    *b ^= 1u8.wrapping_shl(bit);
                }
                let _ = write!(desc, "flip byte {pos} bit {bit}; ");
            }
        }
        Kind::ByteSet => {
            for _ in 0..=rng.below(2) {
                let pos = byte_pos(rng, bytes.len());
                let v = if rng.chance(70) {
                    rng.pick(&INTERESTING_U8, 0)
                } else {
                    u8::try_from(rng.below(256)).unwrap_or(0)
                };
                if let Some(b) = bytes.get_mut(pos) {
                    *b = v;
                }
                let _ = write!(desc, "byte {pos} = {v:#04x}; ");
            }
        }
        Kind::Truncate => {
            let cut = if rng.chance(20) {
                rng.below_usize(CHECKPOINT_HEADER_LEN.min(bytes.len()))
            } else if rng.chance(50) {
                bytes
                    .len()
                    .saturating_sub(rng.below_usize(8).saturating_add(1))
            } else {
                byte_pos(rng, bytes.len())
            };
            bytes.truncate(cut);
            desc = format!("truncate to {cut} of {}", genuine.len());
        }
        _ => {
            let n = rng.below_usize(16).saturating_add(1);
            for _ in 0..n {
                bytes.push(u8::try_from(rng.below(256)).unwrap_or(0));
            }
            desc = format!("append {n} bytes");
        }
    }
    if rng.chance(50) && bytes.len() >= OFF_TOTAL_LEN.saturating_add(4) {
        fix_total_len(&mut bytes);
        desc.push_str(" (total_len fixed)");
    }
    (bytes, desc)
}

/// A structural edit of `ck`; returns a description. May also lower the host ceilings.
#[allow(clippy::too_many_lines)] // one arm per mutation family keeps the families side by side
fn mutate_struct(
    kind: Kind,
    ck: &mut Ck,
    ctx: &MutCtx<'_>,
    max: &mut Limits,
    target: &mut usize,
    rng: &mut Rng,
) -> String {
    let program = ctx.program;
    match kind {
        Kind::Header => {
            let field = rng.below(6);
            let h = &mut ck.header;
            match field {
                0 => {
                    let i = rng.below_usize(4);
                    if let Some(b) = h.get_mut(i) {
                        *b ^= 0x20;
                    }
                    format!("magic byte {i} ^= 0x20")
                }
                1..=3 => {
                    let off: usize = match field {
                        1 => 4,
                        2 => 6,
                        _ => 8,
                    };
                    let v: u16 = rng.pick(&[0, 2, 3, u16::MAX], 2);
                    if let Some(dst) = h.get_mut(off..off.saturating_add(2)) {
                        dst.copy_from_slice(&v.to_le_bytes());
                    }
                    format!("header u16 at {off} = {v}")
                }
                4 => {
                    let old = ck.flags();
                    let flags = if rng.chance(50) {
                        old ^ 1
                    } else {
                        old | 1u16.wrapping_shl(
                            u32::try_from(rng.below(15)).unwrap_or(0).saturating_add(1),
                        )
                    };
                    ck.set_flags(flags);
                    format!("flags {old:#x} -> {flags:#x}")
                }
                _ => {
                    let old = u32::from_le_bytes([
                        h.get(12).copied().unwrap_or(0),
                        h.get(13).copied().unwrap_or(0),
                        h.get(14).copied().unwrap_or(0),
                        h.get(15).copied().unwrap_or(0),
                    ]);
                    let v = interesting_u32(rng, old);
                    if let Some(dst) = h.get_mut(OFF_TOTAL_LEN..OFF_DIGEST) {
                        dst.copy_from_slice(&v.to_le_bytes());
                    }
                    format!("total_len {old} -> {v} (kept)")
                }
            }
        }
        Kind::Digest => {
            let mut d = ck.digest();
            let i = rng.below_usize(32);
            if let Some(b) = d.get_mut(i) {
                *b ^= 1u8.wrapping_shl(u32::try_from(rng.below(8)).unwrap_or(0));
            }
            ck.set_digest(&d);
            format!("digest byte {i} flipped")
        }
        Kind::Limits => match rng.below(6) {
            0 => {
                let old = ck.fuel_limit;
                ck.fuel_limit = match rng.below(5) {
                    0 => max.fuel.saturating_add(1).saturating_add(rng.below(1000)),
                    1 => u64::MAX,
                    2 => ck.fuel_used,
                    3 => ck.fuel_used.saturating_add(rng.below(64)),
                    _ => ck.fuel_limit.checked_div(2).unwrap_or(0),
                };
                format!("fuel_limit {old} -> {}", ck.fuel_limit)
            }
            1 => {
                let old = ck.mem_limit;
                ck.mem_limit = match rng.below(5) {
                    0 => max.memory_bytes.saturating_add(1),
                    1 => MAX_RUN_MEMORY_BYTES.saturating_add(1),
                    2 => u64::MAX,
                    3 => ck.mem_peak,
                    _ => ck.mem_peak.saturating_sub(1),
                };
                format!("mem_limit {old} -> {}", ck.mem_limit)
            }
            2 => {
                let old = ck.depth_limit;
                let frames = u32_of(ck.frames.len());
                ck.depth_limit = match rng.below(6) {
                    0 => max.call_depth.saturating_add(1),
                    1 => MAX_CALL_DEPTH.saturating_add(1),
                    2 => u32::MAX,
                    3 => frames,
                    4 => frames.saturating_sub(1),
                    _ => 0,
                };
                format!("call_depth_limit {old} -> {}", ck.depth_limit)
            }
            3 => {
                max.fuel = ck.fuel_limit.saturating_sub(1);
                format!("host fuel ceiling lowered to {}", max.fuel)
            }
            4 => {
                max.memory_bytes = ck.mem_limit.saturating_sub(1);
                format!("host memory ceiling lowered to {}", max.memory_bytes)
            }
            _ => {
                max.call_depth = ck.depth_limit.saturating_sub(1);
                format!("host call depth ceiling lowered to {}", max.call_depth)
            }
        },
        Kind::Counters => {
            if rng.chance(50) {
                let old = ck.fuel_used;
                ck.fuel_used = match rng.below(4) {
                    0 => ck.fuel_limit,
                    1 => ck.fuel_limit.saturating_add(1),
                    2 => ck.fuel_limit.saturating_sub(rng.below(32)),
                    _ => interesting_u64(rng, old),
                };
                format!("fuel_used {old} -> {}", ck.fuel_used)
            } else {
                let old = ck.mem_peak;
                ck.mem_peak = match rng.below(4) {
                    0 => ck.mem_limit,
                    1 => ck.mem_limit.saturating_add(1),
                    2 => old.saturating_sub(rng.below(64).saturating_add(1)),
                    _ => interesting_u64(rng, old),
                };
                format!("mem_peak {old} -> {}", ck.mem_peak)
            }
        }
        Kind::Export => {
            let funcs = program.funcs.len();
            let old = ck.export_idx;
            let new = match rng.below(4) {
                0 => u32_of(rng.below_usize(funcs)),
                1 => u32_of(funcs),
                2 => u32::MAX,
                _ => old.wrapping_add(1),
            };
            ck.export_idx = new;
            if rng.chance(50) {
                if let Some(root) = ck.frames.first_mut() {
                    root.func = new;
                }
                ck.fit_locals(program, 0, new);
                format!("export_idx and root frame {old} -> {new} (locals fitted)")
            } else {
                format!("export_idx {old} -> {new}")
            }
        }
        Kind::FrameField => {
            let f = rng.below_usize(ck.frames.len());
            let Some(&old) = ck.frames.get(f) else {
                return String::from("no frame");
            };
            match rng.below(3) {
                0 => {
                    let func = if rng.chance(70) {
                        u32_of(rng.below_usize(program.funcs.len()))
                    } else {
                        interesting_u32(rng, old.func)
                    };
                    if let Some(fr) = ck.frames.get_mut(f) {
                        fr.func = func;
                    }
                    if rng.chance(70) {
                        ck.fit_locals(program, f, func);
                        format!("frame[{f}].func {} -> {func} (locals fitted)", old.func)
                    } else {
                        format!("frame[{f}].func {} -> {func}", old.func)
                    }
                }
                1 => {
                    let code_len = program
                        .funcs
                        .get(usize_of(old.func))
                        .map_or(0, |d| d.code_len);
                    let pc = match rng.below(6) {
                        0 => old.pc.saturating_add(1),
                        1 => old.pc.saturating_sub(1),
                        2 => 0,
                        3 => code_len.saturating_sub(1),
                        4 => code_len,
                        _ => u32::try_from(rng.below(u64::from(code_len.max(1)))).unwrap_or(0),
                    };
                    if let Some(fr) = ck.frames.get_mut(f) {
                        fr.pc = pc;
                    }
                    format!("frame[{f}].pc {} -> {pc}", old.pc)
                }
                _ => {
                    let grow = rng.chance(50);
                    let consistent = rng.chance(70);
                    let len = if grow {
                        old.stack_len.saturating_add(1)
                    } else {
                        old.stack_len.saturating_sub(1)
                    };
                    if let Some(fr) = ck.frames.get_mut(f) {
                        fr.stack_len = len;
                    }
                    if consistent && let Some((_, stack)) = ck.values.get_mut(f) {
                        stack.resize(usize_of(len), Val::Int(0));
                    }
                    format!(
                        "frame[{f}].stack_len {} -> {len}{}",
                        old.stack_len,
                        if consistent { " (values fitted)" } else { "" }
                    )
                }
            }
        }
        Kind::FrameShape => {
            let n = ck.frames.len();
            match rng.below(5) {
                0 if n > 0 => {
                    ck.frames.pop();
                    ck.values.pop();
                    String::from("remove top frame")
                }
                1 if n > 0 => {
                    ck.frames.remove(0);
                    ck.values.remove(0);
                    String::from("remove root frame")
                }
                2 if n > 0 => {
                    if let (Some(&fr), Some(vals)) = (ck.frames.last(), ck.values.last().cloned()) {
                        ck.frames.push(fr);
                        ck.values.push(vals);
                    }
                    String::from("duplicate top frame")
                }
                3 if n > 1 => {
                    let a = rng.below_usize(n);
                    let b = rng.below_usize(n);
                    ck.frames.swap(a, b);
                    ck.values.swap(a, b);
                    format!("swap frames {a} and {b}")
                }
                _ => {
                    // Lie about the frame count without changing the frames.
                    let old = u32_of(n);
                    let lie = interesting_u32(rng, old);
                    let mut bytes = ck.encode(true);
                    if let Some(dst) =
                        bytes.get_mut(OFF_FRAME_COUNT..OFF_FRAME_COUNT.saturating_add(4))
                    {
                        dst.copy_from_slice(&lie.to_le_bytes());
                    }
                    // Smuggle the patched bytes through `pending` of an empty shell.
                    *ck = raw_shell(bytes);
                    format!("frame count {old} -> {lie}")
                }
            }
        }
        Kind::HeapEdge => mutate_heap_edge(ck, rng),
        Kind::HeapShape => mutate_heap_shape(ck, rng),
        Kind::ObjectField => mutate_object(ck, rng, program),
        Kind::Nesting => {
            let depth = rng.pick(&[2usize, 63, 64, 65, 66, 100], 65);
            let base = u32_of(ck.objects.len());
            let bottom = if !ck.objects.is_empty() && rng.chance(30) {
                vec![Val::Ref(u32_of(rng.below_usize(ck.objects.len())))]
            } else {
                Vec::new()
            };
            for level in 0..depth {
                let vals = if level == 0 {
                    bottom.clone()
                } else {
                    vec![Val::Ref(
                        base.saturating_add(u32_of(level)).saturating_sub(1),
                    )]
                };
                ck.objects.push(Obj {
                    tag: 1,
                    type_id: 0,
                    variant: 0,
                    declared: None,
                    bytes: Vec::new(),
                    vals,
                });
            }
            let top = Val::Ref(base.saturating_add(u32_of(depth)).saturating_sub(1));
            if rng.chance(80) {
                ck.mem_peak = ck.mem_limit;
            }
            let frame_slots: Vec<Slot> = ck
                .slots()
                .into_iter()
                .filter(|s| !matches!(s, Slot::Obj(..)))
                .collect();
            let non_ref: Vec<Slot> = frame_slots
                .iter()
                .copied()
                .filter(|&s| !matches!(ck.slot(s), Some(Val::Ref(_))))
                .collect();
            let slot = if non_ref.is_empty() || rng.chance(20) {
                pick_slot(rng, &frame_slots)
            } else {
                pick_slot(rng, &non_ref)
            };
            let bottom_desc = if bottom.is_empty() { "empty" } else { "shared" };
            let Some(slot) = slot else {
                return format!("unreferenced list chain of depth {depth}");
            };
            let set = set_slot(ck, slot, top);
            format!("list chain of depth {depth} over {bottom_desc} bottom at {set}")
        }
        Kind::Float => {
            let (bits, name) = float_bits(rng);
            let Some(slot) = pick_slot_pref(rng, ck, |v| matches!(v, Val::Float(_))) else {
                return String::from("no slot");
            };
            format!("{} ({name})", set_slot(ck, slot, Val::Float(bits)))
        }
        Kind::MapKeys => mutate_map_keys(ck, rng, program),
        Kind::ValueTag => {
            let Some(slot) = pick_slot(rng, &ck.slots()) else {
                return String::from("no slot");
            };
            let old = ck.slot(slot).unwrap_or(Val::Unit);
            let v = other_value(rng, old, ck, program);
            set_slot(ck, slot, v)
        }
        Kind::IntValue => {
            let Some(slot) = pick_slot_pref(rng, ck, |v| matches!(v, Val::Int(_))) else {
                return String::from("no slot");
            };
            let old = match ck.slot(slot) {
                Some(Val::Int(n)) => n,
                _ => 0,
            };
            let v = Val::Int(interesting_i64(rng, old));
            set_slot(ck, slot, v)
        }
        Kind::ConstStr => {
            let Some(slot) = pick_slot_pref(rng, ck, |v| matches!(v, Val::Str(_))) else {
                return String::from("no slot");
            };
            let n = u32_of(program.strings.len());
            let idx = match rng.below(5) {
                0 => 0,
                1 => n.saturating_sub(1),
                2 => n,
                3 => u32::MAX,
                _ => u32_of(rng.below_usize(program.strings.len().max(1))),
            };
            set_slot(ck, slot, Val::Str(idx))
        }
        Kind::Pending => mutate_pending(ck, rng, program),
        Kind::Transplant => {
            let n = ctx.others.len();
            let mut other = rng.below_usize(n);
            if other == ctx.own {
                other = other.saturating_add(1).checked_rem(n).unwrap_or(0);
            }
            let Some((digest, main)) = ctx.others.get(other) else {
                return String::from("no other program");
            };
            ck.set_digest(digest);
            *target = other;
            if rng.chance(40)
                && let Some(main) = *main
            {
                ck.export_idx = main;
                if let Some(root) = ck.frames.first_mut() {
                    root.func = main;
                }
                format!("transplant onto program {other} with root retargeted to export {main}")
            } else {
                format!("transplant onto program {other}")
            }
        }
        Kind::Teleport => teleport(ck, rng, program),
        Kind::Stacked => {
            let n = rng.below(2).saturating_add(2);
            let mut parts = Vec::new();
            for _ in 0..n {
                let inner = rng.pick(STACKABLE, Kind::ValueTag);
                let name = KIND_NAMES.get(kind_index(inner)).unwrap_or(&"?");
                let d = mutate_struct(inner, ck, ctx, max, target, rng);
                parts.push(format!("[{name}] {d}"));
            }
            parts.join(" + ")
        }
        Kind::BitFlip | Kind::ByteSet | Kind::Truncate | Kind::Extend => String::new(),
    }
}

/// Value-level kinds that `Stacked` combines (none of them replaces the whole checkpoint).
const STACKABLE: &[Kind] = &[
    Kind::Float,
    Kind::ValueTag,
    Kind::IntValue,
    Kind::ConstStr,
    Kind::HeapEdge,
    Kind::MapKeys,
    Kind::ObjectField,
    Kind::Teleport,
    Kind::Counters,
];

/// Move a frame to another point where the verifier says it could be suspended: any
/// reachable pc for a yielded top frame, or another call site of the same callee (or
/// pending extern) for the others. The stack is fitted to the verified height, so many of
/// these restore into a forged but well-formed state with mismatched locals.
fn teleport(ck: &mut Ck, rng: &mut Rng, program: &Program) -> String {
    let n = ck.frames.len();
    if n == 0 {
        return String::from("no frame");
    }
    let top = n.saturating_sub(1);
    let pending = !ck.pending.is_empty();
    let f = if !pending && rng.chance(60) {
        top
    } else {
        rng.below_usize(n)
    };
    let Some(&fr) = ck.frames.get(f) else {
        return String::from("no frame");
    };
    let Some(desc) = program.funcs.get(usize_of(fr.func)) else {
        return String::from("frame function does not exist");
    };
    let Ok(heights) = stack_heights(program, usize_of(fr.func)) else {
        return String::from("frame function fails verification");
    };
    let candidates: Vec<(u32, u32)> = if f == top && !pending {
        heights
            .iter()
            .enumerate()
            .filter_map(|(pc, h)| h.map(|h| (u32_of(pc), h)))
            .collect()
    } else {
        let (op, operand, argc) = if f < top {
            let callee = ck.frames.get(f.saturating_add(1)).map_or(0, |c| c.func);
            let argc = program
                .funcs
                .get(usize_of(callee))
                .map_or(0, |c| c.sig.params.len());
            (Op::Call, callee, argc)
        } else {
            let ext = ck
                .pending
                .get(..4)
                .and_then(|b| <[u8; 4]>::try_from(b).ok())
                .map_or(0, u32::from_le_bytes);
            let argc = program
                .externs
                .get(usize_of(ext))
                .map_or(0, |e| e.sig.params.len());
            (Op::CallHost, ext, argc)
        };
        let argc = u32_of(argc);
        (1..desc.code_len)
            .filter_map(|pc| {
                let call = pc.saturating_sub(1);
                let word = desc
                    .code_start
                    .checked_add(call)
                    .and_then(|i| program.code.get(usize_of(i)))
                    .copied()?;
                if decode_inst(word) != Some((op, operand)) {
                    return None;
                }
                let h = heights.get(usize_of(call)).copied().flatten()?;
                Some((pc, h.checked_sub(argc)?))
            })
            .collect()
    };
    let Some(&(pc, height)) = candidates.get(rng.below_usize(candidates.len())) else {
        return format!("frame[{f}] has no other suspension point");
    };
    let filler = match rng.below(3) {
        0 => Val::Int(0),
        1 => Val::Unit,
        _ => ck
            .slot(pick_slot(rng, &ck.slots()).unwrap_or(Slot::Local(0, 0)))
            .unwrap_or(Val::Unit),
    };
    if let Some(dst) = ck.frames.get_mut(f) {
        dst.pc = pc;
        dst.stack_len = height;
    }
    if let Some((_, stack)) = ck.values.get_mut(f) {
        stack.resize(usize_of(height), filler);
    }
    format!(
        "frame[{f}] pc {} -> {pc}, stack {} -> {height} (filler {filler:?}, {} candidates)",
        fr.pc,
        fr.stack_len,
        candidates.len()
    )
}

/// A shell whose encoding is exactly `bytes` (everything lives in `pending`).
const fn raw_shell(bytes: Vec<u8>) -> Ck {
    Ck {
        header: [0; CHECKPOINT_HEADER_LEN],
        fuel_limit: 0,
        fuel_used: 0,
        mem_limit: 0,
        mem_peak: 0,
        depth_limit: 0,
        export_idx: 0,
        frames: Vec::new(),
        objects: Vec::new(),
        values: Vec::new(),
        pending: bytes,
    }
}

fn is_raw_shell(ck: &Ck) -> bool {
    ck.header == [0; CHECKPOINT_HEADER_LEN] && ck.frames.is_empty() && ck.objects.is_empty()
}

fn mutate_heap_edge(ck: &mut Ck, rng: &mut Rng) -> String {
    let n = u32_of(ck.objects.len());
    let refs = ck.slots_where(|v| matches!(v, Val::Ref(_)));
    match rng.below(6) {
        0 => match pick_slot(rng, &refs) {
            Some(slot) => {
                let v = if rng.chance(50) {
                    n.saturating_add(u32::try_from(rng.below(3)).unwrap_or(0))
                } else {
                    u32::MAX
                };
                format!("dangling: {}", set_slot(ck, slot, Val::Ref(v)))
            }
            None => orphan(ck),
        },
        1 => {
            // Forward or self reference from inside an object (a cycle once followed).
            let inner: Vec<Slot> = refs
                .iter()
                .copied()
                .filter(|s| matches!(s, Slot::Obj(..)))
                .collect();
            match pick_slot(rng, &inner) {
                Some(slot @ Slot::Obj(i, _)) => {
                    let span = ck.objects.len().saturating_sub(i);
                    let to = u32_of(i.saturating_add(rng.below_usize(span)));
                    format!("forward/self: {}", set_slot(ck, slot, Val::Ref(to)))
                }
                _ => orphan(ck),
            }
        }
        2 => match pick_slot(rng, &refs) {
            Some(slot) => {
                let bound = match slot {
                    Slot::Obj(i, _) => i,
                    _ => ck.objects.len(),
                };
                let to = u32_of(rng.below_usize(bound.max(1)));
                format!("redirect: {}", set_slot(ck, slot, Val::Ref(to)))
            }
            None => orphan(ck),
        },
        3 => orphan(ck),
        4 => match pick_slot(rng, &refs) {
            Some(slot) => format!("drop edge: {}", set_slot(ck, slot, Val::Int(0))),
            None => orphan(ck),
        },
        _ => {
            // Share an existing object from a slot that held a non-reference value.
            let plain = ck.slots_where(|v| !matches!(v, Val::Ref(_)));
            match (pick_slot(rng, &plain), ck.objects.is_empty()) {
                (Some(slot), false) => {
                    let bound = match slot {
                        Slot::Obj(i, _) => i,
                        _ => ck.objects.len(),
                    };
                    if bound == 0 {
                        return orphan(ck);
                    }
                    let to = u32_of(rng.below_usize(bound));
                    format!("share: {}", set_slot(ck, slot, Val::Ref(to)))
                }
                _ => orphan(ck),
            }
        }
    }
}

fn orphan(ck: &mut Ck) -> String {
    ck.objects.push(Obj {
        tag: 0,
        type_id: 0,
        variant: 0,
        declared: None,
        bytes: b"orphan".to_vec(),
        vals: Vec::new(),
    });
    String::from("append an unreferenced string object")
}

fn mutate_heap_shape(ck: &mut Ck, rng: &mut Rng) -> String {
    let n = ck.objects.len();
    if n == 0 {
        return orphan(ck);
    }
    match rng.below(4) {
        0 if n > 1 => {
            let a = rng.below_usize(n);
            let b = rng.below_usize(n);
            ck.objects.swap(a, b);
            let (ua, ub) = (u32_of(a), u32_of(b));
            ck.map_refs(|r| {
                if r == ua {
                    ub
                } else if r == ub {
                    ua
                } else {
                    r
                }
            });
            format!("swap objects {a} and {b} with references rewritten")
        }
        1 if n > 1 => {
            let a = rng.below_usize(n);
            let b = rng.below_usize(n);
            ck.objects.swap(a, b);
            format!("swap objects {a} and {b} keeping references")
        }
        2 => {
            // Duplicate object `k` at the end and move one of its references to the copy.
            let k = rng.below_usize(n);
            let Some(copy) = ck.objects.get(k).cloned() else {
                return orphan(ck);
            };
            ck.objects.push(copy);
            let uk = u32_of(k);
            let refs = ck.slots_where(|v| v == Val::Ref(uk));
            let movable: Vec<Slot> = refs
                .into_iter()
                .filter(|s| !matches!(s, Slot::Obj(..)))
                .collect();
            let Some(slot) = pick_slot(rng, &movable) else {
                return format!("duplicate object {k} unreferenced");
            };
            format!(
                "duplicate object {k} and {}",
                set_slot(ck, slot, Val::Ref(u32_of(n)))
            )
        }
        _ => {
            let k = rng.below_usize(n);
            ck.objects.remove(k);
            format!("remove object {k} keeping references")
        }
    }
}

fn mutate_object(ck: &mut Ck, rng: &mut Rng, program: &Program) -> String {
    let n = ck.objects.len();
    if n == 0 {
        return orphan(ck);
    }
    let i = rng.below_usize(n);
    let types = type_id_span(program);
    let Some(obj) = ck.objects.get_mut(i) else {
        return String::from("no object");
    };
    match rng.below(6) {
        0 => {
            let real = if obj.tag == 0 {
                u32_of(obj.bytes.len())
            } else {
                u32_of(obj.vals.len())
            };
            let lie = interesting_u32(rng, real);
            obj.declared = Some(lie);
            format!("object[{i}] (tag {}) length {real} -> {lie}", obj.tag)
        }
        1 => {
            let old = obj.type_id;
            obj.type_id = match rng.below(4) {
                0 => old.wrapping_add(1),
                1 => u16::MAX,
                2 => 0,
                _ => u16::try_from(rng.below_usize(types.saturating_add(2))).unwrap_or(0),
            };
            format!("object[{i}] type id {old} -> {}", obj.type_id)
        }
        2 => {
            let old = obj.variant;
            obj.variant = rng.pick(&[0, 1, 2, old.wrapping_add(1), 0xFF], 0);
            format!("object[{i}] variant {old} -> {}", obj.variant)
        }
        3 => {
            let old = obj.tag;
            obj.tag = if rng.chance(85) {
                u8::try_from(rng.below(5)).unwrap_or(0)
            } else {
                u8::try_from(rng.below(250)).unwrap_or(0).saturating_add(5)
            };
            if obj.tag == 0 && obj.bytes.is_empty() && rng.chance(50) {
                obj.bytes = b"x".to_vec();
            }
            if obj.tag == 2 && obj.vals.len().checked_rem(2) == Some(1) {
                obj.vals.push(Val::Int(0));
            }
            format!("object[{i}] tag {old} -> {}", obj.tag)
        }
        4 if obj.tag == 0 => {
            let pos = rng.below_usize(obj.bytes.len().saturating_add(1));
            let junk: &[u8] = match rng.below(5) {
                0 => &[0xFF],
                1 => &[0xC0, 0x80],
                2 => &[0xED, 0xA0, 0x80],
                3 => &[0xE2, 0x82],
                _ => b"ok",
            };
            let tail = obj.bytes.split_off(pos.min(obj.bytes.len()));
            obj.bytes.extend_from_slice(junk);
            obj.bytes.extend(tail);
            format!("object[{i}] string insert {junk:?} at {pos}")
        }
        _ => {
            if rng.chance(50) || obj.vals.is_empty() {
                let v = obj.vals.first().copied().unwrap_or(Val::Int(7));
                obj.vals.push(v);
                if obj.tag == 2 {
                    obj.vals.push(Val::Int(0));
                }
                format!("object[{i}] (tag {}) grows by one item", obj.tag)
            } else {
                obj.vals.pop();
                if obj.tag == 2 {
                    obj.vals.pop();
                }
                format!("object[{i}] (tag {}) shrinks by one item", obj.tag)
            }
        }
    }
}

fn mutate_map_keys(ck: &mut Ck, rng: &mut Rng, program: &Program) -> String {
    let maps: Vec<usize> = ck
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| o.tag == 2 && o.vals.len() >= 2)
        .map(|(i, _)| i)
        .collect();
    let Some(&m) = maps.get(rng.below_usize(maps.len())) else {
        let Some(slot) = pick_slot(rng, &ck.slots()) else {
            return String::from("no map");
        };
        let old = ck.slot(slot).unwrap_or(Val::Unit);
        let v = other_value(rng, old, ck, program);
        return format!("no map; {}", set_slot(ck, slot, v));
    };
    let list_obj = ck.objects.iter().position(|o| o.tag == 1);
    let Some(obj) = ck.objects.get_mut(m) else {
        return String::from("no map");
    };
    let entries = obj.vals.len().checked_div(2).unwrap_or(0);
    let key = |e: usize| e.saturating_mul(2);
    match rng.below(5) {
        0 if entries >= 2 => {
            let a = rng.below_usize(entries);
            let b = rng.below_usize(entries);
            obj.vals.swap(key(a), key(b));
            format!("map object[{m}] swap keys {a} and {b}")
        }
        1 if entries >= 2 => {
            let a = rng.below_usize(entries.saturating_sub(1));
            let k = obj.vals.get(key(a)).copied().unwrap_or(Val::Unit);
            if let Some(dst) = obj.vals.get_mut(key(a.saturating_add(1))) {
                *dst = k;
            }
            format!("map object[{m}] duplicate key {a}")
        }
        2 => {
            obj.vals.reverse();
            // Reversing flattened pairs swaps keys and values; restore pair order per entry.
            for e in 0..entries {
                let (k, v) = (key(e), key(e).saturating_add(1));
                obj.vals.swap(k, v);
            }
            format!("map object[{m}] entries reversed")
        }
        3 => {
            let e = rng.below_usize(entries);
            let old = obj.vals.get(key(e)).copied().unwrap_or(Val::Unit);
            let new = match old {
                Val::Int(_) => Val::Str(0),
                _ => Val::Int(5),
            };
            if let Some(dst) = obj.vals.get_mut(key(e)) {
                *dst = new;
            }
            format!("map object[{m}] key {e} {old:?} -> {new:?} (mixed kinds)")
        }
        _ => {
            let e = rng.below_usize(entries);
            let new = match (rng.below(4), list_obj) {
                (0, Some(l)) if l < m => Val::Ref(u32_of(l)),
                (1, _) => Val::Float(1.0f64.to_bits()),
                (2, _) => Val::Bool(1),
                _ => Val::Unit,
            };
            let old = obj.vals.get(key(e)).copied().unwrap_or(Val::Unit);
            if let Some(dst) = obj.vals.get_mut(key(e)) {
                *dst = new;
            }
            format!("map object[{m}] key {e} {old:?} -> {new:?} (bad key kind)")
        }
    }
}

/// Encode a zero-ish pending argument of type `ty`.
fn zero_host_arg(out: &mut Vec<u8>, ty: &TypeRef) {
    match ty {
        TypeRef::Unit => out.push(0),
        TypeRef::Bool => out.extend_from_slice(&[1, 0]),
        TypeRef::Int => {
            out.push(2);
            put_u64(out, 0);
        }
        TypeRef::Float => {
            out.push(3);
            put_u64(out, 0);
        }
        TypeRef::String => {
            out.push(4);
            put_u32(out, 0);
        }
        TypeRef::List(_) => {
            out.push(5);
            put_u32(out, 0);
        }
        TypeRef::Map(..) => {
            out.push(6);
            put_u32(out, 0);
        }
        TypeRef::Record(_) => {
            out.push(7);
            put_u32(out, 0);
        }
        TypeRef::Option(_) | TypeRef::Result(..) | TypeRef::Enum(_) => {
            out.extend_from_slice(&[8, 0]);
            put_u32(out, 0);
        }
    }
}

fn mutate_pending(ck: &mut Ck, rng: &mut Rng, program: &Program) -> String {
    if ck.pending.is_empty() {
        // Claim a host call on a yielded checkpoint.
        let n = program.externs.len();
        let ext = rng.below_usize(n.max(1));
        ck.set_flags(ck.flags() | 1);
        let mut p = Vec::new();
        put_u32(&mut p, u32_of(ext));
        if let Some(sig) = program.externs.get(ext) {
            put_u32(&mut p, u32_of(sig.sig.params.len()));
            for ty in &sig.sig.params {
                zero_host_arg(&mut p, ty);
            }
        } else {
            put_u32(&mut p, 0);
        }
        ck.pending = p;
        return format!("claim a pending call to extern {ext} on a yielded checkpoint");
    }
    let p = &mut ck.pending;
    let read_u32 = |p: &[u8], off: usize| {
        p.get(off..off.saturating_add(4))
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            .map_or(0, u32::from_le_bytes)
    };
    let write_u32 = |p: &mut Vec<u8>, off: usize, v: u32| {
        if let Some(dst) = p.get_mut(off..off.saturating_add(4)) {
            dst.copy_from_slice(&v.to_le_bytes());
        }
    };
    match rng.below(8) {
        0 => {
            let old = read_u32(p, 0);
            let v = if rng.chance(50) {
                u32_of(rng.below_usize(program.externs.len().max(1)))
            } else {
                interesting_u32(rng, old)
            };
            write_u32(p, 0, v);
            format!("pending extern {old} -> {v}")
        }
        1 => {
            let old = read_u32(p, 4);
            let v = interesting_u32(rng, old);
            write_u32(p, 4, v);
            format!("pending argc {old} -> {v}")
        }
        2 => {
            let old = p.get(8).copied().unwrap_or(0);
            let v = u8::try_from(rng.below(10)).unwrap_or(0);
            if let Some(b) = p.get_mut(8) {
                *b = v;
            }
            format!("pending first argument tag {old} -> {v}")
        }
        3 => {
            // Rewrite the payload of the first Int argument (a well-formed forgery).
            if p.get(8) == Some(&2) {
                let old = p
                    .get(9..17)
                    .and_then(|s| <[u8; 8]>::try_from(s).ok())
                    .map_or(0, i64::from_le_bytes);
                let v = interesting_i64(rng, old);
                if let Some(dst) = p.get_mut(9..17) {
                    dst.copy_from_slice(&v.to_le_bytes());
                }
                format!("pending first Int argument {old} -> {v}")
            } else {
                let pos = 8usize.saturating_add(rng.below_usize(p.len().saturating_sub(8).max(1)));
                let v = rng.pick(&INTERESTING_U8, 0);
                if let Some(b) = p.get_mut(pos) {
                    *b = v;
                }
                format!("pending byte {pos} = {v:#04x}")
            }
        }
        4 => {
            p.clear();
            String::from("drop the pending section, keep the flag")
        }
        5 => {
            let flags = ck.flags() & !1;
            ck.set_flags(flags);
            String::from("clear the pending flag, keep the section")
        }
        6 => {
            let cut = rng.below_usize(p.len());
            p.truncate(cut);
            format!("truncate the pending section to {cut} bytes")
        }
        _ => {
            let pos = rng.below_usize(p.len());
            let v = rng.pick(&INTERESTING_U8, 0);
            if let Some(b) = p.get_mut(pos) {
                *b = v;
            }
            format!("pending byte {pos} = {v:#04x}")
        }
    }
}

fn pick_kind(rng: &mut Rng) -> Kind {
    rng.pick(KINDS, Kind::BitFlip)
}

fn kind_index(kind: Kind) -> usize {
    KINDS.iter().position(|&k| k == kind).unwrap_or(0)
}

fn make_mutant(
    kind: Kind,
    genuine: &[u8],
    ck: &Ck,
    ctx: &MutCtx<'_>,
    max: Limits,
    rng: &mut Rng,
) -> Mutant {
    if matches!(
        kind,
        Kind::BitFlip | Kind::ByteSet | Kind::Truncate | Kind::Extend
    ) {
        let (bytes, desc) = mutate_bytes(kind, genuine, rng);
        return Mutant {
            kind,
            desc,
            bytes,
            target: ctx.own,
            max,
        };
    }
    let mut work = ck.clone();
    let mut max = max;
    let mut target = ctx.own;
    let mut desc = mutate_struct(kind, &mut work, ctx, &mut max, &mut target, rng);
    let bytes = if is_raw_shell(&work) {
        work.pending
    } else {
        // Header and total_len edits keep the header as written; most others fix the length.
        let fix = !matches!(kind, Kind::Header) && rng.chance(85);
        if !fix {
            desc.push_str(" (total_len kept)");
        }
        work.encode(fix)
    };
    Mutant {
        kind,
        desc,
        bytes,
        target,
        max,
    }
}

// ---------------------------------------------------------------------------------------
// Running
// ---------------------------------------------------------------------------------------

/// A compiled program of one seed with everything the checks need.
struct Subject {
    label: &'static str,
    source: String,
    program: Arc<Program>,
    plan: FastPlan,
    export_idx: u32,
    /// Result of the uninterrupted run (deferred host, one unbounded slice per step).
    reference: Result<Outcome, Trap>,
}

/// A genuine checkpoint.
struct Capture {
    bytes: Vec<u8>,
    pending: Option<PendingCall>,
    /// Where it was taken, for reproducers.
    label: String,
}

impl Capture {
    fn expected_state(&self) -> RestoredState {
        self.pending
            .clone()
            .map_or(RestoredState::Yielded, RestoredState::HostCall)
    }
}

/// Reply to a deferred host call: testhost semantics, or a deterministic `Int` for the
/// rich bases' own externs (all of which return `Int`).
fn reply_for(program: &Program, call: &PendingCall) -> (Result<HostValue, HostError>, u64) {
    let name = usize::try_from(call.extern_idx)
        .ok()
        .and_then(|i| program.externs.get(i))
        .map_or("", |e| e.qualified_name.as_str());
    if name.starts_with("testhost.") {
        return deferred_reply(name, &call.args);
    }
    let weight = call.args.iter().fold(1i64, |acc, arg| {
        let w = match arg {
            HostValue::Int(n) => n.checked_rem(1000).unwrap_or(0),
            HostValue::List(items) => i64::try_from(items.len()).unwrap_or(0),
            HostValue::Map(entries) => i64::try_from(entries.len()).unwrap_or(0),
            HostValue::String(s) => i64::try_from(s.len()).unwrap_or(0),
            HostValue::Bool(b) => i64::from(*b),
            _ => 1,
        };
        acc.wrapping_mul(3).wrapping_add(w)
    });
    (Ok(HostValue::Int(weight)), 0)
}

const fn random_slice(rng: &mut Rng) -> u64 {
    match rng.below(10) {
        0 => u64::MAX,
        1 => 4096,
        _ => rng.below(200).saturating_add(1),
    }
}

/// Continue a run to its end with random slices, answering deferred host calls.
fn finish(
    subject: &Subject,
    vm: &mut Vm,
    state: RestoredState,
    planned: bool,
    rng: &mut Rng,
) -> Result<Result<Outcome, Trap>, String> {
    let program: &Program = &subject.program;
    let mut host = TesthostDispatch::new(program, true);
    if let RestoredState::HostCall(call) = state {
        let (reply, fuel) = reply_for(program, &call);
        if let Err(trap) = vm.provide(program, reply, fuel) {
            return Ok(Err(trap));
        }
    }
    let max_slices = DST_LIMITS.fuel.saturating_add(2);
    let mut slices = 0u64;
    loop {
        slices = slices.saturating_add(1);
        if slices > max_slices {
            return Err(String::from("run made no progress"));
        }
        let slice = random_slice(rng);
        let step = if planned {
            vm.resume_planned(program, &subject.plan, &mut host, slice)
        } else {
            vm.resume(program, &mut host, slice)
        };
        match step {
            Ok(Step::Done(outcome)) => return Ok(Ok(outcome)),
            Err(trap) => return Ok(Err(trap)),
            Ok(Step::Yielded) => {}
            Ok(Step::HostCall(call)) => {
                let (reply, fuel) = reply_for(program, &call);
                if let Err(trap) = vm.provide(program, reply, fuel) {
                    return Ok(Err(trap));
                }
            }
        }
    }
}

fn ensure_idle(vm: &Vm, what: &str) -> Result<(), String> {
    if vm.is_suspended() || vm.live_objects() != 0 || vm.live_bytes() != 0 {
        return Err(format!(
            "{what}: VM not idle and empty (suspended={}, objects={}, bytes={})",
            vm.is_suspended(),
            vm.live_objects(),
            vm.live_bytes()
        ));
    }
    Ok(())
}

/// Uniform reservoir sample (algorithm R) of up to `RESERVOIR` suspension points; only the
/// chosen points are snapshotted.
#[derive(Default)]
struct Reservoir {
    pool: Vec<Capture>,
    seen: usize,
}

impl Reservoir {
    /// Count one more suspension point and return the slot it should fill, if any.
    fn offer(&mut self, rng: &mut Rng) -> Option<usize> {
        self.seen = self.seen.saturating_add(1);
        if self.pool.len() < RESERVOIR {
            Some(self.pool.len())
        } else {
            Some(rng.below_usize(self.seen)).filter(|&j| j < RESERVOIR)
        }
    }

    fn put(&mut self, slot: usize, capture: Capture) {
        match self.pool.get_mut(slot) {
            Some(dst) => *dst = capture,
            None => self.pool.push(capture),
        }
    }
}

/// Run the subject once from the start, capturing reservoir-sampled checkpoints.
fn capture_run(
    subject: &Subject,
    rng: &mut Rng,
    stats: &mut Workload6Stats,
) -> Result<Vec<Capture>, String> {
    let program: &Program = &subject.program;
    let mut vm = Vm::new();
    let mut host = TesthostDispatch::new(program, true);
    let mut yielded = Reservoir::default();
    let mut pending = Reservoir::default();
    bump(&mut stats.vm_runs);
    if let Err(trap) = vm.start(program, subject.export_idx, &[], DST_LIMITS) {
        return if Err(trap) == subject.reference {
            Ok(Vec::new())
        } else {
            Err(String::from("start trapped unlike the reference run"))
        };
    }
    let mut take =
        |vm: &Vm, call: Option<&PendingCall>, rng: &mut Rng, step: u64| -> Result<(), String> {
            let pool = if call.is_some() {
                &mut pending
            } else {
                &mut yielded
            };
            let Some(slot) = pool.offer(rng) else {
                return Ok(());
            };
            let bytes = vm
                .snapshot(program, call)
                .map_err(|e| format!("snapshot of a genuine suspension failed: {e}"))?;
            let fuel = vm.stats().fuel_used;
            let label = call.map_or_else(
                || format!("yielded after step {step} at fuel {fuel}"),
                |c| {
                    format!(
                        "pending extern {} after step {step} at fuel {fuel}",
                        c.extern_idx
                    )
                },
            );
            let capture = Capture {
                bytes,
                pending: call.cloned(),
                label,
            };
            pool.put(slot, capture);
            Ok(())
        };
    if rng.chance(30) {
        take(&vm, None, rng, 0)?;
    }
    let max_slices = DST_LIMITS.fuel.saturating_add(2);
    let mut steps = 0u64;
    let out = loop {
        steps = steps.saturating_add(1);
        if steps > max_slices {
            return Err(String::from("capture run made no progress"));
        }
        let slice = if rng.chance(5) {
            u64::MAX
        } else {
            rng.below(120).saturating_add(1)
        };
        match vm.resume(program, &mut host, slice) {
            Ok(Step::Done(outcome)) => break Ok(outcome),
            Err(trap) => break Err(trap),
            Ok(Step::Yielded) => take(&vm, None, rng, steps)?,
            Ok(Step::HostCall(call)) => {
                take(&vm, Some(&call), rng, steps)?;
                let (reply, fuel) = reply_for(program, &call);
                if let Err(trap) = vm.provide(program, reply, fuel) {
                    break Err(trap);
                }
            }
        }
    };
    ensure_idle(&vm, "capture run")?;
    if out != subject.reference {
        return Err(format!(
            "sliced capture run differs from the uninterrupted run:\n  sliced:    {out:?}\n  \
             reference: {:?}",
            subject.reference
        ));
    }
    add(&mut stats.captures_yielded, u64_of(yielded.pool.len()));
    add(&mut stats.captures_pending, u64_of(pending.pool.len()));
    let mut all = yielded.pool;
    all.extend(pending.pool);
    for c in &all {
        add(&mut stats.capture_bytes, u64_of(c.bytes.len()));
    }
    Ok(all)
}

/// A genuine checkpoint must restore, re-encode identically, and finish like the reference.
fn check_genuine(
    subject: &Subject,
    capture: &Capture,
    rng: &mut Rng,
    stats: &mut Workload6Stats,
) -> Result<(), String> {
    let program: &Program = &subject.program;
    let mut vm = Vm::new();
    let thawed = vm
        .restore(program, &capture.bytes, DST_LIMITS)
        .map_err(|e| format!("genuine checkpoint rejected: {e}"))?;
    if thawed != capture.expected_state() {
        return Err(format!("genuine checkpoint restored as {thawed:?}"));
    }
    let again = vm
        .snapshot(program, capture.pending.as_ref())
        .map_err(|e| format!("re-snapshot of a genuine restore failed: {e}"))?;
    if again != capture.bytes {
        return Err(String::from(
            "genuine checkpoint does not re-encode identically",
        ));
    }
    let planned = rng.chance(50);
    bump(&mut stats.vm_runs);
    let out = finish(subject, &mut vm, thawed, planned, rng)?;
    ensure_idle(&vm, "genuine continuation")?;
    if out != subject.reference {
        return Err(format!(
            "genuine checkpoint (planned={planned}) finished differently:\n  restored:  \
             {out:?}\n  reference: {:?}",
            subject.reference
        ));
    }
    bump(&mut stats.genuine_parity);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Header,
    Length,
    Truncated,
    Trailing,
    Limits,
    Invalid,
}

fn stage_of(e: &CheckpointError) -> Option<Stage> {
    Some(match e {
        CheckpointError::BadMagic
        | CheckpointError::UnsupportedVersion(_)
        | CheckpointError::FuelScheduleMismatch(_)
        | CheckpointError::BuiltinTableMismatch(_)
        | CheckpointError::ProgramMismatch => Stage::Header,
        CheckpointError::Invalid(m) if m.starts_with("unknown flags") => Stage::Header,
        CheckpointError::LengthMismatch { .. } => Stage::Length,
        CheckpointError::Truncated => Stage::Truncated,
        CheckpointError::TrailingBytes => Stage::Trailing,
        CheckpointError::LimitExceeded(_) => Stage::Limits,
        CheckpointError::Invalid(_) => Stage::Invalid,
        CheckpointError::NotSuspended
        | CheckpointError::PendingMismatch
        | CheckpointError::Busy
        | CheckpointError::TooLarge => return None,
    })
}

/// Per-capture VMs and context reused across that capture's mutants.
struct Bench<'a> {
    subjects: &'a [Subject],
    own: usize,
    capture: &'a Capture,
    /// A VM reused across mutants; rejected restores must leave it untouched.
    probe: Vm,
    /// A VM holding the genuine restored run; every restore into it must be refused.
    busy: Vm,
}

const fn within(stats: morrow::RunStats, lim: Limits) -> bool {
    stats.fuel_used <= lim.fuel && stats.mem_peak <= lim.memory_bytes
}

const fn result_stats(r: &Result<Outcome, Trap>) -> morrow::RunStats {
    match r {
        Ok(o) => o.stats,
        Err(t) => t.stats,
    }
}

/// How a restored mutant's lockstep continuation ended.
enum Ended {
    Finished(Result<Outcome, Trap>),
    Cancelled,
}

/// Drive a planned and an unplanned VM restored from the same mutant in lockstep.
#[allow(clippy::too_many_lines)] // one linear driver keeps the comparison order auditable
fn lockstep(
    subject: &Subject,
    planned: &mut Vm,
    raw: &mut Vm,
    restored_as: &RestoredState,
    lim: Limits,
    rng: &mut Rng,
    stats: &mut Workload6Stats,
) -> Result<Ended, String> {
    let program: &Program = &subject.program;
    let mut planned_host = TesthostDispatch::new(program, true);
    let mut raw_host = TesthostDispatch::new(program, true);
    let start_fuel = planned.stats().fuel_used;
    let check = |vm: &Vm, which: &str| -> Result<(), String> {
        if !within(vm.stats(), lim) || vm.live_bytes() > lim.memory_bytes {
            return Err(format!(
                "{which} VM escaped its limits: stats {:?}, live bytes {}, limits {lim:?}",
                vm.stats(),
                vm.live_bytes()
            ));
        }
        Ok(())
    };
    let provide_both =
        |planned: &mut Vm, raw: &mut Vm, call: &PendingCall| -> Result<Option<Trap>, String> {
            let (reply, fuel) = reply_for(program, call);
            let a = planned.provide(program, reply.clone(), fuel);
            let b = raw.provide(program, reply, fuel);
            if a != b {
                return Err(format!("provide differs: planned {a:?} vs unplanned {b:?}"));
            }
            Ok(a.err())
        };
    let mut ended = match restored_as {
        RestoredState::HostCall(call) => {
            provide_both(planned, raw, call)?.map(|trap| Ended::Finished(Err(trap)))
        }
        RestoredState::Yielded => None,
    };
    let max_slices = MUTANT_FUEL_BUDGET.saturating_add(2);
    let mut n = 0u64;
    let ended = loop {
        if let Some(done) = ended.take() {
            break done;
        }
        check(planned, "planned")?;
        let used = planned.stats().fuel_used.saturating_sub(start_fuel);
        if used >= MUTANT_FUEL_BUDGET {
            planned.cancel();
            raw.cancel();
            break Ended::Cancelled;
        }
        n = n.saturating_add(1);
        if n > max_slices {
            return Err(format!(
                "restored mutant made no progress after {n} slices (fuel {used})"
            ));
        }
        bump(&mut stats.lockstep_slices);
        let slice = random_slice(rng).min(MUTANT_FUEL_BUDGET.saturating_sub(used));
        let a = planned.resume_planned(program, &subject.plan, &mut planned_host, slice);
        let b = raw.resume(program, &mut raw_host, slice);
        if a != b {
            return Err(format!(
                "slice {n} ({slice} fuel): planned {a:?} vs unplanned {b:?}"
            ));
        }
        if planned.stats() != raw.stats() {
            return Err(format!(
                "slice {n}: counters differ: planned {:?} vs unplanned {:?}",
                planned.stats(),
                raw.stats()
            ));
        }
        match a {
            Ok(Step::Done(outcome)) => break Ended::Finished(Ok(outcome)),
            Err(trap) => break Ended::Finished(Err(trap)),
            Ok(Step::Yielded) => {}
            Ok(Step::HostCall(call)) => {
                if let Some(trap) = provide_both(planned, raw, &call)? {
                    break Ended::Finished(Err(trap));
                }
            }
        }
    };
    ensure_idle(planned, "planned VM after the mutant run")?;
    ensure_idle(raw, "unplanned VM after the mutant run")?;
    if let Ended::Finished(r) = &ended
        && !within(result_stats(r), lim)
    {
        return Err(format!(
            "mutant run ended beyond its limits: {:?} vs {lim:?}",
            result_stats(r)
        ));
    }
    Ok(ended)
}

fn bump_kind(stats: &mut Workload6Stats, kind: Kind, col: usize) {
    if let Some(c) = stats
        .mrck_kinds
        .get_mut(kind_index(kind))
        .and_then(|row| row.get_mut(col))
    {
        bump(c);
    }
}

/// Restore one mutant and check every invariant.
fn check_mutant(
    bench: &mut Bench<'_>,
    mutant: &Mutant,
    rng: &mut Rng,
    stats: &mut Workload6Stats,
) -> Result<(), String> {
    let own = bench.subjects.get(bench.own).ok_or("no subject")?;
    let subject = bench.subjects.get(mutant.target).ok_or("no target")?;
    let program: &Program = &subject.program;
    bump(&mut stats.mutants);
    bump_kind(stats, mutant.kind, 0);

    if rng.chance(BUSY_PCT) {
        match bench.busy.restore(program, &mutant.bytes, mutant.max) {
            Err(CheckpointError::Busy) => {}
            other => return Err(format!("busy VM accepted a restore: {other:?}")),
        }
        let still = bench
            .busy
            .snapshot(&own.program, bench.capture.pending.as_ref())
            .map_err(|e| format!("busy VM lost its run: {e}"))?;
        if still != bench.capture.bytes {
            return Err(String::from("refused restore changed the busy VM's run"));
        }
        bump(&mut stats.busy_refusals);
    }

    let before = bench.probe.stats();
    match bench.probe.restore(program, &mutant.bytes, mutant.max) {
        Err(e) => check_rejected(bench, own, mutant, &e, before, rng, stats),
        Ok(restored_as) => check_restored(bench, subject, mutant, &restored_as, rng, stats),
    }
}

/// A rejected restore must leave the reused VM exactly as an untouched one.
fn check_rejected(
    bench: &mut Bench<'_>,
    own: &Subject,
    mutant: &Mutant,
    e: &CheckpointError,
    before: morrow::RunStats,
    rng: &mut Rng,
    stats: &mut Workload6Stats,
) -> Result<(), String> {
    let stage = stage_of(e).ok_or_else(|| format!("unexpected restore error: {e}"))?;
    let (counter, col) = match stage {
        Stage::Header => (&mut stats.rejected_header, 1),
        Stage::Length => (&mut stats.rejected_length, 1),
        Stage::Truncated => (&mut stats.rejected_truncated, 1),
        Stage::Trailing => (&mut stats.rejected_trailing, 2),
        Stage::Limits => (&mut stats.rejected_limits, 2),
        Stage::Invalid => (&mut stats.rejected_invalid, 2),
    };
    bump(counter);
    bump_kind(stats, mutant.kind, col);
    ensure_idle(&bench.probe, "VM after a rejected restore")?;
    if bench.probe.stats() != before {
        return Err(format!(
            "rejected restore ({e}) changed the VM's counters: {before:?} -> {:?}",
            bench.probe.stats()
        ));
    }
    if rng.chance(FOLLOWUP_PCT) {
        // The same VM must behave exactly like an untouched one.
        let thawed = bench
            .probe
            .restore(&own.program, &bench.capture.bytes, DST_LIMITS)
            .map_err(|e| format!("follow-up genuine restore failed: {e}"))?;
        bump(&mut stats.vm_runs);
        let out = finish(own, &mut bench.probe, thawed, rng.chance(50), rng)?;
        ensure_idle(&bench.probe, "follow-up run")?;
        if out != own.reference {
            return Err(format!(
                "follow-up run after a rejected restore ({e}) differs:\n  got:       \
                 {out:?}\n  reference: {:?}",
                own.reference
            ));
        }
        bump(&mut stats.followups);
    }
    Ok(())
}

/// A restored mutant must stay within its ceilings, re-encode canonically, and continue
/// identically on planned and unplanned VMs until it ends or exhausts the fuel budget.
fn check_restored(
    bench: &mut Bench<'_>,
    subject: &Subject,
    mutant: &Mutant,
    restored_as: &RestoredState,
    rng: &mut Rng,
    stats: &mut Workload6Stats,
) -> Result<(), String> {
    let program: &Program = &subject.program;
    bump(&mut stats.restored);
    bump_kind(stats, mutant.kind, 3);
    let lim = bench
        .probe
        .suspended_limits()
        .ok_or("restored VM reports no limits")?;
    if lim.fuel > mutant.max.fuel
        || lim.memory_bytes > mutant.max.memory_bytes.min(MAX_RUN_MEMORY_BYTES)
        || lim.call_depth > mutant.max.call_depth.min(MAX_CALL_DEPTH)
    {
        return Err(format!(
            "restored limits {lim:?} exceed the ceilings {:?}",
            mutant.max
        ));
    }
    if !within(bench.probe.stats(), lim) {
        return Err(format!(
            "restored counters {:?} exceed the limits {lim:?}",
            bench.probe.stats()
        ));
    }
    let pending = match restored_as {
        RestoredState::HostCall(call) => Some(call),
        RestoredState::Yielded => None,
    };
    // Canonical re-encoding: re-checkpoint, decode again, and reach a fixpoint.
    let canon = bench
        .probe
        .snapshot(program, pending)
        .map_err(|e| format!("re-snapshot of a restored mutant failed: {e}"))?;
    let mut again = Vm::new();
    let again_as = again
        .restore(program, &canon, mutant.max)
        .map_err(|e| format!("canonical re-encoding of a restored mutant rejected: {e}"))?;
    if again_as != *restored_as {
        return Err(format!(
            "canonical re-encoding restored as {again_as:?}, mutant as {restored_as:?}"
        ));
    }
    let fixpoint = again
        .snapshot(program, pending)
        .map_err(|e| format!("second re-snapshot failed: {e}"))?;
    if fixpoint != canon {
        return Err(String::from("canonical re-encoding is not a fixpoint"));
    }
    if again.live_objects() != bench.probe.live_objects()
        || again.live_bytes() != bench.probe.live_bytes()
    {
        return Err(String::from("canonical re-encoding changed the live arena"));
    }
    again.cancel();
    ensure_idle(&again, "cancelled canonical VM")?;
    bump(&mut stats.reencoded);
    if canon != mutant.bytes {
        bump(&mut stats.reencoded_changed);
    }
    // Planned (probe) and unplanned (fresh) VMs from the same mutant bytes.
    let mut raw = Vm::new();
    let raw_as = raw
        .restore(program, &mutant.bytes, mutant.max)
        .map_err(|e| format!("second restore of the same mutant failed: {e}"))?;
    if raw_as != *restored_as {
        return Err(String::from("the same mutant restored differently twice"));
    }
    add(&mut stats.vm_runs, 2);
    let ended = lockstep(
        subject,
        &mut bench.probe,
        &mut raw,
        restored_as,
        lim,
        rng,
        stats,
    )?;
    match ended {
        Ended::Cancelled => bump(&mut stats.restored_cancelled),
        Ended::Finished(r) => {
            bump(&mut stats.restored_finished);
            if let Err(trap) = &r {
                bump(&mut stats.restored_trapped);
                if trap.kind == TrapKind::BadBytecode {
                    bump(&mut stats.restored_bad_bytecode);
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// MRSE
// ---------------------------------------------------------------------------------------

/// Fields of a sealed envelope, re-assembled after a mutation with the original tag.
struct Envelope {
    version: u16,
    flags: u16,
    key_id: Vec<u8>,
    workflow_id: Vec<u8>,
    created_at_ms: u64,
    payload: Vec<u8>,
    tag: Vec<u8>,
}

impl Envelope {
    /// The fields of `sealed`, checked against an independent re-encoding.
    fn model(sealed: &[u8], meta: &SealMeta, payload: &[u8]) -> Result<Self, String> {
        let tag = sealed
            .get(sealed.len().saturating_sub(32)..)
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        let env = Self {
            version: 1,
            flags: 0,
            key_id: meta.key_id.clone().into_bytes(),
            workflow_id: meta.workflow_id.clone().into_bytes(),
            created_at_ms: meta.created_at_ms,
            payload: payload.to_vec(),
            tag,
        };
        if env.encode() == sealed {
            Ok(env)
        } else {
            Err(String::from(
                "envelope model disagrees with seal_checkpoint",
            ))
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = b"MRSE".to_vec();
        put_u16(&mut out, self.version);
        put_u16(&mut out, self.flags);
        put_u16(
            &mut out,
            u16::try_from(self.key_id.len()).unwrap_or(u16::MAX),
        );
        out.extend_from_slice(&self.key_id);
        put_u16(
            &mut out,
            u16::try_from(self.workflow_id.len()).unwrap_or(u16::MAX),
        );
        out.extend_from_slice(&self.workflow_id);
        put_u64(&mut out, self.created_at_ms);
        put_u32(&mut out, u32_of(self.payload.len()));
        out.extend_from_slice(&self.payload);
        out.extend_from_slice(&self.tag);
        out
    }
}

fn seal_kind_index(kind: SealKind) -> usize {
    SEAL_KINDS.iter().position(|&k| k == kind).unwrap_or(0)
}

/// One `MRSE` mutation of the genuine envelope (the tag is never recomputed).
#[allow(clippy::too_many_lines)] // one arm per envelope field keeps the families side by side
fn seal_mutant(
    kind: SealKind,
    sealed: &[u8],
    env: &Envelope,
    mrck_mutant: &[u8],
    rng: &mut Rng,
) -> (Vec<u8>, String) {
    match kind {
        SealKind::BitFlip => {
            let mut bytes = sealed.to_vec();
            let pos = rng.below_usize(bytes.len());
            let bit = u32::try_from(rng.below(8)).unwrap_or(0);
            if let Some(b) = bytes.get_mut(pos) {
                *b ^= 1u8.wrapping_shl(bit);
            }
            (bytes, format!("flip byte {pos} bit {bit}"))
        }
        SealKind::Truncate => {
            let cut = rng.below_usize(sealed.len());
            (
                sealed.get(..cut).map(<[u8]>::to_vec).unwrap_or_default(),
                format!("truncate to {cut}"),
            )
        }
        SealKind::Extend => {
            let mut bytes = sealed.to_vec();
            let n = rng.below_usize(8).saturating_add(1);
            bytes.extend((0..n).map(|_| u8::try_from(rng.below(256)).unwrap_or(0)));
            (bytes, format!("append {n} bytes"))
        }
        SealKind::Header => {
            let mut e = clone_env(env);
            if rng.chance(50) {
                e.version = rng.pick(&[0, 2, u16::MAX], 2);
            } else {
                e.flags = 1u16.wrapping_shl(u32::try_from(rng.below(16)).unwrap_or(0));
            }
            (
                e.encode(),
                format!("version {} flags {:#x}", e.version, e.flags),
            )
        }
        SealKind::Lengths => {
            // Lie in one length field without moving any bytes.
            let mut bytes = env.encode();
            let key_len = env.key_id.len();
            let wf_len = env.workflow_id.len();
            let wf_off = 10usize.saturating_add(key_len);
            let payload_off = wf_off
                .saturating_add(2)
                .saturating_add(wf_len)
                .saturating_add(8);
            let (off, width, old) = match rng.below(3) {
                0 => (8, 2, u64_of(key_len)),
                1 => (wf_off, 2, u64_of(wf_len)),
                _ => (payload_off, 4, u64_of(env.payload.len())),
            };
            let new = match rng.below(4) {
                0 => old.saturating_add(1),
                1 => old.saturating_sub(1),
                2 => 0,
                _ => u64::MAX,
            };
            let le = new.to_le_bytes();
            if let (Some(dst), Some(src)) = (
                bytes.get_mut(off..off.saturating_add(width)),
                le.get(..width),
            ) {
                dst.copy_from_slice(src);
            }
            (bytes, format!("length field at {off}: {old} -> {new}"))
        }
        SealKind::Meta => {
            let mut e = clone_env(env);
            let desc = match rng.below(4) {
                0 => {
                    e.key_id.push(b'x');
                    "key_id extended"
                }
                1 => {
                    e.workflow_id = b"other-workflow".to_vec();
                    "workflow_id replaced"
                }
                2 => {
                    e.created_at_ms = e.created_at_ms.wrapping_add(1);
                    "created_at_ms + 1"
                }
                _ => {
                    e.key_id = vec![0xFF, 0xFE];
                    "key_id invalid UTF-8"
                }
            };
            (e.encode(), format!("{desc} (lengths fixed, tag kept)"))
        }
        SealKind::Payload => {
            let mut e = clone_env(env);
            e.payload = mrck_mutant.to_vec();
            (
                e.encode(),
                String::from("payload replaced by an MRCK mutant (tag kept)"),
            )
        }
        SealKind::Tag => {
            let mut e = clone_env(env);
            let i = rng.below_usize(e.tag.len());
            if let Some(b) = e.tag.get_mut(i) {
                *b ^= 1u8.wrapping_shl(u32::try_from(rng.below(8)).unwrap_or(0));
            }
            (e.encode(), format!("tag byte {i} flipped"))
        }
    }
}

fn clone_env(env: &Envelope) -> Envelope {
    Envelope {
        version: env.version,
        flags: env.flags,
        key_id: env.key_id.clone(),
        workflow_id: env.workflow_id.clone(),
        created_at_ms: env.created_at_ms,
        payload: env.payload.clone(),
        tag: env.tag.clone(),
    }
}

/// Reseal `mutant` with the right key: opening must reach `MRCK` and match the bare restore.
fn check_resealed(
    program: &Program,
    mutant: &Mutant,
    key: &[u8],
    meta: &SealMeta,
) -> Result<(), String> {
    let resealed =
        seal_checkpoint(&mutant.bytes, key, meta).map_err(|e| format!("resealing failed: {e}"))?;
    let mut bare_vm = Vm::new();
    let bare = bare_vm.restore(program, &mutant.bytes, DST_LIMITS);
    let mut sealed_vm = Vm::new();
    let through = restore_sealed(
        &mut sealed_vm,
        program,
        &resealed,
        key,
        Some(&meta.workflow_id),
        DST_LIMITS,
    );
    let same = match (&bare, &through) {
        (Ok(a), Ok((_, b))) => a == b,
        (Err(a), Err(SealedCheckpointError::Checkpoint(b))) => a == b,
        _ => false,
    };
    if !same {
        return Err(format!(
            "resealed mutant ({}) behaved unlike the bare mutant: {bare:?} vs {through:?}",
            mutant.desc
        ));
    }
    bare_vm.cancel();
    sealed_vm.cancel();
    ensure_idle(&bare_vm, "bare VM")?;
    ensure_idle(&sealed_vm, "sealed VM")
}

/// Sealed checks of one genuine checkpoint: controls, mutants, and a resealed forgery.
fn check_sealed(
    subject: &Subject,
    own: usize,
    capture: &Capture,
    mrck_mutant: &Mutant,
    seed: u64,
    rng: &mut Rng,
    stats: &mut Workload6Stats,
) -> Result<(), String> {
    let program: &Program = &subject.program;
    let key = format!("key-{seed}").into_bytes();
    let wrong_key = format!("key-{}", seed.wrapping_add(1)).into_bytes();
    let workflow = format!("wf-{seed}-{}", capture.label.len());
    let meta = SealMeta::new("k1", workflow.clone(), seed);
    let sealed = seal_checkpoint(&capture.bytes, &key, &meta)
        .map_err(|e| format!("sealing a genuine checkpoint failed: {e}"))?;
    let env = Envelope::model(&sealed, &meta, &capture.bytes)?;

    // Controls.
    let open = |bytes: &[u8], key: &[u8], wf: Option<&str>| {
        let mut vm = Vm::new();
        let out = restore_sealed(&mut vm, program, bytes, key, wf, DST_LIMITS);
        (vm, out)
    };
    let (mut vm, out) = open(&sealed, &key, Some(&workflow));
    match out {
        Ok((m, opened)) if m == meta && opened == capture.expected_state() => {}
        other => return Err(format!("genuine sealed checkpoint did not open: {other:?}")),
    }
    vm.cancel();
    let (mut vm, out) = open(&sealed, &key, None);
    if !matches!(out, Ok((_, ref s)) if *s == capture.expected_state()) {
        return Err(format!(
            "sealed checkpoint without workflow check failed: {out:?}"
        ));
    }
    vm.cancel();
    let controls: [(&[u8], Option<&str>, &str); 3] = [
        (&wrong_key, Some(&workflow), "wrong key"),
        (&key, Some("another-workflow"), "wrong workflow"),
        (b"", Some(&workflow), "empty key"),
    ];
    for (k, wf, what) in controls {
        let (vm, out) = open(&sealed, k, wf);
        let ok = matches!(
            (what, &out),
            (
                "wrong key",
                Err(SealedCheckpointError::Seal(SealError::AuthenticationFailed))
            ) | (
                "wrong workflow",
                Err(SealedCheckpointError::Seal(
                    SealError::WorkflowMismatch { .. }
                )),
            ) | (
                "empty key",
                Err(SealedCheckpointError::Seal(SealError::EmptyKey))
            )
        );
        if !ok {
            return Err(format!("sealed control `{what}` gave {out:?}"));
        }
        ensure_idle(&vm, what)?;
    }
    add(&mut stats.sealed_controls, 5);

    // Mutants: every one must fail in the envelope layer.
    for _ in 0..SEAL_MUTANTS_PER_CHECKPOINT {
        let kind = rng.pick(SEAL_KINDS, SealKind::BitFlip);
        let (bytes, desc) = seal_mutant(kind, &sealed, &env, &mrck_mutant.bytes, rng);
        if bytes == sealed {
            bump(&mut stats.identity_mutants);
            continue;
        }
        bump(&mut stats.sealed_mutants);
        if let Some(c) = stats.seal_kinds.get_mut(seal_kind_index(kind)) {
            bump(c);
        }
        let (vm, out) = open(&bytes, &key, Some(&workflow));
        match out {
            Err(SealedCheckpointError::Seal(SealError::AuthenticationFailed)) => {
                bump(&mut stats.sealed_rejected_auth);
            }
            Err(SealedCheckpointError::Seal(_)) => bump(&mut stats.sealed_rejected_parse),
            other => {
                return Err(format!(
                    "sealed mutant ({desc}) was not rejected by the envelope: {other:?}"
                ));
            }
        }
        ensure_idle(&vm, "VM after a rejected sealed restore")?;
    }

    // A mutant resealed with the right key reaches MRCK and behaves like the bare mutant.
    if mrck_mutant.target == own {
        check_resealed(program, mrck_mutant, &key, &meta)?;
        bump(&mut stats.sealed_forged);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Seeds
// ---------------------------------------------------------------------------------------

fn compile_subject(label: &'static str, source: String) -> Result<Subject, String> {
    let program = compile_with_testhost(&source)?;
    let (export_idx, _) = program
        .find_export("main")
        .ok_or_else(|| String::from("export `main` missing"))?;
    let plan = FastPlan::compile(&program);
    let mut vm = Vm::new();
    let mut host = TesthostDispatch::new(&program, true);
    let reference = match vm.start(&program, export_idx, &[], DST_LIMITS) {
        Err(trap) => Err(trap),
        Ok(()) => loop {
            match vm.resume(&program, &mut host, u64::MAX) {
                Ok(Step::Done(outcome)) => break Ok(outcome),
                Err(trap) => break Err(trap),
                Ok(Step::Yielded) => {}
                Ok(Step::HostCall(call)) => {
                    let (reply, fuel) = reply_for(&program, &call);
                    if let Err(trap) = vm.provide(&program, reply, fuel) {
                        break Err(trap);
                    }
                }
            }
        },
    };
    ensure_idle(&vm, "reference run")?;
    Ok(Subject {
        label,
        source,
        program,
        plan,
        export_idx,
        reference,
    })
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| String::from("<non-string panic payload>"))
}

/// Run `f`, turning an error or a panic into a failure message.
fn guarded(f: impl FnOnce() -> Result<(), String>) -> Option<String> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(e),
        Err(payload) => Some(format!("panic: {}", panic_message(payload.as_ref()))),
    }
}

/// Everything one seed shares across its captures.
struct SeedCtx<'a> {
    seed: u64,
    subjects: &'a [Subject],
    others: &'a [([u8; 32], Option<u32>)],
}

/// Check one genuine capture, then its `MRCK` and `MRSE` mutants. Returns failure messages.
fn fuzz_capture(
    sc: &SeedCtx<'_>,
    own: usize,
    capture: &Capture,
    rng: &mut Rng,
    stats: &mut Workload6Stats,
) -> Vec<String> {
    let Some(subject) = sc.subjects.get(own) else {
        return vec![String::from("no subject")];
    };
    if let Err(e) = check_genuine(subject, capture, rng, stats) {
        return vec![e];
    }
    let Some(ck) = Ck::parse(&subject.program, &capture.bytes) else {
        return vec![String::from("harness cannot parse it")];
    };
    if ck.encode(false) != capture.bytes {
        return vec![String::from("harness re-encoding differs")];
    }
    let mut busy = Vm::new();
    if let Err(e) = busy.restore(&subject.program, &capture.bytes, DST_LIMITS) {
        return vec![format!("busy restore: {e}")];
    }
    let mut bench = Bench {
        subjects: sc.subjects,
        own,
        capture,
        probe: Vm::new(),
        busy,
    };
    let ctx = MutCtx {
        program: &subject.program,
        own,
        others: sc.others,
    };
    let mut messages = Vec::new();
    let mut last_mutant = None;
    for mi in 0..MUTANTS_PER_CHECKPOINT {
        let kind = pick_kind(rng);
        let mutant = make_mutant(kind, &capture.bytes, &ck, &ctx, DST_LIMITS, rng);
        if mutant.bytes == capture.bytes && mutant.max == DST_LIMITS {
            bump(&mut stats.identity_mutants);
            continue;
        }
        if let Some(message) = guarded(|| check_mutant(&mut bench, &mutant, rng, stats)) {
            messages.push(format!(
                "mutant #{mi} [{}] {} (target program {}, {} bytes, max {:?}): {message}",
                KIND_NAMES.get(kind_index(mutant.kind)).unwrap_or(&"?"),
                mutant.desc,
                mutant.target,
                mutant.bytes.len(),
                mutant.max
            ));
            bench.probe = Vm::new();
        }
        last_mutant = Some(mutant);
    }
    bench.busy.cancel();
    if let Err(e) = ensure_idle(&bench.busy, "busy VM after cancel") {
        messages.push(e);
    }
    if let Some(mutant) = last_mutant
        && let Some(message) =
            guarded(|| check_sealed(subject, own, capture, &mutant, sc.seed, rng, stats))
    {
        messages.push(format!("sealed: {message}"));
    }
    messages
}

/// Fuzz every capture of every program of `seed`.
fn fuzz_seed(seed: u64, stats: &mut Workload6Stats) {
    let mut failures: Vec<DstFailure> = Vec::new();
    let fail = |failures: &mut Vec<DstFailure>, source: &str, message: String| {
        failures.push(DstFailure {
            workload: WORKLOAD,
            seed,
            message,
            source: Some(source.to_owned()),
        });
    };
    let mut subjects = Vec::new();
    for (label, source) in [
        ("generated", generate_program(seed)),
        ("slice-base", slice_base_program(seed)),
        ("rich-base", rich_base_program(seed)),
    ] {
        bump(&mut stats.programs);
        match compile_subject(label, source.clone()) {
            Ok(s) => {
                bump(&mut stats.vm_runs);
                subjects.push(s);
            }
            Err(e) => fail(&mut failures, &source, format!("{label}: {e}")),
        }
    }
    let others: Vec<([u8; 32], Option<u32>)> = subjects
        .iter()
        .map(|s| {
            (
                morrow_bytecode::program_sha256(&s.program),
                Some(s.export_idx),
            )
        })
        .collect();
    let sc = SeedCtx {
        seed,
        subjects: &subjects,
        others: &others,
    };
    let mut rng = Rng::new(seed ^ 0xF022_C4EC_0000_0006);
    for (own, subject) in subjects.iter().enumerate() {
        let captures = match capture_run(subject, &mut rng, stats) {
            Ok(c) => c,
            Err(e) => {
                fail(
                    &mut failures,
                    &subject.source,
                    format!("{}: {e}", subject.label),
                );
                continue;
            }
        };
        for (ci, capture) in captures.iter().enumerate() {
            if failures.len() >= MAX_FAILURES_PER_SEED {
                break;
            }
            for message in fuzz_capture(&sc, own, capture, &mut rng, stats) {
                fail(
                    &mut failures,
                    &subject.source,
                    format!(
                        "{} capture #{ci} ({}): {message}",
                        subject.label, capture.label
                    ),
                );
            }
        }
    }
    for f in failures.into_iter().take(MAX_FAILURES_PER_SEED) {
        stats.record(f);
    }
}

/// Run workload 6 over the configured seed range.
pub fn run_workload6(config: DstConfig) -> Workload6Stats {
    let mut stats = Workload6Stats::default();
    for seed in config.start..config.start.saturating_add(config.seeds) {
        bump(&mut stats.seeds);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let mut local = Workload6Stats::default();
            fuzz_seed(seed, &mut local);
            local
        }));
        match outcome {
            Ok(local) => stats.merge(local),
            Err(payload) => stats.record(DstFailure {
                workload: WORKLOAD,
                seed,
                message: format!(
                    "panic while checking seed: {}",
                    panic_message(payload.as_ref())
                ),
                source: None,
            }),
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subject(seed: u64, which: usize) -> Subject {
        let (label, source) = match which {
            0 => ("generated", generate_program(seed)),
            1 => ("slice-base", slice_base_program(seed)),
            _ => ("rich-base", rich_base_program(seed)),
        };
        compile_subject(label, source).unwrap()
    }

    #[test]
    fn rich_bases_compile_and_finish_with_a_value() {
        for seed in 0..4 {
            let s = subject(seed, 2);
            assert!(s.reference.is_ok(), "seed {seed}: {:?}", s.reference);
            assert_ne!(s.program.externs.len(), 0);
        }
    }

    #[test]
    fn captures_parse_and_re_encode_identically() {
        let mut stats = Workload6Stats::default();
        let mut pending = 0;
        for seed in 0..6 {
            for which in 0..3 {
                let s = subject(seed, which);
                let mut rng = Rng::new(seed);
                for c in capture_run(&s, &mut rng, &mut stats).unwrap() {
                    let ck = Ck::parse(&s.program, &c.bytes).unwrap();
                    assert_eq!(ck.encode(false), c.bytes);
                    assert_eq!(ck.encode(true), c.bytes);
                    pending += usize::from(c.pending.is_some());
                    assert_eq!(c.pending.is_some(), !ck.pending.is_empty());
                }
            }
        }
        assert!(pending > 0);
    }

    #[test]
    fn every_kind_mutates_without_panicking_and_digest_edits_are_header_rejections() {
        let subjects: Vec<Subject> = (0..3).map(|w| subject(3, w)).collect();
        let others: Vec<([u8; 32], Option<u32>)> = subjects
            .iter()
            .map(|s| {
                (
                    morrow_bytecode::program_sha256(&s.program),
                    Some(s.export_idx),
                )
            })
            .collect();
        let mut stats = Workload6Stats::default();
        let mut rng = Rng::new(99);
        let s = &subjects[2];
        let captures = capture_run(s, &mut rng, &mut stats).unwrap();
        let c = &captures[0];
        let ck = Ck::parse(&s.program, &c.bytes).unwrap();
        let ctx = MutCtx {
            program: &s.program,
            own: 2,
            others: &others,
        };
        let mut teleported = 0;
        for &kind in KINDS {
            for _ in 0..40 {
                let m = make_mutant(kind, &c.bytes, &ck, &ctx, DST_LIMITS, &mut rng);
                assert!(!m.desc.is_empty() || kind == Kind::Header);
                if kind == Kind::Digest {
                    let err = Vm::new().restore(&s.program, &m.bytes, m.max).unwrap_err();
                    assert!(matches!(
                        stage_of(&err),
                        Some(Stage::Header | Stage::Length)
                    ));
                }
                if kind == Kind::Teleport && m.bytes != c.bytes {
                    teleported += 1;
                }
            }
        }
        assert!(teleported > 0);
    }

    #[test]
    fn known_issue_filter_only_diverts_matching_failures() {
        let mut stats = Workload6Stats::default();
        stats.record(DstFailure {
            workload: WORKLOAD,
            seed: 1,
            message: String::from("anything"),
            source: None,
        });
        assert_eq!(stats.failures.len(), 1);
        assert_eq!(stats.known_issue_hits, 0);
    }

    #[test]
    fn counters_have_unique_keys() {
        let stats = Workload6Stats::default();
        let keys: Vec<&str> = stats.counters().iter().map(|(k, _)| *k).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), keys.len());
    }
}
