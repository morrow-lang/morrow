//! v0.9 language ergonomics and compile-time capability contracts.

// Test-only code: assertions, panics, and direct indexing are intended.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::literal_string_with_formatting_args
)]

mod common;

use common::{V, run, verify};
use morrow_bytecode::{
    BUILTIN_TABLE_V2, BUILTIN_TABLE_V3, FORMAT_VERSION_V2, FORMAT_VERSION_V3, Program, decode,
    encode,
};
use morrow_compiler::{CompileOptions, compile_sources_with_options};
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
fn run_main(mods: &[(&str, &str)]) -> V {
    let program = compile(mods);
    run(&program, "main", vec![]).unwrap()
}

// ============================================================================
// Part A: Compile-Time Capability Contracts
// ============================================================================

#[test]
fn pure_and_uses_pass_when_ceilings_are_satisfied() {
    let host = "\
pub extern fn env(key: String) -> Option<String>
pub extern fn read_file(path: String) -> String
";
    let main = "\
import host

pure fn helper(n: Int) -> Int {
    n * 2 + 1
}

pub pure fn main() -> Int {
    helper(20)
}

fn read_home() -> Option<String> uses [host.env] {
    host.env(\"HOME\")
}

pub fn check_env() -> Int uses [host.env] {
    match read_home() {
        Some(_) => helper(1),
        None => 0,
    }
}
";
    assert_eq!(run_main(&[("host", host), ("main", main)]), V::Int(41));
}

#[test]
fn pure_violation_traces_transitive_multi_hop_call_chain() {
    let host = "pub extern fn env(key: String) -> Option<String>\n";
    let main = "\
import host

fn leaf() -> Option<String> {
    host.env(\"HOME\")
}

fn mid() -> Option<String> {
    leaf()
}

pub pure fn entry() -> Int {
    match mid() {
        Some(_) => 1,
        None => 0,
    }
}
";
    let diags = errors(&[("host", host), ("main", main)]);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    let d = &diags[0];
    assert_eq!(d.code, "E0342");
    assert!(d.message.contains("`entry`"), "{d:#?}");
    assert!(d.message.contains("`host.env`"), "{d:#?}");
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("entry -> mid -> leaf -> host.env")),
        "expected full call chain in notes: {d:#?}"
    );
    assert!(
        d.labels.len() >= 3,
        "expected multi-span labels for every call hop: {:#?}",
        d.labels
    );
}

#[test]
fn capability_violation_picks_shortest_path_and_breaks_ties_alphabetically() {
    let host = "pub extern fn secret() -> Int\n";

    // Two equal-length paths: `zebra` appears first in source, `alpha` appears second.
    // Tie-breaking MUST pick `alpha` deterministically.
    let tie = "\
import host

fn zebra() -> Int {
    host.secret()
}

fn alpha() -> Int {
    host.secret()
}

pub pure fn top() -> Int {
    zebra() + alpha()
}
";
    let diags = errors(&[("host", host), ("main", tie)]);
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code, "E0342");
    assert!(
        diags[0]
            .notes
            .iter()
            .any(|n| n.contains("top -> alpha -> host.secret")),
        "expected alphabetical tie-break `alpha`, got: {diags:#?}"
    );

    // Shorter path (1 hop) must beat a longer path (2 hops), even if longer path is earlier alphabetically.
    let shorter = "\
import host

fn aaa_mid() -> Int {
    aaa_leaf()
}

fn aaa_leaf() -> Int {
    host.secret()
}

pub pure fn top() -> Int {
    aaa_mid() + host.secret()
}
";
    let diags = errors(&[("host", host), ("main", shorter)]);
    assert_eq!(diags.len(), 1);
    assert!(
        diags[0]
            .notes
            .iter()
            .any(|n| n.contains("top -> host.secret")),
        "expected shortest 1-hop path, got: {diags:#?}"
    );
}

#[test]
fn uses_rejects_disallowed_extern_and_unknown_extern() {
    let host = "\
pub extern fn env(key: String) -> Option<String>
pub extern fn write_file(path: String, text: String) -> Unit
";
    let disallowed = "\
import host

pub fn run() -> Unit uses [host.env] {
    host.write_file(\"a\", \"b\")
}
";
    let diags = errors(&[("host", host), ("main", disallowed)]);
    assert!(diags.iter().any(|d| d.code == "E0342"), "{diags:#?}");

    let unknown = "\
import host

pub fn run() -> Int uses [host.does_not_exist] {
    1
}
";
    let diags = errors(&[("host", host), ("main", unknown)]);
    assert!(diags.iter().any(|d| d.code == "E0341"), "{diags:#?}");
}

#[test]
fn expect_capability_contracts_are_enforced_against_root_exports() {
    let iface = "\
pub extern fn env(key: String) -> Option<String>
pub extern fn exec(cmd: String) -> String

expect pub pure fn format_name(s: String) -> String
expect pub fn complete(line: String) -> List<String> uses [iface.env]
";
    let good = "\
import iface

pub fn format_name(s: String) -> String {
    s.trim()
}

pub fn complete(line: String) -> List<String> {
    match iface.env(\"USER\") {
        Some(u) => [line, u],
        None => [line],
    }
}
";
    let _ = compile(&[("iface", iface), ("main", good)]);

    let bad_pure = "\
import iface

pub fn format_name(s: String) -> String {
    let _ = iface.env(\"USER\")
    s
}

pub fn complete(line: String) -> List<String> {
    [line]
}
";
    let diags = errors(&[("iface", iface), ("main", bad_pure)]);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E0342" && d.message.contains("format_name")),
        "{diags:#?}"
    );

    let bad_uses = "\
import iface

pub fn format_name(s: String) -> String {
    s
}

fn sneaky() -> String {
    iface.exec(\"ls\")
}

pub fn complete(line: String) -> List<String> {
    [line, sneaky()]
}
";
    let diags = errors(&[("iface", iface), ("main", bad_uses)]);
    assert!(
        diags.iter().any(|d| d.code == "E0342"
            && d.notes
                .iter()
                .any(|n| n.contains("complete -> sneaky -> iface.exec"))),
        "{diags:#?}"
    );
}

#[test]
fn impl_methods_enforce_pure_and_uses_ceilings() {
    let host = "pub extern fn log(msg: String) -> Unit\n";
    let bad = "\
import host

record Counter {
    n: Int,
}

impl Counter {
    pure fn show(self) -> Int {
        host.log(\"oops\")
        self.n
    }
}

pub fn main() -> Int {
    Counter(n: 1).show()
}
";
    let diags = errors(&[("host", host), ("main", bad)]);
    assert!(diags.iter().any(|d| d.code == "E0342"), "{diags:#?}");
}

// ============================================================================
// Part B.1: Same-Module Static `impl` Methods
// ============================================================================

#[test]
fn impl_methods_on_records_and_enums_work_including_cross_module_and_push_name() {
    let geom = "\
pub record Point {
    x: Int,
    y: Int,
}

impl Point {
    pub pure fn origin() -> Point {
        Point(x: 0, y: 0)
    }

    pub pure fn translate(self, dx: Int, dy: Int) -> Point {
        Point(x: self.x + dx, y: self.y + dy)
    }

    pub pure fn push(self, delta: Int) -> Point {
        Point(x: self.x + delta, y: self.y)
    }

    fn secret(self) -> Int {
        self.x
    }
}

pub enum Shape {
    Circle(Int),
    Square(Int),
}

impl Shape {
    pub pure fn unit_square() -> Shape {
        Shape::Square(1)
    }

    pub pure fn measure(self) -> Int {
        match self {
            Shape::Circle(r) => r * 3,
            Shape::Square(s) => s * s,
        }
    }
}
";
    let main = "\
import geom

record Holder {
    p: geom.Point,
}

fn make_point() -> geom.Point {
    geom.Point.origin()
}

pub fn main() -> Int {
    let p = geom.Point.origin().translate(2, 3)
    // User method named `push` on local, temporary, and field path must NOT be hijacked by List.push.
    let p2 = p.push(5)
    let p3 = make_point().push(4)
    let h = Holder(p: p2)
    let p4 = h.p.push(1)
    let s = geom.Shape.unit_square()
    let c = geom.Shape::Circle(2)
    p2.x + p2.y + p3.x + p4.x + s.measure() + c.measure()
}
";
    // p = (2, 3), p2 = (7, 3), p3 = (4, 0), p4 = (8, 3), s.measure = 1, c.measure = 6
    // 7 + 3 + 4 + 8 + 1 + 6 = 29
    assert_eq!(run_main(&[("geom", geom), ("main", main)]), V::Int(29));

    // Private method cannot be called from another module.
    let priv_call = "\
import geom
pub fn main() -> Int {
    geom.Point.origin().secret()
}
";
    let diags = errors(&[("geom", geom), ("main", priv_call)]);
    assert!(diags.iter().any(|d| d.code == "E0102"), "{diags:#?}");

    // Field collision in impl is rejected.
    let field_collision = "\
record Point { x: Int }
impl Point {
    fn x(self) -> Int { self.x }
}
";
    let diags = errors(&[("main", field_collision)]);
    assert!(diags.iter().any(|d| d.code == "E0104"), "{diags:#?}");

    // Variant collision in impl is rejected.
    let variant_collision = "\
enum Mode { Fast, Slow }
impl Mode {
    fn Fast() -> Int { 1 }
}
";
    let diags = errors(&[("main", variant_collision)]);
    assert!(diags.iter().any(|d| d.code == "E0104"), "{diags:#?}");

    // Foreign impl is rejected (same-module only).
    let foreign_impl = "\
import geom { Point }
impl Point {
    fn extra(self) -> Int { self.x }
}
";
    let diags = errors(&[("geom", geom), ("main", foreign_impl)]);
    assert!(diags.iter().any(|d| d.code == "E0102"), "{diags:#?}");
}

// ============================================================================
// Part B.2: Record Field-Pun Construction
// ============================================================================

#[test]
fn record_field_pun_construction_and_positional_fixit() {
    let main = "\
record Candidate {
    value: String,
    kind: Int,
}

pub fn main() -> String {
    let value = \"main\"
    let k = 7
    let c = Candidate(value, kind: k)
    let value = \"dev\"
    let c2 = Candidate(..c, value)
    f\"{c.value}:{c.kind},{c2.value}:{c2.kind}\"
}
";
    assert_eq!(
        run_main(&[("main", main)]),
        V::Str(String::from("main:7,dev:7"))
    );

    let positional = "\
record Point { x: Int, y: Int }
pub fn main() -> Point {
    Point(1, 2)
}
";
    let diags = errors(&[("main", positional)]);
    assert!(diags.iter().any(|d| d.code == "E0206"), "{diags:#?}");
    assert!(
        diags[0].fixes.iter().any(|f| {
            f.edits
                .iter()
                .any(|e| e.new_text.contains("x:") || e.new_text.contains("x: 1"))
        }),
        "expected field-name fix-it for positional record init: {diags:#?}"
    );
}

// ============================================================================
// Part B.3: Irrefutable `let` Destructuring
// ============================================================================

#[test]
fn irrefutable_let_destructuring_works_and_refutable_errors_with_fixit() {
    let main = "\
record Point { x: Int, y: Int }
record Segment { start: Point, end: Point }
enum Wrapper { Only(Int) }

pub fn main() -> Int {
    let seg = Segment(start: Point(x: 1, y: 2), end: Point(x: 10, y: 20))
    let Segment(start: Point(x, y), end: Point(x: ex, y: ey)) = seg
    let Wrapper::Only(w) = Wrapper::Only(5)
    x + y + ex + ey + w
}
";
    assert_eq!(run_main(&[("main", main)]), V::Int(38));

    let refutable = "\
pub fn main(o: Option<Int>) -> Int {
    let Some(x) = o
    x
}
";
    let diags = errors(&[("main", refutable)]);
    assert!(diags.iter().any(|d| d.code == "E0242"), "{diags:#?}");
    assert!(
        !diags[0].fixes.is_empty(),
        "expected fix-it suggesting `else {{ ... }}`: {diags:#?}"
    );
}

// ============================================================================
// Part B.4: ASCII Byte Literals
// ============================================================================

#[test]
fn ascii_byte_literals_work_in_exprs_consts_and_match_ranges() {
    let main = "\
const NL: Int = b'\\n'

fn kind(b: Int) -> String {
    match b {
        b'0'..=b'9' => \"digit\",
        b'a'..=b'z' => \"lower\",
        b',' => \"comma\",
        b'\\n' => \"newline\",
        b'\\xFF' => \"max\",
        _ => \"other\",
    }
}

pub fn main() -> String {
    let total = b'A' + b'\\0' + NL
    f\"{kind(b'5')},{kind(b'm')},{kind(b',')},{kind(b'\\n')},{kind(b'\\xFF')},{total}\"
}
";
    assert_eq!(
        run_main(&[("main", main)]),
        V::Str(String::from("digit,lower,comma,newline,max,75"))
    );
}

// ============================================================================
// Part B.5: Selective Non-Extern Imports
// ============================================================================

#[test]
fn selective_imports_allow_non_externs_and_reject_externs_and_collisions() {
    let lib = "\
pub record Item { id: Int, tag: Tag }
pub enum Tag { Alpha, Beta }
pub type ItemId = Int
pub const BASE: Int = 100
pub fn boost(n: ItemId) -> Int { n + BASE }
pub extern fn host_call() -> Int
fn secret() -> Int { 1 }
";
    let main = "\
import lib { Item, Tag, ItemId, BASE, boost }

pub fn main() -> Int {
    let id: ItemId = 5
    let item = Item(id, tag: Tag::Alpha)
    match item.tag {
        Tag::Alpha => boost(item.id) + BASE,
        Tag::Beta => 0,
    }
}
";
    assert_eq!(run_main(&[("lib", lib), ("main", main)]), V::Int(205));

    // Reject importing `extern fn` with E0106.
    let bad_extern = "\
import lib { host_call }
pub fn main() -> Int { host_call() }
";
    let diags = errors(&[("lib", lib), ("main", bad_extern)]);
    assert!(diags.iter().any(|d| d.code == "E0106"), "{diags:#?}");

    // Reject private item with E0102.
    let bad_priv = "\
import lib { secret }
pub fn main() -> Int { secret() }
";
    let diags = errors(&[("lib", lib), ("main", bad_priv)]);
    assert!(diags.iter().any(|d| d.code == "E0102"), "{diags:#?}");

    // Reject name collision with local definition (E0104).
    let bad_collide = "\
import lib { boost }
fn boost(x: Int) -> Int { x }
pub fn main() -> Int { boost(1) }
";
    let diags = errors(&[("lib", lib), ("main", bad_collide)]);
    assert!(diags.iter().any(|d| d.code == "E0104"), "{diags:#?}");
}

// ============================================================================
// Part B.6: Named Function References in Combinators
// ============================================================================

#[test]
fn named_function_references_desugar_in_combinators() {
    let helpers = "\
pub fn triple(x: Int) -> Int { x * 3 }
";
    let main = "\
import helpers

record Boxed { n: Int }
impl Boxed {
    fn from_int(n: Int) -> Boxed { Boxed(n) }
}

fn is_even(x: Int) -> Bool { x % 2 == 0 }
fn add(a: Int, b: Int) -> Int { a + b }
fn unwrap_n(b: Boxed) -> Int { b.n }

pub fn main() -> Int {
    let xs = [1, 2, 3, 4]
    let sum = xs
        .filter(is_even)
        .map(helpers.triple)
        .map(Boxed.from_int)
        .map(unwrap_n)
        .fold(0, add)
    let opt = Some(5).map(helpers.triple).unwrap_or(0)
    sum + opt
}
";
    // evens: [2, 4] -> tripled: [6, 12] -> sum: 18; opt: 15; total = 33
    assert_eq!(
        run_main(&[("helpers", helpers), ("main", main)]),
        V::Int(33)
    );

    let bad = "pub fn main() -> List<Int> { [1, 2].map(99) }\n";
    let diags = errors(&[("main", bad)]);
    assert!(diags.iter().any(|d| d.code == "E0311"), "{diags:#?}");
}

// ============================================================================
// Part B.7: Bounded `f"..."` Format Specs & `{x:?}` Debug Formatting
// ============================================================================

#[test]
fn format_specs_and_debug_rendering_and_mrbc_version() {
    let main = "\
record Pt { x: Int, y: Int }
enum Status { Ready, Code(Int) }

pub fn main() -> String {
    let p = Pt(x: 1, y: 2)
    let s = Status::Code(200)
    let m: Map<String, Int> = [\"a\": 1]
    let hi = \"hi\"
    let escaped = \"hi\\n\\\"!\"
    let d1 = f\"{p:?}|{s:?}|{Status::Ready:?}|{Some(3):?}|{m:?}|{escaped:?}\"
    let d2 = f\"{255:04x}|{255:04X}|{5:b}|{8:o}|{-42:06}|{hi:>5}|{hi:<5}|{hi:^6}|{3.14159:.2}|{3.14159:07.2}\"
    f\"{d1}||{d2}\"
}
";
    let program = compile(&[("main", main)]);
    // Program using format builtins must upgrade to MRBC v3 / builtin table v3.
    let bytes = encode(&program);
    assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), FORMAT_VERSION_V3);
    assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), BUILTIN_TABLE_V3);

    // Program NOT using format specs stays on lowest-version MRBC v2 / builtin table v2.
    let plain = compile(&[("main", "pub fn main() -> String { f\"x={42}\" }\n")]);
    let plain_bytes = encode(&plain);
    assert_eq!(
        u16::from_le_bytes([plain_bytes[4], plain_bytes[5]]),
        FORMAT_VERSION_V2
    );
    assert_eq!(
        u16::from_le_bytes([plain_bytes[8], plain_bytes[9]]),
        BUILTIN_TABLE_V2
    );

    // Invalid spec for type (radix on String, precision on Int) is rejected at compile time.
    let bad_radix = "pub fn main() -> String { let s = \"hi\"\n f\"{s:x}\" }\n";
    let diags = errors(&[("main", bad_radix)]);
    assert!(diags.iter().any(|d| d.code == "E0204"), "{diags:#?}");
    let bad_prec = "pub fn main() -> String { f\"{42:.2}\" }\n";
    let diags = errors(&[("main", bad_prec)]);
    assert!(diags.iter().any(|d| d.code == "E0204"), "{diags:#?}");
}

// ============================================================================
// Part B.8: Compile-Time Monomorphized Generic Functions
// ============================================================================

#[test]
fn generic_functions_monomorphize_deterministically_and_preserve_trace_names() {
    let util = "\
pub fn take_top<T>(xs: List<T>, n: Int) -> List<T> {
    let mut out: List<T> = []
    let mut i = 0
    while i < n && i < xs.len() {
        out.push(xs[i])
        i += 1
    }
    out
}

pub fn pick_first<A, B>(a: A, _b: B) -> A {
    a
}
";
    let main = "\
import util { take_top, pick_first }

fn count_rec<T>(xs: List<T>, idx: Int) -> Int {
    if idx >= xs.len() {
        0
    } else {
        1 + count_rec(xs, idx + 1)
    }
}

pub fn main() -> String {
    let top_ints = take_top([10, 20, 30], 2)
    let top_strs = take_top([\"a\", \"b\", \"c\"], 1)
    let first = pick_first(top_strs[0], top_ints[0])
    let n = count_rec(top_ints, 0)
    f\"{first}:{n}:{top_ints[1]}\"
}
";
    assert_eq!(
        run_main(&[("util", util), ("main", main)]),
        V::Str(String::from("a:2:20"))
    );

    // Readable specialization name (`boom<Int>`) is emitted into bytecode function table.
    let trace_src = "\
fn boom<T>(xs: List<T>) -> T {
    xs[99]
}

pub fn main() -> Int {
    boom([1, 2])
}
";
    let program = compile(&[("main", trace_src)]);
    assert!(
        program.funcs.iter().any(|f| f.name == "boom<Int>"),
        "expected `boom<Int>` in program funcs: {:?}",
        program.funcs.iter().map(|f| &f.name).collect::<Vec<_>>()
    );
}

#[test]
fn generic_function_errors_root_pub_export_and_polymorphic_recursion() {
    let root_pub = "pub fn id<T>(x: T) -> T { x }\n";
    let diags = errors(&[("main", root_pub)]);
    assert!(diags.iter().any(|d| d.code == "E0350"), "{diags:#?}");

    let poly_rec = "\
fn grow<T>(x: T) -> Int {
    grow([x])
}
pub fn main() -> Int {
    grow(1)
}
";
    let diags = errors(&[("main", poly_rec)]);
    assert!(diags.iter().any(|d| d.code == "E0351"), "{diags:#?}");

    let conflict = "\
fn same<T>(a: T, b: T) -> T { a }
pub fn main() -> Int { same(1, \"two\") }
";
    let diags = errors(&[("main", conflict)]);
    assert_eq!(
        diags.len(),
        1,
        "expected single E0200 diagnostic: {diags:#?}"
    );
    assert_eq!(diags[0].code, "E0200");

    let uninferred = "\
fn make_none<T>() -> Option<T> { None }
pub fn main() -> Int {
    let _ = make_none()
    0
}
";
    let diags = errors(&[("main", uninferred)]);
    assert!(diags.iter().any(|d| d.code == "E0350"), "{diags:#?}");
}

#[test]
fn impl_cannot_shadow_to_json_or_digest_builtins() {
    let src = "\
record Boxed {
    a: Int,
}
impl Boxed {
    fn digest(self) -> Int { 42 }
    fn to_json(self) -> String { \"nope\" }
}
pub fn main() -> Int {
    let _ = Boxed(a: 1).digest()
    0
}
";
    let diags = errors(&[("main", src)]);
    let shadow_count = diags
        .iter()
        .filter(|d| d.code == "E0104" && d.message.contains("cannot shadow built-in method"))
        .count();
    assert_eq!(shadow_count, 2, "expected 2 E0104 errors: {diags:#?}");
}
