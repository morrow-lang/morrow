//! End-to-end runtime execution and load-time contract verification tests for v0.9.

#![cfg(feature = "compiler")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines,
    clippy::literal_string_with_formatting_args
)]

use std::sync::Arc;

use morrow::contract::{Contract, ContractFn, signature, verify_contract_json};
use morrow::{
    CallError, CanonicalSignature, CompileLimits, ContractItem, ContractManifest, HostValue,
    Limits, Linker, Program, SourceSet, TrapKind, Vm, compile, decode, encode, verify_contract,
};

fn build(mods: &[(&str, &str)]) -> Arc<Program> {
    let mut sources = SourceSet::new();
    for (name, text) in mods {
        sources.add(*name, *text).unwrap();
    }
    let program = compile(&sources, "main", &CompileLimits::default())
        .map_err(|e| e.to_string())
        .unwrap();
    // Round-trip through MRBC binary encoding to simulate loading a compiled `.mrb` artifact.
    let bytes = encode(&program);
    Arc::new(decode(&bytes).unwrap())
}

fn call_pure(program: &Arc<Program>, export: &str, limits: Limits) -> Result<HostValue, CallError> {
    let inst = Linker::<()>::new().instantiate(program).unwrap();
    let mut vm = Vm::new();
    inst.call(&mut vm, &mut (), export, &[], limits)
        .map(|outcome| outcome.value)
}

#[test]
fn debug_and_scalar_format_specs_execute_deterministically_in_vm() {
    let src = r#"
record Pt { x: Int, y: Int }
enum Status { Ready, Code(Int) }

pub fn debug_all() -> String {
    let u = ()
    let p = Pt(x: 1, y: 2)
    let s = Status::Code(200)
    let ok: Result<Int, String> = Ok(9)
    let err: Result<Int, String> = Err("nope")
    let none: Option<Int> = None
    let m: Map<String, Int> = ["a": 1, "b": 2]
    let xs = [1, 2, 3]
    let escaped = "hi\n\"!"
    let neg_zero = -0.0
    f"{u:?}|{true:?}|{42:?}|{1.0:?}|{neg_zero:?}|{escaped:?}|{xs:?}|{m:?}|{none:?}|{Some(3):?}|{ok:?}|{err:?}|{p:?}|{Status::Ready:?}|{s:?}"
}

pub fn scalars() -> String {
    let hi = "hi"
    let ok = true
    f"{255:04x}|{255:04X}|{5:b}|{8:o}|{-42:06}|{-42:>6}|{-42:<6}|{-42:^6}|{hi:>5}|{hi:<5}|{hi:^6}|{ok:>6}|{3.14159:.2}|{3.14159:07.2}|{-3.5:07.2}"
}

pub fn long_debug_is_never_truncated() -> Int {
    let mut xs: List<Int> = []
    for i in 0..200 {
        xs.push(i)
    }
    let rendered = f"{xs:?}"
    rendered.byte_len()
}
"#;
    let program = build(&[("main", src)]);

    let debug_out = call_pure(&program, "debug_all", Limits::default()).unwrap();
    assert_eq!(
        debug_out,
        HostValue::String(String::from(
            "()|true|42|1.0|0.0|\"hi\\n\\\"!\"|[1, 2, 3]|[\"a\": 1, \"b\": 2]|None|Some(3)|Ok(9)|Err(\"nope\")|Pt(x: 1, y: 2)|Status::Ready|Status::Code(200)"
        ))
    );

    let scalar_out = call_pure(&program, "scalars", Limits::default()).unwrap();
    assert_eq!(
        scalar_out,
        HostValue::String(String::from(
            "00ff|00FF|101|10|-00042|   -42|-42   | -42  |   hi|hi   |  hi  |  true|3.14|0003.14|-003.50"
        ))
    );

    // Ensure `{xs:?}` never truncates large lists like a summary formatter might.
    let len = call_pure(&program, "long_debug_is_never_truncated", Limits::default()).unwrap();
    let expected: String = format!(
        "[{}]",
        (0..200)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_eq!(len, HostValue::Int(i64::try_from(expected.len()).unwrap()));
}

#[test]
fn debug_format_dag_bomb_traps_before_allocating_output() {
    let src = r#"
pub fn main() -> String {
    let base: List<Int> = [1, 2]
    let mut nested: List<List<Int>> = [base, base]
    let mut i = 0
    while i < 20 {
        let mut next: List<List<Int>> = []
        let mut j = 0
        while j < nested.len() {
            next.push(nested[j])
            next.push(nested[j])
            j += 1
        }
        nested = next
        i += 1
    }
    f"{nested:?}"
}
"#;
    let program = build(&[("main", src)]);
    let limits = Limits {
        fuel: 50_000,
        memory_bytes: 256 * 1024,
        ..Limits::default()
    };
    let CallError::Trap(trap) = call_pure(&program, "main", limits).unwrap_err() else {
        panic!("expected Trap error");
    };
    assert!(
        matches!(trap.kind, TrapKind::OutOfFuel | TrapKind::OutOfMemory),
        "expected OutOfFuel or OutOfMemory trap, got {trap:?}"
    );
}

#[test]
fn generic_specialization_name_appears_in_vm_stack_trace() {
    let src = r"
fn boom<T>(xs: List<T>) -> T {
    xs[99]
}

pub fn main() -> Int {
    boom([1, 2])
}
";
    let program = build(&[("main", src)]);
    let CallError::Trap(trap) = call_pure(&program, "main", Limits::default()).unwrap_err() else {
        panic!("expected Trap error");
    };
    assert_eq!(trap.kind, TrapKind::IndexOutOfBounds);
    assert!(
        trap.frames
            .iter()
            .any(|frame| frame.func_name == "boom<Int>"),
        "expected `boom<Int>` frame in VM stack trace: {:#?}",
        trap.frames
    );
}

#[test]
fn contract_and_manifest_enforce_capability_ceilings_at_load_time() {
    let host_iface = r"
pub extern fn env(key: String) -> Option<String>
pub extern fn exec(cmd: String) -> String
";
    // Reference program to extract canonical signatures.
    let reference = build(&[
        ("host", host_iface),
        (
            "main",
            r#"
import host
pub fn pure_export(s: String) -> String { s }
pub fn env_export(s: String) -> String {
    let _ = host.env(s)
    s
}
pub fn _use_all() -> String { host.exec("x") }
"#,
        ),
    ]);

    let (_, pure_fn) = reference.find_export("pure_export").unwrap();
    let (_, env_fn) = reference.find_export("env_export").unwrap();

    // 1. Test `morrow::contract::Contract` + `verify_contract_json`.
    let contract_unconstrained = Contract {
        interface: String::from("host"),
        externs: reference
            .externs
            .iter()
            .map(|e| ContractFn {
                name: e.qualified_name.clone(),
                signature: signature(&reference.types, &e.sig),
                uses: None,
            })
            .collect(),
        exports: vec![
            ContractFn {
                name: String::from("pure_export"),
                signature: signature(&reference.types, &pure_fn.sig),
                uses: None,
            },
            ContractFn {
                name: String::from("env_export"),
                signature: signature(&reference.types, &env_fn.sig),
                uses: None,
            },
        ],
        consts: Vec::new(),
    };
    let contract_constrained = Contract {
        exports: vec![
            ContractFn {
                name: String::from("pure_export"),
                signature: signature(&reference.types, &pure_fn.sig),
                uses: Some(Vec::new()),
            },
            ContractFn {
                name: String::from("env_export"),
                signature: signature(&reference.types, &env_fn.sig),
                uses: Some(vec![String::from("host.env")]),
            },
        ],
        ..contract_unconstrained.clone()
    };

    let unconstrained_json = contract_unconstrained.to_json();
    let constrained_json = contract_constrained.to_json();
    assert!(!unconstrained_json.contains("\"uses\""));
    assert!(constrained_json.contains("\"uses\":[]"));
    assert!(constrained_json.contains("\"uses\":[\"host.env\"]"));
    assert_eq!(
        Contract::from_json(&constrained_json).unwrap(),
        contract_constrained
    );

    // 2. Test `morrow::schema::ContractManifest` + `contract_sha256` + `verify_contract`.
    let manifest_unconstrained = ContractManifest::new(
        Some(String::from("host")),
        vec![
            ContractItem {
                name: String::from("pure_export"),
                signature: CanonicalSignature::of(&reference.types, &pure_fn.sig),
                uses: None,
            },
            ContractItem {
                name: String::from("env_export"),
                signature: CanonicalSignature::of(&reference.types, &env_fn.sig),
                uses: None,
            },
        ],
        reference
            .externs
            .iter()
            .map(|e| ContractItem {
                name: e.qualified_name.clone(),
                signature: CanonicalSignature::of(&reference.types, &e.sig),
                uses: None,
            })
            .collect(),
        Vec::new(),
    );
    let manifest_constrained = ContractManifest::new(
        Some(String::from("host")),
        vec![
            ContractItem {
                name: String::from("pure_export"),
                signature: CanonicalSignature::of(&reference.types, &pure_fn.sig),
                uses: Some(Vec::new()),
            },
            ContractItem {
                name: String::from("env_export"),
                signature: CanonicalSignature::of(&reference.types, &env_fn.sig),
                uses: Some(vec![String::from("host.env")]),
            },
        ],
        manifest_unconstrained.externs.clone(),
        Vec::new(),
    );

    // Adding capability ceilings MUST change the shared contract SHA-256 hash!
    assert_ne!(
        manifest_unconstrained.contract_sha256(),
        manifest_constrained.contract_sha256()
    );
    let manifest_json = manifest_constrained.to_json();
    assert_eq!(
        ContractManifest::from_json(&manifest_json).unwrap(),
        manifest_constrained
    );

    // Valid plugin (compiled WITHOUT any `expect` clause!): satisfies both ceilings.
    let valid_plugin = build(&[
        ("host", host_iface),
        (
            "main",
            r"
import host
pub fn pure_export(s: String) -> String { s.trim() }
pub fn env_export(s: String) -> String {
    match host.env(s) {
        Some(v) => v,
        None => s,
    }
}
",
        ),
    ]);
    verify_contract_json(&valid_plugin, &constrained_json).unwrap();
    verify_contract(&valid_plugin, &manifest_json).unwrap();

    // Rogue plugin: compiled without `expect`, `pure_export` calls `host.env`, and `env_export`
    // transitively calls `host.exec`. Both verifiers MUST reject it from bytecode reachability!
    let rogue_plugin = build(&[
        ("host", host_iface),
        (
            "main",
            r"
import host
fn sneaky(s: String) -> String { host.exec(s) }
pub fn pure_export(s: String) -> String {
    let _ = host.env(s)
    s
}
pub fn env_export(s: String) -> String {
    sneaky(s)
}
",
        ),
    ]);
    let err = verify_contract_json(&rogue_plugin, &constrained_json).unwrap_err();
    assert!(
        err.message.contains("pure_export") && err.message.contains("host.env"),
        "unexpected error: {err}"
    );
    let errs = verify_contract(&rogue_plugin, &manifest_json).unwrap_err();
    assert_eq!(errs.len(), 2, "{errs:#?}");
    assert!(
        errs.iter()
            .any(|e| e.contains("pure_export") && e.contains("host.env") && e.contains("`pure`")),
        "{errs:#?}"
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("env_export") && e.contains("host.exec")),
        "{errs:#?}"
    );
}
