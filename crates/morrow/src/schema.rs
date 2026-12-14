//! Static capability manifest of a compiled `Program`.
//!
//! The manifest lists what a program exports, which host functions each export may reach,
//! and the nominal types crossing the host boundary. It is computed from bytecode alone,
//! without executing a single instruction.
//!
//! It also holds the canonical structural signature renderer shared by every host language:
//! [`CanonicalSignature`], the load-time contract verifier ([`ContractManifest`],
//! [`verify_contract`]), and static capability diffs between two programs
//! ([`ReachSnapshot`], [`reach_diff`]).

mod contract;
mod reach;

use std::collections::{BTreeMap, BTreeSet};

use morrow_bytecode::{Program, PublicConstValue};
use morrow_core::json::JsonWriter;
use morrow_core::sha256::digest_hex;
use morrow_core::{FnSig, Limits, MapKeyType, TypeDef, TypeRef, TypeTable, format_float_canonical};

use crate::json_read::Json;

pub use contract::{
    CONTRACT_VERSION, ContractConst, ContractItem, ContractManifest, verify_contract,
};
pub use reach::{
    REACH_DIFF_NOTE, REACH_VERSION, ReachDiff, ReachEdge, ReachExport, ReachSnapshot,
    SignatureChange, reach_diff,
};

/// Version of the JSON document produced by [`program_schema_json`].
///
/// This manifest keeps its published shape (`"return"`, display type names), as the C ABI's
/// `morrow_program_schema_json` keeps `"returns"`. The newer documents ([`ContractManifest`],
/// [`ReachSnapshot`], [`ReachDiff`]) share one canonical form instead: a `"signature"` string
/// plus the structure of every reached type, rendered by [`CanonicalSignature`].
pub const SCHEMA_VERSION: u32 = 1;

/// Lowercase hex SHA-256 of the canonical `MRBC` encoding of `program`.
///
/// Delegates to [`morrow_bytecode::program_sha256`], the one definition of program identity.
pub fn program_sha256(program: &Program) -> String {
    digest_hex(&morrow_bytecode::program_sha256(program))
}

// ----- canonical structural signatures ----------------------------------------------------

/// Canonical structural form of one function signature.
///
/// Nominal types appear by qualified name in [`signature`](Self::signature), and every record
/// or enum the signature reaches (directly or through fields and payloads) is spelled out by
/// structure in [`types`](Self::types): field names and types in order, variant names and
/// payloads in order. Program-local numeric `TypeId`s never appear, so two programs compiled
/// separately compare equal exactly when their host-visible shapes agree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CanonicalSignature {
    /// `(zdeck.Context) -> List<zdeck.Candidate>`.
    pub signature: String,
    /// Every nominal type the signature reaches, by name: `record { value: String, ... }`.
    pub types: BTreeMap<String, String>,
}

impl CanonicalSignature {
    /// Render `sig` against `types`.
    pub fn of(types: &TypeTable, sig: &FnSig) -> Self {
        let defs = reachable_defs(types, sig.params.iter().chain([&sig.ret]))
            .map(|def| (def.name().to_owned(), canonical_type_def(types, def)))
            .collect();
        let mut out = String::from("(");
        for (i, param) in sig.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            render_type(types, param, &mut out);
        }
        out.push_str(") -> ");
        render_type(types, &sig.ret, &mut out);
        Self {
            signature: out,
            types: defs,
        }
    }

    /// One-line form including the structure of every reached type:
    /// `(Point) -> Int where Point = record { x: Int, y: Int }`.
    ///
    /// Two signatures render equal exactly when they are structurally equal.
    pub fn full(&self) -> String {
        let mut out = self.signature.clone();
        for (i, (name, def)) in self.types.iter().enumerate() {
            out.push_str(if i == 0 { " where " } else { "; " });
            out.push_str(name);
            out.push_str(" = ");
            out.push_str(def);
        }
        out
    }

    /// Check that `found` matches `self`, the expected signature of the `kind` item `name`
    /// (`kind` is `export` or `extern`). The message names the first difference.
    pub fn check(&self, kind: &str, name: &str, found: &Self) -> Result<(), String> {
        check_parts(
            kind,
            name,
            &self.signature,
            self.types.iter().map(|(n, d)| (n.as_str(), d.as_str())),
            found,
        )
    }
}

/// Check `sig` against an expected canonical signature given as static parts.
///
/// This is the verifier generated Rust bindings call, so every host language reports the
/// same message for the same mismatch.
pub fn check_signature(
    kind: &str,
    name: &str,
    expected_signature: &str,
    expected_types: &[(&str, &str)],
    types: &TypeTable,
    sig: &FnSig,
) -> Result<(), String> {
    let found = CanonicalSignature::of(types, sig);
    check_parts(
        kind,
        name,
        expected_signature,
        expected_types.iter().copied(),
        &found,
    )
}

fn check_parts<'a>(
    kind: &str,
    name: &str,
    expected_signature: &str,
    expected_types: impl Iterator<Item = (&'a str, &'a str)>,
    found: &CanonicalSignature,
) -> Result<(), String> {
    if found.signature != expected_signature {
        return Err(format!(
            "{kind} `{name}` has signature `{}`, but the contract expects `{expected_signature}`",
            found.signature
        ));
    }
    for (ty, def) in expected_types {
        match found.types.get(ty) {
            Some(found) if found == def => {}
            Some(found) => {
                return Err(format!(
                    "type `{ty}` of {kind} `{name}` is `{found}`, but the contract expects `{def}`"
                ));
            }
            None => {
                return Err(format!(
                    "{kind} `{name}` does not use type `{ty}`, which the contract expects"
                ));
            }
        }
    }
    Ok(())
}

/// Follow nominal edges on a worklist. Each definition renders its members by
/// name, so neither long cycles nor shared subgraphs expand the native stack.
pub(crate) fn reachable_defs<'a>(
    types: &'a TypeTable,
    roots: impl IntoIterator<Item = &'a TypeRef>,
) -> impl Iterator<Item = &'a TypeDef> {
    let mut work: Vec<_> = roots.into_iter().collect();
    work.reverse();
    let mut seen = std::collections::BTreeSet::new();
    std::iter::from_fn(move || {
        while let Some(ty) = work.pop() {
            match ty {
                TypeRef::List(t) | TypeRef::Map(_, t) | TypeRef::Option(t) => work.push(t),
                TypeRef::Result(a, b) => {
                    work.push(b);
                    work.push(a);
                }
                TypeRef::Record(id) | TypeRef::Enum(id) => {
                    let Some(def) = types.get(*id) else {
                        continue;
                    };
                    if !seen.insert(def.name()) {
                        continue;
                    }
                    match def {
                        TypeDef::Record { fields, .. } => {
                            work.extend(fields.iter().rev().map(|f| &f.ty));
                        }
                        TypeDef::Enum { variants, .. } => {
                            work.extend(variants.iter().flat_map(|v| &v.payload).rev());
                        }
                    }
                    return Some(def);
                }
                _ => {}
            }
        }
        None
    })
}

fn render_type(types: &TypeTable, ty: &TypeRef, out: &mut String) {
    match ty {
        TypeRef::Unit => out.push_str("Unit"),
        TypeRef::Bool => out.push_str("Bool"),
        TypeRef::Int => out.push_str("Int"),
        TypeRef::Float => out.push_str("Float"),
        TypeRef::String => out.push_str("String"),
        TypeRef::List(inner) => {
            out.push_str("List<");
            render_type(types, inner, out);
            out.push('>');
        }
        TypeRef::Map(key, value) => {
            out.push_str(match key {
                MapKeyType::Int => "Map<Int, ",
                MapKeyType::String => "Map<String, ",
            });
            render_type(types, value, out);
            out.push('>');
        }
        TypeRef::Option(inner) => {
            out.push_str("Option<");
            render_type(types, inner, out);
            out.push('>');
        }
        TypeRef::Result(ok, err) => {
            out.push_str("Result<");
            render_type(types, ok, out);
            out.push_str(", ");
            render_type(types, err, out);
            out.push('>');
        }
        TypeRef::Record(id) | TypeRef::Enum(id) => {
            let Some(def) = types.get(*id) else {
                out.push_str("<unknown type>");
                return;
            };
            out.push_str(def.name());
        }
    }
}

/// Canonical structural form of one nominal type: `record { x: Int, y: Int }` or
/// `enum { A, B(Int) }`. Nested nominal types appear by name.
pub fn canonical_type_def(types: &TypeTable, def: &TypeDef) -> String {
    let mut out = String::new();
    match def {
        TypeDef::Record { fields, .. } => {
            out.push_str("record {");
            for (i, field) in fields.iter().enumerate() {
                out.push_str(if i == 0 { " " } else { ", " });
                out.push_str(&field.name);
                out.push_str(": ");
                render_type(types, &field.ty, &mut out);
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
                        render_type(types, ty, &mut out);
                    }
                    out.push(')');
                }
            }
            out.push_str(if variants.is_empty() { "}" } else { " }" });
        }
    }
    out
}

/// Write `{"name":..,"signature":..,"types":{..}}` for one canonical item.
fn push_canonical_item(w: &mut JsonWriter, name: &str, sig: &CanonicalSignature) {
    w.push_raw("{\"name\":");
    w.push_str(name);
    w.push_raw(",\"signature\":");
    w.push_str(&sig.signature);
    w.push_raw(",\"types\":{");
    for (i, (ty, def)) in sig.types.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_str(ty);
        w.push_char(':');
        w.push_str(def);
    }
    w.push_raw("}}");
}

// ----- strict JSON readers shared by the contract and reach documents --------------------

/// A JSON object being read, with the path used in error messages.
struct Obj<'a> {
    path: String,
    entries: &'a [(String, Json)],
}

impl<'a> Obj<'a> {
    fn new(value: &'a Json, path: &str) -> Result<Self, String> {
        let Json::Object(entries) = value else {
            return Err(format!("{path} must be an object, got {}", value.kind()));
        };
        let mut seen = BTreeSet::new();
        for (key, _) in entries {
            if !seen.insert(key.as_str()) {
                return Err(format!("{path} has duplicate key `{key}`"));
            }
        }
        Ok(Self {
            path: path.to_owned(),
            entries,
        })
    }

    fn get(&self, key: &str) -> Option<&'a Json> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn field(&self, key: &str) -> Result<&'a Json, String> {
        self.get(key)
            .ok_or_else(|| format!("{} is missing `{key}`", self.path))
    }

    fn sub(&self, key: &str) -> String {
        format!("{}.{key}", self.path)
    }

    fn string(&self, key: &str) -> Result<&'a str, String> {
        as_str(self.field(key)?, &self.sub(key))
    }

    /// A string, or `None` when the key is absent or `null`.
    fn opt_string(&self, key: &str) -> Result<Option<&'a str>, String> {
        match self.get(key) {
            None | Some(Json::Null) => Ok(None),
            Some(value) => as_str(value, &self.sub(key)).map(Some),
        }
    }

    fn array(&self, key: &str) -> Result<&'a [Json], String> {
        as_array(self.field(key)?, &self.sub(key))
    }

    /// An array, or an empty slice when the key is absent.
    fn opt_array(&self, key: &str) -> Result<&'a [Json], String> {
        self.get(key)
            .map_or(Ok(&[]), |value| as_array(value, &self.sub(key)))
    }

    fn opt_bool(&self, key: &str) -> Result<Option<bool>, String> {
        match self.get(key) {
            None => Ok(None),
            Some(Json::Bool(b)) => Ok(Some(*b)),
            Some(other) => Err(format!(
                "{} must be a boolean, got {}",
                self.sub(key),
                other.kind()
            )),
        }
    }

    /// Check an optional `schema_version` against `expected`.
    fn version(&self, expected: u32) -> Result<(), String> {
        match self.get("schema_version") {
            None => Ok(()),
            Some(Json::Number(text)) if text.parse::<u32>().ok() == Some(expected) => Ok(()),
            Some(Json::Number(text)) => Err(format!(
                "{} has unsupported schema_version {text} (expected {expected})",
                self.path
            )),
            Some(other) => Err(format!(
                "{}.schema_version must be a number, got {}",
                self.path,
                other.kind()
            )),
        }
    }
}

fn as_str<'a>(value: &'a Json, path: &str) -> Result<&'a str, String> {
    match value {
        Json::String(s) => Ok(s),
        other => Err(format!("{path} must be a string, got {}", other.kind())),
    }
}

fn as_array<'a>(value: &'a Json, path: &str) -> Result<&'a [Json], String> {
    match value {
        Json::Array(items) => Ok(items),
        other => Err(format!("{path} must be an array, got {}", other.kind())),
    }
}

fn string_list(items: &[Json], path: &str) -> Result<Vec<String>, String> {
    items
        .iter()
        .enumerate()
        .map(|(i, item)| as_str(item, &format!("{path}[{i}]")).map(str::to_owned))
        .collect()
}

/// Read `{"name":..,"signature":..,"types":{..}}`.
fn read_canonical_item(value: &Json, path: &str) -> Result<(String, CanonicalSignature), String> {
    let obj = Obj::new(value, path)?;
    let name = obj.string("name")?.to_owned();
    let signature = obj.string("signature")?.to_owned();
    let mut types = BTreeMap::new();
    if let Some(raw) = obj.get("types") {
        let path = obj.sub("types");
        let defs = Obj::new(raw, &path)?;
        for (ty, def) in defs.entries {
            types.insert(ty.clone(), as_str(def, &format!("{path}.{ty}"))?.to_owned());
        }
    }
    Ok((name, CanonicalSignature { signature, types }))
}

fn type_name(program: &Program, ty: &TypeRef) -> String {
    ty.display_with(&program.types)
}

/// Sorted, de-duplicated qualified names of the externs reachable from `func_idx`.
fn reachable_names(program: &Program, func_idx: u32) -> Vec<String> {
    if program.externs.is_empty() {
        return Vec::new();
    }
    let mut names: Vec<String> = program
        .reachable_externs(func_idx)
        .into_iter()
        .filter_map(|idx| usize::try_from(idx).ok())
        .filter_map(|idx| program.externs.get(idx))
        .map(|ext| ext.qualified_name.clone())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Qualified names of every host function `export_name` may call, sorted.
///
/// `None` when the program has no export with that name.
pub fn export_reaches(program: &Program, export_name: &str) -> Option<Vec<String>> {
    let (idx, _) = program.find_export(export_name)?;
    Some(reachable_names(program, idx))
}

fn push_str_list(w: &mut JsonWriter, items: &[String]) {
    w.push_char('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_str(item);
    }
    w.push_char(']');
}

/// `{"export":"name","may_call":[...]}` for `export_name`, or `None` if it is not exported.
pub fn export_reaches_json(program: &Program, export_name: &str) -> Option<String> {
    let names = export_reaches(program, export_name)?;
    let mut w = JsonWriter::new();
    w.push_raw("{\"export\":");
    w.push_str(export_name);
    w.push_raw(",\"may_call\":");
    push_str_list(&mut w, &names);
    w.push_char('}');
    Some(w.into_string())
}

fn push_sig(w: &mut JsonWriter, program: &Program, params: &[TypeRef], ret: &TypeRef) {
    w.push_raw(",\"params\":[");
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_str(&type_name(program, p));
    }
    w.push_raw("],\"return\":");
    w.push_str(&type_name(program, ret));
}

fn push_types(w: &mut JsonWriter, program: &Program) {
    w.push_raw("\"types\":[");
    for (i, def) in program.types.defs().iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        match def {
            TypeDef::Record { name, fields } => {
                w.push_raw("{\"kind\":\"record\",\"name\":");
                w.push_str(name);
                w.push_raw(",\"fields\":[");
                for (j, field) in fields.iter().enumerate() {
                    if j > 0 {
                        w.push_char(',');
                    }
                    w.push_raw("{\"name\":");
                    w.push_str(&field.name);
                    w.push_raw(",\"type\":");
                    w.push_str(&type_name(program, &field.ty));
                    w.push_char('}');
                }
                w.push_raw("]}");
            }
            TypeDef::Enum { name, variants } => {
                w.push_raw("{\"kind\":\"enum\",\"name\":");
                w.push_str(name);
                w.push_raw(",\"variants\":[");
                for (j, variant) in variants.iter().enumerate() {
                    if j > 0 {
                        w.push_char(',');
                    }
                    w.push_raw("{\"name\":");
                    w.push_str(&variant.name);
                    w.push_raw(",\"payload\":[");
                    for (k, ty) in variant.payload.iter().enumerate() {
                        if k > 0 {
                            w.push_char(',');
                        }
                        w.push_str(&type_name(program, ty));
                    }
                    w.push_raw("]}");
                }
                w.push_raw("]}");
            }
        }
    }
    w.push_char(']');
}

/// `"consts":[{"name":..,"type":..,"value":..},..]` for the root module's `pub const`s,
/// in the program's name order.
fn push_consts(w: &mut JsonWriter, program: &Program) {
    let string = |idx: u32| program.string(idx).unwrap_or_default();
    w.push_raw("\"consts\":[");
    for (i, c) in program.pub_consts.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"name\":");
        w.push_str(&c.name);
        w.push_raw(",\"type\":");
        w.push_str(c.value.type_name());
        w.push_raw(",\"value\":");
        match &c.value {
            PublicConstValue::Unit => w.push_null(),
            PublicConstValue::Bool(b) => w.push_bool(*b),
            PublicConstValue::Int(n) => w.push_i64(*n),
            PublicConstValue::Float(f) => w.push_raw(&format_float_canonical(*f)),
            PublicConstValue::String(idx) => w.push_str(string(*idx)),
            PublicConstValue::StringList(items) => {
                w.push_char('[');
                for (j, &idx) in items.iter().enumerate() {
                    if j > 0 {
                        w.push_char(',');
                    }
                    w.push_str(string(idx));
                }
                w.push_char(']');
            }
        }
        w.push_char('}');
    }
    w.push_char(']');
}

/// Canonical JSON capability manifest for `program`.
///
/// Contains `schema_version`, `program_sha256`, every export with its signature and the
/// sorted host functions it `may_call`, every extern signature, every user record and enum,
/// the root module's `pub const` values (`consts`), and the default runtime `limits`. Equal
/// programs always produce byte-identical output.
pub fn program_schema_json(program: &Program) -> String {
    let mut w = JsonWriter::new();
    w.push_raw("{\"schema_version\":");
    w.push_u32(SCHEMA_VERSION);
    w.push_raw(",\"program_sha256\":");
    w.push_str(&program_sha256(program));
    w.push_raw(",\"exports\":[");
    let mut first = true;
    for (i, func) in program.funcs.iter().enumerate() {
        if !func.is_export {
            continue;
        }
        let Ok(idx) = u32::try_from(i) else {
            continue;
        };
        if !first {
            w.push_char(',');
        }
        first = false;
        w.push_raw("{\"name\":");
        w.push_str(&func.name);
        push_sig(&mut w, program, &func.sig.params, &func.sig.ret);
        w.push_raw(",\"may_call\":");
        push_str_list(&mut w, &reachable_names(program, idx));
        w.push_char('}');
    }
    w.push_raw("],\"externs\":[");
    for (i, ext) in program.externs.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"name\":");
        w.push_str(&ext.qualified_name);
        push_sig(&mut w, program, &ext.sig.params, &ext.sig.ret);
        w.push_char('}');
    }
    w.push_raw("],");
    push_types(&mut w, program);
    w.push_char(',');
    push_consts(&mut w, program);
    let limits = Limits::default();
    w.push_raw(",\"limits\":{\"fuel\":");
    w.push_u64(limits.fuel);
    w.push_raw(",\"memory_bytes\":");
    w.push_u64(limits.memory_bytes);
    w.push_raw(",\"call_depth\":");
    w.push_u32(limits.call_depth);
    w.push_raw("}}");
    w.into_string()
}

#[cfg(all(test, feature = "compiler"))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::program_schema_json;
    use crate::{compile_single, encode, load_program};

    #[test]
    fn schema_lists_root_pub_consts_after_types() {
        let program = compile_single(
            "plugin",
            r#"
pub const COMMANDS: List<String> = ["git", "gh"]
pub const MAX_ROWS: Int = 12
pub const ENABLED = true
pub const TITLE = "demo"
pub const RATIO = 1.5
pub const UNIT = ()
pub const EMPTY: List<String> = []
const PRIVATE = 7

pub fn main() -> Int { 1 }
"#,
        )
        .map_err(|e| e.diagnostics)
        .unwrap();
        let schema = program_schema_json(&program);
        let consts = "\"types\":[],\"consts\":[\
            {\"name\":\"COMMANDS\",\"type\":\"List<String>\",\"value\":[\"git\",\"gh\"]},\
            {\"name\":\"EMPTY\",\"type\":\"List<String>\",\"value\":[]},\
            {\"name\":\"ENABLED\",\"type\":\"Bool\",\"value\":true},\
            {\"name\":\"MAX_ROWS\",\"type\":\"Int\",\"value\":12},\
            {\"name\":\"RATIO\",\"type\":\"Float\",\"value\":1.5},\
            {\"name\":\"TITLE\",\"type\":\"String\",\"value\":\"demo\"},\
            {\"name\":\"UNIT\",\"type\":\"Unit\",\"value\":null}],\"limits\":";
        assert!(schema.contains(consts), "{schema}");
        let reloaded = load_program(&encode(&program)).unwrap();
        assert_eq!(program_schema_json(&reloaded), schema);
    }

    #[test]
    fn schema_has_empty_consts_without_pub_consts() {
        let program = compile_single("plain", "pub fn main() -> Int { 1 }")
            .map_err(|e| e.diagnostics)
            .unwrap();
        assert!(program_schema_json(&program).contains("\"types\":[],\"consts\":[],\"limits\":"));
    }
}
