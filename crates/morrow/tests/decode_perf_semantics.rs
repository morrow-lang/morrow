#![cfg(feature = "compiler")]
#![allow(clippy::too_many_lines)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use std::fmt::Write as _;

use morrow::{HostValue, MapKey, SourceSet, compile, parse_typed_json_arg};

#[test]
fn typed_decode_preserves_lazy_error_paths_and_int_edges() {
    let mut sources = SourceSet::new();
    sources
        .add(
            "app",
            r"
pub record Leaf { n: Int, ok: Bool, s: String }
pub enum Choice { Unit, One(Int), Pair(Int, String) }
pub record Doc {
    items: List<Leaf>,
    by_str: Map<String, Int>,
    by_int: Map<Int, Int>,
    res: Result<Int, String>,
    choice: Choice,
}
pub pure fn main(d: Doc) -> Int { d.items.len() }
",
        )
        .unwrap();
    let program = compile(&sources, "app", &morrow::CompileLimits::default()).unwrap();
    let ty = &program.find_export("main").unwrap().1.sig.params[0];

    // Valid edge integers: 0, -0, 18-digit, i64::MAX, i64::MIN, escaped strings, out-of-order fields.
    let valid = format!(
        r#"{{
            "choice": {{"Pair": [-0, "he\nllo\u00e9"]}},
            "res": {{"Ok": {}}},
            "by_int": {{"0": 0, "{}": 1, "{}": -1}},
            "by_str": {{"z.key": 999999999999999999, "a": -999999999999999999, "": 7}},
            "items": [{{"s": "ok\t!", "ok": true, "n": {}}}]
        }}"#,
        i64::MAX,
        i64::MIN,
        i64::MAX,
        i64::MIN,
    );
    let val = parse_typed_json_arg(&program, ty, &valid).unwrap();
    let HostValue::Record { fields, .. } = val else {
        panic!("expected record");
    };
    let HostValue::Map(by_str) = &fields[1] else {
        panic!("expected map");
    };
    assert_eq!(
        by_str.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(),
        vec![
            MapKey::String(String::new()),
            MapKey::String("a".into()),
            MapKey::String("z.key".into()),
        ]
    );
    let HostValue::Map(by_int) = &fields[2] else {
        panic!("expected int map");
    };
    assert_eq!(
        by_int.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(),
        vec![MapKey::Int(i64::MIN), MapKey::Int(0), MapKey::Int(i64::MAX)]
    );

    // Exact lazy error paths on every container shape.
    let cases = [
        (
            r#"{"items":[{"n":1.5,"ok":true,"s":"a"}],"by_str":{},"by_int":{},"res":{"Ok":1},"choice":"Unit"}"#,
            "$.items[0].n: expected Int, found a number with a fraction or exponent",
        ),
        (
            r#"{"items":[{"n":9223372036854775808,"ok":true,"s":"a"}],"by_str":{},"by_int":{},"res":{"Ok":1},"choice":"Unit"}"#,
            "$.items[0].n: integer out of range for Int",
        ),
        (
            r#"{"items":[],"by_str":{"a.b":"nope"},"by_int":{},"res":{"Ok":1},"choice":"Unit"}"#,
            r#"$.by_str["a.b"]: expected Int, found a string"#,
        ),
        (
            r#"{"items":[],"by_str":{"":"nope"},"by_int":{},"res":{"Ok":1},"choice":"Unit"}"#,
            r#"$.by_str[""]: expected Int, found a string"#,
        ),
        (
            r#"{"items":[],"by_str":{"plain":"nope"},"by_int":{},"res":{"Ok":1},"choice":"Unit"}"#,
            "$.by_str.plain: expected Int, found a string",
        ),
        (
            r#"{"items":[],"by_str":{},"by_int":{"01":1},"res":{"Ok":1},"choice":"Unit"}"#,
            "$.by_int: map key `01` is not a canonical Int",
        ),
        (
            r#"{"items":[],"by_str":{},"by_int":{"-0":1},"res":{"Ok":1},"choice":"Unit"}"#,
            "$.by_int: map key `-0` is not a canonical Int",
        ),
        (
            r#"{"items":[],"by_str":{},"by_int":{"-7":"bad"},"res":{"Ok":1},"choice":"Unit"}"#,
            "$.by_int.-7: expected Int, found a string",
        ),
        (
            r#"{"items":[],"by_str":{},"by_int":{},"res":{"Err":42},"choice":"Unit"}"#,
            "$.res.Err: expected String, found a number",
        ),
        (
            r#"{"items":[],"by_str":{},"by_int":{},"res":{"Ok":1},"choice":{"Pair":[1, 2]}}"#,
            "$.choice.Pair[1]: expected String, found a number",
        ),
    ];
    for (json, expected) in cases {
        let err = parse_typed_json_arg(&program, ty, json)
            .unwrap_err()
            .to_string();
        assert_eq!(err, expected, "input: {json}");
    }
}

#[test]
fn wide_map_sorting_and_escaped_keys_match_canonical_order() {
    let mut sources = SourceSet::new();
    sources
        .add(
            "app",
            "pub pure fn main(m: Map<String, Int>) -> Int { m.len() }",
        )
        .unwrap();
    let program = compile(&sources, "app", &morrow::CompileLimits::default()).unwrap();
    let ty = &program.find_export("main").unwrap().1.sig.params[0];

    let mut json = String::from("{");
    for i in (0..200).rev() {
        if i < 199 {
            json.push(',');
        }
        if i % 17 == 0 {
            let _ = write!(json, r#""k\u005f{i:03}":{i}"#);
        } else {
            let _ = write!(json, r#""k_{i:03}":{i}"#);
        }
    }
    json.push('}');
    let HostValue::Map(entries) = parse_typed_json_arg(&program, ty, &json).unwrap() else {
        panic!("expected map");
    };
    assert_eq!(entries.len(), 200);
    for (i, (k, v)) in entries.iter().enumerate() {
        assert_eq!(*k, MapKey::String(format!("k_{i:03}")));
        assert_eq!(*v, HostValue::Int(i64::try_from(i).unwrap()));
    }
}

#[cfg(feature = "strict-config")]
#[test]
fn strict_wide_records_ranges_layers_and_arena_provenance() {
    use morrow::config::{
        ComposeErrorKind, ComposeOptions, ConfigLayer, ConfigProgram, validate_config_json,
    };

    assert!(validate_config_json(r#"{"a":[1,2,3],"b":"ok"}"#).is_ok());
    assert!(validate_config_json(r#"{"a":1,"a":2}"#).is_err());

    // Build a 20-field record (tests >8 indexed & >16 single_slots scratch stack) nested inside itself.
    let mut src = String::from("pub type Port = Int where self >= 1 && self <= 65535\n");
    src.push_str("pub record WideInner {\n");
    for i in 0..20 {
        let _ = writeln!(src, "    f{i}: Port = {},", i + 1);
    }
    src.push_str("}\n");
    src.push_str("pub record WideOuter {\n");
    for i in 0..18 {
        let _ = writeln!(src, "    g{i}: Int = {i},");
    }
    src.push_str("    inner: WideInner = WideInner(),\n");
    src.push_str("    items: List<WideInner> = [],\n");
    src.push_str("}\n");
    src.push_str("pub enum Entry { Open(Port), Pair(Port, Port) }\n");
    src.push_str(
        "pub pure fn main(w: WideOuter, ports: List<Port>, by_port: Map<Port, Port>, entries: List<Entry>) -> Int { w.inner.f0 + ports.len() + by_port.len() + entries.len() }\n",
    );

    let mut sources = SourceSet::new();
    sources.add("app", &src).unwrap();
    let cfg = ConfigProgram::compile(&sources, "app", &morrow::CompileOptions::default()).unwrap();

    // Multi-layer + reverse-order fields + element provenance inside wide record inside list.
    let layers = [
        ConfigLayer {
            name: "base",
            json: r#"{"w":{"inner":{"f19":100,"f0":80},"items":[{"f5":500}]},"ports":[80,443],"by_port":{"80":8080},"entries":[{"Open":443},{"Pair":[80,443]}]}"#,
        },
        ConfigLayer {
            name: "override",
            json: r#"{"w":{"inner":{"f0":8080},"items":[{"f5":500},{"f19":9000}]}}"#,
        },
    ];
    let composed = cfg
        .compose(
            "main",
            &layers,
            ComposeOptions::default().explain("w.items[1].f19"),
        )
        .unwrap();
    let exp = composed.explanation.expect("explanation");
    assert_eq!(exp.version(), 2);
    assert!(exp.is_present());
    let exp_json = exp.to_json();
    assert!(exp_json.contains(r#""kind":"absent","source":"base""#));
    assert!(exp_json.contains(r#""kind":"set","source":"override","value":9000"#));

    // Check default-filled provenance inside a layer's list element.
    let composed_def = cfg
        .compose(
            "main",
            &layers,
            ComposeOptions::default().explain("w.items[1].f0"),
        )
        .unwrap();
    let exp_def = composed_def.explanation.unwrap().to_json();
    assert!(exp_def.contains(r#""kind":"default""#));
    assert!(exp_def.contains(r#""layer":"override""#));
    assert!(exp_def.contains(r#""value":1"#));

    // Range failures preserve exact error path, kind, and layer across specialized fast paths.
    let bad_list = [ConfigLayer {
        name: "bad_list",
        json: r#"{"w":{},"ports":[80, 70000],"by_port":{},"entries":[]}"#,
    }];
    let err = cfg
        .compose("main", &bad_list, ComposeOptions::default())
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::OutOfRange);
    assert_eq!(err.path.as_deref(), Some("ports[1]"));
    assert_eq!(err.layer.as_deref(), Some("bad_list"));

    let bad_map_key = [ConfigLayer {
        name: "bad_mk",
        json: r#"{"w":{},"ports":[],"by_port":{"0":80},"entries":[]}"#,
    }];
    let err = cfg
        .compose("main", &bad_map_key, ComposeOptions::default())
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::OutOfRange);
    assert_eq!(err.path.as_deref(), Some("by_port[0]"));
    assert_eq!(err.layer.as_deref(), Some("bad_mk"));

    let bad_enum = [ConfigLayer {
        name: "bad_enum",
        json: r#"{"w":{},"ports":[],"by_port":{},"entries":[{"Pair":[80, 0]}]}"#,
    }];
    let err = cfg
        .compose("main", &bad_enum, ComposeOptions::default())
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::OutOfRange);
    assert_eq!(err.path.as_deref(), Some("entries[0].Pair[1]"));
    assert_eq!(err.layer.as_deref(), Some("bad_enum"));

    // Out-of-range inside wide record field inside list (decode_single_leaf fast path).
    let bad_nested = [ConfigLayer {
        name: "bad_nested",
        json: r#"{"w":{"items":[{"f12":99999}]},"ports":[],"by_port":{},"entries":[]}"#,
    }];
    let err = cfg
        .compose("main", &bad_nested, ComposeOptions::default())
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::OutOfRange);
    assert_eq!(err.path.as_deref(), Some("w.items[0].f12"));
    assert_eq!(err.layer.as_deref(), Some("bad_nested"));

    // Conflict detection across layers.
    let err = cfg
        .compose(
            "main",
            &layers,
            ComposeOptions::default().deny_conflicts(true),
        )
        .unwrap_err();
    assert_eq!(err.kind, ComposeErrorKind::Conflict);
    assert_eq!(err.path.as_deref(), Some("w.inner.f0"));
    assert_eq!(err.layer.as_deref(), Some("override"));
    assert_eq!(err.previous_layer.as_deref(), Some("base"));
}
