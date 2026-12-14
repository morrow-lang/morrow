#![cfg(feature = "strict-config")]
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use morrow::{
    ConfigError, HostValue, Limits, NoopHost, SourceSet, compile_single,
    config::{ComposeOptions, ConfigLayer, ConfigProgram},
    encode, eval_pure_value, parse_typed_json_arg, record_run, replay_transcript,
    value_to_typed_json,
};

const SOURCE: &str = r#"
type Positive = Int where 0 < self
type Port = Positive where self < 65536
type Even = Int where self % 2 == 0
const TITLE = "Ready"
pub record Web {
    port: Port = 8080,
    on: Bool = true,
    title: Option<String> = Some(TITLE),
    count: Int = 7,
    tags: List<String> = ["default"],
}
pub record Group {
    primary: Web = Web(port: 8000),
    workers: List<Web> = [],
    names: Map<String,Web> = [:],
}
pub enum State { Empty, Active(Web, Int) }
pub pure fn main(g: Group) -> Group { g }
pub pure fn check(state: State, answer: Result<Web,String>, other: Option<Web>) -> State { state }
pub pure fn bounded(port: Port) -> Int { port }
pub pure fn even(n: Even) -> Int { n }
pub extern fn load() -> Int
pub fn unsafe_input() -> Int { load() }
"#;

fn compile(source: &str) -> ConfigProgram {
    let mut sources = SourceSet::new();
    sources
        .add_with_origin("app", source, "project/app.mr")
        .unwrap();
    ConfigProgram::compile(&sources, "app", &morrow::CompileOptions::default()).unwrap()
}
const fn layer(json: &str) -> ConfigLayer<'_> {
    ConfigLayer {
        name: "profile",
        json,
    }
}
fn output(p: &ConfigProgram, layers: &[ConfigLayer<'_>]) -> String {
    let input = p
        .compose("main", layers, ComposeOptions::default())
        .unwrap();
    let value = eval_pure_value(p.program(), "main", &input.args, Limits::default())
        .unwrap()
        .value;
    let ty = &p.program().find_export("main").unwrap().1.sig.ret;
    value_to_typed_json(p.program(), ty, &value).unwrap()
}

#[test]
fn sparse_edits_preserve_unwritten_fields_and_apply_defaults_once() {
    let p = compile(SOURCE);
    let initial = layer(r#"{"g":{}}"#);
    let base = layer(r#"{"g":{"primary":{"port":443},"workers":[{}]}}"#);
    let change = layer(r#"{"g":{"primary":{"on":false,"count":0,"title":null,"tags":[]}}}"#);
    assert_eq!(
        output(&p, &[base]),
        output(&p, &[base, initial, layer(r#"{"g":{"primary":{}}}"#)])
    );
    assert_eq!(
        output(&p, &[base, change]),
        r#"{"primary":{"port":443,"on":false,"title":null,"count":0,"tags":[]},"workers":[{"port":8080,"on":true,"title":"Ready","count":7,"tags":["default"]}],"names":{}}"#
    );
    assert!(output(&p, &[initial]).contains(r#""port":8000"#));
    let ty = &p.program().find_export("main").unwrap().1.sig.params[0];
    assert!(parse_typed_json_arg(p.program(), ty, "{}").is_err());
    let complete = output(&p, &[initial]).replacen('{', r#"{"unknown":0,"#, 1);
    assert!(parse_typed_json_arg(p.program(), ty, &complete).is_ok());
}

#[test]
fn every_explicit_leaf_is_checked_even_if_later_replaced() {
    let p = compile(SOURCE);
    for (json, path) in [
        (
            r#"{"g":{"workers":[{},{"prot":0}]}}"#,
            "g.workers[1].prot: unknown field; did you mean `port`?",
        ),
        (r#"{"g":{"workers":[{"port":0}]}}"#, "g.workers[0].port"),
        (
            r#"{"g":{"names":{"cache":{"port":65536}}}}"#,
            "g.names.cache.port",
        ),
        (r#"{"g":{"primary":{"on":null}}}"#, "g.primary.on"),
        (r#"{"g":{"primary":false}}"#, "g.primary"),
        (r#"{"g":{"workers":[],"workers":[]}}"#, "duplicate key"),
    ] {
        let err = p
            .compose(
                "main",
                &[layer(json), layer(r#"{"g":{"workers":[]}}"#)],
                ComposeOptions::default(),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains(path) && err.contains("profile"), "{err}");
    }
    for (json, path) in [
        (
            r#"{"state":{"Active":[{"port":0},2]},"answer":{"Ok":{}}}"#,
            "state.Active[0].port",
        ),
        (
            r#"{"state":"Empty","answer":{"Ok":{"foo":2}}}"#,
            "answer.Ok.foo",
        ),
        (
            r#"{"state":"Empty","answer":{"Ok":{}},"other":{"port":"80"}}"#,
            "other.port",
        ),
    ] {
        let err = p
            .compose("check", &[layer(json)], ComposeOptions::default())
            .unwrap_err()
            .to_string();
        assert!(err.contains(path), "{err}");
    }
}

#[test]
fn strict_schema_and_decoder_share_chained_bounds_and_required_fields() {
    let p = compile(SOURCE);
    let schema = p.input_schema("bounded").unwrap();
    assert!(
        schema.contains("\"minimum\": 1") && schema.contains("\"maximum\": 65535"),
        "{schema}"
    );
    let schema = p.input_schema("main").unwrap();
    assert!(schema.contains("\"default\": 8000") && schema.contains("\"default\": 8080"));
    assert_eq!(schema.matches("\"required\"").count(), 1);
    for n in [i64::MIN, -1, 0, 1, 2, 65534, 65535, 65536, i64::MAX] {
        let json = format!(r#"{{"port":{n}}}"#);
        let valid = (1..=65535).contains(&n);
        assert_eq!(
            p.compose("bounded", &[layer(&json)], ComposeOptions::default())
                .is_ok(),
            valid
        );
        assert_eq!(
            eval_pure_value(
                p.program(),
                "bounded",
                &[HostValue::Int(n)],
                Limits::default()
            )
            .is_ok(),
            valid
        );
    }
    assert!(
        p.input_schema("even")
            .unwrap()
            .contains(&i64::MIN.to_string())
    );
    let odd = p
        .compose("even", &[layer(r#"{"n":1}"#)], ComposeOptions::default())
        .unwrap();
    assert!(matches!(
        eval_pure_value(p.program(), "even", &odd.args, Limits::default()),
        Err(ConfigError::Trap(_))
    ));
}

#[test]
fn history_reports_actual_writes_including_repeats_and_rejects_unknown_origins() {
    let p = compile(SOURCE);
    let staging = layer(r#"{"g":{"primary":{"port":80}}}"#);
    let prod = ConfigLayer {
        name: "prod",
        json: r#"{"g":{"primary":{"port":443}}}"#,
    };
    let mut options = ComposeOptions::default()
        .deny_conflicts(true)
        .explain("g.primary.port");
    let err = p
        .compose("main", &[staging, prod], options)
        .unwrap_err()
        .to_string();
    assert!(err.contains("profile") && err.contains("prod") && err.contains("g.primary.port"));
    assert!(p.compose("main", &[staging, staging], options).is_ok());
    options.deny_conflicts = false;
    let explained = p
        .compose("main", &[staging, staging, prod], options)
        .unwrap();
    let h = explained.explanation.unwrap();
    let json = h.to_json();
    assert!(json.contains("project/app.mr:") && json.contains("\"value\":8000"));
    assert_eq!(json.matches("\"value\":80}").count(), 2);
    assert!(h.to_string().starts_with("g.primary.port = 443"));
    assert_eq!(
        explained.args,
        p.compose("main", &[staging, prod], ComposeOptions::default())
            .unwrap()
            .args
    );
    options.explain = Some("rendered.url");
    assert!(p.compose("main", &[prod], options).is_err());
}

#[test]
fn image_outcome_metering_and_transcript_survive_composition() {
    let regular = compile_single("app", SOURCE).unwrap();
    let mut sources = SourceSet::new();
    sources.add("app", SOURCE).unwrap();
    let p = ConfigProgram::compile(&sources, "app", &morrow::CompileOptions::default()).unwrap();
    assert_eq!(encode(&regular), encode(p.program()));
    let args = p
        .compose(
            "main",
            &[layer(r#"{"g":{"workers":[{}]}}"#)],
            ComposeOptions::default(),
        )
        .unwrap()
        .args;
    let limits = Limits::default();
    let result = eval_pure_value(p.program(), "main", &args, limits).unwrap();
    let (run, t) = record_run(&regular, &mut NoopHost, "main", &args, limits).unwrap();
    assert_eq!(run.unwrap(), result);
    assert_eq!(
        replay_transcript(p.program(), &t).unwrap().outcome.unwrap(),
        result
    );
    assert!(matches!(
        eval_pure_value(p.program(), "unsafe_input", &[], limits),
        Err(ConfigError::ImpureExport { .. })
    ));
    for tight in [
        Limits { fuel: 0, ..limits },
        Limits {
            memory_bytes: 0,
            ..limits
        },
    ] {
        assert!(eval_pure_value(p.program(), "main", &args, tight).is_err());
    }
    #[cfg(feature = "snapshot")]
    {
        let mut vm = morrow::Vm::new();
        vm.start(
            &regular,
            regular.find_export("main").unwrap().0,
            &args,
            limits,
        )
        .unwrap();
        let checkpoint = vm.snapshot(&regular, None).unwrap();
        let mut restored = morrow::Vm::new();
        restored.restore(p.program(), &checkpoint, limits).unwrap();
        assert_eq!(
            restored
                .resume(p.program(), &mut NoopHost, u64::MAX)
                .unwrap(),
            morrow::Step::Done(result)
        );
    }
}

#[test]
fn bound_inputs_history_and_default_expansion() {
    let p = compile(SOURCE);
    assert!(
        p.compose("main", &[layer("{}"); 65], ComposeOptions::default())
            .is_err()
    );
    for text in [" ".repeat(4 << 20), "[".repeat(10000)] {
        assert!(
            p.compose("main", &[layer(&text)], ComposeOptions::default())
                .is_err()
        );
    }
    let large = format!(
        r#"{{"g":{{"workers":[{}]}}}}"#,
        vec!["0"; 140_000].join(",")
    );
    let error = p
        .compose("main", &[layer(&large); 2], ComposeOptions::default())
        .unwrap_err();
    assert!(error.to_string().contains("too many JSON values"));
    let text = "a".repeat(70000);
    let json = format!(r#"{{"g":{{"primary":{{"title":"{text}"}}}}}}"#);
    assert!(
        p.compose("main", &[layer(&json)], ComposeOptions::default())
            .is_ok()
    );
    assert!(
        p.compose(
            "main",
            &[layer(&json)],
            ComposeOptions::default().explain("g.primary.title")
        )
        .is_err()
    );
    let p = compile(&format!(
        "record Big {{ body: String = \"{text}\" }}\npub fn main(xs: List<Big>) -> Int {{ xs.len() }}"
    ));
    let json = format!(r#"{{"xs":[{}]}}"#, vec!["{}"; 250].join(","));
    assert!(
        p.compose("main", &[layer(&json)], ComposeOptions::default())
            .unwrap_err()
            .to_string()
            .contains("budget")
    );
}

#[test]
fn history_distinguishes_declared_and_supplied_nested_defaults() {
    let p = compile(SOURCE);
    let json = layer(r#"{"g":{"workers":[{}]}}"#);
    let observe = |path| p.compose("main", &[json], ComposeOptions::default().explain(path));
    let text = |path| observe(path).unwrap().explanation.unwrap().to_string();
    assert!(text("g.primary.port").contains("project/app.mr:14:"));
    assert!(text("g.primary.on").contains("project/app.mr:8:"));
    assert!(text("g.workers").contains("set  profile"));
    assert!(text("g.workers[0].port").contains("project/app.mr:7:"));
    assert!(text("g.workers[0].port").contains("via profile"));
    let json = layer(r#"{"g":{"names":{"a.b":{"port":0}}}}"#);
    let err = p
        .compose("main", &[json], ComposeOptions::default())
        .unwrap_err();
    assert!(err.to_string().contains(r#"g.names["a.b"].port"#));
}

#[test]
fn sparse_layers_match_a_seeded_model_and_replay_through_a_small_cache() {
    let p = compile(SOURCE);
    let mut cached = morrow::config::ConfigSession::new(p.program().clone(), 3);
    let mut seed = 7521u32;
    for count in 1..=64 {
        let mut expected = (8000, true, 7);
        let mut inputs = Vec::new();
        for _ in 0..count {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let field = match seed >> 30 {
                0 => {
                    expected.0 = 1 + seed % 65535;
                    format!(r#""port":{}"#, expected.0)
                }
                1 => {
                    expected.1 = seed & 1 == 0;
                    format!(r#""on":{}"#, expected.1)
                }
                2 => {
                    expected.2 = seed % 10;
                    format!(r#""count":{}"#, expected.2)
                }
                _ => String::new(),
            };
            inputs.push(format!(r#"{{"g":{{"primary":{{{field}}}}}}}"#));
        }
        let layers = inputs.iter().map(|text| layer(text)).collect::<Vec<_>>();
        let args = p
            .compose("main", &layers, ComposeOptions::default())
            .unwrap()
            .args;
        let fresh = eval_pure_value(p.program(), "main", &args, Limits::default()).unwrap();
        let HostValue::Record { fields, .. } = &fresh.value else {
            panic!("expected a record")
        };
        let HostValue::Record { fields, .. } = &fields[0] else {
            panic!("expected a record")
        };
        assert_eq!(fields[0], HostValue::Int(expected.0.into()));
        assert_eq!(fields[1], HostValue::Bool(expected.1));
        assert_eq!(fields[3], HostValue::Int(expected.2.into()));
        for _ in 0..2 {
            assert_eq!(
                cached.eval("main", &args, Limits::default()).unwrap().0,
                fresh
            );
        }
        assert!(cached.cached_results() <= 3);
    }
    assert!(cached.stats().hits >= 64);
}

#[test]
fn required_fields_recursive_shapes_and_imported_defaults() {
    let mut sources = SourceSet::new();
    sources
        .add_with_origin(
            "lib",
            "pub record Child { id: String, on: Bool = false }",
            "lib.mr",
        )
        .unwrap();
    sources
        .add(
            "app",
            r#"import lib
pub record Root { child: lib.Child = lib.Child(id: "shared"), nodes: List<Root> = [] }
pub pure fn main(root: Root) -> Root { root }
pub pure fn required(child: lib.Child) -> lib.Child { child }
"#,
        )
        .unwrap();
    let p = ConfigProgram::compile(&sources, "app", &morrow::CompileOptions::default()).unwrap();
    let schema = p.input_schema("main").unwrap();
    assert!(schema.contains("#/$defs/Root"));
    let json = r#"{"root":{"child":{"on":true},"nodes":[{}]}}"#;
    assert_eq!(
        output(&p, &[layer(json)]),
        r#"{"child":{"id":"shared","on":true},"nodes":[{"child":{"id":"shared","on":false},"nodes":[]}]}"#
    );
    let error = p
        .compose(
            "required",
            &[layer(r#"{"child":{}}"#)],
            ComposeOptions::default(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("child.id"));
    let json = p
        .compose(
            "main",
            &[layer(json)],
            ComposeOptions::default().explain("root.child.on"),
        )
        .unwrap()
        .explanation
        .unwrap()
        .to_json();
    assert!(json.contains("lib.mr:1:"));
}

#[test]
fn nested_map_defaults_follow_source_order_but_data_duplicates_are_errors() {
    let p = compile(
        r#"
record App { maps: List<Map<String,Int>> = [["a":1, "b":7, "a":2, "a":3]] }
pub pure fn defaults() -> App { App() }
pub pure fn main(app: App) -> App { app }
"#,
    );
    let source = eval_pure_value(p.program(), "defaults", &[], Limits::default()).unwrap();
    let data = p
        .compose("main", &[layer(r#"{"app":{}}"#)], ComposeOptions::default())
        .unwrap();
    assert_eq!(data.args, vec![source.value]);
    assert!(p.input_schema("main").unwrap().contains(r#""a": 3"#));
    assert!(
        p.compose(
            "main",
            &[layer(r#"{"app":{"maps":[{"a":1,"a":2}]}}"#)],
            ComposeOptions::default()
        )
        .is_err()
    );
}

#[test]
fn diagnostics_have_stable_categories_and_paths() {
    use morrow::config::ComposeErrorKind;
    let p = compile(SOURCE);
    for (json, kind, path) in [
        (
            r#"{"g":{"workers":[{"on":0}]}}"#,
            ComposeErrorKind::InvalidValue,
            "g.workers[0].on",
        ),
        (
            r#"{"g":{"workers":[{"onn":0}]}}"#,
            ComposeErrorKind::UnknownField,
            "g.workers[0].onn",
        ),
        (
            r#"{"g":{"workers":[{"port":0}]}}"#,
            ComposeErrorKind::OutOfRange,
            "g.workers[0].port",
        ),
    ] {
        let err = p
            .compose("main", &[layer(json)], ComposeOptions::default())
            .unwrap_err();
        assert_eq!(err.kind, kind);
        assert_eq!(err.path.as_deref(), Some(path));
        assert_eq!(err.layer.as_deref(), Some("profile"));
    }
    let missing = p
        .compose("main", &[], ComposeOptions::default())
        .unwrap_err();
    assert_eq!(missing.kind, ComposeErrorKind::MissingValue);
    assert!(missing.layer.is_none());
    let base = layer(r#"{"g":{"primary":{"count":2}}}"#);
    let local = ConfigLayer {
        name: "local",
        json: r#"{"g":{"primary":{"count":3}}}"#,
    };
    let err = p
        .compose(
            "main",
            &[base, local],
            ComposeOptions::default().deny_conflicts(true),
        )
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::Conflict);
    assert_eq!(err.previous_layer.as_deref(), Some("profile"));
    assert_eq!(err.layer.as_deref(), Some("local"));
    assert_eq!(err.path.as_deref(), Some("g.primary.count"));
}

#[test]
fn expanding_constructor_defaults_has_a_compilation_limit() {
    use std::fmt::Write as _;
    let mut source = format!("record R0 {{ name: String = \"{}\" }}\n", "a".repeat(8192));
    for n in 0..15 {
        writeln!(
            source,
            "record R{} {{ x: R{n} = R{n}(), y: R{n} = R{n}() }}",
            n + 1
        )
        .unwrap();
    }
    source.push_str("pub pure fn main(x: R15) -> Int { 42 }");
    let mut files = SourceSet::new();
    files.add("main", source).unwrap();
    let error =
        ConfigProgram::compile(&files, "main", &morrow::CompileOptions::default()).unwrap_err();
    assert!(error.diagnostics().iter().any(|d| d.code == "E0112"));
}

#[test]
fn nested_record_default_reuses_the_definition_and_a_typo_suggests_a_leaf() {
    let p = compile(
        "record Web { port: Int = 80 } record App { web: Web = Web() } pub pure fn main(app: App) -> App { app }",
    );
    let schema = p.input_schema("main").unwrap();
    assert!(schema.contains("#/$defs/Web"));
    let err = p
        .compose(
            "main",
            &[layer(r#"{"app":{}}"#)],
            ComposeOptions::default().explain("app.web.prot"),
        )
        .unwrap_err();
    assert!(err.to_string().contains("app.web.port"));
}

#[test]
fn patch_input_distinguishes_omission_clear_and_set() {
    let p = compile(
        r#"
record Web { banner: Option<String> = Some("base") }
type Site = Web
record Machine { web: Site = Web() }
patch Edit for Machine { web: WebEdit }
patch WebEdit for Web
pub pure fn main(edit: Edit) -> Option<String> { edit.apply(Machine()).web.banner }
"#,
    );
    let base = layer(r#"{"edit":{}}"#);
    let clear = ConfigLayer {
        name: "clear",
        json: r#"{"edit":{"web":{"banner":null}}}"#,
    };
    assert_eq!(output(&p, &[base]), r#""base""#);
    assert_eq!(output(&p, &[base, clear]), "null");
    assert_eq!(
        output(&p, &[clear, layer(r#"{"edit":{"web":{"banner":"new"}}}"#)]),
        r#""new""#
    );
    let schema = p.input_schema("main").unwrap();
    assert!(!schema.contains("\"default\": null"), "{schema}");
    let report = p
        .explain_layer(
            "main",
            &[base, clear],
            "clear",
            ComposeOptions::default(),
            Limits::default(),
        )
        .unwrap();
    assert!(report.to_json().contains("/edit/web/banner"), "{report}");
}

#[test]
fn strict_refined_keys_check_replaced_maps_and_values_independently() {
    let p = compile(
        r"
type Port = Int where 1 <= self && self <= 65535
record Input { routes: Map<Port, Port> }
pub pure fn main(cfg: Input) -> Input { cfg }
",
    );
    let good = layer(r#"{"cfg":{"routes":{"443":8443}}}"#);
    for (json, path) in [
        (r#"{"cfg":{"routes":{"0":443}}}"#, "cfg.routes[0]"),
        (r#"{"cfg":{"routes":{"443":65536}}}"#, "cfg.routes[443]"),
    ] {
        let err = p
            .compose("main", &[layer(json), good], ComposeOptions::default())
            .unwrap_err();
        assert_eq!(err.path.as_deref(), Some(path));
        assert_eq!(err.kind, morrow::config::ComposeErrorKind::OutOfRange);
    }
    assert_eq!(output(&p, &[good]), r#"{"routes":{"443":8443}}"#);
}

#[test]
fn output_bounds_follow_the_success_type() {
    let p = compile(
        r"
type Port = Int where 1 <= self && self <= 65535
pub pure fn main() -> Result<List<Port>, String> { Ok([443]) }
pub pure fn single() -> Port { 80 }
",
    );
    for name in ["main", "single"] {
        let doc = p.output_schema(name).unwrap();
        assert!(doc.contains(r#""maximum": 65535"#), "{doc}");
    }
}

#[test]
fn nested_enum_ranges_apply_to_every_layer() {
    let p = compile(
        r"
type Port = Int where self >= 1 && self <= 65535
enum Inner { One(Port) }
enum Outer { Wrap(Inner) }
pub pure fn main(o: List<Outer>) -> Int { o.len() }
",
    );
    let err = p
        .compose(
            "main",
            &[layer(r#"{"o":[{"Wrap":{"One":0}}]}"#), layer(r#"{"o":[]}"#)],
            ComposeOptions::default(),
        )
        .unwrap_err();
    assert_eq!(err.kind, morrow::config::ComposeErrorKind::OutOfRange);
    assert_eq!(err.path.as_deref(), Some("o[0].Wrap.One"));
}

#[test]
fn escaped_keys_keep_their_origin_inside_nested_collection_records() {
    let p = compile(
        r"
record Inner { env: Map<String, Int> }
record Outer { inner: Inner }
pub pure fn main(items: List<Outer>) -> Int { items.len() }
",
    );
    let layers = [layer(r#"{"items":[{"inner":{"env":{"\u0061":1}}}]}"#)];
    let result = p
        .compose(
            "main",
            &layers,
            ComposeOptions::default().explain("items[0].inner.env.a"),
        )
        .unwrap();
    let report = result.explanation.unwrap().to_json();
    assert!(report.contains(r#""kind":"set""#), "{report}");
    assert!(report.contains(r#""source":"profile""#), "{report}");
}
