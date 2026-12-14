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

unsafe fn session_eval(
    session: *mut morrow_config_session,
    export: &str,
    layers: &[morrow_config_layer],
    flags: u32,
    limits: Option<morrow_limits>,
    format: u32,
) -> (morrow_status, String, morrow_stats, bool) {
    let mut text = ptr::null_mut();
    let mut error = ptr::null_mut();
    let mut stats = morrow_stats::default();
    let mut hit = false;
    let limits_ptr = limits.as_ref().map_or(ptr::null(), ptr::from_ref);
    let status = unsafe {
        morrow_config_session_evaluate(
            session,
            s(export),
            layers.as_ptr(),
            layers.len(),
            flags,
            limits_ptr,
            format,
            &raw mut text,
            ptr::null_mut(),
            &raw mut stats,
            &raw mut hit,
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
    (status, out, stats, hit)
}

unsafe fn session_stats(session: *const morrow_config_session) -> morrow_config_cache_stats {
    let mut stats = morrow_config_cache_stats::default();
    assert_eq!(
        unsafe { morrow_config_session_stats(session, &raw mut stats) },
        morrow_status::MORROW_OK
    );
    stats
}

#[test]
fn session_caches_pure_layers_with_exact_limits_and_deterministic_stats() {
    assert_eq!(size_of::<morrow_config_cache_stats>(), 56);
    assert_eq!(align_of::<morrow_config_cache_stats>(), 8);
    assert_eq!(MORROW_CONFIG_SESSION_DEFAULT_BYTES, 16 << 20);

    unsafe {
        let config = compile(SOURCE);
        let mut session = ptr::null_mut();
        assert_eq!(
            morrow_config_session_new(
                config,
                8,
                MORROW_CONFIG_SESSION_DEFAULT_BYTES,
                &raw mut session
            ),
            morrow_status::MORROW_OK
        );
        // The session outlives the config handle.
        morrow_config_free(config);

        let layers = [
            layer("base.json", r#"{"web":{"port":443}}"#),
            layer("local.json", r#"{"web":{"host":"example.org"}}"#),
        ];
        let base_limits = morrow_limits {
            fuel: 100_000,
            memory_bytes: 1 << 20,
            call_depth: 64,
        };
        let (st1, text1, stats1, hit1) =
            session_eval(session, "main", &layers, 0, Some(base_limits), 0);
        assert_eq!(st1, morrow_status::MORROW_OK, "{text1}");
        assert!(!hit1);
        assert!(stats1.fuel_used > 0);

        // Identical layers and limits hit the cache with identical deterministic run stats,
        // even when formatted differently (YAML vs JSON).
        let (st2, text2, stats2, hit2) =
            session_eval(session, "main", &layers, 0, Some(base_limits), 2);
        assert_eq!(st2, morrow_status::MORROW_OK, "{text2}");
        assert!(hit2);
        assert_eq!(stats2, stats1);
        assert!(text2.contains("port: 443"), "{text2}");

        // Every limit field participates in the cache key.
        for varied in [
            morrow_limits {
                fuel: base_limits.fuel + 1,
                ..base_limits
            },
            morrow_limits {
                memory_bytes: base_limits.memory_bytes / 2,
                ..base_limits
            },
            morrow_limits {
                call_depth: 32,
                ..base_limits
            },
        ] {
            let (st, _, stats, hit) = session_eval(session, "main", &layers, 0, Some(varied), 0);
            assert_eq!(st, morrow_status::MORROW_OK);
            assert!(!hit);
            assert_eq!(stats, stats1);
            let (st_hit, _, stats_hit, hit_again) =
                session_eval(session, "main", &layers, 0, Some(varied), 0);
            assert_eq!(st_hit, morrow_status::MORROW_OK);
            assert!(hit_again);
            assert_eq!(stats_hit, stats1);
        }

        let cs = session_stats(session);
        assert_eq!(cs.hits, 4);
        assert_eq!(cs.misses, 4);
        assert_eq!(cs.cached_results, 4);
        assert!(cs.retained_bytes > 0);

        // Clearing drops retained entries while preserving cumulative counters.
        morrow_config_session_clear(session);
        let cleared = session_stats(session);
        assert_eq!(cleared.cached_results, 0);
        assert_eq!(cleared.retained_bytes, 0);
        assert_eq!((cleared.hits, cleared.misses), (4, 4));

        let (st3, _, stats3, hit3) =
            session_eval(session, "main", &layers, 0, Some(base_limits), 0);
        assert_eq!(st3, morrow_status::MORROW_OK);
        assert!(!hit3);
        assert_eq!(stats3, stats1);

        morrow_config_session_free(session);
    }
}

#[test]
fn session_refuses_impure_exports_and_never_caches_traps_or_domain_errors() {
    unsafe {
        let config = compile(SOURCE);
        let mut session = ptr::null_mut();
        assert_eq!(
            morrow_config_session_new(
                config,
                8,
                MORROW_CONFIG_SESSION_DEFAULT_BYTES,
                &raw mut session
            ),
            morrow_status::MORROW_OK
        );
        morrow_config_free(config);

        // Impure export is refused statically and counted in stats.refused.
        let (st, report, _, hit) = session_eval(session, "impure", &[], 0, None, 0);
        assert_eq!(st, morrow_status::MORROW_ERR_CONFIG);
        assert!(!hit);
        assert!(report.contains(r#""kind":"impure_export""#), "{report}");
        let cs = session_stats(session);
        assert_eq!(cs.refused, 1);
        assert_eq!(cs.cached_results, 0);

        // Domain error is not cached.
        let (st, report, _, hit) = session_eval(
            session,
            "checked",
            &[layer("x", r#"{"port":1}"#)],
            0,
            None,
            0,
        );
        assert_eq!(st, morrow_status::MORROW_ERR_CONFIG);
        assert!(!hit);
        assert!(report.contains(r#""kind":"domain""#), "{report}");
        assert_eq!(session_stats(session).cached_results, 0);

        // Successful run cached under default limits; tighter limit must trap and not hit or cache.
        let spin = [layer("x", r#"{"n":500}"#)];
        let (st, text, stats, hit) = session_eval(session, "spin", &spin, 0, None, 0);
        assert_eq!(st, morrow_status::MORROW_OK);
        assert_eq!(text, "500\n");
        assert!(!hit);
        let (st, _, hit_stats, hit) = session_eval(session, "spin", &spin, 0, None, 0);
        assert_eq!(st, morrow_status::MORROW_OK);
        assert!(hit);
        assert_eq!(hit_stats, stats);

        let tight = morrow_limits {
            fuel: stats.fuel_used / 2,
            memory_bytes: 1 << 20,
            call_depth: 64,
        };
        let mut trap = ptr::null_mut();
        let mut trap_stats = morrow_stats::default();
        let mut hit = true;
        let mut err_buf = ptr::null_mut();
        let st = morrow_config_session_evaluate(
            session,
            s("spin"),
            spin.as_ptr(),
            spin.len(),
            0,
            &raw const tight,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut trap_stats,
            &raw mut hit,
            &raw mut trap,
            &raw mut err_buf,
        );
        assert_eq!(st, morrow_status::MORROW_ERR_TRAP);
        assert!(!hit);
        assert!(!trap.is_null());
        assert_eq!(
            morrow_trap_kind_get(trap),
            morrow_trap_kind::MORROW_TRAP_OUT_OF_FUEL
        );
        assert!(trap_stats.fuel_used > 0);
        morrow_trap_free(trap);
        assert!(take(err_buf).contains(r#""kind":"trap""#));
        assert_eq!(session_stats(session).cached_results, 1);

        morrow_config_session_free(session);
    }
}

#[test]
fn session_bounds_entries_and_retained_bytes_and_supports_zero_capacity() {
    unsafe {
        let config = compile("pub pure fn echo(x: String) -> String { x }");

        // LRU eviction with capacity = 2.
        let mut lru = ptr::null_mut();
        assert_eq!(
            morrow_config_session_new(config, 2, MORROW_CONFIG_SESSION_DEFAULT_BYTES, &raw mut lru),
            morrow_status::MORROW_OK
        );
        for (doc, expect_hit) in [
            (r#"{"x":"a"}"#, false),
            (r#"{"x":"b"}"#, false),
            (r#"{"x":"a"}"#, true),
            (r#"{"x":"c"}"#, false),
            (r#"{"x":"a"}"#, true),
            (r#"{"x":"b"}"#, false),
        ] {
            let (st, _, _, hit) = session_eval(lru, "echo", &[layer("l", doc)], 0, None, 0);
            assert_eq!(st, morrow_status::MORROW_OK);
            assert_eq!(hit, expect_hit, "{doc}");
        }
        let cs = session_stats(lru);
        assert_eq!(cs.cached_results, 2);
        assert_eq!(cs.evictions, 2);
        assert_eq!(cs.hits, 2);
        assert_eq!(cs.misses, 4);
        morrow_config_session_free(lru);

        // Capacity zero disables caching.
        let mut disabled = ptr::null_mut();
        assert_eq!(
            morrow_config_session_new(
                config,
                0,
                MORROW_CONFIG_SESSION_DEFAULT_BYTES,
                &raw mut disabled
            ),
            morrow_status::MORROW_OK
        );
        for _ in 0..2 {
            let (st, text, _, hit) =
                session_eval(disabled, "echo", &[layer("l", r#"{"x":"a"}"#)], 0, None, 0);
            assert_eq!(st, morrow_status::MORROW_OK);
            assert_eq!(text, "\"a\"\n");
            assert!(!hit);
        }
        let cs = session_stats(disabled);
        assert_eq!(cs.cached_results, 0);
        assert_eq!(cs.hits, 0);
        assert_eq!(cs.misses, 2);
        morrow_config_session_free(disabled);

        // Tight byte budget evicts and marks oversized results without retaining them.
        let mut budgeted = ptr::null_mut();
        assert_eq!(
            morrow_config_session_new(config, 64, 400, &raw mut budgeted),
            morrow_status::MORROW_OK
        );
        for (doc, expect_hit) in [
            (r#"{"x":"abc"}"#, false),
            (r#"{"x":"def"}"#, false),
            (r#"{"x":"a very large input"}"#, false),
            (r#"{"x":"def"}"#, true),
        ] {
            let (st, _, _, hit) = session_eval(budgeted, "echo", &[layer("l", doc)], 0, None, 0);
            assert_eq!(st, morrow_status::MORROW_OK);
            assert_eq!(hit, expect_hit, "{doc}");
            let cs = session_stats(budgeted);
            assert_eq!(cs.cached_results, 1);
            assert!(cs.retained_bytes <= 400);
        }
        let cs = session_stats(budgeted);
        assert_eq!(cs.evictions, 1);
        assert_eq!(cs.oversized, 1);
        morrow_config_session_free(budgeted);
        morrow_config_free(config);
    }
}

#[test]
fn session_from_program_calls_typed_values_and_distinguishes_nested_none() {
    unsafe {
        let sources = morrow_sources_new();
        assert_eq!(
            morrow_sources_add(
                sources,
                s("app"),
                s("pub pure fn main(x: Option<Option<String>>) -> Bool { x.is_some() }"),
            ),
            morrow_status::MORROW_OK
        );
        let mut program = ptr::null_mut();
        let mut diags = ptr::null_mut();
        assert_eq!(
            morrow_compile(sources, s("app"), &raw mut program, &raw mut diags),
            morrow_status::MORROW_OK
        );
        morrow_sources_free(sources);

        let mut session = ptr::null_mut();
        assert_eq!(
            morrow_config_session_from_program(
                program,
                4,
                MORROW_CONFIG_SESSION_DEFAULT_BYTES,
                &raw mut session
            ),
            morrow_status::MORROW_OK
        );
        // The session outlives the program handle.
        morrow_program_free(program);

        // Layer evaluation is rejected on a program-only session (no source metadata).
        let (st, _, _, _) = session_eval(session, "main", &[], 0, None, 0);
        assert_eq!(st, morrow_status::MORROW_ERR_INVALID_ARG);
        assert!(view(morrow_last_error()).contains("source metadata"));

        // Construct None and Some(None) as typed morrow_value arguments.
        let mut none = ptr::null_mut();
        assert_eq!(
            morrow_value_variant_new(s("Option"), s("None"), ptr::null(), 0, &raw mut none),
            morrow_status::MORROW_OK
        );
        let mut inner_none = ptr::null_mut();
        assert_eq!(
            morrow_value_variant_new(s("Option"), s("None"), ptr::null(), 0, &raw mut inner_none),
            morrow_status::MORROW_OK
        );
        let fields = [inner_none];
        let mut some_none = ptr::null_mut();
        assert_eq!(
            morrow_value_variant_new(
                s("Option"),
                s("Some"),
                fields.as_ptr(),
                1,
                &raw mut some_none
            ),
            morrow_status::MORROW_OK
        );

        for (arg, expect_bool) in [(none.cast_const(), false), (some_none.cast_const(), true)] {
            let argv = [arg];
            let mut val = ptr::null_mut();
            let mut text = ptr::null_mut();
            let mut stats1 = morrow_stats::default();
            let mut hit = true;
            assert_eq!(
                morrow_config_session_call(
                    session,
                    s("main"),
                    argv.as_ptr(),
                    1,
                    ptr::null(),
                    0,
                    &raw mut text,
                    &raw mut val,
                    &raw mut stats1,
                    &raw mut hit,
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                morrow_status::MORROW_OK
            );
            assert!(!hit);
            let mut out = !expect_bool;
            assert_eq!(
                morrow_value_as_bool(val, &raw mut out),
                morrow_status::MORROW_OK
            );
            assert_eq!(out, expect_bool);
            assert_eq!(take(text), format!("{expect_bool}\n"));
            morrow_value_free(val);

            // Second call with identical typed argument hits with identical stats.
            let mut stats2 = morrow_stats::default();
            assert_eq!(
                morrow_config_session_call(
                    session,
                    s("main"),
                    argv.as_ptr(),
                    1,
                    ptr::null(),
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &raw mut stats2,
                    &raw mut hit,
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                morrow_status::MORROW_OK
            );
            assert!(hit);
            assert_eq!(stats2, stats1);
        }

        // Arity mismatch and unknown export.
        let mut err = ptr::null_mut();
        assert_eq!(
            morrow_config_session_call(
                session,
                s("main"),
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &raw mut err,
            ),
            morrow_status::MORROW_ERR_CONFIG
        );
        assert!(take(err).contains(r#""kind":"arity""#));
        assert_eq!(
            morrow_config_session_call(
                session,
                s("missing"),
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            ),
            morrow_status::MORROW_ERR_NOT_FOUND
        );

        // Null handle safety.
        assert_eq!(
            morrow_config_session_new(ptr::null(), 1, 1024, &raw mut session),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        assert_eq!(
            morrow_config_session_stats(ptr::null(), ptr::null_mut()),
            morrow_status::MORROW_ERR_INVALID_ARG
        );
        morrow_config_session_clear(ptr::null_mut());
        morrow_config_session_free(ptr::null_mut());

        morrow_value_free(none);
        morrow_value_free(some_none);
        morrow_config_session_free(session);
    }
}
