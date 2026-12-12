//! `morrow impact`: replay recorded production runs against a changed script, offline, and
//! report grouped behavior changes, their causes, and permission changes.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use morrow::{
    CauseKind, CompileOptions, DebugSidecar, ImpactBaseline, ImpactChangeKind, ImpactGroup,
    ImpactOptions, ImpactReport, Limits, NamedTranscript, PermissionStatus, Program, ReachSnapshot,
    SourceSet, SourceSite, TestGenOptions, analyze_impact, append_test_to_module, describe_group,
    test_from_transcript,
};
use morrow_core::json::JsonWriter;

use crate::args::{ImpactAction, ImpactArgs, ImpactFailOn, Lib, LimitArgs};
use crate::commands::{self, discover, read_text};
use crate::replay_diff_cmd::{
    Paint, collect_traces, describe_call, describe_outcome, load_transcript, resolve_script,
};
use crate::report::{self, Failure};

/// The compiled candidate with what is needed to explain its changes.
struct Candidate {
    program: Arc<Program>,
    sidecar: Option<DebugSidecar>,
    sources: Option<SourceSet>,
}

enum Baseline {
    Program(Arc<Program>),
    Reach(ReachSnapshot),
}

impl Baseline {
    fn as_impact(&self) -> ImpactBaseline<'_> {
        match self {
            Self::Program(program) => ImpactBaseline::Program(program),
            Self::Reach(snapshot) => ImpactBaseline::Reach(snapshot),
        }
    }
}

fn is_bytecode(path: &Path, bytes: &[u8]) -> bool {
    bytes.starts_with(b"MRBC") || path.extension().is_some_and(|ext| ext == "mrb")
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, Failure> {
    fs::read(path).map_err(|err| Failure::Error(format!("cannot read `{}`: {err}", path.display())))
}

/// Compile a `.mr` candidate with its debug sidecar, or decode a `.mrb` one (no provenance).
fn load_candidate(input: &Path, libs: &[Lib], json: bool) -> Result<Candidate, Failure> {
    let bytes = read_bytes(input)?;
    if is_bytecode(input, &bytes) {
        let loaded = commands::load_program(input, libs, json)?;
        return Ok(Candidate {
            program: loaded.program,
            sidecar: None,
            sources: None,
        });
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Failure::Error(format!("`{}` is not valid UTF-8", input.display())))?;
    let (set, root, _) = discover(input, &text, libs)?;
    match morrow::compile_with_debug_sidecar(&set, &root, &CompileOptions::default()) {
        Ok((program, sources, sidecar)) => Ok(Candidate {
            program,
            sidecar: Some(sidecar),
            sources: Some(sources),
        }),
        Err(err) => {
            let (diags, sources) = err.into_parts();
            report::diagnostics(&diags, &sources, json, "compile");
            Err(Failure::Reported)
        }
    }
}

/// A saved `reach --json` snapshot, `.mrb` bytecode, or `.mr` source compiled with `libs`.
fn load_baseline(path: &Path, libs: &[Lib], json: bool) -> Result<Baseline, Failure> {
    let bytes = read_bytes(path)?;
    let looks_json = path.extension().is_some_and(|ext| ext == "json")
        || bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{');
    if looks_json {
        let text = String::from_utf8(bytes)
            .map_err(|_| Failure::Error(format!("`{}` is not valid UTF-8", path.display())))?;
        return ReachSnapshot::from_json(&text)
            .map(Baseline::Reach)
            .map_err(|err| {
                Failure::Error(format!(
                    "invalid reach snapshot `{}`: {err}",
                    path.display()
                ))
            });
    }
    let libs = if is_bytecode(path, &bytes) { &[] } else { libs };
    let loaded = commands::load_program(path, libs, json)?;
    Ok(Baseline::Program(loaded.program))
}

fn load_traces(against: &Path) -> Result<Vec<NamedTranscript>, Failure> {
    collect_traces(against)?
        .into_iter()
        .map(|path| {
            let transcript = load_transcript(&path).map_err(Failure::Error)?;
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            Ok(NamedTranscript { name, transcript })
        })
        .collect()
}

/// `--fuel`, `--memory`, and `--depth` for every trace, or `None` to keep the recorded limits.
fn limit_override(limits: LimitArgs) -> Option<Limits> {
    (limits != LimitArgs::default()).then(|| limits.resolve(Limits::default()))
}

/// Module name to the file name shown in locations.
struct FileNames(BTreeMap<String, String>);

impl FileNames {
    fn new(sources: Option<&SourceSet>) -> Self {
        let mut names = BTreeMap::new();
        for file in sources.map_or(&[][..], SourceSet::files) {
            if let Some(origin) = &file.origin {
                let short = Path::new(origin).file_name().map_or_else(
                    || origin.clone(),
                    |name| name.to_string_lossy().into_owned(),
                );
                names.insert(file.name.clone(), short);
            }
        }
        Self(names)
    }

    fn file(&self, module: &str) -> String {
        self.0
            .get(module)
            .cloned()
            .unwrap_or_else(|| format!("{module}.mr"))
    }

    fn at(&self, site: &SourceSite) -> String {
        if site.line == 0 {
            self.file(&site.source)
        } else {
            format!("{}:{}", self.file(&site.source), site.line)
        }
    }
}

/// `morrow impact`.
pub fn impact(args: &ImpactArgs) -> Result<(), Failure> {
    let script = resolve_script(args.input.as_deref())?;
    let traces = load_traces(&args.against)?;
    let candidate = load_candidate(&script, &args.libs, args.json)?;
    let baseline = args
        .baseline
        .as_deref()
        .map(|path| load_baseline(path, &args.libs, args.json))
        .transpose()?;
    let options = ImpactOptions {
        limits: limit_override(args.limits),
        sources: candidate.sources.clone().map(Arc::new),
        ..ImpactOptions::default()
    };
    let report = analyze_impact(
        &candidate.program,
        candidate.sidecar.as_ref(),
        baseline
            .as_ref()
            .map_or(ImpactBaseline::None, Baseline::as_impact),
        &traces,
        &options,
    );
    let files = FileNames::new(candidate.sources.as_ref());
    match &args.action {
        ImpactAction::Report => {
            if args.json {
                let mut text = report.to_json();
                text.push('\n');
                report::stdout(&text)?;
            } else {
                report::stdout(&render_report(&report, &files, Paint::stdout()))?;
            }
            if gate_failed(&report, args.fail_on) {
                Err(Failure::Exit(1))
            } else {
                Ok(())
            }
        }
        ImpactAction::Inspect(id) => {
            let group = find_group(&report, id)?;
            let named = trace_of(&traces, group)?;
            if args.json {
                let mut w = JsonWriter::new();
                w.push_raw("{\"group\":");
                group.write_json(&mut w);
                w.push_raw(",\"trace\":");
                w.push_str(&named.name);
                w.push_raw(",\"transcript\":");
                w.push_raw(named.transcript.to_json().trim_end());
                w.push_raw("}\n");
                report::stdout(w.as_str())
            } else {
                report::stdout(&render_inspect(
                    &report,
                    group,
                    named,
                    &files,
                    Paint::stdout(),
                ))
            }
        }
        ImpactAction::SaveTest { group: id, out } => {
            let group = find_group(&report, id)?;
            let named = trace_of(&traces, group)?;
            // The recorded run belongs to the baseline program; without one, the candidate's
            // types spell the literals and the recorded call assertions guard the behavior.
            let program = match &baseline {
                Some(Baseline::Program(program)) => program,
                _ => &candidate.program,
            };
            save_test(args, program, group, named, out.as_deref())
        }
    }
}

const fn gate_failed(report: &ImpactReport, fail_on: ImpactFailOn) -> bool {
    let behavior = report.behavior_changed();
    let permissions = report.permissions.widens();
    match fail_on {
        ImpactFailOn::Behavior => behavior,
        ImpactFailOn::Permissions => permissions,
        ImpactFailOn::Any => behavior || permissions,
        ImpactFailOn::None => false,
    }
}

fn find_group<'r>(report: &'r ImpactReport, id: &str) -> Result<&'r ImpactGroup, Failure> {
    report.group(id).ok_or_else(|| {
        let known = if report.groups.is_empty() {
            String::from("no behavior changed, so there are no groups")
        } else {
            let ids: Vec<&str> = report.groups.iter().map(|g| g.id.as_str()).collect();
            format!("groups: {}", ids.join(", "))
        };
        Failure::Error(format!("no impact group `{id}` ({known})"))
    })
}

fn trace_of<'t>(
    traces: &'t [NamedTranscript],
    group: &ImpactGroup,
) -> Result<&'t NamedTranscript, Failure> {
    traces
        .get(group.representative_transcript_index)
        .ok_or_else(|| Failure::Error(format!("group `{}` has no representative run", group.id)))
}

fn save_test(
    args: &ImpactArgs,
    program: &Program,
    group: &ImpactGroup,
    named: &NamedTranscript,
    out: Option<&Path>,
) -> Result<(), Failure> {
    let existing = match out {
        Some(path) if path.exists() => read_text(path)?,
        _ => String::new(),
    };
    let base = format!(
        "impact {}: {} ({})",
        group.id,
        describe_group(group),
        named.name
    );
    let options = TestGenOptions {
        test_name: commands::TestNames::from_source(&existing).claim(&base),
        ..TestGenOptions::default()
    };
    let generated = test_from_transcript(program, &named.transcript, &options).map_err(|err| {
        Failure::Error(format!(
            "cannot generate a test from `{}`: {err}",
            named.name
        ))
    })?;
    if let Some(path) = out {
        let text = append_test_to_module(&existing, &generated);
        fs::write(path, text)
            .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))?;
    }
    if args.json {
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":true,\"group\":");
        w.push_str(&group.id);
        w.push_raw(",\"trace\":");
        w.push_str(&named.name);
        w.push_raw(",\"test_name\":");
        w.push_str(&generated.test_name);
        w.push_raw(",\"source\":");
        w.push_str(&generated.source);
        w.push_raw(",\"out\":");
        match out {
            Some(path) => w.push_str(&path.display().to_string()),
            None => w.push_null(),
        }
        w.push_raw(",\"uses_call_ordinals\":");
        w.push_bool(generated.uses_call_ordinals);
        w.push_raw(",\"warnings\":[");
        for (i, warning) in generated.warnings.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_str(warning);
        }
        w.push_raw("]}\n");
        return report::stdout(w.as_str());
    }
    for warning in &generated.warnings {
        report::stderr(&format!("warning: {warning}\n"));
    }
    match out {
        Some(path) => report::stdout(&format!(
            "wrote test {} to {}\n",
            report::json_str(&generated.test_name),
            path.display()
        )),
        None => report::stdout(&generated.source),
    }
}

// -------------------------------------------------------------------------------------------
// Rendering
// -------------------------------------------------------------------------------------------

fn render_report(report: &ImpactReport, files: &FileNames, paint: Paint) -> String {
    let s = &report.summary;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "  {} replayed offline",
        report::plural(s.total, "recorded execution")
    );
    let changed = format!("{} changed behavior", s.changed);
    let _ = writeln!(
        out,
        "  {}",
        if s.changed > 0 {
            paint.yellow(&changed)
        } else {
            paint.green(&changed)
        }
    );
    if s.incomplete > 0 {
        let _ = writeln!(
            out,
            "  {}",
            paint.yellow(&format!(
                "{} stopped at a host call the recording cannot answer",
                s.incomplete
            ))
        );
    }
    if s.invalid > 0 {
        let _ = writeln!(
            out,
            "  {}",
            paint.red(&format!("{} could not be replayed", s.invalid))
        );
    }
    let _ = writeln!(out, "  {}", permissions_line(&report.permissions, paint));
    for group in &report.groups {
        out.push('\n');
        render_group(&mut out, group, files, paint);
    }
    for exec in &report.executions {
        if let (morrow::ExecutionStatus::Invalid, Some(note)) = (exec.status, &exec.note) {
            let _ = writeln!(out, "\n  {} {}: {note}", paint.red("✗"), exec.name);
        }
    }
    if !report.groups.is_empty() {
        let _ = writeln!(
            out,
            "\n  Details: --inspect <group>. Keep a regression test: --save-test <group>."
        );
    }
    out
}

fn permissions_line(permissions: &PermissionStatus, paint: Paint) -> String {
    match permissions {
        PermissionStatus::Unknown => paint.yellow("permissions unknown (pass --baseline)"),
        PermissionStatus::Known(diff) => {
            let mut line = if diff.added_edges.is_empty() {
                paint.green("0 additional permissions required")
            } else {
                let edges: Vec<String> = diff
                    .added_edges
                    .iter()
                    .map(|e| format!("{} -> {}", e.export, e.extern_name))
                    .collect();
                paint.red(&format!(
                    "+{} ({})",
                    report::plural(diff.added_edges.len(), "additional permission"),
                    edges.join(", ")
                ))
            };
            if !diff.signature_changes.is_empty() {
                let _ = write!(
                    line,
                    "\n  {}",
                    paint.red(&format!(
                        "{} changed signature",
                        report::plural(diff.signature_changes.len(), "reachable extern")
                    ))
                );
            }
            line
        }
    }
}

/// `- path: value` / `+ path: value` lines of a group.
fn change_lines(group: &ImpactGroup, indent: &str, paint: Paint) -> String {
    let mut out = String::new();
    let label = match group.kind {
        ImpactChangeKind::HostArgumentChanged => Some(group.path_text.clone()),
        ImpactChangeKind::OutcomeChanged => Some(if group.path.is_empty() {
            String::from("result")
        } else {
            format!("result.{}", group.path_text)
        }),
        _ => None,
    };
    let line = |sign: &str, value: &str| {
        label.as_ref().map_or_else(
            || format!("{sign} {value}"),
            |label| format!("{sign} {label}: {value}"),
        )
    };
    if !group.before_display.is_empty() {
        let _ = writeln!(
            out,
            "{indent}{}",
            paint.red(&line("-", &group.before_display))
        );
    }
    if !group.after_display.is_empty() {
        let _ = writeln!(
            out,
            "{indent}{}",
            paint.green(&line("+", &group.after_display))
        );
    }
    out
}

fn cause_sentence(cause: &CauseKind, files: &FileNames) -> String {
    match cause {
        CauseKind::OmittedDefault {
            default_value,
            constructor_site,
            declaration_site,
            ..
        } => {
            let mut where_ = Vec::new();
            if let Some(site) = constructor_site {
                where_.push(format!("constructed at {}", files.at(site)));
            }
            if let Some(site) = declaration_site {
                where_.push(format!("default at {}", files.at(site)));
            }
            let mut text = format!("The omitted field defaults to {default_value}");
            if !where_.is_empty() {
                let _ = write!(text, " ({})", where_.join(", "));
            }
            text.push('.');
            text
        }
    }
}

fn render_group(out: &mut String, group: &ImpactGroup, files: &FileNames, paint: Paint) {
    let _ = writeln!(
        out,
        "  {} {} ({})",
        paint.yellow("⚠"),
        paint.bold(&describe_group(group)),
        group.id
    );
    let mut count = report::plural(group.affected_executions, "affected execution");
    if !group.certain {
        count.push_str(" (uncertain: follows an earlier changed call)");
    }
    let _ = writeln!(out, "    {count}");
    out.push('\n');
    match (&group.call_site, &group.extern_name) {
        (Some(site), Some(name)) => {
            let _ = writeln!(out, "    {} -> {name}", files.at(site));
        }
        (None, Some(name)) => {
            let _ = writeln!(out, "    {name}");
        }
        _ => {
            let _ = writeln!(out, "    returned by {}", group.export);
        }
    }
    out.push('\n');
    out.push_str(&change_lines(group, "  ", paint));
    if let Some(cause) = &group.cause {
        let _ = writeln!(out, "\n    {}", cause_sentence(cause, files));
    }
}

fn site_detail(site: &SourceSite, files: &FileNames) -> String {
    if site.line == 0 {
        files.file(&site.source)
    } else {
        format!("{}:{}:{}", files.file(&site.source), site.line, site.col)
    }
}

fn render_inspect(
    report: &ImpactReport,
    group: &ImpactGroup,
    named: &NamedTranscript,
    files: &FileNames,
    paint: Paint,
) -> String {
    let t = &named.transcript;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} {}  {}",
        paint.bold(&group.id),
        group.kind.as_str(),
        describe_group(group)
    );
    let certainty = if group.certain {
        "observed directly"
    } else {
        "uncertain: follows an earlier changed call"
    };
    let _ = writeln!(
        out,
        "  {:<13}{} ({certainty})",
        "affected",
        report::plural(group.affected_executions, "execution")
    );
    let _ = writeln!(
        out,
        "  {:<13}{}",
        "examples",
        group.example_names.join(", ")
    );
    if let Some(site) = &group.call_site {
        let _ = writeln!(out, "  {:<13}{}", "call site", site_detail(site, files));
    }
    let _ = writeln!(out, "  {:<13}{}", "path", group.path_text);
    let _ = writeln!(out, "  {:<13}{}", "fingerprint", group.fingerprint);
    out.push('\n');
    let _ = writeln!(out, "representative run {}", paint.bold(&named.name));
    let args: Vec<String> = t
        .args
        .iter()
        .map(morrow::HostValue::format_canonical)
        .collect();
    let _ = writeln!(out, "  {:<13}{}({})", "export", t.export, args.join(", "));
    let _ = writeln!(out, "  {:<13}{}", "outcome", describe_outcome(&t.outcome));
    let _ = writeln!(out, "  {:<13}{}", "fuel", t.stats.fuel_used);
    let _ = writeln!(out, "  calls");
    for (i, call) in t.calls.iter().enumerate() {
        let _ = writeln!(out, "    #{i} {}", describe_call(call));
    }
    out.push('\n');
    let _ = writeln!(out, "change");
    out.push_str(&change_lines(group, "  ", paint));
    if let Some(cause) = &group.cause {
        let CauseKind::OmittedDefault {
            record_name,
            field_name,
            default_value,
            constructor_site,
            declaration_site,
        } = cause;
        out.push('\n');
        let _ = writeln!(out, "cause");
        let _ = writeln!(
            out,
            "  `{field_name}` of {record_name} was omitted and took its default {default_value}"
        );
        if let Some(site) = constructor_site {
            let _ = writeln!(out, "  {:<13}{}", "constructed", site_detail(site, files));
        }
        if let Some(site) = declaration_site {
            let _ = writeln!(out, "  {:<13}{}", "default", site_detail(site, files));
        }
    }
    let others: Vec<&str> = report
        .executions
        .get(group.representative_transcript_index)
        .map(|exec| {
            exec.groups
                .iter()
                .map(String::as_str)
                .filter(|id| *id != group.id)
                .collect()
        })
        .unwrap_or_default();
    if !others.is_empty() {
        let _ = writeln!(out, "\nthis run is also in: {}", others.join(", "));
    }
    out
}
