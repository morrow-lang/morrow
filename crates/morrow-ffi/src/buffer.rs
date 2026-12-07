//! Owned byte buffers returned by serialization helpers.

use crate::types::morrow_bytes;
use crate::util::{free_handle, run_or};

/// Owned byte buffer (`morrow_buffer`).
#[derive(Debug)]
pub struct morrow_buffer {
    bytes: Box<[u8]>,
}

impl morrow_buffer {
    pub fn new(bytes: impl Into<Box<[u8]>>) -> Self {
        Self {
            bytes: bytes.into(),
        }
    }

    pub const fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Borrow the contents of `buf`. Returns `{ NULL, 0 }` for `NULL`.
///
/// # Safety
///
/// `buf` must be `NULL` or a live buffer handle. The view is valid until the buffer is freed.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_buffer_bytes(buf: *const morrow_buffer) -> morrow_bytes {
    run_or(morrow_bytes::EMPTY, || {
        // SAFETY: the caller guarantees `buf` is NULL or a live buffer handle.
        unsafe { buf.as_ref() }.map_or(morrow_bytes::EMPTY, |buf| morrow_bytes {
            ptr: buf.bytes.as_ptr(),
            len: buf.bytes.len(),
        })
    })
}

/// Free a buffer. `NULL` is a no-op.
///
/// # Safety
///
/// `buf` must be `NULL` or a live buffer handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_buffer_free(buf: *mut morrow_buffer) {
    // SAFETY: the caller guarantees `buf` is NULL or a live handle from this library.
    run_or((), || unsafe { free_handle(buf) });
}
