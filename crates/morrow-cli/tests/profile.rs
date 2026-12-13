//! End-to-end tests of `morrow profile` and `morrow profile --diff` on the real binary.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FIB: &str = "\
fn fib(n: Int) -> Int {
    if n < 2 {
        return n
    }
    fib(n - 1) + fib(n - 2)
}

pub fn main(n: Int) -> Int {
    fib(n)
}

pub fn greet(name: String, times: Int) -> String {
    let mut out = \"\"
    for _ in 0..times {
        out = out + name
    }
    out
}
";

/// Sums the byte lengths of the files named on the command line, read through `sys`.
const READER: &str = "\
import sys

fn size(path: String) -> Result<Int, String> {
    let text = sys.read_text(path)?
    Ok(text.byte_len())
}

pub fn main(args: List<String>) -> Result<Int, String> {
    let mut total = 0
    for path in args {
        total += size(path)?
    }
    Ok(total)
}
";

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-cli-profile")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn morrow(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args(args)
        .env("NO_COLOR", "1")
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

fn write(dir: &Path, name: &str, text: &str) -> String {
    let path = dir.join(name);
    fs::write(&path, text).unwrap();
    path.display().to_string()
}

#[test]
fn prints_a_function_table_with_hot_lines() {
    let dir = scratch("table");
    let script = write(&dir, "fib.mr", FIB);
    let out = morrow(&["profile", &script, "--arg", "10", "--lines", "--top", "3"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.starts_with("profile of `main(10)` (direct run)\n"),
        "{text}"
    );
    assert!(text.contains("outcome 55 · fuel "), "{text}");
    assert!(
        text.contains("function  calls  self fuel  self %  incl fuel   incl %"),
        "{text}"
    );
    let fib_row = text.lines().find(|l| l.starts_with("fib ")).unwrap();
    assert!(fib_row.contains(" 177 "), "{fib_row}");
    assert!(text.contains("hot lines\n"), "{text}");
    assert!(text.contains("fib:5 "), "{text}");
    assert!(text.contains("fib(n - 1) + fib(n - 2)"), "{text}");
    // Deterministic: a second run prints exactly the same.
    assert_eq!(
        stdout(&morrow(&[
            "profile", &script, "--arg", "10", "--lines", "--top", "3"
        ])),
        text
    );
}

#[test]
fn typed_and_string_args_select_another_export() {
    let dir = scratch("args");
    let script = write(&dir, "fib.mr", FIB);
    let out = morrow(&[
        "profile", &script, "--export", "greet", "--arg", "ab", "--arg", "3",
    ]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).contains("outcome \"ababab\""),
        "{}",
        stdout(&out)
    );

    let out = morrow(&["profile", &script, "--fn", "greet", "--arg", "ab"]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("takes 2 parameter(s) (String, Int)"),
        "{}",
        stderr(&out)
    );
    let out = morrow(&[
        "profile", &script, "--fn", "greet", "--arg", "ab", "--arg", "x",
    ]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("`--arg` #2"), "{}", stderr(&out));
    let out = morrow(&["profile", &script, "--fn", "nope"]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("available exports"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn json_and_html_outputs_are_canonical() {
    let dir = scratch("json-html");
    let script = write(&dir, "fib.mr", FIB);
    let html = dir.join("flame.html").display().to_string();
    let out = morrow(&["profile", &script, "--arg", "9", "--json", "--html", &html]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(json.starts_with("{\"format\":\"morrow-profile\",\"version\":1,\"mode\":\"run\","));
    assert!(
        json.contains("\"export\":\"main\",\"args\":[\"9\"]"),
        "{json}"
    );
    assert!(json.contains("\"outcome\":{\"value\":\"34\"}"), "{json}");
    assert!(
        json.contains("\"path\":[\"main\",\"fib\",\"fib\"]"),
        "{json}"
    );
    assert!(stderr(&out).contains("wrote flame graph to"));
    let page = fs::read_to_string(&html).unwrap();
    assert!(page.starts_with("<!doctype html>"));
    assert!(page.contains("<title>Morrow profile: main</title>"));
    assert!(page.contains("\"n\":\"fib\""));
    assert!(!page.contains("src=\"http"));

    let again = morrow(&["profile", &script, "--arg", "9", "--json"]);
    assert_eq!(stdout(&again), json, "profiles are byte-identical");
}

#[test]
fn replayed_transcripts_profile_production_runs_offline() {
    let dir = scratch("replay");
    let script = write(&dir, "reader.mr", READER);
    let a = write(&dir, "a.txt", "apple\n");
    let b = write(&dir, "b.txt", "kiwi\n");
    let trace = dir.join("trace.json").display().to_string();
    let out = morrow(&["run", "--allow-read", "--record", &trace, &script, &a, &b]);
    assert_exit(&out, 0);
    // Deleting the inputs proves the profile never touches the host.
    fs::remove_file(&a).unwrap();
    fs::remove_file(&b).unwrap();

    let out = morrow(&["profile", "--replay", &trace, &script]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("(replayed transcript)"), "{text}");
    assert!(text.contains("outcome Ok(11)"), "{text}");
    assert!(text.contains("2 host call(s)"), "{text}");
    let size_row = text.lines().find(|l| l.starts_with("size ")).unwrap();
    assert!(size_row.contains(" 2 "), "{size_row}");

    let out = morrow(&["profile", "--replay", &trace, &script, "--json"]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("\"mode\":\"replay\""));
    assert!(stdout(&out).contains("\"host_calls\":2"));

    // A direct run of an export that reaches host functions is refused.
    let out = morrow(&["profile", &script]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("--replay"), "{}", stderr(&out));

    // A transcript of a different program build is refused.
    let changed = write(
        &dir,
        "changed.mr",
        &READER.replace("Ok(total)", "Ok(total + 1)"),
    );
    let out = morrow(&["profile", "--replay", &trace, &changed]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("digest"), "{}", stderr(&out));
}

#[test]
fn diff_passes_within_budget_and_fails_on_regression() {
    let dir = scratch("diff");
    let script = write(&dir, "fib.mr", FIB);
    let base = dir.join("base.json").display().to_string();
    let head = dir.join("head.json").display().to_string();
    fs::write(
        &base,
        stdout(&morrow(&["profile", &script, "--arg", "10", "--json"])),
    )
    .unwrap();
    fs::write(
        &head,
        stdout(&morrow(&["profile", &script, "--arg", "11", "--json"])),
    )
    .unwrap();

    let out = morrow(&[
        "profile",
        "--diff",
        &base,
        &base,
        "--max-fuel-regression-pct",
        "0",
    ]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("verdict: ok"), "{}", stdout(&out));
    assert!(stdout(&out).contains("2 function(s) unchanged"));

    let out = morrow(&[
        "profile",
        "--diff",
        &base,
        &head,
        "--max-fuel-regression-pct",
        "100",
        "--max-memory-regression-pct",
        "100",
    ]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("regressions (2)"), "{text}");
    assert!(text.contains("verdict: ok"), "{text}");

    let out = morrow(&[
        "profile",
        "--diff",
        &base,
        &head,
        "--max-fuel-regression-pct",
        "5",
    ]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("over budget"), "{text}");
    assert!(text.contains("verdict: REGRESSED"), "{text}");
    let fib_row = text.lines().find(|l| l.starts_with("fib ")).unwrap();
    assert!(fib_row.contains("regressed"), "{fib_row}");
    assert!(fib_row.contains("+110"), "{fib_row}"); // 287 - 177 calls

    let out = morrow(&[
        "profile",
        "--diff",
        "--json",
        &base,
        &head,
        "--max-fuel-regression-pct",
        "5",
    ]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(json.starts_with("{\"ok\":false,"), "{json}");
    assert!(json.contains("\"fuel_regressed\":true"), "{json}");

    // Improvements pass.
    let out = morrow(&[
        "profile",
        "--diff",
        &head,
        &base,
        "--max-fuel-regression-pct",
        "0",
    ]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("improvements (2)"));
}

#[test]
fn usage_errors_exit_with_code_two() {
    let dir = scratch("usage");
    let script = write(&dir, "fib.mr", FIB);
    for args in [
        vec!["profile"],
        vec!["profile", "--diff", "a.json"],
        vec!["profile", "--diff", "--lines", "a.json", "b.json"],
        vec!["profile", &script, "--max-fuel-regression-pct", "5"],
        vec!["profile", "--replay", "t.json", "--arg", "1", &script],
        vec!["profile", &script, "--top", "0"],
        vec!["profile", &script, "extra"],
    ] {
        let out = morrow(&args);
        assert_exit(&out, 2);
        assert!(stderr(&out).contains("Usage: morrow profile"), "{args:?}");
    }
    let out = morrow(&["profile", "--help"]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("--max-fuel-regression-pct"));
    let out = morrow(&["profile", "--diff", "missing.json", "missing.json"]);
    assert_exit(&out, 1);
    let bogus = write(&dir, "bogus.json", "{\"format\":\"other\"}");
    let out = morrow(&["profile", "--diff", &bogus, &bogus]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("invalid profile"), "{}", stderr(&out));
}

#[test]
fn line_report_includes_bundled_sources_and_bounds_long_excerpts() {
    let dir = scratch("source-lines");
    let script = write(
        &dir,
        "short.mr",
        &format!(
            "import std.text\npub fn main() -> String {{\n    text.byte_prefix(\"é\", 1) // {}end_marker\n}}\n",
            "é".repeat(150)
        ),
    );
    let out = morrow(&["profile", "--lines", "--top", "100", &script]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("let mut end = max_bytes"), "{text}");
    assert!(text.contains("ééé…"), "{text}");
    assert!(!text.contains("end_marker"), "{text}");
}
