//! Debug sidecars: named local slots with lexical scopes, outside the `MRBC` image.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use morrow_bytecode::{DebugSidecar, LocalSymbol, encode};
use morrow_compiler::{CompileOptions, compile_sources_with_options, compile_with_debug_sidecar};
use morrow_core::SourceSet;
use morrow_core::sha256::sha256_hex;

const SOURCE: &str = "\
fn helper(n: Int) -> Int {
    let doubled = n * 2
    doubled + 1
}

fn unused(z: Int) -> Int {
    z
}

pub fn main(a: Int) -> Int {
    let b = a + 1
    if b > 3 {
        let inner = b * 10
        inner
    } else {
        let total = [1, 2, 3].fold(0, |acc, x| acc + x)
        helper(b) + total
    }
}
";

fn sources() -> SourceSet {
    let mut set = SourceSet::new();
    set.add("main", SOURCE).unwrap();
    set
}

fn offset(needle: &str) -> u32 {
    u32::try_from(SOURCE.find(needle).unwrap()).unwrap()
}

fn local<'a>(
    sidecar: &'a DebugSidecar,
    func: &str,
    name: &str,
    program_funcs: &[String],
) -> &'a LocalSymbol {
    let idx = program_funcs.iter().position(|f| f == func).unwrap();
    sidecar.funcs[idx]
        .iter()
        .find(|l| l.name == name)
        .unwrap_or_else(|| panic!("no local `{name}` in `{func}`: {:?}", sidecar.funcs[idx]))
}

#[test]
fn sidecar_leaves_the_program_and_its_digest_unchanged() {
    let set = sources();
    let options = CompileOptions::default();
    let plain = compile_sources_with_options(&set, "main", &options).unwrap();
    let (program, sidecar) = compile_with_debug_sidecar(&set, "main", &options).unwrap();
    let plain_bytes = encode(&plain);
    assert_eq!(
        plain_bytes,
        encode(&program),
        "MRBC image must be identical"
    );
    assert_eq!(sidecar.program_sha256, sha256_hex(&plain_bytes));
    assert_eq!(sidecar.funcs.len(), program.funcs.len());
}

#[test]
fn sidecar_names_params_and_lets_with_lexical_scopes() {
    let (program, sidecar) =
        compile_with_debug_sidecar(&sources(), "main", &CompileOptions::default()).unwrap();
    let names: Vec<String> = program.funcs.iter().map(|f| f.name.clone()).collect();
    assert!(
        !names.iter().any(|n| n == "unused"),
        "pruned functions get no table"
    );

    let a = local(&sidecar, "main", "a", &names);
    let b = local(&sidecar, "main", "b", &names);
    let inner = local(&sidecar, "main", "inner", &names);
    let total = local(&sidecar, "main", "total", &names);
    let acc = local(&sidecar, "main", "acc", &names);
    assert_eq!(a.slot, 0, "parameters take the first slots");
    assert!(a.in_scope(offset("let b")) && a.in_scope(offset("helper(b) +")));
    assert!(
        !b.in_scope(offset("a + 1")),
        "a let is out of scope in its own initializer"
    );
    assert!(b.in_scope(offset("if b > 3")));
    assert!(inner.in_scope(offset("inner\n")));
    assert!(
        !inner.in_scope(offset("else")),
        "block-scoped binding ends with its block"
    );
    assert!(!inner.in_scope(offset("let total")));
    assert!(total.in_scope(offset("helper(b) +")));
    assert!(
        acc.in_scope(offset("acc + x")),
        "lambda parameters are named too"
    );
    let slots: Vec<u16> = [a, b, inner, total].iter().map(|l| l.slot).collect();
    let mut unique = slots.clone();
    unique.dedup();
    assert_eq!(slots, unique, "every binding has its own slot");

    let helper_idx = u32::try_from(names.iter().position(|n| n == "helper").unwrap()).unwrap();
    assert_eq!(sidecar.name_at(helper_idx, 0, None), Some("n"));
    assert_eq!(
        sidecar.name_at(helper_idx, 1, Some(offset("doubled + 1"))),
        Some("doubled")
    );
    assert_eq!(sidecar.name_at(helper_idx, 1, Some(offset("n * 2"))), None);
}
