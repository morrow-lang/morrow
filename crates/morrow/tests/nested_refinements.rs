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

#[allow(clippy::too_many_lines)]
#[test]
fn refined_map_keys_and_generics_enforce_json_host_and_replay_boundaries() {
    let source = r#"
type Port = Int where self > 0 && self < 65536
type NonEmpty = String where !self.is_empty()
type Routes = Map<NonEmpty, Port>

fn decode_with_tag<T>(tag: T, text: String) -> Result<Routes, String> {
    text.parse_json()
}

record Store {
    routes: Routes = ["http": 80],
}

impl Store {
    fn first_port<T>(self, tag: T, extra: Map<NonEmpty, Port>) -> Port {
        let merged = self.routes.merge(extra)
        merged.values()[0]
    }
}

pub pure fn main(routes: Routes) -> Int {
    let ks: List<NonEmpty> = routes.keys()
    ks.len()
}

pub pure fn parse_routes(text: String) -> Result<Routes, String> {
    decode_with_tag("cfg", text)
}

pub pure fn merge_store(store: Store, extra: Routes) -> Int {
    store.first_port(1, extra)
}
"#;
    let p = compile_single("main", source).unwrap();
    let bytes = encode(&p);
    let restored = load_program(&bytes).unwrap();
    assert_eq!(encode(&restored), bytes);

    let mut vm = Vm::new();
    let mut call = |name: &str, args: &[V]| {
        let out = vm.call(
            &restored,
            &mut NoopHost,
            restored.find_export(name).unwrap().0,
            args,
            Limits::default(),
        );
        assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
        out
    };

    // Host boundary checks map keys and values.
    let routes_ty = restored
        .find_export("main")
        .unwrap()
        .1
        .sig
        .params
        .first()
        .unwrap();
    let ok_map = parse_typed_json_arg(&restored, routes_ty, r#"{"http":80,"https":443}"#).unwrap();
    let bad_key = parse_typed_json_arg(&restored, routes_ty, r#"{"":80}"#).unwrap();
    let bad_val = parse_typed_json_arg(&restored, routes_ty, r#"{"http":0}"#).unwrap();
    assert_eq!(
        call("main", std::slice::from_ref(&ok_map)).unwrap().value,
        V::Int(2)
    );
    assert_eq!(
        call("main", &[bad_key]).unwrap_err().kind,
        TrapKind::AssertionFailed
    );
    assert_eq!(
        call("main", &[bad_val]).unwrap_err().kind,
        TrapKind::AssertionFailed
    );

    // Fallible `parse_json()` inside a generic function enforces map keys and values.
    for (json, valid) in [
        (r#"{"http":80,"ssh":22}"#, true),
        ("{}", true),
        (r#"{"":80}"#, false),
        (r#"{"http":65536}"#, false),
        ("not json", false),
    ] {
        let out = call("parse_routes", &[V::String(json.into())])
            .unwrap()
            .value;
        assert_eq!(
            matches!(out, V::Variant { variant_name, .. } if variant_name == "Ok"),
            valid,
            "json={json}"
        );
    }

    // Record field with refined map keys + generic impl method + replay transcript.
    let store_ty = &restored.find_export("merge_store").unwrap().1.sig.params;
    let good_store =
        parse_typed_json_arg(&restored, &store_ty[0], r#"{"routes":{"a":80}}"#).unwrap();
    let bad_store = parse_typed_json_arg(&restored, &store_ty[0], r#"{"routes":{"":80}}"#).unwrap();
    assert_eq!(
        call("merge_store", &[bad_store, ok_map.clone()])
            .unwrap_err()
            .kind,
        TrapKind::AssertionFailed
    );
    let mut session = Session::new(restored.clone());
    let (res, transcript) = session
        .record(
            &mut NoopHost,
            "merge_store",
            &[good_store, ok_map],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(res.unwrap().value, V::Int(80));
    replay_transcript(&restored, &transcript).unwrap();
}

const RECURSIVE_SRC: &str = r#"
type Positive = Int where self > 0
type Port = Positive where self < 65536
type NonEmpty = String where !self.is_empty()

pub record Node {
    n: Positive,
    next: Option<Node> = None,
    routes: Map<NonEmpty, Node> = [:],
}

pub enum Expr {
    Lit(Port),
    Neg(Expr),
    Sub(Tree),
}

pub record Tree {
    root: Expr,
    ports: List<Port> = [],
}

pub pure fn check_node(node: Node) -> Int { node.n }
pub pure fn parse_node(text: String) -> Result<Node, String> { text.parse_json() }
pub pure fn check_tree(t: Tree) -> Int { t.ports.len() }
pub pure fn parse_tree(text: String) -> Result<Tree, String> { text.parse_json() }

extern fn sink(node: Node) -> Int

pub fn send_dag(depth: Int) -> Int {
    let mut t = Node(n: 1)
    for i in 0..depth {
        t = Node(n: 1, next: Some(t), routes: ["a": t])
    }
    sink(t)
}
"#;

#[allow(clippy::too_many_lines)]
#[test]
fn recursive_node_validators_enforce_host_json_fuel_call_depth_and_replay() {
    let p = compile_single("main", RECURSIVE_SRC).unwrap();
    let bytes = encode(&p);
    let restored = load_program(&bytes).unwrap();
    assert_eq!(encode(&restored), bytes);

    let chain_json = |depth: usize, leaf_n: i64, bad_route_key: bool| {
        let mut s = format!(r#"{{"n":{leaf_n},"next":null,"routes":{{}}}}"#);
        for level in 0..depth {
            let route = if bad_route_key && level == 0 {
                r#"{"":{"n":1,"next":null,"routes":{}}}"#
            } else {
                "{}"
            };
            s = format!(r#"{{"n":1,"next":{s},"routes":{route}}}"#);
        }
        s
    };

    let mut vm = Vm::new();
    let mut call = |name: &str, args: &[V], limits: Limits| {
        let out = vm.call(
            &restored,
            &mut NoopHost,
            restored.find_export(name).unwrap().0,
            args,
            limits,
        );
        assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
        out
    };

    let node_ty = &restored.find_export("check_node").unwrap().1.sig.params[0];
    let ok_json = chain_json(10, 42, false);
    let bad_leaf_json = chain_json(10, 0, false);
    let bad_key_json = chain_json(6, 42, true);

    let ok_val = parse_typed_json_arg(&restored, node_ty, &ok_json).unwrap();
    let bad_leaf_val = parse_typed_json_arg(&restored, node_ty, &bad_leaf_json).unwrap();
    let bad_key_val = parse_typed_json_arg(&restored, node_ty, &bad_key_json).unwrap();

    // Host boundary + Session replay.
    let mut session = Session::new(restored.clone());
    let (res, transcript) = session
        .record(
            &mut NoopHost,
            "check_node",
            std::slice::from_ref(&ok_val),
            Limits::default(),
        )
        .unwrap();
    let ok_outcome = res.unwrap();
    assert_eq!(ok_outcome.value, V::Int(1));
    replay_transcript(&restored, &transcript).unwrap();

    assert_eq!(
        call("check_node", &[bad_leaf_val], Limits::default())
            .unwrap_err()
            .kind,
        TrapKind::AssertionFailed
    );
    assert_eq!(
        call("check_node", &[bad_key_val], Limits::default())
            .unwrap_err()
            .kind,
        TrapKind::AssertionFailed
    );

    // Exact fuel limit and tight call-depth limit trap cleanly with zero leaks.
    assert_eq!(
        call(
            "check_node",
            std::slice::from_ref(&ok_val),
            Limits {
                fuel: ok_outcome.stats.fuel_used - 1,
                ..Limits::default()
            },
        )
        .unwrap_err()
        .kind,
        TrapKind::OutOfFuel
    );
    assert_eq!(
        call(
            "check_node",
            std::slice::from_ref(&ok_val),
            Limits {
                call_depth: 5,
                ..Limits::default()
            },
        )
        .unwrap_err()
        .kind,
        TrapKind::CallDepthExceeded
    );

    // Shared binary DAG passed to `extern fn` is metered and bounded by fuel before host dispatch.
    assert_eq!(
        call(
            "send_dag",
            &[V::Int(20)],
            Limits {
                fuel: 50_000,
                ..Limits::default()
            },
        )
        .unwrap_err()
        .kind,
        TrapKind::OutOfFuel
    );

    // Guest fallible `parse_json()` on self-recursive records.
    for (json, valid) in [
        (ok_json, true),
        (bad_leaf_json, false),
        (bad_key_json, false),
    ] {
        let out = call("parse_node", &[V::String(json)], Limits::default())
            .unwrap()
            .value;
        assert_eq!(
            matches!(out, V::Variant { variant_name, .. } if variant_name == "Ok"),
            valid
        );
    }
}

#[test]
fn mutually_recursive_tree_and_expr_validate_across_host_and_json() {
    let p = compile_single("main", RECURSIVE_SRC).unwrap();
    let restored = load_program(&encode(&p)).unwrap();
    let mut vm = Vm::new();
    let mut call = |name: &str, args: &[V]| {
        let out = vm.call(
            &restored,
            &mut NoopHost,
            restored.find_export(name).unwrap().0,
            args,
            Limits::default(),
        );
        assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
        out
    };
    let tree_ty = &restored.find_export("check_tree").unwrap().1.sig.params[0];
    for (json, valid) in [
        (
            r#"{"root":{"Neg":{"Sub":{"root":{"Lit":443},"ports":[80]}}},"ports":[22]}"#,
            true,
        ),
        (
            r#"{"root":{"Neg":{"Sub":{"root":{"Lit":0},"ports":[80]}}},"ports":[22]}"#,
            false,
        ),
        (
            r#"{"root":{"Neg":{"Sub":{"root":{"Lit":443},"ports":[65536]}}},"ports":[22]}"#,
            false,
        ),
    ] {
        let val = parse_typed_json_arg(&restored, tree_ty, json).unwrap();
        let host_res = call("check_tree", &[val]);
        if valid {
            assert_eq!(host_res.unwrap().value, V::Int(1));
        } else {
            assert_eq!(host_res.unwrap_err().kind, TrapKind::AssertionFailed);
        }
        let parsed = call("parse_tree", &[V::String(json.into())]).unwrap().value;
        assert_eq!(
            matches!(parsed, V::Variant { variant_name, .. } if variant_name == "Ok"),
            valid
        );
    }
}
