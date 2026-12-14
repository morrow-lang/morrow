//! Optional workload. Read only the pinned Git objects, never the user's working tree.
#![cfg(any(feature = "stdlib", all(feature = "std-core", feature = "std-json")))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use morrow::{
    CallError, HostValue, ImportLimits, Instance, IntoValue, Limits, Linker, SourceSet, TrapKind,
    Vm, compile, resolve_imports,
};
use std::process::Command;

const REV: &str = "3daaa549929c5ddd961d2b1787979a8965c7f1f9";

const MORROW_1_1: &str = "2abb9ac6e6bde613af7f6d5cc261ec9b415397ff";
const LIMITS: Limits = Limits {
    fuel: 2_000_000,
    memory_bytes: 32 * 1024 * 1024,
    call_depth: 64,
};

fn source(path: &str) -> String {
    let repo = std::env::var_os("ZEILE_REPO").expect("point ZEILE_REPO at a Zeile clone");
    blob(&repo, REV, path)
}

fn blob(repo: &std::ffi::OsStr, rev: &str, path: &str) -> String {
    let output = Command::new("git")
        .arg("--no-replace-objects")
        .arg("-C")
        .arg(repo)
        .args(["cat-file", "blob", &format!("{rev}:{path}")])
        .output()
        .unwrap();
    assert!(output.status.success(), "missing {rev}:{path}");
    String::from_utf8(output.stdout).unwrap()
}

fn plugin(path: &str, probe: &str) -> Instance<()> {
    let mut modules = SourceSet::new();
    let editor = "plugins/editor.mr";
    let root = if path == editor { "editor" } else { "main" };
    let mut guest = source(path);
    if path == "plugins/outline.mr" {
        // Compare both versions in one VM with identical inputs and limits.
        modules
            .add(
                "legacy",
                blob(
                    std::ffi::OsStr::new(env!("CARGO_MANIFEST_DIR")),
                    MORROW_1_1,
                    "crates/morrow-std/std/text.mr",
                ),
            )
            .unwrap();
        guest.insert_str(0, "import legacy\n");
    }
    if path == editor {
        guest.insert_str(0, "import std.text as stdtext\nimport std.unicode\n");
    }
    modules.add(root, guest + "\n" + probe).unwrap();
    let modules = resolve_imports(
        modules,
        root,
        ImportLimits {
            max_modules: 1,
            max_module_bytes: 262_144,
            max_total_bytes: 262_144,
        },
        |name, _| match name {
            "editor" if path == "plugins/outline.mr" => {
                Ok(source(editor) + "\npub extern fn symbols_typed() -> List<SymbolInfo>\n")
            }
            "editor" => Ok(source(editor)),
            _ => Err("only editor is available".into()),
        },
    )
    .unwrap();
    let program = compile(&modules, root, &morrow::CompileLimits::default())
        .unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut linker = Linker::new();
    for ext in &program.externs {
        match ext.qualified_name.as_str() {
            "editor.line_count" => {
                linker
                    .bind("editor.line_count", |_, (), _| Ok(HostValue::Int(1200)))
                    .unwrap();
            }
            "editor.line_text" => {
                linker
                    .bind("editor.line_text", |_, (), args| {
                        let [HostValue::Int(i)] = args else {
                            panic!("wrong line argument")
                        };
                        let line = if i % 2 == 0 {
                            "- [ ] add tests #dev"
                        } else {
                            "- [x] ship #dev"
                        };
                        Ok(Some(line).into_value().unwrap())
                    })
                    .unwrap();
            }
            "editor.symbols_json" => {
                let rows = [r#"{"name":"item","kind":"fn","line":42,"depth":1}"#; 128].join(",");
                let json = format!("[{rows}]");
                linker
                    .bind("editor.symbols_json", move |_, (), _| {
                        Ok(HostValue::String(json.clone()))
                    })
                    .unwrap();
            }
            "editor.symbols_typed" => {
                // Same representation as the Rust bindings emitted by morrow bindgen.
                let symbol = HostValue::Record {
                    type_name: "editor.SymbolInfo".into(),
                    fields: vec![
                        HostValue::String("item".into()),
                        HostValue::String("fn".into()),
                        HostValue::Int(42),
                        HostValue::Int(1),
                    ],
                };
                linker
                    .bind("editor.symbols_typed", move |_, (), _| {
                        Ok(HostValue::List(vec![symbol.clone(); 128]))
                    })
                    .unwrap();
            }
            other => {
                linker.defer(other).unwrap();
            }
        }
    }
    linker.instantiate(&program).unwrap()
}

fn check(plugin: &Instance<()>, export: &str, input: &[HostValue], expected: impl IntoValue) {
    let result = plugin
        .call(&mut Vm::new(), &mut (), export, input, LIMITS)
        .unwrap_or_else(|e| panic!("{export}: {e:?}"));
    println!(
        "{export:22} fuel {:>8} peak {:>9}",
        result.stats.fuel_used, result.stats.mem_peak
    );
    assert_eq!(result.value, expected.into_value().unwrap());
}

#[test]
#[ignore = "requires ZEILE_REPO with commit 3daaa54"]
fn prefix_workarounds() {
    for name in [
        "plugins/agent_studio.mr",
        "plugins/org_mode.mr",
        "plugins/outline.mr",
        "plugins/terminal_panel.mr",
        "plugins/vault_graph.mr",
        "examples/task_board/src/task_board.mr",
    ] {
        let p = plugin(
            name,
            "pub fn prefix(s: String) -> String { byte_prefix(s, 6) }
pub fn replacement(s: String) -> String { stdtext.byte_prefix(s, 6) }",
        );
        print!("{name} ");
        let args = [HostValue::String("aé😀🦀".into())];
        check(&p, "prefix", &args, "aé");
        check(&p, "replacement", &args, "aé");
    }
}

#[test]
#[ignore = "requires ZEILE_REPO with commit 3daaa54 and Morrow history"]
fn editor_workloads() {
    let outline = plugin(
        "plugins/outline.mr",
        r#"
pub fn json_symbols() -> Int uses [editor.symbols_json] {
    let xs = editor.symbols().unwrap_or([])
    xs.len() + xs[127].line
}
pub fn typed_symbols() -> Int uses [editor.symbols_typed] {
    let xs = editor.symbols_typed()
    xs.len() + xs[127].line
}
pub fn old_direct(s: String) -> String { legacy.truncate(s, MAX_LABEL, "…") }
pub fn old_precut(s: String) -> String { legacy.truncate(byte_prefix(s, LABEL_PRECUT), MAX_LABEL, "…") }
pub fn precut(s: String) -> String { shorten(s) }
pub fn direct(s: String) -> String { stdtext.truncate(s, MAX_LABEL, "…") }
"#,
    );
    let huge = [HostValue::String("x".repeat(1_048_576))];
    let label = "x".repeat(59) + "…";
    let Err(CallError::Trap(trap)) =
        outline.call(&mut Vm::new(), &mut (), "old_direct", &huge, LIMITS)
    else {
        panic!("expected v1.1.0 to exhaust memory")
    };
    assert_eq!(trap.kind, TrapKind::OutOfMemory);
    println!("old_direct: {:?} {:?}", trap.kind, trap.stats);
    check(&outline, "old_precut", &huge, label.clone());
    check(&outline, "precut", &huge, label.clone());
    check(&outline, "direct", &huge, label);
    check(&outline, "json_symbols", &[], 170_i64);
    check(&outline, "typed_symbols", &[], 170_i64);
    scans_and_motion();
    editing_and_board();
}

fn scans_and_motion() {
    let editor = plugin(
        "plugins/editor.mr",
        r#"
pub fn structural(s: String) -> Int { scan_forward(s.bytes(), 1, b'(', b')', 0).at }
pub fn window(s: String) -> Int {
    let mut start = 1
    let mut depth = 0
    while start < s.byte_len() {
        let end = stdtext.floor_char_boundary(s, start + 512)
        let chunk = s.slice(start, end).unwrap_or("")
        if chunk.contains("(") || chunk.contains(")") {
            let hit = scan_forward(chunk.bytes(), 0, b'(', b')', depth)
            if hit.at >= 0 { return start + hit.at }
            depth = hit.depth
        }
        start = end
    }
    -1
}
pub fn byte_motion(s: String) -> Int { next_word_start(s.bytes(), 0, false) }
pub fn old_prev(s: String) -> Int { char_start(s.bytes(), s.byte_len()) }
pub fn prev(s: String) -> Int { stdtext.prev_char_boundary(s, s.byte_len()) }
pub fn motion(s: String) -> Int { unicode.next_word_start(s, 0, false) }
pub fn copied(xs: List<Int>) -> Int {
    let ys = xs.slice(1, xs.len())
    for y in ys { return y }
    -1
}
pub fn streamed(xs: List<Int>) -> Int {
    for y in xs.slice(1, xs.len()) { return y }
    -1
}
"#,
    );
    for middle in ["x".repeat(16_384), "🦀".repeat(4096)] {
        let expected = 16_387_i64;
        let late = [HostValue::String(format!("(({middle}))"))];
        check(&editor, "structural", &late, expected);
        check(&editor, "window", &late, expected);
    }
    check(
        &editor,
        "window",
        &[HostValue::String(format!("(({})", "x".repeat(1024)))],
        -1_i64,
    );
    let early = [HostValue::String(format!("((x)){}", "a".repeat(32768)))];
    check(&editor, "structural", &early, 4_i64);
    check(&editor, "window", &early, 4_i64);
    let mixed = [HostValue::String("e\u{301}中—Δ".into())];
    check(&editor, "byte_motion", &mixed, 11_i64);
    check(&editor, "motion", &mixed, 6_i64);
    let tail = [HostValue::String("🦀".repeat(8192))];
    check(&editor, "old_prev", &tail, 32_764_i64);
    check(&editor, "prev", &tail, 32_764_i64);
    let list = [HostValue::List((0..32_768).map(HostValue::Int).collect())];
    check(&editor, "copied", &list, 1_i64);
    check(&editor, "streamed", &list, 1_i64);
}

fn editing_and_board() {
    let editing = plugin(
        "plugins/editing.mr",
        r#"
pub fn toggle(s: String) -> String { recase(s, "toggle") }
"#,
    );
    check(
        &editing,
        "toggle",
        &[HostValue::String("Ééßa".repeat(4681))],
        "éÉSSA".repeat(4681),
    );
    let board = plugin(
        "examples/task_board/src/task_board.mr",
        r"
pub fn board_scan() -> Bool uses [editor.line_count, editor.line_text] {
    let result = scan()
    result.todo == 500 && result.done == 500 && result.tasks.len() == 200 && result.truncated
}
",
    );
    check(&board, "board_scan", &[], true);
}

#[test]
#[ignore = "requires ZEILE_REPO with commit 3624604"]
fn inferred_start_page_and_config_extension() {
    const PIN: &str = "3624604d14aad63b0e7602430a49ee13451393df";
    let repo = std::env::var_os("ZEILE_REPO").unwrap();
    let editor = blob(&repo, PIN, "plugins/editor.mr");
    let start = blob(&repo, PIN, "plugins/zeile_start.mr");
    let inferred = start.replace("const FAVORITES: List<String>", "const FAVORITES");
    assert_ne!(inferred, start);
    let build = |text: &str| {
        let mut sources = SourceSet::new();
        sources.add("editor", &editor).unwrap();
        sources.add("main", text).unwrap();
        compile(&sources, "main", &morrow::CompileLimits::default())
    };
    assert!(build(&inferred).unwrap().find_export("view").is_some());
    let extension = r#"
import editor
pub fn main() -> Bool {
    let base = editor.EditorConfig()
    let extra = editor.EditorConfig(..base, plugins: base.plugins.concat(["night_only"]))
    extra.plugins.len() == base.plugins.len() + 1 && extra.plugins.last() == Some("night_only")
}
"#;
    let broken = extension.replace(".concat([\"night_only\"])", " + [\"night_only\"]");
    let error = build(&broken).unwrap_err();
    let diag = error
        .diagnostics()
        .iter()
        .find(|d| d.code == "E0204")
        .unwrap();
    assert!(diag.hint.as_deref().unwrap().contains(".concat("));
    let mut session = morrow::Session::new(build(extension).unwrap());
    assert_eq!(
        session
            .call(&mut morrow::NoopHost, "main", &[], LIMITS)
            .unwrap()
            .value,
        HostValue::Bool(true)
    );
}
