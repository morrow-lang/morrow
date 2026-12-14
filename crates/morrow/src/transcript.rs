//! Flight-recorder transcripts: record every host call a run makes, then replay the run
//! offline, bit for bit, without the original host.
//!
//! A [`Transcript`] holds the program digest, export, arguments, limits, every host call
//! (extern name, arguments, extra host fuel, and reply), and the final value or trap with
//! exact `fuel_used` and `mem_peak`. [`replay_transcript`] re-runs the program against the
//! recorded replies and fails on the first divergence.

use std::fmt;

use morrow_bytecode::Program;
use morrow_core::json::JsonWriter;
use morrow_core::{
    HostError, HostValue, Limits, MapKey, RunStats, Trap, TrapKind, canonicalize_float,
    format_float_canonical,
};
use morrow_vm::{FastPlan, Host, HostCtx, HostReply, Outcome, PendingCall, Step, Vm};

use crate::json_read::{self, Json};
use crate::linker::{CallError, Instance};
use crate::schema::program_sha256;

/// Version of the transcript JSON format produced by [`Transcript::to_json`].
pub const TRANSCRIPT_VERSION: u32 = 1;

/// One host call made during a recorded run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedCall {
    pub extern_name: String,
    pub args: Vec<HostValue>,
    /// Extra fuel the host charged for this call (through `HostCtx::charge_fuel` and/or the
    /// `host_fuel` argument of `provide`).
    pub host_fuel: u64,
    /// The host's reply: a value, or the message of a `HostError`.
    pub reply: Result<HostValue, String>,
}

/// How a recorded run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedOutcome {
    Value(HostValue),
    Trap { kind: TrapKind, message: String },
}

impl RecordedOutcome {
    pub(crate) fn from_result(result: &Result<Outcome, Trap>) -> (Self, RunStats) {
        match result {
            Ok(outcome) => (Self::Value(outcome.value.clone()), outcome.stats),
            Err(trap) => (
                Self::Trap {
                    kind: trap.kind,
                    message: trap.message.clone(),
                },
                trap.stats,
            ),
        }
    }

    /// The outcome of a trapped run. Copies only the kind and message, not the frames.
    pub(crate) fn from_trap(trap: &Trap) -> Self {
        Self::Trap {
            kind: trap.kind,
            message: trap.message.clone(),
        }
    }

    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Value(value) => format!("value {}", value.format_canonical()),
            Self::Trap { kind, message } => format!("trap {kind}: {message}"),
        }
    }
}

/// Complete record of one run: enough to replay it exactly without the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcript {
    pub version: u32,
    pub program_sha256: String,
    pub export: String,
    pub args: Vec<HostValue>,
    pub limits: Limits,
    pub calls: Vec<RecordedCall>,
    pub outcome: RecordedOutcome,
    pub stats: RunStats,
}

// -------------------------------------------------------------------------------------------
// Recording
// -------------------------------------------------------------------------------------------

/// A deferred host call whose reply has not been provided yet.
struct PartialCall {
    extern_idx: u32,
    args: Vec<HostValue>,
    host_fuel: u64,
}

/// One logged host call. The extern stays an index until a transcript is built, so runs
/// whose log is discarded never allocate extern names.
struct LoggedCall {
    extern_idx: u32,
    args: Vec<HostValue>,
    host_fuel: u64,
    reply: Result<HostValue, String>,
}

/// Mutable recording state shared with [`RecordingHost`] during one `resume`.
#[derive(Default)]
struct Log {
    calls: Vec<LoggedCall>,
    pending: Option<PartialCall>,
    /// The last synchronous host call left fuel used at the limit (see `finish_trap`).
    last_at_limit: bool,
}

/// Host wrapper that logs each call and the fuel the inner host charged for it.
struct RecordingHost<'r> {
    inner: &'r mut dyn Host,
    fuel_limit: u64,
    log: &'r mut Log,
}

pub(crate) fn extern_name(program: &Program, extern_idx: u32) -> String {
    usize::try_from(extern_idx)
        .ok()
        .and_then(|idx| program.externs.get(idx))
        .map_or_else(
            || format!("<extern {extern_idx}>"),
            |ext| ext.qualified_name.clone(),
        )
}

impl Host for RecordingHost<'_> {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        match self.call_step(extern_idx, args, ctx)? {
            HostReply::Value(value) => Ok(value),
            HostReply::Pending => Err(HostError::new("host returned a pending reply")),
        }
    }

    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        let before = ctx.stats().fuel_used;
        let result = self.inner.call_step(extern_idx, args, ctx);
        let after = ctx.stats().fuel_used;
        let host_fuel = after.saturating_sub(before);
        let reply = match &result {
            Ok(HostReply::Pending) => {
                self.log.pending = Some(PartialCall {
                    extern_idx,
                    args: args.to_vec(),
                    host_fuel,
                });
                self.log.last_at_limit = false;
                return result;
            }
            Ok(HostReply::Value(value)) => Ok(value.clone()),
            Err(err) => Err(err.message.clone()),
        };
        self.log.calls.push(LoggedCall {
            extern_idx,
            args: args.to_vec(),
            host_fuel,
            reply,
        });
        self.log.last_at_limit = after >= self.fuel_limit;
        result
    }
}

fn misuse_trap(message: &str) -> Trap {
    Trap {
        kind: TrapKind::HostError,
        message: message.to_owned(),
        frames: Vec::new(),
        omitted_frames: 0,
        stats: RunStats::default(),
    }
}

/// Where a recorded run stands.
enum RecordState {
    Running,
    /// Finished with this outcome, kept for the transcript.
    Finished(RecordedOutcome, RunStats),
    /// Returned a value that the owner chose not to keep (see `retain_success`).
    Discarded,
}

/// Records one stepped run into a [`Transcript`].
///
/// Drive it like a `Vm`: [`Recorder::start`], then [`Recorder::resume`] until `Done`,
/// answering each `Step::HostCall` with [`Recorder::provide`]. Every host call, whether
/// answered synchronously by the host passed to `resume` or deferred, is logged.
pub struct Recorder<'p> {
    program: &'p Program,
    export_idx: u32,
    export: String,
    args: Vec<HostValue>,
    limits: Limits,
    log: Log,
    started: bool,
    state: RecordState,
    /// Keep the log and outcome of a run that returned a value. A session recording only
    /// failures turns this off, so a successful run never clones its result.
    retain_success: bool,
}

impl<'p> Recorder<'p> {
    /// Prepare to record a run of `export_name` with `args` under `limits`.
    pub fn new(
        program: &'p Program,
        export_name: &str,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<Self, CallError> {
        let (export_idx, _) = program
            .find_export(export_name)
            .ok_or_else(|| CallError::ExportNotFound(export_name.to_owned()))?;
        Ok(Self::for_export(
            program,
            export_idx,
            export_name,
            args,
            limits,
        ))
    }

    /// A recorder for an already-resolved export.
    pub(crate) fn for_export(
        program: &'p Program,
        export_idx: u32,
        export_name: &str,
        args: &[HostValue],
        limits: Limits,
    ) -> Self {
        Self {
            program,
            export_idx,
            export: export_name.to_owned(),
            args: args.to_vec(),
            limits,
            log: Log::default(),
            started: false,
            state: RecordState::Running,
            retain_success: true,
        }
    }

    /// Drop the log instead of building an outcome when the run returns a value.
    pub(crate) const fn discard_success(&mut self) {
        self.retain_success = false;
    }

    /// Whether the recorded run has finished (returned or trapped).
    pub const fn is_finished(&self) -> bool {
        !matches!(self.state, RecordState::Running)
    }

    fn record_trap(&mut self, trap: &Trap) {
        if let Some(partial) = self.log.pending.take() {
            // The VM trapped while the host was deferring (e.g. its fuel charge failed).
            self.log.calls.push(LoggedCall {
                extern_idx: partial.extern_idx,
                args: partial.args,
                host_fuel: partial.host_fuel,
                reply: Err(String::from("deferred call abandoned")),
            });
        }
        // A synchronous host call that left fuel at the limit ends the run with `OutOfFuel`
        // either because its own charge failed (the meter then clamps at the limit, hiding
        // the requested amount) or because importing its reply needed more fuel. Recording
        // one extra unit replays both cases with the same trap and counters.
        if trap.kind == TrapKind::OutOfFuel
            && self.log.last_at_limit
            && let Some(last) = self.log.calls.last_mut()
        {
            last.host_fuel = last.host_fuel.saturating_add(1);
        }
        self.state = RecordState::Finished(RecordedOutcome::from_trap(trap), trap.stats);
    }

    fn record_done(&mut self, outcome: &Outcome) {
        self.state = if self.retain_success {
            RecordState::Finished(RecordedOutcome::Value(outcome.value.clone()), outcome.stats)
        } else {
            self.log = Log::default();
            RecordState::Discarded
        };
    }

    /// Start the run on `vm` (see `Vm::start`).
    pub fn start(&mut self, vm: &mut Vm) -> Result<(), Trap> {
        if self.is_finished() {
            return Err(misuse_trap("recorded run already finished"));
        }
        if vm.is_suspended() {
            return Err(misuse_trap("VM already has an active run"));
        }
        if self.started {
            return Err(misuse_trap("recorded run already started"));
        }
        self.started = true;
        vm.start(self.program, self.export_idx, &self.args, self.limits)
            .inspect_err(|trap| self.record_trap(trap))
    }

    /// Resume the run, dispatching synchronous host calls to `host` (see `Vm::resume`).
    pub fn resume(
        &mut self,
        vm: &mut Vm,
        host: &mut dyn Host,
        slice_fuel: u64,
    ) -> Result<Step, Trap> {
        self.resume_with(vm, None, host, slice_fuel)
    }

    /// [`Recorder::resume`], using `plan` (built from this recorder's program) when given.
    pub(crate) fn resume_with(
        &mut self,
        vm: &mut Vm,
        plan: Option<&FastPlan>,
        host: &mut dyn Host,
        slice_fuel: u64,
    ) -> Result<Step, Trap> {
        if !self.started {
            return Err(misuse_trap("recorded run has not started"));
        }
        if self.is_finished() || self.log.pending.is_some() {
            return resume_vm(vm, self.program, plan, host, slice_fuel);
        }
        let step = {
            let mut recording = RecordingHost {
                inner: host,
                fuel_limit: self.limits.fuel,
                log: &mut self.log,
            };
            resume_vm(vm, self.program, plan, &mut recording, slice_fuel)
        };
        match &step {
            Ok(Step::Done(outcome)) => self.record_done(outcome),
            Ok(Step::HostCall(_) | Step::Yielded) => {}
            Err(trap) => self.record_trap(trap),
        }
        step
    }

    /// Resume the run with the bindings of a linked `instance` and its host `state`.
    pub fn resume_instance<S>(
        &mut self,
        vm: &mut Vm,
        instance: &Instance<S>,
        state: &mut S,
        slice_fuel: u64,
    ) -> Result<Step, Trap> {
        let mut host = instance.host(state);
        self.resume(vm, &mut host, slice_fuel)
    }

    /// Answer the pending deferred call (see `Vm::provide`) and log it.
    pub fn provide(
        &mut self,
        vm: &mut Vm,
        reply: Result<HostValue, HostError>,
        host_fuel: u64,
    ) -> Result<(), Trap> {
        let Some(partial) = self.log.pending.take() else {
            return vm.provide(self.program, reply, host_fuel);
        };
        self.log.calls.push(LoggedCall {
            extern_idx: partial.extern_idx,
            args: partial.args,
            host_fuel: partial.host_fuel.saturating_add(host_fuel),
            reply: match &reply {
                Ok(value) => Ok(value.clone()),
                Err(err) => Err(err.message.clone()),
            },
        });
        self.log.last_at_limit = false;
        vm.provide(self.program, reply, host_fuel)
            .inspect_err(|trap| self.record_trap(trap))
    }

    /// The finished transcript, or `None` if the run has not returned or trapped yet.
    pub fn finish(self) -> Option<Transcript> {
        let program = self.program;
        self.finish_with_digest(|| program_sha256(program))
    }

    /// [`Recorder::finish`] with the program digest already computed.
    pub(crate) fn finish_with_digest(self, digest: impl FnOnce() -> String) -> Option<Transcript> {
        let RecordState::Finished(outcome, stats) = self.state else {
            return None;
        };
        let program = self.program;
        let calls = self
            .log
            .calls
            .into_iter()
            .map(|call| RecordedCall {
                extern_name: extern_name(program, call.extern_idx),
                args: call.args,
                host_fuel: call.host_fuel,
                reply: call.reply,
            })
            .collect();
        Some(Transcript {
            version: TRANSCRIPT_VERSION,
            program_sha256: digest(),
            export: self.export,
            args: self.args,
            limits: self.limits,
            calls,
            outcome,
            stats,
        })
    }
}

fn resume_vm(
    vm: &mut Vm,
    program: &Program,
    plan: Option<&FastPlan>,
    host: &mut dyn Host,
    slice_fuel: u64,
) -> Result<Step, Trap> {
    match plan {
        Some(plan) => vm.resume_planned(program, plan, host, slice_fuel),
        None => vm.resume(program, host, slice_fuel),
    }
}

fn drive(recorder: &mut Recorder<'_>, vm: &mut Vm, host: &mut dyn Host) -> Result<Outcome, Trap> {
    recorder.start(vm)?;
    loop {
        match recorder.resume(vm, host, u64::MAX)? {
            Step::Done(outcome) => return Ok(outcome),
            Step::Yielded => {}
            Step::HostCall(PendingCall { extern_idx, .. }) => {
                let name = extern_name(recorder.program, extern_idx);
                let reply = Err(HostError::new(format!(
                    "extern `{name}` returned a pending reply during a blocking recorded run"
                )));
                recorder.provide(vm, reply, 0)?;
            }
        }
    }
}

/// Run `export_name` to completion on `vm` with a synchronous `host`, recording a transcript.
///
/// Returns the run's result (exactly what `Vm::call` would return) and its transcript.
pub fn record_run_on(
    vm: &mut Vm,
    program: &Program,
    host: &mut dyn Host,
    export_name: &str,
    args: &[HostValue],
    limits: Limits,
) -> Result<(Result<Outcome, Trap>, Transcript), CallError> {
    let mut recorder = Recorder::new(program, export_name, args, limits)?;
    let result = drive(&mut recorder, vm, host);
    if !recorder.is_finished() {
        // Only API misuse (e.g. `vm` already busy) stops a run without finishing it.
        vm.cancel();
        return Err(CallError::Trap(result.err().unwrap_or_else(|| {
            misuse_trap("recorded run stopped without finishing")
        })));
    }
    let transcript = recorder
        .finish()
        .ok_or_else(|| CallError::Trap(misuse_trap("recorded run did not finish")))?;
    Ok((result, transcript))
}

/// Like [`record_run_on`] with a fresh `Vm`.
pub fn record_run(
    program: &Program,
    host: &mut dyn Host,
    export_name: &str,
    args: &[HostValue],
    limits: Limits,
) -> Result<(Result<Outcome, Trap>, Transcript), CallError> {
    record_run_on(&mut Vm::new(), program, host, export_name, args, limits)
}

impl<S> Instance<S> {
    /// Blocking call of `export_name` that also records a [`Transcript`].
    pub fn record(
        &self,
        vm: &mut Vm,
        state: &mut S,
        export_name: &str,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<(Result<Outcome, Trap>, Transcript), CallError> {
        let mut host = self.host(state);
        record_run_on(vm, self.program(), &mut host, export_name, args, limits)
    }
}

// -------------------------------------------------------------------------------------------
// Replay
// -------------------------------------------------------------------------------------------

/// Successful replay: the run reproduced every host call, its result, and its counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayReport {
    pub outcome: Result<Outcome, Trap>,
    pub calls_replayed: usize,
    pub stats: RunStats,
}

/// Why a replay did not reproduce the recorded run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayError {
    UnsupportedVersion(u32),
    ProgramMismatch {
        expected: String,
        actual: String,
    },
    ExportNotFound(String),
    /// Host call `index` differs from the recording (name or arguments).
    CallMismatch {
        index: usize,
        expected: String,
        actual: String,
    },
    /// The program made more host calls than were recorded.
    UnexpectedCall {
        index: usize,
        extern_name: String,
    },
    /// The program made fewer host calls than were recorded.
    MissingCalls {
        expected: usize,
        replayed: usize,
    },
    OutcomeMismatch {
        expected: String,
        actual: String,
    },
    StatsMismatch {
        expected: RunStats,
        actual: RunStats,
    },
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => write!(f, "unsupported transcript version {v}"),
            Self::ProgramMismatch { expected, actual } => write!(
                f,
                "program digest mismatch: transcript has {expected}, program is {actual}"
            ),
            Self::ExportNotFound(name) => write!(f, "export `{name}` not found"),
            Self::CallMismatch {
                index,
                expected,
                actual,
            } => write!(
                f,
                "host call #{index} diverged: recorded {expected}, replay made {actual}"
            ),
            Self::UnexpectedCall { index, extern_name } => {
                write!(f, "host call #{index} to `{extern_name}` was not recorded")
            }
            Self::MissingCalls { expected, replayed } => write!(
                f,
                "replay made {replayed} host call(s) but {expected} were recorded"
            ),
            Self::OutcomeMismatch { expected, actual } => {
                write!(
                    f,
                    "outcome diverged: recorded {expected}, replay gave {actual}"
                )
            }
            Self::StatsMismatch { expected, actual } => write!(
                f,
                "counters diverged: recorded fuel_used={} mem_peak={}, replay gave fuel_used={} mem_peak={}",
                expected.fuel_used, expected.mem_peak, actual.fuel_used, actual.mem_peak
            ),
        }
    }
}

impl std::error::Error for ReplayError {}

fn describe_call(name: &str, args: &[HostValue]) -> String {
    let args: Vec<String> = args.iter().map(HostValue::format_canonical).collect();
    format!("{name}({})", args.join(", "))
}

/// Host that answers from a transcript and checks every call against it.
pub(crate) struct Replayer<'t> {
    program: &'t Program,
    calls: &'t [RecordedCall],
    /// Index of the next recorded call to answer.
    pub(crate) next: usize,
    /// First divergence from the recording, if any.
    pub(crate) divergence: Option<ReplayError>,
}

impl<'t> Replayer<'t> {
    /// A replayer that answers `calls`, starting at recorded call `next`.
    pub(crate) const fn new(program: &'t Program, calls: &'t [RecordedCall], next: usize) -> Self {
        Self {
            program,
            calls,
            next,
            divergence: None,
        }
    }
}

impl Host for Replayer<'_> {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        if self.divergence.is_some() {
            return Err(HostError::new("replay already diverged"));
        }
        let name = extern_name(self.program, extern_idx);
        let index = self.next;
        let Some(recorded) = self.calls.get(index) else {
            self.divergence = Some(ReplayError::UnexpectedCall {
                index,
                extern_name: name,
            });
            return Err(HostError::new("replay diverged: unexpected host call"));
        };
        if recorded.extern_name != name || recorded.args != args {
            self.divergence = Some(ReplayError::CallMismatch {
                index,
                expected: describe_call(&recorded.extern_name, &recorded.args),
                actual: describe_call(&name, args),
            });
            return Err(HostError::new("replay diverged: host call mismatch"));
        }
        self.next = index.saturating_add(1);
        if ctx.charge_fuel(recorded.host_fuel).is_err() {
            // The VM reports `OutOfFuel` regardless of this reply.
            return Err(HostError::new("out of fuel"));
        }
        recorded.reply.clone().map_err(HostError::new)
    }
}

/// Replay `transcript` against `program` offline and verify it reproduces exactly.
///
/// Checks the program digest, that every host call matches the recording in order (name and
/// arguments) with none extra or missing, and that the final value or trap, `fuel_used`, and
/// `mem_peak` are identical.
pub fn replay_transcript(
    program: &Program,
    transcript: &Transcript,
) -> Result<ReplayReport, ReplayError> {
    if transcript.version != TRANSCRIPT_VERSION {
        return Err(ReplayError::UnsupportedVersion(transcript.version));
    }
    let actual = program_sha256(program);
    if actual != transcript.program_sha256 {
        return Err(ReplayError::ProgramMismatch {
            expected: transcript.program_sha256.clone(),
            actual,
        });
    }
    let (export_idx, _) = program
        .find_export(&transcript.export)
        .ok_or_else(|| ReplayError::ExportNotFound(transcript.export.clone()))?;
    let mut replayer = Replayer::new(program, &transcript.calls, 0);
    let mut vm = Vm::new();
    let result = vm.call(
        program,
        &mut replayer,
        export_idx,
        &transcript.args,
        transcript.limits,
    );
    if let Some(divergence) = replayer.divergence {
        return Err(divergence);
    }
    if replayer.next != transcript.calls.len() {
        return Err(ReplayError::MissingCalls {
            expected: transcript.calls.len(),
            replayed: replayer.next,
        });
    }
    let (outcome, stats) = RecordedOutcome::from_result(&result);
    if outcome != transcript.outcome {
        return Err(ReplayError::OutcomeMismatch {
            expected: transcript.outcome.describe(),
            actual: outcome.describe(),
        });
    }
    if stats != transcript.stats {
        return Err(ReplayError::StatsMismatch {
            expected: transcript.stats,
            actual: stats,
        });
    }
    Ok(ReplayReport {
        outcome: result,
        calls_replayed: replayer.next,
        stats,
    })
}

// -------------------------------------------------------------------------------------------
// JSON codec
// -------------------------------------------------------------------------------------------

/// Write `value` as tagged JSON that preserves its exact Morrow type.
///
/// `{"unit":null}`, `{"bool":b}`, `{"int":"<decimal>"}`, `{"float":<shortest round-trip>}`,
/// `{"string":s}`, `{"list":[..]}`, `{"map":[[key, value], ..]}` with `{"int":..}` or
/// `{"string":..}` keys, `{"record":{"type":T,"fields":[..]}}`, and
/// `{"variant":{"type":T,"name":V,"fields":[..]}}`.
pub fn write_host_value(w: &mut JsonWriter, value: &HostValue) {
    match value {
        HostValue::Unit => w.push_raw("{\"unit\":null}"),
        HostValue::Bool(b) => {
            w.push_raw("{\"bool\":");
            w.push_bool(*b);
            w.push_char('}');
        }
        HostValue::Int(n) => {
            w.push_raw("{\"int\":\"");
            w.push_i64(*n);
            w.push_raw("\"}");
        }
        HostValue::Float(f) => {
            w.push_raw("{\"float\":");
            w.push_raw(&format_float_canonical(*f));
            w.push_char('}');
        }
        HostValue::String(s) => {
            w.push_raw("{\"string\":");
            w.push_str(s);
            w.push_char('}');
        }
        HostValue::List(items) => {
            w.push_raw("{\"list\":");
            write_values(w, items);
            w.push_char('}');
        }
        HostValue::Map(entries) => {
            w.push_raw("{\"map\":[");
            for (i, (key, val)) in entries.iter().enumerate() {
                if i > 0 {
                    w.push_char(',');
                }
                w.push_char('[');
                match key {
                    MapKey::Int(n) => {
                        w.push_raw("{\"int\":\"");
                        w.push_i64(*n);
                        w.push_raw("\"}");
                    }
                    MapKey::String(s) => {
                        w.push_raw("{\"string\":");
                        w.push_str(s);
                        w.push_char('}');
                    }
                }
                w.push_char(',');
                write_host_value(w, val);
                w.push_char(']');
            }
            w.push_raw("]}");
        }
        HostValue::Record { type_name, fields } => {
            w.push_raw("{\"record\":{\"type\":");
            w.push_str(type_name);
            w.push_raw(",\"fields\":");
            write_values(w, fields);
            w.push_raw("}}");
        }
        HostValue::Variant {
            type_name,
            variant_name,
            fields,
        } => {
            w.push_raw("{\"variant\":{\"type\":");
            w.push_str(type_name);
            w.push_raw(",\"name\":");
            w.push_str(variant_name);
            w.push_raw(",\"fields\":");
            write_values(w, fields);
            w.push_raw("}}");
        }
    }
}

fn write_values(w: &mut JsonWriter, values: &[HostValue]) {
    w.push_char('[');
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        write_host_value(w, value);
    }
    w.push_char(']');
}

fn write_stats(w: &mut JsonWriter, stats: RunStats) {
    w.push_raw("{\"fuel_used\":");
    w.push_u64(stats.fuel_used);
    w.push_raw(",\"mem_peak\":");
    w.push_u64(stats.mem_peak);
    w.push_char('}');
}

impl Transcript {
    /// Canonical JSON form; [`Transcript::from_json`] reads it back exactly.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"version\":");
        w.push_u32(self.version);
        w.push_raw(",\"program_sha256\":");
        w.push_str(&self.program_sha256);
        w.push_raw(",\"export\":");
        w.push_str(&self.export);
        w.push_raw(",\"args\":");
        write_values(&mut w, &self.args);
        w.push_raw(",\"limits\":{\"fuel\":");
        w.push_u64(self.limits.fuel);
        w.push_raw(",\"memory_bytes\":");
        w.push_u64(self.limits.memory_bytes);
        w.push_raw(",\"call_depth\":");
        w.push_u32(self.limits.call_depth);
        w.push_raw("},\"calls\":[");
        for (i, call) in self.calls.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"extern\":");
            w.push_str(&call.extern_name);
            w.push_raw(",\"args\":");
            write_values(&mut w, &call.args);
            w.push_raw(",\"host_fuel\":");
            w.push_u64(call.host_fuel);
            match &call.reply {
                Ok(value) => {
                    w.push_raw(",\"reply\":{\"ok\":");
                    write_host_value(&mut w, value);
                }
                Err(message) => {
                    w.push_raw(",\"reply\":{\"err\":");
                    w.push_str(message);
                }
            }
            w.push_raw("}}");
        }
        w.push_raw("],\"outcome\":");
        match &self.outcome {
            RecordedOutcome::Value(value) => {
                w.push_raw("{\"value\":");
                write_host_value(&mut w, value);
                w.push_char('}');
            }
            RecordedOutcome::Trap { kind, message } => {
                w.push_raw("{\"trap\":");
                w.push_str(kind.as_str());
                w.push_raw(",\"message\":");
                w.push_str(message);
                w.push_char('}');
            }
        }
        w.push_raw(",\"stats\":");
        write_stats(&mut w, self.stats);
        w.push_char('}');
        w.into_string()
    }

    /// Parse a transcript written by [`Transcript::to_json`].
    pub fn from_json(text: &str) -> Result<Self, String> {
        let root = json_read::parse(text)?;
        let obj = Obj::new(&root, "transcript")?;
        obj.only(&[
            "version",
            "program_sha256",
            "export",
            "args",
            "limits",
            "calls",
            "outcome",
            "stats",
        ])?;
        let version = u32::try_from(obj.u64("version")?)
            .map_err(|_| String::from("transcript.version is out of range"))?;
        let limits_obj = Obj::new(obj.field("limits")?, "transcript.limits")?;
        limits_obj.only(&["fuel", "memory_bytes", "call_depth"])?;
        let limits = Limits {
            fuel: limits_obj.u64("fuel")?,
            memory_bytes: limits_obj.u64("memory_bytes")?,
            call_depth: u32::try_from(limits_obj.u64("call_depth")?)
                .map_err(|_| String::from("transcript.limits.call_depth is out of range"))?,
        };
        let Json::Array(raw_calls) = obj.field("calls")? else {
            return Err(String::from("transcript.calls must be an array"));
        };
        let mut calls = Vec::with_capacity(raw_calls.len());
        for (i, raw) in raw_calls.iter().enumerate() {
            calls.push(read_call(raw, &format!("transcript.calls[{i}]"))?);
        }
        let stats_obj = Obj::new(obj.field("stats")?, "transcript.stats")?;
        stats_obj.only(&["fuel_used", "mem_peak"])?;
        Ok(Self {
            version,
            program_sha256: obj.string("program_sha256")?,
            export: obj.string("export")?,
            args: read_values(obj.field("args")?, "transcript.args")?,
            limits,
            calls,
            outcome: read_outcome(obj.field("outcome")?)?,
            stats: RunStats {
                fuel_used: stats_obj.u64("fuel_used")?,
                mem_peak: stats_obj.u64("mem_peak")?,
            },
        })
    }
}

/// Typed view of a JSON object with path-qualified errors.
struct Obj<'a> {
    entries: &'a [(String, Json)],
    path: String,
}

impl<'a> Obj<'a> {
    fn new(value: &'a Json, path: &str) -> Result<Self, String> {
        match value {
            Json::Object(entries) => Ok(Self {
                entries,
                path: path.to_owned(),
            }),
            other => Err(format!("{path} must be an object, got {}", other.kind())),
        }
    }

    fn only(&self, keys: &[&str]) -> Result<(), String> {
        for (key, _) in self.entries {
            if !keys.contains(&key.as_str()) {
                return Err(format!("{} has unknown key `{key}`", self.path));
            }
        }
        Ok(())
    }

    fn field(&self, key: &str) -> Result<&'a Json, String> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
            .ok_or_else(|| format!("{} is missing `{key}`", self.path))
    }

    fn string(&self, key: &str) -> Result<String, String> {
        match self.field(key)? {
            Json::String(s) => Ok(s.clone()),
            other => Err(format!(
                "{}.{key} must be a string, got {}",
                self.path,
                other.kind()
            )),
        }
    }

    fn u64(&self, key: &str) -> Result<u64, String> {
        match self.field(key)? {
            Json::Number(text) => text
                .parse::<u64>()
                .map_err(|_| format!("{}.{key} must be a non-negative integer", self.path)),
            other => Err(format!(
                "{}.{key} must be a number, got {}",
                self.path,
                other.kind()
            )),
        }
    }
}

fn read_call(raw: &Json, path: &str) -> Result<RecordedCall, String> {
    let obj = Obj::new(raw, path)?;
    obj.only(&["extern", "args", "host_fuel", "reply"])?;
    let reply_obj = Obj::new(obj.field("reply")?, &format!("{path}.reply"))?;
    let reply = match reply_obj.entries {
        [(key, value)] if key == "ok" => Ok(read_value(value, &format!("{path}.reply.ok"))?),
        [(key, Json::String(message))] if key == "err" => Err(message.clone()),
        _ => {
            return Err(format!(
                "{path}.reply must be {{\"ok\":<value>}} or {{\"err\":<string>}}"
            ));
        }
    };
    Ok(RecordedCall {
        extern_name: obj.string("extern")?,
        args: read_values(obj.field("args")?, &format!("{path}.args"))?,
        host_fuel: obj.u64("host_fuel")?,
        reply,
    })
}

fn read_outcome(raw: &Json) -> Result<RecordedOutcome, String> {
    let obj = Obj::new(raw, "transcript.outcome")?;
    if obj.field("value").is_ok() {
        obj.only(&["value"])?;
        return Ok(RecordedOutcome::Value(read_value(
            obj.field("value")?,
            "transcript.outcome.value",
        )?));
    }
    obj.only(&["trap", "message"])?;
    let name = obj.string("trap")?;
    let kind = TrapKind::from_name(&name)
        .ok_or_else(|| format!("transcript.outcome.trap: unknown trap kind `{name}`"))?;
    Ok(RecordedOutcome::Trap {
        kind,
        message: obj.string("message")?,
    })
}

fn read_values(raw: &Json, path: &str) -> Result<Vec<HostValue>, String> {
    let Json::Array(items) = raw else {
        return Err(format!("{path} must be an array, got {}", raw.kind()));
    };
    items
        .iter()
        .enumerate()
        .map(|(i, item)| read_value(item, &format!("{path}[{i}]")))
        .collect()
}

fn read_int(raw: &Json, path: &str) -> Result<i64, String> {
    let text = match raw {
        Json::String(text) | Json::Number(text) => text,
        other => return Err(format!("{path} must be an integer, got {}", other.kind())),
    };
    text.parse::<i64>()
        .map_err(|_| format!("{path}: `{text}` is not a 64-bit integer"))
}

fn read_map_key(raw: &Json, path: &str) -> Result<MapKey, String> {
    match raw {
        Json::Object(entries) => match entries.as_slice() {
            [(tag, value)] if tag == "int" => Ok(MapKey::Int(read_int(value, path)?)),
            [(tag, Json::String(s))] if tag == "string" => Ok(MapKey::String(s.clone())),
            _ => Err(format!(
                "{path} must be {{\"int\":..}} or {{\"string\":..}}"
            )),
        },
        other => Err(format!("{path} must be an object, got {}", other.kind())),
    }
}

/// Read one value written by [`write_host_value`].
pub fn read_host_value(text: &str) -> Result<HostValue, String> {
    read_value(&json_read::parse(text)?, "value")
}

fn read_value(raw: &Json, path: &str) -> Result<HostValue, String> {
    let Json::Object(entries) = raw else {
        return Err(format!(
            "{path} must be a tagged object, got {}",
            raw.kind()
        ));
    };
    let [(tag, body)] = entries.as_slice() else {
        return Err(format!("{path} must have exactly one type tag"));
    };
    match (tag.as_str(), body) {
        ("unit", Json::Null) => Ok(HostValue::Unit),
        ("bool", Json::Bool(b)) => Ok(HostValue::Bool(*b)),
        ("int", body) => read_int(body, path).map(HostValue::Int),
        ("float", Json::Number(text)) => {
            let value = text
                .parse::<f64>()
                .map_err(|_| format!("{path}: `{text}` is not a float"))?;
            let canonical = canonicalize_float(value)
                .map_err(|_| format!("{path}: float `{text}` is not finite"))?;
            Ok(HostValue::Float(canonical))
        }
        ("string", Json::String(s)) => Ok(HostValue::String(s.clone())),
        ("list", body) => read_values(body, path).map(HostValue::List),
        ("map", Json::Array(items)) => {
            let mut out: Vec<(MapKey, HostValue)> = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let item_path = format!("{path}.map[{i}]");
                let Json::Array(pair) = item else {
                    return Err(format!("{item_path} must be a [key, value] pair"));
                };
                let [key, value] = pair.as_slice() else {
                    return Err(format!("{item_path} must be a [key, value] pair"));
                };
                let key = read_map_key(key, &item_path)?;
                if out.last().is_some_and(|(prev, _)| *prev >= key) {
                    return Err(format!("{item_path}: map keys must be sorted and unique"));
                }
                out.push((key, read_value(value, &item_path)?));
            }
            Ok(HostValue::Map(out))
        }
        ("record", body) => {
            let obj = Obj::new(body, &format!("{path}.record"))?;
            obj.only(&["type", "fields"])?;
            Ok(HostValue::Record {
                type_name: obj.string("type")?,
                fields: read_values(obj.field("fields")?, &format!("{path}.record.fields"))?,
            })
        }
        ("variant", body) => {
            let obj = Obj::new(body, &format!("{path}.variant"))?;
            obj.only(&["type", "name", "fields"])?;
            Ok(HostValue::Variant {
                type_name: obj.string("type")?,
                variant_name: obj.string("name")?,
                fields: read_values(obj.field("fields")?, &format!("{path}.variant.fields"))?,
            })
        }
        (tag, _) => Err(format!("{path}: invalid `{tag}` value")),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn roundtrip(value: &HostValue) -> HostValue {
        let mut w = JsonWriter::new();
        write_host_value(&mut w, value);
        read_host_value(w.as_str()).unwrap()
    }

    #[test]
    fn values_roundtrip_exactly() {
        let floats = [
            0.1,
            -2.5,
            1e300,
            f64::MAX,
            f64::MIN_POSITIVE,
            5e-324,
            1.0 / 3.0,
            123_456_789.0,
        ];
        for f in floats {
            let v = HostValue::Float(f);
            let back = roundtrip(&v);
            assert_eq!(back, v, "{f:e}");
        }
        let v = HostValue::List(vec![
            HostValue::Unit,
            HostValue::Bool(true),
            HostValue::Int(i64::MIN),
            HostValue::Int(i64::MAX),
            HostValue::String(String::from("q\"\\\n\u{1}é😀")),
            HostValue::map_from_entries(vec![
                (MapKey::Int(-3), HostValue::Int(1)),
                (MapKey::String(String::from("k")), HostValue::Int(2)),
            ]),
            HostValue::Record {
                type_name: String::from("zdeck.Candidate"),
                fields: vec![HostValue::Int(7)],
            },
            HostValue::Variant {
                type_name: String::from("Option"),
                variant_name: String::from("Some"),
                fields: vec![HostValue::String(String::from("x"))],
            },
        ]);
        assert_eq!(roundtrip(&v), v);
    }

    #[test]
    fn rejects_non_canonical_values() {
        for bad in [
            r#"{"float":1e999}"#,
            r#"{"int":"9223372036854775808"}"#,
            r#"{"map":[[{"int":"2"},{"unit":null}],[{"int":"1"},{"unit":null}]]}"#,
            r#"{"unit":null,"bool":true}"#,
            r#"{"bogus":1}"#,
            r"[1]",
        ] {
            assert!(read_host_value(bad).is_err(), "{bad}");
        }
        assert_eq!(read_host_value(r#"{"int":5}"#).unwrap(), HostValue::Int(5));
        assert_eq!(
            read_host_value(r#"{"float":-0.0}"#).unwrap(),
            HostValue::Float(0.0)
        );
    }
}
