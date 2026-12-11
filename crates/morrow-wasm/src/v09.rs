//! v0.9 to v0.12 browser operations: deterministic profiles and their diffs, offline MCP
//! interface generation, regression replay of recorded transcripts, behavioral impact
//! analysis over many recorded runs, regression tests generated from a recorded run, and
//! differential comparison and branch exploration of one pure export.
//!
//! Sealed checkpoint operations need live sessions, so they live with the session store in
//! `rpc.rs` and only borrow the helpers here.

use std::collections::BTreeMap;
use std::sync::Arc;

use morrow::{
    CompareOptions, DebugSidecar, ExploreOptions, ImpactBaseline, ImpactOptions, InterfaceError,
    McpOptions, NamedTranscript, NoopHost, Percent, ProfileOptions, ProfileReport,
    ProfileThresholds, Program, ReachSnapshot, RegressionOptions, ReturnStyle, SealMeta, SourceSet,
    TestGenOptions, Transcript, analyze_impact, compare_exports, diff_profiles, explore_export,
    generate_compare_test, interface_from_mcp, profile_run, profile_transcript, replay_regression,
    test_from_transcript,
};
use morrow_core::json::JsonWriter;

use crate::compiler;
use crate::json::{self, Json, Response};
use crate::rpc::Request;

/// Default instruction budget for one browser profile. A profile records every
/// instruction, so it stays well below the CLI default of 200 million.
const DEFAULT_MAX_STEPS: u64 = 5_000_000;

/// Text of `key`, given either as a JSON string or as an inline JSON object or array.
pub fn json_text(request: &Request<'_>, key: &str) -> Result<String, String> {
    match request.0.get(key) {
        Some(Json::String(text)) => Ok(text.clone()),
        Some(json @ (Json::Object(_) | Json::Array(_))) => {
            let mut w = JsonWriter::new();
            json.write(&mut w);
            Ok(w.into_string())
        }
        _ => Err(format!("`{key}` must be a JSON string, object, or array")),
    }
}

/// Optional percentage budget such as `"5"` or `"2.5%"`.
fn percent(request: &Request<'_>, key: &str) -> Result<Option<Percent>, String> {
    match request.0.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(text) | Json::Number(text)) => Percent::parse(text)
            .map(Some)
            .ok_or_else(|| format!("`{key}` must be a percentage like \"5\" or \"2.5%\"")),
        Some(_) => Err(format!("`{key}` must be a percentage string")),
    }
}

fn flag(request: &Request<'_>, key: &str) -> Result<bool, String> {
    match request.0.get(key) {
        None | Some(Json::Null) => Ok(false),
        Some(Json::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("`{key}` must be a boolean")),
    }
}

fn optional_text<'a>(request: &Request<'a>, key: &str) -> Result<Option<&'a str>, String> {
    match request.0.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(_) => request.text(key).map(Some),
    }
}

/// Lowercase hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        for nibble in [byte >> 4, byte & 0x0f] {
            if let Some(&digit) = DIGITS.get(usize::from(nibble)) {
                out.push(char::from(digit));
            }
        }
    }
    out
}

/// Write the authenticated or inspected envelope metadata into `response`.
pub fn write_meta(response: &mut Response, meta: &SealMeta) {
    response.text("key_id", &meta.key_id);
    response.text("workflow_id", &meta.workflow_id);
    response.number("created_at_ms", meta.created_at_ms);
}

/// Envelope metadata from `key_id` (default `"default"`), `workflow_id`, and `created_at_ms`.
///
/// The browser passes `created_at_ms` in; the WASM module never reads a clock.
pub fn seal_meta(request: &Request<'_>) -> Result<SealMeta, String> {
    let key_id = optional_text(request, "key_id")?.unwrap_or("default");
    let workflow_id = optional_text(request, "workflow_id")?.unwrap_or("");
    let created_at_ms = request.number("created_at_ms", Some(0u64))?;
    Ok(SealMeta::new(key_id, workflow_id, created_at_ms))
}

/// The HMAC key as UTF-8 bytes of `key`.
pub fn seal_key<'a>(request: &Request<'a>) -> Result<&'a [u8], String> {
    request.text("key").map(str::as_bytes)
}

fn trimmed(json: &str) -> &str {
    json.trim_end()
}

/// Profile one run of `program` and return the `morrow-profile` v1 report.
///
/// With `transcript_json`, the recorded run replays offline (host calls answered from the
/// recording). Otherwise `export` runs with `args_json` or `args_tagged` against a host
/// with no functions, which suits pure exports.
pub fn profile(program: &Program, request: &Request<'_>) -> Result<String, String> {
    let options = ProfileOptions {
        max_steps: request
            .number("max_steps", Some(DEFAULT_MAX_STEPS))?
            .min(DEFAULT_MAX_STEPS),
    };
    let report = if request.0.get("transcript_json").is_some() {
        let transcript = Transcript::from_json(&json_text(request, "transcript_json")?)?;
        profile_transcript(program, &transcript, options).map_err(|err| err.to_string())?
    } else {
        let export = request.text("export")?;
        let (_, function) = program
            .find_export(export)
            .ok_or_else(|| format!("unknown export `{export}`"))?;
        let args = request.arguments(&function.sig.params, &program.types)?;
        let limits = request.limits()?;
        profile_run(program, &mut NoopHost, export, &args, limits, options)
            .map_err(|err| err.to_string())?
    };
    let json = report.to_json();
    let mut response = Response::new(true);
    response.raw("report", trimmed(&json));
    response.text("profile_json", &json);
    response.number("attributed_fuel", report.attributed_fuel());
    Ok(response.finish())
}

/// Compare `head_json` against `base_json` (both `morrow-profile` v1 reports) under the
/// optional `max_fuel_regression_pct` and `max_memory_regression_pct` budgets.
pub fn profile_diff(request: &Request<'_>) -> Result<String, String> {
    let base = ProfileReport::from_json(&json_text(request, "base_json")?)
        .map_err(|err| format!("invalid `base_json`: {err}"))?;
    let head = ProfileReport::from_json(&json_text(request, "head_json")?)
        .map_err(|err| format!("invalid `head_json`: {err}"))?;
    let thresholds = ProfileThresholds {
        max_fuel_regression: percent(request, "max_fuel_regression_pct")?,
        max_memory_regression: percent(request, "max_memory_regression_pct")?,
    };
    let diff = diff_profiles(&base, &head, thresholds);
    let mut response = Response::new(true);
    response.raw("diff", trimmed(&diff.to_json()));
    response.text("fuel_text", &diff.fuel.describe());
    response.text("memory_text", &diff.memory.describe());
    Ok(response.finish())
}

/// Generate a typed `.mr` host interface from an MCP `tools/list` result in `tools_json`.
///
/// `returns` is `"result"` (default, `-> Result<T, String>`) or `"direct"` (`-> T`);
/// `expect` adds an `expect pub fn <name>(task: String)` starter contract.
pub fn mcp_interface(request: &Request<'_>) -> Result<String, String> {
    let json = json_text(request, "tools_json")?;
    let returns = match optional_text(request, "returns")? {
        None | Some("result") => ReturnStyle::Result,
        Some("direct") => ReturnStyle::Direct,
        Some(other) => {
            return Err(format!(
                "`returns` must be \"result\" or \"direct\", not `{other}`"
            ));
        }
    };
    let options = McpOptions {
        returns,
        expect: optional_text(request, "expect")?.map(str::to_owned),
        source_name: optional_text(request, "source_name")?.map(str::to_owned),
    };
    match interface_from_mcp(&json, &options) {
        Ok(generated) => {
            let mut response = Response::new(true);
            response.text("source", &generated.source);
            response.raw("report", &generated.report_json(false));
            Ok(response.finish())
        }
        Err(err) => Ok(interface_error(&err)),
    }
}

fn interface_error(err: &InterfaceError) -> String {
    let mut response = Response::new(false);
    response.text("error", &err.to_string());
    response.text("pointer", &err.pointer);
    response.text("message", &err.message);
    response.finish()
}

/// Replay the recorded `transcript_json` against `program`, which may differ from the
/// recorded one, and report changed values, host-call divergence, and cost deltas.
pub fn regression(program: &Arc<Program>, request: &Request<'_>) -> Result<String, String> {
    let transcript = Transcript::from_json(&json_text(request, "transcript_json")?)?;
    let limits = if request.0.get("fuel").is_some()
        || request.0.get("memory").is_some()
        || request.0.get("depth").is_some()
    {
        Some(request.limits()?)
    } else {
        None
    };
    let options = RegressionOptions {
        limits,
        allow_output_change: flag(request, "allow_output_change")?,
        max_fuel_regression: percent(request, "max_fuel_regression_pct")?,
        max_memory_regression: percent(request, "max_memory_regression_pct")?,
    };
    let report =
        replay_regression(program, &transcript, &options).map_err(|err| err.to_string())?;
    let mut response = Response::new(true);
    response.raw("report", &report.to_json());
    response.raw("diff", trimmed(&report.diff(&transcript).to_json()));
    response.raw("new_transcript", trimmed(&report.new_transcript.to_json()));
    response.text("fuel_text", &report.fuel.describe());
    response.text("memory_text", &report.memory.describe());
    match &report.calls.divergence {
        Some(divergence) => response.text("divergence_text", &divergence.to_string()),
        None => response.raw("divergence_text", "null"),
    }
    Ok(response.finish())
}

// -------------------------------------------------------------------------------------------
// Impact analysis and generated tests
// -------------------------------------------------------------------------------------------

/// The modules of one side: `libs_key` (an object of module name to source) plus
/// `source_key` as the root module (`root`, default `"main"`).
fn side_modules(
    request: &Request<'_>,
    source_key: &str,
    libs_key: &str,
) -> Result<(String, BTreeMap<String, Json>), String> {
    let root = optional_text(request, "root")?.unwrap_or("main").to_owned();
    let mut modules = BTreeMap::new();
    if let Some(libs) = request.0.get(libs_key) {
        let libs = libs
            .as_object()
            .ok_or_else(|| format!("`{libs_key}` must be an object"))?;
        modules.extend(libs.iter().map(|(name, text)| (name.clone(), text.clone())));
    }
    modules.insert(
        root.clone(),
        Json::String(request.text(source_key)?.to_owned()),
    );
    Ok((root, modules))
}

/// Compiled program with its sources and debug sidecar. The inner `Err` is a finished
/// compile-error response.
type Compiled = Result<(Arc<Program>, SourceSet, DebugSidecar), String>;

fn compile_side_debug(
    request: &Request<'_>,
    source_key: &str,
    libs_key: &str,
) -> Result<Compiled, String> {
    let (root, modules) = side_modules(request, source_key, libs_key)?;
    let sources = compiler::Sources {
        root: &root,
        modules: &modules,
    };
    Ok(sources.compile_debug())
}

/// Recorded runs from `traces_json`: an array of `{"name", "transcript"}` objects or of bare
/// transcripts (strings or objects). Unnamed runs are called `trace-1`, `trace-2`, ....
fn named_traces(request: &Request<'_>) -> Result<Vec<NamedTranscript>, String> {
    let text = json_text(request, "traces_json")?;
    let parsed = json::parse(&text)?;
    let Json::Array(items) = parsed else {
        return Err(String::from("`traces_json` must be a JSON array"));
    };
    let as_text = |value: &Json| match value {
        Json::String(text) => text.clone(),
        other => {
            let mut w = JsonWriter::new();
            other.write(&mut w);
            w.into_string()
        }
    };
    items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let (name, transcript) = item.get("transcript").map_or((None, item), |transcript| {
                (item.get("name").and_then(Json::as_str), transcript)
            });
            let name = name.map_or_else(|| format!("trace-{}", i.saturating_add(1)), str::to_owned);
            let transcript = Transcript::from_json(&as_text(transcript))
                .map_err(|err| format!("invalid transcript `{name}`: {err}"))?;
            Ok(NamedTranscript { name, transcript })
        })
        .collect()
}

/// The `morrow-impact` v1 report of `source` (with optional `libs`) replayed against
/// `traces_json`. A static baseline comes from `baseline_source` (with `baseline_libs`,
/// default `libs`) or `baseline_reach_json`; without one, permissions are unknown.
/// Optional `fuel`, `memory`, and `depth` replace the recorded limits.
pub fn impact(request: &Request<'_>) -> Result<String, String> {
    let traces = named_traces(request)?;
    let (program, sources, sidecar) = match compile_side_debug(request, "source", "libs")? {
        Ok(compiled) => compiled,
        Err(response) => return Ok(response),
    };
    let baseline_program = if request.0.get("baseline_source").is_some() {
        let libs_key = if request.0.get("baseline_libs").is_some() {
            "baseline_libs"
        } else {
            "libs"
        };
        match compile_side_debug(request, "baseline_source", libs_key)? {
            Ok((program, _, _)) => Some(program),
            Err(response) => return Ok(response),
        }
    } else {
        None
    };
    let baseline_reach = if request.0.get("baseline_reach_json").is_some() {
        Some(
            ReachSnapshot::from_json(&json_text(request, "baseline_reach_json")?)
                .map_err(|err| format!("invalid `baseline_reach_json`: {err}"))?,
        )
    } else {
        None
    };
    let baseline = match (&baseline_program, &baseline_reach) {
        (Some(program), _) => ImpactBaseline::Program(program),
        (None, Some(snapshot)) => ImpactBaseline::Reach(snapshot),
        (None, None) => ImpactBaseline::None,
    };
    let limits = if ["fuel", "memory", "depth"]
        .iter()
        .any(|key| request.0.get(key).is_some())
    {
        Some(request.limits()?)
    } else {
        None
    };
    let options = ImpactOptions {
        limits,
        sources: Some(Arc::new(sources)),
        ..ImpactOptions::default()
    };
    let report = analyze_impact(&program, Some(&sidecar), baseline, &traces, &options);
    let mut response = Response::new(true);
    response.raw("report", &report.to_json());
    response.raw(
        "behavior_changed",
        if report.behavior_changed() {
            "true"
        } else {
            "false"
        },
    );
    response.raw(
        "permissions_widened",
        if report.permissions.widens() {
            "true"
        } else {
            "false"
        },
    );
    Ok(response.finish())
}

/// A `test` block that replays `transcript_json` against `source` (with optional `libs`)
/// through mocks, named `test_name` (default: derived from the export).
pub fn generate_test(request: &Request<'_>) -> Result<String, String> {
    let transcript = Transcript::from_json(&json_text(request, "transcript_json")?)
        .map_err(|err| format!("invalid `transcript_json`: {err}"))?;
    let (program, _, _) = match compile_side_debug(request, "source", "libs")? {
        Ok(compiled) => compiled,
        Err(response) => return Ok(response),
    };
    let options = TestGenOptions {
        test_name: optional_text(request, "test_name")?
            .unwrap_or_default()
            .to_owned(),
        ..TestGenOptions::default()
    };
    match test_from_transcript(&program, &transcript, &options) {
        Ok(generated) => {
            let mut response = Response::new(true);
            response.text("test_name", &generated.test_name);
            response.text("source", &generated.source);
            response.raw(
                "uses_call_ordinals",
                if generated.uses_call_ordinals {
                    "true"
                } else {
                    "false"
                },
            );
            let w = response.field("warnings");
            w.push_char('[');
            for (i, warning) in generated.warnings.iter().enumerate() {
                if i > 0 {
                    w.push_char(',');
                }
                w.push_str(warning);
            }
            w.push_char(']');
            Ok(response.finish())
        }
        Err(err) => {
            let mut response = Response::new(false);
            response.text("error", &err.to_string());
            Ok(response.finish())
        }
    }
}

// -------------------------------------------------------------------------------------------
// Differential comparison and branch exploration
// -------------------------------------------------------------------------------------------

/// Most inputs one browser comparison or exploration may run.
const MAX_SEARCH_CASES: u64 = 100_000;

/// Exports of `program` that reach no host extern, in declaration order.
fn pure_exports(program: &Program) -> Vec<String> {
    program
        .funcs
        .iter()
        .zip(0_u32..)
        .filter(|(f, idx)| f.is_export && program.reachable_externs(*idx).is_empty())
        .map(|(f, _)| f.name.clone())
        .collect()
}

/// `export` from the request, or the only candidate pure export.
fn chosen_export(request: &Request<'_>, candidates: &[String]) -> Result<String, String> {
    if let Some(export) = optional_text(request, "export")? {
        return Ok(export.to_owned());
    }
    match candidates {
        [only] => Ok(only.clone()),
        [] => Err(String::from(
            "no pure export to choose from; pass `export` to pick one",
        )),
        many => Err(format!(
            "several pure exports ({}); pass `export` to pick one",
            many.join(", ")
        )),
    }
}

fn search_cases(request: &Request<'_>, default: u64) -> Result<u64, String> {
    Ok(request
        .number("cases", Some(default))?
        .min(MAX_SEARCH_CASES))
}

/// Compare `export` of `old_source` and `new_source` (each with the shared `libs`) on the
/// same inputs and report the first disagreement, minimized. Optional `cases`, `seed`,
/// `shrink_limit`, `fuel`, `memory`, and `depth`. A disagreement where the old program
/// returned also carries `test_source`, a regression test for the new program.
pub fn compare(request: &Request<'_>) -> Result<String, String> {
    let (old, _, _) = match compile_side_debug(request, "old_source", "libs")? {
        Ok(compiled) => compiled,
        Err(response) => return Ok(response),
    };
    let (new, _, _) = match compile_side_debug(request, "new_source", "libs")? {
        Ok(compiled) => compiled,
        Err(response) => return Ok(response),
    };
    let new_pure = pure_exports(&new);
    let common: Vec<String> = pure_exports(&old)
        .into_iter()
        .filter(|name| new_pure.contains(name))
        .collect();
    let export = chosen_export(request, &common)?;
    let defaults = CompareOptions::default();
    let options = CompareOptions {
        seed: request.number("seed", Some(defaults.seed))?,
        cases: search_cases(request, defaults.cases)?,
        shrink_limit: request.number("shrink_limit", Some(defaults.shrink_limit))?,
        limits: request.limits()?,
        domain: None,
    };
    let report = compare_exports(&old, &new, &export, &options).map_err(|err| err.to_string())?;
    let mut response = Response::new(true);
    response.text("status", report.status.as_str());
    response.raw("report", &report.to_json());
    if report.witness.is_some()
        && let Ok(generated) = generate_compare_test(&old, &new, &report, "")
    {
        response.text("test_source", &generated.source);
    }
    Ok(response.finish())
}

/// Explore the branch coverage of `export` of `source` (with optional `libs`): every source
/// branch edge with the simplest input that reaches it. Optional `cases`, `seed`, `fuel`,
/// `memory`, and `depth`. The browser build runs the coverage-guided search only, so an
/// edge it misses is reported `uncovered`, never proven unreachable.
pub fn explore(request: &Request<'_>) -> Result<String, String> {
    let (program, _, sidecar) = match compile_side_debug(request, "source", "libs")? {
        Ok(compiled) => compiled,
        Err(response) => return Ok(response),
    };
    let export = chosen_export(request, &pure_exports(&program))?;
    let defaults = ExploreOptions::default();
    let options = ExploreOptions {
        seed: request.number("seed", Some(defaults.seed))?,
        cases: search_cases(request, defaults.cases)?,
        limits: request.limits()?,
        symbolic: false,
        ..defaults
    };
    let report = explore_export(&program, Some(&sidecar), &export, &options)
        .map_err(|err| err.to_string())?;
    let mut response = Response::new(true);
    response.text("status", report.status.as_str());
    response.raw("report", &report.to_json());
    Ok(response.finish())
}
