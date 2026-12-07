#![no_std]

extern crate alloc;

pub mod builtins;
pub mod heap;
pub mod host;
pub mod vm;

pub use heap::{Heap, HeapObj, Meter, Value};
pub use host::{Host, HostCtx, HostReply, NoopHost, Outcome, PendingCall, Step};
pub use vm::Vm;
