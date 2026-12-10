//! Lexer, parser, and formatter tests for the v0.2 syntax additions: pipelines,
//! lambdas, inclusive ranges, raw strings, `if let`, `let ... else`, match guards,
//! or-patterns, record patterns, record updates, field defaults, and test items.

use morrow_core::{CompileLimits, Span};
use morrow_syntax::{ExprKind, Item, PatternKind, StmtKind, TokenKind as T};

use crate::common::{
    SRC, block_sexpr, codes, expr_sexpr, expr_sexpr_with, fn_body, format_ok, kinds, lex_all,
    mock_sexpr, module_sexpr, parse_errs, parse_ok, parse_with, pattern_sexpr, sexpr, slice,
    span_of, stmt_sexpr, type_sexpr,
};
use crate::corpus::V02;

fn ident(name: &str) -> T {
    T::Ident(name.to_string())
}

fn string(value: &str) -> T {
    T::String(value.to_string())
}

fn body_sexpr(body: &str) -> String {
    let src = format!("fn t() {{\n{body}\n}}");
    block_sexpr(fn_body(&parse_ok(&src)))
}

/// Patterns of the arms of `match x { ... }` built from `arms`.
fn arm_sexprs(arms: &str) -> Vec<String> {
    let src = format!("fn t() {{\nmatch x {{\n{arms}\n}}\n}}");
    let module = parse_ok(&src);
    let Some(tail) = fn_body(&module).tail.as_deref() else {
        panic!("expected a tail")
    };
    let ExprKind::Match { arms, .. } = &tail.kind else {
        panic!("expected a match")
    };
    arms.iter()
        .map(|a| {
            let guard = a
                .guard
                .as_ref()
                .map_or_else(String::new, |g| format!(" if {}", crate::common::sexpr(g)));
            format!("{}{guard}", pattern_sexpr(&a.pattern))
        })
        .collect()
}

#[track_caller]
fn assert_formats(input: &str, expected: &str) {
    assert_eq!(format_ok(input), expected);
    assert_eq!(
        format_ok(expected),
        expected,
        "expected is not a fixed point"
    );
    assert_eq!(
        module_sexpr(&parse_ok(input)),
        module_sexpr(&parse_ok(expected)),
        "formatting changed the AST"
    );
}

/// Format a function body and return it, checking idempotency and AST equality.
#[track_caller]
fn assert_body_formats(input: &str, expected: &str) {
    let src = format!("fn t() {{\n{input}\n}}\n");
    let indented: String = expected
        .lines()
        .map(|l| {
            if l.is_empty() {
                "\n".to_string()
            } else {
                format!("    {l}\n")
            }
        })
        .collect();
    assert_formats(&src, &format!("fn t() {{\n{indented}}}\n"));
}

// ----- lexer -----------------------------------------------------------------

#[test]
fn lexes_pipe_tokens() {
    assert_eq!(
        kinds("a |> b | c || d|>e|f"),
        vec![
            ident("a"),
            T::PipeGt,
            ident("b"),
            T::Pipe,
            ident("c"),
            T::PipePipe,
            ident("d"),
            T::PipeGt,
            ident("e"),
            T::Pipe,
            ident("f"),
        ]
    );
    assert_eq!(kinds("|>|"), vec![T::PipeGt, T::Pipe]);
    assert_eq!(kinds("|||"), vec![T::PipePipe, T::Pipe]);
    let (tokens, _) = lex_all("x |> y");
    assert_eq!(tokens[1].span, span_of("x |> y", "|>"));
}

#[test]
fn lexes_inclusive_ranges() {
    assert_eq!(
        kinds("0..=5 0..5 a.b a..=b"),
        vec![
            T::Int(0),
            T::DotDotEq,
            T::Int(5),
            T::Int(0),
            T::DotDot,
            T::Int(5),
            ident("a"),
            T::Dot,
            ident("b"),
            ident("a"),
            T::DotDotEq,
            ident("b"),
        ]
    );
    assert_eq!(kinds("..= .. ="), vec![T::DotDotEq, T::DotDot, T::Eq]);
    let (tokens, _) = lex_all("1..=2");
    assert_eq!(tokens[1].span, Span::new(SRC, 1, 4));
}

#[test]
fn lexes_raw_strings() {
    assert_eq!(kinds(r#"r"a\nb""#), vec![string(r"a\nb")]);
    assert_eq!(kinds(r#"r"""#), vec![string("")]);
    assert_eq!(kinds("r#\"say \"hi\"\"#"), vec![string("say \"hi\"")]);
    assert_eq!(kinds(r###"r##"a"#b"##"###), vec![string(r##"a"#b"##)]);
    assert_eq!(kinds(r#"r"\u{41} {x}""#), vec![string(r"\u{41} {x}")]);
    // Raw strings may contain raw newlines without producing a Newline token.
    assert_eq!(
        kinds("r\"line1\nline2\" x"),
        vec![string("line1\nline2"), ident("x")]
    );
    let hashes = "#".repeat(16);
    let src = format!("r{hashes}\"deep\"{hashes}");
    assert_eq!(kinds(&src), vec![string("deep")]);
    // `r` alone, or followed by other identifier characters, is an identifier.
    assert_eq!(
        kinds("r rx r_ r1"),
        vec![ident("r"), ident("rx"), ident("r_"), ident("r1")]
    );
    let src = r##"let s = r#"x"#"##;
    let (tokens, diags) = lex_all(src);
    assert_eq!(codes(&diags), Vec::<&str>::new());
    assert_eq!(tokens[3].kind, string("x"));
    assert_eq!(tokens[3].span, span_of(src, r##"r#"x"#"##));
}

#[test]
fn unterminated_raw_strings_are_e0014() {
    let src = "x r\"abc\ndef";
    let (tokens, diags) = lex_all(src);
    assert_eq!(codes(&diags), vec!["E0014"]);
    assert_eq!(diags[0].span, span_of(src, "r\"abc\ndef"));
    assert_eq!(tokens[1].kind, string("abc\ndef"));
    assert_eq!(tokens.last().map(|t| &t.kind), Some(&T::Eof));

    let src = "r#\"abc\"";
    let (_, diags) = lex_all(src);
    assert_eq!(codes(&diags), vec!["E0014"]);
    assert_eq!(diags[0].span, Span::new(SRC, 0, 7));

    // `r#` not followed by `"` is not a raw string.
    let (tokens, diags) = lex_all("r#x");
    assert_eq!(codes(&diags), vec!["E0011"]);
    assert_eq!(tokens[0].kind, ident("r"));
}

// ----- pipelines and ranges --------------------------------------------------

#[test]
fn pipelines_are_left_associative_and_lowest_precedence() {
    assert_eq!(expr_sexpr("a |> f"), "(|> a f)");
    assert_eq!(expr_sexpr("a |> f(b) |> g"), "(|> (|> a (call f b)) g)");
    assert_eq!(expr_sexpr("a || b |> f"), "(|> (|| a b) f)");
    assert_eq!(expr_sexpr("a + 1 |> f && g"), "(|> (+ a 1) (&& f g))");
    assert_eq!(expr_sexpr("(a |> f) + 1"), "(+ (|> a f) 1)");
    assert_eq!(expr_sexpr("a |> (f |> g)"), "(|> a (|> f g))");
    assert_eq!(
        expr_sexpr("xs |> map(|x| x * 2) |> sum()"),
        "(|> (|> xs (call map (lambda (x) (* x 2)))) (call sum))"
    );
    assert_eq!(
        expr_sexpr_with("xs |> git.branches()", "import git"),
        "(|> xs (call (. git branches)))"
    );
}

#[test]
fn newlines_around_pipes_do_not_end_statements() {
    assert_eq!(
        body_sexpr("let y = xs\n    |> f\n\n    |> g\ny"),
        "{let y = (|> (|> xs f) g); => y}"
    );
    assert_eq!(
        body_sexpr("let y = xs |>\n    f\ny"),
        "{let y = (|> xs f); => y}"
    );
    // Comments between stages are skipped.
    assert_eq!(
        body_sexpr("let y = xs\n    // why\n    |> f\ny"),
        "{let y = (|> xs f); => y}"
    );
}

#[test]
fn pipe_spans_cover_both_sides() {
    let src = "fn t() {\n    a |> f(b)\n}";
    let module = parse_ok(src);
    let tail = fn_body(&module).tail.as_deref().unwrap();
    assert_eq!(tail.span, span_of(src, "a |> f(b)"));
}

#[test]
fn inclusive_ranges() {
    assert_eq!(expr_sexpr("0..=n"), "(..= 0 n)");
    assert_eq!(expr_sexpr("a + 1..=b * 2"), "(..= (+ a 1) (* b 2))");
    assert_eq!(
        body_sexpr("for i in 1..=\n10 { log(i) }"),
        "{for i in (..= 1 10) {=> (call log i)}}"
    );
    let diags = parse_errs("fn t() { a..=b..=c }");
    assert_eq!(codes(&diags), vec!["E0032"]);
    let diags = parse_errs("fn t() { a..b..=c }");
    assert_eq!(codes(&diags), vec!["E0032"]);
}

// ----- lambdas ---------------------------------------------------------------

#[test]
fn lambda_forms() {
    assert_eq!(expr_sexpr("|| 1"), "(lambda () 1)");
    assert_eq!(expr_sexpr("| | 1"), "(lambda () 1)");
    assert_eq!(expr_sexpr("|x| x + 1"), "(lambda (x) (+ x 1))");
    assert_eq!(expr_sexpr("|x: Int| x"), "(lambda (x: Int) x)");
    assert_eq!(expr_sexpr("|a, b| a"), "(lambda (a, b) a)");
    assert_eq!(
        expr_sexpr("|a: Int, b: List<String>,| a"),
        "(lambda (a: Int, b: List<String>) a)"
    );
    assert_eq!(
        expr_sexpr("|x| { let y = x; y }"),
        "(lambda (x) {let y = x; => y})"
    );
    assert_eq!(
        expr_sexpr("|x| if x { 1 } else { 2 }"),
        "(lambda (x) (if x {=> 1} {=> 2}))"
    );
    assert_eq!(
        expr_sexpr("|x| match x { _ => 0 }"),
        "(lambda (x) (match x [_ => 0]))"
    );
    assert_eq!(
        expr_sexpr("|x| |y| x + y"),
        "(lambda (x) (lambda (y) (+ x y)))"
    );
    assert_eq!(expr_sexpr("|x| x |> f"), "(lambda (x) (|> x f))");
    assert_eq!(expr_sexpr("(|x| x) |> f"), "(|> (lambda (x) x) f)");
    assert_eq!(
        expr_sexpr("fold(xs, 0, |acc, x| acc + x)"),
        "(call fold xs 0 (lambda (acc, x) (+ acc x)))"
    );
    assert_eq!(expr_sexpr("a || b"), "(|| a b)");
    assert_eq!(
        body_sexpr("let f = |x|\n    x\nf"),
        "{let f = (lambda (x) x); => f}"
    );
}

#[test]
fn lambda_spans_and_errors() {
    let src = "fn t() {\n    |a: Int, b| a\n}";
    let module = parse_ok(src);
    let tail = fn_body(&module).tail.as_deref().unwrap();
    assert_eq!(tail.span, span_of(src, "|a: Int, b| a"));
    let ExprKind::Lambda { params, .. } = &tail.kind else {
        panic!()
    };
    assert_eq!(params[0].2, span_of(src, "a: Int"));
    assert_eq!(params[1].2, span_of(src, "b|").start_slice(1));

    let diags = parse_errs("fn t() { |1| x }");
    assert_eq!(codes(&diags), vec!["E0030"]);
    let diags = parse_errs("fn t() { |x x }");
    assert_eq!(codes(&diags), vec!["E0030"]);
    let diags = parse_errs("fn t() { |x| }");
    assert_eq!(codes(&diags), vec!["E0030"]);
}

/// Shrink a span to its first `n` bytes.
trait StartSlice {
    fn start_slice(self, n: u32) -> Self;
}

impl StartSlice for Span {
    fn start_slice(self, n: u32) -> Self {
        Self::new(self.source, self.start, self.start.saturating_add(n))
    }
}

// ----- record updates --------------------------------------------------------

#[test]
fn record_updates() {
    assert_eq!(expr_sexpr("Point(..p)"), "(update Point ..p)");
    assert_eq!(
        expr_sexpr("Point(..p, x: 1, y: a + b,)"),
        "(update Point ..p x: 1 y: (+ a b))"
    );
    assert_eq!(
        expr_sexpr("geo.Point(\n..base(),\nx: 5\n)"),
        "(update geo.Point ..(call base) x: 5)"
    );
    assert_eq!(
        expr_sexpr_with("geo.Point(..p, x: 1)", "import geo"),
        "(update geo.Point ..p x: 1)"
    );
    assert_eq!(
        expr_sexpr("Point(..Point(..p, x: 1), y: 2)"),
        "(update Point ..(update Point ..p x: 1) y: 2)"
    );
    let src = "fn t() {\n    geo.Point(..p, x: 1)\n}";
    let module = parse_ok(src);
    let tail = fn_body(&module).tail.as_deref().unwrap();
    assert_eq!(tail.span, span_of(src, "geo.Point(..p, x: 1)"));
    let ExprKind::RecordUpdate(update) = &tail.kind else {
        panic!()
    };
    assert_eq!(update.fields[0].2, span_of(src, "x: 1"));
}

#[test]
fn record_update_errors() {
    for src in [
        "fn t() { f(1)(..p) }",
        "fn t() { a.b.c(..p) }",
        "fn t() { Point(..p x: 1) }",
        "fn t() { Point(..p, 1) }",
        "fn t() { Point(..) }",
    ] {
        assert_eq!(codes(&parse_errs(src)), vec!["E0030"], "{src}");
    }
}

// ----- if let and let else ---------------------------------------------------

#[test]
fn if_let_chains() {
    assert_eq!(
        expr_sexpr("if let Some(x) = opt { x } else { 0 }"),
        "(if-let (Some $x) opt {=> x} {=> 0})"
    );
    assert_eq!(
        expr_sexpr("if let Ok(v) = parse(s) { v }"),
        "(if-let (Ok $v) (call parse s) {=> v})"
    );
    assert_eq!(
        expr_sexpr("if c { 1 } else if let Some(x) = o { x } else if d { 2 } else { 3 }"),
        "(if c {=> 1} (if-let (Some $x) o {=> x} (if d {=> 2} {=> 3})))"
    );
    assert_eq!(
        expr_sexpr("if let Point(x, ..) | Some(x) = p { x }"),
        "(if-let (or (record Point x: $x ..) (Some $x)) p {=> x})"
    );
    assert_eq!(
        expr_sexpr("if let Some(x) = a |> f {\nx\n}\nelse {\n0\n}"),
        "(if-let (Some $x) (|> a f) {=> x} {=> 0})"
    );
    let diags = parse_errs("fn t() { if let Some(x) opt { x } }");
    assert_eq!(codes(&diags), vec!["E0030"]);
}

#[test]
fn let_else_statements() {
    assert_eq!(
        body_sexpr("let Some(x) = opt else { return }"),
        "{let (Some $x) = opt else {return}}"
    );
    assert_eq!(
        body_sexpr("let Point(x: px, y, ..) = p else {\nreturn 0\n}"),
        "{let (record Point x: $px y: $y ..) = p else {return 0}}"
    );
    assert_eq!(
        body_sexpr("let x = f() else { return }"),
        "{let $x = (call f) else {return}}"
    );
    assert_eq!(
        body_sexpr("let _ = f()\nelse { return }"),
        "{let _ = (call f) else {return}}"
    );
    assert_eq!(
        body_sexpr("let None = o else { return }"),
        "{let None = o else {return}}"
    );
    assert_eq!(
        body_sexpr("let 1 | 2 = n else { return }"),
        "{let (or 1 2) = n else {return}}"
    );
    assert_eq!(
        body_sexpr("let Kind::A(v) = k else { return }"),
        "{let (Kind::A $v) = k else {return}}"
    );
    // A trailing `if ... else` belongs to the value, not to `let ... else`.
    assert_eq!(
        body_sexpr("let v = if c { 1 } else { 2 }"),
        "{let v = (if c {=> 1} {=> 2})}"
    );
    assert_eq!(
        body_sexpr("let v = if c { 1 } else { 2 } else { return }"),
        "{let $v = (if c {=> 1} {=> 2}) else {return}}"
    );
    // Plain lets are unchanged.
    assert_eq!(
        body_sexpr("let mut x: Int = 1\nlet y = 2"),
        "{let mut x: Int = 1; let y = 2}"
    );
    let src = "fn t() {\n    let Some(x) = o else { return }\n}";
    let module = parse_ok(src);
    let stmt = &fn_body(&module).stmts[0];
    assert_eq!(stmt.span, span_of(src, "let Some(x) = o else { return }"));
    let StmtKind::LetElse { pattern, .. } = &stmt.kind else {
        panic!()
    };
    assert_eq!(pattern.span, span_of(src, "Some(x)"));
}

#[test]
fn let_else_errors() {
    for (src, code) in [
        ("fn t() { let Some(x) = o else return }", "E0030"),
        ("fn t() { let mut x = o else { return } }", "E0030"),
        ("fn t() { let x: Int = o else { return } }", "E0030"),
        ("fn t() { let Some(x) o else { return } }", "E0030"),
    ] {
        assert_eq!(codes(&parse_errs(src)), vec![code], "{src}");
    }
    // Since v0.9, `let <Pattern> = <Expr>` without `else` parses as `StmtKind::LetPattern`
    // (refutability is checked in the typechecker).
    let src = "fn t() {\n    let Point(x, y) = p\n}";
    let module = parse_ok(src);
    assert!(matches!(
        &fn_body(&module).stmts[0].kind,
        StmtKind::LetPattern { .. }
    ));
}

// ----- match enhancements ----------------------------------------------------

#[test]
fn or_patterns_and_guards() {
    assert_eq!(
        arm_sexprs(
            "0 | 1 => a\n\
             \"x\" | \"y\" | \"z\" => b\n\
             -1 |\n-2 => c\n\
             Some(1 | 2) => d\n\
             n if n > 10 => e\n\
             Some(x) | Err(x) if x == 0 && y => f\n\
             _ if g(|v| v) => h\n\
             _ => i"
        ),
        vec![
            "(or 0 1)",
            "(or \"x\" \"y\" \"z\")",
            "(or -1 -2)",
            "(Some (or 1 2))",
            "$n if (> n 10)",
            "(or (Some $x) (Err $x)) if (&& (== x 0) y)",
            "_ if (call g (lambda (v) v))",
            "_",
        ]
    );
    let src = "fn t() {\n    match x {\n        1 | 2 if c => 3,\n    }\n}";
    let module = parse_ok(src);
    let tail = fn_body(&module).tail.as_deref().unwrap();
    let ExprKind::Match { arms, .. } = &tail.kind else {
        panic!()
    };
    assert_eq!(arms[0].pattern.span, span_of(src, "1 | 2"));
    assert_eq!(
        arms[0].guard.as_ref().map(|g| g.span),
        Some(span_of(src, "c =>").start_slice(1))
    );
    assert_eq!(arms[0].span, span_of(src, "1 | 2 if c => 3"));
}

#[test]
fn record_patterns() {
    assert_eq!(
        arm_sexprs(
            "Point(x: 0, y: 0) => a\n\
             Point(x, y) => b\n\
             Point(x: px, ..) => c\n\
             Point(..) => d\n\
             Point() => e\n\
             geo.Point(x: Some(v), y: _,) => f\n\
             Line(from: Point(x, ..), to: _) => g\n\
             Some(Point(x)) => h\n\
             Kind::Pair(a, b) => i\n\
             git.Kind::Remote(r) => j\n\
             Ok(Point(x, ..)) | Err(x) => k"
        ),
        vec![
            "(record Point x: 0 y: 0)",
            "(record Point x: $x y: $y)",
            "(record Point x: $px ..)",
            "(record Point ..)",
            "(record Point )",
            "(record geo.Point x: (Some $v) y: _)",
            "(record Line from: (record Point x: $x ..) to: _)",
            "(Some (record Point x: $x))",
            "(Kind::Pair $a $b)",
            "(git.Kind::Remote $r)",
            "(or (Ok (record Point x: $x ..)) (Err $x))",
        ]
    );
    let src = "fn t() {\n    match p {\n        Point(x: px, y) => 1,\n    }\n}";
    let module = parse_ok(src);
    let tail = fn_body(&module).tail.as_deref().unwrap();
    let ExprKind::Match { arms, .. } = &tail.kind else {
        panic!()
    };
    let PatternKind::Record { fields, .. } = &arms[0].pattern.kind else {
        panic!()
    };
    assert_eq!(fields[0].2, span_of(src, "x: px"));
    assert_eq!(fields[1].2, span_of(src, "y)").start_slice(1));
    assert_eq!(fields[1].1.span, fields[1].2);
}

#[test]
fn record_pattern_errors() {
    for src in [
        "fn t() { match p { Point(.., x) => 1 } }",
        "fn t() { match p { Point(1) => 1 } }",
        "fn t() { match p { Point(x:) => 1 } }",
        "fn t() { match p { geo.Point => 1 } }",
        "fn t() { match p { 1 | => 1 } }",
        "fn t() { match p { x if => 1 } }",
    ] {
        assert_eq!(codes(&parse_errs(src)), vec!["E0030"], "{src}");
    }
}

// ----- record field defaults -------------------------------------------------

#[test]
fn record_field_defaults() {
    let src = "record Options {\n\
               name: String = \"x\",\n\
               raw: String = r\"\\d\"\n\
               jobs: Int = -4,\n\
               ratio: Float = 0.5,\n\
               neg: Float = -1.5\n\
               on: Bool = true, off: Bool = false\n\
               unit: Unit = ()\n\
               min: Int = -9223372036854775808\n\
               tags: List<String>\n\
               }";
    let module = parse_ok(src);
    let Item::Record(r) = &module.items[0] else {
        panic!()
    };
    let defaults: Vec<Option<String>> = r
        .fields
        .iter()
        .map(|f| f.default.as_ref().map(sexpr))
        .collect();
    assert_eq!(
        defaults,
        vec![
            Some("\"x\"".to_string()),
            Some("\"\\\\d\"".to_string()),
            Some("(- 4)".to_string()),
            Some("0.5".to_string()),
            Some("(- 1.5)".to_string()),
            Some("true".to_string()),
            Some("false".to_string()),
            Some("()".to_string()),
            Some("-9223372036854775808".to_string()),
            None,
        ]
    );
    assert_eq!(r.fields[2].span, span_of(src, "jobs: Int = -4"));
    // `>=` after a generic type splits into `>` and `=`.
    let module = parse_ok("record R { xs: List<Int>= \"\" }");
    let Item::Record(r) = &module.items[0] else {
        panic!()
    };
    assert_eq!(
        r.fields[0].default.as_ref().map(sexpr),
        Some("\"\"".to_string())
    );
}

#[test]
fn record_field_rich_defaults_parse_as_expressions() {
    let src = "record Config {\n\
               theme: Option<String> = None\n\
               name: Option<String> = Some(\"x\")\n\
               env: List<String> = []\n\
               aliases: Map<String, String> = [\"g\": \"git\"]\n\
               empty: Map<String, String> = [:]\n\
               kind: Kind = Kind::Branch\n\
               plugins: Plugins = Plugins()\n\
               nested: Plugins = defs.Plugins(allow_env: [\"FOO\"])\n\
               port: Int = defs.PORT\n\
               bad: Int = 1 + 2\n\
               }";
    let module = parse_ok(src);
    let Item::Record(r) = &module.items[0] else {
        panic!()
    };
    assert_eq!(r.fields.len(), 10);
    assert!(r.fields.iter().all(|f| f.default.is_some()));
}

#[test]
fn record_field_default_errors() {
    for src in [
        "record R { x: Int = }",
        "record R { x: Int = 1 +\n y: Int }",
    ] {
        assert!(!parse_errs(src).is_empty(), "{src}");
    }
}

// ----- test items ------------------------------------------------------------

#[test]
fn test_items_with_mocks() {
    let src = "import git\n\
               test \"branch name\" {\n\
               mock git.current_branch = || Ok(\"main\")\n\
               mock now = |tz: String, n| n + 1; mock log = |m| {}\n\
               \n\
               let b = run()\n\
               assert_eq(b, \"main\")\n\
               }\n\
               fn test() {}\n";
    let module = parse_ok(src);
    assert_eq!(module.items.len(), 3);
    let Item::Test(t) = &module.items[1] else {
        panic!("expected a test item, got {:?}", module.items[1])
    };
    assert_eq!(t.name, "branch name");
    let mocks: Vec<String> = t.mocks.iter().map(mock_sexpr).collect();
    assert_eq!(
        mocks,
        vec![
            "mock git.current_branch = (lambda () (call Ok \"main\"))",
            "mock now = (lambda (tz: String, n) (+ n 1))",
            "mock log = (lambda (m) {})",
        ]
    );
    assert_eq!(
        block_sexpr(&t.body),
        "{let b = (call run); => (call assert_eq b \"main\")}"
    );
    assert_eq!(
        t.mocks[0].span,
        span_of(src, "mock git.current_branch = || Ok(\"main\")")
    );
    let start = span_of(src, "test \"branch").start;
    let end = span_of(src, "}\nfn").start + 1;
    assert_eq!(t.span, Span::new(SRC, start, end));
    assert!(matches!(&module.items[2], Item::Fn(f) if f.name == "test"));
}

#[test]
fn test_items_without_mocks_and_contextual_words() {
    let src = "test r\"raw name\" { assert(true) }\n\
               test \"empty\" {}\n\
               test \"later mocks are calls\" {\n\
               let mock = 1\n\
               mock(mock)\n\
               mock\n\
               }\n\
               fn f() { let test = 1; test }\n";
    let module = parse_ok(src);
    let names: Vec<&str> = module
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Test(t) => Some(t.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names, vec!["raw name", "empty", "later mocks are calls"]);
    let Item::Test(t) = &module.items[2] else {
        panic!()
    };
    assert_eq!(t.mocks.len(), 0);
    assert_eq!(
        block_sexpr(&t.body),
        "{let mock = 1; (call mock mock); => mock}"
    );
}

#[test]
fn parameterized_tests_parse_typed_params() {
    let src = "test \"reverse is an involution\"(xs: List<Int>, s: String) {\n\
               mock now = || 1\n\
               assert_eq(xs.reverse().reverse(), xs)\n\
               }\n\
               test \"plain\" { 1 }\n\
               test \"no params\"() {}\n";
    let module = parse_ok(src);
    let tests: Vec<_> = module
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Test(t) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(tests.len(), 3);
    let params: Vec<String> = tests[0]
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, type_sexpr(&p.ty)))
        .collect();
    assert_eq!(params, vec!["xs: List<Int>", "s: String"]);
    assert_eq!(slice(src, tests[0].params[1].span), "s: String");
    assert_eq!(tests[0].mocks.len(), 1);
    assert_eq!(tests[1].params, Vec::new());
    assert_eq!(tests[2].params, Vec::new());
    for (src, code) in [
        ("test \"x\"(a) {}", "E0030"),
        ("test \"x\"(a: Int {}", "E0030"),
        ("test \"x\"(a: Int)", "E0030"),
    ] {
        assert_eq!(codes(&parse_errs(src)), vec![code], "{src}");
    }
}

#[test]
fn parameterized_tests_format_losslessly() {
    let input = "test  \"adds\"( a:Int,b : Map<String,List<Int>> ){\nassert_eq(a,a)\n}\n\
                 test \"mocked\"(x: Int) {\nmock now = || x\n\n// keep\nassert(x == x)\n}\n\
                 test \"wide\"(\n    first: Int,\n    // why\n    second: String,\n) {}\n";
    let expected = "test \"adds\"(a: Int, b: Map<String, List<Int>>) {\n    assert_eq(a, a)\n}\n\n\
                    test \"mocked\"(x: Int) {\n    mock now = || x\n\n    // keep\n    assert(x == x)\n}\n\n\
                    test \"wide\"(\n    first: Int,\n    // why\n    second: String,\n) {}\n";
    let formatted = format_ok(input);
    assert_eq!(formatted, expected);
    assert_eq!(format_ok(&formatted), formatted);
    // Formatting keeps the parsed parameters.
    let before = parse_ok(input);
    let after = parse_ok(&formatted);
    let names = |m: &morrow_syntax::Module| -> Vec<Vec<String>> {
        m.items
            .iter()
            .filter_map(|i| match i {
                Item::Test(t) => Some(
                    t.params
                        .iter()
                        .map(|p| format!("{}: {}", p.name, type_sexpr(&p.ty)))
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    };
    assert_eq!(names(&before), names(&after));
}

#[test]
fn test_item_errors() {
    for (src, code) in [
        ("test {}", "E0030"),
        ("test foo {}", "E0030"),
        ("pub test \"x\" {}", "E0030"),
        ("test \"x\"", "E0030"),
        ("test \"x\" { mock f = 1 }", "E0030"),
        ("test \"x\" { mock f |x| x }", "E0030"),
        ("test \"x\" { mock f = |x| x y }", "E0030"),
        ("test \"x\" { mock a.b.c = || 1 }", "E0030"),
    ] {
        assert_eq!(codes(&parse_errs(src)), vec![code], "{src}");
    }
    // Recovery resumes at the next `test "..."` item.
    let (module, diags) = parse_with("fn f( {}\ntest \"ok\" { 1 }\n", &CompileLimits::default());
    assert_eq!(codes(&diags), vec!["E0030"]);
    assert!(matches!(module.items.as_slice(), [Item::Test(t)] if t.name == "ok"));
}

// ----- nesting limits --------------------------------------------------------

#[test]
fn deep_v02_nesting_is_rejected_without_overflow() {
    let n = 20_000;
    let sources = [
        format!("fn t() {{ {} 1 }}", "|x| ".repeat(n)),
        format!("fn t() {{ {} 1 }}", "|| ".repeat(n)),
        format!("fn t() {{ a{} }}", " |> f".repeat(n)),
        format!(
            "fn t() {{ match x {{ {}1{} => 1 }} }}",
            "Some(".repeat(n),
            ")".repeat(n)
        ),
        format!(
            "fn t() {{ match x {{ {}1{} => 1 }} }}",
            "P(a: ".repeat(n),
            ")".repeat(n)
        ),
        format!(
            "fn t() {{ {} {{}} }}",
            "if let Some(x) = y {} else ".repeat(n)
        ),
        format!("fn t() {{ {}p{} }}", "P(..".repeat(n), ")".repeat(n)),
        format!(
            "fn t() {{ {}return{} }}",
            "let Some(x) = y else { ".repeat(n),
            " }".repeat(n)
        ),
    ];
    for src in &sources {
        let (_, diags) = parse_with(src, &CompileLimits::default());
        assert!(
            codes(&diags).contains(&"E0020"),
            "{:?} for {}",
            codes(&diags),
            src.get(..60).unwrap_or(src)
        );
    }
}

// ----- formatter -------------------------------------------------------------

#[test]
fn v02_corpus_is_a_fixed_point() {
    assert_eq!(format_ok(V02), V02);
    let messy = V02
        .replace("    ", " ")
        .replace(" |> ", "|>")
        .replace(" => ", "=>")
        .replace(" = ", "=");
    assert_eq!(format_ok(&messy), V02);
    assert_eq!(
        module_sexpr(&parse_ok(V02)),
        module_sexpr(&parse_ok(&messy))
    );
}

#[test]
fn formats_pipelines() {
    assert_body_formats("a|>f( b )|>g", "a |> f(b) |> g");
    assert_body_formats(
        "let y = xs |>\nmap(|x| x) |> sum()",
        "let y = xs\n    |> map(|x| x)\n    |> sum()",
    );
    assert_body_formats(
        "xs\n|> map(|x| x)\n  // note\n|> sum()",
        "xs\n    |> map(|x| x)\n    // note\n    |> sum()",
    );
    assert_body_formats(
        "let y = xs\n|> fold(0, |acc,\nx| acc + x)",
        "let y = xs\n    |> fold(\n        0,\n        |acc, x| acc + x,\n    )",
    );
    assert_body_formats("f(xs\n|> g, 1)", "f(\n    xs\n        |> g,\n    1,\n)");
    assert_body_formats("(a |> f) + 1", "(a |> f) + 1");
    assert_body_formats("a |> (f |> g)", "a |> (f |> g)");
    assert_body_formats("(a |> f) |> g", "a |> f |> g");
    assert_body_formats("(a || b) |> f", "a || b |> f");
    assert_body_formats("(|x| x) |> f", "(|x| x) |> f");
    assert_body_formats("a |> (|x| x) |> g", "a |> (|x| x) |> g");
    assert_body_formats("a |> (|x| x)", "a |> (|x| x)");
    assert_body_formats("(a |> f).len()", "(a |> f).len()");
}

#[test]
fn formats_lambdas() {
    assert_body_formats("|a,b|a+b", "|a, b| a + b");
    assert_body_formats("| |  1", "|| 1");
    assert_body_formats("||1", "|| 1");
    assert_body_formats("|x:List<Int>,y : Int| x", "|x: List<Int>, y: Int| x");
    assert_body_formats("|x| { x }", "|x| { x }");
    assert_body_formats(
        "let f = |x| {\nlet y = x\ny\n}",
        "let f = |x| {\n    let y = x\n    y\n}",
    );
    assert_body_formats("-(|x| x)", "-(|x| x)");
    assert_body_formats("(|x| x)(1)", "(|x| x)(1)");
    assert_body_formats("a + (|x| x)", "a + (|x| x)");
    assert_body_formats("a || (|| b)", "a || (|| b)");
    assert_body_formats("(|x| x) + 1", "(|x| x) + 1");
    assert_body_formats("|x| (|y| y)", "|x| |y| y");
    assert_body_formats("|x| (x |> f)", "|x| x |> f");
}

#[test]
fn formats_ranges_and_raw_strings() {
    assert_body_formats("for i in 0 ..= n {}", "for i in 0..=n {}");
    assert_body_formats("(a + 1)..=(b * 2)", "a + 1..=b * 2");
    assert_body_formats("(a..=b)..c", "(a..=b)..c");
    assert_body_formats("let s = r\"a\\b\"", "let s = r\"a\\b\"");
    assert_body_formats("let s = r#\"say \"hi\"\"#", "let s = r#\"say \"hi\"\"#");
    assert_body_formats("f(r\"x\",  \"y\")", "f(r\"x\", \"y\")");
    assert_formats(
        "fn t() -> String { r\"line1\nline2\" }\n",
        "fn t() -> String {\n    r\"line1\nline2\"\n}\n",
    );
    assert_formats(
        "const P=r\"\\d+\"\nrecord R{p:String=r#\"\"\"#}\n",
        "const P = r\"\\d+\"\n\nrecord R {\n    p: String = r#\"\"\"#,\n}\n",
    );
    assert_body_formats(
        "match s { r\"a\\n\" => 1, _ => 2 }",
        "match s {\n    r\"a\\n\" => 1,\n    _ => 2,\n}",
    );
}

#[test]
fn formats_record_updates_and_defaults() {
    assert_body_formats("Point( ..p,x:1 )", "Point(..p, x: 1)");
    assert_body_formats("geo.Point(..p)", "geo.Point(..p)");
    assert_body_formats("Point(..p,\nx: 1)", "Point(\n    ..p,\n    x: 1,\n)");
    assert_body_formats(
        "Point(\n..p, // keep\nx: 1)",
        "Point(\n    ..p, // keep\n    x: 1,\n)",
    );
    assert_formats(
        "record R{a:Int=-1,b:Float= - 2.50,c:String=\"q\\t\",d:Bool=true,e:Unit=( ),f:Int}",
        "record R {\n    a: Int = -1,\n    b: Float = -2.50,\n    c: String = \"q\\t\",\n    d: Bool = true,\n    e: Unit = (),\n    f: Int,\n}\n",
    );
}

#[test]
fn formats_if_let_and_let_else() {
    assert_body_formats(
        "if let Some(x)=o{x}else{0}",
        "if let Some(x) = o { x } else { 0 }",
    );
    assert_body_formats(
        "if let Some(x) = o {\nx\n} else if let Ok(y) = r { y } else if c { 1 }",
        "if let Some(x) = o {\n    x\n} else if let Ok(y) = r {\n    y\n} else if c {\n    1\n}",
    );
    assert_body_formats(
        "let Some(x)=o else{return}",
        "let Some(x) = o else {\n    return\n}",
    );
    assert_body_formats(
        "let Point(x:x,y:py,..)=p\nelse { return }",
        "let Point(x, y: py, ..) = p else {\n    return\n}",
    );
    assert_body_formats(
        "let x = f() else { return }",
        "let x = f() else {\n    return\n}",
    );
}

#[test]
fn formats_match_enhancements() {
    assert_body_formats(
        "match x { 0|1=>a, n if n>1=>b, Point(x:0,..)|Point(y:0,..)=>c, Some( 1|2 )=>d, P(..)=>e, _=>f }",
        "match x {\n    0 | 1 => a,\n    n if n > 1 => b,\n    Point(x: 0, ..) | Point(y: 0, ..) => c,\n    Some(1 | 2) => d,\n    P(..) => e,\n    _ => f,\n}",
    );
    assert_body_formats(
        "match p { geo.Point(x:x,y:Some(v)) if v>0 && x<1 => 1 }",
        "match p {\n    geo.Point(x, y: Some(v)) if v > 0 && x < 1 => 1,\n}",
    );
}

#[test]
fn formats_test_items() {
    assert_formats(
        "import git\ntest  \"t1\"{mock git.branch=||Ok(\"main\")\nmock now=|tz:String|0\nassert(true)}\n\
         test \"t2\" {}\ntest \"t3\" { assert(true) }\n",
        "import git\n\ntest \"t1\" {\n    mock git.branch = || Ok(\"main\")\n    mock now = |tz: String| 0\n    assert(true)\n}\n\n\
         test \"t2\" {}\n\ntest \"t3\" {\n    assert(true)\n}\n",
    );
    assert_formats(
        "test \"c\" {\n// setup\nmock f = || 1 // fake\n\n// body\nf()\n}\n",
        "test \"c\" {\n    // setup\n    mock f = || 1 // fake\n\n    // body\n    f()\n}\n",
    );
    assert_formats(
        "test \"only mocks\" { mock f = || {\n1\n} }\n",
        "test \"only mocks\" {\n    mock f = || {\n        1\n    }\n}\n",
    );
}

#[test]
fn reformatting_preserves_v02_asts() {
    let sources = [
        "fn t() { xs |> map(|x: Int| x * 2) |> filter(|x| x > 2) }",
        "fn t() { let Some(v) = o |> f else { return }\n v }",
        "fn t() { match p { Point(x, ..) | Line(from: x, ..) if x > 0 => 1, _ => 0 } }",
        "fn t() { if let Some(x) = o { x } else if let Ok(y) = r { y } else { 0 } }",
        "fn t() { Point(..p, x: |a| a) }",
        "fn t() { for i in 0..=n { log(i) } }",
        "record R { a: Int = 1, b: String = r\"x\" }",
        "test \"t\" { mock m.f = |a, b| a + b\n f(1, 2) }",
    ];
    for src in sources {
        let out = format_ok(src);
        assert_eq!(
            module_sexpr(&parse_ok(src)),
            module_sexpr(&parse_ok(&out)),
            "{src}\n---\n{out}"
        );
    }
}

#[test]
fn stmt_sexpr_covers_let_else() {
    let module = parse_ok("fn t() {\n    let Some(x) = o else { return }\n}");
    assert_eq!(
        stmt_sexpr(&fn_body(&module).stmts[0]),
        "let (Some $x) = o else {return}"
    );
    let text = "fn t() { |x| x }";
    let module = parse_ok(text);
    let tail = fn_body(&module).tail.as_deref().unwrap();
    assert_eq!(slice(text, tail.span), "|x| x");
}

// ----- v0.5 rich field defaults and `expect` contracts ------------------------

#[test]
fn formats_rich_record_field_defaults() {
    assert_formats(
        "pub record Config {\n\
         theme: Option<String>=None\n\
         env: List<String> =[ ]\n\
         aliases: Map<String,String>=[\"g\":\"git\"]\n\
         empty: Map<String, String> = [ : ]\n\
         kind: Kind=Kind::Branch\n\
         plugins: Plugins=Plugins( )\n\
         more: Plugins = defs.Plugins(allow_env:[\"FOO\"])\n\
         port: Int=-8080\n\
         }\n",
        "pub record Config {\n    \
         theme: Option<String> = None,\n    \
         env: List<String> = [],\n    \
         aliases: Map<String, String> = [\"g\": \"git\"],\n    \
         empty: Map<String, String> = [:],\n    \
         kind: Kind = Kind::Branch,\n    \
         plugins: Plugins = Plugins(),\n    \
         more: Plugins = defs.Plugins(allow_env: [\"FOO\"]),\n    \
         port: Int = -8080,\n\
         }\n",
    );
}

#[test]
fn formats_multiline_record_field_default() {
    assert_formats(
        "record Config {\n\
         plugins: Plugins = Plugins(\n\
         allow_env: [\"FOO\"],\n\
         network: false,\n\
         )\n\
         }\n",
        "record Config {\n    \
         plugins: Plugins = Plugins(\n        \
         allow_env: [\"FOO\"],\n        \
         network: false,\n    \
         ),\n\
         }\n",
    );
}

#[test]
fn parses_expect_contract_items() {
    let src = "/// Completion entry point.\n\
               expect pub fn complete(ctx: Context, limit: Int) -> List<Candidate>\n\
               expect pub fn init()\n\
               expect pub const COMMANDS?: List<String>\n\
               expect pub const NAME: String\n";
    let module = parse_ok(src);
    assert_eq!(
        module_sexpr(&module),
        module_sexpr(&parse_ok(&format_ok(src))),
    );
    let Item::ExpectFn(f) = &module.items[0] else {
        panic!("expected an expect fn, got {:?}", module.items[0])
    };
    assert_eq!(f.name, "complete");
    assert_eq!(f.params.len(), 2);
    assert!(f.ret_ty.is_some());
    assert_eq!(
        f.span,
        span_of(
            src,
            "expect pub fn complete(ctx: Context, limit: Int) -> List<Candidate>"
        )
    );
    let Item::ExpectFn(init) = &module.items[1] else {
        panic!()
    };
    assert!(init.params.is_empty() && init.ret_ty.is_none());
    let Item::ExpectConst(c) = &module.items[2] else {
        panic!()
    };
    assert_eq!((c.name.as_str(), c.optional), ("COMMANDS", true));
    assert_eq!(
        c.span,
        span_of(src, "expect pub const COMMANDS?: List<String>")
    );
    let Item::ExpectConst(c) = &module.items[3] else {
        panic!()
    };
    assert_eq!((c.name.as_str(), c.optional), ("NAME", false));
}

#[test]
fn formats_expect_contract_items() {
    assert_formats(
        "/// Docs stay.\nexpect  pub fn complete( ctx : Context )->List<Candidate>\n\
         expect pub fn init()\n\
         expect pub const COMMANDS ? : List< String >\n\
         expect pub const NAME:String\n",
        "/// Docs stay.\nexpect pub fn complete(ctx: Context) -> List<Candidate>\n\n\
         expect pub fn init()\n\n\
         expect pub const COMMANDS?: List<String>\n\n\
         expect pub const NAME: String\n",
    );
}

#[test]
fn expect_stays_an_ordinary_identifier() {
    let src = "fn expect(x: Int) -> Int { x }\n\
               fn f(opt: Option<Int>) -> Int {\n\
               let expect = 1\n\
               opt.expect(\"msg\") + expect\n\
               }\n\
               fn g() -> Int { expect(2) }\n";
    let module = parse_ok(src);
    assert_eq!(module.items.len(), 3);
    assert!(module.items.iter().all(|i| matches!(i, Item::Fn(_))));
}

#[test]
fn expect_contract_errors() {
    for src in [
        "expect fn complete()",
        "expect pub record R {}",
        "expect pub fn complete() { 1 }",
        "expect pub const X = 1",
        "expect pub const X",
    ] {
        assert!(!parse_errs(src).is_empty(), "{src}");
    }
    // A broken contract recovers at the next item.
    let (module, diags) = parse_with(
        "expect pub record R {}\nexpect pub const X: Int\n",
        &CompileLimits::default(),
    );
    assert_ne!(diags.len(), 0);
    assert!(matches!(module.items.last(), Some(Item::ExpectConst(_))));
}
