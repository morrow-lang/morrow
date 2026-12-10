//! Semantic index for editors (hover, go-to-definition, references, completion, code lenses).
//!
//! [`analyze`] never fails: it parses every reachable module, resolves and typechecks as much
//! as it can, and returns every diagnostic plus a per-module index of symbols, references,
//! expression types, imports, and tests. A buffer with parse or type errors still yields the
//! facts of everything that did resolve, so completion and hover keep working while typing.
//!
//! Spans in the index are byte spans into the module's own source text. Definition spans
//! cover just the defined name; `full_span` covers the whole declaration.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use morrow_core::{
    Diagnostic, FnSig, SourceId, SourceSet, Span, TypeId, TypeRef, TypeTable, sort_diagnostics,
};
use morrow_syntax::{CapName, CapSpec, Ident, Item, Module, Param, TypeExpr, TypeExprKind};

use crate::CompileOptions;
use crate::check::{BindSite, BodyFacts, RefTarget, analyze_bodies, lower_field_defaults};
use crate::hir::direct_calls;
use crate::resolve::{Diags, Globals, ItemKind, build_module_graph_with, collect_globals};

/// Kind of an indexed symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SymbolKind {
    Function,
    ExternFn,
    Record,
    Enum,
    Variant,
    Field,
    Const,
    TypeAlias,
    Param,
    Local,
    Import,
    /// `expect pub fn` interface contract.
    ExpectFn,
    /// `expect pub const` interface contract.
    ExpectConst,
}

impl SymbolKind {
    /// Stable lowercase name (`function`, `extern_fn`, ...).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::ExternFn => "extern_fn",
            Self::Record => "record",
            Self::Enum => "enum",
            Self::Variant => "variant",
            Self::Field => "field",
            Self::Const => "const",
            Self::TypeAlias => "type_alias",
            Self::Param => "param",
            Self::Local => "local",
            Self::Import => "import",
            Self::ExpectFn => "expect_fn",
            Self::ExpectConst => "expect_const",
        }
    }
}

/// One defined symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolInfo {
    pub kind: SymbolKind,
    pub name: String,
    /// Formatted signature or type (`fn add(a: Int, b: Int) -> Int`, `x: Int`).
    pub detail: String,
    /// Text of the `///` doc comment directly above the declaration, if any.
    pub doc: Option<String>,
    /// Span of the defined name.
    pub def_span: Span,
    /// Span of the whole declaration.
    pub full_span: Span,
    pub public: bool,
    /// For functions: sorted qualified names of every extern reachable through calls.
    pub may_call: Vec<String>,
    /// For functions, `impl` methods, and `expect pub fn`: the declared capability ceiling
    /// (`Some(vec![])` for `pure`, sorted canonical extern names for `uses [...]`, `None`
    /// when undeclared).
    pub caps: Option<Vec<String>>,
    /// Generic type parameters of a function or method (`fn f<T>`), in declaration order.
    pub type_params: Vec<String>,
    /// For `impl` methods and associated functions: the target type's name.
    pub impl_of: Option<String>,
    /// For `impl` methods: whether the method takes `self` (callable as `value.method()`).
    pub takes_self: bool,
}

/// One resolved reference from a use site to a definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefInfo {
    /// Span of the referring name.
    pub span: Span,
    pub target_module: String,
    pub target_name: String,
    /// Definition span of the target name (in the target module's source).
    pub target_span: Span,
    pub kind: SymbolKind,
}

/// Type of one checked expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExprTypeInfo {
    pub span: Span,
    /// Pretty-printed Morrow type.
    pub ty: String,
}

/// One `test "name" { ... }` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestSymbolInfo {
    pub name: String,
    pub span: Span,
}

/// One `import` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportInfo {
    /// Canonical dotted module name.
    pub module_name: String,
    /// Local binding (alias or final path segment).
    pub binding_name: String,
    /// Selectively imported item names (`import m { A, b }`); empty for module imports.
    pub items: Vec<String>,
    pub span: Span,
}

/// One validated `expect pub fn` interface contract: a function the guest must export.
///
/// Types are resolved; user types index [`Analysis::types`], which matches the type table
/// of the program compiled from the same sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectExportInfo {
    pub name: String,
    /// Parameter names and resolved types, in declaration order.
    pub params: Vec<(String, TypeRef)>,
    /// Resolved return type (`Unit` when omitted).
    pub ret: TypeRef,
    /// Optional capability ceiling (`Some(vec![])` for `pure`, `Some(caps)` for `uses [...]`,
    /// `None` when unconstrained).
    pub uses: Option<Vec<String>>,
    /// Text of the `///` doc comment directly above the declaration, if any.
    pub doc: Option<String>,
    /// Span of the whole declaration.
    pub span: Span,
}

impl ExpectExportInfo {
    /// The expected export's signature.
    pub fn sig(&self) -> FnSig {
        FnSig {
            params: self.params.iter().map(|(_, ty)| ty.clone()).collect(),
            ret: self.ret.clone(),
        }
    }
}

/// One validated `expect pub const` interface contract: a `pub const` the guest must
/// (or, when `optional`, may) define.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectConstInfo {
    pub name: String,
    /// Declared with `?`: the guest may omit the constant.
    pub optional: bool,
    /// Resolved type: `Unit`, `Bool`, `Int`, `Float`, `String`, or `List<String>`.
    pub ty: TypeRef,
    /// Text of the `///` doc comment directly above the declaration, if any.
    pub doc: Option<String>,
    /// Span of the whole declaration.
    pub span: Span,
}

/// Semantic index of one module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleAnalysis {
    pub source_id: SourceId,
    pub module_name: String,
    pub symbols: Vec<SymbolInfo>,
    pub refs: Vec<RefInfo>,
    pub expr_types: Vec<ExprTypeInfo>,
    pub tests: Vec<TestSymbolInfo>,
    pub imports: Vec<ImportInfo>,
    /// Validated `expect pub fn` contracts, in source order (invalid ones are left out and
    /// reported as diagnostics).
    pub expect_exports: Vec<ExpectExportInfo>,
    /// Validated `expect pub const` contracts, in source order.
    pub expect_consts: Vec<ExpectConstInfo>,
}

/// Diagnostics plus the semantic index of every reachable module.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Analysis {
    pub diagnostics: Vec<Diagnostic>,
    pub modules: Vec<ModuleAnalysis>,
    /// Resolved user types. `TypeRef::Record`/`TypeRef::Enum` ids in this analysis (such as
    /// in [`ExpectExportInfo`]) index this table; it equals the `types` of the program
    /// compiled from the same sources and root.
    pub types: TypeTable,
}

impl Analysis {
    /// Index of the module with source `id`, if it was reached.
    pub fn module(&self, id: SourceId) -> Option<&ModuleAnalysis> {
        self.modules.iter().find(|m| m.source_id == id)
    }

    /// Index of the module named `name` (canonical dotted name), if it was reached.
    pub fn module_named(&self, name: &str) -> Option<&ModuleAnalysis> {
        self.modules.iter().find(|m| m.module_name == name)
    }
}

/// Analyze `root_module` and everything it imports. Never fails; see the module docs.
pub fn analyze(sources: &SourceSet, root_module: &str, options: &CompileOptions) -> Analysis {
    let limits = &options.limits;
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let Some(root) = sources.get_by_name(root_module) else {
        let mut d = Diags::new(&mut diagnostics, limits.max_diagnostics);
        d.error(
            "E0100",
            Span::new(SourceId(0), 0, 0),
            format!("root module `{root_module}` not found"),
        );
        return Analysis {
            diagnostics,
            modules: Vec::new(),
            types: TypeTable::new(),
        };
    };

    // Parse the root and everything reachable through imports, keeping partial ASTs.
    let mut parsed: Vec<(SourceId, &str, Module)> = Vec::new();
    let mut queue: Vec<&morrow_core::SourceFile> = alloc::vec![root];
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    seen.insert(root.name.as_str());
    let mut cursor = 0usize;
    while let Some(file) = queue.get(cursor).copied() {
        cursor = cursor.saturating_add(1);
        let module = morrow_syntax::parse(file.id, &file.text, limits, &mut diagnostics);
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
    let refs: Vec<(SourceId, &str, &Module)> =
        parsed.iter().map(|(id, name, m)| (*id, *name, m)).collect();
    let candidates: Vec<&str> = sources.files().iter().map(|f| f.name.as_str()).collect();

    let mut d = Diags::new(&mut diagnostics, limits.max_diagnostics);
    let Some(graph) = build_module_graph_with(&refs, root_module, &candidates, true, &mut d) else {
        sort_diagnostics(&mut diagnostics);
        return Analysis {
            diagnostics,
            modules: Vec::new(),
            types: TypeTable::new(),
        };
    };
    let globals = collect_globals(graph, limits, &mut d);
    let mut bodies = lower_field_defaults(&globals, &mut d, true);
    bodies.extend(analyze_bodies(&globals, &mut d, options.include_tests));
    let may_call = may_call_table(&globals, &bodies);
    let span_calls = may_call_by_span(&bodies, &may_call);
    let index = Indexer {
        g: &globals,
        sources,
        may_call: &may_call,
        span_calls: &span_calls,
    };
    let modules = (0..globals.graph.modules.len())
        .filter_map(|m| index.module(m, &bodies))
        .collect();
    let types = globals.table.clone();
    sort_diagnostics(&mut diagnostics);
    Analysis {
        diagnostics,
        modules,
        types,
    }
}

/// Union of reachable extern names per declaration span, over every checked body (so a
/// generic function covers all of its monomorphized specializations).
fn may_call_by_span(bodies: &[BodyFacts], may_call: &[Vec<String>]) -> BTreeMap<Span, Vec<String>> {
    let mut sets: BTreeMap<Span, BTreeSet<String>> = BTreeMap::new();
    for body in bodies {
        let (Some(idx), Some(func)) = (body.fn_index, &body.func) else {
            continue;
        };
        let set = sets.entry(func.span).or_default();
        if let Some(names) = may_call.get(idx) {
            set.extend(names.iter().cloned());
        }
    }
    sets.into_iter()
        .map(|(span, names)| (span, names.into_iter().collect()))
        .collect()
}

/// Sorted extern names reachable from every checked function: `g.fns` first, then each
/// monomorphized specialization.
fn may_call_table(g: &Globals<'_>, bodies: &[BodyFacts]) -> Vec<Vec<String>> {
    let max_idx = bodies
        .iter()
        .filter_map(|b| b.fn_index)
        .max()
        .map_or(g.fns.len(), |m| m.saturating_add(1).max(g.fns.len()));
    let mut edges: Vec<(Vec<u32>, Vec<u32>)> = alloc::vec![(Vec::new(), Vec::new()); max_idx];
    for body in bodies {
        if let (Some(idx), Some(func)) = (body.fn_index, &body.func)
            && let Some(slot) = edges.get_mut(idx)
        {
            *slot = direct_calls(func);
        }
    }
    (0..max_idx)
        .map(|start| {
            let mut visited: BTreeSet<usize> = BTreeSet::new();
            let mut names: BTreeSet<String> = BTreeSet::new();
            let mut work = alloc::vec![start];
            while let Some(idx) = work.pop() {
                if !visited.insert(idx) {
                    continue;
                }
                let Some((fns, externs)) = edges.get(idx) else {
                    continue;
                };
                for ext in externs {
                    if let Some(sig) = usize::try_from(*ext).ok().and_then(|e| g.externs.get(e)) {
                        names.insert(sig.qualified_name.clone());
                    }
                }
                work.extend(fns.iter().filter_map(|f| usize::try_from(*f).ok()));
            }
            names.into_iter().collect()
        })
        .collect()
}

/// Whether `c` can be part of a Morrow identifier.
const fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Span of the first whole-word occurrence of `name` inside `span` of `text`, or `span`.
fn narrow(text: &str, span: Span, name: &str) -> Span {
    if name.is_empty() {
        return span;
    }
    let (Ok(start), Ok(end)) = (usize::try_from(span.start), usize::try_from(span.end)) else {
        return span;
    };
    let Some(region) = text.get(start..end) else {
        return span;
    };
    for (pos, _) in region.match_indices(name) {
        let before = region.get(..pos).and_then(|s| s.chars().next_back());
        let after = pos
            .checked_add(name.len())
            .and_then(|e| region.get(e..))
            .and_then(|s| s.chars().next());
        if before.is_some_and(is_ident_char) || after.is_some_and(is_ident_char) {
            continue;
        }
        let Some(abs) = start.checked_add(pos) else {
            return span;
        };
        let (Ok(s), Ok(len)) = (u32::try_from(abs), u32::try_from(name.len())) else {
            return span;
        };
        return Span::new(span.source, s, s.saturating_add(len));
    }
    span
}

/// Span of `len` bytes starting at the start of `span` (for names that begin a span).
fn prefix_span(span: Span, name: &str) -> Span {
    let len = u32::try_from(name.len()).unwrap_or(0);
    Span::new(
        span.source,
        span.start,
        span.start.saturating_add(len).min(span.end),
    )
}

/// The `///` doc comment block ending on the line just above byte offset `start`.
pub fn doc_comment(text: &str, start: u32) -> Option<String> {
    let start = usize::try_from(start).ok()?;
    let before = text.get(..start)?;
    // Drop the (possibly indented) beginning of the declaration's own line.
    let line_start = before.rfind('\n').map_or(0, |i| i.saturating_add(1));
    let head = before.get(line_start..)?;
    if !head.trim().is_empty() {
        return None;
    }
    let mut lines: Vec<&str> = Vec::new();
    let mut rest = before.get(..line_start)?;
    loop {
        let trimmed_end = rest.strip_suffix('\n').unwrap_or(rest);
        let trimmed_end = trimmed_end.strip_suffix('\r').unwrap_or(trimmed_end);
        if trimmed_end.is_empty() && rest.is_empty() {
            break;
        }
        let line_begin = trimmed_end.rfind('\n').map_or(0, |i| i.saturating_add(1));
        let line = trimmed_end.get(line_begin..)?.trim();
        let Some(doc) = line.strip_prefix("///") else {
            break;
        };
        if doc.starts_with('/') {
            break;
        }
        lines.push(doc.strip_prefix(' ').unwrap_or(doc));
        rest = trimmed_end.get(..line_begin)?;
        if rest.is_empty() {
            break;
        }
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    Some(lines.join("\n"))
}

/// `pure ` before `fn` for a `pure` ceiling.
const fn pure_prefix(caps: Option<&[String]>) -> &'static str {
    match caps {
        Some([]) => "pure ",
        _ => "",
    }
}

/// ` uses [a, b]` after the signature for a `uses` ceiling.
fn uses_suffix(caps: Option<&[String]>) -> String {
    match caps {
        Some(names) if !names.is_empty() => format!(" uses [{}]", names.join(", ")),
        _ => String::new(),
    }
}

/// `<T, U>` for generic type parameters (empty when there are none).
fn generics_text(type_params: &[String]) -> String {
    if type_params.is_empty() {
        String::new()
    } else {
        format!("<{}>", type_params.join(", "))
    }
}

const fn kind_of(kind: ItemKind) -> SymbolKind {
    match kind {
        ItemKind::Record(_) => SymbolKind::Record,
        ItemKind::Enum(_) => SymbolKind::Enum,
        ItemKind::Fn(_) | ItemKind::GenericFn(_) => SymbolKind::Function,
        ItemKind::Extern(_) => SymbolKind::ExternFn,
        ItemKind::Const(_) => SymbolKind::Const,
        ItemKind::TypeAlias(_) => SymbolKind::TypeAlias,
    }
}

/// Builds [`ModuleAnalysis`] values from resolved globals and recorded body facts.
struct Indexer<'x, 'a> {
    g: &'x Globals<'a>,
    sources: &'x SourceSet,
    may_call: &'x [Vec<String>],
    span_calls: &'x BTreeMap<Span, Vec<String>>,
}

impl Indexer<'_, '_> {
    fn text(&self, id: SourceId) -> &str {
        self.sources.get_by_id(id).map_or("", |f| f.text.as_str())
    }

    fn module_name(&self, module: usize) -> String {
        self.g
            .graph
            .modules
            .get(module)
            .map_or_else(String::new, |m| String::from(m.name))
    }

    fn display(&self, ty: &TypeRef) -> String {
        self.g.display(ty)
    }

    /// Resolve a syntactic type for display without reporting diagnostics.
    fn type_text(&self, module: usize, ty: &TypeExpr) -> String {
        let mut scratch = Vec::new();
        let mut d = Diags::new(&mut scratch, usize::MAX);
        self.g
            .resolve_type(module, ty, &mut d)
            .map_or_else(|| type_expr_text(ty), |t| self.display(&t))
    }

    fn params_text(&self, module: usize, params: &[Param]) -> String {
        let parts: Vec<String> = params
            .iter()
            .map(|p| format!("{}: {}", p.name, self.type_text(module, &p.ty)))
            .collect();
        parts.join(", ")
    }

    fn ret_text(&self, module: usize, ret: Option<&TypeExpr>) -> String {
        ret.map_or_else(String::new, |t| {
            format!(" -> {}", self.type_text(module, t))
        })
    }

    /// Definition span (name only) and module of a referenced item.
    fn item_target(&self, module: usize, name: &str) -> Span {
        let span = self
            .g
            .items
            .get(module)
            .and_then(|ns| ns.get(name))
            .map_or_else(Span::default, |e| e.span);
        narrow(self.text(span.source), span, name)
    }

    /// Module index and declaration of user type `id`.
    fn type_decl(&self, id: TypeId) -> Option<(usize, &Item)> {
        for (m, ns) in self.g.items.iter().enumerate() {
            for (name, entry) in ns {
                let matches =
                    matches!(entry.kind, ItemKind::Record(t) | ItemKind::Enum(t) if t == id);
                if !matches {
                    continue;
                }
                let ast = self.g.graph.modules.get(m)?.ast;
                let item = ast.items.iter().find(|item| match item {
                    Item::Record(r) => r.name == *name && r.span == entry.span,
                    Item::Enum(e) => e.name == *name && e.span == entry.span,
                    _ => false,
                })?;
                return Some((m, item));
            }
        }
        None
    }

    fn resolve_ref(&self, span: Span, target: &RefTarget) -> Option<RefInfo> {
        let text = self.text(span.source);
        match target {
            RefTarget::Local { name, site } => {
                let kind = if matches!(site, BindSite::Param(_)) {
                    SymbolKind::Param
                } else {
                    SymbolKind::Local
                };
                let site_span = site.span();
                Some(RefInfo {
                    span: narrow(text, span, name),
                    target_module: self
                        .sources
                        .get_by_id(site_span.source)
                        .map_or_else(String::new, |f| f.name.clone()),
                    target_name: name.clone(),
                    target_span: narrow(self.text(site_span.source), site_span, name),
                    kind,
                })
            }
            RefTarget::Item { module, name, kind } => Some(RefInfo {
                span: narrow(text, span, name),
                target_module: self.module_name(*module),
                target_name: name.clone(),
                target_span: self.item_target(*module, name),
                kind: kind_of(*kind),
            }),
            RefTarget::Field { type_id, field } => {
                let (m, item) = self.type_decl(*type_id)?;
                let Item::Record(decl) = item else {
                    return None;
                };
                let field = decl.fields.get(usize::try_from(*field).ok()?)?;
                Some(RefInfo {
                    span: narrow(text, span, &field.name),
                    target_module: self.module_name(m),
                    target_name: field.name.clone(),
                    target_span: prefix_span(field.span, &field.name),
                    kind: SymbolKind::Field,
                })
            }
            RefTarget::Variant { type_id, variant } => {
                let (m, item) = self.type_decl(*type_id)?;
                let Item::Enum(decl) = item else {
                    return None;
                };
                let v = decl.variants.get(usize::from(*variant))?;
                Some(RefInfo {
                    span: narrow(text, span, &v.name),
                    target_module: self.module_name(m),
                    target_name: v.name.clone(),
                    target_span: prefix_span(v.span, &v.name),
                    kind: SymbolKind::Variant,
                })
            }
        }
    }

    /// References from named types in item signatures to their definitions.
    fn type_refs(&self, module: usize, ty: &TypeExpr, out: &mut Vec<RefInfo>) {
        match &ty.kind {
            TypeExprKind::Named { module: qual, name } => {
                let target = qual.as_ref().map_or_else(
                    || Some(self.g.item_origin(module, None, name)),
                    |q| self.g.imported_module(module, q),
                );
                let Some(target) = target else {
                    return;
                };
                let Some(entry) = self
                    .g
                    .items
                    .get(target)
                    .and_then(|ns| ns.get(name.as_str()))
                else {
                    return;
                };
                out.push(RefInfo {
                    span: narrow(self.text(ty.span.source), ty.span, name),
                    target_module: self.module_name(target),
                    target_name: name.clone(),
                    target_span: self.item_target(target, name),
                    kind: kind_of(entry.kind),
                });
            }
            TypeExprKind::List(inner) | TypeExprKind::Option(inner) => {
                self.type_refs(module, inner, out);
            }
            TypeExprKind::Map(a, b) | TypeExprKind::Result(a, b) => {
                self.type_refs(module, a, out);
                self.type_refs(module, b, out);
            }
        }
    }

    fn symbol(
        &self,
        kind: SymbolKind,
        name: &str,
        detail: String,
        full_span: Span,
        public: bool,
    ) -> SymbolInfo {
        let text = self.text(full_span.source);
        SymbolInfo {
            kind,
            name: String::from(name),
            detail,
            doc: doc_comment(text, full_span.start),
            def_span: narrow(text, full_span, name),
            full_span,
            public,
            may_call: Vec::new(),
            caps: None,
            type_params: Vec::new(),
            impl_of: None,
            takes_self: false,
        }
    }

    /// Declared capability ceiling: resolved canonical names when the function resolved,
    /// otherwise the names as written.
    fn declared_caps(
        &self,
        module: usize,
        span: Span,
        spec: Option<&CapSpec>,
    ) -> Option<Vec<String>> {
        let spec = spec?;
        if let Some(resolved) = self
            .fn_index(module, span)
            .and_then(|i| self.g.fns.get(i))
            .and_then(|f| f.caps.as_ref())
        {
            return Some(resolved.canonical_names.clone());
        }
        Some(match spec {
            CapSpec::Pure(_) => Vec::new(),
            CapSpec::Uses { caps, .. } => {
                let names: BTreeSet<String> = caps.iter().map(CapName::canonical_name).collect();
                names.into_iter().collect()
            }
        })
    }

    /// Reachable externs of the function (or every specialization of the generic function)
    /// declared at `span`.
    fn fn_may_call(&self, module: usize, span: Span) -> Option<Vec<String>> {
        self.fn_index(module, span)
            .and_then(|i| self.may_call.get(i))
            .cloned()
            .or_else(|| self.span_calls.get(&span).cloned())
    }

    /// References from the names of a selective import (`import m { A, b }`) to the items
    /// they bind, so hover, go-to-definition, and rename work on them.
    fn selective_refs(&self, module_name: &str, items: &[Ident], out: &mut Vec<RefInfo>) {
        let Some(target) = self
            .g
            .graph
            .modules
            .iter()
            .position(|m| m.name == module_name)
        else {
            return;
        };
        for item in items {
            let Some(entry) = self
                .g
                .items
                .get(target)
                .and_then(|ns| ns.get(item.name.as_str()))
            else {
                continue;
            };
            out.push(RefInfo {
                span: item.span,
                target_module: String::from(module_name),
                target_name: item.name.clone(),
                target_span: self.item_target(target, &item.name),
                kind: kind_of(entry.kind),
            });
        }
    }

    /// Index of `g.fns` for the function declared at `span` in `module`.
    fn fn_index(&self, module: usize, span: Span) -> Option<usize> {
        self.g
            .fns
            .iter()
            .position(|f| f.module == module && f.source.span() == span)
    }

    #[allow(clippy::too_many_lines)]
    fn item_symbols(&self, module: usize, ast: &Module, out: &mut ModuleAnalysis) {
        let mut type_refs: Vec<RefInfo> = Vec::new();
        for item in &ast.items {
            match item {
                Item::Import(decl) => {
                    let module_name = decl.module_name();
                    let binding = decl.binding_name();
                    let items: Vec<String> = decl.items.iter().map(|i| i.name.clone()).collect();
                    out.imports.push(ImportInfo {
                        module_name: module_name.clone(),
                        binding_name: String::from(binding),
                        items: items.clone(),
                        span: decl.span,
                    });
                    self.selective_refs(&module_name, &decl.items, &mut type_refs);
                    let detail = if items.is_empty() {
                        format!("import {module_name}")
                    } else {
                        format!("import {module_name} {{ {} }}", items.join(", "))
                    };
                    let mut sym =
                        self.symbol(SymbolKind::Import, binding, detail, decl.span, false);
                    sym.def_span = decl.binding_span();
                    out.symbols.push(sym);
                }
                Item::Const(decl) => {
                    let ty = decl.ty.as_ref().map_or_else(
                        || {
                            self.g
                                .items
                                .get(module)
                                .and_then(|ns| ns.get(decl.name.as_str()))
                                .and_then(|e| match e.kind {
                                    ItemKind::Const(i) => usize::try_from(i).ok(),
                                    _ => None,
                                })
                                .and_then(|i| self.g.consts.get(i))
                                .and_then(Option::as_ref)
                                .map_or_else(String::new, |c| self.display(&c.ty))
                        },
                        |t| self.type_text(module, t),
                    );
                    if let Some(t) = &decl.ty {
                        self.type_refs(module, t, &mut type_refs);
                    }
                    out.symbols.push(self.symbol(
                        SymbolKind::Const,
                        &decl.name,
                        format!("const {}: {ty}", decl.name),
                        decl.span,
                        decl.is_pub,
                    ));
                }
                Item::TypeAlias(decl) => {
                    self.type_refs(module, &decl.ty, &mut type_refs);
                    out.symbols.push(self.symbol(
                        SymbolKind::TypeAlias,
                        &decl.name,
                        format!("type {} = {}", decl.name, self.type_text(module, &decl.ty)),
                        decl.span,
                        decl.is_pub,
                    ));
                }
                Item::Record(decl) => {
                    let fields: Vec<String> = decl
                        .fields
                        .iter()
                        .map(|f| format!("{}: {}", f.name, self.type_text(module, &f.ty)))
                        .collect();
                    out.symbols.push(self.symbol(
                        SymbolKind::Record,
                        &decl.name,
                        format!("record {} {{ {} }}", decl.name, fields.join(", ")),
                        decl.span,
                        decl.is_pub,
                    ));
                    for (field, text) in decl.fields.iter().zip(fields) {
                        self.type_refs(module, &field.ty, &mut type_refs);
                        let mut sym = self.symbol(
                            SymbolKind::Field,
                            &field.name,
                            text,
                            field.span,
                            decl.is_pub,
                        );
                        sym.def_span = prefix_span(field.span, &field.name);
                        out.symbols.push(sym);
                    }
                }
                Item::Enum(decl) => {
                    out.symbols.push(self.symbol(
                        SymbolKind::Enum,
                        &decl.name,
                        format!("enum {}", decl.name),
                        decl.span,
                        decl.is_pub,
                    ));
                    for v in &decl.variants {
                        let payload: Vec<String> = v
                            .payload
                            .iter()
                            .map(|t| self.type_text(module, t))
                            .collect();
                        for t in &v.payload {
                            self.type_refs(module, t, &mut type_refs);
                        }
                        let detail = if payload.is_empty() {
                            format!("{}::{}", decl.name, v.name)
                        } else {
                            format!("{}::{}({})", decl.name, v.name, payload.join(", "))
                        };
                        let mut sym =
                            self.symbol(SymbolKind::Variant, &v.name, detail, v.span, decl.is_pub);
                        sym.def_span = prefix_span(v.span, &v.name);
                        out.symbols.push(sym);
                    }
                }
                Item::Fn(decl) => {
                    for p in &decl.params {
                        self.type_refs(module, &p.ty, &mut type_refs);
                    }
                    if let Some(t) = &decl.ret_ty {
                        self.type_refs(module, t, &mut type_refs);
                    }
                    let caps = self.declared_caps(module, decl.span, decl.caps.as_ref());
                    let type_params: Vec<String> =
                        decl.type_params.iter().map(|t| t.name.clone()).collect();
                    let detail = format!(
                        "{}fn {}{}({}){}{}",
                        pure_prefix(caps.as_deref()),
                        decl.name,
                        generics_text(&type_params),
                        self.params_text(module, &decl.params),
                        self.ret_text(module, decl.ret_ty.as_ref()),
                        uses_suffix(caps.as_deref())
                    );
                    let mut sym = self.symbol(
                        SymbolKind::Function,
                        &decl.name,
                        detail,
                        decl.span,
                        decl.is_pub,
                    );
                    if let Some(calls) = self.fn_may_call(module, decl.span) {
                        sym.may_call = calls;
                    }
                    sym.caps = caps;
                    sym.type_params = type_params;
                    out.symbols.push(sym);
                }
                Item::ExternFn(decl) => {
                    for p in &decl.params {
                        self.type_refs(module, &p.ty, &mut type_refs);
                    }
                    if let Some(t) = &decl.ret_ty {
                        self.type_refs(module, t, &mut type_refs);
                    }
                    let detail = format!(
                        "extern fn {}({}){}",
                        decl.name,
                        self.params_text(module, &decl.params),
                        self.ret_text(module, decl.ret_ty.as_ref())
                    );
                    let mut sym = self.symbol(
                        SymbolKind::ExternFn,
                        &decl.name,
                        detail,
                        decl.span,
                        decl.is_pub,
                    );
                    let qualified = if module == self.g.graph.root {
                        decl.name.clone()
                    } else {
                        format!("{}.{}", self.module_name(module), decl.name)
                    };
                    sym.may_call = alloc::vec![qualified];
                    out.symbols.push(sym);
                }
                Item::Test(test) => {
                    for p in &test.params {
                        self.type_refs(module, &p.ty, &mut type_refs);
                    }
                    out.tests.push(TestSymbolInfo {
                        name: test.name.clone(),
                        span: test.span,
                    });
                }
                Item::ExpectFn(decl) => {
                    for p in &decl.params {
                        self.type_refs(module, &p.ty, &mut type_refs);
                    }
                    if let Some(t) = &decl.ret_ty {
                        self.type_refs(module, t, &mut type_refs);
                    }
                    let caps = self
                        .g
                        .expect_fns
                        .iter()
                        .find(|e| e.module == module && e.decl.span == decl.span)
                        .and_then(|e| e.caps.as_ref())
                        .map(|c| c.canonical_names.clone())
                        .or_else(|| self.declared_caps(module, decl.span, decl.caps.as_ref()));
                    let detail = format!(
                        "expect pub {}fn {}({}){}{}",
                        pure_prefix(caps.as_deref()),
                        decl.name,
                        self.params_text(module, &decl.params),
                        self.ret_text(module, decl.ret_ty.as_ref()),
                        uses_suffix(caps.as_deref())
                    );
                    let mut sym =
                        self.symbol(SymbolKind::ExpectFn, &decl.name, detail, decl.span, true);
                    sym.caps = caps;
                    out.symbols.push(sym);
                }
                Item::ExpectConst(decl) => {
                    self.type_refs(module, &decl.ty, &mut type_refs);
                    let detail = format!(
                        "expect pub const {}{}: {}",
                        decl.name,
                        if decl.optional { "?" } else { "" },
                        self.type_text(module, &decl.ty)
                    );
                    out.symbols.push(self.symbol(
                        SymbolKind::ExpectConst,
                        &decl.name,
                        detail,
                        decl.span,
                        true,
                    ));
                }
                Item::Impl(decl) => {
                    for method in &decl.methods {
                        for p in &method.params {
                            self.type_refs(module, &p.ty, &mut type_refs);
                        }
                        if let Some(t) = &method.ret_ty {
                            self.type_refs(module, t, &mut type_refs);
                        }
                        let params_text = if method.self_param.is_some() {
                            if method.params.is_empty() {
                                String::from("self")
                            } else {
                                format!("self, {}", self.params_text(module, &method.params))
                            }
                        } else {
                            self.params_text(module, &method.params)
                        };
                        let caps = self.declared_caps(module, method.span, method.caps.as_ref());
                        let type_params: Vec<String> =
                            method.type_params.iter().map(|t| t.name.clone()).collect();
                        let detail = format!(
                            "{}fn {}.{}{}({params_text}){}{}",
                            pure_prefix(caps.as_deref()),
                            decl.target.name,
                            method.name,
                            generics_text(&type_params),
                            self.ret_text(module, method.ret_ty.as_ref()),
                            uses_suffix(caps.as_deref())
                        );
                        let mut sym = self.symbol(
                            SymbolKind::Function,
                            &method.name,
                            detail,
                            method.span,
                            method.is_pub,
                        );
                        sym.def_span = method.name_span;
                        if let Some(calls) = self.fn_may_call(module, method.span) {
                            sym.may_call = calls;
                        }
                        sym.caps = caps;
                        sym.type_params = type_params;
                        sym.impl_of = Some(decl.target.name.clone());
                        sym.takes_self = method.self_param.is_some();
                        out.symbols.push(sym);
                    }
                }
            }
        }
        out.refs.extend(type_refs);
    }

    /// Validated interface contracts declared in `module`.
    fn expect_contracts(&self, module: usize, out: &mut ModuleAnalysis) {
        for entry in self.g.expect_fns.iter().filter(|e| e.module == module) {
            if !entry.sig_ok {
                continue;
            }
            let decl = entry.decl;
            out.expect_exports.push(ExpectExportInfo {
                name: decl.name.clone(),
                params: decl
                    .params
                    .iter()
                    .map(|p| p.name.clone())
                    .zip(entry.sig.params.iter().cloned())
                    .collect(),
                ret: entry.sig.ret.clone(),
                uses: entry.caps.as_ref().map(|c| c.canonical_names.clone()),
                doc: doc_comment(self.text(decl.span.source), decl.span.start),
                span: decl.span,
            });
        }
        for entry in self.g.expect_consts.iter().filter(|e| e.module == module) {
            let Some(ty) = &entry.ty else {
                continue;
            };
            let decl = entry.decl;
            out.expect_consts.push(ExpectConstInfo {
                name: decl.name.clone(),
                optional: decl.optional,
                ty: ty.clone(),
                doc: doc_comment(self.text(decl.span.source), decl.span.start),
                span: decl.span,
            });
        }
    }

    fn module(&self, module: usize, bodies: &[BodyFacts]) -> Option<ModuleAnalysis> {
        let entry = self.g.graph.modules.get(module)?;
        let mut out = ModuleAnalysis {
            source_id: entry.source,
            module_name: String::from(entry.name),
            symbols: Vec::new(),
            refs: Vec::new(),
            expr_types: Vec::new(),
            tests: Vec::new(),
            imports: Vec::new(),
            expect_exports: Vec::new(),
            expect_consts: Vec::new(),
        };
        self.item_symbols(module, entry.ast, &mut out);
        self.expect_contracts(module, &mut out);

        let mut types: BTreeMap<(u32, u32), String> = BTreeMap::new();
        for body in bodies.iter().filter(|b| b.module == module) {
            for local in &body.rec.locals {
                let site = local.site.span();
                let kind = if matches!(local.site, BindSite::Param(_)) {
                    SymbolKind::Param
                } else {
                    SymbolKind::Local
                };
                let detail = local.ty.as_ref().map_or_else(
                    || local.name.clone(),
                    |t| format!("{}: {}", local.name, self.display(t)),
                );
                let text = self.text(site.source);
                out.symbols.push(SymbolInfo {
                    kind,
                    name: local.name.clone(),
                    detail,
                    doc: None,
                    def_span: narrow(text, site, &local.name),
                    full_span: site,
                    public: false,
                    may_call: Vec::new(),
                    caps: None,
                    type_params: Vec::new(),
                    impl_of: None,
                    takes_self: false,
                });
            }
            for (span, target) in &body.rec.refs {
                if let Some(info) = self.resolve_ref(*span, target) {
                    out.refs.push(info);
                }
            }
            for (span, ty) in &body.rec.expr_types {
                if span.source == entry.source {
                    types.insert((span.start, span.end), self.display(ty));
                }
            }
        }
        out.expr_types = types
            .into_iter()
            .map(|((start, end), ty)| ExprTypeInfo {
                span: Span::new(entry.source, start, end),
                ty,
            })
            .collect();
        out.refs.retain(|r| r.span.source == entry.source);
        out.refs.sort_by(|a, b| {
            (a.span.start, a.span.end, &a.target_name).cmp(&(
                b.span.start,
                b.span.end,
                &b.target_name,
            ))
        });
        out.refs.dedup();
        out.symbols.dedup();
        Some(out)
    }
}

/// Source-like text of a syntactic type (used when it does not resolve).
fn type_expr_text(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeExprKind::Named { module: None, name } => name.clone(),
        TypeExprKind::Named {
            module: Some(m),
            name,
        } => format!("{m}.{name}"),
        TypeExprKind::List(t) => format!("List<{}>", type_expr_text(t)),
        TypeExprKind::Option(t) => format!("Option<{}>", type_expr_text(t)),
        TypeExprKind::Map(k, v) => format!("Map<{}, {}>", type_expr_text(k), type_expr_text(v)),
        TypeExprKind::Result(o, e) => {
            format!("Result<{}, {}>", type_expr_text(o), type_expr_text(e))
        }
    }
}
