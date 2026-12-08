//! Pre-decoded, superinstruction-fused execution plan for [`Program`].
//!
//! A [`FastPlan`] is built in a single linear pass over `Program::code` (1-to-1 indexed by
//! bytecode `pc`, so jump targets never shift). Every fused [`FastOp`] preserves the exact
//! fuel, memory, trap, and slice-yield behavior of the underlying MRBC instructions: when a
//! fused sequence would cross a fuel/slice boundary or hit any slow/error path, the VM falls
//! back to single-instruction execution at the same `pc` with zero observable state change.

use alloc::vec;
use alloc::vec::Vec;

use morrow_bytecode::{BuiltinId, ConstValue, FuncDesc, Op, Program};
use morrow_core::costs::{alloc_fuel, frame_logical_bytes};
use morrow_core::limits::MAX_FRAME_SLOTS;
use morrow_core::{TypeDef, TypeId, canonicalize_float};

use crate::heap::Value;

const OP_NOP: u8 = Op::Nop.to_byte();
const OP_UNIT: u8 = Op::Unit.to_byte();
const OP_TRUE: u8 = Op::True.to_byte();
const OP_FALSE: u8 = Op::False.to_byte();
const OP_CONST: u8 = Op::Const.to_byte();
const OP_POP: u8 = Op::Pop.to_byte();
const OP_DUP: u8 = Op::Dup.to_byte();
const OP_LOAD: u8 = Op::Load.to_byte();
const OP_STORE: u8 = Op::Store.to_byte();
const OP_TAKE: u8 = Op::Take.to_byte();
const OP_JUMP: u8 = Op::Jump.to_byte();
const OP_JUMP_IF_FALSE: u8 = Op::JumpIfFalse.to_byte();
const OP_JUMP_IF_TRUE: u8 = Op::JumpIfTrue.to_byte();
const OP_CALL: u8 = Op::Call.to_byte();
const OP_BUILTIN: u8 = Op::Builtin.to_byte();
const OP_RET: u8 = Op::Ret.to_byte();
const OP_ADD_I: u8 = Op::AddI.to_byte();
const OP_SUB_I: u8 = Op::SubI.to_byte();
const OP_MUL_I: u8 = Op::MulI.to_byte();
const OP_DIV_I: u8 = Op::DivI.to_byte();
const OP_REM_I: u8 = Op::RemI.to_byte();
const OP_NEG_I: u8 = Op::NegI.to_byte();
const OP_LT_I: u8 = Op::LtI.to_byte();
const OP_LE_I: u8 = Op::LeI.to_byte();
const OP_NOT: u8 = Op::Not.to_byte();
const OP_EQ: u8 = Op::Eq.to_byte();
const OP_MAKE_RECORD: u8 = Op::MakeRecord.to_byte();
const OP_FIELD_GET: u8 = Op::FieldGet.to_byte();
const OP_IS_VARIANT: u8 = Op::IsVariant.to_byte();
const OP_VARIANT_GET: u8 = Op::VariantGet.to_byte();
const OP_MAKE_LIST: u8 = Op::MakeList.to_byte();
const OP_LIST_LEN: u8 = Op::ListLen.to_byte();
const OP_LIST_GET: u8 = Op::ListGet.to_byte();
const OP_LIST_SET: u8 = Op::ListSet.to_byte();
const OP_LIST_PUSH: u8 = Op::ListPush.to_byte();

const BUILTIN_STRING_BYTE_LEN: u32 = BuiltinId::StringByteLen.id();
const BUILTIN_STRING_IS_EMPTY: u32 = BuiltinId::StringIsEmpty.id();
const BUILTIN_STRING_STARTS_WITH: u32 = BuiltinId::StringStartsWith.id();
const BUILTIN_STRING_ENDS_WITH: u32 = BuiltinId::StringEndsWith.id();
const BUILTIN_STRING_MATCHES_GLOB: u32 = BuiltinId::StringMatchesGlob.id();
const BUILTIN_LIST_IS_EMPTY: u32 = BuiltinId::ListIsEmpty.id();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IntCmp {
    Lt,
    Le,
    Eq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IntBin {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Lt,
    Le,
}

/// Pre-validated frame layout for a compiled function.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FastFunc {
    pub(crate) code_start: usize,
    pub(crate) code_end: usize,
    pub(crate) code_len: u32,
    pub(crate) argc: usize,
    pub(crate) local_count: usize,
    pub(crate) max_stack: usize,
    pub(crate) bytes: u64,
    pub(crate) alloc_fuel: u64,
    pub(crate) valid: bool,
}

impl FastFunc {
    const INVALID: Self = Self {
        code_start: 0,
        code_end: 0,
        code_len: 0,
        argc: 0,
        local_count: 0,
        max_stack: 0,
        bytes: 0,
        alloc_fuel: 0,
        valid: false,
    };

    fn from_desc(program: &Program, func: &FuncDesc) -> Self {
        let argc = func.sig.params.len();
        let Some(slots) = func.local_count.checked_add(func.max_stack) else {
            return Self::INVALID;
        };
        let Ok(local_count) = usize::try_from(func.local_count) else {
            return Self::INVALID;
        };
        if slots > MAX_FRAME_SLOTS || local_count < argc {
            return Self::INVALID;
        }
        let Ok(code_start) = usize::try_from(func.code_start) else {
            return Self::INVALID;
        };
        let Ok(code_len_usize) = usize::try_from(func.code_len) else {
            return Self::INVALID;
        };
        let Some(code_end) = code_start.checked_add(code_len_usize) else {
            return Self::INVALID;
        };
        if code_end > program.code.len() {
            return Self::INVALID;
        }
        let Ok(max_stack) = usize::try_from(func.max_stack) else {
            return Self::INVALID;
        };
        let bytes = frame_logical_bytes(func.local_count, func.max_stack);
        Self {
            code_start,
            code_end,
            code_len: func.code_len,
            argc,
            local_count,
            max_stack,
            bytes,
            alloc_fuel: alloc_fuel(bytes),
            valid: true,
        }
    }
}

/// Pre-decoded fast instruction or fused superinstruction at a single bytecode `pc`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum FastOp {
    // --- Fused superinstructions ---
    /// `LOAD a; CONST imm; LT_I|LE_I; JUMP_IF_FALSE|TRUE target` (4 ops, extra=3).
    JumpIfCmpLocalConst {
        a: u16,
        cmp: IntCmp,
        jump_if: bool,
        target: u32,
        imm: i64,
    },
    /// `LOAD a; LOAD b; LT_I|LE_I|EQ; JUMP_IF_FALSE|TRUE target` (4 ops, extra=3 or 4).
    JumpIfCmpLocals {
        a: u16,
        b: u16,
        cmp: IntCmp,
        jump_if: bool,
        target: u32,
    },
    /// `LOAD a; CONST imm; ADD_I|SUB_I; STORE dst [; JUMP t]` (4 or 5 ops).
    AddConstStore {
        a: u16,
        dst: u16,
        is_sub: bool,
        extra: u8,
        next_pc: u32,
        imm: i64,
    },
    /// `LOAD a; LOAD b; ADD_I|SUB_I|MUL_I; STORE dst [; JUMP t]` (4 or 5 ops).
    BinopLocalsStore {
        a: u16,
        b: u16,
        dst: u16,
        op: IntBin,
        extra: u8,
        next_pc: u32,
    },
    /// `LOAD a; CONST imm; ADD_I|SUB_I; CALL func_idx` for 1-arg 1-local functions.
    AddConstCall1 {
        a: u16,
        is_sub: bool,
        func_idx: u32,
        imm: i64,
    },
    /// `LOAD a; CONST imm; ADD_I|SUB_I` (3 ops, extra=2).
    AddConstPush {
        a: u16,
        is_sub: bool,
        imm: i64,
    },
    /// `LOAD a; RET` for nested frames (2 ops, extra=1).
    LoadRet {
        a: u16,
    },
    /// `ADD_I; RET` for nested frames (2 ops, extra=1).
    AddIRet,
    /// `LOAD list; LOAD idx; LIST_GET [; STORE dst]` (3 or 4 ops, no list RC churn).
    ListGetLocal {
        list: u16,
        idx: u16,
        dst: u16,
        store: bool,
    },
    /// `TAKE list; LOAD idx; TRUE|FALSE; LIST_SET; STORE list` (5 ops, extra=4).
    ListSetLocalBool {
        list: u16,
        idx: u16,
        val: bool,
    },
    /// `TAKE list; LOAD idx; LOAD val; LIST_SET; STORE list` (5 ops, extra=4).
    ListSetLocal {
        list: u16,
        idx: u16,
        val: u16,
    },
    /// `TAKE list; TRUE|FALSE; LIST_PUSH; STORE list` (4 ops, extra=3).
    ListPushLocalBool {
        list: u16,
        val: bool,
    },
    /// `TAKE list; LOAD val; LIST_PUSH; STORE list` (4 ops, extra=3).
    ListPushLocal {
        list: u16,
        val: u16,
    },
    /// `LOAD rec; FIELD_GET field` (2 ops, extra=1, no rec RC churn).
    LoadField {
        rec: u16,
        field: u16,
    },

    // --- Single pre-decoded fast instructions ---
    Nop,
    Pop,
    Dup,
    Load(u16),
    Store(u16),
    Take(u16),
    PushConst(Value),
    Jump(u32),
    JumpIf {
        jump_if: bool,
        target: u32,
    },
    IntBinop(IntBin),
    NegI,
    Not,
    Eq,
    Call(u32),
    Ret,
    ListLen,
    ListGet,
    ListSet,
    ListPush,
    MakeList(u32),
    FieldGet(u16),
    MakeRecord {
        type_id: u16,
        arity: u16,
    },
    IsVariant(u32),
    VariantGet(u16),
    Builtin(u32),
    /// Fall back to `Interp::step` on the original bytecode word at `pc`.
    Slow,
}

/// Pre-decoded execution plan attached to an instantiated [`Program`].
#[derive(Debug, Clone)]
pub struct FastPlan {
    pub(crate) funcs: Vec<FastFunc>,
    pub(crate) ops: Vec<FastOp>,
}

impl FastPlan {
    /// Compile a [`FastPlan`] from `program` in a single linear pass.
    pub fn compile(program: &Program) -> Self {
        let funcs: Vec<FastFunc> = program
            .funcs
            .iter()
            .map(|f| FastFunc::from_desc(program, f))
            .collect();
        let mut ops = vec![FastOp::Slow; program.code.len()];
        for func in &funcs {
            if !func.valid {
                continue;
            }
            let Some(code) = program.code.get(func.code_start..func.code_end) else {
                continue;
            };
            let Some(dst) = ops.get_mut(func.code_start..func.code_end) else {
                continue;
            };
            decode_function(program, &funcs, func, code, dst);
        }
        Self { funcs, ops }
    }
}

const fn split_word(word: u32) -> (u8, u32) {
    let [op, ..] = word.to_le_bytes();
    (op, word >> 8)
}

fn local_u16(operand: u32, local_count: usize) -> Option<u16> {
    let idx = usize::try_from(operand).ok()?;
    if idx < local_count {
        u16::try_from(idx).ok()
    } else {
        None
    }
}

fn const_int(program: &Program, idx: u32) -> Option<i64> {
    let pos = usize::try_from(idx).ok()?;
    match program.consts.get(pos) {
        Some(ConstValue::Int(n)) => Some(*n),
        _ => None,
    }
}

fn const_value(program: &Program, idx: u32) -> Option<Value> {
    let pos = usize::try_from(idx).ok()?;
    match program.consts.get(pos) {
        Some(ConstValue::Int(n)) => Some(Value::Int(*n)),
        Some(ConstValue::Float(x)) => canonicalize_float(*x).ok().map(Value::Float),
        Some(ConstValue::String(id))
            if usize::try_from(*id).is_ok_and(|i| i < program.strings.len()) =>
        {
            Some(Value::ConstStr(*id))
        }
        _ => None,
    }
}

#[allow(clippy::too_many_lines)] // flat single-pass decoder
fn decode_function(
    program: &Program,
    funcs: &[FastFunc],
    func: &FastFunc,
    code: &[u32],
    out: &mut [FastOp],
) {
    let len = code.len();
    let local_count = func.local_count;
    for pc in 0..len {
        let Some(&w0) = code.get(pc) else {
            break;
        };
        let (op0, arg0) = split_word(w0);
        let decoded = match op0 {
            OP_LOAD => local_u16(arg0, local_count).map_or(FastOp::Slow, |a| {
                fuse_load(program, funcs, code, pc, a, local_count, len).unwrap_or(FastOp::Load(a))
            }),
            OP_TAKE => local_u16(arg0, local_count).map_or(FastOp::Slow, |l| {
                fuse_take(code, pc, l, local_count).unwrap_or(FastOp::Take(l))
            }),
            OP_ADD_I => {
                if code
                    .get(pc.wrapping_add(1))
                    .is_some_and(|&w| split_word(w).0 == OP_RET)
                {
                    FastOp::AddIRet
                } else {
                    FastOp::IntBinop(IntBin::Add)
                }
            }
            OP_STORE => local_u16(arg0, local_count).map_or(FastOp::Slow, FastOp::Store),
            OP_POP => FastOp::Pop,
            OP_DUP => FastOp::Dup,
            OP_NOP => FastOp::Nop,
            OP_UNIT => FastOp::PushConst(Value::Unit),
            OP_TRUE => FastOp::PushConst(Value::Bool(true)),
            OP_FALSE => FastOp::PushConst(Value::Bool(false)),
            OP_CONST => const_value(program, arg0).map_or(FastOp::Slow, FastOp::PushConst),
            OP_JUMP => {
                if usize::try_from(arg0).is_ok_and(|t| t < len) {
                    FastOp::Jump(arg0)
                } else {
                    FastOp::Slow
                }
            }
            OP_JUMP_IF_FALSE | OP_JUMP_IF_TRUE => {
                if usize::try_from(arg0).is_ok_and(|t| t < len) {
                    FastOp::JumpIf {
                        jump_if: op0 == OP_JUMP_IF_TRUE,
                        target: arg0,
                    }
                } else {
                    FastOp::Slow
                }
            }
            OP_SUB_I => FastOp::IntBinop(IntBin::Sub),
            OP_MUL_I => FastOp::IntBinop(IntBin::Mul),
            OP_DIV_I => FastOp::IntBinop(IntBin::Div),
            OP_REM_I => FastOp::IntBinop(IntBin::Rem),
            OP_LT_I => FastOp::IntBinop(IntBin::Lt),
            OP_LE_I => FastOp::IntBinop(IntBin::Le),
            OP_NEG_I => FastOp::NegI,
            OP_NOT => FastOp::Not,
            OP_EQ => FastOp::Eq,
            OP_CALL => {
                if usize::try_from(arg0)
                    .ok()
                    .and_then(|i| funcs.get(i))
                    .is_some_and(|f| f.valid)
                {
                    FastOp::Call(arg0)
                } else {
                    FastOp::Slow
                }
            }
            OP_RET => FastOp::Ret,
            OP_LIST_LEN => FastOp::ListLen,
            OP_LIST_GET => FastOp::ListGet,
            OP_LIST_SET => FastOp::ListSet,
            OP_LIST_PUSH => FastOp::ListPush,
            OP_MAKE_LIST => FastOp::MakeList(arg0),
            OP_FIELD_GET => u16::try_from(arg0).map_or(FastOp::Slow, FastOp::FieldGet),
            OP_MAKE_RECORD => {
                if let Ok(tid) = u16::try_from(arg0)
                    && let Some(TypeDef::Record { fields, .. }) = program.types.get(TypeId(tid))
                    && let Ok(arity) = u16::try_from(fields.len())
                {
                    FastOp::MakeRecord {
                        type_id: tid,
                        arity,
                    }
                } else {
                    FastOp::Slow
                }
            }
            OP_IS_VARIANT => FastOp::IsVariant(arg0),
            OP_VARIANT_GET => u16::try_from(arg0).map_or(FastOp::Slow, FastOp::VariantGet),
            OP_BUILTIN
                if matches!(
                    arg0,
                    BUILTIN_STRING_BYTE_LEN
                        | BUILTIN_STRING_IS_EMPTY
                        | BUILTIN_LIST_IS_EMPTY
                        | BUILTIN_STRING_MATCHES_GLOB
                        | BUILTIN_STRING_STARTS_WITH
                        | BUILTIN_STRING_ENDS_WITH
                ) =>
            {
                FastOp::Builtin(arg0)
            }
            _ => FastOp::Slow,
        };
        if let Some(slot) = out.get_mut(pc) {
            *slot = decoded;
        }
    }
}

#[allow(clippy::too_many_lines)] // flat pattern recognizer for LOAD-led superinstructions
fn fuse_load(
    program: &Program,
    funcs: &[FastFunc],
    code: &[u32],
    pc: usize,
    a: u16,
    local_count: usize,
    code_len: usize,
) -> Option<FastOp> {
    let (op1, arg1) = split_word(*code.get(pc.wrapping_add(1))?);
    if op1 == OP_RET {
        return Some(FastOp::LoadRet { a });
    }
    if op1 == OP_FIELD_GET {
        let field = u16::try_from(arg1).ok()?;
        return Some(FastOp::LoadField { rec: a, field });
    }
    if op1 == OP_CONST
        && let Some(imm) = const_int(program, arg1)
        && let Some(&w2) = code.get(pc.wrapping_add(2))
    {
        let (op2, _) = split_word(w2);
        if matches!(op2, OP_LT_I | OP_LE_I)
            && let Some(&w3) = code.get(pc.wrapping_add(3))
        {
            let (op3, target) = split_word(w3);
            if matches!(op3, OP_JUMP_IF_FALSE | OP_JUMP_IF_TRUE)
                && usize::try_from(target).is_ok_and(|t| t < code_len)
            {
                return Some(FastOp::JumpIfCmpLocalConst {
                    a,
                    cmp: if op2 == OP_LT_I {
                        IntCmp::Lt
                    } else {
                        IntCmp::Le
                    },
                    jump_if: op3 == OP_JUMP_IF_TRUE,
                    target,
                    imm,
                });
            }
        }
        if matches!(op2, OP_ADD_I | OP_SUB_I) {
            let is_sub = op2 == OP_SUB_I;
            if let Some(&w3) = code.get(pc.wrapping_add(3)) {
                let (op3, arg3) = split_word(w3);
                if op3 == OP_STORE
                    && let Some(dst) = local_u16(arg3, local_count)
                {
                    if let Some(&w4) = code.get(pc.wrapping_add(4))
                        && let (OP_JUMP, jt) = split_word(w4)
                        && usize::try_from(jt).is_ok_and(|t| t < code_len)
                    {
                        return Some(FastOp::AddConstStore {
                            a,
                            dst,
                            is_sub,
                            extra: 4,
                            next_pc: jt,
                            imm,
                        });
                    }
                    let next_pc = u32::try_from(pc.wrapping_add(4)).ok()?;
                    return Some(FastOp::AddConstStore {
                        a,
                        dst,
                        is_sub,
                        extra: 3,
                        next_pc,
                        imm,
                    });
                }
                if op3 == OP_CALL
                    && let Ok(f_idx) = usize::try_from(arg3)
                    && let Some(callee) = funcs.get(f_idx)
                    && callee.valid
                    && callee.argc == 1
                    && callee.local_count == 1
                {
                    return Some(FastOp::AddConstCall1 {
                        a,
                        is_sub,
                        func_idx: arg3,
                        imm,
                    });
                }
            }
            return Some(FastOp::AddConstPush { a, is_sub, imm });
        }
    }
    if op1 == OP_LOAD
        && let Some(b) = local_u16(arg1, local_count)
        && let Some(&w2) = code.get(pc.wrapping_add(2))
    {
        let (op2, _) = split_word(w2);
        if matches!(op2, OP_LT_I | OP_LE_I | OP_EQ)
            && let Some(&w3) = code.get(pc.wrapping_add(3))
        {
            let (op3, target) = split_word(w3);
            if matches!(op3, OP_JUMP_IF_FALSE | OP_JUMP_IF_TRUE)
                && usize::try_from(target).is_ok_and(|t| t < code_len)
            {
                let cmp = match op2 {
                    OP_LT_I => IntCmp::Lt,
                    OP_LE_I => IntCmp::Le,
                    _ => IntCmp::Eq,
                };
                return Some(FastOp::JumpIfCmpLocals {
                    a,
                    b,
                    cmp,
                    jump_if: op3 == OP_JUMP_IF_TRUE,
                    target,
                });
            }
        }
        if matches!(op2, OP_ADD_I | OP_SUB_I | OP_MUL_I)
            && let Some(&w3) = code.get(pc.wrapping_add(3))
            && let (OP_STORE, arg3) = split_word(w3)
            && let Some(dst) = local_u16(arg3, local_count)
        {
            let op = match op2 {
                OP_ADD_I => IntBin::Add,
                OP_SUB_I => IntBin::Sub,
                _ => IntBin::Mul,
            };
            if let Some(&w4) = code.get(pc.wrapping_add(4))
                && let (OP_JUMP, jt) = split_word(w4)
                && usize::try_from(jt).is_ok_and(|t| t < code_len)
            {
                return Some(FastOp::BinopLocalsStore {
                    a,
                    b,
                    dst,
                    op,
                    extra: 4,
                    next_pc: jt,
                });
            }
            let next_pc = u32::try_from(pc.wrapping_add(4)).ok()?;
            return Some(FastOp::BinopLocalsStore {
                a,
                b,
                dst,
                op,
                extra: 3,
                next_pc,
            });
        }
        if op2 == OP_LIST_GET {
            if let Some(&w3) = code.get(pc.wrapping_add(3))
                && let (OP_STORE, arg3) = split_word(w3)
                && let Some(dst) = local_u16(arg3, local_count)
            {
                return Some(FastOp::ListGetLocal {
                    list: a,
                    idx: b,
                    dst,
                    store: true,
                });
            }
            return Some(FastOp::ListGetLocal {
                list: a,
                idx: b,
                dst: 0,
                store: false,
            });
        }
    }
    None
}

fn fuse_take(code: &[u32], pc: usize, list: u16, local_count: usize) -> Option<FastOp> {
    let (op1, arg1) = split_word(*code.get(pc.wrapping_add(1))?);
    let (op2, arg2) = split_word(*code.get(pc.wrapping_add(2))?);
    let (op3, arg3) = split_word(*code.get(pc.wrapping_add(3))?);
    // Pattern 1: TAKE list; LOAD idx; (TRUE|FALSE|LOAD val); LIST_SET; STORE list
    if op1 == OP_LOAD
        && op3 == OP_LIST_SET
        && let Some(&w4) = code.get(pc.wrapping_add(4))
        && let (OP_STORE, store_arg) = split_word(w4)
        && store_arg == u32::from(list)
        && let Some(idx) = local_u16(arg1, local_count)
        && idx != list
    {
        match op2 {
            OP_TRUE => {
                return Some(FastOp::ListSetLocalBool {
                    list,
                    idx,
                    val: true,
                });
            }
            OP_FALSE => {
                return Some(FastOp::ListSetLocalBool {
                    list,
                    idx,
                    val: false,
                });
            }
            OP_LOAD => {
                if let Some(val) = local_u16(arg2, local_count)
                    && val != list
                {
                    return Some(FastOp::ListSetLocal { list, idx, val });
                }
            }
            _ => {}
        }
    }
    // Pattern 2: TAKE list; (TRUE|FALSE|LOAD val); LIST_PUSH; STORE list
    if op2 == OP_LIST_PUSH && op3 == OP_STORE && arg3 == u32::from(list) {
        match op1 {
            OP_TRUE => return Some(FastOp::ListPushLocalBool { list, val: true }),
            OP_FALSE => return Some(FastOp::ListPushLocalBool { list, val: false }),
            OP_LOAD => {
                if let Some(val) = local_u16(arg1, local_count)
                    && val != list
                {
                    return Some(FastOp::ListPushLocal { list, val });
                }
            }
            _ => {}
        }
    }
    None
}
