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
    for sub in ["check", "fmt", "compile", "run", "disasm"] {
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
    assert_eq!(stdout(&out), "{\"ok\":true,\"diagnostics\":[]}\n");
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
    assert_eq!(stdout(&out), "{\"ok\":true,\"diagnostics\":[]}\n");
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
    assert!(text.starts_with("; MRBC v1"), "{text}");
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
