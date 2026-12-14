//! First-class configuration evaluation: run a pure export, materialize its typed value as
//! JSON, YAML, TOML, or KDL, diff two configs semantically, and describe their shape as JSON
//! Schema.
//!
//! A config export is *pure* when no host function is reachable from it. Purity is checked
//! statically with [`export_reaches`] before a single instruction runs, so a config can never
//! touch the host, the filesystem, or the network.
//!
//! # Strict input
//!
//! Enable the `strict-config` feature for source defaults, typed layers, input
//! history and a reusable pure session. A call to `compose` prepares arguments.
//! Call the export to check guest refinements and contracts.
//!
//! ```
//! # #[cfg(feature = "strict-config")]
//! # fn example() -> Result<(), Box<dyn std::error::Error>> {
//! use morrow::{Limits, SourceSet, config::{ConfigLayer, ConfigProgram, ConfigSession}};
//! let mut sources = SourceSet::new();
//! sources.add("app", "record App { jobs: Int = 4 } pub pure fn main(app: App) -> Int { app.jobs }")?;
//! let config = ConfigProgram::compile(&sources, "app", &Default::default())?;
//! let layer = ConfigLayer { name: "local", json: r#"{"app":{}}"# };
//! let input = config.compose("main", &[layer], Default::default())?;
//! let mut session = ConfigSession::new(config.program().clone(), 8);
//! let (run, _) = session.eval("main", &input.args, Limits::default())?;
//! assert_eq!(run.value, morrow::HostValue::Int(4));
//! # Ok(())
//! # }
//! # #[cfg(feature = "strict-config")]
//! # example().unwrap();
//! ```
//!
//! # Typed JSON
//!
//! Values are rendered with the same mapping as Morrow's `json.encode` builtin:
//!
//! | Morrow type | JSON |
//! | --- | --- |
//! | `Unit` | `null` |
//! | `Bool`, `Int`, `Float`, `String` | boolean, integer, canonical number, string |
//! | `List<T>` | array |
//! | `Map<String, V>` / `Map<Int, V>` | object with keys in sorted order |
//! | `Option<T>` | `null` for `None`, otherwise the JSON of `T` |
//! | `Result<T, E>` | `{"Ok": t}` or `{"Err": e}` |
//! | record | object with fields in declaration order |
//! | enum | `"Variant"`, `{"Variant": v}`, or `{"Variant": [a, b]}` by payload arity |
//!
//! Every output is a pure function of the value: equal values always produce byte-identical
//! documents.

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;
use std::sync::Arc;

use morrow_bytecode::Program;
#[cfg(feature = "compiler")]
use morrow_core::CompileLimits;
use morrow_core::json::JsonWriter;
use morrow_core::sha256::sha256_hex;
use morrow_core::{
    HostValue, Limits, MapKey, MapKeyType, RenderOptions, SourceSet, Trap, TypeDef, TypeRef,
    canonicalize_float, format_float_canonical,
};
use morrow_vm::{Outcome, Vm};

use crate::json_read::{self, Json};
use crate::linker::{CallError, LinkError, Linker};
use crate::schema::export_reaches;
use crate::typed::{FromValue, ValueConversionError};
#[cfg(feature = "compiler")]
use crate::{CompileError, CompileOptions, compile_with_sources};

/// Keep typed conversion within the same depth budget as VM host values.
const MAX_DEPTH: u32 = morrow_core::limits::MAX_TYPE_DEPTH;

/// `$schema` of every document produced by [`json_schema_for_type`].
pub const JSON_SCHEMA_DRAFT: &str = "https://json-schema.org/draft/2020-12/schema";

#[cfg(feature = "config-cache")]
mod session;
#[cfg(feature = "config-cache")]
pub use session::{CacheStats, ConfigSession, Lookup};
#[cfg(feature = "strict-config")]
mod strict;
#[cfg(feature = "strict-config")]
pub use strict::{
    BranchEvidence, ComposeError, ComposeErrorKind, ComposeOptions, ConfigExplanation, ConfigInput,
    ConfigLayer, ConfigProgram, CounterfactualOutcome, ExplainBudget, InputEffect, InputOrigin,
    InputOriginKind, InterventionKind, LayerEffect, LayerOutputEffect, OUTPUT_EXPLANATION_FORMAT,
    OUTPUT_EXPLANATION_VERSION, OutputConstruction, OutputExplainOptions, OutputExplanation,
    SourceTraceStatus, validate_config_json,
};

// ----- formats ----------------------------------------------------------------------------

/// Output format of a materialized config value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigFormat {
    /// Compact canonical typed JSON.
    Json,
    /// Canonical typed JSON indented with two spaces.
    JsonPretty,
    /// YAML 1.2 (core schema) block style, quoting every YAML 1.1 trap.
    Yaml,
    /// TOML 1.0; the value must be a record or map.
    Toml,
    /// KDL v2; the value must be a record or map.
    Kdl,
}

impl ConfigFormat {
    /// Every format, in documentation order.
    pub const ALL: [Self; 5] = [
        Self::Json,
        Self::JsonPretty,
        Self::Yaml,
        Self::Toml,
        Self::Kdl,
    ];

    /// Parse a format name: `json`, `json-pretty`, `yaml` (or `yml`), `toml`, or `kdl`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "json" => Some(Self::Json),
            "json-pretty" | "pretty-json" => Some(Self::JsonPretty),
            "yaml" | "yml" => Some(Self::Yaml),
            "toml" => Some(Self::Toml),
            "kdl" => Some(Self::Kdl),
            _ => None,
        }
    }

    /// Canonical name, accepted by [`ConfigFormat::from_name`].
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::JsonPretty => "json-pretty",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::Kdl => "kdl",
        }
    }

    /// Line comment marker of the format (`#` or `//`), or `None` for JSON.
    pub const fn comment_prefix(self) -> Option<&'static str> {
        match self {
            Self::Json | Self::JsonPretty => None,
            Self::Yaml | Self::Toml => Some("#"),
            Self::Kdl => Some("//"),
        }
    }
}

impl fmt::Display for ConfigFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----- errors -----------------------------------------------------------------------------

/// Why a config could not be evaluated, converted, or rendered.
#[derive(Debug, Clone)]
pub enum ConfigError {
    /// The config source did not compile.
    #[cfg(feature = "compiler")]
    Compile(CompileError),
    /// The program has no export with this name.
    ExportNotFound(String),
    /// The export may call host functions, so it is not a pure config.
    ImpureExport {
        export: String,
        /// Sorted qualified names of every reachable `extern fn`.
        reaches: Vec<String>,
    },
    /// The export takes a different number of arguments.
    ArityMismatch {
        export: String,
        expected: usize,
        got: usize,
    },
    /// The run trapped.
    Trap(Trap),
    /// The export returned `Result::Err`; holds the error message.
    Domain(String),
    /// A value did not convert between Rust, JSON, and Morrow.
    Decode(ValueConversionError),
    /// The value cannot be written in the requested format.
    Format(String),
    /// The program could not be linked.
    Link(LinkError),
}

impl ConfigError {
    /// Render a human-readable report: compile diagnostics and traps with source snippets.
    pub fn render(&self, sources: Option<&SourceSet>, opts: RenderOptions) -> String {
        match self {
            #[cfg(feature = "compiler")]
            Self::Compile(err) => err.render(opts),
            Self::Trap(trap) => trap.render(sources, opts),
            other => format!("error: {other}\n"),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(feature = "compiler")]
            Self::Compile(err) => write!(f, "{err}"),
            Self::ExportNotFound(name) => write!(f, "export `{name}` not found"),
            Self::ImpureExport { export, reaches } => write!(
                f,
                "export `{export}` is not a pure config: it may call host functions {}",
                reaches
                    .iter()
                    .map(|name| format!("`{name}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::ArityMismatch {
                export,
                expected,
                got,
            } => write!(
                f,
                "export `{export}` takes {expected} argument(s), but {got} were given"
            ),
            Self::Trap(trap) => write!(f, "{trap}"),
            Self::Domain(message) => write!(f, "config returned an error: {message}"),
            Self::Decode(err) => write!(f, "{err}"),
            Self::Format(message) => f.write_str(message),
            Self::Link(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for ConfigError {}

fn decode_err(message: impl Into<String>) -> ConfigError {
    ConfigError::Decode(ValueConversionError::new(message))
}

// ----- evaluation -------------------------------------------------------------------------

/// Return type of `export` with an outer `Result<T, E>` unwrapped to `T`, as produced by
/// [`eval_pure_value`]. `None` when there is no such export.
pub fn export_output_type(program: &Program, export: &str) -> Option<TypeRef> {
    let (_, func) = program.find_export(export)?;
    Some(match &func.sig.ret {
        TypeRef::Result(ok, _) => ok.as_ref().clone(),
        other => other.clone(),
    })
}

/// Run the pure export `export` with `args` on a fresh VM and return its value.
///
/// Before running, checks that the export exists, that `args` has the right length, and that
/// no `extern fn` is reachable from it ([`ConfigError::ImpureExport`]). Externs declared by
/// the program but unreachable from `export` are linked as deferred, so they can never run.
///
/// When the export returns `Result<T, E>`, `Ok(v)` yields `v` and `Err(e)` yields
/// [`ConfigError::Domain`] (with `e` itself when it is a `String`).
pub fn eval_pure_value(
    program: &Arc<Program>,
    export: &str,
    args: &[HostValue],
    limits: Limits,
) -> Result<Outcome, ConfigError> {
    let (_, func) = program
        .find_export(export)
        .ok_or_else(|| ConfigError::ExportNotFound(export.to_owned()))?;
    let expected = func.sig.params.len();
    if expected != args.len() {
        return Err(ConfigError::ArityMismatch {
            export: export.to_owned(),
            expected,
            got: args.len(),
        });
    }
    let reaches = export_reaches(program, export).unwrap_or_default();
    if !reaches.is_empty() {
        return Err(ConfigError::ImpureExport {
            export: export.to_owned(),
            reaches,
        });
    }
    let returns_result = matches!(func.sig.ret, TypeRef::Result(..));
    let mut linker: Linker<()> = Linker::new();
    for ext in &program.externs {
        linker
            .defer(ext.qualified_name.clone())
            .map_err(ConfigError::Link)?;
    }
    let instance = linker.instantiate(program).map_err(ConfigError::Link)?;
    let mut vm = Vm::new();
    let outcome = instance
        .call(&mut vm, &mut (), export, args, limits)
        .map_err(|err| match err {
            CallError::ExportNotFound(name) => ConfigError::ExportNotFound(name),
            CallError::Trap(trap) => ConfigError::Trap(trap),
        })?;
    if returns_result {
        unwrap_result(outcome)
    } else {
        Ok(outcome)
    }
}

fn unwrap_result(outcome: Outcome) -> Result<Outcome, ConfigError> {
    let Outcome { value, stats } = outcome;
    let HostValue::Variant {
        type_name,
        variant_name,
        fields,
    } = value
    else {
        return Err(decode_err("expected a Result value"));
    };
    let mut fields = fields.into_iter();
    let (Some(payload), None) = (fields.next(), fields.next()) else {
        return Err(decode_err("expected a Result with one payload"));
    };
    match (type_name.as_str(), variant_name.as_str()) {
        ("Result", "Ok") => Ok(Outcome {
            value: payload,
            stats,
        }),
        ("Result", "Err") => Err(ConfigError::Domain(match payload {
            HostValue::String(message) => message,
            other => other.format_canonical(),
        })),
        _ => Err(decode_err("expected a Result value")),
    }
}

/// [`eval_pure_value`], then convert the value to `T`.
pub fn eval_pure<T: FromValue>(
    program: &Arc<Program>,
    export: &str,
    args: &[HostValue],
    limits: Limits,
) -> Result<T, ConfigError> {
    let outcome = eval_pure_value(program, export, args, limits)?;
    T::from_value(&outcome.value).map_err(ConfigError::Decode)
}

/// Compile `sources` from `root` and evaluate the pure export `export` as `T`.
///
/// Returns the value, the program, and the compiled sources (including bundled `std.*`
/// modules) so callers can render later traps or re-run other exports.
#[cfg(feature = "compiler")]
pub fn eval_config_source<T: FromValue>(
    sources: &SourceSet,
    root: &str,
    export: &str,
    args: &[HostValue],
    limits: Limits,
) -> Result<(T, Arc<Program>, SourceSet), ConfigError> {
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests: false,
    };
    let (program, compiled) =
        compile_with_sources(sources, root, &options).map_err(ConfigError::Compile)?;
    let value = eval_pure(&program, export, args, limits)?;
    Ok((value, program, compiled))
}

// ----- typed value to JSON tree -----------------------------------------------------------

fn host_kind(value: &HostValue) -> String {
    match value {
        HostValue::Unit => String::from("Unit"),
        HostValue::Bool(_) => String::from("a Bool"),
        HostValue::Int(_) => String::from("an Int"),
        HostValue::Float(_) => String::from("a Float"),
        HostValue::String(_) => String::from("a String"),
        HostValue::List(_) => String::from("a List"),
        HostValue::Map(_) => String::from("a Map"),
        HostValue::Record { type_name, .. } => format!("record `{type_name}`"),
        HostValue::Variant {
            type_name,
            variant_name,
            ..
        } => format!("variant `{type_name}::{variant_name}`"),
    }
}

fn value_mismatch(program: &Program, ty: &TypeRef, value: &HostValue) -> ConfigError {
    decode_err(format!(
        "expected a value of type `{}`, found {}",
        ty.display_with(&program.types),
        host_kind(value)
    ))
}

fn depth_error() -> ConfigError {
    ConfigError::Format(format!("value nests deeper than {MAX_DEPTH} levels"))
}

// An untagged Some payload would collide with the outer None.
const fn nullable_payload(inner: &TypeRef) -> bool {
    matches!(inner, TypeRef::Option(_) | TypeRef::Unit)
}

fn to_node(
    program: &Program,
    ty: &TypeRef,
    value: &HostValue,
    depth: u32,
) -> Result<Json, ConfigError> {
    project_node(program, ty, value, depth, None)
}

mod projection;

fn project_json(
    program: &Program,
    ty: &TypeRef,
    value: &HostValue,
    patches: Option<&std::collections::BTreeSet<morrow_core::TypeId>>,
) -> Result<String, ConfigError> {
    let mut writer = JsonWriter::new();
    project(&mut writer, program, ty, value, 0, patches)?;
    Ok(writer.into_string())
}

fn project_node(
    program: &Program,
    ty: &TypeRef,
    value: &HostValue,
    depth: u32,
    patches: Option<&std::collections::BTreeSet<morrow_core::TypeId>>,
) -> Result<Json, ConfigError> {
    project(&mut projection::Tree, program, ty, value, depth, patches)
}

#[allow(clippy::too_many_lines)] // one arm per `TypeRef` shape keeps the mapping auditable
fn project<S: projection::Sink>(
    sink: &mut S,
    program: &Program,
    ty: &TypeRef,
    value: &HostValue,
    depth: u32,
    patches: Option<&std::collections::BTreeSet<morrow_core::TypeId>>,
) -> Result<S::Node, ConfigError> {
    if depth > MAX_DEPTH {
        return Err(depth_error());
    }
    let next = depth.saturating_add(1);
    let mismatch = || value_mismatch(program, ty, value);
    match (ty, value) {
        (TypeRef::Unit, HostValue::Unit) => Ok(sink.null()),
        (TypeRef::Bool, HostValue::Bool(b)) => Ok(sink.boolean(*b)),
        (TypeRef::Int, HostValue::Int(n)) => Ok(sink.integer(*n)),
        (TypeRef::Float, HostValue::Float(f)) => {
            let f =
                canonicalize_float(*f).map_err(|_| decode_err("Float values must be finite"))?;
            Ok(sink.number(format_float_canonical(f)))
        }
        (TypeRef::String, HostValue::String(s)) => Ok(sink.string(s)),
        (TypeRef::List(inner), HostValue::List(items)) => {
            let mut array = sink.array(items.len());
            for item in items {
                sink.item(&mut array, |s| {
                    project(s, program, inner, item, next, patches)
                })?;
            }
            Ok(sink.end_array(array))
        }
        (TypeRef::Map(key_ty, val_ty), HostValue::Map(entries)) => {
            let mut object = sink.object(entries.len());
            // VM maps are canonical. Hosts can also supply unsorted entries.
            for (key, val) in ordered_entries(entries) {
                let digits;
                let key = match (key_ty, key) {
                    (MapKeyType::Int, MapKey::Int(n)) => {
                        digits = n.to_string();
                        &digits
                    }
                    (MapKeyType::String, MapKey::String(s)) => s,
                    _ => return Err(mismatch()),
                };
                sink.field(&mut object, key, |s| {
                    project(s, program, val_ty, val, next, patches)
                })?;
            }
            Ok(sink.end_object(object))
        }
        (
            TypeRef::Option(inner),
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            },
        ) if type_name == "Option" => match (variant_name.as_str(), fields.as_slice()) {
            ("None", []) => Ok(sink.null()),
            ("Some", [payload]) => {
                let emit = |s: &mut S| project(s, program, inner, payload, next, patches);
                if patches.is_some() && nullable_payload(inner) {
                    sink.tagged("Some", emit)
                } else {
                    emit(sink)
                }
            }
            _ => Err(mismatch()),
        },
        (
            TypeRef::Result(ok, err),
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            },
        ) if type_name == "Result" => match (variant_name.as_str(), fields.as_slice()) {
            ("Ok", [payload]) => {
                sink.tagged("Ok", |s| project(s, program, ok, payload, next, patches))
            }
            ("Err", [payload]) => {
                sink.tagged("Err", |s| project(s, program, err, payload, next, patches))
            }
            _ => Err(mismatch()),
        },
        (TypeRef::Record(id), HostValue::Record { type_name, fields }) => {
            let Some(TypeDef::Record { name, fields: defs }) = program.types.get(*id) else {
                return Err(mismatch());
            };
            if name != type_name || defs.len() != fields.len() {
                return Err(mismatch());
            }
            let mut object = sink.object(defs.len());
            let sparse = patches.is_some_and(|ids| ids.contains(id));
            for (def, field) in defs.iter().zip(fields) {
                // In a patch the field's presence itself carries the outer tag.
                if sparse
                    && let (
                        TypeRef::Option(inner),
                        HostValue::Variant {
                            type_name,
                            variant_name,
                            fields,
                        },
                    ) = (&def.ty, field)
                {
                    if type_name != "Option" {
                        return Err(mismatch());
                    }
                    match (variant_name.as_str(), fields.as_slice()) {
                        ("None", []) => continue,
                        ("Some", [payload]) => {
                            sink.field(&mut object, &def.name, |s| {
                                project(s, program, inner, payload, next.saturating_add(1), patches)
                            })?;
                            continue;
                        }
                        _ => return Err(mismatch()),
                    }
                }
                sink.field(&mut object, &def.name, |s| {
                    project(s, program, &def.ty, field, next, patches)
                })?;
            }
            Ok(sink.end_object(object))
        }
        (
            TypeRef::Enum(id),
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            },
        ) => {
            let Some(TypeDef::Enum { name, variants }) = program.types.get(*id) else {
                return Err(mismatch());
            };
            if name != type_name {
                return Err(mismatch());
            }
            let Some(def) = variants.iter().find(|v| v.name == *variant_name) else {
                return Err(mismatch());
            };
            if def.payload.len() != fields.len() {
                return Err(mismatch());
            }
            match (fields.as_slice(), def.payload.as_slice()) {
                ([], _) => Ok(sink.string(&def.name)),
                ([field], [field_ty]) => sink.tagged(&def.name, |s| {
                    project(s, program, field_ty, field, next, patches)
                }),
                _ => sink.tagged(&def.name, |s| {
                    let mut array = s.array(fields.len());
                    for (field, field_ty) in fields.iter().zip(&def.payload) {
                        s.item(&mut array, |writer| {
                            project(writer, program, field_ty, field, next, patches)
                        })?;
                    }
                    Ok(s.end_array(array))
                }),
            }
        }
        _ => Err(mismatch()),
    }
}

// Use borrowed slices on the common sorted path. Sort only references otherwise.
fn ordered_entries<K: Ord, V>(entries: &[(K, V)]) -> impl Iterator<Item = &(K, V)> {
    let (slice, refs) = if entries.is_sorted_by(|a, b| a.0 <= b.0) {
        (entries, Vec::new())
    } else {
        let mut refs: Vec<_> = entries.iter().collect();
        refs.sort_by(|a, b| a.0.cmp(&b.0));
        (Default::default(), refs)
    };
    slice.iter().chain(refs)
}

// ----- JSON output ------------------------------------------------------------------------

fn write_compact(node: &Json, out: &mut String) {
    match node {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Number(text) => out.push_str(text),
        Json::String(s) => JsonWriter::write_quoted(out, s),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_compact(item, out);
            }
            out.push(']');
        }
        Json::Object(entries) => {
            out.push('{');
            for (i, (key, value)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                JsonWriter::write_quoted(out, key);
                out.push(':');
                write_compact(value, out);
            }
            out.push('}');
        }
    }
}

fn compact(node: &Json) -> String {
    let mut out = String::new();
    write_compact(node, &mut out);
    out
}

fn pad(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push(' ');
    }
}

fn write_pretty(node: &Json, indent: usize, out: &mut String) {
    let inner = indent.saturating_add(2);
    match node {
        Json::Array(items) if !items.is_empty() => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                pad(out, inner);
                write_pretty(item, inner, out);
            }
            out.push('\n');
            pad(out, indent);
            out.push(']');
        }
        Json::Object(entries) if !entries.is_empty() => {
            out.push_str("{\n");
            for (i, (key, value)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                pad(out, inner);
                JsonWriter::write_quoted(out, key);
                out.push_str(": ");
                write_pretty(value, inner, out);
            }
            out.push('\n');
            pad(out, indent);
            out.push('}');
        }
        _ => write_compact(node, out),
    }
}

fn pretty(node: &Json) -> String {
    let mut out = String::new();
    write_pretty(node, 0, &mut out);
    out
}

// ----- YAML output ------------------------------------------------------------------------

/// Words YAML 1.1 or 1.2 readers turn into booleans or null when unquoted.
const YAML_RESERVED: &[&str] = &["y", "n", "yes", "no", "true", "false", "on", "off", "null"];

/// Whether `s` can be written as a plain YAML scalar and still read back as the same string
/// under both YAML 1.1 and 1.2 rules. Deliberately conservative.
fn yaml_plain_ok(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_alphabetic() || first == '_' || first == '/') || s.ends_with(' ') {
        return false;
    }
    let safe = s.chars().all(|c| {
        c.is_alphanumeric()
            || matches!(
                c,
                '_' | '-' | '.' | '/' | '+' | '@' | '(' | ')' | '$' | ';' | '=' | '~' | ' '
            )
    });
    safe && !YAML_RESERVED.contains(&s.to_ascii_lowercase().as_str())
}

fn yaml_quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        let code = u32::from(c);
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            _ if code < 0x20
                || (0x7F..=0x9F).contains(&code)
                || matches!(c, '\u{2028}' | '\u{2029}' | '\u{FEFF}') =>
            {
                let _ = write!(out, "\\u{code:04X}");
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn yaml_string(s: &str) -> String {
    if yaml_plain_ok(s) {
        s.to_owned()
    } else {
        yaml_quoted(s)
    }
}

/// Single-line spelling of `node`, or `None` for a non-empty collection.
fn yaml_scalar(node: &Json) -> Option<String> {
    match node {
        Json::Null => Some(String::from("null")),
        Json::Bool(b) => Some(String::from(if *b { "true" } else { "false" })),
        Json::Number(text) => Some(text.clone()),
        Json::String(s) => Some(yaml_string(s)),
        Json::Array(items) if items.is_empty() => Some(String::from("[]")),
        Json::Object(entries) if entries.is_empty() => Some(String::from("{}")),
        Json::Array(_) | Json::Object(_) => None,
    }
}

/// Write `node` as block lines indented by `indent` spaces, each ending in a newline.
fn write_yaml(node: &Json, indent: usize, out: &mut String) {
    let inner = indent.saturating_add(2);
    match node {
        Json::Object(entries) if !entries.is_empty() => {
            for (key, value) in entries {
                pad(out, indent);
                out.push_str(&yaml_string(key));
                out.push(':');
                if let Some(scalar) = yaml_scalar(value) {
                    out.push(' ');
                    out.push_str(&scalar);
                    out.push('\n');
                } else {
                    out.push('\n');
                    write_yaml(value, inner, out);
                }
            }
        }
        Json::Array(items) if !items.is_empty() => {
            for item in items {
                pad(out, indent);
                out.push_str("- ");
                if let Some(scalar) = yaml_scalar(item) {
                    out.push_str(&scalar);
                    out.push('\n');
                } else {
                    // Render the item one level deeper, then hang its first line on the dash.
                    let mut child = String::new();
                    write_yaml(item, inner, &mut child);
                    out.push_str(child.trim_start_matches(' '));
                }
            }
        }
        _ => {
            pad(out, indent);
            out.push_str(&yaml_scalar(node).unwrap_or_default());
            out.push('\n');
        }
    }
}

// ----- TOML output ------------------------------------------------------------------------

fn toml_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        let code = u32::from(c);
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            _ if code < 0x20 || code == 0x7F => {
                let _ = write!(out, "\\u{code:04X}");
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn toml_key(key: &str) -> String {
    let bare = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare {
        key.to_owned()
    } else {
        toml_string(key)
    }
}

fn toml_path(path: &[String]) -> String {
    path.iter()
        .map(|key| toml_key(key))
        .collect::<Vec<_>>()
        .join(".")
}

fn toml_null_error(path: &[String]) -> ConfigError {
    ConfigError::Format(format!(
        "TOML has no null value: `{}` contains `None` or `()` inside a list",
        toml_path(path)
    ))
}

/// Inline spelling of `node` (inside an array or as a `key = value` right-hand side).
fn toml_inline(node: &Json, path: &[String]) -> Result<String, ConfigError> {
    Ok(match node {
        Json::Null => return Err(toml_null_error(path)),
        Json::Bool(b) => String::from(if *b { "true" } else { "false" }),
        Json::Number(text) => text.clone(),
        Json::String(s) => toml_string(s),
        Json::Array(items) => {
            let parts = items
                .iter()
                .map(|item| toml_inline(item, path))
                .collect::<Result<Vec<_>, _>>()?;
            format!("[{}]", parts.join(", "))
        }
        Json::Object(entries) => {
            let mut parts = Vec::new();
            for (key, value) in entries {
                if matches!(value, Json::Null) {
                    continue;
                }
                parts.push(format!("{} = {}", toml_key(key), toml_inline(value, path)?));
            }
            if parts.is_empty() {
                String::from("{}")
            } else {
                format!("{{ {} }}", parts.join(", "))
            }
        }
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TomlSection {
    Root,
    Table,
    ArrayItem,
}

enum TomlChild<'a> {
    Table(&'a str, &'a [(String, Json)]),
    Tables(&'a str, &'a [Json]),
}

fn is_table(node: &Json) -> bool {
    matches!(node, Json::Object(entries) if entries.iter().any(|(_, v)| !matches!(v, Json::Null)))
}

fn toml_section(
    path: &mut Vec<String>,
    entries: &[(String, Json)],
    kind: TomlSection,
    out: &mut String,
) -> Result<(), ConfigError> {
    let mut inline = Vec::new();
    let mut children = Vec::new();
    for (key, value) in entries {
        match value {
            Json::Null => {}
            Json::Object(sub) if is_table(value) => children.push(TomlChild::Table(key, sub)),
            Json::Array(items) if !items.is_empty() && items.iter().all(is_table) => {
                children.push(TomlChild::Tables(key, items));
            }
            _ => inline.push((key, value)),
        }
    }
    let header = match kind {
        TomlSection::Root => None,
        TomlSection::Table if inline.is_empty() => None,
        TomlSection::Table => Some(("[", "]")),
        TomlSection::ArrayItem => Some(("[[", "]]")),
    };
    if let Some((open, close)) = header {
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = writeln!(out, "{open}{}{close}", toml_path(path));
    }
    for (key, value) in inline {
        path.push(key.clone());
        let rendered = toml_inline(value, path);
        path.pop();
        let _ = writeln!(out, "{} = {}", toml_key(key), rendered?);
    }
    for child in children {
        match child {
            TomlChild::Table(key, sub) => {
                path.push(key.to_owned());
                let result = toml_section(path, sub, TomlSection::Table, out);
                path.pop();
                result?;
            }
            TomlChild::Tables(key, items) => {
                path.push(key.to_owned());
                let mut result = Ok(());
                for item in items {
                    if let Json::Object(sub) = item {
                        result = toml_section(path, sub, TomlSection::ArrayItem, out);
                        if result.is_err() {
                            break;
                        }
                    }
                }
                path.pop();
                result?;
            }
        }
    }
    Ok(())
}

const fn root_kind(node: &Json) -> &'static str {
    match node {
        Json::Null => "null (`None` or `()`)",
        Json::Bool(_) => "a Bool",
        Json::Number(_) => "a number",
        Json::String(_) => "a String or unit enum variant",
        Json::Array(_) => "a List",
        Json::Object(_) => "an object",
    }
}

fn toml_doc(root: &Json) -> Result<String, ConfigError> {
    let Json::Object(entries) = root else {
        return Err(ConfigError::Format(format!(
            "TOML needs a record or map at the top level, but the config is {}",
            root_kind(root)
        )));
    };
    let mut out = String::new();
    toml_section(&mut Vec::new(), entries, TomlSection::Root, &mut out)?;
    Ok(out)
}

// ----- KDL output -------------------------------------------------------------------------

const KDL_INDENT: usize = 4;

fn kdl_quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        let code = u32::from(c);
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            _ if code < 0x20
                || code == 0x7F
                || matches!(code, 0x200E..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069)
                || c == '\u{FEFF}' =>
            {
                let _ = write!(out, "\\u{{{code:X}}}");
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Node name for `key`: a bare identifier when unambiguous, otherwise a quoted string.
fn kdl_ident(key: &str) -> String {
    let mut chars = key.chars();
    let bare = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !matches!(key, "true" | "false" | "null" | "inf" | "nan");
    if bare {
        key.to_owned()
    } else {
        kdl_quoted(key)
    }
}

fn kdl_scalar(node: &Json) -> Option<String> {
    match node {
        Json::Null => Some(String::from("#null")),
        Json::Bool(b) => Some(String::from(if *b { "#true" } else { "#false" })),
        Json::Number(text) => Some(text.clone()),
        Json::String(s) => Some(kdl_quoted(s)),
        Json::Array(_) | Json::Object(_) => None,
    }
}

fn kdl_node(name: &str, node: &Json, indent: usize, out: &mut String) {
    let inner = indent.saturating_add(KDL_INDENT);
    pad(out, indent);
    match node {
        Json::Object(entries) if entries.is_empty() => {
            let _ = writeln!(out, "{name} {{}}");
        }
        Json::Object(entries) => {
            let _ = writeln!(out, "{name} {{");
            for (key, value) in entries {
                kdl_node(&kdl_ident(key), value, inner, out);
            }
            pad(out, indent);
            out.push_str("}\n");
        }
        Json::Array(items) => {
            let scalars: Option<Vec<String>> = items.iter().map(kdl_scalar).collect();
            if let Some(args) = scalars {
                if args.len() < 2 {
                    out.push_str("(list)");
                }
                out.push_str(name);
                for arg in args {
                    out.push(' ');
                    out.push_str(&arg);
                }
                out.push('\n');
            } else {
                let _ = writeln!(out, "{name} {{");
                for item in items {
                    kdl_node("-", item, inner, out);
                }
                pad(out, indent);
                out.push_str("}\n");
            }
        }
        _ => {
            let _ = writeln!(out, "{name} {}", kdl_scalar(node).unwrap_or_default());
        }
    }
}

fn kdl_doc(root: &Json) -> Result<String, ConfigError> {
    let Json::Object(entries) = root else {
        return Err(ConfigError::Format(format!(
            "KDL needs a record or map at the top level, but the config is {}",
            root_kind(root)
        )));
    };
    let mut out = String::new();
    for (key, value) in entries {
        kdl_node(&kdl_ident(key), value, 0, &mut out);
    }
    Ok(out)
}

// ----- public rendering -------------------------------------------------------------------

/// Compact canonical typed JSON of `value` (of type `ty`), without a trailing newline.
pub fn value_to_typed_json(
    program: &Program,
    ty: &TypeRef,
    value: &HostValue,
) -> Result<String, ConfigError> {
    project_json(program, ty, value, None)
}

/// Lowercase hex SHA-256 of [`value_to_typed_json`]: the identity of a config value,
/// independent of the format it is written in.
pub fn value_sha256(
    program: &Program,
    ty: &TypeRef,
    value: &HostValue,
) -> Result<String, ConfigError> {
    value_to_typed_json(program, ty, value).map(|json| sha256_hex(json.as_bytes()))
}

/// Render `value` (of type `ty`) as a complete `format` document ending in a newline.
///
/// TOML and KDL need a record or map at the top level, and TOML cannot hold `None` inside a
/// list; both are reported as [`ConfigError::Format`]. TOML omits `None` record fields.
pub fn format_value(
    program: &Program,
    ty: &TypeRef,
    value: &HostValue,
    format: ConfigFormat,
) -> Result<String, ConfigError> {
    if format == ConfigFormat::Json {
        let mut text = value_to_typed_json(program, ty, value)?;
        text.push('\n');
        return Ok(text);
    }
    render_node(&to_node(program, ty, value, 0)?, format)
}

fn render_node(node: &Json, format: ConfigFormat) -> Result<String, ConfigError> {
    match format {
        ConfigFormat::Json => {
            let mut out = compact(node);
            out.push('\n');
            Ok(out)
        }
        ConfigFormat::JsonPretty => {
            let mut out = pretty(node);
            out.push('\n');
            Ok(out)
        }
        ConfigFormat::Yaml => {
            let mut out = String::new();
            write_yaml(node, 0, &mut out);
            Ok(out)
        }
        ConfigFormat::Toml => toml_doc(node),
        ConfigFormat::Kdl => kdl_doc(node),
    }
}

// ----- typed JSON input -------------------------------------------------------------------

/// Decode the JSON text `json` into a value of type `ty`, e.g. a `--arg` of a config export.
///
/// Follows Morrow's strict typed JSON rules (the same as `json.decode`): exact integers for
/// `Int`, `null` for `None`, unknown record fields ignored, and missing `Option` fields
/// defaulting to `None`.
pub fn parse_typed_json_arg(
    program: &Program,
    ty: &TypeRef,
    json: &str,
) -> Result<HostValue, ConfigError> {
    let (arena, root) = json_read::parse_doc(json).map_err(decode_err)?;
    let path = PathFrame::root("$");
    from_arena_node(&mut Legacy, program, ty, &arena, root, &path, 0)
}

fn none_value() -> HostValue {
    HostValue::Variant {
        type_name: String::from("Option"),
        variant_name: String::from("None"),
        fields: Vec::new(),
    }
}

fn some_value(value: HostValue) -> HostValue {
    HostValue::Variant {
        type_name: String::from("Option"),
        variant_name: String::from("Some"),
        fields: vec![value],
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PathStep<'a> {
    Root(&'a str),
    Field(&'a str),
    Index(usize),
    MapKey(&'a str),
    IntMapKey(i64),
    VariantIndex(&'a str, usize),
}

/// Zero-allocation stack-linked path materialized only on the error path.
#[derive(Clone, Copy)]
pub(crate) struct PathFrame<'a> {
    parent: Option<&'a Self>,
    step: PathStep<'a>,
}

impl<'a> PathFrame<'a> {
    #[inline]
    pub(crate) const fn root(name: &'a str) -> Self {
        Self {
            parent: None,
            step: PathStep::Root(name),
        }
    }

    #[inline]
    pub(crate) const fn field(&'a self, name: &'a str) -> Self {
        Self {
            parent: Some(self),
            step: PathStep::Field(name),
        }
    }

    #[inline]
    pub(crate) const fn index(&'a self, index: usize) -> Self {
        Self {
            parent: Some(self),
            step: PathStep::Index(index),
        }
    }

    #[inline]
    pub(crate) const fn map_key(&'a self, key: &'a str) -> Self {
        Self {
            parent: Some(self),
            step: PathStep::MapKey(key),
        }
    }

    #[inline]
    pub(crate) const fn int_map_key(&'a self, key: i64) -> Self {
        Self {
            parent: Some(self),
            step: PathStep::IntMapKey(key),
        }
    }

    #[inline]
    pub(crate) const fn variant_index(&'a self, tag: &'a str, index: usize) -> Self {
        Self {
            parent: Some(self),
            step: PathStep::VariantIndex(tag, index),
        }
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn render(&self) -> String {
        let mut steps = Vec::new();
        let mut cur = Some(self);
        while let Some(frame) = cur {
            steps.push(frame.step);
            cur = frame.parent;
        }
        let mut out = String::new();
        for step in steps.into_iter().rev() {
            match step {
                PathStep::Root(name) => out.push_str(name),
                PathStep::Field(name) => {
                    out.push('.');
                    out.push_str(name);
                }
                PathStep::Index(i) => {
                    let _ = write!(out, "[{i}]");
                }
                PathStep::MapKey(key) => {
                    if key.is_empty() || key.contains(['.', '[', ']', '"']) {
                        let _ = write!(out, "[{}]", compact(&s(key)));
                    } else {
                        out.push('.');
                        out.push_str(key);
                    }
                }
                PathStep::IntMapKey(n) => {
                    let _ = write!(out, ".{n}");
                }
                PathStep::VariantIndex(tag, i) => {
                    let _ = write!(out, ".{tag}[{i}]");
                }
            }
        }
        out
    }
}

enum IntParseErr {
    NotInteger,
    OutOfRange,
}

#[inline]
fn parse_json_i64(text: &str) -> Result<i64, IntParseErr> {
    let bytes = text.as_bytes();
    let (neg, digits) = match bytes.first() {
        Some(b'-') => (true, bytes.get(1..).unwrap_or(&[])),
        _ => (false, bytes),
    };
    if !digits.is_empty() && digits.len() <= 18 {
        let mut acc: i64 = 0;
        let mut ok = true;
        for &b in digits {
            if b.is_ascii_digit() {
                acc = acc
                    .wrapping_mul(10)
                    .wrapping_add(i64::from(b.wrapping_sub(b'0')));
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return Ok(if neg { acc.wrapping_neg() } else { acc });
        }
    }
    parse_json_i64_slow(text)
}

#[cold]
#[inline(never)]
fn parse_json_i64_slow(text: &str) -> Result<i64, IntParseErr> {
    if text.bytes().any(|b| matches!(b, b'.' | b'e' | b'E')) {
        return Err(IntParseErr::NotInteger);
    }
    text.parse::<i64>().map_err(|_| IntParseErr::OutOfRange)
}

#[inline]
fn parse_canonical_i64(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes == b"0" {
        return Some(0);
    }
    let (neg, digits) = match bytes.first() {
        Some(b'-') => (true, bytes.get(1..)?),
        _ => (false, bytes),
    };
    let (&first, rest) = digits.split_first()?;
    if !matches!(first, b'1'..=b'9') {
        return None;
    }
    if digits.len() <= 18 {
        let mut acc = i64::from(first.wrapping_sub(b'0'));
        for &b in rest {
            if !b.is_ascii_digit() {
                return None;
            }
            acc = acc
                .wrapping_mul(10)
                .wrapping_add(i64::from(b.wrapping_sub(b'0')));
        }
        return Some(if neg { acc.wrapping_neg() } else { acc });
    }
    if !rest.iter().all(u8::is_ascii_digit) {
        return None;
    }
    text.parse::<i64>().ok()
}

#[cold]
#[inline(never)]
fn node_mismatch_kind(program: &Program, ty: &TypeRef, kind: &str, path: &str) -> ConfigError {
    decode_err(format!(
        "{path}: expected {}, found {kind}",
        ty.display_with(&program.types),
    ))
}

trait DecodeArenaRecords {
    const LOSSLESS: bool = false;
    type Error: From<ConfigError>;
    fn map_config_error(err: ConfigError, path: &PathFrame<'_>) -> Self::Error;
    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        program: &Program,
        id: crate::TypeId,
        arena: &json_read::JsonArena<'_>,
        start: u32,
        len: u32,
        path: &PathFrame<'_>,
        next: u32,
    ) -> Result<HostValue, Self::Error>;
}

struct Legacy;

impl DecodeArenaRecords for Legacy {
    type Error = ConfigError;

    #[inline]
    fn map_config_error(err: ConfigError, _path: &PathFrame<'_>) -> ConfigError {
        err
    }

    fn record(
        &mut self,
        program: &Program,
        id: crate::TypeId,
        arena: &json_read::JsonArena<'_>,
        start: u32,
        len: u32,
        path: &PathFrame<'_>,
        next: u32,
    ) -> Result<HostValue, ConfigError> {
        let Some(TypeDef::Record { name, fields }) = program.types.get(id) else {
            return Err(decode_err(format!(
                "{}: unknown record type",
                path.render()
            )));
        };
        let mut out = Vec::with_capacity(fields.len());
        let entries = arena.entries_slice(start, len);
        for (i, field) in fields.iter().enumerate() {
            let found = entries
                .get(i)
                .filter(|(k, _)| arena.str_ref(*k) == field.name)
                .or_else(|| {
                    entries
                        .iter()
                        .find(|(k, _)| arena.str_ref(*k) == field.name)
                })
                .map(|&(_, value)| value);
            let value = match (found, &field.ty) {
                (Some(val_id), field_ty) => {
                    let child_path = path.field(&field.name);
                    from_arena_node(self, program, field_ty, arena, val_id, &child_path, next)?
                }
                (None, TypeRef::Option(_)) => none_value(),
                (None, _) => {
                    return Err(decode_err(format!(
                        "{}: missing field `{}`",
                        path.render(),
                        field.name
                    )));
                }
            };
            out.push(value);
        }
        Ok(HostValue::Record {
            type_name: name.clone(),
            fields: out,
        })
    }
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn from_arena_node<D: DecodeArenaRecords>(
    decoder: &mut D,
    program: &Program,
    ty: &TypeRef,
    arena: &json_read::JsonArena<'_>,
    node_id: json_read::NodeId,
    path: &PathFrame<'_>,
    depth: u32,
) -> Result<HostValue, D::Error> {
    if depth > MAX_DEPTH {
        return Err(D::map_config_error(depth_error(), path));
    }
    let next = depth.saturating_add(1);
    let node = arena.node(node_id);
    match (ty, node) {
        (TypeRef::Unit, json_read::ArenaNode::Null) => Ok(HostValue::Unit),
        (TypeRef::Bool, json_read::ArenaNode::Bool(b)) => Ok(HostValue::Bool(b)),
        (TypeRef::Int, json_read::ArenaNode::Number(text)) => match parse_json_i64(text) {
            Ok(n) => Ok(HostValue::Int(n)),
            Err(IntParseErr::NotInteger) => Err(D::map_config_error(
                decode_err(format!(
                    "{}: expected Int, found a number with a fraction or exponent",
                    path.render()
                )),
                path,
            )),
            Err(IntParseErr::OutOfRange) => Err(D::map_config_error(
                decode_err(format!("{}: integer out of range for Int", path.render())),
                path,
            )),
        },
        (TypeRef::Float, json_read::ArenaNode::Number(text)) => text
            .parse::<f64>()
            .ok()
            .and_then(|f| canonicalize_float(f).ok())
            .map(HostValue::Float)
            .ok_or_else(|| {
                D::map_config_error(
                    decode_err(format!("{}: number out of range for Float", path.render())),
                    path,
                )
            }),
        (TypeRef::String, json_read::ArenaNode::String(s)) => {
            Ok(HostValue::String(arena.str_ref(s).to_owned()))
        }
        (TypeRef::List(inner), json_read::ArenaNode::Array { start, len }) => {
            let items = arena.items_slice(start, len);
            let mut out = Vec::with_capacity(items.len());
            for (i, &item_id) in items.iter().enumerate() {
                let child_path = path.index(i);
                out.push(from_arena_node(
                    decoder,
                    program,
                    inner,
                    arena,
                    item_id,
                    &child_path,
                    next,
                )?);
            }
            Ok(HostValue::List(out))
        }
        (TypeRef::Map(key_ty, val_ty), json_read::ArenaNode::Object { start, len }) => {
            let entries = arena.entries_slice(start, len);
            let mut out = Vec::with_capacity(entries.len());
            for &(key_ref, val_id) in entries {
                match key_ty {
                    MapKeyType::String => {
                        let key_str = arena.str_ref(key_ref).to_owned();
                        let child_path = path.map_key(&key_str);
                        let value = from_arena_node(
                            decoder,
                            program,
                            val_ty,
                            arena,
                            val_id,
                            &child_path,
                            next,
                        )?;
                        out.push((MapKey::String(key_str), value));
                    }
                    MapKeyType::Int => {
                        let key_text = arena.str_ref(key_ref);
                        let Some(n) = parse_canonical_i64(key_text) else {
                            return Err(D::map_config_error(
                                decode_err(format!(
                                    "{}: map key `{key_text}` is not a canonical Int",
                                    path.render()
                                )),
                                path,
                            ));
                        };
                        let child_path = path.int_map_key(n);
                        let value = from_arena_node(
                            decoder,
                            program,
                            val_ty,
                            arena,
                            val_id,
                            &child_path,
                            next,
                        )?;
                        out.push((MapKey::Int(n), value));
                    }
                }
            }
            // The reader rejects duplicate keys, including escaped spellings.
            out.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            Ok(HostValue::Map(out))
        }
        (TypeRef::Option(_), json_read::ArenaNode::Null) => Ok(none_value()),
        (TypeRef::Option(inner), _) => {
            if D::LOSSLESS && nullable_payload(inner) {
                if let json_read::ArenaNode::Object { start, len: 1 } = node
                    && let Some((key_ref, payload_id)) = arena.entry_at(start, 0)
                    && arena.str_ref(key_ref) == "Some"
                {
                    return from_arena_node(decoder, program, inner, arena, payload_id, path, next)
                        .map(some_value);
                }
                return Err(D::map_config_error(
                    decode_err(format!(
                        "{}: expected null or an object with exactly one Some payload",
                        path.render()
                    )),
                    path,
                ));
            }
            from_arena_node(decoder, program, inner, arena, node_id, path, next).map(some_value)
        }
        (TypeRef::Result(ok, err), json_read::ArenaNode::Object { start, len }) => {
            if len != 1 {
                return Err(D::map_config_error(
                    decode_err(format!(
                        "{}: expected exactly one of `Ok` or `Err`",
                        path.render()
                    )),
                    path,
                ));
            }
            let Some((tag_ref, payload_id)) = arena.entry_at(start, 0) else {
                return Err(D::map_config_error(
                    decode_err(format!(
                        "{}: expected exactly one of `Ok` or `Err`",
                        path.render()
                    )),
                    path,
                ));
            };
            let (tag_str, payload_ty) = match arena.str_ref(tag_ref) {
                "Ok" => ("Ok", ok),
                "Err" => ("Err", err),
                other => {
                    return Err(D::map_config_error(
                        decode_err(format!("{}: unknown variant `{other}`", path.render())),
                        path,
                    ));
                }
            };
            let child_path = path.field(tag_str);
            let value = from_arena_node(
                decoder,
                program,
                payload_ty,
                arena,
                payload_id,
                &child_path,
                next,
            )?;
            Ok(HostValue::Variant {
                type_name: String::from("Result"),
                variant_name: String::from(tag_str),
                fields: vec![value],
            })
        }
        (TypeRef::Record(id), json_read::ArenaNode::Object { start, len }) => {
            decoder.record(program, *id, arena, start, len, path, next)
        }
        (
            TypeRef::Enum(id),
            json_read::ArenaNode::String(_) | json_read::ArenaNode::Object { .. },
        ) => {
            let Some(TypeDef::Enum { name, variants }) = program.types.get(*id) else {
                return Err(D::map_config_error(
                    node_mismatch_kind(program, ty, node.kind(), &path.render()),
                    path,
                ));
            };
            let (tag_ref, payload_id) = match node {
                json_read::ArenaNode::String(tag_ref) => (tag_ref, None),
                json_read::ArenaNode::Object { start, len: 1 } => {
                    if let Some((tag_ref, payload_id)) = arena.entry_at(start, 0) {
                        (tag_ref, Some(payload_id))
                    } else {
                        return Err(D::map_config_error(
                            decode_err(format!(
                                "{}: expected exactly one variant key",
                                path.render()
                            )),
                            path,
                        ));
                    }
                }
                json_read::ArenaNode::Object { .. } => {
                    return Err(D::map_config_error(
                        decode_err(format!(
                            "{}: expected exactly one variant key",
                            path.render()
                        )),
                        path,
                    ));
                }
                _ => {
                    return Err(D::map_config_error(
                        node_mismatch_kind(program, ty, node.kind(), &path.render()),
                        path,
                    ));
                }
            };
            let tag_str = arena.str_ref(tag_ref);
            let Some(def) = variants.iter().find(|v| v.name == tag_str) else {
                return Err(D::map_config_error(
                    decode_err(format!("{}: unknown variant `{tag_str}`", path.render())),
                    path,
                ));
            };
            let fields = match (payload_id, def.payload.as_slice()) {
                (None, []) => Vec::new(),
                (None, _) => {
                    return Err(D::map_config_error(
                        decode_err(format!(
                            "{}: variant `{}` has a payload; expected an object",
                            path.render(),
                            def.name
                        )),
                        path,
                    ));
                }
                (Some(_), []) => {
                    return Err(D::map_config_error(
                        decode_err(format!(
                            "{}: variant `{}` has no payload; expected a string",
                            path.render(),
                            def.name
                        )),
                        path,
                    ));
                }
                (Some(val_id), [single]) => {
                    let child_path = path.field(&def.name);
                    vec![from_arena_node(
                        decoder,
                        program,
                        single,
                        arena,
                        val_id,
                        &child_path,
                        next,
                    )?]
                }
                (Some(val_id), many) => {
                    if let json_read::ArenaNode::Array { start, len } = arena.node(val_id)
                        && usize::try_from(len).ok() == Some(many.len())
                    {
                        let mut out = Vec::with_capacity(many.len());
                        for (i, item_ty) in many.iter().enumerate() {
                            if let Ok(offset) = u32::try_from(i)
                                && let Some(item_id) = arena.item_at(start, offset)
                            {
                                let child_path = path.variant_index(&def.name, i);
                                out.push(from_arena_node(
                                    decoder,
                                    program,
                                    item_ty,
                                    arena,
                                    item_id,
                                    &child_path,
                                    next,
                                )?);
                            }
                        }
                        out
                    } else {
                        return Err(D::map_config_error(
                            decode_err(format!(
                                "{}: variant `{}` expects an array of exactly {} payload values",
                                path.render(),
                                def.name,
                                many.len()
                            )),
                            path,
                        ));
                    }
                }
            };
            Ok(HostValue::Variant {
                type_name: name.clone(),
                variant_name: def.name.clone(),
                fields,
            })
        }
        _ => Err(D::map_config_error(
            node_mismatch_kind(program, ty, node.kind(), &path.render()),
            path,
        )),
    }
}

// ----- semantic diff ----------------------------------------------------------------------

/// What happened at one JSON Pointer between two configs. Values are compact JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffKind {
    Added { new_json: String },
    Removed { old_json: String },
    Changed { old_json: String, new_json: String },
}

/// One difference, located by an RFC 6901 JSON Pointer (`""` is the whole document).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffEntry {
    pub pointer: String,
    pub kind: DiffKind,
}

/// Semantic difference between two canonical JSON configs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigDiff {
    /// SHA-256 of the old document's compact canonical JSON.
    pub old_sha256: String,
    /// SHA-256 of the new document's compact canonical JSON.
    pub new_sha256: String,
    /// Differences in document order: object keys sorted by UTF-8 bytes, array indices
    /// ascending. A changed subtree is reported at its deepest differing pointers.
    pub entries: Vec<DiffEntry>,
}

impl ConfigDiff {
    /// Whether both configs are semantically identical.
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Human-readable report: a digest header, then one `+`, `-`, or `~` line per change.
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "--- old sha256:{}", self.old_sha256);
        let _ = writeln!(out, "+++ new sha256:{}", self.new_sha256);
        if self.entries.is_empty() {
            out.push_str("no differences\n");
            return out;
        }
        for entry in &self.entries {
            let pointer = if entry.pointer.is_empty() {
                "(root)"
            } else {
                entry.pointer.as_str()
            };
            let _ = match &entry.kind {
                DiffKind::Added { new_json } => writeln!(out, "+ {pointer}: {new_json}"),
                DiffKind::Removed { old_json } => writeln!(out, "- {pointer}: {old_json}"),
                DiffKind::Changed { old_json, new_json } => {
                    writeln!(out, "~ {pointer}: {old_json} -> {new_json}")
                }
            };
        }
        let count = self.entries.len();
        let _ = writeln!(out, "{count} change{}", if count == 1 { "" } else { "s" });
        out
    }

    /// Canonical JSON report with RFC 6902-style `add`, `remove`, and `replace` operations.
    pub fn to_json(&self) -> String {
        self.report_json(0)
    }

    fn report_json(&self, omitted: usize) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"identical\":");
        w.push_bool(self.is_empty() && omitted == 0);
        w.push_raw(",\"old_sha256\":");
        w.push_str(&self.old_sha256);
        w.push_raw(",\"new_sha256\":");
        w.push_str(&self.new_sha256);
        w.push_raw(",\"changes\":[");
        for (i, entry) in self.entries.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"op\":");
            match &entry.kind {
                DiffKind::Added { new_json } => {
                    w.push_str("add");
                    w.push_raw(",\"path\":");
                    w.push_str(&entry.pointer);
                    w.push_raw(",\"value\":");
                    w.push_raw(new_json);
                }
                DiffKind::Removed { old_json } => {
                    w.push_str("remove");
                    w.push_raw(",\"path\":");
                    w.push_str(&entry.pointer);
                    w.push_raw(",\"old_value\":");
                    w.push_raw(old_json);
                }
                DiffKind::Changed { old_json, new_json } => {
                    w.push_str("replace");
                    w.push_raw(",\"path\":");
                    w.push_str(&entry.pointer);
                    w.push_raw(",\"old_value\":");
                    w.push_raw(old_json);
                    w.push_raw(",\"value\":");
                    w.push_raw(new_json);
                }
            }
            w.push_char('}');
        }
        w.push_raw("]}");
        w.into_string()
    }
}

/// Append `/segment` to `pointer`, escaping `~` and `/` per RFC 6901.
fn push_pointer(pointer: &mut String, segment: &str) {
    pointer.push('/');
    for c in segment.chars() {
        match c {
            '~' => pointer.push_str("~0"),
            '/' => pointer.push_str("~1"),
            _ => pointer.push(c),
        }
    }
}

fn diff_nodes(
    pointer: &mut String,
    old: &Json,
    new: &Json,
    out: &mut impl FnMut(&str, &dyn Fn() -> DiffKind),
) {
    let len = pointer.len();
    match (old, new) {
        (Json::Object(a), Json::Object(b)) => {
            // Flat rows are common in plans. Avoid sorting or constructing a
            // pointer for unchanged rows without rescanning nested subtrees.
            if a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(x, y)| !matches!(x.1, Json::Array(_) | Json::Object(_)) && x == y)
            {
                return;
            }
            let mut left = ordered_entries(a).peekable();
            let mut right = ordered_entries(b).peekable();
            while left.peek().is_some() || right.peek().is_some() {
                let key = match (left.peek().copied(), right.peek().copied()) {
                    (Some(x), Some(y)) => (&x.0).min(&y.0),
                    (Some(x), None) => &x.0,
                    (None, Some(y)) => &y.0,
                    (None, None) => break,
                };
                match (
                    left.next_if(|x| x.0 == *key),
                    right.next_if(|y| y.0 == *key),
                ) {
                    (Some((name, x)), Some((_, y))) => {
                        push_pointer(pointer, name);
                        diff_nodes(pointer, x, y, out);
                    }
                    (Some((name, x)), None) => {
                        push_pointer(pointer, name);
                        out(pointer, &|| DiffKind::Removed {
                            old_json: compact(x),
                        });
                    }
                    (None, Some((name, y))) => {
                        push_pointer(pointer, name);
                        out(pointer, &|| DiffKind::Added {
                            new_json: compact(y),
                        });
                    }
                    (None, None) => {}
                }
                pointer.truncate(len);
            }
        }
        (Json::Array(a), Json::Array(b)) => {
            for i in 0..a.len().max(b.len()) {
                let _ = write!(pointer, "/{i}");
                match (a.get(i), b.get(i)) {
                    (Some(x), Some(y)) => diff_nodes(pointer, x, y, out),
                    (Some(x), None) => out(pointer, &|| DiffKind::Removed {
                        old_json: compact(x),
                    }),
                    (None, Some(y)) => out(pointer, &|| DiffKind::Added {
                        new_json: compact(y),
                    }),
                    (None, None) => {}
                }
                pointer.truncate(len);
            }
        }
        _ if old != new => out(pointer, &|| DiffKind::Changed {
            old_json: compact(old),
            new_json: compact(new),
        }),
        _ => {}
    }
}

/// Diff two JSON documents (typically from [`value_to_typed_json`]) by RFC 6901 pointer.
pub fn diff_json(old_json: &str, new_json: &str) -> Result<ConfigDiff, ConfigError> {
    let old = json_read::parse(old_json)
        .map_err(|err| ConfigError::Format(format!("old config is not valid JSON: {err}")))?;
    let new = json_read::parse(new_json)
        .map_err(|err| ConfigError::Format(format!("new config is not valid JSON: {err}")))?;
    let mut entries = Vec::new();
    diff_nodes(&mut String::new(), &old, &new, &mut |pointer, kind| {
        entries.push(DiffEntry {
            pointer: pointer.to_owned(),
            kind: kind(),
        });
    });
    Ok(ConfigDiff {
        old_sha256: sha256_hex(compact(&old).as_bytes()),
        new_sha256: sha256_hex(compact(&new).as_bytes()),
        entries,
    })
}

// ----- JSON Schema ------------------------------------------------------------------------

fn s(text: &str) -> Json {
    Json::String(text.to_owned())
}

fn obj(entries: Vec<(&str, Json)>) -> Json {
    Json::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}

fn type_schema(name: &str) -> Json {
    obj(vec![("type", s(name))])
}

fn count(n: usize) -> Json {
    Json::Number(n.to_string())
}

/// `{"type":"object", "properties":..., "required":..., "additionalProperties": false}`.
fn object_schema(properties: Vec<(String, Json)>, required: Vec<Json>) -> Json {
    let mut entries = vec![
        (String::from("type"), s("object")),
        (String::from("properties"), Json::Object(properties)),
    ];
    if !required.is_empty() {
        entries.push((String::from("required"), Json::Array(required)));
    }
    entries.push((String::from("additionalProperties"), Json::Bool(false)));
    Json::Object(entries)
}

/// Schema for the tagged form `{"<tag>": <payload>}`.
fn tagged_schema(tag: &str, payload: Json) -> Json {
    object_schema(vec![(tag.to_owned(), payload)], vec![s(tag)])
}

fn nullable(inner: Json) -> Json {
    if let Json::Object(entries) = &inner
        && let Some((_, Json::String(kind))) = entries.iter().find(|(k, _)| k == "type")
    {
        if kind == "null" {
            return inner;
        }
        let union = Json::Array(vec![Json::String(kind.clone()), s("null")]);
        return Json::Object(
            entries
                .iter()
                .map(|(k, v)| {
                    if k == "type" {
                        (k.clone(), union.clone())
                    } else {
                        (k.clone(), v.clone())
                    }
                })
                .collect(),
        );
    }
    obj(vec![(
        "anyOf",
        Json::Array(vec![inner, type_schema("null")]),
    )])
}

fn def_ref(name: &str) -> Json {
    let mut pointer = String::from("#/$defs");
    push_pointer(&mut pointer, name);
    obj(vec![("$ref", Json::String(pointer))])
}

fn schema_node<const STRICT: bool>(program: &Program, ty: &TypeRef) -> Json {
    match ty {
        TypeRef::Unit => type_schema("null"),
        TypeRef::Bool => type_schema("boolean"),
        TypeRef::Int if STRICT => obj(vec![
            ("type", s("integer")),
            ("minimum", Json::Number(i64::MIN.to_string())),
            ("maximum", Json::Number(i64::MAX.to_string())),
        ]),
        TypeRef::Int => type_schema("integer"),
        TypeRef::Float => type_schema("number"),
        TypeRef::String => type_schema("string"),
        TypeRef::List(inner) => obj(vec![
            ("type", s("array")),
            ("items", schema_node::<STRICT>(program, inner)),
        ]),
        TypeRef::Map(MapKeyType::String, value) => obj(vec![
            ("type", s("object")),
            (
                "additionalProperties",
                schema_node::<STRICT>(program, value),
            ),
        ]),
        TypeRef::Map(MapKeyType::Int, value) => obj(vec![
            ("type", s("object")),
            (
                "propertyNames",
                obj(vec![("pattern", s("^(0|-?[1-9][0-9]*)$"))]),
            ),
            (
                "additionalProperties",
                schema_node::<STRICT>(program, value),
            ),
        ]),
        TypeRef::Option(inner) if STRICT && nullable_payload(inner) => {
            nullable(tagged_schema("Some", schema_node::<STRICT>(program, inner)))
        }
        TypeRef::Option(inner) => nullable(schema_node::<STRICT>(program, inner)),
        TypeRef::Result(ok, err) => obj(vec![(
            "oneOf",
            Json::Array(vec![
                tagged_schema("Ok", schema_node::<STRICT>(program, ok)),
                tagged_schema("Err", schema_node::<STRICT>(program, err)),
            ]),
        )]),
        TypeRef::Record(id) | TypeRef::Enum(id) => {
            let Some(def) = program.types.get(*id) else {
                return obj(Vec::new());
            };
            def_ref(def.name())
        }
    }
}

fn def_schema<const STRICT: bool>(program: &Program, def: &TypeDef) -> Json {
    def_schema_with::<STRICT>(program, def, |_, _, ty| schema_node::<STRICT>(program, ty))
}

fn def_schema_with<const STRICT: bool>(
    program: &Program,
    def: &TypeDef,
    mut payload_node: impl FnMut(usize, usize, &TypeRef) -> Json,
) -> Json {
    match def {
        TypeDef::Record { fields, .. } => {
            let mut properties = Vec::new();
            let mut required = Vec::new();
            for field in fields {
                properties.push((
                    field.name.clone(),
                    schema_node::<STRICT>(program, &field.ty),
                ));
                if !matches!(field.ty, TypeRef::Option(_)) {
                    required.push(Json::String(field.name.clone()));
                }
            }
            object_schema(properties, required)
        }
        TypeDef::Enum { variants, .. } => {
            let units: Vec<Json> = variants
                .iter()
                .filter(|v| v.payload.is_empty())
                .map(|v| Json::String(v.name.clone()))
                .collect();
            let mut branches = Vec::new();
            if !units.is_empty() {
                branches.push(obj(vec![
                    ("type", s("string")),
                    ("enum", Json::Array(units)),
                ]));
            }
            for (i, variant) in variants
                .iter()
                .enumerate()
                .filter(|(_, v)| !v.payload.is_empty())
            {
                let payload = if let [single] = variant.payload.as_slice() {
                    payload_node(i, 0, single)
                } else {
                    let items: Vec<Json> = variant
                        .payload
                        .iter()
                        .enumerate()
                        .map(|(n, ty)| payload_node(i, n, ty))
                        .collect();
                    let n = items.len();
                    obj(vec![
                        ("type", s("array")),
                        ("prefixItems", Json::Array(items)),
                        ("items", Json::Bool(false)),
                        ("minItems", count(n)),
                        ("maxItems", count(n)),
                    ])
                };
                branches.push(tagged_schema(&variant.name, payload));
            }
            match branches.len() {
                0 => obj(vec![("not", obj(Vec::new()))]),
                1 => branches.pop().unwrap_or_else(|| obj(Vec::new())),
                _ => obj(vec![("oneOf", Json::Array(branches))]),
            }
        }
    }
}

fn schema_document<'a>(
    program: &'a Program,
    roots: impl IntoIterator<Item = &'a TypeRef>,
    title: Option<&str>,
    body: Json,
) -> String {
    let defs: BTreeMap<_, _> = crate::schema::reachable_defs(&program.types, roots)
        .map(|def| (def.name().to_owned(), def_schema::<false>(program, def)))
        .collect();
    let mut entries = vec![(String::from("$schema"), s(JSON_SCHEMA_DRAFT))];
    if let Some(title) = title {
        entries.push((String::from("title"), s(title)));
    }
    if let Json::Object(body) = body {
        entries.extend(body);
    }
    if !defs.is_empty() {
        entries.push((
            String::from("$defs"),
            Json::Object(defs.into_iter().collect()),
        ));
    }
    let mut out = pretty(&Json::Object(entries));
    out.push('\n');
    out
}

/// JSON Schema (Draft 2020-12) describing the typed JSON of `ty`, pretty-printed.
///
/// Records become closed objects (`additionalProperties: false`) whose non-`Option` fields
/// are `required`; enums become `oneOf` unit-name strings and single-key tagged objects;
/// `Option<T>` admits `null`. Every record and enum is defined once under `$defs`.
pub fn json_schema_for_type(program: &Program, ty: &TypeRef, title: Option<&str>) -> String {
    schema_document(program, [ty], title, schema_node::<false>(program, ty))
}

/// JSON Schema (Draft 2020-12) for an object holding one named argument per parameter, as
/// accepted by `morrow config eval --arg <name>=<json>`.
pub fn json_schema_for_params(
    program: &Program,
    params: &[(String, TypeRef)],
    title: Option<&str>,
) -> String {
    let mut properties = Vec::new();
    let mut required = Vec::new();
    for (name, ty) in params {
        properties.push((name.clone(), schema_node::<false>(program, ty)));
        if !matches!(ty, TypeRef::Option(_)) {
            required.push(Json::String(name.clone()));
        }
    }
    schema_document(
        program,
        params.iter().map(|(_, ty)| ty),
        title,
        object_schema(properties, required),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn yaml_quotes_traps() {
        for word in [
            "yes", "No", "on", "OFF", "y", "~", "null", "012", "1.5", "", " a", "a: b",
        ] {
            assert!(!yaml_plain_ok(word), "{word:?}");
        }
        for word in ["hello", "feature/login", "a b", "zdeck.env", "Grüße"] {
            assert!(yaml_plain_ok(word), "{word:?}");
        }
        assert_eq!(yaml_quoted("a\"b\\\n\u{85}"), "\"a\\\"b\\\\\\n\\u0085\"");
    }

    #[test]
    fn pointer_escapes() {
        let mut p = String::new();
        push_pointer(&mut p, "a/b~c");
        assert_eq!(p, "/a~1b~0c");
    }

    #[test]
    fn diff_reports_nested_changes_in_order() {
        let diff = diff_json(
            r#"{"b":1,"a":{"x":[1,2,3]},"gone":true}"#,
            r#"{"a":{"x":[1,5]},"b":1,"new":"v"}"#,
        )
        .unwrap();
        let pointers: Vec<&str> = diff.entries.iter().map(|e| e.pointer.as_str()).collect();
        assert_eq!(pointers, ["/a/x/1", "/a/x/2", "/gone", "/new"]);
        assert!(!diff.is_empty());
        assert!(diff.render_text().contains("~ /a/x/1: 2 -> 5\n"));
        assert!(
            diff.to_json()
                .contains(r#"{"op":"remove","path":"/a/x/2","old_value":3}"#)
        );
        let same = diff_json("[1]", " [1] ").unwrap();
        assert!(same.is_empty());
        assert_eq!(same.old_sha256, same.new_sha256);
    }

    #[test]
    fn toml_and_kdl_reject_non_objects() {
        assert!(toml_doc(&Json::Number(String::from("1"))).is_err());
        assert!(kdl_doc(&Json::Array(Vec::new())).is_err());
        let nested_null = Json::Object(vec![(String::from("xs"), Json::Array(vec![Json::Null]))]);
        assert!(toml_doc(&nested_null).is_err());
    }
}
