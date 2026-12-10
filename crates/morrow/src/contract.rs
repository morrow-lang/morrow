//! Structural host-interface contracts shared by `morrow bindgen` and every host binding.
//!
//! A contract lists the externs a host interface declares, the exports and public constants
//! a plugin must provide, and the canonical structural form of every signature: nominal type
//! names plus the ordered fields and variants of every type a signature reaches. Programs are
//! matched by structure and never by their program-local numeric [`TypeId`]s.
//!
//! [`Contract::to_json`] renders the canonical manifest that `morrow bindgen` embeds in
//! generated code. [`verify_contract_json`] parses such a manifest and checks a loaded
//! [`Program`] against it, so every host language shares one verifier through the C ABI and
//! the WASM bridge instead of re-implementing it.
//!
//! [`TypeId`]: morrow_core::TypeId

use std::collections::BTreeMap;
use std::fmt;

use morrow_bytecode::Program;
use morrow_core::json::JsonWriter;
use morrow_core::{FnSig, MapKeyType, TypeDef, TypeRef, TypeTable};

use crate::json_read::{self, Json};

/// Version of the manifest written by [`Contract::to_json`].
pub const CONTRACT_VERSION: u32 = 1;

/// Canonical structural form of one signature.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Signature {
    /// `(zdeck.Context) -> List<zdeck.Candidate>`.
    pub signature: String,
    /// Every nominal type the signature reaches, by name: `record { value: String, ... }`.
    pub types: BTreeMap<String, String>,
}

/// Render `sig` in canonical structural form.
pub fn signature(types: &TypeTable, sig: &FnSig) -> Signature {
    let mut defs = BTreeMap::new();
    let mut out = String::from("(");
    for (i, param) in sig.params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        render_type(types, param, &mut defs, &mut out);
    }
    out.push_str(") -> ");
    render_type(types, &sig.ret, &mut defs, &mut out);
    Signature {
        signature: out,
        types: defs,
    }
}

fn render_type(
    types: &TypeTable,
    ty: &TypeRef,
    defs: &mut BTreeMap<String, String>,
    out: &mut String,
) {
    match ty {
        TypeRef::Unit => out.push_str("Unit"),
        TypeRef::Bool => out.push_str("Bool"),
        TypeRef::Int => out.push_str("Int"),
        TypeRef::Float => out.push_str("Float"),
        TypeRef::String => out.push_str("String"),
        TypeRef::List(inner) => {
            out.push_str("List<");
            render_type(types, inner, defs, out);
            out.push('>');
        }
        TypeRef::Map(key, value) => {
            out.push_str(match key {
                MapKeyType::Int => "Map<Int, ",
                MapKeyType::String => "Map<String, ",
            });
            render_type(types, value, defs, out);
            out.push('>');
        }
        TypeRef::Option(inner) => {
            out.push_str("Option<");
            render_type(types, inner, defs, out);
            out.push('>');
        }
        TypeRef::Result(ok, err) => {
            out.push_str("Result<");
            render_type(types, ok, defs, out);
            out.push_str(", ");
            render_type(types, err, defs, out);
            out.push('>');
        }
        TypeRef::Record(id) | TypeRef::Enum(id) => {
            let Some(def) = types.get(*id) else {
                out.push_str("<unknown type>");
                return;
            };
            let name = def.name();
            out.push_str(name);
            if defs.contains_key(name) {
                return;
            }
            defs.insert(name.to_owned(), String::new());
            let text = render_def_into(types, def, defs);
            defs.insert(name.to_owned(), text);
        }
    }
}

/// Canonical structural form of one nominal type definition, such as
/// `record { x: Int, y: Float }` or `enum { A, B(Int) }`.
pub fn render_def(types: &TypeTable, def: &TypeDef) -> String {
    render_def_into(types, def, &mut BTreeMap::new())
}

fn render_def_into(
    types: &TypeTable,
    def: &TypeDef,
    defs: &mut BTreeMap<String, String>,
) -> String {
    let mut out = String::new();
    match def {
        TypeDef::Record { fields, .. } => {
            out.push_str("record {");
            for (i, field) in fields.iter().enumerate() {
                out.push_str(if i == 0 { " " } else { ", " });
                out.push_str(&field.name);
                out.push_str(": ");
                render_type(types, &field.ty, defs, &mut out);
            }
            out.push_str(if fields.is_empty() { "}" } else { " }" });
        }
        TypeDef::Enum { variants, .. } => {
            out.push_str("enum {");
            for (i, variant) in variants.iter().enumerate() {
                out.push_str(if i == 0 { " " } else { ", " });
                out.push_str(&variant.name);
                if !variant.payload.is_empty() {
                    out.push('(');
                    for (j, ty) in variant.payload.iter().enumerate() {
                        if j > 0 {
                            out.push_str(", ");
                        }
                        render_type(types, ty, defs, &mut out);
                    }
                    out.push(')');
                }
            }
            out.push_str(if variants.is_empty() { "}" } else { " }" });
        }
    }
    out
}

/// One extern or export of a [`Contract`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractFn {
    /// Runtime name: qualified for externs (`zdeck.git_branches`), plain for exports.
    pub name: String,
    pub signature: Signature,
    /// Optional capability ceiling (`Some(vec![])` for `pure`, `Some(caps)` for `uses [...]`).
    /// Omitted from JSON when `None`.
    pub uses: Option<Vec<String>>,
}

/// One public constant a plugin must (or may) declare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractConst {
    pub name: String,
    /// Morrow type name, as [`morrow_bytecode::PublicConstValue::type_name`] spells it.
    pub ty: String,
    pub optional: bool,
}

/// The structural contract between a host interface and its plugins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract {
    /// Module name of the host interface (`zdeck`).
    pub interface: String,
    /// Every extern the interface declares. A plugin may import any subset.
    pub externs: Vec<ContractFn>,
    /// Every export a plugin must provide.
    pub exports: Vec<ContractFn>,
    /// Public constants, required unless `optional`.
    pub consts: Vec<ContractConst>,
}

/// Why a program does not satisfy a [`Contract`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractError {
    pub message: String,
}

impl fmt::Display for ContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ContractError {}

const fn violation(message: String) -> ContractError {
    ContractError { message }
}

impl Contract {
    /// Canonical manifest JSON: sorted object keys, items in declaration order, no
    /// insignificant whitespace. The same contract always renders the same bytes.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"consts\":[");
        for (i, c) in self.consts.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"name\":");
            w.push_str(&c.name);
            w.push_raw(",\"optional\":");
            w.push_bool(c.optional);
            w.push_raw(",\"type\":");
            w.push_str(&c.ty);
            w.push_char('}');
        }
        w.push_raw("],\"contract_version\":");
        w.push_u32(CONTRACT_VERSION);
        w.push_raw(",\"exports\":");
        push_fns(&mut w, &self.exports);
        w.push_raw(",\"externs\":");
        push_fns(&mut w, &self.externs);
        w.push_raw(",\"interface\":");
        w.push_str(&self.interface);
        w.push_char('}');
        w.into_string()
    }

    /// Parse a manifest written by [`Contract::to_json`].
    pub fn from_json(text: &str) -> Result<Self, ContractError> {
        let bad = |message: &str| violation(format!("invalid contract manifest: {message}"));
        let root = json_read::parse(text).map_err(|err| bad(&err))?;
        let version = field(&root, "contract_version")
            .and_then(|v| match v {
                Json::Number(n) => n.parse::<u32>().ok(),
                _ => None,
            })
            .ok_or_else(|| bad("missing `contract_version`"))?;
        if version != CONTRACT_VERSION {
            return Err(bad(&format!(
                "unsupported contract_version {version} (supported: {CONTRACT_VERSION})"
            )));
        }
        let interface = text_field(&root, "interface").ok_or_else(|| bad("missing `interface`"))?;
        let externs = fns(&root, "externs").ok_or_else(|| bad("malformed `externs`"))?;
        let exports = fns(&root, "exports").ok_or_else(|| bad("malformed `exports`"))?;
        let consts = array(&root, "consts")
            .ok_or_else(|| bad("malformed `consts`"))?
            .iter()
            .map(|item| {
                Some(ContractConst {
                    name: text_field(item, "name")?,
                    ty: text_field(item, "type")?,
                    optional: match field(item, "optional")? {
                        Json::Bool(b) => *b,
                        _ => return None,
                    },
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| bad("malformed `consts`"))?;
        Ok(Self {
            interface,
            externs,
            exports,
            consts,
        })
    }

    /// Check `program` against the contract.
    ///
    /// Every contract export must exist with the same structural signature. Every extern the
    /// program imports from the interface module itself must be declared by the contract with
    /// the same signature; externs of other modules are ignored. Required constants must exist,
    /// and every declared constant must have the expected type.
    pub fn verify(&self, program: &Program) -> Result<(), ContractError> {
        for expected in &self.exports {
            let Some((func_idx, func)) = program.find_export(&expected.name) else {
                return Err(violation(format!(
                    "plugin does not export `{}`, which the contract requires",
                    expected.name
                )));
            };
            check_signature("export", expected, &program.types, &func.sig)?;
            if let Some(allowed) = &expected.uses {
                check_capabilities(&expected.name, allowed, program, func_idx)?;
            }
        }
        let prefix = format!("{}.", self.interface);
        for ext in &program.externs {
            let Some(short) = ext.qualified_name.strip_prefix(&prefix) else {
                continue;
            };
            if short.contains('.') {
                continue;
            }
            let Some(expected) = self.externs.iter().find(|e| e.name == ext.qualified_name) else {
                return Err(violation(format!(
                    "plugin imports extern `{}`, which the `{}` interface does not declare",
                    ext.qualified_name, self.interface
                )));
            };
            check_signature("extern", expected, &program.types, &ext.sig)?;
        }
        for expected in &self.consts {
            if let Some(found) = program.find_pub_const(&expected.name) {
                let actual = found.value.type_name();
                if actual != expected.ty {
                    return Err(violation(format!(
                        "public constant `{}` has `{actual}`, expected `{}`",
                        expected.name, expected.ty
                    )));
                }
            } else if !expected.optional {
                return Err(violation(format!(
                    "plugin must declare `pub const {}: {}`",
                    expected.name, expected.ty
                )));
            }
        }
        Ok(())
    }
}

/// Parse `contract_json` and [`Contract::verify`] `program` against it.
pub fn verify_contract_json(program: &Program, contract_json: &str) -> Result<(), ContractError> {
    Contract::from_json(contract_json)?.verify(program)
}

fn check_signature(
    kind: &str,
    expected: &ContractFn,
    types: &TypeTable,
    sig: &FnSig,
) -> Result<(), ContractError> {
    let found = signature(types, sig);
    if found.signature != expected.signature.signature {
        return Err(violation(format!(
            "{kind} `{}` has signature `{}`, but the contract expects `{}`",
            expected.name, found.signature, expected.signature.signature
        )));
    }
    for (name, def) in &expected.signature.types {
        match found.types.get(name) {
            Some(text) if text == def => {}
            Some(text) => {
                return Err(violation(format!(
                    "type `{name}` of {kind} `{}` is `{text}`, but the contract expects `{def}`",
                    expected.name
                )));
            }
            None => {
                return Err(violation(format!(
                    "{kind} `{}` does not use type `{name}`, which the contract expects",
                    expected.name
                )));
            }
        }
    }
    Ok(())
}

fn check_capabilities(
    export_name: &str,
    allowed: &[String],
    program: &Program,
    func_idx: u32,
) -> Result<(), ContractError> {
    let mut reachable: Vec<&str> = program
        .reachable_externs(func_idx)
        .into_iter()
        .filter_map(|idx| usize::try_from(idx).ok())
        .filter_map(|idx| program.externs.get(idx))
        .map(|ext| ext.qualified_name.as_str())
        .collect();
    reachable.sort_unstable();
    reachable.dedup();
    let disallowed: Vec<&str> = reachable
        .into_iter()
        .filter(|name| !allowed.iter().any(|cap| cap == name))
        .collect();
    if disallowed.is_empty() {
        return Ok(());
    }
    let list = disallowed
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let contract_desc = if allowed.is_empty() {
        String::from("`pure`")
    } else {
        format!("`uses [{}]`", allowed.join(", "))
    };
    Err(violation(format!(
        "export `{export_name}` reaches disallowed extern(s) {list}, violating contract {contract_desc}"
    )))
}

fn push_fns(w: &mut JsonWriter, fns: &[ContractFn]) {
    w.push_char('[');
    for (i, f) in fns.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"name\":");
        w.push_str(&f.name);
        w.push_raw(",\"signature\":");
        w.push_str(&f.signature.signature);
        w.push_raw(",\"types\":{");
        for (j, (name, def)) in f.signature.types.iter().enumerate() {
            if j > 0 {
                w.push_char(',');
            }
            w.push_str(name);
            w.push_char(':');
            w.push_str(def);
        }
        w.push_char('}');
        if let Some(uses) = &f.uses {
            let mut sorted: Vec<&str> = uses.iter().map(String::as_str).collect();
            sorted.sort_unstable();
            sorted.dedup();
            w.push_raw(",\"uses\":[");
            for (j, cap) in sorted.iter().enumerate() {
                if j > 0 {
                    w.push_char(',');
                }
                w.push_str(cap);
            }
            w.push_char(']');
        }
        w.push_char('}');
    }
    w.push_char(']');
}

fn field<'a>(value: &'a Json, key: &str) -> Option<&'a Json> {
    match value {
        Json::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn text_field(value: &Json, key: &str) -> Option<String> {
    match field(value, key)? {
        Json::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn array<'a>(value: &'a Json, key: &str) -> Option<&'a [Json]> {
    match field(value, key)? {
        Json::Array(items) => Some(items),
        _ => None,
    }
}

fn fns(root: &Json, key: &str) -> Option<Vec<ContractFn>> {
    array(root, key)?
        .iter()
        .map(|item| {
            let types = match field(item, "types")? {
                Json::Object(entries) => entries
                    .iter()
                    .map(|(name, def)| match def {
                        Json::String(text) => Some((name.clone(), text.clone())),
                        _ => None,
                    })
                    .collect::<Option<BTreeMap<_, _>>>()?,
                _ => return None,
            };
            let uses = match field(item, "uses") {
                None => None,
                Some(Json::Array(caps)) => {
                    let mut out = caps
                        .iter()
                        .map(|v| match v {
                            Json::String(s) => Some(s.clone()),
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()?;
                    out.sort_unstable();
                    out.dedup();
                    Some(out)
                }
                Some(_) => return None,
            };
            Some(ContractFn {
                name: text_field(item, "name")?,
                signature: Signature {
                    signature: text_field(item, "signature")?,
                    types,
                },
                uses,
            })
        })
        .collect()
}

#[cfg(all(test, feature = "compiler"))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    fn program(source: &str) -> std::sync::Arc<Program> {
        let mut sources = morrow_core::SourceSet::new();
        sources
            .add(
                "host",
                "pub record Row { id: Int }\npub extern fn log(msg: String) -> Unit\n\
                 pub extern fn rows(n: Int) -> List<Row>\n",
            )
            .unwrap();
        sources.add("main", source).unwrap();
        crate::compile(&sources, "main", &morrow_core::CompileLimits::default()).unwrap()
    }

    fn contract() -> Contract {
        let host = program("import host\npub fn main(n: Int) -> List<host.Row> { host.rows(n) }\n");
        let item = |name: &str, idx: usize| ContractFn {
            name: name.to_owned(),
            signature: signature(&host.types, &host.externs[idx].sig),
            uses: None,
        };
        let (_, main) = host.find_export("main").unwrap();
        Contract {
            interface: String::from("host"),
            externs: vec![item("host.log", 0), item("host.rows", 1)],
            exports: vec![ContractFn {
                name: String::from("main"),
                signature: signature(&host.types, &main.sig),
                uses: None,
            }],
            consts: vec![ContractConst {
                name: String::from("NAME"),
                ty: String::from("String"),
                optional: true,
            }],
        }
    }

    #[test]
    fn round_trips_and_verifies() {
        let contract = contract();
        let json = contract.to_json();
        assert!(json.starts_with("{\"consts\":[{\"name\":\"NAME\",\"optional\":true"));
        assert_eq!(Contract::from_json(&json).unwrap(), contract);

        let ok = program("import host\npub fn main(n: Int) -> List<host.Row> { host.rows(n) }\n");
        verify_contract_json(&ok, &json).unwrap();

        let missing = program("pub fn other() -> Int { 1 }\n");
        let err = verify_contract_json(&missing, &json).unwrap_err();
        assert!(err.message.contains("does not export `main`"), "{err}");

        let wrong = program("import host\npub fn main(n: Int) -> Int { n }\n");
        let err = verify_contract_json(&wrong, &json).unwrap_err();
        assert!(err.message.contains("has signature"), "{err}");

        let mut subset = contract;
        subset.externs.truncate(1);
        let err = subset.verify(&ok).unwrap_err();
        assert!(err.message.contains("does not declare"), "{err}");

        let bad_const = program(
            "import host\npub const NAME: Int = 1\n\
             pub fn main(n: Int) -> List<host.Row> { host.rows(n) }\n",
        );
        let err = verify_contract_json(&bad_const, &json).unwrap_err();
        assert!(err.message.contains("public constant `NAME`"), "{err}");

        assert!(verify_contract_json(&ok, "{}").is_err());
        assert!(verify_contract_json(&ok, "not json").is_err());
    }
}
