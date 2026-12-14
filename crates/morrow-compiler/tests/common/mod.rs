//! Shared helpers for compiler integration tests: AST builders, an independent
//! bytecode stack verifier, and a small reference interpreter for emitted programs.
//!
//! The parser is not wired into this crate's tests, so programs are built as ASTs.
//!
//! This is test-only harness code: assertions, panics, and direct indexing are the point,
//! so the production restriction lints are relaxed for the whole module.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::panic_in_result_fn,
    clippy::use_self,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::redundant_clone,
    clippy::manual_assert,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::missing_const_for_fn,
    clippy::must_use_candidate,
    clippy::needless_pass_by_value,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::option_if_let_else
)]

use std::collections::BTreeMap;

use morrow_bytecode::{BuiltinId, ConstValue, Op, Program, decode_inst, unpack_variant};
use morrow_compiler::check::{check_parsed_modules, check_parsed_modules_with_options};
use morrow_compiler::emit::emit;
use morrow_compiler::{CompileOptions, HirProgram};
use morrow_core::{
    CompileLimits, Diagnostic, Severity, SourceId, SourceSet, Span, TrapKind, TypeDef, TypeId,
};
use morrow_syntax::{
    AssignOp, BinOp, Block, ConstDecl, ConstLit, EnumDecl, Expr, ExprKind, ExternFnDecl, FieldDecl,
    FnDecl, ImportDecl, Item, LValue, LValueStep, MatchArm, MockDecl, Module, Param, Pattern,
    PatternKind, RecordDecl, RecordUpdateExpr, Stmt, StmtKind, StringPart, TestDecl, TypeExpr,
    TypeExprKind, UnaryOp, VariantDecl,
};

// ----- AST builders --------------------------------------------------------------------------

pub fn sp() -> Span {
    Span::new(SourceId(0), 0, 0)
}

pub fn ex(kind: ExprKind) -> Expr {
    Expr { kind, span: sp() }
}

pub fn int(n: i64) -> Expr {
    ex(ExprKind::Int(n))
}
pub fn flt(f: f64) -> Expr {
    ex(ExprKind::Float(f))
}
pub fn st(s: &str) -> Expr {
    ex(ExprKind::String(s.to_owned()))
}
pub fn bl(b: bool) -> Expr {
    ex(ExprKind::Bool(b))
}
pub fn unit() -> Expr {
    ex(ExprKind::Unit)
}
pub fn id(name: &str) -> Expr {
    ex(ExprKind::Ident(name.to_owned()))
}
pub fn bin(op: BinOp, l: Expr, r: Expr) -> Expr {
    ex(ExprKind::Binary {
        op,
        left: Box::new(l),
        right: Box::new(r),
    })
}
pub fn add(l: Expr, r: Expr) -> Expr {
    bin(BinOp::Add, l, r)
}
pub fn neg(e: Expr) -> Expr {
    ex(ExprKind::Unary {
        op: UnaryOp::Neg,
        expr: Box::new(e),
    })
}
pub fn not(e: Expr) -> Expr {
    ex(ExprKind::Unary {
        op: UnaryOp::Not,
        expr: Box::new(e),
    })
}
pub fn call(name: &str, args: Vec<Expr>) -> Expr {
    ex(ExprKind::Call {
        callee: Box::new(id(name)),
        args,
    })
}
pub fn mcall(module: &str, name: &str, args: Vec<Expr>) -> Expr {
    ex(ExprKind::Call {
        callee: Box::new(fld(id(module), name)),
        args,
    })
}
pub fn meth(recv: Expr, method: &str, args: Vec<Expr>) -> Expr {
    ex(ExprKind::MethodCall {
        receiver: Box::new(recv),
        method: method.to_owned(),
        method_span: sp(),
        args,
    })
}
pub fn fld(target: Expr, field: &str) -> Expr {
    ex(ExprKind::Field {
        target: Box::new(target),
        field: field.to_owned(),
        field_span: sp(),
    })
}
pub fn idx(target: Expr, index: Expr) -> Expr {
    ex(ExprKind::Index {
        target: Box::new(target),
        index: Box::new(index),
    })
}
pub fn rec(name: &str, fields: Vec<(&str, Expr)>) -> Expr {
    rec_in(None, name, fields)
}
pub fn rec_in(module: Option<&str>, name: &str, fields: Vec<(&str, Expr)>) -> Expr {
    ex(ExprKind::RecordInit {
        module: module.map(str::to_owned),
        name: name.to_owned(),
        fields: fields
            .into_iter()
            .map(|(n, e)| (n.to_owned(), e, sp()))
            .collect(),
    })
}
pub fn vpath(module: Option<&str>, enum_name: &str, variant: &str) -> Expr {
    ex(ExprKind::VariantPath {
        module: module.map(str::to_owned),
        enum_name: enum_name.to_owned(),
        variant_name: variant.to_owned(),
    })
}
pub fn vcall(module: Option<&str>, enum_name: &str, variant: &str, args: Vec<Expr>) -> Expr {
    ex(ExprKind::Call {
        callee: Box::new(vpath(module, enum_name, variant)),
        args,
    })
}
pub fn some(e: Expr) -> Expr {
    call("Some", vec![e])
}
pub fn none() -> Expr {
    id("None")
}
pub fn ok(e: Expr) -> Expr {
    call("Ok", vec![e])
}
pub fn err(e: Expr) -> Expr {
    call("Err", vec![e])
}
pub fn try_(e: Expr) -> Expr {
    ex(ExprKind::Try(Box::new(e)))
}
pub fn list(items: Vec<Expr>) -> Expr {
    ex(ExprKind::List(items))
}
pub fn map(entries: Vec<(Expr, Expr)>) -> Expr {
    ex(ExprKind::Map(entries))
}
pub fn if_(cond: Expr, then: Block, els: Option<Expr>) -> Expr {
    ex(ExprKind::If {
        cond: Box::new(cond),
        then_block: then,
        else_expr: els.map(Box::new),
    })
}
pub fn match_(scrutinee: Expr, arms: Vec<(Pattern, Expr)>) -> Expr {
    ex(ExprKind::Match {
        scrutinee: Box::new(scrutinee),
        arms: arms
            .into_iter()
            .map(|(pattern, body)| MatchArm {
                pattern,
                guard: None,
                body,
                span: sp(),
            })
            .collect(),
    })
}
pub fn blk(stmts: Vec<Stmt>, tail: Option<Expr>) -> Block {
    Block {
        stmts,
        tail: tail.map(Box::new),
        span: sp(),
    }
}
pub fn tail(e: Expr) -> Block {
    blk(vec![], Some(e))
}
pub fn bexpr(stmts: Vec<Stmt>, tail: Option<Expr>) -> Expr {
    ex(ExprKind::Block(blk(stmts, tail)))
}
pub fn fstr(parts: Vec<StringPart>) -> Expr {
    ex(ExprKind::FString(parts))
}
pub fn lit_part(s: &str) -> StringPart {
    StringPart::Literal(s.to_owned())
}
pub fn expr_part(e: Expr) -> StringPart {
    StringPart::Expr(e)
}
pub fn range(lo: Expr, hi: Expr) -> Expr {
    bin(BinOp::Range, lo, hi)
}

fn stmt(kind: StmtKind) -> Stmt {
    Stmt { kind, span: sp() }
}
fn let_full(mutable: bool, name: &str, ty: Option<TypeExpr>, value: Expr) -> Stmt {
    stmt(StmtKind::Let {
        mutable,
        name: name.to_owned(),
        ty,
        value,
    })
}
pub fn let_(name: &str, value: Expr) -> Stmt {
    let_full(false, name, None, value)
}
pub fn let_mut(name: &str, value: Expr) -> Stmt {
    let_full(true, name, None, value)
}
pub fn let_ty(name: &str, ty: TypeExpr, value: Expr) -> Stmt {
    let_full(false, name, Some(ty), value)
}
pub fn let_mut_ty(name: &str, ty: TypeExpr, value: Expr) -> Stmt {
    let_full(true, name, Some(ty), value)
}
pub fn sf(name: &str) -> LValueStep {
    LValueStep::Field {
        name: name.to_owned(),
        span: sp(),
    }
}
pub fn si(index: Expr) -> LValueStep {
    LValueStep::Index { index, span: sp() }
}
pub fn set_op(root: &str, steps: Vec<LValueStep>, op: AssignOp, value: Expr) -> Stmt {
    stmt(StmtKind::Assign {
        target: LValue {
            root: root.to_owned(),
            root_span: sp(),
            steps,
            span: sp(),
        },
        op,
        value,
    })
}
pub fn set(root: &str, steps: Vec<LValueStep>, value: Expr) -> Stmt {
    set_op(root, steps, AssignOp::Assign, value)
}
pub fn for_(var: &str, iter: Expr, body: Block) -> Stmt {
    stmt(StmtKind::For {
        var: var.to_owned(),
        var2: None,
        iter,
        body,
    })
}
pub fn for2(k: &str, v: &str, iter: Expr, body: Block) -> Stmt {
    stmt(StmtKind::For {
        var: k.to_owned(),
        var2: Some(v.to_owned()),
        iter,
        body,
    })
}
pub fn while_(cond: Expr, body: Block) -> Stmt {
    stmt(StmtKind::While { cond, body })
}
pub fn brk() -> Stmt {
    stmt(StmtKind::Break)
}
pub fn cont() -> Stmt {
    stmt(StmtKind::Continue)
}
pub fn ret(value: Option<Expr>) -> Stmt {
    stmt(StmtKind::Return(value))
}
pub fn es(e: Expr) -> Stmt {
    stmt(StmtKind::Expr(e))
}

pub fn ty(name: &str) -> TypeExpr {
    TypeExpr {
        kind: TypeExprKind::Named {
            module: None,
            name: name.to_owned(),
        },
        span: sp(),
    }
}
pub fn ty_in(module: &str, name: &str) -> TypeExpr {
    TypeExpr {
        kind: TypeExprKind::Named {
            module: Some(module.to_owned()),
            name: name.to_owned(),
        },
        span: sp(),
    }
}
pub fn t_list(t: TypeExpr) -> TypeExpr {
    TypeExpr {
        kind: TypeExprKind::List(Box::new(t)),
        span: sp(),
    }
}
pub fn t_map(k: TypeExpr, v: TypeExpr) -> TypeExpr {
    TypeExpr {
        kind: TypeExprKind::Map(Box::new(k), Box::new(v)),
        span: sp(),
    }
}
pub fn t_opt(t: TypeExpr) -> TypeExpr {
    TypeExpr {
        kind: TypeExprKind::Option(Box::new(t)),
        span: sp(),
    }
}
pub fn t_res(t: TypeExpr, e: TypeExpr) -> TypeExpr {
    TypeExpr {
        kind: TypeExprKind::Result(Box::new(t), Box::new(e)),
        span: sp(),
    }
}

fn pat(kind: PatternKind) -> Pattern {
    Pattern { kind, span: sp() }
}
pub fn p_wild() -> Pattern {
    pat(PatternKind::Wildcard)
}
pub fn p_bind(name: &str) -> Pattern {
    pat(PatternKind::Binding(name.to_owned()))
}
pub fn p_int(n: i64) -> Pattern {
    pat(PatternKind::Int(n))
}
pub fn p_str(s: &str) -> Pattern {
    pat(PatternKind::String(s.to_owned()))
}
pub fn p_bool(b: bool) -> Pattern {
    pat(PatternKind::Bool(b))
}
fn p_prelude(name: &str, args: Vec<Pattern>) -> Pattern {
    pat(PatternKind::Variant {
        module: None,
        enum_name: None,
        variant_name: name.to_owned(),
        args,
    })
}
pub fn p_some(p: Pattern) -> Pattern {
    p_prelude("Some", vec![p])
}
pub fn p_none() -> Pattern {
    p_prelude("None", vec![])
}
pub fn p_ok(p: Pattern) -> Pattern {
    p_prelude("Ok", vec![p])
}
pub fn p_err(p: Pattern) -> Pattern {
    p_prelude("Err", vec![p])
}
pub fn p_var(module: Option<&str>, enum_name: &str, variant: &str, args: Vec<Pattern>) -> Pattern {
    pat(PatternKind::Variant {
        module: module.map(str::to_owned),
        enum_name: Some(enum_name.to_owned()),
        variant_name: variant.to_owned(),
        args,
    })
}

fn params(ps: Vec<(&str, TypeExpr)>) -> Vec<Param> {
    ps.into_iter()
        .map(|(name, ty)| Param {
            name: name.to_owned(),
            ty,
            span: sp(),
        })
        .collect()
}
pub fn func_vis(
    is_pub: bool,
    name: &str,
    ps: Vec<(&str, TypeExpr)>,
    ret: Option<TypeExpr>,
    body: Block,
) -> Item {
    Item::Fn(FnDecl {
        is_pub,
        name: name.to_owned(),
        type_params: Vec::new(),
        params: params(ps),
        ret_ty: ret,
        caps: None,
        contracts: Vec::new(),
        body,
        span: sp(),
    })
}
pub fn func(name: &str, ps: Vec<(&str, TypeExpr)>, ret: Option<TypeExpr>, body: Block) -> Item {
    func_vis(false, name, ps, ret, body)
}
pub fn pub_func(name: &str, ps: Vec<(&str, TypeExpr)>, ret: Option<TypeExpr>, body: Block) -> Item {
    func_vis(true, name, ps, ret, body)
}
pub fn extern_(is_pub: bool, name: &str, ps: Vec<(&str, TypeExpr)>, ret: Option<TypeExpr>) -> Item {
    Item::ExternFn(ExternFnDecl {
        is_pub,
        name: name.to_owned(),
        params: params(ps),
        ret_ty: ret,
        contracts: Vec::new(),
        span: sp(),
    })
}
pub fn record(is_pub: bool, name: &str, fields: Vec<(&str, TypeExpr)>) -> Item {
    Item::Record(RecordDecl {
        is_pub,
        name: name.to_owned(),
        fields: fields
            .into_iter()
            .map(|(n, ty)| FieldDecl {
                name: n.to_owned(),
                ty,
                default: None,
                span: sp(),
            })
            .collect(),
        span: sp(),
    })
}
pub fn enum_(is_pub: bool, name: &str, variants: Vec<(&str, Vec<TypeExpr>)>) -> Item {
    Item::Enum(EnumDecl {
        is_pub,
        name: name.to_owned(),
        variants: variants
            .into_iter()
            .map(|(n, payload)| VariantDecl {
                name: n.to_owned(),
                payload,
                span: sp(),
            })
            .collect(),
        span: sp(),
    })
}
pub fn import(name: &str) -> Item {
    Item::Import(ImportDecl {
        path: name
            .split('.')
            .map(|seg| morrow_syntax::Ident {
                name: seg.to_owned(),
                span: sp(),
            })
            .collect(),
        alias: None,
        items: Vec::new(),
        span: sp(),
    })
}
pub fn const_(is_pub: bool, name: &str, ty: Option<TypeExpr>, value: ConstLit) -> Item {
    Item::Const(ConstDecl {
        is_pub,
        name: name.to_owned(),
        ty,
        value,
        span: sp(),
    })
}
pub fn module(items: Vec<Item>) -> Module {
    Module { items, span: sp() }
}

// ----- v0.2 AST builders ---------------------------------------------------------------------

/// `|a, b| body` with unannotated parameters.
pub fn lam(params: &[&str], body: Expr) -> Expr {
    lam_ty(params.iter().map(|p| (*p, None)).collect(), body)
}
/// `|a: T, b| body` with optional parameter annotations.
pub fn lam_ty(params: Vec<(&str, Option<TypeExpr>)>, body: Expr) -> Expr {
    ex(ExprKind::Lambda {
        params: params
            .into_iter()
            .map(|(n, t)| (n.to_owned(), t, sp()))
            .collect(),
        body: Box::new(body),
    })
}
pub fn pipe(left: Expr, right: Expr) -> Expr {
    ex(ExprKind::Pipe {
        left: Box::new(left),
        right: Box::new(right),
    })
}
pub fn rec_update(name: &str, base: Expr, fields: Vec<(&str, Expr)>) -> Expr {
    ex(ExprKind::RecordUpdate(Box::new(RecordUpdateExpr {
        module: None,
        name: name.to_owned(),
        base: Box::new(base),
        fields: fields
            .into_iter()
            .map(|(n, e)| (n.to_owned(), e, sp()))
            .collect(),
    })))
}
pub fn if_let(pattern: Pattern, value: Expr, then: Block, els: Option<Expr>) -> Expr {
    ex(ExprKind::IfLet {
        pattern: Box::new(pattern),
        value: Box::new(value),
        then_block: Box::new(then),
        else_expr: els.map(Box::new),
    })
}
pub fn let_else(pattern: Pattern, value: Expr, els: Block) -> Stmt {
    stmt(StmtKind::LetElse {
        pattern: Box::new(pattern),
        value: Box::new(value),
        else_block: Box::new(els),
    })
}
/// `match` with optional guards: `(pattern, guard, body)`.
pub fn match_g(scrutinee: Expr, arms: Vec<(Pattern, Option<Expr>, Expr)>) -> Expr {
    ex(ExprKind::Match {
        scrutinee: Box::new(scrutinee),
        arms: arms
            .into_iter()
            .map(|(pattern, guard, body)| MatchArm {
                pattern,
                guard,
                body,
                span: sp(),
            })
            .collect(),
    })
}
pub fn p_or(alts: Vec<Pattern>) -> Pattern {
    pat(PatternKind::Or(alts))
}
pub fn p_rec(name: &str, fields: Vec<(&str, Pattern)>, has_rest: bool) -> Pattern {
    pat(PatternKind::Record {
        module: None,
        name: name.to_owned(),
        fields: fields
            .into_iter()
            .map(|(n, p)| (n.to_owned(), p, sp()))
            .collect(),
        has_rest,
    })
}
pub fn range_incl(lo: Expr, hi: Expr) -> Expr {
    bin(BinOp::RangeInclusive, lo, hi)
}
/// Record whose fields may declare default literals.
pub fn record_defaults(
    is_pub: bool,
    name: &str,
    fields: Vec<(&str, TypeExpr, Option<ConstLit>)>,
) -> Item {
    record_default_exprs(
        is_pub,
        name,
        fields
            .into_iter()
            .map(|(n, ty, lit)| (n, ty, lit.map(const_lit_expr)))
            .collect(),
    )
}
/// Expression form of a scalar literal (field defaults are expressions).
pub fn const_lit_expr(lit: ConstLit) -> Expr {
    let kind = match lit {
        ConstLit::Unit => ExprKind::Unit,
        ConstLit::Bool(b) => ExprKind::Bool(b),
        ConstLit::Int(n) => ExprKind::Int(n),
        ConstLit::Float(f) => ExprKind::Float(f),
        ConstLit::String(s) => ExprKind::String(s),
        ConstLit::StringList(items) => ExprKind::List(
            items
                .into_iter()
                .map(|i| Expr {
                    kind: ExprKind::String(i.value),
                    span: sp(),
                })
                .collect(),
        ),
        ConstLit::List(items) => {
            ExprKind::List(items.into_iter().map(|i| const_lit_expr(i.value)).collect())
        }
        ConstLit::Map(entries) => ExprKind::Map(
            entries
                .into_iter()
                .map(|(k, v)| (const_lit_expr(k.value), const_lit_expr(v.value)))
                .collect(),
        ),
    };
    Expr { kind, span: sp() }
}
/// Record whose fields may declare default expressions.
pub fn record_default_exprs(
    is_pub: bool,
    name: &str,
    fields: Vec<(&str, TypeExpr, Option<Expr>)>,
) -> Item {
    Item::Record(RecordDecl {
        is_pub,
        name: name.to_owned(),
        fields: fields
            .into_iter()
            .map(|(n, ty, default)| FieldDecl {
                name: n.to_owned(),
                ty,
                default,
                span: sp(),
            })
            .collect(),
        span: sp(),
    })
}
pub fn test_item(name: &str, mocks: Vec<MockDecl>, body: Block) -> Item {
    Item::Test(TestDecl {
        name: name.to_owned(),
        params: Vec::new(),
        mocks,
        body,
        span: sp(),
    })
}
pub fn mock(
    module: Option<&str>,
    name: &str,
    params: Vec<(&str, Option<TypeExpr>)>,
    body: Expr,
) -> MockDecl {
    MockDecl {
        module: module.map(str::to_owned),
        name: name.to_owned(),
        params: params
            .into_iter()
            .map(|(n, t)| (n.to_owned(), t, sp()))
            .collect(),
        body,
        span: sp(),
    }
}

// ----- compile helpers -----------------------------------------------------------------------

pub fn check_mods(mods: &[(&str, Module)], root: &str) -> (Option<HirProgram>, Vec<Diagnostic>) {
    let refs: Vec<(SourceId, &str, &Module)> = mods
        .iter()
        .enumerate()
        .map(|(i, (name, m))| (SourceId(u32::try_from(i).unwrap()), *name, m))
        .collect();
    let mut diags = Vec::new();
    let hir = check_parsed_modules(&refs, root, &CompileLimits::default(), &mut diags);
    (hir, diags)
}

/// Check with explicit `include_tests`.
pub fn check_mods_opts(
    mods: &[(&str, Module)],
    root: &str,
    include_tests: bool,
) -> (Option<HirProgram>, Vec<Diagnostic>) {
    let refs: Vec<(SourceId, &str, &Module)> = mods
        .iter()
        .enumerate()
        .map(|(i, (name, m))| (SourceId(u32::try_from(i).unwrap()), *name, m))
        .collect();
    let mut diags = Vec::new();
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    let hir = check_parsed_modules_with_options(&refs, root, &options, &mut diags);
    (hir, diags)
}

/// Check and emit with `include_tests`; panics on errors, verifies the emitted bytecode
/// (independent verifier and `morrow_bytecode::validate`).
#[track_caller]
pub fn compile_opts(mods: &[(&str, Module)], root: &str, include_tests: bool) -> Program {
    let (hir, diags) = check_mods_opts(mods, root, include_tests);
    let errors = error_codes(&diags);
    assert!(errors.is_empty(), "unexpected errors: {diags:#?}");
    let hir = hir.expect("checking succeeded");
    let program = emit(&hir, &source_set(mods));
    verify(&program);
    program
}

/// Compile `main` with its `test` blocks included.
#[track_caller]
pub fn compile_tests(items: Vec<Item>) -> Program {
    compile_opts(&[("main", module(items))], "main", true)
}

/// Assert that checking `main` with tests included reports `code`.
#[track_caller]
pub fn expect_test_error(items: Vec<Item>, code: &str) -> Vec<Diagnostic> {
    let (hir, diags) = check_mods_opts(&[("main", module(items))], "main", true);
    let codes = error_codes(&diags);
    assert!(
        codes.contains(&code),
        "expected {code}, got {codes:?}: {diags:#?}"
    );
    assert!(hir.is_none(), "checking must fail when errors are reported");
    diags
}

pub fn error_codes(diags: &[Diagnostic]) -> Vec<&'static str> {
    diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code)
        .collect()
}

pub fn warning_codes(diags: &[Diagnostic]) -> Vec<&'static str> {
    diags
        .iter()
        .filter(|d| d.severity == Severity::Warning)
        .map(|d| d.code)
        .collect()
}

/// Assert that checking fails and reports `code` among its errors.
#[track_caller]
pub fn expect_error(mods: &[(&str, Module)], root: &str, code: &str) -> Vec<Diagnostic> {
    let (hir, diags) = check_mods(mods, root);
    let codes = error_codes(&diags);
    assert!(
        codes.contains(&code),
        "expected {code}, got {codes:?}: {diags:#?}"
    );
    assert!(hir.is_none(), "checking must fail when errors are reported");
    diags
}

#[track_caller]
pub fn expect_main_error(items: Vec<Item>, code: &str) -> Vec<Diagnostic> {
    expect_error(&[("main", module(items))], "main", code)
}

pub fn source_set(mods: &[(&str, Module)]) -> SourceSet {
    let mut sources = SourceSet::new();
    for (name, _) in mods {
        sources.add(*name, "").unwrap();
    }
    sources
}

/// Check and emit; panics on any error and verifies the emitted bytecode.
#[track_caller]
pub fn compile(mods: &[(&str, Module)], root: &str) -> Program {
    let (hir, diags) = check_mods(mods, root);
    let errors = error_codes(&diags);
    assert!(errors.is_empty(), "unexpected errors: {diags:#?}");
    let hir = hir.expect("checking succeeded");
    let program = emit(&hir, &source_set(mods));
    verify(&program);
    program
}

#[track_caller]
pub fn compile_main(items: Vec<Item>) -> Program {
    compile(&[("main", module(items))], "main")
}

// ----- independent stack verifier ------------------------------------------------------------

fn variant_arity(program: &Program, type_id: u16, variant: u8) -> u32 {
    match (type_id, variant) {
        (0, 0) => 0,
        (0 | 1, _) => 1,
        _ => match program.types.get(TypeId(type_id)) {
            Some(TypeDef::Enum { variants, .. }) => {
                u32::try_from(variants[usize::from(variant)].payload.len()).unwrap()
            }
            other => panic!("MakeVariant on non-enum type {type_id}: {other:?}"),
        },
    }
}

fn record_arity(program: &Program, type_id: u32) -> u32 {
    match program.types.get(TypeId(u16::try_from(type_id).unwrap())) {
        Some(TypeDef::Record { fields, .. }) => u32::try_from(fields.len()).unwrap(),
        other => panic!("MakeRecord on non-record type {type_id}: {other:?}"),
    }
}

fn stack_effect(program: &Program, op: Op, operand: u32) -> (u32, u32) {
    let n = |len: usize| u32::try_from(len).unwrap();
    match op {
        Op::Nop | Op::Jump | Op::Trap => (0, 0),
        Op::Unit | Op::True | Op::False | Op::Const | Op::Load | Op::Take => (0, 1),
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
        Op::Concat | Op::MakeList => (operand, 1),
        Op::MakeMap => (operand * 2, 1),
        Op::MakeRecord => (record_arity(program, operand), 1),
        Op::MakeVariant => {
            let (ty, v) = unpack_variant(operand).unwrap();
            (variant_arity(program, ty, v), 1)
        }
        Op::Call => (n(program.funcs[operand as usize].sig.params.len()), 1),
        Op::CallHost => (n(program.externs[operand as usize].sig.params.len()), 1),
        Op::Builtin => (BuiltinId::from_id(operand).unwrap().arity(), 1),
    }
}

/// Abstract interpretation of every function: jump targets, slot and constant bounds,
/// consistent stack heights at joins, no fallthrough past the end, exact `max_stack`,
/// exactly one value on the stack at `Ret`, and no unreachable instructions.
pub fn verify(program: &Program) {
    for (fi, func) in program.funcs.iter().enumerate() {
        let start = func.code_start as usize;
        let len = func.code_len as usize;
        assert!(len > 0, "function {} has no code", func.name);
        let code: Vec<(Op, u32)> = program.code[start..start + len]
            .iter()
            .map(|w| decode_inst(*w).unwrap())
            .collect();
        let mut heights: Vec<Option<u32>> = vec![None; len];
        let mut work = vec![(0usize, 0u32)];
        let mut max = 0u32;
        while let Some((pc, h)) = work.pop() {
            assert!(
                pc < len,
                "{}: control falls off the end at pc {pc}",
                func.name
            );
            if let Some(prev) = heights[pc] {
                assert_eq!(
                    prev, h,
                    "{}: inconsistent stack height at pc {pc}",
                    func.name
                );
                continue;
            }
            heights[pc] = Some(h);
            let (op, operand) = code[pc];
            match op {
                Op::Load | Op::Store | Op::Take => assert!(
                    operand < func.local_count,
                    "{}: slot {operand} out of range at pc {pc}",
                    func.name
                ),
                Op::Const => assert!((operand as usize) < program.consts.len()),
                Op::Jump | Op::JumpIfFalse | Op::JumpIfTrue => {
                    assert!((operand as usize) < len, "{}: bad jump target", func.name);
                }
                _ => {}
            }
            let (pops, pushes) = stack_effect(program, op, operand);
            assert!(
                h >= pops,
                "{}: stack underflow at pc {pc} ({op:?}, height {h})",
                func.name
            );
            let next = h - pops + pushes;
            max = max.max(next);
            assert!(next <= func.max_stack, "{}: exceeds max_stack", func.name);
            match op {
                Op::Ret => assert_eq!(h, 1, "{}: Ret with height {h} at pc {pc}", func.name),
                Op::Trap => {}
                Op::Jump => work.push((operand as usize, next)),
                Op::JumpIfFalse | Op::JumpIfTrue => {
                    work.push((operand as usize, next));
                    work.push((pc + 1, next));
                }
                _ => work.push((pc + 1, next)),
            }
        }
        assert_eq!(max, func.max_stack, "{}: max_stack is not exact", func.name);
        for (pc, h) in heights.iter().enumerate() {
            assert!(
                h.is_some(),
                "{} (#{fi}): unreachable instruction at pc {pc}: {:?}",
                func.name,
                code[pc]
            );
        }
        assert!(func.local_count + func.max_stack <= 4096);
    }
    if let Err(e) = morrow_bytecode::validate(program) {
        panic!("morrow_bytecode::validate rejected the program: {e}");
    }
}

/// Disassemble one function as `(Op, operand)` pairs.
pub fn ops_of(program: &Program, name: &str) -> Vec<(Op, u32)> {
    let func = program
        .funcs
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no function {name}"));
    let start = func.code_start as usize;
    program.code[start..start + func.code_len as usize]
        .iter()
        .map(|w| decode_inst(*w).unwrap())
        .collect()
}

// ----- reference interpreter -----------------------------------------------------------------

/// Plain (deep-copy) runtime value used to execute emitted code in tests.
#[derive(Debug, Clone, PartialEq)]
pub enum V {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<V>),
    Map(Vec<(V, V)>),
    Rec(u16, Vec<V>),
    Var(u16, u8, Vec<V>),
}

impl V {
    pub fn s(text: &str) -> Self {
        Self::Str(text.to_owned())
    }
    pub fn some(v: Self) -> Self {
        Self::Var(0, 1, vec![v])
    }
    pub fn none() -> Self {
        Self::Var(0, 0, vec![])
    }
    pub fn ok(v: Self) -> Self {
        Self::Var(1, 0, vec![v])
    }
    pub fn err(v: Self) -> Self {
        Self::Var(1, 1, vec![v])
    }
    fn key_cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => a.cmp(b),
            (Self::Str(a), Self::Str(b)) => a.as_bytes().cmp(b.as_bytes()),
            _ => panic!("invalid map keys {self:?} {other:?}"),
        }
    }
    fn display(&self) -> String {
        match self {
            Self::Int(n) => n.to_string(),
            Self::Float(f) => morrow_core::format_float_canonical(*f),
            Self::Bool(b) => b.to_string(),
            Self::Str(s) => s.clone(),
            other => panic!("ToDisplay on {other:?}"),
        }
    }
}

pub type HostFn<'h> = dyn FnMut(&str, Vec<V>) -> Result<V, String> + 'h;

struct Frame {
    func: usize,
    pc: usize,
    locals: Vec<V>,
    stack: Vec<V>,
}

fn trap(kind: TrapKind) -> Result<V, String> {
    Err(kind.as_str().to_owned())
}

fn map_insert(entries: &mut Vec<(V, V)>, key: V, value: V) {
    match entries.binary_search_by(|(k, _)| k.key_cmp(&key)) {
        Ok(i) => entries[i].1 = value,
        Err(i) => entries.insert(i, (key, value)),
    }
}

fn map_find(entries: &[(V, V)], key: &V) -> Option<usize> {
    entries.binary_search_by(|(k, _)| k.key_cmp(key)).ok()
}

fn sort_cmp(a: &V, b: &V) -> std::cmp::Ordering {
    match (a, b) {
        (V::Int(x), V::Int(y)) => x.cmp(y),
        (V::Float(x), V::Float(y)) => x.partial_cmp(y).unwrap(),
        (V::Str(x), V::Str(y)) => x.as_bytes().cmp(y.as_bytes()),
        other => panic!("unsortable {other:?}"),
    }
}

/// Minimal `*` / `?` glob matcher for the reference interpreter.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match (pattern.first(), text.first()) {
        (None, None) => true,
        (Some(b'*'), _) => {
            glob(&pattern[1..], text) || (!text.is_empty() && glob(pattern, &text[1..]))
        }
        (Some(b'?'), Some(_)) => glob(&pattern[1..], &text[1..]),
        (Some(p), Some(t)) if p == t => glob(&pattern[1..], &text[1..]),
        _ => false,
    }
}

fn builtin(id: BuiltinId, args: Vec<V>) -> Result<V, String> {
    use BuiltinId as B;
    let mut it = args.into_iter();
    let mut next = || it.next().unwrap();
    Ok(match id {
        B::IntToString | B::FloatToString | B::BoolToString => V::Str(next().display()),
        B::IntToFloat => match next() {
            V::Int(n) => V::Float(n as f64),
            other => panic!("{other:?}"),
        },
        B::IntAbs => match next() {
            V::Int(n) => match n.checked_abs() {
                Some(v) => V::Int(v),
                None => return trap(TrapKind::IntegerOverflow),
            },
            other => panic!("{other:?}"),
        },
        B::IntMin | B::IntMax => match (next(), next()) {
            (V::Int(a), V::Int(b)) => V::Int(if id == B::IntMin { a.min(b) } else { a.max(b) }),
            other => panic!("{other:?}"),
        },
        B::StringStartsWith | B::StringEndsWith | B::StringContains => match (next(), next()) {
            (V::Str(a), V::Str(b)) => V::Bool(match id {
                B::StringStartsWith => a.starts_with(&b),
                B::StringEndsWith => a.ends_with(&b),
                _ => a.contains(&b),
            }),
            other => panic!("{other:?}"),
        },
        B::StringByteLen => match next() {
            V::Str(s) => V::Int(s.len() as i64),
            other => panic!("{other:?}"),
        },
        B::StringIsEmpty => match next() {
            V::Str(s) => V::Bool(s.is_empty()),
            other => panic!("{other:?}"),
        },
        B::StringParseInt => match next() {
            V::Str(s) => s
                .parse::<i64>()
                .map_or_else(|_| V::none(), |n| V::some(V::Int(n))),
            other => panic!("{other:?}"),
        },
        B::ListIsEmpty => match next() {
            V::List(xs) => V::Bool(xs.is_empty()),
            other => panic!("{other:?}"),
        },
        B::ListGetOpt => match (next(), next()) {
            (V::List(xs), V::Int(i)) => usize::try_from(i)
                .ok()
                .and_then(|i| xs.get(i).cloned())
                .map_or_else(V::none, V::some),
            other => panic!("{other:?}"),
        },
        B::ListContains => match (next(), next()) {
            (V::List(xs), v) => V::Bool(xs.contains(&v)),
            other => panic!("{other:?}"),
        },
        B::ListReverse => match next() {
            V::List(mut xs) => {
                xs.reverse();
                V::List(xs)
            }
            other => panic!("{other:?}"),
        },
        B::ListJoin => match (next(), next()) {
            (V::List(xs), V::Str(sep)) => V::Str(
                xs.iter()
                    .map(|x| match x {
                        V::Str(s) => s.clone(),
                        other => panic!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(&sep),
            ),
            other => panic!("{other:?}"),
        },
        B::MapGetOpt => match (next(), next()) {
            (V::Map(entries), key) => {
                map_find(&entries, &key).map_or_else(V::none, |i| V::some(entries[i].1.clone()))
            }
            other => panic!("{other:?}"),
        },
        B::MapContainsKey => match (next(), next()) {
            (V::Map(entries), key) => V::Bool(map_find(&entries, &key).is_some()),
            other => panic!("{other:?}"),
        },
        B::MapKeys => match next() {
            V::Map(entries) => V::List(entries.into_iter().map(|(k, _)| k).collect()),
            other => panic!("{other:?}"),
        },
        B::OptionIsSome | B::OptionIsNone => match next() {
            V::Var(0, tag, _) => V::Bool((tag == 1) == (id == B::OptionIsSome)),
            other => panic!("{other:?}"),
        },
        B::OptionUnwrapOr | B::ResultUnwrapOr => {
            let wrapper = next();
            let fallback = next();
            match wrapper {
                V::Var(0, 1, mut payload) | V::Var(1, 0, mut payload) => payload.remove(0),
                _ => fallback,
            }
        }
        B::ListConcat => match (next(), next()) {
            (V::List(mut a), V::List(b)) => {
                a.extend(b);
                V::List(a)
            }
            other => panic!("{other:?}"),
        },
        B::ListSort => match next() {
            V::List(mut xs) => {
                xs.sort_by(sort_cmp);
                V::List(xs)
            }
            other => panic!("{other:?}"),
        },
        B::ListSortByKeys => match (next(), next()) {
            (V::List(xs), V::List(keys)) => {
                assert_eq!(xs.len(), keys.len(), "sort_by_key key count");
                let mut pairs: Vec<(V, V)> = keys.into_iter().zip(xs).collect();
                pairs.sort_by(|a, b| sort_cmp(&a.0, &b.0));
                V::List(pairs.into_iter().map(|(_, x)| x).collect())
            }
            other => panic!("{other:?}"),
        },
        B::ListFirst | B::ListLast => match next() {
            V::List(xs) => {
                let item = if id == B::ListFirst {
                    xs.first()
                } else {
                    xs.last()
                };
                item.cloned().map_or_else(V::none, V::some)
            }
            other => panic!("{other:?}"),
        },
        B::StringStripPrefix | B::StringStripSuffix => match (next(), next()) {
            (V::Str(s), V::Str(p)) => {
                let out = if id == B::StringStripPrefix {
                    s.strip_prefix(p.as_str())
                } else {
                    s.strip_suffix(p.as_str())
                };
                out.map_or_else(V::none, |t| V::some(V::s(t)))
            }
            other => panic!("{other:?}"),
        },
        B::StringFind => match (next(), next()) {
            (V::Str(s), V::Str(p)) => s
                .find(p.as_str())
                .map_or_else(V::none, |i| V::some(V::Int(i as i64))),
            other => panic!("{other:?}"),
        },
        B::StringLines => match next() {
            V::Str(s) => V::List(s.lines().map(V::s).collect()),
            other => panic!("{other:?}"),
        },
        B::StringMatchesGlob => match (next(), next()) {
            (V::Str(s), V::Str(p)) => V::Bool(glob(p.as_bytes(), s.as_bytes())),
            other => panic!("{other:?}"),
        },
        B::StringSha256 => match next() {
            V::Str(s) => V::Str(morrow_core::sha256::sha256_hex(s.as_bytes())),
            other => panic!("{other:?}"),
        },
        B::StringBytes => match next() {
            V::Str(s) => V::List(s.bytes().map(|b| V::Int(i64::from(b))).collect()),
            other => panic!("{other:?}"),
        },
        B::StringChars => match next() {
            V::Str(s) => V::List(s.chars().map(|c| V::Str(c.to_string())).collect()),
            other => panic!("{other:?}"),
        },
        B::ListToUtf8 => match next() {
            V::List(items) => {
                let bytes: Option<Vec<u8>> = items
                    .iter()
                    .map(|v| match v {
                        V::Int(n) => u8::try_from(*n).ok(),
                        other => panic!("{other:?}"),
                    })
                    .collect();
                match bytes.and_then(|b| String::from_utf8(b).ok()) {
                    Some(s) => V::Var(0, 1, vec![V::Str(s)]),
                    None => V::Var(0, 0, vec![]),
                }
            }
            other => panic!("{other:?}"),
        },
        B::ListSha256 => match next() {
            V::List(items) => {
                let bytes: Option<Vec<u8>> = items
                    .iter()
                    .map(|v| match v {
                        V::Int(n) => u8::try_from(*n).ok(),
                        other => panic!("{other:?}"),
                    })
                    .collect();
                match bytes {
                    Some(b) => V::Var(0, 1, vec![V::Str(morrow_core::sha256::sha256_hex(&b))]),
                    None => V::Var(0, 0, vec![]),
                }
            }
            other => panic!("{other:?}"),
        },
        B::ListUnique => match next() {
            V::List(items) => {
                let mut out: Vec<V> = Vec::new();
                for item in items {
                    if !out.contains(&item) {
                        out.push(item);
                    }
                }
                V::List(out)
            }
            other => panic!("{other:?}"),
        },
        B::ListChunk => match (next(), next()) {
            (V::List(items), V::Int(size)) => {
                if size <= 0 {
                    V::List(Vec::new())
                } else {
                    let step = usize::try_from(size).unwrap_or(usize::MAX);
                    let mut out = Vec::new();
                    let mut idx = 0;
                    while idx < items.len() {
                        let end = idx.saturating_add(step).min(items.len());
                        out.push(V::List(items[idx..end].to_vec()));
                        idx = end;
                    }
                    V::List(out)
                }
            }
            other => panic!("{other:?}"),
        },
        B::MapValues => match next() {
            V::Map(entries) => V::List(entries.into_iter().map(|(_, v)| v).collect()),
            other => panic!("{other:?}"),
        },
        B::MapMerge => match (next(), next()) {
            (V::Map(mut a), V::Map(b)) => {
                for (k, v) in b {
                    if let Some(entry) = a.iter_mut().find(|(ek, _)| ek == &k) {
                        entry.1 = v;
                    } else {
                        a.push((k, v));
                    }
                }
                a.sort_by(|(k1, _), (k2, _)| match (k1, k2) {
                    (V::Int(x), V::Int(y)) => x.cmp(y),
                    (V::Str(x), V::Str(y)) => x.as_bytes().cmp(y.as_bytes()),
                    _ => std::cmp::Ordering::Equal,
                });
                V::Map(a)
            }
            other => panic!("{other:?}"),
        },
        other => panic!("builtin {other:?} not implemented in the test interpreter"),
    })
}

/// Execute exported function `name` with `args`; returns the value or the trap kind name.
pub fn run_with(
    program: &Program,
    name: &str,
    args: Vec<V>,
    host: &mut HostFn<'_>,
) -> Result<V, String> {
    let (entry, _) = program
        .find_export(name)
        .unwrap_or_else(|| panic!("export {name} not found"));
    run_func(program, entry, args, host, &BTreeMap::new())
}

/// Run compiled test `name` with its mocks bound in place of their externs.
pub fn run_test(program: &Program, name: &str, host: &mut HostFn<'_>) -> Result<V, String> {
    let test = program
        .tests
        .iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("test {name} not found"));
    let mocks: BTreeMap<u32, u32> = test.mocks.iter().copied().collect();
    run_func(program, test.func_idx, vec![], host, &mocks)
}

/// Run test `name` with no unmocked host functions available.
pub fn run_test_pure(program: &Program, name: &str) -> Result<V, String> {
    let mut host =
        |name: &str, _args: Vec<V>| -> Result<V, String> { panic!("unexpected host call {name}") };
    run_test(program, name, &mut host)
}

/// Execute function `entry` with `args`; `mocks` maps extern indices to replacement functions.
pub fn run_func(
    program: &Program,
    entry: u32,
    args: Vec<V>,
    host: &mut HostFn<'_>,
    mocks: &BTreeMap<u32, u32>,
) -> Result<V, String> {
    let desc = &program.funcs[entry as usize];
    let mut locals = args;
    locals.resize(desc.local_count as usize, V::Unit);
    let mut frames = vec![Frame {
        func: entry as usize,
        pc: 0,
        locals,
        stack: Vec::new(),
    }];
    let mut steps = 0u64;
    loop {
        steps += 1;
        assert!(steps < 5_000_000, "test interpreter step limit exceeded");
        let frame = frames.last_mut().unwrap();
        let desc = &program.funcs[frame.func];
        let word = program.code[desc.code_start as usize + frame.pc];
        let (op, operand) = decode_inst(word).unwrap();
        frame.pc += 1;
        let stack = &mut frame.stack;
        macro_rules! pop {
            () => {
                stack.pop().expect("stack underflow")
            };
        }
        macro_rules! int2 {
            ($f:expr) => {{
                let b = pop!();
                let a = pop!();
                match (a, b) {
                    (V::Int(a), V::Int(b)) => $f(a, b),
                    other => panic!("int op on {other:?}"),
                }
            }};
        }
        macro_rules! flt2 {
            ($f:expr) => {{
                let b = pop!();
                let a = pop!();
                match (a, b) {
                    (V::Float(a), V::Float(b)) => $f(a, b),
                    other => panic!("float op on {other:?}"),
                }
            }};
        }
        let checked = |r: Option<i64>| r.map(V::Int).ok_or(());
        let finite = |f: f64| {
            if f.is_finite() {
                Ok(V::Float(if f == 0.0 { 0.0 } else { f }))
            } else {
                Err(())
            }
        };
        match op {
            Op::Nop => {}
            Op::AssertEq => {
                let b = pop!();
                let a = pop!();
                if a != b {
                    return trap(TrapKind::AssertionFailed);
                }
            }
            // The typed JSON codec lives in the VM; this interpreter does not model it.
            Op::JsonDecode | Op::JsonEncode => {
                return Err("BadBytecode".to_owned());
            }
            Op::Unit => stack.push(V::Unit),
            Op::True => stack.push(V::Bool(true)),
            Op::False => stack.push(V::Bool(false)),
            Op::Const => stack.push(match &program.consts[operand as usize] {
                ConstValue::Int(n) => V::Int(*n),
                ConstValue::Float(f) => V::Float(*f),
                ConstValue::String(s) => V::Str(program.strings[*s as usize].clone()),
            }),
            Op::Pop => {
                pop!();
            }
            Op::Dup => {
                let v = stack.last().unwrap().clone();
                stack.push(v);
            }
            Op::Load => stack.push(frame.locals[operand as usize].clone()),
            Op::Store => {
                let v = pop!();
                frame.locals[operand as usize] = v;
            }
            Op::Take => {
                let v = std::mem::replace(&mut frame.locals[operand as usize], V::Unit);
                stack.push(v);
            }
            Op::Jump => frame.pc = operand as usize,
            Op::JumpIfFalse | Op::JumpIfTrue => {
                let V::Bool(b) = pop!() else {
                    panic!("non-bool jump")
                };
                if b == (op == Op::JumpIfTrue) {
                    frame.pc = operand as usize;
                }
            }
            Op::Call => {
                let callee = &program.funcs[operand as usize];
                let n = callee.sig.params.len();
                let mut locals = stack.split_off(stack.len() - n);
                locals.resize(callee.local_count as usize, V::Unit);
                assert!(frames.len() < 256, "call depth");
                frames.push(Frame {
                    func: operand as usize,
                    pc: 0,
                    locals,
                    stack: Vec::new(),
                });
            }
            Op::CallHost if mocks.contains_key(&operand) => {
                let mock_idx = mocks[&operand];
                let callee = &program.funcs[mock_idx as usize];
                let n = callee.sig.params.len();
                let mut locals = stack.split_off(stack.len() - n);
                locals.resize(callee.local_count as usize, V::Unit);
                assert!(frames.len() < 256, "call depth");
                frames.push(Frame {
                    func: mock_idx as usize,
                    pc: 0,
                    locals,
                    stack: Vec::new(),
                });
            }
            Op::CallHost => {
                let ext = &program.externs[operand as usize];
                let n = ext.sig.params.len();
                let args = stack.split_off(stack.len() - n);
                match host(&ext.qualified_name, args) {
                    Ok(v) => stack.push(v),
                    Err(_) => return trap(TrapKind::HostError),
                }
            }
            Op::Builtin => {
                let id = BuiltinId::from_id(operand).unwrap();
                let n = id.arity() as usize;
                let args = stack.split_off(stack.len() - n);
                let v = builtin(id, args)?;
                stack.push(v);
            }
            Op::Ret => {
                let v = pop!();
                assert!(stack.is_empty(), "Ret with leftover operands");
                frames.pop();
                match frames.last_mut() {
                    Some(caller) => caller.stack.push(v),
                    None => return Ok(v),
                }
            }
            Op::Trap => return trap(TrapKind::from_code(operand).unwrap()),
            Op::AddI | Op::SubI | Op::MulI => {
                let r = int2!(|a: i64, b: i64| checked(match op {
                    Op::AddI => a.checked_add(b),
                    Op::SubI => a.checked_sub(b),
                    _ => a.checked_mul(b),
                }));
                match r {
                    Ok(v) => stack.push(v),
                    Err(()) => return trap(TrapKind::IntegerOverflow),
                }
            }
            Op::DivI | Op::RemI => {
                let b = pop!();
                let a = pop!();
                let (V::Int(a), V::Int(b)) = (a, b) else {
                    panic!()
                };
                if b == 0 {
                    return trap(TrapKind::DivisionByZero);
                }
                let r = if op == Op::DivI {
                    a.checked_div(b)
                } else {
                    Some(a.checked_rem(b).unwrap_or(0))
                };
                match r {
                    Some(v) => stack.push(V::Int(v)),
                    None => return trap(TrapKind::IntegerOverflow),
                }
            }
            Op::NegI => match pop!() {
                V::Int(n) => match n.checked_neg() {
                    Some(v) => stack.push(V::Int(v)),
                    None => return trap(TrapKind::IntegerOverflow),
                },
                other => panic!("{other:?}"),
            },
            Op::LtI => {
                let r = int2!(|a: i64, b: i64| V::Bool(a < b));
                stack.push(r);
            }
            Op::LeI => {
                let r = int2!(|a: i64, b: i64| V::Bool(a <= b));
                stack.push(r);
            }
            Op::AddF | Op::SubF | Op::MulF | Op::DivF => {
                let r = flt2!(|a: f64, b: f64| finite(match op {
                    Op::AddF => a + b,
                    Op::SubF => a - b,
                    Op::MulF => a * b,
                    _ => a / b,
                }));
                match r {
                    Ok(v) => stack.push(v),
                    Err(()) => return trap(TrapKind::FloatNotFinite),
                }
            }
            Op::NegF => match pop!() {
                V::Float(f) => stack.push(finite(-f).unwrap()),
                other => panic!("{other:?}"),
            },
            Op::LtF => {
                let r = flt2!(|a: f64, b: f64| V::Bool(a < b));
                stack.push(r);
            }
            Op::LeF => {
                let r = flt2!(|a: f64, b: f64| V::Bool(a <= b));
                stack.push(r);
            }
            Op::Not => match pop!() {
                V::Bool(b) => stack.push(V::Bool(!b)),
                other => panic!("{other:?}"),
            },
            Op::Eq => {
                let b = pop!();
                let a = pop!();
                stack.push(V::Bool(a == b));
            }
            Op::LtS | Op::LeS => {
                let b = pop!();
                let a = pop!();
                let (V::Str(a), V::Str(b)) = (a, b) else {
                    panic!()
                };
                let ord = a.as_bytes().cmp(b.as_bytes());
                stack.push(V::Bool(if op == Op::LtS {
                    ord.is_lt()
                } else {
                    ord.is_le()
                }));
            }
            Op::Concat => {
                let parts = stack.split_off(stack.len() - operand as usize);
                let mut out = String::new();
                for p in parts {
                    let V::Str(s) = p else {
                        panic!("Concat on non-string")
                    };
                    out.push_str(&s);
                }
                stack.push(V::Str(out));
            }
            Op::ToDisplay => {
                let v = pop!();
                stack.push(V::Str(v.display()));
            }
            Op::MakeRecord => {
                let n = record_arity(program, operand) as usize;
                let fields = stack.split_off(stack.len() - n);
                stack.push(V::Rec(u16::try_from(operand).unwrap(), fields));
            }
            Op::FieldGet => match pop!() {
                V::Rec(_, fields) => stack.push(fields[operand as usize].clone()),
                other => panic!("{other:?}"),
            },
            Op::FieldSet => {
                let v = pop!();
                match pop!() {
                    V::Rec(t, mut fields) => {
                        fields[operand as usize] = v;
                        stack.push(V::Rec(t, fields));
                    }
                    other => panic!("{other:?}"),
                }
            }
            Op::FieldTake => match pop!() {
                V::Rec(t, mut fields) => {
                    let v = std::mem::replace(&mut fields[operand as usize], V::Unit);
                    stack.push(V::Rec(t, fields));
                    stack.push(v);
                }
                other => panic!("{other:?}"),
            },
            Op::MakeVariant => {
                let (ty, v) = unpack_variant(operand).unwrap();
                let n = variant_arity(program, ty, v) as usize;
                let payload = stack.split_off(stack.len() - n);
                stack.push(V::Var(ty, v, payload));
            }
            Op::IsVariant => match stack.last().unwrap() {
                V::Var(_, tag, _) => {
                    let r = u32::from(*tag) == operand;
                    stack.push(V::Bool(r));
                }
                other => panic!("IsVariant on {other:?}"),
            },
            Op::VariantGet => match stack.last().unwrap() {
                V::Var(_, _, payload) => {
                    let v = payload[operand as usize].clone();
                    stack.push(v);
                }
                other => panic!("VariantGet on {other:?}"),
            },
            Op::MakeList => {
                let items = stack.split_off(stack.len() - operand as usize);
                stack.push(V::List(items));
            }
            Op::ListLen => match pop!() {
                V::List(xs) => stack.push(V::Int(xs.len() as i64)),
                other => panic!("{other:?}"),
            },
            Op::ListGet | Op::ListTake => {
                let i = pop!();
                let (V::List(mut xs), V::Int(i)) = (pop!(), i) else {
                    panic!()
                };
                let Some(ix) = usize::try_from(i).ok().filter(|ix| *ix < xs.len()) else {
                    return trap(TrapKind::IndexOutOfBounds);
                };
                if op == Op::ListGet {
                    stack.push(xs[ix].clone());
                } else {
                    let v = std::mem::replace(&mut xs[ix], V::Unit);
                    stack.push(V::List(xs));
                    stack.push(v);
                }
            }
            Op::ListSet => {
                let v = pop!();
                let i = pop!();
                let (V::List(mut xs), V::Int(i)) = (pop!(), i) else {
                    panic!()
                };
                let Some(ix) = usize::try_from(i).ok().filter(|ix| *ix < xs.len()) else {
                    return trap(TrapKind::IndexOutOfBounds);
                };
                xs[ix] = v;
                stack.push(V::List(xs));
            }
            Op::ListPush => {
                let v = pop!();
                let V::List(mut xs) = pop!() else { panic!() };
                xs.push(v);
                stack.push(V::List(xs));
            }
            Op::ListPop => {
                let V::List(mut xs) = pop!() else { panic!() };
                let opt = xs.pop().map_or_else(V::none, V::some);
                stack.push(V::List(xs));
                stack.push(opt);
            }
            Op::MakeMap => {
                let flat = stack.split_off(stack.len() - 2 * operand as usize);
                let mut entries = Vec::new();
                let mut it = flat.into_iter();
                while let (Some(k), Some(v)) = (it.next(), it.next()) {
                    map_insert(&mut entries, k, v);
                }
                stack.push(V::Map(entries));
            }
            Op::MapLen => match pop!() {
                V::Map(entries) => stack.push(V::Int(entries.len() as i64)),
                other => panic!("{other:?}"),
            },
            Op::MapGet | Op::MapTake => {
                let key = pop!();
                let V::Map(mut entries) = pop!() else {
                    panic!()
                };
                let Some(i) = map_find(&entries, &key) else {
                    return trap(TrapKind::KeyNotFound);
                };
                if op == Op::MapGet {
                    stack.push(entries[i].1.clone());
                } else {
                    let v = std::mem::replace(&mut entries[i].1, V::Unit);
                    stack.push(V::Map(entries));
                    stack.push(v);
                }
            }
            Op::MapInsert => {
                let v = pop!();
                let key = pop!();
                let V::Map(mut entries) = pop!() else {
                    panic!()
                };
                map_insert(&mut entries, key, v);
                stack.push(V::Map(entries));
            }
            Op::MapRemove => {
                let key = pop!();
                let V::Map(mut entries) = pop!() else {
                    panic!()
                };
                let opt =
                    map_find(&entries, &key).map_or_else(V::none, |i| V::some(entries.remove(i).1));
                stack.push(V::Map(entries));
                stack.push(opt);
            }
            Op::MapEntryAt => {
                let i = pop!();
                let (V::Map(entries), V::Int(i)) = (pop!(), i) else {
                    panic!()
                };
                let Some((k, v)) = usize::try_from(i).ok().and_then(|i| entries.get(i)) else {
                    return trap(TrapKind::IndexOutOfBounds);
                };
                stack.push(k.clone());
                stack.push(v.clone());
            }
        }
        let frame = frames.last().unwrap();
        let desc = &program.funcs[frame.func];
        assert!(
            frame.stack.len() <= desc.max_stack as usize,
            "runtime stack exceeded max_stack in {}",
            desc.name
        );
    }
}

/// Execute without host functions.
pub fn run(program: &Program, name: &str, args: Vec<V>) -> Result<V, String> {
    let mut host =
        |name: &str, _args: Vec<V>| -> Result<V, String> { panic!("unexpected host call {name}") };
    run_with(program, name, args, &mut host)
}

/// Convenience: `Map<String, V>` value from pairs.
pub fn vmap(pairs: Vec<(V, V)>) -> V {
    let mut entries = Vec::new();
    for (k, v) in pairs {
        map_insert(&mut entries, k, v);
    }
    V::Map(entries)
}

/// Build a `BTreeMap` from string keys, for readable assertions.
pub fn str_keys(v: &V) -> BTreeMap<String, V> {
    match v {
        V::Map(entries) => entries
            .iter()
            .map(|(k, v)| match k {
                V::Str(s) => (s.clone(), v.clone()),
                other => panic!("{other:?}"),
            })
            .collect(),
        other => panic!("{other:?}"),
    }
}
