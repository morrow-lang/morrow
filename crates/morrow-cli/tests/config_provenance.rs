//! End-to-end tests for `morrow config explain` on paths inside lists and maps, and for
//! `--without-layer` plan comparisons.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const APP: &str = r#"type Port = Int where self >= 1 && self <= 65535

pub record Host {
    name: String,
    port: Port = 80,
}

pub record Opts {
    name: String,
    hosts: List<Host> = [],
    env: Map<String, String> = [:],
    replicas: Int = 1,
}

pub record Plan {
    name: String,
    firewall: List<Int>,
    replicas: Int,
}

pub fn main(opts: Opts) -> Result<Plan, String> {
    if opts.replicas > 10 {
        return Err("at most 10 replicas")
    }
    let mut firewall = [22]
    for host in opts.hosts {
        firewall = firewall.concat([host.port])
    }
    Ok(Plan(name: opts.name, firewall: firewall, replicas: opts.replicas))
}
"#;

const BASE: &str = r#"{"opts": {"name": "svc", "hosts": [{"name": "a"}, {"name": "b", "port": 8443}], "env": {"HOME": "/srv"}}}"#;
const PROD: &str = r#"{"opts": {"hosts": [{"name": "a", "port": 443}], "env": {}, "replicas": 3}}"#;
const PROD_TOML: &str = "[opts]\nreplicas = 3\n\n[[opts.hosts]]\nname = \"a\"\nport = 443\n";

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-config-provenance")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn project(test: &str) -> PathBuf {
    let dir = scratch(test);
    fs::write(dir.join("app.mr"), APP).unwrap();
    fs::write(dir.join("base.json"), BASE).unwrap();
    fs::write(dir.join("prod.json"), PROD).unwrap();
    fs::write(dir.join("prod.toml"), PROD_TOML).unwrap();
    dir
}

/// Run `morrow config <args...>` in `dir`, so layer labels are the relative names given.
fn config(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_morrow"))
        .arg("config")
        .args(args)
        .current_dir(dir)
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

const LAYERS: [&str; 4] = ["--layer", "base.json", "--layer", "prod.json"];

fn explain(dir: &Path, extra: &[&str]) -> Output {
    let mut args = vec!["explain"];
    args.extend(LAYERS);
    args.extend(extra);
    config(dir, &args)
}

#[test]
fn explain_follows_list_indices_and_map_entries() {
    let dir = project("elements");

    let out = explain(&dir, &["app.mr", "opts.hosts[1].port"]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        "opts.hosts[1].port is absent\n  (absent)  absent  app.mr:10:25\n  8443  set  base.json\n  (absent)  remove  prod.json\n"
    );

    let out = explain(&dir, &["app.mr", "opts.hosts[0].port"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.starts_with("opts.hosts[0].port = 443\n"), "{text}");
    assert!(
        text.contains("  80  default  app.mr:5:18  via base.json\n"),
        "{text}"
    );

    let out = explain(&dir, &["--json", "app.mr", "opts.env.HOME"]);
    assert_exit(&out, 0);
    assert_eq!(
        stdout(&out),
        concat!(
            r#"{"format":"morrow-config-explanation","version":2,"path":"opts.env.HOME","present":false,"#,
            r#""events":[{"kind":"absent","source":"app.mr:11:32"},{"kind":"set","source":"base.json","value":"/srv"},"#,
            r#"{"kind":"clear","source":"prod.json"}]}"#,
            "\n"
        )
    );

    let out = explain(&dir, &["app.mr", "opts.hosts[0].prot"]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("did you mean `opts.hosts[0].port`?"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn without_layer_compares_two_validated_plans() {
    let dir = project("effect");

    let out = explain(&dir, &["--without-layer", "prod.json", "app.mr"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.starts_with("effect of layer `prod.json` on `main`"),
        "{text}"
    );
    assert!(text.contains("  with layer: validated sha256:"), "{text}");
    assert!(
        text.contains("  without layer: validated sha256:"),
        "{text}"
    );
    assert!(
        text.contains("  ~ /opts/hosts/0/port: 80 -> 443\n"),
        "{text}"
    );
    assert!(text.contains("  - /opts/env/HOME: \"/srv\"\n"), "{text}");
    assert!(text.contains("  ~ /firewall/1: 80 -> 443\n"), "{text}");
    assert!(text.contains("  - /firewall/2: 8443\n"), "{text}");
    assert!(text.contains("  ~ /replicas: 1 -> 3\n"), "{text}");

    let out = explain(&dir, &["--json", "--without-layer", "prod.json", "app.mr"]);
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(
        json.starts_with(r#"{"format":"morrow-config-layer-effect","version":1,"export":"main","layer":"prod.json","limits":{"fuel":100000,"memory_bytes":1048576,"call_depth":64},"with":{"status":"validated""#),
        "{json}"
    );
    assert!(json.contains(r#""available":true"#), "{json}");
    assert!(
        json.contains(r#"{"op":"remove","path":"/firewall/2","old_value":8443}"#),
        "{json}"
    );

    // The limits given apply to both plans.
    let out = explain(
        &dir,
        &[
            "--json",
            "--fuel",
            "500000",
            "--without-layer",
            "prod.json",
            "app.mr",
        ],
    );
    assert_exit(&out, 0);
    assert!(stdout(&out).contains(r#""limits":{"fuel":500000,"#));

    // The `--arg` layer can be removed by its label.
    let out = explain(
        &dir,
        &[
            "--arg",
            r#"opts={"replicas": 5}"#,
            "--without-layer=--arg",
            "app.mr",
        ],
    );
    assert_exit(&out, 0);
    assert!(
        stdout(&out).contains("  ~ /replicas: 3 -> 5\n"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn without_layer_converts_each_layer_once_and_reads_it_for_both_plans() {
    let dir = project("toml");
    let out = config(
        &dir,
        &[
            "explain",
            "--layer",
            "base.json",
            "--layer",
            "prod.toml",
            "--without-layer",
            "prod.toml",
            "app.mr",
        ],
    );
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.contains("  ~ /opts/hosts/0/port: 80 -> 443\n"),
        "{text}"
    );
    // TOML cannot spell the empty `env`, so the base entry survives.
    assert!(!text.contains("/opts/env"), "{text}");
}

#[test]
fn without_layer_reports_unavailable_plans_and_rejects_bad_requests() {
    let dir = project("unavailable");

    // Without the base layer the required name is missing: not comparable, not an error.
    let out = explain(&dir, &["--without-layer", "base.json", "app.mr"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.contains(
            "  without layer: unavailable: composition failed: opts.name: missing required value"
        ),
        "{text}"
    );
    assert!(text.contains("comparison unavailable"), "{text}");
    assert!(!text.contains("input changes"), "{text}");

    let out = explain(&dir, &["--json", "--without-layer", "base.json", "app.mr"]);
    assert_exit(&out, 0);
    assert!(
        stdout(&out).contains(
            r#""without":{"status":"unavailable","stage":"compose","kind":"missing_value""#
        ),
        "{}",
        stdout(&out)
    );

    // The complete plan breaking a contract is an error, as for `eval`.
    let out = explain(
        &dir,
        &[
            "--arg",
            r#"opts={"replicas": 11}"#,
            "--without-layer",
            "prod.json",
            "app.mr",
        ],
    );
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("at most 10 replicas"),
        "{}",
        stderr(&out)
    );
    assert!(stdout(&out).is_empty(), "{}", stdout(&out));

    // The complete plan trapping is rendered like any other trap.
    let out = explain(
        &dir,
        &["--fuel", "5", "--without-layer", "prod.json", "app.mr"],
    );
    assert_exit(&out, 1);
    assert!(stdout(&out).is_empty(), "{}", stdout(&out));

    let out = explain(&dir, &["--without-layer", "dev.json", "app.mr"]);
    assert_exit(&out, 1);
    assert!(
        stderr(&out).contains("no supplied layer is named `dev.json`"),
        "{}",
        stderr(&out)
    );

    let out = config(&dir, &["explain", "--without-layer", "x", "app.mr"]);
    assert_exit(&out, 2);
    let out = explain(
        &dir,
        &["--without-layer", "prod.json", "app.mr", "opts.name"],
    );
    assert_exit(&out, 2);
}

#[test]
fn explain_output_tests_one_pointer_and_requires_a_valid_baseline() {
    let dir = project("output");
    let args = [
        "explain",
        "app.mr",
        "--layer",
        "base.json",
        "--layer",
        "prod.json",
        "--output-path",
        "/firewall/1",
    ];
    let result = config(&dir, &[&args[..], &["--json"]].concat());
    assert_exit(&result, 0);
    let json = stdout(&result);
    for expected in [
        "morrow-config-output-explanation",
        "/firewall/1",
        "443",
        "prod.json",
    ] {
        assert!(json.contains(expected), "{json}");
    }
    let text = config(&dir, &args);
    assert_exit(&text, 0);
    assert!(stdout(&text).contains("/firewall/1"));
    let invalid = config(
        &dir,
        &[&args[..], &["--arg", r#"opts={"replicas":20}"#]].concat(),
    );
    assert_exit(&invalid, 1);
    assert!(stderr(&invalid).contains("at most 10 replicas"));
    assert_exit(
        &config(
            &dir,
            &[&args[..], &["--without-layer", "prod.json"]].concat(),
        ),
        2,
    );
}
