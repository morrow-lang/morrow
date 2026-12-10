#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::literal_string_with_formatting_args
)]

use morrow_core::{CompileLimits, Diagnostic, SourceId};
use morrow_syntax::{
    CapSpec, ExprKind, FormatAlign, FormatRadix, FormatSpec, Item, PatternKind, StmtKind,
    StringPart, parse,
};

fn parse_with_diags(src: &str) -> (morrow_syntax::Module, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let module = parse(SourceId(0), src, &CompileLimits::default(), &mut diags);
    (module, diags)
}

fn parse_ok(src: &str) -> morrow_syntax::Module {
    let (module, diags) = parse_with_diags(src);
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:#?}");
    module
}

#[cfg(feature = "fmt")]
fn format_idempotent(src: &str) -> String {
    let limits = CompileLimits::default();
    let once =
        morrow_syntax::format::format_source(SourceId(0), src, &limits).expect("first format");
    let twice =
        morrow_syntax::format::format_source(SourceId(0), &once, &limits).expect("second format");
    assert_eq!(once, twice, "formatter is not idempotent");
    let (_, diags) = parse_with_diags(&once);
    assert!(
        diags.is_empty(),
        "formatted output failed to parse:\n{once}\ndiags: {diags:#?}"
    );
    once
}

#[cfg(not(feature = "fmt"))]
fn format_idempotent(src: &str) -> String {
    src.to_owned()
}

#[test]
fn parses_and_formats_pure_and_uses_clauses() {
    let src = "\
expect pub pure fn render(n: Int) -> String

expect pub fn complete(line: String) -> List<String> uses [
    zdeck.env,
    sys.read_text,
]

pub pure fn add(a: Int, b: Int) -> Int {
    a + b
}

fn fetch() -> String
    uses [
        zdeck.env,
        sys.read_text,
    ]
{
    \"ok\"
}
";
    let module = parse_ok(src);
    assert_eq!(module.items.len(), 4);
    match &module.items[0] {
        Item::ExpectFn(f) => assert!(matches!(f.caps, Some(CapSpec::Pure(_)))),
        other => panic!("expected ExpectFn, got {other:?}"),
    }
    match &module.items[1] {
        Item::ExpectFn(f) => match &f.caps {
            Some(CapSpec::Uses { caps, .. }) => {
                let names: Vec<String> = caps
                    .iter()
                    .map(|c| {
                        c.path
                            .iter()
                            .map(|i| i.name.as_str())
                            .collect::<Vec<_>>()
                            .join(".")
                    })
                    .collect();
                assert_eq!(names, vec!["zdeck.env", "sys.read_text"]);
            }
            other => panic!("expected Uses, got {other:?}"),
        },
        other => panic!("expected ExpectFn, got {other:?}"),
    }
    match &module.items[2] {
        Item::Fn(f) => assert!(matches!(f.caps, Some(CapSpec::Pure(_)))),
        other => panic!("expected Fn, got {other:?}"),
    }
    match &module.items[3] {
        Item::Fn(f) => match &f.caps {
            Some(CapSpec::Uses { caps, .. }) => {
                let names: Vec<String> = caps
                    .iter()
                    .map(|c| {
                        c.path
                            .iter()
                            .map(|i| i.name.as_str())
                            .collect::<Vec<_>>()
                            .join(".")
                    })
                    .collect();
                assert_eq!(names, vec!["zdeck.env", "sys.read_text"]);
            }
            other => panic!("expected Uses, got {other:?}"),
        },
        other => panic!("expected Fn, got {other:?}"),
    }

    #[cfg(feature = "fmt")]
    {
        let formatted = format_idempotent(src);
        assert!(formatted.contains("expect pub pure fn render(n: Int) -> String"));
        assert!(
            formatted.contains("expect pub fn complete(line: String) -> List<String> uses [\n")
        );
        assert!(formatted.contains("    zdeck.env,\n    sys.read_text,\n]"));
        assert!(formatted.contains("pub pure fn add(a: Int, b: Int) -> Int"));
        assert!(formatted.contains("fn fetch() -> String uses [\n"));

        let single_line = "expect pub fn run() -> Int uses [zdeck.env, sys.read_text]\n\nfn go() -> Int uses [zdeck.env] {\n    1\n}\n";
        let single_fmt = format_idempotent(single_line);
        assert!(single_fmt.contains("expect pub fn run() -> Int uses [zdeck.env, sys.read_text]"));
        assert!(single_fmt.contains("fn go() -> Int uses [zdeck.env]"));
    }
}

#[test]
fn pure_and_uses_remain_contextual_identifiers() {
    let src = "\
record Config {
    pure: Bool,
    uses: Int,
}

fn uses(pure: Int) -> Int {
    let uses = pure + 1
    uses
}
";
    parse_ok(src);
    let _ = format_idempotent(src);
}

#[test]
fn rejects_uses_empty_with_fixit_and_pure_plus_uses() {
    let src = "pub fn answer() -> Int uses [] {\n    42\n}\n";
    let (_, diags) = parse_with_diags(src);
    assert_eq!(diags.len(), 1, "diags: {diags:#?}");
    assert_eq!(diags[0].code, "E0340");
    let fix = diags[0]
        .fixes
        .first()
        .expect("uses [] should provide a fix");
    assert_eq!(
        fix.applicability,
        morrow_core::Applicability::MachineApplicable
    );

    // Apply edits from back to front and verify the rewritten source parses cleanly as `pure fn`.
    let mut edits = fix.edits.clone();
    edits.sort_by_key(|e| std::cmp::Reverse(e.span.start));
    let mut fixed = src.to_owned();
    for edit in edits {
        fixed.replace_range(
            usize::try_from(edit.span.start).unwrap()..usize::try_from(edit.span.end).unwrap(),
            &edit.new_text,
        );
    }
    assert!(
        fixed.contains("pub pure fn answer() -> Int"),
        "fixed:\n{fixed}"
    );
    let module = parse_ok(&fixed);
    match &module.items[0] {
        Item::Fn(f) => assert!(matches!(f.caps, Some(CapSpec::Pure(_)))),
        other => panic!("expected Fn, got {other:?}"),
    }

    let both = "pure fn bad() -> Int uses [sys.env] {\n    1\n}\n";
    let (_, diags) = parse_with_diags(both);
    assert!(diags.iter().any(|d| d.code == "E0340"), "diags: {diags:#?}");
}

#[test]
fn parses_and_formats_impl_blocks() {
    let src = "\
pub record Point {
    x: Int,
    y: Int,
}

impl Point {
    pub pure fn origin() -> Point {
        Point(x: 0, y: 0)
    }

    pub fn sum(self) -> Int {
        self.x + self.y
    }

    fn log_me(self) uses [host.log] {
        host.log(\"p\")
    }
}
";
    let module = parse_ok(src);
    match &module.items[1] {
        Item::Impl(imp) => {
            assert_eq!(imp.target.name, "Point");
            assert_eq!(imp.methods.len(), 3);
            assert!(imp.methods[0].self_param.is_none());
            assert!(imp.methods[1].self_param.is_some());
            assert!(imp.methods[2].caps.is_some());
        }
        other => panic!("expected Impl, got {other:?}"),
    }
    #[cfg(feature = "fmt")]
    {
        let formatted = format_idempotent(src);
        assert!(formatted.contains("impl Point {"));
        assert!(formatted.contains("pub pure fn origin() -> Point"));
        assert!(formatted.contains("pub fn sum(self) -> Int"));
        assert!(formatted.contains("fn log_me(self) uses [host.log]"));
    }
}

#[test]
fn parses_and_formats_byte_literals_and_ranges() {
    let src = "\
fn classify(b: Int) -> Int {
    let samples = [b'a', b',', b'\\n', b'\\r', b'\\t', b'\\\\', b'\\'', b'\\0', b'\\x7f', b'\\xFF']
    match b {
        b'0'..=b'9' => 1,
        b'a'..=b'z' => 2,
        _ => samples.len(),
    }
}
";
    let module = parse_ok(src);
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected Fn");
    };
    let StmtKind::Let { value, .. } = &f.body.stmts[0].kind else {
        panic!("expected Let");
    };
    let ExprKind::List(items) = &value.kind else {
        panic!("expected List");
    };
    let ints: Vec<i64> = items
        .iter()
        .map(|e| match e.kind {
            ExprKind::Int(n) => n,
            ref other => panic!("expected Int, got {other:?}"),
        })
        .collect();
    assert_eq!(ints, vec![97, 44, 10, 13, 9, 92, 39, 0, 127, 255]);

    let ExprKind::Match { arms, .. } = &f.body.tail.as_ref().unwrap().kind else {
        panic!("expected Match");
    };
    assert!(matches!(
        arms[0].pattern.kind,
        PatternKind::IntRange {
            start: 48,
            end: 57,
            inclusive: true
        }
    ));

    #[cfg(feature = "fmt")]
    {
        let formatted = format_idempotent(src);
        assert!(formatted.contains("b'a'"));
        assert!(formatted.contains("b'0'..=b'9'"));
        assert!(formatted.contains("b'\\xFF'"));
    }
}

#[test]
fn rejects_malformed_byte_literals() {
    for bad in [
        "fn f() -> Int { b'' }",
        "fn f() -> Int { b'ab' }",
        "fn f() -> Int { b'é' }",
        "fn f() -> Int { b'\\xZZ' }",
        "fn f() -> Int { b'\\x1' }",
        "fn f() -> Int { b'a }",
    ] {
        let (_, diags) = parse_with_diags(bad);
        assert!(
            diags.iter().any(|d| d.code == "E0018" || d.code == "E0015"),
            "expected E0018/E0015 for `{bad}`, got {diags:#?}"
        );
    }
}

#[test]
fn parses_and_formats_selective_imports_puns_let_pattern_and_generics() {
    let src = "\
import zdeck { Candidate, Kind }
import std.toml { Doc }

record Point {
    x: Int,
    y: Int,
}

fn take_top<T, U>(xs: List<T>, fallback: U) -> List<T> {
    let x = 1
    let y = 2
    let p = Point(x, y)
    let q = Point(..p, x)
    let Point(x: a, y: b) = q
    let _ = a + b
    let _ = fallback
    xs
}
";
    let module = parse_ok(src);
    match &module.items[0] {
        Item::Import(imp) => {
            assert!(imp.is_selective());
            let names: Vec<&str> = imp.items.iter().map(|i| i.name.as_str()).collect();
            assert_eq!(names, vec!["Candidate", "Kind"]);
        }
        other => panic!("expected Import, got {other:?}"),
    }
    match &module.items[3] {
        Item::Fn(f) => {
            let tps: Vec<&str> = f.type_params.iter().map(|t| t.name.as_str()).collect();
            assert_eq!(tps, vec!["T", "U"]);
            assert!(matches!(f.body.stmts[4].kind, StmtKind::LetPattern { .. }));
        }
        other => panic!("expected Fn, got {other:?}"),
    }
    #[cfg(feature = "fmt")]
    {
        let formatted = format_idempotent(src);
        assert!(formatted.contains("import zdeck { Candidate, Kind }"));
        assert!(formatted.contains("import std.toml { Doc }"));
        assert!(formatted.contains("fn take_top<T, U>(xs: List<T>, fallback: U) -> List<T>"));
        assert!(formatted.contains("Point(x, y)"));
        assert!(formatted.contains("Point(..p, x)"));
        assert!(formatted.contains("let Point(x: a, y: b) = q"));
    }
}

#[test]
fn parses_and_formats_fstring_specs_and_debug() {
    let src = "\
fn show(n: Int, f: Float, s: String) -> String {
    let a = f\"{n:?} {n:04x} {n:^8} {f:08.2} {s:<10} {Color::Red:?}\"
    let b = f\"{b'a':x} {b':':02X}\"
    a + b
}
";
    let module = parse_ok(src);
    let Item::Fn(fun) = &module.items[0] else {
        panic!("expected Fn");
    };
    let StmtKind::Let { value, .. } = &fun.body.stmts[0].kind else {
        panic!("expected Let");
    };
    let ExprKind::FString(parts) = &value.kind else {
        panic!("expected FString");
    };
    let specs: Vec<&FormatSpec> = parts
        .iter()
        .filter_map(|p| match p {
            StringPart::Formatted { spec, .. } => Some(spec),
            _ => None,
        })
        .collect();
    assert_eq!(specs.len(), 6);
    assert!(matches!(specs[0], FormatSpec::Debug { .. }));
    assert!(matches!(
        specs[1],
        FormatSpec::Scalar {
            align: None,
            zero_pad: true,
            width: Some(4),
            precision: None,
            radix: Some(FormatRadix::LowerHex),
            ..
        }
    ));
    assert!(matches!(
        specs[2],
        FormatSpec::Scalar {
            align: Some(FormatAlign::Center),
            width: Some(8),
            ..
        }
    ));
    assert!(matches!(
        specs[3],
        FormatSpec::Scalar {
            zero_pad: true,
            width: Some(8),
            precision: Some(2),
            ..
        }
    ));
    assert!(matches!(
        specs[4],
        FormatSpec::Scalar {
            align: Some(FormatAlign::Left),
            width: Some(10),
            ..
        }
    ));
    assert!(matches!(specs[5], FormatSpec::Debug { .. }));

    #[cfg(feature = "fmt")]
    {
        let formatted = format_idempotent(src);
        assert!(formatted.contains("{n:?}"));
        assert!(formatted.contains("{n:04x}"));
        assert!(formatted.contains("{n:^8}"));
        assert!(formatted.contains("{f:08.2}"));
        assert!(formatted.contains("{Color::Red:?}"));
        assert!(formatted.contains("{b':':02X}"));
    }

    for bad in [
        "fn f(n: Int) -> String { f\"{n:257}\" }",
        "fn f(x: Float) -> String { f\"{x:.257}\" }",
        "fn f(n: Int) -> String { f\"{n:q}\" }",
        "fn f(n: Int) -> String { f\"{n:}\" }",
        "fn f(n: Int) -> String { f\"{n:8?}\" }",
    ] {
        let (_, diags) = parse_with_diags(bad);
        assert!(
            diags.iter().any(|d| d.code == "E0016"),
            "expected E0016 for `{bad}`, got {diags:#?}"
        );
    }
}
