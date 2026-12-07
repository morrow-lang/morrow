use morrow_core::Span;
use morrow_syntax::TokenKind as T;
use morrow_syntax::token::FStringTokenPart;

use crate::common::{SRC, codes, kinds, lex_all, span_of};

fn ident(name: &str) -> T {
    T::Ident(name.to_string())
}

#[test]
fn keywords_and_identifiers() {
    let src = "import pub const record enum fn extern let mut if else match for in while break continue return true false";
    assert_eq!(
        kinds(src),
        vec![
            T::Import,
            T::Pub,
            T::Const,
            T::Record,
            T::Enum,
            T::Fn,
            T::Extern,
            T::Let,
            T::Mut,
            T::If,
            T::Else,
            T::Match,
            T::For,
            T::In,
            T::While,
            T::Break,
            T::Continue,
            T::Return,
            T::True,
            T::False,
        ]
    );
    assert_eq!(
        kinds("_ _x x1 Foo_Bar f fn_ Int"),
        vec![
            ident("_"),
            ident("_x"),
            ident("x1"),
            ident("Foo_Bar"),
            ident("f"),
            ident("fn_"),
            ident("Int"),
        ]
    );
}

#[test]
fn reserved_words_are_rejected_with_e0010() {
    for word in [
        "async", "await", "trait", "impl", "comptime", "defer", "loop", "struct", "self", "Self",
    ] {
        let src = format!("let {word} = 1");
        let (tokens, diags) = lex_all(&src);
        assert_eq!(codes(&diags), vec!["E0010"], "{word}");
        assert_eq!(diags[0].span, span_of(&src, word));
        assert_eq!(tokens[1].kind, ident(word));
    }
}

#[test]
fn every_operator_and_punctuation() {
    let src =
        "( ) { } [ ] , : :: ; . .. -> => ? + - * / % ! = == != < <= > >= && || += -= *= /= %=";
    assert_eq!(
        kinds(src),
        vec![
            T::LParen,
            T::RParen,
            T::LBrace,
            T::RBrace,
            T::LBracket,
            T::RBracket,
            T::Comma,
            T::Colon,
            T::ColonColon,
            T::Semi,
            T::Dot,
            T::DotDot,
            T::Arrow,
            T::FatArrow,
            T::Question,
            T::Plus,
            T::Minus,
            T::Star,
            T::Slash,
            T::Percent,
            T::Bang,
            T::Eq,
            T::EqEq,
            T::BangEq,
            T::Lt,
            T::LtEq,
            T::Gt,
            T::GtEq,
            T::AmpAmp,
            T::PipePipe,
            T::PlusEq,
            T::MinusEq,
            T::StarEq,
            T::SlashEq,
            T::PercentEq,
        ]
    );
    // Maximal munch without spaces.
    assert_eq!(
        kinds("a..b->c=>d::e"),
        vec![
            ident("a"),
            T::DotDot,
            ident("b"),
            T::Arrow,
            ident("c"),
            T::FatArrow,
            ident("d"),
            T::ColonColon,
            ident("e"),
        ]
    );
}

#[test]
fn integer_literals() {
    assert_eq!(
        kinds("0 42 1_000_000 007 9223372036854775807"),
        vec![
            T::Int(0),
            T::Int(42),
            T::Int(1_000_000),
            T::Int(7),
            T::Int(i64::MAX),
        ]
    );
    assert_eq!(kinds("9223372036854775808"), vec![T::IntMinMagnitude]);
    assert_eq!(kinds("9_223_372_036_854_775_808"), vec![T::IntMinMagnitude]);
    // `1.abs()` and ranges keep the integer separate from the dot.
    assert_eq!(
        kinds("1.abs() 0..10"),
        vec![
            T::Int(1),
            T::Dot,
            ident("abs"),
            T::LParen,
            T::RParen,
            T::Int(0),
            T::DotDot,
            T::Int(10),
        ]
    );
}

#[test]
fn integer_out_of_range_is_e0013() {
    let src = "x = 9223372036854775809";
    let (tokens, diags) = lex_all(src);
    assert_eq!(codes(&diags), vec!["E0013"]);
    assert_eq!(diags[0].span, span_of(src, "9223372036854775809"));
    assert_eq!(tokens[2].kind, T::Int(0));
    let (_, diags) = lex_all("123456789012345678901234567890");
    assert_eq!(codes(&diags), vec!["E0013"]);
}

#[test]
fn float_literals() {
    assert_eq!(
        kinds("0.0 2.25 1.5e-4 1_000.25 2E3 1e+2 6.02e23"),
        vec![
            T::Float(0.0),
            T::Float(2.25),
            T::Float(1.5e-4),
            T::Float(1000.25),
            T::Float(2000.0),
            T::Float(100.0),
            T::Float(6.02e23),
        ]
    );
}

#[test]
fn non_finite_float_is_e0012() {
    let src = "let x = 1e999";
    let (tokens, diags) = lex_all(src);
    assert_eq!(codes(&diags), vec!["E0012"]);
    assert_eq!(diags[0].span, span_of(src, "1e999"));
    assert_eq!(tokens[3].kind, T::Float(0.0));
}

#[test]
fn malformed_numbers_are_e0017() {
    for (src, bad) in [("12abc", "abc"), ("1_", "_"), ("3.5x", "x")] {
        let (_, diags) = lex_all(src);
        assert_eq!(codes(&diags), vec!["E0017"], "{src}");
        assert_eq!(diags[0].span, span_of(src, bad), "{src}");
    }
}

#[test]
fn string_literals_and_escapes() {
    assert_eq!(
        kinds(r#""hello" "" "a\\b\"c\n\r\t\0" "\u{41}\u{1F600}\u{0}" "{not interpolated}""#),
        vec![
            T::String("hello".to_string()),
            T::String(String::new()),
            T::String("a\\b\"c\n\r\t\0".to_string()),
            T::String("A\u{1F600}\0".to_string()),
            T::String("{not interpolated}".to_string()),
        ]
    );
    assert_eq!(kinds("\"héllo ✓\""), vec![T::String("héllo ✓".to_string())]);
}

#[test]
fn invalid_escapes_are_e0015() {
    let cases = [
        (r#""\q""#, r"\q"),
        (r#""\u41""#, r"\u"),
        (r#""\u{}""#, r"\u{}"),
        (r#""\u{1234567}""#, r"\u{1234567}"),
        (r#""\u{D800}""#, r"\u{D800}"),
        (r#""\u{110000}""#, r"\u{110000}"),
        (r#""\u{41""#, r"\u{41"),
    ];
    for (src, bad) in cases {
        let (_, diags) = lex_all(src);
        assert_eq!(codes(&diags), vec!["E0015"], "{src}");
        assert_eq!(diags[0].span, span_of(src, bad), "{src}");
    }
}

#[test]
fn unterminated_strings_are_e0014() {
    let src = "let s = \"abc\nlet t = 1";
    let (tokens, diags) = lex_all(src);
    assert_eq!(codes(&diags), vec!["E0014"]);
    assert_eq!(diags[0].span, span_of(src, "\"abc"));
    // Lexing resumes on the next line.
    assert!(tokens.iter().any(|t| t.kind == ident("t")));
    let (_, diags) = lex_all("\"abc");
    assert_eq!(codes(&diags), vec!["E0014"]);
    let (_, diags) = lex_all("f\"a{x");
    assert_eq!(codes(&diags), vec!["E0014"]);
}

#[test]
fn fstring_parts_and_offsets() {
    let src = r#"f"hi {name}, n={x + 1} {{lit}} \"q\"""#;
    let (tokens, diags) = lex_all(src);
    assert!(diags.is_empty(), "{diags:?}");
    let T::FString(parts) = &tokens[0].kind else {
        panic!("expected f-string, got {:?}", tokens[0].kind);
    };
    let name_at = span_of(src, "name").start;
    let x_at = span_of(src, "x + 1").start;
    assert_eq!(
        parts,
        &vec![
            FStringTokenPart::Literal("hi ".to_string()),
            FStringTokenPart::Expr {
                text: "name".to_string(),
                start_offset: name_at,
            },
            FStringTokenPart::Literal(", n=".to_string()),
            FStringTokenPart::Expr {
                text: "x + 1".to_string(),
                start_offset: x_at,
            },
            FStringTokenPart::Literal(" {lit} \"q\"".to_string()),
        ]
    );
    assert_eq!(
        tokens[0].span,
        Span::new(SRC, 0, u32::try_from(src.len()).unwrap())
    );
}

#[test]
fn f_prefix_only_applies_directly_before_quote() {
    assert_eq!(
        kinds(r#"f "x" ff"y""#),
        vec![
            ident("f"),
            T::String("x".to_string()),
            ident("ff"),
            T::String("y".to_string()),
        ]
    );
}

#[test]
fn malformed_fstrings_are_e0016() {
    let cases = [
        (r#"f"a}b""#, "}"),
        (r#"f"{}""#, "{}"),
        (r#"f"{a{b}""#, "{b"),
        (r#"f"{"x"}""#, r#"{""#),
    ];
    for (src, bad) in cases {
        let (_, diags) = lex_all(src);
        assert_eq!(diags[0].code, "E0016", "{src}: {diags:?}");
        let expected = span_of(src, bad);
        assert_eq!(diags[0].span.start, expected.start, "{src}");
    }
}

#[test]
fn comments_newlines_and_eof() {
    let src = "a // one\n/// doc  \n\nb";
    let (tokens, diags) = lex_all(src);
    assert_eq!(diags, []);
    let all: Vec<T> = tokens.iter().map(|t| t.kind.clone()).collect();
    assert_eq!(
        all,
        vec![
            ident("a"),
            T::Comment("// one".to_string()),
            T::Newline,
            T::Comment("/// doc".to_string()),
            T::Newline,
            T::Newline,
            ident("b"),
            T::Eof,
        ]
    );
    assert_eq!(tokens[1].span, span_of(src, "// one"));
    let eof = tokens.last().unwrap();
    let len = u32::try_from(src.len()).unwrap();
    assert_eq!(eof.span, Span::new(SRC, len, len));
    // CRLF line endings: `\r` is whitespace.
    assert_eq!(kinds("a\r\nb"), vec![ident("a"), T::Newline, ident("b")]);
    assert_eq!(kinds("1__0"), vec![T::Int(10)]);
}

#[test]
fn unexpected_characters_are_e0011() {
    // A single `|` is a valid token since v0.2 (lambdas and or-patterns).
    let src = "let x = 1 @# $ & 2 | 3 é";
    let (_, diags) = lex_all(src);
    assert_eq!(codes(&diags), vec!["E0011", "E0011", "E0011", "E0011"]);
    assert_eq!(diags[0].span, span_of(src, "@#"));
    assert_eq!(diags[1].span, span_of(src, "$"));
    assert_eq!(diags[2].span, span_of(src, "&"));
    assert_eq!(diags[3].span, span_of(src, "é"));
}

#[test]
fn spans_are_utf8_byte_offsets() {
    let src = "\"ü\" x";
    let (tokens, _) = lex_all(src);
    assert_eq!(tokens[0].span, Span::new(SRC, 0, 4));
    assert_eq!(tokens[1].span, Span::new(SRC, 5, 6));
}

#[test]
fn shebang_at_byte_zero_is_trivia_with_exact_offsets() {
    let src = "#!/usr/bin/env morrow\nlet x";
    let (tokens, diags) = lex_all(src);
    assert!(diags.is_empty(), "{diags:?}");
    let kinds: Vec<T> = tokens.iter().map(|t| t.kind.clone()).collect();
    assert_eq!(kinds, vec![T::Newline, T::Let, ident("x"), T::Eof]);
    let let_span = tokens.get(1).map(|t| t.span).unwrap();
    assert_eq!(let_span, Span::new(SRC, 22, 25));
    assert_eq!(
        morrow_syntax::shebang_line(src),
        Some("#!/usr/bin/env morrow")
    );
    assert_eq!(
        morrow_syntax::shebang_line("#!/bin/morrow\r\nx"),
        Some("#!/bin/morrow")
    );
    assert_eq!(kinds_of("#!only"), vec![T::Eof]);
    assert_eq!(morrow_syntax::shebang_line(" #!x"), None);
}

fn kinds_of(src: &str) -> Vec<T> {
    let (tokens, diags) = lex_all(src);
    assert!(diags.is_empty(), "{diags:?}");
    tokens.into_iter().map(|t| t.kind).collect()
}

#[test]
fn shebang_after_byte_zero_is_an_error() {
    for src in ["\n#!/usr/bin/env morrow", " #!x", "let x = 1 #!"] {
        let (_, diags) = lex_all(src);
        assert_eq!(codes(&diags), vec!["E0011"], "{src:?}");
        assert!(
            diags
                .iter()
                .any(|d| d.message.contains("only allowed on the first line")),
            "{diags:?}"
        );
    }
    assert_eq!(
        kinds("\"#!/bin/sh\""),
        vec![T::String("#!/bin/sh".to_string())]
    );
}
