use morrow_bytecode::{BuiltinId, Program};
use morrow_core::TrapKind;

use crate::heap::{Heap, Value};

/// Execute a built-in method call, charging fuel and memory before work.
/// Consumes (takes ownership of) all values in `args` and returns one owned `Value`.
#[allow(clippy::missing_const_for_fn)]
pub fn call_builtin(
    _id: BuiltinId,
    _program: &Program,
    _heap: &mut Heap,
    _args: &[Value],
) -> Result<Value, TrapKind> {
    Err(TrapKind::BadBytecode)
}
