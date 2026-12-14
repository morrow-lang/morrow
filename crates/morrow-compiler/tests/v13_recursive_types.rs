//! Focused tests for Morrow 1.3 finite recursive type graph analysis.
//!
//! Covers productive nominal recursion, unproductive cycle rejection (`E0110`), alias cycle
//! rejection, `E0111` depth preservation, v1.x empty-enum compatibility, bytecode
//! encode/decode round-trips, and deterministic linear scaling on large graphs.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

use std::fmt::Write as _;

use morrow_bytecode::{decode, encode, validate};
use morrow_compiler::{CompileOptions, compile_sources_with_options};
use morrow_core::{CompileLimits, Diagnostic, SourceSet};

fn compile_source(modules: &[(&str, &str)]) -> Result<morrow_bytecode::Program, Vec<Diagnostic>> {
    let mut sources = SourceSet::new();
    for (name, text) in modules {
        sources.add(*name, *text).unwrap();
    }
    compile_sources_with_options(
        &sources,
        "main",
        &CompileOptions {
            limits: CompileLimits::default(),
            include_tests: false,
        },
    )
}

fn assert_compiles_and_roundtrips(modules: &[(&str, &str)]) {
    let program = compile_source(modules).unwrap_or_else(|diags| panic!("{diags:#?}"));
    validate(&program).unwrap();
    let bytes = encode(&program);
    let decoded = decode(&bytes).unwrap();
    assert_eq!(encode(&decoded), bytes);
}

fn expect_codes(src: &str, expected: &[&str]) -> Vec<Diagnostic> {
    let diags = compile_source(&[("main", src)]).expect_err("expected compilation error");
    let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
    assert_eq!(codes, expected, "{diags:#?}");
    diags
}

#[test]
fn productive_nominal_recursion_compiles_and_decodes() {
    let src = r"
record Linked {
    value: Int,
    next: Option<Linked>,
}

record Tree {
    label: String,
    children: List<Tree>,
}

record Dict {
    by_name: Map<String, Dict>,
    by_id: Map<Int, Dict>,
}

enum Expr {
    Lit(Int),
    Add(Expr, Expr),
}

enum OnlyList {
    Items(List<OnlyList>),
}

enum OnlyOpt {
    Maybe(Option<OnlyOpt>),
}

enum OnlyMap {
    Entries(Map<String, OnlyMap>),
}

record TryOk {
    step: Result<TryOk, String>,
}

record TryErr {
    step: Result<Int, TryErr>,
}

record NestedRes {
    step: Result<NestedRes, Result<NestedRes, Bool>>,
}

type LinkedOpt = Option<Linked>

record ViaAlias {
    head: LinkedOpt,
    more: List<ViaAlias>,
}

pub fn ok() -> Int {
    0
}
";
    assert_compiles_and_roundtrips(&[("main", src)]);
}

#[test]
fn mutual_and_indirect_productive_cycles_compile_and_decode() {
    let src = r"
enum Stmt {
    Nop,
    Block(Block),
}

record Block {
    first: Stmt,
    rest: List<Stmt>,
}

record Outer {
    inner: Inner,
}

record Inner {
    back: Option<Outer>,
}

record A {
    r: Result<B, Leaf>,
}

record B {
    a: A,
}

record Leaf {
    x: Int,
}

record MapA {
    b: EnumB,
}

enum EnumB {
    Step(List<MapC>),
}

record MapC {
    entries: Map<Int, MapA>,
}

pub fn ok() -> Int {
    0
}
";
    assert_compiles_and_roundtrips(&[("main", src)]);
}

#[test]
fn recursive_types_are_usable_across_modules() {
    assert_compiles_and_roundtrips(&[
        (
            "types",
            "pub record Node {\n    value: Int,\n    next: Option<Node>,\n}\n",
        ),
        (
            "main",
            "import types\n\npub fn make() -> types.Node {\n    types.Node(value: 1, next: None)\n}\n",
        ),
    ]);
}

#[test]
fn legacy_acyclic_empty_enum_remains_valid() {
    let src = r"
enum Empty {}

record Wrap {
    e: Empty,
}

record WithList {
    xs: List<Empty>,
}

pub fn ok() -> Int {
    0
}
";
    assert_compiles_and_roundtrips(&[("main", src)]);
}

#[test]
fn unproductive_direct_and_mutual_cycles_report_precise_e0110() {
    let diags = expect_codes("record Loop {\n    self_ref: Loop,\n}\n", &["E0110"]);
    assert!(
        diags[0]
            .message
            .contains("recursive record `Loop` has no finite value"),
        "{diags:#?}"
    );

    let diags = expect_codes("enum Inf {\n    Next(Inf),\n}\n", &["E0110"]);
    assert!(
        diags[0]
            .message
            .contains("recursive enum `Inf` has no finite value"),
        "{diags:#?}"
    );

    let diags = expect_codes(
        "record A {\n    b: B,\n}\nrecord B {\n    a: A,\n}\n",
        &["E0110", "E0110"],
    );
    assert!(
        diags[0].message.contains("`A`") && diags[0].message.contains("`B`"),
        "{diags:#?}"
    );
    assert!(
        diags[1].message.contains("`B`") && diags[1].message.contains("`A`"),
        "{diags:#?}"
    );

    let _ = expect_codes(
        "enum A {\n    Wrap(B),\n}\nrecord B {\n    a: A,\n}\n",
        &["E0110", "E0110"],
    );

    let _ = expect_codes(
        "record Mixed {\n    opt: Option<Mixed>,\n    req: Mixed,\n}\n",
        &["E0110"],
    );

    let _ = expect_codes(
        "record BothSides {\n    r: Result<BothSides, BothSides>,\n}\n",
        &["E0110"],
    );

    let _ = expect_codes(
        "record A {\n    r: Result<B, C>,\n}\nrecord B {\n    a: A,\n}\nrecord C {\n    b: B,\n}\n",
        &["E0110", "E0110", "E0110"],
    );

    let _ = expect_codes(
        "type Alias = Loop\nrecord Loop {\n    x: Alias,\n}\n",
        &["E0110"],
    );
}

#[test]
fn empty_enum_cannot_make_a_cycle_productive() {
    let diags = expect_codes(
        "enum Never {}\nenum Dead {\n    Loop(Dead),\n    Stop(Never),\n}\n",
        &["E0110"],
    );
    assert!(diags[0].message.contains("`Dead`"), "{diags:#?}");

    let diags = expect_codes(
        "enum Never {}\nrecord Dead {\n    r: Result<Dead, Never>,\n}\n",
        &["E0110"],
    );
    assert!(diags[0].message.contains("`Dead`"), "{diags:#?}");
}

#[test]
fn partial_scc_and_acyclic_wrappers_blame_only_unproductive_types() {
    // Only `Bad` is uninhabited; `Good` has a finite `Leaf` variant.
    let diags = expect_codes(
        "enum Good {\n    Leaf,\n    Node(Bad),\n}\nrecord Bad {\n    g: Good,\n    self_ref: Bad,\n}\n",
        &["E0110"],
    );
    assert!(diags[0].message.contains("`Bad`"), "{diags:#?}");

    // `Wrap` is acyclic and should not receive a spurious cycle error for referencing `Bad`.
    let diags = expect_codes(
        "record Bad {\n    x: Bad,\n}\nrecord Wrap {\n    b: Bad,\n}\n",
        &["E0110"],
    );
    assert!(diags[0].message.contains("`Bad`"), "{diags:#?}");
}

#[test]
fn alias_cycles_remain_rejected_even_through_containers() {
    for src in [
        "type A = A\n",
        "type A = B\ntype B = A\n",
        "type A = Option<A>\n",
        "type A = List<A>\n",
        "type A = Map<String, A>\n",
        "type A = Result<A, Int>\n",
    ] {
        let diags = expect_codes(src, &["E0110"]);
        assert!(diags[0].message.contains("expands to itself"), "{diags:#?}");
    }
}

#[test]
fn depth_limits_are_preserved_for_acyclic_and_recursive_types() {
    // Acyclic chain of 33 records: R0 -> R1 -> ... -> R32 -> Int (depth 34 > 32).
    let mut acyclic_chain = String::new();
    for i in 0..33 {
        if i + 1 < 33 {
            let _ = writeln!(acyclic_chain, "record R{i} {{ next: R{} }}", i + 1);
        } else {
            let _ = writeln!(acyclic_chain, "record R{i} {{ value: Int }}");
        }
    }
    let diags = compile_source(&[("main", &acyclic_chain)]).expect_err("expected E0111");
    assert!(diags.iter().all(|d| d.code == "E0111"), "{diags:#?}");
    assert_ne!(diags.len(), 0);

    // Function signature nesting List^31<Node> (syntactic depth 32) is accepted,
    // while List^32<Node> (syntactic depth 33) is rejected with E0111 before codegen.
    let mut ok_sig = String::from("Node");
    for _ in 0..31 {
        ok_sig = format!("List<{ok_sig}>");
    }
    let ok_src = format!(
        "record Node {{\n    next: Option<Node>,\n}}\nfn accept(x: {ok_sig}) {{}}\npub fn main() -> Int {{ 0 }}\n"
    );
    assert_compiles_and_roundtrips(&[("main", &ok_src)]);

    let too_deep_sig = format!("List<{ok_sig}>");
    let bad_src =
        format!("record Node {{\n    next: Option<Node>,\n}}\nfn reject(x: {too_deep_sig}) {{}}\n");
    let _ = expect_codes(&bad_src, &["E0111"]);

    // Recursive record whose own field nests too deeply (List^31<Node> inside Node -> depth 33).
    let bad_field = format!("record Node {{\n    next: {ok_sig},\n}}\n");
    let _ = expect_codes(&bad_field, &["E0111"]);

    // List^30<Node> inside Node has declaration depth 32 -> accepted.
    let mut ok_field = String::from("Node");
    for _ in 0..30 {
        ok_field = format!("List<{ok_field}>");
    }
    let ok_rec =
        format!("record Node {{\n    next: {ok_field},\n}}\npub fn main() -> Int {{ 0 }}\n");
    assert_compiles_and_roundtrips(&[("main", &ok_rec)]);
}

#[test]
fn large_diamond_and_cyclic_type_graphs_finish_linearly() {
    // 300-node acyclic diamond: D_i has two fields pointing to D_{i+1}.
    let mut diamond = String::new();
    for i in 0..300 {
        if i + 1 < 300 {
            let _ = writeln!(diamond, "record D{i} {{ l: D{}, r: D{} }}", i + 1, i + 1);
        } else {
            let _ = writeln!(diamond, "record D{i} {{ v: Int }}");
        }
    }
    let diags = compile_source(&[("main", &diamond)]).expect_err("expected E0111");
    assert!(diags.iter().all(|d| d.code == "E0111"), "{diags:#?}");

    // 200-node productive cycle: C0 -> C1 -> ... -> C199 -> Option<C0>.
    let mut productive_ring = String::new();
    for i in 0..200 {
        if i + 1 < 200 {
            let _ = writeln!(productive_ring, "record C{i} {{ next: C{} }}", i + 1);
        } else {
            let _ = writeln!(productive_ring, "record C{i} {{ head: Option<C0> }}");
        }
    }
    productive_ring.push_str("pub fn main() -> Int { 0 }\n");
    assert_compiles_and_roundtrips(&[("main", &productive_ring)]);

    // 200-node unproductive cycle: U0 -> U1 -> ... -> U199 -> U0.
    let mut bad_ring = String::new();
    for i in 0..200 {
        let next = (i + 1) % 200;
        let _ = writeln!(bad_ring, "record U{i} {{ next: U{next} }}");
    }
    let diags = compile_source(&[("main", &bad_ring)]).expect_err("expected E0110");
    assert!(diags.iter().all(|d| d.code == "E0110"), "{diags:#?}");
    assert_ne!(diags.len(), 0);
}
