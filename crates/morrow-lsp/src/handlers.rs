//! Request handlers: diagnostics, hover, navigation, rename, symbols, actions, lenses, hints,
//! and formatting.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use morrow::profile::format_bytes;
use morrow::{TestCaseResult, TestReport};
use morrow_compiler::{ModuleAnalysis, RefInfo, SymbolInfo, SymbolKind, TestSymbolInfo};
use morrow_core::{Applicability, Diagnostic, Severity, Span};

use crate::json::JsonValue;
use crate::pos;
use crate::server::{RpcError, Server, Snapshot, codes};

/// Morrow keywords (including contextual ones) that cannot be used as names.
pub const KEYWORDS: &[&str] = &[
    "import", "as", "pub", "const", "record", "enum", "fn", "extern", "let", "mut", "if", "else",
    "match", "for", "in", "while", "break", "continue", "return", "true", "false", "test", "mock",
    "type", "impl", "self",
];

/// Contextual keywords: reserved only in their position (`pure fn`, `uses [...]`,
/// `type T = U where ...`, `fn f() requires ... ensures ...`, `patch P for R`), so they stay
/// valid identifiers but are still offered as completions.
pub const CONTEXTUAL_KEYWORDS: &[&str] = &["pure", "uses", "where", "requires", "ensures", "patch"];

/// Whether `name` is a valid, non-keyword Morrow identifier.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&name)
}

pub fn usize_of(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

const fn span_len(span: Span) -> u32 {
    span.end.saturating_sub(span.start)
}

/// Whether byte offset `off` lies in `span`, counting the position just past its end.
fn touches(span: Span, off: usize) -> bool {
    usize_of(span.start) <= off && off <= usize_of(span.end)
}

/// Whether `inner` lies within `outer`.
fn within(inner: Span, outer: Span) -> bool {
    inner.source == outer.source && outer.start <= inner.start && inner.end <= outer.end
}

/// The document URI named by `params.textDocument.uri`.
pub fn uri_param(params: &JsonValue) -> Result<&str, RpcError> {
    params
        .path(&["textDocument", "uri"])
        .and_then(JsonValue::as_str)
        .ok_or_else(|| RpcError::invalid_params("missing textDocument.uri"))
}

/// The snapshot of the requested document, if it is open.
pub fn snapshot<'a>(
    server: &'a Server,
    params: &JsonValue,
) -> Result<Option<&'a Snapshot>, RpcError> {
    let uri = uri_param(params)?;
    Ok(server.snapshots.get(uri))
}

/// Snapshot, module index, and cursor byte offset for a positional request.
fn at_cursor<'a>(
    server: &'a Server,
    params: &JsonValue,
) -> Result<Option<(&'a Snapshot, &'a ModuleAnalysis, usize)>, RpcError> {
    let Some(snap) = snapshot(server, params)? else {
        return Ok(None);
    };
    let off = params
        .get("position")
        .and_then(|p| snap.offset_of(p))
        .ok_or_else(|| RpcError::invalid_params("missing or invalid position"))?;
    Ok(snap.module().map(|m| (snap, m, off)))
}

/// The resolved name under the cursor.
#[derive(Debug, Clone, Copy)]
pub enum Hit<'a> {
    Ref(&'a RefInfo),
    Def(&'a SymbolInfo),
}

impl<'a> Hit<'a> {
    /// Span of the name at the cursor.
    pub const fn span(self) -> Span {
        match self {
            Self::Ref(r) => r.span,
            Self::Def(s) => s.def_span,
        }
    }

    /// Definition span of the named symbol (the key shared by all its references).
    pub const fn target(self) -> Span {
        match self {
            Self::Ref(r) => r.target_span,
            Self::Def(s) => s.def_span,
        }
    }

    pub const fn kind(self) -> SymbolKind {
        match self {
            Self::Ref(r) => r.kind,
            Self::Def(s) => s.kind,
        }
    }

    /// Name of the symbol.
    pub fn name(self) -> &'a str {
        match self {
            Self::Ref(r) => &r.target_name,
            Self::Def(s) => &s.name,
        }
    }
}

/// The innermost reference or definition name touching byte `off`.
///
/// Empty spans mark compiler-generated code (such as a lowered `patch`), so they never hit.
pub fn hit_at(module: &ModuleAnalysis, off: usize) -> Option<Hit<'_>> {
    let by_ref = module
        .refs
        .iter()
        .filter(|r| span_len(r.span) > 0 && touches(r.span, off))
        .min_by_key(|r| span_len(r.span));
    if let Some(r) = by_ref {
        return Some(Hit::Ref(r));
    }
    module
        .symbols
        .iter()
        .filter(|s| span_len(s.def_span) > 0 && touches(s.def_span, off))
        .min_by_key(|s| span_len(s.def_span))
        .map(Hit::Def)
}

// ----- diagnostics ---------------------------------------------------------------------------

/// LSP diagnostic for `d`, placed at `at` (for diagnostics from other modules) or its span.
fn diagnostic_json(snap: &Snapshot, d: &Diagnostic, at: Option<(Span, &str)>) -> JsonValue {
    let mut message = d.message.clone();
    for note in &d.notes {
        message.push_str("\nnote: ");
        message.push_str(note);
    }
    if let Some(hint) = &d.hint {
        message.push_str("\nhelp: ");
        message.push_str(hint);
    }
    let range = match at {
        Some((span, module)) => {
            message = format!("in module `{module}`: {message}");
            snap.range(span)
        }
        None => snap.range(d.span),
    };
    let severity: u32 = match d.severity {
        Severity::Error => 1,
        Severity::Warning => 2,
    };
    let related: Vec<JsonValue> = d
        .labels
        .iter()
        .filter_map(|label| {
            Some(JsonValue::object([
                ("location", snap.location(label.span)?),
                ("message", JsonValue::from(label.message.as_str())),
            ]))
        })
        .collect();
    let mut pairs = vec![
        ("range", range),
        ("severity", JsonValue::from(severity)),
        ("code", JsonValue::from(d.code)),
        ("source", JsonValue::from("morrow")),
        ("message", JsonValue::from(message)),
    ];
    if !related.is_empty() {
        pairs.push(("relatedInformation", JsonValue::Array(related)));
    }
    JsonValue::object(pairs)
}

/// Byte offset just before the `{` opening a test body (or the end of its first line).
fn header_span(text: &str, span: Span) -> Span {
    let start = usize_of(span.start);
    let region = text.get(start..usize_of(span.end)).unwrap_or("");
    let cut = region.find(['{', '\n']).unwrap_or(region.len());
    let head = region.get(..cut).unwrap_or("").trim_end();
    let len = u32::try_from(head.len()).unwrap_or(0);
    Span::new(span.source, span.start, span.start.saturating_add(len))
}

/// Byte offset of 1-based `line` and scalar `col` in `text`.
fn line_col_offset(text: &str, line: u32, col: u32) -> usize {
    let mut current = 1u32;
    let mut line_start = 0usize;
    if line > 1 {
        for (idx, b) in text.bytes().enumerate() {
            if b == b'\n' {
                current = current.saturating_add(1);
                if current == line {
                    line_start = idx.saturating_add(1);
                    break;
                }
            }
        }
        if current != line {
            return text.len();
        }
    }
    let rest = text.get(line_start..).unwrap_or("");
    let skip = usize_of(col.saturating_sub(1));
    let within_line = rest
        .char_indices()
        .take_while(|(_, c)| *c != '\n')
        .nth(skip)
        .map_or_else(|| rest.find('\n').unwrap_or(rest.len()), |(i, _)| i);
    line_start.saturating_add(within_line)
}

/// Pair every test declared in `module` with its result in `report`, in declaration order.
pub fn test_results<'a>(
    module: &'a ModuleAnalysis,
    report: Option<&'a TestReport>,
) -> Vec<(&'a TestSymbolInfo, Option<&'a TestCaseResult>)> {
    let mut used = vec![false; report.map_or(0, |r| r.results.len())];
    module
        .tests
        .iter()
        .map(|test| {
            let result = report.and_then(|r| {
                let idx =
                    r.results.iter().enumerate().position(|(i, res)| {
                        used.get(i) == Some(&false) && res.name == test.name
                    })?;
                if let Some(slot) = used.get_mut(idx) {
                    *slot = true;
                }
                r.results.get(idx)
            });
            (test, result)
        })
        .collect()
}

/// Error diagnostics for every failed test of the last in-process run.
fn test_failures(snap: &Snapshot) -> Vec<JsonValue> {
    let Some(module) = snap.module() else {
        return Vec::new();
    };
    let text = snap.text();
    let mut out = Vec::new();
    for (test, result) in test_results(module, snap.tests.as_ref()) {
        let Some(trap) = result.filter(|r| !r.passed).and_then(|r| r.trap.as_ref()) else {
            continue;
        };
        let header = header_span(text, test.span);
        let counterexample = result
            .and_then(|r| r.fuzz.as_ref())
            .and_then(|f| f.failure.as_ref())
            .map_or_else(String::new, |failure| {
                format!(
                    "\ncounterexample (seed {}, case {}): {}",
                    failure.seed, failure.case_index, failure.minimized_json
                )
            });
        let message = format!(
            "test \"{}\" failed: {}: {}{counterexample}\nhelp: {}",
            test.name,
            trap.kind.as_str(),
            trap.message,
            trap.kind.help()
        );
        let mut pairs = vec![
            ("range", snap.range(header)),
            ("severity", JsonValue::from(1_u32)),
            ("code", JsonValue::from(trap.kind.as_str())),
            ("source", JsonValue::from("morrow test")),
            ("message", JsonValue::from(message)),
        ];
        if let Some(frame) = trap
            .frames
            .iter()
            .find(|f| f.module.as_deref() == Some(snap.root.as_str()) && f.line > 0)
        {
            let at = line_col_offset(text, frame.line, frame.col);
            let end = text
                .get(at..)
                .and_then(|rest| rest.find('\n'))
                .map_or(text.len(), |i| at.saturating_add(i));
            pairs.push((
                "relatedInformation",
                JsonValue::Array(vec![JsonValue::object([
                    (
                        "location",
                        JsonValue::object([
                            ("uri", JsonValue::from(snap.uri.as_str())),
                            ("range", pos::range(text, at, end, snap.encoding)),
                        ]),
                    ),
                    (
                        "message",
                        JsonValue::from(format!("trapped in `{}` here", frame.func_name)),
                    ),
                ])]),
            ));
        }
        out.push(JsonValue::object(pairs));
    }
    out
}

/// Every diagnostic to publish for the snapshot's document.
pub fn publish_diagnostics(snap: &Snapshot) -> Vec<JsonValue> {
    let mut out = Vec::new();
    let imports = snap.module().map_or(&[][..], |m| m.imports.as_slice());
    for d in &snap.analysis.diagnostics {
        let other = snap
            .sources
            .get_by_id(d.span.source)
            .filter(|f| f.id != snap.root_id);
        match other {
            None => out.push(diagnostic_json(snap, d, None)),
            Some(file) => {
                // Surface errors inside imported modules on the import that pulls them in.
                if let Some(import) = imports.iter().find(|i| i.module_name == file.name) {
                    out.push(diagnostic_json(
                        snap,
                        d,
                        Some((import.span, file.name.as_str())),
                    ));
                }
            }
        }
    }
    out.extend(test_failures(snap));
    out
}

// ----- hover ---------------------------------------------------------------------------------

fn code_list(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|c| format!("`{c}`")).collect();
    quoted.join(", ")
}

/// Static capability line for a function or extern.
pub fn capability_line(symbol: &SymbolInfo) -> String {
    if symbol.may_call.is_empty() {
        String::from("*Purity:* pure (no host calls)")
    } else {
        format!("*May call:* {}", code_list(&symbol.may_call))
    }
}

/// Declared capability ceiling compared with the externs the function can actually reach.
pub fn capability_section(symbol: &SymbolInfo) -> String {
    let Some(ceiling) = &symbol.caps else {
        return capability_line(symbol);
    };
    let declared = if ceiling.is_empty() {
        String::from("*Declared:* `pure` (no host calls allowed)")
    } else {
        format!("*Declared:* `uses [{}]`", ceiling.join(", "))
    };
    if symbol.kind == SymbolKind::ExpectFn {
        return format!("{declared}\n\nThe guest export must stay within this ceiling.");
    }
    let outside: Vec<String> = symbol
        .may_call
        .iter()
        .filter(|c| !ceiling.contains(c))
        .cloned()
        .collect();
    let reach = if symbol.may_call.is_empty() {
        String::from("*Reaches:* no host calls")
    } else {
        format!("*Reaches:* {}", code_list(&symbol.may_call))
    };
    let verdict = if outside.is_empty() {
        let unused: Vec<String> = ceiling
            .iter()
            .filter(|c| !symbol.may_call.contains(c))
            .cloned()
            .collect();
        if unused.is_empty() {
            String::from("✓ within the declared ceiling")
        } else {
            format!(
                "✓ within the declared ceiling (declared but unused: {})",
                code_list(&unused)
            )
        }
    } else {
        format!("✗ exceeds the declared ceiling: {}", code_list(&outside))
    };
    format!("{declared}  \n{reach}  \n{verdict}")
}

fn symbol_markdown(symbol: &SymbolInfo) -> String {
    let mut md = format!("```morrow\n{}\n```", symbol.detail);
    if let Some(doc) = &symbol.doc {
        md.push_str("\n\n");
        md.push_str(doc);
    }
    if let Some(target) = &symbol.impl_of {
        md.push_str("\n\n");
        if symbol.takes_self {
            let _ = write!(
                md,
                "*Method of* `{target}` (call as `value.{}(...)`)",
                symbol.name
            );
        } else {
            let _ = write!(
                md,
                "*Associated function of* `{target}` (call as `{target}.{}(...)`)",
                symbol.name
            );
        }
    }
    if !symbol.type_params.is_empty() {
        md.push_str("\n\n");
        let _ = write!(
            md,
            "*Generic over* {}: specialized per concrete type at compile time",
            code_list(&symbol.type_params)
        );
    }
    if matches!(
        symbol.kind,
        SymbolKind::Function | SymbolKind::ExternFn | SymbolKind::ExpectFn
    ) {
        md.push_str("\n\n");
        md.push_str(&capability_section(symbol));
    }
    md
}

fn hover_json(markdown: String, range: JsonValue) -> JsonValue {
    JsonValue::object([
        (
            "contents",
            JsonValue::object([
                ("kind", JsonValue::from("markdown")),
                ("value", JsonValue::from(markdown)),
            ]),
        ),
        ("range", range),
    ])
}

pub fn hover(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let Some((snap, module, off)) = at_cursor(server, params)? else {
        return Ok(JsonValue::Null);
    };
    if let Some(hit) = hit_at(module, off) {
        let markdown = match hit {
            Hit::Ref(r) => snap
                .symbol_defined_at(&r.target_module, r.target_span)
                .map_or_else(
                    || {
                        format!(
                            "```morrow\n{} {}\n```",
                            r.kind.as_str().replace('_', " "),
                            r.target_name
                        )
                    },
                    symbol_markdown,
                ),
            Hit::Def(s) => symbol_markdown(s),
        };
        return Ok(hover_json(markdown, snap.range(hit.span())));
    }
    let ty = module
        .expr_types
        .iter()
        .filter(|t| touches(t.span, off))
        .min_by_key(|t| span_len(t.span));
    Ok(ty.map_or(JsonValue::Null, |t| {
        hover_json(format!("```morrow\n{}\n```", t.ty), snap.range(t.span))
    }))
}

// ----- navigation ----------------------------------------------------------------------------

pub fn definition(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let Some((snap, module, off)) = at_cursor(server, params)? else {
        return Ok(JsonValue::Null);
    };
    Ok(hit_at(module, off)
        .and_then(|hit| snap.location(hit.target()))
        .unwrap_or_default())
}

/// Spans of every reference to the symbol defined at `target`, across all analyzed modules.
fn reference_spans(snap: &Snapshot, target: Span) -> Vec<Span> {
    let mut spans: Vec<Span> = snap
        .analysis
        .modules
        .iter()
        .flat_map(|m| m.refs.iter())
        .filter(|r| r.target_span == target)
        .map(|r| r.span)
        .collect();
    spans.sort();
    spans.dedup();
    spans
}

/// Source text covered by `span`, if it is in range.
fn span_text(snap: &Snapshot, span: Span) -> Option<&str> {
    snap.source_text(span.source)
        .get(usize_of(span.start)..usize_of(span.end))
}

pub fn references(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let Some((snap, module, off)) = at_cursor(server, params)? else {
        return Ok(JsonValue::Null);
    };
    let Some(hit) = hit_at(module, off) else {
        return Ok(JsonValue::Array(Vec::new()));
    };
    let target = hit.target();
    let include_decl = params
        .path(&["context", "includeDeclaration"])
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let mut spans = Vec::new();
    if include_decl {
        spans.push(target);
    }
    spans.extend(
        reference_spans(snap, target)
            .into_iter()
            .filter(|s| *s != target && span_len(*s) > 0),
    );
    Ok(JsonValue::Array(
        spans.into_iter().filter_map(|s| snap.location(s)).collect(),
    ))
}

/// The renameable hit at the cursor, or an error explaining why it cannot be renamed.
fn rename_target<'a>(
    snap: &'a Snapshot,
    module: &'a ModuleAnalysis,
    off: usize,
) -> Result<Hit<'a>, RpcError> {
    let hit = hit_at(module, off)
        .ok_or_else(|| RpcError::new(codes::REQUEST_FAILED, "no symbol at the cursor"))?;
    let target = hit.target();
    if snap.is_std(target.source) {
        return Err(RpcError::new(
            codes::REQUEST_FAILED,
            "standard library symbols cannot be renamed",
        ));
    }
    if hit.kind() == SymbolKind::Import {
        return Err(RpcError::new(
            codes::REQUEST_FAILED,
            "rename an import by editing its `as` alias",
        ));
    }
    if snap.uri_of(target.source).is_none() {
        return Err(RpcError::new(
            codes::REQUEST_FAILED,
            "the definition is not in a file",
        ));
    }
    Ok(hit)
}

pub fn prepare_rename(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let Some((snap, module, off)) = at_cursor(server, params)? else {
        return Ok(JsonValue::Null);
    };
    let hit = rename_target(snap, module, off)?;
    Ok(JsonValue::object([
        ("range", snap.range(hit.span())),
        ("placeholder", JsonValue::from(hit.name())),
    ]))
}

pub fn rename(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let new_name = params
        .get("newName")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| RpcError::invalid_params("missing newName"))?;
    if !is_identifier(new_name) {
        return Err(RpcError::invalid_params(format!(
            "`{new_name}` is not a valid Morrow identifier"
        )));
    }
    let Some((snap, module, off)) = at_cursor(server, params)? else {
        return Ok(JsonValue::Null);
    };
    let hit = rename_target(snap, module, off)?;
    let (target, old_name) = (hit.target(), hit.name());
    let mut spans = reference_spans(snap, target);
    spans.push(target);
    spans.sort();
    spans.dedup();
    // Generated code (a lowered `patch`) may reference a symbol from a span that does not
    // spell its name; only rewrite spans that do.
    spans.retain(|span| span_text(snap, *span) == Some(old_name));
    let mut changes: BTreeMap<String, JsonValue> = BTreeMap::new();
    for span in spans {
        let Some(uri) = snap.uri_of(span.source) else {
            continue;
        };
        let edit = JsonValue::object([
            ("range", snap.range(span)),
            ("newText", JsonValue::from(new_name)),
        ]);
        let entry = changes
            .entry(uri.to_owned())
            .or_insert_with(|| JsonValue::Array(Vec::new()));
        if let JsonValue::Array(edits) = entry {
            edits.push(edit);
        }
    }
    Ok(JsonValue::object([("changes", JsonValue::Object(changes))]))
}

// ----- document symbols ----------------------------------------------------------------------

/// LSP `SymbolKind` number for a Morrow symbol kind.
const fn lsp_symbol_kind(kind: SymbolKind) -> u32 {
    match kind {
        SymbolKind::Function | SymbolKind::ExternFn | SymbolKind::ExpectFn => 12,
        SymbolKind::Record => 23,
        SymbolKind::Enum => 10,
        SymbolKind::Variant => 22,
        SymbolKind::Field => 8,
        SymbolKind::Const | SymbolKind::ExpectConst => 14,
        SymbolKind::TypeAlias => 26,
        SymbolKind::Param | SymbolKind::Local => 13,
        SymbolKind::Import => 2,
    }
}

/// Whether a record's `detail` (`record R { a: Int, b: T }`) lists the member `member`
/// (`a: Int`). A lowered `patch` mirrors its target's field spans, so containment alone would
/// also list the patch's fields under the target record.
fn lists_member(detail: &str, member: &str) -> bool {
    detail.match_indices(member).any(|(at, _)| {
        let before = detail.get(..at).unwrap_or_default();
        let after = detail
            .get(at.saturating_add(member.len())..)
            .unwrap_or_default();
        (before.ends_with("{ ") || before.ends_with(", "))
            && (after.starts_with(", ") || after.starts_with(" }"))
    })
}

fn document_symbol(
    snap: &Snapshot,
    symbol: &SymbolInfo,
    children: Vec<JsonValue>,
) -> (u32, JsonValue) {
    let mut pairs = vec![
        ("name", JsonValue::from(symbol.name.as_str())),
        ("detail", JsonValue::from(symbol.detail.as_str())),
        ("kind", JsonValue::from(lsp_symbol_kind(symbol.kind))),
        ("range", snap.range(symbol.full_span)),
        ("selectionRange", snap.range(symbol.def_span)),
    ];
    if !children.is_empty() {
        pairs.push(("children", JsonValue::Array(children)));
    }
    (symbol.full_span.start, JsonValue::object(pairs))
}

pub fn document_symbols(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let Some(snap) = snapshot(server, params)? else {
        return Ok(JsonValue::Null);
    };
    let Some(module) = snap.module() else {
        return Ok(JsonValue::Array(Vec::new()));
    };
    let mut items: Vec<(u32, JsonValue)> = Vec::new();
    for symbol in &module.symbols {
        let child_kind = match symbol.kind {
            SymbolKind::Record => Some(SymbolKind::Field),
            SymbolKind::Enum => Some(SymbolKind::Variant),
            SymbolKind::Function
            | SymbolKind::ExternFn
            | SymbolKind::Const
            | SymbolKind::TypeAlias
            | SymbolKind::Import
            | SymbolKind::ExpectFn
            | SymbolKind::ExpectConst => None,
            SymbolKind::Variant | SymbolKind::Field | SymbolKind::Param | SymbolKind::Local => {
                continue;
            }
        };
        let children: Vec<JsonValue> = child_kind.map_or_else(Vec::new, |kind| {
            module
                .symbols
                .iter()
                .filter(|c| {
                    c.kind == kind
                        && within(c.full_span, symbol.full_span)
                        && (kind != SymbolKind::Field || lists_member(&symbol.detail, &c.detail))
                })
                .map(|c| document_symbol(snap, c, Vec::new()).1)
                .collect()
        });
        items.push(document_symbol(snap, symbol, children));
    }
    for test in &module.tests {
        let header = header_span(snap.text(), test.span);
        items.push((
            test.span.start,
            JsonValue::object([
                ("name", JsonValue::from(format!("test \"{}\"", test.name))),
                ("detail", JsonValue::from("test")),
                ("kind", JsonValue::from(6_u32)),
                ("range", snap.range(test.span)),
                ("selectionRange", snap.range(header)),
            ]),
        ));
    }
    items.sort_by_key(|(start, _)| *start);
    Ok(JsonValue::Array(
        items.into_iter().map(|(_, v)| v).collect(),
    ))
}

// ----- code actions --------------------------------------------------------------------------

pub fn code_actions(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let Some(snap) = snapshot(server, params)? else {
        return Ok(JsonValue::Array(Vec::new()));
    };
    let (start, end) = params
        .get("range")
        .and_then(|r| pos::offsets(snap.text(), r, snap.encoding))
        .ok_or_else(|| RpcError::invalid_params("missing or invalid range"))?;
    let mut actions = Vec::new();
    for d in &snap.analysis.diagnostics {
        let overlaps = d.span.source == snap.root_id
            && usize_of(d.span.start) <= end
            && start <= usize_of(d.span.end);
        if !overlaps {
            continue;
        }
        for fix in &d.fixes {
            let mut changes: BTreeMap<String, JsonValue> = BTreeMap::new();
            let mut complete = true;
            for edit in &fix.edits {
                let Some(uri) = snap.uri_of(edit.span.source) else {
                    complete = false;
                    break;
                };
                let entry = changes
                    .entry(uri.to_owned())
                    .or_insert_with(|| JsonValue::Array(Vec::new()));
                if let JsonValue::Array(edits) = entry {
                    edits.push(JsonValue::object([
                        ("range", snap.range(edit.span)),
                        ("newText", JsonValue::from(edit.new_text.as_str())),
                    ]));
                }
            }
            if !complete || changes.is_empty() {
                continue;
            }
            actions.push(JsonValue::object([
                ("title", JsonValue::from(fix.title.as_str())),
                ("kind", JsonValue::from("quickfix")),
                (
                    "isPreferred",
                    JsonValue::Bool(fix.applicability == Applicability::MachineApplicable),
                ),
                (
                    "diagnostics",
                    JsonValue::Array(vec![diagnostic_json(snap, d, None)]),
                ),
                (
                    "edit",
                    JsonValue::object([("changes", JsonValue::Object(changes))]),
                ),
            ]));
        }
    }
    Ok(JsonValue::Array(actions))
}

// ----- code lenses ---------------------------------------------------------------------------

fn lens(range: JsonValue, title: String, command: &str, arguments: Vec<JsonValue>) -> JsonValue {
    let mut cmd = vec![
        ("title", JsonValue::from(title)),
        ("command", JsonValue::from(command)),
    ];
    if !arguments.is_empty() {
        cmd.push(("arguments", JsonValue::Array(arguments)));
    }
    JsonValue::object([("range", range), ("command", JsonValue::object(cmd))])
}

/// Static capability contract shown above a `pub fn`: the declared ceiling (`pure`,
/// `uses: ...`) or, when undeclared, the inferred reach (`pure`, `may call: ...`).
pub fn capability_lens_title(symbol: &SymbolInfo) -> String {
    match &symbol.caps {
        Some(ceiling) if ceiling.is_empty() => String::from("pure"),
        Some(ceiling) => {
            let mut title = format!("uses: {}", ceiling.join(", "));
            if symbol.may_call != *ceiling {
                if symbol.may_call.is_empty() {
                    title.push_str(" · reaches: none");
                } else {
                    let _ = write!(title, " · reaches: {}", symbol.may_call.join(", "));
                }
            }
            title
        }
        None if symbol.may_call.is_empty() => String::from("pure"),
        None => format!("may call: {}", symbol.may_call.join(", ")),
    }
}

pub fn code_lenses(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let Some(snap) = snapshot(server, params)? else {
        return Ok(JsonValue::Array(Vec::new()));
    };
    let Some(module) = snap.module() else {
        return Ok(JsonValue::Array(Vec::new()));
    };
    let mut lenses: Vec<(u32, JsonValue)> = Vec::new();
    for (test, result) in test_results(module, snap.tests.as_ref()) {
        let title = match result {
            Some(r) if r.passed => r.fuzz.as_ref().map_or_else(
                || {
                    format!(
                        "✓ passed · {} fuel · {} peak",
                        r.stats.fuel_used,
                        format_bytes(r.stats.mem_peak)
                    )
                },
                |fuzz| {
                    format!(
                        "✓ passed · {} cases · ≤{} fuel · ≤{} peak",
                        fuzz.cases_run,
                        r.stats.fuel_used,
                        format_bytes(r.stats.mem_peak)
                    )
                },
            ),
            Some(r) => format!(
                "✗ failed: {}",
                r.trap.as_ref().map_or("trap", |t| t.kind.as_str())
            ),
            None => String::from("$(beaker) Run test"),
        };
        let header = header_span(snap.text(), test.span);
        lenses.push((
            test.span.start,
            lens(
                snap.range(header),
                title,
                "morrow.runTests",
                vec![
                    JsonValue::from(snap.uri.as_str()),
                    JsonValue::from(test.name.as_str()),
                ],
            ),
        ));
    }
    for symbol in module
        .symbols
        .iter()
        .filter(|s| s.kind == SymbolKind::Function && s.public)
    {
        let title = capability_lens_title(symbol);
        lenses.push((
            symbol.full_span.start,
            lens(snap.range(symbol.def_span), title, "", Vec::new()),
        ));
    }
    lenses.sort_by_key(|(start, _)| *start);
    Ok(JsonValue::Array(
        lenses.into_iter().map(|(_, v)| v).collect(),
    ))
}

// ----- inlay hints ---------------------------------------------------------------------------

/// Whether the local named at `def` is a `let` binding with no type annotation.
fn is_unannotated_let(text: &str, def: Span) -> bool {
    let before = text.get(..usize_of(def.start)).unwrap_or("").trim_end();
    let before = before.strip_suffix("mut").map_or(before, str::trim_end);
    let after_let = before.strip_suffix("let").is_some_and(|rest| {
        !rest
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    });
    if !after_let {
        return false;
    }
    let after = text.get(usize_of(def.end)..).unwrap_or("");
    let after = after.trim_start_matches([' ', '\t']);
    after.starts_with('=') && !after.starts_with("==")
}

pub fn inlay_hints(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let Some(snap) = snapshot(server, params)? else {
        return Ok(JsonValue::Array(Vec::new()));
    };
    let Some(module) = snap
        .module()
        .filter(|_| server.settings.inlay_hints_enabled)
    else {
        return Ok(JsonValue::Array(Vec::new()));
    };
    let text = snap.text();
    let (start, end) = params
        .get("range")
        .and_then(|r| pos::offsets(text, r, snap.encoding))
        .unwrap_or((0, text.len()));
    let mut hints = Vec::new();
    for symbol in &module.symbols {
        if symbol.kind != SymbolKind::Local
            || usize_of(symbol.def_span.start) < start
            || usize_of(symbol.def_span.start) > end
            || !is_unannotated_let(text, symbol.def_span)
        {
            continue;
        }
        let Some((_, ty)) = symbol.detail.split_once(": ") else {
            continue;
        };
        hints.push(JsonValue::object([
            (
                "position",
                pos::position(text, usize_of(symbol.def_span.end), snap.encoding).to_json(),
            ),
            ("label", JsonValue::from(format!(": {ty}"))),
            ("kind", JsonValue::from(1_u32)),
            ("paddingLeft", JsonValue::Bool(false)),
            ("paddingRight", JsonValue::Bool(false)),
        ]));
    }
    Ok(JsonValue::Array(hints))
}

// ----- formatting ----------------------------------------------------------------------------

pub fn formatting(server: &Server, params: &JsonValue) -> Result<JsonValue, RpcError> {
    let uri = uri_param(params)?;
    let Some(doc) = server.docs.get(uri) else {
        return Ok(JsonValue::Null);
    };
    let text = doc.text.as_str();
    match morrow::format_source(text) {
        Ok(formatted) if formatted != text => Ok(JsonValue::Array(vec![JsonValue::object([
            ("range", pos::range(text, 0, text.len(), server.encoding)),
            ("newText", JsonValue::from(formatted)),
        ])])),
        _ => Ok(JsonValue::Array(Vec::new())),
    }
}
