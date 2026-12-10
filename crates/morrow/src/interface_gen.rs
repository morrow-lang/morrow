//! Offline generator of Morrow host interfaces from MCP `tools/list` results and JSON Schema.
//!
//! [`interface_from_mcp`] turns a captured MCP `tools/list` result into a host interface module:
//! one `pub extern fn` per tool plus the `pub record` and `pub enum` types its `inputSchema` and
//! `outputSchema` need. [`interface_from_json_schema`] turns one JSON Schema document (and its
//! `$defs`) into `pub record` and `pub enum` declarations.
//!
//! The generator is pure and deterministic: no network, no files, no clock. It accepts a
//! bounded subset of JSON Schema and rejects everything else with an [`InterfaceError`] that
//! names the JSON pointer of the offending schema. It never falls back to a lossy `String`
//! stub without saying so: the one lossy mapping it makes (an MCP tool without an
//! `outputSchema` returns its text content as `String`) is reported as an
//! [`InterfaceWarning`] and documented on the generated function.
//!
//! Supported subset:
//!
//! - `type` `string`, `integer` (`Int`), `number` (`Float`), `boolean`, `array` (`List<T>`,
//!   needs `items`), and `object`.
//! - Objects with `properties` become `pub record`s; `required` properties are plain fields,
//!   the others become `Option<T> = None`, and `default` values become field defaults.
//! - Objects without `properties` whose `additionalProperties` is a schema become
//!   `Map<String, T>`.
//! - `enum` of strings becomes a `pub enum` (a `null` member makes it optional).
//! - Nullable types: `["T", "null"]`, `anyOf`/`oneOf` of `T` and `{"type": "null"}`, and
//!   `OpenAPI`'s `nullable: true` become `Option<T>`.
//! - Local, non-recursive `$ref`s (`#/$defs/Name`, `#/definitions/Name`, or any `#/...`
//!   pointer), and an `allOf` with exactly one member.
//! - Validation keywords (`minLength`, `pattern`, `format`, ...) are accepted but not enforced
//!   by the Morrow type; each one is reported as a warning.
//!
//! Rejected: recursive `$ref` cycles, remote refs, open objects (`additionalProperties: true`
//! without `properties`), unions other than nullable ones, `const`, tuple arrays, enums of
//! non-strings, `not`, `if`/`then`/`else`, `patternProperties`, and other structural keywords.
//!
//! When the `fmt` feature is enabled the result is passed through [`crate::format_source`], so
//! it is always `morrow fmt`-clean.

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;

use morrow_core::format_float_canonical;
use morrow_core::json::JsonWriter;

use crate::json_read::{self, Json};

/// `schema_version` of the JSON reports produced by [`GeneratedInterface::report_json`] and
/// [`InterfaceError::to_json`].
pub const INTERFACE_REPORT_VERSION: u32 = 1;

/// How a generated MCP extern function returns the tool result.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReturnStyle {
    /// `-> Result<T, String>`: the host reports a tool error (`isError`) as `Err(message)`.
    #[default]
    Result,
    /// `-> T`: the host traps or handles tool errors itself.
    Direct,
}

/// Options for [`interface_from_mcp`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpOptions {
    /// Whether tool functions return `Result<T, String>` or `T`.
    pub returns: ReturnStyle,
    /// Also emit an `expect pub fn <name>(task: String) -> ...` starter contract.
    pub expect: Option<String>,
    /// File name of the input, quoted in the generated header comment.
    pub source_name: Option<String>,
}

/// Options for [`interface_from_json_schema`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchemaOptions {
    /// Name of the root record or enum. Defaults to the schema `title`, then the stem of
    /// `source_name`, then `Root`.
    pub root_name: Option<String>,
    /// File name of the input, quoted in the generated header comment.
    pub source_name: Option<String>,
}

/// A schema the generator cannot represent faithfully, or input that is not valid JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceError {
    /// JSON pointer (RFC 6901) of the offending value in the input document; empty for the
    /// whole document.
    pub pointer: String,
    pub message: String,
}

impl InterfaceError {
    fn new(pointer: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            pointer: pointer.into(),
            message: message.into(),
        }
    }

    /// `{"schema_version":1,"ok":false,"error":{"pointer":"...","message":"..."}}`.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"schema_version\":");
        w.push_u32(INTERFACE_REPORT_VERSION);
        w.push_raw(",\"ok\":false,\"error\":{\"pointer\":");
        w.push_str(&self.pointer);
        w.push_raw(",\"message\":");
        w.push_str(&self.message);
        w.push_raw("}}");
        w.into_string()
    }
}

impl fmt::Display for InterfaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at JSON pointer `{}`)", self.message, self.pointer)
    }
}

impl std::error::Error for InterfaceError {}

/// Something the generated interface does not capture exactly, such as an unenforced
/// validation keyword.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceWarning {
    /// JSON pointer (RFC 6901) of the schema the warning is about.
    pub pointer: String,
    pub message: String,
}

impl fmt::Display for InterfaceWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at JSON pointer `{}`)", self.message, self.pointer)
    }
}

/// One generated `pub extern fn` and the MCP tool it calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedFn {
    /// Morrow function name (`snake_case`).
    pub name: String,
    /// MCP tool name the host routes the call to.
    pub tool: String,
}

/// A generated interface module and what it contains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedInterface {
    /// The `.mr` module text.
    pub source: String,
    /// Names of the generated `pub record` and `pub enum` types, sorted.
    pub types: Vec<String>,
    /// Generated extern functions, sorted by name (empty for JSON Schema input).
    pub functions: Vec<GeneratedFn>,
    pub warnings: Vec<InterfaceWarning>,
}

impl GeneratedInterface {
    /// Machine-readable summary; `source` is included when `include_source` is set.
    pub fn report_json(&self, include_source: bool) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"schema_version\":");
        w.push_u32(INTERFACE_REPORT_VERSION);
        w.push_raw(",\"ok\":true,\"types\":[");
        for (i, name) in self.types.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_str(name);
        }
        w.push_raw("],\"functions\":[");
        for (i, f) in self.functions.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"name\":");
            w.push_str(&f.name);
            w.push_raw(",\"tool\":");
            w.push_str(&f.tool);
            w.push_char('}');
        }
        w.push_raw("],\"warnings\":[");
        for (i, warning) in self.warnings.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"pointer\":");
            w.push_str(&warning.pointer);
            w.push_raw(",\"message\":");
            w.push_str(&warning.message);
            w.push_char('}');
        }
        w.push_char(']');
        if include_source {
            w.push_raw(",\"source\":");
            w.push_str(&self.source);
        }
        w.push_char('}');
        w.into_string()
    }
}

/// Generate a host interface from an MCP `tools/list` result.
///
/// `json` may be the result object (`{"tools": [...]}`), the whole JSON-RPC response
/// (`{"result": {"tools": [...]}}`), or a bare array of tools.
pub fn interface_from_mcp(
    json: &str,
    options: &McpOptions,
) -> Result<GeneratedInterface, InterfaceError> {
    let root = parse_input(json)?;
    let (base, tools) = tool_list(&root)?;
    if let Some(name) = &options.expect {
        check_fn_name(name)?;
    }
    let mut sorted: Vec<(usize, &str, &Json)> = Vec::new();
    for (index, tool) in tools.iter().enumerate() {
        let path = format!("{base}/{index}");
        let name = tool_name(tool, &path)?;
        if let Some((_, _, _)) = sorted.iter().find(|(_, n, _)| *n == name) {
            return Err(InterfaceError::new(
                format!("{path}/name"),
                format!("duplicate MCP tool name `{name}`"),
            ));
        }
        sorted.push((index, name, tool));
    }
    sorted.sort_by(|a, b| a.1.cmp(b.1));
    let mut generator = Generator::default();
    let mut names = Names::default();
    let mut externs = Vec::new();
    for (index, name, tool) in sorted {
        let path = format!("{base}/{index}");
        externs.push(generator.tool(&path, name, tool, options.returns, &mut names)?);
    }
    externs.sort_by(|a, b| a.name.cmp(&b.name));
    let header = header_lines(
        "the MCP tools",
        options.source_name.as_deref(),
        "morrow interface from-mcp",
    );
    let mut text = generator.render_types(&header);
    for f in &externs {
        render_extern(&mut text, f);
    }
    if let Some(name) = &options.expect {
        let ret = match options.returns {
            ReturnStyle::Result => "Result<String, String>",
            ReturnStyle::Direct => "String",
        };
        text.push_str(
            "\n/// Entry point the guest script exports; adjust its parameters and return \
             type to your host.\n",
        );
        let _ = writeln!(text, "expect pub fn {name}(task: String) -> {ret}");
    }
    let functions = externs
        .into_iter()
        .map(|f| GeneratedFn {
            name: f.name,
            tool: f.tool,
        })
        .collect();
    generator.finish(&text, functions)
}

/// Generate `pub record` and `pub enum` declarations from a JSON Schema document.
pub fn interface_from_json_schema(
    json: &str,
    options: &SchemaOptions,
) -> Result<GeneratedInterface, InterfaceError> {
    let root = parse_input(json)?;
    let mut generator = Generator::default();
    let doc = generator.add_doc(&root, "");
    let obj = generator.schema_object(doc, "", &root)?;
    generator.stack.push((doc, String::new()));
    let defines_type = [
        "type",
        "properties",
        "enum",
        "$ref",
        "allOf",
        "anyOf",
        "oneOf",
    ]
    .iter()
    .any(|key| get(obj, key).is_some());
    if defines_type {
        let hint = root_name(obj, options);
        let ty = generator.schema_ty(doc, "", &root, &hint)?;
        if !matches!(ty, Ty::Named(_)) {
            return Err(InterfaceError::new(
                "",
                format!(
                    "the root schema is `{}`, which has no named Morrow declaration; the \
                     root must be an object with `properties`, a string `enum`, or only \
                     hold `$defs`",
                    ty.render()
                ),
            ));
        }
    } else {
        generator.check_keywords(doc, "", obj)?;
    }
    for defs in ["$defs", "definitions"] {
        if let Some(Json::Object(entries)) = get(obj, defs) {
            for (key, _) in entries {
                let pointer = format!("/{defs}/{}", escape_pointer(key));
                let reference = Json::String(format!("#{pointer}"));
                generator.ref_ty(doc, &pointer, &reference, key)?;
            }
        }
    }
    generator.stack.pop();
    if generator.types.is_empty() {
        return Err(InterfaceError::new(
            "",
            "the schema defines no object or string-enum types to generate",
        ));
    }
    let header = header_lines(
        "the JSON Schema",
        options.source_name.as_deref(),
        "morrow interface from-json-schema",
    );
    let text = generator.render_types(&header);
    generator.finish(&text, Vec::new())
}

fn parse_input(json: &str) -> Result<Json, InterfaceError> {
    json_read::parse(json).map_err(|message| InterfaceError::new("", message))
}

/// The tool array and the JSON pointer of the array.
fn tool_list(root: &Json) -> Result<(&'static str, &[Json]), InterfaceError> {
    let shape = "expected an MCP `tools/list` result: `{\"tools\": [...]}`, a JSON-RPC response \
                 `{\"result\": {\"tools\": [...]}}`, or an array of tools";
    match root {
        Json::Array(items) => Ok(("", items)),
        Json::Object(entries) => {
            if let Some(tools) = get(entries, "tools") {
                return match tools {
                    Json::Array(items) => Ok(("/tools", items)),
                    other => Err(InterfaceError::new(
                        "/tools",
                        format!("`tools` must be an array, found {}", other.kind()),
                    )),
                };
            }
            if let Some(Json::Object(result)) = get(entries, "result")
                && let Some(tools) = get(result, "tools")
            {
                return match tools {
                    Json::Array(items) => Ok(("/result/tools", items)),
                    other => Err(InterfaceError::new(
                        "/result/tools",
                        format!("`tools` must be an array, found {}", other.kind()),
                    )),
                };
            }
            Err(InterfaceError::new("", shape))
        }
        _ => Err(InterfaceError::new("", shape)),
    }
}

fn tool_name<'a>(tool: &'a Json, path: &str) -> Result<&'a str, InterfaceError> {
    let Json::Object(entries) = tool else {
        return Err(InterfaceError::new(
            path,
            format!("an MCP tool must be an object, found {}", tool.kind()),
        ));
    };
    match get(entries, "name") {
        Some(Json::String(name)) if !name.is_empty() => Ok(name),
        Some(Json::String(_)) => Err(InterfaceError::new(
            format!("{path}/name"),
            "MCP tool name is empty",
        )),
        Some(other) => Err(InterfaceError::new(
            format!("{path}/name"),
            format!("MCP tool `name` must be a string, found {}", other.kind()),
        )),
        None => Err(InterfaceError::new(path, "MCP tool has no `name`")),
    }
}

fn check_fn_name(name: &str) -> Result<(), InterfaceError> {
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !is_keyword(name);
    if valid {
        Ok(())
    } else {
        Err(InterfaceError::new(
            "",
            format!("`--expect {name}` is not a valid Morrow function name"),
        ))
    }
}

fn root_name(obj: &[(String, Json)], options: &SchemaOptions) -> String {
    if let Some(name) = &options.root_name {
        return name.clone();
    }
    if let Some(Json::String(title)) = get(obj, "title")
        && words(title).next().is_some()
    {
        return title.clone();
    }
    if let Some(source) = &options.source_name {
        let file = source.rsplit(['/', '\\']).next().unwrap_or(source);
        let stem = file.split('.').next().unwrap_or(file);
        if words(stem).next().is_some() {
            return stem.to_owned();
        }
    }
    String::from("Root")
}

fn header_lines(what: &str, source: Option<&str>, command: &str) -> Vec<String> {
    let first = source.map_or_else(
        || format!("Morrow host interface for {what}."),
        |name| {
            let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
            format!("Morrow host interface for {what} in `{}`.", clean_doc(file))
        },
    );
    vec![
        first,
        String::new(),
        format!("Generated by `{command}`; regenerate it instead of editing it by hand."),
    ]
}

// ----- model ---------------------------------------------------------------------------------

/// A Morrow type expression.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ty {
    Bool,
    Int,
    Float,
    Str,
    List(Box<Self>),
    Map(Box<Self>),
    Opt(Box<Self>),
    Named(String),
}

impl Ty {
    fn render(&self) -> String {
        match self {
            Self::Bool => String::from("Bool"),
            Self::Int => String::from("Int"),
            Self::Float => String::from("Float"),
            Self::Str => String::from("String"),
            Self::List(inner) => format!("List<{}>", inner.render()),
            Self::Map(inner) => format!("Map<String, {}>", inner.render()),
            Self::Opt(inner) => format!("Option<{}>", inner.render()),
            Self::Named(name) => name.clone(),
        }
    }

    fn optional(self) -> Self {
        if matches!(self, Self::Opt(_)) {
            self
        } else {
            Self::Opt(Box::new(self))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    name: String,
    json: String,
    ty: Ty,
    default: Option<String>,
    doc: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Variant {
    name: String,
    json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Decl {
    Record {
        doc: Vec<String>,
        fields: Vec<Field>,
    },
    Enum {
        doc: Vec<String>,
        variants: Vec<Variant>,
    },
}

/// One generated `pub extern fn`.
struct ExternFn {
    name: String,
    tool: String,
    doc: Vec<String>,
    params: Vec<(String, Ty)>,
    ret: Ty,
    returns: ReturnStyle,
}

/// One schema document that `$ref` pointers resolve against.
struct Doc<'a> {
    root: &'a Json,
    /// JSON pointer of `root` in the input file.
    base: String,
}

/// Maximum schema expansion depth (guards against deep acyclic `$ref` chains).
const MAX_SCHEMA_DEPTH: usize = 64;

#[derive(Default)]
struct Generator<'a> {
    docs: Vec<Doc<'a>>,
    types: BTreeMap<String, Decl>,
    /// Resolved `$ref` targets by (document, pointer).
    refs: BTreeMap<(usize, String), Ty>,
    /// `$ref` targets being expanded, to detect cycles.
    stack: Vec<(usize, String)>,
    /// Current recursion depth inside `schema_ty`.
    depth: usize,
    warnings: Vec<InterfaceWarning>,
}

/// Annotation keywords that carry no type information.
const ANNOTATIONS: &[&str] = &[
    "$schema",
    "$id",
    "$comment",
    "$anchor",
    "$defs",
    "definitions",
    "title",
    "description",
    "examples",
    "deprecated",
    "readOnly",
    "writeOnly",
    "default",
];

/// Keywords the generator turns into types.
const STRUCTURAL: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "$ref",
    "allOf",
    "anyOf",
    "oneOf",
    "nullable",
    "unevaluatedProperties",
];

/// Validation keywords accepted but not enforced by the Morrow type.
const VALIDATION: &[&str] = &[
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "pattern",
    "format",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minProperties",
    "maxProperties",
    "contentEncoding",
    "contentMediaType",
];

/// Structural keywords outside the supported subset.
const UNSUPPORTED: &[&str] = &[
    "not",
    "if",
    "then",
    "else",
    "const",
    "patternProperties",
    "propertyNames",
    "dependentSchemas",
    "dependentRequired",
    "dependencies",
    "prefixItems",
    "additionalItems",
    "contains",
    "minContains",
    "maxContains",
    "unevaluatedItems",
    "contentSchema",
    "$dynamicRef",
    "$dynamicAnchor",
    "$recursiveRef",
    "$recursiveAnchor",
];

type Res<T> = Result<T, InterfaceError>;

/// Extern parameters and the doc lines describing them.
type Params = (Vec<(String, Ty)>, Vec<String>);

impl<'a> Generator<'a> {
    fn add_doc(&mut self, root: &'a Json, base: &str) -> usize {
        self.docs.push(Doc {
            root,
            base: base.to_owned(),
        });
        self.docs.len().saturating_sub(1)
    }

    fn abs(&self, doc: usize, ptr: &str) -> String {
        let base = self.docs.get(doc).map_or("", |d| d.base.as_str());
        format!("{base}{ptr}")
    }

    fn err(&self, doc: usize, ptr: &str, message: impl Into<String>) -> InterfaceError {
        InterfaceError::new(self.abs(doc, ptr), message)
    }

    fn warn(&mut self, doc: usize, ptr: &str, message: String) {
        let warning = InterfaceWarning {
            pointer: self.abs(doc, ptr),
            message,
        };
        if !self.warnings.contains(&warning) {
            self.warnings.push(warning);
        }
    }

    fn schema_object(&self, doc: usize, ptr: &str, schema: &'a Json) -> Res<&'a [(String, Json)]> {
        match schema {
            Json::Object(entries) => Ok(entries),
            Json::Bool(true) => Err(self.err(
                doc,
                ptr,
                "the schema `true` accepts any JSON value; Morrow needs a concrete type",
            )),
            Json::Bool(false) => Err(self.err(
                doc,
                ptr,
                "the schema `false` accepts no value and has no Morrow type",
            )),
            other => Err(self.err(
                doc,
                ptr,
                format!("a schema must be an object, found {}", other.kind()),
            )),
        }
    }

    fn check_keywords(&mut self, doc: usize, ptr: &str, obj: &[(String, Json)]) -> Res<()> {
        let mut ignored = Vec::new();
        let mut unknown = Vec::new();
        for (key, value) in obj {
            let key = key.as_str();
            if key == "unevaluatedProperties" && !matches!(value, Json::Bool(false)) {
                return Err(self.err(
                    doc,
                    ptr,
                    "`unevaluatedProperties` other than `false` is not supported",
                ));
            }
            if UNSUPPORTED.contains(&key) {
                return Err(self.err(
                    doc,
                    ptr,
                    format!(
                        "JSON Schema keyword `{key}` is not supported by the Morrow interface \
                         generator"
                    ),
                ));
            }
            if VALIDATION.contains(&key) {
                ignored.push(format!("`{key}`"));
            } else if !ANNOTATIONS.contains(&key)
                && !STRUCTURAL.contains(&key)
                && !key.starts_with("x-")
            {
                unknown.push(format!("`{key}`"));
            }
        }
        if !ignored.is_empty() {
            let message = format!(
                "validation keyword{} {} {} not enforced by the generated Morrow type",
                if ignored.len() == 1 { "" } else { "s" },
                ignored.join(", "),
                if ignored.len() == 1 { "is" } else { "are" },
            );
            self.warn(doc, ptr, message);
        }
        if !unknown.is_empty() {
            let message = format!("unknown keyword(s) {} ignored", unknown.join(", "));
            self.warn(doc, ptr, message);
        }
        Ok(())
    }

    /// The Morrow type of `schema`; named types are registered on the way.
    fn schema_ty(&mut self, doc: usize, ptr: &str, schema: &'a Json, hint: &str) -> Res<Ty> {
        if self.depth >= MAX_SCHEMA_DEPTH {
            return Err(self.err(
                doc,
                ptr,
                format!(
                    "schema nesting or `$ref` chain exceeds the limit of {MAX_SCHEMA_DEPTH} levels"
                ),
            ));
        }
        self.depth = self.depth.saturating_add(1);
        let result = self.schema_ty_inner(doc, ptr, schema, hint);
        self.depth = self.depth.saturating_sub(1);
        result
    }

    fn schema_ty_inner(&mut self, doc: usize, ptr: &str, schema: &'a Json, hint: &str) -> Res<Ty> {
        let obj = self.schema_object(doc, ptr, schema)?;
        self.check_keywords(doc, ptr, obj)?;
        let nullable_flag = matches!(get(obj, "nullable"), Some(Json::Bool(true)));
        let wrap = |ty: Ty| if nullable_flag { ty.optional() } else { ty };
        if let Some(reference) = get(obj, "$ref") {
            self.ref_siblings(doc, ptr, obj)?;
            return self.ref_ty(doc, ptr, reference, hint).map(wrap);
        }
        if let Some(all) = get(obj, "allOf") {
            self.composition_siblings(doc, ptr, obj, "allOf")?;
            return self.all_of(doc, ptr, all, hint).map(wrap);
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(alternatives) = get(obj, key) {
                self.composition_siblings(doc, ptr, obj, key)?;
                return self.union_ty(doc, ptr, key, alternatives, hint).map(wrap);
            }
        }
        let (kind, nullable) = self.type_kind(doc, ptr, obj)?;
        let ty = match kind {
            Kind::String => Ty::Str,
            Kind::Integer => Ty::Int,
            Kind::Number => Ty::Float,
            Kind::Boolean => Ty::Bool,
            Kind::Enum(values) => self.enum_ty(obj, values, hint),
            Kind::Array => self.array_ty(doc, ptr, obj, hint)?,
            Kind::Object => self.object_ty(doc, ptr, obj, hint)?,
        };
        Ok(if nullable || nullable_flag {
            ty.optional()
        } else {
            ty
        })
    }

    /// Composition keywords (`allOf`/`anyOf`/`oneOf`) may sit next to annotations only.
    fn composition_siblings(
        &self,
        doc: usize,
        ptr: &str,
        obj: &[(String, Json)],
        combinator: &str,
    ) -> Res<()> {
        for (key, _) in obj {
            if STRUCTURAL.contains(&key.as_str()) && key != combinator && key != "nullable" {
                return Err(self.err(
                    doc,
                    ptr,
                    format!(
                        "`{combinator}` next to `{key}` is not supported; combine constraints \
                         into one schema"
                    ),
                ));
            }
        }
        Ok(())
    }

    /// `$ref` may sit next to annotations only.
    fn ref_siblings(&self, doc: usize, ptr: &str, obj: &[(String, Json)]) -> Res<()> {
        for (key, _) in obj {
            if STRUCTURAL.contains(&key.as_str()) && key != "$ref" && key != "nullable" {
                return Err(self.err(
                    doc,
                    ptr,
                    format!(
                        "`$ref` next to `{key}` is not supported; move `{key}` into the target"
                    ),
                ));
            }
        }
        Ok(())
    }

    fn ref_ty(&mut self, doc: usize, ptr: &str, reference: &Json, hint: &str) -> Res<Ty> {
        let Json::String(text) = reference else {
            return Err(self.err(doc, ptr, "`$ref` must be a string"));
        };
        let Some(target) = text.strip_prefix('#') else {
            return Err(self.err(
                doc,
                ptr,
                format!("only local `$ref`s (`#/...`) are supported, found `{text}`"),
            ));
        };
        if !target.is_empty() && !target.starts_with('/') {
            return Err(self.err(
                doc,
                ptr,
                format!("`$ref` anchors are not supported, found `{text}`"),
            ));
        }
        let key = (doc, target.to_owned());
        if let Some(ty) = self.refs.get(&key) {
            return Ok(ty.clone());
        }
        if let Some(start) = self.stack.iter().position(|k| *k == key) {
            let mut chain: Vec<String> = self
                .stack
                .iter()
                .skip(start)
                .map(|(_, p)| format!("#{p}"))
                .collect();
            chain.push(format!("#{target}"));
            return Err(self.err(
                doc,
                ptr,
                format!(
                    "recursive `$ref` cycle is not supported ({}); Morrow records cannot \
                     contain themselves",
                    chain.join(" -> ")
                ),
            ));
        }
        let root = self.docs.get(doc).map(|d| d.root);
        let Some(schema) = root.and_then(|root| resolve_pointer(root, target)) else {
            return Err(self.err(doc, ptr, format!("`$ref` target `{text}` does not exist")));
        };
        let segments = pointer_segments(target);
        let name = match segments.as_slice() {
            [.., parent, last] if parent == "$defs" || parent == "definitions" => last.clone(),
            _ => hint.to_owned(),
        };
        self.stack.push(key.clone());
        let result = self.schema_ty(doc, target, schema, &name);
        self.stack.pop();
        let ty = result?;
        self.refs.insert(key, ty.clone());
        Ok(ty)
    }

    fn all_of(&mut self, doc: usize, ptr: &str, all: &'a Json, hint: &str) -> Res<Ty> {
        match all {
            Json::Array(items) if items.len() == 1 => match items.first() {
                Some(only) => self.schema_ty(doc, &format!("{ptr}/allOf/0"), only, hint),
                None => Err(self.err(doc, ptr, "`allOf` is empty")),
            },
            _ => Err(self.err(
                doc,
                ptr,
                "`allOf` with several schemas is not supported; merge them into one object \
                 schema",
            )),
        }
    }

    fn union_ty(
        &mut self,
        doc: usize,
        ptr: &str,
        key: &str,
        alternatives: &'a Json,
        hint: &str,
    ) -> Res<Ty> {
        let Json::Array(items) = alternatives else {
            return Err(self.err(doc, ptr, format!("`{key}` must be an array")));
        };
        let typed: Vec<(usize, &'a Json)> = items
            .iter()
            .enumerate()
            .filter(|(_, schema)| !is_null_schema(schema))
            .collect();
        let nullable = typed.len() != items.len();
        match typed.as_slice() {
            [(index, only)] => {
                let ty = self.schema_ty(doc, &format!("{ptr}/{key}/{index}"), only, hint)?;
                Ok(if nullable { ty.optional() } else { ty })
            }
            _ => Err(self.err(
                doc,
                ptr,
                format!(
                    "`{key}` with {} alternatives is not supported: Morrow has no untagged \
                     unions; only a nullable `[T, {{\"type\": \"null\"}}]` is accepted",
                    items.len()
                ),
            )),
        }
    }

    fn type_kind(&self, doc: usize, ptr: &str, obj: &'a [(String, Json)]) -> Res<(Kind<'a>, bool)> {
        let (name, mut nullable) = match get(obj, "type") {
            Some(Json::String(name)) => (Some(name.as_str()), false),
            Some(Json::Array(names)) => self.type_union(doc, ptr, names)?,
            Some(other) => {
                return Err(self.err(
                    doc,
                    ptr,
                    format!(
                        "`type` must be a string or an array, found {}",
                        other.kind()
                    ),
                ));
            }
            None => (None, false),
        };
        if let Some(values) = get(obj, "enum") {
            if name.is_some_and(|n| n != "string") {
                return Err(self.err(
                    doc,
                    ptr,
                    format!(
                        "`enum` of type `{}` is not supported; only string enums map to a \
                         Morrow `enum`",
                        name.unwrap_or_default()
                    ),
                ));
            }
            let (strings, has_null) = self.enum_values(doc, ptr, values)?;
            nullable = nullable || has_null;
            return Ok((Kind::Enum(strings), nullable));
        }
        let kind = match name {
            Some("string") => Kind::String,
            Some("integer") => Kind::Integer,
            Some("number") => Kind::Number,
            Some("boolean") => Kind::Boolean,
            Some("array") => Kind::Array,
            Some("object") => Kind::Object,
            Some("null") => {
                return Err(self.err(
                    doc,
                    ptr,
                    "a schema that only accepts `null` has no Morrow type",
                ));
            }
            Some(other) => {
                return Err(self.err(doc, ptr, format!("unknown JSON Schema type `{other}`")));
            }
            None if get(obj, "properties").is_some()
                || get(obj, "additionalProperties").is_some() =>
            {
                Kind::Object
            }
            None if get(obj, "items").is_some() => Kind::Array,
            None => {
                return Err(self.err(
                    doc,
                    ptr,
                    "the schema has no `type` and accepts any JSON value; Morrow needs a \
                     concrete type",
                ));
            }
        };
        Ok((kind, nullable))
    }

    fn type_union(&self, doc: usize, ptr: &str, names: &'a [Json]) -> Res<(Option<&'a str>, bool)> {
        let mut nullable = false;
        let mut rest = Vec::new();
        for name in names {
            match name {
                Json::String(n) if n == "null" => nullable = true,
                Json::String(n) => rest.push(n.as_str()),
                other => {
                    return Err(self.err(
                        doc,
                        ptr,
                        format!("`type` entries must be strings, found {}", other.kind()),
                    ));
                }
            }
        }
        match rest.as_slice() {
            [one] => Ok((Some(*one), nullable)),
            _ => Err(self.err(
                doc,
                ptr,
                format!(
                    "union type [{}] is not supported; only `[\"T\", \"null\"]` is accepted",
                    names
                        .iter()
                        .filter_map(|n| match n {
                            Json::String(s) => Some(format!("\"{s}\"")),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )),
        }
    }

    fn enum_values(&self, doc: usize, ptr: &str, values: &'a Json) -> Res<(Vec<&'a str>, bool)> {
        let Json::Array(items) = values else {
            return Err(self.err(doc, ptr, "`enum` must be an array"));
        };
        let mut strings = Vec::new();
        let mut has_null = false;
        for value in items {
            match value {
                Json::String(s) => {
                    if !strings.contains(&s.as_str()) {
                        strings.push(s.as_str());
                    }
                }
                Json::Null => has_null = true,
                other => {
                    return Err(self.err(
                        doc,
                        ptr,
                        format!(
                            "`enum` values must be strings, found {}; only string enums map \
                             to a Morrow `enum`",
                            other.kind()
                        ),
                    ));
                }
            }
        }
        if strings.is_empty() {
            return Err(self.err(doc, ptr, "`enum` has no string values"));
        }
        Ok((strings, has_null))
    }

    fn enum_ty(&mut self, obj: &[(String, Json)], values: Vec<&str>, hint: &str) -> Ty {
        let mut names = Names::default();
        let variants: Vec<Variant> = values
            .into_iter()
            .map(|value| Variant {
                name: names.unique(&variant_ident(value)),
                json: value.to_owned(),
            })
            .collect();
        let mut docs = description(obj);
        if variants
            .iter()
            .any(|v| v.json != v.name && v.json != v.name.to_ascii_lowercase())
        {
            if !docs.is_empty() {
                docs.push(String::new());
            }
            let listed: Vec<String> = variants
                .iter()
                .map(|v| format!("`{}` = {}", clean_doc(&v.json), v.name))
                .collect();
            docs.push(format!("JSON values: {}.", listed.join(", ")));
        }
        Ty::Named(self.intern(
            hint,
            Decl::Enum {
                doc: docs,
                variants,
            },
        ))
    }

    fn array_ty(
        &mut self,
        doc: usize,
        ptr: &str,
        obj: &'a [(String, Json)],
        hint: &str,
    ) -> Res<Ty> {
        match get(obj, "items") {
            Some(Json::Array(_)) => Err(self.err(
                doc,
                ptr,
                "tuple arrays (`items` as an array) are not supported; Morrow lists hold one \
                 element type",
            )),
            Some(items) => {
                let item =
                    self.schema_ty(doc, &format!("{ptr}/items"), items, &format!("{hint}Item"))?;
                Ok(Ty::List(Box::new(item)))
            }
            None => Err(self.err(
                doc,
                ptr,
                "an array without `items` accepts any elements; Morrow needs an element type",
            )),
        }
    }

    fn object_ty(
        &mut self,
        doc: usize,
        ptr: &str,
        obj: &'a [(String, Json)],
        hint: &str,
    ) -> Res<Ty> {
        let properties = match get(obj, "properties") {
            Some(Json::Object(entries)) => entries.as_slice(),
            Some(other) => {
                return Err(self.err(
                    doc,
                    ptr,
                    format!("`properties` must be an object, found {}", other.kind()),
                ));
            }
            None => &[],
        };
        let additional = get(obj, "additionalProperties");
        if !properties.is_empty() {
            match additional {
                Some(Json::Object(_)) => {
                    return Err(self.err(
                        doc,
                        ptr,
                        "an object with both `properties` and a typed `additionalProperties` \
                         is not supported; Morrow records have a fixed set of fields",
                    ));
                }
                Some(Json::Bool(true)) => self.warn(
                    doc,
                    ptr,
                    String::from(
                        "`additionalProperties: true` is ignored: the record keeps only the \
                         declared properties",
                    ),
                ),
                _ => {}
            }
            let fields = self.record_fields(doc, ptr, obj, properties, hint)?;
            let decl = Decl::Record {
                doc: description(obj),
                fields,
            };
            return Ok(Ty::Named(self.intern(hint, decl)));
        }
        match additional {
            Some(schema @ Json::Object(_)) => {
                let value = self.schema_ty(
                    doc,
                    &format!("{ptr}/additionalProperties"),
                    schema,
                    &format!("{hint}Value"),
                )?;
                Ok(Ty::Map(Box::new(value)))
            }
            Some(Json::Bool(false)) => {
                let decl = Decl::Record {
                    doc: description(obj),
                    fields: Vec::new(),
                };
                Ok(Ty::Named(self.intern(hint, decl)))
            }
            _ => Err(self.err(
                doc,
                ptr,
                "an open object (no `properties`, and `additionalProperties` is not a schema) \
                 can hold any JSON value; declare its `properties` or give \
                 `additionalProperties` a schema",
            )),
        }
    }

    fn required(
        &self,
        doc: usize,
        ptr: &str,
        obj: &[(String, Json)],
        properties: &[(String, Json)],
    ) -> Res<Vec<String>> {
        let Some(required) = get(obj, "required") else {
            return Ok(Vec::new());
        };
        let Json::Array(items) = required else {
            return Err(self.err(doc, ptr, "`required` must be an array of strings"));
        };
        let mut names = Vec::new();
        for item in items {
            let Json::String(name) = item else {
                return Err(self.err(doc, ptr, "`required` must be an array of strings"));
            };
            if get(properties, name).is_none() {
                return Err(self.err(
                    doc,
                    ptr,
                    format!("required property `{name}` is not declared in `properties`"),
                ));
            }
            names.push(name.clone());
        }
        Ok(names)
    }

    fn record_fields(
        &mut self,
        doc: usize,
        ptr: &str,
        obj: &[(String, Json)],
        properties: &'a [(String, Json)],
        hint: &str,
    ) -> Res<Vec<Field>> {
        let required = self.required(doc, ptr, obj, properties)?;
        let mut names = Names::default();
        let mut fields = Vec::new();
        for (key, schema) in properties {
            let path = format!("{ptr}/properties/{}", escape_pointer(key));
            let ty = self.schema_ty(doc, &path, schema, &format!("{hint}{}", pascal(key)))?;
            let name = names.unique(&field_ident(key));
            let default_value = match schema {
                Json::Object(entries) => get(entries, "default"),
                _ => None,
            };
            let is_required = required.contains(key);
            let (ty, default) = match default_value {
                Some(Json::Null) if !is_required => (ty.optional(), Some(String::from("None"))),
                Some(value) => {
                    let expr = self.default_expr(doc, &format!("{path}/default"), &ty, value)?;
                    (ty, Some(expr))
                }
                None if is_required => (ty, None),
                None => (ty.optional(), Some(String::from("None"))),
            };
            let mut docs = match schema {
                Json::Object(entries) => description(entries),
                _ => Vec::new(),
            };
            if name != *key {
                docs.push(format!("JSON name: `{}`.", clean_doc(key)));
            }
            fields.push(Field {
                name,
                json: key.clone(),
                ty,
                default,
                doc: docs,
            });
        }
        Ok(fields)
    }

    fn default_expr(&self, doc: usize, ptr: &str, ty: &Ty, value: &Json) -> Res<String> {
        let mismatch = || {
            self.err(
                doc,
                ptr,
                format!(
                    "default {} does not fit the field type `{}`",
                    value.kind(),
                    ty.render()
                ),
            )
        };
        match (ty, value) {
            (Ty::Opt(_), Json::Null) => Ok(String::from("None")),
            (Ty::Opt(inner), _) => Ok(format!(
                "Some({})",
                self.default_expr(doc, ptr, inner, value)?
            )),
            (Ty::Bool, Json::Bool(b)) => Ok(b.to_string()),
            (Ty::Int, Json::Number(text)) => {
                text.parse::<i64>().map(|n| n.to_string()).map_err(|_| {
                    self.err(
                        doc,
                        ptr,
                        format!("default `{text}` is not a 64-bit integer"),
                    )
                })
            }
            (Ty::Float, Json::Number(text)) => match text.parse::<f64>() {
                Ok(n) if n.is_finite() => Ok(format_float_canonical(n)),
                _ => Err(self.err(doc, ptr, format!("default `{text}` is not a finite float"))),
            },
            (Ty::Str, Json::String(s)) => Ok(string_literal(s)),
            (Ty::List(inner), Json::Array(items)) => {
                let mut parts = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    parts.push(self.default_expr(doc, &format!("{ptr}/{i}"), inner, item)?);
                }
                Ok(format!("[{}]", parts.join(", ")))
            }
            (Ty::Map(inner), Json::Object(entries)) => {
                if entries.is_empty() {
                    return Ok(String::from("[:]"));
                }
                let mut parts = Vec::new();
                for (key, item) in entries {
                    let path = format!("{ptr}/{}", escape_pointer(key));
                    let expr = self.default_expr(doc, &path, inner, item)?;
                    parts.push(format!("{}: {expr}", string_literal(key)));
                }
                Ok(format!("[{}]", parts.join(", ")))
            }
            (Ty::Named(name), _) => match self.types.get(name) {
                Some(Decl::Enum { variants, .. }) => match value {
                    Json::String(s) => variants
                        .iter()
                        .find(|v| v.json == *s)
                        .map(|v| format!("{name}::{}", v.name))
                        .ok_or_else(|| {
                            self.err(
                                doc,
                                ptr,
                                format!("default `{s}` is not a value of the enum"),
                            )
                        }),
                    _ => Err(mismatch()),
                },
                Some(Decl::Record { fields, .. }) => match value {
                    Json::Object(entries) => self.record_default(doc, ptr, name, fields, entries),
                    _ => Err(mismatch()),
                },
                None => Err(mismatch()),
            },
            _ => Err(mismatch()),
        }
    }

    fn record_default(
        &self,
        doc: usize,
        ptr: &str,
        name: &str,
        fields: &[Field],
        entries: &[(String, Json)],
    ) -> Res<String> {
        for (key, _) in entries {
            if !fields.iter().any(|f| f.json == *key) {
                return Err(self.err(
                    doc,
                    ptr,
                    format!("default sets `{key}`, which `{name}` does not declare"),
                ));
            }
        }
        let mut parts = Vec::new();
        for field in fields {
            match get(entries, &field.json) {
                Some(value) => {
                    let path = format!("{ptr}/{}", escape_pointer(&field.json));
                    let expr = self.default_expr(doc, &path, &field.ty, value)?;
                    parts.push(format!("{}: {expr}", field.name));
                }
                None if field.default.is_some() => {}
                None => {
                    return Err(self.err(
                        doc,
                        ptr,
                        format!("default omits required field `{}` of `{name}`", field.json),
                    ));
                }
            }
        }
        Ok(format!("{name}({})", parts.join(", ")))
    }

    /// Register `decl` under a name derived from `hint`, reusing an identical declaration.
    fn intern(&mut self, hint: &str, decl: Decl) -> String {
        let base = type_ident(hint);
        let mut suffix: u32 = 1;
        loop {
            let name = if suffix == 1 {
                base.clone()
            } else {
                format!("{base}{suffix}")
            };
            match self.types.get(&name) {
                None => {
                    self.types.insert(name.clone(), decl);
                    return name;
                }
                Some(existing) if *existing == decl => return name,
                Some(_) => suffix = suffix.saturating_add(1),
            }
        }
    }

    fn tool(
        &mut self,
        path: &str,
        tool_name: &str,
        tool: &'a Json,
        returns: ReturnStyle,
        names: &mut Names,
    ) -> Res<ExternFn> {
        let Json::Object(entries) = tool else {
            return Err(InterfaceError::new(path, "an MCP tool must be an object"));
        };
        let pascal_name = pascal(tool_name);
        let Some(input) = get(entries, "inputSchema") else {
            return Err(InterfaceError::new(
                path,
                format!("MCP tool `{tool_name}` has no `inputSchema`"),
            ));
        };
        let doc = self.add_doc(input, &format!("{path}/inputSchema"));
        self.stack.push((doc, String::new()));
        let params = self.tool_params(doc, input, &pascal_name);
        self.stack.pop();
        let (params, param_docs) = params?;
        let mut notes = Vec::new();
        let ret = if let Some(output) = get(entries, "outputSchema") {
            let doc = self.add_doc(output, &format!("{path}/outputSchema"));
            self.stack.push((doc, String::new()));
            let ty = self.schema_ty(doc, "", output, &format!("{pascal_name}Output"));
            self.stack.pop();
            ty?
        } else {
            self.warnings.push(InterfaceWarning {
                pointer: path.to_owned(),
                message: format!(
                    "MCP tool `{tool_name}` has no `outputSchema`; `{}` returns the tool's text \
                     content as `String`",
                    fn_ident(tool_name)
                ),
            });
            notes.push(String::from(
                "Returns the tool's text content: the tool declares no `outputSchema`.",
            ));
            Ty::Str
        };
        let name = names.unique(&fn_ident(tool_name));
        if name != tool_name {
            notes.push(format!("MCP tool: `{}`.", clean_doc(tool_name)));
        }
        if let Some(Json::Object(annotations)) = get(entries, "annotations") {
            let hints: Vec<&str> = [
                ("readOnlyHint", "read-only"),
                ("destructiveHint", "destructive"),
                ("idempotentHint", "idempotent"),
                ("openWorldHint", "open-world"),
            ]
            .into_iter()
            .filter(|(key, _)| matches!(get(annotations, key), Some(Json::Bool(true))))
            .map(|(_, label)| label)
            .collect();
            if !hints.is_empty() {
                notes.push(format!("MCP hints: {}.", hints.join(", ")));
            }
        }
        let mut doc_lines = description(entries);
        for block in [param_docs, notes] {
            if block.is_empty() {
                continue;
            }
            if !doc_lines.is_empty() {
                doc_lines.push(String::new());
            }
            doc_lines.extend(block);
        }
        Ok(ExternFn {
            name,
            tool: tool_name.to_owned(),
            doc: doc_lines,
            params,
            ret,
            returns,
        })
    }

    /// Parameters of a tool and doc lines describing them.
    ///
    /// Flat parameters when every property is required and has no default; otherwise one
    /// `input: <Tool>Input` record parameter.
    fn tool_params(&mut self, doc: usize, input: &'a Json, pascal_name: &str) -> Res<Params> {
        let obj = self.schema_object(doc, "", input)?;
        let properties = match get(obj, "properties") {
            Some(Json::Object(entries)) => entries.as_slice(),
            _ => &[],
        };
        let composite = ["$ref", "allOf", "anyOf", "oneOf"]
            .iter()
            .any(|key| get(obj, key).is_some())
            || matches!(get(obj, "additionalProperties"), Some(Json::Object(_)));
        if properties.is_empty() && !composite {
            self.check_keywords(doc, "", obj)?;
            match get(obj, "additionalProperties") {
                Some(Json::Bool(true)) => {
                    return Err(self.err(
                        doc,
                        "",
                        "an open object (`additionalProperties: true` with no `properties`) can \
                         hold any JSON value; declare its `properties` or give \
                         `additionalProperties` a schema",
                    ));
                }
                Some(Json::Bool(false)) | None => {}
                Some(other) => {
                    return Err(self.err(
                        doc,
                        "/additionalProperties",
                        format!(
                            "`additionalProperties` must be a boolean or schema object, found {}",
                            other.kind()
                        ),
                    ));
                }
            }
            return match get(obj, "type") {
                None => Ok((Vec::new(), Vec::new())),
                Some(Json::String(t)) if t == "object" => Ok((Vec::new(), Vec::new())),
                Some(_) => Err(self.err(doc, "", "an MCP `inputSchema` must be an object schema")),
            };
        }
        let required = self.required(doc, "", obj, properties)?;
        let flat = !composite
            && properties.iter().all(|(key, schema)| {
                required.contains(key)
                    && !matches!(schema, Json::Object(e) if get(e, "default").is_some())
            });
        if !flat {
            let ty = self.schema_ty(doc, "", input, &format!("{pascal_name}Input"))?;
            return Ok((vec![(String::from("input"), ty)], Vec::new()));
        }
        self.check_keywords(doc, "", obj)?;
        if matches!(get(obj, "type"), Some(t) if *t != Json::String(String::from("object"))) {
            return Err(self.err(doc, "", "an MCP `inputSchema` must be an object schema"));
        }
        let mut names = Names::default();
        let mut params = Vec::new();
        let mut docs = Vec::new();
        for (key, schema) in properties {
            let path = format!("/properties/{}", escape_pointer(key));
            let ty =
                self.schema_ty(doc, &path, schema, &format!("{pascal_name}{}", pascal(key)))?;
            let name = names.unique(&field_ident(key));
            let mut about = match schema {
                Json::Object(entries) => description(entries).join(" "),
                _ => String::new(),
            };
            if name != *key {
                about = format!("{about} (JSON name `{}`)", clean_doc(key));
                about = about.trim().to_owned();
            }
            if !about.is_empty() {
                docs.push(format!("- `{name}`: {about}"));
            }
            params.push((name, ty));
        }
        Ok((params, docs))
    }

    fn render_types(&self, header: &[String]) -> String {
        let mut text = String::new();
        push_doc(&mut text, "", header);
        for (name, decl) in &self.types {
            text.push('\n');
            match decl {
                Decl::Record { doc, fields } => {
                    push_doc(&mut text, "", doc);
                    if fields.is_empty() {
                        let _ = writeln!(text, "pub record {name} {{}}");
                        continue;
                    }
                    let _ = writeln!(text, "pub record {name} {{");
                    for field in fields {
                        push_doc(&mut text, "    ", &field.doc);
                        let _ = write!(text, "    {}: {}", field.name, field.ty.render());
                        if let Some(default) = &field.default {
                            let _ = write!(text, " = {default}");
                        }
                        text.push_str(",\n");
                    }
                    text.push_str("}\n");
                }
                Decl::Enum { doc, variants } => {
                    push_doc(&mut text, "", doc);
                    let _ = writeln!(text, "pub enum {name} {{");
                    for variant in variants {
                        let _ = writeln!(text, "    {},", variant.name);
                    }
                    text.push_str("}\n");
                }
            }
        }
        text
    }

    fn finish(self, text: &str, functions: Vec<GeneratedFn>) -> Res<GeneratedInterface> {
        let source = format_generated(text)?;
        Ok(GeneratedInterface {
            source,
            types: self.types.into_keys().collect(),
            functions,
            warnings: self.warnings,
        })
    }
}

/// The type a schema's `type`/`enum` keywords select.
enum Kind<'a> {
    String,
    Integer,
    Number,
    Boolean,
    Enum(Vec<&'a str>),
    Array,
    Object,
}

fn render_extern(text: &mut String, f: &ExternFn) {
    text.push('\n');
    push_doc(text, "", &f.doc);
    let params: Vec<String> = f
        .params
        .iter()
        .map(|(name, ty)| format!("{name}: {}", ty.render()))
        .collect();
    let ret = match f.returns {
        ReturnStyle::Result => format!("Result<{}, String>", f.ret.render()),
        ReturnStyle::Direct => f.ret.render(),
    };
    let _ = writeln!(
        text,
        "pub extern fn {}({}) -> {ret}",
        f.name,
        params.join(", ")
    );
}

fn push_doc(text: &mut String, indent: &str, lines: &[String]) {
    for line in lines {
        text.push_str(indent);
        if line.is_empty() {
            text.push_str("///\n");
        } else {
            text.push_str("/// ");
            text.push_str(line);
            text.push('\n');
        }
    }
}

#[cfg(feature = "fmt")]
fn format_generated(text: &str) -> Res<String> {
    crate::format_source(text).map_err(|diags| {
        let first = diags
            .first()
            .map_or_else(String::new, |d| format!(": {}", d.message));
        InterfaceError::new(
            "",
            format!("internal error: the generated interface does not parse{first}"),
        )
    })
}

#[cfg(not(feature = "fmt"))]
#[allow(clippy::unnecessary_wraps)]
fn format_generated(text: &str) -> Res<String> {
    Ok(text.to_owned())
}

// ----- JSON helpers --------------------------------------------------------------------------

fn get<'a>(entries: &'a [(String, Json)], key: &str) -> Option<&'a Json> {
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn is_null_schema(schema: &Json) -> bool {
    match schema {
        Json::Object(entries) => {
            matches!(get(entries, "type"), Some(Json::String(t)) if t == "null")
                && entries
                    .iter()
                    .all(|(k, _)| k == "type" || ANNOTATIONS.contains(&k.as_str()))
        }
        _ => false,
    }
}

/// Doc lines from a schema's `description`.
fn description(entries: &[(String, Json)]) -> Vec<String> {
    let Some(Json::String(text)) = get(entries, "description") else {
        return Vec::new();
    };
    let mut lines: Vec<String> = text.lines().map(clean_doc).collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    while lines.first().is_some_and(String::is_empty) {
        lines.remove(0);
    }
    lines
}

/// One doc-comment line: control characters become spaces, trailing space is dropped.
fn clean_doc(line: &str) -> String {
    line.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn escape_pointer(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn pointer_segments(pointer: &str) -> Vec<String> {
    pointer
        .split('/')
        .skip(1)
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect()
}

fn resolve_pointer<'a>(root: &'a Json, pointer: &str) -> Option<&'a Json> {
    let mut node = root;
    for segment in pointer_segments(pointer) {
        node = match node {
            Json::Object(entries) => get(entries, &segment)?,
            Json::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(node)
}

/// A Morrow string literal for `s`.
fn string_literal(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:X}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ----- naming --------------------------------------------------------------------------------

const KEYWORDS: &[&str] = &[
    "import", "pub", "const", "record", "enum", "fn", "extern", "let", "mut", "if", "else",
    "match", "for", "in", "while", "break", "continue", "return", "true", "false", "type", "async",
    "await", "trait", "impl", "comptime", "defer", "loop", "struct", "self", "Self", "test",
    "mock", "expect",
];

/// Names a generated type may not take.
const BUILTIN_TYPES: &[&str] = &[
    "Unit", "Bool", "Int", "Float", "String", "List", "Map", "Option", "Result", "Self", "Some",
    "None", "Ok", "Err",
];

fn is_keyword(name: &str) -> bool {
    KEYWORDS.contains(&name)
}

/// Words of `text`: ASCII alphanumeric runs, also split at lower-to-upper camelCase steps and
/// before the last capital of an acronym (`HTTPServer` -> `HTTP`, `Server`).
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            continue;
        }
        let prev = i.checked_sub(1).and_then(|p| chars.get(p)).copied();
        let next = chars.get(i.saturating_add(1)).copied();
        let boundary = c.is_ascii_uppercase()
            && prev.is_some_and(|p| {
                p.is_ascii_lowercase()
                    || p.is_ascii_digit()
                    || (p.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase()))
            });
        if boundary && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        current.push(c);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out.into_iter()
}

fn pascal(text: &str) -> String {
    words(text)
        .map(|word| {
            let lower = word.to_ascii_lowercase();
            let mut chars = lower.chars();
            chars.next().map_or_else(String::new, |first| {
                let mut s = first.to_ascii_uppercase().to_string();
                s.push_str(chars.as_str());
                s
            })
        })
        .collect()
}

fn snake(text: &str) -> String {
    words(text)
        .map(|w| w.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("_")
}

fn starts_with_digit(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_digit())
}

fn type_ident(hint: &str) -> String {
    let mut name = pascal(hint);
    if name.is_empty() {
        name = String::from("Type");
    }
    if starts_with_digit(&name) {
        name = format!("T{name}");
    }
    if BUILTIN_TYPES.contains(&name.as_str()) {
        name.push_str("Type");
    }
    name
}

fn variant_ident(value: &str) -> String {
    let mut name = pascal(value);
    if name.is_empty() {
        name = String::from("Empty");
    }
    if starts_with_digit(&name) {
        name = format!("V{name}");
    }
    if BUILTIN_TYPES.contains(&name.as_str()) {
        name.push_str("Value");
    }
    name
}

fn snake_ident(text: &str, fallback: &str) -> String {
    let mut name = snake(text);
    if name.is_empty() {
        fallback.clone_into(&mut name);
    }
    if starts_with_digit(&name) {
        name = format!("n_{name}");
    }
    if is_keyword(&name) {
        name.push('_');
    }
    name
}

fn field_ident(key: &str) -> String {
    snake_ident(key, "field")
}

fn fn_ident(tool: &str) -> String {
    snake_ident(tool, "tool")
}

/// Hands out unique names: a repeated name gets a `_2`, `_3`, ... (or `2`, `3`) suffix.
#[derive(Default)]
struct Names {
    taken: Vec<String>,
}

impl Names {
    fn unique(&mut self, base: &str) -> String {
        let separator = if base.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            ""
        } else {
            "_"
        };
        let mut name = base.to_owned();
        let mut suffix: u32 = 1;
        while self.taken.contains(&name) {
            suffix = suffix.saturating_add(1);
            name = format!("{base}{separator}{suffix}");
        }
        self.taken.push(name.clone());
        name
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;

    #[test]
    fn names_follow_morrow_conventions() {
        assert_eq!(pascal("in_progress"), "InProgress");
        assert_eq!(pascal("HTTPServer"), "HttpServer");
        assert_eq!(pascal("userID"), "UserId");
        assert_eq!(snake("customerId"), "customer_id");
        assert_eq!(snake("list-orders"), "list_orders");
        assert_eq!(snake("github.createIssue"), "github_create_issue");
        assert_eq!(field_ident("type"), "type_");
        assert_eq!(field_ident("2fa"), "n_2fa");
        assert_eq!(field_ident("ñ"), "field");
        assert_eq!(type_ident("result"), "ResultType");
        assert_eq!(variant_ident("none"), "NoneValue");
        assert_eq!(variant_ident("1st"), "V1st");
        let mut names = Names::default();
        assert_eq!(names.unique("a"), "a");
        assert_eq!(names.unique("a"), "a_2");
    }

    #[test]
    fn pointers_round_trip() {
        assert_eq!(escape_pointer("a/b~c"), "a~1b~0c");
        assert_eq!(pointer_segments("/$defs/a~1b~0c"), ["$defs", "a/b~c"]);
    }

    #[test]
    fn string_literals_escape() {
        assert_eq!(string_literal("a\"b\\\n\u{1}"), "\"a\\\"b\\\\\\n\\u{1}\"");
    }
}
