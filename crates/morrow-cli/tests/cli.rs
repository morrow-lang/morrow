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
fn handbook_lists_every_cli_command() {
    let handbook =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/docs.html"))
            .unwrap();
    let (_, reference) = handbook.split_once("id=\"cli\"").unwrap();
    let (table, _) = reference.split_once("</table>").unwrap();
    let out = morrow(&["--help"]);
    assert_exit(&out, 0);
    let help = stdout(&out);
    let (_, commands) = help.split_once("Commands:\n").unwrap();
    let (commands, _) = commands.split_once("\nOptions:").unwrap();
    for line in commands.lines().filter_map(|line| line.strip_prefix("  ")) {
        if line.starts_with(' ') {
            continue; // Wrapped description.
        }
        let command = line.split_whitespace().next().unwrap();
        assert!(
            table.contains(&format!("morrow {command} "))
                || table.contains(&format!("morrow {command}</code>")),
            "missing `morrow {command}` in the handbook CLI table"
        );
    }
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
    let escaped_bad = bad.replace('\\', "\\\\");
    assert!(
        json.contains(&format!(
            "\"module\":\"bad\",\"path\":\"{escaped_bad}\",\"line\":3,\"col\":9"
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
        "config/machine.mr",
        "config/editor.mr",
        "recipes/recipe.mr",
        "recipes/packages.mr",
        "hello.mr",
        "complete.mr",
        "zdeck.mr",
        "zdeck_completer.mr",
        "lithra.mr",
        "lithra_package.mr",
        "durable_approval.mr",
        "release_flow.mr",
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
    assert!(err.contains(&format!(" --> {path}:4:9\n")), "{err}");
    assert!(err.contains("4 |         i += 1\n  |         ^\n"), "{err}");
    assert!(err.contains("  at main (spin:4:9)\n"), "{err}");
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
        (None, "hello.mr", 5),
        (None, "complete.mr", 1),
        (Some(zdeck_lib()), "zdeck_completer.mr", 6),
        (Some(lithra_lib()), "lithra_package.mr", 7),
        (None, "durable_approval.mr", 2),
        (None, "release_flow.mr", 1),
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
        assert_eq!(text.matches(" ... ok").count(), passed, "{text}");
    }

    let out = morrow(&["test", "--json", &example("hello.mr")]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"ok\":true,\"passed\":5,\"failed\":0,\"tests\":[{\"name\":\"giants are labelled by mass\",\"passed\":true,\"fuel_used\":"),
        "{json}"
    );
}

const PROPERTY_TESTS: &str = "\
record Point {
    x: Int,
    y: Int,
}

test \"max commutes\"(a: Int, b: Int) {
    assert_eq(a.max(b), b.max(a))
}

test \"points stay close\"(p: Point, label: String) {
    assert(p.x < 100)
}
";

#[test]
fn test_fuzz_shrinks_saves_and_replays_counterexamples() {
    let dir = scratch("test_fuzz_shrinks_saves_and_replays_counterexamples");
    let file = dir.join("props.mr");
    fs::write(&file, PROPERTY_TESTS).unwrap();
    let path = file.display().to_string();
    let out_dir = dir.join("fuzz-out");
    let out_path = out_dir.display().to_string();

    let args = [
        "test",
        "--fuzz",
        "--seed",
        "7",
        "--fuzz-out",
        &out_path,
        &path,
    ];
    let out = morrow(&args);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(
        text.starts_with("test max commutes ... ok (256 cases)\n"),
        "{text}"
    );
    assert!(
        text.contains("test points stay close ... FAILED (failed at case "),
        "{text}"
    );
    assert!(text.contains("Seed 7 found it at case "), "{text}");
    assert!(
        text.contains("    p     = Point(x: 100, y: 0)\n    label = \"\"\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!("Reproduce: morrow test --fuzz --seed 7 {path}\n")),
        "{text}"
    );
    // The same seed reproduces the same report.
    assert_eq!(stdout(&morrow(&args)), text);

    let args_file = out_dir.join("points-stay-close.args.json");
    let saved = fs::read_to_string(&args_file).unwrap();
    assert!(
        saved.starts_with("{\"test\":\"points stay close\",\"seed\":\"7\",\"case_index\":"),
        "{saved}"
    );
    assert!(
        saved.contains("\"minimized_args\":[{\"x\":100,\"y\":0},\"\"]"),
        "{saved}"
    );
    let transcript = out_dir.join("points-stay-close.transcript.json");
    let transcript_path = transcript.display().to_string();
    assert!(text.contains(&format!(
        "Replay: morrow replay --tests {path} {transcript_path}\n"
    )));

    let out = morrow(&["replay", "--tests", &path, &transcript_path]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).starts_with(
            "replay ok: `test points stay close` reproduced trap AssertionFailed: assertion failed"
        ),
        "{}",
        stdout(&out)
    );
    let image = out_dir.join("tests.mrb").display().to_string();
    let out = morrow(&["replay", "--json", &image, &transcript_path]);
    assert_exit(&out, 0);
    assert!(stdout(&out).starts_with("{\"ok\":true,\"export\":\"test points stay close\""));
    // Without `--tests` the production build has no test functions to start.
    assert_exit(&morrow(&["replay", &path, &transcript_path]), 1);

    let out = morrow(&["test", "--json", "--cases", "64", "--seed", "0x7", &path]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(
        json.contains("\"fuzz\":{\"seed\":\"7\",\"cases_run\":64,\"discarded\":0,\"shrink_steps\":0,\"failure\":null}"),
        "{json}"
    );
    assert!(json.contains("\"failure\":{\"case_index\":"), "{json}");
    assert!(
        json.contains("\"minimized_args\":[{\"x\":100,\"y\":0},\"\"]"),
        "{json}"
    );

    let out = morrow(&["test", "--seed", "random", "--cases", "2", &path]);
    let err = stderr(&out);
    assert!(err.starts_with("morrow test: random seed "), "{err}");
    assert!(stdout(&out).starts_with("test max commutes ... ok (2 cases)\n"));

    let out = morrow(&["test", "--seed", "-3", &path]);
    assert_exit(&out, 2);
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
    // The original `exports` array is unchanged; extern signatures, the program hash, and
    // the version follow so the output doubles as a `reach --diff` lockfile.
    let json = stdout(&out);
    assert!(
        json.starts_with(
            "{\"exports\":[{\"export\":\"package\",\"may_call\":[\"lithra.log\",\"lithra.read_config\",\"lithra.resolve_dep\"]}],\"externs\":[{\"name\":\"lithra.log\",\"signature\":\"(String) -> Unit\",\"types\":{}},"
        ),
        "{json}"
    );
    assert!(json.contains(",\"program_sha256\":\""), "{json}");
    assert!(json.ends_with(",\"schema_version\":1}\n"), "{json}");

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

const REACH_HOST: &str = "\
pub record Req { url: String }
pub extern fn log(msg: String) -> Unit
pub extern fn fetch(req: Req) -> Int
pub extern fn now() -> Int
";

const REACH_V1: &str = "import host\n\
pub fn main() -> Int {\n    host.log(\"start\")\n    host.now()\n}\n";

/// Write `(name, text)` files into a fresh scratch directory.
fn reach_files(test: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = scratch(test);
    for (name, text) in files {
        fs::write(dir.join(name), text).unwrap();
    }
    dir
}

#[test]
fn reach_diff_of_identical_programs_is_clean() {
    let dir = reach_files(
        "reach_diff_clean",
        &[("host.mr", REACH_HOST), ("v1.mr", REACH_V1)],
    );
    let lib = format!("host={}", dir.join("host.mr").display());
    let v1 = dir.join("v1.mr").display().to_string();
    let out = morrow(&[
        "reach",
        "--diff",
        "--fail-on",
        "any",
        "--lib",
        &lib,
        &v1,
        &v1,
    ]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "no capability changes\n");

    let out = morrow(&[
        "reach",
        "--diff",
        "--json",
        "--exit-code",
        "--lib",
        &lib,
        &v1,
        &v1,
    ]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"schema_version\":1,\"widened\":false,\"changed\":false,"),
        "{json}"
    );
    assert!(json.contains("\"note\":\"static upper bound"), "{json}");
}

#[test]
fn reach_diff_gates_on_added_capabilities() {
    let v2 = "import host\n\
        pub fn main() -> Int {\n    host.log(\"start\")\n    host.now() + host.fetch(host.Req(url: \"x\"))\n}\n\
        pub fn audit() -> Int { host.now() }\n";
    let v3 = "import host\npub fn main() -> Int { host.now() }\n";
    let dir = reach_files(
        "reach_diff_gate",
        &[
            ("host.mr", REACH_HOST),
            ("v1.mr", REACH_V1),
            ("v2.mr", v2),
            ("v3.mr", v3),
        ],
    );
    let lib = format!("host={}", dir.join("host.mr").display());
    let path = |name: &str| dir.join(name).display().to_string();

    // A new host call and a new export: widened.
    let out = morrow(&[
        "reach",
        "--diff",
        "--lib",
        &lib,
        &path("v1.mr"),
        &path("v2.mr"),
    ]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "+ export audit\n+ audit -> host.now\n+ main -> host.fetch\n\
         capabilities widened: 2 new edge(s), 0 signature change(s)\n"
    );
    let out = morrow(&[
        "reach",
        "--diff",
        "--fail-on",
        "added",
        "--json",
        "--lib",
        &lib,
        &path("v1.mr"),
        &path("v2.mr"),
    ]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(json.contains("\"widened\":true,\"changed\":true"), "{json}");
    assert!(
        json.contains("\"added_edges\":[{\"export\":\"audit\",\"extern\":\"host.now\"},{\"export\":\"main\",\"extern\":\"host.fetch\"}]"),
        "{json}"
    );
    // `--export` narrows the comparison.
    let out = morrow(&[
        "reach",
        "--diff",
        "--export",
        "main",
        "--lib",
        &lib,
        &path("v1.mr"),
        &path("v2.mr"),
    ]);
    assert_exit(&out, 0);
    assert!(stdout(&out).starts_with("+ main -> host.fetch\n"));

    // Removing a host call only narrows: `added` passes, `any` and `--exit-code` fail.
    let removed = [
        "reach",
        "--diff",
        "--lib",
        &lib,
        &path("v1.mr"),
        &path("v3.mr"),
    ];
    let out = morrow(&[&removed[..], &["--fail-on", "added"]].concat());
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "- main -> host.log\ncapabilities not widened (only removals or pure exports changed)\n"
    );
    let out = morrow(&[&removed[..], &["--fail-on", "any"]].concat());
    assert_exit(&out, 1);
    let out = morrow(&[&removed[..], &["--exit-code", "--json"]].concat());
    assert_exit(&out, 1);
    assert!(stdout(&out).contains("\"widened\":false,\"changed\":true"));
}

#[test]
fn reach_diff_uses_a_saved_lockfile_and_reports_signature_changes() {
    let host2 = REACH_HOST.replace("{ url: String }", "{ url: String, body: String }");
    let v1 = "import host\npub fn main() -> Int { host.fetch(host.Req(url: \"x\")) }\n";
    let v2 = "import host\npub fn main() -> Int { host.fetch(host.Req(url: \"x\", body: \"\")) }\n";
    let dir = reach_files(
        "reach_diff_lockfile",
        &[
            ("host.mr", REACH_HOST),
            ("host2.mr", &host2),
            ("v1.mr", v1),
            ("v2.mr", v2),
        ],
    );
    let path = |name: &str| dir.join(name).display().to_string();
    let lib1 = format!("host={}", path("host.mr"));
    let lib2 = format!("host={}", path("host2.mr"));

    let out = morrow(&["reach", "--json", "--lib", &lib1, &path("v1.mr")]);
    assert_exit(&out, 0);
    let lock = dir.join("reach.json");
    fs::write(&lock, stdout(&out)).unwrap();
    let lock = lock.display().to_string();

    // The lockfile against the same source is clean.
    let out = morrow(&[
        "reach",
        "--diff",
        "--exit-code",
        "--lib",
        &lib1,
        &lock,
        &path("v1.mr"),
    ]);
    assert_exit(&out, 0);

    // A structural field change of a reachable extern's record widens.
    let out = morrow(&[
        "reach",
        "--diff",
        "--fail-on",
        "added",
        "--new-lib",
        &lib2,
        &lock,
        &path("v2.mr"),
    ]);
    assert_exit(&out, 1);
    assert_eq!(
        stdout(&out),
        "~ host.fetch: `(host.Req) -> Int where host.Req = record { url: String }` -> \
         `(host.Req) -> Int where host.Req = record { url: String, body: String }`\n\
         capabilities widened: 0 new edge(s), 1 signature change(s)\n"
    );

    // Bytecode works on either side.
    let mrb = dir.join("v1.mrb").display().to_string();
    let out = morrow(&["compile", "--lib", &lib1, &path("v1.mr"), "-o", &mrb]);
    assert_exit(&out, 0);
    let out = morrow(&[
        "reach",
        "--diff",
        "--exit-code",
        "--lib",
        &lib1,
        &mrb,
        &path("v1.mr"),
    ]);
    assert_exit(&out, 0);
}

#[test]
fn reach_diff_reports_load_and_usage_errors_with_exit_2() {
    let dir = reach_files(
        "reach_diff_errors",
        &[("bad.mr", BAD_SCRIPT), ("junk.json", "{\"exports\":3}")],
    );
    let path = |name: &str| dir.join(name).display().to_string();
    let hello = example("hello.mr");

    let out = morrow(&["reach", "--diff", &path("missing.mr"), &hello]);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("cannot read"));
    let out = morrow(&["reach", "--diff", &path("bad.mr"), &hello]);
    assert_exit(&out, 2);
    let out = morrow(&["reach", "--diff", "--json", &path("junk.json"), &hello]);
    assert_exit(&out, 2);
    assert!(stdout(&out).starts_with("{\"ok\":false,\"error\":\"invalid reach snapshot"));
    let out = morrow(&["reach", "--diff", "--export", "nope", &hello, &hello]);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("export `nope` is in neither OLD nor NEW"));
    let out = morrow(&["reach", "--diff", &hello]);
    assert_exit(&out, 2);
    let out = morrow(&["reach", "--fail-on", "any", &hello]);
    assert_exit(&out, 2);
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
    let math_path = dir.join("src").join("util").join("math.mr");
    assert!(
        err.contains(&format!("{}:2:9", math_path.display())),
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

const READ_SCRIPT: &str = "#!/usr/bin/env morrow
import sys

pub fn main(args: List<String>) -> Result<Int, String> {
    let text = sys.read_text(args.get(0).unwrap_or(\"in.txt\"))?
    sys.println(f\"read {text.byte_len()} bytes\")
    Ok(text.byte_len())
}
";

#[test]
fn sys_scripts_are_refused_before_running_without_permissions() {
    let dir = scratch("sys_refused");
    let script = dir.join("tool.mr");
    fs::write(&script, READ_SCRIPT).unwrap();
    let script = script.display().to_string();

    let out = morrow(&["run", &script, "in.txt"]);
    assert_exit(&out, 1);
    assert!(stdout(&out).is_empty(), "no code ran: {}", stdout(&out));
    let err = stderr(&out);
    assert!(err.contains("sys.read_text needs --allow-read"), "{err}");
    assert!(err.contains("re-run with: --allow-read"), "{err}");

    // `--json` owns stdout, so a reachable `sys.println` is refused too.
    let out = morrow(&["run", "--json", "--allow-read", &script]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(json.starts_with("{\"ok\":false,\"error\":"), "{json}");
    assert!(json.contains("sys.println writes to stdout"), "{json}");

    let out = morrow(&["run", "--plan", "--json", "--allow-read=.", &script]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(
        json.contains("\"name\":\"sys.read_text\",\"permission\":\"read\",\"status\":\"scoped\""),
        "{json}"
    );
    assert!(
        json.contains("\"limits\":{\"fuel\":10000000,\"memory\":33554432,"),
        "{json}"
    );
    assert!(json.contains("\"runnable\":true"), "{json}");

    let out = morrow(&["run", "--plan", &script]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).contains("missing: --allow-read"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn sys_scripts_run_with_scoped_permissions_and_args() {
    let dir = scratch("sys_scoped");
    let data = dir.join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("in.txt"), "hello").unwrap();
    fs::write(dir.join("secret.txt"), "secret").unwrap();
    let script = dir.join("tool.mr");
    fs::write(&script, READ_SCRIPT).unwrap();
    let script = script.display().to_string();
    let grant = format!("--allow-read={}", data.display());

    let inside = data.join("in.txt").display().to_string();
    let out = morrow(&["run", &grant, &script, "--", &inside]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "read 5 bytes\n5\n");

    let outside = data.join("../secret.txt").display().to_string();
    let out = morrow(&["run", &grant, &script, &outside]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("is outside what --allow-read grants"),
        "{}",
        stderr(&out)
    );

    let missing = format!("--allow-read={}", dir.join("nope").display());
    let out = morrow(&["run", &missing, &script]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("cannot grant `--allow-read="),
        "{}",
        stderr(&out)
    );
}

#[cfg(unix)]
#[test]
fn shebang_scripts_execute_directly_and_replay_offline() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = scratch("sys_shebang");
    let bin_dir = Path::new(env!("CARGO_BIN_EXE_morrow")).parent().unwrap();
    let script = dir.join("tool");
    fs::write(
        &script,
        "#!/usr/bin/env -S morrow run --allow-read\nimport sys\n\npub fn main(args: List<String>) -> Result<Unit, String> {\n    if args.is_empty() {\n        sys.exit(3)\n    }\n    let text = sys.read_text(args.get(0).unwrap_or(\"\"))?\n    sys.println(text.trim())\n    Ok(())\n}\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let input = dir.join("in.txt");
    fs::write(&input, "recorded\n").unwrap();
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run = |args: &[&str]| {
        Command::new(&script)
            .args(args)
            .env("PATH", &path)
            .output()
            .unwrap()
    };
    let out = run(&[&input.display().to_string()]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "recorded\n");
    let out = run(&[]);
    assert_exit(&out, 3);

    // `morrow <file>` shorthand with --record; replay needs none of the original files.
    let transcript = dir.join("t.json");
    let out = morrow(&[
        "run",
        "--allow-read",
        "--record",
        &transcript.display().to_string(),
        &script.display().to_string(),
        &input.display().to_string(),
    ]);
    assert_exit(&out, 0);
    let mode = fs::metadata(&transcript).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    fs::remove_file(&input).unwrap();
    let out = morrow(&[
        "replay",
        &script.display().to_string(),
        &transcript.display().to_string(),
    ]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).contains("reproduced Ok(())"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn run_prints_results_and_evaluates_expressions() {
    let dir = scratch("run_results");
    let unit = dir.join("unit.mr");
    fs::write(&unit, "pub fn main() {}\n").unwrap();
    let out = morrow(&["run", &unit.display().to_string()]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "");

    let failing = dir.join("failing.mr");
    fs::write(
        &failing,
        "pub fn main() -> Result<Int, String> {\n    Err(\"no config\")\n}\n",
    )
    .unwrap();
    let out = morrow(&[&failing.display().to_string()]);
    assert_exit(&out, 1);
    assert_eq!(stderr(&out), "error: no config\n");
    let out = morrow(&["run", "--json", &failing.display().to_string()]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).contains("\"canonical\":\"Err(\\\"no config\\\")\""),
        "{}",
        stdout(&out)
    );

    let out = morrow(&["run", "-e", "1 + 2 * 3"]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "7\n");
    let out = morrow(&["run", "-e", "import std.size; size.parse(\"2KiB\")"]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "{\"Ok\":2048}\n");
    let out = morrow(&["run", "--json", "-e", "[1, 2]"]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).starts_with("{\"ok\":true,\"value\":[1,2],"),
        "{}",
        stdout(&out)
    );
    let out = morrow(&["run", "-e", "import sys; sys.args()", "a", "b"]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "[\"a\",\"b\"]\n");
}

#[test]
fn sys_is_available_to_check_test_and_reach_but_not_as_a_lib() {
    let tool = example("sys_tool.mr");
    let out = morrow(&["check", &tool]);
    assert_exit(&out, 0);
    let out = morrow(&["test", &tool]);
    assert_exit(&out, 0);
    let out = morrow(&["reach", &tool, "main"]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "sys.eprintln\nsys.exit\nsys.println\nsys.read_text\n"
    );
    let out = morrow(&[
        "check",
        "--lib",
        &format!("sys={}", example("hello.mr")),
        &tool,
    ]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("`sys` is reserved"),
        "{}",
        stderr(&out)
    );
}

const CHECKPOINT_SCRIPT: &str = "\
import sys

fn spin(n: Int) -> Int {
    let mut i = 0
    let mut total = 0
    while i < n {
        total += i
        i += 1
    }
    total
}

pub fn main(args: List<String>) -> Int {
    let mut round = 0
    let mut acc = [args.len()]
    while round < 4 {
        sys.println(f\"round {round}: {spin(50 + round)}\")
        acc.push(spin(round))
        round += 1
    }
    acc.len() + spin(30)
}
";

#[test]
fn run_pause_then_resume_in_a_new_process() {
    let dir = scratch("run_pause_then_resume_in_a_new_process");
    let script = dir.join("count.mr");
    fs::write(&script, CHECKPOINT_SCRIPT).unwrap();
    let script = script.display().to_string();
    let plain = morrow(&["run", &script, "x", "y"]);
    assert_exit(&plain, 0);
    assert!(stdout(&plain).ends_with("440\n"), "{}", stdout(&plain));

    let first = dir.join("first.mrck").display().to_string();
    let paused = morrow(&[
        "run",
        "--pause-after",
        "1500",
        "--save-checkpoint",
        &first,
        &script,
        "x",
        "y",
    ]);
    assert_exit(&paused, 0);
    assert!(
        stderr(&paused).contains("checkpoint saved to"),
        "{}",
        stderr(&paused)
    );
    let bytes = fs::read(&first).unwrap();
    assert_eq!(&bytes[..4], b"MRCK");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&first).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // Pause again partway through the resumed run, then finish from the second checkpoint.
    let second = dir.join("second.mrck").display().to_string();
    let middle = morrow(&[
        "resume",
        "--pause-after",
        "3000",
        "--save-checkpoint",
        &second,
        &first,
        &script,
        "x",
        "y",
    ]);
    assert_exit(&middle, 0);
    let last = morrow(&["resume", &second, &script, "x", "y"]);
    assert_exit(&last, 0);
    assert_eq!(
        format!("{}{}{}", stdout(&paused), stdout(&middle), stdout(&last)),
        stdout(&plain)
    );
    assert!(!stdout(&paused).is_empty() && !stdout(&middle).is_empty());

    // A checkpoint is reusable: resuming the first one again gives the same remainder.
    let again = morrow(&["resume", &first, &script, "x", "y"]);
    assert_exit(&again, 0);
    assert_eq!(
        format!("{}{}", stdout(&paused), stdout(&again)),
        stdout(&plain)
    );

    // `--json` reports the same fuel and memory as the uninterrupted run.
    let compute = dir.join("compute.mr");
    fs::write(
        &compute,
        CHECKPOINT_SCRIPT.replace(
            "sys.println(f\"round {round}: {spin(50 + round)}\")",
            "let _ = spin(50 + round)",
        ),
    )
    .unwrap();
    let compute = compute.display().to_string();
    let plain = morrow(&["run", "--json", &compute]);
    assert_exit(&plain, 0);
    let frozen = dir.join("compute.mrck").display().to_string();
    let paused = morrow(&[
        "run",
        "--json",
        "--pause-after",
        "700",
        "--save-checkpoint",
        &frozen,
        &compute,
    ]);
    assert_exit(&paused, 0);
    assert!(
        stdout(&paused).contains("\"paused\":true"),
        "{}",
        stdout(&paused)
    );
    let resumed = morrow(&["resume", "--json", &frozen, &compute]);
    assert_exit(&resumed, 0);
    assert_eq!(stdout(&resumed), stdout(&plain));
}

#[test]
fn resume_rejects_corrupted_foreign_and_over_limit_checkpoints() {
    let dir = scratch("resume_rejects_corrupted_foreign_and_over_limit_checkpoints");
    let script = dir.join("count.mr");
    fs::write(&script, CHECKPOINT_SCRIPT).unwrap();
    let script = script.display().to_string();
    let checkpoint = dir.join("good.mrck");
    let path = checkpoint.display().to_string();
    let out = morrow(&[
        "run",
        "--fuel",
        "50000000",
        "--pause-after",
        "1000",
        "--save-checkpoint",
        &path,
        &script,
    ]);
    assert_exit(&out, 0);
    let bytes = fs::read(&checkpoint).unwrap();

    let reject = |name: &str, bytes: &[u8], extra: &[&str], needle: &str| {
        let file = dir.join(name);
        fs::write(&file, bytes).unwrap();
        let file = file.display().to_string();
        let mut args = vec!["resume"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&[file.as_str(), script.as_str()]);
        let out = morrow(&args);
        assert_exit(&out, 1);
        assert!(stdout(&out).is_empty(), "{name}: {}", stdout(&out));
        assert!(stderr(&out).contains(needle), "{name}: {}", stderr(&out));
    };
    let mut flipped = bytes.clone();
    flipped[20] ^= 1;
    reject("flipped.mrck", &flipped, &[], "different program");
    reject("truncated.mrck", &bytes[..bytes.len() - 3], &[], "declares");
    reject("garbage.mrck", b"not a checkpoint at all", &[], "MRCK");
    // The run was started with --fuel 50000000, above the 10000000 `sys` default ceiling.
    let ceiling = morrow(&["resume", &path, &script]);
    assert_exit(&ceiling, 1);
    assert!(stderr(&ceiling).contains("exceeds"), "{}", stderr(&ceiling));
    let raised = morrow(&["resume", "--max-fuel", "50000000", &path, &script]);
    assert_exit(&raised, 0);

    // A different program is refused.
    let other = dir.join("other.mr");
    fs::write(&other, CHECKPOINT_SCRIPT.replace("spin(30)", "spin(31)")).unwrap();
    let out = morrow(&[
        "resume",
        "--max-fuel",
        "50000000",
        &path,
        &other.display().to_string(),
    ]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("different program"),
        "{}",
        stderr(&out)
    );

    // Usage errors.
    let out = morrow(&["run", "--pause-after", "10", &script]);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("--save-checkpoint"));
    let out = morrow(&[
        "run",
        "--pause-after",
        "10",
        "--save-checkpoint",
        &path,
        "--record",
        &path,
        &script,
    ]);
    assert_exit(&out, 2);
    let out = morrow(&["resume", &path]);
    assert_exit(&out, 2);
    assert!(stdout(&morrow(&["resume", "--help"])).contains("--max-fuel"));
}

#[test]
#[allow(clippy::too_many_lines)]
fn run_and_resume_sealed_checkpoints() {
    let dir = scratch("run_and_resume_sealed_checkpoints");
    let script = dir.join("count.mr");
    fs::write(&script, CHECKPOINT_SCRIPT).unwrap();
    let script = script.display().to_string();
    let plain = morrow(&["run", &script, "x", "y"]);
    assert_exit(&plain, 0);

    let first = dir.join("first.mrse");
    let first_str = first.display().to_string();
    let hex_key = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    let paused = morrow(&[
        "run",
        "--pause-after",
        "1500",
        "--save-checkpoint",
        &first_str,
        "--seal-key",
        hex_key,
        "--seal-key-id",
        "k-2026-q4",
        "--seal-workflow",
        "wf-cli-1",
        &script,
        "x",
        "y",
    ]);
    assert_exit(&paused, 0);
    assert!(
        stderr(&paused).contains("sealed checkpoint saved to"),
        "{}",
        stderr(&paused)
    );
    let sealed_bytes = fs::read(&first).unwrap();
    assert_eq!(&sealed_bytes[..4], b"MRSE");
    let meta = morrow::inspect_sealed_checkpoint(&sealed_bytes).unwrap();
    assert_eq!(meta.key_id, "k-2026-q4");
    assert_eq!(meta.workflow_id, "wf-cli-1");
    assert!(meta.created_at_ms > 0);

    // Resume via --seal-key-env (with hex: prefix) and re-seal a second checkpoint preserving metadata.
    let second = dir.join("second.mrse");
    let second_str = second.display().to_string();
    let middle = Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args([
            "resume",
            "--seal-key-env",
            "MORROW_TEST_SEAL_KEY",
            "--seal-workflow",
            "wf-cli-1",
            "--pause-after",
            "3000",
            "--save-checkpoint",
            &second_str,
            &first_str,
            &script,
            "x",
            "y",
        ])
        .env("MORROW_TEST_SEAL_KEY", format!("hex:{hex_key}"))
        .output()
        .unwrap();
    assert_exit(&middle, 0);
    let second_bytes = fs::read(&second).unwrap();
    let second_meta = morrow::inspect_sealed_checkpoint(&second_bytes).unwrap();
    assert_eq!(second_meta.key_id, "k-2026-q4");
    assert_eq!(second_meta.workflow_id, "wf-cli-1");

    let last = Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args([
            "resume",
            "--seal-key-env",
            "MORROW_TEST_SEAL_KEY",
            "--seal-key-id",
            "k-2026-q4",
            "--seal-workflow",
            "wf-cli-1",
            &second_str,
            &script,
            "x",
            "y",
        ])
        .env("MORROW_TEST_SEAL_KEY", hex_key)
        .output()
        .unwrap();
    assert_exit(&last, 0);
    assert_eq!(
        format!("{}{}{}", stdout(&paused), stdout(&middle), stdout(&last)),
        stdout(&plain)
    );

    // JSON output reports sealed metadata.
    let compute = dir.join("compute.mr");
    fs::write(
        &compute,
        CHECKPOINT_SCRIPT.replace(
            "sys.println(f\"round {round}: {spin(50 + round)}\")",
            "let _ = spin(50 + round)",
        ),
    )
    .unwrap();
    let compute = compute.display().to_string();
    let json_ck = dir.join("json.mrse").display().to_string();
    let json_paused = morrow(&[
        "run",
        "--json",
        "--pause-after",
        "700",
        "--save-checkpoint",
        &json_ck,
        "--seal-key",
        "utf8-passphrase",
        "--seal-key-id",
        "k-json",
        "--seal-workflow",
        "wf-json",
        &compute,
    ]);
    assert_exit(&json_paused, 0);
    assert!(stdout(&json_paused).contains("\"sealed\":true"));
    assert!(stdout(&json_paused).contains("\"key_id\":\"k-json\""));
    assert!(stdout(&json_paused).contains("\"workflow_id\":\"wf-json\""));
    let json_resumed = morrow(&[
        "resume",
        "--json",
        "--seal-key",
        "utf8-passphrase",
        "--seal-workflow",
        "wf-json",
        &json_ck,
        &compute,
    ]);
    assert_exit(&json_resumed, 0);
    assert_eq!(
        stdout(&json_resumed),
        stdout(&morrow(&["run", "--json", &compute]))
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn resume_rejects_tampered_and_invalid_sealed_checkpoints() {
    let dir = scratch("resume_rejects_tampered_and_invalid_sealed_checkpoints");
    let script = dir.join("count.mr");
    fs::write(&script, CHECKPOINT_SCRIPT).unwrap();
    let script = script.display().to_string();

    let first = dir.join("first.mrse");
    let first_str = first.display().to_string();
    let hex_key = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    let paused = morrow(&[
        "run",
        "--pause-after",
        "1500",
        "--save-checkpoint",
        &first_str,
        "--seal-key",
        hex_key,
        "--seal-key-id",
        "k-2026-q4",
        "--seal-workflow",
        "wf-cli-1",
        &script,
    ]);
    assert_exit(&paused, 0);
    let mut tampered = fs::read(&first).unwrap();

    // Missing key, wrong key, wrong workflow, wrong key_id, tampered bytes, downgrade, unset env.
    let no_key = morrow(&["resume", &first_str, &script]);
    assert_exit(&no_key, 1);
    assert!(stderr(&no_key).contains("checkpoint is sealed"));
    assert!(stderr(&no_key).contains("k-2026-q4"));

    let wrong_key = morrow(&["resume", "--seal-key", "wrong", &first_str, &script]);
    assert_exit(&wrong_key, 1);
    assert!(stderr(&wrong_key).contains("authentication failed"));

    let wrong_wf = morrow(&[
        "resume",
        "--seal-key",
        hex_key,
        "--seal-workflow",
        "wf-other",
        &first_str,
        &script,
    ]);
    assert_exit(&wrong_wf, 1);
    assert!(stderr(&wrong_wf).contains("workflow mismatch"));

    let wrong_kid = morrow(&[
        "resume",
        "--seal-key",
        hex_key,
        "--seal-key-id",
        "k-wrong",
        &first_str,
        &script,
    ]);
    assert_exit(&wrong_kid, 1);
    assert!(stderr(&wrong_kid).contains("key_id mismatch"));

    let tampered_path = dir.join("tampered.mrse");
    let idx = tampered.len() - 40;
    tampered[idx] ^= 1;
    fs::write(&tampered_path, &tampered).unwrap();
    let tampered_out = morrow(&[
        "resume",
        "--seal-key",
        hex_key,
        &tampered_path.display().to_string(),
        &script,
    ]);
    assert_exit(&tampered_out, 1);
    assert!(stderr(&tampered_out).contains("authentication failed"));

    // Unsealed MRCK rejected when --seal-key is supplied (no silent downgrade).
    let plain_ck = dir.join("plain.mrck").display().to_string();
    assert_exit(
        &morrow(&[
            "run",
            "--pause-after",
            "1500",
            "--save-checkpoint",
            &plain_ck,
            &script,
        ]),
        0,
    );
    let downgrade = morrow(&["resume", "--seal-key", hex_key, &plain_ck, &script]);
    assert_exit(&downgrade, 1);
    assert!(stderr(&downgrade).contains("MRSE"));

    let missing_env = Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args([
            "resume",
            "--seal-key-env",
            "MORROW_DEFINITELY_UNSET_KEY_VAR",
            &first_str,
            &script,
        ])
        .env_remove("MORROW_DEFINITELY_UNSET_KEY_VAR")
        .output()
        .unwrap();
    assert_exit(&missing_env, 1);
    assert!(stderr(&missing_env).contains("not set"));

    // Usage errors.
    assert_exit(&morrow(&["run", "--seal-key", "abc", &script]), 2);
    assert_exit(
        &morrow(&[
            "run",
            "--pause-after",
            "10",
            "--save-checkpoint",
            &first_str,
            "--seal-key",
            "a",
            "--seal-key-env",
            "B",
            &script,
        ]),
        2,
    );
    assert_exit(
        &morrow(&["resume", "--seal-workflow", "wf", &first_str, &script]),
        2,
    );
}
