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
//!    rejects recursive types (`E0110`), overly deep types (`E0111`), and invalid map keys
//!    (`E0205`). Record field default literals are checked against their field types
//!    (`E0200`) and kept in [`Globals::field_defaults`].

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use morrow_core::{
    CompileLimits, Diagnostic, ExternSig, FieldDef, FnSig, MapKeyType, Severity, SourceId, Span,
    TypeDef, TypeId, TypeRef, TypeTable, USER_TYPE_START, VariantDef,
};
use morrow_syntax::{ConstLit, FnDecl, Item, Module, TypeExpr, TypeExprKind};

/// Built-in type names that user items may not redeclare.
const RESERVED_TYPE_NAMES: [&str; 9] = [
    "Unit", "Bool", "Int", "Float", "String", "List", "Map", "Option", "Result",
];
/// Prelude constructor names that user items may not redeclare.
const RESERVED_VALUE_NAMES: [&str; 4] = ["Some", "None", "Ok", "Err"];

/// Diagnostic sink that counts errors and respects `CompileLimits::max_diagnostics`.
#[derive(Debug)]
pub struct Diags<'d> {
    out: &'d mut Vec<Diagnostic>,
    max: usize,
    errors: usize,
}

impl<'d> Diags<'d> {
    pub fn new(out: &'d mut Vec<Diagnostic>, max: usize) -> Self {
        let errors = out.iter().filter(|d| d.severity == Severity::Error).count();
        Self { out, max, errors }
    }

    fn push(&mut self, diag: Diagnostic) {
        if self.out.len() < self.max {
            self.out.push(diag);
        }
    }

    pub fn error(&mut self, code: &'static str, span: Span, message: impl Into<String>) {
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
        self.errors = self.errors.saturating_add(1);
        self.push(Diagnostic::error(code, span, message).with_hint(hint));
    }

    pub fn warning(&mut self, code: &'static str, span: Span, message: impl Into<String>) {
        self.push(Diagnostic::warning(code, span, message));
    }

    pub const fn error_count(&self) -> usize {
        self.errors
    }

    pub const fn has_errors(&self) -> bool {
        self.errors > 0
    }
}

/// One reachable module in the import graph.
#[derive(Debug)]
pub struct ModuleEntry<'a> {
    pub source: SourceId,
    pub name: &'a str,
    pub ast: &'a Module,
    /// Imported module name -> index into [`ModuleGraph::modules`].
    pub imports: BTreeMap<&'a str, usize>,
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
#[allow(clippy::too_many_lines)]
pub fn build_module_graph<'a>(
    modules: &[(SourceId, &'a str, &'a Module)],
    root_module: &str,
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
            match find(&decl.name) {
                None => diags.error(
                    "E0100",
                    decl.span,
                    format!("imported module `{}` not found", decl.name),
                ),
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
                        format!("import cycle detected through module `{}`", decl.name),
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

    if diags.error_count() > errors_before {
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
        for item in &ast.items {
            if let Item::Import(decl) = item {
                if imports.contains_key(decl.name.as_str()) {
                    diags.error(
                        "E0104",
                        decl.span,
                        format!("module `{}` is imported more than once", decl.name),
                    );
                    continue;
                }
                if let Some(target) = find(&decl.name).and_then(|t| graph_index.get(&t)) {
                    imports.insert(decl.name.as_str(), *target);
                }
            }
        }
        entries.push(ModuleEntry {
            source: *source,
            name,
            ast,
            imports,
        });
    }
    let root = graph_index.get(&root_input).copied()?;
    Some(ModuleGraph {
        modules: entries,
        root,
    })
}

/// Kind of a top-level item in a module namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Record(TypeId),
    Enum(TypeId),
    Fn(u32),
    Extern(u32),
    Const(u32),
}

/// One named top-level item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemEntry {
    pub kind: ItemKind,
    pub is_pub: bool,
    pub span: Span,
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
    pub decl: &'a FnDecl,
}

/// Checked scalar constant.
#[derive(Debug, Clone)]
pub struct ConstEntry<'a> {
    pub value: &'a ConstLit,
    pub ty: TypeRef,
}

/// Resolved global item tables shared by the typechecker.
#[derive(Debug)]
pub struct Globals<'a> {
    pub graph: ModuleGraph<'a>,
    /// Per-module namespaces (indexed like `graph.modules`).
    pub items: Vec<BTreeMap<&'a str, ItemEntry>>,
    pub table: TypeTable,
    pub fns: Vec<FnEntry<'a>>,
    pub externs: Vec<ExternSig>,
    /// `false` for externs whose signature failed to resolve.
    pub extern_ok: Vec<bool>,
    pub consts: Vec<Option<ConstEntry<'a>>>,
    /// Validated default literal of every record field (indexed like the user type table;
    /// enums and fields without a default hold `None`).
    pub field_defaults: Vec<Vec<Option<ConstLit>>>,
    pub max_type_depth: u32,
    /// Exact nesting depth of each user type (`None` for recursive types).
    type_depths: Vec<Option<u32>>,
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
        match qualifier {
            None => self
                .items
                .get(from)
                .and_then(|ns| ns.get(name))
                .map_or(Lookup::Missing, |entry| Lookup::Found(*entry)),
            Some(module_name) => {
                let Some(target) = self.imported_module(from, module_name) else {
                    diags.error_hint(
                        "E0103",
                        span,
                        format!("unknown module `{module_name}`"),
                        format!("add `import {module_name}` to use its public items"),
                    );
                    return Lookup::Reported;
                };
                let Some(entry) = self.items.get(target).and_then(|ns| ns.get(name)) else {
                    diags.error(
                        "E0103",
                        span,
                        format!("module `{module_name}` has no item named `{name}`"),
                    );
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
        match type_ref_depth(ty, &self.type_depths) {
            Some(depth) if depth > self.max_type_depth => {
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
            }
            _ => true,
        }
    }

    pub fn display(&self, ty: &TypeRef) -> String {
        ty.display_with(&self.table)
    }

    /// Validated default literal of field `field` of record `id`, if it declares one.
    pub fn field_default(&self, id: TypeId, field: usize) -> Option<&ConstLit> {
        self.field_defaults
            .get(type_index(id)?)
            .and_then(|fields| fields.get(field))
            .and_then(Option::as_ref)
    }
}

/// Minimal item view needed to resolve type expressions (shared by registration and checking).
trait TypeScope {
    fn type_item(&self, module: usize, name: &str) -> Option<ItemEntry>;
    fn import_target(&self, module: usize, name: &str) -> Option<usize>;
}

impl TypeScope for Globals<'_> {
    fn type_item(&self, module: usize, name: &str) -> Option<ItemEntry> {
        self.items.get(module).and_then(|ns| ns.get(name)).copied()
    }
    fn import_target(&self, module: usize, name: &str) -> Option<usize> {
        self.imported_module(module, name)
    }
}

struct Registration<'g, 'a> {
    graph: &'g ModuleGraph<'a>,
    items: &'g [BTreeMap<&'a str, ItemEntry>],
}

impl TypeScope for Registration<'_, '_> {
    fn type_item(&self, module: usize, name: &str) -> Option<ItemEntry> {
        self.items.get(module).and_then(|ns| ns.get(name)).copied()
    }
    fn import_target(&self, module: usize, name: &str) -> Option<usize> {
        self.graph
            .modules
            .get(module)
            .and_then(|m| m.imports.get(name).copied())
    }
}

fn resolve_type_in(
    scope: &impl TypeScope,
    module: usize,
    ty: &TypeExpr,
    diags: &mut Diags<'_>,
) -> Option<TypeRef> {
    match &ty.kind {
        TypeExprKind::Named { module: None, name } => match name.as_str() {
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
            _ => nominal(scope.type_item(module, name), name, ty.span, diags),
        },
        TypeExprKind::Named {
            module: Some(qualifier),
            name,
        } => {
            let Some(target) = scope.import_target(module, qualifier) else {
                diags.error_hint(
                    "E0103",
                    ty.span,
                    format!("unknown module `{qualifier}`"),
                    format!("add `import {qualifier}` to use its public types"),
                );
                return None;
            };
            let entry = scope.type_item(target, name);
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
            nominal(entry, name, ty.span, diags)
        }
        TypeExprKind::List(inner) => {
            let inner = resolve_type_in(scope, module, inner, diags)?;
            Some(TypeRef::List(alloc::boxed::Box::new(inner)))
        }
        TypeExprKind::Map(key, value) => {
            let key_ty = resolve_type_in(scope, module, key, diags);
            let value_ty = resolve_type_in(scope, module, value, diags);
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
            let inner = resolve_type_in(scope, module, inner, diags)?;
            Some(TypeRef::Option(alloc::boxed::Box::new(inner)))
        }
        TypeExprKind::Result(ok, err) => {
            let ok_ty = resolve_type_in(scope, module, ok, diags);
            let err_ty = resolve_type_in(scope, module, err, diags);
            Some(TypeRef::Result(
                alloc::boxed::Box::new(ok_ty?),
                alloc::boxed::Box::new(err_ty?),
            ))
        }
    }
}

fn nominal(
    entry: Option<ItemEntry>,
    name: &str,
    span: Span,
    diags: &mut Diags<'_>,
) -> Option<TypeRef> {
    match entry.map(|e| e.kind) {
        Some(ItemKind::Record(id)) => Some(TypeRef::Record(id)),
        Some(ItemKind::Enum(id)) => Some(TypeRef::Enum(id)),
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

fn type_index(id: TypeId) -> Option<usize> {
    id.0.checked_sub(USER_TYPE_START).map(usize::from)
}

/// Depth of a type reference given exact depths of user types (`None` if any are unknown).
fn type_ref_depth(ty: &TypeRef, user: &[Option<u32>]) -> Option<u32> {
    let inner = match ty {
        TypeRef::Unit | TypeRef::Bool | TypeRef::Int | TypeRef::Float | TypeRef::String => 0,
        TypeRef::List(t) | TypeRef::Option(t) | TypeRef::Map(_, t) => type_ref_depth(t, user)?,
        TypeRef::Result(a, b) => type_ref_depth(a, user)?.max(type_ref_depth(b, user)?),
        TypeRef::Record(id) | TypeRef::Enum(id) => {
            return user.get(type_index(*id)?).copied().flatten();
        }
    };
    Some(inner.saturating_add(1))
}

fn collect_nominals(ty: &TypeRef, out: &mut BTreeSet<usize>) {
    match ty {
        TypeRef::Unit | TypeRef::Bool | TypeRef::Int | TypeRef::Float | TypeRef::String => {}
        TypeRef::List(t) | TypeRef::Option(t) | TypeRef::Map(_, t) => collect_nominals(t, out),
        TypeRef::Result(a, b) => {
            collect_nominals(a, out);
            collect_nominals(b, out);
        }
        TypeRef::Record(id) | TypeRef::Enum(id) => {
            if let Some(idx) = type_index(*id) {
                out.insert(idx);
            }
        }
    }
}

fn def_member_types(def: &TypeDef) -> Vec<&TypeRef> {
    match def {
        TypeDef::Record { fields, .. } => fields.iter().map(|f| &f.ty).collect(),
        TypeDef::Enum { variants, .. } => variants.iter().flat_map(|v| v.payload.iter()).collect(),
    }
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
    let mut extern_decls: Vec<(usize, &'a morrow_syntax::ExternFnDecl)> = Vec::new();
    let mut const_decls: Vec<(usize, &'a morrow_syntax::ConstDecl)> = Vec::new();

    // Pass 1: register names in one namespace per module.
    for (module_idx, module) in graph.modules.iter().enumerate() {
        let mut ns: BTreeMap<&'a str, ItemEntry> = BTreeMap::new();
        for item in &module.ast.items {
            let (name, is_pub, span, kind) = match item {
                Item::Import(_) | Item::Test(_) => continue,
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
                Item::Fn(decl) => {
                    let idx = u32::try_from(fn_decls.len()).ok();
                    (
                        decl.name.as_str(),
                        decl.is_pub,
                        decl.span,
                        idx.map(ItemKind::Fn),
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
            };
            let is_type = matches!(item, Item::Record(_) | Item::Enum(_));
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
                diags.error(
                    "E0104",
                    span,
                    format!(
                        "`{name}` is defined more than once in module `{}`",
                        module.name
                    ),
                );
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
                Item::Fn(decl) => fn_decls.push((module_idx, decl)),
                Item::ExternFn(decl) => extern_decls.push((module_idx, decl)),
                Item::Const(decl) => const_decls.push((module_idx, decl)),
                Item::Import(_) | Item::Test(_) => {}
            }
        }
        items.push(ns);
    }

    // Pass 2: resolve record fields and enum variants.
    let mut defs: Vec<TypeDef> = Vec::with_capacity(pending_types.len());
    let mut field_defaults: Vec<Vec<Option<ConstLit>>> = Vec::with_capacity(pending_types.len());
    {
        let scope = Registration {
            graph: &graph,
            items: &items,
        };
        for pending in &pending_types {
            let (def, defaults) = resolve_type_def(&scope, pending, diags);
            defs.push(def);
            field_defaults.push(defaults);
        }
    }

    // Pass 3: reject recursive types, then compute exact depths.
    let edges: Vec<BTreeSet<usize>> = defs
        .iter()
        .map(|def| {
            let mut out = BTreeSet::new();
            for ty in def_member_types(def) {
                collect_nominals(ty, &mut out);
            }
            out
        })
        .collect();
    for (idx, pending) in pending_types.iter().enumerate() {
        if reaches(&edges, idx, idx) {
            diags.error_hint(
                "E0110",
                pending.span,
                format!(
                    "recursive type `{}` is not supported in v0.1",
                    pending.name
                ),
                "recursive records and enums (directly or through List, Map, Option, or Result) are deferred past v0.1",
            );
        }
    }
    let type_depths = compute_type_depths(&defs);
    for (idx, pending) in pending_types.iter().enumerate() {
        if let Some(Some(depth)) = type_depths.get(idx)
            && *depth > limits.max_type_depth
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
        items,
        table,
        fns: Vec::new(),
        externs: Vec::new(),
        extern_ok: Vec::new(),
        consts: Vec::new(),
        field_defaults,
        max_type_depth: limits.max_type_depth,
        type_depths,
    };

    // Pass 4: signatures and constants.
    for (module_idx, decl) in fn_decls {
        let (sig, sig_ok) = resolve_sig(
            &globals,
            module_idx,
            &decl.params,
            decl.ret_ty.as_ref(),
            diags,
        );
        let is_export = module_idx == globals.graph.root && decl.is_pub;
        globals.fns.push(FnEntry {
            module: module_idx,
            name: qualify(&globals.graph, module_idx, &decl.name),
            is_export,
            sig,
            sig_ok,
            decl,
        });
    }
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
        globals.extern_ok.push(sig_ok);
    }
    for (module_idx, decl) in const_decls {
        let entry = resolve_const(&globals, module_idx, decl, diags);
        globals.consts.push(entry);
    }
    globals
}

fn next_type_id(count: usize) -> Option<TypeId> {
    let idx = u16::try_from(count).ok()?;
    USER_TYPE_START.checked_add(idx).map(TypeId)
}

/// Resolve one record or enum definition, plus the validated default of every record field.
fn resolve_type_def(
    scope: &Registration<'_, '_>,
    pending: &PendingType<'_>,
    diags: &mut Diags<'_>,
) -> (TypeDef, Vec<Option<ConstLit>>) {
    match pending.item {
        Item::Record(decl) => {
            let mut seen = BTreeSet::new();
            let mut fields = Vec::with_capacity(decl.fields.len());
            let mut defaults = Vec::with_capacity(decl.fields.len());
            for field in &decl.fields {
                if !seen.insert(field.name.as_str()) {
                    diags.error(
                        "E0104",
                        field.span,
                        format!(
                            "field `{}` is declared more than once in record `{}`",
                            field.name, decl.name
                        ),
                    );
                    continue;
                }
                let resolved = resolve_type_in(scope, pending.module, &field.ty, diags);
                let default = match (&field.default, &resolved) {
                    (Some(lit), Some(ty)) => check_field_default(lit, ty, field, diags),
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
            let mut seen = BTreeSet::new();
            let mut variants = Vec::with_capacity(decl.variants.len());
            if decl.variants.len() > 256 {
                diags.error(
                    "E0104",
                    decl.span,
                    format!("enum `{}` has more than 256 variants", decl.name),
                );
            }
            for variant in &decl.variants {
                if !seen.insert(variant.name.as_str()) {
                    diags.error(
                        "E0104",
                        variant.span,
                        format!(
                            "variant `{}` is declared more than once in enum `{}`",
                            variant.name, decl.name
                        ),
                    );
                    continue;
                }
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

/// Type of a scalar literal, or `None` (after reporting `E0204`) for a non-finite float.
fn const_lit_type(
    lit: &ConstLit,
    span: Span,
    what: &str,
    diags: &mut Diags<'_>,
) -> Option<TypeRef> {
    Some(match lit {
        ConstLit::Unit => TypeRef::Unit,
        ConstLit::Bool(_) => TypeRef::Bool,
        ConstLit::Int(_) => TypeRef::Int,
        ConstLit::Float(f) => {
            if !f.is_finite() {
                diags.error("E0204", span, format!("{what} must be finite"));
                return None;
            }
            TypeRef::Float
        }
        ConstLit::String(_) => TypeRef::String,
    })
}

/// Validate a record field default literal against the field's declared type (`E0200`).
fn check_field_default(
    lit: &ConstLit,
    ty: &TypeRef,
    field: &morrow_syntax::FieldDecl,
    diags: &mut Diags<'_>,
) -> Option<ConstLit> {
    let lit_ty = const_lit_type(lit, field.span, "float field defaults", diags)?;
    if lit_ty != *ty {
        diags.error(
            "E0200",
            field.span,
            format!(
                "default of field `{}` must have type `{}`, found `{}`",
                field.name,
                display_scalar(ty),
                display_scalar(&lit_ty)
            ),
        );
        return None;
    }
    Some(lit.clone())
}

/// Display name of a type in a field-default diagnostic (user types are not yet tabled).
const fn display_scalar(ty: &TypeRef) -> &'static str {
    match ty {
        TypeRef::Unit => "Unit",
        TypeRef::Bool => "Bool",
        TypeRef::Int => "Int",
        TypeRef::Float => "Float",
        TypeRef::String => "String",
        TypeRef::List(_) => "List<...>",
        TypeRef::Map(..) => "Map<...>",
        TypeRef::Option(_) => "Option<...>",
        TypeRef::Result(..) => "Result<...>",
        TypeRef::Record(_) | TypeRef::Enum(_) => "a user type",
    }
}

/// Whether `target` is reachable from `start` through at least one edge.
fn reaches(edges: &[BTreeSet<usize>], start: usize, target: usize) -> bool {
    let mut visited = BTreeSet::new();
    let mut work: Vec<usize> = edges
        .get(start)
        .map(|e| e.iter().copied().collect())
        .unwrap_or_default();
    while let Some(node) = work.pop() {
        if node == target {
            return true;
        }
        if visited.insert(node)
            && let Some(next) = edges.get(node)
        {
            work.extend(next.iter().copied());
        }
    }
    false
}

/// Exact depth of every acyclic user type, computed by iterative relaxation (no recursion
/// through nominal types, so pathological type chains cannot exhaust the native stack).
fn compute_type_depths(defs: &[TypeDef]) -> Vec<Option<u32>> {
    let mut depths: Vec<Option<u32>> = alloc::vec![None; defs.len()];
    loop {
        let mut progress = false;
        for (idx, def) in defs.iter().enumerate() {
            if depths.get(idx).copied().flatten().is_some() {
                continue;
            }
            let mut max_inner: Option<u32> = Some(0);
            for ty in def_member_types(def) {
                max_inner = match (max_inner, type_ref_depth(ty, &depths)) {
                    (Some(acc), Some(d)) => Some(acc.max(d)),
                    _ => None,
                };
            }
            if let Some(inner) = max_inner
                && let Some(slot) = depths.get_mut(idx)
            {
                *slot = Some(inner.saturating_add(1));
                progress = true;
            }
        }
        if !progress {
            return depths;
        }
    }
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
    let lit_ty = const_lit_type(&decl.value, decl.span, "float constants", diags)?;
    if let Some(ann) = &decl.ty {
        let want = globals.resolve_annotation(module, ann, diags)?;
        if want != lit_ty {
            diags.error(
                "E0200",
                decl.span,
                format!(
                    "constant `{}` is annotated `{}` but its value has type `{}`",
                    decl.name,
                    globals.display(&want),
                    globals.display(&lit_ty)
                ),
            );
            return None;
        }
    }
    Some(ConstEntry {
        value: &decl.value,
        ty: lit_ty,
    })
}
