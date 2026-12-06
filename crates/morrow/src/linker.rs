use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use morrow_bytecode::Program;
use morrow_core::{HostError, HostValue, Limits, Trap};
use morrow_vm::{Host, HostCtx, Outcome, Vm};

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

/// Error returned by `Instance::call`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    ExportNotFound(String),
    Trap(Trap),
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

/// Registry of Rust host functions bound to Morrow `extern fn` declarations.
pub struct Linker<S> {
    bindings: BTreeMap<String, HostCallback<S>>,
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
        }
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
        if self.bindings.contains_key(&name) {
            return Err(LinkError::DuplicateBinding(name));
        }
        self.bindings.insert(name, Arc::new(func));
        Ok(self)
    }

    /// Resolve every `extern fn` declared in `program` to its bound callback.
    pub fn instantiate(&self, program: &Arc<Program>) -> Result<Instance<S>, LinkError> {
        let mut resolved = Vec::with_capacity(program.externs.len());
        for ext in &program.externs {
            let cb = self
                .bindings
                .get(&ext.qualified_name)
                .ok_or_else(|| LinkError::UnboundExtern(ext.qualified_name.clone()))?;
            resolved.push(Arc::clone(cb));
        }
        Ok(Instance {
            program: Arc::clone(program),
            callbacks: resolved,
        })
    }
}

/// Immutable linked program ready to run on any `Vm`.
pub struct Instance<S> {
    program: Arc<Program>,
    callbacks: Vec<HostCallback<S>>,
}

impl<S> Instance<S> {
    pub fn program(&self) -> &Program {
        &self.program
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
        let (export_idx, _) = self
            .program
            .find_export(export_name)
            .ok_or_else(|| CallError::ExportNotFound(export_name.to_owned()))?;
        let mut dispatch = InstanceHost {
            callbacks: &self.callbacks,
            state,
        };
        vm.call(&self.program, &mut dispatch, export_idx, args, limits)
            .map_err(CallError::Trap)
    }
}

struct InstanceHost<'a, S> {
    callbacks: &'a [HostCallback<S>],
    state: &'a mut S,
}

impl<S> Host for InstanceHost<'_, S> {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        let idx =
            usize::try_from(extern_idx).map_err(|_| HostError::new("extern index out of range"))?;
        let cb = self
            .callbacks
            .get(idx)
            .ok_or_else(|| HostError::new(format!("unbound extern index {extern_idx}")))?;
        cb(ctx, self.state, args)
    }
}
