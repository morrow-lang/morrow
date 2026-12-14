//! Reusable execution context bound to one immutable [`Program`].
//!
//! A [`Session`] owns a [`Vm`], the program's pre-decoded [`FastPlan`], and its cached image
//! digest, so a host that runs the same program many times pays for decoding, hashing, and
//! arena growth once. Each run is an [`Invocation`] that borrows the session mutably, so two
//! runs can never interleave on one VM.
//!
//! Every invocation starts from a clean state: `Vm::start` resets the arena and the fuel and
//! memory meter to that invocation's own [`Limits`], and an invocation that is cancelled,
//! dropped mid-run, or even leaked with `mem::forget` is cancelled before the next one
//! starts. A run therefore produces exactly the value or trap, `fuel_used`, and `mem_peak`
//! that a fresh `Vm` would. Host capabilities are per invocation too: pass whatever host
//! (with whatever permissions) the run should see to each [`Invocation::resume`].
//!
//! A session never switches programs. To run a different program, build a new session,
//! optionally reusing the old VM's allocations with
//! `Session::with_vm(program, old.into_vm())`.

use std::fmt;
use std::sync::{Arc, OnceLock};

use morrow_bytecode::Program;
use morrow_core::{HostError, HostValue, Limits, RunStats, Trap, TrapKind};
use morrow_vm::{FastPlan, Host, Outcome, PendingCall, Step, Vm};

use crate::linker::CallError;
use crate::schema::program_sha256;
use crate::transcript::{Recorder, Transcript, extern_name};

/// When an [`Invocation`] keeps a [`Transcript`] of its run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TranscriptCapture {
    /// Record nothing (the default). The run has no recording overhead.
    #[default]
    Never,
    /// Log every host call, but keep the transcript only if the run trapped. A run that
    /// returns a value drops its log without copying the result.
    OnFailure,
    /// Keep the transcript of every finished run.
    Always,
}

/// Reusable execution context for one immutable [`Program`].
///
/// See the [module documentation](self) for the isolation guarantees.
pub struct Session {
    program: Arc<Program>,
    plan: FastPlan,
    digest: OnceLock<String>,
    vm: Vm,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("program_sha256", &self.digest.get())
            .field("busy", &self.vm.is_suspended())
            .finish_non_exhaustive()
    }
}

impl Session {
    /// A session for `program` with a new VM. Decodes the program's [`FastPlan`] once.
    pub fn new(program: Arc<Program>) -> Self {
        Self::with_vm(program, Vm::new())
    }

    /// A session for `program` that reuses `vm` and its allocations.
    ///
    /// Any run still active on `vm` is cancelled first, so a VM taken from a session for
    /// another program (see [`Session::into_vm`]) is safe to pass here.
    pub fn with_vm(program: Arc<Program>, mut vm: Vm) -> Self {
        vm.cancel();
        Self {
            plan: FastPlan::compile(&program),
            program,
            digest: OnceLock::new(),
            vm,
        }
    }

    /// Give back the session's VM, idle, for reuse with another program.
    pub fn into_vm(mut self) -> Vm {
        self.vm.cancel();
        self.vm
    }

    /// The program every invocation runs.
    pub const fn program(&self) -> &Arc<Program> {
        &self.program
    }

    /// The pre-decoded plan the session executes with.
    pub const fn plan(&self) -> &FastPlan {
        &self.plan
    }

    /// Hex SHA-256 of the program's `MRBC` image, computed on first use and then cached.
    pub fn program_sha256(&self) -> &str {
        self.digest.get_or_init(|| program_sha256(&self.program))
    }

    /// Cancel a run left behind by an invocation that was leaked instead of dropped.
    fn reclaim(&mut self) {
        if self.vm.is_suspended() {
            self.vm.cancel();
        }
    }

    fn export_idx(&self, export_name: &str) -> Result<u32, CallError> {
        self.program
            .find_export(export_name)
            .map(|(idx, _)| idx)
            .ok_or_else(|| CallError::ExportNotFound(export_name.to_owned()))
    }

    /// Run `export_name` to completion with a synchronous `host` (see `Vm::call`).
    ///
    /// A host that returns `HostReply::Pending` makes the call trap with `HostError`.
    pub fn call(
        &mut self,
        host: &mut dyn Host,
        export_name: &str,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<Outcome, CallError> {
        self.reclaim();
        let export_idx = self.export_idx(export_name)?;
        self.vm
            .call_planned(&self.program, &self.plan, host, export_idx, args, limits)
            .map_err(CallError::Trap)
    }

    /// Run `export_name` to completion with a synchronous `host` and record a transcript.
    ///
    /// Returns the same result and transcript as [`crate::record_run_on`].
    pub fn record(
        &mut self,
        host: &mut dyn Host,
        export_name: &str,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<(Result<Outcome, Trap>, Transcript), CallError> {
        let mut run = self
            .invoke(export_name, args, limits)?
            .capture(TranscriptCapture::Always);
        let result = drive_blocking(&mut run, host);
        match run.into_transcript() {
            Some(transcript) => Ok((result, transcript)),
            None => Err(CallError::Trap(result.err().unwrap_or_else(|| {
                session_trap("recorded run stopped without finishing")
            }))),
        }
    }

    /// Prepare a stepped run of `export_name` with `args` under fresh `limits`.
    ///
    /// Fails only when the export does not exist. Nothing runs until
    /// [`Invocation::start`] or the first [`Invocation::resume`].
    pub fn invoke<'s>(
        &'s mut self,
        export_name: &str,
        args: &'s [HostValue],
        limits: Limits,
    ) -> Result<Invocation<'s>, CallError> {
        self.reclaim();
        let export_idx = self.export_idx(export_name)?;
        let Self {
            program,
            plan,
            digest,
            vm,
        } = self;
        Ok(Invocation {
            vm,
            program,
            plan,
            digest,
            export_idx,
            args,
            limits,
            capture: TranscriptCapture::Never,
            recorder: None,
            phase: Phase::Ready,
        })
    }
}

fn session_trap(message: &str) -> Trap {
    Trap {
        kind: TrapKind::HostError,
        message: message.to_owned(),
        frames: Vec::new(),
        omitted_frames: 0,
        stats: RunStats::default(),
    }
}

fn drive_blocking(run: &mut Invocation<'_>, host: &mut dyn Host) -> Result<Outcome, Trap> {
    loop {
        match run.resume(host, u64::MAX)? {
            Step::Done(outcome) => return Ok(outcome),
            Step::Yielded => {}
            Step::HostCall(PendingCall { extern_idx, .. }) => {
                let name = extern_name(run.program, extern_idx);
                let reply = Err(HostError::new(format!(
                    "extern `{name}` returned a pending reply during a blocking recorded run"
                )));
                run.provide(reply, 0)?;
            }
        }
    }
}

/// Where an invocation stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Created; the VM has not started the run.
    Ready,
    /// Started and not yet finished.
    Running,
    /// Returned a value or trapped.
    Finished,
    /// Cancelled by the host.
    Cancelled,
}

/// One stepped run on a [`Session`].
///
/// Drive it like a `Vm`: [`Invocation::resume`] until `Step::Done`, answering each
/// `Step::HostCall` with [`Invocation::provide`]. The first `resume` starts the run (a
/// start-time trap, such as an argument that does not fit the memory limit, is returned by
/// it). Dropping an unfinished invocation cancels its run and releases everything it owns.
pub struct Invocation<'s> {
    vm: &'s mut Vm,
    program: &'s Program,
    plan: &'s FastPlan,
    digest: &'s OnceLock<String>,
    export_idx: u32,
    args: &'s [HostValue],
    limits: Limits,
    capture: TranscriptCapture,
    recorder: Option<Recorder<'s>>,
    phase: Phase,
}

impl fmt::Debug for Invocation<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Invocation")
            .field("export_idx", &self.export_idx)
            .field("limits", &self.limits)
            .field("capture", &self.capture)
            .field("phase", &self.phase)
            .finish_non_exhaustive()
    }
}

impl Invocation<'_> {
    /// Choose when this run keeps a [`Transcript`]. Takes effect only before the run
    /// starts; afterwards the invocation is returned unchanged.
    #[must_use]
    pub fn capture(mut self, mode: TranscriptCapture) -> Self {
        if self.phase == Phase::Ready {
            self.capture = mode;
        }
        self
    }

    /// Start the run without executing any instruction (see `Vm::start`).
    ///
    /// Optional: [`Invocation::resume`] starts a ready run itself. Rejected once the run
    /// has started.
    pub fn start(&mut self) -> Result<(), Trap> {
        if self.phase != Phase::Ready {
            return Err(session_trap("invocation already started"));
        }
        self.phase = Phase::Running;
        let started = if self.capture == TranscriptCapture::Never {
            self.vm
                .start(self.program, self.export_idx, self.args, self.limits)
        } else {
            let export = self
                .program
                .funcs
                .get(usize::try_from(self.export_idx).unwrap_or(usize::MAX))
                .map_or("", |func| func.name.as_str());
            let mut recorder = Recorder::for_export(
                self.program,
                self.export_idx,
                export,
                self.args,
                self.limits,
            );
            if self.capture == TranscriptCapture::OnFailure {
                recorder.discard_success();
            }
            let started = recorder.start(self.vm);
            self.recorder = Some(recorder);
            started
        };
        if started.is_err() {
            self.phase = Phase::Finished;
        }
        started
    }

    /// Run for at least one instruction and about `slice_fuel` fuel (see `Vm::resume`),
    /// dispatching synchronous host calls to `host`. Starts a ready run first.
    pub fn resume(&mut self, host: &mut dyn Host, slice_fuel: u64) -> Result<Step, Trap> {
        if self.phase == Phase::Ready {
            self.start()?;
        }
        let step = match &mut self.recorder {
            Some(recorder) => recorder.resume_with(self.vm, Some(self.plan), host, slice_fuel),
            None => self
                .vm
                .resume_planned(self.program, self.plan, host, slice_fuel),
        };
        self.settle(&step);
        step
    }

    /// Answer the pending deferred host call, charging `host_fuel` first (see `Vm::provide`).
    pub fn provide(
        &mut self,
        reply: Result<HostValue, HostError>,
        host_fuel: u64,
    ) -> Result<(), Trap> {
        let provided = match &mut self.recorder {
            Some(recorder) => recorder.provide(self.vm, reply, host_fuel),
            None => self.vm.provide(self.program, reply, host_fuel),
        };
        if provided.is_err() && self.phase == Phase::Running && !self.vm.is_suspended() {
            self.phase = Phase::Finished;
        }
        provided
    }

    fn settle(&mut self, step: &Result<Step, Trap>) {
        if self.phase != Phase::Running {
            return;
        }
        match step {
            Ok(Step::Done(_)) => self.phase = Phase::Finished,
            Err(_) if !self.vm.is_suspended() => self.phase = Phase::Finished,
            Ok(Step::Yielded | Step::HostCall(_)) | Err(_) => {}
        }
    }

    /// Whether the run returned a value or trapped.
    pub fn is_finished(&self) -> bool {
        self.phase == Phase::Finished
    }

    /// Fuel and memory counters of the run so far (zero before it starts).
    pub fn stats(&self) -> RunStats {
        match self.phase {
            Phase::Ready => RunStats::default(),
            Phase::Running | Phase::Finished | Phase::Cancelled => self.vm.stats(),
        }
    }

    /// The program this invocation runs.
    pub const fn program(&self) -> &Program {
        self.program
    }

    /// Abandon the run, releasing every value it owns. Dropping the invocation does the
    /// same; a cancelled run keeps no transcript.
    pub fn cancel(mut self) {
        self.abandon();
    }

    fn abandon(&mut self) {
        if self.phase == Phase::Running {
            self.vm.cancel();
            self.phase = Phase::Cancelled;
        }
    }

    /// The run's transcript: `Some` once the run finished, if its capture mode keeps it.
    pub fn into_transcript(mut self) -> Option<Transcript> {
        if self.phase != Phase::Finished {
            return None;
        }
        let recorder = self.recorder.take()?;
        recorder.finish_with_digest(|| {
            self.digest
                .get_or_init(|| program_sha256(self.program))
                .clone()
        })
    }
}

impl Drop for Invocation<'_> {
    fn drop(&mut self) {
        self.abandon();
    }
}
