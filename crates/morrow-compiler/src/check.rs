//! Bidirectional local typechecker producing [`HirProgram`].
//!
//! Diagnostic codes emitted by resolution and checking:
//!
//! | Code | Meaning |
//! | --- | --- |
//! | `E0034` | Record field default is not a pure literal/constructor form, or an `expect pub const` type is not a `pub const` type. |
//! | `E0100` | Missing module (root or import). |
//! | `E0101` | Import cycle. |
//! | `E0102` | Private item accessed from another module. |
//! | `E0103` | Unresolved name, type, module, or variant. |
//! | `E0104` | Duplicate or reserved definition (including a duplicate `mock`). |
//! | `E0105` | Duplicate or empty `test` name. |
//! | `E0110` | Recursive record or enum. |
//! | `E0111` | Type nests deeper than `CompileLimits::max_type_depth`. |
//! | `E0200` | Type mismatch. |
//! | `E0201` | Type cannot be inferred; annotation required. |
//! | `E0202` | Wrong number of arguments. |
//! | `E0203` | Unknown field, method, or variant. |
//! | `E0204` | Operator or operation not defined for the operand types. |
//! | `E0205` | Map key type is not `Int` or `String`. |
//! | `E0206` | Record literal fields missing, duplicated, or unknown. |
//! | `E0207` | Expression is not callable or not a value. |
//! | `E0210` | Mutation of an immutable binding or temporary. |
//! | `E0220` | Invalid use of `?`. |
//! | `E0221` | `break` or `continue` outside a loop. |
//! | `E0225` | `let ... else` block does not diverge. |
//! | `E0230` | Unused non-`Unit` expression statement. |
//! | `E0240` | Non-exhaustive `match`. |
//! | `E0241` | Pattern does not match the scrutinee type. |
//! | `E0245` | Binding inside an or-pattern alternative. |
//! | `E0310` | Lambda outside a higher-order collection, `Option`, or `Result` method. |
//! | `E0311` | Higher-order method argument is not an inline lambda. |
//! | `E0312` | Lambda body mutates a local of an enclosing scope. |
//! | `E0313` | `break`, `continue`, `return`, or `?` escapes a lambda body. |
//! | `E0320` | Type cannot be encoded as or decoded from JSON. |
//! | `W0001` | Unreachable `match` arm. |

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use morrow_bytecode::BuiltinId;
use morrow_core::{
    Applicability, CompileLimits, Diagnostic, FieldDef, Fix, FnSig, MapKeyType, OPTION_TYPE_ID,
    RESULT_TYPE_ID, Severity, SourceId, SourceSet, Span, TypeDef, TypeId, TypeRef, VariantDef,
};
use morrow_syntax::{
    AssignOp, BinOp, Block, ConstLit, Expr, ExprKind, Item, MatchArm, MockDecl, Module, Param,
    Pattern, PatternKind, RecordUpdateExpr, Stmt, StmtKind, StringPart, TypeExpr, UnaryOp,
    WhileLetStmt,
};

use crate::CompileOptions;
use crate::hir::{
    HirBlock, HirConstValue, HirExpr, HirExprKind, HirFn, HirLValue, HirLValueStep, HirListHofKind,
    HirLocal, HirMatchArm, HirMutOp, HirOptionHofKind, HirPattern, HirPatternKind, HirProgram,
    HirPubConst, HirResultHofKind, HirStmt, HirStmtKind, HirTest,
};
use crate::resolve::{
    DefaultState, Diags, FnEntry, Globals, ItemKind, Lookup, build_module_graph_with,
    collect_globals, type_index, with_suggestion,
};

/// Resolve modules and bidirectionally typecheck `root_module` with explicit options.
///
/// Parses the root module and every module reachable through `import`, then delegates to
/// [`check_parsed_modules_with_options`]. Parse errors stop checking.
pub fn check_with_options(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    check_sources_impl(sources, root_module, options, false, diags)
}

/// Like [`check_with_options`], also filling every function's [`HirFn::locals`] with its
/// named local bindings and their lexical scopes (for debug sidecars).
pub fn check_with_debug_locals(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    check_sources_impl(sources, root_module, options, true, diags)
}

fn check_sources_impl(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
    collect_locals: bool,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let limits = &options.limits;
    let Some(root) = sources.get_by_name(root_module) else {
        let mut d = Diags::new(diags, limits.max_diagnostics);
        d.error(
            "E0100",
            Span::new(SourceId(0), 0, 0),
            format!("root module `{root_module}` not found"),
        );
        return None;
    };

    let mut parsed: Vec<(SourceId, &str, Module)> = Vec::new();
    let mut queue: Vec<&morrow_core::SourceFile> = alloc::vec![root];
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    seen.insert(root.name.as_str());
    let mut parse_diags: Vec<Diagnostic> = Vec::new();
    let mut cursor = 0usize;
    while let Some(file) = queue.get(cursor).copied() {
        cursor = cursor.saturating_add(1);
        let module = morrow_syntax::parse(file.id, &file.text, limits, &mut parse_diags);
        for item in &module.items {
            if let Item::Import(decl) = item
                && let Some(dep) = sources.get_by_name(&decl.module_name())
                && seen.insert(dep.name.as_str())
            {
                queue.push(dep);
            }
        }
        parsed.push((file.id, file.name.as_str(), module));
    }
    let parse_failed = parse_diags.iter().any(|d| d.severity == Severity::Error);
    for diag in parse_diags {
        if diags.len() < limits.max_diagnostics {
            diags.push(diag);
        }
    }
    if parse_failed {
        return None;
    }
    let refs: Vec<(SourceId, &str, &Module)> =
        parsed.iter().map(|(id, name, m)| (*id, *name, m)).collect();
    // Suggest any module of the source set for an unknown import, not only reachable ones.
    let candidates: Vec<&str> = sources.files().iter().map(|f| f.name.as_str()).collect();
    check_modules(
        &refs,
        root_module,
        options,
        &candidates,
        collect_locals,
        diags,
    )
}

/// Resolve modules and bidirectionally typecheck `root_module` into `HirProgram`
/// (production mode: `test` blocks are ignored).
pub fn check(
    sources: &SourceSet,
    root_module: &str,
    limits: &CompileLimits,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let options = CompileOptions {
        limits: *limits,
        include_tests: false,
    };
    check_with_options(sources, root_module, &options, diags)
}

/// Resolve and typecheck already-parsed modules starting at `root_module`
/// (production mode: `test` blocks are ignored).
pub fn check_parsed_modules(
    modules: &[(SourceId, &str, &Module)],
    root_module: &str,
    limits: &CompileLimits,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let options = CompileOptions {
        limits: *limits,
        include_tests: false,
    };
    check_parsed_modules_with_options(modules, root_module, &options, diags)
}

/// Resolve and typecheck already-parsed modules with explicit options.
///
/// With `options.include_tests`, every `test` block of the root module is checked into a
/// private test function (plus one private function per `mock`) appended after the regular
/// functions, and described in [`HirProgram::tests`]. Without it, `test` blocks are skipped
/// entirely, so production programs carry no test code.
pub fn check_parsed_modules_with_options(
    modules: &[(SourceId, &str, &Module)],
    root_module: &str,
    options: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let candidates: Vec<&str> = modules.iter().map(|(_, name, _)| *name).collect();
    check_modules(modules, root_module, options, &candidates, false, diags)
}

fn check_modules(
    modules: &[(SourceId, &str, &Module)],
    root_module: &str,
    options: &CompileOptions,
    candidates: &[&str],
    collect_locals: bool,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let limits = &options.limits;
    let mut d = Diags::new(diags, limits.max_diagnostics);
    let graph = build_module_graph_with(modules, root_module, candidates, false, &mut d)?;
    let globals = collect_globals(graph, limits, &mut d);
    let _ = lower_field_defaults(&globals, &mut d, false);
    let mut funcs = Vec::with_capacity(globals.fns.len());
    for entry in &globals.fns {
        if !entry.sig_ok {
            continue;
        }
        let mut fcx = Fcx::new(&globals, &mut d, entry.module, entry.sig.ret.clone());
        if collect_locals {
            fcx.locals = Some(LocalTracker::default());
        }
        if let Some(func) = fcx.check_fn(entry) {
            funcs.push(func);
        }
    }
    let mut tests = Vec::new();
    if options.include_tests {
        check_tests(&globals, &mut d, &mut funcs, &mut tests);
    }
    if d.has_errors() {
        return None;
    }
    Some(HirProgram {
        types: globals.table.clone(),
        externs: globals.externs.clone(),
        funcs,
        tests,
        pub_consts: root_pub_consts(&globals),
    })
}

/// Facts recorded while checking one function or test body for editor analysis.
#[derive(Debug)]
#[cfg_attr(not(feature = "analysis"), allow(dead_code))]
pub(crate) struct BodyFacts {
    /// Module (graph index) the body belongs to.
    pub module: usize,
    /// Index into [`Globals::fns`] for functions; `None` for test bodies.
    pub fn_index: Option<usize>,
    /// Checked body, when it typechecked.
    pub func: Option<HirFn>,
    pub rec: Recorder,
}

/// Check every function body (and, with `include_tests`, every root-module test body) while
/// recording types, references, and local bindings. Errors are reported but never stop the
/// walk, so partially broken modules still yield facts for the bodies that checked.
#[cfg_attr(not(feature = "analysis"), allow(dead_code))]
pub(crate) fn analyze_bodies(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    include_tests: bool,
) -> Vec<BodyFacts> {
    let mut out = Vec::new();
    for (idx, entry) in g.fns.iter().enumerate() {
        if !entry.sig_ok {
            continue;
        }
        let mut fcx = Fcx::new(g, d, entry.module, entry.sig.ret.clone());
        fcx.rec = Some(Recorder::default());
        let func = fcx.check_fn(entry);
        let rec = fcx.rec.take().unwrap_or_default();
        out.push(BodyFacts {
            module: entry.module,
            fn_index: Some(idx),
            func,
            rec,
        });
    }
    if include_tests {
        let root = g.graph.root;
        if let Some(entry) = g.graph.modules.get(root) {
            for item in &entry.ast.items {
                let Item::Test(test) = item else {
                    continue;
                };
                let params = test_param_types(g, d, root, &test.params);
                let mut fcx = Fcx::new(g, d, root, TypeRef::Unit);
                fcx.rec = Some(Recorder::default());
                fcx.scopes.push(BTreeMap::new());
                if let Some(params) = &params {
                    fcx.bind_params(&test.params, params);
                }
                let _ = fcx.block_against(&test.body, &TypeRef::Unit);
                fcx.scopes.pop();
                let rec = fcx.rec.take().unwrap_or_default();
                out.push(BodyFacts {
                    module: root,
                    fn_index: None,
                    func: None,
                    rec,
                });
            }
        }
    }
    out
}

/// Validate and lower every declared record field default once, reporting its diagnostics
/// at the declaration (see [`crate::resolve::FieldDefaults`]).
///
/// With `record`, references and expression types inside each default are recorded for
/// editor analysis and returned as one [`BodyFacts`] per default.
pub(crate) fn lower_field_defaults(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    record: bool,
) -> Vec<BodyFacts> {
    let mut out = Vec::new();
    for (ty, fields) in g.field_defaults.decls.iter().enumerate() {
        let Some(id) = u16::try_from(ty)
            .ok()
            .and_then(|i| morrow_core::USER_TYPE_START.checked_add(i))
            .map(TypeId)
        else {
            continue;
        };
        for (field, decl) in fields.iter().enumerate() {
            let Some((module, _)) = decl else {
                continue;
            };
            let unresolved = matches!(
                g.field_defaults.state(ty, field),
                Some(DefaultState::Unresolved)
            );
            if unresolved {
                let mut fcx = Fcx::new(g, d, *module, TypeRef::Unit);
                let rec = fcx.lower_default(id, field, record);
                if let Some(rec) = rec {
                    out.push(BodyFacts {
                        module: *module,
                        fn_index: None,
                        func: None,
                        rec,
                    });
                }
            } else if record {
                // Already lowered through a nested record default: re-check only to record
                // editor facts, discarding the (already reported) diagnostics.
                let mut scratch = Vec::new();
                let mut quiet = Diags::new(&mut scratch, 0);
                let mut fcx = Fcx::new(g, &mut quiet, *module, TypeRef::Unit);
                if let Some(rec) = fcx.recheck_default(id, field) {
                    out.push(BodyFacts {
                        module: *module,
                        fn_index: None,
                        func: None,
                        rec,
                    });
                }
            }
        }
    }
    out
}

/// Why `expr` is not an allowed record field default, if it is not.
///
/// Field defaults are restricted to pure, side-effect-free literal and constructor forms so
/// they can be evaluated at every construction site without observable effects.
fn default_form_error(g: &Globals<'_>, module: usize, expr: &Expr) -> Option<(Span, String)> {
    let item_kind = |qualifier: Option<&str>, name: &str| -> Option<ItemKind> {
        let target = match qualifier {
            Some(q) => g.imported_module(module, q)?,
            None => module,
        };
        g.items.get(target)?.get(name).map(|e| e.kind)
    };
    let all = |exprs: &mut dyn Iterator<Item = &Expr>| {
        for e in exprs {
            if let Some(err) = default_form_error(g, module, e) {
                return Some(err);
            }
        }
        None
    };
    let not_allowed = |what: &str| {
        Some((
            expr.span,
            format!("{what} is not allowed in a record field default"),
        ))
    };
    match &expr.kind {
        ExprKind::Unit
        | ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::String(_)
        | ExprKind::VariantPath { .. } => None,
        ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner,
        } if matches!(inner.kind, ExprKind::Int(_) | ExprKind::Float(_)) => None,
        ExprKind::List(items) => all(&mut items.iter()),
        ExprKind::Map(entries) => all(&mut entries.iter().flat_map(|(k, v)| [k, v])),
        ExprKind::RecordInit { fields, .. } => all(&mut fields.iter().map(|(_, v, _)| v)),
        ExprKind::Ident(name) => match (name.as_str(), item_kind(None, name)) {
            ("None", _) | (_, Some(ItemKind::Const(_))) => None,
            (_, Some(_)) => Some((
                expr.span,
                format!(
                    "`{name}` is not a constant, so it cannot be used as a record field default"
                ),
            )),
            (_, None) => Some((
                expr.span,
                format!(
                    "`{name}` is not a constant in scope, so it cannot be used as a record field default"
                ),
            )),
        },
        ExprKind::Field { target, field, .. } => match &target.kind {
            ExprKind::Ident(m) if g.imported_module(module, m).is_some() => {
                match item_kind(Some(m), field) {
                    Some(ItemKind::Const(_)) | None => None,
                    Some(_) => Some((
                        expr.span,
                        format!(
                            "`{m}.{field}` is not a constant, so it cannot be used as a record field default"
                        ),
                    )),
                }
            }
            _ => not_allowed("a field access"),
        },
        ExprKind::Call { callee, args } => {
            let ctor = match &callee.kind {
                ExprKind::Ident(name) if matches!(name.as_str(), "Some" | "Ok" | "Err") => true,
                ExprKind::VariantPath { .. } => true,
                ExprKind::Ident(name) => record_ctor(g, item_kind(None, name)) && args.is_empty(),
                ExprKind::Field { target, field, .. } => matches!(
                    &target.kind,
                    ExprKind::Ident(m) if g.imported_module(module, m).is_some()
                        && record_ctor(g, item_kind(Some(m), field))
                        && args.is_empty()
                ),
                _ => false,
            };
            if ctor {
                all(&mut args.iter())
            } else {
                not_allowed("a function call")
            }
        }
        ExprKind::Unary { .. } | ExprKind::Binary { .. } | ExprKind::Pipe { .. } => {
            not_allowed("an operator expression")
        }
        ExprKind::FString(_) => not_allowed("an interpolated string"),
        ExprKind::Lambda { .. } => not_allowed("a lambda"),
        ExprKind::MethodCall { .. } => not_allowed("a method call"),
        ExprKind::Index { .. } => not_allowed("indexing"),
        ExprKind::Try(_) => not_allowed("`?`"),
        ExprKind::RecordUpdate(_) => not_allowed("a record update"),
        ExprKind::If { .. } | ExprKind::IfLet { .. } | ExprKind::Match { .. } => {
            not_allowed("a conditional expression")
        }
        ExprKind::Block(_) => not_allowed("a block"),
    }
}

/// Whether an item names a record (directly or through a type alias).
fn record_ctor(g: &Globals<'_>, kind: Option<ItemKind>) -> bool {
    match kind {
        Some(ItemKind::Record(_)) => true,
        Some(ItemKind::TypeAlias(idx)) => matches!(g.alias_type(idx), Some(TypeRef::Record(_))),
        _ => false,
    }
}

/// Give a lowered field default (and everything nested in it) the span of the construction
/// site that omitted the field.
fn restamp(expr: &mut HirExpr, span: Span) {
    expr.span = span;
    match &mut expr.kind {
        HirExprKind::List(items)
        | HirExprKind::RecordInit { fields: items, .. }
        | HirExprKind::VariantInit { args: items, .. } => {
            for item in items {
                restamp(item, span);
            }
        }
        HirExprKind::Map(entries) => {
            for (k, v) in entries {
                restamp(k, span);
                restamp(v, span);
            }
        }
        HirExprKind::Unary { expr: inner, .. } => restamp(inner, span),
        _ => {}
    }
}

/// Check every `test` block of the root module, appending test and mock functions to `funcs`.
fn check_tests(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    funcs: &mut Vec<HirFn>,
    tests: &mut Vec<HirTest>,
) {
    let root = g.graph.root;
    let Some(entry) = g.graph.modules.get(root) else {
        return;
    };
    let mut names: BTreeSet<&str> = BTreeSet::new();
    for item in &entry.ast.items {
        let Item::Test(test) = item else {
            continue;
        };
        if test.name.is_empty() {
            d.error("E0105", test.span, "test names must not be empty");
        } else if !names.insert(test.name.as_str()) {
            d.error(
                "E0105",
                test.span,
                format!("test `{}` is defined more than once", test.name),
            );
        }
        let Some(params) = test_param_types(g, d, root, &test.params) else {
            continue;
        };
        let mut fcx = Fcx::new(g, d, root, TypeRef::Unit);
        fcx.scopes.push(BTreeMap::new());
        fcx.bind_params(&test.params, &params);
        let body = fcx.block_against(&test.body, &TypeRef::Unit);
        fcx.scopes.pop();
        let local_count = fcx.next_slot;
        let Some((body, _)) = body else {
            continue;
        };
        let Ok(func_idx) = u32::try_from(funcs.len()) else {
            d.error("E0104", test.span, "too many functions");
            return;
        };
        funcs.push(HirFn {
            name: format!("test {}", test.name),
            is_export: false,
            sig: FnSig {
                params,
                ret: TypeRef::Unit,
            },
            local_count,
            body,
            span: test.span,
            locals: Vec::new(),
        });
        let mut mocks: Vec<(u32, u32)> = Vec::with_capacity(test.mocks.len());
        for mock in &test.mocks {
            let Some((ext_idx, func)) = check_mock(g, d, mock, &test.name) else {
                continue;
            };
            if mocks.iter().any(|(e, _)| *e == ext_idx) {
                d.error(
                    "E0104",
                    mock.span,
                    format!(
                        "extern `{}` is mocked more than once in test `{}`",
                        mock.name, test.name
                    ),
                );
                continue;
            }
            let Ok(mock_idx) = u32::try_from(funcs.len()) else {
                d.error("E0104", mock.span, "too many functions");
                return;
            };
            funcs.push(func);
            mocks.push((ext_idx, mock_idx));
        }
        tests.push(HirTest {
            name: test.name.clone(),
            func_idx,
            mocks,
        });
    }
}

/// Resolve the parameter types of a property test (`test "name"(x: Int) { ... }`).
///
/// Every Morrow value type can be generated, so any resolvable annotation is accepted.
fn test_param_types(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    module: usize,
    params: &[Param],
) -> Option<Vec<TypeRef>> {
    let mut out = Vec::with_capacity(params.len());
    let mut ok = true;
    for param in params {
        match g.resolve_annotation(module, &param.ty, d) {
            Some(ty) => out.push(ty),
            None => ok = false,
        }
    }
    ok.then_some(out)
}

/// Check `mock [module.]ext = |params| body` against the extern's signature.
fn check_mock(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    mock: &MockDecl,
    test_name: &str,
) -> Option<(u32, HirFn)> {
    let root = g.graph.root;
    let label = mock
        .module
        .as_ref()
        .map_or_else(|| mock.name.clone(), |m| format!("{m}.{}", mock.name));
    let entry = match g.lookup(root, mock.module.as_deref(), &mock.name, mock.span, d) {
        Lookup::Found(entry) => entry,
        Lookup::Reported => return None,
        Lookup::Missing => {
            d.error(
                "E0103",
                mock.span,
                format!("unknown extern function `{label}`"),
            );
            return None;
        }
    };
    let ItemKind::Extern(ext_idx) = entry.kind else {
        d.error(
            "E0207",
            mock.span,
            format!("`{label}` is not an extern function and cannot be mocked"),
        );
        return None;
    };
    let i = usize::try_from(ext_idx).ok()?;
    let ext = g.externs.get(i)?;
    if !g.extern_ok.get(i).copied().unwrap_or(false) {
        return None;
    }
    if mock.params.len() != ext.sig.params.len() {
        d.error(
            "E0202",
            mock.span,
            format!(
                "mock of `{label}` takes {} parameter(s) but the extern has {}",
                mock.params.len(),
                ext.sig.params.len()
            ),
        );
        return None;
    }
    let ret = ext.sig.ret.clone();
    let mut fcx = Fcx::new(g, d, root, ret.clone());
    fcx.scopes.push(BTreeMap::new());
    let (_, ok) = fcx.bind_lambda_params(&mock.params, &ext.sig.params);
    let body = fcx.expr_against(&mock.body, &ret);
    fcx.pop_scope();
    let local_count = fcx.next_slot;
    let body = body?;
    if !ok {
        return None;
    }
    let span = mock.body.span;
    Some((
        ext_idx,
        HirFn {
            name: format!("mock {} in test {test_name}", ext.qualified_name),
            is_export: false,
            sig: ext.sig.clone(),
            local_count,
            body: HirBlock {
                stmts: Vec::new(),
                tail: Some(bx(body.e)),
                ty: ret,
                span,
            },
            span: mock.span,
            locals: Vec::new(),
        },
    ))
}

/// Where a local binding was introduced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindSite {
    /// Function, lambda, or mock parameter (span of the parameter).
    Param(Span),
    /// Plain `let` statement (span of the whole statement, starting at `let`).
    Let(Span),
    /// Pattern, loop variable, or other binding (span of the binding site).
    Other(Span),
}

impl BindSite {
    #[cfg_attr(not(feature = "analysis"), allow(dead_code))]
    pub(crate) const fn span(self) -> Span {
        match self {
            Self::Param(s) | Self::Let(s) | Self::Other(s) => s,
        }
    }
}

/// A local binding visible in the current scope chain.
#[derive(Debug, Clone)]
struct Local {
    slot: u32,
    /// `None` when the binding's initializer failed to typecheck (suppresses cascades).
    ty: Option<TypeRef>,
    mutable: bool,
    site: BindSite,
}

/// What a recorded reference points at.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RefTarget {
    /// A local binding introduced at `site`.
    Local { name: String, site: BindSite },
    /// A top-level item of module `module`.
    Item {
        module: usize,
        name: String,
        kind: ItemKind,
    },
    /// Field `field` of record `type_id`.
    Field { type_id: TypeId, field: u32 },
    /// Variant `variant` of enum `type_id`.
    Variant { type_id: TypeId, variant: u8 },
}

/// One local binding recorded for editor analysis.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RecLocal {
    pub name: String,
    pub site: BindSite,
    pub ty: Option<TypeRef>,
}

/// Facts recorded while checking function bodies, consumed by [`crate::analysis`].
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Recorder {
    pub expr_types: Vec<(Span, TypeRef)>,
    pub refs: Vec<(Span, RefTarget)>,
    pub locals: Vec<RecLocal>,
}

/// A checked expression plus whether it unconditionally diverges.
#[derive(Debug, Clone)]
struct Ck {
    e: HirExpr,
    div: bool,
}

impl Ck {
    const fn new(kind: HirExprKind, ty: TypeRef, span: Span, div: bool) -> Self {
        Self {
            e: HirExpr { kind, ty, span },
            div,
        }
    }
}

/// One step of an assignable place path.
#[derive(Debug, Clone, Copy)]
enum PathStep<'e> {
    Field(&'e str, Span),
    Index(&'e Expr, Span),
}

/// How a dot method is lowered.
#[derive(Debug, Clone, Copy)]
enum MethodKind {
    Builtin(BuiltinId),
    ListLen,
    MapLen,
}

const MUT_METHODS: [&str; 5] = ["push", "pop", "set", "insert", "remove"];

fn bx<T>(value: T) -> Box<T> {
    Box::new(value)
}

const fn key_type(key: MapKeyType) -> TypeRef {
    match key {
        MapKeyType::Int => TypeRef::Int,
        MapKeyType::String => TypeRef::String,
    }
}

const fn is_trivial(expr: &HirExpr) -> bool {
    matches!(
        expr.kind,
        HirExprKind::Unit
            | HirExprKind::Bool(_)
            | HirExprKind::Int(_)
            | HirExprKind::Float(_)
            | HirExprKind::String(_)
            | HirExprKind::Local(_)
    )
}

/// Per-function checking context.
struct Fcx<'g, 'a, 'x, 'd> {
    g: &'g Globals<'a>,
    d: &'x mut Diags<'d>,
    module: usize,
    scopes: Vec<BTreeMap<String, Local>>,
    next_slot: u32,
    ret: TypeRef,
    loop_depth: u32,
    /// Index of the first scope belonging to the innermost enclosing lambda body, if any.
    lambda_floor: Option<usize>,
    /// Span of the declared return type of the function being checked, if written.
    ret_span: Option<Span>,
    /// Editor-analysis facts, recorded only when enabled.
    rec: Option<Recorder>,
    /// Checking a pure record field default: no locals exist and nothing is hoisted.
    in_default: bool,
    /// Named locals and their scopes, collected only for debug sidecars.
    locals: Option<LocalTracker>,
    /// Furthest source byte checked so far: closes the scopes of collected locals.
    high_water: u32,
}

/// Debug-local collection state of one function body.
#[derive(Debug, Default)]
struct LocalTracker {
    done: Vec<HirLocal>,
    /// Bindings whose scope is still open, with the scope depth they were bound at.
    open: Vec<(HirLocal, usize)>,
}

impl<'g, 'a, 'x, 'd> Fcx<'g, 'a, 'x, 'd> {
    const fn new(g: &'g Globals<'a>, d: &'x mut Diags<'d>, module: usize, ret: TypeRef) -> Self {
        Self {
            g,
            d,
            module,
            scopes: Vec::new(),
            next_slot: 0,
            ret,
            loop_depth: 0,
            lambda_floor: None,
            ret_span: None,
            rec: None,
            in_default: false,
            locals: None,
            high_water: 0,
        }
    }

    /// Record that checking reached source byte `end`.
    const fn note_end(&mut self, end: u32) {
        if end > self.high_water {
            self.high_water = end;
        }
    }

    /// Pop the innermost scope, closing the scopes of the locals bound in it.
    fn pop_scope(&mut self) {
        self.scopes.pop();
        let depth = self.scopes.len();
        let end = self.high_water;
        if let Some(tracker) = &mut self.locals {
            let mut i = 0;
            while let Some((_, bound_at)) = tracker.open.get(i) {
                if *bound_at > depth {
                    let (mut local, _) = tracker.open.remove(i);
                    local.scope_end = end.max(local.scope_start);
                    tracker.done.push(local);
                } else {
                    i = i.saturating_add(1);
                }
            }
        }
    }

    /// The innermost scope was popped and merged into its parent: re-home its locals.
    fn merge_popped_scope(&mut self) {
        let depth = self.scopes.len();
        if let Some(tracker) = &mut self.locals {
            for (_, bound_at) in &mut tracker.open {
                if *bound_at > depth {
                    *bound_at = depth;
                }
            }
        }
    }

    /// Lowered default of field `field` of record `id`, lowering it on first use.
    ///
    /// `None` when the field has no default or its default failed to check (already
    /// reported at the declaration).
    fn field_default(&mut self, id: TypeId, field: usize) -> Option<HirExpr> {
        let ty = type_index(id)?;
        match self.g.field_defaults.state(ty, field)? {
            DefaultState::Done(hir) => hir,
            // Only reachable through a recursive record, which `E0110` already rejected.
            DefaultState::Lowering => None,
            DefaultState::Unresolved => {
                let (module, _) = self.g.field_defaults.decl(ty, field)?;
                let mut fcx = Fcx::new(self.g, self.d, module, TypeRef::Unit);
                let _ = fcx.lower_default(id, field, false);
                match self.g.field_defaults.state(ty, field)? {
                    DefaultState::Done(hir) => hir,
                    _ => None,
                }
            }
        }
    }

    /// Validate and lower the default of field `field` of record `id` in the declaring
    /// module, memoizing the result. Returns the recorded facts when `record` is set.
    fn lower_default(&mut self, id: TypeId, field: usize, record: bool) -> Option<Recorder> {
        let ty = type_index(id)?;
        let (_, expr) = self.g.field_defaults.decl(ty, field)?;
        let want = self.record_fields(id)?.get(field)?.ty.clone();
        self.g
            .field_defaults
            .set_state(ty, field, DefaultState::Lowering);
        let hir = self.check_default(expr, &want, record);
        self.g
            .field_defaults
            .set_state(ty, field, DefaultState::Done(hir));
        self.rec.take()
    }

    /// Re-check an already lowered default only to record editor facts.
    fn recheck_default(&mut self, id: TypeId, field: usize) -> Option<Recorder> {
        let ty = type_index(id)?;
        let (_, expr) = self.g.field_defaults.decl(ty, field)?;
        let want = self.record_fields(id)?.get(field)?.ty.clone();
        let _ = self.check_default(expr, &want, true);
        self.rec.take()
    }

    fn check_default(&mut self, expr: &Expr, want: &TypeRef, record: bool) -> Option<HirExpr> {
        self.in_default = true;
        if record {
            self.rec = Some(Recorder::default());
        }
        if let Some((span, message)) = default_form_error(self.g, self.module, expr) {
            self.d.error_hint(
                "E0034",
                span,
                message,
                "a record field default must be a literal (optionally negated), `None`, `Some(..)`, `Ok(..)`, `Err(..)`, an enum variant, a list or map literal, a record constructor such as `Name()` or `Name(field: ..)`, or a `const`",
            );
            return None;
        }
        self.expr_against(expr, want).map(|ck| ck.e)
    }

    /// Record a reference from `span` to `target` (analysis mode only).
    fn record_ref(&mut self, span: Span, target: RefTarget) {
        if let Some(rec) = &mut self.rec {
            rec.refs.push((span, target));
        }
    }

    /// Record a reference to a top-level item (analysis mode only).
    fn record_item(&mut self, span: Span, module: usize, name: &str, kind: ItemKind) {
        if self.rec.is_some() {
            self.record_ref(
                span,
                RefTarget::Item {
                    module,
                    name: String::from(name),
                    kind,
                },
            );
        }
    }

    /// Module that a (possibly qualified) item lookup from the current module lands in.
    fn item_module(&self, qualifier: Option<&str>) -> usize {
        qualifier
            .and_then(|q| self.g.imported_module(self.module, q))
            .unwrap_or(self.module)
    }

    /// Names of every local visible in the current scope chain.
    fn local_names(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .scopes
            .iter()
            .flat_map(|scope| scope.keys().cloned())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Report an unresolved name with a "did you mean" suggestion from `candidates`.
    fn unknown(
        &mut self,
        code: &'static str,
        span: Span,
        message: String,
        name: &str,
        candidates: &[impl AsRef<str>],
    ) {
        let diag = Diagnostic::error(code, span, message).with_label("not found in this scope");
        self.d.report(with_suggestion(
            diag,
            name,
            candidates.iter().map(AsRef::as_ref),
            Some(span),
        ));
    }

    // ----- scopes -------------------------------------------------------------------------

    const fn fresh_slot(&mut self) -> u32 {
        let slot = self.next_slot;
        self.next_slot = self.next_slot.saturating_add(1);
        slot
    }

    fn bind(&mut self, name: &str, ty: Option<TypeRef>, mutable: bool, site: BindSite) -> u32 {
        let slot = self.fresh_slot();
        if name != "_"
            && let Some(tracker) = &mut self.locals
        {
            // A `let` binding is assigned only once its statement completes.
            let scope_start = match site {
                BindSite::Let(span) => span.end,
                BindSite::Param(span) | BindSite::Other(span) => span.start,
            };
            tracker.open.push((
                HirLocal {
                    slot,
                    name: String::from(name),
                    scope_start,
                    scope_end: u32::MAX,
                },
                self.scopes.len(),
            ));
        }
        if name != "_" {
            if let Some(rec) = &mut self.rec {
                rec.locals.push(RecLocal {
                    name: String::from(name),
                    site,
                    ty: ty.clone(),
                });
            }
            if let Some(scope) = self.scopes.last_mut() {
                scope.insert(
                    String::from(name),
                    Local {
                        slot,
                        ty,
                        mutable,
                        site,
                    },
                );
            }
        }
        slot
    }

    fn local(&self, name: &str) -> Option<&Local> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    /// Whether `name` resolves to a local declared outside the innermost lambda body.
    fn is_outer_local(&self, name: &str) -> bool {
        let Some(floor) = self.lambda_floor else {
            return false;
        };
        self.scopes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(depth, scope)| scope.contains_key(name).then_some(depth))
            .is_some_and(|depth| depth < floor)
    }

    /// Report `E0313` when `what` would transfer control out of a lambda body.
    fn reject_in_lambda(&mut self, what: &str, span: Span) -> bool {
        if self.lambda_floor.is_some() && self.loop_depth == 0 {
            self.d
                .error("E0313", span, format!("{what} cannot leave a lambda body"));
            return true;
        }
        false
    }

    /// Bind lambda or mock parameters with optional annotations checked against `tys`.
    ///
    /// Returns the parameter slots and whether every annotation matched.
    fn bind_lambda_params(
        &mut self,
        params: &[(String, Option<TypeExpr>, Span)],
        tys: &[TypeRef],
    ) -> (Vec<u32>, bool) {
        let mut ok = true;
        let mut seen = BTreeSet::new();
        let mut slots = Vec::with_capacity(params.len());
        for ((name, ann, span), want) in params.iter().zip(tys) {
            if let Some(ann) = ann {
                match self.g.resolve_annotation(self.module, ann, self.d) {
                    Some(found) if found == *want => {}
                    Some(found) => {
                        let msg = format!(
                            "parameter `{name}` is annotated `{}` but must have type `{}`",
                            self.display(&found),
                            self.display(want)
                        );
                        self.d.error("E0200", *span, msg);
                        ok = false;
                    }
                    None => ok = false,
                }
            }
            if name != "_" && !seen.insert(name.as_str()) {
                self.d.error(
                    "E0104",
                    *span,
                    format!("parameter `{name}` is declared more than once"),
                );
                ok = false;
            }
            slots.push(self.bind(name, Some(want.clone()), false, BindSite::Param(*span)));
        }
        (slots, ok)
    }

    fn is_module_ref(&self, name: &str) -> bool {
        self.local(name).is_none() && self.g.imported_module(self.module, name).is_some()
    }

    /// Whether the body being checked belongs to a bundled `std.*` module.
    fn in_std_module(&self) -> bool {
        self.g
            .graph
            .modules
            .get(self.module)
            .is_some_and(|m| m.name.starts_with("std."))
    }

    fn display(&self, ty: &TypeRef) -> String {
        self.g.display(ty)
    }

    fn mismatch(&mut self, span: Span, want: &TypeRef, found: &TypeRef) {
        let msg = format!(
            "expected `{}`, found `{}`",
            self.display(want),
            self.display(found)
        );
        let label = format!(
            "expected `{}`, found `{}`",
            self.display(want),
            self.display(found)
        );
        self.d
            .report(Diagnostic::error("E0200", span, msg).with_label(label));
    }

    fn record_fields(&self, id: TypeId) -> Option<&'g [FieldDef]> {
        match self.g.table.get(id)? {
            TypeDef::Record { fields, .. } => Some(fields),
            TypeDef::Enum { .. } => None,
        }
    }

    fn enum_variants(&self, id: TypeId) -> Option<&'g [VariantDef]> {
        match self.g.table.get(id)? {
            TypeDef::Enum { variants, .. } => Some(variants),
            TypeDef::Record { .. } => None,
        }
    }

    // ----- functions ----------------------------------------------------------------------

    /// Bind function or property-test parameters in the current scope, reporting duplicates.
    fn bind_params(&mut self, params: &[Param], tys: &[TypeRef]) {
        let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
        for (param, ty) in params.iter().zip(tys.iter()) {
            if param.name != "_" {
                if let Some(prev) = seen.get(param.name.as_str()) {
                    self.d.report(
                        Diagnostic::error(
                            "E0104",
                            param.span,
                            format!("parameter `{}` is declared more than once", param.name),
                        )
                        .with_secondary_label(*prev, "first declared here"),
                    );
                } else {
                    seen.insert(param.name.as_str(), param.span);
                }
            }
            self.bind(
                &param.name,
                Some(ty.clone()),
                false,
                BindSite::Param(param.span),
            );
        }
    }

    fn check_fn(&mut self, entry: &FnEntry<'_>) -> Option<HirFn> {
        let decl = entry.decl;
        self.scopes.push(BTreeMap::new());
        self.bind_params(&decl.params, &entry.sig.params);
        self.ret_span = decl.ret_ty.as_ref().map(|t| t.span);
        let ret = entry.sig.ret.clone();
        let start = self.d.len();
        let body = self.block_against(&decl.body, &ret);
        if let Some(ret_span) = self.ret_span {
            let msg = format!(
                "expected `{}` because of this return type",
                self.display(&ret)
            );
            let at = decl.body.tail.as_ref().map_or(decl.body.span, |t| t.span);
            self.label_mismatch(start, at, ret_span, &msg);
        }
        self.note_end(decl.span.end);
        self.pop_scope();
        let (body, _) = body?;
        let locals = self.locals.take().map(|t| t.done).unwrap_or_default();
        Some(HirFn {
            name: entry.name.clone(),
            is_export: entry.is_export,
            sig: entry.sig.clone(),
            local_count: self.next_slot,
            body,
            span: decl.span,
            locals,
        })
    }

    // ----- blocks and statements ----------------------------------------------------------

    fn block(&mut self, block: &Block, exp: Option<&TypeRef>) -> Option<(HirBlock, bool)> {
        self.scopes.push(BTreeMap::new());
        let result = self.block_inner(block, exp);
        self.note_end(block.span.end);
        self.pop_scope();
        result
    }

    fn block_inner(&mut self, block: &Block, exp: Option<&TypeRef>) -> Option<(HirBlock, bool)> {
        let mut ok = true;
        let mut div = false;
        let mut stmts = Vec::with_capacity(block.stmts.len());
        for stmt in &block.stmts {
            match self.stmt(stmt) {
                Some((hir, stmt_div)) => {
                    div |= stmt_div;
                    stmts.push(hir);
                }
                None => ok = false,
            }
        }
        let (tail, ty) = match &block.tail {
            Some(tail) => {
                let checked = match exp {
                    Some(want) => self.expr_against(tail, want),
                    None => self.expr(tail, None),
                };
                let checked = checked?;
                div |= checked.div;
                let ty = checked.e.ty.clone();
                (Some(bx(checked.e)), ty)
            }
            None if div => (None, exp.cloned().unwrap_or(TypeRef::Unit)),
            None => (None, TypeRef::Unit),
        };
        if !ok {
            return None;
        }
        Some((
            HirBlock {
                stmts,
                tail,
                ty,
                span: block.span,
            },
            div,
        ))
    }

    /// Check a block whose value must have type `want`.
    fn block_against(&mut self, block: &Block, want: &TypeRef) -> Option<(HirBlock, bool)> {
        let (mut hir, div) = self.block(block, Some(want))?;
        if div {
            hir.ty = want.clone();
            return Some((hir, div));
        }
        if hir.ty != *want {
            let span = hir.tail.as_ref().map_or(block.span, |t| t.span);
            let msg = if hir.tail.is_none() {
                format!(
                    "block has no final expression but must produce `{}`",
                    self.display(want)
                )
            } else {
                format!(
                    "expected `{}`, found `{}`",
                    self.display(want),
                    self.display(&hir.ty)
                )
            };
            let label = format!(
                "expected `{}`, found `{}`",
                self.display(want),
                self.display(&hir.ty)
            );
            self.d
                .report(Diagnostic::error("E0200", span, msg).with_label(label));
            return None;
        }
        Some((hir, div))
    }

    #[allow(clippy::too_many_lines)]
    fn stmt(&mut self, stmt: &Stmt) -> Option<(HirStmt, bool)> {
        let span = stmt.span;
        let mk = |kind: HirStmtKind, div: bool| Some((HirStmt { kind, span }, div));
        match &stmt.kind {
            StmtKind::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                let mut ann_failed = false;
                let ann = match ty {
                    Some(te) => {
                        let resolved = self.g.resolve_annotation(self.module, te, self.d);
                        ann_failed = resolved.is_none();
                        resolved
                    }
                    None => None,
                };
                let start = self.d.len();
                let checked = match &ann {
                    Some(want) => self.expr_against(value, want),
                    None => self.expr(value, None),
                };
                if let (Some(te), Some(want)) = (ty, &ann) {
                    let msg = format!(
                        "expected `{}` because of this annotation",
                        self.display(want)
                    );
                    self.label_mismatch(start, value.span, te.span, &msg);
                }
                let site = BindSite::Let(span);
                let Some(checked) = checked else {
                    self.bind(name, None, *mutable, site);
                    return None;
                };
                if ann_failed {
                    self.bind(name, None, *mutable, site);
                    return None;
                }
                let bound_ty = ann.unwrap_or_else(|| checked.e.ty.clone());
                if ty.is_none() && !self.g.check_depth(&bound_ty, value.span, self.d) {
                    self.bind(name, None, *mutable, site);
                    return None;
                }
                let slot = if name == "_" {
                    None
                } else {
                    Some(self.bind(name, Some(bound_ty), *mutable, site))
                };
                mk(
                    HirStmtKind::Let {
                        slot,
                        value: checked.e,
                    },
                    checked.div,
                )
            }
            StmtKind::LetElse {
                pattern,
                value,
                else_block,
            } => self.let_else(pattern, value, else_block, span),
            StmtKind::Assign { target, op, value } => {
                let steps: Vec<PathStep<'_>> = target
                    .steps
                    .iter()
                    .map(|step| match step {
                        morrow_syntax::LValueStep::Field { name, span } => {
                            PathStep::Field(name.as_str(), *span)
                        }
                        morrow_syntax::LValueStep::Index { index, span } => {
                            PathStep::Index(index, *span)
                        }
                    })
                    .collect();
                let place = self.lvalue(&target.root, target.root_span, &steps, target.span);
                let Some((place, mutable)) = place else {
                    let _ = self.expr(value, None);
                    return None;
                };
                if !mutable {
                    self.immutable(
                        &target.root,
                        target.span,
                        format!("cannot assign to immutable binding `{}`", target.root),
                    );
                    let _ = self.expr(value, None);
                    return None;
                }
                if *op != AssignOp::Assign {
                    let allowed = match place.ty {
                        TypeRef::Int => true,
                        TypeRef::Float => *op != AssignOp::RemAssign,
                        TypeRef::String => *op == AssignOp::AddAssign,
                        _ => false,
                    };
                    if !allowed {
                        let msg = format!(
                            "compound assignment is not defined for `{}`",
                            self.display(&place.ty)
                        );
                        self.d.error("E0204", target.span, msg);
                        return None;
                    }
                }
                let want = place.ty.clone();
                let value = self.expr_against(value, &want)?;
                mk(
                    HirStmtKind::Assign {
                        target: place,
                        op: *op,
                        value: value.e,
                    },
                    value.div,
                )
            }
            StmtKind::For {
                var,
                var2,
                iter,
                body,
            } => self.for_stmt(var, var2.as_deref(), iter, body, span),
            StmtKind::WhileLet(w) => self.while_let(w, span),
            StmtKind::While { cond, body } => {
                let cond = self.expr_against(cond, &TypeRef::Bool);
                self.loop_depth = self.loop_depth.saturating_add(1);
                let body = self.block_against(body, &TypeRef::Unit);
                self.loop_depth = self.loop_depth.saturating_sub(1);
                let cond = cond?;
                let (body, _) = body?;
                mk(HirStmtKind::While { cond: cond.e, body }, cond.div)
            }
            StmtKind::Break | StmtKind::Continue => {
                let is_break = matches!(stmt.kind, StmtKind::Break);
                let word = if is_break { "`break`" } else { "`continue`" };
                if self.reject_in_lambda(word, span) {
                    return None;
                }
                if self.loop_depth == 0 {
                    self.d.error(
                        "E0221",
                        span,
                        format!("{word} is only valid inside `for` or `while`"),
                    );
                    return None;
                }
                let kind = if is_break {
                    HirStmtKind::Break
                } else {
                    HirStmtKind::Continue
                };
                mk(kind, true)
            }
            StmtKind::Return(value) => {
                if self.lambda_floor.is_some() {
                    self.d
                        .error("E0313", span, "`return` cannot leave a lambda body");
                    return None;
                }
                let ret = self.ret.clone();
                if let Some(value) = value {
                    let start = self.d.len();
                    let checked = self.expr_against(value, &ret);
                    if let Some(ret_span) = self.ret_span {
                        let msg = format!(
                            "expected `{}` because of this return type",
                            self.display(&ret)
                        );
                        self.label_mismatch(start, value.span, ret_span, &msg);
                    }
                    let value = checked?;
                    mk(HirStmtKind::Return(Some(value.e)), true)
                } else {
                    if ret != TypeRef::Unit {
                        let msg = format!(
                            "`return` without a value in a function returning `{}`",
                            self.display(&ret)
                        );
                        self.d.error("E0200", span, msg);
                        return None;
                    }
                    mk(HirStmtKind::Return(None), true)
                }
            }
            StmtKind::Expr(expr) => {
                let checked = self.expr(expr, None)?;
                if !checked.div && checked.e.ty != TypeRef::Unit {
                    let msg = format!("unused value of type `{}`", self.display(&checked.e.ty));
                    self.d
                        .error_hint("E0230", expr.span, msg, "use `let _ = ...` to discard it");
                    return None;
                }
                mk(HirStmtKind::Expr(checked.e), checked.div)
            }
        }
    }

    /// Add a secondary label at `label_span` to every `E0200` reported since `start` at `at`.
    fn label_mismatch(&mut self, start: usize, at: Span, label_span: Span, message: &str) {
        self.d.amend_since(start, |diag| {
            if diag.code == "E0200" && diag.span == at && diag.labels.is_empty() {
                diag.labels.push(morrow_core::DiagLabel::new(
                    label_span,
                    String::from(message),
                ));
            }
        });
    }

    /// Report `E0210` for mutating the immutable local `root`, pointing at its declaration
    /// and offering a `let` -> `let mut` fix when it is a plain `let` binding.
    fn immutable(&mut self, root: &str, span: Span, message: String) {
        let mut diag = Diagnostic::error("E0210", span, message)
            .with_label("cannot mutate an immutable binding")
            .with_hint(format!("declare it with `let mut {root}`"));
        match self.local(root).map(|l| l.site) {
            Some(BindSite::Let(stmt)) => {
                let kw = Span::new(stmt.source, stmt.start, stmt.start.saturating_add(3));
                diag = diag
                    .with_secondary_label(kw, format!("`{root}` is declared immutable here"))
                    .with_fix(Fix::single(
                        format!("make `{root}` mutable"),
                        Applicability::MachineApplicable,
                        kw,
                        "let mut",
                    ));
            }
            Some(BindSite::Param(param)) => {
                diag = diag
                    .with_secondary_label(param, "parameters are immutable")
                    .with_note(format!(
                        "copy it into a mutable local first: `let mut {root} = {root}`"
                    ));
            }
            Some(BindSite::Other(site)) => {
                diag = diag.with_secondary_label(site, format!("`{root}` is bound immutably here"));
            }
            None => {}
        }
        self.d.report(diag);
    }

    /// `while let PATTERN = value { body }`, lowered to
    /// `while true { let PATTERN = value else { break }; body }`.
    fn while_let(&mut self, w: &WhileLetStmt, span: Span) -> Option<(HirStmt, bool)> {
        let brk_span = w.value.span;
        let brk = Block {
            stmts: alloc::vec![Stmt {
                kind: StmtKind::Break,
                span: brk_span,
            }],
            tail: None,
            span: brk_span,
        };
        self.loop_depth = self.loop_depth.saturating_add(1);
        self.scopes.push(BTreeMap::new());
        let head = self.let_else(&w.pattern, &w.value, &brk, span);
        let body = self.block_against(&w.body, &TypeRef::Unit);
        self.pop_scope();
        self.loop_depth = self.loop_depth.saturating_sub(1);
        let (head, _) = head?;
        let (body, _) = body?;
        let body_span = body.span;
        let loop_body = HirBlock {
            stmts: alloc::vec![
                head,
                HirStmt {
                    kind: HirStmtKind::Expr(HirExpr {
                        kind: HirExprKind::Block(body),
                        ty: TypeRef::Unit,
                        span: body_span,
                    }),
                    span: body_span,
                },
            ],
            tail: None,
            ty: TypeRef::Unit,
            span,
        };
        let cond = HirExpr {
            kind: HirExprKind::Bool(true),
            ty: TypeRef::Bool,
            span,
        };
        Some((
            HirStmt {
                kind: HirStmtKind::While {
                    cond,
                    body: loop_body,
                },
                span,
            },
            false,
        ))
    }

    /// `let PATTERN = value else { diverge }`, lowered to a two-arm `match` whose first arm
    /// binds the pattern's variables into the enclosing scope.
    fn let_else(
        &mut self,
        pattern: &Pattern,
        value: &Expr,
        else_block: &Block,
        span: Span,
    ) -> Option<(HirStmt, bool)> {
        let value = self.expr(value, None);
        let Some(value) = value else {
            let _ = self.block(else_block, None);
            return None;
        };
        let ty = value.e.ty.clone();
        self.scopes.push(BTreeMap::new());
        let mut names = BTreeSet::new();
        let pat = self.pattern(pattern, &ty, &mut names);
        let bindings = self.scopes.pop().unwrap_or_default();
        self.merge_popped_scope();
        let els = self.block(else_block, None);
        if let Some(scope) = self.scopes.last_mut() {
            scope.extend(bindings);
        }
        let pat = pat?;
        let (mut els, els_div) = els?;
        if !els_div {
            self.d.error_hint(
                "E0225",
                else_block.span,
                "the `else` block of `let ... else` must not complete normally",
                "end it with `return`, `break`, or `continue`",
            );
            return None;
        }
        els.ty = TypeRef::Unit;
        let else_span = els.span;
        let arms = alloc::vec![
            HirMatchArm {
                pattern: pat,
                guard: None,
                body: HirExpr {
                    kind: HirExprKind::Unit,
                    ty: TypeRef::Unit,
                    span,
                },
                span,
            },
            HirMatchArm {
                pattern: HirPattern {
                    kind: HirPatternKind::Wildcard,
                    ty,
                    span: else_span,
                },
                guard: None,
                body: HirExpr {
                    kind: HirExprKind::Block(els),
                    ty: TypeRef::Unit,
                    span: else_span,
                },
                span: else_span,
            },
        ];
        let div = value.div;
        let matched = HirExpr {
            kind: HirExprKind::Match {
                scrutinee: bx(value.e),
                arms,
            },
            ty: TypeRef::Unit,
            span,
        };
        Some((
            HirStmt {
                kind: HirStmtKind::Expr(matched),
                span,
            },
            div,
        ))
    }

    #[allow(clippy::too_many_lines)]
    fn for_stmt(
        &mut self,
        var: &str,
        var2: Option<&str>,
        iter: &Expr,
        body: &Block,
        span: Span,
    ) -> Option<(HirStmt, bool)> {
        enum Shape {
            Range(HirExpr, HirExpr, bool),
            List(HirExpr, TypeRef),
            ListIndexed(HirExpr, TypeRef),
            Map(HirExpr, TypeRef, TypeRef),
        }
        let shape = if let ExprKind::Binary {
            op: op @ (BinOp::Range | BinOp::RangeInclusive),
            left,
            right,
        } = &iter.kind
        {
            let lo = self.expr_against(left, &TypeRef::Int);
            let hi = self.expr_against(right, &TypeRef::Int);
            if var2.is_some() {
                self.d.error(
                    "E0204",
                    iter.span,
                    "range iteration binds exactly one variable",
                );
                return None;
            }
            Shape::Range(lo?.e, hi?.e, *op == BinOp::RangeInclusive)
        } else {
            let it = self.expr(iter, None)?;
            match (it.e.ty.clone(), var2) {
                (TypeRef::List(elem), None) => Shape::List(it.e, *elem),
                (TypeRef::List(elem), Some(_)) => Shape::ListIndexed(it.e, *elem),
                (TypeRef::Map(k, v), Some(_)) => Shape::Map(it.e, key_type(k), *v),
                (TypeRef::Map(..), None) => {
                    self.d.error_hint(
                        "E0204",
                        iter.span,
                        "map iteration binds a key and a value",
                        "write `for k, v in map { ... }`",
                    );
                    return None;
                }
                (other, _) => {
                    let msg = format!("cannot iterate over `{}`", self.display(&other));
                    self.d.error("E0204", iter.span, msg);
                    return None;
                }
            }
        };

        self.scopes.push(BTreeMap::new());
        let site = BindSite::Other(span);
        let kind_builder: (u32, Option<u32>) = match &shape {
            Shape::Range(..) => (self.bind(var, Some(TypeRef::Int), false, site), None),
            Shape::List(_, elem) => (self.bind(var, Some(elem.clone()), false, site), None),
            Shape::ListIndexed(_, elem) => {
                let index_slot = self.bind(var, Some(TypeRef::Int), false, site);
                let item_slot = self.bind(var2.unwrap_or("_"), Some(elem.clone()), false, site);
                (index_slot, Some(item_slot))
            }
            Shape::Map(_, k, v) => {
                let key_slot = self.bind(var, Some(k.clone()), false, site);
                let val_slot = self.bind(var2.unwrap_or("_"), Some(v.clone()), false, site);
                (key_slot, Some(val_slot))
            }
        };
        self.loop_depth = self.loop_depth.saturating_add(1);
        let body = self.block_against(body, &TypeRef::Unit);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        self.pop_scope();
        let (body, _) = body?;
        let (first, second) = kind_builder;
        let kind = match shape {
            Shape::Range(start, end, false) => HirStmtKind::ForRange {
                var_slot: first,
                start,
                end,
                body,
            },
            Shape::Range(start, end, true) => HirStmtKind::ForRangeInclusive {
                var_slot: first,
                start,
                end,
                body,
            },
            Shape::List(list, _) => HirStmtKind::ForList {
                item_slot: first,
                list,
                body,
            },
            Shape::ListIndexed(list, _) => HirStmtKind::ForListIndexed {
                index_slot: first,
                item_slot: second.unwrap_or(first),
                list,
                body,
            },
            Shape::Map(map, _, _) => HirStmtKind::ForMap {
                key_slot: first,
                val_slot: second.unwrap_or(first),
                map,
                body,
            },
        };
        Some((HirStmt { kind, span }, false))
    }

    /// Resolve an assignable place `root.steps...`, returning it and whether its root is mutable.
    fn lvalue(
        &mut self,
        root: &str,
        root_span: Span,
        steps: &[PathStep<'_>],
        span: Span,
    ) -> Option<(HirLValue, bool)> {
        if self.is_outer_local(root) {
            self.d.error_hint(
                "E0312",
                root_span,
                format!("a lambda body cannot mutate `{root}` from an enclosing scope"),
                "lambdas may read enclosing locals but not assign or mutate them",
            );
            return None;
        }
        if let Some(local) = self.local(root).cloned() {
            self.record_ref(
                root_span,
                RefTarget::Local {
                    name: String::from(root),
                    site: local.site,
                },
            );
        }
        let Some(local) = self.local(root).cloned() else {
            let known_item = self
                .g
                .items
                .get(self.module)
                .is_some_and(|ns| ns.contains_key(root))
                || self.g.imported_module(self.module, root).is_some();
            if known_item {
                self.d.error(
                    "E0210",
                    root_span,
                    format!("`{root}` is not a local variable and cannot be mutated"),
                );
            } else {
                let locals = self.local_names();
                self.unknown(
                    "E0103",
                    root_span,
                    format!("unknown variable `{root}`"),
                    root,
                    &locals,
                );
            }
            return None;
        };
        let mut ty = local.ty?;
        let mut hir_steps = Vec::with_capacity(steps.len());
        for step in steps {
            match *step {
                PathStep::Field(name, step_span) => {
                    let TypeRef::Record(id) = ty else {
                        let msg = format!("type `{}` has no field `{name}`", self.display(&ty));
                        self.d.error("E0203", step_span, msg);
                        return None;
                    };
                    let (idx, field_ty) = self.field_of(id, name, step_span)?;
                    hir_steps.push(HirLValueStep::Field {
                        field_idx: idx,
                        field_ty: field_ty.clone(),
                        span: step_span,
                    });
                    ty = field_ty;
                }
                PathStep::Index(index, step_span) => match ty {
                    TypeRef::List(elem) => {
                        let index = self.expr_against(index, &TypeRef::Int)?;
                        hir_steps.push(HirLValueStep::ListIndex {
                            index: index.e,
                            elem_ty: (*elem).clone(),
                            span: step_span,
                        });
                        ty = *elem;
                    }
                    TypeRef::Map(k, v) => {
                        let key = self.expr_against(index, &key_type(k))?;
                        hir_steps.push(HirLValueStep::MapIndex {
                            key: key.e,
                            val_ty: (*v).clone(),
                            span: step_span,
                        });
                        ty = *v;
                    }
                    other => {
                        let msg = format!("cannot index into `{}`", self.display(&other));
                        self.d.error("E0204", step_span, msg);
                        return None;
                    }
                },
            }
        }
        Some((
            HirLValue {
                root_slot: local.slot,
                steps: hir_steps,
                ty,
                span,
            },
            local.mutable,
        ))
    }

    fn field_of(&mut self, id: TypeId, name: &str, span: Span) -> Option<(u32, TypeRef)> {
        let fields = self.record_fields(id)?;
        let found = fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == name)
            .and_then(|(i, f)| Some((u32::try_from(i).ok()?, f.ty.clone())));
        match &found {
            None => {
                let msg = format!(
                    "record `{}` has no field `{name}`",
                    self.display(&TypeRef::Record(id))
                );
                let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
                let diag = Diagnostic::error("E0203", span, msg).with_label("unknown field");
                self.d
                    .report(with_suggestion(diag, name, names, Some(span)));
            }
            Some((idx, _)) => self.record_ref(
                span,
                RefTarget::Field {
                    type_id: id,
                    field: *idx,
                },
            ),
        }
        found
    }

    // ----- expressions --------------------------------------------------------------------

    /// Check `expr` and require its type to equal `want` (diverging expressions always fit).
    fn expr_against(&mut self, expr: &Expr, want: &TypeRef) -> Option<Ck> {
        let checked = self.expr(expr, Some(want))?;
        self.coerce(checked, want)
    }

    fn coerce(&mut self, mut checked: Ck, want: &TypeRef) -> Option<Ck> {
        if checked.div {
            checked.e.ty = want.clone();
            return Some(checked);
        }
        if checked.e.ty != *want {
            self.mismatch(checked.e.span, want, &checked.e.ty);
            return None;
        }
        Some(checked)
    }

    /// Whether `expr` needs an expected type to be inferred (`[]`, `[:]`, `None`, `Ok`, `Err`).
    fn needs_context(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::List(items) => items.is_empty(),
            ExprKind::Map(entries) => entries.is_empty(),
            ExprKind::Ident(name) => name == "None" && self.local(name).is_none(),
            ExprKind::Call { callee, .. } => matches!(
                &callee.kind,
                ExprKind::Ident(name) if (name == "Ok" || name == "Err") && self.local(name).is_none()
            ),
            _ => false,
        }
    }

    /// Check `expr` (recording its type in analysis mode).
    fn expr(&mut self, expr: &Expr, exp: Option<&TypeRef>) -> Option<Ck> {
        let checked = self.expr_kind(expr, exp);
        self.note_end(expr.span.end);
        if let (Some(rec), Some(ck)) = (&mut self.rec, &checked) {
            rec.expr_types.push((expr.span, ck.e.ty.clone()));
        }
        checked
    }

    #[allow(clippy::too_many_lines)]
    fn expr_kind(&mut self, expr: &Expr, exp: Option<&TypeRef>) -> Option<Ck> {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Unit => Some(Ck::new(HirExprKind::Unit, TypeRef::Unit, span, false)),
            ExprKind::Bool(b) => Some(Ck::new(HirExprKind::Bool(*b), TypeRef::Bool, span, false)),
            ExprKind::Int(n) => Some(Ck::new(HirExprKind::Int(*n), TypeRef::Int, span, false)),
            ExprKind::Float(f) => {
                if !f.is_finite() {
                    self.d.error("E0204", span, "float literals must be finite");
                    return None;
                }
                Some(Ck::new(HirExprKind::Float(*f), TypeRef::Float, span, false))
            }
            ExprKind::String(s) => Some(Ck::new(
                HirExprKind::String(s.clone()),
                TypeRef::String,
                span,
                false,
            )),
            ExprKind::FString(parts) => self.fstring(parts, span),
            ExprKind::List(items) => self.list_lit(items, exp, span),
            ExprKind::Map(entries) => self.map_lit(entries, exp, span),
            ExprKind::Ident(name) => self.ident(name, exp, span),
            ExprKind::VariantPath {
                module,
                enum_name,
                variant_name,
            } => self.variant_ctor(module.as_deref(), enum_name, variant_name, None, span),
            ExprKind::RecordInit {
                module,
                name,
                fields,
            } => self.record_init(module.as_deref(), name, fields, span),
            ExprKind::Unary { op, expr: inner } => self.unary(*op, inner, exp, span),
            ExprKind::Binary { op, left, right } => self.binary(*op, left, right, span),
            ExprKind::Field {
                target,
                field,
                field_span,
            } => {
                if let ExprKind::Ident(module) = &target.kind
                    && self.is_module_ref(module)
                {
                    return self.module_value(module, field, *field_span, span);
                }
                let target = self.expr(target, None)?;
                let TypeRef::Record(id) = target.e.ty else {
                    let msg = format!(
                        "type `{}` has no field `{field}`",
                        self.display(&target.e.ty)
                    );
                    let methods = method_names(&target.e.ty);
                    let mut diag = Diagnostic::error("E0203", *field_span, msg);
                    if methods.contains(&field.as_str()) {
                        diag =
                            diag.with_hint(format!("`{field}` is a method; call it: `.{field}()`"));
                        self.d.report(diag);
                    } else {
                        self.d.report(with_suggestion(diag, field, methods, None));
                    }
                    return None;
                };
                let (idx, ty) = self.field_of(id, field, *field_span)?;
                Some(Ck::new(
                    HirExprKind::FieldGet {
                        target: bx(target.e),
                        field_idx: idx,
                    },
                    ty,
                    span,
                    target.div,
                ))
            }
            ExprKind::Index { target, index } => {
                let target = self.expr(target, None)?;
                match target.e.ty.clone() {
                    TypeRef::List(elem) => {
                        let index = self.expr_against(index, &TypeRef::Int)?;
                        let div = target.div || index.div;
                        Some(Ck::new(
                            HirExprKind::ListGet {
                                target: bx(target.e),
                                index: bx(index.e),
                            },
                            *elem,
                            span,
                            div,
                        ))
                    }
                    TypeRef::Map(k, v) => {
                        let key = self.expr_against(index, &key_type(k))?;
                        let div = target.div || key.div;
                        Some(Ck::new(
                            HirExprKind::MapGet {
                                target: bx(target.e),
                                key: bx(key.e),
                            },
                            *v,
                            span,
                            div,
                        ))
                    }
                    other => {
                        let msg = format!("cannot index into `{}`", self.display(&other));
                        self.d.error("E0204", span, msg);
                        None
                    }
                }
            }
            ExprKind::Call { callee, args } => self.call(callee, args, exp, span),
            ExprKind::MethodCall {
                receiver,
                method,
                method_span,
                args,
            } => self.method_call(receiver, method, *method_span, args, exp, span),
            ExprKind::Try(inner) => self.try_expr(inner, exp, span),
            ExprKind::If {
                cond,
                then_block,
                else_expr,
            } => self.if_expr(cond, then_block, else_expr.as_deref(), exp, span),
            ExprKind::Match { scrutinee, arms } => self.match_expr(scrutinee, arms, exp, span),
            ExprKind::Block(block) => {
                let (hir, div) = self.block(block, exp)?;
                let ty = hir.ty.clone();
                Some(Ck::new(HirExprKind::Block(hir), ty, span, div))
            }
            ExprKind::RecordUpdate(update) => self.record_update(update, span),
            ExprKind::Lambda { .. } => {
                self.d.error_hint(
                    "E0310",
                    span,
                    "lambdas are only supported as arguments to higher-order collection/Option/Result methods in v0.2",
                    "pass it directly to a method such as `map`, `filter`, or `fold`",
                );
                None
            }
            ExprKind::Pipe { left, right } => self.pipe(left, right, exp, span),
            ExprKind::IfLet {
                pattern,
                value,
                then_block,
                else_expr,
            } => self.if_let(pattern, value, then_block, else_expr.as_deref(), exp, span),
        }
    }

    fn fstring(&mut self, parts: &[StringPart], span: Span) -> Option<Ck> {
        let mut ok = true;
        let mut div = false;
        let mut out = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                StringPart::Literal(text) => {
                    if !text.is_empty() {
                        out.push(HirExpr {
                            kind: HirExprKind::String(text.clone()),
                            ty: TypeRef::String,
                            span,
                        });
                    }
                }
                StringPart::Expr(expr) => match self.expr(expr, None) {
                    Some(checked) => {
                        let printable = matches!(
                            checked.e.ty,
                            TypeRef::Int | TypeRef::Float | TypeRef::Bool | TypeRef::String
                        );
                        if !printable && !checked.div {
                            let msg = format!(
                                "cannot interpolate a value of type `{}`",
                                self.display(&checked.e.ty)
                            );
                            self.d.error_hint(
                                "E0204",
                                expr.span,
                                msg,
                                "only `Int`, `Float`, `Bool`, and `String` can be interpolated",
                            );
                            ok = false;
                        }
                        div |= checked.div;
                        out.push(checked.e);
                    }
                    None => ok = false,
                },
            }
        }
        if !ok {
            return None;
        }
        Some(Ck::new(
            HirExprKind::FString(out),
            TypeRef::String,
            span,
            div,
        ))
    }

    fn list_lit(&mut self, items: &[Expr], exp: Option<&TypeRef>, span: Span) -> Option<Ck> {
        let hint = match exp {
            Some(TypeRef::List(elem)) => Some((**elem).clone()),
            _ => None,
        };
        let Some((first, rest)) = items.split_first() else {
            return match (hint, exp) {
                (Some(elem), _) => Some(Ck::new(
                    HirExprKind::List(Vec::new()),
                    TypeRef::List(bx(elem)),
                    span,
                    false,
                )),
                (None, Some(other)) => {
                    let msg = format!("expected `{}`, found a list", self.display(other));
                    self.d.error("E0200", span, msg);
                    None
                }
                (None, None) => {
                    self.d.error_hint(
                        "E0201",
                        span,
                        "cannot infer the element type of an empty list",
                        "add a type annotation, e.g. `let xs: List<Int> = []`",
                    );
                    None
                }
            };
        };
        let first = match &hint {
            Some(elem) => self.expr_against(first, elem),
            None => self.expr(first, None),
        };
        let elem_ty = hint.or_else(|| first.as_ref().map(|c| c.e.ty.clone()));
        let mut ok = first.is_some();
        let mut div = false;
        let mut out = Vec::with_capacity(items.len());
        if let Some(first) = first {
            div |= first.div;
            out.push(first.e);
        }
        let elem_ty = elem_ty?;
        for item in rest {
            match self.expr_against(item, &elem_ty) {
                Some(checked) => {
                    div |= checked.div;
                    out.push(checked.e);
                }
                None => ok = false,
            }
        }
        if !ok {
            return None;
        }
        Some(Ck::new(
            HirExprKind::List(out),
            TypeRef::List(bx(elem_ty)),
            span,
            div,
        ))
    }

    fn map_lit(
        &mut self,
        entries: &[(Expr, Expr)],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let hint = match exp {
            Some(TypeRef::Map(k, v)) => Some((*k, (**v).clone())),
            _ => None,
        };
        let Some(((first_k, first_v), rest)) = entries.split_first() else {
            return match (hint, exp) {
                (Some((k, v)), _) => Some(Ck::new(
                    HirExprKind::Map(Vec::new()),
                    TypeRef::Map(k, bx(v)),
                    span,
                    false,
                )),
                (None, Some(other)) => {
                    let msg = format!("expected `{}`, found a map", self.display(other));
                    self.d.error("E0200", span, msg);
                    None
                }
                (None, None) => {
                    self.d.error_hint(
                        "E0201",
                        span,
                        "cannot infer the key and value types of an empty map",
                        "add a type annotation, e.g. `let m: Map<String, Int> = [:]`",
                    );
                    None
                }
            };
        };
        let (key_kind, val_ty, first) = if let Some((k, v)) = hint {
            let key = self.expr_against(first_k, &key_type(k));
            let val = self.expr_against(first_v, &v);
            (k, v, key.zip(val))
        } else {
            let key = self.expr(first_k, None)?;
            let key_kind = match key.e.ty {
                TypeRef::Int => MapKeyType::Int,
                TypeRef::String => MapKeyType::String,
                _ => {
                    let msg = format!(
                        "map keys must be `Int` or `String`, found `{}`",
                        self.display(&key.e.ty)
                    );
                    self.d.error("E0205", first_k.span, msg);
                    return None;
                }
            };
            let val = self.expr(first_v, None)?;
            let val_ty = val.e.ty.clone();
            (key_kind, val_ty, Some((key, val)))
        };
        let mut ok = first.is_some();
        let mut div = false;
        let mut out = Vec::with_capacity(entries.len());
        if let Some((k, v)) = first {
            div |= k.div || v.div;
            out.push((k.e, v.e));
        }
        let key_ty = key_type(key_kind);
        for (k, v) in rest {
            let key = self.expr_against(k, &key_ty);
            let val = self.expr_against(v, &val_ty);
            match key.zip(val) {
                Some((key, val)) => {
                    div |= key.div || val.div;
                    out.push((key.e, val.e));
                }
                None => ok = false,
            }
        }
        if !ok {
            return None;
        }
        Some(Ck::new(
            HirExprKind::Map(out),
            TypeRef::Map(key_kind, bx(val_ty)),
            span,
            div,
        ))
    }

    fn const_value(&self, idx: u32, span: Span) -> Option<Ck> {
        let entry = self
            .g
            .consts
            .get(usize::try_from(idx).ok()?)
            .and_then(Option::as_ref)?;
        Some(Ck::new(
            lit_kind(entry.value, span),
            entry.ty.clone(),
            span,
            false,
        ))
    }

    fn ident(&mut self, name: &str, exp: Option<&TypeRef>, span: Span) -> Option<Ck> {
        if let Some(local) = self.local(name).cloned() {
            self.record_ref(
                span,
                RefTarget::Local {
                    name: String::from(name),
                    site: local.site,
                },
            );
            let ty = local.ty?;
            return Some(Ck::new(HirExprKind::Local(local.slot), ty, span, false));
        }
        match name {
            "None" => {
                return match exp {
                    Some(TypeRef::Option(inner)) => Some(Ck::new(
                        HirExprKind::VariantInit {
                            type_id: OPTION_TYPE_ID,
                            variant_idx: 0,
                            args: Vec::new(),
                        },
                        TypeRef::Option(inner.clone()),
                        span,
                        false,
                    )),
                    Some(other) => {
                        let msg = format!("expected `{}`, found `None`", self.display(other));
                        self.d.error("E0200", span, msg);
                        None
                    }
                    None => {
                        self.d.error_hint(
                            "E0201",
                            span,
                            "cannot infer the type of `None`",
                            "add a type annotation, e.g. `let x: Option<Int> = None`",
                        );
                        None
                    }
                };
            }
            "Some" | "Ok" | "Err" => {
                self.d.error(
                    "E0207",
                    span,
                    format!("`{name}` requires a payload: `{name}(value)`"),
                );
                return None;
            }
            _ => {}
        }
        match self.g.lookup_name(self.module, None, name, span, self.d) {
            crate::resolve::Lookup::Found(entry) => {
                self.record_item(span, self.module, name, entry.kind);
                self.item_value(entry.kind, name, span)
            }
            crate::resolve::Lookup::Reported => None,
            crate::resolve::Lookup::Missing => {
                if self.g.imported_module(self.module, name).is_some() {
                    self.d.error(
                        "E0207",
                        span,
                        format!("module `{name}` cannot be used as a value"),
                    );
                } else {
                    let mut candidates = self.local_names();
                    let items = self.g.item_names(self.module, false);
                    candidates.extend(items.into_iter().map(String::from));
                    self.unknown(
                        "E0103",
                        span,
                        format!("unknown name `{name}`"),
                        name,
                        &candidates,
                    );
                }
                None
            }
        }
    }

    fn item_value(&mut self, kind: ItemKind, name: &str, span: Span) -> Option<Ck> {
        match kind {
            ItemKind::Const(idx) => self.const_value(idx, span),
            ItemKind::Fn(_) | ItemKind::Extern(_) => {
                self.d.error_hint(
                    "E0207",
                    span,
                    format!("function `{name}` is not a value"),
                    format!("call it: `{name}(...)`"),
                );
                None
            }
            ItemKind::Record(_) | ItemKind::Enum(_) | ItemKind::TypeAlias(_) => {
                self.d.error(
                    "E0207",
                    span,
                    format!("type `{name}` cannot be used as a value"),
                );
                None
            }
        }
    }

    /// `module.NAME` used as a value.
    fn module_value(
        &mut self,
        module: &str,
        name: &str,
        name_span: Span,
        span: Span,
    ) -> Option<Ck> {
        match self
            .g
            .lookup_name(self.module, Some(module), name, name_span, self.d)
        {
            Lookup::Found(entry) => {
                let target = self.item_module(Some(module));
                self.record_item(name_span, target, name, entry.kind);
                let mut checked = self.item_value(entry.kind, name, name_span)?;
                checked.e.span = span;
                Some(checked)
            }
            Lookup::Reported | Lookup::Missing => None,
        }
    }

    fn args_against(
        &mut self,
        args: &[Expr],
        params: &[TypeRef],
        what: &str,
        span: Span,
    ) -> Option<(Vec<HirExpr>, bool)> {
        if args.len() != params.len() {
            self.d.error(
                "E0202",
                span,
                format!(
                    "{what} expects {} argument(s) but {} were supplied",
                    params.len(),
                    args.len()
                ),
            );
            for arg in args {
                let _ = self.expr(arg, None);
            }
            return None;
        }
        let mut ok = true;
        let mut div = false;
        let mut out = Vec::with_capacity(args.len());
        for (arg, param) in args.iter().zip(params) {
            match self.expr_against(arg, param) {
                Some(checked) => {
                    div |= checked.div;
                    out.push(checked.e);
                }
                None => ok = false,
            }
        }
        ok.then_some((out, div))
    }

    fn call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        match &callee.kind {
            ExprKind::Ident(name) if self.local(name).is_none() => {
                if matches!(name.as_str(), "Some" | "Ok" | "Err" | "None") {
                    return self.prelude_call(name, args, exp, span);
                }
                if matches!(name.as_str(), "assert" | "assert_eq") && !self.is_item(name) {
                    return self.assert_call(name, args, span);
                }
                self.call_item(None, name, callee.span, args, span)
            }
            ExprKind::Field {
                target,
                field,
                field_span,
            } if matches!(&target.kind, ExprKind::Ident(m) if self.local(m).is_none()) => {
                let ExprKind::Ident(module) = &target.kind else {
                    return None;
                };
                self.call_item(Some(module), field, *field_span, args, span)
            }
            ExprKind::VariantPath {
                module,
                enum_name,
                variant_name,
            } => self.variant_ctor(module.as_deref(), enum_name, variant_name, Some(args), span),
            _ => {
                if let ExprKind::Ident(name) = &callee.kind {
                    self.d.error(
                        "E0207",
                        callee.span,
                        format!("local `{name}` is not callable"),
                    );
                } else {
                    self.d
                        .error("E0207", callee.span, "expression is not callable");
                }
                for arg in args {
                    let _ = self.expr(arg, None);
                }
                None
            }
        }
    }

    fn prelude_call(
        &mut self,
        name: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        if name == "None" {
            self.d
                .error("E0202", span, "`None` does not take arguments");
            return None;
        }
        let [arg] = args else {
            self.d.error(
                "E0202",
                span,
                format!("`{name}` expects exactly 1 argument"),
            );
            return None;
        };
        if name == "Some" {
            let hint = match exp {
                Some(TypeRef::Option(inner)) => Some((**inner).clone()),
                _ => None,
            };
            let inner = match &hint {
                Some(t) => self.expr_against(arg, t)?,
                None => self.expr(arg, None)?,
            };
            let ty = TypeRef::Option(bx(inner.e.ty.clone()));
            Some(Ck::new(
                HirExprKind::VariantInit {
                    type_id: OPTION_TYPE_ID,
                    variant_idx: 1,
                    args: alloc::vec![inner.e],
                },
                ty,
                span,
                inner.div,
            ))
        } else {
            let is_ok = name == "Ok";
            let Some(TypeRef::Result(ok_ty, err_ty)) = exp else {
                let _ = self.expr(arg, None);
                if let Some(other) = exp {
                    let msg = format!("expected `{}`, found `{name}(...)`", self.display(other));
                    self.d.error("E0200", span, msg);
                } else {
                    self.d.error_hint(
                        "E0201",
                        span,
                        format!("cannot infer the full `Result` type of `{name}(...)`"),
                        "add a type annotation, e.g. `let r: Result<Int, String> = ...`",
                    );
                }
                return None;
            };
            let payload_ty = if is_ok { &**ok_ty } else { &**err_ty };
            let inner = self.expr_against(arg, payload_ty)?;
            Some(Ck::new(
                HirExprKind::VariantInit {
                    type_id: RESULT_TYPE_ID,
                    variant_idx: u8::from(!is_ok),
                    args: alloc::vec![inner.e],
                },
                TypeRef::Result(ok_ty.clone(), err_ty.clone()),
                span,
                inner.div,
            ))
        }
    }

    #[allow(clippy::too_many_lines)]
    fn call_item(
        &mut self,
        qualifier: Option<&str>,
        name: &str,
        name_span: Span,
        args: &[Expr],
        span: Span,
    ) -> Option<Ck> {
        let g = self.g;
        let entry = match g.lookup_name(self.module, qualifier, name, name_span, self.d) {
            Lookup::Found(entry) => entry,
            Lookup::Reported => {
                for arg in args {
                    let _ = self.expr(arg, None);
                }
                return None;
            }
            Lookup::Missing => {
                let mut candidates: Vec<&str> = g
                    .items
                    .get(self.module)
                    .map(|ns| {
                        ns.iter()
                            .filter(|(_, e)| {
                                matches!(
                                    e.kind,
                                    ItemKind::Fn(_) | ItemKind::Extern(_) | ItemKind::Record(_)
                                )
                            })
                            .map(|(n, _)| *n)
                            .collect()
                    })
                    .unwrap_or_default();
                candidates.extend(["assert", "assert_eq", "Some", "Ok", "Err"]);
                self.unknown(
                    "E0103",
                    name_span,
                    format!("unknown function `{name}`"),
                    name,
                    &candidates,
                );
                for arg in args {
                    let _ = self.expr(arg, None);
                }
                return None;
            }
        };
        let target_module = self.item_module(qualifier);
        self.record_item(name_span, target_module, name, entry.kind);
        match entry.kind {
            ItemKind::Fn(idx) => {
                let f = g.fns.get(usize::try_from(idx).ok()?)?;
                if !f.sig_ok {
                    return None;
                }
                let what = format!("function `{name}`");
                let (args, div) = self.args_against(args, &f.sig.params, &what, span)?;
                Some(Ck::new(
                    HirExprKind::CallFn {
                        func_idx: idx,
                        args,
                    },
                    f.sig.ret.clone(),
                    span,
                    div,
                ))
            }
            ItemKind::Extern(idx) => {
                let i = usize::try_from(idx).ok()?;
                let ext = g.externs.get(i)?;
                if !g.extern_ok.get(i).copied().unwrap_or(false) {
                    return None;
                }
                let what = format!("extern function `{name}`");
                let (args, div) = self.args_against(args, &ext.sig.params, &what, span)?;
                Some(Ck::new(
                    HirExprKind::CallExtern {
                        extern_idx: idx,
                        args,
                    },
                    ext.sig.ret.clone(),
                    span,
                    div,
                ))
            }
            ItemKind::Record(id) => self.call_item_record(id, name, args, span),
            ItemKind::Enum(_) => {
                self.d.error_hint(
                    "E0207",
                    span,
                    format!("enum `{name}` is not callable"),
                    format!("construct a variant with `{name}::Variant(...)`"),
                );
                None
            }
            ItemKind::Const(_) => {
                self.d
                    .error("E0207", span, format!("constant `{name}` is not callable"));
                None
            }
            ItemKind::TypeAlias(idx) => {
                if let Some(TypeRef::Record(id)) = self.g.alias_type(idx) {
                    return self.call_item_record(id, name, args, span);
                }
                self.d.error(
                    "E0207",
                    span,
                    format!("type alias `{name}` is not callable"),
                );
                None
            }
        }
    }

    /// `Name()` for a field-less record (other records need named fields).
    fn call_item_record(
        &mut self,
        id: TypeId,
        name: &str,
        args: &[Expr],
        span: Span,
    ) -> Option<Ck> {
        let fields = self.record_fields(id)?;
        let all_defaulted = (0..fields.len()).all(|i| self.g.has_field_default(id, i));
        if args.is_empty() && !fields.is_empty() && all_defaulted {
            return self.record_init_of(id, name, &[], span);
        }
        if !fields.is_empty() || !args.is_empty() {
            self.d.error_hint(
                "E0206",
                span,
                format!("record `{name}` must be constructed with named fields"),
                format!("write `{name}(field: value, ...)`"),
            );
            return None;
        }
        Some(Ck::new(
            HirExprKind::RecordInit {
                type_id: id,
                fields: Vec::new(),
            },
            TypeRef::Record(id),
            span,
            false,
        ))
    }

    fn resolve_enum(
        &mut self,
        qualifier: Option<&str>,
        enum_name: &str,
        span: Span,
    ) -> Option<TypeId> {
        match self
            .g
            .lookup(self.module, qualifier, enum_name, span, self.d)
        {
            Lookup::Found(entry) => {
                let target = self.item_module(qualifier);
                self.record_item(span, target, enum_name, entry.kind);
                match entry.kind {
                    ItemKind::Enum(id) => Some(id),
                    ItemKind::TypeAlias(idx) => match self.g.alias_type(idx) {
                        Some(TypeRef::Enum(id)) => Some(id),
                        Some(_) => {
                            self.d
                                .error("E0103", span, format!("`{enum_name}` is not an enum"));
                            None
                        }
                        None => None,
                    },
                    _ => {
                        self.d
                            .error("E0103", span, format!("`{enum_name}` is not an enum"));
                        None
                    }
                }
            }
            Lookup::Reported => None,
            Lookup::Missing => {
                let names = self.type_item_names(|k| matches!(k, ItemKind::Enum(_)));
                let diag = Diagnostic::error("E0103", span, format!("unknown enum `{enum_name}`"));
                self.d.report(with_suggestion(diag, enum_name, names, None));
                None
            }
        }
    }

    fn variant_of(
        &mut self,
        id: TypeId,
        enum_name: &str,
        variant_name: &str,
        span: Span,
    ) -> Option<(u8, &'g [TypeRef])> {
        let variants = self.enum_variants(id)?;
        let found = variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.name == variant_name)
            .and_then(|(i, v)| Some((u8::try_from(i).ok()?, v.payload.as_slice())));
        match &found {
            None => {
                let names: Vec<&str> = variants.iter().map(|v| v.name.as_str()).collect();
                let diag = Diagnostic::error(
                    "E0203",
                    span,
                    format!("enum `{enum_name}` has no variant `{variant_name}`"),
                );
                self.d
                    .report(with_suggestion(diag, variant_name, names, None));
            }
            Some((idx, _)) => self.record_ref(
                span,
                RefTarget::Variant {
                    type_id: id,
                    variant: *idx,
                },
            ),
        }
        found
    }

    /// Names of items of the current module whose kind satisfies `keep`.
    fn type_item_names(&self, keep: impl Fn(ItemKind) -> bool) -> Vec<&'g str> {
        self.g
            .items
            .get(self.module)
            .map(|ns| {
                ns.iter()
                    .filter(|(_, e)| keep(e.kind) || matches!(e.kind, ItemKind::TypeAlias(_)))
                    .map(|(n, _)| *n)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn variant_ctor(
        &mut self,
        qualifier: Option<&str>,
        enum_name: &str,
        variant_name: &str,
        args: Option<&[Expr]>,
        span: Span,
    ) -> Option<Ck> {
        let id = self.resolve_enum(qualifier, enum_name, span)?;
        let (variant_idx, payload) = self.variant_of(id, enum_name, variant_name, span)?;
        let what = format!("variant `{enum_name}::{variant_name}`");
        let (args, div) = if let Some(args) = args {
            self.args_against(args, payload, &what, span)?
        } else {
            if !payload.is_empty() {
                self.d.error(
                    "E0202",
                    span,
                    format!("{what} expects {} argument(s)", payload.len()),
                );
                return None;
            }
            (Vec::new(), false)
        };
        Some(Ck::new(
            HirExprKind::VariantInit {
                type_id: id,
                variant_idx,
                args,
            },
            TypeRef::Enum(id),
            span,
            div,
        ))
    }

    fn record_init(
        &mut self,
        qualifier: Option<&str>,
        name: &str,
        fields: &[(String, Expr, Span)],
        span: Span,
    ) -> Option<Ck> {
        let id = self.resolve_record(qualifier, name, span)?;
        self.record_init_of(id, name, fields, span)
    }

    /// Construct record `id` from named `fields`, filling omitted fields from defaults.
    #[allow(clippy::too_many_lines)]
    fn record_init_of(
        &mut self,
        id: TypeId,
        name: &str,
        fields: &[(String, Expr, Span)],
        span: Span,
    ) -> Option<Ck> {
        let decl_fields = self.record_fields(id)?;
        let mut values: Vec<Option<HirExpr>> = alloc::vec![None; decl_fields.len()];
        let mut source_order: Vec<usize> = Vec::with_capacity(fields.len());
        let mut ok = true;
        let mut div = false;
        for (field_name, value, field_span) in fields {
            let Some(idx) = decl_fields.iter().position(|f| f.name == *field_name) else {
                let names: Vec<&str> = decl_fields.iter().map(|f| f.name.as_str()).collect();
                let diag = Diagnostic::error(
                    "E0206",
                    *field_span,
                    format!("record `{name}` has no field `{field_name}`"),
                );
                self.d
                    .report(with_suggestion(diag, field_name, names, None));
                let _ = self.expr(value, None);
                ok = false;
                continue;
            };
            if let Ok(field) = u32::try_from(idx) {
                self.record_ref(*field_span, RefTarget::Field { type_id: id, field });
            }
            if values.get(idx).is_some_and(Option::is_some) || source_order.contains(&idx) {
                self.d.error(
                    "E0206",
                    *field_span,
                    format!("field `{field_name}` is specified more than once"),
                );
                let _ = self.expr(value, None);
                ok = false;
                continue;
            }
            source_order.push(idx);
            let want = decl_fields.get(idx).map(|f| f.ty.clone())?;
            match self.expr_against(value, &want) {
                Some(checked) => {
                    div |= checked.div;
                    if let Some(slot) = values.get_mut(idx) {
                        *slot = Some(checked.e);
                    }
                }
                None => ok = false,
            }
        }
        let missing: Vec<&str> = decl_fields
            .iter()
            .enumerate()
            .filter(|(i, _)| !source_order.contains(i) && !self.g.has_field_default(id, *i))
            .map(|(_, f)| f.name.as_str())
            .collect();
        if !missing.is_empty() {
            let list = missing.join("`, `");
            self.d.error(
                "E0206",
                span,
                format!("record `{name}` is missing field(s) `{list}`"),
            );
            return None;
        }
        if !ok {
            return None;
        }
        // Omitted fields take their declared default, checked once in the declaring module.
        let mut first_alloc_default: Option<usize> = None;
        for idx in 0..values.len() {
            if values.get(idx).is_some_and(Option::is_some) {
                continue;
            }
            let Some(mut default) = self.field_default(id, idx) else {
                // The default failed to check; it was reported at the declaration.
                return None;
            };
            restamp(&mut default, span);
            if !is_trivial(&default) && first_alloc_default.is_none() {
                first_alloc_default = Some(idx);
            }
            if let Some(slot) = values.get_mut(idx) {
                *slot = Some(default);
            }
        }
        let mut values: Vec<HirExpr> = values.into_iter().collect::<Option<Vec<_>>>()?;

        // Fields are stored in declaration order but evaluated in source order, before any
        // default. Trivial operands (literals and local reads) are order-independent; if the
        // non-trivial explicit operands appear out of declaration order, or one follows an
        // allocating default, hoist them into fresh locals in source order so side effects
        // and traps keep their written order. Defaults are pure, so their own order (and the
        // hoisting inside a default) never matters.
        let nontrivial: Vec<usize> = source_order
            .iter()
            .copied()
            .filter(|idx| values.get(*idx).is_some_and(|e| !is_trivial(e)))
            .collect();
        let in_order = nontrivial.windows(2).all(|w| match w {
            [a, b] => a < b,
            _ => true,
        }) && first_alloc_default
            .is_none_or(|first| nontrivial.iter().all(|idx| *idx < first));
        let ty = TypeRef::Record(id);
        if in_order || self.in_default {
            return Some(Ck::new(
                HirExprKind::RecordInit {
                    type_id: id,
                    fields: values,
                },
                ty,
                span,
                div,
            ));
        }
        let mut stmts = Vec::with_capacity(nontrivial.len());
        for idx in nontrivial {
            let slot = self.fresh_slot();
            let Some(value) = values.get_mut(idx) else {
                continue;
            };
            let local = HirExpr {
                kind: HirExprKind::Local(slot),
                ty: value.ty.clone(),
                span: value.span,
            };
            let value = core::mem::replace(value, local);
            stmts.push(HirStmt {
                span: value.span,
                kind: HirStmtKind::Let {
                    slot: Some(slot),
                    value,
                },
            });
        }
        let init = HirExpr {
            kind: HirExprKind::RecordInit {
                type_id: id,
                fields: values,
            },
            ty: ty.clone(),
            span,
        };
        let block = HirBlock {
            stmts,
            tail: Some(bx(init)),
            ty: ty.clone(),
            span,
        };
        Some(Ck::new(HirExprKind::Block(block), ty, span, div))
    }

    // ----- v0.2 expression forms ----------------------------------------------------------

    /// Whether `name` is a top-level item of the current module.
    fn is_item(&self, name: &str) -> bool {
        self.g
            .items
            .get(self.module)
            .is_some_and(|ns| ns.contains_key(name))
    }

    /// Prelude `assert(cond)` and `assert_eq(a, b)`, both evaluating to `Unit`.
    fn assert_call(&mut self, name: &str, args: &[Expr], span: Span) -> Option<Ck> {
        let (kind, div) = match (name, args) {
            ("assert", [cond]) => {
                let cond = self.expr_against(cond, &TypeRef::Bool)?;
                (HirStmtKind::Assert { cond: cond.e }, cond.div)
            }
            ("assert_eq", [left, right]) => {
                let (l, r) = self.same_operands(left, right)?;
                let div = l.div || r.div;
                (
                    HirStmtKind::AssertEq {
                        left: l.e,
                        right: r.e,
                    },
                    div,
                )
            }
            _ => {
                let want = if name == "assert" { 1 } else { 2 };
                self.d.error(
                    "E0202",
                    span,
                    format!("`{name}` expects exactly {want} argument(s)"),
                );
                for arg in args {
                    let _ = self.expr(arg, None);
                }
                return None;
            }
        };
        let block = HirBlock {
            stmts: alloc::vec![HirStmt { kind, span }],
            tail: None,
            ty: TypeRef::Unit,
            span,
        };
        Some(Ck::new(HirExprKind::Block(block), TypeRef::Unit, span, div))
    }

    fn resolve_record(
        &mut self,
        qualifier: Option<&str>,
        name: &str,
        span: Span,
    ) -> Option<TypeId> {
        match self.g.lookup(self.module, qualifier, name, span, self.d) {
            Lookup::Found(entry) => {
                let target = self.item_module(qualifier);
                self.record_item(span, target, name, entry.kind);
                match entry.kind {
                    ItemKind::Record(id) => Some(id),
                    ItemKind::TypeAlias(idx) => match self.g.alias_type(idx) {
                        Some(TypeRef::Record(id)) => Some(id),
                        Some(_) => {
                            self.d
                                .error("E0103", span, format!("`{name}` is not a record"));
                            None
                        }
                        None => None,
                    },
                    _ => {
                        self.d
                            .error("E0103", span, format!("`{name}` is not a record"));
                        None
                    }
                }
            }
            Lookup::Reported => None,
            Lookup::Missing => {
                let names = self.type_item_names(|k| matches!(k, ItemKind::Record(_)));
                let diag = Diagnostic::error("E0103", span, format!("unknown record `{name}`"));
                self.d.report(with_suggestion(diag, name, names, None));
                None
            }
        }
    }

    /// `Record(..base, field: value, ...)`: copy `base` with the listed fields replaced.
    fn record_update(&mut self, update: &RecordUpdateExpr, span: Span) -> Option<Ck> {
        let name = update.name.as_str();
        let Some(id) = self.resolve_record(update.module.as_deref(), name, span) else {
            let _ = self.expr(&update.base, None);
            return None;
        };
        let ty = TypeRef::Record(id);
        let base = self.expr_against(&update.base, &ty);
        let decl_fields = self.record_fields(id)?;
        if update.fields.is_empty() {
            self.d.error_hint(
                "E0206",
                span,
                format!("record update `{name}(..base)` must override at least one field"),
                "use the base value directly when nothing changes",
            );
            return None;
        }
        let mut ok = base.is_some();
        let mut div = base.as_ref().is_some_and(|b| b.div);
        let mut overrides: Vec<(u32, HirExpr)> = Vec::with_capacity(update.fields.len());
        for (field_name, value, field_span) in &update.fields {
            let Some(idx) = decl_fields.iter().position(|f| f.name == *field_name) else {
                self.d.error(
                    "E0206",
                    *field_span,
                    format!("record `{name}` has no field `{field_name}`"),
                );
                let _ = self.expr(value, None);
                ok = false;
                continue;
            };
            let idx32 = u32::try_from(idx).ok()?;
            if overrides.iter().any(|(i, _)| *i == idx32) {
                self.d.error(
                    "E0206",
                    *field_span,
                    format!("field `{field_name}` is specified more than once"),
                );
                let _ = self.expr(value, None);
                ok = false;
                continue;
            }
            let want = decl_fields.get(idx).map(|f| f.ty.clone())?;
            match self.expr_against(value, &want) {
                Some(checked) => {
                    div |= checked.div;
                    overrides.push((idx32, checked.e));
                }
                None => ok = false,
            }
        }
        if !ok {
            return None;
        }
        let base = base?;
        Some(Ck::new(
            HirExprKind::RecordUpdate {
                type_id: id,
                base: bx(base.e),
                overrides,
            },
            ty,
            span,
            div,
        ))
    }

    /// `left |> right`: desugar into a call with `left` as the first argument,
    /// or into a built-in/combinator method call when `right` names a known method
    /// not shadowed by a top-level item in the current module.
    fn pipe(&mut self, left: &Expr, right: &Expr, exp: Option<&TypeRef>, span: Span) -> Option<Ck> {
        let with_left = |args: &[Expr]| {
            let mut all = Vec::with_capacity(args.len().saturating_add(1));
            all.push(left.clone());
            all.extend(args.iter().cloned());
            all
        };
        let kind = match &right.kind {
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(name) = &callee.kind
                    && Self::is_pipe_method(name)
                    && matches!(
                        self.g.lookup(self.module, None, name, callee.span, self.d),
                        Lookup::Missing
                    )
                {
                    ExprKind::MethodCall {
                        receiver: bx(left.clone()),
                        method: name.clone(),
                        method_span: callee.span,
                        args: args.clone(),
                    }
                } else {
                    ExprKind::Call {
                        callee: callee.clone(),
                        args: with_left(args),
                    }
                }
            }
            ExprKind::MethodCall {
                receiver,
                method,
                method_span,
                args,
            } if matches!(&receiver.kind, ExprKind::Ident(m) if self.is_module_ref(m)) => {
                ExprKind::MethodCall {
                    receiver: receiver.clone(),
                    method: method.clone(),
                    method_span: *method_span,
                    args: with_left(args),
                }
            }
            ExprKind::Ident(name)
                if Self::is_pipe_method(name)
                    && matches!(
                        self.g.lookup(self.module, None, name, right.span, self.d),
                        Lookup::Missing
                    ) =>
            {
                ExprKind::MethodCall {
                    receiver: bx(left.clone()),
                    method: name.clone(),
                    method_span: right.span,
                    args: Vec::new(),
                }
            }
            ExprKind::Ident(_) | ExprKind::Field { .. } | ExprKind::VariantPath { .. } => {
                ExprKind::Call {
                    callee: bx(right.clone()),
                    args: alloc::vec![left.clone()],
                }
            }
            _ => {
                self.d.error_hint(
                    "E0207",
                    right.span,
                    "right-hand side of `|>` must be a function call or function name",
                    "write `value |> f(args)` or `value |> f`",
                );
                let _ = self.expr(left, None);
                return None;
            }
        };
        self.expr(&Expr { kind, span }, exp)
    }

    fn is_pipe_method(name: &str) -> bool {
        matches!(
            name,
            "map"
                | "filter"
                | "fold"
                | "any"
                | "all"
                | "find"
                | "flat_map"
                | "sort_by_key"
                | "group_by"
                | "and_then"
                | "ok_or"
                | "map_err"
                | "sort"
                | "reverse"
                | "first"
                | "last"
                | "len"
                | "join"
                | "trim"
                | "lines"
                | "to_json"
                | "parse_json"
                | "digest"
                | "sha256"
                | "matches_glob"
                | "to_string"
                | "split"
                | "replace"
                | "starts_with"
                | "ends_with"
                | "contains"
                | "strip_prefix"
                | "strip_suffix"
                | "keys"
                | "values"
        )
    }

    /// `if let PATTERN = value { ... } else ...`, lowered to a two-arm `match`.
    #[allow(clippy::too_many_arguments, clippy::option_if_let_else)]
    fn if_let(
        &mut self,
        pattern: &Pattern,
        value: &Expr,
        then_block: &Block,
        else_expr: Option<&Expr>,
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let value = self.expr(value, None)?;
        let scrut_ty = value.e.ty.clone();
        self.scopes.push(BTreeMap::new());
        let mut names = BTreeSet::new();
        let pat = self.pattern(pattern, &scrut_ty, &mut names);
        let want_then = if else_expr.is_none() {
            Some(TypeRef::Unit)
        } else {
            exp.cloned()
        };
        let then = match &want_then {
            Some(want) => self.block_against(then_block, want),
            None => self.block(then_block, None),
        };
        self.pop_scope();
        let (els, ty) = match else_expr {
            None => (
                Some(Ck::new(HirExprKind::Unit, TypeRef::Unit, span, false)),
                TypeRef::Unit,
            ),
            Some(else_expr) => match (&want_then, &then) {
                (Some(want), _) => (self.expr_against(else_expr, want), want.clone()),
                (None, Some((then_hir, false))) => {
                    let ty = then_hir.ty.clone();
                    (self.expr_against(else_expr, &ty), ty)
                }
                (None, _) => {
                    let els = self.expr(else_expr, None);
                    let ty = els.as_ref().map_or(TypeRef::Unit, |e| e.e.ty.clone());
                    (els, ty)
                }
            },
        };
        let pat = pat?;
        let (mut then, then_div) = then?;
        let mut els = els?;
        if then_div {
            then.ty = ty.clone();
        }
        if els.div {
            els.e.ty = ty.clone();
        }
        let div = value.div || (then_div && els.div);
        let then_span = then.span;
        let else_span = els.e.span;
        let arms = alloc::vec![
            HirMatchArm {
                pattern: pat,
                guard: None,
                body: HirExpr {
                    kind: HirExprKind::Block(then),
                    ty: ty.clone(),
                    span: then_span,
                },
                span: then_span,
            },
            HirMatchArm {
                pattern: HirPattern {
                    kind: HirPatternKind::Wildcard,
                    ty: scrut_ty,
                    span: else_span,
                },
                guard: None,
                body: els.e,
                span: else_span,
            },
        ];
        Some(Ck::new(
            HirExprKind::Match {
                scrutinee: bx(value.e),
                arms,
            },
            ty,
            span,
            div,
        ))
    }

    // ----- inline lambdas and combinators -------------------------------------------------

    /// Check an inline lambda argument whose parameters have types `params`.
    ///
    /// The body is checked against `want` when given, otherwise with the optional `hint`.
    /// Returns the parameter slots and the checked body.
    fn lambda(
        &mut self,
        arg: &Expr,
        params: &[TypeRef],
        want: Option<&TypeRef>,
        hint: Option<&TypeRef>,
        what: &str,
    ) -> Option<(Vec<u32>, Ck)> {
        let ExprKind::Lambda {
            params: lparams,
            body,
        } = &arg.kind
        else {
            let shape = match params.len() {
                0 => "|| ...",
                2 => "|acc, x| ...",
                _ => "|x| ...",
            };
            self.d.error_hint(
                "E0311",
                arg.span,
                format!("{what} expects an inline lambda argument"),
                format!("write the lambda in place: `{shape}`"),
            );
            return None;
        };
        if lparams.len() != params.len() {
            self.d.error(
                "E0202",
                arg.span,
                format!(
                    "{what} expects a lambda with {} parameter(s) but it has {}",
                    params.len(),
                    lparams.len()
                ),
            );
            return None;
        }
        let saved_floor = self.lambda_floor;
        let saved_loops = self.loop_depth;
        self.scopes.push(BTreeMap::new());
        self.lambda_floor = Some(self.scopes.len().saturating_sub(1));
        self.loop_depth = 0;
        let (slots, ok) = self.bind_lambda_params(lparams, params);
        let body = match want {
            Some(want) => self.expr_against(body, want),
            None => self.expr(body, hint),
        };
        self.pop_scope();
        self.lambda_floor = saved_floor;
        self.loop_depth = saved_loops;
        let body = body?;
        ok.then_some((slots, body))
    }

    fn arg_count(&mut self, args: &[Expr], want: usize, what: &str, span: Span) -> bool {
        if args.len() == want {
            return true;
        }
        self.d.error(
            "E0202",
            span,
            format!(
                "{what} expects {want} argument(s) but {} were supplied",
                args.len()
            ),
        );
        false
    }

    /// Lambda combinators on `List`/`Option`/`Result`, `ok_or`, and the JSON methods.
    fn special_method(
        &mut self,
        recv: Ck,
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        match recv.e.ty.clone() {
            TypeRef::List(elem) if method == "try_map" => {
                self.try_map(recv, &elem, args, exp, span)
            }
            TypeRef::List(elem) if LIST_HOFS.contains(&method) => {
                self.list_hof(recv, &elem, method, args, exp, span)
            }
            TypeRef::Option(inner) if OPTION_LAZY.contains(&method) => {
                self.option_lazy(recv, &inner, method, args, exp, span)
            }
            TypeRef::Result(ok, err) if RESULT_LAZY.contains(&method) => {
                self.result_lazy(recv, (*ok, *err), method, args, exp, span)
            }
            TypeRef::Option(inner) if method != "to_json" && method != "digest" => {
                self.option_hof(recv, *inner, method, args, exp, span)
            }
            TypeRef::Result(ok, err) if method != "to_json" && method != "digest" => {
                self.result_hof(recv, (*ok, *err), method, args, exp, span)
            }
            TypeRef::String if method == "parse_json" => self.parse_json(recv, args, exp, span),
            _ => self.json_encode(recv, method, args, span),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn list_hof(
        &mut self,
        recv: Ck,
        elem: &TypeRef,
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("`List.{method}`");
        let is_fold = method == "fold";
        if !self.arg_count(args, if is_fold { 2 } else { 1 }, &what, span) {
            return None;
        }
        let mut div = recv.div;
        let item = core::slice::from_ref(elem);
        let list_of = |t: TypeRef| TypeRef::List(bx(t));
        let (kind, ty) = match (method, args) {
            ("fold", [init, lambda]) => {
                let init = match exp {
                    Some(want) => self.expr_against(init, want),
                    None => self.expr(init, None),
                }?;
                div |= init.div;
                let acc_ty = init.e.ty.clone();
                let params = [acc_ty.clone(), elem.clone()];
                let (slots, body) = self.lambda(lambda, &params, Some(&acc_ty), None, &what)?;
                let [acc_slot, item_slot] = slots.as_slice() else {
                    return None;
                };
                (
                    HirListHofKind::Fold {
                        init: bx(init.e),
                        acc_slot: *acc_slot,
                        item_slot: *item_slot,
                        body: bx(body.e),
                    },
                    acc_ty,
                )
            }
            (_, [lambda]) => {
                let (want, hint): (Option<TypeRef>, Option<TypeRef>) = match method {
                    "filter" | "any" | "all" | "find" => (Some(TypeRef::Bool), None),
                    "map" => (
                        None,
                        match exp {
                            Some(TypeRef::List(u)) => Some((**u).clone()),
                            _ => None,
                        },
                    ),
                    "flat_map" => (None, exp.filter(|t| matches!(t, TypeRef::List(_))).cloned()),
                    _ => (None, None),
                };
                let (slots, body) =
                    self.lambda(lambda, item, want.as_ref(), hint.as_ref(), &what)?;
                let [item_slot] = slots.as_slice() else {
                    return None;
                };
                let item_slot = *item_slot;
                let body_ty = body.e.ty.clone();
                let body = bx(body.e);
                match method {
                    "map" => (HirListHofKind::Map { item_slot, body }, list_of(body_ty)),
                    "filter" => (
                        HirListHofKind::Filter { item_slot, body },
                        list_of(elem.clone()),
                    ),
                    "any" => (HirListHofKind::Any { item_slot, body }, TypeRef::Bool),
                    "all" => (HirListHofKind::All { item_slot, body }, TypeRef::Bool),
                    "find" => (
                        HirListHofKind::Find { item_slot, body },
                        TypeRef::Option(bx(elem.clone())),
                    ),
                    "flat_map" => {
                        if !matches!(body_ty, TypeRef::List(_)) {
                            let msg = format!(
                                "`flat_map` lambda must return a `List`, found `{}`",
                                self.display(&body_ty)
                            );
                            self.d.error("E0200", body.span, msg);
                            return None;
                        }
                        (HirListHofKind::FlatMap { item_slot, body }, body_ty)
                    }
                    "sort_by_key" => {
                        if !matches!(body_ty, TypeRef::Int | TypeRef::Float | TypeRef::String) {
                            let msg = format!(
                                "`sort_by_key` keys must be `Int`, `Float`, or `String`, found `{}`",
                                self.display(&body_ty)
                            );
                            self.d.error("E0204", body.span, msg);
                            return None;
                        }
                        (
                            HirListHofKind::SortByKey { item_slot, body },
                            list_of(elem.clone()),
                        )
                    }
                    _ => {
                        let key = match body_ty {
                            TypeRef::Int => MapKeyType::Int,
                            TypeRef::String => MapKeyType::String,
                            other => {
                                let msg = format!(
                                    "`group_by` keys must be `Int` or `String`, found `{}`",
                                    self.display(&other)
                                );
                                self.d.error("E0205", body.span, msg);
                                return None;
                            }
                        };
                        (
                            HirListHofKind::GroupBy { item_slot, body },
                            TypeRef::Map(key, bx(list_of(elem.clone()))),
                        )
                    }
                }
            }
            _ => return None,
        };
        Some(Ck::new(
            HirExprKind::ListHof {
                list: bx(recv.e),
                kind,
            },
            ty,
            span,
            div,
        ))
    }

    fn option_hof(
        &mut self,
        recv: Ck,
        inner: TypeRef,
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("`Option.{method}`");
        let [arg] = args else {
            self.arg_count(args, 1, &what, span);
            return None;
        };
        let mut div = recv.div;
        let (kind, ty) = if method == "ok_or" {
            let err = match exp {
                Some(TypeRef::Result(_, err_ty)) => self.expr_against(arg, err_ty),
                _ => self.expr(arg, None),
            }?;
            div |= err.div;
            let ty = TypeRef::Result(bx(inner), bx(err.e.ty.clone()));
            (HirOptionHofKind::OkOr { err: bx(err.e) }, ty)
        } else {
            let hint = match (method, exp) {
                ("map", Some(TypeRef::Option(u))) => Some((**u).clone()),
                ("and_then", Some(t @ TypeRef::Option(_))) => Some(t.clone()),
                _ => None,
            };
            let item = core::slice::from_ref(&inner);
            let (slots, body) = self.lambda(arg, item, None, hint.as_ref(), &what)?;
            let [val_slot] = slots.as_slice() else {
                return None;
            };
            let val_slot = *val_slot;
            let body_ty = body.e.ty.clone();
            let body = bx(body.e);
            if method == "map" {
                (
                    HirOptionHofKind::Map { val_slot, body },
                    TypeRef::Option(bx(body_ty)),
                )
            } else {
                if !matches!(body_ty, TypeRef::Option(_)) {
                    let msg = format!(
                        "`and_then` lambda must return an `Option`, found `{}`",
                        self.display(&body_ty)
                    );
                    self.d.error("E0200", body.span, msg);
                    return None;
                }
                (HirOptionHofKind::AndThen { val_slot, body }, body_ty)
            }
        };
        Some(Ck::new(
            HirExprKind::OptionHof {
                opt: bx(recv.e),
                kind,
            },
            ty,
            span,
            div,
        ))
    }

    fn result_hof(
        &mut self,
        recv: Ck,
        (ok_ty, err_ty): (TypeRef, TypeRef),
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("`Result.{method}`");
        let [arg] = args else {
            self.arg_count(args, 1, &what, span);
            return None;
        };
        let (param, hint) = match (method, exp) {
            ("map", Some(TypeRef::Result(u, _))) => (&ok_ty, Some((**u).clone())),
            ("map_err", Some(TypeRef::Result(_, f))) => (&err_ty, Some((**f).clone())),
            ("map_err", _) => (&err_ty, None),
            ("and_then", Some(t @ TypeRef::Result(..))) => (&ok_ty, Some(t.clone())),
            _ => (&ok_ty, None),
        };
        let params = [param.clone()];
        let (slots, body) = self.lambda(arg, &params, None, hint.as_ref(), &what)?;
        let [slot] = slots.as_slice() else {
            return None;
        };
        let slot = *slot;
        let body_ty = body.e.ty.clone();
        let body = bx(body.e);
        let (kind, ty) = match method {
            "map" => (
                HirResultHofKind::Map {
                    val_slot: slot,
                    body,
                },
                TypeRef::Result(bx(body_ty), bx(err_ty)),
            ),
            "map_err" => (
                HirResultHofKind::MapErr {
                    err_slot: slot,
                    body,
                },
                TypeRef::Result(bx(ok_ty), bx(body_ty)),
            ),
            _ => {
                let fits = matches!(&body_ty, TypeRef::Result(_, e) if **e == err_ty);
                if !fits {
                    let msg = format!(
                        "`and_then` lambda must return `Result<_, {}>`, found `{}`",
                        self.display(&err_ty),
                        self.display(&body_ty)
                    );
                    self.d.error("E0200", body.span, msg);
                    return None;
                }
                (
                    HirResultHofKind::AndThen {
                        val_slot: slot,
                        body,
                    },
                    body_ty,
                )
            }
        };
        Some(Ck::new(
            HirExprKind::ResultHof {
                res: bx(recv.e),
                kind,
            },
            ty,
            span,
            recv.div,
        ))
    }

    /// Lazy `Option` combinators lowered to a two-arm `match` (no closures; the fallback is
    /// evaluated only on the `None` branch).
    #[allow(clippy::too_many_lines)]
    fn option_lazy(
        &mut self,
        recv: Ck,
        inner: &TypeRef,
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("`Option.{method}`");
        let [arg] = args else {
            self.arg_count(args, 1, &what, span);
            return None;
        };
        let inner = inner.clone();
        let opt_ty = recv.e.ty.clone();
        let some = |slot: u32| {
            pat_variant(
                OPTION_TYPE_ID,
                1,
                alloc::vec![pat_bind(slot, inner.clone(), span)],
                opt_ty.clone(),
                span,
            )
        };
        let (arms, ty) = match method {
            "unwrap_or_else" => {
                let (_, body) = self.lambda(arg, &[], Some(&inner), None, &what)?;
                let v = self.fresh_slot();
                (
                    alloc::vec![
                        arm(some(v), None, local(v, inner.clone(), span)),
                        arm(pat_wild(opt_ty.clone(), span), None, body.e),
                    ],
                    inner.clone(),
                )
            }
            "ok_or_else" => {
                let hint = match exp {
                    Some(TypeRef::Result(_, err)) => Some((**err).clone()),
                    _ => None,
                };
                let (_, body) = self.lambda(arg, &[], None, hint.as_ref(), &what)?;
                let v = self.fresh_slot();
                let ty = TypeRef::Result(bx(inner.clone()), bx(body.e.ty.clone()));
                let ok = variant(
                    RESULT_TYPE_ID,
                    0,
                    alloc::vec![local(v, inner.clone(), span)],
                    ty.clone(),
                    span,
                );
                let err = variant(RESULT_TYPE_ID, 1, alloc::vec![body.e], ty.clone(), span);
                (
                    alloc::vec![
                        arm(some(v), None, ok),
                        arm(pat_wild(opt_ty.clone(), span), None, err),
                    ],
                    ty,
                )
            }
            "or_else" => {
                let (_, body) = self.lambda(arg, &[], Some(&opt_ty), None, &what)?;
                let v = self.fresh_slot();
                let again = variant(
                    OPTION_TYPE_ID,
                    1,
                    alloc::vec![local(v, inner.clone(), span)],
                    opt_ty.clone(),
                    span,
                );
                (
                    alloc::vec![
                        arm(some(v), None, again),
                        arm(pat_wild(opt_ty.clone(), span), None, body.e),
                    ],
                    opt_ty.clone(),
                )
            }
            "filter" => {
                let params = [inner.clone()];
                let (slots, body) = self.lambda(arg, &params, Some(&TypeRef::Bool), None, &what)?;
                let [v] = slots.as_slice() else {
                    return None;
                };
                let kept = variant(
                    OPTION_TYPE_ID,
                    1,
                    alloc::vec![local(*v, inner.clone(), span)],
                    opt_ty.clone(),
                    span,
                );
                let none = variant(OPTION_TYPE_ID, 0, Vec::new(), opt_ty.clone(), span);
                (
                    alloc::vec![
                        arm(some(*v), Some(body.e), kept),
                        arm(pat_wild(opt_ty.clone(), span), None, none),
                    ],
                    opt_ty.clone(),
                )
            }
            _ => {
                let message = self.expr_against(arg, &TypeRef::String)?;
                let v = self.fresh_slot();
                (
                    alloc::vec![
                        arm(some(v), None, local(v, inner.clone(), span)),
                        arm(
                            pat_wild(opt_ty.clone(), span),
                            None,
                            fail(message.e, inner.clone(), span),
                        ),
                    ],
                    inner.clone(),
                )
            }
        };
        Some(Ck::new(
            HirExprKind::Match {
                scrutinee: bx(recv.e),
                arms,
            },
            ty,
            span,
            recv.div,
        ))
    }

    /// Lazy `Result` combinators and conversions lowered to a two-arm `match`.
    #[allow(clippy::too_many_lines)]
    fn result_lazy(
        &mut self,
        recv: Ck,
        (ok_ty, err_ty): (TypeRef, TypeRef),
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("`Result.{method}`");
        let want_args = usize::from(!matches!(method, "ok" | "err"));
        if !self.arg_count(args, want_args, &what, span) {
            return None;
        }
        let res_ty = recv.e.ty.clone();
        let pat = |variant_idx: u8, slot: u32, ty: &TypeRef| {
            pat_variant(
                RESULT_TYPE_ID,
                variant_idx,
                alloc::vec![pat_bind(slot, ty.clone(), span)],
                res_ty.clone(),
                span,
            )
        };
        let wild = pat_wild(res_ty.clone(), span);
        let (arms, ty) = match (method, args) {
            ("unwrap_or_else", [arg]) => {
                let params = [err_ty.clone()];
                let (slots, body) = self.lambda(arg, &params, Some(&ok_ty), None, &what)?;
                let [e] = slots.as_slice() else {
                    return None;
                };
                let v = self.fresh_slot();
                (
                    alloc::vec![
                        arm(pat(0, v, &ok_ty), None, local(v, ok_ty.clone(), span)),
                        arm(pat(1, *e, &err_ty), None, body.e),
                    ],
                    ok_ty.clone(),
                )
            }
            ("or_else", [arg]) => {
                let hint = exp.filter(|t| matches!(t, TypeRef::Result(..))).cloned();
                let params = [err_ty.clone()];
                let (slots, body) = self.lambda(arg, &params, None, hint.as_ref(), &what)?;
                let [e] = slots.as_slice() else {
                    return None;
                };
                let body_ty = body.e.ty.clone();
                let fits = matches!(&body_ty, TypeRef::Result(o, _) if **o == ok_ty);
                if !fits && !body.div {
                    let msg = format!(
                        "`or_else` lambda must return `Result<{}, _>`, found `{}`",
                        self.display(&ok_ty),
                        self.display(&body_ty)
                    );
                    self.d.error("E0200", body.e.span, msg);
                    return None;
                }
                let v = self.fresh_slot();
                let again = variant(
                    RESULT_TYPE_ID,
                    0,
                    alloc::vec![local(v, ok_ty.clone(), span)],
                    body_ty.clone(),
                    span,
                );
                (
                    alloc::vec![
                        arm(pat(0, v, &ok_ty), None, again),
                        arm(pat(1, *e, &err_ty), None, body.e),
                    ],
                    body_ty,
                )
            }
            ("ok" | "err", []) => {
                let (idx, payload) = if method == "ok" {
                    (0, &ok_ty)
                } else {
                    (1, &err_ty)
                };
                let ty = TypeRef::Option(bx(payload.clone()));
                let v = self.fresh_slot();
                let some = variant(
                    OPTION_TYPE_ID,
                    1,
                    alloc::vec![local(v, payload.clone(), span)],
                    ty.clone(),
                    span,
                );
                let none = variant(OPTION_TYPE_ID, 0, Vec::new(), ty.clone(), span);
                (
                    alloc::vec![arm(pat(idx, v, payload), None, some), arm(wild, None, none)],
                    ty,
                )
            }
            ("context", [arg]) => {
                if err_ty != TypeRef::String {
                    let msg = format!(
                        "`context` requires `Result<_, String>`, found `{}`",
                        self.display(&res_ty)
                    );
                    self.d.error_hint(
                        "E0203",
                        span,
                        msg,
                        "convert the error first: `.map_err(|e| ...)`",
                    );
                    let _ = self.expr(arg, None);
                    return None;
                }
                let message = self.expr_against(arg, &TypeRef::String)?;
                let v = self.fresh_slot();
                let e = self.fresh_slot();
                let ty = TypeRef::Result(bx(ok_ty.clone()), bx(TypeRef::String));
                let again = variant(
                    RESULT_TYPE_ID,
                    0,
                    alloc::vec![local(v, ok_ty.clone(), span)],
                    ty.clone(),
                    span,
                );
                let joined = HirExpr {
                    kind: HirExprKind::FString(alloc::vec![
                        message.e,
                        HirExpr {
                            kind: HirExprKind::String(String::from(": ")),
                            ty: TypeRef::String,
                            span,
                        },
                        local(e, TypeRef::String, span),
                    ]),
                    ty: TypeRef::String,
                    span,
                };
                let wrapped = variant(RESULT_TYPE_ID, 1, alloc::vec![joined], ty.clone(), span);
                (
                    alloc::vec![
                        arm(pat(0, v, &ok_ty), None, again),
                        arm(pat(1, e, &TypeRef::String), None, wrapped),
                    ],
                    ty,
                )
            }
            (_, [arg]) => {
                let message = self.expr_against(arg, &TypeRef::String)?;
                let v = self.fresh_slot();
                (
                    alloc::vec![
                        arm(pat(0, v, &ok_ty), None, local(v, ok_ty.clone(), span)),
                        arm(wild, None, fail(message.e, ok_ty.clone(), span)),
                    ],
                    ok_ty.clone(),
                )
            }
            _ => return None,
        };
        Some(Ck::new(
            HirExprKind::Match {
                scrutinee: bx(recv.e),
                arms,
            },
            ty,
            span,
            recv.div,
        ))
    }

    /// `xs.try_map(|x| ...)` whose lambda returns `Result<U, E>` or `Option<U>`, lowered to a
    /// loop that stops at the first `Err`/`None`.
    #[allow(clippy::too_many_lines)]
    fn try_map(
        &mut self,
        recv: Ck,
        elem: &TypeRef,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = String::from("`List.try_map`");
        let [arg] = args else {
            self.arg_count(args, 1, &what, span);
            return None;
        };
        let hint = match exp {
            Some(TypeRef::Result(list, err)) => match &**list {
                TypeRef::List(u) => Some(TypeRef::Result(u.clone(), err.clone())),
                _ => None,
            },
            Some(TypeRef::Option(list)) => match &**list {
                TypeRef::List(u) => Some(TypeRef::Option(u.clone())),
                _ => None,
            },
            _ => None,
        };
        let params = [elem.clone()];
        let (slots, body) = self.lambda(arg, &params, None, hint.as_ref(), &what)?;
        let [item_slot] = slots.as_slice() else {
            return None;
        };
        let body_ty = body.e.ty.clone();
        let (value_ty, err_ty) = match &body_ty {
            TypeRef::Result(u, e) => ((**u).clone(), Some((**e).clone())),
            TypeRef::Option(u) => ((**u).clone(), None),
            other => {
                let msg = format!(
                    "`try_map` lambda must return a `Result` or `Option`, found `{}`",
                    self.display(other)
                );
                self.d.error("E0200", body.e.span, msg);
                return None;
            }
        };
        let list_ty = TypeRef::List(bx(value_ty.clone()));
        let out = self.fresh_slot();
        let failed = self.fresh_slot();
        let v = self.fresh_slot();
        let unit = |kind: HirExprKind| HirExpr {
            kind,
            ty: TypeRef::Unit,
            span,
        };
        let stmt = |kind: HirStmtKind| HirStmt { kind, span };
        let place = |slot: u32, ty: TypeRef| HirLValue {
            root_slot: slot,
            steps: Vec::new(),
            ty,
            span,
        };
        let push = unit(HirExprKind::MutMethod {
            target: place(out, list_ty.clone()),
            op: bx(HirMutOp::ListPush(local(v, value_ty.clone(), span))),
        });
        let (failed_ty, failed_init, ok_pat, fail_arm, ty, tail) = if let Some(err_ty) = &err_ty {
            let failed_ty = TypeRef::Option(bx(err_ty.clone()));
            let e = self.fresh_slot();
            let e2 = self.fresh_slot();
            let ok_pat = pat_variant(
                RESULT_TYPE_ID,
                0,
                alloc::vec![pat_bind(v, value_ty, span)],
                body_ty.clone(),
                span,
            );
            let err_pat = pat_variant(
                RESULT_TYPE_ID,
                1,
                alloc::vec![pat_bind(e, err_ty.clone(), span)],
                body_ty,
                span,
            );
            let record = variant(
                OPTION_TYPE_ID,
                1,
                alloc::vec![local(e, err_ty.clone(), span)],
                failed_ty.clone(),
                span,
            );
            let fail_body = unit(HirExprKind::Block(HirBlock {
                stmts: alloc::vec![
                    stmt(HirStmtKind::Assign {
                        target: place(failed, failed_ty.clone()),
                        op: AssignOp::Assign,
                        value: record,
                    }),
                    stmt(HirStmtKind::Break),
                ],
                tail: None,
                ty: TypeRef::Unit,
                span,
            }));
            let ty = TypeRef::Result(bx(list_ty.clone()), bx(err_ty.clone()));
            let some_e2 = pat_variant(
                OPTION_TYPE_ID,
                1,
                alloc::vec![pat_bind(e2, err_ty.clone(), span)],
                failed_ty.clone(),
                span,
            );
            let tail = HirExpr {
                kind: HirExprKind::Match {
                    scrutinee: bx(local(failed, failed_ty.clone(), span)),
                    arms: alloc::vec![
                        arm(
                            some_e2,
                            None,
                            variant(
                                RESULT_TYPE_ID,
                                1,
                                alloc::vec![local(e2, err_ty.clone(), span)],
                                ty.clone(),
                                span,
                            ),
                        ),
                        arm(
                            pat_wild(failed_ty.clone(), span),
                            None,
                            variant(
                                RESULT_TYPE_ID,
                                0,
                                alloc::vec![local(out, list_ty.clone(), span)],
                                ty.clone(),
                                span,
                            ),
                        ),
                    ],
                },
                ty: ty.clone(),
                span,
            };
            let init = variant(OPTION_TYPE_ID, 0, Vec::new(), failed_ty.clone(), span);
            (
                failed_ty,
                init,
                ok_pat,
                arm(err_pat, None, fail_body),
                ty,
                tail,
            )
        } else {
            let ok_pat = pat_variant(
                OPTION_TYPE_ID,
                1,
                alloc::vec![pat_bind(v, value_ty, span)],
                body_ty.clone(),
                span,
            );
            let set = HirExpr {
                kind: HirExprKind::Bool(true),
                ty: TypeRef::Bool,
                span,
            };
            let fail_body = unit(HirExprKind::Block(HirBlock {
                stmts: alloc::vec![
                    stmt(HirStmtKind::Assign {
                        target: place(failed, TypeRef::Bool),
                        op: AssignOp::Assign,
                        value: set,
                    }),
                    stmt(HirStmtKind::Break),
                ],
                tail: None,
                ty: TypeRef::Unit,
                span,
            }));
            let ty = TypeRef::Option(bx(list_ty.clone()));
            let none = variant(OPTION_TYPE_ID, 0, Vec::new(), ty.clone(), span);
            let some = variant(
                OPTION_TYPE_ID,
                1,
                alloc::vec![local(out, list_ty.clone(), span)],
                ty.clone(),
                span,
            );
            let tail = HirExpr {
                kind: HirExprKind::If {
                    cond: bx(local(failed, TypeRef::Bool, span)),
                    then_block: HirBlock {
                        stmts: Vec::new(),
                        tail: Some(bx(none)),
                        ty: ty.clone(),
                        span,
                    },
                    else_expr: Some(bx(some)),
                },
                ty: ty.clone(),
                span,
            };
            let init = HirExpr {
                kind: HirExprKind::Bool(false),
                ty: TypeRef::Bool,
                span,
            };
            (
                TypeRef::Bool,
                init,
                ok_pat,
                arm(pat_wild(body_ty, span), None, fail_body),
                ty,
                tail,
            )
        };
        let _ = failed_ty;
        let step = unit(HirExprKind::Match {
            scrutinee: bx(body.e),
            arms: alloc::vec![arm(ok_pat, None, push), fail_arm],
        });
        let empty = HirExpr {
            kind: HirExprKind::List(Vec::new()),
            ty: list_ty,
            span,
        };
        let block = HirBlock {
            stmts: alloc::vec![
                stmt(HirStmtKind::Let {
                    slot: Some(out),
                    value: empty,
                }),
                stmt(HirStmtKind::Let {
                    slot: Some(failed),
                    value: failed_init,
                }),
                stmt(HirStmtKind::ForList {
                    item_slot: *item_slot,
                    list: recv.e,
                    body: HirBlock {
                        stmts: alloc::vec![stmt(HirStmtKind::Expr(step))],
                        tail: None,
                        ty: TypeRef::Unit,
                        span,
                    },
                }),
            ],
            tail: Some(bx(tail)),
            ty: ty.clone(),
            span,
        };
        Some(Ck::new(HirExprKind::Block(block), ty, span, recv.div))
    }

    // ----- typed JSON ---------------------------------------------------------------------

    /// Why `ty` cannot round-trip through canonical JSON, if it cannot.
    fn json_problem(&self, ty: &TypeRef) -> Option<String> {
        match ty {
            TypeRef::Unit | TypeRef::Bool | TypeRef::Int | TypeRef::Float | TypeRef::String => None,
            TypeRef::List(inner) => self.json_problem(inner),
            TypeRef::Map(MapKeyType::Int, _) => Some(String::from(
                "maps with `Int` keys have no JSON object form",
            )),
            TypeRef::Map(MapKeyType::String, value) => self.json_problem(value),
            TypeRef::Option(inner) => match &**inner {
                TypeRef::Unit => Some(String::from(
                    "`Option<Unit>` is ambiguous in JSON (`None` and `Some(())` are both `null`)",
                )),
                TypeRef::Option(_) => Some(String::from(
                    "nested `Option<Option<_>>` is ambiguous in JSON",
                )),
                other => self.json_problem(other),
            },
            TypeRef::Result(ok, err) => self.json_problem(ok).or_else(|| self.json_problem(err)),
            TypeRef::Record(id) | TypeRef::Enum(id) => match self.g.table.get(*id) {
                Some(TypeDef::Record { fields, .. }) => {
                    fields.iter().find_map(|f| self.json_problem(&f.ty))
                }
                Some(TypeDef::Enum { variants, .. }) => variants
                    .iter()
                    .flat_map(|v| v.payload.iter())
                    .find_map(|t| self.json_problem(t)),
                None => None,
            },
        }
    }

    /// Report `E0320` unless `ty` is JSON-encodable.
    fn require_json(&mut self, ty: &TypeRef, span: Span) -> bool {
        let Some(reason) = self.json_problem(ty) else {
            return true;
        };
        let msg = format!(
            "type `{}` cannot be converted to or from JSON: {reason}",
            self.display(ty)
        );
        self.d.error("E0320", span, msg);
        false
    }

    /// `text.parse_json()`: decode into the `T` of the expected `Result<T, String>`.
    fn parse_json(
        &mut self,
        recv: Ck,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        if !self.arg_count(args, 0, "method `parse_json`", span) {
            return None;
        }
        let target = match exp {
            Some(TypeRef::Result(t, e)) if **e == TypeRef::String => (**t).clone(),
            Some(other) => {
                let msg = format!(
                    "`parse_json()` produces `Result<T, String>`, but `{}` is expected",
                    self.display(other)
                );
                self.d.error("E0200", span, msg);
                return None;
            }
            None => {
                self.d.error_hint(
                    "E0201",
                    span,
                    "cannot infer the target type of `parse_json()`",
                    "annotate it, e.g. `let p: Result<Point, String> = s.parse_json()` or `let p: Point = s.parse_json()?`",
                );
                return None;
            }
        };
        if !self.require_json(&target, span) {
            return None;
        }
        let ty = TypeRef::Result(bx(target.clone()), bx(TypeRef::String));
        Some(Ck::new(
            HirExprKind::JsonDecode {
                target_ty: target,
                input: bx(recv.e),
            },
            ty,
            span,
            recv.div,
        ))
    }

    /// `value.to_json()` and `value.digest()`.
    fn json_encode(&mut self, recv: Ck, method: &str, args: &[Expr], span: Span) -> Option<Ck> {
        let what = format!("method `{method}`");
        if !self.arg_count(args, 0, &what, span) {
            return None;
        }
        let value_ty = recv.e.ty.clone();
        if !self.require_json(&value_ty, span) {
            return None;
        }
        let value = bx(recv.e);
        let kind = if method == "digest" {
            HirExprKind::Digest { value_ty, value }
        } else {
            HirExprKind::JsonEncode { value_ty, value }
        };
        Some(Ck::new(kind, TypeRef::String, span, recv.div))
    }

    fn unary(
        &mut self,
        op: UnaryOp,
        inner: &Expr,
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        match op {
            UnaryOp::Neg => {
                match inner.kind {
                    ExprKind::Int(n) => {
                        if let Some(value) = n.checked_neg() {
                            return Some(Ck::new(
                                HirExprKind::Int(value),
                                TypeRef::Int,
                                span,
                                false,
                            ));
                        }
                    }
                    ExprKind::Float(f) if f.is_finite() => {
                        return Some(Ck::new(HirExprKind::Float(-f), TypeRef::Float, span, false));
                    }
                    _ => {}
                }
                let hint = exp.filter(|t| matches!(t, TypeRef::Int | TypeRef::Float));
                let checked = self.expr(inner, hint)?;
                if !matches!(checked.e.ty, TypeRef::Int | TypeRef::Float) && !checked.div {
                    let msg = format!("cannot negate `{}`", self.display(&checked.e.ty));
                    self.d.error("E0204", span, msg);
                    return None;
                }
                let ty = checked.e.ty.clone();
                Some(Ck::new(
                    HirExprKind::Unary {
                        op,
                        expr: bx(checked.e),
                    },
                    ty,
                    span,
                    checked.div,
                ))
            }
            UnaryOp::Not => {
                let checked = self.expr_against(inner, &TypeRef::Bool)?;
                Some(Ck::new(
                    HirExprKind::Unary {
                        op,
                        expr: bx(checked.e),
                    },
                    TypeRef::Bool,
                    span,
                    checked.div,
                ))
            }
        }
    }

    /// Check two operands that must share one type; returns them in source order.
    fn same_operands(&mut self, left: &Expr, right: &Expr) -> Option<(Ck, Ck)> {
        if self.needs_context(left) && !self.needs_context(right) {
            let r = self.expr(right, None);
            let l = match &r {
                Some(r) if !r.div => self.expr_against(left, &r.e.ty),
                _ => self.expr(left, None),
            };
            return l.zip(r);
        }
        let l = self.expr(left, None);
        let r = match &l {
            Some(l) if !l.div => self.expr_against(right, &l.e.ty),
            _ => self.expr(right, None),
        };
        l.zip(r)
    }

    fn binary(&mut self, op: BinOp, left: &Expr, right: &Expr, span: Span) -> Option<Ck> {
        let mk = |l: Ck, r: Ck, ty: TypeRef, div: bool| {
            Some(Ck::new(
                HirExprKind::Binary {
                    op,
                    left: bx(l.e),
                    right: bx(r.e),
                },
                ty,
                span,
                div,
            ))
        };
        match op {
            BinOp::And | BinOp::Or => {
                let l = self.expr_against(left, &TypeRef::Bool);
                let r = self.expr_against(right, &TypeRef::Bool);
                let (l, r) = l.zip(r)?;
                let div = l.div;
                mk(l, r, TypeRef::Bool, div)
            }
            BinOp::Range | BinOp::RangeInclusive => {
                self.d.error(
                    "E0204",
                    span,
                    "range expressions are only valid in a `for` loop header",
                );
                None
            }
            _ => {
                let (l, r) = self.same_operands(left, right)?;
                let div = l.div || r.div;
                let operand_ty = if l.div {
                    r.e.ty.clone()
                } else {
                    l.e.ty.clone()
                };
                let allowed = match op {
                    BinOp::Eq | BinOp::NotEq => true,
                    BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq | BinOp::Add => {
                        matches!(operand_ty, TypeRef::Int | TypeRef::Float | TypeRef::String)
                    }
                    BinOp::Sub | BinOp::Mul | BinOp::Div => {
                        matches!(operand_ty, TypeRef::Int | TypeRef::Float)
                    }
                    BinOp::Rem => operand_ty == TypeRef::Int,
                    BinOp::And | BinOp::Or | BinOp::Range | BinOp::RangeInclusive => false,
                };
                if !allowed && !div {
                    let msg = format!(
                        "operator `{}` is not defined for `{}`",
                        binop_str(op),
                        self.display(&operand_ty)
                    );
                    self.d.error("E0204", span, msg);
                    return None;
                }
                let ty = match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => operand_ty,
                    _ => TypeRef::Bool,
                };
                mk(l, r, ty, div)
            }
        }
    }

    fn method_call(
        &mut self,
        receiver: &Expr,
        method: &str,
        method_span: Span,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        if let ExprKind::Ident(module) = &receiver.kind
            && self.is_module_ref(module)
        {
            return self.call_item(Some(module), method, method_span, args, span);
        }
        if MUT_METHODS.contains(&method) {
            return self.mut_method(receiver, method, method_span, args, span);
        }
        let recv = self.expr(receiver, None)?;
        if is_special_method(&recv.e.ty, method) {
            return self.special_method(recv, method, args, exp, span);
        }
        let sig = method_sig(&recv.e.ty, method).or_else(|| {
            self.in_std_module()
                .then(|| std_intrinsic_sig(&recv.e.ty, method))
                .flatten()
        });
        let Some((kind, params, ret)) = sig else {
            let msg = format!(
                "type `{}` has no method `{method}`",
                self.display(&recv.e.ty)
            );
            if method == "join" && matches!(recv.e.ty, TypeRef::List(_)) {
                self.d
                    .error_hint("E0203", method_span, msg, "`join` requires `List<String>`");
            } else if method == "sort" && matches!(recv.e.ty, TypeRef::List(_)) {
                self.d.error_hint(
                    "E0203",
                    method_span,
                    msg,
                    "`sort` requires `List<Int>`, `List<Float>`, or `List<String>`; use `sort_by_key`",
                );
            } else if method == "to_utf8" && matches!(recv.e.ty, TypeRef::List(_)) {
                self.d
                    .error_hint("E0203", method_span, msg, "`to_utf8` requires `List<Int>`");
            } else {
                let names = method_names(&recv.e.ty);
                let diag =
                    Diagnostic::error("E0203", method_span, msg).with_label("unknown method");
                self.d
                    .report(with_suggestion(diag, method, names, Some(method_span)));
            }
            return None;
        };
        let what = format!("method `{method}`");
        let (mut hir_args, args_div) = self.args_against(args, &params, &what, span)?;
        let div = recv.div || args_div;
        let kind = match kind {
            MethodKind::ListLen => HirExprKind::ListLen(bx(recv.e)),
            MethodKind::MapLen => HirExprKind::MapLen(bx(recv.e)),
            MethodKind::Builtin(builtin) => {
                hir_args.insert(0, recv.e);
                HirExprKind::CallBuiltin {
                    builtin,
                    args: hir_args,
                }
            }
        };
        Some(Ck::new(kind, ret, span, div))
    }

    fn mut_method(
        &mut self,
        receiver: &Expr,
        method: &str,
        method_span: Span,
        args: &[Expr],
        span: Span,
    ) -> Option<Ck> {
        let Some((root, root_span, steps)) = expr_path(receiver) else {
            let recv = self.expr(receiver, None)?;
            if mut_method_sig(&recv.e.ty, method).is_some() {
                self.d.error_hint(
                    "E0210",
                    receiver.span,
                    format!("cannot call mutating method `{method}` on a temporary value"),
                    "bind it with `let mut` first",
                );
            } else {
                let msg = format!(
                    "type `{}` has no method `{method}`",
                    self.display(&recv.e.ty)
                );
                self.d.error("E0203", method_span, msg);
            }
            return None;
        };
        let (place, mutable) = self.lvalue(root, root_span, &steps, receiver.span)?;
        let Some((params, ret)) = mut_method_sig(&place.ty, method) else {
            let msg = format!(
                "type `{}` has no method `{method}`",
                self.display(&place.ty)
            );
            self.d.error("E0203", method_span, msg);
            return None;
        };
        if !mutable {
            self.d.error_hint(
                "E0210",
                receiver.span,
                format!("cannot mutate immutable binding `{root}` with `{method}`"),
                format!("declare it with `let mut {root}`"),
            );
            return None;
        }
        let what = format!("method `{method}`");
        let (hir_args, div) = self.args_against(args, &params, &what, span)?;
        let mut it = hir_args.into_iter();
        let op = match method {
            "push" => HirMutOp::ListPush(it.next()?),
            "pop" => HirMutOp::ListPop,
            "set" => HirMutOp::ListSet {
                index: it.next()?,
                value: it.next()?,
            },
            "insert" => HirMutOp::MapInsert {
                key: it.next()?,
                value: it.next()?,
            },
            _ => HirMutOp::MapRemove { key: it.next()? },
        };
        Some(Ck::new(
            HirExprKind::MutMethod {
                target: place,
                op: bx(op),
            },
            ret,
            span,
            div,
        ))
    }

    fn try_expr(&mut self, inner: &Expr, exp: Option<&TypeRef>, span: Span) -> Option<Ck> {
        if self.lambda_floor.is_some() {
            self.d
                .error("E0313", span, "`?` cannot leave a lambda body");
            let _ = self.expr(inner, None);
            return None;
        }
        // `let p: T = e?` gives `e` the context `Result<T, E>` (or `Option<T>`) of the
        // enclosing function, so context-typed forms such as `parse_json()` infer `T`.
        let hint = match (exp, &self.ret) {
            (Some(t), TypeRef::Result(_, err)) => Some(TypeRef::Result(bx(t.clone()), err.clone())),
            (Some(t), TypeRef::Option(_)) => Some(TypeRef::Option(bx(t.clone()))),
            _ => None,
        };
        let checked = self.expr(inner, hint.as_ref())?;
        match (checked.e.ty.clone(), self.ret.clone()) {
            (TypeRef::Option(value), TypeRef::Option(_)) => Some(Ck::new(
                HirExprKind::TryOption(bx(checked.e)),
                *value,
                span,
                checked.div,
            )),
            (TypeRef::Result(value, err), TypeRef::Result(_, ret_err)) => {
                if err != ret_err {
                    let msg = format!(
                        "`?` error type `{}` does not match the function's error type `{}`",
                        self.display(&err),
                        self.display(&ret_err)
                    );
                    let mut diag = Diagnostic::error("E0220", span, msg)
                        .with_label(format!("this has error type `{}`", self.display(&err)))
                        .with_hint(format!(
                            "convert the error before `?`: `.map_err(|e| ...)?` producing `{}`",
                            self.display(&ret_err)
                        ));
                    if let Some(ret_span) = self.ret_span {
                        diag = diag.with_secondary_label(
                            ret_span,
                            format!("function returns error type `{}`", self.display(&ret_err)),
                        );
                    }
                    self.d.report(diag);
                    return None;
                }
                Some(Ck::new(
                    HirExprKind::TryResult(bx(checked.e)),
                    *value,
                    span,
                    checked.div,
                ))
            }
            (TypeRef::Option(_), ret) => {
                let msg = format!(
                    "`?` on an `Option` requires the function to return `Option`, but it returns `{}`",
                    self.display(&ret)
                );
                self.d.error("E0220", span, msg);
                None
            }
            (TypeRef::Result(..), ret) => {
                let msg = format!(
                    "`?` on a `Result` requires the function to return `Result`, but it returns `{}`",
                    self.display(&ret)
                );
                self.d.error("E0220", span, msg);
                None
            }
            (other, _) => {
                let msg = format!(
                    "`?` requires an `Option` or `Result`, found `{}`",
                    self.display(&other)
                );
                self.d.error("E0220", span, msg);
                None
            }
        }
    }

    fn if_expr(
        &mut self,
        cond: &Expr,
        then_block: &Block,
        else_expr: Option<&Expr>,
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let cond = self.expr_against(cond, &TypeRef::Bool);
        let Some(else_expr) = else_expr else {
            let then = self.block_against(then_block, &TypeRef::Unit);
            let cond = cond?;
            let (then, _) = then?;
            return Some(Ck::new(
                HirExprKind::If {
                    cond: bx(cond.e),
                    then_block: then,
                    else_expr: None,
                },
                TypeRef::Unit,
                span,
                cond.div,
            ));
        };
        let (then, els, ty) = if let Some(want) = exp {
            let then = self.block_against(then_block, want);
            let els = self.expr_against(else_expr, want);
            (then, els, want.clone())
        } else {
            let then = self.block(then_block, None);
            if let Some((then_hir, false)) = &then {
                let ty = then_hir.ty.clone();
                let els = self.expr_against(else_expr, &ty);
                (then, els, ty)
            } else {
                let els = self.expr(else_expr, None);
                let ty = els.as_ref().map_or(TypeRef::Unit, |e| e.e.ty.clone());
                (then, els, ty)
            }
        };
        let cond = cond?;
        let (mut then, then_div) = then?;
        let mut els = els?;
        if then_div {
            then.ty = ty.clone();
        }
        if els.div {
            els.e.ty = ty.clone();
        }
        let div = cond.div || (then_div && els.div);
        Some(Ck::new(
            HirExprKind::If {
                cond: bx(cond.e),
                then_block: then,
                else_expr: Some(bx(els.e)),
            },
            ty,
            span,
            div,
        ))
    }

    fn match_expr(
        &mut self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let scrut = self.expr(scrutinee, None)?;
        let scrut_ty = scrut.e.ty.clone();
        let mut result_ty: Option<TypeRef> = exp.cloned();
        let mut ok = true;
        let mut all_div = true;
        let mut hir_arms = Vec::with_capacity(arms.len());
        for arm in arms {
            self.scopes.push(BTreeMap::new());
            let mut names = BTreeSet::new();
            let pattern = self.pattern(&arm.pattern, &scrut_ty, &mut names);
            let guard = arm
                .guard
                .as_ref()
                .map(|guard| self.expr_against(guard, &TypeRef::Bool));
            let guard_ok = !matches!(guard, Some(None));
            let guard = guard.flatten().map(|g| g.e);
            let body = match &result_ty {
                Some(want) => self.expr_against(&arm.body, want),
                None => self.expr(&arm.body, None),
            };
            self.pop_scope();
            match (pattern, body) {
                (Some(pattern), Some(mut body)) if guard_ok => {
                    if body.div {
                        if let Some(want) = &result_ty {
                            body.e.ty = want.clone();
                        }
                    } else {
                        all_div = false;
                        if result_ty.is_none() {
                            result_ty = Some(body.e.ty.clone());
                        }
                    }
                    hir_arms.push(HirMatchArm {
                        pattern,
                        guard,
                        body: body.e,
                        span: arm.span,
                    });
                }
                (_, body) => {
                    if body.is_some_and(|b| !b.div) {
                        all_div = false;
                    }
                    ok = false;
                }
            }
        }
        if !ok {
            return None;
        }
        let ty = result_ty.unwrap_or(TypeRef::Unit);
        for arm in &mut hir_arms {
            if arm.body.ty != ty {
                // Only diverging arms checked before the result type was known can differ.
                arm.body.ty = ty.clone();
            }
        }
        let exhaustive = self.check_exhaustive(&scrut_ty, &hir_arms, span);
        if !exhaustive {
            return None;
        }
        let div = scrut.div || all_div;
        Some(Ck::new(
            HirExprKind::Match {
                scrutinee: bx(scrut.e),
                arms: hir_arms,
            },
            ty,
            span,
            div,
        ))
    }

    // ----- patterns -----------------------------------------------------------------------

    fn pattern_mismatch(&mut self, span: Span, what: &str, ty: &TypeRef) {
        let msg = format!(
            "{what} pattern cannot match a value of type `{}`",
            self.display(ty)
        );
        self.d.error("E0241", span, msg);
    }

    #[allow(clippy::too_many_lines)]
    fn pattern<'p>(
        &mut self,
        pattern: &'p Pattern,
        ty: &TypeRef,
        names: &mut BTreeSet<&'p str>,
    ) -> Option<HirPattern> {
        let span = pattern.span;
        let mk = |kind: HirPatternKind| {
            Some(HirPattern {
                kind,
                ty: ty.clone(),
                span,
            })
        };
        match &pattern.kind {
            PatternKind::Wildcard => mk(HirPatternKind::Wildcard),
            PatternKind::Or(alts) => {
                if let Some(name) = alts.iter().find_map(first_binding) {
                    self.d.error_hint(
                        "E0245",
                        span,
                        format!("or-pattern alternatives cannot bind variables (found `{name}`)"),
                        "match the alternatives in separate arms to bind values",
                    );
                    return None;
                }
                let mut ok = true;
                let mut out = Vec::with_capacity(alts.len());
                for alt in alts {
                    match self.pattern(alt, ty, names) {
                        Some(p) => out.push(p),
                        None => ok = false,
                    }
                }
                if !ok {
                    return None;
                }
                mk(HirPatternKind::Or(out))
            }
            PatternKind::Record {
                module,
                name,
                fields,
                has_rest,
            } => {
                let id = self.resolve_record(module.as_deref(), name, span)?;
                if *ty != TypeRef::Record(id) {
                    self.pattern_mismatch(span, &format!("`{name}`"), ty);
                    return None;
                }
                let decl = self.record_fields(id)?;
                let mut ok = true;
                let mut out: Vec<(u32, HirPattern)> = Vec::with_capacity(fields.len());
                for (field_name, sub, field_span) in fields {
                    let Some(idx) = decl.iter().position(|f| f.name == *field_name) else {
                        self.d.error(
                            "E0206",
                            *field_span,
                            format!("record `{name}` has no field `{field_name}`"),
                        );
                        ok = false;
                        continue;
                    };
                    let idx32 = u32::try_from(idx).ok()?;
                    if out.iter().any(|(i, _)| *i == idx32) {
                        self.d.error(
                            "E0206",
                            *field_span,
                            format!("field `{field_name}` appears more than once in this pattern"),
                        );
                        ok = false;
                        continue;
                    }
                    let field_ty = decl.get(idx).map(|f| f.ty.clone())?;
                    match self.pattern(sub, &field_ty, names) {
                        Some(p) => out.push((idx32, p)),
                        None => ok = false,
                    }
                }
                if !*has_rest {
                    let missing: Vec<&str> = decl
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| {
                            u32::try_from(*i).is_ok_and(|i| !out.iter().any(|(j, _)| *j == i))
                        })
                        .map(|(_, f)| f.name.as_str())
                        .collect();
                    if ok && !missing.is_empty() {
                        self.d.error_hint(
                            "E0206",
                            span,
                            format!(
                                "pattern for record `{name}` is missing field(s) `{}`",
                                missing.join("`, `")
                            ),
                            "list the fields or add `..` to ignore the rest",
                        );
                        ok = false;
                    }
                }
                if !ok {
                    return None;
                }
                mk(HirPatternKind::Record {
                    type_id: id,
                    fields: out,
                })
            }
            PatternKind::Binding(name) => {
                if name == "None" {
                    if matches!(ty, TypeRef::Option(_)) {
                        return mk(HirPatternKind::Variant {
                            type_id: OPTION_TYPE_ID,
                            variant_idx: 0,
                            args: Vec::new(),
                        });
                    }
                    self.pattern_mismatch(span, "`None`", ty);
                    return None;
                }
                if !names.insert(name.as_str()) {
                    self.d.error(
                        "E0104",
                        span,
                        format!("binding `{name}` appears more than once in this pattern"),
                    );
                    return None;
                }
                let slot = self.bind(name, Some(ty.clone()), false, BindSite::Other(span));
                mk(HirPatternKind::Binding(slot))
            }
            PatternKind::Bool(b) => {
                if *ty != TypeRef::Bool {
                    self.pattern_mismatch(span, "`Bool`", ty);
                    return None;
                }
                mk(HirPatternKind::Bool(*b))
            }
            PatternKind::Int(n) => {
                if *ty != TypeRef::Int {
                    self.pattern_mismatch(span, "`Int`", ty);
                    return None;
                }
                mk(HirPatternKind::Int(*n))
            }
            PatternKind::IntRange {
                start,
                end,
                inclusive,
            } => {
                if *ty != TypeRef::Int {
                    self.pattern_mismatch(span, "`Int`", ty);
                    return None;
                }
                mk(HirPatternKind::IntRange {
                    start: *start,
                    end: *end,
                    inclusive: *inclusive,
                })
            }
            PatternKind::String(s) => {
                if *ty != TypeRef::String {
                    self.pattern_mismatch(span, "`String`", ty);
                    return None;
                }
                mk(HirPatternKind::String(s.clone()))
            }
            PatternKind::Variant {
                module,
                enum_name,
                variant_name,
                args,
            } => {
                let (type_id, variant_idx, payload, label): (TypeId, u8, Vec<TypeRef>, String) =
                    match enum_name {
                        None => {
                            let resolved = match (variant_name.as_str(), ty) {
                                ("None", TypeRef::Option(_)) => {
                                    Some((OPTION_TYPE_ID, 0, Vec::new()))
                                }
                                ("Some", TypeRef::Option(inner)) => {
                                    Some((OPTION_TYPE_ID, 1, alloc::vec![(**inner).clone()]))
                                }
                                ("Ok", TypeRef::Result(ok, _)) => {
                                    Some((RESULT_TYPE_ID, 0, alloc::vec![(**ok).clone()]))
                                }
                                ("Err", TypeRef::Result(_, err)) => {
                                    Some((RESULT_TYPE_ID, 1, alloc::vec![(**err).clone()]))
                                }
                                ("None" | "Some" | "Ok" | "Err", _) => None,
                                (other, _) => {
                                    self.d.error(
                                        "E0103",
                                        span,
                                        format!("unknown variant `{other}`"),
                                    );
                                    return None;
                                }
                            };
                            let Some((id, idx, payload)) = resolved else {
                                self.pattern_mismatch(span, &format!("`{variant_name}`"), ty);
                                return None;
                            };
                            (id, idx, payload, variant_name.clone())
                        }
                        Some(enum_name) => {
                            let id = self.resolve_enum(module.as_deref(), enum_name, span)?;
                            if *ty != TypeRef::Enum(id) {
                                let label = format!("`{enum_name}::{variant_name}`");
                                self.pattern_mismatch(span, &label, ty);
                                return None;
                            }
                            let (idx, payload) =
                                self.variant_of(id, enum_name, variant_name, span)?;
                            (
                                id,
                                idx,
                                payload.to_vec(),
                                format!("{enum_name}::{variant_name}"),
                            )
                        }
                    };
                if args.len() != payload.len() {
                    self.d.error(
                        "E0241",
                        span,
                        format!(
                            "variant `{label}` has {} field(s) but the pattern has {}",
                            payload.len(),
                            args.len()
                        ),
                    );
                    return None;
                }
                let mut ok = true;
                let mut sub = Vec::with_capacity(args.len());
                for (arg, arg_ty) in args.iter().zip(payload.iter()) {
                    match self.pattern(arg, arg_ty, names) {
                        Some(p) => sub.push(p),
                        None => ok = false,
                    }
                }
                if !ok {
                    return None;
                }
                mk(HirPatternKind::Variant {
                    type_id,
                    variant_idx,
                    args: sub,
                })
            }
        }
    }

    // ----- exhaustiveness -----------------------------------------------------------------

    fn check_exhaustive(&mut self, ty: &TypeRef, arms: &[HirMatchArm], span: Span) -> bool {
        let space = PatSpace { g: self.g };
        let tys = core::slice::from_ref(ty);
        // Guarded arms may fall through, so they never count toward coverage.
        let mut rows: Vec<Vec<Pat>> = Vec::with_capacity(arms.len());
        for arm in arms {
            let row = alloc::vec![space.pat(&arm.pattern)];
            if !space.useful(&rows, &row, tys) {
                self.d.warning(
                    "W0001",
                    arm.pattern.span,
                    "unreachable match arm: earlier arms already cover it",
                );
            }
            if arm.guard.is_none() {
                rows.push(row);
            }
        }
        if !space.useful(&rows, &[Pat::Wild], tys) {
            return true;
        }
        let mut missing: Vec<String> = Vec::new();
        if let Some(ctors) = space.ctors(ty) {
            for (c, payload) in ctors.iter().enumerate() {
                let Ok(c16) = u16::try_from(c) else {
                    continue;
                };
                let probe = Pat::Ctor(c16, alloc::vec![Pat::Wild; payload.len()]);
                if space.useful(&rows, &[probe], tys) {
                    missing.push(space.ctor_name(ty, c16, payload.len()));
                }
            }
        }
        let msg = if missing.is_empty() {
            String::from("non-exhaustive match: not all values are covered")
        } else {
            format!("non-exhaustive match: missing `{}`", missing.join("`, `"))
        };
        let hint = if missing.is_empty() {
            String::from("add the missing arms or a wildcard `_` arm")
        } else {
            format!(
                "add the missing arms or a wildcard `_` arm: `{}`",
                missing.join("`, `")
            )
        };
        let mut diag = Diagnostic::error("E0240", span, msg)
            .with_label("patterns not covered")
            .with_hint(hint);
        // Insert placeholder arms just before the closing `}` of the `match`.
        let insertable = missing.iter().all(|m| !m.contains('.') && !m.contains('{'));
        if insertable && let Some(close) = span.end.checked_sub(1) {
            let text: String = if missing.is_empty() {
                String::from("_ => (),\n")
            } else {
                missing.iter().fold(String::new(), |mut acc, m| {
                    acc.push_str(m);
                    acc.push_str(" => (),\n");
                    acc
                })
            };
            let at = Span::new(span.source, close, close);
            diag = diag.with_fix(Fix::single(
                "add the missing match arms",
                Applicability::HasPlaceholders,
                at,
                text,
            ));
        }
        self.d.report(diag);
        false
    }
}

/// Lazy `Option` methods lowered to a `match` by [`Fcx::option_lazy`].
const OPTION_LAZY: [&str; 5] = [
    "unwrap_or_else",
    "ok_or_else",
    "or_else",
    "filter",
    "expect",
];

/// Lazy `Result` methods lowered to a `match` by [`Fcx::result_lazy`].
const RESULT_LAZY: [&str; 6] = [
    "unwrap_or_else",
    "or_else",
    "ok",
    "err",
    "context",
    "expect",
];

/// Every dot method name, used to suggest corrections for unknown methods.
const ALL_METHODS: [&str; 76] = [
    "to_string",
    "to_float",
    "abs",
    "min",
    "max",
    "to_int",
    "floor",
    "ceil",
    "round",
    "trunc",
    "sqrt",
    "byte_len",
    "char_len",
    "is_empty",
    "starts_with",
    "ends_with",
    "contains",
    "slice",
    "split",
    "trim",
    "to_ascii_lower",
    "to_ascii_upper",
    "replace",
    "parse_int",
    "parse_float",
    "strip_prefix",
    "strip_suffix",
    "find",
    "lines",
    "matches_glob",
    "sha256",
    "bytes",
    "chars",
    "to_utf8",
    "len",
    "get",
    "concat",
    "reverse",
    "sort",
    "first",
    "last",
    "join",
    "contains_key",
    "keys",
    "values",
    "is_some",
    "is_none",
    "unwrap_or",
    "is_ok",
    "is_err",
    "map",
    "filter",
    "fold",
    "any",
    "all",
    "flat_map",
    "sort_by_key",
    "group_by",
    "try_map",
    "and_then",
    "ok_or",
    "map_err",
    "unwrap_or_else",
    "ok_or_else",
    "or_else",
    "expect",
    "ok",
    "err",
    "context",
    "push",
    "pop",
    "set",
    "insert",
    "remove",
    "to_json",
    "digest",
];

/// Method names available on a receiver of type `ty`.
fn method_names(ty: &TypeRef) -> Vec<&'static str> {
    ALL_METHODS
        .iter()
        .copied()
        .chain(core::iter::once("parse_json"))
        .filter(|m| {
            method_sig(ty, m).is_some()
                || is_special_method(ty, m)
                || mut_method_sig(ty, m).is_some()
        })
        .collect()
}

const fn local(slot: u32, ty: TypeRef, span: Span) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Local(slot),
        ty,
        span,
    }
}

const fn variant(
    type_id: TypeId,
    variant_idx: u8,
    args: Vec<HirExpr>,
    ty: TypeRef,
    span: Span,
) -> HirExpr {
    HirExpr {
        kind: HirExprKind::VariantInit {
            type_id,
            variant_idx,
            args,
        },
        ty,
        span,
    }
}

const fn pat_variant(
    type_id: TypeId,
    variant_idx: u8,
    args: Vec<HirPattern>,
    ty: TypeRef,
    span: Span,
) -> HirPattern {
    HirPattern {
        kind: HirPatternKind::Variant {
            type_id,
            variant_idx,
            args,
        },
        ty,
        span,
    }
}

const fn pat_bind(slot: u32, ty: TypeRef, span: Span) -> HirPattern {
    HirPattern {
        kind: HirPatternKind::Binding(slot),
        ty,
        span,
    }
}

const fn pat_wild(ty: TypeRef, span: Span) -> HirPattern {
    HirPattern {
        kind: HirPatternKind::Wildcard,
        ty,
        span,
    }
}

const fn arm(pattern: HirPattern, guard: Option<HirExpr>, body: HirExpr) -> HirMatchArm {
    let span = body.span;
    HirMatchArm {
        pattern,
        guard,
        body,
        span,
    }
}

/// A diverging block of type `ty` that evaluates `message` and traps (`expect` failure).
fn fail(message: HirExpr, ty: TypeRef, span: Span) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Block(HirBlock {
            stmts: alloc::vec![HirStmt {
                kind: HirStmtKind::Fail { message },
                span,
            }],
            tail: None,
            ty: ty.clone(),
            span,
        }),
        ty,
        span,
    }
}

/// HIR literal for a checked constant; a `List<String>` constant becomes a fresh list
/// literal at every use, so each reference gets its own list.
fn lit_kind(lit: &ConstLit, span: Span) -> HirExprKind {
    match lit {
        ConstLit::Unit => HirExprKind::Unit,
        ConstLit::Bool(b) => HirExprKind::Bool(*b),
        ConstLit::Int(n) => HirExprKind::Int(*n),
        ConstLit::Float(f) => HirExprKind::Float(*f),
        ConstLit::String(s) => HirExprKind::String(s.clone()),
        ConstLit::StringList(items) => HirExprKind::List(
            items
                .iter()
                .map(|item| HirExpr {
                    kind: HirExprKind::String(item.value.clone()),
                    ty: TypeRef::String,
                    span,
                })
                .collect(),
        ),
    }
}

/// Static metadata for a checked constant.
fn const_value(lit: &ConstLit) -> HirConstValue {
    match lit {
        ConstLit::Unit => HirConstValue::Unit,
        ConstLit::Bool(b) => HirConstValue::Bool(*b),
        ConstLit::Int(n) => HirConstValue::Int(*n),
        ConstLit::Float(f) => HirConstValue::Float(*f),
        ConstLit::String(s) => HirConstValue::String(s.clone()),
        ConstLit::StringList(items) => {
            HirConstValue::StringList(items.iter().map(|item| item.value.clone()).collect())
        }
    }
}

/// Every successfully checked `pub const` of the root module, sorted by name.
fn root_pub_consts(globals: &Globals<'_>) -> Vec<HirPubConst> {
    let root = globals.graph.root;
    let (Some(module), Some(names)) = (globals.graph.modules.get(root), globals.items.get(root))
    else {
        return Vec::new();
    };
    let mut out: Vec<HirPubConst> = module
        .ast
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Const(decl) if decl.is_pub => Some(decl),
            _ => None,
        })
        .filter_map(|decl| {
            let ItemKind::Const(idx) = names.get(decl.name.as_str())?.kind else {
                return None;
            };
            let entry = globals.consts.get(usize::try_from(idx).ok()?)?.as_ref()?;
            Some(HirPubConst {
                name: decl.name.clone(),
                value: const_value(entry.value),
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// Higher-order `List` methods taking an inline lambda.
const LIST_HOFS: [&str; 9] = [
    "map",
    "filter",
    "fold",
    "any",
    "all",
    "find",
    "flat_map",
    "sort_by_key",
    "group_by",
];

/// Whether `ty.method(...)` is a lambda combinator or JSON method rather than a builtin.
fn is_special_method(ty: &TypeRef, method: &str) -> bool {
    let typed = match ty {
        TypeRef::List(_) => LIST_HOFS.contains(&method) || method == "try_map",
        TypeRef::Option(_) => {
            matches!(method, "map" | "and_then" | "ok_or") || OPTION_LAZY.contains(&method)
        }
        TypeRef::Result(..) => {
            matches!(method, "map" | "map_err" | "and_then") || RESULT_LAZY.contains(&method)
        }
        TypeRef::String => method == "parse_json",
        _ => false,
    };
    typed || matches!(method, "to_json" | "digest")
}

/// First variable bound anywhere inside `pattern` (`None` is a variant, not a binding).
fn first_binding(pattern: &Pattern) -> Option<&str> {
    match &pattern.kind {
        PatternKind::Binding(name) if name != "None" => Some(name.as_str()),
        PatternKind::Variant { args, .. } => args.iter().find_map(first_binding),
        PatternKind::Record { fields, .. } => fields.iter().find_map(|(_, p, _)| first_binding(p)),
        PatternKind::Or(alts) => alts.iter().find_map(first_binding),
        PatternKind::Wildcard
        | PatternKind::Binding(_)
        | PatternKind::Bool(_)
        | PatternKind::Int(_)
        | PatternKind::IntRange { .. }
        | PatternKind::String(_) => None,
    }
}

const fn binop_str(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Eq => "==",
        BinOp::NotEq => "!=",
        BinOp::Lt => "<",
        BinOp::LtEq => "<=",
        BinOp::Gt => ">",
        BinOp::GtEq => ">=",
        BinOp::And => "&&",
        BinOp::Or => "||",
        BinOp::Range => "..",
        BinOp::RangeInclusive => "..=",
    }
}

/// Decompose `root.f[i].g` into its root name and path steps.
fn expr_path(expr: &Expr) -> Option<(&str, Span, Vec<PathStep<'_>>)> {
    let mut steps = Vec::new();
    let mut cur = expr;
    loop {
        match &cur.kind {
            ExprKind::Field {
                target,
                field,
                field_span,
            } => {
                steps.push(PathStep::Field(field.as_str(), *field_span));
                cur = target;
            }
            ExprKind::Index { target, index } => {
                steps.push(PathStep::Index(index, index.span));
                cur = target;
            }
            ExprKind::Ident(name) => {
                steps.reverse();
                return Some((name.as_str(), cur.span, steps));
            }
            _ => return None,
        }
    }
}

/// Internal `String` methods callable only from bundled `std.*` modules, which wrap them in
/// a public API (`std.regex`). Elsewhere they are unknown methods.
fn std_intrinsic_sig(recv: &TypeRef, method: &str) -> Option<(MethodKind, Vec<TypeRef>, TypeRef)> {
    use TypeRef as T;
    let result = |ok: TypeRef| T::Result(bx(ok), bx(T::String));
    match (recv, method) {
        (T::String, "__regex_is_match") => Some((
            MethodKind::Builtin(BuiltinId::RegexIsMatch),
            alloc::vec![T::String],
            result(T::Bool),
        )),
        (T::String, "__regex_find") => Some((
            MethodKind::Builtin(BuiltinId::RegexFind),
            alloc::vec![T::String, T::Int],
            result(T::List(bx(T::Int))),
        )),
        _ => None,
    }
}

/// Signature of a non-mutating dot method: lowering, argument types, and result type.
fn method_sig(recv: &TypeRef, method: &str) -> Option<(MethodKind, Vec<TypeRef>, TypeRef)> {
    use BuiltinId as B;
    use TypeRef as T;
    let b =
        |id: B, params: Vec<TypeRef>, ret: TypeRef| Some((MethodKind::Builtin(id), params, ret));
    let opt = |t: TypeRef| T::Option(bx(t));
    let list = |t: TypeRef| T::List(bx(t));
    match (recv, method) {
        (T::Int, "to_string") => b(B::IntToString, Vec::new(), T::String),
        (T::Int, "to_float") => b(B::IntToFloat, Vec::new(), T::Float),
        (T::Int, "abs") => b(B::IntAbs, Vec::new(), T::Int),
        (T::Int, "min") => b(B::IntMin, alloc::vec![T::Int], T::Int),
        (T::Int, "max") => b(B::IntMax, alloc::vec![T::Int], T::Int),
        (T::Float, "to_string") => b(B::FloatToString, Vec::new(), T::String),
        (T::Float, "to_int") => b(B::FloatToInt, Vec::new(), T::Int),
        (T::Float, "abs") => b(B::FloatAbs, Vec::new(), T::Float),
        (T::Float, "floor") => b(B::FloatFloor, Vec::new(), T::Float),
        (T::Float, "ceil") => b(B::FloatCeil, Vec::new(), T::Float),
        (T::Float, "round") => b(B::FloatRound, Vec::new(), T::Float),
        (T::Float, "trunc") => b(B::FloatTrunc, Vec::new(), T::Float),
        (T::Float, "sqrt") => b(B::FloatSqrt, Vec::new(), T::Float),
        (T::Bool, "to_string") => b(B::BoolToString, Vec::new(), T::String),
        (T::String, "byte_len") => b(B::StringByteLen, Vec::new(), T::Int),
        (T::String, "char_len") => b(B::StringCharLen, Vec::new(), T::Int),
        (T::String, "is_empty") => b(B::StringIsEmpty, Vec::new(), T::Bool),
        (T::String, "starts_with") => b(B::StringStartsWith, alloc::vec![T::String], T::Bool),
        (T::String, "ends_with") => b(B::StringEndsWith, alloc::vec![T::String], T::Bool),
        (T::String, "contains") => b(B::StringContains, alloc::vec![T::String], T::Bool),
        (T::String, "slice") => b(B::StringSlice, alloc::vec![T::Int, T::Int], opt(T::String)),
        (T::String, "split") => b(B::StringSplit, alloc::vec![T::String], list(T::String)),
        (T::String, "trim") => b(B::StringTrim, Vec::new(), T::String),
        (T::String, "to_ascii_lower") => b(B::StringToAsciiLower, Vec::new(), T::String),
        (T::String, "to_ascii_upper") => b(B::StringToAsciiUpper, Vec::new(), T::String),
        (T::String, "replace") => b(
            B::StringReplace,
            alloc::vec![T::String, T::String],
            T::String,
        ),
        (T::String, "parse_int") => b(B::StringParseInt, Vec::new(), opt(T::Int)),
        (T::String, "parse_float") => b(B::StringParseFloat, Vec::new(), opt(T::Float)),
        (T::String, "strip_prefix") => {
            b(B::StringStripPrefix, alloc::vec![T::String], opt(T::String))
        }
        (T::String, "strip_suffix") => {
            b(B::StringStripSuffix, alloc::vec![T::String], opt(T::String))
        }
        (T::String, "find") => b(B::StringFind, alloc::vec![T::String], opt(T::Int)),
        (T::String, "lines") => b(B::StringLines, Vec::new(), list(T::String)),
        (T::String, "matches_glob") => b(B::StringMatchesGlob, alloc::vec![T::String], T::Bool),
        (T::String, "sha256") => b(B::StringSha256, Vec::new(), T::String),
        (T::String, "bytes") => b(B::StringBytes, Vec::new(), list(T::Int)),
        (T::String, "chars") => b(B::StringChars, Vec::new(), list(T::String)),
        (T::List(e), "to_utf8") if **e == T::Int => b(B::ListToUtf8, Vec::new(), opt(T::String)),
        (T::List(e), "sha256") if **e == T::Int => b(B::ListSha256, Vec::new(), opt(T::String)),
        (T::List(_), "unique") => b(B::ListUnique, Vec::new(), recv.clone()),
        (T::List(_), "chunk") => b(B::ListChunk, alloc::vec![T::Int], list(recv.clone())),
        (T::List(_), "len") => Some((MethodKind::ListLen, Vec::new(), T::Int)),
        (T::List(_), "is_empty") => b(B::ListIsEmpty, Vec::new(), T::Bool),
        (T::List(e), "get") => b(B::ListGetOpt, alloc::vec![T::Int], opt((**e).clone())),
        (T::List(_), "slice") => b(B::ListSlice, alloc::vec![T::Int, T::Int], recv.clone()),
        (T::List(_), "concat") => b(B::ListConcat, alloc::vec![recv.clone()], recv.clone()),
        (T::List(e), "contains") => b(B::ListContains, alloc::vec![(**e).clone()], T::Bool),
        (T::List(_), "reverse") => b(B::ListReverse, Vec::new(), recv.clone()),
        (T::List(e), "sort") if matches!(**e, T::Int | T::Float | T::String) => {
            b(B::ListSort, Vec::new(), recv.clone())
        }
        (T::List(e), "first") => b(B::ListFirst, Vec::new(), opt((**e).clone())),
        (T::List(e), "last") => b(B::ListLast, Vec::new(), opt((**e).clone())),
        (T::List(e), "join") if **e == T::String => {
            b(B::ListJoin, alloc::vec![T::String], T::String)
        }
        (T::Map(..), "len") => Some((MethodKind::MapLen, Vec::new(), T::Int)),
        (T::Map(..), "is_empty") => b(B::MapIsEmpty, Vec::new(), T::Bool),
        (T::Map(k, v), "get") => b(B::MapGetOpt, alloc::vec![key_type(*k)], opt((**v).clone())),
        (T::Map(k, _), "contains_key") => b(B::MapContainsKey, alloc::vec![key_type(*k)], T::Bool),
        (T::Map(k, _), "keys") => b(B::MapKeys, Vec::new(), list(key_type(*k))),
        (T::Map(_, v), "values") => b(B::MapValues, Vec::new(), list((**v).clone())),
        (T::Map(..), "merge") => b(B::MapMerge, alloc::vec![recv.clone()], recv.clone()),
        (T::Option(_), "is_some") => b(B::OptionIsSome, Vec::new(), T::Bool),
        (T::Option(_), "is_none") => b(B::OptionIsNone, Vec::new(), T::Bool),
        (T::Option(t), "unwrap_or") => {
            b(B::OptionUnwrapOr, alloc::vec![(**t).clone()], (**t).clone())
        }
        (T::Result(..), "is_ok") => b(B::ResultIsOk, Vec::new(), T::Bool),
        (T::Result(..), "is_err") => b(B::ResultIsErr, Vec::new(), T::Bool),
        (T::Result(t, _), "unwrap_or") => {
            b(B::ResultUnwrapOr, alloc::vec![(**t).clone()], (**t).clone())
        }
        _ => None,
    }
}

/// Signature of a mutating collection method: argument types and result type.
fn mut_method_sig(recv: &TypeRef, method: &str) -> Option<(Vec<TypeRef>, TypeRef)> {
    match (recv, method) {
        (TypeRef::List(e), "push") => Some((alloc::vec![(**e).clone()], TypeRef::Unit)),
        (TypeRef::List(e), "pop") => Some((Vec::new(), TypeRef::Option(e.clone()))),
        (TypeRef::List(e), "set") => {
            Some((alloc::vec![TypeRef::Int, (**e).clone()], TypeRef::Unit))
        }
        (TypeRef::Map(k, v), "insert") => {
            Some((alloc::vec![key_type(*k), (**v).clone()], TypeRef::Unit))
        }
        (TypeRef::Map(k, v), "remove") => {
            Some((alloc::vec![key_type(*k)], TypeRef::Option(v.clone())))
        }
        _ => None,
    }
}

/// Simplified pattern used by the usefulness-based exhaustiveness algorithm.
#[derive(Debug, Clone, PartialEq)]
enum Pat {
    Wild,
    /// Constructor of a finite type (`false`/`true`, or a variant index) with sub-patterns.
    Ctor(u16, Vec<Self>),
    /// Literal of an infinite type (`Int`, `String`).
    Lit(LitKey),
    /// Or-pattern: matches when any alternative matches.
    Or(Vec<Self>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LitKey {
    Int(i64),
    IntRange(i64, i64, bool),
    Str(String),
}

struct PatSpace<'g, 'a> {
    g: &'g Globals<'a>,
}

/// Replace every row whose head is an or-pattern with one row per alternative.
fn expand_or_rows(rows: &[Vec<Pat>]) -> Vec<Vec<Pat>> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        match row.split_first() {
            Some((Pat::Or(alts), tail)) => {
                for alt in alts {
                    let mut expanded = alloc::vec![alt.clone()];
                    expanded.extend_from_slice(tail);
                    out.push(expanded);
                }
            }
            _ => out.push(row.clone()),
        }
    }
    out
}

impl PatSpace<'_, '_> {
    /// Simplify a checked pattern; records become their single product constructor.
    fn pat(&self, pattern: &HirPattern) -> Pat {
        match &pattern.kind {
            HirPatternKind::Wildcard | HirPatternKind::Binding(_) => Pat::Wild,
            HirPatternKind::Bool(b) => Pat::Ctor(u16::from(*b), Vec::new()),
            HirPatternKind::Int(n) => Pat::Lit(LitKey::Int(*n)),
            HirPatternKind::IntRange {
                start,
                end,
                inclusive,
            } => Pat::Lit(LitKey::IntRange(*start, *end, *inclusive)),
            HirPatternKind::String(s) => Pat::Lit(LitKey::Str(s.clone())),
            HirPatternKind::Variant {
                variant_idx, args, ..
            } => Pat::Ctor(
                u16::from(*variant_idx),
                args.iter().map(|a| self.pat(a)).collect(),
            ),
            HirPatternKind::Record { type_id, fields } => {
                let arity = self.ctor_tys(&TypeRef::Record(*type_id), 0).len();
                let mut sub = alloc::vec![Pat::Wild; arity];
                for (idx, field) in fields {
                    if let Some(slot) = usize::try_from(*idx).ok().and_then(|i| sub.get_mut(i)) {
                        *slot = self.pat(field);
                    }
                }
                Pat::Ctor(0, sub)
            }
            HirPatternKind::Or(alts) => Pat::Or(alts.iter().map(|a| self.pat(a)).collect()),
        }
    }

    /// Payload types of every constructor of a finite type, or `None` for infinite types.
    fn ctors(&self, ty: &TypeRef) -> Option<Vec<Vec<TypeRef>>> {
        match ty {
            TypeRef::Bool => Some(alloc::vec![Vec::new(), Vec::new()]),
            TypeRef::Option(inner) => Some(alloc::vec![Vec::new(), alloc::vec![(**inner).clone()]]),
            TypeRef::Result(ok, err) => Some(alloc::vec![
                alloc::vec![(**ok).clone()],
                alloc::vec![(**err).clone()]
            ]),
            TypeRef::Enum(id) | TypeRef::Record(id) => match self.g.table.get(*id)? {
                TypeDef::Enum { variants, .. } => {
                    Some(variants.iter().map(|v| v.payload.clone()).collect())
                }
                TypeDef::Record { fields, .. } => {
                    Some(alloc::vec![fields.iter().map(|f| f.ty.clone()).collect()])
                }
            },
            _ => None,
        }
    }

    fn ctor_tys(&self, ty: &TypeRef, ctor: u16) -> Vec<TypeRef> {
        self.ctors(ty)
            .and_then(|all| all.into_iter().nth(usize::from(ctor)))
            .unwrap_or_default()
    }

    fn ctor_name(&self, ty: &TypeRef, ctor: u16, arity: usize) -> String {
        let base = match ty {
            TypeRef::Bool => String::from(if ctor == 0 { "false" } else { "true" }),
            TypeRef::Option(_) => String::from(if ctor == 0 { "None" } else { "Some" }),
            TypeRef::Result(..) => String::from(if ctor == 0 { "Ok" } else { "Err" }),
            TypeRef::Enum(id) => match self.g.table.get(*id) {
                Some(TypeDef::Enum { name, variants }) => {
                    let variant = variants
                        .get(usize::from(ctor))
                        .map_or("?", |v| v.name.as_str());
                    format!("{name}::{variant}")
                }
                _ => String::from("?"),
            },
            TypeRef::Record(id) => {
                let name = self.g.table.get(*id).map_or("?", TypeDef::name);
                return format!("{name} {{ .. }}");
            }
            _ => String::from("_"),
        };
        if arity == 0 {
            base
        } else {
            let wild: Vec<&str> = alloc::vec!["_"; arity];
            format!("{base}({})", wild.join(", "))
        }
    }

    /// Classic usefulness check: is there a value matched by `q` that no row in `rows` matches?
    fn useful(&self, rows: &[Vec<Pat>], q: &[Pat], tys: &[TypeRef]) -> bool {
        if rows
            .iter()
            .any(|row| matches!(row.first(), Some(Pat::Or(_))))
        {
            return self.useful(&expand_or_rows(rows), q, tys);
        }
        if let Some((Pat::Or(alts), rest)) = q.split_first() {
            return alts.iter().any(|alt| {
                let mut nq = alloc::vec![alt.clone()];
                nq.extend_from_slice(rest);
                self.useful(rows, &nq, tys)
            });
        }
        let Some((head, rest)) = q.split_first() else {
            return rows.is_empty();
        };
        let Some((ty0, tys_rest)) = tys.split_first() else {
            return rows.is_empty();
        };
        match head {
            Pat::Ctor(c, args) => {
                let sub = self.ctor_tys(ty0, *c);
                let srows = specialize(rows, *c, sub.len());
                let mut nq = args.clone();
                nq.extend_from_slice(rest);
                let mut nt = sub;
                nt.extend_from_slice(tys_rest);
                self.useful(&srows, &nq, &nt)
            }
            Pat::Lit(lit) => {
                let srows: Vec<Vec<Pat>> = rows
                    .iter()
                    .filter_map(|row| {
                        let (h, t) = row.split_first()?;
                        match h {
                            Pat::Wild => Some(t.to_vec()),
                            Pat::Lit(other) if other == lit => Some(t.to_vec()),
                            _ => None,
                        }
                    })
                    .collect();
                self.useful(&srows, rest, tys_rest)
            }
            Pat::Wild => {
                if let Some(all) = self.ctors(ty0) {
                    let present: BTreeSet<u16> = rows
                        .iter()
                        .filter_map(|row| match row.first() {
                            Some(Pat::Ctor(c, _)) => Some(*c),
                            _ => None,
                        })
                        .collect();
                    let complete = (0..all.len())
                        .all(|c| u16::try_from(c).is_ok_and(|c| present.contains(&c)));
                    if complete {
                        return all.iter().enumerate().any(|(c, sub)| {
                            let Ok(c) = u16::try_from(c) else {
                                return false;
                            };
                            let srows = specialize(rows, c, sub.len());
                            let mut nq = alloc::vec![Pat::Wild; sub.len()];
                            nq.extend_from_slice(rest);
                            let mut nt = sub.clone();
                            nt.extend_from_slice(tys_rest);
                            self.useful(&srows, &nq, &nt)
                        });
                    }
                }
                let drows: Vec<Vec<Pat>> = rows
                    .iter()
                    .filter_map(|row| {
                        let (h, t) = row.split_first()?;
                        matches!(h, Pat::Wild).then(|| t.to_vec())
                    })
                    .collect();
                self.useful(&drows, rest, tys_rest)
            }
            Pat::Or(_) => false,
        }
    }
}

fn specialize(rows: &[Vec<Pat>], ctor: u16, arity: usize) -> Vec<Vec<Pat>> {
    rows.iter()
        .filter_map(|row| {
            let (h, t) = row.split_first()?;
            match h {
                Pat::Ctor(c, args) if *c == ctor => {
                    let mut out = args.clone();
                    out.extend_from_slice(t);
                    Some(out)
                }
                Pat::Wild => {
                    let mut out = alloc::vec![Pat::Wild; arity];
                    out.extend_from_slice(t);
                    Some(out)
                }
                _ => None,
            }
        })
        .collect()
}
