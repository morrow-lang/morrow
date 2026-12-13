//! End-to-end checks for the v0.4 data format modules (`std.data`, `std.json`, `std.yaml`,
//! and the `std.toml` writer) and the granular `std-*` Cargo features, driven through the
//! public `morrow` facade.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic,
    clippy::as_conversions
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use morrow::{
    CompileOptions, FromValue, HostValue, IntoValue, Limits, Linker, Program, SourceSet, Vm,
    compile, compile_with_options, run_tests,
};

/// The format modules this release adds or extends.
const FORMAT_MODULES: [&str; 4] = ["std.data", "std.json", "std.yaml", "std.toml"];

/// Every module name with whether its Cargo feature is enabled in this build.
const fn expected_modules() -> [(&'static str, bool); 27] {
    [
        ("std.math", cfg!(feature = "std-core")),
        ("std.text", cfg!(feature = "std-core")),
        ("std.path", cfg!(feature = "std-core")),
        ("std.encoding", cfg!(feature = "std-core")),
        ("std.unicode", cfg!(feature = "std-core")),
        ("std.semver", cfg!(feature = "std-semver")),
        ("std.ini", cfg!(feature = "std-ini")),
        ("std.toml", cfg!(feature = "std-toml")),
        ("std.regex", cfg!(feature = "regex")),
        ("std.data", cfg!(feature = "std-data")),
        ("std.json", cfg!(feature = "std-json")),
        ("std.yaml", cfg!(feature = "std-yaml")),
        ("std.kdl", cfg!(feature = "std-kdl")),
        ("std.duration", cfg!(feature = "std-units")),
        ("std.size", cfg!(feature = "std-units")),
        ("std.net", cfg!(feature = "std-net")),
        ("std.url", cfg!(feature = "std-url")),
        ("std.time", cfg!(feature = "std-time")),
        ("std.cron", cfg!(feature = "std-cron")),
        ("std.csv", cfg!(feature = "std-csv")),
        ("std.rand", cfg!(feature = "std-rand")),
        ("std.crypto", cfg!(feature = "std-crypto")),
        ("std.bits", cfg!(feature = "std-bits")),
        ("std.args", cfg!(feature = "std-args")),
        ("std.template", cfg!(feature = "std-template")),
        ("std.glob", cfg!(feature = "std-glob")),
        ("std.diff", cfg!(feature = "std-diff")),
    ]
}

fn compile_std(name: &str, include_tests: bool) -> Arc<Program> {
    let options = CompileOptions {
        include_tests,
        ..CompileOptions::default()
    };
    compile_with_options(&SourceSet::new(), name, &options)
        .unwrap_or_else(|diags| panic!("{name} failed to compile: {diags:?}"))
}

fn compile_script(src: &str) -> Arc<Program> {
    let mut sources = SourceSet::new();
    sources.add("main", src).unwrap();
    compile(&sources, "main", &morrow::CompileLimits::default())
        .unwrap_or_else(|diags| panic!("script failed to compile: {diags:?}"))
}

fn call_with(
    program: &Arc<Program>,
    export: &str,
    args: &[HostValue],
    limits: Limits,
) -> morrow::Outcome {
    let instance = Linker::<()>::new().instantiate(program).unwrap();
    let mut vm = Vm::new();
    instance
        .call(&mut vm, &mut (), export, args, limits)
        .unwrap_or_else(|err| panic!("{export} failed: {err:?}"))
}

fn call_as<T: FromValue>(program: &Arc<Program>, export: &str, args: &[HostValue]) -> T {
    T::from_value(&call_with(program, export, args, Limits::default()).value).unwrap()
}

fn text(s: &str) -> HostValue {
    s.into_value().unwrap()
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn modules_follow_their_features() {
    for (name, enabled) in expected_modules() {
        assert_eq!(
            morrow_std::get(name).is_some(),
            enabled,
            "{name} presence does not match its feature"
        );
    }
    let names: Vec<&str> = morrow_std::MODULES.iter().map(|&(name, _)| name).collect();
    let enabled = expected_modules().iter().filter(|(_, on)| *on).count();
    assert_eq!(names.len(), enabled, "unexpected modules: {names:?}");
    // The format modules import `std.data`, so their features must pull it in.
    for name in ["std.json", "std.yaml", "std.toml"] {
        if morrow_std::get(name).is_some() {
            assert!(
                morrow_std::get("std.data").is_some(),
                "{name} without std.data"
            );
        }
    }
}

#[test]
fn format_modules_pass_their_embedded_tests() {
    for name in FORMAT_MODULES {
        if morrow_std::get(name).is_none() {
            continue;
        }
        let program = compile_std(name, true);
        assert!(program.tests.len() >= 6, "{name} has too few test blocks");
        let report = run_tests(&program, Limits::default());
        let failures: Vec<String> = report
            .results
            .iter()
            .filter(|case| !case.passed)
            .map(|case| format!("{name}: {} -> {:?}", case.name, case.trap))
            .collect();
        assert!(
            failures.is_empty(),
            "failing tests:\n{}",
            failures.join("\n")
        );
        assert_eq!(report.passed, program.tests.len(), "{name}");
    }
}

#[test]
fn format_modules_declare_no_externs() {
    for name in FORMAT_MODULES {
        let Some(source) = morrow_std::get(name) else {
            continue;
        };
        assert!(
            !source.contains("extern fn"),
            "{name} declares an extern fn"
        );
        for include_tests in [false, true] {
            assert!(
                compile_std(name, include_tests).externs.is_empty(),
                "{name} links externs"
            );
        }
    }
}

#[cfg(all(feature = "std-json", feature = "std-yaml", feature = "std-toml"))]
const COMPOSE: &str = r#"# A Docker Compose file.
services:
  web:
    image: "nginx:1.27"
    ports:
      - "8080:80"
    environment:
      LOG_LEVEL: info
      WORKERS: 4
  worker:
    image: app:latest
    command: ["python", "worker.py"]
    depends_on: [web]
"#;

#[cfg(all(feature = "std-json", feature = "std-yaml", feature = "std-toml"))]
#[test]
fn yaml_config_decodes_into_typed_records() {
    let program = compile_script(
        r#"import std.yaml
import std.data

record Service {
    image: String,
    ports: Option<List<String>>,
    command: Option<List<String>>,
    depends_on: Option<List<String>>,
}

record Compose {
    services: Map<String, Service>,
}

pub fn summary(src: String) -> Result<List<String>, String> {
    let compose: Compose = yaml.to_json(src)?.parse_json()?
    let mut out: List<String> = []
    for name, service in compose.services {
        out.push(name + "=" + service.image + " ports=" + service.ports.unwrap_or([]).join(",") + " deps=" + service.depends_on.unwrap_or([]).join(","))
    }
    Ok(out)
}

pub fn workers(src: String) -> Option<Int> {
    let doc = data.from_events(yaml.events(src).ok()?).ok()?
    data.get_int(doc, "/services/web/environment/WORKERS")
}
"#,
    );
    assert!(
        program.externs.is_empty(),
        "std imports must not link externs"
    );
    let summary: Result<Vec<String>, String> = call_as(&program, "summary", &[text(COMPOSE)]);
    assert_eq!(
        summary.unwrap(),
        [
            "web=nginx:1.27 ports=8080:80 deps=",
            "worker=app:latest ports= deps=web"
        ]
    );
    let workers: Option<i64> = call_as(&program, "workers", &[text(COMPOSE)]);
    assert_eq!(workers, Some(4));
}

#[cfg(all(feature = "std-json", feature = "std-yaml", feature = "std-toml"))]
#[test]
fn environment_overlay_pipeline_converts_between_formats() {
    let program = compile_script(
        r#"import std.json
import std.yaml
import std.toml

/// Base config in YAML, a JSON overlay for production, written out as TOML.
pub fn production(base: String, overlay: String) -> Result<String, String> {
    let merged = json.merge(yaml.to_json(base)?, overlay)?
    toml.from_json(merged)
}

pub fn port(base: String, overlay: String) -> Result<Option<String>, String> {
    json.get(json.merge(yaml.to_json(base)?, overlay)?, "/server/port")
}

pub fn back_to_yaml(base: String) -> Result<String, String> {
    let written = toml.from_json(yaml.to_json(base)?)?
    let again = toml.to_json(written).map_err(|e| e.message)?
    yaml.from_json(again)
}
"#,
    );
    let base =
        "app: shop\nserver:\n  host: 0.0.0.0\n  port: 8080\n  debug: true\ntags: [web, api]\n";
    let overlay = r#"{"server": {"port": 443, "debug": null, "tls": {"cert": "/etc/tls.pem"}}}"#;
    let written: Result<String, String> =
        call_as(&program, "production", &[text(base), text(overlay)]);
    assert_eq!(
        written.unwrap(),
        "app = \"shop\"\ntags = [\"web\", \"api\"]\n\n[server]\nhost = \"0.0.0.0\"\nport = 443\n\n[server.tls]\ncert = \"/etc/tls.pem\"\n"
    );
    let port: Result<Option<String>, String> =
        call_as(&program, "port", &[text(base), text(overlay)]);
    assert_eq!(port, Ok(Some("443".to_owned())));
    let yaml: Result<String, String> = call_as(&program, "back_to_yaml", &[text(base)]);
    assert_eq!(
        yaml.unwrap(),
        "app: shop\nserver:\n  debug: true\n  host: \"0.0.0.0\"\n  port: 8080\ntags:\n  - web\n  - api\n"
    );
}

#[cfg(all(feature = "std-json", feature = "std-yaml"))]
#[test]
fn parse_errors_cross_to_the_host_with_line_and_column() {
    let program = compile_script(
        r"import std.json
import std.yaml
import std.data

pub fn check_json(src: String) -> Result<Unit, data.ParseError> {
    json.validate(src)
}

pub fn check_yaml(src: String) -> Result<List<data.Event>, data.ParseError> {
    yaml.events(src)
}
",
    );
    let err = call_with(
        &program,
        "check_json",
        &[text("{\n  \"a\": [1,]\n}")],
        Limits::default(),
    )
    .value;
    let HostValue::Variant {
        variant_name,
        fields,
        ..
    } = err
    else {
        panic!("expected a Result variant");
    };
    assert_eq!(variant_name, "Err");
    let HostValue::Record { type_name, fields } = &fields[0] else {
        panic!("expected a ParseError record");
    };
    assert!(type_name.ends_with("ParseError"), "{type_name}");
    assert_eq!(
        fields.as_slice(),
        [
            2_i64.into_value().unwrap(),
            11_i64.into_value().unwrap(),
            text("trailing comma before `]`")
        ]
    );
    let err = call_with(
        &program,
        "check_yaml",
        &[text("a: 1\nb: &anchor 2\n")],
        Limits::default(),
    )
    .value;
    let HostValue::Variant { fields, .. } = err else {
        panic!("expected a Result variant");
    };
    let HostValue::Record { fields, .. } = &fields[0] else {
        panic!("expected a ParseError record");
    };
    assert_eq!(fields[0], 2_i64.into_value().unwrap());
    assert_eq!(fields[2], text("anchors (`&`) are not supported"));
}

#[cfg(all(feature = "std-json", feature = "std-yaml", feature = "std-toml"))]
#[test]
fn formats_fit_the_default_fuel_budget() {
    let program = compile_script(
        "import std.json\nimport std.yaml\nimport std.toml\n\npub fn yaml_size(src: String) -> Int {\n    yaml.to_json(src).map(|j| j.byte_len()).unwrap_or(-1)\n}\n\npub fn json_ok(src: String) -> Bool {\n    json.validate(src).is_ok()\n}\n\npub fn toml_size(src: String) -> Int {\n    toml.from_json(src).map(|t| t.byte_len()).unwrap_or(-1)\n}\n",
    );
    // Reading a 60-line YAML config to JSON, validating a 2.5 KB pretty-printed JSON document
    // of small objects (the densest common shape), and writing 40 TOML tables each fit in
    // `Limits::default()`.
    let mut yaml = String::from("services:\n");
    for i in 0..15 {
        writeln!(
            yaml,
            "  svc{i}:\n    image: repo/app:{i}\n    ports: [\"80{i:02}:80\"]\n    restart: always"
        )
        .unwrap();
    }
    let out = call_with(&program, "yaml_size", &[text(&yaml)], Limits::default());
    assert!(i64::from_value(&out.value).unwrap() > 0);

    let mut json = String::from("{\n");
    for i in 0..65 {
        writeln!(
            json,
            "  \"key{i}\": {{\"name\": \"value {i}\", \"n\": {i}}},"
        )
        .unwrap();
    }
    json.push_str("  \"last\": true\n}");
    assert!(json.len() > 2500);
    let out = call_with(&program, "json_ok", &[text(&json)], Limits::default());
    assert!(bool::from_value(&out.value).unwrap());

    let mut tables = String::from("{");
    for i in 0..40 {
        write!(tables, "\"t{i}\":{{\"v\":{i}}},").unwrap();
    }
    tables.push_str("\"z\":1}");
    let out = call_with(&program, "toml_size", &[text(&tables)], Limits::default());
    assert!(i64::from_value(&out.value).unwrap() > 0);
}

/// Run `cargo clippy` on `morrow-std` for each supported feature set, in a separate target
/// directory. Slow, so it runs only on request: `cargo test -p morrow-std -- --ignored`.
#[test]
#[ignore = "invokes cargo clippy for every feature set; run with --ignored"]
fn feature_matrix_passes_clippy() {
    let root = workspace_root();
    let target = root.join("target/feature-matrix");
    let sets: [&[&str]; 4] = [
        &["--no-default-features"],
        &["--no-default-features", "--features", "std-core"],
        &[
            "--no-default-features",
            "--features",
            "std-json,std-yaml,std-toml",
        ],
        &["--all-features"],
    ];
    for flags in sets {
        let status = Command::new(env!("CARGO"))
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", &target)
            .args(["clippy", "-p", "morrow-std"])
            .args(flags)
            .args(["--", "-D", "warnings"])
            .status()
            .unwrap();
        assert!(status.success(), "clippy failed for {flags:?}");
    }
}

/// Parse the format modules with the Tree-sitter grammar. Needs the `tree-sitter` CLI, so it
/// runs only on request; `mise run test-editors` covers every module.
#[test]
#[ignore = "needs the tree-sitter CLI; run with --ignored"]
fn tree_sitter_parses_format_modules() {
    let root = workspace_root();
    let files: Vec<PathBuf> = ["data", "json", "yaml", "toml"]
        .iter()
        .map(|name| root.join(format!("crates/morrow-std/std/{name}.mr")))
        .collect();
    let status = Command::new("tree-sitter")
        .current_dir(root.join("editors/tree-sitter-morrow"))
        .args(["parse", "--quiet"])
        .args(&files)
        .status()
        .unwrap();
    assert!(status.success(), "tree-sitter reported parse errors");
}
