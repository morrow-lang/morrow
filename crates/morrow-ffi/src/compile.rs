//! Source sets, compilation, bytecode programs, and diagnostics.

use core::ptr;
use std::sync::Arc;

use morrow::{Program, SourceSet};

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

/// Immutable compiled and verified program (`morrow_program`).
#[derive(Debug)]
pub struct morrow_program {
    program: Arc<Program>,
}

impl morrow_program {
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
