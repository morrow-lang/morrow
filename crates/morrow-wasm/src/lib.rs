//! Zero-import browser ABI for the Morrow compiler and sandbox.
//!
//! The native `rlib` uses the same JSON dispatch through [`dispatch`].

#![deny(unsafe_code)]

mod base64;
mod compiler;
mod debug;
mod json;
mod rpc;
mod v09;
mod value;

#[cfg(test)]
mod tests;

pub use rpc::dispatch;

const ABI_VERSION: u32 = 1;

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::{ABI_VERSION, dispatch};

    thread_local! {
        static BUFFERS: RefCell<BTreeMap<u32, Vec<u8>>> = const { RefCell::new(BTreeMap::new()) };
    }

    /// The version of the WASM buffer and JSON request ABI.
    #[expect(unsafe_code, reason = "The exported ABI version requires no_mangle")]
    #[unsafe(no_mangle)]
    pub const extern "C" fn morrow_abi() -> u32 {
        ABI_VERSION
    }

    /// Allocate a zero-filled buffer in linear memory. Zero means allocation failed.
    #[allow(unsafe_code, reason = "The no_mangle export attribute is unsafe")]
    #[unsafe(no_mangle)]
    pub extern "C" fn morrow_alloc(len: u32) -> u32 {
        let Ok(len) = usize::try_from(len) else {
            return 0;
        };
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(len.max(1)).is_err() {
            return 0;
        }
        bytes.resize(len, 0);
        let Ok(ptr) = u32::try_from(bytes.as_mut_ptr().addr()) else {
            return 0;
        };
        BUFFERS.with_borrow_mut(|buffers| {
            buffers.insert(ptr, bytes);
        });
        ptr
    }

    /// Free a buffer allocated by the bridge. Ignore unknown pointers or mismatched lengths.
    #[allow(unsafe_code, reason = "The no_mangle export attribute is unsafe")]
    #[unsafe(no_mangle)]
    pub extern "C" fn morrow_free(ptr: u32, len: u32) {
        BUFFERS.with_borrow_mut(|buffers| {
            if let Some(bytes) = buffers.get(&ptr)
                && Ok(bytes.len()) == usize::try_from(len)
            {
                buffers.remove(&ptr);
            }
        });
    }

    /// Dispatch one UTF-8 request and return the response pointer and length packed as i64.
    ///
    /// The caller owns both buffers and frees each with its original length. The bridge
    /// accepts only its own live allocations. Zero means it could not allocate a response.
    #[allow(unsafe_code, reason = "The no_mangle export attribute is unsafe")]
    #[unsafe(no_mangle)]
    pub extern "C" fn morrow_call(ptr: u32, len: u32) -> u64 {
        let response = BUFFERS.with_borrow(|buffers| {
            let Some(bytes) = buffers
                .get(&ptr)
                .filter(|bytes| Ok(bytes.len()) == usize::try_from(len))
            else {
                return String::from(r#"{"ok":false,"error":"invalid request buffer"}"#);
            };
            std::str::from_utf8(bytes).map_or_else(
                |_| String::from(r#"{"ok":false,"error":"request is not UTF-8"}"#),
                dispatch,
            )
        });
        let mut bytes = response.into_bytes();
        let Ok(len) = u32::try_from(bytes.len()) else {
            return 0;
        };
        if bytes.is_empty() && bytes.try_reserve_exact(1).is_err() {
            return 0;
        }
        let Ok(ptr) = u32::try_from(bytes.as_mut_ptr().addr()) else {
            return 0;
        };
        BUFFERS.with_borrow_mut(|buffers| {
            buffers.insert(ptr, bytes);
        });
        (u64::from(ptr) << 32) | u64::from(len)
    }
}
