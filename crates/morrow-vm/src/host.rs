use morrow_core::{HostError, HostValue, RunStats, TrapKind};

use crate::heap::Meter;

/// Context passed to a host callback during `CallHost`.
pub struct HostCtx<'a> {
    meter: &'a mut Meter,
}

impl<'a> HostCtx<'a> {
    pub const fn new(meter: &'a mut Meter) -> Self {
        Self { meter }
    }

    /// Charge additional fuel for work performed inside the host callback.
    pub const fn charge_fuel(&mut self, amount: u64) -> Result<(), TrapKind> {
        self.meter.charge_fuel(amount)
    }

    pub const fn stats(&self) -> RunStats {
        self.meter.stats()
    }
}

/// Non-generic host dispatch interface used by `Vm` so the interpreter loop compiles once.
pub trait Host {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError>;
}

/// Default empty host for programs with zero `extern fn` declarations.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopHost;

impl Host for NoopHost {
    fn call(
        &mut self,
        extern_idx: u32,
        _args: &[HostValue],
        _ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        Err(HostError::new(alloc::format!(
            "unbound extern function index {extern_idx}"
        )))
    }
}

/// Successful execution result returned by `Vm::call`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub value: HostValue,
    pub stats: RunStats,
}
