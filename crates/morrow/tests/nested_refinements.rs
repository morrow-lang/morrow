//! Native erased element types at the same boundaries as refined fields.
#![cfg(feature = "compiler")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use morrow::{
    HostValue as V, Limits, NoopHost, Session, TrapKind, Vm, compile_single, encode, load_program,
    parse_typed_json_arg, replay_transcript,
};

const WEB: &str = r"
type Positive = Int where self > 0
type Port = Positive where self < 65536
type Ports = List<Port>
pub enum Service { Off, Tcp(Port), Range(String, Ports) }
pub record Firewall {
    endpoints: Map<String,Option<Ports>> = [:],
    reply: Result<Port,Port> = Ok(80),
    mode: Service = Service::Off,
}
pub pure fn main(cfg: Firewall) -> Firewall { cfg }
pub pure fn size(xs: Ports) -> Int { xs.len() }
pub pure fn check(p: Result<Port,Port>) -> Bool { p.is_ok() }
pub pure fn decode(text: String) -> Result<Ports,String> { text.parse_json() }
pub pure fn decoded(text: String) -> Result<Int,String> {
    let xs: Ports = text.parse_json()?
    Ok(xs.len())
}
pub pure fn config(text: String) -> Result<Firewall,String> { text.parse_json() }
pub pure fn parsed(text: String) -> Bool {
    let parsed: Result<Ports,String> = text.parse_json()
    parsed.is_ok()
}
";

#[test]
fn host_boundaries_and_fallible_guest_json_check_every_element() {
    let program = compile_single("main", WEB).unwrap();
    let p = load_program(&encode(&program)).unwrap();
    let mut vm = Vm::new();
    let mut call = |name: &str, arg: V| {
        vm.call(
            &p,
            &mut NoopHost,
            p.find_export(name).unwrap().0,
            &[arg],
            Limits::default(),
        )
    };
    let t = &p.find_export("main").unwrap().1.sig.params;
    for (json, valid) in [
        (
            r#"{"endpoints":{"http":[80,443],"off":null},"reply":{"Ok":22},"mode":{"Range":["a",[1,65535]]}}"#,
            true,
        ),
        (
            r#"{"endpoints":{"http":[80,0]},"reply":{"Ok":22},"mode":"Off"}"#,
            false,
        ),
        (r#"{"endpoints":{},"reply":{"Err":0},"mode":"Off"}"#, false),
        (
            r#"{"endpoints":{},"reply":{"Ok":22},"mode":{"Tcp":99999}}"#,
            false,
        ),
        (
            r#"{"endpoints":{},"reply":{"Ok":22},"mode":{"Range":["a",[1,65536]]}}"#,
            false,
        ),
    ] {
        let v = parse_typed_json_arg(&p, t.first().unwrap(), json).unwrap();
        let r = call("main", v.clone());
        if valid {
            assert_eq!(r.unwrap().value, v);
        } else {
            assert_eq!(r.unwrap_err().kind, TrapKind::AssertionFailed);
        }
        let out = call("config", V::String(json.to_owned())).unwrap();
        assert_eq!(
            matches!(out.value,V::Variant{variant_name,..} if variant_name=="Ok"),
            valid
        );
    }
    for (json, valid) in [
        ("[80,443]", true),
        ("[]", true),
        ("[0]", false),
        ("[65536]", false),
        ("bad", false),
    ] {
        for name in ["decode", "decoded", "parsed"] {
            let v = call(name, V::String(json.into())).unwrap().value;
            if name == "parsed" {
                assert_eq!(v, V::Bool(valid));
            } else {
                assert_eq!(
                    matches!(v,V::Variant{variant_name,..} if variant_name=="Ok"),
                    valid
                );
            }
        }
    }
}

#[test]
fn validators_obey_fuel_replay_and_original_image_bytes() {
    let p = compile_single("main", WEB).unwrap();
    let args = [V::List(vec![V::Int(443); 1024])];
    let mut session = Session::new(p.clone());
    let (a, t) = session
        .record(&mut NoopHost, "size", &args, Limits::default())
        .unwrap();
    let outcome = a.unwrap();
    assert_eq!(outcome.value, V::Int(1024));
    let bytes = encode(&p);
    let restored = load_program(&bytes).unwrap();
    assert_eq!(encode(&restored), bytes);
    replay_transcript(&restored, &t).unwrap();
    let err = Vm::new()
        .call(
            &p,
            &mut NoopHost,
            p.find_export("size").unwrap().0,
            &args,
            Limits {
                fuel: outcome.stats.fuel_used - 1,
                ..Limits::default()
            },
        )
        .unwrap_err();
    assert_eq!(err.kind, TrapKind::OutOfFuel);
}

#[cfg(feature = "strict-config")]
#[test]
fn schema_and_paths_cover_nested_ranges_even_when_overridden() {
    use morrow::{
        SourceSet,
        config::{ComposeErrorKind, ComposeOptions, ConfigLayer, ConfigProgram},
    };
    let mut sources = SourceSet::new();
    sources.add("web", WEB).unwrap();
    let p = ConfigProgram::compile(&sources, "web", &morrow::CompileOptions::default()).unwrap();
    let schema = p.input_schema("main").unwrap();
    assert_eq!(schema.matches("\"maximum\": 65535").count(), 5, "{schema}");
    assert!(p.input_schema("size").unwrap().contains("\"minimum\": 1"));
    for (json, path) in [
        (
            r#"{"cfg":{"endpoints":{"x.y":[80,0]}}}"#,
            r#"cfg.endpoints["x.y"][1]"#,
        ),
        (
            r#"{"cfg":{"mode":{"Range":["bad",[1,65536]]}}}"#,
            "cfg.mode.Range[1][1]",
        ),
        (r#"{"cfg":{"reply":{"Err":0}}}"#, "cfg.reply.Err"),
        (r#"{"cfg":{"mode":{"Tcp":-1}}}"#, "cfg.mode.Tcp"),
    ] {
        let error = p
            .compose(
                "main",
                &[
                    ConfigLayer { name: "bad", json },
                    ConfigLayer {
                        name: "later",
                        json: r#"{"cfg":{"endpoints":{},"mode":"Off","reply":{"Ok":22}}}"#,
                    },
                ],
                ComposeOptions::default(),
            )
            .unwrap_err();
        assert_eq!(error.kind, ComposeErrorKind::OutOfRange);
        assert_eq!(error.layer.as_deref(), Some("bad"));
        assert_eq!(error.path.as_deref(), Some(path));
    }
}

#[test]
fn typed_json_checks_nominal_fields_and_element_predicates_together() {
    let program = compile_single(
        "main",
        r"
type Port = Int where self > 0
record Inner { p: Port }
type High = Inner where self.p > 100
pub fn main(text: String) -> Bool {
    let decoded: Result<List<High>, String> = text.parse_json()
    decoded.is_ok()
}",
    )
    .unwrap();
    let mut vm = Vm::new();
    for n in [0, 1, 101] {
        let input = V::String(format!(r#"[{{"p":{n}}}]"#));
        let out = vm
            .call(
                &program,
                &mut NoopHost,
                program.find_export("main").unwrap().0,
                &[input],
                Limits::default(),
            )
            .unwrap();
        assert_eq!(out.value, V::Bool(n > 100));
    }
}
