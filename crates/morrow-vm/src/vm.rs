use alloc::string::String;
use alloc::vec::Vec;
use morrow_bytecode::Program;
use morrow_core::{HostValue, Limits, RunStats, Trap, TrapKind};

use crate::heap::Heap;
use crate::host::{Host, Outcome};

/// Reusable, deterministic Morrow stack virtual machine.
#[derive(Debug, Default)]
pub struct Vm {
    heap: Heap,
    active: bool,
}

impl Vm {
    pub const fn new() -> Self {
        Self {
            heap: Heap::new(Limits {
                fuel: 100_000,
                memory_bytes: 1024 * 1024,
                call_depth: 64,
            }),
            active: false,
        }
    }

    /// Expose arena live object count (must always be 0 after `call` returns).
    pub const fn live_objects(&self) -> u64 {
        self.heap.live_objects()
    }

    /// Expose arena live logical bytes (must always be 0 after `call` returns).
    pub const fn live_bytes(&self) -> u64 {
        self.heap.live_bytes()
    }

    /// Execute an exported function by index with explicit arguments and resource limits.
    pub fn call(
        &mut self,
        _program: &Program,
        _host: &mut dyn Host,
        _export_idx: u32,
        _args: &[HostValue],
        _limits: Limits,
    ) -> Result<Outcome, Trap> {
        if self.active {
            return Err(Trap {
                kind: TrapKind::HostError,
                message: String::from("re-entrant VM invocation is forbidden"),
                frames: Vec::new(),
                omitted_frames: 0,
                stats: RunStats::default(),
            });
        }
        Err(Trap {
            kind: TrapKind::BadBytecode,
            message: String::from("VM interpreter not yet implemented"),
            frames: Vec::new(),
            omitted_frames: 0,
            stats: RunStats::default(),
        })
    }
}
