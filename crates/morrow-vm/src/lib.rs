#![no_std]

extern crate alloc;

pub mod builtins;
pub mod fast;
mod format_builtin;
pub mod heap;
pub mod host;
#[cfg(feature = "inspect")]
pub mod inspect;
#[cfg(feature = "regex")]
mod regex;
pub mod vm;

pub use fast::FastPlan;
pub use heap::{Heap, HeapObj, Meter, Value};
pub use host::{Host, HostCtx, HostReply, NoopHost, Outcome, PendingCall, Step};
#[cfg(feature = "inspect")]
pub use inspect::{DebugValue, FrameView, VmInspection, VmPosition, VmStatus};
pub use vm::Vm;
#[cfg(feature = "snapshot")]
pub use vm::snapshot::{
    CHECKPOINT_FORMAT_VERSION, CHECKPOINT_HEADER_LEN, CHECKPOINT_MAGIC, CheckpointError,
    MAX_CHECKPOINT_NESTING, RestoredState,
};
