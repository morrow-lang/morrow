//! Exercise case conversion through the public compiler and embedded VM.
#![cfg(feature = "compiler")]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use std::sync::Arc;

use morrow::{
    HostValue, Limits, Linker, NoopHost, SourceSet, TrapKind, Vm, compile_single,
    compile_with_debug_sidecar, decode, encode,
};
use morrow_bytecode::{BUILTIN_TABLE_V2, FORMAT_VERSION_V2, required_versions};

const SOURCE: &str = r"
pub pure fn upper(s: String) -> String { s.to_uppercase() }
pub pure fn lower(s: String) -> String { s.to_lowercase() }
pub pure fn toggle(s: String) -> String { s.toggle_case() }
";

// Match the editor's scalar-by-scalar toggle, including expansions.
fn toggle(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            let s = c.to_string();
            let upper = s.to_uppercase();
            if upper == s { s.to_lowercase() } else { upper }
        })
        .collect()
}

#[test]
fn helpers_are_private_shared_and_use_only_v2_instructions() {
    // Request specializations before, between and inside case conversions.
    let src = r#"
fn id<T>(v: T) -> T { v }
fn lower<T>(s: String, unused: T) -> String { s.to_lowercase() }
pub pure fn edit(s: String) -> String {
    let a = id(s).to_uppercase()
    let b = lower(s, id(1))
    a + ":" + b + ":" + a.to_uppercase()
}
"#;
    let mut sources = SourceSet::new();
    sources.add("main", src).unwrap();
    let (program, _, sidecar) =
        compile_with_debug_sidecar(&sources, "main", &morrow::CompileOptions::default()).unwrap();
    assert_eq!(sidecar.funcs.len(), program.funcs.len());
    assert_eq!(program.funcs.iter().filter(|f| f.is_export).count(), 1);
    for name in ["<String.to_uppercase>", "<String.to_lowercase>"] {
        assert_eq!(program.funcs.iter().filter(|f| f.name == name).count(), 1);
    }
    assert_eq!(program.externs, []);
    assert_eq!(
        required_versions(&program),
        (FORMAT_VERSION_V2, BUILTIN_TABLE_V2)
    );
    let bytes = encode(&program);
    assert_eq!(bytes, encode(&compile_single("main", src).unwrap()));
    let loaded = Arc::new(decode(&bytes).unwrap());
    let instance = Linker::<()>::new().instantiate(&loaded).unwrap();
    let outcome = instance
        .call(
            &mut Vm::new(),
            &mut (),
            "edit",
            &[HostValue::String("Straße ΙΣ".into())],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(
        outcome.value,
        HostValue::String("STRASSE ΙΣ:straße ις:STRASSE ΙΣ".into())
    );

    let ascii = "pub fn f(s: String) -> String { s.to_ascii_upper().to_ascii_lower() }";
    let with_dead = format!("{ascii}\nfn unused(s: String) -> String {{ s.to_lowercase() }}");
    assert_eq!(
        encode(&compile_single("main", ascii).unwrap()),
        encode(&compile_single("main", &with_dead).unwrap())
    );
}

#[test]
fn whole_string_casing_matches_unicode_with_exact_resource_boundaries() {
    let program = compile_single("main", SOURCE).unwrap();
    let mut vm = Vm::new();
    for input in [
        "",
        "aZ\0!",
        "Straße İı ﬃ ẞ Ⱥ",
        "ΕΣ Σ ΣΣ Σ'Α Α\u{301}Σ\u{301} Σ.Σ",
        "𐐨 Привіт 你好 🦀",
        "ᾷ ΐ",
    ] {
        let args = [HostValue::String(input.into())];
        for (name, expected) in [
            ("upper", input.to_uppercase()),
            ("lower", input.to_lowercase()),
            ("toggle", toggle(input)),
        ] {
            let idx = program.find_export(name).unwrap().0;
            let mut run = |limits| {
                let result = vm.call(&program, &mut NoopHost, idx, &args, limits);
                assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
                result
            };
            let outcome = run(Limits::default()).unwrap();
            assert_eq!(outcome.value, HostValue::String(expected));
            let exact = Limits {
                fuel: outcome.stats.fuel_used,
                memory_bytes: outcome.stats.mem_peak,
                ..Limits::default()
            };
            assert_eq!(run(exact).unwrap(), outcome);
            assert_eq!(
                run(Limits {
                    fuel: exact.fuel - 1,
                    ..exact
                })
                .unwrap_err()
                .kind,
                TrapKind::OutOfFuel
            );
            assert_eq!(
                run(Limits {
                    memory_bytes: exact.memory_bytes - 1,
                    ..exact
                })
                .unwrap_err()
                .kind,
                TrapKind::OutOfMemory
            );
        }
    }
}

#[test]
fn every_mapped_scalar_matches_the_pinned_unicode_tables() {
    // The compiler ships fixed tables even when built with an older Rust release.
    if char::UNICODE_VERSION != (18, 0, 0) {
        return;
    }
    let input: String = (char::MIN..=char::MAX)
        .filter(|&c| c.to_lowercase().ne([c]) || c.to_uppercase().ne([c]))
        .collect();
    let program = compile_single("main", SOURCE).unwrap();
    let instance = Linker::<()>::new().instantiate(&program).unwrap();
    let limits = Limits {
        fuel: 2_000_000,
        ..Limits::default()
    };
    for (name, expected) in [
        ("upper", input.to_uppercase()),
        ("lower", input.to_lowercase()),
        ("toggle", toggle(&input)),
    ] {
        let outcome = instance
            .call(
                &mut Vm::new(),
                &mut (),
                name,
                &[HostValue::String(input.clone())],
                limits,
            )
            .unwrap();
        assert_eq!(outcome.value, HostValue::String(expected));
    }
}

#[test]
fn selection_sized_inputs_fit_editor_limits() {
    let program = compile_single("main", SOURCE).unwrap();
    let instance = Linker::<()>::new().instantiate(&program).unwrap();
    let limits = Limits {
        fuel: 2_000_000,
        memory_bytes: 32 * 1024 * 1024,
        ..Limits::default()
    };
    for (name, input) in [
        ("lower", "Σ".repeat(16_384)),
        ("lower", "Σ\u{301}".repeat(8192)),
        ("toggle", "Aa".repeat(16_384)),
        ("toggle", "İ".repeat(16_384)),
        ("toggle", "Straße ".repeat(4096)),
    ] {
        let expected = if name == "lower" {
            input.to_lowercase()
        } else {
            toggle(&input)
        };
        let outcome = instance
            .call(
                &mut Vm::new(),
                &mut (),
                name,
                &[HostValue::String(input)],
                limits,
            )
            .unwrap();
        assert_eq!(outcome.value, HostValue::String(expected));
    }
}

#[cfg(feature = "snapshot")]
#[test]
fn resume_during_case_conversion_preserves_value_and_cost() {
    use morrow::{RestoredState, Step};

    let program = compile_single("main", SOURCE).unwrap();
    let instance = Linker::<()>::new().instantiate(&program).unwrap();
    // A 32 KiB selection grows to 48 KiB within the editor plugin budget.
    let args = [HostValue::String("İ".repeat(16_384))];
    let limits = Limits {
        fuel: 2_000_000,
        memory_bytes: 32 * 1024 * 1024,
        ..Limits::default()
    };
    let mut vm = Vm::new();
    let expected = instance
        .call(&mut vm, &mut (), "lower", &args, limits)
        .unwrap();
    assert_eq!(expected.value, HostValue::String("i\u{307}".repeat(16_384)));
    instance.start(&mut vm, "lower", &args, limits).unwrap();
    assert_eq!(
        instance.resume(&mut vm, &mut (), 20_000).unwrap(),
        Step::Yielded
    );
    let bytes = instance.snapshot(&vm, None).unwrap();
    let mut restored = Vm::new();
    assert_eq!(
        instance.restore(&mut restored, &bytes, limits).unwrap(),
        RestoredState::Yielded
    );
    assert_eq!(
        instance.resume(&mut restored, &mut (), u64::MAX).unwrap(),
        Step::Done(expected)
    );
}
