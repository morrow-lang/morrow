//! Workload 5: refinement and contract soundness.
//!
//! Internal refinements (annotated `let`, record fields, internal parameters and results,
//! collection elements, enum payloads) have no runtime check: their correctness rests on the
//! static prover in `morrow-compiler` (`prove.rs`) being sound. This workload generates small
//! seeded programs around refined aliases over `Int` and `String`, refined record fields and
//! record aliases, enum payloads, collections of refined elements, `R.of`, `requires` /
//! `ensures`, annotated `let` bindings inside `requires` / `ensures` clauses and `where`
//! predicates (reached through `W.of` and the export prologue), and the narrowing forms the
//! prover models (`if`, `match` guards, integer range patterns, `&&` / `||` chains, early
//! `return`, loops). Guards and literals sit on the
//! predicate boundaries, and every program is paired with a variant that changes exactly one
//! of them (one constant off by one, one strictness flip, one dropped conjunct), so the prover
//! is exercised in both directions.
//!
//! Each accepted program runs for a sweep of boundary inputs on the VM and on the oracle in
//! refinement mode ([`oracle::eval_refined`]). Invariants:
//!
//! - if the compiler accepts a program, the oracle never observes a violated (or trapping)
//!   predicate at an internal site, for any input;
//! - VM and oracle agree on the value or trap kind for every input (runtime-checked sites
//!   included: export prologue, `R.of`, contracts).
//!
//! Rejections (`E0410`, `E0412`, `E0413`, `E0420`, `E0421`) are counted per code but never
//! treated as evidence of a reachable violation, since the prover may reject code that is
//! dynamically unreachable. They are still evaluated on the oracle, which shows that the
//! generator does produce real violations (the workload has teeth).
//!
//! Known prover gaps are listed in [`KNOWN_ISSUES`], keyed on their exact symptom, so the
//! test stays green until the product fix lands and the entry is removed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};

use morrow::{CompileLimits, HostValue, NoopHost, SourceId, TrapKind, Vm, compile_single};
use morrow_syntax::ast::Module;

use crate::dst::{DST_LIMITS, DstConfig, DstFailure, Rng};
use crate::oracle::{self, OracleConfig, OracleResult, RefineReport, RefineViolation, Site};

const WORKLOAD: &str = "workload5";

/// Diagnostic codes that reject a program for a refinement or contract proof.
const PROOF_CODES: [&str; 5] = ["E0410", "E0412", "E0413", "E0420", "E0421"];

// ---------------------------------------------------------------------------------------
// Known issues
// ---------------------------------------------------------------------------------------

/// A known prover gap, matched on its exact symptom.
pub struct KnownIssue {
    pub name: &'static str,
    pub description: &'static str,
    pub matches: fn(&RefineViolation) -> bool,
}

/// Prover gaps whose product fix is pending, matched on their exact symptom.
///
/// Remove an entry once the fix lands; the workload then fails if the symptom ever returns.
/// Empty: the gaps found so far are fixed. `let _: Pos = -5` compiled because a wildcard
/// binding got no slot, so its obligation was never recorded (fixed in check.rs). Annotated
/// `let` bindings inside contract clauses and `where` predicates were never proven (fixed in
/// prove.rs).
pub const KNOWN_ISSUES: &[KnownIssue] = &[];

/// Name of the known issue matching `v`, if any.
pub fn known_issue(v: &RefineViolation) -> Option<&'static str> {
    KNOWN_ISSUES.iter().find(|k| (k.matches)(v)).map(|k| k.name)
}

// ---------------------------------------------------------------------------------------
// Predicate model
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cmp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

impl Cmp {
    const fn sym(self) -> &'static str {
        match self {
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Eq => "==",
            Self::Ne => "!=",
        }
    }

    /// The minimal change: strict <-> non-strict (and `==` / `!=` to a one-sided bound).
    const fn flip(self) -> Self {
        match self {
            Self::Lt => Self::Le,
            Self::Le => Self::Lt,
            Self::Gt | Self::Eq => Self::Ge,
            Self::Ge | Self::Ne => Self::Gt,
        }
    }

    fn holds<T: Ord>(self, a: &T, b: &T) -> bool {
        match self {
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Gt => a > b,
            Self::Ge => a >= b,
            Self::Eq => a == b,
            Self::Ne => a != b,
        }
    }
}

const CMPS: [Cmp; 6] = [Cmp::Lt, Cmp::Le, Cmp::Gt, Cmp::Ge, Cmp::Eq, Cmp::Ne];
const BOUND_CMPS: [Cmp; 4] = [Cmp::Lt, Cmp::Le, Cmp::Gt, Cmp::Ge];

/// Wrap `subj` in parentheses unless it is a plain name.
fn paren(subj: &str) -> String {
    let simple = subj.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !subj.starts_with(|c: char| c.is_ascii_digit());
    if simple {
        subj.to_owned()
    } else {
        format!("({subj})")
    }
}

/// Predicate over an `Int` subject.
#[derive(Debug, Clone)]
enum IntPred {
    /// `self <op> k`
    Cmp(Cmp, i64),
    /// `self % m == r`
    Rem(i64, i64),
    /// `k / self <op> c` (traps when `self == 0`)
    Div(i64, Cmp, i64),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

impl IntPred {
    fn render(&self, subj: &str) -> String {
        let p = paren(subj);
        match self {
            Self::Cmp(op, k) => format!("{p} {} {k}", op.sym()),
            Self::Rem(m, r) => format!("{p} % {m} == {r}"),
            Self::Div(k, op, c) => format!("{k} / {p} {} {c}", op.sym()),
            Self::And(a, b) => format!("{} && {}", a.render_in(subj), b.render_in(subj)),
            Self::Or(a, b) => format!("{} || {}", a.render_in(subj), b.render_in(subj)),
        }
    }

    /// Rendering as an operand of `&&` / `||`.
    fn render_in(&self, subj: &str) -> String {
        match self {
            Self::And(..) | Self::Or(..) => format!("({})", self.render(subj)),
            _ => self.render(subj),
        }
    }

    /// `Some(truth)`, or `None` when evaluating the predicate traps.
    fn holds(&self, v: i64) -> Option<bool> {
        match self {
            Self::Cmp(op, k) => Some(op.holds(&v, k)),
            Self::Rem(m, r) => {
                let rem = if *m == -1 { Some(0) } else { v.checked_rem(*m) };
                rem.map(|x| x == *r)
            }
            Self::Div(k, op, c) => k.checked_div(v).map(|q| op.holds(&q, c)),
            Self::And(a, b) => {
                if a.holds(v)? {
                    b.holds(v)
                } else {
                    Some(false)
                }
            }
            Self::Or(a, b) => {
                if a.holds(v)? {
                    Some(true)
                } else {
                    b.holds(v)
                }
            }
        }
    }

    /// A minimally changed predicate. Consumes the RNG by structure only, so a perturbed
    /// and an unperturbed generation stay in lockstep.
    fn perturb(&self, rng: &mut Rng) -> Self {
        match self {
            Self::Cmp(op, k) => match rng.below(3) {
                0 => Self::Cmp(*op, k.saturating_sub(1)),
                1 => Self::Cmp(*op, k.saturating_add(1)),
                _ => Self::Cmp(op.flip(), *k),
            },
            Self::Rem(m, r) => {
                if rng.chance(50) {
                    Self::Rem(*m, r.saturating_add(1).checked_rem(*m).unwrap_or(0))
                } else {
                    Self::Rem(m.saturating_add(1), *r)
                }
            }
            Self::Div(k, op, c) => {
                if rng.chance(50) {
                    Self::Div(*k, *op, c.saturating_sub(1))
                } else {
                    Self::Div(*k, *op, c.saturating_add(1))
                }
            }
            Self::And(a, b) => {
                let pa = a.perturb(rng);
                let pb = b.perturb(rng);
                match rng.below(4) {
                    0 => Self::And(Box::new(pa), b.clone()),
                    1 => Self::And(a.clone(), Box::new(pb)),
                    2 => (**a).clone(),
                    _ => (**b).clone(),
                }
            }
            Self::Or(a, b) => {
                let pa = a.perturb(rng);
                let pb = b.perturb(rng);
                match rng.below(3) {
                    0 => Self::Or(Box::new(pa), b.clone()),
                    1 => Self::Or(a.clone(), Box::new(pb)),
                    _ => Self::And(a.clone(), b.clone()),
                }
            }
        }
    }

    /// Top-level conjuncts.
    fn conjuncts(&self) -> Vec<Self> {
        match self {
            Self::And(a, b) => {
                let mut out = a.conjuncts();
                out.extend(b.conjuncts());
                out
            }
            other => vec![other.clone()],
        }
    }

    /// Half-open interval `[lo, hi)` when the predicate is a conjunction of bounds.
    fn interval(&self) -> Option<(i64, i64)> {
        let mut lo = -40_i64;
        let mut hi = 41_i64;
        for c in self.conjuncts() {
            let Self::Cmp(op, k) = c else {
                return None;
            };
            match op {
                Cmp::Gt => lo = lo.max(k.saturating_add(1)),
                Cmp::Ge => lo = lo.max(k),
                Cmp::Lt => hi = hi.min(k),
                Cmp::Le => hi = hi.min(k.saturating_add(1)),
                Cmp::Eq | Cmp::Ne => return None,
            }
        }
        (lo < hi).then_some((lo, hi))
    }

    fn boundaries(&self, out: &mut BTreeSet<i64>) {
        let mut near = |k: i64| {
            out.insert(k.saturating_sub(1));
            out.insert(k);
            out.insert(k.saturating_add(1));
        };
        match self {
            Self::Cmp(_, k) => near(*k),
            Self::Rem(m, r) => {
                near(*r);
                near(r.saturating_sub(*m));
                near(r.saturating_add(*m));
                near(r.saturating_neg());
            }
            Self::Div(k, _, c) => {
                near(0);
                near(*c);
                if let Some(q) = k.checked_div(c.saturating_add(1)) {
                    near(q);
                }
                if let Some(q) = k.checked_div(*c) {
                    near(q);
                }
            }
            Self::And(a, b) | Self::Or(a, b) => {
                a.boundaries(out);
                b.boundaries(out);
            }
        }
    }
}

const PREFIXES: [&str; 4] = ["p", "pq", "q", "ab"];
const EXACTS: [&str; 7] = ["on", "off", "On", "o", "onn", "", "x"];

/// Predicate over a `String` subject.
#[derive(Debug, Clone)]
enum StrPred {
    /// `self.byte_len() <op> n` or `self.char_len() <op> n`
    Len {
        chars: bool,
        op: Cmp,
        n: i64,
    },
    /// `self.starts_with(p)`
    Starts(&'static str),
    /// `self == a || self == b`
    Exact(&'static str, &'static str),
    /// `!self.is_empty()`
    NotEmpty,
    And(Box<Self>, Box<Self>),
}

impl StrPred {
    fn render(&self, subj: &str) -> String {
        let p = paren(subj);
        match self {
            Self::Len { chars, op, n } => {
                let m = if *chars { "char_len" } else { "byte_len" };
                format!("{p}.{m}() {} {n}", op.sym())
            }
            Self::Starts(x) => format!("{p}.starts_with({x:?})"),
            Self::Exact(a, b) => format!("({p} == {a:?} || {p} == {b:?})"),
            Self::NotEmpty => format!("!{p}.is_empty()"),
            Self::And(a, b) => format!("{} && {}", a.render(subj), b.render(subj)),
        }
    }

    fn holds(&self, s: &str) -> bool {
        match self {
            Self::Len { chars, op, n } => {
                let len = if *chars { s.chars().count() } else { s.len() };
                op.holds(&i64::try_from(len).unwrap_or(i64::MAX), n)
            }
            Self::Starts(x) => s.starts_with(x),
            Self::Exact(a, b) => s == *a || s == *b,
            Self::NotEmpty => !s.is_empty(),
            Self::And(a, b) => a.holds(s) && b.holds(s),
        }
    }

    fn perturb(&self, rng: &mut Rng) -> Self {
        match self {
            Self::Len { chars, op, n } => match rng.below(3) {
                0 => Self::Len {
                    chars: *chars,
                    op: *op,
                    n: n.saturating_add(1),
                },
                1 => Self::Len {
                    chars: *chars,
                    op: *op,
                    n: n.saturating_sub(1),
                },
                _ => Self::Len {
                    chars: !*chars,
                    op: *op,
                    n: *n,
                },
            },
            Self::Starts(x) => Self::Starts(rng.pick(&PREFIXES, *x)),
            Self::Exact(a, b) => {
                let other = rng.pick(&EXACTS, *a);
                if rng.chance(50) {
                    Self::Exact(other, b)
                } else {
                    Self::Exact(a, other)
                }
            }
            Self::NotEmpty => Self::Len {
                chars: rng.chance(50),
                op: Cmp::Ge,
                n: 0,
            },
            Self::And(a, b) => {
                let pa = a.perturb(rng);
                let pb = b.perturb(rng);
                match rng.below(4) {
                    0 => Self::And(Box::new(pa), b.clone()),
                    1 => Self::And(a.clone(), Box::new(pb)),
                    2 => (**a).clone(),
                    _ => (**b).clone(),
                }
            }
        }
    }

    fn conjuncts(&self) -> Vec<Self> {
        match self {
            Self::And(a, b) => {
                let mut out = a.conjuncts();
                out.extend(b.conjuncts());
                out
            }
            other => vec![other.clone()],
        }
    }

    fn samples(&self, out: &mut BTreeSet<String>) {
        match self {
            Self::Len { n, .. } => {
                for len in [n.saturating_sub(1), *n, n.saturating_add(1)] {
                    let Ok(len) = usize::try_from(len) else {
                        continue;
                    };
                    let len = len.min(12);
                    out.insert("a".repeat(len));
                    out.insert("\u{e9}".repeat(len));
                    out.insert(format!("p{}", "\u{65e5}".repeat(len.saturating_sub(1))));
                }
            }
            Self::Starts(x) => {
                out.insert((*x).to_owned());
                out.insert(format!("{x}z"));
                out.insert(format!("z{x}"));
            }
            Self::Exact(a, b) => {
                out.insert((*a).to_owned());
                out.insert((*b).to_owned());
                out.insert(format!(" {a}"));
            }
            Self::NotEmpty => {
                out.insert(String::new());
                out.insert(String::from(" "));
            }
            Self::And(a, b) => {
                a.samples(out);
                b.samples(out);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Program generator
// ---------------------------------------------------------------------------------------

/// Int refined aliases the generator can target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntAlias {
    /// `type A = Int where ...`
    A,
    /// `type B = A where ...` (nested refinement)
    B,
    /// `type AP = A` (plain alias of a refined alias)
    Ap,
}

impl IntAlias {
    const fn name(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::Ap => "AP",
        }
    }
}

/// Optional extra export parameter whose refined contents the prologue checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Extra {
    None,
    OptA,
    ListA,
    Rec,
    /// `q: QW`, where the predicate of `QW` binds a refined `let`.
    Pred,
    /// `q: QW` with `type QW = R where ...`, whose predicate binds the refined field `a`
    /// (directly or in a helper it calls). The export prologue validates `a` first, so
    /// the binding holds even without a guard.
    PredRec,
}

/// A generated program with its input sweep.
#[derive(Debug, Clone)]
pub struct RefineProgram {
    /// Full source with every snippet.
    pub source: String,
    pub inputs: Vec<Vec<HostValue>>,
    /// Number of perturbation knobs consumed (the variant flips exactly one).
    pub knobs: u32,
    /// Declarations before the helpers.
    header: String,
    /// Helper functions with the snippet that introduced them (`None`: always kept).
    helpers: Vec<(Option<usize>, String)>,
    /// `pub fn main(...) -> Int [requires ...]` up to (excluding) the body.
    signature: String,
    /// Body lines before the snippets.
    prefix: Vec<String>,
    /// Independent snippets of `main`'s body.
    snippets: Vec<Vec<String>>,
}

/// Lines a snippet occupies in a rendered source (1-based, inclusive).
type LineSpans = Vec<(usize, usize, usize)>;

impl RefineProgram {
    /// Render the program keeping only the snippets in `keep`, with the line spans of each
    /// kept snippet and of its helpers.
    fn render(&self, keep: &[bool]) -> (String, LineSpans) {
        let kept = |i: usize| keep.get(i).copied().unwrap_or(true);
        let mut out = self.header.clone();
        let mut spans = Vec::new();
        let line_of = |text: &str| text.matches('\n').count().saturating_add(1);
        for (owner, h) in &self.helpers {
            if owner.is_some_and(|o| !kept(o)) {
                continue;
            }
            let start = line_of(&out);
            let _ = writeln!(out, "{h}");
            if let Some(o) = owner {
                spans.push((*o, start, line_of(&out)));
            }
        }
        let _ = writeln!(out, "{}\n{{", self.signature);
        for line in &self.prefix {
            let _ = writeln!(out, "{line}");
        }
        for (i, snippet) in self.snippets.iter().enumerate() {
            if !kept(i) {
                continue;
            }
            let start = line_of(&out);
            for line in snippet {
                let _ = writeln!(out, "{line}");
            }
            spans.push((i, start, line_of(&out).saturating_sub(1)));
        }
        let _ = writeln!(out, "    acc\n}}");
        (out, spans)
    }
}

struct Gen {
    rng: Rng,
    knobs: u32,
    flip: Option<u32>,
    next_id: u32,
    a: IntPred,
    b: Option<IntPred>,
    ap: bool,
    s: StrPred,
    /// `type RV = R where self.n <op> k`, used as the type of `O.inner`.
    rv: Option<(Cmp, i64)>,
    r_default_a: Option<i64>,
    r_default_t: String,
    helpers: Vec<String>,
    /// Refined `Int` values in scope at the top level of `main`: (expression, alias).
    known_ints: Vec<(String, IntAlias)>,
    known_strs: Vec<String>,
    has_y: bool,
}

/// Simple string literal pool for subjects and defaults.
const STR_LITS: [&str; 10] = [
    "", "a", "ab", "abcd", "abcde", "p", "pq", "on", "\u{e9}", "x",
];

fn str_lit(s: &str) -> String {
    format!("{s:?}")
}

// Generator methods name their Morrow-side locals and template pieces with single letters.
#[allow(clippy::many_single_char_names)]
impl Gen {
    fn fresh(&mut self, prefix: &str) -> String {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        format!("{prefix}{id}")
    }

    /// A perturbation decision: `pct`% perturbed in the base program; the variant flips
    /// exactly one decision.
    fn knob(&mut self, pct: u64) -> bool {
        let base = self.rng.chance(pct);
        let idx = self.knobs;
        self.knobs = self.knobs.saturating_add(1);
        base ^ (self.flip == Some(idx))
    }

    fn full_int(&self, t: IntAlias) -> IntPred {
        match (t, &self.b) {
            (IntAlias::B, Some(b)) => IntPred::And(Box::new(self.a.clone()), Box::new(b.clone())),
            _ => self.a.clone(),
        }
    }

    fn int_alias(&mut self) -> IntAlias {
        let mut options = vec![IntAlias::A];
        if self.b.is_some() {
            options.push(IntAlias::B);
        }
        if self.ap {
            options.push(IntAlias::Ap);
        }
        self.rng.pick(&options, IntAlias::A)
    }

    /// Guard for alias `t`: its full predicate, sometimes minimally perturbed.
    fn int_guard(&mut self, t: IntAlias) -> IntPred {
        let full = self.full_int(t);
        let alt = full.perturb(&mut self.rng);
        if self.knob(18) { alt } else { full }
    }

    fn str_guard(&mut self) -> StrPred {
        let alt = self.s.perturb(&mut self.rng);
        if self.knob(18) { alt } else { self.s.clone() }
    }

    /// Candidate values satisfying `p`, searched near its boundaries.
    fn valid_ints(p: &IntPred) -> Vec<i64> {
        let mut pool = BTreeSet::new();
        p.boundaries(&mut pool);
        for v in -12..=12 {
            pool.insert(v);
        }
        pool.into_iter()
            .filter(|v| p.holds(*v) == Some(true) && v.unsigned_abs() < 1_000_000)
            .collect()
    }

    /// An `Int` literal for alias `t`: valid, sometimes nudged off the boundary.
    fn int_lit(&mut self, t: IntAlias) -> i64 {
        let full = self.full_int(t);
        let valid = Self::valid_ints(&full);
        let v = self.rng.pick(&valid, 0);
        let nudge = self.rng.pick(&[-1_i64, 1, -2, 2, 7], 1);
        if self.knob(12) {
            v.saturating_add(nudge)
        } else {
            v
        }
    }

    fn str_lit_for(&mut self) -> String {
        let valid: Vec<&str> = STR_LITS
            .iter()
            .copied()
            .filter(|s| self.s.holds(s))
            .collect();
        let v = self.rng.pick(&valid, "a");
        let other = self.rng.pick(&STR_LITS, "");
        str_lit(if self.knob(12) { other } else { v })
    }

    /// An `Int` subject expression for a guarded introduction.
    fn int_subject(&mut self) -> String {
        let k = self.rng.pick(&[1_i64, 2, 3, 5], 1);
        let m = self.rng.pick(&[2_i64, 3, 7, 10], 2);
        let lit = self.int_lit(IntAlias::A);
        let y = if self.has_y { "y" } else { "x" };
        let known = if self.known_ints.is_empty() {
            None
        } else {
            let i = self.rng.below_usize(self.known_ints.len());
            self.known_ints.get(i).map(|(e, _)| e.clone())
        };
        match self.rng.below(24) {
            0..=7 => String::from("x"),
            8..=10 => y.to_owned(),
            11 => format!("x + {k}"),
            12 => format!("x - {k}"),
            13 => String::from("x * 2"),
            14 => format!("x % {m}"),
            15 => String::from("x / 2"),
            16 => String::from("-x"),
            17 => match self.rng.below(3) {
                0 => String::from("x.abs()"),
                1 => format!("x.min({lit})"),
                _ => format!("x.max({lit})"),
            },
            18 => format!("{y} - x"),
            19 => lit.to_string(),
            _ => match known {
                Some(v) => match self.rng.below(5) {
                    0 | 1 => v,
                    2 => format!("{} + 1", paren(&v)),
                    3 => format!("{} - 1", paren(&v)),
                    _ => format!("{} * 2", paren(&v)),
                },
                None => String::from("x"),
            },
        }
    }

    fn str_subject(&mut self) -> String {
        let lit = self.str_lit_for();
        let suffix = self.rng.pick(&["z", "", "\u{e9}", "p"], "z");
        let known = if self.known_strs.is_empty() {
            None
        } else {
            let i = self.rng.below_usize(self.known_strs.len());
            self.known_strs.get(i).cloned()
        };
        match self.rng.below(14) {
            0..=4 => String::from("s"),
            5 => String::from("s.trim()"),
            12 => String::from("s.to_lowercase()"),
            13 => String::from("s.to_uppercase()"),
            6 => format!("{} + s", str_lit(suffix)),
            7 => format!("s + {}", str_lit(suffix)),
            8 => lit,
            9 => String::from("s.to_ascii_lower()"),
            _ => known.map_or_else(
                || String::from("s"),
                |k| format!("{k} + {}", str_lit(suffix)),
            ),
        }
    }

    /// Usually bind a compound subject to a local first, so guards narrow a place.
    fn bind_subject(&mut self, e: String, ind: &str, out: &mut Vec<String>) -> String {
        if paren(&e) == e || !self.rng.chance(70) {
            return e;
        }
        let m = self.fresh("m");
        out.push(format!("{ind}let {m} = {e}"));
        m
    }

    // ----- introductions --------------------------------------------------------------

    /// Statements introducing `e` where alias `t` (or the record field `a: A`) is expected.
    #[allow(clippy::too_many_lines)]
    fn int_intro(&mut self, t: IntAlias, e: &str, ind: &str, out: &mut Vec<String>) {
        let tn = t.name();
        let v = self.fresh("v");
        let lit = self.int_lit(t);
        let lit_a = self.int_lit(IntAlias::A);
        let d = self.rng.pick(&[1_i64, 2, -1, 0, 3], 1);
        let kind = self.rng.below(23);
        let lit_a2 = self.int_lit(IntAlias::A);
        let shape_pick = self.rng.below(6);
        let mut push = |line: String| out.push(format!("{ind}{line}"));
        let r_init = |a: &str| format!("R(a: {a})");
        match kind {
            0 | 1 => {
                push(format!("let {v}: {tn} = {e}"));
                push(format!("acc += {v} % 1000"));
            }
            2 => push(format!("let _: {tn} = {e}")),
            3 => {
                push(format!("let mut {v}: {tn} = {lit}"));
                push(format!("acc += {v} % 1000"));
                push(format!("{v} = {e}"));
                push(format!("acc += {v} % 1000"));
            }
            4 => push(format!("acc += hp_{}({e})", tn.to_ascii_lowercase())),
            5 => {
                let n = if self.rng.chance(50) { "x" } else { "3" };
                push(format!("let {v} = R(a: {e}, n: {n})"));
                push(format!("acc += {v}.a % 1000"));
            }
            6 => {
                let base = self.fresh("rb");
                push(format!("let {base} = {}", r_init(&lit_a.to_string())));
                push(format!("let {v} = R(..{base}, a: {e})"));
                push(format!("acc += {v}.a % 1000"));
            }
            7 => {
                push(format!("let mut {v} = {}", r_init(&lit_a.to_string())));
                push(format!("{v}.a = {e}"));
                push(format!("acc += {v}.a % 1000"));
            }
            8 => {
                let op = self.rng.pick(&["+=", "-=", "*=", "/=", "%="], "+=");
                let rhs = if matches!(op, "/=" | "%=") && d == 0 {
                    1
                } else {
                    d
                };
                push(format!("let mut {v} = {}", r_init(e)));
                push(format!("{v}.a {op} {rhs}"));
                push(format!("acc += {v}.a % 1000"));
            }
            9 => {
                push(format!(
                    "let mut {v} = O(inner: {})",
                    r_init(&lit_a.to_string())
                ));
                push(format!("{v}.inner.a = {e}"));
                if self.rv.is_some() && self.rng.chance(50) {
                    let n = self.int_subject();
                    push(format!("{v}.inner.n = {n}"));
                }
                push(format!("acc += {v}.inner.a % 1000 + {v}.k"));
            }
            10 => {
                let p = self.fresh("p");
                push(format!("let {v} = E::P({e})"));
                push(format!("match {v} {{"));
                push(format!("    E::P({p}) => {{"));
                push(format!("        acc += {p} % 1000"));
                push(String::from("    }"));
                push(String::from("    _ => {}"));
                push(String::from("}"));
            }
            11 => {
                push(format!("let mut {v}: List<{tn}> = []"));
                push(format!("{v}.push({e})"));
                push(format!("acc += {v}.len()"));
            }
            12 => {
                let idx = self.rng.pick(&[0_i64, 0, 1], 0);
                push(format!("let mut {v}: List<{tn}> = [{lit}]"));
                if self.rng.chance(50) {
                    push(format!("{v}[{idx}] = {e}"));
                } else {
                    push(format!("{v}.set({idx}, {e})"));
                }
                push(format!("acc += {v}[0] % 1000"));
            }
            13 => {
                push(format!("let mut {v}: Map<String, {tn}> = [:]"));
                if self.rng.chance(50) {
                    push(format!("{v}.insert(s, {e})"));
                } else {
                    push(format!("{v}[s] = {e}"));
                }
                push(format!("acc += {v}.len()"));
            }
            14 => {
                push(format!("let {v}: Option<{tn}> = Some({e})"));
                push(format!("acc += {v}.unwrap_or(0) % 1000"));
            }
            15 => {
                push(format!("let {v}: Result<{tn}, String> = Ok({e})"));
                push(format!("acc += {v}.unwrap_or(0) % 1000"));
            }
            16 => {
                let op = self.rng.pick(&["+=", "-=", "*=", "/=", "%="], "+=");
                let rhs = if matches!(op, "/=" | "%=") && d == 0 {
                    2
                } else {
                    d
                };
                push(format!("let mut {v}: {tn} = {e}"));
                push(format!("{v} {op} {rhs}"));
                push(format!("acc += {v} % 1000"));
            }
            17 => {
                push(format!("let mut {v} = [{}]", r_init(&lit_a.to_string())));
                push(format!("{v}[0].a = {e}"));
                push(format!("acc += {v}[0].a % 1000"));
            }
            18 => {
                push(format!("let mut {v}: List<{tn}> = [{lit}]"));
                push(format!("{v} = [{e}, {lit}]"));
                push(format!("acc += {v}.len()"));
            }
            19 => {
                // Writes into refined containers inside a record.
                push(format!("let mut {v} = L()"));
                push(match shape_pick {
                    0 => format!("{v}.xs.push({e})"),
                    1 => format!("{v}.xs[0] = {e}"),
                    2 => format!("{v}.o = Some({e})"),
                    3 => format!("{v}.m[s] = {e}"),
                    4 => format!("{v}.m.insert(s, {e})"),
                    _ => format!("{v}.xs = [{e}, {lit_a2}]"),
                });
                push(format!("acc += {v}.xs.len() + {v}.m.len()"));
            }
            20 => {
                // Refined containers at record construction and update.
                push(match shape_pick {
                    0 | 1 => format!("let {v} = L(xs: [{e}, {lit_a2}])"),
                    2 => format!("let {v} = L(o: Some({e}))"),
                    3 => format!("let {v} = L(m: [\"k\": {e}])"),
                    _ => format!("let {v} = L(..L(), o: Some({e}))"),
                });
                push(format!("acc += {v}.xs.len() + {v}.o.unwrap_or(0) % 1000"));
            }
            22 => {
                // Refined parameter and result of a generic helper.
                let tag = if shape_pick < 3 { "s" } else { "acc" };
                push(format!("let {v}: A = gpick({tag}, {e})"));
                push(format!("acc += {v} % 1000"));
            }
            _ => {
                // Refined containers as enum payloads, read back through a match.
                let z = self.fresh("z");
                let w = self.fresh("w");
                let ys = self.fresh("ys");
                if shape_pick < 3 {
                    push(format!("let {v} = F::Many([{lit_a2}, {e}])"));
                } else {
                    push(format!("let {v} = F::Maybe(Some({e}))"));
                }
                push(format!("match {v} {{"));
                push(format!("    F::Many({ys}) => {{"));
                push(format!("        for {z} in {ys} {{"));
                push(format!("            let {w}: A = {z}"));
                push(format!("            acc += {w} % 1000"));
                push(String::from("        }"));
                push(String::from("    }"));
                push(format!("    F::Maybe(Some({z})) => {{"));
                push(format!("        let {w}: A = {z}"));
                push(format!("        acc += {w} % 1000"));
                push(String::from("    }"));
                push(String::from("    _ => {}"));
                push(String::from("}"));
            }
        }
    }

    fn str_intro(&mut self, e: &str, ind: &str, out: &mut Vec<String>) {
        let v = self.fresh("t");
        let lit = self.str_lit_for();
        let lit_a = self.int_lit(IntAlias::A);
        let kind = self.rng.below(11);
        let mut push = |line: String| out.push(format!("{ind}{line}"));
        match kind {
            0 | 1 => {
                push(format!("let {v}: S = {e}"));
                push(format!("acc += {v}.byte_len()"));
            }
            2 => push(format!("let _: S = {e}")),
            3 => {
                push(format!("let mut {v}: S = {lit}"));
                push(format!("{v} = {e}"));
                push(format!("acc += {v}.byte_len()"));
            }
            4 => push(format!("acc += hs({e})")),
            5 => {
                push(format!("let {v} = R(a: {lit_a}, t: {e})"));
                push(format!("acc += {v}.t.char_len()"));
            }
            6 => {
                let base = self.fresh("rb");
                push(format!("let {base} = R(a: {lit_a})"));
                push(format!("let {v} = R(..{base}, t: {e})"));
                push(format!("acc += {v}.t.byte_len()"));
            }
            7 => {
                push(format!("let mut {v} = R(a: {lit_a})"));
                push(format!("{v}.t = {e}"));
                push(format!("acc += {v}.t.byte_len()"));
            }
            8 => {
                let suffix = self.rng.pick(&["z", "", "\u{e9}"], "z");
                push(format!("let mut {v}: S = {e}"));
                push(format!("{v} += {}", str_lit(suffix)));
                push(format!("acc += {v}.byte_len()"));
            }
            9 => {
                push(format!("let mut {v}: List<S> = []"));
                push(format!("{v}.push({e})"));
                push(format!("acc += {v}.len()"));
            }
            _ => {
                push(format!("let {v}: Option<S> = Some({e})"));
                push(format!("acc += {v}.unwrap_or(\"\").byte_len()"));
            }
        }
    }

    // ----- contexts ---------------------------------------------------------------------

    /// One `Int` snippet at indentation `ind`: a narrowing context and an introduction.
    #[allow(clippy::too_many_lines)]
    fn int_snippet(&mut self, ind: &str, top: bool, out: &mut Vec<String>) {
        let t = self.int_alias();
        let g = self.int_guard(t);
        let e = self.int_subject();
        let e = self.bind_subject(e, ind, out);
        let inner = format!("{ind}    ");
        let kind = self.rng.below(31);
        let k = self.rng.pick(&[0_i64, 1, -1, 5, 10], 0);
        if kind >= 16 {
            return self.int_snippet_more(kind, t, &g, &e, ind, out);
        }
        match kind {
            0 | 1 => {
                out.push(format!("{ind}if {} {{", g.render(&e)));
                self.int_intro(t, &e, &inner, out);
                out.push(format!("{ind}}}"));
            }
            2 => {
                out.push(format!("{ind}if !({}) {{", g.render(&e)));
                out.push(format!("{inner}acc += 1"));
                out.push(format!("{ind}}} else {{"));
                self.int_intro(t, &e, &inner, out);
                out.push(format!("{ind}}}"));
            }
            3 if top => {
                out.push(format!("{ind}if !({}) {{", g.render(&e)));
                out.push(format!("{inner}return acc"));
                out.push(format!("{ind}}}"));
                self.int_intro(t, &e, ind, out);
            }
            3 | 4 => {
                let n = self.fresh("n");
                out.push(format!("{ind}match {e} {{"));
                out.push(format!("{inner}{n} if {} => {{", g.render(&n)));
                self.int_intro(t, &n, &format!("{inner}    "), out);
                out.push(format!("{inner}}}"));
                out.push(format!("{inner}_ => {{}}"));
                out.push(format!("{ind}}}"));
            }
            5 | 6 => {
                let n = self.fresh("n");
                let of = if self.knob(15) { self.int_alias() } else { t };
                let of = if of == IntAlias::Ap { IntAlias::A } else { of };
                out.push(format!("{ind}match {}.of({e}) {{", of.name()));
                out.push(format!("{inner}Some({n}) => {{"));
                self.int_intro(t, &n, &format!("{inner}    "), out);
                out.push(format!("{inner}}}"));
                out.push(format!("{inner}None => {{"));
                out.push(format!("{inner}    acc += 3"));
                out.push(format!("{inner}}}"));
                out.push(format!("{ind}}}"));
            }
            7 => {
                let mut parts: Vec<String> =
                    g.conjuncts().iter().map(|c| c.render_in(&e)).collect();
                if self.rng.chance(50) {
                    parts.push(format!("{} != {k}", paren(&e)));
                }
                out.push(format!("{ind}if {} {{", parts.join(" && ")));
                self.int_intro(t, &e, &inner, out);
                out.push(format!("{ind}}}"));
            }
            8 => {
                let mut parts: Vec<String> = g
                    .conjuncts()
                    .iter()
                    .map(|c| format!("!({})", c.render(&e)))
                    .collect();
                if self.rng.chance(50) {
                    parts.push(format!("{} == {k}", paren(&e)));
                }
                out.push(format!("{ind}if {} {{", parts.join(" || ")));
                out.push(format!("{inner}acc += 1"));
                out.push(format!("{ind}}} else {{"));
                self.int_intro(t, &e, &inner, out);
                out.push(format!("{ind}}}"));
            }
            9 => {
                for (i, c) in g.conjuncts().iter().enumerate() {
                    let kw = if i == 0 { "if" } else { "} else if" };
                    out.push(format!("{ind}{kw} !({}) {{", c.render(&e)));
                    out.push(format!("{inner}acc += {}", i.saturating_add(1)));
                }
                out.push(format!("{ind}}} else {{"));
                self.int_intro(t, &e, &inner, out);
                out.push(format!("{ind}}}"));
            }
            10 => {
                let m = self.fresh("m");
                out.push(format!("{ind}let {m} = {e}"));
                if let Some((lo, hi)) = g.interval() {
                    let inclusive = self.rng.chance(50) && hi > lo.saturating_add(1);
                    let pat = if inclusive {
                        format!("{lo}..={}", hi.saturating_sub(1))
                    } else {
                        format!("{lo}..{hi}")
                    };
                    out.push(format!("{ind}match {m} {{"));
                    out.push(format!("{inner}{pat} => {{"));
                } else {
                    out.push(format!("{ind}match {} {{", g.render(&m)));
                    out.push(format!("{inner}true => {{"));
                }
                self.int_intro(t, &m, &format!("{inner}    "), out);
                out.push(format!("{inner}}}"));
                out.push(format!("{inner}_ => {{}}"));
                out.push(format!("{ind}}}"));
            }
            11 => {
                let i = self.fresh("i");
                let lo = self.int_lit(IntAlias::A).saturating_sub(4);
                let span = self.rng.pick(&[3_i64, 6, 9], 3);
                out.push(format!(
                    "{ind}for {i} in {lo}..{} {{",
                    lo.saturating_add(span)
                ));
                out.push(format!("{inner}if {} {{", g.render(&i)));
                self.int_intro(t, &i, &format!("{inner}    "), out);
                out.push(format!("{inner}}}"));
                out.push(format!("{ind}}}"));
            }
            12 => {
                // Loop-carried refined variable.
                let c = self.fresh("c");
                let w = self.fresh("w");
                let lit = self.int_lit(t);
                let d = self.rng.pick(&[1_i64, -1, 2], 1);
                let next = format!("{c} + {d}");
                out.push(format!("{ind}let mut {c}: {} = {lit}", t.name()));
                out.push(format!("{ind}let mut {w} = 0"));
                if self.rng.chance(50) {
                    out.push(format!("{ind}while {w} < 4 && {} {{", g.render_in(&next)));
                    out.push(format!("{inner}{c} += {d}"));
                    out.push(format!("{inner}{w} += 1"));
                } else {
                    out.push(format!("{ind}for _ in 0..4 {{"));
                    out.push(format!("{inner}if {} {{", g.render(&next)));
                    out.push(format!("{inner}    {c} = {next}"));
                    out.push(format!("{inner}}}"));
                }
                out.push(format!("{ind}}}"));
                out.push(format!("{ind}acc += {c} % 1000"));
            }
            13 => {
                // `requires` on an internal helper returning the refined alias.
                let h = self.fresh("hq");
                self.helpers.push(format!(
                    "fn {h}(n: Int) -> {}\n    requires {}\n{{\n    n\n}}\n",
                    t.name(),
                    g.render("n")
                ));
                self.int_intro(t, &format!("{h}({e})"), ind, out);
            }
            14 => {
                // Internal helper whose result is refined, narrowed inside the helper.
                let h = self.fresh("hr");
                let lit = self.int_lit(t);
                let early = self.rng.chance(50);
                let body = if early {
                    format!(
                        "    if !({}) {{\n        return {lit}\n    }}\n    n\n",
                        g.render("n")
                    )
                } else {
                    format!("    if {} {{ n }} else {{ {lit} }}\n", g.render("n"))
                };
                let ensures = if self.rng.chance(30) {
                    format!("\n    ensures {}", self.full_int(t).render("result"))
                } else {
                    String::new()
                };
                self.helpers.push(format!(
                    "fn {h}(n: Int) -> {}{ensures}\n{{\n{body}}}\n",
                    t.name()
                ));
                self.int_intro(t, &format!("{h}({e})"), ind, out);
            }
            _ => {
                // No guard: a literal, or arithmetic on a value already known refined.
                let subj = if self.rng.chance(50) || self.known_ints.is_empty() {
                    self.int_lit(t).to_string()
                } else {
                    e
                };
                self.int_intro(t, &subj, ind, out);
            }
        }
    }

    /// Contexts where narrowing meets mutation, fallthrough, literal patterns, shadowing,
    /// `Option` narrowing, `?`, and refined record aliases.
    #[allow(clippy::too_many_lines)]
    fn int_snippet_more(
        &mut self,
        kind: u64,
        t: IntAlias,
        g: &IntPred,
        e: &str,
        ind: &str,
        out: &mut Vec<String>,
    ) {
        let inner = format!("{ind}    ");
        let deeper = format!("{inner}    ");
        let d = self.rng.pick(&[1_i64, -1, 2, 0, 5], 1);
        let m = self.fresh("m");
        match kind {
            16 => {
                // Mutation between the narrowing and the introduction.
                let op = self.rng.pick(&["+=", "-=", "*=", "/=", "%="], "+=");
                let rhs = if matches!(op, "/=" | "%=") && d == 0 {
                    2
                } else {
                    d
                };
                out.push(format!("{ind}let mut {m} = {e}"));
                out.push(format!("{ind}if {} {{", g.render(&m)));
                out.push(format!("{inner}{m} {op} {rhs}"));
                self.int_intro(t, &m, &inner, out);
                out.push(format!("{ind}}}"));
            }
            17 => {
                // A side effect inside the condition.
                out.push(format!("{ind}let mut {m} = {e}"));
                if self.rng.chance(50) {
                    out.push(format!("{ind}if {} && {{", g.render_in(&m)));
                    out.push(format!("{inner}{m} += {d}"));
                    out.push(format!("{inner}true"));
                    out.push(format!("{ind}}} {{"));
                } else {
                    out.push(format!("{ind}if {{"));
                    out.push(format!("{inner}{m} += {d}"));
                    out.push(format!("{inner}true"));
                    out.push(format!("{ind}}} && {} {{", g.render_in(&m)));
                }
                self.int_intro(t, &m, &inner, out);
                out.push(format!("{ind}}}"));
            }
            18 => {
                // `while` narrowing with the loop variable changing in the body.
                let w = self.fresh("w");
                let before = self.rng.chance(40);
                out.push(format!("{ind}let mut {m} = {e}"));
                out.push(format!("{ind}let mut {w} = 0"));
                out.push(format!("{ind}while {w} < 3 && {} {{", g.render_in(&m)));
                if before {
                    out.push(format!("{inner}{m} += {d}"));
                }
                self.int_intro(t, &m, &inner, out);
                if !before {
                    out.push(format!("{inner}{m} += {d}"));
                }
                out.push(format!("{inner}{w} += 1"));
                out.push(format!("{ind}}}"));
            }
            19 => {
                // A failed guard falls through to the next arm.
                let n = self.fresh("n");
                out.push(format!("{ind}match {e} {{"));
                out.push(format!("{inner}{n} if !({}) => {{", g.render(&n)));
                out.push(format!("{deeper}acc += 1"));
                out.push(format!("{inner}}}"));
                out.push(format!("{inner}{m} => {{"));
                self.int_intro(t, &m, &deeper, out);
                out.push(format!("{inner}}}"));
                out.push(format!("{ind}}}"));
            }
            20 => {
                // Literal and or-patterns on boundary values.
                let mut cands = BTreeSet::new();
                g.boundaries(&mut cands);
                let cands: Vec<i64> = cands.into_iter().collect();
                let k1 = self.rng.pick(&cands, 0);
                let k2 = self.rng.pick(&cands, 1);
                let pat = if k1 == k2 {
                    k1.to_string()
                } else {
                    format!("{k1} | {k2}")
                };
                out.push(format!("{ind}let {m} = {e}"));
                out.push(format!("{ind}match {m} {{"));
                out.push(format!("{inner}{pat} => {{"));
                self.int_intro(t, &m, &deeper, out);
                out.push(format!("{inner}}}"));
                out.push(format!("{inner}_ => {{}}"));
                out.push(format!("{ind}}}"));
            }
            21 => {
                // Shadowing a narrowed name with a changed value.
                out.push(format!("{ind}let {m} = {e}"));
                out.push(format!("{ind}if {} {{", g.render(&m)));
                out.push(format!("{inner}let {m} = {m} - {d}"));
                self.int_intro(t, &m, &inner, out);
                out.push(format!("{ind}}}"));
            }
            22 => {
                // `Option` narrowed by `!= None`, then matched (optionally guarded).
                let of = if t == IntAlias::Ap { IntAlias::A } else { t };
                let p = self.fresh("p");
                out.push(format!("{ind}let {m} = {}.of({e})", of.name()));
                out.push(format!("{ind}if {m} != None {{"));
                out.push(format!("{inner}match {m} {{"));
                let target = if self.rng.chance(30) {
                    let t2 = self.int_alias();
                    let g2 = self.int_guard(t2);
                    out.push(format!("{deeper}Some({p}) if {} => {{", g2.render(&p)));
                    t2
                } else {
                    out.push(format!("{deeper}Some({p}) => {{"));
                    t
                };
                self.int_intro(target, &p, &format!("{deeper}    "), out);
                out.push(format!("{deeper}}}"));
                out.push(format!("{deeper}_ => {{}}"));
                out.push(format!("{inner}}}"));
                out.push(format!("{ind}}}"));
            }
            23 => {
                // `?` on `R.of` inside a helper returning `Option<T>`.
                let h = self.fresh("hz");
                let of = if t == IntAlias::Ap { IntAlias::A } else { t };
                let ret = match self.rng.below(4) {
                    0 => String::from("n"),
                    1 => format!("p - {d}"),
                    _ => String::from("p"),
                };
                self.helpers.push(format!(
                    "fn {h}(n: Int) -> Option<{}> {{
    let p = {}.of(n)?
    Some({ret})
}}
",
                    t.name(),
                    of.name()
                ));
                let p = self.fresh("p");
                out.push(format!("{ind}match {h}({e}) {{"));
                out.push(format!("{inner}Some({p}) => {{"));
                self.int_intro(t, &p, &deeper, out);
                out.push(format!("{inner}}}"));
                out.push(format!("{inner}None => {{}}"));
                out.push(format!("{ind}}}"));
            }
            24 => {
                // `if let` on `R.of`.
                let of = if t == IntAlias::Ap { IntAlias::A } else { t };
                let p = self.fresh("p");
                out.push(format!("{ind}if let Some({p}) = {}.of({e}) {{", of.name()));
                self.int_intro(t, &p, &inner, out);
                out.push(format!("{ind}}}"));
            }
            25 => {
                // `let ... else` on `R.of` (the `else` returns, so the binding narrows the
                // rest of the body).
                let of = if t == IntAlias::Ap { IntAlias::A } else { t };
                let p = self.fresh("p");
                out.push(format!(
                    "{ind}let Some({p}) = {}.of({e}) else {{",
                    of.name()
                ));
                out.push(format!("{inner}return acc"));
                out.push(format!("{ind}}}"));
                self.int_intro(t, &p, ind, out);
            }
            26 => {
                // `while let` draining a refined list.
                let xs = self.fresh("xs");
                let p = self.fresh("p");
                let l1 = self.int_lit(t);
                let tn = t.name();
                out.push(format!("{ind}let mut {xs}: List<{tn}> = [{l1}, {e}]"));
                out.push(format!("{ind}while let Some({p}) = {xs}.pop() {{"));
                self.int_intro(t, &p, &inner, out);
                out.push(format!("{ind}}}"));
            }
            27 | 28 => self.guard_mutation_snippet(kind == 28, t, g, e, ind, out),
            _ if self.rv.is_some() => self.rv_snippet(e, ind, out),
            _ => {
                // Element facts of a refined list: reads, iteration and derived lists.
                let xs = self.fresh("xs");
                let l1 = self.int_lit(t);
                let l2 = self.int_lit(t);
                let tn = t.name();
                out.push(format!("{ind}let mut {xs}: List<{tn}> = [{l1}, {l2}]"));
                match self.rng.below(7) {
                    0 => {
                        let z = self.fresh("z");
                        out.push(format!("{ind}for {z} in {xs} {{"));
                        self.int_intro(t, &z, &inner, out);
                        out.push(format!("{ind}}}"));
                    }
                    1 => {
                        let ys = self.fresh("ys");
                        out.push(format!("{ind}let {ys}: List<{tn}> = {xs}.concat([{e}])"));
                        out.push(format!("{ind}acc += {ys}.len()"));
                    }
                    2 => {
                        let ys = self.fresh("ys");
                        let derived = self.rng.pick(
                            &["reverse()", "slice(0, 1)", "unique()", "slice(1, 5)"],
                            "reverse()",
                        );
                        out.push(format!("{ind}let {ys}: List<{tn}> = {xs}.{derived}"));
                        out.push(format!("{ind}acc += {ys}.len()"));
                    }
                    3 => {
                        let o = self.fresh("o");
                        out.push(format!("{ind}let {o}: Option<{tn}> = {xs}.get({d})"));
                        out.push(format!("{ind}acc += {o}.unwrap_or(0) % 1000"));
                    }
                    4 => {
                        let op = self.rng.pick(&["+=", "-=", "*="], "+=");
                        out.push(format!("{ind}{xs}[0] {op} {d}"));
                        out.push(format!("{ind}acc += {xs}[0] % 1000"));
                    }
                    5 => {
                        out.push(format!("{ind}{xs}[1] = {xs}[0] + {d}"));
                        out.push(format!("{ind}acc += {xs}[1] % 1000"));
                    }
                    _ => {
                        let z = self.fresh("z");
                        out.push(format!("{ind}match {xs}.get(1) {{"));
                        out.push(format!("{inner}Some({z}) => {{"));
                        self.int_intro(t, &format!("{z} + {d}"), &deeper, out);
                        out.push(format!("{inner}}}"));
                        out.push(format!("{inner}None => {{}}"));
                        out.push(format!("{ind}}}"));
                    }
                }
            }
        }
    }

    /// A `match` whose failing guard changes the scrutinee's place, then a later arm with
    /// the same pattern. A field or nested field scrutinee is read once, so the later
    /// pattern matches the old value while the place holds the new one; a local scrutinee
    /// is read again for every arm.
    fn guard_mutation_snippet(
        &mut self,
        local: bool,
        t: IntAlias,
        g: &IntPred,
        e: &str,
        ind: &str,
        out: &mut Vec<String>,
    ) {
        let inner = format!("{ind}    ");
        let deeper = format!("{inner}    ");
        let m = self.fresh("m");
        let lit_a = self.int_lit(IntAlias::A);
        let d = self.rng.pick(&[1_i64, -1, 3, 0, 100], 1);
        let place = if local {
            out.push(format!("{ind}let mut {m} = {e}"));
            m
        } else if self.rv.is_none() && self.rng.chance(40) {
            out.push(format!(
                "{ind}let mut {m} = O(inner: R(a: {lit_a}, n: {e}))"
            ));
            format!("{m}.inner.n")
        } else {
            out.push(format!("{ind}let mut {m} = R(a: {lit_a}, n: {e})"));
            format!("{m}.n")
        };
        let pat = match g.interval() {
            Some((lo, hi)) if hi > lo.saturating_add(1) && self.rng.chance(70) => {
                format!("{lo}..={}", hi.saturating_sub(1))
            }
            Some((lo, hi)) if hi > lo => format!("{lo}..{hi}"),
            _ => {
                let mut cands = BTreeSet::new();
                g.boundaries(&mut cands);
                let cands: Vec<i64> = cands.into_iter().collect();
                self.rng.pick(&cands, 0).to_string()
            }
        };
        // The place itself, a record holding it, the whole local, or a sibling field
        // (which leaves the place as it was).
        let nested = place.ends_with(".inner.n");
        let root = place.split('.').next().unwrap_or_default().to_string();
        let change = match self.rng.below(8) {
            0 => format!("{place} += {d}"),
            1 if nested => format!("{root}.inner = R(a: {lit_a}, n: {place} + {d})"),
            2 if nested => format!("{root} = O(inner: R(a: {lit_a}, n: {d}))"),
            2 if !local => format!("{root} = R(a: {lit_a}, n: {d})"),
            3 if nested && self.rng.chance(50) => format!("{root}.k += {d}"),
            3 if nested => format!("{root}.inner.a = {}", self.int_lit(IntAlias::A)),
            3 if !local => format!("{root}.a = {}", self.int_lit(IntAlias::A)),
            // Rebuilding a record from itself: around the place, or the place itself.
            4 if nested && self.rng.chance(50) => format!(
                "{root}.inner = R(..{root}.inner, a: {})",
                self.int_lit(IntAlias::A)
            ),
            4 if nested => format!("{root} = O(..{root}, k: {d})"),
            4 if !local => format!("{root} = R(..{root}, a: {})", self.int_lit(IntAlias::A)),
            5 if nested => format!("{root}.inner = R(..{root}.inner, n: {d})"),
            5 if !local => format!("{root} = R(..{root}, n: {d})"),
            _ => format!("{place} = {d}"),
        };
        let truth = if self.rng.chance(80) {
            String::from("false")
        } else {
            format!("{place} > 1000")
        };
        out.push(format!("{ind}match {place} {{"));
        out.push(format!("{inner}{pat} if {{"));
        out.push(format!("{deeper}{change}"));
        out.push(format!("{deeper}{truth}"));
        out.push(format!("{inner}}} => {{"));
        out.push(format!("{deeper}acc += 1"));
        out.push(format!("{inner}}}"));
        out.push(format!("{inner}{pat} => {{"));
        self.int_intro(t, &place, &deeper, out);
        out.push(format!("{inner}}}"));
        out.push(format!("{inner}_ => {{}}"));
        out.push(format!("{ind}}}"));
    }

    /// Refined record alias `RV = R where self.n <op> k`: narrowing on a field, then
    /// building, updating or replacing an `O.inner: RV`.
    fn rv_snippet(&mut self, e: &str, ind: &str, out: &mut Vec<String>) {
        let Some((op, k)) = self.rv else {
            return;
        };
        let inner = format!("{ind}    ");
        let pred = IntPred::Cmp(op, k);
        let alt = pred.perturb(&mut self.rng);
        let g = if self.knob(18) { alt } else { pred.clone() };
        let lit_a = self.int_lit(IntAlias::A);
        let valid_n = Self::valid_ints(&pred);
        let n_ok = self.rng.pick(&valid_n, 0);
        let d = self.rng.pick(&[1_i64, -1, 3, 0], 1);
        let r = self.fresh("r");
        let o = self.fresh("o");
        match self.rng.below(5) {
            0 => {
                out.push(format!("{ind}let mut {r} = R(a: {lit_a}, n: {e})"));
                out.push(format!("{ind}if {} {{", g.render(&format!("{r}.n"))));
                if self.rng.chance(40) {
                    out.push(format!("{inner}{r}.n += {d}"));
                }
                out.push(format!("{inner}let {o} = O(inner: {r})"));
                out.push(format!("{inner}acc += {o}.inner.n % 1000"));
                out.push(format!("{ind}}}"));
            }
            1 => {
                let rb = self.fresh("rb");
                out.push(format!("{ind}if {} {{", g.render(e)));
                out.push(format!("{inner}let {rb} = R(a: {lit_a}, n: {n_ok})"));
                out.push(format!("{inner}let {o}: RV = R(..{rb}, n: {e})"));
                out.push(format!("{inner}acc += {o}.n % 1000"));
                out.push(format!("{ind}}}"));
            }
            2 => {
                out.push(format!(
                    "{ind}let mut {o} = O(inner: R(a: {lit_a}, n: {n_ok}))"
                ));
                out.push(format!("{ind}if {} {{", g.render(e)));
                out.push(format!("{inner}{o}.inner = R(a: {lit_a}, n: {e})"));
                out.push(format!("{ind}}}"));
                out.push(format!("{ind}acc += {o}.inner.n % 1000"));
            }
            3 => {
                out.push(format!(
                    "{ind}let mut {o} = O(inner: R(a: {lit_a}, n: {n_ok}))"
                ));
                let op = self.rng.pick(&["+=", "-=", "="], "+=");
                out.push(format!(
                    "{ind}if {} {{",
                    g.render(&format!("{o}.inner.n + {d}"))
                ));
                out.push(format!("{inner}{o}.inner.n {op} {d}"));
                out.push(format!("{ind}}}"));
                out.push(format!("{ind}acc += {o}.inner.n % 1000"));
            }
            _ => {
                out.push(format!("{ind}let {r}: RV = R(a: {lit_a}, n: {n_ok})"));
                out.push(format!("{ind}let mut {o} = O(inner: {r})"));
                out.push(format!("{ind}{o}.inner.a = {lit_a}"));
                out.push(format!("{ind}{o}.k = {e}"));
                out.push(format!("{ind}acc += {o}.inner.n % 1000 + {o}.k % 1000"));
            }
        }
    }

    #[allow(clippy::too_many_lines)] // one flat table of snippet shapes
    fn str_snippet(&mut self, ind: &str, top: bool, out: &mut Vec<String>) {
        let g = self.str_guard();
        let e = self.str_subject();
        let e = self.bind_subject(e, ind, out);
        let inner = format!("{ind}    ");
        match self.rng.below(12) {
            0 | 1 => {
                out.push(format!("{ind}if {} {{", g.render(&e)));
                self.str_intro(&e, &inner, out);
                out.push(format!("{ind}}}"));
            }
            9 => {
                // Mutation between the narrowing and the introduction.
                let m = self.fresh("m");
                let suffix = self.rng.pick(&["z", "", "\u{e9}"], "z");
                out.push(format!("{ind}let mut {m} = {e}"));
                out.push(format!("{ind}if {} {{", g.render(&m)));
                out.push(format!("{inner}{m} += {}", str_lit(suffix)));
                self.str_intro(&m, &inner, out);
                out.push(format!("{ind}}}"));
            }
            10 => {
                // Exact-value narrowing.
                let lit = self.rng.pick(&EXACTS, "on");
                let other = self.rng.pick(&EXACTS, "off");
                let op = if self.rng.chance(70) { "==" } else { "!=" };
                let m = self.fresh("m");
                out.push(format!("{ind}let {m} = {e}"));
                if op == "==" {
                    out.push(format!(
                        "{ind}if {m} == {} || {m} == {} {{",
                        str_lit(lit),
                        str_lit(other)
                    ));
                } else {
                    out.push(format!("{ind}if {m} != {} {{", str_lit(lit)));
                    out.push(format!("{inner}acc += 1"));
                    out.push(format!("{ind}}} else {{"));
                }
                self.str_intro(&m, &inner, out);
                out.push(format!("{ind}}}"));
            }
            11 => {
                // `match` on string literals.
                let lit = self.rng.pick(&EXACTS, "on");
                let m = self.fresh("m");
                out.push(format!("{ind}let {m} = {e}"));
                out.push(format!("{ind}match {m} {{"));
                out.push(format!("{inner}{} => {{", str_lit(lit)));
                self.str_intro(&m, &format!("{inner}    "), out);
                out.push(format!("{inner}}}"));
                out.push(format!("{inner}_ => {{}}"));
                out.push(format!("{ind}}}"));
            }
            2 if top => {
                out.push(format!("{ind}if !({}) {{", g.render(&e)));
                out.push(format!("{inner}return acc"));
                out.push(format!("{ind}}}"));
                self.str_intro(&e, ind, out);
            }
            2 | 3 => {
                let n = self.fresh("n");
                out.push(format!("{ind}match {e} {{"));
                out.push(format!("{inner}{n} if {} => {{", g.render(&n)));
                self.str_intro(&n, &format!("{inner}    "), out);
                out.push(format!("{inner}}}"));
                out.push(format!("{inner}_ => {{}}"));
                out.push(format!("{ind}}}"));
            }
            4 | 5 => {
                let n = self.fresh("n");
                out.push(format!("{ind}match S.of({e}) {{"));
                out.push(format!("{inner}Some({n}) => {{"));
                self.str_intro(&n, &format!("{inner}    "), out);
                out.push(format!("{inner}}}"));
                out.push(format!("{inner}None => {{}}"));
                out.push(format!("{ind}}}"));
            }
            6 => {
                let parts: Vec<String> = g
                    .conjuncts()
                    .iter()
                    .map(|c| format!("!({})", c.render(&e)))
                    .collect();
                out.push(format!("{ind}if {} {{", parts.join(" || ")));
                out.push(format!("{inner}acc += 1"));
                out.push(format!("{ind}}} else {{"));
                self.str_intro(&e, &inner, out);
                out.push(format!("{ind}}}"));
            }
            7 => {
                let h = self.fresh("hs");
                let lit = self.str_lit_for();
                self.helpers.push(format!(
                    "fn {h}(n: String) -> S {{\n    if {} {{ n }} else {{ {lit} }}\n}}\n",
                    g.render("n")
                ));
                self.str_intro(&format!("{h}({e})"), ind, out);
            }
            _ => {
                let lit = self.str_lit_for();
                self.str_intro(&lit, ind, out);
            }
        }
    }

    fn snippet(&mut self, ind: &str, top: bool, out: &mut Vec<String>) {
        match self.rng.below(100) {
            0..=59 => self.int_snippet(ind, top, out),
            60..=84 => self.str_snippet(ind, top, out),
            _ => self.clause_snippet(ind, out),
        }
    }

    /// An annotated `let` inside a contract clause or a `where` predicate, which only the
    /// prover checks: a `requires` binding of the guarded parameter, an `ensures` binding
    /// of `result`, or a predicate binding of `self` reached through `W.of`.
    fn clause_snippet(&mut self, ind: &str, out: &mut Vec<String>) {
        let kind = self.rng.below(5);
        let e = self.int_subject();
        let e = self.bind_subject(e, ind, out);
        let h = self.fresh("hc");
        if kind >= 3 {
            let w = self.fresh("W");
            let decl = self.pred_alias(&w);
            self.helpers.push(decl);
            self.of_call(&w, &h, &e, ind, out);
            return;
        }
        let t = self.int_alias();
        let g = self.int_guard(t);
        let lit = self.int_lit(t);
        let call_guard = self.rng.chance(50);
        let early = self.rng.chance(50);
        let separate = self.rng.chance(50);
        let bind = self.let_binding(t);
        if kind == 2 && separate {
            // `ensures` over an `Option` result: a returned `T.of(n)` has a `T` payload,
            // and so has `Some(n)` behind the guard.
            let of = if t == IntAlias::Ap { IntAlias::A } else { t };
            let body = if early && self.rng.chance(50) {
                // The early return sits inside the `T.of` argument: it is not a `T.of`
                // result and gets no `T` payload for free.
                format!(
                    "    {}.of(if {} {{ return Some(n) }} else {{ n }})\n",
                    of.name(),
                    g.render("n")
                )
            } else if early {
                format!(
                    "    if {} {{\n        return Some(n)\n    }}\n    {}.of(n)\n",
                    g.render("n"),
                    of.name()
                )
            } else {
                format!("    {}.of(n)\n", of.name())
            };
            // Or the payload is read before the match: the `Some` and `None` outcomes of a
            // returned `T.of(n)` must stay apart.
            let ensures = if self.rng.chance(50) {
                format!(
                    "match result {{\n        Some(m) => {},\n        None => true,\n    }}",
                    bind("m")
                )
            } else {
                format!(
                    "{{\n        let u = result.unwrap_or(0)\n        match result {{\n            Some(_) => {},\n            None => true,\n        }}\n    }}",
                    bind("u")
                )
            };
            self.helpers.push(format!(
                "fn {h}(n: Int) -> Option<Int>\n    ensures {ensures}\n{{\n{body}}}\n"
            ));
            out.push(format!("{ind}acc += {h}({e}).unwrap_or(0) % 1000"));
            return;
        }
        if kind == 2 {
            // `ensures`: `result` is the narrowed parameter or a literal.
            let body = if early {
                format!(
                    "    if !({}) {{\n        return {lit}\n    }}\n    n\n",
                    g.render("n")
                )
            } else {
                format!("    if {} {{ n }} else {{ {lit} }}\n", g.render("n"))
            };
            self.helpers.push(format!(
                "fn {h}(n: Int) -> Int\n    ensures {}\n{{\n{body}}}\n",
                bind("result")
            ));
            out.push(format!("{ind}acc += {h}({e}) % 1000"));
            return;
        }
        // `requires`: the guard narrows the parameter, in an earlier clause or as the left
        // operand of `&&`.
        let clauses = if separate {
            format!("    requires {}\n    requires {}", g.render("n"), bind("n"))
        } else {
            format!("    requires {} && {}", g.render_in("n"), bind("n"))
        };
        self.helpers.push(format!(
            "fn {h}(n: Int) -> Int\n{clauses}\n{{\n    n % 1000\n}}\n"
        ));
        if call_guard {
            out.push(format!("{ind}if {} {{", g.render(&e)));
            out.push(format!("{ind}    acc += {h}({e})"));
            out.push(format!("{ind}}}"));
        } else {
            out.push(format!("{ind}acc += {h}({e})"));
        }
    }

    /// A block binding a value as alias `t`, named or `_`, as a function of the value.
    fn let_binding(&mut self, t: IntAlias) -> impl Fn(&str) -> String + use<> {
        let bound = if self.rng.chance(50) {
            self.fresh("c")
        } else {
            String::from("_")
        };
        let tail = if bound == "_" {
            String::from("true")
        } else {
            format!("{bound} == {bound}")
        };
        let tn = t.name();
        move |value: &str| {
            format!("{{\n        let {bound}: {tn} = {value}\n        {tail}\n    }}")
        }
    }

    /// Declaration of refined alias `w` whose predicate binds `self` (or a value off by
    /// one) as a refined alias: over `Int` behind a guard on `self`, or over that alias,
    /// whose own predicate the runtime checks first.
    fn pred_alias(&mut self, w: &str) -> String {
        let t = self.int_alias();
        let g = self.int_guard(t);
        let d = self.rng.pick(&[1_i64, -1, 2], 1);
        let shift = self.knob(18);
        let bind = self.let_binding(t);
        if self.rng.chance(50) {
            format!(
                "type {w} = Int where {} && {}\n",
                g.render_in("self"),
                bind("self")
            )
        } else {
            let value = if shift {
                format!("self + {d}")
            } else {
                String::from("self")
            };
            format!("type {w} = {} where {}\n", t.name(), bind(&value))
        }
    }

    /// `match W.of(e)`, passing a present value to a helper `h` that takes a `W`.
    fn of_call(&mut self, w: &str, h: &str, e: &str, ind: &str, out: &mut Vec<String>) {
        let n = self.fresh("n");
        self.helpers
            .push(format!("fn {h}(p: {w}) -> Int {{\n    p % 1000\n}}\n"));
        out.push(format!("{ind}match {w}.of({e}) {{"));
        out.push(format!("{ind}    Some({n}) => {{"));
        out.push(format!("{ind}        acc += {h}({n})"));
        out.push(format!("{ind}    }}"));
        out.push(format!("{ind}    None => {{"));
        out.push(format!("{ind}        acc += 2"));
        out.push(format!("{ind}    }}"));
        out.push(format!("{ind}}}"));
    }

    // ----- declarations -----------------------------------------------------------------

    fn random_int_pred(rng: &mut Rng) -> IntPred {
        let k = rng.pick(&[-5_i64, -1, 0, 1, 3, 7, 10, 100], 0);
        let span = rng.pick(&[1_i64, 2, 5, 10, 50], 5);
        match rng.below(10) {
            0..=2 => IntPred::Cmp(rng.pick(&BOUND_CMPS, Cmp::Gt), k),
            3 | 4 => IntPred::And(
                Box::new(IntPred::Cmp(Cmp::Ge, k)),
                Box::new(IntPred::Cmp(Cmp::Le, k.saturating_add(span))),
            ),
            5 => IntPred::Cmp(Cmp::Ne, k),
            6 => {
                let m = rng.pick(&[2_i64, 3, 5], 2);
                let r = rng.below(2);
                IntPred::Rem(m, i64::try_from(r).unwrap_or(0))
            }
            7 => IntPred::Or(
                Box::new(IntPred::Cmp(Cmp::Lt, k)),
                Box::new(IntPred::Cmp(Cmp::Gt, k.saturating_add(span))),
            ),
            8 => IntPred::And(
                Box::new(IntPred::Cmp(rng.pick(&BOUND_CMPS, Cmp::Gt), k)),
                Box::new(IntPred::Cmp(Cmp::Ne, k.saturating_add(span))),
            ),
            _ => IntPred::Div(100, rng.pick(&CMPS, Cmp::Gt), rng.pick(&[0_i64, 2, 10], 2)),
        }
    }

    fn random_str_pred(rng: &mut Rng) -> StrPred {
        let n = rng.pick(&[0_i64, 1, 2, 3, 4], 3);
        match rng.below(7) {
            0 | 1 => StrPred::Len {
                chars: rng.chance(50),
                op: rng.pick(&BOUND_CMPS, Cmp::Le),
                n,
            },
            2 => StrPred::Starts(rng.pick(&PREFIXES, "p")),
            3 => StrPred::Exact("on", "off"),
            4 => StrPred::NotEmpty,
            _ => StrPred::And(
                Box::new(StrPred::NotEmpty),
                Box::new(StrPred::Len {
                    chars: rng.chance(50),
                    op: Cmp::Le,
                    n: n.saturating_add(1),
                }),
            ),
        }
    }
}

/// Generate the program for `seed`; `flip` perturbs exactly one knob (the paired variant).
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one declaration template
pub fn generate(seed: u64, flip: Option<u32>) -> RefineProgram {
    let mut rng = Rng::new(seed);
    let a = Gen::random_int_pred(&mut rng);
    let b = rng
        .chance(40)
        .then(|| Gen::random_int_pred(&mut rng))
        .filter(|b| !matches!(b, IntPred::Div(..)));
    let ap = rng.chance(30);
    let s = Gen::random_str_pred(&mut rng);
    let rv = rng.chance(40).then(|| {
        (
            rng.pick(&BOUND_CMPS, Cmp::Lt),
            rng.pick(&[0_i64, 3, 5, 10], 5),
        )
    });
    let mut g = Gen {
        rng,
        knobs: 0,
        flip,
        next_id: 0,
        a,
        b,
        ap,
        s,
        rv,
        r_default_a: None,
        r_default_t: String::new(),
        helpers: Vec::new(),
        known_ints: Vec::new(),
        known_strs: Vec::new(),
        has_y: true,
    };
    g.r_default_a = g.rng.chance(60).then(|| g.int_lit(IntAlias::A));
    g.r_default_t = g.str_lit_for();

    let mut src = String::new();
    let _ = writeln!(src, "type A = Int where {}", g.a.render("self"));
    if let Some(b) = g.b.clone() {
        // Sometimes `B` sits on a chain of trivially refined links, up to the 64-alias
        // limit (B, AK62 .. AK1, A), and every predicate on it must still be checked.
        let links = if g.rng.chance(20) {
            g.rng.pick(&[1_usize, 8, 62], 1)
        } else {
            0
        };
        let mut parent = String::from("A");
        for k in 1..=links {
            let _ = writeln!(src, "type AK{k} = {parent} where true");
            parent = format!("AK{k}");
        }
        let _ = writeln!(src, "type B = {parent} where {}", b.render("self"));
    }
    if g.ap {
        let _ = writeln!(src, "type AP = A");
    }
    let _ = writeln!(src, "type S = String where {}", g.s.render("self"));
    let a_default = g
        .r_default_a
        .map_or_else(String::new, |v| format!(" = {v}"));
    let _ = writeln!(
        src,
        "record R {{\n    a: A{a_default},\n    n: Int = 0,\n    t: S = {},\n}}",
        g.r_default_t
    );
    let inner_ty = match g.rv {
        Some((op, k)) => {
            let _ = writeln!(src, "type RV = R where self.n {} {k}", op.sym());
            "RV"
        }
        None => "R",
    };
    let _ = writeln!(
        src,
        "record O {{\n    inner: {inner_ty},\n    k: Int = 0,\n}}"
    );
    let _ = writeln!(src, "enum E {{\n    P(A),\n    Q(Int),\n    Z,\n}}");
    let xs_default = if g.rng.chance(50) {
        String::from("[]")
    } else {
        format!("[{}]", g.int_lit(IntAlias::A))
    };
    let _ = writeln!(
        src,
        "record L {{\n    xs: List<A> = {xs_default},\n    o: Option<A> = None,\n    m: Map<String, A> = [:],\n}}"
    );
    let _ = writeln!(
        src,
        "enum F {{\n    Many(List<A>),\n    Maybe(Option<A>),\n    Nothing,\n}}"
    );
    let _ = writeln!(src, "fn hp_a(p: A) -> Int {{\n    p % 1000\n}}");
    if g.b.is_some() {
        let _ = writeln!(src, "fn hp_b(p: B) -> Int {{\n    p % 1000\n}}");
    }
    if g.ap {
        let _ = writeln!(src, "fn hp_ap(p: AP) -> Int {{\n    p % 1000\n}}");
    }
    let _ = writeln!(src, "fn hs(p: S) -> Int {{\n    p.char_len()\n}}");
    let _ = writeln!(src, "fn gpick<T>(tag: T, p: A) -> A {{\n    p\n}}");

    // Export signature: `x` is sometimes refined (checked in the prologue), and an extra
    // parameter sometimes carries refined contents.
    let x_ty = if g.rng.chance(25) {
        Some(g.int_alias())
    } else {
        None
    };
    let s_refined = g.rng.chance(10);
    let extra = match g.rng.below(10) {
        0 => Extra::OptA,
        1 => Extra::ListA,
        2 => Extra::Rec,
        3 if g.rng.chance(40) => Extra::PredRec,
        3 => Extra::Pred,
        _ => Extra::None,
    };
    // The export prologue evaluates this predicate on host input; the prover owes its
    // binding a proof at the declaration.
    if extra == Extra::Pred {
        let decl = g.pred_alias("QW");
        src.push_str(&decl);
    }
    if extra == Extra::PredRec {
        let guard = g.int_guard(IntAlias::A);
        let guarded = g.rng.chance(50);
        let plain = g.let_binding(IntAlias::A);
        // Dividing by the bound field traps DivisionByZero if a predicate ever ran on an
        // unvalidated `a == 0`; the field check traps AssertionFailed first.
        let divide = g.rng.chance(50);
        let bind = move |value: &str| {
            if divide {
                format!("{{\n        let dv: A = {value}\n        100 / dv >= 0\n    }}")
            } else {
                plain(value)
            }
        };
        let guard = if guarded {
            format!("{} && ", guard.render_in("self.a"))
        } else {
            String::new()
        };
        if g.rng.chance(50) {
            let _ = writeln!(src, "type QW = R where {guard}{}", bind("self.a"));
        } else {
            let _ = writeln!(src, "fn hq(r: R) -> Bool {}", bind("r.a"));
            let _ = writeln!(src, "type QW = R where {guard}hq(self)");
        }
    }
    let mut params = vec![
        format!("x: {}", x_ty.map_or("Int", IntAlias::name)),
        String::from("y: Int"),
        format!("s: {}", if s_refined { "S" } else { "String" }),
    ];
    match extra {
        Extra::OptA => params.push(String::from("q: Option<A>")),
        Extra::ListA => params.push(String::from("q: List<A>")),
        Extra::Rec => params.push(String::from("q: R")),
        Extra::Pred | Extra::PredRec => params.push(String::from("q: QW")),
        Extra::None => {}
    }
    if let Some(t) = x_ty {
        g.known_ints.push((String::from("x"), t));
    }
    if s_refined {
        g.known_strs.push(String::from("s"));
    }
    let requires = if g.rng.chance(20) {
        let t = g.int_alias();
        let pred = g.int_guard(t);
        format!("\n    requires {}", pred.render("y"))
    } else {
        String::new()
    };

    let mut body = vec![String::from("    let mut acc = 0")];
    match extra {
        Extra::OptA => {
            body.push(String::from("    match q {"));
            body.push(String::from("        Some(qa) => {"));
            g.int_intro(IntAlias::A, "qa", "            ", &mut body);
            body.push(String::from("        }"));
            body.push(String::from("        None => {}"));
            body.push(String::from("    }"));
        }
        Extra::ListA => {
            body.push(String::from("    for qa in q {"));
            g.int_intro(IntAlias::A, "qa", "        ", &mut body);
            body.push(String::from("    }"));
        }
        Extra::Rec => {
            g.known_ints.push((String::from("q.a"), IntAlias::A));
            g.known_strs.push(String::from("q.t"));
        }
        Extra::Pred => body.push(String::from("    acc += q % 1000")),
        Extra::PredRec => body.push(String::from("    acc += q.a % 1000")),
        Extra::None => {}
    }
    let count = g.rng.below_usize(4).saturating_add(2);
    let mut snippets = Vec::new();
    let mut helpers: Vec<(Option<usize>, String)> =
        g.helpers.drain(..).map(|h| (None, h)).collect();
    for i in 0..count {
        let mut lines = Vec::new();
        g.snippet("    ", true, &mut lines);
        snippets.push(lines);
        helpers.extend(g.helpers.drain(..).map(|h| (Some(i), h)));
    }
    let inputs = gen_inputs(&mut g, extra);
    let mut prog = RefineProgram {
        source: String::new(),
        inputs,
        knobs: g.knobs,
        header: src,
        helpers,
        signature: format!("pub fn main({}) -> Int{requires}", params.join(", ")),
        prefix: body,
        snippets,
    };
    prog.source = prog.render(&[]).0;
    prog
}

/// A sweep of inputs around every predicate boundary in the program.
#[allow(clippy::many_single_char_names)] // short names for the generated parameters
fn gen_inputs(g: &mut Gen, extra: Extra) -> Vec<Vec<HostValue>> {
    let mut ints = BTreeSet::from([0_i64, 1, -1, 2, -2, 5, 7, 100, -100]);
    g.a.boundaries(&mut ints);
    if let Some(b) = &g.b {
        b.boundaries(&mut ints);
    }
    if let Some((_, k)) = g.rv {
        ints.insert(k);
    }
    let ints: Vec<i64> = ints.into_iter().collect();
    let mut strs: BTreeSet<String> = STR_LITS
        .iter()
        .chain(&[
            "\u{130}", "\u{df}", "\u{1c5}x", "PQ", "On", " on ", "p\u{e9}",
        ])
        .map(|s| (*s).to_owned())
        .collect();
    g.s.samples(&mut strs);
    let strs: Vec<String> = strs.into_iter().collect();
    let rng = &mut g.rng;
    let pick_int = |rng: &mut Rng| {
        if rng.chance(4) {
            rng.pick(
                &[
                    i64::MIN,
                    i64::MAX,
                    i64::MIN.saturating_add(1),
                    i64::MAX.saturating_sub(1),
                ],
                0,
            )
        } else {
            rng.pick(&ints, 0)
        }
    };
    let mut out = Vec::new();
    for _ in 0..12 {
        let x = pick_int(rng);
        let y = pick_int(rng);
        let si = rng.below_usize(strs.len());
        let s = strs.get(si).cloned().unwrap_or_default();
        let mut args = vec![HostValue::Int(x), HostValue::Int(y), HostValue::String(s)];
        let qa = pick_int(rng);
        match extra {
            Extra::OptA => args.push(if rng.chance(30) {
                HostValue::Variant {
                    type_name: String::from("Option"),
                    variant_name: String::from("None"),
                    fields: Vec::new(),
                }
            } else {
                HostValue::Variant {
                    type_name: String::from("Option"),
                    variant_name: String::from("Some"),
                    fields: vec![HostValue::Int(qa)],
                }
            }),
            Extra::ListA => {
                let n = rng.below(4);
                let items = (0..n).map(|_| HostValue::Int(pick_int(rng))).collect();
                args.push(HostValue::List(items));
            }
            Extra::Rec | Extra::PredRec => {
                let ti = rng.below_usize(strs.len());
                let n = pick_int(rng);
                args.push(HostValue::Record {
                    type_name: String::from("R"),
                    fields: vec![
                        HostValue::Int(qa),
                        HostValue::Int(n),
                        HostValue::String(strs.get(ti).cloned().unwrap_or_default()),
                    ],
                });
            }
            Extra::Pred => args.push(HostValue::Int(qa)),
            Extra::None => {}
        }
        out.push(args);
    }
    out
}

// ---------------------------------------------------------------------------------------
// Workload driver
// ---------------------------------------------------------------------------------------

/// Aggregate workload 5 statistics.
#[derive(Debug, Default, Clone)]
pub struct Workload5Stats {
    pub seeds: u64,
    pub failures: Vec<DstFailure>,
    /// Programs generated (base plus distinct variants).
    pub programs: u64,
    pub accepted: u64,
    /// Programs accepted after dropping the snippets the diagnostics pointed into.
    pub repaired: u64,
    pub rejected_e0410: u64,
    pub rejected_e0412: u64,
    pub rejected_e0413: u64,
    pub rejected_e0420: u64,
    pub rejected_e0421: u64,
    /// Programs rejected with a non-refinement diagnostic (generator imprecision).
    pub other_compile_errors: u64,
    /// Rejected programs on which the oracle observed a real internal violation.
    pub rejected_with_violation: u64,
    /// Accepted programs that reached at least one internal refinement obligation.
    pub accepted_with_obligations: u64,
    /// Inputs run on both VM and oracle.
    pub inputs: u64,
    pub vm_runs: u64,
    pub oracle_runs: u64,
    pub agreed: u64,
    pub oracle_skipped: u64,
    pub values: u64,
    pub traps: u64,
    pub assertion_traps: u64,
    /// Obligations reached per site kind (accepted programs).
    pub sites: BTreeMap<Site, u64>,
    pub internal_held: u64,
    pub internal_failed: u64,
    pub internal_trapped: u64,
    pub runtime_held: u64,
    pub runtime_failed: u64,
    pub runtime_trapped: u64,
    /// Internal violations on accepted programs explained by [`KNOWN_ISSUES`].
    pub known_issue_hits: u64,
}

impl fmt::Display for Workload5Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "workload5:")?;
        for (k, v) in self.counters() {
            write!(f, " {k}={v}")?;
        }
        write!(f, " failures={}", self.failures.len())
    }
}

impl Workload5Stats {
    /// Add another shard's statistics.
    pub fn merge(&mut self, other: Self) {
        self.seeds = self.seeds.saturating_add(other.seeds);
        self.add_counts(&other);
        self.failures.extend(other.failures);
    }

    fn add_counts(&mut self, o: &Self) {
        let pairs: [(&mut u64, u64); 26] = [
            (&mut self.programs, o.programs),
            (&mut self.accepted, o.accepted),
            (&mut self.repaired, o.repaired),
            (&mut self.rejected_e0410, o.rejected_e0410),
            (&mut self.rejected_e0412, o.rejected_e0412),
            (&mut self.rejected_e0413, o.rejected_e0413),
            (&mut self.rejected_e0420, o.rejected_e0420),
            (&mut self.rejected_e0421, o.rejected_e0421),
            (&mut self.other_compile_errors, o.other_compile_errors),
            (&mut self.rejected_with_violation, o.rejected_with_violation),
            (
                &mut self.accepted_with_obligations,
                o.accepted_with_obligations,
            ),
            (&mut self.inputs, o.inputs),
            (&mut self.vm_runs, o.vm_runs),
            (&mut self.oracle_runs, o.oracle_runs),
            (&mut self.agreed, o.agreed),
            (&mut self.oracle_skipped, o.oracle_skipped),
            (&mut self.values, o.values),
            (&mut self.traps, o.traps),
            (&mut self.assertion_traps, o.assertion_traps),
            (&mut self.internal_held, o.internal_held),
            (&mut self.internal_failed, o.internal_failed),
            (&mut self.internal_trapped, o.internal_trapped),
            (&mut self.runtime_held, o.runtime_held),
            (&mut self.runtime_failed, o.runtime_failed),
            (&mut self.runtime_trapped, o.runtime_trapped),
            (&mut self.known_issue_hits, o.known_issue_hits),
        ];
        for (into, from) in pairs {
            *into = into.saturating_add(from);
        }
        for (site, n) in &o.sites {
            let e = self.sites.entry(*site).or_insert(0);
            *e = e.saturating_add(*n);
        }
    }

    /// Actual VM executions performed.
    pub const fn vm_runs(&self) -> u64 {
        self.vm_runs
    }

    fn site(&self, site: Site) -> u64 {
        self.sites.get(&site).copied().unwrap_or(0)
    }

    /// Stable (key, value) counters for the soak JSON report.
    pub fn counters(&self) -> Vec<(&'static str, u64)> {
        let mut out = vec![
            ("seeds", self.seeds),
            ("programs", self.programs),
            ("accepted", self.accepted),
            ("repaired", self.repaired),
            ("rejected_e0410", self.rejected_e0410),
            ("rejected_e0412", self.rejected_e0412),
            ("rejected_e0413", self.rejected_e0413),
            ("rejected_e0420", self.rejected_e0420),
            ("rejected_e0421", self.rejected_e0421),
            ("other_compile_errors", self.other_compile_errors),
            ("rejected_with_violation", self.rejected_with_violation),
            ("accepted_with_obligations", self.accepted_with_obligations),
            ("inputs", self.inputs),
            ("vm_runs", self.vm_runs),
            ("oracle_runs", self.oracle_runs),
            ("agreed", self.agreed),
            ("oracle_skipped", self.oracle_skipped),
            ("values", self.values),
            ("traps", self.traps),
            ("assertion_traps", self.assertion_traps),
            ("internal_held", self.internal_held),
            ("internal_failed", self.internal_failed),
            ("internal_trapped", self.internal_trapped),
            ("runtime_held", self.runtime_held),
            ("runtime_failed", self.runtime_failed),
            ("runtime_trapped", self.runtime_trapped),
            ("known_issue_hits", self.known_issue_hits),
        ];
        for site in Site::ALL {
            out.push((site_key(site), self.site(site)));
        }
        out
    }

    /// Coverage thresholds; call only after merging all shards, and only from
    /// [`crate::workload::MIN_COVERAGE_SEEDS`] seeds on.
    pub fn check_coverage(&self) -> Result<(), String> {
        let mut problems = Vec::new();
        let pct = |part: u64, whole: u64| part.saturating_mul(100).checked_div(whole).unwrap_or(0);
        let compiled = self.accepted.saturating_add(self.repaired);
        if pct(compiled, self.programs) < 40 {
            problems.push(format!(
                "only {compiled} of {} programs compiled (with repair)",
                self.programs
            ));
        }
        if pct(self.accepted_with_obligations, self.programs) < 15 {
            problems.push(format!(
                "only {} of {} programs were accepted and reached an internal refinement obligation",
                self.accepted_with_obligations, self.programs
            ));
        }
        if pct(self.other_compile_errors, self.programs) > 2 {
            problems.push(format!(
                "{} of {} programs failed with non-refinement diagnostics",
                self.other_compile_errors, self.programs
            ));
        }
        if pct(self.oracle_skipped, self.inputs) > 5 {
            problems.push(format!(
                "oracle skipped {} of {} inputs",
                self.oracle_skipped, self.inputs
            ));
        }
        let nonzero = [
            ("rejected_e0410", self.rejected_e0410),
            ("rejected_with_violation", self.rejected_with_violation),
            ("internal_held", self.internal_held),
            ("runtime_held", self.runtime_held),
            ("runtime_failed", self.runtime_failed),
            ("assertion_traps", self.assertion_traps),
            ("values", self.values),
        ];
        for (name, n) in nonzero {
            if n == 0 {
                problems.push(format!("{name} is zero"));
            }
        }
        for site in [
            Site::Let,
            Site::Param,
            Site::Return,
            Site::RecordField,
            Site::RecordUpdate,
            Site::EnumPayload,
            Site::Assign,
            Site::Mutation,
            Site::ExportParam,
            Site::Of,
            Site::ClauseLet,
            Site::PredicateLet,
        ] {
            if self.site(site) == 0 {
                problems.push(format!(
                    "no accepted program reached a `{}` site",
                    site.name()
                ));
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "workload5 coverage too low: {}",
                problems.join("; ")
            ))
        }
    }
}

const fn site_key(site: Site) -> &'static str {
    match site {
        Site::Let => "site_let",
        Site::Param => "site_param",
        Site::Return => "site_return",
        Site::RecordField => "site_record_field",
        Site::RecordUpdate => "site_record_update",
        Site::EnumPayload => "site_enum_payload",
        Site::Assign => "site_assign",
        Site::Mutation => "site_mutation",
        Site::ExportParam => "site_export_param",
        Site::Of => "site_of",
        Site::ClauseLet => "site_clause_let",
        Site::PredicateLet => "site_predicate_let",
    }
}

fn parse_module(src: &str) -> Result<Module, String> {
    let mut diags = Vec::new();
    let module = morrow_syntax::parse(SourceId(0), src, &CompileLimits::default(), &mut diags);
    if diags.is_empty() {
        Ok(module)
    } else {
        Err(diags
            .iter()
            .map(|d| format!("{} {}", d.code, d.message))
            .collect::<Vec<_>>()
            .join("; "))
    }
}

fn describe_args(args: &[HostValue]) -> String {
    args.iter()
        .map(HostValue::format_canonical)
        .collect::<Vec<_>>()
        .join(", ")
}

fn describe_oracle(r: &OracleResult) -> String {
    match r {
        OracleResult::Value(v) => format!("value {}", v.format_canonical()),
        OracleResult::Trap(k) => format!("trap {k}"),
        OracleResult::Unsupported(w) => format!("unsupported {w}"),
    }
}

fn tally(stats: &mut Workload5Stats, report: &RefineReport) {
    stats.internal_held = stats.internal_held.saturating_add(report.internal.held);
    stats.internal_failed = stats.internal_failed.saturating_add(report.internal.failed);
    stats.internal_trapped = stats
        .internal_trapped
        .saturating_add(report.internal.trapped);
    stats.runtime_held = stats.runtime_held.saturating_add(report.runtime.held);
    stats.runtime_failed = stats.runtime_failed.saturating_add(report.runtime.failed);
    stats.runtime_trapped = stats.runtime_trapped.saturating_add(report.runtime.trapped);
    for (site, n) in &report.obligations {
        let e = stats.sites.entry(*site).or_insert(0);
        *e = e.saturating_add(*n);
    }
}

/// 1-based line of byte offset `at` in `src`.
fn line_at(src: &str, at: u32) -> usize {
    let at = usize::try_from(at).unwrap_or(usize::MAX).min(src.len());
    src.bytes()
        .take(at)
        .filter(|b| *b == b'\n')
        .count()
        .saturating_add(1)
}

/// Compile one generated program and sweep its inputs.
///
/// A program the prover rejects is repaired up to three times by dropping the snippets
/// (and their helpers) that the diagnostics point into, so snippets the prover accepts
/// next to a rejected sibling still run.
fn check_program(
    seed: u64,
    label: &str,
    prog: &RefineProgram,
    stats: &mut Workload5Stats,
) -> Result<(), DstFailure> {
    stats.programs = stats.programs.saturating_add(1);
    let mut keep = vec![true; prog.snippets.len()];
    for attempt in 0..4 {
        let (src, spans) = prog.render(&keep);
        let fail = |message: String| DstFailure {
            workload: WORKLOAD,
            seed,
            message: format!("[{label}, repair {attempt}] {message}"),
            source: Some(src.clone()),
        };
        let ast = parse_module(&src).map_err(|e| fail(format!("parse failed: {e}")))?;
        let diags = match compile_single("main", &src) {
            Ok(program) => {
                if attempt == 0 {
                    stats.accepted = stats.accepted.saturating_add(1);
                } else {
                    stats.repaired = stats.repaired.saturating_add(1);
                }
                return sweep(&program, &ast, prog, stats, &fail);
            }
            Err(err) => err,
        };
        let errors: Vec<&morrow::Diagnostic> = diags
            .iter()
            .filter(|d| d.severity == morrow::Severity::Error)
            .collect();
        let codes: BTreeSet<&str> = errors.iter().map(|d| d.code).collect();
        if codes.iter().any(|c| !PROOF_CODES.contains(c)) {
            stats.other_compile_errors = stats.other_compile_errors.saturating_add(1);
            if std::env::var_os("MORROW_DST_W5_VERBOSE").is_some() {
                eprintln!(
                    "workload5 seed {seed} [{label}] other diagnostics: {}\n{src}",
                    errors
                        .iter()
                        .map(|d| format!("{} {}", d.code, d.message))
                        .collect::<Vec<_>>()
                        .join("; ")
                );
            }
            return Ok(());
        }
        if attempt == 0 {
            for code in &codes {
                let slot = match *code {
                    "E0410" => &mut stats.rejected_e0410,
                    "E0412" => &mut stats.rejected_e0412,
                    "E0413" => &mut stats.rejected_e0413,
                    "E0420" => &mut stats.rejected_e0420,
                    _ => &mut stats.rejected_e0421,
                };
                *slot = slot.saturating_add(1);
            }
            // Teeth: does the generator produce real violations the prover must catch?
            for args in &prog.inputs {
                stats.oracle_runs = stats.oracle_runs.saturating_add(1);
                let report = oracle::eval_refined(&ast, "main", args, OracleConfig::default());
                if !report.violations.is_empty() {
                    stats.rejected_with_violation = stats.rejected_with_violation.saturating_add(1);
                    break;
                }
            }
        }
        // Drop every snippet a diagnostic points into; give up when one points elsewhere.
        for d in &errors {
            let line = line_at(&src, d.span.start);
            let Some((i, _, _)) = spans.iter().find(|(_, lo, hi)| (*lo..=*hi).contains(&line))
            else {
                return Ok(());
            };
            if let Some(k) = keep.get_mut(*i) {
                *k = false;
            }
        }
    }
    Ok(())
}

/// Run every input of an accepted program on the VM and the refinement oracle.
fn sweep(
    program: &morrow::Program,
    ast: &Module,
    prog: &RefineProgram,
    stats: &mut Workload5Stats,
    fail: &dyn Fn(String) -> DstFailure,
) -> Result<(), DstFailure> {
    let Some((idx, _)) = program.find_export("main") else {
        return Err(fail(String::from("export `main` missing")));
    };
    let verbose = std::env::var_os("MORROW_DST_W5_VERBOSE").is_some();
    let mut vm = Vm::new();
    let mut reached = false;
    for args in &prog.inputs {
        stats.inputs = stats.inputs.saturating_add(1);
        let vm_out = vm.call(program, &mut NoopHost, idx, args, DST_LIMITS);
        stats.vm_runs = stats.vm_runs.saturating_add(1);
        if vm.live_objects() != 0 || vm.live_bytes() != 0 {
            return Err(fail(format!(
                "arena leak for main({}): live_objects={} live_bytes={}",
                describe_args(args),
                vm.live_objects(),
                vm.live_bytes()
            )));
        }
        let vm_res: Result<HostValue, TrapKind> = match vm_out {
            Ok(o) => Ok(o.value),
            Err(t) => Err(t.kind),
        };
        let report = oracle::eval_refined(ast, "main", args, OracleConfig::default());
        stats.oracle_runs = stats.oracle_runs.saturating_add(1);
        tally(stats, &report);
        if report.obligations.keys().any(|s| !s.is_runtime()) {
            reached = true;
        }
        for v in &report.violations {
            if known_issue(v).is_some() {
                stats.known_issue_hits = stats.known_issue_hits.saturating_add(1);
                continue;
            }
            return Err(fail(format!(
                "prover accepted a program whose internal refinement fails at runtime: \
                 main({}): {v}",
                describe_args(args)
            )));
        }
        match (&vm_res, &report.result) {
            (_, OracleResult::Unsupported(_))
            | (Err(TrapKind::OutOfFuel | TrapKind::OutOfMemory | TrapKind::CallDepthExceeded), _) =>
            {
                stats.oracle_skipped = stats.oracle_skipped.saturating_add(1);
                if let OracleResult::Unsupported(why) = &report.result
                    && verbose
                {
                    eprintln!("workload5 oracle unsupported: {why}");
                }
            }
            (Ok(v), OracleResult::Value(o)) if v == o => {
                stats.agreed = stats.agreed.saturating_add(1);
            }
            (Err(k), OracleResult::Trap(o)) if k == o => {
                stats.agreed = stats.agreed.saturating_add(1);
            }
            (_, other) => {
                let vm_desc = match &vm_res {
                    Ok(v) => format!("value {}", v.format_canonical()),
                    Err(k) => format!("trap {k}"),
                };
                return Err(fail(format!(
                    "VM/oracle mismatch for main({}): vm {vm_desc} vs oracle {}",
                    describe_args(args),
                    describe_oracle(other)
                )));
            }
        }
        match vm_res {
            Ok(_) => stats.values = stats.values.saturating_add(1),
            Err(k) => {
                stats.traps = stats.traps.saturating_add(1);
                if k == TrapKind::AssertionFailed {
                    stats.assertion_traps = stats.assertion_traps.saturating_add(1);
                }
            }
        }
    }
    if reached {
        stats.accepted_with_obligations = stats.accepted_with_obligations.saturating_add(1);
    }
    Ok(())
}

/// The knob the paired variant of `seed` flips.
fn variant_flip(seed: u64, knobs: u32) -> u32 {
    let mut rng = Rng::new(seed ^ 0x5EED_F11F_0000_0005);
    u32::try_from(rng.below(u64::from(knobs.max(1)))).unwrap_or(0)
}

/// Run every workload 5 check for one seed: the base program and its one-knob variant.
pub fn check_seed(seed: u64, stats: &mut Workload5Stats) -> Result<(), DstFailure> {
    let base = generate(seed, None);
    check_program(seed, "base", &base, stats)?;
    let variant = generate(seed, Some(variant_flip(seed, base.knobs)));
    if variant.source != base.source {
        check_program(seed, "variant", &variant, stats)?;
    }
    Ok(())
}

/// Run workload 5 over the configured seed range, collecting (not stopping at) failures.
pub fn run_workload5(config: DstConfig) -> Workload5Stats {
    let mut stats = Workload5Stats::default();
    for seed in config.start..config.start.saturating_add(config.seeds) {
        stats.seeds = stats.seeds.saturating_add(1);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let mut local = Workload5Stats::default();
            let r = check_seed(seed, &mut local);
            (r, local)
        }));
        match outcome {
            Ok((result, local)) => {
                stats.add_counts(&local);
                if let Err(f) = result {
                    stats.failures.push(f);
                }
            }
            Err(_) => stats.failures.push(DstFailure {
                workload: WORKLOAD,
                seed,
                message: String::from("panic while checking seed"),
                source: Some(generate(seed, None).source),
            }),
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_is_deterministic_and_renders_the_source() {
        for seed in 0..20 {
            let a = generate(seed, None);
            assert_eq!(a.source, generate(seed, None).source);
            assert_eq!(a.render(&vec![true; a.snippets.len()]).0, a.source);
            assert_eq!(a.inputs.len(), 12);
            assert!(a.source.contains("pub fn main("));
        }
    }

    #[test]
    fn wildcard_let_obligations_are_proven() {
        let src = "type Pos = Int where self > 0\npub fn main() -> Int {\n    let _: Pos = -5\n    1\n}\n";
        let ast = parse_module(src).expect("parses");
        let report = oracle::eval_refined(&ast, "main", &[], OracleConfig::default());
        let [v] = report.violations.as_slice() else {
            panic!("expected one violation, got {:?}", report.violations);
        };
        assert_eq!((v.site, v.detail.as_str()), (Site::Let, "let _"));
        assert!(known_issue(v).is_none());
        let diags = compile_single("main", src).expect_err("`let _: Pos = -5` must not compile");
        assert!(diags.iter().any(|d| d.code == "E0410"), "{:?}", &*diags);
    }

    #[test]
    fn clause_and_predicate_let_obligations_are_proven() {
        let pos = "type Pos = Int where self > 0\n";
        let cases = [
            (
                "fn h(n: Int) -> Int\n    requires {\n        let c: Pos = n\n        true\n    }\n{\n    n\n}\npub fn main(x: Int) -> Int {\n    h(x)\n}\n",
                Site::ClauseLet,
                "let c",
            ),
            (
                "fn h(n: Int) -> Int\n    ensures {\n        let _: Pos = result\n        true\n    }\n{\n    n\n}\npub fn main(x: Int) -> Int {\n    h(x)\n}\n",
                Site::ClauseLet,
                "let _",
            ),
            (
                "type W = Int where {\n    let c: Pos = self\n    true\n}\npub fn main(x: W) -> Int {\n    x\n}\n",
                Site::PredicateLet,
                "let c",
            ),
        ];
        for (body, site, detail) in cases {
            let src = format!("{pos}{body}");
            let ast = parse_module(&src).expect("parses");
            let report =
                oracle::eval_refined(&ast, "main", &[HostValue::Int(-1)], OracleConfig::default());
            let [v] = report.violations.as_slice() else {
                panic!(
                    "expected one violation in\n{src}\ngot {:?}",
                    report.violations
                );
            };
            assert_eq!((v.site, v.detail.as_str()), (site, detail), "{src}");
            assert_eq!(report.obligations.get(&site), Some(&1), "{src}");
            let diags = compile_single("main", &src).expect_err("the binding must not compile");
            assert!(diags.iter().any(|d| d.code == "E0410"), "{:?}", &*diags);
            // A value that satisfies `Pos` is accepted by the oracle at the same site.
            let held =
                oracle::eval_refined(&ast, "main", &[HostValue::Int(3)], OracleConfig::default());
            assert!(held.violations.is_empty(), "{:?}", held.violations);
        }
    }

    #[test]
    fn generator_places_lets_in_clauses_and_predicates() {
        let mut clause = false;
        let mut predicate = false;
        let mut export = false;
        let mut option = false;
        let mut field = false;
        let mut unwrapped = false;
        let mut inside = false;
        for seed in 0..300 {
            let src = generate(seed, None).source;
            clause |= src.contains("requires {") || src.contains("ensures {");
            predicate |= src.contains(" where {") || src.contains("&& {\n        let ");
            export |= src.contains("q: QW");
            option |= src.contains("ensures match result");
            unwrapped |= src.contains("let u = result.unwrap_or(0)");
            inside |= src.contains(" { return Some(n) } else { n })");
            field |= src.contains("type QW = R where");
        }
        assert!(
            clause && predicate && export && option && unwrapped && inside && field,
            "{clause} {predicate} {export} {option} {unwrapped} {inside} {field}"
        );
    }

    /// Failing guards that change the scrutinee's place: a field, a nested field and a
    /// local. A prover that narrowed the field by the later pattern accepted programs
    /// that violate `A` at runtime (70 of 5,000 seeds).
    #[test]
    fn generator_changes_the_scrutinee_place_in_guards() {
        let (mut field, mut nested, mut local, mut sibling) = (false, false, false, false);
        for seed in 0..500 {
            let src = generate(seed, None).source;
            for (i, line) in src.lines().enumerate() {
                let Some(place) = line.trim().strip_prefix("match ") else {
                    continue;
                };
                let place = place.trim_end_matches(" {");
                let guard = src.lines().nth(i + 2).unwrap_or_default().trim();
                let root = place.split('.').next().unwrap_or_default();
                if !guard.starts_with(root)
                    || !src.lines().nth(i + 1).unwrap_or_default().contains(" if {")
                {
                    continue;
                }
                sibling |= guard.contains(".a = ") || guard.contains(".k += ");
                match place.split('.').count() {
                    1 => local = true,
                    2 => field = true,
                    _ => nested = true,
                }
            }
        }
        assert!(
            field && nested && local && sibling,
            "{field} {nested} {local} {sibling}"
        );
    }

    #[test]
    fn generator_builds_alias_chains_up_to_the_limit() {
        let deepest = (0..500)
            .find(|seed| generate(*seed, None).source.contains("type B = AK62 where"))
            .expect("a seed with a 64-alias chain");
        let src = generate(deepest, None).source;
        assert!(src.contains("type AK1 = A where true"), "{src}");
    }

    #[test]
    fn a_few_seeds_pass() {
        let stats = run_workload5(DstConfig { start: 0, seeds: 8 });
        assert!(stats.failures.is_empty(), "{:?}", stats.failures);
        assert_eq!(stats.seeds, 8);
        assert!(stats.vm_runs() > 0);
    }
}
