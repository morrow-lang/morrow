//! Finite trees across bytecode, host calls, typed JSON, debugger, and checkpoint boundaries.
#![cfg(feature = "compiler")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use morrow::{
    CanonicalSignature, HostValue as V, Limits, NoopHost, Session, Transcript, TrapKind, Vm,
    compile_single, encode, json_schema_for_type, load_program, parse_typed_json_arg,
    program_schema_json, replay_transcript, value_to_typed_json,
};

const TREE: &str = r#"
pub record Section { name: String, children: List<Section> = [] }
pub fn echo(s: Section) -> Section { s }
pub fn make(n: Int) -> Section {
    let mut node = Section(name: "end")
    for i in 0..n { node = Section(name: "x", children: [node]) }
    node
}
pub fn json(n: Int) -> String { make(n).to_json() }
pub fn read(s: String) -> Bool {
    let node: Result<Section, String> = s.parse_json()
    node.is_ok()
}
pub fn deep(n: Int) -> Bool {
    let a = make(n)
    let b = make(n)
    let printed = f"{a:?}"
    a == b && printed.contains("end")
}
"#;

fn tree(n: usize) -> V {
    let mut children = Vec::new();
    for i in 0..=n {
        children = vec![V::Record {
            type_name: "Section".into(),
            fields: vec![
                V::String(if i == 0 { "end" } else { "x" }.into()),
                V::List(children),
            ],
        }];
    }
    children.pop().unwrap()
}

#[test]
fn tree_round_trip() {
    let bytes = encode(&compile_single("main", TREE).unwrap());
    let program = load_program(&bytes).unwrap();
    assert_eq!(encode(&program), bytes);
    let sig = &program.find_export("echo").unwrap().1.sig;
    let contract = CanonicalSignature::of(&program.types, sig);
    assert_eq!(contract.types.len(), 1);
    assert!(program_schema_json(&program).contains("List<Section>"));
    assert!(json_schema_for_type(&program, &sig.ret, None).contains("#/$defs/Section"));
    let value = tree(15);
    let json = value_to_typed_json(&program, &sig.ret, &value).unwrap();
    assert_eq!(
        parse_typed_json_arg(&program, &sig.ret, &json).unwrap(),
        value
    );
    let mut session = Session::new(program.clone());
    let (result, transcript) = session
        .record(
            &mut NoopHost,
            "echo",
            std::slice::from_ref(&value),
            Limits::default(),
        )
        .unwrap();
    assert_eq!(result.unwrap().value, value);
    let log = Transcript::from_json(&transcript.to_json()).unwrap();
    replay_transcript(&program, &log).unwrap();
    let mut call = |name, arg| {
        session
            .call(&mut NoopHost, name, &[arg], Limits::default())
            .unwrap()
            .value
    };
    assert_eq!(call("json", V::Int(15)), V::String(json.clone()));
    assert_eq!(call("read", V::String(json)), V::Bool(true));
    assert!(value_to_typed_json(&program, &sig.ret, &tree(16)).is_err());
    let too_deep = format!(
        r#"{{"name":"x","children":[{}]}}"#,
        value_to_typed_json(&program, &sig.ret, &value).unwrap()
    );
    assert!(parse_typed_json_arg(&program, &sig.ret, &too_deep).is_err());
    assert_eq!(call("read", V::String(too_deep)), V::Bool(false));
}

#[test]
fn deep_values_stay_internal_and_charged() {
    let program = compile_single("main", TREE).unwrap();
    let mut vm = Vm::new();
    let limits = Limits {
        fuel: 2_000_000,
        memory_bytes: 8 << 20,
        call_depth: 64,
    };
    let mut call = |name, arg, budget| {
        let result = vm.call(
            &program,
            &mut NoopHost,
            program.find_export(name).unwrap().0,
            &[arg],
            budget,
        );
        assert_eq!((vm.live_objects(), vm.live_bytes()), (0, 0));
        result
    };
    assert_eq!(
        call("deep", V::Int(2000), limits).unwrap().value,
        V::Bool(true)
    );
    assert_eq!(
        call("echo", tree(100), limits).unwrap_err().kind,
        TrapKind::HostTypeMismatch
    );
    for export in ["make", "json"] {
        let a = call(export, V::Int(100), limits).unwrap_err();
        let b = call(export, V::Int(100), limits).unwrap_err();
        assert_eq!(a, b);
        assert_eq!(a.kind, TrapKind::CallDepthExceeded);
    }
    assert_eq!(
        call(
            "deep",
            V::Int(500),
            Limits {
                fuel: 500,
                ..limits
            }
        )
        .unwrap_err()
        .kind,
        TrapKind::OutOfFuel
    );
    assert_eq!(
        call(
            "deep",
            V::Int(500),
            Limits {
                memory_bytes: 1024,
                ..limits
            }
        )
        .unwrap_err()
        .kind,
        TrapKind::OutOfMemory
    );
    assert_eq!(call("echo", tree(1), limits).unwrap().value, tree(1));
}

#[cfg(feature = "snapshot")]
#[test]
fn checkpoint_and_resume_a_tree() {
    use morrow::Step;
    let p = compile_single("main", TREE).unwrap();
    let mut vm = Vm::new();
    let args = [tree(8)];
    let idx = p.find_export("echo").unwrap().0;
    vm.start(&p, idx, &args, Limits::default()).unwrap();
    let bytes = vm.snapshot(&p, None).unwrap();
    let mut restored = Vm::new();
    restored.restore(&p, &bytes, Limits::default()).unwrap();
    assert_eq!(restored.snapshot(&p, None).unwrap(), bytes);
    let step = vm.resume(&p, &mut NoopHost, 1000).unwrap();
    assert!(matches!(step, Step::Done(_)));
    assert_eq!(restored.resume(&p, &mut NoopHost, 1000).unwrap(), step);
}

#[test]
fn recursive_type_checks_do_not_skip_sibling_fields() {
    for (code, src) in [
        (
            "E0320",
            "record T { nodes: List<T>, bad: Map<Int, String> }\npub fn f(t: T) -> String { t.to_json() }",
        ),
        (
            "E0110",
            "record T { nested: List<T> = [T()] }\npub fn f() -> T { T() }",
        ),
    ] {
        let error = compile_single("main", src).unwrap_err();
        assert!(
            error.diagnostics().iter().any(|d| d.code == code),
            "{error:?}"
        );
    }
}

#[test]
fn generation_can_choose_a_finite_alternative_in_mutually_recursive_types() {
    use morrow::{CompileOptions, SourceSet, compile_with_options, run_tests};
    let mut sources = SourceSet::new();
    sources
        .add(
            "main",
            r#"
enum Expr { Neg(Expr), Pair(Tree, Tree), Lit(Int) }
record Tree { next: Option<Tree>, nodes: List<Expr>, expr: Result<Expr, Bool> }
test "finite inputs"(x: Expr, t: Tree) {
    assert(x == x)
    assert(t == t)
}
"#,
        )
        .unwrap();
    let p = compile_with_options(
        &sources,
        "main",
        &CompileOptions {
            include_tests: true,
            ..CompileOptions::default()
        },
    )
    .unwrap();
    let report = run_tests(&p, Limits::default());
    assert_eq!(report.passed, 1, "{report:?}");
    assert_eq!(report, run_tests(&p, Limits::default()));
}

#[test]
fn validate_both_children_of_a_recursive_record_after_image_reload() {
    let source = r"
type Positive = Int where self > 0
record T { left: Option<T>, right: Option<T>, n: Positive }
pub fn root(t: T) -> Int { t.n }
pub fn valid(text: String) -> Bool {
    let tree: Result<T, String> = text.parse_json()
    tree.is_ok()
}
";
    let p = load_program(&encode(&compile_single("main", source).unwrap())).unwrap();
    let mut session = Session::new(p.clone());
    let ty = p.find_export("root").unwrap().1.sig.params.first().unwrap();
    for (n, valid) in [(7, true), (0, false)] {
        let json = format!(r#"{{"left":{{"n":1}},"right":{{"n":{n}}},"n":2}}"#);
        let value = parse_typed_json_arg(&p, ty, &json).unwrap();
        let (run, trace) = session
            .record(&mut NoopHost, "root", &[value], Limits::default())
            .unwrap();
        if valid {
            assert_eq!(run.unwrap().value, V::Int(2));
        } else {
            assert_eq!(run.unwrap_err().kind, TrapKind::AssertionFailed);
        }
        replay_transcript(&p, &trace).unwrap();
        let result = session
            .call(
                &mut NoopHost,
                "valid",
                &[V::String(json)],
                Limits::default(),
            )
            .unwrap();
        assert_eq!(result.value, V::Bool(valid));
    }
}
