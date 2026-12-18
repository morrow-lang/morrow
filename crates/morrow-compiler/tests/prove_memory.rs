//! The prover's working memory is bounded by one walk.
//!
//! Its per-node tables (what each expression may write) once lived for the whole run and
//! held a copy of every descendant's writes per ancestor, so 225 generic
//! specializations, each with eight inlined checks of a deeply nested predicate, took
//! 126 MiB where the base release took 32 MiB. This file holds one test so that the
//! process's peak memory is this program's alone.

// Test-only code: assertions and plain arithmetic on small generated numbers.
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use core::fmt::Write as _;

use morrow_compiler::{CompileOptions, compile_sources_with_options};
use morrow_core::SourceSet;

/// Peak resident memory of this process in KiB, where `/proc` reports it.
fn peak_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// A predicate nested 30 levels deep around a block of 12 bindings, checked eight times
/// in each of `outer * inner` specializations of a generic function.
fn source(outer: usize, inner: usize) -> String {
    let mut text = String::from("type A = Int where ");
    text.push_str(&"true && (".repeat(30));
    text.push_str("{\n");
    for _ in 0..12 {
        text.push_str("let a = 1\n");
    }
    text.push_str("self > 0\n}");
    text.push_str(&")".repeat(30));
    text.push('\n');
    text.push_str("fn f<T, U>(t: T, u: U, x: Int) -> Int {\n    let _ = [");
    text.push_str(&["A.of(x)"; 8].join(", "));
    text.push_str("]\n    1\n}\n");
    let calls = |n: usize, var: &str, call: &str| {
        let mut body = format!("    let {var} = 1\n");
        for _ in 0..n {
            writeln!(body, "    let _ = {call}\n    let {var} = [{var}]").unwrap();
        }
        body
    };
    writeln!(
        text,
        "fn g<T>(t: T, x: Int) -> Int {{\n{}    1\n}}",
        calls(inner, "u", "f(t, u, x)")
    )
    .unwrap();
    writeln!(
        text,
        "pub fn main(x: Int) -> Int {{\n{}    1\n}}",
        calls(outer, "t", "g(t, x)")
    )
    .unwrap();
    text
}

#[test]
fn prover_memory_is_bounded_by_one_walk() {
    let Some(before) = peak_kib() else {
        return; // no `/proc` on this platform
    };
    let mut set = SourceSet::new();
    set.add("main", source(15, 15)).unwrap();
    let start = std::time::Instant::now();
    let result = compile_sources_with_options(&set, "main", &CompileOptions::default());
    let took = start.elapsed();
    assert!(result.is_ok(), "{:#?}", result.err());
    let grew = peak_kib().unwrap().saturating_sub(before) / 1024;
    // About 34 MiB now (most of it the specialized code itself); 121 MiB before.
    assert!(grew < 60, "peak memory grew by {grew} MiB");
    assert!(took < std::time::Duration::from_secs(30), "took {took:?}");
}
