//! Kani proof harnesses for the prover's arithmetic core.
//!
//! Run them with `mise run kani` (Kani 0.68.0). Normal builds, tests and Clippy never
//! compile this module.
//!
//! The three slowest harnesses (bounded `/` and `%`, and the UTF-8 bound, several minutes
//! each) also need `cfg(kani_full)`. `mise run kani` skips them; `mise run kani-full` sets
//! `RUSTFLAGS="--cfg kani_full"` and runs all of them. CI runs the fast set when the prover
//! changes and the full set weekly.
//!
//! Each harness states a soundness property over every input within its bounds: whatever
//! concrete values a fact describes, the fact the prover derives from it still describes the
//! concrete result the VM computes. `Shape::Top` (unknown) describes every value, so the
//! harnesses catch wrong facts, not lost precision.
//!
//! The VM semantics are restated here from `morrow-vm` (`int_binop`, `Op::NegI`,
//! `StringByteLen`, `StringCharLen`): `Int` is `i64`, `+ - *` and `/` trap on overflow,
//! `/` and `%` trap on a zero divisor, and `i64::MIN % -1` is `0`.
//!
//! Two things keep the harnesses fast:
//!
//! - Results are leaked rather than dropped (see [`describes`]): `AVal`'s drop glue is
//!   recursive, and CBMC unrolls it without bound when a shape is symbolic.
//! - Harnesses that reach `int_arith` carry `#[kani::unwind(6)]`; without a bound, CBMC
//!   did not finish even division by the constant `2`. Kani checks that the bound suffices.
//!
//! Not covered: interval `*` (no harness finished within 9 minutes, even with interval ends
//! within `2^7`), `/` and `%` with a symbolic divisor beyond `2^15` (see `SMALL`), string
//! prefixes and exact values, and every part of the prover that walks programs (effects,
//! loops, branch joins of environments, refinement tags).

use super::{
    AVal, BinOp, Shape, StrFacts, Tri, Work, byte_len, char_len, cmp_bounds, compare, equal_in,
    flip, int, int_arith, int_exclude, int_meet, int_neg, join, narrow_len, negate, range_var,
};

/// The VM's `Int` result of `a op b`; `None` when it traps.
fn vm_int(op: BinOp, a: i64, b: i64) -> Option<i64> {
    match op {
        BinOp::Add => a.checked_add(b),
        BinOp::Sub => a.checked_sub(b),
        BinOp::Mul => a.checked_mul(b),
        BinOp::Div => {
            if b == 0 {
                None
            } else {
                a.checked_div(b)
            }
        }
        BinOp::Rem => {
            if b == 0 {
                None
            } else {
                Some(a.checked_rem(b).unwrap_or(0))
            }
        }
        _ => None,
    }
}

/// Whether the VM's `a op b` holds for a comparison operator.
fn vm_cmp(op: BinOp, a: i64, b: i64) -> bool {
    match op {
        BinOp::Lt => a < b,
        BinOp::LtEq => a <= b,
        BinOp::Gt => a > b,
        BinOp::GtEq => a >= b,
        BinOp::Eq => a == b,
        _ => a != b,
    }
}

/// Any non-empty interval.
fn any_interval() -> (i64, i64) {
    let lo: i64 = kani::any();
    let hi: i64 = kani::any();
    kani::assume(lo <= hi);
    (lo, hi)
}

/// Any value inside `(lo, hi)`.
fn any_in((lo, hi): (i64, i64)) -> i64 {
    let x: i64 = kani::any();
    kani::assume(lo <= x && x <= hi);
    x
}

/// Any ordering comparison or equality operator.
fn any_cmp_op() -> BinOp {
    match kani::any::<u8>() % 6 {
        0 => BinOp::Lt,
        1 => BinOp::LtEq,
        2 => BinOp::Gt,
        3 => BinOp::GtEq,
        4 => BinOp::Eq,
        _ => BinOp::NotEq,
    }
}

/// Whether fact `v` describes the `Int` value `x`.
///
/// `v` is leaked rather than dropped: when its shape is symbolic, `AVal`'s drop glue
/// recurses through every `Shape` variant (records, lists and payloads hold `AVal`s), and
/// CBMC would unroll that recursion without bound.
fn describes(v: AVal, x: i64) -> bool {
    let holds = match v.shape {
        Shape::Top => true,
        Shape::Int(lo, hi) => lo <= x && x <= hi,
        _ => false,
    };
    core::mem::forget(v);
    holds
}

/// `x op y` for `x` in `a` and `y` in `b`: the prover never panics, and when the VM does
/// not trap, the prover's result interval holds the VM's result.
fn arith_sound(op: BinOp) {
    let a = any_interval();
    let b = any_interval();
    let x = any_in(a);
    let y = any_in(b);
    check_result(int_arith(op, a, b), vm_int(op, x, y));
}

/// Asserts that `v` describes the VM's result `z`, if the VM produced one. The prover's
/// result is computed before this call, so Kani also checks that it does not panic on
/// inputs where the VM traps.
fn check_result(v: AVal, z: Option<i64>) {
    match z {
        Some(z) => assert!(describes(v, z)),
        None => core::mem::forget(v),
    }
}

#[kani::proof]
#[kani::unwind(6)]
fn add_is_sound() {
    arith_sound(BinOp::Add);
}

#[kani::proof]
#[kani::unwind(6)]
fn sub_is_sound() {
    arith_sound(BinOp::Sub);
}

/// Bound on interval ends for the `_small` harnesses. CBMC does not finish `/` and `%` with
/// a symbolic divisor over the full range within 9 minutes (64-bit division is hard for SAT
/// solvers); these cover every sign combination with smaller magnitudes. Interval `*` is
/// not verified at all: it did not finish within 9 minutes even with ends within `2^7`.
#[cfg(kani_full)]
const SMALL: i64 = 1 << 15;

/// `arith_sound` with every interval end within `SMALL` of zero.
#[cfg(kani_full)]
fn arith_sound_small(op: BinOp) {
    let a = any_interval();
    let b = any_interval();
    kani::assume(-SMALL <= a.0 && a.1 <= SMALL && -SMALL <= b.0 && b.1 <= SMALL);
    let x = any_in(a);
    let y = any_in(b);
    check_result(int_arith(op, a, b), vm_int(op, x, y));
}

#[cfg(kani_full)]
#[kani::proof]
#[kani::unwind(6)]
fn div_is_sound_small() {
    arith_sound_small(BinOp::Div);
}

#[cfg(kani_full)]
#[kani::proof]
#[kani::unwind(6)]
fn rem_is_sound_small() {
    arith_sound_small(BinOp::Rem);
}

/// `/` and `%` by a divisor that may take two or more values are unknown, so the
/// constant-divisor harnesses below cover every other case.
#[kani::proof]
#[kani::unwind(6)]
fn div_rem_by_unknown_divisor_is_unknown() {
    let op = if kani::any() { BinOp::Div } else { BinOp::Rem };
    let a = any_interval();
    let b = any_interval();
    kani::assume(b.0 != b.1);
    let v = int_arith(op, a, b);
    let unknown = matches!(v.shape, Shape::Top);
    core::mem::forget(v);
    assert!(unknown);
}

/// `/` and `%` over the full `i64` range by every divisor in `[-2, 2]`, which covers the
/// trapping divisor `0` and `i64::MIN / -1`.
#[kani::proof]
#[kani::unwind(6)]
fn div_rem_edge_divisors_are_sound() {
    let op = if kani::any() { BinOp::Div } else { BinOp::Rem };
    let a = any_interval();
    let k: i64 = kani::any();
    kani::assume(-2 <= k && k <= 2);
    let x = any_in(a);
    check_result(int_arith(op, a, (k, k)), vm_int(op, x, k));
}

/// `-x` for `x` in `a`.
#[kani::proof]
fn neg_is_sound() {
    let a = any_interval();
    let x = any_in(a);
    check_result(int_neg(a), x.checked_neg());
}

/// A comparison the prover decides over intervals has that outcome for every pair of
/// values in them.
#[kani::proof]
fn compare_is_sound() {
    let op = any_cmp_op();
    let a = any_interval();
    let b = any_interval();
    let x = any_in(a);
    let y = any_in(b);
    match compare(op, a, b) {
        Tri::True => assert!(vm_cmp(op, x, y)),
        Tri::False => assert!(!vm_cmp(op, x, y)),
        Tri::Unknown => {}
    }
}

/// `==` on `Int` facts.
#[kani::proof]
fn int_equality_is_sound() {
    let a = any_interval();
    let b = any_interval();
    let x = any_in(a);
    let y = any_in(b);
    match equal_in(&int(a.0, a.1), &int(b.0, b.1), &Work::default()) {
        Tri::True => assert!(x == y),
        Tri::False => assert!(x != y),
        Tri::Unknown => {}
    }
}

/// The join of two `Int` facts describes every value either describes.
#[kani::proof]
fn int_join_over_approximates() {
    let a = any_interval();
    let b = any_interval();
    let x: i64 = kani::any();
    kani::assume(describes(int(a.0, a.1), x) || describes(int(b.0, b.1), x));
    assert!(describes(join(&int(a.0, a.1), &int(b.0, b.1)), x));
}

/// Narrowing `x` by `x op k` for some `k` in `b` keeps every `x` for which it holds.
#[kani::proof]
fn cmp_narrowing_keeps_satisfying_values() {
    let op = any_cmp_op();
    let b = any_interval();
    let k = any_in(b);
    let x: i64 = kani::any();
    kani::assume(vm_cmp(op, x, k));
    if let Some((lo, hi)) = cmp_bounds(op, b) {
        assert!(lo <= x && x <= hi);
    }
}

/// The meet of two intervals holds exactly their common values, and is `None` only when
/// they share none.
#[kani::proof]
fn meet_is_exact() {
    let a = any_interval();
    let b = any_interval();
    let x: i64 = kani::any();
    let in_both = a.0 <= x && x <= a.1 && b.0 <= x && x <= b.1;
    match int_meet(a, b) {
        Some((lo, hi)) => assert!(in_both == (lo <= x && x <= hi)),
        None => assert!(!in_both),
    }
}

/// Excluding `k` keeps every other value, and is `None` only when nothing else is left.
#[kani::proof]
fn exclude_keeps_other_values() {
    let a = any_interval();
    let k: i64 = kani::any();
    let x = any_in(a);
    kani::assume(x != k);
    let kept = int_exclude(a, k);
    assert!(kept.is_some());
    if let Some((lo, hi)) = kept {
        assert!(lo <= x && x <= hi);
    }
}

/// `for i in s..e` and `for i in s..=e`: every value the loop variable takes lies in its fact.
#[kani::proof]
fn range_var_is_sound() {
    let sa = any_interval();
    let ea = any_interval();
    let s = any_in(sa);
    let e = any_in(ea);
    let inclusive: bool = kani::any();
    let i: i64 = kani::any();
    kani::assume(s <= i && if inclusive { i <= e } else { i < e });
    assert!(describes(
        range_var(&int(sa.0, sa.1), &int(ea.0, ea.1), inclusive),
        i
    ));
}

/// Any length facts (no exact value or prefix) and a byte length `n` they describe. Real
/// strings are shorter than `isize::MAX` bytes.
fn any_len_facts() -> (StrFacts, u64) {
    let min_len: u64 = kani::any();
    let max_len: Option<u64> = kani::any();
    let n: u64 = kani::any();
    kani::assume(n <= i64::MAX.unsigned_abs());
    kani::assume(min_len <= n && max_len.is_none_or(|m| n <= m));
    let f = StrFacts {
        min_len,
        max_len,
        ..StrFacts::default()
    };
    (f, n)
}

/// `s.byte_len()` lies in the interval derived from the facts about `s`.
#[kani::proof]
fn byte_len_is_sound() {
    let (f, n) = any_len_facts();
    let Ok(n) = i64::try_from(n) else {
        return;
    };
    assert!(describes(byte_len(Some(&f)), n));
    assert!(describes(byte_len(None), n));
}

/// `s.char_len()` lies in the interval derived from length facts, given that a UTF-8
/// string of `n` bytes has between `ceil(n / 4)` and `n` chars (checked by
/// [`utf8_char_count_bounds`]).
#[kani::proof]
fn char_len_is_sound() {
    let (f, n) = any_len_facts();
    let c: u64 = kani::any();
    kani::assume(n.div_ceil(4) <= c && c <= n);
    let Ok(c) = i64::try_from(c) else {
        return;
    };
    assert!(describes(char_len(Some(&f)), c));
    assert!(describes(char_len(None), c));
}

/// The UTF-8 fact [`char_len_is_sound`] assumes, for every valid string of up to
/// `N` bytes.
#[cfg(kani_full)]
#[kani::proof]
#[kani::unwind(5)]
fn utf8_char_count_bounds() {
    const N: usize = 4;
    let bytes: [u8; N] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= N);
    let Some(prefix) = bytes.get(..len) else {
        return;
    };
    if let Ok(s) = core::str::from_utf8(prefix) {
        let c = s.chars().count();
        assert!(len.div_ceil(4) <= c && c <= len);
    }
}

/// Narrowing length facts by `s.byte_len()` lying in `[lo, hi]` keeps every length that
/// satisfies both, and reports "no string fits" only when none does.
#[kani::proof]
fn byte_len_narrowing_keeps_satisfying_lengths() {
    let (mut f, n) = any_len_facts();
    let b = any_interval();
    let Ok(n_int) = i64::try_from(n) else {
        return;
    };
    kani::assume(b.0 <= n_int && n_int <= b.1);
    let empty = narrow_len(&mut f, b);
    assert!(!empty);
    assert!(f.min_len <= n && f.max_len.is_none_or(|m| n <= m));
}

/// The narrowing a comparison `s.byte_len() op k` applies, end to end: bounds from the
/// comparison, then the length facts.
#[kani::proof]
fn byte_len_comparison_narrowing_is_sound() {
    let (mut f, n) = any_len_facts();
    let op = any_cmp_op();
    let b = any_interval();
    let k = any_in(b);
    let Ok(n_int) = i64::try_from(n) else {
        return;
    };
    kani::assume(vm_cmp(op, n_int, k));
    if let Some(bounds) = cmp_bounds(op, b) {
        let empty = narrow_len(&mut f, bounds);
        assert!(!empty);
        assert!(f.min_len <= n && f.max_len.is_none_or(|m| n <= m));
    }
}

/// `negate` gives the operator that holds exactly when `op` fails, and `flip` the one that
/// holds with the operands swapped.
#[kani::proof]
fn negate_and_flip_are_exact() {
    let op = any_cmp_op();
    let x: i64 = kani::any();
    let y: i64 = kani::any();
    assert!(vm_cmp(negate(op), x, y) == !vm_cmp(op, x, y));
    assert!(vm_cmp(flip(op), y, x) == vm_cmp(op, x, y));
}

/// The facts `assume_cmp` and `narrow_int_cmp` give two `Int` places after `x op y` held
/// (`truth`) or failed: each side narrowed by the other side's interval, or `k` excluded
/// when `op` is `!=` against a constant `k`. Every pair of values for which the condition
/// had that outcome keeps both values, and a branch is marked dead only when no pair fits.
///
/// This restates the control flow of `assume_pure`, `assume_cmp`, `narrow_int_cmp`,
/// `narrow_int_place` and `exclude_int` (which need a whole `Prover`); the interval
/// operations themselves are the prover's own.
#[kani::proof]
fn int_comparison_narrowing_is_sound() {
    let op = any_cmp_op();
    let truth: bool = kani::any();
    let a = any_interval();
    let b = any_interval();
    let x = any_in(a);
    let y = any_in(b);
    kani::assume(vm_cmp(op, x, y) == truth);
    let op = if truth { op } else { negate(op) };
    let narrow = |cur: (i64, i64), other: (i64, i64), op: BinOp| -> Option<(i64, i64)> {
        if op == BinOp::NotEq {
            return if other.0 == other.1 {
                int_exclude(cur, other.0)
            } else {
                Some(cur)
            };
        }
        match cmp_bounds(op, other) {
            Some(bounds) => int_meet(cur, bounds),
            None => Some(cur),
        }
    };
    let left = narrow(a, b, op);
    assert!(left.is_some_and(|(lo, hi)| lo <= x && x <= hi));
    let right = narrow(b, a, flip(op));
    assert!(right.is_some_and(|(lo, hi)| lo <= y && y <= hi));
}
