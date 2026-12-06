use morrow_bytecode::{Program, ProgramBuilder};
use morrow_core::SourceSet;

use crate::hir::HirProgram;

/// Emit a canonical, unoptimized `Program` from a checked `HirProgram`.
#[allow(clippy::missing_const_for_fn)]
pub fn emit(_hir: &HirProgram, _sources: &SourceSet) -> Program {
    ProgramBuilder::new().build()
}
