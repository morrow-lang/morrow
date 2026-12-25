//! Public Rust embedding facade for Morrow.
//!
//! Beyond compiling and calling scripts, the facade offers a reusable execution context that
//! runs one program many times with fresh limits and optional transcripts ([`Session`]),
//! stepped runs with deferred host calls ([`Instance::start`]), binary execution checkpoints
//! that freeze a paused run to bytes and resume it in another process ([`Instance::snapshot`],
//! [`Instance::restore`]), a static capability manifest ([`program_schema_json`]), static
//! capability diffs ([`reach_diff`]),
//! a shared load-time contract verifier ([`verify_contract`]), flight-recorder transcripts with
//! exact offline replay ([`record_run`], [`replay_transcript`]), regression replay of production
//! transcripts against modified programs with structured diffs ([`replay_regression`],
//! [`diff_transcripts`]), a deterministic observed-run profiler with flame graphs and CI
//! diffs ([`profile_run`], [`profile_transcript`], [`diff_profiles`]), a sandboxed test runner
//! ([`run_tests`]), self-contained [`CompileError`] diagnostics, pure config
//! evaluation with JSON/YAML/TOML/KDL output, semantic diffs, and JSON Schema ([`config`]),
//! a fingerprinted bytecode cache envelope ([`cache`]), and an offline generator of host
//! interfaces from MCP `tools/list` results and JSON Schema ([`interface_gen`]).

pub mod cache;
pub mod compare;
pub mod config;
pub mod contract;
#[cfg(feature = "debug")]
pub mod debug;
#[cfg(feature = "debug")]
pub mod explore;
pub mod fuzz;
pub mod impact;
#[cfg(feature = "compiler")]
mod imports;
pub mod interface_gen;
#[cfg(feature = "compiler")]
pub use imports::{ImportLimits, resolve_imports};
mod json_read;
pub mod linker;
pub mod profile;
#[cfg(feature = "debug")]
pub mod replay;
pub mod replay_diff;
pub mod schema;
pub mod sealed;
pub mod session;
pub mod state_search;
pub mod testgen;
pub mod testing;
pub mod transcript;
pub mod typed;
pub mod value_diff;

#[cfg(feature = "compiler")]
use std::fmt;
#[cfg(feature = "compiler")]
use std::ops::Deref;
use std::sync::Arc;

/// The `morrow-lang` crate version compiled into this binary.
///
/// Hosts can report or check this string instead of hard-coding a release number.
///
/// ```
/// assert!(!morrow::VERSION.is_empty());
/// ```
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use cache::{
    CACHE_ENVELOPE_VERSION, CACHE_HEADER_LEN, CACHE_MAGIC, CacheEnvelope, CacheError,
    source_fingerprint,
};
pub use compare::{
    CompareError, CompareOptions, CompareReport, CompareWitness, DisagreementKind, DomainIter,
    InputDomain, ParamDomain, VerificationStatus, compare_exports, generate_compare_test,
};
#[cfg(feature = "compiler")]
pub use config::eval_config_source;
pub use config::{
    ConfigDiff, ConfigError, ConfigFormat, DiffEntry, DiffKind, JSON_SCHEMA_DRAFT, diff_json,
    eval_pure, eval_pure_value, export_output_type, format_value, json_schema_for_params,
    json_schema_for_type, parse_typed_json_arg, value_sha256, value_to_typed_json,
};
#[cfg(feature = "debug")]
pub use debug::{
    Breakpoint, DebugError, DebugOptions, DebugSession, HostCallEvent, NamedValue, StopFrame,
    StopReason, StopState, TimelinePoint,
};
#[cfg(feature = "debug")]
pub use explore::{
    BranchCoverageItem, BranchStatus, ExploreError, ExploreOptions, ExploreReport,
    ExploreTrapWitness, explore_export,
};
#[cfg(feature = "debug")]
pub use fuzz::capture_assertion_detail;
pub use fuzz::{AssertionDetail, AssertionKind, FuzzFailure, FuzzOptions, FuzzReport};
pub use impact::{
    CauseKind, ExecutionImpact, ExecutionStatus, IMPACT_FORMAT, IMPACT_SCHEMA_VERSION,
    ImpactBaseline, ImpactChangeKind, ImpactGroup, ImpactOptions, ImpactReport, ImpactSummary,
    NamedTranscript, PermissionStatus, SourceSite, analyze_impact, argument_value_at,
    describe_group,
};
pub use interface_gen::{
    GeneratedFn, GeneratedInterface, INTERFACE_REPORT_VERSION, InterfaceError, InterfaceWarning,
    McpOptions, ReturnStyle, SchemaOptions, interface_from_json_schema, interface_from_mcp,
};
pub use linker::{CallError, Instance, LinkError, Linker};
pub use morrow_bytecode::{
    BranchKind, BranchSite, ConstructionSite, DebugSidecar, DecodeError, FieldDefaultInfo,
    LocalSymbol, Program, PublicConst, PublicConstValue, TestDesc, decode, disassemble, encode,
    stack_heights, validate,
};
#[cfg(feature = "compiler")]
pub use morrow_compiler::CompileOptions;
#[cfg(feature = "analysis")]
pub use morrow_compiler::{
    Analysis, ExpectConstInfo, ExpectExportInfo, ExprTypeInfo, ImportInfo, ModuleAnalysis, RefInfo,
    SymbolInfo, SymbolKind, TestSymbolInfo,
};
pub use morrow_core::{
    Applicability, CompileLimits, DiagLabel, Diagnostic, ExternSig, FieldDef, Fix, FnSig,
    HostError, HostValue, Limits, LineCol, MapKey, MapKeyType, RenderOptions, RunStats, Severity,
    SourceError, SourceFile, SourceId, SourceSet, Span, TextEdit, Trap, TrapFrame, TrapKind,
    TypeDef, TypeId, TypeRef, TypeTable, VariantDef, canonicalize_float, diagnostics_to_json,
    format_float_canonical, render_diagnostic, render_diagnostics, render_trap, sha256,
    sort_diagnostics,
};
#[cfg(feature = "snapshot")]
pub use morrow_vm::{
    CHECKPOINT_FORMAT_VERSION, CHECKPOINT_HEADER_LEN, CHECKPOINT_MAGIC, CheckpointError,
    MAX_CHECKPOINT_NESTING, RestoredState,
};
#[cfg(feature = "debug")]
pub use morrow_vm::{DebugValue, FrameView, VmInspection, VmPosition, VmStatus};
pub use morrow_vm::{FastPlan, Host, HostCtx, HostReply, NoopHost, Outcome, PendingCall, Step, Vm};
pub use profile::{
    FunctionChange, FunctionDelta, FunctionProfile, LineProfile, PROFILE_FORMAT, PROFILE_VERSION,
    ProfileDiff, ProfileError, ProfileMode, ProfileOptions, ProfileOutcome, ProfileReport,
    ProfileThresholds, StackProfile, diff_profiles, render_flamegraph_html,
};
#[cfg(feature = "debug")]
pub use profile::{profile_run, profile_transcript};
#[cfg(feature = "debug")]
pub use replay::{
    CallCompareStatus, ForkError, ForkPoint, PendingHostCall, ReplaySession, ReplyProvenance,
    TimelineCallComparison, TimelineDiff, TimelineId, TimelineMeta, TimelineStatus,
};
pub use replay_diff::{
    CallDiff, CallDiffKind, CallDivergence, CallSite, CostDelta, HostCallComparison, Percent,
    RegressionError, RegressionOptions, RegressionReport, RegressionStatus, RunSummary,
    TranscriptDiff, TrapLocation, diff_transcripts, replay_regression,
};
pub use schema::{
    CONTRACT_VERSION, CanonicalSignature, ContractConst, ContractItem, ContractManifest,
    REACH_DIFF_NOTE, REACH_VERSION, ReachDiff, ReachEdge, ReachExport, ReachSnapshot,
    SignatureChange, canonical_type_def, check_signature, export_reaches, export_reaches_json,
    program_schema_json, program_sha256, reach_diff, verify_contract,
};
pub use sealed::{
    SEALED_FORMAT_VERSION, SEALED_MAGIC, SEALED_MIN_LEN, SEALED_TAG_LEN, SealError, SealMeta,
    SealMetaRef, hmac_sha256, inspect_sealed_checkpoint, inspect_sealed_checkpoint_borrowed,
    is_sealed_checkpoint, open_sealed_checkpoint, seal_checkpoint,
};
#[cfg(feature = "snapshot")]
pub use sealed::{SealedCheckpointError, restore_sealed, snapshot_sealed};
pub use session::{Invocation, Session, TranscriptCapture};
pub use state_search::{
    ActionSource, StateFailure, StateFailureKind, StatePathStep, StateSearchError,
    StateSearchOptions, StateSearchReport, generate_state_test, search_states,
};
pub use testgen::{
    GeneratedTest, TestGenError, TestGenOptions, append_test_to_module, mr_literal,
    mr_value_literal, test_from_transcript,
};
pub use testing::{
    TestCaseResult, TestReport, record_test_case, run_selected_tests, run_tests, run_tests_with,
    runnable_view,
};
pub use transcript::{
    RecordedCall, RecordedOutcome, Recorder, ReplayError, ReplayReport, Transcript, record_run,
    record_run_on, replay_transcript,
};
pub use typed::{FromValue, IntoValue, ValueConversionError};
pub use value_diff::{
    ChangeKind, DiffLimits, PathSegment, ValueChange, ValueDiff, diff_args, diff_values,
    format_path, upgrade_record_with_defaults,
};

/// Self-contained compilation error retaining both diagnostics and the augmented `SourceSet`
/// (including any bundled `std.*` modules), so hosts can render or serialize errors directly.
#[cfg(feature = "compiler")]
#[derive(Debug, Clone)]
pub struct CompileError {
    diagnostics: Vec<Diagnostic>,
    sources: SourceSet,
}

#[cfg(feature = "compiler")]
impl CompileError {
    pub const fn new(diagnostics: Vec<Diagnostic>, sources: SourceSet) -> Self {
        Self {
            diagnostics,
            sources,
        }
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub const fn sources(&self) -> &SourceSet {
        &self.sources
    }

    pub fn into_diagnostics(self) -> Vec<Diagnostic> {
        self.diagnostics
    }

    pub fn into_parts(self) -> (Vec<Diagnostic>, SourceSet) {
        (self.diagnostics, self.sources)
    }

    /// Render all diagnostics with source snippets, secondary labels, notes, and fix previews.
    pub fn render(&self, opts: RenderOptions) -> String {
        render_diagnostics(&self.diagnostics, Some(&self.sources), opts)
    }

    /// Serialize all diagnostics to canonical JSON (`schema_version: 1`) with resolved paths and lines.
    pub fn to_json(&self) -> String {
        diagnostics_to_json(&self.diagnostics, Some(&self.sources))
    }
}

#[cfg(feature = "compiler")]
impl Deref for CompileError {
    type Target = [Diagnostic];

    fn deref(&self) -> &Self::Target {
        &self.diagnostics
    }
}

#[cfg(feature = "compiler")]
impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render(RenderOptions::plain()))
    }
}

#[cfg(feature = "compiler")]
impl std::error::Error for CompileError {}

#[cfg(feature = "compiler")]
#[cfg_attr(not(feature = "std-any"), allow(clippy::unnecessary_wraps))]
fn prepare_sources(sources: &SourceSet) -> Result<SourceSet, CompileError> {
    #[cfg_attr(not(feature = "std-any"), allow(unused_mut))]
    let mut augmented = sources.clone();
    #[cfg(feature = "std-any")]
    if let Err(err) = morrow_std::install(&mut augmented) {
        let diag = Diagnostic::error(
            "E0002",
            Span::new(SourceId(0), 0, 0),
            format!("failed to install standard library: {err}"),
        );
        return Err(CompileError::new(vec![diag], augmented));
    }
    Ok(augmented)
}

#[cfg(all(feature = "compiler", feature = "std-any"))]
use morrow_std::modules as builtins;
#[cfg(all(feature = "compiler", not(feature = "std-any")))]
const fn builtins() -> &'static [(&'static str, &'static str)] {
    &[]
}

/// Compile a `SourceSet` starting at `root_module` into an immutable, verified `Program`.
#[cfg(feature = "compiler")]
pub fn compile(
    sources: &SourceSet,
    root_module: &str,
    limits: &CompileLimits,
) -> Result<Arc<Program>, CompileError> {
    compile_with_options(
        sources,
        root_module,
        &CompileOptions {
            limits: *limits,
            include_tests: false,
        },
    )
}

/// Compile a `SourceSet` with explicit `CompileOptions` (e.g. `include_tests: true`).
#[cfg(feature = "compiler")]
pub fn compile_with_options(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
) -> Result<Arc<Program>, CompileError> {
    // Successful image-only calls never need to own the source text. Preserve
    // the complete augmented set on errors for the public diagnostics API.
    let result = morrow_compiler::compile_with_builtins(sources, builtins(), root_module, options);
    match result.and_then(verified) {
        Ok(program) => Ok(program),
        Err(diags) => Err(CompileError::new(diags, prepare_sources(sources)?)),
    }
}

/// Compile a `SourceSet` and also return the augmented `SourceSet` (including bundled `std.*`)
/// so hosts can render runtime trap snippets without keeping a second copy.
#[cfg(feature = "compiler")]
pub fn compile_with_sources(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
) -> Result<(Arc<Program>, SourceSet), CompileError> {
    let augmented = prepare_sources(sources)?;
    match morrow_compiler::compile_sources_with_options(&augmented, root_module, options)
        .and_then(verified)
    {
        Ok(program) => Ok((program, augmented)),
        Err(diags) => Err(CompileError::new(diags, augmented)),
    }
}

#[cfg(feature = "compiler")]
fn verified(program: Program) -> Result<Arc<Program>, Vec<Diagnostic>> {
    if let Err(err) = validate(&program) {
        let diag = Diagnostic::error(
            "E0900",
            Span::new(SourceId(0), 0, 0),
            format!("internal bytecode validation failed: {err}"),
        );
        return Err(vec![diag]);
    }
    Ok(Arc::new(program))
}

/// Compile like [`compile_with_sources`] and also return a [`DebugSidecar`] naming every
/// function's local slots with their lexical scopes, for debuggers.
///
/// The `Program` (and so its `MRBC` bytes and [`program_sha256`]) is identical to the one
/// [`compile_with_sources`] returns; the sidecar travels next to it.
#[cfg(feature = "compiler")]
pub fn compile_with_debug_sidecar(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
) -> Result<(Arc<Program>, SourceSet, DebugSidecar), CompileError> {
    let augmented = prepare_sources(sources)?;
    let (program, sidecar) =
        match morrow_compiler::compile_with_debug_sidecar(&augmented, root_module, options) {
            Ok(compiled) => compiled,
            Err(diags) => return Err(CompileError::new(diags, augmented)),
        };
    if let Err(err) = validate(&program) {
        let diag = Diagnostic::error(
            "E0900",
            Span::new(SourceId(0), 0, 0),
            format!("internal bytecode validation failed: {err}"),
        );
        return Err(CompileError::new(vec![diag], augmented));
    }
    Ok((Arc::new(program), augmented, sidecar))
}

/// Compile a single named Morrow source module with default compile limits.
#[cfg(feature = "compiler")]
pub fn compile_single(name: &str, source: &str) -> Result<Arc<Program>, CompileError> {
    let mut sources = SourceSet::new();
    if let Err(err) = sources.add(name, source) {
        let diag = Diagnostic::error("E0002", Span::new(SourceId(0), 0, 0), err.to_string());
        return Err(CompileError::new(vec![diag], sources));
    }
    compile(&sources, name, &CompileLimits::default())
}

/// Typecheck a `SourceSet` without emitting bytecode.
#[cfg(feature = "compiler")]
pub fn check(
    sources: &SourceSet,
    root_module: &str,
    limits: &CompileLimits,
) -> Result<(), CompileError> {
    match morrow_compiler::check_with_builtins(sources, builtins(), root_module, limits) {
        Ok(()) => Ok(()),
        Err(diags) => Err(CompileError::new(diags, prepare_sources(sources)?)),
    }
}

/// Analyze a `SourceSet` for editor features, returning partial facts even on errors.
#[cfg(feature = "analysis")]
pub fn analyze(sources: &SourceSet, root_module: &str, options: &CompileOptions) -> Analysis {
    let augmented = match prepare_sources(sources) {
        Ok(set) => set,
        Err(err) => {
            return Analysis {
                diagnostics: err.into_diagnostics(),
                modules: Vec::new(),
                types: TypeTable::new(),
            };
        }
    };
    morrow_compiler::analyze(&augmented, root_module, options)
}

/// Install the bundled `std.*` modules into `sources`, preserving existing `SourceId`s.
#[cfg(feature = "std-any")]
pub fn install_std(sources: &mut SourceSet) -> Result<(), SourceError> {
    morrow_std::install(sources)
}

/// Format a single Morrow source file canonically.
#[cfg(feature = "fmt")]
pub fn format_source(source: &str) -> Result<String, Vec<Diagnostic>> {
    morrow_syntax::format_source(SourceId(0), source, &CompileLimits::default())
}

/// Parameter names of every property test in `source`, by test name, in declaration order.
///
/// Bytecode keeps only parameter types, so tools that print generated arguments by name
/// (such as `morrow test`) read the names from the source.
#[cfg(feature = "compiler")]
pub fn test_param_names(source: &str) -> Vec<(String, Vec<String>)> {
    let mut diags = Vec::new();
    let module = morrow_syntax::parse(SourceId(0), source, &CompileLimits::default(), &mut diags);
    module
        .items
        .iter()
        .filter_map(|item| match item {
            morrow_syntax::Item::Test(test) if !test.params.is_empty() => Some((
                test.name.clone(),
                test.params.iter().map(|p| p.name.clone()).collect(),
            )),
            _ => None,
        })
        .collect()
}

/// Load and validate a compiled `MRBC` bytecode image.
pub fn load_program(bytes: &[u8]) -> Result<Arc<Program>, DecodeError> {
    decode(bytes).map(Arc::new)
}
