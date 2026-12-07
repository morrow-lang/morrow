//! End-to-end tests that spawn the real `morrow` binary.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BAD_SCRIPT: &str = "pub fn main() -> Int {\n    let x = 1\n    x + missing\n}\n";

const LOOP_SCRIPT: &str = "\
pub fn main() -> Int {
    let mut i = 0
    while true {
        i += 1
    }
    i
}
";

fn example(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
        .display()
        .to_string()
}

/// A fresh, empty directory for one test's scratch files.
fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-cli")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn morrow(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args(args)
        .output()
        .expect("spawn morrow binary")
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

#[track_caller]
fn assert_exit(out: &Output, code: i32) {
    assert_eq!(
        out.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        stdout(out),
        stderr(out)
    );
}

#[test]
fn help_and_version() {
    let out = morrow(&["--help"]);
    assert_exit(&out, 0);
    for sub in [
        "check", "fmt", "compile", "run", "test", "schema", "reach", "replay", "disasm",
    ] {
        assert!(stdout(&out).contains(sub), "help lists `{sub}`");
    }

    let out = morrow(&["run", "-h"]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("--fuel <N>"));

    let out = morrow(&["-V"]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        format!("morrow {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn usage_errors_exit_2() {
    let out = morrow(&["frobnicate"]);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("unknown command `frobnicate`"));

    let out = morrow(&["check"]);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("missing input file"));
    assert!(stderr(&out).contains("Usage: morrow check"));

    let out = morrow(&["compile", &example("hello.mr")]);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("missing output path"));
}

#[test]
fn check_clean_script() {
    let hello = example("hello.mr");
    let out = morrow(&["check", &hello]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "ok: hello (1 module)\n");

    let out = morrow(&["check", "--json", &hello]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "{\"ok\":true,\"diagnostics\":[],\"schema_version\":1}\n"
    );
}

#[test]
fn check_reports_diagnostics() {
    let dir = scratch("check_reports_diagnostics");
    let bad = dir.join("bad.mr");
    fs::write(&bad, BAD_SCRIPT).unwrap();
    let bad = bad.display().to_string();

    let out = morrow(&["check", &bad]);
    assert_exit(&out, 1);
    let err = stderr(&out);
    assert!(
        err.contains("error[E0103] bad:3:9: unknown name `missing`"),
        "{err}"
    );
    assert!(err.contains("  3 |     x + missing\n    |         ^^^^^^^\n"));
    assert!(err.contains("could not check `bad` due to 1 error"));

    let out = morrow(&["check", "--json", &bad]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(json.starts_with("{\"ok\":false,\"diagnostics\":[{\"code\":\"E0103\""));
    assert!(json.contains("\"module\":\"bad\",\"line\":3,\"col\":9"));
}

#[test]
fn check_json_reports_io_errors_as_json() {
    let out = morrow(&["check", "--json", "/definitely/not/here.mr"]);
    assert_exit(&out, 1);
    assert!(stdout(&out).starts_with("{\"ok\":false,\"error\":\"cannot read"));
}

#[test]
fn check_zdeck_completer_with_lib() {
    let out = morrow(&[
        "check",
        "--lib",
        &format!("zdeck={}", example("zdeck.mr")),
        &example("zdeck_completer.mr"),
    ]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "ok: zdeck_completer (2 modules)\n");

    // Without the interface module the import cannot resolve.
    let out = morrow(&["check", "--json", &example("zdeck_completer.mr")]);
    assert_exit(&out, 1);
    assert!(stdout(&out).contains("\"ok\":false"));
}

#[test]
fn check_lithra_package_with_lib() {
    let out = morrow(&[
        "check",
        "--json",
        &format!("--lib=lithra={}", example("lithra.mr")),
        &example("lithra_package.mr"),
    ]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "{\"ok\":true,\"diagnostics\":[],\"schema_version\":1}\n"
    );
}

#[test]
fn examples_are_canonically_formatted() {
    for name in [
        "hello.mr",
        "zdeck.mr",
        "zdeck_completer.mr",
        "lithra.mr",
        "lithra_package.mr",
    ] {
        let path = example(name);
        let out = morrow(&["fmt", "--check", &path]);
        assert_exit(&out, 0);

        let out = morrow(&["fmt", &path]);
        assert_exit(&out, 0);
        assert_eq!(stdout(&out), fs::read_to_string(&path).unwrap(), "{name}");
    }
}

#[test]
fn fmt_check_and_write() {
    let dir = scratch("fmt_check_and_write");
    let file = dir.join("messy.mr");
    fs::write(&file, "pub fn main()->Int{1+2}").unwrap();
    let path = file.display().to_string();

    let out = morrow(&["fmt", "--check", &path]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("not canonically formatted"));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "pub fn main()->Int{1+2}",
        "--check must not modify the file"
    );

    let printed = stdout(&morrow(&["fmt", &path]));
    assert!(printed.contains("1 + 2"), "{printed}");

    let out = morrow(&["fmt", "--write", &path]);
    assert_exit(&out, 0);
    assert_eq!(fs::read_to_string(&file).unwrap(), printed);

    let out = morrow(&["fmt", "--check", &path]);
    assert_exit(&out, 0);

    let out = morrow(&["fmt", "--check", "--write", &path]);
    assert_exit(&out, 2);
}

#[test]
fn fmt_reports_syntax_errors() {
    let dir = scratch("fmt_reports_syntax_errors");
    let file = dir.join("broken.mr");
    fs::write(&file, "pub fn main( -> Int {\n").unwrap();
    let out = morrow(&["fmt", &file.display().to_string()]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("broken:1:14"), "{}", stderr(&out));
}

#[test]
fn run_source_human_and_json() {
    let hello = example("hello.mr");
    let expected = "\"Hello, 4 worlds with 112 moons! (gas giant=95, ice giant=16, rocky=1)\"";

    let out = morrow(&["run", &hello]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), format!("{expected}\n"));

    let out = morrow(&["run", "--json", &hello]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(
        json.starts_with(
            "{\"ok\":true,\"value\":\"Hello, 4 worlds with 112 moons! (gas giant=95, ice giant=16, rocky=1)\""
        ),
        "{json}"
    );
    assert!(json.contains("\"canonical\":\"\\\"Hello, 4 worlds"));
    assert!(json.contains("\"fuel_used\":"));
    assert!(json.contains("\"mem_peak\":"));
}

#[test]
fn compile_then_run_bytecode() {
    let dir = scratch("compile_then_run_bytecode");
    let mrb = dir.join("hello.mrb");
    let mrb_path = mrb.display().to_string();

    let out = morrow(&["compile", &example("hello.mr"), "-o", &mrb_path]);
    assert_exit(&out, 0);
    assert!(fs::read(&mrb).unwrap().starts_with(b"MRBC"));

    let from_source = stdout(&morrow(&["run", "--json", &example("hello.mr")]));
    let out = morrow(&["run", "--json", &mrb_path]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), from_source, "bytecode and source runs agree");

    // Detection uses the magic bytes, not only the extension.
    let renamed = dir.join("hello.bin");
    fs::copy(&mrb, &renamed).unwrap();
    let out = morrow(&["run", "--json", &renamed.display().to_string()]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), from_source);

    let out = morrow(&[
        "compile",
        "--json",
        &example("hello.mr"),
        "--output",
        &mrb_path,
    ]);
    assert_exit(&out, 0);
    assert!(stdout(&out).starts_with("{\"ok\":true,\"output\":"));
}

#[test]
fn compile_reports_diagnostics() {
    let dir = scratch("compile_reports_diagnostics");
    let bad = dir.join("bad.mr");
    fs::write(&bad, BAD_SCRIPT).unwrap();
    let out_path = dir.join("bad.mrb");
    let out = morrow(&[
        "compile",
        &bad.display().to_string(),
        "-o",
        &out_path.display().to_string(),
    ]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("error[E0103]"));
    assert!(!out_path.exists(), "no bytecode is written on failure");
}

#[test]
fn run_fuel_trap() {
    let dir = scratch("run_fuel_trap");
    let file = dir.join("spin.mr");
    fs::write(&file, LOOP_SCRIPT).unwrap();
    let path = file.display().to_string();

    let out = morrow(&["run", "--fuel", "50", &path]);
    assert_exit(&out, 1);
    assert_eq!(stdout(&out), "");
    let err = stderr(&out);
    assert!(err.starts_with("trap OutOfFuel: "), "{err}");
    assert!(err.contains("  at main (spin:"), "{err}");
    assert!(err.contains("fuel_used=50"), "{err}");

    let out = morrow(&["run", "--json", "--fuel=50", &path]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"ok\":false,\"trap\":\"OutOfFuel\""),
        "{json}"
    );
    assert!(json.contains("\"fuel_used\":50"));
}

#[test]
fn run_json_reports_compile_errors() {
    let dir = scratch("run_json_reports_compile_errors");
    let bad = dir.join("bad.mr");
    fs::write(&bad, BAD_SCRIPT).unwrap();
    let out = morrow(&["run", "--json", &bad.display().to_string()]);
    assert_exit(&out, 1);
    assert!(stdout(&out).starts_with("{\"ok\":false,\"diagnostics\":[{\"code\":\"E0103\""));
}

#[test]
fn run_selects_exports_and_explains_mismatches() {
    let lib = format!("lithra={}", example("lithra.mr"));
    let pkg = example("lithra_package.mr");

    let out = morrow(&["run", "--lib", &lib, &pkg]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("export `main` not found; available exports: package"),
        "{}",
        stderr(&out)
    );

    let out = morrow(&["run", "--lib", &lib, "--fn", "package", &pkg]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("takes 1 parameter(s)"));
}

#[test]
fn run_traps_on_unbound_extern() {
    let dir = scratch("run_traps_on_unbound_extern");
    let file = dir.join("probe.mr");
    fs::write(
        &file,
        "import zdeck\n\npub fn main() -> Int {\n    zdeck.git_branches(\"/repo\").len()\n}\n",
    )
    .unwrap();
    let out = morrow(&[
        "run",
        "--json",
        "--lib",
        &format!("zdeck={}", example("zdeck.mr")),
        &file.display().to_string(),
    ]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"ok\":false,\"trap\":\"HostError\""),
        "{json}"
    );
    assert!(json.contains("zdeck.git_branches"), "{json}");
}

#[test]
fn disasm_source_and_bytecode() {
    let dir = scratch("disasm_source_and_bytecode");
    let mrb = dir.join("pkg.mrb");
    let lib = format!("lithra={}", example("lithra.mr"));
    let pkg = example("lithra_package.mr");

    let from_source = morrow(&["disasm", "--lib", &lib, &pkg]);
    assert_exit(&from_source, 0);
    let text = stdout(&from_source);
    assert!(text.starts_with("; MRBC v2"), "{text}");
    assert!(text.contains("lithra.resolve_dep"), "{text}");

    let out = morrow(&[
        "compile",
        "--lib",
        &lib,
        &pkg,
        "-o",
        &mrb.display().to_string(),
    ]);
    assert_exit(&out, 0);
    let from_bytecode = morrow(&["disasm", &mrb.display().to_string()]);
    assert_exit(&from_bytecode, 0);
    assert_eq!(stdout(&from_bytecode), text);

    let out = morrow(&["disasm", "--lib", &lib, &mrb.display().to_string()]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("`--lib` applies only to .mr sources"));
}

// ----- v0.2: test, schema, reach, replay ---------------------------------------------------

const FAILING_TESTS: &str = "\
extern fn fetch(key: String) -> Int

fn twice(key: String) -> Int {
    fetch(key) * 2
}

test \"mocked fetch doubles\" {
    mock fetch = |key| key.byte_len()
    assert_eq(twice(\"abc\"), 6)
}

test \"wrong expectation\" {
    mock fetch = |key| 1
    assert_eq(twice(\"abc\"), 7)
}
";

fn zdeck_lib() -> String {
    format!("zdeck={}", example("zdeck.mr"))
}

fn lithra_lib() -> String {
    format!("lithra={}", example("lithra.mr"))
}

#[test]
fn help_lists_v02_commands() {
    let out = morrow(&["--help"]);
    assert_exit(&out, 0);
    for sub in ["test", "schema", "reach", "replay"] {
        assert!(
            stdout(&out).contains(&format!("\n  {sub} ")),
            "help lists `{sub}`"
        );
        let out = morrow(&[sub, "--help"]);
        assert_exit(&out, 0);
        assert!(stdout(&out).contains(&format!("morrow {sub} [--json]")));
    }
    assert!(stdout(&morrow(&["run", "-h"])).contains("--record <path>"));

    let out = morrow(&["replay", &example("hello.mr")]);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("missing transcript file"));
}

#[test]
fn test_runs_every_example_suite() {
    for (lib, file, passed) in [
        (None, "hello.mr", 4),
        (Some(zdeck_lib()), "zdeck_completer.mr", 6),
        (Some(lithra_lib()), "lithra_package.mr", 7),
    ] {
        let mut args = vec![String::from("test")];
        if let Some(lib) = &lib {
            args.extend([String::from("--lib"), lib.clone()]);
        }
        args.push(example(file));
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = morrow(&arg_refs);
        assert_exit(&out, 0);
        let text = stdout(&out);
        assert!(
            text.ends_with(&format!("\ntest result: ok. {passed} passed; 0 failed\n")),
            "{file}: {text}"
        );
        assert_eq!(text.matches(" ... ok\n").count(), passed, "{text}");
    }

    let out = morrow(&["test", "--json", &example("hello.mr")]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"ok\":true,\"passed\":4,\"failed\":0,\"tests\":[{\"name\":\"giants are labelled by mass\",\"passed\":true,\"fuel_used\":"),
        "{json}"
    );
}

#[test]
fn test_reports_failures_and_limits() {
    let dir = scratch("test_reports_failures_and_limits");
    let file = dir.join("suite.mr");
    fs::write(&file, FAILING_TESTS).unwrap();
    let path = file.display().to_string();

    let out = morrow(&["test", &path]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(
        text.starts_with("test mocked fetch doubles ... ok\ntest wrong expectation ... FAILED\n"),
        "{text}"
    );
    assert!(
        text.contains("---- wrong expectation ----\ntrap AssertionFailed: "),
        "{text}"
    );
    assert!(
        text.contains("  at test wrong expectation (suite:14:5)"),
        "{text}"
    );
    assert!(
        text.ends_with("test result: FAILED. 1 passed; 1 failed\n"),
        "{text}"
    );

    let out = morrow(&["test", "--json", &path]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"ok\":false,\"passed\":1,\"failed\":1,"),
        "{json}"
    );
    assert!(
        json.contains("\"trap\":{\"trap\":\"AssertionFailed\""),
        "{json}"
    );

    // A tiny fuel budget fails every test with OutOfFuel.
    let out = morrow(&["test", "--fuel", "3", "--json", &path]);
    assert_exit(&out, 1);
    assert_eq!(stdout(&out).matches("\"trap\":\"OutOfFuel\"").count(), 2);

    // The production build ignores test blocks entirely.
    let out = morrow(&["check", &path]);
    assert_exit(&out, 0);
}

#[test]
fn schema_lists_capabilities_for_source_and_bytecode() {
    let lib = zdeck_lib();
    let completer = example("zdeck_completer.mr");

    let out = morrow(&["schema", "--lib", &lib, &completer]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.starts_with("program sha256: "), "{text}");
    assert!(
        text.contains(
            "exports:\n  complete(zdeck.Context) -> List<zdeck.Candidate>\n    may call: zdeck.env, zdeck.git_branches, zdeck.git_remotes\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("  zdeck.env(String) -> Option<String>\n"),
        "{text}"
    );
    assert!(
        text.contains("  enum zdeck.Kind { Subcommand, Flag, Branch, File }\n"),
        "{text}"
    );

    let out = morrow(&["schema", "--json", "--lib", &lib, &completer]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"schema_version\":1,\"program_sha256\":\""),
        "{json}"
    );
    assert!(
        json.contains("\"may_call\":[\"zdeck.env\",\"zdeck.git_branches\",\"zdeck.git_remotes\"]")
    );

    let dir = scratch("schema_lists_capabilities_for_source_and_bytecode");
    let mrb = dir.join("completer.mrb").display().to_string();
    assert_exit(
        &morrow(&["compile", "--lib", &lib, &completer, "-o", &mrb]),
        0,
    );
    let out = morrow(&["schema", "--json", &mrb]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), json, "bytecode and source manifests agree");

    let out = morrow(&["schema", &example("hello.mr")]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("may call: (no host functions)\n\nexterns:\n  (none)\n"));
}

#[test]
fn reach_lists_host_functions_per_export() {
    let lib = lithra_lib();
    let pkg = example("lithra_package.mr");

    let out = morrow(&["reach", "--lib", &lib, &pkg, "package"]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "lithra.log\nlithra.read_config\nlithra.resolve_dep\n"
    );

    let out = morrow(&["reach", "--json", "--lib", &lib, &pkg]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "{\"exports\":[{\"export\":\"package\",\"may_call\":[\"lithra.log\",\"lithra.read_config\",\"lithra.resolve_dep\"]}]}\n"
    );

    let out = morrow(&["reach", &example("hello.mr")]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "main: (no host functions)\n");

    let out = morrow(&["reach", "--json", "--lib", &lib, &pkg, "nope"]);
    assert_exit(&out, 1);
    assert_eq!(
        stdout(&out),
        "{\"ok\":false,\"error\":\"export `nope` not found; available exports: package\"}\n"
    );
}

#[test]
fn run_record_then_replay() {
    let dir = scratch("run_record_then_replay");
    let transcript = dir.join("hello.json");
    let transcript_path = transcript.display().to_string();
    let hello = example("hello.mr");

    let out = morrow(&["run", "--record", &transcript_path, &hello]);
    assert_exit(&out, 0);
    let saved = fs::read_to_string(&transcript).unwrap();
    assert!(
        saved.starts_with("{\"version\":1,\"program_sha256\":\""),
        "{saved}"
    );
    assert!(
        saved.contains("\"export\":\"main\",\"args\":[],"),
        "{saved}"
    );

    let out = morrow(&["replay", &hello, &transcript_path]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).starts_with("replay ok: `main` reproduced \"Hello, 4 worlds"),
        "{}",
        stdout(&out)
    );

    let out = morrow(&["replay", "--json", &hello, &transcript_path]);
    assert_exit(&out, 0);
    assert!(stdout(&out).starts_with(
        "{\"ok\":true,\"export\":\"main\",\"calls\":0,\"outcome\":{\"value\":\"Hello"
    ));

    // A trapping run (unbound extern) records and replays the same trap.
    let probe = dir.join("probe.mr");
    fs::write(
        &probe,
        "import zdeck\n\npub fn main() -> Int {\n    zdeck.git_branches(\"/repo\").len()\n}\n",
    )
    .unwrap();
    let probe = probe.display().to_string();
    let trap_transcript = dir.join("probe.json").display().to_string();
    let lib = zdeck_lib();
    let out = morrow(&["run", "--lib", &lib, "--record", &trap_transcript, &probe]);
    assert_exit(&out, 1);
    let out = morrow(&["replay", "--lib", &lib, &probe, &trap_transcript]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out)
            .contains("reproduced trap HostError: extern fn `zdeck.git_branches` is not bound"),
        "{}",
        stdout(&out)
    );
    assert!(stdout(&out).contains("with 1 host call(s)"));

    // Replaying against a different program is refused.
    let out = morrow(&["replay", "--lib", &lib, &probe, &transcript_path]);
    assert_exit(&out, 1);
    assert!(stderr(&out).starts_with("replay diverged: program digest mismatch"));

    let bad = dir.join("bad.json");
    fs::write(&bad, "{\"version\":1}").unwrap();
    let out = morrow(&["replay", &hello, &bad.display().to_string()]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("invalid transcript"),
        "{}",
        stderr(&out)
    );
}

/// Record a lithra build with a real Rust host, then replay it with the CLI alone.
#[test]
fn replay_host_transcript_offline() {
    use morrow::{FromValue, HostError, HostValue, IntoValue, Limits, Linker, SourceSet};

    let mut sources = SourceSet::new();
    sources
        .add(
            "lithra_package",
            fs::read_to_string(example("lithra_package.mr")).unwrap(),
        )
        .unwrap();
    sources
        .add("lithra", fs::read_to_string(example("lithra.mr")).unwrap())
        .unwrap();
    let program = morrow::compile(
        &sources,
        "lithra_package",
        &morrow::CompileLimits::default(),
    )
    .unwrap();
    let mut linker = Linker::<()>::new();
    linker
        .bind("lithra.resolve_dep", |ctx, (), _| {
            ctx.charge_fuel(40)
                .map_err(|e| HostError::new(e.to_string()))?;
            Ok::<String, String>(String::from("10.44"))
                .into_value()
                .map_err(|e| HostError::new(e.message))
        })
        .unwrap()
        .bind("lithra.read_config", |_, (), args| {
            let name = String::from_value(&args[0]).map_err(|e| HostError::new(e.message))?;
            Err::<String, String>(format!("no overrides for {name}"))
                .into_value()
                .map_err(|e| HostError::new(e.message))
        })
        .unwrap()
        .bind("lithra.log", |_, (), _| Ok(HostValue::Unit))
        .unwrap();
    let instance = linker.instantiate(&program).unwrap();
    let target = HostValue::Record {
        type_name: String::from("lithra.Target"),
        fields: vec![
            HostValue::Variant {
                type_name: String::from("lithra.Arch"),
                variant_name: String::from("X86_64"),
                fields: Vec::new(),
            },
            HostValue::Variant {
                type_name: String::from("lithra.Os"),
                variant_name: String::from("Linux"),
                fields: Vec::new(),
            },
            HostValue::Bool(true),
        ],
    };
    let (result, transcript) = instance
        .record(
            &mut morrow::Vm::new(),
            &mut (),
            "package",
            &[target],
            Limits::default(),
        )
        .unwrap();
    let outcome = result.unwrap();

    let dir = scratch("replay_host_transcript_offline");
    let file = dir.join("build.json");
    fs::write(&file, transcript.to_json()).unwrap();
    let path = file.display().to_string();
    let lib = lithra_lib();
    let pkg = example("lithra_package.mr");

    let out = morrow(&["replay", "--json", "--lib", &lib, &pkg, &path]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"ok\":true,\"export\":\"package\",\"calls\":6,"),
        "{json}"
    );
    assert!(json.ends_with(&format!(
        ",\"fuel_used\":{},\"mem_peak\":{}}}\n",
        outcome.stats.fuel_used, outcome.stats.mem_peak
    )));

    // Tampering with the recorded host fuel is caught bit for bit.
    fs::write(
        &file,
        transcript
            .to_json()
            .replacen("\"host_fuel\":40", "\"host_fuel\":41", 1),
    )
    .unwrap();
    let out = morrow(&["replay", "--lib", &lib, &pkg, &path]);
    assert_exit(&out, 1);
    let err = stderr(&out);
    assert!(
        err.starts_with("replay diverged: counters diverged"),
        "{err}"
    );

    let out = morrow(&["replay", "--json", "--lib", &lib, &pkg, &path]);
    assert_exit(&out, 1);
    assert!(stdout(&out).starts_with("{\"ok\":false,\"divergence\":\"counters diverged"));
}
