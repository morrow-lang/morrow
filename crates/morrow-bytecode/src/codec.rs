use alloc::vec::Vec;

use crate::program::{DecodeError, Program};

/// Encode a `Program` into the versioned little-endian `MRBC` v1 binary format.
#[allow(clippy::missing_const_for_fn)]
pub fn encode(_program: &Program) -> Vec<u8> {
    Vec::new()
}

/// Decode and validate a `Program` from `MRBC` v1 bytes.
pub fn decode(_bytes: &[u8]) -> Result<Program, DecodeError> {
    Err(DecodeError::new("bytecode decoder not yet implemented"))
}
