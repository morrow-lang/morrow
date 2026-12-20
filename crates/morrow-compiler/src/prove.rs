//! Diagnostics-only static prover for refined types and function contracts.
//!
//! The prover never changes lowering: every boundary and contract runtime check (refined
//! `extern fn` parameters and results, refined export parameters, `requires`, and `ensures`)
//! is emitted regardless of what the prover proves, so fuel accounting stays exact. Internal
//! refinements (internal calls, return values, `let` bindings, record fields, collection
//! elements, and enum payloads) rely on the static proof and emit no runtime check (see
//! `spec/compatibility.md`). The prover only adds diagnostics:
//!
//! - `E0410`: a value where a refined type is expected definitely violates its predicate, or
//!   cannot be proven to satisfy it (the hint suggests the `Type.of(...)` smart constructor).
//! - `E0412`: a definite violation of a host policy (a refined `extern fn` parameter or a
//!   refinement with an `else "..."` message). When an omitted record field default causes
//!   it, the diagnostic names the default and offers a machine-applicable fix.
//! - `E0420` / `E0421`: a call that definitely violates the callee's `requires` clause, or a
//!   return value that definitely violates the function's `ensures` clause. Unknown outcomes
//!   are left to the always-on runtime checks.
//!
//! Each function body is walked once, in evaluation order, with an abstract environment per
//! local slot: checked `i64` intervals, string facts (exact value, byte-length bounds,
//! known prefix), record field values (including omitted defaults, with provenance),
//! possible enum / `Option` / `Result` variants with payload facts, and the refinements a
//! value is known to satisfy (from refined parameters, results, fields, `let` annotations,
//! and `Type.of`). Immutable `let` values propagate; `if` / `match` / `&&` / `||` narrow
//! along each branch; branch joins are conservative; assignments, mutating methods, and
//! loop bodies invalidate what they may change. Evaluation is step-budgeted, and anything
//! the prover cannot model is unknown, so it never claims a fact that does not hold.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write as _;

use morrow_bytecode::BuiltinId;
use morrow_core::{Applicability, Diagnostic, Fix, Span, TypeDef, TypeId, TypeRef};
use morrow_syntax::{AssignOp, BinOp, Expr, ExprKind, UnaryOp};

use crate::check::ContractTable;
use crate::hir::{
    HirBlock, HirClause, HirContracts, HirExpr, HirExprKind, HirFn, HirLValue, HirLValueStep,
    HirListHofKind, HirMatchArm, HirMutOp, HirOptionHofKind, HirPattern, HirPatternKind,
    HirResultHofKind, HirStmt, HirStmtKind, visit_expr,
};
use crate::resolve::{Diags, Globals, RefinedShape};
mod env;
mod nested;
#[cfg(kani)]
mod proofs;
mod variants;
use env::{Env, PVec};
use nested::{item, items};
use variants::Variants;

/// Abstract evaluation steps allowed per function body.
const FN_STEP_BUDGET: u32 = 200_000;
/// Abstract evaluation steps allowed per predicate evaluation.
const PRED_STEP_BUDGET: u32 = 4_000;
/// Predicate evaluations that may run inside one another. Each level can hold an
/// expression at the parser's full nesting depth on the native stack. Evaluations do not
/// nest today (they prove nothing, and assumed facts are precomputed), so this only keeps
/// the stack bounded if that changes. Past it a predicate is unknown.
const MAX_PRED_NEST: u32 = 4;
/// Predicate assumptions a dependency cycle of aliases may spend sharing its facts, per
/// member (see [`Prover::precompute_assumptions`]).
const CYCLE_WORK: usize = 4;

/// Three-valued truth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tri {
    True,
    False,
    Unknown,
}

/// What is known about a `String`. The strings are shared, so copying the facts of a long
/// literal does not copy the literal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct StrFacts {
    exact: Option<Rc<str>>,
    min_len: u64,
    max_len: Option<u64>,
    prefix: Rc<str>,
}

/// A record construction site, for fix-its that add an omitted field.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Site {
    span: Span,
    /// Byte offset where a new `field: value` goes.
    insert_at: u32,
    /// Whether any field was written explicitly (the insertion then starts with `, `).
    has_explicit: bool,
}

/// Provenance of a field value filled in from its declared default at a construction.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DefaultMark {
    record: TypeId,
    field: u32,
    site: Site,
}

#[derive(Debug, Clone)]
enum Shape {
    Top,
    Items(Option<Rc<AVal>>),
    Map(Option<Rc<(AVal, AVal)>>),
    Bool(bool),
    Int(i64, i64),
    Str(StrFacts),
    Record {
        fields: PVec<AVal>,
        site: Option<Site>,
    },
    /// Possible variants of an enum value, with facts about their payloads.
    Variant(Variants),
}

/// Abstract value.
#[derive(Debug, Clone)]
struct AVal {
    shape: Shape,
    /// Refinements (alias indices) the value is known to satisfy.
    tags: Vec<u32>,
    defaulted: Option<DefaultMark>,
}

const fn of(shape: Shape) -> AVal {
    AVal {
        shape,
        tags: Vec::new(),
        defaulted: None,
    }
}

const fn top() -> AVal {
    of(Shape::Top)
}

const fn int(lo: i64, hi: i64) -> AVal {
    of(Shape::Int(lo, hi))
}

const fn boolean(b: bool) -> AVal {
    of(Shape::Bool(b))
}

fn str_exact(s: &str) -> AVal {
    let len = u64::try_from(s.len()).unwrap_or(u64::MAX);
    let s: Rc<str> = Rc::from(s);
    of(Shape::Str(StrFacts {
        exact: Some(Rc::clone(&s)),
        min_len: len,
        max_len: Some(len),
        prefix: s,
    }))
}

const fn tri(v: &AVal) -> Tri {
    match v.shape {
        Shape::Bool(true) => Tri::True,
        Shape::Bool(false) => Tri::False,
        _ => Tri::Unknown,
    }
}

const fn from_tri(t: Tri) -> AVal {
    match t {
        Tri::True => boolean(true),
        Tri::False => boolean(false),
        Tri::Unknown => top(),
    }
}

const fn not(t: Tri) -> Tri {
    match t {
        Tri::True => Tri::False,
        Tri::False => Tri::True,
        Tri::Unknown => Tri::Unknown,
    }
}

fn add_tag(v: &mut AVal, refine: u32) {
    if !v.tags.contains(&refine) {
        v.tags.push(refine);
    }
}

/// The longest common prefix, sharing an input when it is that prefix.
fn common_prefix(a: &Rc<str>, b: &Rc<str>) -> Rc<str> {
    if b.starts_with(&**a) {
        return Rc::clone(a);
    }
    if a.starts_with(&**b) {
        return Rc::clone(b);
    }
    let len = a
        .char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map_or(0, |((i, _), _)| i);
    Rc::from(a.get(..len).unwrap_or_default())
}

fn join_str(a: &StrFacts, b: &StrFacts) -> StrFacts {
    StrFacts {
        exact: if a.exact == b.exact {
            a.exact.clone()
        } else {
            None
        },
        min_len: a.min_len.min(b.min_len),
        max_len: match (a.max_len, b.max_len) {
            (Some(x), Some(y)) => Some(x.max(y)),
            _ => None,
        },
        prefix: common_prefix(&a.prefix, &b.prefix),
    }
}

/// Fact nodes that one join or comparison of facts may visit. Past that, the rest of its
/// result is unknown, so recursive facts (an enum value holding copies of itself) cost a
/// bounded time and space whatever their depth. A walk also counts these nodes as steps.
const FACT_WORK: u32 = 256;
/// [`FACT_WORK`] once a walk goes on blindly: it has no step budget left and needs no
/// deep facts.
const BLIND_FACT_WORK: u32 = 16;

/// What evaluation does when the step budget runs out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Overrun {
    /// Stop: the result is unknown (a predicate evaluation).
    Stop,
    /// Go on blindly (a function or declaration walk, see `Prover::run`).
    GoBlind,
}

/// The address of a shared fact, as a key for [`Work`]'s memo.
fn addr<T: ?Sized>(rc: &Rc<T>) -> usize {
    Rc::as_ptr(rc).cast::<u8>().addr()
}

/// State of one join or comparison of facts: the nodes it may still visit, and its results
/// for pairs of shared facts already visited, so structure that repeats inside the facts
/// (as in a tree built from copies of one value) is visited once. Keys are addresses of
/// facts the operation borrows, so they stay unique while it runs.
/// A memo of [`Work`] from pairs of shared facts.
type Memo<K, V> = core::cell::RefCell<BTreeMap<K, V>>;

#[derive(Default)]
struct Work {
    /// Nodes the operation may visit ([`FACT_WORK`] when not set).
    cap: Option<u32>,
    used: core::cell::Cell<u32>,
    variants: Memo<variants::PairKey, variants::Payloads>,
    records: Memo<(usize, usize), PVec<AVal>>,
    items: Memo<(usize, usize), Rc<AVal>>,
    maps: Memo<(usize, usize), Rc<(AVal, AVal)>>,
    equal: Memo<variants::PairKey, Tri>,
}

impl Work {
    /// Take one node of work; `false` when none is left.
    fn spend(&self) -> bool {
        let used = self.used.get();
        self.used.set(used.saturating_add(1));
        used < self.cap.unwrap_or(FACT_WORK)
    }

    fn with_cap(cap: u32) -> Self {
        Self {
            cap: Some(cap),
            ..Self::default()
        }
    }
}

/// Look `key` up in `memo`, or compute and remember it (no borrow is held while computing).
fn memo<K: Ord, V: Clone>(memo: &Memo<K, V>, key: K, compute: impl FnOnce() -> V) -> V {
    if let Some(v) = memo.borrow().get(&key) {
        return v.clone();
    }
    let v = compute();
    memo.borrow_mut().insert(key, v.clone());
    v
}

/// Facts that hold for a value with facts `a` or `b`.
fn join(a: &AVal, b: &AVal) -> AVal {
    join_in(a, b, &Work::default())
}

fn join_in(a: &AVal, b: &AVal, work: &Work) -> AVal {
    if !work.spend() {
        return top();
    }
    let tags = a
        .tags
        .iter()
        .filter(|t| b.tags.contains(t))
        .copied()
        .collect();
    let defaulted = if a.defaulted == b.defaulted {
        a.defaulted.clone()
    } else {
        None
    };
    let shape = match (&a.shape, &b.shape) {
        (Shape::Bool(x), Shape::Bool(y)) if x == y => Shape::Bool(*x),
        (Shape::Int(l1, h1), Shape::Int(l2, h2)) => Shape::Int(*l1.min(l2), *h1.max(h2)),
        (Shape::Str(x), Shape::Str(y)) => Shape::Str(join_str(x, y)),
        (
            Shape::Record {
                fields: f1,
                site: s1,
            },
            Shape::Record {
                fields: f2,
                site: s2,
            },
        ) if f1.len() == f2.len() => Shape::Record {
            fields: memo(&work.records, (f1.id(), f2.id()), || {
                PVec::join(f1, f2, &|x, y| join_in(x, y, work))
            }),
            site: if s1 == s2 { s1.clone() } else { None },
        },
        (Shape::Items(a), Shape::Items(b)) => match (a, b) {
            (Some(a), Some(b)) if Rc::ptr_eq(a, b) => Shape::Items(Some(Rc::clone(a))),
            (Some(a), Some(b)) => Shape::Items(Some(memo(&work.items, (addr(a), addr(b)), || {
                Rc::new(join_in(a, b, work))
            }))),
            _ => Shape::Items(a.clone().or_else(|| b.clone())),
        },
        (Shape::Map(a), Shape::Map(b)) => match (a, b) {
            (Some(a), Some(b)) if Rc::ptr_eq(a, b) => Shape::Map(Some(Rc::clone(a))),
            (Some(a), Some(b)) => Shape::Map(Some(memo(&work.maps, (addr(a), addr(b)), || {
                Rc::new((join_in(&a.0, &b.0, work), join_in(&a.1, &b.1, work)))
            }))),
            _ => Shape::Map(a.clone().or_else(|| b.clone())),
        },
        (Shape::Variant(m1), Shape::Variant(m2)) => Shape::Variant(Variants::join(m1, m2, work)),
        _ => Shape::Top,
    };
    AVal {
        shape,
        tags,
        defaulted,
    }
}

/// Whether evaluating `pred` may meet an obligation (a refined call argument, an
/// annotated `let`, a checked payload or field, a lambda): only then does its walk at the
/// declaration have anything to prove. The other expressions only compute and compare.
fn may_have_obligations(pred: &HirExpr) -> bool {
    let mut found = false;
    visit_expr(pred, &mut |e| {
        found |= !matches!(
            &e.kind,
            HirExprKind::Unit
                | HirExprKind::Bool(_)
                | HirExprKind::Int(_)
                | HirExprKind::Float(_)
                | HirExprKind::String(_)
                | HirExprKind::FString(_)
                | HirExprKind::Local(_)
                | HirExprKind::List(_)
                | HirExprKind::Map(_)
                | HirExprKind::Unary { .. }
                | HirExprKind::Binary { .. }
                | HirExprKind::FieldGet { .. }
                | HirExprKind::ListLen(_)
                | HirExprKind::MapLen(_)
                | HirExprKind::ListGet { .. }
                | HirExprKind::MapGet { .. }
                | HirExprKind::CallBuiltin { .. }
                | HirExprKind::If { .. }
                | HirExprKind::Match { .. }
        ) && !matches!(&e.kind, HirExprKind::Block(b) if b.stmts.is_empty())
            && !matches!(&e.kind, HirExprKind::VariantInit { args, .. } if args.is_empty());
    });
    found
}

/// The operands of `left op right` when it is a chain `a op b op c ...` of at least three
/// operands. Whether they assign anything is the caller's to check.
fn chain_operands<'e>(
    op: BinOp,
    left: &'e HirExpr,
    right: &'e HirExpr,
) -> Option<Vec<&'e HirExpr>> {
    let mut operands = alloc::vec![right];
    let mut rest = left;
    while let HirExprKind::Binary {
        op: inner,
        left: l,
        right: r,
    } = &rest.kind
        && *inner == op
    {
        operands.push(r);
        rest = l;
    }
    operands.push(rest);
    if operands.len() < 3 {
        return None;
    }
    operands.reverse();
    Some(operands)
}

/// `(slot, [(record type, field index)])` of a local or a field path on a local.
fn place(e: &HirExpr) -> Option<(u32, Vec<(TypeId, u32)>)> {
    match &e.kind {
        HirExprKind::Local(slot) => Some((*slot, Vec::new())),
        HirExprKind::FieldGet { target, field_idx } => {
            let TypeRef::Record(id) = target.ty else {
                return None;
            };
            let (slot, mut path) = place(target)?;
            path.push((id, *field_idx));
            Some((slot, path))
        }
        _ => None,
    }
}

/// Whether narrowing by the condition leaf `cond` reads only locals, fields, lengths and
/// literals, so it costs time linear in the leaf whatever the budget.
fn cheap_leaf(cond: &HirExpr) -> bool {
    match &cond.kind {
        HirExprKind::Binary { left, right, .. } => cheap_operand(left) && cheap_operand(right),
        HirExprKind::CallBuiltin { args, .. } => args.iter().all(cheap_operand),
        _ => cheap_operand(cond),
    }
}

fn cheap_operand(e: &HirExpr) -> bool {
    match &e.kind {
        HirExprKind::Unit
        | HirExprKind::Bool(_)
        | HirExprKind::Int(_)
        | HirExprKind::Float(_)
        | HirExprKind::String(_)
        | HirExprKind::Local(_) => true,
        HirExprKind::FieldGet { target: inner, .. }
        | HirExprKind::ListLen(inner)
        | HirExprKind::MapLen(inner) => cheap_operand(inner),
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            expr,
        } => matches!(expr.kind, HirExprKind::Int(_) | HirExprKind::Float(_)),
        HirExprKind::CallBuiltin {
            builtin: BuiltinId::StringByteLen | BuiltinId::StringCharLen,
            args,
        } => args.iter().all(cheap_operand),
        _ => false,
    }
}

/// What an expression or block may write. The prover asks this of conditions, guards,
/// operands and loop bodies while it walks them. Each node's summary holds only its own
/// writes and links to its children's summaries (a node with nothing of its own and one
/// writing child is that child's summary), so a walk keeps one small summary per writing
/// node, not a copy of every descendant's writes per ancestor (see [`Prover::writes`]).
#[derive(Default)]
struct Writes {
    /// Slots this node binds (`let`, patterns, loop and lambda variables).
    binds: Vec<u32>,
    /// `(root slot, field indices)` of each place this node assigns or mutates in place:
    /// that place or something inside it (an index step ends the path).
    places: Vec<(u32, Vec<u32>)>,
    /// Summaries of the children that write anything.
    children: Vec<Rc<Self>>,
}

impl Writes {
    /// A node's summary from its own writes and its children's summaries.
    fn make(own: Self, children: Vec<Rc<Self>>, none: &Rc<Self>) -> Rc<Self> {
        let mut children: Vec<Rc<Self>> = children.into_iter().filter(|c| !c.is_empty()).collect();
        if own.binds.is_empty() && own.places.is_empty() && children.len() <= 1 {
            return children.pop().unwrap_or_else(|| Rc::clone(none));
        }
        Rc::new(Self { children, ..own })
    }

    const fn is_empty(&self) -> bool {
        self.binds.is_empty() && self.places.is_empty() && self.children.is_empty()
    }

    /// Every slot written anywhere below.
    fn slots(&self) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut BTreeSet<u32>) {
        out.extend(self.binds.iter().copied());
        out.extend(self.places.iter().map(|(root, _)| *root));
        for child in &self.children {
            child.collect(out);
        }
    }

    /// Whether a write may overlap the place `(slot, path)`: the same place, one inside
    /// it, one containing it, or a new binding of the slot.
    fn overlaps(&self, slot: u32, path: &[u32]) -> bool {
        self.binds.contains(&slot)
            || self.places.iter().any(|(root, written)| {
                let (short, long) = if written.len() <= path.len() {
                    (written.as_slice(), path)
                } else {
                    (path, written.as_slice())
                };
                *root == slot && long.starts_with(short)
            })
            || self.children.iter().any(|c| c.overlaps(slot, path))
    }

    /// An assignment to `target`. `j = J(..j, f: v)` writes only `j.f`: the other fields
    /// keep the values `j` already had.
    fn assign(&mut self, target: &HirLValue, op: AssignOp, value: &HirExpr) {
        let path = lvalue_fields(target);
        if op == AssignOp::Assign
            && path.len() == target.steps.len()
            && let HirExprKind::RecordUpdate {
                base, overrides, ..
            } = &value.kind
            && place(base).is_some_and(|(slot, fields)| {
                slot == target.root_slot && fields.iter().map(|&(_, f)| f).eq(path.iter().copied())
            })
        {
            for (field, _) in overrides {
                let mut written = path.clone();
                written.push(*field);
                self.places.push((target.root_slot, written));
            }
            return;
        }
        self.places.push((target.root_slot, path));
    }

    fn pattern(&mut self, pattern: &HirPattern) {
        match &pattern.kind {
            HirPatternKind::Binding(slot) => self.binds.push(*slot),
            HirPatternKind::Variant { args, .. } => {
                for arg in args {
                    self.pattern(arg);
                }
            }
            HirPatternKind::Record { fields, .. } => {
                for (_, p) in fields {
                    self.pattern(p);
                }
            }
            HirPatternKind::Or(alts) => {
                for alt in alts {
                    self.pattern(alt);
                }
            }
            _ => {}
        }
    }
}

/// The field indices of `target` up to its first index step.
fn lvalue_fields(target: &HirLValue) -> Vec<u32> {
    target
        .steps
        .iter()
        .map_while(|step| match step {
            HirLValueStep::Field { field_idx, .. } => Some(*field_idx),
            HirLValueStep::ListIndex { .. } | HirLValueStep::MapIndex { .. } => None,
        })
        .collect()
}

/// The index and key expressions inside `target`.
fn lvalue_exprs(target: &HirLValue) -> impl Iterator<Item = &HirExpr> {
    target.steps.iter().filter_map(|step| match step {
        HirLValueStep::Field { .. } => None,
        HirLValueStep::ListIndex { index: e, .. } | HirLValueStep::MapIndex { key: e, .. } => {
            Some(e)
        }
    })
}

/// Why a predicate evaluated to `false`: an omitted field's default compared against a value.
#[derive(Debug, Clone)]
struct Blame {
    mark: DefaultMark,
    /// Short rendering of the default (`Public`).
    actual: String,
    /// Full rendering of the value the predicate wanted (`Visibility::Internal`).
    required: Option<String>,
}

/// Where a refined type is expected.
#[derive(Debug, Clone)]
enum Ctx {
    Arg {
        callee: String,
        param: String,
        is_extern: bool,
    },
    Element(String),
    Let {
        ann: Span,
    },
    Return,
    Field {
        record: String,
        field: String,
    },
}

/// How a value that definitely breaks a refinement, a `requires` or an `ensures` clause
/// is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdicts {
    /// As a definite violation (`E0410` / `E0412` / `E0420` / `E0421`).
    Definite,
    /// While proving the return obligations of one outcome of a returned `Type.of(x)`,
    /// which the prover cannot tell is possible: each definite failure is held back in
    /// `Prover::deferred` and reported as definite only if every outcome fails it.
    Deferred,
}

/// A definite failure held back under [`Verdicts::Deferred`], with what to report instead
/// when not every outcome fails it (`E0410` for a refinement, nothing for a clause).
#[derive(Debug, Clone)]
struct DeferredFailure {
    definite: Diagnostic,
    fallback: Option<Diagnostic>,
}

impl DeferredFailure {
    /// The same check failing at the same place: same code, site and message, and the same
    /// declaration behind it (the clause, or the refined type), which the secondary labels
    /// point at. Two clauses of one callee failing on different outcomes are not one
    /// failure on every outcome.
    fn same_failure(&self, other: &Self) -> bool {
        let declared = |d: &Diagnostic| d.labels.iter().map(|l| l.span).collect::<Vec<_>>();
        self.definite.code == other.definite.code
            && self.definite.span == other.definite.span
            && self.definite.message == other.definite.message
            && declared(&self.definite) == declared(&other.definite)
    }
}

/// Additional metadata produced during monomorphization and helper synthesis.
#[derive(Debug, Default)]
pub struct ProverMeta {
    /// Parameter names (including `"self"` when present) for monomorphized functions.
    pub(crate) param_names: BTreeMap<u32, Vec<String>>,
    /// Function indices in `all_funcs` belonging to compiler-generated runtime validators.
    pub(crate) skip_funcs: BTreeSet<usize>,
}

struct Prover<'p, 'g, 'a> {
    g: &'g Globals<'a>,
    table: &'p ContractTable,
    funcs: &'p [Option<HirFn>],
    meta: &'p ProverMeta,
    env: Env<AVal>,
    dead: bool,
    steps: u32,
    budget: u32,
    /// Report obligations (off while evaluating predicates and peeking at conditions).
    checking: bool,
    blame: Option<Blame>,
    func_name: String,
    /// Facts of the code being walked or evaluated: the current function's contracts, or
    /// those of the predicate or foreign clause under evaluation (see [`Self::with_facts`]).
    contracts: Option<&'p HirContracts>,
    /// Declared type of each `let` slot (assignment roots are always `let` bindings).
    slot_tys: BTreeMap<u32, TypeRef>,
    /// Aliases whose predicate is being assumed or evaluated: a predicate that reaches its
    /// own alias again (through a call's refined result) learns nothing from it.
    in_progress: BTreeSet<u32>,
    /// How a definite failure is reported (see [`Verdicts`]).
    verdicts: Verdicts,
    /// Failures held back under [`Verdicts::Deferred`].
    deferred: Vec<DeferredFailure>,
    /// Re-entrant predicate evaluations in progress (see `check_refine`).
    reentry: u32,
    /// The rest of a walk whose step budget ran out: no new narrowing, every obligation is
    /// still visited, and anything not provable from the facts already established, tags
    /// and constants is reported.
    blind: bool,
    /// What evaluation does when the step budget runs out.
    on_overrun: Overrun,
    /// One shared all-unknown field vector per record length, so materializing a record
    /// shape on a value that lost it costs `O(1)` instead of `O(fields)`.
    blank_fields: BTreeMap<usize, PVec<AVal>>,
    /// Facts of a fresh value of each refined type, computed before any walk (see
    /// [`Self::precompute_assumptions`]): the only source of such facts.
    universal: BTreeMap<u32, AVal>,
    /// While a dependency cycle's facts are computed: the facts its members may use of
    /// each other, from the previous round.
    round_view: Option<BTreeMap<u32, AVal>>,
    /// Predicate evaluations in progress (bounded by [`MAX_PRED_NEST`]).
    nest: u32,
    /// Span of each refined alias's predicate, which its inlined checks keep.
    pred_spans: BTreeMap<Span, u32>,
    /// [`Writes`] of each expression and block of the current walk, by address, so each
    /// subtree is scanned once however often its nodes are evaluated. Every table keyed by
    /// a node's address (these two and `checked_selves`) is cleared when a walk starts and
    /// around field defaults, which are evaluated from copies (see [`Self::forget_nodes`]):
    /// no entry outlives the nodes it describes, and memory is bounded by one walk.
    expr_writes: BTreeMap<usize, Rc<Writes>>,
    block_writes: BTreeMap<usize, Rc<Writes>>,
    /// The summary of a node that writes nothing, shared.
    no_writes: Rc<Writes>,
    /// Slots of each inlined predicate check that [`Self::tag_checked_self`] tags, by the
    /// check's address and its contracts' address.
    checked_selves: BTreeMap<(usize, usize), Rc<BTreeMap<u32, u32>>>,
    out: Vec<Diagnostic>,
}

/// Run the prover over every checked function and test body, reporting its diagnostics.
pub fn prove_program(
    g: &Globals<'_>,
    table: &ContractTable,
    funcs: &[Option<HirFn>],
    tests: &[&HirFn],
    meta: &ProverMeta,
    d: &mut Diags<'_>,
) {
    let has_work = !g.refines.is_empty()
        || !table.externs.is_empty()
        || funcs.iter().flatten().any(|f| f.contracts.is_some())
        || tests.iter().any(|t| t.contracts.is_some());
    if !has_work {
        return;
    }
    let mut prover = Prover {
        g,
        table,
        funcs,
        meta,
        env: Env::default(),
        dead: false,
        steps: 0,
        budget: FN_STEP_BUDGET,
        checking: true,
        blame: None,
        func_name: String::new(),
        contracts: None,
        slot_tys: BTreeMap::new(),
        in_progress: BTreeSet::new(),
        verdicts: Verdicts::Definite,
        deferred: Vec::new(),
        reentry: 0,
        blind: false,
        on_overrun: Overrun::Stop,
        blank_fields: BTreeMap::new(),
        universal: BTreeMap::new(),
        round_view: None,
        nest: 0,
        pred_spans: g
            .refines
            .iter()
            .map(|(idx, entry)| (entry.refinement.pred.span, *idx))
            .collect(),
        expr_writes: BTreeMap::new(),
        block_writes: BTreeMap::new(),
        no_writes: Rc::new(Writes::default()),
        checked_selves: BTreeMap::new(),
        out: Vec::new(),
    };
    prover.precompute_assumptions();
    prover.prove_element_defaults();
    prover.prove_predicates();
    for (idx, func) in funcs.iter().enumerate() {
        if meta.skip_funcs.contains(&idx) {
            continue;
        }
        if let Some(func) = func {
            prover.run_fn(func);
        }
    }
    for test in tests {
        prover.run_fn(test);
    }
    let mut seen: BTreeSet<(&'static str, u32, u32, u32)> = BTreeSet::new();
    for diag in prover.out {
        if seen.insert((
            diag.code,
            diag.span.source.0,
            diag.span.start,
            diag.span.end,
        )) {
            d.report(diag);
        }
    }
}

impl<'p> Prover<'p, '_, '_> {
    // Strict hosts can consume a declared default even if the source never
    // constructs this record. Check nested introductions at the declaration.
    fn prove_element_defaults(&mut self) {
        let g = self.g;
        if g.field_shapes.is_empty() && g.payload_shapes.is_empty() {
            return;
        }
        for (index, fields) in g.field_defaults.decls.iter().enumerate() {
            let Some(id) = crate::resolve::next_type_id(index) else {
                continue;
            };
            for (field, decl) in fields.iter().enumerate() {
                if decl.is_none() {
                    continue;
                }
                let Some(crate::resolve::DefaultState::Done(Some(expr))) =
                    g.field_defaults.state(index, field)
                else {
                    continue;
                };
                self.steps = 0;
                self.dead = false;
                self.env.clear();
                // `expr` is a copy that lives only for this evaluation: its nodes' addresses
                // may be reused later, so nothing learned about them by address is kept.
                self.forget_nodes();
                let value = self.eval(&expr, false);
                self.forget_nodes();
                if let Some(shape) = g.field_shapes.get(&id).and_then(|m| m.get(&field))
                    && let Ok(idx) = u32::try_from(field)
                {
                    self.check_nested(shape, &value, expr.span, &self.field_ctx(id, idx));
                }
                if self.steps > self.budget {
                    self.out.push(Diagnostic::error(
                        "E0410",
                        expr.span,
                        "cannot prove the refinements of this default within the proof budget",
                    ));
                }
            }
        }
    }

    /// Run `walk`. If its step budget runs out, the walk goes on blindly from there: it
    /// keeps the facts established so far, narrows no further (linear time), and still
    /// visits and checks every obligation. Facts established before the budget ran out are
    /// sound, so keeping them reports nothing a full walk would not.
    fn run(&mut self, walk: &mut dyn FnMut(&mut Self)) {
        self.blind = false;
        self.on_overrun = Overrun::GoBlind;
        walk(self);
        self.on_overrun = Overrun::Stop;
        self.blind = false;
    }

    fn run_fn(&mut self, func: &'p HirFn) {
        self.run(&mut |p| p.walk_fn(func));
    }

    /// Reset the walk state for a new function or predicate named `name`.
    fn start_walk(&mut self, name: &str, contracts: Option<&'p HirContracts>) {
        self.forget_nodes();
        self.env.clear();
        self.slot_tys.clear();
        self.dead = false;
        self.steps = 0;
        self.budget = FN_STEP_BUDGET;
        self.checking = true;
        self.blame = None;
        self.func_name.clear();
        self.func_name.push_str(name);
        self.contracts = contracts;
    }

    /// Prove the obligations inside every refinement predicate once, at its declaration:
    /// annotated `let` bindings and call arguments must hold for every `self` of the base
    /// type that satisfies the refinements the alias is declared over (the runtime checks
    /// those first). The refined fields and enum payloads inside `self` give facts too:
    /// every runtime check validates them before the predicate runs (check.rs
    /// `boundary_checks`, `record_fields_check`), and Morrow code only builds valid values.
    /// Each walk has a predicate's step budget; past it, the walk keeps the facts it has
    /// and goes on blindly (see [`Self::run`]), so a costly operand late in a predicate
    /// does not lose the bounds checked before it. A predicate with nothing to prove (see
    /// [`may_have_obligations`]) is not walked at all.
    fn prove_predicates(&mut self) {
        let (g, table) = (self.g, self.table);
        for (idx, pred) in &table.preds {
            let (Some(pred), Some(entry)) = (pred, g.refines.get(idx)) else {
                continue;
            };
            if !may_have_obligations(pred) {
                continue;
            }
            let base = g.alias_type(*idx);
            let facts = table.pred_facts.get(idx);
            self.run(&mut |p| {
                p.start_walk(&entry.name, facts);
                p.budget = PRED_STEP_BUDGET;
                let mut this = top();
                if let Some(parent) = entry.parent {
                    p.assume_refined(&mut this, parent);
                }
                if let Some(base) = &base {
                    p.slot_tys.insert(0, base.clone());
                }
                p.env.insert(0, this);
                p.in_progress.insert(*idx);
                let _ = p.eval(pred, false);
                p.in_progress.remove(idx);
            });
        }
    }

    fn walk_fn(&mut self, func: &'p HirFn) {
        self.start_walk(&func.name, func.contracts.as_deref());
        for (i, ty) in func.sig.params.iter().enumerate() {
            if let Ok(slot) = u32::try_from(i) {
                self.slot_tys.insert(slot, ty.clone());
            }
        }
        let Some(contracts) = self.contracts else {
            let _ = self.block(&func.body, false);
            return;
        };
        {
            for (i, shape) in &contracts.nested_params {
                if let Ok(slot) = u32::try_from(*i) {
                    let value = self.element_facts(shape);
                    self.env.insert(slot, value);
                }
            }
            for (i, refine) in contracts.param_refines.iter().enumerate() {
                let (Some(refine), Ok(slot)) = (refine, u32::try_from(i)) else {
                    continue;
                };
                let mut v = top();
                self.assume_refined(&mut v, *refine);
                self.env.insert(slot, v);
            }
            // Each clause runs only once the earlier ones held; obligations inside it
            // (annotated `let` bindings, call arguments) are proven like the body's.
            for clause in &contracts.requires {
                let _ = self.eval(&clause.cond, false);
                self.assume(&clause.cond, true);
            }
        }
        if self.dead {
            return;
        }
        let ret = contracts.ret_refine.is_some()
            || !contracts.ensures.is_empty()
            || !contracts.nested_return.empty();
        let _ = self.block(&func.body, ret);
    }

    // ----- refinement facts -------------------------------------------------------------

    fn chain(&self, refine: u32) -> Vec<u32> {
        self.g.refine_chain(refine)
    }

    /// Refinement and annotation span of the `let` binding in `slot`, if annotated.
    fn let_refine(&self, slot: u32) -> Option<(u32, Span)> {
        self.contracts
            .and_then(|c| c.let_refines.get(&slot))
            .copied()
    }

    /// Run `f` over HIR from elsewhere (a refinement predicate or another function's or
    /// extern's clauses) with that code's own `let` facts, whose slots are numbered
    /// independently of the current function's.
    fn with_facts<T>(
        &mut self,
        facts: Option<&'p HirContracts>,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let saved_contracts = core::mem::replace(&mut self.contracts, facts);
        let saved_tys = core::mem::take(&mut self.slot_tys);
        let out = f(self);
        self.contracts = saved_contracts;
        self.slot_tys = saved_tys;
        out
    }

    fn has_tag(&self, v: &AVal, refine: u32) -> bool {
        v.tags.iter().any(|t| self.chain(*t).contains(&refine))
    }

    /// Mark `v` as satisfying `refine` and narrow it by the refinement's predicates.
    ///
    /// A fresh value takes the alias's precomputed facts, so the result never depends on
    /// the order aliases are declared or used in, and assuming does not nest.
    fn assume_refined(&mut self, v: &mut AVal, refine: u32) {
        let table = self.table;
        let chain = self.chain(refine);
        if self.reentry > 0 && chain.iter().any(|a| self.in_progress.contains(a)) {
            // Re-evaluating a predicate for a constant inside its own proof: a binding of
            // an alias in progress is exactly what is being proven, so it gives no facts.
            return;
        }
        if !self.blind && !self.dead && is_unknown(v) {
            let known = self
                .round_view
                .as_ref()
                .and_then(|view| view.get(&refine))
                .or_else(|| self.universal.get(&refine));
            match known {
                Some(known) => v.clone_from(known),
                // Not computed yet: only while precomputing, for an alias that is no
                // dependency (so this cannot happen); the tag alone is still true.
                None => add_tag(v, refine),
            }
            return;
        }
        // A value that already has facts: narrow it link by link. The calls in the
        // predicates find their results' facts precomputed, so this does not nest.
        for &alias in chain.iter().rev() {
            let Some(Some(pred)) = table.preds.get(&alias) else {
                continue;
            };
            if !self.in_progress.insert(alias) {
                continue;
            }
            self.assume_own(v, alias, pred);
            self.in_progress.remove(&alias);
        }
        add_tag(v, refine);
    }

    /// Narrow `v` by the predicate `pred` of `alias` alone (no parent, no tag).
    fn assume_own(&mut self, v: &mut AVal, alias: u32, pred: &'p HirExpr) {
        let saved_env = core::mem::take(&mut self.env);
        let saved_dead = core::mem::replace(&mut self.dead, false);
        self.env.insert(0, v.clone());
        self.with_facts(self.table.pred_facts.get(&alias), |p| p.assume(pred, true));
        if !self.dead
            && let Some(narrowed) = self.env.remove(0)
        {
            *v = narrowed;
        }
        self.env = saved_env;
        self.dead = saved_dead;
    }

    /// Compute the facts of a fresh value of every refined alias before any walk: its
    /// parent's facts narrowed by its own predicate, with each alias after its parent and
    /// after the aliases whose values its predicate gets from calls. Each assumption of a
    /// predicate has a predicate's step budget; if that runs out, what was learned so far
    /// stands. Nothing here depends on declaration order.
    ///
    /// Aliases on a dependency cycle start from knowing only each other's tags, then share
    /// facts in rounds: each round reassumes the members whose dependencies changed in the
    /// previous one, reading the previous round's facts, until nothing changes. Facts move
    /// one edge per round, so the rounds stop after the cycle's length plus one, and a
    /// round runs only if all its assumptions fit in the cycle's [`CYCLE_WORK`] per
    /// member. The work is therefore linear in the number of aliases. Every round assumes
    /// only facts that already hold, so it never proves more than is true, and reading
    /// only the previous round keeps it order-independent.
    fn precompute_assumptions(&mut self) {
        let table = self.table;
        let deps = self.alias_deps();
        for cycle in dependency_order(&deps) {
            let mut members = cycle.clone();
            // Parents first; a chain's length orders them whatever the declaration order.
            members.sort_by_cached_key(|a| (self.chain(*a).len(), *a));
            let in_cycle: BTreeSet<u32> = cycle.iter().copied().collect();
            // Members whose facts are computed from each member's.
            let mut dependents: BTreeMap<u32, BTreeSet<usize>> = BTreeMap::new();
            for (i, alias) in members.iter().enumerate() {
                for dep in deps.get(alias).into_iter().flatten() {
                    if in_cycle.contains(dep) {
                        dependents.entry(*dep).or_default().insert(i);
                    }
                }
            }
            let cyclic = !dependents.is_empty();
            let mut view: BTreeMap<u32, AVal> = cycle
                .iter()
                .map(|&a| {
                    let mut v = top();
                    add_tag(&mut v, a);
                    (a, v)
                })
                .collect();
            let mut stale: BTreeSet<usize> = (0..members.len()).collect();
            let rounds = if cyclic {
                cycle.len().saturating_add(1)
            } else {
                0
            };
            let mut work = cycle.len().saturating_mul(CYCLE_WORK);
            for round in 0..=rounds {
                if round > 0 && (stale.is_empty() || stale.len() > work) {
                    break;
                }
                work = work.saturating_sub(stale.len());
                self.round_view = Some(view);
                let mut updates: BTreeMap<u32, AVal> = BTreeMap::new();
                for &alias in stale.iter().filter_map(|&i| members.get(i)) {
                    let parent = self.g.refines.get(&alias).and_then(|e| e.parent);
                    // A parent on the cycle has this round's facts if it was reassumed.
                    let mut v = parent
                        .and_then(|p| {
                            updates
                                .get(&p)
                                .or_else(|| self.round_view.as_ref().and_then(|r| r.get(&p)))
                                .or_else(|| self.universal.get(&p))
                        })
                        .cloned()
                        .unwrap_or_else(top);
                    if let Some(Some(pred)) = table.preds.get(&alias) {
                        self.steps = 0;
                        self.budget = PRED_STEP_BUDGET;
                        self.assume_own(&mut v, alias, pred);
                    }
                    add_tag(&mut v, alias);
                    updates.insert(alias, v);
                }
                view = self.round_view.take().unwrap_or_default();
                stale.clear();
                for (alias, v) in updates {
                    if !view.get(&alias).is_some_and(|old| same(old, &v)) {
                        stale.extend(dependents.get(&alias).into_iter().flatten());
                        view.insert(alias, v);
                    }
                }
            }
            self.universal.extend(view);
        }
        self.steps = 0;
        self.budget = FN_STEP_BUDGET;
    }

    /// For each refined alias, the aliases its facts are computed from: its parent, and
    /// the refined results of the functions and externs called in its own predicate.
    fn alias_deps(&self) -> BTreeMap<u32, BTreeSet<u32>> {
        let mut deps: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for (&alias, entry) in &self.g.refines {
            let mut out: BTreeSet<u32> = entry.parent.into_iter().collect();
            if let Some(Some(pred)) = self.table.preds.get(&alias) {
                visit_expr(pred, &mut |e| match &e.kind {
                    HirExprKind::CallFn { func_idx, .. } => {
                        if let Some(contracts) = usize::try_from(*func_idx)
                            .ok()
                            .and_then(|i| self.funcs.get(i))
                            .and_then(Option::as_ref)
                            .and_then(|f| f.contracts.as_deref())
                        {
                            out.extend(contracts.ret_refine);
                            shape_aliases(&contracts.nested_return, &mut out);
                        }
                    }
                    HirExprKind::CallExtern { extern_idx, .. } => {
                        if let Some(refine) = usize::try_from(*extern_idx)
                            .ok()
                            .and_then(|i| self.g.extern_refines.get(i))
                        {
                            out.extend(refine.ret);
                            shape_aliases(&refine.returned, &mut out);
                        }
                    }
                    _ => {}
                });
            }
            deps.insert(alias, out);
        }
        deps
    }

    /// Evaluate `cond` (no obligations) in a fresh environment holding only `binds`, or in
    /// the current one extended by `binds`.
    fn eval_pred(
        &mut self,
        cond: &HirExpr,
        binds: &[(u32, AVal)],
        fresh: bool,
    ) -> (Tri, Option<Blame>) {
        if self.nest >= MAX_PRED_NEST {
            return (Tri::Unknown, None);
        }
        self.nest = self.nest.saturating_add(1);
        let saved_env = if fresh {
            core::mem::take(&mut self.env)
        } else {
            self.env.clone()
        };
        let saved_dead = core::mem::replace(&mut self.dead, false);
        let saved_checking = core::mem::replace(&mut self.checking, false);
        let saved_blame = self.blame.take();
        let saved_steps = core::mem::replace(&mut self.steps, 0);
        let saved_budget = core::mem::replace(&mut self.budget, PRED_STEP_BUDGET);
        for (slot, v) in binds {
            self.env.insert(*slot, v.clone());
        }
        let saved_blind = core::mem::replace(&mut self.blind, false);
        let v = self.eval(cond, false);
        let t = if self.steps > self.budget {
            Tri::Unknown
        } else {
            tri(&v)
        };
        self.blind = saved_blind;
        let blame = self.blame.take();
        self.env = saved_env;
        self.dead = saved_dead;
        self.checking = saved_checking;
        self.blame = saved_blame;
        self.steps = saved_steps;
        self.budget = saved_budget;
        self.nest = self.nest.saturating_sub(1);
        (t, blame.filter(|_| t == Tri::False))
    }

    /// Evaluate `e` without obligations or lasting effects.
    fn peek(&mut self, e: &HirExpr) -> AVal {
        let saved_env = self.env.clone();
        let saved_dead = self.dead;
        let saved_checking = core::mem::replace(&mut self.checking, false);
        let saved_blame = self.blame.take();
        let v = self.eval(e, false);
        self.env = saved_env;
        self.dead = saved_dead;
        self.checking = saved_checking;
        self.blame = saved_blame;
        v
    }

    /// Drop what is kept per node address (see [`Self::expr_writes`]).
    fn forget_nodes(&mut self) {
        self.expr_writes.clear();
        self.block_writes.clear();
        self.checked_selves.clear();
    }

    /// What `expr` may write. Computed bottom-up once per node of the current walk: the
    /// summaries of its descendants are kept too, so a nested node asked about later costs
    /// a lookup (see [`Self::expr_writes`]).
    #[allow(clippy::too_many_lines)]
    fn writes(&mut self, expr: &HirExpr) -> Rc<Writes> {
        let key = core::ptr::from_ref(expr).addr();
        if let Some(w) = self.expr_writes.get(&key) {
            return Rc::clone(w);
        }
        let mut own = Writes::default();
        let mut children = Vec::new();
        match &expr.kind {
            HirExprKind::Unit
            | HirExprKind::Bool(_)
            | HirExprKind::Int(_)
            | HirExprKind::Float(_)
            | HirExprKind::String(_)
            | HirExprKind::Local(_) => {}
            HirExprKind::FString(items)
            | HirExprKind::List(items)
            | HirExprKind::RecordInit { fields: items, .. }
            | HirExprKind::VariantInit { args: items, .. }
            | HirExprKind::CallFn { args: items, .. }
            | HirExprKind::CallExtern { args: items, .. }
            | HirExprKind::CallBuiltin { args: items, .. } => {
                children.extend(items.iter().map(|e| self.writes(e)));
            }
            HirExprKind::Map(entries) => {
                for (k, v) in entries {
                    children.push(self.writes(k));
                    children.push(self.writes(v));
                }
            }
            HirExprKind::Unary { expr: inner, .. }
            | HirExprKind::FieldGet { target: inner, .. }
            | HirExprKind::ListLen(inner)
            | HirExprKind::MapLen(inner)
            | HirExprKind::TryOption(inner)
            | HirExprKind::TryResult(inner)
            | HirExprKind::JsonDecode { input: inner, .. }
            | HirExprKind::JsonEncode { value: inner, .. }
            | HirExprKind::Digest { value: inner, .. } => children.push(self.writes(inner)),
            HirExprKind::Binary { left, right, .. }
            | HirExprKind::ListGet {
                target: left,
                index: right,
            }
            | HirExprKind::MapGet {
                target: left,
                key: right,
            } => {
                children.push(self.writes(left));
                children.push(self.writes(right));
            }
            HirExprKind::RecordUpdate {
                base, overrides, ..
            } => {
                children.push(self.writes(base));
                children.extend(overrides.iter().map(|(_, v)| self.writes(v)));
            }
            HirExprKind::MutMethod { target, op } => {
                own.places.push((target.root_slot, lvalue_fields(target)));
                children.extend(lvalue_exprs(target).map(|e| self.writes(e)));
                match &**op {
                    HirMutOp::ListPush(v) | HirMutOp::MapRemove { key: v } => {
                        children.push(self.writes(v));
                    }
                    HirMutOp::ListPop => {}
                    HirMutOp::ListSet { index: a, value: b }
                    | HirMutOp::MapInsert { key: a, value: b } => {
                        children.push(self.writes(a));
                        children.push(self.writes(b));
                    }
                }
            }
            HirExprKind::If {
                cond,
                then_block,
                else_expr,
            } => {
                children.push(self.writes(cond));
                children.push(self.block_writes(then_block));
                if let Some(e) = else_expr {
                    children.push(self.writes(e));
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                children.push(self.writes(scrutinee));
                for arm in arms {
                    own.pattern(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        children.push(self.writes(guard));
                    }
                    children.push(self.writes(&arm.body));
                }
            }
            HirExprKind::Block(block) => children.push(self.block_writes(block)),
            HirExprKind::ListHof { list, kind } => {
                children.push(self.writes(list));
                let body = match kind {
                    HirListHofKind::Fold {
                        acc_slot,
                        item_slot,
                        init,
                        body,
                    } => {
                        own.binds.extend([*acc_slot, *item_slot]);
                        children.push(self.writes(init));
                        body
                    }
                    HirListHofKind::Map { item_slot, body }
                    | HirListHofKind::Filter { item_slot, body }
                    | HirListHofKind::Any { item_slot, body }
                    | HirListHofKind::All { item_slot, body }
                    | HirListHofKind::Find { item_slot, body }
                    | HirListHofKind::FlatMap { item_slot, body }
                    | HirListHofKind::SortByKey { item_slot, body }
                    | HirListHofKind::GroupBy { item_slot, body } => {
                        own.binds.push(*item_slot);
                        body
                    }
                };
                children.push(self.writes(body));
            }
            HirExprKind::OptionHof { opt, kind } => {
                children.push(self.writes(opt));
                match kind {
                    HirOptionHofKind::Map { val_slot, body }
                    | HirOptionHofKind::AndThen { val_slot, body } => {
                        own.binds.push(*val_slot);
                        children.push(self.writes(body));
                    }
                    HirOptionHofKind::OkOr { err } => children.push(self.writes(err)),
                }
            }
            HirExprKind::ResultHof { res, kind } => {
                children.push(self.writes(res));
                match kind {
                    HirResultHofKind::Map { val_slot, body }
                    | HirResultHofKind::AndThen { val_slot, body } => {
                        own.binds.push(*val_slot);
                        children.push(self.writes(body));
                    }
                    HirResultHofKind::MapErr { err_slot, body } => {
                        own.binds.push(*err_slot);
                        children.push(self.writes(body));
                    }
                }
            }
        }
        let w = Writes::make(own, children, &self.no_writes);
        self.expr_writes.insert(key, Rc::clone(&w));
        w
    }

    /// What `block` may write (see [`Self::writes`]).
    fn block_writes(&mut self, block: &HirBlock) -> Rc<Writes> {
        let key = core::ptr::from_ref(block).addr();
        if let Some(w) = self.block_writes.get(&key) {
            return Rc::clone(w);
        }
        let mut own = Writes::default();
        let mut children = Vec::new();
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let { slot, value } => {
                    own.binds.extend(*slot);
                    children.push(self.writes(value));
                }
                HirStmtKind::Assign { target, op, value } => {
                    own.assign(target, *op, value);
                    children.extend(lvalue_exprs(target).map(|e| self.writes(e)));
                    children.push(self.writes(value));
                }
                HirStmtKind::ForList {
                    item_slot,
                    list,
                    body,
                } => {
                    own.binds.push(*item_slot);
                    children.push(self.writes(list));
                    children.push(self.block_writes(body));
                }
                HirStmtKind::ForListIndexed {
                    index_slot,
                    item_slot,
                    list,
                    body,
                } => {
                    own.binds.extend([*index_slot, *item_slot]);
                    children.push(self.writes(list));
                    children.push(self.block_writes(body));
                }
                HirStmtKind::ForMap {
                    key_slot,
                    val_slot,
                    map,
                    body,
                } => {
                    own.binds.extend([*key_slot, *val_slot]);
                    children.push(self.writes(map));
                    children.push(self.block_writes(body));
                }
                HirStmtKind::ForRange {
                    var_slot,
                    start,
                    end,
                    body,
                }
                | HirStmtKind::ForRangeInclusive {
                    var_slot,
                    start,
                    end,
                    body,
                } => {
                    own.binds.push(*var_slot);
                    children.push(self.writes(start));
                    children.push(self.writes(end));
                    children.push(self.block_writes(body));
                }
                HirStmtKind::While { cond, body } => {
                    children.push(self.writes(cond));
                    children.push(self.block_writes(body));
                }
                HirStmtKind::Assert { cond: e }
                | HirStmtKind::Expr(e)
                | HirStmtKind::Fail { message: e }
                | HirStmtKind::Return(Some(e)) => children.push(self.writes(e)),
                HirStmtKind::AssertEq { left, right } => {
                    children.push(self.writes(left));
                    children.push(self.writes(right));
                }
                HirStmtKind::Break | HirStmtKind::Continue | HirStmtKind::Return(None) => {}
            }
        }
        if let Some(tail) = &block.tail {
            children.push(self.writes(tail));
        }
        let w = Writes::make(own, children, &self.no_writes);
        self.block_writes.insert(key, Rc::clone(&w));
        w
    }

    fn havoc(&mut self, slots: &BTreeSet<u32>) {
        for slot in slots {
            let mut v = self.element_facts(self.local_shape(*slot));
            if let Some((refine, _)) = self.let_refine(*slot) {
                add_tag(&mut v, refine);
            }
            self.env.insert(*slot, v);
        }
    }

    // ----- obligations ------------------------------------------------------------------

    fn check_refine(&mut self, refine: u32, v: &AVal, span: Span, ctx: &Ctx) {
        if !self.checking || self.dead || self.has_tag(v, refine) {
            return;
        }
        let mut unknown = false;
        for alias in self.chain(refine).into_iter().rev() {
            if self.has_tag(v, alias) {
                continue;
            }
            let table = self.table;
            let Some(Some(pred)) = table.preds.get(&alias) else {
                continue;
            };
            // Re-entering an alias whose predicate is being proven or assumed: only for a
            // constant, whose evaluation cannot lean on the outer, unproven entry. It runs
            // without obligations, so it never reaches `check_refine` again (depth one),
            // and assumes nothing about aliases in progress (`assume_refined`).
            let entered = self.in_progress.insert(alias);
            if !entered && !constant(v) {
                unknown = true;
                continue;
            }
            let reentry = u32::from(!entered);
            self.reentry = self.reentry.saturating_add(reentry);
            let (t, blame) = self.with_facts(table.pred_facts.get(&alias), |p| {
                p.eval_pred(pred, &[(0, v.clone())], true)
            });
            self.reentry = self.reentry.saturating_sub(reentry);
            if entered {
                self.in_progress.remove(&alias);
            }
            match t {
                Tri::True => {}
                Tri::False => {
                    self.report_violation(alias, refine, v, span, ctx, blame);
                    return;
                }
                Tri::Unknown => unknown = true,
            }
        }
        if unknown {
            self.report_unknown(refine, span, ctx);
        }
    }

    fn refine_name(&self, refine: u32) -> String {
        self.g
            .refines
            .get(&refine)
            .map_or_else(|| String::from("<refined type>"), |r| r.name.clone())
    }

    fn pred_text(&self, refine: u32) -> String {
        self.g
            .refines
            .get(&refine)
            .map(|r| expr_text(&r.refinement.pred))
            .unwrap_or_default()
    }

    fn with_ctx(&self, mut diag: Diagnostic, ctx: &Ctx, outer: &str, policy: bool) -> Diagnostic {
        let pred = self.pred_text_for(outer);
        match ctx {
            Ctx::Arg {
                callee,
                param,
                is_extern: true,
            } => {
                diag = diag.with_note(format!(
                    "`{callee}` takes `{param}: {outer}`, a host policy that requires `{pred}`"
                ));
            }
            Ctx::Arg { callee, param, .. } => {
                diag = diag.with_note(format!(
                    "`{callee}` expects `{param}: {outer}`, which requires `{pred}`"
                ));
            }
            Ctx::Element(site) => {
                diag = diag.with_note(format!(
                    "an element or payload of {site} must satisfy `{outer}`"
                ));
            }
            Ctx::Let { ann } => {
                diag = diag.with_secondary_label(
                    *ann,
                    format!("expected `{outer}` because of this annotation"),
                );
            }
            Ctx::Return => {
                diag = diag.with_note(format!(
                    "`{}` returns `{outer}`, which requires `{pred}`",
                    self.func_name
                ));
            }
            Ctx::Field { record, field } => {
                diag = diag.with_note(format!(
                    "field `{record}.{field}` has type `{outer}`, which requires `{pred}`"
                ));
            }
        }
        if policy {
            diag
        } else {
            diag.with_note(format!("`{outer}` is `{pred}`"))
        }
    }

    fn pred_text_for(&self, name: &str) -> String {
        self.g
            .refines
            .values()
            .find(|r| r.name == name)
            .map(|r| expr_text(&r.refinement.pred))
            .unwrap_or_default()
    }

    fn report_violation(
        &mut self,
        alias: u32,
        refine: u32,
        v: &AVal,
        span: Span,
        ctx: &Ctx,
        blame: Option<Blame>,
    ) {
        let Some(entry) = self.g.refines.get(&alias) else {
            return;
        };
        let name = entry.name.clone();
        let outer = self.refine_name(refine);
        let pred = self.pred_text(alias);
        let message = entry.refinement.message.as_ref().map(|m| m.text.clone());
        let policy = message.is_some()
            || matches!(
                ctx,
                Ctx::Arg {
                    is_extern: true,
                    ..
                }
            );
        let (code, headline) = if policy {
            let headline = message.unwrap_or_else(|| match ctx {
                Ctx::Arg { callee, .. } => {
                    format!("argument violates host policy `{outer}` of `{callee}`")
                }
                _ => format!("value violates host policy `{outer}`"),
            });
            ("E0412", headline)
        } else {
            (
                "E0410",
                format!("value does not satisfy refined type `{outer}`"),
            )
        };
        let field_name = |mark: &DefaultMark| -> String {
            match self.g.table.get(mark.record) {
                Some(TypeDef::Record { fields, .. }) => usize::try_from(mark.field)
                    .ok()
                    .and_then(|i| fields.get(i))
                    .map_or_else(|| format!("field #{}", mark.field), |f| f.name.clone()),
                _ => format!("field #{}", mark.field),
            }
        };
        let label = blame.as_ref().map_or_else(
            || match &v.shape {
                Shape::Int(lo, hi) if lo == hi => {
                    format!("this is `{lo}`, but `{name}` requires `{pred}`")
                }
                Shape::Str(StrFacts { exact: Some(s), .. }) => {
                    format!("this is {}, but `{name}` requires `{pred}`", quote(s))
                }
                _ => format!("this value never satisfies `{pred}`"),
            },
            |b| format!("{} defaults to {}", field_name(&b.mark), b.actual),
        );
        let decl_label = if policy {
            format!("host policy `{name}` declared here")
        } else {
            format!("refined type `{name}` declared here")
        };
        let mut diag = Diagnostic::error(code, span, headline)
            .with_label(label)
            .with_secondary_label(entry.refinement.span, decl_label);
        diag = self.with_ctx(diag, ctx, &outer, policy);
        if let Some(b) = blame {
            let field = field_name(&b.mark);
            diag = diag.with_note(format!(
                "`{field}` was omitted, so it took its declared default `{}`",
                b.actual
            ));
            if let Some(required) = b.required {
                let insert = Span::new(
                    b.mark.site.span.source,
                    b.mark.site.insert_at,
                    b.mark.site.insert_at,
                );
                let text = if b.mark.site.has_explicit {
                    format!(", {field}: {required}")
                } else {
                    format!("{field}: {required}")
                };
                diag = diag
                    .with_hint(format!("add the required field {field}: {required},"))
                    .with_fix(Fix::single(
                        format!("add the required field `{field}: {required}`"),
                        Applicability::MachineApplicable,
                        insert,
                        text,
                    ));
            }
        }
        if self.verdicts == Verdicts::Deferred {
            let fallback = self.unknown_diag(refine, span, ctx);
            self.deferred.push(DeferredFailure {
                definite: diag,
                fallback,
            });
            return;
        }
        self.out.push(diag);
    }

    fn report_unknown(&mut self, refine: u32, span: Span, ctx: &Ctx) {
        if let Some(diag) = self.unknown_diag(refine, span, ctx) {
            self.out.push(diag);
        }
    }

    fn unknown_diag(&self, refine: u32, span: Span, ctx: &Ctx) -> Option<Diagnostic> {
        let entry = self.g.refines.get(&refine)?;
        let name = entry.name.clone();
        let pred = expr_text(&entry.refinement.pred);
        let mut diag = Diagnostic::error(
            "E0410",
            span,
            format!("cannot prove value satisfies refined type `{name}`"),
        )
        .with_label(format!("this value is not known to satisfy `{pred}`"))
        .with_secondary_label(entry.refinement.span, format!("refined type `{name}` declared here"))
        .with_hint(format!(
            "check the value at runtime with `{name}.of(value)`, which returns `Option<{name}>`: `match {name}.of(value) {{ Some(v) => ..., None => ... }}`"
        ));
        diag = self.with_ctx(diag, ctx, &name, true);
        if self.blind {
            diag = diag.with_note(format!(
                "`{}` is too large for the prover's step budget, so the prover tracked fewer facts after the budget ran out; split it into smaller functions",
                self.func_name
            ));
        }
        Some(diag)
    }

    /// Report a definite failure that has no weaker form (a `requires` or `ensures`
    /// clause that always fails, which its runtime check also catches).
    fn report_definite(&mut self, diag: Diagnostic) {
        if self.verdicts == Verdicts::Deferred {
            self.deferred.push(DeferredFailure {
                definite: diag,
                fallback: None,
            });
        } else {
            self.out.push(diag);
        }
    }

    fn report_requires(&mut self, callee: &str, clause: &HirClause, span: Span) {
        let message = clause
            .message
            .clone()
            .unwrap_or_else(|| format!("this call violates the precondition of `{callee}`"));
        self.report_definite(
            Diagnostic::error("E0420", span, message)
                .with_label(format!("this call always fails `requires {}`", clause.text))
                .with_secondary_label(clause.span, "precondition declared here")
                .with_hint("change the arguments so the precondition holds"),
        );
    }

    /// Obligations of a value returned from the current function at `span`.
    fn ret_obligations(&mut self, v: &AVal, span: Span) {
        if !self.checking || self.dead {
            return;
        }
        let Some(contracts) = self.contracts else {
            return;
        };
        self.ret_refine_checks(contracts, v, span);
        self.ensures_obligations(contracts, v);
        self.ensures_verdicts(contracts, v, span);
    }

    /// [`Self::ret_obligations`] for a returned `Type.of(x)` result `v`, whose `Some`
    /// payload is tagged. When both outcomes are possible, each is checked on its own, as
    /// the runtime returns one or the other: a fact read from the `Some` payload (through
    /// `unwrap_or`, say) must not mix with the `None` case. The prover cannot tell whether
    /// an outcome is actually possible, so a definite failure counts only if every outcome
    /// fails it; otherwise it is unprovable, or left to the clause's runtime check.
    fn of_ret_obligations(&mut self, v: &AVal, span: Span) {
        let outcomes: Vec<AVal> = match &v.shape {
            Shape::Variant(map) if map.len() > 1 => map
                .iter()
                .map(|(idx, payload)| AVal {
                    shape: Shape::Variant(Variants::one(idx, payload.map(<[AVal]>::to_vec))),
                    tags: v.tags.clone(),
                    defaulted: v.defaulted.clone(),
                })
                .collect(),
            _ => return self.ret_obligations(v, span),
        };
        if !self.checking || self.dead {
            return;
        }
        let saved_verdicts = core::mem::replace(&mut self.verdicts, Verdicts::Deferred);
        let saved_deferred = core::mem::take(&mut self.deferred);
        let mut per_outcome: Vec<(Vec<Diagnostic>, Vec<DeferredFailure>)> = Vec::new();
        for outcome in &outcomes {
            let mark = self.out.len();
            self.ret_obligations(outcome, span);
            let reported = self.out.split_off(mark);
            per_outcome.push((reported, core::mem::take(&mut self.deferred)));
        }
        self.verdicts = saved_verdicts;
        self.deferred = saved_deferred;
        let mut merged: Vec<Diagnostic> = Vec::new();
        let mut keep = |diag: Diagnostic| {
            if !merged.contains(&diag) {
                merged.push(diag);
            }
        };
        for (reported, _) in &per_outcome {
            reported.iter().cloned().for_each(&mut keep);
        }
        for (_, failures) in &per_outcome {
            for failure in failures {
                let everywhere = per_outcome
                    .iter()
                    .all(|(_, other)| other.iter().any(|f| f.same_failure(failure)));
                if everywhere {
                    keep(failure.definite.clone());
                } else if let Some(fallback) = &failure.fallback {
                    keep(fallback.clone());
                }
            }
        }
        // A returned `Type.of` is never inside another one's obligations (those evaluate
        // their clauses as values, not returns), so nothing encloses this split.
        self.out.extend(merged);
    }

    /// The return type's refinements for returned value `v`.
    fn ret_refine_checks(&mut self, contracts: &'p HirContracts, v: &AVal, span: Span) {
        self.check_nested(&contracts.nested_return, v, span, &Ctx::Return);
        if let Some(refine) = contracts.ret_refine {
            self.check_refine(refine, v, span, &Ctx::Return);
        }
    }

    /// Definite `ensures` failures (E0421) for returned value `v`.
    fn ensures_verdicts(&mut self, contracts: &'p HirContracts, v: &AVal, span: Span) {
        for clause in &contracts.ensures {
            let (t, _) = self.eval_pred(&clause.cond, &[(contracts.result_slot, v.clone())], false);
            if t == Tri::False {
                let message = clause.message.clone().unwrap_or_else(|| {
                    format!(
                        "this return value violates the postcondition of `{}`",
                        self.func_name
                    )
                });
                self.report_definite(
                    Diagnostic::error("E0421", span, message)
                        .with_label(format!("this value always fails `ensures {}`", clause.text))
                        .with_secondary_label(clause.span, "postcondition declared here")
                        .with_hint("return a value that satisfies the postcondition"),
                );
            }
        }
    }

    /// Obligations inside the `ensures` clauses (annotated `let` bindings, call arguments)
    /// when the function returns `v`: the epilogue runs each clause only once the earlier
    /// ones held. Leaves the environment unchanged.
    fn ensures_obligations(&mut self, contracts: &'p HirContracts, v: &AVal) {
        if contracts.ensures.is_empty() {
            return;
        }
        let saved_env = self.env.clone();
        let saved_blame = self.blame.take();
        self.env.insert(contracts.result_slot, v.clone());
        for clause in &contracts.ensures {
            if self.dead {
                break;
            }
            let _ = self.eval(&clause.cond, false);
            self.assume(&clause.cond, true);
        }
        self.env = saved_env;
        self.dead = false;
        self.blame = saved_blame;
    }

    // ----- statements -------------------------------------------------------------------

    fn block(&mut self, block: &HirBlock, ret: bool) -> AVal {
        for stmt in &block.stmts {
            if self.dead {
                return top();
            }
            self.stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            return self.eval(tail, ret);
        }
        if ret {
            self.ret_obligations(&top(), block.span);
        }
        top()
    }

    #[allow(clippy::too_many_lines)]
    fn stmt(&mut self, stmt: &HirStmt) {
        match &stmt.kind {
            HirStmtKind::Let { slot, value } => {
                let mut v = self.eval(value, false);
                if slot.is_none()
                    && let Some((refine, ann)) = self
                        .contracts
                        .and_then(|c| c.wildcard_refines.get(&stmt.span))
                        .copied()
                {
                    self.check_refine(refine, &v, value.span, &Ctx::Let { ann });
                }
                if let Some(slot) = slot {
                    self.slot_tys.insert(*slot, value.ty.clone());
                    if let Some((shape, ann)) =
                        self.contracts.and_then(|c| c.nested_locals.get(slot))
                    {
                        self.check_nested(shape, &v, value.span, &Ctx::Let { ann: *ann });
                        v = self.element_facts(shape);
                    }
                    if let Some((refine, ann)) = self.let_refine(*slot) {
                        self.check_refine(refine, &v, value.span, &Ctx::Let { ann });
                        add_tag(&mut v, refine);
                    }
                    self.env.insert(*slot, v);
                }
            }
            HirStmtKind::Assign { target, op, value } => {
                self.assign(target, *op, value, stmt.span);
            }
            HirStmtKind::ForList {
                item_slot,
                list,
                body,
            } => {
                let value = self.eval(list, false);
                self.loop_body(body, None, &[(*item_slot, item(&value))]);
            }
            HirStmtKind::ForListIndexed {
                index_slot,
                item_slot,
                list,
                body,
            } => {
                let value = self.eval(list, false);
                self.loop_body(
                    body,
                    None,
                    &[(*index_slot, int(0, i64::MAX)), (*item_slot, item(&value))],
                );
            }
            HirStmtKind::ForMap {
                key_slot,
                val_slot,
                map,
                body,
            } => {
                let value = self.eval(map, false);
                self.loop_body(
                    body,
                    None,
                    &[
                        (*key_slot, nested::map_key(&value)),
                        (*val_slot, nested::map_val(&value)),
                    ],
                );
            }
            HirStmtKind::ForRange {
                var_slot,
                start,
                end,
                body,
            } => {
                let s = self.eval(start, false);
                let e = self.eval(end, false);
                let var = range_var(&s, &e, false);
                self.loop_body(body, None, &[(*var_slot, var)]);
            }
            HirStmtKind::ForRangeInclusive {
                var_slot,
                start,
                end,
                body,
            } => {
                let s = self.eval(start, false);
                let e = self.eval(end, false);
                let var = range_var(&s, &e, true);
                self.loop_body(body, None, &[(*var_slot, var)]);
            }
            HirStmtKind::While { cond, body } => {
                let (body_writes, cond_writes) = (self.block_writes(body), self.writes(cond));
                self.havoc(&body_writes.slots());
                self.havoc(&cond_writes.slots());
                let _ = self.eval(cond, false);
                self.loop_body(body, Some(cond), &[]);
            }
            // Asserts neither narrow nor end the path: lowered contract checks precede the
            // call they guard, and the call must still be seen to report its obligation.
            HirStmtKind::Assert { cond } => {
                let _ = self.eval(cond, false);
            }
            HirStmtKind::AssertEq { left, right } => {
                let _ = self.eval(left, false);
                let _ = self.eval(right, false);
            }
            HirStmtKind::Break | HirStmtKind::Continue => self.dead = true,
            HirStmtKind::Return(value) => {
                match value {
                    Some(value) => {
                        let _ = self.eval(value, true);
                    }
                    None => self.ret_obligations(&top(), stmt.span),
                }
                self.dead = true;
            }
            HirStmtKind::Expr(e) => {
                let _ = self.eval(e, false);
            }
            HirStmtKind::Fail { message } => {
                let _ = self.eval(message, false);
                self.dead = true;
            }
        }
    }

    /// `target op= value`: the new value must satisfy the refinement of the assigned field,
    /// of every refined field (a refined record alias) on the path to it, and of the root's
    /// `let` annotation.
    fn assign(
        &mut self,
        target: &HirLValue,
        op: morrow_syntax::AssignOp,
        value: &HirExpr,
        span: Span,
    ) {
        // Match `emit_place`: evaluate index/key expressions along the target path before the
        // right-hand side. For a bare local compound assignment (`x += rhs`), `emit_place`
        // loads `x` before evaluating `rhs`; for a stepped place (`r.f += rhs`), `emit_place`
        // pre-evaluates operands whenever `rhs` may mutate the root, so reading `root` after
        // evaluating operands matches both the hazard and non-hazard paths.
        let last_step = target.steps.len().saturating_sub(1);
        let mut last_map_key: Option<(AVal, Span)> = None;
        for (idx, step) in target.steps.iter().enumerate() {
            match step {
                HirLValueStep::ListIndex { index: e, .. } => {
                    let _ = self.eval(e, false);
                }
                HirLValueStep::MapIndex { key: e, .. } => {
                    let kv = self.eval(e, false);
                    if idx == last_step {
                        last_map_key = Some((kv, e.span));
                    }
                }
                HirLValueStep::Field { .. } => {}
            }
        }
        let root = target.root_slot;
        let pre_bare_root = if target.steps.is_empty() && compound_op(op).is_some() {
            Some(self.env.get(root).cloned().unwrap_or_else(top))
        } else {
            None
        };
        let rhs = self.eval(value, false);
        let fields: Option<Vec<u32>> = target
            .steps
            .iter()
            .map(|s| match s {
                HirLValueStep::Field { field_idx, .. } => Some(*field_idx),
                _ => None,
            })
            .collect();
        let new_leaf = match compound_op(op) {
            None => rhs,
            Some(bin) => {
                // The current value of a bare local was loaded before `rhs`; for a stepped
                // field path it is read after evaluating operands; through an index it is
                // unknown.
                let cur = pre_bare_root.unwrap_or_else(|| {
                    fields.as_ref().map_or_else(top, |path| {
                        let root_val = self.env.get(root).cloned().unwrap_or_else(top);
                        get_path(&root_val, path)
                    })
                });
                match (&cur.shape, &rhs.shape) {
                    (Shape::Int(l_lo, l_hi), Shape::Int(r_lo, r_hi)) => {
                        int_arith(bin, (*l_lo, *l_hi), (*r_lo, *r_hi))
                    }
                    _ => top(),
                }
            }
        };
        let mut next = match &fields {
            Some(path) if path.is_empty() => new_leaf.clone(),
            Some(path) => {
                let mut cur = self.env.get(root).cloned().unwrap_or_else(top);
                cur.tags.clear();
                if set_path(&mut cur, path, new_leaf.clone()) {
                    cur
                } else {
                    top()
                }
            }
            None => top(),
        };
        let (shape, map_key_shape) = self.place_shape_and_map_key(target);
        if op == morrow_syntax::AssignOp::Assign
            && !map_key_shape.empty()
            && let Some((key_val, key_span)) = last_map_key
        {
            self.check_nested(
                &map_key_shape,
                &key_val,
                key_span,
                &Ctx::Let { ann: target.span },
            );
        }
        self.check_nested(&shape, &new_leaf, span, &Ctx::Let { ann: target.span });
        if !self.local_shape(root).empty() {
            next = self.element_facts(self.local_shape(root));
        }
        self.env.insert(root, next.clone());
        self.place_obligations(target, Some((&new_leaf, value.span)), span);
        if let Some((refine, ann)) = self.let_refine(root) {
            self.check_refine(refine, &next, span, &Ctx::Let { ann });
            add_tag(&mut next, refine);
        }
        self.env.insert(root, next);
    }

    /// Refinement obligations of the record fields along `target` after it changed. `leaf`
    /// is the new value of the whole place (`None` when it was mutated in place, so
    /// unknown); intermediate values are read back from the environment, which already
    /// holds the updated root.
    fn place_obligations(&mut self, target: &HirLValue, leaf: Option<(&AVal, Span)>, span: Span) {
        let Some(mut ty) = self.slot_tys.get(&target.root_slot).cloned() else {
            return;
        };
        let root = self.env.get(target.root_slot).cloned().unwrap_or_else(top);
        let mut path: Option<Vec<u32>> = Some(Vec::new());
        let last = target.steps.len().saturating_sub(1);
        for (k, step) in target.steps.iter().enumerate() {
            let container = ty.clone();
            match step {
                HirLValueStep::Field {
                    field_idx,
                    field_ty,
                    ..
                } => {
                    if let Some(p) = &mut path {
                        p.push(*field_idx);
                    }
                    if let TypeRef::Record(id) = container
                        && let Some(Some(refine)) = self
                            .g
                            .field_refines
                            .get(&id)
                            .and_then(|r| usize::try_from(*field_idx).ok().and_then(|i| r.get(i)))
                            .copied()
                    {
                        let (v, at) = match (k == last, leaf) {
                            (true, Some((v, at))) => (v.clone(), at),
                            _ => (path.as_ref().map_or_else(top, |p| get_path(&root, p)), span),
                        };
                        let ctx = self.field_ctx(id, *field_idx);
                        self.check_refine(refine, &v, at, &ctx);
                    }
                    ty = field_ty.clone();
                }
                HirLValueStep::ListIndex { elem_ty, .. } => {
                    path = None;
                    ty = elem_ty.clone();
                }
                HirLValueStep::MapIndex { val_ty, .. } => {
                    path = None;
                    ty = val_ty.clone();
                }
            }
        }
    }

    /// Walk a loop body once with everything it may change unknown; the state after the
    /// loop is the state before the body with those slots unknown.
    fn loop_body(&mut self, body: &HirBlock, cond: Option<&HirExpr>, vars: &[(u32, AVal)]) {
        if self.dead {
            return;
        }
        let body_writes = self.block_writes(body);
        self.havoc(&body_writes.slots());
        if let Some(cond) = cond {
            let cond_writes = self.writes(cond);
            self.havoc(&cond_writes.slots());
        }
        let before = self.env.clone();
        for (slot, v) in vars {
            self.env.insert(*slot, v.clone());
        }
        if let Some(cond) = cond {
            self.assume(cond, true);
        }
        if !self.dead {
            let _ = self.block(body, false);
        }
        self.env = before;
        self.dead = false;
    }

    // ----- expressions ------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    fn eval(&mut self, e: &HirExpr, ret: bool) -> AVal {
        if self.dead {
            return top();
        }
        self.steps = self.steps.saturating_add(1);
        if self.over_budget() {
            if self.on_overrun == Overrun::GoBlind && self.nest == 0 {
                // A function or declaration walk goes on blindly (see `run`).
                self.blind = true;
            } else {
                // Out of steps: stop recursing. A predicate evaluation reports `Unknown`,
                // so nothing is claimed.
                return top();
            }
        }
        let v = match &e.kind {
            HirExprKind::Unit | HirExprKind::Float(_) => top(),
            HirExprKind::Bool(b) => boolean(*b),
            HirExprKind::Int(n) => int(*n, *n),
            HirExprKind::String(s) => str_exact(s),
            HirExprKind::FString(items) => {
                for item in items {
                    let _ = self.eval(item, false);
                }
                of(Shape::Str(StrFacts::default()))
            }
            HirExprKind::Local(slot) => self.env.get(*slot).cloned().unwrap_or_else(top),
            HirExprKind::List(values) => {
                let mut acc = None;
                for value in values {
                    nested::collect(&mut acc, self.eval(value, false));
                }
                items(acc)
            }
            HirExprKind::Map(entries) => {
                let mut keys = None;
                let mut vals = None;
                for (k, v) in entries {
                    nested::collect(&mut keys, self.eval(k, false));
                    nested::collect(&mut vals, self.eval(v, false));
                }
                nested::map_entries(keys.zip(vals))
            }
            HirExprKind::RecordInit {
                type_id,
                fields,
                defaulted,
            } => self.record_init(*type_id, fields, defaulted, e.span),
            HirExprKind::RecordUpdate {
                type_id,
                base,
                overrides,
            } => {
                let mut b = self.eval(base, false);
                b.tags.clear();
                b.defaulted = None;
                let refines = self.g.field_refines.get(type_id).cloned();
                for (idx, value) in overrides {
                    let v = self.eval(value, false);
                    if let Some(Some(refine)) = refines
                        .as_ref()
                        .and_then(|r| usize::try_from(*idx).ok().and_then(|i| r.get(i)))
                    {
                        let ctx = self.field_ctx(*type_id, *idx);
                        self.check_refine(*refine, &v, value.span, &ctx);
                    }
                    if let Some(shape) = self
                        .g
                        .field_shapes
                        .get(type_id)
                        .and_then(|c| c.get(&usize::try_from(*idx).ok()?))
                    {
                        self.check_nested(shape, &v, value.span, &self.field_ctx(*type_id, *idx));
                    }
                    if !set_path(&mut b, &[*idx], v) {
                        b = top();
                    }
                }
                b
            }
            HirExprKind::VariantInit {
                type_id,
                variant_idx,
                args,
            } => {
                let vals: Vec<AVal> = args.iter().map(|a| self.eval(a, false)).collect();
                if let Some(checks) = self.g.payload_shapes.get(type_id) {
                    for (i, (v, arg)) in vals.iter().zip(args).enumerate() {
                        if let Some(shape) = checks.get(&(*variant_idx, i)) {
                            self.check_nested(shape, v, arg.span, &Ctx::Let { ann: e.span });
                        }
                    }
                }
                of(Shape::Variant(Variants::one(*variant_idx, Some(vals))))
            }
            HirExprKind::Unary { op, expr } => {
                let v = self.eval(expr, false);
                match (op, &v.shape) {
                    (UnaryOp::Not, _) => from_tri(not(tri(&v))),
                    (UnaryOp::Neg, Shape::Int(lo, hi)) => int_neg((*lo, *hi)),
                    _ => top(),
                }
            }
            HirExprKind::Binary { op, left, right } => self.binary(*op, left, right),
            HirExprKind::FieldGet { target, field_idx } => {
                let t = self.eval(target, false);
                match target.ty {
                    TypeRef::Record(id) => self.field_value(&t, id, *field_idx),
                    _ => top(),
                }
            }
            HirExprKind::ListLen(inner) | HirExprKind::MapLen(inner) => {
                let _ = self.eval(inner, false);
                int(0, i64::MAX)
            }
            HirExprKind::ListGet {
                target: a,
                index: b,
            } => {
                let value = self.eval(a, false);
                let _ = self.eval(b, false);
                item(&value)
            }
            HirExprKind::MapGet { target: a, key: b } => {
                let value = self.eval(a, false);
                let _ = self.eval(b, false);
                nested::map_val(&value)
            }
            HirExprKind::CallFn { func_idx, args } => self.call_fn(*func_idx, args, e.span),
            HirExprKind::CallExtern { extern_idx, args } => {
                self.call_extern(*extern_idx, args, e.span)
            }
            HirExprKind::CallBuiltin { builtin, args } => self.builtin(*builtin, args),
            HirExprKind::MutMethod { target, op } => {
                // Match `emit_place`: evaluate target index/key steps before method arguments.
                for step in &target.steps {
                    if let HirLValueStep::ListIndex { index: i, .. }
                    | HirLValueStep::MapIndex { key: i, .. } = step
                    {
                        let _ = self.eval(i, false);
                    }
                }
                let shape = self.place_shape(target);
                let ctx = Ctx::Let { ann: target.span };
                if let RefinedShape::Alias(id) = shape {
                    self.check_refine(id, &top(), e.span, &ctx);
                }
                match &**op {
                    HirMutOp::ListPush(value) => {
                        let v = self.eval(value, false);
                        self.check_nested(shape.list_item(), &v, value.span, &ctx);
                    }
                    HirMutOp::MapRemove { key } => {
                        let _ = self.eval(key, false);
                    }
                    HirMutOp::ListPop => {}
                    HirMutOp::ListSet { index, value } => {
                        let _ = self.eval(index, false);
                        let v = self.eval(value, false);
                        self.check_nested(shape.list_item(), &v, value.span, &ctx);
                    }
                    HirMutOp::MapInsert { key, value } => {
                        let k = self.eval(key, false);
                        let v = self.eval(value, false);
                        self.check_nested(shape.map_key(), &k, key.span, &ctx);
                        self.check_nested(shape.map_val(), &v, value.span, &ctx);
                    }
                }
                // Invalidate the mutated container in the environment BEFORE checking
                // `place_obligations`, so refined fields and enclosing refined records are
                // re-checked against the post-mutation unknown value rather than the stale
                // pre-mutation tag.
                let root = target.root_slot;
                let mut next = self.element_facts(self.local_shape(root));
                self.env.insert(root, next.clone());
                self.place_obligations(target, None, e.span);
                if let Some((refine, ann)) = self.let_refine(root) {
                    self.check_refine(refine, &next, e.span, &Ctx::Let { ann });
                    add_tag(&mut next, refine);
                }
                self.env.insert(root, next);
                top()
            }
            HirExprKind::TryOption(inner) => self.try_value(inner, 0, 1, e.span),
            HirExprKind::TryResult(inner) => self.try_value(inner, 1, 0, e.span),
            HirExprKind::If {
                cond,
                then_block,
                else_expr,
            } => return self.if_expr(cond, then_block, else_expr.as_deref(), ret, e.span),
            HirExprKind::Match { scrutinee, arms } => return self.match_expr(scrutinee, arms, ret),
            HirExprKind::Block(block) => {
                if let [
                    HirStmt {
                        kind:
                            HirStmtKind::Let {
                                slot: Some(slot), ..
                            },
                        ..
                    },
                ] = block.stmts.as_slice()
                    && let Some(shape) = self.contracts.and_then(|c| c.checked_decodes.get(slot))
                {
                    let _ = self.block(block, false);
                    let value = self.element_facts(shape);
                    if ret {
                        self.ret_obligations(&value, e.span);
                    }
                    return value;
                }
                // A returned `Type.of(x)` is tagged before its return obligations, so the
                // `ensures` clauses see the same facts as a later use of the value. Only
                // the expansion's own result is: a `return` or `?` inside the argument is
                // checked where it happens, like any other.
                let of_site = self
                    .contracts
                    .is_some_and(|c| c.of_sites.contains_key(&e.span));
                let mut v = self.block(block, ret && !of_site);
                self.tag_of_site(e.span, &mut v);
                if ret && of_site {
                    self.of_ret_obligations(&v, e.span);
                }
                return v;
            }
            HirExprKind::ListHof { list, kind } => {
                let value = self.eval(list, false);
                if self.dead {
                    return top();
                }
                self.list_hof(kind, &value)
            }
            HirExprKind::OptionHof { opt, kind } => {
                let input = self.eval(opt, false);
                if self.dead {
                    return top();
                }
                let saved = self.env.clone();
                let inner = nested::payload(&input, 1);
                let result = match kind {
                    HirOptionHofKind::Map { val_slot, body }
                    | HirOptionHofKind::AndThen { val_slot, body } => {
                        self.env.insert(*val_slot, inner);
                        let v = self.eval(body, false);
                        if matches!(kind, HirOptionHofKind::Map { .. }) {
                            nested::optional(v)
                        } else {
                            nested::optional(nested::payload(&v, 1))
                        }
                    }
                    HirOptionHofKind::OkOr { err } => nested::result(inner, self.eval(err, false)),
                };
                self.env = saved;
                self.dead = false;
                let changed = self.writes(e);
                self.havoc(&changed.slots());
                result
            }
            HirExprKind::ResultHof { res, kind } => {
                let input = self.eval(res, false);
                if self.dead {
                    return top();
                }
                let saved = self.env.clone();
                let ok = nested::payload(&input, 0);
                let err = nested::payload(&input, 1);
                let result = match kind {
                    HirResultHofKind::Map { val_slot, body }
                    | HirResultHofKind::AndThen { val_slot, body } => {
                        self.env.insert(*val_slot, ok);
                        let v = self.eval(body, false);
                        if matches!(kind, HirResultHofKind::Map { .. }) {
                            nested::result(v, err)
                        } else {
                            nested::result(
                                nested::payload(&v, 0),
                                join(&err, &nested::payload(&v, 1)),
                            )
                        }
                    }
                    HirResultHofKind::MapErr { err_slot, body } => {
                        self.env.insert(*err_slot, err);
                        nested::result(ok, self.eval(body, false))
                    }
                };
                self.env = saved;
                self.dead = false;
                let changed = self.writes(e);
                self.havoc(&changed.slots());
                result
            }
            HirExprKind::JsonDecode { input: inner, .. }
            | HirExprKind::JsonEncode { value: inner, .. }
            | HirExprKind::Digest { value: inner, .. } => {
                let _ = self.eval(inner, false);
                top()
            }
        };
        if ret {
            self.ret_obligations(&v, e.span);
        }
        if self.over_budget() { top() } else { v }
    }

    /// Whether the step budget is spent (never in a blind re-walk, which is linear).
    const fn over_budget(&self) -> bool {
        !self.blind && self.steps > self.budget
    }

    fn list_hof(&mut self, kind: &HirListHofKind, value: &AVal) -> AVal {
        let mut result = top();
        // The initial accumulator runs exactly once, before the loop: its effects persist.
        if let HirListHofKind::Fold { init, .. } = kind {
            let _ = self.eval(init, false);
            if self.dead {
                return top();
            }
        }
        // The body runs any number of times: whatever it may change is unknown in it and
        // after it.
        let changed = match kind {
            HirListHofKind::Fold { body, .. }
            | HirListHofKind::Map { body, .. }
            | HirListHofKind::Filter { body, .. }
            | HirListHofKind::Any { body, .. }
            | HirListHofKind::All { body, .. }
            | HirListHofKind::Find { body, .. }
            | HirListHofKind::FlatMap { body, .. }
            | HirListHofKind::SortByKey { body, .. }
            | HirListHofKind::GroupBy { body, .. } => self.writes(body),
        };
        self.havoc(&changed.slots());
        let saved = self.env.clone();
        match kind {
            HirListHofKind::Fold {
                acc_slot,
                item_slot,
                body,
                ..
            } => {
                self.env.insert(*acc_slot, top());
                self.env.insert(*item_slot, item(value));
                let _ = self.eval(body, false);
            }
            HirListHofKind::Map { item_slot, body }
            | HirListHofKind::Filter { item_slot, body }
            | HirListHofKind::Any { item_slot, body }
            | HirListHofKind::All { item_slot, body }
            | HirListHofKind::Find { item_slot, body }
            | HirListHofKind::FlatMap { item_slot, body }
            | HirListHofKind::SortByKey { item_slot, body }
            | HirListHofKind::GroupBy { item_slot, body } => {
                self.env.insert(*item_slot, item(value));
                let mapped = self.eval(body, false);
                result = match kind {
                    HirListHofKind::Map { .. } => items(Some(mapped)),
                    HirListHofKind::Find { .. } => nested::optional(item(value)),
                    HirListHofKind::Filter { .. } | HirListHofKind::SortByKey { .. } => {
                        of(value.shape.clone())
                    }
                    HirListHofKind::FlatMap { .. } => of(mapped.shape),
                    HirListHofKind::GroupBy { .. } => {
                        if matches!(value.shape, Shape::Items(None)) {
                            nested::map_entries(None)
                        } else {
                            nested::map_entries(Some((mapped, items(Some(item(value))))))
                        }
                    }
                    _ => top(),
                };
            }
        }
        self.env = saved;
        self.dead = false;
        result
    }

    /// The `Some` payload of a `Type.of(x)` result satisfies the refinement.
    fn tag_of_site(&self, span: Span, v: &mut AVal) {
        if let Some(refine) = self.contracts.and_then(|c| c.of_sites.get(&span)).copied() {
            tag_of_payload(v, refine);
        }
    }

    fn field_ctx(&self, record: TypeId, field: u32) -> Ctx {
        let (record_name, field_name) = match self.g.table.get(record) {
            Some(TypeDef::Record { name, fields }) => (
                name.clone(),
                usize::try_from(field)
                    .ok()
                    .and_then(|i| fields.get(i))
                    .map_or_else(String::new, |f| f.name.clone()),
            ),
            _ => (String::new(), String::new()),
        };
        Ctx::Field {
            record: record_name,
            field: field_name,
        }
    }

    fn record_init(
        &mut self,
        type_id: TypeId,
        fields: &[HirExpr],
        defaulted: &[u32],
        span: Span,
    ) -> AVal {
        let mut vals: Vec<AVal> = fields.iter().map(|f| self.eval(f, false)).collect();
        let is_default = |i: usize| u32::try_from(i).is_ok_and(|i| defaulted.contains(&i));
        let explicit_end = fields
            .iter()
            .enumerate()
            .filter(|(i, f)| !is_default(*i) && f.span.source == span.source)
            .map(|(_, f)| f.span.end)
            .filter(|end| *end <= span.end)
            .max();
        let site = Site {
            span,
            insert_at: explicit_end.unwrap_or_else(|| span.end.saturating_sub(1)),
            has_explicit: explicit_end.is_some(),
        };
        if let Some(checks) = self.g.field_shapes.get(&type_id) {
            for (&i, shape) in checks {
                if let (Some(v), Some(f), Ok(idx)) = (vals.get(i), fields.get(i), u32::try_from(i))
                {
                    self.check_nested(shape, v, f.span, &self.field_ctx(type_id, idx));
                }
            }
        }
        if let Some(refines) = self.g.field_refines.get(&type_id).cloned() {
            for (i, refine) in refines.iter().enumerate() {
                let (Some(refine), Some(v), Some(f), Ok(idx)) =
                    (refine, vals.get(i), fields.get(i), u32::try_from(i))
                else {
                    continue;
                };
                let at = if is_default(i) { span } else { f.span };
                let ctx = self.field_ctx(type_id, idx);
                let v = v.clone();
                self.check_refine(*refine, &v, at, &ctx);
            }
        }
        for (i, v) in vals.iter_mut().enumerate() {
            if let Ok(field) = u32::try_from(i)
                && defaulted.contains(&field)
            {
                v.defaulted = Some(DefaultMark {
                    record: type_id,
                    field,
                    site: site.clone(),
                });
            }
        }
        of(Shape::Record {
            fields: PVec::from_vec(vals),
            site: Some(site),
        })
    }

    fn callee_param_name(&self, func_idx: u32, i: usize) -> String {
        if let Some(entry) = usize::try_from(func_idx)
            .ok()
            .and_then(|f| self.g.fns.get(f))
        {
            let receiver = entry.source.self_param().is_some();
            let idx = if receiver { i.checked_sub(1) } else { Some(i) };
            return idx.map_or_else(
                || String::from("self"),
                |k| {
                    entry
                        .source
                        .params()
                        .get(k)
                        .map_or_else(|| format!("#{i}"), |p| p.name.clone())
                },
            );
        }
        self.meta
            .param_names
            .get(&func_idx)
            .and_then(|names| names.get(i))
            .cloned()
            .unwrap_or_else(|| format!("#{i}"))
    }

    fn call_fn(&mut self, func_idx: u32, args: &[HirExpr], span: Span) -> AVal {
        let vals: Vec<AVal> = args.iter().map(|a| self.eval(a, false)).collect();
        let funcs = self.funcs;
        let callee = usize::try_from(func_idx)
            .ok()
            .and_then(|i| funcs.get(i))
            .and_then(Option::as_ref);
        let Some(callee) = callee else {
            return top();
        };
        let Some(contracts) = callee.contracts.as_deref() else {
            return top();
        };
        if self.checking && !self.dead {
            for (&i, shape) in &contracts.nested_params {
                if let (Some(v), Some(arg)) = (vals.get(i), args.get(i)) {
                    let ctx = Ctx::Arg {
                        callee: callee.name.clone(),
                        param: self.callee_param_name(func_idx, i),
                        is_extern: false,
                    };
                    self.check_nested(shape, v, arg.span, &ctx);
                }
            }
            for (i, refine) in contracts.param_refines.iter().enumerate() {
                let (Some(refine), Some(v), Some(arg)) = (refine, vals.get(i), args.get(i)) else {
                    continue;
                };
                let ctx = Ctx::Arg {
                    callee: callee.name.clone(),
                    param: self.callee_param_name(func_idx, i),
                    is_extern: false,
                };
                let v = v.clone();
                self.check_refine(*refine, &v, arg.span, &ctx);
            }
            let binds: Vec<(u32, AVal)> = vals
                .iter()
                .enumerate()
                .filter_map(|(i, v)| u32::try_from(i).ok().map(|s| (s, v.clone())))
                .collect();
            for clause in &contracts.requires {
                let (t, _) =
                    self.with_facts(Some(contracts), |p| p.eval_pred(&clause.cond, &binds, true));
                if t == Tri::False {
                    self.report_requires(&callee.name, clause, span);
                }
            }
        }
        let mut result = self.element_facts(&contracts.nested_return);
        if let Some(refine) = contracts.ret_refine {
            self.assume_refined(&mut result, refine);
        }
        result
    }

    fn call_extern(&mut self, extern_idx: u32, args: &[HirExpr], span: Span) -> AVal {
        let vals: Vec<AVal> = args.iter().map(|a| self.eval(a, false)).collect();
        let i = usize::try_from(extern_idx).unwrap_or(usize::MAX);
        let name = self
            .g
            .externs
            .get(i)
            .map_or_else(String::new, |e| e.qualified_name.clone());
        let refine = self.g.extern_refines.get(i).cloned().unwrap_or_default();
        if self.checking && !self.dead {
            for (&k, shape) in &refine.nested_shapes {
                if let (Some(v), Some(arg)) = (vals.get(k), args.get(k)) {
                    let param = self
                        .g
                        .extern_decls
                        .get(i)
                        .and_then(|d| d.params.get(k))
                        .map_or_else(|| format!("#{k}"), |p| p.name.clone());
                    let ctx = Ctx::Arg {
                        callee: name.clone(),
                        param,
                        is_extern: true,
                    };
                    self.check_nested(shape, v, arg.span, &ctx);
                }
            }
            for (k, r) in refine.params.iter().enumerate() {
                let (Some(r), Some(v), Some(arg)) = (r, vals.get(k), args.get(k)) else {
                    continue;
                };
                let param = self
                    .g
                    .extern_decls
                    .get(i)
                    .and_then(|d| d.params.get(k))
                    .map_or_else(|| format!("#{k}"), |p| p.name.clone());
                let ctx = Ctx::Arg {
                    callee: name.clone(),
                    param,
                    is_extern: true,
                };
                let v = v.clone();
                self.check_refine(*r, &v, arg.span, &ctx);
            }
            let table = self.table;
            if let Some(contracts) = table.externs.get(&extern_idx).filter(|c| c.ok) {
                let binds: Vec<(u32, AVal)> = vals
                    .iter()
                    .enumerate()
                    .filter_map(|(s, v)| u32::try_from(s).ok().map(|s| (s, v.clone())))
                    .collect();
                let facts = contracts.facts.as_deref();
                for clause in &contracts.requires {
                    let (t, _) =
                        self.with_facts(facts, |p| p.eval_pred(&clause.cond, &binds, true));
                    if t == Tri::False {
                        self.report_requires(&name, clause, span);
                    }
                }
            }
        }
        let mut result = self.element_facts(&refine.returned);
        if let Some(r) = refine.ret {
            self.assume_refined(&mut result, r);
        }
        result
    }

    fn builtin(&mut self, id: BuiltinId, args: &[HirExpr]) -> AVal {
        let vals: Vec<AVal> = args.iter().map(|a| self.eval(a, false)).collect();
        let facts = |i: usize| match vals.get(i).map(|v| &v.shape) {
            Some(Shape::Str(f)) => Some(f.clone()),
            _ => None,
        };
        match id {
            // Preserve element facts, never whole-container tags: sorting a
            // value can invalidate a predicate on the order of its items.
            BuiltinId::ListUnique
            | BuiltinId::ListSort
            | BuiltinId::ListReverse
            | BuiltinId::ListSlice => vals.first().map_or_else(top, |v| of(v.shape.clone())),
            BuiltinId::MapKeys => vals.first().map_or_else(top, |v| match &v.shape {
                Shape::Map(None) => items(None),
                Shape::Map(Some(kv)) => items(Some(kv.0.clone())),
                _ => top(),
            }),
            BuiltinId::MapValues => vals.first().map_or_else(top, |v| match &v.shape {
                Shape::Map(None) => items(None),
                Shape::Map(Some(kv)) => items(Some(kv.1.clone())),
                _ => top(),
            }),
            BuiltinId::ListConcat | BuiltinId::MapMerge => match vals.as_slice() {
                [a, b] => of(join(a, b).shape),
                _ => top(),
            },
            BuiltinId::ListFirst | BuiltinId::ListLast | BuiltinId::ListGetOpt => {
                nested::optional(vals.first().map_or_else(top, item))
            }
            BuiltinId::MapGetOpt => {
                nested::optional(vals.first().map_or_else(top, nested::map_val))
            }
            BuiltinId::OptionUnwrapOr | BuiltinId::ResultUnwrapOr => {
                nested::unwrap_or(&vals, u8::from(id == BuiltinId::OptionUnwrapOr))
            }
            BuiltinId::StringIsEmpty => {
                let Some(f) = facts(0) else {
                    return top();
                };
                if f.min_len > 0 {
                    boolean(false)
                } else if f.max_len == Some(0) {
                    boolean(true)
                } else {
                    top()
                }
            }
            BuiltinId::StringByteLen => byte_len(facts(0).as_ref()),
            BuiltinId::StringCharLen => char_len(facts(0).as_ref()),
            BuiltinId::StringStartsWith => {
                let (Some(recv), Some(StrFacts { exact: Some(p), .. })) = (facts(0), facts(1))
                else {
                    return top();
                };
                if let Some(s) = &recv.exact {
                    return boolean(s.starts_with(&*p));
                }
                if recv.prefix.starts_with(&*p) {
                    boolean(true)
                } else if !p.starts_with(&*recv.prefix) {
                    boolean(false)
                } else {
                    top()
                }
            }
            BuiltinId::StringEndsWith | BuiltinId::StringContains => match (facts(0), facts(1)) {
                (Some(StrFacts { exact: Some(s), .. }), Some(StrFacts { exact: Some(p), .. })) => {
                    boolean(if id == BuiltinId::StringEndsWith {
                        s.ends_with(&*p)
                    } else {
                        s.contains(&*p)
                    })
                }
                _ => top(),
            },
            _ => top(),
        }
    }

    fn try_value(&mut self, inner: &HirExpr, fail: u8, success: u8, span: Span) -> AVal {
        let v = self.eval(inner, false);
        let (fail_possible, payload) = match &v.shape {
            Shape::Variant(map) => (
                map.contains(fail),
                map.get(success)
                    .map(|p| p.and_then(|p| p.first().cloned()).unwrap_or_else(top)),
            ),
            _ => (true, Some(top())),
        };
        if fail_possible {
            let failure = match &v.shape {
                Shape::Variant(map) => of(Shape::Variant(map.only(fail))),
                // Only the failure variant propagates. An unknown Err payload
                // still has to meet any obligation on the error branch.
                _ => of(Shape::Variant(Variants::one(
                    fail,
                    (fail == 0).then(Vec::new),
                ))),
            };
            self.ret_obligations(&failure, span);
        }
        payload.unwrap_or_else(|| {
            self.dead = true;
            top()
        })
    }

    /// Nodes one fact operation of this walk may visit.
    const fn fact_cap(&self) -> u32 {
        if self.blind {
            BLIND_FACT_WORK
        } else {
            FACT_WORK
        }
    }

    /// Count the nodes `work` visited as steps.
    const fn charge(&mut self, work: &Work) {
        self.steps = self.steps.saturating_add(work.used.get());
    }

    fn join_vals(&mut self, a: &AVal, b: &AVal) -> AVal {
        let work = Work::with_cap(self.fact_cap());
        let out = join_in(a, b, &work);
        self.charge(&work);
        out
    }

    /// Join two states, each slot with its own [`FACT_WORK`], counting the work as steps.
    fn join_envs(&mut self, a: &Env<AVal>, b: &Env<AVal>) -> Env<AVal> {
        let cap = self.fact_cap();
        let used = core::cell::Cell::new(0_u32);
        let out = Env::join(a, b, &|x, y| {
            let work = Work::with_cap(cap);
            let v = join_in(x, y, &work);
            used.set(used.get().saturating_add(work.used.get()));
            v
        });
        self.steps = self.steps.saturating_add(used.get());
        out
    }

    fn merge(&mut self, outs: Vec<(Env<AVal>, bool, AVal)>, before: Env<AVal>) -> AVal {
        let mut acc: Option<(Env<AVal>, AVal)> = None;
        for (env, dead, v) in outs {
            if dead {
                continue;
            }
            acc = Some(match acc {
                None => (env, v),
                Some((e, x)) => (self.join_envs(&e, &env), self.join_vals(&x, &v)),
            });
        }
        let Some((env, v)) = acc else {
            self.env = before;
            self.dead = true;
            return top();
        };
        self.env = env;
        self.dead = false;
        v
    }

    fn if_expr(
        &mut self,
        cond: &HirExpr,
        then_block: &HirBlock,
        else_expr: Option<&HirExpr>,
        ret: bool,
        span: Span,
    ) -> AVal {
        let c = self.eval(cond, false);
        if self.dead {
            return top();
        }
        let t = tri(&c);
        let before = self.env.clone();
        let mut outs = Vec::with_capacity(2);
        if t != Tri::False {
            self.assume(cond, true);
            let v = if self.dead {
                top()
            } else {
                self.block(then_block, ret)
            };
            outs.push((
                core::mem::replace(&mut self.env, before.clone()),
                self.dead,
                v,
            ));
            self.dead = false;
        }
        if t != Tri::True {
            self.assume(cond, false);
            let v = if self.dead {
                top()
            } else {
                self.else_branch(else_expr, ret, span)
            };
            outs.push((
                core::mem::replace(&mut self.env, before.clone()),
                self.dead,
                v,
            ));
            self.dead = false;
        }
        self.merge(outs, before)
    }

    /// The value of an `if`'s `else` branch; a missing one is `()`.
    fn else_branch(&mut self, else_expr: Option<&HirExpr>, ret: bool, span: Span) -> AVal {
        if let Some(e) = else_expr {
            return self.eval(e, ret);
        }
        if ret {
            self.ret_obligations(&top(), span);
        }
        top()
    }

    fn match_expr(&mut self, scrutinee: &HirExpr, arms: &[HirMatchArm], ret: bool) -> AVal {
        let s = self.eval(scrutinee, false);
        if self.dead {
            return top();
        }
        let before = self.env.clone();
        // State in which the next arm is tried: the state before the match, joined with the
        // state after every earlier guard that ran and may have failed (a guard's side
        // effects are visible to the arms after it).
        let mut fall = before.clone();
        let mut outs = Vec::with_capacity(arms.len());
        // `emit_match` reads a local scrutinee slot directly on every arm, so a failed
        // guard's change to it is seen by the later patterns, which narrow the local.
        // Any other scrutinee is evaluated once into a temporary that every pattern
        // tests: its place (a field) still holds that value, so a pattern narrows the
        // place too, but only until a guard may have written that place, a place inside
        // it, or one containing it.
        let local = matches!(scrutinee.kind, HirExprKind::Local(_));
        let scrutinee_place = place(scrutinee).map(|(slot, path)| {
            let fields: Vec<u32> = path.iter().map(|&(_, field)| field).collect();
            (slot, fields)
        });
        let mut place_changed = false;
        for arm in arms {
            self.env = fall.clone();
            self.dead = false;
            let arm_scrut = if let HirExprKind::Local(slot) = scrutinee.kind {
                self.env.get(slot).cloned().unwrap_or_else(top)
            } else {
                s.clone()
            };
            if !self.bind_pattern(&arm.pattern, &arm_scrut) {
                continue;
            }
            if local || !place_changed {
                self.narrow_by_pattern(scrutinee, &arm.pattern);
            }
            if let Some(guard) = &arm.guard {
                let g = self.eval(guard, false);
                let effects = self.writes(guard);
                place_changed |= scrutinee_place
                    .as_ref()
                    .is_some_and(|(slot, path)| effects.overlaps(*slot, path));
                if !effects.is_empty() && !self.dead && tri(&g) != Tri::True {
                    fall = self.join_envs(&fall, &self.env.clone());
                }
                if tri(&g) == Tri::False || self.dead {
                    continue;
                }
                self.assume(guard, true);
            }
            if self.dead {
                continue;
            }
            let v = self.eval(&arm.body, ret);
            outs.push((core::mem::take(&mut self.env), self.dead, v));
        }
        self.dead = false;
        self.merge(outs, before)
    }

    // A pattern and a field access read the same checked value. Preserve
    // declared facts even if the record arrived as an opaque parameter.
    fn field_value(&mut self, record: &AVal, id: TypeId, idx: u32) -> AVal {
        let Ok(i) = usize::try_from(idx) else {
            return top();
        };
        if let Some(shape) = self.g.field_shapes.get(&id).and_then(|c| c.get(&i)) {
            return self.element_facts(shape);
        }
        let mut v = match &record.shape {
            Shape::Record { fields, .. } => fields.get(i).cloned().unwrap_or_else(top),
            _ => top(),
        };
        if let Some(Some(refine)) = self.g.field_refines.get(&id).and_then(|r| r.get(i)) {
            add_tag(&mut v, *refine);
        }
        v
    }

    /// Bind `pattern`'s variables from `v`; `false` when the pattern cannot match.
    fn bind_pattern(&mut self, pattern: &HirPattern, v: &AVal) -> bool {
        match &pattern.kind {
            HirPatternKind::Wildcard => true,
            HirPatternKind::Binding(slot) => {
                self.env.insert(*slot, v.clone());
                true
            }
            HirPatternKind::Bool(b) => !matches!(v.shape, Shape::Bool(x) if x != *b),
            HirPatternKind::Int(n) => match v.shape {
                Shape::Int(lo, hi) => lo <= *n && *n <= hi,
                _ => true,
            },
            HirPatternKind::IntRange {
                start,
                end,
                inclusive,
            } => match v.shape {
                Shape::Int(lo, hi) => {
                    let last = if *inclusive {
                        Some(*end)
                    } else {
                        end.checked_sub(1)
                    };
                    last.is_some_and(|last| *start <= hi && lo <= last && *start <= last)
                }
                _ => true,
            },
            HirPatternKind::String(s) => match &v.shape {
                Shape::Str(StrFacts { exact: Some(x), .. }) => **x == **s,
                _ => true,
            },
            HirPatternKind::Variant {
                type_id,
                variant_idx,
                args,
            } => {
                let payload = match &v.shape {
                    Shape::Variant(map) => match map.get(*variant_idx) {
                        None => return false,
                        Some(p) => p.map(<[AVal]>::to_vec).unwrap_or_default(),
                    },
                    _ => Vec::new(),
                };
                let mut ok = true;
                for (i, arg) in args.iter().enumerate() {
                    let pv = self
                        .g
                        .payload_shapes
                        .get(type_id)
                        .and_then(|m| m.get(&(*variant_idx, i)))
                        .map_or_else(
                            || payload.get(i).cloned().unwrap_or_else(top),
                            |shape| self.element_facts(shape),
                        );
                    ok &= self.bind_pattern(arg, &pv);
                }
                ok
            }
            HirPatternKind::Record { type_id, fields } => {
                let mut ok = true;
                for (idx, p) in fields {
                    let fv = self.field_value(v, *type_id, *idx);
                    ok &= self.bind_pattern(p, &fv);
                }
                ok
            }
            HirPatternKind::Or(alts) => {
                let mut any = false;
                for alt in alts {
                    any |= self.bind_pattern(alt, v);
                }
                any
            }
        }
    }

    fn narrow_by_pattern(&mut self, scrutinee: &HirExpr, pattern: &HirPattern) {
        if place(scrutinee).is_none() {
            return;
        }
        let ty = scrutinee.ty.clone();
        let count = self.variant_count(&ty);
        match &pattern.kind {
            HirPatternKind::Variant { variant_idx, .. } => {
                let idx = *variant_idx;
                self.update_place(scrutinee, &mut |v| {
                    let map = match &v.shape {
                        Shape::Variant(map) if map.len() == 1 && map.contains(idx) => {
                            return;
                        }
                        Shape::Variant(map) => map.only(idx),
                        _ if count.is_some() => Variants::one(idx, None),
                        _ => return,
                    };
                    v.shape = Shape::Variant(map);
                });
            }
            HirPatternKind::Int(n) => {
                let n = *n;
                self.narrow_int_place(scrutinee, n, n);
            }
            HirPatternKind::IntRange {
                start,
                end,
                inclusive,
            } => {
                let last = if *inclusive {
                    Some(*end)
                } else {
                    end.checked_sub(1)
                };
                if let Some(last) = last {
                    self.narrow_int_place(scrutinee, *start, last);
                }
            }
            _ => {}
        }
    }

    fn variant_count(&self, ty: &TypeRef) -> Option<u8> {
        match ty {
            TypeRef::Option(_) | TypeRef::Result(..) => Some(2),
            TypeRef::Enum(id) => match self.g.table.get(*id) {
                Some(TypeDef::Enum { variants, .. }) => u8::try_from(variants.len()).ok(),
                _ => None,
            },
            _ => None,
        }
    }

    fn record_len(&self, id: TypeId) -> Option<usize> {
        match self.g.table.get(id) {
            Some(TypeDef::Record { fields, .. }) => Some(fields.len()),
            _ => None,
        }
    }

    /// The shared all-unknown field vector of record type `id`.
    fn blank_record(&mut self, id: TypeId) -> Option<PVec<AVal>> {
        let len = self.record_len(id)?;
        Some(
            self.blank_fields
                .entry(len)
                .or_insert_with(|| PVec::from_vec(alloc::vec![top(); len]))
                .clone(),
        )
    }

    // ----- operators --------------------------------------------------------------------

    fn binary(&mut self, op: BinOp, left: &HirExpr, right: &HirExpr) -> AVal {
        if matches!(op, BinOp::And | BinOp::Or)
            && let Some(operands) = chain_operands(op, left, right)
            && self.writes(left).is_empty()
            && self.writes(right).is_empty()
        {
            return self.logic_chain(op, &operands);
        }
        match op {
            BinOp::And | BinOp::Or => {
                let l = self.eval(left, false);
                let lt = tri(&l);
                let short = if op == BinOp::And {
                    Tri::False
                } else {
                    Tri::True
                };
                if lt == short || self.dead {
                    return from_tri(short);
                }
                let saved_env = self.env.clone();
                let saved_dead = self.dead;
                self.assume(left, op == BinOp::And);
                if op == BinOp::And {
                    self.tag_checked_self(right);
                }
                let rt = if self.dead {
                    // The right side never runs: the left side alone decides.
                    short
                } else {
                    let r = self.eval(right, false);
                    tri(&r)
                };
                self.env = saved_env;
                self.dead = saved_dead;
                let changed = self.writes(right);
                self.havoc(&changed.slots());
                let result = match (op, lt, rt) {
                    (BinOp::And, Tri::True, x) | (BinOp::Or, Tri::False, x) => x,
                    (BinOp::And, _, Tri::False) => Tri::False,
                    (BinOp::Or, _, Tri::True) => Tri::True,
                    _ => Tri::Unknown,
                };
                from_tri(result)
            }
            _ => {
                let l = self.eval(left, false);
                let r = self.eval(right, false);
                self.binary_values(op, &l, &r, left, right)
            }
        }
    }

    /// `a op b op c ...` (`&&` or `||`, left to right), assigning nothing: each operand
    /// is evaluated once and assumed once for the operands after it, so a long chain costs
    /// time linear in its length. Nesting it (`(a op b) op c`) assumed the whole left side
    /// again at every level, which was quadratic.
    fn logic_chain(&mut self, op: BinOp, operands: &[&HirExpr]) -> AVal {
        let and = op == BinOp::And;
        let short = if and { Tri::False } else { Tri::True };
        let Some((first, rest)) = operands.split_first() else {
            return top();
        };
        let mut acc = tri(&self.eval(first, false));
        if acc == short || self.dead {
            return from_tri(short);
        }
        let saved_env = self.env.clone();
        let saved_dead = self.dead;
        let mut prev = *first;
        for operand in rest {
            // The previous operands held (`&&`) or failed (`||`) for this one to run.
            self.assume(prev, and);
            let narrowed = self.env.clone();
            if and {
                self.tag_checked_self(operand);
            }
            let rt = if self.dead {
                short
            } else {
                tri(&self.eval(operand, false))
            };
            self.env = narrowed;
            acc = match (op, acc, rt) {
                (BinOp::And, Tri::True, x) | (BinOp::Or, Tri::False, x) => x,
                (BinOp::And, _, Tri::False) => Tri::False,
                (BinOp::Or, _, Tri::True) => Tri::True,
                _ => Tri::Unknown,
            };
            if acc == short {
                break;
            }
            prev = operand;
        }
        self.env = saved_env;
        self.dead = saved_dead;
        from_tri(acc)
    }

    /// When `right` is an inlined check of an alias's predicate that runs only once the
    /// checks of the alias's whole inner chain held (see [`HirContracts::chain_checks`]),
    /// give its `self` the innermost of those aliases, as the predicate's own walk does.
    fn tag_checked_self(&mut self, right: &HirExpr) {
        let (Some(&alias), Some(contracts)) = (self.pred_spans.get(&right.span), self.contracts)
        else {
            return;
        };
        let key = (
            core::ptr::from_ref(right).addr(),
            core::ptr::from_ref(contracts).addr(),
        );
        let selves = Rc::clone(self.checked_selves.entry(key).or_insert_with(|| {
            let mut selves = BTreeMap::new();
            visit_expr(right, &mut |e| {
                if let HirExprKind::Local(slot) = e.kind
                    && let Some(&inner) = contracts
                        .chain_checks
                        .get(&slot)
                        .and_then(|checks| checks.get(&alias))
                {
                    selves.insert(slot, inner);
                }
            });
            Rc::new(selves)
        }));
        for (&slot, &inner) in selves.iter() {
            if let Some(v) = self.env.get(slot) {
                let mut v = v.clone();
                add_tag(&mut v, inner);
                self.env.insert(slot, v);
            }
        }
    }

    fn binary_values(
        &mut self,
        op: BinOp,
        l: &AVal,
        r: &AVal,
        left: &HirExpr,
        right: &HirExpr,
    ) -> AVal {
        match (op, &l.shape, &r.shape) {
            (
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem,
                Shape::Int(l_lo, l_hi),
                Shape::Int(r_lo, r_hi),
            ) => int_arith(op, (*l_lo, *l_hi), (*r_lo, *r_hi)),
            (
                BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq,
                Shape::Int(l_lo, l_hi),
                Shape::Int(r_lo, r_hi),
            ) => from_tri(compare(op, (*l_lo, *l_hi), (*r_lo, *r_hi))),
            (BinOp::Eq | BinOp::NotEq, _, _) => {
                let work = Work::with_cap(self.fact_cap());
                let eq = equal_in(l, r, &work);
                self.charge(&work);
                let result = if op == BinOp::Eq { eq } else { not(eq) };
                if result == Tri::False {
                    self.note_blame(l, r, &left.ty, &right.ty, op == BinOp::Eq);
                }
                from_tri(result)
            }
            _ => {
                if matches!(op, BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq)
                    && let (Shape::Str(ls), Shape::Str(rs)) = (&l.shape, &r.shape)
                    && let (Some(lx), Some(rx)) = (&ls.exact, &rs.exact)
                {
                    let ord = lx.cmp(rx);
                    let holds = match op {
                        BinOp::Lt => ord.is_lt(),
                        BinOp::LtEq => ord.is_le(),
                        BinOp::Gt => ord.is_gt(),
                        _ => ord.is_ge(),
                    };
                    return boolean(holds);
                }
                top()
            }
        }
    }

    /// Remember that a comparison involving an omitted field's default came out `false`.
    fn note_blame(&mut self, l: &AVal, r: &AVal, lty: &TypeRef, rty: &TypeRef, wanted_equal: bool) {
        if self.checking || self.blame.is_some() {
            return;
        }
        let (marked, other, mty, oty) = match (&l.defaulted, &r.defaulted) {
            (Some(_), _) => (l, r, lty, rty),
            (None, Some(_)) => (r, l, rty, lty),
            _ => return,
        };
        let Some(mark) = marked.defaulted.clone() else {
            return;
        };
        let Some(actual) = self.render(marked, mty, false) else {
            return;
        };
        let required = if wanted_equal {
            self.render(other, oty, true)
        } else {
            None
        };
        self.blame = Some(Blame {
            mark,
            actual,
            required,
        });
    }

    /// Source spelling of a constant value (`full` qualifies enum variants).
    fn render(&self, v: &AVal, ty: &TypeRef, full: bool) -> Option<String> {
        match &v.shape {
            Shape::Int(lo, hi) if lo == hi => Some(lo.to_string()),
            Shape::Bool(b) => Some(b.to_string()),
            Shape::Str(StrFacts { exact: Some(s), .. }) => Some(quote(s)),
            Shape::Variant(map) => {
                let (idx, payload) = map.single()?;
                if !payload.is_some_and(<[AVal]>::is_empty) {
                    return None;
                }
                match ty {
                    TypeRef::Option(_) if idx == 0 => Some(String::from("None")),
                    TypeRef::Enum(id) => match self.g.table.get(*id) {
                        Some(TypeDef::Enum { name, variants }) => {
                            let variant = variants.get(usize::from(idx))?;
                            Some(if full {
                                format!("{name}::{}", variant.name)
                            } else {
                                variant.name.clone()
                            })
                        }
                        _ => None,
                    },
                    _ => None,
                }
            }
            _ => None,
        }
    }

    // ----- narrowing --------------------------------------------------------------------

    /// Narrow the environment by `cond` evaluating to `truth`.
    fn assume(&mut self, cond: &HirExpr, truth: bool) {
        if self.dead {
            return;
        }
        if !self.writes(cond).is_empty() {
            return;
        }
        self.assume_pure(cond, truth);
    }

    /// [`Self::assume`] for a condition without side effects. Each leaf condition is
    /// evaluated once: `&&` / `||` / `!` are split structurally instead of re-evaluating the
    /// whole condition at every level, which made long chains exponential.
    ///
    /// Past the step budget (`blind`), only leaves that need no evaluation beyond reading
    /// locals, fields and literals narrow (see [`cheap_leaf`]), as a pattern does: the
    /// rest of the walk then evaluates each node a bounded number of times.
    fn assume_pure(&mut self, cond: &HirExpr, truth: bool) {
        if self.dead || self.over_budget() {
            return;
        }
        match &cond.kind {
            HirExprKind::Unary {
                op: UnaryOp::Not,
                expr,
            } => return self.assume_pure(expr, !truth),
            HirExprKind::Binary {
                op: BinOp::And,
                left,
                right,
            } if truth => {
                self.assume_pure(left, true);
                self.assume_pure(right, true);
                return;
            }
            HirExprKind::Binary {
                op: BinOp::Or,
                left,
                right,
            } if !truth => {
                self.assume_pure(left, false);
                self.assume_pure(right, false);
                return;
            }
            // `a && b` false or `a || b` true: no single fact follows without a case split.
            HirExprKind::Binary {
                op: BinOp::And | BinOp::Or,
                ..
            } => return,
            HirExprKind::Block(block) if block.stmts.is_empty() => {
                if let Some(tail) = &block.tail {
                    self.assume_pure(tail, truth);
                }
                return;
            }
            _ => {}
        }
        if self.blind && !cheap_leaf(cond) {
            return;
        }
        let known = tri(&self.peek(cond));
        if (known == Tri::True && !truth) || (known == Tri::False && truth) {
            self.dead = true;
            return;
        }
        match &cond.kind {
            HirExprKind::Binary { op, left, right } => match op {
                BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq => {
                    let op = if truth { *op } else { negate(*op) };
                    self.assume_cmp(op, left, right);
                }
                _ => {}
            },
            HirExprKind::Local(_) | HirExprKind::FieldGet { .. } if cond.ty == TypeRef::Bool => {
                self.update_place(cond, &mut |v| v.shape = Shape::Bool(truth));
            }
            HirExprKind::CallBuiltin { builtin, args } => {
                self.assume_builtin(*builtin, args, truth);
            }
            _ => {}
        }
    }

    /// Narrow string facts by a `Bool` builtin call (`s.is_empty()`, `s.starts_with(p)`).
    fn assume_builtin(&mut self, builtin: BuiltinId, args: &[HirExpr], truth: bool) {
        match (builtin, args) {
            (BuiltinId::StringIsEmpty, [recv]) => {
                self.update_place(recv, &mut |v| {
                    let f = match &v.shape {
                        Shape::Str(f) => f.clone(),
                        Shape::Top => StrFacts::default(),
                        _ => return,
                    };
                    let narrowed = if truth {
                        StrFacts {
                            exact: Some(Rc::from("")),
                            min_len: 0,
                            max_len: Some(0),
                            prefix: Rc::from(""),
                        }
                    } else {
                        StrFacts {
                            min_len: f.min_len.max(1),
                            ..f
                        }
                    };
                    v.shape = Shape::Str(narrowed);
                });
            }
            (BuiltinId::StringStartsWith, [recv, prefix]) if truth => {
                let p = self.peek(prefix);
                let Shape::Str(StrFacts { exact: Some(p), .. }) = p.shape else {
                    return;
                };
                self.update_place(recv, &mut |v| {
                    let mut f = match &v.shape {
                        Shape::Str(f) => f.clone(),
                        Shape::Top => StrFacts::default(),
                        _ => return,
                    };
                    if p.starts_with(&*f.prefix) {
                        f.prefix.clone_from(&p);
                    }
                    let len = u64::try_from(p.len()).unwrap_or(u64::MAX);
                    f.min_len = f.min_len.max(len);
                    v.shape = Shape::Str(f);
                });
            }
            _ => {}
        }
    }

    fn assume_cmp(&mut self, op: BinOp, left: &HirExpr, right: &HirExpr) {
        let l = self.peek(left);
        let r = self.peek(right);
        if let Shape::Int(lo, hi) = r.shape {
            self.narrow_int_cmp(left, op, lo, hi);
        }
        if let Shape::Int(lo, hi) = l.shape {
            self.narrow_int_cmp(right, flip(op), lo, hi);
        }
        match op {
            BinOp::Eq => {
                if is_constant(&r) {
                    self.set_place_shape(left, &r);
                } else if is_constant(&l) {
                    self.set_place_shape(right, &l);
                }
            }
            BinOp::NotEq => {
                for (place_expr, other) in [(left, &r), (right, &l)] {
                    let Shape::Variant(m) = &other.shape else {
                        continue;
                    };
                    let Some((idx, payload)) = m.single() else {
                        continue;
                    };
                    // Only a payload-free variant (`None`, `Visibility::Public`) is a single
                    // value whose inequality rules the variant out; `Some(_)` with an unknown
                    // payload is not.
                    if !payload.is_some_and(<[AVal]>::is_empty) {
                        continue;
                    }
                    let count = self.variant_count(&place_expr.ty);
                    self.update_place(place_expr, &mut |v| match &mut v.shape {
                        Shape::Variant(map) => map.remove(idx),
                        _ => {
                            if let Some(n) = count {
                                let mut map = Variants::any(n);
                                map.remove(idx);
                                v.shape = Shape::Variant(map);
                            }
                        }
                    });
                }
            }
            _ => {}
        }
    }

    fn set_place_shape(&mut self, target: &HirExpr, value: &AVal) {
        let shape = value.shape.clone();
        self.update_place(target, &mut |v| v.shape = shape.clone());
    }

    /// Narrow `target` (an `Int` place or a `String` place's `byte_len()`) by `target op k`
    /// for some `k` in `[lo, hi]`.
    fn narrow_int_cmp(&mut self, target: &HirExpr, op: BinOp, lo: i64, hi: i64) {
        if op == BinOp::NotEq {
            if lo == hi {
                self.exclude_int(target, lo);
            }
            return;
        }
        let Some((new_lo, new_hi)) = cmp_bounds(op, (lo, hi)) else {
            return;
        };
        if let HirExprKind::CallBuiltin {
            builtin: BuiltinId::StringByteLen,
            args,
        } = &target.kind
            && let [recv] = args.as_slice()
        {
            let mut empty = false;
            self.update_place(recv, &mut |v| {
                let mut f = match &v.shape {
                    Shape::Str(f) => f.clone(),
                    Shape::Top => StrFacts::default(),
                    _ => return,
                };
                if narrow_len(&mut f, (new_lo, new_hi)) {
                    empty = true;
                }
                v.shape = Shape::Str(f);
            });
            if empty {
                self.dead = true;
            }
            return;
        }
        self.narrow_int_place(target, new_lo, new_hi);
    }

    fn narrow_int_place(&mut self, target: &HirExpr, lo: i64, hi: i64) {
        if target.ty != TypeRef::Int {
            return;
        }
        let mut empty = false;
        self.update_place(target, &mut |v| {
            let (cur_lo, cur_hi) = match v.shape {
                Shape::Int(a, b) => (a, b),
                Shape::Top => (i64::MIN, i64::MAX),
                _ => return,
            };
            match int_meet((cur_lo, cur_hi), (lo, hi)) {
                Some((a, b)) => v.shape = Shape::Int(a, b),
                None => empty = true,
            }
        });
        if empty {
            self.dead = true;
        }
    }

    fn exclude_int(&mut self, target: &HirExpr, k: i64) {
        if target.ty != TypeRef::Int {
            return;
        }
        let mut empty = false;
        self.update_place(target, &mut |v| {
            let Shape::Int(lo, hi) = v.shape else {
                return;
            };
            match int_exclude((lo, hi), k) {
                Some((a, b)) => v.shape = Shape::Int(a, b),
                None => empty = true,
            }
        });
        if empty {
            self.dead = true;
        }
    }

    /// Apply `f` to the abstract value at place `target`, materializing record shapes along
    /// the path. Does nothing when `target` is not a place.
    fn update_place(&mut self, target: &HirExpr, f: &mut dyn FnMut(&mut AVal)) {
        let Some((slot, path)) = place(target) else {
            return;
        };
        let blanks: Vec<Option<PVec<AVal>>> =
            path.iter().map(|(id, _)| self.blank_record(*id)).collect();
        let mut root = self.env.get(slot).cloned().unwrap_or_else(top);
        update_path(&mut root, &path, &blanks, f);
        self.env.insert(slot, root);
    }
}

/// Apply `f` at field path `path` of `cur`, materializing missing record shapes from the
/// all-unknown field vectors `blanks`.
fn update_path(
    cur: &mut AVal,
    path: &[(TypeId, u32)],
    blanks: &[Option<PVec<AVal>>],
    f: &mut dyn FnMut(&mut AVal),
) {
    let Some(((_, idx), rest)) = path.split_first() else {
        f(cur);
        return;
    };
    if !matches!(cur.shape, Shape::Record { .. }) {
        let Some(blank) = blanks.first().cloned().flatten() else {
            return;
        };
        cur.shape = Shape::Record {
            fields: blank,
            site: None,
        };
    }
    let Shape::Record { fields, .. } = &mut cur.shape else {
        return;
    };
    let Ok(i) = usize::try_from(*idx) else {
        return;
    };
    let rest_blanks = blanks.get(1..).unwrap_or_default();
    let _ = fields.update(i, |next| update_path(next, rest, rest_blanks, f));
}

/// Every alias named in `shape`.
fn shape_aliases(shape: &RefinedShape, out: &mut BTreeSet<u32>) {
    match shape {
        RefinedShape::Empty => {}
        RefinedShape::Alias(alias) => {
            out.insert(*alias);
        }
        RefinedShape::List(child) | RefinedShape::Some(child) => shape_aliases(child, out),
        RefinedShape::Map(pair) | RefinedShape::Result(pair) => {
            shape_aliases(&pair.0, out);
            shape_aliases(&pair.1, out);
        }
    }
}

/// State of [`dependency_order`]: Tarjan's algorithm, without recursion.
#[derive(Default)]
struct Tarjan {
    index: BTreeMap<u32, usize>,
    low: BTreeMap<u32, usize>,
    stack: Vec<u32>,
    on_stack: BTreeSet<u32>,
    /// `(node, its edges not yet visited)`, innermost last.
    calls: Vec<(u32, Vec<u32>)>,
}

impl Tarjan {
    fn enter(&mut self, n: u32, edges: &BTreeSet<u32>) {
        let i = self.index.len();
        self.index.insert(n, i);
        self.low.insert(n, i);
        self.stack.push(n);
        self.on_stack.insert(n);
        self.calls.push((n, edges.iter().rev().copied().collect()));
    }

    fn lower(&mut self, n: u32, to: usize) {
        if let Some(l) = self.low.get_mut(&n) {
            *l = (*l).min(to);
        }
    }
}

/// The strongly connected components of `deps`, each after every component it depends on.
fn dependency_order(deps: &BTreeMap<u32, BTreeSet<u32>>) -> Vec<Vec<u32>> {
    let no_deps = BTreeSet::new();
    let edges = |n: u32| deps.get(&n).unwrap_or(&no_deps);
    let mut t = Tarjan::default();
    let mut out: Vec<Vec<u32>> = Vec::new();
    for &root in deps.keys() {
        if t.index.contains_key(&root) {
            continue;
        }
        t.enter(root, edges(root));
        while let Some((node, pending)) = t.calls.last_mut() {
            let node = *node;
            if let Some(next) = pending.pop() {
                match t.index.get(&next).copied() {
                    None => t.enter(next, edges(next)),
                    Some(i) if t.on_stack.contains(&next) => t.lower(node, i),
                    Some(_) => {}
                }
                continue;
            }
            t.calls.pop();
            let node_low = t.low.get(&node).copied().unwrap_or(usize::MAX);
            if let Some(&(parent, _)) = t.calls.last() {
                t.lower(parent, node_low);
            }
            if t.index.get(&node) == Some(&node_low) {
                let mut cycle = Vec::new();
                while let Some(m) = t.stack.pop() {
                    t.on_stack.remove(&m);
                    cycle.push(m);
                    if m == node {
                        break;
                    }
                }
                cycle.sort_unstable();
                out.push(cycle);
            }
        }
    }
    out
}

/// Whether `v` carries no facts at all.
const fn is_unknown(v: &AVal) -> bool {
    matches!(v.shape, Shape::Top) && v.tags.is_empty() && v.defaulted.is_none()
}

/// Whether `v` is one known scalar value.
fn constant(v: &AVal) -> bool {
    match &v.shape {
        Shape::Int(lo, hi) => lo == hi,
        Shape::Bool(_) => true,
        Shape::Str(facts) => facts.exact.is_some(),
        _ => false,
    }
}

/// Tag the `Some` payload of `Type.of` result `v` with `refine`.
fn tag_of_payload(v: &mut AVal, refine: u32) {
    if !matches!(v.shape, Shape::Variant(_)) {
        v.shape = Shape::Variant(Variants::from_pairs([
            (0, Some(Vec::new())),
            (1, Some(alloc::vec![top()])),
        ]));
    }
    if let Shape::Variant(map) = &mut v.shape
        && let Some(payload) = map
            .payload_mut(1, || alloc::vec![top()])
            .and_then(|p| p.get_mut(0))
    {
        add_tag(payload, refine);
    }
}

/// Set field path `path` of record value `v` to `value`; `false` when `v` is not a known
/// record along the path.
fn set_path(v: &mut AVal, path: &[u32], value: AVal) -> bool {
    let Some((first, rest)) = path.split_first() else {
        *v = value;
        return true;
    };
    let Shape::Record { fields, .. } = &mut v.shape else {
        return false;
    };
    let Ok(i) = usize::try_from(*first) else {
        return false;
    };
    fields
        .update(i, |field| {
            field.tags.clear();
            set_path(field, rest, value)
        })
        .unwrap_or(false)
}

/// The value at field path `path` of `v` (unknown past anything that is not a known record).
fn get_path(v: &AVal, path: &[u32]) -> AVal {
    let Some((first, rest)) = path.split_first() else {
        return v.clone();
    };
    match &v.shape {
        Shape::Record { fields, .. } => usize::try_from(*first)
            .ok()
            .and_then(|i| fields.get(i))
            .map_or_else(top, |f| get_path(f, rest)),
        _ => top(),
    }
}

/// The arithmetic operator of a compound assignment (`None` for plain `=`).
const fn compound_op(op: morrow_syntax::AssignOp) -> Option<BinOp> {
    match op {
        morrow_syntax::AssignOp::Assign => None,
        morrow_syntax::AssignOp::AddAssign => Some(BinOp::Add),
        morrow_syntax::AssignOp::SubAssign => Some(BinOp::Sub),
        morrow_syntax::AssignOp::MulAssign => Some(BinOp::Mul),
        morrow_syntax::AssignOp::DivAssign => Some(BinOp::Div),
        morrow_syntax::AssignOp::RemAssign => Some(BinOp::Rem),
    }
}

fn is_constant(v: &AVal) -> bool {
    match &v.shape {
        Shape::Bool(_) => true,
        Shape::Int(lo, hi) => lo == hi,
        Shape::Str(f) => f.exact.is_some(),
        Shape::Variant(m) => m
            .single()
            .is_some_and(|(_, p)| p.is_some_and(<[AVal]>::is_empty)),
        _ => false,
    }
}

const fn negate(op: BinOp) -> BinOp {
    match op {
        BinOp::Eq => BinOp::NotEq,
        BinOp::NotEq => BinOp::Eq,
        BinOp::Lt => BinOp::GtEq,
        BinOp::LtEq => BinOp::Gt,
        BinOp::Gt => BinOp::LtEq,
        BinOp::GtEq => BinOp::Lt,
        other => other,
    }
}

const fn flip(op: BinOp) -> BinOp {
    match op {
        BinOp::Lt => BinOp::Gt,
        BinOp::LtEq => BinOp::GtEq,
        BinOp::Gt => BinOp::Lt,
        BinOp::GtEq => BinOp::LtEq,
        other => other,
    }
}

/// Whether `a` and `b` are the same facts; `false` when that takes more than
/// [`FACT_WORK`] nodes to tell.
fn same(a: &AVal, b: &AVal) -> bool {
    same_in(a, b, &Work::default())
}

fn same_in(a: &AVal, b: &AVal, work: &Work) -> bool {
    if !work.spend() || a.tags != b.tags || a.defaulted != b.defaulted {
        return false;
    }
    match (&a.shape, &b.shape) {
        (Shape::Top, Shape::Top) => true,
        (Shape::Bool(x), Shape::Bool(y)) => x == y,
        (Shape::Int(l1, h1), Shape::Int(l2, h2)) => l1 == l2 && h1 == h2,
        (Shape::Str(x), Shape::Str(y)) => x == y,
        (
            Shape::Record {
                fields: f1,
                site: s1,
            },
            Shape::Record {
                fields: f2,
                site: s2,
            },
        ) => s1 == s2 && PVec::equal_by(f1, f2, &|x, y| same_in(x, y, work)),
        (Shape::Items(x), Shape::Items(y)) => match (x, y) {
            (Some(x), Some(y)) => Rc::ptr_eq(x, y) || same_in(x, y, work),
            (None, None) => true,
            _ => false,
        },
        (Shape::Map(x), Shape::Map(y)) => match (x, y) {
            (Some(x), Some(y)) => {
                Rc::ptr_eq(x, y) || (same_in(&x.0, &y.0, work) && same_in(&x.1, &y.1, work))
            }
            (None, None) => true,
            _ => false,
        },
        (Shape::Variant(x), Shape::Variant(y)) => Variants::same(x, y, &|p, q| same_in(p, q, work)),
        _ => false,
    }
}

/// Whether values with facts `l` and `r` are equal.
fn equal_in(l: &AVal, r: &AVal, work: &Work) -> Tri {
    if !work.spend() {
        return Tri::Unknown;
    }
    match (&l.shape, &r.shape) {
        (Shape::Int(l_lo, l_hi), Shape::Int(r_lo, r_hi)) => {
            if l_lo == l_hi && r_lo == r_hi && l_lo == r_lo {
                Tri::True
            } else if l_hi < r_lo || r_hi < l_lo {
                Tri::False
            } else {
                Tri::Unknown
            }
        }
        (Shape::Bool(x), Shape::Bool(y)) => {
            if x == y {
                Tri::True
            } else {
                Tri::False
            }
        }
        (Shape::Str(ls), Shape::Str(rs)) => match (&ls.exact, &rs.exact) {
            (Some(lx), Some(rx)) => {
                if lx == rx {
                    Tri::True
                } else {
                    Tri::False
                }
            }
            (Some(lx), None) if !lx.starts_with(&*rs.prefix) => Tri::False,
            (None, Some(rx)) if !rx.starts_with(&*ls.prefix) => Tri::False,
            _ => Tri::Unknown,
        },
        (Shape::Variant(m1), Shape::Variant(m2)) => {
            if m1.disjoint(m2) {
                return Tri::False;
            }
            let (Some((lv, lp)), Some((rv, rp))) = (m1.single(), m2.single()) else {
                return Tri::Unknown;
            };
            if lv != rv {
                return Tri::False;
            }
            // Same variant: equal exactly when every payload value is. An unknown payload
            // (`None`) is never assumed equal.
            memo(&work.equal, Variants::pair_key(m1, m2), || match (lp, rp) {
                (Some(lp), Some(rp)) if lp.len() == rp.len() => {
                    let mut out = Tri::True;
                    for (lx, rx) in lp.iter().zip(rp) {
                        match equal_in(lx, rx, work) {
                            Tri::False => return Tri::False,
                            Tri::Unknown => out = Tri::Unknown,
                            Tri::True => {}
                        }
                    }
                    out
                }
                _ => Tri::Unknown,
            })
        }
        _ => Tri::Unknown,
    }
}

/// Interval arithmetic for `+ - * / %`; unknown when a bound may overflow.
fn int_arith(op: BinOp, (l_lo, l_hi): (i64, i64), (r_lo, r_hi): (i64, i64)) -> AVal {
    let bounds = match op {
        BinOp::Add => l_lo.checked_add(r_lo).zip(l_hi.checked_add(r_hi)),
        BinOp::Sub => l_lo.checked_sub(r_hi).zip(l_hi.checked_sub(r_lo)),
        BinOp::Mul => {
            let products: Option<Vec<i64>> = [
                l_lo.checked_mul(r_lo),
                l_lo.checked_mul(r_hi),
                l_hi.checked_mul(r_lo),
                l_hi.checked_mul(r_hi),
            ]
            .into_iter()
            .collect();
            products.and_then(|ps| ps.iter().min().copied().zip(ps.iter().max().copied()))
        }
        _ => return div_rem(op, (l_lo, l_hi), (r_lo, r_hi)),
    };
    bounds.map_or_else(top, |(lo, hi)| int(lo, hi))
}

/// `[a] / [k]` or `[a] % [k]` for a constant divisor `k`; unknown otherwise (including
/// divisors that may be zero or `-1`, which can trap).
fn div_rem(op: BinOp, (lo, hi): (i64, i64), (k_lo, k_hi): (i64, i64)) -> AVal {
    if k_lo != k_hi {
        return top();
    }
    let k = k_lo;
    if lo == hi {
        let exact = if op == BinOp::Div {
            lo.checked_div(k)
        } else {
            lo.checked_rem(k)
        };
        return exact.map_or_else(top, |n| int(n, n));
    }
    if k <= 0 {
        return top();
    }
    if op == BinOp::Div {
        // Truncating division by a positive constant is monotonic.
        match (lo.checked_div(k), hi.checked_div(k)) {
            (Some(a), Some(b)) => int(a, b),
            _ => top(),
        }
    } else {
        let bound = k.saturating_sub(1);
        if lo >= 0 {
            int(0, hi.min(bound))
        } else if hi <= 0 {
            int(lo.max(bound.saturating_neg()), 0)
        } else {
            int(bound.saturating_neg(), bound)
        }
    }
}

/// `-[lo, hi]`; unknown when a bound may overflow.
const fn int_neg((lo, hi): (i64, i64)) -> AVal {
    match (hi.checked_neg(), lo.checked_neg()) {
        (Some(a), Some(b)) => int(a, b),
        _ => top(),
    }
}

/// The loop variable of `for i in s..e` (or `s..=e` when `inclusive`).
const fn range_var(s: &AVal, e: &AVal, inclusive: bool) -> AVal {
    match (&s.shape, &e.shape) {
        (Shape::Int(lo, _), Shape::Int(_, hi)) if inclusive => int(*lo, *hi),
        (Shape::Int(lo, _), Shape::Int(_, hi)) => int(*lo, hi.saturating_sub(1)),
        _ => top(),
    }
}

/// `s.byte_len()` for a string with facts `f` (`None`: unknown).
fn byte_len(f: Option<&StrFacts>) -> AVal {
    f.map_or_else(
        || int(0, i64::MAX),
        |f| {
            int(
                i64::try_from(f.min_len).unwrap_or(i64::MAX),
                f.max_len
                    .and_then(|m| i64::try_from(m).ok())
                    .unwrap_or(i64::MAX),
            )
        },
    )
}

/// `s.char_len()` for a string with facts `f` (`None`: unknown).
fn char_len(f: Option<&StrFacts>) -> AVal {
    match f {
        Some(StrFacts { exact: Some(s), .. }) => {
            let n = i64::try_from(s.chars().count()).unwrap_or(i64::MAX);
            int(n, n)
        }
        Some(f) => int(
            i64::try_from(f.min_len.div_ceil(4)).unwrap_or(i64::MAX),
            f.max_len
                .and_then(|m| i64::try_from(m).ok())
                .unwrap_or(i64::MAX),
        ),
        None => int(0, i64::MAX),
    }
}

/// The bounds `x` must lie in for `x op k` to hold for some `k` in `[lo, hi]`; `None` for an
/// operator that does not bound `x` to an interval.
const fn cmp_bounds(op: BinOp, (lo, hi): (i64, i64)) -> Option<(i64, i64)> {
    match op {
        BinOp::Lt => Some((i64::MIN, hi.saturating_sub(1))),
        BinOp::LtEq => Some((i64::MIN, hi)),
        BinOp::Gt => Some((lo.saturating_add(1), i64::MAX)),
        BinOp::GtEq => Some((lo, i64::MAX)),
        BinOp::Eq => Some((lo, hi)),
        _ => None,
    }
}

/// Narrow string facts `f` by `byte_len` lying in `[lo, hi]`; `true` when no string fits.
fn narrow_len(f: &mut StrFacts, (lo, hi): (i64, i64)) -> bool {
    let min = u64::try_from(lo.max(0)).unwrap_or(0);
    let max = u64::try_from(hi).ok();
    f.min_len = f.min_len.max(min);
    f.max_len = match (f.max_len, max) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    f.max_len.is_some_and(|m| m < f.min_len)
}

/// The intersection of two intervals; `None` when it is empty.
const fn int_meet((a_lo, a_hi): (i64, i64), (b_lo, b_hi): (i64, i64)) -> Option<(i64, i64)> {
    let lo = if a_lo > b_lo { a_lo } else { b_lo };
    let hi = if a_hi < b_hi { a_hi } else { b_hi };
    if lo > hi { None } else { Some((lo, hi)) }
}

/// `[lo, hi]` without `k` where that keeps it an interval; `None` when it is empty.
const fn int_exclude((lo, hi): (i64, i64), k: i64) -> Option<(i64, i64)> {
    let (mut a, mut b) = (lo, hi);
    if a == k {
        a = a.saturating_add(1);
    }
    if b == k {
        b = b.saturating_sub(1);
    }
    if a > b || (lo == k && hi == k) {
        None
    } else {
        Some((a, b))
    }
}

/// Decide `[a] op [b]` over intervals.
const fn compare(op: BinOp, (a_lo, a_hi): (i64, i64), (b_lo, b_hi): (i64, i64)) -> Tri {
    let (always, never) = match op {
        BinOp::Lt => (a_hi < b_lo, a_lo >= b_hi),
        BinOp::LtEq => (a_hi <= b_lo, a_lo > b_hi),
        BinOp::Gt => (a_lo > b_hi, a_hi <= b_lo),
        BinOp::GtEq => (a_lo >= b_hi, a_hi < b_lo),
        _ => (false, false),
    };
    if always {
        Tri::True
    } else if never {
        Tri::False
    } else {
        Tri::Unknown
    }
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

const fn binop_prec(op: BinOp) -> u8 {
    match op {
        BinOp::Or => 1,
        BinOp::And => 2,
        BinOp::Eq | BinOp::NotEq => 3,
        BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq => 4,
        BinOp::Range | BinOp::RangeInclusive => 5,
        BinOp::Add | BinOp::Sub => 6,
        BinOp::Mul | BinOp::Div | BinOp::Rem => 7,
    }
}

const fn binop_str(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Eq => "==",
        BinOp::NotEq => "!=",
        BinOp::Lt => "<",
        BinOp::LtEq => "<=",
        BinOp::Gt => ">",
        BinOp::GtEq => ">=",
        BinOp::And => "&&",
        BinOp::Or => "||",
        BinOp::Range => "..",
        BinOp::RangeInclusive => "..=",
    }
}

/// Canonical one-line source text of a predicate expression, for diagnostics.
pub fn expr_text(e: &Expr) -> String {
    let mut out = String::new();
    write_expr(e, &mut out, 0);
    out
}

fn write_args(args: &[Expr], out: &mut String) {
    out.push('(');
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write_expr(arg, out, 0);
    }
    out.push(')');
}

fn write_expr(e: &Expr, out: &mut String, min_prec: u8) {
    match &e.kind {
        ExprKind::Unit => out.push_str("()"),
        ExprKind::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        ExprKind::Int(n) => out.push_str(&n.to_string()),
        ExprKind::Float(f) => {
            let _ = write!(out, "{f:?}");
        }
        ExprKind::String(s) => out.push_str(&quote(s)),
        ExprKind::Ident(name) => out.push_str(name),
        ExprKind::VariantPath {
            module,
            enum_name,
            variant_name,
        } => {
            if let Some(m) = module {
                out.push_str(m);
                out.push('.');
            }
            out.push_str(enum_name);
            out.push_str("::");
            out.push_str(variant_name);
        }
        ExprKind::Field { target, field, .. } => {
            write_expr(target, out, 8);
            out.push('.');
            out.push_str(field);
        }
        ExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            write_expr(receiver, out, 8);
            out.push('.');
            out.push_str(method);
            write_args(args, out);
        }
        ExprKind::Call { callee, args } => {
            write_expr(callee, out, 8);
            write_args(args, out);
        }
        ExprKind::Unary { op, expr } => {
            out.push(if *op == UnaryOp::Not { '!' } else { '-' });
            write_expr(expr, out, 8);
        }
        ExprKind::Binary { op, left, right } => {
            let prec = binop_prec(*op);
            let parens = prec < min_prec;
            if parens {
                out.push('(');
            }
            write_expr(left, out, prec);
            out.push(' ');
            out.push_str(binop_str(*op));
            out.push(' ');
            write_expr(right, out, prec.saturating_add(1));
            if parens {
                out.push(')');
            }
        }
        ExprKind::Index { target, index } => {
            write_expr(target, out, 8);
            out.push('[');
            write_expr(index, out, 0);
            out.push(']');
        }
        _ => out.push_str("..."),
    }
}
