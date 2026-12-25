//! Differential comparison of one export across two program versions.
//!
//! [`compare_exports`] runs the same inputs through an old and a new [`Program`] and reports
//! the first input on which they disagree: a different return value (with a field-level
//! [`ValueDiff`]), a trap on only one side, or different traps. Inputs come from one of:
//!
//! - **Ordered exhaustive enumeration** of an explicit finite [`InputDomain`] whose
//!   cardinality fits the case budget. The first disagreement in the domain's
//!   smallest-first order is reported with `is_smallest: true`, and a run without one ends
//!   [`VerificationStatus::ExhaustiveWithinDomain`].
//! - **Deterministic search**: boundary seeds (`0`, `1`, `-1`, and every integer constant of
//!   either program, plus or minus one) followed by `SplitMix64` cases. A disagreement is
//!   shrunk with the property-test shrinker while its category stays the same, and reported
//!   as *minimized* (`is_smallest: false`): heuristic shrinking proves nothing about
//!   minimality. A run without one ends [`VerificationStatus::Searched`], which is not a
//!   proof.
//!
//! Every reported disagreement is a real execution of both programs in the [`Vm`]. The
//! export must be pure (reach no host extern) in both programs, so no host is involved.
//! Everything here is deterministic: no OS randomness, clock, or I/O.

use std::fmt;

use morrow_bytecode::Program;
use morrow_bytecode::program::ConstValue;
use morrow_core::json::JsonWriter;
use morrow_core::{FnSig, HostValue, Limits, RunStats, Trap, TrapKind, TypeRef, TypeTable};
use morrow_vm::{NoopHost, Step, Vm};

use crate::fuzz::{
    SplitMix64, boundary_ints, boundary_values, case_seed, encode_args_tape, generate_case,
    shrink_tape_with,
};
use crate::schema::CanonicalSignature;
use crate::testgen::{GeneratedTest, TestGenError, TestGenOptions, display_value};
use crate::transcript::{RecordedOutcome, TRANSCRIPT_VERSION, Transcript, write_host_value};
use crate::value_diff::{DiffLimits, ValueDiff, diff_values};

/// Most boundary integers tried per parameter.
const MAX_BOUNDARY_INTS: usize = 48;

// -------------------------------------------------------------------------------------------
// Verification vocabulary
// -------------------------------------------------------------------------------------------

/// How strong a conclusion a search or analysis reached.
///
/// Only [`Self::ExhaustiveWithinDomain`] and [`Self::Proven`] are guarantees, and only over
/// the stated domain. [`Self::Searched`] means a bounded search found nothing, never that
/// nothing exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationStatus {
    /// A concrete VM execution reproduced the counterexample/disagreement.
    Counterexample,
    /// Bounded search completed without finding a failure (NOT a proof).
    Searched,
    /// Every input in the explicit finite domain was evaluated in the VM.
    ExhaustiveWithinDomain,
    /// Sound supported symbolic/interval proof discharged the obligation over the declared domain.
    Proven,
    /// Budget, unsupported construct, or excessive discards prevented a conclusion.
    Inconclusive,
}

impl VerificationStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Counterexample => "counterexample",
            Self::Searched => "searched",
            Self::ExhaustiveWithinDomain => "exhaustive_within_domain",
            Self::Proven => "proven",
            Self::Inconclusive => "inconclusive",
        }
    }
}

impl fmt::Display for VerificationStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// -------------------------------------------------------------------------------------------
// Input domains
// -------------------------------------------------------------------------------------------

/// Finite set of values for one parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamDomain {
    /// Every `Int` in `min..=max`.
    IntRange { min: i64, max: i64 },
    /// `false` and `true`.
    BoolBoth,
    /// Exactly these values, in this order.
    Explicit(Vec<HostValue>),
}

impl ParamDomain {
    /// Number of values (`None` on overflow). An inverted range is empty.
    pub fn cardinality(&self) -> Option<u64> {
        match self {
            Self::IntRange { min, max } => {
                if min > max {
                    return Some(0);
                }
                let span = i128::from(*max).checked_sub(i128::from(*min))?;
                u64::try_from(span.checked_add(1)?).ok()
            }
            Self::BoolBoth => Some(2),
            Self::Explicit(values) => u64::try_from(values.len()).ok(),
        }
    }

    /// Whether `value` belongs to the domain.
    pub fn contains(&self, value: &HostValue) -> bool {
        match (self, value) {
            (Self::IntRange { min, max }, HostValue::Int(n)) => min <= n && n <= max,
            (Self::BoolBoth, HostValue::Bool(_)) => true,
            (Self::Explicit(values), v) => values.contains(v),
            _ => false,
        }
    }

    /// The values in smallest-first order: closest to `0` first (positive before negative)
    /// for `Int`, `false` before `true` for `Bool`, and declaration order for `Explicit`.
    /// `None` when there are more than `cap` values.
    pub fn ordered_values(&self, cap: u64) -> Option<Vec<HostValue>> {
        let count = self.cardinality()?;
        if count > cap {
            return None;
        }
        match self {
            Self::IntRange { min, max } => {
                let len = usize::try_from(count).ok()?;
                Some(
                    ordered_ints(*min, *max, len)
                        .into_iter()
                        .map(HostValue::Int)
                        .collect(),
                )
            }
            Self::BoolBoth => Some(vec![HostValue::Bool(false), HostValue::Bool(true)]),
            Self::Explicit(values) => Some(values.clone()),
        }
    }

    /// The value of rank `rank` in [`Self::ordered_values`] order, without listing them.
    fn value_at(&self, rank: u64) -> Option<HostValue> {
        match self {
            Self::IntRange { min, max } => int_at_rank(*min, *max, rank).map(HostValue::Int),
            Self::BoolBoth => match rank {
                0 => Some(HostValue::Bool(false)),
                1 => Some(HostValue::Bool(true)),
                _ => None,
            },
            Self::Explicit(values) => values.get(usize::try_from(rank).ok()?).cloned(),
        }
    }

    #[cfg(feature = "symbolic")]
    /// Interval hull of the domain for `Int` (or `0..=1` for `Bool`); `None` when empty or
    /// not integer-like.
    pub(crate) fn int_hull(&self) -> Option<(i64, i64)> {
        match self {
            Self::IntRange { min, max } => (min <= max).then_some((*min, *max)),
            Self::BoolBoth => Some((0, 1)),
            Self::Explicit(values) => {
                let mut hull: Option<(i64, i64)> = None;
                for value in values {
                    let n = match value {
                        HostValue::Int(n) => *n,
                        HostValue::Bool(b) => i64::from(*b),
                        _ => return None,
                    };
                    hull = Some(hull.map_or((n, n), |(lo, hi)| (lo.min(n), hi.max(n))));
                }
                hull
            }
        }
    }

    fn check_type(&self, ty: &TypeRef) -> Result<(), String> {
        match (self, ty) {
            (Self::IntRange { .. }, TypeRef::Int) | (Self::BoolBoth, TypeRef::Bool) => Ok(()),
            (Self::Explicit(values), ty) => {
                let ok = values.iter().all(|v| scalar_kind_matches(v, ty));
                if ok {
                    Ok(())
                } else {
                    Err(String::from(
                        "explicit values do not match the parameter type",
                    ))
                }
            }
            (Self::IntRange { .. }, _) => Err(String::from("an Int range needs an Int parameter")),
            (Self::BoolBoth, _) => Err(String::from("both booleans need a Bool parameter")),
        }
    }
}

/// Loose kind check for explicit values; the VM checks the full type on import.
const fn scalar_kind_matches(value: &HostValue, ty: &TypeRef) -> bool {
    match (value, ty) {
        (HostValue::Int(_), TypeRef::Int)
        | (HostValue::Bool(_), TypeRef::Bool)
        | (HostValue::Unit, TypeRef::Unit)
        | (HostValue::Float(_), TypeRef::Float)
        | (HostValue::String(_), TypeRef::String) => true,
        (
            HostValue::Int(_)
            | HostValue::Bool(_)
            | HostValue::Unit
            | HostValue::Float(_)
            | HostValue::String(_),
            _,
        ) => false,
        _ => true,
    }
}

/// `len` integers of `min..=max`, closest to zero first (positive before negative).
fn ordered_ints(min: i64, max: i64, len: usize) -> Vec<i64> {
    let mut out = Vec::with_capacity(len);
    let mut rank = 0_u64;
    while out.len() < len {
        match int_at_rank(min, max, rank) {
            Some(n) => out.push(n),
            None => break,
        }
        rank = rank.saturating_add(1);
    }
    out
}

/// The integer of rank `rank` among `min..=max` ordered closest to zero first.
fn int_at_rank(min: i64, max: i64, rank: u64) -> Option<i64> {
    if min > max {
        return None;
    }
    let (lo, hi, r) = (i128::from(min), i128::from(max), i128::from(rank));
    let value = if lo >= 0 {
        lo.checked_add(r)?
    } else if hi <= 0 {
        hi.checked_sub(r)?
    } else {
        // Interleave 0, 1, -1, 2, -2, .. while both sides last, then continue on the longer.
        let both = hi.min(lo.checked_neg()?); // magnitudes present on both sides
        let paired = both.checked_mul(2)?.checked_add(1)?;
        if r < paired {
            if r == 0 {
                0
            } else {
                let k = r.checked_add(1)?.checked_div(2)?;
                if r % 2 == 1 { k } else { k.checked_neg()? }
            }
        } else {
            let extra = r.checked_sub(paired)?.checked_add(1)?;
            if hi > both {
                both.checked_add(extra)?
            } else {
                both.checked_add(extra)?.checked_neg()?
            }
        }
    };
    if value < lo || value > hi {
        return None;
    }
    i64::try_from(value).ok()
}

/// A finite input domain: one [`ParamDomain`] per parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDomain {
    pub params: Vec<ParamDomain>,
}

impl InputDomain {
    pub const fn new(params: Vec<ParamDomain>) -> Self {
        Self { params }
    }

    /// Number of argument tuples: the checked product of the parameter cardinalities
    /// (`None` on overflow).
    pub fn cardinality(&self) -> Option<u64> {
        self.params
            .iter()
            .try_fold(1_u64, |acc, p| acc.checked_mul(p.cardinality()?))
    }

    /// Whether every argument lies in its parameter's domain.
    pub fn contains(&self, args: &[HostValue]) -> bool {
        args.len() == self.params.len() && self.params.iter().zip(args).all(|(p, a)| p.contains(a))
    }

    /// Every argument tuple in a deterministic smallest-first order: by the sum of the
    /// per-parameter ranks of [`ParamDomain::ordered_values`], then lexicographically. The
    /// first tuple with some property is therefore a smallest one in this order.
    ///
    /// `None` when the domain holds more than `cap` tuples.
    pub fn iter_ordered(&self, cap: u64) -> Option<DomainIter> {
        if self.cardinality()? > cap {
            return None;
        }
        let values: Option<Vec<Vec<HostValue>>> =
            self.params.iter().map(|p| p.ordered_values(cap)).collect();
        DomainIter::new(values?)
    }

    /// Check the domain against an export's parameter types.
    pub(crate) fn validate(&self, params: &[TypeRef]) -> Result<(), String> {
        if self.params.len() != params.len() {
            return Err(format!(
                "domain has {} parameters but the export takes {}",
                self.params.len(),
                params.len()
            ));
        }
        for (i, (domain, ty)) in self.params.iter().zip(params).enumerate() {
            domain
                .check_type(ty)
                .map_err(|msg| format!("parameter {i}: {msg}"))?;
        }
        Ok(())
    }

    /// A pseudo-random tuple of the domain (`None` when it is empty).
    pub(crate) fn sample(&self, rng: &mut SplitMix64) -> Option<Vec<HostValue>> {
        self.params
            .iter()
            .map(|p| {
                let count = p.cardinality().filter(|&c| c > 0)?;
                p.value_at(rng.next_u64().checked_rem(count)?)
            })
            .collect()
    }

    /// Ranks of `args` in each parameter's order (`None` if some value is outside).
    fn ranks_of(&self, args: &[HostValue]) -> Option<Vec<u64>> {
        self.params
            .iter()
            .zip(args)
            .map(|(p, a)| match (p, a) {
                (ParamDomain::IntRange { min, max }, HostValue::Int(n)) => {
                    rank_of_int(*min, *max, *n)
                }
                (ParamDomain::BoolBoth, HostValue::Bool(b)) => Some(u64::from(*b)),
                (ParamDomain::Explicit(values), v) => values
                    .iter()
                    .position(|x| x == v)
                    .and_then(|i| u64::try_from(i).ok()),
                _ => None,
            })
            .collect()
    }

    fn args_at(&self, ranks: &[u64]) -> Option<Vec<HostValue>> {
        self.params
            .iter()
            .zip(ranks)
            .map(|(p, &r)| p.value_at(r))
            .collect()
    }
}

/// Rank of `n` in `min..=max` ordered closest to zero first.
fn rank_of_int(min: i64, max: i64, n: i64) -> Option<u64> {
    if n < min || n > max {
        return None;
    }
    let (lo, hi, v) = (i128::from(min), i128::from(max), i128::from(n));
    let rank = if lo >= 0 {
        v.checked_sub(lo)?
    } else if hi <= 0 {
        hi.checked_sub(v)?
    } else {
        let both = hi.min(lo.checked_neg()?);
        let mag = v.checked_abs()?;
        if mag <= both {
            match v.cmp(&0) {
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => v.checked_mul(2)?.checked_sub(1)?,
                std::cmp::Ordering::Less => mag.checked_mul(2)?,
            }
        } else {
            both.checked_mul(2)?.checked_add(mag.checked_sub(both)?)?
        }
    };
    u64::try_from(rank).ok()
}

/// Smallest-first iterator over an [`InputDomain`] (see [`InputDomain::iter_ordered`]).
#[derive(Debug, Clone)]
pub struct DomainIter {
    values: Vec<Vec<HostValue>>,
    /// Largest rank sum still to enumerate below `sum`, per parameter suffix.
    suffix_max: Vec<u64>,
    sum: u64,
    max_sum: u64,
    level: std::vec::IntoIter<Vec<u64>>,
    empty: bool,
}

impl DomainIter {
    fn new(values: Vec<Vec<HostValue>>) -> Option<Self> {
        let empty = values.iter().any(Vec::is_empty);
        let maxes: Vec<u64> = values
            .iter()
            .map(|v| u64::try_from(v.len().saturating_sub(1)).unwrap_or(u64::MAX))
            .collect();
        let mut suffix_max = vec![0_u64; maxes.len().saturating_add(1)];
        for i in (0..maxes.len()).rev() {
            let next = suffix_max.get(i.saturating_add(1)).copied().unwrap_or(0);
            let here = maxes.get(i).copied().unwrap_or(0);
            if let Some(slot) = suffix_max.get_mut(i) {
                *slot = next.checked_add(here)?;
            }
        }
        let max_sum = suffix_max.first().copied().unwrap_or(0);
        Some(Self {
            values,
            suffix_max,
            sum: 0,
            max_sum,
            level: Vec::new().into_iter(),
            empty,
        })
    }

    /// Every rank tuple whose ranks add up to `sum`, in lexicographic order.
    fn level_tuples(&self, sum: u64) -> Vec<Vec<u64>> {
        let mut out = Vec::new();
        let mut current = Vec::with_capacity(self.values.len());
        self.fill(0, sum, &mut current, &mut out);
        out
    }

    fn fill(&self, i: usize, remaining: u64, current: &mut Vec<u64>, out: &mut Vec<Vec<u64>>) {
        let Some(values) = self.values.get(i) else {
            if remaining == 0 {
                out.push(current.clone());
            }
            return;
        };
        let rest_max = self
            .suffix_max
            .get(i.saturating_add(1))
            .copied()
            .unwrap_or(0);
        let own_max = u64::try_from(values.len().saturating_sub(1)).unwrap_or(u64::MAX);
        let low = remaining.saturating_sub(rest_max);
        let high = own_max.min(remaining);
        let mut r = low;
        while r <= high {
            current.push(r);
            self.fill(
                i.saturating_add(1),
                remaining.saturating_sub(r),
                current,
                out,
            );
            current.pop();
            r = match r.checked_add(1) {
                Some(n) => n,
                None => break,
            };
        }
    }
}

impl Iterator for DomainIter {
    type Item = Vec<HostValue>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.empty {
            return None;
        }
        loop {
            if let Some(ranks) = self.level.next() {
                return ranks
                    .iter()
                    .zip(&self.values)
                    .map(|(&r, vals)| vals.get(usize::try_from(r).ok()?).cloned())
                    .collect();
            }
            if self.sum > self.max_sum {
                return None;
            }
            self.level = self.level_tuples(self.sum).into_iter();
            self.sum = self.sum.checked_add(1)?;
        }
    }
}

// -------------------------------------------------------------------------------------------
// Shared helpers
// -------------------------------------------------------------------------------------------

/// Every integer constant in `program`'s constant pool, deduplicated and sorted.
pub(crate) fn const_ints(program: &Program) -> Vec<i64> {
    let mut out: Vec<i64> = program
        .consts
        .iter()
        .filter_map(|c| match c {
            ConstValue::Int(n) => Some(*n),
            _ => None,
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Boundary-seeded argument tuples for scalar signatures, at most `max` of them.
///
/// Each parameter takes its boundary values (see [`boundary_ints`]), and the tuples come in
/// the graded smallest-first order of their product, so every parameter varies alone before
/// pairs of parameters vary together. `None` for signatures with a non-scalar parameter.
pub(crate) fn boundary_seeds(
    params: &[TypeRef],
    consts: &[i64],
    max: usize,
) -> Option<Vec<Vec<HostValue>>> {
    let ints = boundary_ints(consts, MAX_BOUNDARY_INTS);
    let per_param: Option<Vec<Vec<HostValue>>> =
        params.iter().map(|ty| boundary_values(ty, &ints)).collect();
    let per_param = per_param?;
    if let Some(iter) = DomainIter::new(per_param.clone()) {
        return Some(iter.take(max).collect());
    }
    // The product overflows: vary one parameter at a time around the simplest tuple.
    let base: Option<Vec<HostValue>> = per_param.iter().map(|v| v.first().cloned()).collect();
    let base = base?;
    let mut out = vec![base.clone()];
    for (i, values) in per_param.iter().enumerate() {
        for value in values.iter().skip(1) {
            let mut seed = base.clone();
            if let Some(slot) = seed.get_mut(i) {
                *slot = value.clone();
            }
            out.push(seed);
        }
    }
    out.truncate(max);
    Some(out)
}

/// A simplicity score for witness inputs: smaller is simpler.
#[cfg(feature = "debug")]
pub(crate) fn input_cost(args: &[HostValue]) -> (u128, usize) {
    let mut magnitude = 0_u128;
    let mut size = 0_usize;
    for arg in args {
        match arg {
            HostValue::Int(n) => {
                let (mag, neg) = crate::fuzz::int_rank_key(*n);
                magnitude = magnitude
                    .saturating_add(u128::from(mag))
                    .saturating_add(u128::from(neg));
            }
            HostValue::Bool(b) => magnitude = magnitude.saturating_add(u128::from(*b)),
            other => size = size.saturating_add(other.format_canonical().len()),
        }
    }
    (magnitude, size)
}

/// How one run of an export ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RunResult {
    Returned(HostValue, RunStats),
    Trapped(Trap),
    /// The VM refused the arguments at start (for example too large for the memory limit).
    Rejected(Trap),
}

/// Run export `idx` of a pure program to completion.
pub(crate) fn run_export(
    program: &Program,
    idx: u32,
    args: &[HostValue],
    limits: Limits,
) -> RunResult {
    let mut vm = Vm::new();
    if let Err(trap) = vm.start(program, idx, args, limits) {
        return RunResult::Rejected(trap);
    }
    loop {
        match vm.resume(program, &mut NoopHost, u64::MAX) {
            Ok(Step::Done(outcome)) => return RunResult::Returned(outcome.value, outcome.stats),
            Ok(Step::Yielded) => {}
            Ok(Step::HostCall(pending)) => {
                let stats = vm.stats();
                vm.cancel();
                return RunResult::Trapped(Trap {
                    kind: TrapKind::HostError,
                    message: format!("unexpected host call to extern {}", pending.extern_idx),
                    frames: Vec::new(),
                    omitted_frames: 0,
                    stats,
                });
            }
            Err(trap) => return RunResult::Trapped(trap),
        }
    }
}

/// Names of the host externs `idx` can reach (empty for a pure export).
pub(crate) fn reached_externs(program: &Program, idx: u32) -> Vec<String> {
    program
        .reachable_externs(idx)
        .into_iter()
        .filter_map(|e| {
            program
                .externs
                .get(usize::try_from(e).ok()?)
                .map(|ext| ext.qualified_name.clone())
        })
        .collect()
}

fn trap_text(trap: &Trap) -> String {
    format!("trapped {}: {}", trap.kind, trap.message)
}

pub(crate) fn write_trap(w: &mut JsonWriter, trap: &Trap) {
    w.push_raw("{\"kind\":");
    w.push_str(&trap.kind.to_string());
    w.push_raw(",\"message\":");
    w.push_str(&trap.message);
    w.push_raw(",\"line\":");
    match trap.frames.first() {
        Some(frame) => w.push_u32(frame.line),
        None => w.push_null(),
    }
    w.push_raw(",\"col\":");
    match trap.frames.first() {
        Some(frame) => w.push_u32(frame.col),
        None => w.push_null(),
    }
    w.push_char('}');
}

pub(crate) fn write_values(w: &mut JsonWriter, values: &[HostValue]) {
    w.push_char('[');
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        write_host_value(w, value);
    }
    w.push_char(']');
}

pub(crate) fn write_strings(w: &mut JsonWriter, values: &[String]) {
    w.push_char('[');
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_str(value);
    }
    w.push_char(']');
}

pub(crate) fn write_opt_str(w: &mut JsonWriter, value: Option<&str>) {
    match value {
        Some(text) => w.push_str(text),
        None => w.push_null(),
    }
}

// -------------------------------------------------------------------------------------------
// Reports
// -------------------------------------------------------------------------------------------

/// How to compare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareOptions {
    pub seed: u64,
    /// Most inputs evaluated (each runs both programs once).
    pub cases: u64,
    /// Most accepted shrink steps for a disagreement (`0` disables shrinking).
    pub shrink_limit: u64,
    pub limits: Limits,
    /// Explicit finite domain; enumerated exhaustively when it fits `cases`.
    pub domain: Option<InputDomain>,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self {
            seed: crate::fuzz::DEFAULT_SEED,
            cases: crate::fuzz::DEFAULT_FUZZ_CASES,
            shrink_limit: crate::fuzz::DEFAULT_SHRINK_LIMIT,
            limits: Limits::default(),
            domain: None,
        }
    }
}

/// How the two programs disagreed on one input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisagreementKind {
    /// Both returned, with different values.
    ReturnValueDiff(ValueDiff),
    OldTrappedNewReturned {
        trap: Trap,
        returned: HostValue,
    },
    OldReturnedNewTrapped {
        returned: HostValue,
        trap: Trap,
    },
    /// Both trapped, with different trap kinds.
    DifferentTrap {
        old: Trap,
        new: Trap,
    },
}

impl DisagreementKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::ReturnValueDiff(_) => "return_value_diff",
            Self::OldTrappedNewReturned { .. } => "old_trapped_new_returned",
            Self::OldReturnedNewTrapped { .. } => "old_returned_new_trapped",
            Self::DifferentTrap { .. } => "different_trap",
        }
    }

    fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"type\":\"");
        w.push_raw(self.as_str());
        w.push_char('"');
        match self {
            Self::ReturnValueDiff(diff) => {
                w.push_raw(",\"diff\":");
                diff.write_json(w);
            }
            Self::OldTrappedNewReturned { trap, returned } => {
                w.push_raw(",\"old_trap\":");
                write_trap(w, trap);
                w.push_raw(",\"new_value\":");
                write_host_value(w, returned);
            }
            Self::OldReturnedNewTrapped { returned, trap } => {
                w.push_raw(",\"old_value\":");
                write_host_value(w, returned);
                w.push_raw(",\"new_trap\":");
                write_trap(w, trap);
            }
            Self::DifferentTrap { old, new } => {
                w.push_raw(",\"old_trap\":");
                write_trap(w, old);
                w.push_raw(",\"new_trap\":");
                write_trap(w, new);
            }
        }
        w.push_char('}');
    }
}

/// The disagreement category a shrink step must preserve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    ValueDiff,
    OldTrapped(TrapKind),
    NewTrapped(TrapKind),
    DifferentTrap(TrapKind, TrapKind),
}

/// One input on which the programs disagree, confirmed by running both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareWitness {
    /// The (minimized) disagreeing arguments.
    pub args: Vec<HostValue>,
    /// `args` as Morrow-readable text.
    pub args_display: Vec<String>,
    /// The arguments as first found, before shrinking.
    pub original_args: Vec<HostValue>,
    pub shrink_steps: u64,
    /// `true` only when ordered exhaustive enumeration of a finite domain found `args`, so
    /// no earlier tuple in that order disagrees. `false` for heuristic shrinking, which
    /// reports a *minimized* input.
    pub is_smallest: bool,
    pub kind: DisagreementKind,
    /// `returned <value>` or `trapped <kind>: <message>` for the old program.
    pub old_outcome: String,
    /// The same for the new program.
    pub new_outcome: String,
    /// The old program's return value, when it returned.
    pub old_value: Option<HostValue>,
    /// The new program's return value, when it returned.
    pub new_value: Option<HostValue>,
}

/// Result of [`compare_exports`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareReport {
    pub status: VerificationStatus,
    pub export: String,
    pub seed: u64,
    /// Inputs both programs ran (discarded inputs excluded).
    pub cases_run: u64,
    /// Inputs a VM refused at start.
    pub discarded: u64,
    pub witness: Option<CompareWitness>,
    pub note: Option<String>,
}

impl CompareReport {
    /// Canonical JSON form of the report.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"status\":\"");
        w.push_raw(self.status.as_str());
        w.push_raw("\",\"export\":");
        w.push_str(&self.export);
        w.push_raw(",\"seed\":");
        w.push_u64(self.seed);
        w.push_raw(",\"cases_run\":");
        w.push_u64(self.cases_run);
        w.push_raw(",\"discarded\":");
        w.push_u64(self.discarded);
        w.push_raw(",\"witness\":");
        match &self.witness {
            Some(witness) => {
                w.push_raw("{\"args\":");
                write_values(&mut w, &witness.args);
                w.push_raw(",\"args_display\":");
                write_strings(&mut w, &witness.args_display);
                w.push_raw(",\"original_args\":");
                write_values(&mut w, &witness.original_args);
                w.push_raw(",\"shrink_steps\":");
                w.push_u64(witness.shrink_steps);
                w.push_raw(",\"is_smallest\":");
                w.push_bool(witness.is_smallest);
                w.push_raw(",\"minimality\":\"");
                w.push_raw(if witness.is_smallest {
                    "smallest_in_domain_order"
                } else {
                    "minimized"
                });
                w.push_raw("\",\"kind\":");
                witness.kind.write_json(&mut w);
                w.push_raw(",\"old_outcome\":");
                w.push_str(&witness.old_outcome);
                w.push_raw(",\"new_outcome\":");
                w.push_str(&witness.new_outcome);
                w.push_char('}');
            }
            None => w.push_null(),
        }
        w.push_raw(",\"note\":");
        write_opt_str(&mut w, self.note.as_deref());
        w.push_char('}');
        w.into_string()
    }
}

/// Why a comparison could not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompareError {
    /// The export is missing from the `old` or `new` program.
    ExportNotFound { side: &'static str, export: String },
    /// The export reaches host externs in one program, so its behavior is not determined by
    /// its arguments alone.
    ImpureExport {
        side: &'static str,
        export: String,
        externs: Vec<String>,
    },
    /// The canonical parameter types differ.
    SignatureMismatch { old: String, new: String },
    /// The input domain does not fit the export.
    InvalidDomain(String),
}

impl fmt::Display for CompareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExportNotFound { side, export } => {
                write!(f, "export `{export}` not found in the {side} program")
            }
            Self::ImpureExport {
                side,
                export,
                externs,
            } => write!(
                f,
                "export `{export}` in the {side} program reaches host externs ({}); only pure \
                 exports can be compared",
                externs.join(", ")
            ),
            Self::SignatureMismatch { old, new } => write!(
                f,
                "parameter types differ: old takes {old}, new takes {new}"
            ),
            Self::InvalidDomain(msg) => write!(f, "invalid input domain: {msg}"),
        }
    }
}

impl std::error::Error for CompareError {}

// -------------------------------------------------------------------------------------------
// Comparison
// -------------------------------------------------------------------------------------------

/// One input evaluated on both programs.
enum Eval {
    Agree,
    Discard,
    Disagree(Category, Box<CompareWitnessParts>),
}

struct CompareWitnessParts {
    kind: DisagreementKind,
    old_outcome: String,
    new_outcome: String,
    old_value: Option<HostValue>,
    new_value: Option<HostValue>,
}

struct Comparer<'p> {
    old: &'p Program,
    new: &'p Program,
    old_idx: u32,
    new_idx: u32,
    limits: Limits,
}

impl Comparer<'_> {
    fn eval(&self, args: &[HostValue]) -> Eval {
        let old = run_export(self.old, self.old_idx, args, self.limits);
        let new = run_export(self.new, self.new_idx, args, self.limits);
        let returned =
            |v: &HostValue, types: &TypeTable| format!("returned {}", display_value(v, types));
        match (old, new) {
            (RunResult::Rejected(_), _) | (_, RunResult::Rejected(_)) => Eval::Discard,
            (RunResult::Returned(a, _), RunResult::Returned(b, _)) => {
                let diff = diff_values(
                    &a,
                    &self.old.types,
                    &b,
                    &self.new.types,
                    DiffLimits::default(),
                );
                if diff.is_empty() {
                    return Eval::Agree;
                }
                Eval::Disagree(
                    Category::ValueDiff,
                    Box::new(CompareWitnessParts {
                        old_outcome: returned(&a, &self.old.types),
                        new_outcome: returned(&b, &self.new.types),
                        kind: DisagreementKind::ReturnValueDiff(diff),
                        old_value: Some(a),
                        new_value: Some(b),
                    }),
                )
            }
            (RunResult::Trapped(trap), RunResult::Returned(b, _)) => Eval::Disagree(
                Category::OldTrapped(trap.kind),
                Box::new(CompareWitnessParts {
                    old_outcome: trap_text(&trap),
                    new_outcome: returned(&b, &self.new.types),
                    kind: DisagreementKind::OldTrappedNewReturned {
                        trap,
                        returned: b.clone(),
                    },
                    old_value: None,
                    new_value: Some(b),
                }),
            ),
            (RunResult::Returned(a, _), RunResult::Trapped(trap)) => Eval::Disagree(
                Category::NewTrapped(trap.kind),
                Box::new(CompareWitnessParts {
                    old_outcome: returned(&a, &self.old.types),
                    new_outcome: trap_text(&trap),
                    kind: DisagreementKind::OldReturnedNewTrapped {
                        returned: a.clone(),
                        trap,
                    },
                    old_value: Some(a),
                    new_value: None,
                }),
            ),
            (RunResult::Trapped(a), RunResult::Trapped(b)) => {
                if a.kind == b.kind {
                    return Eval::Agree;
                }
                Eval::Disagree(
                    Category::DifferentTrap(a.kind, b.kind),
                    Box::new(CompareWitnessParts {
                        old_outcome: trap_text(&a),
                        new_outcome: trap_text(&b),
                        kind: DisagreementKind::DifferentTrap { old: a, new: b },
                        old_value: None,
                        new_value: None,
                    }),
                )
            }
        }
    }

    fn category(&self, args: &[HostValue]) -> Option<Category> {
        match self.eval(args) {
            Eval::Disagree(category, _) => Some(category),
            _ => None,
        }
    }

    fn witness(
        &self,
        args: Vec<HostValue>,
        original_args: Vec<HostValue>,
        shrink_steps: u64,
        is_smallest: bool,
        parts: CompareWitnessParts,
    ) -> CompareWitness {
        CompareWitness {
            args_display: args
                .iter()
                .map(|a| display_value(a, &self.old.types))
                .collect(),
            args,
            original_args,
            shrink_steps,
            is_smallest,
            kind: parts.kind,
            old_outcome: parts.old_outcome,
            new_outcome: parts.new_outcome,
            old_value: parts.old_value,
            new_value: parts.new_value,
        }
    }

    /// Re-run `args` on both programs and build the confirmed witness; `None` when the
    /// category no longer reproduces (which a deterministic VM never does).
    fn confirm(
        &self,
        args: Vec<HostValue>,
        original_args: Vec<HostValue>,
        shrink_steps: u64,
        is_smallest: bool,
        category: Category,
    ) -> Option<CompareWitness> {
        match self.eval(&args) {
            Eval::Disagree(found, parts) if found == category => {
                Some(self.witness(args, original_args, shrink_steps, is_smallest, *parts))
            }
            _ => None,
        }
    }
}

/// Compare export `export` of `old` and `new` on the same inputs and report the first
/// disagreement, minimized (see the module docs for the search modes and their guarantees).
pub fn compare_exports(
    old: &Program,
    new: &Program,
    export: &str,
    options: &CompareOptions,
) -> Result<CompareReport, CompareError> {
    let (old_idx, old_fn) =
        old.find_export(export)
            .ok_or_else(|| CompareError::ExportNotFound {
                side: "old",
                export: export.to_owned(),
            })?;
    let (new_idx, new_fn) =
        new.find_export(export)
            .ok_or_else(|| CompareError::ExportNotFound {
                side: "new",
                export: export.to_owned(),
            })?;
    for (side, program, idx) in [("old", old, old_idx), ("new", new, new_idx)] {
        let externs = reached_externs(program, idx);
        if !externs.is_empty() {
            return Err(CompareError::ImpureExport {
                side,
                export: export.to_owned(),
                externs,
            });
        }
    }
    let params_only = |sig: &FnSig| FnSig {
        params: sig.params.clone(),
        ret: TypeRef::Unit,
    };
    let old_sig = CanonicalSignature::of(&old.types, &params_only(&old_fn.sig)).full();
    let new_sig = CanonicalSignature::of(&new.types, &params_only(&new_fn.sig)).full();
    if old_sig != new_sig {
        return Err(CompareError::SignatureMismatch {
            old: old_sig,
            new: new_sig,
        });
    }
    let params = old_fn.sig.params.as_slice();
    if let Some(domain) = &options.domain {
        domain
            .validate(params)
            .map_err(CompareError::InvalidDomain)?;
    }
    let comparer = Comparer {
        old,
        new,
        old_idx,
        new_idx,
        limits: options.limits,
    };
    let mut report = CompareReport {
        status: VerificationStatus::Searched,
        export: export.to_owned(),
        seed: options.seed,
        cases_run: 0,
        discarded: 0,
        witness: None,
        note: None,
    };
    match &options.domain {
        Some(domain) => {
            if let Some(iter) = domain.iter_ordered(options.cases) {
                compare_exhaustive(&comparer, iter, &mut report);
            } else {
                report.note = Some(format!(
                    "domain cardinality {} exceeds the case budget of {}; sampled the domain \
                     instead of enumerating it",
                    domain
                        .cardinality()
                        .map_or_else(|| String::from("(overflows u64)"), |c| c.to_string()),
                    options.cases
                ));
                compare_sampled(&comparer, domain, options, &mut report);
            }
        }
        None => compare_search(&comparer, params, options, &mut report),
    }
    Ok(report)
}

fn finish_without_witness(report: &mut CompareReport, budget_note: &str) {
    if report.cases_run == 0 || report.discarded > report.cases_run {
        report.status = VerificationStatus::Inconclusive;
        report.note = Some(format!(
            "{} of {} inputs were discarded by the VM; no conclusion",
            report.discarded,
            report.cases_run.saturating_add(report.discarded)
        ));
    } else if report.note.is_none() {
        report.note = Some(String::from(budget_note));
    }
}

fn compare_exhaustive(comparer: &Comparer<'_>, iter: DomainIter, report: &mut CompareReport) {
    for args in iter {
        match comparer.eval(&args) {
            Eval::Agree => report.cases_run = report.cases_run.saturating_add(1),
            Eval::Discard => report.discarded = report.discarded.saturating_add(1),
            Eval::Disagree(category, _) => {
                report.cases_run = report.cases_run.saturating_add(1);
                if let Some(witness) = comparer.confirm(args.clone(), args, 0, true, category) {
                    report.status = VerificationStatus::Counterexample;
                    report.note = Some(String::from(
                        "first disagreement in the domain's smallest-first order",
                    ));
                    report.witness = Some(witness);
                    return;
                }
            }
        }
    }
    if report.discarded > 0 {
        report.status = VerificationStatus::Inconclusive;
        report.note = Some(format!(
            "{} domain inputs were refused by the VM, so the domain was not fully evaluated",
            report.discarded
        ));
    } else {
        report.status = VerificationStatus::ExhaustiveWithinDomain;
        report.note = Some(String::from(
            "every input in the domain was evaluated in both programs; they agree on all of them",
        ));
    }
}

fn compare_sampled(
    comparer: &Comparer<'_>,
    domain: &InputDomain,
    options: &CompareOptions,
    report: &mut CompareReport,
) {
    let mut rng = SplitMix64::new(case_seed(options.seed, &report.export, 0));
    for _ in 0..options.cases {
        let Some(args) = domain.sample(&mut rng) else {
            break;
        };
        match comparer.eval(&args) {
            Eval::Agree => report.cases_run = report.cases_run.saturating_add(1),
            Eval::Discard => report.discarded = report.discarded.saturating_add(1),
            Eval::Disagree(category, _) => {
                report.cases_run = report.cases_run.saturating_add(1);
                let (best, steps) =
                    shrink_ranks(comparer, domain, &args, category, options.shrink_limit);
                let witness = comparer
                    .confirm(best, args.clone(), steps, false, category)
                    .or_else(|| comparer.confirm(args.clone(), args, 0, false, category));
                if let Some(witness) = witness {
                    report.status = VerificationStatus::Counterexample;
                    report.witness = Some(witness);
                    return;
                }
            }
        }
    }
    finish_without_witness(report, "bounded sample of the domain found no disagreement");
}

/// Lower each parameter's domain rank while the disagreement category stays the same.
fn shrink_ranks(
    comparer: &Comparer<'_>,
    domain: &InputDomain,
    args: &[HostValue],
    category: Category,
    limit: u64,
) -> (Vec<HostValue>, u64) {
    let Some(mut ranks) = domain.ranks_of(args) else {
        return (args.to_vec(), 0);
    };
    let mut steps = 0_u64;
    let mut attempts = 0_u64;
    let max_attempts = limit.saturating_mul(32);
    let holds = |ranks: &[u64], attempts: &mut u64| -> bool {
        *attempts = attempts.saturating_add(1);
        domain
            .args_at(ranks)
            .is_some_and(|candidate| comparer.category(&candidate) == Some(category))
    };
    loop {
        let before = steps;
        for i in 0..ranks.len() {
            let Some(&current) = ranks.get(i) else {
                break;
            };
            if current == 0 || steps >= limit || attempts >= max_attempts {
                continue;
            }
            let mut candidate = ranks.clone();
            if let Some(slot) = candidate.get_mut(i) {
                *slot = 0;
            }
            if holds(&candidate, &mut attempts) {
                ranks = candidate;
                steps = steps.saturating_add(1);
                continue;
            }
            let (mut lo, mut hi) = (0_u64, current);
            while lo.saturating_add(1) < hi && steps < limit && attempts < max_attempts {
                let mid = lo.saturating_add(hi.saturating_sub(lo) / 2);
                let mut candidate = ranks.clone();
                if let Some(slot) = candidate.get_mut(i) {
                    *slot = mid;
                }
                if holds(&candidate, &mut attempts) {
                    hi = mid;
                    ranks = candidate;
                    steps = steps.saturating_add(1);
                } else {
                    lo = mid;
                }
            }
        }
        if steps == before || steps >= limit || attempts >= max_attempts {
            break;
        }
    }
    (
        domain.args_at(&ranks).unwrap_or_else(|| args.to_vec()),
        steps,
    )
}

fn compare_search(
    comparer: &Comparer<'_>,
    params: &[TypeRef],
    options: &CompareOptions,
    report: &mut CompareReport,
) {
    let types = &comparer.old.types;
    let mut consts = const_ints(comparer.old);
    consts.extend(const_ints(comparer.new));
    consts.sort_unstable();
    consts.dedup();
    let max_seeds = usize::try_from(options.cases / 2).unwrap_or(usize::MAX);
    let seeds = boundary_seeds(params, &consts, max_seeds).unwrap_or_default();
    let mut budget = options.cases;
    let mut candidates = seeds
        .into_iter()
        .filter_map(|args| encode_args_tape(types, params, &args).map(|tape| (args, tape)));
    let mut random_index = 0_u64;
    while budget > 0 {
        let next = candidates.next().or_else(|| {
            let case = generate_case(types, params, options.seed, &report.export, random_index);
            random_index = random_index.saturating_add(1);
            case
        });
        let Some((args, tape)) = next else {
            break;
        };
        budget = budget.saturating_sub(1);
        match comparer.eval(&args) {
            Eval::Agree => report.cases_run = report.cases_run.saturating_add(1),
            Eval::Discard => report.discarded = report.discarded.saturating_add(1),
            Eval::Disagree(category, _) => {
                report.cases_run = report.cases_run.saturating_add(1);
                let (_, shrunk, steps) = shrink_tape_with(
                    &tape,
                    params,
                    types,
                    &category,
                    options.shrink_limit,
                    |candidate| comparer.category(candidate),
                );
                let witness = comparer
                    .confirm(shrunk, args.clone(), steps, false, category)
                    .or_else(|| comparer.confirm(args.clone(), args, 0, false, category));
                if let Some(witness) = witness {
                    report.status = VerificationStatus::Counterexample;
                    report.note = Some(String::from(
                        "minimized by deterministic shrinking; not proven to be the smallest \
                         disagreeing input",
                    ));
                    report.witness = Some(witness);
                    return;
                }
            }
        }
    }
    finish_without_witness(
        report,
        "bounded boundary-seeded and random search found no disagreement; this is not a proof \
         of equivalence",
    );
}

/// Turn a disagreement into a regression test for the new program that pins the old
/// program's result on the witness input.
///
/// The test fails against `new` until the two versions agree again (or until the expected
/// value is updated on purpose). Only witnesses where the old program returned a value can
/// become tests.
pub fn generate_compare_test(
    old: &Program,
    new: &Program,
    report: &CompareReport,
    test_name: &str,
) -> Result<GeneratedTest, TestGenError> {
    let witness = report.witness.as_ref().ok_or_else(|| {
        TestGenError::UnsupportedType(String::from("the report has no disagreement witness"))
    })?;
    if old.find_export(&report.export).is_none() {
        return Err(TestGenError::ExportNotFound(report.export.clone()));
    }
    let expected = match (&witness.old_value, &witness.kind) {
        (Some(value), _) => value.clone(),
        (
            None,
            DisagreementKind::OldTrappedNewReturned { trap, .. }
            | DisagreementKind::DifferentTrap { old: trap, .. },
        ) => {
            return Err(TestGenError::TrapOutcome {
                kind: trap.kind.to_string(),
                message: trap.message.clone(),
            });
        }
        (None, _) => {
            return Err(TestGenError::UnsupportedType(String::from(
                "the old program's result is unknown",
            )));
        }
    };
    let transcript = Transcript {
        version: TRANSCRIPT_VERSION,
        program_sha256: String::new(),
        export: report.export.clone(),
        args: witness.args.clone(),
        limits: Limits::default(),
        calls: Vec::new(),
        outcome: RecordedOutcome::Value(expected),
        stats: RunStats::default(),
    };
    let name = if test_name.is_empty() {
        format!("{} matches the previous version", report.export)
    } else {
        test_name.to_owned()
    };
    let mut generated = crate::testgen::test_from_transcript(
        new,
        &transcript,
        &TestGenOptions {
            test_name: name,
            ..TestGenOptions::default()
        },
    )?;
    generated.warnings.push(format!(
        "pins the old program's result ({}); the new program currently {}",
        witness.old_outcome, witness.new_outcome
    ));
    Ok(generated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzz::int_rank_key;

    #[test]
    fn int_ranks_round_trip_in_smallest_first_order() {
        for (min, max) in [(-3_i64, 5_i64), (-5, 2), (2, 6), (-6, -2), (0, 0), (-1, 1)] {
            let len = usize::try_from(max - min + 1).unwrap_or(0);
            let values = ordered_ints(min, max, len);
            assert_eq!(values.len(), len);
            let mut sorted = values.clone();
            sorted.sort_by_key(|&n| int_rank_key(n));
            assert_eq!(values, sorted, "{min}..={max}");
            for (rank, &n) in values.iter().enumerate() {
                assert_eq!(rank_of_int(min, max, n), u64::try_from(rank).ok());
            }
        }
        assert_eq!(int_at_rank(i64::MIN, i64::MAX, 0), Some(0));
        assert_eq!(int_at_rank(i64::MIN, i64::MAX, 2), Some(-1));
    }

    #[test]
    fn domain_iterates_every_tuple_once_in_graded_order() {
        let domain = InputDomain::new(vec![
            ParamDomain::IntRange { min: -1, max: 2 },
            ParamDomain::BoolBoth,
            ParamDomain::Explicit(vec![HostValue::Int(7), HostValue::Int(9)]),
        ]);
        assert_eq!(domain.cardinality(), Some(16));
        let all: Vec<Vec<HostValue>> = domain.iter_ordered(16).into_iter().flatten().collect();
        assert_eq!(all.len(), 16);
        let mut unique = all.clone();
        unique.sort_by_key(|t| format!("{t:?}"));
        unique.dedup();
        assert_eq!(unique.len(), 16);
        assert_eq!(
            all.first(),
            Some(&vec![
                HostValue::Int(0),
                HostValue::Bool(false),
                HostValue::Int(7)
            ])
        );
        assert!(domain.iter_ordered(15).is_none());
        let huge = InputDomain::new(vec![
            ParamDomain::IntRange {
                min: i64::MIN,
                max: i64::MAX,
            },
            ParamDomain::BoolBoth,
        ]);
        assert_eq!(huge.cardinality(), None);
    }
}
