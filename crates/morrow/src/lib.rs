//! Public Rust embedding facade for Morrow.
//!
//! Beyond compiling and calling scripts, the facade offers the v0.2 host superpowers:
//! stepped runs with deferred host calls ([`Instance::start`]), a static capability manifest
//! ([`program_schema_json`]), flight-recorder transcripts with exact offline replay
//! ([`record_run`], [`replay_transcript`]), and a sandboxed test runner ([`run_tests`]).

mod json_read;
pub mod linker;
pub mod schema;
pub mod testing;
pub mod transcript;
pub mod typed;

use std::sync::Arc;

pub use linker::{CallError, Instance, LinkError, Linker};
pub use morrow_bytecode::{DecodeError, Program, TestDesc, decode, disassemble, encode, validate};
#[cfg(feature = "compiler")]
pub use morrow_compiler::{
    Analysis, CompileOptions, ExprTypeInfo, ImportInfo, ModuleAnalysis, RefInfo, SymbolInfo,
    SymbolKind, TestSymbolInfo,
};
pub use morrow_core::{
    Applicability, CompileLimits, DiagLabel, Diagnostic, ExternSig, FieldDef, Fix, FnSig,
    HostError, HostValue, Limits, LineCol, MapKey, MapKeyType, RenderOptions, RunStats, Severity,
    SourceError, SourceFile, SourceId, SourceSet, Span, TextEdit, Trap, TrapFrame, TrapKind,
    TypeDef, TypeId, TypeRef, TypeTable, VariantDef, canonicalize_float, diagnostics_to_json,
    format_float_canonical, render_diagnostic, render_diagnostics, render_trap, sha256,
    sort_diagnostics,
};
pub use morrow_vm::{Host, HostCtx, HostReply, NoopHost, Outcome, PendingCall, Step, Vm};
pub use schema::{export_reaches, export_reaches_json, program_schema_json, program_sha256};
pub use testing::{TestCaseResult, TestReport, run_tests};
pub use transcript::{
    RecordedCall, RecordedOutcome, Recorder, ReplayError, ReplayReport, Transcript, record_run,
    record_run_on, replay_transcript,
};
pub use typed::{FromValue, IntoValue, ValueConversionError};

/// Compile a `SourceSet` starting at `root_module` into an immutable, verified `Program`.
#[cfg(feature = "compiler")]
pub fn compile(
    sources: &SourceSet,
    root_module: &str,
    limits: &CompileLimits,
) -> Result<Arc<Program>, Vec<Diagnostic>> {
    compile_with_options(
        sources,
        root_module,
        &CompileOptions {
            limits: *limits,
            include_tests: false,
        },
    )
}

#[cfg(feature = "compiler")]
fn with_std(sources: &SourceSet) -> SourceSet {
    let mut augmented = sources.clone();
    let _ = morrow_std::install(&mut augmented);
    augmented
}

/// Compile a `SourceSet` with explicit `CompileOptions` (e.g. `include_tests: true`).
#[cfg(feature = "compiler")]
pub fn compile_with_options(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
) -> Result<Arc<Program>, Vec<Diagnostic>> {
    let augmented = with_std(sources);
    let program = morrow_compiler::compile_sources_with_options(&augmented, root_module, options)?;
    validate(&program).map_err(|err| {
        vec![Diagnostic::error(
            "E0900",
            Span::new(SourceId(0), 0, 0),
            format!("internal bytecode validation failed: {err}"),
        )]
    })?;
    Ok(Arc::new(program))
}

/// Compile a single named Morrow source module with default compile limits.
#[cfg(feature = "compiler")]
pub fn compile_single(name: &str, source: &str) -> Result<Arc<Program>, Vec<Diagnostic>> {
    let mut sources = SourceSet::new();
    if let Err(err) = sources.add(name, source) {
        return Err(vec![Diagnostic::error(
            "E0002",
            Span::new(SourceId(0), 0, 0),
            err.to_string(),
        )]);
    }
    compile(&sources, name, &CompileLimits::default())
}

/// Typecheck a `SourceSet` without emitting bytecode.
#[cfg(feature = "compiler")]
pub fn check(
    sources: &SourceSet,
    root_module: &str,
    limits: &CompileLimits,
) -> Result<(), Vec<Diagnostic>> {
    let augmented = with_std(sources);
    morrow_compiler::check_sources(&augmented, root_module, limits).map(|_| ())
}

/// Analyze a `SourceSet` for editor features, returning partial facts even on errors.
#[cfg(feature = "compiler")]
pub fn analyze(sources: &SourceSet, root_module: &str, options: &CompileOptions) -> Analysis {
    let augmented = with_std(sources);
    morrow_compiler::analyze(&augmented, root_module, options)
}

/// Install the bundled `std.*` modules into `sources`, preserving existing `SourceId`s.
#[cfg(feature = "compiler")]
pub fn install_std(sources: &mut SourceSet) -> Result<(), SourceError> {
    morrow_std::install(sources)
}

/// Format a single Morrow source file canonically.
#[cfg(feature = "compiler")]
pub fn format_source(source: &str) -> Result<String, Vec<Diagnostic>> {
    morrow_syntax::format_source(SourceId(0), source, &CompileLimits::default())
}

/// Load and validate a compiled `MRBC` bytecode image.
pub fn load_program(bytes: &[u8]) -> Result<Arc<Program>, DecodeError> {
    decode(bytes).map(Arc::new)
}
