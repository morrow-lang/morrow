//! Refined map keys, refined annotations in generic functions and `impl` methods,
//! and bounded generated internal validators for recursive refined types.

// Test-only code: assertions, panics, and direct indexing are intended.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::as_conversions,
    clippy::string_slice,
    clippy::type_complexity,
    clippy::panic_in_result_fn
)]

mod common;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use common::{V, run, run_func, run_with, verify};
use morrow_bytecode::{Program, decode, encode};
use morrow_compiler::{CompileOptions, compile_sources_with_options};
use morrow_core::{Diagnostic, SourceSet, TypeRef};

const DEFS: &str = r"
type Positive = Int where self > 0
type Percent = Int where self >= 0 && self <= 100
type Port = Positive where self < 65536
type NonEmpty = String where !self.is_empty()
";

fn try_compile_with(
    mods: &[(&str, &str)],
    include_tests: bool,
) -> Result<Program, Vec<Diagnostic>> {
    let mut set = SourceSet::new();
    for (name, text) in mods {
        set.add(*name, *text).unwrap();
    }
    let options = CompileOptions {
        include_tests,
        ..CompileOptions::default()
    };
    compile_sources_with_options(&set, "main", &options)
}

#[track_caller]
fn compile_with(mods: &[(&str, &str)], include_tests: bool) -> Program {
    match try_compile_with(mods, include_tests) {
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
fn compile(text: &str) -> Program {
    compile_with(&[("main", text)], false)
}

#[track_caller]
fn errors_in(mods: &[(&str, &str)]) -> Vec<Diagnostic> {
    match try_compile_with(mods, true) {
        Ok(_) => panic!("expected diagnostics"),
        Err(diags) => diags,
    }
}

#[track_caller]
fn error(text: &str, code: &str) -> Diagnostic {
    let diags = errors_in(&[("main", text)]);
    diags
        .iter()
        .find(|d| d.code == code)
        .cloned()
        .unwrap_or_else(|| panic!("no {code} in {diags:#?}"))
}

fn no_host(name: &str, _args: Vec<V>) -> Result<V, String> {
    panic!("unexpected host call {name}")
}

fn trapped(result: &Result<V, String>) -> bool {
    matches!(result, Err(kind) if kind == "AssertionFailed")
}

fn test_fn(program: &Program, name: &str) -> u32 {
    program
        .tests
        .iter()
        .find(|t| t.name == name)
        .unwrap()
        .func_idx
}

// ----- 1. Sound refined map keys -------------------------------------------------------------

#[test]
fn refined_map_keys_prove_through_literals_loops_mutations_and_builtins() {
    let src = format!(
        r#"{DEFS}
type Routes = Map<NonEmpty, Port>
type PortNames = Map<Port, NonEmpty>
record Service {{
    routes: Routes = ["http": 80],
    by_port: PortNames = [:],
}}
enum Table {{
    Named(Routes),
    ByPort(PortNames),
}}
fn take_port(p: Port) -> Int {{ p }}
fn take_key(k: NonEmpty) -> String {{ k }}

pub fn keys_and_values(r: Routes) -> Int {{
    let ks: List<NonEmpty> = r.keys()
    let vs: List<Port> = r.values()
    let mut sum = 0
    for k, v in r {{
        let _ = take_key(k)
        sum += take_port(v)
    }}
    ks.len() + vs.len() + sum
}}

pub fn mutate_valid(r: Routes, k: Int) -> Routes {{
    let mut m: Routes = r
    m["https"] = 443
    let _ = m.insert("ssh", 22)
    let _ = m.remove("")
    let mut counts: Map<Port, Int> = [80: 1]
    if counts.contains_key(k) {{
        counts[k] += 1
    }}
    let merged: Routes = m.merge(["dns": 53])
    let empty_merge: Routes = merged.merge([:])
    empty_merge
}}

pub fn group_ports(xs: List<Port>) -> Map<Port, List<Port>> {{
    xs.group_by(|p| p)
}}

pub fn service_access(s: Service, t: Table) -> NonEmpty {{
    let mut svc = s
    svc.routes["api"] = 8080
    let _ = svc.by_port.insert(8080, "api")
    match t {{
        Table::Named(m) => m.keys()[0],
        Table::ByPort(m) => m.values()[0],
    }}
}}
"#
    );
    let program = compile(&src);
    let good = V::Map(vec![(V::s("http"), V::Int(80)), (V::s("ssh"), V::Int(22))]);
    assert_eq!(
        run(&program, "keys_and_values", vec![good.clone()]),
        Ok(V::Int(106))
    );
    // Invalid key at host boundary traps before body runs.
    let bad_key = V::Map(vec![(V::s(""), V::Int(80))]);
    assert!(trapped(&run(&program, "keys_and_values", vec![bad_key])));
    // Invalid value at host boundary traps too.
    let bad_val = V::Map(vec![(V::s("http"), V::Int(0))]);
    assert!(trapped(&run(&program, "keys_and_values", vec![bad_val])));
    assert_eq!(
        run(&program, "mutate_valid", vec![good, V::Int(80)]),
        Ok(V::Map(vec![
            (V::s("dns"), V::Int(53)),
            (V::s("http"), V::Int(80)),
            (V::s("https"), V::Int(443)),
            (V::s("ssh"), V::Int(22)),
        ]))
    );
}

#[test]
fn refined_map_key_violations_are_rejected_statically() {
    for body in [
        "pub fn bad() -> Map<Positive, String> { [0: \"a\"] }",
        "pub fn bad() -> Map<NonEmpty, Port> { [\"\": 80] }",
        "pub fn bad() -> Map<NonEmpty, Port> { [\"ok\": 0] }",
        "pub fn bad(x: Int) -> Map<Positive, String> { [x: \"a\"] }",
        "pub fn bad() { let mut m: Map<Positive, String> = [:]\n m[0] = \"a\" }",
        "pub fn bad() { let mut m: Map<Positive, String> = [:]\n let _ = m.insert(0, \"a\") }",
        "pub fn bad() { let mut m: Map<NonEmpty, Port> = [:]\n m[\"\"] = 80 }",
        "pub fn bad() { let mut m: Map<NonEmpty, Port> = [:]\n let _ = m.insert(\"\", 80) }",
        "pub fn bad() { let mut m: Map<NonEmpty, Port> = [:]\n m[\"ok\"] = 0 }",
        "record S { m: Map<Positive, String> = [:] }\npub fn bad() { let mut s = S()\n s.m[0] = \"a\" }",
        "record S { m: Map<Positive, String> = [:] }\npub fn bad() { let mut s = S()\n let _ = s.m.insert(0, \"a\") }",
        "record S { m: Map<Positive, String> = [0: \"a\"] }\npub fn bad() -> Int { 0 }",
        "record S { m: Map<Positive, String> = [:] }\npub fn bad() -> S { S(..S(), m: [0: \"a\"]) }",
        "enum E { M(Map<Positive, String>) }\npub fn bad() -> E { E::M([0: \"a\"]) }",
        "pub fn bad() { let mut xs: List<Map<Positive, Int>> = [[:]]\n xs[0][0] = 1 }",
        "pub fn bad() { let mut m: Map<Positive, Map<NonEmpty, Int>> = [1: [:]]\n m[1][\"\"] = 2 }",
        "pub fn bad(m: Map<Positive, Int>, u: Map<Int, Int>) -> Map<Positive, Int> { m.merge(u) }",
        "pub fn bad(xs: List<Int>) -> Map<Positive, List<Int>> { xs.group_by(|_| 0) }",
        "pub fn bad() { let _: Map<Positive, String> = [0: \"a\"] }",
        "pub fn bad() -> Map<Positive, Int> {\n    let mut x = 1\n    let mut m: Map<Positive, Int> = [1: 10]\n    m[{ x = 0\n x }] = 20\n    m\n}",
        "pub fn bad() {\n    let mut m: Map<Positive, Int> = [1: 10]\n    m[1] = { m = [0: 1]\n 2 }\n}",
    ] {
        let src = format!("{DEFS}\n{body}");
        error(&src, "E0410");
    }
    // Extern parameter with refined map key (and `else` policy) checks keys statically.
    let ext_bad = format!(
        "{DEFS}\nextern fn send(m: Map<NonEmpty, Port>)\npub fn bad() {{ send([\"\": 80]) }}"
    );
    let diag = error(&ext_bad, "E0410");
    assert!(
        diag.notes.iter().any(|n| n.contains("`m`")),
        "expected param name `m` in extern diagnostic: {diag:#?}"
    );
    let policy = format!(
        "{DEFS}\ntype Key = String where !self.is_empty() else \"key cannot be empty\"\nextern fn send(m: Map<Key, Port>)\npub fn bad() {{ send([\"\": 80]) }}"
    );
    error(&policy, "E0412");
}

#[test]
fn refined_map_keys_enforce_extern_and_cross_module_boundaries_and_bound_dags() {
    let p = compile_with(
        &[
            ("net", "pub type Port = Int where self > 0 && self < 65536"),
            ("api", "import net\npub type Table = Map<net.Port, String>"),
            (
                "main",
                r"import api
extern fn fetch() -> api.Table
extern fn submit(t: api.Table)
pub fn read() -> api.Table { fetch() }
pub fn send(t: api.Table) { submit(t) }
",
            ),
        ],
        false,
    );
    let calls = std::cell::Cell::new(0usize);
    let mut host = |name: &str, _args: Vec<V>| -> Result<V, String> {
        calls.set(calls.get() + 1);
        if name == "fetch" {
            Ok(V::Map(vec![(V::Int(0), V::s("bad"))]))
        } else {
            Ok(V::Unit)
        }
    };
    assert!(trapped(&run_with(&p, "read", vec![], &mut host)));
    assert_eq!(calls.get(), 1);
    assert!(trapped(&run_with(
        &p,
        "send",
        vec![V::Map(vec![(V::Int(0), V::s("bad"))])],
        &mut host,
    )));
    // Host `submit` was never invoked for the invalid key.
    assert_eq!(calls.get(), 1);
    assert_eq!(
        run_with(
            &p,
            "send",
            vec![V::Map(vec![(V::Int(80), V::s("http"))])],
            &mut host,
        ),
        Ok(V::Unit)
    );
    assert_eq!(calls.get(), 2);

    // Shallow alias DAGs with refined map keys remain bounded (E0111).
    let mut dag = String::from("type K = Int where self > 0\ntype A0 = Map<K, Int>\n");
    for i in 1..=25 {
        let prev = i - 1;
        writeln!(dag, "type A{i} = Result<A{prev}, A{prev}>").unwrap();
    }
    error(&dag, "E0111");
}

// ----- 2. Refined annotations in generic functions and impl methods --------------------------

#[test]
fn generic_functions_and_impl_methods_enforce_refined_annotations_soundly() {
    let src = format!(
        r#"{DEFS}
record Box {{
    port: Port,
    ports: List<Port> = [],
}}

impl Box {{
    fn bump<T>(self, tag: T, p: Percent) -> Positive
        requires p < 100
        ensures result > p
    {{
        p + 1
    }}

    fn with_routes<T>(tag: T, routes: Map<NonEmpty, Port>) -> List<Port> {{
        routes.values()
    }}

    fn make<T>(tag: T, p: Port) -> Box {{
        Box(port: p, ports: [p])
    }}
}}

fn pick<T>(x: T, p: Percent) -> Positive {{
    p + 1
}}

fn map_values<K>(m: Map<K, Port>) -> List<Port> {{
    m.values()
}}

fn map_keys<V>(m: Map<NonEmpty, V>) -> List<NonEmpty> {{
    m.keys()
}}

fn keep_err<T>(r: Result<T, Port>) -> Result<T, Port> {{
    match r {{
        Ok(v) => Ok(v),
        Err(p) => Err(p),
    }}
}}

fn countdown<T>(tag: T, n: Positive) -> Positive {{
    if n > 1 {{
        countdown(tag, n - 1)
    }} else {{
        n
    }}
}}

pub fn main() -> Int {{
    let a: Positive = pick(1, 5)
    let b: Positive = pick("x", 99)
    let c: Positive = countdown("go", 4)
    let box1 = Box.make(true, 80)
    let d: Positive = box1.bump("tag", 10)
    let vs: List<Port> = map_values(["http": 80, "https": 443])
    let vs2: List<Port> = map_values([1: 80])
    let ks: List<NonEmpty> = map_keys(["a": 1, "b": 2])
    let rs: List<Port> = Box.with_routes(1, ["ssh": 22])
    let e: Result<String, Port> = keep_err(Err(443))
    let ep: Port = match e {{
        Ok(_) => 80,
        Err(p) => p,
    }}
    a + b + c + d + vs[0] + vs2[0] + ks.len() + rs[0] + ep
}}
"#
    );
    let program = compile(&src);
    assert_eq!(run(&program, "main", vec![]), Ok(V::Int(745)));
}

#[test]
fn generic_refined_violations_and_parametric_soundness_are_rejected() {
    let cases = [
        // Bad refined scalar argument to generic function.
        (
            "fn pick<T>(x: T, p: Percent) -> Int { p }\npub fn main() -> Int { pick(\"a\", 101) }",
            "E0410",
            Some("p"),
        ),
        // Bad refined return inside generic function body.
        (
            "fn bad<T>(x: T) -> Positive { 0 }\npub fn main() -> Int { bad(\"a\") }",
            "E0410",
            None,
        ),
        // Bad nested refined parameter in generic function.
        (
            "fn take<T>(x: T, xs: List<Port>) -> Int { xs.len() }\npub fn main() -> Int { take(1, [0]) }",
            "E0410",
            Some("xs"),
        ),
        // Bad refined map key / value in mixed generic container.
        (
            "fn vals<K>(m: Map<K, Port>) -> List<Port> { m.values() }\npub fn main() -> List<Port> { vals([\"a\": 0]) }",
            "E0410",
            Some("m"),
        ),
        (
            "fn keys<V>(m: Map<NonEmpty, V>) -> List<NonEmpty> { m.keys() }\npub fn main() -> List<NonEmpty> { keys([\"\": 1]) }",
            "E0410",
            Some("m"),
        ),
        // Bad generic impl method argument (instance and static) reports parameter name.
        (
            "record B { n: Int }\nimpl B { fn m<T>(self, x: T, p: Port) -> Int { p } }\npub fn main() -> Int { B(n: 1).m(\"a\", 0) }",
            "E0410",
            Some("p"),
        ),
        (
            "record B { n: Int }\nimpl B { fn mk<T>(x: T, p: Port) -> B { B(n: p) } }\npub fn main() -> B { B.mk(\"a\", 0) }",
            "E0410",
            Some("p"),
        ),
        // Recursive generic function violating its own refined parameter.
        (
            "fn down<T>(tag: T, n: Positive) -> Positive { if n > 1 { down(tag, n - 2) } else { n } }\npub fn main() -> Int { down(1, 5) }",
            "E0410",
            Some("n"),
        ),
        // Requires violation vs refinement violation on a generic function.
        (
            "fn bump<T>(tag: T, p: Percent) -> Positive requires p < 100 { p + 1 }\npub fn main() -> Int { bump(1, 100) }",
            "E0420",
            None,
        ),
        // Parametric erasure stays sound: generic `T` never forges a refinement.
        (
            "fn id<T>(x: T) -> T { x }\npub fn main() -> Positive { id(1) }",
            "E0410",
            None,
        ),
        (
            "fn keep<T>(r: Result<T, Port>) -> Result<T, Port> { r }\npub fn main() -> Result<Port, Port> { keep(Ok(0)) }",
            "E0410",
            None,
        ),
        // Calling a generic function with nested refined params inside a predicate is E0413.
        (
            "pure fn check<T>(x: T, xs: List<Positive>) -> Bool { true }\npub fn main() requires check(1, [0]) {}",
            "E0413",
            None,
        ),
    ];
    for (body, code, expected_param) in cases {
        let src = format!("{DEFS}\n{body}");
        let diag = error(&src, code);
        if let Some(param) = expected_param {
            let text = format!("{} {:?}", diag.message, diag.notes);
            assert!(
                text.contains(param),
                "expected param `{param}` in diagnostic for:\n{body}\ngot {diag:#?}"
            );
        }
    }
}

#[test]
fn generic_type_param_shadowing_refined_alias_and_cross_module_generics_are_sound() {
    // Type parameter `Port` shadows refined alias `Port` without applying `Int`'s predicate to `String`.
    let shadow = r#"
type Port = Int where self > 0 && self < 65536
type OuterPort = Port
fn id<Port>(x: Port, real: OuterPort) -> Port {
    let y: Port = x
    let _: OuterPort = real
    y
}
pub fn main() -> String {
    id("hello", 80)
}
"#;
    let p = compile(shadow);
    assert_eq!(run(&p, "main", vec![]), Ok(V::s("hello")));

    // `OuterPort` still refers to the module's refined `Port`, not the shadowing type parameter.
    let bad_shadow = r#"
type Port = Int where self > 0 && self < 65536
type OuterPort = Port
fn id<Port>(x: Port, real: OuterPort) -> Port { x }
pub fn main() -> String { id("hello", 0) }
"#;
    error(bad_shadow, "E0410");

    // Cross-module generic function using a private refined alias in its own module.
    let mods = [
        (
            "lib",
            "type Port = Int where self > 0 && self < 65536\npub fn check<T>(x: T, p: Port) -> Port { p }",
        ),
        (
            "main",
            "import lib\npub fn ok() -> Int { lib.check(\"x\", 443) }",
        ),
    ];
    let p = compile_with(&mods, false);
    assert_eq!(run(&p, "ok", vec![]), Ok(V::Int(443)));

    let bad_mods = [
        (
            "lib",
            "type Port = Int where self > 0 && self < 65536\npub fn check<T>(x: T, p: Port) -> Port { p }",
        ),
        (
            "main",
            "import lib\npub fn bad() -> Int { lib.check(\"x\", 0) }",
        ),
    ];
    let diags = errors_in(&bad_mods);
    assert!(diags.iter().any(|d| d.code == "E0410"), "{diags:#?}");
}

// ----- 3. Bounded generated internal validators for recursive refined types ------------------

#[test]
fn recursive_records_enums_and_mutual_cycles_validate_at_every_boundary() {
    let src = format!(
        r#"{DEFS}
record Node {{
    n: Positive,
    left: Option<Node> = None,
    right: Option<Node> = None,
    routes: Map<NonEmpty, Node> = [:],
}}

enum Expr {{
    Lit(Positive),
    Neg(Expr),
    Pair(Expr, Expr),
    Sub(Tree),
}}

record Tree {{
    root: Expr,
    ports: List<Port> = [],
}}

record Envelope {{
    tree: Tree,
    tag: NonEmpty,
}}

extern fn load_node() -> Node
extern fn send_node(node: Node)

pub pure fn check_node(node: Node) -> Int {{ node.n }}
pub pure fn check_expr(e: Expr) -> Bool {{ true }}
pub pure fn check_envelope(env: Envelope) -> Int {{ env.tree.ports.len() }}
pub fn relay_load() -> Int {{ load_node().n }}
pub fn relay_send(node: Node) {{ send_node(node) }}

test "valid trees"(node: Node) {{
    assert(node.n > 0)
}}
"#
    );
    let program = compile_with(&[("main", &src)], true);
    // Type IDs: Node = 2, Expr = 3, Tree = 4, Envelope = 5.
    let leaf = |n: i64| V::Rec(2, vec![V::Int(n), V::none(), V::none(), V::Map(vec![])]);
    let branch = |n: i64, left: V, right: V, routes: Vec<(V, V)>| {
        V::Rec(2, vec![V::Int(n), V::some(left), right, V::Map(routes)])
    };

    let valid_node = branch(
        1,
        branch(2, leaf(3), V::some(leaf(4)), vec![(V::s("a"), leaf(5))]),
        V::none(),
        vec![(V::s("root"), leaf(6))],
    );
    assert_eq!(
        run(&program, "check_node", vec![valid_node.clone()]),
        Ok(V::Int(1))
    );
    // Invalid leaf deep in left/right branch traps.
    let bad_leaf = branch(1, branch(2, leaf(0), V::none(), vec![]), V::none(), vec![]);
    assert!(trapped(&run(
        &program,
        "check_node",
        vec![bad_leaf.clone()]
    )));
    // Invalid map key deep inside recursive record traps.
    let bad_map_key = branch(1, leaf(2), V::none(), vec![(V::s(""), leaf(3))]);
    assert!(trapped(&run(&program, "check_node", vec![bad_map_key])));
    // Invalid child inside map value deep in recursive record traps.
    let bad_map_val = branch(1, leaf(2), V::none(), vec![(V::s("ok"), leaf(0))]);
    assert!(trapped(&run(&program, "check_node", vec![bad_map_val])));

    // Mutually recursive record + enum wrapped in a non-cyclic Envelope.
    let lit = |n: i64| V::Var(3, 0, vec![V::Int(n)]);
    let neg = |e: V| V::Var(3, 1, vec![e]);
    let sub = |t: V| V::Var(3, 3, vec![t]);
    let tree = |e: V, ports: Vec<V>| V::Rec(4, vec![e, V::List(ports)]);
    let env = |t: V, tag: &str| V::Rec(5, vec![t, V::s(tag)]);

    let good_env = env(
        tree(neg(sub(tree(lit(7), vec![V::Int(80)]))), vec![V::Int(443)]),
        "ok",
    );
    assert_eq!(
        run(&program, "check_envelope", vec![good_env]),
        Ok(V::Int(1))
    );

    let bad_deep_lit = env(
        tree(neg(sub(tree(lit(0), vec![V::Int(80)]))), vec![V::Int(443)]),
        "ok",
    );
    assert!(trapped(&run(
        &program,
        "check_envelope",
        vec![bad_deep_lit]
    )));

    let bad_deep_port = env(
        tree(neg(sub(tree(lit(7), vec![V::Int(0)]))), vec![V::Int(443)]),
        "ok",
    );
    assert!(trapped(&run(
        &program,
        "check_envelope",
        vec![bad_deep_port]
    )));

    // Extern return and extern argument checks.
    let calls = std::cell::Cell::new(0usize);
    let mut host = |name: &str, _args: Vec<V>| -> Result<V, String> {
        calls.set(calls.get() + 1);
        if name == "load_node" {
            Ok(bad_leaf.clone())
        } else {
            Ok(V::Unit)
        }
    };
    assert!(trapped(&run_with(
        &program,
        "relay_load",
        vec![],
        &mut host
    )));
    assert_eq!(calls.get(), 1);
    assert!(trapped(&run_with(
        &program,
        "relay_send",
        vec![bad_leaf.clone()],
        &mut host
    )));
    // Failed in prologue before reaching `send_node`.
    assert_eq!(calls.get(), 1);
    assert_eq!(
        run_with(&program, "relay_send", vec![valid_node.clone()], &mut host),
        Ok(V::Unit)
    );
    assert_eq!(calls.get(), 2);

    // Property test discards invalid recursive inputs and runs on valid ones.
    let t = test_fn(&program, "valid trees");
    assert_eq!(program.funcs[t as usize].sig.ret, TypeRef::Bool);
    let mut nh = no_host;
    let none = BTreeMap::new();
    assert_eq!(
        run_func(&program, t, vec![valid_node], &mut nh, &none),
        Ok(V::Bool(true))
    );
    assert_eq!(
        run_func(&program, t, vec![bad_leaf], &mut nh, &none),
        Ok(V::Bool(false))
    );
}

#[test]
fn recursive_validators_handle_chained_opaque_predicates_generics_and_modules() {
    // 1. Chained opaque predicates + generic pure helper inside predicate on a recursive type.
    let src = r#"
pure fn is_good(x: Int) -> Bool { x > 0 }
type Good = Int where is_good(self)
pure fn check_good<T>(tag: T, g: Good) -> Bool { g < 100 }
type SmallGood = Good where check_good("k", self)
record Node {
    next: Option<Node> = None,
    v: SmallGood,
}
type HighNode = Node where self.v > 10
pub pure fn check(n: HighNode) -> Int { n.v }
"#;
    let p = compile(src);
    let node = |v: i64, next: V| V::Rec(2, vec![next, V::Int(v)]);
    assert_eq!(
        run(&p, "check", vec![node(20, V::some(node(5, V::none())))]),
        Ok(V::Int(20))
    );
    // Root fails `HighNode` (v <= 10).
    assert!(trapped(&run(&p, "check", vec![node(5, V::none())])));
    // Child fails `SmallGood` (v >= 100).
    assert!(trapped(&run(
        &p,
        "check",
        vec![node(20, V::some(node(100, V::none())))]
    )));
    // Child fails `Good` (v <= 0).
    assert!(trapped(&run(
        &p,
        "check",
        vec![node(20, V::some(node(0, V::none())))]
    )));

    // 2. Duplicate short names across modules get distinct validators (keyed by TypeId).
    let mods = [
        (
            "a",
            "pub type Pos = Int where self > 0\npub record Node { next: Option<Node> = None, n: Pos }",
        ),
        (
            "b",
            "pub type Neg = Int where self < 0\npub record Node { next: Option<Node> = None, n: Neg }",
        ),
        (
            "main",
            "import a\nimport b\npub fn both(x: a.Node, y: b.Node) -> Int { x.n + y.n }",
        ),
    ];
    let p = compile_with(&mods, false);
    let a_node = |n: i64| V::Rec(2, vec![V::none(), V::Int(n)]);
    let b_node = |n: i64| V::Rec(3, vec![V::none(), V::Int(n)]);
    assert_eq!(run(&p, "both", vec![a_node(5), b_node(-2)]), Ok(V::Int(3)));
    assert!(trapped(&run(&p, "both", vec![a_node(-5), b_node(-2)])));
    assert!(trapped(&run(&p, "both", vec![a_node(5), b_node(2)])));
}

#[test]
fn recursive_type_static_negatives_and_validator_count_limit() {
    for body in [
        "record Node { next: Option<Node> = None, n: Positive }\npub fn bad() -> Node { Node(n: 0) }",
        "record Node { next: Option<Node> = None, n: Positive }\npub fn bad(n: Node) { let mut x = n\n x.n = 0 }",
        "record Node { kids: Map<NonEmpty, Node> = [:], n: Positive }\npub fn bad(n: Node) { let mut x = n\n x.kids[\"\"] = n }",
        "record Node { kids: Map<NonEmpty, Node> = [:], n: Positive }\npub fn bad(n: Node) { let mut x = n\n let _ = x.kids.insert(\"\", n) }",
        "enum Expr { Lit(Positive), Neg(Expr) }\npub fn bad() -> Expr { Expr::Neg(Expr::Lit(0)) }",
    ] {
        let src = format!("{DEFS}\n{body}");
        error(&src, "E0410");
    }

    // Exceeding MAX_VALIDATOR_HELPERS (256) fails cleanly with E0413 instead of blowing up.
    let mut big = String::from("type Pos = Int where self > 0\n");
    for i in 0..260 {
        writeln!(big, "record N{i} {{ next: Option<N{i}> = None, n: Pos }}").unwrap();
    }
    big.push_str("pub fn f(");
    for i in 0..260 {
        if i > 0 {
            big.push_str(", ");
        }
        write!(big, "x{i}: N{i}").unwrap();
    }
    big.push_str(") -> Int { 0 }\n");
    error(&big, "E0413");
}

#[test]
fn non_recursive_programs_generate_no_validator_helpers_and_preserve_accounting() {
    let plain_generic = r"
fn id<T>(x: T) -> T { x }
pub fn main(x: Int) -> Int { id(x) }
";
    let p = compile(plain_generic);
    assert!(
        !p.funcs.iter().any(|f| f.name.starts_with("<validate.")),
        "unexpected validator helper in plain program"
    );

    let non_recursive_refined = format!(
        r"{DEFS}
record Line {{ sku: NonEmpty, port: Port }}
pub fn check(xs: List<Line>, m: Map<String, Port>) -> Int {{ xs.len() + m.len() }}
"
    );
    let p2 = compile(&non_recursive_refined);
    assert!(
        !p2.funcs.iter().any(|f| f.name.starts_with("<validate.")),
        "non-recursive refined types should keep inline lowering without validator helpers"
    );
}
