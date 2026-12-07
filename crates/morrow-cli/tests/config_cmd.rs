//! End-to-end tests for `morrow config eval|diff|schema` against the real binary.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const APP: &str = r#"pub enum Tier {
    Free,
    Paid(Int),
}

pub record Server {
    host: String,
    port: Int,
}

pub record Config {
    name: String,
    replicas: Int,
    tier: Tier,
    server: Server,
    tags: List<String>,
    note: Option<String>,
}

fn build(name: String, replicas: Int) -> Config {
    Config(
        name: name,
        replicas: replicas,
        tier: Tier::Paid(replicas),
        server: Server(host: "localhost", port: 8080),
        tags: ["a", "yes"],
        note: None,
    )
}

pub fn main() -> Config { build("svc", 2) }

pub fn scaled(replicas: Int, name: Option<String>) -> Result<Config, String> {
    if replicas < 1 {
        return Err("replicas must be positive")
    }
    Ok(build(name.unwrap_or("svc"), replicas))
}

pub fn count() -> Int { 3 }

pub fn spin() -> Int {
    let mut i = 0
    while true {
        i = i + 1
    }
    i
}
"#;

const ZDECK: &str = include_str!("../../../examples/zdeck.mr");

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-config")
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
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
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

fn path(p: &Path) -> &str {
    p.to_str().expect("UTF-8 path")
}

/// Write `app.mr` (and any `extra` files) into a fresh directory.
fn project(test: &str, extra: &[(&str, &str)]) -> (PathBuf, PathBuf) {
    let dir = scratch(test);
    let app = dir.join("app.mr");
    fs::write(&app, APP).unwrap();
    for (name, text) in extra {
        fs::write(dir.join(name), text).unwrap();
    }
    (dir, app)
}

const MAIN_JSON: &str = r#"{"name":"svc","replicas":2,"tier":{"Paid":2},"server":{"host":"localhost","port":8080},"tags":["a","yes"],"note":null}"#;

#[test]
fn eval_renders_every_format() {
    let (_, app) = project("formats", &[]);
    let app = path(&app);

    let out = morrow(&["config", "eval", app]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), format!("{MAIN_JSON}\n"));

    let out = morrow(&["config", "eval", "--pretty", app]);
    assert_exit(&out, 0);
    assert!(stdout(&out).starts_with("{\n  \"name\": \"svc\",\n  \"replicas\": 2,\n"));

    let out = morrow(&["config", "eval", "--format", "yaml", app]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "name: svc\nreplicas: 2\ntier:\n  Paid: 2\nserver:\n  host: localhost\n  port: 8080\n\
         tags:\n  - a\n  - \"yes\"\nnote: null\n"
    );

    let out = morrow(&["config", "eval", "--format", "toml", app]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "name = \"svc\"\nreplicas = 2\ntags = [\"a\", \"yes\"]\n\n[tier]\nPaid = 2\n\n\
         [server]\nhost = \"localhost\"\nport = 8080\n"
    );

    let out = morrow(&["config", "eval", "--format", "kdl", app]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "name \"svc\"\nreplicas 2\ntier {\n    Paid 2\n}\nserver {\n    host \"localhost\"\n    \
         port 8080\n}\ntags \"a\" \"yes\"\nnote #null\n"
    );

    // A scalar has no TOML or KDL document form.
    let out = morrow(&["config", "eval", "--fn", "count", "--format", "toml", app]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("TOML needs a record or map at the top level"));
    let out = morrow(&["config", "eval", "--fn", "count", "--format", "yaml", app]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "3\n");
}

#[test]
fn eval_stamps_provenance() {
    let (_, app) = project("stamp", &[]);
    let app = path(&app);
    let digest = {
        let out = morrow(&["config", "eval", "--format", "yaml", "--stamp", app]);
        assert_exit(&out, 0);
        let text = stdout(&out);
        let first = text.lines().next().unwrap().to_owned();
        assert!(first.starts_with("# morrow: sha256="), "{first}");
        assert!(first.ends_with(" source=app.mr"), "{first}");
        assert!(text.ends_with("note: null\n"));
        first
            .trim_start_matches("# morrow: sha256=")
            .split(' ')
            .next()
            .unwrap()
            .to_owned()
    };
    assert_eq!(digest.len(), 64);

    // The digest names the value, not the format.
    let out = morrow(&["config", "eval", "--format", "toml", "--stamp", app]);
    assert!(stdout(&out).starts_with(&format!("# morrow: sha256={digest} source=app.mr\n")));
    let out = morrow(&["config", "eval", "--format", "kdl", "--stamp", app]);
    assert!(stdout(&out).starts_with(&format!("// morrow: sha256={digest} source=app.mr\n")));

    let out = morrow(&["config", "eval", "--stamp", app]);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("JSON has none"));
}

#[test]
fn eval_passes_typed_args_and_reports_domain_errors() {
    let (_, app) = project("args", &[]);
    let app = path(&app);

    let out = morrow(&[
        "config",
        "eval",
        "--fn",
        "scaled",
        "--arg",
        "replicas=3",
        "--arg",
        "name=\"api\"",
        app,
    ]);
    assert_exit(&out, 0);
    assert!(stdout(&out).starts_with(r#"{"name":"api","replicas":3,"tier":{"Paid":3}"#));

    // `Option` parameters default to `None`.
    let out = morrow(&["config", "eval", "--fn", "scaled", "--arg=replicas=4", app]);
    assert_exit(&out, 0);
    assert!(stdout(&out).starts_with(r#"{"name":"svc","replicas":4,"#));

    let out = morrow(&[
        "config",
        "eval",
        "--fn",
        "scaled",
        "--arg",
        "replicas=0",
        app,
    ]);
    assert_exit(&out, 1);
    assert_eq!(
        stderr(&out),
        "error: config returned an error: replicas must be positive\n"
    );

    for (args, needle) in [
        (&["--arg", "replicas=1.5"][..], "is not a valid `Int`"),
        (
            &["--arg", "nope=1"],
            "has no parameter `nope`; its parameters are replicas, name",
        ),
        (&[], "missing `--arg replicas=<json>`"),
        (
            &["--arg", "replicas=1", "--arg", "replicas=2"],
            "given more than once",
        ),
    ] {
        let mut full = vec!["config", "eval", "--fn", "scaled"];
        full.extend_from_slice(args);
        full.push(app);
        let out = morrow(&full);
        assert_exit(&out, 1);
        assert!(stderr(&out).contains(needle), "{args:?}: {}", stderr(&out));
    }

    let out = morrow(&["config", "eval", "--fn", "nope", app]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("export `nope` not found; available exports:"));
}

#[test]
fn eval_refuses_impure_exports_and_reports_traps() {
    let (dir, _) = project("impure", &[("zdeck.mr", ZDECK)]);
    let script = dir.join("impure.mr");
    fs::write(
        &script,
        "import zdeck\npub fn main() -> Option<String> { zdeck.env(\"HOME\") }\n",
    )
    .unwrap();
    let lib = format!("zdeck={}", path(&dir.join("zdeck.mr")));
    let out = morrow(&["config", "eval", "--lib", &lib, path(&script)]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("is not a pure config: it may call host functions `zdeck.env`"),
        "{}",
        stderr(&out)
    );

    let app = dir.join("app.mr");
    let out = morrow(&[
        "config",
        "eval",
        "--fn",
        "spin",
        "--fuel",
        "1000",
        path(&app),
    ]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("OutOfFuel"), "{}", stderr(&out));
}

#[test]
fn eval_writes_atomically_and_checks_freshness() {
    let (dir, app) = project("check", &[]);
    let app = path(&app);
    let target = dir.join("gen/app.yaml");
    let target_s = path(&target);

    let out = morrow(&[
        "config", "eval", "--format", "yaml", "--stamp", "-o", target_s, app,
    ]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "");
    let written = fs::read_to_string(&target).unwrap();
    assert!(written.starts_with("# morrow: sha256="));
    // No temporary file is left behind.
    let names: Vec<String> = fs::read_dir(dir.join("gen"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["app.yaml"]);

    let out = morrow(&[
        "config", "eval", "--format", "yaml", "--stamp", "--check", target_s, app,
    ]);
    assert_exit(&out, 0);

    // A changed value is stale, and the stamp shows the digest moved.
    let out = morrow(&[
        "config",
        "eval",
        "--fn",
        "scaled",
        "--arg",
        "replicas=9",
        "--format",
        "yaml",
        "--stamp",
        "--check",
        target_s,
        app,
    ]);
    assert_exit(&out, 1);
    let err = stderr(&out);
    assert!(err.contains("is stale"), "{err}");
    assert!(err.contains("note: the value changed: sha256 "), "{err}");
    assert!(err.contains(&format!("with `-o {target_s}`")), "{err}");

    // JSON targets get a semantic diff.
    let json = dir.join("app.json");
    fs::write(&json, MAIN_JSON.replace("8080", "9090")).unwrap();
    let out = morrow(&["config", "eval", "--check", path(&json), app]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("~ /server/port: 9090 -> 8080\n1 change\n"),
        "{}",
        stderr(&out)
    );

    // Same value, different formatting.
    fs::write(&json, format!("{MAIN_JSON}\n").replace(',', ", ")).unwrap();
    let out = morrow(&["config", "eval", "--check", path(&json), app]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("only the formatting differs"),
        "{}",
        stderr(&out)
    );

    let missing = dir.join("missing.json");
    let out = morrow(&["config", "eval", "--check", path(&missing), app]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("does not exist"));

    let out = morrow(&["config", "eval", "--check", "a", "-o", "b", app]);
    assert_exit(&out, 2);
}

#[test]
fn diff_compares_two_configs() {
    let changed = APP
        .replace("port: 8080", "port: 9090")
        .replace("tags: [\"a\", \"yes\"]", "tags: [\"a\"]");
    let (dir, app) = project("diff", &[("next.mr", &changed)]);
    let next = dir.join("next.mr");

    let out = morrow(&["config", "diff", path(&app), path(&next)]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.starts_with("--- old sha256:"), "{text}");
    assert!(
        text.contains("\n~ /server/port: 8080 -> 9090\n- /tags/1: \"yes\"\n2 changes\n"),
        "{text}"
    );

    let out = morrow(&["config", "diff", "--json", path(&app), path(&next)]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"identical\":false,\"old_sha256\":"),
        "{json}"
    );
    assert!(
        json.contains(r#"{"op":"replace","path":"/server/port","old_value":8080,"value":9090}"#)
    );
    assert!(json.contains(r#"{"op":"remove","path":"/tags/1","old_value":"yes"}"#));

    let out = morrow(&["config", "diff", "--exit-code", path(&app), path(&next)]);
    assert_exit(&out, 1);
    let out = morrow(&["config", "diff", "--exit-code", path(&app), path(&app)]);
    assert_exit(&out, 0);
    assert!(stdout(&out).ends_with("no differences\n"));

    // Both sides receive the same arguments.
    let out = morrow(&[
        "config",
        "diff",
        "--fn",
        "scaled",
        "--arg",
        "replicas=2",
        "--arg",
        "name=\"svc\"",
        path(&app),
        path(&next),
    ]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("2 changes"));

    let out = morrow(&[
        "config",
        "diff",
        "--json",
        path(&app),
        path(&dir.join("nope.mr")),
    ]);
    assert_exit(&out, 1);
    assert!(stdout(&out).starts_with("{\"ok\":false,\"error\":"));
}

#[test]
fn schema_describes_output_and_input() {
    let (_, app) = project("schema", &[]);
    let app = path(&app);

    let out = morrow(&["config", "schema", "--fn", "scaled", app]);
    assert_exit(&out, 0);
    let schema = stdout(&out);
    assert!(
        schema.starts_with(
            "{\n  \"$schema\": \"https://json-schema.org/draft/2020-12/schema\",\n  \
         \"title\": \"app.scaled\",\n  \"$ref\": \"#/$defs/Config\",\n"
        ),
        "{schema}"
    );
    assert!(
        schema.contains("\"Tier\": {\n      \"oneOf\": ["),
        "{schema}"
    );

    let out = morrow(&["config", "schema", "--of", "input", "--fn", "scaled", app]);
    assert_exit(&out, 0);
    let input = stdout(&out);
    assert!(
        input.contains("\"title\": \"app.scaled arguments\""),
        "{input}"
    );
    assert!(
        input.contains("\"required\": [\n    \"replicas\"\n  ]"),
        "{input}"
    );

    let out = morrow(&["config", "--help"]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("morrow config diff [options] <old.mr> <new.mr>"));
    let out = morrow(&["--help"]);
    assert!(stdout(&out).contains("  config    "));
    let out = morrow(&["config", "frobnicate", app]);
    assert_exit(&out, 2);
}
