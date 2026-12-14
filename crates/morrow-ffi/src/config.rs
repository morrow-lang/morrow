//! Strict configuration composition (`morrow_config_*`), built only with the `config` feature.
//!
//! These entry points adapt `morrow::config::ConfigProgram`: compile once, fold ordered
//! sparse JSON layers into an export's typed arguments, then run the pure export under
//! caller limits. Every failure records a message for `morrow_last_error`; composition
//! and evaluation failures also produce a small JSON report:
//!
//! ```json
//! {"kind":"conflict","message":"...","path":"web.port","layer":"local","previous_layer":"base"}
//! ```

use core::ptr;
use std::sync::Arc;

use morrow::config::{
    CacheStats, ComposeError, ComposeErrorKind, ComposeOptions, ConfigInput, ConfigLayer,
    ConfigProgram, ConfigSession, Lookup,
};
use morrow::{
    CompileLimits, CompileOptions, ConfigError, ConfigFormat, HostValue, Outcome, Program,
};

use crate::buffer::morrow_buffer;
use crate::compile::{morrow_diagnostics, morrow_program, morrow_sources, push_json_str};
use crate::replay::set_last_error;
use crate::trap::morrow_trap;
use crate::types::{morrow_limits, morrow_stats, morrow_status, morrow_str};
use crate::util::{
    FfiResult, free_handle, handle_mut, handle_ref, into_handle, opt_out_slot, out_slot, run,
    run_or, slice_arg, str_arg,
};
use crate::value::{into_owned, morrow_value};

/// Reject distinct explicit writes to one input leaf (`MORROW_CONFIG_DENY_CONFLICTS`).
pub const MORROW_CONFIG_DENY_CONFLICTS: u32 = 1;

/// Default retained value-weight ceiling for `morrow_config_session` (16 MiB).
pub const MORROW_CONFIG_SESSION_DEFAULT_BYTES: usize = 16 << 20;

/// A program compiled for strict configuration, with its source defaults (`morrow_config`).
#[derive(Debug)]
pub struct morrow_config {
    config: Arc<ConfigProgram>,
}

/// Reusable pure configuration session (`morrow_config_session`), backed by Rust `ConfigSession`.
pub struct morrow_config_session {
    config: Option<Arc<ConfigProgram>>,
    session: ConfigSession,
}

/// Cache counters and current occupancy (`morrow_config_cache_stats`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct morrow_config_cache_stats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub refused: u64,
    pub oversized: u64,
    pub cached_results: u64,
    pub retained_bytes: u64,
}

impl morrow_config_cache_stats {
    fn from_session(session: &ConfigSession) -> Self {
        let CacheStats {
            hits,
            misses,
            evictions,
            refused,
            oversized,
            ..
        } = session.stats();
        Self {
            hits,
            misses,
            evictions,
            refused,
            oversized,
            cached_results: u64::try_from(session.cached_results()).unwrap_or(u64::MAX),
            retained_bytes: u64::try_from(session.retained_bytes()).unwrap_or(u64::MAX),
        }
    }
}

/// One named sparse JSON layer (`morrow_config_layer`). Both views are borrowed for the call.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct morrow_config_layer {
    pub name: morrow_str,
    pub json: morrow_str,
}

/// Compile `sources` from `root_module` for strict configuration.
///
/// On success stores the handle in `*out_config` and `NULL` in `*out_diags`. On
/// `MORROW_ERR_COMPILE` stores the diagnostics in `*out_diags` (when non-`NULL`).
///
/// # Safety
///
/// `sources` must be `NULL` or a live handle; `root_module` must be a valid view;
/// `out_config` must be valid for writes; `out_diags` must be `NULL` or valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_compile(
    sources: *const morrow_sources,
    root_module: morrow_str,
    out_config: *mut *mut morrow_config,
    out_diags: *mut *mut morrow_diagnostics,
) -> morrow_status {
    with_error(|| {
        // SAFETY: the caller guarantees both out-parameters are NULL or writable.
        let (out_diags, out_config) = unsafe {
            (
                opt_out_slot(out_diags, ptr::null_mut()),
                out_slot(out_config, ptr::null_mut())?,
            )
        };
        // SAFETY: the caller guarantees the handle and view are valid.
        let (sources, root) = unsafe { (handle_ref(sources)?, str_arg(root_module)?) };
        let options = CompileOptions {
            limits: CompileLimits::default(),
            include_tests: false,
        };
        match ConfigProgram::compile(sources.set(), root, &options) {
            Ok(config) => {
                *out_config = into_handle(morrow_config {
                    config: Arc::new(config),
                });
                Ok(())
            }
            Err(err) => {
                set_last_error("configuration did not compile");
                if let Some(slot) = out_diags {
                    *slot = into_handle(morrow_diagnostics::new(err.diagnostics(), err.sources()));
                }
                Err(morrow_status::MORROW_ERR_COMPILE)
            }
        }
    })
}

/// Free a configuration handle. `NULL` is a no-op. Programs from `morrow_config_program`
/// stay valid.
///
/// # Safety
///
/// `config` must be `NULL` or a live handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_free(config: *mut morrow_config) {
    // SAFETY: the caller guarantees `config` is NULL or a live handle.
    run_or((), || unsafe { free_handle(config) });
}

/// Share the compiled image as an ordinary program handle (for encoding, schemas, or
/// linking). The caller owns `*out_program`.
///
/// # Safety
///
/// `config` must be `NULL` or a live handle; `out_program` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_program(
    config: *const morrow_config,
    out_program: *mut *mut morrow_program,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees the out-parameter and handle are valid.
        let (out, config) =
            unsafe { (out_slot(out_program, ptr::null_mut())?, handle_ref(config)?) };
        *out = into_handle(morrow_program::new(Arc::clone(config.config.program())));
        Ok(())
    })
}

/// JSON Schema (draft 2020-12) of one complete input document for `export_name`, including
/// source defaults and integer bounds. The caller owns `*out_json`.
///
/// Returns `MORROW_ERR_NOT_FOUND` for an unknown export and `MORROW_ERR_CONFIG` when the
/// export's inputs cannot be described.
///
/// # Safety
///
/// `config` must be `NULL` or a live handle; `export_name` must be a valid view;
/// `out_json` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_input_schema_json(
    config: *const morrow_config,
    export_name: morrow_str,
    out_json: *mut *mut morrow_buffer,
) -> morrow_status {
    // SAFETY: forwarded unchanged under the contract above.
    unsafe { config_schema(config, export_name, out_json, ConfigProgram::input_schema) }
}

/// JSON Schema of the successful strict output after unwrapping an outer Result.
/// The caller owns `*out_json`.
///
/// # Safety
///
/// `config` must be `NULL` or a live handle; `export_name` must be a valid view;
/// `out_json` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_output_schema_json(
    config: *const morrow_config,
    export_name: morrow_str,
    out_json: *mut *mut morrow_buffer,
) -> morrow_status {
    // SAFETY: forwarded unchanged under the contract above.
    unsafe { config_schema(config, export_name, out_json, ConfigProgram::output_schema) }
}

#[allow(unsafe_code)]
unsafe fn config_schema(
    config: *const morrow_config,
    export_name: morrow_str,
    out_json: *mut *mut morrow_buffer,
    schema: fn(&ConfigProgram, &str) -> Result<String, ConfigError>,
) -> morrow_status {
    with_error(|| {
        // SAFETY: the caller guarantees the out-parameter, handle and view are valid.
        let (out, config, export) = unsafe {
            (
                out_slot(out_json, ptr::null_mut())?,
                handle_ref(config)?,
                str_arg(export_name)?,
            )
        };
        let config = &config.config;
        find_export(config.program(), export)?;
        let schema = schema(config, export).map_err(|err| {
            set_last_error(&err.to_string());
            morrow_status::MORROW_ERR_CONFIG
        })?;
        *out = into_handle(morrow_buffer::new(schema.into_bytes()));
        Ok(())
    })
}

/// Compose `layers` in order and report every write to the input leaf `path`.
///
/// `path` names one input leaf, for example `settings.web.port`. The report is versioned
/// JSON (`"format":"morrow-config-explanation"`) owned by the caller. Composition failures return `MORROW_ERR_CONFIG` with a report in
/// `*out_error_json` (when non-`NULL`).
///
/// # Safety
///
/// `config` must be `NULL` or a live handle; `export_name` and `path` must be valid views;
/// `layers` must point to `layer_count` layers with valid views (or be `NULL` when the
/// count is 0); `out_json` must be valid for writes; `out_error_json` must be `NULL` or
/// valid for writes.
#[allow(unsafe_code)]
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_explain_json(
    config: *const morrow_config,
    export_name: morrow_str,
    layers: *const morrow_config_layer,
    layer_count: usize,
    flags: u32,
    path: morrow_str,
    out_json: *mut *mut morrow_buffer,
    out_error_json: *mut *mut morrow_buffer,
) -> morrow_status {
    with_error(|| {
        // SAFETY: the caller guarantees the out-parameters are NULL or writable.
        let (mut out_error, out) = unsafe {
            (
                opt_out_slot(out_error_json, ptr::null_mut()),
                out_slot(out_json, ptr::null_mut())?,
            )
        };
        // SAFETY: the caller guarantees the handle, views and layer array are valid.
        let (config, export, path, layers) = unsafe {
            (
                handle_ref(config)?,
                str_arg(export_name)?,
                str_arg(path)?,
                layers_arg(layers, layer_count, &mut out_error)?,
            )
        };
        let options = compose_options(flags)?.explain(path);
        let input = compose(&config.config, export, &layers, options, &mut out_error)?;
        let Some(explanation) = input.explanation else {
            return Err(report(
                &mut out_error,
                "unobserved",
                "no explanation was produced",
            ));
        };
        *out = into_handle(morrow_buffer::new(explanation.to_json().into_bytes()));
        Ok(())
    })
}

/// Compare the validated plans with and without one uniquely named layer.
/// A failed plan is described in the report. An invalid request returns a status.
///
/// # Safety
///
/// As for `morrow_config_explain_json`, with a layer label replacing the path.
/// `limits` must be null or a readable limits structure.
#[allow(unsafe_code)]
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_layer_effect_json(
    config: *const morrow_config,
    export_name: morrow_str,
    layers: *const morrow_config_layer,
    layer_count: usize,
    flags: u32,
    layer: morrow_str,
    limits: *const morrow_limits,
    out_json: *mut *mut morrow_buffer,
    out_error_json: *mut *mut morrow_buffer,
) -> morrow_status {
    with_error(|| {
        // SAFETY: the caller guarantees the out-parameters are NULL or writable.
        let (mut out_error, out) = unsafe {
            (
                opt_out_slot(out_error_json, ptr::null_mut()),
                out_slot(out_json, ptr::null_mut())?,
            )
        };
        // SAFETY: the caller guarantees the handle, views and layer array are valid.
        let (config, export, layer, layers) = unsafe {
            (
                handle_ref(config)?,
                str_arg(export_name)?,
                str_arg(layer)?,
                layers_arg(layers, layer_count, &mut out_error)?,
            )
        };
        // SAFETY: limits is null or points to a readable limits structure.
        let limits =
            unsafe { limits.as_ref() }.map_or_else(morrow::Limits::default, |l| (*l).into());
        find_export(config.config.program(), export)?;
        let effect = config
            .config
            .explain_layer(export, &layers, layer, compose_options(flags)?, limits)
            .map_err(|err| rejection(&err, &mut out_error))?;
        *out = into_handle(morrow_buffer::new(effect.to_json().into_bytes()));
        Ok(())
    })
}

/// Compose `layers` in order into the arguments of the pure export `export_name`, then run
/// it on a fresh VM under `limits` (`NULL` for the defaults). The export's own predicates
/// and contracts run here.
///
/// Every out-parameter is optional. On success `*out_text` holds the result written as
/// `format` (0 JSON, 1 pretty JSON, 2 YAML, 3 TOML, 4 KDL; JSON ends with a newline),
/// `*out_value` the value, and `*out_stats` the resource counters.
///
/// Errors: `MORROW_ERR_NOT_FOUND` for an unknown export, `MORROW_ERR_TRAP` with the trap in
/// `*out_trap`, and `MORROW_ERR_CONFIG` for composition, impure exports, `Result::Err`
/// returns, and unformattable values. Composition and evaluation failures also store a
/// report in `*out_error_json`.
///
/// # Safety
///
/// `config` must be `NULL` or a live handle; `export_name` must be a valid view; `layers`
/// must point to `layer_count` layers with valid views (or be `NULL` when the count is 0);
/// `limits` must be `NULL` or readable; each out-parameter must be `NULL` or writable.
#[allow(unsafe_code)]
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_evaluate(
    config: *const morrow_config,
    export_name: morrow_str,
    layers: *const morrow_config_layer,
    layer_count: usize,
    flags: u32,
    limits: *const morrow_limits,
    format: u32,
    out_text: *mut *mut morrow_buffer,
    out_value: *mut *mut morrow_value,
    out_stats: *mut morrow_stats,
    out_trap: *mut *mut morrow_trap,
    out_error_json: *mut *mut morrow_buffer,
) -> morrow_status {
    with_error(|| {
        // SAFETY: the caller guarantees every out-parameter is NULL or writable.
        let mut out = unsafe {
            EvalOutputs {
                text: opt_out_slot(out_text, ptr::null_mut()),
                value: opt_out_slot(out_value, ptr::null_mut()),
                stats: opt_out_slot(out_stats, morrow_stats::default()),
                cache_hit: None,
                trap: opt_out_slot(out_trap, ptr::null_mut()),
                error: opt_out_slot(out_error_json, ptr::null_mut()),
            }
        };
        // SAFETY: the caller guarantees the handle, views, layers and limits are valid.
        let (config, export, layers, limits) = unsafe {
            (
                handle_ref(config)?,
                str_arg(export_name)?,
                layers_arg(layers, layer_count, &mut out.error)?,
                limits
                    .as_ref()
                    .map_or_else(morrow::Limits::default, |l| (*l).into()),
            )
        };
        let format = format_arg(format)?;
        let config = &config.config;
        let input = compose(
            config,
            export,
            &layers,
            compose_options(flags)?,
            &mut out.error,
        )?;
        let program = config.program();
        let result = morrow::eval_pure_value(program, export, &input.args, limits)
            .map(|outcome| (outcome, Lookup::Miss));
        finish_eval(program, Some(config), export, format, result, &mut out)
    })
}

/// Create a reusable pure configuration session tied to `config`.
///
/// `capacity` bounds the number of cached entries (0 disables result caching while still
/// reusing the prepared VM and execution plan). `max_bytes` bounds retained value weight
/// (use `MORROW_CONFIG_SESSION_DEFAULT_BYTES` for 16 MiB). The session stays valid after
/// `config` is freed.
///
/// # Safety
///
/// `config` must be `NULL` or a live handle; `out_session` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_session_new(
    config: *const morrow_config,
    capacity: usize,
    max_bytes: usize,
    out_session: *mut *mut morrow_config_session,
) -> morrow_status {
    with_error(|| {
        // SAFETY: the caller guarantees the out-parameter and handle are valid.
        let (out, config) =
            unsafe { (out_slot(out_session, ptr::null_mut())?, handle_ref(config)?) };
        let shared = Arc::clone(&config.config);
        let program = Arc::clone(shared.program());
        *out = into_handle(morrow_config_session {
            config: Some(shared),
            session: ConfigSession::with_budget(program, capacity, max_bytes),
        });
        Ok(())
    })
}

/// Create a reusable pure configuration session tied to an ordinary compiled `program`.
///
/// Supports `morrow_config_session_call` with typed values; `morrow_config_session_evaluate`
/// requires a session created from `morrow_config`. The session stays valid after `program`
/// is freed.
///
/// # Safety
///
/// `program` must be `NULL` or a live handle; `out_session` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_session_from_program(
    program: *const morrow_program,
    capacity: usize,
    max_bytes: usize,
    out_session: *mut *mut morrow_config_session,
) -> morrow_status {
    with_error(|| {
        // SAFETY: the caller guarantees the out-parameter and handle are valid.
        let (out, program) = unsafe {
            (
                out_slot(out_session, ptr::null_mut())?,
                handle_ref(program)?,
            )
        };
        *out = into_handle(morrow_config_session {
            config: None,
            session: ConfigSession::with_budget(Arc::clone(program.program()), capacity, max_bytes),
        });
        Ok(())
    })
}

/// Free a configuration session handle. `NULL` is a no-op.
///
/// # Safety
///
/// `session` must be `NULL` or a live handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_session_free(session: *mut morrow_config_session) {
    // SAFETY: the caller guarantees `session` is NULL or a live handle.
    run_or((), || unsafe { free_handle(session) });
}

/// Copy cache counters and current occupancy into `*out_stats`.
///
/// # Safety
///
/// `session` must be `NULL` or a live handle; `out_stats` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_session_stats(
    session: *const morrow_config_session,
    out_stats: *mut morrow_config_cache_stats,
) -> morrow_status {
    with_error(|| {
        // SAFETY: the caller guarantees the out-parameter and handle are valid.
        let (out, session) = unsafe {
            (
                out_slot(out_stats, morrow_config_cache_stats::default())?,
                handle_ref(session)?,
            )
        };
        *out = morrow_config_cache_stats::from_session(&session.session);
        Ok(())
    })
}

/// Drop all retained cache entries and reset `retained_bytes` to 0. Cumulative counters
/// (`hits`, `misses`, `evictions`, `refused`, `oversized`) are preserved. `NULL` is a no-op.
///
/// # Safety
///
/// `session` must be `NULL` or a live handle used from one thread at a time.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_session_clear(session: *mut morrow_config_session) {
    run_or((), || {
        // SAFETY: the caller guarantees `session` is NULL or a live handle.
        if let Ok(session) = unsafe { handle_mut(session) } {
            session.session.clear();
        }
    });
}

/// Compose `layers` in order and evaluate the pure export `export_name` through `session`.
///
/// Requires a session created by `morrow_config_session_new`. Every out-parameter is
/// optional. On success `*out_cache_hit` reports whether the result came from the bounded
/// cache and `*out_stats` holds the deterministic run counters (identical on hits and misses).
///
/// # Safety
///
/// `session` must be `NULL` or a live handle used from one thread at a time; `export_name`
/// must be a valid view; `layers` must point to `layer_count` layers with valid views (or
/// be `NULL` when the count is 0); `limits` must be `NULL` or readable; each out-parameter
/// must be `NULL` or writable.
#[allow(unsafe_code)]
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_session_evaluate(
    session: *mut morrow_config_session,
    export_name: morrow_str,
    layers: *const morrow_config_layer,
    layer_count: usize,
    flags: u32,
    limits: *const morrow_limits,
    format: u32,
    out_text: *mut *mut morrow_buffer,
    out_value: *mut *mut morrow_value,
    out_stats: *mut morrow_stats,
    out_cache_hit: *mut bool,
    out_trap: *mut *mut morrow_trap,
    out_error_json: *mut *mut morrow_buffer,
) -> morrow_status {
    with_error(|| {
        // SAFETY: the caller guarantees every out-parameter is NULL or writable.
        let mut out = unsafe {
            EvalOutputs {
                text: opt_out_slot(out_text, ptr::null_mut()),
                value: opt_out_slot(out_value, ptr::null_mut()),
                stats: opt_out_slot(out_stats, morrow_stats::default()),
                cache_hit: opt_out_slot(out_cache_hit, false),
                trap: opt_out_slot(out_trap, ptr::null_mut()),
                error: opt_out_slot(out_error_json, ptr::null_mut()),
            }
        };
        // SAFETY: the caller guarantees the handle, views, layers and limits are valid.
        let (session, export, layers, limits) = unsafe {
            (
                handle_mut(session)?,
                str_arg(export_name)?,
                layers_arg(layers, layer_count, &mut out.error)?,
                limits
                    .as_ref()
                    .map_or_else(morrow::Limits::default, |l| (*l).into()),
            )
        };
        let format = format_arg(format)?;
        let options = compose_options(flags)?;
        let morrow_config_session { config, session } = session;
        let Some(config) = config.as_deref() else {
            set_last_error(
                "configuration session has no source metadata; create it from morrow_config",
            );
            return Err(morrow_status::MORROW_ERR_INVALID_ARG);
        };
        let input = compose(config, export, &layers, options, &mut out.error)?;
        let result = session.eval(export, &input.args, limits);
        finish_eval(
            session.program(),
            Some(config),
            export,
            format,
            result,
            &mut out,
        )
    })
}

/// Evaluate the pure export `export_name` on `session` with borrowed typed `args`.
///
/// Works for sessions created from either `morrow_config` or `morrow_program`. `args` are
/// borrowed for the call; the caller retains ownership. Every out-parameter is optional.
///
/// # Safety
///
/// `session` must be `NULL` or a live handle used from one thread at a time; `export_name`
/// must be a valid view; `args` must point to `argc` live value pointers (or be `NULL` when
/// `argc` is 0); `limits` must be `NULL` or readable; each out-parameter must be `NULL` or
/// writable.
#[allow(unsafe_code, clippy::too_many_arguments, clippy::similar_names)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_config_session_call(
    session: *mut morrow_config_session,
    export_name: morrow_str,
    args: *const *const morrow_value,
    argc: usize,
    limits: *const morrow_limits,
    format: u32,
    out_text: *mut *mut morrow_buffer,
    out_value: *mut *mut morrow_value,
    out_stats: *mut morrow_stats,
    out_cache_hit: *mut bool,
    out_trap: *mut *mut morrow_trap,
    out_error_json: *mut *mut morrow_buffer,
) -> morrow_status {
    with_error(|| {
        // SAFETY: the caller guarantees every out-parameter is NULL or writable.
        let mut out = unsafe {
            EvalOutputs {
                text: opt_out_slot(out_text, ptr::null_mut()),
                value: opt_out_slot(out_value, ptr::null_mut()),
                stats: opt_out_slot(out_stats, morrow_stats::default()),
                cache_hit: opt_out_slot(out_cache_hit, false),
                trap: opt_out_slot(out_trap, ptr::null_mut()),
                error: opt_out_slot(out_error_json, ptr::null_mut()),
            }
        };
        // SAFETY: the caller guarantees the handle, view, argument array and limits are valid.
        let (session, export, limits) = unsafe {
            (
                handle_mut(session)?,
                str_arg(export_name)?,
                limits
                    .as_ref()
                    .map_or_else(morrow::Limits::default, |l| (*l).into()),
            )
        };
        let format = format_arg(format)?;
        let expected = find_export(session.session.program(), export)?;
        if argc != expected {
            return Err(config_error(
                &mut out.error,
                &ConfigError::ArityMismatch {
                    export: export.to_owned(),
                    expected,
                    got: argc,
                },
            ));
        }
        // SAFETY: the caller guarantees argc valid argument views.
        let args = unsafe { borrow_args(args, argc)? };
        let result = session.session.eval(export, &args, limits);
        finish_eval(
            session.session.program(),
            session.config.as_deref(),
            export,
            format,
            result,
            &mut out,
        )
    })
}

struct EvalOutputs<'a> {
    text: Option<&'a mut *mut morrow_buffer>,
    value: Option<&'a mut *mut morrow_value>,
    stats: Option<&'a mut morrow_stats>,
    cache_hit: Option<&'a mut bool>,
    trap: Option<&'a mut *mut morrow_trap>,
    error: Option<&'a mut *mut morrow_buffer>,
}

fn finish_eval(
    program: &Program,
    config: Option<&ConfigProgram>,
    export: &str,
    format: ConfigFormat,
    result: Result<(Outcome, Lookup), ConfigError>,
    out: &mut EvalOutputs<'_>,
) -> FfiResult {
    let (outcome, lookup) = match result {
        Ok(pair) => pair,
        Err(ConfigError::Trap(trap)) => {
            let message = trap.message.clone();
            if let Some(slot) = out.stats.as_deref_mut() {
                *slot = trap.stats.into();
            }
            if let Some(slot) = out.trap.as_deref_mut() {
                *slot = into_handle(morrow_trap::new(trap));
            }
            let _ = report(&mut out.error, "trap", &message);
            return Err(morrow_status::MORROW_ERR_TRAP);
        }
        Err(err) => return Err(config_error(&mut out.error, &err)),
    };
    let formatted = if out.text.is_some() {
        let ty = morrow::export_output_type(program, export)
            .ok_or(morrow_status::MORROW_ERR_NOT_FOUND)?;
        let text = config
            .map_or_else(
                || morrow::format_value(program, &ty, &outcome.value, format),
                |cfg| cfg.format_value(&ty, &outcome.value, format),
            )
            .map_err(|err| config_error(&mut out.error, &err))?;
        Some(text)
    } else {
        None
    };
    if let Some(slot) = out.stats.as_deref_mut() {
        *slot = outcome.stats.into();
    }
    if let Some(slot) = out.cache_hit.as_deref_mut() {
        *slot = matches!(lookup, Lookup::Hit);
    }
    if let (Some(slot), Some(text)) = (out.text.as_deref_mut(), formatted) {
        *slot = into_handle(morrow_buffer::new(text.into_bytes()));
    }
    if let Some(slot) = out.value.as_deref_mut() {
        *slot = into_owned(outcome.value);
    }
    Ok(())
}

/// Clone `argc` borrowed value pointers for one call.
///
/// # Safety
///
/// `args` must point to `argc` pointers (or be `NULL` when `argc` is 0), each `NULL` or
/// a live value handle for the duration of the call.
#[allow(unsafe_code)]
unsafe fn borrow_args(args: *const *const morrow_value, count: usize) -> FfiResult<Vec<HostValue>> {
    // SAFETY: forwarded caller guarantee.
    let ptrs = unsafe { slice_arg(args, count)? };
    ptrs.iter()
        .map(|&ptr| {
            // SAFETY: each element is NULL or a live value pointer for this call.
            Ok(unsafe { handle_ref(ptr)? }.host_value().clone())
        })
        .collect()
}

/// Clear the thread's last error, run `body`, and leave a generic message when the body
/// failed without one.
fn with_error(body: impl FnOnce() -> FfiResult) -> morrow_status {
    run(|| {
        set_last_error("");
        body().inspect_err(|&status| {
            let generic = match status {
                morrow_status::MORROW_ERR_INVALID_ARG => "invalid argument",
                morrow_status::MORROW_ERR_UTF8 => "invalid UTF-8",
                morrow_status::MORROW_ERR_NOT_FOUND => "export not found",
                _ => "",
            };
            if !generic.is_empty() && crate::replay::last_error_is_empty() {
                set_last_error(generic);
            }
        })
    })
}

fn find_export(program: &Program, export: &str) -> FfiResult<usize> {
    if let Some((_, desc)) = program.find_export(export) {
        Ok(desc.sig.params.len())
    } else {
        set_last_error(&format!("export `{export}` not found"));
        Err(morrow_status::MORROW_ERR_NOT_FOUND)
    }
}

/// Borrow the layer array as composition inputs.
///
/// # Safety
///
/// `layers` must point to `count` layers whose views are valid for `'a`, or be `NULL`
/// when `count` is 0.
#[allow(unsafe_code)]
unsafe fn layers_arg<'a>(
    layers: *const morrow_config_layer,
    count: usize,
    error: &mut Option<&mut *mut morrow_buffer>,
) -> FfiResult<Vec<ConfigLayer<'a>>> {
    // Bound the view array before allocating, and its total length before
    // validating any potentially very large UTF-8 views.
    if count > 64 {
        return Err(report(error, "limit", "configuration exceeds 64 layers"));
    }
    // SAFETY: forwarded caller guarantee.
    let layers = unsafe { slice_arg(layers, count)? };
    if layers.iter().fold(0usize, |n, l| {
        n.saturating_add(l.name.len).saturating_add(l.json.len)
    }) > 4 << 20
    {
        return Err(report(error, "limit", "configuration exceeds 4 MiB"));
    }
    layers
        .iter()
        .map(|layer| {
            // SAFETY: forwarded caller guarantee for each view.
            let (name, json) = unsafe { (str_arg(layer.name)?, str_arg(layer.json)?) };
            Ok(ConfigLayer { name, json })
        })
        .collect()
}

fn compose_options<'a>(flags: u32) -> FfiResult<ComposeOptions<'a>> {
    if flags & !MORROW_CONFIG_DENY_CONFLICTS != 0 {
        set_last_error("unknown configuration flags");
        return Err(morrow_status::MORROW_ERR_INVALID_ARG);
    }
    Ok(ComposeOptions::default().deny_conflicts(flags & MORROW_CONFIG_DENY_CONFLICTS != 0))
}

fn format_arg(format: u32) -> FfiResult<ConfigFormat> {
    Ok(match format {
        0 => ConfigFormat::Json,
        1 => ConfigFormat::JsonPretty,
        2 => ConfigFormat::Yaml,
        3 => ConfigFormat::Toml,
        4 => ConfigFormat::Kdl,
        _ => {
            set_last_error("unknown configuration output format");
            return Err(morrow_status::MORROW_ERR_INVALID_ARG);
        }
    })
}

fn compose(
    config: &ConfigProgram,
    export: &str,
    layers: &[ConfigLayer<'_>],
    options: ComposeOptions<'_>,
    out_error: &mut Option<&mut *mut morrow_buffer>,
) -> FfiResult<ConfigInput> {
    find_export(config.program(), export)?;
    config
        .compose(export, layers, options)
        .map_err(|err| rejection(&err, out_error))
}

fn rejection(err: &ComposeError, out_error: &mut Option<&mut *mut morrow_buffer>) -> morrow_status {
    let message = err.to_string();
    set_last_error(&message);
    if let Some(slot) = out_error.as_deref_mut() {
        *slot = into_handle(morrow_buffer::new(
            compose_report(err, &message).into_bytes(),
        ));
    }
    morrow_status::MORROW_ERR_CONFIG
}

const fn compose_kind(kind: ComposeErrorKind) -> &'static str {
    match kind {
        ComposeErrorKind::InvalidDocument => "invalid_document",
        ComposeErrorKind::InvalidValue => "invalid_value",
        ComposeErrorKind::UnknownField => "unknown_field",
        ComposeErrorKind::MissingValue => "missing_value",
        ComposeErrorKind::Conflict => "conflict",
        ComposeErrorKind::OutOfRange => "out_of_range",
        ComposeErrorKind::Limit => "limit",
        ComposeErrorKind::Unobserved => "unobserved",
        ComposeErrorKind::Export => "export",
        _ => "other",
    }
}

fn compose_report(err: &ComposeError, message: &str) -> String {
    error_json(
        compose_kind(err.kind),
        message,
        err.path.as_deref(),
        err.layer.as_deref(),
        err.previous_layer.as_deref(),
    )
}

/// Map an evaluation failure to a status, recording its message and report.
fn config_error(
    out_error: &mut Option<&mut *mut morrow_buffer>,
    err: &ConfigError,
) -> morrow_status {
    let (kind, status) = match err {
        ConfigError::ExportNotFound(_) => ("export_not_found", morrow_status::MORROW_ERR_NOT_FOUND),
        ConfigError::ImpureExport { .. } => ("impure_export", morrow_status::MORROW_ERR_CONFIG),
        ConfigError::ArityMismatch { .. } => ("arity", morrow_status::MORROW_ERR_CONFIG),
        ConfigError::Domain(_) => ("domain", morrow_status::MORROW_ERR_CONFIG),
        ConfigError::Decode(_) => ("decode", morrow_status::MORROW_ERR_CONFIG),
        ConfigError::Format(_) => ("format", morrow_status::MORROW_ERR_CONFIG),
        ConfigError::Link(_) => ("link", morrow_status::MORROW_ERR_LINK),
        ConfigError::Trap(_) => ("trap", morrow_status::MORROW_ERR_TRAP),
        ConfigError::Compile(_) => ("compile", morrow_status::MORROW_ERR_COMPILE),
    };
    let message = match err {
        // The report carries the guest's own message without the Rust prefix.
        ConfigError::Domain(message) => message.clone(),
        other => other.to_string(),
    };
    report(out_error, kind, &message);
    status
}

/// Record `message` and, when requested, a report without location fields.
fn report(
    out_error: &mut Option<&mut *mut morrow_buffer>,
    kind: &str,
    message: &str,
) -> morrow_status {
    set_last_error(message);
    if let Some(slot) = out_error.as_deref_mut() {
        *slot = into_handle(morrow_buffer::new(
            error_json(kind, message, None, None, None).into_bytes(),
        ));
    }
    morrow_status::MORROW_ERR_CONFIG
}

fn error_json(
    kind: &str,
    message: &str,
    path: Option<&str>,
    layer: Option<&str>,
    previous_layer: Option<&str>,
) -> String {
    let mut out = String::from("{\"kind\":");
    push_json_str(&mut out, kind);
    out.push_str(",\"message\":");
    push_json_str(&mut out, message);
    for (key, value) in [
        ("path", path),
        ("layer", layer),
        ("previous_layer", previous_layer),
    ] {
        out.push_str(",\"");
        out.push_str(key);
        out.push_str("\":");
        match value {
            Some(text) => push_json_str(&mut out, text),
            None => out.push_str("null"),
        }
    }
    out.push('}');
    out
}
