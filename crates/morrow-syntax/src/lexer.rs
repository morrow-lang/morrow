//! UTF-8 lexer for Morrow v0.2 source text.
//!
//! The lexer never panics: every malformed construct produces a diagnostic and
//! a best-effort token so the parser can keep going.
//!
//! Lexical diagnostic codes:
//!
//! - `E0010`: reserved word used as an identifier.
//! - `E0011`: unexpected character.
//! - `E0012`: non-finite float literal.
//! - `E0013`: integer literal out of range.
//! - `E0014`: unterminated string literal (including raw `r"..."` strings).
//! - `E0015`: invalid escape sequence.
//! - `E0016`: malformed `f"..."` interpolation.
//! - `E0017`: malformed numeric literal.
//! - `E0018`: malformed ASCII byte literal (`b'...'`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use morrow_core::{Diagnostic, SourceId, Span};

use crate::token::{FStringTokenPart, Token, TokenKind};

/// Words reserved for future versions of the language.
pub const RESERVED_WORDS: [&str; 8] = [
    "async", "await", "trait", "comptime", "defer", "loop", "struct", "Self",
];

/// Magnitude of `i64::MIN`, valid only as the operand of unary minus.
const INT_MIN_MAGNITUDE: u64 = 9_223_372_036_854_775_808;

/// Lex UTF-8 Morrow source text into tokens, appending any lexical errors to `diags`.
///
/// The returned vector always ends with a single [`TokenKind::Eof`] token.
///
/// A shebang line (`#!...`) at byte offset 0 is skipped as trivia: it produces no token,
/// and every later token keeps its exact byte offset in `text`.
pub fn lex(source: SourceId, text: &str, diags: &mut Vec<Diagnostic>) -> Vec<Token> {
    let mut lexer = Lexer {
        source,
        text,
        pos: shebang_len(text),
        base: 0,
        tokens: Vec::new(),
        diags,
    };
    lexer.run();
    lexer.tokens
}

/// The shebang line at the very start of `text` (`#!` at byte 0), without its line ending.
///
/// Returns `None` when `text` does not start with `#!`. A trailing `\r` of a CRLF line
/// ending is not part of the returned line.
pub fn shebang_line(text: &str) -> Option<&str> {
    let len = shebang_len(text);
    if len == 0 {
        return None;
    }
    text.get(..len)
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

/// Byte length of the shebang line at the start of `text`, up to (not including) `\n`.
fn shebang_len(text: &str) -> usize {
    if text.starts_with("#!") {
        text.find('\n').unwrap_or(text.len())
    } else {
        0
    }
}

/// Lex `text` whose first byte sits at byte offset `base` of the source file.
///
/// Used to sub-lex `f"..."` interpolation holes with file-absolute spans.
pub(crate) fn lex_with_base(
    source: SourceId,
    text: &str,
    base: u32,
    diags: &mut Vec<Diagnostic>,
) -> Vec<Token> {
    let mut lexer = Lexer {
        source,
        text,
        pos: 0,
        base,
        tokens: Vec::new(),
        diags,
    };
    lexer.run();
    lexer.tokens
}

/// Map an identifier-shaped word to its keyword token, if it is a keyword.
pub(crate) fn keyword(word: &str) -> Option<TokenKind> {
    let kind = match word {
        "import" => TokenKind::Import,
        "pub" => TokenKind::Pub,
        "const" => TokenKind::Const,
        "record" => TokenKind::Record,
        "enum" => TokenKind::Enum,
        "fn" => TokenKind::Fn,
        "extern" => TokenKind::Extern,
        "let" => TokenKind::Let,
        "mut" => TokenKind::Mut,
        "if" => TokenKind::If,
        "else" => TokenKind::Else,
        "match" => TokenKind::Match,
        "for" => TokenKind::For,
        "in" => TokenKind::In,
        "while" => TokenKind::While,
        "break" => TokenKind::Break,
        "continue" => TokenKind::Continue,
        "return" => TokenKind::Return,
        "true" => TokenKind::True,
        "false" => TokenKind::False,
        "type" => TokenKind::Type,
        "impl" => TokenKind::Impl,
        "self" => TokenKind::SelfValue,
        _ => return None,
    };
    Some(kind)
}

const fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

const fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Characters that may begin some valid token (or whitespace).
const fn is_known_start(c: char) -> bool {
    is_ident_continue(c)
        || matches!(
            c,
            ' ' | '\t'
                | '\r'
                | '\n'
                | '"'
                | '('
                | ')'
                | '{'
                | '}'
                | '['
                | ']'
                | ','
                | ':'
                | ';'
                | '.'
                | '+'
                | '-'
                | '*'
                | '/'
                | '%'
                | '!'
                | '='
                | '<'
                | '>'
                | '&'
                | '|'
                | '?'
        )
}

/// Outcome of scanning an interpolation hole.
enum HoleEnd {
    /// The hole closed with `}`; keep scanning the string.
    Continue,
    /// The string (or input) ended inside the hole.
    StringEnded,
}

struct Lexer<'t, 'd> {
    source: SourceId,
    text: &'t str,
    pos: usize,
    base: u32,
    tokens: Vec<Token>,
    diags: &'d mut Vec<Diagnostic>,
}

impl Lexer<'_, '_> {
    fn peek(&self) -> Option<char> {
        self.text
            .get(self.pos..)
            .and_then(|rest| rest.chars().next())
    }

    fn peek_at(&self, n: usize) -> Option<char> {
        self.text
            .get(self.pos..)
            .and_then(|rest| rest.chars().nth(n))
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos = self.pos.saturating_add(c.len_utf8());
        Some(c)
    }

    fn offset(&self, pos: usize) -> u32 {
        self.base
            .saturating_add(u32::try_from(pos).unwrap_or(u32::MAX))
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.source, self.offset(start), self.offset(end))
    }

    fn slice(&self, start: usize, end: usize) -> &str {
        self.text.get(start..end).unwrap_or("")
    }

    fn push(&mut self, kind: TokenKind, start: usize) {
        let span = self.span(start, self.pos);
        self.tokens.push(Token { kind, span });
    }

    fn error(&mut self, code: &'static str, start: usize, end: usize, message: impl Into<String>) {
        let span = self.span(start, end);
        self.diags.push(Diagnostic::error(code, span, message));
    }

    fn run(&mut self) {
        while let Some(c) = self.peek() {
            let start = self.pos;
            match c {
                '\n' => {
                    self.bump();
                    self.push(TokenKind::Newline, start);
                }
                ' ' | '\t' | '\r' => {
                    self.bump();
                }
                '/' if self.peek_at(1) == Some('/') => self.comment(start),
                '"' => self.string(start),
                c if c.is_ascii_digit() => self.number(start),
                c if is_ident_start(c) => self.ident(start),
                _ => self.operator(start, c),
            }
        }
        let end = self.pos;
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            span: self.span(end, end),
        });
    }

    fn comment(&mut self, start: usize) {
        while let Some(c) = self.peek() {
            if c == '\n' {
                break;
            }
            self.bump();
        }
        let text = self.slice(start, self.pos).trim_end().to_string();
        self.push(TokenKind::Comment(text), start);
    }

    fn ident(&mut self, start: usize) {
        while self.peek().is_some_and(is_ident_continue) {
            self.bump();
        }
        let word = self.slice(start, self.pos);
        if word == "f" && self.peek() == Some('"') {
            self.fstring(start);
            return;
        }
        if word == "r" && self.raw_string_hashes().is_some() {
            self.raw_string(start);
            return;
        }
        if word == "b" && self.peek() == Some('\'') {
            self.byte_lit(start);
            return;
        }
        if let Some(kind) = keyword(word) {
            self.push(kind, start);
            return;
        }
        let word = word.to_string();
        if RESERVED_WORDS.contains(&word.as_str()) {
            self.error(
                "E0010",
                start,
                self.pos,
                format!("`{word}` is a reserved word and cannot be used as an identifier"),
            );
        }
        self.push(TokenKind::Ident(word), start);
    }

    /// Consume digits and `_` separators. Every `_` must be followed by a digit.
    fn digits(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.bump();
            } else if c == '_' {
                let at = self.pos;
                self.bump();
                if !self.peek().is_some_and(|n| n.is_ascii_digit() || n == '_') {
                    self.error(
                        "E0017",
                        at,
                        self.pos,
                        "`_` in a numeric literal must be followed by a digit",
                    );
                }
            } else {
                break;
            }
        }
    }

    /// Consume digits in `radix` (`2`, `8`, `10`, or `16`) and `_` separators.
    fn radix_digits(&mut self, radix: u32) -> bool {
        let is_digit = |c: char| c.is_digit(radix);
        let mut saw_digit = false;
        while let Some(c) = self.peek() {
            if is_digit(c) {
                saw_digit = true;
                self.bump();
            } else if c == '_' {
                let at = self.pos;
                self.bump();
                if !self.peek().is_some_and(|n| is_digit(n) || n == '_') {
                    self.error(
                        "E0017",
                        at,
                        self.pos,
                        "`_` in a numeric literal must be followed by a digit",
                    );
                }
            } else {
                break;
            }
        }
        saw_digit
    }

    fn number(&mut self, start: usize) {
        if self.peek() == Some('0')
            && let Some(prefix) = self.peek_at(1)
            && let Some(radix) = match prefix {
                'x' | 'X' => Some(16),
                'b' | 'B' => Some(2),
                'o' | 'O' => Some(8),
                _ => None,
            }
        {
            self.bump();
            self.bump();
            let digits_start = self.pos;
            let saw_digit = self.radix_digits(radix);
            if self.peek().is_some_and(is_ident_continue) {
                let suffix_start = self.pos;
                while self.peek().is_some_and(is_ident_continue) {
                    self.bump();
                }
                self.error(
                    "E0017",
                    suffix_start,
                    self.pos,
                    "invalid digit or suffix in integer literal",
                );
                self.push(TokenKind::Int(0), start);
                return;
            }
            if !saw_digit {
                self.error(
                    "E0017",
                    start,
                    self.pos,
                    "expected at least one digit after radix prefix",
                );
                self.push(TokenKind::Int(0), start);
                return;
            }
            let clean: String = self
                .slice(digits_start, self.pos)
                .chars()
                .filter(|c| *c != '_')
                .collect();
            let kind = self.int_value_radix(&clean, radix, start);
            self.push(kind, start);
            return;
        }
        let mut is_float = false;
        self.digits();
        if self.peek() == Some('.') && self.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
            self.digits();
            is_float = true;
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            let next = self.peek_at(1);
            let has_sign = matches!(next, Some('+' | '-'));
            let digit_at = if has_sign { 2 } else { 1 };
            if self.peek_at(digit_at).is_some_and(|c| c.is_ascii_digit()) {
                self.bump();
                if has_sign {
                    self.bump();
                }
                self.digits();
                is_float = true;
            }
        }
        if self.peek().is_some_and(is_ident_continue) {
            let suffix_start = self.pos;
            while self.peek().is_some_and(is_ident_continue) {
                self.bump();
            }
            self.error(
                "E0017",
                suffix_start,
                self.pos,
                "invalid suffix on numeric literal",
            );
            let kind = if is_float {
                TokenKind::Float(0.0)
            } else {
                TokenKind::Int(0)
            };
            self.push(kind, start);
            return;
        }
        let clean: String = self
            .slice(start, self.pos)
            .chars()
            .filter(|c| *c != '_')
            .collect();
        let kind = if is_float {
            self.float_value(&clean, start)
        } else {
            self.int_value(&clean, start)
        };
        self.push(kind, start);
    }

    fn float_value(&mut self, clean: &str, start: usize) -> TokenKind {
        match clean.parse::<f64>() {
            Ok(v) if v.is_finite() => TokenKind::Float(v),
            Ok(_) => {
                self.error(
                    "E0012",
                    start,
                    self.pos,
                    "float literal is not finite (overflows binary64)",
                );
                TokenKind::Float(0.0)
            }
            Err(_) => {
                self.error("E0017", start, self.pos, "malformed float literal");
                TokenKind::Float(0.0)
            }
        }
    }

    fn int_value(&mut self, clean: &str, start: usize) -> TokenKind {
        self.int_value_radix(clean, 10, start)
    }

    fn int_value_radix(&mut self, clean: &str, radix: u32, start: usize) -> TokenKind {
        let base = u64::from(radix);
        let mut value: Option<u64> = Some(0);
        for c in clean.chars() {
            let digit = c.to_digit(radix).map(u64::from);
            value = value
                .and_then(|v| v.checked_mul(base))
                .and_then(|v| digit.and_then(|d| v.checked_add(d)));
        }
        if value == Some(INT_MIN_MAGNITUDE) {
            return TokenKind::IntMinMagnitude;
        }
        if let Some(v) = value.and_then(|v| i64::try_from(v).ok()) {
            return TokenKind::Int(v);
        }
        self.int_out_of_range(start);
        TokenKind::Int(0)
    }

    fn int_out_of_range(&mut self, start: usize) {
        self.error(
            "E0013",
            start,
            self.pos,
            "integer literal out of range for `Int` (signed 64-bit)",
        );
    }

    /// Lex one escape sequence (the current char is `\`), appending its value to `out`.
    fn escape(&mut self, out: &mut String) {
        let start = self.pos;
        self.bump();
        let Some(c) = self.peek() else {
            return;
        };
        let simple = match c {
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            '0' => Some('\0'),
            '\\' => Some('\\'),
            '"' => Some('"'),
            _ => None,
        };
        if let Some(value) = simple {
            self.bump();
            out.push(value);
            return;
        }
        match c {
            'u' => {
                self.bump();
                self.unicode_escape(start, out);
            }
            '\n' => {}
            other => {
                self.bump();
                self.error(
                    "E0015",
                    start,
                    self.pos,
                    format!("unknown escape sequence `\\{other}`"),
                );
            }
        }
    }

    /// Lex the `{HEX}` part of a `\u{HEX}` escape.
    fn unicode_escape(&mut self, start: usize, out: &mut String) {
        if self.peek() != Some('{') {
            self.error(
                "E0015",
                start,
                self.pos,
                "expected `{` after `\\u` in unicode escape",
            );
            return;
        }
        self.bump();
        let mut value: u32 = 0;
        let mut count: u32 = 0;
        while let Some(digit) = self.peek().and_then(|c| c.to_digit(16)) {
            self.bump();
            count = count.saturating_add(1);
            value = value.saturating_mul(16).saturating_add(digit);
        }
        if self.peek() != Some('}') {
            self.error(
                "E0015",
                start,
                self.pos,
                "unterminated unicode escape, expected `}`",
            );
            return;
        }
        self.bump();
        if count == 0 || count > 6 {
            self.error(
                "E0015",
                start,
                self.pos,
                "unicode escape must have 1 to 6 hex digits",
            );
            return;
        }
        if let Some(ch) = char::from_u32(value) {
            out.push(ch);
        } else {
            self.error(
                "E0015",
                start,
                self.pos,
                format!("`\\u{{{value:x}}}` is not a valid Unicode scalar value"),
            );
        }
    }

    fn unterminated(&mut self, start: usize) {
        self.error("E0014", start, self.pos, "unterminated string literal");
    }

    /// Lex an ASCII byte literal `b'...'` as an `Int` constant (`0..=255`); the `b` prefix
    /// has already been consumed and the current char is `'`.
    fn byte_lit(&mut self, start: usize) {
        self.bump(); // opening '\''
        let byte: u8 = match self.peek() {
            Some('\'') => {
                self.bump();
                self.error("E0018", start, self.pos, "empty byte literal");
                self.push(TokenKind::Int(0), start);
                return;
            }
            None | Some('\n' | '\r') => {
                self.error("E0018", start, self.pos, "unterminated byte literal");
                self.push(TokenKind::Int(0), start);
                return;
            }
            Some('\\') => self.byte_escape(),
            Some(c) => {
                let c_start = self.pos;
                self.bump();
                if let Some(b) = u8::try_from(u32::from(c))
                    .ok()
                    .filter(|b| (0x20..=0x7E).contains(b))
                {
                    b
                } else {
                    self.error(
                        "E0018",
                        c_start,
                        self.pos,
                        "byte literal must be a printable ASCII character (use `\\xHH` or an escape for other bytes)",
                    );
                    0
                }
            }
        };
        if self.peek() == Some('\'') {
            self.bump();
            self.push(TokenKind::Int(i64::from(byte)), start);
            return;
        }
        let mut closed = false;
        while let Some(c) = self.peek() {
            if c == '\'' {
                self.bump();
                closed = true;
                break;
            }
            if c == '\n' || c == '\r' {
                break;
            }
            self.bump();
            if c == '\\' && self.peek().is_some_and(|n| n != '\n' && n != '\r') {
                self.bump();
            }
        }
        if closed {
            self.error(
                "E0018",
                start,
                self.pos,
                "byte literal may only contain a single ASCII character",
            );
        } else {
            self.error("E0018", start, self.pos, "unterminated byte literal");
        }
        self.push(TokenKind::Int(i64::from(byte)), start);
    }

    /// Lex one escape sequence inside `b'...'`; the current char is `\`.
    fn byte_escape(&mut self) -> u8 {
        let start = self.pos;
        self.bump();
        let Some(c) = self.peek() else {
            return 0;
        };
        let simple = match c {
            'n' => Some(b'\n'),
            'r' => Some(b'\r'),
            't' => Some(b'\t'),
            '\\' => Some(b'\\'),
            '\'' => Some(b'\''),
            '"' => Some(b'"'),
            '0' => Some(b'\0'),
            _ => None,
        };
        if let Some(b) = simple {
            self.bump();
            return b;
        }
        if c == 'x' {
            self.bump();
            let hi = self.peek().and_then(|d| d.to_digit(16));
            if hi.is_some() {
                self.bump();
            }
            let lo = self.peek().and_then(|d| d.to_digit(16));
            if lo.is_some() {
                self.bump();
            }
            if let (Some(h), Some(l)) = (hi, lo)
                && let Ok(val) = u8::try_from(h.saturating_mul(16).saturating_add(l))
            {
                return val;
            }
            self.error(
                "E0015",
                start,
                self.pos,
                "invalid hex byte escape; expected `\\xHH` with two hex digits",
            );
            return 0;
        }
        if c != '\n' && c != '\r' {
            self.bump();
            self.error(
                "E0015",
                start,
                self.pos,
                format!("unknown escape sequence `\\{c}` in byte literal"),
            );
        }
        0
    }

    fn string(&mut self, start: usize) {
        self.bump();
        let mut value = String::new();
        loop {
            match self.peek() {
                None | Some('\n') => {
                    self.unterminated(start);
                    break;
                }
                Some('"') => {
                    self.bump();
                    break;
                }
                Some('\\') => self.escape(&mut value),
                Some(c) => {
                    self.bump();
                    value.push(c);
                }
            }
        }
        self.push(TokenKind::String(value), start);
    }

    /// Number of `#`s between the `r` prefix and the opening `"` of a raw string.
    ///
    /// Returns `None` when the upcoming text does not open a raw string.
    fn raw_string_hashes(&self) -> Option<usize> {
        let rest = self.text.get(self.pos..)?;
        let hashes = rest.bytes().take_while(|b| *b == b'#').count();
        (rest.as_bytes().get(hashes) == Some(&b'"')).then_some(hashes)
    }

    /// Lex an `r"..."` or `r#"..."#` raw string; the `r` prefix has already been consumed.
    ///
    /// Raw strings process no escape sequences and may span several lines.
    fn raw_string(&mut self, start: usize) {
        let hashes = self.raw_string_hashes().unwrap_or(0);
        self.pos = self.pos.saturating_add(hashes).saturating_add(1);
        let content_start = self.pos;
        let mut closer = String::from("\"");
        for _ in 0..hashes {
            closer.push('#');
        }
        let found = self
            .text
            .get(content_start..)
            .and_then(|rest| rest.find(&closer));
        let value = if let Some(len) = found {
            let content_end = content_start.saturating_add(len);
            let value = self.slice(content_start, content_end).to_string();
            self.pos = content_end.saturating_add(closer.len());
            value
        } else {
            let value = self.slice(content_start, self.text.len()).to_string();
            self.pos = self.text.len();
            self.error("E0014", start, self.pos, "unterminated raw string literal");
            value
        };
        self.push(TokenKind::String(value), start);
    }

    /// Lex an `f"..."` string; the `f` prefix has already been consumed.
    fn fstring(&mut self, start: usize) {
        self.bump();
        let mut parts = Vec::new();
        let mut lit = String::new();
        loop {
            match self.peek() {
                None | Some('\n') => {
                    self.unterminated(start);
                    break;
                }
                Some('"') => {
                    self.bump();
                    break;
                }
                Some('\\') => self.escape(&mut lit),
                Some('{') if self.peek_at(1) == Some('{') => {
                    self.bump();
                    self.bump();
                    lit.push('{');
                }
                Some('}') if self.peek_at(1) == Some('}') => {
                    self.bump();
                    self.bump();
                    lit.push('}');
                }
                Some('{') => {
                    if !lit.is_empty() {
                        parts.push(FStringTokenPart::Literal(core::mem::take(&mut lit)));
                    }
                    if matches!(self.hole(start, &mut parts), HoleEnd::StringEnded) {
                        break;
                    }
                }
                Some('}') => {
                    let at = self.pos;
                    self.bump();
                    self.error(
                        "E0016",
                        at,
                        self.pos,
                        "unmatched `}` in f-string; write `}}` for a literal brace",
                    );
                }
                Some(c) => {
                    self.bump();
                    lit.push(c);
                }
            }
        }
        if !lit.is_empty() {
            parts.push(FStringTokenPart::Literal(lit));
        }
        self.push(TokenKind::FString(parts), start);
    }

    /// Scan one `{expr}` interpolation hole; the current char is `{`.
    fn hole(&mut self, string_start: usize, parts: &mut Vec<FStringTokenPart>) -> HoleEnd {
        let open = self.pos;
        self.bump();
        let expr_start = self.pos;
        loop {
            match self.peek() {
                Some('}') => {
                    let text = self.slice(expr_start, self.pos).to_string();
                    self.bump();
                    if text.trim().is_empty() {
                        self.error(
                            "E0016",
                            open,
                            self.pos,
                            "empty interpolation `{}` in f-string",
                        );
                    } else {
                        parts.push(FStringTokenPart::Expr {
                            text,
                            start_offset: self.offset(expr_start),
                        });
                    }
                    return HoleEnd::Continue;
                }
                Some('{') => {
                    let at = self.pos;
                    self.bump();
                    self.error(
                        "E0016",
                        at,
                        self.pos,
                        "`{` is not allowed inside an f-string interpolation",
                    );
                }
                Some('"') => {
                    self.bump();
                    self.error(
                        "E0016",
                        open,
                        self.pos,
                        "unterminated f-string interpolation (string literals are not allowed inside `{...}`)",
                    );
                    return HoleEnd::StringEnded;
                }
                None | Some('\n') => {
                    self.unterminated(string_start);
                    return HoleEnd::StringEnded;
                }
                Some('b') if self.peek_at(1) == Some('\'') => {
                    // Skip over an ASCII byte literal `b'...'` so `b'}'`, `b'{'`, `b'"'` do
                    // not prematurely close or break the interpolation hole.
                    self.bump();
                    self.bump();
                    while let Some(c) = self.peek() {
                        if c == '\'' {
                            self.bump();
                            break;
                        }
                        if c == '\n' {
                            break;
                        }
                        self.bump();
                        if c == '\\' && self.peek().is_some_and(|n| n != '\n') {
                            self.bump();
                        }
                    }
                }
                Some(_) => {
                    self.bump();
                }
            }
        }
    }

    /// Lex an operator or punctuation token whose first char is `c`.
    fn operator(&mut self, start: usize, c: char) {
        self.bump();
        let next = self.peek();
        let (kind, two) = match (c, next) {
            ('(', _) => (TokenKind::LParen, false),
            (')', _) => (TokenKind::RParen, false),
            ('{', _) => (TokenKind::LBrace, false),
            ('}', _) => (TokenKind::RBrace, false),
            ('[', _) => (TokenKind::LBracket, false),
            (']', _) => (TokenKind::RBracket, false),
            (',', _) => (TokenKind::Comma, false),
            (';', _) => (TokenKind::Semi, false),
            ('?', _) => (TokenKind::Question, false),
            (':', Some(':')) => (TokenKind::ColonColon, true),
            (':', _) => (TokenKind::Colon, false),
            ('.', Some('.')) if self.peek_at(1) == Some('=') => {
                self.bump();
                (TokenKind::DotDotEq, true)
            }
            ('.', Some('.')) => (TokenKind::DotDot, true),
            ('.', _) => (TokenKind::Dot, false),
            ('-', Some('>')) => (TokenKind::Arrow, true),
            ('-', Some('=')) => (TokenKind::MinusEq, true),
            ('-', _) => (TokenKind::Minus, false),
            ('=', Some('>')) => (TokenKind::FatArrow, true),
            ('=', Some('=')) => (TokenKind::EqEq, true),
            ('=', _) => (TokenKind::Eq, false),
            ('+', Some('=')) => (TokenKind::PlusEq, true),
            ('+', _) => (TokenKind::Plus, false),
            ('*', Some('=')) => (TokenKind::StarEq, true),
            ('*', _) => (TokenKind::Star, false),
            ('/', Some('=')) => (TokenKind::SlashEq, true),
            ('/', _) => (TokenKind::Slash, false),
            ('%', Some('=')) => (TokenKind::PercentEq, true),
            ('%', _) => (TokenKind::Percent, false),
            ('!', Some('=')) => (TokenKind::BangEq, true),
            ('!', _) => (TokenKind::Bang, false),
            ('<', Some('=')) => (TokenKind::LtEq, true),
            ('<', _) => (TokenKind::Lt, false),
            ('>', Some('=')) => (TokenKind::GtEq, true),
            ('>', _) => (TokenKind::Gt, false),
            ('&', Some('&')) => (TokenKind::AmpAmp, true),
            ('|', Some('|')) => (TokenKind::PipePipe, true),
            ('|', Some('>')) => (TokenKind::PipeGt, true),
            ('|', _) => (TokenKind::Pipe, false),
            ('&', _) => {
                self.error(
                    "E0011",
                    start,
                    self.pos,
                    "unexpected character `&`; did you mean `&&`?",
                );
                return;
            }
            ('#', Some('!')) => {
                self.bump();
                self.error(
                    "E0011",
                    start,
                    self.pos,
                    "unexpected `#!`: a shebang (`#!`) is only allowed on the first line",
                );
                return;
            }
            _ => {
                while self.peek().is_some_and(|n| !is_known_start(n)) {
                    self.bump();
                }
                let found = self.slice(start, self.pos).to_string();
                self.error(
                    "E0011",
                    start,
                    self.pos,
                    format!("unexpected character(s) `{found}`"),
                );
                return;
            }
        };
        if two {
            self.bump();
        }
        self.push(kind, start);
    }
}
