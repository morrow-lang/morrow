use crate::resolve::RefinedShape;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use morrow_bytecode::BuiltinId;
use morrow_core::{
    ExternSig, FnSig, HostValue, MapKey, OPTION_TYPE_ID, RESULT_TYPE_ID, Span, TypeDef, TypeId,
    TypeRef, TypeTable,
};
use morrow_syntax::{AssignOp, BinOp, UnaryOp};

/// Resolved test case with its generated test function and mock functions.
#[derive(Debug, Clone)]
pub struct HirTest {
    pub name: String,
    pub func_idx: u32,
    pub mocks: Vec<(u32, u32)>,
}

/// Fully resolved and typechecked program ready for canonical bytecode emission.
#[derive(Debug, Clone)]
pub struct HirProgram {
    pub types: TypeTable,
    pub externs: Vec<ExternSig>,
    pub funcs: Vec<HirFn>,
    pub tests: Vec<HirTest>,
    /// Every checked `pub const` of the root module, sorted by name.
    pub pub_consts: Vec<HirPubConst>,
    /// Declared record field defaults, sorted by `(type_id, field_idx)`. Empty unless the
    /// checker was asked for debug metadata (see [`crate::compile_with_debug_sidecar`]).
    pub field_defaults: Vec<HirFieldDefault>,
}

/// A declared record field default and where it is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HirFieldDefault {
    pub type_id: TypeId,
    pub field_idx: u32,
    /// Span of the default expression in the record declaration.
    pub span: Span,
    /// The default's value when it is a constant form (see [`const_host_value`]).
    pub value: Option<HostValue>,
}

/// A root-module `pub const`, kept as static program metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct HirPubConst {
    pub name: String,
    pub value: HirConstValue,
}

/// Value of a [`HirPubConst`].
#[derive(Debug, Clone, PartialEq)]
pub enum HirConstValue {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    StringList(Vec<String>),
}

/// One resolved and typechecked function.
#[derive(Debug, Clone)]
pub struct HirFn {
    pub name: String,
    pub is_export: bool,
    pub sig: FnSig,
    /// Total local slots allocated for parameters and user bindings (emitter may add hidden temp slots).
    pub local_count: u32,
    pub body: HirBlock,
    pub span: Span,
    /// Named local bindings with their lexical scopes. Empty unless the checker was asked
    /// to collect debug locals (see [`crate::compile_with_debug_sidecar`]).
    pub locals: Vec<HirLocal>,
    /// Contracts and refinement facts; `None` for functions that use neither, which keeps
    /// their lowering byte-for-byte unchanged.
    pub contracts: Option<Box<HirContracts>>,
}

/// One lowered runtime check: a `Bool` condition that traps `AssertionFailed` when false.
#[derive(Debug, Clone)]
pub struct HirClause {
    pub cond: HirExpr,
    /// Span of the source clause (`requires ...`, `ensures ...`, or `where ...`); a failing
    /// check traps here.
    pub span: Span,
    /// The clause's `else "..."` text, if any.
    pub message: Option<String>,
    /// Canonical source text of the predicate, for diagnostics.
    pub text: String,
}

/// Contracts and refinement metadata of one function.
///
/// `prologue` and `ensures` are emitted; the rest only feeds the static prover.
#[derive(Debug, Clone, Default)]
pub struct HirContracts {
    pub(crate) nested_params: BTreeMap<usize, RefinedShape>,
    pub(crate) nested_return: RefinedShape,
    pub(crate) nested_locals: BTreeMap<u32, (RefinedShape, Span)>,
    pub(crate) checked_decodes: BTreeMap<u32, RefinedShape>,
    /// Checks run on entry, in order: refinements of an export's refined parameters, then
    /// `requires` clauses.
    pub prologue: Vec<HirClause>,
    /// `requires` clauses over the parameter slots (receiver first for methods).
    pub requires: Vec<HirClause>,
    /// `ensures` clauses over the parameter slots and [`Self::result_slot`], run on every
    /// normal return.
    pub ensures: Vec<HirClause>,
    /// Slot holding the return value while the `ensures` clauses run.
    pub result_slot: u32,
    /// Refinement (alias index) of each parameter.
    pub param_refines: Vec<Option<u32>>,
    /// Refinement (alias index) of the return type.
    pub ret_refine: Option<u32>,
    /// `let` bindings annotated with a refined type: slot to `(alias index, annotation span)`.
    pub let_refines: BTreeMap<u32, (u32, Span)>,
    /// Wildcard `let _: R = v` bindings with a refined annotation, which keep no slot:
    /// statement span to `(alias index, annotation span)`.
    pub wildcard_refines: BTreeMap<Span, (u32, Span)>,
    /// `Type.of(x)` sites: span of the call to alias index.
    pub of_sites: BTreeMap<Span, u32>,
    /// Inlined refinement checks: for the slot each check binds as `self`, each checked
    /// alias to the alias checked just before it, whose whole chain is checked by then.
    /// The prover gives `self` that alias while proving the later predicate.
    pub chain_checks: BTreeMap<u32, BTreeMap<u32, u32>>,
}

impl HirContracts {
    /// Whether nothing would be emitted or proven for this function.
    pub fn is_empty(&self) -> bool {
        self.nested_params.is_empty()
            && self.nested_return.empty()
            && self.nested_locals.is_empty()
            && self.checked_decodes.is_empty()
            && self.prologue.is_empty()
            && self.requires.is_empty()
            && self.ensures.is_empty()
            && self.ret_refine.is_none()
            && self.param_refines.iter().all(Option::is_none)
            && self.let_refines.is_empty()
            && self.wildcard_refines.is_empty()
            && self.of_sites.is_empty()
    }
}

/// A named local binding and the source byte range in which it is in scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HirLocal {
    pub slot: u32,
    pub name: String,
    pub scope_start: u32,
    pub scope_end: u32,
}

#[derive(Debug, Clone)]
pub struct HirBlock {
    pub stmts: Vec<HirStmt>,
    pub tail: Option<Box<HirExpr>>,
    pub ty: TypeRef,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct HirLValue {
    pub root_slot: u32,
    pub steps: Vec<HirLValueStep>,
    pub ty: TypeRef,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum HirLValueStep {
    Field {
        field_idx: u32,
        field_ty: TypeRef,
        span: Span,
    },
    ListIndex {
        index: HirExpr,
        elem_ty: TypeRef,
        span: Span,
    },
    MapIndex {
        key: HirExpr,
        val_ty: TypeRef,
        span: Span,
    },
}

/// Mutating collection method applied to a mutable lvalue via COW ownership ops.
#[derive(Debug, Clone)]
pub enum HirMutOp {
    ListPush(HirExpr),
    ListPop,
    ListSet { index: HirExpr, value: HirExpr },
    MapInsert { key: HirExpr, value: HirExpr },
    MapRemove { key: HirExpr },
}

#[derive(Debug, Clone)]
pub struct HirStmt {
    pub kind: HirStmtKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum HirStmtKind {
    Let {
        slot: Option<u32>,
        value: HirExpr,
    },
    Assign {
        target: HirLValue,
        op: AssignOp,
        value: HirExpr,
    },
    ForList {
        item_slot: u32,
        list: HirExpr,
        body: HirBlock,
    },
    ForListIndexed {
        index_slot: u32,
        item_slot: u32,
        list: HirExpr,
        body: HirBlock,
    },
    ForMap {
        key_slot: u32,
        val_slot: u32,
        map: HirExpr,
        body: HirBlock,
    },
    ForRange {
        var_slot: u32,
        start: HirExpr,
        end: HirExpr,
        body: HirBlock,
    },
    ForRangeInclusive {
        var_slot: u32,
        start: HirExpr,
        end: HirExpr,
        body: HirBlock,
    },
    Assert {
        cond: HirExpr,
    },
    AssertEq {
        left: HirExpr,
        right: HirExpr,
    },
    While {
        cond: HirExpr,
        body: HirBlock,
    },
    Break,
    Continue,
    Return(Option<HirExpr>),
    Expr(HirExpr),
    /// Evaluate `message` (a `String`), discard it, and trap with `AssertionFailed`
    /// (the failure branch of `expect`).
    Fail {
        message: HirExpr,
    },
}

#[derive(Debug, Clone)]
pub struct HirMatchArm {
    pub pattern: HirPattern,
    pub guard: Option<HirExpr>,
    pub body: HirExpr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct HirPattern {
    pub kind: HirPatternKind,
    pub ty: TypeRef,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum HirPatternKind {
    Wildcard,
    Binding(u32),
    Bool(bool),
    Int(i64),
    IntRange {
        start: i64,
        end: i64,
        inclusive: bool,
    },
    String(String),
    Variant {
        type_id: TypeId,
        variant_idx: u8,
        args: Vec<HirPattern>,
    },
    Record {
        type_id: TypeId,
        fields: Vec<(u32, HirPattern)>,
    },
    Or(Vec<HirPattern>),
}

#[derive(Debug, Clone)]
pub struct HirExpr {
    pub kind: HirExprKind,
    pub ty: TypeRef,
    pub span: Span,
}

/// Inline higher-order list operation lowered directly to a snapshot loop.
#[derive(Debug, Clone)]
pub enum HirListHofKind {
    Map {
        item_slot: u32,
        body: Box<HirExpr>,
    },
    Filter {
        item_slot: u32,
        body: Box<HirExpr>,
    },
    Fold {
        init: Box<HirExpr>,
        acc_slot: u32,
        item_slot: u32,
        body: Box<HirExpr>,
    },
    Any {
        item_slot: u32,
        body: Box<HirExpr>,
    },
    All {
        item_slot: u32,
        body: Box<HirExpr>,
    },
    Find {
        item_slot: u32,
        body: Box<HirExpr>,
    },
    FlatMap {
        item_slot: u32,
        body: Box<HirExpr>,
    },
    SortByKey {
        item_slot: u32,
        body: Box<HirExpr>,
    },
    GroupBy {
        item_slot: u32,
        body: Box<HirExpr>,
    },
}

/// Inline higher-order `Option` combinator lowered directly to branch instructions.
#[derive(Debug, Clone)]
pub enum HirOptionHofKind {
    Map { val_slot: u32, body: Box<HirExpr> },
    AndThen { val_slot: u32, body: Box<HirExpr> },
    OkOr { err: Box<HirExpr> },
}

/// Inline higher-order `Result` combinator lowered directly to branch instructions.
#[derive(Debug, Clone)]
pub enum HirResultHofKind {
    Map { val_slot: u32, body: Box<HirExpr> },
    MapErr { err_slot: u32, body: Box<HirExpr> },
    AndThen { val_slot: u32, body: Box<HirExpr> },
}

#[derive(Debug, Clone)]
pub enum HirExprKind {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    FString(Vec<HirExpr>),
    Local(u32),
    List(Vec<HirExpr>),
    Map(Vec<(HirExpr, HirExpr)>),
    RecordInit {
        type_id: TypeId,
        /// Fields already reordered into declaration order; evaluate in `eval_order` if needed or directly.
        fields: Vec<HirExpr>,
        /// Declaration-order indices of the fields omitted at this constructor and filled
        /// from their declared default (ascending).
        defaulted: Vec<u32>,
    },
    RecordUpdate {
        type_id: TypeId,
        base: Box<HirExpr>,
        /// `(field_idx, value)` pairs applied in source order.
        overrides: Vec<(u32, HirExpr)>,
    },
    ListHof {
        list: Box<HirExpr>,
        kind: HirListHofKind,
    },
    OptionHof {
        opt: Box<HirExpr>,
        kind: HirOptionHofKind,
    },
    ResultHof {
        res: Box<HirExpr>,
        kind: HirResultHofKind,
    },
    JsonDecode {
        target_ty: TypeRef,
        input: Box<HirExpr>,
    },
    JsonEncode {
        value_ty: TypeRef,
        value: Box<HirExpr>,
    },
    Digest {
        value_ty: TypeRef,
        value: Box<HirExpr>,
    },
    VariantInit {
        type_id: TypeId,
        variant_idx: u8,
        args: Vec<HirExpr>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<HirExpr>,
    },
    Binary {
        op: BinOp,
        left: Box<HirExpr>,
        right: Box<HirExpr>,
    },
    FieldGet {
        target: Box<HirExpr>,
        field_idx: u32,
    },
    ListLen(Box<HirExpr>),
    ListGet {
        target: Box<HirExpr>,
        index: Box<HirExpr>,
    },
    MapLen(Box<HirExpr>),
    MapGet {
        target: Box<HirExpr>,
        key: Box<HirExpr>,
    },
    CallFn {
        func_idx: u32,
        args: Vec<HirExpr>,
    },
    CallExtern {
        extern_idx: u32,
        args: Vec<HirExpr>,
    },
    CallBuiltin {
        builtin: BuiltinId,
        args: Vec<HirExpr>,
    },
    MutMethod {
        target: HirLValue,
        op: Box<HirMutOp>,
    },
    TryOption(Box<HirExpr>),
    TryResult(Box<HirExpr>),
    If {
        cond: Box<HirExpr>,
        then_block: HirBlock,
        else_expr: Option<Box<HirExpr>>,
    },
    Match {
        scrutinee: Box<HirExpr>,
        arms: Vec<HirMatchArm>,
    },
    Block(HirBlock),
}

/// Call `f` on every expression nested anywhere in `block` (pre-order).
pub fn visit_block(block: &HirBlock, f: &mut dyn FnMut(&HirExpr)) {
    for stmt in &block.stmts {
        visit_stmt(stmt, f);
    }
    if let Some(tail) = &block.tail {
        visit_expr(tail, f);
    }
}

fn visit_place(place: &HirLValue, f: &mut dyn FnMut(&HirExpr)) {
    for step in &place.steps {
        match step {
            HirLValueStep::Field { .. } => {}
            HirLValueStep::ListIndex { index: e, .. } | HirLValueStep::MapIndex { key: e, .. } => {
                visit_expr(e, f);
            }
        }
    }
}

/// Call `f` on every expression nested anywhere in `stmt` (pre-order).
pub fn visit_stmt(stmt: &HirStmt, f: &mut dyn FnMut(&HirExpr)) {
    match &stmt.kind {
        HirStmtKind::Let { value: e, .. }
        | HirStmtKind::Expr(e)
        | HirStmtKind::Assert { cond: e }
        | HirStmtKind::Fail { message: e }
        | HirStmtKind::Return(Some(e)) => visit_expr(e, f),
        HirStmtKind::Assign { target, value, .. } => {
            visit_place(target, f);
            visit_expr(value, f);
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
            visit_expr(iter, f);
            visit_block(body, f);
        }
        HirStmtKind::ForRange {
            start, end, body, ..
        }
        | HirStmtKind::ForRangeInclusive {
            start, end, body, ..
        } => {
            visit_expr(start, f);
            visit_expr(end, f);
            visit_block(body, f);
        }
        HirStmtKind::AssertEq { left, right } => {
            visit_expr(left, f);
            visit_expr(right, f);
        }
        HirStmtKind::Break | HirStmtKind::Continue | HirStmtKind::Return(None) => {}
    }
}

/// Call `f` on `expr` and every expression nested inside it (pre-order).
#[allow(clippy::too_many_lines)]
pub fn visit_expr(expr: &HirExpr, f: &mut dyn FnMut(&HirExpr)) {
    f(expr);
    match &expr.kind {
        HirExprKind::Unit
        | HirExprKind::Bool(_)
        | HirExprKind::Int(_)
        | HirExprKind::Float(_)
        | HirExprKind::String(_)
        | HirExprKind::Local(_) => {}
        HirExprKind::FString(items)
        | HirExprKind::List(items)
        | HirExprKind::RecordInit { fields: items, .. }
        | HirExprKind::VariantInit { args: items, .. }
        | HirExprKind::CallFn { args: items, .. }
        | HirExprKind::CallExtern { args: items, .. }
        | HirExprKind::CallBuiltin { args: items, .. } => {
            for item in items {
                visit_expr(item, f);
            }
        }
        HirExprKind::Map(entries) => {
            for (k, v) in entries {
                visit_expr(k, f);
                visit_expr(v, f);
            }
        }
        HirExprKind::Unary { expr: inner, .. }
        | HirExprKind::FieldGet { target: inner, .. }
        | HirExprKind::ListLen(inner)
        | HirExprKind::MapLen(inner)
        | HirExprKind::TryOption(inner)
        | HirExprKind::TryResult(inner)
        | HirExprKind::JsonDecode { input: inner, .. }
        | HirExprKind::JsonEncode { value: inner, .. }
        | HirExprKind::Digest { value: inner, .. } => visit_expr(inner, f),
        HirExprKind::Binary { left, right, .. }
        | HirExprKind::ListGet {
            target: left,
            index: right,
        }
        | HirExprKind::MapGet {
            target: left,
            key: right,
        } => {
            visit_expr(left, f);
            visit_expr(right, f);
        }
        HirExprKind::MutMethod { target, op } => {
            visit_place(target, f);
            match &**op {
                HirMutOp::ListPush(value) | HirMutOp::MapRemove { key: value } => {
                    visit_expr(value, f);
                }
                HirMutOp::ListPop => {}
                HirMutOp::ListSet { index: a, value: b }
                | HirMutOp::MapInsert { key: a, value: b } => {
                    visit_expr(a, f);
                    visit_expr(b, f);
                }
            }
        }
        HirExprKind::If {
            cond,
            then_block,
            else_expr,
        } => {
            visit_expr(cond, f);
            visit_block(then_block, f);
            if let Some(e) = else_expr {
                visit_expr(e, f);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            visit_expr(scrutinee, f);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    visit_expr(guard, f);
                }
                visit_expr(&arm.body, f);
            }
        }
        HirExprKind::Block(block) => visit_block(block, f),
        HirExprKind::RecordUpdate {
            base, overrides, ..
        } => {
            visit_expr(base, f);
            for (_, value) in overrides {
                visit_expr(value, f);
            }
        }
        HirExprKind::ListHof { list, kind } => {
            visit_expr(list, f);
            match kind {
                HirListHofKind::Fold { init, body, .. } => {
                    visit_expr(init, f);
                    visit_expr(body, f);
                }
                HirListHofKind::Map { body, .. }
                | HirListHofKind::Filter { body, .. }
                | HirListHofKind::Any { body, .. }
                | HirListHofKind::All { body, .. }
                | HirListHofKind::Find { body, .. }
                | HirListHofKind::FlatMap { body, .. }
                | HirListHofKind::SortByKey { body, .. }
                | HirListHofKind::GroupBy { body, .. } => visit_expr(body, f),
            }
        }
        HirExprKind::OptionHof { opt, kind } => {
            visit_expr(opt, f);
            match kind {
                HirOptionHofKind::Map { body, .. } | HirOptionHofKind::AndThen { body, .. } => {
                    visit_expr(body, f);
                }
                HirOptionHofKind::OkOr { err } => visit_expr(err, f),
            }
        }
        HirExprKind::ResultHof { res, kind } => {
            visit_expr(res, f);
            match kind {
                HirResultHofKind::Map { body, .. }
                | HirResultHofKind::MapErr { body, .. }
                | HirResultHofKind::AndThen { body, .. } => visit_expr(body, f),
            }
        }
    }
}

/// One direct call edge from a function to another internal function or host extern,
/// preserving the earliest source call-site span for multi-span diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallEdge {
    pub target: u32,
    pub span: Span,
}

/// Direct internal-function and extern call edges from `func`, sorted and deduplicated by
/// target while preserving the first (source-order) call-site span for each target.
pub fn direct_call_edges(func: &HirFn) -> (Vec<CallEdge>, Vec<CallEdge>) {
    let mut fns: alloc::collections::BTreeMap<u32, Span> = alloc::collections::BTreeMap::new();
    let mut externs: alloc::collections::BTreeMap<u32, Span> = alloc::collections::BTreeMap::new();
    let mut record = |e: &HirExpr| match &e.kind {
        HirExprKind::CallFn { func_idx, .. } => {
            fns.entry(*func_idx).or_insert(e.span);
        }
        HirExprKind::CallExtern { extern_idx, .. } => {
            externs.entry(*extern_idx).or_insert(e.span);
        }
        _ => {}
    };
    if let Some(contracts) = &func.contracts {
        for clause in contracts.prologue.iter().chain(&contracts.ensures) {
            visit_expr(&clause.cond, &mut record);
        }
    }
    visit_block(&func.body, &mut record);
    let fn_edges = fns
        .into_iter()
        .map(|(target, span)| CallEdge { target, span })
        .collect();
    let ext_edges = externs
        .into_iter()
        .map(|(target, span)| CallEdge { target, span })
        .collect();
    (fn_edges, ext_edges)
}

/// Indices of the internal functions and externs called directly by `func`.
pub fn direct_calls(func: &HirFn) -> (Vec<u32>, Vec<u32>) {
    let (fn_edges, ext_edges) = direct_call_edges(func);
    (
        fn_edges.into_iter().map(|e| e.target).collect(),
        ext_edges.into_iter().map(|e| e.target).collect(),
    )
}

/// Value of a constant HIR expression, computed without running the VM.
///
/// Literals (optionally negated), list and map literals, enum/`Option`/`Result` variants,
/// and record constructors whose parts are all constant evaluate to the [`HostValue`] the
/// VM would hand a host; anything else (including duplicate map keys) yields `None`.
pub fn const_host_value(expr: &HirExpr, types: &TypeTable) -> Option<HostValue> {
    constant_value::<false>(expr, types)
}

// Debug metadata deliberately declines duplicate map keys. Strict defaults
// must match source constructors even for maps nested inside other values.
#[cfg(feature = "config")]
pub(crate) fn config_default(expr: &HirExpr, types: &TypeTable) -> Option<HostValue> {
    constant_value::<true>(expr, types)
}

fn constant_value<const LAST_WINS: bool>(expr: &HirExpr, types: &TypeTable) -> Option<HostValue> {
    match &expr.kind {
        HirExprKind::Unit => Some(HostValue::Unit),
        HirExprKind::Bool(b) => Some(HostValue::Bool(*b)),
        HirExprKind::Int(n) => Some(HostValue::Int(*n)),
        HirExprKind::Float(f) => Some(HostValue::Float(*f)),
        HirExprKind::String(s) => Some(HostValue::String(s.clone())),
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner,
        } => match constant_value::<LAST_WINS>(inner, types)? {
            HostValue::Int(n) => n.checked_neg().map(HostValue::Int),
            HostValue::Float(f) => Some(HostValue::Float(-f)),
            _ => None,
        },
        HirExprKind::List(items) => items
            .iter()
            .map(|item| constant_value::<LAST_WINS>(item, types))
            .collect::<Option<Vec<_>>>()
            .map(HostValue::List),
        HirExprKind::Map(entries) => {
            let mut out: Vec<(MapKey, HostValue)> = Vec::with_capacity(entries.len());
            for (key, value) in entries {
                let key = match constant_value::<LAST_WINS>(key, types)? {
                    HostValue::Int(n) => MapKey::Int(n),
                    HostValue::String(s) => MapKey::String(s),
                    _ => return None,
                };
                out.push((key, constant_value::<LAST_WINS>(value, types)?));
            }
            out.sort_by(|a, b| a.0.cmp(&b.0));
            if LAST_WINS {
                // A source map literal overwrites earlier writes in source order.
                // Stable sorting puts the final write last within each group.
                out.dedup_by(|later, first| {
                    if later.0 != first.0 {
                        return false;
                    }
                    core::mem::swap(&mut first.1, &mut later.1);
                    true
                });
                return Some(HostValue::Map(out));
            }
            let unique = out.windows(2).all(|w| match w {
                [a, b] => a.0 != b.0,
                _ => true,
            });
            unique.then_some(HostValue::Map(out))
        }
        HirExprKind::VariantInit {
            type_id,
            variant_idx,
            args,
        } => {
            let (type_name, variant_name) = variant_names(*type_id, *variant_idx, types)?;
            let fields = args
                .iter()
                .map(|arg| constant_value::<LAST_WINS>(arg, types))
                .collect::<Option<Vec<_>>>()?;
            Some(HostValue::Variant {
                type_name,
                variant_name,
                fields,
            })
        }
        HirExprKind::RecordInit {
            type_id, fields, ..
        } => {
            let Some(TypeDef::Record { name, .. }) = types.get(*type_id) else {
                return None;
            };
            let fields = fields
                .iter()
                .map(|field| constant_value::<LAST_WINS>(field, types))
                .collect::<Option<Vec<_>>>()?;
            Some(HostValue::Record {
                type_name: name.clone(),
                fields,
            })
        }
        HirExprKind::Block(block) if block.stmts.is_empty() => {
            constant_value::<LAST_WINS>(block.tail.as_deref()?, types)
        }
        _ => None,
    }
}

/// `(type name, variant name)` as the VM reports them to hosts.
fn variant_names(type_id: TypeId, variant_idx: u8, types: &TypeTable) -> Option<(String, String)> {
    let builtin = |ty: &str, names: [&str; 2]| {
        names
            .get(usize::from(variant_idx))
            .map(|v| (String::from(ty), String::from(*v)))
    };
    if type_id == OPTION_TYPE_ID {
        return builtin("Option", ["None", "Some"]);
    }
    if type_id == RESULT_TYPE_ID {
        return builtin("Result", ["Ok", "Err"]);
    }
    match types.get(type_id)? {
        TypeDef::Enum { name, variants } => variants
            .get(usize::from(variant_idx))
            .map(|v| (name.clone(), v.name.clone())),
        TypeDef::Record { .. } => None,
    }
}
