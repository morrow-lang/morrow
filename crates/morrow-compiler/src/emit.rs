//! Canonical, unoptimized lowering of [`HirProgram`] into an MRBC [`Program`].
//!
//! Fuel and peak memory are observable, so every port must lower exactly like this.
//!
//! - Every expression pushes exactly one value; expression statements `Pop` it. A `Unit`
//!   mutating method used as a statement (`xs.push(v)`) pushes nothing.
//! - Emission tracks reachability: after `Ret`, `Trap`, or `Jump`, nothing is emitted until a
//!   label that some jump targets is bound. `Ret` always executes with exactly one value on
//!   the stack (`return` pops pending operands before evaluating its value).
//! - `break`/`continue` pop pending operands down to the loop's base height before jumping.
//! - Hidden temporaries live in slots after `HirFn::local_count` and are reused in LIFO
//!   order. Loop snapshots and owned `match` scrutinees are released (`Unit; Store`) when
//!   the construct finishes.
//! - Place mutation (`a.b[i] = v`, `xs.push(v)`) moves the root out with `Take`, walks the
//!   path with `FieldTake`/`ListTake`/`MapTake`, mutates, unwinds with
//!   `FieldSet`/`ListSet`/`MapInsert`, then `Store`s the root. Index operands of interior
//!   steps are duplicated into hidden temporaries for the unwind. If any operand reads or
//!   writes the root binding or contains `break`/`continue`, all operands are evaluated
//!   into hidden temporaries first (in source order) and then moved back with `Take`.
//! - Inline lambda combinators never allocate closures: list combinators run a snapshot loop
//!   (hidden snapshot and index slots) that stores each element into the lambda's parameter
//!   slot and evaluates the body in place; `Option`/`Result` combinators branch on
//!   `IsVariant` and leave a non-matching wrapper on the stack unchanged.
//! - `let ... else` and `if let` arrive as two-arm `match`es. A guarded arm evaluates its
//!   guard after binding; on failure it resets the arm's bindings to `Unit` and falls through.
//! - `for i in a..=b` tests `a <= b` once, then exits after the iteration where `i == b`,
//!   so it never increments past `b` (no overflow at `i64::MAX`).
//! - Contracts: a function's prologue checks (refinements of an export's refined parameters,
//!   then `requires` clauses) run first, each as `cond; JumpIfTrue ok; Trap AssertionFailed`
//!   at the clause's span. With `ensures` clauses, every normal return (the body's value, an
//!   explicit `return`, and a `?` early return) stores its value once into the result slot
//!   and jumps to one shared epilogue that runs the clauses and then `Take`s and returns the
//!   value. Functions without contracts lower exactly as before.
//! - Dead functions are pruned: only functions reachable through calls from exports and
//!   from included tests (and their mocks) are emitted, in their original relative order,
//!   with `Call` operands and test descriptors remapped. Importing a large module therefore
//!   only ships the functions a program actually calls.

use crate::sources::Sources;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use morrow_bytecode::{
    BranchKind, BranchSite, BuiltinId, ConstValue, ConstructionSite, DebugEntry, DebugSidecar,
    FieldDefaultInfo, FuncDesc, LocalSymbol, Op, Program, PublicConst, PublicConstValue, TestDesc,
    encode, encode_inst, pack_variant,
};
use morrow_core::sha256::sha256_hex;
use morrow_core::{
    LineCol, OPTION_TYPE_ID, RESULT_TYPE_ID, SourceId, SourceSet, Span, TrapKind, TypeId, TypeRef,
    canonicalize_float,
};
use morrow_syntax::{AssignOp, BinOp, UnaryOp};

use crate::hir::{
    HirBlock, HirClause, HirConstValue, HirExpr, HirExprKind, HirFn, HirLValue, HirLValueStep,
    HirListHofKind, HirMatchArm, HirMutOp, HirOptionHofKind, HirPattern, HirPatternKind,
    HirProgram, HirResultHofKind, HirStmt, HirStmtKind, visit_block, visit_expr,
};

/// New index of every function reachable from exports and tests (`None` when pruned).
fn reachable_funcs(hir: &HirProgram) -> Vec<Option<u32>> {
    let mut keep = alloc::vec![false; hir.funcs.len()];
    let mut work: Vec<u32> = Vec::with_capacity(hir.funcs.len());
    for (idx, func) in hir.funcs.iter().enumerate() {
        if func.is_export
            && let Ok(idx) = u32::try_from(idx)
        {
            work.push(idx);
        }
    }
    for test in &hir.tests {
        work.push(test.func_idx);
        work.extend(test.mocks.iter().map(|(_, mock)| *mock));
    }
    while let Some(idx) = work.pop() {
        let Some(slot) = usize::try_from(idx).ok().and_then(|i| keep.get_mut(i)) else {
            continue;
        };
        if *slot {
            continue;
        }
        *slot = true;
        if let Some(func) = usize::try_from(idx).ok().and_then(|i| hir.funcs.get(i)) {
            let mut push_call = |e: &HirExpr| {
                if let HirExprKind::CallFn { func_idx, .. } = &e.kind
                    && usize::try_from(*func_idx)
                        .ok()
                        .and_then(|i| keep.get(i).copied())
                        == Some(false)
                {
                    work.push(*func_idx);
                }
            };
            if let Some(contracts) = &func.contracts {
                for clause in contracts.prologue.iter().chain(&contracts.ensures) {
                    visit_expr(&clause.cond, &mut push_call);
                }
            }
            visit_block(&func.body, &mut push_call);
        }
    }
    let mut next: u32 = 0;
    keep.into_iter()
        .map(|kept| {
            kept.then(|| {
                let idx = next;
                next = next.saturating_add(1);
                idx
            })
        })
        .collect()
}

/// Named-local tables of the functions [`emit`] keeps, indexed by emitted function index.
///
/// Locals whose slot does not fit in `u16` are left out (frames hold at most
/// `MAX_FRAME_SLOTS` slots, far below that).
pub fn local_tables(hir: &HirProgram) -> Vec<Vec<LocalSymbol>> {
    let remap = reachable_funcs(hir);
    let mut tables: Vec<Vec<LocalSymbol>> = Vec::new();
    for (func, mapped) in hir.funcs.iter().zip(&remap) {
        if mapped.is_none() {
            continue;
        }
        let mut locals: Vec<LocalSymbol> = func
            .locals
            .iter()
            .filter_map(|l| {
                Some(LocalSymbol {
                    slot: u16::try_from(l.slot).ok()?,
                    name: l.name.clone(),
                    scope_start: l.scope_start,
                    scope_end: l.scope_end,
                })
            })
            .collect();
        locals.sort_by_key(|l| l.slot);
        tables.push(locals);
    }
    tables
}

/// Emit a canonical, unoptimized `Program` from a checked `HirProgram`.
pub fn emit(hir: &HirProgram, sources: &SourceSet) -> Program {
    emit_borrowed(hir, &Sources::new(sources), None)
}

/// Emit exactly the `Program` [`emit`] produces, plus a [`DebugSidecar`] describing it.
///
/// The sidecar names locals and lists record construction sites (with omitted defaulted
/// fields), declared field defaults, and conditional branch sites, all indexed by emitted
/// function index and function-relative `pc`. Provenance is collected beside the code and never changes an emitted instruction, so
/// `encode(&program)` is byte-for-byte the plain emission.
pub fn emit_with_sidecar(hir: &HirProgram, sources: &SourceSet) -> (Program, DebugSidecar) {
    let mut prov = Provenance::default();
    let program = emit_borrowed(hir, &Sources::new(sources), Some(&mut prov));
    let defaults = hir
        .field_defaults
        .iter()
        .map(|d| FieldDefaultInfo {
            type_id: d.type_id,
            field_idx: d.field_idx,
            source_idx: source_idx(d.span),
            span: (d.span.start, d.span.end),
            default_value: d.value.clone(),
        })
        .collect();
    let sidecar = DebugSidecar {
        program_sha256: sha256_hex(&encode(&program)),
        funcs: local_tables(hir),
        constructions: prov.constructions,
        defaults,
        branches: prov.branches,
    };
    (program, sidecar)
}

/// Index of `span`'s file in `Program::debug_sources` (`u16::MAX` if it does not fit).
fn source_idx(span: Span) -> u16 {
    u16::try_from(span.source.0).unwrap_or(u16::MAX)
}

/// Construction and branch sites collected while emitting (see [`emit_with_sidecar`]).
#[derive(Debug, Default)]
pub(crate) struct Provenance {
    constructions: Vec<ConstructionSite>,
    branches: Vec<BranchSite>,
}

impl Provenance {
    /// Add the sites of one emitted function, now that its final index is known.
    fn add(&mut self, func_idx: u32, constructions: Vec<FnConstruction>, branches: Vec<FnBranch>) {
        self.constructions
            .extend(constructions.into_iter().map(|c| ConstructionSite {
                func_idx,
                pc: c.pc,
                type_id: c.type_id,
                defaulted_fields: c.defaulted,
                source_idx: source_idx(c.span),
                span: (c.span.start, c.span.end),
            }));
        self.branches
            .extend(branches.into_iter().map(|b| BranchSite {
                func_idx,
                pc: b.pc,
                kind: b.kind,
                source_idx: source_idx(b.span),
                span: (b.span.start, b.span.end),
            }));
    }
}

/// Byte offsets of line starts and UTF-8 continuation bytes. Count the latter
/// to recover character columns without rescanning long non-ASCII lines.
#[derive(Clone, Default)]
struct Offsets {
    starts: Vec<u32>,
    continuations: Vec<u32>,
}

impl Offsets {
    fn index(text: &str) -> Self {
        let mut offsets = Self::default();
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                offsets.starts.push(len_u32(i.saturating_add(1)));
            } else if b & 0xc0 == 0x80 {
                offsets.continuations.push(len_u32(i));
            }
        }
        offsets
    }

    fn location(&self, offset: u32) -> LineCol {
        let n = self.starts.partition_point(|&start| start <= offset);
        let start = n
            .checked_sub(1)
            .and_then(|i| self.starts.get(i))
            .copied()
            .unwrap_or(0);
        let before = |end| self.continuations.partition_point(|&i| i < end);
        let extra = len_u32(before(offset).saturating_sub(before(start)));
        LineCol {
            line: len_u32(n).saturating_add(1),
            col: offset
                .saturating_sub(start)
                .saturating_sub(extra)
                .saturating_add(1),
        }
    }
}

struct SourceLineIndex {
    files: Vec<Option<Offsets>>,
}

impl SourceLineIndex {
    fn new(file_count: usize) -> Self {
        Self {
            files: alloc::vec![None; file_count],
        }
    }

    fn line_col(&mut self, sources: &Sources<'_>, source: SourceId, byte_offset: u32) -> LineCol {
        let Some(file) = sources.get_by_id(source) else {
            return LineCol::default();
        };
        let Some(slot) = usize::try_from(source.0)
            .ok()
            .and_then(|i| self.files.get_mut(i))
        else {
            return morrow_core::compute_line_col(file.text, byte_offset);
        };
        slot.get_or_insert_with(|| Offsets::index(file.text))
            .location(byte_offset.min(len_u32(file.text.len())))
    }
}

#[test]
fn indexed_locations_match_scanning_at_every_byte() {
    for s in ["", "\r\n\n", "ascii\n", "é\nλ 👩‍💻\r\n\nñ"] {
        let offsets = Offsets::index(s);
        for pos in 0..=len_u32(s.len()) {
            assert_eq!(offsets.location(pos), morrow_core::compute_line_col(s, pos));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_fn_body(
    func: &HirFn,
    func_idx: u32,
    emitter: &mut FnEmitter<'_>,
    prov: Option<&mut Provenance>,
    bad_bytecode: u32,
    sources: &Sources<'_>,
    line_index: &mut SourceLineIndex,
    code: &mut Vec<u32>,
    debug_entries: &mut Vec<DebugEntry>,
) -> (u32, u32, u32, u32) {
    // Compiler helpers have no source file in the user's SourceSet. Keep
    // the caller's method span, without claiming guest lines or branches.
    emitter.reset(
        func.local_count,
        prov.is_some() && func.span.source != crate::casing::SOURCE,
    );
    emitter.emit_fn(func);
    emitter.finalize();
    if let Some(prov) = prov {
        let constructions = core::mem::take(&mut emitter.constructions);
        let branches = core::mem::take(&mut emitter.branches);
        prov.add(func_idx, constructions, branches);
    }
    let code_start = len_u32(code.len());
    let code_len = len_u32(emitter.code.len());
    code.reserve(emitter.code.len());
    for &(op, operand) in &emitter.code {
        code.push(encode_inst(op, operand).unwrap_or(bad_bytecode));
    }
    debug_entries.reserve(emitter.debug.len());
    for &(pc, span) in &emitter.debug {
        let pos = line_index.line_col(sources, span.source, span.start);
        debug_entries.push(DebugEntry {
            func_idx,
            pc,
            source_id: span.source.0,
            byte_start: span.start,
            byte_end: span.end,
            line: pos.line,
            col: pos.col,
        });
    }
    (emitter.max_locals, emitter.max_stack, code_start, code_len)
}

pub(crate) fn emit_borrowed(
    hir: &HirProgram,
    sources: &Sources<'_>,
    mut prov: Option<&mut Provenance>,
) -> Program {
    let mut pool = Pool::default();
    let mut code: Vec<u32> = Vec::with_capacity(hir.funcs.len().saturating_mul(16));
    let mut funcs: Vec<FuncDesc> = Vec::with_capacity(hir.funcs.len());
    let mut debug_entries: Vec<DebugEntry> = Vec::with_capacity(hir.funcs.len().saturating_mul(4));
    let mut line_index = SourceLineIndex::new(sources.files.len());
    let bad_bytecode = encode_inst(Op::Trap, TrapKind::BadBytecode.code()).unwrap_or(0);
    let remap = reachable_funcs(hir);
    let new_idx = |old: u32| {
        usize::try_from(old)
            .ok()
            .and_then(|i| remap.get(i).copied().flatten())
            .unwrap_or(u32::MAX)
    };

    {
        let mut emitter = FnEmitter::new(&mut pool, 0, &remap);
        for (func, mapped) in hir.funcs.iter().zip(&remap) {
            let Some(func_idx) = *mapped else {
                continue;
            };
            let (local_count, max_stack, code_start, code_len) = emit_fn_body(
                func,
                func_idx,
                &mut emitter,
                prov.as_deref_mut(),
                bad_bytecode,
                sources,
                &mut line_index,
                &mut code,
                &mut debug_entries,
            );
            funcs.push(FuncDesc {
                name: func.name.clone(),
                is_export: func.is_export,
                sig: func.sig.clone(),
                local_count,
                max_stack,
                code_start,
                code_len,
            });
        }
    }

    // Public constants intern their strings after all code, so v2-compatible programs keep
    // their exact string pool.
    let pub_consts = hir
        .pub_consts
        .iter()
        .map(|c| PublicConst {
            name: c.name.clone(),
            value: match &c.value {
                HirConstValue::Unit => PublicConstValue::Unit,
                HirConstValue::Bool(b) => PublicConstValue::Bool(*b),
                HirConstValue::Int(n) => PublicConstValue::Int(*n),
                HirConstValue::Float(f) => {
                    PublicConstValue::Float(canonicalize_float(*f).unwrap_or(*f))
                }
                HirConstValue::String(text) => PublicConstValue::String(pool.string(text)),
                HirConstValue::StringList(items) => PublicConstValue::StringList(
                    items.iter().map(|item| pool.string(item)).collect(),
                ),
            },
        })
        .collect();

    Program {
        strings: pool.strings,
        consts: pool.consts,
        types: hir.types.clone(),
        externs: hir.externs.clone(),
        funcs,
        code,
        debug_sources: sources.files.iter().map(|f| String::from(f.name)).collect(),
        debug_entries,
        type_refs: pool.type_refs,
        tests: hir
            .tests
            .iter()
            .map(|test| TestDesc {
                name: test.name.clone(),
                func_idx: new_idx(test.func_idx),
                mocks: test
                    .mocks
                    .iter()
                    .map(|(ext, mock)| (*ext, new_idx(*mock)))
                    .collect(),
            })
            .collect(),
        pub_consts,
    }
}

fn len_u32(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// Deduplicated string and constant pools, filled in first-use order.
#[derive(Debug, Default)]
struct Pool {
    strings: Vec<String>,
    string_idx: BTreeMap<String, u32>,
    consts: Vec<ConstValue>,
    ints: BTreeMap<i64, u32>,
    floats: BTreeMap<u64, u32>,
    strs: BTreeMap<u32, u32>,
    /// JSON codec target types, in first-use order.
    type_refs: Vec<TypeRef>,
}

impl Pool {
    fn string(&mut self, value: &str) -> u32 {
        if let Some(idx) = self.string_idx.get(value) {
            return *idx;
        }
        let idx = len_u32(self.strings.len());
        self.strings.push(String::from(value));
        self.string_idx.insert(String::from(value), idx);
        idx
    }

    fn push_const(&mut self, value: ConstValue) -> u32 {
        let idx = len_u32(self.consts.len());
        self.consts.push(value);
        idx
    }

    fn int(&mut self, value: i64) -> u32 {
        if let Some(idx) = self.ints.get(&value) {
            return *idx;
        }
        let idx = self.push_const(ConstValue::Int(value));
        self.ints.insert(value, idx);
        idx
    }

    fn float(&mut self, value: f64) -> u32 {
        let canonical = morrow_core::canonicalize_float(value).unwrap_or(0.0);
        let bits = canonical.to_bits();
        if let Some(idx) = self.floats.get(&bits) {
            return *idx;
        }
        let idx = self.push_const(ConstValue::Float(canonical));
        self.floats.insert(bits, idx);
        idx
    }

    fn type_ref(&mut self, ty: &TypeRef) -> u32 {
        if let Some(idx) = self.type_refs.iter().position(|t| t == ty) {
            return len_u32(idx);
        }
        self.type_refs.push(ty.clone());
        len_u32(self.type_refs.len().saturating_sub(1))
    }

    fn str_const(&mut self, value: &str) -> u32 {
        let str_idx = self.string(value);
        if let Some(idx) = self.strs.get(&str_idx) {
            return *idx;
        }
        let idx = self.push_const(ConstValue::String(str_idx));
        self.strs.insert(str_idx, idx);
        idx
    }
}

/// Fixed `(pops, pushes)` stack effect of an opcode (variable-arity opcodes use explicit counts).
const fn effect(op: Op) -> (u32, u32) {
    match op {
        Op::Nop | Op::Jump | Op::Trap => (0, 0),
        // Variable-arity opcodes (`Concat`, `Make*`, calls) pass explicit counts through
        // `FnEmitter::raw`; this default only covers the fixed pushers.
        Op::Unit
        | Op::True
        | Op::False
        | Op::Const
        | Op::Load
        | Op::Take
        | Op::Concat
        | Op::MakeRecord
        | Op::MakeVariant
        | Op::MakeList
        | Op::MakeMap
        | Op::Call
        | Op::CallHost
        | Op::Builtin => (0, 1),
        Op::Pop | Op::Store | Op::Ret | Op::JumpIfFalse | Op::JumpIfTrue => (1, 0),
        Op::AssertEq => (2, 0),
        Op::Dup | Op::FieldTake | Op::IsVariant | Op::VariantGet | Op::ListPop => (1, 2),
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
        | Op::FieldSet
        | Op::ListGet
        | Op::ListPush
        | Op::MapGet => (2, 1),
        Op::NegI
        | Op::NegF
        | Op::Not
        | Op::ToDisplay
        | Op::FieldGet
        | Op::ListLen
        | Op::MapLen
        | Op::JsonDecode
        | Op::JsonEncode => (1, 1),
        Op::ListSet | Op::MapInsert => (3, 1),
        Op::ListTake | Op::MapTake | Op::MapRemove | Op::MapEntryAt => (2, 2),
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Label {
    pc: Option<u32>,
    height: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
struct LoopCtx {
    brk: usize,
    cont: usize,
    base: u32,
}

/// Where a pattern test reads its value from.
#[derive(Debug, Clone, Copy)]
enum Src {
    /// Shared scrutinee slot, read with `Load` (tested by several arms).
    Shared(u32),
    /// Single-use hidden temporary, moved out with `Take`.
    Once(u32),
}

/// Final operation applied to a place.
#[derive(Debug, Clone, Copy)]
enum FinalOp<'h> {
    Assign(AssignOp, &'h HirExpr),
    Mut(&'h HirMutOp),
}

/// Labels and hidden index slot of a snapshot loop opened by `FnEmitter::loop_head`.
#[derive(Debug, Clone, Copy)]
struct SnapLoop {
    idx: u32,
    head: usize,
    next: usize,
    end: usize,
}

/// Every slot bound by `pattern`, in binding order.
fn pattern_bindings(pattern: &HirPattern, out: &mut Vec<u32>) {
    match &pattern.kind {
        HirPatternKind::Binding(slot) => out.push(*slot),
        HirPatternKind::Variant { args, .. } => {
            for arg in args {
                pattern_bindings(arg, out);
            }
        }
        HirPatternKind::Record { fields, .. } => {
            for (_, field) in fields {
                pattern_bindings(field, out);
            }
        }
        HirPatternKind::Or(alts) => {
            for alt in alts {
                pattern_bindings(alt, out);
            }
        }
        HirPatternKind::Wildcard
        | HirPatternKind::Bool(_)
        | HirPatternKind::Int(_)
        | HirPatternKind::IntRange { .. }
        | HirPatternKind::String(_) => {}
    }
}

/// A `MakeRecord` at function-relative `pc` (provenance only).
struct FnConstruction {
    pc: u32,
    type_id: TypeId,
    defaulted: Vec<u32>,
    span: Span,
}

/// A conditional jump at function-relative `pc` (provenance only).
struct FnBranch {
    pc: u32,
    kind: BranchKind,
    span: Span,
}

struct FnEmitter<'p> {
    pool: &'p mut Pool,
    /// Old function index -> emitted function index (`None` when pruned).
    remap: &'p [Option<u32>],
    code: Vec<(Op, u32)>,
    labels: Vec<Label>,
    fixups: Vec<(usize, usize)>,
    height: u32,
    max_stack: u32,
    reachable: bool,
    next_temp: u32,
    max_locals: u32,
    loops: Vec<LoopCtx>,
    span: Span,
    debug: Vec<(u32, Span)>,
    /// Whether to collect construction and branch provenance (never affects the code).
    provenance: bool,
    /// Kind and source span tagged onto conditional jumps emitted while set; untagged
    /// conditional jumps are compiler-internal ([`BranchKind::Synthetic`]).
    branch_tag: Option<(BranchKind, Span)>,
    constructions: Vec<FnConstruction>,
    branches: Vec<FnBranch>,
    /// `ensures` epilogue label and result slot of the function being emitted, if any.
    epilogue: Option<(usize, u32)>,
}

impl<'p> FnEmitter<'p> {
    fn new(pool: &'p mut Pool, local_count: u32, remap: &'p [Option<u32>]) -> Self {
        Self {
            pool,
            remap,
            code: Vec::new(),
            labels: Vec::new(),
            fixups: Vec::new(),
            height: 0,
            max_stack: 0,
            reachable: true,
            next_temp: local_count,
            max_locals: local_count,
            loops: Vec::new(),
            span: Span::default(),
            debug: Vec::new(),
            provenance: false,
            branch_tag: None,
            constructions: Vec::new(),
            branches: Vec::new(),
            epilogue: None,
        }
    }

    fn reset(&mut self, local_count: u32, provenance: bool) {
        self.code.clear();
        self.labels.clear();
        self.fixups.clear();
        self.height = 0;
        self.max_stack = 0;
        self.reachable = true;
        self.next_temp = local_count;
        self.max_locals = local_count;
        self.loops.clear();
        self.span = Span::default();
        self.debug.clear();
        self.provenance = provenance;
        self.branch_tag = None;
        self.constructions.clear();
        self.branches.clear();
        self.epilogue = None;
    }

    fn finalize(&mut self) {
        for &(code_idx, label) in &self.fixups {
            let target = self.labels.get(label).and_then(|l| l.pc).unwrap_or(0);
            if let Some(inst) = self.code.get_mut(code_idx) {
                inst.1 = target;
            }
        }
        // Thread trivial jumps only when the skipped instruction remains reachable via
        // fallthrough so the bytecode validator never sees dead jump stubs.
        let has_fallthrough = |code: &[(Op, u32)], t_idx: usize| -> bool {
            t_idx
                .checked_sub(1)
                .and_then(|prev| code.get(prev))
                .is_some_and(|(prev_op, _)| !matches!(prev_op, Op::Jump | Op::Ret | Op::Trap))
        };
        let code_len = self.code.len();
        for idx in 0..code_len {
            let Some(&(op, target)) = self.code.get(idx) else {
                continue;
            };
            if !matches!(op, Op::Jump | Op::JumpIfFalse | Op::JumpIfTrue) {
                continue;
            }
            let mut cur = target;
            for _ in 0..4 {
                let Ok(t_idx) = usize::try_from(cur) else {
                    break;
                };
                match self.code.get(t_idx) {
                    Some(&(Op::Jump, next))
                        if next != cur && has_fallthrough(&self.code, t_idx) =>
                    {
                        cur = next;
                    }
                    _ => break,
                }
            }
            if op == Op::Jump
                && let Ok(t_idx) = usize::try_from(cur)
                && self.code.get(t_idx) == Some(&(Op::Ret, 0))
                && has_fallthrough(&self.code, t_idx)
            {
                if let Some(inst) = self.code.get_mut(idx) {
                    *inst = (Op::Ret, 0);
                }
            } else if cur != target
                && let Some(inst) = self.code.get_mut(idx)
            {
                inst.1 = cur;
            }
        }
    }

    // ----- primitives ---------------------------------------------------------------------

    fn pc(&self) -> u32 {
        len_u32(self.code.len())
    }

    const fn at(&mut self, span: Span) {
        self.span = span;
    }

    fn raw(&mut self, op: Op, operand: u32, pops: u32, pushes: u32) {
        if !self.reachable {
            return;
        }
        if self.span.source != crate::casing::SOURCE
            && self.debug.last().map(|(_, s)| *s) != Some(self.span)
        {
            let pc = self.pc();
            self.debug.push((pc, self.span));
        }
        self.code.push((op, operand));
        self.height = self.height.saturating_sub(pops).saturating_add(pushes);
        self.max_stack = self.max_stack.max(self.height);
        if matches!(op, Op::Ret | Op::Trap | Op::Jump) {
            self.reachable = false;
        }
    }

    fn op(&mut self, op: Op) {
        self.op1(op, 0);
    }

    fn op1(&mut self, op: Op, operand: u32) {
        let (pops, pushes) = effect(op);
        self.raw(op, operand, pops, pushes);
    }

    fn new_label(&mut self) -> usize {
        self.labels.push(Label::default());
        self.labels.len().saturating_sub(1)
    }

    fn bind(&mut self, label: usize) {
        let pc = self.pc();
        let reachable = self.reachable;
        let height = self.height;
        let Some(entry) = self.labels.get_mut(label) else {
            return;
        };
        entry.pc = Some(pc);
        match entry.height {
            Some(h) if !reachable => {
                self.height = h;
                self.reachable = true;
            }
            None if reachable => entry.height = Some(height),
            _ => {}
        }
    }

    fn jump(&mut self, op: Op, label: usize) {
        if !self.reachable {
            return;
        }
        if self.provenance && matches!(op, Op::JumpIfFalse | Op::JumpIfTrue) {
            let (kind, span) = self
                .branch_tag
                .unwrap_or((BranchKind::Synthetic, self.span));
            let pc = self.pc();
            self.branches.push(FnBranch { pc, kind, span });
        }
        let (pops, pushes) = effect(op);
        self.raw(op, 0, pops, pushes);
        self.fixups.push((self.code.len().saturating_sub(1), label));
        let height = self.height;
        if let Some(entry) = self.labels.get_mut(label) {
            entry.height.get_or_insert(height);
        }
    }

    /// A conditional jump that implements source construct `kind` at `span`.
    fn branch(&mut self, op: Op, label: usize, kind: BranchKind, span: Span) {
        let saved = self.branch_tag.replace((kind, span));
        self.jump(op, label);
        self.branch_tag = saved;
    }

    fn pop_to(&mut self, base: u32) {
        while self.reachable && self.height > base {
            self.op(Op::Pop);
        }
    }

    const fn mark(&self) -> u32 {
        self.next_temp
    }

    const fn release(&mut self, mark: u32) {
        self.next_temp = mark;
    }

    fn temp(&mut self) -> u32 {
        let slot = self.next_temp;
        self.next_temp = self.next_temp.saturating_add(1);
        self.max_locals = self.max_locals.max(self.next_temp);
        slot
    }

    fn push_int(&mut self, value: i64) {
        if self.reachable {
            let idx = self.pool.int(value);
            self.op1(Op::Const, idx);
        }
    }

    fn push_float(&mut self, value: f64) {
        if self.reachable {
            let idx = self.pool.float(value);
            self.op1(Op::Const, idx);
        }
    }

    fn push_str(&mut self, value: &str) {
        if self.reachable {
            let idx = self.pool.str_const(value);
            self.op1(Op::Const, idx);
        }
    }

    // ----- functions, blocks, statements --------------------------------------------------

    fn emit_fn(&mut self, func: &HirFn) {
        let contracts = func.contracts.as_deref();
        if let Some(contracts) = contracts {
            for clause in &contracts.prologue {
                self.emit_check(clause);
            }
        }
        let ensures = contracts.filter(|c| !c.ensures.is_empty());
        if let Some(contracts) = ensures {
            let label = self.new_label();
            self.epilogue = Some((label, contracts.result_slot));
        }
        self.at(func.body.span);
        self.emit_block(&func.body);
        self.at(func.body.span);
        match (ensures, self.epilogue.take()) {
            (Some(contracts), Some((label, slot))) => {
                self.op1(Op::Store, slot);
                self.bind(label);
                for clause in &contracts.ensures {
                    self.emit_check(clause);
                }
                self.at(func.body.span);
                self.op1(Op::Take, slot);
                self.op(Op::Ret);
            }
            _ => self.op(Op::Ret),
        }
    }

    /// `cond; JumpIfTrue ok; Trap AssertionFailed; ok:` at the clause's span.
    fn emit_check(&mut self, clause: &HirClause) {
        self.at(clause.span);
        self.emit_expr(&clause.cond);
        self.at(clause.span);
        let ok = self.new_label();
        self.jump(Op::JumpIfTrue, ok);
        self.op1(Op::Trap, TrapKind::AssertionFailed.code());
        self.bind(ok);
    }

    /// Return the value on top of an otherwise empty stack: directly, or through the
    /// `ensures` epilogue.
    fn emit_return(&mut self) {
        if let Some((label, slot)) = self.epilogue {
            self.op1(Op::Store, slot);
            self.jump(Op::Jump, label);
        } else {
            self.op(Op::Ret);
        }
    }

    fn emit_block_discard(&mut self, block: &HirBlock) {
        for stmt in &block.stmts {
            if !self.reachable {
                return;
            }
            self.emit_stmt(stmt);
        }
        if let Some(tail) = &block.tail
            && self.reachable
        {
            self.emit_expr_discard(tail);
        }
    }

    fn emit_expr_discard(&mut self, expr: &HirExpr) {
        self.at(expr.span);
        match &expr.kind {
            HirExprKind::Unit => {}
            HirExprKind::Block(block) => self.emit_block_discard(block),
            HirExprKind::If {
                cond,
                then_block,
                else_expr,
            } => {
                self.emit_expr(cond);
                self.at(expr.span);
                let after = self.new_label();
                if let Some(else_expr) = else_expr {
                    let else_label = self.new_label();
                    self.branch(Op::JumpIfFalse, else_label, BranchKind::If, cond.span);
                    self.emit_block_discard(then_block);
                    self.at(expr.span);
                    self.jump(Op::Jump, after);
                    self.bind(else_label);
                    self.emit_expr_discard(else_expr);
                } else {
                    self.branch(Op::JumpIfFalse, after, BranchKind::If, cond.span);
                    self.emit_block_discard(then_block);
                }
                self.bind(after);
            }
            HirExprKind::MutMethod { target, op } if expr.ty == TypeRef::Unit => {
                self.emit_place(target, FinalOp::Mut(op), false);
            }
            _ => {
                self.emit_expr(expr);
                self.at(expr.span);
                self.op(Op::Pop);
            }
        }
    }

    fn emit_block(&mut self, block: &HirBlock) {
        for stmt in &block.stmts {
            if !self.reachable {
                return;
            }
            self.emit_stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.emit_expr(tail);
        } else {
            self.at(block.span);
            self.op(Op::Unit);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn emit_stmt(&mut self, stmt: &HirStmt) {
        self.at(stmt.span);
        match &stmt.kind {
            HirStmtKind::Let { slot, value } => {
                self.emit_expr(value);
                self.at(stmt.span);
                match slot {
                    Some(slot) => self.op1(Op::Store, *slot),
                    None => self.op(Op::Pop),
                }
            }
            HirStmtKind::Assign { target, op, value } => {
                self.emit_place(target, FinalOp::Assign(*op, value), false);
            }
            HirStmtKind::ForList {
                item_slot,
                list,
                body,
            } => self.emit_for_collection(list, *item_slot, None, None, body, stmt.span),
            HirStmtKind::ForListIndexed {
                index_slot,
                item_slot,
                list,
                body,
            } => {
                self.emit_for_collection(
                    list,
                    *item_slot,
                    None,
                    Some(*index_slot),
                    body,
                    stmt.span,
                );
            }
            HirStmtKind::ForMap {
                key_slot,
                val_slot,
                map,
                body,
            } => self.emit_for_collection(map, *key_slot, Some(*val_slot), None, body, stmt.span),
            HirStmtKind::ForRange {
                var_slot,
                start,
                end,
                body,
            } => self.emit_for_range(*var_slot, start, end, body, stmt.span),
            HirStmtKind::ForRangeInclusive {
                var_slot,
                start,
                end,
                body,
            } => self.emit_for_range_inclusive(*var_slot, start, end, body, stmt.span),
            HirStmtKind::Assert { cond } => {
                self.emit_expr(cond);
                self.at(stmt.span);
                let ok = self.new_label();
                self.jump(Op::JumpIfTrue, ok);
                self.op1(Op::Trap, TrapKind::AssertionFailed.code());
                self.bind(ok);
            }
            HirStmtKind::AssertEq { left, right } => {
                self.emit_expr(left);
                self.emit_expr(right);
                self.at(stmt.span);
                self.op(Op::AssertEq);
            }
            HirStmtKind::Fail { message } => {
                self.emit_expr(message);
                self.at(stmt.span);
                self.op(Op::Pop);
                self.op1(Op::Trap, TrapKind::AssertionFailed.code());
            }
            HirStmtKind::While { cond, body } => {
                let base = self.height;
                let head = self.new_label();
                let end = self.new_label();
                self.bind(head);
                self.emit_expr(cond);
                self.at(stmt.span);
                self.branch(Op::JumpIfFalse, end, BranchKind::While, cond.span);
                self.emit_loop_body(body, end, head, base);
                self.at(stmt.span);
                self.jump(Op::Jump, head);
                self.bind(end);
            }
            HirStmtKind::Break | HirStmtKind::Continue => {
                let Some(ctx) = self.loops.last().copied() else {
                    self.op1(Op::Trap, TrapKind::BadBytecode.code());
                    return;
                };
                self.pop_to(ctx.base);
                let target = if matches!(stmt.kind, HirStmtKind::Break) {
                    ctx.brk
                } else {
                    ctx.cont
                };
                self.jump(Op::Jump, target);
            }
            HirStmtKind::Return(value) => {
                self.pop_to(0);
                match value {
                    Some(value) => self.emit_expr(value),
                    None => self.op(Op::Unit),
                }
                self.at(stmt.span);
                self.emit_return();
            }
            HirStmtKind::Expr(expr) => {
                self.emit_expr_discard(expr);
            }
        }
    }

    fn emit_loop_body(&mut self, body: &HirBlock, brk: usize, cont: usize, base: u32) {
        self.loops.push(LoopCtx { brk, cont, base });
        self.emit_block_discard(body);
        self.loops.pop();
    }

    /// `for x in list` / `for i, x in list` / `for k, v in map` over a hidden snapshot. The
    /// index is hidden, except that `for i, x` counts in the (immutable) slot of `i` itself.
    fn emit_for_collection(
        &mut self,
        source: &HirExpr,
        first_slot: u32,
        val_slot: Option<u32>,
        index_slot: Option<u32>,
        body: &HirBlock,
        span: Span,
    ) {
        let (len_op, get_op) = if val_slot.is_some() {
            (Op::MapLen, Op::MapEntryAt)
        } else {
            (Op::ListLen, Op::ListGet)
        };
        let mark = self.mark();
        let base = self.height;
        // A slice consumed directly by a loop only needs a snapshot and bounds.
        // Leave the receiver and arguments on the stack until all three have run:
        // return, break and continue inside an argument must drop pending values.
        let slice = if let HirExprKind::CallBuiltin {
            builtin: BuiltinId::ListSlice,
            args,
        } = &source.kind
        {
            for arg in args {
                self.emit_expr(arg);
            }
            true
        } else {
            self.emit_expr(source);
            false
        };
        self.at(span);
        let snap = self.temp();
        let len_slot = self.temp();
        let idx = index_slot.unwrap_or_else(|| self.temp());
        let mut offset = None;
        if slice {
            // hi < 0 and lo > len naturally skip the loop. Clamp before
            // subtracting to avoid overflow on extreme, inverted bounds.
            self.push_int(0);
            self.builtin(BuiltinId::IntMax);
            self.op1(Op::Store, len_slot);
            self.push_int(0);
            self.builtin(BuiltinId::IntMax);
            let start = if index_slot.is_some() {
                let slot = self.temp();
                offset = Some(slot);
                slot
            } else {
                idx
            };
            self.op1(Op::Store, start);
            self.op1(Op::Store, snap);
            self.op1(Op::Load, snap);
            self.op(Op::ListLen);
            self.op1(Op::Load, len_slot);
            self.builtin(BuiltinId::IntMin);
            if let Some(slot) = offset {
                self.op1(Op::Load, slot);
                self.op(Op::SubI);
            }
        } else {
            self.op1(Op::Store, snap);
            self.op1(Op::Load, snap);
            self.op(len_op);
        }
        self.op1(Op::Store, len_slot);
        if !slice || offset.is_some() {
            self.push_int(0);
            self.op1(Op::Store, idx);
        }
        let head = self.new_label();
        let cont = self.new_label();
        let end = self.new_label();
        self.bind(head);
        self.op1(Op::Load, idx);
        self.op1(Op::Load, len_slot);
        self.op(Op::LtI);
        self.jump(Op::JumpIfFalse, end);
        self.op1(Op::Load, snap);
        self.op1(Op::Load, idx);
        if let Some(slot) = offset {
            self.op1(Op::Load, slot);
            self.op(Op::AddI);
        }
        self.op(get_op);
        if let Some(val_slot) = val_slot {
            self.op1(Op::Store, val_slot);
        }
        self.op1(Op::Store, first_slot);
        self.emit_loop_body(body, end, cont, base);
        self.bind(cont);
        self.at(span);
        self.op1(Op::Load, idx);
        self.push_int(1);
        self.op(Op::AddI);
        self.op1(Op::Store, idx);
        self.jump(Op::Jump, head);
        self.bind(end);
        self.op(Op::Unit);
        self.op1(Op::Store, snap);
        self.release(mark);
    }

    /// `for i in lo..hi`: `lo` goes straight into the loop variable, `hi` into a hidden slot.
    fn emit_for_range(
        &mut self,
        var_slot: u32,
        start: &HirExpr,
        end_expr: &HirExpr,
        body: &HirBlock,
        span: Span,
    ) {
        let mark = self.mark();
        let base = self.height;
        self.emit_expr(start);
        self.at(span);
        self.op1(Op::Store, var_slot);
        self.emit_expr(end_expr);
        self.at(span);
        let end_slot = self.temp();
        self.op1(Op::Store, end_slot);
        let head = self.new_label();
        let cont = self.new_label();
        let exit = self.new_label();
        self.bind(head);
        self.op1(Op::Load, var_slot);
        self.op1(Op::Load, end_slot);
        self.op(Op::LtI);
        self.jump(Op::JumpIfFalse, exit);
        self.emit_loop_body(body, exit, cont, base);
        self.bind(cont);
        self.at(span);
        self.op1(Op::Load, var_slot);
        self.push_int(1);
        self.op(Op::AddI);
        self.op1(Op::Store, var_slot);
        self.jump(Op::Jump, head);
        self.bind(exit);
        self.release(mark);
    }

    /// `for i in lo..=hi`: enter only if `lo <= hi`, and exit after the `i == hi` iteration
    /// instead of comparing `i + 1`, so `hi == i64::MAX` cannot overflow.
    fn emit_for_range_inclusive(
        &mut self,
        var_slot: u32,
        start: &HirExpr,
        end_expr: &HirExpr,
        body: &HirBlock,
        span: Span,
    ) {
        let mark = self.mark();
        let base = self.height;
        self.emit_expr(start);
        self.at(span);
        self.op1(Op::Store, var_slot);
        self.emit_expr(end_expr);
        self.at(span);
        let end_slot = self.temp();
        self.op1(Op::Store, end_slot);
        let head = self.new_label();
        let cont = self.new_label();
        let exit = self.new_label();
        self.op1(Op::Load, var_slot);
        self.op1(Op::Load, end_slot);
        self.op(Op::LeI);
        self.jump(Op::JumpIfFalse, exit);
        self.bind(head);
        self.emit_loop_body(body, exit, cont, base);
        self.bind(cont);
        self.at(span);
        self.op1(Op::Load, var_slot);
        self.op1(Op::Load, end_slot);
        self.op(Op::Eq);
        self.jump(Op::JumpIfTrue, exit);
        self.op1(Op::Load, var_slot);
        self.push_int(1);
        self.op(Op::AddI);
        self.op1(Op::Store, var_slot);
        self.jump(Op::Jump, head);
        self.bind(exit);
        self.release(mark);
    }

    // ----- inline combinators -------------------------------------------------------------

    /// Store the list on top of the stack into a fresh hidden snapshot slot.
    fn snapshot(&mut self) -> u32 {
        let snap = self.temp();
        self.op1(Op::Store, snap);
        snap
    }

    /// Release a snapshot slot (`Unit; Store`).
    fn clear(&mut self, slot: u32) {
        self.op(Op::Unit);
        self.op1(Op::Store, slot);
    }

    /// Open a loop over `snap` that stores each element into `item_slot`.
    fn loop_head(&mut self, snap: u32, item_slot: u32) -> SnapLoop {
        let len_slot = self.temp();
        self.op1(Op::Load, snap);
        self.op(Op::ListLen);
        self.op1(Op::Store, len_slot);
        let idx = self.temp();
        self.push_int(0);
        self.op1(Op::Store, idx);
        let lp = SnapLoop {
            idx,
            head: self.new_label(),
            next: self.new_label(),
            end: self.new_label(),
        };
        self.bind(lp.head);
        self.op1(Op::Load, idx);
        self.op1(Op::Load, len_slot);
        self.op(Op::LtI);
        self.jump(Op::JumpIfFalse, lp.end);
        self.op1(Op::Load, snap);
        self.op1(Op::Load, idx);
        self.op(Op::ListGet);
        self.op1(Op::Store, item_slot);
        lp
    }

    /// Close a loop opened by [`Self::loop_head`]: advance the index and jump back.
    fn loop_tail(&mut self, lp: SnapLoop) {
        self.bind(lp.next);
        self.op1(Op::Load, lp.idx);
        self.push_int(1);
        self.op(Op::AddI);
        self.op1(Op::Store, lp.idx);
        self.jump(Op::Jump, lp.head);
        self.bind(lp.end);
    }

    #[allow(clippy::too_many_lines)]
    fn emit_list_hof(&mut self, list: &HirExpr, kind: &HirListHofKind, span: Span) {
        let mark = self.mark();
        self.emit_expr(list);
        self.at(span);
        let snap = self.snapshot();
        match kind {
            HirListHofKind::Map { item_slot, body }
            | HirListHofKind::FlatMap { item_slot, body } => {
                let out = self.temp();
                self.raw(Op::MakeList, 0, 0, 1);
                self.op1(Op::Store, out);
                let lp = self.loop_head(snap, *item_slot);
                self.op1(Op::Take, out);
                self.emit_expr(body);
                self.at(span);
                if matches!(kind, HirListHofKind::Map { .. }) {
                    self.op(Op::ListPush);
                } else {
                    self.builtin(BuiltinId::ListConcat);
                }
                self.op1(Op::Store, out);
                self.loop_tail(lp);
                self.op1(Op::Take, out);
                self.clear(snap);
            }
            HirListHofKind::Filter { item_slot, body } => {
                let out = self.temp();
                self.raw(Op::MakeList, 0, 0, 1);
                self.op1(Op::Store, out);
                let lp = self.loop_head(snap, *item_slot);
                self.emit_expr(body);
                self.at(span);
                self.jump(Op::JumpIfFalse, lp.next);
                self.op1(Op::Take, out);
                self.op1(Op::Load, *item_slot);
                self.op(Op::ListPush);
                self.op1(Op::Store, out);
                self.loop_tail(lp);
                self.op1(Op::Take, out);
                self.clear(snap);
            }
            HirListHofKind::Fold {
                init,
                acc_slot,
                item_slot,
                body,
            } => {
                self.emit_expr(init);
                self.at(span);
                self.op1(Op::Store, *acc_slot);
                let lp = self.loop_head(snap, *item_slot);
                self.emit_expr(body);
                self.at(span);
                self.op1(Op::Store, *acc_slot);
                self.loop_tail(lp);
                self.op1(Op::Take, *acc_slot);
                self.clear(snap);
            }
            HirListHofKind::Any { item_slot, body }
            | HirListHofKind::All { item_slot, body }
            | HirListHofKind::Find { item_slot, body } => {
                let res = self.temp();
                let (skip_op, store_found): (Op, fn(&mut Self, u32)) = match kind {
                    HirListHofKind::Any { .. } => {
                        self.op(Op::False);
                        (Op::JumpIfFalse, |e, _| e.op(Op::True))
                    }
                    HirListHofKind::All { .. } => {
                        self.op(Op::True);
                        (Op::JumpIfTrue, |e, _| e.op(Op::False))
                    }
                    _ => {
                        self.raw(Op::MakeVariant, pack_variant(OPTION_TYPE_ID.0, 0), 0, 1);
                        (Op::JumpIfFalse, |e, item| {
                            e.op1(Op::Load, item);
                            e.raw(Op::MakeVariant, pack_variant(OPTION_TYPE_ID.0, 1), 1, 1);
                        })
                    }
                };
                self.op1(Op::Store, res);
                let lp = self.loop_head(snap, *item_slot);
                self.emit_expr(body);
                self.at(span);
                self.jump(skip_op, lp.next);
                store_found(self, *item_slot);
                self.op1(Op::Store, res);
                self.jump(Op::Jump, lp.end);
                self.loop_tail(lp);
                self.op1(Op::Take, res);
                self.clear(snap);
            }
            HirListHofKind::SortByKey { item_slot, body } => {
                let keys = self.temp();
                self.raw(Op::MakeList, 0, 0, 1);
                self.op1(Op::Store, keys);
                let lp = self.loop_head(snap, *item_slot);
                self.op1(Op::Take, keys);
                self.emit_expr(body);
                self.at(span);
                self.op(Op::ListPush);
                self.op1(Op::Store, keys);
                self.loop_tail(lp);
                self.op1(Op::Take, snap);
                self.op1(Op::Take, keys);
                self.builtin(BuiltinId::ListSortByKeys);
            }
            HirListHofKind::GroupBy { item_slot, body } => {
                let out = self.temp();
                let key = self.temp();
                let bucket = self.temp();
                self.raw(Op::MakeMap, 0, 0, 1);
                self.op1(Op::Store, out);
                let lp = self.loop_head(snap, *item_slot);
                self.emit_expr(body);
                self.at(span);
                self.op1(Op::Store, key);
                // Move the existing bucket out of the map so the push mutates it in place.
                self.op1(Op::Take, out);
                self.op1(Op::Load, key);
                self.op(Op::MapRemove);
                let fresh = self.new_label();
                let insert = self.new_label();
                self.op1(Op::IsVariant, 1);
                self.jump(Op::JumpIfFalse, fresh);
                self.op1(Op::VariantGet, 0);
                self.op1(Op::Store, bucket);
                self.op(Op::Pop);
                self.op1(Op::Take, bucket);
                self.op1(Op::Load, *item_slot);
                self.op(Op::ListPush);
                self.jump(Op::Jump, insert);
                self.bind(fresh);
                self.op(Op::Pop);
                self.op1(Op::Load, *item_slot);
                self.raw(Op::MakeList, 1, 1, 1);
                self.bind(insert);
                self.op1(Op::Store, bucket);
                self.op1(Op::Take, key);
                self.op1(Op::Take, bucket);
                self.op(Op::MapInsert);
                self.op1(Op::Store, out);
                self.loop_tail(lp);
                self.op1(Op::Take, out);
                self.clear(snap);
            }
        }
        self.release(mark);
    }

    /// Unwrap payload 0 of the wrapper on top of the stack into `slot`, consuming the wrapper.
    fn unwrap_into(&mut self, slot: u32) {
        self.op1(Op::VariantGet, 0);
        self.op1(Op::Store, slot);
        self.op(Op::Pop);
    }

    fn emit_option_hof(&mut self, opt: &HirExpr, kind: &HirOptionHofKind, span: Span) {
        self.emit_expr(opt);
        self.at(span);
        let end = self.new_label();
        match kind {
            HirOptionHofKind::Map { val_slot, body }
            | HirOptionHofKind::AndThen { val_slot, body } => {
                // `None` is the same value for every payload type, so it passes through.
                self.op1(Op::IsVariant, 1);
                self.jump(Op::JumpIfFalse, end);
                self.unwrap_into(*val_slot);
                self.emit_expr(body);
                self.at(span);
                if matches!(kind, HirOptionHofKind::Map { .. }) {
                    self.raw(Op::MakeVariant, pack_variant(OPTION_TYPE_ID.0, 1), 1, 1);
                }
            }
            HirOptionHofKind::OkOr { err } => {
                let mark = self.mark();
                self.emit_expr(err);
                self.at(span);
                let err_slot = self.temp();
                let val = self.temp();
                self.op1(Op::Store, err_slot);
                let none = self.new_label();
                self.op1(Op::IsVariant, 1);
                self.jump(Op::JumpIfFalse, none);
                self.unwrap_into(val);
                self.op1(Op::Take, val);
                self.raw(Op::MakeVariant, pack_variant(RESULT_TYPE_ID.0, 0), 1, 1);
                self.clear(err_slot);
                self.jump(Op::Jump, end);
                self.bind(none);
                self.op(Op::Pop);
                self.op1(Op::Take, err_slot);
                self.raw(Op::MakeVariant, pack_variant(RESULT_TYPE_ID.0, 1), 1, 1);
                self.release(mark);
            }
        }
        self.bind(end);
    }

    fn emit_result_hof(&mut self, res: &HirExpr, kind: &HirResultHofKind, span: Span) {
        self.emit_expr(res);
        self.at(span);
        let end = self.new_label();
        // The non-matching variant is the same value under the new type and passes through.
        let (tested, slot, body, wrap) = match kind {
            HirResultHofKind::Map { val_slot, body } => (0, *val_slot, body, Some(0)),
            HirResultHofKind::MapErr { err_slot, body } => (1, *err_slot, body, Some(1)),
            HirResultHofKind::AndThen { val_slot, body } => (0, *val_slot, body, None),
        };
        self.op1(Op::IsVariant, tested);
        self.jump(Op::JumpIfFalse, end);
        self.unwrap_into(slot);
        self.emit_expr(body);
        self.at(span);
        if let Some(variant) = wrap {
            self.raw(
                Op::MakeVariant,
                pack_variant(RESULT_TYPE_ID.0, variant),
                1,
                1,
            );
        }
        self.bind(end);
    }

    fn builtin(&mut self, id: BuiltinId) {
        self.raw(Op::Builtin, id.id(), id.arity(), 1);
    }

    // ----- expressions --------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    fn emit_expr(&mut self, expr: &HirExpr) {
        if !self.reachable {
            return;
        }
        let span = expr.span;
        self.at(span);
        match &expr.kind {
            HirExprKind::Unit => self.op(Op::Unit),
            HirExprKind::Bool(true) => self.op(Op::True),
            HirExprKind::Bool(false) => self.op(Op::False),
            HirExprKind::Int(n) => self.push_int(*n),
            HirExprKind::Float(f) => self.push_float(*f),
            HirExprKind::String(s) => self.push_str(s),
            HirExprKind::FString(parts) => {
                if parts.is_empty() {
                    self.push_str("");
                    return;
                }
                for part in parts {
                    self.emit_expr(part);
                    if part.ty != TypeRef::String {
                        self.at(part.span);
                        self.op(Op::ToDisplay);
                    }
                }
                self.at(span);
                let n = len_u32(parts.len());
                self.raw(Op::Concat, n, n, 1);
            }
            HirExprKind::Local(slot) => self.op1(Op::Load, *slot),
            HirExprKind::List(items) => {
                for item in items {
                    self.emit_expr(item);
                }
                self.at(span);
                let n = len_u32(items.len());
                self.raw(Op::MakeList, n, n, 1);
            }
            HirExprKind::Map(entries) => {
                for (key, value) in entries {
                    self.emit_expr(key);
                    self.emit_expr(value);
                }
                self.at(span);
                let n = len_u32(entries.len());
                self.raw(Op::MakeMap, n, n.saturating_mul(2), 1);
            }
            HirExprKind::RecordInit {
                type_id,
                fields,
                defaulted,
            } => {
                for field in fields {
                    self.emit_expr(field);
                }
                self.at(span);
                if self.provenance && self.reachable {
                    let pc = self.pc();
                    self.constructions.push(FnConstruction {
                        pc,
                        type_id: *type_id,
                        defaulted: defaulted.clone(),
                        span,
                    });
                }
                self.raw(
                    Op::MakeRecord,
                    u32::from(type_id.0),
                    len_u32(fields.len()),
                    1,
                );
            }
            HirExprKind::VariantInit {
                type_id,
                variant_idx,
                args,
            } => {
                for arg in args {
                    self.emit_expr(arg);
                }
                self.at(span);
                self.raw(
                    Op::MakeVariant,
                    pack_variant(type_id.0, *variant_idx),
                    len_u32(args.len()),
                    1,
                );
            }
            HirExprKind::Unary { op, expr: inner } => {
                self.emit_expr(inner);
                self.at(span);
                let opcode = match (op, &inner.ty) {
                    (UnaryOp::Not, _) => Op::Not,
                    (UnaryOp::Neg, TypeRef::Float) => Op::NegF,
                    (UnaryOp::Neg, _) => Op::NegI,
                };
                self.op(opcode);
            }
            HirExprKind::Binary { op, left, right } => self.emit_binary(*op, left, right, span),
            HirExprKind::FieldGet { target, field_idx } => {
                self.emit_expr(target);
                self.at(span);
                self.op1(Op::FieldGet, *field_idx);
            }
            HirExprKind::ListLen(target) => {
                self.emit_expr(target);
                self.at(span);
                self.op(Op::ListLen);
            }
            HirExprKind::MapLen(target) => {
                self.emit_expr(target);
                self.at(span);
                self.op(Op::MapLen);
            }
            HirExprKind::ListGet { target, index } => {
                self.emit_expr(target);
                self.emit_expr(index);
                self.at(span);
                self.op(Op::ListGet);
            }
            HirExprKind::MapGet { target, key } => {
                self.emit_expr(target);
                self.emit_expr(key);
                self.at(span);
                self.op(Op::MapGet);
            }
            HirExprKind::CallFn { func_idx, args } => {
                for arg in args {
                    self.emit_expr(arg);
                }
                self.at(span);
                let target = usize::try_from(*func_idx)
                    .ok()
                    .and_then(|i| self.remap.get(i).copied().flatten())
                    .unwrap_or(u32::MAX);
                self.raw(Op::Call, target, len_u32(args.len()), 1);
            }
            HirExprKind::CallExtern { extern_idx, args } => {
                for arg in args {
                    self.emit_expr(arg);
                }
                self.at(span);
                self.raw(Op::CallHost, *extern_idx, len_u32(args.len()), 1);
            }
            HirExprKind::CallBuiltin { builtin, args } => {
                for arg in args {
                    self.emit_expr(arg);
                }
                self.at(span);
                self.raw(Op::Builtin, builtin.id(), len_u32(args.len()), 1);
            }
            HirExprKind::MutMethod { target, op } => {
                self.emit_place(target, FinalOp::Mut(op), true);
            }
            HirExprKind::RecordUpdate {
                base, overrides, ..
            } => {
                self.emit_expr(base);
                for (field_idx, value) in overrides {
                    self.emit_expr(value);
                    self.at(span);
                    self.op1(Op::FieldSet, *field_idx);
                }
            }
            HirExprKind::ListHof { list, kind } => self.emit_list_hof(list, kind, span),
            HirExprKind::OptionHof { opt, kind } => self.emit_option_hof(opt, kind, span),
            HirExprKind::ResultHof { res, kind } => self.emit_result_hof(res, kind, span),
            HirExprKind::JsonDecode { target_ty, input } => {
                self.emit_expr(input);
                self.at(span);
                let idx = self.pool.type_ref(target_ty);
                self.op1(Op::JsonDecode, idx);
            }
            HirExprKind::JsonEncode { value_ty, value }
            | HirExprKind::Digest { value_ty, value } => {
                self.emit_expr(value);
                self.at(span);
                let idx = self.pool.type_ref(value_ty);
                self.op1(Op::JsonEncode, idx);
                if matches!(expr.kind, HirExprKind::Digest { .. }) {
                    self.builtin(BuiltinId::StringSha256);
                }
            }
            HirExprKind::TryOption(inner) => self.emit_try(inner, 0, span),
            HirExprKind::TryResult(inner) => self.emit_try(inner, 1, span),
            HirExprKind::If {
                cond,
                then_block,
                else_expr,
            } => {
                self.emit_expr(cond);
                self.at(span);
                let else_label = self.new_label();
                let end = self.new_label();
                self.branch(Op::JumpIfFalse, else_label, BranchKind::If, cond.span);
                self.emit_block(then_block);
                self.at(span);
                self.jump(Op::Jump, end);
                self.bind(else_label);
                match else_expr {
                    Some(else_expr) => self.emit_expr(else_expr),
                    None => self.op(Op::Unit),
                }
                self.bind(end);
            }
            HirExprKind::Match { scrutinee, arms } => self.emit_match(scrutinee, arms, span),
            HirExprKind::Block(block) => self.emit_block(block),
        }
    }

    fn emit_binary(&mut self, op: BinOp, left: &HirExpr, right: &HirExpr, span: Span) {
        if matches!(op, BinOp::And | BinOp::Or) {
            self.emit_expr(left);
            self.at(span);
            let end = self.new_label();
            self.op(Op::Dup);
            let (jump, kind) = if op == BinOp::And {
                (Op::JumpIfFalse, BranchKind::ShortCircuitAnd)
            } else {
                (Op::JumpIfTrue, BranchKind::ShortCircuitOr)
            };
            self.branch(jump, end, kind, span);
            self.op(Op::Pop);
            self.emit_expr(right);
            self.bind(end);
            return;
        }
        self.emit_expr(left);
        self.emit_expr(right);
        self.at(span);
        let ty = &left.ty;
        let (int_op, float_op, string_op) = match op {
            BinOp::Add => (Op::AddI, Op::AddF, Op::Concat),
            BinOp::Sub => (Op::SubI, Op::SubF, Op::Nop),
            BinOp::Mul => (Op::MulI, Op::MulF, Op::Nop),
            BinOp::Div => (Op::DivI, Op::DivF, Op::Nop),
            BinOp::Rem => (Op::RemI, Op::Nop, Op::Nop),
            BinOp::Lt | BinOp::GtEq => (Op::LtI, Op::LtF, Op::LtS),
            BinOp::LtEq | BinOp::Gt => (Op::LeI, Op::LeF, Op::LeS),
            BinOp::Eq
            | BinOp::NotEq
            | BinOp::And
            | BinOp::Or
            | BinOp::Range
            | BinOp::RangeInclusive => (Op::Eq, Op::Eq, Op::Eq),
        };
        let opcode = match ty {
            TypeRef::Int => int_op,
            TypeRef::Float => float_op,
            TypeRef::String => string_op,
            _ => Op::Eq,
        };
        if opcode == Op::Concat {
            self.raw(Op::Concat, 2, 2, 1);
        } else {
            self.op(opcode);
        }
        if matches!(op, BinOp::Gt | BinOp::GtEq | BinOp::NotEq) {
            self.op(Op::Not);
        }
    }

    /// `inner?`: return the `None`/`Err` wrapper unchanged, otherwise unwrap payload 0.
    fn emit_try(&mut self, inner: &HirExpr, fail_variant: u32, span: Span) {
        self.emit_expr(inner);
        self.at(span);
        let ok = self.new_label();
        self.op1(Op::IsVariant, fail_variant);
        self.jump(Op::JumpIfFalse, ok);
        let mark = self.mark();
        if self.height > 1 {
            let saved = self.temp();
            self.op1(Op::Store, saved);
            self.pop_to(0);
            self.op1(Op::Take, saved);
        }
        self.emit_return();
        self.release(mark);
        self.bind(ok);
        let mark = self.mark();
        let payload = self.temp();
        self.op1(Op::VariantGet, 0);
        self.op1(Op::Store, payload);
        self.op(Op::Pop);
        self.op1(Op::Take, payload);
        self.release(mark);
    }

    fn emit_match(&mut self, scrutinee: &HirExpr, arms: &[HirMatchArm], span: Span) {
        let mark = self.mark();
        let (scrut_slot, owned) = if let HirExprKind::Local(slot) = scrutinee.kind {
            (slot, false)
        } else {
            self.emit_expr(scrutinee);
            self.at(span);
            let slot = self.temp();
            self.op1(Op::Store, slot);
            (slot, true)
        };
        let end = self.new_label();
        for arm in arms {
            self.at(arm.span);
            let fail = self.new_label();
            let fail_pop = self.new_label();
            let arm_mark = self.mark();
            let saved = self.branch_tag.replace((BranchKind::MatchArm, arm.span));
            self.emit_pattern(&arm.pattern, Src::Shared(scrut_slot), fail, fail_pop);
            self.branch_tag = saved;
            let mut guard_reset: Option<(usize, Vec<u32>)> = None;
            if let Some(guard) = &arm.guard {
                self.emit_expr(guard);
                self.at(arm.span);
                let mut bound = Vec::new();
                pattern_bindings(&arm.pattern, &mut bound);
                if bound.is_empty() {
                    self.branch(Op::JumpIfFalse, fail, BranchKind::MatchArm, arm.span);
                } else {
                    let reset = self.new_label();
                    self.branch(Op::JumpIfFalse, reset, BranchKind::MatchArm, arm.span);
                    guard_reset = Some((reset, bound));
                }
            }
            self.emit_expr(&arm.body);
            self.at(arm.span);
            self.jump(Op::Jump, end);
            self.release(arm_mark);
            if let Some((reset, bound)) = guard_reset {
                self.bind(reset);
                for slot in bound {
                    self.clear(slot);
                }
                self.jump(Op::Jump, fail);
            }
            self.bind(fail_pop);
            self.op(Op::Pop);
            self.bind(fail);
        }
        self.at(span);
        self.op1(Op::Trap, TrapKind::BadBytecode.code());
        self.bind(end);
        if owned {
            self.op(Op::Unit);
            self.op1(Op::Store, scrut_slot);
        }
        self.release(mark);
    }

    fn load_src(&mut self, src: Src) {
        match src {
            Src::Shared(slot) => self.op1(Op::Load, slot),
            Src::Once(slot) => self.op1(Op::Take, slot),
        }
    }

    /// Test `pattern` against `src`, binding variables on success. Failing tests jump to
    /// `fail` at the arm's base height, or to `fail_pop` with the tested variant still pushed.
    #[allow(clippy::too_many_lines)] // one arm per pattern kind
    fn emit_pattern(&mut self, pattern: &HirPattern, src: Src, fail: usize, fail_pop: usize) {
        self.at(pattern.span);
        match &pattern.kind {
            HirPatternKind::Wildcard => {}
            HirPatternKind::Binding(slot) => {
                self.load_src(src);
                self.op1(Op::Store, *slot);
            }
            HirPatternKind::Record { fields, .. } => {
                // Several fields may read the value, so a single-use source is read shared.
                let (Src::Shared(slot) | Src::Once(slot)) = src;
                for (field_idx, sub) in fields {
                    match &sub.kind {
                        HirPatternKind::Wildcard => {}
                        HirPatternKind::Binding(target) => {
                            self.op1(Op::Load, slot);
                            self.op1(Op::FieldGet, *field_idx);
                            self.op1(Op::Store, *target);
                        }
                        _ => {
                            self.op1(Op::Load, slot);
                            self.op1(Op::FieldGet, *field_idx);
                            let temp = self.temp();
                            self.op1(Op::Store, temp);
                            self.emit_pattern(sub, Src::Once(temp), fail, fail_pop);
                        }
                    }
                }
            }
            HirPatternKind::Or(alts) => {
                // Alternatives bind nothing; each re-reads the value until one matches.
                let (Src::Shared(slot) | Src::Once(slot)) = src;
                let shared = Src::Shared(slot);
                let matched = self.new_label();
                if let Some((last, init)) = alts.split_last() {
                    for alt in init {
                        let alt_fail = self.new_label();
                        let alt_fail_pop = self.new_label();
                        self.emit_pattern(alt, shared, alt_fail, alt_fail_pop);
                        self.jump(Op::Jump, matched);
                        self.bind(alt_fail_pop);
                        self.op(Op::Pop);
                        self.bind(alt_fail);
                    }
                    self.emit_pattern(last, shared, fail, fail_pop);
                }
                self.bind(matched);
            }
            HirPatternKind::Bool(value) => {
                self.load_src(src);
                if !*value {
                    self.op(Op::Not);
                }
                self.jump(Op::JumpIfFalse, fail);
            }
            HirPatternKind::Int(value) => {
                self.load_src(src);
                self.push_int(*value);
                self.op(Op::Eq);
                self.jump(Op::JumpIfFalse, fail);
            }
            HirPatternKind::IntRange {
                start,
                end,
                inclusive,
            } => {
                let slot = match src {
                    Src::Shared(s) | Src::Once(s) => s,
                };
                self.push_int(*start);
                self.op1(Op::Load, slot);
                self.op(Op::LeI);
                self.jump(Op::JumpIfFalse, fail);
                self.op1(Op::Load, slot);
                self.push_int(*end);
                self.op(if *inclusive { Op::LeI } else { Op::LtI });
                self.jump(Op::JumpIfFalse, fail);
            }
            HirPatternKind::String(value) => {
                self.load_src(src);
                self.push_str(value);
                self.op(Op::Eq);
                self.jump(Op::JumpIfFalse, fail);
            }
            HirPatternKind::Variant {
                variant_idx, args, ..
            } => {
                self.load_src(src);
                self.op1(Op::IsVariant, u32::from(*variant_idx));
                self.jump(Op::JumpIfFalse, fail_pop);
                let mut nested: Vec<(&HirPattern, u32)> = Vec::new();
                for (idx, arg) in args.iter().enumerate() {
                    match &arg.kind {
                        HirPatternKind::Wildcard => {}
                        HirPatternKind::Binding(slot) => {
                            self.op1(Op::VariantGet, len_u32(idx));
                            self.op1(Op::Store, *slot);
                        }
                        _ => {
                            let temp = self.temp();
                            self.op1(Op::VariantGet, len_u32(idx));
                            self.op1(Op::Store, temp);
                            nested.push((arg, temp));
                        }
                    }
                }
                self.op(Op::Pop);
                for (arg, temp) in nested {
                    self.emit_pattern(arg, Src::Once(temp), fail, fail_pop);
                }
            }
        }
    }

    // ----- place mutation -----------------------------------------------------------------

    fn arith(&mut self, op: AssignOp, ty: &TypeRef) {
        let float = *ty == TypeRef::Float;
        let opcode = match op {
            AssignOp::Assign => return,
            AssignOp::AddAssign if *ty == TypeRef::String => {
                self.raw(Op::Concat, 2, 2, 1);
                return;
            }
            AssignOp::AddAssign if float => Op::AddF,
            AssignOp::AddAssign => Op::AddI,
            AssignOp::SubAssign if float => Op::SubF,
            AssignOp::SubAssign => Op::SubI,
            AssignOp::MulAssign if float => Op::MulF,
            AssignOp::MulAssign => Op::MulI,
            AssignOp::DivAssign if float => Op::DivF,
            AssignOp::DivAssign => Op::DivI,
            AssignOp::RemAssign => Op::RemI,
        };
        self.op(opcode);
    }

    fn emit_operand(&mut self, expr: &HirExpr, pre: &[u32], cursor: &mut usize) {
        if pre.is_empty() {
            self.emit_expr(expr);
            return;
        }
        if let Some(slot) = pre.get(*cursor) {
            self.op1(Op::Take, *slot);
        }
        *cursor = cursor.saturating_add(1);
    }

    /// `Store tv; Take saved; Take tv; <set_op>` — rebuild `container[saved] = top`.
    fn reinsert(&mut self, saved: u32, set_op: Op) {
        let value = self.temp();
        self.op1(Op::Store, value);
        self.op1(Op::Take, saved);
        self.op1(Op::Take, value);
        self.op(set_op);
    }

    #[allow(clippy::too_many_lines)]
    fn emit_place(&mut self, place: &HirLValue, fin: FinalOp<'_>, want_value: bool) {
        if !self.reachable {
            return;
        }
        let root = place.root_slot;
        if let (true, FinalOp::Assign(op, value)) = (place.steps.is_empty(), fin) {
            if op != AssignOp::Assign {
                self.at(place.span);
                self.op1(Op::Load, root);
            }
            self.emit_expr(value);
            self.at(place.span);
            self.arith(op, &place.ty);
            self.op1(Op::Store, root);
            return;
        }

        let mark = self.mark();
        let mut operands: Vec<&HirExpr> = Vec::new();
        for step in &place.steps {
            match step {
                HirLValueStep::Field { .. } => {}
                HirLValueStep::ListIndex { index, .. } => operands.push(index),
                HirLValueStep::MapIndex { key, .. } => operands.push(key),
            }
        }
        match fin {
            FinalOp::Assign(_, value) | FinalOp::Mut(HirMutOp::ListPush(value)) => {
                operands.push(value);
            }
            FinalOp::Mut(HirMutOp::ListPop) => {}
            FinalOp::Mut(HirMutOp::ListSet { index, value }) => {
                operands.push(index);
                operands.push(value);
            }
            FinalOp::Mut(HirMutOp::MapInsert { key, value }) => {
                operands.push(key);
                operands.push(value);
            }
            FinalOp::Mut(HirMutOp::MapRemove { key }) => operands.push(key),
        }
        let hazard = operands.iter().any(|e| hazard_expr(e, root));
        let mut pre: Vec<u32> = Vec::new();
        if hazard {
            for operand in &operands {
                self.emit_expr(operand);
                self.at(place.span);
                let slot = self.temp();
                self.op1(Op::Store, slot);
                pre.push(slot);
            }
        }
        let mut cursor = 0usize;

        self.at(place.span);
        self.op1(Op::Take, root);
        let (nav, last) = match fin {
            FinalOp::Assign(..) => match place.steps.split_last() {
                Some((last, nav)) => (nav, Some(last)),
                None => (&place.steps[..], None),
            },
            FinalOp::Mut(_) => (&place.steps[..], None),
        };
        let mut saved: Vec<Option<u32>> = Vec::with_capacity(nav.len());
        for step in nav {
            match step {
                HirLValueStep::Field {
                    field_idx, span, ..
                } => {
                    self.at(*span);
                    self.op1(Op::FieldTake, *field_idx);
                    saved.push(None);
                }
                HirLValueStep::ListIndex { index, span, .. } => {
                    self.emit_operand(index, &pre, &mut cursor);
                    self.at(*span);
                    let slot = self.temp();
                    self.op(Op::Dup);
                    self.op1(Op::Store, slot);
                    self.op(Op::ListTake);
                    saved.push(Some(slot));
                }
                HirLValueStep::MapIndex { key, span, .. } => {
                    self.emit_operand(key, &pre, &mut cursor);
                    self.at(*span);
                    let slot = self.temp();
                    self.op(Op::Dup);
                    self.op1(Op::Store, slot);
                    self.op(Op::MapTake);
                    saved.push(Some(slot));
                }
            }
        }

        let mut result: Option<u32> = None;
        match fin {
            FinalOp::Assign(op, value) => match last {
                Some(HirLValueStep::Field {
                    field_idx, span, ..
                }) => {
                    if op != AssignOp::Assign {
                        self.at(*span);
                        self.op1(Op::FieldTake, *field_idx);
                    }
                    self.emit_operand(value, &pre, &mut cursor);
                    self.at(*span);
                    self.arith(op, &place.ty);
                    self.op1(Op::FieldSet, *field_idx);
                }
                Some(
                    step @ (HirLValueStep::ListIndex { span, .. }
                    | HirLValueStep::MapIndex { span, .. }),
                ) => {
                    let (index, take_op, set_op) = match step {
                        HirLValueStep::ListIndex { index, .. } => {
                            (index, Op::ListTake, Op::ListSet)
                        }
                        HirLValueStep::MapIndex { key, .. } => (key, Op::MapTake, Op::MapInsert),
                        HirLValueStep::Field { .. } => return,
                    };
                    self.emit_operand(index, &pre, &mut cursor);
                    self.at(*span);
                    if op == AssignOp::Assign {
                        self.emit_operand(value, &pre, &mut cursor);
                        self.at(*span);
                        self.op(set_op);
                    } else {
                        let saved_index = self.temp();
                        self.op(Op::Dup);
                        self.op1(Op::Store, saved_index);
                        self.op(take_op);
                        self.emit_operand(value, &pre, &mut cursor);
                        self.at(*span);
                        self.arith(op, &place.ty);
                        self.reinsert(saved_index, set_op);
                    }
                }
                None => {}
            },
            FinalOp::Mut(mut_op) => match mut_op {
                HirMutOp::ListPush(value) => {
                    self.emit_operand(value, &pre, &mut cursor);
                    self.at(place.span);
                    self.op(Op::ListPush);
                }
                HirMutOp::ListPop => {
                    self.at(place.span);
                    self.op(Op::ListPop);
                    let slot = self.temp();
                    self.op1(Op::Store, slot);
                    result = Some(slot);
                }
                HirMutOp::ListSet { index, value } => {
                    self.emit_operand(index, &pre, &mut cursor);
                    self.emit_operand(value, &pre, &mut cursor);
                    self.at(place.span);
                    self.op(Op::ListSet);
                }
                HirMutOp::MapInsert { key, value } => {
                    self.emit_operand(key, &pre, &mut cursor);
                    self.emit_operand(value, &pre, &mut cursor);
                    self.at(place.span);
                    self.op(Op::MapInsert);
                }
                HirMutOp::MapRemove { key } => {
                    self.emit_operand(key, &pre, &mut cursor);
                    self.at(place.span);
                    self.op(Op::MapRemove);
                    let slot = self.temp();
                    self.op1(Op::Store, slot);
                    result = Some(slot);
                }
            },
        }

        for (step, saved_slot) in nav.iter().zip(saved).rev() {
            match (step, saved_slot) {
                (
                    HirLValueStep::Field {
                        field_idx, span, ..
                    },
                    _,
                ) => {
                    self.at(*span);
                    self.op1(Op::FieldSet, *field_idx);
                }
                (HirLValueStep::ListIndex { span, .. }, Some(slot)) => {
                    self.at(*span);
                    self.reinsert(slot, Op::ListSet);
                }
                (HirLValueStep::MapIndex { span, .. }, Some(slot)) => {
                    self.at(*span);
                    self.reinsert(slot, Op::MapInsert);
                }
                (_, None) => {}
            }
        }
        self.at(place.span);
        self.op1(Op::Store, root);
        if want_value {
            match result {
                Some(slot) => self.op1(Op::Take, slot),
                None => self.op(Op::Unit),
            }
        }
        self.release(mark);
    }
}

// ----- hazard analysis for place mutation ---------------------------------------------------

/// Whether evaluating `expr` after moving `slot` out could observe or disturb it: any read or
/// write of `slot`, or any `break`/`continue` (which would skip storing the root back).
#[allow(clippy::too_many_lines)]
fn hazard_expr(expr: &HirExpr, slot: u32) -> bool {
    let any = |items: &[HirExpr]| items.iter().any(|e| hazard_expr(e, slot));
    match &expr.kind {
        HirExprKind::Unit
        | HirExprKind::Bool(_)
        | HirExprKind::Int(_)
        | HirExprKind::Float(_)
        | HirExprKind::String(_) => false,
        HirExprKind::Local(s) => *s == slot,
        HirExprKind::FString(items)
        | HirExprKind::List(items)
        | HirExprKind::RecordInit { fields: items, .. }
        | HirExprKind::VariantInit { args: items, .. }
        | HirExprKind::CallFn { args: items, .. }
        | HirExprKind::CallExtern { args: items, .. }
        | HirExprKind::CallBuiltin { args: items, .. } => any(items),
        HirExprKind::Map(entries) => entries
            .iter()
            .any(|(k, v)| hazard_expr(k, slot) || hazard_expr(v, slot)),
        HirExprKind::Unary { expr: inner, .. }
        | HirExprKind::FieldGet { target: inner, .. }
        | HirExprKind::ListLen(inner)
        | HirExprKind::MapLen(inner)
        | HirExprKind::TryOption(inner)
        | HirExprKind::TryResult(inner)
        | HirExprKind::JsonDecode { input: inner, .. }
        | HirExprKind::JsonEncode { value: inner, .. }
        | HirExprKind::Digest { value: inner, .. } => hazard_expr(inner, slot),
        HirExprKind::Binary { left, right, .. }
        | HirExprKind::ListGet {
            target: left,
            index: right,
        }
        | HirExprKind::MapGet {
            target: left,
            key: right,
        } => hazard_expr(left, slot) || hazard_expr(right, slot),
        HirExprKind::MutMethod { target, op } => {
            hazard_place(target, slot)
                || match &**op {
                    HirMutOp::ListPush(value) => hazard_expr(value, slot),
                    HirMutOp::ListPop => false,
                    HirMutOp::ListSet { index, value } => {
                        hazard_expr(index, slot) || hazard_expr(value, slot)
                    }
                    HirMutOp::MapInsert { key, value } => {
                        hazard_expr(key, slot) || hazard_expr(value, slot)
                    }
                    HirMutOp::MapRemove { key } => hazard_expr(key, slot),
                }
        }
        HirExprKind::If {
            cond,
            then_block,
            else_expr,
        } => {
            hazard_expr(cond, slot)
                || hazard_block(then_block, slot)
                || else_expr.as_ref().is_some_and(|e| hazard_expr(e, slot))
        }
        HirExprKind::Match { scrutinee, arms } => {
            hazard_expr(scrutinee, slot)
                || arms.iter().any(|arm| {
                    hazard_expr(&arm.body, slot)
                        || arm.guard.as_ref().is_some_and(|g| hazard_expr(g, slot))
                })
        }
        HirExprKind::Block(block) => hazard_block(block, slot),
        HirExprKind::RecordUpdate {
            base, overrides, ..
        } => hazard_expr(base, slot) || overrides.iter().any(|(_, v)| hazard_expr(v, slot)),
        HirExprKind::ListHof { list, kind } => {
            hazard_expr(list, slot)
                || match kind {
                    HirListHofKind::Fold { init, body, .. } => {
                        hazard_expr(init, slot) || hazard_expr(body, slot)
                    }
                    HirListHofKind::Map { body, .. }
                    | HirListHofKind::Filter { body, .. }
                    | HirListHofKind::Any { body, .. }
                    | HirListHofKind::All { body, .. }
                    | HirListHofKind::Find { body, .. }
                    | HirListHofKind::FlatMap { body, .. }
                    | HirListHofKind::SortByKey { body, .. }
                    | HirListHofKind::GroupBy { body, .. } => hazard_expr(body, slot),
                }
        }
        HirExprKind::OptionHof { opt, kind } => {
            hazard_expr(opt, slot)
                || match kind {
                    HirOptionHofKind::Map { body, .. } | HirOptionHofKind::AndThen { body, .. } => {
                        hazard_expr(body, slot)
                    }
                    HirOptionHofKind::OkOr { err } => hazard_expr(err, slot),
                }
        }
        HirExprKind::ResultHof { res, kind } => {
            hazard_expr(res, slot)
                || match kind {
                    HirResultHofKind::Map { body, .. }
                    | HirResultHofKind::MapErr { body, .. }
                    | HirResultHofKind::AndThen { body, .. } => hazard_expr(body, slot),
                }
        }
    }
}

fn hazard_block(block: &HirBlock, slot: u32) -> bool {
    block.stmts.iter().any(|s| hazard_stmt(s, slot))
        || block.tail.as_ref().is_some_and(|t| hazard_expr(t, slot))
}

fn hazard_place(place: &HirLValue, slot: u32) -> bool {
    place.root_slot == slot
        || place.steps.iter().any(|step| match step {
            HirLValueStep::Field { .. } => false,
            HirLValueStep::ListIndex { index, .. } => hazard_expr(index, slot),
            HirLValueStep::MapIndex { key, .. } => hazard_expr(key, slot),
        })
}

fn hazard_stmt(stmt: &HirStmt, slot: u32) -> bool {
    match &stmt.kind {
        HirStmtKind::Let { value, .. } | HirStmtKind::Expr(value) => hazard_expr(value, slot),
        HirStmtKind::Assign { target, value, .. } => {
            hazard_place(target, slot) || hazard_expr(value, slot)
        }
        HirStmtKind::ForList {
            list: iter, body, ..
        }
        | HirStmtKind::ForListIndexed {
            list: iter, body, ..
        }
        | HirStmtKind::ForMap {
            map: iter, body, ..
        }
        | HirStmtKind::While { cond: iter, body } => {
            hazard_expr(iter, slot) || hazard_block(body, slot)
        }
        HirStmtKind::ForRange {
            start, end, body, ..
        }
        | HirStmtKind::ForRangeInclusive {
            start, end, body, ..
        } => hazard_expr(start, slot) || hazard_expr(end, slot) || hazard_block(body, slot),
        HirStmtKind::Assert { cond } => hazard_expr(cond, slot),
        HirStmtKind::Fail { message } => hazard_expr(message, slot),
        HirStmtKind::AssertEq { left, right } => {
            hazard_expr(left, slot) || hazard_expr(right, slot)
        }
        HirStmtKind::Break | HirStmtKind::Continue => true,
        HirStmtKind::Return(value) => value.as_ref().is_some_and(|v| hazard_expr(v, slot)),
    }
}
