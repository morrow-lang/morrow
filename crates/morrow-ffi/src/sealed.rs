//! Sealed execution checkpoint (`MRSE` v1) C ABI entry points.

use core::ptr;

use morrow::{
    SealError, SealMeta, inspect_sealed_checkpoint_borrowed, open_sealed_checkpoint,
    seal_checkpoint,
};

use crate::buffer::morrow_buffer;
use crate::replay::{run_with_error, set_last_error};
use crate::types::{morrow_status, morrow_str};
use crate::util::{into_handle, opt_out_slot, out_slot, slice_arg, str_arg};

fn map_seal_error(err: &SealError) -> morrow_status {
    set_last_error(&err.to_string());
    match err {
        SealError::EmptyKey => morrow_status::MORROW_ERR_INVALID_ARG,
        _ => morrow_status::MORROW_ERR_CHECKPOINT,
    }
}

const fn borrowed_or_empty(text: &str) -> morrow_str {
    if text.is_empty() {
        morrow_str::EMPTY
    } else {
        morrow_str::borrow(text)
    }
}

/// Wrap `MRCK` v1 checkpoint bytes in an HMAC-SHA256 authenticated `MRSE` v1 envelope.
///
/// The caller owns `*out_sealed` on success. `key` must be non-empty. `created_at_ms` is
/// caller-supplied and authenticated in the envelope header (Morrow never reads a wall clock).
///
/// Returns `MORROW_ERR_INVALID_ARG` for NULL `out_sealed`, invalid byte slices, or an empty
/// key; `MORROW_ERR_UTF8` for invalid UTF-8 in `key_id` or `workflow_id`; and
/// `MORROW_ERR_CHECKPOINT` when metadata or payload exceeds format limits (reason in
/// `morrow_last_error`).
///
/// # Safety
///
/// `checkpoint_bytes` must point to `checkpoint_len` readable bytes (or be anything when 0);
/// `key` must point to `key_len` readable bytes; `key_id` and `workflow_id` must be valid
/// views; `out_sealed` must be NULL or valid for writes.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_checkpoint_seal(
    checkpoint_bytes: *const u8,
    checkpoint_len: usize,
    key: *const u8,
    key_len: usize,
    key_id: morrow_str,
    workflow_id: morrow_str,
    created_at_ms: u64,
    out_sealed: *mut *mut morrow_buffer,
) -> morrow_status {
    run_with_error(|| {
        // SAFETY: the caller guarantees `out_sealed` is NULL or writable.
        let out = unsafe { out_slot(out_sealed, ptr::null_mut())? };
        // SAFETY: the caller guarantees byte slices and string views are valid.
        let (checkpoint, key, key_id, workflow_id) = unsafe {
            (
                slice_arg(checkpoint_bytes, checkpoint_len)?,
                slice_arg(key, key_len)?,
                str_arg(key_id)?,
                str_arg(workflow_id)?,
            )
        };
        let meta = SealMeta::new(key_id, workflow_id, created_at_ms);
        let sealed = seal_checkpoint(checkpoint, key, &meta).map_err(|err| map_seal_error(&err))?;
        *out = into_handle(morrow_buffer::new(sealed));
        Ok(())
    })
}

/// Inspect unauthenticated header metadata of an `MRSE` v1 sealed checkpoint envelope.
///
/// Hosts call this before key lookup to read `key_id` (for key rotation) or `workflow_id`.
/// Each out-parameter may be `NULL`. Returned `morrow_str` views borrow directly from
/// `sealed_bytes` and remain valid while that buffer lives and is unchanged. Metadata MUST
/// NOT be trusted until `morrow_checkpoint_open` succeeds.
///
/// Returns `MORROW_ERR_CHECKPOINT` for malformed, truncated, or trailing-byte envelopes
/// (reason in `morrow_last_error`).
///
/// # Safety
///
/// `sealed_bytes` must point to `sealed_len` readable bytes (or be anything when 0); each
/// out-parameter must be NULL or valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_checkpoint_inspect_sealed(
    sealed_bytes: *const u8,
    sealed_len: usize,
    out_key_id: *mut morrow_str,
    out_workflow_id: *mut morrow_str,
    out_created_at_ms: *mut u64,
) -> morrow_status {
    run_with_error(|| {
        // SAFETY: the caller guarantees each out-parameter is NULL or writable.
        let (out_key_id, out_workflow_id, out_created_at_ms) = unsafe {
            (
                opt_out_slot(out_key_id, morrow_str::EMPTY),
                opt_out_slot(out_workflow_id, morrow_str::EMPTY),
                opt_out_slot(out_created_at_ms, 0),
            )
        };
        // SAFETY: the caller guarantees `sealed_bytes` holds `sealed_len` readable bytes.
        let sealed = unsafe { slice_arg(sealed_bytes, sealed_len)? };
        let meta =
            inspect_sealed_checkpoint_borrowed(sealed).map_err(|err| map_seal_error(&err))?;
        if let Some(slot) = out_key_id {
            *slot = borrowed_or_empty(meta.key_id);
        }
        if let Some(slot) = out_workflow_id {
            *slot = borrowed_or_empty(meta.workflow_id);
        }
        if let Some(slot) = out_created_at_ms {
            *slot = meta.created_at_ms;
        }
        Ok(())
    })
}

/// Authenticate an `MRSE` v1 envelope and extract its inner `MRCK` v1 checkpoint bytes.
///
/// Pass `{ NULL, 0 }` for `expected_workflow_id` to accept any authenticated workflow ID;
/// pass a non-NULL view (including `""`) to require an exact match. The caller owns
/// `*out_checkpoint` on success and can pass its bytes directly to `morrow_vm_restore`.
///
/// Returns `MORROW_ERR_INVALID_ARG` for NULL `out_checkpoint`, invalid byte slices, or an
/// empty key; `MORROW_ERR_UTF8` for invalid UTF-8 in `expected_workflow_id`; and
/// `MORROW_ERR_CHECKPOINT` on bad magic/version/flags, truncation, trailing bytes, wrong key,
/// tampered bytes, or workflow mismatch (reason in `morrow_last_error`).
///
/// # Safety
///
/// `sealed_bytes` must point to `sealed_len` readable bytes; `key` must point to `key_len`
/// readable bytes; `expected_workflow_id` must be `{ NULL, 0 }` or a valid view;
/// `out_checkpoint` must be NULL or valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_checkpoint_open(
    sealed_bytes: *const u8,
    sealed_len: usize,
    key: *const u8,
    key_len: usize,
    expected_workflow_id: morrow_str,
    out_checkpoint: *mut *mut morrow_buffer,
) -> morrow_status {
    run_with_error(|| {
        // SAFETY: the caller guarantees `out_checkpoint` is NULL or writable.
        let out = unsafe { out_slot(out_checkpoint, ptr::null_mut())? };
        // SAFETY: the caller guarantees byte slices are valid.
        let (sealed, key) = unsafe {
            (
                slice_arg(sealed_bytes, sealed_len)?,
                slice_arg(key, key_len)?,
            )
        };
        let expected_workflow =
            if expected_workflow_id.ptr.is_null() && expected_workflow_id.len == 0 {
                None
            } else {
                // SAFETY: the caller guarantees `expected_workflow_id` is a valid view.
                Some(unsafe { str_arg(expected_workflow_id)? })
            };
        let (_, mrck) = open_sealed_checkpoint(sealed, key, expected_workflow)
            .map_err(|err| map_seal_error(&err))?;
        *out = into_handle(morrow_buffer::new(mrck));
        Ok(())
    })
}
