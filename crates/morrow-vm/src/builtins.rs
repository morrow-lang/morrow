//! Versioned builtin table (v1) plus the shared value helpers used by the interpreter.
//!
//! # Builtin fuel schedule (version 1)
//!
//! Every builtin is dispatched by the `Builtin` opcode, which already charged the base fuel
//! of `1`. On top of that, builtins charge:
//!
//! - `alloc_fuel(S)` for every heap object of logical size `S` they allocate (strings,
//!   lists, `Some(..)` wrappers), charged together with the logical memory before the
//!   object is built.
//! - `work_fuel(bytes)` for every scan over string bytes, charged before the scan:
//!   - `StringCharLen`, `StringTrim`, `StringToAsciiLower`, `StringToAsciiUpper`,
//!     `StringParseInt`, `StringParseFloat`: `work_fuel(len)`.
//!   - `StringStartsWith`, `StringEndsWith`: `work_fuel(min(len, prefix_len))`.
//!   - `StringContains`, `StringSplit`, `StringReplace`: `work_fuel(len + pattern_len)`.
//! - `ListContains`: the structural `Eq` cost for every element compared, stopping at the
//!   first match.
//! - `MapGetOpt`, `MapContainsKey`: `map_lookup_fuel(len, key_bytes)`.
//!
//! All other builtins (scalar math, length queries, `Option`/`Result` helpers) cost only
//! the base dispatch fuel.
//!
//! # v0.2 additions (builtin table version 2)
//!
//! - `ListSort`: `sort_fuel(len, total_string_bytes)`; `ListSortByKeys`:
//!   `sort_fuel(len, total_key_string_bytes)`. Both are stable and sort `Int` and `Float`
//!   numerically and `String` by unsigned UTF-8 bytes.
//! - `ListFirst`, `ListLast`: no extra fuel beyond the `Some(..)` allocation.
//! - `StringStripPrefix`, `StringStripSuffix`: `work_fuel(affix_len)`.
//! - `StringFind`: `work_fuel(haystack_len)`; returns the byte offset of the first match.
//! - `StringLines`: `work_fuel(len)`; splits like Rust `str::lines` (`\n` or `\r\n`).
//! - `StringMatchesGlob`: `glob_fuel(pattern_len, text_len)`. The matcher is a
//!   Thompson-style state-set simulation over pattern tokens, so it never backtracks.
//! - `StringSha256`: `sha256_fuel(len)`; returns 64 lowercase hex digits.

use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use morrow_bytecode::{BuiltinId, Program};
use morrow_core::costs::{
    alloc_fuel, glob_fuel, list_logical_bytes, map_lookup_fuel, sha256_fuel, sort_fuel,
    string_logical_bytes, work_fuel,
};
use morrow_core::sha256::sha256_hex;
use morrow_core::{
    OPTION_TYPE_ID, RESULT_TYPE_ID, TrapKind, canonicalize_float, format_float_canonical,
};

use crate::heap::{Heap, HeapObj, Value};

// ---------------------------------------------------------------------------------------
// Allocation and ownership helpers
// ---------------------------------------------------------------------------------------

pub(crate) fn len_u64(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// Check that allocating `bytes` logical bytes is affordable without changing any counters.
///
/// On failure the exact charge an allocation would have made is applied to the real meter
/// (fuel first, then memory), so counters match an attempted `Heap::alloc`.
pub(crate) fn ensure_alloc(heap: &mut Heap, bytes: u64) -> Result<(), TrapKind> {
    let mut probe = heap.meter;
    let probed = probe
        .charge_fuel(alloc_fuel(bytes))
        .and_then(|()| probe.reserve_mem(bytes));
    if let Err(kind) = probed {
        heap.meter.charge_fuel(alloc_fuel(bytes))?;
        heap.meter.reserve_mem(bytes)?;
        // The probe ran on an identical copy, so the real reservation cannot succeed; undo it
        // defensively if it somehow did.
        heap.meter.release_mem(bytes);
        return Err(kind);
    }
    Ok(())
}

/// Release every value in `vals`.
pub(crate) fn release_all(heap: &mut Heap, vals: &[Value]) {
    for &v in vals {
        heap.release(v);
    }
}

fn release_children(heap: &mut Heap, obj: HeapObj) {
    match obj {
        HeapObj::String(_) => {}
        HeapObj::List(items)
        | HeapObj::Record { fields: items, .. }
        | HeapObj::Variant { fields: items, .. } => release_all(heap, &items),
        HeapObj::Map(entries) => {
            for (k, v) in entries {
                heap.release(k);
                heap.release(v);
            }
        }
    }
}

/// Allocate `obj`, which owns its children. If the allocation is not affordable, the
/// children are released before the trap is returned.
pub(crate) fn alloc_owning(heap: &mut Heap, obj: HeapObj) -> Result<Value, TrapKind> {
    let bytes = obj.logical_bytes();
    if let Err(kind) = heap.charge_allocation(bytes) {
        release_children(heap, obj);
        return Err(kind);
    }
    heap.insert_charged(obj, bytes)
}

/// Retain every value in `vals`, rolling back on failure.
pub(crate) fn retain_all(heap: &mut Heap, vals: &[Value]) -> Result<(), TrapKind> {
    for (i, &v) in vals.iter().enumerate() {
        if let Err(kind) = heap.retain(v) {
            release_all(heap, vals.get(..i).unwrap_or(&[]));
            return Err(kind);
        }
    }
    Ok(())
}

/// Allocate a list sharing (retaining) the given borrowed elements after `ensure_alloc`
/// has already verified the list's allocation budget.
fn alloc_list_retaining_checked(heap: &mut Heap, items: Vec<Value>) -> Result<Value, TrapKind> {
    retain_all(heap, &items)?;
    alloc_owning(heap, HeapObj::List(items))
}

/// Allocate a list sharing (retaining) the given borrowed elements.
fn alloc_list_retaining(heap: &mut Heap, items: Vec<Value>) -> Result<Value, TrapKind> {
    ensure_alloc(heap, list_logical_bytes(len_u64(items.len())))?;
    alloc_list_retaining_checked(heap, items)
}

/// `Option::None`.
pub(crate) const fn none() -> Value {
    Value::EmptyVariant {
        type_id: OPTION_TYPE_ID.0,
        variant_idx: 0,
    }
}

/// `Option::Some(v)` taking ownership of `v` (released if the wrapper cannot be allocated).
pub(crate) fn some_owned(heap: &mut Heap, v: Value) -> Result<Value, TrapKind> {
    alloc_owning(
        heap,
        HeapObj::Variant {
            type_id: OPTION_TYPE_ID.0,
            variant_idx: 1,
            fields: alloc::vec![v],
        },
    )
}

/// Allocate a runtime string, checking the budget before copying any bytes.
pub(crate) fn new_string(heap: &mut Heap, s: &str) -> Result<Value, TrapKind> {
    ensure_alloc(heap, string_logical_bytes(len_u64(s.len())))?;
    heap.alloc_string(String::from(s))
}

// ---------------------------------------------------------------------------------------
// Typed value access
// ---------------------------------------------------------------------------------------

pub(crate) const fn heap_idx(v: Value) -> Result<u32, TrapKind> {
    match v {
        Value::HeapRef(idx) => Ok(idx),
        _ => Err(TrapKind::BadBytecode),
    }
}

pub(crate) fn list_items(heap: &Heap, v: Value) -> Result<&[Value], TrapKind> {
    match heap.get(heap_idx(v)?)? {
        HeapObj::List(items) => Ok(items),
        _ => Err(TrapKind::BadBytecode),
    }
}

pub(crate) fn map_entries(heap: &Heap, v: Value) -> Result<&[(Value, Value)], TrapKind> {
    match heap.get(heap_idx(v)?)? {
        HeapObj::Map(entries) => Ok(entries),
        _ => Err(TrapKind::BadBytecode),
    }
}

pub(crate) fn record_fields(heap: &Heap, v: Value) -> Result<&[Value], TrapKind> {
    match heap.get(heap_idx(v)?)? {
        HeapObj::Record { fields, .. } => Ok(fields),
        _ => Err(TrapKind::BadBytecode),
    }
}

/// `(type_id, variant_idx)` of an enum value.
pub(crate) fn variant_tag(heap: &Heap, v: Value) -> Result<(u16, u8), TrapKind> {
    match v {
        Value::EmptyVariant {
            type_id,
            variant_idx,
        } => Ok((type_id, variant_idx)),
        Value::HeapRef(idx) => match heap.get(idx)? {
            HeapObj::Variant {
                type_id,
                variant_idx,
                ..
            } => Ok((*type_id, *variant_idx)),
            _ => Err(TrapKind::BadBytecode),
        },
        _ => Err(TrapKind::BadBytecode),
    }
}

/// Payload fields of an enum value (empty for payload-free variants).
pub(crate) fn variant_fields(heap: &Heap, v: Value) -> Result<&[Value], TrapKind> {
    match v {
        Value::EmptyVariant { .. } => Ok(&[]),
        Value::HeapRef(idx) => match heap.get(idx)? {
            HeapObj::Variant { fields, .. } => Ok(fields),
            _ => Err(TrapKind::BadBytecode),
        },
        _ => Err(TrapKind::BadBytecode),
    }
}

fn is_string(heap: &Heap, v: Value) -> bool {
    match v {
        Value::ConstStr(_) => true,
        Value::HeapRef(idx) => matches!(heap.get(idx), Ok(HeapObj::String(_))),
        _ => false,
    }
}

pub(crate) fn str_len(heap: &Heap, program: &Program, v: Value) -> Result<usize, TrapKind> {
    heap.str_ref(v, program).map(str::len)
}

/// Convert a script `Int` index into a bounds-checked `usize`.
pub(crate) fn checked_index(idx: i64, len: usize) -> Option<usize> {
    usize::try_from(idx).ok().filter(|&i| i < len)
}

pub(crate) fn int_value(len: usize) -> Result<Value, TrapKind> {
    i64::try_from(len)
        .map(Value::Int)
        .map_err(|_| TrapKind::IntegerOverflow)
}

// ---------------------------------------------------------------------------------------
// Map keys
// ---------------------------------------------------------------------------------------

/// Compare two map keys: `Int` numerically, strings by unsigned UTF-8 bytes.
pub(crate) fn key_cmp(
    heap: &Heap,
    program: &Program,
    a: Value,
    b: Value,
) -> Result<Ordering, TrapKind> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Ok(x.cmp(&y)),
        (Value::Int(_), _) | (_, Value::Int(_)) => Err(TrapKind::BadBytecode),
        _ => {
            let x = heap.str_ref(a, program)?;
            let y = heap.str_ref(b, program)?;
            Ok(x.as_bytes().cmp(y.as_bytes()))
        }
    }
}

/// Binary search `entries` for `key`: `Ok(pos)` if found, `Err(insert_pos)` otherwise.
pub(crate) fn search_entries(
    heap: &Heap,
    program: &Program,
    entries: &[(Value, Value)],
    key: Value,
) -> Result<Result<usize, usize>, TrapKind> {
    let mut lo = 0usize;
    let mut hi = entries.len();
    while lo < hi {
        let mid = lo.saturating_add(hi.saturating_sub(lo) / 2);
        let (k, _) = *entries.get(mid).ok_or(TrapKind::BadBytecode)?;
        match key_cmp(heap, program, k, key)? {
            Ordering::Less => lo = mid.saturating_add(1),
            Ordering::Greater => hi = mid,
            Ordering::Equal => return Ok(Ok(mid)),
        }
    }
    Ok(Err(lo))
}

/// Byte length of a string key, or `None` for an `Int` key (fuel formula input).
pub(crate) fn key_fuel_bytes(
    heap: &Heap,
    program: &Program,
    key: Value,
) -> Result<Option<u64>, TrapKind> {
    match key {
        Value::Int(_) => Ok(None),
        _ => str_len(heap, program, key).map(|n| Some(len_u64(n))),
    }
}

// ---------------------------------------------------------------------------------------
// Structural equality
// ---------------------------------------------------------------------------------------

/// Pending children of a container pair being compared.
struct EqCursor {
    a: u32,
    b: u32,
    pos: usize,
    len: usize,
}

fn child_pair(heap: &Heap, a: u32, b: u32, pos: usize) -> Result<(Value, Value), TrapKind> {
    let pick = |idx: u32| -> Result<Value, TrapKind> {
        match heap.get(idx)? {
            HeapObj::List(items)
            | HeapObj::Record { fields: items, .. }
            | HeapObj::Variant { fields: items, .. } => {
                items.get(pos).copied().ok_or(TrapKind::BadBytecode)
            }
            HeapObj::Map(entries) => {
                let (k, v) = *entries.get(pos / 2).ok_or(TrapKind::BadBytecode)?;
                Ok(if pos.is_multiple_of(2) { k } else { v })
            }
            HeapObj::String(_) => Err(TrapKind::BadBytecode),
        }
    };
    Ok((pick(a)?, pick(b)?))
}

/// Number of comparable children if `a` and `b` are containers of the same shape, or
/// `None` if they differ at this node.
fn container_children(heap: &Heap, a: u32, b: u32) -> Result<Option<usize>, TrapKind> {
    let len = match (heap.get(a)?, heap.get(b)?) {
        (HeapObj::List(x), HeapObj::List(y)) => (x.len() == y.len()).then_some(x.len()),
        (HeapObj::Map(x), HeapObj::Map(y)) => {
            (x.len() == y.len()).then(|| x.len().saturating_mul(2))
        }
        (
            HeapObj::Record {
                type_id: ta,
                fields: x,
            },
            HeapObj::Record {
                type_id: tb,
                fields: y,
            },
        ) => (ta == tb && x.len() == y.len()).then_some(x.len()),
        (
            HeapObj::Variant {
                type_id: ta,
                variant_idx: va,
                fields: x,
            },
            HeapObj::Variant {
                type_id: tb,
                variant_idx: vb,
                fields: y,
            },
        ) => (ta == tb && va == vb && x.len() == y.len()).then_some(x.len()),
        _ => None,
    };
    Ok(len)
}

/// Visit one node pair: charge `1`, compare scalars and strings, or schedule children.
fn eq_visit(
    heap: &mut Heap,
    program: &Program,
    a: Value,
    b: Value,
    cursors: &mut Vec<EqCursor>,
) -> Result<bool, TrapKind> {
    heap.meter.charge_fuel(1)?;
    match (a, b) {
        (Value::Unit, Value::Unit) => Ok(true),
        (Value::Bool(x), Value::Bool(y)) => Ok(x == y),
        (Value::Int(x), Value::Int(y)) => Ok(x == y),
        (Value::Float(x), Value::Float(y)) => Ok(x.to_bits() == y.to_bits()),
        (
            Value::EmptyVariant {
                type_id: ta,
                variant_idx: va,
            },
            Value::EmptyVariant {
                type_id: tb,
                variant_idx: vb,
            },
        ) => Ok(ta == tb && va == vb),
        _ if is_string(heap, a) && is_string(heap, b) => {
            let min = str_len(heap, program, a)?.min(str_len(heap, program, b)?);
            heap.meter.charge_fuel(work_fuel(len_u64(min)))?;
            Ok(heap.str_ref(a, program)?.as_bytes() == heap.str_ref(b, program)?.as_bytes())
        }
        (Value::HeapRef(x), Value::HeapRef(y)) => {
            let Some(len) = container_children(heap, x, y)? else {
                return Ok(false);
            };
            if len > 0 {
                cursors.push(EqCursor {
                    a: x,
                    b: y,
                    pos: 0,
                    len,
                });
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Iterative structural equality.
///
/// Visits node pairs depth-first, left to right (map entries as key then value), charging
/// `1` per pair visited plus `work_fuel(min(len_a, len_b))` per string pair, and stops at
/// the first difference. It never short-circuits on handle identity, so fuel depends only
/// on the values.
pub(crate) fn values_equal(
    heap: &mut Heap,
    program: &Program,
    a: Value,
    b: Value,
) -> Result<bool, TrapKind> {
    let mut cursors: Vec<EqCursor> = Vec::new();
    if !eq_visit(heap, program, a, b, &mut cursors)? {
        return Ok(false);
    }
    loop {
        let Some(top) = cursors.last_mut() else {
            return Ok(true);
        };
        if top.pos >= top.len {
            cursors.pop();
            continue;
        }
        let (ca, cb, pos) = (top.a, top.b, top.pos);
        top.pos = pos.saturating_add(1);
        let (x, y) = child_pair(heap, ca, cb, pos)?;
        if !eq_visit(heap, program, x, y, &mut cursors)? {
            return Ok(false);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Deterministic IEEE 754 helpers (no libm)
// ---------------------------------------------------------------------------------------

const FRAC_MASK: u64 = 0x000F_FFFF_FFFF_FFFF;
const HIDDEN_BIT: u64 = 0x0010_0000_0000_0000;
const EXP_BIAS: u64 = 1023;
/// Biased exponent at and above which every finite `f64` is an integer.
const INTEGRAL_EXP: u64 = 1075;

const fn biased_exp(bits: u64) -> u64 {
    (bits >> 52) & 0x7FF
}

/// Exact `i64 -> f64` conversion with round-to-nearest-even.
///
/// `n = hi * 2^32 + lo` with both parts exactly representable, so the single addition
/// performs the only rounding step. A fused multiply-add would give the same result here,
/// but the spec forbids FMA contraction, so the operations stay separate.
#[allow(clippy::suboptimal_flops)]
pub(crate) fn i64_to_f64(n: i64) -> f64 {
    let hi = i32::try_from(n >> 32).unwrap_or(0);
    let lo = u32::try_from(n & 0xFFFF_FFFF).unwrap_or(0);
    f64::from(hi) * 4_294_967_296.0 + f64::from(lo)
}

/// Round toward zero. Returns `+0.0` for `|x| < 1`.
pub(crate) fn float_trunc(x: f64) -> f64 {
    let bits = x.to_bits();
    let exp = biased_exp(bits);
    if exp < EXP_BIAS {
        return 0.0;
    }
    if exp >= INTEGRAL_EXP {
        return x;
    }
    let frac_bits = u32::try_from(INTEGRAL_EXP.saturating_sub(exp)).unwrap_or(0);
    let mask = 1u64
        .checked_shl(frac_bits)
        .map_or(u64::MAX, |m| m.wrapping_sub(1));
    f64::from_bits(bits & !mask)
}

pub(crate) fn float_floor(x: f64) -> f64 {
    let t = float_trunc(x);
    if t > x { t - 1.0 } else { t }
}

pub(crate) fn float_ceil(x: f64) -> f64 {
    let t = float_trunc(x);
    if t < x { t + 1.0 } else { t }
}

/// Round half away from zero (Rust `f64::round`). `x - trunc(x)` is exact.
pub(crate) fn float_round(x: f64) -> f64 {
    let t = float_trunc(x);
    let frac = x - t;
    if frac >= 0.5 {
        t + 1.0
    } else if frac <= -0.5 {
        t - 1.0
    } else {
        t
    }
}

/// Truncate toward zero into `i64`, trapping outside `[-2^63, 2^63)`.
pub(crate) fn float_to_i64(x: f64) -> Result<i64, TrapKind> {
    if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&x) {
        return Err(TrapKind::IntegerOverflow);
    }
    let t = float_trunc(x);
    let bits = t.to_bits();
    let exp = biased_exp(bits);
    if exp < EXP_BIAS {
        return Ok(0);
    }
    let mantissa = (bits & FRAC_MASK) | HIDDEN_BIT;
    let magnitude: u64 = if exp >= INTEGRAL_EXP {
        let shift = u32::try_from(exp.saturating_sub(INTEGRAL_EXP))
            .map_err(|_| TrapKind::IntegerOverflow)?;
        mantissa
            .checked_shl(shift)
            .ok_or(TrapKind::IntegerOverflow)?
    } else {
        let shift = u32::try_from(INTEGRAL_EXP.saturating_sub(exp))
            .map_err(|_| TrapKind::IntegerOverflow)?;
        mantissa.checked_shr(shift).unwrap_or(0)
    };
    let signed = if bits >> 63 == 1 {
        i128::from(magnitude).saturating_neg()
    } else {
        i128::from(magnitude)
    };
    i64::try_from(signed).map_err(|_| TrapKind::IntegerOverflow)
}

/// Correctly rounded square root (round-to-nearest-even) using exact integer arithmetic.
///
/// Writes `x = m * 2^e` with even `e`, scales `m` by an even power of two so its integer
/// square root has at least 56 significant bits, and rounds that root to 53 bits using the
/// remainder as a sticky bit. Traps with `FloatNotFinite` for negative input.
pub(crate) fn float_sqrt(x: f64) -> Result<f64, TrapKind> {
    const OVF: TrapKind = TrapKind::FloatNotFinite;
    if x < 0.0 || !x.is_finite() {
        return Err(TrapKind::FloatNotFinite);
    }
    if x == 0.0 {
        return Ok(0.0);
    }
    let bits = x.to_bits();
    let exp = biased_exp(bits);
    let frac = bits & FRAC_MASK;
    let (mut m, mut e): (u128, i64) = if exp == 0 {
        (u128::from(frac), -1074)
    } else {
        let biased = i64::try_from(exp).map_err(|_| OVF)?;
        (
            u128::from(frac | HIDDEN_BIT),
            biased.checked_sub(1075).ok_or(OVF)?,
        )
    };
    if e.rem_euclid(2) != 0 {
        m = m.checked_shl(1).ok_or(OVF)?;
        e = e.checked_sub(1).ok_or(OVF)?;
    }
    let bit_len = 128u32.saturating_sub(m.leading_zeros());
    let mut scale = 112u32.checked_sub(bit_len).ok_or(OVF)?;
    if scale % 2 != 0 {
        scale = scale.checked_add(1).ok_or(OVF)?;
    }
    let scaled = m.checked_shl(scale).ok_or(OVF)?;
    let root = scaled.isqrt();
    let sticky = root.checked_mul(root).ok_or(OVF)? != scaled;
    let root_bits = 128u32.saturating_sub(root.leading_zeros());
    let shift = root_bits.checked_sub(53).ok_or(OVF)?;
    let mut keep = root.checked_shr(shift).ok_or(OVF)?;
    let low_mask = 1u128
        .checked_shl(shift)
        .ok_or(OVF)?
        .checked_sub(1)
        .ok_or(OVF)?;
    let rem = root & low_mask;
    let half = 1u128
        .checked_shl(shift.checked_sub(1).ok_or(OVF)?)
        .ok_or(OVF)?;
    let round_up = rem > half || (rem == half && (sticky || keep & 1 == 1));
    let half_scale = i64::from(scale).checked_div(2).ok_or(OVF)?;
    let mut exp2 = e
        .checked_div(2)
        .ok_or(OVF)?
        .checked_sub(half_scale)
        .ok_or(OVF)?
        .checked_add(i64::from(shift))
        .ok_or(OVF)?;
    if round_up {
        keep = keep.checked_add(1).ok_or(OVF)?;
        if keep == 1u128 << 53 {
            keep >>= 1;
            exp2 = exp2.checked_add(1).ok_or(OVF)?;
        }
    }
    let biased_out = exp2.checked_add(52 + 1023).ok_or(OVF)?;
    let biased_out = u64::try_from(biased_out).map_err(|_| OVF)?;
    if biased_out == 0 || biased_out >= 0x7FF {
        return Err(OVF);
    }
    let keep = u64::try_from(keep).map_err(|_| OVF)?;
    Ok(f64::from_bits((biased_out << 52) | (keep & FRAC_MASK)))
}

/// ASCII whitespace for `String.trim`: space, tab, LF, CR, vertical tab, form feed.
const fn is_trim_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0B' | '\x0C')
}

// ---------------------------------------------------------------------------------------
// Builtin dispatch
// ---------------------------------------------------------------------------------------

/// Result of a builtin plus which argument (if any) was moved into it.
struct Out {
    value: Value,
    moved: Option<usize>,
}

impl Out {
    const fn fresh(value: Value) -> Self {
        Self { value, moved: None }
    }

    const fn moved(value: Value, arg: usize) -> Self {
        Self {
            value,
            moved: Some(arg),
        }
    }
}

fn arg(args: &[Value], i: usize) -> Result<Value, TrapKind> {
    args.get(i).copied().ok_or(TrapKind::BadBytecode)
}

fn int_arg(args: &[Value], i: usize) -> Result<i64, TrapKind> {
    match arg(args, i)? {
        Value::Int(n) => Ok(n),
        _ => Err(TrapKind::BadBytecode),
    }
}

fn float_arg(args: &[Value], i: usize) -> Result<f64, TrapKind> {
    match arg(args, i)? {
        Value::Float(f) => Ok(f),
        _ => Err(TrapKind::BadBytecode),
    }
}

fn bool_arg(args: &[Value], i: usize) -> Result<bool, TrapKind> {
    match arg(args, i)? {
        Value::Bool(b) => Ok(b),
        _ => Err(TrapKind::BadBytecode),
    }
}

fn str_arg<'a>(
    heap: &'a Heap,
    program: &'a Program,
    args: &[Value],
    i: usize,
) -> Result<&'a str, TrapKind> {
    heap.str_ref(arg(args, i)?, program)
}

fn float_out(f: f64) -> Result<Out, TrapKind> {
    canonicalize_float(f).map(|f| Out::fresh(Value::Float(f)))
}

/// Execute a built-in method call, charging fuel and memory before work.
/// Consumes (takes ownership of) all values in `args` and returns one owned `Value`.
///
/// Every argument is released exactly once on both the success and the trap path, except
/// an argument that is passed through as the result.
pub fn call_builtin(
    id: BuiltinId,
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
) -> Result<Value, TrapKind> {
    let arity = usize::try_from(id.arity()).unwrap_or(usize::MAX);
    let outcome = if args.len() == arity {
        dispatch(id, program, heap, args)
    } else {
        Err(TrapKind::BadBytecode)
    };
    match outcome {
        Ok(out) => {
            for (i, &a) in args.iter().enumerate() {
                if out.moved != Some(i) {
                    heap.release(a);
                }
            }
            Ok(out.value)
        }
        Err(kind) => {
            release_all(heap, args);
            Err(kind)
        }
    }
}

fn dispatch(
    id: BuiltinId,
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
) -> Result<Out, TrapKind> {
    match id {
        BuiltinId::IntToString
        | BuiltinId::IntToFloat
        | BuiltinId::IntAbs
        | BuiltinId::IntMin
        | BuiltinId::IntMax
        | BuiltinId::FloatToString
        | BuiltinId::FloatToInt
        | BuiltinId::FloatAbs
        | BuiltinId::FloatFloor
        | BuiltinId::FloatCeil
        | BuiltinId::FloatRound
        | BuiltinId::FloatTrunc
        | BuiltinId::FloatSqrt
        | BuiltinId::BoolToString => scalar_builtin(id, heap, args),
        BuiltinId::StringByteLen
        | BuiltinId::StringCharLen
        | BuiltinId::StringIsEmpty
        | BuiltinId::StringStartsWith
        | BuiltinId::StringEndsWith
        | BuiltinId::StringContains
        | BuiltinId::StringSlice
        | BuiltinId::StringSplit
        | BuiltinId::StringTrim
        | BuiltinId::StringToAsciiLower
        | BuiltinId::StringToAsciiUpper
        | BuiltinId::StringReplace
        | BuiltinId::StringParseInt
        | BuiltinId::StringParseFloat => string_builtin(id, program, heap, args),
        BuiltinId::ListIsEmpty
        | BuiltinId::ListGetOpt
        | BuiltinId::ListSlice
        | BuiltinId::ListConcat
        | BuiltinId::ListContains
        | BuiltinId::ListReverse
        | BuiltinId::ListJoin => list_builtin(id, program, heap, args),
        BuiltinId::MapIsEmpty
        | BuiltinId::MapGetOpt
        | BuiltinId::MapContainsKey
        | BuiltinId::MapKeys
        | BuiltinId::MapValues => map_builtin(id, program, heap, args),
        BuiltinId::OptionIsSome
        | BuiltinId::OptionIsNone
        | BuiltinId::OptionUnwrapOr
        | BuiltinId::ResultIsOk
        | BuiltinId::ResultIsErr
        | BuiltinId::ResultUnwrapOr => sum_builtin(id, heap, args),
        BuiltinId::ListSort
        | BuiltinId::ListSortByKeys
        | BuiltinId::ListFirst
        | BuiltinId::ListLast
        | BuiltinId::StringStripPrefix
        | BuiltinId::StringStripSuffix
        | BuiltinId::StringFind
        | BuiltinId::StringLines
        | BuiltinId::StringMatchesGlob
        | BuiltinId::StringSha256
        | BuiltinId::StringBytes
        | BuiltinId::StringChars
        | BuiltinId::ListToUtf8
        | BuiltinId::ListSha256
        | BuiltinId::ListUnique
        | BuiltinId::ListChunk
        | BuiltinId::MapMerge
        | BuiltinId::RegexIsMatch
        | BuiltinId::RegexFind => v02_builtin(id, program, heap, args),
        BuiltinId::FormatDebug | BuiltinId::FormatSpec => {
            crate::format_builtin::dispatch(id, program, heap, args).map(Out::fresh)
        }
    }
}

fn scalar_builtin(id: BuiltinId, heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    match id {
        BuiltinId::IntToString => {
            let s = alloc::format!("{}", int_arg(args, 0)?);
            new_string(heap, &s).map(Out::fresh)
        }
        BuiltinId::IntToFloat => float_out(i64_to_f64(int_arg(args, 0)?)),
        BuiltinId::IntAbs => int_arg(args, 0)?
            .checked_abs()
            .map(|n| Out::fresh(Value::Int(n)))
            .ok_or(TrapKind::IntegerOverflow),
        BuiltinId::IntMin => Ok(Out::fresh(Value::Int(
            int_arg(args, 0)?.min(int_arg(args, 1)?),
        ))),
        BuiltinId::IntMax => Ok(Out::fresh(Value::Int(
            int_arg(args, 0)?.max(int_arg(args, 1)?),
        ))),
        BuiltinId::FloatToString => {
            let s = format_float_canonical(float_arg(args, 0)?);
            new_string(heap, &s).map(Out::fresh)
        }
        BuiltinId::FloatToInt => {
            float_to_i64(float_arg(args, 0)?).map(|n| Out::fresh(Value::Int(n)))
        }
        BuiltinId::FloatAbs => float_out(float_arg(args, 0)?.abs()),
        BuiltinId::FloatFloor => float_out(float_floor(float_arg(args, 0)?)),
        BuiltinId::FloatCeil => float_out(float_ceil(float_arg(args, 0)?)),
        BuiltinId::FloatRound => float_out(float_round(float_arg(args, 0)?)),
        BuiltinId::FloatTrunc => float_out(float_trunc(float_arg(args, 0)?)),
        BuiltinId::FloatSqrt => float_out(float_sqrt(float_arg(args, 0)?)?),
        BuiltinId::BoolToString => {
            let s = if bool_arg(args, 0)? { "true" } else { "false" };
            new_string(heap, s).map(Out::fresh)
        }
        _ => Err(TrapKind::BadBytecode),
    }
}

fn string_builtin(
    id: BuiltinId,
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
) -> Result<Out, TrapKind> {
    let len = str_len(heap, program, arg(args, 0)?)?;
    match id {
        BuiltinId::StringByteLen => int_value(len).map(Out::fresh),
        BuiltinId::StringCharLen => {
            heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
            int_value(str_arg(heap, program, args, 0)?.chars().count()).map(Out::fresh)
        }
        BuiltinId::StringIsEmpty => Ok(Out::fresh(Value::Bool(len == 0))),
        BuiltinId::StringStartsWith | BuiltinId::StringEndsWith => {
            let other = str_len(heap, program, arg(args, 1)?)?;
            heap.meter.charge_fuel(work_fuel(len_u64(len.min(other))))?;
            let s = str_arg(heap, program, args, 0)?;
            let p = str_arg(heap, program, args, 1)?;
            let hit = if id == BuiltinId::StringStartsWith {
                s.as_bytes().starts_with(p.as_bytes())
            } else {
                s.as_bytes().ends_with(p.as_bytes())
            };
            Ok(Out::fresh(Value::Bool(hit)))
        }
        BuiltinId::StringContains => {
            let other = str_len(heap, program, arg(args, 1)?)?;
            heap.meter
                .charge_fuel(work_fuel(len_u64(len.saturating_add(other))))?;
            let s = str_arg(heap, program, args, 0)?;
            let p = str_arg(heap, program, args, 1)?;
            Ok(Out::fresh(Value::Bool(s.contains(p))))
        }
        BuiltinId::StringSlice => string_slice(program, heap, args, len),
        BuiltinId::StringSplit => string_split(program, heap, args, len),
        BuiltinId::StringTrim => {
            heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
            let s = str_arg(heap, program, args, 0)?;
            let trimmed = s.trim_matches(is_trim_ws);
            let out = String::from(trimmed);
            new_string(heap, &out).map(Out::fresh)
        }
        BuiltinId::StringToAsciiLower | BuiltinId::StringToAsciiUpper => {
            heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
            ensure_alloc(heap, string_logical_bytes(len_u64(len)))?;
            let s = str_arg(heap, program, args, 0)?;
            let out = if id == BuiltinId::StringToAsciiLower {
                s.to_ascii_lowercase()
            } else {
                s.to_ascii_uppercase()
            };
            heap.alloc_string(out).map(Out::fresh)
        }
        BuiltinId::StringReplace => string_replace(program, heap, args, len),
        BuiltinId::StringParseInt => {
            heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
            let Ok(n) = str_arg(heap, program, args, 0)?.parse::<i64>() else {
                return Ok(Out::fresh(none()));
            };
            some_owned(heap, Value::Int(n)).map(Out::fresh)
        }
        BuiltinId::StringParseFloat => {
            heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
            let parsed = str_arg(heap, program, args, 0)?
                .parse::<f64>()
                .ok()
                .and_then(|f| canonicalize_float(f).ok());
            let Some(f) = parsed else {
                return Ok(Out::fresh(none()));
            };
            some_owned(heap, Value::Float(f)).map(Out::fresh)
        }
        _ => Err(TrapKind::BadBytecode),
    }
}

fn string_slice(
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
    len: usize,
) -> Result<Out, TrapKind> {
    let lo = int_arg(args, 1)?;
    let hi = int_arg(args, 2)?;
    let (Ok(lo), Ok(hi)) = (usize::try_from(lo), usize::try_from(hi)) else {
        return Ok(Out::fresh(none()));
    };
    if hi < lo || hi > len {
        return Ok(Out::fresh(none()));
    }
    let s = str_arg(heap, program, args, 0)?;
    let Some(piece) = s.get(lo..hi) else {
        return Ok(Out::fresh(none()));
    };
    let piece = String::from(piece);
    let v = new_string(heap, &piece)?;
    some_owned(heap, v).map(Out::fresh)
}

/// Byte ranges of the pieces produced by Rust's `str::split(sep)`.
fn split_ranges(s: &str, sep: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (pos, m) in s.match_indices(sep) {
        out.push((start, pos));
        start = pos.saturating_add(m.len());
    }
    out.push((start, s.len()));
    out
}

fn string_split(
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
    len: usize,
) -> Result<Out, TrapKind> {
    let sep_len = str_len(heap, program, arg(args, 1)?)?;
    heap.meter
        .charge_fuel(work_fuel(len_u64(len.saturating_add(sep_len))))?;
    let ranges = split_ranges(
        str_arg(heap, program, args, 0)?,
        str_arg(heap, program, args, 1)?,
    );
    let mut pieces: Vec<Value> = Vec::with_capacity(ranges.len());
    for (lo, hi) in ranges {
        let piece = str_arg(heap, program, args, 0)
            .and_then(|s| s.get(lo..hi).map(String::from).ok_or(TrapKind::BadBytecode))
            .and_then(|piece| new_string(heap, &piece));
        match piece {
            Ok(v) => pieces.push(v),
            Err(kind) => {
                release_all(heap, &pieces);
                return Err(kind);
            }
        }
    }
    alloc_owning(heap, HeapObj::List(pieces)).map(Out::fresh)
}

fn string_replace(
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
    len: usize,
) -> Result<Out, TrapKind> {
    let from_len = str_len(heap, program, arg(args, 1)?)?;
    let to_len = str_len(heap, program, arg(args, 2)?)?;
    heap.meter
        .charge_fuel(work_fuel(len_u64(len.saturating_add(from_len))))?;
    let s = str_arg(heap, program, args, 0)?;
    let from = str_arg(heap, program, args, 1)?;
    let count = s.matches(from).count();
    let removed = count.checked_mul(from_len).ok_or(TrapKind::OutOfMemory)?;
    let added = count.checked_mul(to_len).ok_or(TrapKind::OutOfMemory)?;
    let out_len = len
        .checked_sub(removed)
        .and_then(|n| n.checked_add(added))
        .ok_or(TrapKind::OutOfMemory)?;
    ensure_alloc(heap, string_logical_bytes(len_u64(out_len)))?;
    let s = str_arg(heap, program, args, 0)?;
    let from = str_arg(heap, program, args, 1)?;
    let to = str_arg(heap, program, args, 2)?;
    let out = s.replace(from, to);
    heap.alloc_string(out).map(Out::fresh)
}

fn list_builtin(
    id: BuiltinId,
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
) -> Result<Out, TrapKind> {
    let list = arg(args, 0)?;
    let len = list_items(heap, list)?.len();
    match id {
        BuiltinId::ListIsEmpty => Ok(Out::fresh(Value::Bool(len == 0))),
        BuiltinId::ListGetOpt => {
            let Some(i) = checked_index(int_arg(args, 1)?, len) else {
                return Ok(Out::fresh(none()));
            };
            let elem = *list_items(heap, list)?
                .get(i)
                .ok_or(TrapKind::BadBytecode)?;
            heap.retain(elem)?;
            some_owned(heap, elem).map(Out::fresh)
        }
        BuiltinId::ListSlice => {
            // Clamp both bounds into `0..=len`; an inverted range yields an empty list.
            let clamp = |n: i64| usize::try_from(n.max(0)).map_or(len, |n| n.min(len));
            let lo = clamp(int_arg(args, 1)?);
            let hi = clamp(int_arg(args, 2)?).max(lo);
            let items = list_items(heap, list)?
                .get(lo..hi)
                .ok_or(TrapKind::BadBytecode)?
                .to_vec();
            alloc_list_retaining(heap, items).map(Out::fresh)
        }
        BuiltinId::ListConcat => {
            let other = arg(args, 1)?;
            let total = len.saturating_add(list_items(heap, other)?.len());
            ensure_alloc(heap, list_logical_bytes(len_u64(total)))?;
            let mut items = Vec::with_capacity(total);
            items.extend_from_slice(list_items(heap, list)?);
            items.extend_from_slice(list_items(heap, other)?);
            alloc_list_retaining(heap, items).map(Out::fresh)
        }
        BuiltinId::ListContains => {
            let needle = arg(args, 1)?;
            for i in 0..len {
                let elem = *list_items(heap, list)?
                    .get(i)
                    .ok_or(TrapKind::BadBytecode)?;
                if values_equal(heap, program, elem, needle)? {
                    return Ok(Out::fresh(Value::Bool(true)));
                }
            }
            Ok(Out::fresh(Value::Bool(false)))
        }
        BuiltinId::ListReverse => {
            ensure_alloc(heap, list_logical_bytes(len_u64(len)))?;
            let items: Vec<Value> = list_items(heap, list)?.iter().rev().copied().collect();
            alloc_list_retaining(heap, items).map(Out::fresh)
        }
        BuiltinId::ListJoin => list_join(program, heap, args),
        _ => Err(TrapKind::BadBytecode),
    }
}

fn list_join(program: &Program, heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let items = list_items(heap, arg(args, 0)?)?;
    let sep = str_arg(heap, program, args, 1)?;
    let mut total = sep
        .len()
        .checked_mul(items.len().saturating_sub(1))
        .ok_or(TrapKind::OutOfMemory)?;
    for &item in items {
        total = total
            .checked_add(str_len(heap, program, item)?)
            .ok_or(TrapKind::OutOfMemory)?;
    }
    ensure_alloc(heap, string_logical_bytes(len_u64(total)))?;
    let items = list_items(heap, arg(args, 0)?)?;
    let sep = str_arg(heap, program, args, 1)?;
    let mut out = String::with_capacity(total);
    for (i, &item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(sep);
        }
        out.push_str(heap.str_ref(item, program)?);
    }
    heap.alloc_string(out).map(Out::fresh)
}

fn map_builtin(
    id: BuiltinId,
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
) -> Result<Out, TrapKind> {
    let map = arg(args, 0)?;
    let len = map_entries(heap, map)?.len();
    match id {
        BuiltinId::MapIsEmpty => Ok(Out::fresh(Value::Bool(len == 0))),
        BuiltinId::MapGetOpt | BuiltinId::MapContainsKey => {
            let key = arg(args, 1)?;
            let key_bytes = key_fuel_bytes(heap, program, key)?;
            heap.meter
                .charge_fuel(map_lookup_fuel(len_u64(len), key_bytes))?;
            let entries = map_entries(heap, map)?;
            let found = search_entries(heap, program, entries, key)?;
            if id == BuiltinId::MapContainsKey {
                return Ok(Out::fresh(Value::Bool(found.is_ok())));
            }
            let Ok(pos) = found else {
                return Ok(Out::fresh(none()));
            };
            let (_, v) = *entries.get(pos).ok_or(TrapKind::BadBytecode)?;
            heap.retain(v)?;
            some_owned(heap, v).map(Out::fresh)
        }
        BuiltinId::MapKeys | BuiltinId::MapValues => {
            ensure_alloc(heap, list_logical_bytes(len_u64(len)))?;
            let entries = map_entries(heap, map)?;
            let items: Vec<Value> = if id == BuiltinId::MapKeys {
                entries.iter().map(|&(k, _)| k).collect()
            } else {
                entries.iter().map(|&(_, v)| v).collect()
            };
            alloc_list_retaining(heap, items).map(Out::fresh)
        }
        _ => Err(TrapKind::BadBytecode),
    }
}

fn sum_builtin(id: BuiltinId, heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let val = arg(args, 0)?;
    let (type_id, tag) = variant_tag(heap, val)?;
    let expected_type = match id {
        BuiltinId::OptionIsSome | BuiltinId::OptionIsNone | BuiltinId::OptionUnwrapOr => {
            OPTION_TYPE_ID.0
        }
        _ => RESULT_TYPE_ID.0,
    };
    if type_id != expected_type {
        return Err(TrapKind::BadBytecode);
    }
    match id {
        // `Some` and `Err` are variant 1; `None` and `Ok` are variant 0.
        BuiltinId::OptionIsSome | BuiltinId::ResultIsErr => Ok(Out::fresh(Value::Bool(tag == 1))),
        BuiltinId::OptionIsNone | BuiltinId::ResultIsOk => Ok(Out::fresh(Value::Bool(tag == 0))),
        BuiltinId::OptionUnwrapOr | BuiltinId::ResultUnwrapOr => {
            let has_value = if id == BuiltinId::OptionUnwrapOr {
                tag == 1
            } else {
                tag == 0
            };
            if has_value {
                let payload = *variant_fields(heap, val)?
                    .first()
                    .ok_or(TrapKind::BadBytecode)?;
                heap.retain(payload)?;
                Ok(Out::fresh(payload))
            } else {
                Ok(Out::moved(arg(args, 1)?, 1))
            }
        }
        _ => Err(TrapKind::BadBytecode),
    }
}

// ---------------------------------------------------------------------------------------
// v0.2 builtins
// ---------------------------------------------------------------------------------------

fn v02_builtin(
    id: BuiltinId,
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
) -> Result<Out, TrapKind> {
    match id {
        BuiltinId::ListSort => list_sort(program, heap, args),
        BuiltinId::ListSortByKeys => list_sort_by_keys(program, heap, args),
        BuiltinId::ListFirst | BuiltinId::ListLast => {
            let items = list_items(heap, arg(args, 0)?)?;
            let elem = if id == BuiltinId::ListFirst {
                items.first()
            } else {
                items.last()
            };
            let Some(&elem) = elem else {
                return Ok(Out::fresh(none()));
            };
            heap.retain(elem)?;
            some_owned(heap, elem).map(Out::fresh)
        }
        BuiltinId::StringStripPrefix | BuiltinId::StringStripSuffix => {
            strip_affix(program, heap, args, id == BuiltinId::StringStripPrefix)
        }
        BuiltinId::StringFind => {
            let len = str_len(heap, program, arg(args, 0)?)?;
            heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
            let hay = str_arg(heap, program, args, 0)?;
            let needle = str_arg(heap, program, args, 1)?;
            // A needle longer than the haystack cannot match; skipping keeps work linear.
            let found = if needle.len() > hay.len() {
                None
            } else {
                hay.find(needle)
            };
            match found {
                Some(pos) => {
                    let pos = int_value(pos)?;
                    some_owned(heap, pos).map(Out::fresh)
                }
                None => Ok(Out::fresh(none())),
            }
        }
        BuiltinId::StringLines => string_lines(program, heap, args),
        BuiltinId::StringMatchesGlob => {
            let text_len = str_len(heap, program, arg(args, 0)?)?;
            let pat_len = str_len(heap, program, arg(args, 1)?)?;
            heap.meter
                .charge_fuel(glob_fuel(len_u64(pat_len), len_u64(text_len)))?;
            let text = str_arg(heap, program, args, 0)?;
            let pattern = str_arg(heap, program, args, 1)?;
            Ok(Out::fresh(Value::Bool(glob_match(pattern, text))))
        }
        BuiltinId::StringSha256 => {
            let len = str_len(heap, program, arg(args, 0)?)?;
            heap.meter.charge_fuel(sha256_fuel(len_u64(len)))?;
            ensure_alloc(heap, string_logical_bytes(64))?;
            let hex = sha256_hex(str_arg(heap, program, args, 0)?.as_bytes());
            heap.alloc_string(hex).map(Out::fresh)
        }
        BuiltinId::StringBytes => string_bytes(program, heap, args),
        BuiltinId::StringChars => string_chars(program, heap, args),
        BuiltinId::ListToUtf8 => list_to_utf8(heap, args),
        BuiltinId::ListSha256 => list_sha256(heap, args),
        BuiltinId::ListUnique => list_unique(program, heap, args),
        BuiltinId::ListChunk => list_chunk(heap, args),
        BuiltinId::MapMerge => map_merge(program, heap, args),
        #[cfg(feature = "regex")]
        BuiltinId::RegexIsMatch | BuiltinId::RegexFind => regex_builtin(id, program, heap, args),
        _ => Err(TrapKind::BadBytecode),
    }
}

/// `Result` variant (`Ok` = 0, `Err` = 1) owning `v` (released if it cannot be allocated).
#[cfg(feature = "regex")]
fn result_owned(heap: &mut Heap, is_ok: bool, v: Value) -> Result<Value, TrapKind> {
    alloc_owning(
        heap,
        HeapObj::Variant {
            type_id: RESULT_TYPE_ID.0,
            variant_idx: u8::from(!is_ok),
            fields: alloc::vec![v],
        },
    )
}

/// `Regex.is_match(text, pattern) -> Result<Bool, String>` and
/// `Regex.find(text, pattern, from) -> Result<List<Int>, String>`.
///
/// An over-long pattern is rejected before any regex fuel is charged. Otherwise
/// `regex_fuel(pattern_bytes, scanned_bytes)` is charged before compiling or scanning, where
/// `find` scans from `from` (nothing when `from` is negative, past the end, or not on a char
/// boundary, which yields `Ok([])`). An invalid pattern yields `Err(message)`; a match
/// yields `Ok([start, end])` in UTF-8 byte offsets (leftmost, then longest).
#[cfg(feature = "regex")]
fn regex_builtin(
    id: BuiltinId,
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
) -> Result<Out, TrapKind> {
    use morrow_core::costs::{REGEX_MAX_PATTERN_BYTES, regex_fuel};

    let find = id == BuiltinId::RegexFind;
    let text_len = str_len(heap, program, arg(args, 0)?)?;
    let pat_len = str_len(heap, program, arg(args, 1)?)?;
    let from = if find { int_arg(args, 2)? } else { 0 };
    if pat_len > REGEX_MAX_PATTERN_BYTES {
        let msg = alloc::format!(
            "invalid regex: pattern is {pat_len} bytes, the limit is {REGEX_MAX_PATTERN_BYTES}"
        );
        let err = new_string(heap, &msg)?;
        return result_owned(heap, false, err).map(Out::fresh);
    }
    let text = str_arg(heap, program, args, 0)?;
    let start = usize::try_from(from)
        .ok()
        .filter(|&f| text.is_char_boundary(f));
    let scanned = start.map_or(0, |f| text_len.saturating_sub(f));
    heap.meter
        .charge_fuel(regex_fuel(len_u64(pat_len), len_u64(scanned)))?;
    let text = str_arg(heap, program, args, 0)?;
    let pattern = str_arg(heap, program, args, 1)?;
    let outcome = crate::regex::compile(pattern).map(|re| {
        if find {
            start.and_then(|f| re.find_at(text, f))
        } else {
            re.is_match(text).then_some((0, 0))
        }
    });
    match outcome {
        Err(msg) => {
            let err = new_string(heap, &msg)?;
            result_owned(heap, false, err).map(Out::fresh)
        }
        Ok(found) if !find => {
            result_owned(heap, true, Value::Bool(found.is_some())).map(Out::fresh)
        }
        Ok(found) => {
            let items = match found {
                Some((s, e)) => alloc::vec![int_value(s)?, int_value(e)?],
                None => Vec::new(),
            };
            let list = alloc_owning(heap, HeapObj::List(items))?;
            result_owned(heap, true, list).map(Out::fresh)
        }
    }
}

/// Element kind accepted by the sort builtins.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKind {
    Int,
    Float,
    Str,
}

/// Check that `items` share one sortable kind and return `(kind, total_string_bytes)`.
fn sort_measure(
    heap: &Heap,
    program: &Program,
    items: &[Value],
) -> Result<(Option<SortKind>, u64), TrapKind> {
    let mut kind: Option<SortKind> = None;
    let mut total = 0u64;
    for &v in items {
        let k = match v {
            Value::Int(_) => SortKind::Int,
            Value::Float(_) => SortKind::Float,
            _ => {
                total = total.saturating_add(len_u64(str_len(heap, program, v)?));
                SortKind::Str
            }
        };
        if kind.is_some_and(|prev| prev != k) {
            return Err(TrapKind::BadBytecode);
        }
        kind = Some(k);
    }
    Ok((kind, total))
}

fn list_sort(program: &Program, heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let list_val = arg(args, 0)?;
    let items = list_items(heap, list_val)?;
    let len = items.len();
    let (kind, total) = sort_measure(heap, program, items)?;
    heap.meter.charge_fuel(sort_fuel(len_u64(len), total))?;
    ensure_alloc(heap, list_logical_bytes(len_u64(len)))?;
    let sorted = match kind {
        None => Vec::new(),
        Some(SortKind::Int) => {
            let mut vals: Vec<i64> = list_items(heap, list_val)?
                .iter()
                .map(|v| match *v {
                    Value::Int(n) => n,
                    _ => 0,
                })
                .collect();
            vals.sort_unstable();
            vals.into_iter().map(Value::Int).collect()
        }
        Some(SortKind::Float) => {
            let mut vals: Vec<f64> = list_items(heap, list_val)?
                .iter()
                .map(|v| match *v {
                    Value::Float(x) => x,
                    _ => 0.0,
                })
                .collect();
            vals.sort_by(f64::total_cmp);
            vals.into_iter().map(Value::Float).collect()
        }
        Some(SortKind::Str) => {
            let mut pairs: Vec<(&str, Value)> = list_items(heap, list_val)?
                .iter()
                .map(|&v| heap.str_ref(v, program).map(|s| (s, v)))
                .collect::<Result<_, _>>()?;
            pairs.sort_by(|(a, _), (b, _)| a.as_bytes().cmp(b.as_bytes()));
            pairs.into_iter().map(|(_, v)| v).collect()
        }
    };
    alloc_list_retaining_checked(heap, sorted).map(Out::fresh)
}

fn list_sort_by_keys(program: &Program, heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let list_val = arg(args, 0)?;
    let keys_val = arg(args, 1)?;
    let len = list_items(heap, list_val)?.len();
    let keys = list_items(heap, keys_val)?;
    if keys.len() != len {
        return Err(TrapKind::BadBytecode);
    }
    let (kind, total) = sort_measure(heap, program, keys)?;
    heap.meter.charge_fuel(sort_fuel(len_u64(len), total))?;
    ensure_alloc(heap, list_logical_bytes(len_u64(len)))?;
    let items = list_items(heap, list_val)?;
    let keys = list_items(heap, keys_val)?;
    // Each scratch entry pairs a key with its original position. Breaking ties by that
    // position makes an in-place unstable sort produce exactly the stable order, without
    // the merge buffer a stable sort allocates. Integer and float entries are as large as
    // a `Value`, so gathering the result reuses the scratch allocation.
    let sorted = match kind {
        None => Vec::new(),
        Some(SortKind::Int) => {
            let mut order: Vec<(i64, usize)> = keys
                .iter()
                .enumerate()
                .map(|(i, k)| match *k {
                    Value::Int(n) => (n, i),
                    _ => (0, i),
                })
                .collect();
            order.sort_unstable();
            gather(items, order.into_iter().map(|(_, i)| i))?
        }
        Some(SortKind::Float) => {
            let mut order: Vec<(f64, usize)> = keys
                .iter()
                .enumerate()
                .map(|(i, k)| match *k {
                    Value::Float(x) => (x, i),
                    _ => (0.0, i),
                })
                .collect();
            order.sort_unstable_by(|(a, i), (b, j)| a.total_cmp(b).then(i.cmp(j)));
            gather(items, order.into_iter().map(|(_, i)| i))?
        }
        Some(SortKind::Str) => {
            let mut order: Vec<(&[u8], usize)> = keys
                .iter()
                .enumerate()
                .map(|(i, &k)| heap.str_ref(k, program).map(|s| (s.as_bytes(), i)))
                .collect::<Result<_, _>>()?;
            order.sort_unstable();
            gather(items, order.iter().map(|&(_, i)| i))?
        }
    };
    alloc_list_retaining_checked(heap, sorted).map(Out::fresh)
}

/// The elements of `items` at the positions `order` yields, in that order. Collecting
/// from a vector's `into_iter` reuses its allocation when the entry size allows.
fn gather(items: &[Value], order: impl Iterator<Item = usize>) -> Result<Vec<Value>, TrapKind> {
    order
        .map(|i| items.get(i).copied().ok_or(TrapKind::BadBytecode))
        .collect()
}

fn strip_affix(
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
    prefix: bool,
) -> Result<Out, TrapKind> {
    let affix_len = str_len(heap, program, arg(args, 1)?)?;
    heap.meter.charge_fuel(work_fuel(len_u64(affix_len)))?;
    let s = str_arg(heap, program, args, 0)?;
    let affix = str_arg(heap, program, args, 1)?;
    let range = if prefix {
        s.as_bytes()
            .starts_with(affix.as_bytes())
            .then_some((affix.len(), s.len()))
    } else {
        s.as_bytes()
            .ends_with(affix.as_bytes())
            .then_some((0, s.len().saturating_sub(affix.len())))
    };
    let Some((lo, hi)) = range else {
        return Ok(Out::fresh(none()));
    };
    ensure_alloc(heap, string_logical_bytes(len_u64(hi.saturating_sub(lo))))?;
    let rest = str_arg(heap, program, args, 0)?
        .get(lo..hi)
        .map(String::from)
        .ok_or(TrapKind::BadBytecode)?;
    let v = heap.alloc_string(rest)?;
    some_owned(heap, v).map(Out::fresh)
}

fn string_lines(program: &Program, heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let len = str_len(heap, program, arg(args, 0)?)?;
    heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
    let s = str_arg(heap, program, args, 0)?;
    let mut ranges = split_ranges(s, "\n");
    // Like `str::lines`: a trailing line ending does not start an extra empty line.
    if ranges.last().is_some_and(|&(lo, hi)| lo == hi) {
        ranges.pop();
    }
    let terminated = ranges.len().min(s.matches('\n').count());
    let mut lines: Vec<Value> = Vec::with_capacity(ranges.len());
    for (i, (lo, mut hi)) in ranges.into_iter().enumerate() {
        let piece = str_arg(heap, program, args, 0).and_then(|s| {
            // Lines ended by `\n` drop one `\r` before it (`\r\n` endings).
            if i < terminated && s.as_bytes().get(hi.wrapping_sub(1)) == Some(&b'\r') && hi > lo {
                hi = hi.saturating_sub(1);
            }
            s.get(lo..hi).map(String::from).ok_or(TrapKind::BadBytecode)
        });
        let piece = piece.and_then(|p| new_string(heap, &p));
        match piece {
            Ok(v) => lines.push(v),
            Err(kind) => {
                release_all(heap, &lines);
                return Err(kind);
            }
        }
    }
    alloc_owning(heap, HeapObj::List(lines)).map(Out::fresh)
}

// ---------------------------------------------------------------------------------------
// Glob matching
// ---------------------------------------------------------------------------------------

/// One element of a compiled glob pattern.
enum GlobTok {
    Lit(char),
    /// `?`: any single scalar except `/`.
    Any,
    /// `*`: any run of scalars except `/`.
    Star,
    /// `**` not followed by `/`: any run of scalars, including `/`.
    DoubleStar,
    /// `**/`: zero or more complete path segments (each ending in `/`).
    DoubleStarSlash,
    /// `[...]`: one scalar (never `/`) in or, if negated, not in the ranges.
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

/// Parse a `[...]` class starting after `[`. Returns `None` if it is not terminated, in
/// which case the `[` is matched literally.
fn parse_class(chars: &[char], start: usize) -> Option<(GlobTok, usize)> {
    let mut i = start;
    let negated = matches!(chars.get(i), Some('!' | '^'));
    if negated {
        i = i.saturating_add(1);
    }
    let mut ranges = Vec::new();
    let mut first = true;
    loop {
        let mut c = *chars.get(i)?;
        if c == ']' && !first {
            return Some((GlobTok::Class { negated, ranges }, i.saturating_add(1)));
        }
        first = false;
        if c == '\\' {
            i = i.saturating_add(1);
            c = *chars.get(i)?;
        }
        i = i.saturating_add(1);
        let is_range =
            chars.get(i) == Some(&'-') && chars.get(i.saturating_add(1)).is_some_and(|&n| n != ']');
        let hi = if is_range {
            i = i.saturating_add(1);
            let mut end = *chars.get(i)?;
            if end == '\\' {
                i = i.saturating_add(1);
                end = *chars.get(i)?;
            }
            i = i.saturating_add(1);
            end
        } else {
            c
        };
        ranges.push((c, hi));
    }
}

fn compile_glob(pattern: &str) -> Vec<GlobTok> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0usize;
    while let Some(&c) = chars.get(i) {
        i = i.saturating_add(1);
        match c {
            '*' => {
                if chars.get(i) == Some(&'*') {
                    i = i.saturating_add(1);
                    // Collapse runs like `***` into one `**`.
                    while chars.get(i) == Some(&'*') {
                        i = i.saturating_add(1);
                    }
                    if chars.get(i) == Some(&'/') {
                        i = i.saturating_add(1);
                        toks.push(GlobTok::DoubleStarSlash);
                    } else {
                        toks.push(GlobTok::DoubleStar);
                    }
                } else {
                    toks.push(GlobTok::Star);
                }
            }
            '?' => toks.push(GlobTok::Any),
            '[' => {
                if let Some((tok, next)) = parse_class(&chars, i) {
                    toks.push(tok);
                    i = next;
                } else {
                    toks.push(GlobTok::Lit('['));
                }
            }
            '\\' => {
                if let Some(&escaped) = chars.get(i) {
                    i = i.saturating_add(1);
                    toks.push(GlobTok::Lit(escaped));
                } else {
                    toks.push(GlobTok::Lit('\\'));
                }
            }
            _ => toks.push(GlobTok::Lit(c)),
        }
    }
    toks
}

/// Add states reachable from active states without consuming input (`*`, `**`, `**/` may
/// all match the empty string).
fn glob_closure(toks: &[GlobTok], states: &mut [bool]) {
    for (j, tok) in toks.iter().enumerate() {
        let active = states.get(j).copied().unwrap_or(false);
        if active
            && matches!(
                tok,
                GlobTok::Star | GlobTok::DoubleStar | GlobTok::DoubleStarSlash
            )
            && let Some(next) = states.get_mut(j.saturating_add(1))
        {
            *next = true;
        }
    }
}

/// Whether `b` is a glob metacharacter (`*`, `?`, `[`, `\`).
const fn is_glob_meta(b: u8) -> bool {
    matches!(b, b'*' | b'?' | b'[' | b'\\')
}

/// Deterministic glob match in `O(pattern_len * text_len)` time without recursion or
/// backtracking.
pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    // Single-pass zero-allocation fast paths for plain literals and `prefix*+suffix` globs.
    let pat = pattern.as_bytes();
    let haystack = text.as_bytes();
    let first_meta = pat.iter().position(|&b| is_glob_meta(b));
    let Some(meta_pos) = first_meta else {
        return pat == haystack;
    };
    if pat.get(meta_pos) == Some(&b'*')
        && let Some(prefix) = pat.get(..meta_pos)
    {
        let mut after_pos = meta_pos.saturating_add(1);
        while pat.get(after_pos) == Some(&b'*') {
            after_pos = after_pos.saturating_add(1);
        }
        let stars = after_pos.saturating_sub(meta_pos);
        if let Some(suffix) = pat.get(after_pos..) {
            if suffix.is_empty() {
                if stars >= 2 {
                    return haystack.starts_with(prefix);
                }
                return haystack
                    .strip_prefix(prefix)
                    .is_some_and(|tail| !tail.contains(&b'/'));
            }
            if !(suffix.iter().any(|&b| is_glob_meta(b))
                || (stars >= 2 && suffix.first() == Some(&b'/')))
            {
                if stars >= 2 {
                    return haystack.len() >= prefix.len().saturating_add(suffix.len())
                        && haystack.starts_with(prefix)
                        && haystack.ends_with(suffix);
                }
                return haystack
                    .strip_prefix(prefix)
                    .and_then(|tail| tail.strip_suffix(suffix))
                    .is_some_and(|mid| !mid.contains(&b'/'));
            }
        }
    }

    let toks = compile_glob(pattern);
    let n = toks.len().saturating_add(1);
    let mut cur = alloc::vec![false; n];
    let mut next = alloc::vec![false; n];
    if let Some(first) = cur.first_mut() {
        *first = true;
    }
    glob_closure(&toks, &mut cur);
    for c in text.chars() {
        next.fill(false);
        let mut any = false;
        for (j, tok) in toks.iter().enumerate() {
            if !cur.get(j).copied().unwrap_or(false) {
                continue;
            }
            let after = j.saturating_add(1);
            let (stay, advance) = match tok {
                GlobTok::Lit(l) => (false, *l == c),
                GlobTok::Any => (false, c != '/'),
                GlobTok::Star => (c != '/', false),
                GlobTok::DoubleStar => (true, false),
                GlobTok::DoubleStarSlash => (true, c == '/'),
                GlobTok::Class { negated, ranges } => {
                    let hit = ranges.iter().any(|&(lo, hi)| lo <= c && c <= hi);
                    (false, c != '/' && hit != *negated)
                }
            };
            if stay && let Some(s) = next.get_mut(j) {
                *s = true;
                any = true;
            }
            if advance && let Some(s) = next.get_mut(after) {
                *s = true;
                any = true;
            }
        }
        if !any {
            return false;
        }
        glob_closure(&toks, &mut next);
        core::mem::swap(&mut cur, &mut next);
    }
    cur.last().copied().unwrap_or(false)
}

fn string_bytes(program: &Program, heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let len = str_len(heap, program, arg(args, 0)?)?;
    heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
    ensure_alloc(heap, list_logical_bytes(len_u64(len)))?;
    let bytes: Vec<Value> = str_arg(heap, program, args, 0)?
        .as_bytes()
        .iter()
        .map(|&b| Value::Int(i64::from(b)))
        .collect();
    alloc_owning(heap, HeapObj::List(bytes)).map(Out::fresh)
}

fn string_chars(program: &Program, heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let len = str_len(heap, program, arg(args, 0)?)?;
    heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
    let chars: Vec<char> = str_arg(heap, program, args, 0)?.chars().collect();
    let mut items = Vec::with_capacity(chars.len());
    for ch in chars {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        match new_string(heap, s) {
            Ok(val) => items.push(val),
            Err(kind) => {
                release_all(heap, &items);
                return Err(kind);
            }
        }
    }
    alloc_owning(heap, HeapObj::List(items)).map(Out::fresh)
}

fn list_to_utf8(heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let items = list_items(heap, arg(args, 0)?)?;
    let len = items.len();
    heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
    let mut raw = Vec::with_capacity(len);
    for &v in list_items(heap, arg(args, 0)?)? {
        let Value::Int(n) = v else {
            return Err(TrapKind::BadBytecode);
        };
        let Ok(byte) = u8::try_from(n) else {
            return Ok(Out::fresh(none()));
        };
        raw.push(byte);
    }
    let Ok(text) = String::from_utf8(raw) else {
        return Ok(Out::fresh(none()));
    };
    let s_val = new_string(heap, &text)?;
    some_owned(heap, s_val).map(Out::fresh)
}

fn list_sha256(heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let items = list_items(heap, arg(args, 0)?)?;
    let len = items.len();
    heap.meter.charge_fuel(sha256_fuel(len_u64(len)))?;
    let mut raw = Vec::with_capacity(len);
    for &v in list_items(heap, arg(args, 0)?)? {
        let Value::Int(n) = v else {
            return Err(TrapKind::BadBytecode);
        };
        let Ok(byte) = u8::try_from(n) else {
            return Ok(Out::fresh(none()));
        };
        raw.push(byte);
    }
    ensure_alloc(heap, string_logical_bytes(64))?;
    let hex = sha256_hex(&raw);
    let s_val = heap.alloc_string(hex)?;
    some_owned(heap, s_val).map(Out::fresh)
}

fn list_unique(program: &Program, heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let list = arg(args, 0)?;
    let len = list_items(heap, list)?.len();
    heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
    let mut out: Vec<Value> = Vec::new();
    for i in 0..len {
        let elem = *list_items(heap, list)?
            .get(i)
            .ok_or(TrapKind::BadBytecode)?;
        let mut seen = false;
        for &prev in &out {
            if values_equal(heap, program, prev, elem)? {
                seen = true;
                break;
            }
        }
        if !seen {
            out.push(elem);
        }
    }
    ensure_alloc(heap, list_logical_bytes(len_u64(out.len())))?;
    alloc_list_retaining(heap, out).map(Out::fresh)
}

fn list_chunk(heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let list = arg(args, 0)?;
    let size = int_arg(args, 1)?;
    let len = list_items(heap, list)?.len();
    heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
    if size <= 0 || len == 0 {
        return alloc_owning(heap, HeapObj::List(Vec::new())).map(Out::fresh);
    }
    let step = usize::try_from(size).unwrap_or(usize::MAX);
    let chunk_count = len.div_ceil(step);
    let mut chunks: Vec<Value> = Vec::with_capacity(chunk_count);
    let mut idx = 0usize;
    while idx < len {
        let end = idx.saturating_add(step).min(len);
        let slice = list_items(heap, list)?
            .get(idx..end)
            .ok_or(TrapKind::BadBytecode)?
            .to_vec();
        match alloc_list_retaining(heap, slice) {
            Ok(val) => chunks.push(val),
            Err(kind) => {
                release_all(heap, &chunks);
                return Err(kind);
            }
        }
        idx = end;
    }
    alloc_owning(heap, HeapObj::List(chunks)).map(Out::fresh)
}

fn map_merge(program: &Program, heap: &mut Heap, args: &[Value]) -> Result<Out, TrapKind> {
    let left_val = arg(args, 0)?;
    let right_val = arg(args, 1)?;
    let left_len = map_entries(heap, left_val)?.len();
    let right_len = map_entries(heap, right_val)?.len();
    heap.meter
        .charge_fuel(work_fuel(len_u64(left_len.saturating_add(right_len))))?;

    let mut merged: Vec<(Value, Value)> = Vec::with_capacity(left_len.saturating_add(right_len));
    let mut i = 0usize;
    let mut j = 0usize;
    while i < left_len && j < right_len {
        let (lk, lv) = *map_entries(heap, left_val)?
            .get(i)
            .ok_or(TrapKind::BadBytecode)?;
        let (rk, rv) = *map_entries(heap, right_val)?
            .get(j)
            .ok_or(TrapKind::BadBytecode)?;
        match key_cmp(heap, program, lk, rk)? {
            Ordering::Less => {
                merged.push((lk, lv));
                i = i.saturating_add(1);
            }
            Ordering::Greater => {
                merged.push((rk, rv));
                j = j.saturating_add(1);
            }
            Ordering::Equal => {
                merged.push((rk, rv));
                i = i.saturating_add(1);
                j = j.saturating_add(1);
            }
        }
    }
    while i < left_len {
        let entry = *map_entries(heap, left_val)?
            .get(i)
            .ok_or(TrapKind::BadBytecode)?;
        merged.push(entry);
        i = i.saturating_add(1);
    }
    while j < right_len {
        let entry = *map_entries(heap, right_val)?
            .get(j)
            .ok_or(TrapKind::BadBytecode)?;
        merged.push(entry);
        j = j.saturating_add(1);
    }

    ensure_alloc(
        heap,
        morrow_core::costs::map_logical_bytes(len_u64(merged.len())),
    )?;
    let mut retained = 0usize;
    for &(k, v) in &merged {
        if let Err(kind) = heap.retain(k) {
            for &(rk, rv) in merged.iter().take(retained) {
                heap.release(rk);
                heap.release(rv);
            }
            return Err(kind);
        }
        if let Err(kind) = heap.retain(v) {
            heap.release(k);
            for &(rk, rv) in merged.iter().take(retained) {
                heap.release(rk);
                heap.release(rv);
            }
            return Err(kind);
        }
        retained = retained.saturating_add(1);
    }
    alloc_owning(heap, HeapObj::Map(merged)).map(Out::fresh)
}
