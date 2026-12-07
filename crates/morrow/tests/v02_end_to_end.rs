//! End-to-end tests of the v0.2 host superpowers on the real example plugins: functional
//! pipelines, typed JSON, stepped runs with deferred host calls, flight-recorder replay,
//! the capability manifest, and the sandboxed test runner.

#![cfg(feature = "compiler")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use std::sync::Arc;

use morrow::{
    CallError, CompileLimits, CompileOptions, FromValue, HostError, HostValue, Instance, IntoValue,
    Limits, Linker, Program, RecordedOutcome, Recorder, ReplayError, SourceSet, Step, Transcript,
    TrapKind, Vm, compile_with_options, encode, export_reaches, export_reaches_json, load_program,
    program_schema_json, program_sha256, record_run, replay_transcript, run_tests,
};

const ZDECK: &str = include_str!("../../../examples/zdeck.mr");
const ZDECK_COMPLETER: &str = include_str!("../../../examples/zdeck_completer.mr");
const LITHRA: &str = include_str!("../../../examples/lithra.mr");
const LITHRA_PACKAGE: &str = include_str!("../../../examples/lithra_package.mr");
const HELLO: &str = include_str!("../../../examples/hello.mr");

/// Fuel the zdeck host charges for every `git_branches` call (as if it shelled out to git).
const BRANCH_FUEL: u64 = 13;

fn build(modules: &[(&str, &str)], root: &str, include_tests: bool) -> Arc<Program> {
    let mut sources = SourceSet::new();
    for (name, text) in modules {
        sources.add(*name, *text).unwrap();
    }
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    let program = compile_with_options(&sources, root, &options)
        .unwrap_or_else(|diags| panic!("compile {root}: {diags:?}"));
    // Every program also survives an MRBC roundtrip unchanged.
    let reloaded = load_program(&encode(&program)).unwrap();
    assert_eq!(encode(&reloaded), encode(&program));
    program
}

fn zdeck_program() -> Arc<Program> {
    build(
        &[("zdeck_completer", ZDECK_COMPLETER), ("zdeck", ZDECK)],
        "zdeck_completer",
        false,
    )
}

fn lithra_program() -> Arc<Program> {
    build(
        &[("lithra_package", LITHRA_PACKAGE), ("lithra", LITHRA)],
        "lithra_package",
        false,
    )
}

fn host_err(e: impl std::fmt::Display) -> HostError {
    HostError::new(e.to_string())
}

fn branches() -> Vec<String> {
    ["feature/login", "trunk", "fix-typo", "spike", "release/14"]
        .into_iter()
        .map(String::from)
        .collect()
}

fn branch_reply() -> HostValue {
    branches().into_value().unwrap()
}

/// zdeck host bindings. `defer_branches` leaves `git_branches` to the stepped API.
fn zdeck_instance(program: &Arc<Program>, defer_branches: bool) -> Instance<Vec<String>> {
    let mut linker = Linker::<Vec<String>>::new();
    if defer_branches {
        linker.defer("zdeck.git_branches").unwrap();
    } else {
        linker
            .bind("zdeck.git_branches", |ctx, seen, args| {
                ctx.charge_fuel(BRANCH_FUEL).map_err(host_err)?;
                seen.push(String::from_value(&args[0]).map_err(host_err)?);
                Ok(branch_reply())
            })
            .unwrap();
    }
    linker
        .bind("zdeck.git_remotes", |_ctx, _seen, _args| {
            vec!["origin", "upstream"].into_value().map_err(host_err)
        })
        .unwrap()
        .bind("zdeck.env", |_ctx, _seen, args| {
            let name = String::from_value(&args[0]).map_err(host_err)?;
            let value = (name == "GIT_DEFAULT_BRANCH").then(|| String::from("trunk"));
            value.into_value().map_err(host_err)
        })
        .unwrap();
    // Binding or deferring a name twice is rejected.
    assert!(linker.defer("zdeck.env").is_err());
    linker.instantiate(program).unwrap()
}

fn context(words: &[&str], current: &str) -> HostValue {
    HostValue::Record {
        type_name: String::from("zdeck.Context"),
        fields: vec![
            words.to_vec().into_value().unwrap(),
            current.into_value().unwrap(),
            "/repo".into_value().unwrap(),
        ],
    }
}

/// `value` field of every candidate row.
fn row_values(value: &HostValue) -> Vec<String> {
    let HostValue::List(rows) = value else {
        panic!("expected a list of candidates, got {value:?}");
    };
    rows.iter()
        .map(|row| match row {
            HostValue::Record { type_name, fields } => {
                assert_eq!(type_name, "zdeck.Candidate");
                String::from_value(&fields[0]).unwrap()
            }
            other => panic!("expected a candidate, got {other:?}"),
        })
        .collect()
}

fn target(arch: &str, os: &str, musl: bool) -> HostValue {
    let unit_variant = |type_name: &str, name: &str| HostValue::Variant {
        type_name: String::from(type_name),
        variant_name: String::from(name),
        fields: Vec::new(),
    };
    HostValue::Record {
        type_name: String::from("lithra.Target"),
        fields: vec![
            unit_variant("lithra.Arch", arch),
            unit_variant("lithra.Os", os),
            HostValue::Bool(musl),
        ],
    }
}

/// lithra host: logs into `state`, charges fuel for dependency resolution, and serves JSON.
fn lithra_instance(program: &Arc<Program>, config: Option<&'static str>) -> Instance<Vec<String>> {
    let mut linker = Linker::<Vec<String>>::new();
    linker
        .bind("lithra.resolve_dep", |ctx, _log, args| {
            ctx.charge_fuel(25).map_err(host_err)?;
            let name = String::from_value(&args[0]).map_err(host_err)?;
            let version = if name == "pcre2" { "10.44" } else { "1.0.0" };
            Ok::<String, String>(String::from(version))
                .into_value()
                .map_err(host_err)
        })
        .unwrap()
        .bind("lithra.read_config", move |_ctx, _log, _args| {
            config
                .map(String::from)
                .ok_or_else(|| String::from("no overrides"))
                .into_value()
                .map_err(host_err)
        })
        .unwrap()
        .bind("lithra.log", |_ctx, log, args| {
            log.push(String::from_value(&args[0]).map_err(host_err)?);
            Ok(HostValue::Unit)
        })
        .unwrap();
    linker.instantiate(program).unwrap()
}

// ----- functional pipelines ----------------------------------------------------------------

#[test]
fn zdeck_completer_pipeline_ranks_globbed_branches() {
    let program = zdeck_program();
    let instance = zdeck_instance(&program, false);
    let mut vm = Vm::new();
    let mut seen = Vec::new();

    let run = |vm: &mut Vm, seen: &mut Vec<String>, words: &[&str], current: &str| {
        let out = instance
            .call(
                vm,
                seen,
                "complete",
                &[context(words, current)],
                Limits::default(),
            )
            .unwrap();
        assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
        row_values(&out.value)
    };

    // `.filter(matches_glob)` + `.map(Candidate(..base, ...))` + `.sort_by_key` + `|> ranked`.
    assert_eq!(
        run(&mut vm, &mut seen, &["git", "switch"], ""),
        ["trunk", "spike", "fix-typo", "release/14", "feature/login"]
    );
    assert_eq!(
        run(&mut vm, &mut seen, &["git", "checkout"], "f"),
        ["fix-typo", "feature/login"]
    );
    assert_eq!(seen, ["/repo", "/repo"]);
    // `let ... else` on the first word, then subcommands, flags, and remotes.
    assert_eq!(run(&mut vm, &mut seen, &["git"], "s"), ["status", "switch"]);
    assert_eq!(run(&mut vm, &mut seen, &["hg"], ""), Vec::<String>::new());
    assert_eq!(
        run(&mut vm, &mut seen, &["git", "commit"], "--a"),
        ["--all", "--amend"]
    );
    assert_eq!(
        run(&mut vm, &mut seen, &["git", "push"], ""),
        ["origin", "upstream"]
    );

    // The default branch row carries a description and the highest weight.
    let out = instance
        .call(
            &mut vm,
            &mut seen,
            "complete",
            &[context(&["git", "switch"], "t")],
            Limits::default(),
        )
        .unwrap();
    let HostValue::List(rows) = &out.value else {
        panic!()
    };
    let HostValue::Record { fields, .. } = &rows[0] else {
        panic!()
    };
    assert_eq!(
        Option::<String>::from_value(&fields[1]).unwrap(),
        Some(String::from("default branch"))
    );
    assert_eq!(i64::from_value(&fields[3]).unwrap(), 1000);
}

#[test]
fn lithra_recipe_uses_json_digest_and_patterns() {
    let program = lithra_program();
    let instance = lithra_instance(&program, Some(r#"{"features": ["simd"], "jobs": 12}"#));
    let mut vm = Vm::new();
    let mut log = Vec::new();

    let out = instance
        .call(
            &mut vm,
            &mut log,
            "package",
            &[target("X86_64", "Linux", true)],
            Limits::default(),
        )
        .unwrap();
    let canonical = out.value.format_canonical();
    assert!(
        canonical.starts_with("Ok(lithra.Package(\"ripgrep\""),
        "{canonical}"
    );
    assert!(canonical.contains("\"pcre2@10.44\""), "{canonical}");
    // `parse_json()` decoded the host's overrides into a typed `Options` record.
    assert!(
        canonical.contains("\"--jobs=12\", \"--features=simd\""),
        "{canonical}"
    );
    assert!(
        canonical.contains("\"--target=x86_64-unknown-linux-musl\""),
        "{canonical}"
    );
    assert!(canonical.contains("\"RUSTFLAGS\": \"-C target-feature=+crt-static\""));

    // `for i, step in steps` logged every step, then the plan digest.
    assert_eq!(log.len(), 4, "{log:?}");
    assert!(
        log[0].starts_with("step 1/3: cargo build --release --locked"),
        "{log:?}"
    );
    assert_eq!(log[2], "step 3/3: install doc/rg.1 -> share/man/man1/rg.1");
    let digest = log[3].strip_prefix("plan ").unwrap();
    assert_eq!(digest.len(), 64);
    assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));

    // The digest is content-addressed: the same plan hashes the same, a different one does not.
    let mut again = Vec::new();
    instance
        .call(
            &mut vm,
            &mut again,
            "package",
            &[target("X86_64", "Linux", true)],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(again[3], log[3]);
    let mut gnu = Vec::new();
    instance
        .call(
            &mut vm,
            &mut gnu,
            "package",
            &[target("Aarch64", "Linux", false)],
            Limits::default(),
        )
        .unwrap();
    assert_ne!(gnu[3], log[3]);
    assert!(
        gnu[0].contains("--target=aarch64-unknown-linux-gnu"),
        "{gnu:?}"
    );

    // Invalid JSON falls back to the defaults; macOS + musl is refused by `if let`.
    let fallback = lithra_instance(&program, Some("{not json"));
    let out = fallback
        .call(
            &mut vm,
            &mut Vec::new(),
            "package",
            &[target("X86_64", "Linux", false)],
            Limits::default(),
        )
        .unwrap();
    assert!(
        out.value
            .format_canonical()
            .contains("\"--jobs=4\", \"--features=pcre2\"")
    );
    let out = instance
        .call(
            &mut vm,
            &mut Vec::new(),
            "package",
            &[target("Aarch64", "MacOs", true)],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(
        out.value.format_canonical(),
        "Err(\"musl targets are Linux-only\")"
    );
    assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
}

#[test]
fn typed_json_raw_strings_and_patterns_roundtrip() {
    let source = r#"
record Config {
    name: String,
    jobs: Int = 1,
    tags: List<String>,
}

enum Size {
    Small,
    Large(Int),
}

fn size(jobs: Int) -> Size {
    match jobs {
        0 | 1 => Size::Small,
        n if n > 64 => Size::Large(64),
        n => Size::Large(n),
    }
}

pub fn double(text: String) -> Result<String, String> {
    let parsed: Result<Config, String> = text.parse_json()
    parsed.map(|c| Config(..c, jobs: c.jobs * 2).to_json())
}

pub fn describe(text: String) -> String {
    let parsed: Result<Config, String> = text.parse_json()
    let Ok(cfg) = parsed else {
        return r"invalid\config"
    }
    let Config(name, jobs, ..) = cfg else {
        return "unreachable"
    }
    let mut out = f"{name}:"
    for i, tag in cfg.tags {
        out = out + f" {i}={tag}"
    }
    let mut total = 0
    for k in 1..=jobs {
        total = total + k
    }
    if let Size::Large(n) = size(jobs) {
        out = out + f" large({n}) sum={total}"
    }
    out
}
"#;
    let program = build(&[("cfg", source)], "cfg", false);
    let linker = Linker::<()>::new();
    let instance = linker.instantiate(&program).unwrap();
    let mut vm = Vm::new();
    let mut call = |export: &str, text: &str| {
        instance
            .call(
                &mut vm,
                &mut (),
                export,
                &[text.into_value().unwrap()],
                Limits::default(),
            )
            .unwrap()
            .value
            .format_canonical()
    };
    assert_eq!(
        call("double", r#"{"name": "rg", "jobs": 3, "tags": ["a"]}"#),
        r#"Ok("{\"name\":\"rg\",\"jobs\":6,\"tags\":[\"a\"]}")"#
    );
    assert!(call("double", r#"{"name": 1}"#).starts_with("Err("));
    assert_eq!(
        call(
            "describe",
            r#"{"name": "rg", "jobs": 4, "tags": ["x", "y"]}"#
        ),
        "\"rg: 0=x 1=y large(4) sum=10\""
    );
    assert_eq!(call("describe", "nope"), r#""invalid\\config""#);
}

// ----- stepped runs ------------------------------------------------------------------------

#[test]
fn stepped_slices_and_deferred_calls_match_blocking_runs() {
    let program = zdeck_program();
    let blocking = zdeck_instance(&program, false);
    let stepped = zdeck_instance(&program, true);
    let args = [context(&["git", "switch"], "")];
    let mut vm = Vm::new();
    let expected = blocking
        .call(
            &mut vm,
            &mut Vec::new(),
            "complete",
            &args,
            Limits::default(),
        )
        .unwrap();

    for slice in [1, 7, u64::MAX] {
        stepped
            .start(&mut vm, "complete", &args, Limits::default())
            .unwrap();
        let (mut yields, mut host_calls) = (0, 0);
        let outcome = loop {
            match stepped.resume(&mut vm, &mut Vec::new(), slice).unwrap() {
                Step::Done(outcome) => break outcome,
                Step::Yielded => yields += 1,
                Step::HostCall(pending) => {
                    host_calls += 1;
                    assert_eq!(
                        stepped.extern_name(pending.extern_idx),
                        Some("zdeck.git_branches")
                    );
                    assert_eq!(pending.args, vec!["/repo".into_value().unwrap()]);
                    // A deferred reply charges the same fuel a synchronous host would.
                    stepped
                        .provide(&mut vm, Ok(branch_reply()), BRANCH_FUEL)
                        .unwrap();
                }
            }
        };
        assert_eq!(outcome, expected, "slice {slice}");
        assert_eq!(host_calls, 1);
        if slice == u64::MAX {
            assert_eq!(yields, 0);
        } else {
            assert!(yields > 0, "slice {slice} never yielded");
        }
        assert!(!vm.is_suspended());
        assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
    }

    // A blocking call cannot answer a deferred extern.
    let err = stepped
        .call(
            &mut vm,
            &mut Vec::new(),
            "complete",
            &args,
            Limits::default(),
        )
        .unwrap_err();
    let CallError::Trap(trap) = err else {
        panic!("expected a trap, got {err:?}")
    };
    assert_eq!(trap.kind, TrapKind::HostError);
    assert_eq!(
        stepped.start(&mut vm, "missing", &args, Limits::default()),
        Err(CallError::ExportNotFound(String::from("missing")))
    );
}

#[test]
fn cancellation_releases_everything_and_the_vm_is_reusable() {
    let program = zdeck_program();
    let stepped = zdeck_instance(&program, true);
    let args = [context(&["git", "switch"], "")];
    let mut vm = Vm::new();

    // Cancel after a time slice.
    stepped
        .start(&mut vm, "complete", &args, Limits::default())
        .unwrap();
    assert_eq!(
        stepped.resume(&mut vm, &mut Vec::new(), 1).unwrap(),
        Step::Yielded
    );
    assert!(vm.is_suspended());
    stepped.cancel(&mut vm);
    assert!(!vm.is_suspended());
    assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));

    // Cancel while a deferred host call is outstanding; `provide` is then rejected.
    stepped
        .start(&mut vm, "complete", &args, Limits::default())
        .unwrap();
    let step = stepped.resume(&mut vm, &mut Vec::new(), u64::MAX).unwrap();
    assert!(matches!(step, Step::HostCall(_)), "{step:?}");
    assert!(vm.live_objects() > 0);
    stepped.cancel(&mut vm);
    assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
    assert!(stepped.provide(&mut vm, Ok(branch_reply()), 0).is_err());
    stepped.cancel(&mut vm);

    // The same VM runs the next request normally; a host error reply traps cleanly.
    stepped
        .start(&mut vm, "complete", &args, Limits::default())
        .unwrap();
    let Step::HostCall(_) = stepped.resume(&mut vm, &mut Vec::new(), u64::MAX).unwrap() else {
        panic!("expected a deferred call")
    };
    let err = stepped
        .provide(&mut vm, Err(HostError::new("git is not installed")), 0)
        .unwrap_err();
    let CallError::Trap(trap) = err else { panic!() };
    assert_eq!(trap.kind, TrapKind::HostError);
    assert_eq!(trap.message, "git is not installed");
    assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
}

// ----- flight recorder & replay ------------------------------------------------------------

#[test]
fn recorded_runs_replay_bit_for_bit_and_tampering_is_caught() {
    let program = lithra_program();
    let instance = lithra_instance(&program, Some(r#"{"features": [], "jobs": 2}"#));
    let mut vm = Vm::new();
    let mut log = Vec::new();
    let args = [target("X86_64", "Linux", false)];

    let (result, transcript) = instance
        .record(&mut vm, &mut log, "package", &args, Limits::default())
        .unwrap();
    let outcome = result.unwrap();
    assert_eq!(transcript.program_sha256, program_sha256(&program));
    assert_eq!(transcript.stats, outcome.stats);
    assert_eq!(
        transcript.outcome,
        RecordedOutcome::Value(outcome.value.clone())
    );
    let names: Vec<&str> = transcript
        .calls
        .iter()
        .map(|c| c.extern_name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "lithra.resolve_dep",
            "lithra.read_config",
            "lithra.log",
            "lithra.log",
            "lithra.log",
            "lithra.log"
        ]
    );
    assert_eq!(transcript.calls[0].host_fuel, 25);
    assert_eq!(transcript.calls[1].host_fuel, 0);

    // JSON roundtrip is exact, and the replay reproduces value, fuel, and memory.
    let json = transcript.to_json();
    let parsed = Transcript::from_json(&json).unwrap();
    assert_eq!(parsed, transcript);
    assert_eq!(parsed.to_json(), json);
    let report = replay_transcript(&program, &parsed).unwrap();
    assert_eq!(report.outcome, Ok(outcome));
    assert_eq!(report.calls_replayed, 6);
    // Replays also work from re-loaded bytecode.
    let reloaded = load_program(&encode(&program)).unwrap();
    assert!(replay_transcript(&reloaded, &parsed).is_ok());

    assert_tampering_is_caught(&program, &parsed);
}

/// Every kind of edit to a recorded transcript makes the replay fail.
fn assert_tampering_is_caught(program: &Program, parsed: &Transcript) {
    // A different reply makes the program take a different path.
    let mut tampered = parsed.clone();
    tampered.calls[1].reply = Ok(Err::<String, String>(String::from("no overrides"))
        .into_value()
        .unwrap());
    let err = replay_transcript(program, &tampered).unwrap_err();
    assert!(
        matches!(err, ReplayError::CallMismatch { index: 2, .. }),
        "{err}"
    );
    // A host error instead of a reply traps the run before its remaining calls.
    let mut tampered = parsed.clone();
    tampered.calls[1].reply = Err(String::from("config service down"));
    assert_eq!(
        replay_transcript(program, &tampered),
        Err(ReplayError::MissingCalls {
            expected: 6,
            replayed: 2
        })
    );
    // Different host fuel changes only the counters.
    let mut tampered = parsed.clone();
    tampered.calls[0].host_fuel = 26;
    assert!(matches!(
        replay_transcript(program, &tampered),
        Err(ReplayError::StatsMismatch { .. })
    ));
    // A different dependency version changes the logged plan digest (call #5).
    let mut tampered = parsed.clone();
    tampered.calls[0].reply = Ok(Ok::<String, String>(String::from("10.45"))
        .into_value()
        .unwrap());
    assert!(matches!(
        replay_transcript(program, &tampered),
        Err(ReplayError::CallMismatch { index: 5, .. })
    ));
    // A reply of the wrong type traps where the original run did not.
    let mut tampered = parsed.clone();
    tampered.calls[0].reply = Ok(HostValue::String(String::from("10.45")));
    assert!(matches!(
        replay_transcript(program, &tampered),
        Err(ReplayError::MissingCalls { replayed: 1, .. })
    ));
    // Missing and extra calls.
    let mut tampered = parsed.clone();
    tampered.calls.pop();
    assert!(matches!(
        replay_transcript(program, &tampered),
        Err(ReplayError::UnexpectedCall { index: 5, .. })
    ));
    let mut tampered = parsed.clone();
    tampered.calls.push(parsed.calls[5].clone());
    assert_eq!(
        replay_transcript(program, &tampered),
        Err(ReplayError::MissingCalls {
            expected: 7,
            replayed: 6
        })
    );
    // A recorded outcome that does not match.
    let mut tampered = parsed.clone();
    tampered.outcome = RecordedOutcome::Value(HostValue::Unit);
    assert!(matches!(
        replay_transcript(program, &tampered),
        Err(ReplayError::OutcomeMismatch { .. })
    ));
    // A different program is refused before running.
    let zdeck = zdeck_program();
    assert!(matches!(
        replay_transcript(&zdeck, parsed),
        Err(ReplayError::ProgramMismatch { .. })
    ));
    assert!(
        Transcript::from_json(
            &parsed
                .to_json()
                .replace("\"version\":1", "\"version\":1,\"x\":0")
        )
        .is_err()
    );
}

#[test]
fn every_fuel_limit_records_and_replays_exactly() {
    let program = lithra_program();
    let instance = lithra_instance(&program, None);
    let args = [target("Aarch64", "Linux", true)];
    let mut vm = Vm::new();
    let full = instance
        .call(
            &mut vm,
            &mut Vec::new(),
            "package",
            &args,
            Limits::default(),
        )
        .unwrap();

    // Every budget, including those that run out inside a host's own fuel charge.
    let mut traps = 0;
    for fuel in 1..=full.stats.fuel_used + 1 {
        let limits = Limits {
            fuel,
            ..Limits::default()
        };
        let (result, transcript) = instance
            .record(&mut vm, &mut Vec::new(), "package", &args, limits)
            .unwrap();
        if let Err(trap) = &result {
            assert_eq!(trap.kind, TrapKind::OutOfFuel, "fuel {fuel}");
            traps += 1;
        }
        let parsed = Transcript::from_json(&transcript.to_json()).unwrap();
        let report =
            replay_transcript(&program, &parsed).unwrap_or_else(|err| panic!("fuel {fuel}: {err}"));
        assert_eq!(report.outcome, result, "fuel {fuel}");
    }
    assert_eq!(traps, full.stats.fuel_used - 1);
}

#[test]
fn recorder_captures_deferred_calls_across_slices() {
    let program = zdeck_program();
    let stepped = zdeck_instance(&program, true);
    let args = [context(&["git", "checkout"], "")];
    let mut vm = Vm::new();
    let mut recorder = Recorder::new(&program, "complete", &args, Limits::default()).unwrap();
    recorder.start(&mut vm).unwrap();
    let outcome = loop {
        match recorder
            .resume_instance(&mut vm, &stepped, &mut Vec::new(), 5)
            .unwrap()
        {
            Step::Done(outcome) => break outcome,
            Step::Yielded => {}
            Step::HostCall(_) => recorder
                .provide(&mut vm, Ok(branch_reply()), BRANCH_FUEL)
                .unwrap(),
        }
    };
    let transcript = recorder.finish().unwrap();
    let names: Vec<&str> = transcript
        .calls
        .iter()
        .map(|c| c.extern_name.as_str())
        .collect();
    assert_eq!(names, ["zdeck.env", "zdeck.git_branches"]);
    assert_eq!(transcript.calls[1].host_fuel, BRANCH_FUEL);
    let report = replay_transcript(&program, &transcript).unwrap();
    assert_eq!(report.outcome, Ok(outcome));

    // The blocking recorder with a plain host gives the same transcript.
    let blocking = zdeck_instance(&program, false);
    let (_, sync_transcript) = blocking
        .record(
            &mut vm,
            &mut Vec::new(),
            "complete",
            &args,
            Limits::default(),
        )
        .unwrap();
    assert_eq!(sync_transcript, transcript);

    // Recording an export that does not exist fails up front.
    assert!(matches!(
        record_run(
            &program,
            &mut morrow::NoopHost,
            "nope",
            &[],
            Limits::default()
        ),
        Err(CallError::ExportNotFound(_))
    ));
}

// ----- capability manifest -----------------------------------------------------------------

#[test]
fn schema_reports_static_reachability() {
    let program = zdeck_program();
    let schema = program_schema_json(&program);
    assert!(schema.starts_with(&format!(
        "{{\"schema_version\":1,\"program_sha256\":\"{}\",\"exports\":[{{\"name\":\"complete\",\
         \"params\":[\"zdeck.Context\"],\"return\":\"List<zdeck.Candidate>\",\
         \"may_call\":[\"zdeck.env\",\"zdeck.git_branches\",\"zdeck.git_remotes\"]}}]",
        program_sha256(&program)
    )));
    assert!(schema.contains(
        "{\"name\":\"zdeck.env\",\"params\":[\"String\"],\"return\":\"Option<String>\"}"
    ));
    assert!(schema.contains(
        "{\"kind\":\"enum\",\"name\":\"zdeck.Kind\",\"variants\":[{\"name\":\"Subcommand\",\"payload\":[]}"
    ));
    assert!(schema.contains("{\"name\":\"weight\",\"type\":\"Int\"}"));
    assert!(
        schema
            .ends_with(",\"limits\":{\"fuel\":100000,\"memory_bytes\":1048576,\"call_depth\":64}}")
    );
    // Deterministic across compilations and bytecode roundtrips.
    assert_eq!(program_schema_json(&zdeck_program()), schema);
    assert_eq!(
        program_schema_json(&load_program(&encode(&program)).unwrap()),
        schema
    );

    let source = r#"
extern fn audit(event: String)
extern fn now() -> Int

fn stamp(event: String) -> String {
    audit(event)
    f"{event}@{now()}"
}

pub fn pure(x: Int) -> Int {
    x * 2
}

pub fn logged(event: String) -> String {
    stamp(event)
}

pub fn timed() -> Int {
    now()
}
"#;
    let program = build(&[("app", source)], "app", false);
    assert_eq!(export_reaches(&program, "pure"), Some(Vec::new()));
    assert_eq!(
        export_reaches(&program, "logged"),
        Some(vec![String::from("audit"), String::from("now")])
    );
    assert_eq!(
        export_reaches_json(&program, "timed").unwrap(),
        "{\"export\":\"timed\",\"may_call\":[\"now\"]}"
    );
    assert_eq!(export_reaches(&program, "stamp"), None);
}

// ----- sandboxed tests ---------------------------------------------------------------------

#[test]
fn example_tests_pass_in_the_sandbox() {
    for (modules, root, count) in [
        (vec![("hello", HELLO)], "hello", 4),
        (
            vec![("zdeck_completer", ZDECK_COMPLETER), ("zdeck", ZDECK)],
            "zdeck_completer",
            6,
        ),
        (
            vec![("lithra_package", LITHRA_PACKAGE), ("lithra", LITHRA)],
            "lithra_package",
            7,
        ),
    ] {
        let program = build(&modules, root, true);
        let report = run_tests(&program, Limits::default());
        assert_eq!(report.failed, 0, "{root}: {}", report.to_json());
        assert_eq!(report.passed, count, "{root}");
        // Production builds carry no tests and run none.
        let production = build(&modules, root, false);
        assert_eq!(production.tests, Vec::new());
        assert_eq!(run_tests(&production, Limits::default()).results.len(), 0);
    }
}

#[test]
fn failing_tests_report_traps_with_stats() {
    let source = r#"
extern fn fetch(key: String) -> Int
extern fn log(message: String)

fn double_fetch(key: String) -> Int {
    log(f"fetching {key}")
    fetch(key) * 2
}

test "mocked extern passes" {
    mock fetch = |key| key.byte_len()
    mock log = |message| {}
    assert_eq(double_fetch("abc"), 6)
}

test "wrong expectation fails" {
    assert_eq(1 + 1, 3)
}

test "unmocked extern fails" {
    mock log = |message| {}
    assert_eq(double_fetch("abc"), 6)
}

test "mocks can assert on their arguments" {
    mock fetch = |key| {
        assert_eq(key, "expected")
        1
    }
    mock log = |message| {}
    assert_eq(double_fetch("other"), 2)
}

test "runaway loop runs out of fuel" {
    let mut i = 0
    while true {
        i += 1
    }
}
"#;
    let program = build(&[("app", source)], "app", true);
    let report = run_tests(&program, Limits::default());
    assert_eq!((report.passed, report.failed), (1, 4));
    let kinds: Vec<Option<TrapKind>> = report
        .results
        .iter()
        .map(|r| r.trap.as_ref().map(|t| t.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            None,
            Some(TrapKind::AssertionFailed),
            Some(TrapKind::HostError),
            Some(TrapKind::AssertionFailed),
            Some(TrapKind::OutOfFuel),
        ]
    );
    let unmocked = report.results[2].trap.as_ref().unwrap();
    assert_eq!(
        unmocked.message,
        "extern `fetch` is not mocked in this test"
    );
    let in_mock = report.results[3].trap.as_ref().unwrap();
    assert!(
        in_mock.message.starts_with("in mock for `fetch`"),
        "{}",
        in_mock.message
    );
    assert!(report.results[0].stats.fuel_used > 0);
    assert_eq!(report.results[4].stats.fuel_used, Limits::default().fuel);

    let json = report.to_json();
    assert!(json.starts_with(
        "{\"ok\":false,\"passed\":1,\"failed\":4,\"tests\":[{\"name\":\"mocked extern passes\",\"passed\":true,"
    ));
    assert!(json.contains("\"trap\":{\"trap\":\"AssertionFailed\""));
    // The run is deterministic.
    assert_eq!(run_tests(&program, Limits::default()), report);
}
