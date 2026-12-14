//! Integration tests for the C99 ABI, exercised through the exported symbols exactly as a
//! C host would call them.

#![allow(
    unsafe_code,
    clippy::undocumented_unsafe_blocks,
    clippy::missing_const_for_fn,
    clippy::too_many_lines,
    clippy::as_conversions,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    clippy::panic,
    clippy::manual_assert,
    clippy::string_slice,
    clippy::similar_names
)]

use core::ffi::c_void;
use core::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

use morrow_ffi::*;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn s(text: &str) -> morrow_str {
    morrow_str::borrow(text)
}

unsafe fn view(text: morrow_str) -> String {
    let bytes = unsafe { core::slice::from_raw_parts(text.ptr.cast::<u8>(), text.len) };
    String::from_utf8(bytes.to_vec()).unwrap()
}

unsafe fn compile(modules: &[(&str, &str)], root: &str) -> *mut morrow_program {
    unsafe {
        let sources = morrow_sources_new();
        for (name, text) in modules {
            assert_eq!(
                morrow_sources_add(sources, s(name), s(text)),
                morrow_status::MORROW_OK
            );
        }
        let mut program = ptr::null_mut();
        let mut diags = ptr::null_mut();
        let status = morrow_compile(sources, s(root), &raw mut program, &raw mut diags);
        if status != morrow_status::MORROW_OK {
            panic!("compile failed: {}", view(morrow_diagnostics_json(diags)));
        }
        assert!(diags.is_null());
        morrow_sources_free(sources);
        program
    }
}

unsafe fn canonical(val: *const morrow_value) -> String {
    unsafe {
        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_value_format_canonical(val, &raw mut buf),
            morrow_status::MORROW_OK
        );
        let bytes = morrow_buffer_bytes(buf);
        let text =
            String::from_utf8(core::slice::from_raw_parts(bytes.ptr, bytes.len).to_vec()).unwrap();
        morrow_buffer_free(buf);
        text
    }
}

unsafe fn string_value(text: &str) -> *mut morrow_value {
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe { morrow_value_string(s(text), &raw mut out) },
        morrow_status::MORROW_OK
    );
    out
}

unsafe fn float_value(v: f64) -> *mut morrow_value {
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe { morrow_value_float(v, &raw mut out) },
        morrow_status::MORROW_OK
    );
    out
}

struct CallOutcome {
    status: morrow_status,
    result: *mut morrow_value,
    trap: *mut morrow_trap,
    stats: morrow_stats,
}

unsafe fn call(
    vm: *mut morrow_vm,
    instance: *const morrow_instance,
    export: &str,
    args: &[*const morrow_value],
    limits: Option<morrow_limits>,
) -> CallOutcome {
    let mut out = CallOutcome {
        status: morrow_status::MORROW_OK,
        result: ptr::null_mut(),
        trap: ptr::null_mut(),
        stats: morrow_stats::default(),
    };
    let limits_ptr = limits.as_ref().map_or(ptr::null(), ptr::from_ref);
    out.status = unsafe {
        morrow_vm_call(
            vm,
            instance,
            s(export),
            args.as_ptr(),
            args.len(),
            limits_ptr,
            &raw mut out.result,
            &raw mut out.trap,
            &raw mut out.stats,
        )
    };
    out
}

const DEFAULT_LIMITS: morrow_limits = morrow_limits {
    fuel: 100_000,
    memory_bytes: 1024 * 1024,
    call_depth: 64,
};

// ---------------------------------------------------------------------------
// Basics
// ---------------------------------------------------------------------------

#[test]
fn abi_version_and_layout_match_header() {
    assert_eq!(morrow_abi_version(), 1);
    assert_eq!(
        morrow_config_supported(),
        u32::from(cfg!(feature = "config"))
    );
    assert_eq!(MORROW_ABI_VERSION, 1);
    assert_eq!(size_of::<morrow_str>(), 2 * size_of::<usize>());
    assert_eq!(size_of::<morrow_bytes>(), 2 * size_of::<usize>());
    assert_eq!(size_of::<morrow_limits>(), 24);
    assert_eq!(size_of::<morrow_stats>(), 16);
    assert_eq!(size_of::<morrow_status>(), 4);
    assert_eq!(size_of::<morrow_trap_kind>(), 4);
    assert_eq!(size_of::<morrow_value_kind>(), 4);
    assert_eq!(morrow_status::MORROW_ERR_INTERNAL as u32, 255);
    assert_eq!(morrow_status::MORROW_ERR_NON_FINITE as u32, 10);
    assert_eq!(morrow_status::MORROW_ERR_BAD_STATE as u32, 11);
    assert_eq!(morrow_status::MORROW_ERR_CHECKPOINT as u32, 12);
    assert_eq!(morrow_status::MORROW_ERR_CONFIG as u32, 13);
    assert_eq!(morrow_trap_kind::MORROW_TRAP_BAD_BYTECODE as u32, 11);
    assert_eq!(morrow_value_kind::MORROW_VAL_VARIANT as u32, 8);
}

#[test]
fn header_declares_every_exported_symbol() {
    let header = include_str!("../../../c/include/morrow.h");
    let exported = [
        "morrow_abi_version",
        "morrow_config_supported",
        "morrow_buffer_bytes",
        "morrow_buffer_free",
        "morrow_sources_new",
        "morrow_sources_add",
        "morrow_sources_free",
        "morrow_compile",
        "morrow_program_load",
        "morrow_program_encode",
        "morrow_program_logical_size",
        "morrow_program_schema_json",
        "morrow_program_reaches_json",
        "morrow_program_reach_diff_json",
        "morrow_program_verify_contract_report_json",
        "morrow_replay_json",
        "morrow_program_verify_contract_json",
        "morrow_last_error",
        "morrow_program_free",
        "morrow_diagnostics_count",
        "morrow_diagnostics_json",
        "morrow_diagnostics_free",
        "morrow_call_charge_fuel",
        "morrow_call_set_error",
        "morrow_linker_new",
        "morrow_linker_bind",
        "morrow_linker_defer",
        "morrow_linker_instantiate",
        "morrow_linker_free",
        "morrow_instance_free",
        "morrow_vm_new",
        "morrow_vm_set_recording",
        "morrow_vm_take_transcript_json",
        "morrow_vm_call",
        "morrow_vm_start",
        "morrow_vm_resume",
        "morrow_vm_pending_call",
        "morrow_vm_provide",
        "morrow_vm_provide_error",
        "morrow_vm_cancel",
        "morrow_vm_snapshot",
        "morrow_vm_restore",
        "morrow_checkpoint_seal",
        "morrow_checkpoint_inspect_sealed",
        "morrow_checkpoint_open",
        "morrow_vm_free",
        "morrow_trap_kind_get",
        "morrow_trap_message",
        "morrow_trap_json",
        "morrow_trap_stats",
        "morrow_trap_free",
        "morrow_value_unit",
        "morrow_value_bool",
        "morrow_value_int",
        "morrow_value_float",
        "morrow_value_string",
        "morrow_value_list_new",
        "morrow_value_list_push",
        "morrow_value_map_new",
        "morrow_value_map_insert_int",
        "morrow_value_map_insert_str",
        "morrow_value_record_new",
        "morrow_value_variant_new",
        "morrow_value_kind_get",
        "morrow_value_as_bool",
        "morrow_value_as_int",
        "morrow_value_as_float",
        "morrow_value_as_str",
        "morrow_value_len",
        "morrow_value_list_get",
        "morrow_value_field_get",
        "morrow_value_map_entry",
        "morrow_value_type_name",
        "morrow_value_variant_name",
        "morrow_value_format_canonical",
        "morrow_value_free",
        // Strict configuration, exported only with the `config` feature (tests/config.rs).
        "morrow_config_compile",
        "morrow_config_free",
        "morrow_config_program",
        "morrow_config_input_schema_json",
        "morrow_config_output_schema_json",
        "morrow_config_explain_json",
        "morrow_config_layer_effect_json",
        "morrow_config_evaluate",
        "morrow_config_session_new",
        "morrow_config_session_from_program",
        "morrow_config_session_free",
        "morrow_config_session_stats",
        "morrow_config_session_clear",
        "morrow_config_session_evaluate",
        "morrow_config_session_call",
    ];
    let declared: Vec<&str> = header
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| word.starts_with("morrow_"))
        .collect();
    for name in exported {
        assert!(declared.contains(&name), "{name} missing from morrow.h");
    }
    // Every function the header declares (`name(`) is in the exported list.
    for line in header.lines().filter(|l| !l.starts_with("typedef")) {
        if let Some(open) = line.find('(') {
            let before = &line[..open];
            if let Some(name) = before.split_whitespace().last() {
                let name = name.trim_start_matches('*');
                if name.starts_with("morrow_") {
                    assert!(exported.contains(&name), "{name} declared but not exported");
                }
            }
        }
    }
}

#[test]
fn flight_recorder_errors_are_thread_local() {
    let vm = morrow_vm_new();
    let mut buffer = ptr::null_mut();
    unsafe {
        assert_eq!(
            morrow_vm_take_transcript_json(vm, &raw mut buffer),
            morrow_status::MORROW_ERR_NOT_FOUND
        );
        assert!(buffer.is_null());
        assert_eq!(
            view(morrow_last_error()),
            "no recorded transcript is available"
        );
        std::thread::spawn(|| {
            assert_eq!(morrow_last_error().len, 0);
            assert_eq!(
                morrow_vm_set_recording(ptr::null_mut(), true),
                morrow_status::MORROW_ERR_INVALID_ARG
            );
            assert_eq!(view(morrow_last_error()), "invalid argument");
        })
        .join()
        .unwrap();
        assert_eq!(
            view(morrow_last_error()),
            "no recorded transcript is available"
        );
        assert_eq!(morrow_vm_set_recording(vm, true), morrow_status::MORROW_OK);
        assert_eq!(morrow_last_error().len, 0);
        morrow_vm_free(vm);
    }
}

#[test]
fn verify_contract_json_reports_violations() {
    let program = unsafe {
        compile(
            &[
                ("h", "pub extern fn get() -> Int\n"),
                (
                    "main",
                    "import h\n\npub fn main() -> Int {\n    h.get()\n}\n",
                ),
            ],
            "main",
        )
    };
    let ok = r#"{"consts":[],"contract_version":1,"exports":[{"name":"main","signature":"() -> Int","types":{}}],"externs":[{"name":"h.get","signature":"() -> Int","types":{}}],"interface":"h"}"#;
    let missing = r#"{"consts":[],"contract_version":1,"exports":[{"name":"run","signature":"() -> Int","types":{}}],"externs":[{"name":"h.get","signature":"() -> Int","types":{}}],"interface":"h"}"#;
    unsafe {
        assert_eq!(
            morrow_program_verify_contract_json(program, s(ok)),
            morrow_status::MORROW_OK
        );
        assert_eq!(morrow_last_error().len, 0);
        assert_eq!(
            morrow_program_verify_contract_json(program, s(missing)),
            morrow_status::MORROW_ERR_LINK
        );
        assert_eq!(
            view(morrow_last_error()),
            "plugin does not export `run`, which the contract requires"
        );
        assert_eq!(
            morrow_program_verify_contract_json(program, s("{}")),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_program_verify_contract_json(ptr::null(), s(ok)),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        morrow_program_free(program);
    }
}

#[test]
fn null_arguments_are_rejected_or_ignored() {
    unsafe {
        let mut out_val = ptr::null_mut();
        let mut out_prog = ptr::null_mut();
        let mut out_buf = ptr::null_mut();
        let mut out_inst = ptr::null_mut();
        let mut out_str = morrow_str::EMPTY;
        let mut out_int = 0i64;
        let mut out_bool = false;
        let mut out_float = 0.0f64;

        assert_eq!(
            morrow_sources_add(ptr::null_mut(), s("a"), s("b")),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_compile(ptr::null(), s("main"), &raw mut out_prog, ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        let sources = morrow_sources_new();
        assert_eq!(
            morrow_compile(sources, s("main"), ptr::null_mut(), ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        morrow_sources_free(sources);
        assert_eq!(
            morrow_program_load(ptr::null(), 4, &raw mut out_prog),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_program_load(ptr::null(), 0, &raw mut out_prog),
            morrow_status::MORROW_ERR_BAD_BYTECODE
        );
        assert_eq!(
            morrow_program_encode(ptr::null(), &raw mut out_buf),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(morrow_program_logical_size(ptr::null()), 0);
        assert_eq!(morrow_diagnostics_count(ptr::null()), 0);
        assert!(morrow_diagnostics_json(ptr::null()).ptr.is_null());
        assert_eq!(
            morrow_call_charge_fuel(ptr::null_mut(), 1),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        morrow_call_set_error(ptr::null_mut(), s("ignored"));
        assert_eq!(
            morrow_linker_instantiate(ptr::null(), ptr::null(), &raw mut out_inst),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_vm_call(
                ptr::null_mut(),
                ptr::null(),
                s("main"),
                ptr::null(),
                0,
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut()
            ),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_trap_kind_get(ptr::null()),
            morrow_trap_kind::MORROW_TRAP_NONE
        );
        assert!(morrow_trap_message(ptr::null()).ptr.is_null());
        assert!(morrow_trap_json(ptr::null()).ptr.is_null());
        assert_eq!(morrow_trap_stats(ptr::null()), morrow_stats::default());
        assert!(morrow_buffer_bytes(ptr::null()).ptr.is_null());

        assert_eq!(
            morrow_value_float(1.0, ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_value_string(s("x"), ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_value_string(
                morrow_str {
                    ptr: ptr::null(),
                    len: 3
                },
                &raw mut out_val
            ),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert!(out_val.is_null());
        assert_eq!(
            morrow_value_list_push(ptr::null_mut(), ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_value_kind_get(ptr::null()),
            morrow_value_kind::MORROW_VAL_UNIT
        );
        assert_eq!(
            morrow_value_as_bool(ptr::null(), &raw mut out_bool),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_value_as_int(ptr::null(), &raw mut out_int),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_value_as_float(ptr::null(), &raw mut out_float),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_value_as_str(ptr::null(), &raw mut out_str),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(morrow_value_len(ptr::null()), 0);
        assert!(morrow_value_list_get(ptr::null(), 0).is_null());
        assert!(morrow_value_field_get(ptr::null(), 0).is_null());
        assert_eq!(
            morrow_value_map_entry(
                ptr::null(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut()
            ),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_value_type_name(ptr::null(), &raw mut out_str),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_value_variant_name(ptr::null(), &raw mut out_str),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_value_format_canonical(ptr::null(), &raw mut out_buf),
            morrow_status::MORROW_ERR_INVALID_ARG
        );

        // Freeing NULL is always a no-op.
        morrow_buffer_free(ptr::null_mut());
        morrow_sources_free(ptr::null_mut());
        morrow_program_free(ptr::null_mut());
        morrow_diagnostics_free(ptr::null_mut());
        morrow_linker_free(ptr::null_mut());
        morrow_instance_free(ptr::null_mut());
        morrow_vm_free(ptr::null_mut());
        morrow_trap_free(ptr::null_mut());
        morrow_value_free(ptr::null_mut());
    }
}

#[test]
fn invalid_utf8_is_rejected() {
    unsafe {
        let bad = [0xff_u8, 0xfe];
        let bad_str = morrow_str {
            ptr: bad.as_ptr().cast(),
            len: bad.len(),
        };
        let sources = morrow_sources_new();
        assert_eq!(
            morrow_sources_add(sources, s("main"), bad_str),
            morrow_status::MORROW_ERR_UTF8
        );
        assert_eq!(
            morrow_sources_add(sources, bad_str, s("pub fn f() -> Int { 1 }")),
            morrow_status::MORROW_ERR_UTF8
        );
        assert_eq!(
            morrow_sources_add(sources, s(""), s("")),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_sources_add(sources, s("main"), s("")),
            morrow_status::MORROW_OK
        );
        assert_eq!(
            morrow_sources_add(sources, s("main"), s("")),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        morrow_sources_free(sources);

        let mut out = ptr::null_mut();
        assert_eq!(
            morrow_value_string(bad_str, &raw mut out),
            morrow_status::MORROW_ERR_UTF8
        );
        assert!(out.is_null());
        let map = morrow_value_map_new();
        assert_eq!(
            morrow_value_map_insert_str(map, bad_str, morrow_value_int(1)),
            morrow_status::MORROW_ERR_UTF8
        );
        assert_eq!(morrow_value_len(map), 0);
        morrow_value_free(map);
    }
}

// ---------------------------------------------------------------------------
// Compilation, diagnostics, bytecode
// ---------------------------------------------------------------------------

#[test]
fn compile_errors_produce_diagnostics_json() {
    unsafe {
        let sources = morrow_sources_new();
        assert_eq!(
            morrow_sources_add(
                sources,
                s("main"),
                s("pub fn main() -> Int {\n    true\n}\n")
            ),
            morrow_status::MORROW_OK
        );
        let mut program = ptr::null_mut();
        let mut diags = ptr::null_mut();
        let status = morrow_compile(sources, s("main"), &raw mut program, &raw mut diags);
        assert_eq!(status, morrow_status::MORROW_ERR_COMPILE);
        assert!(program.is_null());
        assert!(!diags.is_null());
        assert!(morrow_diagnostics_count(diags) >= 1);
        let json = view(morrow_diagnostics_json(diags));
        assert!(
            json.starts_with("{\"ok\":false,\"diagnostics\":["),
            "{json}"
        );
        assert!(json.contains("\"module\":\"main\""), "{json}");
        assert!(json.contains("\"line\":2"), "{json}");
        // The borrowed view stays stable across repeated queries.
        assert_eq!(
            morrow_diagnostics_json(diags).ptr,
            morrow_diagnostics_json(diags).ptr
        );
        morrow_diagnostics_free(diags);

        // `out_diags` is optional.
        let status = morrow_compile(sources, s("main"), &raw mut program, ptr::null_mut());
        assert_eq!(status, morrow_status::MORROW_ERR_COMPILE);
        morrow_sources_free(sources);
    }
}

#[test]
fn bytecode_roundtrip_and_bad_bytecode() {
    unsafe {
        let program = compile(
            &[("main", "pub fn main() -> Int {\n    6 * 7\n}\n")],
            "main",
        );
        assert!(morrow_program_logical_size(program) > 0);

        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_program_encode(program, &raw mut buf),
            morrow_status::MORROW_OK
        );
        let bytes = morrow_buffer_bytes(buf);
        assert!(bytes.len > 4);

        let mut reloaded = ptr::null_mut();
        assert_eq!(
            morrow_program_load(bytes.ptr, bytes.len, &raw mut reloaded),
            morrow_status::MORROW_OK
        );
        let truncated_len = bytes.len / 2;
        let mut bad = ptr::null_mut();
        assert_eq!(
            morrow_program_load(bytes.ptr, truncated_len, &raw mut bad),
            morrow_status::MORROW_ERR_BAD_BYTECODE
        );
        assert!(bad.is_null());
        morrow_buffer_free(buf);
        morrow_program_free(program);

        let linker = morrow_linker_new();
        let mut instance = ptr::null_mut();
        assert_eq!(
            morrow_linker_instantiate(linker, reloaded, &raw mut instance),
            morrow_status::MORROW_OK
        );
        // The instance keeps the program alive.
        morrow_program_free(reloaded);
        morrow_linker_free(linker);

        let vm = morrow_vm_new();
        let out = call(vm, instance, "main", &[], None);
        assert_eq!(out.status, morrow_status::MORROW_OK);
        let mut n = 0;
        assert_eq!(
            morrow_value_as_int(out.result, &raw mut n),
            morrow_status::MORROW_OK
        );
        assert_eq!(n, 42);
        assert!(out.stats.fuel_used > 0);
        assert!(out.trap.is_null());
        morrow_value_free(out.result);

        let missing = call(vm, instance, "nope", &[], None);
        assert_eq!(missing.status, morrow_status::MORROW_ERR_NOT_FOUND);
        assert!(missing.result.is_null() && missing.trap.is_null());

        morrow_vm_free(vm);
        morrow_instance_free(instance);
    }
}

// ---------------------------------------------------------------------------
// Host callbacks
// ---------------------------------------------------------------------------

const HOST_IFACE: &str = "\
pub extern fn lookup(key: String) -> Int
pub extern fn fail(msg: String) -> Int
pub extern fn burn(amount: Int) -> Int
";

const HOST_PLUGIN: &str = "\
import host

pub fn sum(a: String, b: String) -> Int {
    host.lookup(a) + host.lookup(b)
}

pub fn explode(msg: String) -> Int {
    host.fail(msg)
}

pub fn burn(amount: Int) -> Int {
    host.burn(amount)
}
";

struct HostState {
    calls: usize,
    drops: &'static AtomicUsize,
}

unsafe extern "C" fn lookup_cb(
    userdata: *mut c_void,
    _call: *mut morrow_call,
    args: *const *const morrow_value,
    argc: usize,
    out_result: *mut *mut morrow_value,
) -> u32 {
    unsafe {
        let state = &mut *userdata.cast::<HostState>();
        state.calls += 1;
        assert_eq!(argc, 1);
        let mut key = morrow_str::EMPTY;
        assert_eq!(
            morrow_value_as_str(*args, &raw mut key),
            morrow_status::MORROW_OK
        );
        let value = match view(key).as_str() {
            "a" => 10,
            "b" => 32,
            _ => 0,
        };
        *out_result = morrow_value_int(value);
        0
    }
}

unsafe extern "C" fn fail_cb(
    _userdata: *mut c_void,
    call: *mut morrow_call,
    args: *const *const morrow_value,
    _argc: usize,
    out_result: *mut *mut morrow_value,
) -> u32 {
    unsafe {
        let mut msg = morrow_str::EMPTY;
        assert_eq!(
            morrow_value_as_str(*args, &raw mut msg),
            morrow_status::MORROW_OK
        );
        morrow_call_set_error(call, msg);
        // A result produced alongside an error is freed by the library.
        *out_result = morrow_value_int(1);
        morrow_status::MORROW_ERR_INVALID_ARG as u32
    }
}

unsafe extern "C" fn burn_cb(
    _userdata: *mut c_void,
    call: *mut morrow_call,
    args: *const *const morrow_value,
    _argc: usize,
    out_result: *mut *mut morrow_value,
) -> u32 {
    unsafe {
        let mut amount = 0i64;
        assert_eq!(
            morrow_value_as_int(*args, &raw mut amount),
            morrow_status::MORROW_OK
        );
        let status = morrow_call_charge_fuel(call, u64::try_from(amount).unwrap());
        *out_result = morrow_value_int(i64::from(status == morrow_status::MORROW_OK));
        0
    }
}

unsafe extern "C" fn drop_state(userdata: *mut c_void) {
    let state = unsafe { Box::from_raw(userdata.cast::<HostState>()) };
    state.drops.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "C" fn count_drop(userdata: *mut c_void) {
    unsafe { &*userdata.cast::<AtomicUsize>() }.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn host_callbacks_userdata_fuel_and_errors() {
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    static OTHER_DROPS: AtomicUsize = AtomicUsize::new(0);
    unsafe {
        let program = compile(&[("host", HOST_IFACE), ("plugin", HOST_PLUGIN)], "plugin");
        let linker = morrow_linker_new();

        // Instantiating before every extern is bound fails with LINK.
        let mut instance = ptr::null_mut();
        assert_eq!(
            morrow_linker_instantiate(linker, program, &raw mut instance),
            morrow_status::MORROW_ERR_LINK
        );
        assert!(instance.is_null());

        let state = Box::into_raw(Box::new(HostState {
            calls: 0,
            drops: &DROPS,
        }));
        assert_eq!(
            morrow_linker_bind(
                linker,
                s("host.lookup"),
                Some(lookup_cb),
                state.cast(),
                Some(drop_state)
            ),
            morrow_status::MORROW_OK
        );
        let other = ptr::from_ref(&OTHER_DROPS).cast_mut().cast::<c_void>();
        assert_eq!(
            morrow_linker_bind(
                linker,
                s("host.fail"),
                Some(fail_cb),
                other,
                Some(count_drop)
            ),
            morrow_status::MORROW_OK
        );
        assert_eq!(
            morrow_linker_bind(linker, s("host.burn"), Some(burn_cb), ptr::null_mut(), None),
            morrow_status::MORROW_OK
        );
        // A duplicate binding fails and still releases its userdata immediately.
        assert_eq!(
            morrow_linker_bind(
                linker,
                s("host.fail"),
                Some(fail_cb),
                other,
                Some(count_drop)
            ),
            morrow_status::MORROW_ERR_LINK
        );
        assert_eq!(OTHER_DROPS.load(Ordering::SeqCst), 1);
        // So does a NULL callback.
        assert_eq!(
            morrow_linker_bind(linker, s("host.x"), None, other, Some(count_drop)),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(OTHER_DROPS.load(Ordering::SeqCst), 2);

        assert_eq!(
            morrow_linker_instantiate(linker, program, &raw mut instance),
            morrow_status::MORROW_OK
        );
        let mut second = ptr::null_mut();
        assert_eq!(
            morrow_linker_instantiate(linker, program, &raw mut second),
            morrow_status::MORROW_OK
        );
        morrow_program_free(program);

        let vm = morrow_vm_new();
        let a = string_value("a");
        let b = string_value("b");
        let out = call(vm, instance, "sum", &[a, b], Some(DEFAULT_LIMITS));
        assert_eq!(out.status, morrow_status::MORROW_OK);
        assert_eq!(canonical(out.result), "42");
        assert_eq!((*state).calls, 2);
        morrow_value_free(out.result);

        // Host error message propagates into the trap.
        let msg = string_value("disk on fire");
        let out = call(vm, instance, "explode", &[msg], Some(DEFAULT_LIMITS));
        assert_eq!(out.status, morrow_status::MORROW_ERR_TRAP);
        assert!(out.result.is_null());
        assert_eq!(
            morrow_trap_kind_get(out.trap),
            morrow_trap_kind::MORROW_TRAP_HOST_ERROR
        );
        assert_eq!(view(morrow_trap_message(out.trap)), "disk on fire");
        assert!(view(morrow_trap_json(out.trap)).contains("\"trap\":\"HostError\""));
        morrow_trap_free(out.trap);

        // Host fuel charging is metered: a small charge succeeds and costs exactly that.
        let small = morrow_value_int(5);
        let zero = morrow_value_int(0);
        let base = call(vm, instance, "burn", &[zero], Some(DEFAULT_LIMITS));
        let out = call(vm, instance, "burn", &[small], Some(DEFAULT_LIMITS));
        assert_eq!(out.status, morrow_status::MORROW_OK);
        assert_eq!(canonical(out.result), "1");
        assert_eq!(out.stats.fuel_used, base.stats.fuel_used + 5);
        morrow_value_free(base.result);
        morrow_value_free(out.result);

        // Charging more than the budget traps with OutOfFuel.
        let huge = morrow_value_int(1_000_000);
        let out = call(vm, instance, "burn", &[huge], Some(DEFAULT_LIMITS));
        assert_eq!(out.status, morrow_status::MORROW_ERR_TRAP);
        assert_eq!(
            morrow_trap_kind_get(out.trap),
            morrow_trap_kind::MORROW_TRAP_OUT_OF_FUEL
        );
        morrow_trap_free(out.trap);

        for v in [a, b, msg, small, zero, huge] {
            morrow_value_free(v);
        }

        // Userdata is dropped once, after the linker and both instances are gone.
        morrow_linker_free(linker);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        morrow_instance_free(instance);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        morrow_instance_free(second);
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        assert_eq!(OTHER_DROPS.load(Ordering::SeqCst), 3);
        morrow_vm_free(vm);
    }
}

unsafe extern "C" fn missing_result_cb(
    _userdata: *mut c_void,
    _call: *mut morrow_call,
    _args: *const *const morrow_value,
    _argc: usize,
    _out_result: *mut *mut morrow_value,
) -> u32 {
    0
}

unsafe extern "C" fn wrong_type_cb(
    _userdata: *mut c_void,
    _call: *mut morrow_call,
    _args: *const *const morrow_value,
    _argc: usize,
    out_result: *mut *mut morrow_value,
) -> u32 {
    unsafe { *out_result = morrow_value_bool(true) };
    0
}

#[test]
fn bad_callback_results_trap() {
    let iface = "pub extern fn get() -> Int\n";
    let plugin = "import h\n\npub fn main() -> Int {\n    h.get()\n}\n";
    unsafe {
        let program = compile(&[("h", iface), ("p", plugin)], "p");
        for (cb, kind) in [
            (
                missing_result_cb as unsafe extern "C" fn(_, _, _, _, _) -> _,
                morrow_trap_kind::MORROW_TRAP_HOST_ERROR,
            ),
            (
                wrong_type_cb,
                morrow_trap_kind::MORROW_TRAP_HOST_TYPE_MISMATCH,
            ),
        ] {
            let linker = morrow_linker_new();
            assert_eq!(
                morrow_linker_bind(linker, s("h.get"), Some(cb), ptr::null_mut(), None),
                morrow_status::MORROW_OK
            );
            let mut instance = ptr::null_mut();
            assert_eq!(
                morrow_linker_instantiate(linker, program, &raw mut instance),
                morrow_status::MORROW_OK
            );
            let vm = morrow_vm_new();
            let out = call(vm, instance, "main", &[], None);
            assert_eq!(out.status, morrow_status::MORROW_ERR_TRAP);
            assert_eq!(morrow_trap_kind_get(out.trap), kind);
            morrow_trap_free(out.trap);
            morrow_vm_free(vm);
            morrow_instance_free(instance);
            morrow_linker_free(linker);
        }
        morrow_program_free(program);
    }
}

// ---------------------------------------------------------------------------
// Re-entrancy
// ---------------------------------------------------------------------------

struct Reentry {
    vm: *mut morrow_vm,
    instance: *const morrow_instance,
    nested_status: Option<morrow_status>,
    other_vm_status: Option<morrow_status>,
}

unsafe extern "C" fn reenter_cb(
    userdata: *mut c_void,
    _call: *mut morrow_call,
    _args: *const *const morrow_value,
    _argc: usize,
    out_result: *mut *mut morrow_value,
) -> u32 {
    unsafe {
        let state = &mut *userdata.cast::<Reentry>();
        // Same VM: rejected.
        let nested = call(state.vm, state.instance, "leaf", &[], None);
        state.nested_status = Some(nested.status);
        assert!(nested.result.is_null() && nested.trap.is_null());
        // Freeing the running VM from inside its callback is ignored.
        morrow_vm_free(state.vm);
        // A different VM may run nested calls.
        let other = morrow_vm_new();
        let inner = call(other, state.instance, "leaf", &[], None);
        state.other_vm_status = Some(inner.status);
        morrow_value_free(inner.result);
        morrow_vm_free(other);
        *out_result = morrow_value_int(7);
        0
    }
}

#[test]
fn reentrant_vm_call_is_rejected() {
    let iface = "pub extern fn reenter() -> Int\n";
    let plugin = "import h\n\npub fn main() -> Int {\n    h.reenter()\n}\n\npub fn leaf() -> Int {\n    1\n}\n";
    unsafe {
        let program = compile(&[("h", iface), ("p", plugin)], "p");
        let vm = morrow_vm_new();
        let mut state = Reentry {
            vm,
            instance: ptr::null(),
            nested_status: None,
            other_vm_status: None,
        };
        let linker = morrow_linker_new();
        assert_eq!(
            morrow_linker_bind(
                linker,
                s("h.reenter"),
                Some(reenter_cb),
                (&raw mut state).cast(),
                None
            ),
            morrow_status::MORROW_OK
        );
        let mut instance = ptr::null_mut();
        assert_eq!(
            morrow_linker_instantiate(linker, program, &raw mut instance),
            morrow_status::MORROW_OK
        );
        state.instance = instance;

        let out = call(vm, instance, "main", &[], None);
        assert_eq!(out.status, morrow_status::MORROW_OK);
        assert_eq!(canonical(out.result), "7");
        morrow_value_free(out.result);
        assert_eq!(
            state.nested_status,
            Some(morrow_status::MORROW_ERR_REENTRANT)
        );
        assert_eq!(state.other_vm_status, Some(morrow_status::MORROW_OK));

        // The guard resets after the call, so the VM is usable again.
        let out = call(vm, instance, "leaf", &[], None);
        assert_eq!(out.status, morrow_status::MORROW_OK);
        morrow_value_free(out.result);

        morrow_vm_free(vm);
        morrow_instance_free(instance);
        morrow_linker_free(linker);
        morrow_program_free(program);
    }
}

// ---------------------------------------------------------------------------
// Traps
// ---------------------------------------------------------------------------

const LIMITS_SRC: &str = "\
pub fn spin(n: Int) -> Int {
    let mut i = 0
    while i < n {
        i += 1
    }
    i
}

pub fn grow(n: Int) -> List<Int> {
    let mut xs: List<Int> = []
    for i in 0..n {
        xs.push(i)
    }
    xs
}

pub fn overflow() -> Int {
    9223372036854775807 + 1
}
";

#[test]
fn traps_report_kind_message_json_and_stats() {
    unsafe {
        let program = compile(&[("main", LIMITS_SRC)], "main");
        let linker = morrow_linker_new();
        let mut instance = ptr::null_mut();
        assert_eq!(
            morrow_linker_instantiate(linker, program, &raw mut instance),
            morrow_status::MORROW_OK
        );
        let vm = morrow_vm_new();

        let n = morrow_value_int(1000);
        let ok = call(vm, instance, "spin", &[n], Some(DEFAULT_LIMITS));
        assert_eq!(ok.status, morrow_status::MORROW_OK);
        let fuel = ok.stats.fuel_used;
        morrow_value_free(ok.result);

        // Exact boundary: F succeeds, F - 1 traps with OutOfFuel.
        let exact = morrow_limits {
            fuel,
            ..DEFAULT_LIMITS
        };
        let again = call(vm, instance, "spin", &[n], Some(exact));
        assert_eq!(again.status, morrow_status::MORROW_OK);
        morrow_value_free(again.result);
        let short = morrow_limits {
            fuel: fuel - 1,
            ..DEFAULT_LIMITS
        };
        let trapped = call(vm, instance, "spin", &[n], Some(short));
        assert_eq!(trapped.status, morrow_status::MORROW_ERR_TRAP);
        assert!(trapped.result.is_null());
        assert_eq!(
            morrow_trap_kind_get(trapped.trap),
            morrow_trap_kind::MORROW_TRAP_OUT_OF_FUEL
        );
        assert_eq!(morrow_trap_stats(trapped.trap), trapped.stats);
        let json = view(morrow_trap_json(trapped.trap));
        assert!(json.contains("\"trap\":\"OutOfFuel\""), "{json}");
        assert!(json.contains("\"code\":1"), "{json}");
        assert!(json.contains("\"func\":\"spin\""), "{json}");
        assert_eq!(
            morrow_trap_json(trapped.trap).ptr,
            morrow_trap_json(trapped.trap).ptr
        );
        assert_ne!(morrow_trap_message(trapped.trap).len, 0);
        morrow_trap_free(trapped.trap);

        // OutOfMemory at M - 1.
        let count = morrow_value_int(100);
        let grown = call(vm, instance, "grow", &[count], Some(DEFAULT_LIMITS));
        assert_eq!(grown.status, morrow_status::MORROW_OK);
        assert_eq!(morrow_value_len(grown.result), 100);
        let mem = grown.stats.mem_peak;
        morrow_value_free(grown.result);
        let tight = morrow_limits {
            memory_bytes: mem - 1,
            ..DEFAULT_LIMITS
        };
        let oom = call(vm, instance, "grow", &[count], Some(tight));
        assert_eq!(oom.status, morrow_status::MORROW_ERR_TRAP);
        assert_eq!(
            morrow_trap_kind_get(oom.trap),
            morrow_trap_kind::MORROW_TRAP_OUT_OF_MEMORY
        );
        morrow_trap_free(oom.trap);

        let overflow = call(vm, instance, "overflow", &[], None);
        assert_eq!(
            morrow_trap_kind_get(overflow.trap),
            morrow_trap_kind::MORROW_TRAP_INTEGER_OVERFLOW
        );
        morrow_trap_free(overflow.trap);

        // Wrong argument count or type traps with HostTypeMismatch.
        let mismatch = call(vm, instance, "spin", &[], None);
        assert_eq!(
            morrow_trap_kind_get(mismatch.trap),
            morrow_trap_kind::MORROW_TRAP_HOST_TYPE_MISMATCH
        );
        morrow_trap_free(mismatch.trap);
        let text = string_value("nope");
        let mismatch = call(vm, instance, "spin", &[text], None);
        assert_eq!(
            morrow_trap_kind_get(mismatch.trap),
            morrow_trap_kind::MORROW_TRAP_HOST_TYPE_MISMATCH
        );
        morrow_trap_free(mismatch.trap);

        // Out-parameters are optional.
        assert_eq!(
            morrow_vm_call(
                vm,
                instance,
                s("overflow"),
                ptr::null(),
                0,
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut()
            ),
            morrow_status::MORROW_ERR_TRAP
        );

        for v in [n, count, text] {
            morrow_value_free(v);
        }
        morrow_vm_free(vm);
        morrow_instance_free(instance);
        morrow_linker_free(linker);
        morrow_program_free(program);
    }
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

const VALUES_SRC: &str = "\
pub record Point {
    x: Int,
    y: Float,
}

pub enum Shape {
    Circle(Float),
    Dot,
}

pub record Everything {
    unit: Unit,
    flag: Bool,
    count: Int,
    ratio: Float,
    name: String,
    tags: List<String>,
    scores: Map<String, Int>,
    ids: Map<Int, Bool>,
    origin: Point,
    shape: Shape,
    maybe: Option<Int>,
}

pub fn echo(e: Everything) -> Everything {
    e
}
";

#[test]
fn value_roundtrip_through_vm() {
    unsafe {
        let program = compile(&[("main", VALUES_SRC)], "main");
        let linker = morrow_linker_new();
        let mut instance = ptr::null_mut();
        assert_eq!(
            morrow_linker_instantiate(linker, program, &raw mut instance),
            morrow_status::MORROW_OK
        );

        let tags = morrow_value_list_new();
        assert_eq!(
            morrow_value_list_push(tags, string_value("x")),
            morrow_status::MORROW_OK
        );
        assert_eq!(
            morrow_value_list_push(tags, string_value("y")),
            morrow_status::MORROW_OK
        );

        let scores = morrow_value_map_new();
        assert_eq!(
            morrow_value_map_insert_str(scores, s("zed"), morrow_value_int(1)),
            morrow_status::MORROW_OK
        );
        assert_eq!(
            morrow_value_map_insert_str(scores, s("amy"), morrow_value_int(2)),
            morrow_status::MORROW_OK
        );
        // A later duplicate key overwrites.
        assert_eq!(
            morrow_value_map_insert_str(scores, s("zed"), morrow_value_int(3)),
            morrow_status::MORROW_OK
        );
        // Mixing key kinds is a type error (the value is still consumed).
        assert_eq!(
            morrow_value_map_insert_int(scores, 1, morrow_value_int(0)),
            morrow_status::MORROW_ERR_TYPE
        );

        let ids = morrow_value_map_new();
        for key in [9, -4, 2] {
            assert_eq!(
                morrow_value_map_insert_int(ids, key, morrow_value_bool(key > 0)),
                morrow_status::MORROW_OK
            );
        }

        let mut origin = ptr::null_mut();
        let point_fields = [morrow_value_int(3), float_value(-0.0)];
        assert_eq!(
            morrow_value_record_new(s("Point"), point_fields.as_ptr(), 2, &raw mut origin),
            morrow_status::MORROW_OK
        );
        let mut shape = ptr::null_mut();
        let circle = [float_value(1.5)];
        assert_eq!(
            morrow_value_variant_new(s("Shape"), s("Circle"), circle.as_ptr(), 1, &raw mut shape),
            morrow_status::MORROW_OK
        );
        let mut maybe = ptr::null_mut();
        let some = [morrow_value_int(5)];
        assert_eq!(
            morrow_value_variant_new(s("Option"), s("Some"), some.as_ptr(), 1, &raw mut maybe),
            morrow_status::MORROW_OK
        );

        let fields = [
            morrow_value_unit(),
            morrow_value_bool(true),
            morrow_value_int(-12),
            float_value(0.25),
            string_value("héllo \"q\""),
            tags,
            scores,
            ids,
            origin,
            shape,
            maybe,
        ];
        let mut everything = ptr::null_mut();
        assert_eq!(
            morrow_value_record_new(
                s("Everything"),
                fields.as_ptr(),
                fields.len(),
                &raw mut everything
            ),
            morrow_status::MORROW_OK
        );
        let expected = canonical(everything);
        assert_eq!(
            expected,
            "Everything((), true, -12, 0.25, \"héllo \\\"q\\\"\", [\"x\", \"y\"], \
             [\"amy\": 2, \"zed\": 3], [-4: false, 2: true, 9: true], Point(3, 0.0), \
             Shape::Circle(1.5), Some(5))"
        );

        let vm = morrow_vm_new();
        let out = call(vm, instance, "echo", &[everything], None);
        if out.status != morrow_status::MORROW_OK {
            panic!("echo trapped: {}", view(morrow_trap_json(out.trap)));
        }
        assert_eq!(canonical(out.result), expected);

        // Inspect the returned tree through borrowed accessors.
        let r = out.result;
        assert_eq!(
            morrow_value_kind_get(r),
            morrow_value_kind::MORROW_VAL_RECORD
        );
        assert_eq!(morrow_value_len(r), 11);
        let mut name = morrow_str::EMPTY;
        assert_eq!(
            morrow_value_type_name(r, &raw mut name),
            morrow_status::MORROW_OK
        );
        assert_eq!(view(name), "Everything");
        assert_eq!(
            morrow_value_variant_name(r, &raw mut name),
            morrow_status::MORROW_ERR_TYPE
        );

        let kinds = [
            morrow_value_kind::MORROW_VAL_UNIT,
            morrow_value_kind::MORROW_VAL_BOOL,
            morrow_value_kind::MORROW_VAL_INT,
            morrow_value_kind::MORROW_VAL_FLOAT,
            morrow_value_kind::MORROW_VAL_STRING,
            morrow_value_kind::MORROW_VAL_LIST,
            morrow_value_kind::MORROW_VAL_MAP,
            morrow_value_kind::MORROW_VAL_MAP,
            morrow_value_kind::MORROW_VAL_RECORD,
            morrow_value_kind::MORROW_VAL_VARIANT,
            morrow_value_kind::MORROW_VAL_VARIANT,
        ];
        for (i, kind) in kinds.iter().enumerate() {
            assert_eq!(morrow_value_kind_get(morrow_value_field_get(r, i)), *kind);
        }
        assert!(morrow_value_field_get(r, 11).is_null());

        let mut b = false;
        assert_eq!(
            morrow_value_as_bool(morrow_value_field_get(r, 1), &raw mut b),
            morrow_status::MORROW_OK
        );
        assert!(b);
        let mut n = 0;
        assert_eq!(
            morrow_value_as_int(morrow_value_field_get(r, 2), &raw mut n),
            morrow_status::MORROW_OK
        );
        assert_eq!(n, -12);
        assert_eq!(
            morrow_value_as_int(morrow_value_field_get(r, 1), &raw mut n),
            morrow_status::MORROW_ERR_TYPE
        );
        let mut f = 0.0;
        assert_eq!(
            morrow_value_as_float(morrow_value_field_get(r, 3), &raw mut f),
            morrow_status::MORROW_OK
        );
        assert!((f - 0.25).abs() < f64::EPSILON);
        let mut text = morrow_str::EMPTY;
        assert_eq!(
            morrow_value_as_str(morrow_value_field_get(r, 4), &raw mut text),
            morrow_status::MORROW_OK
        );
        assert_eq!(view(text), "héllo \"q\"");
        assert_eq!(
            morrow_value_len(morrow_value_field_get(r, 4)),
            "héllo \"q\"".len()
        );

        let list = morrow_value_field_get(r, 5);
        assert_eq!(morrow_value_len(list), 2);
        assert_eq!(
            morrow_value_as_str(morrow_value_list_get(list, 1), &raw mut text),
            morrow_status::MORROW_OK
        );
        assert_eq!(view(text), "y");
        assert!(morrow_value_list_get(list, 2).is_null());

        let map = morrow_value_field_get(r, 6);
        let mut key_kind = morrow_value_kind::MORROW_VAL_UNIT;
        let mut int_key = 99;
        let mut str_key = morrow_str::EMPTY;
        let mut entry = ptr::null();
        assert_eq!(
            morrow_value_map_entry(
                map,
                0,
                &raw mut key_kind,
                &raw mut int_key,
                &raw mut str_key,
                &raw mut entry
            ),
            morrow_status::MORROW_OK
        );
        assert_eq!(key_kind, morrow_value_kind::MORROW_VAL_STRING);
        assert_eq!(int_key, 0);
        assert_eq!(view(str_key), "amy");
        assert_eq!(canonical(entry), "2");
        assert_eq!(
            morrow_value_map_entry(
                map,
                2,
                &raw mut key_kind,
                ptr::null_mut(),
                ptr::null_mut(),
                &raw mut entry
            ),
            morrow_status::MORROW_ERR_NOT_FOUND
        );
        let int_map = morrow_value_field_get(r, 7);
        assert_eq!(
            morrow_value_map_entry(
                int_map,
                0,
                &raw mut key_kind,
                &raw mut int_key,
                &raw mut str_key,
                ptr::null_mut()
            ),
            morrow_status::MORROW_OK
        );
        assert_eq!(key_kind, morrow_value_kind::MORROW_VAL_INT);
        assert_eq!(int_key, -4);
        assert!(str_key.ptr.is_null());
        assert_eq!(
            morrow_value_map_entry(
                list,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut()
            ),
            morrow_status::MORROW_ERR_TYPE
        );

        let shape = morrow_value_field_get(r, 9);
        assert_eq!(
            morrow_value_variant_name(shape, &raw mut name),
            morrow_status::MORROW_OK
        );
        assert_eq!(view(name), "Circle");
        assert_eq!(
            morrow_value_type_name(shape, &raw mut name),
            morrow_status::MORROW_OK
        );
        assert_eq!(view(name), "Shape");

        morrow_value_free(out.result);
        morrow_value_free(everything);
        morrow_vm_free(vm);
        morrow_instance_free(instance);
        morrow_linker_free(linker);
        morrow_program_free(program);
    }
}

#[test]
fn value_constructors_validate_and_take_ownership() {
    unsafe {
        let mut out = ptr::null_mut();
        assert_eq!(
            morrow_value_float(f64::NAN, &raw mut out),
            morrow_status::MORROW_ERR_NON_FINITE
        );
        assert_eq!(
            morrow_value_float(f64::INFINITY, &raw mut out),
            morrow_status::MORROW_ERR_NON_FINITE
        );
        assert!(out.is_null());
        let neg_zero = float_value(-0.0);
        let mut f = 1.0;
        assert_eq!(
            morrow_value_as_float(neg_zero, &raw mut f),
            morrow_status::MORROW_OK
        );
        assert_eq!(f.to_bits(), 0.0f64.to_bits());
        morrow_value_free(neg_zero);

        // Pushing onto a non-list fails with TYPE and still consumes the element.
        let not_list = morrow_value_int(1);
        assert_eq!(
            morrow_value_list_push(not_list, morrow_value_int(2)),
            morrow_status::MORROW_ERR_TYPE
        );
        // Pushing a list into itself is rejected without freeing it.
        let list = morrow_value_list_new();
        assert_eq!(
            morrow_value_list_push(list, list),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_value_kind_get(list),
            morrow_value_kind::MORROW_VAL_LIST
        );
        morrow_value_free(list);
        assert_eq!(
            morrow_value_map_insert_int(not_list, 1, morrow_value_int(2)),
            morrow_status::MORROW_ERR_TYPE
        );
        morrow_value_free(not_list);

        // A NULL field: the other fields are consumed, nothing is produced.
        let with_null = [morrow_value_int(1), ptr::null_mut()];
        assert_eq!(
            morrow_value_record_new(s("main.P"), with_null.as_ptr(), 2, &raw mut out),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert!(out.is_null());
        // The same handle twice is freed once.
        let dup = morrow_value_int(1);
        let twice = [dup, dup];
        assert_eq!(
            morrow_value_variant_new(s("main.E"), s("V"), twice.as_ptr(), 2, &raw mut out),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        // Invalid names still consume the fields.
        let fields = [string_value("x")];
        assert_eq!(
            morrow_value_record_new(s(""), fields.as_ptr(), 1, &raw mut out),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        let fields = [string_value("x")];
        assert_eq!(
            morrow_value_variant_new(s("main.E"), s(""), fields.as_ptr(), 1, &raw mut out),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        let fields = [string_value("x")];
        assert_eq!(
            morrow_value_record_new(s("main.P"), fields.as_ptr(), 1, ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        // NULL field array with a non-zero count is rejected.
        assert_eq!(
            morrow_value_record_new(s("main.P"), ptr::null(), 3, &raw mut out),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        // Zero fields with a NULL array is fine.
        assert_eq!(
            morrow_value_variant_new(s("main.E"), s("V"), ptr::null(), 0, &raw mut out),
            morrow_status::MORROW_OK
        );
        assert_eq!(canonical(out), "main.E::V");
        assert_eq!(morrow_value_len(out), 0);
        morrow_value_free(out);

        let unit = morrow_value_unit();
        let mut text = morrow_str::EMPTY;
        assert_eq!(
            morrow_value_as_str(unit, &raw mut text),
            morrow_status::MORROW_ERR_TYPE
        );
        assert_eq!(
            morrow_value_type_name(unit, &raw mut text),
            morrow_status::MORROW_ERR_TYPE
        );
        assert_eq!(canonical(unit), "()");
        morrow_value_free(unit);

        let empty_map = morrow_value_map_new();
        assert_eq!(canonical(empty_map), "[:]");
        morrow_value_free(empty_map);
        let empty_str = string_value("");
        assert_eq!(morrow_value_len(empty_str), 0);
        assert_eq!(canonical(empty_str), "\"\"");
        morrow_value_free(empty_str);
    }
}

// ---------------------------------------------------------------------------
// Capability manifests
// ---------------------------------------------------------------------------

const SCHEMA_IFACE: &str = "\
pub extern fn lookup(key: String) -> Int
pub extern fn log(msg: String) -> Unit
pub extern fn unused() -> Bool
";

const SCHEMA_PLUGIN: &str = "\
import host

pub record Point {
    x: Int,
    label: String,
}

pub enum Shape {
    Circle(Float),
    Dot,
}

fn helper(key: String) -> Int {
    host.log(key)
    host.lookup(key)
}

pub fn total(key: String) -> Int {
    helper(key) + 1
}

pub fn pure(p: Point, tags: List<String>) -> Option<Int> {
    Some(p.x)
}
";

unsafe fn buffer_text(buf: *mut morrow_buffer) -> String {
    unsafe {
        let bytes = morrow_buffer_bytes(buf);
        let text =
            String::from_utf8(core::slice::from_raw_parts(bytes.ptr, bytes.len).to_vec()).unwrap();
        morrow_buffer_free(buf);
        text
    }
}

#[test]
fn schema_and_reaches_json() {
    unsafe {
        let program = compile(
            &[("host", SCHEMA_IFACE), ("plugin", SCHEMA_PLUGIN)],
            "plugin",
        );

        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_program_encode(program, &raw mut buf),
            morrow_status::MORROW_OK
        );
        let bytes = morrow_buffer_bytes(buf);
        let digest = morrow::sha256::sha256_hex(core::slice::from_raw_parts(bytes.ptr, bytes.len));
        morrow_buffer_free(buf);

        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_program_schema_json(program, &raw mut buf),
            morrow_status::MORROW_OK
        );
        let json = buffer_text(buf);
        let expected = format!(
            "{{\"consts\":[],\"exports\":[\
{{\"may_call\":[],\"name\":\"pure\",\"params\":[\"Point\",\"List<String>\"],\"returns\":\"Option<Int>\"}},\
{{\"may_call\":[\"host.log\",\"host.lookup\"],\"name\":\"total\",\"params\":[\"String\"],\"returns\":\"Int\"}}],\
\"externs\":[\
{{\"name\":\"host.log\",\"params\":[\"String\"],\"returns\":\"Unit\"}},\
{{\"name\":\"host.lookup\",\"params\":[\"String\"],\"returns\":\"Int\"}},\
{{\"name\":\"host.unused\",\"params\":[],\"returns\":\"Bool\"}}],\
\"program_sha256\":\"{digest}\",\"schema_version\":1,\
\"types\":[\
{{\"fields\":[{{\"name\":\"x\",\"type\":\"Int\"}},{{\"name\":\"label\",\"type\":\"String\"}}],\"kind\":\"record\",\"name\":\"Point\"}},\
{{\"kind\":\"enum\",\"name\":\"Shape\",\"variants\":[{{\"name\":\"Circle\",\"payload\":[\"Float\"]}},{{\"name\":\"Dot\",\"payload\":[]}}]}}]}}"
        );
        assert_eq!(json, expected);

        // The manifest is deterministic and survives a bytecode roundtrip.
        let mut again = ptr::null_mut();
        assert_eq!(
            morrow_program_schema_json(program, &raw mut again),
            morrow_status::MORROW_OK
        );
        assert_eq!(buffer_text(again), json);

        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_program_reaches_json(program, s("total"), &raw mut buf),
            morrow_status::MORROW_OK
        );
        assert_eq!(buffer_text(buf), "[\"host.log\",\"host.lookup\"]");
        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_program_reaches_json(program, s("pure"), &raw mut buf),
            morrow_status::MORROW_OK
        );
        assert_eq!(buffer_text(buf), "[]");

        // Private functions and unknown names are not exports.
        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_program_reaches_json(program, s("helper"), &raw mut buf),
            morrow_status::MORROW_ERR_NOT_FOUND
        );
        assert!(buf.is_null());
        assert_eq!(
            morrow_program_reaches_json(program, s("nope"), &raw mut buf),
            morrow_status::MORROW_ERR_NOT_FOUND
        );

        // NULL handling.
        assert_eq!(
            morrow_program_schema_json(ptr::null(), &raw mut buf),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_program_schema_json(program, ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_program_reaches_json(ptr::null(), s("total"), &raw mut buf),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_program_reaches_json(program, s("total"), ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        let bad = [0xff_u8];
        assert_eq!(
            morrow_program_reaches_json(
                program,
                morrow_str {
                    ptr: bad.as_ptr().cast(),
                    len: 1
                },
                &raw mut buf
            ),
            morrow_status::MORROW_ERR_UTF8
        );
        morrow_program_free(program);
    }
}

// ---------------------------------------------------------------------------
// Stepped runs and deferred host calls
// ---------------------------------------------------------------------------

struct StepOutcome {
    status: morrow_status,
    kind: morrow_step_kind,
    result: *mut morrow_value,
    trap: *mut morrow_trap,
    stats: morrow_stats,
}

unsafe fn step(vm: *mut morrow_vm, slice_fuel: u64) -> StepOutcome {
    let mut out = StepOutcome {
        status: morrow_status::MORROW_OK,
        kind: morrow_step_kind::MORROW_STEP_YIELDED,
        result: ptr::null_mut(),
        trap: ptr::null_mut(),
        stats: morrow_stats::default(),
    };
    out.status = unsafe {
        morrow_vm_resume(
            vm,
            slice_fuel,
            &raw mut out.kind,
            &raw mut out.result,
            &raw mut out.trap,
            &raw mut out.stats,
        )
    };
    out
}

unsafe fn start(
    vm: *mut morrow_vm,
    instance: *const morrow_instance,
    export: &str,
    args: &[*const morrow_value],
    limits: Option<morrow_limits>,
) -> (morrow_status, *mut morrow_trap) {
    let limits_ptr = limits.as_ref().map_or(ptr::null(), ptr::from_ref);
    let mut trap = ptr::null_mut();
    let status = unsafe {
        morrow_vm_start(
            vm,
            instance,
            s(export),
            args.as_ptr(),
            args.len(),
            limits_ptr,
            &raw mut trap,
        )
    };
    (status, trap)
}

/// Resume until the run is done, traps, or reaches a host call; returns the final step and
/// how many slices it took.
unsafe fn drive(vm: *mut morrow_vm, slice_fuel: u64) -> (StepOutcome, usize) {
    let mut slices = 0;
    loop {
        slices += 1;
        let out = unsafe { step(vm, slice_fuel) };
        if out.status != morrow_status::MORROW_OK
            || out.kind != morrow_step_kind::MORROW_STEP_YIELDED
        {
            return (out, slices);
        }
    }
}

unsafe fn pending(vm: *const morrow_vm) -> (String, Vec<String>) {
    unsafe {
        let mut name = morrow_str::EMPTY;
        let mut args: *const *const morrow_value = ptr::null();
        let mut argc = 0usize;
        assert_eq!(
            morrow_vm_pending_call(vm, &raw mut name, &raw mut args, &raw mut argc),
            morrow_status::MORROW_OK
        );
        let args = (0..argc).map(|i| canonical(*args.add(i))).collect();
        (view(name), args)
    }
}

unsafe fn instantiate(
    linker: *const morrow_linker,
    program: *const morrow_program,
) -> *mut morrow_instance {
    let mut instance = ptr::null_mut();
    assert_eq!(
        unsafe { morrow_linker_instantiate(linker, program, &raw mut instance) },
        morrow_status::MORROW_OK
    );
    instance
}

#[test]
fn stepped_runs_match_blocking_calls() {
    unsafe {
        let program = compile(&[("main", LIMITS_SRC)], "main");
        let linker = morrow_linker_new();
        let instance = instantiate(linker, program);
        let vm = morrow_vm_new();

        for (export, n) in [("spin", 500), ("grow", 40)] {
            let arg = morrow_value_int(n);
            let blocking = call(vm, instance, export, &[arg], Some(DEFAULT_LIMITS));
            assert_eq!(blocking.status, morrow_status::MORROW_OK);
            let expected = canonical(blocking.result);
            morrow_value_free(blocking.result);

            for slice in [0, 1, 7, 100, u64::MAX] {
                let (status, trap) = start(vm, instance, export, &[arg], Some(DEFAULT_LIMITS));
                assert_eq!(status, morrow_status::MORROW_OK);
                assert!(trap.is_null());
                let (out, slices) = drive(vm, slice);
                assert_eq!(out.status, morrow_status::MORROW_OK);
                assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_DONE);
                assert_eq!(canonical(out.result), expected);
                assert_eq!(out.stats, blocking.stats, "{export} slice {slice}");
                if slice <= 7 {
                    assert!(slices > 10, "{export} slice {slice} took {slices} slices");
                }
                if slice == u64::MAX {
                    assert_eq!(slices, 1);
                }
                morrow_value_free(out.result);
            }
            morrow_value_free(arg);
        }

        // A trap mid-run reports the same kind and stats as a blocking call.
        let limits = morrow_limits {
            fuel: 300,
            ..DEFAULT_LIMITS
        };
        let arg = morrow_value_int(10_000);
        let blocking = call(vm, instance, "spin", &[arg], Some(limits));
        assert_eq!(blocking.status, morrow_status::MORROW_ERR_TRAP);
        let (status, _) = start(vm, instance, "spin", &[arg], Some(limits));
        assert_eq!(status, morrow_status::MORROW_OK);
        let (out, _) = drive(vm, 13);
        assert_eq!(out.status, morrow_status::MORROW_ERR_TRAP);
        assert!(out.result.is_null());
        assert_eq!(
            morrow_trap_kind_get(out.trap),
            morrow_trap_kind::MORROW_TRAP_OUT_OF_FUEL
        );
        assert_eq!(out.stats, blocking.stats);
        assert_eq!(morrow_trap_stats(out.trap), blocking.stats);
        morrow_trap_free(out.trap);
        morrow_trap_free(blocking.trap);
        morrow_value_free(arg);

        // A run that ended cannot be resumed.
        let out = step(vm, 10);
        assert_eq!(out.status, morrow_status::MORROW_ERR_INVALID_ARG);

        // Starting with no fuel at all traps immediately and leaves no run behind.
        let arg = morrow_value_int(1);
        let (status, trap) = start(
            vm,
            instance,
            "spin",
            &[arg],
            Some(morrow_limits {
                fuel: 0,
                ..DEFAULT_LIMITS
            }),
        );
        assert_eq!(status, morrow_status::MORROW_ERR_TRAP);
        assert_eq!(
            morrow_trap_kind_get(trap),
            morrow_trap_kind::MORROW_TRAP_OUT_OF_FUEL
        );
        morrow_trap_free(trap);
        assert_eq!(step(vm, 10).status, morrow_status::MORROW_ERR_INVALID_ARG);
        // The trap out-parameter is optional.
        let status = morrow_vm_start(
            vm,
            instance,
            s("spin"),
            [arg.cast_const()].as_ptr(),
            1,
            ptr::from_ref(&DEFAULT_LIMITS),
            ptr::null_mut(),
        );
        assert_eq!(status, morrow_status::MORROW_OK);
        morrow_vm_cancel(vm);

        // Unknown exports.
        let (status, trap) = start(vm, instance, "nope", &[], None);
        assert_eq!(status, morrow_status::MORROW_ERR_NOT_FOUND);
        assert!(trap.is_null());
        morrow_value_free(arg);

        morrow_vm_free(vm);
        morrow_instance_free(instance);
        morrow_linker_free(linker);
        morrow_program_free(program);
    }
}

#[test]
fn linker_defer_rules() {
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    unsafe {
        let linker = morrow_linker_new();
        assert_eq!(
            morrow_linker_defer(linker, s("host.lookup")),
            morrow_status::MORROW_OK
        );
        assert_eq!(
            morrow_linker_defer(linker, s("host.lookup")),
            morrow_status::MORROW_ERR_LINK
        );
        // Binding a deferred name fails and still releases the userdata.
        let counter = ptr::from_ref(&DROPS).cast_mut().cast::<c_void>();
        assert_eq!(
            morrow_linker_bind(
                linker,
                s("host.lookup"),
                Some(lookup_cb),
                counter,
                Some(count_drop)
            ),
            morrow_status::MORROW_ERR_LINK
        );
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        assert_eq!(
            morrow_linker_bind(linker, s("host.fail"), Some(fail_cb), ptr::null_mut(), None),
            morrow_status::MORROW_OK
        );
        assert_eq!(
            morrow_linker_defer(linker, s("host.fail")),
            morrow_status::MORROW_ERR_LINK
        );
        assert_eq!(
            morrow_linker_defer(linker, s("")),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_linker_defer(ptr::null_mut(), s("x")),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        let bad = [0xff_u8];
        assert_eq!(
            morrow_linker_defer(
                linker,
                morrow_str {
                    ptr: bad.as_ptr().cast(),
                    len: 1
                }
            ),
            morrow_status::MORROW_ERR_UTF8
        );

        // `host.burn` is still missing.
        let program = compile(&[("host", HOST_IFACE), ("plugin", HOST_PLUGIN)], "plugin");
        let mut instance = ptr::null_mut();
        assert_eq!(
            morrow_linker_instantiate(linker, program, &raw mut instance),
            morrow_status::MORROW_ERR_LINK
        );
        assert_eq!(
            morrow_linker_defer(linker, s("host.burn")),
            morrow_status::MORROW_OK
        );
        let instance = instantiate(linker, program);

        // A blocking call that reaches a deferred extern traps with HostError.
        let vm = morrow_vm_new();
        let a = string_value("a");
        let out = call(vm, instance, "sum", &[a, a], None);
        assert_eq!(out.status, morrow_status::MORROW_ERR_TRAP);
        assert_eq!(
            morrow_trap_kind_get(out.trap),
            morrow_trap_kind::MORROW_TRAP_HOST_ERROR
        );
        morrow_trap_free(out.trap);
        // Callback-bound externs keep working in the same instance.
        let out = call(vm, instance, "explode", &[a], None);
        assert_eq!(view(morrow_trap_message(out.trap)), "a");
        morrow_trap_free(out.trap);

        morrow_value_free(a);
        morrow_vm_free(vm);
        morrow_instance_free(instance);
        morrow_linker_free(linker);
        morrow_program_free(program);
    }
}

#[test]
fn deferred_host_calls_match_callbacks() {
    unsafe {
        let program = compile(&[("host", HOST_IFACE), ("plugin", HOST_PLUGIN)], "plugin");

        // Reference: synchronous callbacks.
        let sync_linker = morrow_linker_new();
        let state = Box::into_raw(Box::new(HostState {
            calls: 0,
            drops: Box::leak(Box::new(AtomicUsize::new(0))),
        }));
        morrow_linker_bind(
            sync_linker,
            s("host.lookup"),
            Some(lookup_cb),
            state.cast(),
            Some(drop_state),
        );
        morrow_linker_bind(
            sync_linker,
            s("host.fail"),
            Some(fail_cb),
            ptr::null_mut(),
            None,
        );
        morrow_linker_bind(
            sync_linker,
            s("host.burn"),
            Some(burn_cb),
            ptr::null_mut(),
            None,
        );
        let sync_instance = instantiate(sync_linker, program);

        // Deferred: no callbacks at all.
        let linker = morrow_linker_new();
        for name in ["host.lookup", "host.fail", "host.burn"] {
            assert_eq!(
                morrow_linker_defer(linker, s(name)),
                morrow_status::MORROW_OK
            );
        }
        let instance = instantiate(linker, program);
        morrow_linker_free(linker);
        morrow_program_free(program);

        let vm = morrow_vm_new();
        let a = string_value("a");
        let b = string_value("b");
        let blocking = call(vm, sync_instance, "sum", &[a, b], Some(DEFAULT_LIMITS));
        assert_eq!(blocking.status, morrow_status::MORROW_OK);

        let (status, _) = start(vm, instance, "sum", &[a, b], Some(DEFAULT_LIMITS));
        assert_eq!(status, morrow_status::MORROW_OK);
        // The run keeps the instance alive on its own.
        morrow_instance_free(instance);

        // Nothing is pending yet.
        assert_eq!(
            morrow_vm_pending_call(vm, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        // A second run or a blocking call on a busy VM is rejected.
        let (status, _) = start(vm, sync_instance, "sum", &[a, b], None);
        assert_eq!(status, morrow_status::MORROW_ERR_REENTRANT);
        let busy = call(vm, sync_instance, "sum", &[a, b], None);
        assert_eq!(busy.status, morrow_status::MORROW_ERR_REENTRANT);

        let mut answers = 0;
        let out = loop {
            let (out, _) = drive(vm, 3);
            if out.kind != morrow_step_kind::MORROW_STEP_HOST_CALL {
                break out;
            }
            assert_eq!(out.status, morrow_status::MORROW_OK);
            let (name, args) = pending(vm);
            assert_eq!(name, "host.lookup");
            let reply = match args.as_slice() {
                [arg] if arg == "\"a\"" => 10,
                [arg] if arg == "\"b\"" => 32,
                other => panic!("unexpected args {other:?}"),
            };
            // Resuming before answering is rejected and leaves the request in place.
            assert_eq!(step(vm, 1).status, morrow_status::MORROW_ERR_INVALID_ARG);
            assert_eq!(pending(vm).0, "host.lookup");
            assert_eq!(
                morrow_vm_provide(vm, morrow_value_int(reply), 0),
                morrow_status::MORROW_OK
            );
            // The request is gone once answered; a second reply is rejected (and freed).
            assert_eq!(
                morrow_vm_pending_call(vm, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()),
                morrow_status::MORROW_ERR_INVALID_ARG
            );
            assert_eq!(
                morrow_vm_provide(vm, morrow_value_int(0), 0),
                morrow_status::MORROW_ERR_INVALID_ARG
            );
            answers += 1;
        };
        assert_eq!(answers, 2);
        assert_eq!(out.status, morrow_status::MORROW_OK);
        assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_DONE);
        assert_eq!(canonical(out.result), "42");
        assert_eq!(out.stats, blocking.stats);
        morrow_value_free(out.result);
        morrow_value_free(blocking.result);

        // Host fuel passed to `provide` matches `morrow_call_charge_fuel` exactly.
        let five = morrow_value_int(5);
        let blocking = call(vm, sync_instance, "burn", &[five], Some(DEFAULT_LIMITS));
        assert_eq!(blocking.status, morrow_status::MORROW_OK);
        let mut instance = ptr::null_mut();
        let linker = morrow_linker_new();
        for name in ["host.lookup", "host.fail", "host.burn"] {
            morrow_linker_defer(linker, s(name));
        }
        let program = compile(&[("host", HOST_IFACE), ("plugin", HOST_PLUGIN)], "plugin");
        assert_eq!(
            morrow_linker_instantiate(linker, program, &raw mut instance),
            morrow_status::MORROW_OK
        );
        let (status, _) = start(vm, instance, "burn", &[five], Some(DEFAULT_LIMITS));
        assert_eq!(status, morrow_status::MORROW_OK);
        let (out, _) = drive(vm, u64::MAX);
        assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_HOST_CALL);
        assert_eq!(pending(vm), ("host.burn".to_owned(), vec!["5".to_owned()]));
        assert_eq!(
            morrow_vm_provide(vm, morrow_value_int(1), 5),
            morrow_status::MORROW_OK
        );
        let (out, _) = drive(vm, u64::MAX);
        assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_DONE);
        assert_eq!(canonical(out.result), "1");
        assert_eq!(out.stats, blocking.stats);
        morrow_value_free(out.result);
        morrow_value_free(blocking.result);

        // Too much host fuel traps; the trap is reported by `provide` and the next resume.
        let (status, _) = start(vm, instance, "burn", &[five], Some(DEFAULT_LIMITS));
        assert_eq!(status, morrow_status::MORROW_OK);
        assert_eq!(
            drive(vm, u64::MAX).0.kind,
            morrow_step_kind::MORROW_STEP_HOST_CALL
        );
        assert_eq!(
            morrow_vm_provide(vm, morrow_value_int(1), 1_000_000),
            morrow_status::MORROW_ERR_TRAP
        );
        let out = step(vm, 1);
        assert_eq!(out.status, morrow_status::MORROW_ERR_TRAP);
        assert_eq!(
            morrow_trap_kind_get(out.trap),
            morrow_trap_kind::MORROW_TRAP_OUT_OF_FUEL
        );
        assert_eq!(out.stats, morrow_trap_stats(out.trap));
        morrow_trap_free(out.trap);
        assert_eq!(step(vm, 1).status, morrow_status::MORROW_ERR_INVALID_ARG);

        // A reply of the wrong type traps with HostTypeMismatch.
        start(vm, instance, "burn", &[five], None);
        drive(vm, u64::MAX);
        assert_eq!(
            morrow_vm_provide(vm, morrow_value_bool(true), 0),
            morrow_status::MORROW_ERR_TRAP
        );
        let out = step(vm, 1);
        assert_eq!(
            morrow_trap_kind_get(out.trap),
            morrow_trap_kind::MORROW_TRAP_HOST_TYPE_MISMATCH
        );
        morrow_trap_free(out.trap);

        // `provide_error` fails the run with the host's message.
        start(vm, instance, "burn", &[five], None);
        drive(vm, u64::MAX);
        let bad = [0xff_u8];
        assert_eq!(
            morrow_vm_provide_error(
                vm,
                morrow_str {
                    ptr: bad.as_ptr().cast(),
                    len: 1
                }
            ),
            morrow_status::MORROW_ERR_UTF8
        );
        assert_eq!(pending(vm).0, "host.burn");
        assert_eq!(
            morrow_vm_provide_error(vm, s("disk on fire")),
            morrow_status::MORROW_ERR_TRAP
        );
        let out = step(vm, 1);
        assert_eq!(out.status, morrow_status::MORROW_ERR_TRAP);
        assert_eq!(
            morrow_trap_kind_get(out.trap),
            morrow_trap_kind::MORROW_TRAP_HOST_ERROR
        );
        assert_eq!(view(morrow_trap_message(out.trap)), "disk on fire");
        morrow_trap_free(out.trap);
        assert_eq!(
            morrow_vm_provide_error(vm, s("late")),
            morrow_status::MORROW_ERR_INVALID_ARG
        );

        // A stored trap is discarded by a new start.
        start(vm, instance, "burn", &[five], None);
        drive(vm, u64::MAX);
        morrow_vm_provide_error(vm, s("x"));
        let (status, _) = start(vm, instance, "burn", &[five], None);
        assert_eq!(status, morrow_status::MORROW_OK);
        assert_eq!(
            drive(vm, u64::MAX).0.kind,
            morrow_step_kind::MORROW_STEP_HOST_CALL
        );

        // Cancel drops the pending call and the run; the VM is reusable afterwards.
        morrow_vm_cancel(vm);
        assert_eq!(
            morrow_vm_pending_call(vm, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(step(vm, 1).status, morrow_status::MORROW_ERR_INVALID_ARG);
        assert_eq!(
            morrow_vm_provide(vm, morrow_value_int(1), 0),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        morrow_vm_cancel(vm);
        morrow_vm_cancel(ptr::null_mut());
        let out = call(vm, sync_instance, "burn", &[five], None);
        assert_eq!(out.status, morrow_status::MORROW_OK);
        morrow_value_free(out.result);

        // Freeing a VM mid-run releases everything.
        start(vm, instance, "burn", &[five], None);
        drive(vm, u64::MAX);
        morrow_vm_free(vm);

        for v in [a, b, five] {
            morrow_value_free(v);
        }
        morrow_instance_free(instance);
        morrow_instance_free(sync_instance);
        morrow_linker_free(linker);
        morrow_linker_free(sync_linker);
        morrow_program_free(program);
    }
}

#[test]
fn stepped_null_arguments() {
    unsafe {
        let mut kind = morrow_step_kind::MORROW_STEP_DONE;
        assert_eq!(
            morrow_vm_start(
                ptr::null_mut(),
                ptr::null(),
                s("main"),
                ptr::null(),
                0,
                ptr::null(),
                ptr::null_mut()
            ),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_vm_resume(
                ptr::null_mut(),
                1,
                &raw mut kind,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut()
            ),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_vm_pending_call(
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut()
            ),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        // `provide` frees its reply even when the VM is NULL.
        assert_eq!(
            morrow_vm_provide(ptr::null_mut(), string_value("leak?"), 0),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_vm_provide_error(ptr::null_mut(), s("x")),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        let vm = morrow_vm_new();
        assert_eq!(
            morrow_vm_provide(vm, ptr::null_mut(), 0),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        // `out_kind` is required.
        assert_eq!(
            morrow_vm_resume(
                vm,
                1,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut()
            ),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        let program = compile(&[("main", LIMITS_SRC)], "main");
        let linker = morrow_linker_new();
        let instance = instantiate(linker, program);
        assert_eq!(
            morrow_vm_start(
                vm,
                instance,
                s("spin"),
                ptr::null(),
                1,
                ptr::null(),
                ptr::null_mut()
            ),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        morrow_vm_free(vm);
        morrow_instance_free(instance);
        morrow_linker_free(linker);
        morrow_program_free(program);
    }
}

struct StepReentry {
    vm: *mut morrow_vm,
    instance: *const morrow_instance,
    statuses: Vec<morrow_status>,
}

unsafe extern "C" fn step_reenter_cb(
    userdata: *mut c_void,
    _call: *mut morrow_call,
    _args: *const *const morrow_value,
    _argc: usize,
    out_result: *mut *mut morrow_value,
) -> u32 {
    unsafe {
        let state = &mut *userdata.cast::<StepReentry>();
        let (status, _) = start(state.vm, state.instance, "leaf", &[], None);
        state.statuses.push(status);
        state.statuses.push(step(state.vm, 1).status);
        state.statuses.push(morrow_vm_pending_call(
            state.vm,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        ));
        state
            .statuses
            .push(morrow_vm_provide(state.vm, morrow_value_int(1), 0));
        state
            .statuses
            .push(morrow_vm_provide_error(state.vm, s("no")));
        // Ignored while the run is executing this callback.
        morrow_vm_cancel(state.vm);
        morrow_vm_free(state.vm);
        *out_result = morrow_value_int(7);
        0
    }
}

#[test]
fn callbacks_inside_stepped_runs() {
    let iface = "pub extern fn reenter() -> Int\npub extern fn later() -> Int\n";
    let plugin = "import h\n\npub fn main() -> Int {\n    h.reenter() + h.later()\n}\n\npub fn leaf() -> Int {\n    1\n}\n";
    unsafe {
        let program = compile(&[("h", iface), ("p", plugin)], "p");
        let vm = morrow_vm_new();
        let mut state = StepReentry {
            vm,
            instance: ptr::null(),
            statuses: Vec::new(),
        };
        let linker = morrow_linker_new();
        morrow_linker_bind(
            linker,
            s("h.reenter"),
            Some(step_reenter_cb),
            (&raw mut state).cast(),
            None,
        );
        morrow_linker_defer(linker, s("h.later"));
        let instance = instantiate(linker, program);
        state.instance = instance;

        let (status, _) = start(vm, instance, "main", &[], None);
        assert_eq!(status, morrow_status::MORROW_OK);
        let (out, _) = drive(vm, u64::MAX);
        assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_HOST_CALL);
        assert_eq!(state.statuses, vec![morrow_status::MORROW_ERR_REENTRANT; 5]);
        assert_eq!(pending(vm), ("h.later".to_owned(), vec![]));
        assert_eq!(
            morrow_vm_provide(vm, morrow_value_int(35), 0),
            morrow_status::MORROW_OK
        );
        let (out, _) = drive(vm, u64::MAX);
        assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_DONE);
        assert_eq!(canonical(out.result), "42");
        morrow_value_free(out.result);

        morrow_vm_free(vm);
        morrow_instance_free(instance);
        morrow_linker_free(linker);
        morrow_program_free(program);
    }
}

const DIFF_HOST: &str = "\
pub record Req { url: String }
pub extern fn log(msg: String) -> Unit
pub extern fn fetch(req: Req) -> Int
";

#[test]
fn reach_diff_json_reports_widening() {
    unsafe {
        let v1 = compile(
            &[
                (
                    "app",
                    "import host\npub fn main() -> Int { host.log(\"a\")\n 1 }\n",
                ),
                ("host", DIFF_HOST),
            ],
            "app",
        );
        let v2 = compile(
            &[
                (
                    "app",
                    "import host\npub fn main() -> Int { host.log(\"a\")\n host.fetch(host.Req(url: \"x\")) }\n",
                ),
                ("host", DIFF_HOST),
            ],
            "app",
        );

        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_program_reach_diff_json(v1, v1, &raw mut buf),
            morrow_status::MORROW_OK
        );
        let json = buffer_text(buf);
        assert!(
            json.starts_with("{\"schema_version\":1,\"widened\":false,\"changed\":false,"),
            "{json}"
        );

        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_program_reach_diff_json(v1, v2, &raw mut buf),
            morrow_status::MORROW_OK
        );
        let json = buffer_text(buf);
        assert!(json.contains("\"widened\":true,\"changed\":true"), "{json}");
        assert!(
            json.contains("\"added_edges\":[{\"export\":\"main\",\"extern\":\"host.fetch\"}]"),
            "{json}"
        );

        // Narrowing is a change but not a widening.
        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_program_reach_diff_json(v2, v1, &raw mut buf),
            morrow_status::MORROW_OK
        );
        let json = buffer_text(buf);
        assert!(
            json.contains("\"widened\":false,\"changed\":true"),
            "{json}"
        );
        assert!(
            json.contains("\"removed_edges\":[{\"export\":\"main\",\"extern\":\"host.fetch\"}]")
        );

        let mut buf = ptr::null_mut();
        assert_eq!(
            morrow_program_reach_diff_json(ptr::null(), v1, &raw mut buf),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert!(buf.is_null());
        assert_eq!(
            morrow_program_reach_diff_json(v1, v2, ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        morrow_program_free(v1);
        morrow_program_free(v2);
    }
}

// ---------------------------------------------------------------------------
// Execution checkpoints
// ---------------------------------------------------------------------------

/// Snapshot `vm` into an owned byte vector.
unsafe fn snapshot(vm: *const morrow_vm) -> Vec<u8> {
    unsafe {
        let mut buffer = ptr::null_mut();
        assert_eq!(
            morrow_vm_snapshot(vm, &raw mut buffer),
            morrow_status::MORROW_OK
        );
        let view = morrow_buffer_bytes(buffer);
        let bytes = core::slice::from_raw_parts(view.ptr, view.len).to_vec();
        morrow_buffer_free(buffer);
        bytes
    }
}

unsafe fn restore(
    vm: *mut morrow_vm,
    instance: *const morrow_instance,
    bytes: &[u8],
    max_limits: Option<morrow_limits>,
) -> (morrow_status, morrow_step_kind) {
    let limits_ptr = max_limits.as_ref().map_or(ptr::null(), ptr::from_ref);
    let mut kind = morrow_step_kind::MORROW_STEP_DONE;
    let status = unsafe {
        morrow_vm_restore(
            vm,
            instance,
            bytes.as_ptr(),
            bytes.len(),
            limits_ptr,
            &raw mut kind,
        )
    };
    (status, kind)
}

#[test]
fn checkpoint_round_trips_a_yielded_run_into_a_new_vm() {
    unsafe {
        let program = compile(&[("main", LIMITS_SRC)], "main");
        let linker = morrow_linker_new();
        let instance = instantiate(linker, program);
        let arg = morrow_value_int(40);
        let vm = morrow_vm_new();
        let blocking = call(vm, instance, "grow", &[arg], Some(DEFAULT_LIMITS));
        assert_eq!(blocking.status, morrow_status::MORROW_OK);

        // Idle VMs have nothing to freeze.
        let mut buffer = ptr::null_mut();
        assert_eq!(
            morrow_vm_snapshot(vm, &raw mut buffer),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert!(buffer.is_null());
        assert_eq!(
            morrow_vm_snapshot(vm, ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );

        let (status, _) = start(vm, instance, "grow", &[arg], Some(DEFAULT_LIMITS));
        assert_eq!(status, morrow_status::MORROW_OK);
        for _ in 0..5 {
            let out = step(vm, 13);
            assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_YIELDED);
        }
        let bytes = snapshot(vm);
        assert_eq!(&bytes[..4], b"MRCK");
        morrow_vm_free(vm);

        // Thaw into a fresh VM, using an instance from a separate link of the same program.
        let linker2 = morrow_linker_new();
        let instance2 = instantiate(linker2, program);
        morrow_instance_free(instance);
        let vm2 = morrow_vm_new();
        let (status, kind) = restore(vm2, instance2, &bytes, None);
        assert_eq!(status, morrow_status::MORROW_OK);
        assert_eq!(kind, morrow_step_kind::MORROW_STEP_YIELDED);
        assert_eq!(morrow_last_error().len, 0);
        // A second restore into the now busy VM is rejected.
        let (status, _) = restore(vm2, instance2, &bytes, None);
        assert_eq!(status, morrow_status::MORROW_ERR_REENTRANT);
        // Re-freezing the restored run reproduces the same bytes.
        assert_eq!(snapshot(vm2), bytes);

        let (out, _) = drive(vm2, 13);
        assert_eq!(out.status, morrow_status::MORROW_OK);
        assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_DONE);
        assert_eq!(canonical(out.result), canonical(blocking.result));
        assert_eq!(out.stats, blocking.stats);
        morrow_value_free(out.result);
        morrow_value_free(blocking.result);
        morrow_value_free(arg);
        morrow_vm_free(vm2);
        morrow_instance_free(instance2);
        morrow_linker_free(linker);
        morrow_linker_free(linker2);
        morrow_program_free(program);
    }
}

#[test]
fn verify_contract_json_checks_structure() {
    unsafe {
        let reference = compile(
            &[
                (
                    "app",
                    "import host\npub fn main(r: host.Req) -> Int { host.log(\"a\")\n host.fetch(r) }\n",
                ),
                ("host", DIFF_HOST),
            ],
            "app",
        );
        let contract =
            morrow::ContractManifest::from_program((*reference).program(), Some("host")).to_json();
        morrow_program_free(reference);

        let verify = |program: *const morrow_program, contract: &str| {
            let mut buf = ptr::null_mut();
            assert_eq!(
                morrow_program_verify_contract_report_json(
                    program,
                    contract.as_ptr().cast(),
                    contract.len(),
                    &raw mut buf
                ),
                morrow_status::MORROW_OK
            );
            buffer_text(buf)
        };

        // A plugin whose interface copy declares only a subset of the externs is accepted.
        let subset = compile(
            &[
                (
                    "app",
                    "import host\npub fn main(r: host.Req) -> Int { 1 }\n",
                ),
                (
                    "host",
                    "pub record Req { url: String }\npub extern fn log(msg: String) -> Unit\n",
                ),
            ],
            "app",
        );
        assert_eq!(verify(subset, &contract), "{\"ok\":true,\"errors\":[]}");

        // A structural record change is rejected for both the export and the extern.
        let changed = compile(
            &[
                (
                    "app",
                    "import host\npub fn main(r: host.Req) -> Int { host.fetch(r) }\n",
                ),
                (
                    "host",
                    &DIFF_HOST.replace("{ url: String }", "{ url: Int }"),
                ),
            ],
            "app",
        );
        assert_eq!(
            verify(changed, &contract),
            "{\"ok\":false,\"errors\":[\
             \"type `host.Req` of export `main` is `record { url: Int }`, but the contract expects `record { url: String }`\",\
             \"type `host.Req` of extern `host.fetch` is `record { url: Int }`, but the contract expects `record { url: String }`\"]}"
        );

        // Malformed contracts are reported, not trapped.
        assert!(verify(subset, "{").starts_with("{\"ok\":false,\"errors\":[\"invalid contract:"));
        assert!(verify(subset, "").starts_with("{\"ok\":false,\"errors\":[\"invalid contract:"));

        let mut buf = ptr::null_mut();
        let bad = [0xff_u8];
        assert_eq!(
            morrow_program_verify_contract_report_json(
                subset,
                bad.as_ptr().cast(),
                1,
                &raw mut buf
            ),
            morrow_status::MORROW_ERR_UTF8
        );
        assert!(buf.is_null());
        assert_eq!(
            morrow_program_verify_contract_report_json(subset, ptr::null(), 4, &raw mut buf),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_program_verify_contract_report_json(ptr::null(), ptr::null(), 0, &raw mut buf),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_program_verify_contract_report_json(subset, ptr::null(), 0, ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        morrow_program_free(subset);
        morrow_program_free(changed);
    }
}

#[test]
fn checkpoint_carries_a_pending_host_call_across_vms() {
    unsafe {
        let program = compile(&[("host", HOST_IFACE), ("plugin", HOST_PLUGIN)], "plugin");
        let sync_linker = morrow_linker_new();
        let state = Box::into_raw(Box::new(HostState {
            calls: 0,
            drops: Box::leak(Box::new(AtomicUsize::new(0))),
        }));
        morrow_linker_bind(
            sync_linker,
            s("host.lookup"),
            Some(lookup_cb),
            state.cast(),
            Some(drop_state),
        );
        morrow_linker_bind(
            sync_linker,
            s("host.fail"),
            Some(fail_cb),
            ptr::null_mut(),
            None,
        );
        morrow_linker_bind(
            sync_linker,
            s("host.burn"),
            Some(burn_cb),
            ptr::null_mut(),
            None,
        );
        let sync_instance = instantiate(sync_linker, program);
        let linker = morrow_linker_new();
        for name in ["host.lookup", "host.fail", "host.burn"] {
            morrow_linker_defer(linker, s(name));
        }
        let instance = instantiate(linker, program);

        let vm = morrow_vm_new();
        let a = string_value("a");
        let b = string_value("b");
        let blocking = call(vm, sync_instance, "sum", &[a, b], Some(DEFAULT_LIMITS));
        assert_eq!(blocking.status, morrow_status::MORROW_OK);

        let (status, _) = start(vm, instance, "sum", &[a, b], Some(DEFAULT_LIMITS));
        assert_eq!(status, morrow_status::MORROW_OK);
        let (out, _) = drive(vm, 2);
        assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_HOST_CALL);
        let bytes = snapshot(vm);
        // The original keeps working; abandon it as a crashed process would.
        morrow_vm_cancel(vm);

        let vm2 = morrow_vm_new();
        let (status, kind) = restore(vm2, instance, &bytes, Some(DEFAULT_LIMITS));
        assert_eq!(status, morrow_status::MORROW_OK);
        assert_eq!(kind, morrow_step_kind::MORROW_STEP_HOST_CALL);
        let (name, args) = pending(vm2);
        assert_eq!(name, "host.lookup");
        assert_eq!(args, ["\"a\""]);
        // Resuming before answering the restored request is rejected.
        assert_eq!(step(vm2, 1).status, morrow_status::MORROW_ERR_INVALID_ARG);
        assert_eq!(
            morrow_vm_provide(vm2, morrow_value_int(10), 0),
            morrow_status::MORROW_OK
        );
        let (out, _) = drive(vm2, 2);
        assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_HOST_CALL);
        assert_eq!(pending(vm2).1, ["\"b\""]);
        assert_eq!(
            morrow_vm_provide(vm2, morrow_value_int(32), 0),
            morrow_status::MORROW_OK
        );
        let (out, _) = drive(vm2, 2);
        assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_DONE);
        assert_eq!(canonical(out.result), "42");
        assert_eq!(out.stats, blocking.stats);

        morrow_value_free(out.result);
        morrow_value_free(blocking.result);
        morrow_value_free(a);
        morrow_value_free(b);
        morrow_vm_free(vm);
        morrow_vm_free(vm2);
        morrow_instance_free(instance);
        morrow_instance_free(sync_instance);
        morrow_linker_free(linker);
        morrow_linker_free(sync_linker);
        morrow_program_free(program);
    }
}

#[test]
fn corrupted_or_over_limit_checkpoints_return_err_checkpoint() {
    unsafe {
        let program = compile(&[("main", LIMITS_SRC)], "main");
        let linker = morrow_linker_new();
        let instance = instantiate(linker, program);
        let arg = morrow_value_int(30);
        let vm = morrow_vm_new();
        let (status, _) = start(vm, instance, "grow", &[arg], Some(DEFAULT_LIMITS));
        assert_eq!(status, morrow_status::MORROW_OK);
        assert_eq!(step(vm, 50).kind, morrow_step_kind::MORROW_STEP_YIELDED);
        let good = snapshot(vm);
        morrow_vm_cancel(vm);

        let reject = |bytes: &[u8], limits: Option<morrow_limits>| {
            let (status, _) = restore(vm, instance, bytes, limits);
            assert_eq!(status, morrow_status::MORROW_ERR_CHECKPOINT);
            let message = view(morrow_last_error());
            // The VM stays idle: nothing to freeze, nothing pending.
            let mut buffer = ptr::null_mut();
            assert_eq!(
                morrow_vm_snapshot(vm, &raw mut buffer),
                morrow_status::MORROW_ERR_INVALID_ARG
            );
            message
        };

        let mut flipped = good.clone();
        flipped[20] ^= 0x04; // inside the program digest
        let message = reject(&flipped, None);
        assert!(message.contains("different program"), "{message}");
        assert!(reject(&good[..good.len() - 3], None).contains("declares"));
        assert!(reject(b"not a checkpoint", None).contains("not an MRCK"));
        assert!(reject(&[], None).contains("not an MRCK"));
        let stingy = morrow_limits {
            fuel: 10,
            ..DEFAULT_LIMITS
        };
        assert!(reject(&good, Some(stingy)).contains("fuel limit"));

        // A checkpoint of another program is refused.
        let other = compile(&[("main", "pub fn grow(n: Int) -> Int { n }")], "main");
        let other_instance = instantiate(linker, other);
        let (status, _) = restore(vm, other_instance, &good, None);
        assert_eq!(status, morrow_status::MORROW_ERR_CHECKPOINT);

        // NULL pointers are argument errors, not checkpoint errors.
        let mut kind = morrow_step_kind::MORROW_STEP_DONE;
        assert_eq!(
            morrow_vm_restore(vm, instance, ptr::null(), 4, ptr::null(), &raw mut kind),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_vm_restore(
                vm,
                ptr::null(),
                good.as_ptr(),
                good.len(),
                ptr::null(),
                &raw mut kind
            ),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_vm_restore(
                vm,
                instance,
                good.as_ptr(),
                good.len(),
                ptr::null(),
                ptr::null_mut()
            ),
            morrow_status::MORROW_ERR_INVALID_ARG
        );

        // The genuine checkpoint still restores afterwards.
        let (status, kind) = restore(vm, instance, &good, None);
        assert_eq!(status, morrow_status::MORROW_OK);
        assert_eq!(kind, morrow_step_kind::MORROW_STEP_YIELDED);
        let (out, _) = drive(vm, u64::MAX);
        assert_eq!(out.kind, morrow_step_kind::MORROW_STEP_DONE);
        morrow_value_free(out.result);

        morrow_value_free(arg);
        morrow_vm_free(vm);
        morrow_instance_free(instance);
        morrow_instance_free(other_instance);
        morrow_linker_free(linker);
        morrow_program_free(program);
        morrow_program_free(other);
    }
}
