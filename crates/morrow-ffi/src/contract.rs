//! Static capability diffs and the shared load-time contract verifier.

use core::ffi::c_char;
use core::ptr;

use morrow::{ReachSnapshot, reach_diff};

use crate::buffer::morrow_buffer;
use crate::compile::{morrow_program, push_json_str};
use crate::types::morrow_status;
use crate::util::{handle_ref, into_handle, out_slot, run, slice_arg};

/// Static capability diff of two programs as canonical JSON (`schema_version` 1).
///
/// Compares every export's reachable externs by qualified name and reports added and
/// removed exports and `(export, extern)` edges, plus structural signature changes of
/// reachable externs. Returns `MORROW_OK` whether or not the programs differ; the JSON's
/// `"widened"` and `"changed"` booleans carry the verdict so the host applies its policy.
///
/// # Safety
///
/// `old_program` and `new_program` must be `NULL` or live handles; `out_json` must be valid
/// for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_program_reach_diff_json(
    old_program: *const morrow_program,
    new_program: *const morrow_program,
    out_json: *mut *mut morrow_buffer,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `out_json` is NULL or writable.
        let out = unsafe { out_slot(out_json, ptr::null_mut())? };
        // SAFETY: the caller guarantees both handles are NULL or live.
        let (old, new) = unsafe { (handle_ref(old_program)?, handle_ref(new_program)?) };
        let diff = reach_diff(
            &ReachSnapshot::from_program(old.program()),
            &ReachSnapshot::from_program(new.program()),
            None,
        );
        *out = into_handle(morrow_buffer::new(diff.to_json().into_bytes()));
        Ok(())
    })
}

/// Check `program` against a canonical contract (as printed by
/// `morrow bindgen --lang contract`) and report every violation as JSON:
/// `{"ok":true,"errors":[]}` or `{"ok":false,"errors":["..",..]}`.
///
/// Returns `MORROW_OK` in both cases, including for a malformed contract (reported as one
/// error starting with `invalid contract:`). Returns `MORROW_ERR_UTF8` when the contract is
/// not UTF-8 and `MORROW_ERR_INVALID_ARG` for `NULL` handles or outputs.
///
/// # Safety
///
/// `program` must be `NULL` or a live handle; `contract_json` must point to `contract_len`
/// readable bytes (it may be `NULL` only when `contract_len` is `0`); `out_errors_json` must
/// be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_program_verify_contract_report_json(
    program: *const morrow_program,
    contract_json: *const c_char,
    contract_len: usize,
    out_errors_json: *mut *mut morrow_buffer,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `out_errors_json` is NULL or writable.
        let out = unsafe { out_slot(out_errors_json, ptr::null_mut())? };
        // SAFETY: the caller guarantees the handle and the byte range are valid.
        let (program, bytes) = unsafe {
            (
                handle_ref(program)?,
                slice_arg(contract_json.cast::<u8>(), contract_len)?,
            )
        };
        let text = core::str::from_utf8(bytes).map_err(|_| morrow_status::MORROW_ERR_UTF8)?;
        let errors = morrow::verify_contract(program.program(), text)
            .err()
            .unwrap_or_default();
        let mut json = String::from(if errors.is_empty() {
            "{\"ok\":true,\"errors\":["
        } else {
            "{\"ok\":false,\"errors\":["
        });
        for (i, error) in errors.iter().enumerate() {
            if i > 0 {
                json.push(',');
            }
            push_json_str(&mut json, error);
        }
        json.push_str("]}");
        *out = into_handle(morrow_buffer::new(json.into_bytes()));
        Ok(())
    })
}
