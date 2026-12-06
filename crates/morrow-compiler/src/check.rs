use alloc::vec::Vec;
use morrow_core::{CompileLimits, Diagnostic, SourceId, SourceSet, Span};

use crate::hir::HirProgram;

/// Resolve modules and bidirectionally typecheck `root_module` into `HirProgram`.
pub fn check(
    _sources: &SourceSet,
    _root_module: &str,
    _limits: &CompileLimits,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    diags.push(Diagnostic::error(
        "E0001",
        Span::new(SourceId(0), 0, 0),
        "typechecker not yet implemented",
    ));
    None
}
