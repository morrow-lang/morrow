//! Pre-decoded, superinstruction-fused execution plan for [`Program`].
//!
//! A [`FastPlan`] is built in a single linear pass over `Program::code` (1-to-1 indexed by
//! bytecode `pc`, so jump targets never shift). Every fused [`FastOp`] is 8 bytes wide and
//! preserves the exact fuel, memory, trap, and slice-yield behavior of the underlying MRBC
//! instructions: when a fused sequence would cross a fuel/slice boundary or hit any slow/error
//! path, the VM falls back to single-instruction execution at the same `pc` with zero
//! observable state change.
//!
//! Four plan-level fusions go beyond straight-line superinstructions:
//!
//! - **Guarded loops** ([`LoopPlan`]): a back-edge loop made of one integer exit test, at
//!   most one effect (unique-list store or append, or an integer update), and an integer
//!   step followed by `JUMP head`. The VM runs whole iterations at once in hoisted registers
//!   (or batched list mutations), only after checking fuel, slice capacity, list uniqueness,
//!   bounds, memory headroom, and overflow; on any miss it stops at the loop head.
//! - **Guarded conditional-skip scans** ([`ScanPlan`]): a `ListGetBranch` whose taken branch
//!   jumps to a loop footer (`test; step; JUMP head` or `step; JUMP test`) that returns to the
//!   same branch, scanning skipped boolean elements in a tight register loop over a single
//!   list borrow.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnaryOp {
    ListLen,
    StrByteLen,
    StrIsEmpty,
    ListIsEmpty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StrPred {
    MatchesGlob,
    StartsWith,
    EndsWith,
}

pub(crate) const fn pack_cmp(cmp: IntCmp, jump_if: bool) -> u8 {
    let c = match cmp {
        IntCmp::Lt => 0,
        IntCmp::Le => 1,
        IntCmp::Eq => 2,
    };
    if jump_if { c | 4 } else { c }
}

pub(crate) const fn unpack_cmp(flags: u8) -> (IntCmp, bool) {
    let cmp = match flags & 3 {
        0 => IntCmp::Lt,
        1 => IntCmp::Le,
        _ => IntCmp::Eq,
    };
    (cmp, (flags & 4) != 0)
}

pub(crate) const fn pack_add_store(is_sub: bool, extra: u8) -> u8 {
    (extra << 1) | if is_sub { 1 } else { 0 }
}

pub(crate) const fn unpack_add_store(flags: u8) -> (bool, u8) {
    ((flags & 1) != 0, flags >> 1)
}

pub(crate) const fn pack_bin_store(op: IntBin, extra: u8) -> u8 {
    let bits = match op {
        IntBin::Add => 0,
        IntBin::Sub => 1,
        IntBin::Mul => 2,
        _ => 3,
    };
    (extra << 2) | bits
}

pub(crate) const fn unpack_bin_store(flags: u8) -> (IntBin, u8) {
    let op = match flags & 3 {
        0 => IntBin::Add,
        1 => IntBin::Sub,
        2 => IntBin::Mul,
        _ => IntBin::Div,
    };
    (op, flags >> 2)
}

pub(crate) const fn pack_list_branch(branch_on: bool, extra: u8) -> u8 {
    (extra << 1) | if branch_on { 1 } else { 0 }
}

pub(crate) const fn unpack_list_branch(flags: u8) -> (bool, u8) {
    ((flags & 1) != 0, flags >> 1)
}

pub(crate) const fn pack_str_pred(pred: StrPred, has_jump: bool, jump_if: bool) -> u8 {
    let p = match pred {
        StrPred::MatchesGlob => 0,
        StrPred::StartsWith => 1,
        StrPred::EndsWith => 2,
    };
    p | if has_jump { 4 } else { 0 } | if jump_if { 8 } else { 0 }
}

pub(crate) const fn unpack_str_pred(flags: u8) -> (StrPred, bool, bool) {
    let pred = match flags & 3 {
        0 => StrPred::MatchesGlob,
        1 => StrPred::StartsWith,
        _ => StrPred::EndsWith,
    };
    (pred, (flags & 4) != 0, (flags & 8) != 0)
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

/// A guarded conditional-skip list scan starting at a `ListGetBranch` at `head`:
/// `head: LOAD list; LOAD idx; LIST_GET; [NOT;] JUMP_IF_* footer`
/// `footer: test(exit); step; JUMP head` (when `test_before_step` is true), or
/// `footer: step; JUMP test_pc` where `test_pc` falls through to `head` (`test_before_step == false`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScanPlan {
    pub(crate) list: u16,
    pub(crate) idx: u16,
    pub(crate) skip_on: bool,
    pub(crate) test_before_step: bool,
    pub(crate) branch_fuel: u64,
    pub(crate) body_pc: u32,
    pub(crate) branch_jump_pc: u32,
    pub(crate) test: LoopTest,
    pub(crate) step: ArithStore,
    pub(crate) test_jump_pc: u32,
    pub(crate) back_jump_pc: u32,
    pub(crate) skip_full_fuel: u64,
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

/// Entry test of a one-argument, one-local callee, normalized to `arg < threshold`:
/// `LOAD 0; CONST imm; LT_I|LE_I; JUMP_IF_FALSE|TRUE target` (4 fuel).
#[derive(Debug, Clone, Copy)]
pub(crate) struct LeafPlan {
    pub(crate) threshold: i64,
    pub(crate) below: LeafPath,
    pub(crate) at_or_above: LeafPath,
}

impl LeafPlan {
    /// Path the callee takes for integer argument `arg`.
    #[inline]
    pub(crate) const fn path(&self, arg: i64) -> &LeafPath {
        if arg < self.threshold {
            &self.below
        } else {
            &self.at_or_above
        }
    }
}

/// Sentinel [`FastFunc::leaf`] value when a function has no [`LeafPlan`].
pub(crate) const NO_LEAF: u16 = u16::MAX;
/// Sentinel [`FastFunc::max_stack`] value for invalid function descriptors (`MAX_FRAME_SLOTS < u16::MAX`).
const INVALID_STACK: u16 = u16::MAX;

/// Pre-validated 32-byte frame layout for a compiled function.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FastFunc {
    pub(crate) bytes: u64,
    pub(crate) alloc_fuel: u64,
    pub(crate) code_start: u32,
    pub(crate) code_end: u32,
    pub(crate) argc: u16,
    pub(crate) local_count: u16,
    pub(crate) max_stack: u16,
    /// Index into [`FastPlan::leaves`], or [`NO_LEAF`] when absent.
    pub(crate) leaf: u16,
}

const _: () = assert!(core::mem::size_of::<FastFunc>() == 32);

impl FastFunc {
    const INVALID: Self = Self {
        bytes: 0,
        alloc_fuel: 0,
        code_start: 0,
        code_end: 0,
        argc: 0,
        local_count: 0,
        max_stack: INVALID_STACK,
        leaf: NO_LEAF,
    };

    #[inline]
    pub(crate) const fn is_valid(&self) -> bool {
        self.max_stack != INVALID_STACK
    }

    #[inline]
    pub(crate) fn code_range(&self) -> core::ops::Range<usize> {
        usize::try_from(self.code_start).unwrap_or(usize::MAX)
            ..usize::try_from(self.code_end).unwrap_or(usize::MAX)
    }

    fn from_desc(program: &Program, func: &FuncDesc, leaves: &mut Vec<LeafPlan>) -> Self {
        let argc = func.sig.params.len();
        let Some(slots) = func.local_count.checked_add(func.max_stack) else {
            return Self::INVALID;
        };
        let Ok(local_count_usize) = usize::try_from(func.local_count) else {
            return Self::INVALID;
        };
        if slots > MAX_FRAME_SLOTS || local_count_usize < argc {
            return Self::INVALID;
        }
        let Ok(argc_u16) = u16::try_from(argc) else {
            return Self::INVALID;
        };
        let Ok(local_count) = u16::try_from(func.local_count) else {
            return Self::INVALID;
        };
        let Ok(max_stack) = u16::try_from(func.max_stack) else {
            return Self::INVALID;
        };
        if max_stack == INVALID_STACK {
            return Self::INVALID;
        }
        let Ok(code_start_usize) = usize::try_from(func.code_start) else {
            return Self::INVALID;
        };
        let Ok(code_len_usize) = usize::try_from(func.code_len) else {
            return Self::INVALID;
        };
        let Some(code_end_usize) = code_start_usize.checked_add(code_len_usize) else {
            return Self::INVALID;
        };
        if code_end_usize > program.code.len() {
            return Self::INVALID;
        }
        let Ok(code_end) = u32::try_from(code_end_usize) else {
            return Self::INVALID;
        };
        let bytes = frame_logical_bytes(func.local_count, func.max_stack);
        let leaf = if argc == 1 && local_count == 1 && max_stack >= 2 {
            program
                .code
                .get(code_start_usize..code_end_usize)
                .and_then(|code| leaf_plan(program, code))
                .and_then(|plan| {
                    let idx = u16::try_from(leaves.len()).ok().filter(|&i| i != NO_LEAF)?;
                    leaves.push(plan);
                    Some(idx)
                })
                .unwrap_or(NO_LEAF)
        } else {
            NO_LEAF
        };
        Self {
            bytes,
            alloc_fuel: alloc_fuel(bytes),
            code_start: func.code_start,
            code_end,
            argc: argc_u16,
            local_count,
            max_stack,
            leaf,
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
    let is_le = match split_word(w2).0 {
        OP_LT_I => false,
        OP_LE_I => true,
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
    let taken = path(target)?;
    let fallthrough = path(4)?;
    let jump_if = op3 == OP_JUMP_IF_TRUE;
    let (when_true, when_false) = if jump_if {
        (taken, fallthrough)
    } else {
        (fallthrough, taken)
    };
    let (threshold, below, at_or_above) = if is_le {
        // `arg <= i64::MAX` holds for every `i64`.
        imm.checked_add(1)
            .map_or((i64::MIN, when_true, when_true), |next| {
                (next, when_true, when_false)
            })
    } else {
        (imm, when_true, when_false)
    };
    Some(LeafPlan {
        threshold,
        below,
        at_or_above,
    })
}

/// Pre-decoded 8-byte fast instruction or fused superinstruction at a single bytecode `pc`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum FastOp {
    // --- Fused superinstructions ---
    /// `LOAD a; CONST imm; LT_I|LE_I; [NOT]; [DUP]; JUMP_IF_FALSE|TRUE target; [POP]`.
    JumpIfCmpLocalConst {
        a: u8,
        flags: u8,
        target: u16,
        magnitude: u16,
    },
    /// `LOAD a; LOAD b; LT_I|LE_I|EQ; JUMP_IF_FALSE|TRUE target` (4 ops; supports Int, Bool, String Eq).
    JumpIfCmpLocals {
        a: u8,
        b: u8,
        flags: u8,
        target: u32,
    },
    /// `LOAD a; LOAD b; EQ` (3 ops, zero RC churn on strings).
    EqLocals {
        a: u8,
        b: u8,
    },
    /// `LOAD a; LOAD b; EQ; DUP; JUMP_IF_TRUE|FALSE target; POP` (5 or 6 ops, zero RC churn).
    EqLocalsShortCircuit {
        a: u8,
        b: u8,
        jump_if: bool,
        target: u32,
    },
    /// `LOAD a; LOAD b; BUILTIN matches_glob|starts_with|ends_with [; JUMP_IF_* target]` (3 or 4 ops).
    StrPredLocals {
        a: u8,
        b: u8,
        flags: u8,
        target: u32,
    },
    /// `LOAD a; (LIST_LEN | String.byte_len | String.is_empty | List.is_empty)` (2 ops, zero RC churn).
    LoadUnary {
        a: u16,
        kind: UnaryOp,
    },
    /// `LOAD a; CONST imm; ADD_I|SUB_I; STORE dst [; JUMP t]` (4 or 5 ops).
    AddConstStore {
        a: u8,
        dst: u8,
        flags: u8,
        next_pc: u16,
        imm: i16,
    },
    /// `LOAD a; LOAD b; ADD_I|SUB_I|MUL_I; STORE dst [; JUMP t]` (4 or 5 ops).
    BinopLocalsStore {
        a: u8,
        b: u8,
        dst: u8,
        flags: u8,
        next_pc: u16,
    },
    /// `LOAD a; CONST imm; ADD_I|SUB_I; CALL func_idx` for 1-arg 1-local functions.
    AddConstCall1 {
        a: u8,
        is_sub: bool,
        func_idx: u16,
        imm: i16,
    },
    /// `LOAD a; CONST imm; ADD_I|SUB_I` (3 ops, extra=2).
    AddConstPush {
        a: u8,
        is_sub: bool,
        imm: i32,
    },
    /// `LOAD a; RET` for nested frames (2 ops, extra=1).
    LoadRet {
        a: u16,
    },
    /// `ADD_I; RET` for nested frames (2 ops, extra=1).
    AddIRet,
    /// `LOAD list; LOAD idx; LIST_GET [; STORE dst]` (3 or 4 ops, no list RC churn).
    ListGetLocal {
        list: u8,
        idx: u8,
        dst: u8,
        store: bool,
    },
    /// `TAKE list; LOAD idx; TRUE|FALSE; LIST_SET; STORE list` (5 ops, extra=4).
    ListSetLocalBool {
        list: u8,
        idx: u8,
        val: bool,
    },
    /// `TAKE list; LOAD idx; LOAD val; LIST_SET; STORE list` (5 ops, extra=4).
    ListSetLocal {
        list: u8,
        idx: u8,
        val: u8,
    },
    /// `TAKE list; TRUE|FALSE; LIST_PUSH; STORE list` (4 ops, extra=3).
    ListPushLocalBool {
        list: u8,
        val: bool,
    },
    /// `TAKE list; LOAD val; LIST_PUSH; STORE list` (4 ops, extra=3).
    ListPushLocal {
        list: u8,
        val: u8,
    },
    /// `LOAD rec; FIELD_GET field` (2 ops, extra=1, no rec RC churn).
    LoadField {
        rec: u16,
        field: u16,
    },
    /// `LOAD list; LOAD idx; LIST_GET; [NOT;] JUMP_IF_FALSE|TRUE target` on a `Bool`
    /// element (4 or 5 ops).
    ListGetBranch {
        list: u8,
        idx: u8,
        flags: u8,
        target: u32,
    },
    /// Guarded loop superinstruction; index into [`FastPlan::loops`].
    Loop(u32),
    /// Guarded conditional-skip list scan; index into [`FastPlan::scans`].
    ListScan(u32),

    // --- Single pre-decoded fast instructions ---
    Nop,
    Pop,
    Dup,
    Load(u16),
    Store(u16),
    Take(u16),
    PushUnit,
    PushBool(bool),
    PushInt32(i32),
    PushConstStr(u32),
    /// Index into [`FastPlan::consts`] for 64-bit ints outside `i32` and canonical floats.
    PushPool(u32),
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

const _: () = assert!(core::mem::size_of::<FastOp>() == 8);

/// Pre-decoded execution plan attached to an instantiated [`Program`].
#[derive(Debug, Clone)]
pub struct FastPlan {
    pub(crate) funcs: Vec<FastFunc>,
    pub(crate) ops: Vec<FastOp>,
    pub(crate) consts: Vec<Value>,
    pub(crate) leaves: Vec<LeafPlan>,
    pub(crate) loops: Vec<LoopPlan>,
    pub(crate) scans: Vec<ScanPlan>,
}

impl FastPlan {
    /// Compile a [`FastPlan`] from `program` in a single linear pass.
    pub fn compile(program: &Program) -> Self {
        let mut leaves = Vec::new();
        let funcs: Vec<FastFunc> = program
            .funcs
            .iter()
            .map(|f| FastFunc::from_desc(program, f, &mut leaves))
            .collect();
        let mut ops = vec![FastOp::Slow; program.code.len()];
        let mut consts = Vec::new();
        let mut loops = Vec::new();
        let mut scans = Vec::new();
        for func in &funcs {
            if !func.is_valid() {
                continue;
            }
            let range = func.code_range();
            let Some(code) = program.code.get(range.clone()) else {
                continue;
            };
            let Some(dst) = ops.get_mut(range) else {
                continue;
            };
            decode_function(
                program,
                &funcs,
                func,
                code,
                dst,
                &mut consts,
                &mut loops,
                &mut scans,
            );
        }
        Self {
            funcs,
            ops,
            consts,
            leaves,
            loops,
            scans,
        }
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

fn local_u8(operand: u32, local_count: usize) -> Option<u8> {
    let idx = usize::try_from(operand).ok()?;
    if idx < local_count {
        u8::try_from(idx).ok()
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

fn decode_const_op(program: &Program, arg: u32, consts: &mut Vec<Value>) -> FastOp {
    let Some(v) = const_value(program, arg) else {
        return FastOp::Slow;
    };
    let mut push_pool = |val: Value| {
        u32::try_from(consts.len()).map_or(FastOp::Slow, |idx| {
            consts.push(val);
            FastOp::PushPool(idx)
        })
    };
    match v {
        Value::Int(n) => i32::try_from(n).map_or_else(|_| push_pool(v), FastOp::PushInt32),
        Value::ConstStr(id) => FastOp::PushConstStr(id),
        Value::Float(_) => push_pool(v),
        _ => FastOp::Slow,
    }
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)] // single-pass decoder
fn decode_function(
    program: &Program,
    funcs: &[FastFunc],
    func: &FastFunc,
    code: &[u32],
    out: &mut [FastOp],
    consts: &mut Vec<Value>,
    loops: &mut Vec<LoopPlan>,
    scans: &mut Vec<ScanPlan>,
) {
    let len = code.len();
    let local_count = usize::from(func.local_count);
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
            OP_UNIT => FastOp::PushUnit,
            OP_TRUE => FastOp::PushBool(true),
            OP_FALSE => FastOp::PushBool(false),
            OP_CONST => decode_const_op(program, arg0, consts),
            OP_JUMP => {
                if let Ok(target) = usize::try_from(arg0)
                    && target < len
                {
                    if target < pc {
                        try_fuse_back_edge(
                            program,
                            local_count,
                            code,
                            out,
                            target,
                            pc,
                            loops,
                            scans,
                        );
                    }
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
                    .is_some_and(FastFunc::is_valid)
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

// The low three bits are pack_cmp. Keep the 8-byte dispatch entry even
// for unsigned upper bounds such as 65535.
pub(crate) const NEGATIVE: u8 = 8;
pub(crate) const NEGATE: u8 = 16;
pub(crate) const SHORT_CIRCUIT: u8 = 32;

fn compare_const(code: &[u32], a: u8, imm: i64, op: u8, code_len: usize) -> Option<FastOp> {
    let mut tail = code.get(3..)?.iter().copied().map(split_word).peekable();
    let mut flags = 0;
    let magnitude = u16::try_from(imm.unsigned_abs()).ok()?;
    if imm < 0 {
        flags |= NEGATIVE;
    }
    if tail.next_if(|&(o, _)| o == OP_NOT).is_some() {
        flags |= NEGATE;
    }
    if tail.next_if(|&(o, _)| o == OP_DUP).is_some() {
        flags |= SHORT_CIRCUIT;
    }
    let (jump, target) = tail.next()?;
    if !matches!(jump, OP_JUMP_IF_TRUE | OP_JUMP_IF_FALSE)
        || usize::try_from(target).ok()? >= code_len
        || (flags & SHORT_CIRCUIT != 0 && tail.next()?.0 != OP_POP)
    {
        return None;
    }
    let cmp = if op == OP_LT_I {
        IntCmp::Lt
    } else {
        IntCmp::Le
    };
    Some(FastOp::JumpIfCmpLocalConst {
        a,
        flags: flags | pack_cmp(cmp, jump == OP_JUMP_IF_TRUE),
        target: u16::try_from(target).ok()?,
        magnitude,
    })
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
    if op1 == OP_LIST_LEN {
        return Some(FastOp::LoadUnary {
            a,
            kind: UnaryOp::ListLen,
        });
    }
    if op1 == OP_BUILTIN {
        let kind = match arg1 {
            BUILTIN_STRING_BYTE_LEN => Some(UnaryOp::StrByteLen),
            BUILTIN_STRING_IS_EMPTY => Some(UnaryOp::StrIsEmpty),
            BUILTIN_LIST_IS_EMPTY => Some(UnaryOp::ListIsEmpty),
            _ => None,
        };
        if let Some(kind) = kind {
            return Some(FastOp::LoadUnary { a, kind });
        }
    }
    let a8 = u8::try_from(a).ok()?;
    if op1 == OP_CONST
        && let Some(imm) = const_int(program, arg1)
        && let Some(&w2) = code.get(pc.wrapping_add(2))
    {
        let (op2, _) = split_word(w2);
        if matches!(op2, OP_LT_I | OP_LE_I)
            && let Some(branch) = compare_const(code.get(pc..)?, a8, imm, op2, code_len)
        {
            return Some(branch);
        }
        if matches!(op2, OP_ADD_I | OP_SUB_I) {
            let is_sub = op2 == OP_SUB_I;
            if let Ok(imm16) = i16::try_from(imm)
                && let Some(&w3) = code.get(pc.wrapping_add(3))
            {
                let (op3, arg3) = split_word(w3);
                if op3 == OP_STORE
                    && let Some(dst) = local_u8(arg3, local_count)
                {
                    if let Some(&w4) = code.get(pc.wrapping_add(4))
                        && let (OP_JUMP, jt) = split_word(w4)
                        && usize::try_from(jt).is_ok_and(|t| t < code_len)
                        && let Ok(next_pc) = u16::try_from(jt)
                    {
                        return Some(FastOp::AddConstStore {
                            a: a8,
                            dst,
                            flags: pack_add_store(is_sub, 4),
                            next_pc,
                            imm: imm16,
                        });
                    }
                    if let Ok(next_pc) = u16::try_from(pc.wrapping_add(4)) {
                        return Some(FastOp::AddConstStore {
                            a: a8,
                            dst,
                            flags: pack_add_store(is_sub, 3),
                            next_pc,
                            imm: imm16,
                        });
                    }
                }
                if op3 == OP_CALL
                    && let Ok(f_idx) = usize::try_from(arg3)
                    && let Ok(func_idx) = u16::try_from(arg3)
                    && let Some(callee) = funcs.get(f_idx)
                    && callee.is_valid()
                    && callee.argc == 1
                    && callee.local_count == 1
                {
                    return Some(FastOp::AddConstCall1 {
                        a: a8,
                        is_sub,
                        func_idx,
                        imm: imm16,
                    });
                }
            }
            if let Ok(imm32) = i32::try_from(imm) {
                return Some(FastOp::AddConstPush {
                    a: a8,
                    is_sub,
                    imm: imm32,
                });
            }
        }
    }
    if op1 == OP_LOAD
        && let Some(b) = local_u8(arg1, local_count)
        && let Some(&w2) = code.get(pc.wrapping_add(2))
    {
        let (op2, arg2) = split_word(w2);
        if matches!(op2, OP_LT_I | OP_LE_I | OP_EQ) {
            if let Some(&w3) = code.get(pc.wrapping_add(3)) {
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
                        a: a8,
                        b,
                        flags: pack_cmp(cmp, op3 == OP_JUMP_IF_TRUE),
                        target,
                    });
                }
                // `LOAD a; LOAD b; EQ; DUP; JUMP_IF_TRUE|FALSE target; POP` (short-circuit || / &&)
                if op2 == OP_EQ
                    && op3 == OP_DUP
                    && let Some([w4, w5]) = words::<2>(code, pc.wrapping_add(4))
                    && let (jop, sc_target) = split_word(w4)
                    && matches!(jop, OP_JUMP_IF_FALSE | OP_JUMP_IF_TRUE)
                    && usize::try_from(sc_target).is_ok_and(|t| t < code_len)
                    && split_word(w5).0 == OP_POP
                {
                    return Some(FastOp::EqLocalsShortCircuit {
                        a: a8,
                        b,
                        jump_if: jop == OP_JUMP_IF_TRUE,
                        target: sc_target,
                    });
                }
            }
            if op2 == OP_EQ {
                return Some(FastOp::EqLocals { a: a8, b });
            }
        }
        if op2 == OP_BUILTIN {
            let pred = match arg2 {
                BUILTIN_STRING_MATCHES_GLOB => Some(StrPred::MatchesGlob),
                BUILTIN_STRING_STARTS_WITH => Some(StrPred::StartsWith),
                BUILTIN_STRING_ENDS_WITH => Some(StrPred::EndsWith),
                _ => None,
            };
            if let Some(pred) = pred {
                if let Some(&w3) = code.get(pc.wrapping_add(3))
                    && let (jop, target) = split_word(w3)
                    && matches!(jop, OP_JUMP_IF_FALSE | OP_JUMP_IF_TRUE)
                    && usize::try_from(target).is_ok_and(|t| t < code_len)
                {
                    return Some(FastOp::StrPredLocals {
                        a: a8,
                        b,
                        flags: pack_str_pred(pred, true, jop == OP_JUMP_IF_TRUE),
                        target,
                    });
                }
                return Some(FastOp::StrPredLocals {
                    a: a8,
                    b,
                    flags: pack_str_pred(pred, false, false),
                    target: 0,
                });
            }
        }
        if matches!(op2, OP_ADD_I | OP_SUB_I | OP_MUL_I)
            && let Some(&w3) = code.get(pc.wrapping_add(3))
            && let (OP_STORE, arg3) = split_word(w3)
            && let Some(dst) = local_u8(arg3, local_count)
        {
            let op = match op2 {
                OP_ADD_I => IntBin::Add,
                OP_SUB_I => IntBin::Sub,
                _ => IntBin::Mul,
            };
            if let Some(&w4) = code.get(pc.wrapping_add(4))
                && let (OP_JUMP, jt) = split_word(w4)
                && usize::try_from(jt).is_ok_and(|t| t < code_len)
                && let Ok(next_pc) = u16::try_from(jt)
            {
                return Some(FastOp::BinopLocalsStore {
                    a: a8,
                    b,
                    dst,
                    flags: pack_bin_store(op, 4),
                    next_pc,
                });
            }
            if let Ok(next_pc) = u16::try_from(pc.wrapping_add(4)) {
                return Some(FastOp::BinopLocalsStore {
                    a: a8,
                    b,
                    dst,
                    flags: pack_bin_store(op, 3),
                    next_pc,
                });
            }
        }
        if op2 == OP_LIST_GET {
            if let Some(op) = fuse_list_get_branch(code, pc, a8, b, code_len) {
                return Some(op);
            }
            if let Some(&w3) = code.get(pc.wrapping_add(3))
                && let (OP_STORE, arg3) = split_word(w3)
                && let Some(dst) = local_u8(arg3, local_count)
            {
                return Some(FastOp::ListGetLocal {
                    list: a8,
                    idx: b,
                    dst,
                    store: true,
                });
            }
            return Some(FastOp::ListGetLocal {
                list: a8,
                idx: b,
                dst: 0,
                store: false,
            });
        }
    }
    None
}

fn fuse_take(code: &[u32], pc: usize, list: u16, local_count: usize) -> Option<FastOp> {
    let list8 = u8::try_from(list).ok()?;
    let (op1, arg1) = split_word(*code.get(pc.wrapping_add(1))?);
    let (op2, arg2) = split_word(*code.get(pc.wrapping_add(2))?);
    let (op3, arg3) = split_word(*code.get(pc.wrapping_add(3))?);
    // Pattern 1: TAKE list; LOAD idx; (TRUE|FALSE|LOAD val); LIST_SET; STORE list
    if op1 == OP_LOAD
        && op3 == OP_LIST_SET
        && let Some(&w4) = code.get(pc.wrapping_add(4))
        && let (OP_STORE, store_arg) = split_word(w4)
        && store_arg == u32::from(list8)
        && let Some(idx) = local_u8(arg1, local_count)
        && idx != list8
    {
        match op2 {
            OP_TRUE => {
                return Some(FastOp::ListSetLocalBool {
                    list: list8,
                    idx,
                    val: true,
                });
            }
            OP_FALSE => {
                return Some(FastOp::ListSetLocalBool {
                    list: list8,
                    idx,
                    val: false,
                });
            }
            OP_LOAD => {
                if let Some(val) = local_u8(arg2, local_count)
                    && val != list8
                {
                    return Some(FastOp::ListSetLocal {
                        list: list8,
                        idx,
                        val,
                    });
                }
            }
            _ => {}
        }
    }
    // Pattern 2: TAKE list; (TRUE|FALSE|LOAD val); LIST_PUSH; STORE list
    if op2 == OP_LIST_PUSH && op3 == OP_STORE && arg3 == u32::from(list8) {
        match op1 {
            OP_TRUE => {
                return Some(FastOp::ListPushLocalBool {
                    list: list8,
                    val: true,
                });
            }
            OP_FALSE => {
                return Some(FastOp::ListPushLocalBool {
                    list: list8,
                    val: false,
                });
            }
            OP_LOAD => {
                if let Some(val) = local_u8(arg1, local_count)
                    && val != list8
                {
                    return Some(FastOp::ListPushLocal { list: list8, val });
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
    list: u8,
    idx: u8,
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
        flags: pack_list_branch(jump_if != negate, extra),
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

/// Recognize a conditional-skip scan loop whose back edge at `jump_pc` jumps to `head`.
///
/// Shape A (`for` footer): `head` is a `ListGetBranch` whose taken target is `footer`, where
/// `footer` is `test(exit); step; JUMP head` (`jump_pc = footer + 8`).
/// Shape B (`while` header): `head` is `test(exit)` falling through to `branch_pc = head + 4`,
/// a `ListGetBranch` whose taken target is `step_pc = jump_pc - 4` (`step; JUMP head`).
fn parse_scan(
    program: &Program,
    code: &[u32],
    out: &[FastOp],
    head: usize,
    jump_pc: usize,
    locals: usize,
) -> Option<(usize, ScanPlan)> {
    // Shape A: `head` is `ListGetBranch -> footer`, `footer` is `test; step; JUMP head`.
    if let Some(&FastOp::ListGetBranch {
        list,
        idx,
        flags,
        target,
    }) = out.get(head)
    {
        let (skip_on, extra) = unpack_list_branch(flags);
        let footer = usize::try_from(target).ok()?;
        if footer > head
            && footer.checked_add(8) == Some(jump_pc)
            && let Some(test) = parse_test(program, code, footer, locals)
            && let Some((step, jp)) =
                parse_step(program, code, footer.checked_add(4)?, head, locals)
            && jp == jump_pc
            && list != idx
            && test.a == u16::from(idx)
            && step.a == u16::from(idx)
            && step.dst == u16::from(idx)
            && step.op == IntBin::Add
            && !matches!(test.b, IntSrc::Local(s) if s == u16::from(idx))
            && !matches!(step.b, IntSrc::Local(s) if s == u16::from(idx))
        {
            let branch_len = usize::from(extra).checked_add(1)?;
            let branch_fuel = u64::from(extra).saturating_add(1);
            let plan = ScanPlan {
                list: u16::from(list),
                idx: u16::from(idx),
                skip_on,
                test_before_step: true,
                branch_fuel,
                body_pc: u32::try_from(head.checked_add(branch_len)?).ok()?,
                branch_jump_pc: u32::try_from(head.checked_add(usize::from(extra))?).ok()?,
                test,
                step,
                test_jump_pc: u32::try_from(footer.checked_add(3)?).ok()?,
                back_jump_pc: u32::try_from(jump_pc).ok()?,
                skip_full_fuel: branch_fuel.saturating_add(test.fuel).saturating_add(5),
            };
            return Some((head, plan));
        }
    }

    // Shape B: `head` is `test`, `branch_pc = head + 4` is `ListGetBranch -> step_pc`,
    // `step_pc = jump_pc - 4` is `step; JUMP head`.
    let branch_pc = head.checked_add(4)?;
    if let Some(&FastOp::ListGetBranch {
        list,
        idx,
        flags,
        target,
    }) = out.get(branch_pc)
    {
        let (skip_on, extra) = unpack_list_branch(flags);
        let step_pc = usize::try_from(target).ok()?;
        if step_pc > branch_pc
            && step_pc.checked_add(4) == Some(jump_pc)
            && let Some(test) = parse_test(program, code, head, locals)
            && let Some((step, jp)) = parse_step(program, code, step_pc, head, locals)
            && jp == jump_pc
            && list != idx
            && test.a == u16::from(idx)
            && step.a == u16::from(idx)
            && step.dst == u16::from(idx)
            && step.op == IntBin::Add
            && !matches!(test.b, IntSrc::Local(s) if s == u16::from(idx))
            && !matches!(step.b, IntSrc::Local(s) if s == u16::from(idx))
        {
            let branch_len = usize::from(extra).checked_add(1)?;
            let branch_fuel = u64::from(extra).saturating_add(1);
            let plan = ScanPlan {
                list: u16::from(list),
                idx: u16::from(idx),
                skip_on,
                test_before_step: false,
                branch_fuel,
                body_pc: u32::try_from(branch_pc.checked_add(branch_len)?).ok()?,
                branch_jump_pc: u32::try_from(branch_pc.checked_add(usize::from(extra))?).ok()?,
                test,
                step,
                test_jump_pc: u32::try_from(head.checked_add(3)?).ok()?,
                back_jump_pc: u32::try_from(jump_pc).ok()?,
                skip_full_fuel: branch_fuel.saturating_add(test.fuel).saturating_add(5),
            };
            return Some((branch_pc, plan));
        }
    }

    None
}

/// Try to fuse a backward `JUMP head` at `jump_pc` into a `Loop` or `ListScan`.
#[allow(clippy::too_many_arguments)]
fn try_fuse_back_edge(
    program: &Program,
    local_count: usize,
    code: &[u32],
    out: &mut [FastOp],
    head: usize,
    jump_pc: usize,
    loops: &mut Vec<LoopPlan>,
    scans: &mut Vec<ScanPlan>,
) {
    if !matches!(out.get(head), Some(FastOp::Loop(_) | FastOp::ListScan(_)))
        && let Some(plan) = parse_loop(program, code, head, local_count)
        && usize::try_from(plan.back_jump_pc).ok() == Some(jump_pc)
        && let Ok(idx) = u32::try_from(loops.len())
        && let Some(slot) = out.get_mut(head)
    {
        *slot = FastOp::Loop(idx);
        loops.push(plan);
        return;
    }
    if let Some((scan_pc, scan)) = parse_scan(program, code, out, head, jump_pc, local_count)
        && !matches!(
            out.get(scan_pc),
            Some(FastOp::Loop(_) | FastOp::ListScan(_))
        )
        && let Ok(idx) = u32::try_from(scans.len())
        && let Some(slot) = out.get_mut(scan_pc)
    {
        *slot = FastOp::ListScan(idx);
        scans.push(scan);
    }
}
