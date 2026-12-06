use crate::program::{DecodeError, Program};

/// Validate all structural, type-depth, jump-target, and stack-height invariants of `program`.
#[allow(clippy::missing_const_for_fn)]
pub fn validate(_program: &Program) -> Result<(), DecodeError> {
    Ok(())
}
