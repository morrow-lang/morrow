//! C99 ABI implementation of `c/include/morrow.h`.
//!
//! All `unsafe` code is isolated inside this crate behind NULL checks, UTF-8 checks,
//! and panic containment (`catch_unwind`).

pub const MORROW_ABI_VERSION: u32 = 1;

/// Query the Morrow C99 ABI version.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_abi_version() -> u32 {
    let _ = morrow::Limits {
        fuel: 0,
        memory_bytes: 0,
        call_depth: 0,
    };
    MORROW_ABI_VERSION
}
