//! Deterministic, human-readable disassembly of a `Program`.
//!
//! The output depends only on the program contents, so it is stable across
//! hosts and suitable for golden tests. Unvalidated programs are rendered
//! best-effort: out-of-range operands and invalid words are annotated rather
//! than rejected.

use alloc::string::String;
use core::fmt::Write;

use morrow_core::costs::FUEL_SCHEDULE_VERSION;
use morrow_core::{
    FnSig, OPTION_TYPE_ID, RESULT_TYPE_ID, TrapKind, TypeDef, TypeId, TypeRef, TypeTable,
    USER_TYPE_START, format_float_canonical,
};

use crate::codec::required_versions;
use crate::opcode::{BuiltinId, Op, decode_inst, unpack_variant};
use crate::program::{ConstValue, FuncDesc, Program, PublicConstValue};

/// Produce a deterministic human-readable disassembly of `program`.
pub fn disassemble(program: &Program) -> String {
    let mut out = String::new();
    // Writing to a `String` cannot fail, so the `fmt::Result`s below are ignored.
    let _ = write_program(&mut out, program);
    out
}

/// Render one instruction word the way [`disassemble`] does (`op operand ; note`), without
/// the pc column. Invalid words render as `.word 0x........`.
pub fn instruction_text(program: &Program, word: u32) -> String {
    let mut out = String::new();
    // Writing to a `String` cannot fail.
    let _ = write_instruction(&mut out, program, word);
    out
}

fn write_instruction(out: &mut String, p: &Program, word: u32) -> core::fmt::Result {
    match decode_inst(word) {
        Some((op, operand)) => {
            let name = op.name();
            if takes_operand(op) {
                write!(out, "{name} {operand}")?;
            } else if operand == 0 {
                write!(out, "{name}")?;
            } else {
                write!(out, "{name} {operand} ; unexpected operand")?;
            }
            if let Some(note) = annotation(p, op, operand) {
                write!(out, " ; {note}")?;
            }
            Ok(())
        }
        None => write!(out, ".word {word:#010x} ; invalid opcode"),
    }
}

fn write_program(out: &mut String, p: &Program) -> core::fmt::Result {
    let (format, builtin_table) = required_versions(p);
    writeln!(
        out,
        "; MRBC v{format} fuel_schedule=v{FUEL_SCHEDULE_VERSION} builtin_table=v{builtin_table}"
    )?;
    writeln!(
        out,
        "; strings={} consts={} types={} externs={} funcs={} code_words={}",
        p.strings.len(),
        p.consts.len(),
        p.types.defs().len(),
        p.externs.len(),
        p.funcs.len(),
        p.code.len()
    )?;

    if !p.strings.is_empty() {
        writeln!(out, "\n.strings")?;
        for (i, s) in p.strings.iter().enumerate() {
            writeln!(out, "  s{i} {s:?}")?;
        }
    }

    if !p.consts.is_empty() {
        writeln!(out, "\n.consts")?;
        for (i, c) in p.consts.iter().enumerate() {
            writeln!(out, "  k{i} {}", const_text(p, c))?;
        }
    }

    if !p.pub_consts.is_empty() {
        writeln!(out, "\n.pub_consts")?;
        for c in &p.pub_consts {
            writeln!(
                out,
                "  pub const {}: {} = {}",
                c.name,
                c.value.type_name(),
                pub_const_text(p, &c.value)
            )?;
        }
    }

    if !p.types.defs().is_empty() {
        writeln!(out, "\n.types")?;
        for (i, def) in p.types.defs().iter().enumerate() {
            let id = u16::try_from(i)
                .ok()
                .and_then(|i| USER_TYPE_START.checked_add(i));
            match id {
                Some(id) => write!(out, "  t{id} ")?,
                None => write!(out, "  t? ")?,
            }
            write_type_def(out, &p.types, def)?;
            writeln!(out)?;
        }
    }

    if !p.externs.is_empty() {
        writeln!(out, "\n.externs")?;
        for (i, ext) in p.externs.iter().enumerate() {
            writeln!(
                out,
                "  e{i} {}{}",
                ext.qualified_name,
                sig_text(&p.types, &ext.sig)
            )?;
        }
    }

    for (i, func) in p.funcs.iter().enumerate() {
        write_func(out, p, i, func)?;
    }

    if !p.debug_sources.is_empty() || !p.debug_entries.is_empty() {
        writeln!(out, "\n.debug")?;
        for (i, s) in p.debug_sources.iter().enumerate() {
            writeln!(out, "  source {i} {s:?}")?;
        }
        for e in &p.debug_entries {
            writeln!(
                out,
                "  f{} pc {} -> source {} bytes {}..{} line {} col {}",
                e.func_idx, e.pc, e.source_id, e.byte_start, e.byte_end, e.line, e.col
            )?;
        }
    }
    Ok(())
}

fn write_type_def(out: &mut String, table: &TypeTable, def: &TypeDef) -> core::fmt::Result {
    match def {
        TypeDef::Record { name, fields } => {
            write!(out, "record {name} {{")?;
            for (i, field) in fields.iter().enumerate() {
                let sep = if i == 0 { " " } else { ", " };
                write!(out, "{sep}{}: {}", field.name, type_text(table, &field.ty))?;
            }
            write!(out, "{}}}", if fields.is_empty() { "" } else { " " })
        }
        TypeDef::Enum { name, variants } => {
            write!(out, "enum {name} {{")?;
            for (i, variant) in variants.iter().enumerate() {
                let sep = if i == 0 { " " } else { ", " };
                write!(out, "{sep}{}", variant.name)?;
                if !variant.payload.is_empty() {
                    write!(out, "(")?;
                    for (j, ty) in variant.payload.iter().enumerate() {
                        if j > 0 {
                            write!(out, ", ")?;
                        }
                        write!(out, "{}", type_text(table, ty))?;
                    }
                    write!(out, ")")?;
                }
            }
            write!(out, "{}}}", if variants.is_empty() { "" } else { " " })
        }
    }
}

fn write_func(out: &mut String, p: &Program, idx: usize, func: &FuncDesc) -> core::fmt::Result {
    let export = if func.is_export { "export " } else { "" };
    writeln!(
        out,
        "\n.func f{idx} {export}{}{} locals={} max_stack={} code={}+{}",
        func.name,
        sig_text(&p.types, &func.sig),
        func.local_count,
        func.max_stack,
        func.code_start,
        func.code_len
    )?;

    let start = usize::try_from(func.code_start).unwrap_or(usize::MAX);
    let len = usize::try_from(func.code_len).unwrap_or(0);
    let code = start
        .checked_add(len)
        .and_then(|end| p.code.get(start..end));
    let Some(code) = code else {
        return writeln!(out, "  ; code range is out of bounds");
    };

    for (pc, &word) in code.iter().enumerate() {
        write!(out, "  {pc:04}  ")?;
        write_instruction(out, p, word)?;
        writeln!(out)?;
    }
    Ok(())
}

const fn takes_operand(op: Op) -> bool {
    matches!(
        op,
        Op::Const
            | Op::Load
            | Op::Store
            | Op::Take
            | Op::Jump
            | Op::JumpIfFalse
            | Op::JumpIfTrue
            | Op::Call
            | Op::CallHost
            | Op::Builtin
            | Op::Trap
            | Op::Concat
            | Op::MakeRecord
            | Op::FieldGet
            | Op::FieldSet
            | Op::FieldTake
            | Op::MakeVariant
            | Op::IsVariant
            | Op::VariantGet
            | Op::MakeList
            | Op::MakeMap
            | Op::JsonDecode
            | Op::JsonEncode
    )
}

fn annotation(p: &Program, op: Op, operand: u32) -> Option<String> {
    let idx = usize::try_from(operand).ok();
    let missing = || String::from("<out of range>");
    let note = match op {
        Op::Const => idx
            .and_then(|i| p.consts.get(i))
            .map_or_else(missing, |c| const_text(p, c)),
        Op::Jump | Op::JumpIfFalse | Op::JumpIfTrue => alloc::format!("-> {operand:04}"),
        Op::Call => idx
            .and_then(|i| p.funcs.get(i))
            .map_or_else(missing, |f| f.name.clone()),
        Op::CallHost => idx
            .and_then(|i| p.externs.get(i))
            .map_or_else(missing, |e| e.qualified_name.clone()),
        Op::Builtin => BuiltinId::from_id(operand).map_or_else(
            || String::from("<unknown builtin>"),
            |b| alloc::format!("{}/{}", b.name(), b.arity()),
        ),
        Op::Trap => TrapKind::from_code(operand).map_or_else(
            || String::from("<unknown trap>"),
            |t| String::from(t.as_str()),
        ),
        Op::MakeRecord => u16::try_from(operand)
            .ok()
            .and_then(|id| p.types.get(TypeId(id)))
            .map_or_else(missing, |def| String::from(def.name())),
        Op::MakeVariant => variant_text(&p.types, operand),
        Op::JsonDecode | Op::JsonEncode => idx
            .and_then(|i| p.type_refs.get(i))
            .map_or_else(missing, |ty| type_text(&p.types, ty)),
        _ => return None,
    };
    Some(note)
}

fn variant_text(table: &TypeTable, operand: u32) -> String {
    let Some((ty, v)) = unpack_variant(operand) else {
        return String::from("<malformed variant>");
    };
    let id = TypeId(ty);
    if id == OPTION_TYPE_ID {
        return match v {
            0 => String::from("Option::None"),
            1 => String::from("Option::Some"),
            _ => alloc::format!("Option::<{v}>"),
        };
    }
    if id == RESULT_TYPE_ID {
        return match v {
            0 => String::from("Result::Ok"),
            1 => String::from("Result::Err"),
            _ => alloc::format!("Result::<{v}>"),
        };
    }
    match table.get(id) {
        Some(TypeDef::Enum { name, variants }) => variants.get(usize::from(v)).map_or_else(
            || alloc::format!("{name}::<{v}>"),
            |variant| alloc::format!("{name}::{}", variant.name),
        ),
        _ => alloc::format!("Type#{ty}::<{v}>"),
    }
}

fn const_text(p: &Program, c: &ConstValue) -> String {
    match *c {
        ConstValue::Int(v) => alloc::format!("int {v}"),
        ConstValue::Float(f) => {
            if f.is_finite() {
                alloc::format!("float {}", format_float_canonical(f))
            } else {
                alloc::format!("float <non-finite {:#018x}>", f.to_bits())
            }
        }
        ConstValue::String(idx) => {
            let s = usize::try_from(idx).ok().and_then(|i| p.strings.get(i));
            s.map_or_else(
                || alloc::format!("str s{idx} <out of range>"),
                |s| alloc::format!("str s{idx} {s:?}"),
            )
        }
    }
}

fn pub_const_text(p: &Program, value: &PublicConstValue) -> String {
    let string = |idx: u32| {
        p.string(idx).map_or_else(
            || alloc::format!("s{idx} <out of range>"),
            |s| alloc::format!("{s:?}"),
        )
    };
    match value {
        PublicConstValue::Unit => String::from("()"),
        PublicConstValue::Bool(b) => alloc::format!("{b}"),
        PublicConstValue::Int(v) => alloc::format!("{v}"),
        PublicConstValue::Float(f) => {
            if f.is_finite() {
                format_float_canonical(*f)
            } else {
                alloc::format!("<non-finite {:#018x}>", f.to_bits())
            }
        }
        PublicConstValue::String(idx) => string(*idx),
        PublicConstValue::StringList(items) => {
            let mut s = String::from("[");
            for (i, &idx) in items.iter().enumerate() {
                if i > 0 {
                    s.push_str(", ");
                }
                s.push_str(&string(idx));
            }
            s.push(']');
            s
        }
    }
}

fn sig_text(table: &TypeTable, sig: &FnSig) -> String {
    let mut s = String::from("(");
    for (i, p) in sig.params.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(&type_text(table, p));
    }
    s.push_str(") -> ");
    s.push_str(&type_text(table, &sig.ret));
    s
}

fn type_text(table: &TypeTable, ty: &TypeRef) -> String {
    ty.display_with(table)
}
