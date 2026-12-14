//! End-to-end tests of v0.4 config evaluation: pure exports, typed JSON/YAML/TOML/KDL
//! materialization, typed `--arg` decoding, semantic diffs, JSON Schema, and the bytecode
//! cache envelope.

#![cfg(feature = "compiler")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::sync::Arc;

use morrow::{
    CacheEnvelope, CacheError, CompileLimits, ConfigError, ConfigFormat, DiffKind, HostValue,
    Limits, Program, SourceSet, TrapKind, TypeRef, diff_json, encode, eval_config_source,
    eval_pure, eval_pure_value, export_output_type, format_value, json_schema_for_params,
    json_schema_for_type, parse_typed_json_arg, source_fingerprint, value_sha256,
    value_to_typed_json,
};

const ZDECK: &str = include_str!("../../../examples/zdeck.mr");

const CONFIG: &str = r#"
pub enum Mode {
    Fast,
    Safe,
    Custom(Int),
    Pair(String, Int),
}

pub record Server {
    host: String,
    port: Int,
    tls: Option<Bool>,
}

pub record Route {
    path: String,
    weight: Float,
}

pub record Config {
    name: String,
    debug: Bool,
    mode: Mode,
    server: Server,
    routes: List<Route>,
    tags: List<String>,
    labels: Map<String, String>,
    ports: Map<Int, String>,
    note: Option<String>,
    modes: List<Mode>,
}

fn base(env: String, replicas: Int) -> Config {
    Config(
        name: f"svc-{env}",
        debug: env == "dev",
        mode: Mode::Pair("x", replicas),
        server: Server(host: "0.0.0.0", port: 8080, tls: None),
        routes: [Route(path: "/", weight: 1.0), Route(path: "/api", weight: 0.5)],
        tags: ["yes", "on", "012", "plain", "a: b"],
        labels: ["zone": "eu", "app": "svc"],
        ports: [443: "https", 80: "http"],
        note: None,
        modes: [Mode::Fast, Mode::Custom(3)],
    )
}

pub fn main() -> Config { base("prod", 3) }

pub fn with_env(env: String, replicas: Int) -> Result<Config, String> {
    if env == "bad" {
        return Err("unknown environment `bad`")
    }
    Ok(base(env, replicas))
}

pub fn scalar() -> Int { 42 }

pub fn spin(n: Int) -> Int {
    let mut i = 0
    while i < n {
        i = i + 1
    }
    i
}

pub fn picky(opts: Server, mode: Mode, extra: Option<List<Int>>) -> String {
    f"{opts.host}:{opts.port}"
}
"#;

fn sources(text: &str) -> SourceSet {
    let mut set = SourceSet::new();
    set.add("app", text).unwrap();
    set
}

fn program() -> Arc<Program> {
    morrow::compile(&sources(CONFIG), "app", &CompileLimits::default())
        .unwrap_or_else(|err| panic!("{err}"))
}

fn eval(program: &Arc<Program>, export: &str, args: &[HostValue]) -> HostValue {
    eval_pure_value(program, export, args, Limits::default())
        .unwrap_or_else(|err| panic!("{err}"))
        .value
}

fn render(
    program: &Arc<Program>,
    export: &str,
    args: &[HostValue],
    format: ConfigFormat,
) -> String {
    let value = eval(program, export, args);
    let ty = export_output_type(program, export).unwrap();
    format_value(program, &ty, &value, format).unwrap_or_else(|err| panic!("{err}"))
}

const MAIN_JSON: &str = concat!(
    r#"{"name":"svc-prod","debug":false,"mode":{"Pair":["x",3]},"#,
    r#""server":{"host":"0.0.0.0","port":8080,"tls":null},"#,
    r#""routes":[{"path":"/","weight":1.0},{"path":"/api","weight":0.5}],"#,
    r#""tags":["yes","on","012","plain","a: b"],"labels":{"app":"svc","zone":"eu"},"#,
    r#""ports":{"80":"http","443":"https"},"note":null,"modes":["Fast",{"Custom":3}]}"#
);

#[test]
fn typed_json_matches_morrow_mapping() {
    let program = program();
    let value = eval(&program, "main", &[]);
    let ty = export_output_type(&program, "main").unwrap();
    assert_eq!(
        value_to_typed_json(&program, &ty, &value).unwrap(),
        MAIN_JSON
    );
    assert_eq!(
        render(&program, "main", &[], ConfigFormat::Json),
        format!("{MAIN_JSON}\n")
    );
    let sha = value_sha256(&program, &ty, &value).unwrap();
    assert_eq!(sha, morrow::sha256::sha256_hex(MAIN_JSON.as_bytes()));

    let pretty = render(&program, "main", &[], ConfigFormat::JsonPretty);
    assert!(
        pretty.starts_with("{\n  \"name\": \"svc-prod\",\n  \"debug\": false,\n"),
        "{pretty}"
    );
    assert!(
        pretty.contains("  \"routes\": [\n    {\n      \"path\": \"/\",\n"),
        "{pretty}"
    );
    assert!(pretty.ends_with("}\n"));
    // Pretty and compact are the same document.
    let diff = diff_json(MAIN_JSON, &pretty).unwrap();
    assert!(diff.is_empty());
}

#[test]
fn yaml_output_quotes_traps() {
    let program = program();
    let yaml = render(&program, "main", &[], ConfigFormat::Yaml);
    let expected = "\
name: svc-prod
debug: false
mode:
  Pair:
    - x
    - 3
server:
  host: \"0.0.0.0\"
  port: 8080
  tls: null
routes:
  - path: /
    weight: 1.0
  - path: /api
    weight: 0.5
tags:
  - \"yes\"
  - \"on\"
  - \"012\"
  - plain
  - \"a: b\"
labels:
  app: svc
  zone: eu
ports:
  \"80\": http
  \"443\": https
note: null
modes:
  - Fast
  - Custom: 3
";
    assert_eq!(yaml, expected);
}

#[test]
fn toml_output_is_idiomatic() {
    let program = program();
    let toml = render(&program, "main", &[], ConfigFormat::Toml);
    let expected = "\
name = \"svc-prod\"
debug = false
tags = [\"yes\", \"on\", \"012\", \"plain\", \"a: b\"]
modes = [\"Fast\", { Custom = 3 }]

[mode]
Pair = [\"x\", 3]

[server]
host = \"0.0.0.0\"
port = 8080

[[routes]]
path = \"/\"
weight = 1.0

[[routes]]
path = \"/api\"
weight = 0.5

[labels]
app = \"svc\"
zone = \"eu\"

[ports]
80 = \"http\"
443 = \"https\"
";
    assert_eq!(toml, expected);

    let err = format_value(
        &program,
        &TypeRef::Int,
        &HostValue::Int(1),
        ConfigFormat::Toml,
    )
    .unwrap_err();
    assert!(matches!(err, ConfigError::Format(_)), "{err}");
    assert!(
        err.to_string().contains("TOML needs a record or map"),
        "{err}"
    );
}

#[test]
fn kdl_output_uses_v2_syntax() {
    let program = program();
    let kdl = render(&program, "main", &[], ConfigFormat::Kdl);
    let expected = "\
name \"svc-prod\"
debug #false
mode {
    Pair \"x\" 3
}
server {
    host \"0.0.0.0\"
    port 8080
    tls #null
}
routes {
    - {
        path \"/\"
        weight 1.0
    }
    - {
        path \"/api\"
        weight 0.5
    }
}
tags \"yes\" \"on\" \"012\" \"plain\" \"a: b\"
labels {
    app \"svc\"
    zone \"eu\"
}
ports {
    \"80\" \"http\"
    \"443\" \"https\"
}
note #null
modes {
    - \"Fast\"
    - {
        Custom 3
    }
}
";
    assert_eq!(kdl, expected);
    assert!(
        format_value(
            &program,
            &TypeRef::Int,
            &HostValue::Int(1),
            ConfigFormat::Kdl
        )
        .is_err()
    );
}

#[test]
fn result_exports_unwrap_and_report_domain_errors() {
    let program = program();
    let args = [HostValue::String("dev".into()), HostValue::Int(5)];
    let json = render(&program, "with_env", &args, ConfigFormat::Json);
    assert!(
        json.starts_with(r#"{"name":"svc-dev","debug":true,"mode":{"Pair":["x",5]}"#),
        "{json}"
    );
    assert_eq!(
        export_output_type(&program, "with_env").map(|ty| ty.display_with(&program.types)),
        Some(String::from("Config"))
    );

    let args = [HostValue::String("bad".into()), HostValue::Int(1)];
    let err = eval_pure_value(&program, "with_env", &args, Limits::default()).unwrap_err();
    let ConfigError::Domain(message) = &err else {
        panic!("expected a domain error, got {err:?}");
    };
    assert_eq!(message, "unknown environment `bad`");

    let n: i64 = eval_pure(&program, "scalar", &[], Limits::default()).unwrap();
    assert_eq!(n, 42);
}

#[test]
fn eval_rejects_bad_calls_before_running() {
    let program = program();
    let err = eval_pure_value(&program, "nope", &[], Limits::default()).unwrap_err();
    assert!(
        matches!(err, ConfigError::ExportNotFound(ref n) if n == "nope"),
        "{err}"
    );

    let err = eval_pure_value(&program, "with_env", &[], Limits::default()).unwrap_err();
    assert!(
        matches!(
            err,
            ConfigError::ArityMismatch {
                expected: 2,
                got: 0,
                ..
            }
        ),
        "{err}"
    );

    let limits = Limits {
        fuel: 500,
        ..Limits::default()
    };
    let err = eval_pure_value(&program, "spin", &[HostValue::Int(1_000_000)], limits).unwrap_err();
    let ConfigError::Trap(trap) = &err else {
        panic!("expected a trap, got {err:?}");
    };
    assert_eq!(trap.kind, TrapKind::OutOfFuel);
    assert!(
        err.render(None, morrow::RenderOptions::plain())
            .contains("OutOfFuel")
    );
}

#[test]
fn impure_exports_are_rejected_statically() {
    let mut set = SourceSet::new();
    set.add(
        "cfg",
        "import zdeck\n\
         pub fn impure() -> Option<String> { zdeck.env(\"HOME\") }\n\
         pub fn pure() -> Int { 7 }\n",
    )
    .unwrap();
    set.add("zdeck", ZDECK).unwrap();
    let program = morrow::compile(&set, "cfg", &CompileLimits::default()).unwrap();
    let err = eval_pure_value(&program, "impure", &[], Limits::default()).unwrap_err();
    let ConfigError::ImpureExport { export, reaches } = &err else {
        panic!("expected an impure-export error, got {err:?}");
    };
    assert_eq!(export, "impure");
    assert_eq!(reaches, &["zdeck.env"]);
    assert!(err.to_string().contains("`zdeck.env`"), "{err}");

    // Externs that exist but are unreachable from the export do not get in the way.
    let n: i64 = eval_pure(&program, "pure", &[], Limits::default()).unwrap();
    assert_eq!(n, 7);
}

#[test]
fn eval_config_source_compiles_and_decodes() {
    let (n, program, compiled): (i64, _, _) =
        eval_config_source(&sources(CONFIG), "app", "scalar", &[], Limits::default()).unwrap();
    assert_eq!(n, 42);
    assert!(program.find_export("main").is_some());
    assert!(compiled.get_by_name("app").is_some());

    let err = eval_config_source::<i64>(
        &sources("pub fn main() -> Int { nope }"),
        "app",
        "main",
        &[],
        Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, ConfigError::Compile(_)));
    assert!(
        err.render(None, morrow::RenderOptions::plain())
            .contains("error[")
    );
}

#[test]
fn typed_args_decode_strictly() {
    let program = program();
    let (_, func) = program.find_export("picky").unwrap();
    let params = func.sig.params.clone();

    let server = parse_typed_json_arg(
        &program,
        &params[0],
        r#"{"host": "h", "port": 1, "unknown": [1, {"x": null}]}"#,
    )
    .unwrap();
    let mode = parse_typed_json_arg(&program, &params[1], r#"{"Pair": ["a", 2]}"#).unwrap();
    let extra = parse_typed_json_arg(&program, &params[2], "[1, 2]").unwrap();
    let none = parse_typed_json_arg(&program, &params[2], "null").unwrap();
    assert!(matches!(&none, HostValue::Variant { variant_name, .. } if variant_name == "None"));
    let text: String =
        eval_pure(&program, "picky", &[server, mode, extra], Limits::default()).unwrap();
    assert_eq!(text, "h:1");

    for (idx, bad, needle) in [
        (0, r#"{"host": "h"}"#, "$: missing field `port`"),
        (0, r#"{"host": "h", "port": 1.5}"#, "$.port: expected Int"),
        (
            0,
            r#"{"host": "h", "port": 99999999999999999999}"#,
            "out of range",
        ),
        (1, r#""Custom""#, "has a payload"),
        (1, r#"{"Fast": 1}"#, "has no payload"),
        (1, r#""Nope""#, "unknown variant `Nope`"),
        (1, r#"{"Pair": ["a"]}"#, "exactly 2 payload values"),
        (2, "[1, \"x\"]", "$[1]: expected Int, found a string"),
        (2, "[1,]", "invalid JSON"),
    ] {
        let err = parse_typed_json_arg(&program, &params[idx], bad).unwrap_err();
        assert!(err.to_string().contains(needle), "{bad}: {err}");
    }

    let map_ty = TypeRef::Map(morrow::MapKeyType::Int, Box::new(TypeRef::Bool));
    let map = parse_typed_json_arg(&program, &map_ty, r#"{"10": true, "-2": false}"#).unwrap();
    assert_eq!(
        map,
        HostValue::map_from_entries(vec![
            (morrow::MapKey::Int(-2), HostValue::Bool(false)),
            (morrow::MapKey::Int(10), HostValue::Bool(true)),
        ])
    );
    assert!(parse_typed_json_arg(&program, &map_ty, r#"{"010": true}"#).is_err());
}

#[test]
fn diff_reports_semantic_changes() {
    let program = program();
    let ty = export_output_type(&program, "main").unwrap();
    let old = value_to_typed_json(&program, &ty, &eval(&program, "main", &[])).unwrap();
    let args = [HostValue::String("prod".into()), HostValue::Int(4)];
    let new = value_to_typed_json(&program, &ty, &eval(&program, "with_env", &args)).unwrap();
    let diff = diff_json(&old, &new).unwrap();
    assert_eq!(diff.entries.len(), 1);
    assert_eq!(diff.entries[0].pointer, "/mode/Pair/1");
    assert_eq!(
        diff.entries[0].kind,
        DiffKind::Changed {
            old_json: String::from("3"),
            new_json: String::from("4"),
        }
    );
    assert_ne!(diff.old_sha256, diff.new_sha256);
    assert!(
        diff.render_text()
            .contains("~ /mode/Pair/1: 3 -> 4\n1 change\n")
    );
    assert!(diff.to_json().starts_with("{\"identical\":false,"));
}

#[test]
fn json_schema_describes_output_and_input() {
    let program = program();
    let ty = export_output_type(&program, "with_env").unwrap();
    let schema = json_schema_for_type(&program, &ty, Some("app.with_env"));
    assert!(schema.starts_with(
        "{\n  \"$schema\": \"https://json-schema.org/draft/2020-12/schema\",\n  \"title\": \"app.with_env\",\n  \"$ref\": \"#/$defs/Config\",\n"
    ), "{schema}");
    for needle in [
        "\"Config\": {\n      \"type\": \"object\",",
        "\"required\": [\n        \"name\",",
        "\"additionalProperties\": false",
        "\"tls\": {\n          \"type\": [\n            \"boolean\",\n            \"null\"\n          ]",
        "\"enum\": [\n            \"Fast\",\n            \"Safe\"\n          ]",
        "\"prefixItems\": [",
        "\"propertyNames\": {\n            \"pattern\": \"^(0|-?[1-9][0-9]*)$\"",
    ] {
        assert!(schema.contains(needle), "missing {needle:?} in\n{schema}");
    }
    // `note` is optional and not required.
    assert!(!schema.contains("\"note\"\n"), "{schema}");

    let (_, func) = program.find_export("with_env").unwrap();
    let params: Vec<(String, TypeRef)> = ["env", "replicas"]
        .iter()
        .map(|s| (*s).to_owned())
        .zip(func.sig.params.iter().cloned())
        .collect();
    let input = json_schema_for_params(&program, &params, None);
    assert!(
        input.contains("\"env\": {\n      \"type\": \"string\"\n    }"),
        "{input}"
    );
    assert!(
        input.contains("\"required\": [\n    \"env\",\n    \"replicas\"\n  ]"),
        "{input}"
    );
    assert!(!input.contains("$defs"));
}

#[test]
fn formats_parse_by_name() {
    for format in ConfigFormat::ALL {
        assert_eq!(ConfigFormat::from_name(format.as_str()), Some(format));
    }
    assert_eq!(ConfigFormat::from_name("yml"), Some(ConfigFormat::Yaml));
    assert_eq!(ConfigFormat::from_name("xml"), None);
    assert_eq!(ConfigFormat::Kdl.comment_prefix(), Some("//"));
    assert_eq!(ConfigFormat::Json.comment_prefix(), None);
}

#[test]
fn cache_envelope_round_trips_compiled_programs() {
    let mut set = sources(CONFIG);
    let fp = source_fingerprint(&set, "app");
    let program = program();
    let bytes = CacheEnvelope::encode(&program, fp);
    let loaded = CacheEnvelope::decode(&bytes, fp).unwrap();
    assert_eq!(encode(&loaded), encode(&program));
    let envelope = CacheEnvelope::parse(&bytes).unwrap();
    assert_eq!(envelope.fingerprint, fp);
    assert_eq!(envelope.image, encode(&program));

    // Adding an interface module changes the fingerprint even if the root is unchanged.
    set.add("zdeck", ZDECK).unwrap();
    let changed = source_fingerprint(&set, "app");
    assert_ne!(changed, fp);
    assert_eq!(
        CacheEnvelope::decode(&bytes, changed).err(),
        Some(CacheError::Stale)
    );

    // Module order does not matter.
    let mut reordered = SourceSet::new();
    reordered.add("zdeck", ZDECK).unwrap();
    reordered.add("app", CONFIG).unwrap();
    assert_eq!(source_fingerprint(&reordered, "app"), changed);
}

#[test]
fn compact_json_sorts_unsorted_host_maps_and_preserves_escaped_strings() {
    use morrow::{MapKey, MapKeyType};
    let p = program();
    let ty = TypeRef::Map(MapKeyType::Int, Box::new(TypeRef::String));
    let val = HostValue::Map(
        [10, -5, 2]
            .into_iter()
            .map(|n| (MapKey::Int(n), HostValue::String(format!("λ\n\"{n}"))))
            .collect(),
    );
    let json = value_to_typed_json(&p, &ty, &val).unwrap();
    assert_eq!(json, r#"{"-5":"λ\n\"-5","2":"λ\n\"2","10":"λ\n\"10"}"#);
    let pretty = format_value(&p, &ty, &val, ConfigFormat::JsonPretty).unwrap();
    assert!(diff_json(&json, &pretty).unwrap().is_empty());
}

#[test]
fn diff_interleaves_changes_in_byte_order_before_pointer_escaping() {
    let a = r#"{"z":0,"x":{"unchanged":1},"~":2,"/":[1,2],"β":5}"#;
    let b = r#"{"β":4,"/":[1,3],"a":2,"x":{"unchanged":1},"~":null}"#;
    let diff = diff_json(a, b).unwrap();
    let paths: Vec<_> = diff.entries.iter().map(|e| e.pointer.as_str()).collect();
    assert_eq!(paths, ["/~1/1", "/a", "/z", "/~0", "/β"]);
}

#[test]
fn legacy_fields_cannot_come_from_neighboring_objects() {
    let p = morrow::compile_single(
        "app",
        r"
record Row { a: Option<String>, b: Option<Int> }
record Required { a: Int }
pub pure fn rows(xs: List<Row>) -> List<Row> { xs }
pub pure fn required(xs: List<Required>) -> List<Required> { xs }
",
    )
    .unwrap();
    let ty = export_output_type(&p, "rows").unwrap();
    let rows = parse_typed_json_arg(&p, &ty, r#"[{},{"a":"\u03bb"},{"b":99}]"#).unwrap();
    assert_eq!(
        value_to_typed_json(&p, &ty, &rows).unwrap(),
        r#"[{"a":null,"b":null},{"a":"λ","b":null},{"a":null,"b":99}]"#
    );
    let ty = export_output_type(&p, "required").unwrap();
    assert!(parse_typed_json_arg(&p, &ty, r#"[{},{"a":42}]"#).is_err());
}
