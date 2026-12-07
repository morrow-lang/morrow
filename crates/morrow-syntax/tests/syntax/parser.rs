use morrow_core::{CompileLimits, Span};
use morrow_syntax::{
    ConstLit, ExprKind, Item, LValueStep, PatternKind, StmtKind, StringPart, TypeExprKind,
};

use crate::common::{
    SRC, block_sexpr, codes, expr_sexpr, expr_sexpr_with, fn_body, parse_errs, parse_ok,
    parse_with, pattern_sexpr, slice, span_of, stmt_sexpr, type_sexpr,
};

fn body_sexpr(body: &str) -> String {
    let src = format!("fn t() {{\n{body}\n}}");
    block_sexpr(fn_body(&parse_ok(&src)))
}

// ----- items -----------------------------------------------------------------

#[test]
fn parses_all_item_kinds() {
    let src = "import git\n\
               pub const MAX: Int = 10\n\
               const NAME = \"x\"\n\
               pub record Point { x: Int, y: Int }\n\
               enum Kind { Branch, Tag(String), Pair(Int, Float,), }\n\
               pub fn add(a: Int, b: Int,) -> Int { a + b }\n\
               fn unit() {}\n\
               pub extern fn now() -> Int\n\
               extern fn log(msg: String)\n";
    let module = parse_ok(src);
    assert_eq!(module.items.len(), 9);
    assert_eq!(
        module.span,
        Span::new(SRC, 0, u32::try_from(src.len()).unwrap())
    );
    let Item::Import(import) = &module.items[0] else {
        panic!()
    };
    assert_eq!(import.module_name(), "git");
    assert_eq!(import.binding_name(), "git");
    assert_eq!(import.span, span_of(src, "import git"));
    let Item::Const(c) = &module.items[1] else {
        panic!()
    };
    assert!(c.is_pub);
    assert_eq!(c.name, "MAX");
    assert_eq!(c.value, ConstLit::Int(10));
    assert_eq!(type_sexpr(c.ty.as_ref().unwrap()), "Int");
    assert_eq!(c.span, span_of(src, "pub const MAX: Int = 10"));
    let Item::Record(r) = &module.items[3] else {
        panic!()
    };
    assert!(r.is_pub);
    assert_eq!(r.fields.len(), 2);
    assert_eq!(r.fields[1].name, "y");
    assert_eq!(r.fields[1].span, span_of(src, "y: Int"));
    let Item::Enum(e) = &module.items[4] else {
        panic!()
    };
    assert!(!e.is_pub);
    let variants: Vec<(String, usize)> = e
        .variants
        .iter()
        .map(|v| (v.name.clone(), v.payload.len()))
        .collect();
    assert_eq!(
        variants,
        vec![
            ("Branch".to_string(), 0),
            ("Tag".to_string(), 1),
            ("Pair".to_string(), 2)
        ]
    );
    let Item::Fn(f) = &module.items[5] else {
        panic!()
    };
    assert!(f.is_pub);
    assert_eq!(f.params.len(), 2);
    assert_eq!(f.params[0].span, span_of(src, "a: Int"));
    assert_eq!(type_sexpr(f.ret_ty.as_ref().unwrap()), "Int");
    assert_eq!(block_sexpr(&f.body), "{=> (+ a b)}");
    let Item::Fn(unit) = &module.items[6] else {
        panic!()
    };
    assert!(unit.ret_ty.is_none());
    assert_eq!(block_sexpr(&unit.body), "{}");
    let Item::ExternFn(now) = &module.items[7] else {
        panic!()
    };
    assert!(now.is_pub);
    assert_eq!(now.span, span_of(src, "pub extern fn now() -> Int"));
    let Item::ExternFn(log) = &module.items[8] else {
        panic!()
    };
    assert!(log.ret_ty.is_none());
    assert_eq!(log.params[0].name, "msg");
}

#[test]
fn const_literals() {
    let src = "const A = ()\nconst B = true\nconst C = -5\nconst D = -2.5\nconst E = \"s\"\n\
               const F = -9223372036854775808\nconst G = 1.5e3\nconst H = false";
    let module = parse_ok(src);
    let values: Vec<ConstLit> = module
        .items
        .iter()
        .map(|i| match i {
            Item::Const(c) => c.value.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        values,
        vec![
            ConstLit::Unit,
            ConstLit::Bool(true),
            ConstLit::Int(-5),
            ConstLit::Float(-2.5),
            ConstLit::String("s".to_string()),
            ConstLit::Int(i64::MIN),
            ConstLit::Float(1500.0),
            ConstLit::Bool(false),
        ]
    );
}

#[test]
fn const_rejects_non_literals() {
    let src = "const A = 1 + 2\nconst B = f\"x\"\nconst C = 9223372036854775808";
    let diags = parse_errs(src);
    assert_eq!(codes(&diags), vec!["E0030", "E0034", "E0013"]);
    let diags = parse_errs("const A = foo");
    assert_eq!(codes(&diags), vec!["E0034"]);
    assert_eq!(diags[0].span, span_of("const A = foo", "foo"));
}

#[test]
fn all_type_forms() {
    let src = "fn f(a: Unit, b: Bool, c: Int, d: Float, e: String, f: List<Int>, \
               g: Map<String, List<Float>>, h: Option<Point>, i: Result<Int, String>, \
               j: geo.Point, k: Option<List<Map<Int, geo.Shape>>>) {}";
    let module = parse_ok(src);
    let Item::Fn(f) = &module.items[0] else {
        panic!()
    };
    let types: Vec<String> = f.params.iter().map(|p| type_sexpr(&p.ty)).collect();
    assert_eq!(
        types,
        vec![
            "Unit",
            "Bool",
            "Int",
            "Float",
            "String",
            "List<Int>",
            "Map<String, List<Float>>",
            "Option<Point>",
            "Result<Int, String>",
            "geo.Point",
            "Option<List<Map<Int, geo.Shape>>>",
        ]
    );
    assert!(matches!(
        &f.params[9].ty.kind,
        TypeExprKind::Named { module: Some(m), name } if m == "geo" && name == "Point"
    ));
    assert_eq!(
        f.params[6].ty.span,
        span_of(src, "Map<String, List<Float>>")
    );
}

#[test]
fn generic_close_splits_greater_equal() {
    assert_eq!(
        body_sexpr("let xs: List<Int>= []"),
        "{let xs: List<Int> = []}"
    );
    assert_eq!(
        body_sexpr("let m: Map<Int, List<Int>>= [:]"),
        "{let m: Map<Int, List<Int>> = [:]}"
    );
}

// ----- statements ------------------------------------------------------------

#[test]
fn all_statement_forms() {
    let body = "let x = 1\n\
                let mut y: Int = 2\n\
                let _ = f()\n\
                y = 3; y += 1; y -= 1; y *= 2; y /= 2; y %= 3\n\
                p.pos.x = 5\n\
                grid[i][j].cell = 0\n\
                for v in xs { total += v }\n\
                for k, v in m { use(k, v) }\n\
                for i in 0..10 { continue }\n\
                while y > 0 { break }\n\
                return\n";
    let src = format!("fn t() {{\n{body}}}");
    let module = parse_ok(&src);
    let stmts: Vec<String> = fn_body(&module).stmts.iter().map(stmt_sexpr).collect();
    assert_eq!(
        stmts,
        vec![
            "let x = 1",
            "let mut y: Int = 2",
            "let _ = (call f)",
            "y Assign 3",
            "y AddAssign 1",
            "y SubAssign 1",
            "y MulAssign 2",
            "y DivAssign 2",
            "y RemAssign 3",
            "p.pos.x Assign 5",
            "grid[i][j].cell Assign 0",
            "for v in xs {total AddAssign v}",
            "for k, v in m {=> (call use k v)}",
            "for i in (.. 0 10) {continue}",
            "while (> y 0) {break}",
            "return",
        ]
    );
    let Some(StmtKind::Assign { target, .. }) = fn_body(&module).stmts.get(10).map(|s| &s.kind)
    else {
        panic!()
    };
    assert_eq!(target.root, "grid");
    assert_eq!(target.root_span, span_of(&src, "grid"));
    let LValueStep::Index { span, .. } = &target.steps[0] else {
        panic!()
    };
    assert_eq!(slice(&src, *span), "[i]");
    let LValueStep::Field { span, .. } = &target.steps[2] else {
        panic!()
    };
    assert_eq!(slice(&src, *span), "cell");
}

#[test]
fn block_tail_versus_statement() {
    assert_eq!(body_sexpr("f()"), "{=> (call f)}");
    assert_eq!(body_sexpr("f();"), "{(call f)}");
    assert_eq!(body_sexpr("a(); b()"), "{(call a); => (call b)}");
    assert_eq!(body_sexpr("return 1"), "{return 1}");
    assert_eq!(body_sexpr("let x = { 1 }\nx"), "{let x = {=> 1}; => x}");
    let module = parse_ok("fn t() { return }");
    assert_eq!(block_sexpr(fn_body(&module)), "{return}");
    let module = parse_ok("fn t() -> Int { let a = 1; a }");
    assert_eq!(block_sexpr(fn_body(&module)), "{let a = 1; => a}");
}

#[test]
fn statement_spans_exclude_semicolons() {
    let src = "fn t() {\n    let x = 1;  y = x\n}";
    let module = parse_ok(src);
    let body = fn_body(&module);
    assert_eq!(slice(src, body.stmts[0].span), "let x = 1");
    assert_eq!(slice(src, body.stmts[1].span), "y = x");
    assert_eq!(slice(src, body.span), "{\n    let x = 1;  y = x\n}");
}

// ----- newline rules ---------------------------------------------------------

#[test]
fn newline_suppression_rules() {
    // Inside parentheses and brackets.
    assert_eq!(expr_sexpr("f(\n1,\n2\n)"), "(call f 1 2)");
    assert_eq!(expr_sexpr("[\n1,\n2,\n]"), "[1 2]");
    assert_eq!(expr_sexpr("(1\n+ 2)"), "(+ 1 2)");
    // After binary operators, `,`, `=`, `->`, `=>`, assign-ops, and `:`.
    assert_eq!(expr_sexpr("1 +\n2 *\n3"), "(+ 1 (* 2 3))");
    assert_eq!(expr_sexpr("a &&\nb ||\nc"), "(|| (&& a b) c)");
    assert_eq!(body_sexpr("let x =\n5"), "{let x = 5}");
    assert_eq!(body_sexpr("x +=\n5"), "{x AddAssign 5}");
    assert_eq!(body_sexpr("let x:\nInt = 5"), "{let x: Int = 5}");
    assert_eq!(expr_sexpr("match x {\n1 =>\n2\n}"), "(match x [1 => 2])");
    let module = parse_ok("fn f() ->\nInt { 1 }");
    assert_eq!(block_sexpr(fn_body(&module)), "{=> 1}");
    // Before `.` and `else`.
    assert_eq!(
        expr_sexpr("xs\n.filter(a)\n.len()"),
        "(method (method xs filter a) len)"
    );
    assert_eq!(
        expr_sexpr("if a {\n1\n}\nelse {\n2\n}"),
        "(if a {=> 1} {=> 2})"
    );
    // Otherwise a newline ends the statement.
    assert_eq!(body_sexpr("a\n(b)"), "{a; => b}");
    assert_eq!(body_sexpr("a\n[1]"), "{a; => [1]}");
    let diags = parse_errs("fn t() {\nlet x = 1\n+ 2\n}");
    assert_eq!(codes(&diags), vec!["E0030"]);
    assert_eq!(diags[0].span, span_of("fn t() {\nlet x = 1\n+ 2\n}", "+"));
}

#[test]
fn newlines_inside_blocks_within_parentheses_are_significant() {
    assert_eq!(
        expr_sexpr("f(if c {\nlet a = 1\na\n} else {\n2\n})"),
        "(call f (if c {let a = 1; => a} {=> 2}))"
    );
}

// ----- expressions -----------------------------------------------------------

#[test]
fn operator_precedence() {
    let cases = [
        ("1 + 2 * 3", "(+ 1 (* 2 3))"),
        ("1 * 2 + 3", "(+ (* 1 2) 3)"),
        ("a - b - c", "(- (- a b) c)"),
        ("a / b % c", "(% (/ a b) c)"),
        ("a || b && c", "(|| a (&& b c))"),
        ("a && b || c && d", "(|| (&& a b) (&& c d))"),
        ("a < b == c < d", "(== (< a b) (< c d))"),
        ("a + 1 < b * 2", "(< (+ a 1) (* b 2))"),
        ("a..b + 1", "(.. a (+ b 1))"),
        ("a..b < c", "(< (.. a b) c)"),
        ("-a * b", "(* (- a) b)"),
        ("-a.b()", "(- (method a b))"),
        ("!x?", "(! (? x))"),
        ("!!x", "(! (! x))"),
        ("- -x", "(- (- x))"),
        ("(1 + 2) * 3", "(* (+ 1 2) 3)"),
        ("a != b", "(!= a b)"),
        ("a <= b", "(<= a b)"),
        ("a >= b", "(>= a b)"),
        ("a > b", "(> a b)"),
    ];
    for (src, expected) in cases {
        assert_eq!(expr_sexpr(src), expected, "{src}");
    }
}

#[test]
fn non_associative_chains_are_rejected() {
    for src in ["a == b == c", "a < b < c", "a..b..c", "a != b == c"] {
        let text = format!("fn t() {{ {src} }}");
        let diags = parse_errs(&text);
        assert_eq!(codes(&diags), vec!["E0032"], "{src}");
    }
}

#[test]
fn literals() {
    let cases = [
        ("()", "()"),
        ("true", "true"),
        ("false", "false"),
        ("42", "42"),
        ("1_000", "1000"),
        ("2.5", "2.5"),
        ("\"s\\n\"", "\"s\\n\""),
        ("[]", "[]"),
        ("[:]", "[:]"),
        ("[1, 2, 3]", "[1 2 3]"),
        ("[1, 2,]", "[1 2]"),
        ("[\"a\": 1, \"b\": 2,]", "[\"a\": 1 \"b\": 2]"),
        ("[[1], [2, 3]]", "[[1] [2 3]]"),
    ];
    for (src, expected) in cases {
        assert_eq!(expr_sexpr(src), expected, "{src}");
    }
}

#[test]
fn int_min_via_unary_negation() {
    let src = "fn t() { -9223372036854775808 }";
    let module = parse_ok(src);
    let tail = fn_body(&module).tail.as_deref().unwrap();
    assert_eq!(tail.kind, ExprKind::Int(i64::MIN));
    assert_eq!(slice(src, tail.span), "-9223372036854775808");
    assert_eq!(expr_sexpr("- 9223372036854775808"), "-9223372036854775808");
    assert_eq!(
        expr_sexpr("--9223372036854775808"),
        "(- -9223372036854775808)"
    );
    assert_eq!(
        expr_sexpr("-9223372036854775808 * 2"),
        "(* -9223372036854775808 2)"
    );
    assert_eq!(
        expr_sexpr("-9223372036854775807"),
        "(- 9223372036854775807)"
    );
}

#[test]
fn int_min_magnitude_without_negation_is_e0013() {
    for src in [
        "9223372036854775808",
        "-9223372036854775808.abs()",
        "-(9223372036854775808)",
        "1 + 9223372036854775808",
    ] {
        let text = format!("fn t() {{ {src} }}");
        let diags = parse_errs(&text);
        assert_eq!(codes(&diags), vec!["E0013"], "{src}");
        assert_eq!(
            diags[0].span,
            span_of(&text, "9223372036854775808"),
            "{src}"
        );
    }
}

#[test]
fn records_calls_and_paths() {
    let cases = [
        ("Point(x: 1, y: 2)", "(record Point x: 1 y: 2)"),
        ("Point(\ny: 2,\nx: 1,\n)", "(record Point y: 2 x: 1)"),
        ("geo.Point(x: 1)", "(record geo.Point x: 1)"),
        ("Empty()", "(call Empty)"),
        ("f(x)", "(call f x)"),
        ("f(x, y,)", "(call f x y)"),
        ("f(x)(y)", "(call (call f x) y)"),
        ("Kind::Branch", "Kind::Branch"),
        ("Step::Cargo(flags)", "(call Step::Cargo flags)"),
        ("git.Kind::Branch", "git.Kind::Branch"),
        ("git.Step::Cargo(x)", "(call git.Step::Cargo x)"),
        ("Some(x)", "(call Some x)"),
        ("Ok(1)", "(call Ok 1)"),
        ("Err(e)", "(call Err e)"),
        ("None", "None"),
        ("xs.push(v)", "(method xs push v)"),
        ("s.len()", "(method s len)"),
        ("p.x", "(. p x)"),
        ("xs[0].name", "(. (index xs 0) name)"),
        ("m[\"k\"][1]", "(index (index m \"k\") 1)"),
        ("f()?.x?", "(? (. (? (call f)) x))"),
        ("1.to_string()", "(method 1 to_string)"),
        ("Point(x: 1).x", "(. (record Point x: 1) x)"),
    ];
    for (src, expected) in cases {
        assert_eq!(expr_sexpr(src), expected, "{src}");
    }
}

#[test]
fn imported_module_calls_parse_as_calls() {
    assert_eq!(
        expr_sexpr_with("git.branches(1)", "import git"),
        "(call (. git branches) 1)"
    );
    assert_eq!(expr_sexpr("git.branches(1)"), "(method git branches 1)");
    assert_eq!(expr_sexpr_with("git.MAX", "import git"), "(. git MAX)");
    assert_eq!(
        expr_sexpr_with("git.Point(x: 1)", "import git"),
        "(record git.Point x: 1)"
    );
}

#[test]
fn record_literal_requires_named_callee() {
    let diags = parse_errs("fn t() { f()(x: 1) }");
    assert_eq!(codes(&diags), vec!["E0030"]);
    let diags = parse_errs("fn t() { Point(x: 1, 2) }");
    assert_eq!(codes(&diags), vec!["E0030"]);
}

#[test]
fn if_and_match_expressions() {
    assert_eq!(expr_sexpr("if a { 1 }"), "(if a {=> 1})");
    assert_eq!(
        expr_sexpr("if a { 1 } else if b { 2 } else { 3 }"),
        "(if a {=> 1} (if b {=> 2} {=> 3}))"
    );
    assert_eq!(
        expr_sexpr("if x == Point(x: 1) { 1 } else { 2 }"),
        "(if (== x (record Point x: 1)) {=> 1} {=> 2})"
    );
    let src = "match v {\n\
               _ => 0,\n\
               n => n\n\
               true => 1\n\
               -5 => 2, 7 => 3\n\
               -9223372036854775808 => 4\n\
               \"s\" => 5\n\
               None => 6\n\
               Some(Some(x)) => x\n\
               Ok(_) => 7\n\
               Err(e) => { e }\n\
               Kind::Branch => 8\n\
               Step::Pair(a, Kind::Tag(t)) => 9\n\
               git.Kind::Remote(r, _) => 10,\n\
               Unit() => 11\n\
               }";
    let module = parse_ok(&format!("fn t() {{ {src} }}"));
    let tail = fn_body(&module).tail.as_deref().unwrap();
    let ExprKind::Match { arms, .. } = &tail.kind else {
        panic!()
    };
    let patterns: Vec<String> = arms.iter().map(|a| pattern_sexpr(&a.pattern)).collect();
    assert_eq!(
        patterns,
        vec![
            "_",
            "$n",
            "true",
            "-5",
            "7",
            "-9223372036854775808",
            "\"s\"",
            "None",
            "(Some (Some $x))",
            "(Ok _)",
            "(Err $e)",
            "Kind::Branch",
            "(Step::Pair $a (Kind::Tag $t))",
            "(git.Kind::Remote $r _)",
            "(record Unit )",
        ]
    );
    // Since v0.2, `Name(...)` without `::` is a record pattern unless `Name` is a
    // prelude constructor.
    assert!(matches!(
        &arms[14].pattern.kind,
        PatternKind::Record { name, fields, has_rest: false, .. } if name == "Unit" && fields.is_empty()
    ));
    assert_eq!(expr_sexpr("match x {}"), "(match x )");
}

#[test]
fn match_arm_separator_is_required() {
    let diags = parse_errs("fn t() { match x { 1 => 2 3 => 4 } }");
    assert_eq!(codes(&diags), vec!["E0030"]);
    let diags = parse_errs("fn t() { match x { Some => 1 } }");
    assert_eq!(codes(&diags), vec!["E0030"]);
}

#[test]
fn fstring_holes_have_file_absolute_spans() {
    let src = r#"fn t() { f"hi { name }, n={x + 1} {{lit}}" }"#;
    let module = parse_ok(src);
    let tail = fn_body(&module).tail.as_deref().unwrap();
    assert_eq!(
        slice(src, tail.span),
        r#"f"hi { name }, n={x + 1} {{lit}}""#
    );
    let ExprKind::FString(parts) = &tail.kind else {
        panic!()
    };
    assert_eq!(parts.len(), 5);
    let StringPart::Expr(name) = &parts[1] else {
        panic!()
    };
    assert_eq!(name.span, span_of(src, "name"));
    let StringPart::Expr(sum) = &parts[3] else {
        panic!()
    };
    assert_eq!(slice(src, sum.span), "x + 1");
    let ExprKind::Binary { right, .. } = &sum.kind else {
        panic!()
    };
    assert_eq!(slice(src, right.span), "1");
    assert_eq!(right.span.start, span_of(src, "1}").start);
    assert_eq!(
        expr_sexpr("f\"{a.b(c)}-{xs[0]}{p?}\""),
        "(f (method a b c) \"-\" (index xs 0) (? p))"
    );
}

#[test]
fn fstring_hole_errors_point_into_the_string() {
    let src = "fn t() { f\"a {x +} b\" }";
    let diags = parse_errs(src);
    assert_eq!(codes(&diags), vec!["E0030"]);
    assert_eq!(diags[0].span.start, span_of(src, "x +").end);
    let src = "fn t() { f\"{x y}\" }";
    let diags = parse_errs(src);
    assert_eq!(codes(&diags), vec!["E0016"]);
    assert_eq!(diags[0].span, span_of(src, "y"));
    let src = "fn t() { f\"{x // c}\" }";
    assert_eq!(codes(&parse_errs(src)), vec!["E0016"]);
    let src = "fn t() { f\"{x @}\" }";
    let diags = parse_errs(src);
    assert_eq!(codes(&diags), vec!["E0011"]);
    assert_eq!(diags[0].span, span_of(src, "@"));
}

// ----- diagnostics and recovery ----------------------------------------------

#[test]
fn syntax_errors_have_exact_spans() {
    let src = "fn f( {";
    let diags = parse_errs(src);
    assert_eq!(diags[0].code, "E0030");
    assert_eq!(diags[0].span, span_of(src, "{"));
    assert_eq!(diags[0].message, "expected parameter name, found `{`");

    let src = "fn t() {\n    let x = \n}";
    let diags = parse_errs(src);
    assert_eq!(codes(&diags), vec!["E0030"]);
    assert_eq!(diags[0].span, span_of(src, "}"));
    assert_eq!(diags[0].message, "expected an expression, found `}`");

    let src = "fn t() {\n    f() = 1\n}";
    let diags = parse_errs(src);
    assert_eq!(codes(&diags), vec!["E0031"]);
    assert_eq!(diags[0].span, span_of(src, "f()"));

    let src = "let x = 1";
    let diags = parse_errs(src);
    assert_eq!(codes(&diags), vec!["E0030"]);
    assert_eq!(diags[0].span, span_of(src, "let"));

    let src = "fn t() {\n    a b\n}";
    let diags = parse_errs(src);
    assert_eq!(codes(&diags), vec!["E0030"]);
    assert_eq!(diags[0].span, span_of(src, "b"));
    assert_eq!(
        diags[0].message,
        "expected newline or `;` after statement, found identifier `b`"
    );

    let src = "pub import x";
    assert_eq!(parse_errs(src)[0].span, span_of(src, "import"));

    let src = "fn t() {\n    let self = 1\n}";
    let diags = parse_errs(src);
    assert_eq!(codes(&diags), vec!["E0010"]);
    assert_eq!(diags[0].span, span_of(src, "self"));
}

#[test]
fn recovers_at_statement_and_item_boundaries() {
    let src = "fn f() {\n    let = 1\n    let y = 2\n    foo(1 2)\n    y\n}\n\
               record R { x: }\n\
               fn g() -> Int { 3 }\n";
    let (module, diags) = parse_with(src, &CompileLimits::default());
    assert_eq!(codes(&diags), vec!["E0030", "E0030", "E0030"]);
    assert_eq!(slice(src, diags[0].span), "=");
    assert_eq!(diags[0].span.start, span_of(src, "= 1").start);
    assert_eq!(diags[1].span.start, span_of(src, "2)").start);
    let names: Vec<&str> = module
        .items
        .iter()
        .map(|i| match i {
            Item::Fn(f) => f.name.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(names, vec!["f", "g"]);
    let Item::Fn(f) = &module.items[0] else {
        panic!()
    };
    assert_eq!(block_sexpr(&f.body), "{let y = 2; => y}");
}

#[test]
fn unclosed_block_stops_at_next_item() {
    let src = "fn f() {\n    let x = 1\n\nfn g() {}\n";
    let (module, diags) = parse_with(src, &CompileLimits::default());
    assert_eq!(codes(&diags), vec!["E0030"]);
    assert_eq!(diags[0].span.start, span_of(src, "fn g").start);
    assert_eq!(slice(src, diags[0].span), "fn");
    assert_eq!(module.items.len(), 2);
}

#[test]
fn unterminated_input_reports_eof() {
    for src in [
        "fn f(",
        "fn f() {",
        "record R {",
        "fn t() { [1, 2",
        "fn t() { match x {",
    ] {
        let diags = parse_errs(src);
        assert_eq!(diags[0].code, "E0030", "{src}");
        let len = u32::try_from(src.len()).unwrap();
        assert_eq!(diags[0].span, Span::new(SRC, len, len), "{src}");
    }
}

// ----- limits ----------------------------------------------------------------

#[test]
fn source_size_limit_is_e0021() {
    let limits = CompileLimits {
        max_source_bytes: 8,
        ..CompileLimits::default()
    };
    let (module, diags) = parse_with("fn main() {}", &limits);
    assert_eq!(module.items, []);
    assert_eq!(codes(&diags), vec!["E0021"]);
    let (_, diags) = parse_with(
        "fn a() {}",
        &CompileLimits {
            max_source_bytes: 9,
            ..CompileLimits::default()
        },
    );
    assert_eq!(diags, []);
}

#[test]
fn diagnostic_count_is_capped() {
    let src = "@ @ @ @ @ @ @ @ @ @\nlet\nlet\nlet\nlet";
    let limits = CompileLimits {
        max_diagnostics: 5,
        ..CompileLimits::default()
    };
    let (_, diags) = parse_with(src, &limits);
    assert_eq!(diags.len(), 5);
    let limits = CompileLimits {
        max_diagnostics: 0,
        ..CompileLimits::default()
    };
    let (_, diags) = parse_with(src, &limits);
    assert_eq!(diags, []);
    let many: String = (0..200).map(|_| "let\n").collect();
    let (_, diags) = parse_with(&format!("fn t() {{\n{many}}}"), &CompileLimits::default());
    assert_eq!(diags.len(), CompileLimits::default().max_diagnostics);
}

fn depth_error(src: &str, limits: &CompileLimits) {
    let (_, diags) = parse_with(src, limits);
    assert_eq!(codes(&diags), vec!["E0020"], "{diags:?}");
}

#[test]
fn deep_nesting_is_rejected_without_overflow() {
    let limits = CompileLimits::default();
    let n = 20_000;
    let wrap = |open: &str, mid: &str, close: &str| -> String {
        format!("fn t() {{ {}{mid}{} }}", open.repeat(n), close.repeat(n))
    };
    depth_error(&wrap("(", "1", ")"), &limits);
    depth_error(&wrap("[", "1", "]"), &limits);
    depth_error(&wrap("{", "1", "}"), &limits);
    depth_error(&wrap("-", "1", ""), &limits);
    depth_error(&wrap("!", "x", ""), &limits);
    depth_error(&wrap("f(", "1", ")"), &limits);
    depth_error(&wrap("if a { ", "1", " }"), &limits);
    depth_error(&wrap("match a { _ => ", "1", " }"), &limits);
    depth_error(&format!("fn t() {{ 1{} }}", " + 1".repeat(n)), &limits);
    depth_error(&format!("fn t() {{ a{} }}", ".b".repeat(n)), &limits);
    depth_error(&format!("fn t() {{ a{} }}", "?".repeat(n)), &limits);
    depth_error(
        &format!("fn t() {{ if a {{}}{} }}", " else if a {}".repeat(n)),
        &limits,
    );
    depth_error(
        &format!("fn t(x: {}Int{}) {{}}", "List<".repeat(n), ">".repeat(n)),
        &limits,
    );
    depth_error(
        &format!(
            "fn t() {{ match x {{ {}y{} => 1 }} }}",
            "Some(".repeat(n),
            ")".repeat(n)
        ),
        &limits,
    );
}

#[test]
fn depth_limit_is_configurable() {
    let limits = CompileLimits {
        max_syntax_depth: 6,
        ..CompileLimits::default()
    };
    let (_, diags) = parse_with("fn t() { ((1)) }", &limits);
    assert!(diags.is_empty(), "{diags:?}");
    depth_error("fn t() { (((((((1))))))) }", &limits);
    // Flat sequences do not accumulate depth.
    let src = format!("fn t() {{ [{}] }}", "(1), ".repeat(1000));
    let (_, diags) = parse_with(&src, &limits);
    assert!(diags.is_empty(), "{diags:?}");
    let stmts: String = (0..1000).map(|_| "let x = -(-1)\n").collect();
    let (_, diags) = parse_with(&format!("fn t() {{\n{stmts}}}"), &limits);
    assert!(diags.is_empty(), "{diags:?}");
}

fn string_list(module: &morrow_syntax::Module, idx: usize) -> Vec<String> {
    match &module.items[idx] {
        Item::Const(c) => match &c.value {
            ConstLit::StringList(items) => items.iter().map(|i| i.value.clone()).collect(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

#[test]
fn const_string_lists() {
    let src = "pub const COMMANDS: List<String> = [\"git\", \"gh\"]\n\
               const EMPTY: List<String> = []\n\
               const TRAILING: List<String> = [\n    \"a\",\n    r\"\\d\",\n]";
    let module = parse_ok(src);
    assert_eq!(string_list(&module, 0), ["git", "gh"]);
    assert_eq!(string_list(&module, 1), Vec::<String>::new());
    assert_eq!(string_list(&module, 2), ["a", "\\d"]);
    let Item::Const(c) = &module.items[0] else {
        panic!()
    };
    assert!(c.is_pub);
    let ConstLit::StringList(items) = &c.value else {
        panic!()
    };
    assert_eq!(slice(src, items[1].span), "\"gh\"");
}

#[test]
fn const_string_lists_need_annotation_and_string_elements() {
    let diags = parse_errs("const A = [\"x\"]");
    assert_eq!(codes(&diags), vec!["E0034"]);
    assert!(diags[0].message.contains("List<String>"), "{diags:?}");
    let diags = parse_errs("const B: List<String> = [\"x\", 1]");
    assert_eq!(codes(&diags), vec!["E0034"]);
    assert!(diags[0].message.contains("plain String"), "{diags:?}");
    let diags = parse_errs("const C: List<String> = [f\"{x}\"]");
    assert_eq!(codes(&diags), vec!["E0034"]);
    // Record field defaults stay scalar.
    let diags = parse_errs("record R { tags: List<String> = [] }");
    assert_eq!(codes(&diags), vec!["E0034"]);
}
