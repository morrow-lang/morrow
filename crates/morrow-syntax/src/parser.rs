//! Recursive-descent parser for Morrow v0.2.
//!
//! The parser is bounded: source size, syntax nesting depth, and diagnostic count
//! all come from [`CompileLimits`], so hostile input cannot overflow the stack.
//!
//! Syntax diagnostic codes:
//!
//! - `E0013`: integer literal out of range (`9223372036854775808` without unary `-`).
//! - `E0016`: malformed `f"..."` interpolation expression.
//! - `E0020`: syntax nesting exceeds `max_syntax_depth`.
//! - `E0021`: source exceeds `max_source_bytes`.
//! - `E0030`: unexpected token.
//! - `E0031`: invalid assignment target.
//! - `E0032`: chained non-associative operator.
//! - `E0034`: invalid `const` value.
//!
//! Recovery: a postfix `.` that is not followed by a field or method name reports
//! `E0030` but keeps the receiver expression, so editors can still type the receiver
//! (for example to offer dot-completions on `value.`).
//!
//! Contextual keywords: `test` starts a top-level test item only when followed
//! by a string literal, and `mock` starts a mock declaration only at the start
//! of a test block and when followed by an identifier.
//!
//! Module-qualified calls: when `m` names a module imported with `import m`,
//! `m.f(args)` parses as [`ExprKind::Call`] whose callee is
//! `ExprKind::Field { target: Ident(m), field: f }`. Otherwise `x.f(args)` parses
//! as [`ExprKind::MethodCall`].

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use morrow_core::{CompileLimits, Diagnostic, SourceId, Span};

use crate::ast::{
    AssignOp, BinOp, Block, ConstDecl, ConstLit, ConstStr, EnumDecl, ExpectConstDecl, ExpectFnDecl,
    Expr, ExprKind, ExternFnDecl, FieldDecl, FnDecl, Ident, ImportDecl, Item, LValue, LValueStep,
    MatchArm, MockDecl, Module, Param, Pattern, PatternKind, RecordDecl, RecordUpdateExpr, Stmt,
    StmtKind, StringPart, TestDecl, TypeAliasDecl, TypeExpr, TypeExprKind, UnaryOp, VariantDecl,
    WhileLetStmt,
};
use crate::lexer::{lex, lex_with_base};
use crate::token::{FStringTokenPart, Token, TokenKind as T};

static EOF_KIND: T = T::Eof;

/// Parse UTF-8 Morrow source text into an AST `Module`.
///
/// Diagnostics are appended to `diags`; at most `limits.max_diagnostics` are added.
pub fn parse(
    source: SourceId,
    text: &str,
    limits: &CompileLimits,
    diags: &mut Vec<Diagnostic>,
) -> Module {
    let len = u32::try_from(text.len()).ok();
    let Some(len) = len.filter(|_| text.len() <= limits.max_source_bytes) else {
        if limits.max_diagnostics > 0 {
            diags.push(Diagnostic::error(
                "E0021",
                Span::new(source, 0, 0),
                format!(
                    "source is {} bytes, exceeding the limit of {} bytes",
                    text.len(),
                    limits.max_source_bytes
                ),
            ));
        }
        return Module {
            items: Vec::new(),
            span: Span::new(source, 0, 0),
        };
    };
    let mut lex_diags = Vec::new();
    let mut tokens = lex(source, text, &mut lex_diags);
    tokens.retain(|t| !matches!(t.kind, T::Comment(_)));
    let mut parser = Parser::new(source, tokens, limits, diags);
    for diag in lex_diags {
        parser.report(diag);
    }
    let items = parser.parse_items();
    Module {
        items,
        span: Span::new(source, 0, len),
    }
}

/// Newline significance context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Inside `(...)` or `[...]`: newlines are insignificant.
    Delim,
    /// Inside `{...}`: newlines terminate statements.
    Block,
}

/// Binary precedence levels, lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Or,
    And,
    Equality,
    Compare,
    Range,
    Additive,
    Multiplicative,
}

impl Level {
    const fn next(self) -> Option<Self> {
        match self {
            Self::Or => Some(Self::And),
            Self::And => Some(Self::Equality),
            Self::Equality => Some(Self::Compare),
            Self::Compare => Some(Self::Range),
            Self::Range => Some(Self::Additive),
            Self::Additive => Some(Self::Multiplicative),
            Self::Multiplicative => None,
        }
    }

    const fn non_assoc(self) -> bool {
        matches!(self, Self::Equality | Self::Compare | Self::Range)
    }

    const fn op(self, kind: &T) -> Option<BinOp> {
        let op = match (self, kind) {
            (Self::Or, T::PipePipe) => BinOp::Or,
            (Self::And, T::AmpAmp) => BinOp::And,
            (Self::Equality, T::EqEq) => BinOp::Eq,
            (Self::Equality, T::BangEq) => BinOp::NotEq,
            (Self::Compare, T::Lt) => BinOp::Lt,
            (Self::Compare, T::LtEq) => BinOp::LtEq,
            (Self::Compare, T::Gt) => BinOp::Gt,
            (Self::Compare, T::GtEq) => BinOp::GtEq,
            (Self::Range, T::DotDot) => BinOp::Range,
            (Self::Range, T::DotDotEq) => BinOp::RangeInclusive,
            (Self::Additive, T::Plus) => BinOp::Add,
            (Self::Additive, T::Minus) => BinOp::Sub,
            (Self::Multiplicative, T::Star) => BinOp::Mul,
            (Self::Multiplicative, T::Slash) => BinOp::Div,
            (Self::Multiplicative, T::Percent) => BinOp::Rem,
            _ => return None,
        };
        Some(op)
    }
}

/// Tokens after which a newline does not end a statement.
const fn suppresses_newline(kind: &T) -> bool {
    matches!(
        kind,
        T::Plus
            | T::Minus
            | T::Star
            | T::Slash
            | T::Percent
            | T::EqEq
            | T::BangEq
            | T::Lt
            | T::LtEq
            | T::Gt
            | T::GtEq
            | T::AmpAmp
            | T::PipePipe
            | T::DotDot
            | T::DotDotEq
            | T::Pipe
            | T::PipeGt
            | T::Comma
            | T::Eq
            | T::Arrow
            | T::FatArrow
            | T::PlusEq
            | T::MinusEq
            | T::StarEq
            | T::SlashEq
            | T::PercentEq
            | T::Colon
    )
}

const fn is_item_start(kind: &T) -> bool {
    matches!(
        kind,
        T::Import | T::Pub | T::Const | T::Record | T::Enum | T::Fn | T::Extern | T::Type
    )
}

const fn assign_op(kind: &T) -> Option<AssignOp> {
    match kind {
        T::Eq => Some(AssignOp::Assign),
        T::PlusEq => Some(AssignOp::AddAssign),
        T::MinusEq => Some(AssignOp::SubAssign),
        T::StarEq => Some(AssignOp::MulAssign),
        T::SlashEq => Some(AssignOp::DivAssign),
        T::PercentEq => Some(AssignOp::RemAssign),
        _ => None,
    }
}

/// Lambda parameter: name, optional type annotation, and span.
type LambdaParam = (String, Option<TypeExpr>, Span);

/// Human-readable description of a token for diagnostics.
fn describe(kind: &T) -> String {
    let s = match kind {
        T::Import => "`import`",
        T::Pub => "`pub`",
        T::Const => "`const`",
        T::Record => "`record`",
        T::Enum => "`enum`",
        T::Fn => "`fn`",
        T::Extern => "`extern`",
        T::Let => "`let`",
        T::Mut => "`mut`",
        T::If => "`if`",
        T::Else => "`else`",
        T::Match => "`match`",
        T::For => "`for`",
        T::In => "`in`",
        T::While => "`while`",
        T::Break => "`break`",
        T::Continue => "`continue`",
        T::Return => "`return`",
        T::True => "`true`",
        T::False => "`false`",
        T::Type => "`type`",
        T::Ident(name) => return format!("identifier `{name}`"),
        T::Int(_) | T::IntMinMagnitude => "integer literal",
        T::Float(_) => "float literal",
        T::String(_) => "string literal",
        T::FString(_) => "f-string literal",
        T::LParen => "`(`",
        T::RParen => "`)`",
        T::LBrace => "`{`",
        T::RBrace => "`}`",
        T::LBracket => "`[`",
        T::RBracket => "`]`",
        T::Comma => "`,`",
        T::Colon => "`:`",
        T::ColonColon => "`::`",
        T::Semi => "`;`",
        T::Dot => "`.`",
        T::DotDot => "`..`",
        T::DotDotEq => "`..=`",
        T::Pipe => "`|`",
        T::PipeGt => "`|>`",
        T::Arrow => "`->`",
        T::FatArrow => "`=>`",
        T::Question => "`?`",
        T::Plus => "`+`",
        T::Minus => "`-`",
        T::Star => "`*`",
        T::Slash => "`/`",
        T::Percent => "`%`",
        T::Bang => "`!`",
        T::Eq => "`=`",
        T::EqEq => "`==`",
        T::BangEq => "`!=`",
        T::Lt => "`<`",
        T::LtEq => "`<=`",
        T::Gt => "`>`",
        T::GtEq => "`>=`",
        T::AmpAmp => "`&&`",
        T::PipePipe => "`||`",
        T::PlusEq => "`+=`",
        T::MinusEq => "`-=`",
        T::StarEq => "`*=`",
        T::SlashEq => "`/=`",
        T::PercentEq => "`%=`",
        T::Newline => "newline",
        T::Comment(_) => "comment",
        T::Eof => "end of file",
    };
    s.to_string()
}

/// Local binding names of every `import a.b [as alias]` declaration in `tokens`.
///
/// Used before parsing so `m.f(args)` can be recognized as a module-qualified call.
fn import_bindings(tokens: &[Token]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(token) = tokens.get(i) {
        i = i.saturating_add(1);
        if !matches!(token.kind, T::Import) {
            continue;
        }
        let mut last: Option<&String> = None;
        while let Some(T::Ident(name)) = tokens.get(i).map(|t| &t.kind) {
            last = Some(name);
            i = i.saturating_add(1);
            if matches!(tokens.get(i).map(|t| &t.kind), Some(T::Dot)) {
                i = i.saturating_add(1);
            } else {
                break;
            }
        }
        if let (Some(T::Ident(word)), Some(T::Ident(alias))) = (
            tokens.get(i).map(|t| &t.kind),
            tokens.get(i.saturating_add(1)).map(|t| &t.kind),
        ) && word == "as"
        {
            last = Some(alias);
            i = i.saturating_add(2);
        }
        if let Some(name) = last {
            out.push(name.clone());
        }
    }
    out
}

struct Parser<'d> {
    source: SourceId,
    tokens: Vec<Token>,
    pos: usize,
    prev_end: u32,
    prev_suppresses: bool,
    modes: Vec<Mode>,
    depth: u32,
    max_depth: u32,
    max_diags: usize,
    emitted: usize,
    aborted: bool,
    imports: Vec<String>,
    diags: &'d mut Vec<Diagnostic>,
}

impl<'d> Parser<'d> {
    fn new(
        source: SourceId,
        tokens: Vec<Token>,
        limits: &CompileLimits,
        diags: &'d mut Vec<Diagnostic>,
    ) -> Self {
        let imports = import_bindings(&tokens);
        Self {
            source,
            tokens,
            pos: 0,
            prev_end: 0,
            prev_suppresses: false,
            modes: Vec::new(),
            depth: 0,
            max_depth: limits.max_syntax_depth,
            max_diags: limits.max_diagnostics,
            emitted: 0,
            aborted: false,
            imports,
            diags,
        }
    }

    // ----- diagnostics -------------------------------------------------------

    fn report(&mut self, diag: Diagnostic) {
        if self.aborted {
            return;
        }
        if self.emitted >= self.max_diags {
            self.aborted = true;
            return;
        }
        self.diags.push(diag);
        self.emitted = self.emitted.saturating_add(1);
        if self.emitted >= self.max_diags {
            self.aborted = true;
        }
    }

    fn error(&mut self, code: &'static str, span: Span, message: impl Into<String>) {
        self.report(Diagnostic::error(code, span, message));
    }

    fn error_expected(&mut self, what: &str) {
        let span = self.peek_span();
        let found = describe(self.peek());
        self.error("E0030", span, format!("expected {what}, found {found}"));
    }

    // ----- token access ------------------------------------------------------

    const fn eof_index(&self) -> usize {
        self.tokens.len().saturating_sub(1)
    }

    fn kind_at(&self, i: usize) -> &T {
        self.tokens.get(i).map_or(&EOF_KIND, |t| &t.kind)
    }

    fn span_at(&self, i: usize) -> Span {
        self.tokens
            .get(i)
            .or_else(|| self.tokens.last())
            .map_or_else(|| Span::new(self.source, 0, 0), |t| t.span)
    }

    fn skip_newlines_from(&self, mut i: usize) -> usize {
        while matches!(self.kind_at(i), T::Newline) {
            i = i.saturating_add(1);
        }
        i
    }

    fn in_delim(&self) -> bool {
        matches!(self.modes.last(), Some(Mode::Delim))
    }

    /// Index of the next significant token, applying the newline suppression rules.
    fn effective(&self) -> usize {
        if self.aborted {
            return self.eof_index();
        }
        let next = self.skip_newlines_from(self.pos);
        if next == self.pos
            || self.prev_suppresses
            || self.in_delim()
            || matches!(self.kind_at(next), T::Dot | T::Else | T::PipeGt)
        {
            next
        } else {
            self.pos
        }
    }

    fn peek(&self) -> &T {
        self.kind_at(self.effective())
    }

    fn peek_span(&self) -> Span {
        self.span_at(self.effective())
    }

    fn at(&self, kind: &T) -> bool {
        self.peek() == kind
    }

    fn bump(&mut self) -> Token {
        let i = self.effective();
        let token = self.tokens.get(i).cloned().unwrap_or_else(|| Token {
            kind: T::Eof,
            span: self.span_at(i),
        });
        if !matches!(token.kind, T::Eof) {
            self.pos = i.saturating_add(1);
        }
        self.prev_end = token.span.end;
        self.prev_suppresses = suppresses_newline(&token.kind);
        token
    }

    fn eat(&mut self, kind: &T) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &T, what: &str) -> Option<Token> {
        if self.at(kind) {
            Some(self.bump())
        } else {
            self.error_expected(what);
            None
        }
    }

    fn expect_ident(&mut self, what: &str) -> Option<(String, Span)> {
        if let T::Ident(name) = self.peek() {
            let name = name.clone();
            let token = self.bump();
            Some((name, token.span))
        } else {
            self.error_expected(what);
            None
        }
    }

    /// Allow newlines before a mandatory `{`.
    fn skip_newlines_before_brace(&mut self) {
        let next = self.skip_newlines_from(self.pos);
        if matches!(self.kind_at(next), T::LBrace) {
            self.pos = next;
        }
    }

    fn skip_separators(&mut self) {
        while !self.aborted && matches!(self.kind_at(self.pos), T::Newline | T::Semi) {
            self.pos = self.pos.saturating_add(1);
            self.prev_suppresses = false;
        }
    }

    fn span_from(&self, start: Span) -> Span {
        Span::new(self.source, start.start, self.prev_end.max(start.start))
    }

    // ----- nesting -----------------------------------------------------------

    /// Run `f` and restore the nesting depth afterwards.
    fn guarded<R>(&mut self, f: impl FnOnce(&mut Self) -> Option<R>) -> Option<R> {
        let saved = self.depth;
        let result = f(self);
        self.depth = saved;
        result
    }

    /// Increase nesting depth, failing with `E0020` past the limit.
    fn grow(&mut self, span: Span) -> Option<()> {
        if self.depth >= self.max_depth {
            let max = self.max_depth;
            self.error(
                "E0020",
                span,
                format!("syntax nesting exceeds the limit of {max}"),
            );
            self.aborted = true;
            return None;
        }
        self.depth = self.depth.saturating_add(1);
        Some(())
    }

    fn with_mode<R>(&mut self, mode: Mode, f: impl FnOnce(&mut Self) -> Option<R>) -> Option<R> {
        self.modes.push(mode);
        let result = f(self);
        self.modes.pop();
        result
    }

    /// Parse a comma-separated list up to and including `close`.
    ///
    /// The opening delimiter must already be consumed; runs in delimiter mode.
    fn comma_list<R>(
        &mut self,
        close: &T,
        close_name: &str,
        mut item: impl FnMut(&mut Self) -> Option<R>,
    ) -> Option<(Vec<R>, Span)> {
        self.with_mode(Mode::Delim, |p| {
            let mut out = Vec::new();
            while !p.at(close) {
                if matches!(p.peek(), T::Eof) {
                    p.error_expected(close_name);
                    return None;
                }
                out.push(item(p)?);
                if !p.eat(&T::Comma) {
                    break;
                }
            }
            let end = p.expect(close, close_name)?;
            Some((out, end.span))
        })
    }

    // ----- recovery ----------------------------------------------------------

    /// Skip to the next item keyword at brace depth zero after a failed item.
    fn recover_item(&mut self, start: usize) {
        let min = self.pos.max(start.saturating_add(1));
        let mut braces: u32 = 0;
        let mut i = start;
        loop {
            let kind = self.kind_at(i);
            if matches!(kind, T::Eof)
                || (i >= min
                    && braces == 0
                    && (is_item_start(kind) || self.is_test_start(i) || self.is_expect_start(i)))
            {
                break;
            }
            match kind {
                T::LBrace => braces = braces.saturating_add(1),
                T::RBrace => braces = braces.saturating_sub(1),
                _ => {}
            }
            i = i.saturating_add(1);
        }
        self.pos = i;
        self.prev_suppresses = false;
    }

    /// Skip to the end of a failed statement without consuming an enclosing `}`.
    fn recover_stmt(&mut self, start: usize) {
        let min = self.pos.max(start.saturating_add(1));
        let mut braces: u32 = 0;
        let mut parens: u32 = 0;
        let mut i = start;
        loop {
            let kind = self.kind_at(i);
            if matches!(kind, T::Eof) {
                break;
            }
            if i >= min && braces == 0 {
                let at_end = (parens == 0 && matches!(kind, T::Newline | T::Semi))
                    || matches!(kind, T::RBrace)
                    || is_item_start(kind);
                if at_end {
                    break;
                }
            }
            match kind {
                T::LBrace => braces = braces.saturating_add(1),
                T::RBrace => braces = braces.saturating_sub(1),
                T::LParen | T::LBracket => parens = parens.saturating_add(1),
                T::RParen | T::RBracket => parens = parens.saturating_sub(1),
                _ => {}
            }
            i = i.saturating_add(1);
        }
        self.pos = i;
        self.prev_suppresses = false;
    }

    // ----- items -------------------------------------------------------------

    /// Whether token `i` starts a contextual `test "name"` item.
    fn is_test_start(&self, i: usize) -> bool {
        matches!(self.kind_at(i), T::Ident(name) if name == "test")
            && matches!(self.kind_at(i.saturating_add(1)), T::String(_))
    }

    /// Whether token `i` starts a contextual `expect pub ...` contract item.
    ///
    /// `expect` is not a keyword: only `expect` directly followed by `pub` at item level
    /// starts a contract, so locals, functions, and methods named `expect` keep working.
    fn is_expect_start(&self, i: usize) -> bool {
        matches!(self.kind_at(i), T::Ident(name) if name == "expect")
            && matches!(self.kind_at(i.saturating_add(1)), T::Pub)
    }

    fn parse_items(&mut self) -> Vec<Item> {
        let mut items = Vec::new();
        loop {
            self.skip_separators();
            if matches!(self.peek(), T::Eof) {
                break;
            }
            let start = self.pos;
            match self.parse_item() {
                Some(item) => items.push(item),
                None => self.recover_item(start),
            }
        }
        items
    }

    fn parse_item(&mut self) -> Option<Item> {
        let start = self.peek_span();
        if self.is_expect_start(self.effective()) {
            return self.parse_expect(start);
        }
        let is_pub = self.eat(&T::Pub);
        match self.peek() {
            T::Import if !is_pub => self.parse_import(start).map(Item::Import),
            T::Type => self.parse_type_alias(start, is_pub).map(Item::TypeAlias),
            T::Const => self.parse_const(start, is_pub).map(Item::Const),
            T::Record => self.parse_record(start, is_pub).map(Item::Record),
            T::Enum => self.parse_enum(start, is_pub).map(Item::Enum),
            T::Fn => self.parse_fn(start, is_pub).map(Item::Fn),
            T::Ident(_) if !is_pub && self.is_test_start(self.effective()) => {
                self.parse_test(start).map(Item::Test)
            }
            T::Extern => {
                self.bump();
                self.expect(&T::Fn, "`fn` after `extern`")?;
                let (name, params, ret_ty) = self.parse_signature()?;
                Some(Item::ExternFn(ExternFnDecl {
                    is_pub,
                    name,
                    params,
                    ret_ty,
                    span: self.span_from(start),
                }))
            }
            _ => {
                self.error_expected(
                    "an item (`import`, `const`, `type`, `record`, `enum`, `fn`, `extern fn`, or `test`)",
                );
                None
            }
        }
    }

    /// Parse `expect pub fn name(params) [-> Ret]` or `expect pub const NAME[?]: Type`;
    /// the current tokens are `expect pub`.
    fn parse_expect(&mut self, start: Span) -> Option<Item> {
        self.bump();
        self.bump();
        match self.peek() {
            T::Fn => {
                self.bump();
                let (name, params, ret_ty) = self.parse_signature()?;
                Some(Item::ExpectFn(ExpectFnDecl {
                    name,
                    params,
                    ret_ty,
                    span: self.span_from(start),
                }))
            }
            T::Const => {
                self.bump();
                let (name, _) = self.expect_ident("constant name")?;
                let optional = self.eat(&T::Question);
                self.expect(&T::Colon, "`:` and a type after the expected constant name")?;
                let ty = self.parse_type()?;
                Some(Item::ExpectConst(ExpectConstDecl {
                    name,
                    optional,
                    ty,
                    span: self.span_from(start),
                }))
            }
            _ => {
                self.error_expected("`fn` or `const` after `expect pub`");
                None
            }
        }
    }

    /// Parse `import a.b [as alias]`; the current token is `import`.
    fn parse_import(&mut self, start: Span) -> Option<ImportDecl> {
        self.bump();
        let (first, first_span) = self.expect_ident("module name after `import`")?;
        let mut path = alloc::vec![Ident {
            name: first,
            span: first_span,
        }];
        while self.at(&T::Dot) {
            self.bump();
            let (name, span) = self.expect_ident("module path segment after `.`")?;
            path.push(Ident { name, span });
        }
        let alias = if matches!(self.peek(), T::Ident(word) if word == "as") {
            self.bump();
            let (name, span) = self.expect_ident("alias name after `as`")?;
            Some(Ident { name, span })
        } else {
            None
        };
        Some(ImportDecl {
            path,
            alias,
            span: self.span_from(start),
        })
    }

    /// Parse `type Name = TypeExpr`; the current token is `type`.
    fn parse_type_alias(&mut self, start: Span, is_pub: bool) -> Option<TypeAliasDecl> {
        self.bump();
        let (name, _) = self.expect_ident("type alias name")?;
        self.expect(&T::Eq, "`=`")?;
        let ty = self.parse_type()?;
        Some(TypeAliasDecl {
            is_pub,
            name,
            ty,
            span: self.span_from(start),
        })
    }

    fn parse_const(&mut self, start: Span, is_pub: bool) -> Option<ConstDecl> {
        self.bump();
        let (name, _) = self.expect_ident("constant name")?;
        let ty = if self.eat(&T::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&T::Eq, "`=`")?;
        let value = if self.at(&T::LBracket) {
            self.parse_const_list(ty.is_some())?
        } else {
            self.parse_const_lit()?
        };
        Some(ConstDecl {
            is_pub,
            name,
            ty,
            value,
            span: self.span_from(start),
        })
    }

    fn parse_const_lit(&mut self) -> Option<ConstLit> {
        let span = self.peek_span();
        let kind = self.peek().clone();
        let value = match kind {
            T::LParen => {
                self.bump();
                self.with_mode(Mode::Delim, |p| p.expect(&T::RParen, "`)`"))?;
                ConstLit::Unit
            }
            T::True => ConstLit::Bool(true),
            T::False => ConstLit::Bool(false),
            T::Int(v) => ConstLit::Int(v),
            T::Float(v) => ConstLit::Float(v),
            T::String(s) => ConstLit::String(s),
            T::IntMinMagnitude => {
                self.int_min_error(span);
                ConstLit::Int(0)
            }
            T::Minus => {
                self.bump();
                let value = match self.peek() {
                    T::Int(v) => ConstLit::Int(v.saturating_neg()),
                    T::IntMinMagnitude => ConstLit::Int(i64::MIN),
                    T::Float(v) => ConstLit::Float(-*v),
                    _ => {
                        self.const_error(span);
                        return None;
                    }
                };
                self.bump();
                return Some(value);
            }
            _ => {
                self.const_error(span);
                return None;
            }
        };
        if !matches!(value, ConstLit::Unit) {
            self.bump();
        }
        Some(value)
    }

    /// Parse a `List<String>` constant literal; the current token is `[`.
    fn parse_const_list(&mut self, annotated: bool) -> Option<ConstLit> {
        let open = self.bump();
        if !annotated {
            self.error(
                "E0034",
                open.span,
                "a list `const` needs an explicit `List<String>` type annotation",
            );
        }
        let (items, _) = self.comma_list(&T::RBracket, "`]`", |p| {
            let span = p.peek_span();
            if let T::String(value) = p.peek().clone() {
                p.bump();
                Some(ConstStr { value, span })
            } else {
                p.error(
                    "E0034",
                    span,
                    "list `const` elements must be plain String literals",
                );
                None
            }
        })?;
        Some(ConstLit::StringList(items))
    }

    fn const_error(&mut self, span: Span) {
        self.error(
            "E0034",
            span,
            "`const` value must be a Unit, Bool, Int, Float, or plain String literal",
        );
    }

    fn int_min_error(&mut self, span: Span) {
        self.error(
            "E0013",
            span,
            "integer literal out of range for `Int`; `9223372036854775808` is only valid directly after unary `-`",
        );
    }

    fn parse_record(&mut self, start: Span, is_pub: bool) -> Option<RecordDecl> {
        self.bump();
        let (name, _) = self.expect_ident("record name")?;
        let fields = self.braced_members("field", |p| {
            let (name, name_span) = p.expect_ident("field name")?;
            p.expect(&T::Colon, "`:`")?;
            let ty = p.parse_type()?;
            let default = if p.eat(&T::Eq) {
                Some(p.parse_expr()?)
            } else {
                None
            };
            Some(FieldDecl {
                name,
                ty,
                default,
                span: p.span_from(name_span),
            })
        })?;
        Some(RecordDecl {
            is_pub,
            name,
            fields,
            span: self.span_from(start),
        })
    }

    fn parse_enum(&mut self, start: Span, is_pub: bool) -> Option<EnumDecl> {
        self.bump();
        let (name, _) = self.expect_ident("enum name")?;
        let variants = self.braced_members("variant", |p| {
            let (name, name_span) = p.expect_ident("variant name")?;
            let payload = if p.eat(&T::LParen) {
                p.comma_list(&T::RParen, "`)`", Self::parse_type)?.0
            } else {
                Vec::new()
            };
            Some(VariantDecl {
                name,
                payload,
                span: p.span_from(name_span),
            })
        })?;
        Some(EnumDecl {
            is_pub,
            name,
            variants,
            span: self.span_from(start),
        })
    }

    /// Parse `{ member [,] ... }` where members are separated by `,` and/or newlines.
    fn braced_members<R>(
        &mut self,
        what: &str,
        mut member: impl FnMut(&mut Self) -> Option<R>,
    ) -> Option<Vec<R>> {
        self.skip_newlines_before_brace();
        self.expect(&T::LBrace, "`{`")?;
        self.with_mode(Mode::Block, |p| {
            let mut out = Vec::new();
            loop {
                p.skip_newlines();
                if p.at(&T::RBrace) || matches!(p.peek(), T::Eof) {
                    break;
                }
                out.push(member(p)?);
                if !p.eat(&T::Comma) && !matches!(p.kind_at(p.pos), T::Newline) && !p.at(&T::RBrace)
                {
                    p.error_expected(&format!("`,` or newline after {what}"));
                    return None;
                }
            }
            p.expect(&T::RBrace, "`}`")?;
            Some(out)
        })
    }

    fn skip_newlines(&mut self) {
        if !self.aborted {
            self.pos = self.skip_newlines_from(self.pos);
            self.prev_suppresses = false;
        }
    }

    fn parse_fn(&mut self, start: Span, is_pub: bool) -> Option<FnDecl> {
        self.bump();
        let (name, params, ret_ty) = self.parse_signature()?;
        let body = self.parse_block()?;
        Some(FnDecl {
            is_pub,
            name,
            params,
            ret_ty,
            body,
            span: self.span_from(start),
        })
    }

    /// Parse `test "name"[(params)] { mock ... stmts }`; the current token is `test`.
    fn parse_test(&mut self, start: Span) -> Option<TestDecl> {
        self.bump();
        let name = match self.bump().kind {
            T::String(name) => name,
            _ => String::new(),
        };
        self.guarded(|p| {
            let params = if p.eat(&T::LParen) {
                p.parse_params()?
            } else {
                Vec::new()
            };
            p.skip_newlines_before_brace();
            let open = p.expect(&T::LBrace, "`{` after test name")?;
            p.grow(open.span)?;
            p.with_mode(Mode::Block, |p| {
                let mocks = p.parse_mocks()?;
                let body = p.block_body(open.span)?;
                Some(TestDecl {
                    name,
                    params,
                    mocks,
                    body,
                    span: p.span_from(start),
                })
            })
        })
    }

    /// Parse the leading `mock [module.]name = |params| body` declarations of a test.
    fn parse_mocks(&mut self) -> Option<Vec<MockDecl>> {
        let mut mocks = Vec::new();
        loop {
            self.skip_separators();
            let at = self.effective();
            let is_mock = matches!(self.kind_at(at), T::Ident(word) if word == "mock")
                && matches!(self.kind_at(at.saturating_add(1)), T::Ident(_));
            if !is_mock {
                return Some(mocks);
            }
            let start = self.bump().span;
            let (first, _) = self.expect_ident("mocked function name")?;
            let (module, name) = if self.eat(&T::Dot) {
                let (name, _) = self.expect_ident("function name after `.`")?;
                (Some(first), name)
            } else {
                (None, first)
            };
            self.expect(&T::Eq, "`=`")?;
            if !matches!(self.peek(), T::Pipe | T::PipePipe) {
                self.error_expected("a lambda (`|params| body`) after `mock ... =`");
                return None;
            }
            let (params, body) = self.parse_lambda_parts()?;
            mocks.push(MockDecl {
                module,
                name,
                params,
                body,
                span: self.span_from(start),
            });
            if !matches!(self.kind_at(self.pos), T::Newline | T::Semi) && !self.at(&T::RBrace) {
                self.error_expected("newline or `;` after mock");
                return None;
            }
        }
    }

    /// Parse `name: Type, ...)` after an opening `(`, through the closing `)`.
    fn parse_params(&mut self) -> Option<Vec<Param>> {
        let (params, _) = self.comma_list(&T::RParen, "`)`", |p| {
            let (name, name_span) = p.expect_ident("parameter name")?;
            p.expect(&T::Colon, "`:`")?;
            let ty = p.parse_type()?;
            Some(Param {
                name,
                ty,
                span: p.span_from(name_span),
            })
        })?;
        Some(params)
    }

    /// Parse `NAME ( params ) [-> Type]`.
    fn parse_signature(&mut self) -> Option<(String, Vec<Param>, Option<TypeExpr>)> {
        let (name, _) = self.expect_ident("function name")?;
        self.expect(&T::LParen, "`(`")?;
        let params = self.parse_params()?;
        let ret_ty = if self.eat(&T::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        Some((name, params, ret_ty))
    }

    // ----- types -------------------------------------------------------------

    fn parse_type(&mut self) -> Option<TypeExpr> {
        self.guarded(|p| {
            let start = p.peek_span();
            p.grow(start)?;
            let (name, _) = p.expect_ident("a type")?;
            let kind = match name.as_str() {
                "List" | "Option" => {
                    p.expect(&T::Lt, "`<`")?;
                    let inner = Box::new(p.parse_type()?);
                    p.expect_close_angle()?;
                    if name == "List" {
                        TypeExprKind::List(inner)
                    } else {
                        TypeExprKind::Option(inner)
                    }
                }
                "Map" | "Result" => {
                    p.expect(&T::Lt, "`<`")?;
                    let first = Box::new(p.parse_type()?);
                    p.expect(&T::Comma, "`,`")?;
                    let second = Box::new(p.parse_type()?);
                    p.expect_close_angle()?;
                    if name == "Map" {
                        TypeExprKind::Map(first, second)
                    } else {
                        TypeExprKind::Result(first, second)
                    }
                }
                _ if p.at(&T::Dot) => {
                    p.bump();
                    let (item, _) = p.expect_ident("a type name after `.`")?;
                    TypeExprKind::Named {
                        module: Some(name),
                        name: item,
                    }
                }
                _ => TypeExprKind::Named { module: None, name },
            };
            Some(TypeExpr {
                kind,
                span: p.span_from(start),
            })
        })
    }

    /// Expect `>`, splitting a `>=` token so `List<Int>=[]` parses.
    fn expect_close_angle(&mut self) -> Option<()> {
        if matches!(self.peek(), T::GtEq) {
            let i = self.effective();
            if let Some(token) = self.tokens.get_mut(i) {
                let split = token.span.start.saturating_add(1);
                token.kind = T::Eq;
                token.span.start = split;
                self.pos = i;
                self.prev_end = split;
                self.prev_suppresses = false;
            }
            return Some(());
        }
        self.expect(&T::Gt, "`>`").map(|_| ())
    }

    // ----- statements --------------------------------------------------------

    fn parse_block(&mut self) -> Option<Block> {
        self.guarded(|p| {
            p.skip_newlines_before_brace();
            let open = p.expect(&T::LBrace, "`{`")?;
            p.grow(open.span)?;
            p.with_mode(Mode::Block, |p| p.block_body(open.span))
        })
    }

    fn block_body(&mut self, open: Span) -> Option<Block> {
        let mut stmts = Vec::new();
        let mut tail = None;
        loop {
            self.skip_separators();
            let next = self.peek();
            if matches!(next, T::RBrace) {
                break;
            }
            if matches!(next, T::Eof) || is_item_start(next) {
                self.error_expected("`}` to close the block");
                if self.aborted {
                    return None;
                }
                return Some(Block {
                    stmts,
                    tail,
                    span: self.span_from(open),
                });
            }
            let start = self.pos;
            if let Some(stmt) = self.parse_stmt() {
                if let Some(expr) = self.finish_stmt(stmt, &mut stmts) {
                    tail = Some(Box::new(expr));
                    break;
                }
            } else {
                self.recover_stmt(start);
            }
        }
        self.skip_separators();
        let close = self.expect(&T::RBrace, "`}`")?;
        Some(Block {
            stmts,
            tail,
            span: open.merge(close.span),
        })
    }

    /// Check the statement terminator. Returns the expression if it is the block tail.
    fn finish_stmt(&mut self, stmt: Stmt, stmts: &mut Vec<Stmt>) -> Option<Expr> {
        let raw = self.kind_at(self.pos);
        if matches!(raw, T::Semi) {
            self.bump();
            stmts.push(stmt);
            return None;
        }
        let before_close = matches!(self.kind_at(self.skip_newlines_from(self.pos)), T::RBrace);
        if before_close {
            if let StmtKind::Expr(expr) = stmt.kind {
                return Some(expr);
            }
            stmts.push(stmt);
            return None;
        }
        if !matches!(raw, T::Newline | T::Eof) {
            self.error_expected("newline or `;` after statement");
            let start = self.pos;
            self.recover_stmt(start);
        }
        stmts.push(stmt);
        None
    }

    fn parse_stmt(&mut self) -> Option<Stmt> {
        let start = self.peek_span();
        let kind = match self.peek() {
            T::Let => self.parse_let()?,
            T::For => self.parse_for()?,
            T::While => {
                self.bump();
                if self.eat(&T::Let) {
                    let pattern = self.parse_pattern()?;
                    self.expect(&T::Eq, "`=`")?;
                    let value = self.parse_expr()?;
                    let body = self.parse_block()?;
                    StmtKind::WhileLet(Box::new(WhileLetStmt {
                        pattern,
                        value,
                        body,
                    }))
                } else {
                    let cond = self.parse_expr()?;
                    let body = self.parse_block()?;
                    StmtKind::While { cond, body }
                }
            }
            T::Break => {
                self.bump();
                StmtKind::Break
            }
            T::Continue => {
                self.bump();
                StmtKind::Continue
            }
            T::Return => {
                self.bump();
                let ends = matches!(self.kind_at(self.pos), T::Newline | T::Semi)
                    || matches!(self.peek(), T::RBrace | T::Eof);
                if ends {
                    StmtKind::Return(None)
                } else {
                    StmtKind::Return(Some(self.parse_expr()?))
                }
            }
            _ => {
                let expr = self.parse_expr()?;
                if let Some(op) = assign_op(self.peek()) {
                    self.bump();
                    let target = self.expr_into_lvalue(expr)?;
                    let value = self.parse_expr()?;
                    StmtKind::Assign { target, op, value }
                } else {
                    StmtKind::Expr(expr)
                }
            }
        };
        Some(Stmt {
            kind,
            span: self.span_from(start),
        })
    }

    /// Parse `let [mut] name [: Type] = expr` or `let pattern = expr else { ... }`.
    fn parse_let(&mut self) -> Option<StmtKind> {
        self.bump();
        let mutable = self.eat(&T::Mut);
        let at = self.effective();
        let simple = mutable
            || matches!(
                (self.kind_at(at), self.kind_at(at.saturating_add(1))),
                (T::Ident(name), T::Colon | T::Eq) if name != "None"
            );
        if !simple {
            let pattern = self.parse_pattern()?;
            self.expect(&T::Eq, "`=`")?;
            let value = self.parse_expr()?;
            self.expect(&T::Else, "`else` after refutable `let` pattern")?;
            let else_block = self.parse_block()?;
            return Some(StmtKind::LetElse {
                pattern: Box::new(pattern),
                value: Box::new(value),
                else_block: Box::new(else_block),
            });
        }
        let (name, name_span) = self.expect_ident("binding name")?;
        let ty = if self.eat(&T::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&T::Eq, "`=`")?;
        let value = self.parse_expr()?;
        if !mutable && ty.is_none() && self.at(&T::Else) {
            self.bump();
            let else_block = self.parse_block()?;
            let kind = if name == "_" {
                PatternKind::Wildcard
            } else {
                PatternKind::Binding(name)
            };
            return Some(StmtKind::LetElse {
                pattern: Box::new(Pattern {
                    kind,
                    span: name_span,
                }),
                value: Box::new(value),
                else_block: Box::new(else_block),
            });
        }
        Some(StmtKind::Let {
            mutable,
            name,
            ty,
            value,
        })
    }

    fn parse_for(&mut self) -> Option<StmtKind> {
        self.bump();
        let (var, _) = self.expect_ident("loop variable")?;
        let var2 = if self.eat(&T::Comma) {
            Some(self.expect_ident("second loop variable")?.0)
        } else {
            None
        };
        self.expect(&T::In, "`in`")?;
        let iter = self.parse_expr()?;
        let body = self.parse_block()?;
        Some(StmtKind::For {
            var,
            var2,
            iter,
            body,
        })
    }

    fn expr_into_lvalue(&mut self, expr: Expr) -> Option<LValue> {
        let span = expr.span;
        let mut steps = Vec::new();
        let mut cur = expr;
        loop {
            match cur.kind {
                ExprKind::Ident(root) => {
                    steps.reverse();
                    return Some(LValue {
                        root,
                        root_span: cur.span,
                        steps,
                        span,
                    });
                }
                ExprKind::Field {
                    target,
                    field,
                    field_span,
                } => {
                    steps.push(LValueStep::Field {
                        name: field,
                        span: field_span,
                    });
                    cur = *target;
                }
                ExprKind::Index { target, index } => {
                    let step_span = Span::new(self.source, target.span.end, cur.span.end);
                    steps.push(LValueStep::Index {
                        index: *index,
                        span: step_span,
                    });
                    cur = *target;
                }
                _ => {
                    self.error(
                        "E0031",
                        span,
                        "invalid assignment target; expected a variable, field, or index path",
                    );
                    return None;
                }
            }
        }
    }

    // ----- expressions -------------------------------------------------------

    fn parse_expr(&mut self) -> Option<Expr> {
        self.guarded(|p| {
            let span = p.peek_span();
            p.grow(span)?;
            p.parse_pipe()
        })
    }

    /// Parse `a |> f(b) |> g`, the lowest-precedence, left-associative operator.
    fn parse_pipe(&mut self) -> Option<Expr> {
        let mut left = self.parse_level(Level::Or)?;
        while self.at(&T::PipeGt) {
            let op_token = self.bump();
            self.grow(op_token.span)?;
            let right = self.parse_level(Level::Or)?;
            left = Expr {
                span: left.span.merge(right.span),
                kind: ExprKind::Pipe {
                    left: Box::new(left),
                    right: Box::new(right),
                },
            };
        }
        Some(left)
    }

    fn parse_operand(&mut self, level: Level) -> Option<Expr> {
        match level.next() {
            Some(next) => self.parse_level(next),
            None => self.parse_unary(),
        }
    }

    fn parse_level(&mut self, level: Level) -> Option<Expr> {
        self.guarded(|p| {
            let mut left = p.parse_operand(level)?;
            while let Some(op) = level.op(p.peek()) {
                let op_token = p.bump();
                p.grow(op_token.span)?;
                let right = p.parse_operand(level)?;
                if level.non_assoc() && level.op(p.peek()).is_some() {
                    let span = p.peek_span();
                    p.error(
                        "E0032",
                        span,
                        "comparison and range operators cannot be chained; add parentheses",
                    );
                    return None;
                }
                left = Expr {
                    span: left.span.merge(right.span),
                    kind: ExprKind::Binary {
                        op,
                        left: Box::new(left),
                        right: Box::new(right),
                    },
                };
            }
            Some(left)
        })
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        let op = match self.peek() {
            T::Minus => UnaryOp::Neg,
            T::Bang => UnaryOp::Not,
            _ => return self.parse_postfix(),
        };
        self.guarded(|p| {
            let op_token = p.bump();
            p.grow(op_token.span)?;
            if op == UnaryOp::Neg && matches!(p.peek(), T::IntMinMagnitude) {
                let lit = p.bump();
                if matches!(
                    p.peek(),
                    T::Dot | T::LParen | T::LBracket | T::Question | T::ColonColon
                ) {
                    p.int_min_error(lit.span);
                    return None;
                }
                return Some(Expr {
                    kind: ExprKind::Int(i64::MIN),
                    span: op_token.span.merge(lit.span),
                });
            }
            let operand = p.parse_unary()?;
            Some(Expr {
                span: op_token.span.merge(operand.span),
                kind: ExprKind::Unary {
                    op,
                    expr: Box::new(operand),
                },
            })
        })
    }

    /// Whether the upcoming `(` starts a named-field record literal (`Name(field: ...)`).
    fn at_record_init(&self) -> bool {
        let open = self.effective();
        let name = self.skip_newlines_from(open.saturating_add(1));
        let colon = self.skip_newlines_from(name.saturating_add(1));
        matches!(self.kind_at(open), T::LParen)
            && matches!(self.kind_at(name), T::Ident(_))
            && matches!(self.kind_at(colon), T::Colon)
    }

    /// Whether the upcoming `(` starts a record update (`Name(..base, ...)`).
    fn at_record_update(&self) -> bool {
        let open = self.effective();
        let dots = self.skip_newlines_from(open.saturating_add(1));
        matches!(self.kind_at(open), T::LParen) && matches!(self.kind_at(dots), T::DotDot)
    }

    fn parse_postfix(&mut self) -> Option<Expr> {
        self.guarded(|p| {
            let mut expr = p.parse_primary()?;
            loop {
                let span = p.peek_span();
                expr = match p.peek() {
                    T::LParen => {
                        p.grow(span)?;
                        p.parse_call(expr)?
                    }
                    T::Dot => {
                        p.grow(span)?;
                        p.parse_dot(expr)?
                    }
                    T::LBracket => {
                        p.grow(span)?;
                        p.bump();
                        let index = p.with_mode(Mode::Delim, |p| {
                            let index = p.parse_expr()?;
                            p.expect(&T::RBracket, "`]`")?;
                            Some(index)
                        })?;
                        Expr {
                            span: p.span_from(expr.span),
                            kind: ExprKind::Index {
                                target: Box::new(expr),
                                index: Box::new(index),
                            },
                        }
                    }
                    T::Question => {
                        p.grow(span)?;
                        p.bump();
                        Expr {
                            span: p.span_from(expr.span),
                            kind: ExprKind::Try(Box::new(expr)),
                        }
                    }
                    T::ColonColon => {
                        p.grow(span)?;
                        p.parse_qualified_variant(&expr)?
                    }
                    _ => break,
                };
            }
            Some(expr)
        })
    }

    /// `callee(args)` or `Name(field: value, ...)`.
    fn parse_call(&mut self, callee: Expr) -> Option<Expr> {
        if self.at_record_update() {
            if let ExprKind::Ident(name) = callee.kind {
                return self.parse_record_update(None, name, callee.span);
            }
            self.error(
                "E0030",
                callee.span,
                "record update requires `Name(..base, ...)` or `module.Name(..base, ...)`",
            );
            return None;
        }
        if self.at_record_init() {
            if let ExprKind::Ident(name) = callee.kind {
                return self.parse_record_init(None, name, callee.span);
            }
            self.error(
                "E0030",
                callee.span,
                "named-field record literal requires `Name(...)` or `module.Name(...)`",
            );
            return None;
        }
        let args = self.parse_args()?;
        Some(Expr {
            span: self.span_from(callee.span),
            kind: ExprKind::Call {
                callee: Box::new(callee),
                args,
            },
        })
    }

    fn parse_args(&mut self) -> Option<Vec<Expr>> {
        self.bump();
        let (args, _) = self.comma_list(&T::RParen, "`)`", Self::parse_expr)?;
        Some(args)
    }

    fn parse_record_init(
        &mut self,
        module: Option<String>,
        name: String,
        start: Span,
    ) -> Option<Expr> {
        self.bump();
        let (fields, _) = self.comma_list(&T::RParen, "`)`", |p| {
            let (field, field_span) = p.expect_ident("field name")?;
            p.expect(&T::Colon, "`:`")?;
            let value = p.parse_expr()?;
            Some((field, value, p.span_from(field_span)))
        })?;
        Some(Expr {
            span: self.span_from(start),
            kind: ExprKind::RecordInit {
                module,
                name,
                fields,
            },
        })
    }

    /// Parse `(..base, field: value, ...)` after a record name.
    fn parse_record_update(
        &mut self,
        module: Option<String>,
        name: String,
        start: Span,
    ) -> Option<Expr> {
        self.bump();
        let (base, fields) = self.with_mode(Mode::Delim, |p| {
            p.expect(&T::DotDot, "`..`")?;
            let base = p.parse_expr()?;
            let fields = if p.eat(&T::Comma) {
                p.comma_list(&T::RParen, "`)`", |p| {
                    let (field, field_span) = p.expect_ident("field name")?;
                    p.expect(&T::Colon, "`:`")?;
                    let value = p.parse_expr()?;
                    Some((field, value, p.span_from(field_span)))
                })?
                .0
            } else {
                p.expect(&T::RParen, "`,` or `)`")?;
                Vec::new()
            };
            Some((base, fields))
        })?;
        Some(Expr {
            span: self.span_from(start),
            kind: ExprKind::RecordUpdate(Box::new(RecordUpdateExpr {
                module,
                name,
                base: Box::new(base),
                fields,
            })),
        })
    }

    /// `.field`, `.method(args)`, `module.func(args)`, or `module.Name(field: ...)`.
    fn parse_dot(&mut self, target: Expr) -> Option<Expr> {
        self.bump();
        if matches!(
            self.peek(),
            T::Eof | T::Newline | T::Semi | T::Comma | T::RParen | T::RBrace | T::RBracket
        ) {
            // Keep the receiver so editors can still infer its type (`value.` completion).
            self.error_expected("field or method name after `.`");
            return Some(target);
        }
        let (name, name_span) = self.expect_ident("field or method name after `.`")?;
        if !self.at(&T::LParen) {
            return Some(Expr {
                span: self.span_from(target.span),
                kind: ExprKind::Field {
                    target: Box::new(target),
                    field: name,
                    field_span: name_span,
                },
            });
        }
        let module = match &target.kind {
            ExprKind::Ident(m) => Some(m.clone()),
            _ => None,
        };
        if self.at_record_update() {
            let Some(module) = module else {
                self.error(
                    "E0030",
                    target.span,
                    "record update requires `Name(..base, ...)` or `module.Name(..base, ...)`",
                );
                return None;
            };
            return self.parse_record_update(Some(module), name, target.span);
        }
        if self.at_record_init() {
            let Some(module) = module else {
                self.error(
                    "E0030",
                    target.span,
                    "named-field record literal requires `Name(...)` or `module.Name(...)`",
                );
                return None;
            };
            return self.parse_record_init(Some(module), name, target.span);
        }
        let is_module = module.is_some_and(|m| self.imports.contains(&m));
        let start = target.span;
        if is_module {
            let callee = Expr {
                span: start.merge(name_span),
                kind: ExprKind::Field {
                    target: Box::new(target),
                    field: name,
                    field_span: name_span,
                },
            };
            let args = self.parse_args()?;
            return Some(Expr {
                span: self.span_from(start),
                kind: ExprKind::Call {
                    callee: Box::new(callee),
                    args,
                },
            });
        }
        let args = self.parse_args()?;
        Some(Expr {
            span: self.span_from(start),
            kind: ExprKind::MethodCall {
                receiver: Box::new(target),
                method: name,
                method_span: name_span,
                args,
            },
        })
    }

    /// `module.Enum::Variant` (the `module.Enum` part is already parsed as a field).
    fn parse_qualified_variant(&mut self, target: &Expr) -> Option<Expr> {
        let op = self.bump();
        if let ExprKind::Field {
            target: inner,
            field,
            ..
        } = &target.kind
            && let ExprKind::Ident(module) = &inner.kind
        {
            let (variant, _) = self.expect_ident("variant name after `::`")?;
            return Some(Expr {
                span: self.span_from(target.span),
                kind: ExprKind::VariantPath {
                    module: Some(module.clone()),
                    enum_name: field.clone(),
                    variant_name: variant,
                },
            });
        }
        self.error(
            "E0030",
            op.span,
            "unexpected `::`; expected `Enum::Variant` or `module.Enum::Variant`",
        );
        None
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        let span = self.peek_span();
        let kind = match self.peek().clone() {
            T::True => ExprKind::Bool(true),
            T::False => ExprKind::Bool(false),
            T::Int(v) => ExprKind::Int(v),
            T::Float(v) => ExprKind::Float(v),
            T::String(s) => ExprKind::String(s),
            T::IntMinMagnitude => {
                self.int_min_error(span);
                ExprKind::Int(0)
            }
            T::FString(parts) => {
                self.bump();
                return self.parse_fstring(parts, span);
            }
            T::Ident(name) => {
                self.bump();
                return self.parse_ident_expr(name, span);
            }
            T::LParen => return self.parse_paren(),
            T::LBracket => return self.parse_list_or_map(),
            T::LBrace => {
                let block = self.parse_block()?;
                return Some(Expr {
                    span: block.span,
                    kind: ExprKind::Block(block),
                });
            }
            T::If => return self.parse_if(),
            T::Match => return self.parse_match(),
            T::Pipe | T::PipePipe => return self.parse_lambda(),
            _ => {
                self.error_expected("an expression");
                return None;
            }
        };
        self.bump();
        Some(Expr { kind, span })
    }

    /// Parse `|params| body` or `|| body`.
    fn parse_lambda(&mut self) -> Option<Expr> {
        let start = self.peek_span();
        let (params, body) = self.parse_lambda_parts()?;
        Some(Expr {
            span: self.span_from(start),
            kind: ExprKind::Lambda {
                params,
                body: Box::new(body),
            },
        })
    }

    /// Parse lambda parameters and body; the current token is `|` or `||`.
    fn parse_lambda_parts(&mut self) -> Option<(Vec<LambdaParam>, Expr)> {
        self.guarded(|p| {
            let open = p.bump();
            p.grow(open.span)?;
            let params = if matches!(open.kind, T::PipePipe) {
                Vec::new()
            } else {
                p.comma_list(&T::Pipe, "`|`", |p| {
                    let (name, name_span) = p.expect_ident("lambda parameter name")?;
                    let ty = if p.eat(&T::Colon) {
                        Some(p.parse_type()?)
                    } else {
                        None
                    };
                    Some((name, ty, p.span_from(name_span)))
                })?
                .0
            };
            let body = p.parse_expr()?;
            Some((params, body))
        })
    }

    fn parse_ident_expr(&mut self, name: String, span: Span) -> Option<Expr> {
        if !self.at(&T::ColonColon) {
            return Some(Expr {
                kind: ExprKind::Ident(name),
                span,
            });
        }
        self.bump();
        let (variant, _) = self.expect_ident("variant name after `::`")?;
        Some(Expr {
            span: self.span_from(span),
            kind: ExprKind::VariantPath {
                module: None,
                enum_name: name,
                variant_name: variant,
            },
        })
    }

    fn parse_paren(&mut self) -> Option<Expr> {
        let open = self.bump();
        self.with_mode(Mode::Delim, |p| {
            if p.at(&T::RParen) {
                let close = p.bump();
                return Some(Expr {
                    kind: ExprKind::Unit,
                    span: open.span.merge(close.span),
                });
            }
            let inner = p.parse_expr()?;
            p.expect(&T::RParen, "`)`")?;
            Some(inner)
        })
    }

    fn parse_list_or_map(&mut self) -> Option<Expr> {
        let open = self.bump();
        self.with_mode(Mode::Delim, |p| {
            if p.at(&T::Colon) {
                p.bump();
                p.expect(&T::RBracket, "`]` after `[:`")?;
                return Some(Expr {
                    kind: ExprKind::Map(Vec::new()),
                    span: p.span_from(open.span),
                });
            }
            if p.at(&T::RBracket) {
                p.bump();
                return Some(Expr {
                    kind: ExprKind::List(Vec::new()),
                    span: p.span_from(open.span),
                });
            }
            let first = p.parse_expr()?;
            let kind = if p.eat(&T::Colon) {
                p.map_entries(first)?
            } else {
                p.list_items(first)?
            };
            Some(Expr {
                kind,
                span: p.span_from(open.span),
            })
        })
    }

    fn list_items(&mut self, first: Expr) -> Option<ExprKind> {
        let mut items = alloc::vec![first];
        if self.eat(&T::Comma) {
            let (rest, _) = self.comma_list(&T::RBracket, "`]`", Self::parse_expr)?;
            items.extend(rest);
        } else {
            self.expect(&T::RBracket, "`,` or `]`")?;
        }
        Some(ExprKind::List(items))
    }

    fn map_entries(&mut self, first_key: Expr) -> Option<ExprKind> {
        let first_value = self.parse_expr()?;
        let mut entries = alloc::vec![(first_key, first_value)];
        if self.eat(&T::Comma) {
            let (rest, _) = self.comma_list(&T::RBracket, "`]`", |p| {
                let key = p.parse_expr()?;
                p.expect(&T::Colon, "`:` in map entry")?;
                let value = p.parse_expr()?;
                Some((key, value))
            })?;
            entries.extend(rest);
        } else {
            self.expect(&T::RBracket, "`,` or `]`")?;
        }
        Some(ExprKind::Map(entries))
    }

    fn parse_if(&mut self) -> Option<Expr> {
        self.guarded(|p| {
            let if_token = p.bump();
            p.grow(if_token.span)?;
            let let_parts = if p.eat(&T::Let) {
                let pattern = p.parse_pattern()?;
                p.expect(&T::Eq, "`=`")?;
                Some(pattern)
            } else {
                None
            };
            let cond = p.parse_expr()?;
            let then_block = p.parse_block()?;
            let else_expr = if p.eat(&T::Else) {
                if p.at(&T::If) {
                    Some(Box::new(p.parse_if()?))
                } else {
                    let block = p.parse_block()?;
                    Some(Box::new(Expr {
                        span: block.span,
                        kind: ExprKind::Block(block),
                    }))
                }
            } else {
                None
            };
            let kind = match let_parts {
                Some(pattern) => ExprKind::IfLet {
                    pattern: Box::new(pattern),
                    value: Box::new(cond),
                    then_block: Box::new(then_block),
                    else_expr,
                },
                None => ExprKind::If {
                    cond: Box::new(cond),
                    then_block,
                    else_expr,
                },
            };
            Some(Expr {
                span: p.span_from(if_token.span),
                kind,
            })
        })
    }

    fn parse_match(&mut self) -> Option<Expr> {
        self.guarded(|p| {
            let match_token = p.bump();
            p.grow(match_token.span)?;
            let scrutinee = p.parse_expr()?;
            p.skip_newlines_before_brace();
            p.expect(&T::LBrace, "`{` after match scrutinee")?;
            let arms = p.with_mode(Mode::Block, Self::match_arms)?;
            Some(Expr {
                span: p.span_from(match_token.span),
                kind: ExprKind::Match {
                    scrutinee: Box::new(scrutinee),
                    arms,
                },
            })
        })
    }

    fn match_arms(&mut self) -> Option<Vec<MatchArm>> {
        let mut arms = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&T::RBrace) {
                break;
            }
            if matches!(self.peek(), T::Eof) {
                self.error_expected("`}` to close the match");
                return None;
            }
            let pattern = self.parse_pattern()?;
            let guard = if self.eat(&T::If) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect(&T::FatArrow, "`=>`")?;
            let body = self.parse_expr()?;
            arms.push(MatchArm {
                span: pattern.span.merge(body.span),
                pattern,
                guard,
                body,
            });
            if !self.eat(&T::Comma)
                && !matches!(self.kind_at(self.pos), T::Newline)
                && !self.at(&T::RBrace)
            {
                self.error_expected("`,` or newline after match arm");
                return None;
            }
        }
        self.expect(&T::RBrace, "`}`")?;
        Some(arms)
    }

    fn parse_fstring(&mut self, parts: Vec<FStringTokenPart>, span: Span) -> Option<Expr> {
        let mut out = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                FStringTokenPart::Literal(text) => out.push(StringPart::Literal(text)),
                FStringTokenPart::Expr { text, start_offset } => {
                    let expr = self.parse_hole(&text, start_offset)?;
                    out.push(StringPart::Expr(expr));
                }
            }
        }
        Some(Expr {
            kind: ExprKind::FString(out),
            span,
        })
    }

    /// Parse the expression inside one `{...}` interpolation hole.
    fn parse_hole(&mut self, text: &str, base: u32) -> Option<Expr> {
        let mut lex_diags = Vec::new();
        let tokens = lex_with_base(self.source, text, base, &mut lex_diags);
        let had_lex_errors = !lex_diags.is_empty();
        for diag in lex_diags {
            self.report(diag);
        }
        if had_lex_errors {
            return None;
        }
        if let Some(comment) = tokens.iter().find(|t| matches!(t.kind, T::Comment(_))) {
            let span = comment.span;
            self.error(
                "E0016",
                span,
                "comments are not allowed inside an f-string interpolation",
            );
            return None;
        }
        let saved_tokens = core::mem::replace(&mut self.tokens, tokens);
        let saved_pos = core::mem::replace(&mut self.pos, 0);
        let saved_prev = (self.prev_end, self.prev_suppresses);
        let result = self.with_mode(Mode::Delim, |p| {
            let expr = p.parse_expr()?;
            if matches!(p.peek(), T::Eof) {
                Some(expr)
            } else {
                let span = p.peek_span();
                let found = describe(p.peek());
                p.error(
                    "E0016",
                    span,
                    format!("unexpected {found} in f-string interpolation"),
                );
                None
            }
        });
        self.tokens = saved_tokens;
        self.pos = saved_pos;
        (self.prev_end, self.prev_suppresses) = saved_prev;
        result
    }

    // ----- patterns ----------------------------------------------------------

    /// Parse a pattern, including `a | b | c` alternatives.
    fn parse_pattern(&mut self) -> Option<Pattern> {
        self.guarded(|p| {
            let start = p.peek_span();
            p.grow(start)?;
            let first = p.parse_single_pattern()?;
            if !p.at(&T::Pipe) {
                return Some(first);
            }
            let mut alternatives = alloc::vec![first];
            while p.eat(&T::Pipe) {
                alternatives.push(p.parse_single_pattern()?);
            }
            Some(Pattern {
                kind: PatternKind::Or(alternatives),
                span: p.span_from(start),
            })
        })
    }

    fn parse_pattern_int(&mut self) -> Option<i64> {
        let start = self.peek_span();
        match self.peek().clone() {
            T::Int(v) => {
                self.bump();
                Some(v)
            }
            T::IntMinMagnitude => {
                self.int_min_error(start);
                None
            }
            T::Minus => {
                self.bump();
                let value = match self.peek() {
                    T::Int(v) => v.saturating_neg(),
                    T::IntMinMagnitude => i64::MIN,
                    _ => {
                        self.error_expected("an integer literal after `-` in pattern");
                        return None;
                    }
                };
                self.bump();
                Some(value)
            }
            _ => {
                self.error_expected("an integer literal in range pattern");
                None
            }
        }
    }

    fn parse_single_pattern(&mut self) -> Option<Pattern> {
        self.guarded(|p| {
            let start = p.peek_span();
            p.grow(start)?;
            let kind = match p.peek().clone() {
                T::True => {
                    p.bump();
                    PatternKind::Bool(true)
                }
                T::False => {
                    p.bump();
                    PatternKind::Bool(false)
                }
                T::String(s) => {
                    p.bump();
                    PatternKind::String(s)
                }
                T::Int(_) | T::IntMinMagnitude | T::Minus => {
                    let lo = p.parse_pattern_int()?;
                    if matches!(p.peek(), T::DotDot | T::DotDotEq) {
                        let inclusive = matches!(p.peek(), T::DotDotEq);
                        p.bump();
                        let hi = p.parse_pattern_int()?;
                        PatternKind::IntRange {
                            start: lo,
                            end: hi,
                            inclusive,
                        }
                    } else {
                        PatternKind::Int(lo)
                    }
                }
                T::Ident(name) => {
                    p.bump();
                    p.parse_ident_pattern(name, start)?
                }
                _ => {
                    p.error_expected("a pattern");
                    return None;
                }
            };
            Some(Pattern {
                kind,
                span: p.span_from(start),
            })
        })
    }

    fn parse_ident_pattern(&mut self, name: String, span: Span) -> Option<PatternKind> {
        let is_prelude = matches!(name.as_str(), "Some" | "Ok" | "Err" | "None");
        let (module, enum_name, variant_name) = if self.eat(&T::ColonColon) {
            let (variant, _) = self.expect_ident("variant name after `::`")?;
            (None, Some(name), variant)
        } else if self.eat(&T::Dot) {
            let (item, _) = self.expect_ident("enum or record name after `.`")?;
            if self.at(&T::LParen) {
                return self.parse_record_pattern(Some(name), item);
            }
            self.expect(&T::ColonColon, "`::` or `(`")?;
            let (variant, _) = self.expect_ident("variant name after `::`")?;
            (Some(name), Some(item), variant)
        } else if self.at(&T::LParen) && !is_prelude {
            return self.parse_record_pattern(None, name);
        } else if self.at(&T::LParen) || name == "None" {
            (None, None, name)
        } else if name == "_" {
            return Some(PatternKind::Wildcard);
        } else if matches!(name.as_str(), "Some" | "Ok" | "Err") {
            self.error(
                "E0030",
                span,
                format!("`{name}` pattern requires a payload, e.g. `{name}(x)`"),
            );
            return None;
        } else {
            return Some(PatternKind::Binding(name));
        };
        let args = if self.eat(&T::LParen) {
            self.comma_list(&T::RParen, "`)`", Self::parse_pattern)?.0
        } else {
            Vec::new()
        };
        Some(PatternKind::Variant {
            module,
            enum_name,
            variant_name,
            args,
        })
    }

    /// Parse `(field: pat, shorthand, ..)` after a record name in a pattern.
    fn parse_record_pattern(
        &mut self,
        module: Option<String>,
        name: String,
    ) -> Option<PatternKind> {
        self.bump();
        let mut has_rest = false;
        let (fields, _) = self.comma_list(&T::RParen, "`)`", |p| {
            if has_rest {
                p.error_expected("`)` after `..` in record pattern");
                return None;
            }
            if p.eat(&T::DotDot) {
                has_rest = true;
                return Some(None);
            }
            let (field, field_span) = p.expect_ident("field name or `..`")?;
            let pattern = if p.eat(&T::Colon) {
                p.parse_pattern()?
            } else {
                Pattern {
                    kind: PatternKind::Binding(field.clone()),
                    span: field_span,
                }
            };
            Some(Some((field, pattern, p.span_from(field_span))))
        })?;
        Some(PatternKind::Record {
            module,
            name,
            fields: fields.into_iter().flatten().collect(),
            has_rest,
        })
    }
}
