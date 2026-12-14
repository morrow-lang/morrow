//! Strict configuration entry points (`morrow_config_*`), called as a C host would.

#![cfg(feature = "config")]
#![allow(
    unsafe_code,
    clippy::undocumented_unsafe_blocks,
    clippy::missing_const_for_fn,
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::similar_names
)]

use core::ptr;

use morrow_ffi::*;

const SOURCE: &str = r#"
type Port = Int where 0 < self && self < 65536
pub record Web {
    port: Port = 8080,
    host: String = "localhost",
    tags: List<String> = [],
}
pub pure fn main(web: Web) -> Web { web }
pub pure fn checked(port: Port) -> Result<Int, String> {
    if port == 1 { Err("port one is reserved") } else { Ok(port) }
}
pub pure fn spin(n: Int) -> Int {
    let mut i = 0
    while i < n {
        i += 1
    }
    i
}
pub extern fn load() -> Int
pub fn impure() -> Int { load() }
"#;

fn s(text: &str) -> morrow_str {
    morrow_str::borrow(text)
}

unsafe fn view(text: morrow_str) -> String {
    if text.len == 0 {
        return String::new();
    }
    let bytes = unsafe { core::slice::from_raw_parts(text.ptr.cast::<u8>(), text.len) };
    String::from_utf8(bytes.to_vec()).unwrap()
}

unsafe fn take(buf: *mut morrow_buffer) -> String {
    assert!(!buf.is_null());
    let bytes = unsafe { morrow_buffer_bytes(buf) };
    let text = unsafe { core::slice::from_raw_parts(bytes.ptr, bytes.len) };
    let text = String::from_utf8(text.to_vec()).unwrap();
    unsafe { morrow_buffer_free(buf) };
    text
}

unsafe fn compile(source: &str) -> *mut morrow_config {
    unsafe {
        let sources = morrow_sources_new();
        assert_eq!(
            morrow_sources_add(sources, s("app"), s(source)),
            morrow_status::MORROW_OK
        );
        let mut config = ptr::null_mut();
        let mut diags = ptr::null_mut();
        let status = morrow_config_compile(sources, s("app"), &raw mut config, &raw mut diags);
        morrow_sources_free(sources);
        assert_eq!(status, morrow_status::MORROW_OK);
        assert!(diags.is_null());
        config
    }
}

fn layer<'a>(name: &'a str, json: &'a str) -> morrow_config_layer {
    morrow_config_layer {
        name: s(name),
        json: s(json),
    }
}

/// Evaluate `export`, returning the status, the text (or error report), and the stats.
unsafe fn evaluate(
    config: *const morrow_config,
    export: &str,
    layers: &[morrow_config_layer],
    flags: u32,
    limits: Option<morrow_limits>,
    format: u32,
) -> (morrow_status, String, morrow_stats) {
    let mut text = ptr::null_mut();
    let mut error = ptr::null_mut();
    let mut stats = morrow_stats::default();
    let limits_ptr = limits.as_ref().map_or(ptr::null(), ptr::from_ref);
    let status = unsafe {
        morrow_config_evaluate(
            config,
            s(export),
            layers.as_ptr(),
            layers.len(),
            flags,
            limits_ptr,
            format,
            &raw mut text,
            ptr::null_mut(),
            &raw mut stats,
            ptr::null_mut(),
            &raw mut error,
        )
    };
    let out = if status == morrow_status::MORROW_OK {
        assert!(error.is_null());
        unsafe { take(text) }
    } else {
        assert!(text.is_null());
        if error.is_null() {
            String::new()
        } else {
            unsafe { take(error) }
        }
    };
    (status, out, stats)
}

#[test]
fn layers_merge_over_source_defaults() {
    unsafe {
        let config = compile(SOURCE);
        let layers = [
            layer("base.json", r#"{"web":{"port":443,"tags":["a"]}}"#),
            layer("local.json", r#"{"web":{"host":"example.org"}}"#),
        ];
        let (status, text, stats) = evaluate(config, "main", &layers, 0, None, 0);
        assert_eq!(status, morrow_status::MORROW_OK, "{text}");
        assert_eq!(
            text,
            "{\"port\":443,\"host\":\"example.org\",\"tags\":[\"a\"]}\n"
        );
        assert!(stats.fuel_used > 0);

        let empty = [layer("empty", r#"{"web":{}}"#)];
        let (status, text, _) = evaluate(config, "main", &empty, 0, None, 3);
        assert_eq!(status, morrow_status::MORROW_OK, "{text}");
        assert!(text.contains("port = 8080"), "{text}");

        // The value handle matches the text.
        let mut value = ptr::null_mut();
        let status = morrow_config_evaluate(
            config,
            s("main"),
            layers.as_ptr(),
            layers.len(),
            0,
            ptr::null(),
            0,
            ptr::null_mut(),
            &raw mut value,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        assert_eq!(status, morrow_status::MORROW_OK);
        assert_eq!(
            morrow_value_kind_get(value),
            morrow_value_kind::MORROW_VAL_RECORD
        );
        let mut port = 0;
        assert_eq!(
            morrow_value_as_int(morrow_value_field_get(value, 0), &raw mut port),
            morrow_status::MORROW_OK
        );
        assert_eq!(port, 443);
        morrow_value_free(value);
        morrow_config_free(config);
    }
}

#[test]
fn composition_errors_carry_kind_path_and_layers() {
    unsafe {
        let config = compile(SOURCE);
        let many: Vec<_> = (0..65).map(|_| layer("layer", "{}")).collect();
        let (status, report, _) = evaluate(config, "main", &many, 0, None, 0);
        assert_eq!(status, morrow_status::MORROW_ERR_CONFIG);
        assert!(report.contains(r#""kind":"limit""#));
        let conflicting = [
            layer("base", r#"{"web":{"port":443}}"#),
            layer("local", r#"{"web":{"port":444}}"#),
        ];
        let (status, _, _) = evaluate(config, "main", &conflicting, 0, None, 0);
        assert_eq!(
            status,
            morrow_status::MORROW_OK,
            "later layers win by default"
        );

        let (status, report, _) = evaluate(
            config,
            "main",
            &conflicting,
            MORROW_CONFIG_DENY_CONFLICTS,
            None,
            0,
        );
        assert_eq!(status, morrow_status::MORROW_ERR_CONFIG);
        assert!(report.starts_with(r#"{"kind":"conflict","#), "{report}");
        assert!(report.contains(r#""path":"web.port""#), "{report}");
        assert!(report.contains(r#""layer":"local""#), "{report}");
        assert!(report.contains(r#""previous_layer":"base""#), "{report}");
        assert!(view(morrow_last_error()).contains("web.port"));

        for (json, kind) in [
            (r#"{"web":{"prot":1}}"#, "unknown_field"),
            (r#"{"web":{"port":0}}"#, "out_of_range"),
            (r#"{"web":{"port":"80"}}"#, "invalid_value"),
            (r#"{"web":"#, "invalid_document"),
        ] {
            let (status, report, _) = evaluate(config, "main", &[layer("x", json)], 0, None, 0);
            assert_eq!(status, morrow_status::MORROW_ERR_CONFIG, "{json}");
            assert!(
                report.starts_with(&format!(r#"{{"kind":"{kind}","#)),
                "{json}: {report}"
            );
        }
        morrow_config_free(config);
    }
}

#[test]
fn evaluation_errors_map_to_statuses() {
    unsafe {
        let config = compile(SOURCE);
        let (status, report, _) = evaluate(config, "missing", &[], 0, None, 0);
        assert_eq!(status, morrow_status::MORROW_ERR_NOT_FOUND);
        assert_eq!(report, "");
        assert!(view(morrow_last_error()).contains("missing"));

        let (status, report, _) = evaluate(
            config,
            "checked",
            &[layer("x", r#"{"port":1}"#)],
            0,
            None,
            0,
        );
        assert_eq!(status, morrow_status::MORROW_ERR_CONFIG);
        assert!(
            report.starts_with(r#"{"kind":"domain","message":"port one is reserved""#),
            "{report}"
        );

        let (status, report, _) = evaluate(config, "main", &[], 0, None, 0);
        assert_eq!(status, morrow_status::MORROW_ERR_CONFIG);
        assert!(report.contains(r#""kind":"missing_value","#), "{report}");

        let (status, report, _) = evaluate(config, "impure", &[], 0, None, 0);
        assert_eq!(status, morrow_status::MORROW_ERR_CONFIG);
        assert!(report.contains(r#""kind":"impure_export""#), "{report}");

        let (status, _, _) = evaluate(config, "main", &[], 2, None, 0);
        assert_eq!(status, morrow_status::MORROW_ERR_INVALID_ARG);
        let (status, _, _) = evaluate(config, "main", &[], 0, None, 9);
        assert_eq!(status, morrow_status::MORROW_ERR_INVALID_ARG);

        // Limits bound the export's run and report a trap handle.
        let tight = morrow_limits {
            fuel: 50,
            memory_bytes: 1 << 20,
            call_depth: 64,
        };
        let spin = [layer("x", r#"{"n":1000}"#)];
        let mut trap = ptr::null_mut();
        let mut stats = morrow_stats::default();
        let status = morrow_config_evaluate(
            config,
            s("spin"),
            spin.as_ptr(),
            spin.len(),
            0,
            &raw const tight,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut stats,
            &raw mut trap,
            ptr::null_mut(),
        );
        assert_eq!(status, morrow_status::MORROW_ERR_TRAP);
        assert_eq!(
            morrow_trap_kind_get(trap),
            morrow_trap_kind::MORROW_TRAP_OUT_OF_FUEL
        );
        assert!(stats.fuel_used > 0);
        morrow_trap_free(trap);
        let (status, text, _) = evaluate(config, "spin", &spin, 0, None, 0);
        assert_eq!(status, morrow_status::MORROW_OK, "default limits suffice");
        assert_eq!(text, "1000\n");
        morrow_config_free(config);
    }
}

#[test]
fn explain_schema_and_program_share_the_compilation() {
    unsafe {
        let config = compile(SOURCE);
        let layers = [
            layer("base", r#"{"web":{"port":443}}"#),
            layer("local", r#"{"web":{"port":444}}"#),
        ];
        let mut json = ptr::null_mut();
        let status = morrow_config_explain_json(
            config,
            s("main"),
            layers.as_ptr(),
            layers.len(),
            0,
            s("web.port"),
            &raw mut json,
            ptr::null_mut(),
        );
        assert_eq!(status, morrow_status::MORROW_OK);
        let explanation = take(json);
        assert!(
            explanation.starts_with(r#"{"format":"morrow-config-explanation","version":1"#),
            "{explanation}"
        );
        for needle in [r#""kind":"default""#, r#""source":"local","value":444"#] {
            assert!(explanation.contains(needle), "{explanation}");
        }

        let mut error = ptr::null_mut();
        let mut json = ptr::null_mut();
        let status = morrow_config_explain_json(
            config,
            s("main"),
            layers.as_ptr(),
            layers.len(),
            MORROW_CONFIG_DENY_CONFLICTS,
            s("web.port"),
            &raw mut json,
            &raw mut error,
        );
        assert_eq!(status, morrow_status::MORROW_ERR_CONFIG);
        assert!(json.is_null());
        assert!(take(error).contains(r#""kind":"conflict""#));

        let mut schema = ptr::null_mut();
        assert_eq!(
            morrow_config_input_schema_json(config, s("main"), &raw mut schema),
            morrow_status::MORROW_OK
        );
        let schema = take(schema);
        assert!(
            schema.contains("2020-12") && schema.contains("8080"),
            "{schema}"
        );
        let mut missing = ptr::null_mut();
        assert_eq!(
            morrow_config_input_schema_json(config, s("nope"), &raw mut missing),
            morrow_status::MORROW_ERR_NOT_FOUND
        );
        assert!(missing.is_null());

        // The shared program outlives its configuration handle.
        let mut program = ptr::null_mut();
        assert_eq!(
            morrow_config_program(config, &raw mut program),
            morrow_status::MORROW_OK
        );
        morrow_config_free(config);
        let mut manifest = ptr::null_mut();
        assert_eq!(
            morrow_program_schema_json(program, &raw mut manifest),
            morrow_status::MORROW_OK
        );
        assert!(take(manifest).contains(r#""name":"main""#));
        morrow_program_free(program);
    }
}

#[test]
fn compile_errors_and_null_handles_are_reported() {
    unsafe {
        let sources = morrow_sources_new();
        morrow_sources_add(
            sources,
            s("app"),
            s("pub pure fn main(x: Int) -> Int { y }"),
        );
        let mut config = ptr::null_mut();
        let mut diags = ptr::null_mut();
        assert_eq!(
            morrow_config_compile(sources, s("app"), &raw mut config, &raw mut diags),
            morrow_status::MORROW_ERR_COMPILE
        );
        assert!(config.is_null());
        assert!(morrow_diagnostics_count(diags) > 0);
        assert!(view(morrow_diagnostics_json(diags)).contains("app"));
        morrow_diagnostics_free(diags);
        morrow_sources_free(sources);

        let (status, _, _) = evaluate(ptr::null(), "main", &[], 0, None, 0);
        assert_eq!(status, morrow_status::MORROW_ERR_INVALID_ARG);
        let bad = [morrow_config_layer {
            name: s("x"),
            json: morrow_str {
                ptr: ptr::null(),
                len: 3,
            },
        }];
        let config = compile(SOURCE);
        let (status, _, _) = evaluate(config, "main", &bad, 0, None, 0);
        assert_eq!(status, morrow_status::MORROW_ERR_INVALID_ARG);
        morrow_config_free(ptr::null_mut());
        morrow_config_free(config);
    }
}

#[test]
fn shared_configuration_fixture_matches_the_reference_host() {
    unsafe {
        let config = compile(include_str!("../../../conformance/config/settings.mr"));
        let base = layer(
            "base.json",
            include_str!("../../../conformance/config/base.json"),
        );
        let local = layer(
            "local.json",
            include_str!("../../../conformance/config/local.json"),
        );
        let (status, text, _) = evaluate(config, "main", &[base, local], 0, None, 0);
        assert_eq!(status, morrow_status::MORROW_OK);
        assert_eq!(
            text.trim_end(),
            include_str!("../../../conformance/config/expected.json").trim_end()
        );
        morrow_config_free(config);
    }
}
