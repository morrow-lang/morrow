//! `morrow profile`: deterministic per-function, per-stack, and per-line cost profiles of one
//! run (direct, or a recorded transcript replayed offline), HTML flame graphs, and CI diffs
//! between two profiles.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use morrow::profile::{format_bytes, percent_of};
use morrow::{
    FunctionDelta, HostValue, NoopHost, ProfileDiff, ProfileOptions, ProfileReport,
    ProfileThresholds, Program, Transcript, TypeRef,
};

use crate::args::{ProfileArgs, ProfileDiffArgs};
use crate::commands::{self, read_text};
use crate::report::{self, Failure, Stream};

/// ANSI styling, enabled only for a terminal without `NO_COLOR`.
#[derive(Clone, Copy)]
struct Paint {
    color: bool,
}

impl Paint {
    fn stdout() -> Self {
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

    fn red(self, text: &str) -> String {
        self.wrap("31", text)
    }

    fn green(self, text: &str) -> String {
        self.wrap("32", text)
    }

    fn bold(self, text: &str) -> String {
        self.wrap("1", text)
    }
}

/// Parse `--arg` values against the export's parameter types.
fn call_args(program: &Program, export: &str, raw: &[String]) -> Result<Vec<HostValue>, Failure> {
    let Some((_, func)) = program.find_export(export) else {
        return Err(commands::missing_export(program, export));
    };
    let params = func.sig.params.as_slice();
    if let [list_ty @ TypeRef::List(item)] = params
        && **item == TypeRef::String
    {
        let one_list = match raw {
            [single] => morrow::parse_typed_json_arg(program, list_ty, single).ok(),
            _ => None,
        };
        return Ok(vec![one_list.unwrap_or_else(|| {
            HostValue::List(raw.iter().cloned().map(HostValue::String).collect())
        })]);
    }
    if raw.len() != params.len() {
        return Err(Failure::Error(format!(
            "export `{export}` takes {} parameter(s) ({}), but {} `--arg` value(s) were given",
            params.len(),
            commands::type_list(program, params),
            raw.len()
        )));
    }
    params
        .iter()
        .zip(raw)
        .enumerate()
        .map(|(i, (ty, text))| {
            morrow::parse_typed_json_arg(program, ty, text).or_else(|err| {
                if *ty == TypeRef::String {
                    Ok(HostValue::String(text.clone()))
                } else {
                    Err(Failure::Error(format!(
                        "`--arg` #{} (`{text}`) is not a valid {}: {err}",
                        i.saturating_add(1),
                        ty.display_with(&program.types)
                    )))
                }
            })
        })
        .collect()
}

fn load_transcript(path: &Path) -> Result<Transcript, Failure> {
    let text = read_text(path)?;
    Transcript::from_json(&text)
        .map_err(|err| Failure::Error(format!("invalid transcript `{}`: {err}", path.display())))
}

fn load_profile(path: &Path) -> Result<ProfileReport, Failure> {
    let text = read_text(path)?;
    ProfileReport::from_json(&text)
        .map_err(|err| Failure::Error(format!("invalid profile `{}`: {err}", path.display())))
}

/// Profile the direct call described by `args`. Exports that can reach host functions are
/// refused: their replies would not be reproducible.
fn profile_direct(
    args: &ProfileArgs,
    program: &Program,
    base: morrow::Limits,
) -> Result<ProfileReport, Failure> {
    let Some((export_idx, _)) = program.find_export(&args.export) else {
        return Err(commands::missing_export(program, &args.export));
    };
    let externs: Vec<String> = program
        .reachable_externs(export_idx)
        .into_iter()
        .filter_map(|i| usize::try_from(i).ok())
        .filter_map(|i| program.externs.get(i))
        .map(|e| e.qualified_name.clone())
        .collect();
    if !externs.is_empty() {
        return Err(Failure::Error(format!(
            "export `{}` can call host functions ({}); record a run with \
             `morrow run --record <trace.json>` and profile it with `--replay <trace.json>`",
            args.export,
            externs.join(", ")
        )));
    }
    let call_args = call_args(program, &args.export, &args.args)?;
    let limits = args.limits.resolve(base);
    morrow::profile_run(
        program,
        &mut NoopHost,
        &args.export,
        &call_args,
        limits,
        ProfileOptions::default(),
    )
    .map_err(|err| Failure::Error(err.to_string()))
}

/// `morrow profile`.
pub fn profile(args: &ProfileArgs) -> Result<(), Failure> {
    let loaded = commands::load_program(&args.input, &args.libs, args.json)?;
    let program = &*loaded.program;
    let report = match &args.replay {
        Some(path) => {
            let transcript = load_transcript(path)?;
            morrow::profile_transcript(program, &transcript, ProfileOptions::default())
                .map_err(|err| Failure::Error(format!("`{}`: {err}", path.display())))?
        }
        None => profile_direct(args, program, loaded.limits)?,
    };
    if let Some(path) = &args.html {
        fs::write(path, morrow::render_flamegraph_html(&report))
            .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))?;
    }
    if args.json {
        report::stdout(&report.to_json())?;
        if let Some(path) = &args.html {
            report::stderr(&format!("wrote flame graph to {}\n", path.display()));
        }
        return Ok(());
    }
    let mut out = render_profile(&report, args.top, args.lines, loaded.sources.as_ref());
    if let Some(path) = &args.html {
        let _ = writeln!(out, "\nwrote flame graph to {}", path.display());
    }
    report::stdout(&out)
}

/// A right-aligned text table.
struct Table {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn new(header: &[&str]) -> Self {
        Self {
            header: header.iter().map(|h| (*h).to_owned()).collect(),
            rows: Vec::new(),
        }
    }

    fn row(&mut self, cells: Vec<String>) {
        self.rows.push(cells);
    }

    /// Left-align the label and optional source excerpt. Right-align metrics.
    fn render(&self, out: &mut String) {
        let mut widths: Vec<usize> = self.header.iter().map(|h| h.chars().count()).collect();
        for row in &self.rows {
            for (i, cell) in row.iter().enumerate() {
                if let Some(w) = widths.get_mut(i) {
                    *w = (*w).max(cell.chars().count());
                }
            }
        }
        let line = |out: &mut String, cells: &[String]| {
            let mut text = String::new();
            for (i, cell) in cells.iter().enumerate() {
                let width = widths.get(i).copied().unwrap_or(0);
                if self.header.get(i).is_some_and(|h| h == "source") {
                    let _ = write!(text, "  {cell}");
                } else if i == 0 {
                    let _ = write!(text, "{cell:<width$}");
                } else {
                    let _ = write!(text, "  {cell:>width$}");
                }
            }
            out.push_str(text.trim_end());
            out.push('\n');
        };
        line(out, &self.header);
        for row in &self.rows {
            line(out, row);
        }
    }
}

// Source comes only from this compilation. Never open a path from bytecode
// or a transcript. Cache the line index once per module in the displayed rows.
fn excerpt(line: &str) -> String {
    let mut chars = line.trim().chars();
    let mut out: String = chars
        .by_ref()
        .take(96)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn render_profile(
    report: &ProfileReport,
    top: usize,
    lines: bool,
    sources: Option<&morrow::SourceSet>,
) -> String {
    let mut out = String::new();
    let args = if report.args.is_empty() {
        String::new()
    } else {
        format!("({})", report.args.join(", "))
    };
    let mode = match report.mode {
        morrow::ProfileMode::Run => "direct run",
        morrow::ProfileMode::Replay => "replayed transcript",
    };
    let _ = writeln!(out, "profile of `{}{args}` ({mode})", report.export);
    let _ = writeln!(
        out,
        "outcome {} · fuel {} · peak memory {} · {} instructions · {} host call(s)\n",
        report.outcome.describe(),
        report.total_fuel,
        format_bytes(report.mem_peak),
        report.instructions,
        report.host_calls
    );
    let total = report.total_fuel;
    let mut table = Table::new(&[
        "function",
        "calls",
        "self fuel",
        "self %",
        "incl fuel",
        "incl %",
        "alloc",
        "peak live",
    ]);
    for f in report.functions.iter().take(top) {
        table.row(vec![
            f.name.clone(),
            f.calls.to_string(),
            f.self_fuel.to_string(),
            percent_of(f.self_fuel, total),
            f.inclusive_fuel.to_string(),
            percent_of(f.inclusive_fuel, total),
            format_bytes(f.alloc_bytes),
            format_bytes(f.peak_live_bytes),
        ]);
    }
    table.render(&mut out);
    let hidden = report.functions.len().saturating_sub(top);
    if hidden > 0 {
        let _ = writeln!(out, "… {hidden} more function(s); raise --top to see them");
    }
    if lines {
        out.push_str("\nhot lines\n");
        let mut header = vec!["line", "fuel", "%", "instructions", "alloc"];
        if sources.is_some() {
            header.push("source");
        }
        let mut indices = BTreeMap::new();
        let mut table = Table::new(&header);
        for l in report.lines.iter().take(top) {
            let mut cells = vec![
                format!("{}:{}", l.source, l.line),
                l.fuel.to_string(),
                percent_of(l.fuel, total),
                l.steps.to_string(),
                format_bytes(l.alloc_bytes),
            ];
            if let Some(set) = sources {
                let index = indices.entry(l.source.as_str()).or_insert_with(|| {
                    set.get_by_name(&l.source)
                        .map(|file| file.text.as_str())
                        .or_else(|| morrow_std::get(&l.source))
                        .map(|text| text.lines().collect::<Vec<_>>())
                        .unwrap_or_default()
                });
                let line = l
                    .line
                    .checked_sub(1)
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| index.get(i))
                    .copied()
                    .unwrap_or_default();
                cells.push(excerpt(line));
            }
            table.row(cells);
        }
        table.render(&mut out);
    }
    out
}

/// `morrow profile --diff`.
pub fn profile_diff(args: &ProfileDiffArgs) -> Result<(), Failure> {
    let base = load_profile(&args.base)?;
    let head = load_profile(&args.head)?;
    let thresholds = ProfileThresholds {
        max_fuel_regression: args.max_fuel_regression,
        max_memory_regression: args.max_memory_regression,
    };
    let diff = morrow::diff_profiles(&base, &head, thresholds);
    if args.json {
        report::stdout(&diff.to_json())?;
    } else {
        report::stdout(&render_diff(&diff, args, Paint::stdout()))?;
    }
    if diff.ok {
        Ok(())
    } else {
        Err(Failure::Reported)
    }
}

fn delta_cells(d: &FunctionDelta) -> Vec<String> {
    let pct = d.inclusive_fuel.pct.map_or_else(
        || String::from("n/a"),
        |p| format!("{}%", p.signed_decimal()),
    );
    let sign = |n: i64| {
        if n > 0 {
            format!("+{n}")
        } else {
            n.to_string()
        }
    };
    vec![
        d.name.clone(),
        d.change.as_str().to_owned(),
        format!("{} -> {}", d.inclusive_fuel.old, d.inclusive_fuel.new),
        sign(d.inclusive_fuel.delta),
        pct,
        sign(d.self_fuel.delta),
        sign(d.calls.delta),
        sign(d.peak_live_bytes.delta),
    ]
}

const DELTA_HEADER: [&str; 8] = [
    "function",
    "change",
    "incl fuel",
    "Δ incl",
    "Δ %",
    "Δ self",
    "Δ calls",
    "Δ peak B",
];

fn render_diff(diff: &ProfileDiff, args: &ProfileDiffArgs, paint: Paint) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "profile diff: {} -> {}",
        args.base.display(),
        args.head.display()
    );
    if diff.base_export != diff.head_export {
        let _ = writeln!(
            out,
            "note: exports differ (`{}` vs `{}`)",
            diff.base_export, diff.head_export
        );
    }
    if !diff.same_program {
        out.push_str("note: the profiles come from different program builds\n");
    }
    let budget =
        |pct: Option<morrow::Percent>| pct.map_or_else(String::new, |p| format!(" (budget +{p})"));
    let fuel = format!(
        "fuel     {}{}",
        diff.fuel.describe(),
        budget(diff.thresholds.max_fuel_regression)
    );
    let memory = format!(
        "memory   {}{}",
        diff.memory.describe(),
        budget(diff.thresholds.max_memory_regression)
    );
    let flag = |text: String, over: bool| {
        if over {
            format!("{}  {}", paint.red(&text), paint.red("over budget"))
        } else {
            text
        }
    };
    let _ = writeln!(out, "  {}", flag(fuel, diff.fuel_regressed));
    let _ = writeln!(out, "  {}", flag(memory, diff.memory_regressed));
    let _ = writeln!(out, "  instr    {}", diff.instructions.describe());
    for (title, deltas) in [
        ("regressions", &diff.regressions),
        ("improvements", &diff.improvements),
    ] {
        if deltas.is_empty() {
            continue;
        }
        let _ = writeln!(out, "\n{} ({})", paint.bold(title), deltas.len());
        let mut table = Table::new(&DELTA_HEADER);
        for d in deltas.iter().take(args.top) {
            table.row(delta_cells(d));
        }
        table.render(&mut out);
        let hidden = deltas.len().saturating_sub(args.top);
        if hidden > 0 {
            let _ = writeln!(out, "… {hidden} more");
        }
    }
    if diff.unchanged > 0 {
        let _ = writeln!(out, "\n{} function(s) unchanged", diff.unchanged);
    }
    let verdict = if diff.ok {
        paint.green("ok")
    } else {
        paint.red("REGRESSED")
    };
    let _ = writeln!(out, "\nverdict: {verdict}");
    out
}
