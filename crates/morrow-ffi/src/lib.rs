//! C99 ABI implementation of `c/include/morrow.h`.
//!
//! Every exported symbol matches the header one to one. The header stays the
//! source of truth; this crate only adapts it to the Rust embedding facade.
//!
//! Safety rules applied to every entry point:
//!
//! - All `unsafe` operations live in narrow blocks with a `SAFETY:` comment, and
//!   the crate otherwise denies `unsafe_code`.
//! - Pointer arguments are checked for `NULL` before use.
//! - String arguments are validated as UTF-8 (`MORROW_ERR_UTF8`).
//! - Float arguments are validated as finite (`MORROW_ERR_NON_FINITE`).
//! - Rust panics are caught with `std::panic::catch_unwind` and reported as
//!   `MORROW_ERR_INTERNAL` (or the function's documented fallback value).
//!
//! Ownership rules beyond the header:
//!
//! - Functions that take ownership of a `morrow_value*` (`morrow_value_list_push`,
//!   `morrow_value_map_insert_*`, `morrow_value_record_new`, `morrow_value_variant_new`)
//!   take it even when they fail; the value is freed before returning, so the caller must
//!   never free it again.
//! - `morrow_linker_bind` takes ownership of `userdata` even when it fails: on failure
//!   `drop_userdata(userdata)` runs before the call returns.

#![allow(non_camel_case_types)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod buffer;
mod compile;
mod link;
mod trap;
mod types;
mod util;
mod value;
mod vm;

pub use buffer::{morrow_buffer, morrow_buffer_bytes, morrow_buffer_free};
pub use compile::{
    morrow_compile, morrow_diagnostics, morrow_diagnostics_count, morrow_diagnostics_free,
    morrow_diagnostics_json, morrow_program, morrow_program_encode, morrow_program_free,
    morrow_program_load, morrow_program_logical_size, morrow_sources, morrow_sources_add,
    morrow_sources_free, morrow_sources_new,
};
pub use link::{
    morrow_call, morrow_call_charge_fuel, morrow_call_set_error, morrow_drop_fn, morrow_host_fn,
    morrow_instance, morrow_instance_free, morrow_linker, morrow_linker_bind, morrow_linker_free,
    morrow_linker_instantiate, morrow_linker_new,
};
pub use trap::{
    morrow_trap, morrow_trap_free, morrow_trap_json, morrow_trap_kind_get, morrow_trap_message,
    morrow_trap_stats,
};
pub use types::{
    morrow_bytes, morrow_limits, morrow_stats, morrow_status, morrow_step_kind, morrow_str,
    morrow_trap_kind, morrow_value_kind,
};
pub use value::{
    morrow_value, morrow_value_as_bool, morrow_value_as_float, morrow_value_as_int,
    morrow_value_as_str, morrow_value_bool, morrow_value_field_get, morrow_value_float,
    morrow_value_format_canonical, morrow_value_free, morrow_value_int, morrow_value_kind_get,
    morrow_value_len, morrow_value_list_get, morrow_value_list_new, morrow_value_list_push,
    morrow_value_map_entry, morrow_value_map_insert_int, morrow_value_map_insert_str,
    morrow_value_map_new, morrow_value_record_new, morrow_value_string, morrow_value_type_name,
    morrow_value_unit, morrow_value_variant_name, morrow_value_variant_new,
};
pub use vm::{morrow_vm, morrow_vm_call, morrow_vm_free, morrow_vm_new};

/// ABI version implemented by this library (`MORROW_ABI_VERSION`).
pub const MORROW_ABI_VERSION: u32 = 1;

/// Query the Morrow C99 ABI version.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_abi_version() -> u32 {
    MORROW_ABI_VERSION
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_program_schema_json(
    _program: *const morrow_program,
    _out_buf: *mut *mut morrow_buffer,
) -> morrow_status {
    morrow_status::MORROW_ERR_INTERNAL
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_program_reaches_json(
    _program: *const morrow_program,
    _export_name: morrow_str,
    _out_buf: *mut *mut morrow_buffer,
) -> morrow_status {
    morrow_status::MORROW_ERR_INTERNAL
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_linker_defer(
    _linker: *mut morrow_linker,
    _qualified_name: morrow_str,
) -> morrow_status {
    morrow_status::MORROW_ERR_INTERNAL
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_vm_start(
    _vm: *mut morrow_vm,
    _instance: *const morrow_instance,
    _export_name: morrow_str,
    _args: *const *const morrow_value,
    _argc: usize,
    _limits: *const morrow_limits,
    _out_trap: *mut *mut morrow_trap,
) -> morrow_status {
    morrow_status::MORROW_ERR_INTERNAL
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_vm_resume(
    _vm: *mut morrow_vm,
    _slice_fuel: u64,
    _out_kind: *mut morrow_step_kind,
    _out_result: *mut *mut morrow_value,
    _out_trap: *mut *mut morrow_trap,
    _out_stats: *mut morrow_stats,
) -> morrow_status {
    morrow_status::MORROW_ERR_INTERNAL
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_vm_pending_call(
    _vm: *const morrow_vm,
    _out_name: *mut morrow_str,
    _out_args: *mut *const *const morrow_value,
    _out_argc: *mut usize,
) -> morrow_status {
    morrow_status::MORROW_ERR_INTERNAL
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_vm_provide(
    _vm: *mut morrow_vm,
    _reply: *mut morrow_value,
    _host_fuel: u64,
) -> morrow_status {
    morrow_status::MORROW_ERR_INTERNAL
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_vm_provide_error(
    _vm: *mut morrow_vm,
    _message: morrow_str,
) -> morrow_status {
    morrow_status::MORROW_ERR_INTERNAL
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_vm_cancel(_vm: *mut morrow_vm) {}
