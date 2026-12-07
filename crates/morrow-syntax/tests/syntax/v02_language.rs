//! Parser and formatter tests for dotted imports, `type` aliases, `while let`, and the
//! `expr.` completion recovery.

use morrow_syntax::{ExprKind, Item, StmtKind, TokenKind as T};

use crate::common::{
    block_sexpr, codes, expr_sexpr_with, fn_body, format_ok, kinds, module_sexpr, parse_ok,
    parse_with, slice,
};

#[test]
fn dotted_imports_keep_every_segment() {
    let module = parse_ok("import util.math\nimport util.text as t\nimport json\n");
    let imports: Vec<_> = module
        .items
        .iter()
        .map(|item| match item {
            Item::Import(d) => d,
            other => panic!("not an import: {other:?}"),
        })
        .collect();
    let paths: Vec<Vec<&str>> = imports
        .iter()
        .map(|d| d.path.iter().map(|s| s.name.as_str()).collect())
        .collect();
    assert_eq!(
        paths,
        vec![vec!["util", "math"], vec!["util", "text"], vec!["json"]]
    );
    let names: Vec<(String, &str)> = imports
        .iter()
        .map(|d| (d.module_name(), d.binding_name()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("util.math".to_string(), "math"),
            ("util.text".to_string(), "t"),
            ("json".to_string(), "json"),
        ]
    );
    let src = "import util.text as t\n";
    let module = parse_ok(src);
    let Item::Import(d) = &module.items[0] else {
        panic!("not an import")
    };
    assert_eq!(slice(src, d.binding_span()), "t");
    assert_eq!(slice(src, d.path_span()), "util.text");
}

#[test]
fn dotted_imports_format_canonically() {
    assert_eq!(
        format_ok("import   util . math  as  m\nimport a.b\n"),
        "import util.math as m\n\nimport a.b\n"
    );
}

#[test]
fn incomplete_imports_are_errors() {
    for src in ["import util.\n", "import util as\n", "import .x\n"] {
        let (_, diags) = parse_with(src, &morrow_core::CompileLimits::default());
        assert!(!codes(&diags).is_empty(), "{src:?} parsed without errors");
    }
}

#[test]
fn calls_through_dotted_import_bindings_are_module_calls() {
    assert_eq!(
        expr_sexpr_with("m.add(1, 2)", "import util.math as m"),
        "(call (. m add) 1 2)"
    );
    assert_eq!(
        expr_sexpr_with("math.add(1)", "import util.math"),
        "(call (. math add) 1)"
    );
    assert_eq!(
        expr_sexpr_with("util.add(1)", "import util.math"),
        "(method util add 1)"
    );
}

#[test]
fn type_is_a_keyword() {
    assert_eq!(
        kinds("type T = Int"),
        vec![
            T::Type,
            T::Ident("T".to_string()),
            T::Eq,
            T::Ident("Int".to_string()),
        ]
    );
}

#[test]
fn type_aliases_parse_and_format() {
    let module = parse_ok("type Score = Int\npub type Scores = List<Score>\n");
    let aliases: Vec<(bool, &str)> = module
        .items
        .iter()
        .map(|item| match item {
            Item::TypeAlias(d) => (d.is_pub, d.name.as_str()),
            other => panic!("not an alias: {other:?}"),
        })
        .collect();
    assert_eq!(aliases, vec![(false, "Score"), (true, "Scores")]);
    assert_eq!(
        format_ok("pub   type  Scores=List< Score >\n"),
        "pub type Scores = List<Score>\n"
    );
    let (_, diags) = parse_with("type X =\n", &morrow_core::CompileLimits::default());
    assert_ne!(diags.len(), 0);
}

#[test]
fn while_let_parses_and_formats() {
    let module = parse_ok("fn t() {\n    while let Some(x) = next() {\n        f(x)\n    }\n}\n");
    let body = fn_body(&module);
    assert!(matches!(body.stmts[0].kind, StmtKind::WhileLet(_)));
    assert!(
        block_sexpr(body).contains("while let"),
        "{}",
        block_sexpr(body)
    );
    let src = "fn t() {\n    while let Some(x) = next() {\n        f(x)\n    }\n}\n";
    assert_eq!(
        format_ok("fn t() {\n  while   let Some( x )=next() {\nf(x)\n}\n}\n"),
        src
    );
    assert_eq!(
        format_ok("fn t() {\n  while   let Some( x )=next() { f(x) }\n}\n"),
        "fn t() {\n    while let Some(x) = next() { f(x) }\n}\n"
    );
    assert_eq!(
        module_sexpr(&parse_ok(src)),
        module_sexpr(&parse_ok(&format_ok(src)))
    );
}

#[test]
fn trailing_dot_keeps_the_receiver() {
    let src = "fn t() {\n    foo(s.)\n}\n";
    let (module, diags) = parse_with(src, &morrow_core::CompileLimits::default());
    assert_ne!(diags.len(), 0);
    let body = fn_body(&module);
    let tail = body
        .tail
        .as_deref()
        .or_else(|| match body.stmts.first().map(|s| &s.kind) {
            Some(StmtKind::Expr(e)) => Some(e),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no expression in {body:?}"));
    let ExprKind::Call { args, .. } = &tail.kind else {
        panic!("not a call: {tail:?}")
    };
    assert!(
        matches!(&args[0].kind, ExprKind::Ident(name) if name == "s"),
        "{:?}",
        args[0]
    );
    assert_eq!(slice(src, args[0].span), "s");
}
