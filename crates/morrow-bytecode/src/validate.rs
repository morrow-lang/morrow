//! Load-time verification of `Program` invariants.
//!
//! Every `Program` the VM executes must pass [`validate`]. It checks table
//! bounds, constant canonicality, the nominal type graph, function frames,
//! instruction operands, and abstract operand-stack heights.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{self, Display};

use morrow_core::limits::{MAX_FRAME_SLOTS, MAX_TYPE_DEPTH};
use morrow_core::{
    FnSig, OPTION_TYPE_ID, RESULT_TYPE_ID, TrapKind, TypeDef, TypeGraph, TypeId, TypeRef,
    TypeTable, USER_TYPE_START, canonicalize_float,
};

use crate::opcode::{BuiltinId, Op, decode_inst, unpack_variant};
use crate::program::{ConstValue, DecodeError, FuncDesc, Program, PublicConstValue};

/// Maximum number of variants in one enum (variant indices are `u8`).
pub const MAX_ENUM_VARIANTS: usize = 256;

/// Validate all structural, type-depth, jump-target, and stack-height invariants of `program`.
pub fn validate(program: &Program) -> Result<(), DecodeError> {
    validate_consts(program)?;
    validate_types(&program.types)?;
    validate_externs(program)?;
    validate_type_refs(program)?;
    validate_funcs(program)?;
    validate_tests(program)?;
    validate_debug(program)?;
    validate_pub_consts(program)?;
    Ok(())
}

/// Public constants: non-empty, strictly sorted (so unique) names, canonical finite floats,
/// and string indices inside the string pool.
fn validate_pub_consts(program: &Program) -> Result<(), DecodeError> {
    let mut prev: Option<&str> = None;
    for c in &program.pub_consts {
        if c.name.is_empty() {
            return Err(err("public constant has an empty name"));
        }
        if let Some(prev) = prev
            && prev >= c.name.as_str()
        {
            return Err(err(alloc::format!(
                "public constants are not strictly sorted by name: `{prev}` then `{}`",
                c.name
            )));
        }
        prev = Some(c.name.as_str());
        let string_ok = |idx: u32| -> Result<(), DecodeError> {
            if index_ok(idx, program.strings.len()) {
                Ok(())
            } else {
                Err(err(alloc::format!(
                    "public constant `{}` references missing string s{idx}",
                    c.name
                )))
            }
        };
        match &c.value {
            PublicConstValue::Unit | PublicConstValue::Bool(_) | PublicConstValue::Int(_) => {}
            PublicConstValue::Float(f) => {
                let canonical = canonicalize_float(*f).ok();
                if canonical.map(f64::to_bits) != Some(f.to_bits()) {
                    return Err(err(alloc::format!(
                        "public constant `{}` is not a canonical finite float",
                        c.name
                    )));
                }
            }
            PublicConstValue::String(idx) => string_ok(*idx)?,
            PublicConstValue::StringList(items) => {
                for &idx in items {
                    string_ok(idx)?;
                }
            }
        }
    }
    Ok(())
}

fn validate_type_refs(program: &Program) -> Result<(), DecodeError> {
    for (i, ty) in program.type_refs.iter().enumerate() {
        check_type_ref(&program.types, ty, TypeCtx::TypeRef(i))?;
    }
    Ok(())
}

fn validate_tests(program: &Program) -> Result<(), DecodeError> {
    for (i, test) in program.tests.iter().enumerate() {
        if test.name.is_empty() {
            return Err(err(alloc::format!("test #{i} has an empty name")));
        }
        if !index_ok(test.func_idx, program.funcs.len()) {
            return Err(err(alloc::format!(
                "test `{}` references missing func f{}",
                test.name,
                test.func_idx
            )));
        }
        for &(ext_idx, mock_fn) in &test.mocks {
            if !index_ok(ext_idx, program.externs.len()) {
                return Err(err(alloc::format!(
                    "test `{}` mocks missing extern e{ext_idx}",
                    test.name
                )));
            }
            if !index_ok(mock_fn, program.funcs.len()) {
                return Err(err(alloc::format!(
                    "test `{}` mock references missing func f{mock_fn}",
                    test.name
                )));
            }
        }
    }
    Ok(())
}

fn err(message: impl Into<String>) -> DecodeError {
    DecodeError::new(message)
}

fn index_ok(idx: u32, len: usize) -> bool {
    usize::try_from(idx).is_ok_and(|i| i < len)
}

fn len_u32(len: usize, what: impl Display) -> Result<u32, DecodeError> {
    u32::try_from(len).map_err(|_| err(alloc::format!("{what} count exceeds u32")))
}

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

fn validate_consts(program: &Program) -> Result<(), DecodeError> {
    for (i, c) in program.consts.iter().enumerate() {
        match *c {
            ConstValue::Int(_) => {}
            ConstValue::Float(f) => {
                if !f.is_finite() {
                    return Err(err(alloc::format!("constant k{i} is a non-finite float")));
                }
                if f == 0.0 && f.is_sign_negative() {
                    return Err(err(alloc::format!("constant k{i} is negative zero")));
                }
            }
            ConstValue::String(idx) => {
                if !index_ok(idx, program.strings.len()) {
                    return Err(err(alloc::format!(
                        "constant k{i} references missing string s{idx}"
                    )));
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Index of a user type within `TypeTable::defs`, if `id` names one.
fn user_index(table: &TypeTable, id: TypeId) -> Option<usize> {
    let idx = usize::from(id.0.checked_sub(USER_TYPE_START)?);
    (idx < table.defs().len()).then_some(idx)
}

/// Lazy error context for [`check_type_ref`] so valid programs never format strings.
#[derive(Clone, Copy)]
enum TypeCtx<'a> {
    TypeRef(usize),
    Field {
        record: &'a str,
        field: &'a str,
    },
    Variant {
        enum_name: &'a str,
        variant: &'a str,
    },
    Param {
        is_extern: bool,
        name: &'a str,
        idx: usize,
    },
    Ret {
        is_extern: bool,
        name: &'a str,
    },
}

impl Display for TypeCtx<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::TypeRef(i) => write!(f, "type_ref #{i}"),
            Self::Field { record, field } => write!(f, "field `{record}.{field}`"),
            Self::Variant { enum_name, variant } => write!(f, "variant `{enum_name}::{variant}`"),
            Self::Param {
                is_extern,
                name,
                idx,
            } => {
                let kind = if is_extern { "extern" } else { "function" };
                write!(f, "{kind} `{name}` parameter {idx}")
            }
            Self::Ret { is_extern, name } => {
                let kind = if is_extern { "extern" } else { "function" };
                write!(f, "{kind} `{name}` return type")
            }
        }
    }
}

/// Check that `ty` is well-formed: nominal references resolve to the right kind
/// of definition and nesting stays within `MAX_TYPE_DEPTH`.
fn check_type_ref(
    table: &TypeTable,
    ty: &TypeRef,
    context: TypeCtx<'_>,
) -> Result<(), DecodeError> {
    check_type_ref_depth(table, ty, 1, context)
}

fn check_type_ref_depth(
    table: &TypeTable,
    ty: &TypeRef,
    depth: u32,
    context: TypeCtx<'_>,
) -> Result<(), DecodeError> {
    if depth > MAX_TYPE_DEPTH {
        return Err(err(alloc::format!(
            "{context}: type nesting exceeds the maximum depth of {MAX_TYPE_DEPTH}"
        )));
    }
    let next = depth.saturating_add(1);
    match ty {
        TypeRef::Unit | TypeRef::Bool | TypeRef::Int | TypeRef::Float | TypeRef::String => Ok(()),
        TypeRef::List(inner) | TypeRef::Map(_, inner) | TypeRef::Option(inner) => {
            check_type_ref_depth(table, inner, next, context)
        }
        TypeRef::Result(ok, e) => {
            check_type_ref_depth(table, ok, next, context)?;
            check_type_ref_depth(table, e, next, context)
        }
        TypeRef::Record(id) => {
            let is_record = user_index(table, *id)
                .is_some_and(|i| matches!(table.defs().get(i), Some(TypeDef::Record { .. })));
            if is_record {
                Ok(())
            } else {
                Err(err(alloc::format!(
                    "{context}: type #{} is not a record",
                    id.0
                )))
            }
        }
        TypeRef::Enum(id) => {
            let is_enum = user_index(table, *id)
                .is_some_and(|i| matches!(table.defs().get(i), Some(TypeDef::Enum { .. })));
            if is_enum {
                Ok(())
            } else {
                Err(err(alloc::format!(
                    "{context}: type #{} is not an enum",
                    id.0
                )))
            }
        }
    }
}

fn validate_types(table: &TypeTable) -> Result<(), DecodeError> {
    let defs = table.defs();
    if defs.is_empty() {
        return Ok(());
    }
    for def in defs {
        let name = def.name();
        if name.is_empty() {
            return Err(err("type definition has an empty name"));
        }
        match def {
            TypeDef::Record { fields, .. } => {
                for field in fields {
                    check_type_ref(
                        table,
                        &field.ty,
                        TypeCtx::Field {
                            record: name,
                            field: &field.name,
                        },
                    )?;
                }
            }
            TypeDef::Enum { variants, .. } => {
                if variants.len() > MAX_ENUM_VARIANTS {
                    return Err(err(alloc::format!(
                        "enum `{name}` has {} variants (maximum {MAX_ENUM_VARIANTS})",
                        variants.len()
                    )));
                }
                for variant in variants {
                    let ctx = TypeCtx::Variant {
                        enum_name: name,
                        variant: &variant.name,
                    };
                    for ty in &variant.payload {
                        check_type_ref(table, ty, ctx)?;
                    }
                }
            }
        }
    }
    let graph = TypeGraph::analyze(defs);
    if let Some(idx) = graph.unproductive_indices().next() {
        let name = defs.get(idx).map_or("?", TypeDef::name);
        return Err(err(alloc::format!(
            "recursive type: `{name}` has no finite value"
        )));
    }
    Ok(())
}

fn validate_sig(
    table: &TypeTable,
    sig: &FnSig,
    is_extern: bool,
    name: &str,
) -> Result<(), DecodeError> {
    for (i, p) in sig.params.iter().enumerate() {
        check_type_ref(
            table,
            p,
            TypeCtx::Param {
                is_extern,
                name,
                idx: i,
            },
        )?;
    }
    check_type_ref(table, &sig.ret, TypeCtx::Ret { is_extern, name })
}

// ---------------------------------------------------------------------------
// Externs and functions
// ---------------------------------------------------------------------------

fn validate_externs(program: &Program) -> Result<(), DecodeError> {
    for (i, ext) in program.externs.iter().enumerate() {
        if ext.qualified_name.is_empty() {
            return Err(err(alloc::format!("extern e{i} has an empty name")));
        }
        validate_sig(&program.types, &ext.sig, true, &ext.qualified_name)?;
    }
    Ok(())
}

fn validate_funcs(program: &Program) -> Result<(), DecodeError> {
    let mut scratch = BodyScratch::default();
    for (i, func) in program.funcs.iter().enumerate() {
        if func.name.is_empty() {
            return Err(err(alloc::format!("function f{i} has an empty name")));
        }
        if func.is_export {
            let duplicate = program
                .funcs
                .iter()
                .take(i)
                .any(|other| other.is_export && other.name == func.name);
            if duplicate {
                return Err(err(alloc::format!("duplicate export `{}`", func.name)));
            }
        }
        validate_sig(&program.types, &func.sig, false, &func.name)?;
        validate_func_body(program, func, &mut scratch)?;
    }
    Ok(())
}

/// Verified operand-stack height before each instruction of function `func_idx`.
///
/// Entry `pc` holds the exact number of operand-stack values the verifier proved are live
/// when instruction `pc` is about to execute, or `None` when no path reaches `pc`. Heights
/// count only the function's own operand stack, never its locals. Fails exactly when
/// [`validate`] would reject the function's frame or body.
pub fn stack_heights(program: &Program, func_idx: usize) -> Result<Vec<Option<u32>>, DecodeError> {
    let func = program
        .funcs
        .get(func_idx)
        .ok_or_else(|| err(alloc::format!("function f{func_idx} does not exist")))?;
    let mut scratch = BodyScratch::default();
    validate_func_body(program, func, &mut scratch)?;
    Ok(scratch.heights)
}

/// Reusable scratch buffers for verifying function bodies without per-function allocations.
#[derive(Default)]
struct BodyScratch {
    effects: Vec<Effect>,
    heights: Vec<Option<u32>>,
    worklist: Vec<usize>,
}

/// Stack effect of one instruction for the abstract verifier.
#[derive(Clone, Copy)]
struct Effect {
    pops: u32,
    pushes: u32,
    flow: Flow,
}

#[derive(Clone, Copy)]
enum Flow {
    /// Continue at `pc + 1`.
    Next,
    /// Continue at `target` only.
    Jump(u32),
    /// Continue at `pc + 1` or `target`.
    Branch(u32),
    /// End of path (`Ret` or `Trap`).
    Stop,
}

const fn effect(pops: u32, pushes: u32) -> Effect {
    Effect {
        pops,
        pushes,
        flow: Flow::Next,
    }
}

/// Verify one function body, filling `scratch.heights` with the stack height at every
/// reachable instruction.
fn validate_func_body(
    program: &Program,
    func: &FuncDesc,
    scratch: &mut BodyScratch,
) -> Result<(), DecodeError> {
    let name = &func.name;
    let fail = |msg: &dyn Display| err(alloc::format!("function `{name}`: {msg}"));

    let params = len_u32(func.sig.params.len(), "parameter")?;
    if func.local_count < params {
        return Err(fail(&alloc::format!(
            "local_count {} is less than its {params} parameters",
            func.local_count
        )));
    }
    let frame = func
        .local_count
        .checked_add(func.max_stack)
        .filter(|&slots| slots <= MAX_FRAME_SLOTS);
    if frame.is_none() {
        return Err(fail(&alloc::format!(
            "local_count {} + max_stack {} exceeds {MAX_FRAME_SLOTS} frame slots",
            func.local_count,
            func.max_stack
        )));
    }
    if func.code_len == 0 {
        return Err(fail(&"empty code"));
    }
    let start = usize::try_from(func.code_start).map_err(|_| fail(&"code_start overflow"))?;
    let len = usize::try_from(func.code_len).map_err(|_| fail(&"code_len overflow"))?;
    let code = start
        .checked_add(len)
        .and_then(|end| program.code.get(start..end))
        .ok_or_else(|| {
            fail(&alloc::format!(
                "code range {}+{} exceeds {} code words",
                func.code_start,
                func.code_len,
                program.code.len()
            ))
        })?;

    // Pass 1: decode every instruction and compute its stack effect.
    scratch.effects.clear();
    scratch.effects.reserve(code.len());
    for (pc, &word) in code.iter().enumerate() {
        let eff = instruction_effect(program, func, word)
            .map_err(|msg| fail(&alloc::format!("pc {pc}: {msg}")))?;
        scratch.effects.push(eff);
    }

    // Pass 2: abstract stack-height propagation over reachable PCs.
    scratch.heights.clear();
    scratch.heights.resize(scratch.effects.len(), None);
    if let Some(h) = scratch.heights.first_mut() {
        *h = Some(0);
    }
    scratch.worklist.clear();
    scratch.worklist.push(0);
    while let Some(pc) = scratch.worklist.pop() {
        let (Some(eff), Some(Some(height))) =
            (scratch.effects.get(pc), scratch.heights.get(pc).copied())
        else {
            return Err(fail(&alloc::format!("internal verifier error at pc {pc}")));
        };
        let after_pop = height.checked_sub(eff.pops).ok_or_else(|| {
            fail(&alloc::format!(
                "pc {pc}: stack underflow (height {height}, pops {})",
                eff.pops
            ))
        })?;
        let after = after_pop
            .checked_add(eff.pushes)
            .filter(|&h| h <= func.max_stack)
            .ok_or_else(|| {
                fail(&alloc::format!(
                    "pc {pc}: stack height exceeds max_stack {}",
                    func.max_stack
                ))
            })?;

        let next = pc.saturating_add(1);
        let successors: [Option<usize>; 2] = match eff.flow {
            Flow::Stop => [None, None],
            Flow::Next => [Some(next), None],
            Flow::Jump(t) => [usize::try_from(t).ok(), None],
            Flow::Branch(t) => [Some(next), usize::try_from(t).ok()],
        };
        for succ in successors.into_iter().flatten() {
            let Some(slot) = scratch.heights.get_mut(succ) else {
                return Err(fail(&alloc::format!(
                    "pc {pc}: execution falls off the end of the function"
                )));
            };
            match *slot {
                None => {
                    *slot = Some(after);
                    scratch.worklist.push(succ);
                }
                Some(existing) if existing == after => {}
                Some(existing) => {
                    return Err(fail(&alloc::format!(
                        "pc {succ}: stack height mismatch at join ({existing} vs {after})"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Stack effect `(pops, pushes)` of instructions whose operand must be `0`.
const fn fixed_effect(op: Op) -> Option<Effect> {
    let (pops, pushes) = match op {
        Op::Nop => (0, 0),
        Op::Unit | Op::True | Op::False => (0, 1),
        Op::Pop => (1, 0),
        Op::AssertEq => (2, 0),
        Op::Ret => {
            return Some(Effect {
                pops: 1,
                pushes: 0,
                flow: Flow::Stop,
            });
        }
        Op::AddI
        | Op::SubI
        | Op::MulI
        | Op::DivI
        | Op::RemI
        | Op::LtI
        | Op::LeI
        | Op::AddF
        | Op::SubF
        | Op::MulF
        | Op::DivF
        | Op::LtF
        | Op::LeF
        | Op::Eq
        | Op::LtS
        | Op::LeS
        | Op::ListGet
        | Op::ListPush
        | Op::MapGet => (2, 1),
        Op::NegI | Op::NegF | Op::Not | Op::ToDisplay | Op::ListLen | Op::MapLen => (1, 1),
        Op::ListSet | Op::MapInsert => (3, 1),
        Op::Dup | Op::ListPop => (1, 2),
        Op::ListTake | Op::MapTake | Op::MapRemove | Op::MapEntryAt => (2, 2),
        _ => return None,
    };
    Some(effect(pops, pushes))
}

/// Decode `word`, check its operand against the program tables, and compute its effect.
fn instruction_effect(program: &Program, func: &FuncDesc, word: u32) -> Result<Effect, String> {
    let (op, operand) =
        decode_inst(word).ok_or_else(|| alloc::format!("invalid opcode in word {word:#010x}"))?;
    let name = op.name();
    if let Some(eff) = fixed_effect(op) {
        return if operand == 0 {
            Ok(eff)
        } else {
            Err(alloc::format!("{name} takes no operand, found {operand}"))
        };
    }
    let count = |len: usize, what: &str| {
        u32::try_from(len).map_err(|_| alloc::format!("{name}: {what} count exceeds u32"))
    };
    let table_entry = |len: usize| usize::try_from(operand).ok().filter(|&i| i < len);

    match op {
        Op::Const => table_entry(program.consts.len())
            .map(|_| effect(0, 1))
            .ok_or_else(|| alloc::format!("CONST {operand} is out of range")),
        Op::Load | Op::Store | Op::Take => {
            if operand >= func.local_count {
                return Err(alloc::format!(
                    "{name} slot {operand} is out of range (local_count {})",
                    func.local_count
                ));
            }
            Ok(if op == Op::Store {
                effect(1, 0)
            } else {
                effect(0, 1)
            })
        }
        Op::Jump | Op::JumpIfFalse | Op::JumpIfTrue => {
            if operand >= func.code_len {
                return Err(alloc::format!(
                    "{name} target {operand} is out of range (code_len {})",
                    func.code_len
                ));
            }
            let (pops, flow) = if op == Op::Jump {
                (0, Flow::Jump(operand))
            } else {
                (1, Flow::Branch(operand))
            };
            Ok(Effect {
                pops,
                pushes: 0,
                flow,
            })
        }
        Op::Call => {
            let callee = table_entry(program.funcs.len())
                .and_then(|i| program.funcs.get(i))
                .ok_or_else(|| alloc::format!("CALL {operand} is out of range"))?;
            Ok(effect(count(callee.sig.params.len(), "argument")?, 1))
        }
        Op::CallHost => {
            let ext = table_entry(program.externs.len())
                .and_then(|i| program.externs.get(i))
                .ok_or_else(|| alloc::format!("CALL_HOST {operand} is out of range"))?;
            Ok(effect(count(ext.sig.params.len(), "argument")?, 1))
        }
        Op::Builtin => BuiltinId::from_id(operand)
            .map(|b| effect(b.arity(), 1))
            .ok_or_else(|| alloc::format!("unknown builtin {operand}")),
        Op::Trap => TrapKind::from_code(operand)
            .map(|_| Effect {
                pops: 0,
                pushes: 0,
                flow: Flow::Stop,
            })
            .ok_or_else(|| alloc::format!("unknown trap code {operand}")),
        Op::Concat | Op::MakeList => Ok(effect(operand, 1)),
        Op::MakeMap => operand
            .checked_mul(2)
            .map(|pops| effect(pops, 1))
            .ok_or_else(|| alloc::format!("MAKE_MAP {operand} pair count overflows")),
        Op::MakeRecord => {
            let id = u16::try_from(operand).map(TypeId).ok();
            match id.and_then(|id| program.types.get(id)) {
                Some(TypeDef::Record { fields, .. }) => {
                    Ok(effect(count(fields.len(), "field")?, 1))
                }
                _ => Err(alloc::format!("MAKE_RECORD {operand} is not a record type")),
            }
        }
        Op::MakeVariant => variant_arity(&program.types, operand).map(|arity| effect(arity, 1)),
        Op::IsVariant if operand > u32::from(u8::MAX) => Err(alloc::format!(
            "IS_VARIANT {operand} is not a variant index"
        )),
        Op::FieldGet => Ok(effect(1, 1)),
        Op::FieldSet => Ok(effect(2, 1)),
        Op::FieldTake | Op::IsVariant | Op::VariantGet => Ok(effect(1, 2)),
        Op::JsonDecode | Op::JsonEncode => table_entry(program.type_refs.len())
            .map(|_| effect(1, 1))
            .ok_or_else(|| alloc::format!("{name} type_ref {operand} is out of range")),
        // Every operand-free opcode was handled by `fixed_effect` above.
        _ => Err(alloc::format!("{name} has no stack effect rule")),
    }
}

/// Payload arity of the variant packed in a `MakeVariant` operand.
fn variant_arity(table: &TypeTable, operand: u32) -> Result<u32, String> {
    let (ty, v) = unpack_variant(operand)
        .ok_or_else(|| alloc::format!("MAKE_VARIANT operand {operand:#x} is malformed"))?;
    let id = TypeId(ty);
    if id == OPTION_TYPE_ID {
        return match v {
            0 => Ok(0),
            1 => Ok(1),
            _ => Err(alloc::format!("Option has no variant {v}")),
        };
    }
    if id == RESULT_TYPE_ID {
        return match v {
            0 | 1 => Ok(1),
            _ => Err(alloc::format!("Result has no variant {v}")),
        };
    }
    match table.get(id) {
        Some(TypeDef::Enum { name, variants }) => {
            let variant = variants
                .get(usize::from(v))
                .ok_or_else(|| alloc::format!("enum `{name}` has no variant {v}"))?;
            u32::try_from(variant.payload.len())
                .map_err(|_| alloc::format!("enum `{name}` payload count exceeds u32"))
        }
        _ => Err(alloc::format!("MAKE_VARIANT type #{ty} is not an enum")),
    }
}

// ---------------------------------------------------------------------------
// Debug info
// ---------------------------------------------------------------------------

fn validate_debug(program: &Program) -> Result<(), DecodeError> {
    for (i, entry) in program.debug_entries.iter().enumerate() {
        let func = usize::try_from(entry.func_idx)
            .ok()
            .and_then(|f| program.funcs.get(f))
            .ok_or_else(|| {
                err(alloc::format!(
                    "debug entry {i} references missing function f{}",
                    entry.func_idx
                ))
            })?;
        if entry.pc >= func.code_len {
            return Err(err(alloc::format!(
                "debug entry {i} pc {} is outside function `{}`",
                entry.pc,
                func.name
            )));
        }
        if !index_ok(entry.source_id, program.debug_sources.len()) {
            return Err(err(alloc::format!(
                "debug entry {i} references missing source {}",
                entry.source_id
            )));
        }
        if entry.byte_start > entry.byte_end {
            return Err(err(alloc::format!(
                "debug entry {i} has an inverted byte range {}..{}",
                entry.byte_start,
                entry.byte_end
            )));
        }
    }
    Ok(())
}
