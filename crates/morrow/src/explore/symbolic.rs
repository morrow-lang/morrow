//! Bounded path explorer over interval boxes of `Int` and `Bool` parameters.
//!
//! Each path state keeps one closed interval per parameter (the *input box*), plus the
//! abstract values of the locals and the operand stack. An abstract `Int` is either
//! `param + offset` (exact, so comparisons narrow the parameter's interval) or a plain
//! interval; an abstract `Bool` is a constant, a parameter, a comparison, or unknown.
//!
//! Every operation over-approximates the concrete semantics: the box always contains every
//! concrete input that can follow the path. So when narrowing empties the box, no input can
//! take that path, and an edge that no completed path reaches is unreachable. Arithmetic
//! that may overflow continues only with the non-trapping results (the VM traps on
//! overflow). Any instruction outside the supported set, or a budget cut, marks the
//! exploration incomplete, and then nothing is claimed unreachable.

use std::collections::BTreeMap;

use morrow_bytecode::Program;
use morrow_bytecode::opcode::Op;
use morrow_bytecode::program::ConstValue;
use morrow_core::HostValue;

use crate::fuzz::op_at;

/// Feasible input boxes kept per edge.
const BOXES_PER_EDGE: usize = 4;
/// Concrete candidates derived from one box.
const CANDIDATES_PER_BOX: usize = 16;

/// A non-empty closed interval of `i64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Interval {
    pub lo: i64,
    pub hi: i64,
}

impl Interval {
    const FULL: Self = Self {
        lo: i64::MIN,
        hi: i64::MAX,
    };

    const fn point(n: i64) -> Self {
        Self { lo: n, hi: n }
    }

    /// The part of `lo..=hi` that fits `i64`, or `None` when empty.
    fn from_i128(lo: i128, hi: i128) -> Option<Self> {
        let lo = lo.max(i128::from(i64::MIN));
        let hi = hi.min(i128::from(i64::MAX));
        if lo > hi {
            return None;
        }
        Some(Self {
            lo: i64::try_from(lo).ok()?,
            hi: i64::try_from(hi).ok()?,
        })
    }

    fn meet(self, other: Self) -> Option<Self> {
        Self::from_i128(
            i128::from(self.lo.max(other.lo)),
            i128::from(self.hi.min(other.hi)),
        )
    }

    fn shift(self, offset: i128) -> Option<Self> {
        Self::from_i128(
            i128::from(self.lo).checked_add(offset)?,
            i128::from(self.hi).checked_add(offset)?,
        )
    }

    const fn single(self) -> Option<i64> {
        if self.lo == self.hi {
            Some(self.lo)
        } else {
            None
        }
    }

    /// The value closest to zero (positive first).
    const fn simplest(self) -> i64 {
        if self.lo > 0 {
            self.lo
        } else if self.hi < 0 {
            self.hi
        } else {
            0
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpOp {
    const fn negate(self) -> Self {
        match self {
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
            Self::Lt => Self::Ge,
            Self::Le => Self::Gt,
            Self::Gt => Self::Le,
            Self::Ge => Self::Lt,
        }
    }

    /// The operator with its operands swapped (`a < b` is `b > a`).
    const fn swap(self) -> Self {
        match self {
            Self::Eq => Self::Eq,
            Self::Ne => Self::Ne,
            Self::Lt => Self::Gt,
            Self::Le => Self::Ge,
            Self::Gt => Self::Lt,
            Self::Ge => Self::Le,
        }
    }

    const fn holds(self, a: i128, b: i128) -> bool {
        match self {
            Self::Eq => a == b,
            Self::Ne => a != b,
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Gt => a > b,
            Self::Ge => a >= b,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum IntExpr {
    /// Exactly `param[var] + offset`.
    Affine { var: usize, offset: i64 },
    /// Some value in the interval.
    Range(Interval),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BoolExpr {
    Const(bool),
    /// `param[var]`, negated when `negated`.
    Var {
        var: usize,
        negated: bool,
    },
    Cmp {
        lhs: IntExpr,
        op: CmpOp,
        rhs: IntExpr,
    },
    Unknown,
}

impl BoolExpr {
    const fn not(self) -> Self {
        match self {
            Self::Const(b) => Self::Const(!b),
            Self::Var { var, negated } => Self::Var {
                var,
                negated: !negated,
            },
            Self::Cmp { lhs, op, rhs } => Self::Cmp {
                lhs,
                op: op.negate(),
                rhs,
            },
            Self::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AVal {
    Int(IntExpr),
    Bool(BoolExpr),
    /// A value of another type (`Unit`, `Float`, `String`) that only moves around.
    Opaque,
    /// A local slot not yet written.
    Uninit,
}

#[derive(Debug, Clone)]
struct State {
    pc: u32,
    inputs: Vec<Interval>,
    locals: Vec<AVal>,
    stack: Vec<AVal>,
    steps: usize,
}

impl State {
    fn eval(&self, expr: &IntExpr) -> Option<Interval> {
        match expr {
            IntExpr::Affine { var, offset } => self.inputs.get(*var)?.shift(i128::from(*offset)),
            IntExpr::Range(iv) => Some(*iv),
        }
    }

    /// Narrow `param[var]` so that `param[var] + offset` lies in `allowed`.
    fn narrow(&mut self, var: usize, offset: i64, allowed: Interval) -> Option<()> {
        let shifted = allowed.shift(i128::from(offset).checked_neg()?)?;
        let slot = self.inputs.get_mut(var)?;
        *slot = slot.meet(shifted)?;
        Some(())
    }

    /// Assume `lhs op rhs`; `None` when it cannot hold.
    fn assume_cmp(&mut self, lhs: &IntExpr, op: CmpOp, rhs: &IntExpr) -> Option<()> {
        if let (IntExpr::Affine { var: a, offset: oa }, IntExpr::Affine { var: b, offset: ob }) =
            (lhs, rhs)
            && a == b
        {
            // (x + oa) op (x + ob) does not depend on x.
            return op.holds(i128::from(*oa), i128::from(*ob)).then_some(());
        }
        let left = constrain(self.eval(lhs)?, op, self.eval(rhs)?)?;
        if let IntExpr::Affine { var, offset } = lhs {
            self.narrow(*var, *offset, left)?;
        }
        let right = constrain(self.eval(rhs)?, op.swap(), self.eval(lhs)?)?;
        if let IntExpr::Affine { var, offset } = rhs {
            self.narrow(*var, *offset, right)?;
        }
        // Re-check with both sides narrowed.
        constrain(self.eval(lhs)?, op, self.eval(rhs)?).map(|_| ())
    }

    /// Assume `cond` evaluates to `value`; `None` when it cannot.
    fn assume(&mut self, cond: &BoolExpr, value: bool) -> Option<()> {
        match cond {
            BoolExpr::Const(b) => (*b == value).then_some(()),
            BoolExpr::Unknown => Some(()),
            BoolExpr::Var { var, negated } => {
                let bit = i64::from(value != *negated);
                let slot = self.inputs.get_mut(*var)?;
                *slot = slot.meet(Interval::point(bit))?;
                Some(())
            }
            BoolExpr::Cmp { lhs, op, rhs } => {
                let op = if value { *op } else { op.negate() };
                self.assume_cmp(lhs, op, rhs)
            }
        }
    }

    fn pop(&mut self) -> Option<AVal> {
        self.stack.pop()
    }

    fn pop_int(&mut self) -> Option<IntExpr> {
        match self.stack.pop()? {
            AVal::Int(expr) => Some(expr),
            _ => None,
        }
    }
}

/// The values of `left` for which `l op r` holds for some `r` in `right`.
fn constrain(left: Interval, op: CmpOp, right: Interval) -> Option<Interval> {
    let (lo, hi) = (i128::from(left.lo), i128::from(left.hi));
    let (rlo, rhi) = (i128::from(right.lo), i128::from(right.hi));
    match op {
        CmpOp::Eq => left.meet(right),
        CmpOp::Ne => match right.single() {
            Some(r) if left.single() == Some(r) => None,
            Some(r) if left.lo == r => Interval::from_i128(lo.checked_add(1)?, hi),
            Some(r) if left.hi == r => Interval::from_i128(lo, hi.checked_sub(1)?),
            _ => Some(left),
        },
        CmpOp::Lt => Interval::from_i128(lo, hi.min(rhi.checked_sub(1)?)),
        CmpOp::Le => Interval::from_i128(lo, hi.min(rhi)),
        CmpOp::Gt => Interval::from_i128(lo.max(rlo.checked_add(1)?), hi),
        CmpOp::Ge => Interval::from_i128(lo.max(rlo), hi),
    }
}

/// What to explore.
pub(super) struct Request<'a> {
    pub func_idx: u32,
    pub local_count: u32,
    /// Declared bounds per parameter (`0..=1` for `Bool`).
    pub bounds: &'a [(i64, i64)],
    pub is_bool: &'a [bool],
    /// Tracked branch sites of the function: pc to site index.
    pub sites: &'a BTreeMap<u32, usize>,
    pub max_states: usize,
    pub max_steps: usize,
}

/// Result of [`explore`].
pub(super) struct Outcome {
    /// Why exploration could not follow every path; `None` when it did.
    pub incomplete: Option<String>,
    /// Input boxes that reach each edge, by site index and condition value.
    pub feasible: BTreeMap<(usize, bool), Vec<Vec<Interval>>>,
    pub states: usize,
}

/// Arithmetic on abstract integers; `None` when every concrete result overflows.
fn arith(state: &mut State, op: Op, a: &IntExpr, b: &IntExpr) -> Option<IntExpr> {
    // Exact forms: `x + o (+/-) k`, `k + (x + o)`, and `(x + o1) - (x + o2)`.
    let exact = match (op, a, b) {
        (Op::AddI, IntExpr::Affine { var, offset }, IntExpr::Range(k))
        | (Op::AddI, IntExpr::Range(k), IntExpr::Affine { var, offset }) => k
            .single()
            .and_then(|k| offset.checked_add(k))
            .map(|o| (*var, o)),
        (Op::SubI, IntExpr::Affine { var, offset }, IntExpr::Range(k)) => k
            .single()
            .and_then(|k| offset.checked_sub(k))
            .map(|o| (*var, o)),
        _ => None,
    };
    if let Some((var, offset)) = exact {
        // Inputs whose result overflows trap; only the others continue.
        state.narrow(var, offset, Interval::FULL)?;
        return Some(IntExpr::Affine { var, offset });
    }
    if let (
        Op::SubI,
        IntExpr::Affine {
            var: va,
            offset: oa,
        },
        IntExpr::Affine {
            var: vb,
            offset: ob,
        },
    ) = (op, a, b)
        && va == vb
    {
        let diff = i128::from(*oa).checked_sub(i128::from(*ob))?;
        return Interval::from_i128(diff, diff).map(IntExpr::Range);
    }
    let (x, y) = (state.eval(a)?, state.eval(b)?);
    let (xl, xh, yl, yh) = (
        i128::from(x.lo),
        i128::from(x.hi),
        i128::from(y.lo),
        i128::from(y.hi),
    );
    let result = match op {
        Op::AddI => Interval::from_i128(xl.checked_add(yl)?, xh.checked_add(yh)?),
        Op::SubI => Interval::from_i128(xl.checked_sub(yh)?, xh.checked_sub(yl)?),
        Op::MulI => {
            let products = [
                xl.checked_mul(yl)?,
                xl.checked_mul(yh)?,
                xh.checked_mul(yl)?,
                xh.checked_mul(yh)?,
            ];
            let lo = products.iter().copied().min()?;
            let hi = products.iter().copied().max()?;
            Interval::from_i128(lo, hi)
        }
        _ => None,
    };
    result.map(IntExpr::Range)
}

fn negate_int(state: &State, a: &IntExpr) -> Option<IntExpr> {
    let x = state.eval(a)?;
    Interval::from_i128(
        i128::from(x.hi).checked_neg()?,
        i128::from(x.lo).checked_neg()?,
    )
    .map(IntExpr::Range)
}

const fn bool_eq(a: BoolExpr, b: BoolExpr) -> BoolExpr {
    match (a, b) {
        (BoolExpr::Const(x), BoolExpr::Const(y)) => BoolExpr::Const(x == y),
        (BoolExpr::Const(true), other) | (other, BoolExpr::Const(true)) => other,
        (BoolExpr::Const(false), other) | (other, BoolExpr::Const(false)) => other.not(),
        _ => BoolExpr::Unknown,
    }
}

/// How one step of a path ended.
enum Flow {
    Continue,
    /// The path ended (return, trap, or an infeasible assumption).
    End,
    /// The path forks on a conditional jump.
    Fork {
        cond: BoolExpr,
        jump_if: bool,
        target: u32,
    },
    Unsupported(String),
}

#[allow(clippy::too_many_lines)] // one flat arm per supported instruction
fn step(program: &Program, func_idx: u32, state: &mut State) -> Flow {
    let Some((op, operand)) = op_at(program, func_idx, state.pc) else {
        return Flow::Unsupported(format!("no instruction at pc {}", state.pc));
    };
    let pc = state.pc;
    let unsupported = || Flow::Unsupported(format!("{} at pc {pc}", op.name()));
    let slot = usize::try_from(operand).ok();
    let next = state.pc.saturating_add(1);
    let pushed = |state: &mut State, value: AVal| {
        state.stack.push(value);
        state.pc = next;
        Flow::Continue
    };
    match op {
        Op::Nop => {
            state.pc = next;
            Flow::Continue
        }
        Op::Unit => pushed(state, AVal::Opaque),
        Op::True => pushed(state, AVal::Bool(BoolExpr::Const(true))),
        Op::False => pushed(state, AVal::Bool(BoolExpr::Const(false))),
        Op::Const => {
            let value = match slot.and_then(|i| program.consts.get(i)) {
                Some(ConstValue::Int(n)) => AVal::Int(IntExpr::Range(Interval::point(*n))),
                Some(_) => AVal::Opaque,
                None => return unsupported(),
            };
            pushed(state, value)
        }
        Op::Pop => match state.pop() {
            Some(_) => {
                state.pc = next;
                Flow::Continue
            }
            None => unsupported(),
        },
        Op::Dup => state
            .stack
            .last()
            .cloned()
            .map_or_else(unsupported, |top| pushed(state, top)),
        Op::Load | Op::Take => {
            let Some(value) = slot.and_then(|i| state.locals.get(i)).cloned() else {
                return unsupported();
            };
            if value == AVal::Uninit {
                return unsupported();
            }
            pushed(state, value)
        }
        Op::Store => {
            let Some(value) = state.pop() else {
                return unsupported();
            };
            match slot.and_then(|i| state.locals.get_mut(i)) {
                Some(local) => *local = value,
                None => return unsupported(),
            }
            state.pc = next;
            Flow::Continue
        }
        Op::AddI | Op::SubI | Op::MulI => {
            let (Some(b), Some(a)) = (state.pop_int(), state.pop_int()) else {
                return unsupported();
            };
            arith(state, op, &a, &b).map_or(Flow::End, |r| pushed(state, AVal::Int(r)))
        }
        Op::NegI => {
            let Some(a) = state.pop_int() else {
                return unsupported();
            };
            negate_int(state, &a).map_or(Flow::End, |r| pushed(state, AVal::Int(r)))
        }
        Op::LtI | Op::LeI => {
            let (Some(rhs), Some(lhs)) = (state.pop_int(), state.pop_int()) else {
                return unsupported();
            };
            let op = if op == Op::LtI { CmpOp::Lt } else { CmpOp::Le };
            pushed(state, AVal::Bool(BoolExpr::Cmp { lhs, op, rhs }))
        }
        Op::Eq => {
            let (Some(b), Some(a)) = (state.pop(), state.pop()) else {
                return unsupported();
            };
            let result = match (a, b) {
                (AVal::Int(lhs), AVal::Int(rhs)) => BoolExpr::Cmp {
                    lhs,
                    op: CmpOp::Eq,
                    rhs,
                },
                (AVal::Bool(x), AVal::Bool(y)) => bool_eq(x, y),
                (AVal::Uninit, _) | (_, AVal::Uninit) => return unsupported(),
                _ => BoolExpr::Unknown,
            };
            pushed(state, AVal::Bool(result))
        }
        Op::Not => match state.pop() {
            Some(AVal::Bool(b)) => pushed(state, AVal::Bool(b.not())),
            _ => unsupported(),
        },
        Op::Jump => {
            state.pc = operand;
            Flow::Continue
        }
        Op::JumpIfFalse | Op::JumpIfTrue => match state.pop() {
            Some(AVal::Bool(cond)) => Flow::Fork {
                cond,
                jump_if: op == Op::JumpIfTrue,
                target: operand,
            },
            _ => unsupported(),
        },
        Op::Ret | Op::Trap => Flow::End,
        Op::AssertEq => {
            let (Some(b), Some(a)) = (state.pop(), state.pop()) else {
                return unsupported();
            };
            // Execution continues only when the operands are equal.
            let feasible = match (a, b) {
                (AVal::Int(lhs), AVal::Int(rhs)) => state.assume_cmp(&lhs, CmpOp::Eq, &rhs),
                (AVal::Bool(x), AVal::Bool(y)) => state.assume(&bool_eq(x, y), true),
                (AVal::Uninit, _) | (_, AVal::Uninit) => return unsupported(),
                _ => Some(()),
            };
            if feasible.is_some() {
                state.pc = next;
                Flow::Continue
            } else {
                Flow::End
            }
        }
        _ => unsupported(),
    }
}

/// Follow every path of `request.func_idx` from its entry, within the budgets.
pub(super) fn explore(program: &Program, request: &Request<'_>) -> Outcome {
    let mut outcome = Outcome {
        incomplete: None,
        feasible: BTreeMap::new(),
        states: 1,
    };
    let mut inputs = Vec::with_capacity(request.bounds.len());
    for &(lo, hi) in request.bounds {
        match Interval::from_i128(i128::from(lo), i128::from(hi)) {
            Some(iv) => inputs.push(iv),
            // An empty declared domain has no paths at all.
            None => return outcome,
        }
    }
    let local_count = usize::try_from(request.local_count).unwrap_or(0);
    let mut locals = vec![AVal::Uninit; local_count.max(inputs.len())];
    for (var, slot) in locals.iter_mut().enumerate().take(inputs.len()) {
        *slot = if request.is_bool.get(var).copied().unwrap_or(false) {
            AVal::Bool(BoolExpr::Var {
                var,
                negated: false,
            })
        } else {
            AVal::Int(IntExpr::Affine { var, offset: 0 })
        };
    }
    let mut work = vec![State {
        pc: 0,
        inputs,
        locals,
        stack: Vec::new(),
        steps: 0,
    }];
    while let Some(mut state) = work.pop() {
        loop {
            if state.steps >= request.max_steps {
                outcome
                    .incomplete
                    .get_or_insert_with(|| String::from("a path exceeded the step budget"));
                break;
            }
            state.steps = state.steps.saturating_add(1);
            match step(program, request.func_idx, &mut state) {
                Flow::Continue => {}
                Flow::End => break,
                Flow::Unsupported(what) => {
                    outcome
                        .incomplete
                        .get_or_insert_with(|| format!("unsupported instruction {what}"));
                    break;
                }
                Flow::Fork {
                    cond,
                    jump_if,
                    target,
                } => {
                    let site = request.sites.get(&state.pc).copied();
                    let fallthrough = state.pc.saturating_add(1);
                    for value in [false, true] {
                        let mut branch = state.clone();
                        if branch.assume(&cond, value).is_none() {
                            continue;
                        }
                        if let Some(site) = site {
                            let boxes = outcome.feasible.entry((site, value)).or_default();
                            if boxes.len() < BOXES_PER_EDGE {
                                boxes.push(branch.inputs.clone());
                            }
                        }
                        branch.pc = if value == jump_if {
                            target
                        } else {
                            fallthrough
                        };
                        if outcome.states >= request.max_states {
                            outcome.incomplete.get_or_insert_with(|| {
                                format!("the state budget of {} ran out", request.max_states)
                            });
                            continue;
                        }
                        outcome.states = outcome.states.saturating_add(1);
                        work.push(branch);
                    }
                    break;
                }
            }
        }
    }
    outcome
}

/// Concrete inputs to try from one input box: the simplest value of every interval first,
/// then combinations with the interval ends.
pub(super) fn candidates(input_box: &[Interval], is_bool: &[bool]) -> Vec<Vec<HostValue>> {
    let per_param: Vec<Vec<i64>> = input_box
        .iter()
        .map(|iv| {
            let mut values = vec![iv.simplest(), iv.lo, iv.hi];
            values.dedup();
            let first = values.first().copied();
            values.retain(|v| Some(*v) != first);
            if let Some(f) = first {
                values.insert(0, f);
            }
            values
        })
        .collect();
    let mut out: Vec<Vec<i64>> = vec![Vec::new()];
    for values in &per_param {
        let mut next = Vec::new();
        for prefix in &out {
            for &v in values {
                if next.len() >= CANDIDATES_PER_BOX {
                    break;
                }
                let mut tuple = prefix.clone();
                tuple.push(v);
                next.push(tuple);
            }
        }
        out = next;
    }
    out.into_iter()
        .map(|tuple| {
            tuple
                .into_iter()
                .enumerate()
                .map(|(i, n)| {
                    if is_bool.get(i).copied().unwrap_or(false) {
                        HostValue::Bool(n != 0)
                    } else {
                        HostValue::Int(n)
                    }
                })
                .collect()
        })
        .collect()
}
