//! `morrow compare` (differential comparison of one export across two program versions)
//! and `morrow explore` (branch-coverage exploration of one export, or a search over the
//! reachable states of a state machine).
//!
//! Both commands only read files, print, and (for `--save-test`) write one test file; the
//! search itself runs in the deterministic core (`morrow::compare_exports`,
//! `morrow::explore_export`, `morrow::search_states`).

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use morrow::testgen::{GeneratedTest, TestGenError, display_value};
use morrow::{
    ActionSource, BranchCoverageItem, BranchKind, BranchStatus, CompareOptions, CompareReport,
    CompileOptions, DebugSidecar, ExploreOptions, ExploreReport, HostValue, InputDomain, Limits,
    ParamDomain, Program, StateFailure, StateFailureKind, StateSearchOptions, StateSearchReport,
    VerificationStatus,
};
use morrow_lsp::json::JsonValue;

use crate::args::{CompareArgs, ExploreArgs, Lib, SeedArg, StateArgs};
use crate::commands::{self, discover, read_text};
use crate::report::{self, Failure};

// -------------------------------------------------------------------------------------------
// Loading
// -------------------------------------------------------------------------------------------

/// One loaded program with what is needed to describe it to a person.
struct Side {
    program: Arc<Program>,
    /// Present for `.mr` input: names parameters and maps branches to source constructs.
    sidecar: Option<DebugSidecar>,
    /// Root module name of a `.mr` input, so its branches print as the input path.
    root: Option<String>,
    /// The project's `[limits]`, the defaults for `--fuel`, `--memory`, and `--depth`.
    limits: Limits,
}

fn is_bytecode(path: &Path, bytes: &[u8]) -> bool {
    bytes.starts_with(b"MRBC") || path.extension().is_some_and(|ext| ext == "mrb")
}

/// Compile a `.mr` input with its debug sidecar, or decode a `.mrb` image.
fn load_side(path: &Path, libs: &[Lib], json: bool) -> Result<Side, Failure> {
    let bytes = fs::read(path)
        .map_err(|err| Failure::Error(format!("cannot read `{}`: {err}", path.display())))?;
    if is_bytecode(path, &bytes) {
        let loaded = commands::load_program(path, libs, json)?;
        return Ok(Side {
            program: loaded.program,
            sidecar: None,
            root: None,
            limits: loaded.limits,
        });
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Failure::Error(format!("`{}` is not valid UTF-8", path.display())))?;
    let (set, root, manifest) = discover(path, &text, libs)?;
    match morrow::compile_with_debug_sidecar(&set, &root, &CompileOptions::default()) {
        Ok((program, _, sidecar)) => Ok(Side {
            program,
            sidecar: Some(sidecar),
            root: Some(root),
            limits: manifest.map_or_else(Limits::default, |m| m.limits),
        }),
        Err(err) => {
            let (diags, sources) = err.into_parts();
            report::diagnostics(&diags, &sources, json, "compile");
            Err(Failure::Reported)
        }
    }
}

/// `--lib` modules shared by both sides plus this side's own (which win by name). Bytecode
/// already contains every module, so it gets none.
fn side_libs(path: &Path, shared: &[Lib], own: &[Lib]) -> Result<Vec<Lib>, Failure> {
    let bytecode = path.extension().is_some_and(|ext| ext == "mrb")
        || fs::read(path).is_ok_and(|bytes| bytes.starts_with(b"MRBC"));
    if bytecode {
        if !own.is_empty() {
            return Err(Failure::Error(format!(
                "`--old-lib`/`--new-lib` apply only to .mr sources, not `{}`",
                path.display()
            )));
        }
        return Ok(Vec::new());
    }
    let mut libs: Vec<Lib> = shared
        .iter()
        .filter(|lib| !own.iter().any(|o| o.name == lib.name))
        .cloned()
        .collect();
    libs.extend(own.iter().cloned());
    Ok(libs)
}

/// Parameter names of `export`: from the debug sidecar when available, else `arg0`, `arg1`, ...
fn param_names(side: &Side, export: &str) -> Vec<String> {
    let Some((idx, func)) = side.program.find_export(export) else {
        return Vec::new();
    };
    (0..func.sig.params.len())
        .map(|i| {
            side.sidecar
                .as_ref()
                .and_then(|sidecar| {
                    sidecar
                        .locals(idx)
                        .iter()
                        .find(|local| usize::from(local.slot) == i)
                        .map(|local| local.name.clone())
                })
                .unwrap_or_else(|| format!("arg{i}"))
        })
        .collect()
}

/// Exports that reach no host extern, in declaration order.
fn pure_exports(program: &Program) -> Vec<String> {
    program
        .funcs
        .iter()
        .filter(|f| f.is_export)
        .filter(|f| morrow::export_reaches(program, &f.name).is_some_and(|r| r.is_empty()))
        .map(|f| f.name.clone())
        .collect()
}

fn all_exports(program: &Program) -> Vec<String> {
    program
        .funcs
        .iter()
        .filter(|f| f.is_export)
        .map(|f| f.name.clone())
        .collect()
}

fn list_or_none(names: &[String]) -> String {
    if names.is_empty() {
        String::from("(none)")
    } else {
        names.join(", ")
    }
}

/// The export named by `--fn`, or the only candidate; a usage error listing the candidates
/// otherwise.
fn pick_export(
    requested: Option<&String>,
    candidates: &[String],
    what: &str,
    context: impl FnOnce() -> String,
) -> Result<String, Failure> {
    if let Some(name) = requested {
        return Ok(name.clone());
    }
    match candidates {
        [only] => Ok(only.clone()),
        [] => Err(Failure::Error(format!(
            "{what} no pure export (one that calls no host function); {}",
            context()
        ))),
        many => Err(Failure::Error(format!(
            "{what} several pure exports ({}); pick one with `--fn <export>`",
            many.join(", ")
        ))),
    }
}

/// Report `failure` and turn it into exit code 2: a run that could not start is a usage or
/// input problem, never a finding.
fn setup_failure(failure: Failure, json: bool) -> Failure {
    match failure {
        Failure::Exit(code) => Failure::Exit(code),
        Failure::Reported => Failure::Exit(2),
        Failure::Error(message) => {
            if json {
                let _ = report::stdout(&report::error_json(&message));
            } else {
                report::stderr(&format!("error: {message}\n"));
            }
            Failure::Exit(2)
        }
    }
}

fn resolve_seed(seed: Option<SeedArg>, command: &str) -> u64 {
    match seed {
        Some(SeedArg::Fixed(seed)) => seed,
        Some(SeedArg::Random) => {
            let seed = commands::random_seed();
            report::stderr(&format!("morrow {command}: random seed {seed}\n"));
            seed
        }
        None => morrow::fuzz::DEFAULT_SEED,
    }
}

// -------------------------------------------------------------------------------------------
// Input domains
// -------------------------------------------------------------------------------------------

/// Parse `--domain`: inline JSON, or `@path` to a JSON file. One entry per parameter:
/// `{"int": [min, max]}`, `{"bool": true}` (or `"bool"`), or `{"explicit": [values...]}`.
fn parse_domain(spec: &str) -> Result<InputDomain, Failure> {
    let text = match spec.strip_prefix('@') {
        Some(path) => read_text(Path::new(path))?,
        None => spec.to_owned(),
    };
    let json = JsonValue::parse(&text)
        .map_err(|err| Failure::Error(format!("`--domain` is not valid JSON: {err:?}")))?;
    let entries = json.as_array().ok_or_else(|| {
        Failure::Error(String::from(
            "`--domain` must be a JSON array with one entry per parameter",
        ))
    })?;
    entries
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            param_domain(entry).map_err(|msg| {
                Failure::Error(format!("`--domain` entry {i} ({}): {msg}", entry.to_json()))
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(InputDomain::new)
}

fn param_domain(entry: &JsonValue) -> Result<ParamDomain, String> {
    if entry.as_str() == Some("bool") {
        return Ok(ParamDomain::BoolBoth);
    }
    let JsonValue::Object(fields) = entry else {
        return Err(String::from(
            "expected {\"int\": [min, max]}, {\"bool\": true}, or {\"explicit\": [...]}",
        ));
    };
    let mut fields = fields.iter();
    let (Some((key, value)), None) = (fields.next(), fields.next()) else {
        return Err(String::from("expected an object with exactly one key"));
    };
    match key.as_str() {
        "int" => match value.as_array() {
            Some([min, max]) => match (min.as_i64(), max.as_i64()) {
                (Some(min), Some(max)) => Ok(ParamDomain::IntRange { min, max }),
                _ => Err(String::from("`int` bounds must be 64-bit integers")),
            },
            _ => Err(String::from("`int` takes [min, max]")),
        },
        "bool" => match value {
            JsonValue::Bool(true) => Ok(ParamDomain::BoolBoth),
            _ => Err(String::from(
                "`bool` takes `true` (both values); use {\"explicit\": [false]} for one",
            )),
        },
        "explicit" => value
            .as_array()
            .ok_or_else(|| String::from("`explicit` takes an array of values"))?
            .iter()
            .map(explicit_value)
            .collect::<Result<Vec<_>, _>>()
            .map(ParamDomain::Explicit),
        other => Err(format!(
            "unknown domain kind `{other}` (expected `int`, `bool`, or `explicit`)"
        )),
    }
}

fn explicit_value(value: &JsonValue) -> Result<HostValue, String> {
    match value {
        JsonValue::Null => Ok(HostValue::Unit),
        JsonValue::Bool(b) => Ok(HostValue::Bool(*b)),
        JsonValue::Number(text) => text.parse::<i64>().map(HostValue::Int).or_else(|_| {
            text.parse::<f64>()
                .map(HostValue::Float)
                .map_err(|_| format!("number `{text}` is out of range"))
        }),
        JsonValue::String(text) => Ok(HostValue::String(text.clone())),
        _ => Err(String::from(
            "explicit values must be integers, floats, booleans, strings, or null",
        )),
    }
}

// -------------------------------------------------------------------------------------------
// Shared rendering
// -------------------------------------------------------------------------------------------

/// `name = value` pairs joined by `, `.
fn inline_args(names: &[String], values: &[HostValue], types: &morrow::TypeTable) -> String {
    values
        .iter()
        .enumerate()
        .map(|(i, value)| {
            let name = names.get(i).map_or_else(|| format!("arg{i}"), Clone::clone);
            format!("{name} = {}", display_value(value, types))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Aligned `name = value` lines, each indented by `indent`.
pub fn arg_table(indent: &str, names: &[String], values: &[String]) -> String {
    let width = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
    let mut out = String::new();
    for (i, value) in values.iter().enumerate() {
        let name = names.get(i).map_or_else(|| format!("arg{i}"), Clone::clone);
        let _ = writeln!(out, "{indent}{name:<width$} = {value}");
    }
    out
}

/// Append `test_source` to the module at `path` (one blank line between), or create the file.
pub fn save_tests(path: &Path, test_sources: &[String]) -> Result<(), Failure> {
    let mut out = if path.exists() {
        read_text(path)?.trim_end().to_owned()
    } else {
        String::new()
    };
    for source in test_sources {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(source.trim_end());
    }
    out.push('\n');
    fs::write(path, out)
        .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))
}

// -------------------------------------------------------------------------------------------
// morrow compare
// -------------------------------------------------------------------------------------------

/// `morrow compare OLD NEW`: exit 0 when no disagreement was found, 1 for a disagreement or
/// an inconclusive run, 2 for usage and load errors.
pub fn compare(args: &CompareArgs) -> Result<(), Failure> {
    let setup = || -> Result<(Side, Side, String, CompareOptions), Failure> {
        let old_libs = side_libs(&args.old, &args.libs, &args.old_libs)?;
        let new_libs = side_libs(&args.new, &args.libs, &args.new_libs)?;
        let old = load_side(&args.old, &old_libs, args.json)?;
        let new = load_side(&args.new, &new_libs, args.json)?;
        let new_pure = pure_exports(&new.program);
        let common: Vec<String> = pure_exports(&old.program)
            .into_iter()
            .filter(|name| new_pure.contains(name))
            .collect();
        let export = pick_export(
            args.export.as_ref(),
            &common,
            "the two programs share",
            || {
                format!(
                    "old exports: {}; new exports: {}",
                    list_or_none(&all_exports(&old.program)),
                    list_or_none(&all_exports(&new.program))
                )
            },
        )?;
        let domain = args.domain.as_deref().map(parse_domain).transpose()?;
        let mut options = CompareOptions {
            seed: resolve_seed(args.seed, "compare"),
            limits: args.limits.resolve(new.limits),
            domain,
            ..CompareOptions::default()
        };
        if let Some(cases) = args.cases {
            options.cases = cases;
        }
        if let Some(limit) = args.shrink_limit {
            options.shrink_limit = limit;
        }
        Ok((old, new, export, options))
    };
    let (old, new, export, options) = setup().map_err(|f| setup_failure(f, args.json))?;
    let report = morrow::compare_exports(&old.program, &new.program, &export, &options)
        .map_err(|err| setup_failure(Failure::Error(err.to_string()), args.json))?;

    let saved = match (&args.save_test, &report.witness) {
        (Some(path), Some(_)) => Some(save_compare_test(path, &old, &new, &report)),
        _ => None,
    };
    if args.json {
        let mut text = report.to_json();
        text.push('\n');
        report::stdout(&text)?;
        match &saved {
            Some(Ok(message)) => report::stderr(&format!("{message}\n")),
            Some(Err(message)) => report::stderr(&format!("error: {message}\n")),
            None => {}
        }
    } else {
        let names = param_names(&old, &export);
        let mut text = render_compare(args, &old, &names, &report);
        match &saved {
            Some(Ok(message)) => {
                let _ = writeln!(text, "\n{message}");
            }
            Some(Err(message)) => report::stderr(&format!("error: {message}\n")),
            None => {}
        }
        report::stdout(&text)?;
    }
    match report.status {
        VerificationStatus::Searched
        | VerificationStatus::ExhaustiveWithinDomain
        | VerificationStatus::Proven => Ok(()),
        VerificationStatus::Counterexample | VerificationStatus::Inconclusive => {
            Err(Failure::Exit(1))
        }
    }
}

fn save_compare_test(
    path: &Path,
    old: &Side,
    new: &Side,
    report: &CompareReport,
) -> Result<String, String> {
    let base = format!("{} matches the previous version", report.export);
    save_generated_test(path, &base, |name| {
        morrow::generate_compare_test(&old.program, &new.program, report, name)
    })
}

/// Append the test `generate` builds to `path`, under `base` or the first free name after it.
fn save_generated_test(
    path: &Path,
    base: &str,
    generate: impl FnOnce(&str) -> Result<GeneratedTest, TestGenError>,
) -> Result<String, String> {
    let existing = if path.exists() {
        read_text(path).map_err(|f| match f {
            Failure::Error(message) => message,
            _ => format!("cannot read `{}`", path.display()),
        })?
    } else {
        String::new()
    };
    let test_name = commands::TestNames::from_source(&existing).claim(base);
    let generated =
        generate(&test_name).map_err(|err| format!("cannot generate a regression test: {err}"))?;
    save_tests(path, std::slice::from_ref(&generated.source)).map_err(|f| match f {
        Failure::Error(message) => message,
        _ => format!("cannot write `{}`", path.display()),
    })?;
    Ok(format!(
        "Saved regression test \"{}\" to {}.",
        generated.test_name,
        path.display()
    ))
}

fn render_compare(
    args: &CompareArgs,
    old: &Side,
    names: &[String],
    report: &CompareReport,
) -> String {
    let mut text = String::new();
    let _ = writeln!(
        text,
        "Comparing `{}` in {} (old) and {} (new).\n",
        report.export,
        args.old.display(),
        args.new.display()
    );
    let runs = report.cases_run;
    match (&report.witness, report.status) {
        (Some(witness), _) => {
            if witness.is_smallest {
                let _ = writeln!(
                    text,
                    "Found a smallest disagreeing input after {runs} executions \
                     (the first in the domain's smallest-first order).\n"
                );
            } else {
                let _ = writeln!(
                    text,
                    "Found a minimized disagreeing input after {runs} executions.\n"
                );
            }
            text.push_str(&arg_table("  ", names, &witness.args_display));
            let _ = writeln!(
                text,
                "\n  old: {}\n  new: {}",
                witness.old_outcome, witness.new_outcome
            );
            if witness.shrink_steps > 0 && witness.original_args != witness.args {
                let _ = writeln!(
                    text,
                    "\n  Reduced from {} ({} shrink step{}).",
                    inline_args(names, &witness.original_args, &old.program.types),
                    witness.shrink_steps,
                    if witness.shrink_steps == 1 { "" } else { "s" }
                );
            }
            if !witness.is_smallest {
                text.push_str(
                    "\n  Minimized by shrinking; a smaller disagreeing input may exist.\n  \
                     Declare a finite --domain to search it exhaustively, smallest first.\n",
                );
            }
            if args.save_test.is_none() {
                let _ = writeln!(
                    text,
                    "\nKeep it as a regression test for the new version:\n  \
                     morrow compare --save-test {} {} {}",
                    args.new.display(),
                    args.old.display(),
                    args.new.display()
                );
            }
        }
        (None, VerificationStatus::ExhaustiveWithinDomain) => {
            let _ = writeln!(
                text,
                "No disagreement across all {runs} inputs in the declared domain \
                 (exhaustive within domain)."
            );
            text.push_str("Inputs outside the domain were not checked.\n");
        }
        (None, VerificationStatus::Inconclusive) => {
            let _ = writeln!(
                text,
                "Inconclusive after {runs} executions: {}",
                report.note.as_deref().unwrap_or("no conclusion")
            );
        }
        (None, _) => {
            let _ = writeln!(
                text,
                "No disagreement found in {runs} executions (bounded search, not a proof)."
            );
            if let Some(note) = report.note.as_deref().filter(|n| n.contains("sampled")) {
                let _ = writeln!(text, "Note: {note}");
            }
        }
    }
    if report.discarded > 0 {
        let _ = writeln!(
            text,
            "{} inputs were refused by the VM at start and skipped.",
            report.discarded
        );
    }
    text
}

// -------------------------------------------------------------------------------------------
// morrow explore
// -------------------------------------------------------------------------------------------

/// `morrow explore FILE`: exit 0 when exploration finished, 1 when it was inconclusive, 2 for
/// usage and load errors.
pub fn explore(args: &ExploreArgs) -> Result<(), Failure> {
    if let Some(states) = &args.states {
        return explore_states(args, states);
    }
    let setup = || -> Result<(Side, String, ExploreOptions), Failure> {
        let side = load_side(&args.input, &args.libs, args.json)?;
        let export = pick_export(
            args.export.as_ref(),
            &pure_exports(&side.program),
            "the program has",
            || format!("exports: {}", list_or_none(&all_exports(&side.program))),
        )?;
        let domain = args.domain.as_deref().map(parse_domain).transpose()?;
        let mut options = ExploreOptions {
            seed: resolve_seed(args.seed, "explore"),
            limits: args.limits.resolve(side.limits),
            domain,
            exhaustive: args.exhaustive,
            symbolic: args.symbolic,
            ..ExploreOptions::default()
        };
        if let Some(cases) = args.cases {
            options.cases = cases;
        }
        if let Some(states) = args.max_states {
            options.max_symbolic_states = states;
        }
        Ok((side, export, options))
    };
    let (side, export, options) = setup().map_err(|f| setup_failure(f, args.json))?;
    let report = morrow::explore_export(&side.program, side.sidecar.as_ref(), &export, &options)
        .map_err(|err| setup_failure(Failure::Error(err.to_string()), args.json))?;
    if args.json {
        let mut text = report.to_json();
        text.push('\n');
        report::stdout(&text)?;
    } else {
        report::stdout(&render_explore(args, &side, &export, &report))?;
    }
    match report.status {
        VerificationStatus::Inconclusive | VerificationStatus::Counterexample => {
            Err(Failure::Exit(1))
        }
        _ => Ok(()),
    }
}

const fn status_badge(status: VerificationStatus) -> &'static str {
    match status {
        VerificationStatus::Proven => {
            "[proven] every branch edge was reached or proven unreachable"
        }
        VerificationStatus::ExhaustiveWithinDomain => {
            "[exhaustive_within_domain] every input in the declared domain was run"
        }
        VerificationStatus::Searched => {
            "[searched] bounded search; uncovered edges are not proven unreachable"
        }
        VerificationStatus::Counterexample => "[counterexample] an input broke a property",
        VerificationStatus::Inconclusive => "[inconclusive] the search reached no conclusion",
    }
}

const fn kind_label(kind: BranchKind) -> &'static str {
    match kind {
        BranchKind::If => "if",
        BranchKind::MatchArm => "match_arm",
        BranchKind::While => "while",
        BranchKind::ShortCircuitAnd => "&&",
        BranchKind::ShortCircuitOr => "||",
        BranchKind::Synthetic => "jump",
    }
}

/// `file:line` of a branch: the input path for the root module, else the module name.
fn branch_location(args: &ExploreArgs, side: &Side, item: &BranchCoverageItem) -> String {
    let file = match (item.source.as_deref(), side.root.as_deref()) {
        (Some(source), Some(root)) if source == root => args.input.display().to_string(),
        (Some(source), _) => source.to_owned(),
        (None, _) => args.input.display().to_string(),
    };
    item.line.map_or_else(
        || format!("{file}:pc {}", item.pc),
        |line| format!("{file}:{line}"),
    )
}

fn edge_cell(
    status: BranchStatus,
    witness: Option<&Vec<HostValue>>,
    names: &[String],
    types: &morrow::TypeTable,
) -> String {
    match (status, witness) {
        (BranchStatus::UnreachableProven, _) => String::from("PROVEN UNREACHABLE"),
        (_, Some(args)) if args.is_empty() => String::from("reached ()"),
        (_, Some(args)) => inline_args(names, args, types),
        (_, None) => String::from("UNCOVERED"),
    }
}

fn render_explore(args: &ExploreArgs, side: &Side, export: &str, report: &ExploreReport) -> String {
    let names = param_names(side, export);
    let types = &side.program.types;
    let mut text = String::new();
    let _ = writeln!(
        text,
        "Exploring `{export}` in {} ({} executions).\n",
        args.input.display(),
        report.cases_run
    );
    let _ = writeln!(text, "Status:   {}", status_badge(report.status));
    let uncovered = report
        .total_edges
        .saturating_sub(report.reached_edges)
        .saturating_sub(report.proven_unreachable_edges);
    let _ = writeln!(
        text,
        "Coverage: {}/{} edges reached, {} proven unreachable, {uncovered} uncovered\n",
        report.reached_edges, report.total_edges, report.proven_unreachable_edges
    );
    if report.branches.is_empty() {
        text.push_str("The export has no branches.\n");
    } else {
        let rows: Vec<[String; 4]> = report
            .branches
            .iter()
            .map(|item| {
                [
                    branch_location(args, side, item),
                    kind_label(item.kind).to_owned(),
                    edge_cell(item.true_status, item.true_witness.as_ref(), &names, types),
                    edge_cell(
                        item.false_status,
                        item.false_witness.as_ref(),
                        &names,
                        types,
                    ),
                ]
            })
            .collect();
        let header = [
            String::from("location"),
            String::from("kind"),
            String::from("true"),
            String::from("false"),
        ];
        let width = |col: usize| {
            std::iter::once(&header)
                .chain(&rows)
                .filter_map(|row| row.get(col))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(0)
        };
        let (w0, w1, w2) = (width(0), width(1), width(2));
        for row in std::iter::once(&header).chain(&rows) {
            let [location, kind, yes, no] = row;
            let line = format!("  {location:<w0$}  {kind:<w1$}  {yes:<w2$}  {no}");
            let _ = writeln!(text, "{}", line.trim_end());
        }
    }
    if !report.traps_found.is_empty() {
        text.push_str("\nTraps found:\n");
        for trap in &report.traps_found {
            let file = args.input.display();
            let at = match (trap.func_name.as_deref(), trap.line) {
                (Some(func), Some(line)) => format!("{file}:{line} in {func}"),
                (None, Some(line)) => format!("{file}:{line}"),
                (Some(func), None) => format!("{file} in {func}"),
                (None, None) => file.to_string(),
            };
            let _ = writeln!(
                text,
                "  {at}: {} ({})\n      with {}",
                trap.message,
                trap.kind,
                inline_args(&names, &trap.args, types)
            );
        }
    }
    if let Some(note) = &report.note {
        let _ = writeln!(text, "\nNote: {note}");
    }
    if !args.symbolic && uncovered > 0 && report.status == VerificationStatus::Searched {
        text.push_str("Try --symbolic to prove which uncovered edges are unreachable.\n");
    }
    text
}

// -------------------------------------------------------------------------------------------
// morrow explore: state search
// -------------------------------------------------------------------------------------------

/// `morrow explore --step ... FILE`: exit 0 when every reachable state is fine, 1 for a
/// failing path or an inconclusive search, 2 for usage and load errors.
fn explore_states(args: &ExploreArgs, states: &StateArgs) -> Result<(), Failure> {
    let setup = || -> Result<(Side, StateSearchReport), Failure> {
        let side = load_side(&args.input, &args.libs, args.json)?;
        let actions = match (&states.actions, args.domain.as_deref()) {
            (Some(export), _) => ActionSource::Export(export.clone()),
            (None, Some(spec)) => ActionSource::Domain(parse_domain(spec)?),
            (None, None) => ActionSource::EveryValue,
        };
        let defaults = StateSearchOptions::default();
        let options = StateSearchOptions {
            init: states.init.clone().unwrap_or(defaults.init),
            step: states.step.clone().unwrap_or(defaults.step),
            rule: states.rule.clone(),
            actions,
            max_states: args.max_states.unwrap_or(defaults.max_states),
            limits: args.limits.resolve(side.limits),
        };
        let report = morrow::search_states(&side.program, &options)
            .map_err(|err| Failure::Error(err.to_string()))?;
        Ok((side, report))
    };
    let (side, report) = setup().map_err(|f| setup_failure(f, args.json))?;
    let saved = match (&states.save_test, &report.failure) {
        (Some(path), Some(_)) => Some(save_state_test(path, &side, &report)),
        _ => None,
    };
    if args.json {
        let mut text = report.to_json();
        text.push('\n');
        report::stdout(&text)?;
    } else {
        let mut text = render_states(args, states, &side, &report);
        if let Some(Ok(message)) = &saved {
            let _ = writeln!(text, "\n{message}");
        }
        report::stdout(&text)?;
    }
    match &saved {
        Some(Ok(message)) if args.json => report::stderr(&format!("{message}\n")),
        Some(Err(message)) => report::stderr(&format!("error: {message}\n")),
        _ => {}
    }
    if report.status == VerificationStatus::ExhaustiveWithinDomain {
        Ok(())
    } else {
        Err(Failure::Exit(1))
    }
}

fn save_state_test(path: &Path, side: &Side, report: &StateSearchReport) -> Result<String, String> {
    save_generated_test(
        path,
        &morrow::state_search::default_test_name(report),
        |name| morrow::generate_state_test(&side.program, report, name),
    )
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// The path as numbered actions, each followed by the state it leads to.
fn path_table(failure: &StateFailure, types: &morrow::TypeTable) -> String {
    let mut out = String::new();
    if let Some(start) = &failure.start {
        let _ = writeln!(out, "  start  {}", display_value(start, types));
    }
    for (i, step) in failure.path.iter().enumerate() {
        let _ = writeln!(
            out,
            "  {:>5}  {}",
            i.saturating_add(1),
            display_value(&step.action, types)
        );
        let _ = match &step.state {
            Some(state) => writeln!(out, "         {}", display_value(state, types)),
            None => writeln!(out, "         (trapped)"),
        };
    }
    out
}

fn render_states(
    args: &ExploreArgs,
    states: &StateArgs,
    side: &Side,
    report: &StateSearchReport,
) -> String {
    let file = args.input.display();
    let mut text = format!(
        "Exploring the states of `{}` in {file} ({} tried in every state).\n\n",
        report.step,
        count(report.actions, "action"),
    );
    let reached = format!(
        "{} and {} transition{}",
        count(report.states, "state"),
        report.transitions,
        if report.transitions == 1 { "" } else { "s" }
    );
    if let Some(failure) = &report.failure {
        let after = count(failure.path.len(), "action");
        let _ = match (&failure.kind, &report.rule) {
            (StateFailureKind::Trapped { export, trap }, _) => {
                let at = trap.frames.first().map_or_else(String::new, |f| {
                    format!(" in {}, line {}", f.func_name, f.line)
                });
                writeln!(
                    text,
                    "`{export}` traps after {after}: {} ({}{at}).",
                    trap.message, trap.kind
                )
            }
            (StateFailureKind::RuleBroken, rule) => writeln!(
                text,
                "`{}` is false after {after}.",
                rule.as_deref().unwrap_or("rule")
            ),
        };
        if !failure.path.is_empty() {
            text.push_str("No shorter path fails.\n");
        }
        text.push('\n');
        text.push_str(&path_table(failure, &side.program.types));
        let _ = writeln!(text, "\nSearched {reached} before this one.");
        // Only source files can take a test block.
        if states.save_test.is_none() && side.root.is_some() {
            let _ = writeln!(
                text,
                "Add --save-test {file} to keep this path as a regression test."
            );
        }
        return text;
    }
    let held = report.rule.as_ref().map_or_else(
        || String::from("No action traps"),
        |rule| format!("`{rule}` holds and no action traps"),
    );
    if report.status == VerificationStatus::ExhaustiveWithinDomain {
        let _ = writeln!(
            text,
            "{held} in every reachable state: {reached}.\n\
             This is exhaustive for the actions tried. Other actions were not checked."
        );
    } else {
        let _ = writeln!(
            text,
            "Inconclusive: the search stopped at its limit of {}.\n\
             {held} on any path of up to {}. Longer paths were not all checked.\n\n\
             Raise --max-states, or make the state space smaller: try fewer actions, or let\n\
             the step return None past a small bound. A counter that only grows never ends.",
            count(report.states, "state"),
            count(report.complete_depth, "action"),
        );
    }
    text
}
