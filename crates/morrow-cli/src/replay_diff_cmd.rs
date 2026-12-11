//! `morrow test --replay` and `morrow replay --diff`: regression replay of recorded production
//! transcripts against the current program, and structured diffs between runs.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use morrow::{
    CostDelta, HostValue, RecordedCall, RecordedOutcome, RegressionOptions, RegressionReport,
    Transcript, TranscriptDiff, TrapLocation,
};
use morrow_core::json::JsonWriter;

use crate::args::{GateArgs, LimitArgs, ReplayDiffArgs, TestReplayArgs};
use crate::commands::{self, read_text};
use crate::report::{self, Failure, Stream};

/// ANSI styling, enabled only for a terminal without `NO_COLOR`.
#[derive(Clone, Copy)]
pub struct Paint {
    color: bool,
}

impl Paint {
    pub fn stdout() -> Self {
        Self {
            color: report::render_options(Stream::Stdout).color,
        }
    }

    fn wrap(self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    pub fn red(self, text: &str) -> String {
        self.wrap("31", text)
    }

    pub fn green(self, text: &str) -> String {
        self.wrap("32", text)
    }

    pub fn yellow(self, text: &str) -> String {
        self.wrap("33", text)
    }

    pub fn bold(self, text: &str) -> String {
        self.wrap("1", text)
    }
}

const fn options(gate: GateArgs) -> RegressionOptions {
    RegressionOptions {
        limits: None,
        allow_output_change: gate.allow_output_change,
        max_fuel_regression: gate.max_fuel_regression,
        max_memory_regression: gate.max_memory_regression,
    }
}

pub fn load_transcript(path: &Path) -> Result<Transcript, String> {
    let text = read_text(path).map_err(|failure| match failure {
        Failure::Error(message) => message,
        Failure::Reported | Failure::Exit(_) => format!("cannot read `{}`", path.display()),
    })?;
    Transcript::from_json(&text)
        .map_err(|err| format!("invalid transcript `{}`: {err}", path.display()))
}

pub fn describe_outcome(outcome: &RecordedOutcome) -> String {
    match outcome {
        RecordedOutcome::Value(value) => value.format_canonical(),
        RecordedOutcome::Trap { kind, message } => format!("trap {kind}: {message}"),
    }
}

pub fn describe_call(call: &RecordedCall) -> String {
    let args: Vec<String> = call.args.iter().map(HostValue::format_canonical).collect();
    let reply = match &call.reply {
        Ok(value) => value.format_canonical(),
        Err(message) => format!("error {}", report::json_str(message)),
    };
    let mut text = format!("{}({}) -> {reply}", call.extern_name, args.join(", "));
    if call.host_fuel > 0 {
        let _ = write!(text, " [host fuel {}]", call.host_fuel);
    }
    text
}

fn describe_location(location: Option<&TrapLocation>) -> String {
    location.map_or_else(|| String::from("not recorded"), ToString::to_string)
}

/// `fuel     old -> new (+d, +p%)`, flagged when over `budget`.
fn cost_line(out: &mut String, paint: Paint, label: &str, cost: &CostDelta, over: bool) {
    let text = cost.describe();
    let text = if over {
        paint.red(&text)
    } else if cost.delta < 0 {
        paint.green(&text)
    } else if cost.delta > 0 {
        paint.yellow(&text)
    } else {
        text
    };
    let _ = write!(out, "    {label:<9}{text}");
    if over {
        let _ = write!(out, "  {}", paint.red("over budget"));
    }
    out.push('\n');
}

// -------------------------------------------------------------------------------------------
// morrow test --replay
// -------------------------------------------------------------------------------------------

/// The script to replay against: the argument, or the single entry of the nearest
/// `morrow.toml`.
pub fn resolve_script(input: Option<&Path>) -> Result<PathBuf, Failure> {
    if let Some(path) = input {
        return Ok(path.to_path_buf());
    }
    let manifest_path = morrow_project::find_manifest(Path::new(".")).ok_or_else(|| {
        Failure::Error(String::from(
            "no script given and no morrow.toml found; pass the script to replay against",
        ))
    })?;
    let manifest =
        morrow_project::load_manifest(&manifest_path).map_err(|err| Failure::Error(err.message))?;
    match manifest.entries.as_slice() {
        [entry] => Ok(manifest.root_dir.join(entry)),
        entries => Err(Failure::Error(format!(
            "no script given and `{}` declares {} entries; pass the script to replay against",
            manifest_path.display(),
            entries.len()
        ))),
    }
}

/// One transcript file, or every `*.json` file directly inside a directory, sorted.
pub fn collect_traces(path: &Path) -> Result<Vec<PathBuf>, Failure> {
    if !path.is_dir() {
        return Ok(vec![path.to_path_buf()]);
    }
    let read_err =
        |err: std::io::Error| Failure::Error(format!("cannot read `{}`: {err}", path.display()));
    let mut traces = Vec::new();
    for entry in fs::read_dir(path).map_err(read_err)? {
        let file = entry.map_err(read_err)?.path();
        if file.is_file() && file.extension().is_some_and(|ext| ext == "json") {
            traces.push(file);
        }
    }
    traces.sort();
    if traces.is_empty() {
        return Err(Failure::Error(format!(
            "no *.json transcripts in `{}`",
            path.display()
        )));
    }
    Ok(traces)
}

struct TraceRun {
    path: PathBuf,
    result: Result<RegressionReport, String>,
}

impl TraceRun {
    fn ok(&self) -> bool {
        self.result.as_ref().is_ok_and(|report| report.ok)
    }
}

/// Short verdict for one regression report.
const fn verdict(report: &RegressionReport) -> &'static str {
    if report.ok {
        if report.outcome_changed {
            "ok (output change allowed)"
        } else {
            "ok"
        }
    } else if report.calls.divergence.is_some() {
        "MISMATCH"
    } else if report.outcome_changed {
        "CHANGED"
    } else {
        "REGRESSED"
    }
}

fn render_report(out: &mut String, paint: Paint, report: &RegressionReport) {
    if report.outcome_changed {
        let _ = writeln!(
            out,
            "    {:<9}{} {} -> {}",
            "output",
            paint.yellow("changed:"),
            paint.red(&describe_outcome(&report.original.outcome)),
            paint.green(&describe_outcome(&report.new.outcome))
        );
    } else {
        let _ = writeln!(
            out,
            "    {:<9}unchanged: {}",
            "output",
            describe_outcome(&report.new.outcome)
        );
    }
    let old_loc = report.original.location.as_ref();
    let new_loc = report.new.location.as_ref();
    if new_loc.is_some() || old_loc.is_some() {
        if old_loc == new_loc {
            let _ = writeln!(out, "    {:<9}{}", "trap at", describe_location(new_loc));
        } else {
            let _ = writeln!(
                out,
                "    {:<9}{} -> {}",
                "trap at",
                describe_location(old_loc),
                describe_location(new_loc)
            );
        }
    }
    let _ = write!(
        out,
        "    {:<9}{}/{} matched",
        "calls", report.calls.matched, report.calls.recorded
    );
    if let Some(divergence) = &report.calls.divergence {
        let _ = write!(out, "; {}", paint.red(&divergence.to_string()));
    }
    out.push('\n');
    cost_line(out, paint, "fuel", &report.fuel, report.fuel_regressed);
    cost_line(
        out,
        paint,
        "memory",
        &report.memory,
        report.memory_regressed,
    );
    if report.limits_changed {
        let _ = writeln!(out, "    {:<9}overridden", "limits");
    }
}

fn limit_override(limits: LimitArgs, transcript: &Transcript) -> Option<morrow::Limits> {
    (limits != LimitArgs::default()).then(|| limits.resolve(transcript.limits))
}

/// `morrow test --replay <trace|dir> [script]`.
pub fn test_replay(args: &TestReplayArgs) -> Result<(), Failure> {
    let script = resolve_script(args.input.as_deref())?;
    let traces = collect_traces(&args.traces)?;
    let loaded = commands::load_program(&script, &args.libs, args.json)?;
    let runs: Vec<TraceRun> = traces
        .into_iter()
        .map(|path| {
            let result = load_transcript(&path).and_then(|transcript| {
                let options = RegressionOptions {
                    limits: limit_override(args.limits, &transcript),
                    ..options(args.gate)
                };
                morrow::replay_regression(&loaded.program, &transcript, &options)
                    .map_err(|err| err.to_string())
            });
            TraceRun { path, result }
        })
        .collect();
    let passed = runs.iter().filter(|run| run.ok()).count();
    let failed = runs.len().saturating_sub(passed);

    if args.json {
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":");
        w.push_bool(failed == 0);
        w.push_raw(",\"script\":");
        w.push_str(&script.display().to_string());
        w.push_raw(",\"passed\":");
        w.push_u64(u64::try_from(passed).unwrap_or(u64::MAX));
        w.push_raw(",\"failed\":");
        w.push_u64(u64::try_from(failed).unwrap_or(u64::MAX));
        w.push_raw(",\"traces\":[");
        for (i, run) in runs.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"trace\":");
            w.push_str(&run.path.display().to_string());
            match &run.result {
                Ok(report) => {
                    w.push_raw(",\"ok\":");
                    w.push_bool(report.ok);
                    w.push_raw(",\"report\":");
                    report.write_json(&mut w);
                }
                Err(message) => {
                    w.push_raw(",\"ok\":false,\"error\":");
                    w.push_str(message);
                }
            }
            w.push_char('}');
        }
        w.push_raw("]}\n");
        report::stdout(w.as_str())?;
    } else {
        let paint = Paint::stdout();
        let mut out = format!(
            "replaying {} against {}\n",
            report::plural(runs.len(), "trace"),
            script.display()
        );
        for run in &runs {
            let _ = write!(out, "trace {} ... ", run.path.display());
            match &run.result {
                Ok(report) => {
                    let label = verdict(report);
                    let label = if report.ok {
                        paint.green(label)
                    } else {
                        paint.red(label)
                    };
                    let _ = writeln!(out, "{label}");
                    render_report(&mut out, paint, report);
                }
                Err(message) => {
                    let _ = writeln!(out, "{}", paint.red("ERROR"));
                    let _ = writeln!(out, "    {message}");
                }
            }
        }
        let summary = if failed == 0 {
            paint.green("ok")
        } else {
            paint.red("FAILED")
        };
        let _ = writeln!(
            out,
            "\nreplay result: {summary}. {passed} passed; {failed} failed"
        );
        report::stdout(&out)?;
    }
    if failed == 0 {
        Ok(())
    } else {
        Err(Failure::Reported)
    }
}

// -------------------------------------------------------------------------------------------
// morrow replay --diff
// -------------------------------------------------------------------------------------------

fn is_transcript(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

/// Gate verdict for two recorded transcripts, mirroring a regression report's `ok`.
fn transcripts_ok(diff: &TranscriptDiff, gate: GateArgs) -> bool {
    !diff.export_changed
        && !diff.args_changed
        && diff.first_divergence.is_none()
        && (!diff.outcome_changed || gate.allow_output_change)
        && !gate
            .max_fuel_regression
            .is_some_and(|max| diff.fuel.exceeds(max))
        && !gate
            .max_memory_regression
            .is_some_and(|max| diff.memory.exceeds(max))
}

fn render_diff(
    out: &mut String,
    paint: Paint,
    diff: &TranscriptDiff,
    gate: GateArgs,
    regression: Option<&RegressionReport>,
) {
    if diff.export_changed {
        let _ = writeln!(
            out,
            "    {:<9}{} -> {}",
            "export",
            paint.red(&diff.old_export),
            paint.green(&diff.new_export)
        );
    } else {
        let _ = writeln!(out, "    {:<9}{}", "export", diff.new_export);
    }
    if diff.args_changed {
        let _ = writeln!(out, "    {:<9}{}", "args", paint.yellow("changed"));
    }
    if diff.limits_changed {
        let _ = writeln!(out, "    {:<9}{}", "limits", paint.yellow("changed"));
    }
    if diff.outcome_changed {
        let _ = writeln!(
            out,
            "    {:<9}{}\n    {:<9}{} {}\n    {:<9}{} {}",
            "outcome",
            paint.yellow("changed"),
            "",
            paint.red("-"),
            paint.red(&describe_outcome(&diff.old_outcome)),
            "",
            paint.green("+"),
            paint.green(&describe_outcome(&diff.new_outcome))
        );
    } else {
        let _ = writeln!(
            out,
            "    {:<9}unchanged: {}",
            "outcome",
            describe_outcome(&diff.new_outcome)
        );
    }
    let old_loc = diff.old_location.as_ref();
    let new_loc = diff.new_location.as_ref();
    if old_loc.is_some() || new_loc.is_some() {
        let marker = if diff.location_changed() {
            paint.yellow(" (moved)")
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "    {:<9}{} -> {}{marker}",
            "trap at",
            describe_location(old_loc),
            describe_location(new_loc)
        );
    }
    match &diff.first_divergence {
        None => {
            let _ = writeln!(
                out,
                "    {:<9}{} -> {}, identical sequence",
                "calls", diff.old_calls, diff.new_calls
            );
        }
        Some(first) => {
            let _ = writeln!(
                out,
                "    {:<9}{} -> {}, first divergence at #{} ({})",
                "calls",
                diff.old_calls,
                diff.new_calls,
                first.index,
                paint.yellow(first.kind.as_str())
            );
            let old = first
                .old
                .as_ref()
                .map_or_else(|| String::from("(no call)"), describe_call);
            let new = first
                .new
                .as_ref()
                .map_or_else(|| String::from("(no call)"), describe_call);
            let _ = writeln!(out, "    {:<9}{}", "", paint.red(&format!("- {old}")));
            let _ = writeln!(out, "    {:<9}{}", "", paint.green(&format!("+ {new}")));
        }
    }
    let fuel_over = gate
        .max_fuel_regression
        .is_some_and(|max| diff.fuel.exceeds(max));
    let memory_over = gate
        .max_memory_regression
        .is_some_and(|max| diff.memory.exceeds(max));
    cost_line(out, paint, "fuel", &diff.fuel, fuel_over);
    cost_line(out, paint, "memory", &diff.memory, memory_over);
    if let Some(report) = regression {
        let _ = write!(out, "    {:<9}{}", "status", report.status);
        if let Some(divergence) = &report.calls.divergence {
            let _ = write!(out, ": {}", paint.red(&divergence.to_string()));
        }
        out.push('\n');
    }
}

/// `morrow replay --diff <old> <new>`.
pub fn replay_diff(args: &ReplayDiffArgs) -> Result<(), Failure> {
    let (trace_path, program_path, old_name, new_name) =
        match (is_transcript(&args.old), is_transcript(&args.new)) {
            (true, true) => {
                let old = load_transcript(&args.old).map_err(Failure::Error)?;
                let new = load_transcript(&args.new).map_err(Failure::Error)?;
                let diff = morrow::diff_transcripts(&old, &new);
                let ok = transcripts_ok(&diff, args.gate);
                return finish_diff(
                    args,
                    &args.old.display().to_string(),
                    &args.new.display().to_string(),
                    &diff,
                    None,
                    ok,
                );
            }
            (false, true) => (
                &args.new,
                &args.old,
                args.new.display().to_string(),
                format!("{} (current run)", args.old.display()),
            ),
            (true, false) => (
                &args.old,
                &args.new,
                args.old.display().to_string(),
                format!("{} (current run)", args.new.display()),
            ),
            (false, false) => {
                return Err(Failure::Error(String::from(
                    "`--diff` needs at least one transcript (.json): \
                     <old.json> <new.json> or <file.mr> <transcript.json>",
                )));
            }
        };
    let transcript = load_transcript(trace_path).map_err(Failure::Error)?;
    let loaded = commands::load_program(program_path, &args.libs, args.json)?;
    let report = morrow::replay_regression(&loaded.program, &transcript, &options(args.gate))
        .map_err(|err| Failure::Error(err.to_string()))?;
    let diff = report.diff(&transcript);
    finish_diff(args, &old_name, &new_name, &diff, Some(&report), report.ok)
}

fn finish_diff(
    args: &ReplayDiffArgs,
    old_name: &str,
    new_name: &str,
    diff: &TranscriptDiff,
    regression: Option<&RegressionReport>,
    ok: bool,
) -> Result<(), Failure> {
    if args.json {
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":");
        w.push_bool(ok);
        w.push_raw(",\"mode\":");
        w.push_str(if regression.is_some() {
            "program"
        } else {
            "transcripts"
        });
        w.push_raw(",\"old\":");
        w.push_str(old_name);
        w.push_raw(",\"new\":");
        w.push_str(new_name);
        w.push_raw(",\"diff\":");
        diff.write_json(&mut w);
        if let Some(report) = regression {
            w.push_raw(",\"regression\":");
            report.write_json(&mut w);
        }
        w.push_raw("}\n");
        report::stdout(w.as_str())?;
    } else {
        let paint = Paint::stdout();
        let mut out = format!(
            "{}\n{}\n",
            paint.bold(&format!("--- {old_name}")),
            paint.bold(&format!("+++ {new_name}"))
        );
        render_diff(&mut out, paint, diff, args.gate, regression);
        let result = if diff.is_identical() {
            paint.green("identical")
        } else if ok {
            paint.green("ok")
        } else {
            paint.red("FAILED")
        };
        let _ = writeln!(out, "\ndiff result: {result}");
        report::stdout(&out)?;
    }
    if ok { Ok(()) } else { Err(Failure::Reported) }
}
