use alloc::vec::Vec;
use morrow_core::{Diagnostic, SourceId, Span};

use crate::token::{Token, TokenKind};

/// Lex UTF-8 Morrow source text into tokens, appending any lexical errors to `diags`.
pub fn lex(source: SourceId, _text: &str, _diags: &mut Vec<Diagnostic>) -> Vec<Token> {
    alloc::vec![Token {
        kind: TokenKind::Eof,
        span: Span::new(source, 0, 0),
    }]
}
