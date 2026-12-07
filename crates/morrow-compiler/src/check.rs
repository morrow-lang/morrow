//! Bidirectional local typechecker producing [`HirProgram`].
//!
//! Diagnostic codes emitted by resolution and checking:
//!
//! | Code | Meaning |
//! | --- | --- |
//! | `E0100` | Missing module (root or import). |
//! | `E0101` | Import cycle. |
//! | `E0102` | Private item accessed from another module. |
//! | `E0103` | Unresolved name, type, module, or variant. |
//! | `E0104` | Duplicate or reserved definition. |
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
//! | `E0230` | Unused non-`Unit` expression statement. |
//! | `E0240` | Non-exhaustive `match`. |
//! | `E0241` | Pattern does not match the scrutinee type. |
//! | `W0001` | Unreachable `match` arm. |

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use morrow_bytecode::BuiltinId;
use morrow_core::{
    CompileLimits, Diagnostic, FieldDef, MapKeyType, OPTION_TYPE_ID, RESULT_TYPE_ID, Severity,
    SourceId, SourceSet, Span, TypeDef, TypeId, TypeRef, VariantDef,
};
use morrow_syntax::{
    AssignOp, BinOp, Block, ConstLit, Expr, ExprKind, MatchArm, Module, Pattern, PatternKind, Stmt,
    StmtKind, StringPart, UnaryOp,
};

use crate::hir::{
    HirBlock, HirExpr, HirExprKind, HirFn, HirLValue, HirLValueStep, HirMatchArm, HirMutOp,
    HirPattern, HirPatternKind, HirProgram, HirStmt, HirStmtKind,
};
use crate::resolve::{
    Diags, FnEntry, Globals, ItemKind, Lookup, build_module_graph, collect_globals,
};

/// Resolve modules and bidirectionally typecheck `root_module` with explicit options.
pub fn check_with_options(
    sources: &SourceSet,
    root_module: &str,
    options: &crate::CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    check(sources, root_module, &options.limits, diags)
}

/// Resolve modules and bidirectionally typecheck `root_module` into `HirProgram`.
///
/// Parses the root module and every module reachable through `import`, then delegates to
/// [`check_parsed_modules`]. Parse errors stop checking.
pub fn check(
    sources: &SourceSet,
    root_module: &str,
    limits: &CompileLimits,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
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
            if let morrow_syntax::Item::Import(decl) = item
                && let Some(dep) = sources.get_by_name(&decl.name)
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
    check_parsed_modules(&refs, root_module, limits, diags)
}

/// Resolve and typecheck already-parsed modules starting at `root_module`.
pub fn check_parsed_modules(
    modules: &[(SourceId, &str, &Module)],
    root_module: &str,
    limits: &CompileLimits,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let mut d = Diags::new(diags, limits.max_diagnostics);
    let graph = build_module_graph(modules, root_module, &mut d)?;
    let globals = collect_globals(graph, limits, &mut d);
    let mut funcs = Vec::with_capacity(globals.fns.len());
    for entry in &globals.fns {
        if !entry.sig_ok {
            continue;
        }
        let mut fcx = Fcx::new(&globals, &mut d, entry.module, entry.sig.ret.clone());
        if let Some(func) = fcx.check_fn(entry) {
            funcs.push(func);
        }
    }
    if d.has_errors() {
        return None;
    }
    Some(HirProgram {
        types: globals.table.clone(),
        externs: globals.externs.clone(),
        funcs,
        tests: Vec::new(),
    })
}

/// A local binding visible in the current scope chain.
#[derive(Debug, Clone)]
struct Local {
    slot: u32,
    /// `None` when the binding's initializer failed to typecheck (suppresses cascades).
    ty: Option<TypeRef>,
    mutable: bool,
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
        }
    }

    // ----- scopes -------------------------------------------------------------------------

    const fn fresh_slot(&mut self) -> u32 {
        let slot = self.next_slot;
        self.next_slot = self.next_slot.saturating_add(1);
        slot
    }

    fn bind(&mut self, name: &str, ty: Option<TypeRef>, mutable: bool) -> u32 {
        let slot = self.fresh_slot();
        if name != "_"
            && let Some(scope) = self.scopes.last_mut()
        {
            scope.insert(String::from(name), Local { slot, ty, mutable });
        }
        slot
    }

    fn local(&self, name: &str) -> Option<&Local> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    fn is_module_ref(&self, name: &str) -> bool {
        self.local(name).is_none() && self.g.imported_module(self.module, name).is_some()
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
        self.d.error("E0200", span, msg);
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

    fn check_fn(&mut self, entry: &FnEntry<'_>) -> Option<HirFn> {
        let decl = entry.decl;
        self.scopes.push(BTreeMap::new());
        let mut seen = BTreeSet::new();
        for (param, ty) in decl.params.iter().zip(entry.sig.params.iter()) {
            if param.name != "_" && !seen.insert(param.name.as_str()) {
                self.d.error(
                    "E0104",
                    param.span,
                    format!("parameter `{}` is declared more than once", param.name),
                );
            }
            self.bind(&param.name, Some(ty.clone()), false);
        }
        let ret = entry.sig.ret.clone();
        let body = self.block_against(&decl.body, &ret);
        self.scopes.pop();
        let (body, _) = body?;
        Some(HirFn {
            name: entry.name.clone(),
            is_export: entry.is_export,
            sig: entry.sig.clone(),
            local_count: self.next_slot,
            body,
            span: decl.span,
        })
    }

    // ----- blocks and statements ----------------------------------------------------------

    fn block(&mut self, block: &Block, exp: Option<&TypeRef>) -> Option<(HirBlock, bool)> {
        self.scopes.push(BTreeMap::new());
        let result = self.block_inner(block, exp);
        self.scopes.pop();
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
            self.d.error("E0200", span, msg);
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
                let checked = match &ann {
                    Some(want) => self.expr_against(value, want),
                    None => self.expr(value, None),
                };
                let Some(checked) = checked else {
                    self.bind(name, None, *mutable);
                    return None;
                };
                if ann_failed {
                    self.bind(name, None, *mutable);
                    return None;
                }
                let bound_ty = ann.unwrap_or_else(|| checked.e.ty.clone());
                if ty.is_none() && !self.g.check_depth(&bound_ty, value.span, self.d) {
                    self.bind(name, None, *mutable);
                    return None;
                }
                let slot = if name == "_" {
                    None
                } else {
                    Some(self.bind(name, Some(bound_ty), *mutable))
                };
                mk(
                    HirStmtKind::Let {
                        slot,
                        value: checked.e,
                    },
                    checked.div,
                )
            }
            StmtKind::LetElse { .. } => {
                self.d
                    .error("E0001", span, "`let ... else` not yet implemented");
                None
            }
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
                    self.d.error_hint(
                        "E0210",
                        target.span,
                        format!("cannot assign to immutable binding `{}`", target.root),
                        format!("declare it with `let mut {}`", target.root),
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
                if self.loop_depth == 0 {
                    let word = if is_break { "break" } else { "continue" };
                    self.d.error(
                        "E0221",
                        span,
                        format!("`{word}` is only valid inside `for` or `while`"),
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
                let ret = self.ret.clone();
                if let Some(value) = value {
                    let value = self.expr_against(value, &ret)?;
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

    fn for_stmt(
        &mut self,
        var: &str,
        var2: Option<&str>,
        iter: &Expr,
        body: &Block,
        span: Span,
    ) -> Option<(HirStmt, bool)> {
        enum Shape {
            Range(HirExpr, HirExpr),
            List(HirExpr, TypeRef),
            Map(HirExpr, TypeRef, TypeRef),
        }
        let shape = if let ExprKind::Binary {
            op: BinOp::Range,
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
            Shape::Range(lo?.e, hi?.e)
        } else {
            let it = self.expr(iter, None)?;
            match (it.e.ty.clone(), var2) {
                (TypeRef::List(elem), None) => Shape::List(it.e, *elem),
                (TypeRef::Map(k, v), Some(_)) => Shape::Map(it.e, key_type(k), *v),
                (TypeRef::List(_), Some(_)) => {
                    self.d.error(
                        "E0204",
                        iter.span,
                        "list iteration binds exactly one variable",
                    );
                    return None;
                }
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
        let kind_builder: (u32, Option<u32>) = match &shape {
            Shape::Range(..) => (self.bind(var, Some(TypeRef::Int), false), None),
            Shape::List(_, elem) => (self.bind(var, Some(elem.clone()), false), None),
            Shape::Map(_, k, v) => {
                let key_slot = self.bind(var, Some(k.clone()), false);
                let val_slot = self.bind(var2.unwrap_or("_"), Some(v.clone()), false);
                (key_slot, Some(val_slot))
            }
        };
        self.loop_depth = self.loop_depth.saturating_add(1);
        let body = self.block_against(body, &TypeRef::Unit);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        self.scopes.pop();
        let (body, _) = body?;
        let (first, second) = kind_builder;
        let kind = match shape {
            Shape::Range(start, end) => HirStmtKind::ForRange {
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
                self.d
                    .error("E0103", root_span, format!("unknown variable `{root}`"));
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
        if found.is_none() {
            let msg = format!(
                "record `{}` has no field `{name}`",
                self.display(&TypeRef::Record(id))
            );
            self.d.error("E0203", span, msg);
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

    #[allow(clippy::too_many_lines)]
    fn expr(&mut self, expr: &Expr, exp: Option<&TypeRef>) -> Option<Ck> {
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
                    self.d.error("E0203", *field_span, msg);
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
            } => self.method_call(receiver, method, *method_span, args, span),
            ExprKind::Try(inner) => self.try_expr(inner, span),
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
            ExprKind::RecordUpdate(_)
            | ExprKind::Lambda { .. }
            | ExprKind::Pipe { .. }
            | ExprKind::IfLet { .. } => {
                self.d
                    .error("E0001", span, "v0.2 expression form not yet implemented");
                None
            }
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
        let kind = match entry.value {
            ConstLit::Unit => HirExprKind::Unit,
            ConstLit::Bool(b) => HirExprKind::Bool(*b),
            ConstLit::Int(n) => HirExprKind::Int(*n),
            ConstLit::Float(f) => HirExprKind::Float(*f),
            ConstLit::String(s) => HirExprKind::String(s.clone()),
        };
        Some(Ck::new(kind, entry.ty.clone(), span, false))
    }

    fn ident(&mut self, name: &str, exp: Option<&TypeRef>, span: Span) -> Option<Ck> {
        if let Some(local) = self.local(name) {
            let ty = local.ty.clone()?;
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
        match self.g.lookup(self.module, None, name, span, self.d) {
            crate::resolve::Lookup::Found(entry) => self.item_value(entry.kind, name, span),
            crate::resolve::Lookup::Reported => None,
            crate::resolve::Lookup::Missing => {
                if self.g.imported_module(self.module, name).is_some() {
                    self.d.error(
                        "E0207",
                        span,
                        format!("module `{name}` cannot be used as a value"),
                    );
                } else {
                    self.d
                        .error("E0103", span, format!("unknown name `{name}`"));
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
            ItemKind::Record(_) | ItemKind::Enum(_) => {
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
            .lookup(self.module, Some(module), name, name_span, self.d)
        {
            Lookup::Found(entry) => {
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

    fn call_item(
        &mut self,
        qualifier: Option<&str>,
        name: &str,
        name_span: Span,
        args: &[Expr],
        span: Span,
    ) -> Option<Ck> {
        let g = self.g;
        let entry = match g.lookup(self.module, qualifier, name, name_span, self.d) {
            Lookup::Found(entry) => entry,
            Lookup::Reported => return None,
            Lookup::Missing => {
                self.d
                    .error("E0103", name_span, format!("unknown function `{name}`"));
                for arg in args {
                    let _ = self.expr(arg, None);
                }
                return None;
            }
        };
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
            ItemKind::Record(id) => {
                let fields = self.record_fields(id)?;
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
        }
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
                if let ItemKind::Enum(id) = entry.kind {
                    Some(id)
                } else {
                    self.d
                        .error("E0103", span, format!("`{enum_name}` is not an enum"));
                    None
                }
            }
            Lookup::Reported => None,
            Lookup::Missing => {
                self.d
                    .error("E0103", span, format!("unknown enum `{enum_name}`"));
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
        if found.is_none() {
            self.d.error(
                "E0203",
                span,
                format!("enum `{enum_name}` has no variant `{variant_name}`"),
            );
        }
        found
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

    #[allow(clippy::too_many_lines)]
    fn record_init(
        &mut self,
        qualifier: Option<&str>,
        name: &str,
        fields: &[(String, Expr, Span)],
        span: Span,
    ) -> Option<Ck> {
        let id = match self.g.lookup(self.module, qualifier, name, span, self.d) {
            Lookup::Found(entry) => {
                if let ItemKind::Record(id) = entry.kind {
                    id
                } else {
                    self.d
                        .error("E0103", span, format!("`{name}` is not a record"));
                    return None;
                }
            }
            Lookup::Reported => return None,
            Lookup::Missing => {
                self.d
                    .error("E0103", span, format!("unknown record `{name}`"));
                return None;
            }
        };
        let decl_fields = self.record_fields(id)?;
        let mut values: Vec<Option<HirExpr>> = alloc::vec![None; decl_fields.len()];
        let mut source_order: Vec<usize> = Vec::with_capacity(fields.len());
        let mut ok = true;
        let mut div = false;
        for (field_name, value, field_span) in fields {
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
            .filter(|(i, _)| !source_order.contains(i))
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
        let mut values: Vec<HirExpr> = values.into_iter().collect::<Option<Vec<_>>>()?;

        // Fields are stored in declaration order but evaluated in source order. Trivial
        // operands (literals and local reads) are order-independent; if the non-trivial
        // operands appear out of declaration order, hoist them into fresh locals in source
        // order so side effects and traps keep their written order.
        let nontrivial: Vec<usize> = source_order
            .iter()
            .copied()
            .filter(|idx| values.get(*idx).is_some_and(|e| !is_trivial(e)))
            .collect();
        let in_order = nontrivial.windows(2).all(|w| match w {
            [a, b] => a < b,
            _ => true,
        });
        let ty = TypeRef::Record(id);
        if in_order {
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
            BinOp::Range => {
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
        let Some((kind, params, ret)) = method_sig(&recv.e.ty, method) else {
            let msg = format!(
                "type `{}` has no method `{method}`",
                self.display(&recv.e.ty)
            );
            if method == "join" && matches!(recv.e.ty, TypeRef::List(_)) {
                self.d
                    .error_hint("E0203", method_span, msg, "`join` requires `List<String>`");
            } else {
                self.d.error("E0203", method_span, msg);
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

    fn try_expr(&mut self, inner: &Expr, span: Span) -> Option<Ck> {
        let checked = self.expr(inner, None)?;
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
                    self.d.error("E0220", span, msg);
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
            let body = match &result_ty {
                Some(want) => self.expr_against(&arm.body, want),
                None => self.expr(&arm.body, None),
            };
            self.scopes.pop();
            match (pattern, body) {
                (Some(pattern), Some(mut body)) => {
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
                        guard: None,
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
            PatternKind::Record { .. } | PatternKind::Or(_) => {
                self.d
                    .error("E0001", span, "v0.2 pattern form not yet implemented");
                None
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
                let slot = self.bind(name, Some(ty.clone()), false);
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
        let rows: Vec<Vec<Pat>> = arms
            .iter()
            .map(|arm| alloc::vec![Pat::from_hir(&arm.pattern)])
            .collect();
        let tys = core::slice::from_ref(ty);
        for (i, arm) in arms.iter().enumerate() {
            let prior = rows.get(..i).unwrap_or(&[]);
            let Some(row) = rows.get(i) else {
                continue;
            };
            if !space.useful(prior, row, tys) {
                self.d.warning(
                    "W0001",
                    arm.pattern.span,
                    "unreachable match arm: earlier arms already cover it",
                );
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
        self.d.error_hint(
            "E0240",
            span,
            msg,
            "add the missing arms or a wildcard `_` arm",
        );
        false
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
        (T::List(_), "len") => Some((MethodKind::ListLen, Vec::new(), T::Int)),
        (T::List(_), "is_empty") => b(B::ListIsEmpty, Vec::new(), T::Bool),
        (T::List(e), "get") => b(B::ListGetOpt, alloc::vec![T::Int], opt((**e).clone())),
        (T::List(_), "slice") => b(B::ListSlice, alloc::vec![T::Int, T::Int], recv.clone()),
        (T::List(_), "concat") => b(B::ListConcat, alloc::vec![recv.clone()], recv.clone()),
        (T::List(e), "contains") => b(B::ListContains, alloc::vec![(**e).clone()], T::Bool),
        (T::List(_), "reverse") => b(B::ListReverse, Vec::new(), recv.clone()),
        (T::List(e), "join") if **e == T::String => {
            b(B::ListJoin, alloc::vec![T::String], T::String)
        }
        (T::Map(..), "len") => Some((MethodKind::MapLen, Vec::new(), T::Int)),
        (T::Map(..), "is_empty") => b(B::MapIsEmpty, Vec::new(), T::Bool),
        (T::Map(k, v), "get") => b(B::MapGetOpt, alloc::vec![key_type(*k)], opt((**v).clone())),
        (T::Map(k, _), "contains_key") => b(B::MapContainsKey, alloc::vec![key_type(*k)], T::Bool),
        (T::Map(k, _), "keys") => b(B::MapKeys, Vec::new(), list(key_type(*k))),
        (T::Map(_, v), "values") => b(B::MapValues, Vec::new(), list((**v).clone())),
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LitKey {
    Int(i64),
    Str(String),
}

impl Pat {
    fn from_hir(pattern: &HirPattern) -> Self {
        match &pattern.kind {
            HirPatternKind::Wildcard
            | HirPatternKind::Binding(_)
            | HirPatternKind::Record { .. }
            | HirPatternKind::Or(_) => Self::Wild,
            HirPatternKind::Bool(b) => Self::Ctor(u16::from(*b), Vec::new()),
            HirPatternKind::Int(n) => Self::Lit(LitKey::Int(*n)),
            HirPatternKind::String(s) => Self::Lit(LitKey::Str(s.clone())),
            HirPatternKind::Variant {
                variant_idx, args, ..
            } => Self::Ctor(
                u16::from(*variant_idx),
                args.iter().map(Self::from_hir).collect(),
            ),
        }
    }
}

struct PatSpace<'g, 'a> {
    g: &'g Globals<'a>,
}

impl PatSpace<'_, '_> {
    /// Payload types of every constructor of a finite type, or `None` for infinite types.
    fn ctors(&self, ty: &TypeRef) -> Option<Vec<Vec<TypeRef>>> {
        match ty {
            TypeRef::Bool => Some(alloc::vec![Vec::new(), Vec::new()]),
            TypeRef::Option(inner) => Some(alloc::vec![Vec::new(), alloc::vec![(**inner).clone()]]),
            TypeRef::Result(ok, err) => Some(alloc::vec![
                alloc::vec![(**ok).clone()],
                alloc::vec![(**err).clone()]
            ]),
            TypeRef::Enum(id) => match self.g.table.get(*id)? {
                TypeDef::Enum { variants, .. } => {
                    Some(variants.iter().map(|v| v.payload.clone()).collect())
                }
                TypeDef::Record { .. } => None,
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
