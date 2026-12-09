//! Rust back end of `morrow bindgen`.
//!
//! The output depends only on `std` and `morrow` and is written to compile without warnings
//! under `clippy::pedantic` and `clippy::nursery` with `missing_docs` enabled. Every path is
//! fully qualified (`::std::result::Result`, `::morrow::HostValue`) so the file can be
//! `include!`d into any module, whatever that module imports. Lint allowances are emitted only
//! where Morrow source decides the shape of an item: names, doc text, and field counts.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use morrow::MapKeyType;

use super::{ConstTy, ExpectedConst, Function, Model, Nominal, Param, Shape, Ty};
use crate::args::BindgenMode;

/// Rust keywords (2024 edition, strict and reserved) that need a raw identifier.
const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate",
    "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl",
    "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "true", "try", "type",
    "typeof", "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

/// Keywords that cannot be raw identifiers.
const NOT_RAW: &[&str] = &["crate", "self", "Self", "super", "_"];

/// Type names the generated code itself uses.
const RESERVED_TYPES: &[&str] = &[
    "BindError",
    "BindgenSignature",
    "Capability",
    "ExternCall",
    "Externs",
    "H",
    "InvokeError",
    "S",
    "Self",
    "VerifyError",
];

/// Module-level function and constant names the generated code itself uses.
const RESERVED_FNS: &[&str] = &[
    "bindgen_arity",
    "bindgen_check_signature",
    "bindgen_from",
    "bindgen_host_error",
    "bindgen_render_def",
    "bindgen_render_signature",
    "bindgen_render_type",
    "decode_pending_call",
    "deferred_linker",
    "instantiate",
    "instantiate_deferred",
    "linker",
    "reachable_capabilities",
    "verify",
];

/// Functions longer than this get `#[allow(clippy::too_many_lines)]` (Clippy's limit is 100).
const LONG_FN_LINES: usize = 90;

/// Clippy's `too_many_arguments` limit.
const MAX_ARGS: usize = 7;

const RESULT: &str = "::std::result::Result";
const OK: &str = "::std::result::Result::Ok";
const ERR: &str = "::std::result::Result::Err";
const VCE: &str = "::morrow::ValueConversionError";
const OPTION: &str = "::std::option::Option";
const SOME: &str = "::std::option::Option::Some";
const NONE: &str = "::std::option::Option::None";

const CONTRACT_ERROR: &str = r#"/// A plugin program does not match the interface contract. See [`verify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    /// An export or extern does not match the interface.
    Signature(VerifyError),
    /// The program omits a required public constant.
    MissingConst {
        /// The constant's Morrow name.
        name: &'static str,
        /// The expected Morrow type.
        expected: &'static str,
    },
    /// The program declares a public constant with the wrong type or an invalid string reference.
    ConstTypeMismatch {
        /// The constant's Morrow name.
        name: &'static str,
        /// The expected Morrow type.
        expected: &'static str,
        /// The actual Morrow type or a description of invalid metadata.
        actual: ::std::string::String,
    },
}

impl ::core::fmt::Display for ContractError {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        match self {
            Self::Signature(err) => ::core::fmt::Display::fmt(err, f),
            Self::MissingConst { name, expected } => {
                write!(f, "plugin must declare `pub const {name}: {expected}`")
            }
            Self::ConstTypeMismatch { name, expected, actual } => {
                write!(f, "public constant `{name}` has `{actual}`, expected `{expected}`")
            }
        }
    }
}

impl ::std::error::Error for ContractError {
    fn source(&self) -> ::std::option::Option<&(dyn ::std::error::Error + 'static)> {
        match self {
            Self::Signature(err) => ::std::option::Option::Some(err),
            Self::MissingConst { .. } | Self::ConstTypeMismatch { .. } => ::std::option::Option::None,
        }
    }
}

impl ::std::convert::From<VerifyError> for ContractError {
    fn from(err: VerifyError) -> Self {
        Self::Signature(err)
    }
}

"#;

const CHECK_CONSTS: &str = r"    for &(name, expected, optional) in BINDGEN_CONSTS {
        if let ::std::option::Option::Some(found) = program.find_pub_const(name) {
            let actual = found.value.type_name();
            if actual != expected {
                return ::std::result::Result::Err(ContractError::ConstTypeMismatch {
                    name,
                    expected,
                    actual: actual.to_owned(),
                });
            }
        } else if !optional {
            return ::std::result::Result::Err(ContractError::MissingConst { name, expected });
        }
    }
";

/// Private helpers behind the generated `verify`: the runtime twin of `super::contract`.
const SIGNATURE_HELPERS: &str = "/// Compare a program's signature with the contract by structure.
fn bindgen_check_signature(
    kind: &str,
    expected: &BindgenSignature,
    types: &::morrow::TypeTable,
    sig: &::morrow::FnSig,
) -> ::std::result::Result<(), VerifyError> {
    let mut defs = ::std::collections::BTreeMap::new();
    let found = bindgen_render_signature(types, sig, &mut defs);
    if found != expected.signature {
        return ::std::result::Result::Err(VerifyError {
            message: ::std::format!(
                \"{kind} `{}` has signature `{found}`, but the contract expects `{}`\",
                expected.name, expected.signature
            ),
        });
    }
    for (name, def) in expected.types {
        match defs.get(*name) {
            ::std::option::Option::Some(found) if found.as_str() == *def => {}
            ::std::option::Option::Some(found) => {
                return ::std::result::Result::Err(VerifyError {
                    message: ::std::format!(
                        \"type `{name}` of {kind} `{}` is `{found}`, but the contract expects `{def}`\",
                        expected.name
                    ),
                });
            }
            ::std::option::Option::None => {
                return ::std::result::Result::Err(VerifyError {
                    message: ::std::format!(
                        \"{kind} `{}` does not use type `{name}`, which the contract expects\",
                        expected.name
                    ),
                });
            }
        }
    }
    ::std::result::Result::Ok(())
}

/// Canonical structural form of `sig`, collecting every reached type into `defs`.
fn bindgen_render_signature(
    types: &::morrow::TypeTable,
    sig: &::morrow::FnSig,
    defs: &mut ::std::collections::BTreeMap<::std::string::String, ::std::string::String>,
) -> ::std::string::String {
    let mut out = ::std::string::String::from(\"(\");
    for (i, param) in sig.params.iter().enumerate() {
        if i > 0 {
            out.push_str(\", \");
        }
        bindgen_render_type(types, param, defs, &mut out);
    }
    out.push_str(\") -> \");
    bindgen_render_type(types, &sig.ret, defs, &mut out);
    out
}

fn bindgen_render_type(
    types: &::morrow::TypeTable,
    ty: &::morrow::TypeRef,
    defs: &mut ::std::collections::BTreeMap<::std::string::String, ::std::string::String>,
    out: &mut ::std::string::String,
) {
    match ty {
        ::morrow::TypeRef::Unit => out.push_str(\"Unit\"),
        ::morrow::TypeRef::Bool => out.push_str(\"Bool\"),
        ::morrow::TypeRef::Int => out.push_str(\"Int\"),
        ::morrow::TypeRef::Float => out.push_str(\"Float\"),
        ::morrow::TypeRef::String => out.push_str(\"String\"),
        ::morrow::TypeRef::List(inner) => {
            out.push_str(\"List<\");
            bindgen_render_type(types, inner, defs, out);
            out.push('>');
        }
        ::morrow::TypeRef::Map(key, value) => {
            out.push_str(match key {
                ::morrow::MapKeyType::Int => \"Map<Int, \",
                ::morrow::MapKeyType::String => \"Map<String, \",
            });
            bindgen_render_type(types, value, defs, out);
            out.push('>');
        }
        ::morrow::TypeRef::Option(inner) => {
            out.push_str(\"Option<\");
            bindgen_render_type(types, inner, defs, out);
            out.push('>');
        }
        ::morrow::TypeRef::Result(ok, err) => {
            out.push_str(\"Result<\");
            bindgen_render_type(types, ok, defs, out);
            out.push_str(\", \");
            bindgen_render_type(types, err, defs, out);
            out.push('>');
        }
        ::morrow::TypeRef::Record(id) | ::morrow::TypeRef::Enum(id) => {
            let ::std::option::Option::Some(def) = types.get(*id) else {
                out.push_str(\"<unknown type>\");
                return;
            };
            let name = def.name();
            out.push_str(name);
            if defs.contains_key(name) {
                return;
            }
            defs.insert(name.to_owned(), ::std::string::String::new());
            let text = bindgen_render_def(types, def, defs);
            defs.insert(name.to_owned(), text);
        }
    }
}

fn bindgen_render_def(
    types: &::morrow::TypeTable,
    def: &::morrow::TypeDef,
    defs: &mut ::std::collections::BTreeMap<::std::string::String, ::std::string::String>,
) -> ::std::string::String {
    let mut out = ::std::string::String::new();
    match def {
        ::morrow::TypeDef::Record { fields, .. } => {
            out.push_str(\"record {\");
            for (i, field) in fields.iter().enumerate() {
                out.push_str(if i == 0 { \" \" } else { \", \" });
                out.push_str(&field.name);
                out.push_str(\": \");
                bindgen_render_type(types, &field.ty, defs, &mut out);
            }
            out.push_str(if fields.is_empty() { \"}\" } else { \" }\" });
        }
        ::morrow::TypeDef::Enum { variants, .. } => {
            out.push_str(\"enum {\");
            for (i, variant) in variants.iter().enumerate() {
                out.push_str(if i == 0 { \" \" } else { \", \" });
                out.push_str(&variant.name);
                if !variant.payload.is_empty() {
                    out.push('(');
                    for (j, ty) in variant.payload.iter().enumerate() {
                        if j > 0 {
                            out.push_str(\", \");
                        }
                        bindgen_render_type(types, ty, defs, &mut out);
                    }
                    out.push(')');
                }
            }
            out.push_str(if variants.is_empty() { \"}\" } else { \" }\" });
        }
    }
    out
}

";

// ----- identifiers ------------------------------------------------------------------------

/// `name` as a Rust identifier: raw for keywords, `name_` where raw is not allowed.
fn escape(name: &str) -> String {
    if NOT_RAW.contains(&name) {
        format!("{name}_")
    } else if KEYWORDS.contains(&name) {
        format!("r#{name}")
    } else {
        name.to_owned()
    }
}

/// rustc's `non_snake_case` rule.
fn is_snake(name: &str) -> bool {
    let trimmed = name.trim_matches('_');
    !trimmed.contains("__") && !trimmed.chars().any(char::is_uppercase)
}

fn to_snake(name: &str) -> String {
    if is_snake(name) {
        return name.to_owned();
    }
    let mut out = String::new();
    let mut prev: Option<char> = None;
    for c in name.chars() {
        if c.is_uppercase() {
            if prev.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit()) {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else if c != '_' || !out.ends_with('_') {
            out.push(c);
        }
        prev = Some(c);
    }
    out
}

const fn has_case(c: char) -> bool {
    c.is_uppercase() || c.is_lowercase()
}

/// rustc's `non_camel_case_types` rule.
fn is_camel(name: &str) -> bool {
    let trimmed = name.trim_matches('_');
    let Some(first) = trimmed.chars().next() else {
        return true;
    };
    let chars: Vec<char> = trimmed.chars().collect();
    !first.is_lowercase()
        && !trimmed.contains("__")
        && !chars.windows(2).any(|pair| match pair {
            [a, '_'] => has_case(*a),
            ['_', b] => has_case(*b),
            _ => false,
        })
}

fn to_camel(name: &str) -> String {
    if is_camel(name) {
        return name.to_owned();
    }
    let mut out = String::new();
    for part in name.split('_').filter(|part| !part.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        String::from("Value")
    } else {
        out
    }
}

/// Claim `base` in `taken`, or `base{sep}2`, `base{sep}3`, ... when it is already in use.
fn claim(taken: &mut BTreeSet<String>, base: &str, sep: &str) -> String {
    if taken.insert(base.to_owned()) {
        return base.to_owned();
    }
    for n in 2..=u32::MAX {
        let candidate = format!("{base}{sep}{n}");
        if taken.insert(candidate.clone()) {
            return candidate;
        }
    }
    base.to_owned()
}

/// Rust names for every function parameter, unique and clear of `reserved`.
fn param_names(params: &[Param], reserved: &[&str]) -> Vec<String> {
    let mut taken: BTreeSet<String> = reserved.iter().map(|s| (*s).to_owned()).collect();
    params
        .iter()
        .map(|p| {
            let base = to_snake(&p.name);
            let base = if taken.contains(&base) {
                format!("{base}_arg")
            } else {
                base
            };
            escape(&claim(&mut taken, &base, "_"))
        })
        .collect()
}

struct ExternNames {
    method: String,
    variant: String,
    params: Vec<String>,
}

struct ExportNames {
    call: String,
    start: String,
    decode: String,
    params: Vec<String>,
}

/// Every Rust identifier the output uses for Morrow items.
struct Naming {
    /// Qualified Morrow type name to Rust type name.
    types: BTreeMap<String, String>,
    /// Qualified Morrow type name to the Rust names of its fields or variants, in order.
    members: BTreeMap<String, Vec<String>>,
    externs: Vec<ExternNames>,
    exports: Vec<ExportNames>,
    consts: Vec<String>,
}

impl Naming {
    fn new(model: &Model) -> Self {
        let mut taken: BTreeSet<String> = RESERVED_TYPES.iter().map(|s| (*s).to_owned()).collect();
        if !model.consts.is_empty() {
            taken.insert(String::from("ContractError"));
        }
        let mut types = BTreeMap::new();
        let mut members = BTreeMap::new();
        for nominal in &model.types {
            let short = nominal
                .name
                .rsplit_once('.')
                .map_or(nominal.name.as_str(), |(_, short)| short);
            let mut base = to_camel(short);
            if taken.contains(&base) {
                base = to_camel(&nominal.name.replace('.', "_"));
            }
            types.insert(nominal.name.clone(), claim(&mut taken, &base, ""));
            let mut inner = BTreeSet::new();
            let names = match &nominal.shape {
                Shape::Record(fields) => fields
                    .iter()
                    .map(|f| escape(&claim(&mut inner, &to_snake(&f.name), "_")))
                    .collect(),
                Shape::Enum(variants) => variants
                    .iter()
                    .map(|v| {
                        let base = to_camel(&v.name);
                        let base = if base == "Self" {
                            String::from("SelfValue")
                        } else {
                            base
                        };
                        claim(&mut inner, &base, "")
                    })
                    .collect(),
            };
            members.insert(nominal.name.clone(), names);
        }

        let mut methods = BTreeSet::new();
        let mut variants = BTreeSet::new();
        let externs = model
            .externs
            .iter()
            .map(|ext| ExternNames {
                method: escape(&claim(&mut methods, &to_snake(&ext.short), "_")),
                variant: claim(&mut variants, &to_camel(&ext.short), ""),
                params: param_names(&ext.params, &["ctx", "self"]),
            })
            .collect();

        let mut fns: BTreeSet<String> = RESERVED_FNS.iter().map(|s| (*s).to_owned()).collect();
        let exports = model
            .exports
            .iter()
            .map(|export| {
                let snake = to_snake(&export.short);
                let free = |fns: &BTreeSet<String>, base: &str| {
                    !fns.contains(base)
                        && !fns.contains(&format!("start_{base}"))
                        && !fns.contains(&format!("decode_{base}_return"))
                };
                let mut base = snake.clone();
                if !free(&fns, &base) {
                    base = format!("{snake}_export");
                }
                for n in 2..=u32::MAX {
                    if free(&fns, &base) {
                        break;
                    }
                    base = format!("{snake}_export_{n}");
                }
                let names = ExportNames {
                    call: escape(&base),
                    start: format!("start_{base}"),
                    decode: format!("decode_{base}_return"),
                    params: param_names(
                        &export.params,
                        &["args", "host", "instance", "limits", "outcome", "vm"],
                    ),
                };
                fns.insert(names.call.clone());
                fns.insert(base);
                fns.insert(names.start.clone());
                fns.insert(names.decode.clone());
                names
            })
            .collect();

        let consts = model
            .consts
            .iter()
            .map(|expected| claim(&mut fns, &escape(&to_snake(&expected.name)), "_"))
            .collect();

        Self {
            types,
            members,
            externs,
            exports,
            consts,
        }
    }
}

// ----- output helpers ---------------------------------------------------------------------

fn render_const_accessor(out: &mut String, expected: &ExpectedConst, name: &str) {
    let constant = lit(&expected.name);
    let ty = lit(expected.ty.morrow());
    if let Some(text) = &expected.doc {
        morrow_doc(out, "", text);
        doc(out, "", "");
    }
    let (rust_ty, pattern, read) = match expected.ty {
        ConstTy::Unit => ("()", "Unit", "()"),
        ConstTy::Bool => ("bool", "Bool(value)", "*value"),
        ConstTy::Int => ("i64", "Int(value)", "*value"),
        ConstTy::Float => ("f64", "Float(value)", "*value"),
        ConstTy::String => (
            "::std::string::String",
            "String(index)",
            "program.string(*index).map(::std::borrow::ToOwned::to_owned)",
        ),
        ConstTy::StringList => (
            "::std::vec::Vec<::std::string::String>",
            "StringList(indices)",
            "indices.iter()
        .map(|&index| program.string(index).map(::std::borrow::ToOwned::to_owned))
        .collect::<::std::option::Option<_>>()",
        ),
    };
    let is_text = matches!(expected.ty, ConstTy::String | ConstTy::StringList);
    let (lookup, result, mismatch, value) = if expected.optional {
        let value = if is_text {
            read.to_owned()
        } else {
            format!("{SOME}({read})")
        };
        let _ = write!(
            out,
            "/// Read `{}` as `{}`. Returns `None` if it is absent or has the wrong type.
#[must_use]
",
            expected.name,
            expected.ty.morrow(),
        );
        (
            format!("let found = program.find_pub_const({constant})?;"),
            format!("{OPTION}<{rust_ty}>"),
            NONE.to_owned(),
            value,
        )
    } else {
        let value = if is_text {
            format!(
                "{read}.ok_or_else(|| ContractError::ConstTypeMismatch {{
        name: {constant},
        expected: {ty},
        actual: \"an invalid string pool reference\".to_owned(),
    }})"
            )
        } else {
            format!("{OK}({read})")
        };
        let _ = write!(
            out,
            "/// Read the required `{}` as `{}`.
///
/// # Errors
///
/// Returns [`ContractError::MissingConst`] if it is absent or
/// [`ContractError::ConstTypeMismatch`] if its value does not match the contract.
",
            expected.name,
            expected.ty.morrow(),
        );
        (
            format!(
                "let {SOME}(found) = program.find_pub_const({constant}) else {{
        return {ERR}(ContractError::MissingConst {{ name: {constant}, expected: {ty} }});
    }};"
            ),
            format!("{RESULT}<{rust_ty}, ContractError>"),
            format!(
                "{ERR}(ContractError::ConstTypeMismatch {{
            name: {constant},
            expected: {ty},
            actual: found.value.type_name().to_owned(),
        }})"
            ),
            value,
        )
    };
    let _ = write!(
        out,
        "pub fn {name}(program: &::morrow::Program) -> {result} {{
    {lookup}
    let ::morrow::PublicConstValue::{pattern} = &found.value else {{
        return {mismatch};
    }};
    {value}
}}

"
    );
}

/// Doc comment lines from Morrow source, made safe for rustdoc: fenced code becomes `text`
/// (so it is never compiled as a doctest) and indentation is capped below a code block.
fn morrow_doc(out: &mut String, indent: &str, text: &str) {
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let line = if trimmed.starts_with("```") {
            in_fence = !in_fence;
            if in_fence {
                String::from("```text")
            } else {
                String::from("```")
            }
        } else if in_fence {
            line.trim_end().to_owned()
        } else {
            let depth = line.len().saturating_sub(trimmed.len()).min(3);
            format!("{}{}", " ".repeat(depth), trimmed.trim_end())
        };
        doc(out, indent, &line);
    }
    if in_fence {
        doc(out, indent, "```");
    }
}

fn doc(out: &mut String, indent: &str, line: &str) {
    if line.is_empty() {
        let _ = writeln!(out, "{indent}///");
    } else {
        let _ = writeln!(out, "{indent}/// {line}");
    }
}

/// A string literal for `text`.
fn lit(text: &str) -> String {
    format!("{text:?}")
}

/// Prefix `#[allow(clippy::too_many_lines)]` to a long generated function.
fn long_fn(indent: &str, text: &str) -> String {
    if text.lines().count() > LONG_FN_LINES {
        format!("{indent}#[allow(clippy::too_many_lines)]\n{text}")
    } else {
        text.to_owned()
    }
}

/// The shortest literal spelling `text` exactly: a raw string with as few `#` as possible, or
/// an escaped string when `text` holds a carriage return (which raw strings cannot).
fn source_lit(text: &str) -> String {
    if text.contains('\r') {
        return lit(text);
    }
    let mut hashes = String::new();
    while text.contains(&format!("\"{hashes}")) {
        hashes.push('#');
    }
    format!("r{hashes}\"{text}\"{hashes}")
}

/// Render the complete Rust bindings for `model`.
///
/// `mode` selects the blocking API, the stepped API, or both; `serde` adds `serde` derives.
pub fn render(model: &Model, mode: BindgenMode, serde: bool) -> String {
    let names = Naming::new(model);
    let mut generator = Gen {
        model,
        names,
        mode,
        serde,
        out: String::new(),
    };
    generator.header();
    generator.interface_source();
    for nominal in &model.types {
        generator.nominal(nominal);
    }
    generator.capabilities();
    if mode.blocking() {
        generator.externs_trait();
        generator.linker();
    }
    if mode.stepped() {
        generator.deferred_linker();
        generator.extern_call();
    }
    generator.verify();
    generator.const_accessors();
    if !model.exports.is_empty() {
        generator.invokers();
    }
    generator.helpers();
    let mut text = generator.out;
    while text.ends_with("\n\n") {
        text.pop();
    }
    text
}

struct Gen<'a> {
    model: &'a Model,
    names: Naming,
    mode: BindgenMode,
    serde: bool,
    out: String,
}

impl Gen<'_> {
    fn iface(&self) -> &str {
        &self.model.interface
    }

    fn rust_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("()"),
            Ty::Bool => String::from("bool"),
            Ty::Int => String::from("i64"),
            Ty::Float => String::from("f64"),
            Ty::String => String::from("::std::string::String"),
            Ty::List(inner) => format!("::std::vec::Vec<{}>", self.rust_ty(inner)),
            Ty::Map(key, value) => format!(
                "::std::collections::BTreeMap<{}, {}>",
                match key {
                    MapKeyType::Int => "i64",
                    MapKeyType::String => "::std::string::String",
                },
                self.rust_ty(value)
            ),
            Ty::Option(inner) => format!("::std::option::Option<{}>", self.rust_ty(inner)),
            Ty::Result(ok, err) => {
                format!("{RESULT}<{}, {}>", self.rust_ty(ok), self.rust_ty(err))
            }
            Ty::Named(name) => self
                .names
                .types
                .get(name)
                .cloned()
                .unwrap_or_else(|| to_camel(&name.replace('.', "_"))),
        }
    }

    /// Whether `ty` contains a `Float` anywhere (then `Eq` cannot be derived).
    fn has_float(&self, ty: &Ty, seen: &mut BTreeSet<String>) -> bool {
        match ty {
            Ty::Unit | Ty::Bool | Ty::Int | Ty::String => false,
            Ty::Float => true,
            Ty::List(inner) | Ty::Map(_, inner) | Ty::Option(inner) => self.has_float(inner, seen),
            Ty::Result(ok, err) => self.has_float(ok, seen) || self.has_float(err, seen),
            Ty::Named(name) => {
                if !seen.insert(name.clone()) {
                    return false;
                }
                let Some(nominal) = self.model.types.iter().find(|t| &t.name == name) else {
                    return false;
                };
                match &nominal.shape {
                    Shape::Record(fields) => fields.iter().any(|f| self.has_float(&f.ty, seen)),
                    Shape::Enum(variants) => variants
                        .iter()
                        .flat_map(|v| &v.payload)
                        .any(|ty| self.has_float(ty, seen)),
                }
            }
        }
    }

    fn derives(&self, tys: &[&Ty], copy: bool) -> String {
        let float = tys
            .iter()
            .any(|ty| self.has_float(ty, &mut BTreeSet::new()));
        let base = match (float, copy) {
            (true, _) => "Debug, Clone, PartialEq",
            (false, true) => "Debug, Clone, Copy, PartialEq, Eq",
            (false, false) => "Debug, Clone, PartialEq, Eq",
        };
        self.with_serde(base)
    }

    /// `base` derives, plus the `serde` traits when `--serde` was given.
    fn with_serde(&self, base: &str) -> String {
        if self.serde {
            format!("{base}, ::serde::Serialize, ::serde::Deserialize")
        } else {
            base.to_owned()
        }
    }

    // ----- header ---------------------------------------------------------------------

    fn header(&mut self) {
        let iface = self.iface().to_owned();
        let what = self.model.contract.as_ref().map_or_else(
            || format!("Morrow host interface `{iface}`"),
            |contract| format!("Morrow host interface `{iface}` and plugin contract `{contract}`"),
        );
        let api = match self.mode {
            BindgenMode::Both => "blocking and stepped hosts",
            BindgenMode::Stepped => "stepped hosts (`--mode stepped`)",
            BindgenMode::Blocking => "blocking hosts (`--mode blocking`)",
        };
        let deps = if self.serde {
            "`std`, the `morrow` crate, and `serde` (with its `derive` feature)"
        } else {
            "`std` and the `morrow` crate"
        };
        let _ = write!(
            self.out,
            "// @generated by morrow bindgen --lang rust; do not edit.
//
// Typed Rust bindings for the {what}, for {api}.
// The code depends only on {deps}.
// Include it in a module of its own:
//
//     mod {iface} {{
//         include!(\"{iface}_bindings.rs\");
//     }}

"
        );
    }

    fn interface_source(&mut self) {
        let iface = self.iface().to_owned();
        let _ = write!(
            self.out,
            "/// Exact source of the Morrow interface module `{iface}` these bindings were generated from.
///
/// Add it to a plugin's `SourceSet` as module `{iface}` so the plugin compiles against the very
/// interface this host implements.
pub const INTERFACE_SOURCE: &str = {};

/// SHA-256 of [`CONTRACT_JSON`]; `morrow bindgen --check` reports when it changes.
pub const CONTRACT_SHA256: &str = \"{}\";

/// Canonical contract manifest, shared with the bindings for every other host language.
pub const CONTRACT_JSON: &str = {};

",
            source_lit(&self.model.interface_source),
            super::common::contract_sha256(self.model),
            lit(&super::common::contract_json(self.model))
        );
    }

    /// `Capability` and `reachable_capabilities`; omitted without externs, like `ExternCall`.
    fn capabilities(&mut self) {
        if self.model.externs.is_empty() {
            return;
        }
        let iface = self.iface().to_owned();
        let mut out = String::new();
        doc(
            &mut out,
            "",
            &format!("A host capability: one extern of the `{iface}` interface a plugin may call."),
        );
        doc(&mut out, "", "");
        doc(
            &mut out,
            "",
            "Variants are ordered as the interface declares them. See [`reachable_capabilities`].",
        );
        let _ = writeln!(
            out,
            "#[derive({})]",
            self.with_serde("Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash")
        );
        out.push_str("pub enum Capability {\n");
        for (ext, names) in self.model.externs.iter().zip(&self.names.externs) {
            doc(&mut out, "    ", &format!("`extern fn {}`.", ext.morrow()));
            let _ = writeln!(out, "    {},", names.variant);
        }
        out.push_str("}\n\n");

        let all: Vec<String> = self
            .names
            .externs
            .iter()
            .map(|names| format!("        Self::{},", names.variant))
            .collect();
        let _ = write!(
            out,
            "impl Capability {{
    /// Every capability, in interface declaration order.
    pub const ALL: &'static [Self] = &[
{}
    ];

{}
{}}}

impl ::core::fmt::Display for Capability {{
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {{
        f.write_str(self.name())
    }}
}}

",
            all.join("\n"),
            self.capability_name_fns("name", "qualified", |ext| &ext.name),
            self.capability_name_fns("short_name", "unqualified", |ext| &ext.short)
        );
        self.out.push_str(&out);
        self.reachable_capabilities();
    }

    fn capability_name_fns(
        &self,
        method: &str,
        kind: &str,
        name: impl Fn(&Function) -> &str,
    ) -> String {
        let iface = self.iface();
        let mut name_arms = String::new();
        let mut from_arms = String::new();
        for (ext, names) in self.model.externs.iter().zip(&self.names.externs) {
            let name_lit = lit(name(ext));
            let variant = &names.variant;
            let _ = writeln!(name_arms, "            Self::{variant} => {name_lit},");
            let _ = writeln!(
                from_arms,
                "            {name_lit} => ::std::option::Option::Some(Self::{variant}),"
            );
        }
        let example = self.model.externs.first().map_or("", name);
        let name_fn = format!(
            "    /// The {kind} Morrow name of the extern, e.g. `{example}`.
    #[must_use]
    pub const fn {method}(self) -> &'static str {{
        match self {{
{name_arms}        }}
    }}
"
        );
        let from_fn = format!(
            "    /// The capability for a {kind} extern name, or `None` for names outside the `{iface}` interface.
    #[must_use]
    pub fn from_{method}(name: &str) -> ::std::option::Option<Self> {{
        match name {{
{from_arms}            _ => ::std::option::Option::None,
        }}
    }}
"
        );
        format!(
            "{}\n{}",
            long_fn("    ", &name_fn),
            long_fn("    ", &from_fn)
        )
    }

    /// `reachable_capabilities`, mapping `morrow::export_reaches` onto `Capability`.
    fn reachable_capabilities(&mut self) {
        let iface = self.iface().to_owned();
        let _ = write!(
            self.out,
            "/// The `{iface}` capabilities the export `export` may use, computed statically from
/// bytecode without running anything, sorted in declaration order.
///
/// Returns `None` when `program` has no export named `export`. Host functions outside the
/// `{iface}` interface are not listed.
#[must_use]
pub fn reachable_capabilities(
    program: &::morrow::Program,
    export: &str,
) -> ::std::option::Option<::std::vec::Vec<Capability>> {{
    let names = ::morrow::export_reaches(program, export)?;
    let mut capabilities: ::std::vec::Vec<Capability> = names
        .iter()
        .filter_map(|name| Capability::from_name(name))
        .collect();
    capabilities.sort_unstable();
    capabilities.dedup();
    ::std::option::Option::Some(capabilities)
}}

"
        );
    }

    // ----- records and enums ----------------------------------------------------------

    fn nominal(&mut self, nominal: &Nominal) {
        let rust = self.rust_ty(&Ty::Named(nominal.name.clone()));
        let members = self
            .names
            .members
            .get(&nominal.name)
            .cloned()
            .unwrap_or_default();
        let mut out = String::new();
        if let Some(text) = &nominal.doc {
            morrow_doc(&mut out, "", text);
            doc(&mut out, "", "");
        }
        match &nominal.shape {
            Shape::Record(fields) => {
                doc(&mut out, "", &format!("Morrow `record {}`.", nominal.name));
                let tys: Vec<&Ty> = fields.iter().map(|f| &f.ty).collect();
                let _ = writeln!(out, "#[derive({})]", self.derives(&tys, false));
                out.push_str(
                    "#[allow(\n    clippy::doc_markdown,\n    clippy::pub_underscore_fields,\n    \
                     clippy::struct_excessive_bools,\n    clippy::struct_field_names,\n    \
                     clippy::upper_case_acronyms\n)]\n",
                );
                let _ = writeln!(out, "pub struct {rust} {{");
                for (field, name) in fields.iter().zip(&members) {
                    if let Some(text) = &field.doc {
                        morrow_doc(&mut out, "    ", text);
                        doc(&mut out, "    ", "");
                    }
                    doc(
                        &mut out,
                        "    ",
                        &format!("Morrow field `{}: {}`.", field.name, field.ty.morrow()),
                    );
                    let _ = writeln!(out, "    pub {name}: {},", self.rust_ty(&field.ty));
                }
                out.push_str("}\n\n");
                self.out.push_str(&out);
                self.record_impls(nominal, &rust, fields, &members);
            }
            Shape::Enum(variants) => {
                doc(&mut out, "", &format!("Morrow `enum {}`.", nominal.name));
                let tys: Vec<&Ty> = variants.iter().flat_map(|v| &v.payload).collect();
                let _ = writeln!(out, "#[derive({})]", self.derives(&tys, tys.is_empty()));
                out.push_str(
                    "#[allow(\n    clippy::doc_markdown,\n    clippy::enum_variant_names,\n    \
                     clippy::large_enum_variant,\n    clippy::upper_case_acronyms\n)]\n",
                );
                let _ = writeln!(out, "pub enum {rust} {{");
                for (variant, name) in variants.iter().zip(&members) {
                    if let Some(text) = &variant.doc {
                        morrow_doc(&mut out, "    ", text);
                        doc(&mut out, "    ", "");
                    }
                    let payload: Vec<String> = variant.payload.iter().map(Ty::morrow).collect();
                    let spelled = if payload.is_empty() {
                        variant.name.clone()
                    } else {
                        format!("{}({})", variant.name, payload.join(", "))
                    };
                    doc(&mut out, "    ", &format!("Morrow variant `{spelled}`."));
                    if variant.payload.is_empty() {
                        let _ = writeln!(out, "    {name},");
                    } else {
                        let tys: Vec<String> =
                            variant.payload.iter().map(|ty| self.rust_ty(ty)).collect();
                        let _ = writeln!(out, "    {name}({}),", tys.join(", "));
                    }
                }
                out.push_str("}\n\n");
                self.out.push_str(&out);
                self.enum_impls(nominal, &rust, variants, &members);
            }
        }
    }

    fn record_impls(
        &mut self,
        nominal: &Nominal,
        rust: &str,
        fields: &[super::Field],
        members: &[String],
    ) {
        let qualified = &nominal.name;
        let name_lit = lit(qualified);

        // IntoValue
        let mut body = String::new();
        if fields.is_empty() {
            body.push_str("            fields: ::std::vec::Vec::new(),\n");
        } else {
            body.push_str("            fields: ::std::vec![\n");
            for (field, name) in fields.iter().zip(members) {
                let expr = if field.ty == Ty::Unit {
                    String::from("::morrow::HostValue::Unit")
                } else {
                    format!("::morrow::IntoValue::into_value(self.{name})?")
                };
                let _ = writeln!(body, "                {expr},");
            }
            body.push_str("            ],\n");
        }
        let into = format!(
            "    fn into_value(self) -> {RESULT}<::morrow::HostValue, {VCE}> {{
        {OK}(::morrow::HostValue::Record {{
            type_name: ::std::string::String::from({name_lit}),
{body}        }})
    }}
"
        );
        let _ = write!(
            self.out,
            "impl ::morrow::IntoValue for {rust} {{\n{}}}\n\n",
            long_fn("    ", &into)
        );

        // FromValue
        let bindings: Vec<String> = (0..fields.len()).map(|i| format!("f{i}")).collect();
        let mut inits = String::new();
        for ((field, name), binding) in fields.iter().zip(members).zip(&bindings) {
            let context = lit(&format!("field `{qualified}.{}`", field.name));
            let _ = writeln!(
                inits,
                "            {name}: bindgen_from({binding}, {context})?,"
            );
        }
        let expect_msg = lit(&format!("expected record `{qualified}`"));
        let found_fmt = lit(&format!(
            "expected record `{qualified}`, found `{{type_name}}`"
        ));
        let arity_fmt = lit(&format!(
            "record `{qualified}` expects {} fields, found {{}}",
            fields.len()
        ));
        let ctor = if fields.is_empty() {
            format!("        {OK}(Self {{}})\n")
        } else {
            format!("        {OK}(Self {{\n{inits}        }})\n")
        };
        let from = format!(
            "    fn from_value(value: &::morrow::HostValue) -> {RESULT}<Self, {VCE}> {{
        let ::morrow::HostValue::Record {{ type_name, fields }} = value else {{
            return {ERR}({VCE}::new({expect_msg}));
        }};
        if type_name != {name_lit} {{
            return {ERR}({VCE}::new(::std::format!({found_fmt})));
        }}
        let [{}] = fields.as_slice() else {{
            return {ERR}({VCE}::new(::std::format!(
                {arity_fmt},
                fields.len()
            )));
        }};
{ctor}    }}
",
            bindings.join(", ")
        );
        let _ = write!(
            self.out,
            "impl ::morrow::FromValue for {rust} {{\n{}}}\n\n",
            long_fn("    ", &from)
        );
    }

    fn enum_impls(
        &mut self,
        nominal: &Nominal,
        rust: &str,
        variants: &[super::Variant],
        members: &[String],
    ) {
        let qualified = &nominal.name;
        let name_lit = lit(qualified);

        // IntoValue
        let into = if variants.is_empty() {
            format!(
                "    fn into_value(self) -> {RESULT}<::morrow::HostValue, {VCE}> {{
        match self {{}}
    }}
"
            )
        } else {
            let mut arms = String::new();
            for (variant, name) in variants.iter().zip(members) {
                let tag = lit(&variant.name);
                if variant.payload.is_empty() {
                    let _ = writeln!(
                        arms,
                        "            Self::{name} => ({tag}, ::std::vec::Vec::new()),"
                    );
                    continue;
                }
                let mut pats = Vec::new();
                let mut exprs = Vec::new();
                for (i, ty) in variant.payload.iter().enumerate() {
                    if *ty == Ty::Unit {
                        pats.push(String::from("()"));
                        exprs.push(String::from("::morrow::HostValue::Unit"));
                    } else {
                        pats.push(format!("p{i}"));
                        exprs.push(format!("::morrow::IntoValue::into_value(p{i})?"));
                    }
                }
                let _ = writeln!(
                    arms,
                    "            Self::{name}({}) => ({tag}, ::std::vec![{}]),",
                    pats.join(", "),
                    exprs.join(", ")
                );
            }
            format!(
                "    fn into_value(self) -> {RESULT}<::morrow::HostValue, {VCE}> {{
        let (variant_name, fields) = match self {{
{arms}        }};
        {OK}(::morrow::HostValue::Variant {{
            type_name: ::std::string::String::from({name_lit}),
            variant_name: ::std::string::String::from(variant_name),
            fields,
        }})
    }}
"
            )
        };
        let _ = write!(
            self.out,
            "impl ::morrow::IntoValue for {rust} {{\n{}}}\n\n",
            long_fn("    ", &into)
        );

        self.enum_from_value(nominal, rust, variants, members);
    }

    fn enum_from_value(
        &mut self,
        nominal: &Nominal,
        rust: &str,
        variants: &[super::Variant],
        members: &[String],
    ) {
        let qualified = &nominal.name;
        let name_lit = lit(qualified);
        let mut arms = String::new();
        for (variant, name) in variants.iter().zip(members) {
            let tag = lit(&variant.name);
            if variant.payload.is_empty() {
                let _ = writeln!(arms, "            ({tag}, []) => {OK}(Self::{name}),");
                continue;
            }
            let bindings: Vec<String> = (0..variant.payload.len())
                .map(|i| format!("p{i}"))
                .collect();
            let values: Vec<String> = bindings
                .iter()
                .enumerate()
                .map(|(i, binding)| {
                    let context = lit(&format!("payload {i} of `{qualified}::{}`", variant.name));
                    format!("bindgen_from({binding}, {context})?")
                })
                .collect();
            let _ = writeln!(
                arms,
                "            ({tag}, [{}]) => {OK}(Self::{name}({})),",
                bindings.join(", "),
                values.join(", ")
            );
        }
        let expect_msg = lit(&format!("expected enum `{qualified}`"));
        let found_fmt = lit(&format!(
            "expected enum `{qualified}`, found `{{type_name}}`"
        ));
        let bad_fmt = lit(&format!(
            "enum `{qualified}` has no variant `{{variant_name}}` with {{}} payload values"
        ));
        let from = format!(
            "    fn from_value(value: &::morrow::HostValue) -> {RESULT}<Self, {VCE}> {{
        let ::morrow::HostValue::Variant {{
            type_name,
            variant_name,
            fields,
        }} = value
        else {{
            return {ERR}({VCE}::new({expect_msg}));
        }};
        if type_name != {name_lit} {{
            return {ERR}({VCE}::new(::std::format!({found_fmt})));
        }}
        match (variant_name.as_str(), fields.as_slice()) {{
{arms}            _ => {ERR}({VCE}::new(::std::format!(
                {bad_fmt},
                fields.len()
            ))),
        }}
    }}
"
        );
        let _ = write!(
            self.out,
            "impl ::morrow::FromValue for {rust} {{\n{}}}\n\n",
            long_fn("    ", &from)
        );
    }

    // ----- externs ----------------------------------------------------------------------

    fn externs_trait(&mut self) {
        let iface = self.iface().to_owned();
        let mut out = String::new();
        doc(
            &mut out,
            "",
            &format!("Host functions declared by the Morrow interface `{iface}`."),
        );
        doc(&mut out, "", "");
        doc(
            &mut out,
            "",
            "Implement it on your host state, then link plugins with [`instantiate`] or \
             [`linker`].",
        );
        if self.model.externs.is_empty() {
            out.push_str("pub trait Externs {}\n\n");
            self.out.push_str(&out);
            return;
        }
        out.push_str("pub trait Externs {\n");
        for (i, (ext, names)) in self
            .model
            .externs
            .iter()
            .zip(&self.names.externs)
            .enumerate()
        {
            if i > 0 {
                out.push('\n');
            }
            if let Some(text) = &ext.doc {
                morrow_doc(&mut out, "    ", text);
                doc(&mut out, "    ", "");
            }
            doc(
                &mut out,
                "    ",
                &format!("Morrow `extern fn {}`.", ext.morrow()),
            );
            doc(&mut out, "    ", "");
            doc(&mut out, "    ", "# Errors");
            doc(&mut out, "    ", "");
            doc(
                &mut out,
                "    ",
                "Return a `HostError` to trap the running script.",
            );
            let mut attrs = Vec::new();
            if ext.doc.is_some() {
                attrs.push("clippy::doc_markdown");
            }
            if ext.params.len().saturating_add(2) > MAX_ARGS {
                attrs.push("clippy::too_many_arguments");
            }
            if !attrs.is_empty() {
                let _ = writeln!(out, "    #[allow({})]", attrs.join(", "));
            }
            let mut params = vec![
                String::from("&mut self"),
                String::from("ctx: &mut ::morrow::HostCtx<'_>"),
            ];
            for (param, name) in ext.params.iter().zip(&names.params) {
                params.push(format!("{name}: {}", self.rust_ty(&param.ty)));
            }
            let _ = writeln!(
                out,
                "    fn {}(\n        {},\n    ) -> {RESULT}<{}, ::morrow::HostError>;",
                names.method,
                params.join(",\n        "),
                self.rust_ty(&ext.ret)
            );
        }
        out.push_str("}\n\n");
        self.out.push_str(&out);
    }

    /// Decode `args` element `binding` for `param` of `ext`, mapping errors with `map`.
    fn arg_expr(ext: &Function, param: &Param, binding: &str, map: &str) -> String {
        let context = lit(&format!("argument `{}` of `{}`", param.name, ext.name));
        // A `Unit` argument is checked and discarded, so nothing else pins its type.
        let turbofish = if param.ty == Ty::Unit { "::<()>" } else { "" };
        format!("bindgen_from{turbofish}({binding}, {context}){map}?")
    }

    fn linker(&mut self) {
        let iface = self.iface().to_owned();
        let mut out = String::new();

        // Blocking linker.
        doc(
            &mut out,
            "",
            &format!("A linker that answers every `{iface}` extern with its [`Externs`] method."),
        );
        doc(&mut out, "", "");
        doc(
            &mut out,
            "",
            "Arguments are decoded with `FromValue` and results encoded with `IntoValue`; a \
             value that does not convert traps the script with `HostError`.",
        );
        doc(&mut out, "", "");
        doc(&mut out, "", "# Errors");
        doc(&mut out, "", "");
        doc(
            &mut out,
            "",
            "Returns `LinkError::DuplicateBinding` only if the interface repeats an extern.",
        );
        if self.model.externs.is_empty() {
            let _ = write!(
                out,
                "#[allow(clippy::unnecessary_wraps)]
pub const fn linker<H: Externs + 'static>() -> {RESULT}<::morrow::Linker<H>, ::morrow::LinkError> {{
    {OK}(::morrow::Linker::new())
}}

"
            );
        } else {
            let mut body = String::new();
            for (ext, names) in self.model.externs.iter().zip(&self.names.externs) {
                let name_lit = lit(&ext.name);
                let bindings: Vec<String> =
                    (0..ext.params.len()).map(|i| format!("a{i}")).collect();
                let mut pre = String::new();
                let mut call_args = vec![String::from("ctx")];
                for (param, binding) in ext.params.iter().zip(&bindings) {
                    let expr = Self::arg_expr(ext, param, binding, ".map_err(bindgen_host_error)");
                    if param.ty == Ty::Unit {
                        let _ = writeln!(pre, "        {expr};");
                        call_args.push(String::from("()"));
                    } else {
                        call_args.push(expr);
                    }
                }
                let call = format!(
                    "host.{}(\n            {},\n        )?",
                    names.method,
                    call_args.join(",\n            ")
                );
                let finish = if ext.ret == Ty::Unit {
                    format!("        {call};\n        {OK}(::morrow::HostValue::Unit)\n")
                } else {
                    format!(
                        "        let ret = {call};\n        \
                         ::morrow::IntoValue::into_value(ret).map_err(bindgen_host_error)\n"
                    )
                };
                let _ = write!(
                    body,
                    "    linker.bind({name_lit}, |ctx, host, args| {{
        let [{}] = args else {{
            return {ERR}(bindgen_host_error(bindgen_arity(
                {name_lit},
                {},
                args.len(),
            )));
        }};
{pre}{finish}    }})?;
",
                    bindings.join(", "),
                    ext.params.len()
                );
            }
            let text = format!(
                "pub fn linker<H: Externs + 'static>() -> {RESULT}<::morrow::Linker<H>, ::morrow::LinkError> {{
    let mut linker: ::morrow::Linker<H> = ::morrow::Linker::new();
{body}    {OK}(linker)
}}
"
            );
            out.push_str(&long_fn("", &text));
            out.push('\n');
        }

        self.out.push_str(&out);
    }

    fn deferred_linker(&mut self) {
        let iface = self.iface().to_owned();
        let mut out = String::new();
        doc(
            &mut out,
            "",
            &format!(
                "A linker that defers every `{iface}` extern, for stepped or event-loop hosts."
            ),
        );
        if !self.model.externs.is_empty() {
            doc(&mut out, "", "");
            doc(
                &mut out,
                "",
                "Each extern call suspends the run with `Step::HostCall`; decode it with \
                 [`decode_pending_call`] and answer it with `Instance::provide`.",
            );
        }
        doc(&mut out, "", "");
        doc(&mut out, "", "# Errors");
        doc(&mut out, "", "");
        doc(
            &mut out,
            "",
            "Returns `LinkError::DuplicateBinding` only if the interface repeats an extern.",
        );
        if self.model.externs.is_empty() {
            let _ = write!(
                out,
                "#[allow(clippy::unnecessary_wraps)]
pub const fn deferred_linker<S>() -> {RESULT}<::morrow::Linker<S>, ::morrow::LinkError> {{
    {OK}(::morrow::Linker::new())
}}

"
            );
        } else {
            let mut body = String::new();
            for ext in &self.model.externs {
                let _ = writeln!(body, "    linker.defer({})?;", lit(&ext.name));
            }
            let text = format!(
                "pub fn deferred_linker<S>() -> {RESULT}<::morrow::Linker<S>, ::morrow::LinkError> {{
    let mut linker: ::morrow::Linker<S> = ::morrow::Linker::new();
{body}    {OK}(linker)
}}
"
            );
            out.push_str(&long_fn("", &text));
            out.push('\n');
        }
        self.out.push_str(&out);
    }

    /// `ExternCall` and `decode_pending_call`; omitted without externs, since there is then no
    /// call to decode (and an empty enum is useless).
    fn extern_call(&mut self) {
        if self.model.externs.is_empty() {
            return;
        }
        let iface = self.iface().to_owned();
        let mut out = String::new();
        doc(
            &mut out,
            "",
            &format!("A deferred call to a `{iface}` extern, decoded by [`decode_pending_call`]."),
        );
        let tys: Vec<&Ty> = self
            .model
            .externs
            .iter()
            .flat_map(|ext| ext.params.iter().map(|p| &p.ty))
            .collect();
        let _ = writeln!(out, "#[derive({})]", self.derives(&tys, false));
        out.push_str(
            "#[allow(\n    clippy::doc_markdown,\n    clippy::enum_variant_names,\n    \
             clippy::large_enum_variant\n)]\n",
        );
        out.push_str("pub enum ExternCall {\n");
        for (ext, names) in self.model.externs.iter().zip(&self.names.externs) {
            doc(
                &mut out,
                "    ",
                &format!(
                    "Call of `{}`; answer it with a `{}` value.",
                    ext.morrow(),
                    ext.ret.morrow()
                ),
            );
            if ext.params.is_empty() {
                let _ = writeln!(out, "    {},", names.variant);
                continue;
            }
            let _ = writeln!(out, "    {} {{", names.variant);
            for (param, name) in ext.params.iter().zip(&names.params) {
                doc(
                    &mut out,
                    "        ",
                    &format!("Morrow parameter `{}: {}`.", param.name, param.ty.morrow()),
                );
                let _ = writeln!(out, "        {name}: {},", self.rust_ty(&param.ty));
            }
            out.push_str("    },\n");
        }
        out.push_str("}\n\n");

        // ExternCall::name
        let mut arms = String::new();
        for (ext, names) in self.model.externs.iter().zip(&self.names.externs) {
            let pattern = if ext.params.is_empty() {
                names.variant.clone()
            } else {
                format!("{} {{ .. }}", names.variant)
            };
            let _ = writeln!(arms, "            Self::{pattern} => {},", lit(&ext.name));
        }
        let name_fn = format!(
            "    /// Qualified Morrow name of the called extern.
    #[must_use]
    pub const fn name(&self) -> &'static str {{
        match self {{
{arms}        }}
    }}
"
        );
        let _ = write!(
            out,
            "impl ExternCall {{\n{}}}\n\n",
            long_fn("    ", &name_fn)
        );

        self.out.push_str(&out);
        self.decode_pending_call();
    }

    fn decode_pending_call(&mut self) {
        let iface = self.iface().to_owned();
        let mut out = String::new();
        doc(
            &mut out,
            "",
            "Decode a deferred host call reported by `Step::HostCall` into an [`ExternCall`].",
        );
        doc(&mut out, "", "");
        doc(&mut out, "", "# Errors");
        doc(&mut out, "", "");
        doc(
            &mut out,
            "",
            &format!(
                "Returns an error when the call names an extern outside the `{iface}` interface \
                 or its arguments do not match the declared parameter types."
            ),
        );
        let unknown = lit(&format!(
            "extern `{{name}}` is not part of the `{iface}` interface"
        ));
        let body = {
            let mut arms = String::new();
            for (ext, names) in self.model.externs.iter().zip(&self.names.externs) {
                let name_lit = lit(&ext.name);
                let bindings: Vec<String> =
                    (0..ext.params.len()).map(|i| format!("a{i}")).collect();
                let mut pre = String::new();
                let mut inits = String::new();
                for ((param, binding), name) in ext.params.iter().zip(&bindings).zip(&names.params)
                {
                    let expr = Self::arg_expr(ext, param, binding, "");
                    if param.ty == Ty::Unit {
                        let _ = writeln!(pre, "            {expr};");
                        let _ = writeln!(inits, "                {name}: (),");
                    } else {
                        let _ = writeln!(inits, "                {name}: {expr},");
                    }
                }
                let ctor = if ext.params.is_empty() {
                    format!("            {OK}(ExternCall::{})\n", names.variant)
                } else {
                    format!(
                        "            {OK}(ExternCall::{} {{\n{inits}            }})\n",
                        names.variant
                    )
                };
                let _ = write!(
                    arms,
                    "        {name_lit} => {{
            let [{}] = args else {{
                return {ERR}(bindgen_arity(name, {}, args.len()));
            }};
{pre}{ctor}        }}
",
                    bindings.join(", "),
                    ext.params.len()
                );
            }
            format!(
                "    let name = instance.extern_name(call.extern_idx).unwrap_or(\"<unknown>\");
    let args = call.args.as_slice();
    match name {{
{arms}        _ => {ERR}({VCE}::new(::std::format!({unknown}))),
    }}
"
            )
        };
        let text = format!(
            "pub fn decode_pending_call<S>(
    instance: &::morrow::Instance<S>,
    call: &::morrow::PendingCall,
) -> {RESULT}<ExternCall, {VCE}> {{
{body}}}
"
        );
        out.push_str(&long_fn("", &text));
        out.push('\n');
        self.out.push_str(&out);
    }

    // ----- verify -----------------------------------------------------------------------

    fn signature_table(items: &[Function]) -> String {
        let mut out = String::new();
        for item in items {
            let _ = writeln!(out, "    BindgenSignature {{");
            let _ = writeln!(out, "        name: {},", lit(&item.name));
            let _ = writeln!(out, "        signature: {},", lit(&item.contract.signature));
            if item.contract.types.is_empty() {
                out.push_str("        types: &[],\n");
            } else {
                out.push_str("        types: &[\n");
                for (name, def) in &item.contract.types {
                    let _ = writeln!(out, "            ({}, {}),", lit(name), lit(def));
                }
                out.push_str("        ],\n");
            }
            out.push_str("    },\n");
        }
        out
    }

    fn verify(&mut self) {
        let iface = self.iface().to_owned();
        let error = self.verify_error();
        let has_signatures = !self.model.externs.is_empty() || !self.model.exports.is_empty();
        let mut out = String::new();
        let linkers = match self.mode {
            BindgenMode::Both => "[`instantiate`] or [`instantiate_deferred`]",
            BindgenMode::Stepped => "[`instantiate_deferred`]",
            BindgenMode::Blocking => "[`instantiate`]",
        };

        let _ = write!(
            out,
            "/// A plugin program does not match the `{iface}` contract; see [`verify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyError {{
    /// What differs, naming the export, extern, or type involved.
    pub message: ::std::string::String,
}}

impl ::std::fmt::Display for VerifyError {{
    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {{
        f.write_str(&self.message)
    }}
}}

impl ::std::error::Error for VerifyError {{}}

"
        );
        if !self.model.consts.is_empty() {
            out.push_str(CONTRACT_ERROR);
        }
        let _ = write!(
            out,
            "/// Why {linkers} could not link a plugin program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindError {{
    /// The program does not match the contract.
    Verify({error}),
    /// The program needs an extern that the `{iface}` interface does not declare.
    Link(::morrow::LinkError),
}}

impl ::std::fmt::Display for BindError {{
    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {{
        match self {{
            Self::Verify(err) => write!(f, \"plugin does not match the contract: {{err}}\"),
            Self::Link(err) => write!(f, \"cannot link plugin: {{err}}\"),
        }}
    }}
}}

impl ::std::error::Error for BindError {{
    fn source(&self) -> ::std::option::Option<&(dyn ::std::error::Error + 'static)> {{
        match self {{
            Self::Verify(err) => ::std::option::Option::Some(err),
            Self::Link(err) => ::std::option::Option::Some(err),
        }}
    }}
}}

impl ::std::convert::From<{error}> for BindError {{
    fn from(err: {error}) -> Self {{
        Self::Verify(err)
    }}
}}

impl ::std::convert::From<::morrow::LinkError> for BindError {{
    fn from(err: ::morrow::LinkError) -> Self {{
        Self::Link(err)
    }}
}}

"
        );

        if has_signatures {
            out.push_str(
                "/// Canonical structural signature of one contract item.
struct BindgenSignature {
    name: &'static str,
    signature: &'static str,
    types: &'static [(&'static str, &'static str)],
}

",
            );
        }
        if !self.model.externs.is_empty() {
            let _ = write!(
                out,
                "/// The `{iface}` externs, in canonical structural form.
const BINDGEN_EXTERNS: &[BindgenSignature] = &[
{}];

",
                Self::signature_table(&self.model.externs)
            );
        }
        if !self.model.exports.is_empty() {
            let _ = write!(
                out,
                "/// The exports every plugin must provide, in canonical structural form.
const BINDGEN_EXPORTS: &[BindgenSignature] = &[
{}];

",
                Self::signature_table(&self.model.exports)
            );
        }

        self.out.push_str(&out);
        self.verify_fns();
    }

    fn verify_fns(&mut self) {
        let iface = self.iface().to_owned();
        let prefix_lit = lit(&format!("{iface}."));
        let error = self.verify_error();
        let convert = if self.model.consts.is_empty() {
            ""
        } else {
            ".into()"
        };
        let mut out = String::new();
        let mut checks = String::new();
        if !self.model.exports.is_empty() {
            let _ = write!(
                checks,
                "    for expected in BINDGEN_EXPORTS {{
        let ::std::option::Option::Some((_, func)) = program.find_export(expected.name) else {{
            return {ERR}(VerifyError {{
                message: ::std::format!(
                    \"plugin does not export `{{}}`, which the contract requires\",
                    expected.name
                ),
            }}{convert});
        }};
        bindgen_check_signature(\"export\", expected, &program.types, &func.sig)?;
    }}
"
            );
        }
        if self.model.externs.is_empty() {
            let _ =
                write!(checks,
                "    if let ::std::option::Option::Some(ext) = program.externs.iter().find(|ext| {{
        ext.qualified_name
            .strip_prefix({prefix_lit})
            .is_some_and(|short| !short.contains('.'))
    }}) {{
        return {ERR}(VerifyError {{
            message: ::std::format!(
                \"plugin imports extern `{{}}`, which the `{iface}` interface does not declare\",
                ext.qualified_name
            ),
        }}{convert});
    }}
"
            );
        } else {
            let _ = write!(checks,
                "    for ext in &program.externs {{
        let ::std::option::Option::Some(short) = ext.qualified_name.strip_prefix({prefix_lit}) else {{
            continue;
        }};
        if short.contains('.') {{
            continue;
        }}
        let ::std::option::Option::Some(expected) = BINDGEN_EXTERNS
            .iter()
            .find(|expected| expected.name == ext.qualified_name)
        else {{
            return {ERR}(VerifyError {{
                message: ::std::format!(
                    \"plugin imports extern `{{}}`, which the `{iface}` interface does not declare\",
                    ext.qualified_name
                ),
            }}{convert});
        }};
        bindgen_check_signature(\"extern\", expected, &program.types, &ext.sig)?;
    }}
"
            );
        }
        let metadata = if self.model.consts.is_empty() {
            ""
        } else {
            checks.push_str(CHECK_CONSTS);
            "/// Checks that required public constants are present and that each declared constant has the expected type.\n///\n"
        };
        let what = if self.model.exports.is_empty() {
            "Check that every"
        } else {
            "Check that `program` provides every contract export with the expected signature, \
             and that every"
        };
        let _ = write!(
            out,
            "/// {what} `{iface}` extern it imports matches the interface.
///
{metadata}/// Types are compared by structure: qualified names, field names and types in order, and
/// variant names and payloads in order. Numeric type IDs are never compared.
///
/// # Errors
///
/// Returns a [`{error}`] describing the first contract violation.
pub fn verify(program: &::morrow::Program) -> {RESULT}<(), {error}> {{
{checks}    {OK}(())
}}

"
        );
        self.out.push_str(&out);
        self.instantiators();
    }

    const fn verify_error(&self) -> &'static str {
        if self.model.consts.is_empty() {
            "VerifyError"
        } else {
            "ContractError"
        }
    }

    fn const_accessors(&mut self) {
        if self.model.consts.is_empty() {
            return;
        }
        self.out.push_str(
            "/// Expected guest metadata as (name, type, optional).
const BINDGEN_CONSTS: &[(&str, &str, bool)] = &[
",
        );
        for expected in &self.model.consts {
            let _ = writeln!(
                self.out,
                "    ({}, {}, {}),",
                lit(&expected.name),
                lit(expected.ty.morrow()),
                expected.optional
            );
        }
        self.out.push_str("];\n\n");
        for (expected, name) in self.model.consts.iter().zip(&self.names.consts) {
            render_const_accessor(&mut self.out, expected, name);
        }
    }

    /// `instantiate` (blocking) and `instantiate_deferred` (stepped), per mode.
    fn instantiators(&mut self) {
        let iface = self.iface().to_owned();
        let mut out = String::new();
        if self.mode.blocking() {
            let _ = write!(
                out,
                "/// [`verify`] `program`, then link every `{iface}` extern to `H`'s [`Externs`] methods.
///
/// # Errors
///
/// Returns [`BindError::Verify`] when the program does not match the contract and
/// [`BindError::Link`] when it needs an extern outside the interface.
pub fn instantiate<H: Externs + 'static>(
    program: &::std::sync::Arc<::morrow::Program>,
) -> {RESULT}<::morrow::Instance<H>, BindError> {{
    verify(program)?;
    linker::<H>()?.instantiate(program).map_err(BindError::Link)
}}

"
            );
        }
        if self.mode.stepped() {
            let _ = write!(
                out,
                "/// [`verify`] `program`, then link it with every `{iface}` extern deferred (see
/// [`deferred_linker`]), for a stepped or event-loop host with state `S`.
///
/// # Errors
///
/// Returns [`BindError::Verify`] when the program does not match the contract and
/// [`BindError::Link`] when it needs an extern outside the interface.
pub fn instantiate_deferred<S>(
    program: &::std::sync::Arc<::morrow::Program>,
) -> {RESULT}<::morrow::Instance<S>, BindError> {{
    verify(program)?;
    deferred_linker::<S>()?.instantiate(program).map_err(BindError::Link)
}}

"
            );
        }
        self.out.push_str(&out);
    }

    // ----- invokers ---------------------------------------------------------------------

    fn invokers(&mut self) {
        let mut out = String::from(
            "/// Why a typed export call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvokeError {
    /// An argument or the result did not convert between Rust and Morrow.
    Convert(::morrow::ValueConversionError),
    /// The export is missing, or the run trapped.
    Call(::morrow::CallError),
}

impl ::std::fmt::Display for InvokeError {
    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        match self {
            Self::Convert(err) => write!(f, \"value conversion failed: {err}\"),
            Self::Call(err) => write!(f, \"{err}\"),
        }
    }
}

impl ::std::error::Error for InvokeError {
    fn source(&self) -> ::std::option::Option<&(dyn ::std::error::Error + 'static)> {
        match self {
            Self::Convert(err) => ::std::option::Option::Some(err),
            Self::Call(err) => ::std::option::Option::Some(err),
        }
    }
}

impl ::std::convert::From<::morrow::ValueConversionError> for InvokeError {
    fn from(err: ::morrow::ValueConversionError) -> Self {
        Self::Convert(err)
    }
}

impl ::std::convert::From<::morrow::CallError> for InvokeError {
    fn from(err: ::morrow::CallError) -> Self {
        Self::Call(err)
    }
}

",
        );
        for (export, names) in self.model.exports.iter().zip(&self.names.exports) {
            self.invoker(&mut out, export, names);
        }
        self.out.push_str(&out);
    }

    fn invoker(&self, out: &mut String, export: &Function, names: &ExportNames) {
        let mut typed = Vec::new();
        let mut args = Vec::new();
        for (param, name) in export.params.iter().zip(&names.params) {
            if param.ty == Ty::Unit {
                typed.push(format!("_{}: ()", name.trim_start_matches("r#")));
                args.push(String::from("::morrow::HostValue::Unit"));
            } else {
                typed.push(format!("{name}: {}", self.rust_ty(&param.ty)));
                args.push(format!("::morrow::IntoValue::into_value({name})?"));
            }
        }
        let invoker = Invoker {
            export,
            names,
            typed,
            args_decl: if args.is_empty() {
                String::from("let args: [::morrow::HostValue; 0] = [];")
            } else {
                format!("let args = [{}];", args.join(", "))
            },
            ret: self.rust_ty(&export.ret),
            export_lit: lit(&export.name),
            spelled: export.morrow(),
        };
        if self.mode.blocking() {
            invoker.call(out, self.mode.stepped());
        }
        if self.mode.stepped() {
            invoker.start(out);
            invoker.decode(out);
        }
    }

    // ----- private helpers --------------------------------------------------------------

    fn helpers(&mut self) {
        let model = self.model;
        let uses_from = model.types.iter().any(|t| match &t.shape {
            Shape::Record(fields) => !fields.is_empty(),
            Shape::Enum(variants) => variants.iter().any(|v| !v.payload.is_empty()),
        }) || model.externs.iter().any(|ext| !ext.params.is_empty());
        let has_externs = !model.externs.is_empty();
        let has_signatures = has_externs || !model.exports.is_empty();

        if uses_from {
            let _ = write!(
                self.out,
                "/// Convert `value`, naming `context` in the error.
fn bindgen_from<T: ::morrow::FromValue>(
    value: &::morrow::HostValue,
    context: &str,
) -> {RESULT}<T, {VCE}> {{
    T::from_value(value).map_err(|err| {VCE}::new(::std::format!(\"{{context}}: {{err}}\")))
}}

"
            );
        }
        if has_externs {
            let _ = write!(
                self.out,
                "/// An extern called with the wrong number of arguments.
fn bindgen_arity(name: &str, expected: usize, found: usize) -> {VCE} {{
    {VCE}::new(::std::format!(
        \"extern `{{name}}` expects {{expected}} arguments, found {{found}}\"
    ))
}}

"
            );
        }
        if has_externs && self.mode.blocking() {
            let _ = write!(
                self.out,
                "/// Report a conversion failure inside a host callback as a script trap.
fn bindgen_host_error(err: {VCE}) -> ::morrow::HostError {{
    ::morrow::HostError::new(err.message)
}}

"
            );
        }
        if has_signatures {
            self.out.push_str(SIGNATURE_HELPERS);
        }
    }
}

/// The three typed functions generated for one contract export.
struct Invoker<'a> {
    export: &'a Function,
    names: &'a ExportNames,
    /// Typed Rust parameters (`ctx: Context`).
    typed: Vec<String>,
    /// `let args = [...];` converting every parameter.
    args_decl: String,
    /// Rust return type.
    ret: String,
    export_lit: String,
    /// Morrow spelling of the export's signature.
    spelled: String,
}

impl Invoker<'_> {
    /// `lead` parameters, the typed parameters, then `limits`.
    fn params(&self, lead: &[&str]) -> Vec<String> {
        let mut all: Vec<String> = lead.iter().map(|s| (*s).to_owned()).collect();
        all.extend(self.typed.iter().cloned());
        all.push(String::from("limits: ::morrow::Limits"));
        all
    }

    fn signature(name: &str, params: &[String], ret: &str, attrs: &str) -> String {
        let allow_args = if params.len() > MAX_ARGS {
            "#[allow(clippy::too_many_arguments)]\n"
        } else {
            ""
        };
        format!(
            "{allow_args}{attrs}pub fn {name}<H>(\n    {},\n) -> {RESULT}<{ret}, InvokeError> {{\n",
            params.join(",\n    ")
        )
    }

    /// The blocking `<export>(instance, vm, host, ...)`. Decodes the result with the stepped
    /// `decode_<export>_return` when that is generated too.
    fn call(&self, out: &mut String, with_decode: bool) {
        let spelled = &self.spelled;
        doc(
            out,
            "",
            &format!("Call the contract export `{spelled}` to completion."),
        );
        doc(out, "", "");
        if let Some(text) = &self.export.doc {
            morrow_doc(out, "", text);
            doc(out, "", "");
        }
        doc(
            out,
            "",
            "Host calls run synchronously through the instance's linker.",
        );
        doc(out, "", "");
        doc(out, "", "# Errors");
        doc(out, "", "");
        doc(
            out,
            "",
            "Returns [`InvokeError::Convert`] when an argument or the result does not convert, \
             and [`InvokeError::Call`] when the export is missing or the run traps.",
        );
        let attrs = if self.export.doc.is_some() {
            "#[allow(clippy::doc_markdown)]\n"
        } else {
            ""
        };
        let params = self.params(&[
            "instance: &::morrow::Instance<H>",
            "vm: &mut ::morrow::Vm",
            "host: &mut H",
        ]);
        let ret = format!("({}, ::morrow::RunStats)", self.ret);
        out.push_str(&Self::signature(&self.names.call, &params, &ret, attrs));
        let decode = if with_decode {
            format!("{}(&outcome.value)?", self.names.decode)
        } else if self.export.ret == Ty::Unit {
            String::from("<() as ::morrow::FromValue>::from_value(&outcome.value)?")
        } else {
            String::from("::morrow::FromValue::from_value(&outcome.value)?")
        };
        let finish = if self.export.ret == Ty::Unit {
            format!("    {decode};\n    {OK}(((), outcome.stats))\n")
        } else {
            format!("    let value = {decode};\n    {OK}((value, outcome.stats))\n")
        };
        let _ = write!(
            out,
            "    {}\n    let outcome = instance.call(vm, host, {}, &args, limits)?;\n{finish}}}\n\n",
            self.args_decl, self.export_lit
        );
    }

    /// The stepped `start_<export>(instance, vm, ...)`.
    fn start(&self, out: &mut String) {
        let spelled = &self.spelled;
        doc(
            out,
            "",
            &format!("Start a stepped run of the contract export `{spelled}` on `vm`."),
        );
        doc(out, "", "");
        doc(
            out,
            "",
            &format!(
                "Drive it with `Instance::resume`; decode `Step::Done` with [`{}`].",
                self.names.decode
            ),
        );
        doc(out, "", "");
        doc(out, "", "# Errors");
        doc(out, "", "");
        doc(
            out,
            "",
            "Returns [`InvokeError::Convert`] when an argument does not convert, and \
             [`InvokeError::Call`] when the export is missing or the run cannot start.",
        );
        let params = self.params(&["instance: &::morrow::Instance<H>", "vm: &mut ::morrow::Vm"]);
        out.push_str(&Self::signature(&self.names.start, &params, "()", ""));
        let _ = write!(
            out,
            "    {}\n    instance.start(vm, {}, &args, limits)?;\n    {OK}(())\n}}\n\n",
            self.args_decl, self.export_lit
        );
    }

    /// `decode_<export>_return(value)`.
    fn decode(&self, out: &mut String) {
        let spelled = &self.spelled;
        doc(
            out,
            "",
            &format!(
                "Decode the value returned by the contract export `{spelled}`, e.g. from \
                 `Step::Done`."
            ),
        );
        doc(out, "", "");
        doc(out, "", "# Errors");
        doc(out, "", "");
        doc(
            out,
            "",
            &format!(
                "Returns an error when `value` is not a `{}`.",
                self.export.ret.morrow()
            ),
        );
        let _ = write!(
            out,
            "pub fn {}(value: &::morrow::HostValue) -> {RESULT}<{}, {VCE}> {{\n    \
             ::morrow::FromValue::from_value(value)\n}}\n\n",
            self.names.decode, self.ret
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_rustc_case_rules() {
        assert!(is_snake("git_branches"));
        assert!(!is_snake("gitBranches"));
        assert_eq!(to_snake("gitBranches"), "git_branches");
        assert_eq!(to_snake("HTTPServer"), "httpserver");
        assert!(is_camel("X86_64"));
        assert!(is_camel("Candidate"));
        assert!(!is_camel("Foo_Bar"));
        assert_eq!(to_camel("git_branches"), "GitBranches");
        assert_eq!(to_camel("zdeck_Kind"), "ZdeckKind");
        assert_eq!(escape("type"), "r#type");
        assert_eq!(escape("self"), "self_");
        assert_eq!(escape("cwd"), "cwd");
    }

    #[test]
    fn claims_unique_names() {
        let mut taken = BTreeSet::new();
        assert_eq!(claim(&mut taken, "kind", "_"), "kind");
        assert_eq!(claim(&mut taken, "kind", "_"), "kind_2");
        assert_eq!(claim(&mut taken, "kind", "_"), "kind_3");
    }

    #[test]
    fn doc_comments_never_become_doctests() {
        let mut out = String::new();
        morrow_doc(
            &mut out,
            "",
            "Run:\n\n```\nlet x = 1\n```\n\n        indented",
        );
        assert_eq!(
            out,
            "/// Run:\n///\n/// ```text\n/// let x = 1\n/// ```\n///\n///    indented\n"
        );
    }
}
