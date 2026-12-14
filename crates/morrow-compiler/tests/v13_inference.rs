//! Morrow 1.3 collection inference: seeded list, map, `if`, and `match` literals, and the
//! `List + List` diagnostic with its `.concat` fix.

// Test-only code: assertions, panics, and direct indexing are intended.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::{V, run, verify};
use morrow_bytecode::Program;
use morrow_compiler::{CompileOptions, compile_sources_with_options};
use morrow_core::{Applicability, Diagnostic, SourceSet};

fn try_compile(src: &str) -> Result<Program, Vec<Diagnostic>> {
    let mut set = SourceSet::new();
    set.add("main", src).unwrap();
    compile_sources_with_options(&set, "main", &CompileOptions::default())
}

#[track_caller]
fn eval(src: &str) -> V {
    let program = try_compile(src).unwrap_or_else(|d| panic!("unexpected diagnostics: {d:#?}"));
    verify(&program);
    run(&program, "main", vec![]).unwrap()
}

#[track_caller]
fn errors(src: &str) -> Vec<Diagnostic> {
    try_compile(src).expect_err("expected a compile error")
}

#[test]
fn list_literals_take_their_type_from_the_first_context_free_element() {
    assert_eq!(
        eval("pub fn main() -> Int { let xs = [[], [1, 2]]\n xs[1].len() + xs[0].len() }"),
        V::Int(2)
    );
    assert_eq!(
        eval("pub fn main() -> Int { let xs = [None, Some(4)]\n xs[1].unwrap_or(0) }"),
        V::Int(4)
    );
    assert_eq!(
        eval("pub fn main() -> Int { let xs = [Some([]), Some([\"a\"])]\n xs.len() }"),
        V::Int(2)
    );
}

#[test]
fn map_literals_take_their_value_type_from_the_first_context_free_value() {
    assert_eq!(
        eval("pub fn main() -> Int { let m = [\"a\": [], \"b\": [1]]\n m[\"b\"].len() }"),
        V::Int(1)
    );
}

#[test]
fn branches_take_their_type_from_a_context_free_branch() {
    assert_eq!(
        eval("pub fn main() -> Int { let xs = if false { [] } else { [1, 2] }\n xs.len() }"),
        V::Int(2)
    );
    let src = "fn f(o: Option<Int>) -> Int {\n\
               let xs = match o { None => [], Some(x) => [x, x] }\n\
               xs.len()\n}\n\
               pub fn main() -> Int { f(Some(3)) * 10 + f(None) }";
    assert_eq!(eval(src), V::Int(20));
}

#[test]
fn genuinely_ambiguous_literals_still_need_an_annotation() {
    let codes = |src: &str| -> Vec<&'static str> { errors(src).iter().map(|d| d.code).collect() };
    assert_eq!(
        codes("pub fn main() -> Int { let xs = [[], []]\n xs.len() }"),
        ["E0201"]
    );
    assert_eq!(
        codes("pub fn main() -> Int { let xs = [None]\n xs.len() }"),
        ["E0201"]
    );
    assert_eq!(
        codes("pub fn main() -> Int { let xs = [Ok(1), Err(\"e\")]\n xs.len() }"),
        ["E0201"]
    );
}

#[test]
fn list_plus_list_suggests_concat_with_a_machine_applicable_fix() {
    let src = "pub fn main() -> Int { let a = [\"x\"]\n let b = a + [\"night_only\"]\n b.len() }";
    let diags = errors(src);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    let diag = &diags[0];
    assert_eq!(diag.code, "E0204");
    let fix = diag.fixes.first().expect("a fix");
    assert_eq!(fix.applicability, Applicability::MachineApplicable);
    let mut fixed = src.to_owned();
    let mut edits = fix.edits.clone();
    edits.sort_by_key(|e| core::cmp::Reverse(e.span.start));
    for edit in edits {
        let (s, e) = (
            usize::try_from(edit.span.start).unwrap(),
            usize::try_from(edit.span.end).unwrap(),
        );
        fixed.replace_range(s..e, &edit.new_text);
    }
    assert!(fixed.contains("a.concat([\"night_only\"])"), "{fixed}");
    assert_eq!(eval(&fixed), V::Int(2));
}

#[test]
fn list_add_assign_points_at_concat_and_push() {
    let diags = errors("pub fn main() -> Int { let mut xs = [1]\n xs += [2]\n xs.len() }");
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code, "E0204");
    let hint = diags[0].hint.clone().unwrap_or_default();
    assert!(
        hint.contains("xs.concat(") && hint.contains("xs.push("),
        "{hint}"
    );
}

#[test]
fn a_fix_must_not_erase_parentheses() {
    let diags = errors("pub fn main() -> List<Int> { ([1]) + ([2]) }");
    assert_eq!(diags[0].code, "E0204");
    assert_eq!(diags[0].fixes.len(), 0);
}

#[test]
fn inferred_constant_depth_is_checked_before_emission() {
    let src = format!(
        "const N = {}0{}\npub fn main() {{}}",
        "[".repeat(33),
        "]".repeat(33)
    );
    assert_eq!(errors(&src)[0].code, "E0111");
}

#[test]
fn later_seeds_do_not_change_evaluation_order_or_match_priority() {
    let src = r"
pub fn main() -> Int {
    let mut n = 0
    let m = [{ n += 1
        n }: [], { n += 1
        n }: [2]]
    let x = match n { 2 => [], _ => [1] }
    x.len() + m[1].len() * 10 + m[2].len()
}
";
    assert_eq!(eval(src), V::Int(1));
}
