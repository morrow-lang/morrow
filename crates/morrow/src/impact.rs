//! Behavioral impact analysis: replay recorded production runs against a candidate program and
//! group what changed.
//!
//! [`analyze_impact`] replays every [`NamedTranscript`] offline against a candidate program.
//! Each host call is matched against the next recorded call; a call to the same extern has its
//! arguments diffed field by field ([`diff_values`]) and is then answered with the recorded
//! reply, so the run continues and later changes are found too. Changes observed after the
//! first argument divergence are marked uncertain, because the recorded replies answered
//! arguments the host never saw. A call to a different extern, or an extra call, has no
//! recorded reply: the replay stops there and the execution counts as incomplete. Nothing is
//! ever sent to a live host and no reply is invented.
//!
//! Changes with the same shape (kind, export, extern, call site, path, and, for variant or
//! type changes, the before and after values) form one [`ImpactGroup`]. With a
//! [`DebugSidecar`], the representative run of each argument-change group is single-stepped to
//! find out whether the changed field was filled from a record field default the code left
//! out ([`CauseKind::OmittedDefault`]). That cause is attached only when a verified
//! construction site and a declared field default back it.
//!
//! With a static baseline (an old program or a saved reach snapshot), [`ImpactReport`] also
//! states which capability edges the candidate adds. Without one, permissions are
//! [`PermissionStatus::Unknown`]; observed calls are never used to guess them.
//!
//! Everything here is pure: no I/O, clocks, or randomness, and the report is identical on
//! every host.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::Arc;

use morrow_bytecode::{DebugSidecar, FieldDefaultInfo, Program};
use morrow_core::json::JsonWriter;
use morrow_core::sha256::sha256_hex;
use morrow_core::{ExternSig, HostError, HostValue, Limits, SourceSet, Trap, TypeRef, TypeTable};
use morrow_vm::{Host, HostCtx, HostReply, Outcome, PendingCall, Step, Vm};

use crate::replay_diff::conforms;
use crate::schema::{ReachDiff, ReachEdge, ReachSnapshot, program_sha256, reach_diff};
use crate::testgen::display_value;
use crate::transcript::{
    RecordedCall, RecordedOutcome, TRANSCRIPT_VERSION, Transcript, write_host_value,
};
use crate::value_diff::{
    ChangeKind, DiffLimits, PathSegment, ValueChange, diff_values, format_path,
    upgrade_record_with_defaults,
};

/// Version of the `morrow-impact` JSON report.
pub const IMPACT_SCHEMA_VERSION: u32 = 1;

/// Format tag of the `morrow-impact` JSON report.
pub const IMPACT_FORMAT: &str = "morrow-impact";

// -------------------------------------------------------------------------------------------
// Inputs
// -------------------------------------------------------------------------------------------

/// A recorded run with a name for reports (usually its file name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedTranscript {
    pub name: String,
    pub transcript: Transcript,
}

/// Settings for [`analyze_impact`].
#[derive(Debug, Clone)]
pub struct ImpactOptions {
    /// Run every transcript under these limits instead of the recorded ones.
    pub limits: Option<Limits>,
    /// Work bounds for each value diff.
    pub diff_limits: DiffLimits,
    /// Most example names kept per group.
    pub max_examples_per_group: usize,
    /// Most instructions single-stepped while tracing one group's omitted-default cause.
    pub max_provenance_steps: usize,
    /// The candidate's compiled sources, used only to turn source byte spans that have no
    /// debug entry (such as field default declarations) into exact lines and columns.
    pub sources: Option<Arc<SourceSet>>,
}

impl Default for ImpactOptions {
    fn default() -> Self {
        Self {
            limits: None,
            diff_limits: DiffLimits::default(),
            max_examples_per_group: 5,
            max_provenance_steps: 1_000_000,
            sources: None,
        }
    }
}

/// What the candidate is compared with for static facts.
#[derive(Debug, Clone, Copy, Default)]
pub enum ImpactBaseline<'a> {
    /// No static baseline: permissions are unknown and old values are read with the
    /// candidate's types.
    #[default]
    None,
    /// The program the transcripts were recorded with. Its type table lets field diffs match
    /// reordered, renamed, and added record fields by name.
    Program(&'a Program),
    /// A saved `morrow reach --json` snapshot of the old program.
    Reach(&'a ReachSnapshot),
}

impl<'a> ImpactBaseline<'a> {
    const fn types(self) -> Option<&'a TypeTable> {
        match self {
            Self::Program(program) => Some(&program.types),
            Self::None | Self::Reach(_) => None,
        }
    }
}

// -------------------------------------------------------------------------------------------
// Report
// -------------------------------------------------------------------------------------------

/// A source location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSite {
    /// Module name (an entry of `Program::debug_sources`).
    pub source: String,
    /// 1-based line; `0` when unknown.
    pub line: u32,
    /// 1-based column; `0` when unknown.
    pub col: u32,
    /// Source byte span `(start, end)`.
    pub span: (u32, u32),
}

impl SourceSite {
    fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"source\":");
        w.push_str(&self.source);
        w.push_raw(",\"line\":");
        w.push_u32(self.line);
        w.push_raw(",\"col\":");
        w.push_u32(self.col);
        w.push_raw(",\"span\":[");
        w.push_u32(self.span.0);
        w.push_char(',');
        w.push_u32(self.span.1);
        w.push_raw("]}");
    }
}

/// Why a change happened, when the program's own provenance tables prove it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CauseKind {
    /// The changed field was left out at a record construction and filled from the field's
    /// declared default.
    OmittedDefault {
        record_name: String,
        field_name: String,
        /// Morrow rendering of the default value the field took.
        default_value: String,
        /// Where the record was constructed without the field.
        constructor_site: Option<SourceSite>,
        /// Where the field's default is declared.
        declaration_site: Option<SourceSite>,
    },
}

impl CauseKind {
    fn write_json(&self, w: &mut JsonWriter) {
        match self {
            Self::OmittedDefault {
                record_name,
                field_name,
                default_value,
                constructor_site,
                declaration_site,
            } => {
                w.push_raw("{\"kind\":\"omitted_default\",\"record\":");
                w.push_str(record_name);
                w.push_raw(",\"field\":");
                w.push_str(field_name);
                w.push_raw(",\"default_value\":");
                w.push_str(default_value);
                w.push_raw(",\"constructor_site\":");
                write_site(w, constructor_site.as_ref());
                w.push_raw(",\"declaration_site\":");
                write_site(w, declaration_site.as_ref());
                w.push_char('}');
            }
        }
    }
}

/// What kind of behavior changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ImpactChangeKind {
    /// A host call to the same extern received different arguments.
    HostArgumentChanged,
    /// The candidate made a host call beyond the recorded ones.
    HostCallAdded,
    /// The candidate finished without making a recorded host call.
    HostCallRemoved,
    /// A host call went to a different extern than recorded.
    HostExternChanged,
    /// The export returned a different value.
    OutcomeChanged,
    /// The run trapped differently (or trapped instead of returning, or the reverse).
    TrapChanged,
}

impl ImpactChangeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HostArgumentChanged => "host_argument_changed",
            Self::HostCallAdded => "host_call_added",
            Self::HostCallRemoved => "host_call_removed",
            Self::HostExternChanged => "host_extern_changed",
            Self::OutcomeChanged => "outcome_changed",
            Self::TrapChanged => "trap_changed",
        }
    }
}

/// One kind of change shared by one or more executions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactGroup {
    /// `g1`, `g2`, ... by descending `affected_executions`.
    pub id: String,
    /// Lowercase hex SHA-256 of the group key; stable across runs over the same candidate.
    pub fingerprint: String,
    pub kind: ImpactChangeKind,
    pub export: String,
    /// The extern involved, for host-call changes.
    pub extern_name: Option<String>,
    /// Source location of the host call in the candidate.
    pub call_site: Option<SourceSite>,
    /// Full path from the call's argument list (or the return value) to the changed value.
    pub path: Vec<PathSegment>,
    /// Readable path. The leading `argN` is left out when the extern takes one argument.
    pub path_text: String,
    pub before_display: String,
    pub after_display: String,
    pub before_value: Option<HostValue>,
    pub after_value: Option<HostValue>,
    pub affected_executions: usize,
    /// Observed directly, before any recorded reply answered changed arguments.
    pub certain: bool,
    pub cause: Option<CauseKind>,
    /// Names of affected executions, smallest `(fuel_used, name)` first.
    pub example_names: Vec<String>,
    /// Index into the analyzed transcripts of the first example.
    pub representative_transcript_index: usize,
}

impl ImpactGroup {
    /// Write the group as a JSON object.
    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"id\":");
        w.push_str(&self.id);
        w.push_raw(",\"fingerprint\":");
        w.push_str(&self.fingerprint);
        w.push_raw(",\"kind\":");
        w.push_str(self.kind.as_str());
        w.push_raw(",\"export\":");
        w.push_str(&self.export);
        w.push_raw(",\"extern\":");
        match &self.extern_name {
            Some(name) => w.push_str(name),
            None => w.push_null(),
        }
        w.push_raw(",\"call_site\":");
        write_site(w, self.call_site.as_ref());
        w.push_raw(",\"path\":[");
        for (i, seg) in self.path.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            seg.write_json(w);
        }
        w.push_raw("],\"path_text\":");
        w.push_str(&self.path_text);
        w.push_raw(",\"before_display\":");
        w.push_str(&self.before_display);
        w.push_raw(",\"after_display\":");
        w.push_str(&self.after_display);
        w.push_raw(",\"before\":");
        write_opt_value(w, self.before_value.as_ref());
        w.push_raw(",\"after\":");
        write_opt_value(w, self.after_value.as_ref());
        w.push_raw(",\"affected_executions\":");
        w.push_u64(usize_u64(self.affected_executions));
        w.push_raw(",\"certain\":");
        w.push_bool(self.certain);
        w.push_raw(",\"cause\":");
        match &self.cause {
            Some(cause) => cause.write_json(w),
            None => w.push_null(),
        }
        w.push_raw(",\"examples\":[");
        for (i, name) in self.example_names.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_str(name);
        }
        w.push_raw("],\"representative\":");
        w.push_u64(usize_u64(self.representative_transcript_index));
        w.push_char('}');
    }
}

/// Whether the candidate needs capabilities the baseline did not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionStatus {
    /// No static baseline was given. Observed calls never stand in for a static answer.
    Unknown,
    /// Static capability diff from the baseline to the candidate.
    Known(ReachDiff),
}

impl PermissionStatus {
    /// New `(export, extern)` edges, or `None` when unknown.
    pub fn added_edges(&self) -> Option<&[ReachEdge]> {
        match self {
            Self::Unknown => None,
            Self::Known(diff) => Some(&diff.added_edges),
        }
    }

    /// A new edge appeared or a reachable extern signature changed.
    pub const fn widens(&self) -> bool {
        match self {
            Self::Unknown => false,
            Self::Known(diff) => diff.widens(),
        }
    }

    fn write_json(&self, w: &mut JsonWriter) {
        match self {
            Self::Unknown => w.push_raw("{\"status\":\"unknown\"}"),
            Self::Known(diff) => {
                w.push_raw("{\"status\":\"known\",\"widened\":");
                w.push_bool(diff.widens());
                w.push_raw(",\"added\":");
                w.push_u64(usize_u64(diff.added_edges.len()));
                w.push_raw(",\"removed\":");
                w.push_u64(usize_u64(diff.removed_edges.len()));
                w.push_raw(",\"diff\":");
                w.push_raw(&diff.to_json());
                w.push_char('}');
            }
        }
    }
}

/// Execution counts. `changed` and `incomplete` can overlap: an execution that stopped at a
/// call the recording cannot answer is incomplete and usually changed too.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImpactSummary {
    pub total: usize,
    /// Executions with at least one change.
    pub changed: usize,
    /// Executions that ran to the end with no change.
    pub unchanged: usize,
    /// Transcripts that could not be replayed at all (unknown export, unsupported version,
    /// arguments that no longer fit).
    pub invalid: usize,
    /// Executions stopped at a host call the recording cannot answer.
    pub incomplete: usize,
}

/// How one execution ended up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionStatus {
    Unchanged,
    Changed,
    Incomplete,
    Invalid,
}

impl ExecutionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Changed => "changed",
            Self::Incomplete => "incomplete",
            Self::Invalid => "invalid",
        }
    }
}

/// Per-execution result, in input order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionImpact {
    pub name: String,
    pub status: ExecutionStatus,
    /// Why the execution was invalid or stopped early.
    pub note: Option<String>,
    /// Ids of the groups this execution belongs to.
    pub groups: Vec<String>,
}

/// Result of [`analyze_impact`]: the `morrow-impact` v1 report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactReport {
    /// Always [`IMPACT_FORMAT`].
    pub format: &'static str,
    /// Always [`IMPACT_SCHEMA_VERSION`].
    pub schema_version: u32,
    pub summary: ImpactSummary,
    pub permissions: PermissionStatus,
    pub groups: Vec<ImpactGroup>,
    pub executions: Vec<ExecutionImpact>,
}

impl ImpactReport {
    /// The group with `id`, such as `g1`.
    pub fn group(&self, id: &str) -> Option<&ImpactGroup> {
        self.groups.iter().find(|g| g.id == id)
    }

    /// Any execution changed, stopped early, or could not be replayed.
    pub const fn behavior_changed(&self) -> bool {
        self.summary.changed > 0 || self.summary.incomplete > 0 || self.summary.invalid > 0
    }

    /// Canonical JSON form of the report.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        self.write_json(&mut w);
        w.into_string()
    }

    /// Write the report as one JSON object.
    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"format\":");
        w.push_str(self.format);
        w.push_raw(",\"schema_version\":");
        w.push_u32(self.schema_version);
        let s = &self.summary;
        w.push_raw(",\"summary\":{\"total\":");
        w.push_u64(usize_u64(s.total));
        w.push_raw(",\"changed\":");
        w.push_u64(usize_u64(s.changed));
        w.push_raw(",\"unchanged\":");
        w.push_u64(usize_u64(s.unchanged));
        w.push_raw(",\"invalid\":");
        w.push_u64(usize_u64(s.invalid));
        w.push_raw(",\"incomplete\":");
        w.push_u64(usize_u64(s.incomplete));
        w.push_raw("},\"permissions\":");
        self.permissions.write_json(w);
        w.push_raw(",\"groups\":[");
        for (i, group) in self.groups.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            group.write_json(w);
        }
        w.push_raw("],\"executions\":[");
        for (i, exec) in self.executions.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"name\":");
            w.push_str(&exec.name);
            w.push_raw(",\"status\":");
            w.push_str(exec.status.as_str());
            w.push_raw(",\"note\":");
            match &exec.note {
                Some(note) => w.push_str(note),
                None => w.push_null(),
            }
            w.push_raw(",\"groups\":[");
            for (j, id) in exec.groups.iter().enumerate() {
                if j > 0 {
                    w.push_char(',');
                }
                w.push_str(id);
            }
            w.push_raw("]}");
        }
        w.push_raw("]}");
    }
}

fn write_site(w: &mut JsonWriter, site: Option<&SourceSite>) {
    match site {
        Some(site) => site.write_json(w),
        None => w.push_null(),
    }
}

fn write_opt_value(w: &mut JsonWriter, value: Option<&HostValue>) {
    match value {
        Some(value) => write_host_value(w, value),
        None => w.push_null(),
    }
}

fn usize_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

// -------------------------------------------------------------------------------------------
// Replay
// -------------------------------------------------------------------------------------------

/// Host that defers every call, so the stepped VM hands each one back with its call site.
struct DeferHost;

impl Host for DeferHost {
    fn call(
        &mut self,
        _extern_idx: u32,
        _args: &[HostValue],
        _ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        Err(HostError::new("impact replay defers every host call"))
    }

    fn call_step(
        &mut self,
        _extern_idx: u32,
        _args: &[HostValue],
        _ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        Ok(HostReply::Pending)
    }
}

/// Shared, read-only inputs of one analysis.
struct Ctx<'a> {
    candidate: &'a Program,
    base_types: Option<&'a TypeTable>,
    defaults: &'a [FieldDefaultInfo],
    options: &'a ImpactOptions,
}

impl Ctx<'_> {
    /// `value` recorded against the baseline, lifted into the candidate's shape of `ty` when
    /// possible, with the type table that describes the result.
    fn lift<'v>(&self, value: &'v HostValue, ty: &TypeRef) -> (LiftedValue<'v>, &TypeTable) {
        let types = &self.candidate.types;
        if self.base_types.is_none() && conforms(value, ty, types, 0) {
            return (LiftedValue::Borrowed(value), types);
        }
        upgrade_record_with_defaults(value, self.base_types, ty, types, self.defaults).map_or_else(
            || {
                (
                    LiftedValue::Borrowed(value),
                    self.base_types.unwrap_or(types),
                )
            },
            |lifted| (LiftedValue::Owned(lifted), types),
        )
    }

    fn extern_sig(&self, extern_idx: u32) -> Option<&ExternSig> {
        usize::try_from(extern_idx)
            .ok()
            .and_then(|idx| self.candidate.externs.get(idx))
    }

    fn site(&self, location: Option<(u32, u32)>) -> Option<SourceSite> {
        let (func_idx, pc) = location?;
        let loc = self.candidate.lookup_debug_location(func_idx, pc)?;
        Some(SourceSite {
            source: loc
                .source_name
                .map_or_else(|| format!("<source {}>", loc.source_id), str::to_owned),
            line: loc.line,
            col: loc.col,
            span: (loc.span_start, loc.span_end),
        })
    }

    /// Location of the byte span `span` in source `source_idx`: from the compiled sources
    /// when given, else from a debug entry starting exactly there.
    #[cfg(feature = "debug")]
    fn span_site(&self, source_idx: u16, span: (u32, u32)) -> Option<SourceSite> {
        let source = self
            .candidate
            .debug_sources
            .get(usize::from(source_idx))?
            .clone();
        let from_text = self.options.sources.as_ref().and_then(|set| {
            let file = set.get_by_name(&source)?;
            line_col(&file.text, span.0)
        });
        let from_entry = || {
            self.candidate
                .debug_entries
                .iter()
                .find(|e| e.source_id == u32::from(source_idx) && e.byte_start == span.0)
                .map(|e| (e.line, e.col))
        };
        let (line, col) = from_text.or_else(from_entry).unwrap_or((0, 0));
        Some(SourceSite {
            source,
            line,
            col,
            span,
        })
    }
}

/// 1-based line and column (in characters) of byte `offset` in `text`.
#[cfg(feature = "debug")]
fn line_col(text: &str, offset: u32) -> Option<(u32, u32)> {
    let offset = usize::try_from(offset).ok()?;
    let head = text.get(..offset)?;
    let line = head.matches('\n').count().saturating_add(1);
    let line_start = head.rfind('\n').map_or(0, |i| i.saturating_add(1));
    let col = head
        .get(line_start..)
        .map_or(0, |s| s.chars().count())
        .saturating_add(1);
    Some((to_u32(line), to_u32(col)))
}

enum LiftedValue<'v> {
    Borrowed(&'v HostValue),
    Owned(HostValue),
}

impl LiftedValue<'_> {
    const fn get(&self) -> &HostValue {
        match self {
            Self::Borrowed(v) => v,
            Self::Owned(v) => v,
        }
    }
}

/// One change seen in one execution.
#[derive(Debug, Clone)]
struct Observation {
    kind: ImpactChangeKind,
    extern_name: Option<String>,
    /// Index of the host call (recorded order) the change belongs to.
    call_index: Option<usize>,
    /// `(func_idx, pc)` of the candidate's host call.
    call_at: Option<(u32, u32)>,
    path: Vec<PathSegment>,
    path_text: String,
    change_kind: Option<ChangeKind>,
    before: Option<HostValue>,
    after: Option<HostValue>,
    before_display: String,
    after_display: String,
    certain: bool,
    /// Extra key material that tells apart changes at the same place.
    detail: String,
}

impl Observation {
    fn key(&self, export: &str) -> String {
        let at = self
            .call_at
            .map_or_else(String::new, |(f, pc)| format!("{f}:{pc}"));
        let sep = '\u{1f}';
        format!(
            "{}{sep}{export}{sep}{}{sep}{at}{sep}{}{sep}{}",
            self.kind.as_str(),
            self.extern_name.as_deref().unwrap_or(""),
            format_path(&self.path),
            self.detail
        )
    }
}

/// Key detail of a value change: variant and type changes keep each before/after pair apart;
/// scalar changes at the same path group together.
fn change_detail(change: &ValueChange) -> String {
    match change.kind {
        ChangeKind::VariantChanged | ChangeKind::TypeChanged => format!(
            "{}:{}->{}",
            change.kind.as_str(),
            change.before_display,
            change.after_display
        ),
        kind => String::from(kind.as_str()),
    }
}

/// Readable path: drops the leading `argN` when the call has exactly one argument.
fn readable_path(path: &[PathSegment], arity: usize) -> String {
    match path.split_first() {
        Some((PathSegment::Argument(_), rest)) if arity == 1 => {
            if rest.is_empty() {
                String::from("arg0")
            } else {
                format_path(rest)
            }
        }
        _ => format_path(path),
    }
}

fn call_display(name: &str, args: &[HostValue], types: &TypeTable) -> String {
    let args: Vec<String> = args.iter().map(|a| display_value(a, types)).collect();
    format!("{name}({})", args.join(", "))
}

/// Result of replaying one transcript.
struct Execution {
    status: ExecutionStatus,
    note: Option<String>,
    observations: Vec<Observation>,
}

impl Execution {
    const fn invalid(note: String) -> Self {
        Self {
            status: ExecutionStatus::Invalid,
            note: Some(note),
            observations: Vec::new(),
        }
    }
}

/// The export's arguments lifted into the candidate's parameter types.
fn lift_args(ctx: &Ctx<'_>, transcript: &Transcript) -> Result<(u32, Vec<HostValue>), String> {
    if transcript.version != TRANSCRIPT_VERSION {
        return Err(format!(
            "unsupported transcript version {}",
            transcript.version
        ));
    }
    let (export_idx, export) = ctx
        .candidate
        .find_export(&transcript.export)
        .ok_or_else(|| format!("export `{}` not found in the candidate", transcript.export))?;
    if export.sig.params.len() != transcript.args.len() {
        return Err(format!(
            "export `{}` now takes {} arguments; the transcript has {}",
            transcript.export,
            export.sig.params.len(),
            transcript.args.len()
        ));
    }
    let types = &ctx.candidate.types;
    let mut args = Vec::with_capacity(transcript.args.len());
    for (i, (arg, ty)) in transcript.args.iter().zip(&export.sig.params).enumerate() {
        let lifted = if conforms(arg, ty, types, 0) {
            Some(arg.clone())
        } else {
            upgrade_record_with_defaults(arg, ctx.base_types, ty, types, ctx.defaults)
        };
        let Some(lifted) = lifted else {
            return Err(format!(
                "argument {i} of `{}` no longer fits {}",
                transcript.export,
                ty.display_with(types)
            ));
        };
        args.push(lifted);
    }
    Ok((export_idx, args))
}

/// The reply to give the candidate for recorded call `rec`, or `None` when the recording
/// cannot answer it faithfully.
fn reply_for(
    ctx: &Ctx<'_>,
    rec: &RecordedCall,
    ext: &ExternSig,
    args_changed: bool,
) -> Option<Result<HostValue, HostError>> {
    match &rec.reply {
        // A host error answered other arguments; it may not hold for these.
        Err(_) if args_changed => None,
        Err(message) => Some(Err(HostError::new(message.clone()))),
        Ok(value) => {
            let types = &ctx.candidate.types;
            if conforms(value, &ext.sig.ret, types, 0) {
                return Some(Ok(value.clone()));
            }
            upgrade_record_with_defaults(value, ctx.base_types, &ext.sig.ret, types, ctx.defaults)
                .filter(|v| conforms(v, &ext.sig.ret, types, 0))
                .map(Ok)
        }
    }
}

/// How a pending host call relates to the recording.
enum CallMatch<'t> {
    /// Beyond the recorded calls.
    Extra,
    /// A different extern than recorded.
    OtherExtern(&'t RecordedCall),
    /// Same extern as recorded call `index`.
    Same(&'t RecordedCall),
}

fn match_call<'t>(transcript: &'t Transcript, index: usize, name: &str) -> CallMatch<'t> {
    match transcript.calls.get(index) {
        None => CallMatch::Extra,
        Some(rec) if rec.extern_name != name => CallMatch::OtherExtern(rec),
        Some(rec) => CallMatch::Same(rec),
    }
}

/// Run state shared by the replay loop.
struct Replay<'c, 'a> {
    ctx: &'c Ctx<'a>,
    transcript: &'c Transcript,
    observations: Vec<Observation>,
    /// An argument divergence was already answered with a recorded reply.
    speculative: bool,
}

impl Replay<'_, '_> {
    fn push(&mut self, mut obs: Observation) {
        obs.certain = !self.speculative;
        self.observations.push(obs);
    }

    /// Handle pending call `index`. Returns the reply to provide, or `None` to stop.
    fn on_call(
        &mut self,
        index: usize,
        pending: &PendingCall,
        call_at: Option<(u32, u32)>,
    ) -> Option<Result<HostValue, HostError>> {
        let ctx = self.ctx;
        let types = &ctx.candidate.types;
        let ext = ctx.extern_sig(pending.extern_idx)?;
        let name = ext.qualified_name.as_str();
        match match_call(self.transcript, index, name) {
            CallMatch::Extra => {
                let after = call_display(name, &pending.args, types);
                self.push(Observation {
                    kind: ImpactChangeKind::HostCallAdded,
                    extern_name: Some(name.to_owned()),
                    call_index: Some(index),
                    call_at,
                    path: Vec::new(),
                    path_text: String::new(),
                    change_kind: None,
                    before: None,
                    after: None,
                    before_display: String::from("(no call)"),
                    after_display: after,
                    certain: true,
                    detail: String::new(),
                });
                None
            }
            CallMatch::OtherExtern(rec) => {
                let before_types = ctx.base_types.unwrap_or(types);
                let before = call_display(&rec.extern_name, &rec.args, before_types);
                let after = call_display(name, &pending.args, types);
                self.push(Observation {
                    kind: ImpactChangeKind::HostExternChanged,
                    extern_name: Some(name.to_owned()),
                    call_index: Some(index),
                    call_at,
                    path: Vec::new(),
                    path_text: String::new(),
                    change_kind: None,
                    before: None,
                    after: None,
                    before_display: before,
                    after_display: after,
                    certain: true,
                    detail: format!("{}->{name}", rec.extern_name),
                });
                None
            }
            CallMatch::Same(rec) => {
                let arg_changes = self.diff_call_args(rec, ext, &pending.args);
                let args_differ = !arg_changes.is_empty();
                for change in arg_changes {
                    let detail = change_detail(&change);
                    let path_text = readable_path(&change.path, pending.args.len());
                    self.push(Observation {
                        kind: ImpactChangeKind::HostArgumentChanged,
                        extern_name: Some(name.to_owned()),
                        call_index: Some(index),
                        call_at,
                        path: change.path,
                        path_text,
                        change_kind: Some(change.kind),
                        before: change.before,
                        after: change.after,
                        before_display: change.before_display,
                        after_display: change.after_display,
                        certain: true,
                        detail,
                    });
                }
                let reply = reply_for(ctx, rec, ext, args_differ || self.speculative);
                if args_differ {
                    self.speculative = true;
                }
                reply
            }
        }
    }

    /// Field-level changes between the recorded and actual arguments of one call.
    fn diff_call_args(
        &self,
        rec: &RecordedCall,
        ext: &ExternSig,
        actual: &[HostValue],
    ) -> Vec<ValueChange> {
        let ctx = self.ctx;
        let types = &ctx.candidate.types;
        let mut changes = Vec::new();
        let len = rec.args.len().max(actual.len());
        for i in 0..len {
            let seg = PathSegment::Argument(to_u32(i));
            match (rec.args.get(i), actual.get(i)) {
                (Some(old), Some(new)) => {
                    let (lifted, old_types) = ext.sig.params.get(i).map_or_else(
                        || (LiftedValue::Borrowed(old), ctx.base_types.unwrap_or(types)),
                        |ty| ctx.lift(old, ty),
                    );
                    let diff =
                        diff_values(lifted.get(), old_types, new, types, ctx.options.diff_limits);
                    for mut change in diff.changes {
                        change.path.insert(0, seg.clone());
                        changes.push(change);
                    }
                }
                (Some(old), None) => changes.push(ValueChange {
                    path: vec![seg],
                    kind: ChangeKind::Removed,
                    before: Some(old.clone()),
                    after: None,
                    before_display: display_value(old, ctx.base_types.unwrap_or(types)),
                    after_display: String::new(),
                }),
                (None, Some(new)) => changes.push(ValueChange {
                    path: vec![seg],
                    kind: ChangeKind::Added,
                    before: None,
                    after: Some(new.clone()),
                    before_display: String::new(),
                    after_display: display_value(new, types),
                }),
                (None, None) => {}
            }
        }
        changes
    }

    /// Recorded calls the finished run never made.
    fn missing_calls(&mut self, from: usize) {
        let types = self.ctx.base_types.unwrap_or(&self.ctx.candidate.types);
        let missing: Vec<(usize, String, String)> = self
            .transcript
            .calls
            .iter()
            .enumerate()
            .skip(from)
            .map(|(i, rec)| {
                (
                    i,
                    rec.extern_name.clone(),
                    call_display(&rec.extern_name, &rec.args, types),
                )
            })
            .collect();
        for (index, name, before) in missing {
            self.push(Observation {
                kind: ImpactChangeKind::HostCallRemoved,
                extern_name: Some(name),
                call_index: Some(index),
                call_at: None,
                path: Vec::new(),
                path_text: String::new(),
                change_kind: None,
                before: None,
                after: None,
                before_display: before,
                after_display: String::from("(no call)"),
                certain: true,
                detail: String::new(),
            });
        }
    }

    /// Compare the run's ending with the recorded one.
    fn outcome(&mut self, result: &Result<Outcome, Trap>, ret: &TypeRef) {
        let ctx = self.ctx;
        let types = &ctx.candidate.types;
        let recorded = &self.transcript.outcome;
        match (recorded, result) {
            (RecordedOutcome::Value(old), Ok(outcome)) => {
                let (lifted, old_types) = ctx.lift(old, ret);
                let diff = diff_values(
                    lifted.get(),
                    old_types,
                    &outcome.value,
                    types,
                    ctx.options.diff_limits,
                );
                for change in diff.changes {
                    let detail = change_detail(&change);
                    let path_text = format_path(&change.path);
                    self.push(Observation {
                        kind: ImpactChangeKind::OutcomeChanged,
                        extern_name: None,
                        call_index: None,
                        call_at: None,
                        path: change.path,
                        path_text,
                        change_kind: Some(change.kind),
                        before: change.before,
                        after: change.after,
                        before_display: change.before_display,
                        after_display: change.after_display,
                        certain: true,
                        detail,
                    });
                }
            }
            (RecordedOutcome::Trap { kind, message }, Err(trap))
                if *kind == trap.kind && *message == trap.message => {}
            (old, new) => {
                let (old_tag, before_display, before) = match old {
                    RecordedOutcome::Value(v) => (
                        String::from("value"),
                        display_value(v, ctx.base_types.unwrap_or(types)),
                        Some(v.clone()),
                    ),
                    RecordedOutcome::Trap { kind, message } => {
                        (kind.to_string(), format!("trap {kind}: {message}"), None)
                    }
                };
                let (new_tag, after_display, after) = match new {
                    Ok(outcome) => (
                        String::from("value"),
                        display_value(&outcome.value, types),
                        Some(outcome.value.clone()),
                    ),
                    Err(trap) => (
                        trap.kind.to_string(),
                        format!("trap {}: {}", trap.kind, trap.message),
                        None,
                    ),
                };
                self.push(Observation {
                    kind: ImpactChangeKind::TrapChanged,
                    extern_name: None,
                    call_index: None,
                    call_at: None,
                    path: Vec::new(),
                    path_text: String::new(),
                    change_kind: None,
                    before,
                    after,
                    before_display,
                    after_display,
                    certain: true,
                    detail: format!("{old_tag}->{new_tag}"),
                });
            }
        }
    }
}

fn replay_one(ctx: &Ctx<'_>, transcript: &Transcript) -> Execution {
    let (export_idx, args) = match lift_args(ctx, transcript) {
        Ok(lifted) => lifted,
        Err(note) => return Execution::invalid(note),
    };
    let ret = ctx
        .candidate
        .funcs
        .get(usize::try_from(export_idx).unwrap_or(usize::MAX))
        .map_or(TypeRef::Unit, |f| f.sig.ret.clone());
    let limits = ctx.options.limits.unwrap_or(transcript.limits);
    let mut run = Replay {
        ctx,
        transcript,
        observations: Vec::new(),
        speculative: false,
    };
    let mut vm = Vm::new();
    let mut next = 0usize;
    let result = match vm.start(ctx.candidate, export_idx, &args, limits) {
        Err(trap) => Err(trap),
        Ok(()) => loop {
            match vm.resume(ctx.candidate, &mut DeferHost, u64::MAX) {
                Ok(Step::Done(outcome)) => break Ok(outcome),
                Ok(Step::Yielded) => {}
                Ok(Step::HostCall(pending)) => {
                    let call_at = vm.call_site();
                    let Some(reply) = run.on_call(next, &pending, call_at) else {
                        vm.cancel();
                        let note =
                            format!("stopped at host call #{next}: the recording cannot answer it");
                        return Execution {
                            status: ExecutionStatus::Incomplete,
                            note: Some(note),
                            observations: run.observations,
                        };
                    };
                    let host_fuel = transcript.calls.get(next).map_or(0, |c| c.host_fuel);
                    next = next.saturating_add(1);
                    if let Err(trap) = vm.provide(ctx.candidate, reply, host_fuel) {
                        break Err(trap);
                    }
                }
                Err(trap) => break Err(trap),
            }
        },
    };
    run.missing_calls(next);
    run.outcome(&result, &ret);
    let status = if run.observations.is_empty() {
        ExecutionStatus::Unchanged
    } else {
        ExecutionStatus::Changed
    };
    Execution {
        status,
        note: None,
        observations: run.observations,
    }
}

// -------------------------------------------------------------------------------------------
// Omitted-default provenance
// -------------------------------------------------------------------------------------------

/// Most recent record constructions with omitted fields kept while tracing.
#[cfg(feature = "debug")]
const MAX_TRACKED_CONSTRUCTIONS: usize = 256;

/// Node budget for inspecting one freshly constructed record.
#[cfg(feature = "debug")]
const CONSTRUCTION_INSPECT_NODES: usize = 4096;

/// The value at `path` (rooted at an argument) of `args`.
fn value_at<'v>(args: &'v [HostValue], path: &[PathSegment]) -> Option<&'v HostValue> {
    let (first, rest) = path.split_first()?;
    let PathSegment::Argument(i) = first else {
        return None;
    };
    let mut cur = args.get(usize::try_from(*i).ok()?)?;
    for seg in rest {
        cur = match (seg, cur) {
            (PathSegment::Field { index, .. }, HostValue::Record { fields, .. })
            | (PathSegment::Payload(index), HostValue::Variant { fields, .. }) => {
                fields.get(usize::try_from(*index).ok()?)?
            }
            (PathSegment::Index(i), HostValue::List(items)) => {
                items.get(usize::try_from(*i).ok()?)?
            }
            (PathSegment::MapKey(key), HostValue::Map(entries)) => {
                &entries.iter().find(|(k, _)| k == key)?.1
            }
            _ => return None,
        };
    }
    Some(cur)
}

/// Whether the inspected runtime value `dv` is `hv`. Parts the snapshot left out match.
#[cfg(feature = "debug")]
fn debug_matches(dv: &morrow_vm::DebugValue, hv: &HostValue) -> bool {
    use morrow_core::MapKey;
    use morrow_vm::DebugValue as D;
    let all = |a: &[D], b: &[HostValue]| {
        a.len() <= b.len()
            && (a.len() == b.len() || matches!(a.last(), Some(D::Truncated { .. })))
            && a.iter().zip(b).all(|(x, y)| debug_matches(x, y))
    };
    match (dv, hv) {
        (D::Truncated { .. }, _) | (D::Unit, HostValue::Unit) => true,
        (D::Bool(a), HostValue::Bool(b)) => a == b,
        (D::Int(a), HostValue::Int(b)) => a == b,
        (D::Float(a), HostValue::Float(b)) => a.to_bits() == b.to_bits(),
        (D::String(a), HostValue::String(b)) => {
            a == b
                || (b.len() > morrow_vm::inspect::MAX_STRING_BYTES
                    && a.split("…(+")
                        .next()
                        .is_some_and(|head| b.starts_with(head)))
        }
        (D::List(a), HostValue::List(b)) => all(a, b),
        (D::Map(a), HostValue::Map(b)) => {
            a.len() <= b.len()
                && a.iter().zip(b).all(|((dk, dv), (hk, hv))| {
                    let key = match hk {
                        MapKey::Int(n) => HostValue::Int(*n),
                        MapKey::String(s) => HostValue::String(s.clone()),
                    };
                    debug_matches(dk, &key) && debug_matches(dv, hv)
                })
        }
        (
            D::Record { type_name, fields },
            HostValue::Record {
                type_name: hn,
                fields: hf,
            },
        ) => {
            let values: Vec<D> = fields.iter().map(|(_, v)| v.clone()).collect();
            type_name == hn && all(&values, hf)
        }
        (
            D::Variant {
                type_name,
                variant,
                fields,
            },
            HostValue::Variant {
                type_name: hn,
                variant_name,
                fields: hf,
            },
        ) => type_name == hn && variant == variant_name && all(fields, hf),
        _ => false,
    }
}

/// Short Morrow rendering: unit enum variants print as `Type::Variant`.
#[cfg(feature = "debug")]
fn short_display(value: &HostValue, types: &TypeTable) -> String {
    match value {
        HostValue::Variant {
            type_name,
            variant_name,
            fields,
        } if fields.is_empty() && type_name != "Option" && type_name != "Result" => {
            let short = type_name.rsplit('.').next().unwrap_or(type_name);
            format!("{short}::{variant_name}")
        }
        _ => display_value(value, types),
    }
}

/// Single-step `transcript` until host call `call_index` and explain the change at `path` of
/// its arguments by a record construction that left the changed field to its default.
#[cfg(feature = "debug")]
fn trace_omitted_default(
    ctx: &Ctx<'_>,
    sidecar: &DebugSidecar,
    transcript: &Transcript,
    call_index: usize,
    path: &[PathSegment],
) -> Option<CauseKind> {
    use morrow_bytecode::ConstructionSite;
    let (export_idx, args) = lift_args(ctx, transcript).ok()?;
    let limits = ctx.options.limits.unwrap_or(transcript.limits);
    let program = ctx.candidate;
    let mut vm = Vm::new();
    vm.start(program, export_idx, &args, limits).ok()?;
    let mut run = Replay {
        ctx,
        transcript,
        observations: Vec::new(),
        speculative: false,
    };
    let mut seen: Vec<(&ConstructionSite, morrow_vm::DebugValue)> = Vec::new();
    let mut next = 0usize;
    let mut steps = 0usize;
    let cause = loop {
        if steps >= ctx.options.max_provenance_steps {
            break None;
        }
        steps = steps.saturating_add(1);
        let site = vm
            .position()
            .and_then(|pos| sidecar.construction_at(pos.func_idx, pos.pc))
            .filter(|site| !site.defaulted_fields.is_empty());
        match vm.resume(program, &mut DeferHost, 1) {
            Ok(Step::Yielded) => {
                if let Some(site) = site {
                    let inspection = vm.inspect(program, CONSTRUCTION_INSPECT_NODES);
                    let top = inspection
                        .frames
                        .first()
                        .and_then(|frame| frame.stack.last())
                        .cloned();
                    if let Some(value) = top {
                        if seen.len() >= MAX_TRACKED_CONSTRUCTIONS {
                            seen.remove(0);
                        }
                        seen.push((site, value));
                    }
                }
            }
            Ok(Step::HostCall(pending)) => {
                if next == call_index {
                    break match_construction(ctx, sidecar, &seen, &pending.args, path);
                }
                let call_at = vm.call_site();
                let reply = run.on_call(next, &pending, call_at)?;
                let host_fuel = transcript.calls.get(next).map_or(0, |c| c.host_fuel);
                next = next.saturating_add(1);
                if vm.provide(program, reply, host_fuel).is_err() {
                    break None;
                }
            }
            Ok(Step::Done(_)) | Err(_) => break None,
        }
    };
    vm.cancel();
    cause
}

#[cfg(feature = "debug")]
fn match_construction(
    ctx: &Ctx<'_>,
    sidecar: &DebugSidecar,
    seen: &[(&morrow_bytecode::ConstructionSite, morrow_vm::DebugValue)],
    args: &[HostValue],
    path: &[PathSegment],
) -> Option<CauseKind> {
    let types = &ctx.candidate.types;
    // Deepest field first: the innermost record that left a field to its default.
    for depth in (2..=path.len()).rev() {
        let Some((PathSegment::Field { index, name }, parent_path)) =
            path.get(..depth).and_then(<[PathSegment]>::split_last)
        else {
            continue;
        };
        let Some(parent @ HostValue::Record { type_name, fields }) = value_at(args, parent_path)
        else {
            continue;
        };
        let field_value = fields.get(usize::try_from(*index).ok()?)?;
        for (site, value) in seen.iter().rev() {
            let Some(def) = types.get(site.type_id) else {
                continue;
            };
            if def.name() != type_name
                || !site.defaulted_fields.contains(index)
                || !debug_matches(value, parent)
            {
                continue;
            }
            let Some(default) = sidecar.field_default(site.type_id, *index) else {
                continue;
            };
            let field_name = name.clone().or_else(|| match def {
                morrow_core::TypeDef::Record { fields, .. } => fields
                    .get(usize::try_from(*index).ok()?)
                    .map(|f| f.name.clone()),
                morrow_core::TypeDef::Enum { .. } => None,
            })?;
            return Some(CauseKind::OmittedDefault {
                record_name: type_name.clone(),
                field_name,
                default_value: short_display(field_value, types),
                constructor_site: ctx.span_site(site.source_idx, site.span),
                declaration_site: ctx.span_site(default.source_idx, default.span),
            });
        }
    }
    None
}

#[cfg(not(feature = "debug"))]
const fn trace_omitted_default(
    _ctx: &Ctx<'_>,
    _sidecar: &DebugSidecar,
    _transcript: &Transcript,
    _call_index: usize,
    _path: &[PathSegment],
) -> Option<CauseKind> {
    None
}

// -------------------------------------------------------------------------------------------
// Analysis
// -------------------------------------------------------------------------------------------

/// One execution's membership in a group.
struct Member {
    fuel: u64,
    index: usize,
    obs: Observation,
}

type GroupMap = BTreeMap<String, Vec<Member>>;

/// Group observations by key; each execution counts once per group. Also returns each
/// execution's set of keys.
fn collect_members(
    executions: &[Execution],
    traces: &[NamedTranscript],
) -> (GroupMap, Vec<BTreeSet<String>>) {
    let mut groups = GroupMap::new();
    let mut exec_keys = Vec::with_capacity(executions.len());
    for (index, (exec, named)) in executions.iter().zip(traces).enumerate() {
        let mut keys = BTreeSet::new();
        for obs in &exec.observations {
            let key = obs.key(&named.transcript.export);
            if keys.insert(key.clone()) {
                groups.entry(key).or_default().push(Member {
                    fuel: named.transcript.stats.fuel_used,
                    index,
                    obs: obs.clone(),
                });
            } else if obs.certain
                && let Some(member) = groups
                    .get_mut(&key)
                    .and_then(|ms| ms.iter_mut().find(|m| m.index == index))
            {
                member.obs.certain = true;
            }
        }
        exec_keys.push(keys);
    }
    (groups, exec_keys)
}

/// Build one group from its members (sorted here by `(fuel, name)`), tracing the cause on the
/// representative run.
fn build_group(
    ctx: &Ctx<'_>,
    sidecar: Option<&DebugSidecar>,
    traces: &[NamedTranscript],
    key: &str,
    mut members: Vec<Member>,
) -> Option<ImpactGroup> {
    members.sort_by(|a, b| {
        let an = traces.get(a.index).map(|t| t.name.as_str());
        let bn = traces.get(b.index).map(|t| t.name.as_str());
        (a.fuel, an, a.index).cmp(&(b.fuel, bn, b.index))
    });
    let rep = members.first()?;
    let rep_trace = traces.get(rep.index)?;
    let obs = &rep.obs;
    let cause = match (sidecar, obs.kind, obs.call_index, obs.change_kind) {
        (Some(sc), ImpactChangeKind::HostArgumentChanged, Some(call_index), Some(kind))
            if kind != ChangeKind::Removed =>
        {
            trace_omitted_default(ctx, sc, &rep_trace.transcript, call_index, &obs.path)
        }
        _ => None,
    };
    Some(ImpactGroup {
        id: String::new(),
        fingerprint: sha256_hex(key.as_bytes()),
        kind: obs.kind,
        export: rep_trace.transcript.export.clone(),
        extern_name: obs.extern_name.clone(),
        call_site: ctx.site(obs.call_at),
        path: obs.path.clone(),
        path_text: obs.path_text.clone(),
        before_display: obs.before_display.clone(),
        after_display: obs.after_display.clone(),
        before_value: obs.before.clone(),
        after_value: obs.after.clone(),
        affected_executions: members.len(),
        certain: members.iter().any(|m| m.obs.certain),
        cause,
        example_names: members
            .iter()
            .take(ctx.options.max_examples_per_group)
            .filter_map(|m| traces.get(m.index).map(|t| t.name.clone()))
            .collect(),
        representative_transcript_index: rep.index,
    })
}

/// Order groups (most affected executions first) and number them `g1`, `g2`, ....
/// Returns the groups and a map from group key to id.
fn number_groups(
    mut built: Vec<(String, ImpactGroup)>,
) -> (Vec<ImpactGroup>, BTreeMap<String, String>) {
    built.sort_by(|(_, a), (_, b)| {
        b.affected_executions
            .cmp(&a.affected_executions)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.export.cmp(&b.export))
            .then_with(|| a.extern_name.cmp(&b.extern_name))
            .then_with(|| a.path_text.cmp(&b.path_text))
            .then_with(|| a.fingerprint.cmp(&b.fingerprint))
    });
    let mut ids = BTreeMap::new();
    let groups = built
        .into_iter()
        .enumerate()
        .map(|(i, (key, mut group))| {
            group.id = format!("g{}", i.saturating_add(1));
            ids.insert(key, group.id.clone());
            group
        })
        .collect();
    (groups, ids)
}

fn summarize(
    executions: Vec<Execution>,
    traces: &[NamedTranscript],
    exec_keys: Vec<BTreeSet<String>>,
    ids: &BTreeMap<String, String>,
) -> (ImpactSummary, Vec<ExecutionImpact>) {
    let mut summary = ImpactSummary {
        total: traces.len(),
        ..ImpactSummary::default()
    };
    let mut reports = Vec::with_capacity(executions.len());
    for ((exec, named), keys) in executions.into_iter().zip(traces).zip(exec_keys) {
        let counter = match exec.status {
            ExecutionStatus::Invalid => Some(&mut summary.invalid),
            ExecutionStatus::Incomplete => Some(&mut summary.incomplete),
            ExecutionStatus::Unchanged => Some(&mut summary.unchanged),
            ExecutionStatus::Changed => None,
        };
        if let Some(counter) = counter {
            *counter = counter.saturating_add(1);
        }
        if !exec.observations.is_empty() {
            summary.changed = summary.changed.saturating_add(1);
        }
        let mut groups: Vec<String> = keys
            .iter()
            .filter_map(|key| ids.get(key).cloned())
            .collect();
        groups.sort_by_key(|id| id.get(1..).and_then(|n| n.parse::<usize>().ok()));
        reports.push(ExecutionImpact {
            name: named.name.clone(),
            status: exec.status,
            note: exec.note,
            groups,
        });
    }
    (summary, reports)
}

fn permissions_for(candidate: &Program, baseline: ImpactBaseline<'_>) -> PermissionStatus {
    let new = || ReachSnapshot::from_program(candidate);
    match baseline {
        ImpactBaseline::None => PermissionStatus::Unknown,
        ImpactBaseline::Program(old) => {
            PermissionStatus::Known(reach_diff(&ReachSnapshot::from_program(old), &new(), None))
        }
        ImpactBaseline::Reach(old) => PermissionStatus::Known(reach_diff(old, &new(), None)),
    }
}

/// Replay every transcript in `traces` against `candidate` and group what changed.
///
/// `sidecar` is used only when its digest matches `candidate` (or is empty): it supplies
/// declared field defaults for lifting old values and the construction sites that prove an
/// [`CauseKind::OmittedDefault`] cause. `baseline` supplies the old type table and the static
/// capability diff. See the module docs for the replay rules.
pub fn analyze_impact(
    candidate: &Program,
    sidecar: Option<&DebugSidecar>,
    baseline: ImpactBaseline<'_>,
    traces: &[NamedTranscript],
    options: &ImpactOptions,
) -> ImpactReport {
    let sidecar = sidecar
        .filter(|s| s.program_sha256.is_empty() || s.program_sha256 == program_sha256(candidate));
    let ctx = Ctx {
        candidate,
        base_types: baseline.types(),
        defaults: sidecar.map_or(&[], |s| s.defaults.as_slice()),
        options,
    };
    let executions: Vec<Execution> = traces
        .iter()
        .map(|t| replay_one(&ctx, &t.transcript))
        .collect();
    let (members, exec_keys) = collect_members(&executions, traces);
    let built = members
        .into_iter()
        .filter_map(|(key, members)| {
            build_group(&ctx, sidecar, traces, &key, members).map(|group| (key, group))
        })
        .collect();
    let (groups, ids) = number_groups(built);
    let (summary, executions) = summarize(executions, traces, exec_keys, &ids);
    ImpactReport {
        format: IMPACT_FORMAT,
        schema_version: IMPACT_SCHEMA_VERSION,
        summary,
        permissions: permissions_for(candidate, baseline),
        groups,
        executions,
    }
}

/// Human description of a group's change, such as `mcp_tools.post_reply visibility changed`.
pub fn describe_group(group: &ImpactGroup) -> String {
    let mut out = String::new();
    match group.kind {
        ImpactChangeKind::HostArgumentChanged => {
            let _ = write!(
                out,
                "{} {} changed",
                group.extern_name.as_deref().unwrap_or("?"),
                group.path_text
            );
        }
        ImpactChangeKind::HostCallAdded => {
            let _ = write!(
                out,
                "new call to {}",
                group.extern_name.as_deref().unwrap_or("?")
            );
        }
        ImpactChangeKind::HostCallRemoved => {
            let _ = write!(
                out,
                "call to {} no longer made",
                group.extern_name.as_deref().unwrap_or("?")
            );
        }
        ImpactChangeKind::HostExternChanged => {
            let _ = write!(
                out,
                "host call now goes to {}",
                group.extern_name.as_deref().unwrap_or("?")
            );
        }
        ImpactChangeKind::OutcomeChanged => {
            if group.path.is_empty() {
                let _ = write!(out, "{} return value changed", group.export);
            } else {
                let _ = write!(
                    out,
                    "{} return value {} changed",
                    group.export, group.path_text
                );
            }
        }
        ImpactChangeKind::TrapChanged => {
            let _ = write!(out, "{} ending changed", group.export);
        }
    }
    out
}

/// The value at `path` (starting with a [`PathSegment::Argument`]) of a host call's `args`,
/// such as the changed value of an [`ImpactGroup`] in a recorded call.
pub fn argument_value_at<'v>(args: &'v [HostValue], path: &[PathSegment]) -> Option<&'v HostValue> {
    value_at(args, path)
}
