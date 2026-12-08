#![no_std]

extern crate alloc;

pub mod builtins;
pub mod fast;
pub mod heap;
pub mod host;
#[cfg(feature = "regex")]
mod regex;
pub mod vm;

pub use fast::FastPlan;
pub use heap::{Heap, HeapObj, Meter, Value};
pub use host::{Host, HostCtx, HostReply, NoopHost, Outcome, PendingCall, Step};
pub use vm::Vm;
