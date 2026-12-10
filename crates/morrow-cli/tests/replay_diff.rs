//! End-to-end tests of `morrow test --replay` and `morrow replay --diff` on the real binary.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Sums the byte lengths of the files named on the command line, read through `sys`.
const SHOP: &str = "\
import sys

pub fn main(args: List<String>) -> Result<Int, String> {
    let mut total = 0
    for path in args {
        let text = sys.read_text(path)?
        total += text.byte_len()
    }
    Ok(total * 2)
}
";

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-cli-replay-diff")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn morrow_in(dir: Option<&Path>, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_morrow"));
    cmd.args(args).env("NO_COLOR", "1");
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    cmd.output().expect("spawn morrow binary")
}

fn morrow(args: &[&str]) -> Output {
    morrow_in(None, args)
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

/// A project with `shop.mr`, two input files, and two recorded production traces in
/// `traces/`: `one.json` reads both files, `two.json` reads only the first.
struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(test: &str) -> Self {
        let dir = scratch(test);
        fs::create_dir_all(dir.join("traces")).unwrap();
        fs::write(dir.join("a.txt"), "apple\n").unwrap();
        fs::write(dir.join("b.txt"), "pear!\n").unwrap();
        fs::write(dir.join("shop.mr"), SHOP).unwrap();
        let fixture = Self { dir };
        for (trace, files) in [
            ("one.json", &["a.txt", "b.txt"][..]),
            ("two.json", &["a.txt"]),
        ] {
            let mut args = vec![
                String::from("run"),
                String::from("--allow-read"),
                String::from("--record"),
                fixture.path(&format!("traces/{trace}")),
                fixture.path("shop.mr"),
            ];
            args.extend(files.iter().map(|f| fixture.path(f)));
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            assert_exit(&morrow(&refs), 0);
        }
        fixture
    }

    fn path(&self, name: &str) -> String {
        self.dir.join(name).display().to_string()
    }

    /// Write a variant of the script with `from` replaced by `to`.
    fn variant(&self, name: &str, from: &str, to: &str) -> String {
        assert!(SHOP.contains(from), "{from}");
        fs::write(self.dir.join(name), SHOP.replace(from, to)).unwrap();
        self.path(name)
    }
}

#[test]
fn unchanged_script_passes_one_trace_and_a_directory() {
    let fx = Fixture::new("passes");
    let out = morrow(&[
        "test",
        "--replay",
        &fx.path("traces/one.json"),
        &fx.path("shop.mr"),
    ]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.starts_with("replaying 1 trace against "), "{text}");
    assert!(text.contains("one.json ... ok\n"), "{text}");
    assert!(text.contains("    output   unchanged: Ok(24)\n"), "{text}");
    assert!(text.contains("    calls    2/2 matched\n"), "{text}");
    assert!(text.contains(" (+0, +0.00%)\n    memory   "), "{text}");
    assert!(
        text.ends_with("\nreplay result: ok. 1 passed; 0 failed\n"),
        "{text}"
    );

    // A directory replays every *.json transcript in name order and ignores other files.
    fs::write(fx.dir.join("traces/notes.txt"), "not a trace").unwrap();
    let out = morrow(&["test", "--replay", &fx.path("traces"), &fx.path("shop.mr")]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.starts_with("replaying 2 traces against "), "{text}");
    let one = text.find("one.json ... ok").unwrap();
    let two = text.find("two.json ... ok").unwrap();
    assert!(one < two, "{text}");
    assert!(text.contains("    output   unchanged: Ok(12)\n"), "{text}");
    assert!(!text.contains("notes.txt"), "{text}");
    assert!(
        text.ends_with("\nreplay result: ok. 2 passed; 0 failed\n"),
        "{text}"
    );
}

#[test]
fn changed_output_fails_unless_allowed() {
    let fx = Fixture::new("changed_output");
    let changed = fx.variant("changed.mr", "total * 2", "total * 3");
    let out = morrow(&["test", "--replay", &fx.path("traces"), &changed]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("one.json ... CHANGED\n"), "{text}");
    assert!(
        text.contains("    output   changed: Ok(24) -> Ok(36)\n"),
        "{text}"
    );
    assert!(
        text.contains("    output   changed: Ok(12) -> Ok(18)\n"),
        "{text}"
    );
    assert!(
        text.ends_with("\nreplay result: FAILED. 0 passed; 2 failed\n"),
        "{text}"
    );

    let out = morrow(&[
        "test",
        "--replay",
        &fx.path("traces"),
        "--allow-output-change",
        &changed,
    ]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.contains("one.json ... ok (output change allowed)\n"),
        "{text}"
    );
    assert!(
        text.ends_with("\nreplay result: ok. 2 passed; 0 failed\n"),
        "{text}"
    );
}

#[test]
fn host_call_divergences_are_mismatches() {
    let fx = Fixture::new("divergence");
    let trace = fx.path("traces/one.json");

    let renamed = fx.variant(
        "renamed.mr",
        "sys.read_text(path)",
        "sys.read_text(path + \".bak\")",
    );
    let out = morrow(&["test", "--replay", &trace, &renamed]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("one.json ... MISMATCH\n"), "{text}");
    assert!(
        text.contains("    calls    0/2 matched; host call #0 to `sys.read_text` changed arguments: recorded (\""),
        "{text}"
    );
    assert!(
        text.contains("trap HostError: regression replay diverged at host call #0 (args_changed)"),
        "{text}"
    );
    assert!(
        text.contains("    trap at  not recorded -> main (renamed:6:20)\n"),
        "{text}"
    );

    // An extra host call beyond the recording.
    let extra = fx.variant(
        "extra.mr",
        "    Ok(total * 2)\n",
        "    let _ = sys.read_text(\"extra.txt\")?\n    Ok(total * 2)\n",
    );
    let out = morrow(&["test", "--replay", &trace, &extra]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(
        text.contains("host call #2 sys.read_text(\"extra.txt\") was not recorded (extra call)"),
        "{text}"
    );

    // A call the new program no longer makes.
    let fewer = fx.variant(
        "fewer.mr",
        "    for path in args {",
        "    for path in [args[0]] {",
    );
    let out = morrow(&["test", "--replay", &trace, &fewer]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(
        text.contains("    calls    1/2 matched; recorded host call #1 sys.read_text("),
        "{text}"
    );
    assert!(
        text.contains("was never made (1 missing call(s))"),
        "{text}"
    );
}

#[test]
fn trap_changes_report_location_and_cost_budgets_gate() {
    let fx = Fixture::new("trap_and_budget");
    let trace = fx.path("traces/one.json");
    let trapping = fx.variant(
        "trapping.mr",
        "Ok(total * 2)",
        "Ok(total / (total - total))",
    );
    let out = morrow(&["test", "--replay", &trace, &trapping]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("one.json ... CHANGED\n"), "{text}");
    assert!(
        text.contains("    output   changed: Ok(24) -> trap DivisionByZero: division by zero\n"),
        "{text}"
    );
    assert!(
        text.contains("    trap at  not recorded -> main (trapping:9:8)\n"),
        "{text}"
    );
    assert!(text.contains("    calls    2/2 matched\n"), "{text}");

    // Same output, more fuel: a budget of 5% fails, a generous one passes.
    let slower = fx.variant(
        "slower.mr",
        "    Ok(total * 2)\n",
        "    let mut i = 0\n    while i < 20 {\n        i += 1\n    }\n    Ok(total * 2)\n",
    );
    let out = morrow(&[
        "test",
        "--replay",
        &trace,
        "--max-fuel-regression-pct",
        "5",
        &slower,
    ]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("one.json ... REGRESSED\n"), "{text}");
    assert!(text.contains("    output   unchanged: Ok(24)\n"), "{text}");
    assert!(text.contains("  over budget\n"), "{text}");
    let out = morrow(&[
        "test",
        "--replay",
        &trace,
        "--max-fuel-regression-pct=1000.5",
        "--max-memory-regression-pct",
        "50",
        &slower,
    ]);
    assert_exit(&out, 0);

    // Overriding the recorded limits applies to the replayed run.
    let out = morrow(&[
        "test",
        "--replay",
        &trace,
        "--fuel",
        "10",
        &fx.path("shop.mr"),
    ]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("trap OutOfFuel"), "{text}");
    assert!(text.contains("    limits   overridden\n"), "{text}");
}

#[test]
fn json_reports_for_test_replay() {
    let fx = Fixture::new("json");
    let out = morrow(&[
        "test",
        "--replay",
        &fx.path("traces/two.json"),
        "--json",
        &fx.path("shop.mr"),
    ]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(json.starts_with("{\"ok\":true,\"script\":"), "{json}");
    assert!(
        json.contains("\"passed\":1,\"failed\":0,\"traces\":[{\"trace\":"),
        "{json}"
    );
    assert!(
        json.contains("\"ok\":true,\"report\":{\"ok\":true,\"status\":\"pass\",\"export\":\"main\",\"program_changed\":false"),
        "{json}"
    );
    assert!(
        json.contains(",\"delta\":0,\"pct\":0.00},\"memory\":{"),
        "{json}"
    );
    assert!(json.ends_with("}]}\n"), "{json}");

    let renamed = fx.variant(
        "renamed.mr",
        "sys.read_text(path)",
        "sys.read_text(path + \"~\")",
    );
    fs::write(fx.dir.join("traces/broken.json"), "{\"version\":1}").unwrap();
    let out = morrow(&["test", "--json", "--replay", &fx.path("traces"), &renamed]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(json.starts_with("{\"ok\":false,"), "{json}");
    assert!(json.contains("\"passed\":0,\"failed\":3"), "{json}");
    assert!(
        json.contains("\"ok\":false,\"error\":\"invalid transcript"),
        "{json}"
    );
    assert!(json.contains("\"status\":\"mismatch\""), "{json}");
    assert!(
        json.contains(
            "\"divergence\":{\"kind\":\"args_changed\",\"index\":0,\"extern\":\"sys.read_text\""
        ),
        "{json}"
    );
    assert!(
        json.contains(
            "\"location\":{\"func\":\"main\",\"module\":\"renamed\",\"line\":6,\"col\":20}"
        ),
        "{json}"
    );
}

#[test]
fn script_defaults_to_the_manifest_entry() {
    let fx = Fixture::new("manifest_entry");
    fs::write(
        fx.dir.join("morrow.toml"),
        "[package]\nname = \"shop\"\n\n[modules]\nentries = [\"shop.mr\"]\n",
    )
    .unwrap();
    let out = morrow_in(Some(&fx.dir), &["test", "--replay", "traces"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("shop.mr\n"), "{text}");
    assert!(
        text.ends_with("\nreplay result: ok. 2 passed; 0 failed\n"),
        "{text}"
    );

    fs::write(
        fx.dir.join("morrow.toml"),
        "[modules]\nentries = [\"shop.mr\", \"other.mr\"]\n",
    )
    .unwrap();
    let out = morrow_in(Some(&fx.dir), &["test", "--replay", "traces"]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("declares 2 entries"),
        "{}",
        stderr(&out)
    );

    let empty = fx.dir.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let out = morrow(&[
        "test",
        "--replay",
        &empty.display().to_string(),
        &fx.path("shop.mr"),
    ]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("no *.json transcripts"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn replay_diff_compares_transcripts() {
    let fx = Fixture::new("diff_transcripts");
    let one = fx.path("traces/one.json");
    let two = fx.path("traces/two.json");
    let load = |path: &str| morrow::Transcript::from_json(&fs::read_to_string(path).unwrap());
    let (old, new) = (load(&one).unwrap().stats, load(&two).unwrap().stats);
    let saved = old.fuel_used - new.fuel_used;
    let fuel_text = format!(
        "    fuel     {} -> {} (-{saved}, -",
        old.fuel_used, new.fuel_used
    );
    let fuel_json = format!(
        "\"fuel\":{{\"old\":{},\"new\":{},\"delta\":-{saved},\"pct\":-",
        old.fuel_used, new.fuel_used
    );

    let out = morrow(&["replay", "--diff", &one, &one]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.starts_with(&format!("--- {one}\n+++ {one}\n")),
        "{text}"
    );
    assert!(
        text.contains("    calls    2 -> 2, identical sequence\n"),
        "{text}"
    );
    assert!(text.ends_with("\ndiff result: identical\n"), "{text}");

    let out = morrow(&["replay", "--diff", &one, &two]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("    args     changed\n"), "{text}");
    assert!(
        text.contains("    outcome  changed\n             - Ok(24)\n             + Ok(12)\n"),
        "{text}"
    );
    assert!(
        text.contains("    calls    2 -> 1, first divergence at #1 (missing_call)\n"),
        "{text}"
    );
    assert!(text.contains("             + (no call)\n"), "{text}");
    assert!(text.contains(&fuel_text), "{text}");
    assert!(text.ends_with("\ndiff result: FAILED\n"), "{text}");

    let out = morrow(&["replay", "--diff", "--json", &one, &two]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"ok\":false,\"mode\":\"transcripts\",\"old\":"),
        "{json}"
    );
    assert!(
        json.contains("\"diff\":{\"identical\":false,\"program_changed\":false,"),
        "{json}"
    );
    assert!(
        json.contains("\"first_divergence\":{\"index\":1,\"kind\":\"missing_call\",\"old\":{\"extern\":\"sys.read_text\""),
        "{json}"
    );
    assert!(json.contains(&fuel_json), "{json}");
    assert!(!json.contains("\"regression\""), "{json}");
}

#[test]
fn replay_diff_runs_the_current_program_against_a_trace() {
    let fx = Fixture::new("diff_program");
    let trace = fx.path("traces/one.json");
    let shop = fx.path("shop.mr");

    let out = morrow(&["replay", "--diff", &shop, &trace]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.starts_with(&format!("--- {trace}\n+++ {shop} (current run)\n")),
        "{text}"
    );
    assert!(text.contains("    status   pass\n"), "{text}");
    assert!(text.ends_with("\ndiff result: identical\n"), "{text}");

    // Either order works; the transcript is always the old side.
    let trapping = fx.variant(
        "trapping.mr",
        "Ok(total * 2)",
        "Ok(total / (total - total))",
    );
    let out = morrow(&["replay", "--diff", &trace, &trapping]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(
        text.contains("             + trap DivisionByZero: division by zero\n"),
        "{text}"
    );
    assert!(
        text.contains("    trap at  not recorded -> main (trapping:9:8)\n"),
        "{text}"
    );
    assert!(text.contains("    status   changed\n"), "{text}");
    let out = morrow(&[
        "replay",
        "--diff",
        "--allow-output-change",
        &trapping,
        &trace,
    ]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).ends_with("\ndiff result: ok\n"),
        "{}",
        stdout(&out)
    );

    let renamed = fx.variant(
        "renamed.mr",
        "sys.read_text(path)",
        "sys.read_text(path + \"~\")",
    );
    let out = morrow(&["replay", "--diff", "--json", &renamed, &trace]);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"ok\":false,\"mode\":\"program\","),
        "{json}"
    );
    assert!(
        json.contains("\"first_divergence\":{\"index\":0,\"kind\":\"args_changed\""),
        "{json}"
    );
    assert!(
        json.contains("\"trap_location\":{\"old\":null,\"new\":{\"func\":\"main\""),
        "{json}"
    );
    assert!(
        json.contains("\"regression\":{\"ok\":false,\"status\":\"mismatch\""),
        "{json}"
    );
}

#[test]
fn usage_errors() {
    let fx = Fixture::new("usage");
    let trace = fx.path("traces/one.json");
    let shop = fx.path("shop.mr");
    for args in [
        &["test", "--replay", &trace, "--fuzz", &shop][..],
        &["test", "--allow-output-change", &shop],
        &[
            "test",
            "--replay",
            &trace,
            "--max-fuel-regression-pct",
            "1.234",
            &shop,
        ],
        &[
            "test",
            "--replay",
            &trace,
            "--max-fuel-regression-pct",
            "-5",
            &shop,
        ],
        &["replay", "--diff", &trace],
        &["replay", "--diff", "--debug", &shop, &trace],
        &["replay", "--allow-output-change", &shop, &trace],
    ] {
        let out = morrow(args);
        assert_exit(&out, 2);
    }
    let out = morrow(&["replay", "--diff", &shop, &shop]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("`--diff` needs at least one transcript"),
        "{}",
        stderr(&out)
    );
    let out = morrow(&["test", "--help"]);
    assert!(stdout(&out).contains("morrow test --replay <trace.json|dir>"));
    let out = morrow(&["replay", "--help"]);
    assert!(stdout(&out).contains("morrow replay --diff [options] <old.json> <new.json>"));
}
