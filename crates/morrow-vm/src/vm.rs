use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

use morrow_bytecode::{BuiltinId, ConstValue, FuncDesc, Op, Program, unpack_variant};
use morrow_core::costs::{
    alloc_fuel, frame_logical_bytes, glob_fuel, list_logical_bytes, map_logical_bytes,
    map_lookup_fuel, map_mutate_fuel, record_logical_bytes, string_logical_bytes, work_fuel,
};
use morrow_core::limits::{MAX_CALL_DEPTH, MAX_FRAME_SLOTS, MAX_RUN_MEMORY_BYTES, MAX_TRAP_FRAMES};
use morrow_core::{
    HostError, HostValue, Limits, OPTION_TYPE_ID, RESULT_TYPE_ID, RunStats, Trap, TrapFrame,
    TrapKind, TypeDef, TypeId, canonicalize_float, format_float_canonical,
};

use crate::builtins::{
    self, checked_index, ensure_alloc, int_value, key_cmp, key_fuel_bytes, len_u64, list_items,
    map_entries, none, record_fields, search_entries, some_owned, str_len, values_equal,
    variant_fields, variant_tag,
};
use crate::fast::{
    ArithStore, FastFunc, FastOp, FastPlan, IntBin, IntCmp, IntSrc, LeafPath, LoopEffect, LoopPlan,
    LoopTest, ScanPlan, StrPred, UnaryOp, ValSrc, unpack_add_store, unpack_bin_store, unpack_cmp,
    unpack_list_branch, unpack_str_pred,
};
use crate::heap::{Heap, HeapObj, Value};
use crate::host::{
    Host, HostCtx, HostReply, Outcome, PendingCall, Step, export_host_value, export_uncharged,
    import_host_value, import_host_value_owned, measure_export,
};

#[path = "json_codec.rs"]
mod json_codec;
#[cfg(feature = "snapshot")]
#[path = "snapshot.rs"]
pub mod snapshot;

const BUILTIN_STRING_BYTE_LEN: u32 = BuiltinId::StringByteLen.id();
const BUILTIN_STRING_IS_EMPTY: u32 = BuiltinId::StringIsEmpty.id();
const BUILTIN_STRING_STARTS_WITH: u32 = BuiltinId::StringStartsWith.id();
const BUILTIN_STRING_ENDS_WITH: u32 = BuiltinId::StringEndsWith.id();
const BUILTIN_STRING_MATCHES_GLOB: u32 = BuiltinId::StringMatchesGlob.id();
const BUILTIN_LIST_IS_EMPTY: u32 = BuiltinId::ListIsEmpty.id();

/// Fuel of a leaf callee's entry test (`LOAD 0; CONST k; LT_I|LE_I; JUMP_IF_*`).
const LEAF_ENTRY_FUEL: u64 = 4;
/// Fuel of the entry test plus a two-instruction return (`LOAD 0|CONST k; RET`).
const LEAF_RETURN_FUEL: u64 = 6;
/// `pc` of a leaf callee's entry branch, reported as `last_pc` after folding it.
const LEAF_ENTRY_LAST_PC: usize = 3;

/// How a guarded loop superinstruction stopped.
enum LoopRun {
    /// No iteration ran; execute the head instruction normally.
    Miss,
    /// One or more full iterations ran; execution continues at the loop head.
    AtHead,
    /// The exit test was taken.
    Exited,
}

/// How a guarded conditional-skip list scan stopped.
enum ScanRun {
    /// No skip ran and the head could not execute; run the head instruction normally.
    Miss,
    /// One or more skips ran, then stopped before finishing the next iteration; stay at head.
    AtHead,
    /// Encountered a non-skipped element and charged its branch; enter the loop body.
    EnterBody,
    /// The loop exit test was taken during scanning.
    Exited,
}

#[inline]
fn read_int_src(locals: &[Value], src: IntSrc) -> Option<i64> {
    match src {
        IntSrc::Imm(k) => Some(k),
        IntSrc::Local(s) => match locals.get(usize::from(s)) {
            Some(&Value::Int(n)) => Some(n),
            _ => None,
        },
    }
}

#[inline]
const fn cmp_int(a: i64, b: i64, cmp: IntCmp, jump_if: bool) -> bool {
    let cond = match cmp {
        IntCmp::Lt => a < b,
        IntCmp::Le => a <= b,
        IntCmp::Eq => a == b,
    };
    cond == jump_if
}

/// Fast-path equality for `Int`, `Bool`, and `String` values without touching refcounts.
/// Returns `(equal, extra_fuel)` where `extra_fuel` is the surcharge `values_equal` adds
/// beyond the `Eq` opcode's dispatch unit.
#[allow(clippy::inline_always)]
#[inline(always)]
fn eq_fast(lhs: Value, rhs: Value, heap: &Heap, program: &Program) -> Option<(bool, u64)> {
    match (lhs, rhs) {
        (Value::Int(a), Value::Int(b)) => Some((a == b, 1)),
        (Value::Bool(a), Value::Bool(b)) => Some((a == b, 1)),
        (Value::ConstStr(_) | Value::HeapRef(_), Value::ConstStr(_) | Value::HeapRef(_)) => {
            let (Ok(sa), Ok(sb)) = (heap.str_ref(lhs, program), heap.str_ref(rhs, program)) else {
                return None;
            };
            let extra = 1u64.saturating_add(work_fuel(len_u64(sa.len().min(sb.len()))));
            Some((sa.as_bytes() == sb.as_bytes(), extra))
        }
        _ => None,
    }
}

/// Fast batch path for counted `ListPush` loops over a non-heap invariant value or the
/// induction variable itself. Returns `None` if the loop is not in the canonical shape,
/// letting the per-iteration loop handle it.
fn try_loop_list_push(
    lp: &LoopPlan,
    list: u16,
    val: ValSrc,
    locals: &mut [Value],
    heap: &mut Heap,
    fuel: &mut u64,
    stop: u64,
) -> Option<LoopRun> {
    let i_slot = lp.step.dst;
    if lp.step.op != IntBin::Add
        || lp.step.a != i_slot
        || lp.test.a != i_slot
        || list == i_slot
        || matches!(lp.step.b, IntSrc::Local(s) if s == i_slot)
        || matches!(lp.test.b, IntSrc::Local(s) if s == i_slot)
    {
        return None;
    }
    let Some(&Value::Int(cur_i)) = locals.get(usize::from(i_slot)) else {
        return None;
    };
    let step_val = read_int_src(locals, lp.step.b)?;
    if step_val <= 0 {
        return None;
    }
    let limit = read_int_src(locals, lp.test.b)?;
    let Some(&Value::HeapRef(list_idx)) = locals.get(usize::from(list)) else {
        return None;
    };
    let push_indvar = matches!(val, ValSrc::Local(s) if s == i_slot);
    let const_val = if push_indvar {
        Value::Unit
    } else {
        let v = match val {
            ValSrc::Imm(v) => v,
            ValSrc::Local(s) => *locals.get(usize::from(s))?,
        };
        if v.is_heap() {
            return None;
        }
        v
    };
    if heap.rc(list_idx).ok() != Some(1) || !matches!(heap.get(list_idx), Ok(HeapObj::List(_))) {
        return None;
    }
    let elem_bytes = list_logical_bytes(1).saturating_sub(list_logical_bytes(0));
    if elem_bytes == 0 || lp.full_fuel == 0 {
        return None;
    }
    let mem_headroom = heap
        .meter
        .mem_limit()
        .saturating_sub(heap.meter.live_bytes());
    let max_mem_pushes = mem_headroom.checked_div(elem_bytes)?;
    let fuel_budget = stop.saturating_sub(*fuel);
    let step_u64 = step_val.unsigned_abs();
    let max_safe_steps = cur_i.abs_diff(i64::MAX).checked_div(step_u64)?;

    // Batch only iterations that return to the head. Leave the final
    // test (and the final inclusive push) to the ordinary loop handler.
    let span = cur_i.abs_diff(limit);
    let needed = match (lp.test_first, lp.test.cmp, lp.test.jump_if) {
        (false, IntCmp::Eq, true) if cur_i <= limit && span.checked_rem(step_u64)? == 0 => {
            span.checked_div(step_u64)?
        }
        (true, IntCmp::Lt, false) if cur_i < limit => span
            .saturating_sub(1)
            .checked_div(step_u64)?
            .checked_add(1)?,
        (true, IntCmp::Le, false) if cur_i <= limit => {
            span.checked_div(step_u64)?.checked_add(1)?
        }
        _ => return None,
    };
    let safe_iters = needed.min(max_safe_steps);
    let k = safe_iters
        .min(fuel_budget.checked_div(lp.full_fuel)?)
        .min(max_mem_pushes);
    if k == 0 {
        return None;
    }
    let count = usize::try_from(k).ok()?;
    let delta_i64 = i64::try_from(k.checked_mul(elem_bytes)?).ok()?;
    let next_i = cur_i.checked_add_unsigned(k.checked_mul(step_u64)?)?;
    let res = heap.mutate_unique(list_idx, delta_i64, |obj| match obj {
        HeapObj::List(items) => {
            if push_indvar {
                items.reserve(count);
                let mut x = cur_i;
                for _ in 0..count {
                    items.push(Value::Int(x));
                    x = x.wrapping_add(step_val);
                }
            } else {
                let new_len = items.len().saturating_add(count);
                items.resize(new_len, const_val);
            }
            Ok(())
        }
        _ => bad(),
    });
    if res.is_err() {
        return Some(LoopRun::Miss);
    }
    set_int(locals, i_slot, next_i);
    *fuel = fuel.wrapping_add(k.wrapping_mul(lp.full_fuel));
    Some(LoopRun::AtHead)
}

/// Fast strided slice path for `while j <= limit { list[j] = imm; j += stride }` loops.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn try_loop_list_set(
    lp: &LoopPlan,
    list: u16,
    idx: u16,
    val: ValSrc,
    locals: &mut [Value],
    heap: &mut Heap,
    fuel: &mut u64,
    stop: u64,
) -> Option<LoopRun> {
    if !lp.test_first
        || lp.test.jump_if
        || !matches!(lp.test.cmp, IntCmp::Lt | IntCmp::Le)
        || lp.step.op != IntBin::Add
        || lp.step.a != idx
        || lp.step.dst != idx
        || lp.test.a != idx
        || list == idx
        || matches!(lp.step.b, IntSrc::Local(s) if s == idx)
        || matches!(lp.test.b, IntSrc::Local(s) if s == idx)
    {
        return None;
    }
    let Some(&Value::Int(cur_i)) = locals.get(usize::from(idx)) else {
        return None;
    };
    let limit = read_int_src(locals, lp.test.b)?;
    let fuel_budget = stop.saturating_sub(*fuel);
    if cmp_int(cur_i, limit, lp.test.cmp, lp.test.jump_if) {
        if lp.exit_fuel <= fuel_budget {
            *fuel = fuel.wrapping_add(lp.exit_fuel);
            return Some(LoopRun::Exited);
        }
        return Some(LoopRun::Miss);
    }
    let step_val = read_int_src(locals, lp.step.b)?;
    if step_val <= 0 || cur_i < 0 || lp.full_fuel == 0 {
        return None;
    }
    let write_val = match val {
        ValSrc::Imm(v) => v,
        ValSrc::Local(s) if s != idx => *locals.get(usize::from(s))?,
        ValSrc::Local(_) => return None,
    };
    if write_val.is_heap() {
        return None;
    }
    let Some(&Value::HeapRef(list_idx)) = locals.get(usize::from(list)) else {
        return None;
    };
    let items = heap.unique_list_mut(list_idx)?;
    let start = usize::try_from(cur_i).ok()?;
    let items_len = items.len();
    if start >= items_len {
        return None;
    }
    let last_valid_i64 = i64::try_from(items_len.checked_sub(1)?).ok()?;
    let eff_limit = match lp.test.cmp {
        IntCmp::Le => limit.min(last_valid_i64),
        IntCmp::Lt => limit.checked_sub(1)?.min(last_valid_i64),
        IntCmp::Eq => return None,
    };
    if cur_i > eff_limit {
        return None;
    }
    let step_u64 = step_val.unsigned_abs();
    let step_usize = usize::try_from(step_u64).ok()?;
    let in_bounds_iters = cur_i
        .abs_diff(eff_limit)
        .checked_div(step_u64)?
        .checked_add(1)?;
    let max_safe_steps = cur_i.abs_diff(i64::MAX).checked_div(step_u64)?;
    let k = in_bounds_iters
        .min(max_safe_steps)
        .min(fuel_budget.checked_div(lp.full_fuel)?);
    if k == 0 {
        return None;
    }
    let span_elems = usize::try_from(k.checked_sub(1)?.checked_mul(step_u64)?).ok()?;
    let end = start.checked_add(span_elems)?;
    let slice = items.get_mut(start..=end)?;
    let mut done: u64 = 0;
    for slot in slice.iter_mut().step_by(step_usize) {
        if slot.is_heap() {
            break;
        }
        *slot = write_val;
        done = done.wrapping_add(1);
    }
    if done == 0 {
        return None;
    }
    let next_i = cur_i.checked_add_unsigned(done.wrapping_mul(step_u64))?;
    set_int(locals, idx, next_i);
    *fuel = fuel.wrapping_add(done.wrapping_mul(lp.full_fuel));
    if done == k
        && cmp_int(next_i, limit, lp.test.cmp, lp.test.jump_if)
        && fuel.saturating_add(lp.exit_fuel) <= stop
    {
        *fuel = fuel.wrapping_add(lp.exit_fuel);
        return Some(LoopRun::Exited);
    }
    Some(LoopRun::AtHead)
}

/// Run whole iterations of the guarded loop `lp` over a frame's `locals`, charging each
/// iteration's fuel to `fuel` only if it ends by `stop`.
///
/// Every iteration is checked in full (types, list uniqueness, bounds, memory, overflow,
/// and fuel) before it changes anything, so stopping always leaves the state exactly as
/// single-stepping would at the loop head.
#[inline(never)] // keeps the shared dispatch loop small; one call runs many iterations
fn run_loop(
    lp: &LoopPlan,
    locals: &mut [Value],
    heap: &mut Heap,
    fuel: &mut u64,
    stop: u64,
) -> LoopRun {
    match lp.effect {
        LoopEffect::ListPush { list, val } => {
            if let Some(res) = try_loop_list_push(lp, list, val, locals, heap, fuel, stop) {
                return res;
            }
        }
        LoopEffect::ListSet { list, idx, val } => {
            if let Some(res) = try_loop_list_set(lp, list, idx, val, locals, heap, fuel, stop) {
                return res;
            }
        }
        LoopEffect::None | LoopEffect::Arith(_) => {}
    }
    let mut ran = false;
    loop {
        let at_head = if ran { LoopRun::AtHead } else { LoopRun::Miss };
        let Some(it) = pure_iteration(lp, locals) else {
            return at_head;
        };
        let need = if it.exit { lp.exit_fuel } else { lp.full_fuel };
        if fuel.saturating_add(need) > stop {
            return at_head;
        }
        if !(it.exit && lp.test_first) {
            let applied = match lp.effect {
                LoopEffect::None => true,
                LoopEffect::Arith(st) => {
                    set_int(locals, st.dst, it.effect);
                    true
                }
                LoopEffect::ListSet { list, idx, val } => {
                    loop_list_set(locals, heap, list, idx, val)
                }
                LoopEffect::ListPush { list, val } => loop_list_push(locals, heap, list, val),
            };
            if !applied {
                return at_head;
            }
        }
        *fuel = fuel.wrapping_add(need);
        if it.exit {
            return LoopRun::Exited;
        }
        set_int(locals, lp.step.dst, it.step);
        ran = true;
    }
}

/// Run a guarded conditional-skip list scan over a single immutable list borrow, charging
/// exact fuel per skipped element until a non-skipped element, loop exit, or guard miss.
#[inline(never)]
fn run_scan(
    sp: &ScanPlan,
    locals: &mut [Value],
    heap: &Heap,
    fuel: &mut u64,
    stop: u64,
) -> ScanRun {
    let Some(&Value::HeapRef(list_idx)) = locals.get(usize::from(sp.list)) else {
        return ScanRun::Miss;
    };
    let Some(&Value::Int(mut i_val)) = locals.get(usize::from(sp.idx)) else {
        return ScanRun::Miss;
    };
    let Some(limit) = read_int_src(locals, sp.test.b) else {
        return ScanRun::Miss;
    };
    let Some(step_val) = read_int_src(locals, sp.step.b) else {
        return ScanRun::Miss;
    };
    let Ok(HeapObj::List(items)) = heap.get(list_idx) else {
        return ScanRun::Miss;
    };
    let mut cur_fuel = *fuel;
    let mut ran = false;
    let len = items.len();
    while let Some(&Value::Bool(b)) = checked_index(i_val, len).and_then(|k| items.get(k)) {
        if b != sp.skip_on {
            if cur_fuel.saturating_add(sp.branch_fuel) > stop {
                break;
            }
            cur_fuel = cur_fuel.wrapping_add(sp.branch_fuel);
            if ran {
                set_int(locals, sp.idx, i_val);
            }
            *fuel = cur_fuel;
            return ScanRun::EnterBody;
        }
        if sp.test_before_step {
            let exits = cmp_int(i_val, limit, sp.test.cmp, sp.test.jump_if);
            if exits {
                let need = sp.branch_fuel.saturating_add(sp.test.fuel);
                if cur_fuel.saturating_add(need) > stop {
                    break;
                }
                cur_fuel = cur_fuel.wrapping_add(need);
                if ran {
                    set_int(locals, sp.idx, i_val);
                }
                *fuel = cur_fuel;
                return ScanRun::Exited;
            }
            let Some(next_i) = i_val.checked_add(step_val) else {
                break;
            };
            if cur_fuel.saturating_add(sp.skip_full_fuel) > stop {
                break;
            }
            cur_fuel = cur_fuel.wrapping_add(sp.skip_full_fuel);
            i_val = next_i;
        } else {
            let Some(next_i) = i_val.checked_add(step_val) else {
                break;
            };
            if cur_fuel.saturating_add(sp.skip_full_fuel) > stop {
                break;
            }
            cur_fuel = cur_fuel.wrapping_add(sp.skip_full_fuel);
            i_val = next_i;
            if cmp_int(i_val, limit, sp.test.cmp, sp.test.jump_if) {
                set_int(locals, sp.idx, i_val);
                *fuel = cur_fuel;
                return ScanRun::Exited;
            }
        }
        ran = true;
    }
    if ran {
        set_int(locals, sp.idx, i_val);
        *fuel = cur_fuel;
        ScanRun::AtHead
    } else {
        ScanRun::Miss
    }
}

#[allow(clippy::inline_always)] // per-iteration body of the fused loop
#[inline(always)]
fn set_int(locals: &mut [Value], slot: u16, n: i64) {
    if let Some(dst) = locals.get_mut(usize::from(slot)) {
        *dst = Value::Int(n);
    }
}

/// The value a fused list effect stores, retained when it is a heap value.
#[allow(clippy::inline_always)] // per-iteration body of the fused loop
#[inline(always)]
fn loop_value(locals: &[Value], heap: &mut Heap, val: ValSrc) -> Option<Value> {
    let v = match val {
        ValSrc::Local(s) => *locals.get(usize::from(s))?,
        ValSrc::Imm(v) => v,
    };
    heap.retain(v).ok()?;
    Some(v)
}

/// `TAKE list; LOAD idx; <val>; LIST_SET; STORE list` on a unique list. Returns `false`,
/// with no state changed, if any guard fails.
#[allow(clippy::inline_always)] // per-iteration body of the fused loop
#[inline(always)]
fn loop_list_set(locals: &[Value], heap: &mut Heap, list: u16, idx: u16, val: ValSrc) -> bool {
    let (Some(&Value::HeapRef(list)), Some(&Value::Int(i))) =
        (locals.get(usize::from(list)), locals.get(usize::from(idx)))
    else {
        return false;
    };
    let Some(v) = loop_value(locals, heap, val) else {
        return false;
    };
    let Some(slot) = heap
        .unique_list_mut(list)
        .and_then(|items| checked_index(i, items.len()).and_then(|k| items.get_mut(k)))
    else {
        heap.release(v);
        return false;
    };
    let old = mem::replace(slot, v);
    heap.release(old);
    true
}

/// `TAKE list; <val>; LIST_PUSH; STORE list` on a unique list. Returns `false`, with no
/// state changed, if any guard (including the memory limit) fails.
#[allow(clippy::inline_always)] // per-iteration body of the fused loop
#[inline(always)]
fn loop_list_push(locals: &[Value], heap: &mut Heap, list: u16, val: ValSrc) -> bool {
    let Some(&Value::HeapRef(list)) = locals.get(usize::from(list)) else {
        return false;
    };
    let Some(v) = loop_value(locals, heap, val) else {
        return false;
    };
    if heap.unique_list_push(list, v) {
        return true;
    }
    heap.release(v);
    false
}

/// The pure part of one loop iteration: whether the test exits, the integer effect's
/// result (if the loop has one), and the step's result (when the loop continues).
struct Iteration {
    exit: bool,
    effect: i64,
    step: i64,
}

/// Evaluate a loop iteration's integer test, integer effect, and step over `locals`
/// without changing anything. `None` if an operand is not an integer, a destination holds
/// a heap value, or the arithmetic overflows.
#[allow(clippy::inline_always)] // per-iteration body of the fused loop
#[inline(always)]
fn pure_iteration(lp: &LoopPlan, locals: &[Value]) -> Option<Iteration> {
    let int_at = |slot: u16| match locals.get(usize::from(slot)) {
        Some(&Value::Int(n)) => Some(n),
        _ => None,
    };
    let plain = |slot: u16| locals.get(usize::from(slot)).is_some_and(|v| !v.is_heap());
    if lp.test_first && loop_exits(&lp.test, int_at)? {
        return Some(Iteration {
            exit: true,
            effect: 0,
            step: 0,
        });
    }
    // Reads after the effect see an integer update it made.
    let (effect, wrote) = match lp.effect {
        LoopEffect::Arith(st) => {
            if !plain(st.dst) {
                return None;
            }
            (arith_store(st, int_at)?, Some(st.dst))
        }
        LoopEffect::None | LoopEffect::ListSet { .. } | LoopEffect::ListPush { .. } => (0, None),
    };
    let after = |slot: u16| {
        if wrote == Some(slot) {
            Some(effect)
        } else {
            int_at(slot)
        }
    };
    if !lp.test_first && loop_exits(&lp.test, after)? {
        return Some(Iteration {
            exit: true,
            effect,
            step: 0,
        });
    }
    if !plain(lp.step.dst) {
        return None;
    }
    Some(Iteration {
        exit: false,
        effect,
        step: arith_store(lp.step, after)?,
    })
}

/// Whether a loop test, reading its operands through `read`, takes its branch.
#[allow(clippy::inline_always)] // per-iteration body of the fused loop
#[inline(always)]
fn loop_exits(test: &LoopTest, read: impl Fn(u16) -> Option<i64>) -> Option<bool> {
    let a = read(test.a)?;
    let b = match test.b {
        IntSrc::Local(s) => read(s)?,
        IntSrc::Imm(k) => k,
    };
    let cond = match test.cmp {
        IntCmp::Lt => a < b,
        IntCmp::Le => a <= b,
        IntCmp::Eq => a == b,
    };
    Some(cond == test.jump_if)
}

/// Result of an `ArithStore` reading its operands through `read`.
#[allow(clippy::inline_always)] // per-iteration body of the fused loop
#[inline(always)]
fn arith_store(st: ArithStore, read: impl Fn(u16) -> Option<i64>) -> Option<i64> {
    let a = read(st.a)?;
    let b = match st.b {
        IntSrc::Local(s) => read(s)?,
        IntSrc::Imm(k) => k,
    };
    match st.op {
        IntBin::Add => a.checked_add(b),
        IntBin::Sub => a.checked_sub(b),
        IntBin::Mul => a.checked_mul(b),
        _ => None,
    }
}

/// One active call frame. Locals and operand stack live in shared vectors; the frame records
/// where its segment starts.
///
/// The code range and logical frame size are immutable per function, so they are derived
/// from the function table (or the frame's own slot counts) instead of being stored here.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    pub(crate) func_idx: u32,
    /// Next instruction to execute.
    pub(crate) pc: u32,
    /// Instruction currently (or most recently) executing; reported in traps.
    pub(crate) last_pc: u32,
    /// Validated copies of the function's slot counts, kept for hot-path local and stack
    /// bounds checks (`MAX_FRAME_SLOTS = 4096`, always fits in `u16`).
    local_count: u16,
    max_stack: u16,
    pub(crate) locals_base: usize,
    pub(crate) stack_base: usize,
}

const _: () = assert!(core::mem::size_of::<Frame>() <= 32);

impl Frame {
    /// A frame for `func_idx` whose function table entry has `local_count` locals and
    /// `max_stack` operand slots.
    pub(crate) fn new(
        func_idx: u32,
        (local_count, max_stack): (u32, u32),
        locals_base: usize,
        stack_base: usize,
    ) -> Self {
        Self {
            func_idx,
            pc: 0,
            last_pc: 0,
            local_count: u16::try_from(local_count).unwrap_or(u16::MAX),
            max_stack: u16::try_from(max_stack).unwrap_or(u16::MAX),
            locals_base,
            stack_base,
        }
    }

    pub(crate) const fn new_u16(
        func_idx: u32,
        local_count: u16,
        max_stack: u16,
        locals_base: usize,
        stack_base: usize,
    ) -> Self {
        Self {
            func_idx,
            pc: 0,
            last_pc: 0,
            local_count,
            max_stack,
            locals_base,
            stack_base,
        }
    }

    /// Number of local slots.
    pub(crate) fn local_count(&self) -> usize {
        usize::from(self.local_count)
    }

    /// Operand stack capacity.
    pub(crate) fn max_stack(&self) -> usize {
        usize::from(self.max_stack)
    }

    /// Logical bytes charged for this frame.
    pub(crate) fn bytes(&self) -> u64 {
        frame_logical_bytes(u32::from(self.local_count), u32::from(self.max_stack))
    }
}

/// Index range of function `func_idx` in `Program::code` (and in a plan's ops).
fn code_range(program: &Program, func_idx: u32) -> Option<core::ops::Range<usize>> {
    let func = program.funcs.get(usize::try_from(func_idx).ok()?)?;
    let start = usize::try_from(func.code_start).ok()?;
    let end = start.checked_add(usize::try_from(func.code_len).ok()?)?;
    Some(start..end)
}

/// Like [`code_range`], reading the plan's pre-validated layout when it has one.
#[inline]
fn plan_code_range(
    plan: &FastPlan,
    program: &Program,
    func_idx: u32,
) -> Option<core::ops::Range<usize>> {
    match plan.funcs.get(usize::try_from(func_idx).ok()?) {
        Some(f) if f.is_valid() => Some(f.code_range()),
        _ => code_range(program, func_idx),
    }
}

/// Bytecode words of function `func_idx`.
fn func_code(program: &Program, func_idx: u32) -> Result<&[u32], TrapKind> {
    let func = program
        .funcs
        .get(to_usize(func_idx)?)
        .ok_or(TrapKind::BadBytecode)?;
    let start = to_usize(func.code_start)?;
    let end = start
        .checked_add(to_usize(func.code_len)?)
        .ok_or(TrapKind::BadBytecode)?;
    program.code.get(start..end).ok_or(TrapKind::BadBytecode)
}

/// Everything a suspended run needs to continue: frames, locals, operand stack, and the
/// host call it may be waiting on. Heap values referenced here are owned by the run.
#[derive(Debug, Default)]
#[cfg_attr(feature = "inspect", derive(Clone))]
pub(crate) struct RunState {
    pub(crate) frames: Vec<Frame>,
    pub(crate) stack: Vec<Value>,
    pub(crate) locals: Vec<Value>,
    call_depth_limit: u32,
    export_idx: u32,
    /// Extern index of a deferred host call awaiting `Vm::provide`.
    pub(crate) pending_extern: Option<u32>,
}

impl RunState {
    fn clear(&mut self) {
        self.frames.clear();
        self.stack.clear();
        self.locals.clear();
        self.call_depth_limit = 0;
        self.export_idx = 0;
        self.pending_extern = None;
    }
}

/// Reusable, deterministic Morrow stack virtual machine.
///
/// A run is either driven to completion by [`Vm::call`] or stepped explicitly with
/// [`Vm::start`], [`Vm::resume`], [`Vm::provide`], and [`Vm::cancel`]. Slicing a run at any
/// fuel interval, or deferring host calls, yields exactly the same value or trap, fuel use,
/// and peak memory as a blocking call.
///
/// With the `inspect` feature the VM is also `Clone` (a deep copy of a paused run, used by
/// debuggers as an in-memory checkpoint) and can be inspected without side effects; see
/// [`Vm::inspect`].
#[derive(Debug, Default)]
#[cfg_attr(feature = "inspect", derive(Clone))]
pub struct Vm {
    pub(crate) heap: Heap,
    /// `true` between a successful `start` and the end of that run.
    pub(crate) active: bool,
    pub(crate) run: RunState,
    /// Node budget for the postmortem inspection captured when a run traps (`None`: off).
    #[cfg(feature = "inspect")]
    pub(crate) postmortem_nodes: Option<usize>,
    /// State of the most recent run at the moment it trapped, before unwinding.
    #[cfg(feature = "inspect")]
    pub(crate) postmortem: Option<crate::inspect::VmInspection>,
}

/// Trap for API misuse that never touches the current run (if any).
fn misuse(message: &str) -> Trap {
    Trap {
        kind: TrapKind::HostError,
        message: String::from(message),
        frames: Vec::new(),
        omitted_frames: 0,
        stats: RunStats::default(),
    }
}

/// Result of driving the interpreter loop until it has to stop.
enum Flow {
    Continue,
    Yielded,
    Pending(PendingCall),
    Done(HostValue),
}

impl Vm {
    pub const fn new() -> Self {
        Self {
            heap: Heap::new(Limits {
                fuel: 100_000,
                memory_bytes: 1024 * 1024,
                call_depth: 64,
            }),
            active: false,
            run: RunState {
                frames: Vec::new(),
                stack: Vec::new(),
                locals: Vec::new(),
                call_depth_limit: 0,
                export_idx: 0,
                pending_extern: None,
            },
            #[cfg(feature = "inspect")]
            postmortem_nodes: None,
            #[cfg(feature = "inspect")]
            postmortem: None,
        }
    }

    /// Expose arena live object count (`0` whenever no run is active).
    pub const fn live_objects(&self) -> u64 {
        self.heap.live_objects()
    }

    /// Expose arena live logical bytes (`0` whenever no run is active).
    pub const fn live_bytes(&self) -> u64 {
        self.heap.live_bytes()
    }

    /// Whether a run is in progress (started and not yet finished, trapped, or cancelled).
    pub const fn is_suspended(&self) -> bool {
        self.active
    }

    /// Fuel and memory counters for the active (or most recent) run.
    pub const fn stats(&self) -> RunStats {
        self.heap.meter.stats()
    }

    const fn interp<'a>(&'a mut self, program: &'a Program) -> Interp<'a> {
        let RunState {
            frames,
            stack,
            locals,
            call_depth_limit,
            ..
        } = &mut self.run;
        Interp {
            program,
            heap: &mut self.heap,
            stack,
            locals,
            frames,
            max_depth: *call_depth_limit,
        }
    }

    /// Build a trap from the current run, release everything it owns, and end the run.
    fn abort(&mut self, program: &Program, fault: Fault) -> Trap {
        #[cfg(feature = "inspect")]
        if let Some(max_nodes) = self.postmortem_nodes {
            self.postmortem = Some(self.inspect_at_trap(program, max_nodes));
        }
        let mut interp = self.interp(program);
        let trap = interp.trap(fault);
        interp.unwind();
        self.run.clear();
        self.active = false;
        trap
    }

    /// Begin a run of an exported function without executing any instruction.
    ///
    /// Charges the root frame and imports `args`. On failure the arena is left empty and no
    /// run is active. Rejected (without touching the current run) if a run is in progress.
    pub fn start(
        &mut self,
        program: &Program,
        export_idx: u32,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<(), Trap> {
        if self.active {
            return Err(misuse("VM already has an active run"));
        }
        let limits = Limits {
            fuel: limits.fuel,
            memory_bytes: limits.memory_bytes.min(MAX_RUN_MEMORY_BYTES),
            call_depth: limits.call_depth.min(MAX_CALL_DEPTH),
        };
        self.heap.reset(limits);
        self.run.clear();
        #[cfg(feature = "inspect")]
        {
            self.postmortem = None;
        }
        self.run.call_depth_limit = limits.call_depth;
        self.run.export_idx = export_idx;
        let started = self.interp(program).start(export_idx, args);
        match started {
            Ok(()) => {
                self.active = true;
                Ok(())
            }
            Err(fault) => Err(self.abort(program, fault)),
        }
    }

    /// Execute the active run until it finishes, traps, needs a deferred host reply, or has
    /// used at least `slice_fuel` fuel in this slice.
    ///
    /// At least one instruction runs per call. Yielding charges no fuel. On `Done` or a trap
    /// the run ends and the arena is empty.
    pub fn resume(
        &mut self,
        program: &Program,
        host: &mut dyn Host,
        slice_fuel: u64,
    ) -> Result<Step, Trap> {
        self.resume_inner(program, None, host, slice_fuel)
    }

    /// Like [`Vm::resume`], using a pre-decoded [`FastPlan`] built from `program`.
    pub fn resume_planned(
        &mut self,
        program: &Program,
        plan: &FastPlan,
        host: &mut dyn Host,
        slice_fuel: u64,
    ) -> Result<Step, Trap> {
        self.resume_inner(program, Some(plan), host, slice_fuel)
    }

    fn resume_inner(
        &mut self,
        program: &Program,
        plan: Option<&FastPlan>,
        host: &mut dyn Host,
        slice_fuel: u64,
    ) -> Result<Step, Trap> {
        if !self.active {
            return Err(misuse("VM has no active run"));
        }
        if self.run.pending_extern.is_some() {
            return Err(misuse(
                "VM is waiting for a host reply; call `provide` before `resume`",
            ));
        }
        let deadline = self.heap.meter.stats().fuel_used.saturating_add(slice_fuel);
        let flow = match plan {
            Some(plan) => self.interp(program).run_planned(plan, host, deadline),
            None => self.interp(program).run_unplanned(host, deadline),
        };
        match flow {
            Ok(Flow::Done(value)) => {
                let stats = self.heap.meter.stats();
                self.run.clear();
                self.active = false;
                Ok(Step::Done(Outcome { value, stats }))
            }
            Ok(Flow::Pending(call)) => {
                self.run.pending_extern = Some(call.extern_idx);
                Ok(Step::HostCall(call))
            }
            Ok(Flow::Yielded | Flow::Continue) => Ok(Step::Yielded),
            Err(fault) => Err(self.abort(program, fault)),
        }
    }

    /// Deliver the reply to the pending deferred host call.
    ///
    /// Charges `host_fuel` first (the fuel a synchronous host would have charged through
    /// `HostCtx::charge_fuel`), then imports the reply against the extern's return type.
    /// Any failure ends the run with an empty arena. Rejected (without touching the run) if
    /// no host call is pending.
    pub fn provide(
        &mut self,
        program: &Program,
        reply: Result<HostValue, HostError>,
        host_fuel: u64,
    ) -> Result<(), Trap> {
        if !self.active {
            return Err(misuse("VM has no active run"));
        }
        let Some(extern_idx) = self.run.pending_extern else {
            return Err(misuse("VM is not waiting for a host reply"));
        };
        self.run.pending_extern = None;
        let provided = self.interp(program).provide(extern_idx, reply, host_fuel);
        provided.map_err(|fault| self.abort(program, fault))
    }

    /// Abandon the active run, releasing every value it owns. A no-op when idle.
    pub fn cancel(&mut self) {
        let RunState {
            frames,
            stack,
            locals,
            ..
        } = &mut self.run;
        unwind(&mut self.heap, frames, stack, locals);
        self.run.clear();
        self.active = false;
    }

    /// `(func_idx, pc)` of the instruction currently executing (for example the `CallHost`
    /// that produced a pending [`Step::HostCall`]), or `None` when idle.
    pub fn call_site(&self) -> Option<(u32, u32)> {
        if !self.active {
            return None;
        }
        let frame = self.run.frames.last()?;
        Some((frame.func_idx, frame.last_pc))
    }

    /// Execute an exported function by index with explicit arguments and resource limits.
    ///
    /// Whether the call returns or traps, every value it created is released before this
    /// method returns, so `live_objects()` and `live_bytes()` are both `0` afterwards. A host
    /// that returns `HostReply::Pending` here makes the call trap with `HostError`.
    pub fn call(
        &mut self,
        program: &Program,
        host: &mut dyn Host,
        export_idx: u32,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<Outcome, Trap> {
        self.call_inner(program, None, host, export_idx, args, limits)
    }

    /// Like [`Vm::call`], using a pre-decoded [`FastPlan`] built from `program`.
    pub fn call_planned(
        &mut self,
        program: &Program,
        plan: &FastPlan,
        host: &mut dyn Host,
        export_idx: u32,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<Outcome, Trap> {
        self.call_inner(program, Some(plan), host, export_idx, args, limits)
    }

    fn call_inner(
        &mut self,
        program: &Program,
        plan: Option<&FastPlan>,
        host: &mut dyn Host,
        export_idx: u32,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<Outcome, Trap> {
        self.start(program, export_idx, args, limits)?;
        loop {
            match self.resume_inner(program, plan, host, u64::MAX)? {
                Step::Done(outcome) => return Ok(outcome),
                Step::Yielded => {}
                Step::HostCall(pending) => {
                    let fault = Fault {
                        kind: TrapKind::HostError,
                        message: Some(alloc::format!(
                            "extern {} returned a pending reply during a blocking call",
                            pending.extern_idx
                        )),
                    };
                    return Err(self.abort(program, fault));
                }
            }
        }
    }
}

/// Release every frame and any stray value so the arena ends empty.
fn unwind(
    heap: &mut Heap,
    frames: &mut Vec<Frame>,
    stack: &mut Vec<Value>,
    locals: &mut Vec<Value>,
) {
    while let Some(frame) = frames.pop() {
        heap.meter.release_mem(frame.bytes());
    }
    while let Some(v) = stack.pop() {
        heap.release(v);
    }
    while let Some(v) = locals.pop() {
        heap.release(v);
    }
}

/// Internal trap carrier: a kind plus an optional message overriding the default text.
struct Fault {
    kind: TrapKind,
    message: Option<String>,
}

impl From<TrapKind> for Fault {
    fn from(kind: TrapKind) -> Self {
        Self {
            kind,
            message: None,
        }
    }
}

const fn default_message(kind: TrapKind) -> &'static str {
    match kind {
        TrapKind::OutOfFuel => "fuel limit exhausted",
        TrapKind::OutOfMemory => "memory limit exceeded",
        TrapKind::CallDepthExceeded => "call depth limit exceeded",
        TrapKind::IntegerOverflow => "integer overflow",
        TrapKind::DivisionByZero => "division by zero",
        TrapKind::FloatNotFinite => "float result is not finite",
        TrapKind::IndexOutOfBounds => "index out of bounds",
        TrapKind::KeyNotFound => "key not found",
        TrapKind::HostError => "host function failed",
        TrapKind::HostTypeMismatch => "host value does not match the declared type",
        TrapKind::BadBytecode => "malformed bytecode",
        TrapKind::AssertionFailed => "assertion failed",
    }
}

const fn bad<T>() -> Result<T, TrapKind> {
    Err(TrapKind::BadBytecode)
}

fn to_usize(n: u32) -> Result<usize, TrapKind> {
    usize::try_from(n).map_err(|_| TrapKind::BadBytecode)
}

/// Validated layout of a function's frame.
pub(crate) struct Layout {
    pub(crate) local_count: usize,
    /// `(local_count, max_stack)` as stored in the function table.
    pub(crate) slots: (u32, u32),
    pub(crate) bytes: u64,
}

/// Validate `func`'s frame layout for a call with `argc` arguments.
fn layout_of(program: &Program, func: &FuncDesc, argc: usize) -> Result<Layout, TrapKind> {
    let slots = func
        .local_count
        .checked_add(func.max_stack)
        .ok_or(TrapKind::BadBytecode)?;
    let local_count = to_usize(func.local_count)?;
    if slots > MAX_FRAME_SLOTS || local_count < argc {
        return bad();
    }
    let code_start = to_usize(func.code_start)?;
    let code_end = code_start
        .checked_add(to_usize(func.code_len)?)
        .ok_or(TrapKind::BadBytecode)?;
    if code_end > program.code.len() {
        return bad();
    }
    Ok(Layout {
        local_count,
        slots: (func.local_count, func.max_stack),
        bytes: frame_logical_bytes(func.local_count, func.max_stack),
    })
}

struct Interp<'a> {
    program: &'a Program,
    heap: &'a mut Heap,
    stack: &'a mut Vec<Value>,
    locals: &'a mut Vec<Value>,
    frames: &'a mut Vec<Frame>,
    max_depth: u32,
}

impl<'a> Interp<'a> {
    // -----------------------------------------------------------------------------------
    // Frames
    // -----------------------------------------------------------------------------------

    fn layout(&self, func_idx: u32, argc: usize) -> Result<Layout, TrapKind> {
        let func = self
            .program
            .funcs
            .get(to_usize(func_idx)?)
            .ok_or(TrapKind::BadBytecode)?;
        layout_of(self.program, func, argc)
    }

    fn check_depth(&self) -> Result<(), TrapKind> {
        let depth = u32::try_from(self.frames.len()).unwrap_or(u32::MAX);
        if depth >= self.max_depth {
            return Err(TrapKind::CallDepthExceeded);
        }
        Ok(())
    }

    /// Charge the frame, move the top `argc` stack values into its first locals, and push it.
    fn enter(&mut self, func_idx: u32, argc: usize, args_on_stack: bool) -> Result<(), TrapKind> {
        let layout = self.layout(func_idx, argc)?;
        self.heap.meter.charge_fuel(alloc_fuel(layout.bytes))?;
        self.heap.meter.reserve_mem(layout.bytes)?;
        let locals_base = self.locals.len();
        if args_on_stack {
            let start = self
                .stack
                .len()
                .checked_sub(argc)
                .ok_or(TrapKind::BadBytecode)?;
            self.locals.extend(self.stack.drain(start..));
        }
        let locals_end = locals_base
            .checked_add(layout.local_count)
            .ok_or(TrapKind::BadBytecode)?;
        self.locals.resize(locals_end, Value::Unit);
        self.frames.push(Frame::new(
            func_idx,
            layout.slots,
            locals_base,
            self.stack.len(),
        ));
        Ok(())
    }

    /// Release the innermost frame's operand stack, locals, and logical memory.
    fn leave_frame(&mut self) {
        if let Some(frame) = self.frames.pop() {
            while self.stack.len() > frame.stack_base {
                if let Some(v) = self.stack.pop() {
                    self.heap.release(v);
                }
            }
            while self.locals.len() > frame.locals_base {
                if let Some(v) = self.locals.pop() {
                    self.heap.release(v);
                }
            }
            self.heap.meter.release_mem(frame.bytes());
        }
    }

    /// Release every frame and any stray value so the arena ends empty.
    fn unwind(&mut self) {
        unwind(self.heap, self.frames, self.stack, self.locals);
    }

    fn trap(&self, fault: Fault) -> Trap {
        let mut frames = Vec::new();
        for frame in self.frames.iter().rev().take(MAX_TRAP_FRAMES) {
            let func_name = self
                .program
                .funcs
                .get(usize::try_from(frame.func_idx).unwrap_or(usize::MAX))
                .map(|f| f.name.clone())
                .unwrap_or_default();
            let (module, line, col) = self
                .program
                .lookup_debug(frame.func_idx, frame.last_pc)
                .map_or((None, 0, 0), |(m, l, c)| (m.map(String::from), l, c));
            frames.push(TrapFrame {
                func_id: frame.func_idx,
                func_name,
                pc: frame.last_pc,
                module,
                line,
                col,
            });
        }
        let omitted = self.frames.len().saturating_sub(MAX_TRAP_FRAMES);
        Trap {
            kind: fault.kind,
            message: fault
                .message
                .unwrap_or_else(|| String::from(default_message(fault.kind))),
            frames,
            omitted_frames: u32::try_from(omitted).unwrap_or(u32::MAX),
            stats: self.heap.meter.stats(),
        }
    }

    // -----------------------------------------------------------------------------------
    // Operand stack (bounded by the current frame's segment)
    // -----------------------------------------------------------------------------------

    fn frame(&self) -> Result<&Frame, TrapKind> {
        self.frames.last().ok_or(TrapKind::BadBytecode)
    }

    fn depth(&self) -> Result<usize, TrapKind> {
        let base = self.frame()?.stack_base;
        self.stack
            .len()
            .checked_sub(base)
            .ok_or(TrapKind::BadBytecode)
    }

    fn require(&self, n: usize) -> Result<(), TrapKind> {
        if self.depth()? < n { bad() } else { Ok(()) }
    }

    /// Push an owned value. On overflow the value is released before trapping.
    fn push(&mut self, v: Value) -> Result<(), TrapKind> {
        let fits = self
            .frames
            .last()
            .is_some_and(|f| self.stack.len().saturating_sub(f.stack_base) < f.max_stack());
        if fits {
            self.stack.push(v);
            Ok(())
        } else {
            self.heap.release(v);
            bad()
        }
    }

    fn pop(&mut self) -> Result<Value, TrapKind> {
        self.require(1)?;
        self.stack.pop().ok_or(TrapKind::BadBytecode)
    }

    fn top_pos(&self, n: usize) -> Result<usize, TrapKind> {
        if n >= self.depth()? {
            return bad();
        }
        self.stack
            .len()
            .checked_sub(n)
            .and_then(|p| p.checked_sub(1))
            .ok_or(TrapKind::BadBytecode)
    }

    /// Value `n` slots below the top (0 = top), without changing ownership.
    fn peek(&self, n: usize) -> Result<Value, TrapKind> {
        let pos = self.top_pos(n)?;
        self.stack.get(pos).copied().ok_or(TrapKind::BadBytecode)
    }

    fn peek_int(&self, n: usize) -> Result<i64, TrapKind> {
        match self.peek(n)? {
            Value::Int(i) => Ok(i),
            _ => bad(),
        }
    }

    /// Overwrite slot `n` below the top (ownership of the old value is the caller's concern).
    fn set_peek(&mut self, n: usize, v: Value) -> Result<(), TrapKind> {
        let pos = self.top_pos(n)?;
        let slot = self.stack.get_mut(pos).ok_or(TrapKind::BadBytecode)?;
        *slot = v;
        Ok(())
    }

    /// Copy of the top `n` values, bottom first.
    fn top_values(&self, n: usize) -> Result<&[Value], TrapKind> {
        self.require(n)?;
        let start = self
            .stack
            .len()
            .checked_sub(n)
            .ok_or(TrapKind::BadBytecode)?;
        self.stack.get(start..).ok_or(TrapKind::BadBytecode)
    }

    /// Remove the top `n` values whose ownership moved elsewhere (no RC change).
    fn forget(&mut self, n: usize) -> Result<(), TrapKind> {
        self.require(n)?;
        let new_len = self
            .stack
            .len()
            .checked_sub(n)
            .ok_or(TrapKind::BadBytecode)?;
        self.stack.truncate(new_len);
        Ok(())
    }

    /// Pop and release the top `n` values.
    fn discard(&mut self, n: usize) -> Result<(), TrapKind> {
        self.require(n)?;
        for _ in 0..n {
            if let Some(v) = self.stack.pop() {
                self.heap.release(v);
            }
        }
        Ok(())
    }

    fn pop_typed<T>(&mut self, f: impl FnOnce(Value) -> Option<T>) -> Result<T, TrapKind> {
        let v = self.pop()?;
        if let Some(out) = f(v) {
            Ok(out)
        } else {
            self.heap.release(v);
            bad()
        }
    }

    fn pop_int(&mut self) -> Result<i64, TrapKind> {
        self.pop_typed(|v| match v {
            Value::Int(n) => Some(n),
            _ => None,
        })
    }

    fn pop_float(&mut self) -> Result<f64, TrapKind> {
        self.pop_typed(|v| match v {
            Value::Float(f) => Some(f),
            _ => None,
        })
    }

    fn pop_bool(&mut self) -> Result<bool, TrapKind> {
        self.pop_typed(|v| match v {
            Value::Bool(b) => Some(b),
            _ => None,
        })
    }

    fn local_pos(&self, slot: u32) -> Result<usize, TrapKind> {
        let frame = self.frame()?;
        let slot = to_usize(slot)?;
        if slot >= frame.local_count() {
            return bad();
        }
        frame
            .locals_base
            .checked_add(slot)
            .ok_or(TrapKind::BadBytecode)
    }

    fn local_mut(&mut self, slot: u32) -> Result<&mut Value, TrapKind> {
        let pos = self.local_pos(slot)?;
        self.locals.get_mut(pos).ok_or(TrapKind::BadBytecode)
    }

    // -----------------------------------------------------------------------------------
    // Execution
    // -----------------------------------------------------------------------------------

    fn start(&mut self, export_idx: u32, args: &[HostValue]) -> Result<(), Fault> {
        let program = self.program;
        let func = usize::try_from(export_idx)
            .ok()
            .and_then(|i| program.funcs.get(i))
            .filter(|f| f.is_export)
            .ok_or_else(|| Fault {
                kind: TrapKind::HostError,
                message: Some(alloc::format!("export index {export_idx} not found")),
            })?;
        if args.len() != func.sig.params.len() {
            return Err(Fault {
                kind: TrapKind::HostTypeMismatch,
                message: Some(alloc::format!(
                    "export `{}` expects {} arguments, got {}",
                    func.name,
                    func.sig.params.len(),
                    args.len()
                )),
            });
        }
        self.check_depth()?;
        self.enter(export_idx, args.len(), false)?;
        let base = self.frame()?.locals_base;
        for (i, (arg, ty)) in args.iter().zip(&func.sig.params).enumerate() {
            let v = import_host_value(arg, ty, program, self.heap)?;
            let pos = base.checked_add(i).ok_or(TrapKind::BadBytecode)?;
            let Some(slot) = self.locals.get_mut(pos) else {
                self.heap.release(v);
                return Err(TrapKind::BadBytecode.into());
            };
            *slot = v;
        }
        Ok(())
    }

    /// Execute without a pre-decoded [`FastPlan`] by stepping one instruction at a time.
    fn run_unplanned(&mut self, host: &mut dyn Host, deadline: u64) -> Result<Flow, Fault> {
        let program = self.program;
        let limit = self.heap.meter.fuel_limit();
        let entry_exhausted = self.heap.meter.fuel_used() >= limit;
        let mut ran_any = false;
        loop {
            let used = self.heap.meter.fuel_used();
            if ran_any && !entry_exhausted && used >= deadline {
                return Ok(Flow::Yielded);
            }
            let (word, pc) = {
                let frame = self.frames.last_mut().ok_or(TrapKind::BadBytecode)?;
                let pc = to_usize(frame.pc)?;
                let code = func_code(program, frame.func_idx)?;
                let &word = code.get(pc).ok_or(TrapKind::BadBytecode)?;
                frame.last_pc = frame.pc;
                frame.pc = frame.pc.wrapping_add(1);
                (word, pc)
            };
            let _ = pc;
            let [op_byte, ..] = word.to_le_bytes();
            let operand = word >> 8;
            let op = Op::from_byte(op_byte).ok_or(TrapKind::BadBytecode)?;
            self.heap.meter.charge_fuel(1)?;
            ran_any = true;
            match self.step(op, operand, host)? {
                Flow::Continue => {}
                flow => return Ok(flow),
            }
        }
    }

    /// Run using a pre-decoded [`FastPlan`] until the root frame returns, a deferred host
    /// call is requested, or fuel used reaches `deadline`.
    #[allow(clippy::too_many_lines, clippy::cognitive_complexity)] // one flat hot loop
    fn run_planned(
        &mut self,
        plan: &FastPlan,
        host: &mut dyn Host,
        deadline: u64,
    ) -> Result<Flow, Fault> {
        let program = self.program;
        let max_depth = usize::try_from(self.max_depth).unwrap_or(usize::MAX);
        let limit = self.heap.meter.fuel_limit();
        let mut used = self.heap.meter.fuel_used();
        let entry_exhausted = used >= limit;
        let stop = if entry_exhausted {
            used
        } else if deadline <= used {
            used.saturating_add(1)
        } else {
            limit.min(deadline)
        };

        let mut fast_code: &[FastOp];
        let mut raw_code: &[u32];
        let mut cur_func_idx: u32;
        let mut pc: usize = 0;
        let mut last_pc: usize = 0;
        let mut locals_base: usize;
        let mut local_count: usize;
        let mut stack_base: usize;
        let mut stack_limit: usize;
        let mut frame_bytes: u64;

        macro_rules! flush {
            () => {{
                if let Some(f) = self.frames.last_mut() {
                    f.pc = u32::try_from(pc).unwrap_or(u32::MAX);
                    f.last_pc = u32::try_from(last_pc).unwrap_or(u32::MAX);
                }
                self.heap.meter.set_fuel_used(used);
            }};
        }
        macro_rules! fail {
            ($kind:expr) => {{
                flush!();
                return Err(Fault::from($kind));
            }};
        }
        macro_rules! load_frame {
            () => {{
                let Some(&f) = self.frames.last() else {
                    fail!(TrapKind::BadBytecode);
                };
                cur_func_idx = f.func_idx;
                pc = to_usize(f.pc).unwrap_or(usize::MAX);
                last_pc = to_usize(f.last_pc).unwrap_or(usize::MAX);
                let Some(range) = plan_code_range(plan, program, f.func_idx) else {
                    fail!(TrapKind::BadBytecode);
                };
                let Some(fc) = plan.ops.get(range.clone()) else {
                    fail!(TrapKind::BadBytecode);
                };
                let Some(rc) = program.code.get(range) else {
                    fail!(TrapKind::BadBytecode);
                };
                fast_code = fc;
                raw_code = rc;
                locals_base = f.locals_base;
                local_count = f.local_count();
                stack_base = f.stack_base;
                stack_limit = f.stack_base.saturating_add(f.max_stack());
                frame_bytes = f.bytes();
            }};
        }
        macro_rules! pop_nested_frame_finish {
            ($parent:expr) => {{
                self.frames.pop();
                if local_count == 1 && self.locals.len() == locals_base.wrapping_add(1) {
                    if let Some(lv) = self.locals.pop()
                        && lv.is_heap()
                    {
                        self.heap.release(lv);
                    }
                } else {
                    self.release_locals_from(locals_base);
                }
                self.heap.meter.release_mem(frame_bytes);
                pc = to_usize($parent.pc).unwrap_or(usize::MAX);
                last_pc = to_usize($parent.last_pc).unwrap_or(usize::MAX);
                if $parent.func_idx != cur_func_idx {
                    cur_func_idx = $parent.func_idx;
                    let Some(range) = plan_code_range(plan, program, cur_func_idx) else {
                        fail!(TrapKind::BadBytecode);
                    };
                    let Some(fc) = plan.ops.get(range.clone()) else {
                        fail!(TrapKind::BadBytecode);
                    };
                    let Some(rc) = program.code.get(range) else {
                        fail!(TrapKind::BadBytecode);
                    };
                    fast_code = fc;
                    raw_code = rc;
                    local_count = $parent.local_count();
                    frame_bytes = $parent.bytes();
                }
                locals_base = $parent.locals_base;
                stack_base = $parent.stack_base;
                stack_limit = $parent.stack_base.saturating_add($parent.max_stack());
            }};
        }
        macro_rules! pop_nested_frame {
            ($parent:expr, $ret_val:expr) => {{
                if self.stack.len() > stack_base {
                    self.release_stack_from(stack_base);
                }
                self.stack.push($ret_val);
                pop_nested_frame_finish!($parent);
            }};
        }

        macro_rules! enter_frame {
            ($func_idx:expr, $callee:expr, $locals_base:expr, $stack_base:expr, $pc:expr, $last_pc:expr) => {{
                let callee: &FastFunc = $callee;
                let new_locals_base: usize = $locals_base;
                let new_stack_base: usize = $stack_base;
                self.frames.push(Frame::new_u16(
                    $func_idx,
                    callee.local_count,
                    callee.max_stack,
                    new_locals_base,
                    new_stack_base,
                ));
                pc = $pc;
                last_pc = $last_pc;
                if $func_idx != cur_func_idx {
                    cur_func_idx = $func_idx;
                    let range = callee.code_range();
                    let Some(fc) = plan.ops.get(range.clone()) else {
                        fail!(TrapKind::BadBytecode);
                    };
                    let Some(rc) = program.code.get(range) else {
                        fail!(TrapKind::BadBytecode);
                    };
                    fast_code = fc;
                    raw_code = rc;
                    local_count = usize::from(callee.local_count);
                    frame_bytes = callee.bytes;
                }
                locals_base = new_locals_base;
                stack_base = new_stack_base;
                stack_limit = new_stack_base.saturating_add(usize::from(callee.max_stack));
            }};
        }

        load_frame!();
        loop {
            if used >= stop {
                if !entry_exhausted && used >= deadline {
                    flush!();
                    return Ok(Flow::Yielded);
                }
                if used >= limit {
                    let Some(&word) = raw_code.get(pc) else {
                        fail!(TrapKind::BadBytecode);
                    };
                    last_pc = pc;
                    pc = pc.wrapping_add(1);
                    let [op_byte, ..] = word.to_le_bytes();
                    if Op::from_byte(op_byte).is_none() {
                        fail!(TrapKind::BadBytecode);
                    }
                    flush!();
                    let charged = self.heap.meter.charge_fuel(1);
                    return Err(charged.err().unwrap_or(TrapKind::OutOfFuel).into());
                }
            }
            let cur_pc = pc;
            let Some(&fop) = fast_code.get(cur_pc) else {
                fail!(TrapKind::BadBytecode);
            };
            last_pc = cur_pc;
            pc = cur_pc.wrapping_add(1);
            used = used.wrapping_add(1);

            let handled = match fop {
                FastOp::JumpIfCmpLocalConst {
                    a,
                    flags,
                    target,
                    magnitude,
                } => 'f: {
                    use crate::fast::{NEGATE, NEGATIVE, SHORT_CIRCUIT};
                    let negate = flags & NEGATE != 0;
                    let short = flags & SHORT_CIRCUIT != 0;
                    let branch = 3u8
                        .wrapping_add(u8::from(negate))
                        .wrapping_add(u8::from(short));
                    // Reserve the fallthrough POP too. Near a step or fuel
                    // boundary let dispatch execute the original instructions.
                    if used.saturating_add(u64::from(branch.wrapping_add(u8::from(short)))) > stop
                        || self.stack.len().saturating_add(2) > stack_limit
                    {
                        break 'f false;
                    }
                    let Some(&Value::Int(av)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(a)))
                    else {
                        break 'f false;
                    };
                    let (cmp, jump_if) = unpack_cmp(flags);
                    let bound = i64::from(magnitude);
                    let bound = if flags & NEGATIVE == 0 {
                        bound
                    } else {
                        bound.wrapping_neg()
                    };
                    let taken = cmp_int(av, bound, cmp, jump_if ^ negate);
                    if short && taken {
                        self.stack.push(Value::Bool(jump_if));
                    }
                    let extra = branch.wrapping_add(u8::from(short && !taken));
                    used = used.wrapping_add(u64::from(extra));
                    last_pc = cur_pc.wrapping_add(usize::from(extra));
                    pc = if taken {
                        usize::from(target)
                    } else {
                        last_pc.wrapping_add(1)
                    };
                    true
                }
                FastOp::JumpIfCmpLocals {
                    a,
                    b,
                    flags,
                    target,
                } => 'f: {
                    if self.stack.len().saturating_add(2) > stack_limit {
                        break 'f false;
                    }
                    let Some(&lv) = self.locals.get(locals_base.wrapping_add(usize::from(a)))
                    else {
                        break 'f false;
                    };
                    let Some(&rv) = self.locals.get(locals_base.wrapping_add(usize::from(b)))
                    else {
                        break 'f false;
                    };
                    let (cmp, jump_if) = unpack_cmp(flags);
                    let (cond, extra) = if cmp == IntCmp::Eq {
                        let Some((eq, eq_extra)) = eq_fast(lv, rv, self.heap, program) else {
                            break 'f false;
                        };
                        (eq, 3u64.saturating_add(eq_extra))
                    } else {
                        let (Value::Int(av), Value::Int(bv)) = (lv, rv) else {
                            break 'f false;
                        };
                        let c = match cmp {
                            IntCmp::Lt => av < bv,
                            IntCmp::Le => av <= bv,
                            IntCmp::Eq => av == bv,
                        };
                        (c, 3u64)
                    };
                    if used.saturating_add(extra) > stop {
                        break 'f false;
                    }
                    used = used.wrapping_add(extra);
                    last_pc = cur_pc.wrapping_add(3);
                    pc = if cond == jump_if {
                        to_usize(target).unwrap_or(usize::MAX)
                    } else {
                        cur_pc.wrapping_add(4)
                    };
                    true
                }
                FastOp::EqLocals { a, b } => 'f: {
                    if self.stack.len().saturating_add(2) > stack_limit {
                        break 'f false;
                    }
                    let Some(&lv) = self.locals.get(locals_base.wrapping_add(usize::from(a)))
                    else {
                        break 'f false;
                    };
                    let Some(&rv) = self.locals.get(locals_base.wrapping_add(usize::from(b)))
                    else {
                        break 'f false;
                    };
                    let Some((eq, eq_extra)) = eq_fast(lv, rv, self.heap, program) else {
                        break 'f false;
                    };
                    let extra = 2u64.saturating_add(eq_extra);
                    if used.saturating_add(extra) > stop {
                        break 'f false;
                    }
                    self.stack.push(Value::Bool(eq));
                    used = used.wrapping_add(extra);
                    last_pc = cur_pc.wrapping_add(2);
                    pc = cur_pc.wrapping_add(3);
                    true
                }
                FastOp::EqLocalsShortCircuit {
                    a,
                    b,
                    jump_if,
                    target,
                } => 'f: {
                    if self.stack.len().saturating_add(2) > stack_limit {
                        break 'f false;
                    }
                    let Some(&lv) = self.locals.get(locals_base.wrapping_add(usize::from(a)))
                    else {
                        break 'f false;
                    };
                    let Some(&rv) = self.locals.get(locals_base.wrapping_add(usize::from(b)))
                    else {
                        break 'f false;
                    };
                    let Some((eq, eq_extra)) = eq_fast(lv, rv, self.heap, program) else {
                        break 'f false;
                    };
                    if eq == jump_if {
                        let extra = 4u64.saturating_add(eq_extra);
                        if used.saturating_add(extra) > stop {
                            break 'f false;
                        }
                        self.stack.push(Value::Bool(eq));
                        used = used.wrapping_add(extra);
                        last_pc = cur_pc.wrapping_add(4);
                        pc = to_usize(target).unwrap_or(usize::MAX);
                    } else {
                        let extra = 5u64.saturating_add(eq_extra);
                        if used.saturating_add(extra) > stop {
                            break 'f false;
                        }
                        used = used.wrapping_add(extra);
                        last_pc = cur_pc.wrapping_add(5);
                        pc = cur_pc.wrapping_add(6);
                    }
                    true
                }
                FastOp::StrPredLocals {
                    a,
                    b,
                    flags,
                    target,
                } => 'f: {
                    if self.stack.len().saturating_add(2) > stack_limit {
                        break 'f false;
                    }
                    let Some(&lv) = self.locals.get(locals_base.wrapping_add(usize::from(a)))
                    else {
                        break 'f false;
                    };
                    let Some(&rv) = self.locals.get(locals_base.wrapping_add(usize::from(b)))
                    else {
                        break 'f false;
                    };
                    let (Ok(text), Ok(pat)) = (
                        self.heap.str_ref(lv, program),
                        self.heap.str_ref(rv, program),
                    ) else {
                        break 'f false;
                    };
                    let (pred, has_jump, jump_if) = unpack_str_pred(flags);
                    let pred_fuel = match pred {
                        StrPred::MatchesGlob => glob_fuel(len_u64(pat.len()), len_u64(text.len())),
                        StrPred::StartsWith | StrPred::EndsWith => {
                            work_fuel(len_u64(text.len().min(pat.len())))
                        }
                    };
                    let extra = if has_jump { 3u64 } else { 2u64 }.saturating_add(pred_fuel);
                    if used.saturating_add(extra) > stop {
                        break 'f false;
                    }
                    let matched = match pred {
                        StrPred::MatchesGlob => builtins::glob_match(pat, text),
                        StrPred::StartsWith => text.starts_with(pat),
                        StrPred::EndsWith => text.ends_with(pat),
                    };
                    used = used.wrapping_add(extra);
                    if has_jump {
                        last_pc = cur_pc.wrapping_add(3);
                        pc = if matched == jump_if {
                            to_usize(target).unwrap_or(usize::MAX)
                        } else {
                            cur_pc.wrapping_add(4)
                        };
                    } else {
                        self.stack.push(Value::Bool(matched));
                        last_pc = cur_pc.wrapping_add(2);
                        pc = cur_pc.wrapping_add(3);
                    }
                    true
                }
                FastOp::LoadUnary { a, kind } => 'f: {
                    if used.saturating_add(1) > stop || self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    let Some(&v) = self.locals.get(locals_base.wrapping_add(usize::from(a))) else {
                        break 'f false;
                    };
                    let res = match kind {
                        UnaryOp::ListLen | UnaryOp::ListIsEmpty => {
                            let Value::HeapRef(list_idx) = v else {
                                break 'f false;
                            };
                            let Ok(HeapObj::List(items)) = self.heap.get(list_idx) else {
                                break 'f false;
                            };
                            if kind == UnaryOp::ListLen {
                                let Ok(n) = i64::try_from(items.len()) else {
                                    break 'f false;
                                };
                                Value::Int(n)
                            } else {
                                Value::Bool(items.is_empty())
                            }
                        }
                        UnaryOp::StrByteLen | UnaryOp::StrIsEmpty => {
                            let Ok(s) = self.heap.str_ref(v, program) else {
                                break 'f false;
                            };
                            if kind == UnaryOp::StrByteLen {
                                let Ok(n) = i64::try_from(s.len()) else {
                                    break 'f false;
                                };
                                Value::Int(n)
                            } else {
                                Value::Bool(s.is_empty())
                            }
                        }
                    };
                    self.stack.push(res);
                    used = used.wrapping_add(1);
                    last_pc = cur_pc.wrapping_add(1);
                    pc = cur_pc.wrapping_add(2);
                    true
                }
                FastOp::AddConstStore {
                    a,
                    dst,
                    flags,
                    next_pc,
                    imm,
                } => 'f: {
                    let (is_sub, extra) = unpack_add_store(flags);
                    let extra_u64 = u64::from(extra);
                    if used.saturating_add(extra_u64) > stop
                        || self.stack.len().saturating_add(2) > stack_limit
                    {
                        break 'f false;
                    }
                    let Some(&Value::Int(av)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(a)))
                    else {
                        break 'f false;
                    };
                    let imm64 = i64::from(imm);
                    let Some(r) = (if is_sub {
                        av.checked_sub(imm64)
                    } else {
                        av.checked_add(imm64)
                    }) else {
                        break 'f false;
                    };
                    let Some(dst_slot) = self
                        .locals
                        .get_mut(locals_base.wrapping_add(usize::from(dst)))
                    else {
                        break 'f false;
                    };
                    let old = mem::replace(dst_slot, Value::Int(r));
                    if old.is_heap() {
                        self.heap.release(old);
                    }
                    used = used.wrapping_add(extra_u64);
                    last_pc = cur_pc.wrapping_add(usize::from(extra));
                    pc = usize::from(next_pc);
                    true
                }
                FastOp::BinopLocalsStore {
                    a,
                    b,
                    dst,
                    flags,
                    next_pc,
                } => 'f: {
                    let (op, extra) = unpack_bin_store(flags);
                    let extra_u64 = u64::from(extra);
                    if used.saturating_add(extra_u64) > stop
                        || self.stack.len().saturating_add(2) > stack_limit
                    {
                        break 'f false;
                    }
                    let Some(&Value::Int(av)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(a)))
                    else {
                        break 'f false;
                    };
                    let Some(&Value::Int(bv)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(b)))
                    else {
                        break 'f false;
                    };
                    let r = match op {
                        IntBin::Add => av.checked_add(bv),
                        IntBin::Sub => av.checked_sub(bv),
                        IntBin::Mul => av.checked_mul(bv),
                        _ => None,
                    };
                    let Some(r) = r else {
                        break 'f false;
                    };
                    let Some(dst_slot) = self
                        .locals
                        .get_mut(locals_base.wrapping_add(usize::from(dst)))
                    else {
                        break 'f false;
                    };
                    let old = mem::replace(dst_slot, Value::Int(r));
                    if old.is_heap() {
                        self.heap.release(old);
                    }
                    used = used.wrapping_add(extra_u64);
                    last_pc = cur_pc.wrapping_add(usize::from(extra));
                    pc = usize::from(next_pc);
                    true
                }
                FastOp::AddConstCall1 {
                    a,
                    is_sub,
                    func_idx,
                    imm,
                } => 'f: {
                    let func_idx_u32 = u32::from(func_idx);
                    let Some(callee) = plan.funcs.get(usize::from(func_idx)) else {
                        break 'f false;
                    };
                    if self.stack.len().saturating_add(2) > stack_limit
                        || self.frames.len() >= max_depth
                    {
                        break 'f false;
                    }
                    let Some(&Value::Int(av)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(a)))
                    else {
                        break 'f false;
                    };
                    let imm64 = i64::from(imm);
                    let Some(r) = (if is_sub {
                        av.checked_sub(imm64)
                    } else {
                        av.checked_add(imm64)
                    }) else {
                        break 'f false;
                    };
                    let call_extra = 3u64.wrapping_add(callee.alloc_fuel);
                    let call_pc = cur_pc.wrapping_add(3);
                    let path = plan
                        .leaves
                        .get(usize::from(callee.leaf))
                        .map(|leaf| leaf.path(r));
                    let (entry_pc, entry_last_pc, extra) = match path {
                        Some(LeafPath::ReturnArg) => {
                            let total = call_extra.wrapping_add(LEAF_RETURN_FUEL);
                            if used.saturating_add(total) <= stop
                                && self.heap.meter.touch_mem(callee.bytes)
                            {
                                self.stack.push(Value::Int(r));
                                used = used.wrapping_add(total);
                                last_pc = call_pc;
                                pc = call_pc.wrapping_add(1);
                                break 'f true;
                            }
                            (0, 0, call_extra)
                        }
                        Some(&LeafPath::ReturnImm(v)) => {
                            let total = call_extra.wrapping_add(LEAF_RETURN_FUEL);
                            if used.saturating_add(total) <= stop
                                && self.heap.meter.touch_mem(callee.bytes)
                            {
                                self.stack.push(v);
                                used = used.wrapping_add(total);
                                last_pc = call_pc;
                                pc = call_pc.wrapping_add(1);
                                break 'f true;
                            }
                            (0, 0, call_extra)
                        }
                        Some(&LeafPath::Enter(entry))
                            if used.saturating_add(call_extra.wrapping_add(LEAF_ENTRY_FUEL))
                                <= stop =>
                        {
                            (
                                to_usize(entry).unwrap_or(usize::MAX),
                                LEAF_ENTRY_LAST_PC,
                                call_extra.wrapping_add(LEAF_ENTRY_FUEL),
                            )
                        }
                        _ => (0, 0, call_extra),
                    };
                    if used.saturating_add(extra) > stop
                        || self.heap.meter.reserve_mem(callee.bytes).is_err()
                    {
                        break 'f false;
                    }
                    used = used.wrapping_add(extra);
                    if let Some(f) = self.frames.last_mut() {
                        f.pc = u32::try_from(call_pc.wrapping_add(1)).unwrap_or(u32::MAX);
                        f.last_pc = u32::try_from(call_pc).unwrap_or(u32::MAX);
                    }
                    let new_locals_base = self.locals.len();
                    let new_stack_base = self.stack.len();
                    self.locals.push(Value::Int(r));
                    enter_frame!(
                        func_idx_u32,
                        callee,
                        new_locals_base,
                        new_stack_base,
                        entry_pc,
                        entry_last_pc
                    );
                    true
                }
                FastOp::AddConstPush { a, is_sub, imm } => 'f: {
                    if used.saturating_add(2) > stop
                        || self.stack.len().saturating_add(2) > stack_limit
                    {
                        break 'f false;
                    }
                    let Some(&Value::Int(av)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(a)))
                    else {
                        break 'f false;
                    };
                    let imm64 = i64::from(imm);
                    let Some(r) = (if is_sub {
                        av.checked_sub(imm64)
                    } else {
                        av.checked_add(imm64)
                    }) else {
                        break 'f false;
                    };
                    self.stack.push(Value::Int(r));
                    used = used.wrapping_add(2);
                    last_pc = cur_pc.wrapping_add(2);
                    pc = cur_pc.wrapping_add(3);
                    true
                }
                FastOp::LoadRet { a } => 'f: {
                    if used.saturating_add(1) > stop || self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    let Some(&parent) = self
                        .frames
                        .len()
                        .checked_sub(2)
                        .and_then(|i| self.frames.get(i))
                    else {
                        break 'f false;
                    };
                    if stack_base >= parent.stack_base.saturating_add(parent.max_stack()) {
                        break 'f false;
                    }
                    let Some(&v) = self.locals.get(locals_base.wrapping_add(usize::from(a))) else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    used = used.wrapping_add(1);
                    pop_nested_frame!(parent, v);
                    true
                }
                FastOp::AddIRet => 'f: {
                    let stack_len = self.stack.len();
                    if used.saturating_add(1) > stop || stack_len < stack_base.saturating_add(2) {
                        break 'f false;
                    }
                    let Some(&parent) = self
                        .frames
                        .len()
                        .checked_sub(2)
                        .and_then(|i| self.frames.get(i))
                    else {
                        break 'f false;
                    };
                    if stack_base >= parent.stack_base.saturating_add(parent.max_stack()) {
                        break 'f false;
                    }
                    let [.., Value::Int(a), Value::Int(b)] = *self.stack.as_slice() else {
                        break 'f false;
                    };
                    let Some(r) = a.checked_add(b) else {
                        break 'f false;
                    };
                    used = used.wrapping_add(1);
                    self.stack.pop();
                    if stack_len == stack_base.wrapping_add(2) {
                        if let Some(top) = self.stack.last_mut() {
                            *top = Value::Int(r);
                        }
                        pop_nested_frame_finish!(parent);
                    } else {
                        self.stack.pop();
                        pop_nested_frame!(parent, Value::Int(r));
                    }
                    true
                }
                FastOp::ListGetLocal {
                    list,
                    idx,
                    dst,
                    store,
                } => 'f: {
                    let extra: u64 = if store { 3 } else { 2 };
                    if used.saturating_add(extra) > stop
                        || self.stack.len().saturating_add(2) > stack_limit
                    {
                        break 'f false;
                    }
                    let Some(&Value::HeapRef(obj_idx)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(list)))
                    else {
                        break 'f false;
                    };
                    let Some(&Value::Int(i)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(idx)))
                    else {
                        break 'f false;
                    };
                    let Ok(HeapObj::List(items)) = self.heap.get(obj_idx) else {
                        break 'f false;
                    };
                    let Some(&item) = checked_index(i, items.len()).and_then(|k| items.get(k))
                    else {
                        break 'f false;
                    };
                    if item.is_heap() && self.heap.retain(item).is_err() {
                        break 'f false;
                    }
                    if store {
                        let Some(dst_slot) = self
                            .locals
                            .get_mut(locals_base.wrapping_add(usize::from(dst)))
                        else {
                            if item.is_heap() {
                                self.heap.release(item);
                            }
                            break 'f false;
                        };
                        let old = mem::replace(dst_slot, item);
                        if old.is_heap() {
                            self.heap.release(old);
                        }
                        used = used.wrapping_add(3);
                        last_pc = cur_pc.wrapping_add(3);
                        pc = cur_pc.wrapping_add(4);
                    } else {
                        self.stack.push(item);
                        used = used.wrapping_add(2);
                        last_pc = cur_pc.wrapping_add(2);
                        pc = cur_pc.wrapping_add(3);
                    }
                    true
                }
                FastOp::ListSetLocalBool { list, idx, val } => 'f: {
                    if used.saturating_add(4) > stop
                        || self.stack.len().saturating_add(3) > stack_limit
                    {
                        break 'f false;
                    }
                    let Some(&Value::HeapRef(list_idx)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(list)))
                    else {
                        break 'f false;
                    };
                    let Some(&Value::Int(i)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(idx)))
                    else {
                        break 'f false;
                    };
                    let Some(items) = self.heap.unique_list_mut(list_idx) else {
                        break 'f false;
                    };
                    let Some(dst) = checked_index(i, items.len()).and_then(|k| items.get_mut(k))
                    else {
                        break 'f false;
                    };
                    let old = mem::replace(dst, Value::Bool(val));
                    if old.is_heap() {
                        self.heap.release(old);
                    }
                    used = used.wrapping_add(4);
                    last_pc = cur_pc.wrapping_add(4);
                    pc = cur_pc.wrapping_add(5);
                    true
                }
                FastOp::ListSetLocal { list, idx, val } => 'f: {
                    if used.saturating_add(4) > stop
                        || self.stack.len().saturating_add(3) > stack_limit
                    {
                        break 'f false;
                    }
                    let Some(&Value::HeapRef(list_idx)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(list)))
                    else {
                        break 'f false;
                    };
                    let Some(&Value::Int(i)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(idx)))
                    else {
                        break 'f false;
                    };
                    let Some(&v) = self.locals.get(locals_base.wrapping_add(usize::from(val)))
                    else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    if let Some(items) = self.heap.unique_list_mut(list_idx)
                        && let Some(dst) =
                            checked_index(i, items.len()).and_then(|k| items.get_mut(k))
                    {
                        let old = mem::replace(dst, v);
                        if old.is_heap() {
                            self.heap.release(old);
                        }
                        used = used.wrapping_add(4);
                        last_pc = cur_pc.wrapping_add(4);
                        pc = cur_pc.wrapping_add(5);
                        break 'f true;
                    }
                    if v.is_heap() {
                        self.heap.release(v);
                    }
                    false
                }
                FastOp::ListPushLocalBool { list, val } => 'f: {
                    if used.saturating_add(3) > stop
                        || self.stack.len().saturating_add(2) > stack_limit
                    {
                        break 'f false;
                    }
                    let Some(&Value::HeapRef(list_idx)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(list)))
                    else {
                        break 'f false;
                    };
                    if !self.heap.unique_list_push(list_idx, Value::Bool(val)) {
                        break 'f false;
                    }
                    used = used.wrapping_add(3);
                    last_pc = cur_pc.wrapping_add(3);
                    pc = cur_pc.wrapping_add(4);
                    true
                }
                FastOp::ListPushLocal { list, val } => 'f: {
                    if used.saturating_add(3) > stop
                        || self.stack.len().saturating_add(2) > stack_limit
                    {
                        break 'f false;
                    }
                    let Some(&Value::HeapRef(list_idx)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(list)))
                    else {
                        break 'f false;
                    };
                    let Some(&v) = self.locals.get(locals_base.wrapping_add(usize::from(val)))
                    else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    if self.heap.unique_list_push(list_idx, v) {
                        used = used.wrapping_add(3);
                        last_pc = cur_pc.wrapping_add(3);
                        pc = cur_pc.wrapping_add(4);
                        break 'f true;
                    }
                    if v.is_heap() {
                        self.heap.release(v);
                    }
                    false
                }
                FastOp::LoadField { rec, field } => 'f: {
                    if used.saturating_add(1) > stop || self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    let Some(&Value::HeapRef(obj_idx)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(rec)))
                    else {
                        break 'f false;
                    };
                    let Ok(HeapObj::Record { fields, .. }) = self.heap.get(obj_idx) else {
                        break 'f false;
                    };
                    let Some(&fv) = fields.get(usize::from(field)) else {
                        break 'f false;
                    };
                    if fv.is_heap() && self.heap.retain(fv).is_err() {
                        break 'f false;
                    }
                    self.stack.push(fv);
                    used = used.wrapping_add(1);
                    last_pc = cur_pc.wrapping_add(1);
                    pc = cur_pc.wrapping_add(2);
                    true
                }
                FastOp::ListGetBranch {
                    list,
                    idx,
                    flags,
                    target,
                } => 'f: {
                    let (branch_on, extra) = unpack_list_branch(flags);
                    let extra_u64 = u64::from(extra);
                    if used.saturating_add(extra_u64) > stop
                        || self.stack.len().saturating_add(2) > stack_limit
                    {
                        break 'f false;
                    }
                    let Some(&Value::HeapRef(obj_idx)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(list)))
                    else {
                        break 'f false;
                    };
                    let Some(&Value::Int(i)) =
                        self.locals.get(locals_base.wrapping_add(usize::from(idx)))
                    else {
                        break 'f false;
                    };
                    let Ok(HeapObj::List(items)) = self.heap.get(obj_idx) else {
                        break 'f false;
                    };
                    let Some(&Value::Bool(b)) =
                        checked_index(i, items.len()).and_then(|k| items.get(k))
                    else {
                        break 'f false;
                    };
                    used = used.wrapping_add(extra_u64);
                    last_pc = cur_pc.wrapping_add(usize::from(extra));
                    pc = if b == branch_on {
                        to_usize(target).unwrap_or(usize::MAX)
                    } else {
                        last_pc.wrapping_add(1)
                    };
                    true
                }
                FastOp::Loop(loop_idx) => 'f: {
                    let Some(lp) = plan.loops.get(to_usize(loop_idx).unwrap_or(usize::MAX)) else {
                        break 'f false;
                    };
                    if self.stack.len().saturating_add(lp.stack_need) > stack_limit {
                        break 'f false;
                    }
                    // Fuel before this op's dispatch unit; each iteration charges in full.
                    let mut fuel = used.wrapping_sub(1);
                    match self.run_loop(lp, locals_base, &mut fuel, stop) {
                        LoopRun::Exited => {
                            last_pc = to_usize(lp.test_jump_pc).unwrap_or(usize::MAX);
                            pc = to_usize(lp.test.target).unwrap_or(usize::MAX);
                        }
                        LoopRun::AtHead => {
                            last_pc = to_usize(lp.back_jump_pc).unwrap_or(usize::MAX);
                            pc = cur_pc;
                        }
                        LoopRun::Miss => break 'f false,
                    }
                    used = fuel;
                    true
                }
                FastOp::ListScan(scan_idx) => 'f: {
                    let Some(sp) = plan.scans.get(to_usize(scan_idx).unwrap_or(usize::MAX)) else {
                        break 'f false;
                    };
                    if self.stack.len().saturating_add(2) > stack_limit {
                        break 'f false;
                    }
                    let mut fuel = used.wrapping_sub(1);
                    match self.run_scan(sp, locals_base, &mut fuel, stop) {
                        ScanRun::EnterBody => {
                            last_pc = to_usize(sp.branch_jump_pc).unwrap_or(usize::MAX);
                            pc = to_usize(sp.body_pc).unwrap_or(usize::MAX);
                        }
                        ScanRun::Exited => {
                            last_pc = to_usize(sp.test_jump_pc).unwrap_or(usize::MAX);
                            pc = to_usize(sp.test.target).unwrap_or(usize::MAX);
                        }
                        ScanRun::AtHead => {
                            last_pc = if sp.test_before_step {
                                to_usize(sp.back_jump_pc).unwrap_or(usize::MAX)
                            } else {
                                to_usize(sp.test_jump_pc).unwrap_or(usize::MAX)
                            };
                            pc = cur_pc;
                        }
                        ScanRun::Miss => break 'f false,
                    }
                    used = fuel;
                    true
                }
                FastOp::Load(slot) => 'f: {
                    if self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    let Some(&v) = self.locals.get(locals_base.wrapping_add(usize::from(slot)))
                    else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    self.stack.push(v);
                    true
                }
                FastOp::Store(slot) => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    let Some(dst) = self
                        .locals
                        .get_mut(locals_base.wrapping_add(usize::from(slot)))
                    else {
                        break 'f false;
                    };
                    let Some(v) = self.stack.pop() else {
                        break 'f false;
                    };
                    let old = mem::replace(dst, v);
                    if old.is_heap() {
                        self.heap.release(old);
                    }
                    true
                }
                FastOp::Take(slot) => 'f: {
                    if self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    let Some(src) = self
                        .locals
                        .get_mut(locals_base.wrapping_add(usize::from(slot)))
                    else {
                        break 'f false;
                    };
                    let v = mem::replace(src, Value::Unit);
                    self.stack.push(v);
                    true
                }
                FastOp::Pop => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    if let Some(v) = self.stack.pop()
                        && v.is_heap()
                    {
                        self.heap.release(v);
                    }
                    true
                }
                FastOp::Dup => 'f: {
                    let len = self.stack.len();
                    if len <= stack_base || len >= stack_limit {
                        break 'f false;
                    }
                    let Some(&v) = self.stack.last() else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    self.stack.push(v);
                    true
                }
                FastOp::Nop => true,
                FastOp::PushUnit => 'f: {
                    if self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    self.stack.push(Value::Unit);
                    true
                }
                FastOp::PushBool(b) => 'f: {
                    if self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    self.stack.push(Value::Bool(b));
                    true
                }
                FastOp::PushInt32(n) => 'f: {
                    if self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    self.stack.push(Value::Int(i64::from(n)));
                    true
                }
                FastOp::PushConstStr(id) => 'f: {
                    if self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    self.stack.push(Value::ConstStr(id));
                    true
                }
                FastOp::PushPool(idx) => 'f: {
                    if self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    let Some(&v) = plan.consts.get(to_usize(idx).unwrap_or(usize::MAX)) else {
                        break 'f false;
                    };
                    self.stack.push(v);
                    true
                }
                FastOp::Jump(target) => {
                    pc = to_usize(target).unwrap_or(usize::MAX);
                    true
                }
                FastOp::JumpIf { jump_if, target } => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    let Some(&Value::Bool(b)) = self.stack.last() else {
                        break 'f false;
                    };
                    self.stack.pop();
                    if b == jump_if {
                        pc = to_usize(target).unwrap_or(usize::MAX);
                    }
                    true
                }
                FastOp::IntBinop(bin) => 'f: {
                    if self.stack.len() < stack_base.saturating_add(2) {
                        break 'f false;
                    }
                    let [.., Value::Int(a), Value::Int(b)] = *self.stack.as_slice() else {
                        break 'f false;
                    };
                    let r = match bin {
                        IntBin::Add => a.checked_add(b).map(Value::Int),
                        IntBin::Sub => a.checked_sub(b).map(Value::Int),
                        IntBin::Mul => a.checked_mul(b).map(Value::Int),
                        IntBin::Div => a.checked_div(b).map(Value::Int),
                        IntBin::Rem if b != 0 => Some(Value::Int(a.checked_rem(b).unwrap_or(0))),
                        IntBin::Lt => Some(Value::Bool(a < b)),
                        IntBin::Le => Some(Value::Bool(a <= b)),
                        IntBin::Rem => None,
                    };
                    let Some(r) = r else {
                        break 'f false;
                    };
                    self.stack.pop();
                    if let Some(top) = self.stack.last_mut() {
                        *top = r;
                    }
                    true
                }
                FastOp::NegI => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    let Some(top) = self.stack.last_mut() else {
                        break 'f false;
                    };
                    let Value::Int(a) = *top else {
                        break 'f false;
                    };
                    let Some(r) = a.checked_neg() else {
                        break 'f false;
                    };
                    *top = Value::Int(r);
                    true
                }
                FastOp::Not => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    let Some(top) = self.stack.last_mut() else {
                        break 'f false;
                    };
                    let Value::Bool(b) = *top else {
                        break 'f false;
                    };
                    *top = Value::Bool(!b);
                    true
                }
                FastOp::Eq => 'f: {
                    if used >= limit || self.stack.len() < stack_base.saturating_add(2) {
                        break 'f false;
                    }
                    let [.., lhs, rhs] = *self.stack.as_slice() else {
                        break 'f false;
                    };
                    let Some((eq, extra_fuel)) = eq_fast(lhs, rhs, self.heap, program) else {
                        break 'f false;
                    };
                    if limit.saturating_sub(used) < extra_fuel {
                        break 'f false;
                    }
                    used = used.wrapping_add(extra_fuel);
                    self.stack.pop();
                    if let Some(top) = self.stack.last_mut() {
                        *top = Value::Bool(eq);
                    }
                    if lhs.is_heap() {
                        self.heap.release(lhs);
                    }
                    if rhs.is_heap() {
                        self.heap.release(rhs);
                    }
                    true
                }
                FastOp::MakeRecord { type_id, arity } => 'f: {
                    let n = usize::from(arity);
                    let Some(start) = self.stack.len().checked_sub(n).filter(|&s| s >= stack_base)
                    else {
                        break 'f false;
                    };
                    if start >= stack_limit {
                        break 'f false;
                    }
                    let bytes = record_logical_bytes(len_u64(n));
                    let extra = alloc_fuel(bytes);
                    if limit.saturating_sub(used) < extra {
                        break 'f false;
                    }
                    let Some(slice) = self.stack.get(start..) else {
                        break 'f false;
                    };
                    let items = slice.to_vec();
                    let Some(v) = self.heap.alloc_precharged_fuel(
                        HeapObj::Record {
                            type_id,
                            fields: items,
                        },
                        bytes,
                    ) else {
                        break 'f false;
                    };
                    used = used.wrapping_add(extra);
                    self.stack.truncate(start);
                    self.stack.push(v);
                    true
                }
                FastOp::FieldGet(field) => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    let Some(&rec @ Value::HeapRef(rec_idx)) = self.stack.last() else {
                        break 'f false;
                    };
                    let Ok(HeapObj::Record { fields, .. }) = self.heap.get(rec_idx) else {
                        break 'f false;
                    };
                    let Some(&v) = fields.get(usize::from(field)) else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    if let Some(top) = self.stack.last_mut() {
                        *top = v;
                    }
                    self.heap.release(rec);
                    true
                }
                FastOp::IsVariant(expected) => 'f: {
                    let len = self.stack.len();
                    if len <= stack_base || len >= stack_limit {
                        break 'f false;
                    }
                    let Some(&top) = self.stack.last() else {
                        break 'f false;
                    };
                    let tag = match top {
                        Value::EmptyVariant { variant_idx, .. } => u32::from(variant_idx),
                        Value::HeapRef(idx) => match self.heap.get(idx) {
                            Ok(HeapObj::Variant { variant_idx, .. }) => u32::from(*variant_idx),
                            _ => break 'f false,
                        },
                        _ => break 'f false,
                    };
                    self.stack.push(Value::Bool(tag == expected));
                    true
                }
                FastOp::VariantGet(field) => 'f: {
                    let len = self.stack.len();
                    if len <= stack_base || len >= stack_limit {
                        break 'f false;
                    }
                    let Some(&Value::HeapRef(idx)) = self.stack.last() else {
                        break 'f false;
                    };
                    let Ok(HeapObj::Variant { fields, .. }) = self.heap.get(idx) else {
                        break 'f false;
                    };
                    let Some(&v) = fields.get(usize::from(field)) else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    self.stack.push(v);
                    true
                }
                FastOp::MakeList(count) => 'f: {
                    let Ok(n) = to_usize(count) else {
                        break 'f false;
                    };
                    let Some(start) = self.stack.len().checked_sub(n).filter(|&s| s >= stack_base)
                    else {
                        break 'f false;
                    };
                    if start >= stack_limit {
                        break 'f false;
                    }
                    let bytes = list_logical_bytes(len_u64(n));
                    let extra = alloc_fuel(bytes);
                    if limit.saturating_sub(used) < extra {
                        break 'f false;
                    }
                    let items = if n == 0 {
                        Vec::new()
                    } else {
                        let Some(slice) = self.stack.get(start..) else {
                            break 'f false;
                        };
                        slice.to_vec()
                    };
                    let Some(v) = self.heap.alloc_precharged_fuel(HeapObj::List(items), bytes)
                    else {
                        break 'f false;
                    };
                    used = used.wrapping_add(extra);
                    self.stack.truncate(start);
                    self.stack.push(v);
                    true
                }
                FastOp::ListLen => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    let Some(&list @ Value::HeapRef(list_idx)) = self.stack.last() else {
                        break 'f false;
                    };
                    let Ok(HeapObj::List(items)) = self.heap.get(list_idx) else {
                        break 'f false;
                    };
                    let Ok(n) = i64::try_from(items.len()) else {
                        break 'f false;
                    };
                    if let Some(top) = self.stack.last_mut() {
                        *top = Value::Int(n);
                    }
                    self.heap.release(list);
                    true
                }
                FastOp::ListGet => 'f: {
                    if self.stack.len() < stack_base.saturating_add(2) {
                        break 'f false;
                    }
                    let [.., list @ Value::HeapRef(list_idx), Value::Int(i)] =
                        *self.stack.as_slice()
                    else {
                        break 'f false;
                    };
                    let Ok(HeapObj::List(items)) = self.heap.get(list_idx) else {
                        break 'f false;
                    };
                    let Some(&v) = checked_index(i, items.len()).and_then(|i| items.get(i)) else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    self.stack.pop();
                    if let Some(top) = self.stack.last_mut() {
                        *top = v;
                    }
                    self.heap.release(list);
                    true
                }
                FastOp::ListSet => 'f: {
                    if self.stack.len() < stack_base.saturating_add(3) {
                        break 'f false;
                    }
                    let [.., Value::HeapRef(list_idx), Value::Int(i), val] = *self.stack.as_slice()
                    else {
                        break 'f false;
                    };
                    let Some(items) = self.heap.unique_list_mut(list_idx) else {
                        break 'f false;
                    };
                    let Some(dst) = checked_index(i, items.len()).and_then(|i| items.get_mut(i))
                    else {
                        break 'f false;
                    };
                    let old = mem::replace(dst, val);
                    self.stack.pop();
                    self.stack.pop();
                    if old.is_heap() {
                        self.heap.release(old);
                    }
                    true
                }
                FastOp::ListPush => 'f: {
                    if self.stack.len() < stack_base.saturating_add(2) {
                        break 'f false;
                    }
                    let [.., Value::HeapRef(list_idx), val] = *self.stack.as_slice() else {
                        break 'f false;
                    };
                    if !self.heap.unique_list_push(list_idx, val) {
                        break 'f false;
                    }
                    self.stack.pop();
                    true
                }
                FastOp::Builtin(id) => 'f: {
                    match id {
                        BUILTIN_STRING_BYTE_LEN | BUILTIN_STRING_IS_EMPTY => {
                            if self.stack.len() <= stack_base {
                                break 'f false;
                            }
                            let Some(&sv) = self.stack.last() else {
                                break 'f false;
                            };
                            let Ok(s) = self.heap.str_ref(sv, program) else {
                                break 'f false;
                            };
                            let res = if id == BUILTIN_STRING_BYTE_LEN {
                                let Ok(n) = i64::try_from(s.len()) else {
                                    break 'f false;
                                };
                                Value::Int(n)
                            } else {
                                Value::Bool(s.is_empty())
                            };
                            if let Some(top) = self.stack.last_mut() {
                                *top = res;
                            }
                            if sv.is_heap() {
                                self.heap.release(sv);
                            }
                            true
                        }
                        BUILTIN_LIST_IS_EMPTY => {
                            if self.stack.len() <= stack_base {
                                break 'f false;
                            }
                            let Some(&lv @ Value::HeapRef(list_idx)) = self.stack.last() else {
                                break 'f false;
                            };
                            let Ok(HeapObj::List(items)) = self.heap.get(list_idx) else {
                                break 'f false;
                            };
                            let empty = items.is_empty();
                            if let Some(top) = self.stack.last_mut() {
                                *top = Value::Bool(empty);
                            }
                            self.heap.release(lv);
                            true
                        }
                        BUILTIN_STRING_MATCHES_GLOB
                        | BUILTIN_STRING_STARTS_WITH
                        | BUILTIN_STRING_ENDS_WITH => {
                            if self.stack.len() < stack_base.saturating_add(2) {
                                break 'f false;
                            }
                            let [.., lhs, rhs] = *self.stack.as_slice() else {
                                break 'f false;
                            };
                            let (Ok(text), Ok(pat)) = (
                                self.heap.str_ref(lhs, program),
                                self.heap.str_ref(rhs, program),
                            ) else {
                                break 'f false;
                            };
                            let extra = if id == BUILTIN_STRING_MATCHES_GLOB {
                                glob_fuel(len_u64(pat.len()), len_u64(text.len()))
                            } else {
                                work_fuel(len_u64(text.len().min(pat.len())))
                            };
                            if limit.saturating_sub(used) < extra {
                                break 'f false;
                            }
                            let matched = match id {
                                BUILTIN_STRING_MATCHES_GLOB => builtins::glob_match(pat, text),
                                BUILTIN_STRING_STARTS_WITH => text.starts_with(pat),
                                _ => text.ends_with(pat),
                            };
                            used = used.wrapping_add(extra);
                            self.stack.pop();
                            if let Some(top) = self.stack.last_mut() {
                                *top = Value::Bool(matched);
                            }
                            if lhs.is_heap() {
                                self.heap.release(lhs);
                            }
                            if rhs.is_heap() {
                                self.heap.release(rhs);
                            }
                            true
                        }
                        _ => false,
                    }
                }
                FastOp::Call(func_idx) => 'f: {
                    let Some(callee) = plan.funcs.get(to_usize(func_idx).unwrap_or(usize::MAX))
                    else {
                        break 'f false;
                    };
                    let argc = usize::from(callee.argc);
                    let Some(args_start) = self
                        .stack
                        .len()
                        .checked_sub(argc)
                        .filter(|&s| s >= stack_base)
                    else {
                        break 'f false;
                    };
                    if self.frames.len() >= max_depth
                        || limit.saturating_sub(used) < callee.alloc_fuel
                    {
                        break 'f false;
                    }
                    let path = match (plan.leaves.get(usize::from(callee.leaf)), self.stack.last())
                    {
                        (Some(leaf), Some(&Value::Int(n))) => Some(leaf.path(n)),
                        _ => None,
                    };
                    let (entry_pc, entry_last_pc, extra) = match path {
                        Some(LeafPath::ReturnArg) => {
                            let total = callee.alloc_fuel.wrapping_add(LEAF_RETURN_FUEL);
                            if used.saturating_add(total) <= stop
                                && self.heap.meter.touch_mem(callee.bytes)
                            {
                                used = used.wrapping_add(total);
                                break 'f true;
                            }
                            (0, 0, callee.alloc_fuel)
                        }
                        Some(&LeafPath::ReturnImm(v)) => {
                            let total = callee.alloc_fuel.wrapping_add(LEAF_RETURN_FUEL);
                            if used.saturating_add(total) <= stop
                                && self.heap.meter.touch_mem(callee.bytes)
                            {
                                if let Some(top) = self.stack.last_mut() {
                                    *top = v;
                                }
                                used = used.wrapping_add(total);
                                break 'f true;
                            }
                            (0, 0, callee.alloc_fuel)
                        }
                        Some(&LeafPath::Enter(entry))
                            if used.saturating_add(
                                callee.alloc_fuel.wrapping_add(LEAF_ENTRY_FUEL),
                            ) <= stop =>
                        {
                            (
                                to_usize(entry).unwrap_or(usize::MAX),
                                LEAF_ENTRY_LAST_PC,
                                callee.alloc_fuel.wrapping_add(LEAF_ENTRY_FUEL),
                            )
                        }
                        _ => (0, 0, callee.alloc_fuel),
                    };
                    if self.heap.meter.reserve_mem(callee.bytes).is_err() {
                        break 'f false;
                    }
                    used = used.wrapping_add(extra);
                    if let Some(f) = self.frames.last_mut() {
                        f.pc = u32::try_from(pc).unwrap_or(u32::MAX);
                        f.last_pc = u32::try_from(last_pc).unwrap_or(u32::MAX);
                    }
                    let new_locals_base = self.locals.len();
                    let callee_locals = usize::from(callee.local_count);
                    if argc == 1 && callee_locals == 1 {
                        if let Some(arg0) = self.stack.pop() {
                            self.locals.push(arg0);
                        }
                    } else {
                        if let Some(args) = self.stack.get(args_start..) {
                            self.locals.extend_from_slice(args);
                        }
                        self.stack.truncate(args_start);
                        if callee_locals > argc {
                            self.locals
                                .resize(new_locals_base.saturating_add(callee_locals), Value::Unit);
                        }
                    }
                    enter_frame!(
                        func_idx,
                        callee,
                        new_locals_base,
                        args_start,
                        entry_pc,
                        entry_last_pc
                    );
                    true
                }
                FastOp::Ret => 'f: {
                    let stack_len = self.stack.len();
                    let Some(&parent) = self
                        .frames
                        .len()
                        .checked_sub(2)
                        .and_then(|i| self.frames.get(i))
                    else {
                        break 'f false;
                    };
                    if stack_len <= stack_base
                        || stack_base >= parent.stack_base.saturating_add(parent.max_stack())
                    {
                        break 'f false;
                    }
                    if stack_len == stack_base.wrapping_add(1) {
                        pop_nested_frame_finish!(parent);
                    } else {
                        let Some(r) = self.stack.pop() else {
                            break 'f false;
                        };
                        pop_nested_frame!(parent, r);
                    }
                    true
                }
                FastOp::Slow => false,
            };
            if handled {
                continue;
            }
            let depth = self.frames.len();
            match self.slow_step(raw_code, cur_pc, pc, last_pc, used, host)? {
                Flow::Continue => {}
                flow => return Ok(flow),
            }
            used = self.heap.meter.fuel_used();
            if self.frames.len() == depth
                && let Some(f) = self.frames.last()
            {
                pc = to_usize(f.pc).unwrap_or(usize::MAX);
                last_pc = to_usize(f.last_pc).unwrap_or(usize::MAX);
            } else {
                load_frame!();
            }
        }
    }

    /// Release any leftover operand-stack values of a returning frame above `base`.
    #[cold]
    #[inline(never)]
    fn release_stack_from(&mut self, base: usize) {
        if let Some(extra_stack) = self.stack.get(base..) {
            for &sv in extra_stack {
                if sv.is_heap() {
                    self.heap.release(sv);
                }
            }
        }
        self.stack.truncate(base);
    }

    /// Release all locals of a returning frame starting at `base`.
    #[inline(never)]
    fn release_locals_from(&mut self, base: usize) {
        if let Some(frame_locals) = self.locals.get(base..) {
            for &lv in frame_locals {
                if lv.is_heap() {
                    self.heap.release(lv);
                }
            }
        }
        self.locals.truncate(base);
    }

    /// Cold single-instruction fallback from `run_planned` so the hot dispatch loop keeps
    /// registers intact without spilling around `self.step`.
    #[cold]
    #[inline(never)]
    fn slow_step(
        &mut self,
        raw_code: &[u32],
        cur_pc: usize,
        pc: usize,
        last_pc: usize,
        used: u64,
        host: &mut dyn Host,
    ) -> Result<Flow, Fault> {
        let Some(&word) = raw_code.get(cur_pc) else {
            if let Some(f) = self.frames.last_mut() {
                f.pc = u32::try_from(pc).unwrap_or(u32::MAX);
                f.last_pc = u32::try_from(last_pc).unwrap_or(u32::MAX);
            }
            self.heap.meter.set_fuel_used(used);
            return Err(Fault::from(TrapKind::BadBytecode));
        };
        let [op_byte, ..] = word.to_le_bytes();
        let operand = word >> 8;
        let Some(op) = Op::from_byte(op_byte) else {
            if let Some(f) = self.frames.last_mut() {
                f.pc = u32::try_from(pc).unwrap_or(u32::MAX);
                f.last_pc = u32::try_from(last_pc).unwrap_or(u32::MAX);
            }
            self.heap.meter.set_fuel_used(used.wrapping_sub(1));
            return Err(Fault::from(TrapKind::BadBytecode));
        };
        if let Some(f) = self.frames.last_mut() {
            f.pc = u32::try_from(pc).unwrap_or(u32::MAX);
            f.last_pc = u32::try_from(last_pc).unwrap_or(u32::MAX);
        }
        self.heap.meter.set_fuel_used(used);
        self.step(op, operand, host)
    }

    /// Run the guarded loop `lp` in the frame whose locals start at `base`; see
    /// [`run_loop`].
    fn run_loop(&mut self, lp: &LoopPlan, base: usize, fuel: &mut u64, stop: u64) -> LoopRun {
        match self.locals.get_mut(base..) {
            Some(locals) => run_loop(lp, locals, self.heap, fuel, stop),
            None => LoopRun::Miss,
        }
    }

    /// Run the guarded scan `sp` in the frame whose locals start at `base`; see
    /// [`run_scan`].
    fn run_scan(&mut self, sp: &ScanPlan, base: usize, fuel: &mut u64, stop: u64) -> ScanRun {
        match self.locals.get_mut(base..) {
            Some(locals) => run_scan(sp, locals, self.heap, fuel, stop),
            None => ScanRun::Miss,
        }
    }

    /// Complete a deferred host call: charge the host's fuel, then import its reply.
    fn provide(
        &mut self,
        extern_idx: u32,
        reply: Result<HostValue, HostError>,
        host_fuel: u64,
    ) -> Result<(), Fault> {
        let program = self.program;
        let ext = program
            .externs
            .get(to_usize(extern_idx)?)
            .ok_or(TrapKind::BadBytecode)?;
        self.heap.meter.charge_fuel(host_fuel)?;
        let hv = reply.map_err(|e| Fault {
            kind: TrapKind::HostError,
            message: Some(e.message),
        })?;
        let v = import_host_value_owned(hv, &ext.sig.ret, program, self.heap)?;
        self.push(v)?;
        Ok(())
    }

    #[allow(clippy::too_many_lines)] // one flat arm per opcode keeps dispatch auditable
    fn step(&mut self, op: Op, operand: u32, host: &mut dyn Host) -> Result<Flow, Fault> {
        match op {
            Op::Nop => {}
            Op::Unit => self.push(Value::Unit)?,
            Op::True => self.push(Value::Bool(true))?,
            Op::False => self.push(Value::Bool(false))?,
            Op::Const => self.op_const(operand)?,
            Op::Pop => {
                let v = self.pop()?;
                self.heap.release(v);
            }
            Op::Dup => {
                let v = self.peek(0)?;
                self.heap.retain(v)?;
                self.push(v)?;
            }
            Op::Load => {
                let v = *self.local_mut(operand)?;
                self.heap.retain(v)?;
                self.push(v)?;
            }
            Op::Store => {
                let v = self.pop()?;
                match self.local_mut(operand) {
                    Ok(slot) => {
                        let old = mem::replace(slot, v);
                        self.heap.release(old);
                    }
                    Err(kind) => {
                        self.heap.release(v);
                        return Err(kind.into());
                    }
                }
            }
            Op::Take => {
                let old = mem::replace(self.local_mut(operand)?, Value::Unit);
                self.push(old)?;
            }
            Op::Jump => self.jump(operand)?,
            Op::JumpIfFalse => {
                if !self.pop_bool()? {
                    self.jump(operand)?;
                }
            }
            Op::JumpIfTrue => {
                if self.pop_bool()? {
                    self.jump(operand)?;
                }
            }
            Op::Call => self.op_call(operand)?,
            Op::CallHost => return self.op_call_host(operand, host),
            Op::Builtin => self.op_builtin(operand)?,
            Op::Ret => return self.op_ret(),
            Op::Trap => {
                return Err(TrapKind::from_code(operand)
                    .unwrap_or(TrapKind::BadBytecode)
                    .into());
            }
            Op::AddI | Op::SubI | Op::MulI | Op::DivI | Op::RemI => {
                let b = self.pop_int()?;
                let a = self.pop_int()?;
                let r = int_binop(op, a, b)?;
                self.push(Value::Int(r))?;
            }
            Op::NegI => {
                let a = self.pop_int()?;
                let r = a.checked_neg().ok_or(TrapKind::IntegerOverflow)?;
                self.push(Value::Int(r))?;
            }
            Op::LtI | Op::LeI => {
                let b = self.pop_int()?;
                let a = self.pop_int()?;
                let r = if op == Op::LtI { a < b } else { a <= b };
                self.push(Value::Bool(r))?;
            }
            Op::AddF | Op::SubF | Op::MulF | Op::DivF => {
                let b = self.pop_float()?;
                let a = self.pop_float()?;
                let r = match op {
                    Op::AddF => a + b,
                    Op::SubF => a - b,
                    Op::MulF => a * b,
                    _ => a / b,
                };
                self.push(Value::Float(canonicalize_float(r)?))?;
            }
            Op::NegF => {
                let a = self.pop_float()?;
                self.push(Value::Float(canonicalize_float(-a)?))?;
            }
            Op::LtF | Op::LeF => {
                let b = self.pop_float()?;
                let a = self.pop_float()?;
                let r = if op == Op::LtF { a < b } else { a <= b };
                self.push(Value::Bool(r))?;
            }
            Op::Not => {
                let b = self.pop_bool()?;
                self.push(Value::Bool(!b))?;
            }
            Op::Eq => self.op_eq()?,
            Op::LtS | Op::LeS => self.op_str_cmp(op == Op::LtS)?,
            Op::Concat => self.op_concat(operand)?,
            Op::ToDisplay => self.op_to_display()?,
            Op::MakeRecord => self.op_make_record(operand)?,
            Op::FieldGet => self.op_field_get(operand)?,
            Op::FieldSet => self.op_field_set(operand)?,
            Op::FieldTake => self.op_field_take(operand)?,
            Op::MakeVariant => self.op_make_variant(operand)?,
            Op::IsVariant => {
                let (_, tag) = variant_tag(self.heap, self.peek(0)?)?;
                self.push(Value::Bool(u32::from(tag) == operand))?;
            }
            Op::VariantGet => {
                let fields = variant_fields(self.heap, self.peek(0)?)?;
                let v = *fields
                    .get(to_usize(operand)?)
                    .ok_or(TrapKind::BadBytecode)?;
                self.heap.retain(v)?;
                self.push(v)?;
            }
            Op::MakeList => self.op_make_list(operand)?,
            Op::ListLen => {
                let list = self.peek(0)?;
                let len = int_value(list_items(self.heap, list)?.len())?;
                self.discard(1)?;
                self.push(len)?;
            }
            Op::ListGet => self.op_list_get()?,
            Op::ListSet => self.op_list_set()?,
            Op::ListTake => self.op_list_take()?,
            Op::ListPush => self.op_list_push()?,
            Op::ListPop => self.op_list_pop()?,
            Op::MakeMap => self.op_make_map(operand)?,
            Op::MapLen => {
                let map = self.peek(0)?;
                let len = int_value(map_entries(self.heap, map)?.len())?;
                self.discard(1)?;
                self.push(len)?;
            }
            Op::MapGet => self.op_map_get()?,
            Op::MapInsert => self.op_map_insert()?,
            Op::MapTake => self.op_map_take()?,
            Op::MapRemove => self.op_map_remove()?,
            Op::MapEntryAt => self.op_map_entry_at()?,
            Op::AssertEq => self.op_assert_eq()?,
            Op::JsonDecode => self.op_json_decode(operand)?,
            Op::JsonEncode => self.op_json_encode(operand)?,
        }
        Ok(Flow::Continue)
    }

    fn jump(&mut self, target: u32) -> Result<(), TrapKind> {
        let program = self.program;
        let frame = self.frames.last_mut().ok_or(TrapKind::BadBytecode)?;
        let code_len = program
            .funcs
            .get(to_usize(frame.func_idx)?)
            .ok_or(TrapKind::BadBytecode)?
            .code_len;
        if target >= code_len {
            return bad();
        }
        frame.pc = target;
        Ok(())
    }

    fn op_const(&mut self, idx: u32) -> Result<(), TrapKind> {
        let program = self.program;
        let v = match program.consts.get(to_usize(idx)?) {
            Some(ConstValue::Int(n)) => Value::Int(*n),
            Some(ConstValue::Float(f)) => Value::Float(canonicalize_float(*f)?),
            Some(ConstValue::String(id)) => {
                if to_usize(*id)? >= program.strings.len() {
                    return bad();
                }
                Value::ConstStr(*id)
            }
            None => return bad(),
        };
        self.push(v)
    }

    fn op_call(&mut self, func_idx: u32) -> Result<(), TrapKind> {
        let func = self
            .program
            .funcs
            .get(to_usize(func_idx)?)
            .ok_or(TrapKind::BadBytecode)?;
        let argc = func.sig.params.len();
        self.require(argc)?;
        self.check_depth()?;
        self.enter(func_idx, argc, true)
    }

    fn op_call_host(&mut self, extern_idx: u32, host: &mut dyn Host) -> Result<Flow, Fault> {
        let program = self.program;
        let ext = program
            .externs
            .get(to_usize(extern_idx)?)
            .ok_or(TrapKind::BadBytecode)?;
        let params = &ext.sig.params;
        let arg_count = params.len();
        let mut total = 0u64;
        let mut complete = true;
        for (&v, ty) in self.top_values(arg_count)?.iter().zip(params) {
            if !measure_export(v, ty, program, self.heap, &mut total)? {
                complete = false;
                break;
            }
        }
        self.heap
            .meter
            .charge_fuel(1u64.saturating_add(work_fuel(total)))?;
        if !complete {
            return Err(TrapKind::OutOfFuel.into());
        }
        let mut host_args = Vec::with_capacity(arg_count);
        for (&v, ty) in self.top_values(arg_count)?.iter().zip(params) {
            host_args.push(export_uncharged(v, ty, program, self.heap)?);
        }
        self.discard(arg_count)?;
        let mut ctx = HostCtx::new(&mut self.heap.meter);
        let result = host.call_step(extern_idx, &host_args, &mut ctx);
        let exhausted = ctx.fuel_exhausted();
        if exhausted {
            return Err(TrapKind::OutOfFuel.into());
        }
        let reply = result.map_err(|e| Fault {
            kind: TrapKind::HostError,
            message: Some(e.message),
        })?;
        let hv = match reply {
            HostReply::Value(hv) => hv,
            HostReply::Pending => {
                return Ok(Flow::Pending(PendingCall {
                    extern_idx,
                    args: host_args,
                }));
            }
        };
        drop(host_args);
        let v = import_host_value_owned(hv, &ext.sig.ret, program, self.heap)?;
        self.push(v)?;
        Ok(Flow::Continue)
    }

    fn op_builtin(&mut self, id: u32) -> Result<(), TrapKind> {
        let builtin = BuiltinId::from_id(id).ok_or(TrapKind::BadBytecode)?;
        let n = to_usize(builtin.arity())?;
        let mut buf = [Value::Unit; 3];
        let dest = buf.get_mut(..n).ok_or(TrapKind::BadBytecode)?;
        dest.copy_from_slice(self.top_values(n)?);
        self.forget(n)?;
        let args = buf.get(..n).ok_or(TrapKind::BadBytecode)?;
        let r = builtins::call_builtin(builtin, self.program, self.heap, args)?;
        self.push(r)
    }

    fn op_ret(&mut self) -> Result<Flow, Fault> {
        let func_idx = self.frame()?.func_idx;
        let r = self.pop()?;
        if self.frames.len() > 1 {
            self.leave_frame();
            self.push(r)?;
            return Ok(Flow::Continue);
        }
        let program = self.program;
        let exported = match program.funcs.get(to_usize(func_idx)?) {
            Some(func) => export_host_value(r, &func.sig.ret, program, self.heap),
            None => bad(),
        };
        self.heap.release(r);
        let value = exported?;
        self.leave_frame();
        if self.heap.live_objects() != 0 || self.heap.live_bytes() != 0 {
            return Err(Fault {
                kind: TrapKind::BadBytecode,
                message: Some(String::from(
                    "arena not empty after the root frame returned",
                )),
            });
        }
        Ok(Flow::Done(value))
    }

    fn op_assert_eq(&mut self) -> Result<(), Fault> {
        let right = self.peek(0)?;
        let left = self.peek(1)?;
        let eq = values_equal(self.heap, self.program, left, right)?;
        self.discard(2)?;
        if eq {
            Ok(())
        } else {
            Err(Fault {
                kind: TrapKind::AssertionFailed,
                message: Some(String::from("assertion failed: left != right")),
            })
        }
    }

    fn type_ref(&self, idx: u32) -> Result<&'a morrow_core::TypeRef, TrapKind> {
        self.program
            .type_refs
            .get(to_usize(idx)?)
            .ok_or(TrapKind::BadBytecode)
    }

    fn op_json_decode(&mut self, type_ref_idx: u32) -> Result<(), TrapKind> {
        let ty = self.type_ref(type_ref_idx)?;
        let input = self.peek(0)?;
        let result = json_codec::decode(self.program, self.heap, input, ty)?;
        self.forget(1)?;
        self.heap.release(input);
        self.push(result)
    }

    fn op_json_encode(&mut self, type_ref_idx: u32) -> Result<(), TrapKind> {
        let ty = self.type_ref(type_ref_idx)?;
        let value = self.peek(0)?;
        let out = json_codec::encode(self.program, self.heap, value, ty)?;
        self.forget(1)?;
        self.heap.release(value);
        self.push(out)
    }

    fn op_eq(&mut self) -> Result<(), TrapKind> {
        let b = self.peek(0)?;
        let a = self.peek(1)?;
        let eq = values_equal(self.heap, self.program, a, b)?;
        self.discard(2)?;
        self.push(Value::Bool(eq))
    }

    fn op_str_cmp(&mut self, strict: bool) -> Result<(), TrapKind> {
        let rhs = self.peek(0)?;
        let lhs = self.peek(1)?;
        let min =
            str_len(self.heap, self.program, lhs)?.min(str_len(self.heap, self.program, rhs)?);
        self.heap.meter.charge_fuel(work_fuel(len_u64(min)))?;
        let lhs_bytes = self.heap.str_ref(lhs, self.program)?.as_bytes();
        let rhs_bytes = self.heap.str_ref(rhs, self.program)?.as_bytes();
        let r = if strict {
            lhs_bytes < rhs_bytes
        } else {
            lhs_bytes <= rhs_bytes
        };
        self.discard(2)?;
        self.push(Value::Bool(r))
    }

    fn op_concat(&mut self, count: u32) -> Result<(), TrapKind> {
        let n = to_usize(count)?;
        let parts = self.top_values(n)?;
        let mut total = 0usize;
        for &part in parts {
            total = total
                .checked_add(str_len(self.heap, self.program, part)?)
                .ok_or(TrapKind::OutOfMemory)?;
        }
        ensure_alloc(self.heap, string_logical_bytes(len_u64(total)))?;
        let mut out = String::with_capacity(total);
        for &part in self.top_values(n)? {
            out.push_str(self.heap.str_ref(part, self.program)?);
        }
        let v = self.heap.alloc_string(out)?;
        if let Err(kind) = self.discard(n) {
            self.heap.release(v);
            return Err(kind);
        }
        self.push(v)
    }

    fn op_to_display(&mut self) -> Result<(), TrapKind> {
        let text = match self.peek(0)? {
            Value::Int(n) => alloc::format!("{n}"),
            Value::Bool(b) => String::from(if b { "true" } else { "false" }),
            Value::Float(f) => format_float_canonical(f),
            v @ (Value::ConstStr(_) | Value::HeapRef(_)) => {
                // Strings pass through unchanged; anything else on the heap is malformed.
                self.heap.str_ref(v, self.program)?;
                return Ok(());
            }
            _ => return bad(),
        };
        ensure_alloc(self.heap, string_logical_bytes(len_u64(text.len())))?;
        let v = self.heap.alloc_string(text)?;
        self.forget(1)?;
        self.push(v)
    }

    /// Allocate an object whose children are the top `n` stack values. The values stay on
    /// the stack (and owned by it) until the allocation succeeds.
    fn alloc_from_stack(
        &mut self,
        n: usize,
        build: impl FnOnce(Vec<Value>) -> HeapObj,
    ) -> Result<(), TrapKind> {
        let items = self.top_values(n)?.to_vec();
        let obj = build(items);
        ensure_alloc(self.heap, obj.logical_bytes())?;
        let v = self.heap.alloc(obj)?;
        self.forget(n)?;
        self.push(v)
    }

    fn op_make_record(&mut self, type_id: u32) -> Result<(), TrapKind> {
        let tid = u16::try_from(type_id).map_err(|_| TrapKind::BadBytecode)?;
        let Some(TypeDef::Record { fields, .. }) = self.program.types.get(TypeId(tid)) else {
            return bad();
        };
        self.alloc_from_stack(fields.len(), |fields| HeapObj::Record {
            type_id: tid,
            fields,
        })
    }

    fn op_field_get(&mut self, field: u32) -> Result<(), TrapKind> {
        let rec = self.peek(0)?;
        let v = *record_fields(self.heap, rec)?
            .get(to_usize(field)?)
            .ok_or(TrapKind::BadBytecode)?;
        self.heap.retain(v)?;
        self.forget(1)?;
        self.heap.release(rec);
        self.push(v)
    }

    /// Make the container `n` slots below the top unique (COW) and update that slot.
    fn unique_at(&mut self, n: usize) -> Result<u32, TrapKind> {
        let v = self.peek(n)?;
        let idx = self.heap.make_unique(v)?;
        self.set_peek(n, Value::HeapRef(idx))?;
        Ok(idx)
    }

    fn op_field_set(&mut self, field: u32) -> Result<(), TrapKind> {
        let val = self.peek(0)?;
        let field = to_usize(field)?;
        if field >= record_fields(self.heap, self.peek(1)?)?.len() {
            return bad();
        }
        let idx = self.unique_at(1)?;
        let old = self.heap.mutate_unique(idx, 0, |obj| match obj {
            HeapObj::Record { fields, .. } => fields
                .get_mut(field)
                .map(|slot| mem::replace(slot, val))
                .ok_or(TrapKind::BadBytecode),
            _ => bad(),
        })?;
        self.forget(1)?;
        self.heap.release(old);
        Ok(())
    }

    fn op_field_take(&mut self, field: u32) -> Result<(), TrapKind> {
        let field = to_usize(field)?;
        if field >= record_fields(self.heap, self.peek(0)?)?.len() {
            return bad();
        }
        let idx = self.unique_at(0)?;
        let old = self.heap.mutate_unique(idx, 0, |obj| match obj {
            HeapObj::Record { fields, .. } => fields
                .get_mut(field)
                .map(|slot| mem::replace(slot, Value::Unit))
                .ok_or(TrapKind::BadBytecode),
            _ => bad(),
        })?;
        self.push(old)
    }

    fn variant_arity(&self, type_id: u16, variant_idx: u8) -> Result<usize, TrapKind> {
        match (type_id, variant_idx) {
            (t, 0) if t == OPTION_TYPE_ID.0 => Ok(0),
            (t, 1) if t == OPTION_TYPE_ID.0 => Ok(1),
            (t, 0 | 1) if t == RESULT_TYPE_ID.0 => Ok(1),
            _ => match self.program.types.get(TypeId(type_id)) {
                Some(TypeDef::Enum { variants, .. }) => variants
                    .get(usize::from(variant_idx))
                    .map(|v| v.payload.len())
                    .ok_or(TrapKind::BadBytecode),
                _ => bad(),
            },
        }
    }

    fn op_make_variant(&mut self, packed: u32) -> Result<(), TrapKind> {
        let (type_id, variant_idx) = unpack_variant(packed).ok_or(TrapKind::BadBytecode)?;
        let arity = self.variant_arity(type_id, variant_idx)?;
        if arity == 0 {
            return self.push(Value::EmptyVariant {
                type_id,
                variant_idx,
            });
        }
        self.alloc_from_stack(arity, |fields| HeapObj::Variant {
            type_id,
            variant_idx,
            fields,
        })
    }

    fn op_make_list(&mut self, count: u32) -> Result<(), TrapKind> {
        let n = to_usize(count)?;
        self.alloc_from_stack(n, HeapObj::List)
    }

    /// Bounds-checked list index for the list `list_depth` slots below an `Int` index on top.
    fn list_index(&self, list_depth: usize, idx_depth: usize) -> Result<usize, TrapKind> {
        let idx = self.peek_int(idx_depth)?;
        let len = list_items(self.heap, self.peek(list_depth)?)?.len();
        checked_index(idx, len).ok_or(TrapKind::IndexOutOfBounds)
    }

    fn op_list_get(&mut self) -> Result<(), TrapKind> {
        let i = self.list_index(1, 0)?;
        let list = self.peek(1)?;
        let v = *list_items(self.heap, list)?
            .get(i)
            .ok_or(TrapKind::BadBytecode)?;
        self.heap.retain(v)?;
        self.forget(2)?;
        self.heap.release(list);
        self.push(v)
    }

    fn swap_list_elem(&mut self, idx: u32, i: usize, val: Value) -> Result<Value, TrapKind> {
        self.heap.mutate_unique(idx, 0, |obj| match obj {
            HeapObj::List(items) => items
                .get_mut(i)
                .map(|slot| mem::replace(slot, val))
                .ok_or(TrapKind::BadBytecode),
            _ => bad(),
        })
    }

    fn op_list_set(&mut self) -> Result<(), TrapKind> {
        let val = self.peek(0)?;
        let i = self.list_index(2, 1)?;
        let idx = self.unique_at(2)?;
        let old = self.swap_list_elem(idx, i, val)?;
        self.forget(2)?;
        self.heap.release(old);
        Ok(())
    }

    fn op_list_take(&mut self) -> Result<(), TrapKind> {
        let i = self.list_index(1, 0)?;
        let idx = self.unique_at(1)?;
        let old = self.swap_list_elem(idx, i, Value::Unit)?;
        self.forget(1)?;
        self.push(old)
    }

    fn op_list_push(&mut self) -> Result<(), TrapKind> {
        let val = self.peek(0)?;
        list_items(self.heap, self.peek(1)?)?;
        let idx = self.unique_at(1)?;
        let growth = i64::try_from(list_logical_bytes(1).saturating_sub(list_logical_bytes(0)))
            .map_err(|_| TrapKind::OutOfMemory)?;
        self.heap.mutate_unique(idx, growth, |obj| match obj {
            HeapObj::List(items) => {
                items.push(val);
                Ok(())
            }
            _ => bad(),
        })?;
        self.forget(1)
    }

    fn op_list_pop(&mut self) -> Result<(), TrapKind> {
        list_items(self.heap, self.peek(0)?)?;
        let idx = self.unique_at(0)?;
        let Some(&last) = list_items(self.heap, Value::HeapRef(idx))?.last() else {
            return self.push(none());
        };
        // Allocate the `Some` wrapper before shrinking the list (outputs before inputs).
        let opt = some_owned_borrowed(self.heap, last)?;
        self.heap.mutate_unique(idx, 0, |obj| match obj {
            HeapObj::List(items) => items.pop().map(drop).ok_or(TrapKind::BadBytecode),
            _ => bad(),
        })?;
        self.push(opt)
    }

    fn op_make_map(&mut self, pair_count: u32) -> Result<(), TrapKind> {
        let n = to_usize(pair_count)?
            .checked_mul(2)
            .ok_or(TrapKind::BadBytecode)?;
        let flat = self.top_values(n)?;
        let mut entries: Vec<(Value, Value)> = Vec::new();
        let mut losers: Vec<Value> = Vec::new();
        let (pairs, rest) = flat.as_chunks::<2>();
        if !rest.is_empty() {
            return bad();
        }
        for &[k, v] in pairs {
            match search_entries(self.heap, self.program, &entries, k)? {
                Ok(pos) => {
                    let slot = entries.get_mut(pos).ok_or(TrapKind::BadBytecode)?;
                    let (old_k, old_v) = mem::replace(slot, (k, v));
                    losers.push(old_k);
                    losers.push(old_v);
                }
                Err(pos) => {
                    // Validate the key type even for the first entry.
                    key_cmp(self.heap, self.program, k, k)?;
                    entries.insert(pos, (k, v));
                }
            }
        }
        let obj = HeapObj::Map(entries);
        ensure_alloc(self.heap, obj.logical_bytes())?;
        let m = self.heap.alloc(obj)?;
        self.forget(n)?;
        for loser in losers {
            self.heap.release(loser);
        }
        self.push(m)
    }

    /// Charge a map lookup/mutation for the map `map_depth` below and key `key_depth` below.
    fn map_charge(
        &mut self,
        map_depth: usize,
        key_depth: usize,
        mutate: bool,
    ) -> Result<(), TrapKind> {
        let key = self.peek(key_depth)?;
        let len = len_u64(map_entries(self.heap, self.peek(map_depth)?)?.len());
        let key_bytes = key_fuel_bytes(self.heap, self.program, key)?;
        let fuel = if mutate {
            map_mutate_fuel(len, key_bytes)
        } else {
            map_lookup_fuel(len, key_bytes)
        };
        self.heap.meter.charge_fuel(fuel)
    }

    fn map_find(&self, map: Value, key: Value) -> Result<Result<usize, usize>, TrapKind> {
        let entries = map_entries(self.heap, map)?;
        search_entries(self.heap, self.program, entries, key)
    }

    fn op_map_get(&mut self) -> Result<(), TrapKind> {
        self.map_charge(1, 0, false)?;
        let key = self.peek(0)?;
        let map = self.peek(1)?;
        let pos = self
            .map_find(map, key)?
            .map_err(|_| TrapKind::KeyNotFound)?;
        let (_, v) = *map_entries(self.heap, map)?
            .get(pos)
            .ok_or(TrapKind::BadBytecode)?;
        self.heap.retain(v)?;
        self.forget(2)?;
        self.heap.release(key);
        self.heap.release(map);
        self.push(v)
    }

    fn op_map_insert(&mut self) -> Result<(), TrapKind> {
        self.map_charge(2, 1, true)?;
        let val = self.peek(0)?;
        let key = self.peek(1)?;
        let idx = self.unique_at(2)?;
        match self.map_find(Value::HeapRef(idx), key)? {
            Ok(pos) => {
                let old = self.heap.mutate_unique(idx, 0, |obj| match obj {
                    HeapObj::Map(entries) => entries
                        .get_mut(pos)
                        .map(|slot| mem::replace(&mut slot.1, val))
                        .ok_or(TrapKind::BadBytecode),
                    _ => bad(),
                })?;
                self.forget(2)?;
                // The existing key stays; the duplicate key from the stack is dropped.
                self.heap.release(key);
                self.heap.release(old);
            }
            Err(pos) => {
                let growth =
                    i64::try_from(map_logical_bytes(1).saturating_sub(map_logical_bytes(0)))
                        .map_err(|_| TrapKind::OutOfMemory)?;
                self.heap.mutate_unique(idx, growth, |obj| match obj {
                    HeapObj::Map(entries) if pos <= entries.len() => {
                        entries.insert(pos, (key, val));
                        Ok(())
                    }
                    _ => bad(),
                })?;
                self.forget(2)?;
            }
        }
        Ok(())
    }

    fn op_map_take(&mut self) -> Result<(), TrapKind> {
        self.map_charge(1, 0, false)?;
        let key = self.peek(0)?;
        let pos = self
            .map_find(self.peek(1)?, key)?
            .map_err(|_| TrapKind::KeyNotFound)?;
        let idx = self.unique_at(1)?;
        let old = self.heap.mutate_unique(idx, 0, |obj| match obj {
            HeapObj::Map(entries) => entries
                .get_mut(pos)
                .map(|slot| mem::replace(&mut slot.1, Value::Unit))
                .ok_or(TrapKind::BadBytecode),
            _ => bad(),
        })?;
        self.forget(1)?;
        self.heap.release(key);
        self.push(old)
    }

    fn op_map_remove(&mut self) -> Result<(), TrapKind> {
        self.map_charge(1, 0, true)?;
        let key = self.peek(0)?;
        let idx = self.unique_at(1)?;
        let opt = match self.map_find(Value::HeapRef(idx), key)? {
            Ok(pos) => {
                let (_, v) = *map_entries(self.heap, Value::HeapRef(idx))?
                    .get(pos)
                    .ok_or(TrapKind::BadBytecode)?;
                // Allocate the `Some` wrapper before shrinking the map (outputs before inputs).
                let opt = some_owned_borrowed(self.heap, v)?;
                let removed_key = self.heap.mutate_unique(idx, 0, |obj| match obj {
                    HeapObj::Map(entries) if pos < entries.len() => Ok(entries.remove(pos).0),
                    _ => bad(),
                })?;
                self.heap.release(removed_key);
                opt
            }
            Err(_) => none(),
        };
        self.forget(1)?;
        self.heap.release(key);
        self.push(opt)
    }

    fn op_map_entry_at(&mut self) -> Result<(), TrapKind> {
        let idx = self.peek_int(0)?;
        let map = self.peek(1)?;
        let entries = map_entries(self.heap, map)?;
        let i = checked_index(idx, entries.len()).ok_or(TrapKind::IndexOutOfBounds)?;
        let (k, v) = *entries.get(i).ok_or(TrapKind::BadBytecode)?;
        self.heap.retain(k)?;
        if let Err(kind) = self.heap.retain(v) {
            self.heap.release(k);
            return Err(kind);
        }
        self.forget(2)?;
        self.heap.release(map);
        // The two pushes reuse the slots just vacated, so neither can overflow.
        self.push(k)?;
        self.push(v)
    }
}

/// `Some(v)` where `v` is still owned by a container that is about to give it up. On
/// failure nothing changes because the wrapper never took ownership.
fn some_owned_borrowed(heap: &mut Heap, v: Value) -> Result<Value, TrapKind> {
    heap.retain(v)?;
    match some_owned(heap, v) {
        Ok(opt) => {
            // Ownership moves from the container to the wrapper: drop the extra count.
            heap.release(v);
            Ok(opt)
        }
        // `some_owned` already released the extra count on failure.
        Err(kind) => Err(kind),
    }
}

fn int_binop(op: Op, a: i64, b: i64) -> Result<i64, TrapKind> {
    match op {
        Op::AddI => a.checked_add(b).ok_or(TrapKind::IntegerOverflow),
        Op::SubI => a.checked_sub(b).ok_or(TrapKind::IntegerOverflow),
        Op::MulI => a.checked_mul(b).ok_or(TrapKind::IntegerOverflow),
        Op::DivI => {
            if b == 0 {
                return Err(TrapKind::DivisionByZero);
            }
            a.checked_div(b).ok_or(TrapKind::IntegerOverflow)
        }
        Op::RemI => {
            if b == 0 {
                return Err(TrapKind::DivisionByZero);
            }
            Ok(a.checked_rem(b).unwrap_or(0))
        }
        _ => bad(),
    }
}
