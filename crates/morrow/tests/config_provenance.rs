//! Element-level input history and layer interventions for strict configuration.
#![cfg(feature = "strict-config")]
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use morrow::{
    ConfigError, Limits, SourceSet,
    config::{ComposeErrorKind, ComposeOptions, ConfigLayer, ConfigProgram},
};

const ELEMENTS: &str = r#"
pub record Host {
    name: String,
    port: Int = 80,
}
pub record Tls {
    cert: String,
    strict: Bool = true,
}
pub enum Mode { Off, On(Int), Pair(Int, String) }
pub record App {
    hosts: List<Host> = [Host(name: "seed")],
    env: Map<String, String> = ["HOME": "/root"],
    ports: Map<Int, Int> = [:],
    tls: Option<Tls> = None,
    mode: Mode = Mode::Off,
    level: Int = 1,
}
pub pure fn main(app: App) -> App { app }
"#;

const PLAN: &str = r#"
type Port = Int where self >= 1 && self <= 65535
pub record Web {
    host: String = "localhost",
    port: Port = 8080,
}
pub record Opts {
    name: String,
    web: Web,
    replicas: Int = 1,
    extra: List<String> = [],
}
pub record Plan {
    url: String,
    replicas: Int,
    firewall: List<Int>,
    tags: List<String>,
}
pub fn main(opts: Opts) -> Result<Plan, String> {
    if opts.replicas > 10 {
        return Err("at most 10 replicas")
    }
    Ok(Plan(
        url: f"http://{opts.web.host}:{opts.web.port}",
        replicas: opts.replicas,
        firewall: [22, opts.web.port],
        tags: opts.extra,
    ))
}
pub extern fn load() -> Int
pub fn impure(opts: Opts) -> Int { load() }
"#;

fn compile(source: &str) -> ConfigProgram {
    let mut sources = SourceSet::new();
    sources
        .add_with_origin("app", source, "project/app.mr")
        .unwrap();
    ConfigProgram::compile(&sources, "app", &morrow::CompileOptions::default()).unwrap()
}

const fn layer<'a>(name: &'a str, json: &'a str) -> ConfigLayer<'a> {
    ConfigLayer { name, json }
}

fn explain(p: &ConfigProgram, layers: &[ConfigLayer<'_>], path: &str) -> (String, String) {
    let input = p
        .compose("main", layers, ComposeOptions::default().explain(path))
        .unwrap();
    let h = input.explanation.unwrap();
    (h.to_json(), h.to_string())
}

/// `(kind, source, layer, value)` per event, read back from the versioned JSON.
fn kinds(json: &str) -> Vec<String> {
    json.split("{\"kind\":\"")
        .skip(1)
        .map(|e| e.split('"').next().unwrap().to_owned())
        .collect()
}

#[test]
fn list_index_history_records_fill_clear_set_and_removal() {
    let p = compile(ELEMENTS);
    let base = layer(
        "base",
        r#"{"app":{"hosts":[{"name":"a","port":8000},{"name":"b"}]}}"#,
    );
    let none = layer("none", r#"{"app":{"hosts":[]}}"#);
    let again = layer(
        "again",
        r#"{"app":{"hosts":[{"name":"x"},{"name":"y","port":9}]}}"#,
    );
    let trim = layer("trim", r#"{"app":{"hosts":[{"name":"a"}]}}"#);
    let (json, text) = explain(&p, &[base, none, again, trim], "app.hosts[1].port");
    assert_eq!(
        kinds(&json),
        ["absent", "default", "clear", "set", "remove"],
        "{json}"
    );
    assert!(json.starts_with(
        r#"{"format":"morrow-config-explanation","version":2,"path":"app.hosts[1].port","present":false,"events":["#
    ));
    // The filled port names the field default and the layer whose element it belongs to.
    assert!(
        json.contains(
            r#"{"kind":"default","source":"project/app.mr:4:17","layer":"base","value":80}"#
        ),
        "{json}"
    );
    assert!(json.contains(r#"{"kind":"set","source":"again","value":9}"#));
    assert!(json.contains(r#"{"kind":"clear","source":"none"}"#));
    assert!(json.contains(r#"{"kind":"remove","source":"trim"}"#));
    assert!(text.starts_with("app.hosts[1].port is absent\n"), "{text}");
    assert!(
        text.contains("  80  default  project/app.mr:4:17  via base\n"),
        "{text}"
    );
    assert!(text.contains("  (absent)  remove  trim\n"), "{text}");

    let (json, text) = explain(&p, &[base], "app.hosts[0]");
    assert_eq!(kinds(&json), ["default", "set"], "{json}");
    assert!(
        json.contains(r#""value":{"name":"seed","port":80}"#),
        "{json}"
    );
    assert!(
        text.starts_with(r#"app.hosts[0] = {"name":"a","port":8000}"#),
        "{text}"
    );

    // The seed host comes from the list default, so its field points at that default.
    let (json, _) = explain(&p, &[base], "app.hosts[0].name");
    assert!(
        json.contains(r#"{"kind":"default","source":"project/app.mr:12:25","value":"seed"}"#),
        "{json}"
    );
}

#[test]
fn map_entries_follow_plain_quoted_and_integer_keys() {
    let p = compile(ELEMENTS);
    let set = layer(
        "set",
        r#"{"app":{"env":{"HOME":"/home/a","a.b":"x"},"ports":{"8080":1,"-9223372036854775808":2}}}"#,
    );
    let drop = layer("drop", r#"{"app":{"env":{"a.b":"y"}}}"#);
    let empty = layer("empty", r#"{"app":{"env":{}}}"#);

    let (json, _) = explain(&p, &[set, drop, empty], "app.env.HOME");
    assert_eq!(
        kinds(&json),
        ["default", "set", "remove", "absent"],
        "{json}"
    );
    assert!(json.contains(r#""value":"/root""#) && json.contains(r#""value":"/home/a""#));

    let (json, _) = explain(&p, &[set, drop, empty], r#"app.env["a.b"]"#);
    assert_eq!(kinds(&json), ["absent", "set", "set", "clear"], "{json}");

    let (json, text) = explain(&p, &[set], "app.ports[8080]");
    assert_eq!(kinds(&json), ["absent", "set"], "{json}");
    assert!(text.starts_with("app.ports[8080] = 1\n"), "{text}");
    let (_, signed) = explain(&p, &[set], "app.ports[-9223372036854775808]");
    assert!(signed.starts_with("app.ports[-9223372036854775808] = 2\n"));
    let (dotted, _) = explain(&p, &[set], "app.ports.8080");
    assert_eq!(kinds(&dotted), kinds(&json));

    let (json, _) = explain(&p, &[set], "app.env.MISSING");
    assert!(json.contains(r#""present":false"#), "{json}");
    assert_eq!(kinds(&json), ["absent", "absent"]);
}

#[test]
fn option_and_variant_payloads_are_observable() {
    let p = compile(ELEMENTS);
    let on = layer(
        "on",
        r#"{"app":{"tls":{"cert":"c"},"mode":{"Pair":[3,"x"]}}}"#,
    );
    let off = layer("off", r#"{"app":{"tls":null,"mode":"Off"}}"#);

    let (json, _) = explain(&p, &[on, off], "app.tls.strict");
    assert_eq!(kinds(&json), ["absent", "default", "clear"], "{json}");
    assert!(json.contains(r#""layer":"on","value":true"#), "{json}");

    let (json, _) = explain(&p, &[on], "app.tls.cert");
    assert_eq!(kinds(&json), ["absent", "set"], "{json}");

    let (json, _) = explain(&p, &[on, off], "app.mode.Pair[1]");
    assert_eq!(kinds(&json), ["absent", "set", "remove"], "{json}");
    assert!(json.contains(r#""value":"x""#));

    let (json, _) = explain(&p, &[on], "app.mode.On");
    assert_eq!(kinds(&json), ["absent", "absent"], "{json}");
}

#[test]
fn malformed_or_impossible_element_paths_are_rejected() {
    let p = compile(ELEMENTS);
    let base = layer("base", r#"{"app":{}}"#);
    for (path, needle) in [
        ("app.hosts[0].prot", "did you mean `app.hosts[0].port`?"),
        ("app.hosts[01]", "expected `[index]`"),
        ("app.hosts.first", "expected `[index]`"),
        ("app.ports.x", "not a canonical Int"),
        ("app.mode.Off", "variant has no payload"),
        ("app.mode.Paired[0]", "did you mean `app.mode.Pair`?"),
        ("app.mode.Pair", "expected `[index]` of a payload value"),
        ("app.level[0]", "has no fields or entries"),
        (r#"app.env["open"#, "expected `.key`"),
    ] {
        let err = p
            .compose("main", &[base], ComposeOptions::default().explain(path))
            .unwrap_err();
        assert_eq!(err.kind, ComposeErrorKind::Unobserved, "{path}: {err}");
        assert_eq!(err.path.as_deref(), Some(path));
        assert!(err.to_string().contains(needle), "{path}: {err}");
    }
}

#[test]
fn record_leaf_reports_keep_version_one_and_observation_changes_no_arguments() {
    let p = compile(ELEMENTS);
    let base = layer("base", r#"{"app":{"level":2,"hosts":[{"name":"a"}]}}"#);
    let (json, text) = explain(&p, &[base], "app.level");
    assert_eq!(
        json,
        r#"{"format":"morrow-config-explanation","version":1,"path":"app.level","events":[{"kind":"default","source":"project/app.mr:17:18","value":1},{"kind":"set","source":"base","value":2}]}"#
    );
    assert_eq!(
        text,
        "app.level = 2\n  1  default  project/app.mr:17:18\n  2  set  base\n"
    );
    let plain = p
        .compose("main", &[base], ComposeOptions::default())
        .unwrap();
    for path in [
        "app.level",
        "app.hosts[0].port",
        "app.env.HOME",
        "app.tls.cert",
    ] {
        let observed = p
            .compose("main", &[base], ComposeOptions::default().explain(path))
            .unwrap();
        assert_eq!(observed.args, plain.args, "{path}");
        let h = observed.explanation.unwrap();
        assert_eq!(h.path(), path);
        assert_eq!(h.version(), if path == "app.level" { 1 } else { 2 });
    }
}

#[test]
fn element_history_is_bounded_by_the_label_and_value_budget() {
    let p = compile(ELEMENTS);
    let big = "h".repeat(40_000);
    let json = format!(r#"{{"app":{{"hosts":[{{"name":"{big}"}}]}}}}"#);
    let one = layer("one", &json);
    let two = layer("two", &json);
    assert!(
        p.compose(
            "main",
            &[one],
            ComposeOptions::default().explain("app.hosts[0].name")
        )
        .is_ok()
    );
    let err = p
        .compose(
            "main",
            &[one, two],
            ComposeOptions::default().explain("app.hosts[0].name"),
        )
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::Limit, "{err}");
    // Only the observed entry is charged, not its siblings.
    assert!(
        p.compose(
            "main",
            &[one, two],
            ComposeOptions::default().explain("app.hosts[0].port")
        )
        .is_ok()
    );
}

const BASE: &str = r#"{"opts":{"name":"svc","web":{}}}"#;
const PROD: &str = r#"{"opts":{"web":{"port":9090},"replicas":3}}"#;

#[test]
fn layer_effect_diffs_validated_plans_under_the_same_limits() {
    let p = compile(PLAN);
    let layers = [layer("base", BASE), layer("prod", PROD)];
    let limits = Limits::default();
    let effect = p
        .explain_layer("main", &layers, "prod", ComposeOptions::default(), limits)
        .unwrap();
    assert!(effect.is_available() && effect.with_layer_validated());
    assert_eq!(effect.layer(), "prod");
    let outputs = effect.output_diff().unwrap();
    let pointers: Vec<&str> = outputs.entries.iter().map(|e| e.pointer.as_str()).collect();
    assert_eq!(pointers, ["/firewall/1", "/replicas", "/url"]);
    let inputs = effect.input_diff().unwrap();
    let pointers: Vec<&str> = inputs.entries.iter().map(|e| e.pointer.as_str()).collect();
    assert_eq!(pointers, ["/opts/replicas", "/opts/web/port"]);

    let json = effect.to_json();
    assert!(json.starts_with(
        r#"{"format":"morrow-config-layer-effect","version":1,"export":"main","layer":"prod","limits":{"fuel":"#
    ));
    assert_eq!(json.matches(r#""status":"validated""#).count(), 2, "{json}");
    assert!(json.contains(r#"{"op":"replace","path":"/url","old_value":"http://localhost:8080","value":"http://localhost:9090"}"#));
    assert!(json.contains(r#""available":true"#));
    let text = effect.to_string();
    assert!(text.contains("  ~ /firewall/1: 8080 -> 9090\n"), "{text}");
    assert!(text.contains("for each plan"), "{text}");

    // The same snapshot and limits give the same report.
    let again = p
        .explain_layer("main", &layers, "prod", ComposeOptions::default(), limits)
        .unwrap();
    assert_eq!(again.to_json(), json);

    // A layer equal to the defaults changes nothing.
    let same = [
        layer("base", BASE),
        layer("same", r#"{"opts":{"replicas":1}}"#),
    ];
    let effect = p
        .explain_layer("main", &same, "same", ComposeOptions::default(), limits)
        .unwrap();
    assert!(effect.output_diff().unwrap().is_empty());
    assert!(effect.input_diff().unwrap().is_empty());
    assert!(effect.to_string().contains("no differences"));
}

#[test]
fn layer_effect_is_unavailable_when_a_plan_cannot_be_validated() {
    let p = compile(PLAN);
    let limits = Limits::default();
    let options = ComposeOptions::default();
    let layers = [layer("base", BASE), layer("prod", PROD)];

    // Without the base layer the required name is missing.
    let effect = p
        .explain_layer("main", &layers, "base", options, limits)
        .unwrap();
    assert!(!effect.is_available() && effect.with_layer_validated());
    assert!(effect.output_diff().is_none() && effect.input_diff().is_none());
    let json = effect.to_json();
    assert!(
        json.contains(r#""without":{"status":"unavailable","stage":"compose","kind":"missing_value","path":"opts.name""#),
        "{json}"
    );
    assert!(json.ends_with(r#""available":false,"inputs":null,"outputs":null}"#));
    let text = effect.to_string();
    assert!(
        text.contains("without layer: unavailable: composition failed"),
        "{text}"
    );
    assert!(text.contains("comparison unavailable"), "{text}");

    // A contract failure with the layer is reported, not compared.
    let bad = [
        layer("base", BASE),
        layer("bad", r#"{"opts":{"replicas":11}}"#),
    ];
    let effect = p
        .explain_layer("main", &bad, "bad", options, limits)
        .unwrap();
    assert!(!effect.is_available() && !effect.with_layer_validated());
    assert!(matches!(
        effect.with_layer_error(),
        Some(ConfigError::Domain(m)) if m == "at most 10 replicas"
    ));
    assert!(
        effect
            .to_json()
            .contains(r#""stage":"evaluate","kind":"domain""#)
    );

    // An out-of-range refinement fails composition with the layer.
    let low = [
        layer("base", BASE),
        layer("low", r#"{"opts":{"web":{"port":0}}}"#),
    ];
    let effect = p
        .explain_layer("main", &low, "low", options, limits)
        .unwrap();
    assert_eq!(
        effect.with_layer_compose_error().map(|e| e.kind),
        Some(ComposeErrorKind::OutOfRange)
    );

    // Both plans run under the same small budget and both trap.
    let tiny = Limits {
        fuel: 3,
        ..Limits::default()
    };
    let effect = p
        .explain_layer("main", &layers, "prod", options, tiny)
        .unwrap();
    assert!(matches!(
        effect.with_layer_error(),
        Some(ConfigError::Trap(_))
    ));
    assert_eq!(effect.to_json().matches(r#""kind":"trap""#).count(), 2);
    assert!(effect.to_json().contains(r#""limits":{"fuel":3,"#));
}

#[test]
fn layer_effect_rejects_requests_that_cannot_be_compared() {
    let p = compile(PLAN);
    let limits = Limits::default();
    let options = ComposeOptions::default();
    let layers = [layer("base", BASE), layer("prod", PROD)];
    let err = p
        .explain_layer("main", &layers, "dev", options, limits)
        .unwrap_err();
    assert!(
        err.to_string().contains("no supplied layer is named `dev`"),
        "{err}"
    );
    let twice = [layer("base", BASE), layer("base", BASE)];
    assert!(
        p.explain_layer("main", &twice, "base", options, limits)
            .unwrap_err()
            .to_string()
            .contains("must be unique")
    );
    let err = p
        .explain_layer("impure", &layers, "prod", options, limits)
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::Export, "{err}");
    let err = p
        .explain_layer("nope", &layers, "prod", options, limits)
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::Export, "{err}");
    // An explanation path in the options is ignored rather than required.
    assert!(
        p.explain_layer("main", &layers, "prod", options.explain("opts.zzz"), limits)
            .is_ok()
    );
}

#[test]
fn layer_effect_diffs_are_bounded() {
    let p = compile(PLAN);
    let item = format!("\"{}\"", "t".repeat(4000));
    let extra = format!(
        r#"{{"opts":{{"extra":[{}]}}}}"#,
        vec![item.as_str(); 300].join(",")
    );
    let layers = [layer("base", BASE), layer("tags", &extra)];
    let limits = Limits {
        memory_bytes: 64 << 20,
        ..Limits::default()
    };
    let effect = p
        .explain_layer("main", &layers, "tags", ComposeOptions::default(), limits)
        .unwrap();
    let kept = effect.output_diff().unwrap().entries.len();
    assert!(kept > 200 && kept < 300, "{kept}");
    let json = effect.to_json();
    assert!(
        json.contains(&format!(r#","omitted":{}}}"#, 300 - kept)),
        "omitted"
    );
    assert!(effect.to_string().contains("more changes omitted"));
}

#[test]
fn an_omitted_first_change_is_never_identical() {
    let p = compile("pub fn main(name:String) -> String { name }");
    let huge = format!(r#"{{"name":"{}"}}"#, "x".repeat(1 << 20));
    let layers = [layer("base", r#"{"name":"old"}"#), layer("new", &huge)];
    let effect = p
        .explain_layer(
            "main",
            &layers,
            "new",
            ComposeOptions::default(),
            Limits {
                memory_bytes: 64 << 20,
                fuel: 10_000_000,
                ..Limits::default()
            },
        )
        .unwrap();
    assert_eq!(effect.omitted_changes(), (1, 1));
    assert_eq!(effect.to_json().matches(r#""identical":false"#).count(), 2);
}
