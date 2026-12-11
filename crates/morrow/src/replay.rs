//! Morrow Replay: forkable time-travel timelines over one deterministic run.
//!
//! A [`ReplaySession`] opens a recorded run (or a pure call) as timeline `0`, a strict
//! [`DebugSession`]. [`ReplaySession::fork`] branches any timeline at a host call (answering
//! it differently) or at the export's arguments, and re-executes from the nearest in-memory
//! checkpoint:
//!
//! - calls before the fork point reuse the parent's replies,
//! - a later call reuses the parent's reply at the same index only when the extern name and
//!   arguments are identical and the reply still has the extern's declared return type,
//! - any other call pauses the timeline as [`TimelineStatus::AwaitingReply`] until the
//!   caller answers it with [`ReplaySession::provide`].
//!
//! The session never calls a live host and never invents a reply. Every answered call keeps
//! its [`ReplyProvenance`], and a finished timeline is an independent [`DebugSession`] plus a
//! v1 [`Transcript`] that [`crate::replay_transcript`] reproduces exactly, so it can be
//! scrubbed, compared side by side ([`ReplaySession::compare`]), or exported as a regression
//! test ([`ReplaySession::generate_test`]).

use std::fmt;
use std::sync::Arc;

use morrow_bytecode::{DebugSidecar, Program};
use morrow_core::json::JsonWriter;
use morrow_core::{HostError, HostValue, Limits, TypeTable};
use morrow_vm::{Host, HostCtx, HostReply, Step, Vm};

use crate::debug::{
    DebugError, DebugOptions, DebugSession, HostCallEvent, LineIndex, call_event, retained_vm_bytes,
};
use crate::replay_diff::conforms;
use crate::testgen::{
    GeneratedTest, TestGenError, TestGenOptions, display_value, test_from_transcript,
};
use crate::transcript::{
    RecordedCall, Transcript, extern_name, replay_transcript, write_host_value,
};
use crate::value_diff::{DiffLimits, ValueDiff, diff_args, diff_values};

/// Identifies one timeline of a [`ReplaySession`]; the opened run is `TimelineId(0)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimelineId(pub usize);

impl fmt::Display for TimelineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// Where a forked timeline departs from its parent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForkPoint {
    /// Answer host call `call_index` with `reply` instead. `host_fuel: None` keeps the fuel
    /// the parent's host charged for that call.
    Reply {
        call_index: usize,
        reply: Result<HostValue, String>,
        host_fuel: Option<u64>,
    },
    /// Re-run the export with different arguments (what-if input exploration).
    Args(Vec<HostValue>),
}

/// Where a host call's reply came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyProvenance {
    /// Taken from the recording (directly or reused by a fork).
    Recorded,
    /// The reply a [`ForkPoint::Reply`] substituted.
    Overridden,
    /// Supplied through [`ReplaySession::provide`] for a call the recording never answered.
    Simulated,
}

impl ReplyProvenance {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Recorded => "recorded",
            Self::Overridden => "overridden",
            Self::Simulated => "simulated",
        }
    }
}

/// A host call a timeline is paused on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingHostCall {
    pub call_index: usize,
    pub extern_name: String,
    pub args: Vec<HostValue>,
    /// Each argument as readable Morrow-like text.
    pub args_display: Vec<String>,
    /// Timeline point at the call instruction.
    pub step: usize,
    pub fuel_used: u64,
    pub source: Option<String>,
    pub line: Option<u32>,
    pub col: Option<u32>,
}

/// Whether a timeline has run to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineStatus {
    /// Returned or trapped; inspect it with [`ReplaySession::timeline`].
    Complete,
    /// Paused on a host call the recording cannot answer.
    AwaitingReply(PendingHostCall),
}

/// Lineage and provenance of one timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineMeta {
    pub id: TimelineId,
    pub parent: Option<TimelineId>,
    pub label: String,
    /// Host call the fork answered differently (`None` for the root and argument forks).
    pub fork_call_index: Option<usize>,
    /// Some host fuel was supplied by the caller rather than recorded, so fuel totals are
    /// estimates.
    pub simulated_host_fuel: bool,
    /// Provenance of every answered host call, by call index.
    pub reply_provenance: Vec<ReplyProvenance>,
}

/// Why a fork, reply, or comparison was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForkError {
    InvalidTimeline(TimelineId),
    /// The timeline has answered only `calls` host calls.
    InvalidCallIndex {
        call_index: usize,
        calls: usize,
    },
    /// The reply does not have the extern's declared return type.
    ReplyTypeMismatch {
        extern_name: String,
        expected_type: String,
        reply: HostValue,
    },
    /// Fork arguments do not match the export's parameters.
    ArgumentMismatch(String),
    NotAwaitingReply(TimelineId),
    NotComplete(TimelineId),
    Debug(DebugError),
    TestGen(TestGenError),
}

impl fmt::Display for ForkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTimeline(id) => write!(f, "no timeline {id}"),
            Self::InvalidCallIndex { call_index, calls } => write!(
                f,
                "host call #{call_index} does not exist; the timeline answered {calls} call(s)"
            ),
            Self::ReplyTypeMismatch {
                extern_name,
                expected_type,
                reply,
            } => write!(
                f,
                "reply {} is not a `{expected_type}`, the return type of `{extern_name}`",
                reply.format_canonical()
            ),
            Self::ArgumentMismatch(message) => write!(f, "invalid fork arguments: {message}"),
            Self::NotAwaitingReply(id) => write!(f, "timeline {id} is not awaiting a reply"),
            Self::NotComplete(id) => write!(f, "timeline {id} has not finished"),
            Self::Debug(err) => write!(f, "{err}"),
            Self::TestGen(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for ForkError {}

impl From<DebugError> for ForkError {
    fn from(err: DebugError) -> Self {
        Self::Debug(err)
    }
}

/// How one host call compares across two timelines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallCompareStatus {
    Same,
    ArgumentChanged,
    ReplyChanged,
    BothChanged,
    OnlyInA,
    OnlyInB,
    ExternChanged,
}

impl CallCompareStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::ArgumentChanged => "argument_changed",
            Self::ReplyChanged => "reply_changed",
            Self::BothChanged => "both_changed",
            Self::OnlyInA => "only_in_a",
            Self::OnlyInB => "only_in_b",
            Self::ExternChanged => "extern_changed",
        }
    }
}

/// Host call `call_index` of two timelines side by side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineCallComparison {
    pub call_index: usize,
    pub status: CallCompareStatus,
    pub extern_a: Option<String>,
    pub extern_b: Option<String>,
    /// Field-level argument changes (same extern, different arguments).
    pub arg_diff: Option<ValueDiff>,
    /// Field-level reply changes.
    pub reply_diff: Option<ValueDiff>,
    pub step_a: Option<usize>,
    pub step_b: Option<usize>,
}

/// Side-by-side comparison of two finished timelines, aligned by their common prefix and
/// then by host-call index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineDiff {
    pub timeline_a: TimelineId,
    pub timeline_b: TimelineId,
    /// Leading timeline points both runs share exactly.
    pub common_prefix_steps: usize,
    /// First point that differs in each timeline (`None` when the runs are identical).
    pub divergence_step_a: Option<usize>,
    pub divergence_step_b: Option<usize>,
    /// First host call that differs in name, arguments, reply, or host fuel.
    pub divergence_call_index: Option<usize>,
    pub outcome_changed: bool,
    pub outcome_a: String,
    pub outcome_b: String,
    /// Field-level change of the returned value (both runs returned).
    pub outcome_diff: Option<ValueDiff>,
    pub call_comparisons: Vec<TimelineCallComparison>,
    pub fuel_a: u64,
    pub fuel_b: u64,
    /// Either side's fuel includes host fuel supplied by the caller.
    pub fuel_simulated: bool,
    pub mem_peak_a: u64,
    pub mem_peak_b: u64,
    /// Instructions each run executed (its last step index).
    pub steps_a: usize,
    pub steps_b: usize,
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn push_opt_count(w: &mut JsonWriter, value: Option<usize>) {
    match value {
        Some(n) => w.push_u64(count(n)),
        None => w.push_null(),
    }
}

fn push_opt_str(w: &mut JsonWriter, value: Option<&str>) {
    match value {
        Some(s) => w.push_str(s),
        None => w.push_null(),
    }
}

fn push_opt_diff(w: &mut JsonWriter, value: Option<&ValueDiff>) {
    match value {
        Some(diff) => diff.write_json(w),
        None => w.push_null(),
    }
}

impl TimelineCallComparison {
    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"call_index\":");
        w.push_u64(count(self.call_index));
        w.push_raw(",\"status\":");
        w.push_str(self.status.as_str());
        w.push_raw(",\"extern_a\":");
        push_opt_str(w, self.extern_a.as_deref());
        w.push_raw(",\"extern_b\":");
        push_opt_str(w, self.extern_b.as_deref());
        w.push_raw(",\"arg_diff\":");
        push_opt_diff(w, self.arg_diff.as_ref());
        w.push_raw(",\"reply_diff\":");
        push_opt_diff(w, self.reply_diff.as_ref());
        w.push_raw(",\"step_a\":");
        push_opt_count(w, self.step_a);
        w.push_raw(",\"step_b\":");
        push_opt_count(w, self.step_b);
        w.push_char('}');
    }
}

impl TimelineDiff {
    /// Canonical JSON for editors, browsers, and scripted tests.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        self.write_json(&mut w);
        w.into_string()
    }

    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"timeline_a\":");
        w.push_u64(count(self.timeline_a.0));
        w.push_raw(",\"timeline_b\":");
        w.push_u64(count(self.timeline_b.0));
        w.push_raw(",\"common_prefix_steps\":");
        w.push_u64(count(self.common_prefix_steps));
        w.push_raw(",\"divergence_step_a\":");
        push_opt_count(w, self.divergence_step_a);
        w.push_raw(",\"divergence_step_b\":");
        push_opt_count(w, self.divergence_step_b);
        w.push_raw(",\"divergence_call_index\":");
        push_opt_count(w, self.divergence_call_index);
        w.push_raw(",\"outcome_changed\":");
        w.push_bool(self.outcome_changed);
        w.push_raw(",\"outcome_a\":");
        w.push_str(&self.outcome_a);
        w.push_raw(",\"outcome_b\":");
        w.push_str(&self.outcome_b);
        w.push_raw(",\"outcome_diff\":");
        push_opt_diff(w, self.outcome_diff.as_ref());
        w.push_raw(",\"call_comparisons\":[");
        for (i, call) in self.call_comparisons.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            call.write_json(w);
        }
        w.push_raw("],\"fuel_a\":");
        w.push_u64(self.fuel_a);
        w.push_raw(",\"fuel_b\":");
        w.push_u64(self.fuel_b);
        w.push_raw(",\"fuel_simulated\":");
        w.push_bool(self.fuel_simulated);
        w.push_raw(",\"mem_peak_a\":");
        w.push_u64(self.mem_peak_a);
        w.push_raw(",\"mem_peak_b\":");
        w.push_u64(self.mem_peak_b);
        w.push_raw(",\"steps_a\":");
        w.push_u64(count(self.steps_a));
        w.push_raw(",\"steps_b\":");
        w.push_u64(count(self.steps_b));
        w.push_char('}');
    }
}

impl PendingHostCall {
    /// Canonical JSON for editors, browsers, and scripted tests.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"call_index\":");
        w.push_u64(count(self.call_index));
        w.push_raw(",\"extern\":");
        w.push_str(&self.extern_name);
        w.push_raw(",\"args\":[");
        for (i, arg) in self.args.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            write_host_value(&mut w, arg);
        }
        w.push_raw("],\"args_display\":[");
        for (i, text) in self.args_display.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_str(text);
        }
        w.push_raw("],\"step\":");
        w.push_u64(count(self.step));
        w.push_raw(",\"fuel_used\":");
        w.push_u64(self.fuel_used);
        w.push_raw(",\"source\":");
        push_opt_str(&mut w, self.source.as_deref());
        w.push_raw(",\"line\":");
        match self.line {
            Some(n) => w.push_u32(n),
            None => w.push_null(),
        }
        w.push_raw(",\"col\":");
        match self.col {
            Some(n) => w.push_u32(n),
            None => w.push_null(),
        }
        w.push_char('}');
        w.into_string()
    }
}

// -------------------------------------------------------------------------------------------
// Fork execution
// -------------------------------------------------------------------------------------------

/// An unfinished forked run: a live VM plus every call answered so far.
#[derive(Clone)]
struct Run {
    export_idx: u32,
    args: Vec<HostValue>,
    limits: Limits,
    vm: Vm,
    /// Timeline point the VM is at.
    step: usize,
    calls: Vec<RecordedCall>,
    provenance: Vec<ReplyProvenance>,
    events: Vec<HostCallEvent>,
    /// Calls answered exactly as given, by index (the parent's prefix plus an override).
    forced: Vec<(RecordedCall, ReplyProvenance)>,
    /// The parent's calls, reused by index when the extern and arguments still match.
    candidates: Vec<(RecordedCall, ReplyProvenance)>,
    /// The VM ended (returned or trapped) before reaching another host call.
    ended: bool,
}

/// A paused timeline: the run and the call it is waiting on.
#[derive(Clone)]
struct Paused {
    run: Run,
    pending: PendingHostCall,
}

/// What a forked run asked the host when it paused.
struct Unanswered {
    extern_name: String,
    args: Vec<HostValue>,
}

/// Host that answers a forked run from forced replies and matching recorded ones, and
/// defers everything else. Never calls out.
struct ForkHost<'a> {
    program: &'a Program,
    calls: &'a mut Vec<RecordedCall>,
    provenance: &'a mut Vec<ReplyProvenance>,
    forced: &'a [(RecordedCall, ReplyProvenance)],
    candidates: &'a [(RecordedCall, ReplyProvenance)],
    unanswered: Option<Unanswered>,
    divergence: Option<String>,
}

impl ForkHost<'_> {
    fn answer(
        &mut self,
        call: &RecordedCall,
        provenance: ReplyProvenance,
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        self.calls.push(call.clone());
        self.provenance.push(provenance);
        if ctx.charge_fuel(call.host_fuel).is_err() {
            // The VM reports `OutOfFuel` regardless of this reply.
            return Err(HostError::new("out of fuel"));
        }
        call.reply
            .clone()
            .map(HostReply::Value)
            .map_err(HostError::new)
    }
}

impl Host for ForkHost<'_> {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        match self.call_step(extern_idx, args, ctx)? {
            HostReply::Value(value) => Ok(value),
            HostReply::Pending => Err(HostError::new("replay host deferred a call")),
        }
    }

    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        let index = self.calls.len();
        let name = extern_name(self.program, extern_idx);
        if let Some((forced, provenance)) = self.forced.get(index) {
            if forced.extern_name != name || forced.args != args {
                self.divergence = Some(format!(
                    "fork re-execution made {name} as host call #{index}, but the parent made {}",
                    forced.extern_name
                ));
                return Err(HostError::new("replay diverged"));
            }
            let (forced, provenance) = (forced.clone(), *provenance);
            return self.answer(&forced, provenance, ctx);
        }
        if let Some((candidate, provenance)) = self.candidates.get(index)
            && candidate.extern_name == name
            && candidate.args == args
            && reply_conforms(self.program, &name, &candidate.reply)
        {
            let (candidate, provenance) = (candidate.clone(), *provenance);
            return self.answer(&candidate, provenance, ctx);
        }
        self.unanswered = Some(Unanswered {
            extern_name: name,
            args: args.to_vec(),
        });
        Ok(HostReply::Pending)
    }
}

/// Whether `reply` is acceptable for extern `name` (errors always are).
fn reply_conforms(program: &Program, name: &str, reply: &Result<HostValue, String>) -> bool {
    check_reply(program, name, reply).is_ok()
}

fn check_reply(
    program: &Program,
    name: &str,
    reply: &Result<HostValue, String>,
) -> Result<(), ForkError> {
    let Ok(value) = reply else {
        return Ok(());
    };
    let ext = program
        .externs
        .iter()
        .find(|e| e.qualified_name == name)
        .ok_or_else(|| {
            ForkError::Debug(DebugError::Internal(format!("extern `{name}` not found")))
        })?;
    if conforms(value, &ext.sig.ret, &program.types, 0) {
        Ok(())
    } else {
        Err(ForkError::ReplyTypeMismatch {
            extern_name: name.to_owned(),
            expected_type: ext.sig.ret.display_with(&program.types),
            reply: value.clone(),
        })
    }
}

/// Where the next unfinished step of a run stopped.
enum Advance {
    Ended,
    Paused(PendingHostCall),
}

// -------------------------------------------------------------------------------------------
// Session
// -------------------------------------------------------------------------------------------

enum State {
    Complete(Box<DebugSession>),
    Paused(Box<Paused>),
}

struct Timeline {
    meta: TimelineMeta,
    status: TimelineStatus,
    state: State,
}

/// Everything a fork inherits from its parent timeline.
struct Parent {
    export_idx: u32,
    args: Vec<HostValue>,
    limits: Limits,
    calls: Vec<(RecordedCall, ReplyProvenance)>,
    events: Vec<HostCallEvent>,
    simulated_host_fuel: bool,
}

/// Forkable time-travel over one deterministic run. See the module docs.
pub struct ReplaySession {
    program: Arc<Program>,
    sidecar: Option<DebugSidecar>,
    options: DebugOptions,
    lines: LineIndex,
    timelines: Vec<Timeline>,
}

impl fmt::Debug for ReplaySession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplaySession")
            .field("timelines", &self.timelines.len())
            .finish_non_exhaustive()
    }
}

impl ReplaySession {
    /// Open the run recorded in `transcript` as timeline `0`. As strict as
    /// [`DebugSession::from_transcript`]: the transcript must replay exactly.
    pub fn open(
        program: Arc<Program>,
        transcript: &Transcript,
        sidecar: Option<DebugSidecar>,
        options: DebugOptions,
    ) -> Result<Self, DebugError> {
        let session = DebugSession::from_transcript_with(
            program.clone(),
            transcript,
            sidecar.clone(),
            options,
        )?;
        Ok(Self::with_root(
            program, sidecar, options, session, "recorded",
        ))
    }

    /// Open a call of a pure `export` as timeline `0` (see [`DebugSession::from_pure_call`]).
    pub fn open_pure(
        program: Arc<Program>,
        export: &str,
        args: &[HostValue],
        limits: Limits,
        sidecar: Option<DebugSidecar>,
        options: DebugOptions,
    ) -> Result<Self, DebugError> {
        let session = DebugSession::from_pure_call_with(
            program.clone(),
            export,
            args.to_vec(),
            limits,
            sidecar.clone(),
            options,
        )?;
        Ok(Self::with_root(
            program, sidecar, options, session, "original",
        ))
    }

    fn with_root(
        program: Arc<Program>,
        sidecar: Option<DebugSidecar>,
        options: DebugOptions,
        session: DebugSession,
        label: &str,
    ) -> Self {
        let lines = LineIndex::new(&program);
        let meta = TimelineMeta {
            id: TimelineId(0),
            parent: None,
            label: label.to_owned(),
            fork_call_index: None,
            simulated_host_fuel: false,
            reply_provenance: vec![ReplyProvenance::Recorded; session.host_calls().len()],
        };
        Self {
            program,
            sidecar,
            options,
            lines,
            timelines: vec![Timeline {
                meta,
                status: TimelineStatus::Complete,
                state: State::Complete(Box::new(session)),
            }],
        }
    }

    pub const fn program(&self) -> &Arc<Program> {
        &self.program
    }

    pub fn timeline_ids(&self) -> Vec<TimelineId> {
        (0..self.timelines.len()).map(TimelineId).collect()
    }

    pub fn meta(&self, id: TimelineId) -> Option<&TimelineMeta> {
        self.timelines.get(id.0).map(|t| &t.meta)
    }

    pub fn status(&self, id: TimelineId) -> Option<&TimelineStatus> {
        self.timelines.get(id.0).map(|t| &t.status)
    }

    /// The finished timeline's debugger (`None` while it awaits a reply).
    pub fn timeline(&mut self, id: TimelineId) -> Option<&mut DebugSession> {
        match &mut self.timelines.get_mut(id.0)?.state {
            State::Complete(session) => Some(session),
            State::Paused(_) => None,
        }
    }

    pub fn timeline_ref(&self, id: TimelineId) -> Option<&DebugSession> {
        match &self.timelines.get(id.0)?.state {
            State::Complete(session) => Some(session),
            State::Paused(_) => None,
        }
    }

    /// Every host call answered so far on timeline `id`, unsampled.
    pub fn call_events(&self, id: TimelineId) -> Option<&[HostCallEvent]> {
        match &self.timelines.get(id.0)?.state {
            State::Complete(session) => Some(session.call_events()),
            State::Paused(paused) => Some(&paused.run.events),
        }
    }

    /// Approximate logical bytes retained by every timeline's checkpoints and paused VMs.
    pub fn retained_checkpoint_bytes(&self) -> usize {
        self.timelines
            .iter()
            .map(|t| match &t.state {
                State::Complete(session) => session.total_checkpoint_bytes(),
                State::Paused(paused) => retained_vm_bytes(&paused.run.vm),
            })
            .fold(0usize, usize::saturating_add)
    }

    fn get(&self, id: TimelineId) -> Result<&Timeline, ForkError> {
        self.timelines
            .get(id.0)
            .ok_or(ForkError::InvalidTimeline(id))
    }

    fn complete(&self, id: TimelineId) -> Result<&DebugSession, ForkError> {
        match &self.get(id)?.state {
            State::Complete(session) => Ok(session),
            State::Paused(_) => Err(ForkError::NotComplete(id)),
        }
    }

    fn parent(&self, id: TimelineId) -> Result<Parent, ForkError> {
        let timeline = self.get(id)?;
        let provenance = &timeline.meta.reply_provenance;
        let pair = |calls: &[RecordedCall]| -> Vec<(RecordedCall, ReplyProvenance)> {
            calls
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let p = provenance
                        .get(i)
                        .copied()
                        .unwrap_or(ReplyProvenance::Recorded);
                    (c.clone(), p)
                })
                .collect()
        };
        Ok(match &timeline.state {
            State::Complete(session) => {
                let (args, limits) = session.call();
                Parent {
                    export_idx: session.export_index(),
                    args: args.to_vec(),
                    limits,
                    calls: pair(session.host_calls()),
                    events: session.call_events().to_vec(),
                    simulated_host_fuel: timeline.meta.simulated_host_fuel,
                }
            }
            State::Paused(paused) => Parent {
                export_idx: paused.run.export_idx,
                args: paused.run.args.clone(),
                limits: paused.run.limits,
                calls: pair(&paused.run.calls),
                events: paused.run.events.clone(),
                simulated_host_fuel: timeline.meta.simulated_host_fuel,
            },
        })
    }

    /// Branch timeline `from` at `at` into a new timeline and run it until it ends or reaches
    /// a host call the recording cannot answer.
    pub fn fork(
        &mut self,
        from: TimelineId,
        label: impl Into<String>,
        at: ForkPoint,
    ) -> Result<(TimelineId, TimelineStatus), ForkError> {
        let parent = self.parent(from)?;
        let mut simulated = parent.simulated_host_fuel;
        let (run, fork_call_index) = match at {
            ForkPoint::Reply {
                call_index,
                reply,
                host_fuel,
            } => {
                let Some((recorded, _)) = parent.calls.get(call_index) else {
                    return Err(ForkError::InvalidCallIndex {
                        call_index,
                        calls: parent.calls.len(),
                    });
                };
                check_reply(&self.program, &recorded.extern_name, &reply)?;
                simulated |= host_fuel.is_some_and(|f| f != recorded.host_fuel);
                let mut forced: Vec<(RecordedCall, ReplyProvenance)> =
                    parent.calls.get(..call_index).unwrap_or_default().to_vec();
                forced.push((
                    RecordedCall {
                        extern_name: recorded.extern_name.clone(),
                        args: recorded.args.clone(),
                        host_fuel: host_fuel.unwrap_or(recorded.host_fuel),
                        reply,
                    },
                    ReplyProvenance::Overridden,
                ));
                (
                    self.start_run(from, &parent, call_index, forced),
                    Some(call_index),
                )
            }
            ForkPoint::Args(args) => {
                self.check_args(parent.export_idx, &args)?;
                let run = self.fresh_run(
                    parent.export_idx,
                    args,
                    parent.limits,
                    Vec::new(),
                    parent.calls,
                );
                (run, None)
            }
        };
        let id = TimelineId(self.timelines.len());
        let meta = TimelineMeta {
            id,
            parent: Some(from),
            label: label.into(),
            fork_call_index,
            simulated_host_fuel: simulated,
            reply_provenance: Vec::new(),
        };
        let (status, state, provenance) = self.drive(run)?;
        let mut meta = meta;
        meta.reply_provenance = provenance;
        self.timelines.push(Timeline {
            meta,
            status: status.clone(),
            state,
        });
        Ok((id, status))
    }

    /// Answer the host call timeline `id` is paused on and run it further. The reply must
    /// have the extern's declared return type; `host_fuel` is recorded as simulated.
    pub fn provide(
        &mut self,
        id: TimelineId,
        reply: Result<HostValue, String>,
        host_fuel: u64,
    ) -> Result<TimelineStatus, ForkError> {
        let timeline = self.get(id)?;
        let State::Paused(paused) = &timeline.state else {
            return Err(ForkError::NotAwaitingReply(id));
        };
        check_reply(&self.program, &paused.pending.extern_name, &reply)?;
        // Work on a copy so a failure leaves the timeline paused where it was.
        let Paused { mut run, pending } = (**paused).clone();
        let call = RecordedCall {
            extern_name: pending.extern_name.clone(),
            args: pending.args.clone(),
            host_fuel,
            reply: reply.clone(),
        };
        let site = (pending.source.clone(), pending.line, pending.col);
        run.events.push(call_event(
            pending.call_index,
            pending.step,
            pending.fuel_used,
            &call,
            &site,
        ));
        run.calls.push(call);
        run.provenance.push(ReplyProvenance::Simulated);
        run.step = pending.step.saturating_add(1);
        if run
            .vm
            .provide(&self.program, reply.map_err(HostError::new), host_fuel)
            .is_err()
        {
            run.ended = true;
        }
        let (status, state, provenance) = self.drive(run)?;
        let timeline = self
            .timelines
            .get_mut(id.0)
            .ok_or(ForkError::InvalidTimeline(id))?;
        timeline.meta.simulated_host_fuel = true;
        timeline.meta.reply_provenance = provenance;
        timeline.status = status.clone();
        timeline.state = state;
        Ok(status)
    }

    /// Timeline `id` as a v1 transcript (`None` unless it has finished).
    pub fn transcript(&self, id: TimelineId) -> Option<Transcript> {
        self.timeline_ref(id).map(DebugSession::to_transcript)
    }

    /// A Morrow `test` block reproducing finished timeline `id` with mocks.
    pub fn generate_test(
        &self,
        id: TimelineId,
        options: &TestGenOptions,
    ) -> Result<GeneratedTest, ForkError> {
        let transcript = self.complete(id)?.to_transcript();
        test_from_transcript(&self.program, &transcript, options).map_err(ForkError::TestGen)
    }

    /// Compare two finished timelines side by side.
    pub fn compare(&self, a: TimelineId, b: TimelineId) -> Result<TimelineDiff, ForkError> {
        let sa = self.complete(a)?;
        let sb = self.complete(b)?;
        let simulated =
            self.get(a)?.meta.simulated_host_fuel || self.get(b)?.meta.simulated_host_fuel;
        Ok(compare_sessions(
            &self.program.types,
            a,
            sa,
            b,
            sb,
            simulated,
        ))
    }

    fn check_args(&self, export_idx: u32, args: &[HostValue]) -> Result<(), ForkError> {
        let func = usize::try_from(export_idx)
            .ok()
            .and_then(|i| self.program.funcs.get(i))
            .ok_or_else(|| {
                ForkError::Debug(DebugError::Internal(String::from("export missing")))
            })?;
        let params = &func.sig.params;
        if params.len() != args.len() {
            return Err(ForkError::ArgumentMismatch(format!(
                "`{}` takes {} argument(s), got {}",
                func.name,
                params.len(),
                args.len()
            )));
        }
        for (i, (ty, arg)) in params.iter().zip(args).enumerate() {
            if !conforms(arg, ty, &self.program.types, 0) {
                return Err(ForkError::ArgumentMismatch(format!(
                    "argument {i} {} is not a `{}`",
                    arg.format_canonical(),
                    ty.display_with(&self.program.types)
                )));
            }
        }
        Ok(())
    }

    /// A run of `export_idx(args)` from its first instruction.
    fn fresh_run(
        &self,
        export_idx: u32,
        args: Vec<HostValue>,
        limits: Limits,
        forced: Vec<(RecordedCall, ReplyProvenance)>,
        candidates: Vec<(RecordedCall, ReplyProvenance)>,
    ) -> Run {
        let mut vm = Vm::new();
        let ended = vm.start(&self.program, export_idx, &args, limits).is_err();
        Run {
            export_idx,
            args,
            limits,
            vm,
            step: 0,
            calls: Vec::new(),
            provenance: Vec::new(),
            events: Vec::new(),
            forced,
            candidates,
            ended,
        }
    }

    /// A run of `from` resumed from the nearest checkpoint before host call `call_index`.
    fn start_run(
        &self,
        from: TimelineId,
        parent: &Parent,
        call_index: usize,
        forced: Vec<(RecordedCall, ReplyProvenance)>,
    ) -> Run {
        let resume = self
            .complete(from)
            .ok()
            .and_then(|s| s.resume_point(call_index));
        let Some(resume) = resume else {
            return self.fresh_run(
                parent.export_idx,
                parent.args.clone(),
                parent.limits,
                forced,
                parent.calls.clone(),
            );
        };
        let prefix = parent.calls.get(..resume.calls).unwrap_or_default();
        Run {
            export_idx: parent.export_idx,
            args: parent.args.clone(),
            limits: parent.limits,
            vm: resume.vm,
            step: resume.step,
            calls: prefix.iter().map(|(c, _)| c.clone()).collect(),
            provenance: prefix.iter().map(|(_, p)| *p).collect(),
            events: parent
                .events
                .get(..resume.calls)
                .unwrap_or_default()
                .to_vec(),
            forced,
            candidates: parent.calls.clone(),
            ended: false,
        }
    }

    /// Run until the end or an unanswerable host call, then index a finished run.
    fn drive(
        &self,
        mut run: Run,
    ) -> Result<(TimelineStatus, State, Vec<ReplyProvenance>), ForkError> {
        match self.advance(&mut run)? {
            Advance::Paused(pending) => {
                let provenance = run.provenance.clone();
                let status = TimelineStatus::AwaitingReply(pending.clone());
                Ok((
                    status,
                    State::Paused(Box::new(Paused { run, pending })),
                    provenance,
                ))
            }
            Advance::Ended => {
                let provenance = run.provenance;
                let session = DebugSession::from_calls(
                    self.program.clone(),
                    self.sidecar.clone(),
                    run.export_idx,
                    run.args,
                    run.limits,
                    run.calls,
                    self.options,
                )?;
                // The exported transcript must replay strictly on its own.
                replay_transcript(&self.program, &session.to_transcript())
                    .map_err(DebugError::Replay)?;
                Ok((
                    TimelineStatus::Complete,
                    State::Complete(Box::new(session)),
                    provenance,
                ))
            }
        }
    }

    fn advance(&self, run: &mut Run) -> Result<Advance, ForkError> {
        let program = &*self.program;
        let max_steps = self.options.max_steps;
        while !run.ended {
            if run.step > max_steps {
                return Err(ForkError::Debug(DebugError::TooManySteps { max_steps }));
            }
            let pre_step = run.step;
            let pre_fuel = run.vm.stats().fuel_used;
            let pre_pos = run.vm.position();
            let before = run.calls.len();
            let (resumed, unanswered, divergence) = {
                let mut host = ForkHost {
                    program,
                    calls: &mut run.calls,
                    provenance: &mut run.provenance,
                    forced: &run.forced,
                    candidates: &run.candidates,
                    unanswered: None,
                    divergence: None,
                };
                let resumed = run.vm.resume(program, &mut host, 1);
                (resumed, host.unanswered, host.divergence)
            };
            if let Some(message) = divergence {
                return Err(ForkError::Debug(DebugError::Internal(message)));
            }
            if run.calls.len() > before {
                let site = self.lines.locate(program, pre_pos);
                for index in before..run.calls.len() {
                    if let Some(call) = run.calls.get(index) {
                        run.events
                            .push(call_event(index, pre_step, pre_fuel, call, &site));
                    }
                }
            }
            match resumed {
                Ok(Step::Yielded) => run.step = run.step.saturating_add(1),
                Ok(Step::HostCall(_)) => {
                    let Some(Unanswered { extern_name, args }) = unanswered else {
                        return Err(ForkError::Debug(DebugError::Internal(String::from(
                            "fork paused without a pending call",
                        ))));
                    };
                    let (source, line, col) = self.lines.locate(program, pre_pos);
                    let args_display = args
                        .iter()
                        .map(|a| display_value(a, &program.types))
                        .collect();
                    return Ok(Advance::Paused(PendingHostCall {
                        call_index: run.calls.len(),
                        extern_name,
                        args,
                        args_display,
                        step: pre_step,
                        fuel_used: pre_fuel,
                        source,
                        line,
                        col,
                    }));
                }
                Ok(Step::Done(_)) | Err(_) => run.ended = true,
            }
        }
        Ok(Advance::Ended)
    }
}

// -------------------------------------------------------------------------------------------
// Comparison
// -------------------------------------------------------------------------------------------

fn describe_outcome(session: &DebugSession, types: &TypeTable) -> String {
    match session.outcome() {
        Ok(value) => format!("value {}", display_value(value, types)),
        Err(trap) => format!("trap {}: {}", trap.kind, trap.message),
    }
}

/// A reply as a value, wrapping errors so `Ok` and `Err` replies can be diffed.
fn reply_value(reply: &Result<HostValue, String>) -> HostValue {
    let (variant, payload) = match reply {
        Ok(value) => ("Ok", value.clone()),
        Err(message) => ("Err", HostValue::String(message.clone())),
    };
    HostValue::Variant {
        type_name: String::from("Result"),
        variant_name: variant.to_owned(),
        fields: vec![payload],
    }
}

fn reply_diff(
    a: &Result<HostValue, String>,
    b: &Result<HostValue, String>,
    types: &TypeTable,
) -> ValueDiff {
    match (a, b) {
        (Ok(a), Ok(b)) => diff_values(a, types, b, types, DiffLimits::default()),
        _ => diff_values(
            &reply_value(a),
            types,
            &reply_value(b),
            types,
            DiffLimits::default(),
        ),
    }
}

fn compare_call(
    index: usize,
    a: Option<&RecordedCall>,
    b: Option<&RecordedCall>,
    events_a: &[HostCallEvent],
    events_b: &[HostCallEvent],
    types: &TypeTable,
) -> TimelineCallComparison {
    let mut out = TimelineCallComparison {
        call_index: index,
        status: CallCompareStatus::Same,
        extern_a: a.map(|c| c.extern_name.clone()),
        extern_b: b.map(|c| c.extern_name.clone()),
        arg_diff: None,
        reply_diff: None,
        step_a: events_a.get(index).map(|e| e.step),
        step_b: events_b.get(index).map(|e| e.step),
    };
    out.status = match (a, b) {
        (Some(_), None) => CallCompareStatus::OnlyInA,
        (None, Some(_)) => CallCompareStatus::OnlyInB,
        (None, None) => CallCompareStatus::Same,
        (Some(a), Some(b)) if a.extern_name != b.extern_name => CallCompareStatus::ExternChanged,
        (Some(a), Some(b)) => {
            let args_changed = a.args != b.args;
            let reply_changed = a.reply != b.reply;
            if args_changed {
                out.arg_diff = Some(diff_args(
                    &a.args,
                    types,
                    &b.args,
                    types,
                    DiffLimits::default(),
                ));
            }
            if reply_changed {
                out.reply_diff = Some(reply_diff(&a.reply, &b.reply, types));
            }
            match (args_changed, reply_changed) {
                (true, true) => CallCompareStatus::BothChanged,
                (true, false) => CallCompareStatus::ArgumentChanged,
                (false, true) => CallCompareStatus::ReplyChanged,
                (false, false) => CallCompareStatus::Same,
            }
        }
    };
    out
}

fn compare_sessions(
    types: &TypeTable,
    id_a: TimelineId,
    a: &DebugSession,
    id_b: TimelineId,
    b: &DebugSession,
    fuel_simulated: bool,
) -> TimelineDiff {
    let calls_a = a.host_calls();
    let calls_b = b.host_calls();
    let events_a = a.call_events();
    let events_b = b.call_events();
    let n = calls_a.len().max(calls_b.len());
    let call_comparisons: Vec<TimelineCallComparison> = (0..n)
        .map(|i| compare_call(i, calls_a.get(i), calls_b.get(i), events_a, events_b, types))
        .collect();
    let divergence_call_index = (0..n).find(|&i| calls_a.get(i) != calls_b.get(i));
    let (args_a, limits_a) = a.call();
    let (args_b, limits_b) = b.call();
    let same_start = args_a == args_b && limits_a == limits_b;
    let common = if same_start {
        let points = a.common_point_prefix(b);
        // A differing reply changes state right after the call's own point.
        let by_call = divergence_call_index.and_then(|i| {
            let sa = events_a.get(i).map(|e| e.step);
            let sb = events_b.get(i).map(|e| e.step);
            sa.into_iter().chain(sb).min().map(|s| s.saturating_add(1))
        });
        by_call.map_or(points, |c| points.min(c))
    } else {
        0
    };
    let steps_a = a.last_step();
    let steps_b = b.last_step();
    let outcome_changed = a.outcome() != b.outcome();
    let identical = same_start
        && divergence_call_index.is_none()
        && !outcome_changed
        && common == a.step_count()
        && common == b.step_count();
    let (divergence_step_a, divergence_step_b) = if identical {
        (None, None)
    } else {
        (
            Some(common.min(a.last_step())),
            Some(common.min(b.last_step())),
        )
    };
    let outcome_diff = match (a.outcome(), b.outcome()) {
        (Ok(va), Ok(vb)) if va != vb => {
            Some(diff_values(va, types, vb, types, DiffLimits::default()))
        }
        _ => None,
    };
    TimelineDiff {
        timeline_a: id_a,
        timeline_b: id_b,
        common_prefix_steps: common,
        divergence_step_a,
        divergence_step_b,
        divergence_call_index,
        outcome_changed,
        outcome_a: describe_outcome(a, types),
        outcome_b: describe_outcome(b, types),
        outcome_diff,
        call_comparisons,
        fuel_a: a.run_stats().fuel_used,
        fuel_b: b.run_stats().fuel_used,
        fuel_simulated,
        mem_peak_a: a.run_stats().mem_peak,
        mem_peak_b: b.run_stats().mem_peak,
        steps_a,
        steps_b,
    }
}
