//! End-to-end protocol tests: drive `run_with_io` with framed JSON-RPC message sequences.

// Test-only code: assertions, panics, and direct indexing are intended.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::assert_is_empty,
    clippy::too_many_lines
)]

use std::io::Cursor;

use morrow_lsp::json::JsonValue;
use morrow_lsp::rpc::{Frame, read_message, write_message};
use morrow_lsp::run_with_io;

/// Builds a client message sequence, runs the server over it, and collects its output.
#[derive(Default)]
struct Session {
    input: Vec<u8>,
    next_id: i64,
}

impl Session {
    fn new() -> Self {
        Self::default()
    }

    fn send(&mut self, message: &JsonValue) {
        write_message(&mut self.input, &message.to_json()).unwrap();
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.input.extend_from_slice(bytes);
    }

    /// Queue a request and return its id.
    fn request(&mut self, method: &str, params: &str) -> i64 {
        self.next_id += 1;
        let id = self.next_id;
        let text =
            format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
        self.send(&JsonValue::parse(&text).unwrap());
        id
    }

    fn notify(&mut self, method: &str, params: &str) {
        let text = format!(r#"{{"jsonrpc":"2.0","method":"{method}","params":{params}}}"#);
        self.send(&JsonValue::parse(&text).unwrap());
    }

    fn initialize(&mut self, options: &str, encodings: &str) -> i64 {
        let id = self.request(
            "initialize",
            &format!(
                r#"{{"processId":null,"rootUri":null,"capabilities":{{"general":{{"positionEncodings":{encodings}}}}},"initializationOptions":{options}}}"#
            ),
        );
        self.notify("initialized", "{}");
        id
    }

    fn open(&mut self, uri: &str, text: &str) {
        let text = JsonValue::from(text).to_json();
        self.notify(
            "textDocument/didOpen",
            &format!(
                r#"{{"textDocument":{{"uri":"{uri}","languageId":"morrow","version":1,"text":{text}}}}}"#
            ),
        );
    }

    fn change(&mut self, uri: &str, version: u32, text: &str) {
        let text = JsonValue::from(text).to_json();
        self.notify(
            "textDocument/didChange",
            &format!(
                r#"{{"textDocument":{{"uri":"{uri}","version":{version}}},"contentChanges":[{{"text":{text}}}]}}"#
            ),
        );
    }

    /// Queue a positional request at `line`/`character` of `uri`.
    fn at(&mut self, method: &str, uri: &str, line: u32, character: u32, extra: &str) -> i64 {
        self.request(
            method,
            &format!(
                r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}{extra}}}"#
            ),
        )
    }

    fn finish(mut self) -> Output {
        self.request("shutdown", "null");
        self.notify("exit", "null");
        let mut out = Vec::new();
        run_with_io(Cursor::new(self.input), &mut out).unwrap();
        Output::parse(&out)
    }
}

/// Every message the server wrote, in order.
struct Output {
    messages: Vec<JsonValue>,
}

impl Output {
    fn parse(bytes: &[u8]) -> Self {
        let mut reader = Cursor::new(bytes);
        let mut messages = Vec::new();
        loop {
            match read_message(&mut reader).unwrap() {
                Frame::Message(text) => messages.push(JsonValue::parse(&text).unwrap()),
                Frame::Eof => break,
                Frame::Invalid(err) => panic!("server wrote an invalid frame: {err}"),
            }
        }
        Self { messages }
    }

    fn response(&self, id: i64) -> &JsonValue {
        self.messages
            .iter()
            .find(|m| m.get("id").and_then(JsonValue::as_i64) == Some(id))
            .unwrap_or_else(|| panic!("no response for request {id}"))
    }

    fn result(&self, id: i64) -> &JsonValue {
        let response = self.response(id);
        assert!(
            response.get("error").is_none(),
            "request {id} failed: {response}"
        );
        response.get("result").unwrap()
    }

    fn error_code(&self, id: i64) -> Option<i64> {
        self.response(id)
            .path(&["error", "code"])
            .and_then(JsonValue::as_i64)
    }

    /// Every `publishDiagnostics` diagnostic list for `uri`, in publication order.
    fn diagnostics(&self, uri: &str) -> Vec<&[JsonValue]> {
        self.messages
            .iter()
            .filter(|m| {
                m.get("method").and_then(JsonValue::as_str)
                    == Some("textDocument/publishDiagnostics")
                    && m.path(&["params", "uri"]).and_then(JsonValue::as_str) == Some(uri)
            })
            .map(|m| {
                m.path(&["params", "diagnostics"])
                    .and_then(JsonValue::as_array)
                    .unwrap()
            })
            .collect()
    }
}

fn arr(value: &JsonValue) -> &[JsonValue] {
    value
        .as_array()
        .unwrap_or_else(|| panic!("not an array: {value}"))
}

fn s<'a>(value: &'a JsonValue, path: &[&str]) -> &'a str {
    value
        .path(path)
        .and_then(JsonValue::as_str)
        .unwrap_or_else(|| panic!("no string at {path:?} in {value}"))
}

fn n(value: &JsonValue, path: &[&str]) -> i64 {
    value
        .path(path)
        .and_then(JsonValue::as_i64)
        .unwrap_or_else(|| panic!("no number at {path:?} in {value}"))
}

/// `(line, character)` of a range's start.
fn start(range: &JsonValue) -> (i64, i64) {
    (
        n(range, &["start", "line"]),
        n(range, &["start", "character"]),
    )
}

fn labels(items: &[JsonValue]) -> Vec<&str> {
    items.iter().map(|i| s(i, &["label"])).collect()
}

const URI: &str = "untitled:Untitled-1";

#[test]
fn lifecycle_initialize_shutdown_exit() {
    let mut session = Session::new();
    let early = session.request("textDocument/hover", "{}");
    let init = session.initialize(
        r#"{"inlayHints":{"enable":true},"tests":{"runOnSave":true}}"#,
        r#"["utf-16"]"#,
    );
    let unknown = session.request("morrow/unknown", "{}");
    let out = session.finish();

    assert_eq!(out.error_code(early), Some(-32002));
    let caps = out.result(init).get("capabilities").unwrap();
    assert_eq!(s(caps, &["positionEncoding"]), "utf-16");
    assert_eq!(n(caps, &["textDocumentSync", "change"]), 1);
    for provider in [
        "hoverProvider",
        "definitionProvider",
        "referencesProvider",
        "documentSymbolProvider",
        "inlayHintProvider",
        "documentFormattingProvider",
    ] {
        assert_eq!(
            caps.get(provider),
            Some(&JsonValue::Bool(true)),
            "{provider}"
        );
    }
    assert!(caps.path(&["renameProvider", "prepareProvider"]).is_some());
    assert!(
        caps.path(&["completionProvider", "triggerCharacters"])
            .is_some()
    );
    assert_eq!(s(out.result(init), &["serverInfo", "name"]), "morrow-lsp");
    assert_eq!(out.error_code(unknown), Some(-32601));
    // `shutdown` answers `null`, and `exit` ends the loop.
    let shutdown = out
        .messages
        .iter()
        .rev()
        .find(|m| m.get("id").is_some())
        .unwrap();
    assert_eq!(shutdown.get("result"), Some(&JsonValue::Null));
}

#[test]
fn requests_after_shutdown_and_malformed_input_are_rejected() {
    let mut session = Session::new();
    session.initialize("null", "[]");
    session.raw(b"Content-Length: 9\r\n\r\nnot json!");
    let shutdown = session.request("shutdown", "null");
    let late = session.request("textDocument/hover", "{}");
    session.notify("exit", "null");
    // Anything after `exit` is never read.
    session.request("shutdown", "null");
    let mut out = Vec::new();
    run_with_io(Cursor::new(session.input), &mut out).unwrap();
    let out = Output::parse(&out);

    assert!(
        out.messages.iter().any(|m| {
            m.get("id") == Some(&JsonValue::Null) && n(m, &["error", "code"]) == -32700
        })
    );
    assert_eq!(out.result(shutdown), &JsonValue::Null);
    assert_eq!(out.error_code(late), Some(-32600));
    assert!(
        out.messages
            .iter()
            .all(|m| m.get("id").and_then(JsonValue::as_i64) != Some(late + 1))
    );
}

#[test]
fn input_ending_without_exit_stops_cleanly() {
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.raw(b"Content-Length: 50\r\n\r\n{\"trunc");
    let mut out = Vec::new();
    run_with_io(Cursor::new(session.input), &mut out).unwrap();
    assert_eq!(Output::parse(&out).messages.len(), 1);
}

#[test]
fn immutable_assignment_has_preferred_quick_fix() {
    let text = "pub fn main() -> Int {\n    let x = 1\n    x = 2\n    x\n}\n";
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(URI, text);
    let actions = session.request(
        "textDocument/codeAction",
        &format!(
            r#"{{"textDocument":{{"uri":"{URI}"}},"range":{{"start":{{"line":2,"character":4}},"end":{{"line":2,"character":4}}}},"context":{{"diagnostics":[]}}}}"#
        ),
    );
    let out = session.finish();

    let published = out.diagnostics(URI);
    let diags = published.last().unwrap();
    let e0210 = diags
        .iter()
        .find(|d| s(d, &["code"]) == "E0210")
        .unwrap_or_else(|| panic!("no E0210 in {diags:?}"));
    assert_eq!(n(e0210, &["severity"]), 1);
    assert_eq!(s(e0210, &["source"]), "morrow");
    assert_eq!(start(e0210.get("range").unwrap()), (2, 4));
    let related = arr(e0210.get("relatedInformation").unwrap());
    assert_eq!(s(&related[0], &["location", "uri"]), URI);
    assert_eq!(
        start(related[0].path(&["location", "range"]).unwrap()),
        (1, 4)
    );

    let actions = arr(out.result(actions));
    let fix = actions
        .iter()
        .find(|a| s(a, &["title"]).contains("mutable"))
        .unwrap_or_else(|| panic!("no fix in {actions:?}"));
    assert_eq!(s(fix, &["kind"]), "quickfix");
    assert_eq!(fix.get("isPreferred"), Some(&JsonValue::Bool(true)));
    let edits = arr(fix.path(&["edit", "changes", URI]).unwrap());
    assert_eq!(edits.len(), 1);
    assert_eq!(s(&edits[0], &["newText"]), "let mut");
    let range = edits[0].get("range").unwrap();
    assert_eq!(start(range), (1, 4));
    assert_eq!(n(range, &["end", "character"]), 7);
}

const SCRIPT: &str = "/// Reads an environment variable.\n\
extern fn env(name: String) -> Option<String>\n\
\n\
/// Picks the default branch.\n\
pub fn default_branch() -> String {\n    env(\"GIT_DEFAULT_BRANCH\").unwrap_or(\"main\")\n}\n\
\n\
pub fn add(a: Int, b: Int) -> Int {\n    a + b\n}\n\
\n\
test \"default branch falls back\" {\n    mock env = |name| None\n    assert_eq(default_branch(), \"main\")\n}\n";

#[test]
fn clean_script_has_hover_capabilities_and_live_test_lenses() {
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(
        URI,
        "pub fn main() -> Int {\n    let x = 1\n    x = 2\n    x\n}\n",
    );
    session.change(URI, 2, SCRIPT);
    let hover = session.at("textDocument/hover", URI, 4, 8, "");
    let hover_extern = session.at("textDocument/hover", URI, 5, 5, "");
    let lenses = session.request(
        "textDocument/codeLens",
        &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#),
    );
    let out = session.finish();

    let published = out.diagnostics(URI);
    assert_eq!(published.len(), 2);
    assert!(!published[0].is_empty());
    assert!(published[1].is_empty(), "{:?}", published[1]);

    let hover = out.result(hover);
    let value = s(hover, &["contents", "value"]);
    assert_eq!(s(hover, &["contents", "kind"]), "markdown");
    assert!(
        value.contains("```morrow\nfn default_branch() -> String\n```"),
        "{value}"
    );
    assert!(value.contains("Picks the default branch."), "{value}");
    assert!(value.contains("*May call:* `env`"), "{value}");
    assert_eq!(start(hover.get("range").unwrap()), (4, 7));

    let value = s(out.result(hover_extern), &["contents", "value"]);
    assert!(value.contains("extern fn env(name: String)"), "{value}");
    assert!(value.contains("Reads an environment variable."), "{value}");

    let lenses = arr(out.result(lenses));
    let titles: Vec<&str> = lenses.iter().map(|l| s(l, &["command", "title"])).collect();
    assert!(
        titles.iter().any(|t| t.starts_with("✓ passed · ")
            && t.contains(" fuel · ")
            && t.ends_with(" peak")),
        "{titles:?}"
    );
    assert!(titles.contains(&"may call: env"), "{titles:?}");
    assert!(titles.contains(&"pure"), "{titles:?}");
    let test_lens = lenses
        .iter()
        .find(|l| s(l, &["command", "command"]) == "morrow.runTests")
        .unwrap();
    assert_eq!(start(test_lens.get("range").unwrap()), (12, 0));
    let args = arr(test_lens.path(&["command", "arguments"]).unwrap());
    assert_eq!(args[1].as_str(), Some("default branch falls back"));
}

#[test]
fn failing_test_publishes_live_diagnostic_and_lens() {
    let text = "pub fn add(a: Int, b: Int) -> Int {\n    a + b\n}\n\n\
test \"adds\" {\n    assert_eq(add(1, 1), 2)\n}\n\n\
test \"broken\" {\n    assert_eq(add(1, 1), 3)\n}\n";
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(URI, text);
    let lenses = session.request(
        "textDocument/codeLens",
        &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#),
    );
    let out = session.finish();

    let published = out.diagnostics(URI);
    let diags = published.last().unwrap();
    assert_eq!(diags.len(), 1, "{diags:?}");
    let failure = &diags[0];
    assert_eq!(s(failure, &["code"]), "AssertionFailed");
    assert_eq!(s(failure, &["source"]), "morrow test");
    assert_eq!(n(failure, &["severity"]), 1);
    assert!(
        s(failure, &["message"]).starts_with("test \"broken\" failed: AssertionFailed"),
        "{failure}"
    );
    assert!(s(failure, &["message"]).contains("\nhelp: "), "{failure}");
    assert_eq!(start(failure.get("range").unwrap()), (8, 0));
    assert_eq!(n(failure, &["range", "end", "character"]), 13);

    let titles: Vec<&str> = arr(out.result(lenses))
        .iter()
        .map(|l| s(l, &["command", "title"]))
        .collect();
    assert!(
        titles.iter().any(|t| t.starts_with("✓ passed")),
        "{titles:?}"
    );
    assert!(titles.contains(&"✗ failed: AssertionFailed"), "{titles:?}");
}

#[test]
fn property_tests_hover_params_and_report_counterexamples() {
    let text = "record Pair {\n    a: Int,\n    b: Int,\n}\n\n\
test \"commutes\"(x: Int, y: Int) {\n    assert_eq(x.max(y), y.max(x))\n}\n\n\
test \"small pairs\"(p: Pair) {\n    assert(p.a < 10)\n}\n";
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(URI, text);
    let hover = session.at("textDocument/hover", URI, 6, 14, "");
    let hover_ty = session.at("textDocument/hover", URI, 9, 24, "");
    let lenses = session.request(
        "textDocument/codeLens",
        &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#),
    );
    let out = session.finish();

    let value = s(out.result(hover), &["contents", "value"]);
    assert!(value.contains("x: Int"), "{value}");
    let value = s(out.result(hover_ty), &["contents", "value"]);
    assert!(value.contains("record Pair"), "{value}");

    let published = out.diagnostics(URI);
    let diags = published.last().unwrap();
    assert_eq!(diags.len(), 1, "{diags:?}");
    let message = s(&diags[0], &["message"]);
    assert!(
        message.starts_with("test \"small pairs\" failed: AssertionFailed"),
        "{message}"
    );
    assert!(
        message.contains("counterexample (seed 1592590343, case "),
        "{message}"
    );
    assert!(message.contains(r#"[{"a":10,"b":0}]"#), "{message}");

    let titles: Vec<&str> = arr(out.result(lenses))
        .iter()
        .map(|l| s(l, &["command", "title"]))
        .collect();
    assert!(
        titles.iter().any(|t| t.starts_with("✓ passed · 8 cases")),
        "{titles:?}"
    );
    assert!(titles.contains(&"✗ failed: AssertionFailed"), "{titles:?}");
}

#[test]
fn disabled_test_runs_and_inlay_hints_follow_configuration() {
    let text =
        "pub fn main() -> Int {\n    let n = 1\n    n\n}\n\ntest \"t\" {\n    assert(true)\n}\n";
    let mut session = Session::new();
    session.initialize(
        r#"{"inlayHints":{"enable":false},"tests":{"runOnSave":false}}"#,
        "[]",
    );
    session.open(URI, text);
    let lens_off = session.request(
        "textDocument/codeLens",
        &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#),
    );
    let hints_off = session.request(
        "textDocument/inlayHint",
        &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#),
    );
    session.notify(
        "workspace/didChangeConfiguration",
        r#"{"settings":{"morrow":{"inlayHints":{"enable":true},"tests":{"runOnSave":true}}}}"#,
    );
    let lens_on = session.request(
        "textDocument/codeLens",
        &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#),
    );
    let hints_on = session.request(
        "textDocument/inlayHint",
        &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#),
    );
    let out = session.finish();

    let title = |id| {
        arr(out.result(id))
            .iter()
            .find(|l| s(l, &["command", "command"]) == "morrow.runTests")
            .map(|l| s(l, &["command", "title"]).to_owned())
            .unwrap()
    };
    assert_eq!(title(lens_off), "$(beaker) Run test");
    assert!(title(lens_on).starts_with("✓ passed"));
    assert!(arr(out.result(hints_off)).is_empty());
    assert_eq!(arr(out.result(hints_on)).len(), 1);
}

const NAV: &str = "enum Color {\n    Red,\n    Green,\n}\n\n\
record Point {\n    x: Int,\n    y: Int,\n}\n\n\
fn helper(value: Int) -> Int {\n    value * 2\n}\n\n\
pub fn main() -> Int {\n    let p = Point(x: 1, y: 2)\n    let total: Int = helper(p.x) + helper(p.y)\n    let c = Color::Red\n    total\n}\n";

#[test]
fn navigation_rename_symbols_hints_and_formatting() {
    let uri = "file:///tmp/morrow-lsp-test/nav.mr";
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(uri, NAV);
    let def = session.at("textDocument/definition", uri, 16, 22, "");
    let refs = session.at(
        "textDocument/references",
        uri,
        10,
        4,
        r#","context":{"includeDeclaration":true}"#,
    );
    let refs_no_decl = session.at(
        "textDocument/references",
        uri,
        16,
        22,
        r#","context":{"includeDeclaration":false}"#,
    );
    let prepare = session.at("textDocument/prepareRename", uri, 16, 22, "");
    let rename = session.at("textDocument/rename", uri, 16, 22, r#","newName":"double""#);
    let bad_rename = session.at("textDocument/rename", uri, 16, 22, r#","newName":"fn""#);
    let field_def = session.at("textDocument/definition", uri, 16, 30, "");
    let symbols = session.request(
        "textDocument/documentSymbol",
        &format!(r#"{{"textDocument":{{"uri":"{uri}"}}}}"#),
    );
    let hints = session.request(
        "textDocument/inlayHint",
        &format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"range":{{"start":{{"line":0,"character":0}},"end":{{"line":20,"character":0}}}}}}"#
        ),
    );
    let fmt_clean = session.request(
        "textDocument/formatting",
        &format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"options":{{"tabSize":4,"insertSpaces":true}}}}"#
        ),
    );
    session.change(uri, 2, "pub fn main()->Int{\n1\n}");
    let fmt_messy = session.request(
        "textDocument/formatting",
        &format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"options":{{"tabSize":4,"insertSpaces":true}}}}"#
        ),
    );
    session.change(uri, 3, "pub fn main( {");
    let fmt_broken = session.request(
        "textDocument/formatting",
        &format!(r#"{{"textDocument":{{"uri":"{uri}"}},"options":{{}}}}"#),
    );
    let out = session.finish();

    let def = out.result(def);
    assert_eq!(s(def, &["uri"]), uri);
    assert_eq!(start(def.get("range").unwrap()), (10, 3));

    let refs = arr(out.result(refs));
    let starts: Vec<(i64, i64)> = refs
        .iter()
        .map(|r| start(r.get("range").unwrap()))
        .collect();
    assert_eq!(starts, [(10, 3), (16, 21), (16, 35)]);
    assert_eq!(arr(out.result(refs_no_decl)).len(), 2);

    let prepare = out.result(prepare);
    assert_eq!(s(prepare, &["placeholder"]), "helper");
    assert_eq!(start(prepare.get("range").unwrap()), (16, 21));

    let edits = arr(out.result(rename).path(&["changes", uri]).unwrap());
    assert_eq!(edits.len(), 3);
    assert!(edits.iter().all(|e| s(e, &["newText"]) == "double"));
    assert_eq!(out.error_code(bad_rename), Some(-32602));

    let field = out.result(field_def);
    assert_eq!(start(field.get("range").unwrap()), (6, 4));

    let symbols = arr(out.result(symbols));
    let names: Vec<&str> = symbols.iter().map(|s_| s(s_, &["name"])).collect();
    assert_eq!(names, ["Color", "Point", "helper", "main"]);
    let variants: Vec<&str> = arr(symbols[0].get("children").unwrap())
        .iter()
        .map(|c| s(c, &["name"]))
        .collect();
    assert_eq!(variants, ["Red", "Green"]);
    assert_eq!(n(&symbols[0], &["kind"]), 10);
    let fields: Vec<&str> = arr(symbols[1].get("children").unwrap())
        .iter()
        .map(|c| s(c, &["name"]))
        .collect();
    assert_eq!(fields, ["x", "y"]);

    // `total` is annotated, so only `p` and `c` get hints.
    let hints = arr(out.result(hints));
    let labels: Vec<&str> = hints.iter().map(|h| s(h, &["label"])).collect();
    assert_eq!(labels, [": Point", ": Color"]);
    assert_eq!(n(&hints[0], &["position", "line"]), 15);
    assert_eq!(n(&hints[0], &["position", "character"]), 9);

    assert!(arr(out.result(fmt_clean)).is_empty());
    let messy = arr(out.result(fmt_messy));
    assert_eq!(messy.len(), 1);
    assert_eq!(
        s(&messy[0], &["newText"]),
        "pub fn main() -> Int {\n    1\n}\n"
    );
    assert_eq!(start(messy[0].get("range").unwrap()), (0, 0));
    assert!(arr(out.result(fmt_broken)).is_empty());
}

#[test]
fn completion_offers_methods_fields_variants_modules_and_keywords() {
    let dot = "record Point {\n    x: Int,\n    y: Int,\n}\n\npub fn main(s: String) -> Bool {\n    let p = Point(x: 1, y: 2)\n    s.\n}\n";
    let field = "record Point {\n    x: Int,\n    y: Int,\n}\n\npub fn main() -> Int {\n    let p = Point(x: 1, y: 2)\n    p.\n}\n";
    let variant = "enum Color {\n    Red,\n    Green,\n}\n\npub fn main() -> Int {\n    let c = Color::\n    1\n}\n";
    let import = "import std.\n\npub fn main() -> Int {\n    1\n}\n";
    let general = "fn helper() -> Int {\n    1\n}\n\npub fn main(count: Int) -> Int {\n    let total = count\n    \n}\n";
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open("untitled:dot", dot);
    session.open("untitled:field", field);
    session.open("untitled:variant", variant);
    session.open("untitled:import", import);
    session.open("untitled:general", general);
    let c_dot = session.at("textDocument/completion", "untitled:dot", 7, 6, "");
    let c_field = session.at("textDocument/completion", "untitled:field", 7, 6, "");
    let c_variant = session.at("textDocument/completion", "untitled:variant", 6, 19, "");
    let c_import = session.at("textDocument/completion", "untitled:import", 0, 11, "");
    let c_import_root = session.at("textDocument/completion", "untitled:import", 0, 7, "");
    let c_general = session.at("textDocument/completion", "untitled:general", 6, 4, "");
    let out = session.finish();

    let items = |id| arr(out.result(id).get("items").unwrap()).to_vec();

    let dot = items(c_dot);
    let dot = labels(&dot);
    for method in [
        "starts_with",
        "trim",
        "split",
        "char_len",
        "to_uppercase",
        "toggle_case",
        "to_lowercase",
    ] {
        assert!(dot.contains(&method), "{method} missing from {dot:?}");
    }
    assert!(!dot.contains(&"push"));

    let field = items(c_field);
    assert_eq!(labels(&field), ["x", "y"]);
    assert_eq!(n(&field[0], &["kind"]), 5);

    let variant = items(c_variant);
    assert_eq!(labels(&variant), ["Red", "Green"]);

    let import = items(c_import);
    let import = labels(&import);
    for module in [
        "math", "text", "unicode", "path", "encoding", "semver", "regex",
    ] {
        assert!(import.contains(&module), "{module} missing from {import:?}");
    }
    let root = items(c_import_root);
    assert!(labels(&root).contains(&"std"));

    let general = items(c_general);
    let general = labels(&general);
    for name in [
        "total", "count", "helper", "main", "let", "match", "Some", "Int",
    ] {
        assert!(general.contains(&name), "{name} missing from {general:?}");
    }
}

#[test]
fn utf16_and_utf8_positions_account_for_multibyte_text() {
    let text = "pub fn main() -> Int {\n    let s = \"😀é\"; let n = 1\n    n\n}\n";
    // `n` follows `😀` (2 UTF-16 units, 4 bytes) and `é` (1 unit, 2 bytes).
    let mut utf16 = Session::new();
    utf16.initialize("{}", r#"["utf-16"]"#);
    utf16.open(URI, text);
    let hover16 = utf16.at("textDocument/hover", URI, 1, 23, "");
    let hints16 = utf16.request(
        "textDocument/inlayHint",
        &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#),
    );
    let refs16 = utf16.at(
        "textDocument/references",
        URI,
        2,
        4,
        r#","context":{"includeDeclaration":true}"#,
    );
    let out16 = utf16.finish();

    let mut utf8 = Session::new();
    let init8 = utf8.initialize("{}", r#"["utf-8","utf-16"]"#);
    utf8.open(URI, text);
    let hover8 = utf8.at("textDocument/hover", URI, 1, 26, "");
    let out8 = utf8.finish();

    let hover = out16.result(hover16);
    assert!(
        s(hover, &["contents", "value"]).contains("n: Int"),
        "{hover}"
    );
    assert_eq!(start(hover.get("range").unwrap()), (1, 23));
    assert_eq!(n(hover, &["range", "end", "character"]), 24);
    let hints = arr(out16.result(hints16));
    let labels: Vec<&str> = hints.iter().map(|h| s(h, &["label"])).collect();
    assert_eq!(labels, [": String", ": Int"]);
    assert_eq!(n(&hints[1], &["position", "character"]), 24);
    let refs = arr(out16.result(refs16));
    assert_eq!(start(refs[0].get("range").unwrap()), (1, 23));

    assert_eq!(
        s(out8.result(init8), &["capabilities", "positionEncoding"]),
        "utf-8"
    );
    let hover = out8.result(hover8);
    assert!(
        s(hover, &["contents", "value"]).contains("n: Int"),
        "{hover}"
    );
    assert_eq!(start(hover.get("range").unwrap()), (1, 26));
}

#[test]
fn closing_a_document_clears_its_diagnostics() {
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(URI, "pub fn main() -> Int {\n    true\n}\n");
    session.notify(
        "textDocument/didClose",
        &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#),
    );
    let hover = session.at("textDocument/hover", URI, 0, 8, "");
    let out = session.finish();
    let published = out.diagnostics(URI);
    assert_eq!(published.len(), 2);
    assert!(!published[0].is_empty());
    assert!(published[1].is_empty());
    assert_eq!(out.result(hover), &JsonValue::Null);
}

const CAPS: &str = "\
extern fn env(name: String) -> Option<String>
extern fn log(msg: String) -> Unit

record Point {
    x: Int,
    y: Int,
}

impl Point {
    pub fn origin() -> Point {
        Point(x: 0, y: 0)
    }

    pub fn norm(self) -> Int {
        self.x * self.x + self.y * self.y
    }
}

/// Doubles a number.
pub pure fn double(n: Int) -> Int {
    n * 2
}

pub fn home() -> String uses [env, log] {
    env(\"HOME\").unwrap_or(\"/\")
}

fn id<T>(x: T) -> T {
    x
}

pub fn first() -> Int {
    id(1) + Point.origin().norm()
}

test \"double\" {
    assert_eq(double(2), 4)
}
";

#[test]
fn capability_contracts_generics_and_methods_surface_in_hover_and_lenses() {
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(URI, CAPS);
    let h_double = session.at("textDocument/hover", URI, 19, 13, "");
    let h_home = session.at("textDocument/hover", URI, 23, 8, "");
    let h_id = session.at("textDocument/hover", URI, 32, 5, "");
    let h_norm = session.at("textDocument/hover", URI, 13, 12, "");
    let h_origin = session.at("textDocument/hover", URI, 9, 12, "");
    let lenses = session.request(
        "textDocument/codeLens",
        &format!(r#"{{"textDocument":{{"uri":"{URI}"}}}}"#),
    );
    let out = session.finish();

    let published = out.diagnostics(URI);
    assert!(published[0].is_empty(), "{:?}", published[0]);

    let value = s(out.result(h_double), &["contents", "value"]);
    assert!(value.contains("pure fn double(n: Int) -> Int"), "{value}");
    assert!(value.contains("Doubles a number."), "{value}");
    assert!(value.contains("*Declared:* `pure`"), "{value}");
    assert!(value.contains("*Reaches:* no host calls"), "{value}");
    assert!(value.contains("✓ within the declared ceiling"), "{value}");

    let value = s(out.result(h_home), &["contents", "value"]);
    assert!(
        value.contains("fn home() -> String uses [env, log]"),
        "{value}"
    );
    assert!(value.contains("*Declared:* `uses [env, log]`"), "{value}");
    assert!(value.contains("*Reaches:* `env`"), "{value}");
    assert!(value.contains("declared but unused: `log`"), "{value}");

    let value = s(out.result(h_id), &["contents", "value"]);
    assert!(value.contains("fn id<T>(x: T) -> T"), "{value}");
    assert!(value.contains("*Generic over* `T`"), "{value}");
    assert!(value.contains("*Purity:* pure"), "{value}");

    let value = s(out.result(h_norm), &["contents", "value"]);
    assert!(value.contains("fn Point.norm(self) -> Int"), "{value}");
    assert!(value.contains("*Method of* `Point`"), "{value}");

    let value = s(out.result(h_origin), &["contents", "value"]);
    assert!(value.contains("fn Point.origin() -> Point"), "{value}");
    assert!(
        value.contains("*Associated function of* `Point` (call as `Point.origin(...)`)"),
        "{value}"
    );

    let lenses = arr(out.result(lenses));
    let titles: Vec<&str> = lenses.iter().map(|l| s(l, &["command", "title"])).collect();
    assert!(
        titles.contains(&"uses: env, log · reaches: env"),
        "{titles:?}"
    );
    assert!(titles.contains(&"pure"), "{titles:?}");
    assert!(
        !titles.iter().any(|t| t.starts_with("may call")),
        "{titles:?}"
    );
    let test_title = titles
        .iter()
        .find(|t| t.starts_with("✓ passed"))
        .unwrap_or_else(|| panic!("no test lens in {titles:?}"));
    assert!(test_title.contains(" fuel · "), "{test_title}");
    assert!(
        test_title.ends_with(" B peak") || test_title.ends_with("KiB peak"),
        "{test_title}"
    );
    // Lenses on the methods, the exports, and the test, in source order.
    assert_eq!(start(lenses[0].get("range").unwrap()).0, 9);
}

#[test]
fn completion_offers_impl_methods_selective_imports_and_contextual_keywords() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("morrow-lsp-v09");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let geom = "pub record Point {\n    x: Int,\n    y: Int,\n}\n\nimpl Point {\n    pub fn origin() -> Point {\n        Point(x: 0, y: 0)\n    }\n\n    pub fn norm(self) -> Int {\n        self.x * self.x + self.y * self.y\n    }\n}\n\n/// Scales a length.\npub pure fn scale(n: Int) -> Int {\n    n * 3\n}\n";
    let main = "import geom { Point, scale }\n\npub fn main() -> Int {\n    let p = Point.origin()\n    let n = p.norm()\n    scale(n)\n}\n";
    std::fs::write(dir.join("geom.mr"), geom).unwrap();
    std::fs::write(dir.join("app.mr"), main).unwrap();
    std::fs::write(dir.join("morrow.toml"), "[libs]\ngeom = \"geom.mr\"\n").unwrap();
    let uri = morrow_lsp::pos::path_to_uri(&dir.join("app.mr"));
    let typed = main.replace(
        "    let n = p.norm()\n",
        "    let n = p.norm()\n    Point.\n    p.\n    \n",
    );

    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(&uri, main);
    let h_scale = session.at("textDocument/hover", &uri, 0, 23, "");
    let def_point = session.at("textDocument/definition", &uri, 0, 15, "");
    session.change(&uri, 2, &typed);
    let c_type = session.at("textDocument/completion", &uri, 5, 10, "");
    let c_value = session.at("textDocument/completion", &uri, 6, 6, "");
    let c_general = session.at("textDocument/completion", &uri, 7, 4, "");
    let out = session.finish();

    let value = s(out.result(h_scale), &["contents", "value"]);
    assert!(value.contains("pure fn scale(n: Int) -> Int"), "{value}");
    assert!(value.contains("Scales a length."), "{value}");
    let target = out.result(def_point);
    assert!(s(target, &["uri"]).ends_with("geom.mr"), "{target}");
    assert_eq!(start(target.get("range").unwrap()), (0, 11));

    let items = |id| arr(out.result(id).get("items").unwrap()).to_vec();
    let on_type = items(c_type);
    let on_type = labels(&on_type);
    assert!(on_type.contains(&"origin"), "{on_type:?}");
    assert!(on_type.contains(&"norm"), "{on_type:?}");

    let on_value = items(c_value);
    let on_value = labels(&on_value);
    assert!(
        on_value.contains(&"x") && on_value.contains(&"norm"),
        "{on_value:?}"
    );
    assert!(!on_value.contains(&"origin"), "{on_value:?}");

    let general = items(c_general);
    let general_labels = labels(&general);
    for name in ["Point", "scale", "pure", "uses", "impl", "p", "n"] {
        assert!(
            general_labels.contains(&name),
            "{name} missing from {general_labels:?}"
        );
    }
    assert!(!general_labels.contains(&"origin"), "{general_labels:?}");
    assert!(!general_labels.contains(&"norm"), "{general_labels:?}");
    let scale = general
        .iter()
        .find(|i| s(i, &["label"]) == "scale")
        .unwrap();
    assert_eq!(s(scale, &["detail"]), "pure fn scale(n: Int) -> Int");
}

// ----- v0.12: refined types, host policies, and contracts -------------------------------------

/// `(line, character)` of the first occurrence of `needle` in `text` (ASCII text only).
fn pos_of(text: &str, needle: &str) -> (i64, i64) {
    let off = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not in text"));
    let before = text.get(..off).unwrap();
    let line = before.matches('\n').count();
    let col = off - before.rfind('\n').map_or(0, |i| i + 1);
    (i64::try_from(line).unwrap(), i64::try_from(col).unwrap())
}

/// The single published diagnostic with `code` in the latest publication for `uri`.
fn only_diagnostic<'a>(out: &'a Output, uri: &str, code: &str) -> &'a JsonValue {
    let published = out.diagnostics(uri);
    let diags = published.last().unwrap();
    let matching: Vec<&JsonValue> = diags.iter().filter(|d| s(d, &["code"]) == code).collect();
    assert_eq!(matching.len(), 1, "expected one {code} in {diags:?}");
    matching[0]
}

const HOST_POLICY: &str = "\
pub record PostReplyInput {
    ticket_id: String,
    body: String,
    visibility: PostReplyInputVisibility = PostReplyInputVisibility::Public,
}

pub enum PostReplyInputVisibility {
    Public,
    Internal,
}

pub type InternalNote = PostReplyInput
    where self.visibility == PostReplyInputVisibility::Internal
    else \"an internal note could become public\"

pub extern fn post_note(input: InternalNote) -> Bool

pub fn escalate(ticket: String) -> Bool {
    post_note(PostReplyInput(ticket_id: ticket, body: \"Escalated to tier 2\"))
}
";

#[test]
fn host_policy_violation_publishes_e0412_with_machine_applicable_fix() {
    let call = "PostReplyInput(ticket_id: ticket";
    let (line, character) = pos_of(HOST_POLICY, call);
    let fixed = HOST_POLICY.replace(
        "body: \"Escalated to tier 2\")",
        "body: \"Escalated to tier 2\", visibility: PostReplyInputVisibility::Internal)",
    );
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(URI, HOST_POLICY);
    let actions = session.request(
        "textDocument/codeAction",
        &format!(
            r#"{{"textDocument":{{"uri":"{URI}"}},"range":{{"start":{{"line":{line},"character":{character}}},"end":{{"line":{line},"character":{character}}}}},"context":{{"diagnostics":[]}}}}"#
        ),
    );
    session.change(URI, 2, &fixed);
    let out = session.finish();

    let published = out.diagnostics(URI);
    let first = published.first().unwrap();
    let e0412 = first
        .iter()
        .find(|d| s(d, &["code"]) == "E0412")
        .unwrap_or_else(|| panic!("no E0412 in {first:?}"));
    assert_eq!(n(e0412, &["severity"]), 1);
    assert_eq!(s(e0412, &["source"]), "morrow");
    let message = s(e0412, &["message"]);
    assert!(
        message.starts_with("an internal note could become public"),
        "{message}"
    );
    assert!(
        message.contains(
            "help: add the required field visibility: PostReplyInputVisibility::Internal,"
        ),
        "{message}"
    );
    assert_eq!(start(e0412.get("range").unwrap()), (line, character));
    let related = arr(e0412.get("relatedInformation").unwrap());
    let policy = related
        .iter()
        .find(|r| s(r, &["message"]) == "host policy `InternalNote` declared here")
        .unwrap_or_else(|| panic!("no policy label in {related:?}"));
    assert_eq!(
        start(policy.path(&["location", "range"]).unwrap()),
        pos_of(HOST_POLICY, "where self.visibility")
    );

    let actions = arr(out.result(actions));
    let fix = actions
        .iter()
        .find(|a| s(a, &["title"]).contains("visibility"))
        .unwrap_or_else(|| panic!("no E0412 fix in {actions:?}"));
    assert_eq!(s(fix, &["kind"]), "quickfix");
    assert_eq!(fix.get("isPreferred"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        s(&arr(fix.get("diagnostics").unwrap())[0], &["code"]),
        "E0412"
    );
    let edits = arr(fix.path(&["edit", "changes", URI]).unwrap());
    assert_eq!(edits.len(), 1);
    assert_eq!(
        s(&edits[0], &["newText"]),
        ", visibility: PostReplyInputVisibility::Internal"
    );
    let range = edits[0].get("range").unwrap();
    let insert_at = pos_of(HOST_POLICY, "))\n}\n");
    assert_eq!(start(range), insert_at);
    assert_eq!(
        (n(range, &["end", "line"]), n(range, &["end", "character"])),
        insert_at
    );

    // Applying the fix clears the diagnostic.
    let last = published.last().unwrap();
    assert!(last.is_empty(), "{last:?}");
}

#[test]
fn refinement_and_contract_violations_publish_exact_diagnostics() {
    let percent = "\
type Percent = Int where self >= 0 && self <= 100

fn scale(p: Percent) -> Int {
    p * 2
}

pub fn main() -> Int {
    scale(150)
}
";
    let port = "\
type Port = Int where self >= 1 && self <= 65535

fn listen(p: Port) -> Int {
    p
}

pub fn run(x: Int) -> Int {
    listen(x)
}
";
    let requires = "\
fn checked_div(a: Int, b: Int) -> Int
    requires b != 0 else \"b must not be zero\"
{
    a / b
}

pub fn bad() -> Int {
    checked_div(1, 0)
}
";
    let ensures = "\
fn clamp(x: Int) -> Int
    ensures result >= 0
{
    if x < 0 {
        return -1
    }
    x
}
";
    let docs = [
        ("untitled:percent", percent),
        ("untitled:port", port),
        ("untitled:requires", requires),
        ("untitled:ensures", ensures),
    ];
    let mut session = Session::new();
    session.initialize("{}", "[]");
    for (uri, text) in docs {
        session.open(uri, text);
    }
    let out = session.finish();

    let related_message =
        |d: &JsonValue| s(&arr(d.get("relatedInformation").unwrap())[0], &["message"]).to_owned();
    let related_start = |d: &JsonValue| {
        start(
            arr(d.get("relatedInformation").unwrap())[0]
                .path(&["location", "range"])
                .unwrap(),
        )
    };

    // E0410: a definite violation names the value and the refinement.
    let d = only_diagnostic(&out, "untitled:percent", "E0410");
    assert_eq!(n(d, &["severity"]), 1);
    let message = s(d, &["message"]);
    assert!(
        message.starts_with("value does not satisfy refined type `Percent`"),
        "{message}"
    );
    assert_eq!(start(d.get("range").unwrap()), pos_of(percent, "150"));
    assert_eq!(related_message(d), "refined type `Percent` declared here");
    assert_eq!(related_start(d), pos_of(percent, "where self"));

    // E0410: an unproven value points at the `Type.of` smart constructor.
    let d = only_diagnostic(&out, "untitled:port", "E0410");
    let message = s(d, &["message"]);
    assert!(
        message.starts_with("cannot prove value satisfies refined type `Port`"),
        "{message}"
    );
    assert!(
        message.contains("help: check the value at runtime with `Port.of(value)`"),
        "{message}"
    );
    assert_eq!(start(d.get("range").unwrap()), pos_of(port, "x)\n}"));

    // E0420: a call that always breaks the callee's precondition uses its `else` message.
    let d = only_diagnostic(&out, "untitled:requires", "E0420");
    let message = s(d, &["message"]);
    assert!(message.starts_with("b must not be zero"), "{message}");
    assert!(
        message.contains("help: change the arguments so the precondition holds"),
        "{message}"
    );
    assert_eq!(
        start(d.get("range").unwrap()),
        pos_of(requires, "checked_div(1, 0)")
    );
    assert_eq!(related_message(d), "precondition declared here");
    assert_eq!(related_start(d), pos_of(requires, "requires b"));

    // E0421: a return value that always breaks the postcondition.
    let d = only_diagnostic(&out, "untitled:ensures", "E0421");
    let message = s(d, &["message"]);
    assert!(
        message.starts_with("this return value violates the postcondition of `clamp`"),
        "{message}"
    );
    assert_eq!(start(d.get("range").unwrap()), pos_of(ensures, "-1"));
    assert_eq!(related_message(d), "postcondition declared here");
    assert_eq!(related_start(d), pos_of(ensures, "ensures result"));
}

#[test]
fn completion_offers_contract_keywords_assume_in_tests_and_refined_of() {
    let text = "\
type Percent = Int where self >= 0 && self <= 100

type Plain = Int

pub fn main(x: Int) -> Int {
    let p = Percent.
    let q = Plain.
    0
}

test \"percent\"(x: Int) {
    
}
";
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(URI, text);
    // Just past the `.` of `Percent.` and `Plain.`.
    let after_dot = |needle: &str| {
        let (line, col) = pos_of(text, needle);
        let col = col + i64::try_from(needle.len()).unwrap() - 1;
        (u32::try_from(line).unwrap(), u32::try_from(col).unwrap())
    };
    let (line, col) = after_dot("Percent.\n");
    let c_refined = session.at("textDocument/completion", URI, line, col, "");
    let (line, col) = after_dot("Plain.\n");
    let c_plain = session.at("textDocument/completion", URI, line, col, "");
    let c_fn = session.at("textDocument/completion", URI, 7, 4, "");
    let c_test = session.at("textDocument/completion", URI, 11, 4, "");
    let out = session.finish();

    let items = |id| arr(out.result(id).get("items").unwrap()).to_vec();
    let refined = items(c_refined);
    let of = refined
        .iter()
        .find(|i| s(i, &["label"]) == "of")
        .unwrap_or_else(|| panic!("no `of` in {refined:?}"));
    assert_eq!(s(of, &["detail"]), "fn of(value: Int) -> Option<Percent>");
    assert!(!labels(&items(c_plain)).contains(&"of"));

    let in_fn = items(c_fn);
    let in_fn = labels(&in_fn);
    for keyword in ["where", "requires", "ensures"] {
        assert!(in_fn.contains(&keyword), "{keyword} missing from {in_fn:?}");
    }
    assert!(!in_fn.contains(&"assume"), "{in_fn:?}");

    let in_test = items(c_test);
    let assume = in_test
        .iter()
        .find(|i| s(i, &["label"]) == "assume")
        .unwrap_or_else(|| panic!("no `assume` in {in_test:?}"));
    assert!(s(assume, &["detail"]).starts_with("fn assume(cond: Bool)"));
}

#[test]
fn completion_offers_of_on_imported_refined_aliases() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("morrow-lsp-v012");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let net = "pub type Port = Int where self >= 1 && self <= 65535\n\npub type Raw = Int\n";
    let main = "import net\nimport net { Port }\n\npub fn main() -> Int {\n    0\n}\n";
    std::fs::write(dir.join("net.mr"), net).unwrap();
    std::fs::write(dir.join("app.mr"), main).unwrap();
    std::fs::write(dir.join("morrow.toml"), "[libs]\nnet = \"net.mr\"\n").unwrap();
    let uri = morrow_lsp::pos::path_to_uri(&dir.join("app.mr"));
    let typed = main.replace("    0\n", "    net.Port.\n    Port.\n    net.Raw.\n    0\n");

    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(&uri, main);
    session.change(&uri, 2, &typed);
    let c_qualified = session.at("textDocument/completion", &uri, 4, 13, "");
    let c_selective = session.at("textDocument/completion", &uri, 5, 9, "");
    let c_plain = session.at("textDocument/completion", &uri, 6, 12, "");
    let out = session.finish();

    let items = |id| arr(out.result(id).get("items").unwrap()).to_vec();
    for id in [c_qualified, c_selective] {
        let found = items(id);
        let of = found
            .iter()
            .find(|i| s(i, &["label"]) == "of")
            .unwrap_or_else(|| panic!("no `of` in {found:?}"));
        assert_eq!(s(of, &["detail"]), "fn of(value: Int) -> Option<Port>");
    }
    assert!(!labels(&items(c_plain)).contains(&"of"));
}

// ----- typed patches ---------------------------------------------------------------------------

const PATCH: &str = "record Web {\n    host: String,\n    port: Int = 80,\n}\n\n\
/// Sparse Web changes.\npub patch WebPatch for Web\n\n\
pub fn main() -> Web {\n    let p = WebPatch(host: Some(\"x\"))\n    p.apply(Web(host: \"a\"))\n}\n";

/// Each edit's `(line, character, replaced length)`, sorted.
fn edit_sites(rename: &JsonValue, uri: &str) -> Vec<(i64, i64, i64)> {
    let mut sites: Vec<(i64, i64, i64)> = arr(rename.path(&["changes", uri]).unwrap())
        .iter()
        .map(|e| {
            let range = e.get("range").unwrap();
            let (line, col) = start(range);
            assert_eq!(n(range, &["end", "line"]), line, "edit spans lines: {e}");
            (line, col, n(range, &["end", "character"]) - col)
        })
        .collect();
    sites.sort_unstable();
    sites
}

#[test]
fn patches_navigate_rename_and_outline_through_their_lowering() {
    let uri = "file:///tmp/morrow-lsp-test/patch.mr";
    let mut session = Session::new();
    session.initialize("{}", "[]");
    session.open(uri, PATCH);
    // Position one character into the first occurrence of `needle`.
    let inside = |needle: &str| {
        let (line, col) = pos_of(PATCH, needle);
        (
            u32::try_from(line).unwrap(),
            u32::try_from(col).unwrap() + 1,
        )
    };
    let (l, c) = inside("WebPatch for");
    let patch_hover = session.at("textDocument/hover", uri, l, c, "");
    let (l, c) = inside("WebPatch(host");
    let use_def = session.at("textDocument/definition", uri, l, c, "");
    let (l, c) = inside("host: \"a\"");
    let rename_field = session.at("textDocument/rename", uri, l, c, r#","newName":"name""#);
    let (l, c) = inside("Web(host");
    let rename_record = session.at("textDocument/rename", uri, l, c, r#","newName":"Site""#);
    let symbols = session.request(
        "textDocument/documentSymbol",
        &format!(r#"{{"textDocument":{{"uri":"{uri}"}}}}"#),
    );
    session.change(
        uri,
        2,
        "record Web { host: String }\npatch WebPatch for Missing\n",
    );
    let out = session.finish();

    assert_eq!(start(out.result(use_def).get("range").unwrap()), (6, 10));
    let hover = s(out.result(patch_hover), &["contents", "value"]);
    assert!(
        hover.contains("record WebPatch { host: Option<String>, port: Option<Int> }"),
        "{hover}"
    );
    assert!(hover.contains("Sparse Web changes."), "{hover}");

    // Renaming the target field renames the mirrored patch field's uses too.
    assert_eq!(
        edit_sites(out.result(rename_field), uri),
        [(1, 4, 4), (9, 21, 4), (10, 16, 4)]
    );
    assert_eq!(
        edit_sites(out.result(rename_record), uri),
        [(0, 7, 3), (6, 23, 3), (8, 17, 3), (10, 12, 3)]
    );

    let symbols = arr(out.result(symbols));
    let names: Vec<&str> = symbols.iter().map(|s_| s(s_, &["name"])).collect();
    assert_eq!(names, ["Web", "WebPatch", "apply", "main"]);
    assert_eq!(
        s(&symbols[2], &["detail"]),
        "pure fn WebPatch.apply(self, base: Web) -> Web"
    );
    let fields: Vec<&str> = arr(symbols[0].get("children").unwrap())
        .iter()
        .map(|c| s(c, &["name"]))
        .collect();
    assert_eq!(fields, ["host", "port"]);

    let diagnostics = out.diagnostics(uri);
    let last = diagnostics.last().unwrap();
    assert_eq!(last.len(), 1, "{last:?}");
    assert_eq!(s(&last[0], &["code"]), "E0103");
    assert_eq!(start(last[0].get("range").unwrap()), (1, 19));
}
