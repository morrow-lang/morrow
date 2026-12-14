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
    ComposeError, ComposeErrorKind, ComposeOptions, ConfigInput, ConfigLayer, ConfigProgram,
};
use morrow::{CompileLimits, CompileOptions, ConfigError, ConfigFormat, Program};

use crate::buffer::morrow_buffer;
use crate::compile::{morrow_diagnostics, morrow_program, morrow_sources, push_json_str};
use crate::replay::set_last_error;
use crate::trap::morrow_trap;
use crate::types::{morrow_limits, morrow_stats, morrow_status, morrow_str};
use crate::util::{
    FfiResult, free_handle, handle_ref, into_handle, opt_out_slot, out_slot, run, run_or,
    slice_arg, str_arg,
};
use crate::value::{into_owned, morrow_value};

/// Reject distinct explicit writes to one input leaf (`MORROW_CONFIG_DENY_CONFLICTS`).
pub const MORROW_CONFIG_DENY_CONFLICTS: u32 = 1;

/// A program compiled for strict configuration, with its source defaults (`morrow_config`).
#[derive(Debug)]
pub struct morrow_config {
    config: ConfigProgram,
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
                *out_config = into_handle(morrow_config { config });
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
        let schema = config.input_schema(export).map_err(|err| {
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
        let (out_text, out_value, out_stats, out_trap, mut out_error) = unsafe {
            (
                opt_out_slot(out_text, ptr::null_mut()),
                opt_out_slot(out_value, ptr::null_mut()),
                opt_out_slot(out_stats, morrow_stats::default()),
                opt_out_slot(out_trap, ptr::null_mut()),
                opt_out_slot(out_error_json, ptr::null_mut()),
            )
        };
        // SAFETY: the caller guarantees the handle, views, layers and limits are valid.
        let (config, export, layers, limits) = unsafe {
            (
                handle_ref(config)?,
                str_arg(export_name)?,
                layers_arg(layers, layer_count, &mut out_error)?,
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
            &mut out_error,
        )?;
        let program = config.program();
        let outcome = match morrow::eval_pure_value(program, export, &input.args, limits) {
            Ok(outcome) => outcome,
            Err(ConfigError::Trap(trap)) => {
                let message = trap.message.clone();
                if let Some(slot) = out_stats {
                    *slot = trap.stats.into();
                }
                if let Some(slot) = out_trap {
                    *slot = into_handle(morrow_trap::new(trap));
                }
                let _ = report(&mut out_error, "trap", &message);
                return Err(morrow_status::MORROW_ERR_TRAP);
            }
            Err(err) => return Err(config_error(&mut out_error, &err)),
        };
        if let Some(slot) = out_stats {
            *slot = outcome.stats.into();
        }
        if let Some(slot) = out_text {
            let ty = morrow::export_output_type(program, export)
                .ok_or(morrow_status::MORROW_ERR_NOT_FOUND)?;
            let text = morrow::format_value(program, &ty, &outcome.value, format)
                .map_err(|err| config_error(&mut out_error, &err))?;
            *slot = into_handle(morrow_buffer::new(text.into_bytes()));
        }
        if let Some(slot) = out_value {
            *slot = into_owned(outcome.value);
        }
        Ok(())
    })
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

fn find_export(program: &Program, export: &str) -> FfiResult {
    if program.find_export(export).is_some() {
        Ok(())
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
