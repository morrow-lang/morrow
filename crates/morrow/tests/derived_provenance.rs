//! Bounded, evidence-based explanations of derived output JSON Pointers.
#![cfg(feature = "strict-config")]
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use morrow::{
    ConfigError, Limits, SourceSet,
    config::{ComposeErrorKind, ComposeOptions, ConfigLayer, ConfigProgram},
};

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
    tls: Bool = false,
    extra: List<String> = [],
}
pub record Plan {
    service_id: String,
    url: String,
    replicas: Int,
    timeout: Int = 30,
    firewall: List<Int>,
    tags: List<String>,
}
pub fn main(opts: Opts) -> Result<Plan, String> {
    if opts.replicas > 10 {
        return Err("at most 10 replicas")
    }
    if opts.replicas < 1 {
        return Err("at least 1 replica")
    }
    let scheme = if opts.tls { "https" } else { "http" }
    Ok(Plan(
        service_id: f"{opts.name}-v1",
        url: f"{scheme}://{opts.web.host}:{opts.web.port}",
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

const BASE: &str = r#"{"opts":{"name":"svc","web":{}}}"#;
const PROD: &str = r#"{"opts":{"web":{"port":9090},"replicas":3,"tls":true}}"#;

#[test]
fn separates_individual_inputs_within_one_layer_and_reports_origins_and_spans() {
    let p = compile(PLAN);
    let layers = [layer("base", BASE), layer("prod", PROD)];
    let limits = Limits::default();

    // `prod` changed port, replicas, and tls together; explaining `/url` must pinpoint
    // `opts.web.port` (revert), `opts.tls` (revert), and `opts.web.host` (default probe),
    // while keeping `opts.replicas` and `opts.name` unchanged.
    let exp = p
        .explain_output("main", &layers, "/url", ComposeOptions::default(), limits)
        .unwrap();
    assert!(exp.baseline_validated());
    assert!(exp.target_present());
    assert_eq!(exp.observed_value(), Some("\"https://localhost:9090\""));
    assert!(exp.is_complete());

    let sensitive: Vec<&str> = exp.sensitive_inputs().map(|e| e.path.as_str()).collect();
    assert_eq!(sensitive, ["opts.tls", "opts.web.host", "opts.web.port"]);

    // `opts.web.port`: came from layer `prod`, reverted to declared default `8080` with span.
    let port = exp
        .input_effects()
        .iter()
        .find(|e| e.path == "opts.web.port")
        .unwrap();
    assert_eq!(port.origin.kind.as_str(), "layer");
    assert_eq!(port.origin.source, "prod");
    assert_eq!(port.observed_input.as_deref(), Some("9090"));
    assert_eq!(port.intervention.as_str(), "revert_to_default");
    assert_eq!(port.counterfactual_input.as_deref(), Some("8080"));
    assert!(
        port.counterfactual_site
            .as_ref()
            .is_some_and(|s| s.source == "project/app.mr" && s.line == 5)
    );

    // `opts.web.host`: came from declared default `"localhost"` (line 4), probed synthetically.
    let host = exp
        .input_effects()
        .iter()
        .find(|e| e.path == "opts.web.host")
        .unwrap();
    assert_eq!(host.origin.kind.as_str(), "default");
    assert!(
        host.origin
            .site
            .as_ref()
            .is_some_and(|s| s.source == "project/app.mr" && s.line == 4)
    );
    assert_eq!(host.intervention.as_str(), "synthetic_probe");

    // `opts.replicas`: changed by `prod`, but reverting it alone does NOT change `/url`.
    let replicas = exp
        .input_effects()
        .iter()
        .find(|e| e.path == "opts.replicas")
        .unwrap();
    assert!(format!("{:?}", replicas.outcome).starts_with("Unchanged"));

    // Sidecar tracing (when `debug` feature is enabled): observes constructor site and
    // the `if opts.tls` branch that flipped when reverting `opts.tls`.
    #[cfg(feature = "debug")]
    {
        let ctor = exp.output_construction().unwrap();
        assert_eq!(ctor.record_name, "Plan");
        assert_eq!(ctor.field_name.as_deref(), Some("url"));
        assert!(!ctor.omitted_default);
        assert!(
            ctor.constructor_site
                .as_ref()
                .is_some_and(|s| s.source == "project/app.mr")
        );

        let tls = exp
            .input_effects()
            .iter()
            .find(|e| e.path == "opts.tls")
            .unwrap();
        assert!(
            !tls.changed_branches.is_empty(),
            "reverting opts.tls must observe the flipped `if opts.tls` branch"
        );
        assert_eq!(tls.changed_branches[0].kind.as_str(), "if");
        assert_eq!(tls.changed_branches[0].site.source, "project/app.mr");
    }

    // JSON report format, version, determinism, and scope statement.
    let json = exp.to_json();
    assert!(json.starts_with(
        r#"{"format":"morrow-config-output-explanation","version":1,"export":"main","pointer":"/url","#
    ));
    assert!(json.contains(r#""counterfactual_output":"https://localhost:8080""#));
    assert!(json.contains(r#""counterfactual_output":"http://localhost:9090""#));
    assert!(json.contains("tested inputs"));
    let again = p
        .explain_output("main", &layers, "/url", ComposeOptions::default(), limits)
        .unwrap();
    assert_eq!(again.to_json(), json);

    // Human-readable output includes origins, counterfactuals, bounds, and scope.
    let text = exp.to_string();
    assert!(text.contains("output `/url` of `main`"), "{text}");
    assert!(text.contains("opts.web.port (layer prod) = 9090"), "{text}");
    assert!(
        text.contains("=> output: \"https://localhost:9090\" -> \"https://localhost:8080\""),
        "{text}"
    );
    assert!(text.contains("scope:"), "{text}");
}

#[test]
fn traces_required_field_empty_default_list_and_omitted_output_default() {
    let p = compile(PLAN);
    let layers = [layer("base", BASE), layer("prod", PROD)];
    let limits = Limits::default();

    // Required field `opts.name` has no default; synthetic probe still traces `/service_id`.
    let sid = p
        .explain_output(
            "main",
            &layers,
            "/service_id",
            ComposeOptions::default(),
            limits,
        )
        .unwrap();
    let sensitive: Vec<&str> = sid.sensitive_inputs().map(|e| e.path.as_str()).collect();
    assert_eq!(sensitive, ["opts.name"]);
    assert_eq!(sid.observed_value(), Some("\"svc-v1\""));

    // Empty default `opts.extra: List<String> = []` is probed with a synthetic element.
    let tags = p
        .explain_output("main", &layers, "/tags", ComposeOptions::default(), limits)
        .unwrap();
    let sensitive: Vec<&str> = tags.sensitive_inputs().map(|e| e.path.as_str()).collect();
    assert_eq!(sensitive, ["opts.extra"]);

    // `/timeout` was omitted at `Plan(...)`: no input changes it, and sidecar provenance
    // identifies the omitted output default declaration + constructor site.
    let timeout = p
        .explain_output(
            "main",
            &layers,
            "/timeout",
            ComposeOptions::default(),
            limits,
        )
        .unwrap();
    assert_eq!(timeout.observed_value(), Some("30"));
    assert_eq!(timeout.sensitive_inputs().count(), 0);
    #[cfg(feature = "debug")]
    {
        let ctor = timeout.output_construction().unwrap();
        assert_eq!(ctor.record_name, "Plan");
        assert_eq!(ctor.field_name.as_deref(), Some("timeout"));
        assert!(ctor.omitted_default);
        assert!(
            ctor.default_site
                .as_ref()
                .is_some_and(|s| s.source == "project/app.mr" && s.line == 18)
        );
        assert!(ctor.constructor_site.is_some());
        assert!(
            timeout
                .to_string()
                .contains("omitted default at project/app.mr:18")
        );
    }
}

#[test]
fn reverts_to_earlier_layer_and_handles_equal_overrides() {
    let p = compile(PLAN);
    let layers = [
        layer("base", r#"{"opts":{"name":"svc","web":{"port":8000}}}"#),
        layer("staging", r#"{"opts":{"web":{"port":9090}}}"#),
        layer("prod", r#"{"opts":{"web":{"port":9090}}}"#),
    ];
    let exp = p
        .explain_output(
            "main",
            &layers,
            "/firewall/1",
            ComposeOptions::default(),
            Limits::default(),
        )
        .unwrap();
    assert_eq!(exp.observed_value(), Some("9090"));
    let port = exp
        .input_effects()
        .iter()
        .find(|e| e.path == "opts.web.port")
        .unwrap();
    // Winning layer is `prod`, staging wrote the same `9090`, so revert steps back to `base` (`8000`).
    assert_eq!(port.origin.source, "prod");
    assert_eq!(port.intervention.as_str(), "revert_to_layer");
    assert_eq!(port.counterfactual_source.as_deref(), Some("base"));
    assert_eq!(port.counterfactual_input.as_deref(), Some("8000"));
    assert!(exp.to_json().contains(r#""counterfactual_output":8000"#));
}

#[test]
#[allow(clippy::too_many_lines)]
fn traces_collection_elements_absent_outputs_and_escaped_json_pointers() {
    let src = r#"
pub record Host {
    name: String,
    port: Int = 80,
}
pub record Tls {
    cert: String,
    strict: Bool = true,
}
pub enum Mode { Off, Pair(Int, String) }
pub record Opts {
    hosts: List<Host> = [],
    env: Map<String, String> = [:],
    tls: Option<Tls> = None,
    mode: Mode = Mode::Off,
}
pub record Out {
    firewall: List<Int>,
    labels: Map<String, String>,
    strict_tls: Bool,
    mode_tag: String,
}
pub fn main(opts: Opts) -> Out {
    let mut fw = [22]
    for h in opts.hosts {
        fw = fw.concat([h.port])
    }
    let home = opts.env.get("HOME").unwrap_or("/none")
    let strict_tls = match opts.tls {
        Some(t) => t.strict,
        None => false,
    }
    let mode_tag = match opts.mode {
        Mode::Off => "off",
        Mode::Pair(_, label) => label,
    }
    Out(
        firewall: fw,
        labels: ["app/home~dir": home],
        strict_tls: strict_tls,
        mode_tag: mode_tag,
    )
}
"#;
    let p = compile(src);
    let base = layer(
        "base",
        r#"{"opts":{"hosts":[{"name":"a"},{"name":"b","port":8443}],"env":{"HOME":"/srv"}}}"#,
    );
    let prod = layer(
        "prod",
        r#"{"opts":{"hosts":[{"name":"a","port":443}],"tls":{"cert":"c"},"mode":{"Pair":[7,"canary"]}}}"#,
    );
    let limits = Limits::default();

    // Inner record field inside a list: pinpoints `opts.hosts[0].port`, NOT `opts.hosts[0].name`.
    let fw1 = p
        .explain_output(
            "main",
            &[base, prod],
            "/firewall/1",
            ComposeOptions::default(),
            limits,
        )
        .unwrap();
    assert_eq!(fw1.observed_value(), Some("443"));
    let sensitive: Vec<&str> = fw1.sensitive_inputs().map(|e| e.path.as_str()).collect();
    assert!(sensitive.contains(&"opts.hosts[0].port"), "{sensitive:?}");
    assert!(!sensitive.contains(&"opts.hosts[0].name"), "{sensitive:?}");

    // Absent output pointer `/firewall/2`: prod dropped host 1; reverting `opts.hosts` makes
    // `/firewall/2` reappear as `8443`!
    let fw2 = p
        .explain_output(
            "main",
            &[base, prod],
            "/firewall/2",
            ComposeOptions::default(),
            limits,
        )
        .unwrap();
    assert!(!fw2.target_present());
    assert!(fw2.observed_value().is_none());
    let hosts = fw2
        .sensitive_inputs()
        .find(|e| e.path == "opts.hosts")
        .unwrap();
    assert_eq!(hosts.intervention.as_str(), "revert_to_layer");
    assert!(
        fw2.to_json()
            .contains(r#""counterfactual_present":true,"counterfactual_output":8443"#)
    );

    // RFC 6901 escaped pointer `/labels/app~1home~0dir` -> traces `opts.env.HOME`.
    let escaped = p
        .explain_output(
            "main",
            &[base, prod],
            "/labels/app~1home~0dir",
            ComposeOptions::default(),
            limits,
        )
        .unwrap();
    assert_eq!(escaped.observed_value(), Some("\"/srv\""));
    let sensitive: Vec<&str> = escaped
        .sensitive_inputs()
        .map(|e| e.path.as_str())
        .collect();
    assert!(sensitive.contains(&"opts.env.HOME"), "{sensitive:?}");

    // Option inner field filled from default (`via_layer == Some("prod")`).
    let tls = p
        .explain_output(
            "main",
            &[base, prod],
            "/strict_tls",
            ComposeOptions::default(),
            limits,
        )
        .unwrap();
    let strict = tls
        .sensitive_inputs()
        .find(|e| e.path == "opts.tls.strict")
        .unwrap();
    assert_eq!(strict.origin.kind.as_str(), "default");
    assert_eq!(strict.origin.via_layer.as_deref(), Some("prod"));

    // Multi-payload enum inner leaf: pinpoints `opts.mode.Pair[1]` (not `opts.mode.Pair[0]`).
    let mode = p
        .explain_output(
            "main",
            &[base, prod],
            "/mode_tag",
            ComposeOptions::default(),
            limits,
        )
        .unwrap();
    let sensitive: Vec<&str> = mode.sensitive_inputs().map(|e| e.path.as_str()).collect();
    assert!(sensitive.contains(&"opts.mode.Pair[1]"), "{sensitive:?}");
    assert!(!sensitive.contains(&"opts.mode.Pair[0]"), "{sensitive:?}");

    // Root pointer `""` works too.
    let root = p
        .explain_output("main", &[base, prod], "", ComposeOptions::default(), limits)
        .unwrap();
    assert!(root.target_present());
    assert!(root.observed_value().is_some());
    assert!(root.to_string().contains("output `(root)` of `main`"));
}

#[test]
fn coupled_contract_and_masking_are_reported_honestly() {
    let coupled = r#"
pub record Split {
    canary: Int = 0,
    stable: Int = 100,
}
pub record Out {
    canary: Int,
}
pub fn main(split: Split) -> Result<Out, String> {
    if split.canary + split.stable != 100 {
        return Err("percentages must sum to 100")
    }
    Ok(Out(canary: split.canary))
}
"#;
    let p = compile(coupled);
    let layers = [
        layer("base", r#"{"split":{}}"#),
        layer("prod", r#"{"split":{"canary":20,"stable":80}}"#),
    ];
    let exp = p
        .explain_output(
            "main",
            &layers,
            "/canary",
            ComposeOptions::default(),
            Limits::default(),
        )
        .unwrap();
    // Neither single-field revert can satisfy `canary + stable == 100`: both are inconclusive.
    assert_eq!(exp.sensitive_inputs().count(), 0);
    let unavail: Vec<&str> = exp.unavailable_inputs().map(|e| e.path.as_str()).collect();
    assert_eq!(unavail, ["split.canary", "split.stable"]);
    // Layer-removal counterfactual reverts both fields together and detects the change!
    let sensitive_layers: Vec<&str> = exp.sensitive_layers().map(|l| l.layer.as_str()).collect();
    assert_eq!(sensitive_layers, ["prod"]);
    assert!(
        exp.to_string()
            .contains("inconclusive counterfactuals (failed validation)")
    );

    // Masking: `max(a, b)` with both `a = 5, b = 5` overriding default `1`.
    // Reverting either field alone leaves `max` at `5`; removing the layer moves it to `1`.
    let masking = r"
pub record Pair {
    a: Int = 1,
    b: Int = 1,
}
pub record Out {
    hi: Int,
}
pub fn main(pair: Pair) -> Out {
    let hi = if pair.a >= pair.b { pair.a } else { pair.b }
    Out(hi: hi)
}
";
    let p = compile(masking);
    let layers = [
        layer("base", r#"{"pair":{}}"#),
        layer("prod", r#"{"pair":{"a":5,"b":5}}"#),
    ];
    let exp = p
        .explain_output(
            "main",
            &layers,
            "/hi",
            ComposeOptions::default(),
            Limits::default(),
        )
        .unwrap();
    assert_eq!(exp.observed_value(), Some("5"));
    assert_eq!(exp.sensitive_inputs().count(), 0);
    let sensitive_layers: Vec<&str> = exp.sensitive_layers().map(|l| l.layer.as_str()).collect();
    assert_eq!(sensitive_layers, ["prod"]);
}

#[test]
fn boundary_probe_falls_back_and_singleton_domains_are_marked_untestable() {
    let p = compile(PLAN);
    // `replicas` is at upper contract boundary `10` (no declared range, runtime check `<= 10`).
    // Synthetic probe first tries `11` (Err), then falls back to `9` (Ok -> detects change!).
    let layers = [layer(
        "base",
        r#"{"opts":{"name":"svc","web":{},"replicas":10}}"#,
    )];
    let exp = p
        .explain_output(
            "main",
            &layers,
            "/replicas",
            ComposeOptions::default(),
            Limits::default(),
        )
        .unwrap();
    // Wait: `replicas` has default `1`, so revert to `1` works directly! Test a required Int
    // with no default at boundary `10` to exercise synthetic probe fallback:
    assert_eq!(exp.sensitive_inputs().count(), 1);

    let boundary = r#"
type OnlyOne = Int where self == 1
pub record Opts {
    replicas: Int,
    fixed: OnlyOne = 1,
    unit: Unit = (),
}
pub record Out {
    replicas: Int,
}
pub fn main(opts: Opts) -> Result<Out, String> {
    if opts.replicas > 10 {
        return Err("at most 10")
    }
    Ok(Out(replicas: opts.replicas))
}
"#;
    let p = compile(boundary);
    let layers = [layer("base", r#"{"opts":{"replicas":10}}"#)];
    let exp = p
        .explain_output(
            "main",
            &layers,
            "/replicas",
            ComposeOptions::default(),
            Limits::default(),
        )
        .unwrap();
    let rep = exp
        .sensitive_inputs()
        .find(|e| e.path == "opts.replicas")
        .unwrap();
    assert_eq!(rep.intervention.as_str(), "synthetic_probe");
    assert_eq!(rep.counterfactual_input.as_deref(), Some("9"));

    let fixed = exp
        .input_effects()
        .iter()
        .find(|e| e.path == "opts.fixed")
        .unwrap();
    assert_eq!(fixed.intervention.as_str(), "untestable");
    assert!(exp.to_json().contains(r#""reason":"singleton_domain""#));
}

#[test]
fn baseline_failures_and_invalid_requests_are_handled_precisely() {
    let p = compile(PLAN);
    let limits = Limits::default();
    let opts = ComposeOptions::default();

    // Baseline compose failure (missing required `opts.name`) is reported inside OutputExplanation.
    let exp = p
        .explain_output(
            "main",
            &[layer("empty", r#"{"opts":{"web":{}}}"#)],
            "/url",
            opts,
            limits,
        )
        .unwrap();
    assert!(!exp.baseline_validated());
    assert_eq!(
        exp.baseline_compose_error().map(|e| e.kind),
        Some(ComposeErrorKind::MissingValue)
    );
    assert!(exp.to_string().contains("explanation unavailable"));
    assert!(
        exp.to_json()
            .contains(r#""status":"unavailable","stage":"compose""#)
    );

    // Baseline domain error (replicas > 10) is reported inside OutputExplanation.
    let exp = p
        .explain_output(
            "main",
            &[layer(
                "bad",
                r#"{"opts":{"name":"svc","web":{},"replicas":11}}"#,
            )],
            "/url",
            opts,
            limits,
        )
        .unwrap();
    assert!(!exp.baseline_validated());
    assert!(matches!(
        exp.baseline_error(),
        Some(ConfigError::Domain(m)) if m == "at most 10 replicas"
    ));

    // Baseline trap under tiny fuel budget.
    let exp = p
        .explain_output(
            "main",
            &[layer("base", BASE)],
            "/url",
            opts,
            Limits {
                fuel: 2,
                ..Limits::default()
            },
        )
        .unwrap();
    assert!(matches!(exp.baseline_error(), Some(ConfigError::Trap(_))));

    for pointer in ["/".repeat(4096), format!("/{}", "x".repeat(4096))] {
        let err = p
            .explain_output("main", &[layer("base", BASE)], &pointer, opts, limits)
            .unwrap_err();
        assert_eq!(err.kind, ComposeErrorKind::Limit);
    }

    // Malformed or statically impossible pointers return `Err(ComposeErrorKind::Unobserved)`.
    for (bad, needle) in [
        ("url", "did you mean `/url`?"),
        ("/a~2b", "invalid escape"),
        ("/urll", "did you mean `/url`?"),
        ("/url/sub", "has no fields or entries"),
        ("/firewall/notanindex", "non-negative array index"),
    ] {
        let err = p
            .explain_output("main", &[layer("base", BASE)], bad, opts, limits)
            .unwrap_err();
        assert_eq!(err.kind, ComposeErrorKind::Unobserved, "{bad}: {err}");
        assert!(err.to_string().contains(needle), "{bad}: {err}");
    }

    // Missing or impure export returns `Err(ComposeErrorKind::Export)`.
    let err = p
        .explain_output("impure", &[layer("base", BASE)], "", opts, limits)
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::Export, "{err}");
    let err = p
        .explain_output("nope", &[layer("base", BASE)], "", opts, limits)
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::Export, "{err}");
}

#[test]
fn report_budget_includes_layer_labels_and_untestable_paths() {
    let p = compile("type One = Int where self == 1\npub fn main(x: One) -> Int { x }");
    let label = "a".repeat(1 << 20);
    let exp = p
        .explain_output_with(
            "main",
            &[layer(&label, r#"{"x":1}"#)],
            "",
            ComposeOptions::default(),
            morrow::config::OutputExplainOptions::default().max_report_bytes(64),
            Limits::default(),
        )
        .unwrap();
    assert_eq!(exp.input_effects(), &[]);
    assert_eq!(exp.layer_effects(), &[]);
    assert_eq!(exp.budget().layers_omitted, 1);
    assert_eq!(exp.budget().candidates_omitted, 1);
    assert!(!exp.is_complete());
    assert!(exp.to_json().len() < 2048);
}

#[cfg(feature = "debug")]
#[test]
fn update_equal_to_default_does_not_inherit_the_constructors_origin() {
    let p = compile(
        r"
pub record Plan { port: Int = 80 }
pub fn main(p: Int) -> Plan {
    let base = Plan()
    Plan(..base, port: p)
}
",
    );
    let exp = p
        .explain_output(
            "main",
            &[layer("base", r#"{"p":80}"#)],
            "/port",
            ComposeOptions::default(),
            Limits::default(),
        )
        .unwrap();
    let site = exp.output_construction().unwrap();
    assert!(site.ambiguous);
    assert!(!site.omitted_default);
    assert!(site.default_site.is_none() && site.constructor_site.is_none());
}

#[cfg(feature = "debug")]
#[test]
fn trace_uses_original_compile_options_and_handles_record_targets_and_truncation() {
    use morrow::config::SourceTraceStatus;
    let mut sources = SourceSet::new();
    sources
        .add(
            "app",
            r#"
pub record Row { name: String }
pub fn main(name: String) -> List<Row> { [Row(name: name)] }
pub fn maybe() -> Option<Row> { Some(Row(name: "a")) }
test "row" { assert_eq(main("a").len(), 1) }
"#,
        )
        .unwrap();
    let p = ConfigProgram::compile(
        &sources,
        "app",
        &morrow::CompileOptions {
            include_tests: true,
            ..Default::default()
        },
    )
    .unwrap();
    for (export, input, path) in [("main", r#"{"name":"a"}"#, "/0"), ("maybe", "{}", "")] {
        let exp = p
            .explain_output(
                export,
                &[layer("base", input)],
                path,
                ComposeOptions::default(),
                Limits::default(),
            )
            .unwrap();
        assert_eq!(exp.output_construction().unwrap().record_pointer, path);
    }
    let long = format!(r#"{{"name":"{}"}}"#, "x".repeat(1500));
    let exp = p
        .explain_output(
            "main",
            &[layer("base", &long)],
            "/0/name",
            ComposeOptions::default(),
            Limits::default(),
        )
        .unwrap();
    assert_eq!(exp.budget().source_trace, SourceTraceStatus::Truncated);
    assert!(exp.output_construction().is_none());
}
