//! v0.5 rich record field defaults and `expect pub` interface contract declarations.

// Test-only code: assertions, panics, and direct indexing are intended.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::{V, run, verify};
use morrow_bytecode::{Program, decode, encode};
use morrow_compiler::{CompileOptions, SymbolKind, compile_sources_with_options};
use morrow_core::{Diagnostic, SourceSet};

fn try_compile(mods: &[(&str, &str)]) -> Result<Program, Vec<Diagnostic>> {
    let mut set = SourceSet::new();
    for (name, text) in mods {
        set.add(*name, *text).unwrap();
    }
    compile_sources_with_options(&set, "main", &CompileOptions::default())
}

#[track_caller]
fn compile(mods: &[(&str, &str)]) -> Program {
    match try_compile(mods) {
        Ok(program) => {
            verify(&program);
            let bytes = encode(&program);
            assert_eq!(encode(&decode(&bytes).unwrap()), bytes);
            program
        }
        Err(diags) => panic!("unexpected diagnostics: {diags:#?}"),
    }
}

#[track_caller]
fn errors(mods: &[(&str, &str)]) -> Vec<Diagnostic> {
    match try_compile(mods) {
        Ok(_) => panic!("expected diagnostics"),
        Err(diags) => diags,
    }
}

#[track_caller]
fn codes(mods: &[(&str, &str)]) -> Vec<String> {
    errors(mods).iter().map(|d| d.code.to_string()).collect()
}

#[track_caller]
fn run_main(mods: &[(&str, &str)]) -> V {
    let program = compile(mods);
    run(&program, "main", vec![]).unwrap()
}

/// The zdeck-style interface: nested records, collections, options, and enums with defaults.
const ZDECK: &str = r#"
pub const DEFAULT_PORT = 8080
pub const SHELLS: List<String> = ["zsh", "bash"]

pub enum Kind {
    Text,
    Branch,
    Custom(String),
}

pub record Plugins {
    allow_env: List<String> = [],
    network: Bool = false,
    limits: Map<String, Int> = [:],
}

pub record Config {
    theme: String = "default",
    title: Option<String> = None,
    greeting: Option<String> = Some("hi"),
    env: List<String> = ["GIT_DEFAULT_BRANCH"],
    aliases: Map<String, String> = ["g": "git"],
    empty_aliases: Map<String, String> = [:],
    kind: Kind = Kind::Branch,
    custom: Kind = Kind::Custom("x"),
    plugins: Plugins = Plugins(),
    strict: Plugins = Plugins(allow_env: ["HOME"], network: true),
    plugin_list: List<Plugins> = [Plugins()],
    port: Int = DEFAULT_PORT,
    shells: List<String> = SHELLS,
    offset: Int = -3,
    status: Result<Int, String> = Ok(1),
    failure: Result<Int, String> = Err("no"),
}

pub fn describe(c: Config) -> String {
    let title = match c.title {
        Some(t) => t,
        None => "none",
    }
    let greeting = match c.greeting {
        Some(g) => g,
        None => "none",
    }
    let kind = match c.kind {
        Kind::Text => "text",
        Kind::Branch => "branch",
        Kind::Custom(name) => name,
    }
    let custom = match c.custom {
        Kind::Custom(name) => name,
        _ => "?",
    }
    let status = match c.status {
        Ok(n) => n,
        Err(_) => -1,
    }
    let failure = match c.failure {
        Ok(_) => "ok",
        Err(e) => e,
    }
    let g = c.aliases["g"]
    f"{c.theme}|{title}|{greeting}|{c.env.len()}:{c.env[0]}|{g}|{c.empty_aliases.len()}|{kind}|{custom}|{c.plugins.allow_env.len()},{c.plugins.network},{c.plugins.limits.len()}|{c.strict.allow_env[0]},{c.strict.network}|{c.plugin_list.len()}|{c.port}|{c.shells[1]}|{c.offset}|{status}|{failure}"
}
"#;

const ALL_DEFAULTS: &str =
    "default|none|hi|1:GIT_DEFAULT_BRANCH|git|0|branch|x|0,false,0|HOME,true|1|8080|bash|-3|1|no";

#[test]
fn rich_defaults_fill_omitted_fields_in_the_declaring_module() {
    let main = r#"
pub fn main() -> String {
    let c = Config(theme: "tokyo-night")
    describe(c)
}
"#;
    let src = format!("{ZDECK}\n{main}");
    assert_eq!(
        run_main(&[("main", &src)]),
        V::s(&ALL_DEFAULTS.replacen("default", "tokyo-night", 1))
    );
}

#[test]
fn rich_defaults_resolve_in_the_record_module_from_an_importer() {
    // `Plugins`, `Kind`, and `DEFAULT_PORT` are resolved in `zdeck`, not in `main`, even
    // though `main` declares unrelated items with the same names.
    let main = r#"
import zdeck

const DEFAULT_PORT = 1
record Plugins { other: Int }
enum Kind { Other }

pub fn main() -> String {
    zdeck.describe(zdeck.Config(theme: "tokyo-night"))
}
"#;
    assert_eq!(
        run_main(&[("main", main), ("zdeck", ZDECK)]),
        V::s(&ALL_DEFAULTS.replacen("default", "tokyo-night", 1))
    );
}

#[test]
fn zero_argument_constructor_uses_every_default() {
    let main = r"
import zdeck

pub fn main() -> String {
    zdeck.describe(zdeck.Config())
}
";
    assert_eq!(
        run_main(&[("main", main), ("zdeck", ZDECK)]),
        V::s(ALL_DEFAULTS)
    );
    let local = format!("{ZDECK}\npub fn main() -> String {{ describe(Config()) }}\n");
    assert_eq!(run_main(&[("main", &local)]), V::s(ALL_DEFAULTS));
}

#[test]
fn explicit_fields_override_rich_defaults() {
    let main = r#"
import zdeck

pub fn main() -> String {
    let c = zdeck.Config(
        plugins: zdeck.Plugins(allow_env: ["A", "B"]),
        title: Some("t"),
        kind: zdeck.Kind::Text,
        env: ["A", "B", "C"],
    )
    let three = if c.env.len() == 3 { "three" } else { "other" }
    f"{c.plugins.allow_env.len()}|{c.plugins.network}|{three}|{zdeck.describe(c)}"
}
"#;
    let out = run_main(&[("main", main), ("zdeck", ZDECK)]);
    let V::Str(out) = out else { panic!() };
    assert!(out.starts_with("2|false|three|default|t|hi|3:A|"), "{out}");
    assert!(out.contains("|text|"), "{out}");
}

#[test]
fn every_construction_gets_a_fresh_default_value() {
    let main = r#"
record Bag { items: List<String> = [] }

pub fn main() -> Int {
    let mut a = Bag()
    a.items.push("x")
    a.items.push("y")
    let b = Bag()
    a.items.len() * 10 + b.items.len()
}
"#;
    assert_eq!(run_main(&[("main", main)]), V::Int(20));
}

#[test]
fn explicit_side_effects_keep_source_order_around_defaults() {
    // `log` reports evaluation order; explicit fields evaluate in source order before any
    // allocating default, even when written out of declaration order.
    let main = r#"
extern fn log(s: String) -> Int

record R {
    a: Int,
    tags: List<String> = ["t"],
    b: Int,
    c: Int = 3,
}

pub fn main() -> Int {
    let r = R(b: log("b"), a: log("a"))
    r.a * 100 + r.b * 10 + r.tags.len()
}
"#;
    let program = compile(&[("main", main)]);
    let mut calls: Vec<String> = Vec::new();
    let mut host = |name: &str, args: Vec<V>| -> Result<V, String> {
        assert_eq!(name, "log");
        let V::Str(s) = &args[0] else { panic!() };
        calls.push(s.clone());
        Ok(V::Int(i64::try_from(calls.len()).unwrap()))
    };
    let out = common::run_with(&program, "main", vec![], &mut host).unwrap();
    assert_eq!(calls, vec!["b", "a"]);
    assert_eq!(out, V::Int(2 * 100 + 10 + 1));
}

#[test]
fn defaults_typecheck_against_the_field_type() {
    // An empty list or map takes its element types from the field.
    let ok = r"
record R {
    xs: List<List<Int>> = [[]],
    m: Map<Int, List<String>> = [1: []],
    o: Option<List<Int>> = Some([]),
}
pub fn main() -> Int { R().xs.len() + R().m.len() }
";
    assert_eq!(run_main(&[("main", ok)]), V::Int(2));

    for (src, code) in [
        ("record R { port: Int = [] }", "E0200"),
        ("record R { port: Int = \"x\" }", "E0200"),
        ("record R { tags: List<String> = [1] }", "E0200"),
        ("record R { o: Option<Int> = Some(\"x\") }", "E0200"),
        ("record R { f: Float = 1.0 / 0.0 }", "E0034"),
        ("enum K { A }\nrecord R { k: K = K::B }", "E0203"),
        ("record R { x: Int = UNKNOWN }", "E0034"),
    ] {
        let main = format!("{src}\npub fn main() {{}}\n");
        assert_eq!(codes(&[("main", &main)]), vec![code], "{src}");
    }
}

#[test]
fn impure_defaults_are_rejected() {
    for src in [
        "fn make() -> Int { 1 }\nrecord R { x: Int = make() }",
        "extern fn host() -> Int\nrecord R { x: Int = host() }",
        "record R { x: Int = 1 + 2 }",
        "record R { x: Int = unknown_var }",
        "record R { xs: List<Int> = [1].map(|x| x) }",
        "record R { x: Int = if true { 1 } else { 2 } }",
        "record R { x: Int = { 1 } }",
        "record R { xs: List<Int> = [1, 2] }\nrecord S { x: Int = R().xs[0] }",
        "record R { s: String = f\"{1}\" }",
        "record R { n: Int = 1 }\nrecord S { r: R = R(..R(), n: 2) }",
        "fn f() -> Int { 1 }\nrecord R { o: Option<Int> = Some(f()) }",
        "record Inner { a: Int }\nrecord R { i: Inner = Inner(a: 1 + 1) }",
    ] {
        let main = format!("{src}\npub fn main() {{}}\n");
        let Err(diags) = try_compile(&[("main", &main)]) else {
            panic!("expected diagnostics for {src}");
        };
        let found: Vec<&str> = diags.iter().map(|d| d.code).collect();
        assert_eq!(found, vec!["E0034"], "{src}: {diags:#?}");
        assert!(
            diags[0]
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("record field default")),
            "{src}: {diags:#?}"
        );
    }
}

#[test]
fn defaults_report_once_at_the_declaration() {
    // A bad default is reported once, at the record, however many sites omit the field.
    let main = r"
record R { x: Int = 1 + 2 }
pub fn a() -> R { R() }
pub fn b() -> R { R() }
pub fn main() {}
";
    assert_eq!(codes(&[("main", main)]), vec!["E0034"]);
}

#[test]
fn nested_record_constructors_need_every_field_or_a_default() {
    let main = r"
record Inner { a: Int, b: Int = 2 }
record R { i: Inner = Inner() }
pub fn main() {}
";
    assert_eq!(codes(&[("main", main)]), vec!["E0206"]);
}

#[test]
fn recursive_records_with_defaults_do_not_loop() {
    // Productive recursive types whose defaults themselves form a cycle are rejected with E0110.
    let cyclic_default = r"
record A { b: Option<B> = Some(B()) }
record B { a: A = A() }
pub fn main() {}
";
    let found = codes(&[("main", cyclic_default)]);
    assert!(found.iter().all(|c| c == "E0110"), "{found:?}");
    assert_ne!(found.len(), 0);

    // Productive recursive records with finite defaults compile cleanly.
    let finite_default = r"
record Node {
    value: Int = 0,
    next: Option<Node> = None,
    children: List<Node> = [],
}
pub fn main() {}
";
    let _ = compile(&[("main", finite_default)]);
}

#[test]
fn private_const_of_another_module_is_rejected_in_a_default() {
    let main = r"
import defs
record R { port: Int = defs.PORT }
pub fn main() {}
";
    assert_eq!(
        codes(&[("main", main), ("defs", "const PORT = 1\n")]),
        vec!["E0102"]
    );
    let ok = r"
import defs
record R { port: Int = defs.PORT }
pub fn main() -> Int { R().port }
";
    assert_eq!(
        run_main(&[("main", ok), ("defs", "pub const PORT = 7\n")]),
        V::Int(7)
    );
}

// ----- `expect pub` interface contracts ------------------------------------------------------

const IFACE: &str = r"
pub record Context { cwd: String }
pub record Candidate { label: String }

pub extern fn git_branches(cwd: String) -> List<String>

/// Completion entry point.
expect pub fn complete(ctx: Context) -> List<Candidate>
expect pub fn init()
expect pub const COMMANDS?: List<String>
expect pub const NAME: String
";

/// `text` with every contract line (and its doc comment) blanked, keeping every offset.
fn blank_contracts(text: &str) -> String {
    text.split('\n')
        .map(|l| {
            if l.starts_with("expect ") || l.starts_with("///") {
                " ".repeat(l.len())
            } else {
                l.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn expect_items_emit_no_code_and_do_not_block_importers() {
    let plugin = r#"
import zdeck

pub const NAME = "demo"

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    [zdeck.Candidate(label: ctx.cwd)]
}

pub fn main() -> Int { 1 }
"#;
    let with = compile(&[("main", plugin), ("zdeck", IFACE)]);
    let without = compile(&[("main", plugin), ("zdeck", &blank_contracts(IFACE))]);
    assert_eq!(encode(&with), encode(&without));
    assert_eq!(run(&with, "main", vec![]).unwrap(), V::Int(1));
}

#[test]
fn expect_items_in_the_root_module_emit_no_code() {
    let with = compile(&[("main", &format!("{IFACE}\npub fn main() -> Int {{ 1 }}\n"))]);
    let plain = blank_contracts(IFACE);
    let without = compile(&[("main", &format!("{plain}\npub fn main() -> Int {{ 1 }}\n"))]);
    assert_eq!(encode(&with), encode(&without));
}

#[test]
fn expect_contract_errors() {
    for (src, code) in [
        ("expect pub fn f(x: Missing)", "E0103"),
        ("expect pub fn f() -> Missing", "E0103"),
        ("expect pub const X: Missing", "E0103"),
        ("expect pub const X: Map<String, Int>", "E0034"),
        ("expect pub const X: List<Int>", "E0034"),
        ("expect pub const X: Option<String>", "E0034"),
        ("record R {}\nexpect pub const X: R", "E0034"),
        ("expect pub fn f()\nexpect pub fn f(x: Int)", "E0104"),
        ("expect pub const X: Int\nexpect pub const X?: Int", "E0104"),
    ] {
        let main = format!("{src}\npub fn main() {{}}\n");
        assert_eq!(codes(&[("main", &main)]), vec![code], "{src}");
    }
    // Contract names live apart from the module namespace and from each other.
    let ok = "expect pub fn main()\nexpect pub const main: Int\npub fn main() {}\n";
    compile(&[("main", ok)]);
    // Every allowed public-const type, including through an alias.
    let ok = "type Names = List<String>\n\
              expect pub const A: Unit\nexpect pub const B: Bool\nexpect pub const C: Int\n\
              expect pub const D: Float\nexpect pub const E: String\nexpect pub const F?: Names\n\
              pub fn main() {}\n";
    compile(&[("main", ok)]);
}

#[test]
fn expect_is_still_an_ordinary_name() {
    let main = r#"
fn expect(x: Int) -> Int { x + 1 }

pub fn main() -> Int {
    let o: Option<Int> = Some(40)
    let n = o.expect("present")
    n + expect(1)
}
"#;
    assert_eq!(run_main(&[("main", main)]), V::Int(42));
}

// ----- editor analysis --------------------------------------------------------------------

fn analyze_text(mods: &[(&str, &str)]) -> morrow_compiler::Analysis {
    let mut set = SourceSet::new();
    for (name, text) in mods {
        set.add(*name, *text).unwrap();
    }
    morrow_compiler::analyze(&set, "main", &CompileOptions::default())
}

#[test]
fn analysis_exposes_validated_expect_contracts() {
    let main = "import zdeck\npub fn main() {}\n";
    let iface =
        format!("{IFACE}expect pub const BAD: Map<String, Int>\nexpect pub fn broken(x: Nope)\n");
    let analysis = analyze_text(&[("main", main), ("zdeck", &iface)]);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, vec!["E0034", "E0103"]);
    let zdeck = analysis.module_named("zdeck").unwrap();

    let names: Vec<&str> = zdeck
        .expect_exports
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(names, vec!["complete", "init"]);
    let complete = &zdeck.expect_exports[0];
    assert_eq!(complete.doc.as_deref(), Some("Completion entry point."));
    assert_eq!(complete.params.len(), 1);
    assert_eq!(complete.params[0].0, "ctx");
    let ctx = &complete.params[0].1;
    assert_eq!(ctx.display_with(&analysis.types), "zdeck.Context");
    assert_eq!(
        complete.ret.display_with(&analysis.types),
        "List<zdeck.Candidate>"
    );
    assert_eq!(complete.sig().params, vec![ctx.clone()]);
    let init = &zdeck.expect_exports[1];
    assert_eq!(init.params.len(), 0);
    assert_eq!(init.ret, morrow_core::TypeRef::Unit);
    assert_eq!(init.doc, None);

    let consts: Vec<(&str, bool, String)> = zdeck
        .expect_consts
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.optional,
                c.ty.display_with(&analysis.types),
            )
        })
        .collect();
    assert_eq!(
        consts,
        vec![
            ("COMMANDS", true, String::from("List<String>")),
            ("NAME", false, String::from("String")),
        ]
    );

    // The analysis type table matches the compiled program's (ids are interchangeable).
    let program = compile(&[("main", main), ("zdeck", IFACE)]);
    assert_eq!(
        analyze_text(&[("main", main), ("zdeck", IFACE)]).types,
        program.types
    );

    // Contracts show up as symbols, and types in their signatures resolve for go-to-def.
    let kinds: Vec<(SymbolKind, &str)> = zdeck
        .symbols
        .iter()
        .filter(|s| matches!(s.kind, SymbolKind::ExpectFn | SymbolKind::ExpectConst))
        .map(|s| (s.kind, s.detail.as_str()))
        .collect();
    assert!(kinds.contains(&(
        SymbolKind::ExpectFn,
        "expect pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate>"
    )));
    assert!(kinds.contains(&(
        SymbolKind::ExpectConst,
        "expect pub const COMMANDS?: List<String>"
    )));
    assert!(
        zdeck
            .refs
            .iter()
            .any(|r| r.target_name == "Candidate" && r.kind == SymbolKind::Record)
    );
}

#[test]
fn analysis_indexes_references_inside_field_defaults() {
    let main = r"
enum Kind { Text, Branch }
record Plugins { on: Bool = false }
const PORT = 1
record Config {
    kind: Kind = Kind::Branch,
    plugins: Plugins = Plugins(),
    port: Int = PORT,
}
pub fn main() -> Int { Config().port }
";
    let analysis = analyze_text(&[("main", main)]);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:#?}",
        analysis.diagnostics
    );
    let m = analysis.module_named("main").unwrap();
    for target in ["Kind", "Plugins", "PORT", "Branch"] {
        assert!(
            m.refs.iter().any(|r| r.target_name == target),
            "no reference to {target}: {:#?}",
            m.refs
        );
    }
    // Each default is checked once, so a bad default reports once in analysis too.
    let bad = analyze_text(&[(
        "main",
        "record R { x: Int = 1 + 2 }\npub fn a() -> R { R() }\n",
    )]);
    let codes: Vec<&str> = bad.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, vec!["E0034"]);
}
