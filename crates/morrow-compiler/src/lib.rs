#![no_std]

extern crate alloc;

#[cfg(feature = "analysis")]
pub mod analysis;
pub(crate) mod caps;
mod casing;
pub mod check;
#[cfg(feature = "config")]
pub mod config;
pub mod emit;
pub mod hir;
pub(crate) mod prove;
pub mod resolve;
mod sources;
use sources::Sources;

use alloc::vec::Vec;
use morrow_bytecode::Program;
pub use morrow_bytecode::{
    BranchKind, BranchSite, ConstructionSite, DebugSidecar, FieldDefaultInfo, LocalSymbol,
};
use morrow_core::{CompileLimits, Diagnostic, Severity, SourceSet, sort_diagnostics};

#[cfg(feature = "analysis")]
pub use analysis::{
    Analysis, ExpectConstInfo, ExpectExportInfo, ExprTypeInfo, ImportInfo, ModuleAnalysis, RefInfo,
    SymbolInfo, SymbolKind, TestSymbolInfo, analyze,
};
pub use hir::{HirLocal, HirProgram};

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
    checked(&Sources::new(sources), root_module, options)
}

fn checked(
    sources: &Sources<'_>,
    root_module: &str,
    options: &CompileOptions,
) -> Result<HirProgram, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let hir = check::check_sources_impl(
        sources,
        root_module,
        options,
        &mut check::MetadataMode::None,
        &mut diags,
    );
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
    compile_with_builtins(sources, &[], root_module, options)
}

/// Compile with additional borrowed modules. This has the same source IDs and
/// precedence as installing each module via [`SourceSet::add_builtin`].
pub fn compile_with_builtins(
    sources: &SourceSet,
    modules: &[(&str, &str)],
    root_module: &str,
    options: &CompileOptions,
) -> Result<Program, Vec<Diagnostic>> {
    let files = with_builtins(sources, modules)?;
    let hir = checked(&files, root_module, options)?;
    Ok(emit::emit_borrowed(&hir, &files, None))
}

/// Check with the same borrowed source set and source IDs as [`compile_with_builtins`].
pub fn check_with_builtins(
    sources: &SourceSet,
    modules: &[(&str, &str)],
    root_module: &str,
    limits: &CompileLimits,
) -> Result<(), Vec<Diagnostic>> {
    let files = with_builtins(sources, modules)?;
    let options = CompileOptions {
        limits: *limits,
        include_tests: false,
    };
    checked(&files, root_module, &options).map(drop)
}

fn with_builtins<'a>(
    sources: &'a SourceSet,
    modules: &[(&'a str, &'a str)],
) -> Result<Sources<'a>, Vec<Diagnostic>> {
    let mut files = Sources::new(sources);
    files.add_builtins(modules).map_err(|err| {
        alloc::vec![Diagnostic::error(
            "E0002",
            morrow_core::Span::new(morrow_core::SourceId(0), 0, 0),
            alloc::format!("failed to install standard library: {err}"),
        )]
    })?;
    Ok(files)
}

/// Compile like [`compile_sources_with_options`] and also return a [`DebugSidecar`].
///
/// The sidecar names every function's local slots with their lexical scopes and lists
/// record construction sites, declared field defaults, and conditional branch sites.
///
/// The `Program` is byte-for-byte the one [`compile_sources_with_options`] produces, so its
/// `MRBC` encoding and digest are unchanged; the sidecar lives beside it.
pub fn compile_with_debug_sidecar(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
) -> Result<(Program, DebugSidecar), Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let hir = check::check_with_debug_locals(sources, root_module, options, &mut diags);
    sort_diagnostics(&mut diags);
    if diags.iter().any(|d| d.severity == Severity::Error) {
        return Err(diags);
    }
    let hir = hir.ok_or(diags)?;
    Ok(emit::emit_with_sidecar(&hir, sources))
}
