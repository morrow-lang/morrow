#![cfg(any(feature = "std-core", feature = "stdlib"))]
#![allow(clippy::unwrap_used, clippy::panic)]
use morrow::{
    HostValue, ImportLimits, Limits, Linker, SourceSet, Vm, cache::source_fingerprint, compile,
    encode, load_program, resolve_imports,
};

const BUDGET: ImportLimits = ImportLimits {
    max_modules: 2,
    max_module_bytes: 256,
    max_total_bytes: 280,
};

fn sources(script: &str) -> SourceSet {
    let mut modules = SourceSet::new();
    modules.add("main", script).unwrap();
    modules
        .add("editor", "pub extern fn title() -> String")
        .unwrap();
    modules
}

#[test]
fn shared_modules_resolve_once_and_keep_host_capabilities() {
    let source = r#"
import shared.ui as ui
import shared.labels { label }
// import secret
pub fn run() -> String uses [editor.title] { ui.name() + label("!") }
"#;
    let mut requests = Vec::new();
    let ui = "
import shared.labels
import editor
pub fn name() -> String uses [editor.title] { labels.label(editor.title()) }
";
    let labels = "
import std.text
pub pure fn label(s: String) -> String { text.byte_prefix(s, 6) }
";
    let bundle = resolve_imports(sources(source), "main", BUDGET, |name, cap| {
        requests.push((name.to_owned(), cap));
        match name {
            "shared.ui" => Ok(ui.into()),
            "shared.labels" => Ok(labels.into()),
            _ => panic!("unexpected import: {name}"),
        }
    })
    .unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests.first().unwrap().1, 256);
    assert!(requests.last().unwrap().1 < 256);
    assert_ne!(
        source_fingerprint(&bundle, "main"),
        source_fingerprint(&sources(source), "main")
    );
    let program = compile(&bundle, "main", &morrow::CompileLimits::default())
        .unwrap_or_else(|e| panic!("{e}"));
    let loaded = load_program(&encode(&program)).unwrap();
    let mut linker = Linker::new();
    assert!(linker.instantiate(&loaded).is_err());
    linker
        .bind("editor.title", |_, (), _| {
            Ok(HostValue::String("Morrow editor".into()))
        })
        .unwrap();
    let result = linker
        .instantiate(&loaded)
        .unwrap()
        .call(&mut Vm::new(), &mut (), "run", &[], Limits::default())
        .unwrap();
    assert_eq!(result.value, HostValue::String("Morrow!".into()));
}

#[test]
fn cycles_terminate_and_denials_and_limits_fail_closed() {
    let root = || sources("import shared.a\npub fn run() {}");
    let cyclic = resolve_imports(root(), "main", BUDGET, |_, _| Ok("import main".into())).unwrap();
    assert!(compile(&cyclic, "main", &morrow::CompileLimits::default()).is_err());
    let err =
        resolve_imports(root(), "main", BUDGET, |_, _| Err("not allowed".into())).unwrap_err();
    assert!(err.to_string().contains("not allowed"));
    let none = ImportLimits {
        max_modules: 0,
        ..BUDGET
    };
    assert!(resolve_imports(root(), "main", none, |_, _| panic!("called after limit")).is_err());
    assert!(resolve_imports(root(), "main", BUDGET, |_, _| Ok(" ".repeat(257))).is_err());
    let small = ImportLimits {
        max_total_bytes: 20,
        ..BUDGET
    };
    let err = resolve_imports(root(), "main", small, |name, cap| {
        if name == "shared.a" {
            Ok("import shared.b".into())
        } else {
            assert_eq!(cap, 5);
            Ok(" ".repeat(6))
        }
    })
    .unwrap_err();
    assert!(err.to_string().contains("remaining bytes"));
}
