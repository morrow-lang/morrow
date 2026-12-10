//! Bounded `f"..."` formatting builtins (`Format.debug` and `Format.spec`).
//!
//! Both builtins charge fuel and check logical memory BEFORE allocating the output string:
//! - [`BuiltinId::FormatDebug`] renders any Morrow value deterministically (never truncated)
//!   using an iterative two-pass traversal so deeply nested or DAG-shared values cannot
//!   overflow the native stack or allocate beyond the memory budget.
//! - [`BuiltinId::FormatSpec`] formats scalars (`Int`, `Float`, `Bool`, `String`) under
//!   bounded width (`<= 256`), alignment (`<`, `>`, `^`), zero-padding (`0`), float
//!   precision (`.N`, `<= 256`), and integer radix (`x`, `X`, `b`, `o`).

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use morrow_bytecode::{
    BuiltinId, FORMAT_ALIGN_CENTER, FORMAT_ALIGN_DEFAULT, FORMAT_ALIGN_LEFT, FORMAT_ALIGN_RIGHT,
    FORMAT_RADIX_BIN, FORMAT_RADIX_DEC, FORMAT_RADIX_LOWER_HEX, FORMAT_RADIX_OCT,
    FORMAT_RADIX_UPPER_HEX, PackedFormatSpec, Program,
};
use morrow_core::costs::{string_logical_bytes, work_fuel};
use morrow_core::json::JsonWriter;
use morrow_core::{
    OPTION_TYPE_ID, RESULT_TYPE_ID, TrapKind, TypeDef, TypeId, format_float_canonical,
};

use crate::builtins::{ensure_alloc, len_u64};
use crate::heap::{Heap, HeapObj, Value};

/// Execute `Format.debug` or `Format.spec`.
pub fn dispatch(
    id: BuiltinId,
    program: &Program,
    heap: &mut Heap,
    args: &[Value],
) -> Result<Value, TrapKind> {
    match id {
        BuiltinId::FormatDebug => {
            let val = *args.first().ok_or(TrapKind::BadBytecode)?;
            format_debug(program, heap, val)
        }
        BuiltinId::FormatSpec => {
            let val = *args.first().ok_or(TrapKind::BadBytecode)?;
            let Value::Int(raw_spec) = *args.get(1).ok_or(TrapKind::BadBytecode)? else {
                return Err(TrapKind::BadBytecode);
            };
            let spec = PackedFormatSpec::unpack(raw_spec).ok_or(TrapKind::BadBytecode)?;
            format_spec(program, heap, val, spec)
        }
        _ => Err(TrapKind::BadBytecode),
    }
}

// ---------------------------------------------------------------------------------------
// Debug formatting (`{x:?}`)
// ---------------------------------------------------------------------------------------

/// Exact byte length of `s` after JSON-style double-quoted escaping (matching `JsonWriter`).
fn quoted_byte_len(s: &str) -> u64 {
    let mut len: u64 = 2; // opening and closing '"'
    for ch in s.chars() {
        let add: u64 = match ch {
            '"' | '\\' | '\n' | '\r' | '\t' | '\x08' | '\x0C' => 2,
            c if u32::from(c) < 0x20 => 6, // \u00XX
            c => len_u64(c.len_utf8()),
        };
        len = len.saturating_add(add);
    }
    len
}

/// Exact decimal byte length of an `i64`.
fn int_byte_len(n: i64) -> u64 {
    let sign = u64::from(n < 0);
    let mut mag = n.unsigned_abs();
    let mut digits: u64 = 1;
    while mag >= 10 {
        mag /= 10;
        digits = digits.saturating_add(1);
    }
    sign.saturating_add(digits)
}

/// Resolve `(prefix_type_name_if_not_prelude, variant_name)` for an enum variant.
fn variant_names(program: &Program, type_id: u16, variant_idx: u8) -> (Option<&str>, &str) {
    if type_id == OPTION_TYPE_ID.0 {
        return (None, if variant_idx == 0 { "None" } else { "Some" });
    }
    if type_id == RESULT_TYPE_ID.0 {
        return (None, if variant_idx == 0 { "Ok" } else { "Err" });
    }
    if let Some(TypeDef::Enum { name, variants }) = program.types.get(TypeId(type_id)) {
        let vname = variants
            .get(usize::from(variant_idx))
            .map_or("<variant>", |v| v.name.as_str());
        return (Some(name.as_str()), vname);
    }
    (None, "<variant>")
}

/// Pass 1: measure exact UTF-8 byte length of `{val:?}` iteratively, charging per-node and
/// string-scan fuel and verifying the memory limit incrementally before any output allocation.
#[allow(clippy::too_many_lines)]
fn measure_debug(program: &Program, heap: &mut Heap, root: Value) -> Result<u64, TrapKind> {
    let mut total: u64 = 0;
    let mut work: Vec<Value> = alloc::vec![root];
    while let Some(v) = work.pop() {
        heap.meter.charge_fuel(1)?;
        let add: u64 = match v {
            Value::Unit => 2,
            Value::Bool(b) => {
                if b {
                    4
                } else {
                    5
                }
            }
            Value::Int(n) => int_byte_len(n),
            Value::Float(f) => len_u64(format_float_canonical(f).len()),
            Value::ConstStr(idx) => {
                let s = program.string(idx).ok_or(TrapKind::BadBytecode)?;
                heap.meter.charge_fuel(work_fuel(len_u64(s.len())))?;
                quoted_byte_len(s)
            }
            Value::EmptyVariant {
                type_id,
                variant_idx,
            } => {
                let (ty, var) = variant_names(program, type_id, variant_idx);
                let prefix = ty.map_or(0, |t| len_u64(t.len()).saturating_add(2));
                prefix.saturating_add(len_u64(var.len()))
            }
            Value::HeapRef(idx) => match heap.get(idx)? {
                HeapObj::String(s) => {
                    let s_len = len_u64(s.len());
                    let q_len = quoted_byte_len(s);
                    heap.meter.charge_fuel(work_fuel(s_len))?;
                    q_len
                }
                HeapObj::List(items) => {
                    let count = items.len();
                    let sep = len_u64(count.saturating_sub(1)).saturating_mul(2);
                    for &item in items.iter().rev() {
                        work.push(item);
                    }
                    2u64.saturating_add(sep)
                }
                HeapObj::Map(entries) => {
                    if entries.is_empty() {
                        3 // "[:]"
                    } else {
                        let count = entries.len();
                        let colons = len_u64(count).saturating_mul(2); // ": "
                        let seps = len_u64(count.saturating_sub(1)).saturating_mul(2); // ", "
                        for &(k, val) in entries.iter().rev() {
                            work.push(val);
                            work.push(k);
                        }
                        2u64.saturating_add(colons).saturating_add(seps)
                    }
                }
                HeapObj::Record { type_id, fields } => {
                    let tid = *type_id;
                    let count = fields.len();
                    let mut overhead: u64 = 2; // "(" + ")"
                    if let Some(TypeDef::Record { name, fields: defs }) =
                        program.types.get(TypeId(tid))
                    {
                        overhead = overhead.saturating_add(len_u64(name.len()));
                        for (i, def) in defs.iter().enumerate() {
                            if i > 0 {
                                overhead = overhead.saturating_add(2); // ", "
                            }
                            overhead = overhead
                                .saturating_add(len_u64(def.name.len()))
                                .saturating_add(2); // ": "
                        }
                    } else {
                        overhead = overhead
                            .saturating_add(8)
                            .saturating_add(len_u64(count.saturating_sub(1)).saturating_mul(2));
                    }
                    for &field_val in fields.iter().rev() {
                        work.push(field_val);
                    }
                    overhead
                }
                HeapObj::Variant {
                    type_id,
                    variant_idx,
                    fields,
                } => {
                    let (ty, var) = variant_names(program, *type_id, *variant_idx);
                    let prefix = ty.map_or(0, |t| len_u64(t.len()).saturating_add(2));
                    let mut overhead = prefix.saturating_add(len_u64(var.len()));
                    if !fields.is_empty() {
                        let sep = len_u64(fields.len().saturating_sub(1)).saturating_mul(2);
                        overhead = overhead.saturating_add(2).saturating_add(sep);
                    }
                    for &field_val in fields.iter().rev() {
                        work.push(field_val);
                    }
                    overhead
                }
            },
        };
        total = total.saturating_add(add);
        ensure_alloc(heap, string_logical_bytes(total))?;
    }
    Ok(total)
}

enum RenderStep<'a> {
    Val(Value),
    Text(&'a str),
}

/// Pass 2: iteratively write `{root:?}` into `out`.
#[allow(clippy::too_many_lines)]
fn write_debug(
    program: &Program,
    heap: &Heap,
    root: Value,
    out: &mut String,
) -> Result<(), TrapKind> {
    let mut stack: Vec<RenderStep<'_>> = alloc::vec![RenderStep::Val(root)];
    while let Some(step) = stack.pop() {
        match step {
            RenderStep::Text(s) => out.push_str(s),
            RenderStep::Val(v) => match v {
                Value::Unit => out.push_str("()"),
                Value::Bool(b) => out.push_str(if b { "true" } else { "false" }),
                Value::Int(n) => {
                    let _ = write!(out, "{n}");
                }
                Value::Float(f) => out.push_str(&format_float_canonical(f)),
                Value::ConstStr(idx) => {
                    let s = program.string(idx).ok_or(TrapKind::BadBytecode)?;
                    push_quoted(out, s);
                }
                Value::EmptyVariant {
                    type_id,
                    variant_idx,
                } => {
                    let (ty, var) = variant_names(program, type_id, variant_idx);
                    if let Some(t) = ty {
                        out.push_str(t);
                        out.push_str("::");
                    }
                    out.push_str(var);
                }
                Value::HeapRef(idx) => match heap.get(idx)? {
                    HeapObj::String(s) => push_quoted(out, s),
                    HeapObj::List(items) => {
                        out.push('[');
                        stack.push(RenderStep::Text("]"));
                        for (i, &item) in items.iter().enumerate().rev() {
                            stack.push(RenderStep::Val(item));
                            if i > 0 {
                                stack.push(RenderStep::Text(", "));
                            }
                        }
                    }
                    HeapObj::Map(entries) => {
                        if entries.is_empty() {
                            out.push_str("[:]");
                        } else {
                            out.push('[');
                            stack.push(RenderStep::Text("]"));
                            for (i, &(k, val)) in entries.iter().enumerate().rev() {
                                stack.push(RenderStep::Val(val));
                                stack.push(RenderStep::Text(": "));
                                stack.push(RenderStep::Val(k));
                                if i > 0 {
                                    stack.push(RenderStep::Text(", "));
                                }
                            }
                        }
                    }
                    HeapObj::Record { type_id, fields } => {
                        if let Some(TypeDef::Record { name, fields: defs }) =
                            program.types.get(TypeId(*type_id))
                        {
                            out.push_str(name);
                            out.push('(');
                            stack.push(RenderStep::Text(")"));
                            for (i, &field_val) in fields.iter().enumerate().rev() {
                                stack.push(RenderStep::Val(field_val));
                                stack.push(RenderStep::Text(": "));
                                if let Some(def) = defs.get(i) {
                                    stack.push(RenderStep::Text(&def.name));
                                }
                                if i > 0 {
                                    stack.push(RenderStep::Text(", "));
                                }
                            }
                        } else {
                            out.push_str("<record>(");
                            stack.push(RenderStep::Text(")"));
                            for (i, &field_val) in fields.iter().enumerate().rev() {
                                stack.push(RenderStep::Val(field_val));
                                if i > 0 {
                                    stack.push(RenderStep::Text(", "));
                                }
                            }
                        }
                    }
                    HeapObj::Variant {
                        type_id,
                        variant_idx,
                        fields,
                    } => {
                        let (ty, var) = variant_names(program, *type_id, *variant_idx);
                        if let Some(t) = ty {
                            out.push_str(t);
                            out.push_str("::");
                        }
                        out.push_str(var);
                        if !fields.is_empty() {
                            out.push('(');
                            stack.push(RenderStep::Text(")"));
                            for (i, &field_val) in fields.iter().enumerate().rev() {
                                stack.push(RenderStep::Val(field_val));
                                if i > 0 {
                                    stack.push(RenderStep::Text(", "));
                                }
                            }
                        }
                    }
                },
            },
        }
    }
    Ok(())
}

fn push_quoted(out: &mut String, s: &str) {
    let mut jw = JsonWriter::new();
    jw.push_str(s);
    out.push_str(jw.as_str());
}

fn format_debug(program: &Program, heap: &mut Heap, val: Value) -> Result<Value, TrapKind> {
    let total_bytes = measure_debug(program, heap, val)?;
    heap.meter.charge_fuel(work_fuel(total_bytes))?;
    ensure_alloc(heap, string_logical_bytes(total_bytes))?;
    let cap = usize::try_from(total_bytes).map_err(|_| TrapKind::OutOfMemory)?;
    let mut out = String::with_capacity(cap);
    write_debug(program, heap, val, &mut out)?;
    heap.alloc_string(out)
}

// ---------------------------------------------------------------------------------------
// Bounded scalar formatting (`{x:spec}`)
// ---------------------------------------------------------------------------------------

fn format_int_base(n: i64, radix: u8) -> Result<String, TrapKind> {
    let mut s = String::new();
    let mag = n.unsigned_abs();
    if n < 0 {
        s.push('-');
    }
    match radix {
        FORMAT_RADIX_DEC => {
            let _ = write!(s, "{mag}");
        }
        FORMAT_RADIX_LOWER_HEX => {
            let _ = write!(s, "{mag:x}");
        }
        FORMAT_RADIX_UPPER_HEX => {
            let _ = write!(s, "{mag:X}");
        }
        FORMAT_RADIX_BIN => {
            let _ = write!(s, "{mag:b}");
        }
        FORMAT_RADIX_OCT => {
            let _ = write!(s, "{mag:o}");
        }
        _ => return Err(TrapKind::BadBytecode),
    }
    Ok(s)
}

fn format_float_base(f: f64, precision: Option<u16>) -> String {
    let normalized = if f == 0.0 { 0.0 } else { f };
    precision.map_or_else(
        || format_float_canonical(normalized),
        |prec| {
            let mut s = String::new();
            let _ = write!(s, "{normalized:.prec$}", prec = usize::from(prec));
            s
        },
    )
}

fn format_spec(
    program: &Program,
    heap: &mut Heap,
    val: Value,
    spec: PackedFormatSpec,
) -> Result<Value, TrapKind> {
    let (raw, is_numeric): (String, bool) = match val {
        Value::Int(n) => {
            if spec.precision.is_some() {
                return Err(TrapKind::BadBytecode);
            }
            (format_int_base(n, spec.radix)?, true)
        }
        Value::Float(f) => {
            if spec.radix != FORMAT_RADIX_DEC {
                return Err(TrapKind::BadBytecode);
            }
            (format_float_base(f, spec.precision), true)
        }
        Value::Bool(b) => {
            if spec.radix != FORMAT_RADIX_DEC || spec.precision.is_some() || spec.zero_pad {
                return Err(TrapKind::BadBytecode);
            }
            (String::from(if b { "true" } else { "false" }), false)
        }
        Value::ConstStr(_) | Value::HeapRef(_) => {
            if spec.radix != FORMAT_RADIX_DEC || spec.precision.is_some() || spec.zero_pad {
                return Err(TrapKind::BadBytecode);
            }
            let s_len = len_u64(heap.str_ref(val, program)?.len());
            heap.meter.charge_fuel(work_fuel(s_len))?;
            let width_usize = usize::from(spec.width);
            let s = heap.str_ref(val, program)?;
            let char_len = s.chars().count();
            let pad = width_usize.saturating_sub(char_len);
            let out_bytes = s.len().saturating_add(pad);
            let out_u64 = len_u64(out_bytes);
            heap.meter.charge_fuel(work_fuel(out_u64))?;
            ensure_alloc(heap, string_logical_bytes(out_u64))?;
            let s = heap.str_ref(val, program)?;
            let out = apply_padding(s, pad, spec.align, false, false);
            return heap.alloc_string(out);
        }
        Value::Unit | Value::EmptyVariant { .. } => return Err(TrapKind::BadBytecode),
    };

    let width_usize = usize::from(spec.width);
    // Numeric and Bool strings are pure ASCII, so byte len == char len.
    let pad = width_usize.saturating_sub(raw.len());
    let out_bytes = raw.len().saturating_add(pad);
    let out_u64 = len_u64(out_bytes);
    heap.meter.charge_fuel(work_fuel(out_u64))?;
    ensure_alloc(heap, string_logical_bytes(out_u64))?;
    let out = apply_padding(&raw, pad, spec.align, spec.zero_pad, is_numeric);
    heap.alloc_string(out)
}

fn apply_padding(raw: &str, pad: usize, align: u8, zero_pad: bool, is_numeric: bool) -> String {
    if pad == 0 {
        return String::from(raw);
    }
    let mut out = String::with_capacity(raw.len().saturating_add(pad));
    if zero_pad && is_numeric {
        if let Some(rest) = raw.strip_prefix('-') {
            out.push('-');
            push_repeat(&mut out, '0', pad);
            out.push_str(rest);
        } else {
            push_repeat(&mut out, '0', pad);
            out.push_str(raw);
        }
        return out;
    }
    let effective_align = if align == FORMAT_ALIGN_DEFAULT {
        if is_numeric {
            FORMAT_ALIGN_RIGHT
        } else {
            FORMAT_ALIGN_LEFT
        }
    } else {
        align
    };
    match effective_align {
        FORMAT_ALIGN_LEFT => {
            out.push_str(raw);
            push_repeat(&mut out, ' ', pad);
        }
        FORMAT_ALIGN_RIGHT => {
            push_repeat(&mut out, ' ', pad);
            out.push_str(raw);
        }
        FORMAT_ALIGN_CENTER => {
            let left = pad / 2;
            let right = pad.saturating_sub(left);
            push_repeat(&mut out, ' ', left);
            out.push_str(raw);
            push_repeat(&mut out, ' ', right);
        }
        _ => {
            out.push_str(raw);
        }
    }
    out
}

fn push_repeat(out: &mut String, ch: char, count: usize) {
    for _ in 0..count {
        out.push(ch);
    }
}
