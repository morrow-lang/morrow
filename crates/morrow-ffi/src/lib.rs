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
//! - `morrow_vm_provide` takes ownership of `reply` even when it fails.
//! - A stepped run retains its instance, so the instance handle may be freed mid-run.

#![allow(non_camel_case_types)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod buffer;
mod compile;
#[cfg(feature = "config")]
mod config;
mod contract;
mod link;
mod replay;
mod sealed;
mod trap;
mod types;
mod util;
mod value;
mod vm;

pub use buffer::{morrow_buffer, morrow_buffer_bytes, morrow_buffer_free};
pub use compile::{
    morrow_compile, morrow_diagnostics, morrow_diagnostics_count, morrow_diagnostics_free,
    morrow_diagnostics_json, morrow_program, morrow_program_encode, morrow_program_free,
    morrow_program_load, morrow_program_logical_size, morrow_program_reaches_json,
    morrow_program_schema_json, morrow_sources, morrow_sources_add, morrow_sources_free,
    morrow_sources_new,
};
#[cfg(feature = "config")]
pub use config::{
    MORROW_CONFIG_DENY_CONFLICTS, MORROW_CONFIG_SESSION_DEFAULT_BYTES, morrow_config,
    morrow_config_cache_stats, morrow_config_compile, morrow_config_evaluate,
    morrow_config_explain_json, morrow_config_free, morrow_config_input_schema_json,
    morrow_config_layer, morrow_config_layer_effect_json, morrow_config_program,
    morrow_config_session, morrow_config_session_call, morrow_config_session_clear,
    morrow_config_session_evaluate, morrow_config_session_free, morrow_config_session_from_program,
    morrow_config_session_new, morrow_config_session_stats,
};
pub use contract::{morrow_program_reach_diff_json, morrow_program_verify_contract_report_json};
pub use link::{
    morrow_call, morrow_call_charge_fuel, morrow_call_set_error, morrow_drop_fn, morrow_host_fn,
    morrow_instance, morrow_instance_free, morrow_linker, morrow_linker_bind, morrow_linker_defer,
    morrow_linker_free, morrow_linker_instantiate, morrow_linker_new,
};
pub use replay::{morrow_last_error, morrow_program_verify_contract_json, morrow_replay_json};
pub use sealed::{
    morrow_checkpoint_inspect_sealed, morrow_checkpoint_open, morrow_checkpoint_seal,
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
pub use vm::{
    morrow_vm, morrow_vm_call, morrow_vm_cancel, morrow_vm_free, morrow_vm_new,
    morrow_vm_pending_call, morrow_vm_provide, morrow_vm_provide_error, morrow_vm_restore,
    morrow_vm_resume, morrow_vm_set_recording, morrow_vm_snapshot, morrow_vm_start,
    morrow_vm_take_transcript_json,
};

/// ABI version implemented by this library (`MORROW_ABI_VERSION`).
pub const MORROW_ABI_VERSION: u32 = 1;

/// Query the Morrow C99 ABI version.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_abi_version() -> u32 {
    MORROW_ABI_VERSION
}

/// Returns one when this build includes the optional strict configuration API.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub const extern "C" fn morrow_config_supported() -> u32 {
    if cfg!(feature = "config") { 1 } else { 0 }
}
