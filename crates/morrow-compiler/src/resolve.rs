//! Multi-module dependency resolution, item tables, and nominal type graph validation.
//!
//! Resolution runs before any function body is checked:
//!
//! 1. [`build_module_graph`] follows `import` declarations from the root module, reporting
//!    missing modules (`E0100`) and import cycles (`E0101`). Reachable modules are ordered
//!    dependencies-first (DFS post-order), which fixes the canonical order of types,
//!    functions, and externs in the emitted program.
//! 2. [`collect_globals`] registers every top-level item in one per-module namespace,
//!    resolves record fields, enum payloads, function and extern signatures, and constants,
//!    rejects unproductive recursive types and alias cycles (`E0110`), overly deep types
//!    (`E0111`), and invalid map keys (`E0205`). Record field default expressions are kept with
//!    their declaring module in [`Globals::field_defaults`]; the typechecker validates and
//!    lowers them once every type and constant is known (see [`FieldDefaults`]). Contextual
//!    `expect pub fn` and `expect pub const` interface contracts are resolved into
//!    [`Globals::expect_fns`] and [`Globals::expect_consts`]; they emit no code.
//!
//! Imports may be dotted (`import a.b`) and aliased (`import a.b as c`). A module is found
//! by its exact canonical dotted name and bound locally under the alias or its final path
//! segment; canonical names are kept for qualified extern and type names and for cycle
//! detection. Non-generic `type` aliases are expanded transparently during resolution;
//! alias cycles are rejected with `E0110`.
//!
//! A `type Name = Base where pred` alias is a refined type. Its representation is erased to
//! `Base` everywhere (signatures, record fields, bytecode); the refinement itself is kept in
//! [`Globals::refines`] and attached by alias index to signatures ([`SigRefine`]) and record
//! fields ([`Globals::field_refines`]) so the checker and prover can enforce it.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use morrow_core::{
    Applicability, CompileLimits, Diagnostic, ExternSig, FieldDef, Fix, FnSig, MapKeyType,
    Severity, SourceId, Span, TypeDef, TypeGraph, TypeId, TypeRef, TypeTable, USER_TYPE_START,
    VariantDef, closest, unique_closest,
};
use morrow_syntax::{
    CapSpec, ConstLit, ContractClause, ExpectConstDecl, ExpectFnDecl, Expr, ExternFnDecl, FnDecl,
    Ident, ImplDecl, ImplMethod, ImportDecl, Item, Module, Refinement, TypeAliasDecl, TypeExpr,
    TypeExprKind,
};

use crate::hir::HirExpr;

mod nested;
pub(crate) use nested::RefinedShape;
use nested::obligations;

/// Maximum number of type aliases expanded through one another before resolution gives up.
const MAX_ALIAS_CHAIN: usize = 64;

/// Built-in type names that user items may not redeclare.
const RESERVED_TYPE_NAMES: [&str; 9] = [
    "Unit", "Bool", "Int", "Float", "String", "List", "Map", "Option", "Result",
];
/// Prelude constructor names that user items may not redeclare.
const RESERVED_VALUE_NAMES: [&str; 4] = ["Some", "None", "Ok", "Err"];

/// Diagnostic sink that counts errors and respects `CompileLimits::max_diagnostics`.
#[derive(Debug)]
pub struct Diags<'d> {
    pub(crate) sources: Option<&'d crate::sources::Sources<'d>>,
    out: &'d mut Vec<Diagnostic>,
    max: usize,
    errors: usize,
    /// While muted, diagnostics are dropped and not counted (used when re-checking source
    /// that was already checked and reported once, such as inlined refinement predicates).
    muted: bool,
}

impl<'d> Diags<'d> {
    pub fn new(out: &'d mut Vec<Diagnostic>, max: usize) -> Self {
        let errors = out.iter().filter(|d| d.severity == Severity::Error).count();
        Self {
            out,
            max,
            errors,
            muted: false,
            sources: None,
        }
    }

    /// Mute or unmute reporting, returning the previous setting.
    pub const fn set_muted(&mut self, muted: bool) -> bool {
        let prev = self.muted;
        self.muted = muted;
        prev
    }

    fn push(&mut self, diag: Diagnostic) {
        if self.out.len() < self.max {
            self.out.push(diag);
        }
    }

    pub fn error(&mut self, code: &'static str, span: Span, message: impl Into<String>) {
        if self.muted {
            return;
        }
        self.errors = self.errors.saturating_add(1);
        self.push(Diagnostic::error(code, span, message));
    }

    pub fn error_hint(
        &mut self,
        code: &'static str,
        span: Span,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) {
        if self.muted {
            return;
        }
        self.errors = self.errors.saturating_add(1);
        self.push(Diagnostic::error(code, span, message).with_hint(hint));
    }

    pub fn warning(&mut self, code: &'static str, span: Span, message: impl Into<String>) {
        if self.muted {
            return;
        }
        self.push(Diagnostic::warning(code, span, message));
    }

    /// Report a fully built diagnostic (errors are counted).
    pub fn report(&mut self, diag: Diagnostic) {
        if self.muted {
            return;
        }
        if diag.severity == Severity::Error {
            self.errors = self.errors.saturating_add(1);
        }
        self.push(diag);
    }

    /// Whether a diagnostic with `code` at `span` was already stored.
    pub fn has(&self, code: &str, span: Span) -> bool {
        self.out.iter().any(|d| d.code == code && d.span == span)
    }

    /// Number of diagnostics stored so far.
    pub const fn len(&self) -> usize {
        self.out.len()
    }

    /// Whether no diagnostics have been stored.
    pub const fn is_empty(&self) -> bool {
        self.out.is_empty()
    }

    /// Apply `f` to every diagnostic stored at or after index `start`.
    pub fn amend_since(&mut self, start: usize, mut f: impl FnMut(&mut Diagnostic)) {
        if let Some(tail) = self.out.get_mut(start..) {
            for diag in tail {
                f(diag);
            }
        }
    }

    pub const fn error_count(&self) -> usize {
        self.errors
    }

    pub const fn has_errors(&self) -> bool {
        self.errors > 0
    }
}

/// Attach a "did you mean" hint to `diag`, plus a rename fix at `fix_span` when the closest
/// candidate is unique.
pub fn with_suggestion<'c>(
    mut diag: Diagnostic,
    name: &str,
    candidates: impl IntoIterator<Item = &'c str> + Clone,
    fix_span: Option<Span>,
) -> Diagnostic {
    let Some(best) = closest(name, candidates.clone()) else {
        return diag;
    };
    diag = diag.with_hint(format!("did you mean `{best}`?"));
    if let (Some(span), Some(unique)) = (fix_span, unique_closest(name, candidates)) {
        diag = diag.with_fix(Fix::single(
            format!("replace with `{unique}`"),
            Applicability::MaybeIncorrect,
            span,
            unique,
        ));
    }
    diag
}

/// One reachable module in the import graph.
#[derive(Debug)]
pub struct ModuleEntry<'a> {
    pub source: SourceId,
    pub name: &'a str,
    pub ast: &'a Module,
    /// Local import binding (alias or final path segment) -> index into
    /// [`ModuleGraph::modules`] (whole-module imports only).
    pub imports: BTreeMap<&'a str, usize>,
    /// Selective item imports (`import m { A, B }`): `(target_module_idx, decl)`.
    pub selective_imports: Vec<(usize, &'a ImportDecl)>,
}

/// Reachable modules ordered dependencies-first (the root module is last).
#[derive(Debug)]
pub struct ModuleGraph<'a> {
    pub modules: Vec<ModuleEntry<'a>>,
    pub root: usize,
}

/// Resolve the import graph reachable from `root_module`.
///
/// Returns `None` after reporting `E0100` (missing module or root) or `E0101` (cycle).
pub fn build_module_graph<'a>(
    modules: &[(SourceId, &'a str, &'a Module)],
    root_module: &str,
    diags: &mut Diags<'_>,
) -> Option<ModuleGraph<'a>> {
    let candidates: Vec<&str> = modules.iter().map(|(_, n, _)| *n).collect();
    build_module_graph_with(modules, root_module, &candidates, false, diags)
}

/// Resolve the import graph, suggesting `candidates` for missing modules.
///
/// With `lenient`, missing modules and cycles are reported but the graph is still built
/// from everything that resolved (used by editor analysis).
#[allow(clippy::too_many_lines)]
pub fn build_module_graph_with<'a>(
    modules: &[(SourceId, &'a str, &'a Module)],
    root_module: &str,
    candidates: &[&str],
    lenient: bool,
    diags: &mut Diags<'_>,
) -> Option<ModuleGraph<'a>> {
    let find = |name: &str| modules.iter().position(|(_, n, _)| *n == name);
    let Some(root_input) = find(root_module) else {
        diags.error(
            "E0100",
            Span::new(SourceId(0), 0, 0),
            format!("root module `{root_module}` not found"),
        );
        return None;
    };

    let errors_before = diags.error_count();
    // 0 = unvisited, 1 = on the DFS stack, 2 = finished.
    let mut state: Vec<u8> = alloc::vec![0; modules.len()];
    let mut post_order: Vec<usize> = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    if let Some(slot) = state.get_mut(root_input) {
        *slot = 1;
    }
    stack.push((root_input, 0));

    while let Some(top) = stack.last_mut() {
        let (module_idx, pos) = *top;
        let Some((_, _, ast)) = modules.get(module_idx) else {
            stack.pop();
            continue;
        };
        let next_import = ast
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Import(decl) => Some(decl),
                _ => None,
            })
            .nth(pos);
        if let Some(decl) = next_import {
            top.1 = pos.saturating_add(1);
            let module_name = decl.module_name();
            match find(&module_name) {
                None => {
                    let diag = Diagnostic::error(
                        "E0100",
                        decl.span,
                        format!("imported module `{module_name}` not found"),
                    )
                    .with_label("no module with this name in the source set");
                    diags.report(with_suggestion(
                        diag,
                        &module_name,
                        candidates.iter().copied(),
                        Some(decl.path_span()),
                    ));
                }
                Some(target) => match state.get(target).copied() {
                    Some(0) => {
                        if let Some(slot) = state.get_mut(target) {
                            *slot = 1;
                        }
                        stack.push((target, 0));
                    }
                    Some(1) => diags.error(
                        "E0101",
                        decl.span,
                        format!("import cycle detected through module `{module_name}`"),
                    ),
                    _ => {}
                },
            }
        } else {
            stack.pop();
            if let Some(slot) = state.get_mut(module_idx) {
                *slot = 2;
            }
            post_order.push(module_idx);
        }
    }

    if !lenient && diags.error_count() > errors_before {
        return None;
    }

    let mut graph_index: BTreeMap<usize, usize> = BTreeMap::new();
    for (graph_idx, input_idx) in post_order.iter().enumerate() {
        graph_index.insert(*input_idx, graph_idx);
    }
    let mut entries = Vec::with_capacity(post_order.len());
    for input_idx in &post_order {
        let Some((source, name, ast)) = modules.get(*input_idx) else {
            continue;
        };
        let mut imports = BTreeMap::new();
        let mut selective_imports = Vec::new();
        let mut bound: BTreeMap<&str, (String, Span)> = BTreeMap::new();
        for item in &ast.items {
            if let Item::Import(decl) = item {
                let module_name = decl.module_name();
                if decl.is_selective() {
                    if let Some(target) = find(&module_name).and_then(|t| graph_index.get(&t)) {
                        selective_imports.push((*target, decl));
                    }
                    continue;
                }
                let binding = decl.binding_name();
                if let Some((prev_module, prev_span)) = bound.get(binding) {
                    let diag = if *prev_module == module_name {
                        Diagnostic::error(
                            "E0104",
                            decl.span,
                            format!("module `{module_name}` is imported more than once"),
                        )
                        .with_secondary_label(*prev_span, "first imported here")
                    } else {
                        Diagnostic::error(
                            "E0102",
                            decl.binding_span(),
                            format!(
                                "import binding `{binding}` for module `{module_name}` collides with the import of `{prev_module}`"
                            ),
                        )
                        .with_secondary_label(*prev_span, format!("`{binding}` first bound here"))
                        .with_hint(format!(
                            "give one import a distinct name, e.g. `import {module_name} as {}`",
                            alias_hint(&module_name)
                        ))
                    };
                    diags.report(diag);
                    continue;
                }
                bound.insert(binding, (module_name.clone(), decl.span));
                if let Some(target) = find(&module_name).and_then(|t| graph_index.get(&t)) {
                    imports.insert(binding, *target);
                }
            }
        }
        entries.push(ModuleEntry {
            source: *source,
            name,
            ast,
            imports,
            selective_imports,
        });
    }
    let root = graph_index.get(&root_input).copied()?;
    Some(ModuleGraph {
        modules: entries,
        root,
    })
}

/// Suggested alias for a colliding dotted import (`a.b` -> `a_b`).
fn alias_hint(module_name: &str) -> String {
    module_name.replace('.', "_")
}

/// Kind of a top-level item in a module namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Record(TypeId),
    Enum(TypeId),
    Fn(u32),
    GenericFn(u32),
    Extern(u32),
    Const(u32),
    TypeAlias(u32),
}

/// One named top-level item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemEntry {
    pub kind: ItemKind,
    pub is_pub: bool,
    pub span: Span,
}

/// One selectively imported item (`import m { Foo }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectiveEntry {
    pub origin_module: usize,
    pub entry: ItemEntry,
    pub import_span: Span,
}

/// Resolved capability ceiling (`pure fn` or `uses [...]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCaps {
    /// Allowed extern indices into [`Globals::externs`] (empty for `pure`).
    pub allowed: BTreeSet<u32>,
    /// Sorted canonical extern names (`zdeck.env`, `sys.read_text`), empty for `pure`.
    pub canonical_names: Vec<String>,
    /// `true` when declared via `pure fn`.
    pub is_pure: bool,
    /// Span of the `pure` keyword or `uses [...]` clause.
    pub span: Span,
}

/// AST source of a concrete function (either top-level `fn` or `impl` method).
#[derive(Debug, Clone)]
pub enum FnSource<'a> {
    Fn(&'a FnDecl),
    ImplMethod {
        decl: &'a ImplMethod,
        /// Receiver type when the method takes `self`.
        self_ty: Option<TypeRef>,
    },
}

impl<'a> FnSource<'a> {
    pub const fn span(&self) -> Span {
        match self {
            Self::Fn(d) => d.span,
            Self::ImplMethod { decl, .. } => decl.span,
        }
    }

    pub const fn body(&self) -> &'a morrow_syntax::Block {
        match self {
            Self::Fn(d) => &d.body,
            Self::ImplMethod { decl, .. } => &decl.body,
        }
    }

    pub fn params(&self) -> &'a [morrow_syntax::Param] {
        match self {
            Self::Fn(d) => &d.params,
            Self::ImplMethod { decl, .. } => &decl.params,
        }
    }

    pub const fn patch_id(&self) -> Option<TypeId> {
        match self {
            Self::ImplMethod {
                decl,
                self_ty: Some(TypeRef::Record(id)),
                ..
            } if decl.is_patch_apply => Some(*id),
            _ => None,
        }
    }

    pub const fn self_param(&self) -> Option<Span> {
        match self {
            Self::Fn(_) => None,
            Self::ImplMethod { decl, .. } => decl.self_param,
        }
    }

    pub const fn self_ty(&self) -> Option<&TypeRef> {
        match self {
            Self::Fn(_) => None,
            Self::ImplMethod { self_ty, .. } => self_ty.as_ref(),
        }
    }

    /// `requires` / `ensures` clauses written on the function.
    pub fn contracts(&self) -> &'a [ContractClause] {
        match self {
            Self::Fn(d) => &d.contracts,
            Self::ImplMethod { decl, .. } => &decl.contracts,
        }
    }

    /// Source spans of the parameters (the receiver's `self` first for methods).
    pub fn param_spans(&self) -> Vec<Span> {
        let mut out: Vec<Span> = self.self_param().into_iter().collect();
        out.extend(self.params().iter().map(|p| p.span));
        out
    }
}

/// Refinements (alias indices into [`Globals::refines`]) of a signature's parameters and
/// return type. A parameter of an impl method's receiver is never refined.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SigRefine {
    pub params: Vec<Option<u32>>,
    pub ret: Option<u32>,
    pub(crate) nested_shapes: BTreeMap<usize, RefinedShape>,
    pub(crate) returned: RefinedShape,
}

impl SigRefine {
    /// Whether no parameter and not the return type is refined.
    pub fn is_empty(&self) -> bool {
        self.ret.is_none()
            && self.params.iter().all(Option::is_none)
            && self.nested_shapes.is_empty()
            && self.returned.empty()
    }
}

/// A refined type alias: `type Name = Base where pred [else "message"]`.
#[derive(Debug)]
pub struct RefineEntry<'a> {
    pub module: usize,
    /// Display name (`Name` in the root module, `module.Name` elsewhere).
    pub name: String,
    pub decl: &'a TypeAliasDecl,
    pub refinement: &'a Refinement,
    /// The refined alias this one is declared over (`type Small = Percent where ...`), whose
    /// predicate must hold too.
    pub parent: Option<u32>,
}

/// Resolved internal function signature with a reference to its body.
#[derive(Debug)]
pub struct FnEntry<'a> {
    pub module: usize,
    pub name: String,
    pub is_export: bool,
    pub sig: FnSig,
    /// `false` when a parameter or return type failed to resolve (already reported).
    pub sig_ok: bool,
    pub source: FnSource<'a>,
    pub caps: Option<ResolvedCaps>,
    /// Refinements of the parameters (receiver first for methods) and return type.
    pub refine: SigRefine,
}

/// Generic top-level function awaiting compile-time monomorphization.
#[derive(Debug)]
pub struct GenericFnEntry<'a> {
    pub module: usize,
    pub name: String,
    pub type_params: Vec<String>,
    pub decl: &'a FnDecl,
    pub caps: Option<ResolvedCaps>,
    /// Refinements of the parameters and return type.
    pub refine: SigRefine,
}

/// Generic `impl` method awaiting compile-time monomorphization.
#[derive(Debug)]
pub struct GenericMethodEntry<'a> {
    pub module: usize,
    pub type_id: TypeId,
    pub self_ty: Option<TypeRef>,
    pub name: String,
    pub qualified_name: String,
    pub type_params: Vec<String>,
    pub decl: &'a ImplMethod,
    pub caps: Option<ResolvedCaps>,
    /// Refinements of the parameters (receiver first for methods) and return type.
    pub refine: SigRefine,
}

/// Resolved `impl` method or associated function registered on a user `record` or `enum`.
#[derive(Debug, Clone)]
pub struct ImplMethodEntry<'a> {
    pub module: usize,
    pub type_id: TypeId,
    pub is_pub: bool,
    pub has_self: bool,
    pub name: String,
    pub qualified_name: String,
    /// Index into [`Globals::fns`] for concrete methods.
    pub fn_idx: Option<u32>,
    /// Index into [`Globals::generic_methods`] for generic methods.
    pub generic_idx: Option<u32>,
    pub decl: &'a ImplMethod,
}

/// Checked scalar constant.
#[derive(Debug, Clone)]
pub struct ConstEntry<'a> {
    pub value: &'a ConstLit,
    pub ty: TypeRef,
}

/// Resolved `expect pub fn` interface contract (a guest export the interface requires).
#[derive(Debug)]
pub struct ExpectFnEntry<'a> {
    pub module: usize,
    pub sig: FnSig,
    /// `false` when a parameter or return type failed to resolve (already reported).
    pub sig_ok: bool,
    pub decl: &'a ExpectFnDecl,
    pub caps: Option<ResolvedCaps>,
    pub refine: SigRefine,
}

/// Resolved `expect pub const` interface contract.
#[derive(Debug)]
pub struct ExpectConstEntry<'a> {
    pub module: usize,
    /// Resolved type; `None` when it failed to resolve or is not a public-const type.
    pub ty: Option<TypeRef>,
    pub decl: &'a ExpectConstDecl,
}

/// Lowering progress of one record field default.
#[derive(Debug, Clone)]
pub enum DefaultState {
    Unresolved,
    Lowering,
    Done(Option<HirExpr>),
}

/// Record field defaults: the declared expression (with its declaring module) and its
/// lazily lowered, memoized HIR.
///
/// Each default is validated and lowered exactly once, in the scope of the module that
/// declares the record, so diagnostics are reported at the declaration and every
/// construction site reuses the same checked expression.
#[derive(Debug)]
pub struct FieldDefaults<'a> {
    /// `(declaring module, default expression)` per user type and field (indexed like the
    /// user type table; enums and fields without a default hold `None`).
    pub decls: Vec<Vec<Option<(usize, &'a Expr)>>>,
    state: RefCell<Vec<Vec<DefaultState>>>,
    /// Aggregate budget for strict metadata and generated patch defaults.
    pub(crate) expansion: core::cell::Cell<Option<usize>>,
    pub(crate) patch_program: core::cell::Cell<bool>,
}

impl<'a> FieldDefaults<'a> {
    fn new(decls: Vec<Vec<Option<(usize, &'a Expr)>>>) -> Self {
        let state = decls
            .iter()
            .map(|fields| alloc::vec![DefaultState::Unresolved; fields.len()])
            .collect();
        Self {
            decls,
            state: RefCell::new(state),
            expansion: core::cell::Cell::new(None),
            patch_program: core::cell::Cell::new(false),
        }
    }

    /// Declared default of field `field` of user type index `ty` and its declaring module.
    pub fn decl(&self, ty: usize, field: usize) -> Option<(usize, &'a Expr)> {
        self.decls
            .get(ty)
            .and_then(|fields| fields.get(field))
            .copied()
            .flatten()
    }

    /// Current lowering state of a field default.
    pub fn state(&self, ty: usize, field: usize) -> Option<DefaultState> {
        self.state
            .borrow()
            .get(ty)
            .and_then(|fields| fields.get(field))
            .cloned()
    }

    /// Record the lowering state of a field default.
    pub fn set_state(&self, ty: usize, field: usize, value: DefaultState) {
        if let Some(slot) = self
            .state
            .borrow_mut()
            .get_mut(ty)
            .and_then(|fields| fields.get_mut(field))
        {
            *slot = value;
        }
    }
}

/// Resolution progress of one type alias.
#[derive(Debug, Clone)]
enum AliasState {
    Unresolved,
    Resolving,
    Done(Option<TypeRef>),
}

/// Registered type aliases with lazily resolved, memoized targets.
///
/// Every alias is resolved once (reporting its errors at the alias definition); uses of a
/// broken alias then fail silently instead of repeating the diagnostic.
#[derive(Debug)]
pub struct AliasTable<'a> {
    /// `(defining module, declaration)` per alias index.
    pub decls: Vec<(usize, &'a TypeAliasDecl)>,
    checks: RefCell<BTreeMap<u32, RefinedShape>>,
    // Charge repeated references before copying the erased type or its proof tree.
    nested_sizes: RefCell<BTreeMap<u32, usize>>,
    expanded: core::cell::Cell<usize>,
    state: RefCell<Vec<AliasState>>,
    depth: core::cell::Cell<usize>,
    /// Per alias: the longest chain of aliases its expansion passes through, itself
    /// included. Memoized, so the chain limit holds whatever order aliases resolve in.
    levels: RefCell<Vec<usize>>,
    /// Longest alias chain referenced so far by the expansion being resolved.
    seen: core::cell::Cell<usize>,
}

impl<'a> AliasTable<'a> {
    fn new(decls: Vec<(usize, &'a TypeAliasDecl)>) -> Self {
        let state = alloc::vec![AliasState::Unresolved; decls.len()];
        Self {
            decls,
            checks: RefCell::default(),
            nested_sizes: RefCell::default(),
            expanded: core::cell::Cell::new(0),
            levels: RefCell::new(alloc::vec![0; state.len()]),
            state: RefCell::new(state),
            depth: core::cell::Cell::new(0),
            seen: core::cell::Cell::new(0),
        }
    }

    /// Already-resolved target of alias `idx` (`None` if broken or not yet resolved).
    pub fn resolved(&self, idx: u32) -> Option<TypeRef> {
        let i = usize::try_from(idx).ok()?;
        match self.state.borrow().get(i) {
            Some(AliasState::Done(target)) => target.clone(),
            _ => None,
        }
    }

    fn set(&self, idx: usize, value: AliasState) {
        if let Some(slot) = self.state.borrow_mut().get_mut(idx) {
            *slot = value;
        }
    }
}

// Count both arms, including unrefined branches omitted in the sparse checks.
fn expanded_nodes(ty: &TypeRef) -> usize {
    match ty {
        TypeRef::List(t) | TypeRef::Option(t) => expanded_nodes(t).saturating_add(1),
        TypeRef::Map(_, t) => expanded_nodes(t).saturating_add(2),
        TypeRef::Result(a, b) => expanded_nodes(a)
            .saturating_add(expanded_nodes(b))
            .saturating_add(1),
        _ => 1,
    }
}

/// Report alias `i` as expanding through more than [`MAX_ALIAS_CHAIN`] aliases.
fn chain_too_long(
    aliases: &AliasTable<'_>,
    i: usize,
    decl: &TypeAliasDecl,
    diags: &mut Diags<'_>,
) -> Option<TypeRef> {
    diags.error(
        "E0111",
        decl.span,
        format!(
            "type alias `{}` expands through more than {MAX_ALIAS_CHAIN} aliases",
            decl.name
        ),
    );
    aliases.set(i, AliasState::Done(None));
    None
}

/// Resolve (and memoize) the target of type alias `idx`.
fn alias_target(scope: &impl TypeScope, idx: u32, diags: &mut Diags<'_>) -> Option<TypeRef> {
    let aliases = scope.aliases();
    let i = usize::try_from(idx).ok()?;
    let (module, decl) = *aliases.decls.get(i)?;
    if let Some(size) = aliases.nested_sizes.borrow().get(&idx) {
        let total = aliases.expanded.get().saturating_add(*size);
        if total > 262_144 {
            if aliases.checks.borrow_mut().remove(&idx).is_some() {
                diags.error("E0111", decl.span, "nested refinement aliases exceed the compilation budget of 262144 expanded nodes");
                aliases.set(i, AliasState::Done(None));
            }
            return None;
        }
        aliases.expanded.set(total);
    }
    let current = aliases.state.borrow().get(i).cloned()?;
    match current {
        AliasState::Done(target) => {
            let level = aliases.levels.borrow().get(i).copied().unwrap_or(0);
            aliases.seen.set(aliases.seen.get().max(level));
            return target;
        }
        AliasState::Resolving => {
            diags.error_hint(
                "E0110",
                decl.span,
                format!("type alias `{}` expands to itself", decl.name),
                "an alias must expand to a concrete type; introduce a record or enum for a new type",
            );
            aliases.set(i, AliasState::Done(None));
            return None;
        }
        AliasState::Unresolved => {}
    }
    if aliases.depth.get() >= MAX_ALIAS_CHAIN {
        return chain_too_long(aliases, i, decl, diags);
    }
    aliases.set(i, AliasState::Resolving);
    aliases.depth.set(aliases.depth.get().saturating_add(1));
    let outer = aliases.seen.replace(0);
    let target = resolve_type_in(scope, module, &decl.ty, diags);
    let level = aliases.seen.get().saturating_add(1);
    aliases.seen.set(outer.max(level));
    aliases.depth.set(aliases.depth.get().saturating_sub(1));
    if let Some(slot) = aliases.levels.borrow_mut().get_mut(i) {
        *slot = level;
    }
    // Aliases resolved earlier are memoized, so the recursion depth above can stay small
    // for a long chain; the chain length itself must respect the limit, or a consumer
    // that walks at most MAX_ALIAS_CHAIN links (`refine_chain`) would drop predicates.
    if level > MAX_ALIAS_CHAIN && target.is_some() {
        return chain_too_long(aliases, i, decl, diags);
    }
    // A cycle detected below marked this alias `Done(None)` already; keep that verdict.
    let final_target = match aliases.state.borrow().get(i) {
        Some(AliasState::Done(None)) => None,
        _ => target,
    };
    if final_target.is_some() {
        let mut shape = obligations(scope, module, &decl.ty, None);
        if shape.is_container() {
            let size = final_target.as_ref().map_or(0, expanded_nodes);
            if size > 4096 {
                diags.error(
                    "E0111",
                    decl.span,
                    "nested refinement alias exceeds 4096 expanded type nodes",
                );
                aliases.set(i, AliasState::Done(None));
                return None;
            }
            aliases.nested_sizes.borrow_mut().insert(idx, size);
        }
        if decl.refinement.is_some() {
            if shape.is_container() {
                diags.error(
                    "E0413",
                    decl.ty.span,
                    "a refined alias cannot also refine its container elements",
                );
            }
            shape = RefinedShape::Alias(idx);
        }
        if !shape.empty() {
            aliases.checks.borrow_mut().insert(idx, shape);
        }
    }
    aliases.set(i, AliasState::Done(final_target.clone()));
    final_target
}

/// Resolved global item tables shared by the typechecker.
#[derive(Debug)]
pub struct Globals<'a> {
    pub graph: ModuleGraph<'a>,
    /// Type aliases (indexed by [`ItemKind::TypeAlias`]).
    pub aliases: AliasTable<'a>,
    /// Per-module namespaces of each module's own items (indexed like `graph.modules`).
    pub items: Vec<BTreeMap<&'a str, ItemEntry>>,
    /// Per-module selectively imported items (`import m { A, B }`).
    pub selective_items: Vec<BTreeMap<&'a str, SelectiveEntry>>,
    pub table: TypeTable,
    pub fns: Vec<FnEntry<'a>>,
    pub generic_fns: Vec<GenericFnEntry<'a>>,
    pub generic_methods: Vec<GenericMethodEntry<'a>>,
    /// Static `impl` methods indexed by target user `TypeId`.
    pub methods: BTreeMap<TypeId, Vec<ImplMethodEntry<'a>>>,
    pub externs: Vec<ExternSig>,
    /// `(declaring module index, short name)` for each extern in [`Self::externs`].
    pub extern_origins: Vec<(usize, &'a str)>,
    /// `false` for externs whose signature failed to resolve.
    pub extern_ok: Vec<bool>,
    /// Declarations of the externs in [`Self::externs`] (for their contract clauses).
    pub extern_decls: Vec<&'a ExternFnDecl>,
    /// Refinements of each extern's parameters and return type (host policies).
    pub extern_refines: Vec<SigRefine>,
    /// Refined type aliases by alias index (see [`ItemKind::TypeAlias`]).
    pub refines: BTreeMap<u32, RefineEntry<'a>>,
    /// Per record type, the refinement of each field (declaration order).
    pub field_refines: BTreeMap<TypeId, Vec<Option<u32>>>,
    pub(crate) field_shapes: BTreeMap<TypeId, BTreeMap<usize, RefinedShape>>,
    pub(crate) payload_shapes: BTreeMap<TypeId, BTreeMap<(u8, usize), RefinedShape>>,
    pub consts: Vec<Option<ConstEntry<'a>>>,
    /// Declared record field defaults, lowered lazily by the typechecker.
    pub field_defaults: FieldDefaults<'a>,
    /// `expect pub fn` contracts of every reachable module, in module then source order.
    pub expect_fns: Vec<ExpectFnEntry<'a>>,
    /// `expect pub const` contracts of every reachable module, in module then source order.
    pub expect_consts: Vec<ExpectConstEntry<'a>>,
    pub max_type_depth: u32,
    /// Analyzed nominal type graph (SCCs, finite inhabitation, and bounded depths).
    pub type_graph: TypeGraph,
}

/// Outcome of looking up a (possibly module-qualified) item name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup {
    Found(ItemEntry),
    /// Not found; a diagnostic has already been reported.
    Reported,
    /// Not found and nothing was reported (caller decides).
    Missing,
}

/// `Name` in the root module, `module.Name` elsewhere.
fn qualify(graph: &ModuleGraph<'_>, module: usize, name: &str) -> String {
    match graph.modules.get(module) {
        Some(entry) if module != graph.root => format!("{}.{name}", entry.name),
        _ => String::from(name),
    }
}

impl Globals<'_> {
    /// Whether `name` is a module imported by `module`.
    pub fn imported_module(&self, module: usize, name: &str) -> Option<usize> {
        self.graph
            .modules
            .get(module)
            .and_then(|m| m.imports.get(name).copied())
    }

    /// Look up an item visible from `from`, optionally qualified by an imported module name.
    pub fn lookup(
        &self,
        from: usize,
        qualifier: Option<&str>,
        name: &str,
        span: Span,
        diags: &mut Diags<'_>,
    ) -> Lookup {
        self.lookup_impl(from, qualifier, name, span, false, diags)
    }

    /// Like [`Self::lookup`], where `span` covers exactly `name` so rename fixes can target it.
    pub fn lookup_name(
        &self,
        from: usize,
        qualifier: Option<&str>,
        name: &str,
        span: Span,
        diags: &mut Diags<'_>,
    ) -> Lookup {
        self.lookup_impl(from, qualifier, name, span, true, diags)
    }

    /// Import binding names visible in `module`.
    pub fn import_names(&self, module: usize) -> Vec<&str> {
        self.graph
            .modules
            .get(module)
            .map(|m| m.imports.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Names of the items of `module` (public ones only when `public_only`).
    pub fn item_names(&self, module: usize, public_only: bool) -> Vec<&str> {
        self.items
            .get(module)
            .map(|ns| {
                ns.iter()
                    .filter(|(_, e)| !public_only || e.is_pub)
                    .map(|(n, _)| *n)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Resolve the target of a type alias, if it resolved successfully.
    pub fn alias_type(&self, idx: u32) -> Option<TypeRef> {
        self.aliases.resolved(idx)
    }

    /// The refined alias that type expression `ty` (written in `module`) names, following
    /// plain aliases (`type P = Percent`), if any.
    pub fn refine_of(&self, module: usize, ty: &TypeExpr) -> Option<u32> {
        refine_of_with_params(self, module, ty, None)
    }

    /// Like [`Self::refine_of`], ignoring names bound in `type_params`.
    pub fn refine_of_with_params(
        &self,
        module: usize,
        ty: &TypeExpr,
        type_params: Option<&BTreeMap<String, TypeRef>>,
    ) -> Option<u32> {
        refine_of_with_params(self, module, ty, type_params)
    }

    /// Report `E0413` when `ty` (written in `module`) names a refined alias in a position
    /// where its predicate would not be enforced; `place` completes "cannot be ...".
    pub fn reject_refined(
        &self,
        module: usize,
        ty: &TypeExpr,
        type_params: Option<&BTreeMap<String, TypeRef>>,
        place: &str,
        diags: &mut Diags<'_>,
    ) -> bool {
        reject_refined(self, module, ty, type_params, place, diags)
    }

    /// Refinement chain of `idx`: the alias itself, then every refined alias it is declared
    /// over, innermost last.
    pub fn refine_chain(&self, idx: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut cur = Some(idx);
        while let Some(id) = cur {
            if out.contains(&id) || out.len() >= MAX_ALIAS_CHAIN {
                break;
            }
            out.push(id);
            cur = self.refines.get(&id).and_then(|r| r.parent);
        }
        out
    }

    pub(crate) fn nested(
        &self,
        module: usize,
        ty: &TypeExpr,
        params: Option<&BTreeMap<String, TypeRef>>,
    ) -> RefinedShape {
        if self.aliases.checks.borrow().is_empty() {
            return RefinedShape::Empty;
        }
        obligations(self, module, ty, params).container()
    }

    /// Refinements of a signature written in `module`.
    pub fn sig_refine(
        &self,
        module: usize,
        receiver: bool,
        params: &[morrow_syntax::Param],
        ret: Option<&TypeExpr>,
    ) -> SigRefine {
        self.sig_refine_with_params(module, receiver, params, ret, None)
    }

    /// Refinements of a signature written in `module`, ignoring names bound in `type_params`.
    pub(crate) fn sig_refine_with_params(
        &self,
        module: usize,
        receiver: bool,
        params: &[morrow_syntax::Param],
        ret: Option<&TypeExpr>,
        type_params: Option<&BTreeMap<String, TypeRef>>,
    ) -> SigRefine {
        let mut out: Vec<Option<u32>> = Vec::with_capacity(params.len().saturating_add(1));
        if receiver {
            out.push(None);
        }
        out.extend(
            params
                .iter()
                .map(|p| self.refine_of_with_params(module, &p.ty, type_params)),
        );
        let nested_shapes: BTreeMap<usize, RefinedShape> = params
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let shape = self.nested(module, &p.ty, type_params);
                (!shape.empty()).then_some((i.saturating_add(usize::from(receiver)), shape))
            })
            .collect();
        SigRefine {
            params: out,
            ret: ret.and_then(|t| self.refine_of_with_params(module, t, type_params)),
            nested_shapes,
            returned: ret
                .map(|t| self.nested(module, t, type_params))
                .unwrap_or_default(),
        }
    }

    /// Look up the origin module of an unqualified or qualified item name.
    pub fn item_origin(&self, from: usize, qualifier: Option<&str>, name: &str) -> usize {
        qualifier.map_or_else(
            || {
                if self.items.get(from).is_some_and(|ns| ns.contains_key(name)) {
                    from
                } else {
                    self.selective_items
                        .get(from)
                        .and_then(|sel| sel.get(name))
                        .map_or(from, |entry| entry.origin_module)
                }
            },
            |module_name| self.imported_module(from, module_name).unwrap_or(from),
        )
    }

    /// Look up a method or associated function on user type `id` by name.
    pub fn find_method(&self, id: TypeId, name: &str) -> Option<&ImplMethodEntry<'_>> {
        self.methods
            .get(&id)
            .and_then(|list| list.iter().find(|m| m.name == name))
    }

    /// Names of methods on user type `id` visible from `from`.
    pub fn visible_method_names(&self, from: usize, id: TypeId) -> Vec<&str> {
        self.methods
            .get(&id)
            .map(|list| {
                list.iter()
                    .filter(|m| m.module == from || m.is_pub)
                    .map(|m| m.name.as_str())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn lookup_impl(
        &self,
        from: usize,
        qualifier: Option<&str>,
        name: &str,
        span: Span,
        fixable: bool,
        diags: &mut Diags<'_>,
    ) -> Lookup {
        match qualifier {
            None => {
                if let Some(entry) = self.items.get(from).and_then(|ns| ns.get(name)) {
                    return Lookup::Found(*entry);
                }
                if let Some(sel) = self.selective_items.get(from).and_then(|s| s.get(name)) {
                    return Lookup::Found(sel.entry);
                }
                Lookup::Missing
            }
            Some(module_name) => {
                let Some(target) = self.imported_module(from, module_name) else {
                    let imports = self.import_names(from);
                    let diag =
                        Diagnostic::error("E0103", span, format!("unknown module `{module_name}`"))
                            .with_hint(format!(
                                "add `import {module_name}` to use its public items"
                            ));
                    diags.report(with_suggestion(diag, module_name, imports, None));
                    return Lookup::Reported;
                };
                let Some(entry) = self.items.get(target).and_then(|ns| ns.get(name)) else {
                    let names = self.item_names(target, true);
                    let diag = Diagnostic::error(
                        "E0103",
                        span,
                        format!("module `{module_name}` has no item named `{name}`"),
                    )
                    .with_label("not found in this module");
                    diags.report(with_suggestion(diag, name, names, fixable.then_some(span)));
                    return Lookup::Reported;
                };
                if !entry.is_pub {
                    diags.error_hint(
                        "E0102",
                        span,
                        format!("`{module_name}.{name}` is private"),
                        format!("mark `{name}` as `pub` in module `{module_name}`"),
                    );
                    return Lookup::Reported;
                }
                Lookup::Found(*entry)
            }
        }
    }

    /// Resolve a syntactic type expression written in `module` with optional type-parameter
    /// substitutions (used when instantiating generic function signatures and bodies).
    pub fn resolve_type_with_params(
        &self,
        module: usize,
        ty: &TypeExpr,
        type_params: &BTreeMap<String, TypeRef>,
        diags: &mut Diags<'_>,
    ) -> Option<TypeRef> {
        resolve_type_in_env(self, module, ty, Some(type_params), diags)
    }

    /// Resolve a type annotation with optional type-parameter substitutions and depth check.
    pub fn resolve_annotation_with_params(
        &self,
        module: usize,
        ty: &TypeExpr,
        type_params: &BTreeMap<String, TypeRef>,
        diags: &mut Diags<'_>,
    ) -> Option<TypeRef> {
        let resolved = self.resolve_type_with_params(module, ty, type_params, diags)?;
        if self.check_depth(&resolved, ty.span, diags) {
            Some(resolved)
        } else {
            None
        }
    }

    /// Resolve a syntactic type expression written in `module`.
    pub fn resolve_type(
        &self,
        module: usize,
        ty: &TypeExpr,
        diags: &mut Diags<'_>,
    ) -> Option<TypeRef> {
        resolve_type_in(self, module, ty, diags)
    }

    /// Resolve a type annotation and enforce the maximum type nesting depth (`E0111`).
    pub fn resolve_annotation(
        &self,
        module: usize,
        ty: &TypeExpr,
        diags: &mut Diags<'_>,
    ) -> Option<TypeRef> {
        let resolved = self.resolve_type(module, ty, diags)?;
        if self.check_depth(&resolved, ty.span, diags) {
            Some(resolved)
        } else {
            None
        }
    }

    /// Report `E0111` if `ty` nests deeper than the configured limit.
    pub fn check_depth(&self, ty: &TypeRef, span: Span, diags: &mut Diags<'_>) -> bool {
        let depth = self.type_graph.type_ref_depth(ty);
        if depth > self.max_type_depth {
            diags.error(
                "E0111",
                span,
                format!(
                    "type `{}` nests {depth} levels deep (maximum is {})",
                    ty.display_with(&self.table),
                    self.max_type_depth
                ),
            );
            false
        } else {
            true
        }
    }

    pub fn display(&self, ty: &TypeRef) -> String {
        ty.display_with(&self.table)
    }

    /// Whether field `field` of record `id` declares a default value.
    pub fn has_field_default(&self, id: TypeId, field: usize) -> bool {
        type_index(id).is_some_and(|ty| self.field_defaults.decl(ty, field).is_some())
    }
}

/// Minimal item view needed to resolve type expressions (shared by registration and checking).
trait TypeScope {
    /// Look up an unqualified type item visible in `module` (local or selectively imported).
    fn type_item(&self, module: usize, name: &str) -> Option<ItemEntry>;
    /// Look up a qualified type item declared directly in `module` (never selective imports).
    fn declared_type_item(&self, module: usize, name: &str) -> Option<ItemEntry>;
    fn import_target(&self, module: usize, name: &str) -> Option<usize>;
    fn aliases(&self) -> &AliasTable<'_>;
    fn namespace(&self, module: usize) -> Option<&BTreeMap<&str, ItemEntry>>;
    fn selective_namespace(&self, module: usize) -> Option<&BTreeMap<&str, SelectiveEntry>>;
    fn import_bindings(&self, module: usize) -> Vec<&str>;
}

impl TypeScope for Globals<'_> {
    fn type_item(&self, module: usize, name: &str) -> Option<ItemEntry> {
        self.items
            .get(module)
            .and_then(|ns| ns.get(name))
            .copied()
            .or_else(|| {
                self.selective_items
                    .get(module)
                    .and_then(|sel| sel.get(name))
                    .map(|s| s.entry)
            })
    }
    fn declared_type_item(&self, module: usize, name: &str) -> Option<ItemEntry> {
        self.items.get(module).and_then(|ns| ns.get(name)).copied()
    }
    fn import_target(&self, module: usize, name: &str) -> Option<usize> {
        self.imported_module(module, name)
    }
    fn aliases(&self) -> &AliasTable<'_> {
        &self.aliases
    }
    fn namespace(&self, module: usize) -> Option<&BTreeMap<&str, ItemEntry>> {
        self.items.get(module)
    }
    fn selective_namespace(&self, module: usize) -> Option<&BTreeMap<&str, SelectiveEntry>> {
        self.selective_items.get(module)
    }
    fn import_bindings(&self, module: usize) -> Vec<&str> {
        self.import_names(module)
    }
}

struct Registration<'g, 'a> {
    graph: &'g ModuleGraph<'a>,
    items: &'g [BTreeMap<&'a str, ItemEntry>],
    selective_items: &'g [BTreeMap<&'a str, SelectiveEntry>],
    aliases: &'g AliasTable<'a>,
}

impl TypeScope for Registration<'_, '_> {
    fn type_item(&self, module: usize, name: &str) -> Option<ItemEntry> {
        self.items
            .get(module)
            .and_then(|ns| ns.get(name))
            .copied()
            .or_else(|| {
                self.selective_items
                    .get(module)
                    .and_then(|sel| sel.get(name))
                    .map(|s| s.entry)
            })
    }
    fn declared_type_item(&self, module: usize, name: &str) -> Option<ItemEntry> {
        self.items.get(module).and_then(|ns| ns.get(name)).copied()
    }
    fn import_target(&self, module: usize, name: &str) -> Option<usize> {
        self.graph
            .modules
            .get(module)
            .and_then(|m| m.imports.get(name).copied())
    }
    fn aliases(&self) -> &AliasTable<'_> {
        self.aliases
    }
    fn namespace(&self, module: usize) -> Option<&BTreeMap<&str, ItemEntry>> {
        self.items.get(module)
    }
    fn selective_namespace(&self, module: usize) -> Option<&BTreeMap<&str, SelectiveEntry>> {
        self.selective_items.get(module)
    }
    fn import_bindings(&self, module: usize) -> Vec<&str> {
        self.graph
            .modules
            .get(module)
            .map(|m| m.imports.keys().copied().collect())
            .unwrap_or_default()
    }
}

/// The refined alias named by `ty` in `module`, following plain aliases, ignoring `type_params`.
fn refine_of_with_params(
    scope: &impl TypeScope,
    module: usize,
    ty: &TypeExpr,
    type_params: Option<&BTreeMap<String, TypeRef>>,
) -> Option<u32> {
    let mut module = module;
    let mut ty = ty;
    let mut check_params = type_params;
    for _ in 0..MAX_ALIAS_CHAIN {
        let TypeExprKind::Named {
            module: qualifier,
            name,
        } = &ty.kind
        else {
            return None;
        };
        let entry = match qualifier {
            None if check_params.is_some_and(|env| env.contains_key(name)) => return None,
            None => scope.type_item(module, name)?,
            Some(q) => {
                let target = scope.import_target(module, q)?;
                scope.declared_type_item(target, name)?
            }
        };
        let ItemKind::TypeAlias(idx) = entry.kind else {
            return None;
        };
        let (alias_module, decl) = *scope.aliases().decls.get(usize::try_from(idx).ok()?)?;
        if decl.refinement.is_some() {
            return Some(idx);
        }
        module = alias_module;
        ty = &decl.ty;
        // Type aliases are never generic; once inside an alias body, outer type params do not apply.
        check_params = None;
    }
    None
}

fn refine_of(scope: &impl TypeScope, module: usize, ty: &TypeExpr) -> Option<u32> {
    refine_of_with_params(scope, module, ty, None)
}

/// Report `E0413` (once per span) when `ty` names a refined alias in a position where v1.0
/// cannot enforce its predicate, such as a map key, generic signature, constant or lambda
/// or property-test
/// parameter. Names bound as type parameters are never aliases. Returns whether it reported.
fn reject_refined(
    scope: &impl TypeScope,
    module: usize,
    ty: &TypeExpr,
    type_params: Option<&BTreeMap<String, TypeRef>>,
    place: &str,
    diags: &mut Diags<'_>,
) -> bool {
    if !obligations(scope, module, ty, type_params)
        .container()
        .empty()
    {
        diags.error(
            "E0413",
            ty.span,
            format!("nested refinements cannot be {place}"),
        );
        return true;
    }
    let written = match &ty.kind {
        TypeExprKind::Named { module: None, name } => {
            if type_params.is_some_and(|env| env.contains_key(name)) {
                return false;
            }
            name.clone()
        }
        TypeExprKind::Named {
            module: Some(q),
            name,
        } => format!("{q}.{name}"),
        _ => return false,
    };
    let Some(idx) = refine_of(scope, module, ty) else {
        return false;
    };
    if diags.has("E0413", ty.span) {
        return true;
    }
    let declared = usize::try_from(idx)
        .ok()
        .and_then(|i| scope.aliases().decls.get(i))
        .and_then(|(_, decl)| decl.refinement.as_ref())
        .map(|r| r.span);
    let mut diag = Diagnostic::error(
        "E0413",
        ty.span,
        format!("refined type `{written}` cannot be {place} in v1.0"),
    )
    .with_label("its `where` predicate would not be checked here")
    .with_note(
        "refined types are enforced on function and `extern fn` parameters and results, record fields, and `let` bindings",
    )
    .with_hint(format!(
        "use the base type here and check each value with `{written}.of(value)` where it is used, or wrap the value in a record with a `{written}` field"
    ));
    if let Some(span) = declared {
        diag = diag.with_secondary_label(span, format!("refined type `{written}` declared here"));
    }
    diags.report(diag);
    true
}

fn type_candidates(scope: &impl TypeScope, module: usize) -> Vec<&str> {
    let mut out: Vec<&str> = alloc::vec!["Unit", "Bool", "Int", "Float", "String"];
    if let Some(ns) = scope.namespace(module) {
        out.extend(
            ns.iter()
                .filter(|(_, e)| {
                    matches!(
                        e.kind,
                        ItemKind::Record(_) | ItemKind::Enum(_) | ItemKind::TypeAlias(_)
                    )
                })
                .map(|(n, _)| *n),
        );
    }
    if let Some(sel) = scope.selective_namespace(module) {
        out.extend(
            sel.iter()
                .filter(|(_, s)| {
                    matches!(
                        s.entry.kind,
                        ItemKind::Record(_) | ItemKind::Enum(_) | ItemKind::TypeAlias(_)
                    )
                })
                .map(|(n, _)| *n),
        );
    }
    out
}

fn resolve_type_in(
    scope: &impl TypeScope,
    module: usize,
    ty: &TypeExpr,
    diags: &mut Diags<'_>,
) -> Option<TypeRef> {
    resolve_type_in_env(scope, module, ty, None, diags)
}

fn resolve_type_in_env(
    scope: &impl TypeScope,
    module: usize,
    ty: &TypeExpr,
    type_params: Option<&BTreeMap<String, TypeRef>>,
    diags: &mut Diags<'_>,
) -> Option<TypeRef> {
    match &ty.kind {
        TypeExprKind::Named { module: None, name } => {
            if let Some(bound) = type_params.and_then(|env| env.get(name)) {
                return Some(bound.clone());
            }
            match name.as_str() {
                "Unit" => Some(TypeRef::Unit),
                "Bool" => Some(TypeRef::Bool),
                "Int" => Some(TypeRef::Int),
                "Float" => Some(TypeRef::Float),
                "String" => Some(TypeRef::String),
                "List" | "Map" | "Option" | "Result" => {
                    diags.error(
                        "E0103",
                        ty.span,
                        format!("built-in type `{name}` requires type arguments"),
                    );
                    None
                }
                _ => {
                    let entry = scope.type_item(module, name);
                    if entry.is_none() {
                        let diag =
                            Diagnostic::error("E0103", ty.span, format!("unknown type `{name}`"))
                                .with_label("not found in this scope");
                        let candidates = type_candidates(scope, module);
                        diags.report(with_suggestion(diag, name, candidates, Some(ty.span)));
                        return None;
                    }
                    nominal(scope, entry, name, ty.span, diags)
                }
            }
        }
        TypeExprKind::Named {
            module: Some(qualifier),
            name,
        } => {
            let Some(target) = scope.import_target(module, qualifier) else {
                let diag =
                    Diagnostic::error("E0103", ty.span, format!("unknown module `{qualifier}`"))
                        .with_hint(format!("add `import {qualifier}` to use its public types"));
                let imports = scope.import_bindings(module);
                diags.report(with_suggestion(diag, qualifier, imports, None));
                return None;
            };
            let entry = scope.declared_type_item(target, name);
            if let Some(found) = entry
                && !found.is_pub
            {
                diags.error_hint(
                    "E0102",
                    ty.span,
                    format!("type `{qualifier}.{name}` is private"),
                    format!("mark `{name}` as `pub` in module `{qualifier}`"),
                );
                return None;
            }
            nominal(scope, entry, name, ty.span, diags)
        }
        TypeExprKind::List(inner) => {
            let inner = resolve_type_in_env(scope, module, inner, type_params, diags)?;
            Some(TypeRef::List(alloc::boxed::Box::new(inner)))
        }
        TypeExprKind::Map(key, value) => {
            let key_ty = resolve_type_in_env(scope, module, key, type_params, diags);
            let value_ty = resolve_type_in_env(scope, module, value, type_params, diags);
            let key_kind = match key_ty? {
                TypeRef::Int => MapKeyType::Int,
                TypeRef::String => MapKeyType::String,
                _ => {
                    diags.error("E0205", key.span, "map keys must be `Int` or `String`");
                    return None;
                }
            };
            Some(TypeRef::Map(key_kind, alloc::boxed::Box::new(value_ty?)))
        }
        TypeExprKind::Option(inner) => {
            let inner = resolve_type_in_env(scope, module, inner, type_params, diags)?;
            Some(TypeRef::Option(alloc::boxed::Box::new(inner)))
        }
        TypeExprKind::Result(ok, err) => {
            let ok_ty = resolve_type_in_env(scope, module, ok, type_params, diags);
            let err_ty = resolve_type_in_env(scope, module, err, type_params, diags);
            Some(TypeRef::Result(
                alloc::boxed::Box::new(ok_ty?),
                alloc::boxed::Box::new(err_ty?),
            ))
        }
    }
}

fn nominal(
    scope: &impl TypeScope,
    entry: Option<ItemEntry>,
    name: &str,
    span: Span,
    diags: &mut Diags<'_>,
) -> Option<TypeRef> {
    match entry.map(|e| e.kind) {
        Some(ItemKind::Record(id)) => Some(TypeRef::Record(id)),
        Some(ItemKind::Enum(id)) => Some(TypeRef::Enum(id)),
        Some(ItemKind::TypeAlias(idx)) => alias_target(scope, idx, diags),
        Some(_) => {
            diags.error("E0103", span, format!("`{name}` is not a type"));
            None
        }
        None => {
            diags.error("E0103", span, format!("unknown type `{name}`"));
            None
        }
    }
}

/// Index of user type `id` in the user type table.
pub fn type_index(id: TypeId) -> Option<usize> {
    id.0.checked_sub(USER_TYPE_START).map(usize::from)
}

struct PendingType<'a> {
    module: usize,
    name: String,
    item: &'a Item,
    span: Span,
}

/// Register and resolve all items of the reachable modules.
#[allow(clippy::too_many_lines)]
pub fn collect_globals<'a>(
    graph: ModuleGraph<'a>,
    limits: &CompileLimits,
    diags: &mut Diags<'_>,
) -> Globals<'a> {
    let mut items: Vec<BTreeMap<&'a str, ItemEntry>> = Vec::new();
    let mut pending_types: Vec<PendingType<'a>> = Vec::new();
    let mut fn_decls: Vec<(usize, &'a FnDecl)> = Vec::new();
    let mut generic_fn_decls: Vec<(usize, &'a FnDecl)> = Vec::new();
    let mut impl_decls: Vec<(usize, &'a ImplDecl)> = Vec::new();
    let mut extern_decls: Vec<(usize, &'a morrow_syntax::ExternFnDecl)> = Vec::new();
    let mut const_decls: Vec<(usize, &'a morrow_syntax::ConstDecl)> = Vec::new();
    let mut alias_decls: Vec<(usize, &'a TypeAliasDecl)> = Vec::new();
    let mut expect_fn_decls: Vec<(usize, &'a ExpectFnDecl)> = Vec::new();
    let mut expect_const_decls: Vec<(usize, &'a ExpectConstDecl)> = Vec::new();

    // Pass 1: register names in one namespace per module.
    for (module_idx, module) in graph.modules.iter().enumerate() {
        let mut ns: BTreeMap<&'a str, ItemEntry> = BTreeMap::new();
        let mut expect_fn_names: BTreeMap<&'a str, Span> = BTreeMap::new();
        let mut expect_const_names: BTreeMap<&'a str, Span> = BTreeMap::new();
        for item in &module.ast.items {
            let (name, is_pub, span, kind) = match item {
                Item::Import(_) | Item::Test(_) => continue,
                Item::Impl(decl) => {
                    impl_decls.push((module_idx, decl));
                    continue;
                }
                Item::ExpectFn(decl) => {
                    if register_expect(
                        &mut expect_fn_names,
                        &decl.name,
                        decl.span,
                        "fn",
                        module.name,
                        diags,
                    ) {
                        expect_fn_decls.push((module_idx, decl));
                    }
                    continue;
                }
                Item::ExpectConst(decl) => {
                    if register_expect(
                        &mut expect_const_names,
                        &decl.name,
                        decl.span,
                        "const",
                        module.name,
                        diags,
                    ) {
                        expect_const_decls.push((module_idx, decl));
                    }
                    continue;
                }
                Item::Record(decl) => {
                    let id = next_type_id(pending_types.len());
                    (
                        decl.name.as_str(),
                        decl.is_pub,
                        decl.span,
                        id.map(ItemKind::Record),
                    )
                }
                Item::Enum(decl) => {
                    let id = next_type_id(pending_types.len());
                    (
                        decl.name.as_str(),
                        decl.is_pub,
                        decl.span,
                        id.map(ItemKind::Enum),
                    )
                }
                Item::Fn(decl) if decl.type_params.is_empty() => {
                    let idx = u32::try_from(fn_decls.len()).ok();
                    (
                        decl.name.as_str(),
                        decl.is_pub,
                        decl.span,
                        idx.map(ItemKind::Fn),
                    )
                }
                Item::Fn(decl) => {
                    if module_idx == graph.root && decl.is_pub {
                        diags.error_hint(
                            "E0350",
                            decl.span,
                            format!(
                                "exported `pub fn {}` cannot be generic; host-callable exports must have concrete types",
                                decl.name
                            ),
                            "remove `pub` or expose a concrete `pub fn` wrapper",
                        );
                    }
                    validate_type_params(&decl.type_params, &decl.name, diags);
                    let idx = u32::try_from(generic_fn_decls.len()).ok();
                    (
                        decl.name.as_str(),
                        decl.is_pub,
                        decl.span,
                        idx.map(ItemKind::GenericFn),
                    )
                }
                Item::ExternFn(decl) => {
                    let idx = u32::try_from(extern_decls.len()).ok();
                    (
                        decl.name.as_str(),
                        decl.is_pub,
                        decl.span,
                        idx.map(ItemKind::Extern),
                    )
                }
                Item::Const(decl) => {
                    let idx = u32::try_from(const_decls.len()).ok();
                    (
                        decl.name.as_str(),
                        decl.is_pub,
                        decl.span,
                        idx.map(ItemKind::Const),
                    )
                }
                Item::TypeAlias(decl) => {
                    let idx = u32::try_from(alias_decls.len()).ok();
                    (
                        decl.name.as_str(),
                        decl.is_pub,
                        decl.span,
                        idx.map(ItemKind::TypeAlias),
                    )
                }
            };
            let is_type = matches!(item, Item::Record(_) | Item::Enum(_) | Item::TypeAlias(_));
            if (is_type && RESERVED_TYPE_NAMES.contains(&name))
                || RESERVED_VALUE_NAMES.contains(&name)
            {
                diags.error(
                    "E0104",
                    span,
                    format!("`{name}` is a reserved built-in name"),
                );
                continue;
            }
            if ns.contains_key(name) || module.imports.contains_key(name) {
                let mut diag = Diagnostic::error(
                    "E0104",
                    span,
                    format!(
                        "`{name}` is defined more than once in module `{}`",
                        module.name
                    ),
                )
                .with_label(format!("`{name}` redefined here"));
                if let Some(prev) = ns.get(name) {
                    diag = diag.with_secondary_label(prev.span, "previous definition here");
                } else if let Some(prev) = import_span(module.ast, name) {
                    diag = diag.with_secondary_label(prev, "imported here");
                }
                diags.report(diag);
                continue;
            }
            let Some(kind) = kind else {
                diags.error("E0104", span, "too many items");
                continue;
            };
            ns.insert(name, ItemEntry { kind, is_pub, span });
            match item {
                Item::Record(_) | Item::Enum(_) => pending_types.push(PendingType {
                    module: module_idx,
                    name: qualify(&graph, module_idx, name),
                    item,
                    span,
                }),
                Item::Fn(decl) if decl.type_params.is_empty() => fn_decls.push((module_idx, decl)),
                Item::Fn(decl) => generic_fn_decls.push((module_idx, decl)),
                Item::ExternFn(decl) => extern_decls.push((module_idx, decl)),
                Item::Const(decl) => const_decls.push((module_idx, decl)),
                Item::TypeAlias(decl) => alias_decls.push((module_idx, decl)),
                Item::Import(_)
                | Item::Test(_)
                | Item::ExpectFn(_)
                | Item::ExpectConst(_)
                | Item::Impl(_) => {}
            }
        }
        items.push(ns);
    }

    // Pass 1a: resolve selective non-extern imports (`import m { A, B }`).
    let selective_items = resolve_selective_imports(&graph, &items, diags);

    // Pass 1b: resolve every type alias once, reporting errors at its definition.
    let aliases = AliasTable::new(alias_decls);
    {
        let scope = Registration {
            graph: &graph,
            items: &items,
            selective_items: &selective_items,
            aliases: &aliases,
        };
        for idx in 0..aliases.decls.len() {
            if let Ok(idx) = u32::try_from(idx) {
                let _ = alias_target(&scope, idx, diags);
            }
        }
    }

    let mut field_shapes: BTreeMap<TypeId, BTreeMap<usize, RefinedShape>> = BTreeMap::new();
    let mut payload_shapes: BTreeMap<TypeId, BTreeMap<(u8, usize), RefinedShape>> = BTreeMap::new();
    // Pass 1c: refined aliases and the refinements of record fields.
    let mut refines: BTreeMap<u32, RefineEntry<'a>> = BTreeMap::new();
    let mut field_refines: BTreeMap<TypeId, Vec<Option<u32>>> = BTreeMap::new();
    {
        let scope = Registration {
            graph: &graph,
            items: &items,
            selective_items: &selective_items,
            aliases: &aliases,
        };
        for (idx, (module_idx, decl)) in aliases.decls.iter().enumerate() {
            let (Some(refinement), Ok(idx)) = (&decl.refinement, u32::try_from(idx)) else {
                continue;
            };
            refines.insert(
                idx,
                RefineEntry {
                    module: *module_idx,
                    name: qualify(&graph, *module_idx, &decl.name),
                    decl,
                    refinement,
                    parent: refine_of(&scope, *module_idx, &decl.ty),
                },
            );
        }
        for (i, pending) in pending_types.iter().enumerate() {
            let Some(id) = next_type_id(i) else { continue };
            if let Item::Enum(decl) = pending.item {
                for (v, variant) in decl.variants.iter().enumerate() {
                    let Ok(v) = u8::try_from(v) else { continue };
                    for (n, ty) in variant.payload.iter().enumerate() {
                        let shape = obligations(&scope, pending.module, ty, None);
                        if !shape.empty() {
                            payload_shapes.entry(id).or_default().insert((v, n), shape);
                        }
                    }
                }
            }
            let Item::Record(decl) = pending.item else {
                continue;
            };
            for (n, f) in decl.fields.iter().enumerate() {
                let shape = obligations(&scope, pending.module, &f.ty, None).container();
                if !shape.empty() {
                    field_shapes.entry(id).or_default().insert(n, shape);
                }
            }
            let per_field: Vec<Option<u32>> = decl
                .fields
                .iter()
                .map(|f| refine_of(&scope, pending.module, &f.ty))
                .collect();
            if per_field.iter().any(Option::is_some) {
                field_refines.insert(id, per_field);
            }
        }
    }

    // Pass 2: resolve record fields and enum variants.
    let mut defs: Vec<TypeDef> = Vec::with_capacity(pending_types.len());
    let mut field_defaults: Vec<Vec<Option<(usize, &'a Expr)>>> =
        Vec::with_capacity(pending_types.len());
    {
        let scope = Registration {
            graph: &graph,
            items: &items,
            selective_items: &selective_items,
            aliases: &aliases,
        };
        for pending in &pending_types {
            let (def, defaults) = resolve_type_def(&scope, pending, diags);
            defs.push(def);
            field_defaults.push(defaults);
        }
    }

    // Pass 3: analyze nominal type graph, reject unproductive cycles, and check depths.
    let type_graph = TypeGraph::analyze(&defs);
    for (idx, pending) in pending_types.iter().enumerate() {
        if type_graph.is_unproductive_index(idx) {
            report_unproductive_cycle(&type_graph, &pending_types, idx, pending, diags);
        } else if let Some(depth) = type_graph.decl_depth(idx)
            && depth > limits.max_type_depth
        {
            diags.error(
                "E0111",
                pending.span,
                format!(
                    "type `{}` nests {depth} levels deep (maximum is {})",
                    pending.name, limits.max_type_depth
                ),
            );
        }
    }

    let mut table = TypeTable::new();
    for def in defs {
        if table.push(def).is_none() {
            diags.error("E0104", Span::default(), "too many user types");
            break;
        }
    }

    let mut globals = Globals {
        graph,
        aliases,
        items,
        selective_items,
        table,
        fns: Vec::new(),
        generic_fns: Vec::new(),
        generic_methods: Vec::new(),
        methods: BTreeMap::new(),
        externs: Vec::new(),
        extern_origins: Vec::new(),
        extern_ok: Vec::new(),
        extern_decls: Vec::new(),
        extern_refines: Vec::new(),
        refines,
        field_refines,
        field_shapes,
        payload_shapes,
        consts: Vec::new(),
        field_defaults: FieldDefaults::new(field_defaults),
        expect_fns: Vec::new(),
        expect_consts: Vec::new(),
        max_type_depth: limits.max_type_depth,
        type_graph,
    };

    // Pass 4a: externs first so capability clauses (`uses [...]`) can resolve canonical names.
    for (module_idx, decl) in extern_decls {
        let (sig, sig_ok) = resolve_sig(
            &globals,
            module_idx,
            &decl.params,
            decl.ret_ty.as_ref(),
            diags,
        );
        globals.externs.push(ExternSig {
            qualified_name: qualify(&globals.graph, module_idx, &decl.name),
            sig,
        });
        globals
            .extern_origins
            .push((module_idx, decl.name.as_str()));
        globals.extern_ok.push(sig_ok);
        let refine = globals.sig_refine(module_idx, false, &decl.params, decl.ret_ty.as_ref());
        globals.extern_refines.push(refine);
        globals.extern_decls.push(decl);
    }

    // Pass 4b: top-level concrete functions, generic functions, `impl` methods, and constants.
    for (module_idx, decl) in fn_decls {
        let (sig, sig_ok) = resolve_sig(
            &globals,
            module_idx,
            &decl.params,
            decl.ret_ty.as_ref(),
            diags,
        );
        let caps = resolve_caps(&globals, decl.caps.as_ref(), diags);
        let is_export = module_idx == globals.graph.root && decl.is_pub;
        let refine = globals.sig_refine(module_idx, false, &decl.params, decl.ret_ty.as_ref());
        globals.fns.push(FnEntry {
            module: module_idx,
            name: qualify(&globals.graph, module_idx, &decl.name),
            is_export,
            sig,
            sig_ok,
            source: FnSource::Fn(decl),
            caps,
            refine,
        });
    }
    for (module_idx, decl) in generic_fn_decls {
        let type_params: Vec<String> = decl.type_params.iter().map(|t| t.name.clone()).collect();
        let refine = validate_generic_sig(
            &globals,
            module_idx,
            false,
            &type_params,
            &decl.params,
            decl.ret_ty.as_ref(),
            diags,
        );
        let caps = resolve_caps(&globals, decl.caps.as_ref(), diags);
        globals.generic_fns.push(GenericFnEntry {
            module: module_idx,
            name: qualify(&globals.graph, module_idx, &decl.name),
            type_params,
            decl,
            caps,
            refine,
        });
    }
    resolve_impls(&mut globals, &impl_decls, &pending_types, diags);
    for (module_idx, decl) in const_decls {
        let entry = resolve_const(&globals, module_idx, decl, diags);
        globals.consts.push(entry);
    }

    // Pass 5: interface contracts (no code is emitted for them).
    for (module_idx, decl) in expect_fn_decls {
        let (sig, sig_ok) = resolve_sig(
            &globals,
            module_idx,
            &decl.params,
            decl.ret_ty.as_ref(),
            diags,
        );
        let caps = resolve_caps(&globals, decl.caps.as_ref(), diags);
        let refine = globals.sig_refine(module_idx, false, &decl.params, decl.ret_ty.as_ref());
        if !refine.nested_shapes.is_empty() || !refine.returned.empty() {
            diags.error(
                "E0413",
                decl.span,
                "nested refinements are not supported in expect signatures",
            );
        }
        globals.expect_fns.push(ExpectFnEntry {
            module: module_idx,
            sig,
            sig_ok,
            decl,
            caps,
            refine,
        });
    }
    for (module_idx, decl) in expect_const_decls {
        let ty = resolve_expect_const(&globals, module_idx, decl, diags);
        globals.expect_consts.push(ExpectConstEntry {
            module: module_idx,
            ty,
            decl,
        });
    }
    globals
}

/// Resolve selective non-extern imports (`import m { A, B }`) for every module.
#[allow(clippy::too_many_lines)]
fn resolve_selective_imports<'a>(
    graph: &ModuleGraph<'a>,
    items: &[BTreeMap<&'a str, ItemEntry>],
    diags: &mut Diags<'_>,
) -> Vec<BTreeMap<&'a str, SelectiveEntry>> {
    let mut out = Vec::with_capacity(graph.modules.len());
    for (module_idx, module) in graph.modules.iter().enumerate() {
        let mut sel: BTreeMap<&'a str, SelectiveEntry> = BTreeMap::new();
        let local_ns = items.get(module_idx);
        for &(target_idx, decl) in &module.selective_imports {
            let target_name = graph.modules.get(target_idx).map_or("", |m| m.name);
            let target_ns = items.get(target_idx);
            for ident in &decl.items {
                let name = ident.name.as_str();
                let Some(entry) = target_ns.and_then(|ns| ns.get(name)).copied() else {
                    let candidates: Vec<&str> = target_ns
                        .map(|ns| {
                            ns.iter()
                                .filter(|(_, e)| e.is_pub && !matches!(e.kind, ItemKind::Extern(_)))
                                .map(|(n, _)| *n)
                                .collect()
                        })
                        .unwrap_or_default();
                    let diag = Diagnostic::error(
                        "E0103",
                        ident.span,
                        format!("module `{target_name}` has no item named `{name}`"),
                    )
                    .with_label("not found in this module");
                    diags.report(with_suggestion(diag, name, candidates, Some(ident.span)));
                    continue;
                };
                if !entry.is_pub {
                    diags.error_hint(
                        "E0102",
                        ident.span,
                        format!("`{target_name}.{name}` is private"),
                        format!("mark `{name}` as `pub` in module `{target_name}`"),
                    );
                    continue;
                }
                if matches!(entry.kind, ItemKind::Extern(_)) {
                    diags.report(
                        Diagnostic::error(
                            "E0106",
                            ident.span,
                            format!(
                                "cannot selectively import `extern fn` `{target_name}.{name}`"
                            ),
                        )
                        .with_label("host calls must remain module-qualified at call sites")
                        .with_hint(format!(
                            "use `import {target_name}` and call `{target_name}.{name}(...)` instead"
                        )),
                    );
                    continue;
                }
                if let Some(local_def) = local_ns.and_then(|ns| ns.get(name)) {
                    diags.report(
                        Diagnostic::error(
                            "E0104",
                            ident.span,
                            format!(
                                "imported item `{name}` collides with local definition in module `{}`",
                                module.name
                            ),
                        )
                        .with_label(format!("`{name}` imported here"))
                        .with_secondary_label(local_def.span, "defined locally here"),
                    );
                    continue;
                }
                if module.imports.contains_key(name) {
                    let mut diag = Diagnostic::error(
                        "E0104",
                        ident.span,
                        format!(
                            "imported item `{name}` collides with module import `{name}` in module `{}`",
                            module.name
                        ),
                    )
                    .with_label(format!("`{name}` imported here"));
                    if let Some(prev) = import_span(module.ast, name) {
                        diag = diag.with_secondary_label(prev, "module imported here");
                    }
                    diags.report(diag);
                    continue;
                }
                if let Some(prev) = sel.get(name) {
                    diags.report(
                        Diagnostic::error(
                            "E0104",
                            ident.span,
                            format!(
                                "`{name}` is imported more than once in module `{}`",
                                module.name
                            ),
                        )
                        .with_label(format!("`{name}` imported again here"))
                        .with_secondary_label(prev.import_span, "first imported here"),
                    );
                    continue;
                }
                sel.insert(
                    name,
                    SelectiveEntry {
                        origin_module: target_idx,
                        entry,
                        import_span: ident.span,
                    },
                );
            }
        }
        out.push(sel);
    }
    out
}

/// Validate generic type parameter names (unique and not reserved type names).
fn validate_type_params(type_params: &[Ident], fn_name: &str, diags: &mut Diags<'_>) {
    let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
    for tp in type_params {
        if RESERVED_TYPE_NAMES.contains(&tp.name.as_str())
            || RESERVED_VALUE_NAMES.contains(&tp.name.as_str())
        {
            diags.error(
                "E0350",
                tp.span,
                format!(
                    "type parameter `{}` on `{fn_name}` cannot shadow built-in name `{}`",
                    tp.name, tp.name
                ),
            );
            continue;
        }
        if let Some(prev) = seen.get(tp.name.as_str()) {
            diags.report(
                Diagnostic::error(
                    "E0350",
                    tp.span,
                    format!("duplicate type parameter `{}` on `{fn_name}`", tp.name),
                )
                .with_secondary_label(*prev, "first declared here"),
            );
            continue;
        }
        seen.insert(tp.name.as_str(), tp.span);
    }
}

/// Validate non-type-parameter type references in a generic signature so typos are caught even
/// when a generic function is never called, and collect its signature refinements.
fn validate_generic_sig(
    globals: &Globals<'_>,
    module: usize,
    receiver: bool,
    type_params: &[String],
    params: &[morrow_syntax::Param],
    ret: Option<&TypeExpr>,
    diags: &mut Diags<'_>,
) -> SigRefine {
    let dummy: BTreeMap<String, TypeRef> = type_params
        .iter()
        .map(|name| (name.clone(), TypeRef::Int))
        .collect();
    for param in params {
        let _ = globals.resolve_annotation_with_params(module, &param.ty, &dummy, diags);
    }
    if let Some(ret_ty) = ret {
        let _ = globals.resolve_annotation_with_params(module, ret_ty, &dummy, diags);
    }
    globals.sig_refine_with_params(module, receiver, params, ret, Some(&dummy))
}

/// Resolve a `pure` or `uses [...]` capability ceiling against `globals.externs`.
fn resolve_caps(
    globals: &Globals<'_>,
    spec: Option<&CapSpec>,
    diags: &mut Diags<'_>,
) -> Option<ResolvedCaps> {
    let spec = spec?;
    match spec {
        CapSpec::Pure(span) => Some(ResolvedCaps {
            allowed: BTreeSet::new(),
            canonical_names: Vec::new(),
            is_pure: true,
            span: *span,
        }),
        CapSpec::Uses { caps, span } => {
            let mut allowed = BTreeSet::new();
            let mut canonical = BTreeSet::new();
            for cap in caps {
                let name = cap.canonical_name();
                if let Some((idx, canon)) = find_extern_by_canonical(globals, &name) {
                    allowed.insert(idx);
                    canonical.insert(canon);
                } else {
                    let candidates: Vec<&str> = globals
                        .externs
                        .iter()
                        .map(|e| e.qualified_name.as_str())
                        .collect();
                    let diag = Diagnostic::error(
                        "E0341",
                        cap.span,
                        format!("unknown extern `{name}` in `uses [...]`"),
                    )
                    .with_label("no extern with this canonical name is in scope");
                    diags.report(with_suggestion(diag, &name, candidates, Some(cap.span)));
                }
            }
            Some(ResolvedCaps {
                allowed,
                canonical_names: canonical.into_iter().collect(),
                is_pure: false,
                span: *span,
            })
        }
    }
}

/// Match a capability name (`zdeck.env`, `sys.read_text`, or root-local `foo`) against
/// `globals.externs`. Also accepts `<root_mod>.<short>` when an interface module is checked
/// directly as the root module.
fn find_extern_by_canonical(globals: &Globals<'_>, name: &str) -> Option<(u32, String)> {
    for (i, ext) in globals.externs.iter().enumerate() {
        let idx = u32::try_from(i).ok()?;
        if ext.qualified_name == name {
            return Some((idx, ext.qualified_name.clone()));
        }
        if let Some(&(decl_mod, short)) = globals.extern_origins.get(i)
            && decl_mod == globals.graph.root
            && let Some(mod_entry) = globals.graph.modules.get(decl_mod)
        {
            let full = format!("{}.{short}", mod_entry.name);
            if full == name {
                return Some((idx, full));
            }
        }
    }
    None
}

/// Resolve all same-module `impl TypeName { ... }` blocks, rejecting foreign/non-nominal
/// targets and member collisions.
#[allow(clippy::too_many_lines)]
fn resolve_impls<'a>(
    globals: &mut Globals<'a>,
    impl_decls: &[(usize, &'a ImplDecl)],
    pending_types: &[PendingType<'a>],
    diags: &mut Diags<'_>,
) {
    for &(module_idx, decl) in impl_decls {
        let target_name = decl.target.name.as_str();
        let entry = globals
            .items
            .get(module_idx)
            .and_then(|ns| ns.get(target_name))
            .copied();
        let Some(entry) = entry else {
            let is_imported = globals
                .selective_items
                .get(module_idx)
                .is_some_and(|sel| sel.contains_key(target_name));
            if is_imported {
                diags.error_hint(
                    "E0102",
                    decl.target.span,
                    format!("cannot define `impl` for imported type `{target_name}`"),
                    "`impl` blocks are only allowed in the same module that declares the type",
                );
            } else {
                diags.error(
                    "E0103",
                    decl.target.span,
                    format!("unknown type `{target_name}` in `impl` block"),
                );
            }
            continue;
        };
        let (type_id, target_ty) = match entry.kind {
            ItemKind::Record(id) => (id, TypeRef::Record(id)),
            ItemKind::Enum(id) => (id, TypeRef::Enum(id)),
            _ => {
                diags.error(
                    "E0103",
                    decl.target.span,
                    format!("`{target_name}` is not a `record` or `enum`; `impl` only supports user records and enums"),
                );
                continue;
            }
        };
        let type_qual = qualify(&globals.graph, module_idx, target_name);
        // Collect existing record field / enum variant spans for collision checks.
        let member_spans: BTreeMap<&str, (&str, Span)> = type_index(type_id)
            .and_then(|i| pending_types.get(i))
            .map(|p| match p.item {
                Item::Record(r) => r
                    .fields
                    .iter()
                    .map(|f| (f.name.as_str(), ("field", f.span)))
                    .collect(),
                Item::Enum(e) => e
                    .variants
                    .iter()
                    .map(|v| (v.name.as_str(), ("variant", v.span)))
                    .collect(),
                _ => BTreeMap::new(),
            })
            .unwrap_or_default();

        for method in &decl.methods {
            if method.self_param.is_some() && matches!(method.name.as_str(), "to_json" | "digest") {
                diags.report(
                    Diagnostic::error(
                        "E0104",
                        method.name_span,
                        format!(
                            "method `{}` on `{target_name}` cannot shadow built-in method `{}`",
                            method.name, method.name
                        ),
                    )
                    .with_label("conflicts with universal built-in method")
                    .with_hint("choose a different method name; `to_json` and `digest` are built in on every value"),
                );
                continue;
            }
            if let Some(&(member_kind, member_span)) = member_spans.get(method.name.as_str()) {
                diags.report(
                    Diagnostic::error(
                        "E0104",
                        method.name_span,
                        format!(
                            "method `{}` on `{target_name}` collides with {member_kind} `{}`",
                            method.name, method.name
                        ),
                    )
                    .with_label(format!("method `{}` defined here", method.name))
                    .with_secondary_label(member_span, format!("{member_kind} defined here")),
                );
                continue;
            }
            if let Some(prev) = globals
                .methods
                .get(&type_id)
                .and_then(|list| list.iter().find(|m| m.name == method.name))
            {
                diags.report(
                    Diagnostic::error(
                        "E0104",
                        method.name_span,
                        format!(
                            "method `{}` is defined more than once on `{target_name}`",
                            method.name
                        ),
                    )
                    .with_label("redefined here")
                    .with_secondary_label(prev.decl.name_span, "previous definition here"),
                );
                continue;
            }
            let qualified_name = format!("{type_qual}.{}", method.name);
            let self_ty = method.self_param.map(|_| target_ty.clone());
            let caps = resolve_caps(globals, method.caps.as_ref(), diags);
            if method.type_params.is_empty() {
                let (mut sig, sig_ok) = resolve_sig(
                    globals,
                    module_idx,
                    &method.params,
                    method.ret_ty.as_ref(),
                    diags,
                );
                if let Some(ref sty) = self_ty {
                    sig.params.insert(0, sty.clone());
                }
                let Some(fn_idx) = u32::try_from(globals.fns.len()).ok() else {
                    diags.error("E0104", method.span, "too many functions");
                    continue;
                };
                let refine = globals.sig_refine(
                    module_idx,
                    self_ty.is_some(),
                    &method.params,
                    method.ret_ty.as_ref(),
                );
                globals.fns.push(FnEntry {
                    module: module_idx,
                    name: qualified_name.clone(),
                    is_export: false,
                    sig,
                    sig_ok,
                    source: FnSource::ImplMethod {
                        decl: method,
                        self_ty,
                    },
                    caps,
                    refine,
                });
                globals
                    .methods
                    .entry(type_id)
                    .or_default()
                    .push(ImplMethodEntry {
                        module: module_idx,
                        type_id,
                        is_pub: method.is_pub,
                        has_self: method.self_param.is_some(),
                        name: method.name.clone(),
                        qualified_name,
                        fn_idx: Some(fn_idx),
                        generic_idx: None,
                        decl: method,
                    });
            } else {
                validate_type_params(&method.type_params, &qualified_name, diags);
                let type_params: Vec<String> =
                    method.type_params.iter().map(|t| t.name.clone()).collect();
                let refine = validate_generic_sig(
                    globals,
                    module_idx,
                    self_ty.is_some(),
                    &type_params,
                    &method.params,
                    method.ret_ty.as_ref(),
                    diags,
                );
                let Some(gen_idx) = u32::try_from(globals.generic_methods.len()).ok() else {
                    diags.error("E0104", method.span, "too many generic methods");
                    continue;
                };
                globals.generic_methods.push(GenericMethodEntry {
                    module: module_idx,
                    type_id,
                    self_ty,
                    name: method.name.clone(),
                    qualified_name: qualified_name.clone(),
                    type_params,
                    decl: method,
                    caps,
                    refine,
                });
                globals
                    .methods
                    .entry(type_id)
                    .or_default()
                    .push(ImplMethodEntry {
                        module: module_idx,
                        type_id,
                        is_pub: method.is_pub,
                        has_self: method.self_param.is_some(),
                        name: method.name.clone(),
                        qualified_name,
                        fn_idx: None,
                        generic_idx: Some(gen_idx),
                        decl: method,
                    });
            }
        }
    }
}

/// Register an `expect pub fn` or `expect pub const` name, reporting duplicates (`E0104`).
fn register_expect<'a>(
    seen: &mut BTreeMap<&'a str, Span>,
    name: &'a str,
    span: Span,
    what: &str,
    module: &str,
    diags: &mut Diags<'_>,
) -> bool {
    if let Some(prev) = seen.get(name) {
        diags.report(
            Diagnostic::error(
                "E0104",
                span,
                format!(
                    "`expect pub {what} {name}` is declared more than once in module `{module}`"
                ),
            )
            .with_label(format!("`{name}` redeclared here"))
            .with_secondary_label(*prev, "previous declaration here"),
        );
        return false;
    }
    seen.insert(name, span);
    true
}

/// Whether `ty` can be the type of a public constant in program metadata.
fn is_pub_const_type(ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Unit | TypeRef::Bool | TypeRef::Int | TypeRef::Float | TypeRef::String => true,
        TypeRef::List(inner) => **inner == TypeRef::String,
        _ => false,
    }
}

/// Resolve an `expect pub const` type, which must be a public-const type (`E0034`).
fn resolve_expect_const(
    globals: &Globals<'_>,
    module: usize,
    decl: &ExpectConstDecl,
    diags: &mut Diags<'_>,
) -> Option<TypeRef> {
    if !globals.nested(module, &decl.ty, None).empty() {
        diags.error(
            "E0413",
            decl.ty.span,
            "nested refinements are not supported in expected constants",
        );
    }
    let ty = globals.resolve_annotation(module, &decl.ty, diags)?;
    if !is_pub_const_type(&ty) {
        diags.error_hint(
            "E0034",
            decl.ty.span,
            format!(
                "expected constant `{}` has type `{}`, which a `pub const` cannot have",
                decl.name,
                globals.display(&ty)
            ),
            "use `Unit`, `Bool`, `Int`, `Float`, `String`, or `List<String>`",
        );
        return None;
    }
    Some(ty)
}

/// Span of the import in `module` that binds `name`, if any.
fn import_span(module: &Module, name: &str) -> Option<Span> {
    module.items.iter().find_map(|item| match item {
        Item::Import(decl) if decl.binding_name() == name => Some(decl.span),
        _ => None,
    })
}

pub(crate) fn next_type_id(count: usize) -> Option<TypeId> {
    let idx = u16::try_from(count).ok()?;
    USER_TYPE_START.checked_add(idx).map(TypeId)
}

/// Resolve one record or enum definition, plus the declared default of every record field
/// whose type resolved.
fn resolve_type_def<'a>(
    scope: &Registration<'_, '_>,
    pending: &PendingType<'a>,
    diags: &mut Diags<'_>,
) -> (TypeDef, Vec<Option<(usize, &'a Expr)>>) {
    match pending.item {
        Item::Record(decl) => {
            let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
            let mut fields = Vec::with_capacity(decl.fields.len());
            let mut defaults = Vec::with_capacity(decl.fields.len());
            for field in &decl.fields {
                if let Some(prev) = seen.get(field.name.as_str()) {
                    diags.report(
                        Diagnostic::error(
                            "E0104",
                            field.span,
                            format!(
                                "field `{}` is declared more than once in record `{}`",
                                field.name, decl.name
                            ),
                        )
                        .with_secondary_label(*prev, "previous declaration here"),
                    );
                    continue;
                }
                seen.insert(field.name.as_str(), field.span);
                let resolved = resolve_type_in(scope, pending.module, &field.ty, diags);
                let default = match (&field.default, &resolved) {
                    (Some(expr), Some(_)) => Some((pending.module, expr)),
                    _ => None,
                };
                defaults.push(default);
                fields.push(FieldDef {
                    name: field.name.clone(),
                    ty: resolved.unwrap_or(TypeRef::Unit),
                });
            }
            (
                TypeDef::Record {
                    name: pending.name.clone(),
                    fields,
                },
                defaults,
            )
        }
        Item::Enum(decl) => {
            let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
            let mut variants = Vec::with_capacity(decl.variants.len());
            if decl.variants.len() > 256 {
                diags.error(
                    "E0104",
                    decl.span,
                    format!("enum `{}` has more than 256 variants", decl.name),
                );
            }
            for variant in &decl.variants {
                if let Some(prev) = seen.get(variant.name.as_str()) {
                    diags.report(
                        Diagnostic::error(
                            "E0104",
                            variant.span,
                            format!(
                                "variant `{}` is declared more than once in enum `{}`",
                                variant.name, decl.name
                            ),
                        )
                        .with_secondary_label(*prev, "previous declaration here"),
                    );
                    continue;
                }
                seen.insert(variant.name.as_str(), variant.span);
                let payload = variant
                    .payload
                    .iter()
                    .map(|ty| {
                        resolve_type_in(scope, pending.module, ty, diags).unwrap_or(TypeRef::Unit)
                    })
                    .collect();
                variants.push(VariantDef {
                    name: variant.name.clone(),
                    payload,
                });
            }
            (
                TypeDef::Enum {
                    name: pending.name.clone(),
                    variants,
                },
                Vec::new(),
            )
        }
        _ => (
            TypeDef::Record {
                name: pending.name.clone(),
                fields: Vec::new(),
            },
            Vec::new(),
        ),
    }
}

/// Type of a constant literal checked against `expected`, reporting one diagnostic per
/// problem.
///
/// Without an expected type a non-empty list or map takes its element (or value) type from
/// the first element whose type does not depend on context: `["a", "b"]` is
/// `List<String>`, `[[], [1]]` is `List<List<Int>>`, and `["a": [1.5]]` is
/// `Map<String, List<Float>>`. Every other element is then checked against that type, so
/// `[1, 2.5]` reports the `Float` element. An empty `[]` or `[:]` needs an expected type.
fn const_type(
    globals: &Globals<'_>,
    name: &str,
    lit: &ConstLit,
    span: Span,
    expected: Option<&TypeRef>,
    diags: &mut Diags<'_>,
) -> Option<TypeRef> {
    let scalar = match lit {
        ConstLit::Unit => Some(TypeRef::Unit),
        ConstLit::Bool(_) => Some(TypeRef::Bool),
        ConstLit::Int(_) => Some(TypeRef::Int),
        ConstLit::Float(f) => {
            if !f.is_finite() {
                diags.error("E0204", span, "float constants must be finite");
                return None;
            }
            Some(TypeRef::Float)
        }
        ConstLit::String(_) => Some(TypeRef::String),
        ConstLit::StringList(_) | ConstLit::List(_) | ConstLit::Map(_) => None,
    };
    if let Some(found) = scalar {
        return match expected {
            Some(want) if *want != found => {
                let msg = format!(
                    "expected `{}`, found `{}`",
                    globals.display(want),
                    globals.display(&found)
                );
                if *want == TypeRef::Float && found == TypeRef::Int {
                    diags.error_hint(
                        "E0200",
                        span,
                        msg,
                        "every element of a constant collection has one type; write a Float literal such as `2.0`",
                    );
                } else {
                    diags.error(
                        "E0200",
                        span,
                        format!("{msg}; every element of a constant collection has one type"),
                    );
                }
                None
            }
            _ => Some(found),
        };
    }
    let items: Vec<(&ConstLit, Span)> = match lit {
        ConstLit::StringList(items) => items
            .iter()
            .map(|i| (&STRING_PLACEHOLDER, i.span))
            .collect(),
        ConstLit::List(items) => items.iter().map(|i| (&i.value, i.span)).collect(),
        ConstLit::Map(entries) => {
            return const_map_type(globals, name, entries, span, expected, diags);
        }
        _ => Vec::new(),
    };
    let elem = match expected {
        Some(TypeRef::List(elem)) => (**elem).clone(),
        Some(other) => {
            diags.error(
                "E0200",
                span,
                format!("expected `{}`, found a list", globals.display(other)),
            );
            return None;
        }
        None => {
            let Some(&(seed, seed_span)) = items.iter().find(|(lit, _)| const_is_inferable(lit))
            else {
                diags.error_hint(
                    "E0201",
                    span,
                    if items.is_empty() {
                        "cannot infer the element type of an empty list"
                    } else {
                        "cannot infer the element type of a list of empty collections"
                    },
                    format!("annotate the constant, e.g. `const {name}: List<String> = []`"),
                );
                return None;
            };
            const_type(globals, name, seed, seed_span, None, diags)?
        }
    };
    let mut ok = true;
    for (item, item_span) in items {
        ok &= const_type(globals, name, item, item_span, Some(&elem), diags).is_some();
    }
    ok.then(|| TypeRef::List(alloc::boxed::Box::new(elem)))
}

/// Stand-in for the elements of a [`ConstLit::StringList`], which are always strings.
static STRING_PLACEHOLDER: ConstLit = ConstLit::String(String::new());

fn const_map_type(
    globals: &Globals<'_>,
    name: &str,
    entries: &[(morrow_syntax::ConstItem, morrow_syntax::ConstItem)],
    span: Span,
    expected: Option<&TypeRef>,
    diags: &mut Diags<'_>,
) -> Option<TypeRef> {
    let (key, value) = match expected {
        Some(TypeRef::Map(k, v)) => (*k, (**v).clone()),
        Some(other) => {
            diags.error(
                "E0200",
                span,
                format!("expected `{}`, found a map", globals.display(other)),
            );
            return None;
        }
        None => {
            let Some((first_key, _)) = entries.first() else {
                diags.error_hint(
                    "E0201",
                    span,
                    "cannot infer the key and value types of an empty map",
                    format!(
                        "annotate the constant, e.g. `const {name}: Map<String, String> = [:]`"
                    ),
                );
                return None;
            };
            let key = match first_key.value {
                ConstLit::Int(_) => MapKeyType::Int,
                ConstLit::String(_) => MapKeyType::String,
                _ => {
                    diags.error(
                        "E0205",
                        first_key.span,
                        "map keys must be `Int` or `String`",
                    );
                    return None;
                }
            };
            let Some((_, seed)) = entries.iter().find(|(_, v)| const_is_inferable(&v.value)) else {
                diags.error_hint(
                    "E0201",
                    span,
                    "cannot infer the value type of a map of empty collections",
                    format!("annotate the constant, e.g. `const {name}: Map<String, List<String>> = ...`"),
                );
                return None;
            };
            (
                key,
                const_type(globals, name, &seed.value, seed.span, None, diags)?,
            )
        }
    };
    let key_ty = match key {
        MapKeyType::Int => TypeRef::Int,
        MapKeyType::String => TypeRef::String,
    };
    let mut ok = true;
    for (k, v) in entries {
        ok &= const_type(globals, name, &k.value, k.span, Some(&key_ty), diags).is_some();
        ok &= const_type(globals, name, &v.value, v.span, Some(&value), diags).is_some();
    }
    ok.then(|| TypeRef::Map(key, alloc::boxed::Box::new(value)))
}

/// Whether a constant literal has a type without any expected type: scalars, and
/// collections with at least one element (or value) that does.
fn const_is_inferable(lit: &ConstLit) -> bool {
    match lit {
        ConstLit::StringList(items) => !items.is_empty(),
        ConstLit::List(items) => items.iter().any(|i| const_is_inferable(&i.value)),
        ConstLit::Map(entries) => entries.iter().any(|(_, v)| const_is_inferable(&v.value)),
        _ => true,
    }
}

/// Report `E0110` for a user type in an unproductive cycle.
fn report_unproductive_cycle(
    type_graph: &TypeGraph,
    pending_types: &[PendingType<'_>],
    idx: usize,
    pending: &PendingType<'_>,
    diags: &mut Diags<'_>,
) {
    let kind = match pending.item {
        Item::Enum(_) => "enum",
        _ => "record",
    };
    let partners: Vec<&PendingType<'_>> = type_graph
        .scc_members(idx)
        .iter()
        .copied()
        .filter(|&member| member != idx)
        .filter_map(|member| pending_types.get(member))
        .take(5)
        .collect();
    let message = if partners.is_empty() {
        format!("recursive {kind} `{}` has no finite value", pending.name)
    } else {
        let mut names = String::new();
        for (i, partner) in partners.iter().take(4).enumerate() {
            if i > 0 {
                names.push_str(", ");
            }
            names.push('`');
            names.push_str(&partner.name);
            names.push('`');
        }
        if partners.len() > 4 {
            names.push_str(", ...");
        }
        format!(
            "recursive {kind} `{}` has no finite value (cycles through {names})",
            pending.name
        )
    };
    let hint = match pending.item {
        Item::Enum(_) => {
            "add a base variant with a finite payload, or wrap the recursive payload in `Option<...>`, `List<...>`, `Map<K, ...>`, or a `Result` with a finite side"
        }
        _ => {
            "break the cycle through `Option<...>`, `List<...>`, `Map<K, ...>`, a `Result` with a finite side, or an `enum` with a finite base variant"
        }
    };
    let mut diag = Diagnostic::error("E0110", pending.span, message)
        .with_label("values of this type cannot terminate")
        .with_hint(hint);
    if let Some(first) = partners.first() {
        diag = diag.with_secondary_label(
            first.span,
            format!("cycle also passes through `{}`", first.name),
        );
    }
    diags.report(diag);
}

fn resolve_sig(
    globals: &Globals<'_>,
    module: usize,
    params: &[morrow_syntax::Param],
    ret: Option<&TypeExpr>,
    diags: &mut Diags<'_>,
) -> (FnSig, bool) {
    let mut ok = true;
    let mut param_tys = Vec::with_capacity(params.len());
    for param in params {
        if let Some(ty) = globals.resolve_annotation(module, &param.ty, diags) {
            param_tys.push(ty);
        } else {
            ok = false;
            param_tys.push(TypeRef::Unit);
        }
    }
    let ret_ty = ret.map_or(Some(TypeRef::Unit), |ty| {
        globals.resolve_annotation(module, ty, diags)
    });
    let ret_ty = ret_ty.unwrap_or_else(|| {
        ok = false;
        TypeRef::Unit
    });
    (
        FnSig {
            params: param_tys,
            ret: ret_ty,
        },
        ok,
    )
}

fn resolve_const<'a>(
    globals: &Globals<'a>,
    module: usize,
    decl: &'a morrow_syntax::ConstDecl,
    diags: &mut Diags<'_>,
) -> Option<ConstEntry<'a>> {
    let want = match &decl.ty {
        Some(ann) => {
            reject_refined(
                globals,
                module,
                ann,
                None,
                "used as the type of a constant",
                diags,
            );
            Some(globals.resolve_annotation(module, ann, diags)?)
        }
        None => None,
    };
    let collection = matches!(
        decl.value,
        ConstLit::StringList(_) | ConstLit::List(_) | ConstLit::Map(_)
    );
    let ty = if collection {
        const_type(
            globals,
            &decl.name,
            &decl.value,
            decl.span,
            want.as_ref(),
            diags,
        )?
    } else {
        let found = const_type(globals, &decl.name, &decl.value, decl.span, None, diags)?;
        if let Some(want) = &want
            && *want != found
        {
            diags.error(
                "E0200",
                decl.span,
                format!(
                    "constant `{}` is annotated `{}` but its value has type `{}`",
                    decl.name,
                    globals.display(want),
                    globals.display(&found)
                ),
            );
            return None;
        }
        found
    };
    if want.is_none() && !globals.check_depth(&ty, decl.span, diags) {
        return None;
    }
    if decl.is_pub && module == globals.graph.root && !is_pub_const_type(&ty) {
        diags.error_hint(
            "E0034",
            decl.span,
            format!(
                "root `pub const {}` has type `{}`, which program metadata cannot store",
                decl.name,
                globals.display(&ty)
            ),
            "a root `pub const` must be `Unit`, `Bool`, `Int`, `Float`, `String`, or `List<String>`; drop `pub`, or return the value from a `pub fn`",
        );
        return None;
    }
    Some(ConstEntry {
        value: &decl.value,
        ty,
    })
}
