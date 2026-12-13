//! `textDocument/completion`: import paths, module members, enum variants, record fields and
//! built-in methods after `.`, the `of` smart constructor after a refined type alias, and
//! visible names plus keywords everywhere else (with `assume` inside `test` blocks).

use std::collections::BTreeSet;

use morrow_compiler::{ModuleAnalysis, SymbolInfo, SymbolKind};
use morrow_core::Span;

use crate::handlers::{CONTEXTUAL_KEYWORDS, KEYWORDS, snapshot, usize_of};
use crate::json::JsonValue;
use crate::server::{RpcError, Server, Snapshot};

/// Bundled standard library modules offered after `import std.` even before they are installed.
const STD_MODULES: &[&str] = &[
    "args", "bits", "cron", "crypto", "csv", "data", "diff", "duration", "encoding", "glob", "ini",
    "json", "kdl", "math", "net", "path", "rand", "regex", "semver", "size", "template", "text",
    "time", "toml", "url", "yaml",
];

const STRING_METHODS: &[&str] = &[
    "byte_len",
    "bytes",
    "char_len",
    "chars",
    "contains",
    "ends_with",
    "find",
    "is_empty",
    "lines",
    "matches_glob",
    "parse_float",
    "parse_int",
    "parse_json",
    "replace",
    "sha256",
    "slice",
    "split",
    "starts_with",
    "strip_prefix",
    "strip_suffix",
    "to_ascii_lower",
    "to_ascii_upper",
    "to_lowercase",
    "to_uppercase",
    "toggle_case",
    "trim",
];
const INT_METHODS: &[&str] = &["abs", "max", "min", "to_float", "to_string"];
const FLOAT_METHODS: &[&str] = &[
    "abs",
    "ceil",
    "floor",
    "round",
    "sqrt",
    "to_int",
    "to_string",
    "trunc",
];
const BOOL_METHODS: &[&str] = &["to_string"];
const LIST_METHODS: &[&str] = &[
    "all",
    "any",
    "chunk",
    "concat",
    "contains",
    "filter",
    "first",
    "flat_map",
    "fold",
    "get",
    "group_by",
    "is_empty",
    "join",
    "last",
    "len",
    "map",
    "pop",
    "push",
    "reverse",
    "set",
    "sha256",
    "slice",
    "sort",
    "sort_by_key",
    "to_utf8",
    "try_map",
    "unique",
];
const MAP_METHODS: &[&str] = &[
    "contains_key",
    "get",
    "insert",
    "is_empty",
    "keys",
    "len",
    "merge",
    "remove",
    "values",
];
const OPTION_METHODS: &[&str] = &[
    "and_then",
    "expect",
    "filter",
    "is_none",
    "is_some",
    "map",
    "ok_or",
    "ok_or_else",
    "or_else",
    "unwrap_or",
    "unwrap_or_else",
];
const RESULT_METHODS: &[&str] = &[
    "and_then",
    "context",
    "err",
    "expect",
    "is_err",
    "is_ok",
    "map",
    "map_err",
    "ok",
    "or_else",
    "unwrap_or",
    "unwrap_or_else",
];

const PRELUDE_VALUES: &[&str] = &["Some", "None", "Ok", "Err"];
const PRELUDE_FUNCTIONS: &[&str] = &["assert", "assert_eq"];
/// Test-only prelude functions, offered only inside `test` blocks.
const TEST_FUNCTIONS: &[(&str, &str)] = &[(
    "assume",
    "fn assume(cond: Bool) (test only: discards the generated case when false)",
)];
const BUILTIN_TYPES: &[&str] = &[
    "Bool", "Float", "Int", "List", "Map", "Option", "Result", "String", "Unit",
];

// LSP `CompletionItemKind` values.
const KIND_METHOD: u32 = 2;
const KIND_FUNCTION: u32 = 3;
const KIND_FIELD: u32 = 5;
const KIND_VARIABLE: u32 = 6;
const KIND_CLASS: u32 = 7;
const KIND_MODULE: u32 = 9;
const KIND_ENUM: u32 = 13;
const KIND_KEYWORD: u32 = 14;
const KIND_ENUM_MEMBER: u32 = 20;
const KIND_CONSTANT: u32 = 21;
const KIND_STRUCT: u32 = 22;
const KIND_TYPE_PARAMETER: u32 = 25;

const fn completion_kind(kind: SymbolKind) -> u32 {
    match kind {
        SymbolKind::Function | SymbolKind::ExternFn | SymbolKind::ExpectFn => KIND_FUNCTION,
        SymbolKind::Record => KIND_STRUCT,
        SymbolKind::Enum => KIND_ENUM,
        SymbolKind::Variant => KIND_ENUM_MEMBER,
        SymbolKind::Field => KIND_FIELD,
        SymbolKind::Const | SymbolKind::ExpectConst => KIND_CONSTANT,
        SymbolKind::TypeAlias => KIND_TYPE_PARAMETER,
        SymbolKind::Param | SymbolKind::Local => KIND_VARIABLE,
        SymbolKind::Import => KIND_MODULE,
    }
}

/// Completion items, deduplicated by label in insertion order.
#[derive(Default)]
struct Items {
    seen: BTreeSet<String>,
    items: Vec<JsonValue>,
}

impl Items {
    fn push(&mut self, label: &str, kind: u32, detail: Option<&str>) {
        if !self.seen.insert(label.to_owned()) {
            return;
        }
        let mut pairs = vec![
            ("label", JsonValue::from(label)),
            ("kind", JsonValue::from(kind)),
        ];
        if let Some(detail) = detail {
            pairs.push(("detail", JsonValue::from(detail)));
        }
        self.items.push(JsonValue::object(pairs));
    }

    fn symbol(&mut self, symbol: &SymbolInfo) {
        self.push(
            &symbol.name,
            completion_kind(symbol.kind),
            Some(&symbol.detail),
        );
    }
}

const fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The identifier ending `text`, and the text before it.
fn split_trailing_ident(text: &str) -> (&str, &str) {
    let head = text.trim_end_matches(is_ident_char);
    (head, text.get(head.len()..).unwrap_or(""))
}

fn within(inner: Span, outer: Span) -> bool {
    inner.source == outer.source && outer.start <= inner.start && inner.end <= outer.end
}

pub fn completion(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let Some(snap) = snapshot(server, params)? else {
        return Ok(JsonValue::Null);
    };
    let off = params
        .get("position")
        .and_then(|p| snap.offset_of(p))
        .ok_or_else(|| RpcError::invalid_params("missing or invalid position"))?;
    let before = snap.text().get(..off).unwrap_or("");
    let (head, _partial) = split_trailing_ident(before);
    let mut items = Items::default();
    if import_completion(snap, head, &mut items) {
        // Import paths only.
    } else if let Some(qualifier) = head.strip_suffix("::") {
        enum_variants(snap, qualifier, &mut items);
    } else if let Some(receiver) = head.strip_suffix('.') {
        if let Some(module) = snap.module() {
            dot_completion(snap, module, receiver, &mut items);
        }
    } else {
        general(snap, off, &mut items);
    }
    Ok(JsonValue::object([
        ("isIncomplete", JsonValue::Bool(false)),
        ("items", JsonValue::Array(items.items)),
    ]))
}

/// Complete the module path of an `import` line. Returns whether the cursor is on one.
fn import_completion(snap: &Snapshot, head: &str, items: &mut Items) -> bool {
    let line = head.rsplit('\n').next().unwrap_or("").trim_start();
    let Some(rest) = line.strip_prefix("import") else {
        return false;
    };
    if !rest.starts_with([' ', '\t']) {
        return false;
    }
    let path = rest.trim_start();
    if path.contains(char::is_whitespace) {
        // Past the module path (`import a as b`).
        return true;
    }
    let mut candidates: BTreeSet<String> = STD_MODULES.iter().map(|m| format!("std.{m}")).collect();
    candidates.extend(
        morrow_std::MODULES
            .iter()
            .map(|(name, _)| (*name).to_owned()),
    );
    candidates.extend(
        snap.sources
            .files()
            .iter()
            .filter(|f| f.id != snap.root_id)
            .map(|f| f.name.clone()),
    );
    for name in &candidates {
        let Some(tail) = name.strip_prefix(path) else {
            continue;
        };
        let segment = tail.split('.').next().unwrap_or("");
        if segment.is_empty() {
            continue;
        }
        let complete = segment.len() == tail.len();
        let detail = complete.then_some(name.as_str());
        items.push(segment, KIND_MODULE, detail);
    }
    true
}

/// Module analysis bound to import `binding` in the document, if any.
fn imported<'a>(snap: &'a Snapshot, binding: &str) -> Option<&'a ModuleAnalysis> {
    let import = snap
        .module()?
        .imports
        .iter()
        .find(|i| i.binding_name == binding)?;
    snap.module_by_name(&import.module_name)
}

/// Find a top-level symbol of `kind` named `name`, preferring `preferred`.
fn find_type<'a>(
    snap: &'a Snapshot,
    preferred: Option<&'a ModuleAnalysis>,
    kind: SymbolKind,
    name: &str,
) -> Option<(&'a ModuleAnalysis, &'a SymbolInfo)> {
    let lookup = |m: &'a ModuleAnalysis| {
        m.symbols
            .iter()
            .find(|s| s.kind == kind && s.name == name)
            .map(|s| (m, s))
    };
    preferred
        .and_then(lookup)
        .or_else(|| snap.analysis.modules.iter().find_map(lookup))
}

/// Children of kind `kind` declared inside `parent`.
fn members(module: &ModuleAnalysis, parent: &SymbolInfo, kind: SymbolKind, items: &mut Items) {
    for child in module
        .symbols
        .iter()
        .filter(|c| c.kind == kind && within(c.full_span, parent.full_span))
    {
        items.symbol(child);
    }
}

/// Variants after `Enum::` or `mod.Enum::`.
fn enum_variants(snap: &Snapshot, qualifier: &str, items: &mut Items) {
    let chain_start = qualifier
        .trim_end_matches(|c: char| is_ident_char(c) || c == '.')
        .len();
    let chain = qualifier.get(chain_start..).unwrap_or("");
    let (module, name) = match chain.rsplit_once('.') {
        Some((binding, name)) => (imported(snap, binding), name),
        None => (snap.module(), chain),
    };
    if let Some((m, decl)) = find_type(snap, module, SymbolKind::Enum, name) {
        members(m, decl, SymbolKind::Variant, items);
    }
}

/// Members after `receiver.`: module items, record fields, or built-in methods.
fn dot_completion(snap: &Snapshot, module: &ModuleAnalysis, receiver: &str, items: &mut Items) {
    let receiver = receiver.trim_end();
    let (before_ident, ident) = split_trailing_ident(receiver);
    if !ident.is_empty() && refined_alias_receiver(snap, module, before_ident, ident, items) {
        return;
    }
    if !ident.is_empty()
        && !before_ident.ends_with('.')
        && let Some(target) = imported(snap, ident)
    {
        for symbol in target.symbols.iter().filter(|s| {
            s.public
                && s.impl_of.is_none()
                && matches!(
                    s.kind,
                    SymbolKind::Function
                        | SymbolKind::ExternFn
                        | SymbolKind::Record
                        | SymbolKind::Enum
                        | SymbolKind::Const
                        | SymbolKind::TypeAlias
                )
        }) {
            items.symbol(symbol);
        }
        return;
    }
    if !ident.is_empty()
        && !before_ident.ends_with('.')
        && type_receiver(snap, module, ident, items)
    {
        return;
    }
    let end = receiver.len();
    let ty = module
        .expr_types
        .iter()
        .filter(|t| usize_of(t.span.end) == end)
        .max_by_key(|t| t.span.end.saturating_sub(t.span.start))
        .map(|t| t.ty.as_str())
        .or_else(|| {
            module
                .symbols
                .iter()
                .rfind(|s| {
                    matches!(s.kind, SymbolKind::Local | SymbolKind::Param)
                        && s.name == ident
                        && usize_of(s.def_span.end) <= end
                })
                .and_then(|s| s.detail.split_once(": ").map(|(_, t)| t))
        });
    if let Some(ty) = ty {
        type_members(snap, module, ty, items);
    }
}

/// Whether the type alias `symbol` declared in `module` has a `where` refinement.
///
/// The alias symbol's span covers the whole declaration, refinement included, so the clause
/// is found as the contextual keyword `where` after the `=`.
fn is_refined_alias(snap: &Snapshot, module: &ModuleAnalysis, symbol: &SymbolInfo) -> bool {
    let decl = snap
        .source_text(module.source_id)
        .get(usize_of(symbol.full_span.start)..usize_of(symbol.full_span.end))
        .unwrap_or("");
    let Some((_, rhs)) = decl.split_once('=') else {
        return false;
    };
    rhs.split(|c: char| !is_ident_char(c))
        .any(|word| word == "where")
}

/// The refined type alias `name` visible in `module`: declared there, selectively imported,
/// or (with `binding`) a public alias of the module imported as `binding`.
fn find_refined_alias<'a>(
    snap: &'a Snapshot,
    module: &'a ModuleAnalysis,
    binding: Option<&str>,
    name: &str,
) -> Option<(&'a ModuleAnalysis, &'a SymbolInfo)> {
    let alias_in = |m: &'a ModuleAnalysis, public_only: bool| {
        m.symbols
            .iter()
            .find(|s| {
                s.kind == SymbolKind::TypeAlias && s.name == name && (s.public || !public_only)
            })
            .map(|s| (m, s))
    };
    let found = binding.map_or_else(
        || {
            alias_in(module, false).or_else(|| {
                module
                    .imports
                    .iter()
                    .filter(|i| i.items.iter().any(|n| n == name))
                    .find_map(|i| snap.module_by_name(&i.module_name))
                    .and_then(|m| alias_in(m, true))
            })
        },
        |binding| imported(snap, binding).and_then(|m| alias_in(m, true)),
    )?;
    is_refined_alias(snap, found.0, found.1).then_some(found)
}

/// The `of` smart constructor after `Alias.` or `mod.Alias.`, where `Alias` is a refined
/// type alias. Returns whether `ident` named one (and is not shadowed by a local binding).
fn refined_alias_receiver(
    snap: &Snapshot,
    module: &ModuleAnalysis,
    before_ident: &str,
    ident: &str,
    items: &mut Items,
) -> bool {
    let binding = if let Some(prefix) = before_ident.strip_suffix('.') {
        let (before, binding) = split_trailing_ident(prefix);
        if binding.is_empty() || before.ends_with('.') {
            return false;
        }
        Some(binding)
    } else {
        let shadowed = module
            .symbols
            .iter()
            .any(|s| matches!(s.kind, SymbolKind::Local | SymbolKind::Param) && s.name == ident);
        if shadowed {
            return false;
        }
        None
    };
    let Some((_, alias)) = find_refined_alias(snap, module, binding, ident) else {
        return false;
    };
    let base = alias
        .detail
        .split_once(" = ")
        .map_or("_", |(_, base)| base.trim());
    let detail = format!("fn of(value: {base}) -> Option<{ident}>");
    items.push("of", KIND_FUNCTION, Some(&detail));
    true
}

/// `impl` methods of the user type `name` (only those taking `self` when `self_only`).
fn impl_members(
    snap: &Snapshot,
    module: &ModuleAnalysis,
    name: &str,
    self_only: bool,
    items: &mut Items,
) {
    let owner = find_type(snap, Some(module), SymbolKind::Record, name)
        .or_else(|| find_type(snap, Some(module), SymbolKind::Enum, name));
    let Some((owner, _)) = owner else {
        return;
    };
    for method in owner.symbols.iter().filter(|s| {
        s.kind == SymbolKind::Function
            && s.impl_of.as_deref() == Some(name)
            && (!self_only || s.takes_self)
            && (s.public || owner.source_id == module.source_id)
    }) {
        items.push(&method.name, KIND_METHOD, Some(&method.detail));
    }
}

/// Associated functions and methods after `TypeName.`. Returns whether `ident` names a
/// user record or enum (and is not shadowed by a local binding).
fn type_receiver(snap: &Snapshot, module: &ModuleAnalysis, ident: &str, items: &mut Items) -> bool {
    let shadowed = module
        .symbols
        .iter()
        .any(|s| matches!(s.kind, SymbolKind::Local | SymbolKind::Param) && s.name == ident);
    let is_type = module
        .symbols
        .iter()
        .any(|s| matches!(s.kind, SymbolKind::Record | SymbolKind::Enum) && s.name == ident)
        || module
            .imports
            .iter()
            .any(|i| i.items.iter().any(|n| n == ident));
    if shadowed || !is_type {
        return false;
    }
    impl_members(snap, module, ident, false, items);
    true
}

/// Fields and built-in methods of a value of type `ty`.
fn type_members(snap: &Snapshot, module: &ModuleAnalysis, ty: &str, items: &mut Items) {
    let base = ty.split('<').next().unwrap_or("").trim();
    let methods: &[&str] = match base {
        "String" => STRING_METHODS,
        "Int" => INT_METHODS,
        "Float" => FLOAT_METHODS,
        "Bool" => BOOL_METHODS,
        "List" => LIST_METHODS,
        "Map" => MAP_METHODS,
        "Option" => OPTION_METHODS,
        "Result" => RESULT_METHODS,
        _ => {
            let name = base.rsplit('.').next().unwrap_or(base);
            if let Some((m, decl)) = find_type(snap, Some(module), SymbolKind::Record, name) {
                members(m, decl, SymbolKind::Field, items);
            }
            impl_members(snap, module, name, true, items);
            &[]
        }
    };
    let detail = format!("{base} method");
    for method in methods {
        items.push(method, KIND_METHOD, Some(&detail));
    }
}

/// Names bound by selective imports (`import m { A, b }`), with their definitions' details.
fn selective_items(snap: &Snapshot, module: &ModuleAnalysis, items: &mut Items) {
    for import in &module.imports {
        let target = snap.module_by_name(&import.module_name);
        for name in &import.items {
            let symbol = target.and_then(|m| {
                m.symbols
                    .iter()
                    .find(|s| s.public && s.impl_of.is_none() && s.name == *name)
            });
            match symbol {
                Some(symbol) => items.symbol(symbol),
                None => items.push(name, KIND_VARIABLE, Some(&import.module_name)),
            }
        }
    }
}

/// Visible names, prelude items, built-in types, and keywords.
fn general(snap: &Snapshot, off: usize, items: &mut Items) {
    let mut in_test = false;
    if let Some(module) = snap.module() {
        in_test = module
            .tests
            .iter()
            .any(|t| usize_of(t.span.start) <= off && off <= usize_of(t.span.end));
        let enclosing: Vec<Span> = module
            .symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Function)
            .map(|s| s.full_span)
            .chain(module.tests.iter().map(|t| t.span))
            .filter(|span| usize_of(span.start) <= off && off <= usize_of(span.end))
            .collect();
        let mut locals: Vec<&SymbolInfo> = module
            .symbols
            .iter()
            .filter(|s| {
                matches!(s.kind, SymbolKind::Local | SymbolKind::Param)
                    && usize_of(s.def_span.end) <= off
                    && enclosing.iter().any(|e| within(s.def_span, *e))
            })
            .collect();
        // Innermost (latest) bindings first so shadowing picks the visible one.
        locals.reverse();
        for local in locals {
            items.symbol(local);
        }
        for symbol in module.symbols.iter().filter(|s| {
            s.impl_of.is_none()
                && matches!(
                    s.kind,
                    SymbolKind::Function
                        | SymbolKind::ExternFn
                        | SymbolKind::Record
                        | SymbolKind::Enum
                        | SymbolKind::Const
                        | SymbolKind::TypeAlias
                        | SymbolKind::Import
                )
        }) {
            items.symbol(symbol);
        }
        selective_items(snap, module, items);
    }
    for value in PRELUDE_VALUES {
        items.push(value, KIND_ENUM_MEMBER, Some("prelude"));
    }
    for func in PRELUDE_FUNCTIONS {
        items.push(func, KIND_FUNCTION, Some("prelude"));
    }
    if in_test {
        for (func, detail) in TEST_FUNCTIONS {
            items.push(func, KIND_FUNCTION, Some(detail));
        }
    }
    for ty in BUILTIN_TYPES {
        items.push(ty, KIND_CLASS, Some("built-in type"));
    }
    for keyword in KEYWORDS.iter().chain(CONTEXTUAL_KEYWORDS) {
        items.push(keyword, KIND_KEYWORD, None);
    }
}
