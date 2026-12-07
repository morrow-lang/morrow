//! Minimal reproducers for cross-crate bugs found by DST, kept as executable regressions.
//!
//! Tests marked `#[ignore]` document a confirmed bug outside this crate; remove the
//! attribute once the owning crate is fixed.

use morrow::{Limits, NoopHost, TrapKind, Vm, compile_single};

#[allow(clippy::panic, clippy::expect_used, clippy::panic_in_result_fn)]
fn run_main(src: &str) -> Result<morrow::HostValue, TrapKind> {
    let program = compile_single("main", src).unwrap_or_else(|d| panic!("compile failed: {d:?}"));
    let (idx, _) = program.find_export("main").expect("main export");
    let mut vm = Vm::new();
    let out = vm.call(&program, &mut NoopHost, idx, &[], Limits::default());
    assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
    out.map(|o| o.value).map_err(|t| t.kind)
}

/// Found by DST workload 1, seed 48. `check.rs` folds `-<Int literal>` with
/// `checked_neg().unwrap_or(i64::MIN)`; the parser already folded `-9223372036854775808` to
/// `Int(i64::MIN)`, so negating it again yields `i64::MIN` instead of `IntegerOverflow`.
#[test]
#[ignore = "morrow-compiler bug: -(-9223372036854775808) constant-folds to i64::MIN"]
fn negating_folded_int_min_literal_traps() {
    assert_eq!(
        run_main("pub fn main() -> Int {\n    -(-9223372036854775808)\n}\n"),
        Err(TrapKind::IntegerOverflow)
    );
}

/// The runtime path (no literal folding) already traps correctly.
#[test]
fn negating_int_min_at_runtime_traps() {
    assert_eq!(
        run_main("pub fn main() -> Int {\n    let m = -9223372036854775808\n    -m\n}\n"),
        Err(TrapKind::IntegerOverflow)
    );
}
