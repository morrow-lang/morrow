#![no_std]

extern crate alloc;

#[cfg(feature = "analysis")]
pub mod analysis;
pub mod check;
pub mod emit;
pub mod hir;
pub mod resolve;

use alloc::vec::Vec;
use morrow_bytecode::Program;
use morrow_core::{CompileLimits, Diagnostic, Severity, SourceSet, sort_diagnostics};

#[cfg(feature = "analysis")]
pub use analysis::{
    Analysis, ExpectConstInfo, ExpectExportInfo, ExprTypeInfo, ImportInfo, ModuleAnalysis, RefInfo,
    SymbolInfo, SymbolKind, TestSymbolInfo, analyze,
};
pub use hir::HirProgram;

/// Compilation options controlling limits and whether `test "..."` blocks are emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompileOptions {
    pub limits: CompileLimits,
    pub include_tests: bool,
}

/// Parse, resolve, and typecheck a `SourceSet` starting at `root_module`.
pub fn check_sources(
    sources: &SourceSet,
    root_module: &str,
    limits: &CompileLimits,
) -> Result<HirProgram, Vec<Diagnostic>> {
    check_sources_with_options(
        sources,
        root_module,
        &CompileOptions {
            limits: *limits,
            include_tests: false,
        },
    )
}

/// Parse, resolve, and typecheck a `SourceSet` with explicit `CompileOptions`.
pub fn check_sources_with_options(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
) -> Result<HirProgram, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let hir = check::check_with_options(sources, root_module, options, &mut diags);
    sort_diagnostics(&mut diags);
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
    compile_sources_with_options(
        sources,
        root_module,
        &CompileOptions {
            limits: *limits,
            include_tests: false,
        },
    )
}

/// Compile a `SourceSet` with explicit `CompileOptions` (e.g. `include_tests: true`).
pub fn compile_sources_with_options(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
) -> Result<Program, Vec<Diagnostic>> {
    let hir = check_sources_with_options(sources, root_module, options)?;
    let program = emit::emit(&hir, sources);
    Ok(program)
}
