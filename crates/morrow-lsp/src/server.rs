//! Document store, analysis pipeline, and JSON-RPC dispatch.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use morrow::{FuzzOptions, TestReport, run_tests_with};

/// Property tests in the editor run a small sample with a short shrink budget, so analysis
/// after each save stays fast; `morrow test --fuzz` runs the full budget.
const EDITOR_FUZZ: FuzzOptions = FuzzOptions {
    seed: morrow::fuzz::DEFAULT_SEED,
    cases: 8,
    shrink_limit: 32,
};
use morrow_compiler::{Analysis, CompileOptions, ModuleAnalysis, SymbolInfo, analyze};
use morrow_core::{
    CompileLimits, Diagnostic, Limits, Severity, SourceId, SourceSet, Span, is_reserved_std_module,
};

use crate::handlers;
use crate::json::JsonValue;
use crate::pos::{self, Encoding};

/// JSON-RPC error codes used by the server.
pub mod codes {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const SERVER_NOT_INITIALIZED: i64 = -32002;
    pub const REQUEST_FAILED: i64 = -32803;
}

/// A JSON-RPC error response payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(codes::INVALID_PARAMS, message)
    }
}

/// An open editor buffer.
#[derive(Debug, Clone)]
pub struct Document {
    pub text: String,
    pub version: Option<i64>,
    pub path: Option<PathBuf>,
}

/// Analysis results for one open document, taken at its latest version.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub uri: String,
    pub encoding: Encoding,
    pub sources: SourceSet,
    pub root: String,
    pub root_id: SourceId,
    pub analysis: Analysis,
    pub tests: Option<TestReport>,
    /// URI of every source that has one (the root, open buffers, files on disk).
    pub uris: BTreeMap<SourceId, String>,
}

impl Snapshot {
    /// Text of source `id`, or `""`.
    pub fn source_text(&self, id: SourceId) -> &str {
        self.sources.get_by_id(id).map_or("", |f| f.text.as_str())
    }

    /// Text of the document itself.
    pub fn text(&self) -> &str {
        self.source_text(self.root_id)
    }

    /// Semantic index of the document's own module.
    pub fn module(&self) -> Option<&ModuleAnalysis> {
        self.analysis.module(self.root_id)
    }

    pub fn module_by_name(&self, name: &str) -> Option<&ModuleAnalysis> {
        self.analysis.modules.iter().find(|m| m.module_name == name)
    }

    /// Whether source `id` is a bundled `std.*` module.
    pub fn is_std(&self, id: SourceId) -> bool {
        self.sources
            .get_by_id(id)
            .is_some_and(|f| is_reserved_std_module(&f.name))
    }

    /// The defined symbol whose name span is `def_span` in module `module`.
    pub fn symbol_defined_at(&self, module: &str, def_span: Span) -> Option<&SymbolInfo> {
        self.module_by_name(module)
            .and_then(|m| m.symbols.iter().find(|s| s.def_span == def_span))
    }

    pub fn uri_of(&self, id: SourceId) -> Option<&str> {
        self.uris.get(&id).map(String::as_str)
    }

    /// LSP range of `span` in its own source.
    pub fn range(&self, span: Span) -> JsonValue {
        let text = self.source_text(span.source);
        pos::range(
            text,
            usize::try_from(span.start).unwrap_or(usize::MAX),
            usize::try_from(span.end).unwrap_or(usize::MAX),
            self.encoding,
        )
    }

    /// LSP location of `span`, if its source has a URI.
    pub fn location(&self, span: Span) -> Option<JsonValue> {
        let uri = self.uri_of(span.source)?;
        Some(JsonValue::object([
            ("uri", JsonValue::from(uri)),
            ("range", self.range(span)),
        ]))
    }

    /// Byte offset of an LSP position in the document.
    pub fn offset_of(&self, position: &JsonValue) -> Option<usize> {
        let p = pos::Position::from_json(position)?;
        Some(pos::offset(self.text(), p, self.encoding))
    }
}

/// User settings from `initializationOptions` and `workspace/didChangeConfiguration`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// `inlayHints.enable`: emit `: Type` hints for unannotated `let` bindings.
    pub inlay_hints_enabled: bool,
    /// `tests.runOnSave`: run a clean buffer's tests in-process after each analysis.
    pub tests_run_on_save: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            inlay_hints_enabled: true,
            tests_run_on_save: true,
        }
    }
}

/// Server-wide state.
#[derive(Debug, Default)]
pub struct Server {
    pub encoding: Encoding,
    pub settings: Settings,
    pub docs: BTreeMap<String, Document>,
    pub snapshots: BTreeMap<String, Snapshot>,
    initialized: bool,
    shutdown_requested: bool,
    outgoing: Vec<JsonValue>,
}

/// Whether the message loop should keep reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Continue,
    Exit,
}

fn response(id: JsonValue, result: Result<JsonValue, RpcError>) -> JsonValue {
    let mut pairs = vec![("jsonrpc", JsonValue::from("2.0")), ("id", id)];
    match result {
        Ok(value) => pairs.push(("result", value)),
        Err(err) => pairs.push((
            "error",
            JsonValue::object([
                ("code", JsonValue::from(err.code)),
                ("message", JsonValue::from(err.message)),
            ]),
        )),
    }
    JsonValue::object(pairs)
}

/// Read a boolean setting from `section.key`, also accepting a flat `"section.key"` member.
fn setting(value: &JsonValue, section: &str, key: &str) -> Option<bool> {
    value
        .path(&[section, key])
        .and_then(JsonValue::as_bool)
        .or_else(|| {
            value
                .get(&format!("{section}.{key}"))
                .and_then(JsonValue::as_bool)
        })
}

/// Canonical form of `path` for override lookups.
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether `name` is a usable module name (dotted identifiers, not `std`).
fn is_module_name(name: &str) -> bool {
    !is_reserved_std_module(name)
        && !name.is_empty()
        && name.split('.').all(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

impl Server {
    pub fn new() -> Self {
        Self::default()
    }

    /// Messages produced since the last call.
    pub fn take_outgoing(&mut self) -> Vec<JsonValue> {
        std::mem::take(&mut self.outgoing)
    }

    fn notify(&mut self, method: &str, params: JsonValue) {
        self.outgoing.push(JsonValue::object([
            ("jsonrpc", JsonValue::from("2.0")),
            ("method", JsonValue::from(method)),
            ("params", params),
        ]));
    }

    /// Queue an error response for a message that could not be read or parsed.
    pub fn reject(&mut self, code: i64, message: &str) {
        self.outgoing
            .push(response(JsonValue::Null, Err(RpcError::new(code, message))));
    }

    /// Handle one decoded JSON-RPC message.
    pub fn handle(&mut self, message: &JsonValue) -> Control {
        let Some(method) = message.get("method").and_then(JsonValue::as_str) else {
            // A response to a server-initiated request (none are sent) or garbage.
            if message.get("id").is_none() {
                self.reject(codes::INVALID_REQUEST, "message has no method");
            }
            return Control::Continue;
        };
        let params = message.get("params").cloned().unwrap_or_default();
        if method == "exit" {
            return Control::Exit;
        }
        if let Some(id) = message.get("id") {
            let result = self.request(method, &params);
            self.outgoing.push(response(id.clone(), result));
        } else if self.initialized && !self.shutdown_requested {
            self.notification(method, &params);
        }
        Control::Continue
    }

    fn request(&mut self, method: &str, params: &JsonValue) -> Result<JsonValue, RpcError> {
        if method == "initialize" {
            if self.initialized {
                return Err(RpcError::new(
                    codes::INVALID_REQUEST,
                    "server is already initialized",
                ));
            }
            return Ok(self.initialize(params));
        }
        if !self.initialized {
            return Err(RpcError::new(
                codes::SERVER_NOT_INITIALIZED,
                "server is not initialized",
            ));
        }
        if self.shutdown_requested {
            return Err(RpcError::new(
                codes::INVALID_REQUEST,
                "server is shutting down",
            ));
        }
        match method {
            "shutdown" => {
                self.shutdown_requested = true;
                Ok(JsonValue::Null)
            }
            "textDocument/hover" => handlers::hover(self, params),
            "textDocument/definition" => handlers::definition(self, params),
            "textDocument/references" => handlers::references(self, params),
            "textDocument/prepareRename" => handlers::prepare_rename(self, params),
            "textDocument/rename" => handlers::rename(self, params),
            "textDocument/completion" => crate::completion::completion(self, params),
            "textDocument/documentSymbol" => handlers::document_symbols(self, params),
            "textDocument/codeAction" => handlers::code_actions(self, params),
            "textDocument/codeLens" => handlers::code_lenses(self, params),
            "textDocument/inlayHint" => handlers::inlay_hints(self, params),
            "textDocument/formatting" => handlers::formatting(self, params),
            _ => Err(RpcError::new(
                codes::METHOD_NOT_FOUND,
                format!("unsupported method `{method}`"),
            )),
        }
    }

    fn initialize(&mut self, params: &JsonValue) -> JsonValue {
        let utf8 = params
            .path(&["capabilities", "general", "positionEncodings"])
            .and_then(JsonValue::as_array)
            .is_some_and(|encs| encs.iter().any(|e| e.as_str() == Some("utf-8")));
        self.encoding = if utf8 {
            Encoding::Utf8
        } else {
            Encoding::Utf16
        };
        if let Some(options) = params.get("initializationOptions") {
            self.apply_settings(options);
        }
        self.initialized = true;
        let t = JsonValue::Bool(true);
        JsonValue::object([
            (
                "capabilities",
                JsonValue::object([
                    ("positionEncoding", JsonValue::from(self.encoding.as_str())),
                    (
                        "textDocumentSync",
                        JsonValue::object([
                            ("openClose", t.clone()),
                            ("change", JsonValue::from(1_u32)),
                            (
                                "save",
                                JsonValue::object([("includeText", JsonValue::Bool(false))]),
                            ),
                        ]),
                    ),
                    ("hoverProvider", t.clone()),
                    ("definitionProvider", t.clone()),
                    ("referencesProvider", t.clone()),
                    (
                        "renameProvider",
                        JsonValue::object([("prepareProvider", t.clone())]),
                    ),
                    (
                        "completionProvider",
                        JsonValue::object([
                            (
                                "triggerCharacters",
                                JsonValue::Array(vec![".".into(), ":".into()]),
                            ),
                            ("resolveProvider", JsonValue::Bool(false)),
                        ]),
                    ),
                    ("documentSymbolProvider", t.clone()),
                    (
                        "codeActionProvider",
                        JsonValue::object([(
                            "codeActionKinds",
                            JsonValue::Array(vec!["quickfix".into()]),
                        )]),
                    ),
                    (
                        "codeLensProvider",
                        JsonValue::object([("resolveProvider", JsonValue::Bool(false))]),
                    ),
                    ("inlayHintProvider", t.clone()),
                    ("documentFormattingProvider", t),
                ]),
            ),
            (
                "serverInfo",
                JsonValue::object([
                    ("name", JsonValue::from("morrow-lsp")),
                    ("version", JsonValue::from(env!("CARGO_PKG_VERSION"))),
                ]),
            ),
        ])
    }

    /// Apply `inlayHints.enable` and `tests.runOnSave`, optionally nested under `morrow`.
    fn apply_settings(&mut self, value: &JsonValue) {
        let value = value.get("morrow").unwrap_or(value);
        if let Some(enable) = setting(value, "inlayHints", "enable") {
            self.settings.inlay_hints_enabled = enable;
        }
        if let Some(run) = setting(value, "tests", "runOnSave") {
            self.settings.tests_run_on_save = run;
        }
    }

    fn notification(&mut self, method: &str, params: &JsonValue) {
        let uri = params
            .path(&["textDocument", "uri"])
            .and_then(JsonValue::as_str)
            .map(str::to_owned);
        let version = params
            .path(&["textDocument", "version"])
            .and_then(JsonValue::as_i64);
        match (method, uri) {
            ("textDocument/didOpen", Some(uri)) => {
                let text = params
                    .path(&["textDocument", "text"])
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned();
                let path = pos::uri_to_path(&uri);
                self.docs.insert(
                    uri.clone(),
                    Document {
                        text,
                        version,
                        path,
                    },
                );
                self.refresh(&uri);
            }
            ("textDocument/didChange", Some(uri)) => {
                let changes = params.get("contentChanges").and_then(JsonValue::as_array);
                let Some(doc) = self.docs.get_mut(&uri) else {
                    return;
                };
                for change in changes.unwrap_or_default() {
                    let Some(text) = change.get("text").and_then(JsonValue::as_str) else {
                        continue;
                    };
                    match change
                        .get("range")
                        .and_then(|r| pos::offsets(&doc.text, r, self.encoding))
                    {
                        // Full sync is advertised, but apply ranged edits correctly anyway.
                        Some((start, end)) => {
                            if doc.text.is_char_boundary(start) && doc.text.is_char_boundary(end) {
                                doc.text.replace_range(start..end, text);
                            }
                        }
                        None => text.clone_into(&mut doc.text),
                    }
                }
                doc.version = version.or(doc.version);
                self.refresh(&uri);
            }
            ("textDocument/didSave", Some(uri)) => {
                if let (Some(text), Some(doc)) = (
                    params.get("text").and_then(JsonValue::as_str),
                    self.docs.get_mut(&uri),
                ) {
                    text.clone_into(&mut doc.text);
                }
                self.refresh(&uri);
            }
            ("textDocument/didClose", Some(uri)) => {
                self.docs.remove(&uri);
                self.snapshots.remove(&uri);
                self.notify(
                    "textDocument/publishDiagnostics",
                    JsonValue::object([
                        ("uri", JsonValue::from(uri)),
                        ("diagnostics", JsonValue::Array(Vec::new())),
                    ]),
                );
            }
            ("workspace/didChangeConfiguration", _) => {
                if let Some(settings) = params.get("settings") {
                    self.apply_settings(settings);
                }
                let uris: Vec<String> = self.docs.keys().cloned().collect();
                for uri in uris {
                    self.refresh(&uri);
                }
            }
            _ => {}
        }
    }

    /// Re-analyze `uri`, cache the snapshot, and publish its diagnostics.
    fn refresh(&mut self, uri: &str) {
        let Some(doc) = self.docs.get(uri) else {
            return;
        };
        let version = doc.version;
        let snapshot = build_snapshot(uri, doc, &self.docs, self);
        let diagnostics = handlers::publish_diagnostics(&snapshot);
        self.snapshots.insert(uri.to_owned(), snapshot);
        let mut pairs = vec![
            ("uri", JsonValue::from(uri)),
            ("diagnostics", JsonValue::Array(diagnostics)),
        ];
        if let Some(v) = version {
            pairs.push(("version", JsonValue::from(v)));
        }
        self.notify("textDocument/publishDiagnostics", JsonValue::object(pairs));
    }
}

/// Module name for a document analyzed on its own.
fn standalone_name(doc: &Document) -> String {
    doc.path
        .as_deref()
        .and_then(Path::file_stem)
        .and_then(|s| s.to_str())
        .filter(|s| is_module_name(s))
        .unwrap_or("main")
        .to_owned()
}

/// Sources for `doc`: its project (with open buffers overriding disk), or the buffer alone.
fn build_sources(doc: &Document, docs: &BTreeMap<String, Document>) -> (SourceSet, String) {
    if let Some(path) = &doc.path {
        let overrides: BTreeMap<PathBuf, String> = docs
            .values()
            .filter_map(|d| d.path.as_deref().map(|p| (canonical(p), d.text.clone())))
            .collect();
        if let Ok((mut sources, root, _manifest)) =
            morrow_project::discover_sources(path, &doc.text, &overrides, &[])
            && sources.get_by_name(&root).is_some()
            && morrow_std::install(&mut sources).is_ok()
        {
            return (sources, root);
        }
    }
    let name = standalone_name(doc);
    let mut sources = SourceSet::new();
    let _ = match &doc.path {
        Some(path) => {
            sources.add_with_origin(name.clone(), doc.text.clone(), path.display().to_string())
        }
        None => sources.add(name.clone(), doc.text.clone()),
    };
    let _ = morrow_std::install(&mut sources);
    (sources, name)
}

/// URIs of every non-`std` source, preferring the exact URI of an open buffer.
fn source_uris(
    uri: &str,
    root_id: SourceId,
    sources: &SourceSet,
    docs: &BTreeMap<String, Document>,
) -> BTreeMap<SourceId, String> {
    let open: BTreeMap<PathBuf, &str> = docs
        .iter()
        .filter_map(|(u, d)| d.path.as_deref().map(|p| (canonical(p), u.as_str())))
        .collect();
    let mut uris = BTreeMap::new();
    for file in sources.files() {
        if file.id == root_id {
            uris.insert(file.id, uri.to_owned());
        } else if !is_reserved_std_module(&file.name)
            && let Some(origin) = &file.origin
        {
            let path = PathBuf::from(origin);
            let found = open
                .get(&canonical(&path))
                .map_or_else(|| pos::path_to_uri(&path), |u| (*u).to_owned());
            uris.insert(file.id, found);
        }
    }
    uris
}

fn build_snapshot(
    uri: &str,
    doc: &Document,
    docs: &BTreeMap<String, Document>,
    server: &Server,
) -> Snapshot {
    let (sources, root) = build_sources(doc, docs);
    let root_id = sources.get_by_name(&root).map(|f| f.id).unwrap_or_default();
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests: true,
    };
    let analysis = analyze(&sources, &root, &options);
    let has_errors = analysis
        .diagnostics
        .iter()
        .any(|d: &Diagnostic| d.severity == Severity::Error);
    let has_tests = analysis
        .module(root_id)
        .is_some_and(|m| !m.tests.is_empty());
    let tests = (server.settings.tests_run_on_save && !has_errors && has_tests)
        .then(|| morrow::compile_with_options(&sources, &root, &options).ok())
        .flatten()
        .map(|program| run_tests_with(&program, Limits::default(), &EDITOR_FUZZ));
    let uris = source_uris(uri, root_id, &sources, docs);
    Snapshot {
        uri: uri.to_owned(),
        encoding: server.encoding,
        sources,
        root,
        root_id,
        analysis,
        tests,
        uris,
    }
}
