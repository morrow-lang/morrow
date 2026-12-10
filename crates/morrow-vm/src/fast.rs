//! Pre-decoded, superinstruction-fused execution plan for [`Program`].
//!
//! A [`FastPlan`] is built in a single linear pass over `Program::code` (1-to-1 indexed by
//! bytecode `pc`, so jump targets never shift). Every fused [`FastOp`] preserves the exact
//! fuel, memory, trap, and slice-yield behavior of the underlying MRBC instructions: when a
//! fused sequence would cross a fuel/slice boundary or hit any slow/error path, the VM falls
//! back to single-instruction execution at the same `pc` with zero observable state change.
//!
//! Three plan-level fusions go beyond straight-line superinstructions:
//!
//! - **Guarded loops** ([`LoopPlan`]): a back-edge loop made of one integer exit test, at
//!   most one effect (unique-list store or append, or an integer update), and an integer
//!   step followed by `JUMP head`. The VM runs whole iterations at once, but only after
//!   checking fuel, slice capacity, list uniqueness, bounds, and overflow for the iteration;
//!   on any miss it stops at the loop head, the same state single-stepping would reach.
//! - **Branch on a list element** ([`FastOp::ListGetBranch`]): `list[i]` / `!list[i]`
//!   tests that feed a conditional jump.
//! - **Scalar leaf calls** ([`LeafPlan`]): a one-argument callee whose body starts with an
//!   integer compare-and-branch. The caller folds that entry test into the call, and when
//!   the taken path immediately returns the argument or a scalar constant, it skips the
//!   physical frame while still charging the frame's fuel, depth check, and memory peak.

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

/// Integer operand of a fused sequence: a local slot or an immediate constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IntSrc {
    Local(u16),
    Imm(i64),
}

/// Value stored or appended by a fused list effect: a local slot or a scalar constant.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ValSrc {
    Local(u16),
    Imm(Value),
}

/// `LOAD a; LOAD b|CONST k; ADD_I|SUB_I|MUL_I; STORE dst` (4 instructions, 4 fuel).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ArithStore {
    pub(crate) a: u16,
    pub(crate) b: IntSrc,
    pub(crate) op: IntBin,
    pub(crate) dst: u16,
}

/// `LOAD a; LOAD b|CONST k; LT_I|LE_I|EQ; JUMP_IF_FALSE|TRUE target` (4 instructions).
#[derive(Debug, Clone, Copy)]
pub(crate) struct LoopTest {
    pub(crate) a: u16,
    pub(crate) b: IntSrc,
    pub(crate) cmp: IntCmp,
    pub(crate) jump_if: bool,
    pub(crate) target: u32,
    /// 4, or 5 for `EQ` (which charges one extra unit on integers).
    pub(crate) fuel: u64,
}

/// The single side effect a fused loop iteration may perform besides its step.
#[derive(Debug, Clone, Copy)]
pub(crate) enum LoopEffect {
    None,
    /// `TAKE list; LOAD idx; <val>; LIST_SET; STORE list` (5 fuel).
    ListSet {
        list: u16,
        idx: u16,
        val: ValSrc,
    },
    /// `TAKE list; <val>; LIST_PUSH; STORE list` (4 fuel).
    ListPush {
        list: u16,
        val: ValSrc,
    },
    /// An integer update such as `count += 1` (4 fuel).
    Arith(ArithStore),
}

impl LoopEffect {
    const fn fuel(&self) -> u64 {
        match self {
            Self::None => 0,
            Self::ListSet { .. } => 5,
            Self::ListPush { .. } | Self::Arith(_) => 4,
        }
    }

    const fn stack_need(&self) -> usize {
        match self {
            Self::ListSet { .. } => 3,
            Self::None | Self::ListPush { .. } | Self::Arith(_) => 2,
        }
    }
}

/// A guarded back-edge loop starting at its head `pc`.
///
/// `test_first` loops are `head: test; [effect]; step; JUMP head` (`while` shape); the
/// others are `head: effect; test; step; JUMP head` (inclusive-range `for` shape). The
/// test's taken branch leaves the fused op; falling through continues the iteration.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LoopPlan {
    pub(crate) test_first: bool,
    pub(crate) test: LoopTest,
    pub(crate) effect: LoopEffect,
    pub(crate) step: ArithStore,
    /// `pc` of the test's conditional jump (`last_pc` after the loop exits).
    pub(crate) test_jump_pc: u32,
    /// `pc` of the closing `JUMP head` (`last_pc` after a completed iteration).
    pub(crate) back_jump_pc: u32,
    /// Fuel of an iteration that leaves through the test.
    pub(crate) exit_fuel: u64,
    /// Fuel of a full iteration that jumps back to the head.
    pub(crate) full_fuel: u64,
    /// Operand stack slots the unfused instructions need.
    pub(crate) stack_need: usize,
}

/// What a leaf callee does after its entry compare-and-branch.
#[derive(Debug, Clone, Copy)]
pub(crate) enum LeafPath {
    /// Continue executing the callee at this `pc` in a real frame.
    Enter(u32),
    /// `LOAD 0; RET`: return the argument (2 fuel).
    ReturnArg,
    /// `TRUE|FALSE|UNIT|CONST k; RET`: return a scalar constant (2 fuel).
    ReturnImm(Value),
}

/// Entry test of a one-argument, one-local callee:
/// `LOAD 0; CONST imm; LT_I|LE_I; JUMP_IF_FALSE|TRUE target` (4 fuel).
#[derive(Debug, Clone, Copy)]
pub(crate) struct LeafPlan {
    pub(crate) cmp: IntCmp,
    pub(crate) imm: i64,
    pub(crate) jump_if: bool,
    pub(crate) taken: LeafPath,
    pub(crate) fallthrough: LeafPath,
}

impl LeafPlan {
    /// Path the callee takes for integer argument `arg`.
    pub(crate) const fn path(&self, arg: i64) -> LeafPath {
        let cond = match self.cmp {
            IntCmp::Lt => arg < self.imm,
            IntCmp::Le => arg <= self.imm,
            IntCmp::Eq => arg == self.imm,
        };
        if cond == self.jump_if {
            self.taken
        } else {
            self.fallthrough
        }
    }
}

/// Pre-validated frame layout for a compiled function.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FastFunc {
    pub(crate) code_start: usize,
    pub(crate) code_end: usize,
    pub(crate) argc: usize,
    pub(crate) local_count: usize,
    pub(crate) max_stack: usize,
    /// `local_count` and `max_stack` as stored in the function table.
    pub(crate) raw_local_count: u32,
    pub(crate) raw_max_stack: u32,
    pub(crate) bytes: u64,
    pub(crate) alloc_fuel: u64,
    pub(crate) leaf: Option<LeafPlan>,
    pub(crate) valid: bool,
}

impl FastFunc {
    const INVALID: Self = Self {
        code_start: 0,
        code_end: 0,
        argc: 0,
        local_count: 0,
        max_stack: 0,
        raw_local_count: 0,
        raw_max_stack: 0,
        bytes: 0,
        alloc_fuel: 0,
        leaf: None,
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
        let leaf = if argc == 1 && local_count == 1 && max_stack >= 2 {
            program
                .code
                .get(code_start..code_end)
                .and_then(|code| leaf_plan(program, code))
        } else {
            None
        };
        Self {
            code_start,
            code_end,
            argc,
            local_count,
            max_stack,
            raw_local_count: func.local_count,
            raw_max_stack: func.max_stack,
            bytes,
            alloc_fuel: alloc_fuel(bytes),
            leaf,
            valid: true,
        }
    }
}

/// Recognize the entry compare-and-branch of a one-argument, one-local function body.
fn leaf_plan(program: &Program, code: &[u32]) -> Option<LeafPlan> {
    let [w0, w1, w2, w3, ..] = *code else {
        return None;
    };
    if split_word(w0) != (OP_LOAD, 0) {
        return None;
    }
    let (op1, k) = split_word(w1);
    if op1 != OP_CONST {
        return None;
    }
    let imm = const_int(program, k)?;
    let cmp = match split_word(w2).0 {
        OP_LT_I => IntCmp::Lt,
        OP_LE_I => IntCmp::Le,
        _ => return None,
    };
    let (op3, target) = split_word(w3);
    if !matches!(op3, OP_JUMP_IF_FALSE | OP_JUMP_IF_TRUE) {
        return None;
    }
    let path = |pc: u32| -> Option<LeafPath> {
        let at = usize::try_from(pc).ok()?;
        let &head = code.get(at)?;
        let ret = code
            .get(at.checked_add(1)?)
            .is_some_and(|&w| split_word(w).0 == OP_RET);
        let (op, arg) = split_word(head);
        let imm_value = match op {
            OP_TRUE => Some(Value::Bool(true)),
            OP_FALSE => Some(Value::Bool(false)),
            OP_UNIT => Some(Value::Unit),
            OP_CONST => const_value(program, arg),
            _ => None,
        };
        Some(match (ret, op, imm_value) {
            (true, OP_LOAD, _) if arg == 0 => LeafPath::ReturnArg,
            (true, _, Some(v)) => LeafPath::ReturnImm(v),
            _ => LeafPath::Enter(pc),
        })
    };
    Some(LeafPlan {
        cmp,
        imm,
        jump_if: op3 == OP_JUMP_IF_TRUE,
        taken: path(target)?,
        fallthrough: path(4)?,
    })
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
    /// `LOAD list; LOAD idx; LIST_GET; [NOT;] JUMP_IF_FALSE|TRUE target` on a `Bool`
    /// element (4 or 5 ops). Branches when the element equals `branch_on`.
    ListGetBranch {
        list: u16,
        idx: u16,
        branch_on: bool,
        extra: u8,
        target: u32,
    },
    /// Guarded loop superinstruction; index into [`FastPlan::loops`].
    Loop(u32),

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
    pub(crate) loops: Vec<LoopPlan>,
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
        let mut loops = Vec::new();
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
            fuse_loops(program, func, code, dst, &mut loops);
        }
        Self { funcs, ops, loops }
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
            if let Some(op) = fuse_list_get_branch(code, pc, a, b, code_len) {
                return Some(op);
            }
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

/// `LOAD list; LOAD idx; LIST_GET` at `pc`, followed by `[NOT;] JUMP_IF_FALSE|TRUE target`.
fn fuse_list_get_branch(
    code: &[u32],
    pc: usize,
    list: u16,
    idx: u16,
    code_len: usize,
) -> Option<FastOp> {
    let (op3, arg3) = split_word(*code.get(pc.wrapping_add(3))?);
    let (negate, extra, (jop, target)) = if op3 == OP_NOT {
        (true, 4, split_word(*code.get(pc.wrapping_add(4))?))
    } else {
        (false, 3, (op3, arg3))
    };
    if !matches!(jop, OP_JUMP_IF_FALSE | OP_JUMP_IF_TRUE)
        || usize::try_from(target).map_or(true, |t| t >= code_len)
    {
        return None;
    }
    let jump_if = jop == OP_JUMP_IF_TRUE;
    Some(FastOp::ListGetBranch {
        list,
        idx,
        branch_on: jump_if != negate,
        extra,
        target,
    })
}

fn int_src(program: &Program, word: u32, local_count: usize) -> Option<IntSrc> {
    match split_word(word) {
        (OP_LOAD, slot) => local_u16(slot, local_count).map(IntSrc::Local),
        (OP_CONST, k) => const_int(program, k).map(IntSrc::Imm),
        _ => None,
    }
}

fn val_src(program: &Program, word: u32, local_count: usize) -> Option<ValSrc> {
    match split_word(word) {
        (OP_LOAD, slot) => local_u16(slot, local_count).map(ValSrc::Local),
        (OP_TRUE, _) => Some(ValSrc::Imm(Value::Bool(true))),
        (OP_FALSE, _) => Some(ValSrc::Imm(Value::Bool(false))),
        (OP_UNIT, _) => Some(ValSrc::Imm(Value::Unit)),
        (OP_CONST, k) => const_value(program, k).map(ValSrc::Imm),
        _ => None,
    }
}

/// Words `pc..pc + N` of `code`.
fn words<const N: usize>(code: &[u32], pc: usize) -> Option<[u32; N]> {
    code.get(pc..pc.checked_add(N)?)?.try_into().ok()
}

fn parse_arith(program: &Program, code: &[u32], pc: usize, locals: usize) -> Option<ArithStore> {
    let [w0, w1, w2, w3] = words::<4>(code, pc)?;
    let (OP_LOAD, a) = split_word(w0) else {
        return None;
    };
    let op = match split_word(w2).0 {
        OP_ADD_I => IntBin::Add,
        OP_SUB_I => IntBin::Sub,
        OP_MUL_I => IntBin::Mul,
        _ => return None,
    };
    let (OP_STORE, dst) = split_word(w3) else {
        return None;
    };
    Some(ArithStore {
        a: local_u16(a, locals)?,
        b: int_src(program, w1, locals)?,
        op,
        dst: local_u16(dst, locals)?,
    })
}

fn parse_test(program: &Program, code: &[u32], pc: usize, locals: usize) -> Option<LoopTest> {
    let [w0, w1, w2, w3] = words::<4>(code, pc)?;
    let (OP_LOAD, a) = split_word(w0) else {
        return None;
    };
    let (cmp, fuel) = match split_word(w2).0 {
        OP_LT_I => (IntCmp::Lt, 4),
        OP_LE_I => (IntCmp::Le, 4),
        OP_EQ => (IntCmp::Eq, 5),
        _ => return None,
    };
    let (jop, target) = split_word(w3);
    if !matches!(jop, OP_JUMP_IF_FALSE | OP_JUMP_IF_TRUE)
        || usize::try_from(target).map_or(true, |t| t >= code.len())
    {
        return None;
    }
    Some(LoopTest {
        a: local_u16(a, locals)?,
        b: int_src(program, w1, locals)?,
        cmp,
        jump_if: jop == OP_JUMP_IF_TRUE,
        target,
        fuel,
    })
}

/// A list store or append effect at `pc` and its length in words.
fn parse_list_effect(
    program: &Program,
    code: &[u32],
    pc: usize,
    locals: usize,
) -> Option<(LoopEffect, usize)> {
    let (OP_TAKE, list) = split_word(*code.get(pc)?) else {
        return None;
    };
    let list = local_u16(list, locals)?;
    let not_list = |v: ValSrc| !matches!(v, ValSrc::Local(s) if s == list);
    if let Some([w1, w2, w3, w4]) = words::<4>(code, pc.wrapping_add(1))
        && let (OP_LOAD, idx) = split_word(w1)
        && split_word(w3).0 == OP_LIST_SET
        && split_word(w4) == (OP_STORE, u32::from(list))
        && let Some(idx) = local_u16(idx, locals)
        && idx != list
        && let Some(val) = val_src(program, w2, locals).filter(|&v| not_list(v))
    {
        return Some((LoopEffect::ListSet { list, idx, val }, 5));
    }
    let [w1, w2, w3] = words::<3>(code, pc.wrapping_add(1))?;
    if split_word(w2).0 == OP_LIST_PUSH && split_word(w3) == (OP_STORE, u32::from(list)) {
        let val = val_src(program, w1, locals).filter(|&v| not_list(v))?;
        return Some((LoopEffect::ListPush { list, val }, 4));
    }
    None
}

/// `step; JUMP head` at `pc`; returns the step and the `pc` of its `JUMP`.
fn parse_step(
    program: &Program,
    code: &[u32],
    pc: usize,
    head: usize,
    locals: usize,
) -> Option<(ArithStore, usize)> {
    let step = parse_arith(program, code, pc, locals)?;
    let jump_pc = pc.checked_add(4)?;
    let (OP_JUMP, target) = split_word(*code.get(jump_pc)?) else {
        return None;
    };
    (usize::try_from(target).ok()? == head).then_some((step, jump_pc))
}

/// Recognize a guarded loop whose back edge jumps to `head`.
fn parse_loop(program: &Program, code: &[u32], head: usize, locals: usize) -> Option<LoopPlan> {
    let (test_first, test, test_pc, effect, step, jump_pc) = if let Some(test) =
        parse_test(program, code, head, locals)
    {
        let body = head.checked_add(4)?;
        if let Some((step, jump_pc)) = parse_step(program, code, body, head, locals) {
            (true, test, head, LoopEffect::None, step, jump_pc)
        } else {
            let (effect, len) = match parse_list_effect(program, code, body, locals) {
                Some(found) => found,
                None => (
                    LoopEffect::Arith(parse_arith(program, code, body, locals)?),
                    4,
                ),
            };
            let (step, jump_pc) = parse_step(program, code, body.checked_add(len)?, head, locals)?;
            (true, test, head, effect, step, jump_pc)
        }
    } else {
        let (effect, len) = parse_list_effect(program, code, head, locals)?;
        let test_pc = head.checked_add(len)?;
        let test = parse_test(program, code, test_pc, locals)?;
        let (step, jump_pc) = parse_step(program, code, test_pc.checked_add(4)?, head, locals)?;
        (false, test, test_pc, effect, step, jump_pc)
    };
    let effect_fuel = effect.fuel();
    let exit_fuel = if test_first {
        test.fuel
    } else {
        test.fuel.saturating_add(effect_fuel)
    };
    Some(LoopPlan {
        test_first,
        test,
        effect,
        step,
        test_jump_pc: u32::try_from(test_pc.checked_add(3)?).ok()?,
        back_jump_pc: u32::try_from(jump_pc).ok()?,
        exit_fuel,
        // The step is four instructions plus the closing `JUMP`.
        full_fuel: test.fuel.saturating_add(effect_fuel).saturating_add(5),
        stack_need: effect.stack_need(),
    })
}

/// Replace the op at every recognized loop head with a [`FastOp::Loop`].
fn fuse_loops(
    program: &Program,
    func: &FastFunc,
    code: &[u32],
    out: &mut [FastOp],
    loops: &mut Vec<LoopPlan>,
) {
    for (jump_pc, &word) in code.iter().enumerate() {
        let (OP_JUMP, target) = split_word(word) else {
            continue;
        };
        let Ok(head) = usize::try_from(target) else {
            continue;
        };
        if head >= jump_pc || matches!(out.get(head), Some(FastOp::Loop(_))) {
            continue;
        }
        let Some(plan) = parse_loop(program, code, head, func.local_count) else {
            continue;
        };
        if usize::try_from(plan.back_jump_pc).ok() != Some(jump_pc) {
            continue;
        }
        let Ok(idx) = u32::try_from(loops.len()) else {
            return;
        };
        if let Some(slot) = out.get_mut(head) {
            *slot = FastOp::Loop(idx);
            loops.push(plan);
        }
    }
}
