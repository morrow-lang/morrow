#![cfg(feature = "compiler")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use morrow::{
    CallError, CompileLimits, FromValue, HostError, HostValue, IntoValue, Limits, Linker,
    SourceSet, TrapKind, Vm, compile, compile_single, encode, format_source, load_program,
};

#[test]
fn end_to_end_simple_arithmetic_and_roundtrip() {
    let src = r"
pub fn add(a: Int, b: Int) -> Int {
    a + b
}

pub fn main() -> Int {
    add(19, 23)
}
";
    let program = compile_single("main", src).expect("compile simple program");
    let bytes = encode(&program);
    let reloaded = load_program(&bytes).expect("decode and validate roundtrip");

    let linker = Linker::<()>::new();
    let inst1 = linker.instantiate(&program).unwrap();
    let inst2 = linker.instantiate(&reloaded).unwrap();

    let mut vm = Vm::new();
    let out1 = inst1
        .call(&mut vm, &mut (), "main", &[], Limits::default())
        .unwrap();
    assert_eq!(vm.live_objects(), 0);
    assert_eq!(vm.live_bytes(), 0);

    let out2 = inst2
        .call(&mut vm, &mut (), "main", &[], Limits::default())
        .unwrap();
    assert_eq!(out1, out2);
    assert_eq!(i64::from_value(&out1.value).unwrap(), 42);

    // Exact boundary checks: F-1 -> OutOfFuel, M-1 -> OutOfMemory
    let err_fuel = inst1
        .call(
            &mut vm,
            &mut (),
            "main",
            &[],
            Limits {
                fuel: out1.stats.fuel_used - 1,
                ..Limits::default()
            },
        )
        .unwrap_err();
    match err_fuel {
        CallError::Trap(t) => assert_eq!(t.kind, TrapKind::OutOfFuel),
        other @ CallError::ExportNotFound(_) => panic!("expected OutOfFuel, got {other:?}"),
    }
    assert_eq!(vm.live_objects(), 0);
    assert_eq!(vm.live_bytes(), 0);

    let err_mem = inst1
        .call(
            &mut vm,
            &mut (),
            "main",
            &[],
            Limits {
                memory_bytes: out1.stats.mem_peak - 1,
                ..Limits::default()
            },
        )
        .unwrap_err();
    match err_mem {
        CallError::Trap(t) => assert_eq!(t.kind, TrapKind::OutOfMemory),
        other @ CallError::ExportNotFound(_) => panic!("expected OutOfMemory, got {other:?}"),
    }
    assert_eq!(vm.live_objects(), 0);
    assert_eq!(vm.live_bytes(), 0);
}

const ZDECK_IFACE: &str = r"
pub enum Kind {
    Subcommand,
    Flag,
    Branch,
}

pub record Candidate {
    value: String,
    description: Option<String>,
    kind: Kind,
    weight: Int,
}

pub record Context {
    words: List<String>,
    current: String,
    cwd: String,
}

pub extern fn git_branches(cwd: String) -> List<String>
";

#[test]
fn end_to_end_zdeck_completer_plugin() {
    let zdeck_iface = ZDECK_IFACE;

    let plugin = r#"
import zdeck

const MAX_ROWS = 12

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    if ctx.words.len() < 2 || ctx.words[0] != "git" {
        return []
    }
    let sub = ctx.words[1]
    if sub != "checkout" && sub != "switch" {
        return []
    }
    let mut out: List<zdeck.Candidate> = []
    for branch in zdeck.git_branches(ctx.cwd) {
        if out.len() >= MAX_ROWS {
            break
        }
        if branch.starts_with(ctx.current) {
            out.push(zdeck.Candidate(
                value: branch,
                description: if branch == "main" { Some("default branch") } else { None },
                kind: zdeck.Kind::Branch,
                weight: 100 - branch.byte_len(),
            ))
        }
    }
    out
}
"#;

    // Formatter idempotency check on both modules
    let fmt_iface = format_source(zdeck_iface).expect("format zdeck iface");
    assert_eq!(format_source(&fmt_iface).unwrap(), fmt_iface);
    let fmt_plugin = format_source(plugin).expect("format zdeck plugin");
    assert_eq!(format_source(&fmt_plugin).unwrap(), fmt_plugin);

    let mut sources = SourceSet::new();
    sources.add("zdeck", &fmt_iface).unwrap();
    sources.add("plugin", &fmt_plugin).unwrap();

    let program =
        compile(&sources, "plugin", &CompileLimits::default()).expect("compile zdeck completer");
    let reloaded = load_program(&encode(&program)).expect("bytecode roundtrip");

    let mut linker = Linker::<Vec<String>>::new();
    linker
        .bind("zdeck.git_branches", |_ctx, state, args| {
            let cwd = String::from_value(&args[0]).map_err(|e| HostError::new(e.message))?;
            state.push(cwd);
            vec![
                String::from("main"),
                String::from("feat/vm"),
                String::from("feat/ffi"),
                String::from("fix/parser"),
            ]
            .into_value()
            .map_err(|e| HostError::new(e.message))
        })
        .unwrap();

    let instance = linker.instantiate(&reloaded).unwrap();
    let mut vm = Vm::new();
    let mut seen_cwds = Vec::new();
    let ctx_val = HostValue::Record {
        type_name: String::from("zdeck.Context"),
        fields: vec![
            vec!["git", "switch"].into_value().unwrap(),
            "feat/".into_value().unwrap(),
            "/repo".into_value().unwrap(),
        ],
    };

    let outcome = instance
        .call(
            &mut vm,
            &mut seen_cwds,
            "complete",
            &[ctx_val],
            Limits::default(),
        )
        .expect("run zdeck completer");

    assert_eq!(seen_cwds, vec!["/repo"]);
    assert_eq!(vm.live_objects(), 0);
    assert_eq!(vm.live_bytes(), 0);
    match outcome.value {
        HostValue::List(items) => {
            assert_eq!(items.len(), 2);
            assert!(items[0].format_canonical().contains("\"feat/vm\""));
            assert!(items[1].format_canonical().contains("\"feat/ffi\""));
        }
        other => panic!("expected list of candidates, got {other:?}"),
    }
}

#[test]
fn end_to_end_lithra_package_recipe() {
    let lithra_iface = r"
pub enum Arch {
    X86_64,
    Aarch64,
}

pub enum Step {
    Cargo(List<String>),
}

pub record Target {
    arch: Arch,
    musl: Bool,
}

pub record Package {
    name: String,
    version: String,
    url: String,
    sha256: String,
    env: Map<String, String>,
    steps: List<Step>,
}

pub extern fn resolve_dep(name: String, req: String) -> Result<String, String>
";

    let recipe = r#"
import lithra

const VERSION = "14.1.1"

pub fn package(target: lithra.Target) -> Result<lithra.Package, String> {
    let sha = match target.arch {
        lithra.Arch::X86_64 => "aaaa",
        lithra.Arch::Aarch64 => "bbbb",
    }
    let dep = lithra.resolve_dep("pcre2", ">=10.42")?
    let mut flags = ["--release", "--locked"]
    if target.musl {
        flags.push("--features=pcre2-static")
    }
    let mut env: Map<String, String> = ["DEP": dep]
    env.insert("ARCH_SHA", sha)
    Ok(lithra.Package(
        name: "ripgrep",
        version: VERSION,
        url: f"https://example.invalid/rg-{VERSION}.tar.gz",
        sha256: sha,
        env: env,
        steps: [lithra.Step::Cargo(flags)],
    ))
}
"#;

    let mut sources = SourceSet::new();
    sources.add("lithra", lithra_iface).unwrap();
    sources.add("ripgrep", recipe).unwrap();

    let program =
        compile(&sources, "ripgrep", &CompileLimits::default()).expect("compile lithra recipe");
    let reloaded = load_program(&encode(&program)).expect("roundtrip lithra bytecode");

    let mut linker = Linker::<()>::new();
    linker
        .bind("lithra.resolve_dep", |_ctx, _state, args| {
            let name = String::from_value(&args[0]).map_err(|e| HostError::new(e.message))?;
            let req = String::from_value(&args[1]).map_err(|e| HostError::new(e.message))?;
            Ok::<String, String>(format!("{name}@{req}"))
                .into_value()
                .map_err(|e| HostError::new(e.message))
        })
        .unwrap();

    let instance = linker.instantiate(&reloaded).unwrap();
    let mut vm = Vm::new();
    let target = HostValue::Record {
        type_name: String::from("lithra.Target"),
        fields: vec![
            HostValue::Variant {
                type_name: String::from("lithra.Arch"),
                variant_name: String::from("Aarch64"),
                fields: vec![],
            },
            HostValue::Bool(true),
        ],
    };

    let out = instance
        .call(&mut vm, &mut (), "package", &[target], Limits::default())
        .expect("run lithra recipe");
    assert_eq!(vm.live_objects(), 0);
    assert_eq!(vm.live_bytes(), 0);
    let canonical = out.value.format_canonical();
    assert!(canonical.contains("\"https://example.invalid/rg-14.1.1.tar.gz\""));
    assert!(canonical.contains("\"ARCH_SHA\": \"bbbb\", \"DEP\": \"pcre2@>=10.42\""));
    assert!(canonical.contains("\"--features=pcre2-static\""));
}
