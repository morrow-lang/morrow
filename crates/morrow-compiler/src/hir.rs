use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use morrow_bytecode::BuiltinId;
use morrow_core::{ExternSig, FnSig, Span, TypeId, TypeRef, TypeTable};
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
