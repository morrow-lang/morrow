//! Shared guards for every FFI entry point: panic containment, pointer checks,
//! and argument decoding.

use core::slice;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::types::{morrow_status, morrow_str};

/// Result type used by entry point bodies before conversion to `morrow_status`.
pub type FfiResult<T = ()> = Result<T, morrow_status>;

/// Run a fallible entry point body, converting panics into `MORROW_ERR_INTERNAL`.
pub fn run(body: impl FnOnce() -> FfiResult) -> morrow_status {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(Ok(())) => morrow_status::MORROW_OK,
        Ok(Err(status)) => status,
        Err(_) => morrow_status::MORROW_ERR_INTERNAL,
    }
}

/// Run an infallible entry point body, returning `fallback` if it panics.
pub fn run_or<T>(fallback: T, body: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(fallback)
}

/// Move `value` into a new heap handle owned by the caller.
pub fn into_handle<T>(value: T) -> *mut T {
    Box::into_raw(Box::new(value))
}

/// Free a handle produced by [`into_handle`]. `NULL` is a no-op.
///
/// # Safety
///
/// `handle` must be `NULL` or a pointer returned by [`into_handle`] for the same `T`
/// that has not been freed yet.
#[allow(unsafe_code)]
pub unsafe fn free_handle<T>(handle: *mut T) {
    if !handle.is_null() {
        // SAFETY: the caller guarantees `handle` came from `Box::into_raw` and is live.
        drop(unsafe { Box::from_raw(handle) });
    }
}

/// Borrow a handle, failing with `MORROW_ERR_INVALID_ARG` on `NULL`.
///
/// # Safety
///
/// `handle` must be `NULL` or point to a live `T` that is not mutated for `'a`.
#[allow(unsafe_code)]
pub unsafe fn handle_ref<'a, T>(handle: *const T) -> FfiResult<&'a T> {
    // SAFETY: the caller guarantees `handle` is NULL or valid for shared access.
    unsafe { handle.as_ref() }.ok_or(morrow_status::MORROW_ERR_INVALID_ARG)
}

/// Mutably borrow a handle, failing with `MORROW_ERR_INVALID_ARG` on `NULL`.
///
/// # Safety
///
/// `handle` must be `NULL` or point to a live `T` with no other access for `'a`.
#[allow(unsafe_code)]
pub unsafe fn handle_mut<'a, T>(handle: *mut T) -> FfiResult<&'a mut T> {
    // SAFETY: the caller guarantees `handle` is NULL or valid for exclusive access.
    unsafe { handle.as_mut() }.ok_or(morrow_status::MORROW_ERR_INVALID_ARG)
}

/// Prepare a required out-parameter: fail on `NULL`, otherwise store `init` and
/// return the slot.
///
/// # Safety
///
/// `out` must be `NULL` or valid for writes of `T` for `'a`.
#[allow(unsafe_code)]
pub unsafe fn out_slot<'a, T>(out: *mut T, init: T) -> FfiResult<&'a mut T> {
    if out.is_null() {
        return Err(morrow_status::MORROW_ERR_INVALID_ARG);
    }
    // SAFETY: `out` is non-NULL and the caller guarantees it is valid for writes.
    // `write` avoids reading (and dropping) whatever uninitialized value it held.
    unsafe { out.write(init) };
    // SAFETY: the slot was initialized above and the caller guarantees exclusivity.
    Ok(unsafe { &mut *out })
}

/// Prepare an optional out-parameter: on non-`NULL` store `init` and return the slot.
///
/// # Safety
///
/// `out` must be `NULL` or valid for writes of `T` for `'a`.
#[allow(unsafe_code)]
pub unsafe fn opt_out_slot<'a, T>(out: *mut T, init: T) -> Option<&'a mut T> {
    // SAFETY: forwarded caller guarantee.
    unsafe { out_slot(out, init) }.ok()
}

/// Borrow `len` items starting at `ptr`. `NULL` is accepted only when `len == 0`.
///
/// # Safety
///
/// When non-`NULL`, `ptr` must point to `len` initialized items valid for `'a`.
#[allow(unsafe_code)]
pub unsafe fn slice_arg<'a, T>(ptr: *const T, len: usize) -> FfiResult<&'a [T]> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err(morrow_status::MORROW_ERR_INVALID_ARG);
    }
    let max_bytes = isize::MAX.unsigned_abs();
    if len
        .checked_mul(size_of::<T>())
        .is_none_or(|n| n > max_bytes)
    {
        return Err(morrow_status::MORROW_ERR_INVALID_ARG);
    }
    // SAFETY: `ptr` is non-NULL, the total size fits in `isize`, and the caller
    // guarantees `len` initialized items are readable for `'a`.
    Ok(unsafe { slice::from_raw_parts(ptr, len) })
}

/// Decode a `morrow_str` argument as UTF-8.
///
/// # Safety
///
/// `text.ptr` must be `NULL` (with any `len` rejected unless zero) or point to
/// `text.len` readable bytes valid for `'a`.
#[allow(unsafe_code)]
pub unsafe fn str_arg<'a>(text: morrow_str) -> FfiResult<&'a str> {
    // SAFETY: forwarded caller guarantee.
    let bytes = unsafe { slice_arg(text.ptr.cast::<u8>(), text.len) }?;
    core::str::from_utf8(bytes).map_err(|_| morrow_status::MORROW_ERR_UTF8)
}
