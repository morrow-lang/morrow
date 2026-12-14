//! End-to-end tests for strict input composition in `morrow config`: `--strict`, `--layer`,
//! `--deny-conflicts`, `schema --strict --of input`, and `config explain`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const APP: &str = r#"type Port = Int where self >= 1 && self <= 65535
type Name = String where !self.is_empty() else "name must not be empty"

pub record Web {
    host: String = "localhost",
    port: Port = 8080,
}

pub record Opts {
    name: Name,
    web: Web,
    replicas: Int = 1,
}

pub record Service {
    name: String,
    url: String,
    replicas: Int,
}

pub fn main(opts: Opts) -> Result<Service, String> {
    if opts.replicas > 10 {
        return Err("at most 10 replicas")
    }
    Ok(Service(
        name: opts.name,
        url: f"http://{opts.web.host}:{opts.web.port}",
        replicas: opts.replicas,
    ))
}

pub fn plain(replicas: Int) -> Int { replicas * 2 }
"#;

/// The same `main`, but with a different default port, for `diff`.
fn app_v2() -> String {
    APP.replace("port: Port = 8080", "port: Port = 8081")
}

const BASE: &str = r#"{"opts": {"name": "svc", "web": {}}}"#;
const PROD: &str = r#"{"opts": {"web": {"port": 9090}, "replicas": 3}}"#;
const PROD_TOML: &str = "[opts]\nreplicas = 3\n\n[opts.web]\nport = 9090\n";
const PROD_YAML: &str = "opts:\n  web:\n    port: 9090\n  replicas: 3\n";
const PROD_KDL: &str = "opts {\n    web {\n        port 9090\n    }\n    replicas 3\n}\n";

const BASE_OUT: &str = r#"{"name":"svc","url":"http://localhost:8080","replicas":1}"#;
const PROD_OUT: &str = r#"{"name":"svc","url":"http://localhost:9090","replicas":3}"#;

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-config-strict")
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

#[track_caller]
fn assert_error(out: &Output, needle: &str) {
    assert_exit(out, 1);
    assert!(
        stderr(out).contains(needle),
        "expected `{needle}` in stderr:\n{}",
        stderr(out)
    );
}

fn path(p: &Path) -> String {
    p.to_str().expect("UTF-8 path").to_owned()
}

/// Write `app.mr` and the layer files into a fresh directory and return it.
fn project(test: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = scratch(test);
    fs::write(dir.join("app.mr"), APP).unwrap();
    fs::write(dir.join("base.json"), BASE).unwrap();
    fs::write(dir.join("prod.json"), PROD).unwrap();
    for (name, text) in files {
        fs::write(dir.join(name), text).unwrap();
    }
    dir
}

/// Run `morrow config <args...>`, where a `@name` argument is the file `name` in `dir`.
fn config(dir: &Path, args: &[&str]) -> Output {
    let args: Vec<String> = std::iter::once(String::from("config"))
        .chain(args.iter().map(|arg| {
            arg.strip_prefix('@')
                .map_or_else(|| (*arg).to_owned(), |name| path(&dir.join(name)))
        }))
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    morrow(&args)
}

#[test]
fn layers_compose_in_order_with_args_last() {
    let dir = project("compose", &[]);

    let out = config(&dir, &["eval", "--layer", "@base.json", "@app.mr"]);
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), format!("{BASE_OUT}\n"));

    let out = config(
        &dir,
        &[
            "eval",
            "--layer",
            "@base.json",
            "--layer",
            "@prod.json",
            "@app.mr",
        ],
    );
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), format!("{PROD_OUT}\n"));

    // `--arg` is one final layer, so it overrides every file.
    let out = config(
        &dir,
        &[
            "eval",
            "--layer",
            "@base.json",
            "--layer",
            "@prod.json",
            "--arg",
            r#"opts={"replicas": 5}"#,
            "@app.mr",
        ],
    );
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "{\"name\":\"svc\",\"url\":\"http://localhost:9090\",\"replicas\":5}\n"
    );

    // `--strict` alone composes just the `--arg` layer, with record defaults filled in.
    let out = config(
        &dir,
        &[
            "eval",
            "--strict",
            "--arg",
            r#"opts={"name": "svc", "web": {}}"#,
            "@app.mr",
        ],
    );
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), format!("{BASE_OUT}\n"));

    // The rest of `eval` works on the composed value.
    let out = config(
        &dir,
        &[
            "eval",
            "--format",
            "yaml",
            "--layer",
            "@base.json",
            "@app.mr",
        ],
    );
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "name: svc\nurl: \"http://localhost:8080\"\nreplicas: 1\n"
    );
}

#[test]
fn data_format_layers_match_json() {
    let dir = project(
        "formats",
        &[
            ("prod.toml", PROD_TOML),
            ("prod.yaml", PROD_YAML),
            ("prod.yml", PROD_YAML),
            ("prod.kdl", PROD_KDL),
        ],
    );
    for layer in ["@prod.toml", "@prod.yaml", "@prod.yml", "@prod.kdl"] {
        let out = config(
            &dir,
            &["eval", "--layer", "@base.json", "--layer", layer, "@app.mr"],
        );
        assert_exit(&out, 0);
        assert_eq!(stdout(&out), format!("{PROD_OUT}\n"), "{layer}");
    }

    let dir = project("formats-bad", &[("bad.toml", "[opts\n")]);
    let out = config(
        &dir,
        &[
            "eval",
            "--layer",
            "@base.json",
            "--layer",
            "@bad.toml",
            "@app.mr",
        ],
    );
    assert_error(&out, "as TOML");
    assert!(stderr(&out).contains("bad.toml"), "{}", stderr(&out));
}

#[test]
fn adapters_run_under_the_callers_limits() {
    let dir = project("adapter-limits", &[("prod.toml", PROD_TOML)]);
    let out = config(
        &dir,
        &[
            "eval",
            "--fuel",
            "10",
            "--layer",
            "@base.json",
            "--layer",
            "@prod.toml",
            "@app.mr",
        ],
    );
    assert_error(&out, "cannot read layer");
    assert!(stderr(&out).contains("prod.toml"), "{}", stderr(&out));
}

#[test]
fn deny_conflicts_rejects_layers_that_disagree() {
    let same = r#"{"opts": {"web": {"port": 9090}}}"#;
    let dir = project("conflicts", &[("same.json", same)]);

    // Without the flag, later layers silently win.
    let out = config(
        &dir,
        &[
            "eval",
            "--layer",
            "@base.json",
            "--layer",
            "@prod.json",
            "--arg",
            r#"opts={"web": {"port": 7070}}"#,
            "@app.mr",
        ],
    );
    assert_exit(&out, 0);

    let out = config(
        &dir,
        &[
            "eval",
            "--deny-conflicts",
            "--layer",
            "@base.json",
            "--layer",
            "@prod.json",
            "--arg",
            r#"opts={"web": {"port": 7070}}"#,
            "@app.mr",
        ],
    );
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("port"), "{}", stderr(&out));

    // Agreeing writes are not conflicts.
    let out = config(
        &dir,
        &[
            "eval",
            "--deny-conflicts",
            "--layer",
            "@base.json",
            "--layer",
            "@prod.json",
            "--layer",
            "@same.json",
            "@app.mr",
        ],
    );
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), format!("{PROD_OUT}\n"));
}

#[test]
fn strict_inputs_are_checked_and_contracts_run() {
    let dir = project(
        "checks",
        &[
            ("unknown.json", r#"{"opts": {"web": {"prot": 9090}}}"#),
            ("range.json", r#"{"opts": {"web": {"port": 70000}}}"#),
            ("many.json", r#"{"opts": {"replicas": 11}}"#),
            ("empty.json", r#"{"opts": {"name": ""}}"#),
            ("array.json", "[1, 2]"),
        ],
    );
    for (layer, needle) in [
        ("@unknown.json", "prot"),
        ("@range.json", "port"),
        ("@many.json", "at most 10 replicas"),
        ("@array.json", ""),
    ] {
        let out = config(
            &dir,
            &["eval", "--layer", "@base.json", "--layer", layer, "@app.mr"],
        );
        assert_exit(&out, 1);
        assert!(stdout(&out).is_empty(), "{layer}: {}", stdout(&out));
        assert!(stderr(&out).contains(needle), "{layer}: {}", stderr(&out));
    }

    // A refined `String` is enforced by running the export.
    let out = config(
        &dir,
        &[
            "eval",
            "--layer",
            "@base.json",
            "--layer",
            "@empty.json",
            "@app.mr",
        ],
    );
    assert_error(&out, "AssertionFailed");
    assert!(stdout(&out).is_empty(), "{}", stdout(&out));

    // A required value no layer sets.
    let out = config(&dir, &["eval", "--strict", "@app.mr"]);
    assert_exit(&out, 1);
    assert!(stderr(&out).contains("opts"), "{}", stderr(&out));
}

#[test]
fn args_form_one_checked_layer() {
    let dir = project("args", &[]);

    let out = config(
        &dir,
        &[
            "eval",
            "--strict",
            "--arg",
            "replicas=2",
            "--arg",
            "replicas=3",
            "--fn",
            "plain",
            "@app.mr",
        ],
    );
    assert_error(&out, "`--arg replicas` is given more than once");

    // A value is exactly one JSON value; it cannot smuggle in another name.
    let out = config(
        &dir,
        &[
            "eval",
            "--strict",
            "--arg",
            r#"replicas=2,"other":3"#,
            "--fn",
            "plain",
            "@app.mr",
        ],
    );
    assert_error(&out, "`--arg replicas` is not valid JSON");

    let out = config(
        &dir,
        &[
            "eval",
            "--strict",
            "--arg",
            "replicas=2",
            "--fn",
            "plain",
            "@app.mr",
        ],
    );
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "4\n");

    // Legacy `--arg` decoding is unchanged without `--strict`.
    let out = config(
        &dir,
        &["eval", "--arg", "replicas=2", "--fn", "plain", "@app.mr"],
    );
    assert_exit(&out, 0);
    assert_eq!(stdout(&out), "4\n");
}

#[test]
fn input_size_and_layer_count_are_bounded() {
    let dir = project("bounds", &[]);

    let big = format!(
        r#"{{"opts": {{"name": "{}"}}}}"#,
        "x".repeat(4 * 1024 * 1024)
    );
    fs::write(dir.join("big.json"), big).unwrap();
    let out = config(&dir, &["eval", "--layer", "@big.json", "@app.mr"]);
    assert_error(&out, "4 MiB");

    // The budget is shared: two layers of 2.5 MiB together are too much.
    let half = format!(
        r#"{{"opts": {{"name": "{}"}}}}"#,
        "y".repeat(5 * 512 * 1024)
    );
    fs::write(dir.join("half.json"), &half).unwrap();
    let out = config(&dir, &["eval", "--layer", "@half.json", "@app.mr"]);
    assert_exit(&out, 1);
    assert!(!stderr(&out).contains("4 MiB"), "{}", stderr(&out));
    let out = config(
        &dir,
        &[
            "eval",
            "--layer",
            "@half.json",
            "--layer",
            "@half.json",
            "@app.mr",
        ],
    );
    assert_error(&out, "4 MiB");

    // `--arg` values count too (keep the command line short enough for Windows).
    let near = format!(
        r#"{{"opts": {{"name": "{}"}}}}"#,
        "z".repeat(4 * 1024 * 1024 - 4096)
    );
    fs::write(dir.join("near.json"), near).unwrap();
    let arg = format!(r#"opts={{"name": "{}"}}"#, "w".repeat(8192));
    let out = config(&dir, &["eval", "--layer", "@near.json", "@app.mr"]);
    assert_exit(&out, 1);
    assert!(!stderr(&out).contains("4 MiB"), "{}", stderr(&out));
    let out = config(
        &dir,
        &["eval", "--layer", "@near.json", "--arg", &arg, "@app.mr"],
    );
    assert_error(&out, "4 MiB");

    let mut args = vec!["eval"];
    args.extend(std::iter::repeat_n(["--layer", "@base.json"], 64).flatten());
    args.push("@app.mr");
    let out = config(&dir, &args);
    assert_exit(&out, 0);
    args.insert(1, "--arg=opts={}");
    let out = config(&dir, &args);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("too many layers"), "{}", stderr(&out));

    let out = config(&dir, &["eval", "--layer", "@missing.json", "@app.mr"]);
    assert_error(&out, "cannot read layer");
}

#[test]
fn schema_strict_describes_inputs() {
    let dir = project("schema", &[]);
    let out = config(&dir, &["schema", "--strict", "--of", "input", "@app.mr"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.ends_with('\n'));
    for needle in ["\"opts\"", "\"port\"", "65535"] {
        assert!(text.contains(needle), "missing {needle} in:\n{text}");
    }

    let out = config(&dir, &["schema", "--strict", "@app.mr"]);
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("\"url\""));
    let out = config(
        &dir,
        &[
            "schema", "--strict", "--of", "input", "--fn", "nope", "@app.mr",
        ],
    );
    assert_error(&out, "export `nope` not found");

    // The legacy input schema is unchanged.
    let out = config(&dir, &["schema", "--of", "input", "@app.mr"]);
    assert_exit(&out, 0);
}

#[test]
fn explain_names_the_layer_that_set_a_value() {
    let dir = project("explain", &[]);
    let layers = ["--layer", "@base.json", "--layer", "@prod.json"];

    let mut args = vec!["explain"];
    args.extend(layers);
    args.extend(["@app.mr", "opts.web.port"]);
    let out = config(&dir, &args);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("opts.web.port"), "{text}");
    assert!(text.contains("prod.json"), "{text}");
    assert!(text.contains("9090"), "{text}");

    args.insert(1, "--json");
    let out = config(&dir, &args);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(json.starts_with('{') && json.ends_with("}\n"), "{json}");
    assert!(
        json.contains("opts.web.port") && json.contains("prod.json"),
        "{json}"
    );

    // A default is explained as well.
    let out = config(
        &dir,
        &[
            "explain",
            "--layer",
            "@base.json",
            "@app.mr",
            "opts.web.host",
        ],
    );
    assert_exit(&out, 0);
    assert!(stdout(&out).contains("localhost"), "{}", stdout(&out));

    // A value that breaks a contract is reported, not explained.
    let out = config(
        &dir,
        &[
            "explain",
            "--layer",
            "@base.json",
            "--arg",
            r#"opts={"replicas": 11}"#,
            "@app.mr",
            "opts.replicas",
        ],
    );
    assert_error(&out, "at most 10 replicas");
    assert!(stdout(&out).is_empty(), "{}", stdout(&out));

    let out = config(
        &dir,
        &["explain", "--layer", "@base.json", "@app.mr", "web.port"],
    );
    assert_exit(&out, 1);
    let out = config(&dir, &["explain", "@app.mr"]);
    assert_exit(&out, 2);
    let out = config(&dir, &["explain", "--stamp", "@app.mr", "opts"]);
    assert_exit(&out, 2);
}

#[test]
fn diff_composes_both_configs_from_the_same_layers() {
    let dir = project("diff", &[]);
    fs::write(dir.join("app2.mr"), app_v2()).unwrap();

    let out = config(
        &dir,
        &[
            "diff",
            "--exit-code",
            "--layer",
            "@base.json",
            "@app.mr",
            "@app2.mr",
        ],
    );
    assert_exit(&out, 1);
    assert!(stdout(&out).contains("/url"), "{}", stdout(&out));

    // The production layer pins the port, so the changed default no longer matters.
    let out = config(
        &dir,
        &[
            "diff",
            "--exit-code",
            "--layer",
            "@base.json",
            "--layer",
            "@prod.json",
            "@app.mr",
            "@app2.mr",
        ],
    );
    assert_exit(&out, 0);
}

#[test]
fn help_documents_strict_composition() {
    let out = morrow(&["config", "--help"]);
    assert_exit(&out, 0);
    let help = stdout(&out);
    for needle in [
        "morrow config explain [options] <file.mr> <param.path>",
        "--strict",
        "--layer <file>",
        "--deny-conflicts",
        "4 MiB",
    ] {
        assert!(help.contains(needle), "missing {needle} in:\n{help}");
    }
    let out = morrow(&["config", "frobnicate", "a.mr"]);
    assert_exit(&out, 2);
    assert!(stderr(&out).contains("`explain`"), "{}", stderr(&out));
}

#[test]
fn shipped_examples_keep_derived_values_and_history_in_sync() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/config");
    for name in ["machine.mr", "editor.mr"] {
        assert_exit(&morrow(&["test", &path(&dir.join(name))]), 0);
    }
    let inputs = [
        "--layer",
        "@shared.json",
        "--layer",
        "@production.json",
        "--layer",
        "@atlas.json",
    ];
    for (override_arg, port) in [
        (None, 443),
        (Some(r#"machine={"web":{"port":8443}}"#), 8443),
    ] {
        let mut args = inputs.to_vec();
        if let Some(value) = override_arg {
            args.extend(["--arg", value]);
        }
        let eval = config(&dir, &[&["eval", "@machine.mr"][..], &args].concat());
        assert_exit(&eval, 0);
        let plan = stdout(&eval);
        assert!(plan.contains(&format!(r#""port":{port}"#)));
        assert!(plan.contains(&format!(r#""firewall":[22,{port}]"#)));
        assert!(plan.contains(r#""banner":null"#));
        let explain = config(
            &dir,
            &[&["explain", "@machine.mr", "machine.web.port"][..], &args].concat(),
        );
        assert_exit(&explain, 0);
        let report = stdout(&explain);
        assert!(report.starts_with(&format!("machine.web.port = {port}")));
        assert!(report.contains("machine.mr:6:18"));
        assert!(report.contains("shared.json") && report.contains("atlas.json"));
        assert!(!report.contains("production.json"));
    }
    let editor = config(&dir, &["eval", "@editor.mr", "--layer", "@workspace.json"]);
    assert_exit(&editor, 0);
    assert_eq!(
        stdout(&editor).trim(),
        r#"{"wrap":false,"ruler":80,"font":null,"plugins":["git","files","lint"],"keys":{"F1":"docs","F2":"rename"}}"#
    );
}

#[test]
fn strict_output_round_trips_nested_options_and_sparse_edits() {
    let dir = project(
        "lossless",
        &[(
            "edits.mr",
            r"
record Web { banner: Option<String>, enabled: Bool, flag: Unit }
patch Edit for Web
record Input { edits: List<Edit>, choices: List<Option<Option<Int>>>, flags: List<Option<Unit>> }
pub pure fn main(x: Input) -> Input { x }
",
        )],
    );
    let value = r#"{"edits":[{},{"banner":null,"enabled":false,"flag":null},{"banner":"hello"}],"choices":[null,{"Some":null},{"Some":0}],"flags":[null,{"Some":null}]}"#;
    let out = config(
        &dir,
        &[
            "eval",
            "--strict",
            "@edits.mr",
            "--arg",
            &format!("x={value}"),
        ],
    );
    assert_exit(&out, 0);
    assert_eq!(stdout(&out).trim(), value);
    let schema = config(&dir, &["schema", "--of", "output", "--strict", "@edits.mr"]);
    assert_exit(&schema, 0);
    assert!(stdout(&schema).contains("\"Some\""));
    let bad = config(
        &dir,
        &[
            "eval",
            "--strict",
            "@edits.mr",
            "--arg",
            &format!("x={}", value.replace(r#"{"Some":0}"#, "0")),
        ],
    );
    assert_exit(&bad, 1);
    assert!(stderr(&bad).contains("x.choices[2]"), "{}", stderr(&bad));
}
