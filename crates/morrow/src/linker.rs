use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use morrow_bytecode::Program;
use morrow_core::{HostError, HostValue, Limits, RenderOptions, SourceSet, Trap};
use morrow_vm::{FastPlan, Host, HostCtx, HostReply, Outcome, Step, Vm};

type HostCallback<S> = Arc<
    dyn Fn(&mut HostCtx<'_>, &mut S, &[HostValue]) -> Result<HostValue, HostError> + Send + Sync,
>;

/// Error returned while linking a `Program` against a `Linker`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    DuplicateBinding(String),
    UnboundExtern(String),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateBinding(name) => write!(f, "duplicate host binding `{name}`"),
            Self::UnboundExtern(name) => write!(f, "unbound extern function `{name}`"),
        }
    }
}

impl std::error::Error for LinkError {}

/// Error returned by `Instance::call` and the stepped `Instance` methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    ExportNotFound(String),
    Trap(Trap),
}

impl CallError {
    /// Render a human-readable error or rich trap report (with source snippet when `sources` is given).
    pub fn render(&self, sources: Option<&SourceSet>, opts: RenderOptions) -> String {
        match self {
            Self::ExportNotFound(name) => format!("error: export `{name}` not found\n"),
            Self::Trap(trap) => trap.render(sources, opts),
        }
    }
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExportNotFound(name) => write!(f, "export `{name}` not found"),
            Self::Trap(trap) => write!(f, "{trap}"),
        }
    }
}

impl std::error::Error for CallError {}

/// How one `extern fn` is satisfied by the host.
enum Binding<S> {
    /// Answered synchronously by a Rust callback.
    Callback(HostCallback<S>),
    /// Answered later through `Instance::provide` during a stepped run.
    Deferred,
}

/// Registry of Rust host functions bound to Morrow `extern fn` declarations.
pub struct Linker<S> {
    bindings: BTreeMap<String, HostCallback<S>>,
    deferred: BTreeSet<String>,
}

impl<S> Default for Linker<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> Linker<S> {
    pub const fn new() -> Self {
        Self {
            bindings: BTreeMap::new(),
            deferred: BTreeSet::new(),
        }
    }

    fn is_taken(&self, name: &str) -> bool {
        self.bindings.contains_key(name) || self.deferred.contains(name)
    }

    pub fn bind<F>(
        &mut self,
        qualified_name: impl Into<String>,
        func: F,
    ) -> Result<&mut Self, LinkError>
    where
        F: Fn(&mut HostCtx<'_>, &mut S, &[HostValue]) -> Result<HostValue, HostError>
            + Send
            + Sync
            + 'static,
    {
        let name = qualified_name.into();
        if self.is_taken(&name) {
            return Err(LinkError::DuplicateBinding(name));
        }
        self.bindings.insert(name, Arc::new(func));
        Ok(self)
    }

    /// Mark `qualified_name` as deferred: during a stepped run every call to it suspends the
    /// run with `Step::HostCall`, and the host answers later with `Instance::provide`.
    ///
    /// A blocking `Instance::call` that reaches a deferred extern traps with `HostError`.
    pub fn defer(&mut self, qualified_name: impl Into<String>) -> Result<&mut Self, LinkError> {
        let name = qualified_name.into();
        if self.is_taken(&name) {
            return Err(LinkError::DuplicateBinding(name));
        }
        self.deferred.insert(name);
        Ok(self)
    }

    /// Resolve every `extern fn` declared in `program` to its callback or deferral.
    pub fn instantiate(&self, program: &Arc<Program>) -> Result<Instance<S>, LinkError> {
        let mut resolved = Vec::with_capacity(program.externs.len());
        for ext in &program.externs {
            let name = &ext.qualified_name;
            if let Some(cb) = self.bindings.get(name) {
                resolved.push(Binding::Callback(Arc::clone(cb)));
            } else if self.deferred.contains(name) {
                resolved.push(Binding::Deferred);
            } else {
                return Err(LinkError::UnboundExtern(name.clone()));
            }
        }
        Ok(Instance {
            plan: FastPlan::compile(program),
            program: Arc::clone(program),
            bindings: resolved,
        })
    }
}

/// Immutable linked program ready to run on any `Vm`.
pub struct Instance<S> {
    program: Arc<Program>,
    plan: FastPlan,
    bindings: Vec<Binding<S>>,
}

impl<S> Instance<S> {
    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Shared handle to the linked program.
    pub fn program_arc(&self) -> Arc<Program> {
        Arc::clone(&self.program)
    }

    /// Qualified name of extern `extern_idx` (as reported in `PendingCall::extern_idx`).
    pub fn extern_name(&self, extern_idx: u32) -> Option<&str> {
        usize::try_from(extern_idx)
            .ok()
            .and_then(|idx| self.program.externs.get(idx))
            .map(|ext| ext.qualified_name.as_str())
    }

    fn export_idx(&self, export_name: &str) -> Result<u32, CallError> {
        self.program
            .find_export(export_name)
            .map(|(idx, _)| idx)
            .ok_or_else(|| CallError::ExportNotFound(export_name.to_owned()))
    }

    /// Invoke an exported function on `vm` with host `state`, `args`, and `limits`.
    pub fn call(
        &self,
        vm: &mut Vm,
        state: &mut S,
        export_name: &str,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<Outcome, CallError> {
        let export_idx = self.export_idx(export_name)?;
        let mut dispatch = self.host(state);
        vm.call_planned(
            &self.program,
            &self.plan,
            &mut dispatch,
            export_idx,
            args,
            limits,
        )
        .map_err(CallError::Trap)
    }

    /// Begin a stepped run of `export_name` on `vm` without executing any instruction.
    pub fn start(
        &self,
        vm: &mut Vm,
        export_name: &str,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<(), CallError> {
        let export_idx = self.export_idx(export_name)?;
        vm.start(&self.program, export_idx, args, limits)
            .map_err(CallError::Trap)
    }

    /// Run the active stepped run for at least one instruction and about `slice_fuel` fuel.
    ///
    /// Bound callbacks run synchronously with `state`; deferred externs suspend the run with
    /// `Step::HostCall`, to be answered with [`Instance::provide`].
    pub fn resume(&self, vm: &mut Vm, state: &mut S, slice_fuel: u64) -> Result<Step, CallError> {
        let mut dispatch = self.host(state);
        vm.resume_planned(&self.program, &self.plan, &mut dispatch, slice_fuel)
            .map_err(CallError::Trap)
    }

    /// Answer the pending deferred host call, charging `host_fuel` first.
    pub fn provide(
        &self,
        vm: &mut Vm,
        reply: Result<HostValue, HostError>,
        host_fuel: u64,
    ) -> Result<(), CallError> {
        vm.provide(&self.program, reply, host_fuel)
            .map_err(CallError::Trap)
    }

    /// Abandon the active run on `vm`, releasing everything it owns. A no-op when idle.
    pub fn cancel(&self, vm: &mut Vm) {
        vm.cancel();
    }

    /// Freeze the run suspended on `vm` into `MRCK` v1 checkpoint bytes.
    ///
    /// Pass the `PendingCall` from `Step::HostCall` while the run waits on a deferred host
    /// call, and `None` after `start` or `Step::Yielded`. The run itself is untouched. Host
    /// state `S` does not travel with the checkpoint.
    #[cfg(feature = "snapshot")]
    pub fn snapshot(
        &self,
        vm: &Vm,
        pending: Option<&morrow_vm::PendingCall>,
    ) -> Result<Vec<u8>, morrow_vm::CheckpointError> {
        vm.snapshot(&self.program, pending)
    }

    /// Thaw checkpoint `bytes` of this instance's program into the idle `vm`.
    ///
    /// Rejects checkpoints whose recorded limits exceed `max_limits`, and leaves `vm`
    /// untouched on any error. Continue a `RestoredState::Yielded` run with
    /// [`Instance::resume`]; answer a `RestoredState::HostCall` with [`Instance::provide`]
    /// first.
    #[cfg(feature = "snapshot")]
    pub fn restore(
        &self,
        vm: &mut Vm,
        bytes: &[u8],
        max_limits: Limits,
    ) -> Result<morrow_vm::RestoredState, morrow_vm::CheckpointError> {
        vm.restore(&self.program, bytes, max_limits)
    }

    /// Freeze the run suspended on `vm` into an HMAC-SHA256 sealed `MRSE` v1 checkpoint.
    ///
    /// Wraps [`Instance::snapshot`] with [`crate::seal_checkpoint`]. The run is untouched.
    #[cfg(feature = "snapshot")]
    pub fn snapshot_sealed(
        &self,
        vm: &Vm,
        pending: Option<&morrow_vm::PendingCall>,
        key: &[u8],
        meta: &crate::SealMeta,
    ) -> Result<Vec<u8>, crate::SealedCheckpointError> {
        crate::sealed::snapshot_sealed(vm, &self.program, pending, key, meta)
    }

    /// Authenticate an `MRSE` v1 envelope, verify `expected_workflow_id` if given, and thaw its
    /// inner `MRCK` checkpoint into the idle `vm`.
    ///
    /// Rejects tampered, wrong-key, wrong-workflow, or over-limit checkpoints without touching
    /// `vm`.
    #[cfg(feature = "snapshot")]
    pub fn restore_sealed(
        &self,
        vm: &mut Vm,
        sealed_bytes: &[u8],
        key: &[u8],
        expected_workflow_id: Option<&str>,
        max_limits: Limits,
    ) -> Result<(crate::SealMeta, morrow_vm::RestoredState), crate::SealedCheckpointError> {
        crate::sealed::restore_sealed(
            vm,
            &self.program,
            sealed_bytes,
            key,
            expected_workflow_id,
            max_limits,
        )
    }

    /// Host adapter dispatching to this instance's bindings with `state`.
    pub(crate) fn host<'a>(&'a self, state: &'a mut S) -> InstanceHost<'a, S> {
        InstanceHost {
            program: &self.program,
            bindings: &self.bindings,
            state,
        }
    }
}

pub(crate) struct InstanceHost<'a, S> {
    program: &'a Program,
    bindings: &'a [Binding<S>],
    state: &'a mut S,
}

impl<'a, S> InstanceHost<'a, S> {
    fn binding(&self, extern_idx: u32) -> Result<&'a Binding<S>, HostError> {
        let bindings: &'a [Binding<S>] = self.bindings;
        usize::try_from(extern_idx)
            .ok()
            .and_then(|idx| bindings.get(idx))
            .ok_or_else(|| HostError::new(format!("unbound extern index {extern_idx}")))
    }
}

impl<S> Host for InstanceHost<'_, S> {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        match self.binding(extern_idx)? {
            Binding::Callback(cb) => cb(ctx, self.state, args),
            Binding::Deferred => {
                let name = usize::try_from(extern_idx)
                    .ok()
                    .and_then(|idx| self.program.externs.get(idx))
                    .map_or("<unknown>", |ext| ext.qualified_name.as_str());
                Err(HostError::new(format!(
                    "extern `{name}` is deferred; drive it with the stepped API"
                )))
            }
        }
    }

    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        match self.binding(extern_idx)? {
            Binding::Callback(cb) => cb(ctx, self.state, args).map(HostReply::Value),
            Binding::Deferred => Ok(HostReply::Pending),
        }
    }
}
