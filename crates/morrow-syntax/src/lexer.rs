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
    lex_impl(source, text, shebang_len(text), 0, false, diags)
}

/// Lex for the parser: skips comment tokens completely without allocating comment strings.
pub(crate) fn lex_for_parser(
    source: SourceId,
    text: &str,
    diags: &mut Vec<Diagnostic>,
) -> Vec<Token> {
    lex_impl(source, text, shebang_len(text), 0, true, diags)
}

fn lex_impl(
    source: SourceId,
    text: &str,
    pos: usize,
    base: u32,
    skip_comments: bool,
    diags: &mut Vec<Diagnostic>,
) -> Vec<Token> {
    // Avoid reserving a full token array for a large comment or string.
    let est = text.len().saturating_div(4).clamp(8, 4096);
    let mut lexer = Lexer {
        source,
        text,
        bytes: text.as_bytes(),
        pos,
        base,
        skip_comments,
        tokens: Vec::with_capacity(est),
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
    lex_impl(source, text, 0, base, false, diags)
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

const fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

const fn is_ident_start_byte(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

const fn is_ident_continue_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn radix_digit_byte(b: u8, radix: u32) -> Option<u32> {
    let d = match b {
        b'0'..=b'9' => u32::from(b.wrapping_sub(b'0')),
        b'a'..=b'f' => u32::from(b.wrapping_sub(b'a')).saturating_add(10),
        b'A'..=b'F' => u32::from(b.wrapping_sub(b'A')).saturating_add(10),
        _ => return None,
    };
    (d < radix).then_some(d)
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
    bytes: &'t [u8],
    pos: usize,
    base: u32,
    skip_comments: bool,
    tokens: Vec<Token>,
    diags: &'d mut Vec<Diagnostic>,
}

impl Lexer<'_, '_> {
    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_byte_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos.saturating_add(offset)).copied()
    }

    fn peek(&self) -> Option<char> {
        let b = self.peek_byte()?;
        if b < 0x80 {
            return Some(char::from(b));
        }
        self.text
            .get(self.pos..)
            .and_then(|rest| rest.chars().next())
    }

    fn peek_at(&self, n: usize) -> Option<char> {
        if n == 1
            && let Some(b0) = self.peek_byte()
            && b0 < 0x80
            && let Some(b1) = self.peek_byte_at(1)
            && b1 < 0x80
        {
            return Some(char::from(b1));
        }
        self.text
            .get(self.pos..)
            .and_then(|rest| rest.chars().nth(n))
    }

    fn bump(&mut self) -> Option<char> {
        let b = self.peek_byte()?;
        if b < 0x80 {
            self.pos = self.pos.saturating_add(1);
            return Some(char::from(b));
        }
        let c = self
            .text
            .get(self.pos..)
            .and_then(|rest| rest.chars().next())?;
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
        while let Some(b) = self.peek_byte() {
            let start = self.pos;
            match b {
                b' ' | b'\t' | b'\r' => {
                    self.pos = self.pos.saturating_add(1);
                    while let Some(nb) = self.peek_byte() {
                        if matches!(nb, b' ' | b'\t' | b'\r') {
                            self.pos = self.pos.saturating_add(1);
                        } else {
                            break;
                        }
                    }
                }
                b'\n' => {
                    self.pos = self.pos.saturating_add(1);
                    self.push(TokenKind::Newline, start);
                }
                b'/' if self.peek_byte_at(1) == Some(b'/') => self.comment(start),
                b'"' => self.string(start),
                b'0'..=b'9' => self.number(start),
                b if is_ident_start_byte(b) => self.ident(start),
                b if b < 0x80 => self.operator_ascii(start, b),
                _ => {
                    if let Some(c) = self.peek() {
                        self.operator(start, c);
                    } else {
                        break;
                    }
                }
            }
        }
        let end = self.pos;
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            span: self.span(end, end),
        });
    }

    fn comment(&mut self, start: usize) {
        self.pos = self.pos.saturating_add(2);
        while let Some(b) = self.peek_byte() {
            if b == b'\n' {
                break;
            }
            self.pos = self.pos.saturating_add(1);
        }
        if !self.skip_comments {
            let text = self.slice(start, self.pos).trim_end().to_string();
            self.push(TokenKind::Comment(text), start);
        }
    }

    fn ident(&mut self, start: usize) {
        self.pos = self.pos.saturating_add(1);
        while self.peek_byte().is_some_and(is_ident_continue_byte) {
            self.pos = self.pos.saturating_add(1);
        }
        let word = self.text.get(start..self.pos).unwrap_or("");
        if word.len() == 1 {
            match word.as_bytes().first().copied() {
                Some(b'f') if self.peek_byte() == Some(b'"') => {
                    self.fstring(start);
                    return;
                }
                Some(b'r') if self.raw_string_hashes().is_some() => {
                    self.raw_string(start);
                    return;
                }
                Some(b'b') if self.peek_byte() == Some(b'\'') => {
                    self.byte_lit(start);
                    return;
                }
                _ => {}
            }
        }
        if let Some(kind) = keyword(word) {
            self.push(kind, start);
            return;
        }
        if RESERVED_WORDS.contains(&word) {
            self.error(
                "E0010",
                start,
                self.pos,
                format!("`{word}` is a reserved word and cannot be used as an identifier"),
            );
        }
        self.push(TokenKind::Ident(String::from(word)), start);
    }

    /// Consume digits and `_` separators. Every `_` must be followed by a digit.
    /// Returns whether any `_` was seen.
    fn digits(&mut self) -> bool {
        let mut saw_underscore = false;
        while let Some(b) = self.peek_byte() {
            if b.is_ascii_digit() {
                self.pos = self.pos.saturating_add(1);
            } else if b == b'_' {
                saw_underscore = true;
                let at = self.pos;
                self.pos = self.pos.saturating_add(1);
                if !self
                    .peek_byte()
                    .is_some_and(|n| n.is_ascii_digit() || n == b'_')
                {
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
        saw_underscore
    }

    /// Consume digits in `radix` (`2`, `8`, `10`, or `16`) and `_` separators.
    fn radix_digits(&mut self, radix: u32) -> bool {
        let mut saw_digit = false;
        while let Some(b) = self.peek_byte() {
            if radix_digit_byte(b, radix).is_some() {
                saw_digit = true;
                self.pos = self.pos.saturating_add(1);
            } else if b == b'_' {
                let at = self.pos;
                self.pos = self.pos.saturating_add(1);
                if !self
                    .peek_byte()
                    .is_some_and(|n| radix_digit_byte(n, radix).is_some() || n == b'_')
                {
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
        if self.peek_byte() == Some(b'0')
            && let Some(prefix) = self.peek_byte_at(1)
            && let Some(radix) = match prefix {
                b'x' | b'X' => Some(16),
                b'b' | b'B' => Some(2),
                b'o' | b'O' => Some(8),
                _ => None,
            }
        {
            self.pos = self.pos.saturating_add(2);
            let digits_start = self.pos;
            let saw_digit = self.radix_digits(radix);
            if self.peek_byte().is_some_and(is_ident_continue_byte) {
                let suffix_start = self.pos;
                while self.peek_byte().is_some_and(is_ident_continue_byte) {
                    self.pos = self.pos.saturating_add(1);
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
            let kind = self.int_value_radix_bytes(digits_start, self.pos, radix, start);
            self.push(kind, start);
            return;
        }
        let mut is_float = false;
        let mut saw_underscore = self.digits();
        if self.peek_byte() == Some(b'.')
            && self.peek_byte_at(1).is_some_and(|b| b.is_ascii_digit())
        {
            self.pos = self.pos.saturating_add(1);
            saw_underscore |= self.digits();
            is_float = true;
        }
        if matches!(self.peek_byte(), Some(b'e' | b'E')) {
            let next = self.peek_byte_at(1);
            let has_sign = matches!(next, Some(b'+' | b'-'));
            let digit_at = if has_sign { 2 } else { 1 };
            if self
                .peek_byte_at(digit_at)
                .is_some_and(|b| b.is_ascii_digit())
            {
                self.pos = self.pos.saturating_add(digit_at);
                saw_underscore |= self.digits();
                is_float = true;
            }
        }
        if self.peek_byte().is_some_and(is_ident_continue_byte) {
            let suffix_start = self.pos;
            while self.peek_byte().is_some_and(is_ident_continue_byte) {
                self.pos = self.pos.saturating_add(1);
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
        let kind = if is_float {
            if saw_underscore {
                let clean: String = self
                    .slice(start, self.pos)
                    .chars()
                    .filter(|c| *c != '_')
                    .collect();
                self.float_value(&clean, start)
            } else {
                let raw = self.text.get(start..self.pos).unwrap_or("");
                self.float_value(raw, start)
            }
        } else {
            self.int_value_radix_bytes(start, self.pos, 10, start)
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

    fn int_value_radix_bytes(
        &mut self,
        digits_start: usize,
        digits_end: usize,
        radix: u32,
        start: usize,
    ) -> TokenKind {
        let base = u64::from(radix);
        let mut value: Option<u64> = Some(0);
        if let Some(slice) = self.bytes.get(digits_start..digits_end) {
            for &b in slice {
                if b == b'_' {
                    continue;
                }
                let digit = radix_digit_byte(b, radix).map(u64::from);
                value = value
                    .and_then(|v| v.checked_mul(base))
                    .and_then(|v| digit.and_then(|d| v.checked_add(d)));
            }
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
        self.pos = self.pos.saturating_add(1); // opening '"'
        let content_start = self.pos;
        // Fast path: scan unescaped contiguous bytes until `"`, `\`, or `\n`.
        while let Some(b) = self.peek_byte() {
            if matches!(b, b'"' | b'\\' | b'\n') {
                break;
            }
            self.pos = self.pos.saturating_add(1);
        }
        match self.peek_byte() {
            Some(b'"') => {
                let value = String::from(self.slice(content_start, self.pos));
                self.pos = self.pos.saturating_add(1);
                self.push(TokenKind::String(value), start);
                return;
            }
            None | Some(b'\n') => {
                let value = String::from(self.slice(content_start, self.pos));
                self.unterminated(start);
                self.push(TokenKind::String(value), start);
                return;
            }
            _ => {}
        }
        let mut value = String::from(self.slice(content_start, self.pos));
        loop {
            let seg_start = self.pos;
            while let Some(b) = self.peek_byte() {
                if matches!(b, b'"' | b'\\' | b'\n') {
                    break;
                }
                self.pos = self.pos.saturating_add(1);
            }
            if self.pos > seg_start {
                value.push_str(self.slice(seg_start, self.pos));
            }
            match self.peek_byte() {
                None | Some(b'\n') => {
                    self.unterminated(start);
                    break;
                }
                Some(b'"') => {
                    self.pos = self.pos.saturating_add(1);
                    break;
                }
                Some(b'\\') => self.escape(&mut value),
                Some(_) => break,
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

    /// Fast ASCII operator/punctuation dispatch.
    fn operator_ascii(&mut self, start: usize, b: u8) {
        self.pos = self.pos.saturating_add(1);
        let next = self.peek_byte();
        let (kind, two) = match (b, next) {
            (b'(', _) => (TokenKind::LParen, false),
            (b')', _) => (TokenKind::RParen, false),
            (b'{', _) => (TokenKind::LBrace, false),
            (b'}', _) => (TokenKind::RBrace, false),
            (b'[', _) => (TokenKind::LBracket, false),
            (b']', _) => (TokenKind::RBracket, false),
            (b',', _) => (TokenKind::Comma, false),
            (b';', _) => (TokenKind::Semi, false),
            (b'?', _) => (TokenKind::Question, false),
            (b':', Some(b':')) => (TokenKind::ColonColon, true),
            (b':', _) => (TokenKind::Colon, false),
            (b'.', Some(b'.')) if self.peek_byte_at(1) == Some(b'=') => {
                self.pos = self.pos.saturating_add(1);
                (TokenKind::DotDotEq, true)
            }
            (b'.', Some(b'.')) => (TokenKind::DotDot, true),
            (b'.', _) => (TokenKind::Dot, false),
            (b'-', Some(b'>')) => (TokenKind::Arrow, true),
            (b'-', Some(b'=')) => (TokenKind::MinusEq, true),
            (b'-', _) => (TokenKind::Minus, false),
            (b'=', Some(b'>')) => (TokenKind::FatArrow, true),
            (b'=', Some(b'=')) => (TokenKind::EqEq, true),
            (b'=', _) => (TokenKind::Eq, false),
            (b'+', Some(b'=')) => (TokenKind::PlusEq, true),
            (b'+', _) => (TokenKind::Plus, false),
            (b'*', Some(b'=')) => (TokenKind::StarEq, true),
            (b'*', _) => (TokenKind::Star, false),
            (b'/', Some(b'=')) => (TokenKind::SlashEq, true),
            (b'/', _) => (TokenKind::Slash, false),
            (b'%', Some(b'=')) => (TokenKind::PercentEq, true),
            (b'%', _) => (TokenKind::Percent, false),
            (b'!', Some(b'=')) => (TokenKind::BangEq, true),
            (b'!', _) => (TokenKind::Bang, false),
            (b'<', Some(b'=')) => (TokenKind::LtEq, true),
            (b'<', _) => (TokenKind::Lt, false),
            (b'>', Some(b'=')) => (TokenKind::GtEq, true),
            (b'>', _) => (TokenKind::Gt, false),
            (b'&', Some(b'&')) => (TokenKind::AmpAmp, true),
            (b'|', Some(b'|')) => (TokenKind::PipePipe, true),
            (b'|', Some(b'>')) => (TokenKind::PipeGt, true),
            (b'|', _) => (TokenKind::Pipe, false),
            (b'&', _) => {
                self.error(
                    "E0011",
                    start,
                    self.pos,
                    "unexpected character `&`; did you mean `&&`?",
                );
                return;
            }
            (b'#', Some(b'!')) => {
                self.pos = self.pos.saturating_add(1);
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
            self.pos = self.pos.saturating_add(1);
        }
        self.push(kind, start);
    }

    /// Lex an operator or punctuation token whose first char is `c` (non-ASCII fallback).
    fn operator(&mut self, start: usize, _c: char) {
        self.bump();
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
    }
}
