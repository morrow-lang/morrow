//! Replay-backed time-travel debugging.
//!
//! A [`DebugSession`] re-executes one deterministic run (a recorded [`Transcript`], or a pure
//! export call) one instruction at a time and indexes every stop point by `fuel_used`, the
//! run's monotonic clock. Any point can then be reconstructed exactly, forwards or backwards,
//! because the VM is deterministic and host replies come from the recording.
//!
//! Construction runs the program once, recording a compact timeline (fuel, memory, call
//! depth, source location, and host calls made so far per instruction) plus periodic
//! in-memory VM checkpoints. Reverse steps restore the nearest checkpoint and re-run at most
//! one checkpoint interval; forward steps continue from a cached VM.
//!
//! Inspection never perturbs the run: frames and values come from
//! [`Vm::inspect`](morrow_vm::Vm::inspect), which charges no fuel and changes no reference
//! counts. Local names come from an optional [`DebugSidecar`]; without one, slots are shown
//! as `local#0`, `local#1`, ...

use std::fmt;
use std::sync::Arc;

use morrow_bytecode::{DebugEntry, DebugSidecar, LocalSymbol, Program};
use morrow_core::json::JsonWriter;
use morrow_core::{HostValue, Limits, RunStats, Trap, TrapKind};
use morrow_vm::{DebugValue, FrameView, Step, Vm, VmInspection, VmPosition, VmStatus};

use crate::schema::program_sha256;
use crate::transcript::{
    RecordedCall, RecordedOutcome, ReplayError, Replayer, TRANSCRIPT_VERSION, Transcript,
    write_host_value,
};

/// Limits on the work and memory a [`DebugSession`] may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebugOptions {
    /// Most instructions the debugged run may execute (each costs one timeline entry).
    pub max_steps: usize,
    /// Value-node budget for each inspected stop (see `Vm::inspect`).
    pub max_nodes: usize,
    /// Most in-memory VM checkpoints kept for reverse stepping.
    pub max_checkpoints: usize,
    /// A checkpoint is skipped while the run holds more live logical bytes than this.
    pub checkpoint_max_bytes: u64,
}

impl Default for DebugOptions {
    fn default() -> Self {
        Self {
            max_steps: 2_000_000,
            max_nodes: 4096,
            max_checkpoints: 64,
            checkpoint_max_bytes: 8 * 1024 * 1024,
        }
    }
}

/// Why a debug session could not be built or moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugError {
    /// The transcript does not replay against this program.
    Replay(ReplayError),
    ExportNotFound(String),
    /// A pure session was requested for an export that can reach host externs.
    ImpureExport {
        export: String,
        externs: Vec<String>,
    },
    /// The sidecar was built for a different program.
    SidecarMismatch {
        expected: String,
        actual: String,
    },
    /// The run executes more instructions than [`DebugOptions::max_steps`].
    TooManySteps {
        max_steps: usize,
    },
    /// Re-execution did not reproduce the indexed timeline (a bug, never user error).
    Internal(String),
}

impl fmt::Display for DebugError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Replay(err) => write!(f, "transcript does not replay: {err}"),
            Self::ExportNotFound(name) => write!(f, "export `{name}` not found"),
            Self::ImpureExport { export, externs } => write!(
                f,
                "export `{export}` can call host functions ({}); record a transcript and debug that instead",
                externs.join(", ")
            ),
            Self::SidecarMismatch { expected, actual } => write!(
                f,
                "debug sidecar belongs to program {expected}, not {actual}"
            ),
            Self::TooManySteps { max_steps } => write!(
                f,
                "run executes more than {max_steps} instructions; too long to debug"
            ),
            Self::Internal(message) => write!(f, "internal debugger error: {message}"),
        }
    }
}

impl std::error::Error for DebugError {}

/// A source line to stop at, optionally restricted to one source (module) name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Breakpoint {
    pub line: u32,
    pub source: Option<String>,
}

impl Breakpoint {
    pub const fn line(line: u32) -> Self {
        Self { line, source: None }
    }
}

/// Why the session stopped where it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The first point of the run.
    Entry,
    Step,
    Breakpoint,
    /// The run's final point (returned or trapped).
    End,
    Seek,
}

impl StopReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Entry => "entry",
            Self::Step => "step",
            Self::Breakpoint => "breakpoint",
            Self::End => "end",
            Self::Seek => "seek",
        }
    }
}

/// One local variable of a stopped frame.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedValue {
    pub slot: u32,
    /// Source name from the sidecar, or `local#<slot>` without one.
    pub name: String,
    pub value: DebugValue,
}

/// One call frame at a stop, innermost first in [`StopState::frames`].
#[derive(Debug, Clone, PartialEq)]
pub struct StopFrame {
    pub func_idx: u32,
    pub func_name: String,
    /// Instruction the frame is at (next to run for the innermost live frame).
    pub pc: u32,
    pub op_text: String,
    pub source: Option<String>,
    pub span: Option<(u32, u32)>,
    pub line: Option<u32>,
    pub col: Option<u32>,
    /// Locals in scope (named and in scope with a sidecar; every slot without one).
    pub locals: Vec<NamedValue>,
    /// Operand stack, bottom first.
    pub stack: Vec<DebugValue>,
}

/// Most recent host calls included in a [`StopState`].
pub const MAX_STOP_CALLS: usize = 32;

/// Everything about the run at one point of its timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct StopState {
    pub reason: StopReason,
    /// Index of this point in the timeline (`0..=last_step`).
    pub step: usize,
    pub last_step: usize,
    pub fuel_used: u64,
    pub total_fuel: u64,
    pub mem_live: u64,
    pub mem_peak: u64,
    /// Host calls answered before this point.
    pub call_index: usize,
    pub status: VmStatus,
    pub trap_kind: Option<TrapKind>,
    pub trap_message: Option<String>,
    pub return_value: Option<HostValue>,
    pub frames: Vec<StopFrame>,
    /// The last (up to [`MAX_STOP_CALLS`]) host calls answered before this point.
    pub host_calls_so_far: Vec<RecordedCall>,
    /// Earlier host calls left out of `host_calls_so_far`.
    pub host_calls_omitted: usize,
}

impl StopState {
    /// Innermost frame's source line, if known.
    pub fn line(&self) -> Option<u32> {
        self.frames.first().and_then(|f| f.line)
    }

    /// Canonical JSON for editors, browsers, and scripted tests.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        self.write_json(&mut w);
        w.into_string()
    }

    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"reason\":");
        w.push_str(self.reason.as_str());
        w.push_raw(",\"step\":");
        w.push_u64(count(self.step));
        w.push_raw(",\"last_step\":");
        w.push_u64(count(self.last_step));
        w.push_raw(",\"fuel_used\":");
        w.push_u64(self.fuel_used);
        w.push_raw(",\"total_fuel\":");
        w.push_u64(self.total_fuel);
        w.push_raw(",\"mem_live\":");
        w.push_u64(self.mem_live);
        w.push_raw(",\"mem_peak\":");
        w.push_u64(self.mem_peak);
        w.push_raw(",\"call_index\":");
        w.push_u64(count(self.call_index));
        w.push_raw(",\"status\":");
        w.push_str(self.status.as_str());
        w.push_raw(",\"trap\":");
        match (&self.trap_kind, &self.trap_message) {
            (Some(kind), Some(message)) => {
                w.push_raw("{\"kind\":");
                w.push_str(kind.as_str());
                w.push_raw(",\"message\":");
                w.push_str(message);
                w.push_char('}');
            }
            _ => w.push_null(),
        }
        w.push_raw(",\"return_value\":");
        match &self.return_value {
            Some(value) => write_host_value(w, value),
            None => w.push_null(),
        }
        w.push_raw(",\"frames\":[");
        for (i, frame) in self.frames.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            write_frame(w, frame);
        }
        w.push_raw("],\"host_calls\":[");
        for (i, call) in self.host_calls_so_far.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"index\":");
            w.push_u64(count(self.host_calls_omitted.saturating_add(i)));
            w.push_raw(",\"extern\":");
            w.push_str(&call.extern_name);
            w.push_raw(",\"args\":[");
            for (j, arg) in call.args.iter().enumerate() {
                if j > 0 {
                    w.push_char(',');
                }
                write_host_value(w, arg);
            }
            w.push_raw("],\"host_fuel\":");
            w.push_u64(call.host_fuel);
            match &call.reply {
                Ok(value) => {
                    w.push_raw(",\"reply\":");
                    write_host_value(w, value);
                }
                Err(message) => {
                    w.push_raw(",\"error\":");
                    w.push_str(message);
                }
            }
            w.push_char('}');
        }
        w.push_raw("],\"host_calls_omitted\":");
        w.push_u64(count(self.host_calls_omitted));
        w.push_char('}');
    }
}

fn write_frame(w: &mut JsonWriter, frame: &StopFrame) {
    w.push_raw("{\"func_idx\":");
    w.push_u32(frame.func_idx);
    w.push_raw(",\"func_name\":");
    w.push_str(&frame.func_name);
    w.push_raw(",\"pc\":");
    w.push_u32(frame.pc);
    w.push_raw(",\"op\":");
    w.push_str(&frame.op_text);
    w.push_raw(",\"source\":");
    match &frame.source {
        Some(source) => w.push_str(source),
        None => w.push_null(),
    }
    w.push_raw(",\"span\":");
    match frame.span {
        Some((start, end)) => {
            w.push_char('[');
            w.push_u32(start);
            w.push_char(',');
            w.push_u32(end);
            w.push_char(']');
        }
        None => w.push_null(),
    }
    w.push_raw(",\"line\":");
    push_opt_u32(w, frame.line);
    w.push_raw(",\"col\":");
    push_opt_u32(w, frame.col);
    w.push_raw(",\"locals\":[");
    for (i, local) in frame.locals.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"slot\":");
        w.push_u32(local.slot);
        w.push_raw(",\"name\":");
        w.push_str(&local.name);
        w.push_raw(",\"text\":");
        w.push_str(&local.value.display());
        w.push_raw(",\"value\":");
        local.value.write_json(w);
        w.push_char('}');
    }
    w.push_raw("],\"stack\":[");
    for (i, value) in frame.stack.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        value.write_json(w);
    }
    w.push_raw("]}");
}

fn push_opt_u32(w: &mut JsonWriter, value: Option<u32>) {
    match value {
        Some(n) => w.push_u32(n),
        None => w.push_null(),
    }
}

/// One sample of the run for scrubber graphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimelinePoint {
    pub step: usize,
    pub fuel: u64,
    pub mem_live: u64,
    pub depth: u32,
    pub line: Option<u32>,
    /// `start`, `step`, `call`, `return`, `host_call`, `end`, or `trap`.
    pub event: &'static str,
}

impl TimelinePoint {
    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"step\":");
        w.push_u64(count(self.step));
        w.push_raw(",\"fuel\":");
        w.push_u64(self.fuel);
        w.push_raw(",\"mem_live\":");
        w.push_u64(self.mem_live);
        w.push_raw(",\"depth\":");
        w.push_u32(self.depth);
        w.push_raw(",\"line\":");
        push_opt_u32(w, self.line);
        w.push_raw(",\"event\":");
        w.push_str(self.event);
        w.push_char('}');
    }
}

/// One host call of the debugged run, unsampled: every call is indexed exactly, even when
/// [`DebugSession::timeline_samples`] downsamples the timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCallEvent {
    /// Position of the call in the run's host-call sequence.
    pub call_index: usize,
    /// Timeline point at the call instruction, before the host answered.
    pub step: usize,
    /// `fuel_used` at that point.
    pub fuel_used: u64,
    pub extern_name: String,
    pub args: Vec<HostValue>,
    pub reply: Result<HostValue, String>,
    /// Extra fuel the host charged for the call.
    pub host_fuel: u64,
    /// Source (module) name of the call site, if known.
    pub source: Option<String>,
    pub line: Option<u32>,
    pub col: Option<u32>,
}

impl HostCallEvent {
    /// Canonical JSON for editors, browsers, and scripted tests.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        self.write_json(&mut w);
        w.into_string()
    }

    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"call_index\":");
        w.push_u64(count(self.call_index));
        w.push_raw(",\"step\":");
        w.push_u64(count(self.step));
        w.push_raw(",\"fuel_used\":");
        w.push_u64(self.fuel_used);
        w.push_raw(",\"extern\":");
        w.push_str(&self.extern_name);
        w.push_raw(",\"args\":[");
        for (i, arg) in self.args.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            write_host_value(w, arg);
        }
        w.push_raw("],\"host_fuel\":");
        w.push_u64(self.host_fuel);
        match &self.reply {
            Ok(value) => {
                w.push_raw(",\"reply\":");
                write_host_value(w, value);
            }
            Err(message) => {
                w.push_raw(",\"error\":");
                w.push_str(message);
            }
        }
        w.push_raw(",\"source\":");
        match &self.source {
            Some(source) => w.push_str(source),
            None => w.push_null(),
        }
        w.push_raw(",\"line\":");
        push_opt_u32(w, self.line);
        w.push_raw(",\"col\":");
        push_opt_u32(w, self.col);
        w.push_char('}');
    }
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// No debug entry for a point.
const NO_ENTRY: u32 = u32::MAX;

/// Compact per-instruction timeline entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Point {
    fuel: u64,
    mem_live: u64,
    /// Host calls answered so far.
    calls: u32,
    func_idx: u32,
    /// Index into [`LineIndex::entries`] for the innermost frame's position.
    entry: u32,
    depth: u16,
}

/// `Program::debug_entries` sorted by `(func_idx, pc)` for `O(log n)` lookups.
pub(crate) struct LineIndex {
    entries: Vec<DebugEntry>,
}

impl LineIndex {
    pub(crate) fn new(program: &Program) -> Self {
        let mut entries = program.debug_entries.clone();
        // Stable: among equal keys the later table entry stays later and wins, exactly as
        // in `Program::lookup_debug`.
        entries.sort_by_key(|e| (e.func_idx, e.pc));
        Self { entries }
    }

    /// Latest entry of `func_idx` at or before `pc`.
    fn lookup(&self, func_idx: u32, pc: u32) -> u32 {
        let end = self
            .entries
            .partition_point(|e| (e.func_idx, e.pc) <= (func_idx, pc));
        let Some(idx) = end.checked_sub(1) else {
            return NO_ENTRY;
        };
        match self.entries.get(idx) {
            Some(e) if e.func_idx == func_idx => u32::try_from(idx).unwrap_or(NO_ENTRY),
            _ => NO_ENTRY,
        }
    }

    fn get(&self, entry: u32) -> Option<&DebugEntry> {
        usize::try_from(entry)
            .ok()
            .and_then(|i| self.entries.get(i))
    }

    fn line(&self, entry: u32) -> Option<u32> {
        self.get(entry).map(|e| e.line)
    }

    /// `(source, line, col)` of debug entry `entry`.
    fn location(&self, program: &Program, entry: u32) -> CallSite {
        self.get(entry).map_or((None, None, None), |e| {
            let source = usize::try_from(e.source_id)
                .ok()
                .and_then(|i| program.debug_sources.get(i))
                .cloned();
            (source, Some(e.line), Some(e.col))
        })
    }

    /// `(source, line, col)` of the instruction at `pos` (from `Vm::position`).
    pub(crate) fn locate(&self, program: &Program, pos: Option<VmPosition>) -> CallSite {
        pos.map_or((None, None, None), |pos| {
            self.location(program, self.lookup(pos.func_idx, pos.pc))
        })
    }
}

/// Source name, line, and column of an instruction.
pub(crate) type CallSite = (Option<String>, Option<u32>, Option<u32>);

/// Approximate fixed cost of one retained VM checkpoint beyond its live heap bytes (frames,
/// operand stack, and bookkeeping).
const CHECKPOINT_OVERHEAD_BYTES: usize = 512;

/// Approximate bytes a retained copy of `vm` holds.
pub(crate) fn retained_vm_bytes(vm: &Vm) -> usize {
    usize::try_from(vm.mem_live())
        .unwrap_or(usize::MAX)
        .saturating_add(CHECKPOINT_OVERHEAD_BYTES)
}

/// A cloned VM positioned at timeline point `step`, before host call `calls` is made.
pub(crate) struct ResumePoint {
    pub(crate) step: usize,
    pub(crate) vm: Vm,
    pub(crate) calls: usize,
}

/// A saved VM at a timeline point, with the host calls answered so far.
#[derive(Clone)]
struct Checkpoint {
    step: usize,
    vm: Vm,
    calls: usize,
}

/// How the debugged run ended.
struct End {
    result: Result<HostValue, Trap>,
    stats: RunStats,
    /// Crashed frames, captured before the trap unwound.
    postmortem: Option<VmInspection>,
}

/// Deterministic, replay-backed time-travel debugger over one run. See the module docs.
pub struct DebugSession {
    program: Arc<Program>,
    sidecar: Option<DebugSidecar>,
    export_idx: u32,
    args: Vec<HostValue>,
    limits: Limits,
    calls: Vec<RecordedCall>,
    /// Every host call, unsampled.
    events: Vec<HostCallEvent>,
    options: DebugOptions,
    lines: LineIndex,
    points: Vec<Point>,
    checkpoints: Vec<Checkpoint>,
    end: End,
    current: usize,
    /// VM positioned at `cursor.step`, reused by forward moves.
    cursor: Option<Checkpoint>,
}

impl fmt::Debug for DebugSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DebugSession")
            .field("export_idx", &self.export_idx)
            .field("steps", &self.points.len())
            .field("current", &self.current)
            .field("checkpoints", &self.checkpoints.len())
            .finish_non_exhaustive()
    }
}

impl DebugSession {
    /// Debug the run recorded in `transcript`. Fails unless the transcript replays exactly
    /// (same host calls, outcome, and counters) against `program`.
    pub fn from_transcript(
        program: Arc<Program>,
        transcript: &Transcript,
        sidecar: Option<DebugSidecar>,
    ) -> Result<Self, DebugError> {
        Self::from_transcript_with(program, transcript, sidecar, DebugOptions::default())
    }

    /// [`DebugSession::from_transcript`] with explicit [`DebugOptions`].
    pub fn from_transcript_with(
        program: Arc<Program>,
        transcript: &Transcript,
        sidecar: Option<DebugSidecar>,
        options: DebugOptions,
    ) -> Result<Self, DebugError> {
        if transcript.version != TRANSCRIPT_VERSION {
            return Err(DebugError::Replay(ReplayError::UnsupportedVersion(
                transcript.version,
            )));
        }
        let actual = program_sha256(&program);
        if actual != transcript.program_sha256 {
            return Err(DebugError::Replay(ReplayError::ProgramMismatch {
                expected: transcript.program_sha256.clone(),
                actual,
            }));
        }
        let (export_idx, _) = program.find_export(&transcript.export).ok_or_else(|| {
            DebugError::Replay(ReplayError::ExportNotFound(transcript.export.clone()))
        })?;
        let session = Self::build(
            program,
            sidecar,
            export_idx,
            transcript.args.clone(),
            transcript.limits,
            transcript.calls.clone(),
            options,
        )?;
        session.verify(transcript)?;
        Ok(session)
    }

    /// Debug a call of `export`, which must not be able to reach any host extern.
    pub fn from_pure_call(
        program: Arc<Program>,
        export: &str,
        args: Vec<HostValue>,
        limits: Limits,
        sidecar: Option<DebugSidecar>,
    ) -> Result<Self, DebugError> {
        Self::from_pure_call_with(
            program,
            export,
            args,
            limits,
            sidecar,
            DebugOptions::default(),
        )
    }

    /// [`DebugSession::from_pure_call`] with explicit [`DebugOptions`].
    pub fn from_pure_call_with(
        program: Arc<Program>,
        export: &str,
        args: Vec<HostValue>,
        limits: Limits,
        sidecar: Option<DebugSidecar>,
        options: DebugOptions,
    ) -> Result<Self, DebugError> {
        let (export_idx, _) = program
            .find_export(export)
            .ok_or_else(|| DebugError::ExportNotFound(export.to_owned()))?;
        let externs: Vec<String> = program
            .reachable_externs(export_idx)
            .into_iter()
            .filter_map(|i| usize::try_from(i).ok())
            .filter_map(|i| program.externs.get(i))
            .map(|e| e.qualified_name.clone())
            .collect();
        if !externs.is_empty() {
            return Err(DebugError::ImpureExport {
                export: export.to_owned(),
                externs,
            });
        }
        Self::build(
            program,
            sidecar,
            export_idx,
            args,
            limits,
            Vec::new(),
            options,
        )
    }

    #[allow(clippy::too_many_arguments)] // private constructor shared by both entry points
    fn build(
        program: Arc<Program>,
        sidecar: Option<DebugSidecar>,
        export_idx: u32,
        args: Vec<HostValue>,
        limits: Limits,
        calls: Vec<RecordedCall>,
        options: DebugOptions,
    ) -> Result<Self, DebugError> {
        check_sidecar(&program, sidecar.as_ref())?;
        let lines = LineIndex::new(&program);
        let mut points: Vec<Point> = Vec::new();
        let mut events: Vec<HostCallEvent> = Vec::new();
        let mut checkpoints: Vec<Checkpoint> = Vec::new();
        let mut interval: usize = 256;
        let mut vm = Vm::new();
        vm.set_postmortem_capture(Some(options.max_nodes));
        let mut host = Replayer::new(&program, &calls, 0);
        let started = vm.start(&program, export_idx, &args, limits);
        #[allow(clippy::single_match_else)] // both arms are substantial
        let end = match started {
            Err(trap) => End {
                stats: trap.stats,
                result: Err(trap),
                postmortem: vm.last_trap_inspection().cloned(),
            },
            Ok(()) => {
                points.push(live_point(&vm, &lines, 0));
                checkpoints.push(Checkpoint {
                    step: 0,
                    vm: vm.clone(),
                    calls: 0,
                });
                loop {
                    if points.len() > options.max_steps {
                        return Err(DebugError::TooManySteps {
                            max_steps: options.max_steps,
                        });
                    }
                    let (before, pre) = (host.next, pre_point(&points));
                    let resumed = vm.resume(&program, &mut host, 1);
                    let made = calls.get(before..host.next).unwrap_or_default();
                    push_events(&mut events, before, made, pre, &lines, &program);
                    match resumed {
                        Ok(Step::Yielded) => {
                            let step = points.len();
                            points.push(live_point(&vm, &lines, host.next));
                            if step.is_multiple_of(interval)
                                && vm.mem_live() <= options.checkpoint_max_bytes
                            {
                                checkpoints.push(Checkpoint {
                                    step,
                                    vm: vm.clone(),
                                    calls: host.next,
                                });
                                if checkpoints.len() > options.max_checkpoints.max(2) {
                                    thin(&mut checkpoints);
                                    interval = interval.saturating_mul(2);
                                }
                            }
                        }
                        Ok(Step::Done(outcome)) => {
                            break End {
                                stats: outcome.stats,
                                result: Ok(outcome.value),
                                postmortem: None,
                            };
                        }
                        Ok(Step::HostCall(_)) => {
                            return Err(DebugError::Internal(String::from(
                                "replay host deferred a call",
                            )));
                        }
                        Err(trap) => {
                            break End {
                                stats: trap.stats,
                                result: Err(trap),
                                postmortem: vm.last_trap_inspection().cloned(),
                            };
                        }
                    }
                }
            }
        };
        if let Some(divergence) = host.divergence.take() {
            return Err(DebugError::Replay(divergence));
        }
        let answered = host.next;
        points.push(end_point(&end, &lines, answered));
        Ok(Self {
            program,
            sidecar,
            export_idx,
            args,
            limits,
            calls,
            events,
            options,
            lines,
            points,
            checkpoints,
            end,
            current: 0,
            cursor: None,
        })
    }

    /// Index a run that answers its host calls from `calls`, exactly as recorded there (used
    /// by forked replay timelines). Fails unless the run makes exactly those calls.
    #[allow(clippy::too_many_arguments)] // mirrors `build`
    pub(crate) fn from_calls(
        program: Arc<Program>,
        sidecar: Option<DebugSidecar>,
        export_idx: u32,
        args: Vec<HostValue>,
        limits: Limits,
        calls: Vec<RecordedCall>,
        options: DebugOptions,
    ) -> Result<Self, DebugError> {
        let expected = calls.len();
        let session = Self::build(program, sidecar, export_idx, args, limits, calls, options)?;
        if session.events.len() != expected {
            return Err(DebugError::Replay(ReplayError::MissingCalls {
                expected,
                replayed: session.events.len(),
            }));
        }
        Ok(session)
    }

    /// Check that the indexed run reproduced the transcript exactly.
    fn verify(&self, transcript: &Transcript) -> Result<(), DebugError> {
        let answered = self.points.last().map_or(0, |p| p.calls);
        let answered = usize::try_from(answered).unwrap_or(usize::MAX);
        if answered != transcript.calls.len() {
            return Err(DebugError::Replay(ReplayError::MissingCalls {
                expected: transcript.calls.len(),
                replayed: answered,
            }));
        }
        let result = match &self.end.result {
            Ok(value) => Ok(morrow_vm::Outcome {
                value: value.clone(),
                stats: self.end.stats,
            }),
            Err(trap) => Err(trap.clone()),
        };
        let (outcome, stats) = RecordedOutcome::from_result(&result);
        if outcome != transcript.outcome {
            return Err(DebugError::Replay(ReplayError::OutcomeMismatch {
                expected: transcript.outcome.describe(),
                actual: outcome.describe(),
            }));
        }
        if stats != transcript.stats {
            return Err(DebugError::Replay(ReplayError::StatsMismatch {
                expected: transcript.stats,
                actual: stats,
            }));
        }
        Ok(())
    }

    pub const fn program(&self) -> &Arc<Program> {
        &self.program
    }

    pub const fn sidecar(&self) -> Option<&DebugSidecar> {
        self.sidecar.as_ref()
    }

    /// Exported function being debugged.
    pub fn export_name(&self) -> &str {
        usize::try_from(self.export_idx)
            .ok()
            .and_then(|i| self.program.funcs.get(i))
            .map_or("", |f| f.name.as_str())
    }

    /// Arguments and limits of the debugged call.
    pub fn call(&self) -> (&[HostValue], Limits) {
        (&self.args, self.limits)
    }

    /// Recorded host calls the run answers from.
    pub fn host_calls(&self) -> &[RecordedCall] {
        &self.calls
    }

    /// Every host call of the run with its exact step, fuel, reply, and call site,
    /// independent of timeline sampling.
    pub fn call_events(&self) -> &[HostCallEvent] {
        &self.events
    }

    /// Approximate logical bytes retained by this session's in-memory VM checkpoints
    /// (including the cached cursor), for hosts that cap memory across sessions.
    pub fn total_checkpoint_bytes(&self) -> usize {
        self.checkpoints
            .iter()
            .chain(self.cursor.as_ref())
            .map(|c| retained_vm_bytes(&c.vm))
            .fold(0usize, usize::saturating_add)
    }

    /// Counters of the whole run (`fuel_used` and `mem_peak`).
    pub const fn run_stats(&self) -> RunStats {
        self.end.stats
    }

    /// Number of timeline points (`last_step() + 1`).
    pub const fn step_count(&self) -> usize {
        self.points.len()
    }

    pub(crate) const fn export_index(&self) -> u32 {
        self.export_idx
    }

    /// A copy of the nearest checkpoint taken before host call `call_index` was made.
    pub(crate) fn resume_point(&self, call_index: usize) -> Option<ResumePoint> {
        self.checkpoints
            .iter()
            .rev()
            .find(|c| c.calls <= call_index)
            .map(|c| ResumePoint {
                step: c.step,
                vm: c.vm.clone(),
                calls: c.calls,
            })
    }

    /// Leading timeline points identical (position, fuel, memory, calls) in both sessions.
    pub(crate) fn common_point_prefix(&self, other: &Self) -> usize {
        self.points
            .iter()
            .zip(&other.points)
            .take_while(|(a, b)| a == b)
            .count()
    }

    /// The run as a v1 [`Transcript`] that [`crate::replay_transcript`] reproduces exactly.
    pub(crate) fn to_transcript(&self) -> Transcript {
        let result = match &self.end.result {
            Ok(value) => Ok(morrow_vm::Outcome {
                value: value.clone(),
                stats: self.end.stats,
            }),
            Err(trap) => Err(trap.clone()),
        };
        let (outcome, stats) = RecordedOutcome::from_result(&result);
        Transcript {
            version: TRANSCRIPT_VERSION,
            program_sha256: program_sha256(&self.program),
            export: self.export_name().to_owned(),
            args: self.args.clone(),
            limits: self.limits,
            calls: self.calls.clone(),
            outcome,
            stats,
        }
    }

    /// The run's final value or trap.
    pub const fn outcome(&self) -> &Result<HostValue, Trap> {
        &self.end.result
    }

    /// Fuel used by the whole run (the end of the timeline).
    pub fn total_fuel(&self) -> u64 {
        self.points.last().map_or(0, |p| p.fuel)
    }

    /// Fuel used at the current point.
    pub fn current_fuel(&self) -> u64 {
        self.point(self.current).map_or(0, |p| p.fuel)
    }

    /// Index of the current point.
    pub const fn current_step(&self) -> usize {
        self.current
    }

    /// Index of the final point (the returned or trapped end of the run).
    pub const fn last_step(&self) -> usize {
        self.points.len().saturating_sub(1)
    }

    /// Source line of timeline point `step`, if known.
    pub fn line_at(&self, step: usize) -> Option<u32> {
        self.point(step).and_then(|p| self.lines.line(p.entry))
    }

    fn point(&self, step: usize) -> Option<&Point> {
        self.points.get(step)
    }

    fn source_name(&self, entry: u32) -> Option<&str> {
        let source_id = self.lines.get(entry)?.source_id;
        usize::try_from(source_id)
            .ok()
            .and_then(|i| self.program.debug_sources.get(i))
            .map(String::as_str)
    }

    /// State at the current point, without moving.
    pub fn current(&mut self) -> Result<StopState, DebugError> {
        let reason = if self.current == 0 {
            StopReason::Entry
        } else if self.current == self.last_step() {
            StopReason::End
        } else {
            StopReason::Step
        };
        self.stop_at(self.current, reason)
    }

    /// Move to the first point whose `fuel_used` is at least `target_fuel` (the end of the
    /// run when the target is past it).
    pub fn seek(&mut self, target_fuel: u64) -> Result<StopState, DebugError> {
        let idx = self.points.partition_point(|p| p.fuel < target_fuel);
        let idx = idx.min(self.last_step());
        self.stop_at(idx, StopReason::Seek)
    }

    /// Move to timeline point `step` (clamped to the end).
    pub fn seek_step(&mut self, step: usize) -> Result<StopState, DebugError> {
        self.stop_at(step.min(self.last_step()), StopReason::Seek)
    }

    /// Execute one instruction.
    pub fn step_forward(&mut self) -> Result<StopState, DebugError> {
        let next = self.current.saturating_add(1).min(self.last_step());
        self.stop_at(next, StopReason::Step)
    }

    /// Undo one instruction.
    pub fn step_back(&mut self) -> Result<StopState, DebugError> {
        self.stop_at(self.current.saturating_sub(1), StopReason::Step)
    }

    /// Run until the source line changes in this frame or a caller (stepping over calls).
    pub fn step_over(&mut self) -> Result<StopState, DebugError> {
        let Some(&here) = self.point(self.current) else {
            return self.current();
        };
        let line = self.lines.line(here.entry);
        let target = self
            .find_forward(|_, p, lines| {
                p.depth < here.depth
                    || (p.depth == here.depth
                        && lines.line(p.entry).is_some()
                        && (lines.line(p.entry) != line || p.func_idx != here.func_idx))
            })
            .unwrap_or_else(|| self.last_step());
        self.stop_at(target, StopReason::Step)
    }

    /// Run until the source line changes at any depth (stepping into calls).
    pub fn step_in(&mut self) -> Result<StopState, DebugError> {
        let Some(&here) = self.point(self.current) else {
            return self.current();
        };
        let line = self.lines.line(here.entry);
        let target = self
            .find_forward(|_, p, lines| {
                lines.line(p.entry).is_some()
                    && (lines.line(p.entry) != line
                        || p.depth != here.depth
                        || p.func_idx != here.func_idx)
            })
            .unwrap_or_else(|| self.last_step());
        self.stop_at(target, StopReason::Step)
    }

    /// Run until the current function returns to its caller.
    pub fn step_out(&mut self) -> Result<StopState, DebugError> {
        let Some(&here) = self.point(self.current) else {
            return self.current();
        };
        let target = self
            .find_forward(|_, p, _| p.depth < here.depth)
            .unwrap_or_else(|| self.last_step());
        self.stop_at(target, StopReason::Step)
    }

    /// Step backwards to the start of the previous source line in this frame or a caller.
    pub fn step_back_line(&mut self) -> Result<StopState, DebugError> {
        let Some(&here) = self.point(self.current) else {
            return self.current();
        };
        let line = self.lines.line(here.entry);
        let found = self.find_backward(|p, lines| {
            p.depth < here.depth
                || (p.depth == here.depth
                    && lines.line(p.entry).is_some()
                    && (lines.line(p.entry) != line || p.func_idx != here.func_idx))
        });
        let Some(mut target) = found else {
            return self.stop_at(0, StopReason::Step);
        };
        // Rewind to the first point of that line run.
        while let Some(prev) = target.checked_sub(1) {
            let (Some(a), Some(b)) = (self.point(prev), self.point(target)) else {
                break;
            };
            if a.depth == b.depth
                && a.func_idx == b.func_idx
                && self.lines.line(a.entry) == self.lines.line(b.entry)
            {
                target = prev;
            } else {
                break;
            }
        }
        self.stop_at(target, StopReason::Step)
    }

    /// Run forward to the next breakpoint hit, or the end of the run.
    pub fn continue_to_breakpoint(
        &mut self,
        breakpoints: &[Breakpoint],
    ) -> Result<StopState, DebugError> {
        match self.find_forward(|idx, _, _| self.hits(idx, breakpoints)) {
            Some(idx) => self.stop_at(idx, StopReason::Breakpoint),
            None => self.stop_at(self.last_step(), StopReason::End),
        }
    }

    /// Run backward to the previous breakpoint hit, or the start of the run.
    pub fn reverse_continue_to_breakpoint(
        &mut self,
        breakpoints: &[Breakpoint],
    ) -> Result<StopState, DebugError> {
        let start = self.current;
        let hit = (0..start).rev().find(|&idx| self.hits(idx, breakpoints));
        match hit {
            Some(idx) => self.stop_at(idx, StopReason::Breakpoint),
            None => self.stop_at(0, StopReason::Entry),
        }
    }

    /// Whether the current point itself enters a breakpoint line (for clients that start
    /// running without stopping at the entry).
    pub fn at_breakpoint(&self, breakpoints: &[Breakpoint]) -> bool {
        self.hits(self.current, breakpoints)
    }

    /// Whether point `idx` enters a breakpoint line (a different line, frame, or the first
    /// point of the run came before it).
    fn hits(&self, idx: usize, breakpoints: &[Breakpoint]) -> bool {
        let Some(p) = self.point(idx) else {
            return false;
        };
        let Some(line) = self.lines.line(p.entry) else {
            return false;
        };
        let matched = breakpoints.iter().any(|bp| {
            bp.line == line
                && bp
                    .source
                    .as_deref()
                    .is_none_or(|s| self.source_name(p.entry) == Some(s))
        });
        if !matched {
            return false;
        }
        idx.checked_sub(1)
            .and_then(|prev| self.point(prev))
            .is_none_or(|q| {
                q.depth != p.depth
                    || q.func_idx != p.func_idx
                    || self.lines.line(q.entry) != Some(line)
            })
    }

    fn find_forward(&self, pred: impl Fn(usize, &Point, &LineIndex) -> bool) -> Option<usize> {
        let from = self.current.saturating_add(1);
        self.points
            .iter()
            .enumerate()
            .skip(from)
            .find(|(idx, p)| pred(*idx, p, &self.lines))
            .map(|(idx, _)| idx)
    }

    fn find_backward(&self, pred: impl Fn(&Point, &LineIndex) -> bool) -> Option<usize> {
        self.points
            .iter()
            .enumerate()
            .take(self.current)
            .rev()
            .find(|(_, p)| pred(p, &self.lines))
            .map(|(idx, _)| idx)
    }

    /// Evenly spaced samples of the whole timeline (always including both ends).
    pub fn timeline_samples(&self, max_points: usize) -> Vec<TimelinePoint> {
        let len = self.points.len();
        let max_points = max_points.max(2);
        let mut indices: Vec<usize> = if len <= max_points {
            (0..len).collect()
        } else {
            let last = len.saturating_sub(1);
            let slots = max_points.saturating_sub(1);
            (0..=slots)
                .map(|k| {
                    let scaled = u128::from(count(k)).saturating_mul(u128::from(count(last)));
                    let idx = scaled.checked_div(u128::from(count(slots))).unwrap_or(0);
                    usize::try_from(idx).unwrap_or(last)
                })
                .collect()
        };
        indices.dedup();
        indices
            .into_iter()
            .filter_map(|idx| self.sample(idx))
            .collect()
    }

    fn sample(&self, idx: usize) -> Option<TimelinePoint> {
        let p = self.point(idx)?;
        let last = idx == self.last_step();
        let prev = idx.checked_sub(1).and_then(|i| self.point(i));
        let event = if idx == 0 {
            "start"
        } else if last {
            if self.end.result.is_ok() {
                "end"
            } else {
                "trap"
            }
        } else {
            match prev {
                Some(q) if q.calls != p.calls => "host_call",
                Some(q) if q.depth < p.depth => "call",
                Some(q) if q.depth > p.depth => "return",
                _ => "step",
            }
        };
        Some(TimelinePoint {
            step: idx,
            fuel: p.fuel,
            mem_live: p.mem_live,
            depth: u32::from(p.depth),
            line: self.lines.line(p.entry),
            event,
        })
    }

    /// Reconstruct point `step`, make it current, and describe it.
    fn stop_at(&mut self, step: usize, reason: StopReason) -> Result<StopState, DebugError> {
        let step = step.min(self.last_step());
        let point = *self
            .point(step)
            .ok_or_else(|| DebugError::Internal(String::from("empty timeline")))?;
        let inspection = if step == self.last_step() {
            self.end_inspection()
        } else {
            self.move_cursor(step)?;
            let mut inspection = self
                .cursor
                .as_ref()
                .map(|c| c.vm.inspect(&self.program, self.options.max_nodes))
                .ok_or_else(|| DebugError::Internal(String::from("cursor missing")))?;
            inspection.status = VmStatus::Running;
            inspection
        };
        self.current = step;
        let is_end = step == self.last_step();
        let (trap_kind, trap_message, return_value) = match (&self.end.result, is_end) {
            (Err(trap), true) => (Some(trap.kind), Some(trap.message.clone()), None),
            (Ok(value), true) => (None, None, Some(value.clone())),
            _ => (None, None, None),
        };
        let frames = inspection
            .frames
            .iter()
            .map(|f| self.stop_frame(f))
            .collect();
        let call_index = usize::try_from(point.calls).unwrap_or(usize::MAX);
        let shown = call_index.min(self.calls.len());
        let omitted = shown.saturating_sub(MAX_STOP_CALLS);
        Ok(StopState {
            reason,
            step,
            last_step: self.last_step(),
            fuel_used: point.fuel,
            total_fuel: self.total_fuel(),
            mem_live: point.mem_live,
            mem_peak: inspection.mem_peak,
            call_index,
            status: inspection.status,
            trap_kind,
            trap_message,
            return_value,
            frames,
            host_calls_so_far: self.calls.get(omitted..shown).unwrap_or_default().to_vec(),
            host_calls_omitted: omitted,
        })
    }

    fn end_inspection(&self) -> VmInspection {
        match (&self.end.result, &self.end.postmortem) {
            (Err(_), Some(post)) => post.clone(),
            (result, _) => VmInspection {
                status: if result.is_ok() {
                    VmStatus::Finished
                } else {
                    VmStatus::Trapped
                },
                fuel_used: self.end.stats.fuel_used,
                fuel_limit: self.limits.fuel,
                mem_live: 0,
                mem_peak: self.end.stats.mem_peak,
                mem_limit: self.limits.memory_bytes,
                pending_extern: None,
                frames: Vec::new(),
            },
        }
    }

    /// Position the cursor VM exactly at (non-final) point `step`.
    fn move_cursor(&mut self, step: usize) -> Result<(), DebugError> {
        let reusable = self
            .cursor
            .as_ref()
            .is_some_and(|c| c.step <= step && self.nearest_checkpoint(step) <= c.step);
        let mut cursor = match self.cursor.take() {
            Some(c) if reusable => c,
            _ => self.checkpoint_for(step)?,
        };
        let pending = step.saturating_sub(cursor.step);
        let mut host = Replayer::new(&self.program, &self.calls, cursor.calls);
        for _ in 0..pending {
            match cursor.vm.resume(&self.program, &mut host, 1) {
                Ok(Step::Yielded) => {}
                other => {
                    return Err(DebugError::Internal(format!(
                        "re-execution diverged before step {step}: {other:?}"
                    )));
                }
            }
        }
        cursor.step = step;
        cursor.calls = host.next;
        self.cursor = Some(cursor);
        Ok(())
    }

    fn nearest_checkpoint(&self, step: usize) -> usize {
        let idx = self.checkpoints.partition_point(|c| c.step <= step);
        idx.checked_sub(1)
            .and_then(|i| self.checkpoints.get(i))
            .map_or(0, |c| c.step)
    }

    fn checkpoint_for(&self, step: usize) -> Result<Checkpoint, DebugError> {
        let idx = self.checkpoints.partition_point(|c| c.step <= step);
        idx.checked_sub(1)
            .and_then(|i| self.checkpoints.get(i))
            .cloned()
            .ok_or_else(|| DebugError::Internal(String::from("no checkpoint before step")))
    }

    fn stop_frame(&self, frame: &FrameView) -> StopFrame {
        let locals = self.sidecar.as_ref().map_or_else(
            || unnamed_locals(frame),
            |sidecar| named_locals(sidecar, frame),
        );
        StopFrame {
            func_idx: frame.func_idx,
            func_name: frame.func_name.clone(),
            pc: frame.at_pc,
            op_text: frame.op_text.clone(),
            source: frame.source.clone(),
            span: frame.span,
            line: frame.line,
            col: frame.col,
            locals,
            stack: frame.stack.clone(),
        }
    }
}

/// Locals of `frame` in scope at its position, named from `sidecar`. Compiler temporaries
/// and out-of-scope bindings are hidden; a shadowed name shows its innermost binding.
fn named_locals(sidecar: &DebugSidecar, frame: &FrameView) -> Vec<NamedValue> {
    let offset = frame.span.map(|(start, _)| start);
    let mut visible: Vec<(&LocalSymbol, &DebugValue)> = Vec::new();
    for sym in sidecar.locals(frame.func_idx) {
        if offset.is_some_and(|o| !sym.in_scope(o)) {
            continue;
        }
        let Some(value) = frame.locals.get(usize::from(sym.slot)) else {
            continue;
        };
        if let Some(existing) = visible.iter_mut().find(|(s, _)| s.name == sym.name) {
            if sym.scope_start >= existing.0.scope_start {
                *existing = (sym, value);
            }
        } else {
            visible.push((sym, value));
        }
    }
    visible.sort_by_key(|(s, _)| s.slot);
    visible
        .into_iter()
        .map(|(sym, value)| NamedValue {
            slot: u32::from(sym.slot),
            name: sym.name.clone(),
            value: value.clone(),
        })
        .collect()
}

/// Every local slot of `frame`, named `local#<slot>` (no sidecar).
fn unnamed_locals(frame: &FrameView) -> Vec<NamedValue> {
    frame
        .locals
        .iter()
        .enumerate()
        .map(|(slot, value)| NamedValue {
            slot: u32::try_from(slot).unwrap_or(u32::MAX),
            name: format!("local#{slot}"),
            value: value.clone(),
        })
        .collect()
}

/// Drop every other checkpoint, always keeping the first.
fn thin(checkpoints: &mut Vec<Checkpoint>) {
    let mut keep = 0usize;
    checkpoints.retain(|_| {
        let kept = keep.is_multiple_of(2);
        keep = keep.saturating_add(1);
        kept
    });
}

fn live_point(vm: &Vm, lines: &LineIndex, calls: usize) -> Point {
    let pos = vm.position();
    let (func_idx, pc, depth) = pos.map_or((u32::MAX, 0, 0), |p| (p.func_idx, p.pc, p.depth));
    Point {
        fuel: vm.stats().fuel_used,
        mem_live: vm.mem_live(),
        calls: u32::try_from(calls).unwrap_or(u32::MAX),
        func_idx,
        entry: lines.lookup(func_idx, pc),
        depth: u16::try_from(depth).unwrap_or(u16::MAX),
    }
}

fn end_point(end: &End, lines: &LineIndex, calls: usize) -> Point {
    let top = end.postmortem.as_ref().and_then(|p| p.frames.first());
    let depth = end
        .postmortem
        .as_ref()
        .map_or(0, |p| u16::try_from(p.frames.len()).unwrap_or(u16::MAX));
    Point {
        fuel: end.stats.fuel_used,
        mem_live: 0,
        calls: u32::try_from(calls).unwrap_or(u32::MAX),
        func_idx: top.map_or(u32::MAX, |f| f.func_idx),
        entry: top.map_or(NO_ENTRY, |f| lines.lookup(f.func_idx, f.at_pc)),
        depth,
    }
}

/// The [`HostCallEvent`] for recorded call `call_index` made at point `step`.
pub(crate) fn call_event(
    call_index: usize,
    step: usize,
    fuel_used: u64,
    call: &RecordedCall,
    site: &CallSite,
) -> HostCallEvent {
    HostCallEvent {
        call_index,
        step,
        fuel_used,
        extern_name: call.extern_name.clone(),
        args: call.args.clone(),
        reply: call.reply.clone(),
        host_fuel: call.host_fuel,
        source: site.0.clone(),
        line: site.1,
        col: site.2,
    }
}

/// Append events for `made`, the calls answered from timeline point `pre` (`(step, fuel,
/// debug entry)`), numbered from `first`.
fn push_events(
    events: &mut Vec<HostCallEvent>,
    first: usize,
    made: &[RecordedCall],
    pre: (usize, u64, u32),
    lines: &LineIndex,
    program: &Program,
) {
    if made.is_empty() {
        return;
    }
    let site = lines.location(program, pre.2);
    for (offset, call) in made.iter().enumerate() {
        events.push(call_event(
            first.saturating_add(offset),
            pre.0,
            pre.1,
            call,
            &site,
        ));
    }
}

/// `(step, fuel, debug entry)` of the last timeline point.
fn pre_point(points: &[Point]) -> (usize, u64, u32) {
    let step = points.len().saturating_sub(1);
    points
        .last()
        .map_or((step, 0, NO_ENTRY), |p| (step, p.fuel, p.entry))
}

fn check_sidecar(program: &Program, sidecar: Option<&DebugSidecar>) -> Result<(), DebugError> {
    let Some(sidecar) = sidecar else {
        return Ok(());
    };
    let actual = program_sha256(program);
    if sidecar.program_sha256 == actual {
        Ok(())
    } else {
        Err(DebugError::SidecarMismatch {
            expected: sidecar.program_sha256.clone(),
            actual,
        })
    }
}
