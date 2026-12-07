//! Static capability manifest of a compiled `Program`.
//!
//! The manifest lists what a program exports, which host functions each export may reach,
//! and the nominal types crossing the host boundary. It is computed from bytecode alone,
//! without executing a single instruction.

use morrow_bytecode::{Program, encode};
use morrow_core::json::JsonWriter;
use morrow_core::sha256::sha256_hex;
use morrow_core::{Limits, TypeDef, TypeRef};

/// Version of the JSON document produced by [`program_schema_json`].
pub const SCHEMA_VERSION: u32 = 1;

/// Lowercase hex SHA-256 of the canonical `MRBC` encoding of `program`.
pub fn program_sha256(program: &Program) -> String {
    sha256_hex(&encode(program))
}

fn type_name(program: &Program, ty: &TypeRef) -> String {
    ty.display_with(&program.types)
}

/// Sorted, de-duplicated qualified names of the externs reachable from `func_idx`.
fn reachable_names(program: &Program, func_idx: u32) -> Vec<String> {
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

/// Canonical JSON capability manifest for `program`.
///
/// Contains `schema_version`, `program_sha256`, every export with its signature and the
/// sorted host functions it `may_call`, every extern signature, every user record and enum,
/// and the default runtime `limits`. Equal programs always produce byte-identical output.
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
