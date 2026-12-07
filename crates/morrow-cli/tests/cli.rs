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
        "check", "fmt", "compile", "run", "test", "schema", "reach", "replay", "disasm", "fix",
        "explain", "lsp",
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

    let out = morrow(&["--version"]);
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
    // rustc style: header, `-->` location with the file path, excerpt, and carets.
    assert!(
        err.starts_with("error[E0103]: unknown name `missing`\n --> "),
        "{err}"
    );
    assert!(err.contains(&format!(" --> {bad}:3:9\n  |\n")), "{err}");
    assert!(
        err.contains("3 |     x + missing\n  |         ^^^^^^^"),
        "{err}"
    );
    assert!(
        !err.contains('\x1b'),
        "no colors when stderr is not a terminal"
    );
    assert!(err.ends_with("\nerror: could not check `bad` due to 1 error\n"));

    let out = morrow(&["check", "--json", &bad]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(json.starts_with("{\"ok\":false,\"diagnostics\":[{\"code\":\"E0103\""));
    assert!(
        json.contains(&format!(
            "\"module\":\"bad\",\"path\":\"{bad}\",\"line\":3,\"col\":9"
        )),
        "{json}"
    );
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
    assert!(stderr(&out).contains("broken.mr:1:14"), "{}", stderr(&out));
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
    assert!(
        err.starts_with("trap [OutOfFuel]: fuel limit exhausted\n"),
        "{err}"
    );
    // The offending source line, the stack trace, resource stats, and a help hint.
    assert!(err.contains(&format!(" --> {path}:3:5\n")), "{err}");
    assert!(err.contains("3 |     while true {\n  |     ^\n"), "{err}");
    assert!(err.contains("  at main (spin:3:5)\n"), "{err}");
    assert!(err.contains("= stats: fuel_used=50, mem_peak="), "{err}");
    assert!(
        err.contains("= help: script exceeded its instruction budget"),
        "{err}"
    );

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
        text.contains("---- wrong expectation ----\ntrap [AssertionFailed]: "),
        "{text}"
    );
    assert!(
        text.contains("14 |     assert_eq(twice(\"abc\"), 7)\n"),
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

// ----- explain, fix, lsp, and morrow.toml projects -------------------------------------------

/// A script whose only error has a machine-applicable fix.
const IMMUTABLE_SCRIPT: &str = "pub fn main() -> Int {\n    let x = 1; x = 2\n    x\n}\n";

#[test]
fn explain_prints_examples_and_suggests_codes() {
    let out = morrow(&["explain", "E0210"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.starts_with("E0210: mutation of an immutable binding\n\n"),
        "{text}"
    );
    assert!(
        text.contains("\nBroken:\n\n    fn count() -> Int {\n        let x = 1\n"),
        "{text}"
    );
    assert!(text.contains("\nFixed:\n\n"), "{text}");
    assert!(text.contains("        let mut x = 1\n"), "{text}");

    // Codes are case-insensitive.
    assert_eq!(stdout(&morrow(&["explain", "e0210"])), text);

    let out = morrow(&["explain", "E021O"]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("unknown error code `E021O`; did you mean `E0210`?"),
        "{}",
        stderr(&out)
    );

    let out = morrow(&["explain", "--list"]);
    assert_exit(&out, 0);
    let list = stdout(&out);
    for code in ["E0010", "E0103", "E0210", "E0240", "E0320", "W0001"] {
        assert!(list.contains(&format!("{code}  ")), "{list}");
    }

    let out = morrow(&["explain"]);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("missing error code"));
}

#[test]
fn fix_applies_machine_applicable_fixes() {
    let dir = scratch("fix_applies_machine_applicable_fixes");
    let file = dir.join("counter.mr");
    fs::write(&file, IMMUTABLE_SCRIPT).unwrap();
    let path = file.display().to_string();

    assert_exit(&morrow(&["check", &path]), 1);

    let out = morrow(&["fix", "--dry-run", &path]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        format!(
            "would fix {path}:2:5: [E0210] make `x` mutable\nwould apply 1 fix to `{path}` (dry run: file unchanged)\n"
        )
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), IMMUTABLE_SCRIPT);

    let out = morrow(&["fix", "--dry-run", "--json", &path]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "{\"ok\":true,\"applied\":1,\"dry_run\":true,\"written\":false,\"fixes\":[{\"code\":\"E0210\",\"title\":\"make `x` mutable\",\"line\":2,\"col\":5}],\"skipped\":0,\"remaining_errors\":0}\n"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), IMMUTABLE_SCRIPT);

    let out = morrow(&["fix", &path]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).ends_with(&format!("applied 1 fix to `{path}`\n")),
        "{}",
        stdout(&out)
    );
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "pub fn main() -> Int {\n    let mut x = 1; x = 2\n    x\n}\n"
    );
    let out = morrow(&["check", &path]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "ok: counter (1 module)\n");
    assert_eq!(stdout(&morrow(&["run", &path])), "2\n");

    let out = morrow(&["fix", &path]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        format!("no machine-applicable fixes for `{path}`\n")
    );
}

#[test]
fn fix_reports_errors_it_cannot_fix() {
    let dir = scratch("fix_reports_errors_it_cannot_fix");
    let file = dir.join("bad.mr");
    fs::write(&file, BAD_SCRIPT).unwrap();
    let path = file.display().to_string();
    let out = morrow(&["fix", "--json", &path]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "{\"ok\":true,\"applied\":0,\"dry_run\":false,\"written\":false,\"fixes\":[],\"skipped\":0,\"remaining_errors\":1}\n"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), BAD_SCRIPT);

    let out = morrow(&["fix", "--json", "/definitely/not/here.mr"]);
    assert_exit(&out, 1);
    assert!(stdout(&out).starts_with("{\"ok\":false,\"error\":\"cannot read"));
}

/// A project using `[libs]`, `[modules].roots`, and `[limits]`, with no `--lib` flags.
fn write_project(dir: &Path) {
    fs::create_dir_all(dir.join("src/util")).unwrap();
    fs::create_dir_all(dir.join("vendor")).unwrap();
    fs::write(
        dir.join("morrow.toml"),
        "# demo project\n[package]\nname = \"demo\"\nmorrow = \"0.2\"\n\n[modules]\nroots = [\"src\"]\n\n[libs]\nzdeck = \"vendor/zdeck.mr\"\n\n[limits]\nfuel = 50\n",
    )
    .unwrap();
    fs::copy(example("zdeck.mr"), dir.join("vendor/zdeck.mr")).unwrap();
    fs::copy(example("zdeck_completer.mr"), dir.join("src/completer.mr")).unwrap();
    fs::write(
        dir.join("src/util/math.mr"),
        "pub fn add(a: Int, b: Int) -> Int {\n    a + b\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/main.mr"),
        "import util.math\n\npub fn main() -> Int {\n    math.add(1, 2)\n}\n",
    )
    .unwrap();
    fs::write(dir.join("src/spin.mr"), LOOP_SCRIPT).unwrap();
}

#[test]
fn morrow_toml_project_needs_no_lib_flags() {
    let dir = scratch("morrow_toml_project_needs_no_lib_flags");
    write_project(&dir);
    let main = dir.join("src/main.mr").display().to_string();
    let completer = dir.join("src/completer.mr").display().to_string();
    let spin = dir.join("src/spin.mr").display().to_string();

    // `[modules].roots`: `import util.math` resolves to src/util/math.mr.
    let out = morrow(&["check", &main]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "ok: main (5 modules)\n");
    assert_eq!(stdout(&morrow(&["run", &main])), "3\n");

    // `[libs]`: `import zdeck` resolves without `--lib`.
    let out = morrow(&["check", "--json", &completer]);
    assert_exit(&out, 0);
    let out = morrow(&["reach", &completer, "complete"]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "zdeck.env\nzdeck.git_branches\nzdeck.git_remotes\n"
    );

    // `--lib` still overrides a manifest lib of the same name.
    let out = morrow(&[
        "check",
        "--lib",
        &format!("zdeck={}", example("hello.mr")),
        &completer,
    ]);
    assert_exit(&out, 1);

    // `[limits]` are the defaults; flags win over them.
    let out = morrow(&["run", "--json", &spin]);
    assert_exit(&out, 1);
    assert!(
        stdout(&out).contains("\"fuel_used\":50,"),
        "{}",
        stdout(&out)
    );
    let out = morrow(&["run", "--json", "--fuel", "70", &spin]);
    assert_exit(&out, 1);
    assert!(
        stdout(&out).contains("\"fuel_used\":70,"),
        "{}",
        stdout(&out)
    );

    // Diagnostics in an imported module point at that module's file.
    fs::write(
        dir.join("src/util/math.mr"),
        "pub fn add(a: Int, b: Int) -> Int {\n    a + c\n}\n",
    )
    .unwrap();
    let out = morrow(&["check", &main]);
    assert_exit(&out, 1);
    let err = stderr(&out);
    assert!(
        err.contains(&format!("{}:2:9", dir.join("src/util/math.mr").display())),
        "{err}"
    );

    // A broken manifest is reported with its path and line number.
    fs::write(
        dir.join("morrow.toml"),
        "[modules]\nroots = [\"src\"]\n\n[dependencies]\n",
    )
    .unwrap();
    let out = morrow(&["check", &main]);
    assert_exit(&out, 1);
    assert_eq!(
        stderr(&out),
        format!(
            "error: {}:4: unknown section `[dependencies]`; expected [package], [modules], [libs], or [limits]\n",
            dir.join("morrow.toml").display()
        )
    );
}

#[test]
fn lsp_serves_stdio_and_has_help() {
    let out = Command::new(env!("CARGO_BIN_EXE_morrow"))
        .arg("lsp")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("spawn morrow lsp");
    assert_exit(&out, 0);

    let out = morrow(&["lsp", "--help"]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("morrow lsp [--stdio]"));

    let out = morrow(&["lsp", "file.mr"]);
    assert_exit(&out, 2);
}
