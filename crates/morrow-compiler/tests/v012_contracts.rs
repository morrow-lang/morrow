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

pub fn parse(x: Int) -> Option<Int> {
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

// ============================================================================
// v1.0 soundness regressions (council review)
// ============================================================================

const POSITIVE: &str = "\
type Positive = Int where self > 0

type Percent = Int where self >= 0 && self <= 100

fn take(p: Positive) -> Int {
    p
}

fn takes(p: Percent) -> Int {
    p
}
";

/// Compile `POSITIVE` followed by `body` and return the diagnostics (none when it compiles).
fn diags_with(body: &str) -> Vec<Diagnostic> {
    let text = format!("{POSITIVE}\n{body}");
    try_compile_with(&[("main", &text)], true)
        .err()
        .unwrap_or_default()
}

#[track_caller]
fn assert_code(body: &str, code: &str) -> Diagnostic {
    let diags = diags_with(body);
    diags
        .iter()
        .find(|d| d.code == code)
        .cloned()
        .unwrap_or_else(|| panic!("expected {code} for:\n{body}\ngot {diags:#?}"))
}

#[track_caller]
fn assert_clean(body: &str) {
    let diags = diags_with(body);
    assert!(
        diags.is_empty(),
        "expected no diagnostics for:\n{body}\ngot {diags:#?}"
    );
}

// ----- B1: narrowed variants with unknown payloads are not equal ----------------------------

#[test]
fn narrowed_some_values_with_unknown_payloads_are_not_equal() {
    // Both are `Some(_)` after the guard, but nothing is known about the payloads, so
    // `a == b` is not provably true and the `else` branch is reachable.
    let diag = assert_code(
        "\
pub fn f(a: Option<Int>, b: Option<Int>) -> Int {
    if a != None && b != None {
        if a == b { 0 } else { takes(500) }
    } else {
        0
    }
}
",
        "E0410",
    );
    assert_eq!(
        diag.message,
        "value does not satisfy refined type `Percent`"
    );
}

#[test]
fn inequality_with_an_unknown_some_does_not_narrow_to_none() {
    // `a != b` with `b` = `Some(_)` (payload unknown) says nothing about `a`'s variant.
    assert_code(
        "\
pub fn g(a: Option<Int>, b: Option<Int>) -> Int {
    if b != None && a != b {
        match a {
            Some(_) => takes(500),
            None => 0,
        }
    } else {
        0
    }
}
",
        "E0410",
    );
}

#[test]
fn known_payloads_still_compare() {
    assert_clean(
        "\
pub fn h() -> Int {
    let a = Some(3)
    let b = Some(3)
    if a == b { 0 } else { takes(500) }
}

pub fn k(a: Option<Int>) -> Int {
    if a != None {
        match a {
            Some(n) => n,
            None => takes(500),
        }
    } else {
        0
    }
}
",
    );
}

// ----- B2: assignments to refined fields and refined records ---------------------------------

const CFG: &str = "\
record R {
    p: Positive,
}

record Cfg {
    p: Percent,
}

record Raw {
    p: Int,
}

type Valid = Raw where self.p > 0

record Outer {
    inner: Valid,
}

fn any(x: Int) -> Int {
    x
}

fn use_valid(v: Valid) -> Int {
    v.p
}
";

#[test]
fn assigning_a_refined_field_is_checked() {
    let diag = assert_code(
        &format!(
            "{CFG}
pub fn f() -> Int {{
    let mut r = R(p: 1)
    r.p = 0
    take(r.p)
}}
"
        ),
        "E0410",
    );
    assert_eq!(
        diag.message,
        "value does not satisfy refined type `Positive`"
    );
    assert!(
        diag.notes.iter().any(|n| n.contains("R.p")) || diag.label.is_some(),
        "{diag:#?}"
    );
}

#[test]
fn compound_assignment_to_a_refined_field_is_checked() {
    assert_code(
        &format!(
            "{CFG}
pub fn f() -> Int {{
    let mut c = Cfg(p: 50)
    c.p += 1000
    takes(c.p)
}}
"
        ),
        "E0410",
    );
    // An unknown increment cannot be proven either.
    assert_code(
        &format!(
            "{CFG}
pub fn g(n: Int) -> Int {{
    let mut c = Cfg(p: 50)
    c.p += n
    takes(c.p)
}}
"
        ),
        "E0410",
    );
}

#[test]
fn assigning_into_a_refined_record_field_rechecks_its_predicate() {
    let diag = assert_code(
        &format!(
            "{CFG}
pub fn f() -> Int {{
    let mut o = Outer(inner: Raw(p: 5))
    o.inner.p = any(-1)
    use_valid(o.inner)
}}
"
        ),
        "E0410",
    );
    assert_eq!(
        diag.message,
        "cannot prove value satisfies refined type `Valid`"
    );
    // A definite violation is reported as such.
    let diag = assert_code(
        &format!(
            "{CFG}
pub fn g() -> Int {{
    let mut o = Outer(inner: Raw(p: 5))
    o.inner.p = -1
    use_valid(o.inner)
}}
"
        ),
        "E0410",
    );
    assert_eq!(diag.message, "value does not satisfy refined type `Valid`");
}

#[test]
fn assigning_into_a_host_policy_field_is_e0412() {
    let text = format!(
        "{TOOLS}
pub record Batch {{
    note: InternalNote,
    count: Int,
}}

pub extern fn post_batch(batch: Batch) -> Bool

pub fn send() -> Bool {{
    let mut batch = Batch(
        note: PostReplyInput(ticket_id: \"T-1\", body: \"b\", visibility: PostReplyInputVisibility::Internal),
        count: 1,
    )
    batch.note.visibility = PostReplyInputVisibility::Public
    post_batch(batch)
}}
"
    );
    let diags = errors_in(&[("main", &text)]);
    let diag = diags
        .iter()
        .find(|d| d.code == "E0412" || d.code == "E0410")
        .unwrap_or_else(|| panic!("{diags:#?}"));
    assert_eq!(
        diag.message, "an internal note could become public",
        "{diag:#?}"
    );
}

#[test]
fn valid_field_updates_still_compile() {
    assert_clean(&format!(
        "{CFG}
pub fn f(n: Int) -> Int {{
    let mut c = Cfg(p: 50)
    c.p = 70
    c.p += 10
    c.p -= 80
    let mut o = Outer(inner: Raw(p: 5))
    o.inner.p = 9
    if n > 0 {{
        o.inner.p = n
    }}
    takes(c.p) + use_valid(o.inner)
}}
"
    ));
}

// ----- #3: effects of match guards and fold initializers ------------------------------------

#[test]
fn match_guard_effects_reach_later_arms() {
    assert_code(
        "\
pub fn f() -> Int {
    let mut x = 1
    match true {
        true if { x = 0; false } => 5,
        _ => take(x),
    }
}
",
        "E0410",
    );
}

#[test]
fn fold_initializer_effects_persist() {
    let diag = assert_code(
        "\
pub fn f(xs: List<Int>) -> Int {
    let mut x = 1
    let total = xs.fold({ x = 0; 0 }, |acc, i| acc + i)
    take(x) + total
}
",
        "E0410",
    );
    assert_eq!(
        diag.message,
        "value does not satisfy refined type `Positive`"
    );
}

// ----- B4: the prover is linear in condition chains and respects its budget -----------------

#[test]
fn long_condition_chains_prove_quickly() {
    let conds: Vec<String> = (0..25).map(|i| format!("x > {i}")).collect();
    let body = format!(
        "pub fn f(x: Int) -> Int {{\n    if {} {{ take(x) }} else {{ 0 }}\n}}\n",
        conds.join(" && ")
    );
    let text = format!("{POSITIVE}\n{body}");
    let start = std::time::Instant::now();
    let program = compile(&text);
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(200),
        "25 conjuncts took {elapsed:?}"
    );
    assert_eq!(run(&program, "f", vec![V::Int(30)]), Ok(V::Int(30)));

    // Alternating `&&` / `||` nesting used to re-evaluate both sides at every level too.
    let mut cond = String::from("x > 0");
    for i in 1..40 {
        let op = if i % 2 == 0 { "&&" } else { "||" };
        cond = format!("({cond}) {op} x > {i}");
    }
    let text =
        format!("{POSITIVE}\npub fn g(x: Int) -> Int {{\n    if {cond} {{ 1 }} else {{ 0 }}\n}}\n");
    let start = std::time::Instant::now();
    let _ = compile(&text);
    assert!(
        start.elapsed() < std::time::Duration::from_millis(200),
        "alternating chain took {:?}",
        start.elapsed()
    );
}

// ----- B3 / B5: no refinement is silently dropped --------------------------------------------

#[track_caller]
fn assert_e0413(body: &str, written: &str, place: &str) {
    let diags = diags_with(body);
    let found: Vec<&Diagnostic> = diags.iter().filter(|d| d.code == "E0413").collect();
    assert_eq!(
        found.len(),
        1,
        "expected one E0413 for:\n{body}\ngot {diags:#?}"
    );
    assert_eq!(
        found[0].message,
        format!("refined type `{written}` cannot be {place} in v1.0"),
        "{body}"
    );
    assert!(
        found[0]
            .hint
            .as_deref()
            .is_some_and(|h| h.contains(&format!("{written}.of(value)"))),
        "{:#?}",
        found[0]
    );
}

#[test]
fn nested_refinements_are_checked_at_construction_and_mutation() {
    for body in [
        "pub fn bad() -> List<Positive> { [1, 0] }",
        "pub fn bad() -> Option<Percent> { Some(101) }",
        "pub fn bad() -> Result<Percent, Positive> { Err(0) }",
        "pub fn bad(x: Int) -> List<Positive> { [x] }",
        "pub fn bad() { let mut xs: List<Positive> = [2]\n xs.push(0) }",
        "pub fn bad() { let mut xs: List<Positive> = [2]\n xs[0] = 0 }",
        "pub fn bad() { let mut xs: List<Positive> = [2]\n xs[0] -= 2 }",
        "pub fn bad() { let mut xs: List<Positive> = [2]\n xs = [0] }",
        "pub fn bad() { let mut xs: List<Positive> = [2]\n let _ = xs.set(0, 0) }",
        "pub fn bad() { let mut xs: Map<String,Positive> = [:]\n let _ = xs.insert(\"x\", 0) }",
        "record S { xs: List<Positive> = [] }\npub fn bad() { let mut s=S()\n s.xs.push(0) }",
        "record S { xs: List<Positive> = [0] }\npub fn bad() -> S { S() }",
        "record S { xs: List<Positive> = [] }\npub fn bad() -> S { S(..S(), xs: [0]) }",
        "enum E { P(Positive) }\npub fn bad() -> E { E::P(0) }",
        "extern fn submit(xs: List<Positive>)\npub fn bad() { submit([0]) }",
        "fn need(xs: List<Positive>) {}\npub fn bad() { need([0]) }",
        "fn id<T>(v:T)->T {v}\npub fn bad() -> List<Positive> { id([0]) }",
        "pub fn bad() -> List<Positive> { [1].map(|x| 0) }",
        "pub fn bad(v: Result<Int, Int>) -> Result<Int, Positive> { Ok(v?) }",
        "pub fn bad() { let _: List<Positive> = [0] }",
        "pub fn bad() { let _: Positive = 0 }",
        "record S { n:Int }\ntype Valid = S where self.n > 0\npub fn bad() { let mut xs: List<Valid> = [S(n:1)]\n xs[0].n = 0 }",
    ] {
        assert_code(body, "E0410");
    }
}

/// Annotated `let` bindings inside `requires` / `ensures` clauses and `where` predicates get
/// the same proof as in a function body, whether named or `_`.
#[test]
fn refined_lets_in_clauses_and_predicates_are_proven() {
    let use_q = "fn use_q(q: Q) -> Int { q }\npub fn main() -> Int { 1 }";
    let broken = [
        "pub fn bad(x: Int) -> Int requires { let _: Positive = 0\n true } { x }".to_owned(),
        "pub fn bad(x: Int) -> Int requires { let y: Positive = -1\n y > 0 || true } { x }"
            .to_owned(),
        "pub fn bad() -> Int ensures { let r: Positive = result\n r > 0 } { 0 }".to_owned(),
        "pub fn bad() -> Int ensures { let _: Positive = result - 1\n true } { 1 }".to_owned(),
        format!("type Q = Int where {{ let y: Positive = 0\n self > y }}\n{use_q}"),
        format!("type Q = Int where {{ let _: Percent = 101\n self > 0 }}\n{use_q}"),
    ];
    let unprovable = [
        "pub fn bad(x: Int) -> Int requires { let y: Positive = x\n true } { x }".to_owned(),
        "pub fn bad(x: Int) -> Int requires { let _: Positive = x\n true } { x }".to_owned(),
        "pub fn bad(x: Int) -> Int ensures { let r: Positive = result\n true } { x }".to_owned(),
        "pub fn bad(x: Int) -> Int ensures { let _: Positive = result\n true } { x }".to_owned(),
        format!("type Q = Int where {{ let y: Positive = self\n true }}\n{use_q}"),
        format!("type Q = Int where {{ let _: Positive = self\n true }}\n{use_q}"),
        // Unused aliases are proven at their declaration too.
        "type Q = Int where { let _: Positive = self\n true }\npub fn main() -> Int { 1 }"
            .to_owned(),
    ];
    for body in broken.iter().chain(&unprovable) {
        let diag = assert_code(body, "E0410");
        let text = format!("{POSITIVE}\n{body}");
        let value = cut(&text, diag.span);
        assert!(
            !value.is_empty() && body.contains(value),
            "E0410 should point at the bound value in:\n{body}\ngot {diag:#?}"
        );
    }
    for body in &broken {
        let diag = assert_code(body, "E0410");
        assert!(
            diag.message.starts_with("value does not satisfy"),
            "{body}: {diag:#?}"
        );
    }
    for body in &unprovable {
        let diag = assert_code(body, "E0410");
        assert!(
            diag.message.starts_with("cannot prove"),
            "{body}: {diag:#?}"
        );
    }

    let provable = "\
type Big = Positive where { let y: Positive = self\n let _: Percent = 50\n y > 10 }

type Small = Int where { let _: Positive = 1\n self < 5 }

fn need_big(b: Big) -> Int { b }

pub fn guarded(x: Int) -> Int
    requires x > 0
    requires { let y: Positive = x\n let _: Percent = 7\n y < 100 }
    ensures { let r: Positive = result\n let _: Positive = r\n r == x }
{
    x
}

pub fn chained(x: Int) -> Int requires x > 0 && { let y: Positive = x\n y < 100 } { x }

pub fn small(s: Small) -> Int { s }

pub fn big() -> Int {
    match Big.of(20) {
        Some(b) => need_big(b),
        None => 0,
    }
}
";
    assert_clean(provable);
    let p = compile(&format!("{POSITIVE}\n{provable}"));
    assert_eq!(run(&p, "guarded", vec![V::Int(5)]), Ok(V::Int(5)));
    assert!(trapped(&run(&p, "guarded", vec![V::Int(0)])));
    assert_eq!(run(&p, "chained", vec![V::Int(99)]), Ok(V::Int(99)));
    assert!(trapped(&run(&p, "chained", vec![V::Int(100)])));
    assert_eq!(run(&p, "small", vec![V::Int(3)]), Ok(V::Int(3)));
    assert!(trapped(&run(&p, "small", vec![V::Int(7)])));
    assert_eq!(run(&p, "big", vec![]), Ok(V::Int(20)));
}

/// A predicate that reaches its own alias again through a call's refined result terminates
/// in the prover (it learns nothing from the re-entry) and, at runtime, hits the call-depth
/// limit instead of looping.
#[test]
fn predicates_that_reach_their_own_alias_terminate() {
    let p = compile(
        "type Q = Int where if self == 1 { true } else { f() > 0 }\nfn f() -> Q { 1 }\npub fn main() -> Int { 1 }",
    );
    assert_eq!(run(&p, "main", vec![]), Ok(V::Int(1)));
    // `mk`'s result needs `mk(1) > 0`, which only `mk`'s own result type could tell.
    let diag = error(
        "type Q = Int where mk(self) > 0\nfn mk(x: Int) -> Q { 1 }\npub fn main() -> Int { 3 }",
        "E0410",
    );
    assert!(diag.message.starts_with("cannot prove"), "{diag:#?}");
    // Re-entry inside a `let` obligation of the predicate itself is unknown, not proven.
    let diag = error(
        "type Q = Int where { let _: Q = self\n true }\npub fn main() -> Int { 3 }",
        "E0410",
    );
    assert!(diag.message.starts_with("cannot prove"), "{diag:#?}");
    let _ = compile(
        "type Q = Int where self > 0 && again(self)\nfn again(x: Int) -> Bool { Q.of(x) != None }\npub fn main(x: Q) -> Int { x }",
    );
    // A constant is checked against the alias in progress by evaluating the predicate
    // once more (no obligations, so no deeper re-entry): `1` takes the first branch.
    let p = compile(
        "type Q = Int where if self == 1 { true } else {\n    let _: Q = 1\n    self > 0\n}\npub fn main(x: Q) -> Int { x }",
    );
    assert_eq!(run(&p, "main", vec![V::Int(2)]), Ok(V::Int(2)));
    assert_eq!(run(&p, "main", vec![V::Int(-1)]), Err(TRAP.to_owned()));
    // ... and a constant outside the alias is a definite violation.
    let diag = error(
        "type Q = Int where if self == 1 { true } else {\n    let _: Q = 0\n    self > 0\n}\npub fn main(x: Q) -> Int { x }",
        "E0410",
    );
    assert!(!diag.message.starts_with("cannot prove"), "{diag:#?}");
    // A value that depends on `self` still re-enters as unknown.
    let diag = error(
        "type Q = Int where if self == 1 { true } else {\n    let _: Q = self - 1\n    self > 0\n}\npub fn main(x: Q) -> Int { x }",
        "E0410",
    );
    assert!(diag.message.starts_with("cannot prove"), "{diag:#?}");
}

/// Every runtime check validates a value's refined fields and enum payloads before the
/// predicate of its alias, so a predicate may rely on them like a function body does.
#[test]
fn predicate_bindings_trust_validated_fields() {
    let record = "record R { n: Positive, xs: List<Positive> = [] }\nenum E { P(Positive), N }\n";
    let bodies = [
        "type Q = R where {\n    let v: Positive = self.n\n    100 / v > 1\n}\npub fn main(x: Q) -> Int { x.n }",
        "type Q = R where {\n    let _: Positive = self.n\n    true\n}\npub fn main(x: Q) -> Int { x.n }",
        "type Q = R where self.xs.all(|x| take(x) > 0)\npub fn main(x: Q) -> Int { x.n }",
        "type Q = E where match self {\n    E::P(n) => take(n) > 0,\n    E::N => true,\n}\npub fn main(x: Q) -> Int { 1 }",
    ];
    for body in bodies {
        assert_clean(&format!("{record}{body}"));
    }
    // The field check runs first: `R(0)` never reaches the division in the predicate.
    let p = compile(&format!("{POSITIVE}\n{record}{}", bodies[0]));
    let r = |n: i64| V::Rec(2, vec![V::Int(n), V::List(vec![])]);
    assert_eq!(run(&p, "main", vec![r(2)]), Ok(V::Int(2)));
    assert_eq!(run(&p, "main", vec![r(0)]), Err(TRAP.to_owned()));
    assert_eq!(run(&p, "main", vec![r(100)]), Err(TRAP.to_owned()));
    // Only refined declarations give facts: a plain `Int` field still needs a guard.
    assert_code(
        "record S { n: Int }\ntype Q = S where {\n    let v: Positive = self.n\n    true\n}\npub fn main(x: Q) -> Int { x.n }",
        "E0410",
    );
}

/// The `ensures` clauses of a returned `Type.of(x)` are checked per outcome: a fact drawn
/// from `result` in the `Some` case does not mix with the `None` case.
#[test]
fn ensures_of_a_returned_of_keep_the_some_and_none_outcomes_apart() {
    let text = format!(
        "{POSITIVE}
pub fn main(x: Int) -> Option<Int>
    ensures {{
        let v = result.unwrap_or(0)
        match result {{
            Some(_) => {{
                let _: Positive = v
                true
            }},
            None => true,
        }}
    }}
{{
    Positive.of(x)
}}
"
    );
    let p = compile(&text);
    assert_eq!(run(&p, "main", vec![V::Int(2)]), Ok(V::some(V::Int(2))));
    assert_eq!(run(&p, "main", vec![V::Int(0)]), Ok(V::none()));
    // Without the `Some` guard the `None` outcome binds 0 and is still rejected.
    assert_code(
        "pub fn main(x: Int) -> Option<Int>\n    ensures {\n        let _: Positive = result.unwrap_or(0)\n        true\n    }\n{\n    Positive.of(x)\n}",
        "E0410",
    );
}

/// Only the result of a returned `Type.of(x)` gets its `Some` payload tagged: a `return`
/// inside the argument is checked like any other. Splitting the result into its outcomes
/// never turns an outcome the prover cannot rule out into a definite failure.
#[test]
fn returned_of_outcomes_are_checked_without_inventing_facts_or_failures() {
    // `return Some(0)` from inside the argument is not a `Positive.of` result.
    let diag = assert_code(
        "pub fn main() -> Option<Positive> {\n    Positive.of(if true { return Some(0) } else { 1 })\n}",
        "E0410",
    );
    assert!(
        diag.message.starts_with("value does not satisfy"),
        "{diag:#?}"
    );
    assert_code(
        "pub fn main() -> Option<Int>\n    ensures match result { Some(n) => { let _: Positive = n\n true }, None => true }\n{\n    Positive.of(if true { return Some(0) } else { 1 })\n}",
        "E0410",
    );
    // `positive` is opaque to the prover, so `None` is possible as far as it knows: the
    // postcondition is unknown (checked at runtime), not definitely broken.
    let text = "fn positive(n: Int) -> Bool { n > 0 }\ntype P = Int where positive(self)\npub fn main() -> Option<Int>\n    ensures result != None\n{\n    P.of(1)\n}";
    assert_clean(text);
    let p = compile(text);
    assert_eq!(run(&p, "main", vec![]), Ok(V::some(V::Int(1))));
    // A binding that fails only on one outcome is unprovable, not a definite violation.
    let diag = assert_code(
        "fn positive(n: Int) -> Bool { n > 0 }\ntype P = Int where positive(self)\npub fn main() -> Option<Int>\n    ensures {\n        let _: Positive = result.unwrap_or(0)\n        true\n    }\n{\n    P.of(1)\n}",
        "E0410",
    );
    assert!(diag.message.starts_with("cannot prove"), "{diag:#?}");
    // A result that definitely breaks the postcondition is still reported.
    assert_code(
        "pub fn main() -> Option<Int>\n    ensures result == None\n{\n    Positive.of(1)\n}",
        "E0421",
    );
    // The return refinement is checked per outcome too: `Some` carries a positive
    // payload and `None` gives `-1`, so neither is `0`.
    let text = "type Q = Option<Int> where self.unwrap_or(-1) != 0\npub fn main(x: Int) -> Q { Positive.of(x) }";
    assert_clean(text);
    let p = compile(&format!("{POSITIVE}\n{text}"));
    for n in [3, 0, -2] {
        assert!(run(&p, "main", vec![V::Int(n)]).is_ok());
    }
    // A failure on every outcome stays definite: `g(0)` breaks `requires` either way.
    assert_code(
        "fn g(x: Int) -> Bool requires x > 0 { true }\npub fn main(x: Int) -> Option<Int>\n    ensures g(0)\n{\n    Positive.of(x)\n}",
        "E0420",
    );
    assert_code(
        "type Q = Option<Int> where self.unwrap_or(0) > 0\npub fn main(x: Int) -> Q { Positive.of(x) }",
        "E0410",
    );
    // `Some` breaks the second clause and `None` the first: no clause fails everywhere.
    assert_clean(
        "fn g(x: Int) -> Bool\n    requires x >= 0\n    requires x <= 0\n{ true }\npub fn main(x: Int) -> Option<Int>\n    ensures g(result.unwrap_or(-1))\n{ Positive.of(x) }",
    );
}

/// Values entering from the host are checked inside out: a record's refined fields before
/// the predicate of the alias it has, so a predicate (and every function it calls) only
/// sees validated fields. An invalid field traps `AssertionFailed` at the field check.
#[test]
fn boundaries_check_refined_fields_before_the_predicate() {
    let text = format!(
        "{POSITIVE}
record R {{ n: Positive }}

fn g(r: R) -> Bool {{
    let v: Positive = r.n
    100 / v > 1
}}

type Q = R where g(self)

extern fn fetch() -> Q

pub fn main(x: Q) -> Int {{
    x.n * 10
}}

pub fn fetched() -> Int {{
    fetch().n
}}

pub fn listed(xs: List<Q>) -> Int {{
    xs.len()
}}
"
    );
    let p = compile(&text);
    let r = |n: i64| V::Rec(2, vec![V::Int(n)]);
    assert_eq!(run(&p, "main", vec![r(2)]), Ok(V::Int(20)));
    // The field check runs first: the predicate never divides by zero.
    assert_eq!(run(&p, "main", vec![r(0)]), Err(TRAP.to_owned()));
    // Valid field, failing predicate.
    assert_eq!(run(&p, "main", vec![r(100)]), Err(TRAP.to_owned()));
    assert_eq!(
        run(&p, "listed", vec![V::List(vec![r(2), r(0)])]),
        Err(TRAP.to_owned())
    );
    for (n, expected) in [(2, Ok(V::Int(2))), (0, Err(TRAP.to_owned()))] {
        let mut host = |_: &str, _: Vec<V>| -> Result<V, String> { Ok(r(n)) };
        assert_eq!(run_with(&p, "fetched", vec![], &mut host), expected);
    }
}

/// `ensures` clauses see a returned `Type.of(x)` with the same facts as any later use.
#[test]
fn ensures_sees_the_payload_of_a_returned_of() {
    let text = format!(
        "{POSITIVE}
// `%` gives no interval, so only the `Some` tag of `Even.of` proves the payload.
type Even = Int where self % 2 == 0

pub fn tail_of(x: Int) -> Option<Int>
    ensures match result {{
        Some(n) => {{ let _: Even = n\n true }},
        None => true,
    }}
{{
    Even.of(x)
}}

pub fn early_of(x: Int) -> Option<Int>
    ensures match result {{
        Some(n) => {{ let p: Even = n\n p % 2 == 0 }},
        None => true,
    }}
{{
    if x > 100 {{
        return Even.of(x - 200)
    }}
    if x > 50 {{ Even.of(x) }} else {{ None }}
}}

pub fn typed(x: Int) -> Option<Even> {{
    Even.of(x)
}}
"
    );
    let p = compile(&text);
    assert_eq!(run(&p, "tail_of", vec![V::Int(2)]), Ok(V::some(V::Int(2))));
    assert_eq!(run(&p, "tail_of", vec![V::Int(3)]), Ok(V::none()));
    assert_eq!(
        run(&p, "early_of", vec![V::Int(250)]),
        Ok(V::some(V::Int(50)))
    );
    assert_eq!(
        run(&p, "early_of", vec![V::Int(60)]),
        Ok(V::some(V::Int(60)))
    );
    assert_eq!(run(&p, "early_of", vec![V::Int(61)]), Ok(V::none()));
    assert_eq!(run(&p, "typed", vec![V::Int(1)]), Ok(V::none()));
    // Without the `Some` narrowing the payload is still unproven.
    assert_code(
        "type Even = Int where self % 2 == 0\npub fn bad(x: Int) -> Option<Int>\n    ensures match result {\n        Some(n) => { let _: Even = n\n true },\n        None => true,\n    }\n{\n    Some(x)\n}",
        "E0410",
    );
}

/// Each wildcard binding finds its annotation by span in constant time: checking grows
/// linearly with the number of bindings.
#[test]
fn many_wildcard_bindings_check_in_linear_time() {
    let time = |n: usize| {
        let lets = "    let _: Positive = 1\n".repeat(n);
        let text = format!(
            "{POSITIVE}\ntype Q = Int where {{\n{lets}    true\n}}\npub fn main() -> Int {{ 1 }}\n"
        );
        (0..2)
            .map(|_| {
                let start = std::time::Instant::now();
                let _ = compile(&text);
                start.elapsed()
            })
            .min()
            .unwrap()
    };
    let small = time(2_000);
    let large = time(32_000);
    assert!(
        large < small * 40,
        "16x the bindings took {large:?} against {small:?}"
    );
}

/// An alias chain longer than 64 links is rejected with `E0111` in any declaration order.
/// Before, aliases resolved earlier were memoized past the depth limit, and the 65th
/// predicate of a chain was dropped without a diagnostic.
#[test]
fn alias_chains_beyond_the_limit_are_rejected_in_any_order() {
    use core::fmt::Write as _;
    // `P0 = Int where self > 0`, then each `P(n) = P(n-1) where true` (or a plain alias).
    let chain = |links: usize, refined: bool, reversed: bool| {
        let mut decls = vec![String::from("type P0 = Int where self > 0")];
        for n in 1..=links {
            let tail = if refined { " where true" } else { "" };
            decls.push(format!("type P{n} = P{}{tail}", n - 1));
        }
        if reversed {
            decls.reverse();
        }
        let mut text = decls.join("\n");
        writeln!(
            text,
            "\nrecord R {{ n: P{links} }}\npub fn host(x: R) -> Int {{ x.n }}"
        )
        .unwrap();
        if refined {
            writeln!(
                text,
                "pub fn of(x: Int) -> Int {{ match P{links}.of(x) {{ Some(n) => n, None => -1 }} }}"
            )
            .unwrap();
        }
        text
    };
    for refined in [true, false] {
        for reversed in [false, true] {
            let text = chain(64, refined, reversed);
            let diags = errors_in(&[("main", &text)]);
            assert!(
                diags.iter().any(|d| d.code == "E0111"),
                "refined {refined}, reversed {reversed}: {diags:#?}"
            );
            // At the limit every predicate is kept, the innermost one included.
            let p = compile(&chain(63, refined, reversed));
            assert_eq!(
                run(&p, "host", vec![V::Rec(2, vec![V::Int(0)])]),
                Err(TRAP.to_owned())
            );
            assert_eq!(
                run(&p, "host", vec![V::Rec(2, vec![V::Int(3)])]),
                Ok(V::Int(3))
            );
            if refined {
                assert_eq!(run(&p, "of", vec![V::Int(0)]), Ok(V::Int(-1)));
            }
        }
    }
}

/// Saving and joining the prover's state at each branch costs time for what the branch
/// changed, not for every local in scope: many branching statements check in near-linear
/// time.
#[test]
fn many_branching_statements_check_in_near_linear_time() {
    use core::fmt::Write as _;
    let source = |n: usize| {
        let mut body = String::new();
        for i in 0..n {
            let stmt = match i % 3 {
                0 => "if x > 0 { Some(x) } else { None }",
                1 => "match o { Some(v) => v, None => 0 }",
                _ => "Positive.of(x)",
            };
            writeln!(body, "    let a{i} = {stmt}").unwrap();
        }
        format!("pub fn main(x: Int) -> Int {{\n    let o = Positive.of(x)\n{body}    1\n}}\n")
    };
    let time = |text: &str| {
        let start = std::time::Instant::now();
        assert_eq!(diags_with(text), Vec::new());
        start.elapsed()
    };
    let (small_text, large_text) = (source(1_000), source(8_000));
    // Interleaved, best of five: a busy machine slows single runs, not the best one.
    let (mut small, mut large) = (std::time::Duration::MAX, std::time::Duration::MAX);
    for _ in 0..5 {
        small = small.min(time(&small_text));
        large = large.min(time(&large_text));
    }
    // Linear is 8x (about 11x measured); the quadratic state copies this replaced took
    // about 150x.
    assert!(
        large < small * 32,
        "8x the statements took {large:?} against {small:?}"
    );
}

/// Narrowing one field of a record shares the other fields with the state before the
/// branch, so a record with many fields and a branch per field checks in near-linear time.
#[test]
fn narrowing_many_record_fields_checks_in_near_linear_time() {
    // Linear is 8x; copying the whole record at each branch took about 50x.
    assert_record_narrowing_near_linear("", "");
}

/// A guard `r.b && ...` narrows nothing on its false branch, so the join after each branch
/// forgets the record's shape. Rebuilding that shape shares one all-unknown field vector
/// instead of building one per branch, which took about 70x for 8x the fields.
#[test]
fn guarded_narrowing_of_many_record_fields_checks_in_near_linear_time() {
    assert_record_narrowing_near_linear("    b: Bool,\n", "r.b && ");
}

/// Check that a record with 8x the fields, each narrowed by `if {guard}r.fN > 0`, takes
/// under 32x as long (best of five interleaved runs).
fn assert_record_narrowing_near_linear(extra_field: &str, guard: &str) {
    use core::fmt::Write as _;
    let source = |n: usize| {
        let (mut fields, mut body) = (String::from(extra_field), String::new());
        for i in 0..n {
            writeln!(fields, "    f{i}: Int,").unwrap();
            writeln!(body, "    if {guard}r.f{i} > 0 {{ acc += take(r.f{i}) }}").unwrap();
        }
        format!(
            "record R {{\n{fields}}}\npub fn main(r: R) -> Int {{\n    let mut acc = 0\n{body}    acc\n}}\n"
        )
    };
    let time = |text: &str| {
        let start = std::time::Instant::now();
        assert_eq!(diags_with(text), Vec::new());
        start.elapsed()
    };
    let (small_text, large_text) = (source(256), source(2_048));
    let (mut small, mut large) = (std::time::Duration::MAX, std::time::Duration::MAX);
    for _ in 0..5 {
        small = small.min(time(&small_text));
        large = large.min(time(&large_text));
    }
    assert!(
        large < small.saturating_mul(32),
        "8x the fields took {large:?} against {small:?}"
    );
}

/// Each link of this chain calls a function returning the previous link twice, so
/// assuming the outer alias afresh reaches every link exponentially often. It used to run
/// out of steps in every function taking the outer alias and then report what only
/// narrowing proves. The facts of a fresh value are now computed once per alias.
#[test]
fn facts_of_alias_chains_with_calls_are_assumed_once() {
    use core::fmt::Write as _;
    let mut chain =
        String::from("type C0 = Int where self > 0\ntype AtLeast1 = Int where self >= 1\n");
    for k in 1..=12 {
        let prev = k - 1;
        writeln!(chain, "fn m{k}(x: C{prev}) -> C{prev} {{ x }}").unwrap();
        writeln!(
            chain,
            "type C{k} = C{prev} where m{k}(self) > 0 && m{k}(self) < 1000000"
        )
        .unwrap();
    }
    let mut users = chain.clone();
    for i in 0..40 {
        writeln!(users, "pub fn use{i}(x: C12) -> AtLeast1 {{ x }}").unwrap();
    }
    assert_clean(&users);
    // Shared facts stay exact: nothing about C12 bounds it above 1.
    assert_code(
        &format!("{chain}type Over5 = Int where self > 5\npub fn bad(x: C12) -> Over5 {{ x }}"),
        "E0410",
    );
}

/// A refinement check runs the chain inside out and each predicate only once the inner
/// ones held, so a predicate's `self` may be passed where an inner alias is expected:
/// at `Type.of`, in element checks of decoded JSON (list items, map keys, payloads), and
/// with `self` copied into a local first. Nothing beyond the inner chain is assumed.
#[test]
fn inlined_checks_give_self_the_inner_chain() {
    let chain = "fn p1(x: Int) -> Bool { x > 0 }
type A1 = Int where p1(self)
fn p2(x: A1) -> Bool { x > 1 }
type A2 = A1 where p2(self)
fn p3(x: A2) -> Bool { x > 2 }
type A3 = A2 where {
    let y = self
    p3(y) && p2(self)
}
fn s1(x: String) -> Bool { !x.is_empty() }
type K1 = String where s1(self)
fn s2(x: K1) -> Bool { x != \"a\" }
type K2 = K1 where s2(self)
";
    for body in [
        "pub fn m(x: Int) -> Int { match A2.of(x) { Some(v) => v, None => 0 } }",
        "pub fn m(x: Int) -> Int { match A3.of(x) { Some(v) => v, None => 0 } }",
        "pub fn m(t: String) -> Int {
    let r: Result<A3, String> = t.parse_json()
    match r { Ok(v) => v, Err(_) => 0 }
}",
        "pub fn m(t: String) -> Int {
    let r: Result<List<A3>, String> = t.parse_json()
    match r { Ok(xs) => xs.len(), Err(_) => 0 }
}",
        "pub fn m(t: String) -> Int {
    let r: Result<Map<K2, Option<A2>>, String> = t.parse_json()
    match r { Ok(xs) => xs.len(), Err(_) => 0 }
}",
    ] {
        assert_clean(&format!("{chain}{body}"));
    }
    let program = compile(&format!(
        "{chain}pub fn m(x: Int) -> Int {{ match A3.of(x) {{ Some(v) => v, None => 0 }} }}"
    ));
    for (n, want) in [(5, 5), (3, 3), (2, 0), (0, 0), (-4, 0)] {
        assert_eq!(run(&program, "m", vec![V::Int(n)]), Ok(V::Int(want)));
    }
    // `self` is the inner chain, not the alias being checked or anything unrelated.
    for pred in ["q(self)", "p2(self) && q(self)"] {
        assert_code(
            &format!(
                "{chain}fn q(x: B) -> Bool {{ x > 3 }}
type B = A2 where {pred}
pub fn m(x: Int) -> Int {{ match B.of(x) {{ Some(v) => v, None => 0 }} }}"
            ),
            "E0410",
        );
    }
    assert_code(
        &format!(
            "{chain}type Big = Int where self > 100
fn q(x: Big) -> Bool {{ x > 3 }}
type B = A2 where q(self)
pub fn m(x: Int) -> Int {{ match B.of(x) {{ Some(v) => v, None => 0 }} }}"
        ),
        "E0410",
    );
}

/// Aliases linked through function results nest predicate assumptions: assuming `A0`
/// assumes `f0()`'s `A1`, and so on. Each level can hold an expression at the parser's
/// full nesting depth, which used to overflow the stack after about 55 links. The nesting
/// is now bounded, and the worst shapes found check in a 2 MiB thread with 200 links.
#[test]
fn predicates_linked_through_results_check_in_a_small_stack() {
    use core::fmt::Write as _;
    let source = |wrap: &dyn Fn(String) -> String| {
        let mut text = String::new();
        for i in 0..200 {
            let core = wrap(format!("f{i}()"));
            writeln!(text, "type A{i} = Int where self > 0 && {core} > 0").unwrap();
            writeln!(text, "fn f{i}() -> A{} {{ 1 }}", i + 1).unwrap();
        }
        text.push_str("type A200 = Int where self > 0\npub fn main(x: A0) -> Int { x }\n");
        text
    };
    let sums = source(&|e| format!("{e}{}", "+0".repeat(62)));
    let lists = source(&|mut e| {
        for _ in 0..60 {
            e = format!("[{e}].len()");
        }
        e
    });
    let handle = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            assert_eq!(diags_with(&sums), Vec::new());
            // Only the first link's facts are needed; the rest is unknown, never proven.
            let _ = diags_with(&lists);
        })
        .unwrap();
    handle.join().unwrap();
}

/// Aliases in a ring whose predicates call functions returning the next alias reach an
/// alias in progress, which used to keep their facts from being reused: every function
/// taking one spent its whole step budget on its parameter. Facts are now kept with the
/// in-progress aliases they depended on, so 80 such functions cost about as much as 80
/// functions taking `Int`.
#[test]
fn functions_taking_an_alias_of_a_predicate_ring_check_cheaply() {
    use core::fmt::Write as _;
    let source = |param: &str| {
        let mut text = String::new();
        for i in 0..8 {
            writeln!(
                text,
                "type A{i} = Int where self > 0 && (if self == 1 {{ true }} else {{ f{i}() > 0 && f{i}() > 0 }})"
            )
            .unwrap();
            writeln!(text, "fn f{i}() -> A{} {{ 1 }}", (i + 1) % 8).unwrap();
        }
        for u in 0..80 {
            writeln!(text, "pub fn u{u}(x: {param}) -> Int {{ 0 }}").unwrap();
        }
        text
    };
    let time = |text: &str| {
        let start = std::time::Instant::now();
        assert_eq!(diags_with(text), Vec::new());
        start.elapsed()
    };
    let (ring, plain) = (source("A0"), source("Int"));
    let (mut with_ring, mut without) = (std::time::Duration::MAX, std::time::Duration::MAX);
    for _ in 0..3 {
        with_ring = with_ring.min(time(&ring));
        without = without.min(time(&plain));
    }
    // About 2x now (each function still tags its parameter); spending each function's
    // budget took about 11x in a debug build, and proving the ring itself took 80 ms.
    assert!(
        with_ring < without * 4 + std::time::Duration::from_millis(20),
        "ring parameters took {with_ring:?} against {without:?}"
    );
}

/// The facts of each alias are computed before any walk, after the aliases its predicate
/// reaches through refined call results, so they do not depend on declaration order. With
/// facts computed at first use instead, the nesting bound cut `f0`'s chain short when the
/// aliases were declared outermost first, and its return was rejected.
#[test]
fn alias_facts_do_not_depend_on_declaration_order() {
    use core::fmt::Write as _;
    let source = |links: usize, last: i64, reversed: bool| {
        let mut types: Vec<String> = (0..links)
            .map(|i| format!("type A{i} = Int where self == f{i}()"))
            .collect();
        types.push(format!("type A{links} = Int where self == {last}"));
        if reversed {
            types.reverse();
        }
        let mut text = types.join("\n");
        for i in 0..links {
            let vis = if i == 0 { "pub " } else { "" };
            write!(text, "\n{vis}fn f{i}() -> A{} {{ 1 }}", i + 1).unwrap();
        }
        text
    };
    for links in [5, 6, 20] {
        for reversed in [false, true] {
            assert_clean(&source(links, 1, reversed));
            // Every function returns 1, which breaks the last link and so every one.
            let diags = diags_with(&source(links, 2, reversed));
            assert_eq!(diags.len(), links, "{diags:#?}");
            assert!(
                diags
                    .iter()
                    .all(|d| d.code == "E0410" && d.message.starts_with("value does not")),
                "{diags:#?}"
            );
        }
    }
}

/// `E0 = true`, `En = (if E(n-1) { true } else { true })`: costly to assume.
fn tautology(n: usize) -> String {
    let mut e = String::from("true");
    for _ in 0..n {
        e = format!("(if {e} {{ true }} else {{ true }})");
    }
    e
}

/// A predicate too costly for the old up-front budget left `A6`'s facts to its first use,
/// where the nesting bound decided by declaration order. Every alias's facts now come from
/// the up-front computation alone, with a function's budget.
#[test]
fn costly_predicates_at_the_end_of_a_chain_do_not_depend_on_order() {
    let mut types: Vec<String> = (1..6)
        .map(|i| format!("type A{i} = Int where self == f{i}()"))
        .collect();
    types.push(format!(
        "type A6 = Int where self == 1 && {} == true",
        tautology(10)
    ));
    let fns = "pub fn f0() -> A1 { 1 }\nfn f1() -> A2 { 1 }\nfn f2() -> A3 { 1 }\nfn f3() -> A4 { 1 }\nfn f4() -> A5 { 1 }\nfn f5() -> A6 { 1 }";
    for reversed in [false, true] {
        let mut order = types.clone();
        if reversed {
            order.reverse();
        }
        assert_clean(&format!("{}\n{fns}", order.join("\n")));
    }
}

/// Aliases on a dependency cycle first know only each other's tags, then share the facts
/// of the previous round. Knowing only tags lost `A`'s own bounds, so `B`'s lower bound
/// (`self >= f()` with `f() -> A`) and the `Positive` return were unprovable.
#[test]
fn aliases_on_a_cycle_share_their_facts() {
    let decls = [
        "type A = Int where self >= 1 && self <= 5 && (self == 1 || self == g())",
        "type B = Int where self >= f()",
    ];
    let rest = "fn f() -> A { 1 }\nfn g() -> B { 5 }\npub fn main(x: B) -> Positive { x }";
    for order in [[0, 1], [1, 0]] {
        let types: Vec<&str> = order.iter().map(|&i| decls[i]).collect();
        assert_clean(&format!("{}\n{rest}", types.join("\n")));
    }
    // Shared facts stay true: `B` is only known to be at least 1.
    assert_code(
        &format!(
            "{}\n{}\nfn f() -> A {{ 1 }}\nfn g() -> B {{ 5 }}\npub fn main(x: B) -> Percent {{ x }}",
            decls[0], decls[1]
        ),
        "E0410",
    );
}

/// Each alias's facts start from its parent's, so a costly predicate at the root of a
/// chain is assumed once, not again for every alias below it.
#[test]
fn chain_links_share_their_parents_facts() {
    use core::fmt::Write as _;
    let source = |children: usize| {
        let mut text = format!(
            "type A0 = Int where self > 0 && {} == true\n",
            tautology(13)
        );
        for i in 1..=12 {
            writeln!(text, "type A{i} = A{} where true", i - 1).unwrap();
        }
        for i in 0..children {
            writeln!(text, "type B{i} = A12 where true").unwrap();
        }
        text.push_str("pub fn main(x: Int) -> Int { x }\n");
        text
    };
    let time = |text: &str| {
        let start = std::time::Instant::now();
        assert_eq!(diags_with(text), Vec::new());
        start.elapsed()
    };
    let (few, many) = (source(1), source(64));
    let (mut small, mut large) = (std::time::Duration::MAX, std::time::Duration::MAX);
    for _ in 0..3 {
        small = small.min(time(&few));
        large = large.min(time(&many));
    }
    // About 1.8x now (the 63 extra aliases add about 0.2 ms in a release build);
    // re-assuming `A0` for each child cost about 4x. Under a loaded test run 2x was too
    // tight.
    assert!(
        large < small * 3,
        "64 children took {large:?} against {small:?}"
    );
}

/// A call inside a clause or predicate must prove its arguments' refinements like any call.
#[test]
fn refined_call_arguments_in_clauses_and_predicates_are_proven() {
    for body in [
        "pub fn bad(x: Int) -> Int requires take(0) > 0 { x }",
        "pub fn bad(x: Int) -> Int ensures take(result) > 0 { x }",
        "type Q = Int where take(self) > 0\nfn use_q(q: Q) -> Int { q }",
    ] {
        assert_code(body, "E0410");
    }
    assert_clean(
        "pub fn good(x: Int) -> Int requires x > 0 && take(x) > 0 ensures take(result) > 0 { x }",
    );
    assert_clean("type Q = Positive where take(self) > 1\nfn use_q(q: Q) -> Int { q }");
}

#[test]
fn nested_refinements_flow_through_aliases_patterns_loops_and_methods() {
    let source = format!(
        r"{POSITIVE}
type Ports = List<Positive>
record R {{ ports: Ports = [1, 2] }}
enum Input {{ Tcp(Positive), NoneHere }}
pub fn first(xs: Ports) -> Positive {{ xs[0] }}
pub fn from_enum(input: Input) -> Positive {{
    match input {{
        Input::Tcp(n) => n,
        Input::NoneHere => 1,
    }}
}}
pub fn keep(input: Option<Positive>) -> Positive {{
    match input {{
        Some(n) => n,
        None => 1,
    }}
}}
pub fn test_ports(xs: Ports) -> Ports {{
    let mut ports: Ports = xs
    ports.push(1)
    ports[0] = 5
    for p in ports {{ let _ = take(p) }}
    ports.filter(|n| n > 0).map(|p| p)
}}
pub fn read(r: R) -> Positive {{ first(r.ports) }}
pub fn destructure(r: R) -> Positive {{ let R(ports) = r
 ports[0] }}
pub fn ok(x: Int) -> Option<Positive> {{ Positive.of(x) }}
"
    );
    let p = compile(&source);
    assert_eq!(
        run(&p, "first", vec![V::List(vec![V::Int(1)])]),
        Ok(V::Int(1))
    );
    assert!(trapped(&run(&p, "first", vec![V::List(vec![V::Int(0)])])));
    assert!(trapped(&run(&p, "keep", vec![V::some(V::Int(0))])));
    assert_eq!(run(&p, "keep", vec![V::none()]), Ok(V::Int(1)));
}

#[test]
fn unsupported_nested_positions_are_rejected() {
    for body in [
        "pure fn accepts(xs: List<Positive>) -> Bool { true }\npub fn bad() requires accepts([0]) {}",
        "enum E { P(Positive) }\npub fn bad() requires E::P(0) == E::P(0) {}",
        "type Bad = List<Positive> where self.len() > 0",
        "type Bad = Map<Positive, String> where self.len() > 0",
        "type Ports=List<Positive>\nconst BAD:Ports = [0]",
        "const BAD: Map<Positive, String> = [0: \"a\"]",
        "pub fn bad(xs:List<List<Int>>) { let _=xs.map(|p: List<Positive>| p) }",
        "test \"bad\"(p:List<Positive>) { assert(true) }",
        "test \"bad\"(m:Map<Positive, String>) { assert(true) }",
    ] {
        assert_code(body, "E0413");
    }
}

#[test]
fn refined_types_in_unenforced_positions_are_e0413() {
    assert_e0413(
        "const HALF: Percent = 50\n",
        "Percent",
        "used as the type of a constant",
    );
    assert_e0413(
        "pub fn f(xs: List<Int>) -> List<Int> {\n    xs.map(|x: Percent| x)\n}\n",
        "Percent",
        "used as a lambda or mock parameter type",
    );
    assert_e0413(
        "test \"percent\"(p: Percent) {\n    assert(p >= 0)\n}\n",
        "Percent",
        "used as a property test parameter type",
    );
}

#[test]
fn refined_types_in_enforced_positions_still_compile() {
    assert_clean(
        "\
record Gauge {
    level: Percent,
}

type Level = Percent

extern fn set(level: Level) -> Percent

fn ident<T>(x: T) -> T {
    x
}

pub fn f(x: Int) -> Int {
    let checked = Percent.of(x)
    let gauge = match checked {
        Some(p) => Gauge(level: p),
        None => Gauge(level: 0),
    }
    let level: Level = ident(gauge).level
    takes(set(level))
}
",
    );
}

const INGRESS: &str = "\
type Percent = Int where self >= 0 && self <= 100

record Line {
    sku: String,
    cents: Percent,
}

record Order {
    lines: List<Line>,
    best: Option<Line>,
}

fn takes(p: Percent) -> Int {
    p
}

pub fn first(line: Line) -> Int {
    takes(line.cents)
}

pub fn total(order: Order) -> Int {
    order.lines.fold(0, |acc, l| acc + takes(l.cents))
}

extern fn load() -> Line

pub fn loaded() -> Int {
    takes(load().cents)
}

test \"lines are percentages\"(line: Line) {
    assert(takes(line.cents) <= 100)
}
";

/// `Line(sku: \"s\", cents: n)` as a host value (`Line` is the first user type).
fn line(cents: i64) -> V {
    V::Rec(2, vec![V::s("s"), V::Int(cents)])
}

#[test]
fn host_arguments_with_refined_record_fields_are_checked_in_the_prologue() {
    let program = compile(INGRESS);
    assert_eq!(run(&program, "first", vec![line(50)]), Ok(V::Int(50)));
    // `pub fn f(r: R)` receiving `{p: 0}`-style input: the nested field is checked.
    assert!(trapped(&run(&program, "first", vec![line(500)])));
    assert!(trapped(&run(&program, "first", vec![line(-1)])));

    let order = |lines: Vec<V>, best: V| V::Rec(3, vec![V::List(lines), best]);
    assert_eq!(
        run(
            &program,
            "total",
            vec![order(vec![line(10), line(20)], V::none())]
        ),
        Ok(V::Int(30))
    );
    // A refined field inside a list element or an `Option` payload is checked too.
    assert!(trapped(&run(
        &program,
        "total",
        vec![order(vec![line(10), line(500)], V::none())]
    )));
    assert!(trapped(&run(
        &program,
        "total",
        vec![order(vec![line(10)], V::some(line(101)))]
    )));
}

#[test]
fn host_results_with_refined_record_fields_are_checked_after_the_call() {
    let program = compile(INGRESS);
    let mut ok = |_: &str, _: Vec<V>| -> Result<V, String> { Ok(line(12)) };
    assert_eq!(
        run_with(&program, "loaded", vec![], &mut ok),
        Ok(V::Int(12))
    );
    let mut bad = |_: &str, _: Vec<V>| -> Result<V, String> { Ok(line(512)) };
    assert!(trapped(&run_with(&program, "loaded", vec![], &mut bad)));
}

#[test]
fn generated_test_inputs_with_refined_fields_are_discarded() {
    let program = compile_with(&[("main", INGRESS)], true);
    let test = test_fn(&program, "lines are percentages");
    assert_eq!(program.funcs[test as usize].sig.ret, TypeRef::Bool);
    let mut host = no_host;
    let none = BTreeMap::new();
    assert_eq!(
        run_func(&program, test, vec![line(40)], &mut host, &none),
        Ok(V::Bool(true))
    );
    assert_eq!(
        run_func(&program, test, vec![line(4000)], &mut host, &none),
        Ok(V::Bool(false))
    );
}

#[test]
fn host_policy_inside_a_record_argument_is_checked_statically_and_at_runtime() {
    // Ids: PostReplyInput = 2, PostReplyInputVisibility = 3, Batch = 4.
    let text = format!(
        "{TOOLS}
pub record Batch {{
    note: InternalNote,
    count: Int,
}}

pub extern fn post_batch(batch: Batch) -> Bool

pub extern fn next_batch() -> Batch

pub fn relay() -> Bool {{
    post_batch(next_batch())
}}

pub fn forward(batch: Batch) -> Bool {{
    post_batch(batch)
}}
"
    );
    let program = compile(&text);
    let note = |visibility: u8| {
        V::Rec(
            2,
            vec![
                V::s("T-1"),
                V::s("b"),
                V::Var(3, visibility, vec![]),
                V::Bool(false),
            ],
        )
    };
    let batch = |visibility: u8| V::Rec(4, vec![note(visibility), V::Int(1)]);

    let mut posted = Vec::new();
    let mut host = |name: &str, _args: Vec<V>| -> Result<V, String> {
        posted.push(name.to_owned());
        Ok(V::Bool(true))
    };
    assert_eq!(
        run_with(&program, "forward", vec![batch(1)], &mut host),
        Ok(V::Bool(true))
    );
    // A public note from the host traps in the prologue, before `post_batch` runs.
    assert!(trapped(&run_with(
        &program,
        "forward",
        vec![batch(0)],
        &mut host
    )));
    assert_eq!(posted, vec!["post_batch"]);

    // A public note returned by the host traps after `next_batch`, before `post_batch`.
    let mut calls = Vec::new();
    let mut host = |name: &str, _: Vec<V>| -> Result<V, String> {
        calls.push(name.to_owned());
        Ok(if name == "next_batch" {
            batch(0)
        } else {
            V::Bool(true)
        })
    };
    assert!(trapped(&run_with(&program, "relay", vec![], &mut host)));
    assert_eq!(calls, vec!["next_batch"]);
}

#[test]
fn parse_json_rejects_refined_field_violations() {
    let text = "\
type Percent = Int where self >= 0 && self <= 100

record Cfg {
    p: Percent,
}

fn takes(p: Percent) -> Int {
    p
}

pub fn load(text: String) -> Result<Int, String> {
    let c: Cfg = text.parse_json()?
    Ok(takes(c.p))
}
";
    let program = compile(text);
    // `parse_json` checks the decoded value and returns this `Err` instead of `Ok` when a
    // refined field fails; `crates/morrow` and the CLI run the JSON codec end to end.
    assert!(
        program
            .strings
            .iter()
            .any(|s| s == "JSON value does not satisfy the refined fields of `Cfg`"),
        "{:?}",
        program.strings
    );
    // Without refined fields, `parse_json` lowers exactly as before.
    let plain = compile(
        &text
            .replace("p: Percent,", "p: Int,")
            .replace("takes(c.p)", "c.p"),
    );
    assert!(
        !plain
            .strings
            .iter()
            .any(|s| s.starts_with("JSON value does not satisfy"))
    );
}

#[test]
fn functions_past_the_step_budget_keep_earlier_facts_and_check_the_rest() {
    // About 234,000 abstract steps: past the 200,000-step function budget. (Only
    // diagnostics are checked: emitting a 13,000-statement function is slow in debug builds.)
    let filler: String = (0..13_000)
        .map(|_| "        a = x + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1\n")
        .collect();
    let big = |tail: &str| {
        format!(
            "{POSITIVE}\ntype Name = String where self.byte_len() > 0\nfn named(n: Name) -> Int {{ 1 }}\npub fn big(x: Int, s: String) -> Int {{\n    if x > 0 {{\n        let mut a = 0\n{filler}        {tail} + a\n    }} else {{\n        0\n    }}\n}}\n"
        )
    };
    let start = std::time::Instant::now();
    // Obligations past the budget are still checked: a definite violation is reported.
    let diags = errors_in(&[("main", &big("take(0)"))]);
    let violation = diags.iter().find(|d| d.code == "E0410").unwrap();
    assert_eq!(
        violation.message,
        "value does not satisfy refined type `Positive`"
    );
    // Facts established before the budget ran out (`x > 0`) still hold, and a literal
    // still proves: only the definite violation is reported.
    let text = big("take(5) + take(x) + take(0)");
    let diags = errors_in(&[("main", &text)]);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(cut(&text, diags[0].span), "0");
    // Past the budget, a condition or pattern that only reads locals, fields, lengths and
    // literals still narrows, but one that needs evaluating (`2 + 3`) does not, and the
    // diagnostic says why.
    let text = big(
        "take(0) + (if x > 5 { take(x - 5) } else { 1 }) + (match x { 6..20 => take(x - 5), _ => 1 }) + (if s.byte_len() > 0 { named(s) } else { 1 })",
    );
    let diags = errors_in(&[("main", &text)]);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(cut(&text, diags[0].span), "0");
    let text = big("take(5) + (if x > 2 + 3 { take(x - 5) } else { 0 })");
    let diags = errors_in(&[("main", &text)]);
    let found: Vec<&Diagnostic> = diags.iter().filter(|d| d.code == "E0410").collect();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(cut(&text, found[0].span), "x - 5");
    assert!(
        found[0].notes.iter().any(|n| n.contains("step budget")),
        "{:#?}",
        found[0]
    );
    assert!(
        start.elapsed() < std::time::Duration::from_secs(20),
        "took {:?}",
        start.elapsed()
    );
}

#[test]
fn match_guard_mutating_local_scrutinee_is_visible_to_later_patterns() {
    let text = "
type P = Int where self > 0
fn take(p: P) -> Int { p }

pub fn main() -> Int {
    let mut x = 1
    match x {
        1 if {
            x = 0
            false
        } => 5,
        0 => take(0),
        _ => 2,
    }
}
";
    let diags = errors_in(&[("main", text)]);
    assert!(
        diags.iter().any(|d| d.code == "E0410"),
        "expected E0410 when guard mutates scrutinee `x` to 0: {diags:#?}"
    );
}

#[test]
fn indexed_field_assignment_evaluates_index_before_rhs() {
    let text = "
type P = Int where self > 0
record R { p: P }
fn take(p: P) -> Int { p }

pub fn main() -> Int {
    let mut x = 1
    let mut xs = [R(p: 1)]
    xs[{
        x = 0
        0
    }].p = x
    take(xs[0].p)
}
";
    let diags = errors_in(&[("main", text)]);
    assert!(
        diags.iter().any(|d| d.code == "E0410"),
        "expected E0410 when index mutates `x` to 0 before rhs read: {diags:#?}"
    );
}

#[test]
fn bare_local_compound_assignment_loads_lhs_before_rhs() {
    let text = "
type P = Int where self > 0
fn take(p: P) -> Int { p }

pub fn main() -> Int {
    let mut x: P = 1
    x += {
        x = 5
        -1
    }
    take(x)
}
";
    let diags = errors_in(&[("main", text)]);
    assert!(
        diags.iter().any(|d| d.code == "E0410"),
        "expected E0410 for `x += {{ x = 5; -1 }}` (1 + -1 = 0): {diags:#?}"
    );
}

#[test]
fn mutating_methods_on_refined_collection_fields_are_checked() {
    // Repro mm1: popping from a refined NonEmpty list field.
    let mm1 = "
type NonEmpty = List<Int> where self.len() > 0
record R { xs: NonEmpty }
fn mk(n: Int) -> NonEmpty { [n] }
fn count(xs: NonEmpty) -> Int { xs.len() }

pub fn main() -> Int {
    let mut r = R(xs: mk(1))
    let _ = r.xs.pop()
    count(r.xs)
}
";
    let diags = errors_in(&[("main", mm1)]);
    assert!(
        diags.iter().any(|d| d.code == "E0410"),
        "expected E0410 on `r.xs.pop()` for refined field `NonEmpty`: {diags:#?}"
    );

    // Repro mm3: inserting into a host-policy-refined map field emits E0412.
    let mm3 = "
type Allow = Map<String, Bool> where self.len() == 0 else \"allow map must stay empty\"
record Req { allow: Allow }
extern fn empty_allow() -> Allow
fn inner(a: Allow) -> Int { a.len() }

pub fn main() -> Int {
    let mut req = Req(allow: empty_allow())
    req.allow.insert(\"admin\", true)
    inner(req.allow)
}
";
    let diags = errors_in(&[("main", mm3)]);
    assert!(
        diags.iter().any(|d| d.code == "E0410"),
        "expected E0410 on `req.allow.insert(...)` for policy field `Allow`: {diags:#?}"
    );

    // Repro mm4: mutating a list field inside a refined enclosing record field.
    let mm4 = "
record Raw { xs: List<Int> }
type Valid = Raw where self.xs.len() > 0
record Outer { inner: Valid }
fn mk_valid() -> Valid { Raw(xs: [1]) }
fn take_valid(v: Valid) -> Int { v.xs.len() }

pub fn main() -> Int {
    let mut o = Outer(inner: mk_valid())
    let _ = o.inner.xs.pop()
    take_valid(o.inner)
}
";
    let diags = errors_in(&[("main", mm4)]);
    assert!(
        diags.iter().any(|d| d.code == "E0410"),
        "expected E0410 on `o.inner.xs.pop()` for refined enclosing record `Valid`: {diags:#?}"
    );
}

#[test]
fn nested_aliases_follow_the_declaring_module_and_validate_host_replies() {
    let program = compile_with(
        &[
            ("net", "pub type Port = Int where self > 0"),
            ("api", "import net\npub type Ports = List<net.Port>"),
            (
                "main",
                "import api\nextern fn fetch() -> api.Ports\npub fn read() -> api.Ports { fetch() }\npub fn first(xs: api.Ports) -> Int { xs[0] }",
            ),
        ],
        false,
    );
    for n in [0, 1] {
        let v = V::List(vec![V::Int(n)]);
        let mut host = |_: &str, _: Vec<V>| -> Result<V, String> { Ok(v.clone()) };
        let result = run_with(&program, "read", vec![], &mut host);
        assert_eq!(trapped(&result), n == 0);
        let first = run(&program, "first", vec![v]);
        assert_eq!(trapped(&first), n == 0);
    }
}

#[test]
fn nested_host_arguments_are_checked_before_dispatch() {
    let p = compile(
        "type Port = Int where self > 0\nextern fn submit(xs: List<Port>)\npub fn send(xs: List<Port>) { submit(xs) }",
    );
    let mut calls = 0;
    let mut host = |_: &str, _: Vec<V>| -> Result<V, String> {
        calls += 1;
        Ok(V::Unit)
    };
    for n in [1, 0] {
        let v = V::List(vec![V::Int(1), V::Int(n)]);
        assert_eq!(trapped(&run_with(&p, "send", vec![v], &mut host)), n == 0);
    }
    assert_eq!(calls, 1);
}

#[test]
fn failure_propagation_and_mixed_literals_preserve_nested_proofs() {
    compile(
        r"type Port = Int where self > 0 && self <= 65535
pub fn first(xs: List<Port>) -> Port { xs.get(0).unwrap_or(80) }
pub fn many(xs: List<Port>) -> List<Port> { xs.concat([80]) }
pub fn mapped(xs: List<Port>) -> List<Port> { xs.map(|x| if x > 100 { x } else { 80 }) }
pub fn maybe(o: Option<Int>) -> Option<Port> {
    let n = o?
    Port.of(n)
}
pub fn parse(text: String) -> Result<Port,String> {
    let _: Int = text.parse_json()?
    Ok(80)
}",
    );
    error(
        "type P=Int where self>0\npub fn bad(r:Result<Int,Int>)->Result<Int,P>{ Ok(r?) }",
        "E0410",
    );
}

#[test]
fn nested_alias_expansion_is_bounded_even_for_shallow_dags() {
    use std::fmt::Write as _;
    let mut source = String::from("type A0 = Int where self > 0\n");
    for i in 1..=25 {
        let prev = i - 1;
        writeln!(source, "type A{i} = Result<A{prev}, A{prev}>").unwrap();
        if i == 8 {
            let mut many = source.clone();
            for j in 0..550 {
                writeln!(many, "type B{j} = A8").unwrap();
            }
            error(&many, "E0111");
        }
    }
    error(&source, "E0111");
}

#[test]
fn declarations_check_nested_defaults_without_a_constructor() {
    for decl in [
        "record R { values: List<Even> = [3] }",
        "enum E { N(Even) } record R { value: E = E::N(3) }",
    ] {
        error(
            &format!("type Even = Int where self % 2 == 0\n{decl}\npub fn main() -> Int {{ 0 }}"),
            "E0410",
        );
    }
}

/// Time to check `text`, which must be clean: the best of three runs.
fn best_check_time(text: &str) -> std::time::Duration {
    best_time(text, |diags| assert_eq!(diags, Vec::new()))
}

/// Time to check `text` (the best of three runs), passing each run's diagnostics to `see`.
fn best_time(text: &str, see: impl Fn(Vec<Diagnostic>)) -> std::time::Duration {
    (0..3)
        .map(|_| {
            let start = std::time::Instant::now();
            let diags = diags_with(text);
            let time = start.elapsed();
            see(diags);
            time
        })
        .min()
        .unwrap()
}

/// Every alias over a long string literal shares the literal instead of copying it into
/// its facts, so `n` such aliases cost time and memory linear in the source. Each copied
/// it before: four times the aliases (and four times the literal) took about sixteen
/// times as long, and 2,048 of them over a 64 KiB literal held 265 MiB.
#[test]
fn aliases_share_long_string_facts() {
    use core::fmt::Write as _;
    let source = |n: usize| {
        let mut text = format!("type A = String where self == \"{}\"\n", "a".repeat(32 * n));
        for i in 0..n {
            writeln!(text, "type B{i} = A where true").unwrap();
        }
        text.push_str("pub fn main() -> Int { 1 }\n");
        text
    };
    let small = best_check_time(&source(512));
    let large = best_check_time(&source(2048));
    assert!(
        large < small * 8,
        "2,048 aliases took {large:?} against {small:?} for 512"
    );
}

/// `n` aliases on a cycle through calls: `A0` is between 1 and 5, and each next alias is
/// at least the previous one's function result, so `A{n-1}` is positive only once the
/// bound has gone all the way around.
fn bound_ring(n: usize, order: &[usize]) -> String {
    use core::fmt::Write as _;
    let last = n.saturating_sub(1);
    let mut decls: Vec<String> = vec![format!(
        "type A0 = Int where self >= 1 && self <= 5 && (self == 1 || self == f{last}())"
    )];
    for i in 1..n {
        decls.push(format!(
            "type A{i} = Int where self >= f{}() && self <= 5",
            i.saturating_sub(1)
        ));
    }
    let mut text = String::new();
    for &i in order {
        writeln!(text, "{}", decls[i]).unwrap();
    }
    writeln!(text, "fn f0() -> A0 {{ 1 }}").unwrap();
    for i in 1..n {
        writeln!(text, "fn f{i}() -> A{i} {{ 5 }}").unwrap();
    }
    text
}

/// Facts move one edge around a cycle per round, so a fixed number of rounds lost the
/// bound of a cycle longer than that: a five-member ring rejected the valid `main`. Rounds
/// now run until nothing changes, up to the cycle's length plus one.
#[test]
fn facts_go_all_the_way_around_a_cycle() {
    for n in [5, 12] {
        let forward: Vec<usize> = (0..n).collect();
        let mut orders = vec![forward.clone(), forward.iter().rev().copied().collect()];
        orders.push(forward.iter().map(|i| (i + 2) % n).collect());
        for order in orders {
            let ring = bound_ring(n, &order);
            let last = n.saturating_sub(1);
            assert_clean(&format!(
                "{ring}pub fn main(x: A{last}) -> Positive {{ x }}"
            ));
            // Still only what holds: `A{last}` can be 1.
            assert_code(
                &format!(
                    "type Two = Int where self >= 2\n{ring}pub fn main(x: A{last}) -> Two {{ x }}"
                ),
                "E0410",
            );
        }
    }
}

/// A cycle whose facts change in every round stops when its work runs out, at a fixed
/// number of assumptions per member, so a long cycle costs time linear in its length.
#[test]
fn cycles_whose_facts_keep_changing_check_in_linear_time() {
    use core::fmt::Write as _;
    let source = |n: usize| {
        let mut text = String::new();
        for i in 0..n {
            let prev = (i + n).saturating_sub(1) % n;
            writeln!(
                text,
                "type A{i} = Int where self >= f{prev}() + 1 && self <= 1000000"
            )
            .unwrap();
            writeln!(text, "fn f{i}() -> A{i} {{ 1000000 }}").unwrap();
        }
        text.push_str("pub fn main() -> Int { 1 }\n");
        text
    };
    // `f{i}` cannot show its result is above `f{prev}`'s, whatever the rounds learned.
    let errors = |diags: Vec<Diagnostic>| assert!(diags.iter().all(|d| d.code == "E0410"));
    let small = best_time(&source(100), errors);
    let large = best_time(&source(400), errors);
    assert!(
        large < small * 8,
        "400 members took {large:?} against {small:?} for 100"
    );
}

/// The up-front assumption and the declaration walk of a predicate have a predicate's
/// step budget, not a function's, so a predicate that exhausts it costs far less than a
/// function body that does. Four such aliases over a 200-variant enum took 5.8 s; the
/// alias keeps what it learned before the budget ran out (here `self != V::V0`).
#[test]
fn costly_predicates_have_a_predicates_budget() {
    use core::fmt::Write as _;
    let cond = |var: &str| {
        let mut e = format!("{var} == V::V1");
        for _ in 0..16 {
            e = format!("(if {e} {{ true }} else {{ true }})");
        }
        format!("{var} != V::V0 && {e}")
    };
    let variants: Vec<String> = (0..200).map(|i| format!("V{i}")).collect();
    let mut aliases = format!("enum V {{ {} }}\n", variants.join(", "));
    let mut functions = aliases.clone();
    for i in 0..4 {
        writeln!(aliases, "type A{i} = V where {}", cond("self")).unwrap();
        writeln!(
            functions,
            "pub fn g{i}(v: V) -> Positive {{ if {} {{ 1 }} else {{ 2 }} }}",
            cond("v")
        )
        .unwrap();
    }
    aliases.push_str("pub fn main() -> Int { 1 }\n");
    let (aliases_time, functions_time) = (best_check_time(&aliases), best_check_time(&functions));
    assert!(
        aliases_time * 5 < functions_time,
        "aliases took {aliases_time:?} against {functions_time:?} for functions"
    );
    // What was learned stands.
    assert_code(&format!("{aliases}pub fn bad() -> A0 {{ V::V0 }}"), "E0410");
}

/// Copying, narrowing and joining an enum value cost the same whatever the size of its
/// enum. Each step of a walk copied or rebuilt the set of possible variants before, so a
/// function over a 200-variant enum took about thirteen times as long as over three.
#[test]
fn enum_facts_cost_the_same_for_wide_enums() {
    let source = |count: usize| {
        let variants: Vec<String> = (0..count).map(|i| format!("V{i}")).collect();
        let mut cond = String::from("v == V::V1");
        for _ in 0..12 {
            cond = format!("(if {cond} {{ true }} else {{ true }})");
        }
        format!(
            "enum V {{ {} }}\npub fn g(v: V) -> Positive {{ if v != V::V0 && {cond} {{ 1 }} else {{ 2 }} }}\n",
            variants.join(", ")
        )
    };
    let narrow = best_check_time(&source(3));
    let wide = best_check_time(&source(200));
    assert!(
        wide < narrow * 2,
        "200 variants took {wide:?} against {narrow:?} for 3"
    );
}

/// A field scrutinee is evaluated once and every pattern tests that value, so a failed
/// guard that changes the field leaves later patterns matching the old value while the
/// field holds the new one. The prover narrowed the field by those patterns anyway and
/// accepted returning `E::B` as `Good`. A local scrutinee is read again for every arm, so
/// narrowing it stays right.
/// A guard that writes another field of the scrutinee's record leaves the scrutinee
/// field as it was, so later patterns still narrow it. A write to the field itself, to a
/// record containing it, or to the whole local may change it.
#[test]
fn guards_that_write_a_sibling_field_keep_the_scrutinee_narrowed() {
    let job = |write: &str| {
        format!(
            "record Job {{ priority: Int, attempts: Int }}
pub fn priority(n: Int, tries: Int) -> Positive {{
    let mut j = Job(priority: n, attempts: tries)
    match j.priority {{
        1..10 if {{
            {write}
            j.attempts > 2
        }} => 10,
        1..10 => j.priority,
        _ => 1,
    }}
}}"
        )
    };
    assert_clean(&job("j.attempts += 1"));
    let program = compile(&format!("{POSITIVE}\n{}", job("j.attempts += 1")));
    let call = |n: i64, tries: i64| run(&program, "priority", vec![V::Int(n), V::Int(tries)]);
    assert_eq!(call(5, 0), Ok(V::Int(5)));
    assert_eq!(call(5, 3), Ok(V::Int(10)));
    assert_eq!(call(0, 0), Ok(V::Int(1)));
    // Rebuilding the record from itself writes only the fields it sets.
    let rebuild = job("j = Job(..j, attempts: j.attempts + 1)");
    assert_clean(&rebuild);
    let program = compile(&format!("{POSITIVE}\n{rebuild}"));
    let call = |n: i64, tries: i64| run(&program, "priority", vec![V::Int(n), V::Int(tries)]);
    assert_eq!(call(5, 0), Ok(V::Int(5)));
    assert_eq!(call(5, 3), Ok(V::Int(10)));
    assert_eq!(call(0, 0), Ok(V::Int(1)));
    // The field itself, the whole record, and a rebuild from another record.
    assert_code(&job("j.priority -= 10"), "E0410");
    assert_code(
        &job("j = Job(priority: 0, attempts: j.attempts + 1)"),
        "E0410",
    );
    assert_code(&job("j = Job(..j, priority: 0)"), "E0410");
    assert_code(
        &job(
            "let other = Job(priority: 0, attempts: 0)\n            j = Job(..other, attempts: 1)",
        ),
        "E0410",
    );
    // A nested field: a sibling keeps the narrowing; the field, its record and the root
    // do not.
    let nested = |write: &str| {
        format!(
            "record Job {{ priority: Int, attempts: Int }}
record Queue {{ head: Job, size: Int }}
pub fn main(n: Int) -> Positive {{
    let mut q = Queue(head: Job(priority: n, attempts: 0), size: 1)
    match q.head.priority {{
        1..10 if {{
            {write}
            false
        }} => 10,
        1..10 => q.head.priority,
        _ => 1,
    }}
}}"
        )
    };
    assert_clean(&nested("q.head.attempts += 1"));
    assert_clean(&nested("q.size += 1"));
    assert_clean(&nested("q.head = Job(..q.head, attempts: 1)"));
    assert_clean(&nested("q = Queue(..q, size: 2)"));
    assert_code(
        &nested("q = Queue(..q, head: Job(priority: 0, attempts: 0))"),
        "E0410",
    );
    assert_code(&nested("q.head = Job(..q.head, priority: 0)"), "E0410");
    assert_code(&nested("q.head.priority = 0"), "E0410");
    assert_code(&nested("q.head = Job(priority: 0, attempts: 0)"), "E0410");
    assert_code(
        &nested("q = Queue(head: Job(priority: 0, attempts: 0), size: 0)"),
        "E0410",
    );
}

#[test]
fn match_patterns_narrow_a_place_only_until_a_guard_changes_it() {
    let decls = "enum E { A, B }\ntype Good = E where self == E::A\nrecord R { e: E }\nrecord O { inner: R }";
    let reproducer = format!(
        "{decls}
pub fn main() -> Good {{
    let mut r = R(e: E::A)
    match r.e {{
        E::A if {{
            r.e = E::B
            false
        }} => E::A,
        E::A => r.e,
        _ => E::A,
    }}
}}"
    );
    assert_code(&reproducer, "E0410");
    // A nested field.
    assert_code(
        &format!(
            "{decls}
pub fn main() -> Good {{
    let mut o = O(inner: R(e: E::A))
    match o.inner.e {{
        E::A if {{
            o.inner = R(e: E::B)
            false
        }} => E::A,
        E::A => o.inner.e,
        _ => E::A,
    }}
}}"
        ),
        "E0410",
    );
    // A local the guard reassigns: the second arm tests `-1` and does not match.
    let local = "pub fn main(y: Int) -> Int {
    let mut m = y
    match m {
        1..41 if {
            m = -1
            false
        } => 0,
        1..41 => {
            let p: Positive = m
            p
        }
        _ => 200,
    }
}";
    assert_clean(local);
    let program = compile(&format!(
        "{decls}
pub fn read(y: Int) -> Int {{
    let mut m = y
    match m {{
        1..41 if {{
            m = -1
            false
        }} => 0,
        1..41 => m,
        _ => 200,
    }}
}}"
    ));
    assert_eq!(run(&program, "read", vec![V::Int(5)]), Ok(V::Int(200)));
    assert_eq!(run(&program, "read", vec![V::Int(50)]), Ok(V::Int(200)));
    // Without a change to the place, patterns still narrow it.
    assert_clean(&format!(
        "{decls}
pub fn main(b: Bool) -> Good {{
    let mut r = R(e: E::A)
    if b {{
        r.e = E::B
    }}
    match r.e {{
        E::A if {{
            let t = 1
            t > 2
        }} => E::A,
        E::A => r.e,
        _ => E::A,
    }}
}}"
    ));
}

/// The other narrowing forms keep no fact about a place that the condition itself
/// changes: `&&` / `||` with a mutating right side, a `while` condition, and `if let` on a
/// place nothing changes (which still narrows).
#[test]
fn conditions_that_change_a_place_do_not_narrow_it() {
    let decls = "type One = Int where self == 1\nrecord R { n: Int }";
    for body in [
        "pub fn a(y: Int) -> Int {\n    let mut x = y\n    if x == 1 && {\n        x = 2\n        true\n    } {\n        let o: One = x\n        o\n    } else {\n        0\n    }\n}",
        "pub fn b(y: Int) -> Int {\n    let mut r = R(n: y)\n    if r.n != 1 || {\n        r.n = 2\n        false\n    } {\n        0\n    } else {\n        let o: One = r.n\n        o\n    }\n}",
        "pub fn c(y: Int) -> Int {\n    let mut r = R(n: y)\n    while r.n == 1 && {\n        r.n += 1\n        true\n    } {\n        let o: One = r.n\n    }\n    0\n}",
    ] {
        assert_code(&format!("{decls}\n{body}"), "E0410");
    }
    assert_clean(&format!(
        "{decls}\npub fn d(y: Int) -> Int {{\n    let r = R(n: y)\n    if let 1 = r.n {{\n        let o: One = r.n\n        o\n    }} else {{\n        0\n    }}\n}}"
    ));
}

/// Each construct nested as deep as the parser allows, inside `&&` chains that do and do
/// not short-circuit. Scanning a subtree for what it assigns once per enclosing node
/// visited loop conditions twice, so `while` nesting doubled the work per level (2.5 s at
/// 27 levels) outside the step budget. Doubling the depth must cost at most a bounded
/// factor more, plus at most one spent step budget: a condition nested inside conditions
/// is evaluated again to narrow by it, which the budget caps.
#[test]
fn nested_constructs_check_in_bounded_time_per_level() {
    type Wrap = fn(&str) -> String;
    let constructs: [(&str, usize, Wrap); 10] = [
        ("while", 25, |e| format!("{{ while {e} {{ }}\nfalse }}")),
        ("for", 16, |e| {
            format!("{{ for i in 0..1 {{ let _ = {e} }}\nfalse }}")
        }),
        ("if", 16, |e| {
            format!("(if {e} {{ true }} else {{ false }})")
        }),
        ("match", 16, |e| {
            format!("(match {e} {{ true => true, false => false }})")
        }),
        ("block", 25, |e| format!("{{ let b = {e}\nb }}")),
        ("and", 50, |e| format!("({e} && true)")),
        ("or", 50, |e| format!("({e} || false)")),
        ("closure", 12, |e| format!("[1].any(|v| {e})")),
        ("update", 10, |e| {
            format!("(R(..r, n: if {e} {{ 1 }} else {{ 0 }}).n > 0)")
        }),
        ("field", 12, |e| {
            format!("{{ r.n = if {e} {{ 1 }} else {{ 0 }}\nr.n > 0 }}")
        }),
    ];
    let program = |wrap: Wrap, depth: usize, seed: &str| {
        let mut e = seed.to_string();
        for _ in 0..depth {
            e = wrap(&e);
        }
        format!(
            "record R {{ n: Int }}
pub fn main(x: Int) -> Positive {{
    let mut a = x
    let mut r = R(n: x)
    let k = false && true && {e}
    let j = true && true && {e}
    if a > 0 {{ a }} else {{ 1 }}
}}"
        )
    };
    let parses =
        |diags: Vec<Diagnostic>| assert!(diags.iter().all(|d| d.code != "E0020"), "{diags:#?}");
    // One function walk that spends its whole step budget.
    let (_, _, nested_if) = constructs[2];
    let budget = best_time(&program(nested_if, 16, "x > 0"), parses);
    for (name, depth, wrap) in constructs {
        for seed in ["x > 0", "{ a += 1\na > 0 }"] {
            if name == "closure" && seed.contains('a') {
                continue; // a lambda cannot assign an outer local
            }
            let base = best_time(&program(wrap, 1, seed), parses);
            let half = best_time(&program(wrap, depth / 2, seed), parses);
            let full = best_time(&program(wrap, depth, seed), parses);
            assert!(
                full < half * 8 + base * 4 + budget * 2,
                "{name} with `{seed}`: depth {depth} took {full:?}, depth {} took {half:?}",
                depth / 2
            );
        }
    }
}

/// Joining or comparing recursive facts visits each pair of shared facts once, and at
/// most a fixed number of fact nodes in all. Two trees of eight-way enum values built
/// from copies of one value, six levels deep, took 181 MiB to join; comparing an
/// eight-level tree with itself took 2.5 s.
#[test]
fn recursive_facts_join_and_compare_in_bounded_time() {
    use core::fmt::Write as _;
    let source = |depth: usize| {
        let mut text = String::from(
            "enum E { L(Int), P(E, E, E, E, E, E, E, E) }\npub fn main(b: Bool) -> Positive {\n",
        );
        for (name, leaf) in [("x", 1), ("y", 2)] {
            writeln!(text, "    let mut {name} = E::L({leaf})").unwrap();
            for _ in 0..depth {
                writeln!(text, "    {name} = E::P({})", [name; 8].join(", ")).unwrap();
            }
        }
        text.push_str(
            "    let z = if b { x } else { y }\n    if x == x && z != y { 1 } else { 2 }\n}\n",
        );
        text
    };
    let shallow = best_check_time(&source(2));
    let deep = best_check_time(&source(12));
    assert!(
        deep < shallow * 4 + std::time::Duration::from_millis(20),
        "depth 12 took {deep:?} against {shallow:?} for depth 2"
    );
    // Facts past the work limit are unknown, never wrong: `z` may be `y`.
    assert_code(
        &source(12).replace(
            "if x == x && z != y { 1 } else { 2 }",
            "if z != y { 1 } else { 0 }",
        ),
        "E0410",
    );
}

/// A range check followed by a call and a list of exclusions: the call's argument is
/// proven from the bounds before it. Each `&&` level assumed its whole left side again,
/// so the walk was quadratic in the chain's length, ran out of the step budget at 38
/// exclusions, and its blind re-walk lost the bounds. Chains now cost linear time, and a
/// walk past its budget keeps the facts it has and goes on blindly.
#[test]
fn range_checks_with_many_exclusions_keep_their_bounds() {
    let ports = |n: usize| {
        let exclusions: Vec<String> = (0..n).map(|i| format!("self != {}", 1000 + i)).collect();
        format!(
            "type Port = Int where self > 0 && self <= 65535
fn allowed(p: Port) -> Bool {{ p != 25 }}
type PublicPort = Int where self > 0 && self <= 65535 && allowed(self) && {}
pub fn main(x: PublicPort) -> Int {{ x }}",
            exclusions.join(" && ")
        )
    };
    // 60 is as long as the parser's nesting limit allows.
    for n in [37, 38, 60] {
        assert_clean(&ports(n));
    }
    // A costly condition before the call exhausts the walk's budget; the bounds checked
    // before it still hold.
    let mut costly = String::from("self == 3");
    for _ in 0..10 {
        costly = format!("(if {costly} {{ true }} else {{ true }})");
    }
    assert_clean(&format!(
        "type Port = Int where self > 0 && self <= 65535
fn allowed(p: Port) -> Bool {{ p != 25 }}
type T = Int where self > 0 && self <= 65535 && {costly} && allowed(self)
pub fn main(x: T) -> Int {{ x }}"
    ));
    // The chain still narrows only what holds.
    assert_code(
        "type Port = Int where self > 0 && self <= 65535
fn allowed(p: Port) -> Bool { p != 25 }
type T = Int where self >= 0 && self != 1 && self != 2 && allowed(self)
pub fn main(x: T) -> Int { x }",
        "E0410",
    );
}
