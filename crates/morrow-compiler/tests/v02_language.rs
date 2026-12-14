//! v0.2 language features driven from source text: dotted imports, type aliases, `while let`,
//! lazy Option/Result combinators, `List.try_map`, byte/char builtins, dead-function pruning,
//! rich diagnostics with fixes, and the editor-facing `analyze` index.

// Test-only code: assertions, panics, and direct indexing are intended.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

mod common;

use common::{V, run, verify};
use morrow_bytecode::Program;
use morrow_compiler::{CompileOptions, SymbolKind, analyze, compile_sources_with_options};
use morrow_core::{Applicability, Diagnostic, SourceSet};

fn sources(mods: &[(&str, &str)]) -> SourceSet {
    let mut set = SourceSet::new();
    for (name, text) in mods {
        set.add(*name, *text).unwrap();
    }
    set
}

fn try_compile(mods: &[(&str, &str)]) -> Result<Program, Vec<Diagnostic>> {
    let set = sources(mods);
    compile_sources_with_options(&set, "main", &CompileOptions::default())
}

#[track_caller]
fn compile(mods: &[(&str, &str)]) -> Program {
    match try_compile(mods) {
        Ok(program) => {
            verify(&program);
            program
        }
        Err(diags) => panic!("unexpected diagnostics: {diags:#?}"),
    }
}

#[track_caller]
fn run_main(text: &str) -> Result<V, String> {
    run(&compile(&[("main", text)]), "main", vec![])
}

#[track_caller]
fn errors(mods: &[(&str, &str)]) -> Vec<Diagnostic> {
    match try_compile(mods) {
        Ok(_) => panic!("expected diagnostics"),
        Err(diags) => diags,
    }
}

#[track_caller]
fn error(mods: &[(&str, &str)], code: &str) -> Diagnostic {
    let diags = errors(mods);
    diags
        .iter()
        .find(|d| d.code == code)
        .cloned()
        .unwrap_or_else(|| panic!("no {code} in {diags:#?}"))
}

/// Apply the first edit of `diag`'s first fix to `text`.
fn apply_fix(text: &str, diag: &Diagnostic) -> String {
    let edit = &diag.fixes[0].edits[0];
    let start = usize::try_from(edit.span.start).unwrap();
    let end = usize::try_from(edit.span.end).unwrap();
    format!(
        "{}{}{}",
        text.get(..start).unwrap(),
        edit.new_text,
        text.get(end..).unwrap()
    )
}

/// Source text covered by `span`.
fn cut(text: &str, span: morrow_core::Span) -> &str {
    let start = usize::try_from(span.start).unwrap();
    let end = usize::try_from(span.end).unwrap();
    text.get(start..end).unwrap()
}

fn s(text: &str) -> V {
    V::Str(text.to_owned())
}

fn some(v: V) -> V {
    V::Var(0, 1, vec![v])
}

const fn none() -> V {
    V::Var(0, 0, vec![])
}

fn ok(v: V) -> V {
    V::Var(1, 0, vec![v])
}

fn err(v: V) -> V {
    V::Var(1, 1, vec![v])
}

// ----- dotted imports ------------------------------------------------------------------------

const UTIL_MATH: &str = "pub fn add(a: Int, b: Int) -> Int {\n    a + b\n}\n";

#[test]
fn dotted_import_binds_last_segment() {
    let program = compile(&[
        (
            "main",
            "import util.math\n\npub fn main() -> Int {\n    math.add(1, 2)\n}\n",
        ),
        ("util.math", UTIL_MATH),
    ]);
    assert_eq!(run(&program, "main", vec![]), Ok(V::Int(3)));
}

#[test]
fn dotted_import_alias_binds_alias() {
    let program = compile(&[
        (
            "main",
            "import util.math as m\n\npub fn main() -> Int {\n    m.add(2, 5)\n}\n",
        ),
        ("util.math", UTIL_MATH),
    ]);
    assert_eq!(run(&program, "main", vec![]), Ok(V::Int(7)));
}

#[test]
fn extern_in_dotted_module_uses_canonical_name() {
    let program = compile(&[
        (
            "main",
            "import host.net\n\npub fn main() -> Int {\n    net.fetch(1)\n}\n",
        ),
        ("host.net", "pub extern fn fetch(x: Int) -> Int\n"),
    ]);
    let names: Vec<&str> = program
        .externs
        .iter()
        .map(|e| e.qualified_name.as_str())
        .collect();
    assert_eq!(names, vec!["host.net.fetch"]);
}

#[test]
fn colliding_import_bindings_are_e0102_with_alias_hint() {
    let diag = error(
        &[
            (
                "main",
                "import a.util\nimport b.util\n\npub fn main() -> Int {\n    1\n}\n",
            ),
            ("a.util", "pub fn f() -> Int {\n    1\n}\n"),
            ("b.util", "pub fn f() -> Int {\n    2\n}\n"),
        ],
        "E0102",
    );
    assert!(
        diag.hint.as_deref().unwrap_or("").contains(" as "),
        "{diag:#?}"
    );
}

#[test]
fn unknown_module_suggests_the_closest_name() {
    let text = "import util.mth\n\npub fn main() -> Int {\n    1\n}\n";
    let diag = error(&[("main", text), ("util.math", UTIL_MATH)], "E0100");
    assert!(
        diag.hint.as_deref().unwrap_or("").contains("util.math"),
        "{diag:#?}"
    );
    assert_eq!(diag.fixes[0].applicability, Applicability::MaybeIncorrect);
    assert!(apply_fix(text, &diag).starts_with("import util.math\n"));
}

#[test]
fn import_cycle_reports_canonical_names() {
    let diags = errors(&[
        ("main", "import a.one\n\npub fn main() -> Int {\n    1\n}\n"),
        ("a.one", "import a.two\n"),
        ("a.two", "import a.one\n"),
    ]);
    let cycle = diags
        .iter()
        .find(|d| d.message.contains("cycle"))
        .unwrap_or_else(|| panic!("{diags:#?}"));
    assert!(cycle.message.contains("a.one"), "{cycle:#?}");
}

// ----- type aliases --------------------------------------------------------------------------

#[test]
fn type_aliases_are_transparent() {
    let result = run_main(
        "type Score = Int\ntype Scores = List<Score>\n\n\
         fn total(xs: Scores) -> Score {\n    let mut t: Int = 0\n    for x in xs {\n        t += x\n    }\n    t\n}\n\n\
         pub fn main() -> Int {\n    let xs: List<Int> = [1, 2, 3]\n    total(xs)\n}\n",
    );
    assert_eq!(result, Ok(V::Int(6)));
}

#[test]
fn exported_alias_is_usable_across_modules() {
    let program = compile(&[
        (
            "main",
            "import shapes\n\npub fn main() -> Int {\n    let p: shapes.P = shapes.Point(x: 1, y: 2)\n    p.x + p.y\n}\n",
        ),
        (
            "shapes",
            "pub record Point {\n    x: Int,\n    y: Int,\n}\n\npub type P = Point\n",
        ),
    ]);
    assert_eq!(run(&program, "main", vec![]), Ok(V::Int(3)));
}

#[test]
fn cyclic_type_alias_is_reported() {
    for src in [
        "type A = B\ntype B = A\n\npub fn main() -> Int {\n    1\n}\n",
        "type A = Option<A>\n\npub fn main() -> Int {\n    1\n}\n",
        "type A = List<A>\n\npub fn main() -> Int {\n    1\n}\n",
    ] {
        let diag = error(&[("main", src)], "E0110");
        assert!(diag.message.contains("expands to itself"), "{diag:#?}");
    }
}

// ----- while let -----------------------------------------------------------------------------

#[test]
fn while_let_loops_until_the_pattern_fails() {
    let result = run_main(
        "fn next(i: Int) -> Option<Int> {\n    if i < 4 {\n        Some(i * 10)\n    } else {\n        None\n    }\n}\n\n\
         pub fn main() -> Int {\n    let mut i = 0\n    let mut sum = 0\n    while let Some(v) = next(i) {\n        sum += v\n        i += 1\n    }\n    sum + i\n}\n",
    );
    assert_eq!(result, Ok(V::Int(64)));
}

#[test]
fn while_let_supports_break_and_continue() {
    let result = run_main(
        "pub fn main() -> Int {\n    let mut i = 0\n    let mut sum = 0\n    while let Some(n) = Some(i) {\n        i += 1\n        if n == 5 {\n            break\n        }\n        if n % 2 == 0 {\n            continue\n        }\n        sum += n\n    }\n    sum\n}\n",
    );
    assert_eq!(result, Ok(V::Int(4)));
}

// ----- lazy combinators ----------------------------------------------------------------------

#[test]
fn option_lazy_combinators() {
    let result = run_main(
        "record R {\n    a: Int,\n    b: Int,\n    c: Result<Int, String>,\n    d: Result<Int, String>,\n    e: Option<Int>,\n    f: Option<Int>,\n    g: Option<Int>,\n    h: Option<Int>,\n    i: Int,\n}\n\n\
         pub fn main() -> R {\n    let zero = 0\n    let some: Option<Int> = Some(8)\n    let none: Option<Int> = None\n    R(\n        a: some.unwrap_or_else(|| 1 / zero),\n        b: none.unwrap_or_else(|| 5),\n        c: some.ok_or_else(|| \"never\" + (1 / zero).to_string()),\n        d: none.ok_or_else(|| \"missing\"),\n        e: some.or_else(|| Some(1 / zero)),\n        f: none.or_else(|| Some(3)),\n        g: some.filter(|x| x > 5),\n        h: some.filter(|x| x > 10),\n        i: some.expect(\"present\"),\n    )\n}\n",
    );
    let V::Rec(_, fields) = result.unwrap() else {
        panic!("not a record")
    };
    assert_eq!(
        fields,
        vec![
            V::Int(8),
            V::Int(5),
            ok(V::Int(8)),
            err(s("missing")),
            some(V::Int(8)),
            some(V::Int(3)),
            some(V::Int(8)),
            none(),
            V::Int(8),
        ]
    );
}

#[test]
fn result_lazy_combinators() {
    let result = run_main(
        "record R {\n    a: Int,\n    b: Int,\n    c: Result<Int, String>,\n    d: Result<Int, String>,\n    e: Option<Int>,\n    f: Option<String>,\n    g: Result<Int, String>,\n    h: Result<Int, String>,\n    i: Int,\n}\n\n\
         pub fn main() -> R {\n    let zero = 0\n    let good: Result<Int, String> = Ok(4)\n    let bad: Result<Int, String> = Err(\"boom\")\n    R(\n        a: good.unwrap_or_else(|e| 1 / zero),\n        b: bad.unwrap_or_else(|e| e.byte_len()),\n        c: good.or_else(|e| Err(e + (1 / zero).to_string())),\n        d: bad.or_else(|e| Ok(9)),\n        e: good.ok(),\n        f: bad.err(),\n        g: good.context(\"never\"),\n        h: bad.context(\"loading\"),\n        i: good.expect(\"must be ok\"),\n    )\n}\n",
    );
    let V::Rec(_, fields) = result.unwrap() else {
        panic!("not a record")
    };
    assert_eq!(
        fields,
        vec![
            V::Int(4),
            V::Int(4),
            ok(V::Int(4)),
            ok(V::Int(9)),
            some(V::Int(4)),
            some(s("boom")),
            ok(V::Int(4)),
            err(s("loading: boom")),
            V::Int(4),
        ]
    );
}

#[test]
fn expect_traps_on_the_failing_variant() {
    assert_eq!(
        run_main(
            "pub fn main() -> Int {\n    let x: Option<Int> = None\n    x.expect(\"no value\")\n}\n"
        ),
        Err("AssertionFailed".to_owned())
    );
    assert_eq!(
        run_main(
            "pub fn main() -> Int {\n    let x: Result<Int, String> = Err(\"e\")\n    x.expect(\"no value\")\n}\n"
        ),
        Err("AssertionFailed".to_owned())
    );
}

#[test]
fn context_requires_a_string_error() {
    let diag = error(
        &[(
            "main",
            "pub fn main() -> Result<Int, Int> {\n    let x: Result<Int, Int> = Err(1)\n    x.context(\"c\")\n}\n",
        )],
        "E0203",
    );
    assert!(diag.message.contains("context"), "{diag:#?}");
}

#[test]
fn try_map_short_circuits_on_the_first_failure() {
    let result = run_main(
        "record R {\n    a: Result<List<Int>, String>,\n    b: Result<List<Int>, String>,\n    c: Option<List<Int>>,\n    d: Option<List<Int>>,\n}\n\n\
         pub fn main() -> R {\n    let zero = 0\n    let good = [\"1\", \"2\", \"3\"]\n    let bad = [\"1\", \"x\", \"0\"]\n    R(\n        a: good.try_map(|t| t.parse_int().ok_or(\"bad \" + t)),\n        b: bad.try_map(|t| if t == \"0\" { Ok(1 / zero) } else { t.parse_int().ok_or(\"bad \" + t) }),\n        c: good.try_map(|t| t.parse_int()),\n        d: bad.try_map(|t| if t == \"0\" { Some(1 / zero) } else { t.parse_int() }),\n    )\n}\n",
    );
    let V::Rec(_, fields) = result.unwrap() else {
        panic!("not a record")
    };
    let ints = |xs: &[i64]| V::List(xs.iter().map(|x| V::Int(*x)).collect());
    assert_eq!(
        fields,
        vec![
            ok(ints(&[1, 2, 3])),
            err(s("bad x")),
            some(ints(&[1, 2, 3])),
            none(),
        ]
    );
}

// ----- byte and char builtins ----------------------------------------------------------------

#[test]
fn bytes_chars_and_to_utf8() {
    let result = run_main(
        "record R {\n    a: List<Int>,\n    b: List<String>,\n    c: Option<String>,\n    d: Option<String>,\n    e: Option<String>,\n}\n\n\
         pub fn main() -> R {\n    let word = \"h\u{e9}\"\n    R(\n        a: word.bytes(),\n        b: word.chars(),\n        c: word.bytes().to_utf8(),\n        d: [255].to_utf8(),\n        e: [300].to_utf8(),\n    )\n}\n",
    );
    let V::Rec(_, fields) = result.unwrap() else {
        panic!("not a record")
    };
    assert_eq!(
        fields,
        vec![
            V::List(vec![V::Int(104), V::Int(195), V::Int(169)]),
            V::List(vec![s("h"), s("\u{e9}")]),
            some(s("h\u{e9}")),
            none(),
            none(),
        ]
    );
}

#[test]
fn to_utf8_needs_a_list_of_int() {
    let diags = errors(&[(
        "main",
        "pub fn main() -> Option<String> {\n    [\"a\"].to_utf8()\n}\n",
    )]);
    assert_ne!(diags.len(), 0);
}

// ----- dead-function pruning -----------------------------------------------------------------

#[test]
fn unreachable_private_functions_are_pruned() {
    let program = compile(&[(
        "main",
        "fn used() -> Int {\n    1\n}\n\nfn unused() -> Int {\n    2\n}\n\nfn also_unused() -> Int {\n    unused()\n}\n\n\
         pub fn main() -> Int {\n    used()\n}\n",
    )]);
    let names: Vec<&str> = program.funcs.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"main"), "{names:?}");
    assert!(names.contains(&"used"), "{names:?}");
    assert!(!names.contains(&"unused"), "{names:?}");
    assert!(!names.contains(&"also_unused"), "{names:?}");
    assert_eq!(run(&program, "main", vec![]), Ok(V::Int(1)));
}

// ----- diagnostics and fixes -----------------------------------------------------------------

#[test]
fn unknown_variable_suggests_and_fixes() {
    let text = "pub fn main() -> Int {\n    let count = 1\n    cuont + 1\n}\n";
    let diag = error(&[("main", text)], "E0103");
    assert!(
        diag.hint.as_deref().unwrap_or("").contains("count"),
        "{diag:#?}"
    );
    assert_eq!(diag.fixes[0].applicability, Applicability::MaybeIncorrect);
    assert!(apply_fix(text, &diag).contains("count + 1"));
}

#[test]
fn unknown_field_suggests_and_fixes() {
    let text = "record P {\n    width: Int,\n}\n\npub fn main() -> Int {\n    let p = P(width: 1)\n    p.widht\n}\n";
    let diag = error(&[("main", text)], "E0203");
    assert!(
        diag.hint.as_deref().unwrap_or("").contains("width"),
        "{diag:#?}"
    );
    assert!(apply_fix(text, &diag).contains("p.width\n"));
}

#[test]
fn unknown_method_suggests_a_method() {
    let text = "pub fn main() -> Int {\n    \"abc\".byte_lne()\n}\n";
    let diag = errors(&[("main", text)])
        .into_iter()
        .find(|d| d.message.contains("byte_lne"))
        .unwrap();
    assert!(
        diag.hint.as_deref().unwrap_or("").contains("byte_len"),
        "{diag:#?}"
    );
    assert!(apply_fix(text, &diag).contains("\"abc\".byte_len()"));
}

#[test]
fn assigning_to_immutable_let_offers_let_mut() {
    let text = "pub fn main() -> Int {\n    let x = 1\n    x = 2\n    x\n}\n";
    let diag = error(&[("main", text)], "E0210");
    assert!(diag.labels.iter().any(|l| l.span.start == 27), "{diag:#?}");
    let fix = &diag.fixes[0];
    assert_eq!(fix.applicability, Applicability::MachineApplicable);
    assert!(apply_fix(text, &diag).contains("let mut x = 1"));
}

#[test]
fn duplicate_definition_points_at_the_first_one() {
    let text = "fn f() -> Int {\n    1\n}\n\nfn f() -> Int {\n    2\n}\n\npub fn main() -> Int {\n    f()\n}\n";
    let diags = errors(&[("main", text)]);
    let dup = diags
        .iter()
        .find(|d| d.message.contains("`f`"))
        .unwrap_or_else(|| panic!("{diags:#?}"));
    assert!(!dup.labels.is_empty(), "{dup:#?}");
    assert!(dup.labels.iter().any(|l| l.span.start == 0), "{dup:#?}");
}

#[test]
fn non_exhaustive_match_lists_and_inserts_missing_arms() {
    let text = "enum Color {\n    Red,\n    Green,\n    Blue,\n}\n\npub fn main() -> Int {\n    let c = Color::Red\n    match c {\n        Color::Red => 1,\n    }\n}\n";
    let diag = error(&[("main", text)], "E0240");
    let hint = diag.hint.clone().unwrap_or_default();
    assert!(hint.contains("Green") && hint.contains("Blue"), "{diag:#?}");
    assert_eq!(diag.fixes[0].applicability, Applicability::HasPlaceholders);
    let fixed = apply_fix(text, &diag);
    assert!(fixed.contains("Color::Green => ()"), "{fixed}");
}

#[test]
fn mismatch_has_a_primary_label() {
    let diag = error(
        &[("main", "pub fn main() -> Int {\n    \"no\"\n}\n")],
        "E0200",
    );
    assert!(diag.label.is_some(), "{diag:#?}");
}

#[test]
fn diagnostics_are_sorted_by_position() {
    let diags = errors(&[(
        "main",
        "pub fn main() -> Int {\n    let a = nope_one\n    let b = nope_two\n    1\n}\n",
    )]);
    let starts: Vec<u32> = diags.iter().map(|d| d.span.start).collect();
    let mut sorted = starts.clone();
    sorted.sort_unstable();
    assert_eq!(starts, sorted);
}

// ----- analyze -------------------------------------------------------------------------------

const ANALYZE_MAIN: &str = "import host.net as net\n\n\
/// Doubles the fetched value.\n\
/// Second line.\n\
pub fn double(x: Int) -> Int {\n    helper(x) * 2\n}\n\n\
fn helper(y: Int) -> Int {\n    net.fetch(y)\n}\n\n\
type Count = Int\n\n\
record Box {\n    size: Count,\n}\n\n\
pub fn main() -> Int {\n    let b = Box(size: 3)\n    double(b.size)\n}\n\n\
test \"doubles\" {\n    assert(1 == 1)\n}\n";

fn main_of(analysis: &morrow_compiler::Analysis) -> &morrow_compiler::ModuleAnalysis {
    analysis
        .modules
        .iter()
        .find(|m| m.module_name == "main")
        .unwrap()
}

fn analyze_text(mods: &[(&str, &str)]) -> morrow_compiler::Analysis {
    let set = sources(mods);
    analyze(&set, "main", &CompileOptions::default())
}

#[test]
fn analyze_indexes_symbols_docs_and_may_call() {
    let analysis = analyze_text(&[
        ("main", ANALYZE_MAIN),
        ("host.net", "pub extern fn fetch(x: Int) -> Int\n"),
    ]);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:#?}",
        analysis.diagnostics
    );
    let main = main_of(&analysis);
    assert_eq!(main.module_name, "main");
    assert_eq!(main.imports.len(), 1);
    assert_eq!(main.imports[0].module_name, "host.net");
    assert_eq!(main.imports[0].binding_name, "net");
    assert_eq!(main.tests.len(), 1);
    assert_eq!(main.tests[0].name, "doubles");

    let double = main.symbols.iter().find(|s| s.name == "double").unwrap();
    assert_eq!(double.kind, SymbolKind::Function);
    assert!(double.public);
    assert_eq!(double.detail, "fn double(x: Int) -> Int");
    assert_eq!(
        double.doc.as_deref(),
        Some("Doubles the fetched value.\nSecond line.")
    );
    let def = cut(ANALYZE_MAIN, double.def_span);
    assert_eq!(def, "double");
    assert_eq!(double.may_call, vec!["host.net.fetch".to_owned()]);

    let helper = main.symbols.iter().find(|s| s.name == "helper").unwrap();
    assert!(!helper.public);
    assert!(helper.doc.is_none());

    let alias = main.symbols.iter().find(|s| s.name == "Count").unwrap();
    assert_eq!(alias.kind, SymbolKind::TypeAlias);
    assert_eq!(alias.detail, "type Count = Int");
    assert!(
        main.symbols
            .iter()
            .any(|s| s.name == "size" && s.kind == SymbolKind::Field)
    );
    assert!(
        main.symbols
            .iter()
            .any(|s| s.name == "y" && s.kind == SymbolKind::Param && s.detail == "y: Int")
    );
    assert!(
        main.symbols
            .iter()
            .any(|s| s.name == "b" && s.kind == SymbolKind::Local)
    );
}

#[test]
fn analyze_resolves_references() {
    let analysis = analyze_text(&[
        ("main", ANALYZE_MAIN),
        ("host.net", "pub extern fn fetch(x: Int) -> Int\n"),
    ]);
    let main = main_of(&analysis);
    let at = |span: morrow_core::Span| cut(ANALYZE_MAIN, span);

    let call = main
        .refs
        .iter()
        .find(|r| r.target_name == "helper")
        .unwrap();
    assert_eq!(call.kind, SymbolKind::Function);
    assert_eq!(at(call.span), "helper");
    assert_eq!(at(call.target_span), "helper");
    assert!(call.target_span.start > call.span.start);

    let ext = main.refs.iter().find(|r| r.target_name == "fetch").unwrap();
    assert_eq!(ext.kind, SymbolKind::ExternFn);
    assert_eq!(ext.target_module, "host.net");

    let field = main.refs.iter().find(|r| r.target_name == "size").unwrap();
    assert_eq!(field.kind, SymbolKind::Field);
    assert_eq!(at(field.target_span), "size");

    let local = main
        .refs
        .iter()
        .find(|r| r.target_name == "b" && r.kind == SymbolKind::Local)
        .unwrap();
    assert_eq!(at(local.span), "b");
    assert!(local.target_span.start < local.span.start);

    assert!(
        main.refs
            .iter()
            .any(|r| r.target_name == "Count" && r.kind == SymbolKind::TypeAlias)
    );
    assert!(
        main.expr_types
            .iter()
            .any(|t| at(t.span) == "helper(x) * 2" && t.ty == "Int")
    );
}

#[test]
fn analyze_returns_partial_results_for_broken_buffers() {
    let text = "pub fn good(a: Int) -> Int {\n    a + 1\n}\n\npub fn bad() -> Int {\n    let n: String = 1\n    let s = \"x\"\n    good(s.)\n}\n\nfn \n";
    let analysis = analyze_text(&[("main", text)]);
    assert_ne!(analysis.diagnostics.len(), 0);
    let main = main_of(&analysis);
    assert!(main.symbols.iter().any(|s| s.name == "good"));
    assert!(main.symbols.iter().any(|s| s.name == "bad"));
    assert!(main.refs.iter().any(|r| r.target_name == "a"));
    // The receiver of the incomplete `s.` still has a type for completion.
    assert!(
        main.expr_types
            .iter()
            .any(|t| cut(text, t.span) == "s" && t.ty == "String"),
        "{:#?}",
        main.expr_types
    );
}

#[test]
fn analyze_survives_missing_imports_and_roots() {
    let analysis = analyze_text(&[("main", "import nope\n\npub fn main() -> Int {\n    1\n}\n")]);
    assert!(analysis.diagnostics.iter().any(|d| d.code == "E0100"));
    assert!(main_of(&analysis).symbols.iter().any(|s| s.name == "main"));

    let set = sources(&[("main", "")]);
    let missing = analyze(&set, "other", &CompileOptions::default());
    assert_eq!(missing.modules.len(), 0);
    assert_ne!(missing.diagnostics.len(), 0);
}
