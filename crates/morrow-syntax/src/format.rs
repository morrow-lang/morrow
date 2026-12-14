//! Canonical formatter (`morrow fmt`) for Morrow v0.2.
//!
//! Layout rules:
//!
//! - 4-space indentation, LF line endings, one trailing newline.
//! - One blank line between top-level items; at most one blank line is kept
//!   between statements, fields, arms, and list elements.
//! - Spaces around binary operators (except `..`), `=`, `->`, and `=>`.
//! - Statements go on their own lines without semicolons.
//! - A block with no statements and a single-line tail stays on one line when it
//!   was written on one line (`fn ok() -> Bool { true }`); otherwise it is expanded.
//! - Argument, parameter, list, map, and record-literal lists stay on one line
//!   unless the source spread them over several lines, contained a comment, or an
//!   element needs several lines; multi-line lists put one element per line with a
//!   trailing comma.
//! - Numeric literals and raw strings (`r"..."`, `r#"..."#`) keep their source
//!   spelling; other string literals are re-escaped canonically.
//! - A `|>` pipeline stays on one line unless the source broke a line between
//!   stages; then every stage goes on its own line, indented, starting with `|>`.
//! - Comments are preserved. A comment inside an expression that is printed on
//!   one line moves to its own line after the enclosing statement.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write as _;
use morrow_core::{CompileLimits, Diagnostic, Severity, SourceId, Span};

use crate::ast::{
    AssignOp, BinOp, Block, CapSpec, ConstDecl, ConstItem, ConstLit, ContractClause,
    ContractMessage, EnumDecl, ExpectFnDecl, Expr, ExprKind, ExternFnDecl, FnDecl, Ident, ImplDecl,
    ImplMethod, Item, LValue, LValueStep, MockDecl, Module, Param, PatchDecl, Pattern, PatternKind,
    RecordDecl, RecordUpdateExpr, Stmt, StmtKind, StringPart, TestDecl, TypeExpr, TypeExprKind,
    UnaryOp,
};
use crate::lexer::{lex, shebang_line};
use crate::parser::parse_with_patches;
use crate::token::TokenKind;

/// Canonically format Morrow source text (4-space indent, idempotent).
///
/// Returns the parse diagnostics if the source has any syntax error.
pub fn format_source(
    source: SourceId,
    text: &str,
    limits: &CompileLimits,
) -> Result<String, Vec<Diagnostic>> {
    let limits = CompileLimits {
        max_diagnostics: limits.max_diagnostics.max(1),
        ..*limits
    };
    let mut diags = Vec::new();
    let parsed = parse_with_patches(source, text, &limits, &mut diags);
    if diags.iter().any(|d| d.severity == Severity::Error) {
        return Err(diags);
    }
    let mut lex_diags = Vec::new();
    let mut comments = Vec::new();
    let mut literals = Vec::new();
    let mut raw_strings = Vec::new();
    for token in lex(source, text, &mut lex_diags) {
        match token.kind {
            TokenKind::String(_) if is_raw_spelling(text, token.span) => {
                raw_strings.push(token.span);
            }
            TokenKind::Comment(text) => comments.push(Comment {
                span: token.span,
                text,
            }),
            TokenKind::Int(_) | TokenKind::IntMinMagnitude | TokenKind::Float(_) => {
                literals.push(token.span);
            }
            _ => {}
        }
    }
    let mut formatter = Formatter {
        text,
        comments,
        next: 0,
        literals,
        raw_strings,
        out: String::new(),
    };
    formatter.module(&parsed.module, &parsed.patches);
    Ok(with_shebang(text, formatter.out))
}

/// Put `text`'s leading shebang line, if any, back in front of the formatted `body`.
///
/// The line is kept verbatim (a CRLF ending becomes `\n`); one blank line after it is
/// kept when the source has one, so the result is a fixed point.
fn with_shebang(text: &str, body: String) -> String {
    let Some(line) = shebang_line(text) else {
        return body;
    };
    let mut out = String::from(line);
    out.push('\n');
    if body.is_empty() {
        return out;
    }
    let blank_after = text
        .split_once('\n')
        .and_then(|(_, rest)| rest.split('\n').next())
        .is_some_and(|next| next.trim().is_empty());
    if blank_after {
        out.push('\n');
    }
    out.push_str(&body);
    out
}

/// Whether the string token at `span` is spelled as a raw string (`r"..."`).
fn is_raw_spelling(text: &str, span: Span) -> bool {
    usize::try_from(span.start)
        .ok()
        .and_then(|start| text.get(start..))
        .is_some_and(|rest| rest.starts_with('r'))
}

/// One element of a record update's parenthesized list.
enum UpdatePart<'e> {
    Base(&'e Expr),
    Field(&'e (String, Expr, Span)),
}

struct Comment {
    span: Span,
    text: String,
}

/// Layout of one delimited, comma-separated list.
#[derive(Clone, Copy)]
struct ListLayout {
    open: &'static str,
    close: &'static str,
    /// One element per line with trailing commas.
    multi: bool,
    /// Source offset of the closing delimiter's end; comments before it stay inside.
    end: u32,
    indent: usize,
}

/// Blank-line bookkeeping for a vertical run of lines.
#[derive(Default)]
struct Seq {
    last_end: Option<u32>,
}

const PREC_LAMBDA: u8 = 0;
const PREC_PIPE: u8 = 1;
const PREC_UNARY: u8 = 9;
const PREC_POSTFIX: u8 = 11;

const fn binop_prec(op: BinOp) -> u8 {
    match op {
        BinOp::Or => 2,
        BinOp::And => 3,
        BinOp::Eq | BinOp::NotEq => 4,
        BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq => 5,
        BinOp::Range | BinOp::RangeInclusive => 6,
        BinOp::Add | BinOp::Sub => 7,
        BinOp::Mul | BinOp::Div | BinOp::Rem => 8,
    }
}

/// Whether operators at precedence `p` are non-associative.
const fn non_assoc(p: u8) -> bool {
    matches!(p, 4..=6)
}

const fn binop_str(op: BinOp) -> &'static str {
    match op {
        BinOp::Or => " || ",
        BinOp::And => " && ",
        BinOp::Eq => " == ",
        BinOp::NotEq => " != ",
        BinOp::Lt => " < ",
        BinOp::LtEq => " <= ",
        BinOp::Gt => " > ",
        BinOp::GtEq => " >= ",
        BinOp::Range => "..",
        BinOp::RangeInclusive => "..=",
        BinOp::Add => " + ",
        BinOp::Sub => " - ",
        BinOp::Mul => " * ",
        BinOp::Div => " / ",
        BinOp::Rem => " % ",
    }
}

const fn assign_str(op: AssignOp) -> &'static str {
    match op {
        AssignOp::Assign => " = ",
        AssignOp::AddAssign => " += ",
        AssignOp::SubAssign => " -= ",
        AssignOp::MulAssign => " *= ",
        AssignOp::DivAssign => " /= ",
        AssignOp::RemAssign => " %= ",
    }
}

const fn prec(expr: &Expr) -> u8 {
    match &expr.kind {
        ExprKind::Lambda { .. } => PREC_LAMBDA,
        ExprKind::Pipe { .. } => PREC_PIPE,
        ExprKind::Binary { op, .. } => binop_prec(*op),
        ExprKind::Unary { .. } | ExprKind::Int(i64::MIN) => PREC_UNARY,
        _ => PREC_POSTFIX,
    }
}

const fn item_span(item: &Item) -> Span {
    match item {
        Item::Import(d) => d.span,
        Item::Const(d) => d.span,
        Item::Record(d) => d.span,
        Item::Enum(d) => d.span,
        Item::Fn(d) => d.span,
        Item::ExternFn(d) => d.span,
        Item::Test(d) => d.span,
        Item::TypeAlias(d) => d.span,
        Item::ExpectFn(d) => d.span,
        Item::ExpectConst(d) => d.span,
        Item::Impl(d) => d.span,
    }
}

/// Append `s` with canonical escapes; in f-strings braces are doubled.
fn push_escaped(out: &mut String, s: &str, fstring: bool) {
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            '{' if fstring => out.push_str("{{"),
            '}' if fstring => out.push_str("}}"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
}

/// Left-nested pipeline `a |> f |> g` as its stages `[a, f, g]`.
fn pipe_stages(expr: &Expr) -> Vec<&Expr> {
    let mut stages = Vec::new();
    let mut cur = expr;
    while let ExprKind::Pipe { left, right } = &cur.kind {
        stages.push(right.as_ref());
        cur = left;
    }
    stages.push(cur);
    stages.reverse();
    stages
}

/// Condition (or `if let` value), then-block, and else branch of an `if` or `if let`.
fn if_parts(expr: &Expr) -> Option<(&Expr, &Block, Option<&Expr>)> {
    match &expr.kind {
        ExprKind::If {
            cond,
            then_block,
            else_expr,
        } => Some((cond, then_block, else_expr.as_deref())),
        ExprKind::IfLet {
            value,
            then_block,
            else_expr,
            ..
        } => Some((value, then_block, else_expr.as_deref())),
        _ => None,
    }
}

fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len().saturating_add(2));
    out.push('"');
    push_escaped(&mut out, s, false);
    out.push('"');
    out
}

struct Formatter<'t> {
    text: &'t str,
    comments: Vec<Comment>,
    next: usize,
    literals: Vec<Span>,
    raw_strings: Vec<Span>,
    out: String,
}

impl Formatter<'_> {
    // ----- source queries ----------------------------------------------------

    fn src(&self, start: u32, end: u32) -> &str {
        let start = usize::try_from(start).unwrap_or(usize::MAX);
        let end = usize::try_from(end).unwrap_or(usize::MAX);
        self.text.get(start..end).unwrap_or("")
    }

    fn has_newline(&self, start: u32, end: u32) -> bool {
        self.src(start, end).contains('\n')
    }

    fn blank_between(&self, start: u32, end: u32) -> bool {
        self.src(start, end).matches('\n').count() >= 2
    }

    fn has_comment_in(&self, start: u32, end: u32) -> bool {
        self.comments
            .iter()
            .skip(self.next)
            .take_while(|c| c.span.start < end)
            .any(|c| c.span.start >= start)
    }

    fn region_is_multiline(&self, start: u32, end: u32) -> bool {
        self.has_newline(start, end) || self.has_comment_in(start, end)
    }

    /// Source spelling of a numeric or ASCII byte literal, falling back to `fallback`.
    fn number_text(&self, span: Span, fallback: impl FnOnce() -> String) -> String {
        let raw = self.src(span.start, span.end).trim();
        if raw.starts_with("b'") && raw.ends_with('\'') && raw.len() >= 3 {
            return raw.to_string();
        }
        let cleaned: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
        let is_radix = cleaned.starts_with("0x")
            || cleaned.starts_with("0X")
            || cleaned.starts_with("0b")
            || cleaned.starts_with("0B")
            || cleaned.starts_with("0o")
            || cleaned.starts_with("0O");
        let valid = !cleaned.is_empty()
            && (is_radix
                || cleaned
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '_' | '.' | 'e' | 'E' | '+' | '-')));
        if valid { cleaned } else { fallback() }
    }

    /// Source spelling of an integer or byte range pattern (`0..=9`, `b'0'..=b'9'`).
    fn int_range_text(&self, span: Span, start: i64, end: i64, sep: &str) -> String {
        let raw = self.src(span.start, span.end).trim();
        if let Some((lhs, rhs)) = raw.split_once(sep) {
            let lhs = lhs.trim();
            let rhs = rhs.trim();
            let valid_side = |s: &str| {
                (s.starts_with("b'") && s.ends_with('\'') && s.len() >= 3)
                    || (!s.is_empty()
                        && s.chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
            };
            if valid_side(lhs) && valid_side(rhs) {
                return format!("{lhs}{sep}{rhs}");
            }
        }
        format!("{start}{sep}{end}")
    }

    /// Spelling of a string literal token at `span`: raw strings keep their source.
    fn string_text(&self, span: Span, value: &str) -> String {
        if is_raw_spelling(self.text, span) {
            self.src(span.start, span.end).to_string()
        } else {
            quoted(value)
        }
    }

    /// Spelling of the raw string literal inside `decl`, if it has one.
    fn raw_string_in(&self, decl: Span) -> Option<String> {
        let idx = self.raw_strings.partition_point(|s| s.end <= decl.end);
        idx.checked_sub(1)
            .and_then(|i| self.raw_strings.get(i))
            .filter(|span| span.start >= decl.start)
            .map(|span| self.src(span.start, span.end).to_string())
    }

    // ----- output primitives -------------------------------------------------

    fn push(&mut self, s: &str) {
        self.out.push_str(s);
    }

    fn indent(&mut self, level: usize) {
        for _ in 0..level {
            self.out.push_str("    ");
        }
    }

    fn next_comment_before(&self, end: u32) -> Option<(Span, String)> {
        self.comments
            .get(self.next)
            .filter(|c| c.span.start < end)
            .map(|c| (c.span, c.text.clone()))
    }

    fn blank_if_needed(&mut self, seq: &Seq, start: u32) {
        if let Some(end) = seq.last_end
            && self.blank_between(end, start)
        {
            self.out.push('\n');
        }
    }

    /// Emit leading comments, an optional blank line, and the indent for an element.
    fn seq_start(&mut self, seq: &mut Seq, start: u32, indent: usize) {
        self.seq_comments(seq, start, indent);
        self.blank_if_needed(seq, start);
        self.indent(indent);
    }

    /// Emit pending comments that start before `end` as their own lines.
    fn seq_comments(&mut self, seq: &mut Seq, end: u32, indent: usize) {
        while let Some((span, text)) = self.next_comment_before(end) {
            self.next = self.next.saturating_add(1);
            self.blank_if_needed(seq, span.start);
            self.indent(indent);
            self.push(&text);
            self.out.push('\n');
            seq.last_end = Some(span.end);
        }
    }

    /// Finish an element line: attach a same-line trailing comment, then flush
    /// comments that were inside the element.
    fn seq_end(&mut self, seq: &mut Seq, end: u32, indent: usize) {
        let mut last = end;
        if let Some(comment) = self.comments.get(self.next) {
            let gap = self.src(end, comment.span.start);
            let trailing = comment.span.start >= end
                && gap
                    .chars()
                    .all(|c| matches!(c, ' ' | '\t' | '\r' | ',' | ';'));
            if trailing {
                let text = comment.text.clone();
                last = comment.span.end;
                self.next = self.next.saturating_add(1);
                self.out.push(' ');
                self.push(&text);
            }
        }
        self.out.push('\n');
        while let Some((_, text)) = self.next_comment_before(end) {
            self.next = self.next.saturating_add(1);
            self.indent(indent);
            self.push(&text);
            self.out.push('\n');
        }
        seq.last_end = Some(last);
    }

    // ----- items -------------------------------------------------------------

    fn module(&mut self, module: &Module, patches: &[(usize, PatchDecl)]) {
        let mut last_end: Option<u32> = None;
        let mut prev_item = false;
        let mut pending = patches.iter().peekable();
        let mut tops: Vec<(Span, Option<&Item>, Option<&PatchDecl>)> = Vec::new();
        for (idx, item) in module.items.iter().enumerate() {
            while let Some((_, patch)) = pending.next_if(|(at, _)| *at <= idx) {
                tops.push((patch.span, None, Some(patch)));
            }
            tops.push((item_span(item), Some(item), None));
        }
        for (_, patch) in pending {
            tops.push((patch.span, None, Some(patch)));
        }
        for (span, item, patch) in tops {
            self.top_comments(span.start, &mut last_end, &mut prev_item);
            if let Some(end) = last_end
                && (prev_item || self.blank_between(end, span.start))
            {
                self.out.push('\n');
            }
            if let Some(item) = item {
                self.item(item);
            }
            if let Some(patch) = patch {
                self.patch_decl(patch);
            }
            let mut seq = Seq::default();
            self.seq_end(&mut seq, span.end, 0);
            last_end = seq.last_end;
            prev_item = true;
        }
        self.top_comments(u32::MAX, &mut last_end, &mut prev_item);
    }

    fn top_comments(&mut self, end: u32, last_end: &mut Option<u32>, prev_item: &mut bool) {
        while let Some((span, text)) = self.next_comment_before(end) {
            self.next = self.next.saturating_add(1);
            if let Some(prev) = *last_end
                && (*prev_item || self.blank_between(prev, span.start))
            {
                self.out.push('\n');
            }
            self.push(&text);
            self.out.push('\n');
            *last_end = Some(span.end);
            *prev_item = false;
        }
    }

    fn fn_decl(&mut self, d: &FnDecl) {
        self.visibility(d.is_pub);
        if matches!(d.caps, Some(CapSpec::Pure(_))) {
            self.push("pure ");
        }
        self.push("fn ");
        self.push(&d.name);
        self.type_params(&d.type_params);
        let uses_start = match &d.caps {
            Some(CapSpec::Uses { span, .. }) => Some(span.start),
            _ => None,
        };
        let header_end = d
            .ret_ty
            .as_ref()
            .map(|t| t.span.start)
            .or(uses_start)
            .or_else(|| d.contracts.first().map(|c| c.span.start))
            .unwrap_or(d.body.span.start);
        self.params(&d.params, d.span.start, header_end, 0);
        self.ret_ty(d.ret_ty.as_ref());
        self.uses_clause(d.caps.as_ref(), 0);
        let multi = self.contract_clauses(&d.contracts, 0);
        self.body_after_contracts(multi, 0);
        self.block(&d.body, 0, !multi);
    }

    fn extern_fn_decl(&mut self, d: &ExternFnDecl) {
        self.visibility(d.is_pub);
        self.push("extern fn ");
        self.push(&d.name);
        let header_end = d
            .ret_ty
            .as_ref()
            .map(|t| t.span.start)
            .or_else(|| d.contracts.first().map(|c| c.span.start))
            .unwrap_or(d.span.end);
        self.params(&d.params, d.span.start, header_end, 0);
        self.ret_ty(d.ret_ty.as_ref());
        self.contract_clauses(&d.contracts, 0);
    }

    fn expect_fn_decl(&mut self, d: &ExpectFnDecl) {
        self.push("expect pub ");
        if matches!(d.caps, Some(CapSpec::Pure(_))) {
            self.push("pure ");
        }
        self.push("fn ");
        self.push(&d.name);
        let uses_start = match &d.caps {
            Some(CapSpec::Uses { span, .. }) => Some(span.start),
            _ => None,
        };
        let header_end = d
            .ret_ty
            .as_ref()
            .map(|t| t.span.start)
            .or(uses_start)
            .or_else(|| d.contracts.first().map(|c| c.span.start))
            .unwrap_or(d.span.end);
        self.params(&d.params, d.span.start, header_end, 0);
        self.ret_ty(d.ret_ty.as_ref());
        self.uses_clause(d.caps.as_ref(), 0);
        self.contract_clauses(&d.contracts, 0);
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Import(d) => {
                self.push("import ");
                self.push(&d.module_name());
                if d.is_selective() {
                    self.push(" ");
                    let brace_start = d.path_span().end;
                    let multi = self.region_is_multiline(brace_start, d.span.end);
                    self.delimited(
                        ListLayout {
                            open: if multi { "{" } else { "{ " },
                            close: if multi { "}" } else { " }" },
                            multi,
                            end: d.span.end,
                            indent: 0,
                        },
                        &d.items,
                        |item| item.span,
                        |f, item, _| f.push(&item.name),
                    );
                } else if let Some(alias) = &d.alias {
                    self.push(" as ");
                    self.push(&alias.name);
                }
            }
            Item::TypeAlias(d) => {
                self.visibility(d.is_pub);
                self.push("type ");
                self.push(&d.name);
                self.push(" = ");
                self.type_expr(&d.ty);
                if let Some(refinement) = &d.refinement {
                    if self.newline_before(refinement.span.start) {
                        self.out.push('\n');
                        self.indent(1);
                    } else {
                        self.push(" ");
                    }
                    self.push("where ");
                    self.expr(&refinement.pred, 1);
                    self.else_message(refinement.message.as_ref(), refinement.pred.span.end, 1);
                }
            }
            Item::Const(d) => self.const_decl(d),
            Item::Record(d) => self.record_decl(d),
            Item::Enum(d) => self.enum_decl(d),
            Item::Fn(d) => self.fn_decl(d),
            Item::ExternFn(d) => self.extern_fn_decl(d),
            Item::Test(d) => self.test_decl(d),
            Item::ExpectFn(d) => self.expect_fn_decl(d),
            Item::ExpectConst(d) => {
                self.push("expect pub const ");
                self.push(&d.name);
                if d.optional {
                    self.push("?");
                }
                self.push(": ");
                self.type_expr(&d.ty);
            }
            Item::Impl(d) => self.impl_decl(d),
        }
    }

    fn test_decl(&mut self, d: &TestDecl) {
        self.push("test ");
        self.push(&quoted(&d.name));
        if !d.params.is_empty() {
            self.params(&d.params, d.span.start, d.body.span.start, 0);
        }
        self.push(" ");
        if d.mocks.is_empty() {
            self.block(&d.body, 0, false);
            return;
        }
        self.push("{\n");
        let mut seq = Seq::default();
        for mock in &d.mocks {
            self.seq_start(&mut seq, mock.span.start, 1);
            self.mock_decl(mock, 1);
            self.seq_end(&mut seq, mock.span.end, 1);
        }
        self.block_lines(&d.body, 1, &mut seq);
        self.push("}");
    }

    fn mock_decl(&mut self, mock: &MockDecl, indent: usize) {
        self.push("mock ");
        self.path(mock.module.as_deref(), None, &mock.name);
        self.push(" = ");
        self.lambda(&mock.params, &mock.body, indent);
    }

    fn visibility(&mut self, is_pub: bool) {
        if is_pub {
            self.push("pub ");
        }
    }

    fn ret_ty(&mut self, ty: Option<&TypeExpr>) {
        if let Some(ty) = ty {
            self.push(" -> ");
            self.type_expr(ty);
        }
    }

    fn type_params(&mut self, params: &[Ident]) {
        if params.is_empty() {
            return;
        }
        self.push("<");
        for (i, p) in params.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            self.push(&p.name);
        }
        self.push(">");
    }

    fn uses_clause(&mut self, caps: Option<&CapSpec>, indent: usize) {
        let Some(CapSpec::Uses { caps, span }) = caps else {
            return;
        };
        self.push(" uses ");
        let multi = !caps.is_empty() && self.region_is_multiline(span.start, span.end);
        self.delimited(
            ListLayout {
                open: "[",
                close: "]",
                multi,
                end: span.end,
                indent,
            },
            caps,
            |cap| cap.span,
            |f, cap, _| {
                let name = cap.canonical_name();
                f.push(&name);
            },
        );
    }

    fn impl_decl(&mut self, d: &ImplDecl) {
        self.push("impl ");
        self.push(&d.target.name);
        self.push(" ");
        if d.methods.is_empty() && !self.has_comment_in(d.span.start, d.span.end) {
            self.push("{}");
            return;
        }
        self.push("{\n");
        let mut seq = Seq::default();
        for (idx, method) in d.methods.iter().enumerate() {
            if idx > 0 {
                let prev_end = seq.last_end.unwrap_or(0);
                if !self.blank_between(prev_end, method.span.start) {
                    self.out.push('\n');
                }
            }
            self.seq_start(&mut seq, method.span.start, 1);
            self.impl_method(method);
            self.seq_end(&mut seq, method.span.end, 1);
        }
        self.seq_comments(&mut seq, d.span.end, 1);
        self.push("}");
    }

    fn impl_method(&mut self, m: &ImplMethod) {
        self.visibility(m.is_pub);
        if matches!(m.caps, Some(CapSpec::Pure(_))) {
            self.push("pure ");
        }
        self.push("fn ");
        self.push(&m.name);
        self.type_params(&m.type_params);
        let uses_start = match &m.caps {
            Some(CapSpec::Uses { span, .. }) => Some(span.start),
            _ => None,
        };
        let header_end = m
            .ret_ty
            .as_ref()
            .map(|t| t.span.start)
            .or(uses_start)
            .or_else(|| m.contracts.first().map(|c| c.span.start))
            .unwrap_or(m.body.span.start);
        self.impl_params(m.self_param, &m.params, m.span.start, header_end, 1);
        self.ret_ty(m.ret_ty.as_ref());
        self.uses_clause(m.caps.as_ref(), 1);
        let multi = self.contract_clauses(&m.contracts, 1);
        self.body_after_contracts(multi, 1);
        self.block(&m.body, 1, !multi);
    }

    /// Whether the source has a line break between the previous token and byte `pos`.
    fn newline_before(&self, pos: u32) -> bool {
        let before = self.src(0, pos);
        let trimmed = before.trim_end_matches([' ', '\t', '\r', '\n']);
        before
            .get(trimmed.len()..)
            .is_some_and(|gap| gap.contains('\n'))
    }

    /// Print `requires` / `ensures` clauses: each on its own indented line when the source
    /// broke a line before any of them, otherwise inline. Returns whether they went on their
    /// own lines.
    fn contract_clauses(&mut self, clauses: &[ContractClause], indent: usize) -> bool {
        let multi = clauses.iter().any(|c| self.newline_before(c.span.start));
        let inner = indent.saturating_add(1);
        for clause in clauses {
            if multi {
                self.out.push('\n');
                self.indent(inner);
            } else {
                self.push(" ");
            }
            self.push(clause.kind.keyword());
            self.push(" ");
            self.expr(&clause.pred, inner);
            self.else_message(clause.message.as_ref(), clause.pred.span.end, inner);
        }
        multi
    }

    /// Separator before a function body: a new line after multi-line contract clauses.
    fn body_after_contracts(&mut self, multi: bool, indent: usize) {
        if multi {
            self.out.push('\n');
            self.indent(indent);
        } else {
            self.push(" ");
        }
    }

    /// Print ` else "message"`, on its own line at `indent` when the source put it there.
    fn else_message(&mut self, message: Option<&ContractMessage>, pred_end: u32, indent: usize) {
        let Some(message) = message else {
            return;
        };
        if self.has_newline(pred_end, message.span.start) {
            self.out.push('\n');
            self.indent(indent);
        } else {
            self.push(" ");
        }
        self.push("else ");
        let text = self.string_text(message.span, &message.text);
        self.push(&text);
    }

    fn impl_params(
        &mut self,
        self_param: Option<Span>,
        params: &[Param],
        start: u32,
        end: u32,
        indent: usize,
    ) {
        let Some(self_span) = self_param else {
            self.params(params, start, end, indent);
            return;
        };
        let multi = self.region_is_multiline(start, end);
        self.push("(");
        if multi {
            let inner = indent.saturating_add(1);
            self.out.push('\n');
            let mut seq = Seq::default();
            self.seq_start(&mut seq, self_span.start, inner);
            self.push("self,");
            self.seq_end(&mut seq, self_span.end, inner);
            for param in params {
                self.seq_start(&mut seq, param.span.start, inner);
                self.param(param);
                self.push(",");
                self.seq_end(&mut seq, param.span.end, inner);
            }
            self.seq_comments(&mut seq, end, inner);
            self.indent(indent);
        } else {
            self.push("self");
            for param in params {
                self.push(", ");
                self.param(param);
            }
        }
        self.push(")");
    }

    fn params(&mut self, params: &[Param], start: u32, end: u32, indent: usize) {
        let multi = !params.is_empty() && self.region_is_multiline(start, end);
        self.push("(");
        if multi {
            let inner = indent.saturating_add(1);
            self.out.push('\n');
            let mut seq = Seq::default();
            for param in params {
                self.seq_start(&mut seq, param.span.start, inner);
                self.param(param);
                self.push(",");
                self.seq_end(&mut seq, param.span.end, inner);
            }
            self.seq_comments(&mut seq, end, inner);
            self.indent(indent);
        } else {
            for (i, param) in params.iter().enumerate() {
                if i > 0 {
                    self.push(", ");
                }
                self.param(param);
            }
        }
        self.push(")");
    }

    fn param(&mut self, param: &Param) {
        self.push(&param.name);
        self.push(": ");
        self.type_expr(&param.ty);
    }

    fn const_decl(&mut self, d: &ConstDecl) {
        self.visibility(d.is_pub);
        self.push("const ");
        self.push(&d.name);
        if let Some(ty) = &d.ty {
            self.push(": ");
            self.type_expr(ty);
        }
        self.push(" = ");
        if let ConstLit::StringList(items) = &d.value {
            let multi = !items.is_empty() && self.region_is_multiline(d.span.start, d.span.end);
            self.delimited(
                ListLayout {
                    open: "[",
                    close: "]",
                    multi,
                    end: d.span.end,
                    indent: 0,
                },
                items,
                |item| item.span,
                |f, item, _| {
                    let text = f.string_text(item.span, &item.value);
                    f.push(&text);
                },
            );
            return;
        }
        if let ConstLit::List(items) = &d.value {
            let multi = self.region_is_multiline(d.span.start, d.span.end);
            self.delimited(
                ListLayout {
                    open: "[",
                    close: "]",
                    multi,
                    end: d.span.end,
                    indent: 0,
                },
                items,
                |item| item.span,
                |f, item, _| {
                    let text = f.const_item_text(item);
                    f.push(&text);
                },
            );
            return;
        }
        if let ConstLit::Map(entries) = &d.value
            && !entries.is_empty()
        {
            let multi = self.region_is_multiline(d.span.start, d.span.end);
            self.delimited(
                ListLayout {
                    open: "[",
                    close: "]",
                    multi,
                    end: d.span.end,
                    indent: 0,
                },
                entries,
                |(k, v)| k.span.merge(v.span),
                |f, (k, v), _| {
                    let text = format!("{}: {}", f.const_item_text(k), f.const_item_text(v));
                    f.push(&text);
                },
            );
            return;
        }
        let text = self.const_lit_text(&d.value, d.span);
        self.push(&text);
    }

    /// Single-line spelling of one element, key, or value of a constant collection.
    fn const_item_text(&self, item: &ConstItem) -> String {
        match &item.value {
            ConstLit::String(s) => self.string_text(item.span, s),
            ConstLit::Int(v) => {
                let sign = if *v < 0 { "-" } else { "" };
                let digits = self.src(item.span.start, item.span.end).trim();
                let digits = digits.strip_prefix('-').unwrap_or(digits).trim_start();
                let span = Span::new(
                    item.span.source,
                    item.span
                        .end
                        .saturating_sub(u32::try_from(digits.len()).unwrap_or(0)),
                    item.span.end,
                );
                let body = self.number_text(span, || v.unsigned_abs().to_string());
                format!("{sign}{body}")
            }
            ConstLit::Float(v) => {
                let sign = if v.is_sign_negative() { "-" } else { "" };
                let digits = self.src(item.span.start, item.span.end).trim();
                let digits = digits.strip_prefix('-').unwrap_or(digits).trim_start();
                let span = Span::new(
                    item.span.source,
                    item.span
                        .end
                        .saturating_sub(u32::try_from(digits.len()).unwrap_or(0)),
                    item.span.end,
                );
                let body = self.number_text(span, || format!("{:?}", v.abs()));
                format!("{sign}{body}")
            }
            ConstLit::Unit => "()".to_string(),
            ConstLit::Bool(b) => b.to_string(),
            ConstLit::StringList(items) => {
                let parts: Vec<String> = items
                    .iter()
                    .map(|i| self.string_text(i.span, &i.value))
                    .collect();
                format!("[{}]", parts.join(", "))
            }
            ConstLit::List(items) => {
                let parts: Vec<String> = items.iter().map(|i| self.const_item_text(i)).collect();
                format!("[{}]", parts.join(", "))
            }
            ConstLit::Map(entries) if entries.is_empty() => "[:]".to_string(),
            ConstLit::Map(entries) => {
                let parts: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| {
                        format!("{}: {}", self.const_item_text(k), self.const_item_text(v))
                    })
                    .collect();
                format!("[{}]", parts.join(", "))
            }
        }
    }

    /// Spelling of a constant literal that is the last literal inside `decl`.
    fn const_lit_text(&self, value: &ConstLit, decl: Span) -> String {
        match value {
            ConstLit::Unit => "()".to_string(),
            ConstLit::Bool(b) => b.to_string(),
            ConstLit::String(s) => self.raw_string_in(decl).unwrap_or_else(|| quoted(s)),
            ConstLit::StringList(items) => {
                let parts: Vec<String> = items
                    .iter()
                    .map(|item| self.string_text(item.span, &item.value))
                    .collect();
                format!("[{}]", parts.join(", "))
            }
            // Non-empty collections are laid out by `const_decl`; only `[:]` reaches here.
            ConstLit::List(_) | ConstLit::Map(_) => "[:]".to_string(),
            ConstLit::Int(v) => {
                let sign = if *v < 0 { "-" } else { "" };
                let body = self.const_number(decl, || v.unsigned_abs().to_string());
                format!("{sign}{body}")
            }
            ConstLit::Float(v) => {
                let sign = if v.is_sign_negative() { "-" } else { "" };
                let body = self.const_number(decl, || format!("{:?}", v.abs()));
                format!("{sign}{body}")
            }
        }
    }

    /// Spelling of the last numeric literal token inside a `const` declaration.
    fn const_number(&self, decl: Span, fallback: impl FnOnce() -> String) -> String {
        let idx = self.literals.partition_point(|s| s.end <= decl.end);
        match idx.checked_sub(1).and_then(|i| self.literals.get(i)) {
            Some(span) if span.start >= decl.start => self.number_text(*span, fallback),
            _ => fallback(),
        }
    }

    fn record_decl(&mut self, d: &RecordDecl) {
        self.visibility(d.is_pub);
        self.push("record ");
        self.push(&d.name);
        self.push(" ");
        if d.fields.is_empty() && !self.has_comment_in(d.span.start, d.span.end) {
            self.push("{}");
            return;
        }
        self.push("{\n");
        let mut seq = Seq::default();
        for field in &d.fields {
            self.seq_start(&mut seq, field.span.start, 1);
            self.push(&field.name);
            self.push(": ");
            self.type_expr(&field.ty);
            if let Some(default) = &field.default {
                self.push(" = ");
                self.expr(default, 1);
            }
            self.push(",");
            self.seq_end(&mut seq, field.span.end, 1);
        }
        self.seq_comments(&mut seq, d.span.end, 1);
        self.push("}");
    }

    fn patch_decl(&mut self, d: &PatchDecl) {
        self.visibility(d.is_pub);
        self.push("patch ");
        self.push(&d.name.name);
        self.push(" for ");
        self.push(&d.target.name);
        let Some(body) = d.body else {
            return;
        };
        let has_comment = self.has_comment_in(body.start, body.end);
        if d.overrides.is_empty() && !has_comment {
            return;
        }
        self.push(" {\n");
        let mut seq = Seq::default();
        for o in &d.overrides {
            self.seq_start(&mut seq, o.span.start, 1);
            self.push(&o.field.name);
            self.push(": ");
            self.type_expr(&o.ty);
            self.push(",");
            self.seq_end(&mut seq, o.span.end, 1);
        }
        self.seq_comments(&mut seq, d.span.end, 1);
        self.push("}");
    }

    fn enum_decl(&mut self, d: &EnumDecl) {
        self.visibility(d.is_pub);
        self.push("enum ");
        self.push(&d.name);
        self.push(" ");
        if d.variants.is_empty() && !self.has_comment_in(d.span.start, d.span.end) {
            self.push("{}");
            return;
        }
        self.push("{\n");
        let mut seq = Seq::default();
        for variant in &d.variants {
            self.seq_start(&mut seq, variant.span.start, 1);
            self.push(&variant.name);
            if !variant.payload.is_empty() {
                self.push("(");
                for (i, ty) in variant.payload.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.type_expr(ty);
                }
                self.push(")");
            }
            self.push(",");
            self.seq_end(&mut seq, variant.span.end, 1);
        }
        self.seq_comments(&mut seq, d.span.end, 1);
        self.push("}");
    }

    fn type_expr(&mut self, ty: &TypeExpr) {
        match &ty.kind {
            TypeExprKind::Named { module, name } => {
                if let Some(module) = module {
                    self.push(module);
                    self.push(".");
                }
                self.push(name);
            }
            TypeExprKind::List(inner) => self.type_app("List", &[inner]),
            TypeExprKind::Option(inner) => self.type_app("Option", &[inner]),
            TypeExprKind::Map(k, v) => self.type_app("Map", &[k, v]),
            TypeExprKind::Result(t, e) => self.type_app("Result", &[t, e]),
        }
    }

    fn type_app(&mut self, name: &str, args: &[&TypeExpr]) {
        self.push(name);
        self.push("<");
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            self.type_expr(arg);
        }
        self.push(">");
    }

    // ----- blocks and statements ---------------------------------------------

    fn block_inline(&self, block: &Block) -> bool {
        block.stmts.is_empty()
            && !self.has_comment_in(block.span.start, block.span.end)
            && block.tail.as_ref().is_none_or(|tail| {
                !self.has_newline(block.span.start, block.span.end) && !self.is_multiline(tail)
            })
    }

    fn block_is_empty(&self, block: &Block) -> bool {
        block.stmts.is_empty()
            && block.tail.is_none()
            && !self.has_comment_in(block.span.start, block.span.end)
    }

    fn block(&mut self, block: &Block, indent: usize, allow_inline: bool) {
        if self.block_is_empty(block) {
            self.push("{}");
            return;
        }
        if allow_inline && self.block_inline(block) {
            if let Some(tail) = &block.tail {
                self.push("{ ");
                self.expr(tail, indent);
                self.push(" }");
            }
            return;
        }
        self.push("{\n");
        let mut seq = Seq::default();
        self.block_lines(block, indent.saturating_add(1), &mut seq);
        self.indent(indent);
        self.push("}");
    }

    /// Print a block's statements, tail, and trailing comments, one per line.
    fn block_lines(&mut self, block: &Block, inner: usize, seq: &mut Seq) {
        for stmt in &block.stmts {
            self.seq_start(seq, stmt.span.start, inner);
            self.stmt(stmt, inner);
            self.seq_end(seq, stmt.span.end, inner);
        }
        if let Some(tail) = &block.tail {
            self.seq_start(seq, tail.span.start, inner);
            self.expr(tail, inner);
            self.seq_end(seq, tail.span.end, inner);
        }
        self.seq_comments(seq, block.span.end, inner);
    }

    fn stmt(&mut self, stmt: &Stmt, indent: usize) {
        match &stmt.kind {
            StmtKind::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                self.push(if *mutable { "let mut " } else { "let " });
                self.push(name);
                if let Some(ty) = ty {
                    self.push(": ");
                    self.type_expr(ty);
                }
                self.push(" = ");
                self.expr(value, indent);
            }
            StmtKind::LetElse {
                pattern,
                value,
                else_block,
            } => {
                self.push("let ");
                self.pattern(pattern);
                self.push(" = ");
                self.expr(value, indent);
                self.push(" else ");
                self.block(else_block, indent, false);
            }
            StmtKind::LetPattern { pattern, value } => {
                self.push("let ");
                self.pattern(pattern);
                self.push(" = ");
                self.expr(value, indent);
            }
            StmtKind::Assign { target, op, value } => {
                self.lvalue(target, indent);
                self.push(assign_str(*op));
                self.expr(value, indent);
            }
            StmtKind::For {
                var,
                var2,
                iter,
                body,
            } => {
                self.push("for ");
                self.push(var);
                if let Some(var2) = var2 {
                    self.push(", ");
                    self.push(var2);
                }
                self.push(" in ");
                self.expr(iter, indent);
                self.push(" ");
                self.block(body, indent, true);
            }
            StmtKind::While { cond, body } => {
                self.push("while ");
                self.expr(cond, indent);
                self.push(" ");
                self.block(body, indent, true);
            }
            StmtKind::WhileLet(w) => {
                self.push("while let ");
                self.pattern(&w.pattern);
                self.push(" = ");
                self.expr(&w.value, indent);
                self.push(" ");
                self.block(&w.body, indent, true);
            }
            StmtKind::Break => self.push("break"),
            StmtKind::Continue => self.push("continue"),
            StmtKind::Return(value) => {
                self.push("return");
                if let Some(value) = value {
                    self.push(" ");
                    self.expr(value, indent);
                }
            }
            StmtKind::Expr(expr) => self.expr(expr, indent),
        }
    }

    fn lvalue(&mut self, target: &LValue, indent: usize) {
        self.push(&target.root);
        for step in &target.steps {
            match step {
                LValueStep::Field { name, .. } => {
                    self.push(".");
                    self.push(name);
                }
                LValueStep::Index { index, .. } => {
                    self.push("[");
                    self.expr(index, indent);
                    self.push("]");
                }
            }
        }
    }

    // ----- expressions -------------------------------------------------------

    /// Whether `expr` will be printed across several lines.
    fn is_multiline(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Unit
            | ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::String(_)
            | ExprKind::FString(_)
            | ExprKind::Ident(_)
            | ExprKind::VariantPath { .. } => false,
            ExprKind::List(items) => {
                self.list_multiline(expr.span.start, expr.span.end, items.iter())
            }
            ExprKind::Map(entries) => {
                !entries.is_empty()
                    && (self.region_is_multiline(expr.span.start, expr.span.end)
                        || entries
                            .iter()
                            .any(|(k, v)| self.is_multiline(k) || self.is_multiline(v)))
            }
            ExprKind::RecordInit { fields, .. } => self.list_multiline(
                expr.span.start,
                expr.span.end,
                fields.iter().map(|(_, value, _)| value),
            ),
            ExprKind::Unary { expr: inner, .. }
            | ExprKind::Field { target: inner, .. }
            | ExprKind::Try(inner) => self.is_multiline(inner),
            ExprKind::Binary { left, right, .. }
            | ExprKind::Index {
                target: left,
                index: right,
            } => self.is_multiline(left) || self.is_multiline(right),
            ExprKind::Call { callee, args } => {
                self.is_multiline(callee)
                    || self.list_multiline(callee.span.end, expr.span.end, args.iter())
            }
            ExprKind::MethodCall {
                receiver,
                method_span,
                args,
                ..
            } => {
                self.is_multiline(receiver)
                    || self.list_multiline(method_span.end, expr.span.end, args.iter())
            }
            ExprKind::If { .. } | ExprKind::IfLet { .. } => !self.if_inline(expr),
            ExprKind::Match { arms, .. } => {
                !arms.is_empty() || self.has_comment_in(expr.span.start, expr.span.end)
            }
            ExprKind::Block(block) => !self.block_is_empty(block) && !self.block_inline(block),
            ExprKind::RecordUpdate(update) => self.list_multiline(
                expr.span.start,
                expr.span.end,
                core::iter::once(update.base.as_ref())
                    .chain(update.fields.iter().map(|(_, value, _)| value)),
            ),
            ExprKind::Lambda { body, .. } => self.is_multiline(body),
            ExprKind::Pipe { .. } => {
                let stages = pipe_stages(expr);
                self.pipe_split(&stages) || stages.iter().any(|stage| self.is_multiline(stage))
            }
        }
    }

    /// Whether the source broke a line between any two pipeline stages.
    fn pipe_split(&self, stages: &[&Expr]) -> bool {
        stages
            .windows(2)
            .any(|pair| matches!(pair, [a, b] if self.has_newline(a.span.end, b.span.start)))
    }

    fn list_multiline<'e>(
        &self,
        start: u32,
        end: u32,
        items: impl Iterator<Item = &'e Expr>,
    ) -> bool {
        let mut any = false;
        let mut child = false;
        for item in items {
            any = true;
            child = child || self.is_multiline(item);
        }
        any && (child || self.region_is_multiline(start, end))
    }

    /// Whether an `if` chain prints on one line.
    fn if_inline(&self, expr: &Expr) -> bool {
        let mut cur = expr;
        loop {
            if let ExprKind::Block(block) = &cur.kind {
                return self.block_is_empty(block) || self.block_inline(block);
            }
            let Some((cond, then_block, else_expr)) = if_parts(cur) else {
                return !self.is_multiline(cur);
            };
            if self.is_multiline(cond)
                || !(self.block_is_empty(then_block) || self.block_inline(then_block))
            {
                return false;
            }
            match else_expr {
                Some(next) => cur = next,
                None => return true,
            }
        }
    }

    fn expr(&mut self, expr: &Expr, indent: usize) {
        match &expr.kind {
            ExprKind::Unit => self.push("()"),
            ExprKind::Bool(b) => self.push(if *b { "true" } else { "false" }),
            ExprKind::Int(v) => {
                let text = self.number_text(expr.span, || v.to_string());
                self.push(&text);
            }
            ExprKind::Float(v) => {
                let text = self.number_text(expr.span, || format!("{v:?}"));
                self.push(&text);
            }
            ExprKind::String(s) => {
                let text = self.string_text(expr.span, s);
                self.push(&text);
            }
            ExprKind::FString(parts) => self.fstring(parts, indent),
            ExprKind::Ident(name) => self.push(name),
            ExprKind::VariantPath {
                module,
                enum_name,
                variant_name,
            } => self.path(module.as_deref(), Some(enum_name), variant_name),
            ExprKind::List(items) => {
                let multi = self.is_multiline(expr);
                self.delimited(
                    ListLayout {
                        open: "[",
                        close: "]",
                        multi,
                        end: expr.span.end,
                        indent,
                    },
                    items,
                    |item| item.span,
                    Self::expr,
                );
            }
            ExprKind::Map(entries) => self.map(expr, entries, indent),
            ExprKind::RecordInit {
                module,
                name,
                fields,
            } => {
                if let Some(module) = module {
                    self.push(module);
                    self.push(".");
                }
                self.push(name);
                let multi = self.is_multiline(expr);
                self.delimited(
                    ListLayout {
                        open: "(",
                        close: ")",
                        multi,
                        end: expr.span.end,
                        indent,
                    },
                    fields,
                    |(_, _, span)| *span,
                    |f, (field, value, entry_span), ind| {
                        f.push(field);
                        if !(*entry_span == value.span
                            && matches!(&value.kind, ExprKind::Ident(n) if n == field))
                        {
                            f.push(": ");
                            f.expr(value, ind);
                        }
                    },
                );
            }
            ExprKind::Unary { op, expr: inner } => {
                self.push(match op {
                    UnaryOp::Neg => "-",
                    UnaryOp::Not => "!",
                });
                self.operand(inner, prec(inner) < PREC_UNARY, indent);
            }
            ExprKind::Binary { op, left, right } => {
                let p = binop_prec(*op);
                let left_parens = prec(left) < p || (non_assoc(p) && prec(left) == p);
                self.operand(left, left_parens, indent);
                self.push(binop_str(*op));
                self.operand(right, prec(right) <= p, indent);
            }
            ExprKind::Lambda { params, body } => self.lambda(params, body, indent),
            ExprKind::Pipe { .. } => self.pipe(expr, indent),
            ExprKind::RecordUpdate(update) => self.record_update(expr, update, indent),
            _ => self.postfix_expr(expr, indent),
        }
    }

    fn postfix_expr(&mut self, expr: &Expr, indent: usize) {
        match &expr.kind {
            ExprKind::Field { target, field, .. } => {
                self.postfix_target(target, indent);
                self.push(".");
                self.push(field);
            }
            ExprKind::Index { target, index } => {
                self.postfix_target(target, indent);
                self.push("[");
                self.expr(index, indent);
                self.push("]");
            }
            ExprKind::Call { callee, args } => {
                self.postfix_target(callee, indent);
                let multi = self.list_multiline(callee.span.end, expr.span.end, args.iter());
                self.args(args, multi, expr.span.end, indent);
            }
            ExprKind::MethodCall {
                receiver,
                method,
                method_span,
                args,
            } => {
                self.postfix_target(receiver, indent);
                self.push(".");
                self.push(method);
                let multi = self.list_multiline(method_span.end, expr.span.end, args.iter());
                self.args(args, multi, expr.span.end, indent);
            }
            ExprKind::Try(target) => {
                self.postfix_target(target, indent);
                self.push("?");
            }
            ExprKind::If { .. } | ExprKind::IfLet { .. } => {
                let inline = self.if_inline(expr);
                self.if_chain(expr, indent, inline);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.push("match ");
                self.expr(scrutinee, indent);
                if !self.is_multiline(expr) {
                    self.push(" {}");
                    return;
                }
                self.push(" {\n");
                let inner = indent.saturating_add(1);
                let mut seq = Seq::default();
                for arm in arms {
                    self.seq_start(&mut seq, arm.span.start, inner);
                    self.pattern(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        self.push(" if ");
                        self.expr(guard, inner);
                    }
                    self.push(" => ");
                    self.expr(&arm.body, inner);
                    self.push(",");
                    self.seq_end(&mut seq, arm.span.end, inner);
                }
                self.seq_comments(&mut seq, expr.span.end, inner);
                self.indent(indent);
                self.push("}");
            }
            ExprKind::Block(block) => self.block(block, indent, true),
            // Every other kind is printed by `expr`, which only delegates the kinds above.
            _ => {}
        }
    }

    fn lambda(&mut self, params: &[(String, Option<TypeExpr>, Span)], body: &Expr, indent: usize) {
        self.push("|");
        for (i, (name, ty, _)) in params.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            self.push(name);
            if let Some(ty) = ty {
                self.push(": ");
                self.type_expr(ty);
            }
        }
        self.push("| ");
        self.expr(body, indent);
    }

    /// Print a pipeline, one stage per line when the source split it.
    fn pipe(&mut self, expr: &Expr, indent: usize) {
        let stages = pipe_stages(expr);
        let split = self.pipe_split(&stages);
        let Some((first, rest)) = stages.split_first() else {
            return;
        };
        self.operand(first, prec(first) < PREC_PIPE, indent);
        let inner = indent.saturating_add(1);
        for stage in rest {
            if split {
                self.out.push('\n');
                while let Some((_, text)) = self.next_comment_before(stage.span.start) {
                    self.next = self.next.saturating_add(1);
                    self.indent(inner);
                    self.push(&text);
                    self.out.push('\n');
                }
                self.indent(inner);
                self.push("|> ");
                self.operand(stage, prec(stage) <= PREC_PIPE, inner);
            } else {
                self.push(" |> ");
                self.operand(stage, prec(stage) <= PREC_PIPE, indent);
            }
        }
    }

    fn record_update(&mut self, expr: &Expr, update: &RecordUpdateExpr, indent: usize) {
        self.path(update.module.as_deref(), None, &update.name);
        let mut parts = alloc::vec![UpdatePart::Base(&update.base)];
        parts.extend(update.fields.iter().map(UpdatePart::Field));
        let multi = self.is_multiline(expr);
        self.delimited(
            ListLayout {
                open: "(",
                close: ")",
                multi,
                end: expr.span.end,
                indent,
            },
            &parts,
            |part| match part {
                UpdatePart::Base(base) => base.span,
                UpdatePart::Field((_, _, span)) => *span,
            },
            |f, part, ind| match part {
                UpdatePart::Base(base) => {
                    f.push("..");
                    f.expr(base, ind);
                }
                UpdatePart::Field((field, value, entry_span)) => {
                    f.push(field);
                    if !(*entry_span == value.span
                        && matches!(&value.kind, ExprKind::Ident(n) if n == field))
                    {
                        f.push(": ");
                        f.expr(value, ind);
                    }
                }
            },
        );
    }

    fn operand(&mut self, expr: &Expr, parens: bool, indent: usize) {
        if parens {
            self.push("(");
            self.expr(expr, indent);
            self.push(")");
        } else {
            self.expr(expr, indent);
        }
    }

    fn postfix_target(&mut self, expr: &Expr, indent: usize) {
        self.operand(expr, prec(expr) < PREC_POSTFIX, indent);
    }

    fn args(&mut self, args: &[Expr], multi: bool, end: u32, indent: usize) {
        self.delimited(
            ListLayout {
                open: "(",
                close: ")",
                multi,
                end,
                indent,
            },
            args,
            |arg| arg.span,
            Self::expr,
        );
    }

    fn map(&mut self, expr: &Expr, entries: &[(Expr, Expr)], indent: usize) {
        if entries.is_empty() {
            self.push("[:]");
            return;
        }
        let multi = self.is_multiline(expr);
        self.delimited(
            ListLayout {
                open: "[",
                close: "]",
                multi,
                end: expr.span.end,
                indent,
            },
            entries,
            |(k, v)| k.span.merge(v.span),
            |f, (k, v), ind| {
                f.expr(k, ind);
                f.push(": ");
                f.expr(v, ind);
            },
        );
    }

    /// Print a delimited, comma-separated list, one element per line when `multi`.
    fn delimited<E>(
        &mut self,
        layout: ListLayout,
        items: &[E],
        span_of: impl Fn(&E) -> Span,
        mut render: impl FnMut(&mut Self, &E, usize),
    ) {
        let ListLayout {
            open,
            close,
            multi,
            end,
            indent,
        } = layout;
        self.push(open);
        if multi {
            let inner = indent.saturating_add(1);
            self.out.push('\n');
            let mut seq = Seq::default();
            for item in items {
                let span = span_of(item);
                self.seq_start(&mut seq, span.start, inner);
                render(self, item, inner);
                self.push(",");
                self.seq_end(&mut seq, span.end, inner);
            }
            self.seq_comments(&mut seq, end, inner);
            self.indent(indent);
        } else {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    self.push(", ");
                }
                render(self, item, indent);
            }
        }
        self.push(close);
    }

    fn if_chain(&mut self, expr: &Expr, indent: usize, inline: bool) {
        let Some((cond, then_block, else_expr)) = if_parts(expr) else {
            self.expr(expr, indent);
            return;
        };
        self.push("if ");
        if let ExprKind::IfLet { pattern, .. } = &expr.kind {
            self.push("let ");
            self.pattern(pattern);
            self.push(" = ");
        }
        self.expr(cond, indent);
        self.push(" ");
        self.block(then_block, indent, inline);
        if let Some(else_expr) = else_expr {
            self.push(" else ");
            match &else_expr.kind {
                ExprKind::Block(block) => self.block(block, indent, inline),
                _ => self.if_chain(else_expr, indent, inline),
            }
        }
    }

    fn fstring(&mut self, parts: &[StringPart], indent: usize) {
        self.push("f\"");
        for part in parts {
            match part {
                StringPart::Literal(text) => push_escaped(&mut self.out, text, true),
                StringPart::Expr(expr) => {
                    self.push("{");
                    self.expr(expr, indent);
                    self.push("}");
                }
                StringPart::Formatted { expr, spec } => {
                    self.push("{");
                    self.expr(expr, indent);
                    self.push(":");
                    self.push(&spec.canonical_text());
                    self.push("}");
                }
            }
        }
        self.push("\"");
    }

    fn path(&mut self, module: Option<&str>, enum_name: Option<&str>, name: &str) {
        if let Some(module) = module {
            self.push(module);
            self.push(".");
        }
        if let Some(enum_name) = enum_name {
            self.push(enum_name);
            self.push("::");
        }
        self.push(name);
    }

    fn pattern(&mut self, pattern: &Pattern) {
        match &pattern.kind {
            PatternKind::Wildcard => self.push("_"),
            PatternKind::Or(alternatives) => {
                for (i, alternative) in alternatives.iter().enumerate() {
                    if i > 0 {
                        self.push(" | ");
                    }
                    self.pattern(alternative);
                }
            }
            PatternKind::Record {
                module,
                name,
                fields,
                has_rest,
            } => {
                self.path(module.as_deref(), None, name);
                self.push("(");
                for (i, (field, sub, _)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.push(field);
                    if !matches!(&sub.kind, PatternKind::Binding(n) if n == field) {
                        self.push(": ");
                        self.pattern(sub);
                    }
                }
                if *has_rest {
                    if !fields.is_empty() {
                        self.push(", ");
                    }
                    self.push("..");
                }
                self.push(")");
            }
            PatternKind::Binding(name) => self.push(name),
            PatternKind::Bool(b) => self.push(if *b { "true" } else { "false" }),
            PatternKind::Int(v) => {
                let text = self.number_text(pattern.span, || v.to_string());
                self.push(&text);
            }
            PatternKind::IntRange {
                start,
                end,
                inclusive,
            } => {
                let sep = if *inclusive { "..=" } else { ".." };
                let text = self.int_range_text(pattern.span, *start, *end, sep);
                self.push(&text);
            }
            PatternKind::String(s) => {
                let text = self.string_text(pattern.span, s);
                self.push(&text);
            }
            PatternKind::Variant {
                module,
                enum_name,
                variant_name,
                args,
            } => {
                self.path(module.as_deref(), enum_name.as_deref(), variant_name);
                let bare_call = enum_name.is_none() && variant_name != "None";
                if !args.is_empty() || bare_call {
                    self.push("(");
                    for (i, arg) in args.iter().enumerate() {
                        if i > 0 {
                            self.push(", ");
                        }
                        self.pattern(arg);
                    }
                    self.push(")");
                }
            }
        }
    }
}
