//! Source sets, compilation, bytecode programs, and diagnostics.

use core::fmt::Write as _;
use core::ptr;
use std::sync::Arc;

use morrow::{Program, PublicConstValue, SourceSet, TypeDef, TypeRef, format_float_canonical};

use crate::buffer::morrow_buffer;
use crate::types::{morrow_status, morrow_str};
use crate::util::{
    free_handle, handle_mut, handle_ref, into_handle, opt_out_slot, out_slot, run, run_or,
    slice_arg, str_arg,
};

/// Named in-memory source modules (`morrow_sources`).
#[derive(Debug, Default)]
pub struct morrow_sources {
    set: SourceSet,
}

impl morrow_sources {
    #[cfg(feature = "config")]
    pub const fn set(&self) -> &SourceSet {
        &self.set
    }
}

/// Immutable compiled and verified program (`morrow_program`).
#[derive(Debug)]
pub struct morrow_program {
    program: Arc<Program>,
}

impl morrow_program {
    #[cfg(feature = "config")]
    pub const fn new(program: Arc<Program>) -> Self {
        Self { program }
    }

    pub const fn program(&self) -> &Arc<Program> {
        &self.program
    }
}

/// Compiler diagnostics with a cached canonical JSON rendering (`morrow_diagnostics`).
#[derive(Debug)]
pub struct morrow_diagnostics {
    count: usize,
    json: String,
}

impl morrow_diagnostics {
    #[cfg(feature = "config")]
    pub fn new(diags: &[morrow::Diagnostic], sources: &SourceSet) -> Self {
        Self {
            count: diags.len(),
            json: morrow::diagnostics_to_json(diags, Some(sources)),
        }
    }
}

/// Create an empty source set. Returns `NULL` only on internal failure.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn morrow_sources_new() -> *mut morrow_sources {
    run_or(ptr::null_mut(), || into_handle(morrow_sources::default()))
}

/// Add the module `name` with source `text`.
///
/// Returns `MORROW_ERR_UTF8` for invalid UTF-8 and `MORROW_ERR_INVALID_ARG` for an empty,
/// duplicate, or oversized module.
///
/// # Safety
///
/// `sources` must be `NULL` or a live handle; `name` and `text` must be valid views.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_sources_add(
    sources: *mut morrow_sources,
    name: morrow_str,
    text: morrow_str,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees the handle and both views are valid.
        let (sources, name, text) =
            unsafe { (handle_mut(sources)?, str_arg(name)?, str_arg(text)?) };
        sources
            .set
            .add(name, text)
            .map(|_| ())
            .map_err(|_| morrow_status::MORROW_ERR_INVALID_ARG)
    })
}

/// Free a source set. `NULL` is a no-op.
///
/// # Safety
///
/// `sources` must be `NULL` or a live handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_sources_free(sources: *mut morrow_sources) {
    // SAFETY: the caller guarantees `sources` is NULL or a live handle.
    run_or((), || unsafe { free_handle(sources) });
}

/// Compile `sources` starting at `root_module`.
///
/// On success stores a program in `*out_program` and `NULL` in `*out_diags`. On
/// `MORROW_ERR_COMPILE` stores the diagnostics in `*out_diags` (when non-`NULL`) and
/// `NULL` in `*out_program`.
///
/// # Safety
///
/// `sources` must be `NULL` or a live handle; `root_module` must be a valid view;
/// `out_program` must be valid for writes; `out_diags` must be `NULL` or valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_compile(
    sources: *const morrow_sources,
    root_module: morrow_str,
    out_program: *mut *mut morrow_program,
    out_diags: *mut *mut morrow_diagnostics,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees both out-parameters are NULL or writable.
        let (out_diags, out_program) = unsafe {
            (
                opt_out_slot(out_diags, ptr::null_mut()),
                out_slot(out_program, ptr::null_mut())?,
            )
        };
        // SAFETY: the caller guarantees the handle and view are valid.
        let (sources, root) = unsafe { (handle_ref(sources)?, str_arg(root_module)?) };
        match compile_sources(&sources.set, root) {
            Ok(program) => {
                *out_program = into_handle(morrow_program { program });
                Ok(())
            }
            Err(diags) => {
                if let Some(slot) = out_diags {
                    *slot = into_handle(diags);
                }
                Err(morrow_status::MORROW_ERR_COMPILE)
            }
        }
    })
}

#[cfg(feature = "compiler")]
fn compile_sources(set: &SourceSet, root: &str) -> Result<Arc<Program>, morrow_diagnostics> {
    morrow::compile(set, root, &morrow::CompileLimits::default()).map_err(|diags| {
        morrow_diagnostics {
            count: diags.len(),
            json: morrow::diagnostics_to_json(&diags, Some(set)),
        }
    })
}

#[cfg(not(feature = "compiler"))]
fn compile_sources(_set: &SourceSet, _root: &str) -> Result<Arc<Program>, morrow_diagnostics> {
    let diag = morrow::Diagnostic::error(
        "E0900",
        morrow::Span::new(morrow::SourceId(0), 0, 0),
        "this library was built without the Morrow compiler; load precompiled bytecode instead",
    );
    Err(morrow_diagnostics {
        count: 1,
        json: morrow::diagnostics_to_json(core::slice::from_ref(&diag), None),
    })
}

/// Decode and validate an `MRBC` bytecode image.
///
/// Returns `MORROW_ERR_BAD_BYTECODE` when the image is malformed.
///
/// # Safety
///
/// `bytes` must point to `len` readable bytes (or be `NULL` with `len == 0`);
/// `out_program` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_program_load(
    bytes: *const u8,
    len: usize,
    out_program: *mut *mut morrow_program,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `out_program` is NULL or writable.
        let out = unsafe { out_slot(out_program, ptr::null_mut())? };
        // SAFETY: the caller guarantees `bytes` holds `len` readable bytes.
        let bytes = unsafe { slice_arg(bytes, len)? };
        let program =
            morrow::load_program(bytes).map_err(|_| morrow_status::MORROW_ERR_BAD_BYTECODE)?;
        *out = into_handle(morrow_program { program });
        Ok(())
    })
}

/// Encode `program` as an `MRBC` bytecode image.
///
/// # Safety
///
/// `program` must be `NULL` or a live handle; `out_buf` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_program_encode(
    program: *const morrow_program,
    out_buf: *mut *mut morrow_buffer,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `out_buf` is NULL or writable.
        let out = unsafe { out_slot(out_buf, ptr::null_mut())? };
        // SAFETY: the caller guarantees `program` is NULL or a live handle.
        let program = unsafe { handle_ref(program)? };
        *out = into_handle(morrow_buffer::new(morrow::encode(&program.program)));
        Ok(())
    })
}

/// Approximate logical size of the loaded program in bytes. Returns `0` for `NULL`.
///
/// # Safety
///
/// `program` must be `NULL` or a live handle.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_program_logical_size(program: *const morrow_program) -> u64 {
    run_or(0, || {
        // SAFETY: the caller guarantees `program` is NULL or a live handle.
        unsafe { handle_ref(program) }.map_or(0, |p| p.program.logical_size())
    })
}

/// Version of the manifest produced by `morrow_program_schema_json`.
///
/// This manifest predates the shared canonical forms and keeps its published shape
/// (`"returns"`, display type names). Structural comparisons use the canonical documents
/// instead: `morrow_program_reach_diff_json` and `morrow_program_verify_contract_json`.
const SCHEMA_VERSION: u32 = 1;

/// Capability and type manifest of `program` as canonical JSON.
///
/// The object keys are sorted, and so are the exports, externs, and types (by name):
///
/// ```json
/// {"exports":[{"may_call":["host.log"],"name":"main","params":["Int"],"returns":"Int"}],
///  "externs":[{"name":"host.log","params":["String"],"returns":"Unit"}],
///  "program_sha256":"<hex digest of the MRBC image>","schema_version":1,
///  "types":[{"fields":[{"name":"x","type":"Int"}],"kind":"record","name":"Point"},
///           {"kind":"enum","name":"Shape","variants":[{"name":"Dot","payload":[]}]}]}
/// ```
///
/// `may_call` lists every extern the export can reach through any call path.
///
/// # Safety
///
/// `program` must be `NULL` or a live handle; `out_buf` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_program_schema_json(
    program: *const morrow_program,
    out_buf: *mut *mut morrow_buffer,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `out_buf` is NULL or writable.
        let out = unsafe { out_slot(out_buf, ptr::null_mut())? };
        // SAFETY: the caller guarantees `program` is NULL or a live handle.
        let program = unsafe { handle_ref(program)? };
        *out = into_handle(morrow_buffer::new(
            schema_json(&program.program).into_bytes(),
        ));
        Ok(())
    })
}

/// Sorted qualified names of every extern the export `export_name` can reach, as a JSON
/// array of strings (for example `["host.log","host.read"]`).
///
/// Returns `MORROW_ERR_NOT_FOUND` for an unknown export.
///
/// # Safety
///
/// `program` must be `NULL` or a live handle; `export_name` must be a valid view;
/// `out_buf` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_program_reaches_json(
    program: *const morrow_program,
    export_name: morrow_str,
    out_buf: *mut *mut morrow_buffer,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `out_buf` is NULL or writable.
        let out = unsafe { out_slot(out_buf, ptr::null_mut())? };
        // SAFETY: the caller guarantees the handle and view are valid.
        let (program, name) = unsafe { (handle_ref(program)?, str_arg(export_name)?) };
        let (idx, _) = program
            .program
            .find_export(name)
            .ok_or(morrow_status::MORROW_ERR_NOT_FOUND)?;
        let mut json = String::new();
        push_str_array(&mut json, reachable_names(&program.program, idx));
        *out = into_handle(morrow_buffer::new(json.into_bytes()));
        Ok(())
    })
}

/// Sorted, unique qualified names of the externs reachable from function `func_idx`.
fn reachable_names(program: &Program, func_idx: u32) -> Vec<&str> {
    let mut names: Vec<&str> = program
        .reachable_externs(func_idx)
        .into_iter()
        .filter_map(|ext| usize::try_from(ext).ok())
        .filter_map(|ext| program.externs.get(ext))
        .map(|ext| ext.qualified_name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn push_pub_consts(out: &mut String, program: &Program) {
    out.push_str("{\"consts\":[");
    for (n, pc) in program.pub_consts.iter().enumerate() {
        push_sep(out, n);
        out.push_str("{\"name\":");
        push_json_str(out, &pc.name);
        out.push_str(",\"type\":");
        match &pc.value {
            PublicConstValue::Unit => {
                push_json_str(out, "Unit");
                out.push_str(",\"value\":null");
            }
            PublicConstValue::Bool(b) => {
                push_json_str(out, "Bool");
                out.push_str(if *b {
                    ",\"value\":true"
                } else {
                    ",\"value\":false"
                });
            }
            PublicConstValue::Int(i) => {
                push_json_str(out, "Int");
                let _ = write!(out, ",\"value\":{i}");
            }
            PublicConstValue::Float(f) => {
                push_json_str(out, "Float");
                let _ = write!(out, ",\"value\":{}", format_float_canonical(*f));
            }
            PublicConstValue::String(idx) => {
                push_json_str(out, "String");
                out.push_str(",\"value\":");
                let s = usize::try_from(*idx)
                    .ok()
                    .and_then(|i| program.strings.get(i))
                    .map_or("", String::as_str);
                push_json_str(out, s);
            }
            PublicConstValue::StringList(indices) => {
                push_json_str(out, "List<String>");
                out.push_str(",\"value\":");
                push_str_array(
                    out,
                    indices.iter().map(|&idx| {
                        usize::try_from(idx)
                            .ok()
                            .and_then(|i| program.strings.get(i))
                            .map_or("", String::as_str)
                    }),
                );
            }
        }
        out.push('}');
    }
    out.push_str("],\"exports\":[");
}

fn schema_json(program: &Program) -> String {
    let ty = |t: &TypeRef| t.display_with(&program.types);
    let mut out = String::new();
    push_pub_consts(&mut out, program);

    let mut exports: Vec<(u32, &str, &morrow::FnSig)> = program
        .funcs
        .iter()
        .enumerate()
        .filter(|(_, f)| f.is_export)
        .filter_map(|(i, f)| Some((u32::try_from(i).ok()?, f.name.as_str(), &f.sig)))
        .collect();
    exports.sort_by(|a, b| a.1.cmp(b.1));
    for (n, (idx, name, sig)) in exports.into_iter().enumerate() {
        push_sep(&mut out, n);
        out.push_str("{\"may_call\":");
        push_str_array(&mut out, reachable_names(program, idx));
        out.push_str(",\"name\":");
        push_json_str(&mut out, name);
        push_sig(&mut out, sig, ty);
        out.push('}');
    }

    out.push_str("],\"externs\":[");
    let mut externs: Vec<&morrow::ExternSig> = program.externs.iter().collect();
    externs.sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
    for (n, ext) in externs.into_iter().enumerate() {
        push_sep(&mut out, n);
        out.push_str("{\"name\":");
        push_json_str(&mut out, &ext.qualified_name);
        push_sig(&mut out, &ext.sig, ty);
        out.push('}');
    }

    out.push_str("],\"program_sha256\":");
    push_json_str(
        &mut out,
        &morrow::sha256::sha256_hex(&morrow::encode(program)),
    );
    let _ = write!(out, ",\"schema_version\":{SCHEMA_VERSION},\"types\":[");

    let mut types: Vec<&TypeDef> = program.types.defs().iter().collect();
    types.sort_by(|a, b| a.name().cmp(b.name()));
    for (n, def) in types.into_iter().enumerate() {
        push_sep(&mut out, n);
        match def {
            TypeDef::Record { name, fields } => {
                out.push_str("{\"fields\":[");
                for (m, field) in fields.iter().enumerate() {
                    push_sep(&mut out, m);
                    out.push_str("{\"name\":");
                    push_json_str(&mut out, &field.name);
                    out.push_str(",\"type\":");
                    push_json_str(&mut out, &ty(&field.ty));
                    out.push('}');
                }
                out.push_str("],\"kind\":\"record\",\"name\":");
                push_json_str(&mut out, name);
            }
            TypeDef::Enum { name, variants } => {
                out.push_str("{\"kind\":\"enum\",\"name\":");
                push_json_str(&mut out, name);
                out.push_str(",\"variants\":[");
                for (m, variant) in variants.iter().enumerate() {
                    push_sep(&mut out, m);
                    out.push_str("{\"name\":");
                    push_json_str(&mut out, &variant.name);
                    out.push_str(",\"payload\":");
                    push_str_array(&mut out, variant.payload.iter().map(ty));
                    out.push('}');
                }
                out.push(']');
            }
        }
        out.push('}');
    }
    out.push_str("]}");
    out
}

/// Append `,"params":[...],"returns":"..."` for a signature.
fn push_sig(out: &mut String, sig: &morrow::FnSig, ty: impl Fn(&TypeRef) -> String) {
    out.push_str(",\"params\":");
    push_str_array(out, sig.params.iter().map(&ty));
    out.push_str(",\"returns\":");
    push_json_str(out, &ty(&sig.ret));
}

/// Append a comma before every element but the first.
fn push_sep(out: &mut String, index: usize) {
    if index > 0 {
        out.push(',');
    }
}

fn push_str_array<S: AsRef<str>>(out: &mut String, items: impl IntoIterator<Item = S>) {
    out.push('[');
    for (n, item) in items.into_iter().enumerate() {
        push_sep(out, n);
        push_json_str(out, item.as_ref());
    }
    out.push(']');
}

/// Append `text` as an RFC 8259 JSON string.
pub fn push_json_str(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Free a program. Instances created from it stay valid. `NULL` is a no-op.
///
/// # Safety
///
/// `program` must be `NULL` or a live handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_program_free(program: *mut morrow_program) {
    // SAFETY: the caller guarantees `program` is NULL or a live handle.
    run_or((), || unsafe { free_handle(program) });
}

/// Number of diagnostics. Returns `0` for `NULL`.
///
/// # Safety
///
/// `diags` must be `NULL` or a live handle.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_diagnostics_count(diags: *const morrow_diagnostics) -> usize {
    run_or(0, || {
        // SAFETY: the caller guarantees `diags` is NULL or a live handle.
        unsafe { handle_ref(diags) }.map_or(0, |d| d.count)
    })
}

/// Canonical JSON rendering of the diagnostics, borrowed from the handle.
/// Returns `{ NULL, 0 }` for `NULL`.
///
/// # Safety
///
/// `diags` must be `NULL` or a live handle. The view is valid until the handle is freed.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_diagnostics_json(diags: *const morrow_diagnostics) -> morrow_str {
    run_or(morrow_str::EMPTY, || {
        // SAFETY: the caller guarantees `diags` is NULL or a live handle.
        unsafe { handle_ref(diags) }.map_or(morrow_str::EMPTY, |d| morrow_str::borrow(&d.json))
    })
}

/// Free diagnostics. `NULL` is a no-op.
///
/// # Safety
///
/// `diags` must be `NULL` or a live handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_diagnostics_free(diags: *mut morrow_diagnostics) {
    // SAFETY: the caller guarantees `diags` is NULL or a live handle.
    run_or((), || unsafe { free_handle(diags) });
}
