use alloc::string::String;
use morrow_core::Span;

/// Lexical token kind for Morrow v0.1.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Keywords
    Import,
    Pub,
    Const,
    Record,
    Enum,
    Fn,
    Extern,
    Let,
    Mut,
    If,
    Else,
    Match,
    For,
    In,
    While,
    Break,
    Continue,
    Return,
    True,
    False,
    Type,
    Impl,
    SelfValue,

    // Identifiers and literals
    Ident(String),
    Int(i64),
    /// Raw magnitude when literal is `9223372036854775808` (valid only after unary `-`).
    IntMinMagnitude,
    Float(f64),
    String(String),
    /// Interpolated string parts: raw text chunks and embedded expression source spans.
    FString(alloc::vec::Vec<FStringTokenPart>),

    // Delimiters & punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    ColonColon,
    Semi,
    Dot,
    DotDot,
    DotDotEq,
    Pipe,
    PipeGt,
    Arrow,
    FatArrow,
    Question,

    // Operators
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    Eq,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    AmpAmp,
    PipePipe,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,

    // Structural
    Newline,
    Comment(String),
    Eof,
}

/// Piece of a lexed `f"..."` string token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FStringTokenPart {
    Literal(String),
    /// Byte slice of the inner expression source text plus its byte offset in the file.
    Expr {
        text: String,
        start_offset: u32,
    },
}

/// Token with its exact UTF-8 byte span.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}
