#![no_std]

extern crate alloc;

pub mod check;
pub mod emit;
pub mod hir;
pub mod resolve;

use alloc::vec::Vec;
use morrow_bytecode::Program;
use morrow_core::{CompileLimits, Diagnostic, Severity, SourceSet};

pub use hir::HirProgram;

/// Parse, resolve, and typecheck a `SourceSet` starting at `root_module`.
pub fn check_sources(
    sources: &SourceSet,
    root_module: &str,
    limits: &CompileLimits,
) -> Result<HirProgram, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let hir = check::check(sources, root_module, limits, &mut diags);
    let has_error = diags.iter().any(|d| d.severity == Severity::Error);
    if has_error {
        return Err(diags);
    }
    hir.ok_or(diags)
}

/// Compile a `SourceSet` starting at `root_module` into a verified `Program`.
pub fn compile_sources(
    sources: &SourceSet,
    root_module: &str,
    limits: &CompileLimits,
) -> Result<Program, Vec<Diagnostic>> {
    let hir = check_sources(sources, root_module, limits)?;
    let program = emit::emit(&hir, sources);
    Ok(program)
}
