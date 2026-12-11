//! v0.12: refined types, host policies, function contracts, `assume`, and their diagnostics.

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

use common::{V, run, run_func, run_with, verify};
use morrow_bytecode::{Program, decode, encode};
use morrow_compiler::{CompileOptions, compile_sources_with_options};
use morrow_core::sha256::sha256_hex;
use morrow_core::{Applicability, CompileLimits, Diagnostic, SourceId, SourceSet, Span, TypeRef};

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

/// Source text covered by `span`.
fn cut(text: &str, span: Span) -> &str {
    text.get(span.start as usize..span.end as usize).unwrap()
}

fn apply_fix(text: &str, diag: &Diagnostic) -> String {
    let edit = &diag.fixes[0].edits[0];
    format!(
        "{}{}{}",
        &text[..edit.span.start as usize],
        edit.new_text,
        &text[edit.span.end as usize..]
    )
}

fn no_host(name: &str, _args: Vec<V>) -> Result<V, String> {
    panic!("unexpected host call {name}")
}

const TRAP: &str = "AssertionFailed";

fn trapped(result: &Result<V, String>) -> bool {
    matches!(result, Err(kind) if kind == TRAP)
}

// ============================================================================
// Refined types
// ============================================================================

const PERCENT: &str = "\
type Percent = Int where self >= 0 && self <= 100

const HALF = 50

fn scale(p: Percent) -> Int {
    p * 2
}

pub fn literals() -> Int {
    let x = 7
    scale(42) + scale(x) + scale(HALF)
}

pub fn narrowed(x: Int) -> Int {
    if x >= 0 && x <= 100 {
        scale(x)
    } else {
        -1
    }
}

pub fn early_exit(x: Int) -> Int {
    if x < 0 || x > 100 {
        return -1
    }
    scale(x)
}

pub fn by_match(x: Int) -> Int {
    match x {
        0..=100 => scale(x),
        _ => -1,
    }
}

pub fn passthrough(p: Percent) -> Percent {
    let q: Percent = p
    q
}

pub fn via_of(x: Int) -> Int {
    match Percent.of(x) {
        Some(p) => scale(p),
        None => -1,
    }
}
";

#[test]
fn percent_is_proven_from_literals_consts_lets_and_narrowing() {
    let program = compile(PERCENT);
    assert_eq!(run(&program, "literals", vec![]), Ok(V::Int(84 + 14 + 100)));
    assert_eq!(run(&program, "narrowed", vec![V::Int(30)]), Ok(V::Int(60)));
    assert_eq!(run(&program, "narrowed", vec![V::Int(150)]), Ok(V::Int(-1)));
    assert_eq!(
        run(&program, "early_exit", vec![V::Int(100)]),
        Ok(V::Int(200))
    );
    assert_eq!(
        run(&program, "early_exit", vec![V::Int(-3)]),
        Ok(V::Int(-1))
    );
    assert_eq!(run(&program, "by_match", vec![V::Int(5)]), Ok(V::Int(10)));
    assert_eq!(run(&program, "by_match", vec![V::Int(500)]), Ok(V::Int(-1)));
    assert_eq!(run(&program, "via_of", vec![V::Int(100)]), Ok(V::Int(200)));
    assert_eq!(run(&program, "via_of", vec![V::Int(101)]), Ok(V::Int(-1)));
    // A refined export parameter is checked in the callee prologue.
    assert_eq!(run(&program, "passthrough", vec![V::Int(9)]), Ok(V::Int(9)));
    assert!(trapped(&run(&program, "passthrough", vec![V::Int(-9)])));
}

#[test]
fn refined_values_are_accepted_where_the_base_type_is_expected() {
    let program = compile(
        "\
type Percent = Int where self >= 0 && self <= 100

fn plain(n: Int) -> Int {
    n + 1
}

pub fn widen(p: Percent) -> Int {
    let n: Int = p
    plain(p) + n
}
",
    );
    assert_eq!(run(&program, "widen", vec![V::Int(10)]), Ok(V::Int(21)));
}

const STRINGS: &str = "\
type NonEmpty = String where !self.is_empty()
type TicketId = String where self.starts_with(\"T-\") && self.byte_len() > 2

fn shout(s: NonEmpty) -> String {
    s
}

fn open(id: TicketId) -> String {
    id
}

pub fn literals() -> String {
    shout(\"hi\") + open(\"T-42\")
}

pub fn guarded(s: String) -> String {
    if s.is_empty() {
        return \"empty\"
    }
    shout(s)
}

pub fn ticket(s: String) -> String {
    match TicketId.of(s) {
        Some(id) => open(id),
        None => \"invalid\",
    }
}
";

#[test]
fn nonempty_and_ticket_id_are_proven_and_checked() {
    let program = compile(STRINGS);
    assert_eq!(run(&program, "literals", vec![]), Ok(V::s("hiT-42")));
    assert_eq!(run(&program, "guarded", vec![V::s("")]), Ok(V::s("empty")));
    assert_eq!(run(&program, "guarded", vec![V::s("x")]), Ok(V::s("x")));
    assert_eq!(run(&program, "ticket", vec![V::s("T-7")]), Ok(V::s("T-7")));
    assert_eq!(
        run(&program, "ticket", vec![V::s("T-")]),
        Ok(V::s("invalid"))
    );
    assert_eq!(
        run(&program, "ticket", vec![V::s("X-7")]),
        Ok(V::s("invalid"))
    );

    let diag = error(&STRINGS.replace("shout(\"hi\")", "shout(\"\")"), "E0410");
    assert_eq!(
        diag.message,
        "value does not satisfy refined type `NonEmpty`"
    );
    let diag = error(
        &STRINGS.replace("open(\"T-42\")", "open(\"X-42\")"),
        "E0410",
    );
    assert_eq!(
        diag.message,
        "value does not satisfy refined type `TicketId`"
    );
}

#[test]
fn port_of_returns_some_or_none() {
    let program = compile(
        "\
type Port = Int where self >= 1 && self <= 65535

pub fn parse(x: Int) -> Option<Port> {
    Port.of(x)
}
",
    );
    assert_eq!(
        run(&program, "parse", vec![V::Int(80)]),
        Ok(V::some(V::Int(80)))
    );
    assert_eq!(
        run(&program, "parse", vec![V::Int(65535)]),
        Ok(V::some(V::Int(65535)))
    );
    assert_eq!(run(&program, "parse", vec![V::Int(0)]), Ok(V::none()));
    assert_eq!(run(&program, "parse", vec![V::Int(70000)]), Ok(V::none()));
}

#[test]
fn qualified_of_works_across_modules() {
    let net = "pub type Port = Int where self >= 1 && self <= 65535\n";
    let main = "\
import net

pub fn parse(x: Int) -> Int {
    match net.Port.of(x) {
        Some(p) => p,
        None => 0,
    }
}
";
    let program = compile_with(&[("main", main), ("net", net)], false);
    assert_eq!(run(&program, "parse", vec![V::Int(443)]), Ok(V::Int(443)));
    assert_eq!(run(&program, "parse", vec![V::Int(-1)]), Ok(V::Int(0)));
}

#[test]
fn violated_refinement_is_e0410_with_the_declaration() {
    let text = PERCENT.replace("scale(42)", "scale(150)");
    let diag = error(&text, "E0410");
    assert_eq!(
        diag.message,
        "value does not satisfy refined type `Percent`"
    );
    assert_eq!(cut(&text, diag.span), "150");
    assert!(
        diag.label.as_deref().unwrap().contains("this is `150`"),
        "{diag:#?}"
    );
    let secondary = &diag.labels[0];
    assert!(
        cut(&text, secondary.span).starts_with("where self >= 0"),
        "{diag:#?}"
    );
}

#[test]
fn unknown_refinement_is_e0410_with_an_of_hint() {
    let text = "\
type Port = Int where self >= 1 && self <= 65535

fn listen(p: Port) -> Int {
    p
}

pub fn run(x: Int) -> Int {
    listen(x)
}
";
    let diag = error(text, "E0410");
    assert_eq!(
        diag.message,
        "cannot prove value satisfies refined type `Port`"
    );
    assert_eq!(cut(text, diag.span), "x");
    assert!(
        diag.hint.as_deref().unwrap().contains("Port.of(value)"),
        "{diag:#?}"
    );
}

#[test]
fn refined_returns_lets_and_fields_are_checked() {
    let base = "\
type Percent = Int where self >= 0 && self <= 100

record Progress {
    done: Percent,
}

pub fn ret() -> Percent {
    40
}

pub fn field() -> Int {
    Progress(done: 50).done
}

pub fn local() -> Int {
    let p: Percent = 70
    p
}
";
    let program = compile(base);
    assert_eq!(run(&program, "ret", vec![]), Ok(V::Int(40)));
    assert_eq!(run(&program, "field", vec![]), Ok(V::Int(50)));
    assert_eq!(run(&program, "local", vec![]), Ok(V::Int(70)));
    for (from, to) in [
        ("    40\n", "    140\n"),
        ("done: 50", "done: -5"),
        ("let p: Percent = 70", "let p: Percent = 700"),
    ] {
        let text = base.replace(from, to);
        let diag = error(&text, "E0410");
        assert_eq!(
            diag.message,
            "value does not satisfy refined type `Percent`"
        );
    }
}

#[test]
fn predicates_must_be_pure_bool() {
    let not_bool = error("type Bad = Int where self + 1\n", "E0200");
    assert_eq!(not_bool.code, "E0200");
    let impure = error(
        "\
extern fn allowed(n: Int) -> Bool

type Checked = Int where allowed(self)
",
        "E0342",
    );
    assert!(impure.message.contains("must be pure"), "{impure:#?}");
}

// ============================================================================
// Host policies (E0412)
// ============================================================================

const TOOLS: &str = "\
pub record PostReplyInput {
    ticket_id: String,
    body: String,
    visibility: PostReplyInputVisibility = PostReplyInputVisibility::Public,
    close_ticket: Bool = false,
}

pub enum PostReplyInputVisibility {
    Public,
    Internal,
}

pub type InternalNote = PostReplyInput
    where self.visibility == PostReplyInputVisibility::Internal
    else \"an internal note could become public\"

pub extern fn post_note(input: InternalNote) -> Bool
";

const ESCALATE: &str = "\
pub fn escalate(ticket: String) -> Bool {
    post_note(PostReplyInput(ticket_id: ticket, body: \"Escalated to tier 2\"))
}
";

#[test]
fn omitted_default_violating_a_host_policy_is_e0412_with_a_fix() {
    let text = format!("{TOOLS}\n{ESCALATE}");
    let diag = error(&text, "E0412");
    assert_eq!(diag.message, "an internal note could become public");
    assert!(
        cut(&text, diag.span).starts_with("PostReplyInput("),
        "{diag:#?}"
    );
    assert_eq!(
        diag.label.as_deref(),
        Some("visibility defaults to Public"),
        "{diag:#?}"
    );
    let policy = &diag.labels[0];
    assert!(
        cut(&text, policy.span).starts_with("where self.visibility"),
        "{diag:#?}"
    );
    assert!(policy.message.contains("host policy"), "{diag:#?}");
    assert!(
        diag.notes.iter().any(|n| n.contains("host policy")),
        "{diag:#?}"
    );
    assert_eq!(
        diag.hint.as_deref(),
        Some("add the required field visibility: PostReplyInputVisibility::Internal,")
    );
    let fix = &diag.fixes[0];
    assert_eq!(fix.applicability, Applicability::MachineApplicable);
    assert_eq!(
        fix.edits[0].new_text,
        ", visibility: PostReplyInputVisibility::Internal"
    );

    let fixed = apply_fix(&text, &diag);
    assert!(fixed.contains(
        "PostReplyInput(ticket_id: ticket, body: \"Escalated to tier 2\", visibility: PostReplyInputVisibility::Internal)"
    ));
    let program = compile(&fixed);
    let mut seen = Vec::new();
    let mut host = |name: &str, args: Vec<V>| -> Result<V, String> {
        seen.push((name.to_owned(), args));
        Ok(V::Bool(true))
    };
    assert_eq!(
        run_with(&program, "escalate", vec![V::s("T-1")], &mut host),
        Ok(V::Bool(true))
    );
    assert_eq!(seen.len(), 1);
    let V::Rec(_, fields) = &seen[0].1[0] else {
        panic!("{seen:?}");
    };
    assert!(matches!(fields[2], V::Var(_, 1, _)), "{fields:?}");
}

#[test]
fn host_policy_from_an_imported_module() {
    let main = "\
import tools

pub fn escalate(ticket: String) -> Bool {
    tools.post_note(tools.PostReplyInput(ticket_id: ticket, body: \"Escalated\"))
}
";
    let diags = errors_in(&[("main", main), ("tools", TOOLS)]);
    let diag = diags.iter().find(|d| d.code == "E0412").unwrap();
    assert_eq!(diag.message, "an internal note could become public");
    let fixed = apply_fix(main, diag);
    let program = compile_with(&[("main", &fixed), ("tools", TOOLS)], false);
    let mut host = |_: &str, _: Vec<V>| -> Result<V, String> { Ok(V::Bool(true)) };
    assert_eq!(
        run_with(&program, "escalate", vec![V::s("T-1")], &mut host),
        Ok(V::Bool(true))
    );
}

#[test]
fn host_policy_is_checked_before_the_host_call_at_runtime() {
    let text = format!(
        "{TOOLS}
pub fn forward(internal: Bool) -> Bool {{
    let visibility = if internal {{
        PostReplyInputVisibility::Internal
    }} else {{
        PostReplyInputVisibility::Public
    }}
    match InternalNote.of(PostReplyInput(ticket_id: \"T-1\", body: \"b\", visibility: visibility)) {{
        Some(note) => post_note(note),
        None => false,
    }}
}}
"
    );
    let program = compile(&text);
    let mut calls = 0;
    let mut host = |_: &str, _: Vec<V>| -> Result<V, String> {
        calls += 1;
        Ok(V::Bool(true))
    };
    assert_eq!(
        run_with(&program, "forward", vec![V::Bool(true)], &mut host),
        Ok(V::Bool(true))
    );
    assert_eq!(
        run_with(&program, "forward", vec![V::Bool(false)], &mut host),
        Ok(V::Bool(false))
    );
    assert_eq!(calls, 1);
}

#[test]
fn refined_host_results_are_checked_after_the_call() {
    let text = "\
type Percent = Int where self >= 0 && self <= 100

extern fn load() -> Percent

pub fn read() -> Int {
    load()
}
";
    let program = compile(text);
    let mut ok = |_: &str, _: Vec<V>| -> Result<V, String> { Ok(V::Int(12)) };
    assert_eq!(run_with(&program, "read", vec![], &mut ok), Ok(V::Int(12)));
    let mut bad = |_: &str, _: Vec<V>| -> Result<V, String> { Ok(V::Int(512)) };
    assert!(trapped(&run_with(&program, "read", vec![], &mut bad)));
}

// ============================================================================
// Contracts
// ============================================================================

const CONTRACTS: &str = "\
fn checked_div(a: Int, b: Int) -> Int
    requires b != 0 else \"b must not be zero\"
{
    a / b
}

pub fn div(a: Int, b: Int) -> Int {
    checked_div(a, b)
}

pub fn first_nonneg(xs: List<Int>) -> Int
    ensures result >= 0 else \"result must be non-negative\"
{
    if xs.len() > 2 {
        return xs[1]
    }
    xs[0]
}

fn parse(xs: List<Int>) -> Result<Int, Int> {
    if xs.is_empty() {
        Err(xs.len())
    } else {
        Ok(xs[0])
    }
}

pub fn try_path(xs: List<Int>) -> Result<Int, Int>
    ensures result != Err(0)
{
    let v = parse(xs)?
    Ok(v + 1)
}
";

#[test]
fn requires_and_ensures_hold_on_every_return_path() {
    let program = compile(CONTRACTS);
    let list = |xs: &[i64]| V::List(xs.iter().map(|x| V::Int(*x)).collect());
    assert_eq!(
        run(&program, "div", vec![V::Int(9), V::Int(3)]),
        Ok(V::Int(3))
    );
    assert!(trapped(&run(&program, "div", vec![V::Int(9), V::Int(0)])));
    // Tail expression.
    assert_eq!(
        run(&program, "first_nonneg", vec![list(&[5])]),
        Ok(V::Int(5))
    );
    assert!(trapped(&run(&program, "first_nonneg", vec![list(&[-1])])));
    // Explicit `return`.
    assert_eq!(
        run(&program, "first_nonneg", vec![list(&[1, 2, 3])]),
        Ok(V::Int(2))
    );
    assert!(trapped(&run(
        &program,
        "first_nonneg",
        vec![list(&[1, -2, 3])]
    )));
    // `?` early return.
    assert_eq!(
        run(&program, "try_path", vec![list(&[4])]),
        Ok(V::Var(1, 0, vec![V::Int(5)]))
    );
    assert!(trapped(&run(&program, "try_path", vec![list(&[])])));
}

#[test]
fn contracts_check_only_once_per_return() {
    // Functions without `ensures` keep plain `Ret`s; with `ensures`, every return path
    // jumps to a single epilogue that ends in the only `Ret`.
    let program = compile(CONTRACTS);
    let rets = |name: &str| {
        common::ops_of(&program, name)
            .iter()
            .filter(|(op, _)| *op == morrow_bytecode::Op::Ret)
            .count()
    };
    assert_eq!(rets("first_nonneg"), 1);
    assert_eq!(rets("try_path"), 1);
}

#[test]
fn definite_precondition_violation_is_e0420() {
    let text = format!("{CONTRACTS}\npub fn bad() -> Int {{\n    checked_div(1, 0)\n}}\n");
    let diag = error(&text, "E0420");
    assert_eq!(diag.message, "b must not be zero");
    assert_eq!(cut(&text, diag.span), "checked_div(1, 0)");
    assert_eq!(
        diag.label.as_deref(),
        Some("this call always fails `requires b != 0`")
    );
    assert!(cut(&text, diag.labels[0].span).starts_with("requires b != 0"));
    assert_eq!(diag.labels[0].message, "precondition declared here");

    // A guarded or unknown call is fine statically.
    compile(&format!(
        "{CONTRACTS}\npub fn ok(b: Int) -> Int {{\n    if b == 0 {{\n        0\n    }} else {{\n        checked_div(1, b)\n    }}\n}}\n"
    ));
}

#[test]
fn definite_postcondition_violation_is_e0421() {
    let text = "\
fn clamp(x: Int) -> Int
    ensures result >= 0
{
    if x < 0 {
        return -1
    }
    x
}
";
    let diag = error(text, "E0421");
    assert_eq!(cut(text, diag.span), "-1");
    assert_eq!(
        diag.label.as_deref(),
        Some("this value always fails `ensures result >= 0`")
    );
    assert_eq!(diag.labels[0].message, "postcondition declared here");
    // The `x` path is proven by the branch narrowing: no diagnostic once fixed.
    compile(&text.replace("return -1", "return 0"));
}

#[test]
fn expect_pub_fn_contracts_are_inherited_by_the_export() {
    let iface = "\
expect pub fn half(x: Int) -> Int
    requires x % 2 == 0 else \"x must be even\"
    ensures result * 2 == x
";
    let main = "\
import iface

pub fn half(x: Int) -> Int {
    x / 2
}
";
    let program = compile_with(&[("main", main), ("iface", iface)], false);
    assert_eq!(run(&program, "half", vec![V::Int(8)]), Ok(V::Int(4)));
    assert!(trapped(&run(&program, "half", vec![V::Int(7)])));
    let broken = main.replace("x / 2\n", "x / 2 + 1\n");
    let program = compile_with(&[("main", &broken), ("iface", iface)], false);
    assert!(trapped(&run(&program, "half", vec![V::Int(8)])));
    // A call that always breaks an inherited precondition is reported statically.
    let caller = format!("{main}\npub fn odd() -> Int {{\n    half(3)\n}}\n");
    let diags = errors_in(&[("main", &caller), ("iface", iface)]);
    let diag = diags.iter().find(|d| d.code == "E0420").unwrap();
    assert_eq!(diag.message, "x must be even");
}

#[test]
fn contracts_on_impl_methods_and_externs() {
    let text = "\
record Account {
    balance: Int,
}

impl Account {
    fn withdraw(self, amount: Int) -> Account
        requires amount > 0 && amount <= self.balance
        ensures result.balance >= 0
    {
        Account(balance: self.balance - amount)
    }
}

extern fn charge(cents: Int) -> Int
    requires cents > 0
    ensures result >= 0

pub fn spend(balance: Int, amount: Int) -> Int {
    Account(balance: balance).withdraw(amount).balance
}

pub fn pay(cents: Int) -> Int {
    charge(cents)
}
";
    let program = compile(text);
    assert_eq!(
        run(&program, "spend", vec![V::Int(10), V::Int(4)]),
        Ok(V::Int(6))
    );
    assert!(trapped(&run(
        &program,
        "spend",
        vec![V::Int(10), V::Int(40)]
    )));
    let mut calls = 0;
    let mut host = |_: &str, args: Vec<V>| -> Result<V, String> {
        calls += 1;
        Ok(args[0].clone())
    };
    assert_eq!(
        run_with(&program, "pay", vec![V::Int(3)], &mut host),
        Ok(V::Int(3))
    );
    assert!(trapped(&run_with(
        &program,
        "pay",
        vec![V::Int(0)],
        &mut host
    )));
    assert_eq!(calls, 1, "a failed precondition never reaches the host");
    let mut negative = |_: &str, _: Vec<V>| -> Result<V, String> { Ok(V::Int(-1)) };
    assert!(trapped(&run_with(
        &program,
        "pay",
        vec![V::Int(3)],
        &mut negative
    )));
    let _ = no_host;
}

#[test]
fn contextual_keywords_remain_usable_names() {
    let program = compile(
        "\
fn requires(where: Int, ensures: Int) -> Int {
    let result = where + ensures
    result
}

pub fn main() -> Int {
    requires(1, 2)
}
",
    );
    assert_eq!(run(&program, "main", vec![]), Ok(V::Int(3)));
}

// ============================================================================
// `assume` in tests
// ============================================================================

const ASSUME: &str = "\
fn abs(x: Int) -> Int {
    if x < 0 {
        -x
    } else {
        x
    }
}

test \"abs of non-negative is identity\"(x: Int) {
    assume(x >= 0)
    assert(abs(x) == x)
}

test \"small numbers\"(x: Int) {
    assume(x >= 0)
    assert(x < 10)
}

test \"plain\" {
    assert(abs(-1) == 1)
}
";

fn test_fn(program: &Program, name: &str) -> u32 {
    program
        .tests
        .iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("no test {name}"))
        .func_idx
}

#[test]
fn assume_discards_cases_by_returning_false() {
    let program = compile_with(&[("main", ASSUME)], true);
    let identity = test_fn(&program, "abs of non-negative is identity");
    let small = test_fn(&program, "small numbers");
    let plain = test_fn(&program, "plain");
    assert_eq!(program.funcs[identity as usize].sig.ret, TypeRef::Bool);
    assert_eq!(program.funcs[plain as usize].sig.ret, TypeRef::Unit);
    let mut host = no_host;
    let none = BTreeMap::new();
    let call = |f: u32, n: i64, host: &mut dyn FnMut(&str, Vec<V>) -> Result<V, String>| {
        run_func(&program, f, vec![V::Int(n)], host, &none)
    };
    assert_eq!(call(identity, -3, &mut host), Ok(V::Bool(false)));
    assert_eq!(call(identity, 3, &mut host), Ok(V::Bool(true)));
    // Negative inputs are discarded, so only a non-negative counterexample fails.
    assert_eq!(call(small, -50, &mut host), Ok(V::Bool(false)));
    assert_eq!(call(small, 5, &mut host), Ok(V::Bool(true)));
    assert!(trapped(&call(small, 50, &mut host)));
}

#[test]
fn assume_outside_a_test_is_e0430() {
    let text = "\
fn half(x: Int) -> Int {
    assume(x % 2 == 0)
    x / 2
}
";
    let diag = error(text, "E0430");
    assert_eq!(
        diag.message,
        "`assume` can only be used inside `test` blocks"
    );
    assert!(cut(text, diag.span).starts_with("assume("));
}

// ============================================================================
// Compatibility and formatting
// ============================================================================

#[test]
fn unannotated_programs_compile_to_identical_bytecode() {
    // Digests of the MRBC these programs compiled to before v0.12.
    for (name, text, tests, digest) in [
        (
            "impl_methods",
            include_str!("../../../conformance/run/impl_methods.mr"),
            false,
            "2ea3f7a39de02159e8a3bc1fa4f73cbd4fff6e8291ec4469dacbc0ac90f5aafd",
        ),
        (
            "option_result_try",
            include_str!("../../../conformance/run/option_result_try.mr"),
            false,
            "9f252fc3b54984617d325ca3982e09c93f91005d25ee1f4b7b80688200c1dd2e",
        ),
        (
            "generic_functions",
            include_str!("../../../conformance/run/generic_functions.mr"),
            false,
            "8ad222630afca5d48ab2cdbfed6e461790a02cac8ca92738a96102f9326f559c",
        ),
        (
            "match_guards_or_records",
            include_str!("../../../conformance/run/match_guards_or_records.mr"),
            false,
            "2cf20c00020d060fa6a2580dfc09550b43651a457a496f757aeb7d546bf86c65",
        ),
        (
            "loops",
            include_str!("../../../conformance/run/loops.mr"),
            false,
            "21cc48bafc9ff9f4286976444b3b2ea8180e2f889a64375e6a8d20c4bf766215",
        ),
        (
            "durable_approval (with tests)",
            include_str!("../../../examples/durable_approval.mr"),
            true,
            "610de3ad81e0ece3f2765d26c2b8d6a0b398a3900ebc0ecb9deca5e63b7eefee",
        ),
    ] {
        let program = compile_with(&[("main", text)], tests);
        assert_eq!(sha256_hex(&encode(&program)), digest, "{name}");
    }
}

#[test]
fn formatter_round_trips_contracts_and_refinements() {
    let messy = "\
type Percent=Int   where self>=0&&self<=100
pub type InternalNote = Note
        where self.visibility == Visibility::Internal
           else \"an internal note could become public\"

record Note {
    body: String,
    visibility: Visibility = Visibility::Public,
}

enum Visibility {
    Public,
    Internal,
}

fn ratio(a: Int, b: Int) -> Int requires b != 0 else \"b must not be zero\" { a / b }

fn clamp(x: Int) -> Int
      requires x > -1000
   ensures result >= 0
{
    if x < 0 { 0 } else { x }
}

extern fn post_note(note: InternalNote)   requires note.body.byte_len() > 0
";
    let limits = CompileLimits::default();
    let once = morrow_syntax::format::format_source(SourceId(0), messy, &limits).unwrap();
    let twice = morrow_syntax::format::format_source(SourceId(0), &once, &limits).unwrap();
    assert_eq!(once, twice, "formatting is idempotent");
    assert!(
        once.contains("type Percent = Int where self >= 0 && self <= 100\n"),
        "{once}"
    );
    assert!(
        once.contains(
            "pub type InternalNote = Note\n    where self.visibility == Visibility::Internal\n    else \"an internal note could become public\"\n"
        ),
        "{once}"
    );
    assert!(
        once.contains(
            "fn ratio(a: Int, b: Int) -> Int requires b != 0 else \"b must not be zero\" {"
        ),
        "{once}"
    );
    assert!(
        once.contains(
            "fn clamp(x: Int) -> Int\n    requires x > -1000\n    ensures result >= 0\n{\n"
        ),
        "{once}"
    );
    // The canonical text still compiles.
    let _ = compile(&once);
}
